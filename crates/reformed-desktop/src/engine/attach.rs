//! Attaching the desktop window to an existing persistent local gateway without taking
//! process ownership of it.
//!
//! Unlike [`super::Supervisor`], [`AttachLoop`] never spawns a child process and never
//! terminates the gateway when the desktop window closes. It reuses the same [`Policy`]
//! backoff and [`Clock`] abstraction, resolves a fresh one-use ticket (or endpoint) on each
//! connect or reconnect, and refuses any non-loopback address fail-closed.

use hermes_core::sync::MutexExt;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::supervisor::{Clock, Decision, Event, Policy, SystemClock};
use crate::client;

/// Whether the desktop window owns the gateway process or attaches to a shared persistent one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayOwnership {
    /// Private child process spawned by the desktop supervisor and stopped on exit.
    OwnedEphemeral,
    /// Pre-existing persistent gateway; the desktop never stops it on exit.
    SharedPersistent,
}

/// A resolved endpoint for one connection attempt to a shared persistent gateway.
pub struct SharedTarget {
    pub addr: SocketAddr,
    pub token: client::Token,
    pub instance_id: Option<String>,
}

/// Resolves a loopback address and credential (such as a freshly minted one-use ticket) for
/// attaching or reattaching to a shared persistent gateway.
pub trait SharedProvider: Send + Sync + 'static {
    fn resolve(&self) -> Result<SharedTarget, String>;

    /// Only a provider tied to a local profile can retain a detached session.
    fn profile_home(&self) -> Option<&std::path::Path> {
        None
    }
}

/// Observable state of an [`AttachLoop`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachState {
    Starting,
    Ready {
        addr: SocketAddr,
        run: u64,
        instance_id: Option<String>,
    },
    Reconnecting {
        retry_in: Duration,
        reason: String,
    },
    Stopped {
        reason: String,
    },
}

/// Callback invoked whenever [`AttachLoop`] transitions state or hands over a fresh target.
pub type OnAttachChange = Arc<dyn Fn(&AttachState, Option<SharedTarget>) + Send + Sync>;

struct Shared {
    state: Mutex<AttachState>,
    on_change: OnAttachChange,
}

impl Shared {
    fn set(&self, state: AttachState, target: Option<SharedTarget>) {
        *self.state.lock_or_recover() = state.clone();
        (self.on_change)(&state, target);
    }
}

/// Keeps the desktop attached to a shared persistent gateway until dropped. Dropping this
/// handle closes only the desktop's own reconnect loop; it never terminates the gateway.
pub struct AttachLoop {
    events: Sender<Event>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl AttachLoop {
    pub fn start(provider: Arc<dyn SharedProvider>, on_change: OnAttachChange) -> Self {
        Self::start_with_clock(provider, Arc::new(SystemClock(Instant::now())), on_change)
    }

    pub fn start_with_clock(
        provider: Arc<dyn SharedProvider>,
        clock: Arc<dyn Clock>,
        on_change: OnAttachChange,
    ) -> Self {
        let (events, inbox) = channel();
        let shared = Arc::new(Shared {
            state: Mutex::new(AttachState::Starting),
            on_change,
        });
        let thread = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("desktop-attach".into())
                .spawn(move || run_loop(&*provider, &*clock, &inbox, &shared))
                .expect("the desktop attach thread starts")
        };
        Self {
            events,
            shared,
            thread: Some(thread),
        }
    }

    pub fn state(&self) -> AttachState {
        self.shared.state.lock_or_recover().clone()
    }

    pub fn lost_notifier(&self) -> Arc<dyn Fn(u64) + Send + Sync> {
        let events = self.events.clone();
        Arc::new(move |run| {
            let _ = events.send(Event::Lost(run));
        })
    }
}

impl Drop for AttachLoop {
    fn drop(&mut self) {
        let _ = self.events.send(Event::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run_loop(
    provider: &dyn SharedProvider,
    clock: &dyn Clock,
    inbox: &Receiver<Event>,
    shared: &Shared,
) {
    let mut policy = Policy::default();
    for run in 1u64.. {
        shared.set(AttachState::Starting, None);
        let began = clock.now();
        let reason = match provider.resolve() {
            Ok(target) if !target.addr.ip().is_loopback() => {
                shared.set(
                    AttachState::Stopped {
                        reason: "已拒绝非本机回环地址的共享网关。".to_owned(),
                    },
                    None,
                );
                return;
            }
            Ok(target) => {
                let state = AttachState::Ready {
                    addr: target.addr,
                    run,
                    instance_id: target.instance_id.clone(),
                };
                shared.set(state, Some(target));
                loop {
                    match inbox.recv() {
                        Ok(Event::Stop) | Err(_) => {
                            shared.set(
                                AttachState::Stopped {
                                    reason: "已断开与共享网关的连接。".to_owned(),
                                },
                                None,
                            );
                            return;
                        }
                        Ok(Event::Lost(lost_run)) if lost_run == run => {
                            break "与共享网关的连接已中断".to_owned();
                        }
                        Ok(_) => {}
                    }
                }
            }
            Err(err) => {
                if let Some(perm) = err.strip_prefix("permanent: ") {
                    shared.set(
                        AttachState::Stopped {
                            reason: perm.to_owned(),
                        },
                        None,
                    );
                    return;
                }
                err
            }
        };
        match policy.after_exit(clock.now().saturating_sub(began)) {
            Decision::GiveUp { failures } => {
                shared.set(
                    AttachState::Stopped {
                        reason: format!(
                            "尝试重连共享网关 {failures} 次后仍未成功。最近原因：{reason}。"
                        ),
                    },
                    None,
                );
                return;
            }
            Decision::Retry(retry_in) => {
                shared.set(AttachState::Reconnecting { retry_in, reason }, None);
                if matches!(clock.wait(inbox, retry_in), Some(Event::Stop)) {
                    shared.set(
                        AttachState::Stopped {
                            reason: "已断开与共享网关的连接。".to_owned(),
                        },
                        None,
                    );
                    return;
                }
            }
        }
    }
}

/// Parses a loopback `http://127.0.0.1:PORT` or `http://[::1]:PORT` origin from the local
/// gateway control socket, refusing non-loopback hosts or malformed URLs.
pub fn parse_loopback_origin(origin: &str) -> Result<SocketAddr, String> {
    let url = url::Url::parse(origin).map_err(|_| "网关 api_origin 格式无效".to_owned())?;
    if !matches!(url.scheme(), "http" | "ws") {
        return Err("不支持的网关 api_origin 协议".to_owned());
    }
    let port = url
        .port()
        .ok_or_else(|| "网关 api_origin 缺少端口".to_owned())?;
    let host = url
        .host()
        .ok_or_else(|| "网关 api_origin 缺少主机名".to_owned())?;
    let ip = match host {
        url::Host::Ipv4(v4) if v4.is_loopback() => std::net::IpAddr::V4(v4),
        url::Host::Ipv6(v6) if v6.is_loopback() => std::net::IpAddr::V6(v6),
        url::Host::Domain(d) if d.eq_ignore_ascii_case("localhost") => {
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
        }
        _ => return Err("已拒绝非回环地址的网关 api_origin".to_owned()),
    };
    Ok(SocketAddr::new(ip, port))
}

/// Extracts the loopback address, instance and profile from a local identify reply.
pub fn parse_status_reply(reply: &Value) -> Result<(SocketAddr, String, String), String> {
    if reply.get("ok").and_then(Value::as_bool) != Some(true) {
        let err = reply
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("网关拒绝了状态查询");
        return Err(err.to_owned());
    }
    let result = reply
        .get("result")
        .ok_or_else(|| "网关状态响应缺少 result 字段".to_owned())?;
    if result.get("state").and_then(Value::as_str) != Some("ready") {
        let state = result
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        return Err(format!("共享网关尚未就绪（当前状态：{state}）"));
    }
    let origin = result
        .get("api_origin")
        .and_then(Value::as_str)
        .ok_or_else(|| "网关状态响应缺少 api_origin 字段".to_owned())?;
    let instance_id = result
        .get("instance_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "网关状态响应缺少 instance_id 字段".to_owned())?;
    let profile_id = result
        .get("hermes_home")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "网关状态响应缺少 hermes_home 字段".to_owned())?;
    let addr = parse_loopback_origin(origin)?;
    Ok((addr, instance_id.to_owned(), profile_id.to_owned()))
}

/// Extracts a validated one-use [`client::Token`] from a `session-ticket` control reply.
pub fn parse_ticket_reply(reply: &Value) -> Result<client::Token, String> {
    if reply.get("ok").and_then(Value::as_bool) != Some(true) {
        let err = reply
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("网关拒绝签发会话票据");
        return Err(err.to_owned());
    }
    let ticket = reply
        .get("result")
        .and_then(|r| r.get("ticket"))
        .and_then(Value::as_str)
        .ok_or_else(|| "网关响应缺少 ticket 字段".to_owned())?;
    client::Token::ticket(ticket.to_owned()).map_err(|e| e.to_string())
}

/// Discovers a running persistent `reformed gateway run` instance for `home` over its
/// authenticated Unix socket or Windows named pipe and mints a fresh
/// one-use interactive ticket for each connection.
pub struct LocalSocketProvider {
    home: PathBuf,
}

impl LocalSocketProvider {
    pub fn new(home: PathBuf) -> Self {
        Self { home }
    }
}

impl SharedProvider for LocalSocketProvider {
    fn profile_home(&self) -> Option<&std::path::Path> {
        Some(&self.home)
    }

    #[cfg(unix)]
    fn resolve(&self) -> Result<SharedTarget, String> {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        use std::os::unix::net::UnixStream;

        const CONTROL_TIMEOUT: Duration = Duration::from_secs(2);
        const MAX_LINE: u64 = 64 << 10;

        let canonical_home = std::fs::canonicalize(&self.home)
            .map_err(|e| format!("无法解析配置目录 {}：{e}", self.home.display()))?;
        let home_meta = std::fs::symlink_metadata(&canonical_home)
            .map_err(|e| format!("无法检查配置目录 {}：{e}", canonical_home.display()))?;
        if !home_meta.is_dir() {
            return Err(format!(
                "permanent: 配置路径 {} 不是目录",
                canonical_home.display()
            ));
        }
        // SAFETY: getuid has no preconditions.
        // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
        let uid = unsafe { libc::getuid() };
        if home_meta.uid() != uid || (home_meta.mode() & 0o022) != 0 {
            return Err("permanent: 已拒绝其他用户可写的配置目录中的共享网关".to_owned());
        }
        let sock_path = canonical_home.join("gateway.sock");
        let sock_meta = std::fs::symlink_metadata(&sock_path)
            .map_err(|_| "未找到运行中的本地网关控制套接字 gateway.sock".to_owned())?;
        if sock_meta.file_type().is_symlink() || !sock_meta.file_type().is_socket() {
            return Err("permanent: gateway.sock 不是有效的本地 Unix 套接字".to_owned());
        }
        if sock_meta.uid() != uid || (sock_meta.mode() & 0o077) != 0 {
            return Err("permanent: 已拒绝非当前用户独占的共享网关套接字".to_owned());
        }

        let query = |payload: &Value| -> Result<Value, String> {
            let mut stream = UnixStream::connect(&sock_path)
                .map_err(|e| format!("无法连接 gateway.sock：{e}"))?;
            let _ = stream.set_read_timeout(Some(CONTROL_TIMEOUT));
            let _ = stream.set_write_timeout(Some(CONTROL_TIMEOUT));
            let mut line = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
            line.push(b'\n');
            stream
                .write_all(&line)
                .map_err(|e| format!("发送控制请求失败：{e}"))?;
            let mut raw = String::new();
            BufReader::new(stream.take(MAX_LINE))
                .read_line(&mut raw)
                .map_err(|e| format!("读取控制响应失败：{e}"))?;
            serde_json::from_str(&raw).map_err(|_| "网关控制套接字响应格式无效".to_owned())
        };

        resolve_local(&canonical_home, query)
    }

    #[cfg(windows)]
    fn resolve(&self) -> Result<SharedTarget, String> {
        use hermes_config::owner_only::local_pipe;
        let home = local_pipe::canonical_home(&self.home)
            .map_err(|e| format!("无法解析本地网关配置目录：{e}"))?;
        resolve_local(&home, |payload| {
            let request = format!("{payload}\n");
            let reply = local_pipe::exchange(&home, request.as_bytes(), Duration::from_secs(2))
                .map_err(|e| format!("无法连接本地网关：{e}"))?;
            let value: Value = serde_json::from_slice(&reply.line)
                .map_err(|_| "网关控制响应格式无效".to_owned())?;
            if payload["verb"] == "identify" && value["result"]["pid"] != reply.server.pid {
                return Err("permanent: 网关进程身份校验不匹配".to_owned());
            }
            Ok(value)
        })
    }

    #[cfg(not(any(unix, windows)))]
    fn resolve(&self) -> Result<SharedTarget, String> {
        let _ = &self.home;
        Err("permanent: 本地网关发现仅支持 Unix 或 Windows 平台".to_owned())
    }
}

#[cfg(any(unix, windows))]
fn resolve_local(
    canonical_home: &std::path::Path,
    query: impl Fn(&Value) -> Result<Value, String>,
) -> Result<SharedTarget, String> {
    let status = query(&serde_json::json!({
        "protocol": 1,
        "id": 1,
        "verb": "identify",
        "params": {}
    }))?;
    let (addr, instance_id, profile_id) = parse_status_reply(&status)?;
    if status["protocol"] != 1
        || status["id"] != 1
        || status["result"]["runtime_protocol"] != 1
        || std::path::Path::new(&profile_id) != canonical_home
    {
        return Err("permanent: 网关与当前配置目录或协议版本不匹配".to_owned());
    }
    let ticket_reply = query(&serde_json::json!({
        "protocol": 1,
        "verb": "session-ticket",
        "id": 2,
        "params": {
            "profile_id": profile_id,
            "instance_id": instance_id,
            "purpose": "interactive",
            "scope": "profile"
        }
    }))?;
    let token = parse_ticket_reply(&ticket_reply)?;
    if ticket_reply["protocol"] != 1
        || ticket_reply["id"] != 2
        || ticket_reply["result"]["runtime_protocol"] != 1
        || ticket_reply["result"]["profile_id"] != profile_id
        || ticket_reply["result"]["instance_id"] != instance_id
    {
        return Err("网关会话票据与当前配置目录或实例不匹配".to_owned());
    }
    Ok(SharedTarget {
        addr,
        token,
        instance_id: Some(instance_id),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token::Token;
    use std::net::{IpAddr, Ipv4Addr};

    #[cfg(any(unix, windows))]
    #[test]
    fn discovery_rejects_wrong_profiles_and_crossed_tickets() {
        let home = std::path::Path::new("a");
        for case in ["home", "protocol", "instance", "profile", "id"] {
            let result = resolve_local(home, |request| {
                if request["verb"] == "identify" {
                    return Ok(serde_json::json!({
                        "protocol": 1, "ok": true, "id": 1,
                        "result": {
                            "runtime_protocol": if case == "protocol" { 2 } else { 1 },
                            "state": "ready", "api_origin": "http://127.0.0.1:9191",
                            "instance_id": "ours",
                            "hermes_home": if case == "home" { "b" } else { "a" }
                        }
                    }));
                }
                assert!(!matches!(case, "home" | "protocol"));
                Ok(serde_json::json!({
                    "protocol": 1, "ok": true, "id": if case == "id" { 1 } else { 2 },
                    "result": {
                        "runtime_protocol": 1, "ticket": "t".repeat(40),
                        "profile_id": if case == "profile" { "b" } else { "a" },
                        "instance_id": if case == "instance" { "theirs" } else { "ours" }
                    }
                }))
            });
            assert!(result.is_err(), "{case}");
        }
    }

    struct StaticLoopback;
    impl SharedProvider for StaticLoopback {
        fn resolve(&self) -> Result<SharedTarget, String> {
            Ok(SharedTarget {
                addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9119),
                token: Token::ticket("a".repeat(40)).expect("ticket"),
                instance_id: Some("inst-stale".to_owned()),
            })
        }
    }

    #[test]
    fn stale_connection_lost_event_is_ignored_while_ready() {
        let handle = AttachLoop::start(Arc::new(StaticLoopback), Arc::new(|_, _| {}));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !matches!(handle.state(), AttachState::Ready { .. }) {
            assert!(std::time::Instant::now() < deadline, "never became ready");
            std::thread::sleep(Duration::from_millis(5));
        }
        handle.lost_notifier()(999);
        std::thread::sleep(Duration::from_millis(20));
        assert!(matches!(handle.state(), AttachState::Ready { run: 1, .. }));
    }
}
