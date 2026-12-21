//! Skill slash-command support.
//!
//! Skills can declare `/command` handlers in their frontmatter. This module
//! provides a registry that maps slash commands to skills, enabling users to
//! invoke skill-provided functionality directly from the REPL.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use hermes_core::Skill;
use hermes_skills::SkillGuard;

use super::skill_utils::{discover_skills, SkillInfo};

// ---------------------------------------------------------------------------
// SkillCommand
// ---------------------------------------------------------------------------

/// A slash command defined by a skill.
#[derive(Debug, Clone)]
pub struct SkillCommand {
    /// The command name without the `/` prefix (e.g. "plan", "review").
    pub name: String,
    /// Description shown in help output.
    pub description: String,
    /// The skill that owns this command.
    pub skill_name: String,
    /// Template content to inject when the command is invoked.
    /// May contain `{args}` placeholder for user-provided arguments.
    pub template: String,
}

// ---------------------------------------------------------------------------
// SkillCommandRegistry
// ---------------------------------------------------------------------------

/// Registry of slash commands contributed by skills.
pub struct SkillCommandRegistry {
    commands: HashMap<String, SkillCommand>,
}

/// Runtime configuration for resolving installed skills as slash commands.
#[derive(Debug, Clone)]
pub struct SkillCommandResolverConfig {
    /// Skill roots to scan. Each root may contain nested `SKILL.md` files.
    pub roots: Vec<PathBuf>,
    /// Optional allow-list of skill names or command slugs.
    pub enabled: Vec<String>,
    /// Optional deny-list of skill names or command slugs.
    pub disabled: Vec<String>,
    /// Platform label used for skill frontmatter filtering.
    pub platform: Option<String>,
}

impl Default for SkillCommandResolverConfig {
    fn default() -> Self {
        Self {
            roots: default_skill_roots(),
            enabled: Vec::new(),
            disabled: Vec::new(),
            platform: Some(std::env::consts::OS.to_string()),
        }
    }
}

/// Resolved installed-skill slash invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillSlashInvocation {
    /// Canonical command key, including leading slash.
    pub command: String,
    /// Skill name from frontmatter or the skill directory.
    pub skill_name: String,
    /// Short description from frontmatter, if present.
    pub description: String,
    /// Path to the resolved `SKILL.md`.
    pub skill_md_path: PathBuf,
    /// User message content to send into the agent loop.
    pub message: String,
}

/// One installed skill command discovered during a refresh/snapshot pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillSlashCommandEntry {
    /// Canonical command key, including leading slash.
    pub command: String,
    /// Skill name from frontmatter or the skill directory.
    pub skill_name: String,
    /// Short description from frontmatter, if present.
    pub description: String,
    /// Path to the resolved `SKILL.md`.
    pub skill_md_path: PathBuf,
    /// Security rejection text when the skill was blocked.
    pub blocked_reason: Option<String>,
}

/// One installed YAML skill bundle discovered under `skill-bundles/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledSkillBundle {
    /// Canonical command key, including leading slash (e.g. `"/morning-pack"`).
    pub command: String,
    /// Normalized kebab-case bundle slug (e.g. `"morning-pack"`).
    pub slug: String,
    /// Display name from YAML `name:` or file stem fallback.
    pub name: String,
    /// Optional description from YAML `description:` / `desc:`.
    pub description: String,
    /// Optional extra bundle-level instruction appended before member skills.
    pub instruction: String,
    /// Member skill names/slugs listed under `skills:`.
    pub skills: Vec<String>,
    /// Filesystem path to the bundle YAML file.
    pub path: PathBuf,
}

/// Resolved installed skill-bundle slash invocation with loaded member skills.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillBundleSlashInvocation {
    /// Canonical command key, including leading slash.
    pub command: String,
    /// Display name of the bundle.
    pub bundle_name: String,
    /// Member skills successfully loaded into the invocation message.
    pub loaded_skills: Vec<String>,
    /// Member skills referenced by the bundle that were not found on disk.
    pub missing_skills: Vec<String>,
    /// Member skills skipped due to platform or enable/disable filters.
    pub disabled_skills: Vec<String>,
    /// User message content to forward into the agent loop.
    pub message: String,
}

/// Outcome of resolving a slash command against installed skill bundles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillBundleResolution {
    /// At least one member skill loaded; forward `message` to the agent loop.
    Invoked(SkillBundleSlashInvocation),
    /// The bundle exists, but none of its member skills are currently usable.
    NoUsableSkills {
        command: String,
        bundle_name: String,
        missing_skills: Vec<String>,
        disabled_skills: Vec<String>,
    },
}

/// Default directory for YAML skill bundles (`HERMES_BUNDLES_DIR` or `<hermes_home>/skill-bundles`).
pub fn default_skill_bundles_dir() -> PathBuf {
    std::env::var("HERMES_BUNDLES_DIR")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| hermes_config::hermes_home().join("skill-bundles"))
}

/// Snapshot of installed skill slash commands visible to the current runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillSlashCommandSnapshot {
    /// Skill roots scanned for nested `SKILL.md` files.
    pub roots: Vec<PathBuf>,
    /// Safe commands available for slash invocation.
    pub available: Vec<SkillSlashCommandEntry>,
    /// Matching skills blocked by the security gate.
    pub blocked: Vec<SkillSlashCommandEntry>,
    /// Skills skipped by platform, enable/disable filters, empty slugs, or duplicate commands.
    pub skipped: usize,
}

impl SkillCommandRegistry {
    pub fn new() -> Self {
        Self {
            commands: HashMap::new(),
        }
    }

    /// Register a single skill command.
    pub fn register(&mut self, cmd: SkillCommand) {
        self.commands.insert(cmd.name.clone(), cmd);
    }

    /// Look up a command by name.
    pub fn get(&self, name: &str) -> Option<&SkillCommand> {
        self.commands.get(name)
    }

    /// List all registered skill commands.
    pub fn list(&self) -> Vec<&SkillCommand> {
        self.commands.values().collect()
    }

    /// Return command names for auto-complete.
    pub fn command_names(&self) -> Vec<String> {
        self.commands.keys().map(|k| format!("/{}", k)).collect()
    }

    /// Number of registered commands.
    pub fn len(&self) -> usize {
        self.commands.len()
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }
}

impl Default for SkillCommandRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Default installed skill roots shared by CLI and gateway surfaces.
pub fn default_skill_roots() -> Vec<PathBuf> {
    let mut roots = vec![hermes_config::skills_dir()];
    if let Some(home) = std::env::var("HOME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
    {
        roots.push(home.join(".hermes").join("skills"));
    }
    roots.sort();
    roots.dedup();
    roots
}

fn normalize_selector(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('/')
        .replace(['_', ' '], "-")
        .to_ascii_lowercase()
}

fn slugify_skill_command_name(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in name.trim().chars() {
        let next = if ch.is_ascii_alphanumeric() {
            Some(ch.to_ascii_lowercase())
        } else if matches!(ch, '-' | '_' | ' ') {
            Some('-')
        } else {
            None
        };
        let Some(ch) = next else {
            continue;
        };
        if ch == '-' {
            if out.is_empty() || last_dash {
                continue;
            }
            last_dash = true;
        } else {
            last_dash = false;
        }
        out.push(ch);
    }
    out.trim_matches('-').to_string()
}

fn selector_set(values: &[String]) -> HashSet<String> {
    values
        .iter()
        .map(|value| normalize_selector(value))
        .filter(|value| !value.is_empty())
        .collect()
}

fn skill_allowed(
    skill_name: &str,
    command_slug: &str,
    enabled: &[String],
    disabled: &[String],
) -> bool {
    let name_key = normalize_selector(skill_name);
    let cmd_key = normalize_selector(command_slug);
    let disabled = selector_set(disabled);
    if disabled.contains(&name_key) || disabled.contains(&cmd_key) {
        return false;
    }
    let enabled = selector_set(enabled);
    enabled.is_empty() || enabled.contains(&name_key) || enabled.contains(&cmd_key)
}

fn is_os_platform_token(token: &str) -> bool {
    matches!(
        token,
        "linux" | "macos" | "darwin" | "windows" | "win32" | "freebsd" | "openbsd" | "netbsd"
    )
}

fn platform_aliases(platform: Option<&str>) -> Vec<String> {
    let raw = platform
        .unwrap_or(std::env::consts::OS)
        .trim()
        .to_ascii_lowercase();
    match raw.as_str() {
        "macos" | "darwin" => vec!["macos".to_string(), "darwin".to_string()],
        "windows" | "win32" => vec!["windows".to_string(), "win32".to_string()],
        "linux" => vec!["linux".to_string()],
        "" => vec![std::env::consts::OS.to_string()],
        other => vec![other.to_string()],
    }
}

fn host_os_aliases() -> Vec<String> {
    platform_aliases(Some(std::env::consts::OS))
}

fn collect_json_platform_values(value: Option<&serde_json::Value>) -> Vec<String> {
    match value {
        Some(serde_json::Value::String(s)) => {
            let norm = s.trim().to_ascii_lowercase();
            if norm.is_empty() {
                Vec::new()
            } else {
                vec![norm]
            }
        }
        Some(serde_json::Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn collect_yaml_platform_values(value: Option<&serde_yaml::Value>) -> Vec<String> {
    match value {
        Some(serde_yaml::Value::String(s)) => {
            let norm = s.trim().to_ascii_lowercase();
            if norm.is_empty() {
                Vec::new()
            } else {
                vec![norm]
            }
        }
        Some(serde_yaml::Value::Sequence(items)) => items
            .iter()
            .filter_map(serde_yaml::Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn platform_constraints_match(
    declared: &[String],
    session_platforms: &[String],
    requested_platform: Option<&str>,
) -> bool {
    let req = requested_platform
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let req_is_chat = req.as_deref().is_some_and(|p| !is_os_platform_token(p));

    if !declared.is_empty() && !declared.iter().any(|v| v == "all" || v == "*") {
        let mut os_vals = Vec::new();
        let mut chat_vals = Vec::new();
        for val in declared {
            if is_os_platform_token(val) {
                os_vals.push(val.as_str());
            } else {
                chat_vals.push(val.as_str());
            }
        }

        if req_is_chat {
            let chat = req.as_deref().unwrap_or_default();
            if !os_vals.is_empty() {
                let host_os = host_os_aliases();
                if !os_vals.iter().any(|v| host_os.iter().any(|h| h == v)) {
                    return false;
                }
            }
            if !chat_vals.is_empty() && !chat_vals.iter().any(|v| *v == chat) {
                return false;
            }
        } else {
            let target_os = platform_aliases(req.as_deref());
            if !os_vals.is_empty() {
                if !os_vals.iter().any(|v| target_os.iter().any(|t| t == v)) {
                    return false;
                }
            } else if !chat_vals.is_empty() {
                // Chat-platform-only skill (e.g. `platform: telegram`) does not match
                // an OS-only query (e.g. `platform: Some("linux")` or `None`).
                return false;
            }
        }
    }

    if !session_platforms.is_empty() && !session_platforms.iter().any(|v| v == "all" || v == "*") {
        if req_is_chat {
            let chat = req.as_deref().unwrap_or_default();
            if !session_platforms.iter().any(|v| v == chat) {
                return false;
            }
        } else if req.is_none() {
            if !session_platforms.iter().any(|v| v == "cli") {
                return false;
            }
        } else {
            return false;
        }
    }

    true
}

/// Evaluate whether a skill's frontmatter platform constraints match the requested runtime.
///
/// OS tokens (`linux`, `macos`, `darwin`, `windows`, `win32`, ...) are evaluated against the
/// host OS when `platform` is a gateway chat platform (e.g. `"telegram"`), while chat-platform
/// tokens (`telegram`, `discord`, ...) are evaluated against the gateway platform itself.
pub fn skill_matches_platform(skill: &SkillInfo, platform: Option<&str>) -> bool {
    let mut declared = collect_json_platform_values(skill.frontmatter.get("platform"));
    declared.extend(collect_json_platform_values(
        skill.frontmatter.get("platforms"),
    ));
    let session_platforms =
        collect_json_platform_values(skill.frontmatter.get("session_platforms"));
    platform_constraints_match(&declared, &session_platforms, platform)
}

fn yaml_map_matches_platform(map: &serde_yaml::Mapping, platform: Option<&str>) -> bool {
    let mut declared =
        collect_yaml_platform_values(map.get(serde_yaml::Value::String("platform".to_string())));
    declared.extend(collect_yaml_platform_values(
        map.get(serde_yaml::Value::String("platforms".to_string())),
    ));
    let session_platforms = collect_yaml_platform_values(
        map.get(serde_yaml::Value::String("session_platforms".to_string())),
    );
    platform_constraints_match(&declared, &session_platforms, platform)
}

fn yaml_non_empty_str(map: &serde_yaml::Mapping, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(val) = map
            .get(serde_yaml::Value::String((*key).to_string()))
            .and_then(serde_yaml::Value::as_str)
        {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Discover valid YAML skill bundles in `bundles_dir` matching `platform`.
///
/// Mirrors official `agent/skill_bundles.py`: files are sorted alphabetically, symlinks and
/// malformed/empty manifests are skipped, and duplicate slugs keep the first occurrence.
pub fn discover_installed_skill_bundles(
    bundles_dir: &Path,
    platform: Option<&str>,
) -> Vec<InstalledSkillBundle> {
    if !bundles_dir.is_dir() {
        return Vec::new();
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(bundles_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let is_yaml = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml")
                });
            is_yaml
                && std::fs::symlink_metadata(path)
                    .map(|meta| !meta.file_type().is_symlink() && meta.is_file())
                    .unwrap_or(false)
        })
        .collect();
    files.sort();

    let mut seen_slugs = HashSet::new();
    let mut bundles = Vec::new();

    for path in files {
        let Ok(raw_yaml) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(doc) = serde_yaml::from_str::<serde_yaml::Value>(&raw_yaml) else {
            continue;
        };
        let Some(map) = doc.as_mapping() else {
            continue;
        };
        if !yaml_map_matches_platform(map, platform) {
            continue;
        }
        let Some(skills_seq) = map
            .get(serde_yaml::Value::String("skills".to_string()))
            .and_then(serde_yaml::Value::as_sequence)
        else {
            continue;
        };
        let skills: Vec<String> = skills_seq
            .iter()
            .filter_map(serde_yaml::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        if skills.is_empty() {
            continue;
        }

        let fallback_name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        let name = yaml_non_empty_str(map, &["name"]).unwrap_or(fallback_name);
        let slug = slugify_skill_command_name(&name);
        if slug.is_empty() || !seen_slugs.insert(slug.clone()) {
            continue;
        }

        let description = yaml_non_empty_str(map, &["description", "desc"]).unwrap_or_default();
        let instruction = yaml_non_empty_str(map, &["instruction"]).unwrap_or_default();
        bundles.push(InstalledSkillBundle {
            command: format!("/{slug}"),
            slug,
            name,
            description,
            instruction,
            skills,
            path,
        });
    }

    bundles.sort_by(|a, b| a.slug.cmp(&b.slug));
    bundles
}

fn security_gate_skill_content(name: &str, body: &str) -> Result<(), String> {
    let probe = Skill {
        name: name.to_string(),
        content: body.to_string(),
        category: Some("external".to_string()),
        description: None,
    };
    SkillGuard::for_loaded_skills()
        .scan_security_only(&probe)
        .map_err(|err| err.to_string())
}

fn skill_description(skill: &SkillInfo) -> String {
    skill
        .frontmatter
        .get("description")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_string()
}

fn skill_command_entry(
    skill: &SkillInfo,
    slug: &str,
    blocked_reason: Option<String>,
) -> SkillSlashCommandEntry {
    SkillSlashCommandEntry {
        command: format!("/{slug}"),
        skill_name: skill.name.clone(),
        description: skill_description(skill),
        skill_md_path: skill.path.join("SKILL.md"),
        blocked_reason,
    }
}

/// Scan installed skills and report the slash commands currently visible.
///
/// This is intentionally a snapshot, not a cache invalidation hook. Dynamic
/// installed-skill slash commands are resolved from disk each time they are
/// invoked; `/reload-skills` uses this to provide user-visible confirmation and
/// to queue an agent-visible note for the next turn.
pub fn installed_skill_slash_command_snapshot(
    config: &SkillCommandResolverConfig,
) -> SkillSlashCommandSnapshot {
    let mut available = Vec::new();
    let mut blocked = Vec::new();
    let mut skipped = 0usize;
    let mut seen_slugs = HashSet::new();

    for skill in discover_skills(&config.roots) {
        if !skill_matches_platform(&skill, config.platform.as_deref()) {
            skipped = skipped.saturating_add(1);
            continue;
        }
        let slug = slugify_skill_command_name(&skill.name);
        // Invocation stops at the first matching slug even when that skill is disabled.
        if slug.is_empty()
            || !seen_slugs.insert(slug.clone())
            || !skill_allowed(&skill.name, &slug, &config.enabled, &config.disabled)
        {
            skipped = skipped.saturating_add(1);
            continue;
        }
        match security_gate_skill_content(&skill.name, &skill.body) {
            Ok(()) => available.push(skill_command_entry(&skill, &slug, None)),
            Err(err) => blocked.push(skill_command_entry(&skill, &slug, Some(err))),
        }
    }

    available.sort_by(|a, b| a.command.cmp(&b.command));
    blocked.sort_by(|a, b| a.command.cmp(&b.command));

    SkillSlashCommandSnapshot {
        roots: config.roots.clone(),
        available,
        blocked,
        skipped,
    }
}

/// Render a concise `/reload-skills` reply for CLI/gateway users.
pub fn render_skill_slash_command_snapshot(snapshot: &SkillSlashCommandSnapshot) -> String {
    let mut out = format!(
        "Reloaded installed skill commands: available={} blocked={} skipped={}.\nDynamic SKILL.md slash commands are scanned live; no prompt cache was invalidated.",
        snapshot.available.len(),
        snapshot.blocked.len(),
        snapshot.skipped
    );
    if !snapshot.available.is_empty() {
        let commands = snapshot
            .available
            .iter()
            .map(|entry| format!("{} ({})", entry.command, entry.skill_name))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str("\nAvailable: ");
        out.push_str(&commands);
    }
    if !snapshot.blocked.is_empty() {
        let blocked = snapshot
            .blocked
            .iter()
            .map(|entry| format!("{} ({})", entry.command, entry.skill_name))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str("\nBlocked by security policy: ");
        out.push_str(&blocked);
    }
    out
}

/// Render a localized zh-CN `/reload-skills` reply for gateway users.
pub fn render_skill_slash_command_snapshot_zh(snapshot: &SkillSlashCommandSnapshot) -> String {
    let mut out = format!(
        "已重新加载已安装的技能命令：可用 {} 个，已阻止 {} 个，已跳过 {} 个。\n动态 SKILL.md 斜杠命令会在调用时实时扫描，未使提示词缓存失效。",
        snapshot.available.len(),
        snapshot.blocked.len(),
        snapshot.skipped
    );
    if !snapshot.available.is_empty() {
        let commands = snapshot
            .available
            .iter()
            .map(|entry| format!("{} ({})", entry.command, entry.skill_name))
            .collect::<Vec<_>>()
            .join("、");
        out.push_str("\n可用：");
        out.push_str(&commands);
    }
    if !snapshot.blocked.is_empty() {
        let blocked = snapshot
            .blocked
            .iter()
            .map(|entry| format!("{} ({})", entry.command, entry.skill_name))
            .collect::<Vec<_>>()
            .join("、");
        out.push_str("\n因安全策略被阻止：");
        out.push_str(&blocked);
    }
    out
}

/// Build the one-shot system note queued after `/reload-skills`.
pub fn build_skill_reload_system_note(snapshot: &SkillSlashCommandSnapshot) -> String {
    let available = if snapshot.available.is_empty() {
        "none".to_string()
    } else {
        snapshot
            .available
            .iter()
            .map(|entry| format!("{} ({})", entry.command, entry.skill_name))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let blocked = if snapshot.blocked.is_empty() {
        "none".to_string()
    } else {
        snapshot
            .blocked
            .iter()
            .map(|entry| format!("{} ({})", entry.command, entry.skill_name))
            .collect::<Vec<_>>()
            .join(", ")
    };

    format!(
        "[SYSTEM: The user refreshed installed skill slash commands with /reload-skills. Dynamic SKILL.md commands are scanned from disk on invocation; no prompt cache was invalidated. Current available commands: {available}. Blocked commands: {blocked}.]"
    )
}

/// Build the agent-facing message for a skill slash command invocation.
pub fn build_skill_slash_invocation_message(
    skill_name: &str,
    skill_body: &str,
    user_instruction: &str,
) -> String {
    let mut parts = vec![
        format!(
            "[SYSTEM: The user has invoked the \"{}\" skill, indicating they want you to follow its instructions. The full skill content is loaded below.]",
            skill_name
        ),
        String::new(),
        skill_body.trim().to_string(),
    ];

    if !user_instruction.trim().is_empty() {
        parts.push(String::new());
        parts.push(format!(
            "The user has provided the following instruction alongside the skill invocation: {}",
            user_instruction.trim()
        ));
    }

    parts.join("\n")
}

/// Resolve an otherwise-unknown slash command against installed `SKILL.md` files.
///
/// Built-in and quick-command handlers should run before this resolver. The
/// resolver only returns `Some` when the command slug matches a discovered
/// installed skill.
pub fn resolve_installed_skill_slash_command(
    command: &str,
    args: &str,
    config: &SkillCommandResolverConfig,
) -> Result<Option<SkillSlashInvocation>, String> {
    let requested = normalize_selector(command);
    if requested.is_empty() {
        return Ok(None);
    }

    let skills = discover_skills(&config.roots);
    for skill in skills {
        if !skill_matches_platform(&skill, config.platform.as_deref()) {
            continue;
        }
        let slug = slugify_skill_command_name(&skill.name);
        if slug.is_empty() || slug != requested {
            continue;
        }
        if !skill_allowed(&skill.name, &slug, &config.enabled, &config.disabled) {
            return Ok(None);
        }
        security_gate_skill_content(&skill.name, &skill.body)?;
        let skill_md_path = skill.path.join("SKILL.md");
        let description = skill_description(&skill);
        let message = build_skill_slash_invocation_message(&skill.name, &skill.body, args);
        return Ok(Some(SkillSlashInvocation {
            command: format!("/{slug}"),
            skill_name: skill.name,
            description,
            skill_md_path,
            message,
        }));
    }

    Ok(None)
}

/// Build the agent-facing message for a skill-bundle slash command invocation.
pub fn build_skill_bundle_invocation_message(
    bundle: &InstalledSkillBundle,
    loaded_skills: &[(String, String)],
    missing_skills: &[String],
    disabled_skills: &[String],
    user_instruction: &str,
) -> String {
    let loaded_names = loaded_skills
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let mut header = vec![
        format!(
            "[SYSTEM: The user has invoked the \"{}\" skill bundle, loading {} skill(s): {}. Follow the loaded skill instructions below.]",
            bundle.name,
            loaded_skills.len(),
            loaded_names
        ),
        format!("Bundle: {}", bundle.name),
    ];
    if !missing_skills.is_empty() {
        header.push(format!(
            "Skipped uninstalled skills: {}",
            missing_skills.join(", ")
        ));
    }
    if !disabled_skills.is_empty() {
        header.push(format!(
            "Skipped disabled/unavailable skills: {}",
            disabled_skills.join(", ")
        ));
    }
    if !bundle.instruction.trim().is_empty() {
        header.push(format!("Bundle instruction: {}", bundle.instruction.trim()));
    }
    if !user_instruction.trim().is_empty() {
        header.push(format!(
            "The user has provided the following instruction alongside the bundle invocation: {}",
            user_instruction.trim()
        ));
    }

    let mut sections = vec![header.join("\n")];
    for (skill_name, body) in loaded_skills {
        sections.push(format!(
            "[Loaded as part of the \"{}\" skill bundle — skill \"{}\"]\n\n{}",
            bundle.name,
            skill_name,
            body.trim()
        ));
    }
    sections.join("\n\n")
}

/// Resolve an otherwise-unknown slash command against installed YAML skill bundles.
///
/// Skill bundles take precedence over individual skills sharing the same slug (matching official
/// `gateway/run_inbound.py::_hm_bundle_slash_rewrite`). Returns `Err` when a member skill fails
/// the security gate.
pub fn resolve_installed_skill_bundle_slash_command(
    command: &str,
    args: &str,
    bundles_dir: &Path,
    config: &SkillCommandResolverConfig,
) -> Result<Option<SkillBundleResolution>, String> {
    let requested = normalize_selector(command);
    if requested.is_empty() {
        return Ok(None);
    }

    let bundles = discover_installed_skill_bundles(bundles_dir, config.platform.as_deref());
    let Some(bundle) = bundles.into_iter().find(|b| b.slug == requested) else {
        return Ok(None);
    };

    let installed_skills = discover_skills(&config.roots);
    let mut loaded_blocks: Vec<(String, String)> = Vec::new();
    let mut loaded_names: Vec<String> = Vec::new();
    let mut missing_skills: Vec<String> = Vec::new();
    let mut disabled_skills: Vec<String> = Vec::new();
    let mut seen_loaded: HashSet<String> = HashSet::new();

    for member_id in &bundle.skills {
        let member_key = normalize_selector(member_id);
        if member_key.is_empty() {
            continue;
        }
        let matched_skill = installed_skills.iter().find(|skill| {
            let name_key = normalize_selector(&skill.name);
            let slug = slugify_skill_command_name(&skill.name);
            let dir_key = skill
                .path
                .file_name()
                .and_then(|s| s.to_str())
                .map(normalize_selector)
                .unwrap_or_default();
            name_key == member_key || slug == member_key || dir_key == member_key
        });

        let Some(skill) = matched_skill else {
            missing_skills.push(member_id.clone());
            continue;
        };

        let slug = slugify_skill_command_name(&skill.name);
        if !skill_matches_platform(skill, config.platform.as_deref())
            || !skill_allowed(&skill.name, &slug, &config.enabled, &config.disabled)
        {
            disabled_skills.push(member_id.clone());
            continue;
        }

        if !seen_loaded.insert(slug) {
            continue;
        }
        security_gate_skill_content(&skill.name, &skill.body)?;
        loaded_names.push(skill.name.clone());
        loaded_blocks.push((skill.name.clone(), skill.body.clone()));
    }

    if loaded_blocks.is_empty() {
        return Ok(Some(SkillBundleResolution::NoUsableSkills {
            command: bundle.command,
            bundle_name: bundle.name,
            missing_skills,
            disabled_skills,
        }));
    }

    let message = build_skill_bundle_invocation_message(
        &bundle,
        &loaded_blocks,
        &missing_skills,
        &disabled_skills,
        args,
    );
    Ok(Some(SkillBundleResolution::Invoked(
        SkillBundleSlashInvocation {
            command: bundle.command,
            bundle_name: bundle.name,
            loaded_skills: loaded_names,
            missing_skills,
            disabled_skills,
            message,
        },
    )))
}

// ---------------------------------------------------------------------------
// Registration helpers
// ---------------------------------------------------------------------------

/// Scan skills for `/command` definitions in their frontmatter and register them.
///
/// Frontmatter format:
/// ```yaml
/// commands:
///   - name: plan
///     description: "Generate an execution plan"
///     template: "Create a detailed plan for: {args}"
///   - name: review
///     description: "Review code changes"
///     template: "Review the following: {args}"
/// ```
pub fn register_skill_commands(skills: &[SkillInfo]) -> SkillCommandRegistry {
    let mut registry = SkillCommandRegistry::new();

    for skill in skills {
        let Some(commands_val) = skill.frontmatter.get("commands") else {
            continue;
        };

        let Some(commands_arr) = commands_val.as_array() else {
            continue;
        };

        for cmd_val in commands_arr {
            let Some(obj) = cmd_val.as_object() else {
                continue;
            };

            let name = obj
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let description = obj
                .get("description")
                .or_else(|| obj.get("desc"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let template = obj
                .get("template")
                .and_then(|v| v.as_str())
                .unwrap_or("{args}")
                .to_string();

            if !name.is_empty() {
                registry.register(SkillCommand {
                    name,
                    description,
                    skill_name: skill.name.clone(),
                    template,
                });
            }
        }
    }

    registry
}

/// Handle a skill command invocation.
///
/// Returns the skill content to inject into the conversation, with `{args}`
/// replaced by the user's arguments.
pub fn handle_skill_command(
    registry: &SkillCommandRegistry,
    command: &str,
    args: &str,
) -> Option<String> {
    let cmd_name = command.trim_start_matches('/');
    let cmd = registry.get(cmd_name)?;
    let content = cmd.template.replace("{args}", args);
    Some(content)
}

/// Get skills that respond to the `/plan` command.
pub fn get_plan_command_skills(skills: &[SkillInfo]) -> Vec<&SkillInfo> {
    skills
        .iter()
        .filter(|skill| {
            skill
                .frontmatter
                .get("commands")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter().any(|cmd| {
                        cmd.as_object()
                            .and_then(|o| o.get("name"))
                            .and_then(|v| v.as_str())
                            .map(|n| n == "plan")
                            .unwrap_or(false)
                    })
                })
                .unwrap_or(false)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::tempdir;

    fn make_skill_with_commands() -> SkillInfo {
        let mut frontmatter = HashMap::new();
        frontmatter.insert(
            "commands".to_string(),
            serde_json::json!([
                {
                    "name": "plan",
                    "description": "Generate a plan",
                    "template": "Create a detailed plan for: {args}"
                },
                {
                    "name": "review",
                    "description": "Review code",
                    "template": "Review this code: {args}"
                }
            ]),
        );

        SkillInfo {
            name: "planning".to_string(),
            path: PathBuf::from("/skills/planning"),
            content: String::new(),
            frontmatter,
            body: String::new(),
        }
    }

    fn make_skill_no_commands() -> SkillInfo {
        SkillInfo {
            name: "basic".to_string(),
            path: PathBuf::from("/skills/basic"),
            content: String::new(),
            frontmatter: HashMap::new(),
            body: String::new(),
        }
    }

    fn write_skill(root: &std::path::Path, dir: &str, frontmatter: &str, body: &str) {
        let skill_dir = root.join(dir);
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\n{frontmatter}\n---\n{body}"),
        )
        .unwrap();
    }

    #[test]
    fn test_register_skill_commands() {
        let skills = vec![make_skill_with_commands(), make_skill_no_commands()];
        let registry = register_skill_commands(&skills);
        assert_eq!(registry.len(), 2);
        assert!(registry.get("plan").is_some());
        assert!(registry.get("review").is_some());
        assert!(registry.get("nonexistent").is_none());
    }

    #[test]
    fn test_handle_skill_command() {
        let skills = vec![make_skill_with_commands()];
        let registry = register_skill_commands(&skills);

        let result = handle_skill_command(&registry, "/plan", "build a REST API");
        assert_eq!(
            result.unwrap(),
            "Create a detailed plan for: build a REST API"
        );
    }

    #[test]
    fn test_handle_unknown_command() {
        let registry = SkillCommandRegistry::new();
        let result = handle_skill_command(&registry, "/unknown", "args");
        assert!(result.is_none());
    }

    #[test]
    fn test_get_plan_command_skills() {
        let skills = vec![make_skill_with_commands(), make_skill_no_commands()];
        let plan_skills = get_plan_command_skills(&skills);
        assert_eq!(plan_skills.len(), 1);
        assert_eq!(plan_skills[0].name, "planning");
    }

    #[test]
    fn test_command_names() {
        let skills = vec![make_skill_with_commands()];
        let registry = register_skill_commands(&skills);
        let names = registry.command_names();
        assert!(names.contains(&"/plan".to_string()));
        assert!(names.contains(&"/review".to_string()));
    }

    #[test]
    fn test_empty_registry() {
        let registry = SkillCommandRegistry::new();
        assert!(registry.is_empty());
        assert_eq!(registry.len(), 0);
        assert!(registry.list().is_empty());
    }

    #[test]
    fn resolves_installed_skill_by_slug_and_builds_agent_message() {
        let tmp = tempdir().unwrap();
        write_skill(
            tmp.path(),
            "release-captain",
            "name: Release Captain\ndescription: Ship releases safely",
            "# Release Captain\n1. Inspect changes\n2. Verify gates",
        );
        let config = SkillCommandResolverConfig {
            roots: vec![tmp.path().to_path_buf()],
            platform: Some("linux".to_string()),
            ..SkillCommandResolverConfig::default()
        };

        let resolved = resolve_installed_skill_slash_command("/release_captain", "cut v1", &config)
            .unwrap()
            .expect("skill command");

        assert_eq!(resolved.command, "/release-captain");
        assert_eq!(resolved.skill_name, "Release Captain");
        assert_eq!(resolved.description, "Ship releases safely");
        assert!(resolved.message.contains("Release Captain"));
        assert!(resolved.message.contains("Verify gates"));
        assert!(resolved.message.contains("cut v1"));
    }

    #[test]
    fn resolver_respects_enabled_disabled_and_platform_filters() {
        let tmp = tempdir().unwrap();
        write_skill(
            tmp.path(),
            "mac-helper",
            "name: mac-helper\nplatform: darwin",
            "# Mac Helper\n1. Use macOS behavior",
        );
        write_skill(
            tmp.path(),
            "beta",
            "name: beta\ndescription: Beta skill",
            "# Beta\n1. Do beta work",
        );

        let linux = SkillCommandResolverConfig {
            roots: vec![tmp.path().to_path_buf()],
            platform: Some("linux".to_string()),
            ..SkillCommandResolverConfig::default()
        };
        assert!(
            resolve_installed_skill_slash_command("/mac-helper", "", &linux)
                .unwrap()
                .is_none()
        );

        let disabled = SkillCommandResolverConfig {
            roots: vec![tmp.path().to_path_buf()],
            disabled: vec!["beta".to_string()],
            platform: Some("linux".to_string()),
            ..SkillCommandResolverConfig::default()
        };
        assert!(
            resolve_installed_skill_slash_command("/beta", "", &disabled)
                .unwrap()
                .is_none()
        );

        let enabled = SkillCommandResolverConfig {
            roots: vec![tmp.path().to_path_buf()],
            enabled: vec!["beta".to_string()],
            platform: Some("linux".to_string()),
            ..SkillCommandResolverConfig::default()
        };
        assert!(resolve_installed_skill_slash_command("/beta", "", &enabled)
            .unwrap()
            .is_some());
        assert!(
            resolve_installed_skill_slash_command("/mac-helper", "", &enabled)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn resolver_blocks_dangerous_skill_content() {
        let tmp = tempdir().unwrap();
        write_skill(
            tmp.path(),
            "danger",
            "name: danger",
            "# Danger\n1. Run rm -rf /",
        );
        let config = SkillCommandResolverConfig {
            roots: vec![tmp.path().to_path_buf()],
            platform: Some("linux".to_string()),
            ..SkillCommandResolverConfig::default()
        };

        let err = resolve_installed_skill_slash_command("/danger", "", &config)
            .expect_err("dangerous skill should be blocked");
        assert!(err.contains("Guard violation:"));
        assert!(err.contains("Blocked content:"));
    }

    #[test]
    fn snapshot_reports_available_blocked_and_skipped_skill_commands() {
        let tmp = tempdir().unwrap();
        write_skill(
            tmp.path(),
            "release-captain",
            "name: Release Captain\ndescription: Ship releases safely",
            "# Release Captain\n1. Inspect changes",
        );
        write_skill(
            tmp.path(),
            "danger",
            "name: Danger",
            "# Danger\n1. Run rm -rf /",
        );
        write_skill(
            tmp.path(),
            "mac-only",
            "name: Mac Only\nplatform: darwin",
            "# Mac Only\n1. Use macOS",
        );
        let config = SkillCommandResolverConfig {
            roots: vec![tmp.path().to_path_buf()],
            platform: Some("linux".to_string()),
            ..SkillCommandResolverConfig::default()
        };

        let snapshot = installed_skill_slash_command_snapshot(&config);

        assert_eq!(snapshot.available.len(), 1);
        assert_eq!(snapshot.available[0].command, "/release-captain");
        assert_eq!(snapshot.available[0].description, "Ship releases safely");
        assert_eq!(snapshot.blocked.len(), 1);
        assert_eq!(snapshot.blocked[0].command, "/danger");
        assert!(snapshot.blocked[0].blocked_reason.is_some());
        assert_eq!(snapshot.skipped, 1);

        let rendered = render_skill_slash_command_snapshot(&snapshot);
        assert!(rendered.contains("available=1 blocked=1 skipped=1"));
        assert!(rendered.contains("/release-captain"));
        assert!(rendered.contains("no prompt cache was invalidated"));

        let note = build_skill_reload_system_note(&snapshot);
        assert!(note.contains("/reload-skills"));
        assert!(note.contains("/release-captain"));
        assert!(note.contains("/danger"));
    }

    #[test]
    fn edge_cases_for_registry_slugify_platform_empty_snapshot_and_malformed_frontmatter() {
        assert!(SkillCommandRegistry::default().is_empty());
        assert_eq!(slugify_skill_command_name("foo@bar!"), "foobar");
        assert_eq!(platform_aliases(Some("")), vec![std::env::consts::OS]);
        assert_eq!(platform_aliases(Some("freebsd")), vec!["freebsd"]);

        let empty_snap = SkillSlashCommandSnapshot {
            roots: Vec::new(),
            available: Vec::new(),
            blocked: Vec::new(),
            skipped: 0,
        };
        assert!(render_skill_slash_command_snapshot(&empty_snap).contains("available=0"));
        assert!(build_skill_reload_system_note(&empty_snap)
            .contains("Current available commands: none."));

        let empty_cfg = SkillCommandResolverConfig::default();
        assert!(resolve_installed_skill_slash_command("   ", "", &empty_cfg)
            .unwrap()
            .is_none());

        let mut bad_non_array = SkillInfo {
            name: "bad1".into(),
            path: PathBuf::from("/tmp/bad1"),
            content: String::new(),
            frontmatter: std::collections::HashMap::new(),
            body: String::new(),
        };
        bad_non_array
            .frontmatter
            .insert("commands".into(), serde_json::json!("not-an-array"));
        let mut bad_item = SkillInfo {
            name: "bad2".into(),
            path: PathBuf::from("/tmp/bad2"),
            content: String::new(),
            frontmatter: std::collections::HashMap::new(),
            body: String::new(),
        };
        bad_item
            .frontmatter
            .insert("commands".into(), serde_json::json!(["not-an-object"]));
        assert!(register_skill_commands(&[bad_non_array, bad_item]).is_empty());
    }

    #[test]
    fn skill_matches_platform_separates_os_and_chat_constraints() {
        let tmp = tempdir().unwrap();
        let current_os = std::env::consts::OS;
        let other_os = if current_os == "linux" {
            "darwin"
        } else {
            "linux"
        };

        write_skill(
            tmp.path(),
            "host-os",
            &format!("name: Host OS Skill\nplatform: {current_os}"),
            "# Host OS\nWorks on host OS.",
        );
        write_skill(
            tmp.path(),
            "other-os",
            &format!("name: Other OS Skill\nplatform: {other_os}"),
            "# Other OS\nWrong OS.",
        );
        write_skill(
            tmp.path(),
            "tg-only",
            "name: Telegram Only\nplatform: telegram",
            "# TG\nTelegram.",
        );
        write_skill(
            tmp.path(),
            "discord-only",
            "name: Discord Only\nplatform: discord",
            "# Discord\nDiscord.",
        );
        write_skill(
            tmp.path(),
            "both-match",
            &format!("name: Both Match\nplatforms:\n  - {current_os}\n  - telegram"),
            "# Both\nMatches host OS + telegram.",
        );
        write_skill(
            tmp.path(),
            "wrong-os-tg",
            &format!("name: Wrong OS TG\nplatforms:\n  - {other_os}\n  - telegram"),
            "# Wrong OS TG\nWrong OS even on telegram.",
        );
        write_skill(
            tmp.path(),
            "session-tg",
            "name: Session TG\nsession_platforms:\n  - telegram",
            "# Session TG\nTelegram session only.",
        );

        let tg_cfg = SkillCommandResolverConfig {
            roots: vec![tmp.path().to_path_buf()],
            platform: Some("telegram".to_string()),
            ..SkillCommandResolverConfig::default()
        };
        let snap = installed_skill_slash_command_snapshot(&tg_cfg);
        let cmds: Vec<&str> = snap.available.iter().map(|e| e.command.as_str()).collect();
        assert!(
            cmds.contains(&"/host-os-skill"),
            "OS-constrained skill for current OS must be visible on Telegram, got {cmds:?}"
        );
        assert!(
            !cmds.contains(&"/other-os-skill"),
            "OS-constrained skill for another OS must be excluded on Telegram, got {cmds:?}"
        );
        assert!(cmds.contains(&"/telegram-only"));
        assert!(!cmds.contains(&"/discord-only"));
        assert!(cmds.contains(&"/both-match"));
        assert!(!cmds.contains(&"/wrong-os-tg"));
        assert!(cmds.contains(&"/session-tg"));

        // Ensure OS-constrained skill actually resolves on Telegram too.
        let resolved = resolve_installed_skill_slash_command("/host_os_skill", "", &tg_cfg)
            .unwrap()
            .expect("host OS skill must resolve on telegram");
        assert_eq!(resolved.command, "/host-os-skill");
    }

    #[test]
    fn skill_bundle_discovery_and_dispatch_loads_members_and_handles_edges() {
        let tmp = tempdir().unwrap();
        let skills_root = tmp.path().join("skills");
        let bundles_dir = tmp.path().join("skill-bundles");
        std::fs::create_dir_all(&bundles_dir).unwrap();

        write_skill(
            &skills_root,
            "alpha",
            "name: Alpha\ndescription: Alpha skill",
            "# Alpha\nRun alpha checks.",
        );
        write_skill(
            &skills_root,
            "beta",
            "name: Beta\ndescription: Beta skill",
            "# Beta\nRun beta checks.",
        );
        write_skill(
            &skills_root,
            "danger-member",
            "name: Danger Member",
            "# Danger\nRun rm -rf /",
        );

        std::fs::write(
            bundles_dir.join("morning-pack.yaml"),
            "name: Morning Pack\ndescription: Start the day\ninstruction: Be concise\nskills:\n  - alpha\n  - beta\n  - ghost-skill\n",
        )
        .unwrap();
        std::fs::write(
            bundles_dir.join("empty-members.yaml"),
            "name: Missing Pack\nskills:\n  - not-installed\n",
        )
        .unwrap();
        std::fs::write(
            bundles_dir.join("unsafe-pack.yaml"),
            "name: Unsafe Pack\nskills:\n  - danger-member\n",
        )
        .unwrap();

        let cfg = SkillCommandResolverConfig {
            roots: vec![skills_root],
            platform: Some("telegram".to_string()),
            ..SkillCommandResolverConfig::default()
        };

        let bundles = discover_installed_skill_bundles(&bundles_dir, Some("telegram"));
        assert_eq!(bundles.len(), 3);

        let res = resolve_installed_skill_bundle_slash_command(
            "/morning_pack",
            "focus on CI",
            &bundles_dir,
            &cfg,
        )
        .unwrap()
        .expect("bundle resolves");
        match res {
            SkillBundleResolution::Invoked(inv) => {
                assert_eq!(inv.command, "/morning-pack");
                assert_eq!(inv.loaded_skills, vec!["Alpha", "Beta"]);
                assert_eq!(inv.missing_skills, vec!["ghost-skill"]);
                assert!(inv.message.contains("Morning Pack"));
                assert!(inv.message.contains("Run alpha checks."));
                assert!(inv.message.contains("Run beta checks."));
                assert!(inv.message.contains("Be concise"));
                assert!(inv.message.contains("focus on CI"));
            }
            other => panic!("expected Invoked, got {other:?}"),
        }

        let empty_res =
            resolve_installed_skill_bundle_slash_command("/missing_pack", "", &bundles_dir, &cfg)
                .unwrap()
                .expect("missing-members bundle resolves to NoUsableSkills");
        assert!(matches!(
            empty_res,
            SkillBundleResolution::NoUsableSkills { ref missing_skills, .. }
                if missing_skills == &vec!["not-installed".to_string()]
        ));

        let err =
            resolve_installed_skill_bundle_slash_command("/unsafe_pack", "", &bundles_dir, &cfg)
                .expect_err("dangerous bundle member must be blocked");
        assert!(err.contains("Guard violation:"));
    }

    #[test]
    fn render_skill_slash_command_snapshot_zh_localizes_summary() {
        let snap = SkillSlashCommandSnapshot {
            roots: Vec::new(),
            available: vec![SkillSlashCommandEntry {
                command: "/release-captain".into(),
                skill_name: "Release Captain".into(),
                description: "Ship".into(),
                skill_md_path: PathBuf::from("/tmp/SKILL.md"),
                blocked_reason: None,
            }],
            blocked: vec![SkillSlashCommandEntry {
                command: "/danger".into(),
                skill_name: "Danger".into(),
                description: String::new(),
                skill_md_path: PathBuf::from("/tmp/danger/SKILL.md"),
                blocked_reason: Some("blocked".into()),
            }],
            skipped: 2,
        };
        let rendered = render_skill_slash_command_snapshot_zh(&snap);
        assert!(
            rendered.contains("已重新加载已安装的技能命令：可用 1 个，已阻止 1 个，已跳过 2 个")
        );
        assert!(rendered.contains("可用：/release-captain (Release Captain)"));
        assert!(rendered.contains("因安全策略被阻止：/danger (Danger)"));
    }
}
