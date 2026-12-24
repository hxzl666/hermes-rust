enum DynamicSkillDispatch {
    ForwardToAgent { kind: &'static str, message: String },
    DirectReply { kind: &'static str, reply: String },
}

impl Gateway {
    async fn rewind_gateway_messages(
        &self,
        key: &str,
        generation: &SessionGeneration,
        user_turns_back: usize,
        no_handler_update: impl FnOnce(&mut Vec<Message>) -> usize,
    ) -> Result<Option<usize>, GatewayError> {
        let handler = self.session_rewind_handler.read().await.clone();
        let Some(handler) = handler else {
            return Ok(self
                .session_manager
                .update_turn_messages(key, generation, no_handler_update)
                .await);
        };
        let home = self
            .runtime_state
            .read()
            .await
            .get(key)
            .and_then(|state| state.home.clone());
        self.session_manager
            .rewind_turn_messages(
                key,
                generation,
                user_turns_back,
                move |logical_session_id,
                      expected_active_user_turns,
                      expected_target_content,
                      count| {
                    handler(crate::gateway::SessionRewindRequest {
                        home: home.clone(),
                        logical_session_id,
                        expected_active_user_turns,
                        expected_target_content,
                        user_turns_back: count,
                    })
                },
            )
            .await
            .map_err(GatewayError::Platform)
    }

    fn normalize_tool_progress_mode(raw: &str) -> Option<String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "false" | "0" => Some("off".to_string()),
            "new" => Some("new".to_string()),
            "all" | "true" | "1" => Some("all".to_string()),
            "verbose" => Some("verbose".to_string()),
            _ => None,
        }
    }

    fn default_tool_progress_for_platform(&self, platform: &str) -> String {
        let platform_key = platform.trim().to_ascii_lowercase().replace('-', "_");
        self.config
            .display
            .platform_tool_progress(&platform_key)
            .and_then(Self::normalize_tool_progress_mode)
            .unwrap_or_else(|| match platform_key.as_str() {
                // Inbox-style gateway platforms stay quiet unless explicitly raised.
                "telegram" | "slack" => "off".to_string(),
                _ => "all".to_string(),
            })
    }

    fn next_tool_progress_mode(current: &str) -> &'static str {
        match current {
            "off" => "new",
            "new" => "all",
            "all" => "verbose",
            _ => "off",
        }
    }

    async fn mirror_session_title_to_platform_thread(
        &self,
        incoming: &IncomingMessage,
        title: &str,
    ) -> Option<String> {
        if !incoming.platform.eq_ignore_ascii_case("discord") {
            return None;
        }
        let thread_id = incoming
            .thread_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())?;
        let adapter = self.get_adapter(&incoming.platform).await?;
        match adapter.rename_thread(thread_id, title).await {
            Ok(_) => None,
            Err(err) => {
                warn!(
                    platform = incoming.platform,
                    chat_id = incoming.chat_id,
                    thread_id,
                    error = %err,
                    "failed to mirror session title to platform thread"
                );
                Some(format!("⚠️ Discord 话题标题同步失败：{err}"))
            }
        }
    }

    fn format_session_list(&self, heading: &str, sessions: &[Session]) -> String {
        if sessions.is_empty() {
            return format!("📚 未找到{}。", heading);
        }

        let mut out = format!("📚 **{}：**\n\n", heading);
        for (idx, s) in sessions.iter().enumerate() {
            let key = self
                .session_manager
                .compose_session_key(&s.platform, &s.chat_id, &s.user_id);
            let title = s.title.as_deref().unwrap_or("(无标题)");
            out.push_str(&format!(
                "{}. `{}` — {} 条消息，标题 `{}`，平台 `{}`（ID `{}`）\n",
                idx + 1,
                key,
                s.messages.len(),
                title,
                s.platform,
                s.id
            ));
        }
        out.push_str("\n使用 `/sessions <序号、键或ID>` 或 `/resume <序号、ID或标题>` 切换。");
        out
    }

    fn is_persisted_session_accessible(
        summary: &PersistedSessionSummary,
        incoming: &IncomingMessage,
        session_key: &str,
        allow_all: bool,
    ) -> bool {
        if let Some(uid) = summary.user_id.as_deref().filter(|u| !u.trim().is_empty()) {
            if uid != incoming.user_id {
                return false;
            }
        }
        if allow_all {
            return summary.user_id.as_deref() == Some(incoming.user_id.as_str())
                || summary.session_key.as_deref() == Some(session_key)
                || (summary
                    .platform
                    .as_deref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(&incoming.platform))
                    && summary.chat_id.as_deref() == Some(incoming.chat_id.as_str()));
        }
        if summary.session_key.as_deref() == Some(session_key) {
            return true;
        }
        summary
            .platform
            .as_deref()
            .is_some_and(|p| p.eq_ignore_ascii_case(&incoming.platform))
            && summary.chat_id.as_deref() == Some(incoming.chat_id.as_str())
    }

    fn format_persisted_session_list(
        heading: &str,
        summaries: &[PersistedSessionSummary],
        current_logical_id: Option<&str>,
        resume_hint: &str,
        empty_reply: &str,
    ) -> String {
        if summaries.is_empty() {
            return empty_reply.to_string();
        }
        let mut out = format!("📚 **{}：**\n\n", heading);
        for (idx, s) in summaries.iter().enumerate() {
            let label = s.session_key.as_deref().unwrap_or(s.id.as_str());
            let title = s.title.as_deref().unwrap_or("(无标题)");
            let platform = s.platform.as_deref().unwrap_or("未知");
            let current_tag = if current_logical_id == Some(s.id.as_str()) {
                " [当前]"
            } else {
                ""
            };
            out.push_str(&format!(
                "{}. `{}` — {} 条消息，标题 `{}`，平台 `{}`（ID `{}`）{}\n",
                idx + 1,
                label,
                s.message_count,
                title,
                platform,
                s.id,
                current_tag
            ));
        }
        out.push_str(&format!("\n{resume_hint}"));
        out
    }

    fn strip_leading_system_messages(mut messages: Vec<Message>) -> Vec<Message> {
        let first_non_system = messages
            .iter()
            .position(|m| m.role != MessageRole::System)
            .unwrap_or(messages.len());
        if first_non_system > 0 {
            messages.drain(..first_non_system);
        }
        messages
    }

    async fn resolve_numbered_listing_id(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
        one_based_index: usize,
        allow_all: bool,
        include_unnamed: bool,
        exclude_current: bool,
    ) -> Result<Option<String>, GatewayError> {
        if one_based_index == 0 {
            return Ok(None);
        }
        let idx = one_based_index - 1;
        if let Some(cached) = self
            .last_session_listing
            .read()
            .await
            .get(session_key)
            .and_then(|ids| ids.get(idx))
            .cloned()
        {
            return Ok(Some(cached));
        }
        let Some(store) = self.session_store.read().await.clone() else {
            let sessions = self
                .session_manager
                .get_user_sessions(&incoming.user_id)
                .await;
            return Ok(sessions.get(idx).map(|s| s.id.clone()));
        };
        let current_id = self
            .session_manager
            .get_session(session_key)
            .await
            .map(|s| s.id);
        let query = SessionListQuery {
            platform: incoming.platform.clone(),
            chat_id: incoming.chat_id.clone(),
            user_id: incoming.user_id.clone(),
            session_key: session_key.to_string(),
            allow_all,
            include_unnamed,
            search_query: None,
            limit: 20,
        };
        let rows = tokio::task::spawn_blocking(move || store.list_sessions(&query))
            .await
            .map_err(|e| GatewayError::Platform(format!("session list task failed: {e}")))?
            .map_err(GatewayError::Platform)?;
        let filtered: Vec<String> = rows
            .into_iter()
            .filter(|s| !exclude_current || current_id.as_deref() != Some(s.id.as_str()))
            .map(|s| s.id)
            .collect();
        Ok(filtered.get(idx).cloned())
    }

    #[allow(clippy::too_many_arguments)]
    async fn switch_to_persisted_session(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
        generation: Option<SessionGeneration>,
        store: Arc<dyn GatewaySessionStore>,
        target_raw: &str,
        allow_all: bool,
        include_unnamed: bool,
        exclude_current_for_index: bool,
    ) -> Result<String, GatewayError> {
        let target_trimmed = target_raw.trim();
        let resolved_target = if let Ok(index) = target_trimmed.parse::<usize>() {
            match self
                .resolve_numbered_listing_id(
                    incoming,
                    session_key,
                    index,
                    allow_all,
                    include_unnamed,
                    exclude_current_for_index,
                )
                .await?
            {
                Some(id) => id,
                None => {
                    return Ok(format!(
                        "❌ 序号 `{index}` 没有对应的会话。请运行 `/resume` 或 `/sessions` 查看可用会话。"
                    ));
                }
            }
        } else {
            target_trimmed.to_string()
        };

        let query = SessionListQuery {
            platform: incoming.platform.clone(),
            chat_id: incoming.chat_id.clone(),
            user_id: incoming.user_id.clone(),
            session_key: session_key.to_string(),
            allow_all,
            include_unnamed: true,
            search_query: None,
            limit: 20,
        };
        let store_resolve = Arc::clone(&store);
        let lookup = resolved_target.clone();
        let matched =
            tokio::task::spawn_blocking(move || store_resolve.resolve_target(&query, &lookup))
                .await
                .map_err(|e| GatewayError::Platform(format!("session lookup task failed: {e}")))?
                .map_err(GatewayError::Platform)?;

        let Some(summary) = matched else {
            return Ok(format!(
                "❌ 未找到匹配 `{target_trimmed}` 的会话。请运行 `/resume` 查看会话列表。"
            ));
        };

        let display_name = summary
            .title
            .as_deref()
            .unwrap_or(summary.id.as_str())
            .to_string();

        if !Self::is_persisted_session_accessible(&summary, incoming, session_key, allow_all) {
            return Ok(format!(
                "🚫 无法恢复会话 `{display_name}`：无访问权限（属于其他聊天或用户）。"
            ));
        }

        let current_session = self.session_manager.get_session(session_key).await;
        if current_session
            .as_ref()
            .is_some_and(|cur| cur.id == summary.id)
        {
            return Ok(format!("↩️ 当前已处于会话 `{display_name}`。"));
        }

        let store_load = Arc::clone(&store);
        let target_id = summary.id.clone();
        let record = tokio::task::spawn_blocking(move || store_load.load_session(&target_id))
            .await
            .map_err(|e| GatewayError::Platform(format!("session load task failed: {e}")))?
            .map_err(GatewayError::Platform)?;
        let Some(record) = record else {
            return Ok(format!("❌ 无法从存储中加载会话 `{display_name}`。"));
        };

        let messages = Self::strip_leading_system_messages(record.messages);
        let user_msg_count = messages
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .count();
        let created_at = hermes_core::time::parse_rfc3339(&record.summary.created_at);
        let switched = self
            .session_manager
            .switch_session_for_command(
                session_key,
                generation,
                Some(record.summary.id.clone()),
                messages,
                record.summary.title.clone(),
                created_at,
                self.browser_retirer.as_ref(),
            )
            .await
            .map_err(|error| GatewayError::Platform(error.to_owned()))?;
        if !switched {
            return Ok(format!(
                "❌ 无法切换到 `{display_name}`，因为当前对话已变更。"
            ));
        }

        self.clear_conversation_runtime_overrides(session_key).await;
        let switch_record = SessionSwitchRecord {
            session_key: session_key.to_string(),
            old_session_id: current_session.map(|s| s.id),
            target_session_id: record.summary.id.clone(),
            platform: incoming.platform.clone(),
            chat_id: incoming.chat_id.clone(),
            user_id: incoming.user_id.clone(),
        };
        let store_switch = Arc::clone(&store);
        tokio::task::spawn_blocking(move || store_switch.record_switch(&switch_record))
            .await
            .map_err(|e| GatewayError::Platform(format!("session switch persist failed: {e}")))?
            .map_err(GatewayError::Platform)?;

        Ok(format!(
            "🔁 已恢复会话 `{display_name}`（`{}`），共 {user_msg_count} 条用户消息。",
            record.summary.id
        ))
    }

    async fn apply_resume_command(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
        action: ResumeAction,
        generation: Option<SessionGeneration>,
    ) -> Result<String, GatewayError> {
        let store = self.session_store.read().await.clone();
        let Some(store) = store else {
            return match action {
                ResumeAction::List { .. } => {
                    let current_id = self
                        .session_manager
                        .get_session(session_key)
                        .await
                        .map(|s| s.id);
                    let sessions: Vec<Session> = self
                        .session_manager
                        .get_user_sessions(&incoming.user_id)
                        .await
                        .into_iter()
                        .filter(|s| current_id.as_deref() != Some(s.id.as_str()))
                        .collect();
                    self.last_session_listing.write().await.insert(
                        session_key.to_string(),
                        sessions.iter().map(|s| s.id.clone()).collect(),
                    );
                    Ok(self.format_session_list("可恢复的会话", &sessions))
                }
                ResumeAction::Search { query, .. } => {
                    let sessions = self
                        .session_manager
                        .search_user_sessions(&incoming.user_id, &query, 10)
                        .await;
                    self.last_session_listing.write().await.insert(
                        session_key.to_string(),
                        sessions.iter().map(|s| s.id.clone()).collect(),
                    );
                    Ok(self.format_session_list(&format!("匹配 `{query}` 的会话"), &sessions))
                }
                ResumeAction::Switch { target, .. } => {
                    self.switch_in_memory_session(incoming, session_key, generation, &target, true)
                        .await
                }
            };
        };

        let current_id = self
            .session_manager
            .get_session(session_key)
            .await
            .map(|s| s.id);

        match action {
            ResumeAction::List {
                allow_all,
                include_unnamed,
            } => {
                let query = SessionListQuery {
                    platform: incoming.platform.clone(),
                    chat_id: incoming.chat_id.clone(),
                    user_id: incoming.user_id.clone(),
                    session_key: session_key.to_string(),
                    allow_all,
                    include_unnamed,
                    search_query: None,
                    limit: 20,
                };
                let rows = tokio::task::spawn_blocking(move || store.list_sessions(&query))
                    .await
                    .map_err(|e| GatewayError::Platform(format!("session list failed: {e}")))?
                    .map_err(GatewayError::Platform)?;
                let rows: Vec<PersistedSessionSummary> = rows
                    .into_iter()
                    .filter(|s| current_id.as_deref() != Some(s.id.as_str()))
                    .collect();
                self.last_session_listing.write().await.insert(
                    session_key.to_string(),
                    rows.iter().map(|s| s.id.clone()).collect(),
                );
                let heading = if include_unnamed {
                    "可恢复的会话"
                } else {
                    "已命名的会话"
                };
                let empty_reply = if include_unnamed {
                    "📚 当前聊天暂无已保存的历史会话。"
                } else {
                    "📚 当前聊天暂无已命名的会话。可尝试 `/resume full` 包含未命名会话。"
                };
                Ok(Self::format_persisted_session_list(
                    heading,
                    &rows,
                    current_id.as_deref(),
                    "使用 `/resume <序号、ID或标题>` 切换。",
                    empty_reply,
                ))
            }
            ResumeAction::Search {
                allow_all,
                include_unnamed: _,
                query: search_query,
            } => {
                let query = SessionListQuery {
                    platform: incoming.platform.clone(),
                    chat_id: incoming.chat_id.clone(),
                    user_id: incoming.user_id.clone(),
                    session_key: session_key.to_string(),
                    allow_all,
                    include_unnamed: true,
                    search_query: Some(search_query.clone()),
                    limit: 20,
                };
                let rows = tokio::task::spawn_blocking(move || store.list_sessions(&query))
                    .await
                    .map_err(|e| GatewayError::Platform(format!("session search failed: {e}")))?
                    .map_err(GatewayError::Platform)?;
                self.last_session_listing.write().await.insert(
                    session_key.to_string(),
                    rows.iter().map(|s| s.id.clone()).collect(),
                );
                let empty_reply = format!("📚 未找到匹配 `{search_query}` 的会话。");
                Ok(Self::format_persisted_session_list(
                    &format!("匹配 `{search_query}` 的会话"),
                    &rows,
                    current_id.as_deref(),
                    "使用 `/resume <序号、ID或标题>` 切换。",
                    &empty_reply,
                ))
            }
            ResumeAction::Switch {
                allow_all,
                include_unnamed,
                target,
            } => {
                self.switch_to_persisted_session(
                    incoming,
                    session_key,
                    generation,
                    store,
                    &target,
                    allow_all,
                    include_unnamed,
                    true,
                )
                .await
            }
        }
    }

    async fn switch_in_memory_session(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
        generation: Option<SessionGeneration>,
        target_raw: &str,
        switch_logical_id: bool,
    ) -> Result<String, GatewayError> {
        let target_trimmed = target_raw.trim();
        let sessions = self
            .session_manager
            .get_user_sessions(&incoming.user_id)
            .await;
        let resolved_id = if let Ok(index) = target_trimmed.parse::<usize>() {
            if index == 0 {
                None
            } else {
                self.last_session_listing
                    .read()
                    .await
                    .get(session_key)
                    .and_then(|ids| ids.get(index - 1))
                    .cloned()
                    .or_else(|| sessions.get(index - 1).map(|s| s.id.clone()))
            }
        } else {
            None
        };
        let lookup = resolved_id.as_deref().unwrap_or(target_trimmed);
        let matched = sessions.iter().find(|s| {
            let key = self
                .session_manager
                .compose_session_key(&s.platform, &s.chat_id, &s.user_id);
            key == lookup
                || s.id == lookup
                || s.title
                    .as_deref()
                    .is_some_and(|t| t.trim().eq_ignore_ascii_case(lookup))
        });
        let Some(target) = matched else {
            return Ok(format!(
                "❌ 未找到匹配 `{target_trimmed}` 的会话。请尝试 `/sessions` 查看列表。"
            ));
        };
        let user_msg_count = target
            .messages
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .count();
        let switched = self
            .session_manager
            .switch_session_for_command(
                session_key,
                generation,
                switch_logical_id.then(|| target.id.clone()),
                target.messages.clone(),
                target.title.clone(),
                Some(target.created_at),
                self.browser_retirer.as_ref(),
            )
            .await
            .map_err(|error| GatewayError::Platform(error.to_owned()))?;
        if switched {
            self.clear_conversation_runtime_overrides(session_key).await;
            Ok(format!(
                "🔁 已切换到会话 `{target_trimmed}`（`{}`）。\n已将 {} 条消息（其中 {} 条用户消息）加载到当前对话上下文。",
                target.id,
                target.messages.len(),
                user_msg_count
            ))
        } else {
            Ok(format!(
                "❌ 无法切换到 `{target_trimmed}`，因为当前对话已变更。"
            ))
        }
    }

    async fn apply_verbose_command(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
    ) -> Result<String, GatewayError> {
        if !self.config.display.tool_progress_command_enabled() {
            return Ok(
                "工具进度命令未启用。请在配置中设置 `display.tool_progress_command: true` 后使用 `/verbose`。"
                    .to_string(),
            );
        }

        let platform = incoming
            .platform
            .trim()
            .to_ascii_lowercase()
            .replace('-', "_");
        let default_mode = self.default_tool_progress_for_platform(&platform);
        let next = {
            let mut modes = self.tool_progress_modes.write().await;
            let current = modes
                .get(&platform)
                .cloned()
                .unwrap_or_else(|| default_mode.clone());
            let next = Self::next_tool_progress_mode(&current).to_string();
            modes.insert(platform.clone(), next.clone());
            next
        };

        let mut states = self.runtime_state.write().await;
        let state = states.entry(session_key.to_string()).or_default();
        state.tool_progress = Some(next.clone());
        state.verbose = next == "verbose";
        drop(states);

        Ok(format!(
            "📝 {platform} 工具进度显示：{}",
            next.to_ascii_uppercase()
        ))
    }

    /// `/yolo` bypasses approval for everyone in its session, so only an admin may turn it on,
    /// and only in a chat nobody else shares or can inherit. Turning it off is never gated:
    /// refusing would strand a bypass already on in a chat that is now refused.
    async fn apply_yolo_command(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
        generation: Option<SessionGeneration>,
    ) -> &'static str {
        use hermes_core::authority::{
            ActionKind, ApprovalPolicy, AuthorityDecision, DecisionOutcome, DecisionReason,
            ExecutionAttendance, ExecutionAuthority, ExecutionOrigin, NetworkPolicy,
            PolicyRevision, PolicyRule, PrincipalId, PrincipalKind, ProfileId, RequestId,
            TargetDescriptor,
        };

        // Decided once, so the checks guard the state actually written even if another /yolo
        // turns the bypass off in between.
        let enable = !hermes_tools::approval::is_session_yolo_enabled(session_key);
        let attendance = Self::gateway_turn_attendance(incoming);
        let is_private = Self::yolo_session_is_private(incoming);
        let authority = ExecutionAuthority::new(
            ExecutionOrigin::Gateway,
            PrincipalId::opaque(
                PrincipalKind::Gateway,
                &format!("{}:{}", incoming.platform, incoming.user_id),
            ),
            ProfileId::default_profile(),
            attendance,
            if enable {
                ApprovalPolicy::Strict
            } else {
                ApprovalPolicy::Yolo
            },
            NetworkPolicy::Restricted,
        );
        let request_id = RequestId::opaque(hermes_core::authority::RequestScope::Yolo, session_key);

        if enable && attendance == ExecutionAttendance::Unattended {
            let decision = AuthorityDecision::from_authority(
                &authority,
                request_id.clone(),
                ActionKind::YoloToggle,
                TargetDescriptor::YoloEnable,
                DecisionOutcome::Denied,
                PolicyRule::YoloUnattendedRefused,
                PolicyRevision::V1,
                DecisionReason::UnattendedOriginRefused,
            );
            let _ = self.record_authority_decision(&decision).await;
            return "🚫 无法在无人值守会话中开启 /yolo。";
        }
        if enable && !self.is_gateway_admin(incoming).await {
            let decision = AuthorityDecision::from_authority(
                &authority,
                request_id.clone(),
                ActionKind::YoloToggle,
                TargetDescriptor::YoloEnable,
                DecisionOutcome::Denied,
                PolicyRule::YoloAdminRequired,
                PolicyRevision::V1,
                DecisionReason::AdminPrivilegesRequired,
            );
            let _ = self.record_authority_decision(&decision).await;
            return "🚫 开启 /yolo 需要管理员权限。";
        }
        if enable && !is_private {
            let decision = AuthorityDecision::from_authority(
                &authority,
                request_id.clone(),
                ActionKind::YoloToggle,
                TargetDescriptor::YoloEnable,
                DecisionOutcome::Denied,
                PolicyRule::YoloPrivateDmRequired,
                PolicyRevision::V1,
                DecisionReason::SharedChatRefused,
            );
            let _ = self.record_authority_decision(&decision).await;
            return "🚫 无法在共享群聊中开启 /yolo：其他成员会继承自动批准权限。请在私聊中使用。";
        }
        if enable {
            let decision = AuthorityDecision::from_authority(
                &authority,
                request_id,
                ActionKind::YoloToggle,
                TargetDescriptor::YoloEnable,
                DecisionOutcome::Approved,
                PolicyRule::YoloAdminPrivateDm,
                PolicyRevision::V1,
                DecisionReason::AdminEnabledYolo,
            );
            if self.record_authority_decision(&decision).await.is_err() {
                return "🚫 权限审计日志不可用，暂时无法开启 /yolo。";
            }
        } else {
            let decision = AuthorityDecision::from_authority(
                &authority,
                request_id,
                ActionKind::YoloToggle,
                TargetDescriptor::YoloDisable,
                DecisionOutcome::Approved,
                PolicyRule::YoloDisableAlwaysAllowed,
                PolicyRevision::V1,
                DecisionReason::SessionYoloDisabled,
            );
            let _ = self.record_authority_decision(&decision).await;
        }
        let applied = self
            .session_manager
            .with_current_generation(session_key, generation, || {
                if enable {
                    hermes_tools::approval::enable_session_yolo(session_key);
                } else {
                    hermes_tools::approval::disable_session_yolo(session_key);
                }
            })
            .await;
        match applied.map(|()| enable) {
            Some(true) => {
                self.persist_route_overrides_for_session(session_key).await;
                "🤠 YOLO 自动批准模式：已开启"
            }
            Some(false) => {
                self.persist_route_overrides_for_session(session_key).await;
                "🤠 YOLO 自动批准模式：已关闭"
            }
            None => "当前对话已变更，请重新发送 /yolo 以切换审批模式。",
        }
    }

    /// The gateway command loads configured `admin_users` per platform and leaves the global
    /// admin set empty, so a check of the global set alone would admit no one.
    async fn is_gateway_admin(&self, incoming: &IncomingMessage) -> bool {
        let dm_admin = self
            .dm_manager
            .read()
            .await
            .is_admin_for_platform(&incoming.platform, &incoming.user_id);
        dm_admin
            || self
                .platform_access_policy(&incoming.platform)
                .await
                .is_some_and(|policy| {
                    PlatformAccessPolicy::user_matches_any(&incoming.user_id, &policy.admin_users)
                })
    }

    async fn is_scope_slash_admin(&self, incoming: &IncomingMessage) -> bool {
        self.platform_access_policy(&incoming.platform)
            .await
            .is_some_and(|policy| policy.is_scope_slash_admin(&incoming.user_id, incoming.is_dm))
    }

    /// Independently classifies whether the incoming gateway message originates from an
    /// interactive human session or an unattended/automated transport.
    fn gateway_turn_attendance(
        incoming: &IncomingMessage,
    ) -> hermes_core::authority::ExecutionAttendance {
        use hermes_core::authority::ExecutionAttendance;
        if incoming.user_id.trim().is_empty() {
            return ExecutionAttendance::Unattended;
        }
        match incoming.platform.trim().to_ascii_lowercase().as_str() {
            "webhook" | "cron" | "ntfy" | "api_server" => ExecutionAttendance::Unattended,
            _ => ExecutionAttendance::Interactive,
        }
    }

    /// Whether this chat's session belongs to its sender alone. Unknown means shared.
    fn yolo_session_is_private(incoming: &IncomingMessage) -> bool {
        let chat_id = incoming.chat_id.trim();
        incoming.is_dm
            && !chat_id.is_empty()
            && match incoming.platform.trim().to_ascii_lowercase().as_str() {
                // Only platforms whose DM flag denotes a verified one-to-one chat pass.
                // Shared/unauthenticated transports (`ntfy`, `webhook`, `api_server`),
                // `matrix` (unknown m.direct room size) and any unknown platform fail closed.
                "telegram" | "discord" | "whatsapp" | "signal" | "bluebubbles" | "feishu"
                | "dingtalk" | "wecom" | "weixin" | "qqbot" | "mattermost" | "sms" | "email"
                | "homeassistant" => true,
                // Slack group DMs (mpim) arrive as DMs too; only `D` channels are one-to-one.
                "slack" => chat_id.starts_with('D'),
                #[cfg(test)]
                "test" => true,
                _ => false,
            }
    }

    async fn execute_slash_command(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
        command_text: &str,
        result: GatewayCommandResult,
        browser: Option<&BrowserLease>,
        generation: Option<SessionGeneration>,
    ) -> Result<SlashCommandOutcome, GatewayError> {
        if let Some(reply) = self.resolve_quick_command(command_text).await? {
            self.send_message(&incoming.platform, &incoming.chat_id, &reply, None)
                .await?;
            return Ok(SlashCommandOutcome::Handled);
        }

        if matches!(result, GatewayCommandResult::Unknown(_)) {
            match self.resolve_dynamic_skill_or_bundle_command(command_text, &incoming.platform) {
                Ok(Some(DynamicSkillDispatch::ForwardToAgent { kind, message })) => {
                    self.emit_slash_command_hook(
                        incoming,
                        session_key,
                        command_text,
                        Some(kind),
                    )
                    .await;
                    return Ok(SlashCommandOutcome::ForwardToAgent { message });
                }
                Ok(Some(DynamicSkillDispatch::DirectReply { kind, reply })) => {
                    self.emit_slash_command_hook(
                        incoming,
                        session_key,
                        command_text,
                        Some(kind),
                    )
                    .await;
                    self.send_message(&incoming.platform, &incoming.chat_id, &reply, None)
                        .await?;
                    return Ok(SlashCommandOutcome::Handled);
                }
                Ok(None) => {}
                Err(err) => {
                    self.send_message(
                        &incoming.platform,
                        &incoming.chat_id,
                        &format!("技能命令被阻止：{err}"),
                        None,
                    )
                    .await?;
                    return Ok(SlashCommandOutcome::Handled);
                }
            }
        }
        if !matches!(result, GatewayCommandResult::Unknown(_)) {
            self.emit_slash_command_hook(incoming, session_key, command_text, None)
                .await;
        }
        if let GatewayCommandResult::ForwardPrompt { prompt } = result {
            return Ok(SlashCommandOutcome::ForwardToAgent { message: prompt });
        }
        // Official parity (`gateway/run_inbound.py::_hm_cmd_queue`):
        // When the session is idle, `/queue <prompt>` runs immediately as a normal user turn.
        if let GatewayCommandResult::QueuePrompt { ref prompt } = result {
            let is_active = self.busy_sessions.read().await.is_active(session_key);
            if !is_active {
                return Ok(SlashCommandOutcome::ForwardToAgent {
                    message: prompt.clone(),
                });
            }
        }
        if let GatewayCommandResult::ResolveCommandApproval {
            choice,
            resolve_all,
            reason,
        } = result
        {
            return self
                .resolve_command_approval(
                    incoming,
                    session_key,
                    generation,
                    choice,
                    resolve_all,
                    reason,
                )
                .await;
        }
        let _ = self
            .apply_command_result(incoming, session_key, result, browser, generation)
            .await?;
        Ok(SlashCommandOutcome::Handled)
    }

    fn approval_rejection_reply(
        resolution: Option<hermes_tools::gateway_approval::Resolution>,
    ) -> Option<&'static str> {
        use hermes_tools::gateway_approval::Resolution;
        match resolution {
            None => Some("当前对话已变更，请先核对待确认命令再回复。"),
            Some(Resolution::NothingPending) => Some("当前聊天没有等待批准的命令。"),
            Some(Resolution::NotRequester) => Some("只有发起该命令的用户可以批准或拒绝。"),
            Some(Resolution::Resolved) => None,
        }
    }

    /// `/approve` and `/deny`: delegates directly to the unified
    /// [`Gateway::execute_approval_resolution`] semantics (matching the live pre-hook).
    async fn resolve_command_approval(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
        generation: Option<SessionGeneration>,
        choice: hermes_tools::approval::ApprovalChoice,
        resolve_all: bool,
        reason: Option<String>,
    ) -> Result<SlashCommandOutcome, GatewayError> {
        self.execute_approval_resolution(
            incoming,
            session_key,
            generation,
            choice,
            resolve_all,
            reason,
        )
        .await
    }

    fn skill_resolver_config_for_platform(platform: &str) -> SkillCommandResolverConfig {
        let mut config = SkillCommandResolverConfig::default();
        let trimmed = platform.trim();
        if !trimmed.is_empty() {
            config.platform = Some(trimmed.to_string());
        }
        if let Ok(cfg) = hermes_config::load_config(None) {
            config.enabled = cfg.skills.enabled;
            config.disabled = cfg.skills.disabled;
        }
        config
    }

    fn resolve_clamped_telegram_skill_command(
        cmd: &str,
        args: &str,
        bundles_dir: &Path,
        config: &SkillCommandResolverConfig,
    ) -> Result<Option<String>, String> {
        let requested_tg = cmd
            .trim()
            .trim_start_matches('/')
            .split('@')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .replace('-', "_");
        if requested_tg.len() != crate::commands::TELEGRAM_MENU_CMD_NAME_MAX {
            return Ok(None);
        }

        let mut reserved = crate::commands::reserved_telegram_menu_command_names();

        // Mirror Telegram menu reservation order: bundles first, then installed skills (excluding `.hub`).
        for bundle in discover_installed_skill_bundles(bundles_dir, config.platform.as_deref()) {
            let Some(raw) = crate::commands::sanitize_telegram_command_name_unclamped(&bundle.slug)
            else {
                continue;
            };
            if raw.len() > crate::commands::TELEGRAM_MENU_CMD_NAME_MAX {
                continue;
            }
            let _ = crate::commands::clamp_telegram_menu_command_name(&raw, &mut reserved);
        }

        let snapshot = installed_skill_slash_command_snapshot(config);
        let mut skill_entries: Vec<(String, String)> = snapshot
            .available
            .into_iter()
            .filter(|entry| {
                !entry
                    .skill_md_path
                    .components()
                    .any(|comp| comp.as_os_str() == ".hub")
            })
            .map(|entry| {
                let slug = entry.command.trim_start_matches('/').trim();
                let raw_name = if slug.is_empty() {
                    entry.skill_name
                } else {
                    slug.to_string()
                };
                (raw_name, entry.command)
            })
            .collect();
        skill_entries.sort_by(|a, b| a.0.cmp(&b.0));

        for (raw_name, canonical_cmd) in skill_entries {
            let Some(sanitized) =
                crate::commands::sanitize_telegram_command_name_unclamped(&raw_name)
            else {
                continue;
            };
            let Some(clamped) =
                crate::commands::clamp_telegram_menu_command_name(&sanitized, &mut reserved)
            else {
                continue;
            };
            if clamped == requested_tg {
                return resolve_installed_skill_slash_command(&canonical_cmd, args, config)
                    .map(|maybe| maybe.map(|invocation| invocation.message));
            }
        }

        Ok(None)
    }

    fn resolve_dynamic_skill_or_bundle_command(
        &self,
        input: &str,
        platform: &str,
    ) -> Result<Option<DynamicSkillDispatch>, String> {
        let (cmd, args) = Self::split_slash_command(input);
        let config = Self::skill_resolver_config_for_platform(platform);
        let bundles_dir = default_skill_bundles_dir();

        // Skill bundles take precedence over individual skills sharing a slug (official parity).
        if let Some(bundle_resolution) =
            resolve_installed_skill_bundle_slash_command(&cmd, &args, &bundles_dir, &config)?
        {
            return Ok(Some(match bundle_resolution {
                SkillBundleResolution::Invoked(inv) => DynamicSkillDispatch::ForwardToAgent {
                    kind: "skill_bundle",
                    message: inv.message,
                },
                SkillBundleResolution::NoUsableSkills {
                    command,
                    bundle_name,
                    missing_skills,
                    disabled_skills,
                } => {
                    let mut details = Vec::new();
                    if !missing_skills.is_empty() {
                        details.push(format!("未安装：{}", missing_skills.join("、")));
                    }
                    if !disabled_skills.is_empty() {
                        details.push(format!(
                            "已禁用或当前平台不可用：{}",
                            disabled_skills.join("、")
                        ));
                    }
                    let reply = if details.is_empty() {
                        format!("技能包 {command}（{bundle_name}）当前没有可用的已安装技能。")
                    } else {
                        format!(
                            "技能包 {command}（{bundle_name}）当前没有可用的已安装技能（{}）。",
                            details.join("；")
                        )
                    };
                    DynamicSkillDispatch::DirectReply {
                        kind: "skill_bundle",
                        reply,
                    }
                }
            }));
        }

        if let Some(invocation) = resolve_installed_skill_slash_command(&cmd, &args, &config)? {
            return Ok(Some(DynamicSkillDispatch::ForwardToAgent {
                kind: "skill",
                message: invocation.message,
            }));
        }

        if platform.eq_ignore_ascii_case("telegram") {
            if let Some(message) =
                Self::resolve_clamped_telegram_skill_command(&cmd, &args, &bundles_dir, &config)?
            {
                return Ok(Some(DynamicSkillDispatch::ForwardToAgent {
                    kind: "skill",
                    message,
                }));
            }
        }

        Ok(None)
    }

    async fn apply_reload_skills_command(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
    ) -> Result<(), GatewayError> {
        let config = Self::skill_resolver_config_for_platform(&incoming.platform);
        let snapshot = installed_skill_slash_command_snapshot(&config);
        {
            let mut states = self.runtime_state.write().await;
            states
                .entry(session_key.to_string())
                .or_default()
                .pending_system_notes
                .push(build_skill_reload_system_note(&snapshot));
        }
        self.refresh_command_menus().await;
        self.send_message(
            &incoming.platform,
            &incoming.chat_id,
            &render_skill_slash_command_snapshot_zh(&snapshot),
            None,
        )
        .await
    }

    fn estimate_gateway_messages_tokens(messages: &[Message]) -> u64 {
        let values = messages
            .iter()
            .filter_map(|message| serde_json::to_value(message).ok())
            .collect::<Vec<_>>();
        estimate_messages_tokens_rough(&values)
    }

    async fn effective_session_model(&self, session_key: &str) -> Option<String> {
        let state_model = self
            .runtime_state
            .read()
            .await
            .get(session_key)
            .and_then(|state| state.model.clone());
        if state_model.is_some() {
            state_model
        } else {
            self.default_model.read().await.clone()
        }
    }

    async fn build_model_switch_preflight_warning(
        &self,
        session_key: &str,
        new_model: &str,
    ) -> Option<String> {
        if !self.config.model_switch_preflight_warning {
            return None;
        }

        let messages = self.session_manager.get_messages(session_key).await;
        let estimate = Self::estimate_gateway_messages_tokens(&messages);
        let current_model = self.effective_session_model(session_key).await;
        format_model_switch_preflight_warning(current_model.as_deref(), new_model, estimate)
            .map(|warning| format!("⚠️ {warning}"))
    }

    async fn persist_gateway_default_model_to_config(&self, model: &str) -> String {
        let Some(path) = self
            .config
            .model_switch_config_path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
        else {
            *self.default_model.write().await = Some(model.to_owned());
            return "已设为当前网关进程的默认模型（未配置配置文件路径）。".to_string();
        };
        // The writer owns its place in the queue even if the requesting session
        // disconnects. Other sessions can read the last default during disk I/O.
        let permit = Arc::clone(&self.model_writer).lock_owned().await;
        let default_model = Arc::clone(&self.default_model);
        let path = PathBuf::from(path);
        let model = model.to_owned();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let note = match hermes_config::persist_model_selection(&path, &model) {
                Ok(_) => format!("已保存至 {}。", path.display()),
                // Keep the existing process-only fallback on a file or syntax error.
                // Never send the underlying error, which can quote profile values.
                Err(hermes_config::ConfigError::ParseError(_)) => {
                    warn!("Cannot read or save the gateway default model");
                    "⚠️ 配置文件保存失败，本次切换仍在当前网关进程内生效。".into()
                }
                Err(_) => {
                    return "⚠️ 配置文件保存失败，仅对当前会话生效。请检查受管配置或并发修改。"
                        .into();
                }
            };
            *default_model.blocking_write() = Some(model);
            note
        })
        .await
        .unwrap_or_else(|_| "⚠️ 配置文件保存失败，配置写入任务已停止。".into())
    }

    async fn execute_model_switch(&self, session_key: &str, request: ModelSwitchRequest) -> String {
        let warning = self
            .build_model_switch_preflight_warning(session_key, &request.model)
            .await;
        let persist = match request.scope {
            ModelSwitchScope::Session => false,
            ModelSwitchScope::Global => true,
            ModelSwitchScope::Default => self.config.model_switch_persist_by_default,
        };

        {
            let mut states = self.runtime_state.write().await;
            let state = states.entry(session_key.to_string()).or_default();
            state.model = Some(request.model.clone());
            if let Some(provider) = request.provider.clone() {
                state.provider = Some(provider);
            } else if request.model.contains(':') {
                state.provider = None;
            }
        }
        self.persist_route_overrides_for_session(session_key).await;

        let mut lines = vec![format!("🔀 已切换模型：{}", request.model)];
        if let Some(provider) = request.provider.as_deref() {
            lines.push(format!("提供方：{provider}"));
        }

        if persist {
            lines.push(
                self.persist_gateway_default_model_to_config(&request.model)
                    .await,
            );
        } else {
            lines.push("仅对当前会话生效。如需持久化请使用 `/model <名称> --global`。".to_string());
        }

        if request.force_refresh {
            lines.push(
                "已收到刷新参数；此 Rust 网关无独立进程内模型目录缓存需要清理。".to_string(),
            );
        }
        if let Some(warning) = warning {
            lines.push(warning);
        }

        lines.join("\n")
    }

    async fn apply_model_switch_command(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
        request: ModelSwitchRequest,
    ) -> Result<(), GatewayError> {
        let reply = self.execute_model_switch(session_key, request).await;
        self.send_message(&incoming.platform, &incoming.chat_id, &reply, None)
            .await?;
        Ok(())
    }

    fn model_option_is_current(
        opt: &ModelPickerOption,
        current_model: Option<&str>,
        current_provider: Option<&str>,
        single_provider: bool,
    ) -> bool {
        let Some(cur) = current_model.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        if cur.eq_ignore_ascii_case(&opt.spec) {
            return true;
        }
        if cur.contains(':') {
            return false;
        }
        if let Some(prov) = current_provider.map(str::trim).filter(|s| !s.is_empty()) {
            return prov.eq_ignore_ascii_case(&opt.provider)
                && cur.eq_ignore_ascii_case(&opt.model);
        }
        single_provider && cur.eq_ignore_ascii_case(&opt.model)
    }

    /// Re-read provider config and live-probe `/models` for discover-enabled
    /// providers, merging live ids with configured models. Providers that
    /// fail keep their previously listed models; if nothing usable comes
    /// back the old list is returned unchanged.
    pub async fn refresh_model_picker_options(
        &self,
        session_key: &str,
    ) -> Vec<ModelPickerOption> {
        let _guard = self.model_refresh_lock.lock().await;
        let previous = self.current_picker_options(session_key).await;
        let providers = self.reload_llm_providers();
        if providers.is_empty() {
            return previous;
        }
        let mut options = collect_configured_provider_models(&providers);
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::limited(3))
            .build()
            .unwrap_or_default();
        for (name, cfg) in &providers {
            if !cfg.discover_models {
                continue;
            }
            let Some(base) = cfg.base_url.as_deref().map(str::trim).filter(|s| !s.is_empty())
            else {
                continue;
            };
            if !(base.starts_with("https://") || base.starts_with("http://")) {
                continue;
            }
            let url = format!("{}/models", base.trim_end_matches('/'));
            let mut req = client.get(&url);
            if let Some(key) = resolve_provider_api_key(cfg) {
                req = req.bearer_auth(key);
            }
            let live = match req.send().await {
                Ok(resp) if resp.status().is_success() => resp
                    .json::<serde_json::Value>()
                    .await
                    .map(|v| parse_live_model_ids(&v))
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            if live.is_empty() {
                // Keep this provider's previously listed models.
                for opt in previous.iter().filter(|o| o.provider.eq_ignore_ascii_case(name)) {
                    if !options.iter().any(|o| o.spec.eq_ignore_ascii_case(&opt.spec)) {
                        options.push(opt.clone());
                    }
                }
                continue;
            }
            for model in live {
                let spec = if model.contains(':') {
                    model.clone()
                } else {
                    format!("{name}:{model}")
                };
                if !options.iter().any(|o| o.spec.eq_ignore_ascii_case(&spec)) {
                    options.push(ModelPickerOption {
                        provider: name.clone(),
                        model,
                        spec,
                        is_current: false,
                    });
                }
            }
        }
        if options.is_empty() {
            return previous;
        }
        options.sort_by(|a, b| {
            (a.provider.to_ascii_lowercase(), a.model.to_ascii_lowercase())
                .cmp(&(b.provider.to_ascii_lowercase(), b.model.to_ascii_lowercase()))
        });
        *self.refreshed_models.write().await = Some(options);
        self.current_picker_options(session_key).await
    }

    fn reload_llm_providers(&self) -> HashMap<String, LlmProviderConfig> {
        if let Some(path) = self
            .config
            .model_switch_config_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            if let Ok(cfg) = hermes_config::load_user_config_file(Path::new(path)) {
                if !cfg.llm_providers.is_empty() {
                    return cfg.llm_providers;
                }
            }
        }
        self.config.llm_providers.clone()
    }

    async fn current_picker_options(&self, session_key: &str) -> Vec<ModelPickerOption> {
        let current_model = self.effective_session_model(session_key).await;
        let current_provider = self
            .runtime_state
            .read()
            .await
            .get(session_key)
            .and_then(|s| s.provider.clone());
        let mut options = match &*self.refreshed_models.read().await {
            Some(models) => models.clone(),
            None => self.config.available_models.clone(),
        };
        let distinct = options
            .iter()
            .map(|o| o.provider.to_ascii_lowercase())
            .collect::<HashSet<_>>()
            .len();
        for opt in &mut options {
            opt.is_current = Self::model_option_is_current(
                opt,
                current_model.as_deref(),
                current_provider.as_deref(),
                distinct == 1,
            );
        }
        options
    }
    async fn apply_show_model_picker_command(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
    ) -> Result<(), GatewayError> {
        let current_model = self.effective_session_model(session_key).await;
        let options = self.current_picker_options(session_key).await;

        let option_count = options.len();
        let fallback_reason = if !options.is_empty() {
            if let Some(adapter) = self.get_adapter(&incoming.platform).await {
                if adapter
                    .send_model_picker(
                        &incoming.chat_id,
                        session_key,
                        current_model.as_deref(),
                        &options,
                        Self::reply_thread_id(incoming),
                        incoming.message_id.as_deref(),
                    )
                    .await?
                {
                    info!(
                        platform = %incoming.platform,
                        option_count,
                        "Interactive model picker shown"
                    );
                    return Ok(());
                }
                "adapter_declined"
            } else {
                "no_adapter"
            }
        } else {
            "no_configured_models"
        };

        info!(
            platform = %incoming.platform,
            option_count,
            reason = fallback_reason,
            "Interactive model picker fell back to plain text"
        );

        let explain = if options.is_empty() {
            "未在配置中找到可选模型列表（请在 config.yaml 的 custom_providers 或 llm_providers 中配置 models）。"
        } else {
            "当前平台暂不支持交互式模型选择键盘。"
        };
        let fallback = match current_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(cur) => format!(
                "当前模型：{cur}。{explain}请使用 /model <名称> 切换，或使用 /model <名称> --session 仅对当前会话切换。"
            ),
            None => format!(
                "当前模型可在 /status 中查看。{explain}请使用 /model <名称> 切换，或使用 /model <名称> --session 仅对当前会话切换。"
            ),
        };
        self.send_message(&incoming.platform, &incoming.chat_id, &fallback, None)
            .await?;
        Ok(())
    }

    /// Authorize an interactive slash callback (such as `/model` picker or `/learn` review
    /// buttons) using the exact same channel, allowlist, DM pairing, and scope slash-admin
    /// policy enforced by slash command routing.
    async fn authorize_slash_callback(
        &self,
        incoming: &IncomingMessage,
        command_name: &str,
        denied_reply: &str,
    ) -> Result<(), String> {
        let access_policy = self.platform_access_policy(&incoming.platform).await;
        if let Some(policy) = access_policy.as_ref() {
            let source_authorized = self.dm_manager.read().await.is_authorized_source(
                &incoming.platform,
                &incoming.user_id,
                &incoming.chat_id,
                incoming.is_dm,
            );
            if !incoming.is_dm {
                if policy.is_channel_ignored(&incoming.chat_id)
                    || !policy.is_channel_allowed(&incoming.chat_id)
                {
                    return Err(denied_reply.to_string());
                }
                match policy.group_mode {
                    GroupAccessMode::Disabled => {
                        return Err(denied_reply.to_string());
                    }
                    GroupAccessMode::Allowlist
                        if !source_authorized
                            && !policy.is_user_allowed(&incoming.user_id)
                            && !policy.is_group_chat_authorized(&incoming.chat_id) =>
                    {
                        return Err(denied_reply.to_string());
                    }
                    GroupAccessMode::Allowlist | GroupAccessMode::Open => {}
                }
            }
            if policy.slash_requires_allowlist
                && policy.has_allowlist()
                && !source_authorized
                && !policy.is_user_allowed(&incoming.user_id)
            {
                return Err(denied_reply.to_string());
            }
        }
        if incoming.is_dm {
            let decision = self
                .dm_manager
                .read()
                .await
                .handle_dm(&incoming.user_id, &incoming.platform)
                .await;
            if !matches!(decision, DmDecision::Allow) {
                return Err(denied_reply.to_string());
            }
        }
        if let Some(policy) = access_policy.as_ref() {
            if let Some(reason) =
                policy.slash_command_denial_reason(&incoming.user_id, incoming.is_dm, command_name)
            {
                return Err(reason);
            }
        }
        Ok(())
    }

    /// Authorize an interactive `/model` picker callback using the same channel,
    /// allowlist, DM pairing, and scope slash-admin policy as `/model` slash routing.
    pub async fn authorize_model_picker_callback(
        &self,
        incoming: &IncomingMessage,
    ) -> Result<(), String> {
        self.authorize_slash_callback(incoming, "/model", "🚫 你没有权限切换模型。")
            .await
    }

    /// Authorize an interactive `/learn` review button callback using the same channel,
    /// allowlist, DM pairing, and scope slash-admin policy as `/learn` slash routing.
    pub async fn authorize_learn_review_callback(
        &self,
        incoming: &IncomingMessage,
    ) -> Result<(), String> {
        self.authorize_slash_callback(incoming, "/learn", "🚫 你没有权限审阅或批准技能提案。")
            .await
    }

    fn learn_skills_home(&self) -> PathBuf {
        self.config
            .skills_home
            .clone()
            .unwrap_or_else(hermes_config::hermes_home)
    }

    fn format_proposal_error_zh(err: &hermes_skills::ProposalError) -> String {
        use hermes_skills::ProposalError;
        match err {
            ProposalError::InvalidIdentifier(msg) => format!("❌ 参数无效：{msg}"),
            ProposalError::NotFound(id) => format!("❌ 未找到待审阅技能提案 `{id}`。"),
            ProposalError::NotPending(status) => {
                format!("⚠️ 该技能提案已处理，当前状态为 {status:?}，无法重复操作。")
            }
            ProposalError::StaleRevision { .. } => {
                "⚠️ 技能提案修订版本已变更或目标技能已更新，请重新查看最新差异后再审批。"
                    .to_string()
            }
            ProposalError::GuardRejected(msg) => format!("🛡️ 安全扫描拦截了该技能提案：{msg}"),
            ProposalError::BudgetExceeded(msg) => format!("❌ 技能提案超出大小限制：{msg}"),
            other => format!("❌ 技能提案存储操作失败：{other}"),
        }
    }

    fn build_learn_review_card(detail: &hermes_skills::ProposalDetail) -> LearnReviewCard {
        LearnReviewCard {
            proposal_id: detail.summary.proposal_id.clone(),
            target_skill_id: detail.summary.target_skill_id.clone(),
            revision_sha256: detail.summary.revision_sha256.clone(),
            is_new_skill: detail.summary.original_sha256.is_none(),
            unified_diff: detail.unified_diff.clone(),
            total_diff_bytes: detail.total_diff_bytes,
            truncated: detail.truncated,
        }
    }

    fn format_learn_review_text_zh(detail: &hermes_skills::ProposalDetail) -> String {
        let kind = if detail.summary.original_sha256.is_none() {
            "新建技能"
        } else {
            "更新技能"
        };
        let rev_short: String = detail.summary.revision_sha256.chars().take(12).collect();
        let diff_preview: String = detail.unified_diff.chars().take(2400).collect();
        let trunc_note = if detail.truncated || detail.unified_diff.chars().count() > 2400 {
            "\n…（差异较长已节选，可在桌面端「技能提案」页查看完整差异）"
        } else {
            ""
        };
        format!(
            "📝 待审阅技能提案（尚未生效）\n\
技能：{}\n\
类型：{kind}\n\
提案ID：{}\n\
修订：{rev_short}\n\n\
```diff\n\
{diff_preview}\n\
```{trunc_note}\n\n\
请核对变更后执行：\n\
• 批准生效：`/learn approve {} {rev_short}`\n\
• 拒绝丢弃：`/learn reject {} {rev_short}`",
            detail.summary.target_skill_id,
            detail.summary.proposal_id,
            detail.summary.proposal_id,
            detail.summary.proposal_id,
        )
    }

    async fn notify_skills_reloaded_after_learn_approval(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
    ) {
        let mut config = Self::skill_resolver_config_for_platform(&incoming.platform);
        if let Some(custom_home) = &self.config.skills_home {
            config.roots = vec![custom_home.join("skills")];
        }
        let snapshot = installed_skill_slash_command_snapshot(&config);
        {
            let mut states = self.runtime_state.write().await;
            states
                .entry(session_key.to_string())
                .or_default()
                .pending_system_notes
                .push(build_skill_reload_system_note(&snapshot));
        }
        self.refresh_command_menus().await;
    }

    async fn send_learn_review_to_chat(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
        detail: &hermes_skills::ProposalDetail,
    ) -> Result<(), GatewayError> {
        let card = Self::build_learn_review_card(detail);
        if let Some(adapter) = self.get_adapter(&incoming.platform).await {
            if adapter
                .send_learn_review_card(
                    &incoming.chat_id,
                    session_key,
                    &card,
                    Self::reply_thread_id(incoming),
                    incoming.message_id.as_deref(),
                )
                .await?
            {
                return Ok(());
            }
        }
        let fallback = Self::format_learn_review_text_zh(detail);
        self.send_message_threaded(
            &incoming.platform,
            &incoming.chat_id,
            &fallback,
            None,
            Self::reply_thread_id(incoming),
        )
        .await
    }

    /// Resolve a pending `/learn` proposal from an interactive button callback (e.g. Telegram).
    pub async fn resolve_learn_proposal_from_callback(
        &self,
        incoming: &IncomingMessage,
        proposal_id: &str,
        expected_revision_sha256: &str,
        approve: bool,
    ) -> Result<LearnCallbackOutcome, GatewayError> {
        if let Err(reason) = self.authorize_learn_review_callback(incoming).await {
            return Ok(LearnCallbackOutcome::Denied(reason));
        }
        let session_key = self.session_manager.compose_session_key(
            &incoming.platform,
            &incoming.chat_id,
            &incoming.user_id,
        );
        if crate::commands::command_busy_policy(Some("/learn")) == Some(CommandBusyPolicy::Reject)
            && self.busy_sessions.read().await.is_active(&session_key)
        {
            return Ok(LearnCallbackOutcome::BusyRejected(
                crate::commands::format_busy_reject_reply("/learn"),
            ));
        }

        let home = self.learn_skills_home();
        let pid = proposal_id.to_string();
        let rev = expected_revision_sha256.to_string();
        let settled = tokio::task::spawn_blocking(move || {
            let store = hermes_skills::SkillProposalStore::new(
                home.join("skills"),
                home.join("skill-proposals"),
            )
            .map_err(|e| Self::format_proposal_error_zh(&e))?;
            if approve {
                let res = store
                    .approve_proposal_by_revision(&pid, &rev)
                    .map_err(|e| Self::format_proposal_error_zh(&e))?;
                let short_rev: String = rev.chars().take(12).collect();
                Ok(format!(
                    "✅ 已批准技能 `{}`（提案 `{}`，修订 `{short_rev}`），现已写入生效技能库，下一轮对话即可使用。",
                    res.target_skill_id, res.proposal_id
                ))
            } else {
                let rej = store
                    .reject_proposal_checked(&pid, &rev)
                    .map_err(|e| Self::format_proposal_error_zh(&e))?;
                Ok(format!(
                    "🗑️ 已拒绝技能提案 `{}`（目标技能 `{}`），未对生效技能做任何更改。",
                    rej.proposal_id, rej.target_skill_id
                ))
            }
        })
        .await
        .map_err(|e| GatewayError::Platform(format!("learn review task failed: {e}")))?;

        match settled {
            Ok(confirmation) => {
                self.emit_slash_command_hook(
                    incoming,
                    &session_key,
                    if approve {
                        "/learn approve"
                    } else {
                        "/learn reject"
                    },
                    Some(if approve { "learn_approve" } else { "learn_reject" }),
                )
                .await;
                if approve {
                    self.notify_skills_reloaded_after_learn_approval(incoming, &session_key)
                        .await;
                }
                Ok(LearnCallbackOutcome::Settled(confirmation))
            }
            Err(err) => Ok(LearnCallbackOutcome::Failed(err)),
        }
    }

    async fn apply_learn_command(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
        action: LearnAction,
    ) -> Result<(), GatewayError> {
        let home = self.learn_skills_home();
        match action {
            LearnAction::Draft {
                target_skill,
                description,
            } => {
                let drafted = tokio::task::spawn_blocking(move || {
                    let store = hermes_skills::SkillProposalStore::new(
                        home.join("skills"),
                        home.join("skill-proposals"),
                    )
                    .map_err(|e| Self::format_proposal_error_zh(&e))?;
                    store
                        .draft_learn_proposal(&description, target_skill.as_deref())
                        .map_err(|e| Self::format_proposal_error_zh(&e))
                })
                .await
                .map_err(|e| GatewayError::Platform(format!("learn draft task failed: {e}")))?;

                match drafted {
                    Ok(detail) => {
                        self.send_learn_review_to_chat(incoming, session_key, &detail)
                            .await?;
                    }
                    Err(err_msg) => {
                        self.send_message_threaded(
                            &incoming.platform,
                            &incoming.chat_id,
                            &err_msg,
                            None,
                            Self::reply_thread_id(incoming),
                        )
                        .await?;
                    }
                }
            }
            LearnAction::List => {
                let reply = tokio::task::spawn_blocking(move || {
                    let store = hermes_skills::SkillProposalStore::new(
                        home.join("skills"),
                        home.join("skill-proposals"),
                    )
                    .map_err(|e| Self::format_proposal_error_zh(&e))?;
                    let page = store
                        .list_pending_page(20, None)
                        .map_err(|e| Self::format_proposal_error_zh(&e))?;
                    if page.items.is_empty() {
                        return Ok("📋 当前没有待审阅的技能提案。发送 `/learn <经验描述>` 即可起草新提案。".to_string());
                    }
                    let mut lines = vec![format!("📋 待审阅技能提案（共 {} 项）：", page.items.len())];
                    for (idx, item) in page.items.iter().enumerate() {
                        let kind = if item.original_sha256.is_none() {
                            "新建"
                        } else {
                            "更新"
                        };
                        let rev_short: String = item.revision_sha256.chars().take(12).collect();
                        lines.push(format!(
                            "{}. `{}`（{kind}技能 `{}`，修订 `{rev_short}`）",
                            idx + 1,
                            item.proposal_id,
                            item.target_skill_id
                        ));
                    }
                    lines.push("\n使用 `/learn show <提案ID>` 查看差异并审批。".to_string());
                    Ok::<String, String>(lines.join("\n"))
                })
                .await
                .map_err(|e| GatewayError::Platform(format!("learn list task failed: {e}")))?
                .unwrap_or_else(|err| err);

                self.send_message_threaded(
                    &incoming.platform,
                    &incoming.chat_id,
                    &reply,
                    None,
                    Self::reply_thread_id(incoming),
                )
                .await?;
            }
            LearnAction::Show { proposal_id } => {
                let fetched = tokio::task::spawn_blocking(move || {
                    let store = hermes_skills::SkillProposalStore::new(
                        home.join("skills"),
                        home.join("skill-proposals"),
                    )
                    .map_err(|e| Self::format_proposal_error_zh(&e))?;
                    store
                        .get_pending(
                            &proposal_id,
                            None,
                            hermes_skills::DEFAULT_PROPOSAL_DIFF_MAX_BYTES,
                        )
                        .map_err(|e| Self::format_proposal_error_zh(&e))
                })
                .await
                .map_err(|e| GatewayError::Platform(format!("learn show task failed: {e}")))?;

                match fetched {
                    Ok(detail) => {
                        self.send_learn_review_to_chat(incoming, session_key, &detail)
                            .await?;
                    }
                    Err(err_msg) => {
                        self.send_message_threaded(
                            &incoming.platform,
                            &incoming.chat_id,
                            &err_msg,
                            None,
                            Self::reply_thread_id(incoming),
                        )
                        .await?;
                    }
                }
            }
            LearnAction::Approve { .. } | LearnAction::Reject { .. } => {
                let (approve, proposal_id, expected_revision) = match action {
                    LearnAction::Approve {
                        proposal_id,
                        expected_revision,
                    } => (true, proposal_id, expected_revision),
                    LearnAction::Reject {
                        proposal_id,
                        expected_revision,
                    } => (false, proposal_id, expected_revision),
                    _ => unreachable!(),
                };
                let result = tokio::task::spawn_blocking(move || {
                    let store = hermes_skills::SkillProposalStore::new(
                        home.join("skills"),
                        home.join("skill-proposals"),
                    )
                    .map_err(|e| Self::format_proposal_error_zh(&e))?;
                    let detail = store
                        .get_pending(
                            &proposal_id,
                            None,
                            hermes_skills::DEFAULT_PROPOSAL_DIFF_MAX_BYTES,
                        )
                        .map_err(|e| Self::format_proposal_error_zh(&e))?;
                    let actual_rev = detail.summary.revision_sha256;
                    verify_learn_revision_match(&store, &proposal_id, &actual_rev, &expected_revision)?;
                    if approve {
                        let res = store
                            .approve_proposal_by_revision(&proposal_id, &actual_rev)
                            .map_err(|e| Self::format_proposal_error_zh(&e))?;
                        let short_rev: String = actual_rev.chars().take(12).collect();
                        Ok(format!(
                            "✅ 已批准技能 `{}`（提案 `{}`，修订 `{short_rev}`），现已写入生效技能库，下一轮对话即可使用。",
                            res.target_skill_id, res.proposal_id
                        ))
                    } else {
                        let rej = store
                            .reject_proposal_checked(&proposal_id, &actual_rev)
                            .map_err(|e| Self::format_proposal_error_zh(&e))?;
                        Ok(format!(
                            "🗑️ 已拒绝技能提案 `{}`（目标技能 `{}`），未对生效技能做任何更改。",
                            rej.proposal_id, rej.target_skill_id
                        ))
                    }
                })
                .await
                .map_err(|e| GatewayError::Platform(format!("learn resolve task failed: {e}")))?;

                let reply = match result {
                    Ok(msg) => {
                        if approve {
                            self.notify_skills_reloaded_after_learn_approval(incoming, session_key)
                                .await;
                        }
                        msg
                    }
                    Err(err_msg) => err_msg,
                };
                self.send_message_threaded(
                    &incoming.platform,
                    &incoming.chat_id,
                    &reply,
                    None,
                    Self::reply_thread_id(incoming),
                )
                .await?;
            }
        }
        Ok(())
    }

    /// Apply a model switch triggered by an interactive picker callback (e.g. Telegram button).
    pub async fn switch_model_from_picker(
        &self,
        incoming: &IncomingMessage,
        request: ModelSwitchRequest,
    ) -> Result<PickerModelSwitchOutcome, GatewayError> {
        if let Err(reason) = self.authorize_model_picker_callback(incoming).await {
            return Ok(PickerModelSwitchOutcome::Denied(reason));
        }
        let session_key = self.session_manager.compose_session_key(
            &incoming.platform,
            &incoming.chat_id,
            &incoming.user_id,
        );
        if crate::commands::command_busy_policy(Some("/model")) == Some(CommandBusyPolicy::Reject)
            && self.busy_sessions.read().await.is_active(&session_key)
        {
            return Ok(PickerModelSwitchOutcome::BusyRejected(
                crate::commands::format_busy_reject_reply("/model"),
            ));
        }
        self.emit_slash_command_hook(
            incoming,
            &session_key,
            &format!("/model {}", request.model),
            Some("picker"),
        )
        .await;
        let confirmation = self.execute_model_switch(&session_key, request).await;
        Ok(PickerModelSwitchOutcome::Applied(confirmation))
    }

    fn format_compression_outcome(outcome: CompressionOutcome) -> String {
        match outcome {
            CompressionOutcome::HistoryChanged => {
                "压缩期间对话已变更，请重新运行 `/compress`。".to_string()
            }
            CompressionOutcome::Unchanged => "📦 上下文已压缩，移除了 0 条旧消息。".to_string(),
            CompressionOutcome::Compressed {
                removed_messages,
                summary_warning,
            } => {
                let mut reply =
                    format!("📦 上下文已压缩，移除了 {removed_messages} 条旧消息。");
                if let Some(warning) = summary_warning {
                    reply.push_str("\n\n");
                    reply.push_str(&warning);
                }
                reply
            }
        }
    }

    async fn emit_slash_command_hook(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
        command_text: &str,
        kind: Option<&str>,
    ) {
        if let Some(command_name) = Self::extract_command_name(command_text) {
            let mut payload = serde_json::json!({
                "platform": incoming.platform,
                "chat_id": incoming.chat_id,
                "user_id": incoming.user_id,
                "session_id": session_key,
                "command": command_name
            });
            if let Some(kind) = kind {
                payload["kind"] = serde_json::json!(kind);
            }
            self.emit_hook_event(&format!("command:{}", command_name), payload)
                .await;
        }
    }

    async fn send_compress_refusal_if_current(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
        generation: &SessionGeneration,
    ) -> Result<(), GatewayError> {
        let is_current = self
            .session_manager
            .with_current_generation(session_key, Some(generation.clone()), || ())
            .await
            .is_some();
        if is_current {
            self.send_message(
                &incoming.platform,
                &incoming.chat_id,
                COMPRESS_BUSY_OR_RECOVERY_REFUSAL,
                None,
            )
            .await?;
        }
        Ok(())
    }

    async fn apply_compress_command(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
        generation: Option<&SessionGeneration>,
    ) -> Result<bool, GatewayError> {
        let Some(generation) = generation else {
            return Ok(true);
        };
        let permit = {
            let mut busy = self.busy_sessions.write().await;
            busy.try_claim_compress(session_key)
        };
        let Some(permit) = permit else {
            self.send_compress_refusal_if_current(incoming, session_key, generation)
                .await?;
            return Ok(true);
        };
        if self.has_unresolved_reply_recovery(session_key).await {
            drop(permit);
            self.send_compress_refusal_if_current(incoming, session_key, generation)
                .await?;
            return Ok(true);
        }
        let reply = self
            .compress_context(session_key, generation, 24)
            .await
            .map(Self::format_compression_outcome);
        drop(permit);
        if let Some(reply) = reply {
            self.send_message(&incoming.platform, &incoming.chat_id, &reply, None)
                .await?;
        }
        Ok(true)
    }

    async fn run_committed_reset(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
    ) -> Result<(), GatewayError> {
        // Cancel background tasks and stop typing indicator immediately without
        // blocking on `busy_sessions` before `reset_session_for_command` commits
        // the generation transition.
        let _ = self.background_tasks.cancel_for_session(
            session_key,
            &incoming.platform,
            &incoming.chat_id,
        );
        let _ = TypingIndicatorGuard::stop_for_chat(&incoming.platform, &incoming.chat_id);
        let registry = self.hook_registry.read().await.clone();
        let reset = self
            .session_manager
            .reset_session_for_command(
                &incoming.platform,
                &incoming.chat_id,
                &incoming.user_id,
                self.browser_retirer.as_ref(),
            )
            .await
            .map_err(|error| GatewayError::Platform(error.to_owned()))?;
        let busy_sessions = Arc::clone(&self.busy_sessions);
        let session_store = self.session_store.read().await.clone();
        let session_key_owned = session_key.to_owned();
        let incoming_owned = incoming.clone();
        self.clear_conversation_runtime_overrides(session_key).await;
        // Once reset commits, interrupt any active turn (official `interrupt_then_dispatch`
        // parity), perform generation-scoped busy-queue invalidation, and run reset hooks
        // in a spawned task with zero intervening `.await`s so caller cancellation cannot
        // skip invalidation while replacement-generation work admitted in the window survives.
        let _ = tokio::spawn(async move {
            {
                let mut busy = busy_sessions.write().await;
                let _ = busy.interrupt_active(
                    &session_key_owned,
                    "User requested /new to start a fresh gateway session.",
                );
                busy.invalidate_pending_on_reset(
                    &session_key_owned,
                    reset.old_generation.as_ref(),
                    &reset.replacement_generation,
                );
            }
            if let Some(store) = session_store {
                let record = SessionResetRecord {
                    session_key: session_key_owned.clone(),
                    old_session_id: reset.old_session.as_ref().map(|s| s.id.clone()),
                    new_session_id: reset.reset_session.id.clone(),
                    platform: incoming_owned.platform.clone(),
                    chat_id: incoming_owned.chat_id.clone(),
                    user_id: incoming_owned.user_id.clone(),
                };
                let _ = tokio::task::spawn_blocking(move || {
                    if let Err(err) = store.record_reset(&record) {
                        warn!("failed to persist gateway session reset: {err}");
                    }
                })
                .await;
            }
            if let Some(registry) = registry {
                Self::run_reset_lifecycle(
                    &registry,
                    &incoming_owned,
                    &session_key_owned,
                    reset.old_session,
                    reset.reset_session,
                )
                .await;
            }
        })
        .await;
        Ok(())
    }

    async fn apply_command_result(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
        result: GatewayCommandResult,
        browser: Option<&BrowserLease>,
        generation: Option<SessionGeneration>,
    ) -> Result<bool, GatewayError> {
        match result {
            GatewayCommandResult::Reply(text)
            | GatewayCommandResult::ShowHelp(text)
            | GatewayCommandResult::Unknown(text) => {
                self.send_message(&incoming.platform, &incoming.chat_id, &text, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::ResetSession(reply) => {
                self.run_committed_reset(incoming, session_key).await?;
                self.send_message(&incoming.platform, &incoming.chat_id, &reply, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::SwitchModel { request } => {
                self.apply_model_switch_command(incoming, session_key, request)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::ShowModelPicker => {
                self.apply_show_model_picker_command(incoming, session_key)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::Learn(action) => {
                self.apply_learn_command(incoming, session_key, action)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::SwitchPersonality { name, reply } => {
                let mut states = self.runtime_state.write().await;
                states
                    .entry(session_key.to_string())
                    .or_default()
                    .personality = Some(name);
                drop(states);
                self.persist_route_overrides_for_session(session_key).await;
                self.send_message(&incoming.platform, &incoming.chat_id, &reply, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::ApproveUser { user_id } => {
                if !self.is_gateway_admin(incoming).await {
                    self.send_message(
                        &incoming.platform,
                        &incoming.chat_id,
                        "🚫 /approve 需要管理员权限。",
                        None,
                    )
                    .await?;
                    return Ok(true);
                }
                self.dm_manager
                    .write()
                    .await
                    .authorize_user(user_id.clone());
                self.send_message(
                    &incoming.platform,
                    &incoming.chat_id,
                    &format!("✅ 已批准用户 '{}' 的私聊访问权限。", user_id),
                    None,
                )
                .await?;
                Ok(true)
            }
            GatewayCommandResult::DenyUser { user_id } => {
                if !self.is_gateway_admin(incoming).await {
                    self.send_message(
                        &incoming.platform,
                        &incoming.chat_id,
                        "🚫 /deny 需要管理员权限。",
                        None,
                    )
                    .await?;
                    return Ok(true);
                }
                self.dm_manager.write().await.deauthorize_user(&user_id);
                self.send_message(
                    &incoming.platform,
                    &incoming.chat_id,
                    &format!("⛔ 已将用户 '{}' 从私聊白名单中移除。", user_id),
                    None,
                )
                .await?;
                Ok(true)
            }
            GatewayCommandResult::StopAgent(mut reply) => {
                let cancelled_bg = self.background_tasks.cancel_for_session(
                    session_key,
                    &incoming.platform,
                    &incoming.chat_id,
                );
                let (was_active, interrupted, cleared_pending) = {
                    let mut busy = self.busy_sessions.write().await;
                    let was_active = busy.is_active(session_key);
                    let interrupted = busy.interrupt_active(
                        session_key,
                        "User requested /stop for the active gateway task.",
                    );
                    let cleared_pending = busy.clear_pending_human_messages(session_key);
                    (was_active, interrupted, cleared_pending)
                };
                let _ = TypingIndicatorGuard::stop_for_chat(&incoming.platform, &incoming.chat_id);
                let continuation_outcome = if let Some(handler) =
                    self.session_stop_continuation_handler.read().await.clone()
                {
                    let mut cancel_ids = vec![session_key.to_string()];
                    if let Some(session_id) = self
                        .session_manager
                        .get_session(session_key)
                        .await
                        .map(|s| s.id)
                        .filter(|id| !id.is_empty() && id != session_key)
                    {
                        cancel_ids.push(session_id);
                    }
                    Some(handler(&cancel_ids))
                } else {
                    None
                };
                let had_continuation = continuation_outcome
                    .as_ref()
                    .is_some_and(|o| !o.pending_locked_ids.is_empty() || o.had_error);
                let had_active_work = was_active
                    || interrupted
                    || !cancelled_bg.is_empty()
                    || cleared_pending > 0
                    || had_continuation;
                let final_reply = if had_active_work {
                    if let Some(outcome) = continuation_outcome.as_ref() {
                        reply.push_str(&format_stop_continuation_outcome(outcome));
                    }
                    reply
                } else {
                    "ℹ️ 当前聊天没有正在运行的智能体任务。".to_string()
                };
                self.send_message(&incoming.platform, &incoming.chat_id, &final_reply, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::QueuePrompt { prompt } => {
                let (active, depth) = {
                    let mut busy = self.busy_sessions.write().await;
                    let active = busy.is_active(session_key);
                    if active {
                        let event = Self::incoming_to_busy_event(incoming, prompt.clone());
                        if let Some(gen) = generation.clone() {
                            busy.queue_message_for_generation(session_key, event, gen);
                        } else {
                            busy.queue_message(session_key, event);
                        }
                    }
                    let depth = busy.list_pending_human_messages(session_key).len();
                    (active, depth)
                };
                let reply = if active {
                    if depth > 1 {
                        format!("🧵 已为当前活动会话排队后续消息（共 {depth} 条排队）：{prompt}")
                    } else {
                        format!("🧵 已为当前活动会话排队后续消息：{prompt}")
                    }
                } else {
                    "当前没有正在进行的任务，请直接发送消息。".to_string()
                };
                self.send_message_threaded(
                    &incoming.platform,
                    &incoming.chat_id,
                    &reply,
                    None,
                    Self::reply_thread_id(incoming),
                )
                .await?;
                Ok(true)
            }
            GatewayCommandResult::ManageQueue(action) => {
                let reply = {
                    let mut busy = self.busy_sessions.write().await;
                    match action {
                        QueueManageAction::List => {
                            let items = busy.list_pending_human_messages(session_key);
                            if items.is_empty() {
                                "📭 当前排队队列为空。".to_string()
                            } else {
                                let lines = items
                                    .iter()
                                    .enumerate()
                                    .map(|(i, text)| format!("{}. {}", i + 1, text))
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                format!("📋 当前排队队列（共 {} 条）：\n{}", items.len(), lines)
                            }
                        }
                        QueueManageAction::Edit { index, prompt } => {
                            match busy.edit_pending_human_message(
                                session_key,
                                index,
                                prompt.clone(),
                            ) {
                                Ok(_) => format!("✏️ 已更新第 {index} 条排队消息：{prompt}"),
                                Err(err) => format!("❌ 修改失败：{err}"),
                            }
                        }
                        QueueManageAction::Remove { index } => {
                            match busy.remove_pending_human_message(session_key, index) {
                                Ok(removed) => format!("🗑️ 已移除第 {index} 条排队消息：{removed}"),
                                Err(err) => format!("❌ 移除失败：{err}"),
                            }
                        }
                        QueueManageAction::Move { from, to } => {
                            match busy.move_pending_human_message(session_key, from, to) {
                                Ok(()) => format!("↕️ 已将第 {from} 条排队消息移动至第 {to} 位。"),
                                Err(err) => format!("❌ 移动失败：{err}"),
                            }
                        }
                        QueueManageAction::Clear => {
                            let cleared = busy.clear_pending_human_messages(session_key);
                            if cleared == 0 {
                                "📭 当前排队队列本就为空。".to_string()
                            } else {
                                format!("🧹 已清空 {cleared} 条排队消息。")
                            }
                        }
                    }
                };
                self.send_message_threaded(
                    &incoming.platform,
                    &incoming.chat_id,
                    &reply,
                    None,
                    Self::reply_thread_id(incoming),
                )
                .await?;
                Ok(true)
            }
            GatewayCommandResult::SteerPrompt { prompt } => {
                let decision = {
                    let mut busy = self.busy_sessions.write().await;
                    busy.steer_active_message(
                        session_key,
                        Self::incoming_to_busy_event(incoming, prompt.clone()),
                        generation,
                    )
                };
                let reply = if decision.steered {
                    format!("🧭 已向运行中的任务发送引导指令：{prompt}")
                } else if decision.queued {
                    format!("🧵 实时引导通道未就绪，已将消息加入后续队列：{prompt}")
                } else {
                    "当前没有正在进行的任务，/steer 仅在任务运行中用于动态调整方向；空闲时请直接发送消息。"
                        .to_string()
                };
                self.send_message_threaded(
                    &incoming.platform,
                    &incoming.chat_id,
                    &reply,
                    None,
                    Self::reply_thread_id(incoming),
                )
                .await?;
                Ok(true)
            }
            GatewayCommandResult::BusyMode(action) => {
                let mode_label = |mode: BusyInputMode| match mode {
                    BusyInputMode::Interrupt => "interrupt（新消息中断当前任务）",
                    BusyInputMode::Queue => "queue（新消息按序排队）",
                    BusyInputMode::Steer => "steer（新消息中途注入引导）",
                };
                let reply = match action {
                    BusyModeAction::Status => {
                        let current = self.busy_input_mode_for_session(session_key).await;
                        format!("⚙️ 当前忙碌输入模式：{}", mode_label(current))
                    }
                    BusyModeAction::Set(mode) => {
                        self.busy_mode_overrides
                            .write()
                            .await
                            .insert(session_key.to_string(), mode);
                        format!("⚙️ 已切换本会话忙碌输入模式为：{}", mode_label(mode))
                    }
                };
                self.send_message_threaded(
                    &incoming.platform,
                    &incoming.chat_id,
                    &reply,
                    None,
                    Self::reply_thread_id(incoming),
                )
                .await?;
                Ok(true)
            }
            GatewayCommandResult::ForwardPrompt { .. } => Ok(false),
            GatewayCommandResult::ShowUsage(_) => {
                let text = self.build_usage_text(session_key).await;
                self.send_message(&incoming.platform, &incoming.chat_id, &text, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::CompressContext(_) => {
                self.apply_compress_command(incoming, session_key, generation.as_ref())
                    .await
            }
            GatewayCommandResult::ShowInsights(text) => {
                self.send_message(&incoming.platform, &incoming.chat_id, &text, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::ToggleVerbose(_) => {
                let reply = self.apply_verbose_command(incoming, session_key).await?;
                self.send_message(&incoming.platform, &incoming.chat_id, &reply, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::ToggleYolo(_) => {
                let reply = self
                    .apply_yolo_command(incoming, session_key, generation)
                    .await;
                self.send_message(&incoming.platform, &incoming.chat_id, reply, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::Mute(args) => {
                let reply = crate::chat_mute::handle_mute(
                    &hermes_config::hermes_home(),
                    &crate::chat_mute::chat_key(&incoming.platform, &incoming.chat_id),
                    &args,
                    crate::chat_mute::now(),
                );
                self.send_message(&incoming.platform, &incoming.chat_id, &reply, None)
                    .await?;
                Ok(true)
            }
            // Handled in `execute_slash_command`, which may forward a retry turn.
            GatewayCommandResult::ResolveCommandApproval { .. } => Ok(false),
            GatewayCommandResult::SetHome { path, reply } => {
                let target = std::path::Path::new(&path);
                let response = if target.exists() && target.is_dir() {
                    let mut states = self.runtime_state.write().await;
                    states.entry(session_key.to_string()).or_default().home = Some(path);
                    reply
                } else {
                    format!("❌ 路径不存在或不是目录：{}", path)
                };
                self.send_message(&incoming.platform, &incoming.chat_id, &response, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::ShowTitle => {
                let reply = match self.session_manager.get_title(session_key).await {
                    Some(title) => format!("🏷 当前会话标题：{}", title),
                    None => "🏷 当前会话尚未设置标题。".to_string(),
                };
                self.send_message(&incoming.platform, &incoming.chat_id, &reply, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::SetTitle { title, reply } => {
                let Some(generation) = generation.as_ref() else {
                    return Ok(true);
                };
                let Some(stored) = self
                    .session_manager
                    .set_title_for_generation(session_key, generation, &title)
                    .await
                else {
                    self.send_message(
                        &incoming.platform,
                        &incoming.chat_id,
                        "当前对话已变更，请重新发送 /title 进行重命名。",
                        None,
                    )
                    .await?;
                    return Ok(true);
                };
                let mut response = match &stored {
                    Some(stored_title) if stored_title.as_str() == title => reply,
                    Some(stored_title) => format!("🏷 会话标题已设置为：{}", stored_title),
                    None => "🏷 会话标题已清除。".to_string(),
                };
                if let Some(stored_title) = stored.as_deref() {
                    if let Some(warning) = self
                        .mirror_session_title_to_platform_thread(incoming, stored_title)
                        .await
                    {
                        response.push('\n');
                        response.push_str(&warning);
                    }
                }
                if let Some(store) = self.session_store.read().await.clone() {
                    if let Some(logical_id) = self
                        .session_manager
                        .logical_session_id(session_key, generation)
                        .await
                    {
                        let key_owned = session_key.to_string();
                        let platform = incoming.platform.clone();
                        let chat_id = incoming.chat_id.clone();
                        let user_id = incoming.user_id.clone();
                        let title_owned = stored.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            if let Err(err) = store.update_title(
                                &key_owned,
                                &logical_id,
                                &platform,
                                &chat_id,
                                &user_id,
                                title_owned.as_deref(),
                            ) {
                                warn!("failed to persist gateway session title: {err}");
                            }
                        })
                        .await;
                    }
                }
                self.emit_hook_event(
                    "session:title",
                    serde_json::json!({
                        "platform": incoming.platform,
                        "chat_id": incoming.chat_id,
                        "user_id": incoming.user_id,
                        "session_id": session_key,
                        "title": stored
                    }),
                )
                .await;
                self.send_message(&incoming.platform, &incoming.chat_id, &response, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::ShowStatus(_) => {
                let text = self.build_status_text(session_key).await;
                self.send_message(&incoming.platform, &incoming.chat_id, &text, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::ShowContext => {
                let messages = self.session_manager.get_messages(session_key).await;
                let estimated_tokens = Self::estimate_gateway_messages_tokens(&messages);
                let model = self
                    .effective_session_model(session_key)
                    .await
                    .unwrap_or_else(|| "默认".to_string());
                let active = self.busy_sessions.read().await.is_active(session_key);
                let queued = self
                    .busy_sessions
                    .read()
                    .await
                    .list_pending_human_messages(session_key)
                    .len();
                let state_str = if active { "运行中" } else { "空闲" };
                let text = format!(
                    "📊 上下文状态\n• 会话：{session_key}\n• 状态：{state_str}（排队：{queued}）\n• 模型：{model}\n• 消息数：{}，估算 Token：~{estimated_tokens}",
                    messages.len()
                );
                self.send_message_threaded(
                    &incoming.platform,
                    &incoming.chat_id,
                    &text,
                    None,
                    Self::reply_thread_id(incoming),
                )
                .await?;
                Ok(true)
            }
            GatewayCommandResult::WhoAmI => {
                let is_admin = self.is_gateway_admin(incoming).await
                    || self.is_scope_slash_admin(incoming).await;
                let role = if is_admin { "管理员 (admin)" } else { "普通用户 (user)" };
                let text = format!(
                    "🪪 当前身份：user_id={}，权限：{role}",
                    incoming.user_id
                );
                self.send_message_threaded(
                    &incoming.platform,
                    &incoming.chat_id,
                    &text,
                    None,
                    Self::reply_thread_id(incoming),
                )
                .await?;
                Ok(true)
            }
            GatewayCommandResult::ShowVersion(text) => {
                self.send_message(&incoming.platform, &incoming.chat_id, &text, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::ReloadMcp => {
                let mut generation = self.mcp_reload_generation.write().await;
                *generation += 1;
                let current = *generation;
                drop(generation);
                self.send_message(
                    &incoming.platform,
                    &incoming.chat_id,
                    &format!("🔄 MCP 注册表已重载（第 {} 代）。", current),
                    None,
                )
                .await?;
                Ok(true)
            }
            GatewayCommandResult::ReloadSkills => {
                self.apply_reload_skills_command(incoming, session_key)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::SwitchProvider { provider, reply } => {
                let mut states = self.runtime_state.write().await;
                states.entry(session_key.to_string()).or_default().provider = Some(provider);
                drop(states);
                self.persist_route_overrides_for_session(session_key).await;
                self.send_message(&incoming.platform, &incoming.chat_id, &reply, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::SwitchProfile { profile, reply } => {
                let response = match load_gateway_profile_overlay(&profile) {
                    Ok(overlay) => {
                        let mut states = self.runtime_state.write().await;
                        let state = states.entry(session_key.to_string()).or_default();
                        apply_gateway_profile_overlay(state, &overlay);
                        render_profile_overlay_reply(&profile, &overlay)
                    }
                    Err(err) => {
                        let mut states = self.runtime_state.write().await;
                        states.entry(session_key.to_string()).or_default().profile = Some(profile);
                        format!("{reply}\n⚠️ 未能应用配置文件：{err}")
                    }
                };
                self.send_message(&incoming.platform, &incoming.chat_id, &response, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::SwitchBranch { branch } => {
                let reply = match branch {
                    Some(name) => {
                        let mut states = self.runtime_state.write().await;
                        states.entry(session_key.to_string()).or_default().branch =
                            Some(name.clone());
                        format!("🌿 分支上下文已切换为：{}", name)
                    }
                    None => {
                        let branch = self
                            .runtime_state
                            .read()
                            .await
                            .get(session_key)
                            .and_then(|s| s.branch.clone())
                            .unwrap_or_else(|| "main".to_string());
                        format!("🌿 当前分支上下文：{}", branch)
                    }
                };
                self.send_message(&incoming.platform, &incoming.chat_id, &reply, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::Rollback { steps } => {
                let Some(generation) = generation.as_ref() else {
                    return Ok(true);
                };
                let Some(removed) = self
                    .rewind_gateway_messages(session_key, generation, steps, |messages| {
                        let count = steps.min(messages.len());
                        messages.truncate(messages.len() - count);
                        count
                    })
                    .await?
                else {
                    return Ok(true);
                };
                self.send_message(
                    &incoming.platform,
                    &incoming.chat_id,
                    &format!("↪️ 已回滚 {} 条消息。", removed),
                    None,
                )
                .await?;
                Ok(true)
            }
            GatewayCommandResult::CheckUpdate => {
                let version =
                    std::env::var("HERMES_LATEST_VERSION").unwrap_or_else(|_| "latest".to_string());
                self.send_update_notification(&incoming.platform, &incoming.chat_id, &version)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::BackgroundTask { prompt } => {
                let Some(generation) = generation.as_ref() else {
                    return Ok(true);
                };
                let handled = crate::background::scope_background_submission(
                    session_key.to_string(),
                    incoming.platform.clone(),
                    incoming.chat_id.clone(),
                    self.handle_background_command(
                        incoming,
                        session_key,
                        &prompt,
                        false,
                        browser.cloned(),
                        generation,
                    ),
                )
                .await?;
                Ok(handled)
            }
            GatewayCommandResult::BtwTask { prompt } => {
                let Some(generation) = generation.as_ref() else {
                    return Ok(true);
                };
                let handled = crate::background::scope_background_submission(
                    session_key.to_string(),
                    incoming.platform.clone(),
                    incoming.chat_id.clone(),
                    self.handle_background_command(
                        incoming,
                        session_key,
                        &prompt,
                        true,
                        browser.cloned(),
                        generation,
                    ),
                )
                .await?;
                Ok(handled)
            }
            GatewayCommandResult::ToggleReasoning(_) => {
                let mut states = self.runtime_state.write().await;
                let state = states.entry(session_key.to_string()).or_default();
                state.reasoning = !state.reasoning;
                let reply = format!(
                    "🧠 推理过程显示：{}",
                    if state.reasoning { "已开启" } else { "已关闭" }
                );
                drop(states);
                self.persist_route_overrides_for_session(session_key).await;
                self.send_message(&incoming.platform, &incoming.chat_id, &reply, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::SwitchFast {
                service_tier,
                reply,
            } => {
                let mut states = self.runtime_state.write().await;
                states
                    .entry(session_key.to_string())
                    .or_default()
                    .service_tier = service_tier.clone();
                drop(states);
                self.persist_route_overrides_for_session(session_key).await;
                self.send_message(&incoming.platform, &incoming.chat_id, &reply, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::Retry => {
                let Some(generation) = generation.as_ref() else {
                    return Ok(true);
                };
                let Some(messages) = self
                    .session_manager
                    .update_turn_messages(session_key, generation, |messages| {
                        if messages
                            .last()
                            .is_some_and(|message| message.role == MessageRole::Assistant)
                        {
                            messages.pop();
                        }
                        messages.clone()
                    })
                    .await
                else {
                    return Ok(true);
                };
                if messages.is_empty() {
                    self.send_message(
                        &incoming.platform,
                        &incoming.chat_id,
                        "没有可重试的上一条消息。",
                        None,
                    )
                    .await?;
                    return Ok(true);
                }
                self.route_non_streaming(TurnDeliveryContext {
                    incoming,
                    messages,
                    native_images: Vec::new(),
                    session_key,
                    browser: browser.cloned(),
                    generation,
                    fence: None,
                })
                .await?;
                Ok(true)
            }
            GatewayCommandResult::Undo => {
                let Some(generation) = generation.as_ref() else {
                    return Ok(true);
                };
                let Some(removed) = self
                    .rewind_gateway_messages(session_key, generation, 1, |messages| {
                        crate::session::rewind_complete_user_turns(messages, 1).0
                    })
                    .await?
                else {
                    return Ok(true);
                };
                let reply = if removed == 0 {
                    "没有可撤销的消息。".to_string()
                } else {
                    format!("↩️ 已从当前会话移除 {} 条消息。", removed)
                };
                self.send_message(&incoming.platform, &incoming.chat_id, &reply, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::ListTools { filter } => {
                let suffix = match &filter {
                    Some(f) => format!("（筛选：`{}`）", f),
                    None => String::new(),
                };
                let text = format!(
                    "🔧 工具列表{}。\n已注册的 MCP 工具将在重载后于运行时解析。",
                    suffix
                );
                self.send_message(&incoming.platform, &incoming.chat_id, &text, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::EnableTool { name } => {
                self.send_message(
                    &incoming.platform,
                    &incoming.chat_id,
                    &format!("✅ 已启用工具：`{}`（将在下一轮对话生效）。", name),
                    None,
                )
                .await?;
                Ok(true)
            }
            GatewayCommandResult::DisableTool { name } => {
                self.send_message(
                    &incoming.platform,
                    &incoming.chat_id,
                    &format!("⛔ 已禁用工具：`{}`（将在下一轮对话生效）。", name),
                    None,
                )
                .await?;
                Ok(true)
            }
            GatewayCommandResult::ListSessions => {
                let text = if let Some(store) = self.session_store.read().await.clone() {
                    let current_id = self
                        .session_manager
                        .get_session(session_key)
                        .await
                        .map(|s| s.id);
                    let query = SessionListQuery {
                        platform: incoming.platform.clone(),
                        chat_id: incoming.chat_id.clone(),
                        user_id: incoming.user_id.clone(),
                        session_key: session_key.to_string(),
                        allow_all: false,
                        include_unnamed: true,
                        search_query: None,
                        limit: 20,
                    };
                    let rows = tokio::task::spawn_blocking(move || store.list_sessions(&query))
                        .await
                        .map_err(|e| GatewayError::Platform(format!("session list failed: {e}")))?
                        .map_err(GatewayError::Platform)?;
                    self.last_session_listing.write().await.insert(
                        session_key.to_string(),
                        rows.iter().map(|s| s.id.clone()).collect(),
                    );
                    Self::format_persisted_session_list(
                        "你的会话",
                        &rows,
                        current_id.as_deref(),
                        "使用 `/sessions <序号、键或ID>` 切换。",
                        "📚 暂未找到你的会话。",
                    )
                } else {
                    let sessions = self
                        .session_manager
                        .get_user_sessions(&incoming.user_id)
                        .await;
                    self.last_session_listing.write().await.insert(
                        session_key.to_string(),
                        sessions.iter().map(|s| s.id.clone()).collect(),
                    );
                    self.format_session_list("你的会话", &sessions)
                };
                self.send_message(&incoming.platform, &incoming.chat_id, &text, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::SearchSessions { query } => {
                let text = if let Some(store) = self.session_store.read().await.clone() {
                    let current_id = self
                        .session_manager
                        .get_session(session_key)
                        .await
                        .map(|s| s.id);
                    let list_query = SessionListQuery {
                        platform: incoming.platform.clone(),
                        chat_id: incoming.chat_id.clone(),
                        user_id: incoming.user_id.clone(),
                        session_key: session_key.to_string(),
                        allow_all: false,
                        include_unnamed: true,
                        search_query: Some(query.clone()),
                        limit: 10,
                    };
                    let rows =
                        tokio::task::spawn_blocking(move || store.list_sessions(&list_query))
                            .await
                            .map_err(|e| {
                                GatewayError::Platform(format!("session search failed: {e}"))
                            })?
                            .map_err(GatewayError::Platform)?;
                    self.last_session_listing.write().await.insert(
                        session_key.to_string(),
                        rows.iter().map(|s| s.id.clone()).collect(),
                    );
                    let empty_reply = format!("📚 未找到匹配 `{query}` 的会话。");
                    Self::format_persisted_session_list(
                        &format!("匹配 `{query}` 的会话"),
                        &rows,
                        current_id.as_deref(),
                        "使用 `/sessions <序号、键或ID>` 切换。",
                        &empty_reply,
                    )
                } else {
                    let sessions = self
                        .session_manager
                        .search_user_sessions(&incoming.user_id, &query, 10)
                        .await;
                    self.last_session_listing.write().await.insert(
                        session_key.to_string(),
                        sessions.iter().map(|s| s.id.clone()).collect(),
                    );
                    self.format_session_list(&format!("匹配 `{}` 的会话", query), &sessions)
                };
                self.send_message(&incoming.platform, &incoming.chat_id, &text, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::SwitchSession { session_id } => {
                let msg = if let Some(store) = self.session_store.read().await.clone() {
                    self.switch_to_persisted_session(
                        incoming,
                        session_key,
                        generation,
                        store,
                        &session_id,
                        false,
                        true,
                        false,
                    )
                    .await?
                } else {
                    self.switch_in_memory_session(
                        incoming,
                        session_key,
                        generation,
                        &session_id,
                        false,
                    )
                    .await?
                };
                self.send_message(&incoming.platform, &incoming.chat_id, &msg, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::Resume(action) => {
                let msg = self
                    .apply_resume_command(incoming, session_key, action, generation)
                    .await?;
                self.send_message(&incoming.platform, &incoming.chat_id, &msg, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::ShowBudget { new_budget } => {
                let mut states = self.runtime_state.write().await;
                let state = states.entry(session_key.to_string()).or_default();
                let msg = match new_budget {
                    Some(b) => {
                        state.budget = Some(b);
                        format!("💰 用量预算已设置为 {:.4}。", b)
                    }
                    None => match state.budget {
                        Some(b) => format!("💰 当前用量预算：{:.4}。", b),
                        None => "💰 尚未设置用量预算。请使用 `/budget <金额>` 设置。".to_string(),
                    },
                };
                drop(states);
                self.send_message(&incoming.platform, &incoming.chat_id, &msg, None)
                    .await?;
                Ok(true)
            }
            GatewayCommandResult::Noop => Ok(true),
        }
    }
}

#[cfg(all(test, any(coverage, feature = "coverage-gen")))]
#[path = "slash_command_methods_coverage_gen.rs"]
mod coverage_gen;

fn verify_learn_revision_match(
    store: &hermes_skills::SkillProposalStore,
    proposal_id: &str,
    actual_rev: &str,
    expected_revision: &str,
) -> Result<(), String> {
    let prefix = crate::commands::normalize_learn_revision(expected_revision).ok_or_else(|| {
        "⚠️ 修订版本无效：请提供完整 64 位修订哈希或至少 8 位十六进制修订前缀（可运行 `/learn show <提案ID>` 查看）。"
            .to_string()
    })?;
    if !actual_rev.starts_with(&prefix) {
        return Err(
            "⚠️ 提供的修订版本前缀与当前待审阅提案不匹配，请重新运行 `/learn show` 核对最新修订后再审批。"
                .to_string(),
        );
    }
    if prefix.len() < actual_rev.len() {
        let mut other_revisions = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let page = store
                .list_pending_page(100, cursor.as_deref())
                .map_err(|e| Gateway::format_proposal_error_zh(&e))?;
            for item in page.items {
                if item.proposal_id != proposal_id {
                    other_revisions.push(item.revision_sha256);
                }
            }
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        verify_learn_revision_unambiguous(actual_rev, &prefix, &other_revisions)?;
    }
    Ok(())
}

fn verify_learn_revision_unambiguous(
    actual_rev: &str,
    normalized_prefix: &str,
    other_pending_revisions: &[String],
) -> Result<(), String> {
    if normalized_prefix.len() < actual_rev.len()
        && other_pending_revisions
            .iter()
            .any(|other| other.starts_with(normalized_prefix))
    {
        return Err(
            "⚠️ 提供的修订版本前缀同时匹配多个待审阅提案，请提供更长前缀或完整 64 位修订哈希后再审批。"
                .to_string(),
        );
    }
    Ok(())
}

fn format_stop_continuation_outcome(outcome: &StopContinuationOutcome) -> String {
    if !outcome.pending_locked_ids.is_empty() {
        format!(
            "\n⏳ 仍有 {} 个后台子代理正在收尾并等待取消：{}。",
            outcome.pending_locked_ids.len(),
            outcome.pending_locked_ids.join(", ")
        )
    } else if outcome.had_error {
        "\n⚠️ 无法更新持久化后台子代理记录；若子代理仍在运行，请重试 /stop。".to_string()
    } else {
        String::new()
    }
}

#[cfg(test)]
#[path = "slash_command_stop_cancel_tests.rs"]
mod stop_cancel_tests;

#[cfg(test)]
mod learn_revision_tests {
    use super::*;

    #[test]
    fn ambiguous_prefix_is_rejected_while_longer_or_full_revision_succeeds() {
        let rev_a = format!("abcd123400{}", "a".repeat(54));
        let rev_b = format!("abcd1234ff{}", "b".repeat(54));
        let others = vec![rev_b];

        let err = verify_learn_revision_unambiguous(&rev_a, "abcd1234", &others).unwrap_err();
        assert!(err.contains("同时匹配多个待审阅提案"), "unexpected err: {err}");

        assert!(verify_learn_revision_unambiguous(&rev_a, "abcd123400", &others).is_ok());
        assert!(verify_learn_revision_unambiguous(&rev_a, &rev_a, &others).is_ok());
    }
}

fn resolve_provider_api_key(cfg: &LlmProviderConfig) -> Option<String> {
    if let Some(env) = cfg.api_key_env.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(v) = std::env::var(env) {
            let v = v.trim().to_string();
            if !v.is_empty() {
                return Some(v);
            }
        }
    }
    let raw = cfg.api_key.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(env) = raw.strip_prefix("${").and_then(|v| v.strip_suffix('}')) {
        return std::env::var(env.trim())
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
    }
    Some(raw.to_string())
}

fn parse_live_model_ids(value: &serde_json::Value) -> Vec<String> {
    let items = value
        .get("data")
        .and_then(|d| d.as_array())
        .or_else(|| value.as_array());
    let Some(items) = items else { return Vec::new() };
    let mut seen = HashSet::new();
    items
        .iter()
        .filter_map(|item| {
            item.get("id")
                .and_then(|id| id.as_str())
                .or_else(|| item.as_str())
        })
        .map(str::trim)
        .filter(|id| !id.is_empty() && seen.insert(id.to_ascii_lowercase()))
        .map(str::to_string)
        .collect()
}
