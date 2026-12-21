use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

use futures::stream::{FuturesUnordered, StreamExt};
use hermes_core::traits::PlatformAdapter;

use super::gateway_message::{
    parse_telegram_update_payload, telegram_gateway_message,
    telegram_gateway_message_with_downloads, telegram_routable_topic_thread,
    telegram_should_batch_text, TelegramInboundPayload, TelegramMediaGroupCoalescer,
};
use super::{
    register_gateway_telegram_card_channel, CallbackQuery, IncomingMessage, RawPollResult,
    TelegramAdapter, TelegramApprovalDispatch, TelegramTextBatcher, Update,
    TELEGRAM_MAX_DOCUMENT_SIZE_BYTES,
};
#[cfg(test)]
use crate::gateway::IncomingMessage as GatewayIncomingMessage;
use crate::Gateway;

fn telegram_is_slash_command(msg: &IncomingMessage) -> bool {
    msg.text
        .as_deref()
        .map(str::trim_start)
        .is_some_and(|text| text.starts_with('/'))
}

fn telegram_clears_pending_lane(msg: &IncomingMessage) -> bool {
    crate::commands::is_interrupt_then_dispatch(msg.text.as_deref())
}

const TELEGRAM_POLLING_RECONNECT_ERROR_THRESHOLD: u64 = 3;

const TELEGRAM_POLLING_STOPPED_RECHECK_MS: u64 = 500;

const TELEGRAM_MEDIA_GROUP_MIN_DELAY_MS: u64 = 50;
const TELEGRAM_MEDIA_GROUP_MAX_DELAY_MS: u64 = 500;

fn telegram_polling_should_pause_for_reconnect(consecutive_errors: u64) -> bool {
    consecutive_errors >= TELEGRAM_POLLING_RECONNECT_ERROR_THRESHOLD
}

fn telegram_media_group_delay(batch_delay: Duration) -> Duration {
    if batch_delay.is_zero() {
        Duration::from_millis(TELEGRAM_MEDIA_GROUP_MIN_DELAY_MS)
    } else {
        batch_delay.clamp(
            Duration::from_millis(TELEGRAM_MEDIA_GROUP_MIN_DELAY_MS),
            Duration::from_millis(TELEGRAM_MEDIA_GROUP_MAX_DELAY_MS),
        )
    }
}

fn telegram_media_cache_dir(gateway: &Gateway) -> PathBuf {
    if let Some(dir) = gateway
        .config()
        .media_cache_dir
        .as_deref()
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
    {
        return PathBuf::from(dir);
    }
    if let Ok(dir) = std::env::var("HERMES_MEDIA_CACHE_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    hermes_config::hermes_home().join("cache")
}

fn telegram_media_max_bytes(gateway: &Gateway) -> u64 {
    let configured = gateway.config().media_cache_max_bytes;
    if configured > 0 {
        configured
    } else {
        TELEGRAM_MAX_DOCUMENT_SIZE_BYTES
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ChatLaneKey {
    chat_id: i64,
    thread_id: Option<i64>,
}

impl ChatLaneKey {
    fn from_message(msg: &IncomingMessage) -> Self {
        Self {
            chat_id: msg.chat_id,
            thread_id: telegram_routable_topic_thread(msg.message_thread_id),
        }
    }
}

struct PollBatchState {
    text_batcher: TelegramTextBatcher,
    batch_delay: Duration,
    media_coalescer: TelegramMediaGroupCoalescer,
    media_group_delay: Duration,
}

impl PollBatchState {
    fn new(batch_delay: Duration) -> Self {
        Self {
            text_batcher: TelegramTextBatcher::new(batch_delay),
            batch_delay,
            media_coalescer: TelegramMediaGroupCoalescer::default(),
            media_group_delay: telegram_media_group_delay(batch_delay),
        }
    }
}

enum PollTaskDone {
    LaneAdmitted(ChatLaneKey),
    Detached,
}

type PollTask<'a> = Pin<Box<dyn Future<Output = PollTaskDone> + Send + 'a>>;

/// Drives concurrent Telegram update routing without ever blocking `getUpdates`
/// on an agent turn.
///
/// Mirrors official `gateway/platforms/base.py::handle_message` and
/// `gateway/run_inbound.py::_hm_handle_running_session_message`:
/// - Different chats and forum/DM topics run concurrently.
/// - Ordinary messages in the same `(chat_id, thread_id)` serialize admission
///   in FIFO order into `Gateway::route_message` so `BusySessionCoordinator`
///   immediately owns `interrupt`, `queue`, and `steer` mid-turn semantics.
/// - Slash commands (`/stop`, `/approve`, `/deny`, `/status`, `/new`, `/queue`,
///   `/steer`, etc.) and inline callbacks (`approval:`, `mp:`) bypass the
///   per-chat queue so they execute immediately mid-turn; `/stop`, `/cancel`,
///   `/new`, `/reset`, and `/clear` immediately discard any queued same-lane
///   follow-ups in `pending_lanes` and pending text/album batchers.
struct TelegramPollDispatcher<'a> {
    admitting_lanes: HashSet<ChatLaneKey>,
    pending_lanes: HashMap<ChatLaneKey, VecDeque<TelegramInboundPayload>>,
    in_flight: FuturesUnordered<PollTask<'a>>,
}

impl<'a> TelegramPollDispatcher<'a> {
    fn new() -> Self {
        Self {
            admitting_lanes: HashSet::new(),
            pending_lanes: HashMap::new(),
            in_flight: FuturesUnordered::new(),
        }
    }

    fn dispatch_detached<F>(&mut self, fut: F)
    where
        F: Future<Output = ()> + Send + 'a,
    {
        self.in_flight.push(Box::pin(async move {
            fut.await;
            PollTaskDone::Detached
        }));
    }

    fn clear_lane_pending(&mut self, lane: ChatLaneKey, batches: &mut PollBatchState) {
        self.pending_lanes.remove(&lane);
        batches
            .text_batcher
            .clear_lane(lane.chat_id, lane.thread_id);
        batches
            .media_coalescer
            .clear_lane(lane.chat_id, lane.thread_id);
    }

    fn spawn_lane_admission(
        &mut self,
        adapter: &'a TelegramAdapter,
        gateway: &'a Gateway,
        lane: ChatLaneKey,
        payload: TelegramInboundPayload,
    ) {
        self.admitting_lanes.insert(lane);
        let (admitted_tx, admitted_rx) = tokio::sync::oneshot::channel();
        self.in_flight.push(Box::pin(async move {
            route_telegram_payload_with_admission_notify(adapter, gateway, payload, admitted_tx)
                .await;
            PollTaskDone::Detached
        }));
        self.in_flight.push(Box::pin(async move {
            let _ = admitted_rx.await;
            PollTaskDone::LaneAdmitted(lane)
        }));
    }

    fn flush_pending_lanes(&mut self, adapter: &'a TelegramAdapter, gateway: &'a Gateway) {
        let ready_lanes: Vec<ChatLaneKey> = self
            .pending_lanes
            .keys()
            .copied()
            .filter(|lane| !self.admitting_lanes.contains(lane))
            .collect();
        for lane in ready_lanes {
            let next = self
                .pending_lanes
                .get_mut(&lane)
                .and_then(VecDeque::pop_front);
            if self
                .pending_lanes
                .get(&lane)
                .is_some_and(VecDeque::is_empty)
            {
                self.pending_lanes.remove(&lane);
            }
            if let Some(payload) = next {
                self.spawn_lane_admission(adapter, gateway, lane, payload);
            }
        }
    }

    fn dispatch_payload(
        &mut self,
        adapter: &'a TelegramAdapter,
        gateway: &'a Gateway,
        batches: &mut PollBatchState,
        payload: TelegramInboundPayload,
    ) {
        if telegram_is_slash_command(&payload.incoming) {
            if telegram_clears_pending_lane(&payload.incoming) {
                let lane = ChatLaneKey::from_message(&payload.incoming);
                self.clear_lane_pending(lane, batches);
            }
            self.dispatch_detached(route_telegram_payload(adapter, gateway, payload));
            return;
        }
        let lane = ChatLaneKey::from_message(&payload.incoming);
        self.pending_lanes
            .entry(lane)
            .or_default()
            .push_back(payload);
    }

    fn dispatch_ready_batches(
        &mut self,
        adapter: &'a TelegramAdapter,
        gateway: &'a Gateway,
        batches: &mut PollBatchState,
    ) {
        for msg in batches.text_batcher.drain_ready() {
            self.dispatch_payload(
                adapter,
                gateway,
                batches,
                TelegramInboundPayload {
                    incoming: msg,
                    media: Vec::new(),
                    media_group_id: None,
                    oversized_notices: Vec::new(),
                },
            );
        }
        for payload in batches
            .media_coalescer
            .drain_ready(batches.media_group_delay)
        {
            self.dispatch_payload(adapter, gateway, batches, payload);
        }
        self.flush_pending_lanes(adapter, gateway);
    }

    fn handle_completed(
        &mut self,
        adapter: &'a TelegramAdapter,
        gateway: &'a Gateway,
        done: PollTaskDone,
    ) {
        let PollTaskDone::LaneAdmitted(lane) = done else {
            return;
        };
        let next = self
            .pending_lanes
            .get_mut(&lane)
            .and_then(VecDeque::pop_front);
        if self
            .pending_lanes
            .get(&lane)
            .is_some_and(VecDeque::is_empty)
        {
            self.pending_lanes.remove(&lane);
        }
        match next {
            Some(payload) => self.spawn_lane_admission(adapter, gateway, lane, payload),
            None => {
                self.admitting_lanes.remove(&lane);
            }
        }
    }

    fn dispatch_update(
        &mut self,
        adapter: &'a TelegramAdapter,
        gateway: &'a Gateway,
        batches: &mut PollBatchState,
        update: Update,
        raw: serde_json::Value,
    ) {
        if !adapter.should_process_update(&update) {
            return;
        }
        if let Some(query) = callback_with_prefix(&update, "approval:") {
            self.dispatch_detached(async move {
                if let Err(err) = adapter.handle_approval_callback(&query).await {
                    tracing::warn!("Failed to handle telegram approval callback: {}", err);
                }
            });
            return;
        }
        if let Some(query) = callback_with_prefix(&update, "mp:") {
            self.dispatch_detached(async move {
                if let Err(err) = adapter.handle_model_picker_callback(gateway, &query).await {
                    tracing::warn!("Failed to handle telegram model picker callback: {}", err);
                }
            });
            return;
        }
        if let Some(query) = callback_with_prefix(&update, "lr:") {
            self.dispatch_detached(async move {
                if let Err(err) = adapter.handle_learn_review_callback(gateway, &query).await {
                    tracing::warn!("Failed to handle telegram learn review callback: {}", err);
                }
            });
            return;
        }
        let Some(payload) = parse_telegram_update_payload(&raw) else {
            return;
        };
        if payload.media_group_id.is_some() {
            if let Some(ready) = batches.media_coalescer.push(payload) {
                self.dispatch_payload(adapter, gateway, batches, ready);
            }
            return;
        }
        if !batches.batch_delay.is_zero()
            && payload.media.is_empty()
            && payload.oversized_notices.is_empty()
            && telegram_should_batch_text(&payload.incoming)
        {
            batches.text_batcher.enqueue(payload.incoming);
        } else {
            self.dispatch_payload(adapter, gateway, batches, payload);
        }
    }

    /// Drives `in_flight` turns, ready text/album batches, and outbound Telegram
    /// approval card dispatches concurrently while awaiting `target` without
    /// cancelling `target`.
    async fn drive_until<T>(
        &mut self,
        adapter: &'a TelegramAdapter,
        gateway: &'a Gateway,
        batches: &mut PollBatchState,
        approval_rx: &mut tokio::sync::mpsc::UnboundedReceiver<TelegramApprovalDispatch>,
        target: impl Future<Output = T>,
    ) -> T {
        tokio::pin!(target);
        let mut batch_timer: Option<Pin<Box<tokio::time::Sleep>>> = None;
        let mut media_group_timer: Option<Pin<Box<tokio::time::Sleep>>> = None;
        loop {
            self.dispatch_ready_batches(adapter, gateway, batches);
            if batches.text_batcher.pending_len() > 0
                && !batches.batch_delay.is_zero()
                && batch_timer.is_none()
            {
                batch_timer = Some(Box::pin(tokio::time::sleep(batches.batch_delay)));
            } else if batches.text_batcher.pending_len() == 0 {
                batch_timer = None;
            }
            if let Some(wait) = batches
                .media_coalescer
                .next_ready_delay(batches.media_group_delay)
            {
                if media_group_timer.is_none() {
                    media_group_timer = Some(Box::pin(tokio::time::sleep(wait)));
                }
            } else {
                media_group_timer = None;
            }
            tokio::select! {
                Some(done) = self.in_flight.next(), if !self.in_flight.is_empty() => {
                    self.handle_completed(adapter, gateway, done);
                }
                Some(dispatch) = approval_rx.recv() => {
                    self.dispatch_detached(async move {
                        let ok = adapter
                            .send_gateway_approval_prompt(
                                &dispatch.chat_id,
                                &dispatch.prompt,
                                None,
                                dispatch.thread_id,
                            )
                            .await
                            .is_ok();
                        let _ = dispatch.reply_tx.send(ok);
                    });
                }
                () = async {
                    if let Some(timer) = batch_timer.as_mut() {
                        timer.await;
                    }
                }, if batch_timer.is_some() => {
                    batch_timer = None;
                    self.dispatch_ready_batches(adapter, gateway, batches);
                }
                () = async {
                    if let Some(timer) = media_group_timer.as_mut() {
                        timer.await;
                    }
                }, if media_group_timer.is_some() => {
                    media_group_timer = None;
                    self.dispatch_ready_batches(adapter, gateway, batches);
                }
                result = &mut target => {
                    return result;
                }
            }
        }
    }
}

fn callback_with_prefix(update: &Update, prefix: &str) -> Option<CallbackQuery> {
    update
        .callback_query
        .as_ref()
        .filter(|query| {
            query
                .data
                .as_deref()
                .is_some_and(|data| data.starts_with(prefix))
        })
        .cloned()
}

async fn prepare_telegram_incoming(
    adapter: &TelegramAdapter,
    gateway: &Gateway,
    payload: TelegramInboundPayload,
) -> crate::gateway::IncomingMessage {
    if payload.media.is_empty() && payload.oversized_notices.is_empty() {
        telegram_gateway_message(payload.incoming)
    } else {
        let cache_dir = telegram_media_cache_dir(gateway);
        let max_bytes = telegram_media_max_bytes(gateway);
        telegram_gateway_message_with_downloads(adapter, payload, &cache_dir, max_bytes).await
    }
}

async fn route_telegram_payload(
    adapter: &TelegramAdapter,
    gateway: &Gateway,
    payload: TelegramInboundPayload,
) {
    let incoming = prepare_telegram_incoming(adapter, gateway, payload).await;
    if let Err(err) = gateway.route_message(&incoming).await {
        tracing::warn!("Failed to route telegram message: {}", err);
    }
}

async fn route_telegram_payload_with_admission_notify(
    adapter: &TelegramAdapter,
    gateway: &Gateway,
    payload: TelegramInboundPayload,
    on_admitted: tokio::sync::oneshot::Sender<()>,
) {
    let incoming = prepare_telegram_incoming(adapter, gateway, payload).await;
    if let Err(err) = gateway
        .route_message_with_admission_notify(&incoming, on_admitted)
        .await
    {
        tracing::warn!("Failed to route telegram message: {}", err);
    }
}

impl TelegramAdapter {
    /// Overrides the Telegram Bot API base URL and disables proxy lookup (for mock Bot API tests).
    #[doc(hidden)]
    pub fn with_api_base_for_test(mut self, api_base: impl Into<String>) -> Self {
        self.api_base = api_base.into();
        if let Ok(client) = reqwest::Client::builder().no_proxy().build() {
            self.client = client;
        }
        self
    }

    async fn handle_poll_backoff<'a>(
        &'a self,
        gateway: &'a Gateway,
        dispatcher: &mut TelegramPollDispatcher<'a>,
        batches: &mut PollBatchState,
        approval_rx: &mut tokio::sync::mpsc::UnboundedReceiver<TelegramApprovalDispatch>,
        error: String,
        delay_ms: u64,
    ) {
        let consecutive_errors = self.consecutive_error_count();
        if telegram_polling_should_pause_for_reconnect(consecutive_errors)
            && self.polling_reconnect_threshold_reached(TELEGRAM_POLLING_RECONNECT_ERROR_THRESHOLD)
        {
            tracing::warn!(
                consecutive_errors,
                error = %error,
                "Telegram polling exceeded reconnect threshold; pausing poll loop until gateway watcher restarts adapter"
            );
            self.mark_polling_unhealthy();
            return;
        }
        tracing::warn!(
            consecutive_errors,
            delay_ms,
            error = %error,
            "Telegram polling error; backing off"
        );
        dispatcher
            .drive_until(self, gateway, batches, approval_rx, self.sleep_backoff())
            .await;
    }

    async fn sleep_paused<'a>(
        &'a self,
        gateway: &'a Gateway,
        dispatcher: &mut TelegramPollDispatcher<'a>,
        batches: &mut PollBatchState,
        approval_rx: &mut tokio::sync::mpsc::UnboundedReceiver<TelegramApprovalDispatch>,
    ) {
        let recheck = Duration::from_millis(TELEGRAM_POLLING_STOPPED_RECHECK_MS);
        dispatcher
            .drive_until(
                self,
                gateway,
                batches,
                approval_rx,
                tokio::time::sleep(recheck),
            )
            .await;
    }

    async fn clear_webhook_once<'a>(
        &'a self,
        gateway: &'a Gateway,
        dispatcher: &mut TelegramPollDispatcher<'a>,
        batches: &mut PollBatchState,
        approval_rx: &mut tokio::sync::mpsc::UnboundedReceiver<TelegramApprovalDispatch>,
    ) {
        let res = dispatcher
            .drive_until(
                self,
                gateway,
                batches,
                approval_rx,
                self.delete_webhook(false),
            )
            .await;
        if let Err(err) = res {
            tracing::warn!("Telegram deleteWebhook before polling failed: {}", err);
        }
    }

    /// Routes updates while the Telegram gateway sidecar is running.
    pub async fn poll_gateway(&self, gateway: &Gateway) {
        let batch_delay = Duration::from_millis(self.config().text_batch_delay_ms);
        let mut batches = PollBatchState::new(batch_delay);
        let mut dispatcher = TelegramPollDispatcher::new();
        let (approval_tx, mut approval_rx) =
            tokio::sync::mpsc::unbounded_channel::<TelegramApprovalDispatch>();
        let _approval_card_guard =
            register_gateway_telegram_card_channel(gateway as *const Gateway as usize, approval_tx);
        let mut webhook_cleared = false;

        loop {
            if !self.is_running() {
                webhook_cleared = false;
                self.sleep_paused(gateway, &mut dispatcher, &mut batches, &mut approval_rx)
                    .await;
                continue;
            }
            if !self.config().polling {
                self.sleep_paused(gateway, &mut dispatcher, &mut batches, &mut approval_rx)
                    .await;
                continue;
            }
            if !webhook_cleared {
                self.clear_webhook_once(gateway, &mut dispatcher, &mut batches, &mut approval_rx)
                    .await;
                webhook_cleared = true;
            }
            dispatcher.dispatch_ready_batches(self, gateway, &mut batches);

            let poll_result = dispatcher
                .drive_until(
                    self,
                    gateway,
                    &mut batches,
                    &mut approval_rx,
                    self.poll_raw_with_backoff(),
                )
                .await;
            match poll_result {
                RawPollResult::Updates(updates) => {
                    for (update, raw) in updates {
                        dispatcher.dispatch_update(self, gateway, &mut batches, update, raw);
                    }
                    dispatcher.dispatch_ready_batches(self, gateway, &mut batches);
                }
                RawPollResult::Backoff { error, delay_ms } => {
                    self.handle_poll_backoff(
                        gateway,
                        &mut dispatcher,
                        &mut batches,
                        &mut approval_rx,
                        error.to_string(),
                        delay_ms,
                    )
                    .await;
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "gateway_polling_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "conformance_tests.rs"]
mod conformance_tests;
