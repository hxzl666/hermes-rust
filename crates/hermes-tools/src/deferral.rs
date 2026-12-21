//! Official-parity tool deferral / lazy schema loading (`tool_search`, `tool_describe`, `tool_call`).
//!
//! Mirrors `official/tools/deferral.py` and `official/tools/tool_search_catalog.py`:
//! - Core direct tools remain eagerly exposed in `tools[]`.
//! - MCP tools (`mcp-*`), plugin tools, and cold/event-triggered built-ins are
//!   deferred behind 3 lightweight bridge tools (`tool_search`, `tool_describe`, `tool_call`).
//! - A deterministic, <=4k-token catalog listing is embedded in `tool_search`'s
//!   description with graceful per-group degradation (`full` -> `names` -> `mixed`/`groups` -> `none`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use hermes_config::{ToolSearchConfig, ToolSearchListingMode, ToolSearchMode};
use hermes_core::{JsonSchema, ToolError, ToolSchema};
use serde_json::{json, Value};

use crate::mcp_gateway::MCP_GATEWAY_TOOL;
use crate::registry::{ToolOverrides, ToolRegistry};

/// Bridge tool names matching official Hermes (`official/tools/tool_search_catalog.py`).
pub const TOOL_SEARCH_NAME: &str = "tool_search";
pub const TOOL_DESCRIBE_NAME: &str = "tool_describe";
pub const TOOL_CALL_NAME: &str = "tool_call";
pub const BRIDGE_TOOL_NAMES: &[&str] = &[TOOL_SEARCH_NAME, TOOL_DESCRIBE_NAME, TOOL_CALL_NAME];

/// Estimated characters per token for catalog budget checks (matches official `CHARS_PER_TOKEN = 4.0`).
pub const CHARS_PER_TOKEN: f64 = 4.0;
/// Maximum summary length per tool in `full` catalog mode.
pub const CATALOG_SUMMARY_MAX_CHARS: usize = 80;
/// Maximum queries accepted in a single `tool_search` call.
pub const MAX_QUERIES_PER_CALL: usize = 7;
/// Maximum tool names accepted in a single `tool_describe` call.
pub const MAX_DESCRIBE_NAMES_PER_CALL: usize = 10;
/// Maximum description chars returned inside `tool_search` tool metadata.
const SEARCH_RESULT_DESC_MAX_CHARS: usize = 500;

/// Default cold / event-triggered built-in tools deferred behind `tool_search`
/// when `tools.tool_search.defer` is unset (matches official `DEFAULT_CONFIG["tools"]["tool_search"]["defer"]`
/// plus Reformed Rust built-in name mappings).
pub const DEFAULT_DEFERRED_TOOLS: &[&str] = &[
    "computer_use",
    "session_search",
    "image_generate",
    "todo",
    "todo_list",
    "process",
    "process_registry",
    "process_manage",
    "cronjob",
    "cronjob_manage",
    "schedule_cronjob",
    "browser_vault",
    "browser_console",
    "browser_get_images",
    "browser_vision",
    "text_to_speech",
    "tts_premium",
    "video_analyze",
    "video_generate",
    "project_facts",
    "project_tree",
    "harness_cockpit",
    "ultra_autonomy",
    // Desktop GUI tools (official parity)
    "drive_preview",
    "gui_tour",
    "desktop_preview",
    "annotate_preview",
    "manage_catalog",
    "show_tip",
    "desktop_project",
    "close_terminal",
    "set_theme",
    "read_terminal",
    "read_window_below",
    "focus_pane",
];

/// Core direct tools that stay eagerly exposed in `tools[]` unless explicitly listed in `defer`.
pub const HERMES_CORE_DIRECT_TOOLS: &[&str] = &[
    "terminal",
    "read_file",
    "write_file",
    "patch",
    "search_files",
    "web_search",
    "web_extract",
    "web_crawl",
    "browser_navigate",
    "browser_snapshot",
    "browser_click",
    "browser_type",
    "browser_scroll",
    "browser_back",
    "browser_press",
    "browser_exec",
    "browser_cdp",
    "browser_dialog",
    "vision_analyze",
    "memory",
    "clarify",
    "execute_code",
    "delegate_task",
    "skills_list",
    "skill_view",
    "skill_manage",
    "manage_connections",
];

/// Toolsets that stay direct by default (MCP `mcp-*`, plugin `plugin-*`, and
/// non-core integration toolsets defer automatically).
const DIRECT_SURFACE_TOOLSETS: &[&str] = &[
    "web",
    "terminal",
    "file",
    "browser",
    "vision",
    "skills",
    "memory",
    "clarify",
    "code_execution",
    "delegation",
];

/// Degradation level chosen for the embedded deferred catalog listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListingForm {
    Full,
    Names,
    Mixed,
    Groups,
    None,
}

impl ListingForm {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Names => "names",
            Self::Mixed => "mixed",
            Self::Groups => "groups",
            Self::None => "none",
        }
    }
}

/// Entry describing a single deferred tool alongside its resolved toolset/source label.
#[derive(Debug, Clone)]
pub struct DeferredToolEntry {
    pub toolset: String,
    pub schema: ToolSchema,
}

/// Result of running [`assemble_tool_defs`].
#[derive(Debug, Clone)]
pub struct DeferralAssembly {
    /// True when the 3 bridge tools were injected and at least one tool was deferred.
    pub active: bool,
    /// Schemas sent to the LLM in `tools[]` (direct tools + 3 bridge tools when active).
    pub offered: Vec<ToolSchema>,
    /// Deferred tool schemas reachable via `tool_search` / `tool_describe` / `tool_call`.
    pub deferred: Vec<DeferredToolEntry>,
    /// Names of directly offered (non-bridge) tools, used for search "loaded" hints.
    pub direct_names: HashSet<String>,
    /// Selected catalog listing format.
    pub listing_form: ListingForm,
    /// Estimated token size (`ceil(chars / 4)`) of the embedded catalog listing.
    pub listing_tokens: usize,
    /// Serialized OpenAI-wire JSON byte length of all input tool schemas before deferral.
    pub before_schema_bytes: usize,
    /// Serialized OpenAI-wire JSON byte length of `offered` tool schemas after deferral.
    pub after_schema_bytes: usize,
}

/// Type alias for a bridged synchronous tool handler closure suitable for `AgentLoop`'s registry.
pub type BridgedToolFn = Arc<dyn Fn(Value) -> Result<String, ToolError> + Send + Sync>;

/// Estimate token count using official `CHARS_PER_TOKEN = 4.0`.
pub fn estimate_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    (text.len() as f64 / CHARS_PER_TOKEN).ceil() as usize
}

/// Compute the exact serialized OpenAI-wire `tools[]` JSON byte count for measurement.
pub fn serialized_schemas_bytes(schemas: &[ToolSchema]) -> usize {
    let wire: Vec<Value> = schemas
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                }
            })
        })
        .collect();
    serde_json::to_vec(&wire).map(|v| v.len()).unwrap_or(0)
}

/// Compute effective listing token budget:
/// `min(config.listing_max_tokens, ctx * threshold_pct / 100)` (with 10,000 fallback for pct leg
/// when `context_length` is unknown, capping at `listing_max_tokens`, default `4000`).
pub fn listing_token_budget(config: &ToolSearchConfig, context_length: Option<usize>) -> usize {
    let cap = config.effective_listing_max_tokens();
    let pct_leg = match context_length {
        Some(ctx) => (ctx.saturating_mul(config.effective_threshold_pct() as usize)) / 100,
        None => 10_000,
    };
    cap.min(pct_leg)
}

/// Resolve the active defer set from config (`None` -> `DEFAULT_DEFERRED_TOOLS`, `Some(list)` -> custom).
pub fn effective_defer_set(config: &ToolSearchConfig) -> HashSet<String> {
    match &config.defer {
        Some(custom) => custom
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        None => DEFAULT_DEFERRED_TOOLS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
    }
}

/// True when `name` is one of the 3 deferral bridge tools.
pub fn is_bridge_tool_name(name: &str) -> bool {
    BRIDGE_TOOL_NAMES.contains(&name)
}

/// Determine whether a tool should be deferred behind the `tool_search` bridge.
///
/// Mirrors `official/tools/deferral.py::is_deferrable_tool_name`:
/// 1. Bridge tools (`tool_search`, `tool_describe`, `tool_call`, `mcp`) -> never deferred.
/// 2. Explicitly listed in `defer_set` -> deferred.
/// 3. In `HERMES_CORE_DIRECT_TOOLS` -> stays direct (eager).
/// 4. MCP (`mcp-*`), plugin (`plugin-*`), or any non-core toolset -> deferred.
pub fn is_deferrable_tool(name: &str, toolset: Option<&str>, defer_set: &HashSet<String>) -> bool {
    if is_bridge_tool_name(name) || name == MCP_GATEWAY_TOOL {
        return false;
    }
    if defer_set.contains(name) {
        return true;
    }
    if HERMES_CORE_DIRECT_TOOLS.contains(&name) {
        return false;
    }
    match toolset {
        Some(ts) if ts.starts_with("mcp-") || ts.starts_with("plugin-") => true,
        Some(ts) => !DIRECT_SURFACE_TOOLSETS.contains(&ts),
        None => true,
    }
}

fn listing_group_label(toolset: &str) -> String {
    let stripped = toolset
        .strip_prefix("mcp-")
        .or_else(|| toolset.strip_prefix("plugin-"))
        .unwrap_or(toolset)
        .trim();
    if stripped.is_empty() {
        "other".to_string()
    } else {
        stripped.to_string()
    }
}

fn first_sentence_summary(description: &str, max_chars: usize) -> String {
    let trimmed = description.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let first_line = trimmed.lines().next().unwrap_or(trimmed).trim();
    let sentence = first_line
        .find(". ")
        .map(|idx| &first_line[..=idx])
        .unwrap_or(first_line);
    truncate_utf8_chars(sentence, max_chars)
}

fn truncate_utf8_chars(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_string();
    }
    if max_chars <= 3 {
        return input.chars().take(max_chars).collect();
    }
    let mut out: String = input.chars().take(max_chars - 3).collect();
    out.push_str("...");
    out
}

fn render_group_full(label: &str, entries: &[&DeferredToolEntry], headless: bool) -> String {
    let mut lines = Vec::with_capacity(entries.len() + 1);
    if !headless {
        lines.push(format!("{label} tools ({}):", entries.len()));
    }
    for entry in entries {
        let summary = first_sentence_summary(&entry.schema.description, CATALOG_SUMMARY_MAX_CHARS);
        if summary.is_empty() {
            lines.push(format!("- {}", entry.schema.name));
        } else {
            lines.push(format!("- {}: {}", entry.schema.name, summary));
        }
    }
    lines.join("\n")
}

fn render_group_names(label: &str, entries: &[&DeferredToolEntry], headless: bool) -> String {
    let names: Vec<&str> = entries.iter().map(|e| e.schema.name.as_str()).collect();
    if headless {
        format!("- {}", names.join(", "))
    } else {
        format!("{label} tools ({}): {}", entries.len(), names.join(", "))
    }
}

fn render_group_collapsed(label: &str, count: usize) -> String {
    format!("{label} ({count} tools — names not listed; discover via `tool_search`)")
}

/// Build the deterministic deferred catalog listing within `max_tokens` (`chars / 4`).
///
/// Mirrors `official/tools/tool_search_catalog.py::build_catalog_listing_with_form`:
/// tries `Full` -> `Names` -> iterative collapse of largest group (`Mixed` -> `Groups`) -> `None`.
pub fn build_catalog_listing(
    deferred: &[DeferredToolEntry],
    max_tokens: usize,
) -> (Option<String>, ListingForm) {
    if deferred.is_empty() || max_tokens == 0 {
        return (None, ListingForm::None);
    }

    let mut by_group: BTreeMap<String, Vec<&DeferredToolEntry>> = BTreeMap::new();
    for entry in deferred {
        by_group
            .entry(listing_group_label(&entry.toolset))
            .or_default()
            .push(entry);
    }
    for entries in by_group.values_mut() {
        entries.sort_by(|a, b| a.schema.name.cmp(&b.schema.name));
    }

    let mut headless: Vec<&DeferredToolEntry> = Vec::new();
    let mut named_groups: Vec<(String, Vec<&DeferredToolEntry>)> = Vec::new();
    for (label, entries) in by_group {
        if entries.len() == 1 {
            headless.push(entries[0]);
        } else {
            named_groups.push((label, entries));
        }
    }
    headless.sort_by(|a, b| a.schema.name.cmp(&b.schema.name));

    let header =
        "Deferred tool catalog (inspect schemas via `tool_describe`, invoke via `tool_call`):";

    let assemble_sections = |collapsed: &HashSet<usize>, use_names: bool| -> String {
        let mut sections = vec![header.to_string()];
        if !headless.is_empty() {
            let block = if use_names {
                render_group_names("built-in", &headless, true)
            } else {
                render_group_full("built-in", &headless, true)
            };
            sections.push(block);
        }
        for (idx, (label, entries)) in named_groups.iter().enumerate() {
            let block = if collapsed.contains(&idx) {
                render_group_collapsed(label, entries.len())
            } else if use_names {
                render_group_names(label, entries, false)
            } else {
                render_group_full(label, entries, false)
            };
            sections.push(block);
        }
        sections.join("\n")
    };

    // 1. Try full descriptions for all groups.
    let empty_collapsed = HashSet::new();
    let full_text = assemble_sections(&empty_collapsed, false);
    if estimate_tokens(&full_text) <= max_tokens {
        return (Some(full_text), ListingForm::Full);
    }

    // 2. Try compact comma-separated names for all groups.
    let names_text = assemble_sections(&empty_collapsed, true);
    if estimate_tokens(&names_text) <= max_tokens {
        return (Some(names_text), ListingForm::Names);
    }

    // 3. Iteratively collapse the largest remaining named group until it fits.
    let mut order: Vec<usize> = (0..named_groups.len()).collect();
    order.sort_by(|&a, &b| {
        named_groups[b]
            .1
            .len()
            .cmp(&named_groups[a].1.len())
            .then_with(|| named_groups[a].0.cmp(&named_groups[b].0))
    });

    let mut collapsed = HashSet::new();
    for idx in order {
        collapsed.insert(idx);
        let form = if collapsed.len() == named_groups.len() && headless.is_empty() {
            ListingForm::Groups
        } else {
            ListingForm::Mixed
        };
        let try_full = assemble_sections(&collapsed, false);
        if estimate_tokens(&try_full) <= max_tokens {
            return (Some(try_full), form);
        }
        let try_names = assemble_sections(&collapsed, true);
        if estimate_tokens(&try_names) <= max_tokens {
            return (Some(try_names), form);
        }
    }

    // 4. Final fallback: collapse everything including headless into a single summary line.
    let mut all_groups = vec![header.to_string()];
    if !headless.is_empty() {
        all_groups.push(render_group_collapsed("other", headless.len()));
    }
    for (label, entries) in &named_groups {
        all_groups.push(render_group_collapsed(label, entries.len()));
    }
    let summary = all_groups.join("\n");
    if estimate_tokens(&summary) <= max_tokens {
        return (Some(summary), ListingForm::Groups);
    }

    (None, ListingForm::None)
}

/// Build the 3 lightweight bridge tool schemas (`tool_search`, `tool_describe`, `tool_call`).
pub fn bridge_tool_schemas(
    catalog_listing: Option<&str>,
    default_limit: usize,
    max_limit: usize,
) -> Vec<ToolSchema> {
    let mut search_desc = String::from(
        "Search deferred tools by keyword or capability to find their names and summaries. \
         After finding relevant tools, call `tool_describe` to fetch their full parameter schemas, \
         then invoke them via `tool_call`.",
    );
    if let Some(listing) = catalog_listing.filter(|s| !s.trim().is_empty()) {
        search_desc.push_str("\n\n");
        search_desc.push_str(listing);
    }

    let search_params: JsonSchema = serde_json::from_value(json!({
        "type": "object",
        "properties": {
            "queries": {
                "type": "array",
                "items": { "type": "string" },
                "description": format!("One or more short search queries (up to {MAX_QUERIES_PER_CALL}).")
            },
            "limit": {
                "type": "integer",
                "description": format!("Maximum matches per query (default {default_limit}, max {max_limit}).")
            }
        },
        "required": ["queries"]
    }))
    .unwrap_or_else(|_| JsonSchema::object(Default::default(), Vec::new()));

    let describe_params: JsonSchema = serde_json::from_value(json!({
        "type": "object",
        "properties": {
            "names": {
                "type": "array",
                "items": { "type": "string" },
                "description": format!("Exact deferred tool names to inspect (up to {MAX_DESCRIBE_NAMES_PER_CALL}).")
            }
        },
        "required": ["names"]
    }))
    .unwrap_or_else(|_| JsonSchema::object(Default::default(), Vec::new()));

    let call_params: JsonSchema = serde_json::from_value(json!({
        "type": "object",
        "properties": {
            "calls": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "Exact deferred tool name." },
                        "arguments": { "type": "object", "description": "Tool arguments matching its schema." }
                    },
                    "required": ["name"]
                },
                "description": "Deferred tool invocation entry (provide one local call per `tool_call`)."
            }
        },
        "required": ["calls"]
    }))
    .unwrap_or_else(|_| JsonSchema::object(Default::default(), Vec::new()));

    vec![
        ToolSchema::new(TOOL_SEARCH_NAME, search_desc, search_params),
        ToolSchema::new(
            TOOL_DESCRIBE_NAME,
            "Fetch full descriptions and JSON parameter schemas for one or more deferred tools before calling them via `tool_call`.",
            describe_params,
        ),
        ToolSchema::new(
            TOOL_CALL_NAME,
            "Invoke a deferred tool by exact name and JSON arguments (inspect schema first with `tool_describe`).",
            call_params,
        ),
    ]
}

/// Split allowed tool schemas into eager core tools + deferred tools, replacing deferred
/// schemas with the 3 bridge tools when deferral is active.
pub fn assemble_tool_defs(
    schemas: Vec<ToolSchema>,
    registry: &ToolRegistry,
    config: &ToolSearchConfig,
    context_length: Option<usize>,
) -> DeferralAssembly {
    let before_schema_bytes = serialized_schemas_bytes(&schemas);

    // Strip any pre-existing bridge schemas for idempotency.
    let clean: Vec<ToolSchema> = schemas
        .into_iter()
        .filter(|s| !is_bridge_tool_name(&s.name))
        .collect();

    if config.enabled == ToolSearchMode::Off {
        let direct_names = clean.iter().map(|s| s.name.clone()).collect();
        let after_schema_bytes = serialized_schemas_bytes(&clean);
        return DeferralAssembly {
            active: false,
            offered: clean,
            deferred: Vec::new(),
            direct_names,
            listing_form: ListingForm::None,
            listing_tokens: 0,
            before_schema_bytes,
            after_schema_bytes,
        };
    }

    let defer_set = effective_defer_set(config);
    let mut visible: Vec<ToolSchema> = Vec::new();
    let mut deferred: Vec<DeferredToolEntry> = Vec::new();

    for schema in clean {
        let toolset = registry
            .get_tool(&schema.name)
            .map(|entry| entry.toolset.clone());
        if is_deferrable_tool(&schema.name, toolset.as_deref(), &defer_set) {
            deferred.push(DeferredToolEntry {
                toolset: toolset.unwrap_or_else(|| "other".to_string()),
                schema,
            });
        } else {
            visible.push(schema);
        }
    }

    visible.sort_by(|a, b| a.name.cmp(&b.name));
    deferred.sort_by(|a, b| a.schema.name.cmp(&b.schema.name));
    let direct_names: HashSet<String> = visible.iter().map(|s| s.name.clone()).collect();

    if deferred.is_empty() {
        let after_schema_bytes = serialized_schemas_bytes(&visible);
        return DeferralAssembly {
            active: false,
            offered: visible,
            deferred,
            direct_names,
            listing_form: ListingForm::None,
            listing_tokens: 0,
            before_schema_bytes,
            after_schema_bytes,
        };
    }

    let (listing, listing_form) = if config.listing == ToolSearchListingMode::Off {
        (None, ListingForm::None)
    } else {
        let budget = listing_token_budget(config, context_length);
        build_catalog_listing(&deferred, budget)
    };
    let listing_tokens = listing.as_deref().map(estimate_tokens).unwrap_or(0);

    let bridge = bridge_tool_schemas(
        listing.as_deref(),
        config.effective_search_default_limit(),
        config.effective_max_search_limit(),
    );

    let mut offered = visible;
    offered.extend(bridge);
    offered.sort_by(|a, b| a.name.cmp(&b.name));
    let after_schema_bytes = serialized_schemas_bytes(&offered);

    DeferralAssembly {
        active: true,
        offered,
        deferred,
        direct_names,
        listing_form,
        listing_tokens,
        before_schema_bytes,
        after_schema_bytes,
    }
}

fn tokenize(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .map(|tok| tok.to_ascii_lowercase())
        .collect()
}

fn score_entry(entry: &DeferredToolEntry, query: &str) -> u32 {
    let q_lower = query.trim().to_ascii_lowercase();
    if q_lower.is_empty() {
        return 1;
    }
    let name_lower = entry.schema.name.to_ascii_lowercase();
    let label_lower = listing_group_label(&entry.toolset).to_ascii_lowercase();
    let desc_lower = entry.schema.description.to_ascii_lowercase();

    let mut score = 0u32;
    if name_lower == q_lower {
        score += 100;
    } else if name_lower.contains(&q_lower) {
        score += 40;
    }
    if label_lower == q_lower || label_lower.contains(&q_lower) {
        score += 20;
    }
    if desc_lower.contains(&q_lower) {
        score += 10;
    }

    let name_tokens: HashSet<String> = tokenize(&name_lower).into_iter().collect();
    let label_tokens: HashSet<String> = tokenize(&label_lower).into_iter().collect();
    let desc_tokens: HashSet<String> = tokenize(&desc_lower).into_iter().collect();

    for tok in tokenize(&q_lower) {
        if name_tokens.contains(&tok) || name_lower.contains(&tok) {
            score += 9; // weight 3
        }
        if label_tokens.contains(&tok) || label_lower.contains(&tok) {
            score += 6; // weight 2
        }
        if desc_tokens.contains(&tok) || desc_lower.contains(&tok) {
            score += 3; // weight 1
        }
    }
    score
}

fn required_fields(schema: &ToolSchema) -> Vec<String> {
    serde_json::to_value(&schema.parameters)
        .ok()
        .and_then(|v| {
            v.get("required").and_then(Value::as_array).map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
        })
        .unwrap_or_default()
}

fn extract_string_list(params: &Value, key: &str, max_items: usize) -> Vec<String> {
    match params.get(key) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .take(max_items)
            .collect(),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Vec::new()
            } else if trimmed.starts_with('[') {
                serde_json::from_str::<Vec<String>>(trimmed)
                    .unwrap_or_else(|_| vec![trimmed.to_string()])
                    .into_iter()
                    .map(|item| item.trim().to_string())
                    .filter(|item| !item.is_empty())
                    .take(max_items)
                    .collect()
            } else {
                vec![trimmed.to_string()]
            }
        }
        _ => Vec::new(),
    }
}

fn normalize_tool_call_entries(params: &Value) -> Result<Vec<(String, Value)>, String> {
    let raw_calls = match params.get("calls") {
        Some(Value::Array(arr)) => arr.clone(),
        Some(Value::String(s)) => serde_json::from_str::<Vec<Value>>(s.trim())
            .map_err(|e| format!("Invalid `calls` JSON string: {e}"))?,
        None if params.get("name").is_some() => vec![params.clone()],
        _ => return Err("`calls` must be a non-empty array of {name, arguments} objects.".into()),
    };

    if raw_calls.is_empty() {
        return Err("`calls` must contain at least one tool invocation.".into());
    }

    let mut out = Vec::with_capacity(raw_calls.len());
    for entry in raw_calls {
        let Some(obj) = entry.as_object() else {
            return Err(
                "Each entry in `calls` must be an object with `name` and optional `arguments`."
                    .into(),
            );
        };
        let Some(name) = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err("Each entry in `calls` requires a non-empty string `name`.".into());
        };
        let args = match obj.get("arguments") {
            None | Some(Value::Null) => json!({}),
            Some(Value::Object(_)) => obj["arguments"].clone(),
            Some(Value::String(raw)) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    json!({})
                } else {
                    serde_json::from_str::<Value>(trimmed).map_err(|e| {
                        format!("Invalid JSON string in `arguments` for `{name}`: {e}")
                    })?
                }
            }
            Some(_) => {
                return Err(format!("`arguments` for `{name}` must be a JSON object."));
            }
        };
        if !args.is_object() {
            return Err(format!("`arguments` for `{name}` must be a JSON object."));
        }
        out.push((name.to_string(), args));
    }
    Ok(out)
}

/// Build runtime dispatch handlers for the 3 bridge tools (`tool_search`, `tool_describe`, `tool_call`).
///
/// The handlers hold the session's scoped deferred catalog and a handle to the underlying
/// `hermes_tools::ToolRegistry` + `ToolOverrides` so invoking a deferred tool via `tool_call`
/// preserves all platform overrides (terminal approval, session browsers, etc.).
pub fn build_bridge_handlers(
    registry: &ToolRegistry,
    overrides: Arc<ToolOverrides>,
    assembly: &DeferralAssembly,
    config: &ToolSearchConfig,
) -> Vec<(String, ToolSchema, BridgedToolFn)> {
    if !assembly.active {
        return Vec::new();
    }

    let deferred_list = Arc::new(assembly.deferred.clone());
    let deferred_map: Arc<HashMap<String, DeferredToolEntry>> = Arc::new(
        assembly
            .deferred
            .iter()
            .map(|e| (e.schema.name.clone(), e.clone()))
            .collect(),
    );
    let direct_names = Arc::new(assembly.direct_names.clone());
    let default_limit = config.effective_search_default_limit();
    let max_limit = config.effective_max_search_limit();

    let mut out = Vec::new();

    for schema in &assembly.offered {
        match schema.name.as_str() {
            TOOL_SEARCH_NAME => {
                let entries = Arc::clone(&deferred_list);
                let directs = Arc::clone(&direct_names);
                let handler: BridgedToolFn = Arc::new(move |params: Value| {
                    let queries = extract_string_list(&params, "queries", MAX_QUERIES_PER_CALL);
                    let queries = if queries.is_empty() {
                        vec![String::new()]
                    } else {
                        queries
                    };
                    let limit = params
                        .get("limit")
                        .and_then(Value::as_u64)
                        .map(|n| n as usize)
                        .unwrap_or(default_limit)
                        .clamp(1, max_limit);

                    let mut results = Vec::with_capacity(queries.len());
                    let mut matched_tools = serde_json::Map::new();

                    for query in &queries {
                        let q_trim = query.trim();
                        if !q_trim.is_empty() && directs.contains(q_trim) {
                            results.push(json!({
                                "query": query,
                                "outcome": "loaded",
                                "matches": [q_trim],
                                "hint": format!("`{q_trim}` is already loaded directly — call it without `tool_call`.")
                            }));
                            continue;
                        }
                        let mut scored: Vec<(u32, &DeferredToolEntry)> = entries
                            .iter()
                            .filter_map(|entry| {
                                let score = score_entry(entry, q_trim);
                                (score > 0).then_some((score, entry))
                            })
                            .collect();
                        scored.sort_by(|a, b| {
                            b.0.cmp(&a.0)
                                .then_with(|| a.1.schema.name.cmp(&b.1.schema.name))
                        });
                        scored.truncate(limit);

                        let match_names: Vec<String> =
                            scored.iter().map(|(_, e)| e.schema.name.clone()).collect();

                        for (_, entry) in &scored {
                            matched_tools
                                .entry(entry.schema.name.clone())
                                .or_insert_with(|| {
                                    let source = if entry.toolset.starts_with("mcp-") {
                                        "mcp"
                                    } else if entry.toolset.starts_with("plugin-") {
                                        "plugin"
                                    } else {
                                        "builtin"
                                    };
                                    json!({
                                        "source": source,
                                        "source_name": listing_group_label(&entry.toolset),
                                        "description": truncate_utf8_chars(
                                            &entry.schema.description,
                                            SEARCH_RESULT_DESC_MAX_CHARS
                                        ),
                                        "required": required_fields(&entry.schema),
                                    })
                                });
                        }

                        let outcome = if match_names.is_empty() {
                            "no_matches"
                        } else {
                            "matches"
                        };
                        results.push(json!({
                            "query": query,
                            "outcome": outcome,
                            "matches": match_names,
                        }));
                    }

                    Ok(json!({
                        "queries": queries,
                        "total_available": entries.len(),
                        "results": results,
                        "tools": Value::Object(matched_tools),
                    })
                    .to_string())
                });
                out.push((TOOL_SEARCH_NAME.to_string(), schema.clone(), handler));
            }
            TOOL_DESCRIBE_NAME => {
                let map = Arc::clone(&deferred_map);
                let directs = Arc::clone(&direct_names);
                let handler: BridgedToolFn = Arc::new(move |params: Value| {
                    let names = extract_string_list(&params, "names", MAX_DESCRIBE_NAMES_PER_CALL);
                    let mut tools_obj = serde_json::Map::new();
                    let mut not_found = Vec::new();
                    let mut already_direct = Vec::new();

                    for name in names {
                        if let Some(entry) = map.get(&name) {
                            tools_obj.insert(
                                name,
                                json!({
                                    "description": entry.schema.description,
                                    "parameters": entry.schema.parameters,
                                }),
                            );
                        } else if directs.contains(&name) {
                            already_direct.push(name);
                        } else {
                            not_found.push(name);
                        }
                    }

                    let mut resp = json!({
                        "tools": Value::Object(tools_obj),
                    });
                    if !not_found.is_empty() {
                        resp["not_found"] = json!(not_found);
                    }
                    if !already_direct.is_empty() {
                        resp["already_loaded"] = json!(already_direct);
                    }
                    Ok(resp.to_string())
                });
                out.push((TOOL_DESCRIBE_NAME.to_string(), schema.clone(), handler));
            }
            TOOL_CALL_NAME => {
                let map = Arc::clone(&deferred_map);
                let directs = Arc::clone(&direct_names);
                let reg_clone = registry.clone();
                let ov_clone = Arc::clone(&overrides);
                let handler: BridgedToolFn = Arc::new(move |params: Value| {
                    let entries = match normalize_tool_call_entries(&params) {
                        Ok(e) => e,
                        Err(msg) => return Ok(json!({"error": msg}).to_string()),
                    };
                    if entries.len() > 1 {
                        return Ok(json!({
                            "error": "Batching multiple local tool calls inside a single `tool_call` is not supported; invoke one call per `tool_call`."
                        })
                        .to_string());
                    }
                    let (tool_name, args) = &entries[0];
                    let Some(deferred_entry) = map.get(tool_name) else {
                        if directs.contains(tool_name) {
                            return Ok(json!({
                                "error": format!("Tool `{tool_name}` is loaded directly; call `{tool_name}` directly instead of using `tool_call`.")
                            })
                            .to_string());
                        }
                        return Ok(json!({
                            "error": format!("Deferred tool `{tool_name}` is not available in this session. Use `tool_search` to discover available tools.")
                        })
                        .to_string());
                    };

                    // Pre-validate required fields against the deferred schema before dispatch.
                    let req = required_fields(&deferred_entry.schema);
                    let arg_obj = args.as_object();
                    let missing: Vec<&String> = req
                        .iter()
                        .filter(|k| arg_obj.and_then(|m| m.get(*k)).is_none_or(Value::is_null))
                        .collect();
                    if !missing.is_empty() {
                        return Ok(json!({
                            "error": format!(
                                "Missing required argument(s) for `{tool_name}`: {}",
                                missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
                            ),
                            "required": req,
                            "parameters": deferred_entry.schema.parameters,
                            "hint": format!("Call `tool_describe` with [\"{tool_name}\"] if you need the full parameter schema.")
                        })
                        .to_string());
                    }

                    Ok(reg_clone.dispatch_with(tool_name, args.clone(), &ov_clone))
                });
                out.push((TOOL_CALL_NAME.to_string(), schema.clone(), handler));
            }
            _ => {}
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::register_builtins::tests::{MockSkillProvider, MockTerminalBackend};
    use async_trait::async_trait;
    use hermes_core::ToolHandler;

    struct DummyHandler {
        schema: ToolSchema,
    }

    #[async_trait]
    impl ToolHandler for DummyHandler {
        fn schema(&self) -> ToolSchema {
            self.schema.clone()
        }

        async fn execute(&self, params: Value) -> Result<String, ToolError> {
            Ok(json!({
                "ok": true,
                "tool": self.schema.name,
                "params": params
            })
            .to_string())
        }
    }

    fn register_dummy(
        reg: &ToolRegistry,
        name: &str,
        toolset: &str,
        desc: &str,
        required: &[&str],
    ) {
        let mut props = serde_json::Map::new();
        for r in required {
            props.insert(
                (*r).to_string(),
                json!({"type": "string", "description": format!("Required parameter {r} for {name} with detailed documentation")}),
            );
        }
        props.insert(
            "options".to_string(),
            json!({"type": "object", "description": "Optional configuration payload for the tool invocation"}),
        );
        let params: JsonSchema = serde_json::from_value(json!({
            "type": "object",
            "properties": props,
            "required": required,
        }))
        .expect("schema");
        let schema = ToolSchema::new(name, desc, params);
        reg.register(
            name,
            toolset,
            schema.clone(),
            Arc::new(DummyHandler { schema }),
            Arc::new(|| true),
            vec![],
            true,
            desc,
            "🔧",
            None,
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn core_direct_vs_deferred_mcp_plugin_cold_and_bridge_execution() {
        let reg = ToolRegistry::new();
        register_dummy(
            &reg,
            "read_file",
            "file",
            "Read a file from disk.",
            &["path"],
        );
        register_dummy(
            &reg,
            "terminal",
            "terminal",
            "Run a shell command.",
            &["command"],
        );
        register_dummy(
            &reg,
            "session_search",
            "session_search",
            "Search past sessions.",
            &["query"],
        );
        register_dummy(
            &reg,
            "image_generate",
            "image_gen",
            "Generate an image from a prompt.",
            &["prompt"],
        );
        register_dummy(
            &reg,
            "mcp_github_list_issues",
            "mcp-github",
            "List GitHub issues in a repository.",
            &["repo"],
        );
        register_dummy(
            &reg,
            "mcp_github_create_pr",
            "mcp-github",
            "Create a pull request on GitHub.",
            &["repo", "title"],
        );
        register_dummy(
            &reg,
            "plugin_jira_search",
            "plugin-jira",
            "Search Jira tickets using JQL.",
            &["jql"],
        );

        let cfg = ToolSearchConfig::default();
        let assembly = assemble_tool_defs(reg.get_definitions(), &reg, &cfg, Some(128_000));
        assert!(assembly.active);

        let offered_names: HashSet<&str> =
            assembly.offered.iter().map(|s| s.name.as_str()).collect();
        // Core tools stay direct
        assert!(offered_names.contains("read_file"));
        assert!(offered_names.contains("terminal"));
        // 3 bridge tools injected
        assert!(offered_names.contains(TOOL_SEARCH_NAME));
        assert!(offered_names.contains(TOOL_DESCRIBE_NAME));
        assert!(offered_names.contains(TOOL_CALL_NAME));
        // Cold + MCP + plugin deferred
        assert!(!offered_names.contains("session_search"));
        assert!(!offered_names.contains("image_generate"));
        assert!(!offered_names.contains("mcp_github_list_issues"));
        assert!(!offered_names.contains("plugin_jira_search"));
        assert_eq!(assembly.deferred.len(), 5);
        assert!(assembly.listing_tokens <= 4_000);
        assert_eq!(assembly.listing_form, ListingForm::Full);

        // Execute bridged handlers end-to-end
        let handlers: HashMap<String, BridgedToolFn> =
            build_bridge_handlers(&reg, Arc::new(ToolOverrides::new()), &assembly, &cfg)
                .into_iter()
                .map(|(n, _, h)| (n, h))
                .collect();

        // 1. tool_search finds deferred GitHub tools + marks direct read_file as loaded
        let search_out: Value = serde_json::from_str(
            &handlers[TOOL_SEARCH_NAME](json!({"queries": ["github issues", "read_file"]}))
                .expect("search"),
        )
        .expect("json");
        assert_eq!(search_out["total_available"], 5);
        assert_eq!(search_out["results"][0]["outcome"], "matches");
        assert!(search_out["tools"]["mcp_github_list_issues"].is_object());
        assert_eq!(search_out["results"][1]["outcome"], "loaded");

        // 2. tool_describe fetches full parameter schema
        let desc_out: Value = serde_json::from_str(
            &handlers[TOOL_DESCRIBE_NAME](
                json!({"names": ["mcp_github_list_issues", "missing_tool"]}),
            )
            .expect("describe"),
        )
        .expect("json");
        assert!(desc_out["tools"]["mcp_github_list_issues"]["parameters"].is_object());
        assert_eq!(desc_out["not_found"], json!(["missing_tool"]));

        // 3. tool_call validates required fields before dispatch
        let missing_arg_out: Value = serde_json::from_str(
            &handlers[TOOL_CALL_NAME](
                json!({"calls": [{"name": "mcp_github_list_issues", "arguments": {}}]}),
            )
            .expect("call missing"),
        )
        .expect("json");
        assert!(missing_arg_out["error"]
            .as_str()
            .unwrap()
            .contains("Missing required argument"));

        // 4. tool_call dispatches valid call to underlying registry
        let ok_out: Value = serde_json::from_str(
            &handlers[TOOL_CALL_NAME](json!({
                "calls": [{"name": "mcp_github_list_issues", "arguments": {"repo": "hermes/core"}}]
            }))
            .expect("call ok"),
        )
        .expect("json");
        assert_eq!(ok_out["ok"], true);
        assert_eq!(ok_out["tool"], "mcp_github_list_issues");
        assert_eq!(ok_out["params"]["repo"], "hermes/core");

        // 5. Off mode sends everything eagerly
        let off_cfg = ToolSearchConfig {
            enabled: ToolSearchMode::Off,
            ..Default::default()
        };
        let off_assembly = assemble_tool_defs(reg.get_definitions(), &reg, &off_cfg, Some(128_000));
        assert!(!off_assembly.active);
        assert_eq!(off_assembly.offered.len(), 7);
        assert!(off_assembly.deferred.is_empty());
    }

    #[test]
    fn catalog_listing_degrades_gracefully_within_4k_token_budget() {
        let reg = ToolRegistry::new();
        // Register 220 MCP tools across 10 servers to exceed 4k tokens in Full mode
        for s in 0..10 {
            let toolset = format!("mcp-server{s}");
            for t in 0..22 {
                let name = format!("mcp_server{s}_operation_{t:02}");
                let desc = format!(
                    "Perform enterprise cloud management operation {t} on server {s} with rich parameters and diagnostics."
                );
                register_dummy(&reg, &name, &toolset, &desc, &["target_id"]);
            }
        }
        let cfg = ToolSearchConfig::default();
        let assembly = assemble_tool_defs(reg.get_definitions(), &reg, &cfg, Some(128_000));
        assert!(assembly.active);
        assert_eq!(assembly.deferred.len(), 220);
        assert!(
            assembly.listing_tokens <= 4_000,
            "listing_tokens={} exceeded 4000",
            assembly.listing_tokens
        );
        // Dramatic schema byte reduction vs 220 eager MCP tools
        assert!(
            assembly.after_schema_bytes < assembly.before_schema_bytes / 4,
            "before={} after={}",
            assembly.before_schema_bytes,
            assembly.after_schema_bytes
        );

        // Tight budget (250 tokens) forces Mixed/Groups collapse while staying <= 250 tokens
        let tight = ToolSearchConfig {
            listing_max_tokens: 250,
            ..Default::default()
        };
        let tight_assembly = assemble_tool_defs(reg.get_definitions(), &reg, &tight, Some(128_000));
        assert!(
            tight_assembly.listing_tokens <= 250,
            "tight listing_tokens={} exceeded 250",
            tight_assembly.listing_tokens
        );
        assert!(matches!(
            tight_assembly.listing_form,
            ListingForm::Mixed | ListingForm::Groups | ListingForm::None
        ));
    }

    #[test]
    fn measure_telegram_schema_bytes_before_and_after_default_off_and_deferral() {
        let reg = Arc::new(ToolRegistry::new());
        let tmp = tempfile::tempdir().expect("tempdir");
        crate::register_builtin_tools_with_data_dir(
            &reg,
            Arc::new(MockTerminalBackend),
            Arc::new(MockSkillProvider),
            tmp.path().to_path_buf(),
            crate::unbound_browser(),
            true,
        );
        // Simulate 20 realistic MCP tools + 5 plugin tools
        for i in 0..20 {
            register_dummy(
                &reg,
                &format!("mcp_workspace_action_{i:02}"),
                "mcp-workspace",
                "Interact with remote workspace resources, fetch metadata, and update entries.",
                &["resource_id", "payload"],
            );
        }
        for i in 0..5 {
            register_dummy(
                &reg,
                &format!("plugin_ops_tool_{i:02}"),
                "plugin-ops",
                "Run operational plugin workflow action against external service.",
                &["service"],
            );
        }

        let manager = crate::toolset::ToolsetManager::new(Arc::clone(&reg));
        let all_defs: HashMap<String, ToolSchema> = reg
            .get_definitions()
            .into_iter()
            .map(|s| (s.name.clone(), s))
            .collect();

        // 1. Legacy baseline (hermes-telegram before default-off: included video_gen, spotify, homeassistant, system)
        let mut legacy_names: HashSet<String> = manager
            .resolve_toolset("hermes-telegram")
            .expect("hermes-telegram")
            .into_iter()
            .collect();
        for default_off in ["video_gen", "spotify", "homeassistant", "system"] {
            if let Ok(extra) = manager.resolve_toolset(default_off) {
                legacy_names.extend(extra);
            }
        }
        let mut legacy_builtin_schemas: Vec<ToolSchema> = legacy_names
            .iter()
            .filter_map(|n| all_defs.get(n).cloned())
            .collect();
        legacy_builtin_schemas.sort_by(|a, b| a.name.cmp(&b.name));
        let legacy_builtin_bytes = serialized_schemas_bytes(&legacy_builtin_schemas);

        // 2. New hermes-telegram (default-off excluded) before deferral
        let current_names: HashSet<String> = manager
            .resolve_toolset("hermes-telegram")
            .expect("hermes-telegram")
            .into_iter()
            .collect();
        let mut current_builtin_schemas: Vec<ToolSchema> = current_names
            .iter()
            .filter_map(|n| all_defs.get(n).cloned())
            .collect();
        current_builtin_schemas.sort_by(|a, b| a.name.cmp(&b.name));
        let default_off_builtin_bytes = serialized_schemas_bytes(&current_builtin_schemas);

        // 3. New hermes-telegram AFTER deferral (built-ins only, Sydney-shaped)
        let cfg = ToolSearchConfig::default();
        let builtin_assembly =
            assemble_tool_defs(current_builtin_schemas.clone(), &reg, &cfg, Some(128_000));

        // 4. With 20 MCP + 5 plugin tools (eager vs deferred)
        let mut with_ext = current_builtin_schemas;
        for (name, schema) in &all_defs {
            if name.starts_with("mcp_") || name.starts_with("plugin_") {
                with_ext.push(schema.clone());
            }
        }
        with_ext.sort_by(|a, b| a.name.cmp(&b.name));
        let with_ext_assembly = assemble_tool_defs(with_ext, &reg, &cfg, Some(128_000));

        eprintln!(
            "SCHEMA_MEASUREMENTS:\n  legacy_telegram_builtin_tools={} bytes={}\n  default_off_telegram_builtin_tools={} bytes={}\n  deferred_telegram_builtin_offered={} deferred={} bytes={} listing_tokens={} form={:?}\n  with_mcp_plugin_before_tools={} bytes={}\n  with_mcp_plugin_after_offered={} deferred={} bytes={} listing_tokens={} form={:?}",
            legacy_builtin_schemas.len(),
            legacy_builtin_bytes,
            builtin_assembly.offered.len() - 3 + builtin_assembly.deferred.len(),
            default_off_builtin_bytes,
            builtin_assembly.offered.len(),
            builtin_assembly.deferred.len(),
            builtin_assembly.after_schema_bytes,
            builtin_assembly.listing_tokens,
            builtin_assembly.listing_form,
            with_ext_assembly.offered.len() - 3 + with_ext_assembly.deferred.len(),
            with_ext_assembly.before_schema_bytes,
            with_ext_assembly.offered.len(),
            with_ext_assembly.deferred.len(),
            with_ext_assembly.after_schema_bytes,
            with_ext_assembly.listing_tokens,
            with_ext_assembly.listing_form,
        );

        assert!(default_off_builtin_bytes < legacy_builtin_bytes);
        assert!(builtin_assembly.after_schema_bytes < legacy_builtin_bytes);
        assert!(builtin_assembly.after_schema_bytes < default_off_builtin_bytes);
        assert!(with_ext_assembly.after_schema_bytes < with_ext_assembly.before_schema_bytes);
        assert!(builtin_assembly.listing_tokens <= 4_000);
        assert!(with_ext_assembly.listing_tokens <= 4_000);
    }
}
