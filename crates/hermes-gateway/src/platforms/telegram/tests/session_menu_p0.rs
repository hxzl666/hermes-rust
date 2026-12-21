// P0/P1 tests for W6 Telegram command menu (B-3 P1 #1..#5).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn menu_test_config() -> TelegramConfig {
    serde_json::from_value(json!({
        "token": "fake_menu_token_12345",
        "command_menu_enabled": true,
        "command_menu_max_commands": 60,
        "command_menu_priority": [],
        "command_menu_priority_mode": "prepend"
    }))
    .expect("valid telegram menu test config")
}

#[test]
fn w6_dynamic_skills_appear_with_40_char_desc_and_priority_before_cap() {
    let mut cfg = menu_test_config();
    cfg.command_menu_max_commands = 5;
    cfg.command_menu_priority = vec!["my-helper".into(), "status".into()];
    cfg.command_menu_priority_mode = "prepend".into();
    let adapter = TelegramAdapter::new(cfg).expect("adapter");

    let dynamic = vec![
        DynamicMenuEntry {
            name: "my-helper".into(),
            description: "  Super long skill description — with em-dash that definitely exceeds forty characters  ".into(),
            is_skill: true,
            args_hint: None,
        },
        DynamicMenuEntry {
            name: "plugin-needs-arg".into(),
            description: "Plugin requiring an argument".into(),
            is_skill: false,
            args_hint: Some("<target>".into()),
        },
        DynamicMenuEntry {
            name: "plugin-ok".into(),
            description: "Plugin without required arg".into(),
            is_skill: false,
            args_hint: Some("[optional]".into()),
        },
    ];

    let (menu, hidden) = adapter.build_command_menu_with_dynamic_entries(dynamic, false);
    assert_eq!(menu.len(), 5);
    assert!(
        hidden > 0,
        "expected positive hidden count when capped at 5"
    );
    // Prioritized dynamic skill leads before cap, displacing unprioritized core commands
    assert_eq!(menu[0].command, "my_helper");
    assert_eq!(menu[1].command, "status");
    // Skill description truncated to <= 40 chars and Unicode em-dash normalized to ASCII '-'
    assert!(
        menu[0].description.chars().count() <= 40,
        "desc: {}",
        menu[0].description
    );
    assert!(
        menu[0].description.ends_with("..."),
        "desc: {}",
        menu[0].description
    );
    assert!(
        !menu[0].description.contains('\u{2014}'),
        "desc: {}",
        menu[0].description
    );
    assert!(
        menu[0].description.contains('-'),
        "desc: {}",
        menu[0].description
    );
    // Plugin requiring `<target>` is excluded even with large cap
    let mut wide_cfg = menu_test_config();
    wide_cfg.command_menu_max_commands = 100;
    let wide_adapter = TelegramAdapter::new(wide_cfg).expect("wide adapter");
    let (wide_menu, _) = wide_adapter.build_command_menu_with_dynamic_entries(
        vec![
            DynamicMenuEntry {
                name: "plugin-needs-arg".into(),
                description: "Needs arg".into(),
                is_skill: false,
                args_hint: Some("<target>".into()),
            },
            DynamicMenuEntry {
                name: "plugin-ok".into(),
                description: "No required arg".into(),
                is_skill: false,
                args_hint: None,
            },
        ],
        false,
    );
    assert!(!wide_menu.iter().any(|c| c.command == "plugin_needs_arg"));
    assert!(wide_menu.iter().any(|c| c.command == "plugin_ok"));
}

#[test]
fn w6_unicode_dash_normalization_non_ascii_guard_and_32_char_collision() {
    // Unicode dashes folded to ASCII '-' and trimmed
    let desc = TelegramAdapter::normalize_telegram_description(
        "  a\u{2012}b\u{2013}c\u{2014}d\u{2015}e\u{2212}f  ",
    );
    assert_eq!(desc, "a-b-c-d-e-f");

    // Non-ASCII letter-loss guard drops names that lose non-ASCII letters
    assert_eq!(
        TelegramAdapter::sanitize_bot_command_name("中文helper"),
        None
    );
    assert_eq!(
        TelegramAdapter::sanitize_bot_command_name("café_tool"),
        None
    );
    assert_eq!(
        TelegramAdapter::sanitize_bot_command_name("/my-valid-skill"),
        Some("my_valid_skill".to_string())
    );

    // 32-char collision resolution appends 0..9 and respects reserved/alias/retired names
    let mut cfg = menu_test_config();
    cfg.command_menu_max_commands = 100;
    let adapter = TelegramAdapter::new(cfg).expect("adapter");

    let shared_prefix = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"; // exactly 32 chars
    let dynamic = vec![
        DynamicMenuEntry {
            name: "中文helper".into(),
            description: "Should be dropped".into(),
            is_skill: true,
            args_hint: None,
        },
        // Collides with core alias `commands` (alias of `/help`) -> dropped
        DynamicMenuEntry {
            name: "commands".into(),
            description: "Alias collision".into(),
            is_skill: true,
            args_hint: None,
        },
        // Collides with retired name `gateway` -> dropped
        DynamicMenuEntry {
            name: "gateway".into(),
            description: "Retired collision".into(),
            is_skill: true,
            args_hint: None,
        },
        // Three >32-char skills sharing the exact same 32-char prefix
        DynamicMenuEntry {
            name: format!("{shared_prefix}_one"),
            description: "First long skill".into(),
            is_skill: true,
            args_hint: None,
        },
        DynamicMenuEntry {
            name: format!("{shared_prefix}_two"),
            description: "Second long skill".into(),
            is_skill: true,
            args_hint: None,
        },
        DynamicMenuEntry {
            name: format!("{shared_prefix}_three"),
            description: "Third long skill".into(),
            is_skill: true,
            args_hint: None,
        },
    ];

    let (menu, _) = adapter.build_command_menu_with_dynamic_entries(dynamic, false);
    let names: Vec<&str> = menu.iter().map(|c| c.command.as_str()).collect();
    assert!(
        !names.contains(&"helper"),
        "non-ASCII skill must be dropped, not stripped to helper"
    );
    assert!(
        !names.contains(&"commands"),
        "core alias collision must be dropped"
    );
    assert!(
        !names.contains(&"gateway"),
        "retired command collision must be dropped"
    );
    assert!(
        names.contains(&shared_prefix),
        "first 32-char skill keeps 32-char prefix"
    );
    let expected0 = format!("{}0", &shared_prefix[..31]);
    let expected1 = format!("{}1", &shared_prefix[..31]);
    assert!(
        names.contains(&expected0.as_str()),
        "second collision gets 0 suffix: {names:?}"
    );
    assert!(
        names.contains(&expected1.as_str()),
        "third collision gets 1 suffix: {names:?}"
    );
}

#[test]
fn w6_priority_modes_demoted_start_dead_entries_removed_and_verbose_config_gate() {
    // Default priority has no dead `commands`/`platform` and demotes `start`
    let defaults = TelegramAdapter::default_command_menu_priority();
    assert!(!defaults.iter().any(|n| n == "commands"));
    assert!(!defaults.iter().any(|n| n == "platform"));
    assert!(!defaults.iter().any(|n| n == "start"));
    assert_eq!(defaults[0], "help");

    // Config gate: `/verbose` omitted when disabled, included when enabled
    let mut cfg = menu_test_config();
    cfg.command_menu_max_commands = 100;
    let adapter = TelegramAdapter::new(cfg).expect("adapter");
    let (without_verbose, _) = adapter.build_command_menu_with_dynamic_entries(Vec::new(), false);
    assert!(!without_verbose.iter().any(|c| c.command == "verbose"));
    let (with_verbose, _) = adapter.build_command_menu_with_dynamic_entries(Vec::new(), true);
    assert!(with_verbose.iter().any(|c| c.command == "verbose"));

    // `/approve` and `/deny` descriptions reflect command approval, not DM allowlist
    let approve = with_verbose
        .iter()
        .find(|c| c.command == "approve")
        .unwrap();
    let deny = with_verbose.iter().find(|c| c.command == "deny").unwrap();
    assert!(approve.description.contains("命令"));
    assert!(deny.description.contains("命令"));

    // Priority mode: replace
    let mut replace_cfg = menu_test_config();
    replace_cfg.command_menu_max_commands = 3;
    replace_cfg.command_menu_priority_mode = "replace".into();
    replace_cfg.command_menu_priority = vec!["model".into(), "yolo".into(), "status".into()];
    let replace_adapter = TelegramAdapter::new(replace_cfg).expect("replace adapter");
    let (replace_menu, hidden) =
        replace_adapter.build_command_menu_with_dynamic_entries(Vec::new(), false);
    let replace_names: Vec<&str> = replace_menu.iter().map(|c| c.command.as_str()).collect();
    assert_eq!(replace_names, vec!["model", "yolo", "status"]);
    assert!(hidden > 0);

    // Priority mode: append (default leads, then configured)
    let mut append_cfg = menu_test_config();
    append_cfg.command_menu_max_commands = 4;
    append_cfg.command_menu_priority_mode = "append".into();
    append_cfg.command_menu_priority = vec!["insights".into()];
    let append_adapter = TelegramAdapter::new(append_cfg).expect("append adapter");
    let (append_menu, _) =
        append_adapter.build_command_menu_with_dynamic_entries(Vec::new(), false);
    assert_eq!(append_menu[0].command, "help");
    assert_eq!(append_menu[1].command, "new");

    // Cap clamped to 1..=100
    let mut zero_cfg = menu_test_config();
    zero_cfg.command_menu_max_commands = 0;
    assert_eq!(
        TelegramAdapter::new(zero_cfg).unwrap().command_menu_limit(),
        1
    );
    let mut huge_cfg = menu_test_config();
    huge_cfg.command_menu_max_commands = 999;
    assert_eq!(
        TelegramAdapter::new(huge_cfg).unwrap().command_menu_limit(),
        100
    );
}

#[tokio::test]
async fn w6_disabled_menu_calls_delete_my_commands_and_scope_loop_continues_on_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/deleteMyCommands"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "result": true
        })))
        .expect(3)
        .mount(&server)
        .await;

    let mut disabled_cfg = menu_test_config();
    disabled_cfg.command_menu_enabled = false;
    let mut adapter = TelegramAdapter::new(disabled_cfg).expect("adapter");
    adapter.api_base = server.uri();

    let registered = adapter
        .register_command_menu()
        .await
        .expect("disabled returns Ok(0)");
    assert_eq!(registered, 0);
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 3);

    // Partial failure in setMyCommands scope loop does NOT abort remaining scopes
    let partial_server = MockServer::start().await;
    let call_counter = Arc::new(AtomicUsize::new(0));
    let counter_clone = Arc::clone(&call_counter);
    Mock::given(method("POST"))
        .and(path("/setMyCommands"))
        .respond_with(move |_req: &wiremock::Request| {
            let n = counter_clone.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                ResponseTemplate::new(200).set_body_json(json!({
                    "ok": false,
                    "description": "first scope rejected"
                }))
            } else {
                ResponseTemplate::new(200).set_body_json(json!({
                    "ok": true,
                    "result": true
                }))
            }
        })
        .expect(3)
        .mount(&partial_server)
        .await;

    let mut partial_cfg = menu_test_config();
    partial_cfg.command_menu_max_commands = 5;
    let mut partial_adapter = TelegramAdapter::new(partial_cfg).expect("adapter");
    partial_adapter.api_base = partial_server.uri();
    let count = partial_adapter
        .register_command_menu()
        .await
        .expect("partial scope success must not abort remaining scopes");
    assert_eq!(count, 5);
    assert_eq!(call_counter.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn w6_reload_skills_command_triggers_menu_refresh_hook() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/setMyCommands"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "result": true
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "result": { "message_id": 77 }
        })))
        .mount(&server)
        .await;

    let mut cfg = menu_test_config();
    cfg.command_menu_max_commands = 10;
    let mut adapter = TelegramAdapter::new(cfg).expect("adapter");
    adapter.api_base = server.uri();
    let adapter = Arc::new(adapter);

    let sessions = Arc::new(crate::session::SessionManager::new(
        hermes_config::session::SessionConfig::default(),
    ));
    let mut dm = crate::dm::DmManager::with_pair_behavior();
    dm.authorize_user("u1");
    let gw = crate::gateway::Gateway::new(sessions, dm, crate::gateway::GatewayConfig::default());
    gw.register_adapter("telegram", adapter.clone()).await;
    let adapter_for_refresh = adapter.clone();
    gw.register_command_menu_refresh_handler(Arc::new(move || {
        let a = adapter_for_refresh.clone();
        Box::pin(async move { a.refresh_command_menu().await })
    }))
    .await;

    let incoming = crate::gateway::IncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "u1".into(),
        text: "/reload-skills".into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    };
    gw.route_message(&incoming).await.expect("reload-skills");

    let reqs = server.received_requests().await.unwrap();
    let set_cmd_calls = reqs
        .iter()
        .filter(|r| r.url.path() == "/setMyCommands")
        .count();
    assert_eq!(
        set_cmd_calls, 3,
        "expected 3 setMyCommands calls on /reload-skills"
    );
}

#[test]
fn p1_6_real_skill_discovery_uses_command_slug_and_telegram_platform_filter() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let skills_root = tmp.path().join("skills");
    let bundles_dir = tmp.path().join("skill-bundles");
    let plugins_dir = tmp.path().join("plugins");

    let write_skill = |rel: &str, content: &str| {
        let dir = skills_root.join(rel);
        std::fs::create_dir_all(&dir).expect("mkdir skill");
        std::fs::write(dir.join("SKILL.md"), content).expect("write SKILL.md");
    };

    // Display name with spaces -> slug is `my-helper` -> Telegram menu must advertise `my_helper`,
    // NOT `my` or `myhelper`, and `/my_helper` must resolve via real skill discovery.
    write_skill(
        "my-helper",
        "---\nname: My Helper\ndescription: Helper with spaces in display name\n---\n# My Helper\nDo work.\n",
    );
    // Telegram-targeted skill must be included even when host OS is linux/macos/windows.
    write_skill(
        "tg-brief",
        "---\nname: Telegram Brief\nplatform: telegram\ndescription: Telegram-specific brief\n---\n# Telegram Brief\nBrief.\n",
    );
    // Host-OS-constrained skill (`platform: <current OS>`) MUST stay visible & routable on Telegram (P2-1).
    let current_os = std::env::consts::OS;
    let other_os = if current_os == "linux" {
        "darwin"
    } else {
        "linux"
    };
    write_skill(
        "host-os-only",
        &format!(
            "---\nname: Host OS Tool\nplatform: {current_os}\ndescription: Host OS tool\n---\n# Host OS\nOS tool.\n"
        ),
    );
    // Incompatible-OS skill (`platform: <other OS>`) MUST be excluded on Telegram.
    write_skill(
        "other-os-only",
        &format!(
            "---\nname: Other OS Tool\nplatform: {other_os}\ndescription: Other OS only\n---\n# Other OS\nOther OS.\n"
        ),
    );
    // Non-Telegram platform skill must be excluded.
    write_skill(
        "discord-only",
        "---\nname: Discord Tool\nplatform: discord\ndescription: Discord only\n---\n# Discord\nDiscord only.\n",
    );
    // Explicitly disabled skill must be excluded.
    write_skill(
        "disabled-one",
        "---\nname: Disabled One\ndescription: Disabled skill\n---\n# Disabled\nNope.\n",
    );
    // `.hub` skills must stay excluded.
    write_skill(
        ".hub/hub-helper",
        "---\nname: Hub Helper\ndescription: Hub skill\n---\n# Hub\nHidden.\n",
    );

    let skill_cfg = TelegramAdapter::telegram_skill_resolver_config(
        vec![skills_root],
        Vec::new(),
        vec!["disabled-one".to_string()],
    );
    assert_eq!(skill_cfg.platform.as_deref(), Some("telegram"));

    let dynamic =
        TelegramAdapter::collect_dynamic_menu_entries_in(&skill_cfg, &bundles_dir, &plugins_dir);

    let mut cfg = menu_test_config();
    cfg.command_menu_max_commands = 100;
    let adapter = TelegramAdapter::new(cfg).expect("adapter");
    let (menu, _) = adapter.build_command_menu_with_dynamic_entries(dynamic, false);
    let names: Vec<&str> = menu.iter().map(|c| c.command.as_str()).collect();

    assert!(
        names.contains(&"my_helper"),
        "skill 'My Helper' must appear as /my_helper from entry.command slug, got: {names:?}"
    );
    assert!(!names.contains(&"myhelper"));
    assert!(!names.contains(&"my"));
    assert!(
        names.contains(&"telegram_brief"),
        "platform: telegram skill must appear in Telegram menu, got: {names:?}"
    );
    assert!(
        names.contains(&"host_os_tool"),
        "current host OS platform skill must appear in Telegram menu (P2-1), got: {names:?}"
    );
    assert!(
        !names.contains(&"other_os_tool"),
        "other OS platform skill must NOT appear in Telegram menu, got: {names:?}"
    );
    assert!(!names.contains(&"discord_tool"));
    assert!(!names.contains(&"disabled_one"));
    assert!(!names.contains(&"hub_helper"));

    // Verify the advertised `/my_helper`, `/telegram_brief`, and `/host_os_tool` commands actually resolve!
    let resolved_helper = hermes_tools::skill_commands::resolve_installed_skill_slash_command(
        "/my_helper",
        "check status",
        &skill_cfg,
    )
    .expect("resolve ok")
    .expect("my_helper must resolve to installed skill");
    assert_eq!(resolved_helper.command, "/my-helper");
    assert_eq!(resolved_helper.skill_name, "My Helper");

    let resolved_tg = hermes_tools::skill_commands::resolve_installed_skill_slash_command(
        "/telegram_brief",
        "",
        &skill_cfg,
    )
    .expect("resolve ok")
    .expect("telegram_brief must resolve with telegram platform filter");
    assert_eq!(resolved_tg.command, "/telegram-brief");

    let resolved_os = hermes_tools::skill_commands::resolve_installed_skill_slash_command(
        "/host_os_tool",
        "",
        &skill_cfg,
    )
    .expect("resolve ok")
    .expect("host_os_tool must resolve on telegram when host OS matches");
    assert_eq!(resolved_os.command, "/host-os-tool");
}

#[test]
fn p1_6_real_plugin_and_bundle_discovery_from_installed_sources() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let skills_root = tmp.path().join("skills");
    let bundles_dir = tmp.path().join("skill-bundles");
    let plugins_dir = tmp.path().join("plugins");
    std::fs::create_dir_all(&skills_root).expect("mkdir skills");
    std::fs::create_dir_all(&bundles_dir).expect("mkdir bundles");
    std::fs::create_dir_all(plugins_dir.join("ops-tools")).expect("mkdir ops plugin");
    std::fs::create_dir_all(plugins_dir.join("broken-plugin")).expect("mkdir broken plugin");

    // Unroutable plugin.yaml manifests must NOT be advertised as dead Telegram buttons.
    std::fs::write(
        plugins_dir.join("ops-tools").join("plugin.yaml"),
        r#"
name: ops-tools
version: "1.0.0"
description: Ops tools
commands:
  - name: ops-health
  - name: ops-tg
    description: "Telegram ops check"
    args_hint: "[verbose]"
    platforms: [telegram]
"#,
    )
    .expect("write plugin.yaml");
    std::fs::write(
        plugins_dir.join("broken-plugin").join("plugin.yaml"),
        "name: [unterminated\n",
    )
    .expect("write broken plugin.yaml");

    // Real skill bundles (normal with Chinese fallback desc, collision with skill, >32-char skipped,
    // empty skills skipped, malformed YAML skipped).
    std::fs::write(
        bundles_dir.join("morning-pack.yaml"),
        "name: Morning Pack\nskills:\n  - alpha\n  - beta\n",
    )
    .expect("write morning-pack.yaml");
    std::fs::write(
        bundles_dir.join("overlap-cmd.yaml"),
        "name: Overlap Cmd\ndescription: Bundle priority description\nskills:\n  - alpha\n",
    )
    .expect("write overlap-cmd.yaml");
    std::fs::write(
        bundles_dir.join("overlong.yaml"),
        "name: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-too-long\ndescription: Over 32 chars\nskills:\n  - alpha\n",
    )
    .expect("write overlong.yaml");
    std::fs::write(
        bundles_dir.join("empty.yaml"),
        "name: Empty Bundle\nskills: []\n",
    )
    .expect("write empty.yaml");
    std::fs::write(bundles_dir.join("broken.yaml"), ":::not valid yaml[[[")
        .expect("write broken.yaml");

    // Installed skill sharing slug `overlap-cmd` with the bundle above -> bundle must win.
    let overlap_skill_dir = skills_root.join("overlap-cmd");
    std::fs::create_dir_all(&overlap_skill_dir).expect("mkdir overlap skill");
    std::fs::write(
        overlap_skill_dir.join("SKILL.md"),
        "---\nname: Overlap Cmd\ndescription: Skill loses description\n---\n# Overlap\nSkill.\n",
    )
    .expect("write overlap SKILL.md");

    let skill_cfg =
        TelegramAdapter::telegram_skill_resolver_config(vec![skills_root], Vec::new(), Vec::new());
    let dynamic =
        TelegramAdapter::collect_dynamic_menu_entries_in(&skill_cfg, &bundles_dir, &plugins_dir);

    let mut cfg = menu_test_config();
    cfg.command_menu_max_commands = 100;
    let adapter = TelegramAdapter::new(cfg).expect("adapter");
    let (menu, _) = adapter.build_command_menu_with_dynamic_entries(dynamic, false);

    let find = |cmd: &str| menu.iter().find(|entry| entry.command == cmd);

    assert!(
        find("ops_health").is_none() && find("ops_tg").is_none(),
        "unroutable plugin.yaml commands must NOT be advertised in Telegram menu"
    );

    let morning = find("morning_pack").expect("skill bundle morning_pack must appear");
    assert_eq!(morning.description, "加载 2 个技能");

    let overlap = find("overlap_cmd").expect("bundle overlap_cmd must appear");
    assert_eq!(
        overlap.description, "Bundle priority description",
        "bundle must take precedence over colliding skill"
    );

    assert!(
        !menu
            .iter()
            .any(|c| c.command.starts_with("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")),
        ">32-char skill bundle must be skipped when clamping would break exact-slug dispatch"
    );
    assert!(find("empty_bundle").is_none());
}

#[tokio::test]
async fn p1_1_every_advertised_telegram_menu_entry_dispatches_without_unknown_command() {
    struct ScopedMenuEnv {
        prev_hermes: Option<String>,
        prev_reformed: Option<String>,
        prev_bundles: Option<String>,
        prev_home: Option<String>,
        _lock: std::sync::MutexGuard<'static, ()>,
    }
    impl ScopedMenuEnv {
        fn set(root: &std::path::Path) -> Self {
            let lock = crate::gateway::tests::ENV_LOCK
                .get_or_init(|| std::sync::Mutex::new(()))
                .lock()
                .expect("env lock");
            let prev_hermes = std::env::var("HERMES_HOME").ok();
            let prev_reformed = std::env::var("REFORMED_AGENT_HOME").ok();
            let prev_bundles = std::env::var("HERMES_BUNDLES_DIR").ok();
            let prev_home = std::env::var("HOME").ok();
            std::env::set_var("HERMES_HOME", root);
            std::env::remove_var("REFORMED_AGENT_HOME");
            std::env::remove_var("HERMES_BUNDLES_DIR");
            std::env::set_var("HOME", root);
            Self {
                prev_hermes,
                prev_reformed,
                prev_bundles,
                prev_home,
                _lock: lock,
            }
        }
    }
    impl Drop for ScopedMenuEnv {
        fn drop(&mut self) {
            let restore = |k: &str, v: &Option<String>| match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            };
            restore("HERMES_HOME", &self.prev_hermes);
            restore("REFORMED_AGENT_HOME", &self.prev_reformed);
            restore("HERMES_BUNDLES_DIR", &self.prev_bundles);
            restore("HOME", &self.prev_home);
        }
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let _env = ScopedMenuEnv::set(tmp.path());

    let skills_root = tmp.path().join("skills");
    let bundles_dir = tmp.path().join("skill-bundles");
    let plugins_dir = tmp.path().join("plugins");
    std::fs::create_dir_all(&skills_root).expect("mkdir skills");
    std::fs::create_dir_all(&bundles_dir).expect("mkdir bundles");
    std::fs::create_dir_all(plugins_dir.join("ops-tools")).expect("mkdir plugins");

    // Unroutable plugin manifest — must not show up in menu.
    std::fs::write(
        plugins_dir.join("ops-tools").join("plugin.yaml"),
        "name: ops-tools\ncommands:\n  - name: ghost-plugin-cmd\n",
    )
    .expect("write plugin.yaml");

    let write_skill = |rel: &str, content: &str| {
        let dir = skills_root.join(rel);
        std::fs::create_dir_all(&dir).expect("mkdir skill");
        std::fs::write(dir.join("SKILL.md"), content).expect("write SKILL.md");
    };

    write_skill(
        "alpha",
        "---\nname: Alpha Skill\ndescription: Alpha helper\n---\n# Alpha\nALPHA_MARKER\n",
    );
    write_skill(
        "beta",
        "---\nname: Beta Skill\ndescription: Beta helper\n---\n# Beta\nBETA_MARKER\n",
    );
    write_skill(
        "host-os-tool",
        &format!(
            "---\nname: Host OS Tool\nplatform: {}\ndescription: Host OS helper\n---\n# Host OS\nHOST_OS_MARKER\n",
            std::env::consts::OS
        ),
    );
    write_skill(
        "overlap-cmd",
        "---\nname: Overlap Cmd\ndescription: Individual skill\n---\n# Overlap\nINDIVIDUAL_SKILL_MARKER\n",
    );
    // Two colliding >32-char skill slugs -> first clamps to 32 chars, second to 31 chars + '0'.
    write_skill(
        "long-one",
        "---\nname: super-long-automated-workflow-alpha-one\ndescription: Long skill one\n---\n# Long One\nLONG_ONE_MARKER\n",
    );
    write_skill(
        "long-two",
        "---\nname: super-long-automated-workflow-alpha-two\ndescription: Long skill two\n---\n# Long Two\nLONG_TWO_MARKER\n",
    );

    // Skill bundles: normal multi-skill, overlapping-with-skill, missing-members, and >32-char.
    std::fs::write(
        bundles_dir.join("morning-pack.yaml"),
        "name: Morning Pack\ndescription: Morning checks\ninstruction: BUNDLE_INST_MARKER\nskills:\n  - alpha-skill\n  - beta-skill\n",
    )
    .expect("write morning-pack.yaml");
    std::fs::write(
        bundles_dir.join("overlap-cmd.yaml"),
        "name: Overlap Cmd\ndescription: Overlap bundle\nskills:\n  - alpha-skill\n",
    )
    .expect("write overlap-cmd.yaml");
    std::fs::write(
        bundles_dir.join("missing-pack.yaml"),
        "name: Missing Pack\ndescription: Bundle with uninstalled members\nskills:\n  - not-installed-member\n",
    )
    .expect("write missing-pack.yaml");
    std::fs::write(
        bundles_dir.join("overlong-bundle.yaml"),
        "name: overlong-bundle-slug-exceeding-thirty-two-characters\nskills:\n  - alpha-skill\n",
    )
    .expect("write overlong-bundle.yaml");

    let mut tg_cfg = menu_test_config();
    tg_cfg.command_menu_max_commands = 100;
    let tg_adapter = TelegramAdapter::new(tg_cfg).expect("adapter");
    let dynamic = TelegramAdapter::collect_dynamic_menu_entries();
    let (menu, hidden) = tg_adapter.build_command_menu_with_dynamic_entries(dynamic, true);
    assert_eq!(hidden, 0, "expected all menu entries to fit under cap 100");

    let menu_names: Vec<&str> = menu.iter().map(|c| c.command.as_str()).collect();
    assert!(!menu_names.contains(&"ghost_plugin_cmd"));
    assert!(menu_names.contains(&"morning_pack"));
    assert!(menu_names.contains(&"overlap_cmd"));
    assert!(menu_names.contains(&"missing_pack"));
    assert!(menu_names.contains(&"host_os_tool"));
    assert!(menu_names.contains(&"super_long_automated_workflow_al"));
    assert!(menu_names.contains(&"super_long_automated_workflow_a0"));

    // Wire a real Gateway backed by a recording adapter and recording agent handler.
    #[derive(Clone)]
    struct CaptureAdapter {
        replies: Arc<std::sync::Mutex<Vec<String>>>,
    }
    #[async_trait::async_trait]
    impl hermes_core::PlatformAdapter for CaptureAdapter {
        async fn start(&self) -> Result<(), hermes_core::GatewayError> {
            Ok(())
        }
        async fn stop(&self) -> Result<(), hermes_core::GatewayError> {
            Ok(())
        }
        async fn send_message(
            &self,
            _chat_id: &str,
            content: &str,
            _parse_mode: Option<hermes_core::ParseMode>,
        ) -> Result<(), hermes_core::GatewayError> {
            self.replies.lock().unwrap().push(content.to_string());
            Ok(())
        }
        async fn edit_message(
            &self,
            _chat_id: &str,
            _message_id: &str,
            _content: &str,
        ) -> Result<(), hermes_core::GatewayError> {
            Ok(())
        }
        async fn send_file(
            &self,
            _chat_id: &str,
            _path: &str,
            _caption: Option<&str>,
        ) -> Result<(), hermes_core::GatewayError> {
            Ok(())
        }
        fn platform_name(&self) -> &str {
            "telegram"
        }
        fn is_running(&self) -> bool {
            true
        }
    }

    let replies = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let agent_inputs = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sessions = Arc::new(crate::SessionManager::new(
        hermes_config::SessionConfig::default(),
    ));
    let mut dm = crate::DmManager::with_pair_behavior();
    dm.authorize_user("42");
    let gw = crate::Gateway::new(sessions, dm, crate::gateway::GatewayConfig::default());
    gw.register_adapter(
        "telegram",
        Arc::new(CaptureAdapter {
            replies: replies.clone(),
        }),
    )
    .await;
    let inputs_for_handler = agent_inputs.clone();
    gw.set_message_handler(Arc::new(move |messages| {
        let inputs = inputs_for_handler.clone();
        Box::pin(async move {
            let last_user = messages
                .iter()
                .rev()
                .find(|m| m.role == hermes_core::MessageRole::User)
                .and_then(|m| m.content.clone())
                .unwrap_or_default();
            inputs.lock().unwrap().push(last_user);
            Ok("AGENT_OK".to_string())
        })
    }))
    .await;

    // Tap EVERY SINGLE advertised command in the menu and verify none returns "未知命令".
    for (idx, entry) in menu.iter().enumerate() {
        replies.lock().unwrap().clear();
        agent_inputs.lock().unwrap().clear();

        let incoming = crate::gateway::IncomingMessage {
            platform: "telegram".into(),
            chat_id: format!("chat-{idx}"),
            user_id: "42".into(),
            text: format!("/{}", entry.command),
            message_id: Some(format!("{}", idx + 1)),
            thread_id: None,
            is_dm: true,
        };
        gw.route_message(&incoming)
            .await
            .unwrap_or_else(|e| panic!("menu command /{} failed: {e}", entry.command));

        let sent = replies.lock().unwrap().clone();
        assert!(
            !sent.iter().any(|text| text.contains("未知命令")),
            "advertised Telegram menu entry /{} returned unknown command: {sent:?}",
            entry.command
        );

        let forwarded = agent_inputs.lock().unwrap().clone();
        match entry.command.as_str() {
            "morning_pack" => {
                assert_eq!(forwarded.len(), 1, "morning_pack must forward to agent");
                assert!(forwarded[0].contains("ALPHA_MARKER"));
                assert!(forwarded[0].contains("BETA_MARKER"));
                assert!(forwarded[0].contains("BUNDLE_INST_MARKER"));
            }
            "overlap_cmd" => {
                assert_eq!(forwarded.len(), 1, "overlap_cmd must forward to agent");
                assert!(
                    forwarded[0].contains("ALPHA_MARKER"),
                    "bundle must take precedence over individual skill for /overlap_cmd, got: {}",
                    forwarded[0]
                );
                assert!(!forwarded[0].contains("INDIVIDUAL_SKILL_MARKER"));
            }
            "missing_pack" => {
                assert!(forwarded.is_empty());
                assert!(
                    sent.iter()
                        .any(|text| text.contains("没有可用的已安装技能")
                            && text.contains("not-installed-member")),
                    "missing_pack must reply with localized missing-skills notice, got: {sent:?}"
                );
            }
            "host_os_tool" => {
                assert_eq!(forwarded.len(), 1);
                assert!(forwarded[0].contains("HOST_OS_MARKER"));
            }
            "super_long_automated_workflow_al" => {
                assert_eq!(forwarded.len(), 1);
                assert!(
                    forwarded[0].contains("LONG_ONE_MARKER"),
                    "32-char clamped slug must resolve to first long skill, got: {}",
                    forwarded[0]
                );
            }
            "super_long_automated_workflow_a0" => {
                assert_eq!(forwarded.len(), 1);
                assert!(
                    forwarded[0].contains("LONG_TWO_MARKER"),
                    "31-char+digit clamped slug must resolve to second long skill, got: {}",
                    forwarded[0]
                );
            }
            _ => {}
        }
    }
}

fn contains_cjk(text: &str) -> bool {
    text.chars()
        .any(|ch| matches!(ch, '\u{4e00}'..='\u{9fff}' | '\u{3400}'..='\u{4dbf}'))
}

#[test]
fn fix_d_known_skill_catalog_is_sorted_chinese_and_within_telegram_limit() {
    assert!(
        !KNOWN_SKILL_DESCRIPTIONS_ZH.is_empty(),
        "known skill catalog must not be empty"
    );
    for pair in KNOWN_SKILL_DESCRIPTIONS_ZH.windows(2) {
        assert!(
            pair[0].0 < pair[1].0,
            "KNOWN_SKILL_DESCRIPTIONS_ZH must be strictly sorted with unique keys: {:?} >= {:?}",
            pair[0].0,
            pair[1].0
        );
    }
    for (slug, desc) in KNOWN_SKILL_DESCRIPTIONS_ZH {
        assert_eq!(
            normalize_skill_menu_slug(slug),
            *slug,
            "table key must already be normalized: {slug}"
        );
        assert!(
            contains_cjk(desc),
            "known skill '{slug}' description must be localized in Chinese: {desc:?}"
        );
        assert!(
            desc.chars().count() <= TELEGRAM_SKILL_DESCRIPTION_MAX,
            "known skill '{slug}' description exceeds {TELEGRAM_SKILL_DESCRIPTION_MAX} chars ({}): {desc:?}",
            desc.chars().count()
        );
    }
}

#[tokio::test]
async fn fix_d_all_repo_and_known_skills_and_builtins_render_chinese_in_set_my_commands() {
    // 1. Verify EVERY built-in command in `all_commands()` is already Chinese.
    for info in all_commands() {
        assert!(
            contains_cjk(info.description),
            "built-in command {} has non-Chinese description: {:?}",
            info.name,
            info.description
        );
    }

    // 2. Discover ALL bundled (`skills/`) and optional (`optional-skills/`) skills in the repo.
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root");
    let skills_root = repo_root.join("skills");
    let optional_root = repo_root.join("optional-skills");
    assert!(skills_root.is_dir(), "expected repo skills dir at {skills_root:?}");
    assert!(
        optional_root.is_dir(),
        "expected repo optional-skills dir at {optional_root:?}"
    );

    let skill_cfg = hermes_tools::skill_commands::SkillCommandResolverConfig {
        roots: vec![skills_root.clone(), optional_root.clone()],
        enabled: Vec::new(),
        disabled: Vec::new(),
        platform: None,
    };
    let discovered = TelegramAdapter::collect_installed_skill_menu_entries_with_config(&skill_cfg);
    assert!(
        discovered.len() >= 140,
        "expected full repo runtime-eligible skill discovery (>= 140 skills), got {}",
        discovered.len()
    );

    // Also scan every SKILL.md directly under `skills/` and `optional-skills/` (including
    // OS-filtered or guard-filtered skills) so ZERO catalog skills can slip through unlocalized.
    fn collect_all_skill_md_slugs(root: &std::path::Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(root) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_all_skill_md_slugs(&path, out);
            } else if path.file_name().and_then(|n| n.to_str()) == Some("SKILL.md") {
                if let Some(dir_name) = path
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                {
                    out.push(dir_name.to_string());
                }
                if let Ok(content) = std::fs::read_to_string(&path) {
                    if let Some(rest) = content.strip_prefix("---") {
                        if let Some((fm, _)) = rest.split_once("---") {
                            for line in fm.lines() {
                                if let Some(val) = line.trim().strip_prefix("name:") {
                                    let cleaned = val.trim().trim_matches('"').trim_matches('\'');
                                    if !cleaned.is_empty() {
                                        out.push(cleaned.to_string());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let mut all_repo_slugs = Vec::new();
    collect_all_skill_md_slugs(&skills_root, &mut all_repo_slugs);
    collect_all_skill_md_slugs(&optional_root, &mut all_repo_slugs);
    all_repo_slugs.sort();
    all_repo_slugs.dedup();
    assert!(
        all_repo_slugs.len() >= 200,
        "expected >= 200 repo skill slugs/dirs, got {}",
        all_repo_slugs.len()
    );
    let missing_repo_translations: Vec<String> = all_repo_slugs
        .iter()
        .filter(|slug| lookup_known_skill_description_zh(slug).is_none())
        .cloned()
        .collect();
    assert!(
        missing_repo_translations.is_empty(),
        "repo skills missing Chinese localization in KNOWN_SKILL_DESCRIPTIONS_ZH: {missing_repo_translations:#?}"
    );

    // Every single skill discovered from the repo catalog MUST have a Chinese description.
    let mut english_only = Vec::new();
    for entry in &discovered {
        if !contains_cjk(&entry.description) {
            english_only.push((entry.name.clone(), entry.description.clone()));
        }
    }
    assert!(
        english_only.is_empty(),
        "found English-only descriptions for known repo skills: {english_only:#?}"
    );

    // 3. Also verify screenshot skills + installed-only bundled skills + unknown user skill fallback
    //    through `build_command_menu_with_dynamic_entries` and actual `setMyCommands` wire payload!
    let mut extra_dynamic = vec![
        DynamicMenuEntry {
            name: "architecture-diagram".into(),
            description: "Dark-themed SVG architecture/cloud/infra diagrams as HTML.".into(),
            is_skill: true,
            args_hint: None,
        },
        DynamicMenuEntry {
            name: "arxiv".into(),
            description: "Search arXiv papers by keyword, author, category, or ID.".into(),
            is_skill: true,
            args_hint: None,
        },
        DynamicMenuEntry {
            name: "ascii-video".into(),
            description: "ASCII video: convert video/audio to colored ASCII MP4/GIF.".into(),
            is_skill: true,
            args_hint: None,
        },
        DynamicMenuEntry {
            name: "box".into(),
            description: "Box manages cloud files, sharing, search, and metadata.".into(),
            is_skill: true,
            args_hint: None,
        },
        DynamicMenuEntry {
            name: "codex".into(),
            description: "Delegate coding to OpenAI Codex CLI (features, PRs).".into(),
            is_skill: true,
            args_hint: None,
        },
        DynamicMenuEntry {
            name: "github".into(),
            description: "GitHub via gh CLI: PRs, issues, reviews, repos, auth.".into(),
            is_skill: true,
            args_hint: None,
        },
        DynamicMenuEntry {
            name: "pdf".into(),
            description: "PDF files: create, read, merge, fill, OCR, edit text.".into(),
            is_skill: true,
            args_hint: None,
        },
        DynamicMenuEntry {
            name: "microsoft-office".into(),
            description: "Create, read, and edit Word, PowerPoint, and Excel files.".into(),
            is_skill: true,
            args_hint: None,
        },
        DynamicMenuEntry {
            name: "blocked-page-recovery".into(),
            description: "Use when a fetch fails: 403/429, paywall, WAF, bot wall.".into(),
            is_skill: true,
            args_hint: None,
        },
        DynamicMenuEntry {
            name: "grounded-citations".into(),
            description: "Ground answers and documents in cited, verifiable sources.".into(),
            is_skill: true,
            args_hint: None,
        },
        DynamicMenuEntry {
            name: "craft-anything".into(),
            description: "Investigate how shipped software works.".into(),
            is_skill: true,
            args_hint: None,
        },
        DynamicMenuEntry {
            name: "gradle-sandbox-tests".into(),
            description: "Use when Gradle/JUnit fails in this sandbox.".into(),
            is_skill: true,
            args_hint: None,
        },
        DynamicMenuEntry {
            name: "custom-my-private-tool".into(),
            description: "Custom user private workflow".into(),
            is_skill: true,
            args_hint: None,
        },
    ];
    extra_dynamic.extend(discovered.iter().take(40).cloned());

    let mut cfg = menu_test_config();
    cfg.command_menu_max_commands = 100;
    let adapter = TelegramAdapter::new(cfg).expect("adapter");
    let (menu, _) = adapter.build_command_menu_with_dynamic_entries(extra_dynamic, true);

    // Dump generated command list for inspection
    let dumped: Vec<String> = menu
        .iter()
        .map(|cmd| format!("/{} - {}", cmd.command, cmd.description))
        .collect();
    assert!(
        menu.len() >= 50,
        "expected full menu dump, got {} entries:\n{}",
        menu.len(),
        dumped.join("\n")
    );

    // Every entry except the explicitly unknown user skill must have Chinese description.
    for cmd in &menu {
        if cmd.command == "custom_my_private_tool" {
            assert_eq!(cmd.description, "Custom user private workflow");
        } else {
            assert!(
                contains_cjk(&cmd.description),
                "menu entry /{} has English-only description: {:?}\nFull menu:\n{}",
                cmd.command,
                cmd.description,
                dumped.join("\n")
            );
        }
    }

    // Spot-check every screenshot command explicitly
    for expected_cmd in ["architecture_diagram", "arxiv", "ascii_video", "box", "codex"] {
        let found = menu
            .iter()
            .find(|c| c.command == expected_cmd)
            .unwrap_or_else(|| panic!("expected /{expected_cmd} in generated menu"));
        assert!(
            contains_cjk(&found.description),
            "/{expected_cmd} must have Chinese description, got: {:?}",
            found.description
        );
        assert!(
            !found.description.ends_with("..."),
            "/{expected_cmd} Chinese description should fit cleanly without truncation: {:?}",
            found.description
        );
    }

    // 4. Verify wire `setMyCommands` payload against mock Telegram Bot API
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/botfake_menu_token_12345/setMyCommands"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "result": true
        })))
        .mount(&server)
        .await;

    let mut wire_cfg = menu_test_config();
    wire_cfg.command_menu_max_commands = 100;
    let mut wire_adapter = TelegramAdapter::new(wire_cfg).expect("wire adapter");
    wire_adapter.api_base = format!("{}/botfake_menu_token_12345", server.uri());
    let registered = wire_adapter
        .register_command_menu()
        .await
        .expect("register_command_menu");
    assert!(registered > 0);

    let reqs = server.received_requests().await.expect("requests");
    assert!(!reqs.is_empty());
    let first_body: serde_json::Value = reqs[0].body_json().expect("json");
    let wire_commands = first_body["commands"].as_array().expect("commands array");
    for item in wire_commands {
        let cmd = item["command"].as_str().unwrap_or("");
        let desc = item["description"].as_str().unwrap_or("");
        if lookup_known_skill_description_zh(cmd).is_some()
            || all_commands()
                .iter()
                .any(|c| TelegramAdapter::sanitize_bot_command_name(c.name).as_deref() == Some(cmd))
        {
            assert!(
                contains_cjk(desc),
                "wire setMyCommands entry /{cmd} has non-Chinese description: {desc:?}"
            );
        }
    }
}
