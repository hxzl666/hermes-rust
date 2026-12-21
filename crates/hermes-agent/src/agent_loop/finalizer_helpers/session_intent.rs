/// Extract the last user and assistant content from a message slice for memory sync.
fn extract_last_user_assistant(messages: &[Message]) -> (String, String) {
    let user = latest_user_content(messages)
        .map(std::borrow::Cow::into_owned)
        .unwrap_or_default();
    let assistant = messages
        .iter()
        .rev()
        .find(|m| matches!(m.role, hermes_core::MessageRole::Assistant))
        .and_then(|m| m.content.clone())
        .unwrap_or_default();
    (user, assistant)
}

/// The latest user message's words. A message an ACP client sent with an
/// image holds its parts as prefixed JSON; only their text is the user's.
fn latest_user_content(messages: &[Message]) -> Option<std::borrow::Cow<'_, str>> {
    let content = messages
        .iter()
        .rev()
        .find(|m| matches!(m.role, hermes_core::MessageRole::User))
        .and_then(|m| m.content.as_deref())?;
    Some(match crate::provider::parse_acp_multimodal_parts(content) {
        Some(parts) => std::borrow::Cow::Owned(
            parts
                .iter()
                .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        None => std::borrow::Cow::Borrowed(content),
    })
}

fn extract_session_objective(messages: &[Message]) -> Option<String> {
    messages
        .iter()
        .find(|m| matches!(m.role, hermes_core::MessageRole::System))
        .and_then(|m| m.content.as_deref())
        .and_then(|content| content.strip_prefix(SESSION_OBJECTIVE_PREFIX))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn detect_repo_review_intent(messages: &[Message]) -> bool {
    let user = latest_user_content(messages)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let objective = extract_session_objective(messages)
        .unwrap_or_default()
        .to_ascii_lowercase();

    let combined = format!("{} {}", user, objective);
    let review_terms = [
        "repo",
        "repository",
        "codebase",
        "review",
        "audit",
        "inspect",
        "diagnose",
        "debug",
        "patch",
        "implement",
        "fix",
        "research",
        "analyze",
        "analysis",
        "assess",
        "report",
        "read-only",
        "readonly",
    ];
    let has_review_signal = review_terms.iter().any(|needle| combined.contains(needle));
    let has_path_signal =
        combined.contains('/') || combined.contains(".rs") || combined.contains(".py");
    has_review_signal && has_path_signal
}

fn detect_communication_intent(messages: &[Message]) -> bool {
    let text = latest_user_content(messages)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let comm_terms = [
        "telegram",
        "discord",
        "slack",
        "whatsapp",
        "signal",
        "notify",
        "notification",
        "send message",
        "message me",
        "dm",
    ];
    comm_terms.iter().any(|needle| text.contains(needle))
}

fn detect_tool_profile_escape_hatch(messages: &[Message]) -> bool {
    let text = latest_user_content(messages)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let escape_terms = [
        "allow all tools",
        "disable narrowing",
        "open tool profile",
        "no tool filtering",
        "bypass tool profile",
    ];
    escape_terms.iter().any(|needle| text.contains(needle))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RepoReviewToolProfileMode {
    Off,
    Balanced,
    Focus,
}

impl RepoReviewToolProfileMode {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "open" => Some(Self::Off),
            "balanced" | "default" => Some(Self::Balanced),
            "focus" | "strict" => Some(Self::Focus),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Balanced => "balanced",
            Self::Focus => "focus",
        }
    }
}

fn repo_review_tool_profile_mode() -> RepoReviewToolProfileMode {
    std::env::var("HERMES_REPO_REVIEW_TOOL_PROFILE_MODE")
        .ok()
        .as_deref()
        .and_then(RepoReviewToolProfileMode::parse)
        .unwrap_or(RepoReviewToolProfileMode::Balanced)
}

fn detect_exploratory_repo_research_intent(messages: &[Message]) -> bool {
    if !detect_repo_review_intent(messages) {
        return false;
    }
    let user = latest_user_content(messages)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let objective = extract_session_objective(messages)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let combined = format!("{} {}", user, objective);
    [
        "explore",
        "investigate",
        "understand",
        "diagnose",
        "audit",
        "research",
        "analyze",
        "analysis",
        "assess",
        "report",
        "read-only",
        "readonly",
        "deep",
        "root cause",
        "why",
    ]
    .iter()
    .any(|needle| combined.contains(needle))
}

fn exploratory_problem_solving_system_hint(messages: &[Message]) -> Option<String> {
    if !detect_exploratory_repo_research_intent(messages) {
        return None;
    }
    Some(
        "[SYSTEM] Exploratory problem-solving protocol active. \
1) Start by declaring workstreams (`workstream=<name>`) that cover the full problem surface. \
2) Run focused evidence collection per workstream (`file=...`, `cmd=...`) rather than repeated broad scans. \
3) After each evidence batch, update status per workstream (`complete|blocked|unproven`) and refine next probes. \
4) Do not finalize until high-leverage workstreams are either complete or explicitly blocked with concrete blockers and next actions. \
5) Final synthesis must include `REPO_RESEARCH_PLAN: complete` or `REPO_RESEARCH_PLAN: blocked`, plus `workstream=... status=... file=... cmd=...` evidence lines."
            .to_string(),
    )
}

fn detect_web_research_intent(messages: &[Message]) -> bool {
    let user = latest_user_content(messages)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let objective = extract_session_objective(messages)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let combined = format!("{} {}", user, objective);
    [
        "web search",
        "search the web",
        "across the web",
        "online research",
        "internet research",
        "browse",
        "browser",
        "cite urls",
        "cite concrete urls",
        "urls",
        "http",
    ]
    .iter()
    .any(|needle| combined.contains(needle))
}

fn web_research_system_hint(messages: &[Message], tool_schemas: &[ToolSchema]) -> Option<String> {
    if !detect_web_research_intent(messages) {
        return None;
    }
    let has_web_tool = tool_schemas
        .iter()
        .any(|t| matches!(t.name.as_str(), "web_search" | "web_extract" | "web_crawl"));
    let availability = if has_web_tool {
        "请先调用 `web_search`，根据返回的 `source_quality`/`source_quality_score` 优先筛选一手、官方文档、代码仓库或高价值社区来源，再用 `web_extract` 获取关键页面细节后再综合回答。"
    } else {
        "当前会话未提供网页检索工具，请直接说明该受阻原因，切勿编造来源。"
    };
    Some(format!(
        "[SYSTEM] 网页调研约束已生效。{availability} 最终回复要求：仅在网页工具调用成功后包含 `网页搜索：已使用`，引用来自网页工具结果的具体 http(s) URL，附带 `来源质量：一手=<n> 社区=<n> 二手=<n>`，并使用 `观察：` 与 `推测：` 区分已核实证据与推测。网页证据请使用 `url=<http(s) URL>` 或原始 URL，不要用本地 `file=` 替代网页来源。若所有网页工具调用均失败或无可用网页工具，请写 `网页搜索：未使用——原因：<具体原因>`。"
    ))
}

fn terminal_command_system_hint(tool_schemas: &[ToolSchema]) -> Option<&'static str> {
    if !tool_schemas.iter().any(|tool| tool.name == "terminal") {
        return None;
    }
    Some(
        "[SYSTEM] Terminal command contract: the `terminal` tool already executes commands through the configured shell. \
         Do not wrap commands in `bash -lc`, `sh -c`, or `zsh -c`; those shell-string wrappers require explicit approval. \
         Prefer direct commands and separate terminal calls for read-only probes.",
    )
}

fn detect_google_workspace_intent(messages: &[Message]) -> bool {
    let user = messages
        .iter()
        .filter(|message| matches!(message.role, MessageRole::User))
        .filter_map(|message| message.content.as_deref())
        .collect::<Vec<_>>()
        .join("\n")
        .to_ascii_lowercase();
    let objective = extract_session_objective(messages)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let combined = format!("{} {}", user, objective);
    combined.contains("gmail")
        || combined.contains("google workspace")
        || combined.contains("google cli")
        || combined.contains("@gmail.com")
        || (combined.contains("google") && combined.contains("email"))
}

fn history_includes_google_workspace_skill(messages: &[Message]) -> bool {
    messages.iter().any(|m| {
        matches!(m.role, MessageRole::Tool)
            && m.name.as_deref() == Some("skill_view")
            && m.content
                .as_deref()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .contains("google workspace")
    })
}

fn history_includes_google_workspace_setup_probe(messages: &[Message]) -> bool {
    let command_seen = messages.iter().any(|m| {
        if !matches!(m.role, MessageRole::Assistant) {
            return false;
        }
        m.tool_calls.as_ref().is_some_and(|calls| {
            calls.iter().any(|call| {
                call.function.name == "terminal" && {
                    let args = call.function.arguments.to_ascii_lowercase();
                    args.contains("google-workspace")
                        && (args.contains("setup.py") || args.contains("google_api.py"))
                }
            })
        })
    });
    if !command_seen {
        return false;
    }
    messages.iter().any(|m| {
        if !matches!(m.role, MessageRole::Tool) || m.name.as_deref() != Some("terminal") {
            return false;
        }
        let content = m
            .content
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        content.contains("google_token.json")
            || content.contains("authenticated")
            || content.contains("not_authenticated")
            || content.contains("no token")
            || content.contains("google_client_secret.json")
            || content.contains("no such file")
            || content.contains("error")
    })
}

fn history_includes_google_workspace_auth_blocker(messages: &[Message]) -> bool {
    messages.iter().any(|m| {
        if !matches!(m.role, MessageRole::Tool) || m.name.as_deref() != Some("terminal") {
            return false;
        }
        let content = m
            .content
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        content.contains("not_authenticated")
            || content.contains("not authenticated")
            || content.contains("no token at")
            || content.contains("run the setup script first")
    })
}

fn history_includes_gmail_api_probe(messages: &[Message]) -> bool {
    let command_seen = messages.iter().any(|m| {
        if !matches!(m.role, MessageRole::Assistant) {
            return false;
        }
        m.tool_calls.as_ref().is_some_and(|calls| {
            calls.iter().any(|call| {
                call.function.name == "terminal" && {
                    let args = call.function.arguments.to_ascii_lowercase();
                    args.contains("google_api.py") && args.contains("gmail")
                }
            })
        })
    });
    if !command_seen {
        return false;
    }
    messages.iter().any(|m| {
        if !matches!(m.role, MessageRole::Tool) || m.name.as_deref() != Some("terminal") {
            return false;
        }
        let content = m
            .content
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        !content.contains("not_authenticated")
            && !content.contains("not authenticated")
            && !content.contains("run the setup script first")
            && (content.contains("\"id\"")
                || content.contains("\"messages\"")
                || content.contains("\"subject\"")
                || content.contains("\"snippet\"")
                || content.contains("\"body\""))
    })
}
