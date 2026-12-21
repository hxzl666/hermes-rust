use super::*;
use crate::platforms::telegram::ChatKind;

fn telegram_text_fixture() -> IncomingMessage {
    let update = serde_json::from_value(serde_json::json!({
        "update_id": 42,
        "message": {
            "message_id": 7,
            "message_thread_id": 9,
            "date": 0,
            "chat": {"id": -10001, "type": "supergroup"},
            "from": {"id": 23, "is_bot": false, "first_name": "Fixture", "username": "fixture"},
            "text": "  Topic message  "
        }
    }))
    .unwrap();
    TelegramAdapter::parse_update(&update).expect("valid fixture update")
}

#[test]
fn telegram_inbound_conversion_keeps_topic_and_sender_identity() {
    let fixture = telegram_text_fixture();
    assert!(telegram_should_batch_text(&fixture));
    let routed = telegram_gateway_message(fixture.clone());
    assert_eq!(routed.platform, "telegram");
    assert_eq!(routed.chat_id, "-10001:9");
    assert_eq!(routed.thread_id.as_deref(), Some("9"));
    assert_eq!(routed.user_id, "23");
    assert_eq!(routed.text, "  Topic message  ");
    assert_eq!(routed.message_id.as_deref(), Some("7"));
    assert!(!routed.is_dm);

    let direct = telegram_gateway_message(IncomingMessage {
        chat_id: 42,
        message_thread_id: Some(1),
        user_id: None,
        ..fixture
    });
    assert_eq!(direct.chat_id, "42");
    assert!(direct.thread_id.is_none());
    assert_eq!(direct.user_id, "fixture");
    assert!(direct.is_dm);
}

#[test]
fn telegram_inbound_media_and_callbacks_are_never_text_batched() {
    let fixture = telegram_text_fixture();
    let media = [
        (
            IncomingMessage {
                is_voice: true,
                ..fixture.clone()
            },
            "[voice message]",
        ),
        (
            IncomingMessage {
                is_photo: true,
                ..fixture.clone()
            },
            "[photo message]",
        ),
        (
            IncomingMessage {
                is_video: true,
                ..fixture.clone()
            },
            "[video message]",
        ),
        (
            IncomingMessage {
                is_sticker: true,
                ..fixture.clone()
            },
            "[sticker message]",
        ),
        (
            IncomingMessage {
                is_document: true,
                ..fixture.clone()
            },
            "[document message]",
        ),
    ];
    for (mut message, placeholder) in media {
        assert!(!telegram_should_batch_text(&message));
        message.text = None;
        message.user_id = None;
        message.username = None;
        let routed = telegram_gateway_message(message);
        assert_eq!(routed.text, placeholder);
        assert_eq!(routed.user_id, "unknown");
    }
    assert!(!telegram_should_batch_text(&IncomingMessage {
        callback_query_id: Some("fixture-query".into()),
        ..fixture.clone()
    }));
    assert!(!telegram_should_batch_text(&IncomingMessage {
        callback_data: Some("fixture-data".into()),
        ..fixture.clone()
    }));
    assert!(!telegram_should_batch_text(&IncomingMessage {
        text: Some("   ".into()),
        ..fixture
    }));
}

#[test]
fn telegram_gateway_message_preserves_group_topic_in_chat_id() {
    let incoming = IncomingMessage {
        chat_id: -1001,
        user_id: Some(42),
        username: Some("alice".to_string()),
        text: Some("topic hello".to_string()),
        message_id: 77,
        is_voice: false,
        is_photo: false,
        is_sticker: false,
        is_document: false,
        is_video: false,
        voice_file_id: None,
        photo_file_id: None,
        sticker_file_id: None,
        document_file_id: None,
        document_file_name: None,
        document_mime_type: None,
        document_file_size: None,
        video_file_id: None,
        video_file_name: None,
        video_mime_type: None,
        video_file_size: None,
        reply_to_message_id: None,
        message_thread_id: Some(17585),
        chat_type: ChatKind::Supergroup,
        is_group: true,
        callback_query_id: None,
        callback_data: None,
    };

    let routed = telegram_gateway_message(incoming);
    assert_eq!(routed.chat_id, "-1001:17585");
    assert_eq!(routed.user_id, "42");
    assert!(!routed.is_dm);
}

#[test]
fn telegram_gateway_message_preserves_private_topic_in_chat_id() {
    let incoming = IncomingMessage {
        chat_id: 208214988,
        user_id: Some(42),
        username: Some("alice".to_string()),
        text: Some("topic hello".to_string()),
        message_id: 77,
        is_voice: false,
        is_photo: false,
        is_sticker: false,
        is_document: false,
        is_video: false,
        voice_file_id: None,
        photo_file_id: None,
        sticker_file_id: None,
        document_file_id: None,
        document_file_name: None,
        document_mime_type: None,
        document_file_size: None,
        video_file_id: None,
        video_file_name: None,
        video_mime_type: None,
        video_file_size: None,
        reply_to_message_id: None,
        message_thread_id: Some(17585),
        chat_type: ChatKind::Private,
        is_group: false,
        callback_query_id: None,
        callback_data: None,
    };

    let routed = telegram_gateway_message(incoming);
    assert_eq!(routed.chat_id, "208214988:17585");
    assert_eq!(routed.user_id, "42");
    assert!(routed.is_dm);
}

#[test]
fn telegram_gateway_message_treats_general_topic_as_root_lobby() {
    let incoming = IncomingMessage {
        chat_id: 208214988,
        user_id: Some(42),
        username: Some("alice".to_string()),
        text: Some("root lobby".to_string()),
        message_id: 77,
        is_voice: false,
        is_photo: false,
        is_sticker: false,
        is_document: false,
        is_video: false,
        voice_file_id: None,
        photo_file_id: None,
        sticker_file_id: None,
        document_file_id: None,
        document_file_name: None,
        document_mime_type: None,
        document_file_size: None,
        video_file_id: None,
        video_file_name: None,
        video_mime_type: None,
        video_file_size: None,
        reply_to_message_id: None,
        message_thread_id: Some(1),
        chat_type: ChatKind::Private,
        is_group: false,
        callback_query_id: None,
        callback_data: None,
    };

    let routed = telegram_gateway_message(incoming);
    assert_eq!(routed.chat_id, "208214988");
    assert!(routed.is_dm);
}

#[test]
fn telegram_polling_pause_threshold_matches_reconnect_policy() {
    assert!(!telegram_polling_should_pause_for_reconnect(0));
    assert!(!telegram_polling_should_pause_for_reconnect(
        TELEGRAM_POLLING_RECONNECT_ERROR_THRESHOLD - 1
    ));
    assert!(telegram_polling_should_pause_for_reconnect(
        TELEGRAM_POLLING_RECONNECT_ERROR_THRESHOLD
    ));
    assert!(telegram_polling_should_pause_for_reconnect(
        TELEGRAM_POLLING_RECONNECT_ERROR_THRESHOLD + 1
    ));
}

#[tokio::test]
async fn gateway_polling_batches_updates_and_pauses_after_repeated_failures() {
    use std::sync::Arc;

    use hermes_config::session::SessionConfig;
    use serde_json::json;
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use crate::dm::DmManager;
    use crate::gateway::GatewayConfig;
    use crate::platforms::telegram::TelegramConfig;
    use crate::SessionManager;

    const CHILD_HOME: &str = "HERMES_TELEGRAM_POLL_TEST_HOME";
    if std::env::var_os(CHILD_HOME).is_none() {
        let profile = tempfile::tempdir().expect("fixture home");
        let mut child = tokio::process::Command::new(std::env::current_exe().expect("test binary"));
        child
            .env_clear()
            .env(CHILD_HOME, profile.path())
            .env("HOME", profile.path())
            .env("USERPROFILE", profile.path())
            .env("HERMES_HOME", profile.path())
            .env("HERMES_MANAGED_DIR", profile.path().join("managed"))
            .envs(Some("SystemRoot").zip(std::env::var_os("SystemRoot")))
            .envs(Some("LLVM_PROFILE_FILE").zip(std::env::var_os("LLVM_PROFILE_FILE")))
            .kill_on_drop(true)
            .args([
                "--exact",
                "platforms::telegram::gateway_polling::tests::gateway_polling_batches_updates_and_pauses_after_repeated_failures",
            ]);
        let output = tokio::time::timeout(Duration::from_secs(20), child.output())
            .await
            .expect("isolated polling test timeout")
            .expect("isolated polling test");
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"),
            "{output:?}"
        );
        return;
    }

    let server = MockServer::start().await;
    let unavailable = ResponseTemplate::new(503)
        .set_body_json(json!({"ok": false, "description": "Fixture unavailable"}));
    Mock::given(method("POST"))
        .and(path("/deleteWebhook"))
        .and(body_partial_json(json!({"drop_pending_updates": false})))
        .respond_with(unavailable.clone())
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/deleteWebhook"))
        .and(body_partial_json(json!({"drop_pending_updates": false})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": true})))
        .expect(1)
        .mount(&server)
        .await;

    let user = |id| json!({"id": id, "is_bot": false, "first_name": "Fixture"});
    let update = |id, sender, text| {
        json!({"update_id": id, "message": {
            "message_id": id, "date": 0, "chat": {"id": sender, "type": "private"},
            "from": user(sender), "text": text
        }})
    };
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(json!({"offset": 0})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": [
            update(10, 42, " First update "),
            update(11, 42, "Second update"),
            json!({"update_id": 12}),
            update(13, 7, "Ignored update"),
            json!({"update_id": 14, "message": {
                "message_id": 14, "date": 0, "chat": {"id": 42, "type": "private"}, "from": user(42),
                "photo": [{"file_id": "fixture-photo", "file_unique_id": "fixture-unique", "width": 1, "height": 1}]
            }}),
            json!({"update_id": 15, "callback_query": {
                "id": "expired-card", "from": user(42), "data": "approval:deny:42"
            }}),
            json!({"update_id": 16, "callback_query": {
                "id": "resolved-card", "from": user(42), "data": "approval:deny:43"
            }}),
            json!({"update_id": 17, "callback_query": {
                "id": "other-button", "from": user(42), "data": "Show details",
                "message": {"message_id": 17, "date": 0, "chat": {"id": 42, "type": "private"}}
            }})
        ]})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(json!({"offset": 18})))
        .respond_with(unavailable.clone())
        .up_to_n_times(3)
        .expect(3)
        .mount(&server)
        .await;
    let empty_poll = ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": []}));
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(json!({"offset": 18})))
        .respond_with(empty_poll.clone())
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(json!({"offset": 18})))
        .respond_with(empty_poll.set_delay(Duration::from_secs(10)))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/answerCallbackQuery"))
        .and(body_partial_json(
            json!({"callback_query_id": "expired-card", "text": "该审批已处理"}),
        ))
        .respond_with(unavailable.clone())
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/answerCallbackQuery"))
        .and(body_partial_json(
            json!({"callback_query_id": "resolved-card", "text": "该审批已处理"}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": true})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/getFile"))
        .and(body_partial_json(json!({"file_id": "fixture-photo"})))
        .respond_with(unavailable.clone())
        .expect(1)
        .mount(&server)
        .await;
    let delivered = ResponseTemplate::new(200).set_body_json(json!({
        "ok": true, "result": {"message_id": 99}
    }));
    for (reply, response) in [
        (
            "Received [photo message]\n[inbound photo attachment 'photo.jpg' could not be downloaded]",
            unavailable,
        ),
        ("Received First update\nSecond update", delivered.clone()),
        ("Received Show details", delivered),
    ] {
        Mock::given(method("POST"))
            .and(path("/sendMessage"))
            .and(body_partial_json(json!({"chat_id": "42", "text": reply})))
            .respond_with(response)
            .expect(1)
            .mount(&server)
            .await;
    }

    let config: TelegramConfig = serde_json::from_value(json!({
        "token": "fixture", "allowed_users": ["42"], "text_batch_delay_ms": 10,
        "command_menu_enabled": false, "polling": false, "webhook_secret": "fixture"
    }))
    .expect("fixture bot config");
    let mut adapter = TelegramAdapter::new(config).expect("fixture bot");
    adapter.api_base = server.uri();
    adapter.client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("fixture HTTP client");

    let mut dm = DmManager::with_ignore_behavior();
    dm.authorize_user_for_platform("telegram", "42");
    dm.authorize_user_for_platform("telegram", "7");
    let gateway = Gateway::new(
        Arc::new(SessionManager::new(SessionConfig::default())),
        dm,
        GatewayConfig::default(),
    );
    adapter.start().await.expect("start fixture bot");
    let recheck = Duration::from_millis(TELEGRAM_POLLING_STOPPED_RECHECK_MS);
    assert!(
        tokio::time::timeout(recheck * 2, adapter.poll_gateway(&gateway))
            .await
            .is_err()
    );
    let pre_poll_requests = server
        .received_requests()
        .await
        .expect("recorded HTTP requests");
    assert_eq!(pre_poll_requests.len(), 3);
    assert!(
        pre_poll_requests
            .iter()
            .all(|request| request.url.path() == "/deleteMyCommands"),
        "expected only best-effort deleteMyCommands requests while polling is disabled, got: {:?}",
        pre_poll_requests
            .iter()
            .map(|request| request.url.path())
            .collect::<Vec<_>>()
    );

    adapter.config.polling = true;
    let adapter = Arc::new(adapter);
    gateway.register_adapter("telegram", adapter.clone()).await;
    gateway
        .set_message_handler_with_context(Arc::new(|messages, context| {
            Box::pin(async move {
                assert_eq!(context.platform, "telegram");
                assert_eq!(context.chat_id, "42");
                assert_eq!(context.user_id, "42");
                let text = messages
                    .last()
                    .and_then(|message| message.content.as_deref())
                    .expect("incoming Telegram text");
                Ok(format!("Received {text}"))
            })
        }))
        .await;

    tokio::time::timeout(Duration::from_secs(10), async {
        tokio::select! {
            biased;
            () = adapter.poll_gateway(&gateway) => panic!("polling loop returned"),
            () = async {
                while adapter.is_running() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                tokio::time::sleep(recheck * 2).await;
                assert_eq!(adapter.consecutive_error_count(), 3);
                let requests = server.received_requests().await.expect("recorded HTTP requests");
                assert_eq!(requests.iter().filter(|request| request.url.path() == "/getUpdates").count(), 4);

                adapter.start().await.expect("restart fixture bot");
                while adapter.consecutive_error_count() != 0 {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            } => {}
        }
    })
    .await
    .expect("polling should pause at the reconnect threshold and resume after restart");
    assert!(adapter.is_running());
    server.verify().await;
    adapter.sleep_backoff().await;
}

#[tokio::test]
async fn telegram_model_picker_polling_dispatch_integration() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use hermes_config::session::SessionConfig;
    use hermes_core::traits::ModelPickerOption;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use crate::dm::DmManager;
    use crate::gateway::{GatewayConfig, IncomingMessage as GatewayIncomingMessage};
    use crate::platforms::telegram::TelegramConfig;
    use crate::SessionManager;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/deleteWebhook"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": true})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "result": {"message_id": 33}
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/answerCallbackQuery"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": true})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/editMessageText"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "result": {"message_id": 33}
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "result": [{
                "update_id": 100,
                "callback_query": {
                    "id": "cb-poll-1",
                    "from": {"id": 42, "is_bot": false, "first_name": "Tester"},
                    "message": {
                        "message_id": 33,
                        "chat": {"id": 42, "type": "private"},
                        "date": 1700000000,
                        "text": "Select a model:"
                    },
                    "data": "mp:s:1:1"
                }
            }]
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "result": []
        })))
        .mount(&server)
        .await;

    let mut cfg: TelegramConfig =
        serde_json::from_value(json!({"token": "fake_token_12345", "text_batch_delay_ms": 0}))
            .expect("cfg");
    cfg.command_menu_enabled = false;
    let mut adapter = TelegramAdapter::new(cfg).expect("adapter");
    adapter.api_base = server.uri();
    adapter.start().await.expect("start");
    let adapter = Arc::new(adapter);

    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("42");
    let gw_cfg = GatewayConfig {
        model: Some("sydney:first".into()),
        model_switch_persist_by_default: false,
        available_models: vec![
            ModelPickerOption {
                provider: "sydney".into(),
                model: "first".into(),
                spec: "sydney:first".into(),
                is_current: false,
            },
            ModelPickerOption {
                provider: "sydney".into(),
                model: "second".into(),
                spec: "sydney:second".into(),
                is_current: false,
            },
        ],
        ..GatewayConfig::default()
    };
    let gateway = Gateway::new(sessions, dm, gw_cfg);
    gateway.register_adapter("telegram", adapter.clone()).await;

    let agent_calls = Arc::new(AtomicUsize::new(0));
    let agent_calls_ref = agent_calls.clone();
    gateway
        .set_message_handler(Arc::new(move |_| {
            let counter = agent_calls_ref.clone();
            Box::pin(async move {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok("unexpected".into())
            })
        }))
        .await;

    // Seed picker_id = 1 via /model
    gateway
        .route_message(&GatewayIncomingMessage {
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

    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            biased;
            () = adapter.poll_gateway(&gateway) => panic!("polling loop returned"),
            () = async {
                loop {
                    let switched = gateway
                        .effective_model_for_session("telegram", "42", "42")
                        .await
                        .as_deref()
                        == Some("sydney:second");
                    let edited = server
                        .received_requests()
                        .await
                        .unwrap_or_default()
                        .iter()
                        .any(|req| req.url.path() == "/editMessageText");
                    if switched && edited {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            } => {}
        }
    })
    .await
    .expect("poll_gateway should dispatch mp:s:1:1 callback");

    assert_eq!(
        agent_calls.load(Ordering::SeqCst),
        0,
        "mp: callback must not be routed to agent as plain text"
    );
    server.verify().await;
}

#[test]
fn telegram_slash_commands_bypass_text_batching_and_lane_keys_match_topics() {
    // Official reference: official/gateway/platforms/base.py::_handle_message_while_active
    // Slash commands must dispatch immediately rather than sitting in the text batcher.
    let mut fixture = telegram_text_fixture();
    fixture.text = Some("/stop".to_string());
    assert!(telegram_is_slash_command(&fixture));
    assert!(!telegram_should_batch_text(&fixture));

    fixture.text = Some("  /approve all always".to_string());
    assert!(telegram_is_slash_command(&fixture));
    assert!(!telegram_should_batch_text(&fixture));

    let topic_a = ChatLaneKey::from_message(&IncomingMessage {
        chat_id: -1001,
        message_thread_id: Some(10),
        ..fixture.clone()
    });
    let topic_b = ChatLaneKey::from_message(&IncomingMessage {
        chat_id: -1001,
        message_thread_id: Some(20),
        ..fixture.clone()
    });
    let general = ChatLaneKey::from_message(&IncomingMessage {
        chat_id: -1001,
        message_thread_id: Some(1),
        ..fixture.clone()
    });
    let root = ChatLaneKey::from_message(&IncomingMessage {
        chat_id: -1001,
        message_thread_id: None,
        ..fixture
    });
    assert_ne!(topic_a, topic_b);
    assert_eq!(general, root);
}

#[tokio::test]
async fn poll_gateway_does_not_block_other_chats_slash_stop_callbacks_or_get_updates() {
    // Official reference: official/gateway/platforms/base.py::handle_message &
    // _handle_message_while_active, official/gateway/run_inbound.py::_hm_handle_running_session_message
    // (Audit A-P0-1, B4.3, D1).
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use hermes_config::session::SessionConfig;
    use serde_json::json;
    use tokio::sync::{Mutex as AsyncMutex, Notify};
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use crate::dm::DmManager;
    use crate::gateway::GatewayConfig;
    use crate::platforms::telegram::TelegramConfig;
    use crate::SessionManager;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/deleteWebhook"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": true})))
        .mount(&server)
        .await;

    let user = |id| json!({"id": id, "is_bot": false, "first_name": "Fixture"});
    let msg_update = |update_id, chat_id, text| {
        json!({
            "update_id": update_id,
            "message": {
                "message_id": update_id,
                "date": 0,
                "chat": {"id": chat_id, "type": "private"},
                "from": user(chat_id),
                "text": text
            }
        })
    };

    // Poll 1: long-running turn in chat A (101).
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(json!({"offset": 0})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "result": [msg_update(1, 101, "long turn A")]
        })))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;

    // Poll 2: arrives while chat A is STILL running — contains chat B (202), /stop in chat A,
    // and an approval callback query.
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(json!({"offset": 2})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "result": [
                msg_update(2, 202, "fast turn B"),
                msg_update(3, 101, "/stop"),
                {
                    "update_id": 4,
                    "callback_query": {
                        "id": "cb-midturn",
                        "from": user(101),
                        "data": "approval:deny:999"
                    }
                }
            ]
        })))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;

    // Poll 3+: empty polls keep succeeding while chat A is still pending.
    let empty_poll = ResponseTemplate::new(200)
        .set_body_json(json!({"ok": true, "result": []}))
        .set_delay(Duration::from_millis(20));
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(json!({"offset": 5})))
        .respond_with(empty_poll)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/answerCallbackQuery"))
        .and(body_partial_json(
            json!({"callback_query_id": "cb-midturn"}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": true})))
        .expect(1)
        .mount(&server)
        .await;

    let delivered = ResponseTemplate::new(200).set_body_json(json!({
        "ok": true,
        "result": {"message_id": 55}
    }));
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(delivered)
        .mount(&server)
        .await;

    let config: TelegramConfig = serde_json::from_value(json!({
        "token": "fixture",
        "allowed_users": ["101", "202"],
        "text_batch_delay_ms": 0,
        "command_menu_enabled": false,
        "polling": true
    }))
    .expect("fixture config");
    let adapter = Arc::new(
        TelegramAdapter::new(config)
            .expect("adapter")
            .with_api_base_for_test(server.uri()),
    );
    adapter.start().await.expect("start adapter");

    let mut dm = DmManager::with_ignore_behavior();
    dm.authorize_user_for_platform("telegram", "101");
    dm.authorize_user_for_platform("telegram", "202");
    let gateway = Gateway::new(
        Arc::new(SessionManager::new(SessionConfig::default())),
        dm,
        GatewayConfig::default(),
    );
    gateway.register_adapter("telegram", adapter.clone()).await;

    let chat_a_started = Arc::new(Notify::new());
    let release_chat_a = Arc::new(Notify::new());
    let chat_b_done = Arc::new(AtomicUsize::new(0));
    let seen_order = Arc::new(AsyncMutex::new(Vec::<String>::new()));

    let a_started = chat_a_started.clone();
    let a_release = release_chat_a.clone();
    let b_done = chat_b_done.clone();
    let order = seen_order.clone();
    gateway
        .set_message_handler_with_context(Arc::new(move |messages, context| {
            let a_started = a_started.clone();
            let a_release = a_release.clone();
            let b_done = b_done.clone();
            let order = order.clone();
            Box::pin(async move {
                let text = messages
                    .last()
                    .and_then(|m| m.content.as_deref())
                    .unwrap_or_default()
                    .to_string();
                if context.chat_id == "101" {
                    order.lock().await.push("start:A".to_string());
                    a_started.notify_one();
                    a_release.notified().await;
                    order.lock().await.push("end:A".to_string());
                    Ok(format!("done:{text}"))
                } else {
                    order.lock().await.push("done:B".to_string());
                    b_done.fetch_add(1, Ordering::SeqCst);
                    Ok(format!("done:{text}"))
                }
            })
        }))
        .await;

    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            biased;
            () = adapter.poll_gateway(&gateway) => panic!("poll loop returned"),
            () = async {
                // Wait until chat A's long turn is actively running.
                chat_a_started.notified().await;

                // While chat A is STILL blocked, wait for:
                // 1) chat B completed
                // 2) /stop reply sent to chat 101
                // 3) callback answered
                // 4) getUpdates called more than once while chat A is still pending
                loop {
                    let reqs = server.received_requests().await.expect("requests");
                    let get_updates_count = reqs
                        .iter()
                        .filter(|r| r.url.path() == "/getUpdates")
                        .count();
                    let cb_answered = reqs
                        .iter()
                        .any(|r| r.url.path() == "/answerCallbackQuery");
                    let stop_sent = reqs.iter().any(|r| {
                        r.url.path() == "/sendMessage"
                            && r.body_json::<serde_json::Value>().ok().is_some_and(|body| {
                                body["chat_id"] == "101"
                                    && body["text"]
                                        .as_str()
                                        .is_some_and(|t| t.contains("已停止"))
                            })
                    });
                    if chat_b_done.load(Ordering::SeqCst) == 1
                        && cb_answered
                        && stop_sent
                        && get_updates_count >= 3
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }

                // Confirm chat A is STILL not finished when B, /stop, callback, and 3rd getUpdates all ran!
                let snapshot = seen_order.lock().await.clone();
                assert_eq!(snapshot, vec!["start:A", "done:B"]);

                release_chat_a.notify_one();
                loop {
                    if seen_order.lock().await.last().map(String::as_str) == Some("end:A") {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            } => {}
        }
    })
    .await
    .expect("chat B, /stop, callback, and getUpdates must proceed while chat A is running");

    server.verify().await;
}

#[tokio::test]
async fn poll_gateway_serializes_same_chat_updates_in_fifo_order() {
    // Official reference: per-chat serialization ensures one active turn per chat/thread
    // and preserves same-chat arrival ordering.
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use hermes_config::session::SessionConfig;
    use serde_json::json;
    use tokio::sync::Mutex as AsyncMutex;
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use crate::dm::DmManager;
    use crate::gateway::GatewayConfig;
    use crate::platforms::telegram::TelegramConfig;
    use crate::SessionManager;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/deleteWebhook"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": true})))
        .mount(&server)
        .await;

    let msg_update = |id, text| {
        json!({
            "update_id": id,
            "message": {
                "message_id": id,
                "date": 0,
                "chat": {"id": 303, "type": "private"},
                "from": {"id": 303, "is_bot": false, "first_name": "Fixture"},
                "text": text
            }
        })
    };
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(json!({"offset": 0})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "result": [
                msg_update(10, "first"),
                msg_update(11, "second"),
                msg_update(12, "third")
            ]
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(json!({"offset": 13})))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"ok": true, "result": []}))
                .set_delay(Duration::from_millis(50)),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "result": {"message_id": 88}
        })))
        .mount(&server)
        .await;

    let config: TelegramConfig = serde_json::from_value(json!({
        "token": "fixture",
        "allowed_users": ["303"],
        "text_batch_delay_ms": 0,
        "command_menu_enabled": false,
        "polling": true
    }))
    .expect("fixture config");
    let adapter = Arc::new(
        TelegramAdapter::new(config)
            .expect("adapter")
            .with_api_base_for_test(server.uri()),
    );
    adapter.start().await.expect("start adapter");

    let mut dm = DmManager::with_ignore_behavior();
    dm.authorize_user_for_platform("telegram", "303");
    let gateway = Gateway::new(
        Arc::new(SessionManager::new(SessionConfig::default())),
        dm,
        GatewayConfig::default(),
    );
    gateway.register_adapter("telegram", adapter.clone()).await;

    let active_in_chat = Arc::new(AtomicUsize::new(0));
    let max_concurrent_in_chat = Arc::new(AtomicUsize::new(0));
    let events = Arc::new(AsyncMutex::new(Vec::<String>::new()));

    let active_ref = active_in_chat.clone();
    let max_ref = max_concurrent_in_chat.clone();
    let events_ref = events.clone();
    gateway
        .set_message_handler_with_context(Arc::new(move |messages, _context| {
            let active_ref = active_ref.clone();
            let max_ref = max_ref.clone();
            let events_ref = events_ref.clone();
            Box::pin(async move {
                let text = messages
                    .last()
                    .and_then(|m| m.content.as_deref())
                    .unwrap_or_default()
                    .to_string();
                let current = active_ref.fetch_add(1, Ordering::SeqCst) + 1;
                max_ref.fetch_max(current, Ordering::SeqCst);
                events_ref.lock().await.push(format!("start:{text}"));
                tokio::time::sleep(Duration::from_millis(25)).await;
                events_ref.lock().await.push(format!("end:{text}"));
                active_ref.fetch_sub(1, Ordering::SeqCst);
                Ok(format!("ok:{text}"))
            })
        }))
        .await;

    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            biased;
            () = adapter.poll_gateway(&gateway) => panic!("poll loop returned"),
            () = async {
                loop {
                    if events.lock().await.len() == 6 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            } => {}
        }
    })
    .await
    .expect("same-chat updates should complete in order");

    assert_eq!(
        max_concurrent_in_chat.load(Ordering::SeqCst),
        1,
        "at most one active turn per chat"
    );
    assert_eq!(
        *events.lock().await,
        vec![
            "start:first",
            "end:first",
            "start:second",
            "end:second",
            "start:third",
            "end:third",
        ]
    );
}
