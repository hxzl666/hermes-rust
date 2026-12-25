fn format_catalog_cache_badge(verified: bool, age_secs: Option<u64>) -> &'static str {
    if !verified {
        "cache-unverified"
    } else if age_secs.is_some_and(|age| age < 60) {
        "signed-cache:fresh"
    } else {
        "signed-cache"
    }
}

fn print_model_provider_catalog(entries: &[hermes_cli::model_switch::ProviderCatalogEntry]) {
    println!("\n可用提供商：");
    if entries.is_empty() {
        println!("  openai       — OpenAI (gpt-5.5, gpt-5.5-pro, ...)");
        println!("  anthropic    — Anthropic (claude-3-5-sonnet, claude-3-opus, ...)");
        println!("  openrouter   — OpenRouter（多提供商路由）");
        println!("  stepfun      — Step Plan / StepFun (step-3.5-flash, ...)");
        return;
    }
    for entry in entries {
        let preview = entry.models.join(", ");
        let suffix = if entry.total_models > entry.models.len() {
            format!(" (+{} more)", entry.total_models - entry.models.len())
        } else {
            String::new()
        };
        let mut caps = Vec::new();
        if let Some(cap) = provider_capability_for(&entry.provider) {
            if cap.oauth_supported {
                caps.push("oauth");
            }
            if cap.models_dev_merged {
                caps.push("models.dev");
            }
            if cap.managed_tools_supported {
                caps.push("managed-tools");
            }
        }
        if let Some(cache_status) = cached_provider_catalog_status(&entry.provider) {
            caps.push(format_catalog_cache_badge(
                cache_status.verified,
                cache_status.age_secs,
            ));
        }
        let cap_suffix = if caps.is_empty() {
            String::new()
        } else {
            format!(" [{}]", caps.join(", "))
        };
        let description = provider_picker_description(&entry.provider);
        println!(
            "  {:<18} - {} - {}{}{}",
            entry.provider, description, preview, suffix, cap_suffix
        );
    }
}

/// Handle `reformed model [provider:model]`.
async fn run_model(cli: Cli, provider_model: Option<String>) -> Result<(), AgentError> {
    let config =
        load_config(cli.config_dir.as_deref()).map_err(|e| AgentError::Config(e.to_string()))?;

    match provider_model {
        Some(pm) => {
            let normalized = normalize_provider_model(&pm)?;
            let cfg_path = hermes_state_root(&cli).join("config.yaml");
            let disk = hermes_config::persist_model_selection(&cfg_path, &normalized)
                .map_err(|e| AgentError::Config(e.to_string()))?;
            let main_provider = provider_slug_from_provider_model(&normalized).to_string();
            let stale_aux = disk.stale_auxiliary_assignments_for_main_provider(&main_provider);
            println!("模型已切换为：{}", normalized);
            println!("已将默认模型持久化到 {}。", cfg_path.display());
            if let Some(warning) = format_stale_auxiliary_warning(&main_provider, &stale_aux) {
                println!("{warning}");
            }
        }
        None => {
            let current = config.model.as_deref().unwrap_or("gpt-5.5");
            println!("当前模型：{}", current);

            // List providers with merged models.dev-aware previews.
            let entries = provider_catalog_entries_for_config(&config).await;
            print_model_provider_catalog(&entries);
            println!("\n用法：reformed model <provider>:<model>");
        }
    }
    Ok(())
}

async fn run_model_completion_values(cli: Cli, providers_only: bool) -> Result<(), AgentError> {
    let config =
        load_config(cli.config_dir.as_deref()).map_err(|e| AgentError::Config(e.to_string()))?;
    let mut seen = std::collections::BTreeSet::new();
    for entry in provider_catalog_entries_for_config(&config).await {
        if providers_only {
            if seen.insert(entry.provider.clone()) {
                println!("{}", entry.provider);
            }
            continue;
        }
        for model in entry.models {
            let candidate = format!("{}:{}", entry.provider, model);
            if seen.insert(candidate.clone()) {
                println!("{candidate}");
            }
        }
    }
    Ok(())
}

async fn run_computer_use(
    action: Option<String>,
    json_output: bool,
    include: Vec<String>,
    skip: Vec<String>,
) -> Result<(), AgentError> {
    let action = action.unwrap_or_else(|| "status".to_string());
    let driver_cmd = hermes_tools::backends::computer_use::cua_driver_command_from_env();
    match action.as_str() {
        "status" => {
            let available =
                hermes_tools::backends::computer_use::CuaDriverBackend::command_available_from_env(
                );
            if json_output {
                println!(
                    "{}",
                    serde_json::json!({
                        "driver_command": driver_cmd,
                        "available": available,
                    })
                );
            } else if available {
                println!("cua-driver：可用（{driver_cmd}）");
                println!("  doctor: hermes computer-use doctor");
            } else {
                println!("cua-driver：未安装或不在 PATH 中（查找的是 {driver_cmd}）");
                println!("{}", computer_use_install_hint());
            }
            Ok(())
        }
        "doctor" => {
            if !hermes_tools::backends::computer_use::CuaDriverBackend::command_available_from_env()
            {
                if json_output {
                    println!(
                        "{}",
                        serde_json::json!({
                            "ok": false,
                            "error": "cua-driver unavailable",
                            "driver_command": driver_cmd,
                        })
                    );
                } else {
                    println!("cua-driver：未安装或不在 PATH 中（查找的是 {driver_cmd}）");
                    println!("{}", computer_use_install_hint());
                }
                return Ok(());
            }
            let backend = hermes_tools::backends::computer_use::CuaDriverBackend::from_env();
            let mut args = serde_json::Map::new();
            if !include.is_empty() {
                args.insert("include".into(), serde_json::json!(include));
            }
            if !skip.is_empty() {
                args.insert("skip".into(), serde_json::json!(skip));
            }
            let report =
                hermes_tools::ComputerUseBackend::call_tool(&backend, "health_report", args.into())
                    .await
                    .map_err(|e| AgentError::ToolExecution(e.to_string()))?;
            if json_output {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report)
                        .map_err(|e| AgentError::Config(format!("serialize report: {e}")))?
                );
            } else {
                println!("{}", render_computer_use_health_report(&report));
            }
            Ok(())
        }
        "manifest" => {
            let (command, args) =
                hermes_tools::backends::computer_use::resolve_mcp_invocation(&driver_cmd).await;
            if json_output {
                println!(
                    "{}",
                    serde_json::json!({
                        "driver_command": driver_cmd,
                        "mcp_command": command,
                        "mcp_args": args,
                    })
                );
            } else {
                println!("驱动命令：{driver_cmd}");
                println!("MCP 调用：{} {}", command, args.join(" "));
            }
            Ok(())
        }
        "install-hint" | "install" => {
            println!("{}", computer_use_install_hint());
            Ok(())
        }
        other => Err(AgentError::Config(format!(
            "Unknown computer-use action '{other}'. Use status, doctor, manifest, or install-hint."
        ))),
    }
}

fn computer_use_install_hint() -> &'static str {
    #[cfg(windows)]
    {
        "Install cua-driver with:\n  irm https://raw.githubusercontent.com/trycua/cua/main/libs/cua-driver/scripts/install.ps1 | iex\nThen run:\n  hermes computer-use doctor"
    }
    #[cfg(not(windows))]
    {
        "Install cua-driver with:\n  /bin/bash -c \"$(curl -fsSL https://raw.githubusercontent.com/trycua/cua/main/libs/cua-driver/scripts/install.sh)\"\nThen run:\n  hermes computer-use doctor"
    }
}

fn render_computer_use_health_report(report: &serde_json::Value) -> String {
    let structured = report
        .get("structuredContent")
        .or_else(|| report.get("structured_content"))
        .unwrap_or(report);
    let overall = structured
        .get("overall")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    let platform = structured
        .get("platform")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown-platform");
    let driver_version = structured
        .get("driver_version")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown-version");

    let mut out = format!("cua-driver {driver_version} on {platform}: {overall}\n");
    if let Some(checks) = structured.get("checks").and_then(|v| v.as_array()) {
        for check in checks {
            let name = check
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("check");
            let status = check
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let message = check.get("message").and_then(|v| v.as_str()).unwrap_or("");
            out.push_str(&format!("  - {name}: {status}"));
            if !message.is_empty() {
                out.push_str(&format!(" - {message}"));
            }
            out.push('\n');
            if let Some(hint) = check.get("hint").and_then(|v| v.as_str()) {
                out.push_str(&format!("    hint: {hint}\n"));
            }
        }
    } else if let Some(content) = report.get("content").and_then(|v| v.as_array()) {
        for item in content {
            if let Some(text) = item.get("text").and_then(|v| v.as_str()) {
                out.push_str(text);
                if !text.ends_with('\n') {
                    out.push('\n');
                }
            }
        }
    }
    out.trim_end().to_string()
}

async fn run_optional_setup_sections(
    cli: &Cli,
    current_config: &GatewayConfig,
) -> Result<(), AgentError> {
    let items = vec![
        "消息平台（网关设置向导）".to_string(),
        "工具（交互式启用/禁用清单）".to_string(),
        "记忆后端设置（初始化 MEMORY.md/USER.md）".to_string(),
        "Sentrux MCP 设置（质量工作流后端）".to_string(),
    ];
    let mut pre_selected: HashSet<usize> = HashSet::new();
    if current_config.platforms.values().any(|p| p.enabled) {
        pre_selected.insert(0);
    }
    if !current_config.tools_config.enabled.is_empty()
        || !current_config.tools_config.disabled.is_empty()
    {
        pre_selected.insert(1);
    }
    let memory_root = hermes_home();
    let memory_enabled = !memory_root.join(".memory_disabled").exists();
    let memory_ready = memory_enabled
        && memory_root.join("memories").join("MEMORY.md").exists()
        && memory_root.join("memories").join("USER.md").exists();
    if memory_ready {
        pre_selected.insert(2);
    }
    if current_config
        .mcp_servers
        .iter()
        .any(|entry| entry.name.eq_ignore_ascii_case("sentrux"))
    {
        pre_selected.insert(3);
    }

    let selected = hermes_cli::curses_checklist(
        "可选设置部分",
        &items,
        &pre_selected,
        Some(&|choice| {
            if choice.is_empty() {
                "未选择".to_string()
            } else {
                format!("已选择 {} 项", choice.len())
            }
        }),
    );
    if !selected.confirmed {
        println!("已跳过可选设置部分。");
        return Ok(());
    }
    let mut order: Vec<usize> = selected.selected.iter().copied().collect();
    order.sort_unstable();
    for idx in order {
        if idx == 0 {
            println!("\n正在打开网关设置…");
            run_gateway_setup(cli).await?;
        } else if idx == 1 {
            println!("\n正在打开工具设置…");
            run_tools_setup_wizard(cli).await?;
        } else if idx == 2 {
            println!("\n正在打开记忆设置…");
            hermes_cli::commands::handle_cli_memory(
                Some("setup".to_string()),
                None,
                hermes_cli::commands::MemorySetupCliOptions::yes_only(false),
            )
            .await?;
        } else {
            println!("\n正在打开 sentrux MCP 设置…");
            hermes_cli::commands::handle_cli_mcp(
                Some("sentrux-setup".to_string()),
                None,
                None,
                None,
                None,
                false,
            )
            .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tools_config_cov_tests {
    use super::*;

    #[test]
    fn model_catalog_badges_health_report_and_config_edge_cases() {
        assert_eq!(
            format_catalog_cache_badge(false, Some(5)),
            "cache-unverified"
        );
        assert_eq!(
            format_catalog_cache_badge(true, Some(10)),
            "signed-cache:fresh"
        );
        assert_eq!(format_catalog_cache_badge(true, Some(120)), "signed-cache");
        assert_eq!(format_catalog_cache_badge(true, None), "signed-cache");

        print_model_provider_catalog(&[]);
        print_model_provider_catalog(&[
            hermes_cli::model_switch::ProviderCatalogEntry {
                provider: "custom-unknown-provider".into(),
                models: vec!["m1".into()],
                total_models: 5,
            },
            hermes_cli::model_switch::ProviderCatalogEntry {
                provider: String::new(),
                models: vec!["m1".into()],
                total_models: 1,
            },
        ]);

        let rendered = render_computer_use_health_report(&serde_json::json!({
            "overall": "ok",
            "platform": "linux",
            "driver_version": "1.0"
        }));
        assert!(rendered.contains("cua-driver 1.0 on linux: ok"));

        let tmp = tempfile::tempdir().unwrap();
        let make_cli = || {
            let mut cli = <Cli as clap::Parser>::try_parse_from(["reformed"]).unwrap();
            cli.config_dir = Some(tmp.path().to_str().unwrap().to_string());
            cli
        };
        run_config(make_cli(), Some("get".into()), Some(".".into()), None).unwrap();
        run_config(
            make_cli(),
            Some("set".into()),
            Some("OPENAI_API_KEY".into()),
            Some("sk-test".into()),
        )
        .unwrap();
        run_config(
            make_cli(),
            Some("set".into()),
            Some("terminal.backend".into()),
            Some("local".into()),
        )
        .unwrap();
        std::fs::write(tmp.path().join("config.yaml"), "max_turns: 0\n").unwrap();
        assert!(run_config(make_cli(), Some("check".into()), None, None).is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn tools_wizard_cancel_and_optional_sections_subprocess() {
        const MODE: &str = "HERMES_TOOLS_CONFIG_COV_MODE";
        const PASS: &str = "tools_config_cov_pass";
        if let Ok(mode) = std::env::var(MODE) {
            let tmp = tempfile::tempdir().unwrap();
            let mut cli = <Cli as clap::Parser>::try_parse_from(["reformed"]).unwrap();
            cli.config_dir = Some(tmp.path().to_str().unwrap().to_string());
            let disk = hermes_config::GatewayConfig::default();
            if mode == "tools-cancel" {
                run_tools_setup_wizard(&cli).await.unwrap();
            } else {
                run_optional_setup_sections(&cli, &disk).await.unwrap();
            }
            println!("{PASS}");
            return;
        }

        let (_, module) = module_path!().split_once("::").unwrap();
        for (mode, stdin_bytes) in [
            ("tools-cancel", b"\xff".as_slice()),
            ("optional-cancel", b"\xff".as_slice()),
            ("optional-gateway", b"1\n\nq\n".as_slice()),
        ] {
            let home = tempfile::tempdir().unwrap();
            let hermes_dir = home.path().join(".hermes");
            std::fs::create_dir_all(&hermes_dir).unwrap();
            let mut cmd = std::process::Command::new(std::env::current_exe().unwrap()); // nosemgrep: rust.lang.security.current-exe.current-exe
            cmd.arg("--exact")
                .arg(format!(
                    "{module}::tools_wizard_cancel_and_optional_sections_subprocess"
                ))
                .arg("--nocapture")
                .env_clear()
                .current_dir(home.path())
                .env(MODE, mode)
                .env("HOME", home.path())
                .env("HERMES_HOME", &hermes_dir)
                .env("USERPROFILE", home.path())
                .env("XDG_CONFIG_HOME", home.path().join("config"))
                .env("XDG_DATA_HOME", home.path().join("data"))
                .env("XDG_CACHE_HOME", home.path().join("cache"));
            for key in ["PATH", "SYSTEMROOT", "COMSPEC", "TEMP", "TMP"] {
                if let Some(val) = std::env::var_os(key) {
                    cmd.env(key, val);
                }
            }
            if let Some(profile) = std::env::var_os("LLVM_PROFILE_FILE") {
                cmd.env("LLVM_PROFILE_FILE", std::path::absolute(profile).unwrap());
            }
            let (status, stdout, stderr) = crate::test_subprocess_helpers::run_bounded(
                &mut cmd,
                Some(stdin_bytes),
                std::time::Duration::from_secs(15),
                &format!("mode={mode}"),
            );
            assert!(
                status.success() && stdout.contains(PASS),
                "mode={mode} failed ({status}):\nstdout:\n{stdout}\nstderr:\n{stderr}"
            );
        }
    }
}
