//! The eframe application: the screens in [`ui`], and the `--exit-after-first-frame`
//! hook used by start-up smoke tests.

use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::chat::{SessionLifecycle, SessionListEntry};
use crate::i18n;
use crate::onboarding::{OnboardingFlow, ProviderVerificationInput};
use crate::proposal_review::{
    ProposalDetailView, ProposalReviewAction, ProposalReviewState, ProposalSummaryItem,
};
use crate::terminal_pane::{TerminalPaneAction, TerminalPaneState};
use crate::ui::{SessionListState, UiAction};
use crate::{bridge, palette, ui};

const DEFAULT_VERIFY_RPC_TIMEOUT: Duration = Duration::from_secs(35);
const PTY_UNSUPPORTED_CODE: i64 = 5010;
const HOST_NOT_AVAILABLE_CODE: i64 = -32004;

/// Outcome of an off-paint `skills.proposals.*` JSON-RPC call tagged with its monotonic sequence
/// number so late responses from earlier selections never overwrite a newer selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProposalRpcOutcome {
    List {
        req_seq: u64,
        append: bool,
        result: Result<(Vec<ProposalSummaryItem>, Option<String>), String>,
    },
    Get {
        req_seq: u64,
        append_diff: bool,
        expected_revision_sha256: Option<String>,
        result: Result<ProposalDetailView, String>,
    },
    Drafted {
        req_seq: u64,
        result: Result<ProposalDetailView, String>,
    },
    Mutated {
        req_seq: u64,
        proposal_id: String,
        result: Result<(), String>,
    },
}

/// Applies `outcome` to `state` only if its `req_seq` matches `latest_seq`, preventing stale
/// out-of-order responses from overwriting a newer selection or list page.
pub fn apply_proposal_outcome(
    state: &mut ProposalReviewState,
    latest_seq: u64,
    outcome: ProposalRpcOutcome,
) -> bool {
    let seq = match &outcome {
        ProposalRpcOutcome::List { req_seq, .. }
        | ProposalRpcOutcome::Get { req_seq, .. }
        | ProposalRpcOutcome::Drafted { req_seq, .. }
        | ProposalRpcOutcome::Mutated { req_seq, .. } => *req_seq,
    };
    if seq != latest_seq {
        return false;
    }
    state.busy = false;
    match outcome {
        ProposalRpcOutcome::List {
            append,
            result: Ok((items, next_cursor)),
            ..
        } => {
            state.last_error = None;
            if append {
                state.items.extend(items);
            } else {
                state.items = items;
            }
            state.next_cursor = next_cursor;
        }
        ProposalRpcOutcome::Get {
            append_diff: true,
            expected_revision_sha256,
            result: Ok(detail),
            ..
        } => {
            state.last_error = None;
            let rev = expected_revision_sha256
                .as_deref()
                .unwrap_or(&detail.summary.revision_sha256);
            state.append_diff_chunk(
                rev,
                &detail.unified_diff,
                detail.truncated,
                detail.next_offset,
            );
        }
        ProposalRpcOutcome::Get {
            append_diff: false,
            result: Ok(detail),
            ..
        } => {
            state.last_error = None;
            state.selected = Some(detail);
        }
        ProposalRpcOutcome::Drafted {
            result: Ok(detail), ..
        } => {
            state.last_error = None;
            state
                .items
                .retain(|item| item.proposal_id != detail.summary.proposal_id);
            state.items.insert(0, detail.summary.clone());
            state.selected = Some(detail);
        }
        ProposalRpcOutcome::Mutated {
            proposal_id,
            result: Ok(()),
            ..
        } => {
            state.last_error = None;
            state.items.retain(|i| i.proposal_id != proposal_id);
            if state
                .selected
                .as_ref()
                .is_some_and(|s| s.summary.proposal_id == proposal_id)
            {
                state.selected = None;
            }
        }
        ProposalRpcOutcome::List {
            result: Err(err), ..
        }
        | ProposalRpcOutcome::Get {
            result: Err(err), ..
        }
        | ProposalRpcOutcome::Drafted {
            result: Err(err), ..
        }
        | ProposalRpcOutcome::Mutated {
            result: Err(err), ..
        } => {
            state.last_error = Some(err);
        }
    }
    true
}

/// Outcome of an off-paint `session.list` JSON-RPC call tagged with a monotonic sequence number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionListRpcOutcome {
    pub req_seq: u64,
    pub result: Result<Vec<SessionListEntry>, String>,
}

/// Applies a `session.list` response only if its `req_seq` matches `latest_seq`.
pub fn apply_session_list_outcome(
    state: &mut SessionListState,
    latest_seq: u64,
    outcome: SessionListRpcOutcome,
) -> bool {
    if outcome.req_seq != latest_seq {
        return false;
    }
    state.busy = false;
    match outcome.result {
        Ok(items) => {
            state.last_error = None;
            state.items = items;
        }
        Err(err) => {
            state.last_error = Some(err);
        }
    }
    true
}

/// Outcome of an off-paint `terminal.*` JSON-RPC call tagged with a monotonic sequence number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalRpcOutcome {
    Opened {
        req_seq: u64,
        result: Result<TerminalOpenResult, TerminalRpcError>,
    },
    Output {
        req_seq: u64,
        result: Result<TerminalReadResult, TerminalRpcError>,
    },
    Detached {
        req_seq: u64,
        result: Result<(), TerminalRpcError>,
    },
    Closed {
        req_seq: u64,
        result: Result<(), TerminalRpcError>,
    },
}

/// Parsed response from `terminal.open` plus an optional initial output snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalOpenResult {
    pub pty_id: String,
    pub attachment_generation: u64,
    pub initial_output: String,
    pub next_seq: u64,
    pub truncated: bool,
}

/// Parsed response from `terminal.read_since`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalReadResult {
    pub output: String,
    pub next_seq: u64,
    pub truncated: bool,
}

/// Classified error from `terminal.*` RPCs so unsupported platforms render a dedicated notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalRpcError {
    Unsupported(String),
    Failed(String),
}

/// Applies a `terminal.*` response only if its `req_seq` matches `latest_seq`.
pub fn apply_terminal_outcome(
    state: &mut TerminalPaneState,
    latest_seq: u64,
    outcome: TerminalRpcOutcome,
) -> bool {
    let seq = match &outcome {
        TerminalRpcOutcome::Opened { req_seq, .. }
        | TerminalRpcOutcome::Output { req_seq, .. }
        | TerminalRpcOutcome::Detached { req_seq, .. }
        | TerminalRpcOutcome::Closed { req_seq, .. } => *req_seq,
    };
    if seq != latest_seq {
        return false;
    }
    state.busy = false;
    match outcome {
        TerminalRpcOutcome::Opened {
            result: Ok(opened), ..
        } => {
            state.unsupported_reason = None;
            state.last_error = None;
            state.pty_id = Some(opened.pty_id);
            state.attachment_generation = opened.attachment_generation;
            state.since_seq = opened.next_seq;
            if opened.truncated {
                state.truncated = true;
            }
            if !opened.initial_output.is_empty() {
                state.append_output(&opened.initial_output);
            }
        }
        TerminalRpcOutcome::Output {
            result: Ok(chunk), ..
        } => {
            state.last_error = None;
            state.since_seq = chunk.next_seq;
            if chunk.truncated {
                state.truncated = true;
            }
            if !chunk.output.is_empty() {
                state.append_output(&chunk.output);
            }
        }
        TerminalRpcOutcome::Detached { result: Ok(()), .. } => {
            state.last_error = None;
            state.pty_id = None;
            state.attachment_generation = 0;
            state.since_seq = 0;
        }
        TerminalRpcOutcome::Closed { result: Ok(()), .. } => {
            state.last_error = None;
            state.pty_id = None;
            state.attachment_generation = 0;
            state.since_seq = 0;
            state.clear_output();
        }
        TerminalRpcOutcome::Opened {
            result: Err(TerminalRpcError::Unsupported(reason)),
            ..
        }
        | TerminalRpcOutcome::Output {
            result: Err(TerminalRpcError::Unsupported(reason)),
            ..
        }
        | TerminalRpcOutcome::Detached {
            result: Err(TerminalRpcError::Unsupported(reason)),
            ..
        }
        | TerminalRpcOutcome::Closed {
            result: Err(TerminalRpcError::Unsupported(reason)),
            ..
        } => {
            state.pty_id = None;
            state.attachment_generation = 0;
            state.since_seq = 0;
            state.last_error = None;
            state.unsupported_reason = Some(reason);
        }
        TerminalRpcOutcome::Opened {
            result: Err(TerminalRpcError::Failed(err)),
            ..
        }
        | TerminalRpcOutcome::Output {
            result: Err(TerminalRpcError::Failed(err)),
            ..
        }
        | TerminalRpcOutcome::Detached {
            result: Err(TerminalRpcError::Failed(err)),
            ..
        }
        | TerminalRpcOutcome::Closed {
            result: Err(TerminalRpcError::Failed(err)),
            ..
        } => {
            state.last_error = Some(err);
        }
    }
    true
}

/// Off-paint provider verification handler invoked on a background thread.
pub type ProviderVerifier =
    Arc<dyn Fn(ProviderVerificationInput) -> Result<(), String> + Send + Sync>;

pub struct DesktopApp {
    state: ui::AppState,
    home: Option<PathBuf>,
    bridge: Option<bridge::Bridge>,
    provider_verifier: Option<ProviderVerifier>,
    verify_tx: mpsc::Sender<(u64, Result<(), String>)>,
    verify_rx: mpsc::Receiver<(u64, Result<(), String>)>,
    proposal_tx: mpsc::Sender<ProposalRpcOutcome>,
    proposal_rx: mpsc::Receiver<ProposalRpcOutcome>,
    proposal_req_seq: u64,
    session_list_tx: mpsc::Sender<SessionListRpcOutcome>,
    session_list_rx: mpsc::Receiver<SessionListRpcOutcome>,
    session_list_req_seq: u64,
    terminal_tx: mpsc::Sender<TerminalRpcOutcome>,
    terminal_rx: mpsc::Receiver<TerminalRpcOutcome>,
    terminal_req_seq: u64,
    terminal_session_id: Option<String>,
    verify_timeout: Duration,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    last_confirmed_seq: u64,
    exit_after_first_frame: bool,
    reported: bool,
    close_blocked: bool,
}

/// The window's size, title and event loop.
pub fn native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(ui::TITLE)
            .with_inner_size([1024.0, 680.0])
            .with_min_inner_size([520.0, 360.0])
            // No icon of our own yet; an empty one keeps the toolkit's off the window.
            .with_icon(std::sync::Arc::new(egui::IconData::default())),
        // winit prefers Wayland whenever WAYLAND_DISPLAY is set, and a
        // dependency links the Wayland back end in; this app runs on X11
        // (XWayland on a Wayland desktop) until native Wayland is tested.
        #[cfg(target_os = "linux")]
        event_loop_builder: Some(Box::new(|builder| {
            use winit::platform::x11::EventLoopBuilderExtX11;
            builder.with_x11();
        })),
        ..Default::default()
    }
}

impl DesktopApp {
    pub fn new(state: ui::AppState, exit_after_first_frame: bool) -> Self {
        let (verify_tx, verify_rx) = mpsc::channel();
        let (proposal_tx, proposal_rx) = mpsc::channel();
        let (session_list_tx, session_list_rx) = mpsc::channel();
        let (terminal_tx, terminal_rx) = mpsc::channel();
        Self {
            state,
            home: None,
            bridge: None,
            provider_verifier: None,
            verify_tx,
            verify_rx,
            proposal_tx,
            proposal_rx,
            proposal_req_seq: 0,
            session_list_tx,
            session_list_rx,
            session_list_req_seq: 0,
            terminal_tx,
            terminal_rx,
            terminal_req_seq: 0,
            terminal_session_id: None,
            verify_timeout: DEFAULT_VERIFY_RPC_TIMEOUT,
            wake: None,
            last_confirmed_seq: 0,
            exit_after_first_frame,
            reported: false,
            close_blocked: false,
        }
    }

    /// Configures the initial onboarding flow (for first-run or explicit policy gating).
    pub fn with_onboarding(mut self, onboarding: OnboardingFlow) -> Self {
        self.state.onboarding = onboarding;
        self
    }

    /// Attaches an off-paint provider verification handler for onboarding.
    pub fn with_provider_verifier(mut self, verifier: ProviderVerifier) -> Self {
        self.provider_verifier = Some(verifier);
        self
    }

    /// Overrides the bounded deadline for off-paint `provider.verify_key` replies.
    pub fn with_verify_timeout(mut self, timeout: Duration) -> Self {
        self.verify_timeout = timeout;
        self
    }

    /// Attaches a live [`bridge::Bridge`] after UI construction, keeping unit tests and
    /// `--exit-after-first-frame` decoupled from engine startup.
    pub fn with_bridge(mut self, bridge: bridge::Bridge) -> Self {
        self.state.engine_status = Some(bridge.status());
        self.state.gateway_ownership = Some(bridge.ownership());
        self.state.chat = Some(bridge.chat_snapshot());
        self.bridge = Some(bridge);
        self
    }

    /// Builds the desktop app for production or smoke-test startup. When
    /// `exit_after_first_frame` is true, no engine bridge or onboarding modal is started.
    pub fn build(
        ctx: &egui::Context,
        fonts: Option<egui::FontDefinitions>,
        home: &Path,
        exit_after_first_frame: bool,
    ) -> Self {
        let lang = i18n::load_language_preference(home);
        i18n::set_language(lang);
        let config = (!exit_after_first_frame).then(|| crate::engine::Config::discover(home));
        let mut app = Self::build_from(ctx, fonts, config, exit_after_first_frame);
        app.home = Some(home.to_path_buf());
        app.state.language = lang;
        if exit_after_first_frame {
            return app;
        }
        app.with_onboarding(crate::onboarding::detect_initial_onboarding(home))
    }

    /// Builds the desktop app in either owned-ephemeral or attached-shared gateway mode.
    pub fn build_for_mode(
        ctx: &egui::Context,
        fonts: Option<egui::FontDefinitions>,
        home: &Path,
        attach_gateway: bool,
        exit_after_first_frame: bool,
    ) -> Self {
        if attach_gateway {
            let provider = Arc::new(crate::engine::LocalSocketProvider::new(home.to_path_buf()));
            Self::build_attached(ctx, fonts, home, provider, exit_after_first_frame)
        } else {
            Self::build(ctx, fonts, home, exit_after_first_frame)
        }
    }

    /// Builds the desktop app attached to an existing shared persistent gateway without
    /// spawning or taking process ownership of it.
    pub fn build_attached(
        ctx: &egui::Context,
        fonts: Option<egui::FontDefinitions>,
        home: &Path,
        provider: Arc<dyn crate::engine::SharedProvider>,
        exit_after_first_frame: bool,
    ) -> Self {
        let lang = i18n::load_language_preference(home);
        i18n::set_language(lang);
        let wake_ctx = ctx.clone();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || wake_ctx.request_repaint());
        let mut app = Self::new(ui::setup(ctx, fonts), exit_after_first_frame);
        app.home = Some(home.to_path_buf());
        app.state.language = lang;
        app.wake = Some(Arc::clone(&wake));
        if exit_after_first_frame {
            return app;
        }
        app.with_bridge(bridge::Bridge::attach_shared(provider, wake))
            .with_onboarding(crate::onboarding::detect_initial_onboarding(home))
    }

    /// Builds the desktop app from an optional resolved engine config.
    pub fn build_from(
        ctx: &egui::Context,
        fonts: Option<egui::FontDefinitions>,
        config: Option<Result<crate::engine::Config, String>>,
        exit_after_first_frame: bool,
    ) -> Self {
        let wake_ctx = ctx.clone();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || wake_ctx.request_repaint());
        let mut app = Self::new(ui::setup(ctx, fonts), exit_after_first_frame);
        app.wake = Some(Arc::clone(&wake));
        let Some(config) = config else {
            return app;
        };
        app.with_bridge(bridge::Bridge::start_from(config, wake))
    }

    /// Mutable access to the UI state for deterministic integration tests.
    pub fn state_mut(&mut self) -> &mut ui::AppState {
        &mut self.state
    }

    fn sync_from_bridge(&mut self, closing: bool) {
        while let Ok((request_id, outcome)) = self.verify_rx.try_recv() {
            self.state
                .onboarding
                .apply_verification_result(request_id, outcome);
        }
        while let Ok(outcome) = self.proposal_rx.try_recv() {
            let drafted_skill = match &outcome {
                ProposalRpcOutcome::Drafted {
                    result: Ok(detail), ..
                } => Some((
                    detail.summary.target_skill_id.clone(),
                    detail.summary.proposal_id.clone(),
                )),
                _ => None,
            };
            if apply_proposal_outcome(&mut self.state.proposals, self.proposal_req_seq, outcome) {
                if let Some((skill_id, proposal_id)) = drafted_skill {
                    self.state.learn_draft.description.clear();
                    self.state.learn_draft.target_skill.clear();
                    self.state.learn_draft.last_notice = Some(crate::tr_fmt!(
                        "已起草待审阅提案 {proposal_id}（目标技能：{skill_id}）。请核对上方差异后点击「批准」使其生效。",
                        "已起草待審閱提案 {proposal_id}（目標技能：{skill_id}）。請核對上方差異後點擊「核准」使其生效。"
                    ));
                }
            }
        }
        while let Ok(outcome) = self.session_list_rx.try_recv() {
            apply_session_list_outcome(
                &mut self.state.sessions,
                self.session_list_req_seq,
                outcome,
            );
        }
        let mut trigger_initial_terminal_read = false;
        while let Ok(outcome) = self.terminal_rx.try_recv() {
            let opened_ok = matches!(&outcome, TerminalRpcOutcome::Opened { result: Ok(_), .. });
            if apply_terminal_outcome(&mut self.state.terminal, self.terminal_req_seq, outcome)
                && opened_ok
            {
                trigger_initial_terminal_read = true;
            }
        }
        if trigger_initial_terminal_read {
            self.dispatch_terminal_action(TerminalPaneAction::Refresh);
        }
        let Some(bridge) = &self.bridge else {
            return;
        };
        self.state.engine_status = Some(bridge.status());
        self.state.gateway_ownership = Some(bridge.ownership());
        let showing_chat =
            !closing && self.state.screen == ui::Screen::Home && !self.state.onboarding.is_active();
        let snap = bridge.chat_for_frame(showing_chat);
        let ready_sid = match &snap.lifecycle {
            SessionLifecycle::Ready { session_id, .. } => Some(session_id.as_str()),
            _ => None,
        };
        if let Some(bound_sid) = self.terminal_session_id.as_deref() {
            if ready_sid != Some(bound_sid) {
                self.terminal_req_seq = self.terminal_req_seq.saturating_add(1);
                self.terminal_session_id = None;
                self.state.terminal.pty_id = None;
                self.state.terminal.attachment_generation = 0;
                self.state.terminal.since_seq = 0;
                self.state.terminal.busy = false;
                self.state.terminal.last_error = None;
            }
        }
        if snap.confirmed_seq > self.last_confirmed_seq {
            self.last_confirmed_seq = snap.confirmed_seq;
            if snap.confirmed_prompt.as_deref() == Some(self.state.composer.as_str()) {
                self.state.composer.clear();
            }
        }
        self.state.chat = Some(snap);
    }

    fn dispatch_actions(&mut self) {
        let actions = self.state.take_actions();
        for action in actions {
            match action {
                UiAction::VerifyProvider(req) => {
                    if !self.state.onboarding.can_dispatch_request(&req) {
                        continue;
                    }
                    let request_id = req.request_id();
                    if let Some(verifier) = &self.provider_verifier {
                        let verifier = Arc::clone(verifier);
                        let tx = self.verify_tx.clone();
                        let wake = self.wake.clone();
                        std::thread::spawn(move || {
                            let outcome = verifier(req);
                            let _ = tx.send((request_id, outcome));
                            if let Some(wake) = wake {
                                wake();
                            }
                        });
                    } else if let Some(reply) = self.bridge.as_ref().and_then(|bridge| {
                        bridge.request::<serde_json::Value>(
                            "provider.verify_key",
                            verify_key_rpc_params(&req),
                        )
                    }) {
                        let tx = self.verify_tx.clone();
                        let wake = self.wake.clone();
                        let timeout = self.verify_timeout;
                        std::thread::spawn(move || {
                            let outcome = wait_verify_reply(reply, timeout);
                            let _ = tx.send((request_id, outcome));
                            if let Some(wake) = wake {
                                wake();
                            }
                        });
                    } else {
                        self.state.onboarding.apply_verification_result(
                            request_id,
                            Err("服务商校验服务尚未连接。".to_string()),
                        );
                    }
                }
                UiAction::Submit(text) => {
                    if let Some(bridge) = &self.bridge {
                        let _ = bridge.submit_prompt(&text);
                    }
                }
                UiAction::InterruptTurn => {
                    if let Some(bridge) = &self.bridge {
                        let _ = bridge.interrupt_turn();
                    }
                }
                UiAction::ResolveUncertainty => {
                    if let Some(bridge) = &self.bridge {
                        bridge.resolve_uncertainty();
                    }
                }
                UiAction::Reconnect => {
                    if let Some(bridge) = &self.bridge {
                        let _ = bridge.reconnect();
                    }
                }
                UiAction::RestartEngine => {
                    if let Some(bridge) = &self.bridge {
                        let _ = bridge.restart_engine();
                    }
                }
                UiAction::NewSession => {
                    if let Some(bridge) = &self.bridge {
                        let _ = bridge.start_new_session();
                    }
                }
                UiAction::RefreshSessions => {
                    self.dispatch_session_list();
                }
                UiAction::ResumeSession(session_id) => {
                    if let Some(bridge) = &self.bridge {
                        let _ = bridge.resume_session(session_id);
                    }
                }
                UiAction::RefreshProposals => {
                    self.dispatch_proposal_list(None, false);
                }
                UiAction::ProposalReview(act) => {
                    self.dispatch_proposal_action(act);
                }
                UiAction::Terminal(act) => {
                    self.dispatch_terminal_action(act);
                }
                UiAction::UpdateSessionDefaults(patch) => {
                    if let Some(bridge) = &self.bridge {
                        let _ = bridge.update_session_defaults(patch);
                    }
                }
                UiAction::SetLanguage(lang) => {
                    i18n::set_language(lang);
                    self.state.language = lang;
                    if let Some(home) = &self.home {
                        let _ = i18n::save_language_preference(home, lang);
                    }
                }
            }
        }
    }

    fn active_ready_session_id(&self) -> Option<String> {
        self.state.chat.as_ref().and_then(|c| match &c.lifecycle {
            SessionLifecycle::Ready { session_id, .. } => Some(session_id.clone()),
            _ => None,
        })
    }

    fn dispatch_session_list(&mut self) {
        self.session_list_req_seq = self.session_list_req_seq.saturating_add(1);
        let req_seq = self.session_list_req_seq;
        let Some(reply) = self.bridge.as_ref().and_then(|b| {
            b.request::<serde_json::Value>(
                "session.list",
                serde_json::json!({ "limit": 50, "offset": 0 }),
            )
        }) else {
            apply_session_list_outcome(
                &mut self.state.sessions,
                req_seq,
                SessionListRpcOutcome {
                    req_seq,
                    result: Err("网关尚未连接。".into()),
                },
            );
            return;
        };
        self.state.sessions.busy = true;
        let tx = self.session_list_tx.clone();
        let wake = self.wake.clone();
        let timeout = self.verify_timeout;
        std::thread::spawn(move || {
            let result = wait_rpc_reply(reply, timeout).and_then(parse_session_list_response);
            let _ = tx.send(SessionListRpcOutcome { req_seq, result });
            if let Some(wake) = wake {
                wake();
            }
        });
    }

    fn dispatch_terminal_action(&mut self, action: TerminalPaneAction) {
        self.terminal_req_seq = self.terminal_req_seq.saturating_add(1);
        let req_seq = self.terminal_req_seq;
        let Some(session_id) = self.active_ready_session_id() else {
            apply_terminal_outcome(
                &mut self.state.terminal,
                req_seq,
                TerminalRpcOutcome::Output {
                    req_seq,
                    result: Err(TerminalRpcError::Failed("当前尚未建立可用会话。".into())),
                },
            );
            return;
        };
        let Some(bridge) = self.bridge.as_ref() else {
            apply_terminal_outcome(
                &mut self.state.terminal,
                req_seq,
                TerminalRpcOutcome::Output {
                    req_seq,
                    result: Err(TerminalRpcError::Failed("网关尚未连接。".into())),
                },
            );
            return;
        };

        match action {
            TerminalPaneAction::Open => {
                let params = serde_json::json!({
                    "session_id": session_id,
                    "cols": 80,
                    "rows": 24,
                });
                let Some(reply) = bridge.request::<serde_json::Value>("terminal.open", params)
                else {
                    apply_terminal_outcome(
                        &mut self.state.terminal,
                        req_seq,
                        TerminalRpcOutcome::Opened {
                            req_seq,
                            result: Err(TerminalRpcError::Failed("网关尚未连接。".into())),
                        },
                    );
                    return;
                };
                self.terminal_session_id = Some(session_id);
                self.state.terminal.busy = true;
                let tx = self.terminal_tx.clone();
                let wake = self.wake.clone();
                let timeout = self.verify_timeout;
                std::thread::spawn(move || {
                    let result =
                        wait_terminal_reply(reply, timeout).and_then(parse_terminal_open_response);
                    let _ = tx.send(TerminalRpcOutcome::Opened { req_seq, result });
                    if let Some(wake) = wake {
                        wake();
                    }
                });
            }
            TerminalPaneAction::Refresh => {
                let Some(pty_id) = self.state.terminal.pty_id.clone() else {
                    apply_terminal_outcome(
                        &mut self.state.terminal,
                        req_seq,
                        TerminalRpcOutcome::Output {
                            req_seq,
                            result: Err(TerminalRpcError::Failed(
                                "请先点击「打开终端」建立本地 PTY 会话。".into(),
                            )),
                        },
                    );
                    return;
                };
                let params = serde_json::json!({
                    "session_id": session_id,
                    "pty_id": pty_id,
                    "attachment_generation": self.state.terminal.attachment_generation,
                    "since_seq": self.state.terminal.since_seq,
                });
                let Some(reply) =
                    bridge.request::<serde_json::Value>("terminal.read_since", params)
                else {
                    apply_terminal_outcome(
                        &mut self.state.terminal,
                        req_seq,
                        TerminalRpcOutcome::Output {
                            req_seq,
                            result: Err(TerminalRpcError::Failed("网关尚未连接。".into())),
                        },
                    );
                    return;
                };
                self.state.terminal.busy = true;
                let tx = self.terminal_tx.clone();
                let wake = self.wake.clone();
                let timeout = self.verify_timeout;
                std::thread::spawn(move || {
                    let result =
                        wait_terminal_reply(reply, timeout).and_then(parse_terminal_read_response);
                    let _ = tx.send(TerminalRpcOutcome::Output { req_seq, result });
                    if let Some(wake) = wake {
                        wake();
                    }
                });
            }
            TerminalPaneAction::SendInput(data) => {
                let Some(pty_id) = self.state.terminal.pty_id.clone() else {
                    apply_terminal_outcome(
                        &mut self.state.terminal,
                        req_seq,
                        TerminalRpcOutcome::Output {
                            req_seq,
                            result: Err(TerminalRpcError::Failed(
                                "请先点击「打开终端」建立本地 PTY 会话。".into(),
                            )),
                        },
                    );
                    return;
                };
                let generation = self.state.terminal.attachment_generation;
                let since_seq = self.state.terminal.since_seq;
                let write_params = serde_json::json!({
                    "session_id": session_id,
                    "pty_id": pty_id,
                    "attachment_generation": generation,
                    "data": data,
                });
                let read_params = serde_json::json!({
                    "session_id": session_id,
                    "pty_id": pty_id,
                    "attachment_generation": generation,
                    "since_seq": since_seq,
                });
                let Some(write_reply) =
                    bridge.request::<serde_json::Value>("terminal.write", write_params)
                else {
                    apply_terminal_outcome(
                        &mut self.state.terminal,
                        req_seq,
                        TerminalRpcOutcome::Output {
                            req_seq,
                            result: Err(TerminalRpcError::Failed("网关尚未连接。".into())),
                        },
                    );
                    return;
                };
                let read_reply =
                    bridge.request::<serde_json::Value>("terminal.read_since", read_params);
                self.state.terminal.busy = true;
                let tx = self.terminal_tx.clone();
                let wake = self.wake.clone();
                let timeout = self.verify_timeout;
                std::thread::spawn(move || {
                    let result = match wait_terminal_reply(write_reply, timeout) {
                        Ok(_) => {
                            if let Some(read_reply) = read_reply {
                                wait_terminal_reply(read_reply, timeout)
                                    .and_then(parse_terminal_read_response)
                            } else {
                                Ok(TerminalReadResult {
                                    output: String::new(),
                                    next_seq: since_seq,
                                    truncated: false,
                                })
                            }
                        }
                        Err(err) => Err(err),
                    };
                    let _ = tx.send(TerminalRpcOutcome::Output { req_seq, result });
                    if let Some(wake) = wake {
                        wake();
                    }
                });
            }
            TerminalPaneAction::Detach => {
                let Some(pty_id) = self.state.terminal.pty_id.clone() else {
                    return;
                };
                let params = serde_json::json!({
                    "session_id": session_id,
                    "pty_id": pty_id,
                    "attachment_generation": self.state.terminal.attachment_generation,
                });
                let Some(reply) = bridge.request::<serde_json::Value>("terminal.detach", params)
                else {
                    apply_terminal_outcome(
                        &mut self.state.terminal,
                        req_seq,
                        TerminalRpcOutcome::Detached {
                            req_seq,
                            result: Err(TerminalRpcError::Failed("网关尚未连接。".into())),
                        },
                    );
                    return;
                };
                self.state.terminal.busy = true;
                let tx = self.terminal_tx.clone();
                let wake = self.wake.clone();
                let timeout = self.verify_timeout;
                std::thread::spawn(move || {
                    let result = wait_terminal_reply(reply, timeout).map(|_| ());
                    let _ = tx.send(TerminalRpcOutcome::Detached { req_seq, result });
                    if let Some(wake) = wake {
                        wake();
                    }
                });
            }
            TerminalPaneAction::Close => {
                let Some(pty_id) = self.state.terminal.pty_id.clone() else {
                    self.state.terminal.clear_output();
                    return;
                };
                let params = serde_json::json!({
                    "session_id": session_id,
                    "pty_id": pty_id,
                    "attachment_generation": self.state.terminal.attachment_generation,
                });
                let Some(reply) = bridge.request::<serde_json::Value>("terminal.close", params)
                else {
                    apply_terminal_outcome(
                        &mut self.state.terminal,
                        req_seq,
                        TerminalRpcOutcome::Closed {
                            req_seq,
                            result: Err(TerminalRpcError::Failed("网关尚未连接。".into())),
                        },
                    );
                    return;
                };
                self.state.terminal.busy = true;
                let tx = self.terminal_tx.clone();
                let wake = self.wake.clone();
                let timeout = self.verify_timeout;
                std::thread::spawn(move || {
                    let result = wait_terminal_reply(reply, timeout).map(|_| ());
                    let _ = tx.send(TerminalRpcOutcome::Closed { req_seq, result });
                    if let Some(wake) = wake {
                        wake();
                    }
                });
            }
        }
    }

    fn dispatch_proposal_list(&mut self, cursor: Option<String>, append: bool) {
        self.proposal_req_seq = self.proposal_req_seq.saturating_add(1);
        let req_seq = self.proposal_req_seq;
        let params = match cursor {
            Some(c) => serde_json::json!({ "cursor": c }),
            None => serde_json::json!({}),
        };
        let Some(reply) = self
            .bridge
            .as_ref()
            .and_then(|b| b.request::<serde_json::Value>("skills.proposals.list", params))
        else {
            apply_proposal_outcome(
                &mut self.state.proposals,
                req_seq,
                ProposalRpcOutcome::List {
                    req_seq,
                    append,
                    result: Err("网关尚未连接。".into()),
                },
            );
            return;
        };
        self.state.proposals.busy = true;
        let tx = self.proposal_tx.clone();
        let wake = self.wake.clone();
        let timeout = self.verify_timeout;
        std::thread::spawn(move || {
            let result = wait_rpc_reply(reply, timeout).and_then(parse_proposal_list_response);
            let _ = tx.send(ProposalRpcOutcome::List {
                req_seq,
                append,
                result,
            });
            if let Some(wake) = wake {
                wake();
            }
        });
    }

    fn dispatch_proposal_action(&mut self, action: ProposalReviewAction) {
        match action {
            ProposalReviewAction::LoadMore { cursor } => {
                self.dispatch_proposal_list(Some(cursor), true);
            }
            ProposalReviewAction::Select {
                proposal_id,
                revision_sha256,
            } => {
                self.dispatch_proposal_get(proposal_id, revision_sha256, 0, false);
            }
            ProposalReviewAction::LoadMoreDiff {
                proposal_id,
                revision_sha256,
                offset,
            } => {
                self.dispatch_proposal_get(proposal_id, revision_sha256, offset, true);
            }
            ProposalReviewAction::Approve {
                proposal_id,
                revision_sha256,
            } => {
                self.dispatch_proposal_mutate(
                    "skills.proposals.approve",
                    proposal_id,
                    revision_sha256,
                );
            }
            ProposalReviewAction::Reject {
                proposal_id,
                revision_sha256,
            } => {
                self.dispatch_proposal_mutate(
                    "skills.proposals.reject",
                    proposal_id,
                    revision_sha256,
                );
            }
            ProposalReviewAction::DraftLearn {
                description,
                target_skill,
            } => {
                self.dispatch_proposal_draft(description, target_skill);
            }
        }
    }

    fn dispatch_proposal_draft(&mut self, description: String, target_skill: Option<String>) {
        self.proposal_req_seq = self.proposal_req_seq.saturating_add(1);
        let req_seq = self.proposal_req_seq;
        let params = proposal_draft_rpc_params(&description, target_skill.as_deref());
        let Some(reply) = self
            .bridge
            .as_ref()
            .and_then(|b| b.request::<serde_json::Value>("skills.proposals.draft", params))
        else {
            apply_proposal_outcome(
                &mut self.state.proposals,
                req_seq,
                ProposalRpcOutcome::Drafted {
                    req_seq,
                    result: Err(i18n::select("网关尚未连接。", "閘道尚未連線。").into()),
                },
            );
            return;
        };
        self.state.proposals.busy = true;
        let tx = self.proposal_tx.clone();
        let wake = self.wake.clone();
        let timeout = self.verify_timeout;
        std::thread::spawn(move || {
            let result = wait_rpc_reply(reply, timeout).and_then(parse_proposal_detail_response);
            let _ = tx.send(ProposalRpcOutcome::Drafted { req_seq, result });
            if let Some(wake) = wake {
                wake();
            }
        });
    }

    fn dispatch_proposal_get(
        &mut self,
        proposal_id: String,
        revision_sha256: String,
        diff_offset: usize,
        append_diff: bool,
    ) {
        self.proposal_req_seq = self.proposal_req_seq.saturating_add(1);
        let req_seq = self.proposal_req_seq;
        let params = proposal_get_rpc_params(&proposal_id, &revision_sha256, diff_offset);
        let Some(reply) = self
            .bridge
            .as_ref()
            .and_then(|b| b.request::<serde_json::Value>("skills.proposals.get", params))
        else {
            apply_proposal_outcome(
                &mut self.state.proposals,
                req_seq,
                ProposalRpcOutcome::Get {
                    req_seq,
                    append_diff,
                    expected_revision_sha256: Some(revision_sha256),
                    result: Err("网关尚未连接。".into()),
                },
            );
            return;
        };
        self.state.proposals.busy = true;
        let tx = self.proposal_tx.clone();
        let wake = self.wake.clone();
        let timeout = self.verify_timeout;
        std::thread::spawn(move || {
            let result = wait_rpc_reply(reply, timeout).and_then(parse_proposal_detail_response);
            let _ = tx.send(ProposalRpcOutcome::Get {
                req_seq,
                append_diff,
                expected_revision_sha256: Some(revision_sha256),
                result,
            });
            if let Some(wake) = wake {
                wake();
            }
        });
    }

    fn dispatch_proposal_mutate(
        &mut self,
        method: &'static str,
        proposal_id: String,
        revision_sha256: String,
    ) {
        self.proposal_req_seq = self.proposal_req_seq.saturating_add(1);
        let req_seq = self.proposal_req_seq;
        let params = proposal_mutation_rpc_params(&proposal_id, &revision_sha256);
        let Some(reply) = self
            .bridge
            .as_ref()
            .and_then(|b| b.request::<serde_json::Value>(method, params))
        else {
            apply_proposal_outcome(
                &mut self.state.proposals,
                req_seq,
                ProposalRpcOutcome::Mutated {
                    req_seq,
                    proposal_id,
                    result: Err("网关尚未连接。".into()),
                },
            );
            return;
        };
        self.state.proposals.busy = true;
        let tx = self.proposal_tx.clone();
        let wake = self.wake.clone();
        let timeout = self.verify_timeout;
        std::thread::spawn(move || {
            let result = wait_rpc_reply(reply, timeout).map(|_| ());
            let _ = tx.send(ProposalRpcOutcome::Mutated {
                req_seq,
                proposal_id,
                result,
            });
            if let Some(wake) = wake {
                wake();
            }
        });
    }
}

/// Builds `skills.proposals.get` JSON-RPC params mapping `revision_sha256` to
/// `expected_revision_sha256` and including `diff_offset`.
pub fn proposal_get_rpc_params(
    proposal_id: &str,
    revision_sha256: &str,
    diff_offset: usize,
) -> serde_json::Value {
    serde_json::json!({
        "proposal_id": proposal_id,
        "expected_revision_sha256": revision_sha256,
        "diff_offset": diff_offset,
    })
}

/// Builds `skills.proposals.approve` / `skills.proposals.reject` JSON-RPC params mapping
/// `revision_sha256` to `expected_revision_sha256`.
pub fn proposal_mutation_rpc_params(proposal_id: &str, revision_sha256: &str) -> serde_json::Value {
    serde_json::json!({
        "proposal_id": proposal_id,
        "expected_revision_sha256": revision_sha256,
    })
}

/// Builds `skills.proposals.draft` JSON-RPC params for desktop `/learn` drafting.
pub fn proposal_draft_rpc_params(
    description: &str,
    target_skill: Option<&str>,
) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    map.insert(
        "description".into(),
        serde_json::Value::String(description.to_owned()),
    );
    if let Some(target) = target_skill.map(str::trim).filter(|s| !s.is_empty()) {
        map.insert(
            "target_skill_id".into(),
            serde_json::Value::String(target.to_owned()),
        );
    }
    serde_json::Value::Object(map)
}

fn wait_rpc_reply(
    mut reply: crate::client::Reply<serde_json::Value>,
    timeout: Duration,
) -> Result<serde_json::Value, String> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(result) = reply.poll() {
            return result.map_err(|e| e.to_string());
        }
        if Instant::now() >= deadline {
            return Err("等待网关响应超时。".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_terminal_reply(
    mut reply: crate::client::Reply<serde_json::Value>,
    timeout: Duration,
) -> Result<serde_json::Value, TerminalRpcError> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(result) = reply.poll() {
            return result.map_err(|err| match err {
                crate::client::Error::Rpc { code, message }
                    if code == PTY_UNSUPPORTED_CODE || code == HOST_NOT_AVAILABLE_CODE =>
                {
                    TerminalRpcError::Unsupported(message)
                }
                other => TerminalRpcError::Failed(other.to_string()),
            });
        }
        if Instant::now() >= deadline {
            return Err(TerminalRpcError::Failed("等待终端网关响应超时。".into()));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Parses a `session.list` JSON-RPC response payload into summary rows.
pub fn parse_session_list_response(
    val: serde_json::Value,
) -> Result<Vec<SessionListEntry>, String> {
    let rows = val
        .get("sessions")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "session.list 响应缺少 'sessions' 数组".to_owned())?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(id) = row
            .get("id")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let title = row
            .get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let preview = row
            .get("preview")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let message_count = row
            .get("message_count")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let source = row
            .get("source")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        out.push(SessionListEntry {
            id: id.to_owned(),
            title,
            preview,
            message_count,
            source,
        });
    }
    Ok(out)
}

fn parse_terminal_open_response(
    val: serde_json::Value,
) -> Result<TerminalOpenResult, TerminalRpcError> {
    let pty_id = val
        .get("pty_id")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| TerminalRpcError::Failed("terminal.open 响应缺少 'pty_id' 字段".to_owned()))?
        .to_owned();
    let attachment_generation = val
        .get("attachment_generation")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    Ok(TerminalOpenResult {
        pty_id,
        attachment_generation,
        initial_output: String::new(),
        next_seq: 0,
        truncated: false,
    })
}

fn parse_terminal_read_response(
    val: serde_json::Value,
) -> Result<TerminalReadResult, TerminalRpcError> {
    let output = val
        .get("output")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let next_seq = val
        .get("next_seq")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let truncated = val
        .get("truncated")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    Ok(TerminalReadResult {
        output,
        next_seq,
        truncated,
    })
}

fn parse_summary_item(v: &serde_json::Value) -> Result<ProposalSummaryItem, String> {
    let str_field = |k: &str| {
        v.get(k)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("响应缺少字符串字段 '{k}'"))
    };
    Ok(ProposalSummaryItem {
        proposal_id: str_field("proposal_id")?,
        target_skill_id: str_field("target_skill_id")?,
        revision_sha256: str_field("revision_sha256")?,
        original_sha256: v
            .get("original_sha256")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        proposed_sha256: str_field("proposed_sha256")?,
    })
}

fn parse_proposal_list_response(
    val: serde_json::Value,
) -> Result<(Vec<ProposalSummaryItem>, Option<String>), String> {
    let items_arr = val
        .get("items")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "skills.proposals.list 响应缺少 'items' 数组".to_owned())?;
    let mut items = Vec::with_capacity(items_arr.len());
    for entry in items_arr {
        items.push(parse_summary_item(entry)?);
    }
    let next_cursor = val
        .get("next_cursor")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    Ok((items, next_cursor))
}

fn parse_proposal_detail_response(val: serde_json::Value) -> Result<ProposalDetailView, String> {
    let summary = val
        .get("summary")
        .ok_or_else(|| "skills.proposals.get 响应缺少 'summary' 字段".to_owned())
        .and_then(parse_summary_item)?;
    let unified_diff = val
        .get("unified_diff")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "skills.proposals.get 响应缺少 'unified_diff' 字段".to_owned())?
        .to_owned();
    let truncated = val
        .get("truncated")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let next_offset = val
        .get("next_offset")
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| usize::try_from(n).ok());
    Ok(ProposalDetailView {
        summary,
        unified_diff,
        truncated,
        next_offset,
    })
}

impl eframe::App for DesktopApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let closing = ui.input(|input| input.viewport().close_requested());
        self.sync_from_bridge(closing);
        ui::show(ui, &mut self.state);
        self.dispatch_actions();
        if closing {
            self.close_blocked = self
                .bridge
                .as_ref()
                .is_some_and(|b| b.prepare_close().is_err());
            if self.close_blocked {
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
        }
        if self.close_blocked {
            egui::Modal::new(ui.scope_id().with("interrupted_turn")).show(ui.ctx(), |ui| {
                ui.heading(i18n::select(
                    "无法保存当前会话以便重新打开",
                    "無法儲存目前工作階段以便重新開啟",
                ));
                ui.label(i18n::select(
                    "工具可能已经执行。请保持窗口打开以查看结果，或再次尝试关闭。",
                    "工具可能已經執行。請保持視窗開啟以檢視結果，或再次嘗試關閉。",
                ));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let keep_btn = egui::Button::new(
                        egui::RichText::new(i18n::select("保持打开", "保持開啟"))
                            .color(palette::PLATINUM),
                    )
                    .fill(palette::TYRIAN_PURPLE);
                    if ui.add(keep_btn).clicked() {
                        self.close_blocked = false;
                    }
                    let force_btn = egui::Button::new(
                        egui::RichText::new(i18n::select("不保存并关闭", "不儲存並關閉"))
                            .color(palette::PLATINUM),
                    )
                    .fill(palette::CRIMSON);
                    if ui.add(force_btn).clicked() {
                        self.close_blocked = false;
                        if let Some(bridge) = &self.bridge {
                            bridge.close_without_saving();
                        }
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
            });
        }
        if self.exit_after_first_frame {
            // The window may draw again, or the pass be repeated, before the
            // close takes effect: ask every time, report once.
            if !std::mem::replace(&mut self.reported, true) {
                report_back_end(frame);
            }
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

/// Builds `provider.verify_key` JSON-RPC parameters without `base_url`.
///
/// Zeroisation boundary: API keys are zeroised in the onboarding widget and
/// [`ProviderVerificationInput`]; the local loopback JSON-RPC payload holds a
/// short-lived plaintext string for the duration of dispatch.
fn verify_key_rpc_params(req: &ProviderVerificationInput) -> serde_json::Value {
    let mut params = serde_json::Map::new();
    params.insert(
        "provider".into(),
        serde_json::Value::String(req.provider().into()),
    );
    if let Some(api_key) = req.api_key() {
        params.insert("api_key".into(), serde_json::Value::String(api_key.into()));
    }
    if let Some(model) = req.model() {
        params.insert("model".into(), serde_json::Value::String(model.into()));
    }
    serde_json::Value::Object(params)
}

fn parse_verify_key_response(
    result: Result<serde_json::Value, crate::client::Error>,
) -> Result<(), String> {
    match result {
        Ok(val) if val.get("valid").and_then(serde_json::Value::as_bool) == Some(true) => Ok(()),
        Ok(val) => {
            let reason = val
                .get("error")
                .or_else(|| val.get("reason"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("凭据校验失败。");
            Err(reason.to_owned())
        }
        Err(err) => Err(err.to_string()),
    }
}

fn wait_verify_reply(
    mut reply: crate::client::Reply<serde_json::Value>,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(result) = reply.poll() {
            return parse_verify_key_response(result);
        }
        if Instant::now() >= deadline {
            return Err("服务商校验等待网关响应超时。".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn report_back_end(frame: &eframe::Frame) {
    if let Some(render) = frame.wgpu_render_state() {
        let adapter = render.adapter.get_info();
        eprintln!("wgpu back end: {:?} ({})", adapter.backend, adapter.name);
    }
}
