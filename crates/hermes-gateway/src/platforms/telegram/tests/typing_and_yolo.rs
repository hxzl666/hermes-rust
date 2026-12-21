#[tokio::test]
async fn telegram_send_chat_action_posts_typing_and_falls_back_on_missing_thread() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendChatAction"))
        .and(body_partial_json(serde_json::json!({
            "chat_id": "123",
            "action": "typing",
            "message_thread_id": 45
        })))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "ok": false,
            "description": "Bad Request: message thread not found"
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sendChatAction"))
        .and(body_partial_json(serde_json::json!({
            "chat_id": "123",
            "action": "typing"
        })))
        .and(JsonFieldAbsent("message_thread_id"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": true
        })))
        .expect(1)
        .mount(&server)
        .await;

    let mut adapter = test_adapter(test_config());
    adapter.api_base = server.uri();
    adapter
        .send_chat_action("123:45", "typing", None)
        .await
        .expect("sendChatAction fallback should succeed");
    server.verify().await;
}

#[tokio::test]
async fn gateway_typing_indicator_refreshes_and_stops_on_completion() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendChatAction"))
        .and(body_partial_json(serde_json::json!({
            "chat_id": "42",
            "action": "typing"
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": true
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 1 }
        })))
        .mount(&server)
        .await;

    let mut cfg = test_config();
    cfg.typing_indicator = true;
    let mut adapter = test_adapter(cfg);
    adapter.api_base = server.uri();
    let adapter = Arc::new(adapter);

    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("42");
    let gw = Gateway::new(sessions, dm, GatewayConfig::default())
        .with_typing_refresh_interval(Duration::from_millis(40));
    gw.register_adapter("telegram", adapter).await;
    gw.set_message_handler(Arc::new(|_msgs| {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(115)).await;
            Ok("done".to_string())
        })
    }))
    .await;

    gw.route_message(&GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: "hello".into(),
        message_id: Some("1".into()),
        thread_id: None,
        is_dm: true,
    })
    .await
    .expect("route turn");

    let count_after_done = server
        .received_requests()
        .await
        .expect("reqs")
        .iter()
        .filter(|r| r.url.path() == "/sendChatAction")
        .count();
    assert!(
        count_after_done >= 2,
        "expected >= 2 typing ticks during turn, got {count_after_done}"
    );

    tokio::time::sleep(Duration::from_millis(120)).await;
    let count_later = server
        .received_requests()
        .await
        .expect("reqs")
        .iter()
        .filter(|r| r.url.path() == "/sendChatAction")
        .count();
    assert_eq!(
        count_later, count_after_done,
        "typing indicator must stop immediately after completion"
    );
}

#[tokio::test]
async fn gateway_typing_indicator_stops_on_agent_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendChatAction"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": true
        })))
        .mount(&server)
        .await;

    let mut cfg = test_config();
    cfg.typing_indicator = true;
    let mut adapter = test_adapter(cfg);
    adapter.api_base = server.uri();
    let adapter = Arc::new(adapter);

    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("42");
    let gw = Gateway::new(sessions, dm, GatewayConfig::default())
        .with_typing_refresh_interval(Duration::from_millis(35));
    gw.register_adapter("telegram", adapter).await;
    gw.set_message_handler(Arc::new(|_msgs| {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            Err(GatewayError::Platform("boom".into()))
        })
    }))
    .await;

    let res = gw
        .route_message(&GatewayIncomingMessage {
            platform: "telegram".into(),
            chat_id: "42".into(),
            user_id: "42".into(),
            text: "trigger error".into(),
            message_id: Some("2".into()),
            thread_id: None,
            is_dm: true,
        })
        .await;
    assert!(res.is_err());

    let count_after_err = server
        .received_requests()
        .await
        .expect("reqs")
        .iter()
        .filter(|r| r.url.path() == "/sendChatAction")
        .count();
    assert!(count_after_err >= 1);

    tokio::time::sleep(Duration::from_millis(110)).await;
    let count_later = server
        .received_requests()
        .await
        .expect("reqs")
        .iter()
        .filter(|r| r.url.path() == "/sendChatAction")
        .count();
    assert_eq!(count_later, count_after_err);
}

#[tokio::test]
async fn gateway_typing_indicator_respects_disabled_config_and_skips_slash_commands() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendChatAction"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": true
        })))
        .expect(0)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 9 }
        })))
        .mount(&server)
        .await;

    // 1) Disabled typing_indicator sends 0 sendChatAction calls on regular turns.
    let mut disabled_cfg = test_config();
    disabled_cfg.typing_indicator = false;
    let mut disabled_adapter = test_adapter(disabled_cfg);
    disabled_adapter.api_base = server.uri();
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("42");
    let gw = Gateway::new(sessions, dm, GatewayConfig::default())
        .with_typing_refresh_interval(Duration::from_millis(20));
    gw.register_adapter("telegram", Arc::new(disabled_adapter))
        .await;
    gw.set_message_handler(Arc::new(|_| Box::pin(async { Ok("ok".into()) })))
        .await;

    gw.route_message(&GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: "hello".into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    })
    .await
    .expect("disabled turn");

    // 2) Enabled typing_indicator sends 0 sendChatAction calls on handled slash commands.
    let mut enabled_cfg = test_config();
    enabled_cfg.typing_indicator = true;
    let mut enabled_adapter = test_adapter(enabled_cfg);
    enabled_adapter.api_base = server.uri();
    let sessions2 = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm2 = DmManager::with_pair_behavior();
    dm2.authorize_user("42");
    let gw2 = Gateway::new(sessions2, dm2, GatewayConfig::default())
        .with_typing_refresh_interval(Duration::from_millis(20));
    gw2.register_adapter("telegram", Arc::new(enabled_adapter))
        .await;

    gw2.route_message(&GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: "/help".into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    })
    .await
    .expect("slash help");
    server.verify().await;
}

#[tokio::test]
async fn telegram_yolo_toggle_and_command_menu_priority() {
    // /yolo must appear in Telegram's prioritized command menu.
    let adapter_for_menu = test_adapter(test_config());
    let menu_names: Vec<String> = adapter_for_menu
        .command_menu_commands()
        .into_iter()
        .map(|c| c.command)
        .collect();
    assert!(menu_names.iter().any(|name| name == "yolo"));

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 50 }
        })))
        .mount(&server)
        .await;

    let mut adapter = test_adapter(test_config());
    adapter.api_base = server.uri();
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_pair_behavior();
    dm.add_admin_for_platform("telegram", "4242");
    let gw = Gateway::new(sessions, dm, GatewayConfig::default());
    gw.register_adapter("telegram", Arc::new(adapter)).await;

    let dm_yolo = GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "4242".into(),
        user_id: "4242".into(),
        text: "/yolo".into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    };
    let key = gw
        .session_manager()
        .compose_session_key("telegram", "4242", "4242");
    approval::clear_session(&key);

    // First toggle: ON (platform admin in private DM)
    gw.route_message(&dm_yolo).await.expect("yolo on");
    assert!(approval::is_session_yolo_enabled(&key));

    // Second toggle: OFF
    gw.route_message(&dm_yolo).await.expect("yolo off");
    assert!(!approval::is_session_yolo_enabled(&key));

    let reqs = server.received_requests().await.expect("reqs");
    assert_eq!(reqs.len(), 2);
    let r1: Value = reqs[0].body_json().expect("r1");
    let r2: Value = reqs[1].body_json().expect("r2");
    assert_eq!(r1["text"], "🤠 YOLO 自动批准模式：已开启");
    assert_eq!(r2["text"], "🤠 YOLO 自动批准模式：已关闭");
    approval::clear_session(&key);
}

#[tokio::test]
async fn streaming_turn_stops_typing_before_final_edit_delivery() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendChatAction"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": true
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 88 }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/editMessageText"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(70))
                .set_body_json(serde_json::json!({
                    "ok": true,
                    "result": { "message_id": 88 }
                })),
        )
        .mount(&server)
        .await;

    let mut cfg = test_config();
    cfg.typing_indicator = true;
    cfg.rich_messages = false;
    let mut adapter = test_adapter(cfg);
    adapter.api_base = server.uri();

    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("42");
    let gw = Gateway::new(
        sessions,
        dm,
        GatewayConfig {
            streaming_enabled: true,
            streaming: crate::stream::StreamConfig {
                edit_interval_ms: 25,
                buffer_threshold: 24,
                max_message_length: 4096,
                cursor: " ▉".into(),
                fresh_final_after_seconds: 0.0,
            },
            ..GatewayConfig::default()
        },
    )
    .with_typing_refresh_interval(Duration::from_millis(25));
    gw.register_adapter("telegram", Arc::new(adapter)).await;
    gw.set_streaming_handler(Arc::new(|_, on_chunk| {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            on_chunk("Streaming anchor text that exceeds 24 chars.".into());
            tokio::time::sleep(Duration::from_millis(40)).await;
            Ok("Final streamed reply after typing stops.".into())
        })
    }))
    .await;

    gw.route_message(&GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: "stream with typing".into(),
        message_id: Some("99".into()),
        thread_id: None,
        is_dm: true,
    })
    .await
    .expect("streaming turn");

    let reqs = server.received_requests().await.expect("reqs");
    let paths: Vec<_> = reqs.iter().map(|r| r.url.path()).collect();
    let first_typing = paths.iter().position(|p| *p == "/sendChatAction");
    let last_typing = paths.iter().rposition(|p| *p == "/sendChatAction");
    let last_edit = paths.iter().rposition(|p| *p == "/editMessageText");
    assert!(first_typing.is_some(), "typing should start during turn");
    assert!(last_edit.is_some(), "final edit should occur");
    assert!(
        last_typing.unwrap() < last_edit.unwrap(),
        "typing must stop before final edit delivery: {paths:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn telegram_yolo_on_bypasses_systemctl_card_and_off_sends_zh_cn_card() {
    use async_trait::async_trait;
    use hermes_core::{AgentError, CommandOutput, TerminalBackend, ToolHandler};
    use hermes_tools::gateway_approval::{
        self, ApprovalAuthority, GatewayApprovalBinding, InteractiveApprovalRegistration,
        InteractiveNotify, SessionGeneration,
    };
    use hermes_tools::tools::terminal::TerminalHandler;

    #[derive(Default)]
    struct CountingTerminalBackend {
        executed: Arc<std::sync::Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl TerminalBackend for CountingTerminalBackend {
        async fn execute_command(
            &self,
            cmd: &str,
            timeout: Option<u64>,
            workdir: Option<&str>,
            background: bool,
            pty: bool,
        ) -> Result<CommandOutput, AgentError> {
            self.execute_command_with_stdin(cmd, timeout, workdir, background, pty, None)
                .await
        }

        async fn execute_command_with_stdin(
            &self,
            cmd: &str,
            _timeout: Option<u64>,
            _workdir: Option<&str>,
            _background: bool,
            _pty: bool,
            _stdin_data: Option<&str>,
        ) -> Result<CommandOutput, AgentError> {
            self.executed.lock().unwrap().push(cmd.to_string());
            Ok(CommandOutput {
                exit_code: 0,
                stdout: format!("ok: {cmd}"),
                stderr: String::new(),
            })
        }

        async fn read_file(
            &self,
            _path: &str,
            _offset: Option<u64>,
            _limit: Option<u64>,
        ) -> Result<String, AgentError> {
            Ok(String::new())
        }

        async fn write_file(&self, _path: &str, _content: &str) -> Result<(), AgentError> {
            Ok(())
        }

        async fn file_exists(&self, _path: &str) -> Result<bool, AgentError> {
            Ok(true)
        }
    }

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 601 }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/answerCallbackQuery"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": true
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/editMessageText"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 601 }
        })))
        .mount(&server)
        .await;

    let mut cfg = test_config();
    cfg.allowed_users = vec!["424299".into()];
    let mut adapter = test_adapter(cfg);
    adapter.api_base = server.uri();
    let adapter = Arc::new(adapter);

    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_pair_behavior();
    dm.add_admin_for_platform("telegram", "424299");
    dm.authorize_user_for_platform("telegram", "424299");
    let gw = Arc::new(Gateway::new(sessions, dm, GatewayConfig::default()));
    gw.register_adapter("telegram", adapter.clone()).await;
    let _card_guard = adapter.bind_gateway_approval_cards(&gw);

    let dm_yolo = GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "424299".into(),
        user_id: "424299".into(),
        text: "/yolo".into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    };
    let session_key = gw
        .session_manager()
        .compose_session_key("telegram", "424299", "424299");
    assert_eq!(session_key, "telegram:424299");
    approval::clear_session(&session_key);

    // Register interactive card notifier on the exact same session_key as gateway binding.
    let gw_notify = Arc::clone(&gw);
    let card_notify: InteractiveNotify = Arc::new(move |prompt| {
        let gw = Arc::clone(&gw_notify);
        Box::pin(async move {
            gw.deliver_approval_prompt("telegram", "424299", &prompt, None)
                .await
        })
    });
    gateway_approval::register_interactive_notifier(
        session_key.clone(),
        InteractiveApprovalRegistration {
            authority: ApprovalAuthority::for_requester("424299"),
            notify: card_notify,
            timeout: Duration::from_secs(5),
            allow_session: true,
            allow_permanent: true,
            smart_denied: false,
        },
    );

    let backend = Arc::new(CountingTerminalBackend::default());
    let terminal = Arc::new(TerminalHandler::new(backend.clone()).with_gateway_approval(
        GatewayApprovalBinding {
            session_key: session_key.clone(),
            user_id: "424299".to_string(),
            generation: SessionGeneration::default(),
            notify: gateway_approval::notify_with(|_| async { true }),
        },
    ));

    // 1. Enable /yolo via Telegram DM.
    gw.route_message(&dm_yolo).await.expect("yolo on");
    assert!(approval::is_session_yolo_enabled(&session_key));

    // 2. Under YOLO ON: `systemctl restart nginx` runs directly without sending an approval card.
    let res = terminal
        .execute(serde_json::json!({ "command": "systemctl restart nginx" }))
        .await
        .expect("YOLO ON must bypass approval card for systemctl restart nginx");
    assert!(res.contains("ok: systemctl restart nginx"));
    assert_eq!(backend.executed.lock().unwrap().len(), 1);
    let reqs_after_yolo = server.received_requests().await.expect("reqs");
    assert_eq!(
        reqs_after_yolo.len(),
        1,
        "only the /yolo confirmation reply should have been sent, no approval card"
    );

    // 3. Under YOLO ON: hardline commands still deny without sending an approval card.
    for hardline in ["systemctl poweroff", "systemctl reboot", "rm -rf /"] {
        let err = terminal
            .execute(serde_json::json!({ "command": hardline }))
            .await
            .expect_err("hardline command must deny under YOLO");
        assert!(err
            .to_string()
            .contains("Command denied by security policy"));
    }
    assert_eq!(backend.executed.lock().unwrap().len(), 1);
    assert_eq!(server.received_requests().await.expect("reqs").len(), 1);

    // 4. Disable /yolo via Telegram DM.
    gw.route_message(&dm_yolo).await.expect("yolo off");
    assert!(!approval::is_session_yolo_enabled(&session_key));

    // 5. Under YOLO OFF: `systemctl restart nginx` sends a zh-CN Telegram approval card.
    let term_task = {
        let terminal = Arc::clone(&terminal);
        tokio::spawn(async move {
            terminal
                .execute(serde_json::json!({ "command": "systemctl restart nginx" }))
                .await
        })
    };

    // Wait for the approval card to arrive at Telegram MockServer (3rd sendMessage: yolo on, yolo off, card).
    let mut card_body: Option<Value> = None;
    for _ in 0..40 {
        let reqs = server.received_requests().await.expect("reqs");
        let send_msgs: Vec<Value> = reqs
            .iter()
            .filter(|r| r.url.path() == "/sendMessage")
            .filter_map(|r| r.body_json().ok())
            .collect();
        if send_msgs.len() >= 3 {
            card_body = send_msgs.last().cloned();
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let card = card_body.expect("YOLO OFF must deliver Telegram approval card");
    let card_text = card["text"].as_str().expect("card text");
    assert!(
        card_text.contains("停止/重启/禁用系统服务"),
        "approval card description must be zh-CN, got: {card_text}"
    );
    assert!(
        !card_text.contains("stop/restart system service"),
        "approval card must not leak English pattern description: {card_text}"
    );

    // Approve once via inline button tap so the blocked turn completes cleanly.
    let once_cb = card["reply_markup"]["inline_keyboard"][0][0]["callback_data"]
        .as_str()
        .expect("once callback_data")
        .to_string();
    let tap = approval_tap("cb-yolo-off-approve", &once_cb, Some(424299), 424299);
    assert!(adapter
        .handle_approval_callback(&tap)
        .await
        .expect("handle approval tap"));

    let approved_res = term_task
        .await
        .expect("task join")
        .expect("command should run after approval tap");
    assert!(approved_res.contains("ok: systemctl restart nginx"));
    assert_eq!(backend.executed.lock().unwrap().len(), 2);

    gateway_approval::unregister_interactive_notifier(&session_key);
    approval::clear_session(&session_key);
}
