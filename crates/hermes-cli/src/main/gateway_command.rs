type ToolStartCallback = Box<dyn Fn(&str, &serde_json::Value) + Send + Sync>;
type ToolCompleteCallback = Box<dyn Fn(&str, &str) + Send + Sync>;

include!("gateway_command/desktop.rs");
include!("gateway_command/media_enrichment.rs");
include!("gateway_command/migrate.rs");

/// Ctrl+C, or on Unix the SIGTERM `reformed gateway stop` sends. Listening starts on the call, not
/// when the future is first polled, so a signal sent as soon as the run reports ready is not met
/// by the default action, which ends the process before it shuts down.
fn gateway_shutdown_signal() -> Result<impl std::future::Future<Output = ()>, AgentError> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let listen = |kind: SignalKind, name: &str| {
            signal(kind).map_err(|e| AgentError::Io(format!("Failed to listen for {name}: {e}")))
        };
        let mut interrupt = listen(SignalKind::interrupt(), "Ctrl+C")?;
        let mut term = listen(SignalKind::terminate(), "SIGTERM")?;
        Ok(async move {
            tokio::select! {
                _ = interrupt.recv() => {}
                _ = term.recv() => {}
            }
        })
    }
    #[cfg(not(unix))]
    {
        let mut ctrl_c = tokio::signal::windows::ctrl_c()
            .map_err(|e| AgentError::Io(format!("Failed to listen for Ctrl+C: {e}")))?;
        Ok(async move {
            ctrl_c.recv().await;
        })
    }
}

fn build_runtime_gateway_config(config: &GatewayConfig, state_root: &Path) -> RuntimeGatewayConfig {
    RuntimeGatewayConfig {
        model: config.model.clone(),
        model_switch_persist_by_default: config.model_switch.persist_switch_by_default,
        model_switch_config_path: Some(
            state_root.join("config.yaml").to_string_lossy().to_string(),
        ),
        streaming_enabled: config.streaming.enabled,
        streaming: hermes_gateway::stream::StreamConfig::from(&config.streaming),
        display: config.display.clone(),
        service_tier: config.agent.normalized_service_tier(),
        quick_commands: config.quick_commands.clone(),
        kanban_dispatch_in_gateway: config.kanban.dispatch_in_gateway,
        available_models: hermes_gateway::collect_configured_provider_models(&config.llm_providers),
        llm_providers: config.llm_providers.clone(),
        ..RuntimeGatewayConfig::default()
    }
}

/// Handle `reformed gateway [action]`.
fn build_gateway_cron_scheduler(
    cli: &Cli,
    config: &GatewayConfig,
    tool_registry: &ToolRegistry,
) -> (PathBuf, CronScheduler) {
    let cron_dir = hermes_state_root(cli).join("cron");
    let default_model = config
        .model
        .clone()
        .unwrap_or_else(|| "gpt-5.5".to_string());
    let inbox_config = hermes_cron::InboxDeliveryConfig::for_cron_dir(&cron_dir);
    let cron_persistence = Arc::new(FileJobPersistence::with_dir(cron_dir.clone()));
    let cron_llm = build_provider(config, &default_model);
    let cron_runner = Arc::new(
        build_cron_runner_for_registry(config, cron_llm, tool_registry)
            .with_inbox_config(inbox_config),
    );
    (cron_dir, CronScheduler::new(cron_persistence, cron_runner))
}

// A spawned task owns the gateway for as long as its borrowed method is running.
async fn gateway_task<Interval, Output>(
    gateway: Arc<Gateway>,
    run: impl AsyncFnOnce(&Gateway, Interval) -> Output,
    interval: Interval,
) -> Output {
    run(&gateway, interval).await
}

#[allow(clippy::too_many_arguments)]
async fn run_gateway(
    cli: Cli,
    action: Option<String>,
    _platform: Option<String>,
    _system: bool,
    all: bool,
    force: bool,
    _run_as_user: Option<String>,
    _replace: bool,
    dry_run: bool,
    yes: bool,
    _deep: bool,
) -> Result<(), AgentError> {
    let config =
        load_config(cli.config_dir.as_deref()).map_err(|e| AgentError::Config(e.to_string()))?;

    match action.as_deref() {
        Some("install") => {
            install_gateway_service(force, dry_run)?;
            return Ok(());
        }
        Some("uninstall") => {
            uninstall_gateway_service(dry_run)?;
            return Ok(());
        }
        Some("migrate-legacy") => {
            migrate_legacy_gateway_services(dry_run, yes)?;
            return Ok(());
        }
        Some("restart") => {
            #[cfg(target_os = "macos")]
            if try_restart_gateway_service()? {
                println!("Gateway service restarted.");
                return Ok(());
            }
            #[cfg(windows)]
            stop_windows_gateway(&hermes_state_root(&cli)).await?;
            #[cfg(not(windows))]
            stop_gateway_for_restart(&cli).await;
            return Box::pin(run_gateway(
                cli,
                Some("run".to_string()),
                None,
                false,
                all,
                force,
                None,
                false,
                false,
                yes,
                false,
            ))
            .await;
        }
        Some("setup") => {
            run_gateway_setup(&cli).await?;
        }
        None | Some("run") | Some("start") => {
            #[cfg(target_os = "macos")]
            if matches!(action.as_deref(), Some("start")) && try_start_gateway_service()? {
                println!("Gateway service started.");
                return Ok(());
            }
            println!("Starting Hermes Gateway...");
            run_sessions_db_auto_maintenance(&config);

            // List enabled platforms
            let enabled: Vec<&String> = config
                .platforms
                .iter()
                .filter(|(_, pc)| pc.enabled)
                .map(|(name, _)| name)
                .collect();

            if enabled.is_empty() {
                println!(
                    "Note: no chat platforms enabled in config.yaml — gateway still runs cron + HTTP webhooks."
                );
            } else if gateway_allowlist_startup_would_warn(&config) {
                tracing::warn!(
                    "No gateway user allowlist or allow-all override configured; set platform *_ALLOWED_USERS or explicit *_ALLOW_ALL_USERS to silence this warning"
                );
                println!(
                    "Warning: no gateway user allowlist configured. Set platform *_ALLOWED_USERS or explicit *_ALLOW_ALL_USERS=true if this is intentional."
                );
            }
            let requirement_issues = gateway_requirement_issues(&config);
            if !requirement_issues.is_empty() {
                let mut msg = String::from("Gateway requirement check failed:\n");
                for issue in requirement_issues {
                    msg.push_str("  - ");
                    msg.push_str(&issue);
                    msg.push('\n');
                }
                msg.push_str("Run `reformed gateway setup` or `reformed auth login <provider>` to fix these issues before starting.");
                return Err(AgentError::Config(msg));
            }

            #[cfg(any(unix, windows))]
            let mut desktop = claim_desktop_runtime(&hermes_state_root(&cli))?;
            let pid_path = gateway_pid_path_for_cli(&cli);
            #[cfg(not(windows))]
            if let Some(pid) = read_gateway_pid(&pid_path) {
                if gateway_pid_owns_home(&hermes_state_root(&cli), pid) {
                    println!(
                        "Gateway already appears to be running (PID {}, file {}). Stop it first or remove a stale PID file.",
                        pid,
                        pid_path.display()
                    );
                    return Ok(());
                }
                cleanup_stale_gateway_metadata(&pid_path);
            }

            if !enabled.is_empty() {
                println!(
                    "Enabled platforms: {}",
                    enabled
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }

            // Build gateway runtime and context-aware message handler.
            let runtime_gateway_config =
                build_runtime_gateway_config(&config, &hermes_state_root(&cli));
            let session_manager = Arc::new(SessionManager::new(config.session.clone()));
            let dm_manager = build_gateway_dm_manager(&config);
            let session_browsers =
                hermes_tools::SessionBrowsers::new(hermes_tools::isolated_browser_backend_from_env);
            let browser_releases = hermes_tools::session_browsers::BrowserReleaseQueue::start(
                session_browsers.clone(),
            );
            let gateway = Arc::new(
                Gateway::new(session_manager, dm_manager, runtime_gateway_config)
                    .with_browser_retirement(browser_releases.retirer()),
            );
            gateway
                .set_platform_access_policies(build_gateway_platform_access_policies(&config))
                .await;
            let mut hook_registry = HookRegistry::new();
            hook_registry.register_builtins();
            hook_registry.discover_and_load(&hermes_home().join("hooks"));
            gateway.set_hook_registry(Arc::new(hook_registry)).await;
            gateway
                .emit_hook_event(
                    "gateway:startup",
                    serde_json::json!({
                        "enabled_platforms": enabled.iter().map(|s| s.as_str()).collect::<Vec<_>>()
                    }),
                )
                .await;

            let persist_home = gateway_session_persist_home(&config, &hermes_state_root(&cli));
            let tool_registry = Arc::new(ToolRegistry::new());
            let terminal_backend = build_terminal_backend(&config);
            let skill_store = Arc::new(FileSkillStore::new(persist_home.join("skills")));
            let skill_provider: Arc<dyn hermes_core::SkillProvider> =
                Arc::new(SkillManager::new(skill_store));
            // The registry's own browser tools refuse: a turn runs its
            // session's instead, and nothing else may share a browser.
            hermes_tools::register_builtin_tools_with_browser(
                &tool_registry,
                terminal_backend.clone(),
                skill_provider,
                hermes_tools::unbound_browser(),
            );
            gateway
                .set_session_store(Arc::new(SqliteGatewaySessionStore::new(
                    persist_home.clone(),
                )))
                .await;
            match gateway.hydrate_from_session_store().await {
                Ok(count) if count > 0 => {
                    tracing::info!(
                        count,
                        "Hydrated persisted gateway sessions from sessions.db"
                    );
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!("Failed to hydrate persisted gateway sessions: {err}");
                }
            }
            let clarify_dispatcher = ClarifyDispatcher::new();
            let config_arc = Arc::new(config.clone());
            register_gateway_media_enrichment(&gateway, config_arc.clone());
            let (msg_handler, stream_handler) = build_gateway_message_handlers_with_home(
                config_arc,
                tool_registry.clone(),
                terminal_backend,
                gateway.clone(),
                clarify_dispatcher.clone(),
                persist_home,
            );
            gateway.set_message_handler_with_context(msg_handler).await;
            gateway
                .set_streaming_handler_with_context(stream_handler)
                .await;
            gateway
                .set_session_stop_continuation_handler(
                    hermes_cli::app::build_gateway_stop_continuation_handler(
                        hermes_config::hermes_home(),
                    ),
                )
                .await;

            // Cron: same on-disk dir as `reformed cron` + real LLM/tools as the gateway agent.
            let (cron_dir, mut cron_scheduler) =
                build_gateway_cron_scheduler(&cli, &config, &tool_registry);
            tokio::fs::create_dir_all(&cron_dir)
                .await
                .map_err(|e| AgentError::Io(format!("cron dir {}: {}", cron_dir.display(), e)))?;
            let (cron_tx, cron_rx) = broadcast::channel::<CronCompletionEvent>(64);
            let cron_platform_rx = cron_tx.subscribe();
            cron_scheduler.set_completion_broadcast(cron_tx);
            cron_scheduler
                .load_persisted_jobs()
                .await
                .map_err(|e| AgentError::Config(format!("cron load: {e}")))?;
            cron_scheduler.start().await;
            let cron_scheduler = Arc::new(cron_scheduler);
            wire_cron_scheduler_backend(&tool_registry, cron_scheduler.clone());
            wire_gateway_messaging_backend(&tool_registry, gateway.clone());
            wire_gateway_clarify_backend(&tool_registry, clarify_dispatcher);
            let webhooks_path = hermes_state_root(&cli).join("webhooks.json");
            let cron_dir_display = cron_dir.display();
            let webhooks_display = webhooks_path.display();
            tracing::info!(cron_dir = %cron_dir_display, webhooks = %webhooks_display, "gateway cron scheduler + HTTP webhook fan-out");
            println!(
                "Cron jobs: {}  |  Webhook registry: {}",
                cron_dir.display(),
                webhooks_path.display()
            );

            let mut sidecar_tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();
            spawn_sidecar(
                &mut sidecar_tasks,
                run_cron_webhook_delivery_loop(cron_rx, webhooks_path.clone()),
            );

            gateway.enable_reply_recovery(&hermes_state_root(&cli), process_pid_is_alive);
            register_gateway_adapters(&config, gateway.clone(), &mut sidecar_tasks).await?;

            if gateway.adapter_names().await.is_empty() {
                if enabled.is_empty() {
                    println!("No chat adapters enabled; cron + webhooks still active.");
                } else {
                    return Err(AgentError::Config(
                        "Gateway startup failed: platforms are enabled but no adapters registered."
                            .to_string(),
                    ));
                }
            }

            gateway.start_all().await?;
            use futures::FutureExt as _;
            spawn_sidecar(
                &mut sidecar_tasks,
                gateway_task(
                    gateway.clone(),
                    Gateway::recover_pending_replies_with_retries,
                    std::time::Duration::from_secs(60),
                )
                .map(log_recovered_pending_replies),
            );
            spawn_sidecar(
                &mut sidecar_tasks,
                run_cron_gateway_delivery_loop(cron_platform_rx, gateway.clone()),
            );
            spawn_sidecar(
                &mut sidecar_tasks,
                gateway_task(gateway.clone(), Gateway::platform_reconnect_watcher, 20),
            );
            spawn_sidecar(
                &mut sidecar_tasks,
                gateway_task(gateway.clone(), Gateway::session_expiry_watcher, 300),
            );
            // Listen before `gateway stop` can find this process through the pid file or ensure
            // can report it ready through the socket: a SIGTERM sent before the listeners exist
            // takes the default action and leaves the socket and state file behind.
            let shutdown = gateway_shutdown_signal();
            let own_pid = std::process::id();
            write_gateway_pid(&pid_path, own_pid)?;
            // Ready for the desktop only now, so `gateway stop` can stop what ensure reports.
            #[cfg(any(unix, windows))]
            if let Some(runtime) = desktop.as_mut() {
                let chat = hermes_desktop_gateway::Chat::new(config.clone());
                handle_desktop_runtime_serve_result(runtime.serve(chat), &pid_path).await?;
            }
            let idle_browsers = session_browsers.clone();
            let (stop_idle_browser_sweep, mut stop_idle) = tokio::sync::oneshot::channel();
            let idle_browser_sweep = tokio::spawn(async move {
                let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
                loop {
                    tokio::select! {
                        biased;
                        _ = &mut stop_idle => break,
                        _ = ticker.tick() => {}
                    }
                    idle_browsers
                        .release_idle(hermes_tools::session_browsers::SESSION_BROWSER_MAX_IDLE)
                        .await;
                }
            });
            println!("Gateway runtime initialized with context-aware model/provider routing.");
            println!("Gateway is ready. Press Ctrl+C to stop.");
            #[cfg(windows)]
            let shutdown = shutdown.map(|signal| async {
                let stop = desktop.as_ref().map(|runtime| runtime.stop_requested());
                tokio::select! {
                    () = signal => {},
                    Some(()) = futures::future::OptionFuture::from(stop) => {},
                }
            });
            let stopping = await_gateway_shutdown(shutdown).await;
            // Withdraw local mode before the slower shutdown below, whilst keeping the home
            // claimed until exit: the pid file goes next, and ensure must not report ready an
            // owner that `gateway stop` can no longer find.
            #[cfg(any(unix, windows))]
            if let Some(runtime) = desktop.as_mut() {
                runtime.stop_serving();
            }
            println!("\nShutting down gateway...");
            cron_scheduler.stop().await;
            let _ = stop_idle_browser_sweep.send(());
            for task in &sidecar_tasks {
                task.abort();
            }
            for task in sidecar_tasks {
                let _ = task.await;
            }
            let stopped_adapters = gateway.stop_all().await;
            let stopped_idle_sweep = idle_browser_sweep.await;
            session_browsers.close_all().await;
            let drained_releases = browser_releases.drain().await;
            let _ = tokio::fs::remove_file(&pid_path).await;
            #[cfg(any(unix, windows))]
            drop(desktop);
            stopping?;
            stopped_adapters?;
            stopped_idle_sweep
                .and(drained_releases)
                .map_err(|err| AgentError::Io(format!("Gateway browser cleanup failed: {err}")))?;
            println!("Gateway stopped.");
        }
        #[cfg(windows)]
        Some("status") => windows_gateway_status(&hermes_state_root(&cli))?,
        #[cfg(not(windows))]
        Some("status") => {
            #[cfg(target_os = "macos")]
            if let Some(service_state) = gateway_service_status()? {
                println!("{service_state}");
            }
            let pid_path = gateway_pid_path_for_cli(&cli);
            if !pid_path.exists() {
                println!(
                    "Gateway status: not running (no PID file; start with `reformed gateway start`)"
                );
                return Ok(());
            }
            match read_gateway_pid(&pid_path) {
                Some(pid) if gateway_pid_is_alive(pid) => {
                    println!(
                        "Gateway status: running (PID {}, file {})",
                        pid,
                        pid_path.display()
                    );
                }
                Some(pid) => {
                    cleanup_stale_gateway_metadata(&pid_path);
                    println!(
                        "Gateway status: not running (stale metadata for PID {} in {})",
                        pid,
                        pid_path.display()
                    );
                }
                None => {
                    cleanup_stale_gateway_metadata(&pid_path);
                    println!("Gateway status: invalid PID file at {}", pid_path.display());
                }
            }
        }
        #[cfg(windows)]
        Some("stop") => stop_windows_gateway(&hermes_state_root(&cli)).await?,
        #[cfg(not(windows))]
        Some("stop") => {
            #[cfg(target_os = "macos")]
            if try_stop_gateway_service()? {
                println!("Gateway service stopped.");
                return Ok(());
            }
            let pid_path = gateway_pid_path_for_cli(&cli);
            let still_stopping = || gateway_still_stopping(&hermes_state_root(&cli));
            let Some(pid) = read_gateway_pid(&pid_path) else {
                println!(
                    "{}",
                    still_stopping().unwrap_or_else(|| {
                        "Gateway stop: no PID file (nothing to stop).".to_string()
                    })
                );
                return Ok(());
            };
            if !gateway_pid_owns_home(&hermes_state_root(&cli), pid) {
                cleanup_stale_gateway_metadata(&pid_path);
                println!(
                    "Gateway stop: process {} is not this home's gateway (not running, or its pid was reused); removed the stale PID file {}.",
                    pid,
                    pid_path.display()
                );
                if let Some(stopping) = still_stopping() {
                    println!("{stopping}");
                }
                return Ok(());
            }
            finish_gateway_pid_terminate(pid, &pid_path, gateway_pid_terminate(pid));
        }
        Some(other) => {
            println!(
                "Unknown gateway action: {}. Use 'run', 'start', 'stop', 'restart', 'status', 'install', 'uninstall', 'setup', 'migrate-legacy' or 'migrate --multiplex'.",
                other
            );
        }
    }
    Ok(())
}

fn log_recovered_pending_replies(recovered: usize) {
    if recovered > 0 {
        tracing::info!(recovered, "Sent replies a gateway restart had cut off");
    }
}

#[cfg(not(windows))]
async fn stop_gateway_for_restart(cli: &Cli) {
    let pid_path = gateway_pid_path_for_cli(cli);
    let home = hermes_state_root(cli);
    let signalled = read_gateway_pid(&pid_path).filter(|&pid| gateway_pid_owns_home(&home, pid));
    if let Some(pid) = signalled {
        let _ = gateway_pid_terminate(pid);
        cleanup_stale_gateway_metadata(&pid_path);
        println!("Stopped existing gateway process {}.", pid);
    }
    // The old owner holds the home until it has shut down, and a run without the lock
    // lives until then; give it time to finish. A lock that cannot be used is not waited
    // on for its own sake: the run names the refusal.
    #[cfg(unix)]
    {
        use hermes_desktop_gateway::local::{lock_holder, LockHolder};
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while (matches!(lock_holder(&home), Ok(LockHolder::Held(_)))
            || signalled.is_some_and(gateway_pid_is_alive))
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
}

async fn await_gateway_shutdown<F: std::future::Future<Output = ()>>(
    shutdown: Result<F, AgentError>,
) -> Result<(), AgentError> {
    match shutdown {
        Ok(signal) => {
            signal.await;
            Ok(())
        }
        Err(err) => Err(err),
    }
}

#[cfg(any(not(windows), test))]
fn finish_gateway_pid_terminate(pid: u32, pid_path: &Path, result: std::io::Result<()>) {
    match result {
        Ok(()) => {
            println!("Sent SIGTERM to gateway PID {}.", pid);
            cleanup_stale_gateway_metadata(pid_path);
            println!("Removed {}.", pid_path.display());
        }
        Err(e) => println!("Gateway stop: failed to signal PID {}: {}", pid, e),
    }
}

fn run_sessions_db_auto_maintenance(config: &GatewayConfig) {
    if !config.sessions.auto_prune {
        return;
    }
    let home = config
        .home_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(hermes_home);
    let sp = SessionPersistence::new(&home);
    let result = sp.maybe_auto_prune_and_vacuum(
        config.sessions.retention_days,
        config.sessions.min_interval_hours,
        config.sessions.vacuum_after_prune,
    );
    if let Some(err) = result.error {
        tracing::debug!("sessions db auto-maintenance skipped: {}", err);
    } else if !result.skipped && result.pruned > 0 {
        let suffix = if result.vacuumed { " + vacuum" } else { "" };
        tracing::info!(
            "sessions db auto-maintenance pruned {} session(s){suffix}",
            result.pruned
        );
    }
}

/// One-command always-on runtime UX.
///
/// This intentionally composes the existing gateway service manager instead of
/// creating a parallel daemon path. On platforms without service-install
/// support, it still prints the gateway service/status contract so operators
/// know the fallback command.
async fn run_up(force: bool, dry_run: bool) -> Result<(), AgentError> {
    println!("Reformed Agent up");
    if dry_run {
        install_gateway_service(force, true)?;
        #[cfg(target_os = "macos")]
        if let Some(service_state) = gateway_service_status()? {
            println!("{service_state}");
        } else {
            println!(
                "Gateway service: service install/start is not implemented for this platform."
            );
        }
        #[cfg(not(target_os = "macos"))]
        println!("Gateway service: service install/start is not implemented for this platform.");
        println!(
            "Dry-run: would ensure the gateway service is installed, start it, then print status."
        );
        return Ok(());
    }

    install_gateway_service(force, false)?;
    #[cfg(target_os = "macos")]
    {
        if try_start_gateway_service()? {
            println!("Gateway service started.");
        } else {
            println!(
                "Gateway service start is not available on this platform; use `reformed gateway start` for foreground runtime."
            );
        }
        if let Some(service_state) = gateway_service_status()? {
            println!("{service_state}");
        }
    }
    #[cfg(not(target_os = "macos"))]
    println!(
        "Gateway service start is not available on this platform; use `reformed gateway start` for foreground runtime."
    );
    println!("Use `reformed logs --follow` for runtime logs.");
    Ok(())
}

fn gateway_memory_notifications_enabled(config: &GatewayConfig) -> bool {
    config.display.memory_notifications_enabled()
}

async fn prompt_yes_no(question: &str, default_yes: bool) -> Result<bool, AgentError> {
    let hint = if default_yes { "[Y/n]" } else { "[y/N]" };
    let ans = prompt_line(format!("{question} {hint}: ")).await?;
    if ans.trim().is_empty() {
        return Ok(default_yes);
    }
    let v = ans.trim().to_ascii_lowercase();
    Ok(matches!(v.as_str(), "y" | "yes" | "1" | "true" | "on"))
}

fn parse_csv_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn enabled_flag(platform: Option<&PlatformConfig>) -> &'static str {
    if platform.map(|p| p.enabled).unwrap_or(false) {
        "enabled"
    } else {
        "disabled"
    }
}

fn set_extra_string_if_nonempty(platform: &mut PlatformConfig, key: &str, value: &str) {
    let v = value.trim();
    if !v.is_empty() {
        platform
            .extra
            .insert(key.to_string(), serde_json::Value::String(v.to_string()));
    }
}

async fn configure_platform_basic_prompts(
    disk: &mut hermes_config::GatewayConfig,
    key: &str,
) -> Result<(), AgentError> {
    let p = disk.platforms.entry(key.to_string()).or_default();
    p.enabled = true;

    match key {
        "discord" => {
            let token = prompt_line("Discord bot token: ").await?;
            if !token.trim().is_empty() {
                p.token = Some(token.trim().to_string());
            }
            let app_id = prompt_line("Discord application_id (optional): ").await?;
            set_extra_string_if_nonempty(p, "application_id", &app_id);
            let allowed =
                prompt_line("Discord allowed users (comma-separated, optional): ").await?;
            if !allowed.trim().is_empty() {
                p.allowed_users = parse_csv_list(&allowed);
            }
            let home = prompt_line("Discord home channel (optional): ").await?;
            if !home.trim().is_empty() {
                p.home_channel = Some(home.trim().to_string());
            }
        }
        "slack" => {
            let token = prompt_line("Slack bot token (xoxb-...): ").await?;
            if !token.trim().is_empty() {
                p.token = Some(token.trim().to_string());
            }
            let app_token = prompt_line("Slack app token (xapp-..., optional): ").await?;
            set_extra_string_if_nonempty(p, "app_token", &app_token);
            let socket_mode = prompt_yes_no("Slack use socket_mode?", true).await?;
            p.extra.insert(
                "socket_mode".to_string(),
                serde_json::Value::Bool(socket_mode),
            );
        }
        "matrix" => {
            let homeserver =
                prompt_line("Matrix homeserver_url (e.g. https://matrix.org): ").await?;
            set_extra_string_if_nonempty(p, "homeserver_url", &homeserver);
            let user_id = prompt_line("Matrix user_id (e.g. @bot:matrix.org): ").await?;
            set_extra_string_if_nonempty(p, "user_id", &user_id);
            let token = prompt_line("Matrix access token: ").await?;
            if !token.trim().is_empty() {
                p.token = Some(token.trim().to_string());
            }
            let room = prompt_line("Matrix home room_id (optional): ").await?;
            set_extra_string_if_nonempty(p, "room_id", &room);
        }
        "mattermost" => {
            let server_url = prompt_line("Mattermost server_url: ").await?;
            set_extra_string_if_nonempty(p, "server_url", &server_url);
            let token = prompt_line("Mattermost bot token: ").await?;
            if !token.trim().is_empty() {
                p.token = Some(token.trim().to_string());
            }
            let team_id = prompt_line("Mattermost team_id (optional): ").await?;
            set_extra_string_if_nonempty(p, "team_id", &team_id);
            let home = prompt_line("Mattermost home channel (optional): ").await?;
            if !home.trim().is_empty() {
                p.home_channel = Some(home.trim().to_string());
            }
        }
        "signal" => {
            let account = prompt_line("Signal phone_number/account (e.g. +15551234567): ").await?;
            set_extra_string_if_nonempty(p, "phone_number", &account);
            let api_url = prompt_line("Signal api_url (default http://localhost:8080): ").await?;
            set_extra_string_if_nonempty(p, "api_url", &api_url);
        }
        "whatsapp" => {
            let token = prompt_line("WhatsApp Cloud API token: ").await?;
            if !token.trim().is_empty() {
                p.token = Some(token.trim().to_string());
            }
            let phone_id = prompt_line("WhatsApp phone_number_id: ").await?;
            set_extra_string_if_nonempty(p, "phone_number_id", &phone_id);
            let verify = prompt_line("WhatsApp verify_token (optional): ").await?;
            set_extra_string_if_nonempty(p, "verify_token", &verify);
            let home = prompt_line("WhatsApp home channel (optional): ").await?;
            if !home.trim().is_empty() {
                p.home_channel = Some(home.trim().to_string());
            }
        }
        "dingtalk" => {
            let client_id = prompt_line("DingTalk client_id/appkey: ").await?;
            set_extra_string_if_nonempty(p, "client_id", &client_id);
            let client_secret = prompt_line("DingTalk client_secret: ").await?;
            set_extra_string_if_nonempty(p, "client_secret", &client_secret);
        }
        "feishu" => {
            let app_id = prompt_line("Feishu/Lark app_id: ").await?;
            set_extra_string_if_nonempty(p, "app_id", &app_id);
            let app_secret = prompt_line("Feishu/Lark app_secret: ").await?;
            set_extra_string_if_nonempty(p, "app_secret", &app_secret);
            let verify = prompt_line("Feishu verification_token (optional): ").await?;
            set_extra_string_if_nonempty(p, "verification_token", &verify);
            let encrypt_key = prompt_line("Feishu encrypt_key (optional): ").await?;
            set_extra_string_if_nonempty(p, "encrypt_key", &encrypt_key);
        }
        "wecom" => {
            let corp_id = prompt_line("WeCom corp_id: ").await?;
            set_extra_string_if_nonempty(p, "corp_id", &corp_id);
            let agent_id = prompt_line("WeCom agent_id: ").await?;
            set_extra_string_if_nonempty(p, "agent_id", &agent_id);
            let secret = prompt_line("WeCom secret: ").await?;
            set_extra_string_if_nonempty(p, "secret", &secret);
        }
        "wecom_callback" => {
            let corp_id = prompt_line("WeCom callback corp_id: ").await?;
            set_extra_string_if_nonempty(p, "corp_id", &corp_id);
            let corp_secret = prompt_line("WeCom callback corp_secret: ").await?;
            set_extra_string_if_nonempty(p, "corp_secret", &corp_secret);
            let agent_id = prompt_line("WeCom callback agent_id: ").await?;
            set_extra_string_if_nonempty(p, "agent_id", &agent_id);
            let token = prompt_line("WeCom callback token: ").await?;
            if !token.trim().is_empty() {
                p.token = Some(token.trim().to_string());
            }
            let aes = prompt_line("WeCom callback encoding_aes_key: ").await?;
            set_extra_string_if_nonempty(p, "encoding_aes_key", &aes);
            let host = prompt_line("WeCom callback host (default 0.0.0.0): ").await?;
            set_extra_string_if_nonempty(p, "host", &host);
            let port = prompt_line("WeCom callback port (default 8645): ").await?;
            if let Ok(v) = port.trim().parse::<u16>() {
                p.extra
                    .insert("port".to_string(), serde_json::Value::from(v));
            }
            let path = prompt_line("WeCom callback path (default /wecom/callback): ").await?;
            set_extra_string_if_nonempty(p, "path", &path);
        }
        "qqbot" => {
            let app_id = prompt_line("QQBot app_id: ").await?;
            set_extra_string_if_nonempty(p, "app_id", &app_id);
            let secret = prompt_line("QQBot client_secret: ").await?;
            set_extra_string_if_nonempty(p, "client_secret", &secret);
            let markdown = prompt_yes_no("QQBot markdown_support?", true).await?;
            p.extra.insert(
                "markdown_support".to_string(),
                serde_json::Value::Bool(markdown),
            );
        }
        "bluebubbles" => {
            let server_url = prompt_line("BlueBubbles server_url: ").await?;
            set_extra_string_if_nonempty(p, "server_url", &server_url);
            let password = prompt_line("BlueBubbles password: ").await?;
            set_extra_string_if_nonempty(p, "password", &password);
        }
        "email" => {
            let username = prompt_line("Email username/address: ").await?;
            set_extra_string_if_nonempty(p, "username", &username);
            let password = prompt_line("Email password/app password: ").await?;
            set_extra_string_if_nonempty(p, "password", &password);
            let imap_host = prompt_line("Email imap_host: ").await?;
            set_extra_string_if_nonempty(p, "imap_host", &imap_host);
            let smtp_host = prompt_line("Email smtp_host: ").await?;
            set_extra_string_if_nonempty(p, "smtp_host", &smtp_host);
            let imap_port = prompt_line("Email imap_port (default 993): ").await?;
            if let Ok(v) = imap_port.trim().parse::<u16>() {
                p.extra
                    .insert("imap_port".to_string(), serde_json::Value::from(v));
            }
            let smtp_port = prompt_line("Email smtp_port (default 587): ").await?;
            if let Ok(v) = smtp_port.trim().parse::<u16>() {
                p.extra
                    .insert("smtp_port".to_string(), serde_json::Value::from(v));
            }
        }
        "sms" => {
            let sid = prompt_line("Twilio account_sid: ").await?;
            set_extra_string_if_nonempty(p, "account_sid", &sid);
            let auth = prompt_line("Twilio auth_token: ").await?;
            set_extra_string_if_nonempty(p, "auth_token", &auth);
            let from = prompt_line("Twilio from_number (E.164): ").await?;
            set_extra_string_if_nonempty(p, "from_number", &from);
        }
        "homeassistant" => {
            let base_url =
                prompt_line("HomeAssistant base_url (e.g. http://127.0.0.1:8123): ").await?;
            set_extra_string_if_nonempty(p, "base_url", &base_url);
            let token = prompt_line("HomeAssistant long_lived_token: ").await?;
            if !token.trim().is_empty() {
                p.token = Some(token.trim().to_string());
            }
            let webhook_id = prompt_line("HomeAssistant webhook_id (optional): ").await?;
            set_extra_string_if_nonempty(p, "webhook_id", &webhook_id);
        }
        "ntfy" => {
            let topic = prompt_line("ntfy subscribe topic: ").await?;
            set_extra_string_if_nonempty(p, "topic", &topic);
            let server = prompt_line("ntfy server URL (default https://ntfy.sh): ").await?;
            set_extra_string_if_nonempty(p, "server", &server);
            let publish_topic = prompt_line("ntfy publish topic (optional): ").await?;
            set_extra_string_if_nonempty(p, "publish_topic", &publish_topic);
            let token = prompt_line("ntfy auth token (optional): ").await?;
            if !token.trim().is_empty() {
                p.token = Some(token.trim().to_string());
            }
        }
        "webhook" => {
            let secret = prompt_line("Webhook secret: ").await?;
            set_extra_string_if_nonempty(p, "secret", &secret);
            let port = prompt_line("Webhook port (default 9000): ").await?;
            if let Ok(v) = port.trim().parse::<u16>() {
                p.extra
                    .insert("port".to_string(), serde_json::Value::from(v));
            }
            let path = prompt_line("Webhook path (default /webhook): ").await?;
            set_extra_string_if_nonempty(p, "path", &path);
        }
        "api_server" => {
            let host = prompt_line("API server host (default 127.0.0.1): ").await?;
            set_extra_string_if_nonempty(p, "host", &host);
            let port = prompt_line("API server port (default 8090): ").await?;
            if let Ok(v) = port.trim().parse::<u16>() {
                p.extra
                    .insert("port".to_string(), serde_json::Value::from(v));
            }
            let token =
                prompt_line("API server auth_token (required for non-loopback host): ").await?;
            set_extra_string_if_nonempty(p, "auth_token", &token);
        }
        _ => {}
    }
    Ok(())
}

async fn run_gateway_setup(cli: &Cli) -> Result<(), AgentError> {
    println!("Gateway setup wizard");
    println!("--------------------");
    let cfg_path = hermes_state_root(cli).join("config.yaml");
    let disk = load_user_config_file(&cfg_path).map_err(|e| AgentError::Config(e.to_string()))?;
    let platform_catalog: &[(&str, &str)] = &[
        ("weixin", "Weixin"),
        ("qqbot", "QQBot"),
        ("telegram", "Telegram"),
        ("discord", "Discord"),
        ("slack", "Slack"),
        ("matrix", "Matrix"),
        ("mattermost", "Mattermost"),
        ("whatsapp", "WhatsApp"),
        ("signal", "Signal"),
        ("dingtalk", "DingTalk"),
        ("feishu", "Feishu"),
        ("wecom", "WeCom"),
        ("wecom_callback", "WeCom Callback"),
        ("bluebubbles", "BlueBubbles"),
        ("email", "Email"),
        ("sms", "SMS"),
        ("homeassistant", "HomeAssistant"),
        ("ntfy", "ntfy"),
        ("webhook", "Webhook"),
        ("api_server", "API Server"),
    ];
    println!("This wizard configures messaging platforms in config.yaml.");
    println!("Current platform status:");
    for (k, label) in platform_catalog {
        println!("  - {:<13} {}", label, enabled_flag(disk.platforms.get(*k)));
    }
    println!();
    println!("Use SPACE to toggle platforms and ENTER to confirm.");
    let mut pre_selected: HashSet<usize> = HashSet::new();
    for (idx, (key, _)) in platform_catalog.iter().enumerate() {
        if disk
            .platforms
            .get(*key)
            .map(|cfg| cfg.enabled)
            .unwrap_or(false)
        {
            pre_selected.insert(idx);
        }
    }
    let selection_items: Vec<String> = platform_catalog
        .iter()
        .map(|(key, label)| format!("{:<13} {}", label, enabled_flag(disk.platforms.get(*key))))
        .collect();
    let selected_result = hermes_cli::curses_checklist(
        "Select platforms to configure",
        &selection_items,
        &pre_selected,
        Some(&|selected| {
            if selected.is_empty() {
                "none selected".to_string()
            } else {
                format!("{} selected", selected.len())
            }
        }),
    );
    if !selected_result.confirmed {
        println!("Gateway setup cancelled.");
        return Ok(());
    }
    let mut selected: Vec<String> = selected_result
        .selected
        .iter()
        .copied()
        .filter_map(|idx| platform_catalog.get(idx).map(|(key, _)| key.to_string()))
        .collect();
    selected.sort();
    selected.dedup();
    if selected.is_empty() {
        println!("No valid platforms selected.");
        return Ok(());
    }

    // Login writes its own settings. Finish those writes before taking the
    // snapshot so a later login cannot discard earlier platform edits.
    for key in &selected {
        if matches!(key.as_str(), "weixin" | "telegram") {
            run_auth(
                cli.clone(),
                Some("login".to_string()),
                Some(key.clone()),
                None,
                None,
                None,
                None,
                key == "weixin",
            )
            .await?;
        }
    }
    let (mut disk, edit) = hermes_config::UserConfigEdit::open(&cfg_path)
        .map_err(|e| AgentError::Config(e.to_string()))?;
    for key in selected {
        println!();
        println!("Configuring {}...", key);
        match key.as_str() {
            "weixin" => {
                let wx = disk
                    .platforms
                    .entry("weixin".to_string())
                    .or_insert_with(PlatformConfig::default);
                wx.enabled = true;
                println!("Direct message policy: 1)pairing 2)open 3)allowlist 4)disabled");
                let dm_choice = prompt_line("Choose [1-4] (default 1): ").await?;
                match dm_choice.trim() {
                    "2" => {
                        wx.extra
                            .insert("dm_policy".to_string(), serde_json::json!("open"));
                        wx.extra
                            .insert("allow_from".to_string(), serde_json::json!([]));
                    }
                    "3" => {
                        let ids = parse_csv_list(
                            &prompt_line("Allowed Weixin user IDs (comma-separated): ").await?,
                        );
                        wx.extra
                            .insert("dm_policy".to_string(), serde_json::json!("allowlist"));
                        wx.extra.insert(
                            "allow_from".to_string(),
                            serde_json::Value::Array(
                                ids.into_iter().map(serde_json::Value::String).collect(),
                            ),
                        );
                    }
                    "4" => {
                        wx.extra
                            .insert("dm_policy".to_string(), serde_json::json!("disabled"));
                        wx.extra
                            .insert("allow_from".to_string(), serde_json::json!([]));
                    }
                    _ => {
                        wx.extra
                            .insert("dm_policy".to_string(), serde_json::json!("pairing"));
                        wx.extra
                            .insert("allow_from".to_string(), serde_json::json!([]));
                    }
                }
                println!("Group policy: 1)disabled 2)open 3)allowlist");
                let group_choice = prompt_line("Choose [1-3] (default 1): ").await?;
                match group_choice.trim() {
                    "2" => {
                        wx.extra
                            .insert("group_policy".to_string(), serde_json::json!("open"));
                        wx.extra
                            .insert("group_allow_from".to_string(), serde_json::json!([]));
                    }
                    "3" => {
                        let ids = parse_csv_list(
                            &prompt_line("Allowed Weixin group IDs (comma-separated): ").await?,
                        );
                        wx.extra
                            .insert("group_policy".to_string(), serde_json::json!("allowlist"));
                        wx.extra.insert(
                            "group_allow_from".to_string(),
                            serde_json::Value::Array(
                                ids.into_iter().map(serde_json::Value::String).collect(),
                            ),
                        );
                    }
                    _ => {
                        wx.extra
                            .insert("group_policy".to_string(), serde_json::json!("disabled"));
                        wx.extra
                            .insert("group_allow_from".to_string(), serde_json::json!([]));
                    }
                }
                let home = prompt_line("Weixin home channel (optional): ").await?;
                if !home.trim().is_empty() {
                    wx.home_channel = Some(home.trim().to_string());
                }
            }
            "telegram" => {
                let tg = disk
                    .platforms
                    .entry("telegram".to_string())
                    .or_insert_with(PlatformConfig::default);
                tg.enabled = true;
                let polling = prompt_yes_no("Telegram use polling mode?", true).await?;
                tg.extra
                    .insert("polling".to_string(), serde_json::Value::Bool(polling));
                if !polling {
                    let webhook_url = prompt_line("Telegram webhook URL: ").await?;
                    if !webhook_url.trim().is_empty() {
                        tg.webhook_url = Some(webhook_url.trim().to_string());
                    }
                }
                let home = prompt_line("Telegram home channel (optional): ").await?;
                if !home.trim().is_empty() {
                    tg.home_channel = Some(home.trim().to_string());
                }
            }
            other => configure_platform_basic_prompts(&mut disk, other).await?,
        }
    }

    validate_config(&disk).map_err(|e| AgentError::Config(e.to_string()))?;
    edit.save(&disk)
        .map_err(|e| AgentError::Config(e.to_string()))?;

    println!();
    println!("Gateway setup complete.");
    println!("Config saved: {}", cfg_path.display());
    println!("Next step: `reformed gateway start`");
    Ok(())
}

async fn maybe_respond_pending_clarify(
    clarify: &ClarifyDispatcher,
    messages: &[hermes_core::Message],
) -> Option<String> {
    let pending = clarify.take_next().await?;
    let answer = messages
        .iter()
        .rev()
        .find_map(|m| {
            (m.role == MessageRole::User)
                .then(|| m.content.clone())
                .flatten()
        })
        .unwrap_or_default();
    let _ = pending.respond(answer);
    Some("已收到补充说明，正在继续执行任务...".to_string())
}

fn format_gateway_background_review_segment(segment: &str) -> String {
    let trimmed = segment.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with("已保存技能：")
        || trimmed.starts_with("已更新技能：")
        || trimmed.starts_with("已删除技能：")
        || trimmed.starts_with("已更新记忆")
        || trimmed.starts_with("已更新用户画像")
    {
        return trimmed.to_string();
    }
    if let Some(rest) = trimmed.strip_prefix("Skill '") {
        if let Some((name, suffix)) = rest.split_once('\'') {
            let clean_name = name.trim();
            let suffix_lower = suffix.trim().to_ascii_lowercase();
            if !clean_name.is_empty() {
                if suffix_lower.starts_with("created") || suffix_lower.starts_with("auto-created") {
                    return format!("已保存技能：{clean_name}");
                }
                if suffix_lower.starts_with("updated")
                    || suffix_lower.starts_with("patched")
                    || suffix_lower.starts_with("improved")
                {
                    return format!("已更新技能：{clean_name}");
                }
                if suffix_lower.starts_with("deleted") {
                    return format!("已删除技能：{clean_name}");
                }
            }
        }
    }
    match trimmed {
        "Memory updated" => "已更新记忆".to_string(),
        "User profile updated" => "已更新用户画像".to_string(),
        _ => trimmed.to_string(),
    }
}

fn format_gateway_background_review_notice(summary: &str) -> String {
    let trimmed = summary.trim();
    let body = trimmed.strip_prefix("💾").map(str::trim).unwrap_or(trimmed);
    let formatted: Vec<String> = body
        .split(" · ")
        .map(format_gateway_background_review_segment)
        .filter(|s| !s.is_empty())
        .collect();
    if formatted.is_empty() {
        return trimmed.to_string();
    }
    format!("💾 {}", formatted.join(" · "))
}

fn build_gateway_agent_callbacks(
    config: &GatewayConfig,
    gateway: &Arc<Gateway>,
    ctx: &GatewayRuntimeContext,
) -> AgentCallbacks {
    let background_review_callback = gateway_memory_notifications_enabled(config).then(|| {
        let notify = gateway.post_delivery_notify_callback(ctx);
        let cb: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |summary: &str| {
            let localized = format_gateway_background_review_notice(summary);
            notify(&localized);
        });
        cb
    });
    let gateway_for_status = gateway.clone();
    let gateway_for_status_hook = gateway.clone();
    let platform_for_status = ctx.platform.clone();
    let chat_for_status = ctx.chat_id.clone();
    let platform_for_status_hook = ctx.platform.clone();
    let user_for_status_hook = ctx.user_id.clone();
    let session_for_status_hook = ctx.session_key.clone();
    let status_cb = Arc::new(move |event_type: &str, message: &str| {
        if message.trim().is_empty() {
            return;
        }
        let gw = gateway_for_status.clone();
        let platform = platform_for_status.clone();
        let chat_id = chat_for_status.clone();
        let status_key = event_type.to_string();
        let msg = message.to_string();
        tokio::spawn(async move {
            let _ = gw
                .send_or_update_status(&platform, &chat_id, &status_key, &msg, None)
                .await;
        });
        let gw_hook = gateway_for_status_hook.clone();
        let platform = platform_for_status_hook.clone();
        let user_id = user_for_status_hook.clone();
        let session_id = session_for_status_hook.clone();
        let event_type = event_type.to_string();
        let message = message.to_string();
        tokio::spawn(async move {
            gw_hook
                .emit_hook_event(
                    "agent:status",
                    serde_json::json!({
                        "platform": platform,
                        "user_id": user_id,
                        "session_id": session_id,
                        "event_type": event_type,
                        "message": message
                    }),
                )
                .await;
        });
    });
    let tool_events = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let tool_events_for_start = tool_events.clone();
    let tool_progress_mode =
        resolve_gateway_tool_progress_mode(config, &ctx.platform, ctx.tool_progress.as_deref());
    let friendly_tool_labels = config.display.friendly_tool_labels_enabled();
    let tool_progress_seen = Arc::new(Mutex::new(HashSet::<String>::new()));
    let gateway_for_tool_progress = gateway.clone();
    let platform_for_tool_progress = ctx.platform.clone();
    let chat_for_tool_progress = ctx.chat_id.clone();
    let stream_boundary = ctx.stream_segment_boundary.clone();
    let on_tool_start: ToolStartCallback = Box::new(move |name: &str, args: &serde_json::Value| {
        let preview =
            build_tool_label_from_value(name, args, 60, friendly_tool_labels).unwrap_or_default();
        let mut event = serde_json::json!({
            "phase": "start",
            "name": name,
            "emoji": tool_emoji(name)
        });
        if !preview.is_empty() {
            event["preview"] = serde_json::json!(preview);
        }
        if let Ok(mut guard) = tool_events_for_start.lock() {
            guard.push(event);
        }
        let message =
            should_emit_gateway_tool_progress(&tool_progress_mode, name, &tool_progress_seen)
                .then(|| {
                    build_gateway_tool_progress_message_with_labels(
                        &platform_for_tool_progress,
                        name,
                        args,
                        &tool_progress_mode,
                        60,
                        friendly_tool_labels,
                    )
                })
                .flatten();
        if let Some(boundary) = &stream_boundary {
            // Streaming turn: route through the ordered drain loop so the
            // current text segment freezes above this tool message.
            let payload = message.map(|message| {
                let parse_mode =
                    gateway_tool_progress_parse_mode(&platform_for_tool_progress, &message);
                (message, parse_mode)
            });
            boundary.emit(payload);
        } else if let Some(message) = message {
            let gw = gateway_for_tool_progress.clone();
            let platform = platform_for_tool_progress.clone();
            let chat_id = chat_for_tool_progress.clone();
            let parse_mode = gateway_tool_progress_parse_mode(&platform, &message);
            tokio::spawn(async move {
                let _ = gw
                    .send_non_conversational_message(&platform, &chat_id, &message, parse_mode)
                    .await;
            });
        }
    });
    let tool_events_for_complete = tool_events.clone();
    let on_tool_complete: ToolCompleteCallback = Box::new(move |name: &str, result: &str| {
        if let Ok(mut guard) = tool_events_for_complete.lock() {
            guard.push(serde_json::json!({
                "phase": "complete",
                "name": name,
                "emoji": tool_emoji(name),
                "result": truncate_hook_tool_result(result)
            }));
        }
    });
    let tool_events_for_step = tool_events;
    let gateway_for_step_hook = gateway.clone();
    let platform_for_step_hook = ctx.platform.clone();
    let user_for_step_hook = ctx.user_id.clone();
    let session_for_step_hook = ctx.session_key.clone();
    let on_step_complete: Box<dyn Fn(u32) + Send + Sync> = Box::new(move |iteration: u32| {
        let tools = tool_events_for_step
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default();
        let tool_names: Vec<String> = tools
            .iter()
            .filter_map(|v| v.get("name").and_then(|n| n.as_str()).map(str::to_string))
            .collect();
        let gw_hook = gateway_for_step_hook.clone();
        let platform = platform_for_step_hook.clone();
        let user_id = user_for_step_hook.clone();
        let session_id = session_for_step_hook.clone();
        tokio::spawn(async move {
            gw_hook
                .emit_hook_event(
                    "agent:step",
                    serde_json::json!({
                        "platform": platform,
                        "user_id": user_id,
                        "session_id": session_id,
                        "iteration": iteration,
                        "tool_names": tool_names,
                        "tools": tools
                    }),
                )
                .await;
        });
    });
    AgentCallbacks {
        background_review_callback,
        status_callback: Some(status_cb),
        on_tool_start: Some(on_tool_start),
        on_tool_complete: Some(on_tool_complete),
        on_step_complete: Some(on_step_complete),
        ..Default::default()
    }
}

async fn prepare_gateway_agent_turn(
    config: &GatewayConfig,
    runtime_tools: &Arc<ToolRegistry>,
    terminal_backend: &Arc<dyn hermes_core::TerminalBackend>,
    gateway: &Arc<Gateway>,
    ctx: &GatewayRuntimeContext,
    streaming: bool,
) -> (Vec<hermes_core::ToolSchema>, AgentLoop, String) {
    let tool_plan =
        hermes_tool_planning::resolve_platform_tool_plan(config, &ctx.platform, runtime_tools);
    if tool_plan.active {
        tracing::info!(
            platform = %ctx.platform,
            offered_tools = tool_plan.offered.len(),
            deferred_tools = tool_plan.deferred.len(),
            listing_form = tool_plan.listing_form.as_str(),
            listing_tokens = tool_plan.listing_tokens,
            before_schema_bytes = tool_plan.before_schema_bytes,
            after_schema_bytes = tool_plan.after_schema_bytes,
            "Tool deferral active for gateway turn"
        );
    }
    let agent_tools = Arc::new(hermes_app_runtime::bridge_offered_tools_with_deferral(
        runtime_tools,
        &tool_plan,
        &config.tools_config.tool_search,
        gateway_turn_tool_overrides(config, terminal_backend, gateway, ctx),
    ));
    let tool_schemas = tool_plan.offered;
    let effective_model =
        resolve_model_for_gateway(config.model.as_deref().unwrap_or("gpt-5.5"), ctx);
    let tool_defs = tool_definition_summary(&tool_schemas);
    gateway
        .emit_hook_event(
            "agent:tool_definitions",
            serde_json::json!({
                "platform": ctx.platform,
                "chat_id": ctx.chat_id,
                "user_id": ctx.user_id,
                "session_id": ctx.session_key,
                "streaming": streaming,
                "tools": tool_defs
            }),
        )
        .await;
    let callbacks = build_gateway_agent_callbacks(config, gateway, ctx);
    // Keep `/sethome` (`ctx.home`) scoped to tools only so `build_agent_for_gateway_context`
    // never creates or reads a stray `sessions.db` inside a tool working directory, and
    // resolve stored system prompts by logical session UUID rather than reusable session_key.
    let mut agent_ctx = ctx.clone();
    agent_ctx.home = None;
    if let Some(logical_id) = ctx
        .logical_session_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        agent_ctx.session_key = logical_id.to_string();
    }
    let agent =
        build_agent_for_gateway_context(config, &agent_ctx, agent_tools).with_callbacks(callbacks);
    let (turns_since_memory, iters_since_skill) = ctx.evolution_counters();
    agent.set_evolution_counters(turns_since_memory, iters_since_skill);
    if let Some(registration) = ctx.busy_control.clone() {
        let _ = registration
            .attach(Arc::new(GatewayAgentBusyControl::new(
                agent.interrupt.clone(),
            )))
            .await;
    }
    (tool_schemas, agent, effective_model)
}

fn handle_gateway_stream_chunk(
    chunk: StreamChunk,
    ui_state: &Mutex<(bool, bool)>,
    emit: &dyn Fn(String),
) {
    let Some(delta) = chunk.delta else {
        return;
    };
    if let Some(control) = delta
        .extra
        .as_ref()
        .and_then(|e| e.get("control"))
        .and_then(|v| v.as_str())
    {
        if control == "mute_post_response" {
            let enabled = delta
                .extra
                .as_ref()
                .and_then(|e| e.get("enabled"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if let Ok(mut st) = ui_state.lock() {
                st.0 = enabled;
            }
        } else if control == "stream_break" {
            if let Ok(mut st) = ui_state.lock() {
                st.1 = true;
            }
        }
    }
    if let Some(text) = delta.content {
        if let Ok(mut st) = ui_state.lock() {
            if st.0 {
                return;
            }
            if st.1 {
                emit("\n\n".to_string());
                st.1 = false;
            }
        }
        emit(text);
    }
}

fn gateway_turn_err(e: impl std::fmt::Display) -> hermes_gateway::GatewayError {
    hermes_gateway::GatewayError::Platform(e.to_string())
}

fn gateway_session_persist_home(config: &GatewayConfig, state_root: &Path) -> PathBuf {
    config
        .home_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| state_root.to_path_buf())
}

fn strip_leading_system_messages_for_hydration(
    mut messages: Vec<hermes_core::Message>,
) -> Vec<hermes_core::Message> {
    let first_non_system = messages
        .iter()
        .position(|m| m.role != hermes_core::MessageRole::System)
        .unwrap_or(messages.len());
    if first_non_system > 0 {
        messages.drain(..first_non_system);
    }
    messages
}

fn to_gateway_summary(
    summary: hermes_agent::session_persistence::GatewaySessionSummary,
) -> hermes_gateway::gateway::PersistedSessionSummary {
    hermes_gateway::gateway::PersistedSessionSummary {
        id: summary.id,
        session_key: summary.session_key,
        platform: summary.platform,
        chat_id: summary.chat_id,
        user_id: summary.user_id,
        title: summary.title,
        created_at: summary.created_at,
        updated_at: summary.updated_at,
        message_count: summary.message_count,
        preview: summary.preview,
        ended_at: summary.ended_at,
        end_reason: summary.end_reason,
    }
}

fn to_agent_session_query(
    query: &hermes_gateway::gateway::SessionListQuery,
) -> hermes_agent::session_persistence::GatewaySessionQuery {
    hermes_agent::session_persistence::GatewaySessionQuery {
        platform: query.platform.clone(),
        chat_id: query.chat_id.clone(),
        user_id: query.user_id.clone(),
        session_key: query.session_key.clone(),
        allow_all: query.allow_all,
        include_unnamed: query.include_unnamed,
        search_query: query.search_query.clone(),
        limit: query.limit,
    }
}

struct SqliteGatewaySessionStore {
    persist_home: PathBuf,
}

impl SqliteGatewaySessionStore {
    fn new(persist_home: PathBuf) -> Self {
        Self { persist_home }
    }

    fn persistence(&self) -> SessionPersistence {
        SessionPersistence::new(&self.persist_home)
    }
}

impl hermes_gateway::gateway::GatewaySessionStore for SqliteGatewaySessionStore {
    fn load_routes(&self) -> Result<Vec<hermes_gateway::gateway::HydratedGatewayRoute>, String> {
        let rows = self
            .persistence()
            .load_gateway_routes()
            .map_err(|e| e.to_string())?;
        let mut hydrated = Vec::with_capacity(rows.len());
        for (route, messages) in rows {
            let now = jiff::Timestamp::now();
            let created_at = hermes_core::time::parse_rfc3339(&route.created_at).unwrap_or(now);
            let last_active_at =
                hermes_core::time::parse_rfc3339(&route.updated_at).unwrap_or(created_at);
            hydrated.push(hermes_gateway::gateway::HydratedGatewayRoute {
                session_key: route.session_key,
                logical_session_id: route.logical_session_id,
                platform: route.platform,
                chat_id: route.chat_id,
                user_id: route.user_id,
                title: route.title,
                created_at,
                last_active_at,
                messages: strip_leading_system_messages_for_hydration(messages),
                overrides: hermes_gateway::gateway::PersistedSessionOverrides {
                    model: route.model,
                    provider: route.provider,
                    personality: route.personality,
                    service_tier: route.service_tier,
                    reasoning: route.reasoning,
                    yolo: route.yolo,
                },
            });
        }
        Ok(hydrated)
    }

    fn list_sessions(
        &self,
        query: &hermes_gateway::gateway::SessionListQuery,
    ) -> Result<Vec<hermes_gateway::gateway::PersistedSessionSummary>, String> {
        self.persistence()
            .list_gateway_sessions(&to_agent_session_query(query))
            .map(|rows| rows.into_iter().map(to_gateway_summary).collect())
            .map_err(|e| e.to_string())
    }

    fn load_session(
        &self,
        session_id: &str,
    ) -> Result<Option<hermes_gateway::gateway::PersistedSessionRecord>, String> {
        self.persistence()
            .load_gateway_session_record(session_id)
            .map(|opt| {
                opt.map(
                    |(summary, messages)| hermes_gateway::gateway::PersistedSessionRecord {
                        summary: to_gateway_summary(summary),
                        messages,
                    },
                )
            })
            .map_err(|e| e.to_string())
    }

    fn resolve_target(
        &self,
        query: &hermes_gateway::gateway::SessionListQuery,
        target: &str,
    ) -> Result<Option<hermes_gateway::gateway::PersistedSessionSummary>, String> {
        self.persistence()
            .resolve_gateway_session_target(&to_agent_session_query(query), target)
            .map(|opt| opt.map(to_gateway_summary))
            .map_err(|e| e.to_string())
    }

    fn record_reset(
        &self,
        record: &hermes_gateway::gateway::SessionResetRecord,
    ) -> Result<(), String> {
        self.persistence()
            .record_gateway_session_reset(
                &record.session_key,
                record.old_session_id.as_deref(),
                &record.new_session_id,
                &record.platform,
                &record.chat_id,
                &record.user_id,
            )
            .map_err(|e| e.to_string())
    }

    fn record_switch(
        &self,
        record: &hermes_gateway::gateway::SessionSwitchRecord,
    ) -> Result<(), String> {
        self.persistence()
            .record_gateway_session_switch(
                &record.session_key,
                record.old_session_id.as_deref(),
                &record.target_session_id,
                &record.platform,
                &record.chat_id,
                &record.user_id,
            )
            .map_err(|e| e.to_string())
    }

    fn update_title(
        &self,
        session_key: &str,
        logical_session_id: &str,
        platform: &str,
        chat_id: &str,
        user_id: &str,
        title: Option<&str>,
    ) -> Result<(), String> {
        self.persistence()
            .update_gateway_session_title(
                session_key,
                logical_session_id,
                platform,
                chat_id,
                user_id,
                title,
            )
            .map_err(|e| e.to_string())
    }

    fn update_route_overrides(
        &self,
        session_key: &str,
        logical_session_id: &str,
        platform: &str,
        chat_id: &str,
        user_id: &str,
        title: Option<&str>,
        overrides: &hermes_gateway::gateway::PersistedSessionOverrides,
    ) -> Result<(), String> {
        let now = hermes_core::time::now_rfc3339();
        let row = hermes_agent::session_persistence::GatewayRoutingRow {
            session_key: session_key.to_string(),
            logical_session_id: logical_session_id.to_string(),
            platform: platform.to_string(),
            chat_id: chat_id.to_string(),
            user_id: user_id.to_string(),
            title: title.map(ToOwned::to_owned),
            model: overrides.model.clone(),
            provider: overrides.provider.clone(),
            personality: overrides.personality.clone(),
            service_tier: overrides.service_tier.clone(),
            reasoning: overrides.reasoning,
            yolo: overrides.yolo,
            created_at: now.clone(),
            updated_at: now,
        };
        self.persistence()
            .upsert_gateway_route(&row)
            .map_err(|e| e.to_string())
    }
}

async fn persist_gateway_turn_result(
    persist_home: &Path,
    gateway: &Gateway,
    ctx: &GatewayRuntimeContext,
    result: &hermes_core::AgentResult,
    effective_model: &str,
) -> bool {
    let logical_id = ctx
        .logical_session_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .unwrap_or(ctx.session_key.trim());
    if logical_id.is_empty() {
        return false;
    }
    if !gateway.is_turn_context_current(ctx).await {
        tracing::debug!(
            platform = %ctx.platform,
            session_key = %ctx.session_key,
            logical_session_id = %logical_id,
            "skipping stale gateway turn persistence after session rotation"
        );
        return false;
    }
    if ctx.session_key.trim().is_empty() {
        persist_gateway_result(
            persist_home.to_str(),
            logical_id,
            result,
            effective_model,
            &ctx.platform,
        );
        return true;
    }
    let now = hermes_core::time::now_rfc3339();
    let current_yolo = gateway.current_session_yolo_for_context(ctx).await;
    let route = hermes_agent::session_persistence::GatewayRoutingRow {
        session_key: ctx.session_key.clone(),
        logical_session_id: logical_id.to_string(),
        platform: ctx.platform.clone(),
        chat_id: ctx.chat_id.clone(),
        user_id: ctx.user_id.clone(),
        title: None,
        model: ctx.model_override.clone(),
        provider: ctx.provider.clone(),
        personality: ctx.personality.clone(),
        service_tier: ctx.service_tier_override.clone(),
        reasoning: ctx.reasoning,
        yolo: current_yolo,
        created_at: now.clone(),
        updated_at: now,
    };
    let generation = ctx.session_generation.clone();
    match SessionPersistence::new(persist_home).persist_gateway_turn_if(
        &route,
        result,
        Some(effective_model),
        || generation.as_ref().is_none_or(|g| !g.is_retired()),
    ) {
        Ok(persisted) => {
            if !persisted {
                tracing::debug!(
                    platform = %ctx.platform,
                    session_key = %ctx.session_key,
                    logical_session_id = %logical_id,
                    "skipped stale gateway turn persistence inside transaction"
                );
            }
            persisted
        }
        Err(err) => {
            tracing::warn!("failed to save a {} session: {}", ctx.platform, err);
            false
        }
    }
}

#[cfg(test)]
fn build_gateway_message_handlers(
    config: Arc<GatewayConfig>,
    tool_registry: Arc<ToolRegistry>,
    terminal_backend: Arc<dyn hermes_core::TerminalBackend>,
    gateway: Arc<Gateway>,
    clarify_dispatcher: ClarifyDispatcher,
) -> (
    hermes_gateway::gateway::MessageHandlerWithContext,
    hermes_gateway::gateway::StreamingMessageHandlerWithContext,
) {
    let persist_home = gateway_session_persist_home(config.as_ref(), &hermes_home());
    build_gateway_message_handlers_with_home(
        config,
        tool_registry,
        terminal_backend,
        gateway,
        clarify_dispatcher,
        persist_home,
    )
}

fn build_gateway_message_handlers_with_home(
    config: Arc<GatewayConfig>,
    tool_registry: Arc<ToolRegistry>,
    terminal_backend: Arc<dyn hermes_core::TerminalBackend>,
    gateway: Arc<Gateway>,
    clarify_dispatcher: ClarifyDispatcher,
    persist_home: PathBuf,
) -> (
    hermes_gateway::gateway::MessageHandlerWithContext,
    hermes_gateway::gateway::StreamingMessageHandlerWithContext,
) {
    let tool_registry_for_msg = tool_registry.clone();
    let tool_registry_for_stream = tool_registry;
    let terminal_for_msg = terminal_backend.clone();
    let terminal_for_stream = terminal_backend;
    let clarify_for_msg = clarify_dispatcher.clone();
    let clarify_for_stream = clarify_dispatcher;
    let config_arc = config.clone();
    let config_arc_stream = config;
    let gateway_for_review = gateway.clone();
    let gateway_for_review_stream = gateway;
    let persist_home_msg = persist_home.clone();
    let persist_home_stream = persist_home;
    let msg_handler: hermes_gateway::gateway::MessageHandlerWithContext =
        Arc::new(move |messages, ctx| {
            let config = config_arc.clone();
            let runtime_tools = tool_registry_for_msg.clone();
            let terminal_backend = terminal_for_msg.clone();
            let gateway_for_review = gateway_for_review.clone();
            let clarify = clarify_for_msg.clone();
            let persist_home = persist_home_msg.clone();
            Box::pin(async move {
                if let Some(reply) = maybe_respond_pending_clarify(&clarify, &messages).await {
                    return Ok(reply);
                }
                let (tool_schemas, agent, effective_model) = prepare_gateway_agent_turn(
                    config.as_ref(),
                    &runtime_tools,
                    &terminal_backend,
                    &gateway_for_review,
                    &ctx,
                    false,
                )
                .await;
                let result = agent
                    .run(messages, Some(tool_schemas))
                    .await
                    .map_err(gateway_turn_err)?;
                let (turns_since_memory, iters_since_skill) = agent.evolution_counters_snapshot();
                ctx.set_evolution_counters(turns_since_memory, iters_since_skill);
                ctx.add_session_spent_usd(result.session_cost_usd);
                let persistable = strip_multimodal_images_for_persistence(&result);
                persist_gateway_turn_result(
                    &persist_home,
                    &gateway_for_review,
                    &ctx,
                    &persistable,
                    &effective_model,
                )
                .await;
                Ok(extract_last_assistant_reply(&result.messages))
            })
        });
    let stream_handler: hermes_gateway::gateway::StreamingMessageHandlerWithContext =
        Arc::new(move |messages, ctx, on_chunk| {
            let config = config_arc_stream.clone();
            let runtime_tools = tool_registry_for_stream.clone();
            let terminal_backend = terminal_for_stream.clone();
            let gateway_for_review = gateway_for_review_stream.clone();
            let clarify = clarify_for_stream.clone();
            let persist_home = persist_home_stream.clone();
            Box::pin(async move {
                if let Some(reply) = maybe_respond_pending_clarify(&clarify, &messages).await {
                    return Ok(reply);
                }
                let (tool_schemas, agent, effective_model) = prepare_gateway_agent_turn(
                    config.as_ref(),
                    &runtime_tools,
                    &terminal_backend,
                    &gateway_for_review,
                    &ctx,
                    true,
                )
                .await;
                let emit = on_chunk.clone();
                let ui_state = Arc::new(Mutex::new((false, false))); // (muted, needs_break)
                let ui_state_cb = ui_state.clone();
                let stream_cb: Box<dyn Fn(StreamChunk) + Send + Sync> =
                    Box::new(move |chunk: StreamChunk| {
                        handle_gateway_stream_chunk(chunk, &ui_state_cb, &*emit);
                    });

                let result = agent
                    .run_stream(messages, Some(tool_schemas), Some(stream_cb))
                    .await
                    .map_err(gateway_turn_err)?;
                let (turns_since_memory, iters_since_skill) = agent.evolution_counters_snapshot();
                ctx.set_evolution_counters(turns_since_memory, iters_since_skill);
                ctx.add_session_spent_usd(result.session_cost_usd);
                let persistable = strip_multimodal_images_for_persistence(&result);
                persist_gateway_turn_result(
                    &persist_home,
                    &gateway_for_review,
                    &ctx,
                    &persistable,
                    &effective_model,
                )
                .await;
                Ok(extract_last_assistant_reply(&result.messages))
            })
        });
    (msg_handler, stream_handler)
}

#[cfg(all(test, any(coverage, feature = "coverage-gen")))]
#[path = "gateway_command_coverage_gen.rs"]
mod coverage_gen_main_gateway_command;

#[cfg(test)]
mod gateway_command_cov_tests {
    use super::*;

    fn cli_with_dir(dir: &Path) -> Cli {
        let mut cli = <Cli as clap::Parser>::try_parse_from(["reformed"]).unwrap();
        cli.config_dir = Some(dir.to_str().unwrap().to_string());
        cli
    }

    #[tokio::test]
    async fn gateway_actions_clarify_callbacks_stream_chunks_and_up() {
        let tmp = tempfile::tempdir().unwrap();
        #[cfg(not(target_os = "macos"))]
        {
            for action in ["install", "uninstall", "migrate-legacy"] {
                run_gateway(
                    cli_with_dir(tmp.path()),
                    Some(action.to_string()),
                    None,
                    false,
                    false,
                    false,
                    None,
                    false,
                    true,
                    false,
                    false,
                )
                .await
                .unwrap();
            }
            run_up(false, true).await.unwrap();
            run_up(false, false).await.unwrap();
        }

        // Enabled platform with missing secret fails adapter registration
        std::fs::write(
            tmp.path().join("config.yaml"),
            "platforms:\n  webhook:\n    enabled: true\n",
        )
        .unwrap();
        let pid_path = gateway_pid_path_for_cli(&cli_with_dir(tmp.path()));
        if let Some(parent) = pid_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&pid_path, "2147483647\n").unwrap();
        assert!(run_gateway(
            cli_with_dir(tmp.path()),
            Some("run".to_string()),
            None,
            false,
            false,
            false,
            None,
            false,
            false,
            false,
            false,
        )
        .await
        .is_err());

        // Clarify helper
        let clarify = ClarifyDispatcher::new();
        let backend = hermes_gateway::tool_backends::ChannelClarifyBackend::new(clarify.clone());
        let ask = tokio::spawn(async move {
            use hermes_tools::ClarifyBackend;
            backend.ask("question?", None).await
        });
        while clarify.pending().await == 0 {
            tokio::task::yield_now().await;
        }
        let reply =
            maybe_respond_pending_clarify(&clarify, &[hermes_core::Message::user("answer-1")])
                .await;
        assert!(reply.unwrap().contains("已收到补充说明"));
        assert!(ask
            .await
            .unwrap()
            .unwrap()
            .contains("\"answer\":\"answer-1\""));

        // Callbacks helper (empty status message returns early)
        let sessions = Arc::new(SessionManager::new(Default::default()));
        let dm = DmManager::new(
            HashSet::new(),
            HashSet::new(),
            UnauthorizedDmBehavior::Ignore,
        );
        let gw = Arc::new(Gateway::new(sessions, dm, RuntimeGatewayConfig::default()));
        let ctx = GatewayRuntimeContext {
            platform: "telegram".into(),
            chat_id: "c1".into(),
            user_id: "u1".into(),
            session_key: "s1".into(),
            ..Default::default()
        };
        let cbs = build_gateway_agent_callbacks(&GatewayConfig::default(), &gw, &ctx);
        (cbs.status_callback.unwrap())("info", "   ");
        (cbs.on_tool_start.unwrap())("read_file", &serde_json::json!({"path": "a.txt"}));
        let mut ctx_off = ctx.clone();
        ctx_off.tool_progress = Some("off".into());
        let cbs_off = build_gateway_agent_callbacks(&GatewayConfig::default(), &gw, &ctx_off);
        (cbs_off.on_tool_start.unwrap())("read_file", &serde_json::json!({"path": "a.txt"}));

        let tools = Arc::new(ToolRegistry::new());
        let term = build_terminal_backend(&GatewayConfig::default());
        let _ =
            prepare_gateway_agent_turn(&GatewayConfig::default(), &tools, &term, &gw, &ctx, false)
                .await;
        assert!(gateway_turn_err("boom").to_string().contains("boom"));

        let clarify_h = ClarifyDispatcher::new();
        let (msg_handler, stream_handler) = build_gateway_message_handlers(
            Arc::new(GatewayConfig::default()),
            tools,
            term,
            gw.clone(),
            clarify_h.clone(),
        );
        let noop: Arc<dyn Fn(String) + Send + Sync> = Arc::new(|_| {});
        noop(String::new());
        for is_stream in [false, true] {
            let backend =
                hermes_gateway::tool_backends::ChannelClarifyBackend::new(clarify_h.clone());
            let ask = tokio::spawn(async move {
                use hermes_tools::ClarifyBackend;
                backend.ask("q?", None).await
            });
            while clarify_h.pending().await == 0 {
                tokio::task::yield_now().await;
            }
            let reply = if is_stream {
                stream_handler(
                    vec![hermes_core::Message::user("ans")],
                    ctx.clone(),
                    noop.clone(),
                )
                .await
                .unwrap()
            } else {
                msg_handler(vec![hermes_core::Message::user("ans")], ctx.clone())
                    .await
                    .unwrap()
            };
            assert!(reply.contains("已收到补充说明"));
            let _ = ask.await.unwrap().unwrap();
        }

        // Stream chunk helper (mute_post_response + stream_break)
        let ui_state = Mutex::new((false, false));
        let emitted = std::sync::Mutex::new(Vec::<String>::new());
        let emit = |s: String| emitted.lock().unwrap().push(s);
        handle_gateway_stream_chunk(
            StreamChunk {
                delta: Some(hermes_core::StreamDelta {
                    content: Some("suppressed".into()),
                    tool_calls: None,
                    extra: Some(
                        serde_json::json!({"control": "mute_post_response", "enabled": true}),
                    ),
                }),
                finish_reason: None,
                usage: None,
            },
            &ui_state,
            &emit,
        );
        handle_gateway_stream_chunk(
            StreamChunk {
                delta: Some(hermes_core::StreamDelta {
                    content: None,
                    tool_calls: None,
                    extra: Some(
                        serde_json::json!({"control": "mute_post_response", "enabled": false}),
                    ),
                }),
                finish_reason: None,
                usage: None,
            },
            &ui_state,
            &emit,
        );
        handle_gateway_stream_chunk(
            StreamChunk {
                delta: Some(hermes_core::StreamDelta {
                    content: Some("after-break".into()),
                    tool_calls: None,
                    extra: Some(serde_json::json!({"control": "stream_break"})),
                }),
                finish_reason: None,
                usage: None,
            },
            &ui_state,
            &emit,
        );
        handle_gateway_stream_chunk(
            StreamChunk {
                delta: Some(hermes_core::StreamDelta {
                    content: Some("plain".into()),
                    tool_calls: None,
                    extra: Some(serde_json::json!({"control": "noop"})),
                }),
                finish_reason: None,
                usage: None,
            },
            &ui_state,
            &emit,
        );
        assert_eq!(
            *emitted.lock().unwrap(),
            vec!["\n\n", "after-break", "plain"]
        );

        let poisoned = Mutex::new((false, false));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = poisoned.lock().unwrap();
            panic!("poison");
        }));
        handle_gateway_stream_chunk(
            StreamChunk {
                delta: Some(hermes_core::StreamDelta {
                    content: Some("poisoned-ok".into()),
                    tool_calls: None,
                    extra: None,
                }),
                finish_reason: None,
                usage: None,
            },
            &poisoned,
            &emit,
        );
        assert_eq!(
            emitted.lock().unwrap().last().map(String::as_str),
            Some("poisoned-ok")
        );
    }

    #[test]
    fn sessions_auto_maintenance_prunes_with_and_without_vacuum() {
        for vacuum in [false, true] {
            let db_dir = tempfile::tempdir().unwrap();
            let store = SessionPersistence::new(db_dir.path());
            store
                .persist_session(
                    "expired-gw",
                    &[hermes_core::Message::user("old")],
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
            let conn = rusqlite::Connection::open(store.db_path()).unwrap();
            conn.execute(
                "UPDATE sessions SET updated_at = 1 WHERE id = 'expired-gw'",
                [],
            )
            .unwrap();
            drop(conn);
            let mut cfg = GatewayConfig {
                home_dir: Some(db_dir.path().display().to_string()),
                ..Default::default()
            };
            cfg.sessions.auto_prune = true;
            cfg.sessions.retention_days = 1;
            cfg.sessions.min_interval_hours = 0;
            cfg.sessions.vacuum_after_prune = vacuum;
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::TRACE)
                .with_writer(std::io::sink)
                .finish();
            tracing::subscriber::with_default(subscriber, || {
                run_sessions_db_auto_maintenance(&cfg);
            });
            let verify = rusqlite::Connection::open(store.db_path()).unwrap();
            let remaining: i64 = verify
                .query_row(
                    "SELECT COUNT(*) FROM sessions WHERE id = 'expired-gw'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(remaining, 0);
        }
    }

    #[tokio::test]
    async fn gateway_command_recovery_and_shutdown_helpers_cover_error_paths() {
        log_recovered_pending_replies(0);
        log_recovered_pending_replies(2);

        let err = await_gateway_shutdown::<std::future::Ready<()>>(Err(AgentError::Io(
            "signal install failed".into(),
        )))
        .await
        .unwrap_err();
        assert!(
            matches!(&err, AgentError::Io(msg) if msg == "signal install failed"),
            "{err:?}"
        );

        let dir = tempfile::tempdir().unwrap();
        let pid_path = dir.path().join("gateway.pid");
        std::fs::write(&pid_path, "12345").unwrap();
        finish_gateway_pid_terminate(12345, &pid_path, Err(std::io::Error::other("EPERM")));
        assert!(pid_path.exists());

        #[cfg(any(unix, windows))]
        {
            handle_desktop_runtime_serve_result::<&str>(Ok(()), &pid_path)
                .await
                .unwrap();
            let err = handle_desktop_runtime_serve_result(Err("socket bind failed"), &pid_path)
                .await
                .unwrap_err();
            assert!(
                matches!(&err, AgentError::Config(msg) if msg == "Desktop local runtime: socket bind failed"),
                "{err:?}"
            );
            assert!(!pid_path.exists());
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn ensure_starts_no_gateway_when_its_streams_stay_attached() {
        let (line, code) = ensure_verdict_after(
            Err(std::io::Error::other("stream busy")),
            std::time::Duration::ZERO,
        );
        assert_eq!(code, 7);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line).unwrap(),
            serde_json::json!({
                "client_code_sha": null, "detail": "stream busy", "endpoint": null,
                "reason_code": "runtime_start_failed", "state": "inaccessible"
            })
        );
    }

    #[cfg(windows)]
    #[test]
    fn absent_streams_are_skipped_and_an_unusable_one_is_reported() {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;

        let absent = std::ptr::null_mut();
        stop_inheriting([absent, INVALID_HANDLE_VALUE, absent]).unwrap();
        let file = tempfile::tempfile().unwrap();
        stop_inheriting([file.as_raw_handle(), absent, absent]).unwrap();
        // The low 2 bits of a handle are tags, so this value names no object.
        let unusable = std::ptr::without_provenance_mut(1);
        assert!(stop_inheriting([absent, absent, unusable]).is_err());
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn windows_local_mode_off_only_where_no_control_pipe_can_exist() {
        // A share is refused from its path alone, before any access.
        let share = Path::new(r"\\localhost\share\agent");
        assert!(claim_desktop_runtime(share).unwrap().is_none());
        windows_gateway_status(share).unwrap();
        stop_windows_gateway(share).await.unwrap();
        // A held pipe name refuses a second run, whoever holds it.
        let dir = tempfile::tempdir().unwrap();
        windows_gateway_status(dir.path()).unwrap();
        let _held = claim_desktop_runtime(dir.path()).unwrap().expect("held");
        let err = claim_desktop_runtime(dir.path()).err().expect("refused");
        assert!(
            matches!(&err, AgentError::Config(msg) if msg.starts_with("Desktop local runtime: ")),
            "{err:?}"
        );
        // A home that is not a directory is an error, not a quiet fallback.
        let file = dir.path().join("not-a-profile");
        std::fs::write(&file, b"untouched").unwrap();
        assert!(claim_desktop_runtime(&file).is_err());
    }

    #[tokio::test]
    async fn c2_sethome_never_creates_sessions_db_in_cwd_and_sqlite_store_hydrates_on_restart() {
        let home_dir = tempfile::tempdir().unwrap();
        let cwd_dir = tempfile::tempdir().unwrap();

        let cfg = GatewayConfig {
            home_dir: Some(home_dir.path().display().to_string()),
            ..Default::default()
        };
        let persist_home = gateway_session_persist_home(&cfg, home_dir.path());
        assert_eq!(persist_home, home_dir.path());

        let logical_uuid = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
        let sessions = Arc::new(SessionManager::new(Default::default()));
        let dm = DmManager::new(
            HashSet::new(),
            HashSet::new(),
            UnauthorizedDmBehavior::Ignore,
        );
        let gw = Arc::new(Gateway::new(sessions, dm, RuntimeGatewayConfig::default()));
        let tools = Arc::new(ToolRegistry::new());
        let term = build_terminal_backend(&cfg);

        // Simulate `/sethome /tmp/test-cwd` setting `ctx.home` to cwd_dir.
        let ctx = GatewayRuntimeContext {
            platform: "telegram".into(),
            chat_id: "555".into(),
            user_id: "u555".into(),
            session_key: "telegram:555".into(),
            logical_session_id: Some(logical_uuid.into()),
            home: Some(cwd_dir.path().display().to_string()),
            model: Some("test-model".into()),
            model_override: Some("test-model".into()),
            reasoning: true,
            ..Default::default()
        };

        // Running turn preparation with ctx.home set must NOT create sessions.db in cwd_dir.
        let _ = prepare_gateway_agent_turn(&cfg, &tools, &term, &gw, &ctx, false).await;
        assert!(
            !cwd_dir.path().join("sessions.db").exists(),
            "prepare_gateway_agent_turn must never create sessions.db inside /sethome cwd"
        );

        let result = hermes_core::AgentResult {
            messages: vec![
                hermes_core::Message::system("system prompt"),
                hermes_core::Message::user("remember token XYZZY"),
                hermes_core::Message::assistant("Token XYZZY remembered"),
            ],
            ..Default::default()
        };
        assert!(persist_gateway_turn_result(&persist_home, &gw, &ctx, &result, "test-model").await);

        assert!(
            !cwd_dir.path().join("sessions.db").exists(),
            "/sethome cwd must never contain sessions.db"
        );
        assert!(
            home_dir.path().join("sessions.db").exists(),
            "sessions.db must be written under configured home_dir"
        );

        // Verify persisted row is keyed by logical UUID (NOT ctx.session_key).
        let sp = SessionPersistence::new(home_dir.path());
        assert!(sp.load_session("telegram:555").unwrap().is_empty());
        assert_eq!(sp.load_session(logical_uuid).unwrap().len(), 3);

        // Simulate clean restart with fresh Gateway + SqliteGatewaySessionStore hydration.
        let sessions2 = Arc::new(SessionManager::new(Default::default()));
        let dm2 = DmManager::new(
            HashSet::new(),
            HashSet::new(),
            UnauthorizedDmBehavior::Ignore,
        );
        let gw2 = Arc::new(Gateway::new(
            Arc::clone(&sessions2),
            dm2,
            RuntimeGatewayConfig::default(),
        ));
        gw2.set_session_store(Arc::new(SqliteGatewaySessionStore::new(
            home_dir.path().to_path_buf(),
        )))
        .await;
        let hydrated = gw2.hydrate_from_session_store().await.unwrap();
        assert_eq!(hydrated, 1);

        let restored = sessions2.get_session("telegram:555").await.unwrap();
        assert_eq!(restored.id, logical_uuid);
        // Leading system prompt stripped during hydration; user + assistant preserved.
        assert_eq!(restored.messages.len(), 2);
        assert_eq!(
            restored.messages[0].content.as_deref(),
            Some("remember token XYZZY")
        );
        assert_eq!(
            gw2.effective_model_for_session("telegram", "555", "u555")
                .await
                .as_deref(),
            Some("test-model")
        );
    }

    struct StubTelegramAdapter {
        sent: Arc<Mutex<Vec<(String, String)>>>,
    }

    impl StubTelegramAdapter {
        fn new() -> (Arc<Self>, Arc<Mutex<Vec<(String, String)>>>) {
            let sent = Arc::new(Mutex::new(Vec::new()));
            (
                Arc::new(Self {
                    sent: Arc::clone(&sent),
                }),
                sent,
            )
        }
    }

    #[async_trait::async_trait]
    impl hermes_core::traits::PlatformAdapter for StubTelegramAdapter {
        async fn start(&self) -> Result<(), hermes_core::errors::GatewayError> {
            Ok(())
        }
        async fn stop(&self) -> Result<(), hermes_core::errors::GatewayError> {
            Ok(())
        }
        async fn send_message(
            &self,
            chat_id: &str,
            text: &str,
            _parse_mode: Option<hermes_core::traits::ParseMode>,
        ) -> Result<(), hermes_core::errors::GatewayError> {
            self.sent
                .lock()
                .unwrap()
                .push((chat_id.to_string(), text.to_string()));
            Ok(())
        }
        async fn edit_message(
            &self,
            _chat_id: &str,
            _message_id: &str,
            _text: &str,
        ) -> Result<(), hermes_core::errors::GatewayError> {
            Ok(())
        }
        async fn send_file(
            &self,
            _chat_id: &str,
            _path: &str,
            _caption: Option<&str>,
        ) -> Result<(), hermes_core::errors::GatewayError> {
            Ok(())
        }
        fn is_running(&self) -> bool {
            true
        }
        fn platform_name(&self) -> &str {
            "telegram"
        }
    }

    fn telegram_dm(
        chat_id: &str,
        user_id: &str,
        text: &str,
    ) -> hermes_gateway::gateway::IncomingMessage {
        hermes_gateway::gateway::IncomingMessage {
            platform: "telegram".into(),
            chat_id: chat_id.into(),
            user_id: user_id.into(),
            text: text.into(),
            message_id: None,
            thread_id: None,
            is_dm: true,
        }
    }

    async fn make_sqlite_test_gateway(
        home: &Path,
        runtime_cfg: RuntimeGatewayConfig,
    ) -> (
        Arc<Gateway>,
        Arc<SessionManager>,
        Arc<Mutex<Vec<(String, String)>>>,
    ) {
        let sessions = Arc::new(SessionManager::new(Default::default()));
        let mut dm = DmManager::with_pair_behavior();
        dm.authorize_user("u1");
        dm.authorize_user("u2");
        let gw = Arc::new(Gateway::new(Arc::clone(&sessions), dm, runtime_cfg));
        let (adapter, sent) = StubTelegramAdapter::new();
        gw.register_adapter("telegram", adapter).await;
        gw.set_session_store(Arc::new(SqliteGatewaySessionStore::new(home.to_path_buf())))
            .await;
        (gw, sessions, sent)
    }

    #[tokio::test]
    async fn p0_3_mid_turn_new_prevents_stale_turn_from_reverting_route_title_or_reopening_ended_session(
    ) {
        let home_dir = tempfile::tempdir().unwrap();
        let persist_home = home_dir.path().to_path_buf();
        let (gw, sessions, sent) =
            make_sqlite_test_gateway(&persist_home, RuntimeGatewayConfig::default()).await;

        let turn2_started = Arc::new(tokio::sync::Notify::new());
        let release_turn2 = Arc::new(tokio::sync::Notify::new());
        let persist_outcomes = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));

        let gw_handler = Arc::clone(&gw);
        let persist_home_handler = persist_home.clone();
        let turn2_started_h = Arc::clone(&turn2_started);
        let release_turn2_h = Arc::clone(&release_turn2);
        let outcomes_h = Arc::clone(&persist_outcomes);
        gw.set_message_handler_with_context(Arc::new(move |mut messages, ctx| {
            let gw_inner = Arc::clone(&gw_handler);
            let persist_home = persist_home_handler.clone();
            let turn2_started = Arc::clone(&turn2_started_h);
            let release_turn2 = Arc::clone(&release_turn2_h);
            let outcomes = Arc::clone(&outcomes_h);
            Box::pin(async move {
                let last_user = messages
                    .iter()
                    .rev()
                    .find(|m| m.role == hermes_core::MessageRole::User)
                    .and_then(|m| m.content.clone())
                    .unwrap_or_default();
                if last_user == "slow turn" {
                    turn2_started.notify_one();
                    release_turn2.notified().await;
                }
                let reply = format!("reply:{last_user}");
                messages.push(hermes_core::Message::assistant(reply.clone()));
                let result = hermes_core::AgentResult {
                    messages,
                    ..Default::default()
                };
                let persisted = persist_gateway_turn_result(
                    &persist_home,
                    &gw_inner,
                    &ctx,
                    &result,
                    "test-model",
                )
                .await;
                outcomes.lock().unwrap().push((last_user, persisted));
                Ok(reply)
            })
        }))
        .await;

        // Turn 1 establishes session uuid1 in sessions.db.
        gw.route_message(&telegram_dm("700", "u1", "first turn"))
            .await
            .unwrap();
        let uuid1 = sessions.get_session("telegram:700").await.unwrap().id;

        // Start slow turn 2 on uuid1 and wait until it is mid-flight inside the handler.
        let gw_turn2 = Arc::clone(&gw);
        let turn2_handle = tokio::spawn(async move {
            gw_turn2
                .route_message(&telegram_dm("700", "u1", "slow turn"))
                .await
                .unwrap();
        });
        turn2_started.notified().await;

        // Mid-turn `/new` rotates to uuid2 and ends uuid1; while stale turn 2 is still unwinding,
        // `/title` obeys `CommandBusyPolicy::Reject` (mid-turn busy reply).
        gw.route_message(&telegram_dm("700", "u1", "/new"))
            .await
            .unwrap();
        let uuid2 = sessions.get_session("telegram:700").await.unwrap().id;
        assert_ne!(uuid1, uuid2);
        sent.lock().unwrap().clear();
        gw.route_message(&telegram_dm("700", "u1", "/title Fresh After Reset"))
            .await
            .unwrap();
        assert!(
            sent.lock()
                .unwrap()
                .iter()
                .any(|(_, msg)| msg.contains("正在处理中") && msg.contains("/title")),
            "expected mid-turn /title busy reject, got: {:?}",
            sent.lock().unwrap()
        );

        // Name uuid2 directly before releasing stale turn 2 so we still verify that stale turn 2's
        // post-turn persistence cannot revert uuid2 or its title.
        assert_eq!(
            sessions
                .set_title("telegram:700", "Fresh After Reset")
                .await
                .as_deref(),
            Some("Fresh After Reset")
        );
        SessionPersistence::new(&persist_home)
            .update_gateway_session_title(
                "telegram:700",
                &uuid2,
                "telegram",
                "700",
                "u1",
                Some("Fresh After Reset"),
            )
            .unwrap();

        // Release stale turn 2; its post-turn persistence must be skipped.
        release_turn2.notify_one();
        turn2_handle.await.unwrap();

        let outcomes = persist_outcomes.lock().unwrap().clone();
        assert_eq!(
            outcomes,
            vec![("first turn".into(), true), ("slow turn".into(), false)]
        );

        let sp = SessionPersistence::new(&persist_home);
        let routes = sp.load_gateway_routes().unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].0.session_key, "telegram:700");
        assert_eq!(routes[0].0.logical_session_id, uuid2);
        assert_eq!(routes[0].0.title.as_deref(), Some("Fresh After Reset"));

        let (old_summary, old_msgs) = sp.load_gateway_session_record(&uuid1).unwrap().unwrap();
        assert!(old_summary.ended_at.is_some());
        assert_eq!(old_summary.end_reason.as_deref(), Some("session_reset"));
        assert_eq!(old_msgs.len(), 2);

        // Restart + hydrate must restore uuid2 with its title intact.
        let (gw_restarted, sessions_restarted, _) =
            make_sqlite_test_gateway(&persist_home, RuntimeGatewayConfig::default()).await;
        assert_eq!(gw_restarted.hydrate_from_session_store().await.unwrap(), 1);
        let restored = sessions_restarted
            .get_session("telegram:700")
            .await
            .unwrap();
        assert_eq!(restored.id, uuid2);
        assert_eq!(restored.title.as_deref(), Some("Fresh After Reset"));
    }

    #[tokio::test]
    async fn p0_3_mid_turn_resume_prevents_stale_turn_from_reverting_route_or_reopening_switched_session(
    ) {
        let home_dir = tempfile::tempdir().unwrap();
        let persist_home = home_dir.path().to_path_buf();
        let (gw, sessions, sent) =
            make_sqlite_test_gateway(&persist_home, RuntimeGatewayConfig::default()).await;

        let turn_b2_started = Arc::new(tokio::sync::Notify::new());
        let release_turn_b2 = Arc::new(tokio::sync::Notify::new());
        let persist_outcomes = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
        let captured_stale_beta = Arc::new(Mutex::new(
            None::<(
                hermes_gateway::GatewayRuntimeContext,
                hermes_core::AgentResult,
            )>,
        ));

        let gw_handler = Arc::clone(&gw);
        let persist_home_handler = persist_home.clone();
        let started_h = Arc::clone(&turn_b2_started);
        let release_h = Arc::clone(&release_turn_b2);
        let outcomes_h = Arc::clone(&persist_outcomes);
        let captured_h = Arc::clone(&captured_stale_beta);
        gw.set_message_handler_with_context(Arc::new(move |mut messages, ctx| {
            let gw_inner = Arc::clone(&gw_handler);
            let persist_home = persist_home_handler.clone();
            let started = Arc::clone(&started_h);
            let release = Arc::clone(&release_h);
            let outcomes = Arc::clone(&outcomes_h);
            let captured = Arc::clone(&captured_h);
            Box::pin(async move {
                let last_user = messages
                    .iter()
                    .rev()
                    .find(|m| m.role == hermes_core::MessageRole::User)
                    .and_then(|m| m.content.clone())
                    .unwrap_or_default();
                let is_slow_beta = last_user == "slow beta turn";
                if is_slow_beta {
                    started.notify_one();
                    release.notified().await;
                }
                let reply = format!("reply:{last_user}");
                messages.push(hermes_core::Message::assistant(reply.clone()));
                let result = hermes_core::AgentResult {
                    messages,
                    ..Default::default()
                };
                if is_slow_beta {
                    // Defer persistence until after `/resume SessionAlpha` switches sessions
                    // once idle, simulating a late post-turn write from the superseded turn.
                    *captured.lock().unwrap() = Some((ctx, result));
                } else {
                    let persisted = persist_gateway_turn_result(
                        &persist_home,
                        &gw_inner,
                        &ctx,
                        &result,
                        "test-model",
                    )
                    .await;
                    outcomes.lock().unwrap().push((last_user, persisted));
                }
                Ok(reply)
            })
        }))
        .await;

        // Create Session Alpha, give it a title, then `/new` into Session Beta and persist a turn.
        gw.route_message(&telegram_dm("701", "u1", "alpha turn"))
            .await
            .unwrap();
        let uuid_alpha = sessions.get_session("telegram:701").await.unwrap().id;
        gw.route_message(&telegram_dm("701", "u1", "/title SessionAlpha"))
            .await
            .unwrap();

        gw.route_message(&telegram_dm("701", "u1", "/new"))
            .await
            .unwrap();
        let uuid_beta = sessions.get_session("telegram:701").await.unwrap().id;
        assert_ne!(uuid_alpha, uuid_beta);
        gw.route_message(&telegram_dm("701", "u1", "beta turn"))
            .await
            .unwrap();

        // Start a slow turn on Beta and pause mid-flight: `/resume` must obey
        // `CommandBusyPolicy::Reject` while the turn is active.
        let gw_slow = Arc::clone(&gw);
        let slow_handle = tokio::spawn(async move {
            gw_slow
                .route_message(&telegram_dm("701", "u1", "slow beta turn"))
                .await
                .unwrap();
        });
        turn_b2_started.notified().await;

        sent.lock().unwrap().clear();
        gw.route_message(&telegram_dm("701", "u1", "/resume SessionAlpha"))
            .await
            .unwrap();
        assert!(
            sent.lock()
                .unwrap()
                .iter()
                .any(|(_, msg)| msg.contains("正在处理中") && msg.contains("/resume")),
            "expected mid-turn /resume busy reject, got: {:?}",
            sent.lock().unwrap()
        );
        assert_eq!(
            sessions.get_session("telegram:701").await.unwrap().id,
            uuid_beta
        );

        // Release Beta turn so the lane becomes idle, then switch to SessionAlpha via `/resume`.
        release_turn_b2.notify_one();
        slow_handle.await.unwrap();

        gw.route_message(&telegram_dm("701", "u1", "/resume SessionAlpha"))
            .await
            .unwrap();
        assert_eq!(
            sessions.get_session("telegram:701").await.unwrap().id,
            uuid_alpha
        );

        // Late persistence from the superseded Beta turn must be skipped without reverting the
        // route or reopening Beta.
        let (stale_ctx, stale_result) = captured_stale_beta
            .lock()
            .unwrap()
            .take()
            .expect("slow beta turn context should be captured");
        let stale_persisted = persist_gateway_turn_result(
            &persist_home,
            &gw,
            &stale_ctx,
            &stale_result,
            "test-model",
        )
        .await;
        persist_outcomes
            .lock()
            .unwrap()
            .push(("slow beta turn".into(), stale_persisted));

        assert_eq!(
            persist_outcomes.lock().unwrap().last().cloned(),
            Some(("slow beta turn".into(), false))
        );

        let sp = SessionPersistence::new(&persist_home);
        let routes = sp.load_gateway_routes().unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].0.logical_session_id, uuid_alpha);
        assert_eq!(routes[0].0.title.as_deref(), Some("SessionAlpha"));

        let (beta_summary, beta_msgs) =
            sp.load_gateway_session_record(&uuid_beta).unwrap().unwrap();
        assert!(beta_summary.ended_at.is_some());
        assert_eq!(beta_summary.end_reason.as_deref(), Some("session_switch"));
        assert_eq!(beta_msgs.len(), 2);

        let (alpha_summary, _) = sp
            .load_gateway_session_record(&uuid_alpha)
            .unwrap()
            .unwrap();
        assert_eq!(alpha_summary.ended_at, None);
        assert_eq!(alpha_summary.end_reason, None);

        // Restart + hydrate must restore SessionAlpha with its title intact.
        let (gw_restarted, sessions_restarted, _) =
            make_sqlite_test_gateway(&persist_home, RuntimeGatewayConfig::default()).await;
        assert_eq!(gw_restarted.hydrate_from_session_store().await.unwrap(), 1);
        let restored = sessions_restarted
            .get_session("telegram:701")
            .await
            .unwrap();
        assert_eq!(restored.id, uuid_alpha);
        assert_eq!(restored.title.as_deref(), Some("SessionAlpha"));
    }

    #[tokio::test]
    async fn p1_7_hydrated_session_follows_new_config_defaults_unless_explicitly_overridden() {
        let home_dir = tempfile::tempdir().unwrap();
        let persist_home = home_dir.path().to_path_buf();

        let cfg_v1 = RuntimeGatewayConfig {
            model: Some("default-model-v1".into()),
            service_tier: Some("flex".into()),
            ..RuntimeGatewayConfig::default()
        };
        let (gw1, _sessions1, _sent1) = make_sqlite_test_gateway(&persist_home, cfg_v1).await;

        let observed_v1 = Arc::new(Mutex::new(Vec::<(
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        )>::new()));
        let gw1_h = Arc::clone(&gw1);
        let home_h1 = persist_home.clone();
        let obs_h1 = Arc::clone(&observed_v1);
        gw1.set_message_handler_with_context(Arc::new(move |mut messages, ctx| {
            let gw_inner = Arc::clone(&gw1_h);
            let persist_home = home_h1.clone();
            let obs = Arc::clone(&obs_h1);
            Box::pin(async move {
                obs.lock().unwrap().push((
                    ctx.session_key.clone(),
                    ctx.model.clone(),
                    ctx.model_override.clone(),
                    ctx.service_tier.clone(),
                    ctx.service_tier_override.clone(),
                ));
                let eff_model = ctx.model.clone().unwrap_or_else(|| "fallback".into());
                messages.push(hermes_core::Message::assistant("ok"));
                let result = hermes_core::AgentResult {
                    messages,
                    ..Default::default()
                };
                assert!(
                    persist_gateway_turn_result(
                        &persist_home,
                        &gw_inner,
                        &ctx,
                        &result,
                        &eff_model
                    )
                    .await
                );
                Ok("ok".into())
            })
        }))
        .await;

        // Chat 801 uses config defaults (no explicit override).
        gw1.route_message(&telegram_dm("801", "u1", "hello default"))
            .await
            .unwrap();
        // Chat 802 sets explicit session overrides for both model and service tier.
        gw1.route_message(&telegram_dm("802", "u2", "/model pinned-model --session"))
            .await
            .unwrap();
        gw1.route_message(&telegram_dm("802", "u2", "/fast priority"))
            .await
            .unwrap();
        gw1.route_message(&telegram_dm("802", "u2", "hello pinned"))
            .await
            .unwrap();

        let seen1 = observed_v1.lock().unwrap().clone();
        assert_eq!(
            seen1[0],
            (
                "telegram:801".into(),
                Some("default-model-v1".into()),
                None,
                Some("flex".into()),
                None,
            )
        );
        assert_eq!(
            seen1[1],
            (
                "telegram:802".into(),
                Some("pinned-model".into()),
                Some("pinned-model".into()),
                Some("priority".into()),
                Some("priority".into()),
            )
        );

        // SQLite gateway_routing must store NULL overrides for chat 801 and explicit ones for 802.
        let sp = SessionPersistence::new(&persist_home);
        let routes = sp.load_gateway_routes().unwrap();
        let r801 = routes
            .iter()
            .find(|(r, _)| r.session_key == "telegram:801")
            .unwrap();
        assert_eq!(r801.0.model, None);
        assert_eq!(r801.0.service_tier, None);
        let r802 = routes
            .iter()
            .find(|(r, _)| r.session_key == "telegram:802")
            .unwrap();
        assert_eq!(r802.0.model.as_deref(), Some("pinned-model"));
        assert_eq!(r802.0.service_tier.as_deref(), Some("priority"));

        // Restart with updated config defaults (model v2 + service tier auto) and hydrate.
        let cfg_v2 = RuntimeGatewayConfig {
            model: Some("default-model-v2".into()),
            service_tier: Some("auto".into()),
            ..RuntimeGatewayConfig::default()
        };
        let (gw2, _sessions2, _sent2) = make_sqlite_test_gateway(&persist_home, cfg_v2).await;
        assert_eq!(gw2.hydrate_from_session_store().await.unwrap(), 2);

        let observed_v2 = Arc::new(Mutex::new(Vec::<(
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        )>::new()));
        let obs_h2 = Arc::clone(&observed_v2);
        gw2.set_message_handler_with_context(Arc::new(move |_messages, ctx| {
            let obs = Arc::clone(&obs_h2);
            Box::pin(async move {
                obs.lock().unwrap().push((
                    ctx.session_key.clone(),
                    ctx.model.clone(),
                    ctx.model_override.clone(),
                    ctx.service_tier.clone(),
                    ctx.service_tier_override.clone(),
                ));
                Ok("ok-v2".into())
            })
        }))
        .await;

        assert_eq!(
            gw2.effective_model_for_session("telegram", "801", "u1")
                .await
                .as_deref(),
            Some("default-model-v2")
        );
        assert_eq!(
            gw2.effective_model_for_session("telegram", "802", "u2")
                .await
                .as_deref(),
            Some("pinned-model")
        );

        gw2.route_message(&telegram_dm("801", "u1", "after restart default"))
            .await
            .unwrap();
        gw2.route_message(&telegram_dm("802", "u2", "after restart pinned"))
            .await
            .unwrap();

        let seen2 = observed_v2.lock().unwrap().clone();
        assert_eq!(
            seen2[0],
            (
                "telegram:801".into(),
                Some("default-model-v2".into()),
                None,
                Some("auto".into()),
                None,
            )
        );
        assert_eq!(
            seen2[1],
            (
                "telegram:802".into(),
                Some("pinned-model".into()),
                Some("pinned-model".into()),
                Some("priority".into()),
                Some("priority".into()),
            )
        );
    }

    #[test]
    fn p1_3_runtime_gateway_config_wires_streaming_settings() {
        let mut config = GatewayConfig::default();
        config.streaming = hermes_config::StreamingConfig {
            enabled: true,
            edit_interval_ms: 1450,
            buffer_threshold: 88,
            max_message_length: 2048,
        };
        let state_root = PathBuf::from("/tmp/hermes-p1-3-test");
        let runtime_cfg = build_runtime_gateway_config(&config, &state_root);

        assert!(runtime_cfg.streaming_enabled);
        assert_eq!(runtime_cfg.streaming.edit_interval_ms, 1450);
        assert_eq!(runtime_cfg.streaming.buffer_threshold, 88);
        assert_eq!(runtime_cfg.streaming.max_message_length, 2048);
        let defaults = hermes_gateway::stream::StreamConfig::default();
        assert_eq!(runtime_cfg.streaming.cursor, defaults.cursor);
        assert_eq!(
            runtime_cfg.streaming.fresh_final_after_seconds,
            defaults.fresh_final_after_seconds
        );

        let sessions = Arc::new(SessionManager::new(config.session.clone()));
        let dm = build_gateway_dm_manager(&config);
        let gateway = Gateway::new(sessions, dm, runtime_cfg);
        assert!(gateway.config().streaming_enabled);
        assert_eq!(gateway.config().streaming.edit_interval_ms, 1450);
        assert_eq!(gateway.config().streaming.buffer_threshold, 88);
        assert_eq!(gateway.config().streaming.max_message_length, 2048);
    }

    #[test]
    fn format_gateway_background_review_notice_localizes_skill_and_memory_summaries() {
        assert_eq!(
            format_gateway_background_review_notice("💾 已保存技能：deploy-check"),
            "💾 已保存技能：deploy-check"
        );
        assert_eq!(
            format_gateway_background_review_notice(
                "💾 Skill 'deploy-check' created successfully · Memory updated"
            ),
            "💾 已保存技能：deploy-check · 已更新记忆"
        );
        assert_eq!(
            format_gateway_background_review_notice(
                "💾 Skill 'deploy-check' patched successfully · User profile updated"
            ),
            "💾 已更新技能：deploy-check · 已更新用户画像"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn skill_auto_creation_background_review_persists_counters_creates_skill_file_and_notifies_chat_in_chinese(
    ) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

        struct SkillReviewResponder {
            review_phase: AtomicUsize,
        }

        impl Respond for SkillReviewResponder {
            fn respond(&self, request: &Request) -> ResponseTemplate {
                let body: serde_json::Value = request.body_json().unwrap_or_default();
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                let is_review = messages.iter().any(|m| {
                    m["content"]
                        .as_str()
                        .is_some_and(|c| c.contains("consider saving or updating a skill"))
                });
                let last_is_tool = messages.last().and_then(|m| m["role"].as_str()) == Some("tool");

                let (reply, finish_reason) = if !is_review {
                    (
                        serde_json::json!({
                            "role": "assistant",
                            "content": "好的，已完成当前步骤。"
                        }),
                        "stop",
                    )
                } else if last_is_tool {
                    (
                        serde_json::json!({
                            "role": "assistant",
                            "content": "技能已处理完毕。"
                        }),
                        "stop",
                    )
                } else {
                    let phase = self.review_phase.fetch_add(1, Ordering::AcqRel);
                    let args = if phase == 0 {
                        serde_json::json!({
                            "action": "create",
                            "name": "deploy-check",
                            "category": "ops",
                            "content": "# Deploy Check\n\n1. Verify config\n2. Run smoke test\n"
                        })
                    } else {
                        serde_json::json!({
                            "action": "patch",
                            "name": "deploy-check",
                            "old_string": "Run smoke test",
                            "new_string": "Run full health check"
                        })
                    };
                    (
                        serde_json::json!({
                            "role": "assistant",
                            "content": null,
                            "tool_calls": [{
                                "id": format!("skill-review-tc-{phase}"),
                                "type": "function",
                                "function": {
                                    "name": "skill_manage",
                                    "arguments": args.to_string()
                                }
                            }]
                        }),
                        "tool_calls",
                    )
                };

                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id": "mock-skill-review",
                    "object": "chat.completion",
                    "created": 0,
                    "model": "gpt-skill-test",
                    "choices": [{
                        "index": 0,
                        "message": reply,
                        "finish_reason": finish_reason
                    }],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 10, "total_tokens": 20}
                }))
            }
        }

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(SkillReviewResponder {
                review_phase: AtomicUsize::new(0),
            })
            .mount(&server)
            .await;

        let tmp = tempfile::tempdir().unwrap();
        let persist_home = tmp.path().to_path_buf();
        let skills_root = persist_home.join("skills");

        let mut config = GatewayConfig::default();
        config.home_dir = Some(persist_home.to_string_lossy().to_string());
        config.model = Some("openai:gpt-skill-test".to_string());
        config.streaming.enabled = false;
        config.agent.background_review_enabled = true;
        config.agent.skill_creation_nudge_interval = 2;
        config.agent.memory_nudge_interval = 0;
        config.agent.skip_context_files = true;
        config.agent.code_index_enabled = false;
        config.agent.lsp_context_enabled = false;
        config.display.memory_notifications = Some(true);
        config.llm_providers.insert(
            "openai".to_string(),
            hermes_config::LlmProviderConfig {
                api_key: Some("test-key".to_string()),
                base_url: Some(server.uri()),
                model: Some("gpt-skill-test".to_string()),
                ..Default::default()
            },
        );

        let tool_registry = Arc::new(ToolRegistry::new());
        let terminal_backend = build_terminal_backend(&config);
        let skill_store = Arc::new(FileSkillStore::new(skills_root.clone()));
        let skill_provider: Arc<dyn hermes_core::SkillProvider> =
            Arc::new(SkillManager::new(skill_store));
        hermes_tools::register_builtin_tools_with_browser(
            &tool_registry,
            terminal_backend.clone(),
            skill_provider,
            hermes_tools::unbound_browser(),
        );

        // Verify Telegram gateway toolset exposes skill_manage alongside skill_view/skills_list.
        let tg_schemas =
            hermes_tool_planning::resolve_platform_tool_schemas(&config, "telegram", &tool_registry);
        assert!(
            tg_schemas.iter().any(|s| s.name == "skill_manage"),
            "telegram gateway toolset must include skill_manage"
        );

        let runtime_cfg = build_runtime_gateway_config(&config, &persist_home);
        let (gw, _sessions, sent) = make_sqlite_test_gateway(&persist_home, runtime_cfg).await;
        let clarify = ClarifyDispatcher::new();
        let (msg_handler, stream_handler) = build_gateway_message_handlers_with_home(
            Arc::new(config),
            tool_registry,
            terminal_backend,
            Arc::clone(&gw),
            clarify,
            persist_home.clone(),
        );
        gw.set_message_handler_with_context(msg_handler).await;
        gw.set_streaming_handler_with_context(stream_handler).await;

        // Turn 1: 1 iteration (< interval 2) -> counter persists at 1, no review yet.
        gw.route_message(&telegram_dm("901", "u1", "先检查一下部署环境"))
            .await
            .unwrap();
        let skill_md = skills_root
            .join("ops")
            .join("deploy-check")
            .join("SKILL.md");
        assert!(
            !skill_md.exists(),
            "background skill review should not fire before interval is reached"
        );

        // Turn 2: crosses interval 2 -> spawns background skill review -> creates SKILL.md + Chinese chat notice.
        gw.route_message(&telegram_dm("901", "u1", "整理一下刚才的排查步骤"))
            .await
            .unwrap();

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let has_notice = sent
                .lock()
                .unwrap()
                .iter()
                .any(|(chat, text)| chat == "901" && text.contains("已保存技能：deploy-check"));
            if has_notice && skill_md.exists() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for skill file + Chinese create notice; skill_exists={}; sent={:?}; received_requests={:?}",
                skill_md.exists(),
                *sent.lock().unwrap(),
                server
                    .received_requests()
                    .await
                    .unwrap_or_default()
                    .iter()
                    .map(|r| String::from_utf8_lossy(&r.body).to_string())
                    .collect::<Vec<_>>()
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let created_content = std::fs::read_to_string(&skill_md).unwrap();
        assert!(
            created_content.contains("Verify config"),
            "created SKILL.md missing expected content: {created_content}"
        );

        // Turns 3 & 4: counter reset to 0 after Turn 2, reaches 2 again -> patches SKILL.md + Chinese update notice.
        gw.route_message(&telegram_dm("901", "u1", "再跑一轮健康检查"))
            .await
            .unwrap();
        gw.route_message(&telegram_dm("901", "u1", "把健康检查补充进流程"))
            .await
            .unwrap();

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let has_update_notice = sent
                .lock()
                .unwrap()
                .iter()
                .any(|(chat, text)| chat == "901" && text.contains("已更新技能：deploy-check"));
            let updated_on_disk = std::fs::read_to_string(&skill_md)
                .map(|c| c.contains("Run full health check"))
                .unwrap_or(false);
            if has_update_notice && updated_on_disk {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for skill patch + Chinese update notice; sent={:?}",
                *sent.lock().unwrap()
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }

    static YOLO_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// Terminal backend that records every command it is asked to run.
    #[derive(Default)]
    struct RecordingTerminalBackend {
        commands: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait::async_trait]
    impl hermes_core::TerminalBackend for RecordingTerminalBackend {
        async fn execute_command(
            &self,
            cmd: &str,
            _timeout: Option<u64>,
            _workdir: Option<&str>,
            _background: bool,
            _pty: bool,
        ) -> Result<hermes_core::CommandOutput, hermes_core::AgentError> {
            self.commands.lock().unwrap().push(cmd.to_string());
            Ok(hermes_core::CommandOutput {
                exit_code: 0,
                stdout: format!("executed: {cmd}"),
                stderr: String::new(),
            })
        }
        async fn read_file(
            &self,
            _path: &str,
            _offset: Option<u64>,
            _limit: Option<u64>,
        ) -> Result<String, hermes_core::AgentError> {
            Ok(String::new())
        }
        async fn write_file(&self, _path: &str, _content: &str) -> Result<(), hermes_core::AgentError> {
            Ok(())
        }
        async fn file_exists(&self, _path: &str) -> Result<bool, hermes_core::AgentError> {
            Ok(true)
        }
    }

    /// Message handler that runs `systemctl` commands through the production
    /// per-turn terminal override (`gateway_turn_tool_overrides`) built from the
    /// real `GatewayRuntimeContext` the gateway hands to every turn.
    fn install_systemctl_turn_handler(
        gw: &Arc<Gateway>,
        backend: Arc<dyn hermes_core::TerminalBackend>,
        results: Arc<Mutex<Vec<Result<String, String>>>>,
    ) -> impl std::future::Future<Output = ()> {
        let gw_handler = Arc::clone(gw);
        let gw_install = Arc::clone(gw);
        async move {
            gw_install
                .set_message_handler_with_context(Arc::new(move |_messages, ctx| {
                    let gw = Arc::clone(&gw_handler);
                    let backend = Arc::clone(&backend);
                    let results = Arc::clone(&results);
                    Box::pin(async move {
                        let overrides = gateway_turn_tool_overrides(
                            &GatewayConfig::default(),
                            &backend,
                            &gw,
                            &ctx,
                        );
                        let terminal = overrides
                            .get("terminal")
                            .cloned()
                            .expect("telegram DM turn must bind a gateway-approval terminal");
                        for command in ["systemctl restart nginx", "systemctl stop nginx"] {
                            let outcome = terminal
                                .execute(serde_json::json!({ "command": command }))
                                .await
                                .map_err(|e| e.to_string());
                            results.lock().unwrap().push(outcome);
                        }
                        Ok("done".to_string())
                    })
                }))
                .await;
        }
    }

    fn clear_terminal_env() {
        for key in [
            "HERMES_YOLO_MODE",
            "HERMES_SESSION_KEY",
            "HERMES_UNATTENDED",
            "HERMES_CRON_SESSION",
            "HERMES_WEBHOOK_SESSION",
            "HERMES_GATEWAY_SESSION",
            "HERMES_INTERACTIVE",
            "HERMES_EXEC_ASK",
        ] {
            std::env::remove_var(key);
        }
    }

    /// Acceptance: `/yolo` handled by the production slash path, then a normal turn
    /// whose terminal tool is built exactly as in production, must run
    /// `systemctl restart|stop` with NO approval request.
    #[tokio::test]
    async fn gateway_yolo_slash_then_systemctl_terminal_produces_no_approval_request() {
        let _env = YOLO_ENV_LOCK.lock().await;
        clear_terminal_env();
        let home_dir = tempfile::tempdir().unwrap();
        let sessions = Arc::new(SessionManager::new(Default::default()));
        let mut dm = DmManager::with_pair_behavior();
        dm.authorize_user("yolo-admin");
        dm.add_admin("yolo-admin");
        let gw = Arc::new(Gateway::new(
            Arc::clone(&sessions),
            dm,
            RuntimeGatewayConfig::default(),
        ));
        let (adapter, sent) = StubTelegramAdapter::new();
        gw.register_adapter("telegram", adapter).await;
        gw.set_session_store(Arc::new(SqliteGatewaySessionStore::new(
            home_dir.path().to_path_buf(),
        )))
        .await;
        let backend = Arc::new(RecordingTerminalBackend::default());
        let commands = Arc::clone(&backend.commands);
        let results = Arc::new(Mutex::new(Vec::new()));
        install_systemctl_turn_handler(&gw, backend, Arc::clone(&results)).await;

        let key = sessions.compose_session_key("telegram", "8801", "yolo-admin");
        hermes_tools::approval::clear_session(&key);

        // Baseline: YOLO OFF must still ask (proves the harness reaches the approval gate).
        gw.route_message(&telegram_dm("8801", "yolo-admin", "restart it"))
            .await
            .unwrap();
        {
            let outcomes = results.lock().unwrap();
            assert_eq!(outcomes.len(), 2);
            assert!(outcomes.iter().all(|o| o.is_err()), "{outcomes:?}");
        }
        assert!(commands.lock().unwrap().is_empty());
        results.lock().unwrap().clear();
        hermes_tools::gateway_approval::clear(&key);
        sent.lock().unwrap().clear();

        gw.route_message(&telegram_dm("8801", "yolo-admin", "/yolo"))
            .await
            .unwrap();
        assert!(sent
            .lock()
            .unwrap()
            .iter()
            .any(|(_, text)| text.contains("YOLO 自动批准模式：已开启")));
        assert!(hermes_tools::approval::is_session_yolo_enabled(&key));
        sent.lock().unwrap().clear();

        gw.route_message(&telegram_dm("8801", "yolo-admin", "restart it"))
            .await
            .unwrap();
        let outcomes = results.lock().unwrap().clone();
        assert_eq!(outcomes.len(), 2);
        for outcome in &outcomes {
            assert!(outcome.is_ok(), "YOLO ON must not gate systemctl: {outcomes:?}");
        }
        assert_eq!(
            commands.lock().unwrap().as_slice(),
            ["systemctl restart nginx", "systemctl stop nginx"]
        );
        assert!(!hermes_tools::gateway_approval::has_pending(&key));
        assert!(
            sent.lock()
                .unwrap()
                .iter()
                .all(|(_, text)| !text.contains("/approve") && !text.contains("批准")),
            "no approval request may be sent: {:?}",
            sent.lock().unwrap()
        );
        hermes_tools::approval::clear_session(&key);
    }

    /// Acceptance (restart): `/yolo` ON survives a gateway restart (new `Gateway`,
    /// empty in-memory approval state, hydrated from the sqlite route store).
    #[tokio::test]
    async fn gateway_yolo_survives_restart_and_still_bypasses_systemctl() {
        let _env = YOLO_ENV_LOCK.lock().await;
        clear_terminal_env();
        let home_dir = tempfile::tempdir().unwrap();
        let build_gateway = || async {
            let sessions = Arc::new(SessionManager::new(Default::default()));
            let mut dm = DmManager::with_pair_behavior();
            dm.authorize_user("yolo-admin");
            dm.add_admin("yolo-admin");
            let gw = Arc::new(Gateway::new(
                Arc::clone(&sessions),
                dm,
                RuntimeGatewayConfig::default(),
            ));
            let (adapter, sent) = StubTelegramAdapter::new();
            gw.register_adapter("telegram", adapter).await;
            gw.set_session_store(Arc::new(SqliteGatewaySessionStore::new(
                home_dir.path().to_path_buf(),
            )))
            .await;
            (gw, sessions, sent)
        };
        let persist_home = home_dir.path().to_path_buf();

        // Gateway #1: normal turn (persisted like production), then /yolo.
        let (gw1, sessions1, _sent1) = build_gateway().await;
        let gw1_handler = Arc::clone(&gw1);
        let persist_home_h = persist_home.clone();
        gw1.set_message_handler_with_context(Arc::new(move |mut messages, ctx| {
            let gw = Arc::clone(&gw1_handler);
            let persist_home = persist_home_h.clone();
            Box::pin(async move {
                messages.push(hermes_core::Message::assistant("ok"));
                let result = hermes_core::AgentResult {
                    messages,
                    ..Default::default()
                };
                persist_gateway_turn_result(&persist_home, &gw, &ctx, &result, "test-model").await;
                Ok("ok".to_string())
            })
        }))
        .await;
        let key = sessions1.compose_session_key("telegram", "8802", "yolo-admin");
        hermes_tools::approval::clear_session(&key);
        gw1.route_message(&telegram_dm("8802", "yolo-admin", "hello"))
            .await
            .unwrap();
        gw1.route_message(&telegram_dm("8802", "yolo-admin", "/yolo"))
            .await
            .unwrap();
        assert!(hermes_tools::approval::is_session_yolo_enabled(&key));
        // One more regular turn after /yolo (its turn-end persist must not clobber yolo).
        gw1.route_message(&telegram_dm("8802", "yolo-admin", "still here"))
            .await
            .unwrap();

        // Simulated process restart: in-memory approval state is gone.
        hermes_tools::approval::clear_session(&key);
        assert!(!hermes_tools::approval::is_session_yolo_enabled(&key));
        let (gw2, _sessions2, sent2) = build_gateway().await;
        let hydrated = gw2.hydrate_from_session_store().await.unwrap();
        assert_eq!(hydrated, 1);
        assert!(
            hermes_tools::approval::is_session_yolo_enabled(&key),
            "route snapshot must restore /yolo"
        );
        let backend = Arc::new(RecordingTerminalBackend::default());
        let commands = Arc::clone(&backend.commands);
        let results = Arc::new(Mutex::new(Vec::new()));
        install_systemctl_turn_handler(&gw2, backend, Arc::clone(&results)).await;
        gw2.route_message(&telegram_dm("8802", "yolo-admin", "restart it"))
            .await
            .unwrap();
        let outcomes = results.lock().unwrap().clone();
        assert_eq!(outcomes.len(), 2);
        assert!(outcomes.iter().all(|o| o.is_ok()), "{outcomes:?}");
        assert_eq!(commands.lock().unwrap().len(), 2);
        assert!(sent2
            .lock()
            .unwrap()
            .iter()
            .all(|(_, text)| !text.contains("/approve")));
        hermes_tools::approval::clear_session(&key);
    }

    /// Acceptance (mid-turn /yolo + restart + shell comments/escaped quotes):
    /// `/yolo` dispatched while a turn is already in flight must NOT be clobbered
    /// by the turn's stale `ctx.yolo == false` snapshot when the turn persists, so
    /// YOLO stays ON after a gateway restart and bypasses `systemctl` commands
    /// including ones with `#` comments (with apostrophes) and escaped quotes.
    #[tokio::test]
    async fn gateway_mid_turn_yolo_survives_turn_completion_and_restart() {
        let _env = YOLO_ENV_LOCK.lock().await;
        clear_terminal_env();
        let home_dir = tempfile::tempdir().unwrap();
        let build_gateway = || async {
            let sessions = Arc::new(SessionManager::new(Default::default()));
            let mut dm = DmManager::with_pair_behavior();
            dm.authorize_user("yolo-admin");
            dm.add_admin("yolo-admin");
            let gw = Arc::new(Gateway::new(
                Arc::clone(&sessions),
                dm,
                RuntimeGatewayConfig::default(),
            ));
            let (adapter, sent) = StubTelegramAdapter::new();
            gw.register_adapter("telegram", adapter).await;
            gw.set_session_store(Arc::new(SqliteGatewaySessionStore::new(
                home_dir.path().to_path_buf(),
            )))
            .await;
            (gw, sessions, sent)
        };
        let persist_home = home_dir.path().to_path_buf();

        let (gw1, sessions1, _sent1) = build_gateway().await;
        let key = sessions1.compose_session_key("telegram", "8803", "yolo-admin");
        hermes_tools::approval::clear_session(&key);

        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let started_h = Arc::clone(&started);
        let release_h = Arc::clone(&release);
        let gw1_handler = Arc::clone(&gw1);
        let persist_home_h = persist_home.clone();
        gw1.set_message_handler_with_context(Arc::new(move |mut messages, ctx| {
            let gw = Arc::clone(&gw1_handler);
            let persist_home = persist_home_h.clone();
            let started = Arc::clone(&started_h);
            let release = Arc::clone(&release_h);
            Box::pin(async move {
                assert!(!ctx.yolo, "turn started while YOLO was OFF");
                started.notify_one();
                release.notified().await;
                messages.push(hermes_core::Message::assistant("slow turn done"));
                let result = hermes_core::AgentResult {
                    messages,
                    ..Default::default()
                };
                persist_gateway_turn_result(&persist_home, &gw, &ctx, &result, "test-model").await;
                Ok("slow turn done".to_string())
            })
        }))
        .await;

        let gw1_turn = Arc::clone(&gw1);
        let turn_task = tokio::spawn(async move {
            gw1_turn
                .route_message(&telegram_dm("8803", "yolo-admin", "long task"))
                .await
                .unwrap();
        });
        started.notified().await;

        // Dispatch `/yolo` mid-turn (CommandBusyPolicy::Dispatch).
        gw1.route_message(&telegram_dm("8803", "yolo-admin", "/yolo"))
            .await
            .unwrap();
        assert!(hermes_tools::approval::is_session_yolo_enabled(&key));

        // Let the in-flight turn finish and persist; it must NOT overwrite yolo=true with false.
        release.notify_one();
        turn_task.await.unwrap();

        // Simulate gateway restart: clear in-memory YOLO state and hydrate from SQLite.
        hermes_tools::approval::clear_session(&key);
        let (gw2, _sessions2, sent2) = build_gateway().await;
        let hydrated = gw2.hydrate_from_session_store().await.unwrap();
        assert_eq!(hydrated, 1);
        assert!(
            hermes_tools::approval::is_session_yolo_enabled(&key),
            "mid-turn /yolo must survive turn completion and gateway restart"
        );

        let backend = Arc::new(RecordingTerminalBackend::default());
        let commands = Arc::clone(&backend.commands);
        let results = Arc::new(Mutex::new(Vec::<Result<String, String>>::new()));
        let gw2_handler = Arc::clone(&gw2);
        let backend_h: Arc<dyn hermes_core::TerminalBackend> = backend;
        let results_h = Arc::clone(&results);
        gw2.set_message_handler_with_context(Arc::new(move |_messages, ctx| {
            let gw = Arc::clone(&gw2_handler);
            let backend = Arc::clone(&backend_h);
            let results = Arc::clone(&results_h);
            Box::pin(async move {
                let overrides = gateway_turn_tool_overrides(
                    &GatewayConfig::default(),
                    &backend,
                    &gw,
                    &ctx,
                );
                let terminal = overrides.get("terminal").cloned().expect("terminal override");
                for command in [
                    "# don't skip restart\nsystemctl restart nginx",
                    r#"echo "don't \"fail\"" && systemctl stop nginx"#,
                ] {
                    let outcome = terminal
                        .execute(serde_json::json!({ "command": command }))
                        .await
                        .map_err(|e| e.to_string());
                    results.lock().unwrap().push(outcome);
                }
                Ok("done".to_string())
            })
        }))
        .await;

        gw2.route_message(&telegram_dm("8803", "yolo-admin", "restart now"))
            .await
            .unwrap();
        let outcomes = results.lock().unwrap().clone();
        assert_eq!(outcomes.len(), 2);
        assert!(
            outcomes.iter().all(|o| o.is_ok()),
            "commented/escaped-quote systemctl must bypass approval under YOLO ON: {outcomes:?}"
        );
        assert_eq!(commands.lock().unwrap().len(), 2);
        assert!(!hermes_tools::gateway_approval::has_pending(&key));
        assert!(sent2
            .lock()
            .unwrap()
            .iter()
            .all(|(_, text)| !text.contains("/approve") && !text.contains("批准")));
        hermes_tools::approval::clear_session(&key);
    }
}
