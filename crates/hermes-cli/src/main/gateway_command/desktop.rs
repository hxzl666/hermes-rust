/// `reformed gateway ensure`: print the verdict for the home's local desktop runtime, starting a
/// detached `gateway run` when none answers, and exit with upstream's code for it.
fn run_gateway_ensure(timeout: &str) -> ExitCode {
    const INVALID: &str =
        r#"{"endpoint":null,"reason_code":"invalid_invocation","state":"inaccessible"}"#;
    let timeout = timeout
        .trim()
        .parse::<f64>()
        .ok()
        .and_then(|seconds| std::time::Duration::try_from_secs_f64(seconds).ok());
    let (line, code) = match timeout {
        Some(timeout) => ensure_verdict(timeout),
        None => (INVALID.to_string(), 2),
    };
    println!("{line}");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    // Return through the runtime thread so it can finish cleanup on every verdict.
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

// The ensure process exits immediately after printing its verdict. Do not let
// its detached child retain the caller's original pipes alongside its NUL
// streams. Otherwise a caller collecting stdout waits until the gateway exits.
#[cfg(windows)]
fn detach_ensure_streams() -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    stop_inheriting([
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ])
}

#[cfg(windows)]
fn stop_inheriting(streams: [std::os::windows::io::RawHandle; 3]) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::{
        SetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    };

    for handle in streams {
        // A process started without a standard stream has none to detach.
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            continue;
        }
        // SAFETY: the system validates the handle. This only clears
        // inheritance for future children of this short-lived CLI process.
        // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(any(unix, windows))]
fn ensure_verdict(timeout: std::time::Duration) -> (String, i32) {
    #[cfg(windows)]
    let detached = detach_ensure_streams();
    #[cfg(unix)]
    let detached = Ok(());
    ensure_verdict_after(detached, timeout)
}

// Start nothing when the streams could not be detached: the caller would wait on the child.
#[cfg(any(unix, windows))]
fn ensure_verdict_after(
    detached: std::io::Result<()>,
    timeout: std::time::Duration,
) -> (String, i32) {
    if let Err(e) = detached {
        return (
            serde_json::json!({
                "client_code_sha": null, "detail": e.to_string(), "endpoint": null,
                "reason_code": "runtime_start_failed", "state": "inaccessible"
            })
            .to_string(),
            7,
        );
    }
    let home = hermes_config::hermes_home();
    let mut command = std::process::Command::new(
        std::env::current_exe().unwrap_or_else(|_| PathBuf::from("reformed")),
    );
    command
        .args(["gateway", "run", "--quiet"])
        .env("HERMES_HOME", &home);
    let verdict = hermes_desktop_gateway::local::ensure(&home, timeout, command);
    (verdict.to_json(), verdict.exit_code())
}

#[cfg(not(any(unix, windows)))]
fn ensure_verdict(_timeout: std::time::Duration) -> (String, i32) {
    (
        r#"{"client_code_sha":null,"detail":"the local desktop gateway requires Unix or Windows","endpoint":null,"reason_code":"unsupported_platform","state":"inaccessible"}"#.to_string(),
        7,
    )
}

/// Claim the profile before removing stale metadata. A Unix home with a
/// socket path too long to serve can still run without desktop control, as can
/// a Windows home that can never have a control pipe. A pipe name that is
/// already held, by anyone, refuses the run.
#[cfg(any(unix, windows))]
fn claim_desktop_runtime(
    home: &Path,
) -> Result<Option<hermes_desktop_gateway::local::LocalRuntime>, AgentError> {
    #[cfg(unix)]
    if !hermes_desktop_gateway::local::control_socket_fits(home) {
        eprintln!(
            "桌面本地模式已关闭：{} 下的控制 socket 路径对 Unix socket 来说太长。",
            home.display()
        );
        return Ok(None);
    }
    #[cfg(windows)]
    if let Some(e) = no_control_pipe(home) {
        eprintln!("桌面本地模式已关闭：{e}。");
        return Ok(None);
    }
    let claim = hermes_desktop_gateway::local::claim(home)
        .map_err(|e| AgentError::Config(format!("Desktop local runtime: {e}")))?;
    #[cfg(unix)]
    if claim.is_none() {
        eprintln!(
            "桌面本地模式已关闭：{}/gateway.lock 无法安全使用。",
            home.display()
        );
    }
    Ok(claim)
}

/// Why this home can never have a control pipe: a share, a mapped drive or a
/// volume without file permissions and hard links. A held or unverified pipe
/// is no such reason.
#[cfg(windows)]
fn no_control_pipe(home: &Path) -> Option<std::io::Error> {
    use std::io::ErrorKind::{PermissionDenied, Unsupported};
    hermes_config::owner_only::local_pipe::canonical_home(home)
        .err()
        .filter(|e| matches!(e.kind(), PermissionDenied | Unsupported))
}

/// Say that a gateway on such a home, running without local mode, cannot be
/// reached from here.
#[cfg(windows)]
fn unattachable(home: &Path, action: &str) -> bool {
    no_control_pipe(home)
        .inspect(|e| {
            println!("网关 {action}：此配置档没有可供桌面连接的网关（{e}）。")
        })
        .is_some()
}

#[cfg(windows)]
fn windows_gateway_status(home: &Path) -> Result<(), AgentError> {
    if unattachable(home, "status") {
        return Ok(());
    }
    match hermes_desktop_gateway::local::running_pid(home)? {
        Some(pid) => println!("网关状态：运行中（PID {pid}）"),
        None => println!("网关状态：未运行"),
    }
    Ok(())
}

#[cfg(windows)]
async fn stop_windows_gateway(home: &Path) -> Result<(), AgentError> {
    if unattachable(home, "stop") {
        return Ok(());
    }
    match hermes_desktop_gateway::local::request_shutdown(home).await? {
        Some(pid) => println!("已停止网关 PID {pid}。"),
        None => println!("网关停止：此配置档没有正在运行的网关。"),
    }
    Ok(())
}

#[cfg(any(unix, windows))]
async fn handle_desktop_runtime_serve_result<E: std::fmt::Display>(
    result: Result<(), E>,
    pid_path: &Path,
) -> Result<(), AgentError> {
    if let Err(e) = result {
        let _ = tokio::fs::remove_file(pid_path).await;
        return Err(AgentError::Config(format!("Desktop local runtime: {e}")));
    }
    Ok(())
}
