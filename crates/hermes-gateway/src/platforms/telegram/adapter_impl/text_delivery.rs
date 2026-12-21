#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutboundFormat<'a> {
    Plain,
    MarkdownV2,
    RawHtml,
    MarkdownHtml,
    Custom(&'a str),
}

impl<'a> OutboundFormat<'a> {
    fn from_raw_parse_mode(parse_mode: Option<&'a str>) -> Self {
        match parse_mode {
            None => Self::Plain,
            Some(mode) if mode.eq_ignore_ascii_case("MarkdownV2") => Self::MarkdownV2,
            Some(mode) if mode.eq_ignore_ascii_case("HTML") => Self::RawHtml,
            Some(other) => Self::Custom(other),
        }
    }

    fn parse_mode_str(self) -> Option<&'a str> {
        match self {
            Self::Plain => None,
            Self::MarkdownV2 => Some("MarkdownV2"),
            Self::RawHtml | Self::MarkdownHtml => Some("HTML"),
            Self::Custom(other) => Some(other),
        }
    }

    fn is_markdown_v2(self) -> bool {
        matches!(self, Self::MarkdownV2)
    }

    fn is_html(self) -> bool {
        matches!(self, Self::RawHtml | Self::MarkdownHtml)
    }
}

impl TelegramAdapter {
    /// Send a text message with optional thread id, returning sent Telegram message IDs.
    pub async fn send_text_with_thread(
        &self,
        chat_id: &str,
        text: &str,
        parse_mode: Option<&str>,
        reply_to_message_id: Option<i64>,
        message_thread_id: Option<i64>,
    ) -> Result<Vec<i64>, GatewayError> {
        self.send_text_inner(
            chat_id,
            text,
            parse_mode,
            reply_to_message_id,
            None,
            message_thread_id,
        )
        .await
    }

    /// Send a text message, splitting into multiple messages if it exceeds
    /// the 4096 character limit.
    pub async fn send_text(
        &self,
        chat_id: &str,
        text: &str,
        parse_mode: Option<&str>,
        reply_to_message_id: Option<i64>,
    ) -> Result<Vec<i64>, GatewayError> {
        self.send_text_inner(chat_id, text, parse_mode, reply_to_message_id, None, None)
            .await
    }

    /// Send a text message with an inline keyboard attached.
    pub async fn send_text_with_keyboard(
        &self,
        chat_id: &str,
        text: &str,
        keyboard: InlineKeyboardMarkup,
        parse_mode: Option<&str>,
        reply_to_message_id: Option<i64>,
        message_thread_id: Option<i64>,
    ) -> Result<Vec<i64>, GatewayError> {
        self.send_text_inner(
            chat_id,
            text,
            parse_mode,
            reply_to_message_id,
            Some(keyboard),
            message_thread_id,
        )
        .await
    }

    async fn send_text_inner(
        &self,
        chat_id: &str,
        text: &str,
        parse_mode: Option<&str>,
        reply_to_message_id: Option<i64>,
        keyboard: Option<InlineKeyboardMarkup>,
        message_thread_id: Option<i64>,
    ) -> Result<Vec<i64>, GatewayError> {
        self.send_text_inner_formatted(
            chat_id,
            text,
            OutboundFormat::from_raw_parse_mode(parse_mode),
            reply_to_message_id,
            keyboard,
            message_thread_id,
        )
        .await
    }

    async fn send_text_inner_formatted(
        &self,
        chat_id: &str,
        text: &str,
        format: OutboundFormat<'_>,
        reply_to_message_id: Option<i64>,
        keyboard: Option<InlineKeyboardMarkup>,
        message_thread_id: Option<i64>,
    ) -> Result<Vec<i64>, GatewayError> {
        if text.trim().is_empty() {
            tracing::debug!(
                chat_id = chat_id,
                "Skipping Telegram sendMessage with empty/whitespace text"
            );
            return Ok(Vec::new());
        }
        let (chat_id, inferred_thread_id) = Self::split_gateway_chat_thread(chat_id);
        let message_thread_id = message_thread_id.or(inferred_thread_id);
        if self.should_attempt_rich_text(text, keyboard.as_ref()) {
            if let Some(message_id) = self
                .try_send_rich_text(chat_id, text, reply_to_message_id, message_thread_id)
                .await?
            {
                return Ok(vec![message_id]);
            }
        }

        let rendered = self.outgoing_text_for_format(text, format);
        if rendered.trim().is_empty() {
            tracing::debug!(
                chat_id = chat_id,
                "Skipping Telegram sendMessage after rendering produced empty/whitespace text"
            );
            return Ok(Vec::new());
        }
        let chunks: Vec<(String, Option<&str>)> = if format.is_html() {
            split_telegram_html_utf16(&rendered, MAX_MESSAGE_LENGTH)
                .into_iter()
                .filter(|(chunk, pm)| {
                    if pm.is_some() {
                        !strip_telegram_html_tags(chunk).trim().is_empty()
                    } else {
                        !chunk.trim().is_empty()
                    }
                })
                .collect()
        } else {
            let pm = format.parse_mode_str();
            split_rendered_message(&rendered, MAX_MESSAGE_LENGTH, format.is_markdown_v2())
                .into_iter()
                .filter(|chunk| !chunk.trim().is_empty())
                .map(|chunk| (chunk, pm))
                .collect()
        };
        if chunks.is_empty() {
            return Ok(Vec::new());
        }
        let mut message_ids = Vec::new();

        for (i, (rendered_chunk, chunk_parse_mode)) in chunks.iter().enumerate() {
            let mut body = serde_json::json!({
                "chat_id": chat_id,
                "text": rendered_chunk,
            });

            if let Some(pm) = chunk_parse_mode {
                body["parse_mode"] = serde_json::Value::String((*pm).to_string());
            }

            if self.config.disable_link_previews {
                body["disable_web_page_preview"] = serde_json::Value::Bool(true);
            }

            if let Some(thread_id) = message_thread_id {
                body["message_thread_id"] = serde_json::Value::Number(thread_id.into());
            }

            if self.should_thread_reply(reply_to_message_id, i) {
                if let Some(reply_id) = reply_to_message_id {
                    body["reply_to_message_id"] = serde_json::Value::Number(reply_id.into());
                }
            }

            // Attach keyboard only to the last chunk.
            if i == chunks.len() - 1 {
                if let Some(ref kb) = keyboard {
                    body["reply_markup"] =
                        serde_json::to_value(kb).unwrap_or(serde_json::Value::Null);
                }
            }

            let plain_fallback = chunk_parse_mode.map(|_| {
                if format.is_html() {
                    strip_telegram_html_tags(rendered_chunk)
                } else {
                    rendered_chunk.clone()
                }
            });

            let resp: TelegramResponse<SentMessage> = self
                .send_json_with_thread_and_parse_fallback(
                    "sendMessage",
                    body,
                    plain_fallback.as_deref(),
                )
                .await?;

            if let Some(msg) = resp.result {
                message_ids.push(msg.message_id);
            } else {
                return Err(GatewayError::SendFailed(
                    resp.description
                        .unwrap_or_else(|| "sendMessage returned no message".to_string()),
                ));
            }
        }

        Ok(message_ids)
    }

    /// Send a single trackable streaming preview anchor message (capped to one
    /// Telegram message after parse-mode rendering/escaping so previews never
    /// leave orphaned overflow bubbles in chat).
    async fn send_text_single_anchor_formatted(
        &self,
        chat_id: &str,
        text: &str,
        format: OutboundFormat<'_>,
        reply_to_message_id: Option<i64>,
        message_thread_id: Option<i64>,
    ) -> Result<Option<i64>, GatewayError> {
        if text.trim().is_empty() {
            tracing::debug!(
                chat_id = chat_id,
                "Skipping Telegram single-anchor sendMessage with empty/whitespace text"
            );
            return Ok(None);
        }
        let (chat_id, inferred_thread_id) = Self::split_gateway_chat_thread(chat_id);
        let message_thread_id = message_thread_id.or(inferred_thread_id);
        if self.should_attempt_rich_text(text, None) {
            if let Some(message_id) = self
                .try_send_rich_text(chat_id, text, reply_to_message_id, message_thread_id)
                .await?
            {
                return Ok(Some(message_id));
            }
        }

        let rendered = self.outgoing_text_for_format(text, format);
        let capped = if format.is_html() {
            truncate_telegram_html_utf16(&rendered, MAX_MESSAGE_LENGTH)
        } else {
            truncate_rendered_utf16(&rendered, MAX_MESSAGE_LENGTH, format.is_markdown_v2())
        };
        let is_empty_rendered = if format.is_html() {
            strip_telegram_html_tags(&capped).trim().is_empty()
        } else {
            capped.trim().is_empty()
        };
        if is_empty_rendered {
            tracing::debug!(
                chat_id = chat_id,
                "Skipping Telegram single-anchor sendMessage after rendering produced empty/whitespace text"
            );
            return Ok(None);
        }
        let mut body = serde_json::json!({
            "chat_id": chat_id,
            "text": capped,
        });

        let parse_mode = format.parse_mode_str();
        if let Some(pm) = parse_mode {
            body["parse_mode"] = serde_json::Value::String(pm.to_string());
        }

        if self.config.disable_link_previews {
            body["disable_web_page_preview"] = serde_json::Value::Bool(true);
        }

        if let Some(thread_id) = message_thread_id {
            body["message_thread_id"] = serde_json::Value::Number(thread_id.into());
        }

        if self.should_thread_reply(reply_to_message_id, 0) {
            if let Some(reply_id) = reply_to_message_id {
                body["reply_to_message_id"] = serde_json::Value::Number(reply_id.into());
            }
        }

        let plain_fallback = parse_mode.map(|_| {
            if format.is_html() {
                strip_telegram_html_tags(&capped)
            } else {
                truncate_rendered_utf16(text, MAX_MESSAGE_LENGTH, false)
            }
        });

        let resp: TelegramResponse<SentMessage> = self
            .send_json_with_thread_and_parse_fallback(
                "sendMessage",
                body,
                plain_fallback.as_deref(),
            )
            .await?;

        resp.result
            .map(|msg| Some(msg.message_id))
            .ok_or_else(|| {
                GatewayError::SendFailed(
                    resp.description
                        .unwrap_or_else(|| "sendMessage returned no message".to_string()),
                )
            })
    }

    async fn try_send_rich_text(
        &self,
        chat_id: &str,
        text: &str,
        reply_to_message_id: Option<i64>,
        message_thread_id: Option<i64>,
    ) -> Result<Option<i64>, GatewayError> {
        let body = self.rich_message_body(chat_id, text, reply_to_message_id, message_thread_id);
        let resp: TelegramResponse<SentMessage> = match self
            .send_json_with_thread_fallback("sendRichMessage", body)
            .await
        {
            Ok(resp) => resp,
            Err(err) if Self::rich_fallback_error(&err) => {
                if Self::rich_capability_error(&err) {
                    self.latch_rich_send_disabled();
                }
                return Ok(None);
            }
            Err(err) => return Err(err),
        };
        resp.result
            .map(|msg| msg.message_id)
            .ok_or_else(|| GatewayError::SendFailed("sendRichMessage returned no message".into()))
            .map(Some)
    }

    async fn try_edit_rich_text(
        &self,
        chat_id: &str,
        message_id: &str,
        text: &str,
        message_thread_id: Option<i64>,
    ) -> Result<Option<()>, GatewayError> {
        let body = self.rich_edit_body(chat_id, message_id, text, message_thread_id);
        match self
            .send_json_with_thread_fallback::<serde_json::Value>("editMessageText", body)
            .await
        {
            Ok(_) => Ok(Some(())),
            Err(err) if Self::rich_not_modified_error(&err) => Ok(Some(())),
            Err(err) if Self::rich_fallback_error(&err) => {
                if Self::rich_capability_error(&err) {
                    self.latch_rich_send_disabled();
                }
                Ok(None)
            }
            Err(err) => Err(err),
        }
    }

    /// Edit an existing message's text.
    pub async fn edit_text(
        &self,
        chat_id: &str,
        message_id: &str,
        text: &str,
        parse_mode: Option<&str>,
    ) -> Result<(), GatewayError> {
        self.edit_text_formatted(
            chat_id,
            message_id,
            text,
            OutboundFormat::from_raw_parse_mode(parse_mode),
        )
        .await
    }

    async fn edit_text_formatted(
        &self,
        chat_id: &str,
        message_id: &str,
        text: &str,
        format: OutboundFormat<'_>,
    ) -> Result<(), GatewayError> {
        if text.trim().is_empty() {
            return Ok(());
        }
        let (chat_id, message_thread_id) = Self::split_gateway_chat_thread(chat_id);
        if self.rich_eligible_text(text) {
            if let Some(()) = self
                .try_edit_rich_text(chat_id, message_id, text, message_thread_id)
                .await?
            {
                return Ok(());
            }
        }

        let rendered_text = self.outgoing_text_for_format(text, format);
        let is_empty_rendered = if format.is_html() {
            strip_telegram_html_tags(&rendered_text).trim().is_empty()
        } else {
            rendered_text.trim().is_empty()
        };
        if is_empty_rendered {
            return Ok(());
        }
        let rendered_units = crate::stream::utf16_len(&rendered_text);
        if rendered_units > MAX_MESSAGE_LENGTH {
            return Err(GatewayError::SendFailed(format!(
                "Telegram editMessageText payload exceeds {} UTF-16 code units (got {})",
                MAX_MESSAGE_LENGTH, rendered_units
            )));
        }

        let mut body = serde_json::json!({
            "chat_id": chat_id,
            "message_id": message_id.parse::<i64>().unwrap_or(0),
            "text": rendered_text,
        });

        if let Some(thread_id) = message_thread_id {
            body["message_thread_id"] = serde_json::Value::Number(thread_id.into());
        }

        let parse_mode = format.parse_mode_str();
        if let Some(pm) = parse_mode {
            body["parse_mode"] = serde_json::Value::String(pm.to_string());
        }

        let plain_fallback = parse_mode.map(|_| {
            if format.is_html() {
                strip_telegram_html_tags(&rendered_text)
            } else {
                truncate_rendered_utf16(text, MAX_MESSAGE_LENGTH, false)
            }
        });

        match self
            .send_json_with_thread_and_parse_fallback::<serde_json::Value>(
                "editMessageText",
                body,
                plain_fallback.as_deref(),
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(err) if Self::rich_not_modified_error(&err) => Ok(()),
            Err(err) => Err(err),
        }
    }

    /// Edit an existing streaming preview anchor, capping the rendered text to
    /// one Telegram message (UTF-16, HTML-tag, and MarkdownV2 escape-safe)
    /// without ever silently clipping final responses routed through [`Self::edit_text`].
    async fn edit_text_preview_formatted(
        &self,
        chat_id: &str,
        message_id: &str,
        text: &str,
        format: OutboundFormat<'_>,
    ) -> Result<(), GatewayError> {
        if text.trim().is_empty() {
            return Ok(());
        }
        let (chat_id, message_thread_id) = Self::split_gateway_chat_thread(chat_id);
        if self.rich_eligible_text(text) {
            if let Some(()) = self
                .try_edit_rich_text(chat_id, message_id, text, message_thread_id)
                .await?
            {
                return Ok(());
            }
        }

        let rendered_text = self.outgoing_text_for_format(text, format);
        let rendered_text = if format.is_html() {
            truncate_telegram_html_utf16(&rendered_text, MAX_MESSAGE_LENGTH)
        } else {
            truncate_rendered_utf16(&rendered_text, MAX_MESSAGE_LENGTH, format.is_markdown_v2())
        };
        let is_empty_rendered = if format.is_html() {
            strip_telegram_html_tags(&rendered_text).trim().is_empty()
        } else {
            rendered_text.trim().is_empty()
        };
        if is_empty_rendered {
            return Ok(());
        }

        let mut body = serde_json::json!({
            "chat_id": chat_id,
            "message_id": message_id.parse::<i64>().unwrap_or(0),
            "text": rendered_text,
        });

        if let Some(thread_id) = message_thread_id {
            body["message_thread_id"] = serde_json::Value::Number(thread_id.into());
        }

        let parse_mode = format.parse_mode_str();
        if let Some(pm) = parse_mode {
            body["parse_mode"] = serde_json::Value::String(pm.to_string());
        }

        let plain_fallback = parse_mode.map(|_| {
            if format.is_html() {
                strip_telegram_html_tags(&rendered_text)
            } else {
                truncate_rendered_utf16(text, MAX_MESSAGE_LENGTH, false)
            }
        });

        match self
            .send_json_with_thread_and_parse_fallback::<serde_json::Value>(
                "editMessageText",
                body,
                plain_fallback.as_deref(),
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(err) if Self::rich_not_modified_error(&err) => Ok(()),
            Err(err) => Err(err),
        }
    }

    /// Edit an existing message's text with an optional inline keyboard.
    ///
    /// Passing `keyboard: None` omits `reply_markup`, clearing any previous inline keyboard.
    /// Treats Telegram's `"message is not modified"` response as a no-op success.
    pub async fn edit_text_with_keyboard(
        &self,
        chat_id: &str,
        message_id: &str,
        text: &str,
        keyboard: Option<InlineKeyboardMarkup>,
        parse_mode: Option<&str>,
    ) -> Result<(), GatewayError> {
        let (chat_id, message_thread_id) = Self::split_gateway_chat_thread(chat_id);
        let rendered_text = self.outgoing_text_for_parse_mode(text, parse_mode);
        let rendered_text = truncate_rendered_utf16(
            &rendered_text,
            MAX_MESSAGE_LENGTH,
            is_markdown_v2_parse_mode(parse_mode),
        );

        let mut body = serde_json::json!({
            "chat_id": chat_id,
            "message_id": message_id.parse::<i64>().unwrap_or(0),
            "text": rendered_text,
        });

        if let Some(thread_id) = message_thread_id {
            body["message_thread_id"] = serde_json::Value::Number(thread_id.into());
        }

        if let Some(pm) = parse_mode {
            body["parse_mode"] = serde_json::Value::String(pm.to_string());
        }

        if let Some(kb) = keyboard {
            body["reply_markup"] = serde_json::to_value(kb).unwrap_or(serde_json::Value::Null);
        }

        match self
            .send_json_with_thread_fallback::<serde_json::Value>("editMessageText", body)
            .await
        {
            Ok(_) => Ok(()),
            Err(err) if Self::rich_not_modified_error(&err) => Ok(()),
            Err(err) => Err(err),
        }
    }

    /// Send a Telegram chat action (e.g. `"typing"`) to a chat or forum/DM topic.
    pub async fn send_chat_action(
        &self,
        chat_id: &str,
        action: &str,
        message_thread_id: Option<i64>,
    ) -> Result<(), GatewayError> {
        let (base_chat_id, inferred_thread_id) = Self::split_gateway_chat_thread(chat_id);
        let message_thread_id = message_thread_id.or(inferred_thread_id);
        let mut body = serde_json::json!({
            "chat_id": base_chat_id,
            "action": action,
        });
        if let Some(thread_id) = message_thread_id {
            body["message_thread_id"] = serde_json::Value::Number(thread_id.into());
        }
        let _resp: TelegramResponse<bool> = self
            .send_json_with_thread_fallback("sendChatAction", body)
            .await?;
        Ok(())
    }

    /// Answer a callback query (acknowledges the button press to the user).
    pub async fn answer_callback_query(
        &self,
        callback_query_id: &str,
        text: Option<&str>,
        show_alert: bool,
    ) -> Result<(), GatewayError> {
        let mut body = serde_json::json!({
            "callback_query_id": callback_query_id,
            "show_alert": show_alert,
        });

        if let Some(t) = text {
            body["text"] = serde_json::Value::String(t.to_string());
        }

        let url = format!("{}/answerCallbackQuery", self.api_base);
        let _resp: TelegramResponse<bool> = self.post_json(&url, &body).await?;
        Ok(())
    }

    async fn send_json_with_thread_and_parse_fallback<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        body: serde_json::Value,
        plain_fallback_text: Option<&str>,
    ) -> Result<TelegramResponse<T>, GatewayError> {
        let has_parse_mode = body.get("parse_mode").is_some();
        match self
            .send_json_with_thread_fallback(method, body.clone())
            .await
        {
            Ok(resp) => Ok(resp),
            Err(err) if has_parse_mode && is_telegram_parse_entity_error(&err) => {
                let mut fallback_body = body;
                if let Some(obj) = fallback_body.as_object_mut() {
                    obj.remove("parse_mode");
                    if let Some(plain) = plain_fallback_text {
                        let capped_plain = truncate_rendered_utf16(plain, MAX_MESSAGE_LENGTH, false);
                        if !capped_plain.trim().is_empty() {
                            obj.insert("text".to_string(), serde_json::Value::String(capped_plain));
                        }
                    }
                }
                warn!(
                    method = method,
                    error = %err,
                    "Telegram rejected formatted entities; retrying as plain text"
                );
                self.send_json_with_thread_fallback(method, fallback_body)
                    .await
            }
            Err(err) => Err(err),
        }
    }

    async fn send_json_with_thread_fallback<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        mut body: serde_json::Value,
    ) -> Result<TelegramResponse<T>, GatewayError> {
        let url = format!("{}/{}", self.api_base, method);
        match self.post_json(&url, &body).await {
            Ok(resp) if resp.ok => Ok(resp),
            Ok(resp) => {
                let stale_topic_target = Self::thread_fallback_target_from_body(&body);
                let description = resp
                    .description
                    .as_deref()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("{method} failed"));
                if Self::thread_or_reply_missing(&description)
                    && Self::strip_thread_fields_for_fallback(&mut body)
                {
                    self.prune_stale_dm_topic_binding_target(stale_topic_target);
                    let retry = self.post_json(&url, &body).await?;
                    if retry.ok {
                        return Ok(retry);
                    }
                    return Err(Self::telegram_response_error(
                        &format!("{method} fallback"),
                        &retry,
                    ));
                }
                Err(Self::telegram_response_error(method, &resp))
            }
            Err(err) if Self::gateway_error_thread_or_reply_missing(&err) => {
                let stale_topic_target = Self::thread_fallback_target_from_body(&body);
                if Self::strip_thread_fields_for_fallback(&mut body) {
                    self.prune_stale_dm_topic_binding_target(stale_topic_target);
                    self.post_json(&url, &body).await
                } else {
                    Err(err)
                }
            }
            Err(err) => Err(err),
        }
    }

    fn strip_thread_fields_for_fallback(body: &mut serde_json::Value) -> bool {
        let Some(obj) = body.as_object_mut() else {
            return false;
        };
        let removed_thread = obj.remove("message_thread_id").is_some();
        let removed_reply = obj.remove("reply_to_message_id").is_some();
        let removed_reply_parameters = obj.remove("reply_parameters").is_some();
        removed_thread || removed_reply || removed_reply_parameters
    }

    fn thread_fallback_target_from_body(body: &serde_json::Value) -> Option<(String, String)> {
        let obj = body.as_object()?;
        let chat_id = Self::telegram_id_value_to_string(obj.get("chat_id")?)?;
        let thread_id = Self::telegram_id_value_to_string(obj.get("message_thread_id")?)?;
        Some((chat_id, thread_id))
    }

    fn telegram_id_value_to_string(value: &serde_json::Value) -> Option<String> {
        value
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| value.as_i64().map(|id| id.to_string()))
    }

    fn prune_stale_dm_topic_binding_target(&self, target: Option<(String, String)>) {
        let Some((chat_id, thread_id)) = target else {
            return;
        };
        if self.prune_stale_dm_topic_binding(&chat_id, &thread_id) {
            info!(
                chat_id = %chat_id,
                thread_id = %thread_id,
                "Pruned stale Telegram DM topic binding after Bot API reported the thread missing"
            );
        }
    }

    fn gateway_error_thread_or_reply_missing(err: &GatewayError) -> bool {
        match err {
            GatewayError::SendFailed(message)
            | GatewayError::Platform(message)
            | GatewayError::ConnectionFailed(message) => Self::thread_or_reply_missing(message),
            _ => false,
        }
    }

    fn thread_or_reply_missing(message: &str) -> bool {
        let lower = message.to_ascii_lowercase();
        lower.contains("message thread not found")
            || lower.contains("thread not found")
            || lower.contains("message to be replied not found")
            || lower.contains("reply message not found")
    }

    // -----------------------------------------------------------------------
    // File operations
    // -----------------------------------------------------------------------
}
