//! Official-parity prompt caching envelope planner, route policy, TTL `auto`,
//! and content-addressed `prompt_cache_key`.
//!
//! Mirrors `official/agent/prompt_caching.py`, `official/agent/prompt_cache_scope.py`,
//! `official/agent/agent_runtime_helpers.py::anthropic_prompt_cache_policy`, and
//! `official/agent/transports/codex.py::_content_cache_key`.

use hermes_config::PromptCacheTtl;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::provider::{
    PROMPT_CACHE_ENVELOPE_KEY, PROMPT_CACHE_KEY_ENABLED_KEY, PROMPT_CACHE_SCOPE_KEY,
    PROMPT_CACHE_STATIC_SYSTEM_PREFIX_KEY, PROMPT_CACHE_TOOL_PART_MARKERS_KEY,
    PROMPT_CACHE_TTL_KEY,
};

/// Maximum number of explicit `cache_control` breakpoints per request (Anthropic / envelope spec).
pub const MAX_CACHE_BREAKPOINTS: usize = 4;

/// Sources that run on machine/automation cadence and should use 5m TTL under `auto`.
const MACHINE_PACED_SOURCES: &[&str] = &[
    "subagent",
    "cron",
    "oneshot",
    "webhook",
    "kanban",
    "api",
    "api_server",
    "tool",
    "batch",
    "curator",
    "a2a",
    "msgraph_webhook",
    "gateway_hygiene",
];

/// Alibaba / OpenCode family providers whose Qwen routes accept envelope markers with 5m ceiling.
const ALIBABA_FAMILY_PROVIDERS: &[&str] = &["opencode", "opencode-go", "opencode-zen", "alibaba"];

/// Built-in non-custom provider identifiers. Any other provider configured in
/// `runtime_providers` / `llm_providers` is treated as a custom OpenAI-compatible route
/// (for example `new-api`).
const BUILTIN_PROVIDER_NAMES: &[&str] = &[
    "openai",
    "openai-codex",
    "codex",
    "anthropic",
    "openrouter",
    "nous",
    "nous-portal",
    "gemini",
    "google",
    "vertex",
    "bedrock",
    "qwen",
    "qwen-oauth",
    "alibaba",
    "dashscope",
    "kimi",
    "moonshot",
    "minimax",
    "minimax-cn",
    "copilot",
    "github-copilot",
    "opencode",
    "opencode-go",
    "opencode-zen",
    "xai",
    "grok",
    "deepseek",
    "ollama",
    "lmstudio",
    "vllm",
];

/// Concrete TTL after resolving `auto` and route ceilings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectiveCacheTtl {
    Off,
    FiveMinutes,
    OneHour,
}

impl EffectiveCacheTtl {
    pub fn as_wire_str(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::FiveMinutes => Some("5m"),
            Self::OneHour => Some("1h"),
        }
    }

    pub fn to_config_ttl(self) -> PromptCacheTtl {
        match self {
            Self::Off => PromptCacheTtl::Off,
            Self::FiveMinutes => PromptCacheTtl::FiveMinutes,
            Self::OneHour => PromptCacheTtl::OneHour,
        }
    }
}

/// Resolved request-level caching policy for an OpenAI-compatible / custom route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvelopeCachePolicy {
    /// Inject up to 4 `cache_control` breakpoints into OpenAI-wire `messages`.
    pub apply_breakpoints: bool,
    /// Attach content-addressed `prompt_cache_key: "pck_<24-hex>"` to request body.
    pub attach_prompt_cache_key: bool,
    /// Whether `role == "tool"` messages may carry part-level `cache_control` markers.
    /// False on LiteLLM routes to avoid 400 errors on `tool_result.content[0]`.
    pub tool_part_markers: bool,
    /// Effective TTL after `auto` resolution and route clamping.
    pub ttl: EffectiveCacheTtl,
}

impl EnvelopeCachePolicy {
    pub const DISABLED: Self = Self {
        apply_breakpoints: false,
        attach_prompt_cache_key: false,
        tool_part_markers: true,
        ttl: EffectiveCacheTtl::Off,
    };
}

/// Runtime options passed to [`apply_openai_envelope_cache_plan`].
#[derive(Debug, Clone, Default)]
pub struct EnvelopeCacheOptions<'a> {
    pub apply_breakpoints: bool,
    pub attach_prompt_cache_key: bool,
    pub tool_part_markers: bool,
    pub ttl: Option<&'a str>,
    pub scope_id: &'a str,
    pub static_system_prefix: Option<&'a str>,
}

/// True when `provider` is a custom provider (e.g. `new-api` from `custom_providers`).
pub fn is_custom_provider_route(provider: &str, configured_in_runtime_providers: bool) -> bool {
    let norm = provider.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return false;
    }
    if norm.starts_with("custom:") {
        return true;
    }
    configured_in_runtime_providers && !BUILTIN_PROVIDER_NAMES.contains(&norm.as_str())
}

/// True when the route looks like a LiteLLM OpenAI-compatible proxy.
pub fn is_litellm_route(provider: &str, base_url: Option<&str>) -> bool {
    let p = provider.trim().to_ascii_lowercase();
    if p.contains("litellm") {
        return true;
    }
    base_url
        .map(str::to_ascii_lowercase)
        .is_some_and(|u| u.contains("litellm"))
}

fn is_claude_model(model: &str) -> bool {
    model.to_ascii_lowercase().contains("claude")
}

fn is_kimi_or_moonshot_model(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    lower.contains("kimi") || lower.contains("moonshot")
}

fn is_qwen_model(model: &str) -> bool {
    model.to_ascii_lowercase().contains("qwen")
}

fn is_minimax_m25_model(model: &str) -> bool {
    model.to_ascii_lowercase().contains("minimax-m2.5")
}

fn is_machine_paced_source(platform: Option<&str>, delegate_depth: u32) -> bool {
    if delegate_depth > 0 {
        return true;
    }
    let Some(source) = platform.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let lower = source.to_ascii_lowercase();
    MACHINE_PACED_SOURCES.iter().any(|s| *s == lower)
}

fn route_clamps_1h_to_5m(
    provider: &str,
    model: &str,
    base_url: Option<&str>,
    is_auto: bool,
) -> bool {
    let p = provider.trim().to_ascii_lowercase();
    if p == "bedrock" || (is_auto && base_url.is_some_and(|u| u.contains("bedrock"))) {
        return true;
    }
    if p == "openrouter" && !is_auto {
        // Explicit 1h on OpenRouter clamps to 5m for parity with existing lifecycle contract.
        return true;
    }
    if is_minimax_m25_model(model) {
        return true;
    }
    if p == "opencode-go" {
        return false;
    }
    if is_qwen_model(model)
        || p == "qwen"
        || p == "qwen-oauth"
        || p == "dashscope"
        || ALIBABA_FAMILY_PROVIDERS.contains(&p.as_str())
    {
        return true;
    }
    false
}

/// Resolve concrete TTL (`Off`, `FiveMinutes`, `OneHour`) for a route and source.
///
/// Matches Official `auto_cache_ttl_for_source` + `effective_cache_ttl`:
/// - `Off` -> `Off`
/// - `FiveMinutes` -> `FiveMinutes`
/// - `OneHour` -> `OneHour` unless clamped by route (`bedrock`, `qwen`/`alibaba`, `minimax-m2.5`)
/// - `Auto` -> `FiveMinutes` for machine-paced sources (`cron`, `subagent`, `api`, `webhook`, etc.),
///   `OneHour` for human-paced sources (`cli`, `tui`, `telegram`, `discord`, etc.), clamped by route.
pub fn resolve_effective_cache_ttl(
    configured: PromptCacheTtl,
    provider: &str,
    model: &str,
    base_url: Option<&str>,
    platform: Option<&str>,
    delegate_depth: u32,
    is_custom_provider: bool,
) -> EffectiveCacheTtl {
    let p = provider.trim().to_ascii_lowercase();
    match configured {
        PromptCacheTtl::Off => EffectiveCacheTtl::Off,
        PromptCacheTtl::FiveMinutes => EffectiveCacheTtl::FiveMinutes,
        PromptCacheTtl::OneHour => {
            if route_clamps_1h_to_5m(&p, model, base_url, false) {
                EffectiveCacheTtl::FiveMinutes
            } else if p == "anthropic" || is_custom_provider || p == "opencode-go" {
                EffectiveCacheTtl::OneHour
            } else {
                EffectiveCacheTtl::FiveMinutes
            }
        }
        PromptCacheTtl::Auto => {
            if is_machine_paced_source(platform, delegate_depth) {
                return EffectiveCacheTtl::FiveMinutes;
            }
            if route_clamps_1h_to_5m(&p, model, base_url, true) {
                return EffectiveCacheTtl::FiveMinutes;
            }
            if p == "anthropic"
                || is_custom_provider
                || p == "opencode-go"
                || p == "openrouter"
                || p == "nous"
                || p == "nous-portal"
            {
                EffectiveCacheTtl::OneHour
            } else {
                EffectiveCacheTtl::FiveMinutes
            }
        }
    }
}

/// Determine whether an OpenAI-compatible route should receive `cache_control`
/// envelope breakpoints and/or `prompt_cache_key`.
#[allow(clippy::too_many_arguments)]
pub fn resolve_envelope_cache_policy(
    configured_ttl: PromptCacheTtl,
    provider: &str,
    model: &str,
    base_url: Option<&str>,
    platform: Option<&str>,
    delegate_depth: u32,
    configured_in_runtime_providers: bool,
    explicit_provider_prompt_caching: Option<bool>,
) -> EnvelopeCachePolicy {
    if configured_ttl.is_disabled() || explicit_provider_prompt_caching == Some(false) {
        return EnvelopeCachePolicy::DISABLED;
    }
    if base_url.is_some_and(|u| {
        crate::provider_profiles::is_native_gemini_base_url(u)
            || u.to_ascii_lowercase()
                .contains("generativelanguage.googleapis.com")
    }) {
        return EnvelopeCachePolicy::DISABLED;
    }

    let is_custom = is_custom_provider_route(provider, configured_in_runtime_providers);
    let ttl = resolve_effective_cache_ttl(
        configured_ttl,
        provider,
        model,
        base_url,
        platform,
        delegate_depth,
        is_custom,
    );
    if ttl == EffectiveCacheTtl::Off {
        return EnvelopeCachePolicy::DISABLED;
    }

    let p = provider.trim().to_ascii_lowercase();
    let url_lower = base_url.map(str::to_ascii_lowercase).unwrap_or_default();
    let is_litellm = is_litellm_route(&p, base_url);

    let apply_breakpoints = if let Some(explicit) = explicit_provider_prompt_caching {
        explicit
    } else if is_custom {
        // Custom OpenAI-compatible gateways (e.g. new-api / One-API / custom proxy):
        // emit the 4-breakpoint envelope so upstream Claude/Kimi/Qwen/aggregator routes
        // cache the static system prefix, tools, and recent conversation tail.
        true
    } else if p == "openrouter" || url_lower.contains("openrouter.ai") {
        is_claude_model(model) || is_kimi_or_moonshot_model(model)
    } else if p == "nous" || p == "nous-portal" || url_lower.contains("nousresearch.com") {
        is_claude_model(model) || is_kimi_or_moonshot_model(model) || is_qwen_model(model)
    } else if is_litellm && is_claude_model(model) {
        true
    } else if ALIBABA_FAMILY_PROVIDERS.contains(&p.as_str()) && is_qwen_model(model) {
        true
    } else {
        false
    };

    let attach_prompt_cache_key = if let Some(explicit) = explicit_provider_prompt_caching {
        explicit
    } else {
        is_custom
            || apply_breakpoints
            || matches!(
                p.as_str(),
                "openai"
                    | "openai-codex"
                    | "codex"
                    | "openrouter"
                    | "nous"
                    | "nous-portal"
                    | "xai"
                    | "grok"
            )
    };

    EnvelopeCachePolicy {
        apply_breakpoints,
        attach_prompt_cache_key,
        tool_part_markers: !is_litellm,
        ttl,
    }
}

/// Build a rotation-stable cache scope identifier for `prompt_cache_key`.
///
/// Matches Official `official/agent/prompt_cache_scope.py::declared_conversation_scope`:
/// `"gwk_" + sha256(f"{platform}|{session_id}")[:24]`.
pub fn resolve_prompt_cache_scope(platform: Option<&str>, session_id: Option<&str>) -> String {
    let sid = session_id.map(str::trim).filter(|s| !s.is_empty());
    let plat = platform.map(str::trim).filter(|s| !s.is_empty());
    match (plat, sid) {
        (Some(p), Some(s)) => {
            let mut hasher = Sha256::new();
            hasher.update(p.as_bytes());
            hasher.update(b"|");
            hasher.update(s.as_bytes());
            let hex = hex_sha256(hasher.finalize().as_slice());
            format!("gwk_{}", &hex[..24])
        }
        (None, Some(s)) => s.to_string(),
        _ => String::new(),
    }
}

/// Content-addressed `prompt_cache_key` matching Official `codex.py::_content_cache_key`:
/// `"pck_" + sha256(f"{scope_id}\0{instructions}\0{canonical_tools_json}")[:24]`.
pub fn compute_prompt_cache_key(
    scope_id: &str,
    system_instructions: &str,
    tools: Option<&Value>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(scope_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(system_instructions.as_bytes());
    hasher.update(b"\0");
    if let Some(tools_val) = tools {
        let canonical = canonical_json_string(tools_val);
        hasher.update(canonical.as_bytes());
    }
    let hex = hex_sha256(hasher.finalize().as_slice());
    format!("pck_{}", &hex[..24])
}

fn hex_sha256(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn canonical_json_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string()),
        Value::Array(items) => {
            let mut out = String::from("[");
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json_string(item));
            }
            out.push(']');
            out
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = String::from("{");
            for (idx, key) in keys.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_string()));
                out.push(':');
                if let Some(v) = map.get(*key) {
                    out.push_str(&canonical_json_string(v));
                }
            }
            out.push('}');
            out
        }
    }
}

/// Build an Anthropic / OpenAI-envelope `cache_control` marker object.
pub fn build_cache_control_marker(ttl: Option<&str>) -> Value {
    if ttl == Some("1h") {
        json!({"type": "ephemeral", "ttl": "1h"})
    } else {
        json!({"type": "ephemeral"})
    }
}

/// Strip existing `cache_control` markers from OpenAI-wire messages so retries and
/// failovers remain idempotent and never exceed the 4-breakpoint budget.
pub fn strip_openai_cache_control(messages: &mut [Value]) {
    for msg in messages {
        if let Some(obj) = msg.as_object_mut() {
            obj.remove("cache_control");
            if let Some(Value::Array(parts)) = obj.get_mut("content") {
                for part in parts.iter_mut() {
                    if let Some(part_obj) = part.as_object_mut() {
                        part_obj.remove("cache_control");
                    }
                }
            }
        }
    }
}

fn extract_system_text(body: &Value) -> String {
    let Some(messages) = body.get("messages").and_then(Value::as_array) else {
        return String::new();
    };
    let mut out = String::new();
    for msg in messages {
        if msg.get("role").and_then(Value::as_str) != Some("system") {
            break;
        }
        match msg.get("content") {
            Some(Value::String(s)) => {
                if !out.is_empty() {
                    out.push_str("\n\n");
                }
                out.push_str(s);
            }
            Some(Value::Array(parts)) => {
                for part in parts {
                    if let Some(t) = part.get("text").and_then(Value::as_str) {
                        if !out.is_empty() {
                            out.push_str("\n\n");
                        }
                        out.push_str(t);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn is_cacheable_envelope_message(msg: &Value, tool_part_markers: bool) -> bool {
    let Some(role) = msg.get("role").and_then(Value::as_str) else {
        return false;
    };
    match role {
        "user" | "assistant" => {}
        "tool" if tool_part_markers => {}
        _ => return false,
    }
    match msg.get("content") {
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(parts)) => parts.iter().any(|p| {
            !matches!(
                p.get("type").and_then(Value::as_str),
                Some("thinking" | "redacted_thinking")
            )
        }),
        _ => false,
    }
}

fn mark_envelope_message(msg: &mut Value, marker: &Value) -> bool {
    let Some(obj) = msg.as_object_mut() else {
        return false;
    };
    match obj.get_mut("content") {
        Some(Value::String(text)) => {
            if text.is_empty() {
                return false;
            }
            let owned = text.clone();
            obj.insert(
                "content".to_string(),
                json!([{"type": "text", "text": owned, "cache_control": marker}]),
            );
            true
        }
        Some(Value::Array(parts)) => {
            if let Some(last) = parts.iter_mut().rev().find(|p| {
                !matches!(
                    p.get("type").and_then(Value::as_str),
                    Some("thinking" | "redacted_thinking")
                )
            }) {
                if let Some(part_obj) = last.as_object_mut() {
                    part_obj.insert("cache_control".to_string(), marker.clone());
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

fn mark_envelope_system_message(
    msg: &mut Value,
    marker: &Value,
    static_system_prefix: Option<&str>,
) -> usize {
    let Some(obj) = msg.as_object_mut() else {
        return 0;
    };
    match obj.get("content") {
        Some(Value::String(full_text)) => {
            if full_text.is_empty() {
                return 0;
            }
            if let Some(prefix) = static_system_prefix.filter(|p| !p.is_empty()) {
                if let Some(rest) = full_text.strip_prefix(prefix) {
                    if !rest.is_empty() {
                        obj.insert(
                            "content".to_string(),
                            json!([
                                {"type": "text", "text": prefix, "cache_control": marker},
                                {"type": "text", "text": rest, "cache_control": marker}
                            ]),
                        );
                        return 2;
                    }
                    obj.insert(
                        "content".to_string(),
                        json!([{"type": "text", "text": prefix, "cache_control": marker}]),
                    );
                    return 1;
                }
            }
            let owned = full_text.clone();
            obj.insert(
                "content".to_string(),
                json!([{"type": "text", "text": owned, "cache_control": marker}]),
            );
            1
        }
        Some(Value::Array(_)) => usize::from(mark_envelope_message(msg, marker)),
        _ => 0,
    }
}

/// Apply the 4-breakpoint OpenAI-compatible prompt-cache envelope and/or
/// content-addressed `prompt_cache_key` to a serialized Chat Completions request body.
///
/// Runs as the final step of request assembly so marker placement sees the exact
/// wire messages and tools.
pub fn apply_openai_envelope_cache_plan(body: &mut Value, opts: &EnvelopeCacheOptions<'_>) {
    if opts.ttl == Some("off") {
        return;
    }

    // 1. Attach content-addressed `prompt_cache_key` when requested and not caller-supplied.
    if opts.attach_prompt_cache_key && body.get("prompt_cache_key").is_none() {
        let system_text = extract_system_text(body);
        let key = compute_prompt_cache_key(opts.scope_id, &system_text, body.get("tools"));
        body["prompt_cache_key"] = Value::String(key);
    }

    if !opts.apply_breakpoints {
        return;
    }

    // Respect caller-supplied top-level cache_control override.
    if body.get("cache_control").is_some() {
        return;
    }

    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    if messages.is_empty() {
        return;
    }

    strip_openai_cache_control(messages);

    let marker = build_cache_control_marker(opts.ttl);
    let mut used = 0usize;

    // Breakpoint(s) 1..=2 on leading system message (split into static prefix + volatile tail when known).
    if messages[0].get("role").and_then(Value::as_str) == Some("system") {
        used += mark_envelope_system_message(&mut messages[0], &marker, opts.static_system_prefix);
    }

    // Remaining breakpoints (up to 4 total) on the last cacheable non-system messages.
    let remaining = MAX_CACHE_BREAKPOINTS.saturating_sub(used);
    if remaining == 0 {
        return;
    }

    let cacheable_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .skip(usize::from(
            messages[0].get("role").and_then(Value::as_str) == Some("system"),
        ))
        .filter(|(_, m)| is_cacheable_envelope_message(m, opts.tool_part_markers))
        .map(|(i, _)| i)
        .collect();

    let start = cacheable_indices.len().saturating_sub(remaining);
    for &idx in &cacheable_indices[start..] {
        mark_envelope_message(&mut messages[idx], &marker);
    }
}

/// Extract [`EnvelopeCacheOptions`] from local control keys in `extra_body`.
/// Returns `None` when neither envelope breakpoints nor `prompt_cache_key` were requested.
pub fn extract_envelope_options_from_extra_body<'a>(
    extra_body: Option<&'a Value>,
) -> Option<EnvelopeCacheOptions<'a>> {
    let extra = extra_body?.as_object()?;
    let apply_breakpoints = extra
        .get(PROMPT_CACHE_ENVELOPE_KEY)
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let attach_prompt_cache_key = extra
        .get(PROMPT_CACHE_KEY_ENABLED_KEY)
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !apply_breakpoints && !attach_prompt_cache_key {
        return None;
    }
    let tool_part_markers = extra
        .get(PROMPT_CACHE_TOOL_PART_MARKERS_KEY)
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let ttl = extra.get(PROMPT_CACHE_TTL_KEY).and_then(Value::as_str);
    let scope_id = extra
        .get(PROMPT_CACHE_SCOPE_KEY)
        .and_then(Value::as_str)
        .unwrap_or("");
    let static_system_prefix = extra
        .get(PROMPT_CACHE_STATIC_SYSTEM_PREFIX_KEY)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());

    Some(EnvelopeCacheOptions {
        apply_breakpoints,
        attach_prompt_cache_key,
        tool_part_markers,
        ttl,
        scope_id,
        static_system_prefix,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn count_cache_control_markers(body: &Value) -> usize {
        let mut count = 0;
        if let Some(messages) = body.get("messages").and_then(Value::as_array) {
            for msg in messages {
                if msg.get("cache_control").is_some() {
                    count += 1;
                }
                if let Some(parts) = msg.get("content").and_then(Value::as_array) {
                    for part in parts {
                        if part.get("cache_control").is_some() {
                            count += 1;
                        }
                    }
                }
            }
        }
        count
    }

    #[test]
    fn ttl_auto_distinguishes_human_vs_machine_sources_and_clamps_routes() {
        // Custom provider (new-api) on human-paced telegram -> 1h
        assert_eq!(
            resolve_effective_cache_ttl(
                PromptCacheTtl::Auto,
                "new-api",
                "muse-ember-1.1",
                Some("https://newapi.example/v1"),
                Some("telegram"),
                0,
                true,
            ),
            EffectiveCacheTtl::OneHour
        );
        // Custom provider on machine-paced cron / subagent -> 5m
        assert_eq!(
            resolve_effective_cache_ttl(
                PromptCacheTtl::Auto,
                "new-api",
                "muse-ember-1.1",
                Some("https://newapi.example/v1"),
                Some("cron"),
                0,
                true,
            ),
            EffectiveCacheTtl::FiveMinutes
        );
        assert_eq!(
            resolve_effective_cache_ttl(
                PromptCacheTtl::Auto,
                "new-api",
                "muse-ember-1.1",
                Some("https://newapi.example/v1"),
                Some("telegram"),
                1, // delegated subagent
                true,
            ),
            EffectiveCacheTtl::FiveMinutes
        );
        // Qwen / Alibaba clamps 1h -> 5m
        assert_eq!(
            resolve_effective_cache_ttl(
                PromptCacheTtl::OneHour,
                "alibaba",
                "qwen3-coder",
                None,
                Some("cli"),
                0,
                false,
            ),
            EffectiveCacheTtl::FiveMinutes
        );
        // Explicit Off disables completely
        assert_eq!(
            resolve_effective_cache_ttl(
                PromptCacheTtl::Off,
                "new-api",
                "muse-ember-1.1",
                None,
                Some("telegram"),
                0,
                true,
            ),
            EffectiveCacheTtl::Off
        );
    }

    #[test]
    fn custom_newapi_route_enables_envelope_breakpoints_prompt_cache_key_and_1h_auto() {
        let policy = resolve_envelope_cache_policy(
            PromptCacheTtl::Auto,
            "new-api",
            "muse-ember-1.1",
            Some("https://newapi.example/v1"),
            Some("telegram"),
            0,
            true,
            None,
        );
        assert!(policy.apply_breakpoints);
        assert!(policy.attach_prompt_cache_key);
        assert!(policy.tool_part_markers);
        assert_eq!(policy.ttl, EffectiveCacheTtl::OneHour);

        // Explicit provider override false disables everything
        let disabled = resolve_envelope_cache_policy(
            PromptCacheTtl::Auto,
            "new-api",
            "muse-ember-1.1",
            Some("https://newapi.example/v1"),
            Some("telegram"),
            0,
            true,
            Some(false),
        );
        assert_eq!(disabled, EnvelopeCachePolicy::DISABLED);

        // Native Gemini is disabled
        let gemini = resolve_envelope_cache_policy(
            PromptCacheTtl::Auto,
            "custom-gem",
            "gemini-2.5-pro",
            Some("https://generativelanguage.googleapis.com/v1beta/openai"),
            Some("telegram"),
            0,
            true,
            None,
        );
        assert_eq!(gemini, EnvelopeCachePolicy::DISABLED);
    }

    #[test]
    fn openai_envelope_places_4_breakpoints_with_static_prefix_and_prompt_cache_key() {
        let static_prefix = "You are Hermes.\n\nStable guidance.";
        let volatile_tail = "\n\nConversation started: Friday, December 18, 2026";
        let full_system = format!("{static_prefix}{volatile_tail}");
        let mut body = json!({
            "model": "muse-ember-1.1",
            "messages": [
                {"role": "system", "content": full_system},
                {"role": "user", "content": "first question"},
                {"role": "assistant", "content": "first answer"},
                {"role": "user", "content": "second question"},
                {"role": "tool", "tool_call_id": "call_1", "content": "tool output"}
            ],
            "tools": [
                {"type": "function", "function": {"name": "read_file", "description": "Read", "parameters": {"type": "object"}}}
            ]
        });

        let scope = resolve_prompt_cache_scope(Some("telegram"), Some("sess-123"));
        assert!(scope.starts_with("gwk_"));
        assert_eq!(scope.len(), 28);

        let opts = EnvelopeCacheOptions {
            apply_breakpoints: true,
            attach_prompt_cache_key: true,
            tool_part_markers: true,
            ttl: Some("1h"),
            scope_id: &scope,
            static_system_prefix: Some(static_prefix),
        };

        apply_openai_envelope_cache_plan(&mut body, &opts);

        let pck = body["prompt_cache_key"]
            .as_str()
            .expect("prompt_cache_key set");
        assert!(pck.starts_with("pck_"));
        assert_eq!(pck.len(), 28);

        // System message split into 2 marked text parts
        let sys_parts = body["messages"][0]["content"]
            .as_array()
            .expect("system content array");
        assert_eq!(sys_parts.len(), 2);
        assert_eq!(sys_parts[0]["text"], static_prefix);
        assert_eq!(
            sys_parts[0]["cache_control"],
            json!({"type": "ephemeral", "ttl": "1h"})
        );
        assert_eq!(sys_parts[1]["text"], volatile_tail);
        assert_eq!(
            sys_parts[1]["cache_control"],
            json!({"type": "ephemeral", "ttl": "1h"})
        );

        // Total breakpoints = 4 (2 system + last 2 messages: user #3 + tool #4)
        assert_eq!(count_cache_control_markers(&body), 4);
        assert!(body["messages"][3]["content"][0]["cache_control"].is_object());
        assert!(body["messages"][4]["content"][0]["cache_control"].is_object());
        assert!(body["messages"][1]["content"].is_string());

        // Idempotent on retry: still 4 breakpoints, identical prompt_cache_key
        let pck_first = pck.to_string();
        apply_openai_envelope_cache_plan(&mut body, &opts);
        assert_eq!(count_cache_control_markers(&body), 4);
        assert_eq!(body["prompt_cache_key"].as_str(), Some(pck_first.as_str()));
    }

    #[test]
    fn litellm_route_skips_tool_part_markers_and_reallocates_budget() {
        let policy = resolve_envelope_cache_policy(
            PromptCacheTtl::FiveMinutes,
            "litellm",
            "claude-sonnet-4-6",
            Some("http://localhost:4000/v1"),
            Some("cli"),
            0,
            true,
            None,
        );
        assert!(policy.apply_breakpoints);
        assert!(!policy.tool_part_markers);

        let mut body = json!({
            "model": "claude-sonnet-4-6",
            "messages": [
                {"role": "system", "content": "sys"},
                {"role": "user", "content": "u1"},
                {"role": "assistant", "content": "a1"},
                {"role": "tool", "tool_call_id": "t1", "content": "tool result"}
            ]
        });
        let opts = EnvelopeCacheOptions {
            apply_breakpoints: true,
            attach_prompt_cache_key: true,
            tool_part_markers: false,
            ttl: Some("5m"),
            scope_id: "s1",
            static_system_prefix: None,
        };
        apply_openai_envelope_cache_plan(&mut body, &opts);

        // Tool message remains plain string without cache_control
        assert!(body["messages"][3]["content"].is_string());
        // System + u1 + a1 marked (3 markers, no ttl key for 5m)
        assert_eq!(count_cache_control_markers(&body), 3);
        assert_eq!(
            body["messages"][0]["content"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );
    }
}
