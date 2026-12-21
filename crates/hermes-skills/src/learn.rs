// NOTICE: `/learn` draft -> pending-review -> exact-revision approval design
// adapted from Mercury (itsflownium/mercury-hermes-rust-rewrite, MIT,
// crates/gateway/src/skill_commands.rs & crates/gateway/src/skill_reviews.rs).
// Implemented from scratch on Reformed Agent's handle-contained SkillProposalStore.

//! `/learn` skill-drafting helpers that stage reviewable proposals outside live discovery.
//!
//! Drafting never mutates live skills under `<skills_root>`. A drafted skill only enters
//! active discovery after an authorized operator reviews the diff/content and approves
//! the exact `revision_sha256` via [`SkillProposalStore::approve_proposal_by_revision`].

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use hermes_core::types::Skill;
use sha2::{Digest, Sha256};

use crate::guard::{SkillGuard, MAX_SINGLE_SKILL_FILE_BYTES};

use super::fs_ops::read_optional_bounded_utf8_at;
use super::review::{ProposalDetail, DEFAULT_PROPOSAL_DIFF_MAX_BYTES};
use super::types::{validate_id, ProposalError};
use super::SkillProposalStore;

/// Maximum input byte length accepted by `/learn` drafting.
pub const MAX_LEARN_INPUT_BYTES: usize = 32 * 1024;

static LEARN_PROPOSAL_SEQ: AtomicU64 = AtomicU64::new(1);

/// Parsed `/learn` draft input (`[--skill <name>] <description>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearnDraftInput {
    pub target_skill_id: Option<String>,
    pub description: String,
}

/// Parses `/learn` drafting arguments (`[--skill <name>] <description>`).
pub fn parse_learn_draft_args(raw: &str) -> Result<LearnDraftInput, ProposalError> {
    if raw.contains('\0') {
        return Err(ProposalError::InvalidIdentifier(
            "技能经验描述不能包含空字符（NUL）".into(),
        ));
    }
    if raw.len() > MAX_LEARN_INPUT_BYTES {
        return Err(ProposalError::BudgetExceeded(
            "技能经验描述超出 32 KiB 长度限制，请精简后再试".into(),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ProposalError::InvalidIdentifier(
            "请提供要学习的经验或行为描述".into(),
        ));
    }
    if let Some(rest) = trimmed
        .strip_prefix("--skill")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        let rest = rest.trim_start();
        let mut parts = rest.splitn(2, char::is_whitespace);
        let raw_target = parts.next().unwrap_or_default().trim();
        let desc = parts.next().unwrap_or_default().trim();
        if raw_target.is_empty() || desc.is_empty() {
            return Err(ProposalError::InvalidIdentifier(
                "用法：/learn --skill <技能名> <经验描述>".into(),
            ));
        }
        let target_skill_id = normalize_explicit_skill_id(raw_target)?;
        return Ok(LearnDraftInput {
            target_skill_id: Some(target_skill_id),
            description: desc.to_owned(),
        });
    }
    Ok(LearnDraftInput {
        target_skill_id: None,
        description: trimmed.to_owned(),
    })
}

fn normalize_explicit_skill_id(raw: &str) -> Result<String, ProposalError> {
    let lower = raw.trim().to_ascii_lowercase().replace('_', "-");
    validate_id(&lower)
}

fn short_sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"hermes.learn.slug.v1\0");
    hasher.update(input.as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    digest[..8].to_owned()
}

/// Derives a valid canonical skill identifier (`<= 64` ASCII chars, lowercase hyphenated).
///
/// Explicit targets are validated strictly; implicit targets extract ASCII tokens from
/// `description` and fall back to `learned-skill-<hash>` for Chinese-only descriptions.
pub fn derive_learn_skill_id(
    description: &str,
    explicit_target: Option<&str>,
) -> Result<String, ProposalError> {
    if let Some(target) = explicit_target.map(str::trim).filter(|s| !s.is_empty()) {
        return normalize_explicit_skill_id(target);
    }
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in description.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !slug.is_empty() && !last_dash {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 40 {
            break;
        }
    }
    let cleaned = slug.trim_matches('-');
    let candidate = if cleaned.len() >= 3 && cleaned.chars().any(|c| c.is_ascii_alphabetic()) {
        format!("learned-{cleaned}")
    } else {
        format!("learned-skill-{}", short_sha256_hex(description))
    };
    let bounded: String = candidate.chars().take(60).collect();
    validate_id(bounded.trim_matches('-'))
}

fn compact_frontmatter_summary(description: &str) -> String {
    let single_line = description
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = String::new();
    for ch in single_line.chars().take(54) {
        if ch == '"' || ch == '\\' {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        "用户通过 /learn 起草的可复用工作流技能。".to_owned()
    } else if trimmed.ends_with(['。', '.', '!', '！']) {
        trimmed.to_owned()
    } else {
        format!("{trimmed}。")
    }
}

/// Renders a clean `SKILL.md` draft from `description`, either creating a new skill
/// document or appending a learned lesson to `existing_content`.
#[must_use]
pub fn render_learn_skill_markdown(
    skill_id: &str,
    description: &str,
    existing_content: Option<&str>,
) -> String {
    let clean_desc = description.trim();
    if let Some(existing) = existing_content.filter(|s| !s.trim().is_empty()) {
        let mut out = existing.trim_end().to_owned();
        out.push_str("\n\n## 新增学习条目\n\n");
        out.push_str(clean_desc);
        out.push('\n');
        return out;
    }

    let summary = compact_frontmatter_summary(clean_desc);
    format!(
        "---\n\
name: {skill_id}\n\
description: \"{summary}\"\n\
version: 0.1.0\n\
author:\n\
  - Operator\n\
  - Hermes Agent\n\
metadata:\n\
  hermes:\n\
    tags:\n\
      - Learned\n\
      - Workflow\n\
---\n\n\
# {skill_id}\n\n\
该技能由 `/learn` 起草，用于在后续任务中复用以下经验规范。\n\n\
## 适用场景\n\n\
当对话或任务涉及以下目标、约束或流程时遵循本技能。\n\n\
## 执行规范\n\n\
{clean_desc}\n\n\
## 验证方式\n\n\
在完成相关变更后核对上述规范均已满足，再汇报最终结果。\n"
    )
}

fn generate_learn_proposal_id(skill_id: &str, description: &str) -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = LEARN_PROPOSAL_SEQ.fetch_add(1, Ordering::Relaxed);
    let hash = short_sha256_hex(&format!("{skill_id}:{millis}:{seq}:{description}"));
    format!("learn-{millis}-{seq}-{hash}")
}

impl SkillProposalStore {
    /// Drafts a `/learn` skill proposal into the pending-review staging store (never active).
    ///
    /// Runs `SkillGuard` security validation before staging so obviously unsafe proposals fail
    /// closed immediately, and returns the exact-revision [`ProposalDetail`] for user review.
    pub fn draft_learn_proposal(
        &self,
        description: &str,
        explicit_target: Option<&str>,
    ) -> Result<ProposalDetail, ProposalError> {
        let trimmed = description.trim();
        if trimmed.is_empty() {
            return Err(ProposalError::InvalidIdentifier(
                "请提供要学习的经验或行为描述".into(),
            ));
        }
        if trimmed.contains('\0') {
            return Err(ProposalError::InvalidIdentifier(
                "技能经验描述不能包含空字符（NUL）".into(),
            ));
        }
        if trimmed.len() > MAX_LEARN_INPUT_BYTES {
            return Err(ProposalError::BudgetExceeded(
                "技能经验描述超出 32 KiB 长度限制，请精简后再试".into(),
            ));
        }

        let target_skill_id = derive_learn_skill_id(trimmed, explicit_target)?;
        let existing = read_optional_bounded_utf8_at(
            &self.skills_root_dir,
            &[&target_skill_id, "SKILL.md"],
            MAX_SINGLE_SKILL_FILE_BYTES,
        )?;
        let proposed_content =
            render_learn_skill_markdown(&target_skill_id, trimmed, existing.as_deref());

        let candidate = Skill {
            name: target_skill_id.clone(),
            content: proposed_content.clone(),
            category: None,
            description: None,
        };
        SkillGuard::for_loaded_skills()
            .scan_security_only(&candidate)
            .map_err(|e| ProposalError::GuardRejected(e.to_string()))?;

        let proposal_id = generate_learn_proposal_id(&target_skill_id, trimmed);
        self.stage_proposal(&proposal_id, &target_skill_id, &proposed_content)?;
        self.get_pending(&proposal_id, None, DEFAULT_PROPOSAL_DIFF_MAX_BYTES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_learn_draft_args_supports_plain_and_targeted_inputs() {
        let plain = parse_learn_draft_args("发布前先运行 cargo fmt").unwrap();
        assert_eq!(plain.target_skill_id, None);
        assert_eq!(plain.description, "发布前先运行 cargo fmt");

        let targeted = parse_learn_draft_args("--skill release_check 发布前运行定向测试").unwrap();
        assert_eq!(targeted.target_skill_id.as_deref(), Some("release-check"));
        assert_eq!(targeted.description, "发布前运行定向测试");

        assert!(parse_learn_draft_args("   ").is_err());
        assert!(parse_learn_draft_args("--skill only-name").is_err());
        assert!(parse_learn_draft_args("bad\0input").is_err());
    }

    #[test]
    fn draft_learn_proposal_stages_outside_live_skills_until_approved() {
        let dir = tempfile::tempdir().unwrap();
        let skills_root = dir.path().join("skills");
        let staging_root = dir.path().join("skill-proposals");
        let store = SkillProposalStore::new(skills_root.clone(), staging_root).unwrap();

        let detail = store
            .draft_learn_proposal("发布前先运行 cargo fmt 与定向测试", Some("release-gate"))
            .unwrap();
        assert_eq!(detail.summary.target_skill_id, "release-gate");
        assert!(detail.summary.original_sha256.is_none());
        assert!(detail.unified_diff.contains("+name: release-gate"));
        assert!(detail.unified_diff.contains("cargo fmt"));

        // Must NOT be active before approval.
        assert!(!skills_root.join("release-gate").join("SKILL.md").exists());

        // Exact revision approval promotes to live skills.
        let promoted = store
            .approve_proposal_by_revision(
                &detail.summary.proposal_id,
                &detail.summary.revision_sha256,
            )
            .unwrap();
        assert_eq!(promoted.target_skill_id, "release-gate");
        let live =
            std::fs::read_to_string(skills_root.join("release-gate").join("SKILL.md")).unwrap();
        assert!(live.contains("cargo fmt"));

        // Drafting an update against existing skill produces incremental diff and waits for review.
        let update = store
            .draft_learn_proposal("同时记录准确测试计数", Some("release-gate"))
            .unwrap();
        assert!(update.summary.original_sha256.is_some());
        assert!(update.unified_diff.contains("+## 新增学习条目"));
        assert!(update.unified_diff.contains("+同时记录准确测试计数"));

        // Rejecting discards update without touching active skill.
        store
            .reject_proposal_checked(&update.summary.proposal_id, &update.summary.revision_sha256)
            .unwrap();
        let live_after =
            std::fs::read_to_string(skills_root.join("release-gate").join("SKILL.md")).unwrap();
        assert!(!live_after.contains("同时记录准确测试计数"));
    }
}
