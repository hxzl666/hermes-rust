/// Handle `reformed tools [action]`.
async fn run_tools(
    cli: Cli,
    action: Option<String>,
    name: Option<String>,
    platform: Option<String>,
    summary: bool,
) -> Result<(), AgentError> {
    let runtime_config =
        load_config(cli.config_dir.as_deref()).map_err(|e| AgentError::Config(e.to_string()))?;
    let registry = Arc::new(hermes_tools::ToolRegistry::new());
    let terminal_backend = build_terminal_backend(&runtime_config);
    let skill_store = Arc::new(FileSkillStore::new(hermes_config::skills_dir()));
    let skill_provider: Arc<dyn hermes_core::SkillProvider> =
        Arc::new(SkillManager::new(skill_store));
    hermes_tools::register_builtin_tools(&registry, terminal_backend, skill_provider);
    let tools = registry.list_tools();
    let base: PathBuf = cli
        .config_dir
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(hermes_home);
    let cfg_path = base.join("config.yaml");
    let (mut disk, edit) = hermes_config::UserConfigEdit::open(&cfg_path).map_err(|e| AgentError::Config(e.to_string()))?;

    match action.as_deref() {
        None | Some("list") => {
            let enabled = &disk.tools_config.enabled;
            let disabled = &disk.tools_config.disabled;
            if summary {
                println!(
                    "工具摘要（platform={}）：",
                    platform.as_deref().unwrap_or("cli")
                );
                println!(
                    "  已启用：{}",
                    if enabled.is_empty() {
                        "(none)".to_string()
                    } else {
                        enabled.join(", ")
                    }
                );
                println!(
                    "  已禁用：{}",
                    if disabled.is_empty() {
                        "(none)".to_string()
                    } else {
                        disabled.join(", ")
                    }
                );
                return Ok(());
            }

            println!("已注册工具（{}）：", tools.len());
            for tool in &tools {
                let state = if disabled.iter().any(|t| t == &tool.name) {
                    "disabled"
                } else {
                    "enabled"
                };
                println!("  • {} [{}] — {}", tool.name, state, tool.description);
            }
            println!("\n范围：{}", platform.as_deref().unwrap_or("cli"));
        }
        Some("enable") => {
            let tool_name = name.ok_or_else(|| {
                AgentError::Config("tools enable: usage `reformed tools enable <name>`".into())
            })?;
            if !disk.tools_config.enabled.iter().any(|t| t == &tool_name) {
                disk.tools_config.enabled.push(tool_name.clone());
            }
            disk.tools_config.disabled.retain(|t| t != &tool_name);
            edit.save(&disk).map_err(|e| AgentError::Config(e.to_string()))?;
            println!(
                "已启用工具 '{}'（平台 '{}'）。",
                tool_name,
                platform.as_deref().unwrap_or("cli")
            );
        }
        Some("disable") => {
            let tool_name = name.ok_or_else(|| {
                AgentError::Config("tools disable: usage `reformed tools disable <name>`".into())
            })?;
            if !disk.tools_config.disabled.iter().any(|t| t == &tool_name) {
                disk.tools_config.disabled.push(tool_name.clone());
            }
            disk.tools_config.enabled.retain(|t| t != &tool_name);
            edit.save(&disk).map_err(|e| AgentError::Config(e.to_string()))?;
            println!(
                "已禁用工具 '{}'（平台 '{}'）。",
                tool_name,
                platform.as_deref().unwrap_or("cli")
            );
        }
        Some(other) => {
            println!(
                "未知的工具操作：{}。请使用 'list'、'enable' 或 'disable'。",
                other
            );
        }
    }
    Ok(())
}

async fn run_tools_setup_wizard(cli: &Cli) -> Result<(), AgentError> {
    let runtime_config =
        load_config(cli.config_dir.as_deref()).map_err(|e| AgentError::Config(e.to_string()))?;
    let registry = Arc::new(hermes_tools::ToolRegistry::new());
    let terminal_backend = build_terminal_backend(&runtime_config);
    let skill_store = Arc::new(FileSkillStore::new(hermes_config::skills_dir()));
    let skill_provider: Arc<dyn hermes_core::SkillProvider> =
        Arc::new(SkillManager::new(skill_store));
    hermes_tools::register_builtin_tools(&registry, terminal_backend, skill_provider);
    let mut tools = registry.list_tools();
    tools.sort_by(|a, b| a.name.cmp(&b.name));

    let cfg_path = hermes_state_root(cli).join("config.yaml");
    let (mut disk, edit) = hermes_config::UserConfigEdit::open(&cfg_path).map_err(|e| AgentError::Config(e.to_string()))?;
    let explicit_enabled = !disk.tools_config.enabled.is_empty();

    let mut pre_selected: HashSet<usize> = HashSet::new();
    let mut rows: Vec<String> = Vec::with_capacity(tools.len());
    let summarize = |text: &str| -> String {
        let flattened: String = text
            .chars()
            .map(|ch| match ch {
                '\n' | '\r' | '\t' => ' ',
                c if c.is_control() => ' ',
                c => c,
            })
            .collect();
        let compact = flattened.split_whitespace().collect::<Vec<_>>().join(" ");
        let max_chars = 120usize;
        if compact.chars().count() <= max_chars {
            compact
        } else {
            let mut out = compact
                .chars()
                .take(max_chars.saturating_sub(1))
                .collect::<String>();
            out.push('…');
            out
        }
    };
    for (idx, tool) in tools.iter().enumerate() {
        let currently_enabled = if explicit_enabled {
            disk.tools_config
                .enabled
                .iter()
                .any(|name| name == &tool.name)
        } else {
            !disk
                .tools_config
                .disabled
                .iter()
                .any(|name| name == &tool.name)
        };
        if currently_enabled {
            pre_selected.insert(idx);
        }
        rows.push(format!(
            "{:<24} {:<8} {}",
            tool.name,
            if currently_enabled {
                "enabled"
            } else {
                "disabled"
            },
            summarize(&tool.description)
        ));
    }

    let result = hermes_cli::curses_checklist(
        "选择要启用的工具",
        &rows,
        &pre_selected,
        Some(&|selected| format!("已选择 {} 项", selected.len())),
    );
    if !result.confirmed {
        println!("工具设置已取消。");
        return Ok(());
    }

    let mut enabled_known: Vec<String> = result
        .selected
        .iter()
        .copied()
        .filter_map(|idx| tools.get(idx).map(|t| t.name.clone()))
        .collect();
    enabled_known.sort();
    enabled_known.dedup();
    let enabled_known_set: HashSet<String> = enabled_known.iter().cloned().collect();

    let mut known_tool_names: Vec<String> = tools.iter().map(|t| t.name.clone()).collect();
    known_tool_names.sort();
    known_tool_names.dedup();
    let known_tool_set: HashSet<String> = known_tool_names.iter().cloned().collect();

    let mut disabled_known: Vec<String> = known_tool_names
        .into_iter()
        .filter(|name| !enabled_known_set.contains(name))
        .collect();
    disabled_known.sort();
    disabled_known.dedup();

    // Preserve unknown/custom tool keys while replacing known-tool state.
    disk.tools_config
        .enabled
        .retain(|name| !known_tool_set.contains(name));
    disk.tools_config
        .disabled
        .retain(|name| !known_tool_set.contains(name));
    disk.tools_config.enabled.extend(enabled_known.clone());
    disk.tools_config.disabled.extend(disabled_known.clone());
    disk.tools_config.enabled.sort();
    disk.tools_config.enabled.dedup();
    disk.tools_config.disabled.sort();
    disk.tools_config.disabled.dedup();

    edit.save(&disk).map_err(|e| AgentError::Config(e.to_string()))?;
    println!(
        "已更新工具设置：{} 个启用，{} 个禁用（配置：{}）。",
        enabled_known.len(),
        disabled_known.len(),
        cfg_path.display()
    );
    Ok(())
}

/// One line for each `platform_toolsets` entry that names no built-in toolset
/// or tool and no configured MCP server, after one for an unreadable
/// `mcp_servers.json`.
///
/// An MCP server's toolset and tools exist only once the server is connected,
/// so the names a configured server answers to are accepted unchecked.
fn stale_platform_toolset_diagnostics(
    config: &hermes_config::GatewayConfig,
    home: &std::path::Path,
) -> Vec<String> {
    let registry = Arc::new(hermes_tools::ToolRegistry::new());
    let skill_store = Arc::new(FileSkillStore::new(hermes_config::skills_dir()));
    let skill_provider: Arc<dyn hermes_core::SkillProvider> =
        Arc::new(SkillManager::new(skill_store));
    hermes_tools::register_builtin_tools(&registry, build_terminal_backend(config), skill_provider);

    let mut diagnostics = Vec::new();
    let json_path = home.join("mcp_servers.json");
    let json_servers = match hermes_cli::mcp_config::load_mcp_config_if_exists(&json_path) {
        Ok(servers) => servers.unwrap_or_default(),
        Err(error) => {
            diagnostics.push(format!(
                "MCP servers were not read, so their names are not recognised below: {error}"
            ));
            Default::default()
        }
    };
    let mut mcp_names = std::collections::HashSet::new();
    let mut mcp_tool_prefixes = Vec::new();
    for name in config
        .mcp_servers
        .iter()
        .map(|server| &server.name)
        .chain(json_servers.servers.iter().map(|server| &server.name))
    {
        let safe = hermes_mcp::sanitize_mcp_name_component(name);
        mcp_tool_prefixes.push(format!("mcp_{safe}_"));
        mcp_names.insert(format!("mcp-{safe}"));
        mcp_names.insert(safe);
        mcp_names.insert(name.clone());
    }

    diagnostics.extend(
        hermes_tool_planning::unknown_platform_toolset_tokens(config, &registry)
            .into_iter()
            .filter(|(_, token)| {
                !mcp_names.contains(token)
                    && !mcp_tool_prefixes
                        .iter()
                        .any(|prefix| token.starts_with(prefix))
            })
            .map(|(platform, token)| {
                format!(
                    "platform_toolsets.{platform} names '{token}', which is not a built-in toolset \
                     or tool or a configured MCP server. Run `reformed config edit` to remove or \
                     replace it."
                )
            }),
    );
    diagnostics
}

/// Handle `reformed config [action] [key] [value]`.
fn run_config(
    cli: Cli,
    action: Option<String>,
    key: Option<String>,
    value: Option<String>,
) -> Result<(), AgentError> {
    let config =
        load_config(cli.config_dir.as_deref()).map_err(|e| AgentError::Config(e.to_string()))?;

    match action.as_deref() {
        None => {
            // Show full config as JSON
            let json = serde_json::to_string_pretty(&config)
                .map_err(|e| AgentError::Config(e.to_string()))?;
            println!("{}", json);
        }
        Some("get") => {
            let key = key.ok_or_else(|| {
                AgentError::Config("Missing key. Usage: reformed config get <key>".into())
            })?;
            match user_config_field_display(&config, &key) {
                Ok(s) => println!("{}", s),
                Err(_) => println!("未知的配置键：{}", key),
            }
        }
        Some("set") => {
            let key = key.ok_or_else(|| {
                AgentError::Config("Missing key. Usage: reformed config set <key> <value>".into())
            })?;
            let value = value.ok_or_else(|| {
                AgentError::Config("Missing value. Usage: reformed config set <key> <value>".into())
            })?;
            let base: PathBuf = cli
                .config_dir
                .as_ref()
                .map(PathBuf::from)
                .unwrap_or_else(hermes_home);
            let outcome = set_user_config_value(&base, &key, &value)
                .map_err(|e| AgentError::Config(e.to_string()))?;
            if let (Some(cfg_path), Some(env_path), Some(env_key)) = (
                outcome.config_path.as_ref(),
                outcome.env_path.as_ref(),
                outcome.env_key.as_ref(),
            ) {
                println!(
                    "已保存 {} = {} -> {} 和 {} -> {}",
                    key,
                    value,
                    cfg_path.display(),
                    env_key,
                    env_path.display()
                );
            } else if let Some(cfg_path) = outcome.config_path.as_ref() {
                println!("已保存 {} = {} -> {}", key, value, cfg_path.display());
            } else if let (Some(env_path), Some(env_key)) =
                (outcome.env_path.as_ref(), outcome.env_key.as_ref())
            {
                println!("已保存 {} -> {}", env_key, env_path.display());
            }
        }
        Some("show") => {
            let json = serde_json::to_string_pretty(&config)
                .map_err(|e| AgentError::Config(e.to_string()))?;
            println!("{}", json);
        }
        Some("path") => {
            let base: PathBuf = cli
                .config_dir
                .as_ref()
                .map(PathBuf::from)
                .unwrap_or_else(hermes_home);
            let cfg_path = base.join("config.yaml");
            println!("{}", cfg_path.display());
        }
        Some("env-path") => {
            let env_path = hermes_home().join(".env");
            println!("{}", env_path.display());
            if env_path.exists() {
                println!("（存在）");
            } else {
                println!("（未找到——创建它以设置环境覆盖）");
            }
        }
        Some("check") | Some("validate") => {
            println!("正在验证配置…");
            println!("配置有效。✓");
            let base: PathBuf = cli
                .config_dir
                .as_ref()
                .map(PathBuf::from)
                .unwrap_or_else(hermes_home);
            let stale = stale_platform_toolset_diagnostics(&config, &base);
            if !stale.is_empty() {
                println!("平台工具集警告：");
                for diagnostic in &stale {
                    println!("  ⚠ {diagnostic}");
                }
            }
        }
        Some("edit") => {
            let base: PathBuf = cli
                .config_dir
                .as_ref()
                .map(PathBuf::from)
                .unwrap_or_else(hermes_home);
            let cfg_path = base.join("config.yaml");
            let editor = std::env::var("EDITOR").unwrap_or_else(|_| "vi".into());
            println!("正在打开 {}（编辑器 {}）…", cfg_path.display(), editor);
            let status = std::process::Command::new(&editor).arg(&cfg_path).status();
            match status {
                Ok(s) if s.success() => println!("配置已保存。"),
                Ok(s) => println!("编辑器退出状态：{}", s),
                Err(e) => println!("无法启动编辑器 '{}'：{}", editor, e),
            }
        }
        Some("migrate") => {
            println!("配置迁移");
            println!("----------------");
            let base: PathBuf = cli
                .config_dir
                .as_ref()
                .map(PathBuf::from)
                .unwrap_or_else(hermes_home);
            let old_json = base.join("config.json");
            let new_yaml = base.join("config.yaml");
            if old_json.exists() && !new_yaml.exists() {
                println!("发现旧版 config.json——正在转换为 config.yaml…");
                match std::fs::read_to_string(&old_json) {
                    Ok(content) => {
                        if let Some(yaml) = serde_json::from_str::<serde_json::Value>(&content)
                            .ok()
                            .and_then(|val| serde_yaml::to_string(&val).ok())
                        {
                            std::fs::write(&new_yaml, &yaml)
                                .map_err(|e| AgentError::Io(e.to_string()))?;
                            println!("已迁移 config.json -> config.yaml");
                            println!("旧的 config.json 已保留。");
                        } else {
                            println!("无法将 config.json 解析为 JSON。");
                        }
                    }
                    Err(e) => println!("无法读取 config.json：{}", e),
                }
            } else if new_yaml.exists() {
                println!("config.yaml 已存在。无需迁移。");
            } else {
                println!("未找到旧版 config.json。无需迁移。");
            }
        }
        Some(other) => {
            println!("未知的配置操作：'{}'。", other);
            println!("可用：show、get、set、path、env-path、check、edit、migrate");
        }
    }
    Ok(())
}

include!("tools_config_part2.rs");

#[cfg(all(test, any(coverage, feature = "coverage-gen")))]
#[path = "tools_config_coverage_gen.rs"]
mod coverage_gen_main_tools_config;
