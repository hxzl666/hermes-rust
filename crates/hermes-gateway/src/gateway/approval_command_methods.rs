// Gateway approval prompt delivery and `/approve` / `/deny` command execution (W4 / B-1 P0 #1..#4).
//
// Official references (read-only):
// - `official/gateway/slash_commands.py::_handle_approve_command`, `_handle_deny_command`
// - `official/gateway/approval_actor.py::answerable_request_ids`, `may_answer`
// - `official/gateway/run_turn_runner.py::_approval_notify_sync`

enum ApprovalSlashRoute {
    NotApprovalCommand,
    Handled,
    /// Non-blocking `/approve [session|always]` ready to claim the session fence and retry.
    RetryApproved {
        request_id: u64,
        choice: hermes_tools::approval::ApprovalChoice,
        generation: SessionGeneration,
    },
}

pub(crate) fn format_approval_refusal_zh(
    refusal: &hermes_tools::gateway_approval::ApprovalRefusal,
) -> String {
    use hermes_tools::gateway_approval::ApprovalRefusal;
    match refusal {
        ApprovalRefusal::NotRequester(requester) => {
            format!("只有发起该命令的用户（{requester}）可以批准或拒绝。")
        }
        ApprovalRefusal::AdminsOnly => {
            "仅管理员或指定审批人可以处理此审批请求。".to_string()
        }
        ApprovalRefusal::AdminOnlyCommand(cmd) => format!("仅管理员可执行 /{cmd}。"),
    }
}

fn format_approval_command_confirmation(
    choice: hermes_tools::approval::ApprovalChoice,
    count: usize,
    reason: Option<&str>,
) -> String {
    use hermes_tools::approval::ApprovalChoice;
    match choice {
        ApprovalChoice::Deny => match (count, reason.map(str::trim).filter(|s| !s.is_empty())) {
            (1, Some(reason)) => format!("⛔ 已拒绝。原因已转告智能体：{reason}"),
            (n, Some(reason)) => format!("⛔ 已拒绝 {n} 条待审批命令。原因：{reason}"),
            (1, None) => "⛔ 已拒绝，该命令不会执行。".to_string(),
            (n, None) => format!("⛔ 已拒绝 {n} 条待审批命令。"),
        },
        ApprovalChoice::Once => {
            if count == 1 {
                "✅ 已批准（本次）。正在继续执行命令。".to_string()
            } else {
                format!("✅ 已批准 {count} 条待审批命令（本次）。")
            }
        }
        ApprovalChoice::Session => {
            if count == 1 {
                "✅ 已在本会话内批准。正在继续执行命令。".to_string()
            } else {
                format!("✅ 已在本会话内批准 {count} 条待审批命令。")
            }
        }
        ApprovalChoice::Always => {
            if count == 1 {
                "✅ 已永久批准（始终允许）。正在继续执行命令。".to_string()
            } else {
                format!("✅ 已永久批准 {count} 条待审批命令（始终允许）。")
            }
        }
    }
}

fn format_plain_text_approval_fallback(
    prompt: &hermes_tools::gateway_approval::PendingApprovalPrompt,
    deny_only: bool,
) -> String {
    let command = hermes_tools::approval::redact_approval_command(&prompt.command);
    let description = hermes_tools::approval::redact_approval_command(&prompt.description);
    if deny_only {
        let preview: String = command.chars().take(1500).collect();
        format!(
            "需要审批命令执行。\n命令（已截断，共 {total} 字符 — 无法完整原样展示，因此仅支持 /deny 拒绝）：\n{preview}...\n拦截原因：{description}\n请回复 /deny [原因]。",
            total = command.chars().count(),
        )
    } else {
        format!(
            "需要审批命令执行。\n命令：\n```\n{command}\n```\n拦截原因：{description}\n请回复 /approve [session|always] 允许执行，或回复 /deny [原因] 拒绝。",
        )
    }
}

impl Gateway {
    /// Returns true when a live interactive approval card channel (e.g. Telegram
    /// inline keyboard) is registered for `platform` on this gateway.
    pub fn has_interactive_approval_card_surface(&self, platform: &str) -> bool {
        #[cfg(feature = "telegram")]
        {
            if platform.eq_ignore_ascii_case("telegram") {
                return crate::platforms::telegram::has_gateway_telegram_card_channel(
                    self as *const Gateway as usize,
                );
            }
        }
        let _ = platform;
        false
    }

    /// Configured admin user IDs for `platform` from the gateway's platform access policy.
    pub async fn approval_admin_user_ids(&self, platform: &str) -> Vec<String> {
        let Some(policy) = self.platform_access_policy(platform).await else {
            return Vec::new();
        };
        let mut admins: Vec<String> = policy.admin_users.into_iter().collect();
        admins.sort();
        admins
    }

    /// Configured admin user IDs for `platform` in the given chat scope (`is_dm`),
    /// merging platform-wide `admin_users` with scope-specific `allow_admin_from` (DM)
    /// or `group_allow_admin_from` (group) without leaking admins across scopes.
    pub async fn approval_admin_user_ids_for_chat(
        &self,
        platform: &str,
        is_dm: bool,
    ) -> Vec<String> {
        let Some(policy) = self.platform_access_policy(platform).await else {
            return Vec::new();
        };
        let mut admins: HashSet<String> = policy.admin_users;
        if is_dm {
            admins.extend(policy.dm_slash_admin_users);
        } else {
            admins.extend(policy.group_slash_admin_users);
        }
        let mut list: Vec<String> = admins.into_iter().collect();
        list.sort();
        list
    }

    /// Deliver an approval prompt via the platform's native inline card when available,
    /// falling back to a plain-text non-conversational prompt otherwise (B-1 P0 #1).
    pub async fn deliver_approval_prompt(
        &self,
        platform: &str,
        chat_id: &str,
        prompt: &hermes_tools::gateway_approval::PendingApprovalPrompt,
        thread_id: Option<&str>,
    ) -> bool {
        let is_dm = match prompt.authority.chat_type.trim().to_ascii_lowercase().as_str() {
            "group" | "supergroup" | "channel" => false,
            "private" | "dm" | "direct" => true,
            _ => !chat_id
                .split(':')
                .next()
                .and_then(|raw| raw.trim().parse::<i64>().ok())
                .is_some_and(|id| id < 0),
        };
        let admin_ids = self.approval_admin_user_ids_for_chat(platform, is_dm).await;
        let mut enriched_prompt = prompt.clone();
        if !admin_ids.is_empty() {
            enriched_prompt.authority = enriched_prompt.authority.with_extra_admins(&admin_ids);
        }

        #[cfg(feature = "telegram")]
        if platform.eq_ignore_ascii_case("telegram") {
            let thread_id_i64 = thread_id.and_then(|t| t.trim().parse::<i64>().ok());
            if let Some(true) = crate::platforms::telegram::try_send_gateway_telegram_approval_card(
                self as *const Gateway as usize,
                chat_id.to_string(),
                enriched_prompt.clone(),
                thread_id_i64,
            )
            .await
            {
                return true;
            }
        }

        let deny_only = enriched_prompt.command.chars().count() > 3000
            || enriched_prompt.command.contains("```");
        hermes_tools::gateway_approval::set_deny_only(
            &enriched_prompt.session_key,
            &enriched_prompt.request_id,
            deny_only,
        );
        let fallback = format_plain_text_approval_fallback(&enriched_prompt, deny_only);
        match self
            .send_non_conversational_threaded(platform, chat_id, &fallback, thread_id)
            .await
        {
            Ok(()) => true,
            Err(err) => {
                warn!("Failed to send fallback command approval request: {}", err);
                false
            }
        }
    }

    async fn approval_sender_passes_policy(
        &self,
        incoming: &IncomingMessage,
        sender: IncomingSender,
    ) -> bool {
        if let Some(policy) = self.platform_access_policy(&incoming.platform).await {
            let source_authorized = {
                let dm_manager = self.dm_manager.read().await;
                dm_manager.is_authorized_source(
                    &incoming.platform,
                    &incoming.user_id,
                    &incoming.chat_id,
                    incoming.is_dm,
                )
            };
            let bypasses =
                source_authorized || policy.allows_sender_without_user_allowlist(incoming, sender);
            if !incoming.is_dm {
                if policy.is_channel_ignored(&incoming.chat_id)
                    || !policy.is_channel_allowed(&incoming.chat_id)
                {
                    return false;
                }
                match policy.group_mode {
                    GroupAccessMode::Disabled => return false,
                    GroupAccessMode::Allowlist => {
                        if !bypasses
                            && !policy.is_user_allowed(&incoming.user_id)
                            && !policy.is_group_chat_authorized(&incoming.chat_id)
                        {
                            return false;
                        }
                    }
                    GroupAccessMode::Open => {}
                }
            }
            if policy.slash_requires_allowlist
                && policy.has_allowlist()
                && !bypasses
                && !policy.is_user_allowed(&incoming.user_id)
            {
                return false;
            }
        }
        if incoming.is_dm {
            let dm_manager = self.dm_manager.read().await;
            if !dm_manager.is_authorized_source(
                &incoming.platform,
                &incoming.user_id,
                &incoming.chat_id,
                true,
            ) {
                return false;
            }
        }
        true
    }

    /// Unified `/approve` and `/deny` resolution used by both the live pre-hook
    /// (`try_handle_approval_slash_command`) and direct `execute_slash_command` dispatch.
    async fn execute_approval_resolution(
        &self,
        incoming: &IncomingMessage,
        session_key: &str,
        generation: Option<SessionGeneration>,
        choice: hermes_tools::approval::ApprovalChoice,
        resolve_all: bool,
        reason: Option<String>,
    ) -> Result<SlashCommandOutcome, GatewayError> {
        use hermes_tools::approval;
        use hermes_tools::gateway_approval::{self, CommandResolution};

        let admin_ids = self
            .approval_admin_user_ids_for_chat(&incoming.platform, incoming.is_dm)
            .await;
        let resolved = self
            .session_manager
            .with_current_generation(session_key, generation.clone(), || {
                gateway_approval::resolve_command(
                    session_key,
                    &incoming.user_id,
                    choice,
                    resolve_all,
                    reason.clone(),
                    &admin_ids,
                    true,
                )
            })
            .await;
        let Some(command_resolution) = resolved else {
            self.send_message_threaded(
                &incoming.platform,
                &incoming.chat_id,
                "当前对话已变更，请先核对待确认命令再回复。",
                None,
                Self::reply_thread_id(incoming),
            )
            .await?;
            return Ok(SlashCommandOutcome::Handled);
        };
        let reply = match command_resolution {
            CommandResolution::ResolvedBlocking {
                choice,
                count,
                reason,
            } => format_approval_command_confirmation(choice, count, reason.as_deref()),
            CommandResolution::DeniedNonBlocking { count, reason } => {
                format_approval_command_confirmation(
                    approval::ApprovalChoice::Deny,
                    count,
                    reason.as_deref(),
                )
            }
            CommandResolution::DenyOnly { count } => {
                let notice = "该命令因过长被截断，无法完整展示，因此仅支持 /deny 拒绝。";
                if count > 1 {
                    format!("⛔ (0/{count}) — {notice}")
                } else {
                    format!("⛔ {notice}")
                }
            }
            CommandResolution::Unauthorized(refusal) => format_approval_refusal_zh(&refusal),
            CommandResolution::ReadyForRetry { request_id, choice } => {
                return Ok(SlashCommandOutcome::ApproveAndRetry { request_id, choice });
            }
            CommandResolution::NothingPending => {
                let legacy_count = self
                    .session_manager
                    .with_current_generation(session_key, generation, || {
                        if approval::has_blocking_approval(session_key) {
                            approval::resolve_gateway_approval(session_key, choice, resolve_all)
                        } else {
                            0
                        }
                    })
                    .await
                    .unwrap_or(0);
                if legacy_count > 0 {
                    format_approval_command_confirmation(choice, legacy_count, reason.as_deref())
                } else {
                    "当前聊天没有等待批准的命令。".to_string()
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
        Ok(SlashCommandOutcome::Handled)
    }

    async fn try_handle_approval_slash_command(
        &self,
        incoming: &IncomingMessage,
        sender: IncomingSender,
    ) -> Result<ApprovalSlashRoute, GatewayError> {
        use approval_commands::{
            parse_approval_command_text, split_approval_slash_invocation, ParsedApprovalCommand,
        };
        use hermes_tools::{approval, gateway_approval};

        if split_approval_slash_invocation(&incoming.text).is_none() {
            return Ok(ApprovalSlashRoute::NotApprovalCommand);
        }
        if self
            .config
            .quick_commands
            .contains_key(&Self::quick_command_key(&incoming.text))
        {
            return Ok(ApprovalSlashRoute::NotApprovalCommand);
        }
        if !self.approval_sender_passes_policy(incoming, sender).await {
            return Ok(ApprovalSlashRoute::NotApprovalCommand);
        }

        let session_key = self.session_manager.compose_session_key(
            &incoming.platform,
            &incoming.chat_id,
            &incoming.user_id,
        );
        let has_pending = gateway_approval::has_pending(&session_key)
            || approval::has_blocking_approval(&session_key);

        let Some(ParsedApprovalCommand::Resolve {
            choice,
            resolve_all,
            reason,
        }) = parse_approval_command_text(&incoming.text, has_pending)
        else {
            return Ok(ApprovalSlashRoute::NotApprovalCommand);
        };

        let admission = self
            .admit_session_with_lifecycle(incoming, &session_key)
            .await?;
        self.emit_slash_command_hook(incoming, &session_key, &incoming.text, None)
            .await;

        match self
            .execute_approval_resolution(
                incoming,
                &session_key,
                Some(admission.generation.clone()),
                choice,
                resolve_all,
                reason,
            )
            .await?
        {
            SlashCommandOutcome::ApproveAndRetry { request_id, choice } => {
                Ok(ApprovalSlashRoute::RetryApproved {
                    request_id,
                    choice,
                    generation: admission.generation,
                })
            }
            SlashCommandOutcome::Handled | SlashCommandOutcome::ForwardToAgent { .. } => {
                Ok(ApprovalSlashRoute::Handled)
            }
        }
    }

    async fn execute_non_blocking_approval_retry(
        &self,
        incoming: &IncomingMessage,
        sender: IncomingSender,
        request_id: u64,
        choice: hermes_tools::approval::ApprovalChoice,
        observed_generation: SessionGeneration,
        drain: &mut DrainState,
    ) -> Result<(), GatewayError> {
        let session_key = self.session_manager.compose_session_key(
            &incoming.platform,
            &incoming.chat_id,
            &incoming.user_id,
        );
        let admission = self
            .admit_session_with_lifecycle(incoming, &session_key)
            .await?;
        let mut turn_guard = self
            .claim_exclusive_approval_turn(&session_key, &mut drain.owned_permit)
            .await;
        let admin_ids = self
            .approval_admin_user_ids_for_chat(&incoming.platform, incoming.is_dm)
            .await;
        let resolution = self
            .session_manager
            .with_current_generation(&session_key, Some(observed_generation), || {
                hermes_tools::gateway_approval::approve_request_with_admins(
                    &session_key,
                    &incoming.user_id,
                    request_id,
                    choice,
                    &admin_ids,
                )
            })
            .await;
        if let Some(reply) = Self::approval_rejection_reply(resolution) {
            let permit = turn_guard.complete(ProcessingOutcome::Cancelled).await;
            let _ = drain.owned_permit.get_or_insert(permit);
            self.send_message_threaded(
                &incoming.platform,
                &incoming.chat_id,
                reply,
                None,
                Self::reply_thread_id(incoming),
            )
            .await?;
            return Ok(());
        }
        turn_guard.mark_approval_granted(
            Arc::clone(&self.session_manager),
            admission.generation.clone(),
        );
        let retry_text = hermes_tools::gateway_approval::APPROVED_RETRY_MESSAGE;
        let Some(messages) = self
            .session_manager
            .update_turn_messages(&session_key, &admission.generation, |messages| {
                messages.push(Message::user(retry_text));
                messages.clone()
            })
            .await
        else {
            let permit = turn_guard.complete(ProcessingOutcome::Cancelled).await;
            let _ = drain.owned_permit.get_or_insert(permit);
            return Ok(());
        };
        let _ = sender;
        let turn = TurnDeliveryContext {
            incoming,
            session_key: &session_key,
            generation: &admission.generation,
            messages,
            native_images: Vec::new(),
            browser: admission.browser,
            fence: Some(turn_guard.permit_lease()),
        };
        let result = self.deliver_fenced_turn(turn, &mut turn_guard).await;
        let permit = turn_guard
            .complete(if result.is_ok() {
                ProcessingOutcome::Success
            } else {
                ProcessingOutcome::Failure
            })
            .await;
        let _ = drain.owned_permit.get_or_insert(permit);
        result
    }
}
