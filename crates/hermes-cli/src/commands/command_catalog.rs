// ---------------------------------------------------------------------------
// CommandResult
// ---------------------------------------------------------------------------

/// Result of handling a slash command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandResult {
    /// The command was fully handled (no further action needed).
    Handled,
    /// The command requires the agent to process a follow-up message.
    NeedsAgent,
    /// The user requested to quit the application.
    Quit,
}

fn secret_stdout_allowed() -> bool {
    std::env::var("HERMES_ALLOW_SECRET_STDOUT")
        .ok()
        .is_some_and(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
}

fn mask_secret_value(secret: &str) -> String {
    hermes_core::secret_values::mask_secret(secret)
}

// ---------------------------------------------------------------------------
// Slash commands
// ---------------------------------------------------------------------------

/// All supported slash commands and their descriptions.
pub const SLASH_COMMANDS: &[(&str, &str)] = &[
    ("/start", "确认平台启动 ping，不回复"),
    ("/new", "开始新会话"),
    ("/reset", "重置当前会话（清空消息）"),
    (
        "/clear",
        "清屏/清空会话状态并开始新会话",
    ),
    ("/retry", "重试上一条用户消息"),
    (
        "/prompt",
        "在输入框中暂存 Markdown 提示词草稿（`/prompt [初始文本]`）",
    ),
    ("/compose", "别名：/prompt"),
    (
        "/init",
        "扫描仓库生成或更新 AGENTS.md 项目说明（`/init [备注]`）",
    ),
    ("/undo", "撤销最近 N 轮用户对话，并预填最近撤销的提示词"),
    ("/rewind", "别名：/undo [N]"),
    ("/history", "显示最近的对话历史"),
    (
        "/recap",
        "总结最近会话活动（`/recap [条数]`）",
    ),
    (
        "/context",
        "上下文构成明细（`status|breakdown|compress`）",
    ),
    ("/title", "设置或显示会话标题元数据"),
    ("/topic", "会话主题元数据控制"),
    (
        "/branch",
        "为当前会话创建分支/分叉标记",
    ),
    ("/fork", "别名：/branch"),
    (
        "/timetravel",
        "会话时间旅行控制（`list|latest|goto <快照>|undo [n]|branch [标签]`）",
    ),
    ("/tt", "别名：/timetravel"),
    ("/snapshot", "创建/列出快照检查点"),
    ("/snap", "别名：/snapshot"),
    (
        "/backup",
        "状态快照与配置文件（`snapshot [list|create [标签]|restore <id>|prune [N]]`、`export`、`import`）",
    ),
    ("/rollback", "列出回滚检查点"),
    (
        "/diff",
        "显示工作目录的 git 变更（`/diff [staged|all] [--stat] [路径...]`）",
    ),
    (
        "/model",
        "显示/切换模型、运行能力诊断（`/model explain`、`why-not`、`harness`、`backend`），或配置故障转移（`/model failover`）",
    ),
    (
        "/codex-runtime",
        "切换 OpenAI/Codex 模型的 Codex app-server 运行时（`auto|codex_app_server`）",
    ),
    ("/codex_runtime", "别名：/codex-runtime"),
    (
        "/auth",
        "当前服务商凭证的认证生命周期控制（`status|verify|refresh`）",
    ),
    ("/provider", "列出已配置的服务商及可用性"),
    (
        "/personality",
        "显示当前人格、列出内置人格或切换模式",
    ),
    ("/profile", "显示当前配置档案与 Hermes 主目录路径"),
    ("/whoami", "别名：/profile"),
    ("/version", "显示 Reformed Agent 版本与构建标签"),
    ("/v", "别名：/version"),
    ("/fast", "切换快速模式提示"),
    (
        "/timestamps",
        "切换记录时间戳（`/timestamps [on|off|status]`）",
    ),
    ("/ts", "别名：/timestamps"),
    ("/skin", "显示可用的皮肤/主题选项"),
    ("/skins", "别名：/skin"),
    ("/voice", "显示语音模式状态"),
    (
        "/pet",
        "动画伙伴控制（`status|on|off|toggle|list|set|mood|dock|speed`）",
    ),
    (
        "/hatch",
        "根据描述生成 petdex 伙伴请求",
    ),
    ("/generate-pet", "别名：/hatch"),
    ("/skills", "列出可用技能"),
    (
        "/learn",
        "记录一条可复用的学习请求并注入下一轮",
    ),
    ("/skill", "别名：/skills"),
    (
        "/bundles",
        "列出技能包（一次加载多个技能的别名）",
    ),
    (
        "/curator",
        "技能策展/控制面兼容入口",
    ),
    ("/tools", "列出已注册工具"),
    (
        "/toolcards",
        "内联工具卡片控制（如 `/toolcards export`）",
    ),
    ("/toolsets", "按平台显示已配置的工具集"),
    ("/plugins", "列出插件包及状态"),
    (
        "/memory",
        "显示记忆后端状态与待写入摘要（`status|pending`）",
    ),
    (
        "/disk-cleanup",
        "Rust 原生临时文件清理（`status|dry-run|quick|deep|track|forget`）",
    ),
    ("/mcp", "列出已配置的 MCP 服务器"),
    ("/reload", "重新加载运行时环境变量/配置值"),
    ("/reload-skills", "刷新已安装技能索引/注册表"),
    ("/reload_skills", "别名：/reload-skills"),
    ("/reload-mcp", "重新加载 MCP 服务器元数据"),
    ("/reload_mcp", "别名：/reload-mcp"),
    ("/cron", "显示定时任务调度器状态"),
    (
        "/blueprint",
        "自动化蓝图目录与创建（`<名称> 槽位=值`，别名 `/bp`）",
    ),
    ("/bp", "别名：/blueprint"),
    (
        "/suggestions",
        "查看建议的自动化（`accept|dismiss N`、`catalog`、`clear`）",
    ),
    ("/suggest", "别名：/suggestions"),
    ("/scheduler", "别名：/background"),
    (
        "/agents",
        "显示活跃/后台任务状态（`status|pause|resume|doctor`）",
    ),
    ("/tasks", "别名：/kanban"),
    ("/queue", "排队一条后续提示词"),
    ("/q", "别名：/queue"),
    (
        "/handoff",
        "向已配置的网关平台排队会话交接请求（`/handoff <平台>`）",
    ),
    (
        "/evolve",
        "运行或查看自进化智能循环",
    ),
    (
        "/subgoal",
        "目标清单控制（`show|<文本>|complete|impossible|undo|remove|clear`）",
    ),
    (
        "/objective",
        "设置/显示目标契约 + 配置档案/策略（`status|verify|plan|constraints|counterfactual|wait|unwait|profile|context|simulator|ensemble|ledger|dag|eval|clear`）",
    ),
    (
        "/harness",
        "显示统一 harness 控制台：技能、证明、OIDC、回放、目标、新手引导与混沌入口",
    ),
    (
        "/claims",
        "声明验证器控制（`status|on|off`），用于已验证/推断/未证实的最终标注",
    ),
    (
        "/quorum",
        "可选多投票深度推理模式（`status|on|off|models|run`）",
    ),
    (
        "/moa",
        "用默认 Mixture of Agents 预设跑一条提示词，然后恢复你的模型",
    ),
    (
        "/swarm",
        "蜂群编排入口（`status|plan|run|cancel|artifact`），含 quorum 兼容控制",
    ),
    ("/swarms", "别名：/swarm"),
    (
        "/simulate",
        "模拟工具策略决策而不执行工具（`status|<工具> [json 参数]`）",
    ),
    (
        "/specpatch",
        "推测性补丁执行器（`/specpatch <验证命令> | <候选命令1> | ...`）",
    ),
    (
        "/heatmap",
        "仓库文件的上下文覆盖热力图（`/heatmap [仓库路径]`）",
    ),
    (
        "/studio",
        "回放工作室（`/studio replay status|verify|diff <导出a.json> <导出b.json>`）",
    ),
    ("/goal", "别名：/objective"),
    (
        "/ask",
        "打开交互式问题选择器（`/ask <问题> | <选项1> | <选项2> ...`）",
    ),
    ("/question", "别名：/ask"),
    ("/steer", "注入不打断的引导指令"),
    ("/btw", "运行一个临时的旁支问题"),
    (
        "/review",
        "以后台任务启动对刚讨论工作的独立审查（`/review [说明]`）",
    ),
    (
        "/refine",
        "立即复盘本次对话并把经验存入记忆/技能（`/refine [重点]`）",
    ),
    (
        "/plan",
        "排队规划工作或查看规划器队列状态（`/plan caps ...`、`/plan depth ...`）",
    ),
    ("/lsp", "显示代码索引/LSP 上下文状态与控制"),
    (
        "/graph",
        "显示图记忆、ContextLattice 状态与向量诊断",
    ),
    (
        "/journey",
        "学习历程时间线：图记忆、目标学习、引导事件与快照",
    ),
    ("/learning", "别名：/journey"),
    ("/memory-graph", "别名：/journey"),
    (
        "/qos",
        "服务商 QoS 路由控制（`status|health|autotune [plan|apply]`）",
    ),
    ("/image", "附加/清除下一条提示词消耗的图片提示"),
    ("/config", "显示或修改配置"),
    (
        "/autocompact",
        "显示自动压缩状态（`/autocompact status|now|governance`）",
    ),
    ("/autocompress", "别名：/autocompact"),
    ("/compress", "触发上下文压缩"),
    ("/compact", "别名：/compress"),
    ("/clear-queue", "清空排队中的后台任务"),
    ("/usage", "显示 token 用量统计"),
    (
        "/credits",
        "显示 Nous 额度余额与本地用量统计",
    ),
    (
        "/billing",
        "显示 Nous 账单/额度摘要与本地用量统计",
    ),
    ("/insights", "显示本地用量/会话洞察"),
    ("/stop", "停止当前 agent 执行"),
    ("/busy", "忙碌/处理中状态兼容入口"),
    (
        "/kanban",
        "任务看板控制（`status|boards|init|use|add|specify|move|claim|block|done|archive-done|dispatch|sync`）",
    ),
    ("/status", "显示会话状态（模型、轮次、token 数）"),
    ("/agent", "别名：/status"),
    (
        "/about",
        "显示构建/对等/上游快照与已启用的 Ultra 功能",
    ),
    ("/ops", "运维控制面（状态 + 快捷控制）"),
    (
        "/telemetry",
        "实时遥测快照（`status|lane`），用于运行时健康与门禁信号",
    ),
    (
        "/runbook",
        "故障优先的修复手册（`list|show <名称>`）",
    ),
    (
        "/eval",
        "运行/显示实时会话评估 harness（`status|run|latest`）",
    ),
    (
        "/autopilot",
        "自适应智能-性能自动驾驶（`status|run|recommend|apply|profile|mode|clear`）",
    ),
    (
        "/mission",
        "任务控制面板（`status|init|recover|replay|enqueue|trading ...`）",
    ),
    ("/dashboard", "仪表盘控制（status|on|off|url）"),
    (
        "/platforms",
        "显示已启用的网关/消息平台适配器",
    ),
    (
        "/platform",
        "暂停、恢复或列出故障的网关平台（`list|pause|resume`）",
    ),
    ("/gateway", "别名：/platforms"),
    (
        "/integrations",
        "集成控制面（`status|auth|providers|gateway|memory|all|repair|snapshot`）",
    ),
    ("/commands", "显示分类的斜杠命令目录"),
    (
        "/boot",
        "启动就绪门禁（`status|quick|profile`），含通过/警告/失败修复建议",
    ),
    (
        "/walkthrough",
        "引导式新手教程（`status|start|next|done|reset|insights`）",
    ),
    (
        "/triage",
        "外部触发分诊（`status|list|eval|queue|feedback`）",
    ),
    (
        "/subconscious",
        "后台潜意识队列（`status|add|approve|reject|run|profile|clear`）",
    ),
    ("/log", "显示最近的运行时日志文件"),
    ("/debug", "生成本地调试报告指引"),
    ("/debug-dump", "写入本地会话诊断快照"),
    ("/dump-format", "显示具体的记录快照结构"),
    ("/experiment", "设置/清除实验引导上下文"),
    ("/feedback", "把反馈记录到本地日志"),
    ("/copy", "复制最新一条助手消息（如支持）"),
    ("/paste", "附加剪贴板内容（如支持）"),
    ("/gquota", "显示 Google 配额提示（如已配置）"),
    (
        "/mute",
        "静音某个消息会话，直到再次 /mute（`/mute [时长]`，仅网关）",
    ),
    ("/sethome", "设置主频道/会话标记"),
    ("/set-home", "别名：/sethome"),
    ("/restart", "重启当前交互会话"),
    ("/approve", "批准待处理操作（网关模式）"),
    ("/deny", "拒绝待处理操作（网关模式）"),
    ("/update", "运行更新检查并报告状态"),
    ("/save", "把当前会话保存到磁盘"),
    ("/load", "加载已保存的会话"),
    ("/resume", "恢复最近或指定名称的已保存会话"),
    (
        "/sessions",
        "浏览已保存会话，或按名称恢复（`/sessions [名称]`）",
    ),
    ("/session", "别名：/sessions"),
    ("/switch", "别名：/sessions"),
    (
        "/background",
        "在后台运行任务（`status|tail <任务id> [N]`）",
    ),
    ("/bg", "别名：/background"),
    ("/mouse", "切换 TUI 鼠标交互"),
    ("/verbose", "切换详细模式"),
    ("/statusbar", "切换状态栏可见性"),
    ("/battery", "在状态栏显示电量（`on|off|status`）"),
    ("/footer", "页脚可见性兼容入口"),
    ("/indicator", "状态指示器兼容入口"),
    ("/sb", "别名：/statusbar"),
    ("/yolo", "切换自动批准模式"),
    (
        "/approvals",
        "显示或设置持久化的危险命令批准模式（`manual|off`）",
    ),
    ("/autoprune", "开关旧会话自动清理（`on|off|status`）"),
    (
        "/browser",
        "管理本地 Chrome CDP 桥（`status|connect [ws/http 地址]|disconnect`）",
    ),
    ("/redraw", "强制 TUI 本地重绘"),
    (
        "/reasoning",
        "推理控制（显示 + 强度：status/on/off/full/clamp/set <等级>）",
    ),
    (
        "/raw",
        "RTK 原始模式控制 + 确定性追踪控制（status/on/off/toggle/once/trace，含 tail/verify/export/path）",
    ),
    (
        "/policy",
        "运行时策略配置（`status|list|strict|standard|dev`）+ 实时计数",
    ),
    ("/help", "显示可用命令帮助"),
    ("/quit", "退出程序"),
    ("/exit", "别名：/quit"),
    ("/onboard", "别名：/walkthrough"),
];

const DEFAULT_SKILL_TAPS: &[&str] = &[
    "https://github.com/NousResearch/hermes-agent::skills",
    "https://github.com/NousResearch/hermes-agent::optional-skills",
    "https://github.com/openai/skills::skills",
    "https://github.com/anthropics/skills::skills",
    "https://github.com/VoltAgent/awesome-agent-skills::skills",
    "https://github.com/mattpocock/skills::skills",
    "https://github.com/addyosmani/agent-skills::skills",
    "https://github.com/google/skills::skills",
    "https://github.com/kepano/obsidian-skills::skills",
    "https://github.com/bergside/awesome-design-skills::skills",
    "https://github.com/Forward-Future/loopy::skills",
    "https://github.com/github/awesome-copilot::skills",
    "https://github.com/garrytan/gstack::",
    "https://github.com/MiniMax-AI/cli::skill",
];

const GITHUB_API_BASE: &str = "https://api.github.com";
const OFFICIAL_SKILLS_REPO: &str = "nousresearch/hermes-agent";
const HERMES_SKILLS_INDEX_URL: &str =
    "https://hermes-agent.nousresearch.com/docs/api/skills-index.json";
const SKILLS_SH_SEARCH_URL: &str = "https://skills.sh/api/search";
const CLAWHUB_API_BASE: &str = "https://clawhub.ai/api/v1";
const LOBEHUB_AGENTS_BASE: &str = "https://chat-agents.lobehub.com";
const SKILLS_HUB_STATE_DIR: &str = ".hub";
const SKILLS_HUB_LOCK_FILE: &str = "lock.json";
const SKILLS_HUB_AUDIT_FILE: &str = "audit.log";
const SKILLS_HUB_LOCK_VERSION: u32 = 1;
const SENTRUX_MCP_SERVER_NAME: &str = "sentrux";
const SENTRUX_MCP_COMMAND: &str = "sentrux";
const SENTRUX_MCP_ARG: &str = "--mcp";
const RELIQUARY_MCP_SERVER_NAME: &str = "reliquary";
const RELIQUARY_MCP_COMMAND: &str = "reliquary";
const UNREAL_MCP_SERVER_NAME: &str = "unreal-engine";
const UNREAL_MCP_URL: &str = "http://127.0.0.1:8000/mcp";
const SKILL_BOOTSTRAP_ALLOWED_EXECUTABLES: &[&str] = &[
    "bash", "sh", "python", "python3", "pip", "pip3", "pipx", "uv", "uvx", "node", "npm", "npx",
    "pnpm", "yarn", "bun", "cargo", "rustup", "go", "make", "cmake", "git", "brew", "apt",
    "apt-get", "dnf", "yum", "pacman", "zypper", "apk",
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct SkillTapSpec {
    repo: String,
    path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedSkillSource {
    repo: String,
    branch: String,
    skill_dir: String,
}

#[derive(Debug, Clone)]
enum RegistryInstallSource {
    GitRepo(ResolvedSkillSource),
    LobeRegistry {
        slug: String,
    },
    ClawRegistry {
        slug: String,
        version: Option<String>,
    },
}

#[derive(Debug, Clone)]
struct RegistrySkillRecord {
    identifier: String,
    description: String,
    source: String,
    score: i32,
    install_source: RegistryInstallSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallFallbackSource {
    SkillsSh,
    Tap,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SkillHubInstalledEntry {
    name: String,
    source: String,
    identifier: String,
    trust_level: String,
    scan_verdict: String,
    content_hash: String,
    install_path: String,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    metadata: serde_json::Value,
    installed_at: String,
    updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SkillsHubLockFile {
    #[serde(default = "default_skills_hub_lock_version")]
    version: u32,
    #[serde(default)]
    installed: Vec<SkillHubInstalledEntry>,
}

impl Default for SkillsHubLockFile {
    fn default() -> Self {
        Self {
            version: SKILLS_HUB_LOCK_VERSION,
            installed: Vec::new(),
        }
    }
}

fn default_skills_hub_lock_version() -> u32 {
    SKILLS_HUB_LOCK_VERSION
}

#[derive(Debug, Clone)]
struct SkillInstallProvenance {
    source: String,
    identifier: String,
    trust_level: String,
    metadata: serde_json::Value,
}

#[derive(Debug, Clone, Default)]
struct SkillBootstrapPlan {
    commands: Vec<String>,
}

#[derive(Debug, Clone)]
struct ParsedBootstrapCommand {
    display: String,
    executable: String,
    args: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct HermesSkillsIndexResponse {
    #[serde(default)]
    skills: Vec<HermesSkillsIndexEntry>,
}

#[derive(Debug, Clone, Deserialize)]
struct HermesSkillsIndexEntry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    identifier: String,
    #[serde(default)]
    repo: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    resolved_github_id: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct SkillsShSearchResponse {
    #[serde(default)]
    skills: Vec<SkillsShSearchEntry>,
}

#[derive(Debug, Clone, Deserialize)]
struct SkillsShSearchEntry {
    #[serde(default)]
    id: String,
    #[serde(default)]
    #[serde(rename = "skillId")]
    skill_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    source: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct LobeHubMeta {
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
}

#[derive(Debug, Deserialize)]
struct LobeHubAgentResponse {
    #[serde(default)]
    author: String,
    #[serde(default)]
    homepage: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    meta: LobeHubMeta,
    #[serde(default)]
    config: LobeHubConfig,
}

#[derive(Debug, Default, Deserialize)]
struct LobeHubConfig {
    #[serde(default)]
    #[serde(rename = "systemRole")]
    system_role: String,
}

#[derive(Debug, Deserialize)]
struct ClawHubSkillDetailResponse {
    #[serde(default)]
    #[serde(rename = "latestVersion")]
    latest_version: ClawHubLatestVersion,
}

#[derive(Debug, Default, Deserialize)]
struct ClawHubLatestVersion {
    #[serde(default)]
    version: String,
}

#[derive(Debug, Deserialize)]
struct GitHubRepoInfo {
    default_branch: String,
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubTreeEntry {
    path: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Debug, Deserialize)]
struct GitHubTreeResponse {
    tree: Vec<GitHubTreeEntry>,
}

fn parse_skill_tap_spec(raw: &str) -> Option<SkillTapSpec> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let (base, override_path) = if let Some((lhs, rhs)) = trimmed.split_once("::") {
        (lhs.trim(), Some(rhs.trim()))
    } else {
        (trimmed, None)
    };

    let (repo, mut path) = if let Some(rest) = base
        .strip_prefix("https://github.com/")
        .or_else(|| base.strip_prefix("http://github.com/"))
    {
        let segments: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
        if segments.len() < 2 {
            return None;
        }
        let path = if segments.len() >= 5 && segments[2] == "tree" {
            segments[4..].join("/")
        } else {
            "skills".to_string()
        };
        (format!("{}/{}", segments[0], segments[1]), path)
    } else {
        let segments: Vec<&str> = base.split('/').filter(|s| !s.is_empty()).collect();
        if segments.len() < 2 {
            return None;
        }
        let path = if segments.len() > 2 {
            segments[2..].join("/")
        } else {
            "skills".to_string()
        };
        (format!("{}/{}", segments[0], segments[1]), path)
    };

    if let Some(override_path) = override_path {
        path = override_path.to_string();
    }

    Some(SkillTapSpec {
        repo,
        path: path.trim_matches('/').to_string(),
    })
}

fn parse_skill_name_and_version(spec: &str) -> (String, Option<String>) {
    let trimmed = spec.trim();
    if let Some((name, version)) = trimmed.rsplit_once('@') {
        if !name.is_empty() && !version.is_empty() && !name.starts_with("https://") {
            return (name.to_string(), Some(version.to_string()));
        }
    }
    (trimmed.to_string(), None)
}

fn looks_like_github_repo_slug(token: &str) -> bool {
    let parts: Vec<&str> = token.split('/').filter(|s| !s.is_empty()).collect();
    parts.len() == 2
}

fn parse_explicit_github_skill(spec: &str) -> Option<(String, Option<String>, String)> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Registry-prefixed identifiers (official/..., skills.sh/..., etc.)
    // must not be treated as direct GitHub owner/repo/path slugs.
    if parse_registry_prefixed_skill(trimmed).is_some() {
        return None;
    }

    if let Some(rest) = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
    {
        let segments: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
        if segments.len() < 2 {
            return None;
        }
        let repo = format!("{}/{}", segments[0], segments[1]);
        if segments.len() >= 5 && segments[2] == "tree" {
            let branch = segments[3].to_string();
            let path = segments[4..].join("/");
            return Some((repo, Some(branch), path));
        }
        if segments.len() > 2 {
            let path = segments[2..].join("/");
            return Some((repo, None, path));
        }
        return None;
    }

    let segments: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    if segments.len() >= 3 {
        let repo = format!("{}/{}", segments[0], segments[1]);
        let path = segments[2..].join("/");
        return Some((repo, None, path));
    }

    None
}

fn sanitize_skill_install_name(source: &str) -> String {
    let raw = source
        .trim()
        .split('/')
        .next_back()
        .unwrap_or(source)
        .trim();
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
            out.push(ch);
        } else if out.ends_with('_') {
            continue;
        } else {
            out.push('_');
        }
    }
    let normalized = out.trim_matches('_').to_string();
    if normalized.is_empty() {
        "skill".to_string()
    } else {
        normalized
    }
}

fn ensure_safe_relative_path(path: &str) -> Result<(), AgentError> {
    if path.is_empty() {
        return Err(AgentError::Config("Empty path in skill bundle.".into()));
    }
    if path.starts_with('/') || path.contains('\\') {
        return Err(AgentError::Config(format!(
            "Unsafe path in skill bundle: {}",
            path
        )));
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(AgentError::Config(format!(
                "Unsafe path segment in skill bundle: {}",
                path
            )));
        }
    }
    Ok(())
}

fn parse_registry_prefixed_skill(spec: &str) -> Option<(String, String)> {
    let (prefix, rest) = spec.split_once('/')?;
    let normalized = prefix.trim().to_ascii_lowercase();
    let source = match normalized.as_str() {
        "official" => "official",
        "github" => "github",
        "skills.sh" | "skills-sh" => "skills.sh",
        "lobehub" => "lobehub",
        "clawhub" => "clawhub",
        "claude-marketplace" => "claude-marketplace",
        _ => return None,
    };
    let key = rest.trim();
    if key.is_empty() {
        return None;
    }
    Some((source.to_string(), key.to_string()))
}

fn score_registry_match(entry: &HermesSkillsIndexEntry, query: &str) -> i32 {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return 0;
    }

    let name = entry.name.to_ascii_lowercase();
    let id = entry.identifier.to_ascii_lowercase();
    let desc = entry.description.to_ascii_lowercase();
    let tags = entry
        .tags
        .iter()
        .map(|t| t.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(" ");

    if id == q || name == q {
        return 1000;
    }
    if id.starts_with(&q) || name.starts_with(&q) {
        return 900;
    }
    if id.contains(&q) || name.contains(&q) {
        return 700;
    }
    if tags.contains(&q) {
        return 550;
    }
    if desc.contains(&q) {
        return 450;
    }
    0
}

fn skill_source_priority(source: &str) -> usize {
    match source.trim().to_ascii_lowercase().as_str() {
        "official" => 0,
        "skills.sh" | "skills-sh" => 1,
        "well-known" => 2,
        "url" => 3,
        "github" => 4,
        "clawhub" => 5,
        "claude-marketplace" => 6,
        "lobehub" => 7,
        _ => 99,
    }
}

fn sort_registry_skill_records(records: &mut [RegistrySkillRecord]) {
    records.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| skill_source_priority(&a.source).cmp(&skill_source_priority(&b.source)))
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.identifier.cmp(&b.identifier))
    });
}

async fn fetch_hermes_skills_index(
    request: reqwest::RequestBuilder,
) -> Result<Vec<HermesSkillsIndexEntry>, AgentError> {
    let resp = request
        .header("Accept", "application/json")
        .header("User-Agent", "reformed-agent")
        .timeout(std::time::Duration::from_secs(25))
        .send()
        .await
        .map_err(|e| AgentError::Config(format!("Skills index request failed: {}", e)))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(AgentError::Config(format!(
            "Skills index lookup failed ({}): {}",
            status, body
        )));
    }
    let payload = resp
        .json::<HermesSkillsIndexResponse>()
        .await
        .map_err(|e| AgentError::Config(format!("Invalid skills index response: {}", e)))?;
    Ok(payload.skills)
}

fn resolved_source_from_index(entry: &HermesSkillsIndexEntry) -> Option<RegistryInstallSource> {
    let source = entry.source.to_ascii_lowercase();
    if source == "lobehub" {
        let slug = entry
            .identifier
            .strip_prefix("lobehub/")
            .unwrap_or(entry.identifier.as_str())
            .trim()
            .to_string();
        if slug.is_empty() {
            return None;
        }
        return Some(RegistryInstallSource::LobeRegistry { slug });
    }
    if source == "clawhub" {
        let slug = entry.identifier.trim().to_string();
        if slug.is_empty() {
            return None;
        }
        return Some(RegistryInstallSource::ClawRegistry {
            slug,
            version: None,
        });
    }
    if source == "official" {
        let path = entry.path.trim().trim_matches('/');
        if path.is_empty() {
            return None;
        }
        return Some(RegistryInstallSource::GitRepo(ResolvedSkillSource {
            repo: OFFICIAL_SKILLS_REPO.to_string(),
            branch: "main".to_string(),
            skill_dir: path.to_string(),
        }));
    }

    if let Some(resolved) = entry.resolved_github_id.as_deref() {
        if let Some((repo, _, skill_dir)) = parse_explicit_github_skill(resolved) {
            return Some(RegistryInstallSource::GitRepo(ResolvedSkillSource {
                repo,
                branch: "main".to_string(),
                skill_dir,
            }));
        }
    }

    if !entry.repo.trim().is_empty() {
        let dir = if !entry.path.trim().is_empty() {
            entry.path.trim_matches('/').to_string()
        } else {
            // claude-marketplace entries often point at repo root collections.
            "skills".to_string()
        };
        return Some(RegistryInstallSource::GitRepo(ResolvedSkillSource {
            repo: entry.repo.trim().to_string(),
            branch: "main".to_string(),
            skill_dir: dir,
        }));
    }

    None
}

async fn search_multi_registry(
    client: &reqwest::Client,
    index_url: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<RegistrySkillRecord>, AgentError> {
    search_registry_index(client.get(index_url), query, limit).await
}

async fn search_registry_index(
    request: reqwest::RequestBuilder,
    query: &str,
    limit: usize,
) -> Result<Vec<RegistrySkillRecord>, AgentError> {
    let entries = fetch_hermes_skills_index(request).await?;
    let mut matches: Vec<RegistrySkillRecord> = Vec::new();
    for entry in entries {
        let score = score_registry_match(&entry, query);
        if score <= 0 {
            continue;
        }
        let Some(install_source) = resolved_source_from_index(&entry) else {
            continue;
        };
        matches.push(RegistrySkillRecord {
            identifier: entry.identifier.clone(),
            description: entry.description.clone(),
            source: entry.source.clone(),
            score,
            install_source,
        });
    }

    sort_registry_skill_records(&mut matches);
    if matches.len() > limit {
        matches.truncate(limit);
    }
    Ok(matches)
}

async fn resolve_skill_via_registry_index(
    client: &reqwest::Client,
    requested: &str,
    source_hint: Option<&str>,
) -> Result<RegistrySkillRecord, AgentError> {
    resolve_registry_index(client.get(HERMES_SKILLS_INDEX_URL), requested, source_hint).await
}

async fn resolve_registry_index(
    request: reqwest::RequestBuilder,
    requested: &str,
    source_hint: Option<&str>,
) -> Result<RegistrySkillRecord, AgentError> {
    let entries = fetch_hermes_skills_index(request).await?;
    let requested_l = requested.trim().to_ascii_lowercase();
    let source_hint = source_hint.map(|s| s.to_ascii_lowercase());

    let mut exact: Vec<RegistrySkillRecord> = Vec::new();
    let mut fuzzy: Vec<RegistrySkillRecord> = Vec::new();
    for entry in entries {
        if let Some(ref hint) = source_hint {
            if entry.source.to_ascii_lowercase() != *hint {
                continue;
            }
        }
        let Some(install_source) = resolved_source_from_index(&entry) else {
            continue;
        };
        let source_l = entry.source.to_ascii_lowercase();
        let identifier_l = entry.identifier.to_ascii_lowercase();
        let name_l = entry.name.to_ascii_lowercase();
        let source_scoped = format!("{}/{}", source_l, name_l);
        let source_scoped_id = format!("{}/{}", source_l, identifier_l);
        let rec = RegistrySkillRecord {
            identifier: entry.identifier.clone(),
            description: entry.description.clone(),
            source: entry.source.clone(),
            score: score_registry_match(&entry, requested),
            install_source,
        };
        if requested_l == identifier_l
            || requested_l == name_l
            || requested_l == source_scoped
            || requested_l == source_scoped_id
        {
            exact.push(rec);
        } else if identifier_l.contains(&requested_l) || name_l.contains(&requested_l) {
            fuzzy.push(rec);
        }
    }

    sort_registry_skill_records(&mut exact);
    sort_registry_skill_records(&mut fuzzy);

    if let Some(first) = exact.into_iter().next() {
        return Ok(first);
    }
    if let Some(first) = fuzzy.into_iter().next() {
        return Ok(first);
    }
    Err(AgentError::Config(format!(
        "Skill '{}' was not found in multi-registry index.",
        requested
    )))
}

fn build_lobehub_skill_markdown(payload: &LobeHubAgentResponse, slug: &str) -> String {
    let title = if payload.meta.title.trim().is_empty() {
        slug.to_string()
    } else {
        payload.meta.title.trim().to_string()
    };
    let description = if payload.meta.description.trim().is_empty() {
        payload.summary.trim().to_string()
    } else {
        payload.meta.description.trim().to_string()
    };
    let role = payload.config.system_role.trim();

    let mut md = String::new();
    md.push_str("---\n");
    md.push_str(&format!("name: {}\n", slug));
    if !description.is_empty() {
        md.push_str(&format!(
            "description: {}\n",
            description.replace('\n', " ")
        ));
    }
    md.push_str("category: lobehub\n");
    md.push_str("---\n\n");
    md.push_str(&format!("# {}\n\n", title));
    if !description.is_empty() {
        md.push_str(&format!("{}\n\n", description));
    }
    md.push_str("## Source\n");
    md.push_str(&format!("- Registry: lobehub\n- Identifier: {}\n", slug));
    if !payload.author.trim().is_empty() {
        md.push_str(&format!("- Author: {}\n", payload.author.trim()));
    }
    if !payload.homepage.trim().is_empty() {
        md.push_str(&format!("- Homepage: {}\n", payload.homepage.trim()));
    }
    md.push_str("\n## Instructions\n");
    if role.is_empty() {
        md.push_str("No system role provided by source registry.\n");
    } else {
        md.push_str(role);
        md.push('\n');
    }
    md
}

fn default_trust_level_for_source(source: &str) -> &'static str {
    match source {
        "official" => "builtin",
        "skills.sh" | "hermes-index" | "claude-marketplace" | "github" | "tap" => "trusted",
        "lobehub" | "clawhub" => "community",
        _ => "community",
    }
}

fn now_rfc3339() -> String {
    hermes_core::time::now_rfc3339()
}

fn skills_hub_state_dir(skills_dir: &Path) -> PathBuf {
    skills_dir.join(SKILLS_HUB_STATE_DIR)
}

fn skills_hub_lock_path(skills_dir: &Path) -> PathBuf {
    skills_hub_state_dir(skills_dir).join(SKILLS_HUB_LOCK_FILE)
}

fn skills_hub_audit_path(skills_dir: &Path) -> PathBuf {
    skills_hub_state_dir(skills_dir).join(SKILLS_HUB_AUDIT_FILE)
}

fn read_skills_hub_lock(skills_dir: &Path) -> SkillsHubLockFile {
    let path = skills_hub_lock_path(skills_dir);
    let Ok(raw) = std::fs::read_to_string(path) else {
        return SkillsHubLockFile::default();
    };
    serde_json::from_str::<SkillsHubLockFile>(&raw).unwrap_or_default()
}

fn write_skills_hub_lock(skills_dir: &Path, lock: &SkillsHubLockFile) -> Result<(), AgentError> {
    let state_dir = skills_hub_state_dir(skills_dir);
    std::fs::create_dir_all(&state_dir).map_err(|e| {
        AgentError::Io(format!(
            "Failed to create skills hub state dir '{}': {}",
            state_dir.display(),
            e
        ))
    })?;
    let path = skills_hub_lock_path(skills_dir);
    let body = serde_json::to_string_pretty(lock)
        .map_err(|e| AgentError::Config(format!("Failed to serialize skills hub lock: {}", e)))?;
    std::fs::write(&path, body).map_err(|e| {
        AgentError::Io(format!(
            "Failed to write skills hub lock '{}': {}",
            path.display(),
            e
        ))
    })
}

fn append_skills_hub_audit(
    skills_dir: &Path,
    action: &str,
    entry: &SkillHubInstalledEntry,
) -> Result<(), AgentError> {
    let state_dir = skills_hub_state_dir(skills_dir);
    std::fs::create_dir_all(&state_dir).map_err(|e| {
        AgentError::Io(format!(
            "Failed to create skills hub state dir '{}': {}",
            state_dir.display(),
            e
        ))
    })?;
    let path = skills_hub_audit_path(skills_dir);
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| {
            AgentError::Io(format!(
                "Failed to open skills hub audit log '{}': {}",
                path.display(),
                e
            ))
        })?;
    let line = serde_json::json!({
        "timestamp": now_rfc3339(),
        "action": action,
        "name": entry.name,
        "source": entry.source,
        "identifier": entry.identifier,
        "trust_level": entry.trust_level,
        "scan_verdict": entry.scan_verdict,
        "content_hash": entry.content_hash,
    });
    use std::io::Write as _;
    writeln!(file, "{}", line)
        .map_err(|e| AgentError::Io(format!("Failed to append skills hub audit log: {}", e)))
}

fn hash_skill_bundle(files: &[(String, Bytes)]) -> String {
    let mut sorted: Vec<_> = files.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut h = Sha256::new();
    for (rel_path, bytes) in sorted {
        h.update(rel_path.as_bytes());
        h.update([0]);
        h.update(bytes.as_ref());
        h.update([0xFF]);
    }
    format!("sha256:{:x}", h.finalize())
}

fn skill_io_err(action: &str, path: &Path, e: impl std::fmt::Display) -> AgentError {
    AgentError::Io(format!("{action} '{}': {e}", path.display()))
}

fn collect_skill_files_recursive(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), AgentError> {
    for entry in std::fs::read_dir(dir).map_err(|e| skill_io_err("Failed to read dir", dir, e))? {
        let entry = entry.map_err(|e| skill_io_err("Failed to read dir entry", dir, e))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|e| skill_io_err("Failed to get file type for", &path, e))?;
        if file_type.is_dir() {
            collect_skill_files_recursive(root, &path, out)?;
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .map_err(|e| AgentError::Io(format!("Failed to compute relative path: {}", e)))?
            .to_string_lossy()
            .replace('\\', "/");
        let bytes = std::fs::read(&path)
            .map_err(|e| AgentError::Io(format!("Failed to read '{}': {}", path.display(), e)))?;
        out.push((rel, bytes));
    }
    Ok(())
}

fn hash_installed_skill_dir(skill_dir: &Path) -> Result<String, AgentError> {
    if !skill_dir.exists() {
        return Err(AgentError::Config(format!(
            "Installed skill path does not exist: {}",
            skill_dir.display()
        )));
    }
    let mut files = Vec::new();
    collect_skill_files_recursive(skill_dir, skill_dir, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut h = Sha256::new();
    for (rel_path, bytes) in files {
        h.update(rel_path.as_bytes());
        h.update([0]);
        h.update(&bytes);
        h.update([0xFF]);
    }
    Ok(format!("sha256:{:x}", h.finalize()))
}

fn record_skill_install_in_hub_lock(
    skills_dir: &Path,
    installed_name: &str,
    install_path: &Path,
    files: &[(String, Bytes)],
    provenance: &SkillInstallProvenance,
) -> Result<(), AgentError> {
    let mut lock = read_skills_hub_lock(skills_dir);
    let now = now_rfc3339();
    let install_path_rel = install_path
        .strip_prefix(skills_dir)
        .unwrap_or(install_path)
        .to_string_lossy()
        .replace('\\', "/");
    let content_hash = hash_installed_skill_dir(install_path)?;
    let files_rel: Vec<String> = files.iter().map(|(p, _)| p.clone()).collect();
    let entry = SkillHubInstalledEntry {
        name: installed_name.to_string(),
        source: provenance.source.clone(),
        identifier: provenance.identifier.clone(),
        trust_level: provenance.trust_level.clone(),
        scan_verdict: "clean".to_string(),
        content_hash,
        install_path: install_path_rel,
        files: files_rel,
        metadata: provenance.metadata.clone(),
        installed_at: now.clone(),
        updated_at: now,
    };
    lock.installed.retain(|item| item.name != installed_name);
    lock.installed.push(entry.clone());
    lock.installed.sort_by(|a, b| a.name.cmp(&b.name));
    write_skills_hub_lock(skills_dir, &lock)?;
    append_skills_hub_audit(skills_dir, "INSTALL", &entry)?;
    Ok(())
}

fn record_skill_uninstall_in_hub_lock(
    skills_dir: &Path,
    skill_name: &str,
) -> Result<Option<SkillHubInstalledEntry>, AgentError> {
    let mut lock = read_skills_hub_lock(skills_dir);
    let mut removed: Option<SkillHubInstalledEntry> = None;
    lock.installed.retain(|entry| {
        if entry.name == skill_name {
            removed = Some(entry.clone());
            false
        } else {
            true
        }
    });
    write_skills_hub_lock(skills_dir, &lock)?;
    if let Some(ref removed_entry) = removed {
        append_skills_hub_audit(skills_dir, "UNINSTALL", removed_entry)?;
    }
    Ok(removed)
}

fn skill_guard_scan_bundle(files: &[(String, Bytes)]) -> Result<(), AgentError> {
    let guard = hermes_skills::SkillGuard::default();
    for (rel_path, bytes) in files {
        // Skip binary files to avoid false positives from compressed payloads.
        let Ok(text) = std::str::from_utf8(bytes.as_ref()) else {
            continue;
        };
        let probe = hermes_core::types::Skill {
            name: rel_path.clone(),
            content: text.to_string(),
            category: Some("external".to_string()),
            description: None,
        };
        guard.scan_security_only(&probe).map_err(|e| {
            AgentError::Config(format!(
                "Security scan failed for skill bundle file '{}': {}",
                rel_path, e
            ))
        })?;
    }
    Ok(())
}

fn github_request(client: &reqwest::Client, url: &str, accept: &str) -> reqwest::RequestBuilder {
    let mut req = client
        .get(url)
        .header("Accept", accept)
        .header("User-Agent", "reformed-agent");
    if let Ok(token) = std::env::var("GITHUB_TOKEN")
        .or_else(|_| std::env::var("GH_TOKEN"))
        .map(|v| v.trim().to_string())
    {
        if !token.is_empty() {
            req = req.bearer_auth(token);
        }
    }
    req
}

async fn github_default_branch(client: &reqwest::Client, repo: &str) -> Result<String, AgentError> {
    github_default_branch_with_base(client, GITHUB_API_BASE, repo).await
}

async fn github_default_branch_with_base(
    client: &reqwest::Client,
    api_base: &str,
    repo: &str,
) -> Result<String, AgentError> {
    let url = format!("{}/repos/{}", api_base.trim_end_matches('/'), repo);
    let resp = github_request(client, &url, "application/vnd.github+json")
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| AgentError::Config(format!("GitHub request failed for {}: {}", repo, e)))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(AgentError::Config(format!(
            "GitHub repo lookup failed for {} ({}): {}",
            repo, status, body
        )));
    }
    let payload = resp
        .json::<GitHubRepoInfo>()
        .await
        .map_err(|e| AgentError::Config(format!("Invalid GitHub repo response: {}", e)))?;
    Ok(payload.default_branch)
}

async fn github_repo_tree(
    client: &reqwest::Client,
    repo: &str,
    branch: &str,
) -> Result<Vec<GitHubTreeEntry>, AgentError> {
    github_repo_tree_with_base(client, GITHUB_API_BASE, repo, branch).await
}

async fn github_repo_tree_with_base(
    client: &reqwest::Client,
    api_base: &str,
    repo: &str,
    branch: &str,
) -> Result<Vec<GitHubTreeEntry>, AgentError> {
    let encoded_branch = urlencoding::encode(branch);
    let url = format!(
        "{}/repos/{}/git/trees/{}?recursive=1",
        api_base.trim_end_matches('/'),
        repo,
        encoded_branch
    );
    let resp = github_request(client, &url, "application/vnd.github+json")
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| AgentError::Config(format!("GitHub tree request failed: {}", e)))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(AgentError::Config(format!(
            "GitHub tree lookup failed for {repo}@{branch} ({status}): {body}"
        )));
    }
    let payload = resp
        .json::<GitHubTreeResponse>()
        .await
        .map_err(|e| AgentError::Config(format!("Invalid GitHub tree response: {}", e)))?;
    Ok(payload.tree)
}

include!("command_catalog/skill_resolution.rs");

#[cfg(all(test, any(coverage, feature = "coverage-gen")))]
#[path = "command_catalog_coverage_gen.rs"]
mod coverage_gen_commands_command_catalog;
