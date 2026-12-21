impl TelegramAdapter {
    pub async fn send_image_url_with_options(
        &self,
        chat_id: &str,
        image_url: &str,
        caption: Option<&str>,
        reply_to_message_id: Option<i64>,
        message_thread_id: Option<i64>,
    ) -> Result<(), GatewayError> {
        let (chat_id, inferred_thread_id) = Self::split_gateway_chat_thread(chat_id);
        let message_thread_id = message_thread_id.or(inferred_thread_id);
        let mut body = serde_json::json!({
            "chat_id": chat_id,
            "photo": image_url,
        });
        if let Some(cap) = caption.map(str::trim).filter(|s| !s.is_empty()) {
            let truncated: String = cap.chars().take(MAX_CAPTION_LENGTH).collect();
            body["caption"] = serde_json::Value::String(truncated);
        }
        if let Some(reply_id) = reply_to_message_id {
            body["reply_to_message_id"] = serde_json::Value::Number(reply_id.into());
        }
        if let Some(thread_id) = message_thread_id {
            body["message_thread_id"] = serde_json::Value::Number(thread_id.into());
        }
        let _resp: TelegramResponse<SentMessage> = self
            .send_json_with_thread_fallback("sendPhoto", body)
            .await?;
        Ok(())
    }

    async fn set_message_reaction(
        &self,
        chat_id: &str,
        message_id: &str,
        reaction: Option<&str>,
    ) -> Result<(), GatewayError> {
        if !self.config.reactions {
            return Ok(());
        }

        let message_id = message_id.parse::<i64>().map_err(|_| {
            GatewayError::SendFailed(format!(
                "Invalid Telegram message_id for reaction: {message_id}"
            ))
        })?;
        let reaction_value = match reaction {
            Some(emoji) => serde_json::json!([{ "type": "emoji", "emoji": emoji }]),
            None => serde_json::json!([]),
        };
        let body = serde_json::json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "reaction": reaction_value,
        });
        let url = format!("{}/setMessageReaction", self.api_base);
        let _resp: TelegramResponse<bool> = self.post_json(&url, &body).await?;
        Ok(())
    }

    pub async fn send_approval_request(
        &self,
        chat_id: &str,
        request: &GatewayApprovalRequest,
        reply_to_message_id: Option<i64>,
        message_thread_id: Option<i64>,
    ) -> Result<Vec<i64>, GatewayError> {
        let prompt = hermes_tools::gateway_approval::PendingApprovalPrompt {
            numeric_id: 0,
            request_id: request.request_id.clone(),
            session_key: request.session_key.clone(),
            command: approval::redact_approval_command(&request.command),
            description: approval::redact_approval_command(&request.description),
            pattern_key: request.pattern_key.clone(),
            allow_session: true,
            allow_permanent: request.allow_permanent,
            smart_denied: false,
            timeout_secs: hermes_tools::gateway_approval::PENDING_TTL.as_secs(),
            authority: hermes_tools::gateway_approval::ApprovalAuthority::default(),
        };
        self.send_approval_prompt_inner(
            chat_id,
            &prompt,
            reply_to_message_id,
            message_thread_id,
            false,
        )
        .await
    }

    /// Send an interactive Telegram approval card bound to the unified
    /// `hermes_tools::gateway_approval` queue (W4 / B-1 P0 #1..#3).
    pub async fn send_gateway_approval_prompt(
        &self,
        chat_id: &str,
        prompt: &hermes_tools::gateway_approval::PendingApprovalPrompt,
        reply_to_message_id: Option<i64>,
        message_thread_id: Option<i64>,
    ) -> Result<Vec<i64>, GatewayError> {
        self.send_approval_prompt_inner(
            chat_id,
            prompt,
            reply_to_message_id,
            message_thread_id,
            true,
        )
        .await
    }

    async fn send_approval_prompt_inner(
        &self,
        chat_id: &str,
        prompt: &hermes_tools::gateway_approval::PendingApprovalPrompt,
        reply_to_message_id: Option<i64>,
        message_thread_id: Option<i64>,
        is_gateway_queue: bool,
    ) -> Result<Vec<i64>, GatewayError> {
        let redacted_command = approval::redact_approval_command(&prompt.command);
        let redacted_description = approval::redact_approval_command(&prompt.description);

        // Only a tap from this chat may answer an interactive card. An `@username` target has no
        // numeric id to compare, so send a non-interactive notice instead of unusable buttons.
        let Ok(card_chat) = Self::split_gateway_chat_thread(chat_id)
            .0
            .trim()
            .parse::<i64>()
        else {
            let (mut rendered, truncated) = render_exec_approval_card(
                &redacted_command,
                &redacted_description,
                prompt.smart_denied,
                false,
                prompt.timeout_secs,
            );
            let deny_only = truncated;
            if is_gateway_queue {
                hermes_tools::gateway_approval::set_deny_only(
                    &prompt.session_key,
                    &prompt.request_id,
                    deny_only,
                );
            }
            if deny_only {
                rendered.push_str("\n\n请回复 `/deny`。");
            } else {
                rendered.push_str("\n\n请回复 `/approve` 或 `/deny`。");
            }
            return self
                .send_text_inner(
                    chat_id,
                    &rendered,
                    Some("MarkdownV2"),
                    reply_to_message_id,
                    None,
                    message_thread_id,
                )
                .await;
        };

        let (mut text, truncated) = render_exec_approval_card(
            &redacted_command,
            &redacted_description,
            prompt.smart_denied,
            true,
            prompt.timeout_secs,
        );
        let deny_only = if truncated {
            if is_gateway_queue {
                hermes_tools::gateway_approval::set_deny_only(
                    &prompt.session_key,
                    &prompt.request_id,
                    true,
                );
            }
            let sent_full = self
                .send_full_command_verbatim(
                    chat_id,
                    &redacted_command,
                    reply_to_message_id,
                    message_thread_id,
                )
                .await;
            if sent_full {
                if is_gateway_queue {
                    hermes_tools::gateway_approval::set_deny_only(
                        &prompt.session_key,
                        &prompt.request_id,
                        false,
                    );
                }
                false
            } else {
                text = render_exec_approval_card(
                    &redacted_command,
                    &redacted_description,
                    prompt.smart_denied,
                    false,
                    prompt.timeout_secs,
                )
                .0;
                true
            }
        } else {
            if is_gateway_queue {
                hermes_tools::gateway_approval::set_deny_only(
                    &prompt.session_key,
                    &prompt.request_id,
                    false,
                );
            }
            false
        };

        let approval_id = self.approval_counter.fetch_add(1, Ordering::SeqCst);
        let keyboard = build_exec_approval_keyboard(
            approval_id,
            prompt.allow_session,
            prompt.allow_permanent,
            prompt.smart_denied,
            deny_only,
        );

        let has_authority = !prompt.authority.requester_id.trim().is_empty()
            || !prompt.authority.approvers.is_empty()
            || prompt.authority.approvers_only
            || !prompt.authority.admin_user_ids.is_empty()
            || prompt.authority.slash_policy_enabled;

        // Reserve approval_state and card metadata BEFORE sending the card so an
        // early callback arriving while sendMessage is still in flight never races
        // with post-send registration. Roll back automatically on send failure or cancel.
        let adapter_key = self.approval_adapter_key();
        self.approval_state
            .lock()
            .map_err(|_| GatewayError::Platform("telegram approval state poisoned".to_string()))?
            .insert(
                approval_id,
                (
                    prompt.session_key.clone(),
                    prompt.request_id.clone(),
                    card_chat,
                ),
            );
        store_approval_card_meta(
            adapter_key,
            approval_id,
            ApprovalCardMeta {
                chat_id_str: chat_id.to_string(),
                message_id: None,
                card_text: text.clone(),
                deny_only,
                is_gateway_queue,
                authority: has_authority.then(|| prompt.authority.clone()),
            },
        );
        let mut reservation_guard = ApprovalCardReservationGuard {
            approval_state: &self.approval_state,
            adapter_key,
            approval_id,
            armed: true,
        };

        let message_ids = self
            .send_text_with_keyboard(
                chat_id,
                &text,
                keyboard,
                Some("MarkdownV2"),
                reply_to_message_id,
                message_thread_id,
            )
            .await?;
        reservation_guard.disarm();

        if let Some(first_id) = message_ids.first().copied() {
            update_approval_card_message_id(adapter_key, approval_id, first_id);
        }
        Ok(message_ids)
    }

    async fn send_full_command_verbatim(
        &self,
        chat_id: &str,
        redacted_command: &str,
        reply_to_message_id: Option<i64>,
        message_thread_id: Option<i64>,
    ) -> bool {
        // Official `base_exec_approval.py::send_full_command` (line 196):
        // a command containing ``` cannot be safely sent in a triple-backtick fence verbatim.
        if redacted_command.contains("```") {
            return false;
        }
        let Some(chunks) =
            split_verbatim_command_chunks(redacted_command, TELEGRAM_APPROVAL_MAX_SPLIT_MESSAGES)
        else {
            return false;
        };
        for chunk in chunks {
            let fenced = format!("```\n{chunk}\n```");
            if self
                .send_text_inner(
                    chat_id,
                    &fenced,
                    Some("MarkdownV2"),
                    reply_to_message_id,
                    None,
                    message_thread_id,
                )
                .await
                .is_err()
            {
                return false;
            }
        }
        true
    }

    pub async fn handle_approval_callback(
        &self,
        query: &CallbackQuery,
    ) -> Result<bool, GatewayError> {
        let callback_query_id = query.id.as_str();
        let Some((choice, approval_id)) =
            query.data.as_deref().and_then(parse_approval_callback_v2)
        else {
            return Ok(false);
        };
        // Telegram omits the tapped message in DM Topics. Such a tap can only be tied to the
        // tapper's own direct chat, whose id is their user id; group and channel ids are
        // negative, so it never matches a card sent there. Approval ids are unique, so a match
        // is the one pending card for that chat.
        let tap_chat = query
            .message
            .as_ref()
            .map_or(query.from.id, |msg| msg.chat.id);
        let Some((session_key, request_id)) = self.peek_approval_card(approval_id, tap_chat)?
        else {
            self.answer_callback_query(callback_query_id, Some("该审批已处理"), true)
                .await?;
            return Ok(true);
        };

        let meta = peek_approval_card_meta(self.approval_adapter_key(), approval_id);
        let actor_id = query.from.id.to_string();

        if meta.as_ref().is_some_and(|m| m.deny_only) && choice != ApprovalChoice::Deny {
            self.answer_callback_query(
                callback_query_id,
                Some("该命令因过长被截断，仅支持拒绝。"),
                true,
            )
            .await?;
            return Ok(true);
        }

        if let Some(authority) = meta.as_ref().and_then(|m| m.authority.as_ref()) {
            if let Err(refusal) = authority.check_actor(&actor_id, choice, true) {
                let refusal_text = crate::gateway::format_approval_refusal_zh(&refusal);
                self.answer_callback_query(callback_query_id, Some(&refusal_text), true)
                    .await?;
                return Ok(true);
            }
        }

        let is_gateway_queue = meta.as_ref().is_some_and(|m| m.is_gateway_queue)
            || hermes_tools::gateway_approval::has_pending(&session_key);

        let meta_admins: Vec<String> = meta
            .as_ref()
            .and_then(|m| m.authority.as_ref())
            .map(|a| a.admin_user_ids.clone())
            .unwrap_or_default();
        let outcome_label = if is_gateway_queue {
            match hermes_tools::gateway_approval::resolve_card(
                &session_key,
                &request_id,
                &actor_id,
                choice,
                &meta_admins,
                true,
            ) {
                hermes_tools::gateway_approval::CardResolution::Unauthorized(refusal) => {
                    let refusal_text = crate::gateway::format_approval_refusal_zh(&refusal);
                    self.answer_callback_query(callback_query_id, Some(&refusal_text), true)
                        .await?;
                    return Ok(true);
                }
                hermes_tools::gateway_approval::CardResolution::DenyOnly => {
                    self.answer_callback_query(
                        callback_query_id,
                        Some("该命令因过长被截断，仅支持拒绝。"),
                        true,
                    )
                    .await?;
                    return Ok(true);
                }
                hermes_tools::gateway_approval::CardResolution::NotFound => {
                    let _ = self.take_approval_card(approval_id, tap_chat)?;
                    let _ = take_approval_card_meta(self.approval_adapter_key(), approval_id);
                    ("审批已过期：该命令不再等待确认", "⌛ 审批已过期")
                }
                hermes_tools::gateway_approval::CardResolution::Resolved { choice, .. } => {
                    let _ = self.take_approval_card(approval_id, tap_chat)?;
                    let _ = take_approval_card_meta(self.approval_adapter_key(), approval_id);
                    approval_outcome_labels(choice)
                }
            }
        } else {
            let _ = self.take_approval_card(approval_id, tap_chat)?;
            let _ = take_approval_card_meta(self.approval_adapter_key(), approval_id);
            let resolved =
                approval::resolve_gateway_approval_card(&session_key, choice, &request_id);
            if resolved == 0 {
                ("审批已过期：该命令不再等待确认", "⌛ 审批已过期")
            } else {
                approval_outcome_labels(choice)
            }
        };

        self.answer_callback_query(callback_query_id, Some(outcome_label.0), false)
            .await?;

        // Best-effort edit of the card message to strip buttons and record outcome.
        let edit_message_id = query
            .message
            .as_ref()
            .map(|msg| msg.message_id)
            .or_else(|| meta.as_ref().and_then(|m| m.message_id));
        if let Some(message_id) = edit_message_id {
            let edit_chat = meta
                .as_ref()
                .map(|m| m.chat_id_str.clone())
                .unwrap_or_else(|| tap_chat.to_string());
            let base_text = meta
                .as_ref()
                .map(|m| m.card_text.as_str())
                .unwrap_or("命令审批");
            let updated = format!("{base_text}\n\n{}", outcome_label.1);
            if let Err(err) = self
                .edit_text_with_keyboard(
                    &edit_chat,
                    &message_id.to_string(),
                    &updated,
                    None,
                    Some("MarkdownV2"),
                )
                .await
            {
                tracing::debug!("Best-effort approval card edit skipped/failed: {}", err);
            }
        }
        Ok(true)
    }

    fn approval_adapter_key(&self) -> usize {
        self as *const TelegramAdapter as usize
    }

    /// Inspects the pending card without removing it when it was sent to `tap_chat`.
    fn peek_approval_card(
        &self,
        approval_id: u64,
        tap_chat: i64,
    ) -> Result<Option<(String, String)>, GatewayError> {
        let state = self
            .approval_state
            .lock()
            .map_err(|_| GatewayError::Platform("telegram approval state poisoned".to_string()))?;
        Ok(state
            .get(&approval_id)
            .filter(|(_, _, card_chat)| *card_chat == tap_chat)
            .map(|(session_key, request_id, _)| (session_key.clone(), request_id.clone())))
    }

    /// Removes and returns the pending card only when it was sent to `tap_chat`.
    fn take_approval_card(
        &self,
        approval_id: u64,
        tap_chat: i64,
    ) -> Result<Option<(String, String)>, GatewayError> {
        let mut state = self
            .approval_state
            .lock()
            .map_err(|_| GatewayError::Platform("telegram approval state poisoned".to_string()))?;
        let bound = state
            .get(&approval_id)
            .is_some_and(|(_, _, card_chat)| *card_chat == tap_chat);
        Ok(bound
            .then(|| {
                state
                    .remove(&approval_id)
                    .map(|(session_key, request_id, _)| (session_key, request_id))
            })
            .flatten())
    }

    /// Directly binds an `Arc<TelegramAdapter>` to handle interactive approval cards for
    /// `gateway` without requiring `poll_gateway` to be running (used in tests and direct setups).
    pub fn bind_gateway_approval_cards(
        self: &Arc<Self>,
        gateway: &crate::Gateway,
    ) -> TelegramCardChannelGuard {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<TelegramApprovalDispatch>();
        let adapter = Arc::clone(self);
        tokio::spawn(async move {
            while let Some(dispatch) = rx.recv().await {
                let res = adapter
                    .send_gateway_approval_prompt(
                        &dispatch.chat_id,
                        &dispatch.prompt,
                        None,
                        dispatch.thread_id,
                    )
                    .await
                    .is_ok();
                let _ = dispatch.reply_tx.send(res);
            }
        });
        register_gateway_telegram_card_channel(gateway as *const crate::Gateway as usize, tx)
    }

    // -----------------------------------------------------------------------
    // Helpers
    // -----------------------------------------------------------------------
}

const TELEGRAM_APPROVAL_MAX_SPLIT_MESSAGES: usize = 5;
const TELEGRAM_APPROVAL_MIN_PREVIEW_UTF16: usize = 120;

#[derive(Debug, Clone)]
struct ApprovalCardMeta {
    chat_id_str: String,
    message_id: Option<i64>,
    card_text: String,
    deny_only: bool,
    is_gateway_queue: bool,
    authority: Option<hermes_tools::gateway_approval::ApprovalAuthority>,
}

static APPROVAL_CARD_META: std::sync::LazyLock<Mutex<HashMap<(usize, u64), ApprovalCardMeta>>> =
    std::sync::LazyLock::new(Default::default);

struct ApprovalCardReservationGuard<'a> {
    approval_state: &'a Mutex<HashMap<u64, (String, String, i64)>>,
    adapter_key: usize,
    approval_id: u64,
    armed: bool,
}

impl ApprovalCardReservationGuard<'_> {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ApprovalCardReservationGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(mut state) = self.approval_state.lock() {
            state.remove(&self.approval_id);
        }
        let _ = take_approval_card_meta(self.adapter_key, self.approval_id);
    }
}

fn store_approval_card_meta(adapter_key: usize, approval_id: u64, meta: ApprovalCardMeta) {
    if let Ok(mut map) = APPROVAL_CARD_META.lock() {
        map.insert((adapter_key, approval_id), meta);
    }
}

fn update_approval_card_message_id(adapter_key: usize, approval_id: u64, message_id: i64) {
    if let Ok(mut map) = APPROVAL_CARD_META.lock() {
        if let Some(meta) = map.get_mut(&(adapter_key, approval_id)) {
            meta.message_id = Some(message_id);
        }
    }
}

fn peek_approval_card_meta(adapter_key: usize, approval_id: u64) -> Option<ApprovalCardMeta> {
    APPROVAL_CARD_META
        .lock()
        .ok()
        .and_then(|map| map.get(&(adapter_key, approval_id)).cloned())
}

fn take_approval_card_meta(adapter_key: usize, approval_id: u64) -> Option<ApprovalCardMeta> {
    APPROVAL_CARD_META
        .lock()
        .ok()
        .and_then(|mut map| map.remove(&(adapter_key, approval_id)))
}

pub(crate) struct TelegramApprovalDispatch {
    pub(crate) chat_id: String,
    pub(crate) prompt: hermes_tools::gateway_approval::PendingApprovalPrompt,
    pub(crate) thread_id: Option<i64>,
    pub(crate) reply_tx: tokio::sync::oneshot::Sender<bool>,
}

static TELEGRAM_APPROVAL_CHANNELS: std::sync::LazyLock<
    Mutex<HashMap<usize, tokio::sync::mpsc::UnboundedSender<TelegramApprovalDispatch>>>,
> = std::sync::LazyLock::new(Default::default);

/// RAII guard unregistering a gateway's Telegram approval card dispatch channel on drop.
pub struct TelegramCardChannelGuard {
    gateway_id: usize,
}

impl Drop for TelegramCardChannelGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = TELEGRAM_APPROVAL_CHANNELS.lock() {
            map.remove(&self.gateway_id);
        }
    }
}

pub(crate) fn register_gateway_telegram_card_channel(
    gateway_id: usize,
    tx: tokio::sync::mpsc::UnboundedSender<TelegramApprovalDispatch>,
) -> TelegramCardChannelGuard {
    if let Ok(mut map) = TELEGRAM_APPROVAL_CHANNELS.lock() {
        map.insert(gateway_id, tx);
    }
    TelegramCardChannelGuard { gateway_id }
}

pub(crate) fn has_gateway_telegram_card_channel(gateway_id: usize) -> bool {
    TELEGRAM_APPROVAL_CHANNELS
        .lock()
        .ok()
        .is_some_and(|map| map.get(&gateway_id).is_some_and(|tx| !tx.is_closed()))
}

pub(crate) async fn try_send_gateway_telegram_approval_card(
    gateway_id: usize,
    chat_id: String,
    prompt: hermes_tools::gateway_approval::PendingApprovalPrompt,
    thread_id: Option<i64>,
) -> Option<bool> {
    let tx = TELEGRAM_APPROVAL_CHANNELS
        .lock()
        .ok()
        .and_then(|map| map.get(&gateway_id).cloned())?;
    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
    if tx
        .send(TelegramApprovalDispatch {
            chat_id,
            prompt,
            thread_id,
            reply_tx,
        })
        .is_err()
    {
        return None;
    }
    reply_rx.await.ok()
}

pub(crate) fn parse_approval_callback_v2(data: &str) -> Option<(ApprovalChoice, u64)> {
    if let Some(parsed) = parse_approval_callback(data) {
        return Some(parsed);
    }
    let mut parts = data.split(':');
    if parts.next()? != "approval" || parts.next()? != "always" {
        return None;
    }
    let approval_id = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((ApprovalChoice::Always, approval_id))
}

fn approval_outcome_labels(choice: ApprovalChoice) -> (&'static str, &'static str) {
    match choice {
        ApprovalChoice::Once => ("已批准", "✅ 已批准（本次）"),
        ApprovalChoice::Session => ("已批准", "✅ 已批准（本会话）"),
        ApprovalChoice::Always => ("已批准", "✅ 已永久批准"),
        ApprovalChoice::Deny => ("已拒绝", "⛔ 已拒绝"),
    }
}

fn build_exec_approval_keyboard(
    approval_id: u64,
    allow_session: bool,
    allow_permanent: bool,
    smart_denied: bool,
    deny_only: bool,
) -> InlineKeyboardMarkup {
    if deny_only {
        return InlineKeyboardMarkup {
            inline_keyboard: vec![vec![InlineKeyboardButton {
                text: "拒绝".to_string(),
                callback_data: Some(format!("approval:deny:{approval_id}")),
                url: None,
            }]],
        };
    }
    let mut rows = Vec::new();
    let mut row1 = vec![InlineKeyboardButton {
        text: "本次允许".to_string(),
        callback_data: Some(format!("approval:once:{approval_id}")),
        url: None,
    }];
    if !smart_denied && allow_session {
        row1.push(InlineKeyboardButton {
            text: "本会话允许".to_string(),
            callback_data: Some(format!("approval:session:{approval_id}")),
            url: None,
        });
    }
    rows.push(row1);
    if !smart_denied && allow_session && allow_permanent {
        rows.push(vec![InlineKeyboardButton {
            text: "始终允许".to_string(),
            callback_data: Some(format!("approval:always:{approval_id}")),
            url: None,
        }]);
    }
    rows.push(vec![InlineKeyboardButton {
        text: "拒绝".to_string(),
        callback_data: Some(format!("approval:deny:{approval_id}")),
        url: None,
    }]);
    InlineKeyboardMarkup {
        inline_keyboard: rows,
    }
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn markdown_v2_utf16_len(s: &str) -> usize {
    utf16_len(&to_telegram_markdown_v2(s))
}

fn fits_telegram_single_message(s: &str) -> bool {
    s.len() <= MAX_MESSAGE_LENGTH && markdown_v2_utf16_len(s) <= MAX_MESSAGE_LENGTH
}

/// A backtick fence longer than any backtick run in `text` (min 3).
/// Mirrors `official/gateway/platforms/base_exec_approval.py::code_fence`.
fn code_fence(text: &str) -> String {
    let mut max_run = 0usize;
    let mut current = 0usize;
    for ch in text.chars() {
        if ch == '`' {
            current += 1;
            max_run = max_run.max(current);
        } else {
            current = 0;
        }
    }
    "`".repeat(3usize.max(max_run + 1))
}

fn format_approval_window(timeout_secs: u64) -> String {
    if timeout_secs >= 60 && timeout_secs.is_multiple_of(60) {
        let mins = timeout_secs / 60;
        format!("{mins} 分钟")
    } else {
        format!("{timeout_secs} 秒")
    }
}

/// Find the longest UTF-8 prefix of `text` for which `predicate(prefix)` holds.
fn longest_fitting_prefix<'a>(text: &'a str, predicate: impl Fn(&str) -> bool) -> &'a str {
    if predicate(text) {
        return text;
    }
    let boundaries: Vec<usize> = text
        .char_indices()
        .map(|(idx, _)| idx)
        .chain(std::iter::once(text.len()))
        .collect();
    let mut lo = 0usize;
    let mut hi = boundaries.len().saturating_sub(1);
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if predicate(&text[..boundaries[mid]]) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    &text[..boundaries[lo]]
}

fn compose_exec_approval_card(
    preview: &str,
    fence: &str,
    description: &str,
    cut_notice: &str,
    deadline_line: &str,
    smart_deny_line: &str,
) -> String {
    format!(
        "Hermes 请求执行需要你确认的命令\n\n{fence}\n{preview}\n{fence}\n\n拦截原因：{description}{cut_notice}{deadline_line}{smart_deny_line}"
    )
}

/// Renders an exec-approval card within Telegram's 4096 UTF-16 code unit limit.
///
/// Mirrors `official/gateway/platforms/base_exec_approval.py::render_exec_approval`
/// and `fit_fenced`: dynamic backtick fence sizing, UTF-16 budget accounting after
/// MarkdownV2 escaping, reason yielding before deadline/cut notice.
pub(crate) fn render_exec_approval_card(
    command: &str,
    description: &str,
    smart_denied: bool,
    full_command_shown: bool,
    timeout_secs: u64,
) -> (String, bool) {
    let total_chars = command.chars().count();
    let cut_notice = if full_command_shown {
        format!("\n\n完整命令已在上方发送（共 {total_chars} 字符）。")
    } else {
        format!(
            "\n\n命令已截断（共 {total_chars} 字符）— 无法完整原样展示，因此仅支持拒绝。"
        )
    };
    let deadline_line = format!(
        "\n\n审批将在 {} 后超时 — 若不操作则不会执行该命令。",
        format_approval_window(timeout_secs)
    );
    let smart_deny_line = if smart_denied {
        "\n\n已由智能安全检查标记 — 仅提供「本次允许」或「拒绝」。"
    } else {
        ""
    };
    let desc_raw = if description.trim().is_empty() {
        "高风险命令需要明确审批"
    } else {
        description.trim()
    };

    // Shorten reason first if needed so deadline, cut notice, and minimum preview survive.
    let desc_fits = |d: &str| {
        let probe_preview = "x".repeat(TELEGRAM_APPROVAL_MIN_PREVIEW_UTF16);
        let candidate = compose_exec_approval_card(
            &probe_preview,
            "```",
            d,
            &cut_notice,
            &deadline_line,
            smart_deny_line,
        );
        fits_telegram_single_message(&candidate)
    };
    let fitted_desc = if desc_fits(desc_raw) {
        desc_raw.to_string()
    } else {
        let prefix = longest_fitting_prefix(desc_raw, |d| desc_fits(&format!("{d}...")));
        format!("{prefix}...")
    };

    let full_fence = code_fence(command);
    let full_card = compose_exec_approval_card(
        command,
        &full_fence,
        &fitted_desc,
        "",
        &deadline_line,
        smart_deny_line,
    );
    if fits_telegram_single_message(&full_card) {
        return (full_card, false);
    }

    // Bisect fence length per official `fit_fenced`.
    let fit_for_fence = |fence: &str| -> String {
        let prefix = longest_fitting_prefix(command, |p| {
            let preview = format!("{p}...");
            let candidate = compose_exec_approval_card(
                &preview,
                fence,
                &fitted_desc,
                &cut_notice,
                &deadline_line,
                smart_deny_line,
            );
            fits_telegram_single_message(&candidate)
        });
        format!("{prefix}...")
    };

    let mut lo = 3usize;
    let mut hi = full_fence.len().max(3);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let fence = "`".repeat(mid);
        let shown = fit_for_fence(&fence);
        if code_fence(&shown).len() <= mid {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    let chosen_fence = "`".repeat(lo);
    let preview = fit_for_fence(&chosen_fence);
    let final_fence = code_fence(&preview);
    let card = compose_exec_approval_card(
        &preview,
        &final_fence,
        &fitted_desc,
        &cut_notice,
        &deadline_line,
        smart_deny_line,
    );
    (card, true)
}

fn split_verbatim_command_chunks(command: &str, max_chunks: usize) -> Option<Vec<String>> {
    if max_chunks == 0 {
        return None;
    }
    let mut chunks = Vec::new();
    let mut rest = command;
    while !rest.is_empty() {
        if chunks.len() >= max_chunks {
            return None;
        }
        let prefix = longest_fitting_prefix(rest, |p| {
            let fenced = format!("```\n{p}\n```");
            fits_telegram_single_message(&fenced)
        });
        if prefix.is_empty() {
            return None;
        }
        chunks.push(prefix.to_string());
        rest = &rest[prefix.len()..];
    }
    Some(chunks)
}
