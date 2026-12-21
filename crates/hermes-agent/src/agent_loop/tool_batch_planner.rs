// Official-parity parallel tool batch segment planner
// (mirrors `official/agent/tool_dispatch_helpers.py::_plan_tool_batch_segments`).
//
// Splits a model's tool-call batch into ordered `Parallel` / `Sequential` segments:
// - Call order is preserved strictly (a later call never crosses an earlier barrier).
// - Read-only allowlist tools and opted-in parallel-safe tools run concurrently.
// - Path-scoped file tools (`read_file`, `search_files`, `write_file`, `patch`) reserve
//   canonical target paths: reader↔reader overlap stays parallel; any overlap involving
//   a writer closes the current parallel run so the conflicting call runs in a subsequent
//   segment after the prior run completes.
// - Interactive tools (`clarify`, `manage_connections`, `manage_catalog`, `setup_beat`,
//   `set_theme`), unparseable/non-object arguments, `terminal`, `delegate_task`, and
//   unopted MCP/mutating tools act as sequential barriers.
// - Parallel runs of length 1 demote to `Sequential` and adjacent `Sequential` segments merge.

const MAX_CONCURRENT_TOOL_WORKERS: usize = 8;
const MAX_IMAGE_GENERATE_PARALLEL_WORKERS: usize = 4;
const DEFAULT_CONCURRENT_TOOL_TIMEOUT_SECS: f64 = 420.0;

const NEVER_PARALLEL_TOOLS: &[&str] = &[
    "clarify",
    "manage_connections",
    "manage_catalog",
    "setup_beat",
    "set_theme",
];

const PARALLEL_SAFE_TOOLS: &[&str] = &[
    "connectors__execute",
    "image_generate",
    "read_file",
    "search_files",
    "session_search",
    "skill_view",
    "skills_list",
    "vision_analyze",
    "web_extract",
    "web_search",
    // Stateless catalog lookups when deferred tool bridge is active
    "tool_search",
    "tool_describe",
];

const PATH_SCOPED_READERS: &[&str] = &["read_file", "search_files"];
const PATH_SCOPED_WRITERS: &[&str] = &["write_file", "patch"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToolBatchSegment {
    Parallel(Vec<usize>),
    Sequential(Vec<usize>),
}

#[derive(Debug, Clone)]
struct BatchCallAdmission {
    scoped_paths: Vec<PathBuf>,
    is_writer: bool,
}

fn is_never_parallel_tool(name: &str) -> bool {
    NEVER_PARALLEL_TOOLS.contains(&name)
}

fn is_parallel_safe_builtin(name: &str) -> bool {
    PARALLEL_SAFE_TOOLS.contains(&name)
}

fn is_path_scoped_reader(name: &str) -> bool {
    PATH_SCOPED_READERS.contains(&name)
}

fn is_path_scoped_writer(name: &str) -> bool {
    PATH_SCOPED_WRITERS.contains(&name)
}

fn is_path_scoped_tool(name: &str) -> bool {
    is_path_scoped_reader(name) || is_path_scoped_writer(name)
}

fn expand_tilde_path(raw: &str) -> PathBuf {
    if raw == "~" {
        if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
            return PathBuf::from(home);
        }
    } else if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(raw)
}

fn lexical_normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut normalized = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(comp.as_os_str());
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

fn canonical_scope_path(raw_path: &str, execution_cwd: Option<&Path>) -> PathBuf {
    let expanded = expand_tilde_path(raw_path.trim());
    let abs = if expanded.is_absolute() {
        expanded
    } else {
        let base = execution_cwd
            .map(Path::to_path_buf)
            .or_else(|| {
                std::env::var_os("TERMINAL_CWD")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            })
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        base.join(expanded)
    };
    let lexical = lexical_normalize_path(&abs);

    // Resolve symlinks via the longest existing ancestor so newly created files
    // under symlinked directories canonicalize identically to reads of the directory.
    if let Ok(real) = std::fs::canonicalize(&lexical) {
        return real;
    }
    let mut tail_parts = Vec::new();
    let mut cursor = lexical.as_path();
    while let Some(parent) = cursor.parent() {
        if let Some(name) = cursor.file_name() {
            tail_parts.push(name.to_os_string());
        }
        if let Ok(mut real_parent) = std::fs::canonicalize(parent) {
            for part in tail_parts.into_iter().rev() {
                real_parent.push(part);
            }
            return real_parent;
        }
        cursor = parent;
    }
    lexical
}

fn extract_v4a_patch_targets(patch_text: &str) -> Vec<String> {
    let mut targets = Vec::new();
    for line in patch_text.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("***") else {
            continue;
        };
        let rest = rest.trim_start();
        if let Some(after) = rest
            .strip_prefix("Update File:")
            .or_else(|| rest.strip_prefix("Add File:"))
            .or_else(|| rest.strip_prefix("Delete File:"))
        {
            let target = after.trim();
            if !target.is_empty() {
                targets.push(target.to_string());
            }
        } else if let Some(after) = rest.strip_prefix("Move File:") {
            if let Some((src, dst)) = after.split_once("->") {
                let src = src.trim();
                let dst = dst.trim();
                if !src.is_empty() {
                    targets.push(src.to_string());
                }
                if !dst.is_empty() {
                    targets.push(dst.to_string());
                }
            }
        } else if let Some(after) = rest.strip_prefix("Move to:") {
            let dst = after.trim();
            if !dst.is_empty() {
                targets.push(dst.to_string());
            }
        }
    }
    targets
}

fn extract_parallel_scope_paths(
    tool_name: &str,
    args: &serde_json::Map<String, Value>,
    execution_cwd: Option<&Path>,
) -> Vec<PathBuf> {
    if !is_path_scoped_tool(tool_name) {
        return Vec::new();
    }
    let raw_paths: Vec<String> = if tool_name == "patch" {
        let is_v4a = args
            .get("mode")
            .and_then(Value::as_str)
            .is_some_and(|m| m.eq_ignore_ascii_case("patch"))
            || args
                .get("patch")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
        if is_v4a {
            args.get("patch")
                .and_then(Value::as_str)
                .map(extract_v4a_patch_targets)
                .unwrap_or_default()
        } else {
            args.get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| vec![s.to_string()])
                .unwrap_or_default()
        }
    } else {
        let from_path = args
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| vec![s.to_string()]);
        match from_path {
            Some(paths) => paths,
            None if tool_name == "search_files" => vec![".".to_string()],
            None => Vec::new(),
        }
    };

    let mut deduped = Vec::new();
    let mut seen = HashSet::new();
    for raw in raw_paths {
        let canonical = canonical_scope_path(&raw, execution_cwd);
        if seen.insert(canonical.clone()) {
            deduped.push(canonical);
        }
    }
    deduped
}

fn paths_overlap(left: &Path, right: &Path) -> bool {
    let left_parts: Vec<_> = left.components().collect();
    let right_parts: Vec<_> = right.components().collect();
    if left_parts.is_empty() || right_parts.is_empty() {
        return false;
    }
    let common_len = left_parts.len().min(right_parts.len());
    left_parts[..common_len] == right_parts[..common_len]
}

fn batch_call_admission(
    tool_call: &ToolCall,
    registry: &ToolRegistry,
    execution_cwd: Option<&Path>,
) -> Option<BatchCallAdmission> {
    let tool_name = tool_call.function.name.as_str();
    if is_never_parallel_tool(tool_name) {
        return None;
    }
    let parsed: Value = serde_json::from_str(&tool_call.function.arguments).ok()?;
    let obj = parsed.as_object()?;

    if is_path_scoped_tool(tool_name) {
        let scoped_paths = extract_parallel_scope_paths(tool_name, obj, execution_cwd);
        if scoped_paths.is_empty() {
            return None;
        }
        return Some(BatchCallAdmission {
            scoped_paths,
            is_writer: is_path_scoped_writer(tool_name),
        });
    }

    if is_parallel_safe_builtin(tool_name) || registry.is_parallel_safe(tool_name) {
        return Some(BatchCallAdmission {
            scoped_paths: Vec::new(),
            is_writer: false,
        });
    }

    None
}

pub(crate) fn plan_tool_batch_segments(
    tool_calls: &[ToolCall],
    registry: &ToolRegistry,
    execution_cwd: Option<&Path>,
) -> Vec<ToolBatchSegment> {
    let mut segments: Vec<ToolBatchSegment> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut reserved_paths: Vec<(PathBuf, bool)> = Vec::new();

    let extend_sequential = |segments: &mut Vec<ToolBatchSegment>, calls: &[usize]| {
        if let Some(ToolBatchSegment::Sequential(existing)) = segments.last_mut() {
            existing.extend_from_slice(calls);
        } else {
            segments.push(ToolBatchSegment::Sequential(calls.to_vec()));
        }
    };

    let close_parallel =
        |segments: &mut Vec<ToolBatchSegment>,
         current: &mut Vec<usize>,
         reserved_paths: &mut Vec<(PathBuf, bool)>| {
            if current.len() >= 2 {
                segments.push(ToolBatchSegment::Parallel(std::mem::take(current)));
            } else if !current.is_empty() {
                extend_sequential(segments, current);
                current.clear();
            }
            reserved_paths.clear();
        };

    for (idx, tool_call) in tool_calls.iter().enumerate() {
        let Some(admission) = batch_call_admission(tool_call, registry, execution_cwd) else {
            close_parallel(&mut segments, &mut current, &mut reserved_paths);
            extend_sequential(&mut segments, &[idx]);
            continue;
        };

        let conflicts = admission.scoped_paths.iter().any(|scoped_path| {
            reserved_paths.iter().any(|(existing, existing_is_writer)| {
                (admission.is_writer || *existing_is_writer)
                    && paths_overlap(scoped_path, existing)
            })
        });
        if conflicts {
            close_parallel(&mut segments, &mut current, &mut reserved_paths);
        }

        for p in admission.scoped_paths {
            reserved_paths.push((p, admission.is_writer));
        }
        current.push(idx);
    }

    close_parallel(&mut segments, &mut current, &mut reserved_paths);
    segments
}

fn resolve_concurrent_tool_timeout(config_override: Option<f64>) -> Option<Duration> {
    let secs = match config_override {
        Some(v) => v,
        None => std::env::var("HERMES_CONCURRENT_TOOL_TIMEOUT_S")
            .ok()
            .and_then(|raw| raw.trim().parse::<f64>().ok())
            .unwrap_or(DEFAULT_CONCURRENT_TOOL_TIMEOUT_SECS),
    };
    if secs.is_finite() && secs > 0.0 {
        Some(Duration::from_secs_f64(secs))
    } else {
        None
    }
}

fn max_workers_for_parallel_segment(
    tool_calls: &[ToolCall],
    indices: &[usize],
    tool_concurrency: usize,
) -> usize {
    let mut cap = tool_concurrency.clamp(1, MAX_CONCURRENT_TOOL_WORKERS);
    if indices
        .iter()
        .any(|&idx| tool_calls[idx].function.name == "image_generate")
    {
        cap = cap.min(MAX_IMAGE_GENERATE_PARALLEL_WORKERS);
    }
    cap.min(indices.len()).max(1)
}
