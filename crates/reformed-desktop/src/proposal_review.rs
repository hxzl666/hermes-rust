// NOTICE: "Waiting for your review" pending-skill shelf, action badges, and
// direct /learn skill drafting card design adapted from Mercury
// (itsflownium/mercury-hermes-rust-rewrite, MIT, crates/desktop/src/capabilities/review.rs).
// Implemented from scratch on Reformed Desktop's plain-text, exact-revision ProposalStore UI.

//! Plain-text skill proposal review panel for Reformed Desktop (PR M2 + Mercury-inspired /learn review).
//!
//! Diffs are rendered strictly as literal plain text (no Markdown or HTML interpretation) so
//! untrusted proposal text can never spoof controls or inject markup.

use eframe::egui::{self, RichText, Theme, Ui};

use crate::i18n::{t, TextKey};
use crate::palette;

/// Metadata summary for one pending skill proposal (mirrors `skills.proposals.list`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalSummaryItem {
    pub proposal_id: String,
    pub target_skill_id: String,
    pub revision_sha256: String,
    pub original_sha256: Option<String>,
    pub proposed_sha256: String,
}

/// Selected proposal detail with byte-capped plain-text unified diff (mirrors `skills.proposals.get`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalDetailView {
    pub summary: ProposalSummaryItem,
    pub unified_diff: String,
    pub truncated: bool,
    pub next_offset: Option<usize>,
}

/// View state for the skill proposal review panel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProposalReviewState {
    pub items: Vec<ProposalSummaryItem>,
    pub next_cursor: Option<String>,
    pub selected: Option<ProposalDetailView>,
    pub busy: bool,
    pub last_error: Option<String>,
}

/// Interactive `/learn` skill-drafting form state shown on the Skills / Proposals page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LearnDraftState {
    pub description: String,
    pub target_skill: String,
    pub last_notice: Option<String>,
}

impl ProposalReviewState {
    /// Appends a diff continuation chunk only if the currently selected proposal still matches
    /// `revision_sha256`, ignoring late chunks from an older selection.
    pub fn append_diff_chunk(
        &mut self,
        revision_sha256: &str,
        chunk: &str,
        truncated: bool,
        next_offset: Option<usize>,
    ) -> bool {
        let Some(selected) = self.selected.as_mut() else {
            return false;
        };
        if selected.summary.revision_sha256 != revision_sha256 {
            return false;
        }
        selected.unified_diff.push_str(chunk);
        selected.truncated = truncated;
        selected.next_offset = next_offset;
        true
    }
}

/// Escapes invisible/bidi control characters and Unicode line/paragraph separators (U+2028/U+2029)
/// so untrusted proposal diffs and error strings render strictly as visible plain text.
#[must_use]
pub fn sanitize_plain_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let unsafe_ch = (ch.is_control() && ch != '\n' && ch != '\t')
            || matches!(
                ch,
                '\u{00AD}'
                    | '\u{034F}'
                    | '\u{061C}'
                    | '\u{180E}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{2028}'
                    | '\u{2029}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2060}'..='\u{2069}'
                    | '\u{FEFF}'
            );
        if unsafe_ch {
            out.push_str(&format!("\\u{{{:04x}}}", ch as u32));
        } else {
            out.push(ch);
        }
    }
    out
}

/// User action emitted by [`show_proposal_review_panel`] or [`show_learn_draft_card`];
/// executed off-paint by the bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProposalReviewAction {
    Select {
        proposal_id: String,
        revision_sha256: String,
    },
    LoadMore {
        cursor: String,
    },
    LoadMoreDiff {
        proposal_id: String,
        revision_sha256: String,
        offset: usize,
    },
    Approve {
        proposal_id: String,
        revision_sha256: String,
    },
    Reject {
        proposal_id: String,
        revision_sha256: String,
    },
    DraftLearn {
        description: String,
        target_skill: Option<String>,
    },
}

fn current_roles(ui: &Ui) -> palette::Roles {
    match ui.ctx().theme() {
        Theme::Dark => palette::DARK,
        Theme::Light => palette::LIGHT,
    }
}

/// Counts added (`+`) and removed (`-`) content lines in a unified diff, skipping file headers.
fn diff_line_stats(diff: &str) -> (usize, usize) {
    let mut added = 0usize;
    let mut removed = 0usize;
    for line in diff.lines() {
        if line.starts_with("+++") || line.starts_with("---") {
            continue;
        }
        if line.starts_with('+') {
            added += 1;
        } else if line.starts_with('-') {
            removed += 1;
        }
    }
    (added, removed)
}

/// Renders the plain-text skill proposal review panel and returns at most one emitted action.
pub fn show_proposal_review_panel(
    ui: &mut Ui,
    state: &ProposalReviewState,
) -> Option<ProposalReviewAction> {
    let roles = current_roles(ui);
    let mut action = None;
    ui.heading(t(TextKey::ProposalsHeading));

    if let Some(err) = &state.last_error {
        let safe_err = sanitize_plain_text(err);
        egui::Frame::new()
            .fill(roles.surface_accent_shelf(palette::CRIMSON))
            .stroke(egui::Stroke::new(1.5, palette::DECISION_RED))
            .corner_radius(6.0)
            .inner_margin(egui::Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.label(crate::tr_fmt!(
                    "提案错误：{safe_err}",
                    "提案錯誤：{safe_err}"
                ));
            });
    }

    if state.items.is_empty() {
        egui::Frame::new()
            .fill(roles.surface_card())
            .stroke(egui::Stroke::new(1.0, roles.frame))
            .corner_radius(8.0)
            .inner_margin(egui::Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(t(TextKey::ProposalsEmptyTitle)).strong());
                ui.add_space(2.0);
                ui.label(RichText::new(t(TextKey::ProposalsEmptyHint)).small());
            });
        return None;
    }

    // Mercury-inspired "Waiting for your review" pending-proposals shelf.
    egui::Frame::new()
        .fill(roles.surface_accent_shelf(palette::TYRIAN_PURPLE))
        .stroke(egui::Stroke::new(1.0, roles.frame))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(t(TextKey::ProposalsShelfTitle))
                        .strong()
                        .size(14.5),
                );
                let count = state.items.len();
                egui::Frame::new()
                    .fill(palette::TYRIAN_PURPLE)
                    .corner_radius(4.0)
                    .inner_margin(egui::Margin::symmetric(6, 1))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(crate::tr_fmt!("{count} 项待审阅", "{count} 項待審閱"))
                                .color(palette::PLATINUM)
                                .small()
                                .strong(),
                        );
                    });
            });
            ui.label(RichText::new(t(TextKey::ProposalsShelfSubtitle)).small());
            ui.add_space(4.0);
            ui.label(
                RichText::new(t(TextKey::ProposalsListLabel))
                    .small()
                    .strong(),
            );
            ui.horizontal_wrapped(|ui| {
                for item in &state.items {
                    let kind_badge = if item.original_sha256.is_none() {
                        t(TextKey::ProposalStatusNewSkill)
                    } else {
                        t(TextKey::ProposalStatusUpdateSkill)
                    };
                    let label = format!("{} ({})", item.target_skill_id, item.proposal_id);
                    let is_selected = state
                        .selected
                        .as_ref()
                        .is_some_and(|s| s.summary.proposal_id == item.proposal_id);
                    let fill = if is_selected {
                        palette::ST_PATRICKS_BLUE
                    } else {
                        palette::TYRIAN_PURPLE
                    };
                    let btn =
                        egui::Button::new(RichText::new(label).color(palette::PLATINUM)).fill(fill);
                    let rev_short: String = item.revision_sha256.chars().take(12).collect();
                    if ui
                        .add_enabled(!state.busy, btn)
                        .on_hover_text(crate::tr_fmt!(
                            "{kind_badge} · 修订 {rev_short}",
                            "{kind_badge} · 修訂 {rev_short}"
                        ))
                        .clicked()
                    {
                        action = Some(ProposalReviewAction::Select {
                            proposal_id: item.proposal_id.clone(),
                            revision_sha256: item.revision_sha256.clone(),
                        });
                    }
                }
                if let Some(cursor) = &state.next_cursor {
                    if ui
                        .add_enabled(!state.busy, egui::Button::new(t(TextKey::LoadMore)))
                        .clicked()
                    {
                        action = Some(ProposalReviewAction::LoadMore {
                            cursor: cursor.clone(),
                        });
                    }
                }
            });
        });

    if let Some(detail) = &state.selected {
        ui.add_space(6.0);
        egui::Frame::new()
            .fill(roles.surface_card())
            .stroke(egui::Stroke::new(1.0, roles.frame))
            .corner_radius(8.0)
            .inner_margin(egui::Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let rev_prefix: String = detail.summary.revision_sha256.chars().take(12).collect();
                let kind_label = if detail.summary.original_sha256.is_none() {
                    t(TextKey::ProposalStatusNewSkill)
                } else {
                    t(TextKey::ProposalStatusUpdateSkill)
                };
                let (added, removed) = diff_line_stats(&detail.unified_diff);
                ui.horizontal_wrapped(|ui| {
                    egui::Frame::new()
                        .fill(palette::ST_PATRICKS_BLUE)
                        .corner_radius(4.0)
                        .inner_margin(egui::Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(kind_label)
                                    .color(palette::PLATINUM)
                                    .small()
                                    .strong(),
                            );
                        });
                    let safe_skill = sanitize_plain_text(&detail.summary.target_skill_id);
                    let safe_pid = sanitize_plain_text(&detail.summary.proposal_id);
                    let safe_rev = sanitize_plain_text(&rev_prefix);
                    ui.label(
                        RichText::new(crate::tr_fmt!(
                            "技能：{safe_skill} | 提案：{safe_pid} | 修订：{safe_rev}",
                            "技能：{safe_skill} | 提案：{safe_pid} | 修訂：{safe_rev}"
                        ))
                        .strong(),
                    );
                    ui.label(
                        RichText::new(crate::tr_fmt!(
                            "变更：+{added} / -{removed} 行",
                            "變更：+{added} / -{removed} 行"
                        ))
                        .small(),
                    );
                });
                if detail.truncated {
                    egui::Frame::new()
                        .fill(roles.surface_accent_shelf(palette::CRIMSON))
                        .stroke(egui::Stroke::new(1.5, palette::DECISION_RED))
                        .corner_radius(6.0)
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(t(TextKey::DiffTruncatedWarning));
                                if let Some(offset) = detail.next_offset {
                                    if ui
                                        .add_enabled(
                                            !state.busy,
                                            egui::Button::new(t(TextKey::LoadMoreDiff)),
                                        )
                                        .clicked()
                                    {
                                        action = Some(ProposalReviewAction::LoadMoreDiff {
                                            proposal_id: detail.summary.proposal_id.clone(),
                                            revision_sha256: detail.summary.revision_sha256.clone(),
                                            offset,
                                        });
                                    }
                                }
                            });
                        });
                }
                let safe_diff = sanitize_plain_text(&detail.unified_diff);
                egui::Frame::new()
                    .fill(roles.canvas)
                    .stroke(egui::Stroke::new(1.0, roles.hairline()))
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .id_salt("proposal_plain_diff")
                            .max_height(260.0)
                            .show(ui, |ui| {
                                // Strictly plain monospace text: never parse Markdown or HTML.
                                ui.add(
                                    egui::Label::new(RichText::new(safe_diff).monospace())
                                        .selectable(true),
                                );
                            });
                    });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let approve_btn = egui::Button::new(
                        RichText::new(t(TextKey::Approve)).color(palette::PLATINUM),
                    )
                    .fill(palette::RHODESIAN_GREEN);
                    if ui
                        .add_enabled(!state.busy && !detail.truncated, approve_btn)
                        .on_disabled_hover_text(t(TextKey::ApproveDisabledHint))
                        .clicked()
                    {
                        action = Some(ProposalReviewAction::Approve {
                            proposal_id: detail.summary.proposal_id.clone(),
                            revision_sha256: detail.summary.revision_sha256.clone(),
                        });
                    }
                    let reject_btn = egui::Button::new(
                        RichText::new(t(TextKey::Reject)).color(palette::PLATINUM),
                    )
                    .fill(palette::CRIMSON);
                    if ui.add_enabled(!state.busy, reject_btn).clicked() {
                        action = Some(ProposalReviewAction::Reject {
                            proposal_id: detail.summary.proposal_id.clone(),
                            revision_sha256: detail.summary.revision_sha256.clone(),
                        });
                    }
                    if state.busy {
                        ui.label(t(TextKey::ProcessingEllipsis));
                    }
                });
            });
    }

    action
}

/// Renders the `/learn` skill-drafting card on the Skills / Proposals screen.
///
/// Submitting drafts a skill into the pending-review store (never activating it directly).
pub fn show_learn_draft_card(
    ui: &mut Ui,
    draft: &mut LearnDraftState,
    busy: bool,
) -> Option<ProposalReviewAction> {
    let roles = current_roles(ui);
    let mut action = None;

    egui::Frame::new()
        .fill(roles.surface_card())
        .stroke(egui::Stroke::new(1.0, roles.frame))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(t(TextKey::LearnDraftCardTitle))
                    .strong()
                    .size(14.5),
            );
            ui.label(RichText::new(t(TextKey::LearnDraftCardHint)).small());
            ui.add_space(4.0);

            let desc_lbl = ui.label(
                RichText::new(t(TextKey::LearnDescriptionLabel))
                    .small()
                    .strong(),
            );
            ui.add(
                egui::TextEdit::multiline(&mut draft.description)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY)
                    .hint_text(t(TextKey::LearnDescriptionHint)),
            )
            .labelled_by(desc_lbl.id);

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let target_lbl = ui.label(RichText::new(t(TextKey::LearnTargetSkillLabel)).small());
                ui.add(
                    egui::TextEdit::singleline(&mut draft.target_skill)
                        .desired_width(220.0)
                        .hint_text(t(TextKey::LearnTargetSkillHint)),
                )
                .labelled_by(target_lbl.id);

                let can_draft = !busy && !draft.description.trim().is_empty();
                let submit_btn = egui::Button::new(
                    RichText::new(t(TextKey::LearnDraftSubmit)).color(palette::PLATINUM),
                )
                .fill(palette::TYRIAN_PURPLE);
                if ui.add_enabled(can_draft, submit_btn).clicked() {
                    let target = draft.target_skill.trim();
                    action = Some(ProposalReviewAction::DraftLearn {
                        description: draft.description.trim().to_owned(),
                        target_skill: (!target.is_empty()).then(|| target.to_owned()),
                    });
                }
            });

            if let Some(notice) = &draft.last_notice {
                ui.add_space(4.0);
                ui.label(RichText::new(sanitize_plain_text(notice)).small());
            }
        });

    action
}
