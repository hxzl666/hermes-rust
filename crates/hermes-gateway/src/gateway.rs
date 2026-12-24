//! Gateway orchestrator: starts, stops, and routes messages to platform adapters.
//!
//! Implements the full message flow:
//! 1. Platform adapter receives a message
//! 2. Gateway looks up or creates a session via `SessionManager`
//! 3. Gateway checks DM authorization via `DmManager`
//! 4. Gateway invokes the agent loop with the session's message history
//! 5. Gateway sends the response back via the platform adapter
//!
//! Also integrates `StreamManager` for progressive message editing.

use jiff::Timestamp;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;
use tokio::sync::RwLock;
use tracing::{debug, error, info, warn};

use hermes_config::{normalize_service_tier, DisplayConfig, LlmProviderConfig, QuickCommandConfig};
use hermes_core::errors::GatewayError;
use hermes_core::subprocess::CommandNoWindowExt;
use hermes_core::traits::{
    LearnReviewCard, ModelPickerOption, ParseMode, PlatformAdapter, SendMessageOptions,
};
use hermes_core::types::{Message, MessageRole};
use hermes_intelligence::{
    build_model_switch_preflight_warning_zh as format_model_switch_preflight_warning,
    estimate_messages_tokens_rough,
};
use hermes_tools::session_browsers::{BrowserLease, BrowserRetirer};
use hermes_tools::skill_commands::{
    build_skill_reload_system_note, default_skill_bundles_dir, discover_installed_skill_bundles,
    installed_skill_slash_command_snapshot, render_skill_slash_command_snapshot_zh,
    resolve_installed_skill_bundle_slash_command, resolve_installed_skill_slash_command,
    SkillBundleResolution, SkillCommandResolverConfig,
};

use crate::background::{BackgroundTaskManager, TaskStatus};
use crate::commands::{
    handle_command, BusyModeAction, CommandBusyPolicy, GatewayCommandResult, LearnAction,
    ModelSwitchRequest, ModelSwitchScope, QueueManageAction, ResumeAction,
};
use crate::delivery::prepare_platform_message_for_adapter;
use crate::dm::{DmDecision, DmManager};
use crate::hooks::{HookEvent, HookRegistry};
use crate::media::validate_media_delivery_path;
use crate::platforms::helpers::{extract_inline_images, extract_media_markers};
use crate::session::{
    Session, SessionAdmission, SessionGeneration, SessionManager, SessionTransition,
};
use crate::session_control::{
    ActiveSessionControl, BusyInputMode, BusySessionCoordinator, MessageEvent, MessageType,
    PendingHeadReservation, ProcessingOutcome, SessionFenceLease, SessionFencePermit,
    SessionFenceWaiter, SessionSource, TurnAdmission, TurnInput,
};
use crate::stream::{StreamConfig, StreamManager};

pub(crate) mod approval_commands;

const DEFAULT_MESSAGE_DEDUP_CAPACITY: usize = 4096;
const DRAIN_YIELD_INTERVAL: usize = 32;
const DEFAULT_TYPING_REFRESH_INTERVAL: Duration = Duration::from_secs(4);
const COMPRESS_BUSY_OR_RECOVERY_REFUSAL: &str =
    "当前会话正忙或仍有待恢复的回复，请稍后重试 /compress。";

// ---------------------------------------------------------------------------
// GatewayConfig
// ---------------------------------------------------------------------------

/// Configuration for the Gateway orchestrator.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GatewayConfig {
    /// Default model used when a gateway session has no explicit `/model` override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,

    /// Persist plain `/model <name>` switches by default unless `--session` is used.
    #[serde(default = "default_true")]
    pub model_switch_persist_by_default: bool,

    /// Optional config.yaml path for durable gateway `/model` writes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_switch_config_path: Option<String>,

    /// Warn when the current transcript is likely to preflight-compress after a switch.
    #[serde(default = "default_true")]
    pub model_switch_preflight_warning: bool,

    /// Enable SSRF protection on outbound URLs (default: true).
    #[serde(default = "default_true")]
    pub ssrf_protection: bool,

    /// Media cache directory path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_cache_dir: Option<String>,

    /// Maximum media cache size in bytes (0 = unlimited).
    #[serde(default)]
    pub media_cache_max_bytes: u64,

    /// Whether to enable streaming output (progressive message editing).
    #[serde(default)]
    pub streaming_enabled: bool,

    /// Streaming configuration.
    #[serde(default)]
    pub streaming: StreamConfig,

    /// Display command/runtime settings.
    #[serde(default)]
    pub display: DisplayConfig,

    /// Default provider service tier for gateway agent turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,

    /// User-defined slash commands that bypass the agent loop.
    #[serde(default)]
    pub quick_commands: BTreeMap<String, QuickCommandConfig>,

    /// Whether this gateway process owns Kanban dispatch/notifier duties.
    #[serde(default = "default_true")]
    pub kanban_dispatch_in_gateway: bool,

    /// Configured provider models surfaced by interactive `/model` pickers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_models: Vec<ModelPickerOption>,

    /// Provider configs used to live-refresh picker models. Never serialized:
    /// entries may carry API keys.
    #[serde(skip)]
    pub llm_providers: HashMap<String, LlmProviderConfig>,

    /// Optional override (seconds) for the Telegram post-start follow-up grace window
    /// (`None` reads `HERMES_TELEGRAM_FOLLOWUP_GRACE_SECONDS`, defaulting to 3.0s; `<= 0` disables).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram_followup_grace_secs: Option<f64>,

    /// Optional home directory override for `/learn` skill proposal staging and live skill promotion.
    /// When `None`, defaults to `hermes_config::hermes_home()`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills_home: Option<PathBuf>,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            model: None,
            model_switch_persist_by_default: true,
            model_switch_config_path: None,
            model_switch_preflight_warning: true,
            ssrf_protection: true,
            media_cache_dir: None,
            media_cache_max_bytes: 0,
            streaming_enabled: false,
            streaming: StreamConfig::default(),
            display: DisplayConfig::default(),
            service_tier: None,
            quick_commands: BTreeMap::new(),
            kanban_dispatch_in_gateway: true,
            available_models: Vec::new(),
            llm_providers: HashMap::new(),
            telegram_followup_grace_secs: None,
            skills_home: None,
        }
    }
}

/// Collect configured provider models deterministically for interactive `/model` pickers.
pub fn collect_configured_provider_models(
    llm_providers: &HashMap<String, LlmProviderConfig>,
) -> Vec<ModelPickerOption> {
    let mut entries: Vec<(&String, &LlmProviderConfig)> = llm_providers.iter().collect();
    entries.sort_by(|(a, _), (b, _)| (a.to_ascii_lowercase(), a).cmp(&(b.to_ascii_lowercase(), b)));

    let mut out = Vec::new();
    let mut seen_specs = HashSet::new();

    for (provider_name, provider_cfg) in entries {
        let provider = provider_name.trim();
        if provider.is_empty() {
            continue;
        }
        let mut seen_local = HashSet::new();
        let candidates = provider_cfg
            .model
            .iter()
            .chain(provider_cfg.models.iter())
            .map(|raw| raw.trim())
            .filter(|raw| !raw.is_empty());

        for raw_model in candidates {
            if !seen_local.insert(raw_model.to_ascii_lowercase()) {
                continue;
            }
            let spec = if raw_model.contains(':') {
                raw_model.to_string()
            } else {
                format!("{provider}:{raw_model}")
            };
            if !seen_specs.insert(spec.to_ascii_lowercase()) {
                continue;
            }
            out.push(ModelPickerOption {
                provider: provider.to_string(),
                model: raw_model.to_string(),
                spec,
                is_current: false,
            });
        }
    }

    out
}

fn default_true() -> bool {
    true
}

fn role_label(role: MessageRole) -> &'static str {
    match role {
        MessageRole::System => "system",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => "tool",
    }
}

// ---------------------------------------------------------------------------
// IncomingMessage (platform-agnostic)
// ---------------------------------------------------------------------------

/// A platform-agnostic incoming message for gateway routing.
#[derive(Debug, Clone)]
pub struct IncomingMessage {
    /// Platform name (e.g., "telegram", "discord").
    pub platform: String,
    /// Chat/channel identifier.
    pub chat_id: String,
    /// User identifier.
    pub user_id: String,
    /// Message text content.
    pub text: String,
    /// Platform-specific message ID (for reply threading).
    pub message_id: Option<String>,
    /// Platform-native thread/topic root for replies and progress updates.
    pub thread_id: Option<String>,
    /// Whether this is a DM (direct message) or group message.
    pub is_dm: bool,
}

/// Sender metadata carried by platform adapters when routing a message.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IncomingSender {
    /// True when the source user is a bot/webhook account.
    pub is_bot: bool,
}

impl IncomingSender {
    pub fn human() -> Self {
        Self { is_bot: false }
    }

    pub fn bot() -> Self {
        Self { is_bot: true }
    }
}

// ---------------------------------------------------------------------------
// MessageHandler callback
// ---------------------------------------------------------------------------

/// Callback type for processing messages through the agent loop.
/// Takes the session messages and returns the agent's response text.
pub type MessageHandler = Arc<
    dyn Fn(
            Vec<Message>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<String, GatewayError>> + Send>,
        > + Send
        + Sync,
>;

/// Parameters passed to a host [`SessionRewindHandler`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRewindRequest {
    /// Optional profile home path associated with the admitted session.
    pub home: Option<String>,
    /// Generation-checked logical session identifier (never the reusable routing key).
    pub logical_session_id: String,
    /// Live active user-turn count before the rewind; durable storage should
    /// verify equivalence inside its write transaction before mutating.
    pub expected_active_user_turns: usize,
    /// Content of the oldest rewound user turn in the live transcript so
    /// durable storage can verify target identity alongside the turn count.
    /// Callers using `rewind_active_user_turns_checked_with` should pass
    /// `Some(req.expected_target_content.as_deref())` so `Some(None)` enforces
    /// SQL `NULL` rather than disabling the check.
    pub expected_target_content: Option<String>,
    /// Number of complete user turns to rewind.
    pub user_turns_back: usize,
}

/// Persist a removed gateway turn against its admitted profile and logical session.
///
/// Must return `Ok(true)` only when durable storage verified the precondition
/// and applied the requested rewind, `Ok(false)` when no matching target or
/// precondition matched (preventing live-transcript divergence), or `Err(...)`
/// on storage failure.
pub type SessionRewindHandler =
    Arc<dyn Fn(SessionRewindRequest) -> Result<bool, String> + Send + Sync>;

/// Structured runtime context passed to V2 handlers.
#[derive(Debug, Clone, Default)]
pub struct GatewayRuntimeContext {
    pub session_key: String,
    /// Logical session behind the reusable routing key.
    pub logical_session_id: Option<String>,
    /// Browser tools pinned to the session generation admitted for this turn.
    pub browser: Option<BrowserLease>,
    /// Permission scope of the conversation that admitted this turn.
    pub session_generation: Option<SessionGeneration>,
    pub platform: String,
    pub chat_id: String,
    pub thread_id: Option<String>,
    pub user_id: String,
    pub model: Option<String>,
    /// Explicit per-session model override from `runtime_state.model` (never config/global fallback).
    pub model_override: Option<String>,
    pub provider: Option<String>,
    pub profile: Option<String>,
    pub branch: Option<String>,
    pub personality: Option<String>,
    pub home: Option<String>,
    pub service_tier: Option<String>,
    /// Explicit per-session service tier override from `runtime_state.service_tier` (never config default).
    pub service_tier_override: Option<String>,
    pub tool_progress: Option<String>,
    pub verbose: bool,
    pub yolo: bool,
    pub reasoning: bool,
    pub mcp_reload_generation: u64,
    /// Native multimodal image attachments resolved for this turn (preserving cached path + data/remote URL).
    pub native_images: Vec<NativeImageAttachment>,
    /// Registration handle for attaching live interrupt/steer controls to a busy session.
    pub busy_control: Option<BusyControlRegistration>,
    /// Messages queued by handlers to be delivered only after the main reply.
    pub deferred_post_delivery_messages: Option<Arc<StdMutex<Vec<String>>>>,
    /// Release flag shared with handlers for post-delivery gating.
    pub deferred_post_delivery_released: Option<Arc<AtomicBool>>,
    /// Streaming turns only: ordered segment-boundary sink. Tool progress is
    /// delivered through this callback so text segments and tool messages
    /// stay in event order instead of accumulating into one anchor message.
    pub stream_segment_boundary: Option<StreamSegmentBoundary>,
}

/// Ordered tool-boundary callback for a streaming turn. The payload is the
/// tool-progress message to display at the boundary, if any.
#[derive(Clone)]
pub struct StreamSegmentBoundary(
    pub Arc<dyn Fn(Option<(String, Option<ParseMode>)>) + Send + Sync>,
);

impl std::fmt::Debug for StreamSegmentBoundary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StreamSegmentBoundary(..)")
    }
}

impl StreamSegmentBoundary {
    pub fn emit(&self, tool_progress: Option<(String, Option<ParseMode>)>) {
        (self.0)(tool_progress);
    }
}

impl GatewayRuntimeContext {
    /// What this conversation's earlier turns spent, in US dollars: seed the
    /// agent's cost guard with it so `max_session_cost_usd` caps the
    /// conversation, not each message. `/new`, a reset policy and switching
    /// sessions start it again.
    pub fn session_spent_usd(&self) -> f64 {
        self.session_generation
            .as_ref()
            .map_or(0.0, SessionGeneration::spent_usd)
    }

    /// Count a finished turn's spend toward this conversation.
    pub fn add_session_spent_usd(&self, usd: Option<f64>) {
        if let (Some(generation), Some(usd)) = (&self.session_generation, usd) {
            generation.add_spent_usd(usd);
        }
    }

    /// Self-evolution counters `(turns_since_memory, iters_since_skill)` accumulated across
    /// earlier turns of this conversation generation.
    pub fn evolution_counters(&self) -> (u32, u32) {
        self.session_generation
            .as_ref()
            .map_or((0, 0), SessionGeneration::evolution_counters)
    }

    /// Persist updated `(turns_since_memory, iters_since_skill)` counters to this generation.
    pub fn set_evolution_counters(&self, turns_since_memory: u32, iters_since_skill: u32) {
        if let Some(generation) = &self.session_generation {
            generation.set_evolution_counters(turns_since_memory, iters_since_skill);
        }
    }
}

/// Context-aware callback type for processing messages through the agent loop.
pub type MessageHandlerWithContext = Arc<
    dyn Fn(
            Vec<Message>,
            GatewayRuntimeContext,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<String, GatewayError>> + Send>,
        > + Send
        + Sync,
>;

/// Callback type for streaming message processing.
/// Takes session messages and a chunk callback, returns the final response.
pub type StreamingMessageHandler = Arc<
    dyn Fn(
            Vec<Message>,
            Arc<dyn Fn(String) + Send + Sync>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<String, GatewayError>> + Send>,
        > + Send
        + Sync,
>;

/// Context-aware callback type for streaming message processing.
pub type StreamingMessageHandlerWithContext = Arc<
    dyn Fn(
            Vec<Message>,
            GatewayRuntimeContext,
            Arc<dyn Fn(String) + Send + Sync>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<String, GatewayError>> + Send>,
        > + Send
        + Sync,
>;

#[derive(Clone)]
pub struct BusyControlRegistration {
    session_key: String,
    coordinator: Arc<RwLock<BusySessionCoordinator>>,
}

impl std::fmt::Debug for BusyControlRegistration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BusyControlRegistration")
            .field("session_key", &self.session_key)
            .finish_non_exhaustive()
    }
}

impl BusyControlRegistration {
    fn new(
        session_key: impl Into<String>,
        coordinator: Arc<RwLock<BusySessionCoordinator>>,
    ) -> Self {
        Self {
            session_key: session_key.into(),
            coordinator,
        }
    }

    pub async fn attach(&self, control: Arc<dyn ActiveSessionControl>) -> bool {
        self.coordinator
            .write()
            .await
            .attach_control(&self.session_key, control)
    }
}

#[derive(Debug, Clone, Default)]
struct UsageStats {
    user_messages: u64,
    assistant_messages: u64,
    input_chars: u64,
    output_chars: u64,
    last_updated_at: Option<Timestamp>,
}

enum SlashCommandOutcome {
    Handled,
    ForwardToAgent {
        message: String,
    },
    ApproveAndRetry {
        request_id: u64,
        choice: hermes_tools::approval::ApprovalChoice,
    },
}

struct TurnDeliveryContext<'a> {
    incoming: &'a IncomingMessage,
    messages: Vec<Message>,
    native_images: Vec<NativeImageAttachment>,
    session_key: &'a str,
    browser: Option<BrowserLease>,
    generation: &'a SessionGeneration,
    fence: Option<SessionFenceLease>,
}

enum CompressionOutcome {
    Unchanged,
    HistoryChanged,
    Compressed {
        removed_messages: usize,
        summary_warning: Option<String>,
    },
}

#[derive(Debug, Clone, Default)]
struct SessionRuntimeState {
    model: Option<String>,
    provider: Option<String>,
    profile: Option<String>,
    branch: Option<String>,
    personality: Option<String>,
    home: Option<String>,
    service_tier: Option<String>,
    tool_progress: Option<String>,
    /// Optional usage budget (same units as `/budget` input; gateway displays as-is).
    budget: Option<f64>,
    verbose: bool,
    reasoning: bool,
    pending_system_notes: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct GatewayProfileOverlay {
    name: String,
    path: PathBuf,
    model: Option<String>,
    provider: Option<String>,
    personality: Option<String>,
    home: Option<String>,
}

#[derive(Debug)]
struct MessageDeduplicator {
    seen: HashSet<String>,
    order: VecDeque<String>,
    capacity: usize,
}

impl Default for MessageDeduplicator {
    fn default() -> Self {
        Self {
            seen: HashSet::new(),
            order: VecDeque::new(),
            capacity: DEFAULT_MESSAGE_DEDUP_CAPACITY,
        }
    }
}

impl MessageDeduplicator {
    fn seen_or_record(&mut self, key: String) -> bool {
        if self.seen.contains(&key) {
            return true;
        }

        while self.seen.len() >= self.capacity {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.seen.remove(&oldest);
        }

        self.seen.insert(key.clone());
        self.order.push_back(key);
        false
    }
}

include!("gateway/profile_overlay.rs");

// ---------------------------------------------------------------------------
// Gateway
// ---------------------------------------------------------------------------

type ReplyRecordsState = (PathBuf, fn(u32) -> bool);

/// Central orchestrator for all platform adapters.
///
/// The `Gateway` owns a collection of named `PlatformAdapter` instances,
/// a `SessionManager`, a `DmManager`, and a `StreamManager`. It provides
/// a unified interface to start/stop adapters and route messages.
/// Outcome of cancelling persisted subagent continuations when `/stop` runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StopContinuationOutcome {
    pub pending_locked_ids: Vec<String>,
    pub had_error: bool,
}

/// Callback invoked by `/stop` to supersede persisted subagent continuations
/// for the active gateway session IDs (`session_key` + logical `session_id`).
pub type SessionStopContinuationHandler =
    Arc<dyn Fn(&[String]) -> StopContinuationOutcome + Send + Sync>;

/// Callback invoked after `/reload-skills` or `/reload` to refresh platform command menus.
pub type CommandMenuRefreshHandler = Arc<
    dyn Fn() -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<usize, GatewayError>> + Send>,
        > + Send
        + Sync,
>;

/// Persisted per-session runtime overrides stored alongside a gateway route.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PersistedSessionOverrides {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub personality: Option<String>,
    pub service_tier: Option<String>,
    pub reasoning: bool,
    pub yolo: bool,
}

/// Summary row for a persisted gateway session used by `/resume` and `/sessions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedSessionSummary {
    pub id: String,
    pub session_key: Option<String>,
    pub platform: Option<String>,
    pub chat_id: Option<String>,
    pub user_id: Option<String>,
    pub title: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub message_count: u64,
    pub preview: String,
    pub ended_at: Option<String>,
    pub end_reason: Option<String>,
}

/// Full persisted session record loaded when switching via `/resume` or `/sessions`.
#[derive(Debug, Clone)]
pub struct PersistedSessionRecord {
    pub summary: PersistedSessionSummary,
    pub messages: Vec<Message>,
}

/// Active route hydrated on gateway startup from `sessions.db`.
#[derive(Debug, Clone)]
pub struct HydratedGatewayRoute {
    pub session_key: String,
    pub logical_session_id: String,
    pub platform: String,
    pub chat_id: String,
    pub user_id: String,
    pub title: Option<String>,
    pub created_at: Timestamp,
    pub last_active_at: Timestamp,
    pub messages: Vec<Message>,
    pub overrides: PersistedSessionOverrides,
}

/// Query parameters for listing or searching persisted gateway sessions.
#[derive(Debug, Clone, Default)]
pub struct SessionListQuery {
    pub platform: String,
    pub chat_id: String,
    pub user_id: String,
    pub session_key: String,
    pub allow_all: bool,
    pub include_unnamed: bool,
    pub search_query: Option<String>,
    pub limit: usize,
}

/// Metadata recorded when `/new` or `/reset` rotates a gateway session.
#[derive(Debug, Clone)]
pub struct SessionResetRecord {
    pub session_key: String,
    pub old_session_id: Option<String>,
    pub new_session_id: String,
    pub platform: String,
    pub chat_id: String,
    pub user_id: String,
}

/// Metadata recorded when `/resume` or `/sessions` switches a gateway route.
#[derive(Debug, Clone)]
pub struct SessionSwitchRecord {
    pub session_key: String,
    pub old_session_id: Option<String>,
    pub target_session_id: String,
    pub platform: String,
    pub chat_id: String,
    pub user_id: String,
}

/// Persistence bridge allowing `Gateway` to hydrate sessions on startup,
/// record `/new` resets, persist titles/overrides/yolo, and back `/resume` + `/sessions`.
pub trait GatewaySessionStore: Send + Sync {
    fn load_routes(&self) -> Result<Vec<HydratedGatewayRoute>, String>;
    fn list_sessions(
        &self,
        query: &SessionListQuery,
    ) -> Result<Vec<PersistedSessionSummary>, String>;
    fn load_session(&self, session_id: &str) -> Result<Option<PersistedSessionRecord>, String>;
    fn resolve_target(
        &self,
        query: &SessionListQuery,
        target: &str,
    ) -> Result<Option<PersistedSessionSummary>, String>;
    fn record_reset(&self, record: &SessionResetRecord) -> Result<(), String>;
    fn record_switch(&self, record: &SessionSwitchRecord) -> Result<(), String>;
    fn update_title(
        &self,
        session_key: &str,
        logical_session_id: &str,
        platform: &str,
        chat_id: &str,
        user_id: &str,
        title: Option<&str>,
    ) -> Result<(), String>;
    #[allow(clippy::too_many_arguments)]
    fn update_route_overrides(
        &self,
        session_key: &str,
        logical_session_id: &str,
        platform: &str,
        chat_id: &str,
        user_id: &str,
        title: Option<&str>,
        overrides: &PersistedSessionOverrides,
    ) -> Result<(), String>;
}

pub struct Gateway {
    adapters: RwLock<HashMap<String, Arc<dyn PlatformAdapter>>>,
    session_manager: Arc<SessionManager>,
    browser_retirer: Option<BrowserRetirer>,
    dm_manager: Arc<RwLock<DmManager>>,
    stream_manager: Arc<StreamManager>,
    config: GatewayConfig,
    /// Optional message handler for processing messages through the agent loop.
    message_handler: RwLock<Option<MessageHandler>>,
    /// Optional context-aware message handler for processing incoming messages.
    message_handler_with_context: RwLock<Option<MessageHandlerWithContext>>,
    /// Optional streaming message handler.
    streaming_handler: RwLock<Option<StreamingMessageHandler>>,
    /// Optional context-aware streaming message handler.
    streaming_handler_with_context: RwLock<Option<StreamingMessageHandlerWithContext>>,
    session_rewind_handler: RwLock<Option<SessionRewindHandler>>,
    session_stop_continuation_handler: RwLock<Option<SessionStopContinuationHandler>>,
    /// Platform callbacks invoked to refresh command menus after `/reload-skills` / `/reload`.
    command_menu_refresh_handlers: RwLock<Vec<CommandMenuRefreshHandler>>,
    /// Optional persistence store backing startup hydration, `/new`, `/resume`, and `/sessions`.
    session_store: RwLock<Option<Arc<dyn GatewaySessionStore>>>,
    /// Last displayed numbered session list per `session_key` for `/resume <n>` and `/sessions <n>`.
    last_session_listing: RwLock<HashMap<String, Vec<String>>>,
    /// Runtime command state for each session.
    runtime_state: RwLock<HashMap<String, SessionRuntimeState>>,
    /// Process-wide gateway default model updated by persistent `/model` switches.
    default_model: Arc<RwLock<Option<String>>>,
    model_writer: Arc<tokio::sync::Mutex<()>>,
    refreshed_models: RwLock<Option<Vec<ModelPickerOption>>>,
    model_refresh_lock: tokio::sync::Mutex<()>,
    tool_progress_modes: RwLock<BTreeMap<String, String>>,
    /// Per-session `/busy` input mode overrides (kept separate from `runtime_state`
    /// so turn admission never contends on `runtime_state` locks).
    busy_mode_overrides: RwLock<HashMap<String, BusyInputMode>>,
    /// Basic usage counters for each session.
    usage_stats: RwLock<HashMap<String, UsageStats>>,
    /// Tracks async `/background` and `/btw` tasks.
    background_tasks: Arc<BackgroundTaskManager>,
    /// MCP reload generation number.
    mcp_reload_generation: RwLock<u64>,
    /// Optional hook registry for runtime event emission.
    hook_registry: RwLock<Option<Arc<HookRegistry>>>,
    /// Optional authority decision sink for durable audit logging (V1-1B / C2C-3).
    decision_sink: RwLock<Option<hermes_core::authority::SharedDecisionSink>>,
    /// Per-platform allowlist policy for group and slash-command traffic.
    platform_access_policies: RwLock<HashMap<String, PlatformAccessPolicy>>,
    /// One-shot warnings for platform policies that fail closed by default.
    fail_closed_default_warnings: RwLock<HashSet<String>>,
    /// Bounded duplicate guard for platform redeliveries/restarts.
    message_deduplicator: RwLock<MessageDeduplicator>,
    /// Active gateway sessions plus queued/steered busy follow-ups.
    busy_sessions: Arc<RwLock<BusySessionCoordinator>>,
    /// Where turns in flight are recorded for recovery after a restart.
    reply_records: std::sync::OnceLock<ReplyRecordsState>,
    /// Refresh interval for periodic typing indicators while a turn is processing.
    typing_refresh_interval: Duration,
}

static ACTIVE_TYPING_TASKS: OnceLock<
    StdMutex<HashMap<(String, String), Vec<(u64, tokio::task::AbortHandle)>>>,
> = OnceLock::new();
static NEXT_TYPING_TASK_ID: AtomicU64 = AtomicU64::new(1);

/// RAII guard that refreshes a platform typing indicator until stopped or dropped.
struct TypingIndicatorGuard {
    id: u64,
    chat_key: (String, String),
    task: Option<tokio::task::JoinHandle<()>>,
}

impl TypingIndicatorGuard {
    fn start(
        adapter: Arc<dyn PlatformAdapter>,
        chat_id: String,
        thread_id: Option<String>,
        interval: Duration,
    ) -> Self {
        let id = NEXT_TYPING_TASK_ID.fetch_add(1, Ordering::Relaxed);
        let chat_key = (
            adapter.platform_name().to_ascii_lowercase(),
            chat_id.clone(),
        );
        let task = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            // Fire immediately on t=0; delay subsequent ticks if HTTP is slow (never burst).
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                if let Err(err) = adapter
                    .send_typing_action(&chat_id, thread_id.as_deref())
                    .await
                {
                    debug!(
                        platform = adapter.platform_name(),
                        chat_id = %chat_id,
                        error = %err,
                        "Failed to send typing indicator action"
                    );
                }
            }
        });
        let abort_handle = task.abort_handle();
        let registry = ACTIVE_TYPING_TASKS.get_or_init(|| StdMutex::new(HashMap::new()));
        if let Ok(mut map) = registry.lock() {
            map.entry(chat_key.clone())
                .or_default()
                .push((id, abort_handle));
        }
        Self {
            id,
            chat_key,
            task: Some(task),
        }
    }

    fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        if let Some(registry) = ACTIVE_TYPING_TASKS.get() {
            if let Ok(mut map) = registry.lock() {
                if let Some(entries) = map.get_mut(&self.chat_key) {
                    entries.retain(|(entry_id, _)| *entry_id != self.id);
                    if entries.is_empty() {
                        map.remove(&self.chat_key);
                    }
                }
            }
        }
    }

    /// Abort any active typing indicator refresh tasks for the specified `(platform, chat_id)`.
    fn stop_for_chat(platform: &str, chat_id: &str) -> bool {
        let Some(registry) = ACTIVE_TYPING_TASKS.get() else {
            return false;
        };
        let key = (platform.trim().to_ascii_lowercase(), chat_id.to_string());
        let handles = registry
            .lock()
            .ok()
            .and_then(|mut map| map.remove(&key))
            .unwrap_or_default();
        let stopped = !handles.is_empty();
        for (_, handle) in handles {
            handle.abort();
        }
        stopped
    }
}

impl Drop for TypingIndicatorGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Outcome of applying an interactive `/model` picker button callback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerModelSwitchOutcome {
    /// Switch applied; contains the formatted confirmation text.
    Applied(String),
    /// Caller failed channel/DM/allowlist or scope slash-admin authorization.
    Denied(String),
    /// Rejected mid-turn because the target session is busy (`/model` has `Reject` policy).
    BusyRejected(String),
}

/// Outcome of resolving a `/learn` skill proposal via an interactive review button callback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LearnCallbackOutcome {
    /// Proposal approved or rejected; contains the Chinese confirmation text.
    Settled(String),
    /// Caller failed channel/DM/allowlist or scope slash-admin authorization.
    Denied(String),
    /// Rejected mid-turn because the target session is busy (`/learn` has `Reject` policy).
    BusyRejected(String),
    /// Settlement failed (stale revision, already settled, guard blocked, or storage error).
    Failed(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GroupAccessMode {
    #[default]
    Open,
    Allowlist,
    Disabled,
}

#[derive(Debug, Clone, Default)]
pub struct PlatformAccessPolicy {
    pub allowed_users: HashSet<String>,
    pub admin_users: HashSet<String>,
    pub allowed_channels: HashSet<String>,
    pub authorized_group_chats: HashSet<String>,
    pub ignored_channels: HashSet<String>,
    pub group_mode: GroupAccessMode,
    pub slash_requires_allowlist: bool,
    pub bot_sender_bypasses_allowlist: bool,
    pub reactions_enabled: Option<bool>,
    /// Per-scope slash gating admin IDs from `allow_admin_from` (DM scope).
    pub dm_slash_admin_users: HashSet<String>,
    /// Non-admin commands allowed in DM scope (`user_allowed_commands`, falling back to group).
    pub dm_user_allowed_commands: Vec<String>,
    /// Per-scope slash gating admin IDs from `group_allow_admin_from` (group scope).
    pub group_slash_admin_users: HashSet<String>,
    /// Non-admin commands allowed in group scope (`group_user_allowed_commands`).
    pub group_user_allowed_commands: Vec<String>,
}

include!("gateway/platform_access_policy.rs");

#[derive(Debug, Clone, Copy)]
struct ReactionLifecyclePlan {
    start: &'static str,
    success: &'static str,
    error: &'static str,
}

include!("gateway/lifecycle_methods.rs");
include!("gateway/routing_fence_guards.rs");
include!("gateway/routing_fence_methods.rs");
include!("gateway/routing_methods.rs");
include!("gateway/slash_command_methods.rs");

include!("gateway/routing_send.rs");
include!("gateway/reply_recovery_methods.rs");

#[cfg(test)]
#[path = "gateway/tests/routing_send_contracts.rs"]
mod routing_send_tests;

#[cfg(test)]
pub(crate) mod tests;
