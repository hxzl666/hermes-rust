//! Gateway slash command handler.
//!
//! Processes user-issued slash commands from messaging platforms
//! (Telegram, Discord, Slack, etc.) and returns responses or actions.

/// Result of processing a gateway slash command.
#[derive(Debug, Clone)]
pub enum GatewayCommandResult {
    /// Send a text reply to the user.
    Reply(String),
    /// Reset the session and send a reply.
    ResetSession(String),
    /// Switch the model and send a reply.
    SwitchModel { request: ModelSwitchRequest },
    /// Render an interactive model picker (or plain-text guidance fallback).
    ShowModelPicker,
    /// Switch the personality and send a reply.
    SwitchPersonality { name: String, reply: String },
    /// Stop the currently running agent task.
    StopAgent(String),
    /// Queue a follow-up prompt for the currently active session.
    QueuePrompt { prompt: String },
    /// Inspect or mutate the session's FIFO follow-up queue (`/queue list|edit|rm|move|clear`).
    ManageQueue(QueueManageAction),
    /// Steer the currently active session without starting a new turn.
    SteerPrompt { prompt: String },
    /// Show or switch mid-turn busy input mode (`/busy [queue|steer|interrupt|status]`).
    BusyMode(BusyModeAction),
    /// Show context window usage details (`/context` / `/ctx`).
    ShowContext,
    /// Show caller slash-command access level (`/whoami`).
    WhoAmI,
    /// Forward a synthesized prompt into the normal agent loop.
    ForwardPrompt { prompt: String },
    /// Show usage statistics.
    ShowUsage(String),
    /// Compress the conversation context.
    CompressContext(String),
    /// Show insights about the conversation.
    ShowInsights(String),
    /// List, enable, or disable tools.
    ListTools { filter: Option<String> },
    /// Enable a specific tool.
    EnableTool { name: String },
    /// Disable a specific tool.
    DisableTool { name: String },
    /// List sessions.
    ListSessions,
    /// Search sessions by visible title or handle.
    SearchSessions { query: String },
    /// Switch to a specific session.
    SwitchSession { session_id: String },
    /// List, search, or switch persisted sessions via `/resume`.
    Resume(ResumeAction),
    /// Show or set usage budget.
    ShowBudget { new_budget: Option<f64> },
    /// Toggle verbose mode.
    ToggleVerbose(String),
    /// Toggle YOLO (auto-approve) mode.
    ToggleYolo(String),
    /// Mute or unmute this chat (`/mute [duration]`).
    Mute(String),
    /// Set the home/working directory.
    SetHome { path: String, reply: String },
    /// Show the current session title.
    ShowTitle,
    /// Set or clear the current session title.
    SetTitle { title: String, reply: String },
    /// Show status information.
    ShowStatus(String),
    /// Show help text.
    ShowHelp(String),
    /// Trigger background task.
    BackgroundTask { prompt: String },
    /// BTW (side conversation) task.
    BtwTask { prompt: String },
    /// Toggle reasoning display.
    ToggleReasoning(String),
    /// Switch gateway turns into or out of priority processing.
    SwitchFast {
        service_tier: Option<String>,
        reply: String,
    },
    /// Retry the last message.
    Retry,
    /// Undo the last exchange.
    Undo,
    /// Approve a user for DM access.
    ApproveUser { user_id: String },
    /// Deny and revoke a user from DM access.
    DenyUser { user_id: String },
    /// Resolve a blocked command approval for this gateway session.
    ResolveCommandApproval {
        choice: hermes_tools::approval::ApprovalChoice,
        resolve_all: bool,
        reason: Option<String>,
    },
    /// Draft, list, inspect, approve, or reject pending `/learn` skill proposals.
    Learn(LearnAction),
    /// Reload MCP server registry/state.
    ReloadMcp,
    /// Refresh installed skill slash command inventory.
    ReloadSkills,
    /// Switch active provider.
    SwitchProvider { provider: String, reply: String },
    /// Switch active profile.
    SwitchProfile { profile: String, reply: String },
    /// Show or switch current branch.
    SwitchBranch { branch: Option<String> },
    /// Rollback conversation messages.
    Rollback { steps: usize },
    /// Check for updates.
    CheckUpdate,
    /// Show runtime version.
    ShowVersion(String),
    /// Unknown command.
    Unknown(String),
    /// No-op (command handled internally).
    Noop,
}

/// Minimum hex prefix length required for text `/learn approve` and `/learn reject`.
pub const MIN_LEARN_REVISION_PREFIX_LEN: usize = 8;

/// Full SHA-256 hex digest length for `/learn` proposal revisions.
pub const FULL_LEARN_REVISION_LEN: usize = 64;

/// Validates and normalizes a `/learn` revision argument (8..=64 ASCII hex chars).
pub(crate) fn normalize_learn_revision(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() < MIN_LEARN_REVISION_PREFIX_LEN
        || trimmed.len() > FULL_LEARN_REVISION_LEN
        || !trimmed.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

/// Parsed `/learn` command action (Mercury-inspired pending-review lifecycle).
///
/// NOTICE: Pending-review `/learn` draft -> review -> exact-revision approve/reject flow
/// adapted from Mercury (itsflownium/mercury-hermes-rust-rewrite, MIT,
/// crates/gateway/src/skill_commands.rs & skill_reviews.rs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LearnAction {
    /// Draft a new or updated skill proposal into the pending-review store (not active).
    Draft {
        target_skill: Option<String>,
        description: String,
    },
    /// List pending `/learn` skill proposals awaiting operator review.
    List,
    /// Show the diff/content and review controls for a pending proposal.
    Show { proposal_id: String },
    /// Approve and promote a pending proposal (verifying full sha or unambiguous >=8-char hex prefix).
    Approve {
        proposal_id: String,
        expected_revision: String,
    },
    /// Reject and discard a pending proposal without touching active skills.
    Reject {
        proposal_id: String,
        expected_revision: String,
    },
}

/// Parsed `/queue` management subcommand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueManageAction {
    List,
    Edit { index: usize, prompt: String },
    Remove { index: usize },
    Move { from: usize, to: usize },
    Clear,
}

/// Parsed `/busy` command action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusyModeAction {
    Status,
    Set(crate::session_control::BusyInputMode),
}

/// Official Hermes mid-turn slash command busy policy
/// (mirrors `official/hermes_cli/commands.py::CommandDef.busy_policy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandBusyPolicy {
    /// Execute immediately while a turn is active without interrupting or claiming a turn permit.
    Dispatch,
    /// Interrupt the active turn and drop pending/held input first, then dispatch.
    InterruptThenDispatch,
    /// Reject mid-turn with a Chinese busy notice without interrupting or queueing.
    Reject,
}

/// Parsed `/resume` command action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeAction {
    List {
        allow_all: bool,
        include_unnamed: bool,
    },
    Search {
        allow_all: bool,
        include_unnamed: bool,
        query: String,
    },
    Switch {
        allow_all: bool,
        include_unnamed: bool,
        target: String,
    },
}

/// Requested persistence behavior for `/model`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelSwitchScope {
    /// Defer to config (`model_switch.persist_switch_by_default`, default true).
    Default,
    /// Persist the model switch as the gateway default.
    Global,
    /// Apply only to the current gateway session.
    Session,
}

/// Parsed `/model` command payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSwitchRequest {
    pub model: String,
    pub provider: Option<String>,
    pub scope: ModelSwitchScope,
    pub force_refresh: bool,
}

/// Metadata about a slash command.
pub struct CommandInfo {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub description: &'static str,
    pub usage: &'static str,
}

/// All registered gateway slash commands.
pub fn all_commands() -> Vec<CommandInfo> {
    vec![
        CommandInfo {
            name: "/start",
            aliases: &[],
            description: "响应平台启动事件（不进入智能体对话循环）",
            usage: "/start",
        },
        CommandInfo {
            name: "/new",
            aliases: &[],
            description: "开始新对话",
            usage: "/new",
        },
        CommandInfo {
            name: "/reset",
            aliases: &["/clear"],
            description: "重置当前会话",
            usage: "/reset",
        },
        CommandInfo {
            name: "/topic",
            aliases: &[],
            description: "查看或恢复 Telegram 话题会话",
            usage: "/topic [off|help|会话ID]",
        },
        CommandInfo {
            name: "/model",
            aliases: &[],
            description: "查看或切换大模型",
            usage: "/model [名称] [--session|--global] [--provider 提供方]",
        },
        CommandInfo {
            name: "/personality",
            aliases: &["/persona"],
            description: "查看或切换人格设定",
            usage: "/personality [名称]",
        },
        CommandInfo {
            name: "/retry",
            aliases: &[],
            description: "重试上一条消息",
            usage: "/retry",
        },
        CommandInfo {
            name: "/undo",
            aliases: &[],
            description: "撤销上一轮对话",
            usage: "/undo",
        },
        CommandInfo {
            name: "/compress",
            aliases: &["/compact"],
            description: "压缩对话上下文",
            usage: "/compress",
        },
        CommandInfo {
            name: "/usage",
            aliases: &["/cost", "/cache"],
            description: "查看 Token 用量、费用与提示词缓存命中率",
            usage: "/usage",
        },
        CommandInfo {
            name: "/stop",
            aliases: &["/cancel"],
            description: "停止运行中的智能体任务",
            usage: "/stop",
        },
        CommandInfo {
            name: "/background",
            aliases: &["/bg"],
            description: "在后台运行任务",
            usage: "/background <提示词>",
        },
        CommandInfo {
            name: "/queue",
            aliases: &["/q"],
            description: "为当前运行中的会话排队或管理后续指令",
            usage: "/queue [<提示词>|list|edit N <提示词>|rm N|move A B|clear]",
        },
        CommandInfo {
            name: "/steer",
            aliases: &["/s"],
            description: "向运行中的任务注入不中断的引导指令",
            usage: "/steer <提示词>",
        },
        CommandInfo {
            name: "/busy",
            aliases: &[],
            description: "查看或设置忙碌时的输入模式（queue|steer|interrupt）",
            usage: "/busy [queue|steer|interrupt|status]",
        },
        CommandInfo {
            name: "/btw",
            aliases: &[],
            description: "发起不修改上下文的临时旁白提问",
            usage: "/btw <提示词>",
        },
        CommandInfo {
            name: "/learn",
            aliases: &[],
            description: "起草待审阅技能提案（审阅批准后生效）",
            usage: "/learn [--skill 技能名] <经验描述> | list | show <提案ID> | approve/reject <提案ID> <修订>",
        },
        CommandInfo {
            name: "/reasoning",
            aliases: &["/think"],
            description: "切换推理过程显示",
            usage: "/reasoning",
        },
        CommandInfo {
            name: "/fast",
            aliases: &[],
            description: "切换快速优先处理模式",
            usage: "/fast [fast|off]",
        },
        CommandInfo {
            name: "/verbose",
            aliases: &[],
            description: "切换详细工具进度输出",
            usage: "/verbose",
        },
        CommandInfo {
            name: "/yolo",
            aliases: &[],
            description: "切换自动批准（YOLO）模式",
            usage: "/yolo",
        },
        CommandInfo {
            name: "/sethome",
            aliases: &[],
            description: "设置工作目录",
            usage: "/sethome <路径>",
        },
        CommandInfo {
            name: "/status",
            aliases: &[],
            description: "查看当前会话状态",
            usage: "/status",
        },
        CommandInfo {
            name: "/context",
            aliases: &["/ctx"],
            description: "查看当前上下文占用情况",
            usage: "/context",
        },
        CommandInfo {
            name: "/whoami",
            aliases: &[],
            description: "查看当前用户的斜杠命令访问权限",
            usage: "/whoami",
        },
        CommandInfo {
            name: "/version",
            aliases: &["/v"],
            description: "查看 Reformed Agent 版本与构建信息",
            usage: "/version",
        },
        CommandInfo {
            name: "/agents",
            aliases: &["/tasks"],
            description: "查看运行中或后台任务状态",
            usage: "/agents",
        },
        CommandInfo {
            name: "/mute",
            aliases: &[],
            description: "静音普通消息直到到期或再次发送 /mute",
            usage: "/mute [时长]",
        },
        CommandInfo {
            name: "/voice",
            aliases: &[],
            description: "查看语音模式状态",
            usage: "/voice",
        },
        CommandInfo {
            name: "/title",
            aliases: &[],
            description: "设置或查看会话标题",
            usage: "/title [标题]",
        },
        CommandInfo {
            name: "/resume",
            aliases: &[],
            description: "列出、搜索或恢复历史会话",
            usage: "/resume [all|full|search <关键词>|<序号|ID|标题>]",
        },
        CommandInfo {
            name: "/approve",
            aliases: &[],
            description: "批准待确认的命令执行",
            usage: "/approve [all] [session|always]",
        },
        CommandInfo {
            name: "/deny",
            aliases: &[],
            description: "拒绝待确认的命令执行",
            usage: "/deny [all] [原因]",
        },
        CommandInfo {
            name: "/reload",
            aliases: &[],
            description: "重载技能或 MCP 服务器",
            usage: "/reload [skills|mcp]",
        },
        CommandInfo {
            name: "/reload_mcp",
            aliases: &["/mcp_reload"],
            description: "重载 MCP 工具与服务器注册",
            usage: "/reload_mcp",
        },
        CommandInfo {
            name: "/reload-skills",
            aliases: &["/reload_skills"],
            description: "刷新已安装的技能斜杠命令清单",
            usage: "/reload-skills",
        },
        CommandInfo {
            name: "/provider",
            aliases: &[],
            description: "查看或切换模型提供方",
            usage: "/provider [名称]",
        },
        CommandInfo {
            name: "/profile",
            aliases: &[],
            description: "查看或切换配置档",
            usage: "/profile [名称]",
        },
        CommandInfo {
            name: "/branch",
            aliases: &["/fork"],
            description: "查看或切换分支上下文",
            usage: "/branch [名称]",
        },
        CommandInfo {
            name: "/rollback",
            aliases: &[],
            description: "回滚最近 N 条消息（默认 2 条）",
            usage: "/rollback [步数]",
        },
        CommandInfo {
            name: "/update",
            aliases: &[],
            description: "检查版本更新",
            usage: "/update",
        },
        CommandInfo {
            name: "/tools",
            aliases: &[],
            description: "列出、启用或禁用工具",
            usage: "/tools [list|enable|disable] [名称]",
        },
        CommandInfo {
            name: "/sessions",
            aliases: &[],
            description: "列出、搜索或切换会话",
            usage: "/sessions [ID|search <关键词>|find <关键词>]",
        },
        CommandInfo {
            name: "/budget",
            aliases: &[],
            description: "查看或设置用量预算",
            usage: "/budget [金额]",
        },
        CommandInfo {
            name: "/insights",
            aliases: &[],
            description: "查看对话洞察",
            usage: "/insights",
        },
        CommandInfo {
            name: "/help",
            aliases: &["/commands"],
            description: "显示帮助信息",
            usage: "/help",
        },
    ]
}

fn normalize_command_args(args: &str) -> String {
    let mut normalized = args.to_string();
    for flag in ["provider", "global", "session", "refresh"] {
        for dash in ['\u{2012}', '\u{2013}', '\u{2014}', '\u{2015}'] {
            normalized = normalized.replace(&format!("{dash}{flag}"), &format!("--{flag}"));
        }
    }
    normalized
        .replace("\u{2014}\u{2014}", "--")
        .replace('\u{2014}', "--")
        .replace('\u{2013}', "-")
}

fn parse_model_switch_args(args: &str) -> Result<ModelSwitchRequest, String> {
    let mut is_global = false;
    let mut is_session = false;
    let mut provider: Option<String> = None;
    let mut force_refresh = false;
    let mut model_parts = Vec::new();

    let tokens = args.split_whitespace().collect::<Vec<_>>();
    let mut i = 0;
    while i < tokens.len() {
        match tokens[i].to_ascii_lowercase().as_str() {
            "--global" => {
                is_global = true;
                i += 1;
            }
            "--session" => {
                is_session = true;
                i += 1;
            }
            "--refresh" => {
                force_refresh = true;
                i += 1;
            }
            "--provider" => {
                let Some(value) = tokens
                    .get(i + 1)
                    .map(|v| v.trim())
                    .filter(|v| !v.is_empty())
                else {
                    return Err(
                        "用法：/model <名称> [--provider 提供方] [--session|--global]".to_string(),
                    );
                };
                provider = Some((*value).to_string());
                i += 2;
            }
            other if other.starts_with("--provider=") => {
                let value = tokens[i]
                    .split_once('=')
                    .map(|(_, value)| value.trim())
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        "用法：/model <名称> [--provider 提供方] [--session|--global]".to_string()
                    })?;
                provider = Some(value.to_string());
                i += 1;
            }
            _ => {
                model_parts.push(tokens[i]);
                i += 1;
            }
        }
    }

    let raw_model = model_parts.join(" ");
    let model = raw_model.trim();
    if model.is_empty() {
        if force_refresh {
            return Err(
                "刷新网关模型目录需要指定模型名称，请使用 `/model <名称> --refresh`。".to_string(),
            );
        }
        return Err("用法：/model <名称> [--session|--global] [--provider 提供方]".to_string());
    }

    let model = if model.contains(':') || provider.is_none() {
        model.to_string()
    } else {
        format!("{}:{}", provider.as_deref().unwrap_or_default(), model)
    };

    let scope = if is_session {
        ModelSwitchScope::Session
    } else if is_global {
        ModelSwitchScope::Global
    } else {
        ModelSwitchScope::Default
    };

    Ok(ModelSwitchRequest {
        model,
        provider,
        scope,
        force_refresh,
    })
}

fn parse_fast_service_tier(args: &str) -> Result<Option<String>, String> {
    let value = args.trim();
    if value.is_empty() {
        return Ok(Some("priority".to_string()));
    }
    match value.to_ascii_lowercase().as_str() {
        "fast" | "priority" => Ok(Some("priority".to_string())),
        "off" | "normal" | "standard" | "default" | "none" => Ok(None),
        _ => Err("用法：/fast [fast|off]".to_string()),
    }
}

pub fn canonical_command_name(raw: &str) -> Option<String> {
    let token = raw
        .trim()
        .trim_start_matches('/')
        .split_whitespace()
        .next()?;
    let token = token.split('@').next().unwrap_or(token).trim();
    if token.is_empty() {
        return None;
    }
    Some(token.to_ascii_lowercase().replace('-', "_"))
}

pub fn is_registered_command_name(raw: &str) -> bool {
    let Some(name) = canonical_command_name(raw) else {
        return false;
    };
    all_commands().into_iter().any(|info| {
        canonical_command_name(info.name).as_deref() == Some(name.as_str())
            || info
                .aliases
                .iter()
                .any(|alias| canonical_command_name(alias).as_deref() == Some(name.as_str()))
    })
}

/// Optional config-gate key required for a command to appear in platform menus.
pub fn command_config_gate(command_name: &str) -> Option<&'static str> {
    match canonical_command_name(command_name).as_deref() {
        Some("verbose") => Some("display.tool_progress_command"),
        _ => None,
    }
}

/// Retired command names reserved against dynamic skill/bundle menu collisions.
pub fn retired_command_names() -> &'static [&'static str] {
    &[
        "set-home",
        "platform",
        "gateway",
        "snapshot",
        "snap",
        "export",
        "import",
        "sessions",
        "session",
        "switch",
        "reload-mcp",
        "reload-skills",
        "focus",
        "battery",
        "indicator",
    ]
}

pub fn command_busy_policy(raw: Option<&str>) -> Option<CommandBusyPolicy> {
    let name = canonical_command_name(raw?)?;
    let policy = match name.as_str() {
        // Dispatch mid-turn (official `busy_policy="dispatch"`, plus `/plan` prompt-forwarding).
        // NOTE: `/learn` is intentionally `Reject` mid-turn (matching `/skills`, `/review`, `/refine`
        // and Mercury's skill drafting fence) so pending skill drafts/promotions never race an active turn.
        "start" | "discard" | "pause" | "approve" | "deny" | "bg" | "background" | "btw"
        | "agents" | "tasks" | "queue" | "q" | "steer" | "s" | "goal" | "loop" | "status"
        | "context" | "ctx" | "profile" | "verbose" | "footer" | "mute" | "yolo" | "busy"
        | "autoprune" | "kanban" | "help" | "commands" | "palette" | "restart" | "login"
        | "update" | "version" | "v" | "plan" => CommandBusyPolicy::Dispatch,

        // Interrupt active turn first, drop held/pending input, then dispatch
        // (official `busy_policy="interrupt_then_dispatch"`)
        "new" | "reset" | "stop" | "cancel" => CommandBusyPolicy::InterruptThenDispatch,

        // Reject mid-turn without interrupting or queueing (official `busy_policy="reject"`)
        "model" | "moa" | "topic" | "clear" | "history" | "save" | "retry" | "undo" | "title"
        | "branch" | "fork" | "compress" | "compact" | "rollback" | "resume" | "sessions"
        | "session" | "switch" | "config" | "personality" | "persona" | "reasoning" | "think"
        | "fast" | "voice" | "tools" | "skills" | "learn" | "memory" | "cron" | "reload"
        | "reload_mcp" | "mcp_reload" | "reload_skills" | "usage" | "cost" | "cache"
        | "insights" | "sethome" | "set_home" | "whoami" | "provider" | "budget" | "init"
        | "review" | "refine" | "approvals" | "bundles" | "suggestions" | "suggest"
        | "blueprint" | "bp" | "curator" | "billing" | "debug" | "diff" | "platforms" | "mcp"
        | "toolsets" | "plugins" | "browser" | "backup" | "worktree" | "rewind" | "handoff"
        | "prompt" | "compose" | "redraw" | "statusbar" | "sb" | "timestamps" | "ts" | "skin"
        | "wake" | "pet" | "copy" | "paste" | "image" | "quit" | "exit" => {
            CommandBusyPolicy::Reject
        }

        _ => return None,
    };
    Some(policy)
}

/// True for commands that interrupt the active turn and clear pending/held input first (`/stop`, `/new`, `/reset`).
pub fn is_interrupt_then_dispatch(raw: Option<&str>) -> bool {
    command_busy_policy(raw) == Some(CommandBusyPolicy::InterruptThenDispatch)
}

/// True for `/status` and `/context` (`/ctx`), which bypass admin gates so users always see session state.
pub fn is_pre_gate_status_command(raw: Option<&str>) -> bool {
    raw.and_then(canonical_command_name)
        .is_some_and(|name| matches!(name.as_str(), "status" | "context" | "ctx"))
}

/// True for the always-allowed non-admin floor (`status`, `context`, `help`, `whoami`).
pub fn is_always_allowed_floor_command(raw: Option<&str>) -> bool {
    raw.and_then(canonical_command_name).is_some_and(|name| {
        matches!(
            name.as_str(),
            "status" | "context" | "ctx" | "help" | "commands" | "whoami"
        )
    })
}

/// Chinese busy reply for commands rejected mid-turn (`CommandBusyPolicy::Reject`).
pub fn format_busy_reject_reply(raw_command: &str) -> String {
    let token = raw_command
        .trim()
        .trim_start_matches('/')
        .split_whitespace()
        .next()
        .unwrap_or("command");
    let display = token.split('@').next().unwrap_or(token).trim();
    let display = if display.is_empty() {
        "command"
    } else {
        display
    };
    format!("正在处理中，/{display} 请等本轮结束后再发（可用 /stop 中断）")
}

pub fn should_bypass_active_session(raw: Option<&str>) -> bool {
    command_busy_policy(raw).is_some() || raw.is_some_and(is_registered_command_name)
}

fn telegram_topic_help_text() -> String {
    "/topic — Telegram 多会话话题控制\n\n\
用法：\n\
  /topic             查看 Telegram 话题会话状态\n\
  /topic help        显示此帮助信息\n\
  /topic off         关闭 Python 风格的话题绑定状态（Rust 网关中为空操作）\n\
  /topic <id>        将历史会话恢复到当前话题\n\n\
Rust 网关行为：\n\
  非通用（General）话题中的 Telegram 消息会通过 chat_id:thread_id 作为独立会话通道路由。\
在话题内发送 /new 仅重置该话题通道；通用话题（thread 1）和无话题消息保留在主聊天中。"
        .to_string()
}

fn telegram_topic_status_text() -> String {
    "Telegram 话题会话由 Rust 网关原生管理。\
非通用（General）话题会自动使用独立会话通道；在话题内使用 /new 可仅重置该话题，\
使用 /sessions 查看历史会话，或使用 /topic <会话ID> 将历史会话恢复到当前话题。"
        .to_string()
}

fn telegram_topic_off_text() -> String {
    "Rust 网关未启用 Python 风格的 Telegram 话题绑定模式。\
无需清理 SQLite 话题绑定；现有 Telegram 话题通道仍按 thread ID 自动隔离，主私聊保持为普通 Hermes 对话。"
        .to_string()
}

fn learn_usage_reply() -> String {
    "用法：\n\
  /learn <要学习的经验或行为>              起草新的待审阅技能提案\n\
  /learn --skill <技能名> <经验描述>        起草针对指定技能的更新提案\n\
  /learn list                               查看待审阅技能提案列表\n\
  /learn show <提案ID>                      查看提案差异并弹出审阅操作\n\
  /learn approve <提案ID> <修订前缀>        批准精确修订使其生效（至少8位或完整64位修订）\n\
  /learn reject <提案ID> <修订前缀>         拒绝并丢弃该技能提案（至少8位或完整64位修订）"
        .to_string()
}

fn learn_invalid_revision_reply() -> String {
    "⚠️ 修订版本无效：请提供完整 64 位修订哈希或至少 8 位十六进制修订前缀（可运行 `/learn show <提案ID>` 查看）。"
        .to_string()
}

fn parse_learn_command(args: &str) -> GatewayCommandResult {
    let trimmed = args.trim();
    if trimmed.is_empty() {
        return GatewayCommandResult::Reply(learn_usage_reply());
    }
    let mut split = trimmed.splitn(2, char::is_whitespace);
    let head = split.next().unwrap_or("");
    let rest = split.next().map(str::trim).unwrap_or("");
    match head.to_ascii_lowercase().as_str() {
        "list" | "ls" | "pending" if rest.is_empty() => {
            GatewayCommandResult::Learn(LearnAction::List)
        }
        "show" | "review" | "diff" => {
            if rest.is_empty() || rest.split_whitespace().count() > 1 {
                GatewayCommandResult::Reply("用法：/learn show <提案ID>".to_string())
            } else {
                GatewayCommandResult::Learn(LearnAction::Show {
                    proposal_id: rest.to_string(),
                })
            }
        }
        "approve" => {
            let mut parts = rest.split_whitespace();
            let (Some(proposal_id), Some(raw_revision), None) =
                (parts.next(), parts.next(), parts.next())
            else {
                return GatewayCommandResult::Reply(
                    "用法：/learn approve <提案ID> <修订前缀（至少8位或完整64位）>".to_string(),
                );
            };
            let Some(expected_revision) = normalize_learn_revision(raw_revision) else {
                return GatewayCommandResult::Reply(learn_invalid_revision_reply());
            };
            GatewayCommandResult::Learn(LearnAction::Approve {
                proposal_id: proposal_id.to_string(),
                expected_revision,
            })
        }
        "reject" => {
            let mut parts = rest.split_whitespace();
            let (Some(proposal_id), Some(raw_revision), None) =
                (parts.next(), parts.next(), parts.next())
            else {
                return GatewayCommandResult::Reply(
                    "用法：/learn reject <提案ID> <修订前缀（至少8位或完整64位）>".to_string(),
                );
            };
            let Some(expected_revision) = normalize_learn_revision(raw_revision) else {
                return GatewayCommandResult::Reply(learn_invalid_revision_reply());
            };
            GatewayCommandResult::Learn(LearnAction::Reject {
                proposal_id: proposal_id.to_string(),
                expected_revision,
            })
        }
        "--skill" => {
            let mut parts = rest.splitn(2, char::is_whitespace);
            let target = parts.next().map(str::trim).unwrap_or("");
            let desc = parts.next().map(str::trim).unwrap_or("");
            if target.is_empty() || desc.is_empty() {
                GatewayCommandResult::Reply("用法：/learn --skill <技能名> <经验描述>".to_string())
            } else {
                GatewayCommandResult::Learn(LearnAction::Draft {
                    target_skill: Some(target.to_string()),
                    description: desc.to_string(),
                })
            }
        }
        _ => GatewayCommandResult::Learn(LearnAction::Draft {
            target_skill: None,
            description: trimmed.to_string(),
        }),
    }
}

fn parse_queue_command(args: &str) -> GatewayCommandResult {
    let trimmed = args.trim();
    if trimmed.is_empty() {
        return GatewayCommandResult::Reply("用法：/queue <提示词>".to_string());
    }
    let mut split = trimmed.splitn(2, char::is_whitespace);
    let head = split.next().unwrap_or("");
    let rest = split.next().map(str::trim).unwrap_or("");
    match head.to_ascii_lowercase().as_str() {
        "list" | "ls" if rest.is_empty() => {
            GatewayCommandResult::ManageQueue(QueueManageAction::List)
        }
        "clear" if rest.is_empty() => GatewayCommandResult::ManageQueue(QueueManageAction::Clear),
        "rm" | "remove" | "del" | "delete" => match rest.parse::<usize>() {
            Ok(index) if index >= 1 => {
                GatewayCommandResult::ManageQueue(QueueManageAction::Remove { index })
            }
            _ => GatewayCommandResult::Reply("用法：/queue rm <序号>（序号从 1 开始）".to_string()),
        },
        "edit" => {
            let mut edit_split = rest.splitn(2, char::is_whitespace);
            let idx = edit_split
                .next()
                .and_then(|raw| raw.parse::<usize>().ok())
                .filter(|&n| n >= 1);
            let prompt = edit_split.next().map(str::trim).unwrap_or("");
            match (idx, prompt.is_empty()) {
                (Some(index), false) => {
                    GatewayCommandResult::ManageQueue(QueueManageAction::Edit {
                        index,
                        prompt: prompt.to_string(),
                    })
                }
                _ => GatewayCommandResult::Reply(
                    "用法：/queue edit <序号> <新内容>（序号从 1 开始）".to_string(),
                ),
            }
        }
        "move" | "mv" => {
            let nums: Vec<usize> = rest
                .split_whitespace()
                .filter_map(|tok| tok.parse::<usize>().ok())
                .filter(|&n| n >= 1)
                .collect();
            if nums.len() == 2 {
                GatewayCommandResult::ManageQueue(QueueManageAction::Move {
                    from: nums[0],
                    to: nums[1],
                })
            } else {
                GatewayCommandResult::Reply(
                    "用法：/queue move <原序号> <目标序号>（序号从 1 开始）".to_string(),
                )
            }
        }
        "add" => {
            if rest.is_empty() {
                GatewayCommandResult::Reply("用法：/queue <提示词>".to_string())
            } else {
                GatewayCommandResult::QueuePrompt {
                    prompt: rest.to_string(),
                }
            }
        }
        _ => GatewayCommandResult::QueuePrompt {
            prompt: trimmed.to_string(),
        },
    }
}

fn parse_busy_mode_command(args: &str) -> GatewayCommandResult {
    use crate::session_control::BusyInputMode;
    match args.trim().to_ascii_lowercase().as_str() {
        "" | "status" => GatewayCommandResult::BusyMode(BusyModeAction::Status),
        "queue" | "queued" => {
            GatewayCommandResult::BusyMode(BusyModeAction::Set(BusyInputMode::Queue))
        }
        "steer" | "steering" => {
            GatewayCommandResult::BusyMode(BusyModeAction::Set(BusyInputMode::Steer))
        }
        "interrupt" | "cancel" => {
            GatewayCommandResult::BusyMode(BusyModeAction::Set(BusyInputMode::Interrupt))
        }
        _ => GatewayCommandResult::Reply("用法：/busy [queue|steer|interrupt|status]".to_string()),
    }
}

fn parse_resume_command(args: &str) -> GatewayCommandResult {
    let raw_parts: Vec<&str> = args.split_whitespace().collect();
    let mut allow_all = false;
    let mut include_unnamed = false;
    let mut filtered = Vec::with_capacity(raw_parts.len());
    for part in raw_parts {
        let lower = part.to_ascii_lowercase();
        if matches!(lower.as_str(), "--all" | "--cross-room") {
            allow_all = true;
        } else if lower == "--full" {
            include_unnamed = true;
        } else {
            filtered.push(part);
        }
    }

    let mut target_parts: Vec<&str> = Vec::new();
    for (i, part) in filtered.iter().enumerate() {
        let lower = part.to_ascii_lowercase();
        if target_parts.is_empty() {
            if matches!(lower.as_str(), "list" | "ls" | "browse") {
                continue;
            }
            if lower == "all" {
                allow_all = true;
                continue;
            }
            if lower == "full" {
                include_unnamed = true;
                continue;
            }
            if matches!(lower.as_str(), "search" | "find") {
                let query = filtered[i + 1..].join(" ").trim().to_string();
                if query.is_empty() {
                    return GatewayCommandResult::Reply(
                        "用法：/resume search <关键词>".to_string(),
                    );
                }
                return GatewayCommandResult::Resume(ResumeAction::Search {
                    allow_all,
                    include_unnamed,
                    query,
                });
            }
        }
        target_parts.push(part);
    }

    let raw_target = target_parts.join(" ");
    let mut target = raw_target.trim();
    if target.len() >= 2 {
        let bytes = target.as_bytes();
        let paired = matches!(
            (bytes[0], bytes[bytes.len() - 1]),
            (b'<', b'>') | (b'[', b']') | (b'"', b'"') | (b'\'', b'\'')
        );
        if paired {
            target = target[1..target.len() - 1].trim();
        }
    }

    if target.is_empty() {
        GatewayCommandResult::Resume(ResumeAction::List {
            allow_all,
            include_unnamed,
        })
    } else {
        GatewayCommandResult::Resume(ResumeAction::Switch {
            allow_all,
            include_unnamed,
            target: target.to_string(),
        })
    }
}

/// Parse and dispatch a gateway slash command.
pub fn handle_command(input: &str) -> GatewayCommandResult {
    let trimmed = input.trim();
    if !trimmed.starts_with('/') {
        return GatewayCommandResult::Unknown(format!("不是有效的命令：{}", trimmed));
    }

    let parts: Vec<&str> = trimmed.splitn(2, ' ').collect();
    let cmd = canonical_command_name(parts[0])
        .map(|name| format!("/{name}"))
        .unwrap_or_else(|| parts[0].to_lowercase());
    let args = normalize_command_args(parts.get(1).map(|s| s.trim()).unwrap_or(""));

    match cmd.as_str() {
        "/start" => GatewayCommandResult::Noop,
        "/new" => GatewayCommandResult::ResetSession("🆕 已开始新对话。".to_string()),
        "/reset" | "/clear" => GatewayCommandResult::ResetSession("🔄 会话已重置。".to_string()),
        "/topic" => match args.to_ascii_lowercase().as_str() {
            "" | "status" => GatewayCommandResult::Reply(telegram_topic_status_text()),
            "help" | "?" | "-h" | "--help" => {
                GatewayCommandResult::Reply(telegram_topic_help_text())
            }
            "off" | "disable" | "stop" => GatewayCommandResult::Reply(telegram_topic_off_text()),
            _ => GatewayCommandResult::SwitchSession {
                session_id: args.clone(),
            },
        },
        "/model" => {
            if args.is_empty() {
                GatewayCommandResult::ShowModelPicker
            } else {
                match parse_model_switch_args(&args) {
                    Ok(request) => GatewayCommandResult::SwitchModel { request },
                    Err(msg) => GatewayCommandResult::Reply(msg),
                }
            }
        }
        "/personality" | "/persona" => {
            if args.is_empty() {
                GatewayCommandResult::Reply("请使用 /personality <名称> 切换人格。".to_string())
            } else {
                GatewayCommandResult::SwitchPersonality {
                    name: args.clone(),
                    reply: format!("🎭 人格已切换为：{}", args),
                }
            }
        }
        "/retry" => GatewayCommandResult::Retry,
        "/undo" => GatewayCommandResult::Undo,
        "/approve" | "/deny" => {
            use crate::gateway::approval_commands::{
                parse_approval_command_text, ParsedApprovalCommand,
            };
            match parse_approval_command_text(trimmed, false) {
                Some(ParsedApprovalCommand::Resolve {
                    choice,
                    resolve_all,
                    reason,
                }) => GatewayCommandResult::ResolveCommandApproval {
                    choice,
                    resolve_all,
                    reason,
                },
                Some(ParsedApprovalCommand::FallbackDmUserAdmin(user_id)) => {
                    if cmd == "/approve" {
                        GatewayCommandResult::ApproveUser { user_id }
                    } else {
                        GatewayCommandResult::DenyUser { user_id }
                    }
                }
                None => GatewayCommandResult::Unknown(format!(
                    "未知命令：{}。输入 /help 查看可用命令。",
                    cmd
                )),
            }
        }
        "/compress" | "/compact" => {
            GatewayCommandResult::CompressContext("📦 上下文已压缩。".to_string())
        }
        "/usage" | "/cost" | "/cache" => {
            GatewayCommandResult::ShowUsage("即将显示用量统计。".to_string())
        }
        "/stop" | "/cancel" => GatewayCommandResult::StopAgent("⏹ 已停止智能体任务。".to_string()),
        "/background" | "/bg" => {
            if args.is_empty() {
                GatewayCommandResult::Reply("用法：/background <提示词>".to_string())
            } else {
                GatewayCommandResult::BackgroundTask {
                    prompt: args.clone(),
                }
            }
        }
        "/queue" | "/q" => parse_queue_command(&args),
        "/steer" | "/s" => {
            if args.is_empty() {
                GatewayCommandResult::Reply("用法：/steer <提示词>".to_string())
            } else {
                GatewayCommandResult::SteerPrompt {
                    prompt: args.clone(),
                }
            }
        }
        "/busy" => parse_busy_mode_command(&args),
        "/btw" => {
            if args.is_empty() {
                GatewayCommandResult::Reply("用法：/btw <提示词>".to_string())
            } else {
                GatewayCommandResult::BtwTask {
                    prompt: args.clone(),
                }
            }
        }
        "/learn" => parse_learn_command(&args),
        "/reasoning" | "/think" => {
            GatewayCommandResult::ToggleReasoning("🧠 已切换推理过程显示。".to_string())
        }
        "/fast" => match parse_fast_service_tier(&args) {
            Ok(Some(service_tier)) => GatewayCommandResult::SwitchFast {
                service_tier: Some(service_tier),
                reply: "⚡ 已为当前会话开启优先处理模式。".to_string(),
            },
            Ok(None) => GatewayCommandResult::SwitchFast {
                service_tier: None,
                reply: "⚡ 已为当前会话关闭优先处理模式。".to_string(),
            },
            Err(msg) => GatewayCommandResult::Reply(msg),
        },
        "/verbose" => GatewayCommandResult::ToggleVerbose("📝 已切换详细输出模式。".to_string()),
        "/yolo" => GatewayCommandResult::ToggleYolo("🤠 已切换 YOLO 自动批准模式。".to_string()),
        "/sethome" => {
            if args.is_empty() {
                GatewayCommandResult::Reply("用法：/sethome <路径>".to_string())
            } else {
                GatewayCommandResult::SetHome {
                    path: args.clone(),
                    reply: format!("🏠 工作目录已设置为：{}", args),
                }
            }
        }
        "/status" => GatewayCommandResult::ShowStatus("即将显示状态信息。".to_string()),
        "/context" | "/ctx" => GatewayCommandResult::ShowContext,
        "/whoami" => GatewayCommandResult::WhoAmI,
        "/version" | "/v" => {
            GatewayCommandResult::ShowVersion(hermes_core::version::version_label())
        }
        "/agents" | "/tasks" => GatewayCommandResult::Reply(
            "🧵 在此 Rust 网关中，请使用 /background list 查看运行中的后台任务。".to_string(),
        ),
        "/mute" => GatewayCommandResult::Mute(args),
        "/voice" => GatewayCommandResult::Reply(
            "🎙 语音模式状态取决于具体平台；已配置的语音通道仍可正常使用。".to_string(),
        ),
        "/title" => {
            if args.is_empty() {
                GatewayCommandResult::ShowTitle
            } else {
                GatewayCommandResult::SetTitle {
                    title: args.clone(),
                    reply: format!("🏷 会话标题已设置为：{}", args),
                }
            }
        }
        "/resume" => parse_resume_command(&args),
        "/reload" => match args.to_ascii_lowercase().as_str() {
            "" | "skills" => GatewayCommandResult::ReloadSkills,
            "mcp" => GatewayCommandResult::ReloadMcp,
            _ => GatewayCommandResult::Reply("用法：/reload [skills|mcp]".to_string()),
        },
        "/reload_mcp" | "/mcp_reload" => GatewayCommandResult::ReloadMcp,
        "/reload_skills" => GatewayCommandResult::ReloadSkills,
        "/provider" => {
            if args.is_empty() {
                GatewayCommandResult::Reply(
                    "当前提供方可在 /status 中查看。请使用 /provider <名称> 切换。".to_string(),
                )
            } else {
                GatewayCommandResult::SwitchProvider {
                    provider: args.clone(),
                    reply: format!("🔌 提供方已切换为：{}", args),
                }
            }
        }
        "/profile" => {
            if args.is_empty() {
                GatewayCommandResult::Reply(
                    "当前配置档可在 /status 中查看。请使用 /profile <名称> 切换。".to_string(),
                )
            } else {
                GatewayCommandResult::SwitchProfile {
                    profile: args.clone(),
                    reply: format!("👤 配置档已切换为：{}", args),
                }
            }
        }
        "/branch" | "/fork" => {
            if args.is_empty() {
                GatewayCommandResult::SwitchBranch { branch: None }
            } else {
                GatewayCommandResult::SwitchBranch {
                    branch: Some(args.clone()),
                }
            }
        }
        "/rollback" => {
            if args.is_empty() {
                GatewayCommandResult::Rollback { steps: 2 }
            } else {
                match args.parse::<usize>() {
                    Ok(steps) => GatewayCommandResult::Rollback { steps },
                    Err(_) => GatewayCommandResult::Reply("用法：/rollback [步数]".to_string()),
                }
            }
        }
        "/update" => GatewayCommandResult::CheckUpdate,
        "/tools" => {
            let tokens: Vec<&str> = args.split_whitespace().collect();
            match tokens.as_slice() {
                [] => GatewayCommandResult::ListTools { filter: None },
                ["list", rest @ ..] => GatewayCommandResult::ListTools {
                    filter: if rest.is_empty() {
                        None
                    } else {
                        Some(rest.join(" "))
                    },
                },
                ["enable", rest @ ..] if !rest.is_empty() => GatewayCommandResult::EnableTool {
                    name: rest.join(" "),
                },
                ["disable", rest @ ..] if !rest.is_empty() => GatewayCommandResult::DisableTool {
                    name: rest.join(" "),
                },
                ["enable"] | ["disable"] => GatewayCommandResult::Reply(
                    "用法：/tools [list] [筛选词] | /tools enable <名称> | /tools disable <名称>"
                        .to_string(),
                ),
                [only] => GatewayCommandResult::ListTools {
                    filter: Some((*only).to_string()),
                },
                _ => GatewayCommandResult::Reply(
                    "用法：/tools [list] [筛选词] | /tools enable <名称> | /tools disable <名称>"
                        .to_string(),
                ),
            }
        }
        "/sessions" => {
            if args.is_empty() {
                GatewayCommandResult::ListSessions
            } else {
                let parts = args.split_whitespace().collect::<Vec<_>>();
                match parts.as_slice() {
                    ["search"] | ["find"] => {
                        GatewayCommandResult::Reply("用法：/sessions search <关键词>".to_string())
                    }
                    ["search", rest @ ..] | ["find", rest @ ..] => {
                        GatewayCommandResult::SearchSessions {
                            query: rest.join(" "),
                        }
                    }
                    _ => GatewayCommandResult::SwitchSession {
                        session_id: args.to_string(),
                    },
                }
            }
        }
        "/budget" => {
            if args.is_empty() {
                GatewayCommandResult::ShowBudget { new_budget: None }
            } else {
                match args.trim().parse::<f64>() {
                    Ok(v) if v.is_finite() && v >= 0.0 => GatewayCommandResult::ShowBudget {
                        new_budget: Some(v),
                    },
                    _ => GatewayCommandResult::Reply(
                        "用法：/budget [金额] — 金额必须是非负数字。".to_string(),
                    ),
                }
            }
        }
        "/insights" => GatewayCommandResult::ShowInsights("📌 对话洞察将在此处显示。".to_string()),
        "/help" | "/commands" => {
            let mut help = String::from("📖 **可用命令：**\n\n");
            for cmd_info in all_commands() {
                help.push_str(&format!(
                    "  `{}` — {}\n",
                    cmd_info.usage, cmd_info.description
                ));
            }
            GatewayCommandResult::ShowHelp(help)
        }
        _ => GatewayCommandResult::Unknown(format!("未知命令：{}。输入 /help 查看可用命令。", cmd)),
    }
}

/// Telegram BotCommand maximum command name length (bytes/ASCII chars).
pub(crate) const TELEGRAM_MENU_CMD_NAME_MAX: usize = 32;

/// Sanitize a command name into Telegram's `[a-z0-9_]` alphabet without clamping length.
///
/// Mirrors official `hermes_cli/commands_platforms.py::_sanitize_telegram_name`:
/// returns `None` if non-ASCII alphanumeric letters would be dropped (which would
/// create an unroutable menu entry).
pub(crate) fn sanitize_telegram_command_name_unclamped(raw: &str) -> Option<String> {
    let token = raw
        .trim()
        .trim_start_matches('/')
        .split_whitespace()
        .next()?
        .split('@')
        .next()
        .unwrap_or_default()
        .trim();
    if token.is_empty() {
        return None;
    }

    let lowered = token.to_lowercase().replace('-', "_");
    let mut out = String::new();
    let mut last_underscore = false;
    for ch in lowered.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            last_underscore = false;
        } else if ch == '_' {
            if !last_underscore {
                out.push('_');
                last_underscore = true;
            }
        } else if ch.is_alphanumeric() {
            // Non-ASCII letter-loss guard: omit names like `中文helper` that would lose
            // letters and become unroutable menu entries.
            return None;
        }
    }

    let out = out.trim_matches('_').to_string();
    (!out.is_empty()).then_some(out)
}

/// Sanitize and clamp a built-in/retired Telegram menu command name to 32 chars.
pub(crate) fn sanitize_telegram_command_name(raw: &str) -> Option<String> {
    let out = sanitize_telegram_command_name_unclamped(raw)?;
    let clamped = if out.len() > TELEGRAM_MENU_CMD_NAME_MAX {
        out[..TELEGRAM_MENU_CMD_NAME_MAX]
            .trim_matches('_')
            .to_string()
    } else {
        out
    };
    (!clamped.is_empty()).then_some(clamped)
}

/// Reserved Telegram command names claimed by retired and built-in commands (and their aliases).
pub(crate) fn reserved_telegram_menu_command_names() -> std::collections::HashSet<String> {
    let mut reserved = std::collections::HashSet::new();
    for retired in retired_command_names() {
        if let Some(name) = sanitize_telegram_command_name(retired) {
            reserved.insert(name);
        }
    }
    for info in all_commands() {
        for alias in info.aliases {
            if let Some(sanitized_alias) = sanitize_telegram_command_name(alias) {
                reserved.insert(sanitized_alias);
            }
        }
        if let Some(command) = sanitize_telegram_command_name(info.name) {
            let clamped = if command.len() > TELEGRAM_MENU_CMD_NAME_MAX {
                command[..TELEGRAM_MENU_CMD_NAME_MAX].to_string()
            } else {
                command
            };
            reserved.insert(clamped);
        }
    }
    reserved
}

/// Clamp a dynamic command name to Telegram's 32-char limit with `0..=9` collision fallback,
/// mutating `reserved` identically for both menu registration and gateway reverse-lookup.
pub(crate) fn clamp_telegram_menu_command_name(
    raw_name: &str,
    reserved: &mut std::collections::HashSet<String>,
) -> Option<String> {
    let final_name = if raw_name.len() > TELEGRAM_MENU_CMD_NAME_MAX {
        let prefix32 = &raw_name[..TELEGRAM_MENU_CMD_NAME_MAX];
        if !reserved.contains(prefix32) {
            prefix32.to_string()
        } else {
            let prefix31 = &raw_name[..TELEGRAM_MENU_CMD_NAME_MAX - 1];
            (0u8..10)
                .map(|digit| format!("{prefix31}{digit}"))
                .find(|candidate| !reserved.contains(candidate))?
        }
    } else {
        raw_name.to_string()
    };
    if reserved.contains(&final_name) {
        return None;
    }
    reserved.insert(final_name.clone());
    Some(final_name)
}

#[cfg(test)]
#[path = "commands_usage_tests.rs"]
mod usage_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::assert_matches;

    #[test]
    fn test_new_command() {
        let new_session = handle_command("/new");
        assert_matches!(new_session, GatewayCommandResult::ResetSession(_));
    }

    #[test]
    fn test_model_switch() {
        assert!(matches!(
            handle_command("/model nousresearch/hermes-4-70b"),
            GatewayCommandResult::SwitchModel { ref request }
                if request.model == "nousresearch/hermes-4-70b"
                    && request.scope == ModelSwitchScope::Default
                    && request.provider.is_none()
        ));
    }

    #[test]
    fn test_model_switch_parses_scope_provider_and_unicode_dashes() {
        let em_dash = '\u{2014}';
        let en_dash = '\u{2013}';

        let em_input = format!("/model glm-5.2 {}provider zai {}session", em_dash, em_dash);
        assert!(matches!(
            handle_command(&em_input),
            GatewayCommandResult::SwitchModel { ref request }
                if request.model == "zai:glm-5.2"
                    && request.provider.as_deref() == Some("zai")
                    && request.scope == ModelSwitchScope::Session
        ));

        let en_input = format!("/model zai/glm-5.2 {}global", en_dash);
        assert!(matches!(
            handle_command(&en_input),
            GatewayCommandResult::SwitchModel { ref request }
                if request.model == "zai/glm-5.2" && request.scope == ModelSwitchScope::Global
        ));

        assert!(matches!(
            handle_command("/model zai/glm-5.2 --global --session"),
            GatewayCommandResult::SwitchModel { ref request }
                if request.scope == ModelSwitchScope::Session
        ));
    }

    #[test]
    fn test_help_command() {
        assert_matches!(
            handle_command("/help"),
            GatewayCommandResult::ShowHelp(text) if text.contains("可用命令")
        );
        assert_matches!(
            handle_command("/commands"),
            GatewayCommandResult::ShowHelp(text)
                if text.contains("可用命令")
                    && text.contains("`/start`")
                    && text.contains("`/version`")
                    && text.contains("静音普通消息直到到期或再次发送 /mute")
        );
    }

    #[test]
    fn test_version_command_returns_shared_version_label() {
        assert_matches!(
            handle_command("/version"),
            GatewayCommandResult::ShowVersion(text) if text == hermes_core::version::version_label()
        );
        assert!(should_bypass_active_session(Some("/version")));
    }

    #[test]
    fn test_start_noop_and_fast_service_tier() {
        use GatewayCommandResult::SwitchFast;

        assert_matches!(handle_command("/start"), GatewayCommandResult::Noop);
        for (command, expected) in [("/fast", Some("priority")), ("/fast off", None)] {
            assert_matches!(
                handle_command(command),
                SwitchFast { service_tier, .. } if service_tier.as_deref() == expected,
                "{command}"
            );
        }
        assert_matches!(
            handle_command("/fast turbo"),
            GatewayCommandResult::Reply(text) if text.contains("用法")
        );
    }

    #[test]
    fn test_topic_command_help_off_and_restore() {
        assert_matches!(
            handle_command("/topic"),
            GatewayCommandResult::Reply(text)
                if text.contains("Telegram 话题会话") && text.contains("Rust 网关")
        );
        assert_matches!(
            handle_command("/topic help"),
            GatewayCommandResult::Reply(text)
                if text.contains("/topic off")
                    && text.contains("/topic <id>")
                    && text.contains("通用话题")
        );
        assert_matches!(
            handle_command("/topic off"),
            GatewayCommandResult::Reply(text)
                if text.contains("Rust 网关未启用")
                    && text.contains("SQLite 话题绑定")
        );
        assert_matches!(
            handle_command("/topic session-123"),
            GatewayCommandResult::SwitchSession { session_id } if session_id == "session-123"
        );
    }

    #[test]
    fn test_unknown_command() {
        assert_matches!(handle_command("/xyz123"), GatewayCommandResult::Unknown(_));
    }

    #[test]
    fn test_reload_skills_command() {
        for command in ["/reload-skills", "/reload_skills"] {
            let reload = handle_command(command);
            assert_matches!(reload, GatewayCommandResult::ReloadSkills, "{command}");
        }
    }

    #[test]
    fn test_background_without_args() {
        assert!(matches!(
            handle_command("/background"),
            GatewayCommandResult::Reply(ref msg) if msg.contains("用法")
        ));
    }

    #[test]
    fn test_background_with_args() {
        assert!(matches!(
            handle_command("/background check disk space"),
            GatewayCommandResult::BackgroundTask { ref prompt } if prompt == "check disk space"
        ));
    }

    #[test]
    fn learn_command_parses_draft_list_show_approve_and_reject_subcommands() {
        assert_eq!(
            match handle_command("/learn prefer targeted tests before full cargo test") {
                GatewayCommandResult::Learn(act) => Some(act),
                _ => None,
            },
            Some(LearnAction::Draft {
                target_skill: None,
                description: "prefer targeted tests before full cargo test".to_string(),
            })
        );
        assert_eq!(
            match handle_command("/learn --skill release-gate 发布前先跑 fmt") {
                GatewayCommandResult::Learn(act) => Some(act),
                _ => None,
            },
            Some(LearnAction::Draft {
                target_skill: Some("release-gate".to_string()),
                description: "发布前先跑 fmt".to_string(),
            })
        );
        assert_eq!(
            match handle_command("/learn list") {
                GatewayCommandResult::Learn(act) => Some(act),
                _ => None,
            },
            Some(LearnAction::List)
        );
        assert_eq!(
            match handle_command("/learn show learn-1") {
                GatewayCommandResult::Learn(act) => Some(act),
                _ => None,
            },
            Some(LearnAction::Show {
                proposal_id: "learn-1".to_string(),
            })
        );
        assert_eq!(
            match handle_command("/learn approve learn-1 ABCD1234") {
                GatewayCommandResult::Learn(act) => Some(act),
                _ => None,
            },
            Some(LearnAction::Approve {
                proposal_id: "learn-1".to_string(),
                expected_revision: "abcd1234".to_string(),
            })
        );
        let full_sha = "0123456789abcdef".repeat(4);
        assert_eq!(
            match handle_command(&format!("/learn reject learn-1 {full_sha}")) {
                GatewayCommandResult::Learn(act) => Some(act),
                _ => None,
            },
            Some(LearnAction::Reject {
                proposal_id: "learn-1".to_string(),
                expected_revision: full_sha,
            })
        );

        // Missing revision or short / non-hex / overlong revisions must be rejected.
        for bad in [
            "/learn approve learn-1",
            "/learn reject learn-1",
            "/learn approve learn-1 a",
            "/learn approve learn-1 abcd123",
            "/learn reject learn-1 1234567",
            "/learn approve learn-1 zzzzzzzz",
            &format!("/learn approve learn-1 {}", "a".repeat(65)),
        ] {
            assert!(
                matches!(handle_command(bad), GatewayCommandResult::Reply(_)),
                "expected rejection for {bad}"
            );
        }
    }

    #[test]
    fn learn_command_uses_reject_busy_policy_and_requires_args() {
        assert!(matches!(
            handle_command("/learn"),
            GatewayCommandResult::Reply(ref msg) if msg.contains("/learn <要学习的经验或行为>")
        ));
        assert!(is_registered_command_name("/learn"));
        assert!(should_bypass_active_session(Some("/learn")));
        assert_eq!(
            command_busy_policy(Some("/learn")),
            Some(CommandBusyPolicy::Reject)
        );
    }

    #[test]
    fn test_case_insensitive() {
        assert!(matches!(
            handle_command("/NEW"),
            GatewayCommandResult::ResetSession(_)
        ));
    }

    #[test]
    fn test_alias_commands() {
        assert!(matches!(
            handle_command("/clear"),
            GatewayCommandResult::ResetSession(_)
        ));
        assert!(matches!(
            handle_command("/cancel"),
            GatewayCommandResult::StopAgent(_)
        ));
        assert!(matches!(
            handle_command("/reload-mcp"),
            GatewayCommandResult::ReloadMcp
        ));
        assert!(matches!(
            handle_command("/stop@HermesBot"),
            GatewayCommandResult::StopAgent(_)
        ));
    }

    #[test]
    fn test_active_session_bypass_registry() {
        for cmd in [
            "stop",
            "new",
            "reset",
            "approve",
            "deny",
            "status",
            "agents",
            "tasks",
            "background",
            "steer",
            "learn",
            "start",
            "help",
            "commands",
            "update",
            "queue",
            "model",
            "reasoning",
            "voice",
            "insights",
            "title",
            "resume",
            "retry",
            "undo",
            "compress",
            "usage",
            "reload-mcp",
            "sethome",
            "topic",
        ] {
            assert!(should_bypass_active_session(Some(cmd)), "{cmd}");
        }
        assert!(!should_bypass_active_session(Some("foobar")));
        assert!(!should_bypass_active_session(Some("path/to/file.py")));
        assert!(!should_bypass_active_session(None));
    }

    #[test]
    fn test_admin_commands() {
        assert!(matches!(
            handle_command("/approve alice"),
            GatewayCommandResult::ApproveUser { ref user_id } if user_id == "alice"
        ));
        assert!(matches!(
            handle_command("/deny bob"),
            GatewayCommandResult::DenyUser { ref user_id } if user_id == "bob"
        ));
    }

    #[test]
    fn test_command_approval_resolution_commands() {
        use hermes_tools::approval::ApprovalChoice::{Always, Deny, Once, Session};

        for (command, expected_choice, expected_all, expected_reason) in [
            ("/approve", Once, false, None),
            ("/approve once", Once, false, None),
            ("/approve all", Once, true, None),
            ("/approve session", Session, false, None),
            ("/approve all session", Session, true, None),
            ("/approve session all", Session, true, None),
            ("/approve always", Always, false, None),
            ("/approve all always", Always, true, None),
            ("/approve always all", Always, true, None),
            ("/approve session always", Always, false, None),
            ("/approve@HermesBot ALL ALWAYS", Always, true, None),
            ("/deny", Deny, false, None),
            ("/deny all", Deny, true, None),
            (
                "/deny too risky to run",
                Deny,
                false,
                Some("too risky to run"),
            ),
            ("/deny all wrong dir", Deny, true, Some("wrong dir")),
        ] {
            let result = handle_command(command);
            assert!(
                matches!(
                    &result,
                    GatewayCommandResult::ResolveCommandApproval {
                        choice,
                        resolve_all,
                        reason,
                    } if choice == &expected_choice
                        && *resolve_all == expected_all
                        && reason.as_deref() == expected_reason
                ),
                "{command}: {result:?}"
            );
        }

        // Single clear user-id arguments with no pending context fall back to DM user admin.
        assert!(matches!(
            handle_command("/approve 12345"),
            GatewayCommandResult::ApproveUser { ref user_id } if user_id == "12345"
        ));
        assert!(matches!(
            handle_command("/deny @spammer"),
            GatewayCommandResult::DenyUser { ref user_id } if user_id == "@spammer"
        ));
    }

    #[test]
    fn prompt_commands_report_missing_input_and_keep_supplied_text() {
        for (command, usage) in [
            ("/queue", "用法：/queue <提示词>"),
            ("/steer", "用法：/steer <提示词>"),
            ("/btw", "用法：/btw <提示词>"),
        ] {
            assert!(
                matches!(handle_command(command), GatewayCommandResult::Reply(text) if text == usage)
            );
        }
        assert!(
            matches!(handle_command("/q review the notes"), GatewayCommandResult::QueuePrompt { prompt } if prompt == "review the notes")
        );
        assert!(
            matches!(handle_command("/steer review the notes"), GatewayCommandResult::SteerPrompt { prompt } if prompt == "review the notes")
        );
        assert!(
            matches!(handle_command("/btw review the notes"), GatewayCommandResult::BtwTask { prompt } if prompt == "review the notes")
        );
    }

    #[test]
    fn test_profile_provider_and_rollback_commands() {
        assert!(matches!(
            handle_command("/provider openai"),
            GatewayCommandResult::SwitchProvider { ref provider, .. } if provider == "openai"
        ));
        assert!(matches!(
            handle_command("/profile prod"),
            GatewayCommandResult::SwitchProfile { ref profile, .. } if profile == "prod"
        ));
        for (command, expected_steps) in [("/rollback", 2), ("/rollback 0", 0), ("/rollback 5", 5)]
        {
            assert!(
                matches!(handle_command(command), GatewayCommandResult::Rollback { steps }
                if steps == expected_steps),
                "{command}"
            );
        }
        for command in [
            "/rollback five",
            "/rollback -1",
            "/rollback 2x",
            "/rollback 99999999999999999999999",
        ] {
            assert!(
                matches!(handle_command(command), GatewayCommandResult::Reply(text)
                if text == "用法：/rollback [步数]"),
                "{command}"
            );
        }
    }

    #[test]
    fn test_title_commands() {
        assert_matches!(handle_command("/title"), GatewayCommandResult::ShowTitle);
        assert_matches!(
            handle_command("/title Release readiness"),
            GatewayCommandResult::SetTitle { title, reply }
                if title == "Release readiness" && reply.contains("Release readiness")
        );
    }

    #[test]
    fn test_tools_list_enable_disable() {
        for (command, expected) in [
            ("/tools", None),
            ("/tools list", None),
            ("/tools list grep", Some("grep")),
            ("/tools my_filter", Some("my_filter")),
        ] {
            assert!(
                matches!(
                    handle_command(command),
                    GatewayCommandResult::ListTools { ref filter } if filter.as_deref() == expected
                ),
                "{command}"
            );
        }
        assert!(matches!(
            handle_command("/tools enable fs_read"),
            GatewayCommandResult::EnableTool { ref name } if name == "fs_read"
        ));
        assert!(matches!(
            handle_command("/tools disable shell"),
            GatewayCommandResult::DisableTool { ref name } if name == "shell"
        ));
        assert!(matches!(
            handle_command("/tools enable"),
            GatewayCommandResult::Reply(ref msg) if msg.contains("用法")
        ));
    }

    #[test]
    fn test_sessions_and_budget_and_insights() {
        use GatewayCommandResult::ShowBudget;

        let sessions = handle_command("/sessions");
        assert_matches!(sessions, GatewayCommandResult::ListSessions);
        for (command, expected) in [
            ("/sessions search an94", "an94"),
            ("/sessions find AN-94 build", "AN-94 build"),
        ] {
            assert_matches!(
                handle_command(command),
                GatewayCommandResult::SearchSessions { query } if query == expected,
                "{command}"
            );
        }
        assert_matches!(
            handle_command("/sessions search"),
            GatewayCommandResult::Reply(text) if text.contains("/sessions search <关键词>")
        );
        for (command, expected) in [
            ("/sessions abc-123", "abc-123"),
            ("/sessions multi word id", "multi word id"),
        ] {
            assert_matches!(
                handle_command(command),
                GatewayCommandResult::SwitchSession { session_id } if session_id == expected,
                "{command}"
            );
        }
        let budget = handle_command("/budget");
        assert_matches!(budget, ShowBudget { new_budget: None });
        assert_matches!(
            handle_command("/budget 12.5"),
            ShowBudget { new_budget } if new_budget == Some(12.5)
        );
        for command in ["/budget -1", "/budget nan"] {
            assert_matches!(
                handle_command(command),
                GatewayCommandResult::Reply(text) if text.contains("用法"),
                "{command}"
            );
        }
        let insights = handle_command("/insights");
        assert_matches!(insights, GatewayCommandResult::ShowInsights(text) if !text.is_empty());
    }
}
