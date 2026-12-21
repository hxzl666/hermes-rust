impl PlatformAccessPolicy {
    fn has_allowlist(&self) -> bool {
        !self.allowed_users.is_empty() || !self.admin_users.is_empty()
    }

    fn has_any_access_configuration(&self) -> bool {
        self.has_allowlist()
            || !self.allowed_channels.is_empty()
            || !self.authorized_group_chats.is_empty()
            || !self.ignored_channels.is_empty()
    }

    fn fail_closed_default_warning(&self, platform: &str) -> Option<&'static str> {
        if !platform.eq_ignore_ascii_case("discord")
            || self.group_mode != GroupAccessMode::Allowlist
            || self.has_any_access_configuration()
        {
            return None;
        }

        Some(
            "Discord messages are being denied because no allowlist is configured. Set \
             DISCORD_ALLOWED_USERS, DISCORD_ALLOWED_ROLES, or DISCORD_ALLOWED_CHANNELS, \
             or set DISCORD_ALLOW_ALL_USERS=true for open access.",
        )
    }

    fn user_matches_any(user_id: &str, set: &HashSet<String>) -> bool {
        let candidate = user_id.trim();
        if candidate.is_empty() {
            return false;
        }
        let candidate_no_at = candidate.strip_prefix('@').unwrap_or(candidate);
        set.iter().any(|entry| {
            let allowed = entry.trim();
            if allowed.is_empty() {
                return false;
            }
            if allowed == "*" {
                return true;
            }
            let allowed_no_at = allowed.strip_prefix('@').unwrap_or(allowed);
            allowed.eq_ignore_ascii_case(candidate)
                || allowed.eq_ignore_ascii_case(candidate_no_at)
                || allowed_no_at.eq_ignore_ascii_case(candidate)
                || allowed_no_at.eq_ignore_ascii_case(candidate_no_at)
        })
    }

    pub fn is_user_allowed(&self, user_id: &str) -> bool {
        Self::user_matches_any(user_id, &self.admin_users)
            || Self::user_matches_any(user_id, &self.allowed_users)
    }

    fn channel_matches_any(channel_id: &str, set: &HashSet<String>) -> bool {
        let candidate = channel_id.trim();
        if candidate.is_empty() {
            return false;
        }
        set.iter().any(|entry| {
            let allowed = entry.trim();
            allowed == "*" || allowed.eq_ignore_ascii_case(candidate)
        })
    }

    fn is_channel_allowed(&self, channel_id: &str) -> bool {
        self.allowed_channels.is_empty()
            || Self::channel_matches_any(channel_id, &self.allowed_channels)
    }

    fn is_channel_ignored(&self, channel_id: &str) -> bool {
        Self::channel_matches_any(channel_id, &self.ignored_channels)
    }

    pub fn is_group_chat_authorized(&self, channel_id: &str) -> bool {
        Self::channel_matches_any(channel_id, &self.authorized_group_chats)
    }

    /// Returns true when `user_id` is listed as an admin for the active chat scope
    /// (`dm_slash_admin_users` in DMs, `group_slash_admin_users` in groups) or
    /// platform-wide `admin_users`.
    pub fn is_scope_slash_admin(&self, user_id: &str, is_dm: bool) -> bool {
        let scope_admins = if is_dm {
            &self.dm_slash_admin_users
        } else {
            &self.group_slash_admin_users
        };
        Self::user_matches_any(user_id, scope_admins)
            || Self::user_matches_any(user_id, &self.admin_users)
    }

    /// Enforces scope slash-admin gating (`dm_slash_admin_users` / `group_slash_admin_users`,
    /// `admin_users`, and `*_user_allowed_commands`). Returns `Some(chinese_denial)` when the
    /// caller is not allowed to run `command_text`, or `None` when allowed.
    pub fn slash_command_denial_reason(
        &self,
        user_id: &str,
        is_dm: bool,
        command_text: &str,
    ) -> Option<String> {
        if crate::commands::is_pre_gate_status_command(Some(command_text)) {
            return None;
        }
        let scope_admins = if is_dm {
            &self.dm_slash_admin_users
        } else {
            &self.group_slash_admin_users
        };
        if scope_admins.is_empty()
            || Self::user_matches_any(user_id, scope_admins)
            || Self::user_matches_any(user_id, &self.admin_users)
            || crate::commands::is_always_allowed_floor_command(Some(command_text))
        {
            return None;
        }
        let canonical = crate::commands::canonical_command_name(command_text);
        if matches!(canonical.as_deref(), Some("approve" | "deny")) {
            return None;
        }
        let allowed_cmds = if is_dm {
            &self.dm_user_allowed_commands
        } else {
            &self.group_user_allowed_commands
        };
        let explicitly_allowed = canonical.as_deref().is_some_and(|c| {
            let hyphen = c.replace('_', "-");
            allowed_cmds.iter().any(|entry| {
                let norm = entry.trim().trim_start_matches('/').to_ascii_lowercase();
                norm == c || norm == hyphen
            })
        });
        if explicitly_allowed {
            return None;
        }
        let display_cmd = canonical.as_deref().unwrap_or("command");
        Some(format!(
            "🚫 当前账号无权执行 /{display_cmd}，仅管理员可用。"
        ))
    }

    fn allows_sender_without_user_allowlist(
        &self,
        incoming: &IncomingMessage,
        sender: IncomingSender,
    ) -> bool {
        incoming.platform.eq_ignore_ascii_case("discord")
            && sender.is_bot
            && self.bot_sender_bypasses_allowlist
    }
}
