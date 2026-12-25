//! CLI argument parsing using clap (Requirement 9.7).
//!
//! Defines the command-line interface for the hermes binaries.

use clap::{Args, Parser, Subcommand};

// ---------------------------------------------------------------------------
// CliCommand
// ---------------------------------------------------------------------------

// A subcommand with arguments keeps them in its own `Args` struct. Clap's derive
// builds the arguments of every inline variant in one function, and in a debug
// build that function's stack frame grew to 1.8 MiB, most of the 2 MiB a test
// thread or Tokio worker gets.

/// Top-level subcommands for the hermes CLI.
#[derive(Debug, Clone, Subcommand)]
pub enum CliCommand {
    /// 启动交互会话（未给子命令时的默认行为）。
    #[command(name = "hermes")]
    Hermes,

    /// 显示或设置当前模型。
    ///
    /// 示例：
    ///   reformed model                    — 显示当前模型
    ///   reformed model openai:gpt-4o      — 经 openai 提供商切换到 gpt-4o
    Model(ModelArgs),

    /// 列出或管理可用工具。
    ///
    /// 示例：
    ///   reformed tools                    — 列出全部已注册工具
    ///   reformed tools enable web_search  — 启用指定工具
    ///   reformed tools disable bash       — 禁用指定工具
    Tools(ToolsArgs),

    /// 管理 Computer Use 的 cua-driver 后端。
    #[command(name = "computer-use")]
    ComputerUse(ComputerUseArgs),

    /// 配置管理。
    ///
    /// 示例：
    ///   reformed config                   — 显示完整配置
    ///   reformed config get model         — 读取指定配置键
    ///   reformed config set model gpt-4o  — 设置配置键
    Config(ConfigArgs),

    /// 启动或管理网关服务器。
    ///
    /// 示例：
    ///   reformed gateway start            — 启动网关
    ///   reformed gateway status           — 查看网关状态
    Gateway(GatewayArgs),

    /// 在支持时确保常驻 Hermes 服务面已安装/运行。
    Up(UpArgs),

    /// 运行交互式设置向导。
    Setup(SetupArgs),

    /// Nous Portal OAuth 设置与状态。
    ///
    /// 示例：
    ///   reformed portal          — 运行 Nous Portal 设备码登录
    ///   reformed portal setup    — 运行 Nous Portal 设备码登录
    ///   reformed portal info     — 显示 Nous Portal 认证状态
    Portal(PortalArgs),

    /// Nous Portal 账单概览与需显式确认的账单操作。
    Billing(BillingArgs),

    /// 检查依赖与配置健康状况。
    Doctor(DoctorArgs),

    /// 检查更新，或用 `--apply` 安装最新已验证版本。
    Update(UpdateArgs),

    /// 运行综合精英诊断与发布门禁。
    EliteCheck(EliteCheckArgs),

    /// 查看已实现的系统面：release、replay、MCP、ACP、handoff、providers、provenance。
    Systems(SystemsArgs),

    /// 查看或校验机器级托管策略（`status`、`effective`、`validate`）。
    Policy(PolicyArgs),

    /// 验证构件的签名来源侧车文件。
    VerifyProvenance(VerifyProvenanceArgs),

    /// 轮换本地来源签名密钥。
    RotateProvenanceKey(RotateProvenanceKeyArgs),

    /// 查看或重置智能路由学习状态。
    RouteLearning(RouteLearningArgs),

    /// 查看由已学路由遥测算出的智能路由器健康等级。
    RouteHealth(RouteHealthArgs),

    /// 根据已学路由健康状况计算并可选应用智能路由策略覆盖。
    RouteAutotune(RouteAutotuneArgs),

    /// 构建含 replay/provenance 诊断的事件支持包。
    IncidentPack(IncidentPackArgs),

    /// 运行 SLO 检查命令，失败时运行回滚命令（违规时退出码 1）。
    SloRollback(SloRollbackArgs),

    /// 为近期会话评分并写出会话评估报告。
    SessionEval(SessionEvalArgs),

    /// 显示运行状态（活动会话、模型、运行时长）。
    Status,

    /// 不启动交互会话地管理本地 Kanban 看板。
    Kanban(KanbanArgs),

    /// 启动兼容仪表盘的本地 HTTP UI/API 助手。
    Dashboard(DashboardArgs),

    /// 启动无界面的兼容仪表盘 HTTP API 助手。
    Serve(DashboardArgs),

    /// 作为桌面应用的私有子进程提供桌面网关。
    ///
    /// 应用以管道作为标准输入启动本命令，并把会话令牌写为第一行；令牌至少 32 个可见
    /// ASCII 字符（无空格或控制字符）。网关在 127.0.0.1 的空闲端口监听，在标准输出打印
    /// 端口，只服务一个连接，并在该
    /// 连接结束或管道关闭时停止。
    DesktopGateway(DesktopGatewayArgs),

    /// 调试诊断与支持报告助手。
    Debug(DebugArgs),

    /// 显示近期日志。
    ///
    /// 示例：
    ///   reformed logs              — 显示最近 20 条日志
    ///   reformed logs 50           — 显示最近 50 条日志
    ///   reformed logs --follow     — 实时跟踪日志
    Logs(LogsArgs),

    /// 配置档管理（列出、切换、创建）。
    ///
    /// 示例：
    ///   reformed profile              — 显示当前配置档
    ///   reformed profile list         — 列出全部配置档
    ///   reformed profile create work  — 创建名为 "work" 的新配置档
    ///   reformed profile switch work  — 切换到 "work" 配置档
    Profile(ProfileArgs),

    /// 认证管理。
    Auth(AuthArgs),

    /// 加密密钥保险库管理。
    Secrets(SecretsArgs),

    /// Cron 管理命令。
    Cron(CronArgs),

    /// Webhook 管理命令。
    Webhook(WebhookArgs),

    /// Cloudflare 工作流助手。
    Cloudflare(CloudflareArgs),

    /// Microsoft Teams 会议摘要流水线。
    TeamsPipeline(TeamsPipelineArgs),

    /// 启动交互式聊天会话。
    Chat(ChatArgs),

    /// 技能管理。
    Skills(SkillsArgs),

    /// 插件管理。
    Plugins(PluginsArgs),

    /// 记忆提供商管理。
    Memory(MemoryArgs),

    /// MCP 服务器管理。
    Mcp(McpArgs),

    /// 会话管理。
    Sessions(SessionsArgs),

    /// 从已保存会话状态恢复交互会话。
    Resume(ResumeArgs),

    /// 用量分析与洞察。
    Insights(InsightsArgs),

    /// 登录到提供商。
    Login(LoginArgs),

    /// 从提供商登出。
    Logout(LogoutArgs),

    /// WhatsApp 专用配置。
    Whatsapp(WhatsappArgs),

    /// 设备配对管理。
    Pairing(PairingArgs),

    /// OpenClaw 迁移工具。
    Claw(ClawArgs),

    /// ACP（Agent Communication Protocol）服务器。
    Acp(AcpArgs),

    /// 备份配置与会话。
    Backup(BackupArgs),

    /// 显示当前配置档主目录的本地存储用量明细。
    Storage(StorageArgs),

    /// 从备份导入配置。
    Import(ImportArgs),

    /// 把 Hermes JSONL 会话导出转换为新配置档中可恢复的快照。
    ImportHermesSessions(ImportHermesSessionsArgs),

    /// 独立的离线审计账本查看与验证。
    Audit(AuditArgs),

    /// 把一个 Hermes Agent 主目录迁入本目录：config、.env、sessions、memories、
    /// skills、SOUL.md、plugins、cron 任务与脚本。未加 --apply 时仅试运行。
    Migrate(MigrateArgs),

    /// 导入另一个编码 Agent 的设置（Claude Code、Codex 或 Cursor）：其
    /// 指令/规则作为记忆条目，以及其 MCP 服务器与技能。
    /// 未加 --apply 时仅出计划。
    ImportAgent(ImportAgentArgs),

    /// 对配置加载、技能守卫扫描、
    /// 密钥脱敏与二进制体积。
    Bench(BenchArgs),

    /// 显示版本信息。
    Version,

    /// 导出对话/会话转储。
    Dump(DumpArgs),

    /// 生成 shell 补全脚本。
    Completion(CompletionArgs),

    /// 删除所选配置档。HERMES_HOME 优先于 REFORMED_AGENT_HOME，其次 ~/.reformed-agent。
    Uninstall(UninstallArgs),

    /// Lumio API Gateway 登录与设置。
    ///
    /// 示例：
    ///   reformed lumio                    — 经 OAuth 登录 Lumio
    ///   reformed lumio --model gpt-4o     — 登录并设置模型
    ///   reformed lumio logout             — 删除已保存的 Lumio 令牌
    ///   reformed lumio status             — 显示当前 Lumio 登录状态
    Lumio(LumioArgs),

    /// 预留的外部命令面。
    ///
    /// Reformed Agent 运行时仅用 Rust，因此外部 Python 插件命令桥会被拒绝，
    /// 而不会被动态执行。
    #[command(external_subcommand)]
    PluginExternal(Vec<String>),
}

#[derive(Debug, Clone, Args)]
pub struct ModelArgs {
    /// 逐行打印 provider:model 补全候选。
    #[arg(long, hide = true, conflicts_with = "completion_providers")]
    pub completion_values: bool,
    /// 逐行打印 provider 补全候选。
    #[arg(long, hide = true)]
    pub completion_providers: bool,
    /// provider:model 标识（如 "openai:gpt-4o"、"anthropic:claude-3-opus"）。
    pub provider_model: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct ToolsArgs {
    /// 操作："list"、"enable <name>" 或 "disable <name>"。
    pub action: Option<String>,
    /// enable/disable 操作使用的工具名。
    pub name: Option<String>,
    /// 工具开关的可选平台范围。
    #[arg(long)]
    pub platform: Option<String>,
    /// 打印紧凑的分平台汇总（上游对齐别名）。
    #[arg(long)]
    pub summary: bool,
}

#[derive(Debug, Clone, Args)]
pub struct ComputerUseArgs {
    /// 操作：status、doctor、manifest、install-hint。
    pub action: Option<String>,
    /// 输出机器可读 JSON。
    #[arg(long)]
    pub json: bool,
    /// 只运行指定的 doctor 检查。可重复以指定多项。
    #[arg(long = "include")]
    pub include: Vec<String>,
    /// 跳过指定的 doctor 检查。可重复以指定多项。
    #[arg(long = "skip")]
    pub skip: Vec<String>,
}

#[derive(Debug, Clone, Args)]
pub struct ConfigArgs {
    /// 操作："get"、"set"，或省略以显示全部。
    pub action: Option<String>,
    /// 配置键（如 "model"、"max_turns"）。
    pub key: Option<String>,
    /// 配置值（与 "set" 操作合用）。
    pub value: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct GatewayArgs {
    /// 操作："run"、"start"、"stop"、"restart"、"status"、"install"、"uninstall"、"setup"、
    /// "migrate-legacy"、"migrate"（带 --multiplex）或 "ensure"（查找或启动 Hermes Desktop
    /// 本地模式所连接的网关，并把判定结果打印为一行 JSON）。
    pub action: Option<String>,
    /// 为过时上游文档保留的兼容标志；网关生命周期命令作用于全部已配置适配器。
    #[arg(long, hide = true)]
    pub platform: Option<String>,
    /// 在支持时以系统级服务范围为目标。
    #[arg(long)]
    pub system: bool,
    /// 对全部已知网关进程执行操作。
    #[arg(long)]
    pub all: bool,
    /// install 操作时强制重装/覆盖。
    #[arg(long)]
    pub force: bool,
    /// Linux 系统服务的运行用户。
    #[arg(long)]
    pub run_as_user: Option<String>,
    /// 运行时替换现有前台进程。
    #[arg(long)]
    pub replace: bool,
    /// 迁移/安装检查的试运行。
    #[arg(long)]
    pub dry_run: bool,
    /// `migrate`：规划由默认配置档的网关服务每个配置档（各 `--profile <name>`）。
    /// 只读：目前只有 --dry-run 计划。
    #[arg(long)]
    pub multiplex: bool,
    /// 跳过确认提示。
    #[arg(short = 'y', long)]
    pub yes: bool,
    /// 深度状态检查。
    #[arg(long)]
    pub deep: bool,
    /// `ensure`：把判定结果打印为一行 JSON（它总是如此；上游标志）。
    /// `migrate --multiplex`：把计划打印为 JSON。
    #[arg(long)]
    pub json: bool,
    /// `ensure`：等待网关响应的秒数。
    #[arg(long, default_value = "60", allow_hyphen_values = true)]
    pub timeout: String,
    /// `run`：供 `ensure` 分离启动时接受，其输出写入日志文件。
    #[arg(long)]
    pub quiet: bool,
}

#[derive(Debug, Clone, Args)]
pub struct UpArgs {
    /// 在支持时重装/覆盖用户服务定义。
    #[arg(long)]
    pub force: bool,
    /// 显示服务计划，不写服务文件也不启动任何东西。
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Args)]
pub struct SetupArgs {
    /// 一次性 Nous Portal OAuth 设置。
    #[arg(long)]
    pub portal: bool,
}

#[derive(Debug, Clone, Args)]
pub struct PortalArgs {
    /// 操作："setup"、"login"、"info" 或 "status"。
    pub action: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct BillingArgs {
    /// 账单操作与参数。用 `reformed billing help`。
    #[arg(
        value_name = "ARGS",
        trailing_var_arg = true,
        allow_hyphen_values = true
    )]
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Args)]
pub struct DoctorArgs {
    /// 运行更深的诊断（网关/运行时/记忆端点）。
    #[arg(long)]
    pub deep: bool,
    /// 执行安全的本地修复（状态目录、过期 pid、令牌权限）。
    #[arg(long)]
    pub self_heal: bool,
    /// 写出机器可读的 doctor 快照 JSON。
    #[arg(long)]
    pub snapshot: bool,
    /// 覆盖快照输出路径。
    #[arg(long)]
    pub snapshot_path: Option<String>,
    /// 构建含诊断构件的支持包 tar.gz。
    #[arg(long)]
    pub bundle: bool,
}

#[derive(Debug, Clone, Args)]
pub struct UpdateArgs {
    /// 上游对齐的兼容标志（`hermes update --check`）。
    #[arg(long)]
    pub check: bool,
    /// 下载本平台最新版本，用该版本的 cosign 签名 SHA256SUMS 验证，
    /// 并替换本二进制，旧版保留为
    /// `<binary>.previous`。需要 PATH 上有 `cosign`。
    #[arg(long, conflicts_with = "check")]
    pub apply: bool,
}

#[derive(Debug, Clone, Args)]
pub struct EliteCheckArgs {
    /// 只打印机器可读 JSON。
    #[arg(long)]
    pub json: bool,
    /// 任一精英门禁失败时返回非零。
    #[arg(long)]
    pub strict: bool,
}

#[derive(Debug, Clone, Args)]
pub struct SystemsArgs {
    /// 操作：status/release/replay/mcp/acp/providers/handoff/provenance/agent-card。
    pub action: Option<String>,
    /// 可选操作主题（如 mcp conformance、acp conformance、handoff template）。
    pub topic: Option<String>,
    /// 打印机器可读 JSON。
    #[arg(long)]
    pub json: bool,
    /// 把 JSON 报告/卡片写到此路径。
    #[arg(long)]
    pub output: Option<String>,
    /// `systems agent-card serve` 的主机。
    #[arg(long, default_value = "127.0.0.1")]
    pub host: String,
    /// `systems agent-card serve` 的端口。
    #[arg(long, default_value_t = 9127)]
    pub port: u16,
    /// 服务一个 agent-card HTTP 请求后退出。
    #[arg(long)]
    pub once: bool,
}

#[derive(Debug, Clone, Args)]
pub struct VerifyProvenanceArgs {
    /// 要验证的构件路径（如 doctor 快照或 replay 清单）。
    pub path: String,
    /// 可选签名侧车路径覆盖。
    #[arg(long)]
    pub signature: Option<String>,
    /// 任一验证违规都强制非零失败。
    #[arg(long)]
    pub strict: bool,
    /// 只打印紧凑的机器可读 JSON。
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct RotateProvenanceKeyArgs {
    /// 只打印紧凑的机器可读 JSON。
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct PolicyArgs {
    /// 操作：status（默认）、effective 或 validate。
    pub action: Option<String>,
    /// `policy validate --file <path>` 的策略 JSON 文件路径。
    #[arg(long)]
    pub file: Option<std::path::PathBuf>,
    /// `policy effective --mode <mode>` 请求的权限模式。
    #[arg(long)]
    pub mode: Option<String>,
    /// 打印机器可读 JSON。
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct RouteLearningArgs {
    /// 操作：show/list/reset/clear
    pub action: Option<String>,
    /// 打印机器可读 JSON。
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct RouteHealthArgs {
    /// 操作：show/list/reset/clear
    pub action: Option<String>,
    /// 打印机器可读 JSON。
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct RouteAutotuneArgs {
    /// 操作：show/plan/inspect/apply/reset/clear
    pub action: Option<String>,
    /// 把生成的覆盖持久化到 route-autotune.env。
    #[arg(long)]
    pub apply: bool,
    /// 健康证据不足时以非零状态失败。
    #[arg(long)]
    pub strict: bool,
    /// 打印机器可读 JSON。
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct IncidentPackArgs {
    /// 可选的现有 doctor 快照路径。
    #[arg(long)]
    pub snapshot: Option<String>,
    /// 可选输出路径覆盖（.tar.gz）。
    #[arg(long)]
    pub output: Option<String>,
    /// 打印机器可读 JSON 汇总。
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct SloRollbackArgs {
    /// 命令运行与报告存放的文件夹（默认：当前文件夹）。
    #[arg(long)]
    pub repo_root: Option<std::path::PathBuf>,
    /// SLO 检查命令；非零退出即违规（默认：HERMES_SLO_CHECK_CMD）。
    #[arg(long)]
    pub check_cmd: Option<String>,
    /// 违规时运行的命令（默认：HERMES_SLO_ROLLBACK_CMD）。
    #[arg(long)]
    pub rollback_cmd: Option<String>,
    /// 报告违规但不运行回滚命令。
    #[arg(long)]
    pub dry_run: bool,
    /// 报告文件（默认：<repo-root>/.sync-reports/slo-auto-rollback-<stamp>.json）。
    #[arg(long)]
    pub report_path: Option<std::path::PathBuf>,
    /// 把报告打印为 JSON。
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct SessionEvalArgs {
    /// 会话文件夹（默认：<hermes home>/sessions）。
    #[arg(long)]
    pub sessions_dir: Option<std::path::PathBuf>,
    /// 要读取的最近会话数（至少 1）。
    #[arg(long, default_value_t = 25)]
    pub max_sessions: usize,
    /// 报告文件（默认：<hermes home>/eval-reports/session-eval-harness-<stamp>.json）。
    #[arg(long)]
    pub out_json: Option<std::path::PathBuf>,
    /// 把报告打印为 JSON（其路径去 stderr）。
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct KanbanArgs {
    /// Kanban 操作与参数。用 `reformed kanban help`。
    #[arg(
        value_name = "ARGS",
        trailing_var_arg = true,
        allow_hyphen_values = true
    )]
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Args)]
pub struct DesktopGatewayArgs {
    /// 必填：令牌来自标准输入，网关只服务其启动器。
    #[arg(long, required = true)]
    pub private: bool,
}

#[derive(Debug, Clone, Args)]
pub struct DashboardArgs {
    /// 主机绑定地址（默认：127.0.0.1）。
    #[arg(long, default_value = "127.0.0.1")]
    pub host: String,
    /// 端口（默认：9119）。
    #[arg(long, default_value_t = 9119)]
    pub port: u16,
    /// 不自动打开浏览器。
    #[arg(long)]
    pub no_open: bool,
    /// 允许绑定到非 localhost。
    #[arg(long)]
    pub insecure: bool,
}

#[derive(Debug, Clone, Args)]
pub struct DebugArgs {
    /// 操作：share/delete。
    pub action: Option<String>,
    /// delete 操作的可选 URL 参数。
    pub url: Option<String>,
    /// debug share 的日志行数。
    #[arg(long, default_value_t = 200)]
    pub lines: u32,
    /// 已上传报告的过期天数。
    #[arg(long, default_value_t = 7)]
    pub expire: u32,
    /// 在本地打印报告而不上传。
    #[arg(long)]
    pub local: bool,
}

#[derive(Debug, Clone, Args)]
pub struct LogsArgs {
    /// 要显示的近期日志条数（默认：20）。
    #[arg(default_value = "20")]
    pub lines: u32,
    /// 实时跟踪日志文件。
    #[arg(short, long)]
    pub follow: bool,
}

#[derive(Debug, Clone, Args)]
pub struct ProfileArgs {
    /// 操作："list"、"use"、"create"、"delete"、"show"、"alias"、"rename"、"export"、"import" 或 "switch"（旧版）。
    pub action: Option<String>,
    /// 视操作而定的主配置档名或归档路径。
    pub name: Option<String>,
    /// 第二位置参数（如 `rename` 的新名）。
    pub secondary: Option<String>,
    /// `export` 的输出路径。
    #[arg(short, long)]
    pub output: Option<String>,
    /// `import` 的导入配置档名覆盖。
    #[arg(long)]
    pub import_name: Option<String>,
    /// `alias` 的可选包装别名。
    #[arg(long = "name")]
    pub alias_name: Option<String>,
    /// 为 `alias` 删除包装别名。
    #[arg(long)]
    pub remove: bool,
    /// 跳过确认提示。
    #[arg(short = 'y', long)]
    pub yes: bool,
    /// 创建时从活动/源配置档克隆配置要点。
    #[arg(long)]
    pub clone: bool,
    /// 创建时克隆完整配置档状态。
    #[arg(long = "clone-all")]
    pub clone_all: bool,
    /// 克隆时的源配置档。
    #[arg(long = "clone-from")]
    pub clone_from: Option<String>,
    /// 创建配置档时跳过别名创建。
    #[arg(long = "no-alias")]
    pub no_alias: bool,
    /// 不从克隆源配置档带入技能覆盖。
    #[arg(long = "no-skills")]
    pub no_skills: bool,
}

#[derive(Debug, Clone, Args)]
pub struct AuthArgs {
    /// 操作："login"、"logout"、"status"、"verify"、"add"、"list"、"remove" 或 "reset"。
    pub action: Option<String>,
    /// 提供商：openai/anthropic/... / `telegram` / `weixin|wechat|wx`（把平台令牌写入 config.yaml）/ `copilot`。
    /// 省略时用 `HERMES_AUTH_DEFAULT_PROVIDER`、配置中的模型提供商或 `nous`。
    pub provider: Option<String>,
    /// 操作目标（如 `remove` 的池化凭据索引/id/标签）。
    pub target: Option<String>,
    /// `auth add` 的凭据类型（oauth/api-key）。
    #[arg(long = "type")]
    pub auth_type: Option<String>,
    /// `auth add` 的可选池化凭据标签。
    #[arg(long)]
    pub label: Option<String>,
    /// `auth add` 的 API 密钥值（否则交互提示）。
    #[arg(long = "api-key")]
    pub api_key: Option<String>,
    /// 微信/QQBot 登录：优先 QR 流程（扫码认证接入）。
    #[arg(long)]
    pub qr: bool,
}

#[derive(Debug, Clone, Args)]
pub struct SecretsArgs {
    /// 操作：list/status/get/set/remove
    pub action: Option<String>,
    /// 提供商密钥命名空间（如 openai、anthropic、nous）。
    pub provider: Option<String>,
    /// 密钥值（与 `set` 合用；省略时显示提示）。
    #[arg(long)]
    pub value: Option<String>,
    /// 为 `get` 显示完整密钥值（需要 `HERMES_ALLOW_SECRET_STDOUT=1`；默认掩码输出）。
    #[arg(long)]
    pub show: bool,
}

#[derive(Debug, Clone, Args)]
pub struct CronArgs {
    /// 操作：list/create/edit/pause/resume/run/remove/delete/history/status/tick
    pub action: Option<String>,
    /// 任务 id（edit/delete/pause/resume/run/history/remove）。
    pub job_id: Option<String>,
    /// 任务 id（旧标志别名）。
    #[arg(long)]
    pub id: Option<String>,
    /// Cron 计划（create），如 "0 9 * * *"。
    #[arg(long)]
    pub schedule: Option<String>,
    /// 提示文本（create）。
    #[arg(long)]
    pub prompt: Option<String>,
    /// 可选的易读任务名。
    #[arg(long)]
    pub name: Option<String>,
    /// 投递目标覆盖。
    #[arg(long)]
    pub deliver: Option<String>,
    /// Cron 结果路由的投递聊天/频道 id。
    #[arg(long = "deliver-chat-id")]
    pub deliver_chat_id: Option<String>,
    /// 重复次数覆盖。
    #[arg(long)]
    pub repeat: Option<u32>,
    /// 替换技能列表。
    #[arg(long = "skill")]
    pub skills: Vec<String>,
    /// 追加技能列表。
    #[arg(long = "add-skill")]
    pub add_skills: Vec<String>,
    /// 从列表删除技能。
    #[arg(long = "remove-skill")]
    pub remove_skills: Vec<String>,
    /// 清除全部已附加技能。
    #[arg(long)]
    pub clear_skills: bool,
    /// 脚本路径/内容字段。
    #[arg(long)]
    pub script: Option<String>,
    /// 以纯脚本模式运行（跳过 LLM/Agent 循环）。需要 `--script`。
    #[arg(long)]
    pub no_agent: bool,
    /// 编辑纯脚本任务时重新启用 Agent 执行模式。
    #[arg(long)]
    pub agent: bool,
    /// 每任务脚本超时秒数（脚本/无 Agent 模式）。
    #[arg(long)]
    pub script_timeout_seconds: Option<u64>,
    /// 内联脚本的每任务 shell 覆盖。
    #[arg(long)]
    pub script_shell: Option<String>,
    /// 此 Cron 任务的绝对工作目录。
    #[arg(long)]
    pub workdir: Option<String>,
    /// 包含非活动任务（list 操作）。
    #[arg(long)]
    pub all: bool,
}

#[derive(Debug, Clone, Args)]
pub struct WebhookArgs {
    /// 操作：subscribe/add/list/remove/rm/test。
    pub action: Option<String>,
    /// 路由/订阅名。
    pub name: Option<String>,
    /// Webhook URL（add，或按 URL 删除）。
    #[arg(long)]
    pub url: Option<String>,
    /// 条目 id（按 id 删除）。
    #[arg(long)]
    pub id: Option<String>,
    /// 订阅路由的提示模板。
    #[arg(long)]
    pub prompt: Option<String>,
    /// 逗号分隔的接受事件。
    #[arg(long)]
    pub events: Option<String>,
    /// 易读描述。
    #[arg(long)]
    pub description: Option<String>,
    /// 逗号分隔的技能列表。
    #[arg(long)]
    pub skills: Option<String>,
    /// 投递目标。
    #[arg(long)]
    pub deliver: Option<String>,
    /// 投递聊天 id。
    #[arg(long = "deliver-chat-id")]
    pub deliver_chat_id: Option<String>,
    /// HMAC 密钥。
    #[arg(long)]
    pub secret: Option<String>,
    /// 跳过 Agent 执行，直接投递提示。
    #[arg(long = "deliver-only")]
    pub deliver_only: bool,
    /// 测试载荷 JSON。
    #[arg(long)]
    pub payload: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct CloudflareArgs {
    /// 操作：parse-temporary-deploy-output。
    pub action: Option<String>,
    /// 运行解析器自测。
    #[arg(long)]
    pub selftest: bool,
}

#[derive(Debug, Clone, Args)]
pub struct TeamsPipelineArgs {
    /// 操作：list/show/run/fetch/subscriptions/subscribe/renew-subscription/delete-subscription/maintain-subscriptions/token-health/validate。
    pub action: Option<String>,
    /// 视操作而定的任务 id 或订阅 id。
    pub id: Option<String>,
    /// 列表上限。
    #[arg(long, default_value_t = 20)]
    pub limit: usize,
    /// 按状态过滤任务。
    #[arg(long)]
    pub status: Option<String>,
    /// 覆盖 Teams 流水线 JSON 存储路径。
    #[arg(long)]
    pub store_path: Option<String>,
    /// fetch 的会议 id。
    #[arg(long)]
    pub meeting_id: Option<String>,
    /// fetch 的加入 URL。
    #[arg(long)]
    pub join_web_url: Option<String>,
    /// fetch/任务创建的租户 id。
    #[arg(long)]
    pub tenant_id: Option<String>,
    /// fetch 的可选通话记录 id。
    #[arg(long)]
    pub call_record_id: Option<String>,
    /// subscribe 的 Graph 订阅资源。
    #[arg(long)]
    pub resource: Option<String>,
    /// subscribe 的 Graph 通知 URL。
    #[arg(long)]
    pub notification_url: Option<String>,
    /// subscribe 的 Graph 变更类型。
    #[arg(long)]
    pub change_type: Option<String>,
    /// Graph 订阅过期时间戳。
    #[arg(long)]
    pub expiration: Option<String>,
    /// Graph 订阅 clientState。
    #[arg(long)]
    pub client_state: Option<String>,
    /// Graph 生命周期通知 URL。
    #[arg(long)]
    pub lifecycle_notification_url: Option<String>,
    /// Graph 订阅的最新支持 TLS 版本。
    #[arg(long, default_value = "v1_2")]
    pub latest_supported_tls_version: String,
    /// 为 token-health 强制刷新令牌。
    #[arg(long)]
    pub force_refresh: bool,
    /// maintain-subscriptions 的续订阈值。
    #[arg(long, default_value_t = 24)]
    pub renew_within_hours: u32,
    /// maintain-subscriptions 的续订延长。
    #[arg(long, default_value_t = 24)]
    pub extend_hours: u32,
    /// 试运行 maintain-subscriptions。
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Args)]
pub struct ChatArgs {
    /// 单次查询（非交互）；`-` 从标准输入读取。
    #[arg(short, long)]
    pub query: Option<String>,
    /// 从 UTF-8 文件读取单次查询，或用 `-` 从标准输入读取。
    #[arg(long, value_name = "PATH", conflicts_with = "query")]
    pub query_file: Option<std::path::PathBuf>,
    /// 聊天前预加载技能。
    #[arg(long)]
    pub preload_skill: Option<String>,
    /// 跳过危险工具确认。
    #[arg(long)]
    pub yolo: bool,
}

#[derive(Debug, Clone, Args)]
pub struct SkillsArgs {
    /// 操作：browse/search/install/inspect/list/check/update/audit/uninstall/publish/snapshot/tap/config/reset/subscribe/sync/opt-out/opt-in
    pub action: Option<String>,
    /// 技能名或搜索查询。
    pub name: Option<String>,
    /// 附加参数（如 tap URL、快照路径）。
    #[arg(long)]
    pub extra: Option<String>,
    /// 为 `skills opt-out` 一并删除完好的内置技能。
    #[arg(long)]
    pub remove: bool,
    /// 跳过破坏性技能维护操作的确认。
    #[arg(short = 'y', long)]
    pub yes: bool,
    /// 为 `skills opt-in` 立即重新播种内置技能。
    #[arg(long)]
    pub sync: bool,
}

#[derive(Debug, Clone, Args)]
pub struct PluginsArgs {
    /// 操作：install/update/remove/list/enable/disable/inspect/record/verify
    pub action: Option<String>,
    /// 插件名。
    pub name: Option<String>,
    /// 克隆后检出的 Git 分支、标签或提交（仅远程安装）。
    #[arg(long = "ref")]
    pub git_ref: Option<String>,
    /// 允许从默认允许列表外的主机克隆（高风险）。
    #[arg(long)]
    pub allow_untrusted_git_host: bool,
    /// 与 `record` 合用：标记就地开发的插件，使编辑显示为 `local-edited` 而非 `changed`。
    #[arg(long)]
    pub local: bool,
}

#[derive(Debug, Clone, Args)]
pub struct MemoryArgs {
    /// 操作：setup/status/off/reset
    pub action: Option<String>,
    /// `memory setup` 的提供商（如 mem0）或重置目标（all|memory|user）。
    pub target: Option<String>,
    /// 跳过重置确认提示。
    #[arg(short = 'y', long)]
    pub yes: bool,
    /// 记忆提供商设置模式，目前 Mem0 使用：platform|selfhosted|oss。
    #[arg(long)]
    pub mode: Option<String>,
    /// 自托管记忆提供商主机，目前 Mem0 使用。
    #[arg(long)]
    pub host: Option<String>,
    /// 记忆提供商 API 密钥，目前为 Mem0 写入 `$HERMES_HOME/.env`。
    #[arg(long = "api-key")]
    pub api_key: Option<String>,
    /// 显示提供商设置计划，不写配置或环境文件。
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Args)]
pub struct McpArgs {
    /// 操作：serve/add/remove/list/test/configure/login
    pub action: Option<String>,
    /// 服务器名。
    pub name: Option<String>,
    /// 旧版服务器名或 URL 选项。
    #[arg(long)]
    pub server: Option<String>,
    /// add 操作的 URL。
    #[arg(long)]
    pub url: Option<String>,
    /// stdio 服务器 add 操作的命令。
    #[arg(long)]
    pub command: Option<String>,
    /// 标记此 MCP 服务器支持并行工具调用。
    #[arg(long)]
    pub parallel_tools: bool,
}

#[derive(Debug, Clone, Args)]
pub struct SessionsArgs {
    /// 操作：list/export/delete/prune/optimize/repair/stats/rename/browse
    /// （默认：stdin 与 stdout 均为终端时 browse，否则 list）。
    pub action: Option<String>,
    /// export/delete/rename 的会话 ID/前缀、export 输出路径，或 prune 的天数。
    pub session: Option<String>,
    /// 会话 ID。
    #[arg(long)]
    pub id: Option<String>,
    /// export 的会话 ID/前缀，对应上游 `sessions export --session-id`。
    #[arg(long = "session-id")]
    pub session_id: Option<String>,
    /// 新名（rename 用）。
    #[arg(long)]
    pub name: Option<String>,
    /// 导出格式：json、jsonl、md、markdown 或 html。
    #[arg(long)]
    pub format: Option<String>,
    /// 导出过滤视图，目前为 `user-prompts`。
    #[arg(long)]
    pub only: Option<String>,
    /// 导出输出路径。支持时用 `-` 表示 stdout。
    #[arg(long)]
    pub output: Option<String>,
    /// 脱敏导出内容中常见密钥字段与类令牌字符串。
    #[arg(long)]
    pub redact: bool,
    /// 不提示地确认破坏性操作。
    #[arg(long)]
    pub yes: bool,
    /// 把 prune 限制为带此来源标记的会话。
    #[arg(long)]
    pub source: Option<String>,
    /// 删除早于 N 天的会话。
    #[arg(long = "older-than")]
    pub older_than: Option<u64>,
}

#[derive(Debug, Clone, Args)]
pub struct ResumeArgs {
    /// 要恢复的会话 ID/文件主干，或 `latest`（默认）。
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct InsightsArgs {
    /// 要分析的天数。
    #[arg(long, default_value = "30")]
    pub days: u32,
    /// 按来源过滤。
    #[arg(long)]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct LoginArgs {
    /// 提供商名（openai/anthropic/nous/copilot/telegram/weixin）。
    pub provider: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct LogoutArgs {
    /// 提供商名。
    pub provider: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct WhatsappArgs {
    /// 操作：setup/status/qr
    pub action: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct PairingArgs {
    /// 操作：list/approve/revoke/clear-pending
    pub action: Option<String>,
    /// 设备 ID。
    #[arg(long)]
    pub device_id: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct ClawArgs {
    /// 操作：migrate/cleanup
    pub action: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct AcpArgs {
    /// 操作：start（默认）/status/stop/restart/check/setup/setup-browser/version
    pub action: Option<String>,
    /// 运行 ACP 启动检查而不启动服务器。
    #[arg(long, conflicts_with_all = ["action", "setup", "setup_browser"])]
    pub check: bool,
    /// 为 ACP 客户端运行 Hermes 模型/提供商设置。
    #[arg(long, conflicts_with_all = ["action", "check", "setup_browser"])]
    pub setup: bool,
    /// 检查 ACP 浏览器工作流所需的浏览器工具。
    #[arg(long = "setup-browser", conflicts_with_all = ["action", "check", "setup"])]
    pub setup_browser: bool,
    /// 打印版本信息而不启动 ACP 服务器。
    #[arg(
        long,
        conflicts_with_all = ["action", "check", "setup", "setup_browser"]
    )]
    pub version: bool,
    /// setup 子命令的默认同意 / 非交互模式。
    #[arg(long)]
    pub yes: bool,
}

#[derive(Debug, Clone, Args)]
pub struct BackupArgs {
    /// 备份归档的输出路径。
    pub output: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct StorageArgs {
    /// 以机器可读 JSON 输出存储用量。
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct ImportArgs {
    /// 备份归档路径。
    pub path: String,
}

#[derive(Debug, Clone, Args)]
pub struct ImportHermesSessionsArgs {
    /// Hermes sessions export 创建的 JSONL 文件。
    pub export: std::path::PathBuf,
    /// 现有私有目录下的新配置档目录。
    #[arg(long)]
    pub profile_dir: std::path::PathBuf,
}

#[derive(Debug, Clone, Args)]
pub struct AuditArgs {
    #[command(subcommand)]
    pub command: AuditSubcommand,
}

#[derive(Debug, Clone, Subcommand)]
pub enum AuditSubcommand {
    /// 离线独立验证规范 NDJSON 决策账本。
    #[command(name = "verify-ledger")]
    VerifyLedger {
        /// 规范 NDJSON 决策账本文件路径。
        path: std::path::PathBuf,
        /// 可选的外部可信 JSON 检查点文件路径。
        #[arg(long)]
        expected_checkpoint: Option<std::path::PathBuf>,
        /// 输出单个机器可读 JSON 验证文档。
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Clone, Args)]
pub struct MigrateArgs {
    /// 源配置档目录（默认：上游 Hermes 主目录）。
    #[arg(long)]
    pub from: Option<std::path::PathBuf>,
    /// 要写入的 Reformed 主目录 [默认：本主目录]。
    #[arg(long)]
    pub to: Option<std::path::PathBuf>,
    /// 写入迁移；未加时命令只打印计划。
    #[arg(long)]
    pub apply: bool,
    /// 添加到已存在的 Reformed 主目录，保留其中一切不变。
    #[arg(long)]
    pub into_existing: bool,
}

#[derive(Debug, Clone, Args)]
pub struct ImportAgentArgs {
    /// 要从中导入的 Agent。
    #[arg(value_enum)]
    pub agent: crate::agent_import::SourceAgent,
    /// 该 Agent 的文件夹 [默认：~/.claude、~/.codex 或 ~/.cursor]。
    #[arg(long)]
    pub source: Option<std::path::PathBuf>,
    /// 写入导入；未加时命令只打印计划。
    #[arg(long)]
    pub apply: bool,
}

#[derive(Debug, Clone, Args)]
pub struct BenchArgs {
    /// 每项微基准的迭代次数（1..=1000）。
    #[arg(long, default_value_t = crate::commands::DEFAULT_BENCH_ITERATIONS)]
    pub iterations: u32,
    /// 输出机器可读 JSON 而非文本。
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct DumpArgs {
    /// 会话 id 或文件主干。
    pub session: Option<String>,
    /// 输出路径。
    pub output: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct CompletionArgs {
    /// Shell 类型：bash/zsh/fish/powershell/elvish。
    pub shell: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct UninstallArgs {
    /// 确认破坏性清理。
    #[arg(long)]
    pub yes: bool,
    /// 为兼容而接受；绝不削弱受保护路径、符号链接或所有权检查。
    #[arg(long)]
    pub force: bool,
    /// 一并删除保留的用户数据（命名配置档、技能、会话、状态 DB 与凭据）。
    #[arg(long)]
    pub purge_data: bool,
}

#[derive(Debug, Clone, Args)]
pub struct LumioArgs {
    /// 操作：login（默认）、logout、status。
    pub action: Option<String>,
    /// 登录后使用的模型（默认：deepseek/deepseek-chat）。
    #[arg(short, long)]
    pub model: Option<String>,
}

// ---------------------------------------------------------------------------
// Cli
// ---------------------------------------------------------------------------

/// Reformed Agent CLI.
#[derive(Debug, Clone, Parser)]
#[command(
    name = "reformed",
    display_name = "Reformed Agent",
    version,
    about = "Reformed Agent · 印刷机 2.0",
    long_about = "Reformed Agent 是可使用工具、执行代码并与各类平台交互的自主 AI Agent。\
                  用 `reformed`（或旧别名 `hermes`）启动交互会话，或用子命令完成具体任务。"
)]
pub struct Cli {
    /// 要执行的子命令。默认启动交互会话。
    #[command(subcommand)]
    pub command: Option<CliCommand>,

    /// 启用详细 / 调试日志。
    #[arg(short = 'v', long, global = true)]
    pub verbose: bool,

    /// 覆盖配置目录路径。
    #[arg(short = 'C', long, global = true)]
    pub config_dir: Option<String>,

    /// 使用 Hermes 配置档主目录：`default` 为根主目录，其他名字为其
    /// `profiles/<name>` 文件夹（上游 Hermes 的配置档；此处 `-p` 是 `--personality`）。
    #[arg(long, global = true, value_name = "NAME")]
    pub profile: Option<String>,

    /// 覆盖默认模型（如 "openai:gpt-4o"）。
    #[arg(short = 'm', long, global = true)]
    pub model: Option<String>,

    /// 覆盖本次调用的提供商（如 "nous"、"anthropic"）。
    #[arg(long, global = true)]
    pub provider: Option<String>,

    /// 单次提示模式（非交互），对应上游 `-z`。
    #[arg(short = 'z', long, global = true)]
    pub oneshot: Option<String>,

    /// 在单次/查询模式（`-z` / `chat --query`）强制启用工具。
    ///
    /// 查询模式默认启用工具。用
    /// `HERMES_QUERY_DISABLE_TOOLS=1` 强制禁用。
    #[arg(long, global = true)]
    pub allow_tools: bool,

    /// 覆盖个性 / 人格。
    #[arg(short = 'p', long, global = true)]
    pub personality: Option<String>,

    /// 本次运行忽略用户配置文件（`config.yaml`、`cli-config.yaml`、`gateway.json`）。
    #[arg(long, global = true)]
    pub ignore_user_config: bool,

    /// 本次运行忽略本地指令/规则上下文注入（AGENTS.md/SOUL.md 等）。
    #[arg(long, global = true)]
    pub ignore_rules: bool,

    #[command(flatten)]
    pub run_limits: RunLimitArgs,
}

/// Limits on one query run (`-z` / `chat --query`). A run one of them stops exits 3.
#[derive(Debug, Clone, Copy, Default, Args)]
pub struct RunLimitArgs {
    /// 在 N 个模型轮次后停止查询运行（`-z` / `chat --query`）并以 3 退出。覆盖
    /// `max_turns`、`HERMES_MAX_TURNS` 与 `HERMES_MAX_TURNS_UNLIMITED`；0 解除本次运行的限制
    /// （配置不接受 0）。停止时会再发一个请求让模型总结。
    #[arg(long, global = true, value_name = "N")]
    pub max_turns: Option<u32>,

    /// 查询运行（`-z` / `chat --query`）估算花费达到 USD 时停止并以 3 退出。
    /// 覆盖 `agent.max_session_cost_usd`；0 解除上限，与配置一致。花费在每次
    /// 回复后检查，故可能超上限一个回复；该回复文本如有会打印，且即便它就是
    /// 完整最终答案也以 3 退出。查询运行不启动子 Agent：`delegate_task` 返回
    /// 待处理请求。斜杠命令，以及在 `HERMES_ONESHOT_APP_RUNTIME` 或
    /// `HERMES_QUORUM_AUTO_ARM` 下的 `-z` 运行会拒绝这两个标志，因其运行时可
    /// 启动子 Agent。任一标志都会关闭运行结束时的记忆与技能审查，以及 Cron
    /// 任务运行（到期任务与 `cronjob` 工具的 `run`），因其循环不会被计数。
    /// 工具自身发起的请求（`vision_analyze`、`video_analyze`、
    /// `browser_vision`、`image_generate`、`video_generate`、`text_to_speech`、
    /// 无标价的回复计为 $0，故上限无法在未标价模型上停止运行。
    /// `--max-turns` 停止后的总结请求不计数。
    /// 或无标价的回复计为 $0，故上限无法在未标价模型上停止运行。
    /// `--max-turns` 停止后的总结请求不计数。
    #[arg(long, global = true, value_name = "USD", value_parser = parse_max_cost)]
    pub max_cost: Option<f64>,
}

static RUN_LIMITS: std::sync::OnceLock<RunLimitArgs> = std::sync::OnceLock::new();

impl RunLimitArgs {
    /// Make these the limits for query runs in this process, as `--ignore-rules` sets its
    /// environment variable for the whole process. The first call wins. A process-wide value
    /// rather than a parameter: one of `handle_cli_chat`'s 5 callers is an OAuth retry no test
    /// can reach, and a new argument there would be an untested line.
    pub fn install(self) {
        let _ = RUN_LIMITS.set(self);
    }

    /// The installed limits; none when nothing was installed.
    pub fn installed() -> Self {
        RUN_LIMITS.get().copied().unwrap_or_default()
    }

    /// Whether either flag was given.
    pub fn any(self) -> bool {
        self.max_turns.is_some() || self.max_cost.is_some()
    }

    /// Write these limits into the run's config. A turn cap above 0 also counts turns that
    /// call only `execute_code`, which the loop otherwise gives back; 0 lifts the limit and changes
    /// no other turn setting. Either flag turns off the end-of-run review, a second loop the limits
    /// do not count.
    pub fn apply(self, config: &mut hermes_config::GatewayConfig) {
        if self.any() {
            config.agent.background_review_enabled = false;
        }
        if let Some(turns) = self.max_turns {
            config.max_turns = turns;
            config.agent.count_execute_code_turns = turns > 0;
        }
        if let Some(usd) = self.max_cost {
            config.agent.max_session_cost_usd = Some(usd);
        }
    }
}

/// A finite amount of 0 or more; text such as `1e-400` that parses to 0 without being a zero
/// is refused, so it cannot lift the cap.
fn parse_max_cost(raw: &str) -> Result<f64, String> {
    raw.parse::<f64>()
        .ok()
        .filter(|usd| {
            usd.is_finite() && (*usd > 0.0 || raw.bytes().all(|b| matches!(b, b'0' | b'.')))
        })
        .ok_or_else(|| format!("`{raw}` is not 0 or a positive number of US dollars"))
}

impl Cli {
    /// Return the effective command, defaulting to `CliCommand::Hermes`.
    pub fn effective_command(&self) -> CliCommand {
        self.command.clone().unwrap_or(CliCommand::Hermes)
    }
}

#[cfg(test)]
mod tests;
