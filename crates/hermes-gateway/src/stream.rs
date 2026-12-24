//! Streaming output management for progressive message updates.
//!
//! Provides two layers:
//!
//! 1. **`StreamManager`** — a shared registry of active `StreamHandle`s, keyed
//!    by stream ID, for managing multiple concurrent streams.
//!
//! 2. **`StreamConsumer`** — a single-stream lifecycle manager modelled after
//!    the Python `GatewayStreamConsumer`.  It accumulates deltas, enforces
//!    rate-limited edit intervals, handles flood-control backoff, cursor
//!    animation, segment breaks (tool boundaries), and fallback delivery.

use std::collections::HashMap;

use hermes_core::errors::{GatewayError, SendErrorKind};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tokio::time::Instant;

// ---------------------------------------------------------------------------
// StreamSegmentEvent
// ---------------------------------------------------------------------------

/// Events that flow through the stream pipeline.
///
/// Maps to the Python sentinels `_DONE`, `_NEW_SEGMENT`, `_COMMENTARY`, and
/// plain string deltas.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamSegmentEvent {
    /// A chunk of streamed text.
    Delta(String),
    /// Tool boundary — finalize the current message and start a fresh one so
    /// subsequent text appears below any tool-progress messages.
    SegmentBreak,
    /// A completed interim commentary message (e.g. "I'll inspect the repo
    /// first.") emitted between tool iterations.
    Commentary(String),
    /// The stream is complete.
    Done,
}

// ---------------------------------------------------------------------------
// StreamConfig
// ---------------------------------------------------------------------------

/// Configuration for streaming behaviour.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamConfig {
    /// Interval in milliseconds between progressive edit operations.
    #[serde(default = "default_edit_interval_ms")]
    pub edit_interval_ms: u64,

    /// Number of buffered characters before forcing a flush.
    #[serde(default = "default_buffer_threshold")]
    pub buffer_threshold: usize,

    /// Maximum length of a single message before splitting.
    #[serde(default = "default_max_message_length")]
    pub max_message_length: usize,

    /// Cursor glyph appended to the message while streaming is in progress.
    /// Removed on the final flush.
    #[serde(default = "default_cursor")]
    pub cursor: String,

    /// Send the final answer as a fresh message when the editable preview has
    /// been visible longer than this many seconds. `0` disables the behavior.
    #[serde(default = "default_fresh_final_after_seconds")]
    pub fresh_final_after_seconds: f64,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            edit_interval_ms: default_edit_interval_ms(),
            buffer_threshold: default_buffer_threshold(),
            max_message_length: default_max_message_length(),
            cursor: default_cursor(),
            fresh_final_after_seconds: default_fresh_final_after_seconds(),
        }
    }
}

impl From<&hermes_config::StreamingConfig> for StreamConfig {
    fn from(config: &hermes_config::StreamingConfig) -> Self {
        Self {
            edit_interval_ms: config.edit_interval_ms,
            buffer_threshold: config.buffer_threshold,
            max_message_length: config.max_message_length,
            ..Self::default()
        }
    }
}

impl From<hermes_config::StreamingConfig> for StreamConfig {
    fn from(config: hermes_config::StreamingConfig) -> Self {
        Self::from(&config)
    }
}

fn default_edit_interval_ms() -> u64 {
    800
}

fn default_buffer_threshold() -> usize {
    24
}

fn default_max_message_length() -> usize {
    4096
}

fn default_cursor() -> String {
    " ▉".to_string()
}

fn default_fresh_final_after_seconds() -> f64 {
    0.0
}

/// Minimum visible characters before opening a brand-new streaming bubble on a
/// timer tick (matches Python `_MIN_NEW_MSG_CHARS = 4`).
pub const MIN_NEW_MSG_CHARS: usize = 4;

/// Maximum server-requested edit flood backoff in milliseconds (30s).
const MAX_EDIT_BACKOFF_MS: u64 = 30_000;

/// Compute the UTF-16 code-unit length of `text` (Telegram's text/caption limit unit).
pub fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// Truncate `text` so its UTF-16 length does not exceed `max_units`, never
/// slicing inside a multi-byte UTF-8 character or splitting a surrogate pair.
pub fn truncate_utf16(text: &str, max_units: usize) -> String {
    if max_units == 0 {
        return String::new();
    }
    let mut used = 0usize;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let ch_units = ch.len_utf16();
        if used + ch_units > max_units {
            break;
        }
        used += ch_units;
        end = idx + ch.len_utf8();
    }
    text[..end].to_string()
}

/// Split `text` into UTF-16-bounded chunks (preferring newline boundaries).
pub fn split_utf16_chunks(text: &str, max_units: usize) -> Vec<String> {
    if max_units == 0 || utf16_len(text) <= max_units {
        return vec![text.to_string()];
    }

    let mut chunks = Vec::new();
    let mut remaining = text;
    while !remaining.is_empty() {
        if utf16_len(remaining) <= max_units {
            chunks.push(remaining.to_string());
            break;
        }
        let mut used = 0usize;
        let mut hard_end = 0usize;
        for (idx, ch) in remaining.char_indices() {
            let ch_units = ch.len_utf16();
            if used + ch_units > max_units {
                break;
            }
            used += ch_units;
            hard_end = idx + ch.len_utf8();
        }
        if hard_end == 0 {
            hard_end = remaining
                .chars()
                .next()
                .map(char::len_utf8)
                .unwrap_or(remaining.len());
        }
        let break_at = remaining[..hard_end]
            .rfind('\n')
            .map(|nl| nl + 1)
            .filter(|&pos| pos > 0)
            .unwrap_or(hard_end);
        chunks.push(remaining[..break_at].to_string());
        remaining = &remaining[break_at..];
    }
    chunks
}

// ---------------------------------------------------------------------------
// StreamHandle
// ---------------------------------------------------------------------------

/// Handle to an active streaming session, tracking the platform, chat,
/// message ID, and accumulated content.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamHandle {
    /// Unique identifier for this stream.
    pub id: String,

    /// Platform name (e.g., "telegram").
    pub platform: String,

    /// Chat/channel identifier.
    pub chat_id: String,

    /// The message ID on the platform (set after the first edit).
    pub message_id: Option<String>,

    /// Accumulated content so far.
    pub content: String,

    /// Characters since last edit (buffer counter).
    pub buffered_since_edit: usize,

    /// When this stream was created.
    #[serde(with = "hermes_core::time::serde_utc")]
    pub created_at: jiff::Timestamp,

    /// When the last edit was performed.
    #[serde(default, with = "hermes_core::time::serde_utc::option")]
    pub last_edit_at: Option<jiff::Timestamp>,

    /// Whether edit operations are still supported for this stream.
    #[serde(default = "default_true")]
    pub edit_supported: bool,

    /// Whether the final response should be sent via fallback (new message)
    /// because progressive edits stopped working mid-stream.
    #[serde(default)]
    pub fallback_final_send: bool,

    /// The visible text prefix already delivered to the user before edits
    /// stopped working.  Used by the fallback path to send only the unseen
    /// continuation.
    #[serde(default)]
    pub fallback_prefix: String,

    /// Consecutive flood-control edit failures.
    #[serde(default)]
    pub flood_strikes: u8,

    /// Maximum flood strikes before permanently disabling edits.
    #[serde(default = "default_max_flood_strikes")]
    pub max_flood_strikes: u8,

    /// Adaptive edit interval (milliseconds) — doubles on each flood strike.
    #[serde(default = "default_edit_interval_ms")]
    pub current_edit_interval_ms: u64,

    /// Whether at least one message was successfully sent or edited.
    #[serde(default)]
    pub already_sent: bool,

    /// Whether the definitive final response has been delivered.
    #[serde(default)]
    pub final_response_sent: bool,

    /// Text of the last successfully sent/edited message.  Used to skip
    /// redundant edits when content hasn't changed.
    #[serde(default)]
    pub last_sent_text: String,
}

fn default_true() -> bool {
    true
}

fn default_max_flood_strikes() -> u8 {
    3
}

impl StreamHandle {
    /// Create a new stream handle.
    pub fn new(platform: impl Into<String>, chat_id: impl Into<String>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            platform: platform.into(),
            chat_id: chat_id.into(),
            message_id: None,
            content: String::new(),
            buffered_since_edit: 0,
            created_at: jiff::Timestamp::now(),
            last_edit_at: None,
            edit_supported: true,
            fallback_final_send: false,
            fallback_prefix: String::new(),
            flood_strikes: 0,
            max_flood_strikes: default_max_flood_strikes(),
            current_edit_interval_ms: default_edit_interval_ms(),
            already_sent: false,
            final_response_sent: false,
            last_sent_text: String::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// StreamManager
// ---------------------------------------------------------------------------

/// Manages streaming output sessions with progressive editing.
pub struct StreamManager {
    /// Active stream handles, keyed by stream ID.
    streams: RwLock<HashMap<String, StreamHandle>>,

    /// Configuration for edit intervals and thresholds.
    config: StreamConfig,
}

impl StreamManager {
    /// Create a new `StreamManager` with the given configuration.
    pub fn new(config: StreamConfig) -> Self {
        Self {
            streams: RwLock::new(HashMap::new()),
            config,
        }
    }

    /// Create a `StreamManager` with default configuration.
    pub fn with_defaults() -> Self {
        Self::new(StreamConfig::default())
    }

    /// Start a new streaming session. Returns a `StreamHandle` for tracking.
    pub async fn start_stream(&self, platform: &str, chat_id: &str) -> StreamHandle {
        let handle = StreamHandle::new(platform, chat_id);
        let id = handle.id.clone();
        self.streams.write().await.insert(id, handle.clone());
        handle
    }

    /// Update a streaming session with new content.
    ///
    /// Returns `true` if the content should be flushed (edited on platform)
    /// based on the buffer threshold or edit interval.
    pub async fn update_stream(&self, stream_id: &str, new_content: &str) -> Option<bool> {
        let mut streams = self.streams.write().await;
        let handle = streams.get_mut(stream_id)?;

        handle.content.push_str(new_content);
        handle.buffered_since_edit += new_content.len();

        let now = jiff::Timestamp::now();
        let should_flush = if let Some(last_edit) = handle.last_edit_at {
            let elapsed_ms = now.duration_since(last_edit).as_millis() as u64;
            elapsed_ms >= self.config.edit_interval_ms
                || handle.buffered_since_edit >= self.config.buffer_threshold
        } else {
            handle.buffered_since_edit >= self.config.buffer_threshold
        };

        if should_flush {
            handle.buffered_since_edit = 0;
            handle.last_edit_at = Some(now);
        }

        Some(should_flush)
    }

    /// Mark a streaming session as finished. Returns the final content.
    ///
    /// Removes the stream handle from the manager.
    pub async fn finish_stream(&self, stream_id: &str) -> Option<String> {
        let mut streams = self.streams.write().await;
        streams.remove(stream_id).map(|h| h.content)
    }

    #[cfg(test)]
    pub(crate) async fn has_buffered_preview(&self, preview: &str) -> bool {
        self.streams
            .read()
            .await
            .values()
            .any(|stream| stream.content == preview)
    }

    /// Get the current content of a stream without finishing it.
    pub async fn get_stream_content(&self, stream_id: &str) -> Option<String> {
        let streams = self.streams.read().await;
        streams.get(stream_id).map(|h| h.content.clone())
    }

    /// Set the message ID for a stream (after the first platform edit).
    pub async fn set_message_id(&self, stream_id: &str, message_id: &str) {
        let mut streams = self.streams.write().await;
        if let Some(handle) = streams.get_mut(stream_id) {
            handle.message_id = Some(message_id.to_string());
        }
    }

    /// Check if the content exceeds the maximum message length.
    pub fn should_split(&self, content: &str) -> bool {
        content.len() > self.config.max_message_length
    }

    /// Split content at the maximum message length boundary.
    /// Returns a vector of string chunks (UTF-8 boundary safe).
    pub fn split_content(&self, content: &str) -> Vec<String> {
        let max_len = self.config.max_message_length;
        if max_len == 0 || content.len() <= max_len {
            return vec![content.to_string()];
        }

        let mut chunks = Vec::new();
        let mut start = 0;
        while start < content.len() {
            let raw_end = std::cmp::min(start.saturating_add(max_len), content.len());
            let mut end = content.floor_char_boundary(raw_end);
            if end <= start {
                end = content.ceil_char_boundary(start + 1);
            }
            let mut break_at = end;
            if end < content.len() {
                if let Some(nl_pos) = content[start..end].rfind('\n') {
                    break_at = start + nl_pos + 1;
                }
            }
            chunks.push(content[start..break_at].to_string());
            start = break_at;
        }
        chunks
    }

    /// Get the number of active streams.
    pub async fn active_stream_count(&self) -> usize {
        self.streams.read().await.len()
    }

    /// Get the config reference.
    pub fn config(&self) -> &StreamConfig {
        &self.config
    }
}

// ---------------------------------------------------------------------------
// StreamConsumer
// ---------------------------------------------------------------------------

/// Single-stream lifecycle manager — the Rust analogue of
/// `GatewayStreamConsumer` in Python.
///
/// Accumulates deltas, enforces rate-limited edit intervals, handles
/// flood-control backoff, cursor animation, segment breaks (tool boundaries),
/// and fallback delivery when progressive edits stop working.
///
/// This struct is *transport-agnostic*: it decides **what** to display and
/// **when** to flush, but the actual send/edit calls remain the caller's
/// responsibility (via the returned decisions from `should_flush`,
/// `get_display_text`, `needs_new_message`, etc.).
#[derive(Debug)]
pub struct StreamConsumer {
    config: StreamConfig,
    chat_id: String,
    platform: String,
    message_id: Option<String>,
    accumulated: String,
    already_sent: bool,
    edit_supported: bool,
    last_edit_time: Option<Instant>,
    last_sent_text: String,
    fallback_final_send: bool,
    fallback_prefix: String,
    flood_strikes: u8,
    max_flood_strikes: u8,
    current_edit_interval_ms: u64,
    final_response_sent: bool,
    final_content_delivered: bool,
    message_created_at: Option<Instant>,
    untracked_preview: bool,
    ambiguous_notice: bool,
}

impl StreamConsumer {
    /// Create a new consumer for a single stream.
    pub fn new(platform: &str, chat_id: &str, config: StreamConfig) -> Self {
        let interval = config.edit_interval_ms;
        Self {
            config,
            chat_id: chat_id.to_string(),
            platform: platform.to_string(),
            message_id: None,
            accumulated: String::new(),
            already_sent: false,
            edit_supported: true,
            last_edit_time: None,
            last_sent_text: String::new(),
            fallback_final_send: false,
            fallback_prefix: String::new(),
            flood_strikes: 0,
            max_flood_strikes: default_max_flood_strikes(),
            current_edit_interval_ms: interval,
            final_response_sent: false,
            final_content_delivered: false,
            message_created_at: None,
            untracked_preview: false,
            ambiguous_notice: false,
        }
    }

    // -- Accessors ----------------------------------------------------------

    pub fn chat_id(&self) -> &str {
        &self.chat_id
    }

    pub fn platform(&self) -> &str {
        &self.platform
    }

    pub fn message_id(&self) -> Option<&str> {
        self.message_id.as_deref()
    }

    pub fn accumulated(&self) -> &str {
        &self.accumulated
    }

    pub fn already_sent(&self) -> bool {
        self.already_sent
    }

    pub fn final_response_sent(&self) -> bool {
        self.final_response_sent
    }

    pub fn final_content_delivered(&self) -> bool {
        self.final_content_delivered
    }

    pub fn edit_supported(&self) -> bool {
        self.edit_supported
    }

    /// Preview was sent by an adapter that exposes no message ID: it is
    /// visible but cannot be edited or deleted.
    pub fn untracked_preview(&self) -> bool {
        self.untracked_preview
    }

    /// Restore a consumer snapshot after drain abort/panic: accumulated
    /// live text, exact visible anchor text, and anchor ID.
    pub fn restore_snapshot(
        &mut self,
        accumulated: String,
        visible: String,
        anchor: Option<String>,
        untracked_preview: bool,
    ) {
        self.accumulated = accumulated;
        self.last_sent_text = visible;
        self.message_id = anchor;
        self.already_sent = self.message_id.is_some() || untracked_preview;
        self.untracked_preview = untracked_preview;
        self.edit_supported = !untracked_preview;
    }

    pub fn mark_ambiguous_preview(&mut self) {
        self.already_sent = true;
        self.untracked_preview = true;
        self.edit_supported = false;
    }

    pub fn mark_ambiguous_untracked(&mut self, sent_text: String) {
        self.mark_untracked_preview(sent_text);
        self.ambiguous_notice = true;
    }

    pub fn take_ambiguous_notice(&mut self) -> bool {
        std::mem::take(&mut self.ambiguous_notice)
    }

    pub fn mark_untracked_preview(&mut self, sent_text: String) {
        self.untracked_preview = true;
        self.already_sent = true;
        self.edit_supported = false;
        self.last_sent_text = sent_text;
        self.last_edit_time = Some(Instant::now());
    }

    pub fn fallback_final_send(&self) -> bool {
        self.fallback_final_send
    }

    pub fn flood_strikes(&self) -> u8 {
        self.flood_strikes
    }

    pub fn current_edit_interval_ms(&self) -> u64 {
        self.current_edit_interval_ms
    }

    pub fn config(&self) -> &StreamConfig {
        &self.config
    }

    // -- Delta / segment lifecycle ------------------------------------------

    /// Accumulate a text delta.
    pub fn on_delta(&mut self, text: &str) {
        if !text.is_empty() {
            self.accumulated.push_str(text);
        }
    }

    /// Finalize the current segment.  The caller should deliver the current
    /// `accumulated` text as a final (cursor-less) edit, then call
    /// `reset_segment` before feeding subsequent deltas.
    pub fn on_segment_break(&mut self) {
        // Nothing to mutate here — the caller inspects `accumulated` and
        // decides how to flush.  This is intentionally a no-op hook so that
        // higher-level orchestrators can pattern-match on it.
    }

    /// Signal that the stream is done.
    pub fn mark_done(&mut self) {
        if self.already_sent && !self.accumulated.is_empty() {
            self.final_response_sent = true;
            self.final_content_delivered = true;
        }
    }

    /// Return true when a turn-final segment should be sent as a fresh
    /// message instead of editing an old preview in place.
    pub fn should_send_fresh_final(&self, finalize: bool) -> bool {
        if !finalize || self.config.fresh_final_after_seconds <= 0.0 {
            return false;
        }
        if self.message_id.as_deref() == Some("__no_edit__") || self.message_id.is_none() {
            return false;
        }
        self.message_created_at
            .map(|created| created.elapsed().as_secs_f64() >= self.config.fresh_final_after_seconds)
            .unwrap_or(false)
    }

    // -- Flush decision -----------------------------------------------------

    /// Should the caller flush an edit right now?
    ///
    /// Before the first anchor message is sent, flushes once `buffer_threshold`
    /// characters accumulate (or when `elapsed_since_start` reaches the edit
    /// interval with at least `MIN_NEW_MSG_CHARS`).
    ///
    /// After an anchor message exists, subsequent edits are strictly throttled
    /// by `current_edit_interval_ms` so high-rate token streams and flood
    /// backoffs never burst edits.
    pub fn should_flush(&self) -> bool {
        self.should_flush_with_elapsed(None)
    }

    /// Flush decision that also accepts elapsed milliseconds since stream start
    /// (for opening the initial anchor after `edit_interval_ms` on short replies).
    pub fn should_flush_with_elapsed(&self, elapsed_since_start_ms: Option<u64>) -> bool {
        if self.accumulated.is_empty() {
            return false;
        }
        if !self.edit_supported {
            return false;
        }

        let preview = self.get_preview_text();
        if self.is_redundant_edit(&preview) {
            return false;
        }

        match self.last_edit_time {
            Some(last) => {
                let elapsed = last.elapsed().as_millis() as u64;
                elapsed >= self.current_edit_interval_ms
            }
            None => {
                let char_count = self.accumulated.chars().count();
                let threshold = self.config.buffer_threshold;
                if char_count >= threshold {
                    return true;
                }
                if let Some(elapsed_start) = elapsed_since_start_ms {
                    let min_chars = MIN_NEW_MSG_CHARS.min(threshold.max(1));
                    if elapsed_start >= self.current_edit_interval_ms && char_count >= min_chars {
                        return true;
                    }
                }
                false
            }
        }
    }

    // -- Display text -------------------------------------------------------

    /// Return the text to display.  Appends the cursor when `is_final` is
    /// false.
    pub fn get_display_text(&self, is_final: bool) -> String {
        if is_final || self.config.cursor.is_empty() {
            self.accumulated.clone()
        } else {
            format!("{}{}", self.accumulated, self.config.cursor)
        }
    }

    /// Return a UTF-16-bounded preview text (with cursor) that fits inside
    /// `config.max_message_length` so live preview edits never fail with
    /// Telegram HTTP 400 `MESSAGE_TOO_LONG`.
    pub fn get_preview_text(&self) -> String {
        let max_units = self.config.max_message_length;
        if max_units == 0 {
            return self.get_display_text(false);
        }
        let cursor = &self.config.cursor;
        let cursor_units = utf16_len(cursor);
        let body_budget = max_units.saturating_sub(cursor_units);
        let body = if utf16_len(&self.accumulated) > body_budget {
            truncate_utf16(&self.accumulated, body_budget)
        } else {
            self.accumulated.clone()
        };
        if cursor.is_empty() {
            body
        } else {
            format!("{body}{cursor}")
        }
    }

    /// Return the exact text of the last successful send or edit.
    pub fn last_sent_text(&self) -> &str {
        &self.last_sent_text
    }

    /// The visible prefix already delivered to the user — the last sent text
    /// with the cursor stripped.
    pub fn visible_prefix(&self) -> String {
        let prefix = &self.last_sent_text;
        if !self.config.cursor.is_empty() && prefix.ends_with(&self.config.cursor) {
            prefix[..prefix.len() - self.config.cursor.len()].to_string()
        } else {
            prefix.clone()
        }
    }

    /// Return only the portion of `final_text` the user has **not** already
    /// seen.  Used by the fallback path to avoid re-sending visible content.
    pub fn continuation_text(&self, final_text: &str) -> String {
        let prefix = if self.fallback_prefix.is_empty() {
            self.visible_prefix()
        } else {
            self.fallback_prefix.clone()
        };
        if !prefix.is_empty() && final_text.starts_with(&prefix) {
            final_text[prefix.len()..].trim_start().to_string()
        } else {
            final_text.to_string()
        }
    }

    // -- Edit result callbacks ----------------------------------------------

    /// Record a successful edit.  Resets flood strikes and updates tracking.
    pub fn mark_edit_success(&mut self, message_id: &str) {
        let preview = self.get_preview_text();
        self.mark_edit_success_with_text(message_id, preview);
    }

    /// Record a successful edit with the exact delivered preview text.
    pub fn mark_edit_success_with_text(&mut self, message_id: &str, sent_text: String) {
        self.message_id = Some(message_id.to_string());
        self.already_sent = true;
        self.last_sent_text = sent_text;
        self.last_edit_time = Some(Instant::now());
        self.message_created_at.get_or_insert_with(Instant::now);
        self.flood_strikes = 0;
    }

    /// Record a successful cursor-less final edit in place on the anchor message.
    pub fn mark_final_edit_success(&mut self, message_id: &str, final_text: &str) {
        self.message_id = Some(message_id.to_string());
        self.already_sent = true;
        self.last_sent_text = final_text.to_string();
        self.last_edit_time = Some(Instant::now());
        self.message_created_at.get_or_insert_with(Instant::now);
        self.flood_strikes = 0;
        self.final_response_sent = true;
        self.final_content_delivered = true;
    }

    /// Record a successful fresh-final send. Segment-boundary callers pass
    /// `is_turn_final=false`, which updates the visible message without
    /// claiming the actual assistant final answer was delivered.
    pub fn mark_fresh_final_success(&mut self, message_id: &str, is_turn_final: bool) {
        self.message_id = Some(message_id.to_string());
        self.already_sent = true;
        self.last_sent_text = self.accumulated.clone();
        self.last_edit_time = Some(Instant::now());
        self.message_created_at = Some(Instant::now());
        if is_turn_final {
            self.final_response_sent = true;
            self.final_content_delivered = true;
        } else {
            self.final_response_sent = false;
            self.final_content_delivered = false;
        }
    }

    /// Record a failed edit.
    ///
    /// When `is_flood` is true, uses adaptive backoff: doubles the edit
    /// interval and increments the flood-strike counter.  After
    /// `max_flood_strikes` consecutive flood failures, permanently disables
    /// progressive edits and enters fallback mode.
    ///
    /// Non-flood failures immediately enter fallback mode.
    pub fn mark_edit_failed(&mut self, is_flood: bool) {
        self.mark_edit_failed_with_retry_after(is_flood, None);
    }

    /// Record a failed edit, honoring server-provided `retry_after_secs` (up to 30s)
    /// when rate limited.
    pub fn mark_edit_failed_with_retry_after(
        &mut self,
        is_flood: bool,
        retry_after_secs: Option<u64>,
    ) {
        if is_flood {
            self.flood_strikes += 1;
            let doubled = (self.current_edit_interval_ms.saturating_mul(2)).min(10_000);
            self.current_edit_interval_ms = match retry_after_secs {
                Some(secs) if secs > 0 => {
                    doubled.max(secs.saturating_mul(1000).min(MAX_EDIT_BACKOFF_MS))
                }
                _ => doubled,
            };

            if self.flood_strikes < self.max_flood_strikes {
                self.last_edit_time = Some(Instant::now());
                return;
            }
        }

        self.fallback_prefix = self.visible_prefix();
        self.fallback_final_send = true;
        self.edit_supported = false;
        self.already_sent = true;
    }

    /// Record a failed edit from a typed send-failure category.
    pub fn mark_edit_failed_by_kind(&mut self, kind: SendErrorKind) {
        self.mark_edit_failed_with_retry_after(matches!(kind, SendErrorKind::RateLimited), None);
    }

    /// Record a failed edit from the shared gateway error taxonomy.
    pub fn mark_edit_failed_for_error(&mut self, error: &GatewayError) {
        let retry_after = match error {
            GatewayError::RateLimited { retry_after_secs } => *retry_after_secs,
            _ => None,
        };
        let is_flood = matches!(error.send_error_kind(), SendErrorKind::RateLimited);
        self.mark_edit_failed_with_retry_after(is_flood, retry_after);
    }

    // -- Segment management -------------------------------------------------

    /// Does the consumer need the caller to start a new message (i.e., there
    /// is no current `message_id` to edit)?
    pub fn needs_new_message(&self) -> bool {
        self.message_id.is_none()
    }

    /// Reset segment state after a segment break or commentary delivery.
    /// Clears `message_id`, `accumulated`, `last_sent_text`, and the
    /// fallback fields so the next delta starts a fresh message.
    pub fn reset_segment(&mut self) {
        self.message_id = None;
        self.accumulated.clear();
        self.last_sent_text.clear();
        self.fallback_final_send = false;
        self.fallback_prefix.clear();
        self.message_created_at = None;
        self.final_response_sent = false;
        self.final_content_delivered = false;
        self.untracked_preview = false;
    }

    /// Variant of `reset_segment` that preserves the `"__no_edit__"` sentinel
    /// — used on segment breaks when the platform never returned a real
    /// message ID.
    pub fn reset_segment_preserve_no_edit(&mut self) {
        if self.message_id.as_deref() == Some("__no_edit__") {
            return;
        }
        self.reset_segment();
    }

    /// Whether the last sent text matches `text`, meaning an edit would be
    /// redundant.
    pub fn is_redundant_edit(&self, text: &str) -> bool {
        !self.last_sent_text.is_empty() && self.last_sent_text == text
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -- StreamConfig -------------------------------------------------------

    #[test]
    fn restore_snapshot_preserves_untracked_state() {
        let mut consumer = StreamConsumer::new("telegram", "chat1", StreamConfig::default());
        consumer.restore_snapshot("完整段".to_string(), "可见".to_string(), None, true);
        assert!(consumer.untracked_preview());
        assert!(!consumer.edit_supported());
        assert_eq!(consumer.accumulated(), "完整段");
        assert_eq!(consumer.visible_prefix(), "可见");
    }

    #[test]
    fn stream_config_default() {
        let config = StreamConfig::default();
        assert_eq!(config.edit_interval_ms, 800);
        assert_eq!(config.buffer_threshold, 24);
        assert_eq!(config.max_message_length, 4096);
        assert_eq!(config.cursor, " ▉");
        assert_eq!(config.fresh_final_after_seconds, 0.0);
    }

    // -- StreamSegmentEvent -------------------------------------------------

    #[test]
    fn segment_event_variants() {
        let delta = StreamSegmentEvent::Delta("hello".into());
        assert_eq!(delta, StreamSegmentEvent::Delta("hello".into()));
        assert_ne!(delta, StreamSegmentEvent::SegmentBreak);
        assert_ne!(delta, StreamSegmentEvent::Done);

        let commentary = StreamSegmentEvent::Commentary("thinking…".into());
        assert_eq!(
            commentary,
            StreamSegmentEvent::Commentary("thinking…".into()),
        );
    }

    // -- StreamHandle -------------------------------------------------------

    #[test]
    fn stream_handle_new() {
        let handle = StreamHandle::new("telegram", "chat123");
        assert_eq!(handle.platform, "telegram");
        assert_eq!(handle.chat_id, "chat123");
        assert!(handle.message_id.is_none());
        assert!(handle.content.is_empty());
        assert!(handle.edit_supported);
        assert!(!handle.already_sent);
        assert!(!handle.final_response_sent);
        assert!(!handle.fallback_final_send);
        assert_eq!(handle.flood_strikes, 0);
        assert_eq!(handle.max_flood_strikes, 3);
        assert_eq!(handle.current_edit_interval_ms, 800);
        assert!(handle.last_sent_text.is_empty());
    }

    #[test]
    fn stream_handle_preserves_defaults_when_reading_older_state() {
        let handle: StreamHandle = serde_json::from_value(serde_json::json!({
            "id": "legacy-stream",
            "platform": "test",
            "chat_id": "chat1",
            "message_id": "message1",
            "content": "Draft",
            "buffered_since_edit": 5,
            "created_at": "2026-01-01T00:00:00Z",
        }))
        .unwrap();

        assert!(handle.edit_supported);
        assert_eq!(handle.current_edit_interval_ms, 800);
        assert_eq!(handle.message_id.as_deref(), Some("message1"));
        assert_eq!(handle.content, "Draft");
    }

    // -- StreamManager ------------------------------------------------------

    #[tokio::test]
    async fn stream_manager_start_and_finish() {
        let manager = StreamManager::with_defaults();
        let handle = manager.start_stream("telegram", "chat1").await;
        let id = handle.id.clone();

        let content = manager.get_stream_content(&id).await;
        assert_eq!(content, Some(String::new()));

        let final_content = manager.finish_stream(&id).await;
        assert_eq!(final_content, Some(String::new()));

        assert!(manager.get_stream_content(&id).await.is_none());
    }

    #[tokio::test]
    async fn stream_manager_update_and_flush() {
        let manager = StreamManager::new(StreamConfig {
            edit_interval_ms: u64::MAX,
            buffer_threshold: 5,
            ..StreamConfig::default()
        });

        let id = manager.start_stream("telegram", "chat1").await.id;
        assert_eq!(manager.update_stream(&id, "hi").await, Some(false));
        assert_eq!(manager.update_stream(&id, " there").await, Some(true));

        manager.set_message_id(&id, "message1").await;
        {
            let mut streams = manager.streams.write().await;
            let handle = streams.get_mut(&id).unwrap();
            assert_eq!(handle.message_id.as_deref(), Some("message1"));
            handle.last_edit_at = Some(jiff::Timestamp::new(0, 0).unwrap());
        }

        assert_eq!(manager.update_stream(&id, "!").await, Some(false));
        assert_eq!(manager.update_stream(&id, " See you.").await, Some(true));
        assert_eq!(
            manager.finish_stream(&id).await.as_deref(),
            Some("hi there! See you.")
        );
    }

    #[test]
    fn stream_manager_split_content_short() {
        let config = StreamConfig {
            max_message_length: 100,
            ..Default::default()
        };
        let manager = StreamManager::new(config);
        let chunks = manager.split_content("short message");
        assert_eq!(chunks.len(), 1);
    }

    #[test]
    fn stream_manager_split_content_long() {
        let config = StreamConfig {
            max_message_length: 10,
            ..Default::default()
        };
        let manager = StreamManager::new(config);
        let long = "abc\ndefghij\nklmn";
        assert_eq!(manager.config().max_message_length, 10);
        assert!(manager.should_split(long));
        let chunks = manager.split_content(long);
        assert_eq!(chunks, ["abc\n", "defghij\n", "klmn"]);
        assert_eq!(
            manager.split_content("abcdefghij\nklmnopqrst"),
            ["abcdefghij", "\n", "klmnopqrst"]
        );
    }

    #[test]
    fn stream_manager_split_content_multibyte_utf8_never_panics() {
        let config = StreamConfig {
            max_message_length: 5,
            ..Default::default()
        };
        let manager = StreamManager::new(config);
        let text = "你好世界🎉🚀测试";
        let chunks = manager.split_content(text);
        assert_eq!(chunks.concat(), text);
        assert!(chunks.iter().all(|c| !c.is_empty()));
    }

    // -- StreamConsumer -----------------------------------------------------

    #[test]
    fn consumer_new_defaults() {
        let c = StreamConsumer::new("telegram", "chat1", StreamConfig::default());
        assert_eq!(c.platform(), "telegram");
        assert_eq!(c.chat_id(), "chat1");
        assert!(c.message_id().is_none());
        assert!(c.accumulated().is_empty());
        assert!(!c.already_sent());
        assert!(!c.final_response_sent());
        assert!(!c.final_content_delivered());
        assert!(c.edit_supported());
        assert!(!c.fallback_final_send());
        assert_eq!(c.flood_strikes(), 0);
        assert_eq!(c.current_edit_interval_ms(), 800);
    }

    #[test]
    fn consumer_on_delta_accumulates() {
        let mut c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        c.on_delta("Hello");
        c.on_delta(", world!");
        assert_eq!(c.accumulated(), "Hello, world!");
    }

    #[test]
    fn consumer_empty_delta_ignored() {
        let mut c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        c.on_delta("");
        assert!(c.accumulated().is_empty());
    }

    #[test]
    fn consumer_display_text_with_cursor() {
        let mut c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        c.on_delta("streaming");
        assert_eq!(c.get_display_text(false), "streaming ▉");
        assert_eq!(c.get_display_text(true), "streaming");
    }

    #[test]
    fn consumer_display_text_no_cursor() {
        let config = StreamConfig {
            cursor: String::new(),
            ..Default::default()
        };
        let mut c = StreamConsumer::new("tg", "c1", config);
        c.on_delta("streaming");
        assert_eq!(c.get_display_text(false), "streaming");
        assert_eq!(c.get_display_text(true), "streaming");
    }

    #[test]
    fn consumer_mark_edit_success() {
        let mut c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        c.on_delta("hello");
        c.mark_edit_success("msg_42");

        assert_eq!(c.message_id(), Some("msg_42"));
        assert!(c.already_sent());
        assert_eq!(c.flood_strikes(), 0);
        assert_eq!(c.last_sent_text, "hello ▉");
    }

    #[test]
    fn consumer_flood_backoff() {
        let mut c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        c.on_delta("text");
        c.mark_edit_success("msg_1");

        // First flood strike — doubles interval, does NOT disable edits.
        c.mark_edit_failed(true);
        assert_eq!(c.flood_strikes(), 1);
        assert_eq!(c.current_edit_interval_ms(), 1600);
        assert!(c.edit_supported());

        // Second flood strike
        c.mark_edit_failed(true);
        assert_eq!(c.flood_strikes(), 2);
        assert_eq!(c.current_edit_interval_ms(), 3200);
        assert!(c.edit_supported());

        // Third strike — disables edits, enters fallback
        c.mark_edit_failed(true);
        assert_eq!(c.flood_strikes(), 3);
        assert!(!c.edit_supported());
        assert!(c.fallback_final_send());
    }

    #[test]
    fn consumer_rate_limited_retry_after_honored_and_throttles_buffer() {
        let mut c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        c.on_delta("initial anchor text beyond threshold 24 chars");
        assert!(c.should_flush());
        c.mark_edit_success("msg_1");
        // Immediately after anchor edit, large delta must still respect edit_interval_ms.
        c.on_delta(&"x".repeat(200));
        assert!(!c.should_flush());

        c.mark_edit_failed_for_error(&GatewayError::RateLimited {
            retry_after_secs: Some(9),
        });
        assert_eq!(c.flood_strikes(), 1);
        assert_eq!(c.current_edit_interval_ms(), 9_000);
        assert!(!c.should_flush());
    }

    #[test]
    fn consumer_non_flood_failure_immediate_fallback() {
        let mut c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        c.on_delta("text");
        c.mark_edit_success("msg_1");

        c.mark_edit_failed(false);
        assert!(!c.edit_supported());
        assert!(c.fallback_final_send());
        assert!(c.already_sent());
    }

    #[test]
    fn consumer_rate_limited_error_uses_flood_backoff() {
        let mut c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        c.on_delta("text");
        c.mark_edit_success("msg_1");

        c.mark_edit_failed_for_error(&GatewayError::SendFailed(
            "Too Many Requests: retry after 3".into(),
        ));

        assert_eq!(c.flood_strikes(), 1);
        assert_eq!(c.current_edit_interval_ms(), 1600);
        assert!(c.edit_supported());
        assert!(!c.fallback_final_send());
    }

    #[test]
    fn consumer_permanent_send_error_falls_back_immediately() {
        let mut c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        c.on_delta("text");
        c.mark_edit_success("msg_1");

        c.mark_edit_failed_for_error(&GatewayError::SendFailed(
            "Forbidden: bot was blocked by the user".into(),
        ));

        assert_eq!(c.flood_strikes(), 0);
        assert!(!c.edit_supported());
        assert!(c.fallback_final_send());
        assert!(c.already_sent());
    }

    #[test]
    fn consumer_continuation_text() {
        let mut c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        c.on_delta("Hello world, ");
        c.mark_edit_success("msg_1");

        // Simulate fallback — the visible prefix is "Hello world, " (cursor stripped).
        c.mark_edit_failed(false);

        let full = "Hello world, this is the rest";
        let cont = c.continuation_text(full);
        assert_eq!(cont, "this is the rest");
    }

    #[test]
    fn consumer_continuation_no_prefix() {
        let c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        let cont = c.continuation_text("brand new text");
        assert_eq!(cont, "brand new text");
    }

    #[test]
    fn consumer_needs_new_message() {
        let mut c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        assert!(c.needs_new_message());

        c.mark_edit_success("msg_1");
        assert!(!c.needs_new_message());
    }

    #[test]
    fn consumer_reset_segment() {
        let mut c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        c.on_delta("data");
        c.mark_edit_success("msg_1");
        c.fallback_final_send = true;
        c.fallback_prefix = "prefix".to_string();
        c.mark_done();

        c.on_segment_break();
        assert_eq!(c.get_display_text(true), "data");
        c.reset_segment_preserve_no_edit();

        assert!(c.message_id().is_none());
        assert!(c.accumulated().is_empty());
        assert!(c.last_sent_text.is_empty());
        assert!(!c.fallback_final_send());
        assert!(c.fallback_prefix.is_empty());
        assert!(!c.final_response_sent());
        assert!(!c.final_content_delivered());
    }

    #[test]
    fn consumer_reset_segment_preserve_no_edit() {
        let mut c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        c.message_id = Some("__no_edit__".to_string());
        c.on_delta("data");

        c.reset_segment_preserve_no_edit();
        assert_eq!(c.message_id(), Some("__no_edit__"));
        assert!(!c.accumulated().is_empty());
    }

    #[test]
    fn consumer_is_redundant_edit() {
        let mut c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        assert!(!c.is_redundant_edit("anything"));

        c.on_delta("hello");
        c.mark_edit_success("msg_1");
        assert!(c.is_redundant_edit("hello ▉"));
        assert!(!c.is_redundant_edit("hello world ▉"));
    }

    #[test]
    fn consumer_should_flush_empty() {
        let c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        assert!(!c.should_flush());
    }

    #[test]
    fn consumer_should_flush_buffer_threshold() {
        let config = StreamConfig {
            buffer_threshold: 5,
            ..Default::default()
        };
        let mut c = StreamConsumer::new("tg", "c1", config);
        c.on_delta("hi");
        // 2 chars < threshold 5 and no prior edit → no flush
        assert!(!c.should_flush());

        c.on_delta("hello");
        // 7 chars ≥ threshold 5 → flush
        assert!(c.should_flush());
    }

    #[test]
    fn consumer_should_flush_small_delta_after_edit_interval() {
        let config = StreamConfig {
            edit_interval_ms: 0,
            ..StreamConfig::default()
        };
        let mut consumer = StreamConsumer::new("test", "chat1", config);
        consumer.on_delta("hi");
        assert!(!consumer.should_flush());

        consumer.mark_edit_success("message1");
        consumer.on_delta("!");
        assert_eq!(consumer.config().edit_interval_ms, 0);
        assert!(consumer.should_flush());
    }

    #[test]
    fn consumer_should_flush_not_when_edits_disabled() {
        let config = StreamConfig {
            buffer_threshold: 2,
            ..Default::default()
        };
        let mut c = StreamConsumer::new("tg", "c1", config);
        c.on_delta("lots of text");
        c.edit_supported = false;
        assert!(!c.should_flush());
    }

    #[test]
    fn consumer_mark_done() {
        let mut c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        c.on_delta("response");
        c.already_sent = true;
        c.mark_done();
        assert!(c.final_response_sent());
        assert!(c.final_content_delivered());
    }

    #[test]
    fn consumer_mark_done_no_content() {
        let mut c = StreamConsumer::new("tg", "c1", StreamConfig::default());
        c.already_sent = true;
        c.mark_done();
        assert!(!c.final_response_sent());
        assert!(!c.final_content_delivered());
    }

    #[test]
    fn consumer_fresh_final_threshold_is_configurable_and_sentinel_safe() {
        let mut disabled = StreamConsumer::new(
            "tg",
            "c1",
            StreamConfig {
                fresh_final_after_seconds: 0.0,
                ..StreamConfig::default()
            },
        );
        disabled.on_delta("preview");
        disabled.mark_edit_success("msg_1");
        assert!(!disabled.should_send_fresh_final(true));

        let mut no_edit = StreamConsumer::new(
            "tg",
            "c1",
            StreamConfig {
                fresh_final_after_seconds: 0.001,
                ..StreamConfig::default()
            },
        );
        no_edit.on_delta("preview");
        no_edit.mark_edit_success("__no_edit__");
        std::thread::sleep(std::time::Duration::from_millis(2));
        assert!(!no_edit.should_send_fresh_final(true));
    }

    #[test]
    fn consumer_fresh_final_marks_only_turn_final_segments_delivered() {
        let mut c = StreamConsumer::new(
            "telegram",
            "chat",
            StreamConfig {
                fresh_final_after_seconds: 0.001,
                ..StreamConfig::default()
            },
        );
        c.on_delta("preamble");
        c.mark_edit_success("preview");
        std::thread::sleep(std::time::Duration::from_millis(2));
        assert!(c.should_send_fresh_final(true));

        c.mark_fresh_final_success("fresh-preamble", false);
        assert!(!c.final_response_sent());
        assert!(!c.final_content_delivered());

        c.reset_segment();
        c.on_delta("final answer");
        c.mark_edit_success("final-preview");
        c.mark_fresh_final_success("fresh-final", true);
        assert!(c.final_response_sent());
        assert!(c.final_content_delivered());
    }
}
