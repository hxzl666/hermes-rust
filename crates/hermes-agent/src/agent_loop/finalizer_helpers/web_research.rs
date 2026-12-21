fn history_includes_web_tool(messages: &[Message]) -> bool {
    messages.iter().any(|m| {
        if !matches!(m.role, MessageRole::Tool) {
            return false;
        }
        m.name
            .as_deref()
            .is_some_and(|name| matches!(name, "web_search" | "web_extract" | "web_crawl"))
    })
}

fn history_includes_web_extract_or_crawl(messages: &[Message]) -> bool {
    messages.iter().any(|m| {
        if !matches!(m.role, MessageRole::Tool) {
            return false;
        }
        m.name
            .as_deref()
            .is_some_and(|name| matches!(name, "web_extract" | "web_crawl"))
    })
}

fn count_http_urls(text: &str) -> usize {
    const CJK_DELIMS: &[char] = &[
        '（', '）', '“', '”', '《', '》', '，', '。', '；', '：', '、', '【', '】', '「', '」',
    ];
    text.split(|ch: char| ch.is_whitespace() || CJK_DELIMS.contains(&ch))
        .filter_map(|token| {
            let trimmed = token
                .trim_start_matches(['(', '[', '<', '`', '"', '\''])
                .trim_end_matches([',', '.', ')', ']', '>', ';', '`', '"', '\'']);
            let url = trimmed
                .strip_prefix("url=")
                .or_else(|| trimmed.strip_prefix("URL="))
                .unwrap_or(trimmed);
            (url.starts_with("http://") || url.starts_with("https://")).then_some(url)
        })
        .collect::<HashSet<_>>()
        .len()
}

fn parse_source_quality_counts(text: &str) -> Option<(u32, u32, u32)> {
    fn marker_count(tail: &str, marker: &str) -> u32 {
        tail.split(marker)
            .nth(1)
            .and_then(|rest| {
                rest.trim_start_matches([' ', ':', '：', '='])
                    .chars()
                    .take_while(|ch| ch.is_ascii_digit())
                    .collect::<String>()
                    .parse::<u32>()
                    .ok()
            })
            .unwrap_or(0)
    }

    if let Some(idx) = text.find("来源质量") {
        let tail = &text[idx..];
        return Some((
            marker_count(tail, "一手"),
            marker_count(tail, "社区"),
            marker_count(tail, "二手"),
        ));
    }

    let lower = text.to_ascii_lowercase();
    let idx = lower.find("source_quality")?;
    let tail = &lower[idx..];
    Some((
        marker_count(tail, "primary"),
        marker_count(tail, "community"),
        marker_count(tail, "secondary"),
    ))
}

fn has_sufficient_source_quality(text: &str) -> bool {
    let Some((primary, community, secondary)) = parse_source_quality_counts(text) else {
        return false;
    };
    primary > 0 || community >= 2 || (primary + community + secondary >= 3 && community > 0)
}

fn web_research_retry_prompt() -> &'static str {
    "[SYSTEM] 网页调研约束未满足。当前请求明确需要联网调研。\n\
     请立即按以下要求重新回复：\n\
     - 回答前先调用 `web_search` 进行有针对性的检索\n\
     - 根据返回的 `source_quality`/`source_quality_score` 元数据优先选择高质量来源\n\
     - 对至少一个高价值一手、官方文档、代码仓库或专业社区来源调用 `web_extract` 或 `web_crawl`\n\
     - 网页工具调用成功后，最终回复必须包含 `网页搜索：已使用`\n\
     - 引用至少两条来自网页工具结果的具体 http(s) URL\n\
     - 包含 `来源质量：一手=<n> 社区=<n> 二手=<n>`，优先采用一手与社区来源而非泛泛的二手摘要\n\
     - 每条网页发现附带 `url=<http(s) URL>` 或原始 URL，不要用本地 `file=` 替代\n\
     - 使用 `观察：` 与 `推测：` 区分已核实证据与推测\n\
     若网页工具不可用或调用报错，最终回复必须包含 `网页搜索：未使用——原因：<具体原因>` 并写明实际工具报错。"
}

fn matches_zh_web_search_status(text: &str, expected: &str) -> bool {
    let mut rest = text;
    while let Some(idx) = rest.find("网页搜索") {
        let after = &rest[idx + "网页搜索".len()..];
        let after = after.trim_start_matches([' ', '\t']);
        if let Some(after_colon) = after.strip_prefix('：').or_else(|| after.strip_prefix(':')) {
            if after_colon.trim_start_matches([' ', '\t']).starts_with(expected) {
                return true;
            }
        }
        rest = after;
    }
    false
}

fn finalizer_web_research_requires_retry(
    messages: &[Message],
    assistant_text: &str,
    retry_count: u32,
) -> bool {
    if retry_count >= FINALIZER_WEB_RESEARCH_MAX_RETRIES || !detect_web_research_intent(messages) {
        return false;
    }
    let lower = assistant_text.to_ascii_lowercase();
    let has_success_line = matches_zh_web_search_status(assistant_text, "已使用")
        || lower.contains("web_search_used: yes")
        || lower.contains("web_search_used=yes");
    let has_blocked_line = matches_zh_web_search_status(assistant_text, "未使用")
        || lower.contains("web_search_used: no")
        || lower.contains("web_search_used=no");
    let has_blocker_reason = assistant_text.lines().any(|line| {
        let line_lower = line.to_ascii_lowercase();
        let is_blocked_line = matches_zh_web_search_status(line, "未使用")
            || line_lower.contains("web_search_used: no")
            || line_lower.contains("web_search_used=no");
        if is_blocked_line {
            if let Some(after_reason) = line
                .split_once("原因：")
                .or_else(|| line.split_once("原因:"))
                .map(|(_, tail)| tail.trim())
            {
                if !after_reason.is_empty() {
                    return true;
                }
            }
            return line.contains("受阻")
                || line.contains("阻塞")
                || line.contains("不可用")
                || line.contains("失败")
                || line.contains("错误")
                || line_lower.contains("blocked")
                || line_lower.contains("blocker")
                || line_lower.contains("error")
                || line_lower.contains("reason");
        }
        line.contains("受阻：")
            || line.contains("受阻:")
            || line_lower.contains("blocked:")
            || line_lower.contains("blocker:")
    });
    if has_blocked_line && has_blocker_reason {
        return false;
    }
    !(history_includes_web_tool(messages)
        && history_includes_web_extract_or_crawl(messages)
        && has_success_line
        && count_http_urls(assistant_text) >= 2
        && has_sufficient_source_quality(assistant_text))
}
