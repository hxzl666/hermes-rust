const TELEGRAM_BOT_COMMAND_NAME_MAX: usize = 32;
const TELEGRAM_SKILL_DESCRIPTION_MAX: usize = 40;
const TELEGRAM_MENU_SCOPES: &[&str] = &["default", "all_private_chats", "all_group_chats"];

#[derive(Debug, Clone, PartialEq, Eq)]
struct DynamicMenuEntry {
    name: String,
    description: String,
    is_skill: bool,
    args_hint: Option<String>,
}

impl TelegramAdapter {
    pub fn new(config: TelegramConfig) -> Result<Self, GatewayError> {
        Self::validate_webhook_secret(&config)?;

        let base = BasePlatformAdapter::new(&config.token).with_proxy(config.proxy.clone());

        base.validate_token()?;

        let client = Self::build_client(&base, &config.fallback_ips)?;
        let api_base = format!("https://api.telegram.org/bot{}", config.token);

        Ok(Self {
            base,
            config,
            client,
            api_base,
            poll_offset: AtomicI64::new(0),
            stop_signal: Arc::new(Notify::new()),
            backoff_ms: AtomicU64::new(0),
            consecutive_errors: AtomicU64::new(0),
            status_message_ids: Mutex::new(HashMap::new()),
            approval_state: Mutex::new(HashMap::new()),
            approval_counter: AtomicU64::new(1),
            model_picker_state: Mutex::new(HashMap::new()),
            model_picker_counter: AtomicU64::new(1),
            learn_review_state: Mutex::new(HashMap::new()),
            learn_review_counter: AtomicU64::new(1),
            rich_send_disabled: Mutex::new(false),
            topic_bindings: Mutex::new(TelegramTopicBindingStore::default()),
        })
    }

    /// Get a reference to the configuration.
    pub fn config(&self) -> &TelegramConfig {
        &self.config
    }

    pub fn bind_dm_topic(
        &self,
        chat_id: impl Into<String>,
        thread_id: impl Into<String>,
        session_id: impl Into<String>,
        user_id: impl Into<String>,
        title: Option<String>,
        operator_declared: bool,
    ) {
        if let Ok(mut store) = self.topic_bindings.lock() {
            store.bind(
                chat_id,
                thread_id,
                session_id,
                user_id,
                title,
                operator_declared,
            );
        }
    }

    pub fn dm_topic_binding(&self, chat_id: &str, thread_id: &str) -> Option<TelegramTopicBinding> {
        self.topic_bindings
            .lock()
            .ok()
            .and_then(|store| store.get(chat_id, thread_id).cloned())
    }

    pub fn prune_stale_dm_topic_binding(&self, chat_id: &str, thread_id: &str) -> bool {
        self.topic_bindings
            .lock()
            .map(|mut store| store.remove(chat_id, thread_id))
            .unwrap_or(false)
    }

    fn split_gateway_chat_thread(chat_id: &str) -> (&str, Option<i64>) {
        let Some((base_chat_id, thread_id)) = chat_id.rsplit_once(':') else {
            return (chat_id, None);
        };
        if base_chat_id.trim().is_empty() || thread_id.trim().is_empty() {
            return (chat_id, None);
        }
        if !Self::is_threadable_chat_id(base_chat_id) {
            return (chat_id, None);
        }
        match thread_id.parse::<i64>() {
            Ok(0) | Err(_) => (chat_id, None),
            Ok(thread_id) => (base_chat_id, Some(thread_id)),
        }
    }

    fn is_threadable_chat_id(chat_id: &str) -> bool {
        let chat_id = chat_id.trim();
        if chat_id.parse::<i64>().is_ok() {
            return true;
        }
        let Some(username) = chat_id.strip_prefix('@') else {
            return false;
        };
        !username.is_empty()
            && username
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    }

    fn build_client(
        base: &BasePlatformAdapter,
        fallback_ips: &[String],
    ) -> Result<Client, GatewayError> {
        let valid_fallbacks = Self::fallback_socket_addrs(fallback_ips);
        if valid_fallbacks.is_empty() {
            return base.build_client();
        }

        crate::adapter::build(
            base.proxied_client_builder()?
                .resolve_to_addrs(TELEGRAM_API_HOST, &valid_fallbacks),
        )
    }

    pub fn fallback_socket_addrs(raw_ips: &[String]) -> Vec<SocketAddr> {
        let mut seen = HashSet::new();
        raw_ips
            .iter()
            .flat_map(|entry| entry.split(','))
            .filter_map(|entry| {
                let trimmed = entry.trim();
                if trimmed.is_empty() {
                    return None;
                }
                let ip = trimmed.parse::<IpAddr>().ok()?;
                if !seen.insert(ip) {
                    return None;
                }
                Some(SocketAddr::new(ip, 0))
            })
            .collect()
    }

    fn validate_webhook_secret(config: &TelegramConfig) -> Result<(), GatewayError> {
        let webhook_url = config.webhook_url.as_deref().map(str::trim);
        let webhook_enabled = webhook_url.filter(|s| !s.is_empty()).is_some() || !config.polling;
        if !webhook_enabled {
            return Ok(());
        }

        let has_secret = config
            .webhook_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some();
        if has_secret {
            return Ok(());
        }

        Err(GatewayError::Auth(
            "Telegram webhook mode requires TELEGRAM_WEBHOOK_SECRET / webhook_secret; \
             generate one with `openssl rand -hex 32` and set it before enabling webhooks \
             (GHSA-3vpc-7q5r-276h)"
                .to_string(),
        ))
    }

    pub fn reply_to_mode(&self) -> TelegramReplyToMode {
        TelegramReplyToMode::parse(Some(&self.config.reply_to_mode))
    }

    pub fn should_thread_reply(
        &self,
        reply_to_message_id: Option<i64>,
        chunk_index: usize,
    ) -> bool {
        reply_to_message_id.is_some() && self.reply_to_mode().references_chunk(chunk_index)
    }

    fn sanitize_bot_command_name_unclamped(raw: &str) -> Option<String> {
        crate::commands::sanitize_telegram_command_name_unclamped(raw)
    }

    fn sanitize_bot_command_name(raw: &str) -> Option<String> {
        crate::commands::sanitize_telegram_command_name(raw)
    }

    fn normalize_telegram_description(raw: &str) -> String {
        raw.replace(
            ['\u{2012}', '\u{2013}', '\u{2014}', '\u{2015}', '\u{2212}'],
            "-",
        )
        .trim()
        .to_string()
    }

    fn truncate_telegram_description(raw: &str, limit: usize) -> String {
        let normalized = Self::normalize_telegram_description(raw);
        let char_count = normalized.chars().count();
        if char_count <= limit {
            return normalized;
        }
        if limit > 3 {
            let prefix: String = normalized.chars().take(limit - 3).collect();
            format!("{prefix}...")
        } else {
            normalized.chars().take(limit).collect()
        }
    }

    fn command_menu_limit(&self) -> usize {
        self.config
            .command_menu_max_commands
            .clamp(1, TELEGRAM_BOT_COMMAND_API_MAX)
    }

    fn default_command_menu_priority() -> Vec<String> {
        // Filter dead entries (`commands`, `platform`) and demote `start` out of default priority,
        // leading with `help` and including `btw` to match official `_TELEGRAM_MENU_PRIORITY`.
        let mut ordered = vec!["help".to_string()];
        for name in TELEGRAM_COMMAND_MENU_PRIORITY {
            let Some(sanitized) = Self::sanitize_bot_command_name(name) else {
                continue;
            };
            if matches!(sanitized.as_str(), "start" | "commands" | "platform") {
                continue;
            }
            ordered.push(sanitized);
        }
        ordered.push("btw".to_string());
        let mut seen = HashSet::new();
        ordered.retain(|name| seen.insert(name.clone()));
        ordered
    }

    fn configured_command_menu_priority(&self) -> Vec<String> {
        let mut out = self
            .config
            .command_menu_priority
            .iter()
            .filter_map(|name| Self::sanitize_bot_command_name_unclamped(name))
            .collect::<Vec<_>>();
        let mut seen = HashSet::new();
        out.retain(|name| seen.insert(name.clone()));
        out
    }

    fn verbose_command_menu_enabled() -> bool {
        hermes_config::load_config(None)
            .ok()
            .is_some_and(|cfg| cfg.display.tool_progress_command_enabled())
    }

    fn default_bundles_dir() -> std::path::PathBuf {
        hermes_tools::skill_commands::default_skill_bundles_dir()
    }

    fn default_plugins_dir() -> std::path::PathBuf {
        hermes_config::hermes_home().join("plugins")
    }

    fn telegram_skill_resolver_config(
        roots: Vec<std::path::PathBuf>,
        enabled: Vec<String>,
        disabled: Vec<String>,
    ) -> hermes_tools::skill_commands::SkillCommandResolverConfig {
        hermes_tools::skill_commands::SkillCommandResolverConfig {
            roots,
            enabled,
            disabled,
            platform: Some("telegram".to_string()),
        }
    }

    fn collect_installed_plugin_menu_entries(
        _plugins_dir: &std::path::Path,
    ) -> Vec<DynamicMenuEntry> {
        // Reformed Agent runs a Rust-only runtime with Python plugin command dispatch disabled;
        // do not advertise unroutable `plugin.yaml` commands in Telegram's `setMyCommands` menu
        // where tapping them would otherwise reply with "未知命令".
        Vec::new()
    }

    fn collect_installed_bundle_menu_entries(
        bundles_dir: &std::path::Path,
    ) -> Vec<DynamicMenuEntry> {
        let mut entries = Vec::new();
        for bundle in hermes_tools::skill_commands::discover_installed_skill_bundles(
            bundles_dir,
            Some("telegram"),
        ) {
            // A bundle whose sanitized name exceeds Telegram's 32-char limit cannot
            // dispatch under a clamped/renamed slug; advertise only exact-slug bundles
            // (matching official `hermes_cli/commands_platforms.py`).
            let Some(sanitized) = Self::sanitize_bot_command_name_unclamped(&bundle.slug) else {
                continue;
            };
            if sanitized.len() > TELEGRAM_BOT_COMMAND_NAME_MAX {
                continue;
            }
            let description = if let Some(zh) = lookup_known_skill_description_zh(&bundle.slug) {
                zh.to_string()
            } else if bundle.description.trim().is_empty() {
                format!("加载 {} 个技能", bundle.skills.len())
            } else {
                bundle.description
            };
            entries.push(DynamicMenuEntry {
                name: bundle.slug,
                description,
                is_skill: true,
                args_hint: None,
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries
    }

    fn collect_installed_skill_menu_entries_with_config(
        config: &hermes_tools::skill_commands::SkillCommandResolverConfig,
    ) -> Vec<DynamicMenuEntry> {
        let snapshot = hermes_tools::skill_commands::installed_skill_slash_command_snapshot(config);
        let mut entries = snapshot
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
                    entry.skill_name.clone()
                } else {
                    slug.to_string()
                };
                let description = localize_skill_menu_description(
                    &raw_name,
                    Some(&entry.skill_name),
                    &entry.description,
                );
                DynamicMenuEntry {
                    name: raw_name,
                    description,
                    is_skill: true,
                    args_hint: None,
                }
            })
            .collect::<Vec<_>>();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries
    }

    fn collect_dynamic_menu_entries_in(
        skill_config: &hermes_tools::skill_commands::SkillCommandResolverConfig,
        bundles_dir: &std::path::Path,
        plugins_dir: &std::path::Path,
    ) -> Vec<DynamicMenuEntry> {
        let mut entries = Self::collect_installed_plugin_menu_entries(plugins_dir);
        entries.extend(Self::collect_installed_bundle_menu_entries(bundles_dir));
        entries.extend(Self::collect_installed_skill_menu_entries_with_config(
            skill_config,
        ));
        entries
    }

    fn collect_dynamic_menu_entries() -> Vec<DynamicMenuEntry> {
        let (enabled, disabled) = hermes_config::load_config(None)
            .map(|cfg| (cfg.skills.enabled, cfg.skills.disabled))
            .unwrap_or_default();
        let skill_config = Self::telegram_skill_resolver_config(
            hermes_tools::skill_commands::default_skill_roots(),
            enabled,
            disabled,
        );
        let bundles_dir = Self::default_bundles_dir();
        let plugins_dir = Self::default_plugins_dir();
        Self::collect_dynamic_menu_entries_in(&skill_config, &bundles_dir, &plugins_dir)
    }

    fn clamp_dynamic_menu_entries(
        entries: Vec<DynamicMenuEntry>,
        reserved: &mut HashSet<String>,
    ) -> Vec<(String, String, String)> {
        let mut clamped = Vec::new();
        for entry in entries {
            if !entry.is_skill
                && entry
                    .args_hint
                    .as_deref()
                    .is_some_and(|hint| hint.trim_start().starts_with('<'))
            {
                continue;
            }
            let Some(raw_name) = Self::sanitize_bot_command_name_unclamped(&entry.name) else {
                continue;
            };
            let localized_desc = if entry.is_skill {
                localize_skill_menu_description(&raw_name, None, &entry.description)
            } else {
                entry.description
            };
            let desc = Self::truncate_telegram_description(
                &localized_desc,
                if entry.is_skill {
                    TELEGRAM_SKILL_DESCRIPTION_MAX
                } else {
                    256
                },
            );
            let Some(final_name) =
                crate::commands::clamp_telegram_menu_command_name(&raw_name, reserved)
            else {
                continue;
            };
            clamped.push((final_name, desc, raw_name));
        }
        clamped
    }

    fn build_command_menu_with_dynamic_entries(
        &self,
        dynamic_entries: Vec<DynamicMenuEntry>,
        verbose_command_enabled: bool,
    ) -> (Vec<TelegramBotCommand>, usize) {
        if !self.config.command_menu_enabled {
            return (Vec::new(), 0);
        }

        let mut reserved = HashSet::new();
        for retired in crate::commands::retired_command_names() {
            if let Some(name) = Self::sanitize_bot_command_name(retired) {
                reserved.insert(name);
            }
        }

        let mut candidates: Vec<(String, String, bool, String)> = Vec::new();
        for info in all_commands() {
            for alias in info.aliases {
                if let Some(sanitized_alias) = Self::sanitize_bot_command_name(alias) {
                    reserved.insert(sanitized_alias);
                }
            }
            if matches!(
                crate::commands::command_config_gate(info.name),
                Some("display.tool_progress_command")
            ) && !verbose_command_enabled
            {
                if let Some(gated) = Self::sanitize_bot_command_name(info.name) {
                    reserved.insert(gated);
                }
                continue;
            }
            let Some(command) = Self::sanitize_bot_command_name(info.name) else {
                continue;
            };
            let clamped = if command.len() > TELEGRAM_BOT_COMMAND_NAME_MAX {
                command[..TELEGRAM_BOT_COMMAND_NAME_MAX].to_string()
            } else {
                command.clone()
            };
            if !reserved.insert(clamped.clone()) {
                continue;
            }
            let description = Self::truncate_telegram_description(info.description, 256);
            candidates.push((clamped, description, true, command));
        }

        for (final_name, desc, raw_name) in
            Self::clamp_dynamic_menu_entries(dynamic_entries, &mut reserved)
        {
            candidates.push((final_name, desc, false, raw_name));
        }

        let configured_rank: HashMap<String, usize> = self
            .configured_command_menu_priority()
            .into_iter()
            .enumerate()
            .map(|(idx, name)| (name, idx))
            .collect();
        let default_rank: HashMap<String, usize> = Self::default_command_menu_priority()
            .into_iter()
            .enumerate()
            .map(|(idx, name)| (name, idx))
            .collect();

        let mode = self
            .config
            .command_menu_priority_mode
            .trim()
            .to_ascii_lowercase();
        let tiers: &[&str] = match mode.as_str() {
            "replace" => &["configured"],
            "append" => &["default", "configured"],
            _ => &["configured", "default"],
        };

        let mut indexed: Vec<(usize, (String, String, bool, String))> =
            candidates.into_iter().enumerate().collect();
        indexed.sort_by_key(|(stable_idx, (final_name, _, is_core, raw_name))| {
            let configured_idx = configured_rank
                .get(raw_name)
                .or_else(|| configured_rank.get(final_name))
                .copied();
            let default_idx = (*is_core)
                .then(|| default_rank.get(final_name).copied())
                .flatten();
            for (tier_idx, tier_name) in tiers.iter().enumerate() {
                let rank = match *tier_name {
                    "configured" => configured_idx,
                    "default" => default_idx,
                    _ => None,
                };
                if let Some(rank) = rank {
                    return (tier_idx, rank, *stable_idx);
                }
            }
            (tiers.len(), 0, *stable_idx)
        });

        let total = indexed.len();
        let limit = self.command_menu_limit();
        let hidden_count = total.saturating_sub(limit);
        let menu = indexed
            .into_iter()
            .take(limit)
            .map(|(_, (command, description, _, _))| TelegramBotCommand {
                command,
                description,
            })
            .collect();
        (menu, hidden_count)
    }

    fn command_menu_commands_with_hidden(&self) -> (Vec<TelegramBotCommand>, usize) {
        if !self.config.command_menu_enabled {
            return (Vec::new(), 0);
        }
        let dynamic = Self::collect_dynamic_menu_entries();
        self.build_command_menu_with_dynamic_entries(dynamic, Self::verbose_command_menu_enabled())
    }

    #[cfg(test)]
    fn command_menu_commands(&self) -> Vec<TelegramBotCommand> {
        self.command_menu_commands_with_hidden().0
    }

    async fn clear_command_menu_best_effort(&self) {
        let url = format!("{}/deleteMyCommands", self.api_base);
        for scope_type in TELEGRAM_MENU_SCOPES {
            let body = serde_json::json!({
                "scope": { "type": scope_type },
            });
            match self.post_json::<bool>(&url, &body).await {
                Ok(resp) if resp.ok => {}
                Ok(resp) => {
                    warn!(
                        scope = scope_type,
                        error = %resp.description.unwrap_or_else(|| "ok=false".to_string()),
                        "Best-effort Telegram deleteMyCommands returned error"
                    );
                }
                Err(err) => {
                    tracing::debug!(
                        scope = scope_type,
                        error = %err,
                        "Best-effort Telegram deleteMyCommands request failed"
                    );
                }
            }
        }
    }

    async fn register_command_menu(&self) -> Result<usize, GatewayError> {
        if !self.config.command_menu_enabled {
            self.clear_command_menu_best_effort().await;
            return Ok(0);
        }
        let (commands, hidden_count) = self.command_menu_commands_with_hidden();
        if commands.is_empty() {
            return Ok(0);
        }
        if hidden_count > 0 {
            info!(
                registered = commands.len(),
                hidden_count,
                max = self.command_menu_limit(),
                "Telegram command menu capped; remaining commands stay dispatchable when typed"
            );
        }

        let url = format!("{}/setMyCommands", self.api_base);
        let mut succeeded_scopes = 0usize;
        let mut first_error: Option<GatewayError> = None;
        for scope_type in TELEGRAM_MENU_SCOPES {
            let body = serde_json::json!({
                "commands": commands.clone(),
                "scope": { "type": scope_type },
            });
            match self.post_json::<bool>(&url, &body).await {
                Ok(resp) if resp.ok => {
                    succeeded_scopes += 1;
                }
                Ok(resp) => {
                    let err =
                        GatewayError::SendFailed(resp.description.unwrap_or_else(|| {
                            format!("setMyCommands failed for scope {scope_type}")
                        }));
                    warn!(scope = scope_type, error = %err, "Telegram setMyCommands failed");
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
                Err(err) => {
                    warn!(scope = scope_type, error = %err, "Telegram setMyCommands request failed");
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
        }

        if succeeded_scopes == 0 {
            if let Some(err) = first_error {
                return Err(err);
            }
        }
        Ok(commands.len())
    }

    /// Re-register (or clear when disabled) Telegram BotCommand menu entries, e.g. after `/reload-skills`.
    pub async fn refresh_command_menu(&self) -> Result<usize, GatewayError> {
        self.register_command_menu().await
    }
}

#[cfg(test)]
mod session_menu_p0_tests {
    use super::*;
    include!("../tests/session_menu_p0.rs");
}
