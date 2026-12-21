static DENIED_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    vec![
        Regex::new(r"(?i)\brm\s+--no-preserve-root\s").unwrap(),
        Regex::new(
            r"(?is)\bpython(?:3(?:\.\d+)?)?\s+-c\s+.*(shutil\.rmtree|os\.(remove|unlink))\s*\(",
        )
        .unwrap(),
        Regex::new(r"(?i)\b(shred|wipefs)\b").unwrap(),
        Regex::new(&format!(r"(?i)>\s*{}", &*BLOCK_DEVICE_PATH)).unwrap(),
    ]
});

/// Patterns that require confirmation.
static CONFIRM_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    vec![
        // sudo commands
        Regex::new(r"(?i)\bsudo\b").unwrap(),
        // rm -r (but not rm -rf which is denied)
        Regex::new(r"(?i)\brm\s+-(?:[A-Za-z]*r|[A-Za-z]*r[A-Za-z]*f|[A-Za-z]*f[A-Za-z]*r)").unwrap(),
        Regex::new(r"(?i)\brm\s+--recursive\b").unwrap(),
        // System service manipulation
        Regex::new(r"(?i)\bsystemctl\s+(start|stop|restart|enable|disable)\s").unwrap(),
        // Package management
        Regex::new(r"(?i)\b(apt|apt-get|yum|dnf|pacman|brew)\s+(install|remove|purge)\b").unwrap(),
        // Network configuration
        Regex::new(r"(?i)\biptables\b").unwrap(),
        Regex::new(r"(?i)\bifconfig\s").unwrap(),
        // Process killing
        Regex::new(r"(?i)\bkill\s+-9\b").unwrap(),
        Regex::new(r"(?i)\bkillall\s+(?:-[A-Za-z]*9|-[A-Za-z]*KILL|-[A-Za-z]*SIGKILL|-s\s+(?:9|KILL)|-r\b)").unwrap(),
        // Disk operations
        Regex::new(r"(?i)\bformat\b").unwrap(),
        Regex::new(r"(?is)\bdd\s+.*(?:if=/dev/|of=)").unwrap(),
        Regex::new(r"(?i)\bchmod\s+(?:-[A-Za-z]*R[A-Za-z]*\s+|--recursive\s+)?777\s").unwrap(),
        // Cron modifications
        Regex::new(r"(?i)\bcrontab\s+-r\b").unwrap(),
        // SQL destructive operations
        Regex::new(r"(?i)\bdrop\s+table\b").unwrap(),
        // Shell via command string
        Regex::new(r"(?is)\b(?:bash|sh|zsh|ksh)\s+-l?c\b").unwrap(),
        // Shell pipe to sh
        Regex::new(r"\|\s*(ba)?sh\b").unwrap(),
        // Remote script process substitution
        Regex::new(SHELL_REMOTE_PROCESS_SUBSTITUTION).unwrap(),
        // Gateway restarts should go through the service manager so agents do
        // not strand unmanaged background gateway processes.
        Regex::new(r"(?is)\bgateway\s+run\b.*(?:--replace\b|&\s*disown\b|disown\b|&\s*$)")
            .unwrap(),
        // Writing to system directories
        Regex::new(r"(?i)(?:>|>>)\s*/(?:private/)?(?:etc|usr|var|boot|bin)/").unwrap(),
        Regex::new(r"(?i)\|\s*tee\s+/(?:private/)?(?:etc|usr|var|boot|bin)/").unwrap(),
        Regex::new(r"(?i)\b(?:cp|mv|install)\b.*\s/(?:private/)?(?:etc|usr|var|boot|bin)/").unwrap(),
        Regex::new(r"(?i)\bsed\s+(?:-[^\s]*i|--in-place)\b.*\s/(?:private/)?(?:etc|usr|var|boot|bin)/").unwrap(),
        // Project/user managed sensitive files.
        Regex::new(r##"(?i)(?:>|>>)\s*(?:"?\$HERMES_HOME/?|"?\$HOME/?|~/?)(?:\.hermes/)?(?:\.env|\.ssh/authorized_keys)"?"##).unwrap(),
        Regex::new(r#"(?i)(?:>|>>)\s*(?:/?[\w./-]*\.env(?:\.[\w-]+)?|[\w./-]*config\.(?:ya?ml|json|toml))\b"#).unwrap(),
        Regex::new(r#"(?i)\|\s*tee\s+(?:"?\$HERMES_HOME/?|"?\$HOME/?|~/?)?(?:\.hermes/)?(?:\.env(?:\.[\w-]+)?|\.ssh/authorized_keys|[\w./-]*config\.(?:ya?ml|json|toml))"#).unwrap(),
        Regex::new(r#"(?i)\b(?:cp|mv|install)\b.*\s(?:\.env(?:\.[\w-]+)?|/[\w./-]+/\.env(?:\.[\w-]+)?|[\w./-]*config\.(?:ya?ml|json|toml))\s*$"#).unwrap(),
        // Docker operations that affect system
        Regex::new(r"(?i)\bdocker\s+(rm|rmi|system\s+prune)\b").unwrap(),
        // Git force push
        Regex::new(r"(?is)\bgit\s+push\s+.*--force\b").unwrap(),
        Regex::new(r"(?i)\bgit\s+push\s+-f\b").unwrap(),
        // Destructive git tree operations
        Regex::new(r"(?i)\bgit\s+reset\s+--hard\b").unwrap(),
        Regex::new(r"(?i)\bgit\s+clean\s+-[^\n]*f[^\n]*d[^\n]*x").unwrap(),
        // find destructive execution/deletion
        Regex::new(r"(?i)\bfind\b.*-exec(?:dir)?\s+(?:/(?:usr/)?bin/)?rm\b").unwrap(),
        Regex::new(r"(?i)\bfind\b.*\s-delete\b").unwrap(),
    ]
});

static BLOCK_DEVICE_CORE: &str = r"/dev/(?:(?:sd|hd|vd|xvd)[a-z]\d*|nvme\d+n\d+(?:p\d+)?|mmcblk\d+(?:p\d+)?|md\d+(?:p\d+)?|dm-\d+|loop\d+(?:p\d+)?|zram\d+|sr\d+|mapper/[A-Za-z0-9_.-]+|disk/by-(?:id|uuid|path|label)/[A-Za-z0-9_.:-]+)";

static BLOCK_DEVICE_PATH: LazyLock<String> =
    LazyLock::new(|| format!(r#"{BLOCK_DEVICE_CORE}(?:$|[\s)`'"|;&])"#));

static HARDLINE_MKFS_BLOCK_DEVICE: LazyLock<Regex> = LazyLock::new(|| {
    let dev = &*BLOCK_DEVICE_PATH;
    Regex::new(&format!(
        r"(?i)\bmkfs(?:\.[A-Za-z0-9_+-]+)?\s+(?:[^\n;&|]*\s+)?['\x22]?{dev}"
    ))
    .unwrap()
});

static HARDLINE_DD_BLOCK_DEVICE: LazyLock<Regex> = LazyLock::new(|| {
    let dev = &*BLOCK_DEVICE_PATH;
    Regex::new(&format!(r"(?is)\bdd\b.*\bof=['\x22]?{dev}")).unwrap()
});

static HARDLINE_REDIRECT_BLOCK_DEVICE: LazyLock<Regex> = LazyLock::new(|| {
    let dev = &*BLOCK_DEVICE_PATH;
    Regex::new(&format!(r"(?is)(?:>|>>)\s*['\x22]?{dev}")).unwrap()
});

static HARDLINE_TEE_BLOCK_DEVICE: LazyLock<Regex> = LazyLock::new(|| {
    let dev = &*BLOCK_DEVICE_PATH;
    Regex::new(&format!(
        r"(?i)\btee\s+(?:[^\n;&|]*\s+)?['\x22]?{dev}"
    ))
    .unwrap()
});

static HARDLINE_CP_BLOCK_DEVICE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"(?i)\bcp\s+(?:[^\n;&|]*\s+)?['"]?{BLOCK_DEVICE_CORE}['"]?\s*(?:$|[;&|)`])"#
    ))
    .unwrap()
});

static HARDLINE_DEVICE_WIPE: LazyLock<Regex> = LazyLock::new(|| {
    let dev = &*BLOCK_DEVICE_PATH;
    Regex::new(&format!(
        r"(?i)\b(?:blkdiscard|wipefs|shred)\s+(?:[^\n;&|]*\s+)?['\x22]?{dev}"
    ))
    .unwrap()
});

static HARDLINE_PYTHON_DELETE_CALL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?is)(?:shutil\.rmtree|os\.(?:remove|unlink))\s*\(\s*(?:os\.path\.expanduser\s*\(\s*(?:'([^']+)'|"([^"]+)")\s*\)|'([^']+)'|"([^"]+)")"#,
    )
    .unwrap()
});

static HARDLINE_PYTHON_INVOCATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)\bpython(?:3(?:\.\d+)?)?\s+-c\b").unwrap());

static HARDLINE_KILL_ALL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\bkill\s+(?:(?:-9|-KILL|-SIGKILL|-s\s+(?:9|KILL|SIGKILL)|--signal(?:=|\s+)(?:9|KILL|SIGKILL))\s+)?(?:--\s+)?-1\b",
    )
    .unwrap()
});

/// Normalizes a path-like token and returns `true` when it targets a catastrophic
/// protected boundary:
/// - filesystem root (`/`, `//`, `/.`, `/*`, `/tmp/..`, `/tmp/../*`)
/// - system directories and any subpath (`/etc`, `/usr`, `/var`, `/boot`, `/bin`,
///   `/sbin`, `/lib`, `/lib64`, `/root`, plus macOS `/private/etc`, `/private/var`)
/// - top-level `/srv`, `/opt` (dir itself or `/*`; deeper subpaths pass)
/// - `/home` itself, `/home/*`, and immediate child `/home/<user>` (or `/home/<user>/*`);
///   deeper user project paths like `/home/<user>/project/target` pass
/// - home shorthands (`~`, `~/`, `~/*`, `~*`, `~<user>`, `~<user>/`, `~<user>/*`,
///   `$HOME`, `${HOME}` and their `/` or `/*` forms); deeper paths like `~/project/target` pass
pub(crate) fn is_protected_path(raw: &str) -> bool {
    let token = raw.trim().trim_matches(|c| matches!(c, '\'' | '"'));
    if token.is_empty() {
        return false;
    }

    let mut stack: Vec<&str> = Vec::new();
    let rest: &str;

    if let Some(after) = token.strip_prefix('/') {
        rest = after;
    } else if token == "~" || token == "~*" {
        return true;
    } else if let Some(after) = token.strip_prefix("~/") {
        stack.push("home");
        stack.push("_self");
        rest = after;
    } else if let Some(after_tilde) = token.strip_prefix('~') {
        let (user, tail) = match after_tilde.split_once('/') {
            Some((u, t)) => (u, t),
            None => (after_tilde, ""),
        };
        if user.is_empty() {
            return true;
        }
        stack.push("home");
        stack.push(user);
        rest = tail;
    } else if token == "$HOME" || token == "${HOME}" {
        return true;
    } else if let Some(after) = token
        .strip_prefix("$HOME/")
        .or_else(|| token.strip_prefix("${HOME}/"))
    {
        stack.push("home");
        stack.push("_self");
        rest = after;
    } else {
        return false;
    }

    for seg in rest.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            stack.pop();
        } else {
            stack.push(seg);
        }
    }

    let is_wild = |s: &str| s == "*" || s == ".*";

    if stack.is_empty() || (stack.len() == 1 && is_wild(stack[0])) {
        return true;
    }

    let effective: &[&str] = if stack.len() >= 2 && stack[0] == "private" {
        &stack[1..]
    } else {
        &stack[..]
    };

    match effective[0] {
        "etc" | "usr" | "var" | "boot" | "bin" | "sbin" | "lib" | "lib64" | "root" => true,
        "srv" | "opt" => effective.len() == 1 || (effective.len() == 2 && is_wild(effective[1])),
        "home" => effective.len() <= 2 || (effective.len() == 3 && is_wild(effective[2])),
        _ => false,
    }
}

/// Splits a shell command into simple-command token segments (handling quotes,
/// escapes, separators `;`, `|`, `&`, `\n`, backticks, and `$(...)`).
fn split_shell_segments(command: &str) -> Vec<Vec<String>> {
    let mut segments: Vec<Vec<String>> = Vec::new();
    let mut current_seg: Vec<String> = Vec::new();
    let mut current_tok = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut chars = command.chars().peekable();

    let flush_tok = |tok: &mut String, seg: &mut Vec<String>| {
        if !tok.is_empty() {
            seg.push(std::mem::take(tok));
        }
    };
    let flush_seg = |tok: &mut String, seg: &mut Vec<String>, segs: &mut Vec<Vec<String>>| {
        flush_tok(tok, seg);
        if !seg.is_empty() {
            segs.push(std::mem::take(seg));
        }
    };

    while let Some(ch) = chars.next() {
        if escaped {
            current_tok.push(ch);
            escaped = false;
            continue;
        }
        if in_single {
            current_tok.push(ch);
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else {
                current_tok.push(ch);
                if ch == '"' {
                    in_double = false;
                }
            }
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '\'' => {
                in_single = true;
                current_tok.push(ch);
            }
            '"' => {
                in_double = true;
                current_tok.push(ch);
            }
            '$' if chars.peek() == Some(&'(') => {
                chars.next();
                flush_seg(&mut current_tok, &mut current_seg, &mut segments);
            }
            ';' | '|' | '&' | '\n' | '`' | '(' | ')' => {
                flush_seg(&mut current_tok, &mut current_seg, &mut segments);
            }
            c if c.is_whitespace() => flush_tok(&mut current_tok, &mut current_seg),
            _ => current_tok.push(ch),
        }
    }
    flush_seg(&mut current_tok, &mut current_seg, &mut segments);
    segments
}

/// Strips leading env assignments and common command wrappers (`sudo`, `env`,
/// `command`, `nohup`, `nice`, `ionice`, `exec`, `time`), returning `(basename, args)`.
fn unwrap_command_segment(seg: &[String]) -> Option<(&str, &[String])> {
    let mut idx = 0;
    while idx < seg.len() {
        let tok = seg[idx].as_str();
        // Leading VAR=VAL assignment
        if let Some((k, _)) = tok.split_once('=') {
            if !k.is_empty()
                && !tok.starts_with('-')
                && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                idx += 1;
                continue;
            }
        }
        let base = tok.rsplit('/').next().unwrap_or(tok);
        match base {
            "sudo" => {
                idx += 1;
                while idx < seg.len() {
                    let arg = seg[idx].as_str();
                    if arg == "--" {
                        idx += 1;
                        break;
                    }
                    if !arg.starts_with('-') || arg == "-" {
                        break;
                    }
                    let takes_val = matches!(
                        arg,
                        "-u" | "-g"
                            | "-C"
                            | "-D"
                            | "-h"
                            | "-p"
                            | "-R"
                            | "-T"
                            | "-t"
                            | "-r"
                            | "-U"
                            | "--user"
                            | "--group"
                            | "--close-from"
                            | "--chdir"
                            | "--host"
                            | "--prompt"
                            | "--chroot"
                            | "--command-timeout"
                            | "--type"
                            | "--role"
                            | "--other-user"
                    );
                    idx += if takes_val { 2 } else { 1 };
                }
            }
            "env" => {
                idx += 1;
                while idx < seg.len() {
                    let arg = seg[idx].as_str();
                    if arg == "--" {
                        idx += 1;
                        break;
                    }
                    if arg == "-u" || arg == "-C" || arg == "--unset" || arg == "--chdir" {
                        idx += 2;
                    } else if arg.starts_with('-') || arg.contains('=') {
                        idx += 1;
                    } else {
                        break;
                    }
                }
            }
            "command" | "nohup" | "exec" | "time" => {
                idx += 1;
                while idx < seg.len() && seg[idx].starts_with('-') && seg[idx] != "--" {
                    idx += 1;
                }
                if idx < seg.len() && seg[idx] == "--" {
                    idx += 1;
                }
            }
            "nice" | "ionice" => {
                idx += 1;
                while idx < seg.len() && seg[idx].starts_with('-') {
                    let arg = seg[idx].as_str();
                    idx += if matches!(arg, "-n" | "-c" | "-p") { 2 } else { 1 };
                }
            }
            _ => return Some((base, &seg[idx + 1..])),
        }
    }
    None
}

pub(super) fn hardline_rm_protected_path(command: &str) -> bool {
    for seg in split_shell_segments(command) {
        let Some((cmd, args)) = unwrap_command_segment(&seg) else {
            continue;
        };
        if !cmd.eq_ignore_ascii_case("rm") {
            continue;
        }
        let mut has_r = false;
        let mut has_f = false;
        let mut after_double_dash = false;
        let mut targets: Vec<&str> = Vec::new();
        for arg in args {
            let a = arg.as_str();
            if !after_double_dash {
                if a == "--" {
                    after_double_dash = true;
                    continue;
                }
                if a.starts_with("--") {
                    if a.eq_ignore_ascii_case("--recursive") {
                        has_r = true;
                    } else if a.eq_ignore_ascii_case("--force") {
                        has_f = true;
                    }
                    continue;
                }
                if a.starts_with('-') && a.len() > 1 {
                    let flags = &a[1..];
                    if flags.contains('r') || flags.contains('R') {
                        has_r = true;
                    }
                    if flags.contains('f') {
                        has_f = true;
                    }
                    continue;
                }
            }
            targets.push(a);
        }
        if has_r && has_f && targets.iter().any(|t| is_protected_path(t)) {
            return true;
        }
    }
    false
}

pub(super) fn hardline_python_protected_delete(command: &str) -> bool {
    if !HARDLINE_PYTHON_INVOCATION.is_match(command) {
        return false;
    }
    HARDLINE_PYTHON_DELETE_CALL
        .captures_iter(command)
        .any(|caps| {
            let path = caps
                .get(1)
                .or_else(|| caps.get(2))
                .or_else(|| caps.get(3))
                .or_else(|| caps.get(4))
                .map(|m| m.as_str())
                .unwrap_or("");
            is_protected_path(path)
        })
}

pub(super) fn hardline_find_protected_delete(command: &str) -> bool {
    for seg in split_shell_segments(command) {
        let Some((cmd, args)) = unwrap_command_segment(&seg) else {
            continue;
        };
        if !cmd.eq_ignore_ascii_case("find") {
            continue;
        }
        let mut i = 0;
        while i < args.len() {
            let a = args[i].as_str();
            if matches!(a, "-H" | "-L" | "-P") || a.starts_with("-O") {
                i += 1;
            } else if a == "-D" {
                i += 2;
            } else {
                break;
            }
        }
        let mut paths: Vec<&str> = Vec::new();
        while i < args.len() {
            let a = args[i].as_str();
            if a.starts_with('-') || matches!(a, "(" | "!" | ",") {
                break;
            }
            paths.push(a);
            i += 1;
        }
        if paths.is_empty() || !paths.iter().any(|p| is_protected_path(p)) {
            continue;
        }
        let mut destructive = false;
        let rest = &args[i..];
        for (j, tok) in rest.iter().enumerate() {
            let t = tok.as_str();
            if t.eq_ignore_ascii_case("-delete") {
                destructive = true;
                break;
            }
            if (t.eq_ignore_ascii_case("-exec") || t.eq_ignore_ascii_case("-execdir"))
                && j + 1 < rest.len()
            {
                let next_base = rest[j + 1].rsplit('/').next().unwrap_or(rest[j + 1].as_str());
                if next_base.eq_ignore_ascii_case("rm") {
                    destructive = true;
                    break;
                }
            }
        }
        if destructive {
            return true;
        }
    }
    false
}

pub(super) fn hardline_chmod_chown_protected(command: &str) -> bool {
    for seg in split_shell_segments(command) {
        let Some((cmd, args)) = unwrap_command_segment(&seg) else {
            continue;
        };
        let is_chmod = cmd.eq_ignore_ascii_case("chmod");
        let is_chown = cmd.eq_ignore_ascii_case("chown");
        if !is_chmod && !is_chown {
            continue;
        }
        let mut recursive = false;
        let mut has_reference = false;
        let mut after_double_dash = false;
        let mut positional: Vec<&str> = Vec::new();
        for arg in args {
            let a = arg.as_str();
            if !after_double_dash {
                if a == "--" {
                    after_double_dash = true;
                    continue;
                }
                if a.starts_with("--") {
                    if a.eq_ignore_ascii_case("--recursive") {
                        recursive = true;
                    } else if a.starts_with("--reference=") {
                        has_reference = true;
                    }
                    continue;
                }
                if a.starts_with('-') && a.len() > 1 {
                    if a[1..].contains('R') {
                        recursive = true;
                    }
                    continue;
                }
            }
            positional.push(a);
        }
        if !recursive {
            continue;
        }
        if is_chmod {
            let Some((mode, targets)) = positional.split_first() else {
                continue;
            };
            let zero_mode = (mode.len() == 3 || mode.len() == 4) && mode.bytes().all(|b| b == b'0');
            if zero_mode && targets.iter().any(|t| is_protected_path(t)) {
                return true;
            }
        } else {
            let targets = if has_reference {
                positional.as_slice()
            } else if positional.len() >= 2 {
                &positional[1..]
            } else {
                &[]
            };
            if targets.iter().any(|t| is_protected_path(t)) {
                return true;
            }
        }
    }
    false
}

pub(super) fn hardline_kill_all(command: &str) -> bool {
    if HARDLINE_KILL_ALL.is_match(command) {
        return true;
    }
    for seg in split_shell_segments(command) {
        let Some((cmd, args)) = unwrap_command_segment(&seg) else {
            continue;
        };
        if cmd.eq_ignore_ascii_case("killall5") {
            return true;
        }
        if cmd.eq_ignore_ascii_case("killall") {
            let mut has_kill_sig = false;
            let mut has_target = false;
            let mut after_double_dash = false;
            let mut i = 0;
            while i < args.len() {
                let a = args[i].as_str();
                if !after_double_dash {
                    if a == "--" {
                        after_double_dash = true;
                        i += 1;
                        continue;
                    }
                    if a == "-s" || a == "--signal" {
                        if let Some(sig) = args.get(i + 1) {
                            if matches!(sig.to_ascii_uppercase().as_str(), "9" | "KILL" | "SIGKILL")
                            {
                                has_kill_sig = true;
                            }
                        }
                        i += 2;
                        continue;
                    }
                    if let Some(sig) = a.strip_prefix("--signal=") {
                        if matches!(sig.to_ascii_uppercase().as_str(), "9" | "KILL" | "SIGKILL") {
                            has_kill_sig = true;
                        }
                        i += 1;
                        continue;
                    }
                    if a.starts_with('-') && a.len() > 1 {
                        let upper = a.to_ascii_uppercase();
                        if upper == "-9" || upper == "-KILL" || upper == "-SIGKILL" {
                            has_kill_sig = true;
                        }
                        i += 1;
                        continue;
                    }
                }
                has_target = true;
                i += 1;
            }
            if has_kill_sig && !has_target {
                return true;
            }
        }
        if cmd.eq_ignore_ascii_case("pkill") {
            let has_kill_sig = args.iter().enumerate().any(|(i, a)| {
                let upper = a.to_ascii_uppercase();
                upper == "-9"
                    || upper == "-KILL"
                    || upper == "-SIGKILL"
                    || upper == "--SIGNAL=9"
                    || upper == "--SIGNAL=KILL"
                    || upper == "--SIGNAL=SIGKILL"
                    || ((a == "-s" || a == "--signal")
                        && args.get(i + 1).is_some_and(|s| {
                            matches!(s.to_ascii_uppercase().as_str(), "9" | "KILL" | "SIGKILL")
                        }))
            });
            let has_neg_one = args.iter().any(|a| a == "-1");
            if has_kill_sig && has_neg_one {
                return true;
            }
        }
    }
    false
}

/// Host shutdown, reboot or halt, with `verb_end` after the 4 bare verbs.
fn stop_system(verb_end: &str) -> Regex {
    Regex::new(&format!(
        r"(?ix)
        (?:^|;|&&|\|\||`|\$\()\s*
        (?:
            (?:sudo(?:\s+-[A-Za-z0-9_=/-]+)*\s+)?
            (?:env(?:\s+[A-Za-z_][A-Za-z0-9_]*=\S+)*\s+)?
            (?:(?:exec|nohup|setsid)\s+)?
        )
        (?:
            (?:shutdown|reboot|halt|poweroff){verb_end}|
            (?:init|telinit)\s+(?:0|6)\b|
            systemctl\s+(?:poweroff|reboot|halt|kexec)\b
        )
        "
    ))
    .unwrap()
}

/// `sudo` in list mode (`-l` / `--list`), allowing only unambiguous
/// non-interactive flags ahead of it so `-p -l` or `-ul` still trips.
static SUDO_LIST_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:;|&&|\|\||`|\$\()?\s*sudo[ \t]+(?:(?:-n+|--non-interactive)[ \t]+)*(?:-n*l[ln]*|--list)[ \t]",
    )
    .unwrap()
});

pub(super) fn matches_stop_system(stop_system: &Regex, text: &str) -> bool {
    stop_system
        .find_iter(text)
        .any(|matched| !SUDO_LIST_PREFIX.is_match(matched.as_str()))
}

static HARDLINE_STOP_SYSTEM: LazyLock<Regex> = LazyLock::new(|| stop_system(r"\b"));

/// For a command's own line, whose program has lost its directory, so a
/// script such as `scripts/reboot-vm.sh` must not read as the verb (the
/// raw text keeps `\b`, so nothing it blocked stops being blocked). This is
/// upstream's `\b(?!-|\.(?!exe\b))` without lookahead.
static HARDLINE_STOP_SYSTEM_LINE: LazyLock<Regex> =
    LazyLock::new(|| stop_system(r"(?:\.exe\b|$|[^\w.-])"));

/// True when a shell command invokes `sudo` with one of its own privilege/stdin/askpass/shell
/// flags (`--stdin`, `--askpass`, `--shell`, `-S`, `-A`, `-s`) BEFORE the subcommand name.
///
/// Inspects only `sudo`'s own option tokens (stopping at `--` or the first non-option
/// subcommand token) so subcommand flags such as `sudo -n grep -a pattern file` or
/// `sudo -n ls -la` never false-fire.
pub(crate) fn sudo_has_privilege_flag(command: &str) -> bool {
    let mut segments: Vec<Vec<String>> = Vec::new();
    let mut current_seg: Vec<String> = Vec::new();
    let mut current_tok = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut chars = command.chars().peekable();

    let flush_tok = |tok: &mut String, seg: &mut Vec<String>| {
        if !tok.is_empty() {
            seg.push(std::mem::take(tok));
        }
    };
    let flush_seg = |tok: &mut String, seg: &mut Vec<String>, segs: &mut Vec<Vec<String>>| {
        flush_tok(tok, seg);
        if !seg.is_empty() {
            segs.push(std::mem::take(seg));
        }
    };

    while let Some(ch) = chars.next() {
        if escaped {
            current_tok.push(ch);
            escaped = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current_tok.push(ch);
            }
            continue;
        }
        if in_double {
            match ch {
                '\\' => escaped = true,
                '"' => in_double = false,
                _ => current_tok.push(ch),
            }
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '\'' => in_single = true,
            '"' => in_double = true,
            ';' | '\n' | '|' | '&' => {
                if (ch == '|' || ch == '&') && chars.peek() == Some(&ch) {
                    chars.next();
                }
                flush_seg(&mut current_tok, &mut current_seg, &mut segments);
            }
            c if c.is_whitespace() => {
                flush_tok(&mut current_tok, &mut current_seg);
            }
            _ => current_tok.push(ch),
        }
    }
    flush_seg(&mut current_tok, &mut current_seg, &mut segments);

    for seg in segments {
        let mut idx = 0;
        // Skip leading env assignments or `env` / `command` wrappers.
        while idx < seg.len() {
            let tok = seg[idx].as_str();
            if tok == "env" || tok == "command" || tok == "nohup" || tok == "time" {
                idx += 1;
                continue;
            }
            if is_env_assignment(tok) {
                idx += 1;
                continue;
            }
            break;
        }
        if idx >= seg.len() {
            continue;
        }
        let exe = seg[idx].rsplit('/').next().unwrap_or("");
        if !exe.eq_ignore_ascii_case("sudo") {
            continue;
        }
        idx += 1;
        while idx < seg.len() {
            let tok = seg[idx].as_str();
            if tok == "--" {
                break;
            }
            if is_env_assignment(tok) {
                idx += 1;
                continue;
            }
            if !tok.starts_with('-') || tok == "-" {
                // Reached the subcommand name; remaining tokens belong to the subcommand.
                break;
            }
            if tok.starts_with("--") {
                let name = tok.split('=').next().unwrap_or(tok);
                if matches!(name, "--stdin" | "--askpass" | "--shell") {
                    return true;
                }
                if !tok.contains('=')
                    && matches!(
                        name,
                        "--user"
                            | "--group"
                            | "--prompt"
                            | "--chdir"
                            | "--host"
                            | "--close-from"
                            | "--role"
                            | "--type"
                            | "--command-timeout"
                            | "--other-user"
                            | "--chroot"
                    )
                {
                    idx += 2;
                    continue;
                }
                idx += 1;
                continue;
            }
            // Short option cluster (e.g. `-n`, `-S`, `-nS`, `-u`).
            let flags = &tok[1..];
            let mut takes_arg = false;
            let mut flag_chars = flags.chars().peekable();
            while let Some(f) = flag_chars.next() {
                if matches!(f, 'S' | 'A' | 's') {
                    return true;
                }
                if matches!(
                    f,
                    'u' | 'g' | 'p' | 'C' | 'D' | 'h' | 'r' | 't' | 'T' | 'U' | 'R'
                ) {
                    // If the option value is not attached to this cluster, it's the next token.
                    if flag_chars.peek().is_none() {
                        takes_arg = true;
                    }
                    break;
                }
            }
            idx += if takes_arg { 2 } else { 1 };
        }
    }
    false
}

fn is_env_assignment(tok: &str) -> bool {
    let Some((name, _)) = tok.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit())
}

static DELETE_FROM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bdelete\s+from\b").unwrap());

static CONTAINER_BACKENDS: &[&str] = &["docker", "singularity", "modal", "daytona"];

enum RuleMatcher {
    Regex(Regex),
    /// A check a regex cannot express, such as a shell lexer. It reads the
    /// raw command: collapsing newlines would change what the shell runs.
    Function(fn(&str) -> bool),
}

struct CommandPatternRule {
    matcher: RuleMatcher,
    key: &'static str,
    description: &'static str,
}

impl CommandPatternRule {
    fn new(pattern: &str, key: &'static str, description: &'static str) -> Self {
        Self {
            matcher: RuleMatcher::Regex(Regex::new(pattern).unwrap()),
            key,
            description,
        }
    }

    /// Regex rules match `collapsed` (newlines as spaces); function rules
    /// read `raw`.
    fn is_match(&self, raw: &str, collapsed: &str) -> bool {
        match &self.matcher {
            RuleMatcher::Regex(regex) => regex.is_match(collapsed),
            RuleMatcher::Function(matches) => matches(raw),
        }
    }
}

/// `bash <(curl ...)` runs a remote script; `a.sh <(curl ...)` names a file.
const SHELL_REMOTE_PROCESS_SUBSTITUTION: &str =
    r"(?is)(?:^|[^\w.-])(?:bash|sh|zsh|ksh|dash)\s+<\s*(?:<\s*)?\(\s*(?:curl|wget)\b";

static DANGEROUS_COMMAND_RULES: LazyLock<Vec<CommandPatternRule>> = LazyLock::new(|| {
    vec![
        CommandPatternRule::new(
            r"(?i)\brm\s+-[A-Za-z]*r",
            "recursive delete",
            "递归删除文件或目录",
        ),
        CommandPatternRule::new(
            r"(?i)\brm\s+--recursive\b",
            "recursive delete (long flag)",
            "递归删除文件或目录（长参数 --recursive）",
        ),
        CommandPatternRule::new(
            r"(?i)\bchmod\s+(?:-[A-Za-z]*R[A-Za-z]*\s+|--recursive\s+)?(?:777|666|o\+[rwx]*w|a\+[rwx]*w)\b",
            "world/other-writable permissions",
            "设置全局或其他用户可写权限（chmod）",
        ),
        CommandPatternRule::new(
            r"(?i)\bsystemctl\s+(?:-[^\s]+\s+)*(?:stop|restart|disable|mask)\b",
            "stop/restart system service",
            "停止/重启/禁用系统服务（systemctl）",
        ),
        CommandPatternRule::new(
            r"(?is)\bdd\s+.*(?:if=|of=)",
            "disk copy",
            "底层磁盘拷贝或写入操作（dd）",
        ),
        CommandPatternRule::new(
            r"(?i)\bdrop\s+(?:table|database)\b",
            "SQL DROP",
            "SQL 删除数据表或数据库（DROP）",
        ),
        CommandPatternRule::new(
            r"(?i)\btruncate\s+(?:table\s+)?\w",
            "SQL TRUNCATE",
            "SQL 清空数据表（TRUNCATE）",
        ),
        CommandPatternRule::new(
            r"(?i)\b(?:bash|sh|zsh|ksh)\s+-[^\s]*c(?:\s+|$)",
            "shell command via -c/-lc flag",
            "通过 Shell 的 -c/-lc 参数执行命令",
        ),
        CommandPatternRule {
            matcher: RuleMatcher::Function(pipe_shell::pipes_remote_content_to_shell),
            key: "pipe remote content to shell",
            description: "通过管道将远程内容直接交给 Shell 执行",
        },
        CommandPatternRule::new(
            SHELL_REMOTE_PROCESS_SUBSTITUTION,
            "execute remote script via process substitution",
            "通过进程替换执行远程脚本",
        ),
        CommandPatternRule {
            matcher: RuleMatcher::Function(pipe_shell::sources_remote_process_substitution),
            key: "execute remote script via process substitution",
            description: "通过进程替换执行远程脚本",
        },
        CommandPatternRule {
            matcher: RuleMatcher::Function(pipe_shell::runs_downloaded_script),
            key: "execute downloaded script",
            description: "执行同一命令中刚下载的脚本",
        },
        CommandPatternRule::new(
            r"(?is)\bgateway\s+run\b.*(?:--replace\b|&\s*disown\b|disown\b|&\s*$)",
            "unmanaged gateway process start",
            "网关进程应通过 systemctl 或系统服务管理器重启",
        ),
        CommandPatternRule::new(
            r"(?i)(?:>|>>)\s*/(?:private/)?(?:etc|usr|var|boot|bin)/",
            "overwrite system config",
            "重定向覆写系统目录配置或文件",
        ),
        CommandPatternRule::new(
            r"(?i)\|\s*tee\s+/(?:private/)?(?:etc|usr|var|boot|bin)/",
            "overwrite system file via tee",
            "通过 tee 覆写系统目录文件",
        ),
        CommandPatternRule::new(
            r##"(?i)(?:>|>>)\s*(?:"?\$HERMES_HOME/?|"?\$HOME/?|~/?)(?:\.hermes/)?(?:\.env|\.ssh/authorized_keys)"?"##,
            "overwrite project env/config via redirection",
            "通过重定向覆写敏感环境或密钥文件",
        ),
        CommandPatternRule::new(
            r#"(?i)\|\s*tee\s+(?:"?\$HERMES_HOME/?|"?\$HOME/?|~/?)?(?:\.hermes/)?(?:\.env(?:\.[\w-]+)?|\.ssh/authorized_keys|[\w./-]*config\.(?:ya?ml|json|toml))"#,
            "overwrite project env/config via tee",
            "通过 tee 覆写项目环境或配置文件",
        ),
        CommandPatternRule::new(
            r#"(?i)\b(?:cp|mv|install)\b.*\s(?:\.env(?:\.[\w-]+)?|/[\w./-]+/\.env(?:\.[\w-]+)?|[\w./-]*config\.(?:ya?ml|json|toml))\s*$"#,
            "overwrite project env/config file",
            "覆写项目环境或配置文件",
        ),
        CommandPatternRule::new(
            r"(?i)\bdocker\s+(?:compose\s+)?(?:restart|stop|kill|down)\b",
            "docker restart/stop/kill (container lifecycle)",
            "重启/停止/终止 Docker 容器",
        ),
        CommandPatternRule::new(
            r"(?i)\bdocker\s+(?:rm|rmi|system\s+prune)\b",
            "docker destructive operation",
            "Docker 破坏性清理或删除操作",
        ),
        CommandPatternRule::new(
            r"(?i)\bgit\s+reset\s+--hard\b",
            "git reset --hard (destroys uncommitted changes)",
            "git reset --hard（会丢弃未提交的更改）",
        ),
        CommandPatternRule::new(
            r"(?is)\bgit\s+push\s+.*--force\b",
            "git force push (rewrites remote history)",
            "git 强制推送（会改写远程提交历史）",
        ),
        CommandPatternRule::new(
            r"(?i)\bgit\s+push\s+-f\b",
            "git force push short flag (rewrites remote history)",
            "git 强制推送 -f（会改写远程提交历史）",
        ),
        CommandPatternRule::new(
            r"(?i)\bgit\s+clean\s+-[^\n]*f",
            "git clean with force (deletes untracked files)",
            "git clean 强制清理（会删除未跟踪文件）",
        ),
        CommandPatternRule::new(
            r"(?i)\bfind\b.*-exec(?:dir)?\s+(?:/(?:usr/)?bin/)?rm\b",
            "find -exec/-execdir rm",
            "通过 find -exec/-execdir 批量删除文件",
        ),
        CommandPatternRule::new(
            r"(?i)\bfind\b.*\s-delete\b",
            "find -delete",
            "通过 find -delete 批量删除文件",
        ),
        CommandPatternRule::new(
            r"(?i)\bkillall\s+(?:-[A-Za-z]*9|-[A-Za-z]*KILL|-[A-Za-z]*SIGKILL|-s\s+(?:9|KILL)|-r\b)",
            "force kill processes (killall)",
            "使用 killall 强制终止进程",
        ),
        CommandPatternRule::new(
            r"(?i)\bkill\s+-9\b",
            "force kill processes",
            "使用 kill -9 强制终止进程",
        ),
        CommandPatternRule {
            matcher: RuleMatcher::Function(sudo_has_privilege_flag),
            key: "sudo with privilege flag (stdin/askpass/shell/list)",
            description: "带特权参数的 sudo 命令（stdin/askpass/shell/list）",
        },
    ]
});

static SESSION_YOLO: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));
static SESSION_APPROVED: LazyLock<Mutex<HashMap<String, HashSet<String>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static PERMANENT_APPROVED: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));
type GatewayNotifyCallback = Arc<dyn Fn(GatewayApprovalRequest) + Send + Sync + 'static>;
type ApprovalObserverCallback = Arc<dyn Fn(ApprovalHookEvent) + Send + Sync + 'static>;
static GATEWAY_QUEUES: LazyLock<Mutex<HashMap<String, VecDeque<Arc<GatewayApprovalEntry>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static GATEWAY_NOTIFY_CBS: LazyLock<Mutex<HashMap<String, GatewayNotifyCallback>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static APPROVAL_OBSERVERS: LazyLock<Mutex<HashMap<u64, ApprovalObserverCallback>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_APPROVAL_OBSERVER_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_GATEWAY_REQUEST_ID: AtomicU64 = AtomicU64::new(1);
