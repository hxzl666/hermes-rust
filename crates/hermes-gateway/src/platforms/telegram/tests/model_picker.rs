use crate::dm::DmManager;
use crate::gateway::{
    collect_configured_provider_models, Gateway, GatewayConfig,
    IncomingMessage as GatewayIncomingMessage,
};
use crate::session::SessionManager;
use hermes_config::session::SessionConfig;
use hermes_config::LlmProviderConfig;

fn picker_callback_query(
    id: &str,
    data: &str,
    chat_id: Option<i64>,
    from_id: i64,
    msg_id: i64,
) -> CallbackQuery {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "from": {
            "id": from_id,
            "is_bot": false,
            "first_name": "Tester",
            "username": "tester"
        },
        "message": chat_id.map(|cid| serde_json::json!({
            "message_id": msg_id,
            "chat": {
                "id": cid,
                "type": if cid < 0 { "supergroup" } else { "private" }
            },
            "text": "Select a model:"
        })),
        "data": data
    }))
    .expect("picker callback query json")
}

fn build_picker_gateway(
    models: Vec<ModelPickerOption>,
    default_model: Option<&str>,
    persist: bool,
    config_path: Option<String>,
) -> Gateway {
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("42");
    let cfg = GatewayConfig {
        model: default_model.map(str::to_string),
        model_switch_persist_by_default: persist,
        model_switch_config_path: config_path,
        available_models: models,
        ..GatewayConfig::default()
    };
    Gateway::new(sessions, dm, cfg)
}

#[test]
fn parse_model_picker_callback_handles_valid_and_invalid_tokens() {
    assert_eq!(
        parse_model_picker_callback("mp:s:1:0"),
        Some(ModelPickerCallbackAction::Select {
            picker_id: 1,
            index: 0,
        })
    );
    assert_eq!(
        parse_model_picker_callback("mp:p:42:2"),
        Some(ModelPickerCallbackAction::Page {
            picker_id: 42,
            page: 2,
        })
    );
    assert_eq!(
        parse_model_picker_callback("mp:n:7"),
        Some(ModelPickerCallbackAction::Noop { picker_id: 7 })
    );
    for invalid in [
        "",
        "approval:once:1",
        "mp:x:1:0",
        "mp:s:abc:0",
        "mp:s:1:0:extra",
        "mp:p:1",
        "mp:n:1:extra",
    ] {
        assert_eq!(parse_model_picker_callback(invalid), None, "{invalid:?}");
    }
}

#[test]
fn collect_configured_provider_models_merges_default_and_models_deterministically() {
    let mut providers = HashMap::new();
    let sydney_models: Vec<String> = (1..=23).map(|i| format!("sydney-model-{i:02}")).collect();
    providers.insert(
        "sydney".to_string(),
        LlmProviderConfig {
            model: Some("sydney-model-01".to_string()),
            models: sydney_models,
            ..LlmProviderConfig::default()
        },
    );
    providers.insert(
        "Alpha".to_string(),
        LlmProviderConfig {
            model: Some("fast-1".to_string()),
            models: vec!["FAST-1".to_string(), "alpha:custom-2".to_string()],
            ..LlmProviderConfig::default()
        },
    );
    providers.insert("empty".to_string(), LlmProviderConfig::default());

    let collected = collect_configured_provider_models(&providers);
    assert_eq!(collected.len(), 25);
    assert_eq!(collected[0].spec, "Alpha:fast-1");
    assert_eq!(collected[1].spec, "alpha:custom-2");
    assert_eq!(collected[2].spec, "sydney:sydney-model-01");
    assert_eq!(collected[24].spec, "sydney:sydney-model-23");
}

#[tokio::test]
async fn telegram_model_no_args_renders_inline_keyboard_with_current_marked() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 77 }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let mut adapter = test_adapter(test_config());
    adapter.api_base = server.uri();
    let adapter = Arc::new(adapter);

    let models = vec![
        ModelPickerOption {
            provider: "sydney".into(),
            model: "alpha".into(),
            spec: "sydney:alpha".into(),
            is_current: false,
        },
        ModelPickerOption {
            provider: "sydney".into(),
            model: "beta".into(),
            spec: "sydney:beta".into(),
            is_current: false,
        },
        ModelPickerOption {
            provider: "sydney".into(),
            model: "gamma".into(),
            spec: "sydney:gamma".into(),
            is_current: false,
        },
    ];
    let gw = build_picker_gateway(models, Some("sydney:beta"), false, None);
    gw.register_adapter("telegram", adapter).await;

    let incoming = GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: "/model".into(),
        message_id: Some("10".into()),
        thread_id: None,
        is_dm: true,
    };
    gw.route_message(&incoming).await.expect("route /model");

    let reqs = server.received_requests().await.expect("reqs");
    assert_eq!(reqs.len(), 1);
    let body: Value = reqs[0].body_json().expect("json");
    let kb = body
        .pointer("/reply_markup/inline_keyboard")
        .and_then(Value::as_array)
        .expect("inline keyboard");
    assert_eq!(kb.len(), 3);
    assert_eq!(kb[1][0]["text"].as_str(), Some("✓ beta"));
    for (idx, row) in kb.iter().enumerate() {
        let cb = row[0]["callback_data"].as_str().expect("cb");
        assert!(cb.len() <= TELEGRAM_CALLBACK_DATA_MAX_BYTES);
        assert_eq!(
            parse_model_picker_callback(cb),
            Some(ModelPickerCallbackAction::Select {
                picker_id: 1,
                index: idx,
            })
        );
    }
}

#[tokio::test]
async fn telegram_model_picker_callback_switches_model_answers_and_edits_message() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 77 }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/answerCallbackQuery"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": true
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/editMessageText"))
        .and(JsonFieldAbsent("reply_markup"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 77 }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let mut adapter = test_adapter(test_config());
    adapter.api_base = server.uri();
    let adapter = Arc::new(adapter);

    let dir = tempfile::tempdir().expect("tempdir");
    let cfg_path = dir.path().join("config.yaml");
    std::fs::write(&cfg_path, "model: sydney:alpha\n").expect("seed config");

    let models = vec![
        ModelPickerOption {
            provider: "sydney".into(),
            model: "alpha".into(),
            spec: "sydney:alpha".into(),
            is_current: false,
        },
        ModelPickerOption {
            provider: "sydney".into(),
            model: "beta".into(),
            spec: "sydney:beta".into(),
            is_current: false,
        },
    ];
    let gw = build_picker_gateway(
        models,
        Some("sydney:alpha"),
        true,
        Some(cfg_path.to_string_lossy().to_string()),
    );
    gw.register_adapter("telegram", adapter.clone()).await;

    gw.route_message(&GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: "/model".into(),
        message_id: Some("10".into()),
        thread_id: None,
        is_dm: true,
    })
    .await
    .expect("route /model");

    let query = picker_callback_query("cb-select-1", "mp:s:1:1", Some(42), 42, 77);
    assert!(adapter
        .handle_model_picker_callback(&gw, &query)
        .await
        .expect("handle callback"));

    assert_eq!(
        gw.effective_model_for_session("telegram", "42", "42").await.as_deref(),
        Some("sydney:beta")
    );
    let saved = std::fs::read_to_string(&cfg_path).expect("read config");
    assert!(saved.contains("sydney:beta"), "expected persisted model, got: {saved}");

    let reqs = server.received_requests().await.expect("reqs");
    let edit_req = reqs
        .iter()
        .find(|r| r.url.path() == "/editMessageText")
        .expect("editMessageText");
    let edit_body: Value = edit_req.body_json().expect("edit json");
    assert_eq!(edit_body["message_id"], 77);
    assert!(edit_body["text"]
        .as_str()
        .unwrap_or_default()
        .contains("🔀 已切换模型：sydney:beta"));
    let ans_req = reqs
        .iter()
        .find(|r| r.url.path() == "/answerCallbackQuery")
        .expect("answerCallbackQuery");
    let ans_body: Value = ans_req.body_json().expect("ans json");
    assert_eq!(ans_body["callback_query_id"], "cb-select-1");
    assert!(ans_body["text"]
        .as_str()
        .unwrap_or_default()
        .contains("已切换至 sydney:beta"));
}

#[tokio::test]
async fn telegram_model_picker_pagination_handles_more_than_20_models_and_64_byte_limit() {
    let server = MockServer::start().await;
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
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 88 }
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

    let mut adapter = test_adapter(test_config());
    adapter.api_base = server.uri();
    let adapter = Arc::new(adapter);

    let long_model = format!("accounts/org/models/{}", "x".repeat(95));
    let long_spec = format!("very-long-custom-provider:{long_model}");
    assert!(long_spec.len() > 110);

    let mut models: Vec<ModelPickerOption> = (0..24)
        .map(|i| ModelPickerOption {
            provider: "very-long-custom-provider".into(),
            model: format!("model-{i:02}"),
            spec: format!("very-long-custom-provider:model-{i:02}"),
            is_current: false,
        })
        .collect();
    models.push(ModelPickerOption {
        provider: "very-long-custom-provider".into(),
        model: long_model,
        spec: long_spec.clone(),
        is_current: false,
    });

    let gw = build_picker_gateway(models, None, false, None);
    gw.register_adapter("telegram", adapter.clone()).await;

    gw.route_message(&GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: "/model".into(),
        message_id: Some("10".into()),
        thread_id: None,
        is_dm: true,
    })
    .await
    .expect("route /model");

    // Verify page 0 has 10 models + nav row + refresh row and all callback_data <= 64 bytes.
    let reqs = server.received_requests().await.expect("reqs");
    let send_body: Value = reqs[0].body_json().expect("send json");
    let kb0 = send_body["reply_markup"]["inline_keyboard"]
        .as_array()
        .expect("kb0");
    assert_eq!(kb0.len(), 12);
    for row in kb0 {
        for btn in row.as_array().expect("row") {
            let cb = btn["callback_data"].as_str().expect("cb");
            assert!(cb.len() <= TELEGRAM_CALLBACK_DATA_MAX_BYTES);
        }
    }
    assert_eq!(kb0[10][0]["text"], "1/3");
    assert_eq!(kb0[10][1]["text"], "下一页 ▶");
    assert_eq!(kb0[11][0]["text"], "🔄 刷新列表");
    assert_eq!(kb0[11][0]["callback_data"], "mp:r:1");

    // Tap Next -> page 1 (2/3)
    let page_q = picker_callback_query("cb-page-1", "mp:p:1:1", Some(42), 42, 88);
    assert!(adapter
        .handle_model_picker_callback(&gw, &page_q)
        .await
        .expect("page 1"));
    // Tap Noop on indicator
    let noop_q = picker_callback_query("cb-noop", "mp:n:1", Some(42), 42, 88);
    assert!(adapter
        .handle_model_picker_callback(&gw, &noop_q)
        .await
        .expect("noop"));
    // Tap model index 24 (the 110+ char model)
    let sel_q = picker_callback_query("cb-sel-24", "mp:s:1:24", Some(42), 42, 88);
    assert!(adapter
        .handle_model_picker_callback(&gw, &sel_q)
        .await
        .expect("select 24"));

    assert_eq!(
        gw.effective_model_for_session("telegram", "42", "42").await.as_deref(),
        Some(long_spec.as_str())
    );
}

#[tokio::test]
async fn telegram_model_picker_callback_rejects_foreign_chat_and_expired_card() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 91 }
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
            "result": { "message_id": 91 }
        })))
        .mount(&server)
        .await;

    let mut adapter = test_adapter(test_config());
    adapter.api_base = server.uri();
    let adapter = Arc::new(adapter);

    let models = vec![ModelPickerOption {
        provider: "sydney".into(),
        model: "alpha".into(),
        spec: "sydney:alpha".into(),
        is_current: false,
    }];
    let gw = build_picker_gateway(models, Some("sydney:orig"), false, None);
    gw.register_adapter("telegram", adapter.clone()).await;

    gw.route_message(&GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: "/model".into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    })
    .await
    .expect("route /model");

    // Foreign chat tap must be rejected and leave card intact for chat 42.
    let foreign = picker_callback_query("cb-foreign", "mp:s:1:0", Some(999), 999, 91);
    assert!(adapter
        .handle_model_picker_callback(&gw, &foreign)
        .await
        .expect("foreign handled"));
    assert_eq!(
        gw.effective_model_for_session("telegram", "42", "42").await.as_deref(),
        Some("sydney:orig")
    );

    // Stale message_id tap (e.g. old pre-restart card sharing picker_id=1) must be rejected.
    let stale_msg = picker_callback_query("cb-stale-msg", "mp:s:1:0", Some(42), 42, 12);
    assert!(adapter
        .handle_model_picker_callback(&gw, &stale_msg)
        .await
        .expect("stale msg handled"));
    assert_eq!(
        gw.effective_model_for_session("telegram", "42", "42").await.as_deref(),
        Some("sydney:orig")
    );

    // Tap with missing query.message (`tap_message_id == None`, P2-F1) must also be rejected.
    let mut no_msg_query = picker_callback_query("cb-none-msg", "mp:s:1:0", Some(42), 42, 91);
    no_msg_query.message = None;
    assert!(adapter
        .handle_model_picker_callback(&gw, &no_msg_query)
        .await
        .expect("none msg handled"));
    assert_eq!(
        gw.effective_model_for_session("telegram", "42", "42").await.as_deref(),
        Some("sydney:orig")
    );

    // Pending in-flight send (`card_message_id == None`, P2-F1) must reject callbacks too.
    {
        let mut state = adapter.model_picker_state.lock().expect("lock");
        if let Some(entry) = state.get_mut(&1) {
            entry.card_message_id = None;
        }
    }
    let while_inflight = picker_callback_query("cb-inflight", "mp:s:1:0", Some(42), 42, 91);
    assert!(adapter
        .handle_model_picker_callback(&gw, &while_inflight)
        .await
        .expect("inflight handled"));
    assert_eq!(
        gw.effective_model_for_session("telegram", "42", "42").await.as_deref(),
        Some("sydney:orig")
    );
    // Restore card_message_id=91 for the legit check below.
    {
        let mut state = adapter.model_picker_state.lock().expect("lock");
        if let Some(entry) = state.get_mut(&1) {
            entry.card_message_id = Some(91);
        }
    }

    // Real chat 42 with matching card message_id=91 can still use picker_id 1.
    let legit = picker_callback_query("cb-legit", "mp:s:1:0", Some(42), 42, 91);
    assert!(adapter
        .handle_model_picker_callback(&gw, &legit)
        .await
        .expect("legit handled"));
    assert_eq!(
        gw.effective_model_for_session("telegram", "42", "42").await.as_deref(),
        Some("sydney:alpha")
    );
}

#[test]
fn telegram_model_picker_works_in_group_with_require_mention() {
    let mut cfg = test_config();
    cfg.require_mention = true;
    cfg.bot_username = Some("HermesBot".into());
    cfg.allowed_chats = vec!["-100500".into()];
    cfg.allowed_users = vec!["42".into()];
    let adapter = test_adapter(cfg);

    let ok_update = Update {
        update_id: 1,
        message: None,
        callback_query: Some(picker_callback_query("q1", "mp:s:1:0", Some(-100500), 42, 55)),
    };
    assert!(adapter.should_process_update(&ok_update));

    let bad_user = Update {
        update_id: 2,
        message: None,
        callback_query: Some(picker_callback_query("q2", "mp:s:1:0", Some(-100500), 999, 55)),
    };
    assert!(!adapter.should_process_update(&bad_user));

    let bad_chat = Update {
        update_id: 3,
        message: None,
        callback_query: Some(picker_callback_query("q3", "mp:s:1:0", Some(-100999), 42, 55)),
    };
    assert!(!adapter.should_process_update(&bad_chat));
}

#[tokio::test]
async fn telegram_model_with_args_text_path_unchanged_and_fallback_when_empty() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .and(JsonFieldAbsent("reply_markup"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 12 }
        })))
        .expect(2)
        .mount(&server)
        .await;

    let mut adapter = test_adapter(test_config());
    adapter.api_base = server.uri();
    let adapter = Arc::new(adapter);

    let gw = build_picker_gateway(Vec::new(), Some("sydney:init"), false, None);
    gw.register_adapter("telegram", adapter).await;

    // Empty available_models -> plain-text fallback
    gw.route_message(&GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: "/model".into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    })
    .await
    .expect("fallback /model");

    // /model <name> --session -> direct text switch, no keyboard
    gw.route_message(&GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: "/model beans:glm-5 --session".into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    })
    .await
    .expect("direct /model");

    assert_eq!(
        gw.effective_model_for_session("telegram", "42", "42").await.as_deref(),
        Some("beans:glm-5")
    );
    let reqs = server.received_requests().await.expect("reqs");
    let first: Value = reqs[0].body_json().expect("first");
    assert!(first["text"]
        .as_str()
        .unwrap_or_default()
        .contains("当前模型：sydney:init"));
    let second: Value = reqs[1].body_json().expect("second");
    assert!(second["text"]
        .as_str()
        .unwrap_or_default()
        .contains("🔀 已切换模型：beans:glm-5"));
}

#[tokio::test]
async fn sydney_config_yaml_bare_model_shows_inline_keyboard() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_yaml = r#"
model:
  default: muse-ember-1.1
  provider: new-api
custom_providers:
  - name: new-api
    base_url: https://example.invalid/v1
    extra_body:
      thinking:
        type: disabled
    models:
      - muse-ember-1.1
      - model-02
      - model-03
      - model-04
      - model-05
      - model-06
      - model-07
      - model-08
      - model-09
      - model-10
      - model-11
platforms:
  telegram:
    enabled: true
    token: "123456:TEST"
"#;
    std::fs::write(dir.path().join("config.yaml"), config_yaml).expect("write config.yaml");

    let loaded = hermes_config::load_config_keeping_env(Some(
        dir.path().to_str().expect("utf8 path"),
    ))
    .expect("load sydney-shaped config");

    assert_eq!(loaded.model.as_deref(), Some("new-api:muse-ember-1.1"));
    assert!(
        loaded.llm_providers.contains_key("new-api"),
        "expected new-api in llm_providers, got keys: {:?}",
        loaded.llm_providers.keys().collect::<Vec<_>>()
    );
    let options = collect_configured_provider_models(&loaded.llm_providers);
    assert_eq!(options.len(), 11, "expected 11 options, got: {options:?}");
    assert_eq!(options[0].spec, "new-api:muse-ember-1.1");

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 501 }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let mut adapter = test_adapter(test_config());
    adapter.api_base = server.uri();
    let adapter = Arc::new(adapter);

    let gw_cfg = GatewayConfig {
        model: loaded.model.clone(),
        model_switch_persist_by_default: loaded.model_switch.persist_switch_by_default,
        model_switch_config_path: Some(
            dir.path().join("config.yaml").to_string_lossy().to_string(),
        ),
        available_models: options,
        ..GatewayConfig::default()
    };
    let sessions = Arc::new(SessionManager::new(loaded.session.clone()));
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("42");
    let gw = Gateway::new(sessions, dm, gw_cfg);
    gw.register_adapter("telegram", adapter).await;

    // Route bare /model through real Telegram update parsing -> gateway_message -> route_message
    let raw_update = serde_json::json!({
        "update_id": 1001,
        "message": {
            "message_id": 88,
            "from": { "id": 42, "is_bot": false, "first_name": "Victor" },
            "chat": { "id": 42, "type": "private" },
            "date": 1700000000,
            "text": "/model",
            "entities": [{ "offset": 0, "length": 6, "type": "bot_command" }]
        }
    });
    let payload = crate::platforms::telegram::gateway_message::parse_telegram_update_payload(&raw_update)
        .expect("parse update payload");
    let incoming = crate::platforms::telegram::gateway_message::telegram_gateway_message(payload.incoming);
    gw.route_message(&incoming).await.expect("route /model");

    let reqs = server.received_requests().await.expect("reqs");
    assert_eq!(reqs.len(), 1);
    let body: Value = reqs[0].body_json().expect("json");
    let kb = body
        .pointer("/reply_markup/inline_keyboard")
        .and_then(Value::as_array)
        .expect("inline_keyboard must be present");
    assert_eq!(kb.len(), 11, "10 model rows + 1 nav row on page 1/2");
    assert_eq!(kb[0][0]["text"].as_str(), Some("✓ muse-ember-1.1"));
}

#[tokio::test]
async fn telegram_model_picker_enforces_scope_slash_admin_policy_in_group_and_dm() {
    use crate::gateway::{GroupAccessMode, PlatformAccessPolicy};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 95 }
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
            "result": { "message_id": 95 }
        })))
        .mount(&server)
        .await;

    let mut adapter = test_adapter(test_config());
    adapter.api_base = server.uri();
    let adapter = Arc::new(adapter);

    let dir = tempfile::tempdir().expect("tempdir");
    let cfg_path = dir.path().join("config.yaml");
    std::fs::write(&cfg_path, "model: sydney:alpha\n").expect("seed config");

    let models = vec![
        ModelPickerOption {
            provider: "sydney".into(),
            model: "alpha".into(),
            spec: "sydney:alpha".into(),
            is_current: false,
        },
        ModelPickerOption {
            provider: "sydney".into(),
            model: "beta".into(),
            spec: "sydney:beta".into(),
            is_current: false,
        },
    ];
    let gw = build_picker_gateway(
        models.clone(),
        Some("sydney:alpha"),
        true,
        Some(cfg_path.to_string_lossy().to_string()),
    );
    gw.register_adapter("telegram", adapter.clone()).await;

    let mut policy = PlatformAccessPolicy {
        group_mode: GroupAccessMode::Open,
        ..Default::default()
    };
    policy.group_slash_admin_users.insert("1001".to_string());
    policy.dm_slash_admin_users.insert("2002".to_string());
    gw.set_platform_access_policies(HashMap::from([("telegram".to_string(), policy.clone())]))
        .await;

    // Group admin opens /model card in group -100500.
    gw.route_message(&GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "-100500".into(),
        user_id: "1001".into(),
        text: "/model".into(),
        message_id: Some("10".into()),
        thread_id: None,
        is_dm: false,
    })
    .await
    .expect("group admin /model");

    // 1. Non-admin group member taps beta -> denied in Chinese, session & config.yaml unchanged.
    let non_admin_tap = picker_callback_query("cb-non-admin", "mp:s:1:1", Some(-100500), 9999, 95);
    assert!(adapter
        .handle_model_picker_callback(&gw, &non_admin_tap)
        .await
        .expect("non-admin tap handled"));
    assert_eq!(
        gw.effective_model_for_session("telegram", "-100500", "1001")
            .await
            .as_deref(),
        Some("sydney:alpha")
    );
    assert_eq!(
        gw.effective_model_for_session("telegram", "-100500", "9999")
            .await
            .as_deref(),
        Some("sydney:alpha")
    );
    let saved = std::fs::read_to_string(&cfg_path).expect("read config");
    assert_eq!(saved, "model: sydney:alpha\n");

    // 2. DM-only admin tapping inside group must also be denied.
    let dm_admin_in_group =
        picker_callback_query("cb-dm-admin-group", "mp:s:1:1", Some(-100500), 2002, 95);
    assert!(adapter
        .handle_model_picker_callback(&gw, &dm_admin_in_group)
        .await
        .expect("dm-only admin tap handled"));
    assert_eq!(
        gw.effective_model_for_session("telegram", "-100500", "1001")
            .await
            .as_deref(),
        Some("sydney:alpha")
    );
    assert_eq!(
        std::fs::read_to_string(&cfg_path).expect("read config"),
        "model: sydney:alpha\n"
    );

    let reqs = server.received_requests().await.expect("reqs");
    assert_eq!(
        reqs.iter()
            .filter(|r| r.url.path() == "/editMessageText")
            .count(),
        0,
        "denied taps must not edit or consume the picker card"
    );
    let denial_answers: Vec<Value> = reqs
        .iter()
        .filter(|r| r.url.path() == "/answerCallbackQuery")
        .map(|r| r.body_json().expect("answer json"))
        .collect();
    assert_eq!(denial_answers.len(), 2);
    for ans in &denial_answers {
        assert_eq!(ans["show_alert"], serde_json::json!(true));
        let txt = ans["text"].as_str().unwrap_or_default();
        assert!(
            txt.contains("无权执行 /model"),
            "expected Chinese denial, got: {txt}"
        );
    }

    // 3. Group admin taps the still-active card -> succeeds and persists config.yaml!
    let admin_tap = picker_callback_query("cb-admin-ok", "mp:s:1:1", Some(-100500), 1001, 95);
    assert!(adapter
        .handle_model_picker_callback(&gw, &admin_tap)
        .await
        .expect("admin tap handled"));
    assert_eq!(
        gw.effective_model_for_session("telegram", "-100500", "1001")
            .await
            .as_deref(),
        Some("sydney:beta")
    );
    assert!(std::fs::read_to_string(&cfg_path)
        .expect("read config")
        .contains("sydney:beta"));

    // 4. When group_user_allowed_commands explicitly allows "model", non-admin tap succeeds.
    policy.group_user_allowed_commands = vec!["model".to_string()];
    gw.set_platform_access_policies(HashMap::from([("telegram".to_string(), policy)]))
        .await;
    gw.route_message(&GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "-100500".into(),
        user_id: "9999".into(),
        text: "/model".into(),
        message_id: Some("11".into()),
        thread_id: None,
        is_dm: false,
    })
    .await
    .expect("allowed non-admin /model");
    let allowed_tap =
        picker_callback_query("cb-non-admin-allowed", "mp:s:2:0", Some(-100500), 9999, 95);
    assert!(adapter
        .handle_model_picker_callback(&gw, &allowed_tap)
        .await
        .expect("allowed non-admin tap handled"));
    assert_eq!(
        gw.effective_model_for_session("telegram", "-100500", "9999")
            .await
            .as_deref(),
        Some("sydney:alpha")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn telegram_model_picker_callback_rejected_midturn_without_mutating_session_or_config() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 96 }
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
            "result": { "message_id": 96 }
        })))
        .mount(&server)
        .await;

    let mut adapter = test_adapter(test_config());
    adapter.api_base = server.uri();
    let adapter = Arc::new(adapter);

    let dir = tempfile::tempdir().expect("tempdir");
    let cfg_path = dir.path().join("config.yaml");
    std::fs::write(&cfg_path, "model: sydney:alpha\n").expect("seed config");

    let models = vec![
        ModelPickerOption {
            provider: "sydney".into(),
            model: "alpha".into(),
            spec: "sydney:alpha".into(),
            is_current: false,
        },
        ModelPickerOption {
            provider: "sydney".into(),
            model: "beta".into(),
            spec: "sydney:beta".into(),
            is_current: false,
        },
    ];
    let gw = Arc::new(build_picker_gateway(
        models,
        Some("sydney:alpha"),
        true,
        Some(cfg_path.to_string_lossy().to_string()),
    ));
    gw.register_adapter("telegram", adapter.clone()).await;

    // Open picker card while session is idle.
    gw.route_message(&GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: "/model".into(),
        message_id: Some("10".into()),
        thread_id: None,
        is_dm: true,
    })
    .await
    .expect("open picker");

    // Start an active turn on chat 42.
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let entered_h = entered.clone();
    let release_h = release.clone();
    gw.set_message_handler_with_context(Arc::new(move |_msgs, _ctx| {
        let entered_h = entered_h.clone();
        let release_h = release_h.clone();
        Box::pin(async move {
            entered_h.notify_one();
            release_h.notified().await;
            Ok("turn finished".to_string())
        })
    }))
    .await;

    let gw_turn = gw.clone();
    let turn_handle = tokio::spawn(async move {
        gw_turn
            .route_message(&GatewayIncomingMessage {
                platform: "telegram".into(),
                chat_id: "42".into(),
                user_id: "42".into(),
                text: "run long task".into(),
                message_id: Some("11".into()),
                thread_id: None,
                is_dm: true,
            })
            .await
    });
    entered.notified().await;

    // Tap picker mid-turn -> must be rejected with Chinese busy notice, without switching or persisting.
    let busy_tap = picker_callback_query("cb-midturn", "mp:s:1:1", Some(42), 42, 96);
    assert!(adapter
        .handle_model_picker_callback(&gw, &busy_tap)
        .await
        .expect("midturn tap handled"));
    assert_eq!(
        gw.effective_model_for_session("telegram", "42", "42")
            .await
            .as_deref(),
        Some("sydney:alpha")
    );
    assert_eq!(
        std::fs::read_to_string(&cfg_path).expect("read config"),
        "model: sydney:alpha\n"
    );

    let reqs_mid = server.received_requests().await.expect("reqs mid");
    assert_eq!(
        reqs_mid
            .iter()
            .filter(|r| r.url.path() == "/editMessageText")
            .count(),
        0,
        "mid-turn rejection must not edit or consume the picker card"
    );
    let busy_ans: Value = reqs_mid
        .iter()
        .find(|r| r.url.path() == "/answerCallbackQuery")
        .expect("busy answerCallbackQuery")
        .body_json()
        .expect("busy answer json");
    assert_eq!(busy_ans["show_alert"], serde_json::json!(true));
    let busy_text = busy_ans["text"].as_str().unwrap_or_default();
    assert!(
        busy_text.contains("正在处理中") && busy_text.contains("/model"),
        "expected Chinese busy reject notice, got: {busy_text}"
    );

    // Finish turn, then tap again -> card is still valid and switch succeeds!
    release.notify_one();
    turn_handle
        .await
        .expect("join turn")
        .expect("turn route ok");

    let after_tap = picker_callback_query("cb-after", "mp:s:1:1", Some(42), 42, 96);
    assert!(adapter
        .handle_model_picker_callback(&gw, &after_tap)
        .await
        .expect("after-turn tap handled"));
    assert_eq!(
        gw.effective_model_for_session("telegram", "42", "42")
            .await
            .as_deref(),
        Some("sydney:beta")
    );
    assert!(std::fs::read_to_string(&cfg_path)
        .expect("read config")
        .contains("sydney:beta"));
}
