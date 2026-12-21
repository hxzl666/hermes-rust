// NOTICE: Session search filtering, grouped tool-activity summary pill,
// surface hierarchy, and Settings language switcher design adapted from Mercury
// (itsflownium/mercury-hermes-rust-rewrite, MIT, crates/desktop/src/ui.rs,
// chat_view/listing.rs, tool_summary.rs, i18n.rs).
// Implemented from scratch on Reformed Desktop's egui accessibility architecture.

//! The window's screens as plain functions over [`AppState`], so tests drive
//! them through the accessibility tree with no display.
//!
//! No network or gateway operations occur during painting; user intents are
//! queued in [`AppState::actions`] for the application shell to execute off-paint.

use std::collections::HashSet;

use eframe::egui::{
    self, Event, FontDefinitions, ImeEvent, Key, RichText, Theme, ThemePreference, Ui,
};

use crate::chat::{
    ChatMessage, ChatSnapshot, MessageStatus, Role, SessionLifecycle, SessionListEntry, SubmitState,
};
use crate::engine::GatewayOwnership;
use crate::i18n::{self, t, Language, TextKey};
use crate::onboarding::{OnboardingFlow, ProviderVerificationInput};
use crate::proposal_review::LearnDraftState;
use crate::session_controls::SessionDefaultsPatch;
use crate::terminal_pane::{TerminalPaneAction, TerminalPaneState};
use crate::{bridge, composer, palette, session_controls};

pub const TITLE: &str = "Hermes 桌面端";
/// Shown on the About screen once 'semper' is typed there.
pub const MOTTO: &str = "持续革新，常新常改（Semper reformanda）。";
const MOTTO_KEY: &str = "semper";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Screen {
    #[default]
    Home,
    Terminal,
    Proposals,
    Settings,
    About,
}

/// View state for the collapsible session history drawer (`session.list`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionListState {
    pub open: bool,
    pub items: Vec<SessionListEntry>,
    pub search_query: String,
    pub busy: bool,
    pub last_error: Option<String>,
}

/// User action emitted during UI painting and executed off-paint by the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAction {
    Submit(String),
    InterruptTurn,
    ResolveUncertainty,
    Reconnect,
    RestartEngine,
    NewSession,
    RefreshSessions,
    ResumeSession(String),
    VerifyProvider(ProviderVerificationInput),
    RefreshProposals,
    ProposalReview(crate::proposal_review::ProposalReviewAction),
    Terminal(TerminalPaneAction),
    UpdateSessionDefaults(SessionDefaultsPatch),
    SetLanguage(Language),
}

#[derive(Debug)]
pub struct AppState {
    pub screen: Screen,
    pub theme: ThemePreference,
    pub language: Language,
    /// No system font was found.
    pub font_notice: bool,
    pub motto_shown: bool,
    /// Optional read-only engine status strip supplied by the bridge.
    pub engine_status: Option<bridge::Status>,
    /// Gateway ownership mode reported by the bridge (owned child vs shared persistent).
    pub gateway_ownership: Option<GatewayOwnership>,
    /// Optional read-only chat snapshot supplied by the bridge.
    pub chat: Option<ChatSnapshot>,
    /// Live composer draft, preserved across repaints and failed/uncertain submissions.
    pub composer: String,
    /// Transient notice shown after copying the latest assistant reply.
    pub copy_notice: Option<String>,
    /// First-run or on-demand provider onboarding modal state machine (Desktop D3c).
    pub onboarding: OnboardingFlow,
    /// Pending skill proposal review panel state (PR M2).
    pub proposals: crate::proposal_review::ProposalReviewState,
    /// Interactive `/learn` skill-drafting form state on the Proposals screen.
    pub learn_draft: LearnDraftState,
    /// Embedded PTY terminal pane state (PR M4).
    pub terminal: TerminalPaneState,
    /// Saved session list drawer state (`session.list`).
    pub sessions: SessionListState,
    /// Tool-call group IDs explicitly folded/expanded by the user in the chat transcript.
    pub toggled_tool_groups: HashSet<String>,
    /// Off-paint actions requested by the user on the current frame.
    pub actions: Vec<UiAction>,
    /// The screen changed; its primary focus target takes keyboard focus.
    focus_pending: bool,
    /// Tracks whether the composer had focus on the previous frame for Enter-to-send.
    composer_focused: bool,
    /// True whilst an IME composition is active, suppressing Enter-to-send.
    ime_composing: bool,
    /// True on any frame that started or saw IME composition, suppressing same-frame Enter-to-send.
    ime_active_this_frame: bool,
    model_picker_open: bool,
    effort_picker_open: bool,
    typed: String,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            screen: Screen::Home,
            theme: ThemePreference::System,
            language: i18n::language(),
            font_notice: false,
            motto_shown: false,
            engine_status: None,
            gateway_ownership: None,
            chat: None,
            composer: String::new(),
            copy_notice: None,
            onboarding: OnboardingFlow::default(),
            proposals: crate::proposal_review::ProposalReviewState::default(),
            learn_draft: LearnDraftState::default(),
            terminal: TerminalPaneState::default(),
            sessions: SessionListState::default(),
            toggled_tool_groups: HashSet::new(),
            actions: Vec::new(),
            focus_pending: false,
            composer_focused: false,
            ime_composing: false,
            ime_active_this_frame: false,
            model_picker_open: false,
            effort_picker_open: false,
            typed: String::new(),
        }
    }
}

impl AppState {
    pub fn take_actions(&mut self) -> Vec<UiAction> {
        std::mem::take(&mut self.actions)
    }
}

/// Installs both themes, the spacing and `fonts` (when found) on `ctx`.
pub fn setup(ctx: &egui::Context, fonts: Option<FontDefinitions>) -> AppState {
    for theme in [Theme::Dark, Theme::Light] {
        ctx.set_visuals_of(theme, palette::visuals(theme));
    }
    ctx.all_styles_mut(|style| {
        style.spacing.button_padding = egui::vec2(12.0, 7.0);
        style.spacing.item_spacing = egui::vec2(8.0, 10.0);
        style.interaction.selectable_labels = false;
    });
    let font_notice = fonts.is_none();
    if let Some(fonts) = fonts {
        ctx.set_fonts(fonts);
    }
    AppState {
        font_notice,
        ..AppState::default()
    }
}

fn current_roles(ui: &Ui) -> palette::Roles {
    match ui.ctx().theme() {
        Theme::Dark => palette::DARK,
        Theme::Light => palette::LIGHT,
    }
}

/// One frame of the whole window.
pub fn show(ui: &mut Ui, state: &mut AppState) {
    if ui.ctx().options(|o| o.theme_preference) != state.theme {
        ui.ctx().set_theme(state.theme);
    }
    state.language = i18n::language();
    update_ime_state(ui, state);

    let modal_open = state.onboarding.is_active();
    egui::CentralPanel::default().show(ui, |ui| {
        if state.font_notice {
            egui::Frame::new()
                .stroke(egui::Stroke::new(1.5, palette::DECISION_RED))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.label(t(TextKey::NoFontNotice));
                });
            ui.add_space(6.0);
        }

        header_bar(ui, state);
        ui.add_space(4.0);

        ui.add_enabled_ui(!modal_open, |ui| match state.screen {
            Screen::Home => home(ui, state),
            Screen::Terminal => terminal(ui, state),
            Screen::Proposals => proposals(ui, state),
            Screen::Settings => settings(ui, state),
            Screen::About => about(ui, state),
        });
    });

    let lang_before = i18n::language();
    if let Some(verify_req) = state.onboarding.show(ui) {
        state.actions.push(UiAction::VerifyProvider(verify_req));
    }
    let lang_after = i18n::language();
    if lang_after != lang_before {
        state.language = lang_after;
        state.actions.push(UiAction::SetLanguage(lang_after));
    }
}

fn header_bar(ui: &mut Ui, state: &mut AppState) {
    let roles = current_roles(ui);
    egui::Frame::new()
        .fill(roles.surface_sidebar())
        .stroke(egui::Stroke::new(1.0, roles.frame))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(t(TextKey::AppTitle)).strong().size(17.0));
                ui.add_space(6.0);

                if nav_button(ui, t(TextKey::NavChat), state.screen == Screen::Home).clicked() {
                    go(state, Screen::Home);
                }
                if nav_button(
                    ui,
                    t(TextKey::NavTerminal),
                    state.screen == Screen::Terminal,
                )
                .clicked()
                {
                    go(state, Screen::Terminal);
                }
                if nav_button(
                    ui,
                    t(TextKey::NavProposals),
                    state.screen == Screen::Proposals,
                )
                .clicked()
                {
                    go(state, Screen::Proposals);
                    state.actions.push(UiAction::RefreshProposals);
                }
                if !state.proposals.items.is_empty() {
                    let pending_count = state.proposals.items.len();
                    egui::Frame::new()
                        .fill(palette::TYRIAN_PURPLE)
                        .corner_radius(4.0)
                        .inner_margin(egui::Margin::symmetric(5, 1))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(crate::tr_fmt!(
                                    "待审 {pending_count}",
                                    "待審 {pending_count}"
                                ))
                                .color(palette::PLATINUM)
                                .small()
                                .strong(),
                            );
                        });
                }
                if nav_button(
                    ui,
                    t(TextKey::NavSettings),
                    state.screen == Screen::Settings,
                )
                .clicked()
                {
                    go(state, Screen::Settings);
                }

                let (theme_name, next_theme) = match state.theme {
                    ThemePreference::System => (t(TextKey::ThemeSystem), ThemePreference::Light),
                    ThemePreference::Light => (t(TextKey::ThemeLight), ThemePreference::Dark),
                    ThemePreference::Dark => (t(TextKey::ThemeDark), ThemePreference::System),
                };
                if ui
                    .button(format!("{}{theme_name}", t(TextKey::ThemePrefix)))
                    .clicked()
                {
                    state.theme = next_theme;
                }

                let about_btn = nav_button(ui, t(TextKey::NavAbout), state.screen == Screen::About);
                if state.screen == Screen::Home {
                    focus_once(state, &about_btn);
                }
                if about_btn.clicked() {
                    go(state, Screen::About);
                }
            });

            if let Some(status) = &state.engine_status {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    engine_status_badge(ui, status);
                    let status_label = status.label();
                    let status_detail = status.detail();
                    ui.label(
                        RichText::new(crate::tr_fmt!(
                            "引擎：{status_label}（{status_detail}）",
                            "引擎：{status_label}（{status_detail}）"
                        ))
                        .small(),
                    );
                    if needs_engine_recovery(status, state.chat.as_ref()) {
                        if button(ui, t(TextKey::Reconnect)).clicked() {
                            state.actions.push(UiAction::Reconnect);
                        }
                        if ui.button(t(TextKey::RestartEngine)).clicked() {
                            state.actions.push(UiAction::RestartEngine);
                        }
                    }
                });
            }
        });
}

fn engine_status_badge(ui: &mut Ui, status: &bridge::Status) {
    let roles = current_roles(ui);
    let (fill, fg) = match status {
        bridge::Status::Connected { .. } => (palette::RHODESIAN_GREEN, palette::PLATINUM),
        bridge::Status::Stopped { .. } => (palette::CRIMSON, palette::PLATINUM),
        bridge::Status::Starting | bridge::Status::Restarting { .. } => {
            (roles.neutral_fill, roles.neutral_text)
        }
    };
    egui::Frame::new()
        .fill(fill)
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(status.label()).color(fg).small().strong());
        });
}

fn needs_engine_recovery(status: &bridge::Status, chat: Option<&ChatSnapshot>) -> bool {
    let session_disconnected =
        chat.is_some_and(|c| matches!(c.lifecycle, SessionLifecycle::Disconnected));
    matches!(
        status,
        bridge::Status::Starting | bridge::Status::Restarting { .. }
    ) || (matches!(status, bridge::Status::Connected { .. }) && session_disconnected)
}

fn home(ui: &mut Ui, state: &mut AppState) {
    session_toolbar(ui, state);
    if state.sessions.open {
        ui.add_space(4.0);
        session_history_drawer(ui, state);
    }
    chat_status_banner(ui, state);
    ui.add_space(2.0);
    transcript_pane(ui, state);
    ui.add_space(4.0);
    composer_pane(ui, state);
}

fn session_toolbar(ui: &mut Ui, state: &mut AppState) {
    let roles = current_roles(ui);
    let session_id = state.chat.as_ref().and_then(|c| match &c.lifecycle {
        SessionLifecycle::Ready { session_id, .. }
        | SessionLifecycle::Replaying { session_id, .. } => Some(session_id.as_str()),
        _ => None,
    });
    let can_switch_session =
        !state.onboarding.is_active() && state.chat.as_ref().is_some_and(ChatSnapshot::can_submit);
    let last_assistant_reply = state.chat.as_ref().and_then(|c| {
        c.transcript
            .iter()
            .rev()
            .find(|m| {
                m.role == Role::Assistant
                    && m.status == MessageStatus::Complete
                    && !m.content.trim().is_empty()
            })
            .map(|m| m.content.clone())
    });
    let last_user_prompt = state.chat.as_ref().and_then(|c| {
        c.transcript
            .iter()
            .rev()
            .find(|m| m.role == Role::User && !m.content.trim().is_empty())
            .map(|m| m.content.clone())
    });

    egui::Frame::new()
        .fill(roles.neutral_fill)
        .stroke(egui::Stroke::new(1.0, roles.frame))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let session_text = match session_id {
                    Some(id) => {
                        let short: String = id.chars().take(12).collect();
                        crate::tr_fmt!("当前会话：{short}", "目前工作階段：{short}")
                    }
                    None => t(TextKey::CurrentSessionDisconnected).to_owned(),
                };
                let badge = ui.label(
                    RichText::new(session_text)
                        .color(roles.neutral_text)
                        .small()
                        .strong(),
                );
                if let Some(full_id) = session_id {
                    badge.on_hover_text(crate::tr_fmt!(
                        "完整会话 ID：{full_id}",
                        "完整工作階段 ID：{full_id}"
                    ));
                }

                if ui
                    .add_enabled(
                        can_switch_session,
                        egui::Button::new(t(TextKey::NewSession)),
                    )
                    .on_disabled_hover_text(t(TextKey::NewSessionDisabledHint))
                    .clicked()
                {
                    state.sessions.open = false;
                    state.copy_notice = None;
                    state.actions.push(UiAction::NewSession);
                }

                let history_label = if state.sessions.open {
                    t(TextKey::CollapseHistorySessions)
                } else {
                    t(TextKey::HistorySessions)
                };
                if ui
                    .add_enabled(
                        state.engine_status.is_some() || state.chat.is_some(),
                        egui::Button::new(history_label),
                    )
                    .clicked()
                {
                    state.sessions.open = !state.sessions.open;
                    if state.sessions.open {
                        state.actions.push(UiAction::RefreshSessions);
                    }
                }

                if let Some(reply) = last_assistant_reply {
                    if ui.button(t(TextKey::CopyLatestReply)).clicked() {
                        ui.ctx().copy_text(reply);
                        state.copy_notice = Some(t(TextKey::CopiedLatestReply).to_owned());
                    }
                }

                if let Some(prompt) = last_user_prompt {
                    if ui
                        .add_enabled(
                            can_switch_session,
                            egui::Button::new(t(TextKey::RetryLastPrompt)),
                        )
                        .on_disabled_hover_text(t(TextKey::RetryDisabledHint))
                        .clicked()
                    {
                        state.copy_notice = None;
                        state.actions.push(UiAction::Submit(prompt));
                    }
                }

                if let Some(notice) = &state.copy_notice {
                    ui.label(RichText::new(notice).color(roles.neutral_text).small());
                }
            });
        });
}

/// Returns true if `entry` matches `query` (case-insensitive substring on title, preview, or id).
pub fn session_entry_matches_query(entry: &SessionListEntry, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    entry.title.to_lowercase().contains(&q)
        || entry.preview.to_lowercase().contains(&q)
        || entry.id.to_lowercase().contains(&q)
}

fn session_history_drawer(ui: &mut Ui, state: &mut AppState) {
    let roles = current_roles(ui);
    let can_resume =
        !state.onboarding.is_active() && state.chat.as_ref().is_some_and(ChatSnapshot::can_submit);
    let current_sid = state.chat.as_ref().and_then(|c| match &c.lifecycle {
        SessionLifecycle::Ready { session_id, .. } => Some(session_id.as_str()),
        _ => None,
    });

    egui::Frame::new()
        .fill(roles.surface_sidebar())
        .stroke(egui::Stroke::new(1.0, roles.frame))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(t(TextKey::HistoryListTitle)).strong());
                if ui
                    .add_enabled(
                        !state.sessions.busy,
                        egui::Button::new(t(TextKey::RefreshList)),
                    )
                    .clicked()
                {
                    state.actions.push(UiAction::RefreshSessions);
                }
                if state.sessions.busy {
                    ui.label(RichText::new(t(TextKey::LoadingEllipsis)).small());
                }
                let search_lbl = ui.label(RichText::new(t(TextKey::SearchSessionsLabel)).small());
                ui.add(
                    egui::TextEdit::singleline(&mut state.sessions.search_query)
                        .desired_width(180.0)
                        .hint_text(t(TextKey::SearchSessionsHint)),
                )
                .labelled_by(search_lbl.id);
            });

            if let Some(err) = &state.sessions.last_error {
                ui.label(crate::tr_fmt!(
                    "加载历史会话失败：{err}",
                    "載入歷史工作階段失敗：{err}"
                ));
            } else if state.sessions.items.is_empty() && !state.sessions.busy {
                ui.label(RichText::new(t(TextKey::NoHistorySessions)).small());
            } else {
                let query = state.sessions.search_query.clone();
                let filtered: Vec<SessionListEntry> = state
                    .sessions
                    .items
                    .iter()
                    .filter(|entry| session_entry_matches_query(entry, &query))
                    .cloned()
                    .collect();
                if filtered.is_empty() && !state.sessions.busy {
                    ui.label(RichText::new(t(TextKey::NoMatchingSessions)).small());
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("session_history_list")
                        .max_height(140.0)
                        .show(ui, |ui| {
                            for entry in filtered {
                                let is_current = current_sid == Some(entry.id.as_str());
                                let display_title = if !entry.title.trim().is_empty() {
                                    entry.title.as_str()
                                } else if !entry.preview.trim().is_empty() {
                                    entry.preview.as_str()
                                } else {
                                    entry.id.as_str()
                                };
                                let count = entry.message_count;
                                ui.horizontal_wrapped(|ui| {
                                    let resume_label = if is_current {
                                        crate::tr_fmt!(
                                            "当前：{display_title}（{count} 条消息）",
                                            "目前：{display_title}（{count} 則訊息）"
                                        )
                                    } else {
                                        crate::tr_fmt!(
                                            "恢复：{display_title}（{count} 条消息）",
                                            "復原：{display_title}（{count} 則訊息）"
                                        )
                                    };
                                    let btn = if is_current {
                                        egui::Button::new(
                                            RichText::new(resume_label).color(palette::PLATINUM),
                                        )
                                        .fill(palette::ST_PATRICKS_BLUE)
                                    } else {
                                        egui::Button::new(resume_label)
                                    };
                                    if ui.add_enabled(can_resume && !is_current, btn).clicked() {
                                        state.sessions.open = false;
                                        state.copy_notice = None;
                                        state
                                            .actions
                                            .push(UiAction::ResumeSession(entry.id.clone()));
                                    }
                                });
                            }
                        });
                }
            }
        });
}

fn chat_status_banner(ui: &mut Ui, state: &mut AppState) {
    let Some(chat) = &state.chat else {
        return;
    };
    let roles = current_roles(ui);
    let lifecycle_note = match &chat.lifecycle {
        SessionLifecycle::Disconnected => Some(t(TextKey::LifecycleDisconnected)),
        SessionLifecycle::CreatingSession { .. } => Some(t(TextKey::LifecycleCreating)),
        SessionLifecycle::Replaying { .. } => Some(t(TextKey::LifecycleReplaying)),
        SessionLifecycle::Ready { .. } => None,
    };
    if let Some(note) = lifecycle_note {
        ui.add_space(4.0);
        egui::Frame::new()
            .fill(roles.neutral_fill)
            .stroke(egui::Stroke::new(1.0, roles.frame))
            .corner_radius(6.0)
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(note).color(roles.neutral_text).small());
            });
    }

    match &chat.submit {
        SubmitState::Submitting { .. } => {
            ui.add_space(4.0);
            egui::Frame::new()
                .fill(palette::ST_PATRICKS_BLUE)
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(t(TextKey::SubmittingBanner))
                            .color(palette::PLATINUM)
                            .small(),
                    );
                });
        }
        SubmitState::Streaming { .. } => {
            ui.add_space(4.0);
            egui::Frame::new()
                .fill(palette::ST_PATRICKS_BLUE)
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(t(TextKey::StreamingBanner))
                            .color(palette::PLATINUM)
                            .small(),
                    );
                });
        }
        SubmitState::Uncertain { reason, .. } => {
            ui.add_space(4.0);
            egui::Frame::new()
                .stroke(egui::Stroke::new(1.5, palette::DECISION_RED))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(crate::tr_fmt!(
                            "发送结果未知：{reason} 请确认实际执行结果后再点击「已知悉」。",
                            "傳送結果未知：{reason} 請確認實際執行結果後再點擊「已知悉」。"
                        ));
                        if button(ui, t(TextKey::Acknowledge)).clicked() {
                            state.actions.push(UiAction::ResolveUncertainty);
                        }
                    });
                });
        }
        SubmitState::Failed { reason } => {
            ui.add_space(4.0);
            egui::Frame::new()
                .stroke(egui::Stroke::new(1.5, palette::DECISION_RED))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(crate::tr_fmt!("发送失败：{reason}", "傳送失敗：{reason}"));
                });
        }
        SubmitState::Idle => {
            if let Some(err) = &chat.last_error {
                ui.add_space(4.0);
                egui::Frame::new()
                    .stroke(egui::Stroke::new(1.5, palette::DECISION_RED))
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(crate::tr_fmt!("错误：{err}", "錯誤：{err}"));
                    });
            }
        }
    }
}

fn render_message_card(ui: &mut Ui, roles: palette::Roles, msg: &ChatMessage) {
    let (speaker, badge_fill, badge_fg, border_color) = match msg.role {
        Role::User => (
            t(TextKey::SpeakerUser),
            palette::TYRIAN_PURPLE,
            palette::PLATINUM,
            palette::TYRIAN_PURPLE,
        ),
        Role::Assistant => (
            t(TextKey::SpeakerAssistant),
            palette::ST_PATRICKS_BLUE,
            palette::PLATINUM,
            palette::ST_PATRICKS_BLUE,
        ),
        Role::Tool => (
            t(TextKey::SpeakerTool),
            palette::RHODESIAN_GREEN,
            palette::PLATINUM,
            palette::RHODESIAN_GREEN,
        ),
        Role::System => (
            t(TextKey::SpeakerSystem),
            roles.neutral_fill,
            roles.neutral_text,
            roles.frame,
        ),
        Role::Error => (
            t(TextKey::SpeakerError),
            palette::CRIMSON,
            palette::PLATINUM,
            palette::DECISION_RED,
        ),
    };
    let status_note = match (msg.role, msg.status) {
        (Role::Tool, MessageStatus::Streaming) => Some(t(TextKey::StatusToolRunning)),
        (Role::Tool, MessageStatus::Complete) => Some(t(TextKey::StatusToolDone)),
        (_, MessageStatus::Streaming) => Some(t(TextKey::StatusGenerating)),
        (_, MessageStatus::Failed) => Some(t(TextKey::StatusFailed)),
        (_, MessageStatus::Complete) => None,
    };
    let suffix = match msg.status {
        MessageStatus::Streaming => " …",
        MessageStatus::Complete => "",
        MessageStatus::Failed => i18n::select("（失败）", "（失敗）"),
    };

    egui::Frame::new()
        .fill(roles.surface_card())
        .stroke(egui::Stroke::new(1.2, border_color))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                egui::Frame::new()
                    .fill(badge_fill)
                    .corner_radius(4.0)
                    .inner_margin(egui::Margin::symmetric(7, 2))
                    .show(ui, |ui| {
                        ui.label(RichText::new(speaker).color(badge_fg).small().strong());
                    });
                if let Some(note) = status_note {
                    ui.label(RichText::new(note).small());
                }
            });
            ui.add_space(4.0);
            let body = format!("{speaker}：{}{suffix}", msg.content);
            let rich = if msg.role == Role::Tool {
                RichText::new(body).monospace()
            } else {
                RichText::new(body)
            };
            ui.add(egui::Label::new(rich).wrap().selectable(true));
        });
}

/// Renders a run of 2+ consecutive tool messages as a Mercury-inspired collapsible
/// summary pill; runs with active or failed calls start open so problems stay visible.
fn render_tool_run_group(
    ui: &mut Ui,
    roles: palette::Roles,
    run: &[ChatMessage],
    toggled_groups: &mut HashSet<String>,
) {
    let group_id = format!("tool-run-{}", run[0].id);
    let any_running = run.iter().any(|m| m.status == MessageStatus::Streaming);
    let failed_count = run
        .iter()
        .filter(|m| m.status == MessageStatus::Failed)
        .count();
    let default_open = any_running || failed_count > 0;
    let is_open = default_open ^ toggled_groups.contains(&group_id);

    let (badge_fill, border_color, title) = if failed_count > 0 {
        (
            palette::CRIMSON,
            palette::DECISION_RED,
            t(TextKey::ToolGroupComplete),
        )
    } else if any_running {
        (
            palette::ST_PATRICKS_BLUE,
            palette::ST_PATRICKS_BLUE,
            t(TextKey::ToolGroupRunning),
        )
    } else {
        (
            palette::RHODESIAN_GREEN,
            palette::RHODESIAN_GREEN,
            t(TextKey::ToolGroupComplete),
        )
    };
    let steps = run.len();
    let summary = if failed_count > 0 {
        crate::tr_fmt!(
            "{title} · {steps} 步 · {failed_count} 项失败",
            "{title} · {steps} 步驟 · {failed_count} 項失敗"
        )
    } else {
        crate::tr_fmt!("{title} · {steps} 步", "{title} · {steps} 步驟")
    };
    let toggle_label = if is_open {
        t(TextKey::ToolGroupCollapseHint)
    } else {
        t(TextKey::ToolGroupExpandHint)
    };

    egui::Frame::new()
        .fill(roles.surface_card())
        .stroke(egui::Stroke::new(1.2, border_color))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                egui::Frame::new()
                    .fill(badge_fill)
                    .corner_radius(4.0)
                    .inner_margin(egui::Margin::symmetric(7, 2))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(t(TextKey::SpeakerTool))
                                .color(palette::PLATINUM)
                                .small()
                                .strong(),
                        );
                    });
                ui.label(RichText::new(summary).small().strong());
                if ui.button(toggle_label).clicked() {
                    if !toggled_groups.remove(&group_id) {
                        toggled_groups.insert(group_id.clone());
                    }
                }
            });
            if is_open {
                ui.add_space(4.0);
                let speaker = t(TextKey::SpeakerTool);
                for msg in run {
                    let suffix = match msg.status {
                        MessageStatus::Streaming => " …",
                        MessageStatus::Complete => "",
                        MessageStatus::Failed => i18n::select("（失败）", "（失敗）"),
                    };
                    let body = format!("{speaker}：{}{suffix}", msg.content);
                    ui.add(
                        egui::Label::new(RichText::new(body).monospace())
                            .wrap()
                            .selectable(true),
                    );
                }
            }
        });
}

fn transcript_pane(ui: &mut Ui, state: &mut AppState) {
    let wrap_width = (ui.available_width() - 32.0).max(40.0);
    let visible_rows = composer::clamped_composer_rows(composer::visual_row_count(
        ui,
        &state.composer,
        wrap_width,
    ));
    let row_height = ui.text_style_height(&egui::TextStyle::Body);
    let extra_picker_height = if state.model_picker_open || state.effort_picker_open {
        76.0
    } else {
        0.0
    };
    let reserved_composer_height = 148.0 + extra_picker_height + (visible_rows as f32) * row_height;
    let available = (ui.available_height() - reserved_composer_height).max(8.0);
    let roles = current_roles(ui);

    egui::ScrollArea::vertical()
        .id_salt("chat_transcript_scroll")
        .min_scrolled_height(0.0)
        .max_height(available)
        .stick_to_bottom(true)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let messages: Vec<ChatMessage> = state
                .chat
                .as_ref()
                .map(|c| c.transcript.clone())
                .unwrap_or_default();
            if messages.is_empty() {
                egui::Frame::new()
                    .fill(roles.surface_card())
                    .stroke(egui::Stroke::new(1.0, roles.frame))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::symmetric(16, 14))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(t(TextKey::EmptyChatTitle))
                                .strong()
                                .size(15.0),
                        );
                        ui.add_space(4.0);
                        ui.label(RichText::new(t(TextKey::EmptyChatHint)).small());
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if button(ui, t(TextKey::OpenProviderWizard)).clicked() {
                                state.onboarding.reopen();
                            }
                            if ui.button(t(TextKey::OpenSettings)).clicked() {
                                go(state, Screen::Settings);
                            }
                        });
                    });
                return;
            }

            let mut idx = 0;
            while idx < messages.len() {
                if messages[idx].role == Role::Tool {
                    let start = idx;
                    while idx < messages.len() && messages[idx].role == Role::Tool {
                        idx += 1;
                    }
                    let run = &messages[start..idx];
                    if run.len() >= 2 {
                        render_tool_run_group(ui, roles, run, &mut state.toggled_tool_groups);
                    } else {
                        render_message_card(ui, roles, &run[0]);
                    }
                } else {
                    render_message_card(ui, roles, &messages[idx]);
                    idx += 1;
                }
                ui.add_space(6.0);
            }
        });
}

fn composer_pane(ui: &mut Ui, state: &mut AppState) {
    let roles = current_roles(ui);
    let chat_ready =
        !state.onboarding.is_active() && state.chat.as_ref().is_some_and(ChatSnapshot::can_submit);
    let in_flight = state.chat.as_ref().is_some_and(|chat| {
        matches!(
            chat.submit,
            SubmitState::Submitting { .. } | SubmitState::Streaming { .. }
        )
    });
    let disabled_reason: Option<&'static str> = if state.onboarding.is_active() {
        Some(t(TextKey::DisabledOnboarding))
    } else {
        match state.chat.as_ref() {
            None => Some(t(TextKey::DisabledNoEngine)),
            Some(chat) => match (&chat.lifecycle, &chat.submit) {
                (SessionLifecycle::Disconnected, _) => Some(t(TextKey::DisabledDisconnected)),
                (SessionLifecycle::CreatingSession { .. }, _) => Some(t(TextKey::DisabledCreating)),
                (SessionLifecycle::Replaying { .. }, _) => Some(t(TextKey::DisabledReplaying)),
                (_, SubmitState::Submitting { .. } | SubmitState::Streaming { .. }) => {
                    Some(t(TextKey::DisabledStreaming))
                }
                (_, SubmitState::Uncertain { .. }) => Some(t(TextKey::DisabledUncertain)),
                _ => None,
            },
        }
    };

    let mut defaults_patch = None;
    let mut stop_clicked = false;
    let controls_state = state.chat.as_ref().map(|chat| {
        let interactive = !state.onboarding.is_active()
            && matches!(chat.lifecycle, SessionLifecycle::Ready { .. });
        let streaming = matches!(chat.submit, SubmitState::Streaming { .. })
            || chat
                .transcript
                .iter()
                .any(|m| m.status == MessageStatus::Streaming && m.role == Role::Assistant);
        (&chat.defaults, interactive, streaming)
    });

    let submitted = egui::Frame::new()
        .fill(roles.surface_card())
        .stroke(egui::Stroke::new(1.0, roles.frame))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let submitted = composer::show_composer_with_controls(
                ui,
                &mut state.composer,
                &mut state.composer_focused,
                state.ime_composing,
                state.ime_active_this_frame,
                chat_ready,
                |ui| {
                    if in_flight {
                        let stop_btn = egui::Button::new(
                            RichText::new(t(TextKey::StopGeneration)).color(palette::PLATINUM),
                        )
                        .fill(palette::CRIMSON);
                        if ui.add(stop_btn).clicked() {
                            stop_clicked = true;
                        }
                    }
                    if let Some((defaults, interactive, streaming)) = controls_state {
                        defaults_patch = session_controls::show_session_controls(
                            ui,
                            defaults,
                            &mut state.model_picker_open,
                            &mut state.effort_picker_open,
                            interactive,
                            streaming,
                        );
                    }
                },
            );
            if let Some(reason) = disabled_reason {
                ui.label(RichText::new(reason).small());
            } else {
                ui.label(RichText::new(t(TextKey::ComposerSlashHint)).small());
            }
            submitted
        })
        .inner;

    if stop_clicked {
        state.actions.push(UiAction::InterruptTurn);
    }
    if let Some(patch) = defaults_patch {
        state.actions.push(UiAction::UpdateSessionDefaults(patch));
    }
    if let Some(text) = submitted {
        state.copy_notice = None;
        state.actions.push(UiAction::Submit(text));
    }
}

fn terminal(ui: &mut Ui, state: &mut AppState) {
    let roles = current_roles(ui);
    ui.horizontal_wrapped(|ui| {
        let back = button(ui, t(TextKey::Back));
        focus_once(state, &back);
        if back.clicked() {
            go(state, Screen::Home);
        }
    });
    ui.add_space(4.0);

    let has_ready_session = state
        .chat
        .as_ref()
        .is_some_and(|c| matches!(c.lifecycle, SessionLifecycle::Ready { .. }));
    if !has_ready_session
        && state.terminal.pty_id.is_none()
        && state.terminal.unsupported_reason.is_none()
    {
        egui::Frame::new()
            .fill(roles.surface_card())
            .stroke(egui::Stroke::new(1.0, roles.frame))
            .corner_radius(8.0)
            .inner_margin(egui::Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.heading(t(TextKey::TerminalTitle));
                ui.label(t(TextKey::TerminalNoSessionHint));
            });
        return;
    }

    if let Some(action) = crate::terminal_pane::show_terminal_pane(ui, &mut state.terminal) {
        state.actions.push(UiAction::Terminal(action));
    }
}

fn proposals(ui: &mut Ui, state: &mut AppState) {
    ui.horizontal_wrapped(|ui| {
        let back = button(ui, t(TextKey::Back));
        focus_once(state, &back);
        if back.clicked() {
            go(state, Screen::Home);
        }
        if ui.button(t(TextKey::Refresh)).clicked() {
            state.actions.push(UiAction::RefreshProposals);
        }
    });
    ui.add_space(4.0);
    egui::ScrollArea::vertical()
        .id_salt("proposals_screen_scroll")
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if let Some(action) =
                crate::proposal_review::show_proposal_review_panel(ui, &state.proposals)
            {
                state.actions.push(UiAction::ProposalReview(action));
            }
            ui.add_space(8.0);
            if let Some(action) = crate::proposal_review::show_learn_draft_card(
                ui,
                &mut state.learn_draft,
                state.proposals.busy,
            ) {
                state.actions.push(UiAction::ProposalReview(action));
            }
        });
}

fn settings(ui: &mut Ui, state: &mut AppState) {
    let roles = current_roles(ui);
    ui.horizontal_wrapped(|ui| {
        let back = button(ui, t(TextKey::Back));
        focus_once(state, &back);
        if back.clicked() {
            go(state, Screen::Home);
        }
        ui.heading(t(TextKey::SettingsHeading));
    });
    ui.add_space(4.0);

    egui::ScrollArea::vertical()
        .id_salt("settings_scroll")
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            // 1. Appearance, Language & Fonts
            settings_card(ui, roles, t(TextKey::SettingsAppearanceCard), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(t(TextKey::SettingsThemeLabel));
                    for (pref, label) in [
                        (ThemePreference::System, t(TextKey::ThemeSystem)),
                        (ThemePreference::Light, t(TextKey::ThemeLight)),
                        (ThemePreference::Dark, t(TextKey::ThemeDark)),
                    ] {
                        if nav_button(ui, label, state.theme == pref).clicked() {
                            state.theme = pref;
                        }
                    }
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(t(TextKey::SettingsLanguageLabel));
                    for lang in Language::ALL {
                        if nav_button(ui, lang.native_label(), state.language == lang).clicked()
                            && state.language != lang
                        {
                            i18n::set_language(lang);
                            state.language = lang;
                            state.actions.push(UiAction::SetLanguage(lang));
                        }
                    }
                });
                ui.label(RichText::new(t(TextKey::SettingsLanguageHint)).small());
                let font_status = if state.font_notice {
                    t(TextKey::NoFontNotice)
                } else {
                    t(TextKey::SettingsFontReady)
                };
                ui.label(RichText::new(font_status).small());
            });
            ui.add_space(8.0);

            // 2. Model & Provider
            settings_card(ui, roles, t(TextKey::SettingsModelCard), |ui| {
                let current_model = state
                    .chat
                    .as_ref()
                    .and_then(|c| c.defaults.model.as_deref())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| t(TextKey::SettingsModelDefaultGateway));
                let current_effort = state
                    .chat
                    .as_ref()
                    .and_then(|c| c.defaults.reasoning_effort.as_deref())
                    .filter(|s| !s.is_empty())
                    .map(session_controls::effort_display_label)
                    .unwrap_or_else(|| t(TextKey::EffortAuto).to_owned());
                ui.label(crate::tr_fmt!(
                    "当前会话默认模型：{current_model}",
                    "目前工作階段預設模型：{current_model}"
                ));
                ui.label(crate::tr_fmt!(
                    "当前推理强度：{current_effort}",
                    "目前推理強度：{current_effort}"
                ));
                ui.add_space(4.0);
                if button(ui, t(TextKey::SettingsConfigureProvider)).clicked() {
                    state.onboarding.reopen();
                }
            });
            ui.add_space(8.0);

            // 3. Engine & Gateway Connection
            settings_card(ui, roles, t(TextKey::SettingsEngineCard), |ui| {
                let mode_text = match state.gateway_ownership {
                    Some(GatewayOwnership::OwnedEphemeral) => t(TextKey::SettingsModeOwned),
                    Some(GatewayOwnership::SharedPersistent) => t(TextKey::SettingsModeShared),
                    None => t(TextKey::SettingsModeDetached),
                };
                ui.label(mode_text);
                if let Some(status) = &state.engine_status {
                    let status_label = status.label();
                    let status_detail = status.detail();
                    ui.label(crate::tr_fmt!(
                        "当前状态：{status_label}（{status_detail}）",
                        "目前狀態：{status_label}（{status_detail}）"
                    ));
                    if needs_engine_recovery(status, state.chat.as_ref()) {
                        ui.horizontal_wrapped(|ui| {
                            if button(ui, t(TextKey::Reconnect)).clicked() {
                                state.actions.push(UiAction::Reconnect);
                            }
                            if ui.button(t(TextKey::RestartEngine)).clicked() {
                                state.actions.push(UiAction::RestartEngine);
                            }
                        });
                    }
                } else {
                    ui.label(RichText::new(t(TextKey::SettingsOfflinePreview)).small());
                }
            });
            ui.add_space(8.0);

            // 4. Honest unavailable states for official features not wired in Rust desktop gateway
            settings_card(ui, roles, t(TextKey::SettingsCapabilitiesCard), |ui| {
                ui.label(RichText::new(t(TextKey::SettingsCapabilitiesIntro)).small());
                for (feature_cn, feature_tw, reason_cn, reason_tw) in [
                    (
                        "桌面插件中心（desktop-plugins）",
                        "桌面外掛中心（desktop-plugins）",
                        "暂不可用：当前 Rust 网关未提供插件目录安装与热加载接口",
                        "暫不可用：目前 Rust 閘道未提供外掛目錄安裝與熱載入介面",
                    ),
                    (
                        "桌面应用自动更新",
                        "桌面應用自動更新",
                        "暂不可用：当前版本由统一发布包管理，未接入在线自更新服务",
                        "暫不可用：目前版本由統一發佈套件管理，未接入線上自動更新服務",
                    ),
                    (
                        "实时预览与浏览器自动化桥",
                        "即時預覽與瀏覽器自動化橋接",
                        "暂不可用：未接入 preview.read / preview.act 渲染回调协议",
                        "暫不可用：未接入 preview.read / preview.act 渲染回呼協定",
                    ),
                    (
                        "交互式导览与连接器卡片",
                        "互動式導覽與連接器卡片",
                        "暂不可用：未接入 tour / setup_beat / connection.respond 协议",
                        "暫不可用：未接入 tour / setup_beat / connection.respond 協定",
                    ),
                    (
                        "自定义 YAML 主题与 Web 字体覆盖",
                        "自訂 YAML 主題與 Web 字體覆蓋",
                        "暂不可用：当前使用系统字体与内置无障碍双色主题",
                        "暫不可用：目前使用系統字體與內建無障礙雙色主題",
                    ),
                ] {
                    let feature = i18n::select(feature_cn, feature_tw);
                    let reason = i18n::select(reason_cn, reason_tw);
                    ui.horizontal_wrapped(|ui| {
                        egui::Frame::new()
                            .fill(roles.neutral_fill)
                            .corner_radius(4.0)
                            .inner_margin(egui::Margin::symmetric(6, 2))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(t(TextKey::SettingsBadgeUnavailable))
                                        .color(roles.neutral_text)
                                        .small()
                                        .strong(),
                                );
                            });
                        ui.label(format!("{feature} — {reason}"));
                    });
                }
            });
        });
}

fn settings_card(ui: &mut Ui, roles: palette::Roles, title: &str, body: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(roles.surface_card())
        .stroke(egui::Stroke::new(1.0, roles.frame))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).strong().size(15.0));
            ui.add_space(4.0);
            body(ui);
        });
}

fn about(ui: &mut Ui, state: &mut AppState) {
    let roles = current_roles(ui);
    egui::Frame::new()
        .fill(roles.surface_card())
        .stroke(egui::Stroke::new(1.0, roles.frame))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let app_title = t(TextKey::AppTitle);
            ui.heading(crate::tr_fmt!("关于 {app_title}", "關於 {app_title}"));
            ui.add_space(4.0);
            let pkg_version = env!("CARGO_PKG_VERSION");
            let pkg_license = env!("CARGO_PKG_LICENSE");
            let pkg_repo = env!("CARGO_PKG_REPOSITORY");
            ui.label(crate::tr_fmt!("版本 {pkg_version}", "版本 {pkg_version}"));
            ui.label(crate::tr_fmt!(
                "开源协议：{pkg_license}",
                "開源授權：{pkg_license}"
            ));
            ui.label(crate::tr_fmt!(
                "项目源码：{pkg_repo}",
                "專案原始碼：{pkg_repo}"
            ));
            listen_for_motto(ui, state);
            if state.motto_shown {
                ui.add_space(4.0);
                ui.label(t(TextKey::Motto));
            }
            ui.add_space(8.0);
            let back = button(ui, t(TextKey::Back));
            focus_once(state, &back);
            if back.clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                go(state, Screen::Home);
            }
        });
}

/// A button whose text is PLATINUM on its purple fill in every theme.
fn styled_button(label: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(label).color(palette::PLATINUM)).fill(palette::TYRIAN_PURPLE)
}

fn button(ui: &mut Ui, label: impl Into<String>) -> egui::Response {
    ui.add(styled_button(label))
}

fn nav_button(ui: &mut Ui, label: &str, active: bool) -> egui::Response {
    if active {
        button(ui, label)
    } else {
        ui.button(label)
    }
}

fn go(state: &mut AppState, screen: Screen) {
    state.screen = screen;
    state.focus_pending = true;
}

fn focus_once(state: &mut AppState, button: &egui::Response) {
    if std::mem::take(&mut state.focus_pending) {
        button.request_focus();
    }
}

fn update_ime_state(ui: &Ui, state: &mut AppState) {
    state.ime_active_this_frame = state.ime_composing;
    ui.input(|input| {
        for event in &input.events {
            if let Event::Ime(ime) = event {
                state.ime_active_this_frame = true;
                #[allow(deprecated)]
                match ime {
                    ImeEvent::Preedit { text, .. } => state.ime_composing = !text.is_empty(),
                    ImeEvent::Commit(_) | ImeEvent::Disabled => state.ime_composing = false,
                    _ => {}
                }
            }
        }
    });
}

/// Keeps the last few characters typed on the About screen.
fn listen_for_motto(ui: &Ui, state: &mut AppState) {
    ui.input(|input| {
        for event in &input.events {
            if let Event::Text(text) = event {
                state.typed.push_str(text);
            }
        }
    });
    let keep_from = state
        .typed
        .char_indices()
        .rev()
        .nth(MOTTO_KEY.len() - 1)
        .map_or(0, |(at, _)| at);
    state.typed.drain(..keep_from);
    state.motto_shown |= state.typed.eq_ignore_ascii_case(MOTTO_KEY);
}
