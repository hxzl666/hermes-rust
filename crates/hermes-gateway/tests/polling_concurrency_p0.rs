#![cfg(feature = "telegram")]

//! P0 integration tests for Telegram polling concurrency (W1 / Audit A-P0-1).
//!
//! Official references (read-only):
//! - `official/gateway/platforms/base.py::handle_message` & `_handle_message_while_active`:
//!   inbound messages return quickly from polling so `getUpdates` continues fetching while
//!   agent turns run; bypass slash commands (`/stop`, `/approve`, `/deny`, etc.) and callbacks
//!   dispatch immediately mid-turn.
//! - `official/gateway/run_inbound.py::_hm_handle_running_session_message`:
//!   different chats/topics progress concurrently while same-chat turns serialize cleanly.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use hermes_config::session::SessionConfig;
use hermes_core::traits::PlatformAdapter;
use hermes_gateway::dm::DmManager;
use hermes_gateway::gateway::GatewayConfig;
use hermes_gateway::platforms::telegram::{TelegramAdapter, TelegramConfig};
use hermes_gateway::{Gateway, SessionManager};
use serde_json::json;
use tokio::sync::{Mutex, Notify};
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn make_telegram_adapter(
    server_uri: String,
    allowed_users: &[&str],
    batch_delay_ms: u64,
) -> Arc<TelegramAdapter> {
    let config: TelegramConfig = serde_json::from_value(json!({
        "token": "fixture-token",
        "allowed_users": allowed_users,
        "text_batch_delay_ms": batch_delay_ms,
        "command_menu_enabled": false,
        "polling": true
    }))
    .expect("valid telegram config");
    Arc::new(
        TelegramAdapter::new(config)
            .expect("telegram adapter")
            .with_api_base_for_test(server_uri),
    )
}

#[tokio::test]
async fn w1_long_turn_in_chat_a_does_not_block_chat_b_or_stop_with_batching_enabled() {
    // Replays Audit A B4.3 + D1 with non-zero text_batch_delay_ms (50ms).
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
            "result": {"message_id": 100}
        })))
        .mount(&server)
        .await;

    let dm_update = |id: i64, chat_id: i64, text: &str| {
        json!({
            "update_id": id,
            "message": {
                "message_id": id,
                "date": 0,
                "chat": {"id": chat_id, "type": "private"},
                "from": {"id": chat_id, "is_bot": false, "first_name": "User"},
                "text": text
            }
        })
    };

    // Poll 1: two rapid text messages in chat A (batched into one long turn).
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(json!({"offset": 0})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "result": [
                dm_update(1, 1001, "part one"),
                dm_update(2, 1001, "part two")
            ]
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    // Poll 2: arrives shortly after; carries /stop for chat A and a message for chat B.
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(json!({"offset": 3})))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({
                    "ok": true,
                    "result": [
                        dm_update(3, 1001, "/stop"),
                        dm_update(4, 2002, "hello from B")
                    ]
                }))
                .set_delay(Duration::from_millis(90)),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;

    // Poll 3+: empty polls keep progressing.
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(json!({"offset": 5})))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"ok": true, "result": []}))
                .set_delay(Duration::from_millis(20)),
        )
        .mount(&server)
        .await;

    let adapter = make_telegram_adapter(server.uri(), &["1001", "2002"], 50);
    adapter.start().await.expect("start adapter");

    let mut dm = DmManager::with_ignore_behavior();
    dm.authorize_user_for_platform("telegram", "1001");
    dm.authorize_user_for_platform("telegram", "2002");
    let gateway = Gateway::new(
        Arc::new(SessionManager::new(SessionConfig::default())),
        dm,
        GatewayConfig::default(),
    );
    gateway.register_adapter("telegram", adapter.clone()).await;

    let chat_a_started = Arc::new(Notify::new());
    let release_chat_a = Arc::new(Notify::new());
    let chat_a_prompt = Arc::new(Mutex::new(String::new()));
    let chat_b_completed = Arc::new(AtomicUsize::new(0));

    let a_started = chat_a_started.clone();
    let a_release = release_chat_a.clone();
    let a_prompt = chat_a_prompt.clone();
    let b_done = chat_b_completed.clone();
    gateway
        .set_message_handler_with_context(Arc::new(move |messages, ctx| {
            let a_started = a_started.clone();
            let a_release = a_release.clone();
            let a_prompt = a_prompt.clone();
            let b_done = b_done.clone();
            Box::pin(async move {
                let text = messages
                    .last()
                    .and_then(|m| m.content.as_deref())
                    .unwrap_or_default()
                    .to_string();
                if ctx.chat_id == "1001" {
                    *a_prompt.lock().await = text;
                    a_started.notify_one();
                    a_release.notified().await;
                    Ok("A finished".to_string())
                } else {
                    b_done.fetch_add(1, Ordering::SeqCst);
                    Ok(format!("B saw: {text}"))
                }
            })
        }))
        .await;

    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            biased;
            () = adapter.poll_gateway(&gateway) => panic!("poll loop exited"),
            () = async {
                chat_a_started.notified().await;
                assert_eq!(*chat_a_prompt.lock().await, "part one\npart two");

                // While chat A is still blocked, verify /stop and chat B both complete
                // and getUpdates continues polling.
                loop {
                    let reqs = server.received_requests().await.expect("requests");
                    let polls = reqs.iter().filter(|r| r.url.path() == "/getUpdates").count();
                    let stop_ok = reqs.iter().any(|r| {
                        r.url.path() == "/sendMessage"
                            && r.body_json::<serde_json::Value>().ok().is_some_and(|b| {
                                b["chat_id"] == "1001"
                                    && b["text"].as_str().is_some_and(|t| t.contains("已停止"))
                            })
                    });
                    if chat_b_completed.load(Ordering::SeqCst) == 1 && stop_ok && polls >= 3 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
                release_chat_a.notify_one();
            } => {}
        }
    })
    .await
    .expect("chat B, /stop, and polling should not block on chat A");
}

#[tokio::test]
async fn w1_forum_topics_in_same_supergroup_run_concurrently() {
    // Official reference: distinct (chat_id, thread_id) lanes run concurrently while
    // messages inside the same topic serialize FIFO.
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
            "result": {"message_id": 200}
        })))
        .mount(&server)
        .await;

    let topic_update = |id: i64, thread_id: i64, text: &str| {
        json!({
            "update_id": id,
            "message": {
                "message_id": id,
                "message_thread_id": thread_id,
                "date": 0,
                "chat": {"id": -100999, "type": "supergroup"},
                "from": {"id": 42, "is_bot": false, "first_name": "Member"},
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
                topic_update(1, 10, "slow topic 10"),
                topic_update(2, 20, "fast topic 20")
            ]
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(json!({"offset": 3})))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"ok": true, "result": []}))
                .set_delay(Duration::from_millis(50)),
        )
        .mount(&server)
        .await;

    let adapter = make_telegram_adapter(server.uri(), &["42"], 0);
    adapter.start().await.expect("start adapter");

    let mut dm = DmManager::with_ignore_behavior();
    dm.authorize_user_for_platform("telegram", "42");
    let gateway = Gateway::new(
        Arc::new(SessionManager::new(SessionConfig::default())),
        dm,
        GatewayConfig::default(),
    );
    gateway.register_adapter("telegram", adapter.clone()).await;

    let topic10_started = Arc::new(Notify::new());
    let release_topic10 = Arc::new(Notify::new());
    let topic20_done = Arc::new(AtomicUsize::new(0));

    let t10_start = topic10_started.clone();
    let t10_rel = release_topic10.clone();
    let t20_done = topic20_done.clone();
    gateway
        .set_message_handler_with_context(Arc::new(move |_messages, ctx| {
            let t10_start = t10_start.clone();
            let t10_rel = t10_rel.clone();
            let t20_done = t20_done.clone();
            Box::pin(async move {
                if ctx.chat_id == "-100999:10" {
                    t10_start.notify_one();
                    t10_rel.notified().await;
                    Ok("topic 10 done".to_string())
                } else if ctx.chat_id == "-100999:20" {
                    t20_done.fetch_add(1, Ordering::SeqCst);
                    Ok("topic 20 done".to_string())
                } else {
                    Ok("other".to_string())
                }
            })
        }))
        .await;

    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            biased;
            () = adapter.poll_gateway(&gateway) => panic!("poll loop exited"),
            () = async {
                topic10_started.notified().await;
                while topic20_done.load(Ordering::SeqCst) == 0 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                release_topic10.notify_one();
            } => {}
        }
    })
    .await
    .expect("topic 20 should complete while topic 10 is still blocked");
}
