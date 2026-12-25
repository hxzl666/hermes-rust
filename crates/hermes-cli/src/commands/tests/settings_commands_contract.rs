use super::*;
use crate::test_env_lock::EnvGuard;

/// A test app in a fresh home, with `keys` cleared from the environment until it drops.
struct SettingsApp {
    app: App,
    _home: TempHomeGuard,
    _env: EnvGuard,
    _tmp: tempfile::TempDir,
    _lock: tokio::sync::MutexGuard<'static, ()>,
}

impl SettingsApp {
    async fn new(keys: &[&'static str]) -> Self {
        let lock = test_env_lock::lock_async().await;
        let env = EnvGuard::capture(keys);
        for key in keys {
            std::env::remove_var(key);
        }
        let tmp = tempdir().expect("tempdir");
        let home = TempHomeGuard::new(tmp.path());
        let app = build_test_app_with_stream(tmp.path()).await;
        Self {
            app,
            _home: home,
            _env: env,
            _tmp: tmp,
            _lock: lock,
        }
    }

    async fn said(&mut self, command: &str, args: &[&str]) -> String {
        let app = &mut self.app;
        app.ui_messages.clear();
        assert_eq!(
            handle_slash_command(app, command, args).await.unwrap(),
            CommandResult::Handled,
            "{command} {args:?}",
        );
        latest_ui_assistant_text(app)
    }
}

/// Replaces the profile's config.yaml with a directory, so saving fails; returns its path.
fn break_config() -> std::path::PathBuf {
    let config = hermes_config::paths::config_path();
    std::fs::remove_file(&config).unwrap();
    std::fs::create_dir(&config).unwrap();
    config
}

fn setting(pointer: &str) -> Option<serde_json::Value> {
    hermes_config::load_effective_config_yaml_value(&hermes_config::paths::config_path())
        .and_then(|root| root.pointer(pointer).cloned())
}

const APPROVALS_KEYS: &[&str] = &[
    "HERMES_IGNORE_USER_CONFIG",
    "HERMES_YOLO_MODE",
    "HERMES_INTERACTIVE",
    "HERMES_GATEWAY_SESSION",
    "HERMES_SESSION_KEY",
];
const APPROVALS_MANUAL: &str =
    "此配置档案保存的批准模式：manual。本会话：危险命令需要批准。";
const APPROVALS_OFF_INACTIVE: &str = "此配置档案保存的批准模式：off。本会话：保存的 off 未生效，危险命令仍需批准。它只适用于有人值守的本地 CLI 和 TUI 会话；cron、webhook、网关和无人值守运行仍受保护。";
const APPROVALS_OFF_ACTIVE: &str = "此配置档案保存的批准模式：off。本会话：危险命令无需批准即可运行；硬性拦截仍然生效。";

/// The saved `off` is reported active only in an attended local session.
#[tokio::test]
async fn approvals_reports_the_saved_mode_and_whether_it_applies_here() {
    let mut cli = SettingsApp::new(APPROVALS_KEYS).await;

    assert_eq!(cli.said("/approvals", &[]).await, APPROVALS_MANUAL);
    let off = cli.said("/approvals", &["OFF"]).await;
    assert_eq!(off, APPROVALS_OFF_INACTIVE, "unattended CLI");
    assert_eq!(hermes_tools::approval::persistent_approval_mode(), "off");
    std::env::set_var("HERMES_INTERACTIVE", "1");
    let attended = cli.said("/approvals", &[""]).await;
    assert_eq!(attended, APPROVALS_OFF_ACTIVE, "attended CLI");
    std::env::set_var("HERMES_GATEWAY_SESSION", "1");
    let gateway = cli.said("/approvals", &[]).await;
    assert_eq!(gateway, APPROVALS_OFF_INACTIVE, "gateway");
}

#[tokio::test]
async fn approvals_saves_and_refuses_what_this_build_cannot_enforce() {
    let mut cli = SettingsApp::new(APPROVALS_KEYS).await;

    assert_eq!(
        cli.said("/approvals", &["smart"]).await,
        format!("此构建不支持智能批准：这里没有模型来判定命令。{APPROVALS_MANUAL}")
    );
    let usage = "用法：/approvals [manual|off]";
    assert_eq!(cli.said("/approvals", &["ask"]).await, usage);
    assert_eq!(
        cli.said("/approvals", &["off"]).await,
        APPROVALS_OFF_INACTIVE
    );
    assert_eq!(cli.said("/approvals", &["manual"]).await, APPROVALS_MANUAL);
    assert_eq!(
        setting("/approvals/mode"),
        Some(serde_json::json!("manual"))
    );

    let config = break_config();
    let failed = cli.said("/approvals", &["off"]).await;
    assert!(
        failed.starts_with("保存批准模式失败："),
        "{failed}"
    );
    std::fs::remove_dir(&config).unwrap();
    std::env::set_var("HERMES_IGNORE_USER_CONFIG", "1");
    assert_eq!(
        cli.said("/approvals", &["off"]).await,
        "批准模式仍为 manual；所请求的值未生效。"
    );
}

#[test]
fn the_approvals_reply_names_the_saved_mode_and_this_session_apart() {
    use hermes_tools::approval::ApprovalState;
    let text = |saved, env_override, bypass_active| {
        settings_commands::approval_state_text(ApprovalState {
            saved,
            env_override,
            bypass_active,
        })
    };
    let env = " 本进程已设置 HERMES_YOLO_MODE，在有人值守会话中覆盖保存的模式。";
    assert_eq!(text("manual", false, false), APPROVALS_MANUAL);
    assert_eq!(text("off", false, false), APPROVALS_OFF_INACTIVE);
    assert_eq!(text("off", false, true), APPROVALS_OFF_ACTIVE);
    assert_eq!(
        text("smart", false, false),
        "此配置档案保存的批准模式：smart（此构建没有智能批准器，按 manual 执行）。本会话：危险命令需要批准。"
    );
    assert_eq!(
        text("manual", true, false),
        format!("{APPROVALS_MANUAL}{env}")
    );
    assert_eq!(
        text("manual", true, true),
        format!("此配置档案保存的批准模式：manual。本会话：危险命令无需批准即可运行；硬性拦截仍然生效。{env}")
    );
}

const AUTOPRUNE_USAGE: &str = "用法：/autoprune [on|off|status]";
const AUTOPRUNE_OFF: &str = "自动清理已关闭。`hermes sessions prune` 仍可随时使用。";

#[tokio::test]
async fn autoprune_shows_and_saves_the_start_up_prune() {
    let mut cli = SettingsApp::new(&["HERMES_IGNORE_USER_CONFIG"]).await;

    assert_eq!(
        cli.said("/autoprune", &[]).await,
        format!("自动清理为 off（默认），保留 90 天。{AUTOPRUNE_USAGE}")
    );
    std::fs::write(
        hermes_config::paths::config_path(),
        "sessions:\n  retention_days: 30\n",
    )
    .unwrap();
    assert_eq!(
        cli.said("/autoprune", &["On"]).await,
        "自动清理已开启：启动时删除超过 30 天未活动的已结束会话。"
    );
    assert_eq!(
        setting("/sessions/auto_prune"),
        Some(serde_json::json!(true))
    );
    assert_eq!(
        cli.said("/autoprune", &["status"]).await,
        format!("自动清理为 on（你的设置），保留 30 天。{AUTOPRUNE_USAGE}")
    );
    let enable = cli.said("/autoprune", &["enable"]).await;
    assert_eq!(enable, cli.said("/autoprune", &["yes"]).await);
    assert_eq!(
        cli.said("/autoprune", &["later"]).await,
        "此构建从不询问自动清理，没有可推迟的事项。自动清理为 on。"
    );
    for word in ["off", "disable", "no"] {
        assert_eq!(cli.said("/autoprune", &[word]).await, AUTOPRUNE_OFF);
    }
    assert_eq!(
        setting("/sessions/auto_prune"),
        Some(serde_json::json!(false))
    );
}

#[tokio::test]
async fn autoprune_refuses_what_it_cannot_save() {
    let mut cli = SettingsApp::new(&["HERMES_IGNORE_USER_CONFIG"]).await;

    assert_eq!(cli.said("/autoprune", &["off"]).await, AUTOPRUNE_OFF);
    assert_eq!(
        cli.said("/autoprune", &["snooze"]).await,
        "此构建从不询问自动清理，没有可推迟的事项。自动清理为 off。"
    );
    assert_eq!(
        cli.said("/autoprune", &["sometimes"]).await,
        AUTOPRUNE_USAGE
    );
    let config = break_config();
    let failed = cli.said("/autoprune", &["on"]).await;
    assert!(
        failed.starts_with("保存自动清理设置失败："),
        "{failed}"
    );
    std::fs::remove_dir(&config).unwrap();
    std::env::set_var("HERMES_IGNORE_USER_CONFIG", "1");
    assert_eq!(
        cli.said("/autoprune", &["on"]).await,
        "自动清理仍为 off；所请求的值未生效。"
    );
}

#[tokio::test]
async fn battery_toggles_the_status_bar_reading_and_saves_it() {
    let mut cli = SettingsApp::new(&["HERMES_IGNORE_USER_CONFIG"]).await;
    crate::battery::set_visible(false);
    let now = settings_commands::battery_now();
    assert!(
        now.starts_with("当前：")
            || now == "未找到电池，不显示任何内容。"
            || now == "此平台没有电量读取器，不显示任何内容。",
        "{now}"
    );
    let on = format!("状态栏电量：on。{now}");

    assert_eq!(
        cli.said("/battery", &["status"]).await,
        format!("状态栏电量：off。{now}")
    );
    assert_eq!(cli.said("/battery", &[]).await, on);
    assert!(crate::battery::visible());
    assert_eq!(setting("/display/battery"), Some(serde_json::json!(true)));
    assert_eq!(
        cli.said("/statusbar", &["Battery", "off"]).await,
        "状态栏电量：off。"
    );
    assert_eq!(setting("/display/battery"), Some(serde_json::json!(false)));
    assert_eq!(cli.said("/battery", &["on"]).await, on);
    assert_eq!(cli.said("/battery", &["status"]).await, on);
    assert_eq!(
        cli.said("/battery", &["dim"]).await,
        "用法：/battery [on|off|status]"
    );
    assert_eq!(
        cli.said("/statusbar", &[]).await,
        "Status bar is always enabled in the current TUI renderer."
    );

    let config = break_config();
    let unsaved = cli.said("/battery", &["off"]).await;
    assert!(
        unsaved.starts_with(
            "状态栏电量：off。 无法保存供下次启动使用："
        ),
        "{unsaved}"
    );
    assert!(!crate::battery::visible());
    std::fs::remove_dir(&config).unwrap();
}

#[test]
fn the_battery_reply_says_why_nothing_is_shown() {
    use crate::battery::Reading;
    let reading = Reading {
        percent: 7,
        plugged: false,
    };
    assert_eq!(
        settings_commands::battery_now_text(false, Some(reading)),
        "此平台没有电量读取器，不显示任何内容。"
    );
    assert_eq!(
        settings_commands::battery_now_text(true, Some(reading)),
        "当前：\u{1f50b} 7%。"
    );
    assert_eq!(
        settings_commands::battery_now_text(true, None),
        "未找到电池，不显示任何内容。"
    );
}

#[tokio::test]
async fn refine_starts_the_review_now_and_names_the_focus() {
    let mut cli = SettingsApp::new(&[]).await;

    assert_eq!(
        cli.said("/refine", &[]).await,
        "暂无可复盘内容：对话为空。"
    );
    cli.app
        .messages
        .push(hermes_core::Message::user("Use tabs here."));
    assert_eq!(
        cli.said("/refine", &[" "]).await,
        "正在后台复盘：复盘完成后，本次对话的经验将存入记忆和技能。"
    );
    assert_eq!(
        cli.said("/refine", &["naming", "rules"]).await,
        "正在后台复盘，重点：naming rules。复盘完成后，经验将存入记忆和技能。"
    );
}
