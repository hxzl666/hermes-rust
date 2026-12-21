// P0 tests for Telegram inline approval cards, actor authorization, deny-only
// truncation safety, and `/approve` / `/deny` command routing (W4 / Audit B-1 P0 #1..#4).
//
// Official references (read-only):
// - `official/gateway/platforms/base_exec_approval.py`: `render_exec_approval`, `fit_fenced`,
//   `card_shows_whole_command`, `send_full_command`
// - `official/gateway/platforms/base.py`: `_exec_approval_actions`, `send_exec_approval`
// - `official/gateway/approval_actor.py`: `may_answer`, `_refusal`, `answerable_request_ids`
// - `official/gateway/slash_commands.py`: `_handle_approve_command`, `_handle_deny_command`
// - `official/gateway/run_turn_runner.py`: `_approval_notify_sync`

fn w4_make_adapter_with_server(server_uri: &str) -> Arc<TelegramAdapter> {
    let mut cfg = test_config();
    cfg.allowed_users = vec![
        "111".into(),
        "222".into(),
        "333".into(),
        "999".into(),
        "11104".into(),
        "11105".into(),
    ];
    let mut adapter = test_adapter(cfg);
    adapter.api_base = server_uri.to_string();
    Arc::new(adapter)
}

async fn mount_telegram_approval_mocks(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": {"message_id": 501}
        })))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/answerCallbackQuery"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": true
        })))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/editMessageText"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": {"message_id": 501}
        })))
        .mount(server)
        .await;
}

fn w4_make_gateway(admin_users: &[&str]) -> Arc<crate::Gateway> {
    let mut dm = crate::dm::DmManager::with_ignore_behavior();
    for user in ["111", "222", "333", "999", "11104", "11105"] {
        dm.authorize_user_for_platform("telegram", user);
    }
    let gw = Arc::new(crate::Gateway::new(
        Arc::new(crate::SessionManager::new(
            hermes_config::session::SessionConfig::default(),
        )),
        dm,
        crate::gateway::GatewayConfig::default(),
    ));
    if !admin_users.is_empty() {
        let mut policy = crate::gateway::PlatformAccessPolicy::default();
        for admin in admin_users {
            policy.admin_users.insert((*admin).to_string());
        }
        let mut map = HashMap::new();
        map.insert("telegram".to_string(), policy);
        let gw_ref = Arc::clone(&gw);
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(gw_ref.set_platform_access_policies(map));
        });
    }
    gw
}

#[test]
fn w4_p0_1_parse_approval_callback_v2_supports_all_four_tiers() {
    assert_eq!(
        parse_approval_callback_v2("approval:once:7"),
        Some((ApprovalChoice::Once, 7))
    );
    assert_eq!(
        parse_approval_callback_v2("approval:session:8"),
        Some((ApprovalChoice::Session, 8))
    );
    assert_eq!(
        parse_approval_callback_v2("approval:always:9"),
        Some((ApprovalChoice::Always, 9))
    );
    assert_eq!(
        parse_approval_callback_v2("approval:deny:10"),
        Some((ApprovalChoice::Deny, 10))
    );
    assert_eq!(parse_approval_callback_v2("approval:other:10"), None);
    assert_eq!(parse_approval_callback_v2("mp:pick:1"), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn w4_p0_1_live_binding_sends_telegram_card_and_tap_resumes_blocked_turn_and_edits_card() {
    // Official refs: `run_turn_runner.py::_approval_notify_sync`, `base.py::send_exec_approval`.
    let server = MockServer::start().await;
    mount_telegram_approval_mocks(&server).await;

    let adapter = w4_make_adapter_with_server(&server.uri());
    let gateway = w4_make_gateway(&[]);
    gateway.register_adapter("telegram", adapter.clone()).await;
    let _card_guard = adapter.bind_gateway_approval_cards(&gateway);

    let session_key = "telegram:111:w4-live-card";
    hermes_tools::gateway_approval::clear(session_key);
    let gw_notify = Arc::clone(&gateway);
    hermes_tools::gateway_approval::register_interactive_notifier(
        session_key,
        hermes_tools::gateway_approval::InteractiveApprovalRegistration {
            authority: hermes_tools::gateway_approval::ApprovalAuthority::for_requester("111"),
            notify: Arc::new(move |prompt| {
                let gw = Arc::clone(&gw_notify);
                Box::pin(async move {
                    gw.deliver_approval_prompt("telegram", "111", &prompt, None)
                        .await
                })
            }),
            timeout: Duration::from_secs(5),
            allow_session: true,
            allow_permanent: true,
            smart_denied: false,
        },
    );

    let binding = hermes_tools::gateway_approval::GatewayApprovalBinding {
        session_key: session_key.to_string(),
        user_id: "111".to_string(),
        generation: Default::default(),
        notify: hermes_tools::gateway_approval::notify_with(|_| async { false }),
    };

    let card_id_before = adapter.approval_counter.load(Ordering::SeqCst);
    let auth_task = tokio::spawn(async move {
        let params = serde_json::json!({"command": "rm -rf /tmp/w4-live-card"});
        hermes_tools::gateway_approval::authorise(&binding, "rm -rf /tmp/w4-live-card", &params)
            .await
    });

    // Wait for card to be reserved and sendMessage delivery to complete.
    tokio::time::timeout(Duration::from_secs(3), async {
        while !adapter
            .approval_state
            .lock()
            .unwrap()
            .contains_key(&card_id_before)
            || peek_approval_card_meta(adapter.approval_adapter_key(), card_id_before)
                .and_then(|m| m.message_id)
                .is_none()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("approval card should be sent and tracked");

    // Verify Telegram sendMessage contained an inline keyboard with all 4 buttons.
    let reqs = server.received_requests().await.expect("requests");
    let send_body = reqs
        .iter()
        .find(|r| r.url.path() == "/sendMessage")
        .expect("sendMessage request")
        .body_json::<serde_json::Value>()
        .expect("json");
    let kb_str = send_body["reply_markup"].to_string();
    assert!(kb_str.contains(&format!("approval:once:{card_id_before}")));
    assert!(kb_str.contains(&format!("approval:session:{card_id_before}")));
    assert!(kb_str.contains(&format!("approval:always:{card_id_before}")));
    assert!(kb_str.contains(&format!("approval:deny:{card_id_before}")));

    // Requester taps "Approve Once" -> blocked turn resumes inline and card is edited removing keyboard.
    let tap = approval_tap(
        "cb-w4-live",
        &format!("approval:once:{card_id_before}"),
        Some(111),
        111,
    );
    assert!(adapter
        .handle_approval_callback(&tap)
        .await
        .expect("callback handled"));

    let auth_res = tokio::time::timeout(Duration::from_secs(3), auth_task)
        .await
        .expect("blocked authorise should resume")
        .expect("join");
    assert_eq!(auth_res, Ok(()));

    let reqs_after = server.received_requests().await.expect("requests");
    let edit_body = reqs_after
        .iter()
        .find(|r| r.url.path() == "/editMessageText")
        .expect("editMessageText should clear keyboard and record outcome")
        .body_json::<serde_json::Value>()
        .expect("json");
    assert!(
        edit_body.get("reply_markup").is_none(),
        "keyboard must be stripped on settlement"
    );
    assert!(
        edit_body["text"]
            .as_str()
            .unwrap_or_default()
            .contains("已批准"),
        "edited card should record 已批准: {edit_body}"
    );

    hermes_tools::gateway_approval::unregister_interactive_notifier(session_key);
    hermes_tools::gateway_approval::clear(session_key);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn w4_p0_1_plain_text_fallback_when_no_telegram_card_channel_bound() {
    let server = MockServer::start().await;
    mount_telegram_approval_mocks(&server).await;

    let adapter = w4_make_adapter_with_server(&server.uri());
    let gateway = w4_make_gateway(&[]);
    gateway.register_adapter("telegram", adapter.clone()).await;
    // Deliberately NOT calling bind_gateway_approval_cards -> plain-text fallback must engage.

    let prompt = hermes_tools::gateway_approval::PendingApprovalPrompt {
        numeric_id: 1,
        request_id: "gw-fallback-1".to_string(),
        session_key: "telegram:111:fallback".to_string(),
        command: "rm -rf /tmp/fallback".to_string(),
        description: "recursive delete".to_string(),
        pattern_key: "rm_rf".to_string(),
        allow_session: true,
        allow_permanent: true,
        smart_denied: false,
        timeout_secs: 300,
        authority: hermes_tools::gateway_approval::ApprovalAuthority::for_requester("111"),
    };
    assert!(
        gateway
            .deliver_approval_prompt("telegram", "111", &prompt, None)
            .await
    );

    let reqs = server.received_requests().await.expect("requests");
    let send_body = reqs
        .iter()
        .find(|r| r.url.path() == "/sendMessage")
        .expect("fallback sendMessage")
        .body_json::<serde_json::Value>()
        .expect("json");
    assert!(send_body.get("reply_markup").is_none());
    assert!(send_body["text"]
        .as_str()
        .unwrap_or_default()
        .contains("/approve"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn w4_p0_2_group_non_requester_tap_refused_and_admin_or_requester_allowed() {
    // Official ref: `official/gateway/approval_actor.py::may_answer`, `_refusal`.
    let server = MockServer::start().await;
    mount_telegram_approval_mocks(&server).await;

    let adapter = w4_make_adapter_with_server(&server.uri());
    let gateway = w4_make_gateway(&["999"]);
    gateway.register_adapter("telegram", adapter.clone()).await;
    let _card_guard = adapter.bind_gateway_approval_cards(&gateway);

    let session_key = "telegram:-100777:w4-group-auth";
    hermes_tools::gateway_approval::clear(session_key);
    let gw_notify = Arc::clone(&gateway);
    hermes_tools::gateway_approval::register_interactive_notifier(
        session_key,
        hermes_tools::gateway_approval::InteractiveApprovalRegistration {
            authority: hermes_tools::gateway_approval::ApprovalAuthority {
                requester_id: "111".to_string(),
                requester_name: Some("Alice".to_string()),
                chat_type: "group".to_string(),
                ..Default::default()
            },
            notify: Arc::new(move |prompt| {
                let gw = Arc::clone(&gw_notify);
                Box::pin(async move {
                    gw.deliver_approval_prompt("telegram", "-100777", &prompt, None)
                        .await
                })
            }),
            timeout: Duration::from_secs(5),
            allow_session: true,
            allow_permanent: false,
            smart_denied: false,
        },
    );

    let binding = hermes_tools::gateway_approval::GatewayApprovalBinding {
        session_key: session_key.to_string(),
        user_id: "111".to_string(),
        generation: Default::default(),
        notify: hermes_tools::gateway_approval::notify_with(|_| async { false }),
    };

    let card_id = adapter.approval_counter.load(Ordering::SeqCst);
    let auth_task = tokio::spawn(async move {
        let params = serde_json::json!({"command": "rm -rf /tmp/w4-group"});
        hermes_tools::gateway_approval::authorise(&binding, "rm -rf /tmp/w4-group", &params).await
    });

    tokio::time::timeout(Duration::from_secs(3), async {
        while !adapter
            .approval_state
            .lock()
            .unwrap()
            .contains_key(&card_id)
            || peek_approval_card_meta(adapter.approval_adapter_key(), card_id)
                .and_then(|m| m.message_id)
                .is_none()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("group card sent");

    // Non-requester Bob (222) in the same group chat taps Approve -> REFUSED, stays pending!
    let bob_tap = approval_tap(
        "cb-bob-refused",
        &format!("approval:once:{card_id}"),
        Some(-100777),
        222,
    );
    assert!(adapter
        .handle_approval_callback(&bob_tap)
        .await
        .expect("bob tap handled"));
    assert!(
        hermes_tools::gateway_approval::has_pending(session_key),
        "unauthorized group tap must leave request pending"
    );
    assert!(adapter
        .approval_state
        .lock()
        .unwrap()
        .contains_key(&card_id));

    let reqs = server.received_requests().await.expect("requests");
    let bob_answer = reqs
        .iter()
        .filter(|r| r.url.path() == "/answerCallbackQuery")
        .filter_map(|r| r.body_json::<serde_json::Value>().ok())
        .find(|b| b["callback_query_id"] == "cb-bob-refused")
        .expect("refusal toast for bob");
    assert_eq!(bob_answer["show_alert"], true);
    assert!(bob_answer["text"]
        .as_str()
        .unwrap_or_default()
        .contains("Alice"));

    // Configured admin (999) taps Approve -> ALLOWED and unblocks turn!
    let admin_tap = approval_tap(
        "cb-admin-ok",
        &format!("approval:once:{card_id}"),
        Some(-100777),
        999,
    );
    assert!(adapter
        .handle_approval_callback(&admin_tap)
        .await
        .expect("admin tap handled"));
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), auth_task)
            .await
            .expect("admin tap should unblock turn")
            .expect("join"),
        Ok(())
    );

    hermes_tools::gateway_approval::unregister_interactive_notifier(session_key);
    hermes_tools::gateway_approval::clear(session_key);
}

#[test]
fn w4_p0_2_approvers_only_and_slash_policy_and_bot_callback_filter() {
    // Official ref: `official/gateway/approval_actor.py::_refusal` (lines 78-100).
    use hermes_tools::gateway_approval::{ApprovalAuthority, ApprovalRefusal};

    // approvers_only: requester cannot self-approve; wildcard ignored; explicit approver ok; admitted deny ok.
    let strict = ApprovalAuthority {
        requester_id: "111".into(),
        approvers: vec!["333".into()],
        approvers_only: true,
        admin_user_ids: vec!["999".into()],
        ..Default::default()
    };
    assert_eq!(
        strict.check_actor("111", ApprovalChoice::Once, true),
        Err(ApprovalRefusal::AdminsOnly)
    );
    assert_eq!(
        strict.check_actor("333", ApprovalChoice::Once, true),
        Ok(())
    );
    assert_eq!(
        strict.check_actor("999", ApprovalChoice::Once, true),
        Ok(())
    );
    assert_eq!(
        strict.check_actor("222", ApprovalChoice::Deny, true),
        Ok(())
    );
    assert_eq!(
        strict.check_actor("222", ApprovalChoice::Deny, false),
        Err(ApprovalRefusal::AdminsOnly)
    );

    // Wildcard approvers with slash policy enabled: exact choice check (`approve` vs `deny`).
    let slash_gated = ApprovalAuthority {
        requester_id: "111".into(),
        approvers: vec!["*".into()],
        admin_user_ids: vec!["999".into()],
        slash_policy_enabled: true,
        user_allowed_commands: vec!["deny".into()],
        ..Default::default()
    };
    assert_eq!(
        slash_gated.check_actor("222", ApprovalChoice::Once, true),
        Err(ApprovalRefusal::AdminOnlyCommand("approve"))
    );
    assert_eq!(
        slash_gated.check_actor("222", ApprovalChoice::Deny, true),
        Ok(())
    );
    assert_eq!(
        slash_gated.check_actor("999", ApprovalChoice::Once, true),
        Ok(())
    );

    // Bot callback queries on `approval:` are dropped by message_routing filter.
    let adapter = test_adapter(test_config());
    let bot_update: Update = serde_json::from_value(serde_json::json!({
        "update_id": 1,
        "callback_query": {
            "id": "cb-bot",
            "from": {"id": 888, "is_bot": true, "first_name": "PeerBot"},
            "data": "approval:once:1"
        }
    }))
    .expect("update");
    assert!(!adapter.should_process_update(&bot_update));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn w4_p0_3_truncation_sends_verbatim_or_enforces_deny_only_and_redacts_secrets() {
    // Official ref: `official/gateway/platforms/base_exec_approval.py::render_exec_approval`,
    // `card_shows_whole_command`, `send_full_command`.
    let server = MockServer::start().await;
    mount_telegram_approval_mocks(&server).await;

    let adapter = w4_make_adapter_with_server(&server.uri());
    let gateway = w4_make_gateway(&[]);
    gateway.register_adapter("telegram", adapter.clone()).await;
    let _card_guard = adapter.bind_gateway_approval_cards(&gateway);

    // Case A: Long command with ``` cannot be shown verbatim -> Deny-only card + /approve rejected!
    let session_a = "telegram:111:w4-deny-only";
    hermes_tools::gateway_approval::clear(session_a);
    let gw_a = Arc::clone(&gateway);
    hermes_tools::gateway_approval::register_interactive_notifier(
        session_a,
        hermes_tools::gateway_approval::InteractiveApprovalRegistration {
            authority: hermes_tools::gateway_approval::ApprovalAuthority::for_requester("111"),
            notify: Arc::new(move |prompt| {
                let gw = Arc::clone(&gw_a);
                Box::pin(async move {
                    gw.deliver_approval_prompt("telegram", "111", &prompt, None)
                        .await
                })
            }),
            timeout: Duration::from_secs(5),
            allow_session: true,
            allow_permanent: true,
            smart_denied: false,
        },
    );

    let long_backtick_cmd = format!(
        "rm -rf /tmp/x && echo '```' && echo {} Bearer sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789",
        "a".repeat(4500)
    );
    let binding_a = hermes_tools::gateway_approval::GatewayApprovalBinding {
        session_key: session_a.to_string(),
        user_id: "111".to_string(),
        generation: Default::default(),
        notify: hermes_tools::gateway_approval::notify_with(|_| async { false }),
    };
    let card_a = adapter.approval_counter.load(Ordering::SeqCst);
    let cmd_clone = long_backtick_cmd.clone();
    let task_a = tokio::spawn(async move {
        let params = serde_json::json!({"command": cmd_clone});
        hermes_tools::gateway_approval::authorise(&binding_a, &cmd_clone, &params).await
    });

    tokio::time::timeout(Duration::from_secs(3), async {
        while !adapter.approval_state.lock().unwrap().contains_key(&card_a)
            || peek_approval_card_meta(adapter.approval_adapter_key(), card_a)
                .and_then(|m| m.message_id)
                .is_none()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("deny-only card sent");

    let reqs = server.received_requests().await.expect("requests");
    let card_body = reqs
        .iter()
        .rev()
        .find(|r| r.url.path() == "/sendMessage")
        .expect("card sendMessage")
        .body_json::<serde_json::Value>()
        .expect("json");
    let card_text = card_body["text"].as_str().unwrap_or_default();
    assert!(
        card_text.contains("仅支持拒绝"),
        "expected deny-only notice: {card_text}"
    );
    assert!(
        !card_text.contains("abcdefghijklmnopqrstuvwxyz0123456789"),
        "credentials must be redacted from card"
    );
    assert!(
        utf16_len(card_text) <= MAX_MESSAGE_LENGTH,
        "rendered card must fit Telegram 4096 UTF-16 budget"
    );
    let kb_str = card_body["reply_markup"].to_string();
    assert!(kb_str.contains(&format!("approval:deny:{card_a}")));
    assert!(!kb_str.contains(&format!("approval:once:{card_a}")));
    assert!(!kb_str.contains(&format!("approval:session:{card_a}")));
    assert!(!kb_str.contains(&format!("approval:always:{card_a}")));

    // Forged approve tap must be rejected and leave request pending.
    let forged_tap = approval_tap(
        "cb-forged-once",
        &format!("approval:once:{card_a}"),
        Some(111),
        111,
    );
    assert!(adapter
        .handle_approval_callback(&forged_tap)
        .await
        .expect("forged tap handled"));
    assert!(hermes_tools::gateway_approval::has_pending(session_a));

    // Typed /approve must ALSO be rejected for deny-only requests.
    assert!(matches!(
        hermes_tools::gateway_approval::resolve_command(
            session_a,
            "111",
            ApprovalChoice::Once,
            false,
            None,
            &[],
            true,
        ),
        hermes_tools::gateway_approval::CommandResolution::DenyOnly { .. }
    ));

    // Tapping Deny resolves it cleanly.
    let deny_tap = approval_tap(
        "cb-deny-ok",
        &format!("approval:deny:{card_a}"),
        Some(111),
        111,
    );
    assert!(adapter
        .handle_approval_callback(&deny_tap)
        .await
        .expect("deny tap handled"));
    let err = tokio::time::timeout(Duration::from_secs(3), task_a)
        .await
        .expect("deny should unblock turn")
        .expect("join")
        .unwrap_err();
    assert!(err.contains("denied by the user"), "{err}");

    // Case B: Long command WITHOUT ``` sends full command verbatim first, then offers Approve buttons.
    let session_b = "telegram:111:w4-verbatim-above";
    hermes_tools::gateway_approval::clear(session_b);
    let req_b = hermes_tools::gateway_approval::PendingApprovalPrompt {
        numeric_id: 2,
        request_id: "gw-verbatim-2".to_string(),
        session_key: session_b.to_string(),
        command: format!("rm -rf /tmp/v && echo {}", "b".repeat(4500)),
        description: "recursive delete".to_string(),
        pattern_key: "rm_rf".to_string(),
        allow_session: true,
        allow_permanent: true,
        smart_denied: false,
        timeout_secs: 300,
        authority: hermes_tools::gateway_approval::ApprovalAuthority::for_requester("111"),
    };
    let before_count = server.received_requests().await.expect("reqs").len();
    adapter
        .send_gateway_approval_prompt("111", &req_b, None, None)
        .await
        .expect("verbatim + card sent");
    let sent_now: Vec<serde_json::Value> = server
        .received_requests()
        .await
        .expect("reqs")
        .into_iter()
        .skip(before_count)
        .filter(|r| r.url.path() == "/sendMessage")
        .map(|r| r.body_json::<serde_json::Value>().expect("json"))
        .collect();
    assert!(
        sent_now.len() >= 2,
        "expected verbatim command message(s) ahead of card, got {}",
        sent_now.len()
    );
    let final_card = sent_now.last().expect("card");
    assert!(final_card["text"]
        .as_str()
        .unwrap_or_default()
        .contains("完整命令已在上方发送"));
    assert!(final_card["reply_markup"]
        .to_string()
        .contains("approval:once:"));

    hermes_tools::gateway_approval::unregister_interactive_notifier(session_a);
    hermes_tools::gateway_approval::clear(session_a);
    hermes_tools::gateway_approval::clear(session_b);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn w4_p0_4_typed_approve_all_always_and_deny_reason_and_dm_fallback() {
    // Official ref: `official/gateway/slash_commands.py::_handle_approve_command`,
    // `_handle_deny_command`.
    let server = MockServer::start().await;
    mount_telegram_approval_mocks(&server).await;

    let adapter = w4_make_adapter_with_server(&server.uri());
    let gateway = w4_make_gateway(&["999"]);
    gateway.register_adapter("telegram", adapter.clone()).await;
    let _card_guard = adapter.bind_gateway_approval_cards(&gateway);

    let dm_msg = |user_id: &str, text: &str| crate::gateway::IncomingMessage {
        platform: "telegram".to_string(),
        chat_id: "11104".to_string(),
        user_id: user_id.to_string(),
        text: text.to_string(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    };

    // 1. No pending approval: `/approve all always` and `/deny wrong target dir` must NOT
    // fall through to ApproveUser/DenyUser — they must reply no_pending.
    gateway
        .route_message(&dm_msg("11104", "/approve all always"))
        .await
        .expect("route /approve all always");
    gateway
        .route_message(&dm_msg("11104", "/deny wrong target dir"))
        .await
        .expect("route /deny wrong target dir");

    let texts: Vec<String> = server
        .received_requests()
        .await
        .expect("reqs")
        .into_iter()
        .filter(|r| r.url.path() == "/sendMessage")
        .filter_map(|r| r.body_json::<serde_json::Value>().ok())
        .filter_map(|b| b["text"].as_str().map(str::to_string))
        .collect();
    assert!(
        texts
            .iter()
            .filter(|t| t.contains("当前聊天没有等待批准的命令"))
            .count()
            >= 2,
        "expected no-pending replies instead of DM user admin: {texts:?}"
    );

    // 2. With pending blocking request: `/deny wrong target dir` relays reason to waiting turn!
    let session_key = gateway
        .session_manager()
        .compose_session_key("telegram", "11104", "11104");
    hermes_tools::gateway_approval::clear(&session_key);
    let gw_notify = Arc::clone(&gateway);
    hermes_tools::gateway_approval::register_interactive_notifier(
        session_key.clone(),
        hermes_tools::gateway_approval::InteractiveApprovalRegistration {
            authority: hermes_tools::gateway_approval::ApprovalAuthority::for_requester("11104"),
            notify: Arc::new(move |prompt| {
                let gw = Arc::clone(&gw_notify);
                Box::pin(async move {
                    gw.deliver_approval_prompt("telegram", "11104", &prompt, None)
                        .await
                })
            }),
            timeout: Duration::from_secs(5),
            allow_session: true,
            allow_permanent: true,
            smart_denied: false,
        },
    );

    let binding = hermes_tools::gateway_approval::GatewayApprovalBinding {
        session_key: session_key.clone(),
        user_id: "11104".to_string(),
        generation: Default::default(),
        notify: hermes_tools::gateway_approval::notify_with(|_| async { false }),
    };
    let deny_task = tokio::spawn(async move {
        let params = serde_json::json!({"command": "rm -rf /tmp/deny-reason"});
        hermes_tools::gateway_approval::authorise(&binding, "rm -rf /tmp/deny-reason", &params)
            .await
    });

    tokio::time::timeout(Duration::from_secs(3), async {
        while !hermes_tools::gateway_approval::has_pending(&session_key) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("pending request registered");

    gateway
        .route_message(&dm_msg("11104", "/deny wrong target dir"))
        .await
        .expect("route /deny with reason");

    let err = tokio::time::timeout(Duration::from_secs(3), deny_task)
        .await
        .expect("deny should unblock turn")
        .expect("join")
        .unwrap_err();
    assert!(
        err.contains("wrong target dir"),
        "deny reason must reach waiting agent: {err}"
    );
    assert_eq!(
        hermes_tools::gateway_approval::last_deny_reason(&session_key).as_deref(),
        Some("wrong target dir")
    );

    // 3. Two pending blocking requests: `/approve all session always` (`always` wins!) resolves both.
    let b1 = hermes_tools::gateway_approval::GatewayApprovalBinding {
        session_key: session_key.clone(),
        user_id: "11104".to_string(),
        generation: Default::default(),
        notify: hermes_tools::gateway_approval::notify_with(|_| async { false }),
    };
    let b2 = b1.clone();
    let t1 = tokio::spawn(async move {
        hermes_tools::gateway_approval::authorise(
            &b1,
            "echo w4-all-1",
            &serde_json::json!({"command": "echo w4-all-1"}),
        )
        .await
    });
    let t2 = tokio::spawn(async move {
        hermes_tools::gateway_approval::authorise(
            &b2,
            "echo w4-all-2",
            &serde_json::json!({"command": "echo w4-all-2"}),
        )
        .await
    });

    tokio::time::timeout(Duration::from_secs(3), async {
        while hermes_tools::gateway_approval::pending_count(&session_key) < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("both pending requests registered");

    // Ensure card delivery lifted deny_only before typing /approve all session always.
    tokio::time::sleep(Duration::from_millis(50)).await;

    gateway
        .route_message(&dm_msg("11104", "/approve all session always"))
        .await
        .expect("route /approve all session always");

    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), t1)
            .await
            .expect("t1 resumed")
            .expect("join"),
        Ok(())
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), t2)
            .await
            .expect("t2 resumed")
            .expect("join"),
        Ok(())
    );
    let confirm_reqs = server.received_requests().await.expect("reqs");
    assert!(
        confirm_reqs
            .iter()
            .filter(|r| r.url.path() == "/sendMessage")
            .filter_map(|r| r.body_json::<serde_json::Value>().ok())
            .any(|b| b["text"]
                .as_str()
                .unwrap_or_default()
                .contains("已永久批准 2 条待审批命令（始终允许）")),
        "expected 'always' to beat 'session' and resolve all 2 pending commands"
    );

    // 4. Clear single user-id token with no pending approval falls back to DM allowlist admin!
    let admin_dm = crate::gateway::IncomingMessage {
        platform: "telegram".to_string(),
        chat_id: "999".to_string(),
        user_id: "999".to_string(),
        text: "/approve 777888".to_string(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    };
    gateway
        .route_message(&admin_dm)
        .await
        .expect("admin /approve <user_id>");
    let reqs_final = server.received_requests().await.expect("reqs");
    assert!(
        reqs_final
            .iter()
            .filter(|r| r.url.path() == "/sendMessage")
            .filter_map(|r| r.body_json::<serde_json::Value>().ok())
            .any(|b| b["text"].as_str().unwrap_or_default().contains("777888")),
        "admin single user-id /approve with no pending should still allow DM allowlist fallback"
    );

    hermes_tools::gateway_approval::unregister_interactive_notifier(&session_key);
    hermes_tools::gateway_approval::clear(&session_key);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn w4_p0_1_live_poll_gateway_sends_card_and_midturn_tap_unblocks_running_turn() {
    // End-to-end W1 + W4 replay: `poll_gateway` dispatches a turn whose tool call blocks on
    // `gateway_approval::authorise`, `poll_gateway` sends the Telegram inline card, and a
    // subsequent `getUpdates` poll delivers the user's button tap mid-turn to resume it inline.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/deleteWebhook"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"ok": true, "result": true})),
        )
        .mount(&server)
        .await;
    let card_sent = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let card_sent_for_send = Arc::clone(&card_sent);
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(move |_req: &wiremock::Request| {
            card_sent_for_send.store(true, std::sync::atomic::Ordering::SeqCst);
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({
                    "ok": true,
                    "result": {"message_id": 501}
                }))
                .set_delay(Duration::from_millis(60))
        })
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
            "result": {"message_id": 501}
        })))
        .mount(&server)
        .await;

    let card_id_expected = 1u64;
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(serde_json::json!({"offset": 0})))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": [{
                "update_id": 1,
                "message": {
                    "message_id": 1,
                    "date": 0,
                    "chat": {"id": 11105, "type": "private"},
                    "from": {"id": 11105, "is_bot": false, "first_name": "Alice"},
                    "text": "run dangerous"
                }
            }]
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let card_sent_for_poll = Arc::clone(&card_sent);
    let callback_emitted = Arc::new(std::sync::atomic::AtomicBool::new(false));
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(serde_json::json!({"offset": 2})))
        .respond_with(move |_req: &wiremock::Request| {
            if card_sent_for_poll.load(std::sync::atomic::Ordering::SeqCst)
                && !callback_emitted.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "ok": true,
                    "result": [{
                        "update_id": 2,
                        "callback_query": {
                            "id": "cb-live-e2e",
                            "from": {"id": 11105, "is_bot": false, "first_name": "Alice"},
                            "message": {
                                "message_id": 501,
                                "date": 0,
                                "chat": {"id": 11105, "type": "private"}
                            },
                            "data": format!("approval:once:{card_id_expected}")
                        }
                    }]
                }))
            } else {
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"ok": true, "result": []}))
                    .set_delay(Duration::from_millis(15))
            }
        })
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(serde_json::json!({"offset": 3})))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"ok": true, "result": []}))
                .set_delay(Duration::from_millis(30)),
        )
        .mount(&server)
        .await;

    let mut cfg = test_config();
    cfg.allowed_users = vec!["11105".into()];
    cfg.text_batch_delay_ms = 0;
    cfg.polling = true;
    cfg.command_menu_enabled = false;
    let mut adapter = test_adapter(cfg);
    adapter.api_base = server.uri();
    let adapter = Arc::new(adapter);
    adapter.start().await.expect("start adapter");

    let gateway = w4_make_gateway(&[]);
    gateway.register_adapter("telegram", adapter.clone()).await;

    let turn_finished = Arc::new(tokio::sync::Notify::new());
    let turn_done_ref = Arc::clone(&turn_finished);
    let gw_handler = Arc::clone(&gateway);
    gateway
        .set_message_handler_with_context(Arc::new(move |_msgs, ctx| {
            let gw = Arc::clone(&gw_handler);
            let done = Arc::clone(&turn_done_ref);
            Box::pin(async move {
                assert!(
                    gw.has_interactive_approval_card_surface("telegram"),
                    "poll_gateway must register the Telegram interactive card channel"
                );
                let gw_notify = Arc::clone(&gw);
                let chat_id = ctx.chat_id.clone();
                hermes_tools::gateway_approval::register_interactive_notifier(
                    ctx.session_key.clone(),
                    hermes_tools::gateway_approval::InteractiveApprovalRegistration {
                        authority: hermes_tools::gateway_approval::ApprovalAuthority::for_requester(
                            ctx.user_id.clone(),
                        ),
                        notify: Arc::new(move |prompt| {
                            let gw = Arc::clone(&gw_notify);
                            let chat_id = chat_id.clone();
                            Box::pin(async move {
                                gw.deliver_approval_prompt("telegram", &chat_id, &prompt, None)
                                    .await
                            })
                        }),
                        timeout: Duration::from_secs(5),
                        allow_session: true,
                        allow_permanent: true,
                        smart_denied: false,
                    },
                );
                let binding = hermes_tools::gateway_approval::GatewayApprovalBinding {
                    session_key: ctx.session_key.clone(),
                    user_id: ctx.user_id.clone(),
                    generation: ctx.session_generation.clone().unwrap_or_default(),
                    notify: hermes_tools::gateway_approval::notify_with(|_| async { false }),
                };
                hermes_tools::gateway_approval::authorise(
                    &binding,
                    "echo live-e2e-approved",
                    &serde_json::json!({"command": "echo live-e2e-approved"}),
                )
                .await
                .map_err(|e| hermes_core::errors::GatewayError::Platform(e))?;
                done.notify_one();
                Ok("command executed inline".to_string())
            })
        }))
        .await;

    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            biased;
            () = adapter.poll_gateway(&gateway) => panic!("poll_gateway exited unexpectedly"),
            () = turn_finished.notified() => {}
        }
    })
    .await
    .expect("live poll_gateway turn should complete after mid-turn approval tap");

    let session_key = gateway
        .session_manager()
        .compose_session_key("telegram", "11105", "11105");
    hermes_tools::gateway_approval::unregister_interactive_notifier(&session_key);
    hermes_tools::gateway_approval::clear(&session_key);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn p1_1_early_callback_during_inflight_send_resolves_card() {
    // Regression test for P1-1: approval_state and card metadata must be reserved BEFORE
    // send_text_with_keyboard returns, so an early tap arriving while sendMessage is still
    // in flight resolves the approval instead of answering "Approval already resolved".
    let server = MockServer::start().await;
    let send_entered = Arc::new(tokio::sync::Notify::new());
    let send_entered_mock = Arc::clone(&send_entered);
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(move |_req: &wiremock::Request| {
            send_entered_mock.notify_one();
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({
                    "ok": true,
                    "result": {"message_id": 601}
                }))
                .set_delay(Duration::from_millis(250))
        })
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
            "result": {"message_id": 601}
        })))
        .mount(&server)
        .await;

    let adapter = w4_make_adapter_with_server(&server.uri());
    let gateway = w4_make_gateway(&[]);
    gateway.register_adapter("telegram", adapter.clone()).await;
    let _card_guard = adapter.bind_gateway_approval_cards(&gateway);

    let session_key = "telegram:111:p1-1-early-tap";
    hermes_tools::gateway_approval::clear(session_key);

    let gw_notify = Arc::clone(&gateway);
    hermes_tools::gateway_approval::register_interactive_notifier(
        session_key,
        hermes_tools::gateway_approval::InteractiveApprovalRegistration {
            authority: hermes_tools::gateway_approval::ApprovalAuthority::for_requester("111"),
            notify: Arc::new(move |prompt| {
                let gw = Arc::clone(&gw_notify);
                Box::pin(async move {
                    gw.deliver_approval_prompt("telegram", "111", &prompt, None)
                        .await
                })
            }),
            timeout: Duration::from_secs(5),
            allow_session: true,
            allow_permanent: true,
            smart_denied: false,
        },
    );

    let binding = hermes_tools::gateway_approval::GatewayApprovalBinding {
        session_key: session_key.to_string(),
        user_id: "111".to_string(),
        generation: Default::default(),
        notify: hermes_tools::gateway_approval::notify_with(|_| async { false }),
    };

    let auth_handle = tokio::spawn(async move {
        hermes_tools::gateway_approval::authorise(
            &binding,
            "rm -rf /tmp/p1-1-race",
            &serde_json::json!({"command": "rm -rf /tmp/p1-1-race"}),
        )
        .await
    });

    // Wait until sendMessage has reached the mock server (while its 250ms HTTP response is
    // still in flight!) and immediately fire the callback tap.
    tokio::time::timeout(Duration::from_secs(2), send_entered.notified())
        .await
        .expect("sendMessage should be in flight");

    let query: CallbackQuery = serde_json::from_value(serde_json::json!({
        "id": "cb-early-race",
        "from": {"id": 111, "is_bot": false, "first_name": "Alice"},
        "message": {
            "message_id": 601,
            "date": 0,
            "chat": {"id": 111, "type": "private"}
        },
        "data": "approval:once:1"
    }))
    .expect("valid callback query");
    assert!(
        adapter
            .handle_approval_callback(&query)
            .await
            .expect("handle callback"),
        "early callback must be handled"
    );

    let outcome = tokio::time::timeout(Duration::from_secs(3), auth_handle)
        .await
        .expect("authorise should unblock after early tap")
        .expect("authorise task join");
    assert!(outcome.is_ok(), "early tap should approve inline: {outcome:?}");

    let reqs = server.received_requests().await.expect("requests");
    let answer_body = reqs
        .iter()
        .find(|r| r.url.path() == "/answerCallbackQuery")
        .expect("answerCallbackQuery call")
        .body_json::<serde_json::Value>()
        .expect("json");
    assert_eq!(answer_body["text"], "已批准");

    hermes_tools::gateway_approval::unregister_interactive_notifier(session_key);
    hermes_tools::gateway_approval::clear(session_key);
}

#[tokio::test]
async fn p1_1_send_failure_rolls_back_reserved_approval_state_and_meta() {
    // Regression test for P1-1: if send_text_with_keyboard fails, reserved approval_state
    // and card metadata must be rolled back cleanly.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(500).set_body_json(serde_json::json!({
            "ok": false,
            "description": "Internal Server Error"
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

    let adapter = w4_make_adapter_with_server(&server.uri());
    let prompt = hermes_tools::gateway_approval::PendingApprovalPrompt {
        numeric_id: 42,
        request_id: "gw-42".to_string(),
        session_key: "telegram:111:rollback".to_string(),
        command: "rm -rf /tmp/rollback".to_string(),
        description: "dangerous".to_string(),
        pattern_key: "rm -rf".to_string(),
        allow_session: true,
        allow_permanent: true,
        smart_denied: false,
        timeout_secs: 300,
        authority: hermes_tools::gateway_approval::ApprovalAuthority::for_requester("111"),
    };

    let send_res = adapter
        .send_gateway_approval_prompt("111", &prompt, None, None)
        .await;
    assert!(send_res.is_err(), "sendMessage 500 must return Err");

    // Both approval_state and APPROVAL_CARD_META must have been rolled back.
    assert!(
        adapter
            .peek_approval_card(1, 111)
            .expect("peek state")
            .is_none(),
        "approval_state entry must be rolled back on send failure"
    );
    assert!(
        peek_approval_card_meta(adapter.approval_adapter_key(), 1).is_none(),
        "APPROVAL_CARD_META entry must be rolled back on send failure"
    );

    let query: CallbackQuery = serde_json::from_value(serde_json::json!({
        "id": "cb-after-rollback",
        "from": {"id": 111, "is_bot": false, "first_name": "Alice"},
        "message": {
            "message_id": 602,
            "date": 0,
            "chat": {"id": 111, "type": "private"}
        },
        "data": "approval:once:1"
    }))
    .expect("valid callback query");
    assert!(adapter
        .handle_approval_callback(&query)
        .await
        .expect("handle callback"));
    let reqs = server.received_requests().await.expect("requests");
    let answer_body = reqs
        .iter()
        .find(|r| r.url.path() == "/answerCallbackQuery")
        .expect("answerCallbackQuery")
        .body_json::<serde_json::Value>()
        .expect("json");
    assert_eq!(answer_body["text"], "该审批已处理");
}

#[derive(Default)]
struct LivePollBusyControl {
    interrupts: std::sync::Mutex<Vec<String>>,
    steers: std::sync::Mutex<Vec<String>>,
    interrupt_notify: tokio::sync::Notify,
    steer_notify: tokio::sync::Notify,
}

impl crate::session_control::ActiveSessionControl for LivePollBusyControl {
    fn interrupt(&self, message: &str) {
        self.interrupts.lock().unwrap().push(message.to_string());
        self.interrupt_notify.notify_waiters();
    }

    fn redirect(&self, message: &str) -> Option<String> {
        self.interrupt(message);
        None
    }

    fn steer(&self, message: &str) -> bool {
        self.steers.lock().unwrap().push(message.to_string());
        self.steer_notify.notify_waiters();
        true
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn p1_5_live_telegram_same_lane_followup_queue_cleared_by_stop_and_midturn_steer_reaches_coordinator() {
    // Regression test for P1-5 + MIDTURN-spec:
    // 1. Same-lane plain follow-up arrives while turn 1 is active -> admitted immediately to
    //    BusySessionCoordinator (queue mode) rather than stuck in TelegramPollDispatcher.pending_lanes.
    // 2. `/steer` arrives mid-turn on live Telegram -> bypasses lane and reaches ActiveSessionControl.steer().
    // 3. `/stop` arrives mid-turn -> interrupts active turn AND clears both BusySessionCoordinator
    //    pending queue and TelegramPollDispatcher pending_lanes so queued follow-up never runs!
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 701, "date": 0, "chat": {"id": 22201, "type": "private"} }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sendChatAction"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": true
        })))
        .mount(&server)
        .await;

    // Batch 1: turn 1 message
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(serde_json::json!({"offset": 0})))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": [{
                "update_id": 1,
                "message": {
                    "message_id": 1,
                    "date": 0,
                    "chat": {"id": 22201, "type": "private"},
                    "from": {"id": 22201, "is_bot": false, "first_name": "Bob"},
                    "text": "turn one"
                }
            }]
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let turn_started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let followups_sent = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_sent = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let turn_started_p = turn_started.clone();
    let followups_sent_p = followups_sent.clone();
    let stop_sent_p = stop_sent.clone();
    let control = Arc::new(LivePollBusyControl::default());
    let control_for_poll = control.clone();

    // Batch 2: once turn 1 is active, send a plain follow-up AND a mid-turn `/steer`
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(serde_json::json!({"offset": 2})))
        .respond_with(move |_req: &wiremock::Request| {
            if turn_started_p.load(std::sync::atomic::Ordering::SeqCst)
                && !followups_sent_p.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "ok": true,
                    "result": [
                        {
                            "update_id": 2,
                            "message": {
                                "message_id": 2,
                                "date": 1,
                                "chat": {"id": 22201, "type": "private"},
                                "from": {"id": 22201, "is_bot": false, "first_name": "Bob"},
                                "text": "queued follow up that stop must discard"
                            }
                        },
                        {
                            "update_id": 3,
                            "message": {
                                "message_id": 3,
                                "date": 2,
                                "chat": {"id": 22201, "type": "private"},
                                "from": {"id": 22201, "is_bot": false, "first_name": "Bob"},
                                "text": "/steer adjust mid turn"
                            }
                        }
                    ]
                }))
            } else {
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"ok": true, "result": []}))
                    .set_delay(Duration::from_millis(15))
            }
        })
        .mount(&server)
        .await;

    // Batch 3: once `/steer` landed on ActiveSessionControl, emit `/stop`
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(serde_json::json!({"offset": 4})))
        .respond_with(move |_req: &wiremock::Request| {
            let steered = !control_for_poll.steers.lock().unwrap().is_empty();
            if steered && !stop_sent_p.swap(true, std::sync::atomic::Ordering::SeqCst) {
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "ok": true,
                    "result": [{
                        "update_id": 4,
                        "message": {
                            "message_id": 4,
                            "date": 3,
                            "chat": {"id": 22201, "type": "private"},
                            "from": {"id": 22201, "is_bot": false, "first_name": "Bob"},
                            "text": "/stop"
                        }
                    }]
                }))
            } else {
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"ok": true, "result": []}))
                    .set_delay(Duration::from_millis(15))
            }
        })
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(serde_json::json!({"offset": 5})))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"ok": true, "result": []}))
                .set_delay(Duration::from_millis(20)),
        )
        .mount(&server)
        .await;

    let mut cfg = test_config();
    cfg.allowed_users = vec!["22201".into()];
    cfg.text_batch_delay_ms = 0;
    cfg.polling = true;
    cfg.command_menu_enabled = false;
    let adapter = Arc::new(
        TelegramAdapter::new(cfg)
            .expect("adapter")
            .with_api_base_for_test(server.uri()),
    );
    adapter.start().await.expect("start adapter");

    let sessions = Arc::new(crate::SessionManager::new(
        crate::session::SessionConfig::default(),
    ));
    let mut dm = crate::DmManager::with_ignore_behavior();
    dm.authorize_user_for_platform("telegram", "22201");
    let mut gw_cfg = crate::gateway::GatewayConfig::default();
    gw_cfg.display.busy_input_mode = Some("queue".into());
    gw_cfg.telegram_followup_grace_secs = Some(0.0);
    let gateway = Arc::new(crate::Gateway::new(sessions, dm, gw_cfg));
    gateway.register_adapter("telegram", adapter.clone()).await;

    let seen_prompts = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen_h = seen_prompts.clone();
    let turn_started_h = turn_started.clone();
    let control_h = control.clone();
    gateway
        .set_message_handler_with_context(Arc::new(move |msgs, ctx| {
            let seen_h = seen_h.clone();
            let turn_started_h = turn_started_h.clone();
            let control_h = control_h.clone();
            Box::pin(async move {
                let text = msgs
                    .iter()
                    .rev()
                    .find(|m| m.role == hermes_core::types::MessageRole::User)
                    .and_then(|m| m.content.clone())
                    .unwrap_or_default();
                seen_h.lock().unwrap().push(text.clone());
                if text == "turn one" {
                    if let Some(reg) = ctx.busy_control {
                        let _ = reg.attach(control_h.clone()).await;
                    }
                    turn_started_h.store(true, std::sync::atomic::Ordering::SeqCst);
                    // Wait until `/stop` interrupts us
                    if control_h.interrupts.lock().unwrap().is_empty() {
                        control_h.interrupt_notify.notified().await;
                    }
                }
                Ok(format!("handled:{text}"))
            })
        }))
        .await;

    let adapter_poll = adapter.clone();
    let gateway_poll = gateway.clone();
    let poll_handle = tokio::spawn(async move { adapter_poll.poll_gateway(&gateway_poll).await });

    // Wait for `/stop` to interrupt turn 1, then give a brief settle window to verify the
    // queued follow-up does NOT run after `/stop`.
    tokio::time::timeout(Duration::from_secs(5), async {
        while control.interrupts.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("/stop should interrupt live turn 1");

    tokio::time::sleep(Duration::from_millis(150)).await;
    adapter.stop().await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(3), poll_handle).await;

    assert_eq!(
        control.steers.lock().unwrap().as_slice(),
        ["adjust mid turn"],
        "live Telegram `/steer` must reach ActiveSessionControl mid-turn"
    );
    assert_eq!(
        seen_prompts.lock().unwrap().as_slice(),
        ["turn one"],
        "queued follow-up must be cleared by `/stop` and never execute after turn 1"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn p1_5_live_telegram_same_lane_plain_followup_reaches_interrupt_and_steer_modes_midturn() {
    // Verify both `interrupt` and `steer` modes receive same-lane plain follow-ups mid-turn
    // through live Telegram poll_gateway (not blocked behind active turn in pending_lanes).
    for mode in ["interrupt", "steer"] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/sendMessage"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "result": { "message_id": 710, "date": 0, "chat": {"id": 22202, "type": "private"} }
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/sendChatAction"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "result": true
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/getUpdates"))
            .and(body_partial_json(serde_json::json!({"offset": 0})))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "result": [{
                    "update_id": 1,
                    "message": {
                        "message_id": 1,
                        "date": 0,
                        "chat": {"id": 22202, "type": "private"},
                        "from": {"id": 22202, "is_bot": false, "first_name": "Cara"},
                        "text": "initial turn"
                    }
                }]
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;

        let turn_started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let followup_emitted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let turn_started_p = turn_started.clone();
        let followup_emitted_p = followup_emitted.clone();

        Mock::given(method("POST"))
            .and(path("/getUpdates"))
            .and(body_partial_json(serde_json::json!({"offset": 2})))
            .respond_with(move |_req: &wiremock::Request| {
                if turn_started_p.load(std::sync::atomic::Ordering::SeqCst)
                    && !followup_emitted_p.swap(true, std::sync::atomic::Ordering::SeqCst)
                {
                    ResponseTemplate::new(200).set_body_json(serde_json::json!({
                        "ok": true,
                        "result": [{
                            "update_id": 2,
                            "message": {
                                "message_id": 2,
                                "date": 5,
                                "chat": {"id": 22202, "type": "private"},
                                "from": {"id": 22202, "is_bot": false, "first_name": "Cara"},
                                "text": "plain midturn followup"
                            }
                        }]
                    }))
                } else {
                    ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({"ok": true, "result": []}))
                        .set_delay(Duration::from_millis(15))
                }
            })
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/getUpdates"))
            .and(body_partial_json(serde_json::json!({"offset": 3})))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"ok": true, "result": []}))
                    .set_delay(Duration::from_millis(20)),
            )
            .mount(&server)
            .await;

        let mut cfg = test_config();
        cfg.allowed_users = vec!["22202".into()];
        cfg.text_batch_delay_ms = 0;
        cfg.polling = true;
        cfg.command_menu_enabled = false;
        let adapter = Arc::new(
            TelegramAdapter::new(cfg)
                .expect("adapter")
                .with_api_base_for_test(server.uri()),
        );
        adapter.start().await.expect("start adapter");

        let sessions = Arc::new(crate::SessionManager::new(
            crate::session::SessionConfig::default(),
        ));
        let mut dm = crate::DmManager::with_ignore_behavior();
        dm.authorize_user_for_platform("telegram", "22202");
        let mut gw_cfg = crate::gateway::GatewayConfig::default();
        gw_cfg.display.busy_input_mode = Some(mode.into());
        gw_cfg.telegram_followup_grace_secs = Some(0.0);
        let gateway = Arc::new(crate::Gateway::new(sessions, dm, gw_cfg));
        gateway.register_adapter("telegram", adapter.clone()).await;

        let control = Arc::new(LivePollBusyControl::default());
        let release = Arc::new(tokio::sync::Notify::new());
        let turn_started_h = turn_started.clone();
        let control_h = control.clone();
        let release_h = release.clone();
        gateway
            .set_message_handler_with_context(Arc::new(move |msgs, ctx| {
                let turn_started_h = turn_started_h.clone();
                let control_h = control_h.clone();
                let release_h = release_h.clone();
                Box::pin(async move {
                    let text = msgs
                        .iter()
                        .rev()
                        .find(|m| m.role == hermes_core::types::MessageRole::User)
                        .and_then(|m| m.content.clone())
                        .unwrap_or_default();
                    if text == "initial turn" {
                        if let Some(reg) = ctx.busy_control {
                            let _ = reg.attach(control_h).await;
                        }
                        turn_started_h.store(true, std::sync::atomic::Ordering::SeqCst);
                        release_h.notified().await;
                    }
                    Ok(format!("ok:{text}"))
                })
            }))
            .await;

        let adapter_poll = adapter.clone();
        let gateway_poll = gateway.clone();
        let poll_handle = tokio::spawn(async move { adapter_poll.poll_gateway(&gateway_poll).await });

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let hit = if mode == "interrupt" {
                    !control.interrupts.lock().unwrap().is_empty()
                } else {
                    !control.steers.lock().unwrap().is_empty()
                };
                if hit {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("plain follow-up must reach {mode} handler mid-turn"));

        if mode == "interrupt" {
            assert_eq!(
                control.interrupts.lock().unwrap().as_slice(),
                ["plain midturn followup"]
            );
        } else {
            assert_eq!(
                control.steers.lock().unwrap().as_slice(),
                ["plain midturn followup"]
            );
        }

        release.notify_one();
        adapter.stop().await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(3), poll_handle).await;
    }
}

#[tokio::test]
async fn telegram_adapter_never_calls_send_or_edit_with_empty_or_whitespace_text() {
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    // If any HTTP call were issued, Telegram would return 400 Bad Request: message text is empty.
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "ok": false,
            "error_code": 400,
            "description": "Bad Request: message text is empty"
        })))
        .mount(&server)
        .await;

    let adapter = w4_make_adapter_with_server(&server.uri());

    for blank in ["", "   ", "\n\t  \r\n"] {
        assert!(adapter
            .send_text("12345", blank, None, None)
            .await
            .expect("send_text blank must succeed as no-op")
            .is_empty());
        adapter
            .send_message("12345", blank, None)
            .await
            .expect("send_message blank must succeed as no-op");
        adapter
            .send_message_with_options("12345", blank, None, SendMessageOptions::default())
            .await
            .expect("send_message_with_options blank must succeed as no-op");
        assert!(adapter
            .send_message_tracked("12345", blank, None, SendMessageOptions::default())
            .await
            .expect("send_message_tracked blank must succeed as no-op")
            .is_none());
        adapter
            .edit_text("12345", "99", blank, None)
            .await
            .expect("edit_text blank must succeed as no-op");
        adapter
            .send_or_update_status("12345", "progress", blank, None)
            .await
            .expect("send_or_update_status blank must succeed as no-op");
    }

    let requests = server.received_requests().await.expect("requests");
    assert!(
        requests.is_empty(),
        "TelegramAdapter must make ZERO HTTP requests for empty/whitespace text, got: {}",
        requests.len()
    );
}

#[test]
fn exec_approval_card_renders_without_raw_markdown_asterisks() {
    let (card, truncated) = render_exec_approval_card(
        "rm -rf /tmp/demo",
        "递归删除文件或目录",
        false,
        true,
        300,
    );
    assert!(!truncated);
    assert!(card.contains("Hermes 请求执行需要你确认的命令"));
    assert!(card.contains("拦截原因：递归删除文件或目录"));
    assert!(
        !card.contains('*'),
        "approval card must not embed any literal asterisks: {card:?}"
    );
    let escaped = crate::format::to_telegram_markdown_v2(&card);
    assert!(
        !escaped.contains(r"\*"),
        "MarkdownV2-escaped card must not contain literal escaped asterisks: {escaped:?}"
    );
}
