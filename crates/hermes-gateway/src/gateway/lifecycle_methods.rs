impl Gateway {
    fn resolve_telegram_followup_grace(config_override: Option<f64>) -> Duration {
        const DEFAULT_GRACE_SECS: f64 = 3.0;
        let secs = match config_override {
            Some(v) => v,
            None => std::env::var("HERMES_TELEGRAM_FOLLOWUP_GRACE_SECONDS")
                .ok()
                .and_then(|raw| raw.trim().parse::<f64>().ok())
                .unwrap_or(DEFAULT_GRACE_SECS),
        };
        if secs.is_finite() && secs > 0.0 {
            Duration::from_secs_f64(secs)
        } else {
            Duration::ZERO
        }
    }

    /// Create a new `Gateway` with the given session manager and config.
    pub fn new(
        session_manager: Arc<SessionManager>,
        dm_manager: DmManager,
        config: GatewayConfig,
    ) -> Self {
        let stream_manager = Arc::new(StreamManager::new(config.streaming.clone()));
        let default_model = config.model.clone();
        let telegram_grace = Self::resolve_telegram_followup_grace(config.telegram_followup_grace_secs);

        Self {
            adapters: RwLock::new(HashMap::new()),
            session_manager,
            browser_retirer: None,
            dm_manager: Arc::new(RwLock::new(dm_manager)),
            stream_manager,
            config,
            message_handler: RwLock::new(None),
            message_handler_with_context: RwLock::new(None),
            streaming_handler: RwLock::new(None),
            streaming_handler_with_context: RwLock::new(None),
            session_rewind_handler: RwLock::new(None),
            session_stop_continuation_handler: RwLock::new(None),
            command_menu_refresh_handlers: RwLock::new(Vec::new()),
            session_store: RwLock::new(None),
            last_session_listing: RwLock::new(HashMap::new()),
            runtime_state: RwLock::new(HashMap::new()),
            default_model: Arc::new(RwLock::new(default_model)),
            model_writer: Arc::new(tokio::sync::Mutex::new(())),
            refreshed_models: RwLock::new(None),
            model_refresh_lock: tokio::sync::Mutex::new(()),
            tool_progress_modes: RwLock::new(BTreeMap::new()),
            busy_mode_overrides: RwLock::new(HashMap::new()),
            usage_stats: RwLock::new(HashMap::new()),
            background_tasks: Arc::new(BackgroundTaskManager::new(8)),
            mcp_reload_generation: RwLock::new(0),
            hook_registry: RwLock::new(None),
            decision_sink: RwLock::new(None),
            platform_access_policies: RwLock::new(HashMap::new()),
            fail_closed_default_warnings: RwLock::new(HashSet::new()),
            message_deduplicator: RwLock::new(MessageDeduplicator::default()),
            busy_sessions: Arc::new(RwLock::new(
                BusySessionCoordinator::default().with_telegram_followup_grace(telegram_grace),
            )),
            reply_records: std::sync::OnceLock::new(),
            typing_refresh_interval: DEFAULT_TYPING_REFRESH_INTERVAL,
        }
    }

    /// Create a Gateway with default DM manager (pair behavior).
    pub fn with_defaults(session_manager: Arc<SessionManager>, config: GatewayConfig) -> Self {
        Self::new(session_manager, DmManager::with_pair_behavior(), config)
    }

    /// Bind gateway browser retirement before any turns are admitted.
    pub fn with_browser_retirement(mut self, retirer: BrowserRetirer) -> Self {
        self.browser_retirer = Some(retirer);
        self
    }

    #[cfg(test)]
    pub fn with_typing_refresh_interval(mut self, interval: Duration) -> Self {
        self.typing_refresh_interval = interval;
        self
    }

    /// Attach an authoritative policy decision sink for fail-closed audit logging.
    pub async fn set_decision_sink(&self, sink: hermes_core::authority::SharedDecisionSink) {
        *self.decision_sink.write().await = Some(sink);
    }

    /// Emit an authoritative policy decision to the configured sink, if any.
    pub(crate) async fn record_authority_decision(
        &self,
        decision: &hermes_core::authority::AuthorityDecision,
    ) -> Result<(), String> {
        let sink = self.decision_sink.read().await.clone();
        match sink {
            Some(sink) => sink.record(decision),
            None => Ok(()),
        }
    }

    /// Merge per-request runtime hints (HTTP API, webhooks) for the composed session key.
    pub async fn merge_request_runtime_overrides(
        &self,
        platform: &str,
        chat_id: &str,
        user_id: &str,
        model: Option<String>,
        provider: Option<String>,
        personality: Option<String>,
    ) {
        let session_key = self
            .session_manager
            .compose_session_key(platform, chat_id, user_id);
        let mut states = self.runtime_state.write().await;
        let s = states.entry(session_key).or_default();
        if let Some(m) = model {
            s.model = Some(m.clone());
            if m.contains(':') {
                s.provider = None;
            }
        }
        if let Some(p) = provider {
            s.provider = Some(p);
        }
        if let Some(pers) = personality {
            s.personality = Some(pers);
        }
    }

    /// Number of messages currently stored for the session (platform + chat + user).
    pub async fn session_transcript_len(
        &self,
        platform: &str,
        chat_id: &str,
        user_id: &str,
    ) -> usize {
        let key = self
            .session_manager
            .compose_session_key(platform, chat_id, user_id);
        self.session_manager.get_messages(&key).await.len()
    }

    /// Effective model for a composed platform/chat/user session, including
    /// per-session overrides and process-wide `/model --global` state.
    pub async fn effective_model_for_session(
        &self,
        platform: &str,
        chat_id: &str,
        user_id: &str,
    ) -> Option<String> {
        let key = self
            .session_manager
            .compose_session_key(platform, chat_id, user_id);
        self.effective_session_model(&key).await
    }

    /// Return whether `ctx`'s captured session generation and logical session ID
    /// still own `ctx.session_key` in `SessionManager`.
    pub async fn is_turn_context_current(&self, ctx: &GatewayRuntimeContext) -> bool {
        let session_key = ctx.session_key.trim();
        let expected_logical_id = ctx
            .logical_session_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty());

        if let Some(generation) = ctx.session_generation.as_ref() {
            if generation.is_retired() {
                return false;
            }
            if session_key.is_empty() {
                return true;
            }
            let Some(current_logical_id) = self
                .session_manager
                .logical_session_id(session_key, generation)
                .await
            else {
                return false;
            };
            return expected_logical_id
                .is_none_or(|expected| current_logical_id == expected);
        }

        if session_key.is_empty() {
            return true;
        }
        match (
            expected_logical_id,
            self.session_manager.get_session(session_key).await,
        ) {
            (Some(expected), Some(current)) => current.id == expected,
            _ => true,
        }
    }

    /// Return the live generation-fenced `/yolo` flag for `ctx.session_key`.
    ///
    /// `/yolo` uses `CommandBusyPolicy::Dispatch` and may toggle mid-turn;
    /// reading live state before turn-end persistence prevents a stale turn-start
    /// `ctx.yolo` snapshot from clobbering `/yolo` in `gateway_routing`.
    pub async fn current_session_yolo_for_context(&self, ctx: &GatewayRuntimeContext) -> bool {
        let session_key = ctx.session_key.trim();
        if session_key.is_empty() {
            return ctx.yolo;
        }
        if let Some(generation) = ctx.session_generation.clone() {
            self.session_manager
                .with_current_generation(session_key, Some(generation), || {
                    hermes_tools::approval::is_session_yolo_enabled(session_key)
                })
                .await
                .unwrap_or(ctx.yolo)
        } else {
            hermes_tools::approval::is_session_yolo_enabled(session_key)
        }
    }

    fn reaction_lifecycle_plan(
        incoming: &IncomingMessage,
        access_policy: Option<&PlatformAccessPolicy>,
    ) -> Option<ReactionLifecyclePlan> {
        if incoming.text.trim_start().starts_with('/') {
            return None;
        }
        incoming
            .message_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        if matches!(
            access_policy.and_then(|policy| policy.reactions_enabled),
            Some(false)
        ) {
            return None;
        }
        if !(incoming.is_dm || incoming.text.contains("<@")) {
            return None;
        }

        if incoming.platform.eq_ignore_ascii_case("slack") {
            return Some(ReactionLifecyclePlan {
                start: "eyes",
                success: "white_check_mark",
                error: "x",
            });
        }
        if incoming.platform.eq_ignore_ascii_case("discord") {
            return Some(ReactionLifecyclePlan {
                start: "👀",
                success: "✅",
                error: "❌",
            });
        }
        if incoming.platform.eq_ignore_ascii_case("telegram")
            && matches!(
                access_policy.and_then(|policy| policy.reactions_enabled),
                Some(true)
            )
        {
            return Some(ReactionLifecyclePlan {
                start: "👀",
                success: "👍",
                error: "👎",
            });
        }
        None
    }

    /// Set the message handler for processing incoming messages.
    pub async fn set_message_handler(&self, handler: MessageHandler) {
        *self.message_handler.write().await = Some(handler);
        *self.message_handler_with_context.write().await = None;
    }

    /// Set a context-aware message handler for processing incoming messages.
    pub async fn set_message_handler_with_context(&self, handler: MessageHandlerWithContext) {
        *self.message_handler_with_context.write().await = Some(handler);
    }

    /// Set the streaming message handler.
    pub async fn set_streaming_handler(&self, handler: StreamingMessageHandler) {
        *self.streaming_handler.write().await = Some(handler);
        *self.streaming_handler_with_context.write().await = None;
    }

    /// Set a context-aware streaming message handler.
    pub async fn set_streaming_handler_with_context(
        &self,
        handler: StreamingMessageHandlerWithContext,
    ) {
        *self.streaming_handler_with_context.write().await = Some(handler);
    }

    /// Install the host's durable rewind handler for gateway sessions.
    pub async fn set_session_rewind_handler(&self, handler: SessionRewindHandler) {
        *self.session_rewind_handler.write().await = Some(handler);
    }

    pub async fn set_session_stop_continuation_handler(
        &self,
        handler: SessionStopContinuationHandler,
    ) {
        *self.session_stop_continuation_handler.write().await = Some(handler);
    }

    /// Register a platform callback that refreshes its command menu after skill reloads.
    pub async fn register_command_menu_refresh_handler(&self, handler: CommandMenuRefreshHandler) {
        self.command_menu_refresh_handlers
            .write()
            .await
            .push(handler);
    }

    /// Best-effort refresh of all registered platform command menus.
    pub async fn refresh_command_menus(&self) {
        let handlers = self.command_menu_refresh_handlers.read().await.clone();
        for handler in handlers {
            if let Err(err) = handler().await {
                warn!("failed to refresh platform command menu after reload: {err}");
            }
        }
    }

    /// Install the durable session store backing startup hydration, `/new`, `/resume`, and `/sessions`.
    pub async fn set_session_store(&self, store: Arc<dyn GatewaySessionStore>) {
        *self.session_store.write().await = Some(store);
    }

    /// Load persisted routes from the configured session store and hydrate `SessionManager`,
    /// runtime overrides, and persisted `/yolo` flags.
    pub async fn hydrate_from_session_store(&self) -> Result<usize, String> {
        let store = self.session_store.read().await.clone();
        let Some(store) = store else {
            return Ok(0);
        };
        let routes = tokio::task::spawn_blocking(move || store.load_routes())
            .await
            .map_err(|e| format!("session hydration task failed: {e}"))??;
        Ok(self.hydrate_persisted_sessions(routes).await)
    }

    /// Hydrate `SessionManager`, `runtime_state`, and `/yolo` state from persisted route snapshots.
    pub async fn hydrate_persisted_sessions(&self, routes: Vec<HydratedGatewayRoute>) -> usize {
        if routes.is_empty() {
            return 0;
        }
        let mut hydrated_sessions = Vec::with_capacity(routes.len());
        let mut overrides_to_restore = Vec::with_capacity(routes.len());
        for route in routes {
            hydrated_sessions.push(crate::session::HydratedSession {
                session_key: route.session_key.clone(),
                logical_session_id: route.logical_session_id,
                platform: route.platform,
                chat_id: route.chat_id,
                user_id: route.user_id,
                title: route.title,
                created_at: route.created_at,
                last_active_at: route.last_active_at,
                messages: route.messages,
            });
            overrides_to_restore.push((route.session_key, route.overrides));
        }
        let count = self
            .session_manager
            .hydrate_sessions(hydrated_sessions)
            .await;
        {
            let mut states = self.runtime_state.write().await;
            for (session_key, overrides) in overrides_to_restore {
                let has_any = overrides.model.is_some()
                    || overrides.provider.is_some()
                    || overrides.personality.is_some()
                    || overrides.service_tier.is_some()
                    || overrides.reasoning;
                if has_any {
                    let state = states.entry(session_key.clone()).or_default();
                    state.model = overrides.model;
                    state.provider = overrides.provider;
                    state.personality = overrides.personality;
                    state.service_tier = overrides.service_tier;
                    state.reasoning = overrides.reasoning;
                }
                if overrides.yolo {
                    hermes_tools::approval::enable_session_yolo(&session_key);
                }
            }
        }
        count
    }

    /// Clear conversation-scoped runtime overrides (model, provider, personality,
    /// service_tier, reasoning, verbose, tool_progress, pending_system_notes) on
    /// session reset or `/resume` switch.
    async fn clear_conversation_runtime_overrides(&self, session_key: &str) {
        let mut states = self.runtime_state.write().await;
        if let Some(state) = states.get_mut(session_key) {
            state.model = None;
            state.provider = None;
            state.personality = None;
            state.service_tier = None;
            state.tool_progress = None;
            state.verbose = false;
            state.reasoning = false;
            state.pending_system_notes.clear();
        }
    }

    /// Best-effort persist the current session's routing overrides and yolo state.
    async fn persist_route_overrides_for_session(&self, session_key: &str) {
        let Some(store) = self.session_store.read().await.clone() else {
            return;
        };
        let Some(session) = self.session_manager.get_session(session_key).await else {
            return;
        };
        let overrides = {
            let states = self.runtime_state.read().await;
            let state = states.get(session_key);
            PersistedSessionOverrides {
                model: state.and_then(|s| s.model.clone()),
                provider: state.and_then(|s| s.provider.clone()),
                personality: state.and_then(|s| s.personality.clone()),
                service_tier: state.and_then(|s| s.service_tier.clone()),
                reasoning: state.is_some_and(|s| s.reasoning),
                yolo: hermes_tools::approval::is_session_yolo_enabled(session_key),
            }
        };
        let key_owned = session_key.to_string();
        let logical_id = session.id;
        let platform = session.platform;
        let chat_id = session.chat_id;
        let user_id = session.user_id;
        let title = session.title;
        let _ = tokio::task::spawn_blocking(move || {
            if let Err(err) = store.update_route_overrides(
                &key_owned,
                &logical_id,
                &platform,
                &chat_id,
                &user_id,
                title.as_deref(),
                &overrides,
            ) {
                warn!("failed to persist gateway route overrides: {err}");
            }
        })
        .await;
    }

    /// Attach gateway hook registry for emitting lifecycle/progress events.
    pub async fn set_hook_registry(&self, registry: Arc<HookRegistry>) {
        *self.hook_registry.write().await = Some(registry);
    }

    /// Set per-platform access policies for non-DM and slash-command traffic.
    pub async fn set_platform_access_policies(
        &self,
        policies: HashMap<String, PlatformAccessPolicy>,
    ) {
        *self.platform_access_policies.write().await = policies
            .into_iter()
            .map(|(platform, policy)| (platform.to_ascii_lowercase(), policy))
            .collect();
    }

    async fn platform_access_policy(&self, platform: &str) -> Option<PlatformAccessPolicy> {
        let key = platform.trim().to_ascii_lowercase();
        self.platform_access_policies
            .read()
            .await
            .get(&key)
            .cloned()
    }

    /// Emit one hook event if a registry is configured.
    pub async fn emit_hook_event(&self, event_type: &str, context: serde_json::Value) {
        let registry = self.hook_registry.read().await.clone();
        if let Some(reg) = registry {
            reg.emit(&HookEvent::new(event_type, context)).await;
        }
    }

    fn session_lifecycle_context(
        session_key: &str,
        session: &Session,
        reason: &str,
    ) -> serde_json::Value {
        serde_json::json!({
            "platform": session.platform,
            "chat_id": session.chat_id,
            "user_id": session.user_id,
            "session_key": session_key,
            "session_id": session.id,
            "reason": reason,
        })
    }

    async fn notify_finalized_session(
        registry: &HookRegistry,
        session_key: &str,
        session: Arc<Session>,
        reason: &str,
    ) {
        let event = HookEvent::new(
            "on_session_finalize",
            Self::session_lifecycle_context(session_key, &session, reason),
        );
        registry.emit_finalized_session(&event, session).await;
    }

    async fn emit_session_finalize(&self, session_key: &str, session: Arc<Session>, reason: &str) {
        let registry = self.hook_registry.read().await.clone();
        if let Some(registry) = registry {
            Self::notify_finalized_session(&registry, session_key, session, reason).await;
        }
    }

    async fn run_admission_lifecycle(
        registry: &HookRegistry,
        incoming: &IncomingMessage,
        session_key: &str,
        transition: SessionTransition,
    ) {
        let reason = match transition {
            SessionTransition::Created => "new",
            SessionTransition::PolicyReset(previous) => {
                Self::notify_finalized_session(
                    registry,
                    session_key,
                    Arc::from(previous),
                    "auto_reset",
                )
                .await;
                "auto_reset"
            }
            SessionTransition::Existing => return,
        };
        registry
            .emit(&HookEvent::new(
                "session:start",
                serde_json::json!({
                    "platform": incoming.platform,
                    "chat_id": incoming.chat_id,
                    "user_id": incoming.user_id,
                    "session_id": session_key,
                    "reason": reason,
                }),
            ))
            .await;
    }

    async fn run_reset_lifecycle(
        registry: &HookRegistry,
        incoming: &IncomingMessage,
        session_key: &str,
        old_session: Option<Session>,
        reset_session: Session,
    ) {
        if let Some(old_session) = old_session {
            let ended = Arc::new(old_session);
            let event = HookEvent::new(
                "session:end",
                serde_json::json!({
                    "platform": incoming.platform,
                    "chat_id": incoming.chat_id,
                    "user_id": incoming.user_id,
                    "session_id": session_key,
                    "logical_session_id": ended.id,
                }),
            );
            registry.emit_finalized_session(&event, ended.clone()).await;
            Self::notify_finalized_session(registry, session_key, ended, "reset").await;
        } else {
            registry
                .emit(&HookEvent::new(
                    "session:start",
                    serde_json::json!({
                        "platform": incoming.platform,
                        "chat_id": incoming.chat_id,
                        "user_id": incoming.user_id,
                        "session_id": session_key,
                        "reason": "new",
                    }),
                ))
                .await;
        }
        registry
            .emit(&HookEvent::new(
                "session:reset",
                serde_json::json!({
                    "platform": incoming.platform,
                    "chat_id": incoming.chat_id,
                    "user_id": incoming.user_id,
                    "session_id": session_key,
                    "logical_session_id": reset_session.id,
                }),
            ))
            .await;
        registry
            .emit(&HookEvent::new(
                "on_session_reset",
                Self::session_lifecycle_context(session_key, &reset_session, "reset"),
            ))
            .await;
    }

    async fn finalize_active_sessions(&self, reason: &str) -> usize {
        let sessions = self.session_manager.all_sessions().await;
        let count = sessions.len();
        for (session_key, session) in sessions {
            hermes_tools::gateway_approval::clear(&session_key);
            self.emit_session_finalize(&session_key, Arc::new(session), reason)
                .await;
        }
        count
    }

    fn busy_input_mode(&self) -> BusyInputMode {
        match self.config.display.normalized_busy_input_mode() {
            "queue" => BusyInputMode::Queue,
            "interrupt" => BusyInputMode::Interrupt,
            _ => BusyInputMode::Steer,
        }
    }

    async fn busy_input_mode_for_session(&self, session_key: &str) -> BusyInputMode {
        if let Some(mode) = self
            .busy_mode_overrides
            .read()
            .await
            .get(session_key)
            .copied()
        {
            return mode;
        }
        self.busy_input_mode()
    }

    fn incoming_to_busy_event(incoming: &IncomingMessage, text: impl Into<String>) -> MessageEvent {
        Self::incoming_to_busy_event_with_sender(incoming, text, IncomingSender::human())
    }

    fn incoming_to_busy_event_with_sender(
        incoming: &IncomingMessage,
        text: impl Into<String>,
        sender: IncomingSender,
    ) -> MessageEvent {
        let mut source = SessionSource::new(
            &incoming.platform,
            &incoming.chat_id,
            if incoming.is_dm { "dm" } else { "group" },
        )
        .with_user(&incoming.user_id);
        if let Some(thread_id) = incoming
            .thread_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            source = source.with_thread(thread_id);
        }
        let text_string = text.into();
        let message_type = if text_string.contains("[inbound_media kind=voice ")
            || text_string.contains("[inbound_media kind=audio ")
        {
            MessageType::Voice
        } else if text_string.contains("[inbound_media kind=photo ")
            || text_string.contains("[inbound_media kind=image ")
        {
            MessageType::Image
        } else {
            MessageType::Text
        };
        let mut event = MessageEvent::text(text_string, source);
        event.message_id = incoming.message_id.clone();
        event.message_type = message_type;
        if sender.is_bot {
            event
                .metadata
                .insert("sender_is_bot".to_string(), serde_json::Value::Bool(true));
        }
        event
    }

    fn busy_event_to_incoming_with_sender(event: MessageEvent) -> (IncomingMessage, IncomingSender) {
        let is_bot = event
            .metadata
            .get("sender_is_bot")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let incoming = IncomingMessage {
            platform: event.source.platform,
            chat_id: event.source.chat_id,
            user_id: event
                .source
                .user_id
                .unwrap_or_else(|| "unknown".to_string()),
            text: event.text,
            message_id: event.message_id,
            thread_id: event.source.thread_id,
            is_dm: event.source.chat_type.eq_ignore_ascii_case("dm"),
        };
        (incoming, IncomingSender { is_bot })
    }

    /// Register a platform adapter under the given name.
    pub async fn register_adapter(
        &self,
        name: impl Into<String>,
        adapter: Arc<dyn PlatformAdapter>,
    ) {
        let name = name.into();
        info!("Registering platform adapter: {}", name);
        self.adapters.write().await.insert(name, adapter);
    }

    /// Retrieve a registered platform adapter by name.
    pub async fn get_adapter(&self, name: &str) -> Option<Arc<dyn PlatformAdapter>> {
        self.adapters.read().await.get(name).cloned()
    }

    /// Start all registered and enabled platform adapters.
    pub async fn start_all(&self) -> Result<(), GatewayError> {
        let adapters = self.adapters.read().await;
        for (name, adapter) in adapters.iter() {
            info!("Starting platform adapter: {}", name);
            if let Err(e) = adapter.start().await {
                error!("Failed to start adapter '{}': {}", name, e);
                return Err(e);
            }
        }
        info!("All platform adapters started successfully");
        Ok(())
    }

    /// Stop all platform adapters gracefully.
    pub async fn stop_all(&self) -> Result<(), GatewayError> {
        let finalized = self.finalize_active_sessions("shutdown").await;
        if finalized > 0 {
            info!(
                finalized,
                "Finalized active gateway sessions before shutdown"
            );
        }
        let adapters = self.adapters.read().await;
        for (name, adapter) in adapters.iter() {
            info!("Stopping platform adapter: {}", name);
            if let Err(e) = adapter.stop().await {
                warn!("Error stopping adapter '{}': {}", name, e);
            }
        }
        info!("All platform adapters stopped");
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Message routing
    // -----------------------------------------------------------------------
}
