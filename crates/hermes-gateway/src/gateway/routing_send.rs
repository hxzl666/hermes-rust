/// One ordered event in a streaming turn: a text delta or a tool boundary
/// carrying the tool-progress message to show at that point. `Finish` is the
/// explicit close signal so the drain loop never depends on every sender
/// clone being dropped.
enum StreamTurnEvent {
    Delta(String),
    ToolBoundary(Option<(String, Option<ParseMode>)>),
    Finish,
}

/// One undelivered item in the ordered degraded-mode queue. Text segments
/// and tool messages share one FIFO so final redelivery preserves the
/// original event order.
#[derive(Clone)]
enum PendingDelivery {
    Text(String),
    Tool(String, Option<ParseMode>),
}

/// Drain-loop state published continuously for abort/panic fallback.
#[derive(Clone, Default)]
struct SharedStreamState {
    frozen_segments: Vec<String>,
    /// Live (unfrozen) accumulated text not yet delivered.
    live_pending: String,
    pending_delivery: Vec<PendingDelivery>,
    /// Text already visible on the anchor/preview (tracked or untracked).
    visible_prefix_state: String,
    /// Delivered chunks of the segment currently being frozen, kept as one
    /// segment so fallback tail dedup stays exact (no cross-segment joins).
    inflight_delivered: String,
    anchor_message_id: Option<String>,
    untracked_preview: bool,
}

/// Total budget for one tool-boundary freeze + tool-message send, so serial
/// chunk sends can never stall the text stream indefinitely.
const STREAM_BOUNDARY_BUDGET: Duration = Duration::from_secs(5);
/// Cumulative cap on all boundary waits in one turn: consecutive slow
/// boundaries degrade to buffered delivery instead of stacking stalls.
const STREAM_TURN_BOUNDARY_BUDGET: Duration = Duration::from_secs(15);
const STREAM_SEND_TIMEOUT: Duration = Duration::from_secs(5);

fn pending_failure_notice(failed_items: usize) -> String {
    format!("⚠️ 有 {failed_items} 条过程消息未能送达。")
}

/// Pending-queue accounting: ambiguous timeouts are treated as delivered
/// (no failure count, queue continues, deadline extended bounded times);
/// only confirmed failures stop the queue and count toward the notice.
#[derive(Default)]
struct PendingQueueState {
    failed_items: usize,
    ambiguous_items: usize,
    failed_bytes: usize,
    queue_stopped: bool,
    deadline_extensions: usize,
}

impl PendingQueueState {
    fn on_ambiguous_timeout(&mut self) -> bool {
        self.ambiguous_items += 1;
        if self.deadline_extensions < 6 {
            self.deadline_extensions += 1;
            true
        } else {
            false
        }
    }
    fn on_confirmed_failure(&mut self, bytes: usize) {
        self.failed_items += 1;
        self.failed_bytes += bytes;
        self.queue_stopped = true;
    }
    fn skip_remaining(&mut self) {
        self.failed_items += 1;
    }
}


/// Deliver the degraded pending queue in order. Ambiguous timeouts are
/// treated as delivered and the queue continues; confirmed failures stop
/// it. Extracted for regression tests with a fake sender.
async fn deliver_pending_queue<F, Fut>(
    pending_delivery: &[PendingDelivery],
    max_message_length: usize,
    send_timeout: Duration,
    mut sender: F,
) -> PendingQueueState
where
    F: FnMut(String, Option<ParseMode>) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
// Budget scales with queue length so a long degraded queue (e.g. 72
// items) is not cut off by a fixed 5s deadline.
let pending_budget = STREAM_BOUNDARY_BUDGET
    + Duration::from_secs((pending_delivery.len() as u64 * 2).min(235));
let mut pending_deadline = tokio::time::Instant::now() + pending_budget;
let mut pending_state = PendingQueueState::default();
for item in pending_delivery {
    if pending_state.queue_stopped {
        pending_state.skip_remaining();
        continue;
    }
    let pieces: Vec<(String, Option<ParseMode>)> = match item {
        PendingDelivery::Text(text) => crate::stream::split_utf16_chunks(
            text,
            max_message_length,
        )
        .into_iter()
        .map(|chunk| (chunk, None))
        .collect(),
        PendingDelivery::Tool(text, parse_mode) => {
            let chunks = crate::stream::split_utf16_chunks(
                text,
                max_message_length,
            );
            // Split pieces may cut markup entities: send plain.
            let mode = if chunks.len() > 1 {
                None
            } else {
                parse_mode.clone()
            };
            chunks.into_iter().map(|chunk| (chunk, mode.clone())).collect()
        }
    };
    for (text_owned, parse_mode) in &pieces {
        let text = text_owned.as_str();
        if text.trim().is_empty() {
            continue;
        }
        let mut delivered = false;
        for _attempt in 0..2 {
            let budget = pending_deadline
                .saturating_duration_since(tokio::time::Instant::now())
                .min(send_timeout);
            if budget.is_zero() {
                // Deadline (nearly) exhausted before attempting: never
                // launch a zero-duration send (would be misread
                // as ambiguous); delivered stays false and the
                // item counts as confirmed undelivered below.
                break;
            }
            match tokio::time::timeout(budget, sender(text.to_string(), parse_mode.clone())).await
            {
                Ok(Ok(())) => {
                    delivered = true;
                    break;
                }
                Ok(Err(err)) => {
                    warn!(error = %err, "Pending delivery attempt failed")
                }
                Err(_) => {
                    // Ambiguous: may have delivered; do not retry
                    // (duplicate) and do not warn the user or stop
                    // the queue (later items keep their order).
                    warn!("Pending delivery timed out; treating as delivered to avoid duplicate");
                    delivered = true;
                    // break exits only this item's attempt loop;
                    // the outer pending queue continues in order.
                    // Ambiguous timeout must not eat the whole
                    // queue budget: extend so remaining items
                    // still get attempted (bounded extensions).
                    if pending_state.on_ambiguous_timeout() {
                        pending_deadline += send_timeout;
                    }
                    break;
                }
            }
        }
        if !delivered {
            pending_state.on_confirmed_failure(text.len());
            break;
        }
        if pending_state.queue_stopped {
            break;
        }
    }
}
    pending_state
}

#[cfg(test)]
mod pending_notice_tests {
    #[test]
    fn ambiguous_timeout_continues_queue_without_failure() {
        let mut s = super::PendingQueueState::default();
        for _ in 0..72 {
            assert!(s.on_ambiguous_timeout() || s.deadline_extensions == 6);
            assert!(!s.queue_stopped);
        }
        assert_eq!(s.failed_items, 0);
        assert_eq!(s.ambiguous_items, 72);
        assert_eq!(s.deadline_extensions, 6);
    }

    #[test]
    fn confirmed_failure_stops_queue_and_counts() {
        let mut s = super::PendingQueueState::default();
        s.on_confirmed_failure(10);
        assert!(s.queue_stopped);
        s.skip_remaining();
        assert_eq!(s.failed_items, 2);
    }

    #[tokio::test]
    async fn pending_queue_continues_after_ambiguous_timeout() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let items: Vec<super::PendingDelivery> = (0..72)
            .map(|i| super::PendingDelivery::Text(format!("item-{i}")))
            .collect();
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let calls2 = calls.clone();
        let state = super::deliver_pending_queue(
            &items,
            4096,
            std::time::Duration::from_millis(50),
            move |_text, _pm| {
                let n = calls2.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n == 0 {
                        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    }
                    Ok::<(), String>(())
                }
            },
        )
        .await;
        assert_eq!(state.failed_items, 0);
        assert_eq!(state.ambiguous_items, 1);
        assert_eq!(calls.load(Ordering::SeqCst), 72);
    }

    #[tokio::test]
    async fn pending_queue_confirmed_failure_stops_and_counts() {
        let items: Vec<super::PendingDelivery> = (0..5)
            .map(|i| super::PendingDelivery::Text(format!("item-{i}")))
            .collect();
        let state = super::deliver_pending_queue(
            &items,
            4096,
            std::time::Duration::from_millis(50),
            |_text, _pm| async { Err::<(), String>("boom".to_string()) },
        )
        .await;
        assert_eq!(state.failed_items, 5);
        assert_eq!(state.ambiguous_items, 0);
    }

    #[test]
    fn notice_reports_confirmed_failure_count() {
        assert_eq!(
            super::pending_failure_notice(2),
            "⚠️ 有 2 条过程消息未能送达。"
        );
    }

    struct FreezeRecordingAdapter {
        edits: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        sends: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        fail_edit: bool,
    }

    #[async_trait::async_trait]
    impl super::PlatformAdapter for FreezeRecordingAdapter {
        async fn start(&self) -> Result<(), super::GatewayError> {
            Ok(())
        }
        async fn stop(&self) -> Result<(), super::GatewayError> {
            Ok(())
        }
        async fn send_message(
            &self,
            _chat_id: &str,
            text: &str,
            _parse_mode: Option<super::ParseMode>,
        ) -> Result<(), super::GatewayError> {
            self.sends.lock().unwrap().push(text.to_string());
            Ok(())
        }
        async fn edit_message(
            &self,
            _chat_id: &str,
            _message_id: &str,
            text: &str,
        ) -> Result<(), super::GatewayError> {
            self.edits.lock().unwrap().push(text.to_string());
            if self.fail_edit {
                return Err(super::GatewayError::SendFailed("fixture".into()));
            }
            Ok(())
        }
        async fn delete_message(
            &self,
            _chat_id: &str,
            _message_id: &str,
        ) -> Result<bool, super::GatewayError> {
            self.sends.lock().unwrap().push("__delete__".to_string());
            Ok(true)
        }
        async fn send_file(
            &self,
            _chat_id: &str,
            _file_path: &str,
            _caption: Option<&str>,
        ) -> Result<(), super::GatewayError> {
            Ok(())
        }
        fn is_running(&self) -> bool {
            true
        }
        fn platform_name(&self) -> &str {
            "freeze-test"
        }
    }

    async fn freeze_with_anchor_text(
        anchor_text: String,
    ) -> (Vec<String>, Vec<String>, String, String) {
        freeze_fixture(anchor_text, false, false).await
    }

    async fn freeze_fixture(
        anchor_text: String,
        fail_edit: bool,
        untracked: bool,
    ) -> (Vec<String>, Vec<String>, String, String) {
        let edits = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sends = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let adapter: std::sync::Arc<dyn super::PlatformAdapter> =
            std::sync::Arc::new(FreezeRecordingAdapter {
                edits: edits.clone(),
                sends: sends.clone(),
                fail_edit,
            });
        let mut consumer = crate::stream::StreamConsumer::new(
            "telegram",
            "chat1",
            crate::stream::StreamConfig::default(),
        );
        consumer.on_delta("先分析一下。");
        consumer.mark_edit_success_with_text("42", anchor_text.clone());
        if untracked {
            consumer.mark_ambiguous_untracked(anchor_text);
        }
        let (delivered, undelivered) = super::Gateway::freeze_stream_segment(
            &mut consumer,
            Some(&adapter),
            "chat1",
            None,
            4096,
            tokio::time::Instant::now() + std::time::Duration::from_secs(5),
            &mut |_| {},
        )
        .await;
        let edits_out: Vec<String> = edits.lock().unwrap().clone();
        let sends_out: Vec<String> = sends.lock().unwrap().clone();
        (edits_out, sends_out, delivered, undelivered)
    }

    #[tokio::test]
    async fn freeze_strips_streaming_cursor_from_visible_segment() {
        // Preview already showed the whole segment plus cursor; freeze must
        // edit the anchor to the exact cursor-less segment, not skip.
        let (edits, sends, delivered, undelivered) =
            freeze_with_anchor_text("先分析一下。 ▉".to_string()).await;
        assert_eq!(edits, ["先分析一下。"]);
        assert!(!edits[0].contains('\u{2589}'));
        assert!(sends.is_empty());
        assert_eq!(delivered, "先分析一下。");
        assert!(undelivered.is_empty());
    }

    #[tokio::test]
    async fn freeze_cursor_strip_edit_failure_keeps_anchor_no_resend() {
        // Edit only strips the cursor; failure must not delete the visible
        // anchor or resend the segment.
        let (edits, sends, delivered, undelivered) =
            freeze_fixture("先分析一下。 ▉".to_string(), true, false).await;
        assert_eq!(edits, ["先分析一下。"]);
        assert!(sends.is_empty(), "no delete/resend: {sends:?}");
        assert_eq!(delivered, "先分析一下。");
        assert!(undelivered.is_empty());
    }

    #[tokio::test]
    async fn freeze_untracked_preview_sends_only_remainder() {
        // Ambiguous preview showed "先分析"; only the unseen remainder is
        // sent fresh, anchor never edited.
        let (edits, sends, delivered, undelivered) =
            freeze_fixture("先分析 ▉".to_string(), false, true).await;
        assert!(edits.is_empty());
        assert_eq!(sends, ["一下。"]);
        assert_eq!(delivered, "先分析一下。");
        assert!(undelivered.is_empty());
    }

    #[tokio::test]
    async fn freeze_skips_edit_when_anchor_already_cursor_less() {
        let (edits, sends, delivered, undelivered) =
            freeze_with_anchor_text("先分析一下。".to_string()).await;
        assert!(edits.is_empty());
        assert!(sends.is_empty());
        assert_eq!(delivered, "先分析一下。");
        assert!(undelivered.is_empty());
    }
}


/// Final text to deliver after frozen segments. The gateway handler returns
/// only the last assistant reply, while deltas carry every narration segment
/// across tool iterations — frozen narration is not part of the response and
/// must never be stripped from it (a short narration word can coincidentally
/// prefix the final answer). Only an exact repeat of the last delivered
/// segment, with no live streamed tail, is suppressed.
fn longest_common_prefix_len(a: &str, b: &str) -> usize {
    a.char_indices()
        .zip(b.char_indices())
        .take_while(|((_, x), (_, y))| x == y)
        .last()
        .map(|((i, c), _)| i + c.len_utf8())
        .unwrap_or(0)
}

fn stream_tail_after_frozen(
    frozen_segments: &[String],
    response: &str,
    streamed_tail: &str,
) -> String {
    if response.trim().is_empty() && !streamed_tail.trim().is_empty() {
        return streamed_tail.to_string();
    }
    // Merge unfrozen streamed tail (may hold narration before the final
    // reply) with the final response instead of replacing it.
    let tail = streamed_tail.trim_end();
    let resp = response.trim();
    if tail.is_empty() || tail == resp {
        return response.to_string();
    }
    if tail.ends_with(resp) {
        return streamed_tail.to_string();
    }
    if resp.starts_with(tail) {
        return response.to_string();
    }
    // No exact overlap: after tool boundaries the tail may hold narration
    // preceding the final reply, so preserve it in order. Without any
    // frozen segment it is a draft of the final reply.
    if frozen_segments.iter().any(|s| !s.trim().is_empty()) {
        // Longest tail-suffix / response-prefix overlap (>= 4 chars) is the
        // partially streamed final reply: append only the missing part.
        let mut overlap = 0usize;
        for (i, _) in tail.char_indices() {
            let suffix = &tail[i..];
            if suffix.chars().count() >= 4 && resp.starts_with(suffix) {
                overlap = suffix.len();
                break;
            }
        }
        if overlap > 0 {
            format!("{tail}{}", &resp[overlap..])
        } else {
            format!("{tail}\n\n{resp}")
        }
    } else {
        response.to_string()
    }
}

impl Gateway {
    async fn start_typing_indicator(
        &self,
        incoming: &IncomingMessage,
    ) -> Option<TypingIndicatorGuard> {
        let adapter = self.get_adapter(&incoming.platform).await?;
        if !adapter.typing_indicator_enabled() {
            return None;
        }
        Some(TypingIndicatorGuard::start(
            adapter,
            incoming.chat_id.clone(),
            Self::reply_thread_id(incoming).map(str::to_string),
            self.typing_refresh_interval,
        ))
    }

    /// Non-streaming message routing: invoke agent, send complete response.
    async fn route_non_streaming(&self, turn: TurnDeliveryContext<'_>) -> Result<(), GatewayError> {
        let TurnDeliveryContext {
            incoming,
            messages,
            native_images,
            session_key,
            browser,
            generation,
            fence,
        } = turn;
        self.emit_hook_event(
            "agent:start",
            serde_json::json!({
                "platform": incoming.platform,
                "chat_id": incoming.chat_id,
                "user_id": incoming.user_id,
                "session_id": session_key,
                "streaming": false
            }),
        )
        .await;
        let deferred_messages = Arc::new(StdMutex::new(Vec::new()));
        let deferred_release = Arc::new(AtomicBool::new(false));
        let mut runtime_context = self
            .build_runtime_context(incoming, session_key, browser, generation)
            .await;
        runtime_context.native_images = native_images;
        runtime_context.deferred_post_delivery_messages = Some(deferred_messages.clone());
        runtime_context.deferred_post_delivery_released = Some(deferred_release.clone());
        let pending_reply = self
            .reply_begin(incoming, session_key, fence.clone())
            .await?;
        let context_handler = self.message_handler_with_context.read().await.clone();
        let mut typing_guard = self.start_typing_indicator(incoming).await;
        let response_result = if let Some(handler) = context_handler {
            handler(messages, runtime_context).await
        } else {
            let handler = self.message_handler.read().await;
            let Some(handler) = handler.as_ref() else {
                if let Some(guard) = typing_guard.as_mut() {
                    guard.stop();
                }
                self.reply_finish(pending_reply, fence.clone()).await;
                return Err(GatewayError::Platform(
                    "No message handler configured".into(),
                ));
            };
            let messages = self.inject_runtime_hints(session_key, messages).await;
            handler(messages).await
        };
        if let Some(guard) = typing_guard.as_mut() {
            guard.stop();
        }
        let response = match response_result {
            Ok(text) => text,
            Err(e) => {
                self.reply_finish(pending_reply, fence.clone()).await;
                self.emit_hook_event(
                    "agent:end",
                    serde_json::json!({
                        "platform": incoming.platform,
                        "chat_id": incoming.chat_id,
                        "user_id": incoming.user_id,
                        "session_id": session_key,
                        "streaming": false,
                        "success": false,
                        "error": e.to_string()
                    }),
                )
                .await;
                return Err(e);
            }
        };

        // Add assistant response to session
        if self
            .session_manager
            .update_turn_messages(session_key, generation, |messages| {
                messages.push(Message::assistant(&response));
            })
            .await
            .is_some()
        {
            self.bump_output_usage(session_key, response.chars().count())
                .await;
        }

        // Send response back to the platform (never send empty/whitespace text)
        let reply_thread_id = Self::reply_thread_id(incoming);
        if !response.trim().is_empty() {
            self.reply_begin_send_fenced(pending_reply.as_ref(), &response, fence.clone())
                .await?;
            self.send_notify_message_threaded(
                &incoming.platform,
                &incoming.chat_id,
                &response,
                None,
                reply_thread_id,
            )
            .await?;
        }
        self.reply_finish(pending_reply, fence).await;
        self.flush_post_delivery_messages(
            &incoming.platform,
            &incoming.chat_id,
            reply_thread_id,
            deferred_messages,
            deferred_release,
        )
        .await;
        self.emit_hook_event(
            "agent:end",
            serde_json::json!({
                "platform": incoming.platform,
                "chat_id": incoming.chat_id,
                "user_id": incoming.user_id,
                "session_id": session_key,
                "streaming": false,
                "success": true,
                "response_chars": response.chars().count()
            }),
        )
        .await;

        Ok(())
    }

    /// Flush a single streaming preview frame (send tracked anchor once, then edit in place).
    async fn flush_stream_preview(
        consumer: &mut crate::stream::StreamConsumer,
        adapter: Option<&Arc<dyn PlatformAdapter>>,
        stream_manager: &StreamManager,
        stream_id: &str,
        chat_id: &str,
        thread_id: Option<&str>,
    ) {
        if !consumer.edit_supported() || consumer.untracked_preview() {
            // Untracked preview already visible and uneditable: never send
            // another cumulative preview for this segment.
            return;
        }
        let preview = consumer.get_preview_text();
        if preview.trim().is_empty() || consumer.is_redundant_edit(&preview) {
            return;
        }
        let Some(adapter) = adapter else {
            return;
        };

        if let Some(msg_id) = consumer.message_id().map(str::to_string) {
            match tokio::time::timeout(
                STREAM_SEND_TIMEOUT,
                adapter.edit_preview_message(chat_id, &msg_id, &preview),
            )
            .await
            {
                Ok(Ok(())) => consumer.mark_edit_success_with_text(&msg_id, preview),
                Ok(Err(err)) => consumer.mark_edit_failed_for_error(&err),
                Err(_) => consumer.mark_edit_failed(true),
            }
        } else {
            match tokio::time::timeout(
                STREAM_SEND_TIMEOUT,
                adapter.send_message_tracked(
                    chat_id,
                    &preview,
                    None,
                    SendMessageOptions::non_conversational_threaded(thread_id),
                ),
            )
            .await
            {
                Ok(Ok(Some(msg_id))) => {
                    consumer.mark_edit_success_with_text(&msg_id, preview);
                    stream_manager.set_message_id(stream_id, &msg_id).await;
                }
                Ok(Ok(None)) => {
                    // Adapter sent the preview but exposes no message ID:
                    // remember the visible text so freeze/final only send
                    // the continuation, never the whole segment again.
                    consumer.mark_untracked_preview(preview);
                }
                Ok(Err(err)) => consumer.mark_edit_failed_for_error(&err),
                Err(_) => {
                    // Ambiguous at-most-once: treat preview as visible so
                    // freeze only sends the continuation, never a duplicate.
                    consumer.mark_ambiguous_untracked(preview);
                }
            }
        }
    }

    /// Freeze the current text segment at a tool boundary: deliver it as a
    /// finished message (cursor-less), then reset so later deltas start a
    /// fresh anchor below the tool-progress message. Returns
    /// `(delivered, undelivered)`: only confirmed-delivered text counts as
    /// frozen; the rest is retained for final-stage redelivery. All adapter
    /// calls share the boundary deadline so a hung platform cannot stall
    /// the stream.
    async fn freeze_stream_segment(
        consumer: &mut crate::stream::StreamConsumer,
        adapter: Option<&Arc<dyn PlatformAdapter>>,
        chat_id: &str,
        thread_id: Option<&str>,
        max_units: usize,
        deadline: tokio::time::Instant,
        on_delivered: &mut (dyn FnMut(&str) + Send),
    ) -> (String, String) {
        let segment = consumer.accumulated().to_string();
        let anchor = consumer
            .message_id()
            .filter(|id| !id.is_empty() && *id != "__no_edit__")
            .map(str::to_string);
        let remaining = || deadline.saturating_duration_since(tokio::time::Instant::now());
        if segment.trim().is_empty() {
            if let (Some(adapter), Some(msg_id)) = (adapter, anchor) {
                let budget = remaining().min(Duration::from_secs(3));
                if !budget.is_zero() {
                    let _ = tokio::time::timeout(
                        budget,
                        adapter.delete_message(chat_id, &msg_id),
                    )
                    .await;
                }
            }
            consumer.reset_segment();
            return (segment, String::new());
        }
        let Some(adapter) = adapter else {
            consumer.reset_segment();
            return (String::new(), segment);
        };
        // Untracked preview already visible: only the continuation beyond
        // the visible prefix still needs sending.
        let mut delivered = String::new();
        let send_text;
        if consumer.untracked_preview() {
            let visible = consumer.visible_prefix();
            if visible.is_empty() {
                // Ambiguous preview with no recorded visible text: never
                // resend the whole segment (it may already be showing);
                // retain it for final-stage redelivery accounting.
                consumer.reset_segment();
                return (String::new(), segment);
            }
            if segment.starts_with(&visible) {
                delivered.push_str(&visible);
                on_delivered(&visible);
                send_text = segment[visible.len()..].to_string();
            } else {
                // Adapter reformatted the preview: only the part beyond the
                // longest common prefix is undelivered.
                warn!(chat_id = chat_id, "Untracked preview mismatch; retaining unseen remainder");
                let lcp = visible
                    .char_indices()
                    .zip(segment.char_indices())
                    .take_while(|((_, a), (_, b))| a == b)
                    .last()
                    .map(|((i, c), _)| i + c.len_utf8())
                    .unwrap_or(0);
                let remainder = segment[lcp..].to_string();
                on_delivered(&segment[..lcp]);
                consumer.reset_segment();
                return (segment[..lcp].to_string(), remainder);
            }
        } else {
            send_text = segment.clone();
        }
        let chunks = crate::stream::split_utf16_chunks(&send_text, max_units);
        if chunks.is_empty() {
            // Whole segment already visible via an untracked (ambiguous)
            // preview: we cannot be sure which message shows it, so never
            // edit or resend — cursor residual accepted.
            consumer.reset_segment();
            return (delivered, String::new());
        }
        let mut undelivered = String::new();
        let mut rest_start = 0usize;
        let mut retain_suffix = false;
        // Untracked preview: never edit the anchor to the remainder chunk
        // (that would overwrite the visible prefix); the remainder is sent
        // as a fresh message below and the ambiguous preview keeps its
        // cursor — accepted residual, resending/editing risks duplication.
        if let Some(msg_id) = anchor.filter(|_| !consumer.untracked_preview()) {
            if consumer.last_sent_text() == segment && send_text == segment {
                // Anchor already shows the whole segment cursor-less:
                // no chunk is resent. (visible_prefix() == segment is not
                // enough — the anchor may still carry the streaming
                // cursor, which must be stripped by the edit below.)
                delivered.push_str(&segment);
                on_delivered(&segment);
                rest_start = chunks.len();
            } else if consumer.visible_prefix() == segment {
                // Anchor already shows the whole segment; the edit only
                // strips the streaming cursor. Any outcome (error/timeout)
                // keeps the visible anchor — never delete+resend here,
                // an ambiguous delete could lose the visible segment.
                let budget = remaining().min(Duration::from_secs(3));
                if !budget.is_zero() {
                    let _ = tokio::time::timeout(
                        budget,
                        adapter.edit_message(chat_id, &msg_id, &segment),
                    )
                    .await;
                }
                delivered.push_str(&segment);
                on_delivered(&segment);
                rest_start = chunks.len();
            } else {
                let budget = remaining().min(STREAM_SEND_TIMEOUT);
                match tokio::time::timeout(
                    budget,
                    adapter.edit_message(chat_id, &msg_id, &chunks[0]),
                )
                .await
                {
                    Ok(Ok(())) => {
                        delivered.push_str(&chunks[0]);
                        on_delivered(&chunks[0]);
                        rest_start = 1;
                    }
                    Ok(Err(err)) => {
                        warn!(chat_id = chat_id, error = %err, "Segment freeze edit failed; deleting anchor before resend");
                        let deleted = matches!(
                            tokio::time::timeout(
                                remaining().min(Duration::from_secs(3)),
                                adapter.delete_message(chat_id, &msg_id),
                            )
                            .await,
                            Ok(Ok(true))
                        );
                        if !deleted {
                            // Anchor may still show the segment: never send
                            // a second copy of chunk 0. The retained anchor
                            // may keep its streaming cursor — accepted
                            // residual; the edit already failed once.
                            warn!(chat_id = chat_id, "Anchor delete failed; keeping visible anchor, sending only the unseen remainder");
                            let visible = consumer.visible_prefix();
                            if !visible.is_empty() && chunks[0].starts_with(&visible) {
                                // Deterministic edit failure: anchor still
                                // shows only the visible prefix; the unseen
                                // remainder must be redelivered, not lost.
                                delivered.push_str(&visible);
                                on_delivered(&visible);
                                undelivered.push_str(&chunks[0][visible.len()..]);
                                rest_start = 1;
                                retain_suffix = true;
                            } else {
                                // Visible text cannot be matched to chunk 0:
                                // retain it and the suffix for final delivery
                                // instead of falsely claiming delivery.
                                warn!(chat_id = chat_id, "Visible prefix mismatch; retaining unseen remainder");
                                let lcp = longest_common_prefix_len(&visible, &chunks[0]);
                                undelivered.push_str(&chunks[0][lcp..]);
                                rest_start = 1;
                                retain_suffix = true;
                            }
                        }
                    }
                    Err(_) => {
                        let confirmed = matches!(
                            tokio::time::timeout(
                                remaining().min(STREAM_SEND_TIMEOUT),
                                adapter.edit_message(chat_id, &msg_id, &chunks[0]),
                            )
                            .await,
                            Ok(Ok(()))
                        );
                        if confirmed {
                            delivered.push_str(&chunks[0]);
                            on_delivered(&chunks[0]);
                            rest_start = 1;
                        } else {
                        warn!(chat_id = chat_id, "Segment freeze edit timed out; deleting anchor before resend");
                        let deleted = matches!(
                            tokio::time::timeout(
                                remaining().min(Duration::from_secs(3)),
                                adapter.delete_message(chat_id, &msg_id),
                            )
                            .await,
                            Ok(Ok(true))
                        );
                        if !deleted {
                            warn!(chat_id = chat_id, "Anchor delete failed; keeping visible anchor, sending only the unseen remainder");
                            let visible = consumer.visible_prefix();
                            if !visible.is_empty() && chunks[0].starts_with(&visible) {
                                // Anchor content unconfirmed (edit may have
                                // applied): never resend a suffix that may
                                // already be visible.
                                delivered.push_str(&chunks[0]);
                                on_delivered(&chunks[0]);
                                rest_start = 1;
                                // Not a user-warning failure: suffix is
                                // retained in undelivered for final
                                // redelivery (order protection only);
                                // warning fires only if redelivery
                                // confirm-fails in the pending queue.
                                retain_suffix = true;
                            } else {
                                // Visible text cannot be matched to chunk 0:
                                // retain it and the suffix for final delivery
                                // instead of falsely claiming delivery.
                                warn!(chat_id = chat_id, "Visible prefix mismatch; retaining unseen remainder");
                                let lcp = longest_common_prefix_len(&visible, &chunks[0]);
                                undelivered.push_str(&chunks[0][lcp..]);
                                rest_start = 1;
                                retain_suffix = true;
                            }
                        }
                        }
                    }
                }
            }
        }
        for chunk in &chunks[rest_start..] {
            if retain_suffix {
                // Keep visible order: once a chunk fails, the whole suffix
                // is retained for final redelivery instead of leapfrogging.
                undelivered.push_str(chunk);
                continue;
            }
            if chunk.trim().is_empty() {
                delivered.push_str(chunk);
                on_delivered(chunk);
                continue;
            }
            let budget = remaining().min(STREAM_SEND_TIMEOUT);
            if budget.is_zero() {
                undelivered.push_str(chunk);
                retain_suffix = true;
                continue;
            }
            match tokio::time::timeout(
                budget,
                adapter.send_message_tracked(
                    chat_id,
                    chunk,
                    None,
                    SendMessageOptions::non_conversational_threaded(thread_id),
                ),
            )
            .await
            {
                Ok(Ok(_)) => {
                    delivered.push_str(chunk);
                    on_delivered(chunk);
                }
                Ok(Err(err)) => {
                    warn!(chat_id = chat_id, error = %err, "Segment freeze send failed");
                    undelivered.push_str(chunk);
                    retain_suffix = true;
                }
                Err(_) => {
                    // Ambiguous: platform may have delivered it. At-most-once
                    // here avoids a visible duplicate.
                    warn!(chat_id = chat_id, "Segment freeze send timed out; treating as delivered to avoid duplicate");
                    delivered.push_str(chunk);
                    on_delivered(chunk);
                    // Ambiguous timeout treated as delivered: log only,
                    // no user warning. Retain suffix for final redelivery
                    // so a late-arriving chunk cannot be leapfrogged.
                    retain_suffix = true;
                }
            }
        }
        consumer.reset_segment();
        // Ambiguous preview treated as delivered: no user warning.
        let _ = consumer.take_ambiguous_notice();
        (delivered, undelivered)
    }

    /// Spawn a single ordered drain loop for a streaming turn. Text deltas and
    /// tool boundaries share one channel so visible order == event order:
    /// explanation segment, tool message, next explanation segment, ...
    /// Returns the live consumer, delivered frozen segments, and any
    /// undelivered frozen text retained for final-stage redelivery.
    fn spawn_stream_drain_loop(
        &self,
        mut event_rx: tokio::sync::mpsc::UnboundedReceiver<StreamTurnEvent>,
        adapter: Option<Arc<dyn PlatformAdapter>>,
        stream_id: String,
        platform: String,
        chat_id: String,
        thread_id: Option<String>,
        shared_frozen: Arc<StdMutex<SharedStreamState>>,
    ) -> tokio::task::JoinHandle<(
        crate::stream::StreamConsumer,
        Vec<String>,
        Vec<PendingDelivery>,
    )> {
        let stream_manager = self.stream_manager.clone();
        let stream_config = self.config.streaming.clone();
        let max_units = stream_config.max_message_length;
        tokio::spawn(async move {
            let mut consumer =
                crate::stream::StreamConsumer::new(&platform, &chat_id, stream_config);
            let mut frozen_segments: Vec<String> = Vec::new();
            // Ordered degraded-mode queue: undelivered text segments and
            // tool messages in original event order.
            let mut pending_delivery: Vec<PendingDelivery> = Vec::new();
            // Circuit breaker: after a delivery failure, stop mid-turn text
            // segmenting (buffer only) so later text cannot leapfrog the
            // undelivered segment. Tool messages stay decoupled and are
            // still sent in event order.
            let mut degraded = false;
            let mut update_degraded = false;
            let mut turn_budget_left = STREAM_TURN_BOUNDARY_BUDGET;
            let started_at = tokio::time::Instant::now();
            let tick_ms = consumer.config().edit_interval_ms.clamp(10, 50);
            let mut ticker = tokio::time::interval(Duration::from_millis(tick_ms));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Publish live state continuously so an abort/panic fallback
            // never re-sends delivered text or loses the buffered tail.
            let publish = |frozen: &Vec<String>,
                           live: &str,
                           pending: &Vec<PendingDelivery>,
                           visible_prefix_state: &str,
                           anchor_message_id: Option<&str>,
                           untracked_preview: bool| {
                {
                    let mut shared = shared_frozen
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    *shared = SharedStreamState {
                        frozen_segments: frozen.clone(),
                        live_pending: live.to_string(),
                        pending_delivery: pending.clone(),
                        visible_prefix_state: visible_prefix_state.to_string(),
                        inflight_delivered: String::new(),
                        anchor_message_id: anchor_message_id.map(str::to_string),
                        untracked_preview,
                    };
                }
            };
            // Buffer the current segment into the FIFO without re-sending
            // the part already visible on its anchor/preview.
            let enqueue_buffered_segment =
                |consumer: &mut crate::stream::StreamConsumer,
                 frozen: &mut Vec<String>,
                 pending: &mut Vec<PendingDelivery>| {
                    let segment = consumer.accumulated().to_string();
                    // visible_prefix() is last_sent_text minus cursor: the
                    // exact text already shown on the tracked anchor or
                    // untracked preview.
                    let visible = consumer.visible_prefix();
                    let lcp = longest_common_prefix_len(&visible, &segment);
                    let remainder = if lcp > 0 {
                        frozen.push(segment[..lcp].to_string());
                        segment[lcp..].to_string()
                    } else {
                        segment
                    };
                    if !remainder.trim().is_empty() {
                        pending.push(PendingDelivery::Text(remainder));
                    }
                    consumer.reset_segment();
                };
            // Exact text already shown on the tracked anchor or untracked
            // preview (last_sent_text minus cursor).
            let visible_prefix_state = |consumer: &crate::stream::StreamConsumer| {
                consumer.visible_prefix()
            };

            'drain: loop {
                tokio::select! {
                    biased;
                    maybe_event = event_rx.recv() => {
                        let Some(event) = maybe_event else {
                            break;
                        };
                        let mut pending = vec![event];
                        while let Ok(extra) = event_rx.try_recv() {
                            pending.push(extra);
                        }
                        let pending_len = pending.len();
                        for (idx, event) in pending.into_iter().enumerate() {
                            match event {
                                StreamTurnEvent::Delta(chunk) => {
                                    consumer.on_delta(&chunk);
                                    // In-memory bookkeeping only; still bounded
                                    // so it can never stall the drain loop.
                                    if !update_degraded {
                                        // Whole-turn: first slow update disables
                                        // further bookkeeping waits.
                                        if tokio::time::timeout(
                                            Duration::from_millis(200),
                                            stream_manager.update_stream(&stream_id, &chunk),
                                        )
                                        .await
                                        .is_err()
                                        {
                                            update_degraded = true;
                                        }
                                    }
                                    publish(
                                        &frozen_segments,
                                        consumer.accumulated(),
                                        &pending_delivery,
                                        &visible_prefix_state(&consumer),
                                        consumer.message_id(),
                                        consumer.untracked_preview(),
                                    );
                                }
                                StreamTurnEvent::ToolBoundary(tool_progress) => {
                                    let boundary_started = tokio::time::Instant::now();
                                    if degraded {
                                        // Ordered FIFO: buffer the finished text
                                        // segment, then the tool message; nothing
                                        // newer may leapfrog the queue.
                                        enqueue_buffered_segment(
                                            &mut consumer,
                                            &mut frozen_segments,
                                            &mut pending_delivery,
                                        );
                                        if let Some((message, parse_mode)) = tool_progress {
                                            pending_delivery
                                                .push(PendingDelivery::Tool(message, parse_mode));
                                        }
                                    } else if turn_budget_left.is_zero() {
                                        degraded = true;
                                        warn!(chat_id = %chat_id, "Turn boundary budget exhausted; buffering for final delivery");
                                        enqueue_buffered_segment(
                                            &mut consumer,
                                            &mut frozen_segments,
                                            &mut pending_delivery,
                                        );
                                        if let Some((message, parse_mode)) = tool_progress {
                                            pending_delivery
                                                .push(PendingDelivery::Tool(message, parse_mode));
                                        }
                                    } else {
                                        let deadline = boundary_started
                                            + STREAM_BOUNDARY_BUDGET.min(turn_budget_left);
                                        // Incremental publish: each delivered chunk
                                        // is recorded immediately and the live
                                        // remainder shrinks, so an abort mid-freeze
                                        // cannot duplicate it.
                                        // Pre-register the tool message before
                                        // freeze: panic anywhere in this
                                        // boundary must not lose it.
                                        // Ordered preregistration: unseen segment
                                        // remainder first, then the tool item.
                                        let visible_now = visible_prefix_state(&consumer);
                                        let accumulated_now =
                                            consumer.accumulated().to_string();
                                        let lcp_now = longest_common_prefix_len(
                                            &visible_now,
                                            &accumulated_now,
                                        );
                                        // Anchor may be deleted during freeze:
                                        // preregister the full segment so an
                                        // abort cannot lose the visible part.
                                        let unseen_segment =
                                            if consumer.message_id().is_some() {
                                                accumulated_now.clone()
                                            } else {
                                                accumulated_now[lcp_now..].to_string()
                                            };
                                        let segment_item_index = if unseen_segment.trim().is_empty() {
                                            usize::MAX
                                        } else {
                                            pending_delivery.len()
                                        };
                                        let mut preregistered = pending_delivery.clone();
                                        if !unseen_segment.trim().is_empty() {
                                            preregistered
                                                .push(PendingDelivery::Text(unseen_segment));
                                        }
                                        if let Some((message, parse_mode)) = &tool_progress {
                                            preregistered.push(PendingDelivery::Tool(
                                                message.clone(),
                                                parse_mode.clone(),
                                            ));
                                        }
                                        publish(&frozen_segments, "", &preregistered, &visible_now, consumer.message_id(), consumer.untracked_preview());
                                        let shared_cb = shared_frozen.clone();
                                        let cb_frozen = frozen_segments.clone();
                                        let mut cb_inflight = String::new();
                                        let mut cb_anchor: Option<String> = consumer.message_id().map(str::to_string);
                                        let cb_segment = consumer.accumulated().to_string();
                                        let cb_visible_len = visible_now.len();
                                        let cb_untracked = consumer.untracked_preview();
                                        let mut cb_delivered_total = 0usize;
                                        let mut cb_pending_delivery = preregistered.clone();
                                        let mut on_delivered = move |chunk: &str| {
                                            // Anchor becomes a frozen message
                                            // once delivery is confirmed.
                                            cb_anchor = None;
                                            cb_inflight.push_str(chunk);
                                            cb_delivered_total += chunk.len();
                                            // Offset accounting: anchor chunks
                                            // include the visible prefix,
                                            // untracked chunks are remainder only.
                                            // on_delivered totals already include
                                            // the visible prefix on both paths.
                                            let _ = (cb_untracked, cb_visible_len);
                                            // Callback totals are absolute
                                            // confirmed offsets (visible prefix
                                            // or actual LCP included by caller).
                                            let upto =
                                                cb_delivered_total.min(cb_segment.len());
                                            if let Some(PendingDelivery::Text(item)) =
                                                cb_pending_delivery.get_mut(segment_item_index)
                                            {
                                                *item = cb_segment[upto..].to_string();
                                            }
                                            cb_pending_delivery.retain(|item| {
                                                !matches!(
                                                    item,
                                                    PendingDelivery::Text(t)
                                                        if t.trim().is_empty()
                                                )
                                            });
                                            {
                                                let mut shared = shared_cb
                                                    .lock()
                                                    .unwrap_or_else(|poisoned| {
                                                        poisoned.into_inner()
                                                    });
                                                *shared = SharedStreamState {
                                                    frozen_segments: cb_frozen.clone(),
                                                    live_pending: String::new(),
                                                    pending_delivery: cb_pending_delivery.clone(),
                                                    visible_prefix_state: cb_inflight.clone(),
                                                    inflight_delivered: cb_inflight.clone(),
                                                    anchor_message_id: cb_anchor.clone(),
                                                    untracked_preview: cb_untracked,
                                                };
                                            }
                                        };
                                        let (delivered, undelivered) =
                                            Self::freeze_stream_segment(
                                                &mut consumer,
                                                adapter.as_ref(),
                                                &chat_id,
                                                thread_id.as_deref(),
                                                max_units,
                                                deadline,
                                                &mut on_delivered,
                                            )
                                            .await;
                                        if !delivered.trim().is_empty() {
                                            frozen_segments.push(delivered);
                                        }
                                        if !undelivered.trim().is_empty() {
                                            pending_delivery
                                                .push(PendingDelivery::Text(undelivered));
                                            degraded = true;
                                            warn!(chat_id = %chat_id, "Segment delivery failed; buffering in order for final delivery");
                                        }
                                        // Tool message: sent in place only while
                                        // the queue is empty; any failure joins
                                        // the FIFO and degrades the turn.
                                        if let Some((message, parse_mode)) = tool_progress {
                                            if degraded {
                                                pending_delivery.push(PendingDelivery::Tool(
                                                    message, parse_mode,
                                                ));
                                            } else {
                                                let budget = deadline
                                                    .saturating_duration_since(
                                                        tokio::time::Instant::now(),
                                                    )
                                                    .min(STREAM_SEND_TIMEOUT);
                                                // Timeout is ambiguous (may have
                                                // delivered): never auto-resend.
                                                enum ToolSend {
                                                    Sent,
                                                    Failed,
                                                    Ambiguous,
                                                }
                                                let outcome = if budget.is_zero() {
                                                    ToolSend::Failed
                                                } else if let Some(adapter) = adapter.as_ref() {
                                                    match tokio::time::timeout(
                                                        budget,
                                                        adapter.send_message_tracked(
                                                            &chat_id,
                                                            &message,
                                                            parse_mode.clone(),
                                                            SendMessageOptions::non_conversational_threaded(
                                                                thread_id.as_deref(),
                                                            ),
                                                        ),
                                                    )
                                                    .await
                                                    {
                                                        Ok(Ok(_)) => ToolSend::Sent,
                                                        Ok(Err(_)) => ToolSend::Failed,
                                                        Err(_) => ToolSend::Ambiguous,
                                                    }
                                                } else {
                                                    ToolSend::Failed
                                                };
                                                match outcome {
                                                    ToolSend::Sent => {
                                                        // Remove preregistered
                                                        // tool from shared state
                                                        // immediately.
                                                        publish(
                                                            &frozen_segments,
                                                            "",
                                                            &pending_delivery,
                                                            "",
                                                            None,
                                                            false,
                                                        );
                                                    }
                                                    ToolSend::Failed => {
                                                        warn!(chat_id = %chat_id, "Tool progress not delivered in place; buffering in order");
                                                        pending_delivery.push(
                                                            PendingDelivery::Tool(
                                                                message, parse_mode,
                                                            ),
                                                        );
                                                        degraded = true;
                                                    }
                                                    ToolSend::Ambiguous => {
                                                        warn!(chat_id = %chat_id, "Tool progress send timed out; not resending to avoid duplicate");
                                                        pending_delivery.push(
                                                            PendingDelivery::Text(
                                                                "⚠️ 一条工具进度消息可能已送达。".to_string(),
                                                            ),
                                                        );
                                                        degraded = true;
                                                        publish(
                                                            &frozen_segments,
                                                            "",
                                                            &pending_delivery,
                                                            "",
                                                            None,
                                                            false,
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    turn_budget_left = turn_budget_left
                                        .saturating_sub(boundary_started.elapsed());
                                    publish(
                                        &frozen_segments,
                                        consumer.accumulated(),
                                        &pending_delivery,
                                        &visible_prefix_state(&consumer),
                                        consumer.message_id(),
                                        consumer.untracked_preview(),
                                    );
                                }
                                StreamTurnEvent::Finish => {
                                    let late_in_batch = pending_len - idx - 1;
                                    if late_in_batch > 0 {
                                        warn!(chat_id = %chat_id, late_events = late_in_batch, "Dropped stream events after Finish in same batch");
                                    }
                                    break 'drain;
                                }
                            }
                        }
                        let elapsed = started_at.elapsed().as_millis() as u64;
                        if !degraded && consumer.should_flush_with_elapsed(Some(elapsed)) {
                            // No outer timeout: cancelling flush mid-send
                            // would lose preview state. Internal send timeout
                            // bounds it; elapsed counts against turn budget.
                            Self::flush_stream_preview(
                                &mut consumer,
                                adapter.as_ref(),
                                &stream_manager,
                                &stream_id,
                                &chat_id,
                                thread_id.as_deref(),
                            )
                            .await;
                        }
                    }
                    _ = ticker.tick() => {
                        let elapsed = started_at.elapsed().as_millis() as u64;
                        if !degraded && consumer.should_flush_with_elapsed(Some(elapsed)) {
                            // No outer timeout: cancelling flush mid-send
                            // would lose preview state. Internal send timeout
                            // bounds it; elapsed counts against turn budget.
                            Self::flush_stream_preview(
                                &mut consumer,
                                adapter.as_ref(),
                                &stream_manager,
                                &stream_id,
                                &chat_id,
                                thread_id.as_deref(),
                            )
                            .await;
                        }
                    }
                }
            }
            let mut late = 0usize;
            while event_rx.try_recv().is_ok() {
                late += 1;
            }
            if late > 0 {
                warn!(chat_id = %chat_id, late_events = late, "Dropped stream events arriving after Finish");
            }
            // Live tail stays in the consumer: final-stage tail construction
            // takes it exactly once (never also via undelivered_text).
            publish(
                &frozen_segments,
                consumer.accumulated(),
                &pending_delivery,
                &visible_prefix_state(&consumer),
                consumer.message_id(),
                consumer.untracked_preview(),
            );
            (consumer, frozen_segments, pending_delivery)
        })
    }

    async fn cleanup_streaming_preview(
        &self,
        platform: &str,
        chat_id: &str,
        consumer: &crate::stream::StreamConsumer,
    ) {
        let Some(msg_id) = consumer
            .message_id()
            .filter(|id| !id.is_empty() && *id != "__no_edit__")
        else {
            return;
        };
        if let Some(adapter) = self.get_adapter(platform).await {
            if let Err(err) = adapter.delete_message(chat_id, msg_id).await {
                debug!(
                    platform = platform,
                    chat_id = chat_id,
                    message_id = msg_id,
                    error = %err,
                    "Best-effort streaming preview cleanup failed"
                );
            }
        }
    }

    async fn finalize_streaming_response(
        &self,
        incoming: &IncomingMessage,
        reply_thread_id: Option<&str>,
        response: &str,
        consumer: &mut crate::stream::StreamConsumer,
    ) -> Result<(), GatewayError> {
        if response.trim().is_empty() {
            self.cleanup_streaming_preview(&incoming.platform, &incoming.chat_id, consumer)
                .await;
            return Ok(());
        }
        let adapter = self.get_adapter(&incoming.platform).await.ok_or_else(|| {
            GatewayError::Platform(format!(
                "No adapter registered for platform: {}",
                incoming.platform
            ))
        })?;
        let (_, media_files) = extract_media_markers(response);
        let (_, inline_images) = extract_inline_images(response);
        if !media_files.is_empty() || !inline_images.is_empty() {
            self.cleanup_streaming_preview(&incoming.platform, &incoming.chat_id, consumer)
                .await;
            return self
                .send_notify_message_threaded(
                    &incoming.platform,
                    &incoming.chat_id,
                    response,
                    None,
                    reply_thread_id,
                )
                .await;
        }

        let Some(msg_id) = consumer
            .message_id()
            .filter(|id| !id.is_empty() && *id != "__no_edit__")
            .map(str::to_string)
        else {
            return self
                .send_notify_message_threaded(
                    &incoming.platform,
                    &incoming.chat_id,
                    response,
                    None,
                    reply_thread_id,
                )
                .await;
        };

        if consumer.should_send_fresh_final(true) {
            let _ = adapter.delete_message(&incoming.chat_id, &msg_id).await;
            return self
                .send_notify_message_threaded(
                    &incoming.platform,
                    &incoming.chat_id,
                    response,
                    None,
                    reply_thread_id,
                )
                .await;
        }

        let max_units = self.config.streaming.max_message_length;
        let fits_single = adapter.fits_single_message(response, max_units);
        if fits_single {
            if consumer.last_sent_text() == response {
                consumer.mark_final_edit_success(&msg_id, response);
                return Ok(());
            }
            match adapter
                .edit_message(&incoming.chat_id, &msg_id, response)
                .await
            {
                Ok(()) => {
                    consumer.mark_final_edit_success(&msg_id, response);
                    return Ok(());
                }
                Err(err) => {
                    if consumer.visible_prefix() == response {
                        // Anchor already shows the full response; the edit
                        // that would strip a trailing streaming cursor just
                        // failed. Keep the anchor (cursor residual accepted)
                        // rather than delete+resend, which could lose the
                        // visible response if the resend fails.
                        consumer.mark_done();
                        return Ok(());
                    }
                    warn!(
                        platform = %incoming.platform,
                        chat_id = %incoming.chat_id,
                        message_id = %msg_id,
                        error = %err,
                        "Final in-place edit failed; replacing preview with final message"
                    );
                    let _ = adapter.delete_message(&incoming.chat_id, &msg_id).await;
                    return self
                        .send_notify_message_threaded(
                            &incoming.platform,
                            &incoming.chat_id,
                            response,
                            None,
                            reply_thread_id,
                        )
                        .await;
                }
            }
        }

        // Response exceeds single-message edit budget: finalize chunk 0 in place
        // on the anchor and send only overflow continuation chunks.
        let chunks = crate::stream::split_utf16_chunks(response, max_units);
        let Some((first, rest)) = chunks.split_first() else {
            return Ok(());
        };
        if let Err(err) = adapter
            .edit_message(&incoming.chat_id, &msg_id, first)
            .await
        {
            warn!(
                platform = %incoming.platform,
                chat_id = %incoming.chat_id,
                message_id = %msg_id,
                error = %err,
                "Overflow anchor edit failed; replacing preview with full chunked reply"
            );
            let _ = adapter.delete_message(&incoming.chat_id, &msg_id).await;
            return self
                .send_notify_message_threaded(
                    &incoming.platform,
                    &incoming.chat_id,
                    response,
                    None,
                    reply_thread_id,
                )
                .await;
        }
        consumer.mark_final_edit_success(&msg_id, first);
        for tail_chunk in rest {
            if tail_chunk.trim().is_empty() {
                continue;
            }
            self.send_notify_message_threaded(
                &incoming.platform,
                &incoming.chat_id,
                tail_chunk,
                None,
                reply_thread_id,
            )
            .await?;
        }
        Ok(())
    }

    /// Streaming message routing: progressively edit one anchor message as tokens arrive.
    async fn route_streaming(&self, turn: TurnDeliveryContext<'_>) -> Result<(), GatewayError> {
        let TurnDeliveryContext {
            incoming,
            messages,
            native_images,
            session_key,
            browser,
            generation,
            fence,
        } = turn;
        self.emit_hook_event(
            "agent:start",
            serde_json::json!({
                "platform": incoming.platform,
                "chat_id": incoming.chat_id,
                "user_id": incoming.user_id,
                "session_id": session_key,
                "streaming": true
            }),
        )
        .await;
        let deferred_messages = Arc::new(StdMutex::new(Vec::new()));
        let deferred_release = Arc::new(AtomicBool::new(false));
        let mut runtime_context = self
            .build_runtime_context(incoming, session_key, browser, generation)
            .await;
        runtime_context.native_images = native_images;
        runtime_context.deferred_post_delivery_messages = Some(deferred_messages.clone());
        runtime_context.deferred_post_delivery_released = Some(deferred_release.clone());
        let context_handler = self.streaming_handler_with_context.read().await.clone();
        let legacy_messages = self
            .inject_runtime_hints(session_key, messages.clone())
            .await;

        let reply_thread_id = Self::reply_thread_id(incoming).map(str::to_string);
        let pending_reply = self
            .reply_begin(incoming, session_key, fence.clone())
            .await?;

        let stream_handle = self
            .stream_manager
            .start_stream(&incoming.platform, &incoming.chat_id)
            .await;
        let stream_id = stream_handle.id;

        let adapter_snapshot = self.get_adapter(&incoming.platform).await;
        let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel::<StreamTurnEvent>();
        let boundary_tx = event_tx.clone();
        runtime_context.stream_segment_boundary = Some(StreamSegmentBoundary(Arc::new(
            move |tool_progress| {
                let _ = boundary_tx.send(StreamTurnEvent::ToolBoundary(tool_progress));
            },
        )));
        let shared_frozen = Arc::new(StdMutex::new(SharedStreamState::default()));
        let mut drain_handle = self.spawn_stream_drain_loop(
            event_rx,
            adapter_snapshot,
            stream_id.clone(),
            incoming.platform.clone(),
            incoming.chat_id.clone(),
            reply_thread_id.clone(),
            shared_frozen.clone(),
        );

        let finish_tx = event_tx.clone();
        let on_chunk: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |chunk: String| {
            let _ = event_tx.send(StreamTurnEvent::Delta(chunk));
        });

        let mut typing_guard = self.start_typing_indicator(incoming).await;
        let response_result = if let Some(handler) = context_handler {
            handler(messages, runtime_context, on_chunk.clone()).await
        } else {
            let handler = self.streaming_handler.read().await;
            match handler.as_ref() {
                Some(handler) => handler(legacy_messages, on_chunk.clone()).await,
                None => Err(GatewayError::Platform(
                    "No streaming handler configured".into(),
                )),
            }
        };
        drop(on_chunk);
        // Explicit close: never depend on every boundary sender clone held by
        // agent callbacks being dropped.
        let _ = finish_tx.send(StreamTurnEvent::Finish);
        drop(finish_tx);
        if let Some(guard) = typing_guard.as_mut() {
            guard.stop();
        }

        let fallback_consumer = |shared: &Arc<StdMutex<SharedStreamState>>| {
            let state = shared
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            // Live text already visible on the anchor/preview must not be
            // re-sent: only its unseen continuation joins the queue.
            let pending = state.pending_delivery;
            let mut frozen = state.frozen_segments;
            if !state.inflight_delivered.trim().is_empty() {
                frozen.push(state.inflight_delivered.clone());
            }
            // Live tail restored into the consumer exactly once; never also
            // queued as pending (that would duplicate it).
            let mut consumer = crate::stream::StreamConsumer::new(
                &incoming.platform,
                &incoming.chat_id,
                self.config.streaming.clone(),
            );
            consumer.restore_snapshot(
                state.live_pending.clone(),
                state.visible_prefix_state.clone(),
                state.anchor_message_id.clone(),
                state.untracked_preview,
            );
            (consumer, frozen, pending)
        };
        let (mut consumer, frozen_segments, pending_delivery) =
            match tokio::time::timeout(Duration::from_secs(30), &mut drain_handle).await {
                Ok(Ok(result)) => result,
                Ok(Err(_)) => fallback_consumer(&shared_frozen),
                Err(_) => {
                    // Abort and confirm the drain task stopped before final
                    // send, so it cannot race the summary; retain the frozen
                    // state it already published.
                    warn!("Stream drain loop timed out; aborting before final send");
                    drain_handle.abort();
                    let _ = drain_handle.await;
                    fallback_consumer(&shared_frozen)
                }
            };
        self.stream_manager.finish_stream(&stream_id).await;

        let response = match response_result {
            Ok(text) => text,
            Err(e) => {
                self.cleanup_streaming_preview(&incoming.platform, &incoming.chat_id, &consumer)
                    .await;
                self.reply_finish(pending_reply, fence.clone()).await;
                self.emit_hook_event(
                    "agent:end",
                    serde_json::json!({
                        "platform": incoming.platform,
                        "chat_id": incoming.chat_id,
                        "user_id": incoming.user_id,
                        "session_id": session_key,
                        "streaming": true,
                        "success": false,
                        "error": e.to_string()
                    }),
                )
                .await;
                return Err(e);
            }
        };

        // Add assistant response to session
        if self
            .session_manager
            .update_turn_messages(session_key, generation, |messages| {
                messages.push(Message::assistant(&response));
            })
            .await
            .is_some()
        {
            self.bump_output_usage(session_key, response.chars().count())
                .await;
        }
        // Segments frozen at tool boundaries are already visible in order;
        // finalize only the unfrozen tail so the full response is never
        // re-edited into the first anchor message.
        let mut tail_context = frozen_segments.clone();
        if !pending_delivery.is_empty() {
            tail_context.push("pending".to_string());
        }
        let tail =
            stream_tail_after_frozen(&tail_context, &response, consumer.accumulated());
        // Ordered degraded queue first, ahead of the final tail. Bounded
        // per-item/total; each piece gets one retry, and a still-failing
        // piece stops the queue (nothing leapfrogs it) with a visible
        // degradation notice before the tail.
        let mut pending_state = deliver_pending_queue(
            &pending_delivery,
            self.config.streaming.max_message_length,
            STREAM_SEND_TIMEOUT,
            |text, parse_mode| {
                let platform = incoming.platform.clone();
                let chat_id = incoming.chat_id.clone();
                let thread_id = reply_thread_id.clone();
                async move {
                    self.send_notify_message_threaded(
                        &platform,
                        &chat_id,
                        &text,
                        parse_mode,
                        thread_id.as_deref(),
                    )
                    .await
                    .map_err(|e| e.to_string())
                }
            },
        )
        .await;
        if consumer.take_ambiguous_notice() {
            pending_state.ambiguous_items += 1;
        }
        if pending_state.ambiguous_items > 0 {
            warn!(chat_id = %incoming.chat_id, ambiguous_items = pending_state.ambiguous_items, "Ambiguous deliveries treated as delivered; not warning user");
        }
        if pending_state.failed_items > 0 {
            warn!(chat_id = %incoming.chat_id, failed_items = pending_state.failed_items, failed_bytes = pending_state.failed_bytes, "Pending delivery incomplete; notifying user");
            let notice = pending_failure_notice(pending_state.failed_items);
            let _ = tokio::time::timeout(
                STREAM_SEND_TIMEOUT,
                self.send_notify_message_threaded(
                    &incoming.platform,
                    &incoming.chat_id,
                    &notice,
                    None,
                    reply_thread_id.as_deref(),
                ),
            )
            .await;
        }
        if tail.trim().is_empty() {
            self.cleanup_streaming_preview(&incoming.platform, &incoming.chat_id, &consumer)
                .await;
        } else {
            self.reply_begin_send_fenced(pending_reply.as_ref(), &response, fence.clone())
                .await?;
            self.finalize_streaming_response(
                incoming,
                reply_thread_id.as_deref(),
                &tail,
                &mut consumer,
            )
            .await?;
        }
        self.reply_finish(pending_reply, fence).await;
        self.flush_post_delivery_messages(
            &incoming.platform,
            &incoming.chat_id,
            reply_thread_id.as_deref(),
            deferred_messages,
            deferred_release,
        )
        .await;
        self.emit_hook_event(
            "agent:end",
            serde_json::json!({
                "platform": incoming.platform,
                "chat_id": incoming.chat_id,
                "user_id": incoming.user_id,
                "session_id": session_key,
                "streaming": true,
                "success": true,
                "response_chars": response.chars().count()
            }),
        )
        .await;

        Ok(())
    }

    async fn inject_runtime_hints(
        &self,
        session_key: &str,
        messages: Vec<Message>,
    ) -> Vec<Message> {
        let default_model = self.default_model.read().await.clone();
        let (state, pending_system_notes) = {
            let mut states = self.runtime_state.write().await;
            let state = states.entry(session_key.to_string()).or_default();
            let pending = std::mem::take(&mut state.pending_system_notes);
            (state.clone(), pending)
        };

        let mut hints = Vec::new();
        if let Some(model) = state.model.or(default_model) {
            hints.push(format!("model={}", model));
        }
        if let Some(provider) = state.provider {
            hints.push(format!("provider={}", provider));
        }
        if let Some(profile) = state.profile {
            hints.push(format!("profile={}", profile));
        }
        if let Some(branch) = state.branch {
            hints.push(format!("branch={}", branch));
        }
        if let Some(service_tier) = state
            .service_tier
            .or_else(|| normalize_service_tier(self.config.service_tier.as_deref()))
        {
            hints.push(format!("service_tier={service_tier}"));
        }
        if hints.is_empty() && pending_system_notes.is_empty() {
            return messages;
        }

        let mut out = Vec::with_capacity(messages.len() + 1 + pending_system_notes.len());
        if !hints.is_empty() {
            out.push(Message::system(format!(
                "[gateway_runtime]\n{}",
                hints.join("\n")
            )));
        }
        for note in pending_system_notes {
            out.push(Message::system(note));
        }
        out.extend(messages);
        out
    }

    async fn build_runtime_context(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
        browser: Option<BrowserLease>,
        generation: &SessionGeneration,
    ) -> GatewayRuntimeContext {
        let default_model = self.default_model.read().await.clone();
        let state = self
            .runtime_state
            .read()
            .await
            .get(session_key)
            .cloned()
            .unwrap_or_default();
        let mcp_reload_generation = *self.mcp_reload_generation.read().await;
        let model_override = state.model;
        let service_tier_override = state.service_tier;

        GatewayRuntimeContext {
            session_key: session_key.to_string(),
            logical_session_id: self
                .session_manager
                .logical_session_id(session_key, generation)
                .await,
            browser,
            session_generation: Some(generation.clone()),
            platform: incoming.platform.clone(),
            chat_id: incoming.chat_id.clone(),
            thread_id: incoming.thread_id.clone(),
            user_id: incoming.user_id.clone(),
            model: model_override.clone().or(default_model),
            model_override,
            provider: state.provider,
            profile: state.profile,
            branch: state.branch,
            personality: state.personality,
            home: state.home,
            service_tier: service_tier_override
                .clone()
                .or_else(|| normalize_service_tier(self.config.service_tier.as_deref())),
            service_tier_override,
            tool_progress: state.tool_progress,
            verbose: state.verbose,
            yolo: self
                .session_manager
                .with_current_generation(session_key, Some(generation.clone()), || {
                    hermes_tools::approval::is_session_yolo_enabled(session_key)
                })
                .await
                .unwrap_or(false),
            reasoning: state.reasoning,
            mcp_reload_generation,
            native_images: Vec::new(),
            busy_control: Some(BusyControlRegistration::new(
                session_key,
                self.busy_sessions.clone(),
            )),
            deferred_post_delivery_messages: None,
            deferred_post_delivery_released: None,
            stream_segment_boundary: None,
        }
    }
    fn reply_thread_id(incoming: &IncomingMessage) -> Option<&str> {
        incoming
            .thread_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
    }

    /// Make a callback that defers notifications whilst the turn has a pending reply.
    pub fn post_delivery_notify_callback(
        self: &Arc<Self>,
        context: &GatewayRuntimeContext,
    ) -> Arc<dyn Fn(&str) + Send + Sync> {
        let queue = context.deferred_post_delivery_messages.clone();
        let released = context.deferred_post_delivery_released.clone();
        let platform = context.platform.clone();
        let chat_id = context.chat_id.clone();
        let thread_id = context.thread_id.clone();
        let gateway = self.clone();
        Arc::new(move |text| {
            if let (Some(queue), Some(released)) = (&queue, &released) {
                if let Ok(mut pending) = queue.lock() {
                    // Check before enqueueing under the same lock the reply drain takes.
                    if !released.load(Ordering::Acquire) {
                        pending.push(text.to_string());
                        return;
                    }
                }
            }
            let gateway = gateway.clone();
            let platform = platform.clone();
            let chat_id = chat_id.clone();
            let thread_id = thread_id.clone();
            let text = text.to_string();
            tokio::spawn(async move {
                let _ = gateway
                    .send_notify_message_threaded(
                        &platform,
                        &chat_id,
                        &text,
                        None,
                        thread_id.as_deref(),
                    )
                    .await;
            });
        })
    }

    async fn flush_post_delivery_messages(
        &self,
        platform: &str,
        chat_id: &str,
        thread_id: Option<&str>,
        pending: Arc<StdMutex<Vec<String>>>,
        released: Arc<AtomicBool>,
    ) {
        released.store(true, Ordering::Release);
        let queued = match pending.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(_) => Vec::new(),
        };
        for message in queued {
            if let Err(e) = self
                .send_message_threaded(platform, chat_id, &message, None, thread_id)
                .await
            {
                warn!(
                    platform = platform,
                    chat_id = chat_id,
                    error = %e,
                    "Failed to flush deferred post-delivery message"
                );
            }
        }
    }

    async fn bump_input_usage(&self, session_key: &str, chars: usize) {
        let mut usage = self.usage_stats.write().await;
        let stat = usage.entry(session_key.to_string()).or_default();
        stat.user_messages += 1;
        stat.input_chars += chars as u64;
        stat.last_updated_at = Some(Timestamp::now());
    }

    async fn bump_output_usage(&self, session_key: &str, chars: usize) {
        let mut usage = self.usage_stats.write().await;
        let stat = usage.entry(session_key.to_string()).or_default();
        stat.assistant_messages += 1;
        stat.output_chars += chars as u64;
        stat.last_updated_at = Some(Timestamp::now());
    }

    async fn build_usage_text(&self, session_key: &str) -> String {
        let usage = self.usage_stats.read().await;
        let stat = usage.get(session_key).cloned().unwrap_or_default();
        let approx_input_tokens = stat.input_chars / 4;
        let approx_output_tokens = stat.output_chars / 4;
        let mut text = format!(
            "📊 用量统计\n- 用户消息数：{}\n- 助手消息数：{}\n- 输入字符数：{}（约 {} tokens）\n- 输出字符数：{}（约 {} tokens）",
            stat.user_messages,
            stat.assistant_messages,
            stat.input_chars,
            approx_input_tokens,
            stat.output_chars,
            approx_output_tokens
        );
        text.push_str("\n\n");
        text.push_str(&hermes_core::cache_stats::render_lines().join("\n"));
        let nous_credits = hermes_core::credits::render_last_nous_credits_lines();
        if !nous_credits.is_empty() {
            text.push_str("\n\n");
            text.push_str(&nous_credits.join("\n"));
        }
        text
    }

    fn summarize_removed_messages(messages: &[Message]) -> Result<String, String> {
        let mut bullets = Vec::new();
        for msg in messages {
            let Some(raw) = msg.content.as_ref() else {
                continue;
            };
            let compact = raw.split_whitespace().collect::<Vec<_>>().join(" ");
            if compact.is_empty() {
                continue;
            }
            let truncated = if compact.chars().count() > 180 {
                let mut head = compact.chars().take(177).collect::<String>();
                head.push_str("...");
                head
            } else {
                compact
            };
            bullets.push(format!("• {}: {}", role_label(msg.role), truncated));
            if bullets.len() >= 6 {
                break;
            }
        }

        if bullets.is_empty() {
            return Err("没有可供摘要的文本内容".to_string());
        }

        let mut out =
            String::from("[CONTEXT COMPACTION] Earlier conversation was compacted. Key points:\n");
        out.push_str(&bullets.join("\n"));
        Ok(out)
    }

    async fn compress_context(
        &self,
        session_key: &str,
        generation: &SessionGeneration,
        max_messages: usize,
    ) -> Option<CompressionOutcome> {
        self.compress_context_with_before_replace(
            session_key,
            generation,
            max_messages,
            std::future::ready(()),
        )
        .await
    }

    async fn compress_context_with_before_replace(
        &self,
        session_key: &str,
        generation: &SessionGeneration,
        max_messages: usize,
        before_replace: impl std::future::Future<Output = ()>,
    ) -> Option<CompressionOutcome> {
        let current = self
            .session_manager
            .turn_messages(session_key, generation)
            .await?;
        if current.len() <= max_messages {
            return Some(CompressionOutcome::Unchanged);
        }

        let mut compressed = Vec::new();
        let mut head_count = 0usize;
        if current
            .first()
            .is_some_and(|first| first.role == MessageRole::System)
        {
            compressed.push(current[0].clone());
            head_count = 1;
        }
        let keep_tail = max_messages.saturating_sub(compressed.len());
        let mut tail: Vec<Message> = current.iter().rev().take(keep_tail).cloned().collect();
        tail.reverse();
        let tail_start = current.len().saturating_sub(keep_tail);
        let middle = &current[head_count..tail_start];
        let removed_messages = middle.len();

        let mut summary_warning = None;
        match Self::summarize_removed_messages(middle) {
            Ok(summary) => compressed.push(Message::assistant(&summary)),
            Err(err) => {
                compressed.push(Message::assistant(format!(
                    "[CONTEXT COMPACTION] Summary generation was unavailable. {removed_messages} message(s) were removed to free context space but could not be summarized. Continue from recent messages and current workspace state."
                )));
                summary_warning = Some(format!(
                    "⚠️ 上下文压缩摘要失败（{err}）。已移除 {removed_messages} 条历史消息并以占位说明替代。"
                ));
            }
        }
        compressed.extend(tail);
        before_replace.await;

        let replaced = self
            .session_manager
            .replace_turn_messages_if_unchanged(session_key, generation, &current, compressed)
            .await?;
        Some(if replaced {
            CompressionOutcome::Compressed {
                removed_messages,
                summary_warning,
            }
        } else {
            CompressionOutcome::HistoryChanged
        })
    }

    async fn build_status_text(&self, session_key: &str) -> String {
        let default_model = self.default_model.read().await.clone();
        let state = self
            .runtime_state
            .read()
            .await
            .get(session_key)
            .cloned()
            .unwrap_or_default();
        let usage = self
            .usage_stats
            .read()
            .await
            .get(session_key)
            .cloned()
            .unwrap_or_default();
        let title = self.session_manager.get_title(session_key).await;
        let messages = self.session_manager.get_messages(session_key).await;
        let running_tasks = self
            .background_tasks
            .list_tasks()
            .into_iter()
            .filter(|(_, status, _)| *status == TaskStatus::Running)
            .count();
        let (busy_active, busy_pending) = {
            let busy = self.busy_sessions.read().await;
            (busy.is_active(session_key), busy.pending_len(session_key))
        };
        let busy_input_mode = match self.busy_input_mode_for_session(session_key).await {
            BusyInputMode::Queue => "queue",
            BusyInputMode::Interrupt => "interrupt",
            BusyInputMode::Steer => "steer",
        };

        format!(
            "🧭 网关状态\n- 标题：{}\n- 模型：{}\n- 提供方：{}\n- 配置档：{}\n- 分支：{}\n- 人格：{}\n- 服务等级：{}\n- 推理显示：{}\n- 详细输出：{}\n- 工具进度：{}\n- 忙碌输入模式：{}\n- 忙碌回执：{}\n- 当前忙碌：{}\n- 排队消息数：{}\n- YOLO 模式：{}\n- 工作目录：{}\n- 会话消息数：{}\n- 运行中后台任务数：{}\n- MCP 重载代数：{}\n- 输入/输出字符数：{}/{}",
            title.unwrap_or_else(|| "(无标题)".to_string()),
            state
                .model
                .or(default_model)
                .unwrap_or_else(|| "默认".to_string()),
            state.provider.unwrap_or_else(|| "默认".to_string()),
            state.profile.unwrap_or_else(|| "默认".to_string()),
            state.branch.unwrap_or_else(|| "main".to_string()),
            state.personality.unwrap_or_else(|| "默认".to_string()),
            state
                .service_tier
                .or_else(|| normalize_service_tier(self.config.service_tier.as_deref()))
                .unwrap_or_else(|| "默认".to_string()),
            if state.reasoning { "开启" } else { "关闭" },
            if state.verbose { "开启" } else { "关闭" },
            state.tool_progress.unwrap_or_else(|| "默认".to_string()),
            busy_input_mode,
            if self.config.display.busy_ack_enabled() {
                "开启"
            } else {
                "关闭"
            },
            if busy_active { "是" } else { "否" },
            busy_pending,
            if hermes_tools::approval::is_session_yolo_enabled(session_key) {
                "开启"
            } else {
                "关闭"
            },
            state.home.unwrap_or_else(|| "(未设置)".to_string()),
            messages.len(),
            running_tasks,
            *self.mcp_reload_generation.read().await,
            usage.input_chars,
            usage.output_chars
        )
    }

    async fn handle_background_command(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
        prompt: &str,
        isolated_context: bool,
        browser: Option<BrowserLease>,
        generation: &SessionGeneration,
    ) -> Result<bool, GatewayError> {
        let trimmed = prompt.trim();
        if trimmed.eq_ignore_ascii_case("list") {
            let tasks = self.background_tasks.list_tasks();
            let summary = if tasks.is_empty() {
                "暂无后台任务。".to_string()
            } else {
                let mut out = String::from("🧵 后台任务列表：\n");
                for (id, status, task_prompt) in tasks {
                    out.push_str(&format!("- {} [{:?}] {}\n", id, status, task_prompt));
                }
                out
            };
            self.send_message(&incoming.platform, &incoming.chat_id, &summary, None)
                .await?;
            return Ok(true);
        }
        if let Some(task_id) = trimmed.strip_prefix("cancel ").map(str::trim) {
            let ok = self.background_tasks.cancel(task_id);
            let msg = if ok {
                format!("已取消后台任务 {}", task_id)
            } else {
                format!("任务 {} 未在运行或不存在", task_id)
            };
            self.send_message(&incoming.platform, &incoming.chat_id, &msg, None)
                .await?;
            return Ok(true);
        }
        if let Some(task_id) = trimmed.strip_prefix("status ").map(str::trim) {
            let msg = match self.background_tasks.get_status(task_id) {
                Some(TaskStatus::Running) => format!("任务 {} 正在运行", task_id),
                Some(TaskStatus::Completed) => {
                    let result = self
                        .background_tasks
                        .get_result(task_id)
                        .unwrap_or_default();
                    format!("任务 {} 已完成。\n{}", task_id, result)
                }
                Some(TaskStatus::Failed(err)) => format!("任务 {} 执行失败：{}", task_id, err),
                Some(TaskStatus::Cancelled) => format!("任务 {} 已取消", task_id),
                None => format!("未找到任务 {}", task_id),
            };
            self.send_message(&incoming.platform, &incoming.chat_id, &msg, None)
                .await?;
            return Ok(true);
        }

        let legacy_handler = self.message_handler.read().await.as_ref().cloned();
        let context_handler = self
            .message_handler_with_context
            .read()
            .await
            .as_ref()
            .cloned();
        if context_handler.is_none() && legacy_handler.is_none() {
            return Err(GatewayError::Platform(
                "No message handler configured".into(),
            ));
        }
        let task_id = if isolated_context {
            Self::python_async_task_id("btw")
        } else {
            Self::python_async_task_id("bg")
        };
        self.background_tasks
            .submit_with_id(task_id.clone(), trimmed.to_string())
            .map_err(GatewayError::Platform)?;

        let preview = Self::gateway_command_preview(trimmed);
        let ack = if isolated_context {
            format!("💬 /btw：「{}」\n回复稍后将在此处显示。", preview)
        } else {
            format!(
                "🧵 后台任务已启动：「{}」（任务 ID：`{}`）。\n完成后将在此处回复结果。",
                preview, task_id
            )
        };
        self.send_message(&incoming.platform, &incoming.chat_id, &ack, None)
            .await
            .inspect_err(|_| {
                self.background_tasks.cancel(&task_id);
            })?;
        let manager = self.background_tasks.clone();
        let task_id_for_task = task_id.clone();
        let adapters = self.adapters.read().await.clone();
        let platform = incoming.platform.clone();
        let chat_id = incoming.chat_id.clone();
        let thread_id = Self::reply_thread_id(incoming).map(str::to_string);
        let notify_task_id = task_id.clone();
        // Python `GatewayRunner._run_background_task`: only `user_message=prompt` (fresh session).
        // Python `_run_btw_task`: `conversation_history` snapshot + ephemeral user turn (no tools).
        let original_messages = if isolated_context {
            let Some(mut history) = self
                .session_manager
                .turn_messages(session_key, generation)
                .await
            else {
                manager.fail(&task_id_for_task, "当前对话已结束。".to_string());
                return Ok(true);
            };
            let btw_user = format!(
                "[Ephemeral /btw side question. Answer using the conversation \
                 context. No tools available. Be direct and concise.]\n\n{}",
                trimmed
            );
            history.push(Message::user(btw_user));
            history
        } else {
            vec![Message::user(trimmed)]
        };
        let runtime_context = self
            .build_runtime_context(incoming, session_key, browser, generation)
            .await;
        tokio::spawn(async move {
            let result = if let Some(handler) = context_handler {
                handler(original_messages, runtime_context).await
            } else {
                let handler = legacy_handler.expect("message handler checked before submission");
                handler(original_messages).await
            };

            match result {
                Ok(result) => {
                    manager.complete(&task_id_for_task, result.clone());
                    if let Some(adapter) = adapters.get(&platform) {
                        let prefix = if isolated_context {
                            "💬 /btw 回复".to_string()
                        } else {
                            format!("✅ 后台任务 {notify_task_id} 已完成")
                        };
                        let _ = adapter
                            .send_message_with_options(
                                &chat_id,
                                &format!("{prefix}：\n{result}"),
                                None,
                                SendMessageOptions::notify_threaded(thread_id.as_deref()),
                            )
                            .await;
                    }
                }
                Err(err) => {
                    let error = err.to_string();
                    manager.fail(&task_id_for_task, error.clone());
                    if let Some(adapter) = adapters.get(&platform) {
                        let prefix = if isolated_context {
                            "❌ /btw 失败".to_string()
                        } else {
                            format!("❌ 后台任务 {notify_task_id} 失败")
                        };
                        let _ = adapter
                            .send_message_with_options(
                                &chat_id,
                                &format!("{prefix}：{error}"),
                                None,
                                SendMessageOptions::notify_threaded(thread_id.as_deref()),
                            )
                            .await;
                    }
                }
            }
        });

        Ok(true)
    }

    fn dedup_key(incoming: &IncomingMessage) -> Option<String> {
        let message_id = incoming.message_id.as_deref()?.trim();
        if message_id.is_empty() {
            return None;
        }
        Some(format!(
            "{}:{}:{}",
            incoming.platform.trim().to_ascii_lowercase(),
            incoming.chat_id.trim(),
            message_id
        ))
    }

    async fn should_suppress_duplicate(&self, incoming: &IncomingMessage) -> bool {
        let Some(key) = Self::dedup_key(incoming) else {
            return false;
        };
        self.message_deduplicator.write().await.seen_or_record(key)
    }

    /// `preview = prompt[:60] + ("..." if len(prompt) > 60 else "")` (Python gateway).
    fn gateway_command_preview(prompt: &str) -> String {
        let t = prompt.trim();
        let mut it = t.chars();
        let head: String = it.by_ref().take(60).collect();
        if it.next().is_some() {
            format!("{}...", head)
        } else {
            head
        }
    }

    /// Python: `f"{kind}_{%H%M%S}_{os.urandom(3).hex()}"` style task ids (`bg_…`, `btw_…`).
    fn python_async_task_id(kind: &str) -> String {
        let ts = jiff::Timestamp::now().strftime("%H%M%S");
        let salt = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| (d.subsec_nanos() as u64) ^ d.as_secs().wrapping_mul(0x9e37_79b9_85f0_a7b5))
            .unwrap_or(0xABCDEF);
        format!("{}_{}_{:06x}", kind, ts, salt & 0xFFFFFF)
    }

    fn extract_command_name(text: &str) -> Option<String> {
        text.trim_start()
            .strip_prefix('/')?
            .split_whitespace()
            .next()
            .map(str::to_ascii_lowercase)
    }

    // -----------------------------------------------------------------------
    // Message sending (delegates to adapters)
    // -----------------------------------------------------------------------

    /// Send a text message to a specific platform chat.
    pub async fn send_message(
        &self,
        platform: &str,
        chat_id: &str,
        text: &str,
        parse_mode: Option<ParseMode>,
    ) -> Result<(), GatewayError> {
        self.send_message_threaded(platform, chat_id, text, parse_mode, None)
            .await
    }

    /// Send a text message to a specific platform chat, optionally preserving
    /// the platform-native thread id for threaded platforms such as Slack.
    pub async fn send_message_threaded(
        &self,
        platform: &str,
        chat_id: &str,
        text: &str,
        parse_mode: Option<ParseMode>,
        thread_id: Option<&str>,
    ) -> Result<(), GatewayError> {
        self.send_message_with_options(
            platform,
            chat_id,
            text,
            parse_mode,
            SendMessageOptions::threaded(thread_id),
        )
        .await
    }

    /// Send a final user-visible reply, allowing adapters to make final-answer
    /// delivery choices distinct from operational progress/status sends.
    pub async fn send_notify_message_threaded(
        &self,
        platform: &str,
        chat_id: &str,
        text: &str,
        parse_mode: Option<ParseMode>,
        thread_id: Option<&str>,
    ) -> Result<(), GatewayError> {
        self.send_message_with_options(
            platform,
            chat_id,
            text,
            parse_mode,
            SendMessageOptions::notify_threaded(thread_id),
        )
        .await
    }

    /// Send a status note, such as tool progress, that is not part of the
    /// conversation. Adapters may keep it out of history or out of a reply.
    pub async fn send_non_conversational_message(
        &self,
        platform: &str,
        chat_id: &str,
        text: &str,
        parse_mode: Option<ParseMode>,
    ) -> Result<(), GatewayError> {
        self.send_message_with_options(
            platform,
            chat_id,
            text,
            parse_mode,
            SendMessageOptions::non_conversational_threaded(None),
        )
        .await
    }

    /// Send plain text that is not part of the conversation into a thread,
    /// exactly as given: media and image markers stay in the text.
    pub async fn send_non_conversational_threaded(
        &self,
        platform: &str,
        chat_id: &str,
        text: &str,
        thread_id: Option<&str>,
    ) -> Result<(), GatewayError> {
        self.send_message_with_options(
            platform,
            chat_id,
            text,
            None,
            SendMessageOptions::non_conversational_threaded(thread_id),
        )
        .await
    }

    /// Send a message to a caller-supplied platform chat/topic.
    ///
    /// This keeps explicit tool targets distinct from gateway-origin replies
    /// that may intentionally use platform-level home/publish overrides.
    pub async fn send_message_explicit(
        &self,
        platform: &str,
        chat_id: &str,
        text: &str,
        parse_mode: Option<ParseMode>,
        thread_id: Option<&str>,
    ) -> Result<(), GatewayError> {
        self.send_message_explicit_with_audit_label(
            platform, chat_id, text, parse_mode, thread_id, None,
        )
        .await
    }

    pub async fn send_message_explicit_with_audit_label(
        &self,
        platform: &str,
        chat_id: &str,
        text: &str,
        parse_mode: Option<ParseMode>,
        thread_id: Option<&str>,
        audit_label: Option<&str>,
    ) -> Result<(), GatewayError> {
        let mut options = SendMessageOptions::explicit_threaded(thread_id);
        if let Some(label) = audit_label {
            options = options.with_delivery_audit_label(label.to_string());
        }
        self.send_message_with_options(platform, chat_id, text, parse_mode, options)
            .await
    }

    async fn send_adapter_text_with_options(
        adapter: &Arc<dyn PlatformAdapter>,
        chat_id: &str,
        text: &str,
        parse_mode: Option<ParseMode>,
        options: SendMessageOptions,
    ) -> Result<(), GatewayError> {
        if text.trim().is_empty() {
            debug!(
                platform = adapter.platform_name(),
                chat_id = chat_id,
                "Skipping empty/whitespace message send at gateway delivery layer"
            );
            return Ok(());
        }
        let prepared = prepare_platform_message_for_adapter(
            adapter.as_ref(),
            text,
            options.delivery_audit_label.as_deref(),
        )?;
        if prepared.trim().is_empty() {
            debug!(
                platform = adapter.platform_name(),
                chat_id = chat_id,
                "Skipping empty/whitespace prepared message send at gateway delivery layer"
            );
            return Ok(());
        }
        adapter
            .send_message_with_options(chat_id, prepared.as_ref(), parse_mode, options)
            .await
    }

    async fn send_message_with_options(
        &self,
        platform: &str,
        chat_id: &str,
        text: &str,
        parse_mode: Option<ParseMode>,
        options: SendMessageOptions,
    ) -> Result<(), GatewayError> {
        let adapter = self.get_adapter(platform).await.ok_or_else(|| {
            GatewayError::Platform(format!("No adapter registered for platform: {}", platform))
        })?;
        // Tool previews can quote attachment syntax. Keep them in the status path, since
        // native media sends bypass the adapter's non-conversational handling.
        if options.non_conversational {
            return Self::send_adapter_text_with_options(
                &adapter, chat_id, text, parse_mode, options,
            )
            .await;
        }
        let text_as_document = crate::platforms::helpers::text_has_as_document_directive(text);
        let (without_media, media_files) = extract_media_markers(text);
        let (cleaned, images) = extract_inline_images(&without_media);
        if images.is_empty() && media_files.is_empty() {
            if cleaned.trim().is_empty() {
                return Ok(());
            }
            if without_media == text {
                return Self::send_adapter_text_with_options(
                    &adapter, chat_id, text, parse_mode, options,
                )
                .await;
            }
            return Self::send_adapter_text_with_options(
                &adapter, chat_id, &cleaned, parse_mode, options,
            )
            .await;
        }

        if !cleaned.trim().is_empty() {
            Self::send_adapter_text_with_options(
                &adapter,
                chat_id,
                &cleaned,
                parse_mode.clone(),
                options.clone(),
            )
            .await?;
        }

        for image in images {
            let image_options =
                hermes_core::traits::MediaSendOptions::from_send_options(options.clone())
                    .with_as_document(text_as_document);
            if let Err(err) = adapter
                .send_image_url_with_media_options(
                    chat_id,
                    &image.url,
                    image.alt_text.as_deref(),
                    image_options,
                )
                .await
            {
                warn!(
                    platform = platform,
                    chat_id = chat_id,
                    image_url = %image.url,
                    as_document = text_as_document,
                    error = %err,
                    "native image send failed; falling back to plain URL message"
                );

                let fallback = match image.alt_text.as_deref().map(str::trim) {
                    Some(caption) if !caption.is_empty() => format!("{caption}\n{}", image.url),
                    _ => image.url.clone(),
                };
                Self::send_adapter_text_with_options(
                    &adapter,
                    chat_id,
                    &fallback,
                    Some(ParseMode::Plain),
                    options.clone(),
                )
                .await?;
            }
        }

        for media in media_files {
            let Some(validated_path) = validate_media_delivery_path(&media.path) else {
                warn!(
                    platform = platform,
                    chat_id = chat_id,
                    media_path = %media.path,
                    as_voice = media.as_voice,
                    as_document = media.as_document,
                    "refusing to deliver unsafe MEDIA marker path"
                );
                Self::send_adapter_text_with_options(
                    &adapter,
                    chat_id,
                    "[媒体附件已拦截：不安全的本地文件路径]",
                    Some(ParseMode::Plain),
                    options.clone(),
                )
                .await?;
                continue;
            };
            let Some(validated_path) = validated_path.to_str() else {
                warn!(
                    platform = platform,
                    chat_id = chat_id,
                    media_path = %media.path,
                    as_voice = media.as_voice,
                    as_document = media.as_document,
                    "refusing to deliver non-UTF-8 MEDIA marker path"
                );
                Self::send_adapter_text_with_options(
                    &adapter,
                    chat_id,
                    "[媒体附件已拦截：非 UTF-8 本地文件路径]",
                    Some(ParseMode::Plain),
                    options.clone(),
                )
                .await?;
                continue;
            };

            let media_options =
                hermes_core::traits::MediaSendOptions::from_send_options(options.clone())
                    .with_as_voice(media.as_voice)
                    .with_as_document(media.as_document);
            if let Err(err) = adapter
                .send_file_with_media_options(chat_id, validated_path, None, media_options)
                .await
            {
                warn!(
                    platform = platform,
                    chat_id = chat_id,
                    media_path = %validated_path,
                    as_voice = media.as_voice,
                    as_document = media.as_document,
                    error = %err,
                    "native media file send failed; emitting sanitized failure notice"
                );
                let notice = sanitized_media_failure_notice(
                    validated_path,
                    media.as_voice,
                    media.as_document,
                );
                Self::send_adapter_text_with_options(
                    &adapter,
                    chat_id,
                    &notice,
                    Some(ParseMode::Plain),
                    options.clone(),
                )
                .await?;
            }
        }

        Ok(())
    }

    /// Edit an existing message on a specific platform chat.
    pub async fn edit_message(
        &self,
        platform: &str,
        chat_id: &str,
        message_id: &str,
        text: &str,
    ) -> Result<(), GatewayError> {
        let adapter = self.get_adapter(platform).await.ok_or_else(|| {
            GatewayError::Platform(format!("No adapter registered for platform: {}", platform))
        })?;
        adapter.edit_message(chat_id, message_id, text).await
    }

    /// Send a status update, editing an existing status bubble when the
    /// platform supports keyed status messages.
    pub async fn send_or_update_status(
        &self,
        platform: &str,
        chat_id: &str,
        status_key: &str,
        text: &str,
        parse_mode: Option<ParseMode>,
    ) -> Result<(), GatewayError> {
        let adapter = self.get_adapter(platform).await.ok_or_else(|| {
            GatewayError::Platform(format!("No adapter registered for platform: {}", platform))
        })?;
        adapter
            .send_or_update_status(chat_id, status_key, text, parse_mode)
            .await
    }

    /// Send a file to a specific platform chat with an optional caption.
    pub async fn send_file(
        &self,
        platform: &str,
        chat_id: &str,
        file_path: &str,
        caption: Option<&str>,
    ) -> Result<(), GatewayError> {
        let adapter = self.get_adapter(platform).await.ok_or_else(|| {
            GatewayError::Platform(format!("No adapter registered for platform: {}", platform))
        })?;
        let validated_path = validate_media_delivery_path(file_path).ok_or_else(|| {
            GatewayError::SendFailed("Refusing to deliver unsafe local file path".to_string())
        })?;
        let validated_path = validated_path.to_str().ok_or_else(|| {
            GatewayError::SendFailed("Refusing to deliver non-UTF-8 local file path".to_string())
        })?;
        adapter.send_file(chat_id, validated_path, caption).await
    }

    // -----------------------------------------------------------------------
    // Accessors
    // -----------------------------------------------------------------------

    /// Get a reference to the session manager.
    pub fn session_manager(&self) -> &Arc<SessionManager> {
        &self.session_manager
    }

    /// Get a reference to the stream manager.
    pub fn stream_manager(&self) -> &Arc<StreamManager> {
        &self.stream_manager
    }

    /// Get a reference to the gateway config.
    pub fn config(&self) -> &GatewayConfig {
        &self.config
    }

    /// List the names of all registered adapters.
    pub async fn adapter_names(&self) -> Vec<String> {
        self.adapters.read().await.keys().cloned().collect()
    }

    /// Periodically expires inactive sessions.
    pub async fn session_expiry_watcher(&self, interval_secs: u64) {
        let mut ticker =
            tokio::time::interval(std::time::Duration::from_secs(interval_secs.max(30)));
        loop {
            ticker.tick().await;
            let expired = self.expire_idle_sessions_once("idle_expiry").await;
            if expired > 0 {
                tracing::info!(expired, "Expired idle sessions");
            }
        }
    }

    async fn expire_idle_sessions_with_browsers(
        sessions: &SessionManager,
        browsers: &BrowserRetirer,
        candidates: Vec<(String, SessionGeneration)>,
    ) -> Vec<(String, Session)> {
        let mut expired = Vec::new();
        for (key, generation) in candidates {
            match sessions
                .expire_idle_session_with_browser(&key, &generation, browsers)
                .await
            {
                Ok(Some(session)) => expired.push((key, session)),
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(error, "Could not retire idle gateway browsers");
                    break;
                }
            }
        }
        expired
    }

    fn collect_idle_expiry_join_result(result: Result<usize, tokio::task::JoinError>) -> usize {
        match result {
            Ok(count) => count,
            Err(error) => {
                tracing::warn!(%error, "Gateway idle session lifecycle task failed");
                0
            }
        }
    }

    /// Expire idle sessions once and emit lifecycle finalization hooks for
    /// each removed session using retained session snapshots.
    pub async fn expire_idle_sessions_once(&self, reason: &str) -> usize {
        let registry = self.hook_registry.read().await.clone();
        let sessions = self.session_manager.clone();
        let browsers = self.browser_retirer.clone();
        let reason = reason.to_owned();
        // Own committed snapshots through queue waits and notifications.
        // Callbacks never postpone retirement of the other selected sessions.
        let join_result = tokio::spawn(async move {
            let expired = if let Some(browsers) = browsers {
                let candidates = sessions.idle_session_generations().await;
                Self::expire_idle_sessions_with_browsers(&sessions, &browsers, candidates).await
            } else {
                sessions.expire_idle_session_snapshots().await
            };
            let count = expired.len();
            if let Some(registry) = registry {
                for (key, session) in expired {
                    Self::notify_finalized_session(&registry, &key, Arc::new(session), &reason)
                        .await;
                }
            }
            count
        })
        .await;
        Self::collect_idle_expiry_join_result(join_result)
    }

    /// Monitors adapter health and attempts reconnect through stop/start.
    pub async fn platform_reconnect_watcher(&self, interval_secs: u64) {
        let mut ticker =
            tokio::time::interval(std::time::Duration::from_secs(interval_secs.max(20)));
        loop {
            ticker.tick().await;
            let snapshot = self.adapters.read().await.clone();
            for (name, adapter) in snapshot {
                if !adapter.is_running() {
                    tracing::warn!(platform = %name, "Adapter appears offline, reconnecting");
                    let _ = adapter.start().await;
                }
            }
        }
    }

    /// Register an offline-mockable vision enrichment callback for this `Gateway`.
    pub fn set_vision_enrichment_handler(&self, handler: VisionEnrichmentHandler) {
        let key = Arc::as_ptr(&self.session_manager) as usize;
        let owner = Arc::downgrade(&self.session_manager);
        let mut reg = media_enrichment_registry()
            .lock()
            .expect("media enrichment registry poisoned");
        reg.retain(|_, entry| entry.owner.strong_count() > 0);
        let entry = reg.entry(key).or_insert_with(|| MediaEnrichmentHooks {
            owner,
            vision: None,
            transcription: None,
        });
        entry.vision = Some(handler);
    }

    /// Register an offline-mockable STT transcription callback for this `Gateway`.
    pub fn set_transcription_enrichment_handler(&self, handler: TranscriptionEnrichmentHandler) {
        let key = Arc::as_ptr(&self.session_manager) as usize;
        let owner = Arc::downgrade(&self.session_manager);
        let mut reg = media_enrichment_registry()
            .lock()
            .expect("media enrichment registry poisoned");
        reg.retain(|_, entry| entry.owner.strong_count() > 0);
        let entry = reg.entry(key).or_insert_with(|| MediaEnrichmentHooks {
            owner,
            vision: None,
            transcription: None,
        });
        entry.transcription = Some(handler);
    }

    fn media_enrichment_handlers(
        &self,
    ) -> (
        Option<VisionEnrichmentHandler>,
        Option<TranscriptionEnrichmentHandler>,
    ) {
        let key = Arc::as_ptr(&self.session_manager) as usize;
        let Ok(reg) = media_enrichment_registry().lock() else {
            return (None, None);
        };
        let Some(entry) = reg.get(&key) else {
            return (None, None);
        };
        if entry.owner.strong_count() == 0 {
            return (None, None);
        }
        (entry.vision.clone(), entry.transcription.clone())
    }

    /// Parse structured `[inbound_media ...]` carrier lines emitted by platform adapters.
    pub fn parse_inbound_media_carrier_lines(text: &str) -> Vec<InboundMediaAttachmentRef> {
        let mut items = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            let Some(inner) = trimmed
                .strip_prefix("[inbound_media ")
                .and_then(|rest| rest.strip_suffix(']'))
            else {
                continue;
            };
            if let Some(parsed) = parse_single_inbound_media_line(inner) {
                items.push(parsed);
            }
        }
        items
    }

    /// Run inbound vision and STT enrichment hooks for an incoming message.
    ///
    /// When runtime handlers are registered, invokes vision analysis (or native
    /// image attachment with real bytes/data URL) for images and STT transcription
    /// for voice/audio (including `.ogg`/`.opus`), echoing voice transcripts back
    /// to chat and emitting sanitized local notices on failure.
    pub async fn enrich_incoming_media_message(
        &self,
        incoming: &IncomingMessage,
        text: &str,
    ) -> String {
        self.enrich_incoming_media_message_detailed(incoming, text)
            .await
            .text
    }

    /// Run inbound vision and STT enrichment hooks, returning both enriched text
    /// and any resolved native multimodal image attachments.
    pub async fn enrich_incoming_media_message_detailed(
        &self,
        incoming: &IncomingMessage,
        text: &str,
    ) -> EnrichedIncomingMedia {
        let (vision_handler, stt_handler) = self.media_enrichment_handlers();
        let attachments = Self::parse_inbound_media_carrier_lines(text);

        if vision_handler.is_none() && stt_handler.is_none() {
            let enriched_text = if !attachments.is_empty() {
                text.to_string()
            } else {
                self.enrich_message_with_transcription(&self.enrich_message_with_vision(text))
            };
            return EnrichedIncomingMedia {
                text: enriched_text,
                native_images: Vec::new(),
            };
        }

        let mut extra_notes = Vec::new();
        let mut native_images = Vec::new();
        let caption = strip_inbound_media_carrier_lines(text);
        let thread_id = Self::reply_thread_id(incoming);
        let effective_model = self
            .effective_model_for_session(&incoming.platform, &incoming.chat_id, &incoming.user_id)
            .await;

        for item in &attachments {
            if matches!(item.kind.as_str(), "photo" | "image" | "sticker")
                || item.mime_type.starts_with("image/")
            {
                if let Some(handler) = &vision_handler {
                    let target = item
                        .path
                        .clone()
                        .or_else(|| item.file_id.clone())
                        .unwrap_or_else(|| item.file_name.clone());
                    let req = VisionEnrichmentRequest {
                        path_or_url: target,
                        mime_type: item.mime_type.clone(),
                        file_name: item.file_name.clone(),
                        caption: caption.clone(),
                        model: effective_model.clone(),
                    };
                    match handler(req).await {
                        Ok(VisionEnrichmentOutcome::NativeImage { path }) => {
                            match load_native_image_attachment(
                                &path,
                                &item.mime_type,
                                &item.file_name,
                            )
                            .await
                            {
                                Ok(attachment) => {
                                    native_images.push(attachment);
                                }
                                Err(err) => {
                                    warn!(
                                        platform = %incoming.platform,
                                        chat_id = %incoming.chat_id,
                                        file_name = %item.file_name,
                                        error = %err,
                                        "Failed to load native image attachment"
                                    );
                                    let safe_name =
                                        sanitized_media_basename(&item.file_name, "image");
                                    extra_notes.push(format!(
                                        "[vision analysis unavailable for '{safe_name}']"
                                    ));
                                }
                            }
                        }
                        Ok(VisionEnrichmentOutcome::Description(desc))
                            if !desc.trim().is_empty() =>
                        {
                            let safe_name = sanitized_media_basename(&item.file_name, "image");
                            extra_notes
                                .push(format!("[vision_analysis ({safe_name}): {}]", desc.trim()));
                        }
                        Ok(VisionEnrichmentOutcome::Description(_)) => {}
                        Err(err) => {
                            warn!(
                                platform = %incoming.platform,
                                chat_id = %incoming.chat_id,
                                file_name = %item.file_name,
                                error = %err,
                                "Inbound vision enrichment failed"
                            );
                            let safe_name = sanitized_media_basename(&item.file_name, "image");
                            extra_notes
                                .push(format!("[vision analysis unavailable for '{safe_name}']"));
                        }
                    }
                }
            }

            if matches!(item.kind.as_str(), "voice" | "audio")
                || item.mime_type.starts_with("audio/")
                || has_audio_extension(&item.file_name)
            {
                if let Some(handler) = &stt_handler {
                    let target = item
                        .path
                        .clone()
                        .or_else(|| item.file_id.clone())
                        .unwrap_or_else(|| item.file_name.clone());
                    let is_voice = item.kind == "voice";
                    let req = TranscriptionEnrichmentRequest {
                        path_or_url: target,
                        mime_type: item.mime_type.clone(),
                        file_name: item.file_name.clone(),
                        is_voice,
                    };
                    match handler(req).await {
                        Ok(transcript) if !transcript.trim().is_empty() => {
                            let clean = transcript.trim();
                            let safe_name = sanitized_media_basename(&item.file_name, "audio");
                            let tag = if is_voice {
                                "voice_transcript"
                            } else {
                                "audio_transcript"
                            };
                            extra_notes.push(format!("[{tag} ({safe_name}): {clean}]"));
                            if is_voice {
                                let echo = format!("🎙️ \"{clean}\"");
                                let _ = self
                                    .send_non_conversational_threaded(
                                        &incoming.platform,
                                        &incoming.chat_id,
                                        &echo,
                                        thread_id,
                                    )
                                    .await;
                            }
                        }
                        Ok(_) => {}
                        Err(err) => {
                            warn!(
                                platform = %incoming.platform,
                                chat_id = %incoming.chat_id,
                                file_name = %item.file_name,
                                error = %err,
                                "Inbound STT transcription failed"
                            );
                            let safe_name = sanitized_media_basename(&item.file_name, "audio");
                            let notice = format!("[语音转文字暂不可用：「{safe_name}」]");
                            extra_notes.push(notice.clone());
                            if is_voice {
                                let _ = self
                                    .send_non_conversational_threaded(
                                        &incoming.platform,
                                        &incoming.chat_id,
                                        &notice,
                                        thread_id,
                                    )
                                    .await;
                            }
                        }
                    }
                }
            }
        }

        // Also support direct inline audio paths (including .ogg/.opus) when no carrier line exists.
        if attachments.is_empty() {
            if let Some(handler) = &stt_handler {
                if let Some(audio_token) = find_audio_token(text) {
                    let is_voice = audio_token.to_ascii_lowercase().ends_with(".ogg")
                        || audio_token.to_ascii_lowercase().ends_with(".opus")
                        || audio_token.to_ascii_lowercase().ends_with(".oga");
                    let safe_name = sanitized_media_basename(&audio_token, "audio");
                    let req = TranscriptionEnrichmentRequest {
                        path_or_url: audio_token,
                        mime_type: if is_voice {
                            "audio/ogg".to_string()
                        } else {
                            "audio/mpeg".to_string()
                        },
                        file_name: safe_name.clone(),
                        is_voice,
                    };
                    match handler(req).await {
                        Ok(transcript) if !transcript.trim().is_empty() => {
                            let clean = transcript.trim();
                            extra_notes.push(format!("[voice_transcript ({safe_name}): {clean}]"));
                            if is_voice {
                                let echo = format!("🎙️ \"{clean}\"");
                                let _ = self
                                    .send_non_conversational_threaded(
                                        &incoming.platform,
                                        &incoming.chat_id,
                                        &echo,
                                        thread_id,
                                    )
                                    .await;
                            }
                        }
                        Ok(_) => {}
                        Err(err) => {
                            warn!(
                                platform = %incoming.platform,
                                chat_id = %incoming.chat_id,
                                file_name = %safe_name,
                                error = %err,
                                "Inbound inline STT transcription failed"
                            );
                            extra_notes.push(format!(
                                "[voice transcription unavailable for '{safe_name}']"
                            ));
                        }
                    }
                }
            }
        }

        let enriched_text = if extra_notes.is_empty() {
            text.to_string()
        } else {
            format!("{}\n{}", text, extra_notes.join("\n"))
        };
        EnrichedIncomingMedia {
            text: enriched_text,
            native_images,
        }
    }

    /// Attach vision hint for image-bearing messages.
    pub fn enrich_message_with_vision(&self, text: &str) -> String {
        if text.contains("http://") || text.contains("https://") {
            format!("[vision_candidate]\n{}", text)
        } else {
            text.to_string()
        }
    }

    /// Attach transcription hint for audio-bearing messages (including `.ogg`/`.opus`).
    pub fn enrich_message_with_transcription(&self, text: &str) -> String {
        if has_audio_extension(text) {
            format!("[transcription_candidate]\n{}", text)
        } else {
            text.to_string()
        }
    }

    /// Build deterministic signature for config-change detection.
    pub fn agent_config_signature(&self) -> String {
        let s = serde_json::to_string(&self.config).unwrap_or_default();
        format!("{:x}", md5::compute(s))
    }

    /// Load optional prefill messages.
    pub fn load_prefill_messages(&self, path: &std::path::Path) -> Vec<Message> {
        hermes_config::load_prefill_messages_file(path)
    }

    /// Load optional ephemeral system prompt.
    pub fn load_ephemeral_system_prompt(&self, path: &std::path::Path) -> Option<String> {
        std::fs::read_to_string(path)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    /// Resolve model routing candidate for a message (static heuristics only; no adaptive policy store).
    pub fn load_smart_model_routing(&self, text: &str) -> Option<String> {
        Self::message_requests_smart_model_route(text)
            .then(|| self.config.model.clone())
            .flatten()
    }

    fn message_requests_smart_model_route(text: &str) -> bool {
        text.len() > 2000
            || text.contains("analyze")
            || text.contains("refactor")
            || text.contains("quick")
            || text.contains("summary")
    }

    /// Authorize user based on DM manager and platform context.
    pub async fn is_user_authorized(&self, user_id: &str, platform: &str) -> bool {
        let dm = self.dm_manager.read().await;
        dm.is_authorized(user_id) || dm.handle_dm(user_id, platform).await == DmDecision::Allow
    }

    /// Send update notification message to a chat.
    pub async fn send_update_notification(
        &self,
        platform: &str,
        chat_id: &str,
        latest_version: &str,
    ) -> Result<(), GatewayError> {
        let msg = format!("发现新版本：Hermes {}", latest_version);
        self.send_message(platform, chat_id, &msg, None).await
    }

    /// Watch external process output and forward to a callback.
    pub async fn run_process_watcher(
        &self,
        mut child: tokio::process::Child,
        on_output: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Result<(), GatewayError> {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| GatewayError::Platform("Process has no stdout".into()))?;
        let mut lines = BufReader::new(stdout).lines();
        while let Some(line) = lines
            .next_line()
            .await
            .map_err(|e| GatewayError::Platform(format!("Watcher read error: {}", e)))?
        {
            on_output(line);
        }
        Ok(())
    }

    async fn maybe_apply_smart_model_routing(&self, session_key: &str, text: &str) {
        let has_model = self
            .runtime_state
            .read()
            .await
            .get(session_key)
            .and_then(|s| s.model.clone())
            .is_some();
        if has_model {
            return;
        }
        if Self::message_requests_smart_model_route(text) {
            let model = self.default_model.read().await.clone();
            let model = model.or_else(|| self.config.model.clone());
            let Some(model) = model else {
                return;
            };
            let mut states = self.runtime_state.write().await;
            states.entry(session_key.to_string()).or_default().model = Some(model);
        }
    }
}

/// Parsed inbound media reference extracted from `[inbound_media ...]` carrier lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboundMediaAttachmentRef {
    pub kind: String,
    pub mime_type: String,
    pub file_name: String,
    pub path: Option<String>,
    pub file_id: Option<String>,
}

/// Real multimodal image attachment preserved through gateway turn context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeImageAttachment {
    /// Local cached file path (or remote URL if sourced remotely).
    pub path: String,
    /// Image MIME type (e.g., `image/jpeg`, `image/png`, `image/webp`).
    pub mime_type: String,
    /// Sanitized display basename (never a host directory path).
    pub file_name: String,
    /// Data URL (`data:<mime>;base64,...`) or remote `http(s)://` URL ready for model requests.
    pub image_url: String,
}

/// Result of running inbound vision/STT enrichment on a gateway message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnrichedIncomingMedia {
    /// Enriched text for session history and prompt display.
    pub text: String,
    /// Real native multimodal image attachments for the current agent turn.
    pub native_images: Vec<NativeImageAttachment>,
}

/// Request payload passed to a gateway vision enrichment hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisionEnrichmentRequest {
    pub path_or_url: String,
    pub mime_type: String,
    pub file_name: String,
    pub caption: String,
    /// Effective model configured/selected for the current session, if known.
    pub model: Option<String>,
}

/// Outcome returned by a gateway vision enrichment hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VisionEnrichmentOutcome {
    /// Model natively ingests pixels from `path`.
    NativeImage { path: String },
    /// Textual vision analysis description to attach to the prompt.
    Description(String),
}

/// Async mockable vision enrichment callback type.
pub type VisionEnrichmentHandler = Arc<
    dyn Fn(
            VisionEnrichmentRequest,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<VisionEnrichmentOutcome, String>> + Send>,
        > + Send
        + Sync,
>;

/// Request payload passed to a gateway STT transcription hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptionEnrichmentRequest {
    pub path_or_url: String,
    pub mime_type: String,
    pub file_name: String,
    pub is_voice: bool,
}

/// Async mockable STT transcription callback type.
pub type TranscriptionEnrichmentHandler = Arc<
    dyn Fn(
            TranscriptionEnrichmentRequest,
        )
            -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send>>
        + Send
        + Sync,
>;

struct MediaEnrichmentHooks {
    owner: std::sync::Weak<SessionManager>,
    vision: Option<VisionEnrichmentHandler>,
    transcription: Option<TranscriptionEnrichmentHandler>,
}

fn media_enrichment_registry() -> &'static StdMutex<HashMap<usize, MediaEnrichmentHooks>> {
    static REGISTRY: std::sync::OnceLock<StdMutex<HashMap<usize, MediaEnrichmentHooks>>> =
        std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn sanitized_media_basename(raw_path: &str, fallback: &str) -> String {
    let base = Path::new(raw_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(raw_path);
    let cleaned: String = base
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | '\0' | '\r' | '\n'))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Build a user-facing media failure notice naming ONLY basename and media kind,
/// never exposing absolute host filesystem paths.
pub fn sanitized_media_failure_notice(raw_path: &str, as_voice: bool, as_document: bool) -> String {
    let ext = Path::new(raw_path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let kind = if as_document {
        "文档"
    } else if as_voice || matches!(ext.as_str(), "ogg" | "oga" | "opus") {
        "语音"
    } else if matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif") {
        "图片"
    } else if matches!(ext.as_str(), "mp3" | "wav" | "m4a" | "aac" | "flac") {
        "音频"
    } else if matches!(ext.as_str(), "mp4" | "mov" | "avi" | "mkv" | "webm") {
        "视频"
    } else {
        "文件"
    };
    let basename = sanitized_media_basename(raw_path, kind);
    format!("[媒体附件发送失败：无法发送{kind}「{basename}」]")
}

fn has_audio_extension(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        ".mp3", ".wav", ".m4a", ".ogg", ".opus", ".oga", ".aac", ".flac",
    ]
    .iter()
    .any(|ext| lower.contains(ext))
}

fn find_audio_token(text: &str) -> Option<String> {
    for raw in text.split_whitespace() {
        let trimmed =
            raw.trim_matches(|c| matches!(c, '"' | '\'' | '`' | ',' | ';' | '(' | ')' | '[' | ']'));
        if !trimmed.is_empty() && has_audio_extension(trimmed) {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn parse_single_inbound_media_line(inner: &str) -> Option<InboundMediaAttachmentRef> {
    let mut kind = String::new();
    let mut mime_type = String::new();
    let mut file_name = String::new();
    let mut path = None;
    let mut file_id = None;

    let mut rest = inner.trim();
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("path=") {
            let p = after.trim();
            if !p.is_empty() {
                path = Some(p.to_string());
            }
            break;
        }
        if let Some(after) = rest.strip_prefix("file_id=") {
            let id = after.trim();
            if !id.is_empty() {
                file_id = Some(id.to_string());
            }
            break;
        }
        let (token, next) = match rest.find(' ') {
            Some(idx) => (&rest[..idx], rest[idx + 1..].trim_start()),
            None => (rest, ""),
        };
        if let Some((k, v)) = token.split_once('=') {
            match k {
                "kind" => kind = v.to_string(),
                "mime" => mime_type = v.to_string(),
                "name" => file_name = v.to_string(),
                _ => {}
            }
        }
        rest = next;
    }

    if kind.is_empty() {
        return None;
    }
    Some(InboundMediaAttachmentRef {
        kind,
        mime_type,
        file_name,
        path,
        file_id,
    })
}

fn strip_inbound_media_carrier_lines(text: &str) -> String {
    text.lines()
        .filter(|line| {
            let t = line.trim();
            !(t.starts_with("[inbound_media ") && t.ends_with(']'))
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// Wire prefix matching `hermes_agent::provider::ACP_MULTIMODAL_PREFIX` so every
/// LLM provider (OpenAI, Anthropic, Bedrock, Codex/Responses, OpenRouter, Vertex)
/// transmits native multimodal image parts rather than plain text notes.
const GATEWAY_MULTIMODAL_PARTS_PREFIX: &str = "__hermes_acp_parts_json__:";

const MAX_NATIVE_IMAGE_BYTES: usize = 20 * 1024 * 1024;

fn detect_native_image_mime(bytes: &[u8], declared_mime: &str, path: &str) -> String {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png".to_string();
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg".to_string();
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return "image/gif".to_string();
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp".to_string();
    }
    let trimmed = declared_mime.trim();
    if trimmed.to_ascii_lowercase().starts_with("image/") {
        return trimmed.to_string();
    }
    match Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png".to_string(),
        Some("gif") => "image/gif".to_string(),
        Some("webp") => "image/webp".to_string(),
        _ => "image/jpeg".to_string(),
    }
}

async fn load_native_image_attachment(
    path_or_url: &str,
    declared_mime: &str,
    file_name: &str,
) -> Result<NativeImageAttachment, String> {
    use base64::Engine as _;

    let trimmed = path_or_url.trim();
    if trimmed.is_empty() {
        return Err("Empty native image path".to_string());
    }
    let safe_name = sanitized_media_basename(
        if file_name.trim().is_empty() {
            trimmed
        } else {
            file_name
        },
        "image",
    );
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        if !hermes_tools::tools::url_safety::is_safe_url(trimmed) {
            return Err("Remote image URL blocked by URL safety policy".to_string());
        }
        let mime = if declared_mime
            .trim()
            .to_ascii_lowercase()
            .starts_with("image/")
        {
            declared_mime.trim().to_string()
        } else {
            "image/jpeg".to_string()
        };
        return Ok(NativeImageAttachment {
            path: trimmed.to_string(),
            mime_type: mime,
            file_name: safe_name,
            image_url: trimmed.to_string(),
        });
    }

    let bytes = tokio::fs::read(trimmed)
        .await
        .map_err(|e| format!("Failed to read cached image: {e}"))?;
    if bytes.is_empty() {
        return Err("Cached image file is empty".to_string());
    }
    if bytes.len() > MAX_NATIVE_IMAGE_BYTES {
        return Err(format!(
            "Cached image exceeds {} byte limit",
            MAX_NATIVE_IMAGE_BYTES
        ));
    }
    let mime_type = detect_native_image_mime(&bytes, declared_mime, trimmed);
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(NativeImageAttachment {
        path: trimmed.to_string(),
        mime_type: mime_type.clone(),
        file_name: safe_name,
        image_url: format!("data:{mime_type};base64,{encoded}"),
    })
}

/// Encode user text and native image attachments into the canonical multimodal
/// message payload understood by every `hermes-agent` LLM provider.
pub fn build_multimodal_user_content(
    text: &str,
    native_images: &[NativeImageAttachment],
) -> String {
    let mut parts = Vec::with_capacity(native_images.len() + 1);
    if !text.trim().is_empty() {
        parts.push(serde_json::json!({
            "type": "text",
            "text": text,
        }));
    }
    for image in native_images {
        parts.push(serde_json::json!({
            "type": "image_url",
            "image_url": {
                "url": image.image_url,
            }
        }));
    }
    format!(
        "{GATEWAY_MULTIMODAL_PARTS_PREFIX}{}",
        serde_json::Value::Array(parts)
    )
}
