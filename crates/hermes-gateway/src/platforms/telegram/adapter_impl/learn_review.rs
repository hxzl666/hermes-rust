// NOTICE: Telegram `/learn` inline review card & exact-revision approve/reject callback
// design adapted from Mercury (itsflownium/mercury-hermes-rust-rewrite, MIT,
// crates/gateway/src/skill_reviews.rs & crates/desktop/src/capabilities/review.rs).
// Implemented from scratch following Reformed Gateway's Telegram callback binding architecture.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LearnReviewCallbackAction {
    Approve { card_id: u64 },
    Reject { card_id: u64 },
}

fn parse_learn_review_callback(data: &str) -> Option<LearnReviewCallbackAction> {
    let mut parts = data.split(':');
    if parts.next()? != "lr" {
        return None;
    }
    let op = parts.next()?;
    let card_id = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    match op {
        "a" => Some(LearnReviewCallbackAction::Approve { card_id }),
        "r" => Some(LearnReviewCallbackAction::Reject { card_id }),
        _ => None,
    }
}

fn render_learn_review_card(
    card_id: u64,
    card: &LearnReviewCard,
) -> (String, InlineKeyboardMarkup) {
    let kind = if card.is_new_skill {
        "新建技能"
    } else {
        "更新技能"
    };
    let rev_short: String = card.revision_sha256.chars().take(12).collect();
    let max_diff_chars = 2400usize;
    let diff_preview: String = card.unified_diff.chars().take(max_diff_chars).collect();
    let truncated_note = if card.truncated || card.unified_diff.chars().count() > max_diff_chars {
        format!(
            "\n…（差异共 {} 字节，已节选预览；完整内容可在桌面端「技能提案」页查看）",
            card.total_diff_bytes
        )
    } else {
        String::new()
    };
    let text = format!(
        "📝 待审阅技能提案（尚未生效）\n\
技能：{}\n\
类型：{kind}\n\
提案：{}\n\
修订：{rev_short}\n\n\
{diff_preview}{truncated_note}\n\n\
请核对变更内容：点击「批准生效」仅激活此精确修订；点击「拒绝丢弃」不修改现有技能。",
        card.target_skill_id, card.proposal_id
    );
    let approve_cb = format!("lr:a:{card_id}");
    let reject_cb = format!("lr:r:{card_id}");
    debug_assert!(approve_cb.len() <= TELEGRAM_CALLBACK_DATA_MAX_BYTES);
    debug_assert!(reject_cb.len() <= TELEGRAM_CALLBACK_DATA_MAX_BYTES);
    let keyboard = InlineKeyboardMarkup {
        inline_keyboard: vec![vec![
            InlineKeyboardButton {
                text: "✅ 批准生效".to_string(),
                callback_data: Some(approve_cb),
                url: None,
            },
            InlineKeyboardButton {
                text: "❌ 拒绝丢弃".to_string(),
                callback_data: Some(reject_cb),
                url: None,
            },
        ]],
    };
    (text, keyboard)
}

impl TelegramAdapter {
    fn evict_learn_review_sessions(
        state: &mut HashMap<u64, LearnReviewSession>,
        now: Instant,
    ) {
        state.retain(|_, entry| now.saturating_duration_since(entry.created_at) < LEARN_REVIEW_TTL);
        while state.len() >= MAX_LEARN_REVIEW_SESSIONS {
            let Some((&oldest_id, _)) = state
                .iter()
                .min_by_key(|(id, entry)| (entry.created_at, **id))
            else {
                break;
            };
            state.remove(&oldest_id);
        }
    }

    fn lookup_learn_review_session(
        &self,
        card_id: u64,
        tap_chat: i64,
        tap_message_id: Option<i64>,
    ) -> Result<Option<LearnReviewSession>, GatewayError> {
        let now = Instant::now();
        let state = self
            .learn_review_state
            .lock()
            .map_err(|_| GatewayError::Platform("telegram learn review state poisoned".into()))?;
        let Some(entry) = state.get(&card_id) else {
            return Ok(None);
        };
        if entry.card_chat != tap_chat
            || now.saturating_duration_since(entry.created_at) >= LEARN_REVIEW_TTL
        {
            return Ok(None);
        }
        if entry.card_message_id.is_none() || entry.card_message_id != tap_message_id {
            return Ok(None);
        }
        Ok(Some(entry.clone()))
    }

    fn remove_learn_review_session(&self, card_id: u64) -> Result<(), GatewayError> {
        let mut state = self
            .learn_review_state
            .lock()
            .map_err(|_| GatewayError::Platform("telegram learn review state poisoned".into()))?;
        state.remove(&card_id);
        Ok(())
    }

    pub async fn send_learn_review_card_msg(
        &self,
        chat_id: &str,
        session_key: &str,
        card: &LearnReviewCard,
        thread_id: Option<&str>,
        reply_to_message_id: Option<&str>,
    ) -> Result<bool, GatewayError> {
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
        let card_id = self.learn_review_counter.fetch_add(1, Ordering::SeqCst);
        let now = Instant::now();
        {
            let mut state = self.learn_review_state.lock().map_err(|_| {
                GatewayError::Platform("telegram learn review state poisoned".into())
            })?;
            Self::evict_learn_review_sessions(&mut state, now);
            state.insert(
                card_id,
                LearnReviewSession {
                    session_key: session_key.to_string(),
                    chat_id: chat_id.to_string(),
                    card_chat,
                    card_message_id: None,
                    thread_id: parsed_thread,
                    proposal_id: card.proposal_id.clone(),
                    target_skill_id: card.target_skill_id.clone(),
                    revision_sha256: card.revision_sha256.clone(),
                    created_at: now,
                },
            );
        }

        let (text, keyboard) = render_learn_review_card(card_id, card);
        let sent_ids = match self
            .send_text_with_keyboard(chat_id, &text, keyboard, None, parsed_reply, parsed_thread)
            .await
        {
            Ok(ids) => ids,
            Err(err) => {
                let _ = self.remove_learn_review_session(card_id);
                return Err(err);
            }
        };
        let card_message_id = sent_ids.last().copied();
        if let Some(msg_id) = card_message_id {
            if let Ok(mut state) = self.learn_review_state.lock() {
                if let Some(entry) = state.get_mut(&card_id) {
                    entry.card_message_id = Some(msg_id);
                }
            }
        }
        info!(
            card_id,
            proposal_id = %card.proposal_id,
            target_skill_id = %card.target_skill_id,
            has_card_message_id = card_message_id.is_some(),
            "Telegram /learn review card sent"
        );
        Ok(true)
    }

    pub async fn handle_learn_review_callback(
        &self,
        gateway: &crate::Gateway,
        query: &CallbackQuery,
    ) -> Result<bool, GatewayError> {
        let Some(action) = query
            .data
            .as_deref()
            .and_then(parse_learn_review_callback)
        else {
            return Ok(false);
        };
        let (card_id, approve) = match action {
            LearnReviewCallbackAction::Approve { card_id } => (card_id, true),
            LearnReviewCallbackAction::Reject { card_id } => (card_id, false),
        };
        let tap_chat = query
            .message
            .as_ref()
            .map_or(query.from.id, |msg| msg.chat.id);
        let tap_message_id = query.message.as_ref().map(|msg| msg.message_id);
        let Some(session) =
            self.lookup_learn_review_session(card_id, tap_chat, tap_message_id)?
        else {
            self.answer_callback_query(
                &query.id,
                Some("技能审阅卡片已过期或与当前消息不匹配，请重新运行 /learn list 或 /learn show。"),
                true,
            )
            .await?;
            return Ok(true);
        };

        let incoming = crate::gateway::IncomingMessage {
            platform: "telegram".to_string(),
            chat_id: session.chat_id.clone(),
            user_id: query.from.id.to_string(),
            text: format!(
                "/learn {} {}",
                if approve { "approve" } else { "reject" },
                session.proposal_id
            ),
            message_id: query.message.as_ref().map(|m| m.message_id.to_string()),
            thread_id: session.thread_id.map(|id| id.to_string()),
            is_dm: tap_chat > 0,
        };

        let confirmation = match gateway
            .resolve_learn_proposal_from_callback(
                &incoming,
                &session.proposal_id,
                &session.revision_sha256,
                approve,
            )
            .await?
        {
            crate::gateway::LearnCallbackOutcome::Settled(confirmation) => confirmation,
            crate::gateway::LearnCallbackOutcome::Denied(reason)
            | crate::gateway::LearnCallbackOutcome::BusyRejected(reason) => {
                let alert = truncate_chars(&reason, 180);
                self.answer_callback_query(&query.id, Some(&alert), true)
                    .await?;
                return Ok(true);
            }
            crate::gateway::LearnCallbackOutcome::Failed(reason) => {
                let _ = self.remove_learn_review_session(card_id);
                let alert = truncate_chars(&reason, 180);
                self.answer_callback_query(&query.id, Some(&alert), true)
                    .await?;
                if let Some(msg) = query.message.as_ref() {
                    let _ = self
                        .edit_text_with_keyboard(
                            &session.chat_id,
                            &msg.message_id.to_string(),
                            &reason,
                            None,
                            None,
                        )
                        .await;
                }
                return Ok(true);
            }
        };

        self.remove_learn_review_session(card_id)?;
        let toast_raw = if approve {
            format!("已批准技能 {}", session.target_skill_id)
        } else {
            format!("已拒绝提案 {}", session.proposal_id)
        };
        let toast = truncate_chars(&toast_raw, 180);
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
