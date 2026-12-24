#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelPickerCallbackAction {
    Select { picker_id: u64, index: usize },
    Page { picker_id: u64, page: usize },
    Noop { picker_id: u64 },
    Refresh { picker_id: u64 },
}

fn parse_model_picker_callback(data: &str) -> Option<ModelPickerCallbackAction> {
    let mut parts = data.split(':');
    if parts.next()? != "mp" {
        return None;
    }
    let op = parts.next()?;
    let picker_id = parts.next()?.parse::<u64>().ok()?;
    let action = match op {
        "s" => {
            let index = parts.next()?.parse::<usize>().ok()?;
            ModelPickerCallbackAction::Select { picker_id, index }
        }
        "p" => {
            let page = parts.next()?.parse::<usize>().ok()?;
            ModelPickerCallbackAction::Page { picker_id, page }
        }
        "n" => ModelPickerCallbackAction::Noop { picker_id },
        "r" => ModelPickerCallbackAction::Refresh { picker_id },
        _ => return None,
    };
    if parts.next().is_some() {
        return None;
    }
    Some(action)
}

fn render_model_picker_page(
    picker_id: u64,
    models: &[ModelPickerOption],
    current_model: Option<&str>,
    page: usize,
) -> (String, InlineKeyboardMarkup) {
    let total = models.len();
    let total_pages = total.div_ceil(MODEL_PICKER_PAGE_SIZE).max(1);
    let page = page.min(total_pages - 1);
    let start = page * MODEL_PICKER_PAGE_SIZE;
    let end = (start + MODEL_PICKER_PAGE_SIZE).min(total);
    let distinct_providers = models
        .iter()
        .map(|opt| opt.provider.to_ascii_lowercase())
        .collect::<HashSet<_>>()
        .len();
    let current_label = current_model
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("(默认)");
    let text = if total_pages == 1 {
        format!("请选择模型：\n当前模型：{current_label}")
    } else {
        format!(
            "请选择模型（第 {}/{total_pages} 页，共 {total} 个模型）：\n当前模型：{current_label}",
            page + 1
        )
    };

    let mut rows = Vec::with_capacity((end - start) + usize::from(total_pages > 1));
    for (offset, opt) in models[start..end].iter().enumerate() {
        let global_idx = start + offset;
        let base_label = if distinct_providers > 1 {
            opt.spec.as_str()
        } else {
            opt.model.as_str()
        };
        let label = if opt.is_current {
            format!("✓ {base_label}")
        } else {
            base_label.to_string()
        };
        let cb = format!("mp:s:{picker_id}:{global_idx}");
        debug_assert!(cb.len() <= TELEGRAM_CALLBACK_DATA_MAX_BYTES);
        rows.push(vec![InlineKeyboardButton {
            text: truncate_chars(&label, 60),
            callback_data: Some(cb),
            url: None,
        }]);
    }

    if total_pages > 1 {
        rows.push(build_model_picker_nav_row(picker_id, page, total_pages));
    }
    rows.push(vec![InlineKeyboardButton {
        text: "🔄 刷新列表".to_string(),
        callback_data: Some(format!("mp:r:{picker_id}")),
        url: None,
    }]);

    (text, InlineKeyboardMarkup { inline_keyboard: rows })
}

fn build_model_picker_nav_row(
    picker_id: u64,
    page: usize,
    total_pages: usize,
) -> Vec<InlineKeyboardButton> {
    let mut nav = Vec::with_capacity(3);
    if page > 0 {
        let cb = format!("mp:p:{picker_id}:{}", page - 1);
        debug_assert!(cb.len() <= TELEGRAM_CALLBACK_DATA_MAX_BYTES);
        nav.push(InlineKeyboardButton {
            text: "◀ 上一页".to_string(),
            callback_data: Some(cb),
            url: None,
        });
    }
    let noop_cb = format!("mp:n:{picker_id}");
    debug_assert!(noop_cb.len() <= TELEGRAM_CALLBACK_DATA_MAX_BYTES);
    nav.push(InlineKeyboardButton {
        text: format!("{}/{total_pages}", page + 1),
        callback_data: Some(noop_cb),
        url: None,
    });
    if page + 1 < total_pages {
        let cb = format!("mp:p:{picker_id}:{}", page + 1);
        debug_assert!(cb.len() <= TELEGRAM_CALLBACK_DATA_MAX_BYTES);
        nav.push(InlineKeyboardButton {
            text: "下一页 ▶".to_string(),
            callback_data: Some(cb),
            url: None,
        });
    }
    nav
}

impl TelegramAdapter {
    fn evict_model_picker_sessions(state: &mut HashMap<u64, ModelPickerSession>, now: Instant) {
        state.retain(|_, entry| now.saturating_duration_since(entry.created_at) < MODEL_PICKER_TTL);
        while state.len() >= MAX_MODEL_PICKER_SESSIONS {
            let Some((&oldest_id, _)) = state
                .iter()
                .min_by_key(|(id, entry)| (entry.created_at, **id))
            else {
                break;
            };
            state.remove(&oldest_id);
        }
    }

    fn lookup_model_picker_session(
        &self,
        picker_id: u64,
        tap_chat: i64,
        tap_message_id: Option<i64>,
    ) -> Result<Option<ModelPickerSession>, GatewayError> {
        let now = Instant::now();
        let state = self
            .model_picker_state
            .lock()
            .map_err(|_| GatewayError::Platform("telegram model picker state poisoned".into()))?;
        let Some(entry) = state.get(&picker_id) else {
            return Ok(None);
        };
        if entry.card_chat != tap_chat
            || now.saturating_duration_since(entry.created_at) >= MODEL_PICKER_TTL
        {
            return Ok(None);
        }
        if entry.card_message_id.is_none() || entry.card_message_id != tap_message_id {
            return Ok(None);
        }
        Ok(Some(entry.clone()))
    }

    fn remove_model_picker_session(&self, picker_id: u64) -> Result<(), GatewayError> {
        let mut state = self
            .model_picker_state
            .lock()
            .map_err(|_| GatewayError::Platform("telegram model picker state poisoned".into()))?;
        state.remove(&picker_id);
        Ok(())
    }

    pub async fn send_model_picker_card(
        &self,
        chat_id: &str,
        session_key: &str,
        current_model: Option<&str>,
        models: &[ModelPickerOption],
        thread_id: Option<&str>,
        reply_to_message_id: Option<&str>,
    ) -> Result<bool, GatewayError> {
        if models.is_empty() {
            return Ok(false);
        }
        let (base_chat_id, inferred_thread_id) = Self::split_gateway_chat_thread(chat_id);
        let Ok(card_chat) = base_chat_id.trim().parse::<i64>() else {
            return Ok(false);
        };
        let parsed_thread = thread_id
            .map(str::trim)
            .and_then(|raw| raw.parse::<i64>().ok())
            .filter(|id| *id > 0)
            .or(inferred_thread_id);
        let parsed_reply = reply_to_message_id
            .map(str::trim)
            .and_then(|raw| raw.parse::<i64>().ok())
            .filter(|id| *id > 0);
        let initial_page = models
            .iter()
            .position(|opt| opt.is_current)
            .map_or(0, |idx| idx / MODEL_PICKER_PAGE_SIZE);
        let picker_id = self.model_picker_counter.fetch_add(1, Ordering::SeqCst);
        let now = Instant::now();
        {
            let mut state = self.model_picker_state.lock().map_err(|_| {
                GatewayError::Platform("telegram model picker state poisoned".into())
            })?;
            Self::evict_model_picker_sessions(&mut state, now);
            state.insert(
                picker_id,
                ModelPickerSession {
                    session_key: session_key.to_string(),
                    chat_id: chat_id.to_string(),
                    card_chat,
                    card_message_id: None,
                    thread_id: parsed_thread,
                    models: models.to_vec(),
                    current_model: current_model.map(str::to_string),
                    created_at: now,
                },
            );
        }

        let (text, keyboard) =
            render_model_picker_page(picker_id, models, current_model, initial_page);
        let sent_ids = match self
            .send_text_with_keyboard(chat_id, &text, keyboard, None, parsed_reply, parsed_thread)
            .await
        {
            Ok(ids) => ids,
            Err(err) => {
                let _ = self.remove_model_picker_session(picker_id);
                return Err(err);
            }
        };
        let card_message_id = sent_ids.last().copied();
        if let Some(msg_id) = card_message_id {
            if let Ok(mut state) = self.model_picker_state.lock() {
                if let Some(entry) = state.get_mut(&picker_id) {
                    entry.card_message_id = Some(msg_id);
                }
            }
        }
        info!(
            picker_id,
            option_count = models.len(),
            initial_page,
            has_card_message_id = card_message_id.is_some(),
            "Telegram model picker card sent"
        );
        Ok(true)
    }

    pub async fn handle_model_picker_callback(
        &self,
        gateway: &crate::Gateway,
        query: &CallbackQuery,
    ) -> Result<bool, GatewayError> {
        let Some(action) = query
            .data
            .as_deref()
            .and_then(parse_model_picker_callback)
        else {
            return Ok(false);
        };
        let picker_id = match action {
            ModelPickerCallbackAction::Select { picker_id, .. }
            | ModelPickerCallbackAction::Page { picker_id, .. }
            | ModelPickerCallbackAction::Noop { picker_id }
            | ModelPickerCallbackAction::Refresh { picker_id } => picker_id,
        };
        let tap_chat = query
            .message
            .as_ref()
            .map_or(query.from.id, |msg| msg.chat.id);
        let tap_message_id = query.message.as_ref().map(|msg| msg.message_id);
        let Some(session) =
            self.lookup_model_picker_session(picker_id, tap_chat, tap_message_id)?
        else {
            self.answer_callback_query(
                &query.id,
                Some("模型选择器已过期，请重新发送 /model。"),
                true,
            )
            .await?;
            return Ok(true);
        };

        match action {
            ModelPickerCallbackAction::Noop { .. } => {
                self.answer_callback_query(&query.id, None, false).await?;
                Ok(true)
            }
            ModelPickerCallbackAction::Page { picker_id, page } => {
                self.handle_model_picker_page(gateway, query, &session, picker_id, page, tap_chat)
                    .await
            }
            ModelPickerCallbackAction::Refresh { picker_id } => {
                self.handle_model_picker_refresh(gateway, query, &session, picker_id, tap_chat)
                    .await
            }
            ModelPickerCallbackAction::Select { picker_id, index } => {
                self.handle_model_picker_select(gateway, query, &session, picker_id, index, tap_chat)
                    .await
            }
        }
    }

    async fn handle_model_picker_page(
        &self,
        gateway: &crate::Gateway,
        query: &CallbackQuery,
        session: &ModelPickerSession,
        picker_id: u64,
        page: usize,
        tap_chat: i64,
    ) -> Result<bool, GatewayError> {
        let incoming = crate::gateway::IncomingMessage {
            platform: "telegram".to_string(),
            chat_id: session.chat_id.clone(),
            user_id: query.from.id.to_string(),
            text: "/model".to_string(),
            message_id: query.message.as_ref().map(|m| m.message_id.to_string()),
            thread_id: session.thread_id.map(|id| id.to_string()),
            is_dm: tap_chat > 0,
        };
        if let Err(reason) = gateway.authorize_model_picker_callback(&incoming).await {
            let alert = truncate_chars(&reason, 180);
            self.answer_callback_query(&query.id, Some(&alert), true)
                .await?;
            return Ok(true);
        }
        let (text, keyboard) = render_model_picker_page(
            picker_id,
            &session.models,
            session.current_model.as_deref(),
            page,
        );
        if let Some(msg) = query.message.as_ref() {
            self.edit_text_with_keyboard(
                &session.chat_id,
                &msg.message_id.to_string(),
                &text,
                Some(keyboard),
                None,
            )
            .await?;
        }
        self.answer_callback_query(&query.id, None, false).await?;
        Ok(true)
    }


    async fn handle_model_picker_refresh(
        &self,
        gateway: &crate::Gateway,
        query: &CallbackQuery,
        session: &ModelPickerSession,
        picker_id: u64,
        tap_chat: i64,
    ) -> Result<bool, GatewayError> {
        let incoming = crate::gateway::IncomingMessage {
            platform: "telegram".to_string(),
            chat_id: session.chat_id.clone(),
            user_id: query.from.id.to_string(),
            text: "/model".to_string(),
            message_id: query.message.as_ref().map(|m| m.message_id.to_string()),
            thread_id: session.thread_id.map(|id| id.to_string()),
            is_dm: tap_chat > 0,
        };
        if let Err(reason) = gateway.authorize_model_picker_callback(&incoming).await {
            let alert = truncate_chars(&reason, 180);
            self.answer_callback_query(&query.id, Some(&alert), true)
                .await?;
            return Ok(true);
        }
        let models = gateway
            .refresh_model_picker_options(&session.session_key)
            .await;
        if models.is_empty() {
            self.answer_callback_query(&query.id, Some("刷新失败，已保留原列表"), true)
                .await?;
            return Ok(true);
        }
        if let Ok(mut state) = self.model_picker_state.lock() {
            if let Some(entry) = state.get_mut(&picker_id) {
                entry.models = models.clone();
                entry.created_at = Instant::now();
            }
        }
        let (text, keyboard) =
            render_model_picker_page(picker_id, &models, session.current_model.as_deref(), 0);
        if let Some(msg) = query.message.as_ref() {
            self.edit_text_with_keyboard(
                &session.chat_id,
                &msg.message_id.to_string(),
                &text,
                Some(keyboard),
                None,
            )
            .await?;
        }
        self.answer_callback_query(
            &query.id,
            Some(&format!("已刷新，共 {} 个模型", models.len())),
            false,
        )
        .await?;
        Ok(true)
    }

    async fn handle_model_picker_select(
        &self,
        gateway: &crate::Gateway,
        query: &CallbackQuery,
        session: &ModelPickerSession,
        picker_id: u64,
        index: usize,
        tap_chat: i64,
    ) -> Result<bool, GatewayError> {
        let Some(option) = session.models.get(index) else {
            self.answer_callback_query(&query.id, Some("无效的模型选项"), true)
                .await?;
            return Ok(true);
        };
        let incoming = crate::gateway::IncomingMessage {
            platform: "telegram".to_string(),
            chat_id: session.chat_id.clone(),
            user_id: query.from.id.to_string(),
            text: format!("/model {}", option.spec),
            message_id: query.message.as_ref().map(|m| m.message_id.to_string()),
            thread_id: session.thread_id.map(|id| id.to_string()),
            is_dm: tap_chat > 0,
        };
        let request = crate::commands::ModelSwitchRequest {
            model: option.spec.clone(),
            provider: None,
            scope: crate::commands::ModelSwitchScope::Default,
            force_refresh: false,
        };
        let confirmation = match gateway.switch_model_from_picker(&incoming, request).await? {
            crate::gateway::PickerModelSwitchOutcome::Applied(confirmation) => confirmation,
            crate::gateway::PickerModelSwitchOutcome::Denied(reason)
            | crate::gateway::PickerModelSwitchOutcome::BusyRejected(reason) => {
                let alert = truncate_chars(&reason, 180);
                self.answer_callback_query(&query.id, Some(&alert), true)
                    .await?;
                return Ok(true);
            }
        };

        self.remove_model_picker_session(picker_id)?;
        info!(
            picker_id,
            option_count = session.models.len(),
            index,
            model = %option.spec,
            "Telegram model picker selection applied"
        );
        let toast = truncate_chars(&format!("已切换至 {}", option.spec), 180);
        self.answer_callback_query(&query.id, Some(&toast), false)
            .await?;
        if let Some(msg) = query.message.as_ref() {
            self.edit_text_with_keyboard(
                &session.chat_id,
                &msg.message_id.to_string(),
                &confirmation,
                None,
                None,
            )
            .await?;
        } else {
            self.send_text(&session.chat_id, &confirmation, None, None)
                .await?;
        }
        Ok(true)
    }
}
