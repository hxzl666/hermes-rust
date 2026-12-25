//! `/approvals`, `/autoprune`, `/battery` and `/refine`: profile settings saved to config.yaml,
//! and the memory/skill review run on demand.

use std::path::Path;

use hermes_config::set_user_config_value;
use hermes_tools::approval::{approval_state_from_env, ApprovalState};

use super::{emit_command_output, AgentError, App, CommandResult};

const APPROVALS_USAGE: &str = "用法：/approvals [manual|off]";
const AUTOPRUNE_USAGE: &str = "用法：/autoprune [on|off|status]";
const BATTERY_USAGE: &str = "用法：/battery [on|off|status]";

fn reply(app: &mut App, text: String) -> Result<CommandResult, AgentError> {
    emit_command_output(app, text);
    Ok(CommandResult::Handled)
}

/// The lower-cased first argument, if any.
fn first_arg(args: &[&str]) -> Option<String> {
    args.first().map(|arg| arg.trim().to_ascii_lowercase())
}

/// A setting under `pointer` in the effective config.yaml (with any managed overlay).
fn config_setting(pointer: &str) -> Option<serde_json::Value> {
    hermes_config::load_effective_config_yaml_value(&hermes_config::paths::config_path())
        .and_then(|root| root.pointer(pointer).cloned())
}

/// `/approvals [manual|off]`: shows or saves the profile's `approvals.mode`.
pub(super) fn handle_approvals_command(
    app: &mut App,
    args: &[&str],
) -> Result<CommandResult, AgentError> {
    let text = approvals_reply(&hermes_config::hermes_home(), first_arg(args).as_deref());
    reply(app, text)
}

fn approvals_reply(home: &Path, requested: Option<&str>) -> String {
    let requested = match requested {
        None | Some("") => return approval_state_text(approval_state_from_env()),
        Some(mode @ ("manual" | "off")) => mode,
        Some("smart") => {
            return format!(
                "此构建不支持智能批准：这里没有模型来判定命令。{}",
                approval_state_text(approval_state_from_env())
            )
        }
        Some(_) => return APPROVALS_USAGE.to_string(),
    };
    if let Err(err) = set_user_config_value(home, "approvals.mode", requested) {
        return format!("保存批准模式失败：{err}");
    }
    let state = approval_state_from_env();
    if state.saved != requested {
        return format!(
            "批准模式仍为 {}；所请求的值未生效。",
            state.saved
        );
    }
    approval_state_text(state)
}

/// The saved mode, then what applies in this session, as the terminal guard resolves it.
pub(super) fn approval_state_text(state: ApprovalState) -> String {
    let saved = match state.saved {
        "off" => "off",
        "smart" => "smart（此构建没有智能批准器，按 manual 执行）",
        _ => "manual",
    };
    let session = if state.bypass_active {
        "危险命令无需批准即可运行；硬性拦截仍然生效"
    } else if state.saved == "off" {
        "保存的 off 未生效，危险命令仍需批准。它只适用于有人值守的本地 CLI 和 TUI 会话；cron、webhook、网关和无人值守运行仍受保护"
    } else {
        "危险命令需要批准"
    };
    let env = if state.env_override {
        " 本进程已设置 HERMES_YOLO_MODE，在有人值守会话中覆盖保存的模式。"
    } else {
        ""
    };
    format!("此配置档案保存的批准模式：{saved}。本会话：{session}。{env}")
}

/// `/autoprune [on|off|status]`: shows or saves `sessions.auto_prune`.
pub(super) fn handle_autoprune_command(
    app: &mut App,
    args: &[&str],
) -> Result<CommandResult, AgentError> {
    let text = autoprune_reply(&hermes_config::hermes_home(), first_arg(args).as_deref());
    reply(app, text)
}

fn autoprune_reply(home: &Path, requested: Option<&str>) -> String {
    let root =
        hermes_config::load_effective_config_yaml_value(&hermes_config::paths::config_path());
    let setting = root
        .as_ref()
        .and_then(|r| r.pointer("/sessions/auto_prune"))
        .and_then(|v| v.as_bool());
    let on = setting.unwrap_or(false);
    let days = root
        .as_ref()
        .and_then(|r| r.pointer("/sessions/retention_days"))
        .and_then(|v| v.as_u64())
        .unwrap_or(90);
    let state = if on { "on" } else { "off" };
    let target = match requested {
        None | Some("" | "status") => {
            let chosen = if setting.is_some() { "你的设置" } else { "默认" };
            return format!(
                "自动清理为 {state}（{chosen}），保留 {days} 天。{AUTOPRUNE_USAGE}"
            );
        }
        Some("on" | "enable" | "yes") => true,
        Some("off" | "disable" | "no") => false,
        Some("later" | "snooze") => {
            return format!(
                "此构建从不询问自动清理，没有可推迟的事项。自动清理为 {state}。"
            )
        }
        Some(_) => return AUTOPRUNE_USAGE.to_string(),
    };
    let value = if target { "true" } else { "false" };
    if let Err(err) = set_user_config_value(home, "sessions.auto_prune", value) {
        return format!("保存自动清理设置失败：{err}");
    }
    if config_setting("/sessions/auto_prune").and_then(|v| v.as_bool()) != Some(target) {
        return format!(
            "自动清理仍为 {state}；所请求的值未生效。"
        );
    }
    if target {
        format!("自动清理已开启：启动时删除超过 {days} 天未活动的已结束会话。")
    } else {
        "自动清理已关闭。`hermes sessions prune` 仍可随时使用。".to_string()
    }
}

/// `/battery [on|off|status]` (`/statusbar battery`): the battery level in the status bar,
/// saved as `display.battery`. Without an argument it toggles.
pub(super) fn handle_battery_command(
    app: &mut App,
    args: &[&str],
) -> Result<CommandResult, AgentError> {
    let text = battery_reply(&hermes_config::hermes_home(), first_arg(args).as_deref());
    reply(app, text)
}

fn battery_reply(home: &Path, requested: Option<&str>) -> String {
    let current = crate::battery::visible();
    let target = match requested {
        None | Some("") => !current,
        Some("on") => true,
        Some("off") => false,
        Some("status") => {
            let state = if current { "on" } else { "off" };
            return format!("状态栏电量：{state}。{}", battery_now());
        }
        Some(_) => return BATTERY_USAGE.to_string(),
    };
    crate::battery::set_visible(target);
    let saved = match set_user_config_value(home, "display.battery", &target.to_string()) {
        Ok(_) => String::new(),
        Err(err) => format!(" 无法保存供下次启动使用：{err}"),
    };
    if target {
        format!("状态栏电量：on。{}{saved}", battery_now())
    } else {
        format!("状态栏电量：off。{saved}")
    }
}

/// The live reading, or why there is none.
pub(super) fn battery_now() -> String {
    battery_now_text(crate::battery::SUPPORTED, crate::battery::read())
}

pub(super) fn battery_now_text(
    supported: bool,
    reading: Option<crate::battery::Reading>,
) -> String {
    match reading {
        _ if !supported => "此平台没有电量读取器，不显示任何内容。".to_string(),
        Some(reading) => format!("当前：{}。", crate::battery::format(reading)),
        None => "未找到电池，不显示任何内容。".to_string(),
    }
}

/// `/refine [focus]`: the memory/skill review, now, on this conversation.
pub(super) fn handle_refine_command(
    app: &mut App,
    args: &[&str],
) -> Result<CommandResult, AgentError> {
    if app.messages.is_empty() {
        return reply(
            app,
            "暂无可复盘内容：对话为空。".to_string(),
        );
    }
    let focus = args.join(" ");
    drop(app.agent.spawn_refine_review(&app.messages, &focus));
    let focus = focus.trim();
    let text = if focus.is_empty() {
        "正在后台复盘：复盘完成后，本次对话的经验将存入记忆和技能。".to_string()
    } else {
        format!("正在后台复盘，重点：{focus}。复盘完成后，经验将存入记忆和技能。")
    };
    reply(app, text)
}
