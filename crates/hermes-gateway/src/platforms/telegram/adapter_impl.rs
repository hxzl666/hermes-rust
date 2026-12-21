include!("adapter_impl/core.rs");
include!("adapter_impl/skill_menu_i18n.rs");
include!("adapter_impl/markdown_html.rs");
include!("adapter_impl/rich_text.rs");
include!("adapter_impl/message_routing.rs");
include!("adapter_impl/text_delivery.rs");
include!("adapter_impl/media_delivery.rs");
include!("adapter_impl/polling.rs");
include!("adapter_impl/message_parsing.rs");
include!("adapter_impl/files_admin.rs");
include!("adapter_impl/image_approval.rs");
include!("adapter_impl/model_picker.rs");
include!("adapter_impl/learn_review.rs");
include!("adapter_impl/http_helpers.rs");

#[async_trait]
impl PlatformAdapter for TelegramAdapter {
    async fn start(&self) -> Result<(), GatewayError> {
        info!(
            "Telegram adapter starting (token: {})",
            describe_secret(&self.config.token)
        );
        self.base.mark_running();
        match self.register_command_menu().await {
            Ok(count) if count > 0 => {
                info!(count, "Telegram command menu registered");
            }
            Ok(_) => {}
            Err(err) => {
                warn!(error = %err, "Telegram command menu registration failed");
            }
        }
        Ok(())
    }

    async fn stop(&self) -> Result<(), GatewayError> {
        info!("Telegram adapter stopping");
        self.base.mark_stopped();
        self.stop_signal.notify_one();
        Ok(())
    }

    async fn send_message(
        &self,
        chat_id: &str,
        text: &str,
        parse_mode: Option<ParseMode>,
    ) -> Result<(), GatewayError> {
        let format = self.resolve_outbound_format(parse_mode);
        self.send_text_inner_formatted(chat_id, text, format, None, None, None)
            .await?;
        Ok(())
    }

    async fn send_message_with_options(
        &self,
        chat_id: &str,
        text: &str,
        parse_mode: Option<ParseMode>,
        options: SendMessageOptions,
    ) -> Result<(), GatewayError> {
        let format = self.resolve_outbound_format(parse_mode);
        let parsed_thread = options
            .thread_id
            .as_deref()
            .map(str::trim)
            .and_then(|raw| raw.parse::<i64>().ok())
            .filter(|id| *id > 0);
        self.send_text_inner_formatted(chat_id, text, format, None, None, parsed_thread)
            .await?;
        Ok(())
    }

    async fn send_message_tracked(
        &self,
        chat_id: &str,
        text: &str,
        parse_mode: Option<ParseMode>,
        options: SendMessageOptions,
    ) -> Result<Option<String>, GatewayError> {
        if text.trim().is_empty() {
            return Ok(None);
        }
        let format = self.resolve_outbound_format(parse_mode);
        let parsed_thread = options
            .thread_id
            .as_deref()
            .map(str::trim)
            .and_then(|raw| raw.parse::<i64>().ok())
            .filter(|id| *id > 0);
        let sent_id = self
            .send_text_single_anchor_formatted(chat_id, text, format, None, parsed_thread)
            .await?;
        Ok(sent_id.map(|id| id.to_string()))
    }

    async fn send_or_update_status(
        &self,
        chat_id: &str,
        status_key: &str,
        text: &str,
        parse_mode: Option<ParseMode>,
    ) -> Result<(), GatewayError> {
        if text.trim().is_empty() {
            return Ok(());
        }
        let key = (chat_id.to_string(), status_key.to_string());
        let existing_id = self
            .status_message_ids
            .lock()
            .ok()
            .and_then(|ids| ids.get(&key).cloned());
        let format = self.resolve_outbound_format(parse_mode);

        if let Some(message_id) = existing_id {
            match self
                .edit_text_formatted(chat_id, &message_id, text, format)
                .await
            {
                Ok(()) => return Ok(()),
                Err(err) => {
                    warn!(
                        chat_id,
                        status_key,
                        message_id,
                        error = %err,
                        "Telegram status edit failed; sending replacement status message"
                    );
                }
            }
        }

        let sent_ids = self
            .send_text_inner_formatted(chat_id, text, format, None, None, None)
            .await?;
        if let Some(message_id) = sent_ids.first() {
            if let Ok(mut ids) = self.status_message_ids.lock() {
                ids.insert(key, message_id.to_string());
            }
        }
        Ok(())
    }

    async fn edit_message(
        &self,
        chat_id: &str,
        message_id: &str,
        text: &str,
    ) -> Result<(), GatewayError> {
        let format = self.resolve_outbound_format(None);
        self.edit_text_formatted(chat_id, message_id, text, format)
            .await
    }

    async fn edit_preview_message(
        &self,
        chat_id: &str,
        message_id: &str,
        text: &str,
    ) -> Result<(), GatewayError> {
        let format = self.resolve_outbound_format(None);
        self.edit_text_preview_formatted(chat_id, message_id, text, format)
            .await
    }

    fn fits_single_message(&self, text: &str, max_units: usize) -> bool {
        let limit = if max_units == 0 {
            MAX_MESSAGE_LENGTH
        } else {
            max_units.min(MAX_MESSAGE_LENGTH)
        };
        let format = self.resolve_outbound_format(None);
        let rendered = self.outgoing_text_for_format(text, format);
        crate::stream::utf16_len(&rendered) <= limit
    }

    async fn send_file(
        &self,
        chat_id: &str,
        file_path: &str,
        caption: Option<&str>,
    ) -> Result<(), GatewayError> {
        self.send_file_with_media_options(chat_id, file_path, caption, MediaSendOptions::default())
            .await
    }

    async fn send_file_with_options(
        &self,
        chat_id: &str,
        file_path: &str,
        caption: Option<&str>,
        options: SendMessageOptions,
    ) -> Result<(), GatewayError> {
        self.send_file_with_media_options(
            chat_id,
            file_path,
            caption,
            MediaSendOptions::from_send_options(options),
        )
        .await
    }

    async fn send_file_with_media_options(
        &self,
        chat_id: &str,
        file_path: &str,
        caption: Option<&str>,
        options: MediaSendOptions,
    ) -> Result<(), GatewayError> {
        let parsed_thread = options
            .send_options
            .thread_id
            .as_deref()
            .map(str::trim)
            .and_then(|raw| raw.parse::<i64>().ok())
            .filter(|id| *id > 0);
        let parsed_reply = options
            .reply_to_message_id
            .as_deref()
            .map(str::trim)
            .and_then(|raw| raw.parse::<i64>().ok())
            .filter(|id| *id > 0);
        self.send_file_routed_with_options(
            chat_id,
            file_path,
            caption,
            options.as_voice,
            options.as_document,
            parsed_reply,
            parsed_thread,
        )
        .await?;
        Ok(())
    }

    async fn send_image_url(
        &self,
        chat_id: &str,
        image_url: &str,
        caption: Option<&str>,
    ) -> Result<(), GatewayError> {
        self.send_image_url_with_options(chat_id, image_url, caption, None, None)
            .await
    }

    async fn send_image_url_with_media_options(
        &self,
        chat_id: &str,
        image_url: &str,
        caption: Option<&str>,
        options: MediaSendOptions,
    ) -> Result<(), GatewayError> {
        let parsed_thread = options
            .send_options
            .thread_id
            .as_deref()
            .map(str::trim)
            .and_then(|raw| raw.parse::<i64>().ok())
            .filter(|id| *id > 0);
        let parsed_reply = options
            .reply_to_message_id
            .as_deref()
            .map(str::trim)
            .and_then(|raw| raw.parse::<i64>().ok())
            .filter(|id| *id > 0);
        if options.as_document {
            self.send_image_url_as_document(
                chat_id,
                image_url,
                caption,
                parsed_reply,
                parsed_thread,
            )
            .await
        } else {
            self.send_image_url_with_options(
                chat_id,
                image_url,
                caption,
                parsed_reply,
                parsed_thread,
            )
            .await
        }
    }

    async fn delete_message(&self, chat_id: &str, message_id: &str) -> Result<bool, GatewayError> {
        let (base_chat_id, thread_id) = Self::split_gateway_chat_thread(chat_id);
        let message_id = if thread_id.is_some() {
            message_id
                .split_once(':')
                .map(|(_, id)| id)
                .unwrap_or(message_id)
        } else {
            message_id
        };
        let url = format!("{}/deleteMessage", self.api_base);
        let message_id = message_id.parse::<i64>().map_err(|err| {
            GatewayError::SendFailed(format!("invalid Telegram message_id '{message_id}': {err}"))
        })?;
        let body = serde_json::json!({
            "chat_id": base_chat_id,
            "message_id": message_id,
        });
        let resp: TelegramResponse<bool> = self.post_json(&url, &body).await?;
        if resp.ok {
            Ok(resp.result.unwrap_or(true))
        } else {
            Err(GatewayError::SendFailed(
                resp.description
                    .unwrap_or_else(|| "deleteMessage failed".to_string()),
            ))
        }
    }

    async fn add_reaction(
        &self,
        chat_id: &str,
        message_id: &str,
        emoji: &str,
    ) -> Result<(), GatewayError> {
        self.set_message_reaction(chat_id, message_id, Some(emoji))
            .await
    }

    async fn remove_reaction(
        &self,
        chat_id: &str,
        message_id: &str,
        _emoji: &str,
    ) -> Result<(), GatewayError> {
        self.set_message_reaction(chat_id, message_id, None).await
    }

    async fn send_model_picker(
        &self,
        chat_id: &str,
        session_key: &str,
        current_model: Option<&str>,
        models: &[ModelPickerOption],
        thread_id: Option<&str>,
        reply_to_message_id: Option<&str>,
    ) -> Result<bool, GatewayError> {
        self.send_model_picker_card(
            chat_id,
            session_key,
            current_model,
            models,
            thread_id,
            reply_to_message_id,
        )
        .await
    }

    async fn send_learn_review_card(
        &self,
        chat_id: &str,
        session_key: &str,
        card: &LearnReviewCard,
        thread_id: Option<&str>,
        reply_to_message_id: Option<&str>,
    ) -> Result<bool, GatewayError> {
        self.send_learn_review_card_msg(
            chat_id,
            session_key,
            card,
            thread_id,
            reply_to_message_id,
        )
        .await
    }

    fn typing_indicator_enabled(&self) -> bool {
        self.config.typing_indicator
    }

    async fn send_typing_action(
        &self,
        chat_id: &str,
        thread_id: Option<&str>,
    ) -> Result<(), GatewayError> {
        if !self.config.typing_indicator {
            return Ok(());
        }
        let parsed_thread = thread_id
            .map(str::trim)
            .and_then(|raw| raw.parse::<i64>().ok())
            .filter(|id| *id > 0);
        self.send_chat_action(chat_id, "typing", parsed_thread)
            .await
    }

    fn is_running(&self) -> bool {
        self.base.is_running()
    }

    fn splits_long_messages(&self) -> bool {
        true
    }

    fn platform_name(&self) -> &str {
        "telegram"
    }
}

// ---------------------------------------------------------------------------
// Utility functions
// ---------------------------------------------------------------------------

fn is_markdown_v2_parse_mode(parse_mode: Option<&str>) -> bool {
    parse_mode.is_some_and(|mode| mode.eq_ignore_ascii_case("MarkdownV2"))
}

/// If `escape_safe` is true and `slice[..cut]` ends with an odd run of
/// backslashes, step back one byte so we never split a MarkdownV2 `\<char>`
/// escape pair across chunks or at a preview truncation boundary.
fn adjust_markdown_v2_cut(slice: &str, cut: usize, escape_safe: bool) -> usize {
    if !escape_safe || cut <= 1 {
        return cut;
    }
    let trailing_backslashes = slice[..cut]
        .bytes()
        .rev()
        .take_while(|&b| b == b'\\')
        .count();
    if trailing_backslashes % 2 == 1 {
        cut - 1
    } else {
        cut
    }
}

/// Truncate an already-rendered message so its UTF-16 code-unit length does not
/// exceed `max_units`, never splitting a multi-byte char, surrogate pair, or
/// (when `escape_safe` is true) a MarkdownV2 escape sequence.
fn truncate_rendered_utf16(text: &str, max_units: usize, escape_safe: bool) -> String {
    if max_units == 0 {
        return String::new();
    }
    if crate::stream::utf16_len(text) <= max_units {
        return text.to_string();
    }
    let mut used = 0usize;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let ch_units = ch.len_utf16();
        if used + ch_units > max_units {
            break;
        }
        used += ch_units;
        end = idx + ch.len_utf8();
    }
    let end = adjust_markdown_v2_cut(text, end, escape_safe);
    text[..end].to_string()
}

/// Split an already-rendered message into chunks bounded by UTF-16 code units,
/// preferring newline boundaries and keeping MarkdownV2 escape sequences intact
/// when `escape_safe` is true.
fn split_rendered_message(text: &str, max_units: usize, escape_safe: bool) -> Vec<String> {
    if max_units == 0 || crate::stream::utf16_len(text) <= max_units {
        return vec![text.to_string()];
    }

    let mut chunks = Vec::new();
    let mut remaining = text;

    while !remaining.is_empty() {
        if crate::stream::utf16_len(remaining) <= max_units {
            chunks.push(remaining.to_string());
            break;
        }

        let mut used = 0usize;
        let mut hard_end = 0usize;
        for (idx, ch) in remaining.char_indices() {
            let ch_units = ch.len_utf16();
            if used + ch_units > max_units {
                break;
            }
            used += ch_units;
            hard_end = idx + ch.len_utf8();
        }
        if hard_end == 0 {
            hard_end = remaining
                .chars()
                .next()
                .map(char::len_utf8)
                .unwrap_or(remaining.len());
        }

        let preferred = remaining[..hard_end]
            .rfind('\n')
            .map(|pos| pos + 1)
            .filter(|&pos| pos > 0)
            .unwrap_or(hard_end);
        let break_at = adjust_markdown_v2_cut(remaining, preferred, escape_safe);
        let break_at = if break_at == 0 { hard_end } else { break_at };

        chunks.push(remaining[..break_at].to_string());
        remaining = &remaining[break_at..];
    }

    chunks
}

/// Split a message into chunks that fit within the given max UTF-16 code-unit
/// length, preferring to break at newline boundaries.
#[cfg(test)]
fn split_message(text: &str, max_len: usize) -> Vec<String> {
    split_rendered_message(text, max_len, false)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut truncated = text
        .chars()
        .take(max_chars.saturating_sub(3))
        .collect::<String>();
    truncated.push_str("...");
    truncated
}

fn parse_approval_callback(data: &str) -> Option<(ApprovalChoice, u64)> {
    let mut parts = data.split(':');
    if parts.next()? != "approval" {
        return None;
    }
    let choice = match parts.next()? {
        "once" => ApprovalChoice::Once,
        "session" => ApprovalChoice::Session,
        "deny" => ApprovalChoice::Deny,
        _ => return None,
    };
    let approval_id = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((choice, approval_id))
}
