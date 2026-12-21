//! Desktop GUI official parity + full zh-CN localization verification suite.
//!
//! Covers:
//! 1. Automated source sweep proving no obvious English UI labels remain in non-test desktop source.
//! 2. Navigation (Home / Terminal / Proposals / Settings / About), Settings cards, honest
//!    unavailable states for official features not backed by Rust desktop gateway, and on-demand
//!    provider onboarding reopen/dismiss.
//! 3. Tool activity (`tool.start` / `tool.complete`), Stop generation (`session.interrupt`),
//!    Copy latest reply, Retry last prompt, New session (`session.create`), and History drawer
//!    (`session.list` / `session.resume`).
//! 4. Embedded terminal screen wired end-to-end via `terminal.open/write/read_since/detach/close`
//!    and honest unsupported notice on RPC code 5010.

#[allow(dead_code)]
#[path = "support/chat_helpers.rs"]
mod chat_helpers;
#[allow(dead_code)]
#[path = "support/fake.rs"]
mod fake;

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chat_helpers::{ready_with_epoch, rpc_error, rpc_reply, token, wait_until};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use fake::{Behaviour, Fake, Log, Ws};
use futures::{SinkExt, StreamExt};
use reformed_desktop::app::{
    apply_session_list_outcome, apply_terminal_outcome, parse_session_list_response, DesktopApp,
    SessionListRpcOutcome, TerminalOpenResult, TerminalRpcError, TerminalRpcOutcome,
};
use reformed_desktop::bridge::{Bridge, Status, MAX_NOTIFICATIONS};
use reformed_desktop::chat::{
    ChatMessage, ChatSnapshot, MessageStatus, Role, SessionLifecycle, SubmitState,
};
use reformed_desktop::client::{Client, Options};
use reformed_desktop::engine::GatewayOwnership;
use reformed_desktop::terminal_pane::TerminalPaneState;
use reformed_desktop::ui::{self, AppState, Screen, SessionListState, UiAction};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

fn collect_non_test_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read src dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == "tests") {
                continue;
            }
            collect_non_test_rs_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name == "tests.rs" || name.ends_with("_tests.rs") {
                continue;
            }
            out.push(path);
        }
    }
}

fn extract_quoted_literals(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            i += 1;
            let mut s = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    s.push(bytes[i] as char);
                    s.push(bytes[i + 1] as char);
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                let ch = line[i..].chars().next().unwrap();
                s.push(ch);
                i += ch.len_utf8();
            }
            out.push(s);
        } else {
            let ch = line[i..].chars().next().unwrap();
            i += ch.len_utf8();
        }
    }
    out
}

fn has_ascii_word(s: &str) -> bool {
    let mut run = 0usize;
    for ch in s.chars() {
        if ch.is_ascii_alphabetic() {
            run += 1;
            if run >= 2 {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

#[test]
fn non_test_desktop_source_has_no_unexempted_english_ui_strings() {
    let src_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_non_test_rs_files(&src_root, &mut files);
    files.sort();
    assert!(!files.is_empty(), "expected non-test desktop source files");

    let ui_markers = [
        "ui.button(",
        "ui.label(",
        "ui.heading(",
        "Button::new(",
        "RichText::new(",
        ".hint_text(",
        ".on_hover_text(",
        ".on_disabled_hover_text(",
        "styled_btn(",
        "styled_button(",
        "nav_button(",
        "pill_button(",
        "settings_card(",
        "#[error(",
    ];
    // Explicitly justified non-UI / placeholder / brand exemptions:
    let allowed_literals = [
        "{message}",
        "{feature} — {reason}",
        "CARGO_PKG_VERSION",
        "CARGO_PKG_LICENSE",
        "CARGO_PKG_REPOSITORY",
        "OpenAI",
        "Anthropic",
        "OpenRouter",
    ];

    let mut violations = Vec::new();
    for path in files {
        let rel = path.strip_prefix(&src_root).unwrap().display().to_string();
        let content = std::fs::read_to_string(&path).expect("read source file");
        let mut in_cfg_test = false;
        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("#[cfg(test)]") {
                in_cfg_test = true;
            }
            if in_cfg_test || trimmed.starts_with("//") {
                continue;
            }
            if !ui_markers.iter().any(|m| trimmed.contains(m)) {
                continue;
            }
            for lit in extract_quoted_literals(trimmed) {
                if allowed_literals.contains(&lit.as_str()) {
                    continue;
                }
                if has_ascii_word(&lit) && !has_cjk(&lit) {
                    violations.push(format!("{rel}:{}: {lit:?}", idx + 1));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "found unexempted English UI literals in non-test desktop source:\n{}",
        violations.join("\n")
    );
}

#[test]
fn settings_screen_renders_honest_unavailable_states_and_reopens_onboarding() {
    let mut state = AppState::default();
    state.gateway_ownership = Some(GatewayOwnership::SharedPersistent);
    state.engine_status = Some(Status::Connected {
        run: 1,
        version: "0.22.0".into(),
    });
    let mut harness = Harness::builder()
        .allow_missing_glyphs()
        .build_ui_state(ui::show, state);
    harness.run();

    harness.get_by_label("设置").click();
    harness.run();
    assert_eq!(harness.state().screen, Screen::Settings);
    harness.get_by_label("桌面端设置");
    harness.get_by_label("外观与字体");
    harness.get_by_label("模型与服务商");
    harness.get_by_label("引擎与网关连接");
    harness.get_by_label("连接模式：共享持久化网关（关闭窗口后保持运行）");
    harness.get_by_label("官方扩展能力支持状态");
    assert!(harness
        .query_by_label_contains("桌面插件中心（desktop-plugins）")
        .is_some());
    assert!(harness
        .query_by_label_contains("桌面应用自动更新")
        .is_some());

    // Reopening onboarding from Settings shows modal with Cancel button.
    harness.get_by_label("配置模型服务商与凭据").click();
    harness.run();
    assert!(harness.state().onboarding.is_active());
    harness.get_by_label("配置模型服务商");
    harness.get_by_label("取消").click();
    harness.run();
    assert!(!harness.state().onboarding.is_active());
}

#[test]
fn home_renders_tool_cards_stop_button_copy_and_retry_actions() {
    let mut state = AppState::default();
    state.chat = Some(ChatSnapshot {
        lifecycle: SessionLifecycle::Ready {
            run: 1,
            session_id: "sess-ui-123456".into(),
            epoch: "ep-1".into(),
        },
        submit: SubmitState::Streaming {
            op_id: "op-1".into(),
            run: 1,
            session_id: "sess-ui-123456".into(),
            epoch: "ep-1".into(),
            prompt: "检查仓库状态".into(),
            admission_id: Some("adm-1".into()),
        },
        transcript: vec![
            ChatMessage {
                id: "u1".into(),
                role: Role::User,
                content: "检查仓库状态".into(),
                status: MessageStatus::Complete,
            },
            ChatMessage {
                id: "tool-1".into(),
                role: Role::Tool,
                content: "git_status：clean".into(),
                status: MessageStatus::Complete,
            },
            ChatMessage {
                id: "a1".into(),
                role: Role::Assistant,
                content: "仓库工作区干净。".into(),
                status: MessageStatus::Complete,
            },
        ],
        last_seq: 3,
        last_error: None,
        confirmed_seq: 1,
        confirmed_prompt: Some("检查仓库状态".into()),
        defaults: Default::default(),
    });

    let mut harness = Harness::builder()
        .allow_missing_glyphs()
        .build_ui_state(ui::show, state);
    harness.run();

    harness.get_by_label("工具：git_status：clean");
    harness.get_by_label("停止生成").click();
    harness.run();
    assert_eq!(
        harness.state_mut().take_actions(),
        vec![UiAction::InterruptTurn]
    );

    harness.get_by_label("复制最新回复").click();
    harness.run();
    assert_eq!(
        harness.state().copy_notice.as_deref(),
        Some("已复制最新回复")
    );

    // When idle, Retry and New session emit Submit and NewSession actions.
    harness.state_mut().chat.as_mut().unwrap().submit = SubmitState::Idle;
    harness.run();
    harness.get_by_label("重试上一条").click();
    harness.run();
    assert_eq!(
        harness.state_mut().take_actions(),
        vec![UiAction::Submit("检查仓库状态".into())]
    );
    harness.get_by_label("新建会话").click();
    harness.run();
    assert_eq!(
        harness.state_mut().take_actions(),
        vec![UiAction::NewSession]
    );
}

#[test]
fn stale_session_list_and_terminal_outcomes_are_ignored() {
    let mut sessions = SessionListState {
        busy: true,
        ..SessionListState::default()
    };
    let parsed = parse_session_list_response(json!({
        "sessions": [{
            "id": "s-old",
            "title": "过往会话",
            "preview": "你好",
            "message_count": 4,
            "source": "gui"
        }]
    }))
    .unwrap();
    assert!(!apply_session_list_outcome(
        &mut sessions,
        2,
        SessionListRpcOutcome {
            req_seq: 1,
            result: Ok(parsed.clone()),
        },
    ));
    assert!(sessions.busy);
    assert!(apply_session_list_outcome(
        &mut sessions,
        2,
        SessionListRpcOutcome {
            req_seq: 2,
            result: Ok(parsed),
        },
    ));
    assert!(!sessions.busy);
    assert_eq!(sessions.items.len(), 1);
    assert_eq!(sessions.items[0].id, "s-old");

    let mut term = TerminalPaneState::default();
    term.busy = true;
    assert!(!apply_terminal_outcome(
        &mut term,
        3,
        TerminalRpcOutcome::Opened {
            req_seq: 2,
            result: Ok(TerminalOpenResult {
                pty_id: "pty-stale".into(),
                attachment_generation: 1,
                initial_output: String::new(),
                next_seq: 0,
                truncated: false,
            }),
        },
    ));
    assert!(term.pty_id.is_none());
    assert!(apply_terminal_outcome(
        &mut term,
        3,
        TerminalRpcOutcome::Opened {
            req_seq: 3,
            result: Err(TerminalRpcError::Unsupported("当前平台暂不支持 PTY".into())),
        },
    ));
    assert_eq!(
        term.unsupported_reason.as_deref(),
        Some("当前平台暂不支持 PTY")
    );
}

fn parity_rpc_script(
    mut ws: Ws,
    log: Log,
    _conn_num: usize,
) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(async move {
        ws.send(ready_with_epoch("ep-parity")).await.unwrap();
        let mut create_count = 0usize;
        let mut read_count = 0usize;
        while let Some(Ok(Message::Text(text))) = ws.next().await {
            let req: Value = serde_json::from_str(text.as_str()).unwrap();
            let id = &req["id"];
            let method = req["method"].as_str().unwrap();
            log.push(method.to_owned());
            match method {
                "session.create" => {
                    create_count += 1;
                    let sid = format!("sess-{create_count}");
                    ws.send(rpc_reply(id, json!({ "session_id": sid })))
                        .await
                        .unwrap();
                }
                "session.list" => {
                    ws.send(rpc_reply(
                        id,
                        json!({
                            "sessions": [{
                                "id": "sess-saved-99",
                                "title": "旧对话标题",
                                "preview": "历史预览",
                                "message_count": 2,
                                "source": "gui"
                            }],
                            "next_offset": null
                        }),
                    ))
                    .await
                    .unwrap();
                }
                "session.resume" => {
                    ws.send(rpc_reply(
                        id,
                        json!({
                            "session_id": "sess-saved-99",
                            "messages": [
                                { "role": "user", "content": "历史提问" },
                                { "role": "assistant", "content": "历史回答" }
                            ],
                            "last_sequence": 2
                        }),
                    ))
                    .await
                    .unwrap();
                }
                "prompt.submit" => {
                    ws.send(rpc_reply(
                        id,
                        json!({ "admission_id": "adm-tool", "status": "started" }),
                    ))
                    .await
                    .unwrap();
                    let events = [
                        json!({"type": "tool.start", "session_id": "sess-1", "seq": 1, "replay_epoch": "ep-parity", "payload": {"tool_id": "t1", "name": "read_file", "context": "Cargo.toml"}}),
                        json!({"type": "tool.complete", "session_id": "sess-1", "seq": 2, "replay_epoch": "ep-parity", "payload": {"tool_id": "t1", "name": "read_file", "summary": "ok"}}),
                        json!({"type": "message.start", "session_id": "sess-1", "seq": 3, "replay_epoch": "ep-parity", "admission_id": "adm-tool", "payload": {"turn_id": "turn-1"}}),
                        json!({"type": "message.delta", "session_id": "sess-1", "seq": 4, "replay_epoch": "ep-parity", "admission_id": "adm-tool", "payload": {"turn_id": "turn-1", "text": "正在输出"}}),
                    ];
                    for params in events {
                        ws.send(Message::text(
                            json!({"jsonrpc": "2.0", "method": "event", "params": params})
                                .to_string(),
                        ))
                        .await
                        .unwrap();
                    }
                }
                "session.interrupt" => {
                    ws.send(rpc_reply(id, json!({ "ok": true }))).await.unwrap();
                    let done = json!({
                        "type": "message.complete",
                        "session_id": "sess-1",
                        "seq": 5,
                        "replay_epoch": "ep-parity",
                        "admission_id": "adm-tool",
                        "payload": { "status": "interrupted", "text": "正在输出" }
                    });
                    ws.send(Message::text(
                        json!({"jsonrpc": "2.0", "method": "event", "params": done}).to_string(),
                    ))
                    .await
                    .unwrap();
                }
                "terminal.open" => {
                    if req["params"]["session_id"].as_str() == Some("sess-2") {
                        ws.send(rpc_error(id, 5010, "PTY backend unsupported"))
                            .await
                            .unwrap();
                    } else {
                        ws.send(rpc_reply(
                            id,
                            json!({
                                "pty_id": "pty-1",
                                "attachment_generation": 1,
                                "cols": 80,
                                "rows": 24,
                                "reused": false
                            }),
                        ))
                        .await
                        .unwrap();
                    }
                }
                "terminal.write" => {
                    ws.send(rpc_reply(id, json!({ "ok": true }))).await.unwrap();
                }
                "terminal.read_since" => {
                    read_count += 1;
                    let output = if read_count == 1 {
                        "$ "
                    } else {
                        "echo hi\nhi\n$ "
                    };
                    ws.send(rpc_reply(
                        id,
                        json!({
                            "output": output,
                            "next_seq": read_count * 10,
                            "truncated": false
                        }),
                    ))
                    .await
                    .unwrap();
                }
                "terminal.detach" | "terminal.close" => {
                    ws.send(rpc_reply(id, json!({ "ok": true }))).await.unwrap();
                }
                _ => {
                    ws.send(rpc_reply(id, json!({}))).await.unwrap();
                }
            }
        }
    })
}

#[test]
fn desktop_app_wires_tool_events_interrupt_sessions_and_terminal_rpcs() {
    let fake = Fake::start(Behaviour::default(), parity_rpc_script);
    let (client, events) = Client::with_options(Options::default(), || {});
    let bridge = Bridge::from_client(
        client,
        events,
        MAX_NOTIFICATIONS,
        Arc::new(|_| {}),
        Arc::new(|| {}),
    );
    bridge.select_run(1);
    bridge.connect(fake.addr, token(), 1);
    wait_until("sess-1 ready", || {
        matches!(
            bridge.chat_snapshot().lifecycle,
            SessionLifecycle::Ready { ref session_id, .. } if session_id == "sess-1"
        )
    });

    let bridge_slot = Arc::new(Mutex::new(Some(bridge)));
    let bridge_for_app = Arc::clone(&bridge_slot);
    let mut harness = Harness::builder()
        .allow_missing_glyphs()
        .build_eframe(move |cc| {
            DesktopApp::build_from(&cc.egui_ctx, None, None, false)
                .with_bridge(bridge_for_app.lock().unwrap().take().unwrap())
                .with_verify_timeout(Duration::from_secs(2))
        });

    // 1. Submit prompt -> tool.start/tool.complete decoded -> click 停止生成 -> session.interrupt settles turn.
    harness.step();
    harness.state_mut().state_mut().composer = "读取配置".into();
    harness.step();
    harness.get_by_label("发送").click();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        harness.step();
        if harness.query_by_label("工具：read_file：ok").is_some()
            && harness.query_by_label("停止生成").is_some()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "tool row or stop button never appeared"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    harness.get_by_label("停止生成").click();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        harness.step();
        if harness
            .query_by_label("发送失败：本轮回复已停止。")
            .is_some()
        {
            break;
        }
        assert!(Instant::now() < deadline, "interrupt never settled turn");
        std::thread::sleep(Duration::from_millis(10));
    }

    // 2. Open Terminal screen -> Open -> SendInput -> Detach -> Close.
    harness.get_by_label("终端").click();
    harness.run();
    assert_eq!(harness.state_mut().state_mut().screen, Screen::Terminal);
    harness.get_by_label("打开终端").click();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        harness.step();
        let term = &harness.state_mut().state_mut().terminal;
        if term.pty_id.as_deref() == Some("pty-1") && term.output().contains("$ ") && !term.busy {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "terminal never opened and read initial output"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    harness.state_mut().state_mut().terminal.input_line = "echo hi".into();
    harness.step();
    harness.get_by_label("发送").click();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        harness.step();
        let term = &harness.state_mut().state_mut().terminal;
        if term.output().contains("echo hi\nhi\n") && !term.busy {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "terminal write/read never completed"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    harness.get_by_label("关闭").click();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        harness.step();
        let term = &harness.state_mut().state_mut().terminal;
        if term.pty_id.is_none() && term.output().is_empty() && !term.busy {
            break;
        }
        assert!(Instant::now() < deadline, "terminal close never completed");
        std::thread::sleep(Duration::from_millis(10));
    }

    // 3. Return to Home -> open History drawer -> Resume saved session -> New session.
    harness.get_by_label("返回").click();
    harness.run();
    harness.get_by_label("历史会话").click();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        harness.step();
        if harness
            .query_by_label("恢复：旧对话标题（2 条消息）")
            .is_some()
        {
            break;
        }
        assert!(Instant::now() < deadline, "session history never loaded");
        std::thread::sleep(Duration::from_millis(10));
    }
    harness.get_by_label("恢复：旧对话标题（2 条消息）").click();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        harness.step();
        if harness.query_by_label("助手：历史回答").is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "resumed session transcript never appeared"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    // 4. New session -> creates sess-2; opening terminal on sess-2 triggers code 5010 unsupported UI.
    harness.get_by_label("新建会话").click();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        harness.step();
        if matches!(
            harness.state_mut().state_mut().chat.as_ref().map(|c| &c.lifecycle),
            Some(SessionLifecycle::Ready { session_id, .. }) if session_id == "sess-2"
        ) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "new session sess-2 never became ready"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    harness.get_by_label("终端").click();
    harness.run();
    harness.get_by_label("打开终端").click();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        harness.step();
        if harness
            .query_by_label("终端不可用：PTY backend unsupported")
            .is_some()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "unsupported 5010 banner never appeared"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct ResetLanguageGuard;

impl Drop for ResetLanguageGuard {
    fn drop(&mut self) {
        reformed_desktop::i18n::set_language(reformed_desktop::i18n::Language::ZhCn);
    }
}

#[test]
fn settings_switches_zh_cn_and_zh_tw_and_updates_desktop_chrome() {
    use reformed_desktop::i18n::{self, Language};

    let _reset = ResetLanguageGuard;
    i18n::set_language(Language::ZhCn);
    let mut harness = Harness::builder()
        .allow_missing_glyphs()
        .build_ui_state(ui::show, AppState::default());
    harness.run();

    harness.get_by_label("设置").click();
    harness.run();
    harness.get_by_label("桌面端设置");
    harness.get_by_label("繁體中文").click();
    harness.run();

    assert_eq!(i18n::language(), Language::ZhTw);
    assert_eq!(harness.state().language, Language::ZhTw);
    harness.get_by_label("桌面端設定");
    harness.get_by_label("外觀與字體");
    assert!(harness
        .state_mut()
        .take_actions()
        .contains(&UiAction::SetLanguage(Language::ZhTw)));

    // Switch back to zh-CN
    harness.get_by_label("简体中文").click();
    harness.run();
    assert_eq!(i18n::language(), Language::ZhCn);
    harness.get_by_label("桌面端设置");
}

#[test]
fn session_search_filter_and_multi_tool_run_folding_work() {
    use reformed_desktop::chat::SessionListEntry;
    use reformed_desktop::i18n::{self, Language};

    i18n::set_language(Language::ZhCn);
    let mut state = AppState::default();
    state.sessions.open = true;
    state.sessions.items = vec![
        SessionListEntry {
            id: "sess-alpha".into(),
            title: "北京秋天旅行计划".into(),
            preview: "香山红叶".into(),
            message_count: 5,
            source: "gui".into(),
        },
        SessionListEntry {
            id: "sess-beta".into(),
            title: "Rust 构建排错".into(),
            preview: "cargo test".into(),
            message_count: 3,
            source: "gui".into(),
        },
    ];
    state.chat = Some(ChatSnapshot {
        lifecycle: SessionLifecycle::Ready {
            run: 1,
            session_id: "sess-live".into(),
            epoch: "ep-1".into(),
        },
        submit: SubmitState::Idle,
        transcript: vec![
            ChatMessage {
                id: "t1".into(),
                role: Role::Tool,
                content: "read_file：Cargo.toml".into(),
                status: MessageStatus::Complete,
            },
            ChatMessage {
                id: "t2".into(),
                role: Role::Tool,
                content: "search_files：i18n".into(),
                status: MessageStatus::Complete,
            },
        ],
        last_seq: 2,
        last_error: None,
        confirmed_seq: 0,
        confirmed_prompt: None,
        defaults: Default::default(),
    });

    let mut harness = Harness::builder()
        .allow_missing_glyphs()
        .build_ui_state(ui::show, state);
    harness.run();

    // 2+ completed tool calls fold into a compact summary pill with expand button.
    harness.get_by_label("工具活动 · 2 步");
    assert!(harness
        .query_by_label("工具：read_file：Cargo.toml")
        .is_none());
    harness.get_by_label("展开详情").click();
    harness.run();
    harness.get_by_label("工具：read_file：Cargo.toml");
    harness.get_by_label("工具：search_files：i18n");
    harness.get_by_label("收起详情").click();
    harness.run();
    assert!(harness
        .query_by_label("工具：read_file：Cargo.toml")
        .is_none());

    // Session search filters by Chinese title or session ID.
    harness.state_mut().sessions.search_query = "北京".into();
    harness.run();
    assert!(harness
        .query_by_label("恢复：北京秋天旅行计划（5 条消息）")
        .is_some());
    assert!(harness
        .query_by_label("恢复：Rust 构建排错（3 条消息）")
        .is_none());

    harness.state_mut().sessions.search_query = "不存在的关键词".into();
    harness.run();
    harness.get_by_label("没有匹配该筛选条件的会话。");
}

#[test]
fn desktop_proposals_page_drafts_learn_proposal_and_settles_via_rpc() {
    use reformed_desktop::i18n::{self, Language};

    i18n::set_language(Language::ZhCn);
    let fake = Fake::start(Behaviour::default(), |mut ws: Ws, _log: Log, _| {
        Box::pin(async move {
            ws.send(ready_with_epoch("ep-learn")).await.unwrap();
            while let Some(Ok(Message::Text(text))) = ws.next().await {
                let req: Value = serde_json::from_str(text.as_str()).unwrap();
                let id = &req["id"];
                let method = req["method"].as_str().unwrap();
                match method {
                    "session.create" => {
                        ws.send(rpc_reply(id, json!({ "session_id": "sess-learn-1" })))
                            .await
                            .unwrap();
                    }
                    "skills.proposals.list" => {
                        ws.send(rpc_reply(id, json!({ "items": [], "next_cursor": null })))
                            .await
                            .unwrap();
                    }
                    "skills.proposals.draft" => {
                        let desc = req["params"]["description"].as_str().unwrap_or("");
                        let skill = req["params"]["target_skill_id"]
                            .as_str()
                            .unwrap_or("learned-demo");
                        ws.send(rpc_reply(
                            id,
                            json!({
                                "summary": {
                                    "proposal_id": "learn-ui-1",
                                    "target_skill_id": skill,
                                    "revision_sha256": "abcdef1234567890",
                                    "original_sha256": null,
                                    "proposed_sha256": "prop-1"
                                },
                                "unified_diff": format!("--- /dev/null\n+++ b/{skill}/SKILL.md\n+{desc}"),
                                "truncated": false,
                                "next_offset": null
                            }),
                        ))
                        .await
                        .unwrap();
                    }
                    "skills.proposals.approve" => {
                        ws.send(rpc_reply(id, json!({ "status": "applied" })))
                            .await
                            .unwrap();
                    }
                    _ => {
                        ws.send(rpc_reply(id, json!({}))).await.unwrap();
                    }
                }
            }
        })
    });

    let (client, events) = Client::with_options(Options::default(), || {});
    let bridge = Bridge::from_client(
        client,
        events,
        MAX_NOTIFICATIONS,
        Arc::new(|_| {}),
        Arc::new(|| {}),
    );
    bridge.select_run(1);
    bridge.connect(fake.addr, token(), 1);
    wait_until("connected", || {
        matches!(bridge.status(), Status::Connected { .. })
    });

    let bridge_slot = Arc::new(Mutex::new(Some(bridge)));
    let bridge_for_app = Arc::clone(&bridge_slot);
    let mut harness = Harness::builder()
        .allow_missing_glyphs()
        .build_eframe(move |cc| {
            DesktopApp::build_from(&cc.egui_ctx, None, None, false)
                .with_bridge(bridge_for_app.lock().unwrap().take().unwrap())
                .with_verify_timeout(Duration::from_secs(2))
        });

    harness.step();
    harness.get_by_label("技能提案").click();
    harness.step();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        harness.step();
        if !harness.state_mut().state_mut().proposals.busy {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }

    // Fill /learn draft form and click 起草技能提案
    harness.state_mut().state_mut().learn_draft.description = "发布前先运行 cargo fmt".into();
    harness.state_mut().state_mut().learn_draft.target_skill = "release-fmt".into();
    harness.step();
    harness.get_by_label("起草技能提案").click();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        harness.step();
        if !harness.state_mut().state_mut().proposals.busy
            && harness.state_mut().state_mut().proposals.selected.is_some()
        {
            break;
        }
        assert!(Instant::now() < deadline, "drafted proposal never appeared");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(harness.state_mut().state_mut().proposals.items.len(), 1);
    assert!(harness.query_by_label("等待您的审阅").is_some());

    // Approve exact revision
    harness.get_by_label("批准").click();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        harness.step();
        if !harness.state_mut().state_mut().proposals.busy
            && harness.state_mut().state_mut().proposals.items.is_empty()
        {
            break;
        }
        assert!(Instant::now() < deadline, "approval never settled");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn i18n_active_language_is_thread_local_in_integration_tests() {
    use reformed_desktop::i18n::{self, Language, TextKey};
    use std::sync::Barrier;

    let _reset = ResetLanguageGuard;
    let switched = Arc::new(Barrier::new(2));
    let checked = Arc::new(Barrier::new(2));

    let switched_tw = Arc::clone(&switched);
    let checked_tw = Arc::clone(&checked);
    let tw_thread = std::thread::spawn(move || {
        i18n::set_language(Language::ZhTw);
        assert_eq!(i18n::language(), Language::ZhTw);
        assert_eq!(i18n::t(TextKey::HistorySessions), "歷史工作階段");
        switched_tw.wait();
        checked_tw.wait();
        assert_eq!(i18n::language(), Language::ZhTw);
    });

    i18n::set_language(Language::ZhCn);
    switched.wait();
    assert_eq!(i18n::language(), Language::ZhCn);
    assert_eq!(i18n::t(TextKey::HistorySessions), "历史会话");
    checked.wait();

    tw_thread.join().unwrap();
}

#[test]
fn desktop_app_language_switch_persists_and_reloads_on_restart() {
    use reformed_desktop::i18n::{self, Language};

    let _reset = ResetLanguageGuard;
    let home = tempfile::tempdir().unwrap();
    i18n::save_language_preference(home.path(), Language::ZhCn).unwrap();

    let home_first = home.path().to_path_buf();
    let mut harness = Harness::builder()
        .allow_missing_glyphs()
        .build_eframe(move |cc| DesktopApp::build(&cc.egui_ctx, None, &home_first, true));
    harness.step();
    assert_eq!(i18n::language(), Language::ZhCn);

    harness.get_by_label("设置").click();
    harness.run_steps(2);
    harness.get_by_label("繁體中文").click();
    harness.run_steps(2);

    assert_eq!(i18n::language(), Language::ZhTw);
    assert_eq!(i18n::load_language_preference(home.path()), Language::ZhTw);
    harness.get_by_label("桌面端設定");
    drop(harness);

    // Simulate a fresh startup from the same home directory after resetting thread state.
    i18n::set_language(Language::ZhCn);
    let home_second = home.path().to_path_buf();
    let mut restarted = Harness::builder()
        .allow_missing_glyphs()
        .build_eframe(move |cc| DesktopApp::build(&cc.egui_ctx, None, &home_second, true));
    restarted.run_steps(2);

    assert_eq!(i18n::language(), Language::ZhTw);
    assert_eq!(restarted.state_mut().state_mut().language, Language::ZhTw);
    restarted.get_by_label("設定");
}
