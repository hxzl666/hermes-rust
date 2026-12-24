//! Budget enforcement for tool results.
//!
//! Ensures that tool output doesn't overwhelm the context window by
//! truncating individual results and enforcing aggregate size limits.

use hermes_core::{BudgetConfig, ToolResult};

/// Truncate a single result string to a UTF-8 boundary within `max_chars` bytes.
///
/// If the content exceeds `max_chars`, it is truncated and a sentinel
/// message is appended indicating how many characters were removed.
pub fn truncate_result(content: &str, max_chars: usize) -> String {
    if content.len() <= max_chars {
        return content.to_string();
    }
    // Limits are in bytes; cut on a character boundary, as a cut inside a
    // multi-byte character panics.
    let cut = content.floor_char_boundary(max_chars);
    let truncated = &content[..cut];
    let removed = content[cut..].chars().count();
    format!("{truncated}\n\n[... truncated {removed} characters ...]")
}

/// Enforce budget on a batch of tool results.
///
/// - Each result is individually truncated to `budget.max_result_size_chars`.
/// - If the aggregate size exceeds `budget.max_aggregate_chars`, results are
///   further truncated proportionally until the total fits.
///
/// Each result is then handed to the file tools as the model of session
/// `session_id` will see it, so a file read counts only if it survived these
/// cuts whole.
pub fn enforce_budget(results: &mut [ToolResult], budget: &BudgetConfig, session_id: Option<&str>) {
    cut_to_budget(results, budget);
    for result in results.iter() {
        hermes_core::file_edit::settle_view(session_id, &result.tool_call_id, &result.content);
    }
}

fn spill_result(content: &str, tool_call_id: &str, preview_chars: usize) -> String {
    if content.contains("<persisted-output>") {
        return content.to_string();
    }
    let dir = std::env::var_os("HERMES_TOOL_RESULT_STORAGE_DIR")
        .map(std::path::PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp/hermes-results"));
    let stem: String = tool_call_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stem = stem.trim_matches(['.', '_']);
    let path = dir.join(format!(
        "{}.txt",
        if stem.is_empty() { "tool_result" } else { stem }
    ));
    let written = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, content));
    if written.is_err() {
        return format!("{content}\n\n[Full output could not be saved to disk; retained inline.]");
    }
    let total = content.chars().count();
    let head_n = preview_chars * 3 / 4;
    let tail_n = preview_chars - head_n;
    let head: String = content.chars().take(head_n).collect();
    let tail: String = content.chars().skip(total.saturating_sub(tail_n)).collect();
    let omitted = total.saturating_sub(head_n + tail_n);
    format!("<persisted-output>\nThis tool result was too large ({total} characters).\nFull output saved to: {}\nUse the read_file tool with offset and limit to access specific sections of this output.\n\nPreview (head {head_n} + tail {tail_n} chars, {omitted} omitted):\n{head}\n...[{omitted} characters omitted; full output in file above]...\n{tail}\n</persisted-output>", path.display())
}

fn preview_for(max_chars: usize) -> usize {
    max_chars.saturating_sub(400).min(2_000)
}

fn cut_to_budget(results: &mut [ToolResult], budget: &BudgetConfig) {
    // Lossless: oversized results spill to disk with a head+tail preview
    // and a path, instead of hard truncation that drops content forever.
    for result in results.iter_mut() {
        if result.content.chars().count() > budget.max_result_size_chars {
            result.content = spill_result(
                &result.content,
                &result.tool_call_id,
                preview_for(budget.max_result_size_chars),
            );
        }
    }
    loop {
        let total: usize = results.iter().map(|r| r.content.chars().count()).sum();
        if total <= budget.max_aggregate_chars {
            return;
        }
        let Some((idx, _)) = results
            .iter()
            .enumerate()
            .filter(|(_, r)| !r.content.contains("<persisted-output>"))
            .max_by_key(|(_, r)| r.content.chars().count())
        else {
            return;
        };
        let share = (budget.max_aggregate_chars / results.len().max(1)).max(500);
        let before = results[idx].content.clone();
        let id = results[idx].tool_call_id.clone();
        results[idx].content = spill_result(&before, &id, preview_for(share));
        if results[idx].content == before {
            return;
        }
    }
}

/// Check whether the aggregate size of tool results is within budget.
///
/// Returns `true` if the total character count of all results does not
/// exceed `max_aggregate`.
pub fn check_aggregate_budget(results: &[ToolResult], max_aggregate: usize) -> bool {
    let total: usize = results.iter().map(|r| r.content.len()).sum();
    total <= max_aggregate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforce_budget_hands_the_file_tools_each_result_as_cut() {
        static SEEN: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());
        fn record(session_id: Option<&str>, call_id: &str, shown: &str) {
            // Other tests in this binary settle too; keep only this test's session.
            if session_id == Some("budget-session") {
                SEEN.lock()
                    .unwrap()
                    .push((call_id.to_string(), shown.to_string()));
            }
        }
        hermes_core::file_edit::set_view_settler(record);
        let budget = BudgetConfig {
            max_result_size_chars: 10,
            ..BudgetConfig::default()
        };
        let mut results = vec![
            ToolResult::ok("budget-call-a", "short"),
            ToolResult::ok("budget-call-b", "a".repeat(50)),
        ];
        enforce_budget(&mut results, &budget, Some("budget-session"));
        let seen: Vec<(String, String)> = SEEN
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, _)| id.starts_with("budget-call-"))
            .cloned()
            .collect();
        assert_eq!(
            seen,
            vec![
                ("budget-call-a".to_string(), "short".to_string()),
                ("budget-call-b".to_string(), results[1].content.clone()),
            ]
        );
        assert!(results[1].content.contains("<persisted-output>"));
    }

    #[test]
    fn test_truncate_result_under_limit() {
        let content = "hello world";
        let truncated = truncate_result(content, 100);
        assert_eq!(truncated, "hello world");
    }

    #[test]
    fn test_truncate_result_over_limit() {
        let content = "a".repeat(200);
        let truncated = truncate_result(&content, 100);
        assert_eq!(
            truncated,
            format!("{}\n\n[... truncated 100 characters ...]", "a".repeat(100))
        );
    }

    #[test]
    fn truncate_result_cuts_multi_byte_text_on_a_character_boundary() {
        // 'é' is 2 bytes, so a 5-byte limit falls inside the third one.
        let content = "é".repeat(10);
        let truncated = truncate_result(&content, 5);
        assert!(truncated.starts_with("éé\n"), "{truncated}");
        assert!(truncated.contains("[... truncated 8 characters ...]"));
    }

    #[test]
    fn enforce_budget_handles_multi_byte_results() {
        let mut results = vec![ToolResult {
            tool_call_id: "1".into(),
            content: "日本語".repeat(500),
            is_error: false,
        }];
        let budget = BudgetConfig {
            max_result_size_chars: 1_001,
            max_aggregate_chars: 401,
        };
        enforce_budget(&mut results, &budget, None);
        assert!(results[0].content.starts_with('日'));
        assert!(results[0].content.contains("<persisted-output>"));
    }

    #[test]
    fn test_enforce_budget_per_result() {
        let mut results = vec![
            ToolResult::ok("1", "x".repeat(500)),
            ToolResult::ok("2", "y".repeat(200)),
        ];
        let budget = BudgetConfig {
            max_result_size_chars: 300,
            max_aggregate_chars: 1_000_000,
        };
        enforce_budget(&mut results, &budget, None);
        assert!(results[0].content.contains("<persisted-output>"));
        assert_eq!(results[1].content.len(), 200);
    }

    #[test]
    fn test_check_aggregate_budget_pass() {
        let results = vec![ToolResult::ok("1", "hello"), ToolResult::ok("2", "world")];
        assert!(check_aggregate_budget(&results, 100));
    }

    #[test]
    fn test_check_aggregate_budget_fail() {
        let results = vec![ToolResult::ok("1", "x".repeat(500))];
        assert!(!check_aggregate_budget(&results, 100));
    }
}
