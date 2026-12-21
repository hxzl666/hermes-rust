// Approval slash-command parsing (`/approve`, `/deny`) with official Hermes semantics.
//
// Official reference (read-only):
// - `official/gateway/slash_commands.py::_handle_approve_command` (lines 1418-1439)
// - `official/gateway/slash_commands.py::_handle_deny_command` (lines 1441-1467)
//
// Semantics:
// - `/approve [all] [session|always]` in any token order; `always` overrides `session`.
// - `/deny [all] [<reason>]` with optional reason truncated to 280 chars.
// - Fallback to DM allowlist user administration (`ApproveUser`/`DenyUser`) happens ONLY
//   when there is no pending command approval AND the argument is a single clear user-id token.

const MAX_DENY_REASON_CHARS: usize = 280;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ParsedApprovalCommand {
    Resolve {
        choice: hermes_tools::approval::ApprovalChoice,
        resolve_all: bool,
        reason: Option<String>,
    },
    /// Clear user-id argument with no pending approval: let the existing admin DM allowlist
    /// handler (`ApproveUser`/`DenyUser`) process it.
    FallbackDmUserAdmin(String),
}

pub(crate) fn split_approval_slash_invocation(raw: &str) -> Option<(&'static str, &str)> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let head = parts.next()?;
    let args = parts.next().map(str::trim).unwrap_or("");
    let cmd = head.split('@').next().unwrap_or(head);
    if cmd.eq_ignore_ascii_case("/approve") {
        Some(("/approve", args))
    } else if cmd.eq_ignore_ascii_case("/deny") {
        Some(("/deny", args))
    } else {
        None
    }
}

fn is_approval_keyword(token: &str) -> bool {
    matches!(
        token.to_ascii_lowercase().as_str(),
        "all" | "once" | "session" | "always"
    )
}

fn is_clear_dm_user_id_arg(raw_args: &str) -> bool {
    let trimmed = raw_args.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || trimmed.chars().any(char::is_whitespace)
        || is_approval_keyword(trimmed)
    {
        return false;
    }
    trimmed
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | '@' | ':'))
}

fn truncate_deny_reason(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bounded: String = trimmed.chars().take(MAX_DENY_REASON_CHARS).collect();
    let final_reason = bounded.trim().to_string();
    (!final_reason.is_empty()).then_some(final_reason)
}

pub(crate) fn parse_approval_command_text(
    raw_text: &str,
    has_pending_approval: bool,
) -> Option<ParsedApprovalCommand> {
    use hermes_tools::approval::ApprovalChoice;

    let (cmd, raw_args) = split_approval_slash_invocation(raw_text)?;
    let tokens: Vec<&str> = raw_args.split_whitespace().collect();

    if cmd == "/approve" {
        if tokens.is_empty() {
            return Some(ParsedApprovalCommand::Resolve {
                choice: ApprovalChoice::Once,
                resolve_all: false,
                reason: None,
            });
        }
        let all_keywords = tokens.iter().all(|tok| is_approval_keyword(tok));
        if !all_keywords && !has_pending_approval && is_clear_dm_user_id_arg(raw_args) {
            return Some(ParsedApprovalCommand::FallbackDmUserAdmin(
                raw_args.to_string(),
            ));
        }
        let resolve_all = tokens.iter().any(|tok| tok.eq_ignore_ascii_case("all"));
        let has_always = tokens.iter().any(|tok| tok.eq_ignore_ascii_case("always"));
        let has_session = tokens.iter().any(|tok| tok.eq_ignore_ascii_case("session"));
        let choice = if has_always {
            ApprovalChoice::Always
        } else if has_session {
            ApprovalChoice::Session
        } else {
            ApprovalChoice::Once
        };
        return Some(ParsedApprovalCommand::Resolve {
            choice,
            resolve_all,
            reason: None,
        });
    }

    // `/deny [all] [<reason>]`
    let resolve_all = tokens
        .first()
        .is_some_and(|tok| tok.eq_ignore_ascii_case("all"));
    if !has_pending_approval && !resolve_all && is_clear_dm_user_id_arg(raw_args) {
        return Some(ParsedApprovalCommand::FallbackDmUserAdmin(
            raw_args.to_string(),
        ));
    }
    let reason_slice = if resolve_all {
        raw_args.get(tokens[0].len()..).unwrap_or("").trim()
    } else {
        raw_args
    };
    Some(ParsedApprovalCommand::Resolve {
        choice: ApprovalChoice::Deny,
        resolve_all,
        reason: truncate_deny_reason(reason_slice),
    })
}
