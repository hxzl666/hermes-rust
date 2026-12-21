//! W3 Streaming edit (A-P0-2) offline tests against mock Telegram Bot API.

use std::sync::Arc;
use std::time::Duration;

use hermes_config::session::SessionConfig;
use hermes_core::errors::GatewayError;
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;
use crate::dm::DmManager;
use crate::gateway::{Gateway, GatewayConfig, IncomingMessage as GatewayIncomingMessage};
use crate::session::SessionManager;
use crate::stream::{utf16_len, StreamConfig};

fn mock_telegram_adapter(server: &MockServer) -> Arc<TelegramAdapter> {
    let mut cfg: TelegramConfig =
        serde_json::from_value(serde_json::json!({ "token": "fake_token_w3" })).expect("cfg");
    cfg.typing_indicator = false;
    cfg.rich_messages = false;
    let mut adapter = TelegramAdapter::new(cfg).expect("adapter");
    adapter.api_base = server.uri();
    Arc::new(adapter)
}

fn build_streaming_gateway(adapter: Arc<TelegramAdapter>, streaming: StreamConfig) -> Gateway {
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("42");
    let gw = Gateway::new(
        sessions,
        dm,
        GatewayConfig {
            streaming_enabled: true,
            streaming,
            ..GatewayConfig::default()
        },
    );
    let _ = &adapter;
    gw
}

fn dm_msg(text: &str) -> GatewayIncomingMessage {
    GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: text.into(),
        message_id: Some("10".into()),
        thread_id: None,
        is_dm: true,
    }
}

#[tokio::test]
async fn streaming_single_anchor_ordered_edits_and_one_final_no_per_chunk_send() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 777 }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/editMessageText"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 777 }
        })))
        .mount(&server)
        .await;

    let adapter = mock_telegram_adapter(&server);
    let gw = build_streaming_gateway(
        adapter.clone(),
        StreamConfig {
            edit_interval_ms: 25,
            buffer_threshold: 24,
            max_message_length: 4096,
            cursor: " ▉".into(),
            fresh_final_after_seconds: 0.0,
        },
    );
    gw.register_adapter("telegram", adapter).await;

    let full_text = "A".repeat(3600);
    let full_for_handler = full_text.clone();
    gw.set_streaming_handler(Arc::new(move |_, on_chunk| {
        let full = full_for_handler.clone();
        Box::pin(async move {
            for chunk in full.as_bytes().chunks(400) {
                on_chunk(std::str::from_utf8(chunk).unwrap().to_string());
                tokio::time::sleep(Duration::from_millis(35)).await;
            }
            Ok(full)
        })
    }))
    .await;

    gw.route_message(&dm_msg("stream 3600 chars"))
        .await
        .expect("streaming turn succeeds");

    let reqs = server.received_requests().await.expect("reqs");
    let sends: Vec<_> = reqs
        .iter()
        .filter(|r| r.url.path() == "/sendMessage")
        .collect();
    let edits: Vec<_> = reqs
        .iter()
        .filter(|r| r.url.path() == "/editMessageText")
        .collect();

    assert_eq!(
        sends.len(),
        1,
        "must send exactly one anchor message, never one per chunk or duplicate final"
    );
    let anchor_text = sends[0].body_json::<Value>().unwrap()["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(anchor_text, "...", "must not send a stranded '...' anchor");
    assert!(anchor_text.ends_with(" ▉"), "interim anchor has cursor");

    assert!(
        edits.len() >= 2,
        "expected progressive in-place edits, got {}",
        edits.len()
    );
    let mut prev_len = anchor_text.trim_end_matches(" ▉").len();
    for (idx, req) in edits.iter().enumerate() {
        let body = req.body_json::<Value>().unwrap();
        assert_eq!(body["message_id"], 777, "every edit targets the one anchor");
        let text = body["text"].as_str().unwrap();
        let is_last = idx + 1 == edits.len();
        if is_last {
            assert_eq!(
                text, full_text,
                "final edit must strip cursor and match full text"
            );
            assert!(!text.ends_with(" ▉"));
        } else {
            assert!(text.ends_with(" ▉"));
            let visible_len = text.trim_end_matches(" ▉").len();
            assert!(
                visible_len >= prev_len,
                "edits must be monotonically ordered ({visible_len} < {prev_len})"
            );
            prev_len = visible_len;
        }
    }
}

#[tokio::test]
async fn streaming_5000_chars_respects_4096_utf16_limit_on_edits_and_chunks_only_overflow() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 888 }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/editMessageText"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 888 }
        })))
        .mount(&server)
        .await;

    let adapter = mock_telegram_adapter(&server);
    let gw = build_streaming_gateway(
        adapter.clone(),
        StreamConfig {
            edit_interval_ms: 20,
            buffer_threshold: 24,
            max_message_length: 4096,
            cursor: " ▉".into(),
            fresh_final_after_seconds: 0.0,
        },
    );
    gw.register_adapter("telegram", adapter).await;

    let full_text = format!("{}\n{}", "B".repeat(4000), "C".repeat(1000));
    let full_for_handler = full_text.clone();
    gw.set_streaming_handler(Arc::new(move |_, on_chunk| {
        let full = full_for_handler.clone();
        Box::pin(async move {
            for chunk in full.as_bytes().chunks(600) {
                on_chunk(std::str::from_utf8(chunk).unwrap().to_string());
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Ok(full)
        })
    }))
    .await;

    gw.route_message(&dm_msg("stream 5000 with 4096 cap"))
        .await
        .expect("streaming turn succeeds");

    let reqs = server.received_requests().await.expect("reqs");
    let sends: Vec<_> = reqs
        .iter()
        .filter(|r| r.url.path() == "/sendMessage")
        .collect();
    let edits: Vec<_> = reqs
        .iter()
        .filter(|r| r.url.path() == "/editMessageText")
        .collect();

    // 1 anchor send + 1 overflow tail chunk send (never N per-chunk sends).
    assert_eq!(sends.len(), 2);
    for edit in &edits {
        let text = edit.body_json::<Value>().unwrap()["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            utf16_len(&text) <= 4096,
            "every edit must fit inside Telegram 4096 UTF-16 budget"
        );
    }
    let last_edit_text = edits.last().unwrap().body_json::<Value>().unwrap()["text"]
        .as_str()
        .unwrap()
        .to_string();
    let tail_send_text = sends[1].body_json::<Value>().unwrap()["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(format!("{last_edit_text}{tail_send_text}"), full_text);
}

#[tokio::test]
async fn streaming_respects_config_interval_and_no_duplicate_final_when_identical() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 501 }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/editMessageText"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 501 }
        })))
        .mount(&server)
        .await;

    let adapter = mock_telegram_adapter(&server);
    let gw = build_streaming_gateway(
        adapter.clone(),
        StreamConfig {
            edit_interval_ms: 500,
            buffer_threshold: 24,
            max_message_length: 4096,
            cursor: String::new(),
            fresh_final_after_seconds: 0.0,
        },
    );
    gw.register_adapter("telegram", adapter).await;

    let exact_reply = "Exact streamed response matching final payload without cursor.";
    let reply_clone = exact_reply.to_string();
    gw.set_streaming_handler(Arc::new(move |_, on_chunk| {
        let reply = reply_clone.clone();
        Box::pin(async move {
            on_chunk(reply.clone());
            tokio::time::sleep(Duration::from_millis(60)).await;
            Ok(reply)
        })
    }))
    .await;

    gw.route_message(&dm_msg("identical stream"))
        .await
        .expect("turn ok");

    let reqs = server.received_requests().await.expect("reqs");
    let sends: Vec<_> = reqs
        .iter()
        .filter(|r| r.url.path() == "/sendMessage")
        .collect();
    let edits: Vec<_> = reqs
        .iter()
        .filter(|r| r.url.path() == "/editMessageText")
        .collect();
    assert_eq!(sends.len(), 1, "exactly one message sent");
    assert_eq!(
        edits.len(),
        0,
        "when streamed text already matches final exactly, no redundant edit or duplicate send"
    );
}

#[tokio::test]
async fn streaming_cleans_up_preview_on_empty_final_and_error() {
    for is_error in [false, true] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/sendMessage"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "result": { "message_id": 612 }
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/deleteMessage"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "result": true
            })))
            .mount(&server)
            .await;

        let adapter = mock_telegram_adapter(&server);
        let gw = build_streaming_gateway(
            adapter.clone(),
            StreamConfig {
                edit_interval_ms: 20,
                buffer_threshold: 24,
                max_message_length: 4096,
                cursor: " ▉".into(),
                fresh_final_after_seconds: 0.0,
            },
        );
        gw.register_adapter("telegram", adapter).await;
        gw.set_streaming_handler(Arc::new(move |_, on_chunk| {
            Box::pin(async move {
                on_chunk("Partial streamed preview text exceeding threshold.".into());
                tokio::time::sleep(Duration::from_millis(50)).await;
                if is_error {
                    Err(GatewayError::Platform("stream failed".into()))
                } else {
                    Ok("   ".into())
                }
            })
        }))
        .await;

        let res = gw.route_message(&dm_msg("cleanup test")).await;
        assert_eq!(res.is_err(), is_error);

        let reqs = server.received_requests().await.expect("reqs");
        let deletes: Vec<_> = reqs
            .iter()
            .filter(|r| r.url.path() == "/deleteMessage")
            .collect();
        assert_eq!(
            deletes.len(),
            1,
            "preview anchor must be deleted on empty/error (is_error={is_error})"
        );
        assert_eq!(
            deletes.len(),
            1,
            "preview anchor must be deleted on empty/error (is_error={is_error})"
        );
        assert_eq!(deletes[0].body_json::<Value>().unwrap()["message_id"], 612);
    }
}

fn mock_markdown_v2_telegram_adapter(server: &MockServer) -> Arc<TelegramAdapter> {
    let mut cfg: TelegramConfig = serde_json::from_value(serde_json::json!({
        "token": "fake_token_p1_4_md2",
        "parse_markdown": true
    }))
    .expect("cfg");
    cfg.typing_indicator = false;
    cfg.rich_messages = false;
    let mut adapter = TelegramAdapter::new(cfg).expect("adapter");
    adapter.api_base = server.uri();
    Arc::new(adapter)
}

fn has_odd_trailing_backslashes(text: &str) -> bool {
    text.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1
}

#[tokio::test]
async fn p1_4_long_cjk_streaming_single_anchor_no_duplicate_bubbles() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 901 }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/editMessageText"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 901 }
        })))
        .mount(&server)
        .await;

    let adapter = mock_telegram_adapter(&server);
    let gw = build_streaming_gateway(
        adapter.clone(),
        StreamConfig {
            edit_interval_ms: 20,
            buffer_threshold: 24,
            max_message_length: 4096,
            cursor: " ▉".into(),
            fresh_final_after_seconds: 0.0,
        },
    );
    gw.register_adapter("telegram", adapter).await;

    // 3000 CJK chars = 9000 UTF-8 bytes (> 4096 bytes!) but 3000 UTF-16 code units (<= 4096).
    let full_text = "中文字段".repeat(750);
    assert!(full_text.len() > 4096 * 2);
    assert_eq!(utf16_len(&full_text), 3000);

    let full_for_handler = full_text.clone();
    gw.set_streaming_handler(Arc::new(move |_, on_chunk| {
        let full = full_for_handler.clone();
        Box::pin(async move {
            // Emit a huge first chunk (> 4096 UTF-8 bytes, <= 4096 UTF-16) to test anchor send.
            let mid = full.char_indices().nth(1800).unwrap().0;
            on_chunk(full[..mid].to_string());
            tokio::time::sleep(Duration::from_millis(45)).await;
            on_chunk(full[mid..].to_string());
            tokio::time::sleep(Duration::from_millis(45)).await;
            Ok(full)
        })
    }))
    .await;

    gw.route_message(&dm_msg("long CJK single anchor"))
        .await
        .expect("streaming turn succeeds");

    let reqs = server.received_requests().await.expect("reqs");
    let sends: Vec<_> = reqs
        .iter()
        .filter(|r| r.url.path() == "/sendMessage")
        .collect();
    let edits: Vec<_> = reqs
        .iter()
        .filter(|r| r.url.path() == "/editMessageText")
        .collect();

    assert_eq!(
        sends.len(),
        1,
        "long CJK preview <= 4096 UTF-16 must send exactly ONE anchor bubble, got {}",
        sends.len()
    );
    assert!(!edits.is_empty(), "expected final edit on single anchor");
    let final_edit = edits.last().unwrap().body_json::<Value>().unwrap()["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(final_edit, full_text);
}

#[tokio::test]
async fn p1_4_long_cjk_markdown_v2_expansion_no_silent_clip_and_single_preview_anchor() {
    let server = MockServer::start().await;
    let next_id = std::sync::atomic::AtomicI64::new(1000);
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(move |_req: &wiremock::Request| {
            let id = next_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "result": { "message_id": id }
            }))
        })
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/editMessageText"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 1000 }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/deleteMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": true
        })))
        .mount(&server)
        .await;

    let adapter = mock_markdown_v2_telegram_adapter(&server);
    let gw = build_streaming_gateway(
        adapter.clone(),
        StreamConfig {
            edit_interval_ms: 20,
            buffer_threshold: 24,
            max_message_length: 4096,
            cursor: " ▉".into(),
            fresh_final_after_seconds: 0.0,
        },
    );
    gw.register_adapter("telegram", adapter).await;

    // 3600 raw UTF-16 units (<= 4096 raw!), but 400 * 4 = 1600 escaped MarkdownV2 punctuation chars
    // expand the rendered MarkdownV2 payload to 5200 UTF-16 code units (> 4096!).
    let full_text = "中文.测试_项-!".repeat(400);
    let expected_escaped = crate::format::to_telegram_markdown_v2(&full_text);
    assert_eq!(utf16_len(&full_text), 3600);
    assert!(utf16_len(&expected_escaped) > MAX_MESSAGE_LENGTH);

    let full_for_handler = full_text.clone();
    gw.set_streaming_handler(Arc::new(move |_, on_chunk| {
        let full = full_for_handler.clone();
        Box::pin(async move {
            // Send the entire raw payload in one streaming chunk so the preview itself
            // exceeds 4096 UTF-16 AFTER MarkdownV2 escaping!
            on_chunk(full.clone());
            tokio::time::sleep(Duration::from_millis(50)).await;
            Ok(full)
        })
    }))
    .await;

    gw.route_message(&dm_msg("long CJK MarkdownV2 expansion"))
        .await
        .expect("streaming turn succeeds");

    let reqs = server.received_requests().await.expect("reqs");
    let sends: Vec<_> = reqs
        .iter()
        .filter(|r| r.url.path() == "/sendMessage")
        .collect();
    let edits: Vec<_> = reqs
        .iter()
        .filter(|r| r.url.path() == "/editMessageText")
        .collect();
    let deletes: Vec<_> = reqs
        .iter()
        .filter(|r| r.url.path() == "/deleteMessage")
        .collect();

    // Preview anchor (id 1000) must be sent as ONE message, then deleted during finalization
    // because the escaped final answer exceeds 4096 UTF-16 and must NOT be silently clipped.
    assert_eq!(
        deletes.len(),
        1,
        "preview anchor must be deleted before chunked final send"
    );
    assert_eq!(deletes[0].body_json::<Value>().unwrap()["message_id"], 1000);
    assert!(
        edits.is_empty(),
        "over-limit final edit must not silently clip and send editMessageText"
    );

    // First send is the single capped preview anchor; remaining sends are the full escaped chunks.
    assert!(
        sends.len() >= 3,
        "expected 1 preview anchor + >=2 final chunks, got {}",
        sends.len()
    );
    for req in &sends {
        let body = req.body_json::<Value>().unwrap();
        assert_eq!(body["parse_mode"], "MarkdownV2");
        let text = body["text"].as_str().unwrap();
        assert!(
            utf16_len(text) <= MAX_MESSAGE_LENGTH,
            "every MarkdownV2 sendMessage must fit <= 4096 UTF-16 (got {})",
            utf16_len(text)
        );
        assert!(
            !has_odd_trailing_backslashes(text),
            "chunk must never end with a dangling MarkdownV2 escape backslash"
        );
    }

    let final_concat: String = sends[1..]
        .iter()
        .map(|req| {
            req.body_json::<Value>().unwrap()["text"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(
        final_concat, expected_escaped,
        "final delivered chunks must losslessly equal full MarkdownV2-escaped answer without clipping"
    );
}

#[tokio::test]
async fn p1_4_send_text_markdown_v2_splits_utf16_after_escaping_without_dangling_backslash() {
    let server = MockServer::start().await;
    let next_id = std::sync::atomic::AtomicI64::new(2000);
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(move |_req: &wiremock::Request| {
            let id = next_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "result": { "message_id": id }
            }))
        })
        .mount(&server)
        .await;

    let adapter = mock_markdown_v2_telegram_adapter(&server);

    // Carefully align an escaped dot `\.` right across the 4096 UTF-16 boundary:
    // 4095 CJK chars = 4095 UTF-16 units, followed by "." which escapes to "\." (2 UTF-16 units).
    // Byte 4095 in rendered text is '\', byte 4096 is '.'. The splitter MUST move '\' to chunk 2.
    let raw = format!("{}.{}", "汉".repeat(4095), "字_尾!");
    let expected = crate::format::to_telegram_markdown_v2(&raw);

    let ids = adapter
        .send_text("42", &raw, Some("MarkdownV2"), None)
        .await
        .expect("send_text succeeds");
    assert_eq!(ids.len(), 2);

    let reqs = server.received_requests().await.expect("reqs");
    assert_eq!(reqs.len(), 2);
    let mut parts = Vec::new();
    for req in &reqs {
        let body = req.body_json::<Value>().unwrap();
        assert_eq!(body["parse_mode"], "MarkdownV2");
        let chunk = body["text"].as_str().unwrap().to_string();
        assert!(utf16_len(&chunk) <= MAX_MESSAGE_LENGTH);
        assert!(
            !has_odd_trailing_backslashes(&chunk),
            "dangling escape backslash at chunk boundary!"
        );
        parts.push(chunk);
    }
    assert_eq!(parts[0], "汉".repeat(4095));
    assert!(parts[1].starts_with("\\."));
    assert_eq!(parts.concat(), expected);
}

#[tokio::test]
async fn p1_4_streaming_5000_cjk_chars_single_preview_anchor_and_exact_utf16_overflow() {
    let server = MockServer::start().await;
    let next_id = std::sync::atomic::AtomicI64::new(3000);
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(move |_req: &wiremock::Request| {
            let id = next_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "result": { "message_id": id }
            }))
        })
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/editMessageText"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 3000 }
        })))
        .mount(&server)
        .await;

    let adapter = mock_telegram_adapter(&server);
    let gw = build_streaming_gateway(
        adapter.clone(),
        StreamConfig {
            edit_interval_ms: 20,
            buffer_threshold: 24,
            max_message_length: 4096,
            cursor: " ▉".into(),
            fresh_final_after_seconds: 0.0,
        },
    );
    gw.register_adapter("telegram", adapter).await;

    // 5000 CJK chars = 15,000 UTF-8 bytes, 5000 UTF-16 code units.
    let full_text = format!("{}\n{}", "春".repeat(4000), "秋".repeat(999));
    assert_eq!(utf16_len(&full_text), 5000);
    let full_for_handler = full_text.clone();
    gw.set_streaming_handler(Arc::new(move |_, on_chunk| {
        let full = full_for_handler.clone();
        Box::pin(async move {
            let c1 = full.char_indices().nth(2500).unwrap().0;
            on_chunk(full[..c1].to_string());
            tokio::time::sleep(Duration::from_millis(45)).await;
            on_chunk(full[c1..].to_string());
            tokio::time::sleep(Duration::from_millis(45)).await;
            Ok(full)
        })
    }))
    .await;

    gw.route_message(&dm_msg("stream 5000 CJK chars"))
        .await
        .expect("streaming turn succeeds");

    let reqs = server.received_requests().await.expect("reqs");
    let sends: Vec<_> = reqs
        .iter()
        .filter(|r| r.url.path() == "/sendMessage")
        .collect();
    let edits: Vec<_> = reqs
        .iter()
        .filter(|r| r.url.path() == "/editMessageText")
        .collect();

    // Exactly 1 preview anchor send + 1 overflow tail send (never 4-5 byte-split sends).
    assert_eq!(
        sends.len(),
        2,
        "expected 1 anchor + 1 overflow tail, got {}",
        sends.len()
    );
    for edit in &edits {
        let text = edit.body_json::<Value>().unwrap()["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(utf16_len(&text) <= MAX_MESSAGE_LENGTH);
    }
    let last_edit = edits.last().unwrap().body_json::<Value>().unwrap()["text"]
        .as_str()
        .unwrap()
        .to_string();
    let tail = sends[1].body_json::<Value>().unwrap()["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(format!("{last_edit}{tail}"), full_text);
}

fn assert_balanced_telegram_html(html: &str) {
    let mut stack: Vec<String> = Vec::new();
    let bytes = html.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let end = html[i + 1..]
                .find('>')
                .unwrap_or_else(|| panic!("unclosed '<' tag in Telegram HTML: {html:?}"));
            let tag_body = html[i + 1..i + 1 + end].trim();
            if let Some(close) = tag_body.strip_prefix('/') {
                let name = close.split_whitespace().next().unwrap_or("");
                let popped = stack.pop().unwrap_or_else(|| {
                    panic!("unexpected closing tag </{name}> with empty stack in: {html:?}")
                });
                assert_eq!(
                    popped, name,
                    "mismatched closing tag </{name}> for <{popped}> in: {html:?}"
                );
            } else {
                let name = tag_body.split_whitespace().next().unwrap_or("");
                assert!(
                    matches!(
                        name,
                        "b" | "i" | "s" | "u" | "code" | "pre" | "a" | "blockquote" | "tg-spoiler"
                    ),
                    "unsupported Telegram HTML tag <{name}> in: {html:?}"
                );
                stack.push(name.to_string());
            }
            i = i + 1 + end + 1;
            continue;
        }
        if bytes[i] == b'&' {
            let tail = &html[i..];
            assert!(
                tail.starts_with("&amp;")
                    || tail.starts_with("&lt;")
                    || tail.starts_with("&gt;")
                    || tail.starts_with("&quot;"),
                "broken or unescaped '&' entity at byte {i} in: {html:?}"
            );
        }
        let ch_len = html[i..].chars().next().map(char::len_utf8).unwrap_or(1);
        i += ch_len;
    }
    assert!(
        stack.is_empty(),
        "unclosed Telegram HTML tags {stack:?} in: {html:?}"
    );
}

#[tokio::test]
async fn fix_c_outbound_markdown_converts_heading_bold_table_code_link_to_telegram_html() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 4101 }
        })))
        .mount(&server)
        .await;

    let adapter = mock_telegram_adapter(&server);
    let sample = "\
## 构建状态总结

本次包含 **加粗文本**、*斜体说明*、~~旧项~~ 与 `inline_code <T> & U`。
标识符 `snake_case_var` 与正文 snake_case_var 及算式 2 * 3 * 4 应保持原样。

- 第一项 **高亮**
- [x] 已验证任务
1. 步骤一

> 引用说明：<script>alert(1)</script> & 测试

详情见 [技术文档](https://example.com/docs?a=1&b=2)。

```rust
fn check(a: i32, b: i32) -> bool {
    a < b && b > 0
}
```

| 模块 | 状态 | 耗时 |
|---|---|---|
| **编译** | 通过 | `1.2s` |
| 测试 | 通过 | 3.4s |";

    adapter
        .send_message("42", sample, None)
        .await
        .expect("send_message succeeds");

    let reqs = server.received_requests().await.expect("reqs");
    assert_eq!(reqs.len(), 1);
    let body: Value = reqs[0].body_json().expect("json");
    assert_eq!(body["parse_mode"], "HTML");
    let rendered = body["text"].as_str().expect("text");
    assert_balanced_telegram_html(rendered);

    // No raw Markdown syntax leaked
    assert!(
        !rendered.contains("## "),
        "heading marker must not appear literally: {rendered}"
    );
    assert!(
        !rendered.contains("**"),
        "bold marker must not appear literally: {rendered}"
    );
    assert!(
        !rendered.contains("|---|"),
        "raw markdown table separator must not appear literally: {rendered}"
    );

    // Proper Telegram HTML tags & escaping
    assert!(rendered.contains("<b>构建状态总结</b>"), "{rendered}");
    assert!(rendered.contains("<b>加粗文本</b>"), "{rendered}");
    assert!(rendered.contains("<i>斜体说明</i>"), "{rendered}");
    assert!(rendered.contains("<s>旧项</s>"), "{rendered}");
    assert!(
        rendered.contains("<code>inline_code &lt;T&gt; &amp; U</code>"),
        "{rendered}"
    );
    assert!(rendered.contains("snake_case_var"), "{rendered}");
    assert!(rendered.contains("2 * 3 * 4"), "{rendered}");
    assert!(rendered.contains("• 第一项 <b>高亮</b>"), "{rendered}");
    assert!(rendered.contains("☑ 已验证任务"), "{rendered}");
    assert!(rendered.contains("1. 步骤一"), "{rendered}");
    assert!(
        rendered.contains(
            "<blockquote>引用说明：&lt;script&gt;alert(1)&lt;/script&gt; &amp; 测试</blockquote>"
        ),
        "{rendered}"
    );
    assert!(
        rendered.contains("<a href=\"https://example.com/docs?a=1&amp;b=2\">技术文档</a>"),
        "{rendered}"
    );
    assert!(
        rendered.contains("<pre><code class=\"language-rust\">fn check(a: i32, b: i32) -&gt; bool {\n    a &lt; b &amp;&amp; b &gt; 0\n}</code></pre>"),
        "{rendered}"
    );
    assert!(rendered.contains("<pre>模块"), "{rendered}");
    assert!(rendered.contains("</pre>"), "{rendered}");
}

#[tokio::test]
async fn fix_c_streaming_preview_and_final_edit_render_telegram_html() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 4201 }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/editMessageText"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 4201 }
        })))
        .mount(&server)
        .await;

    let adapter = mock_telegram_adapter(&server);
    let gw = build_streaming_gateway(
        adapter.clone(),
        StreamConfig {
            edit_interval_ms: 20,
            buffer_threshold: 16,
            max_message_length: 4096,
            cursor: " ▉".into(),
            fresh_final_after_seconds: 0.0,
        },
    );
    gw.register_adapter("telegram", adapter).await;

    let chunk1 = "## 实时流式报告\n\n正在生成 **分析**：\n```rust\nlet x = 1 < 2;\n";
    let chunk2 =
        "```\n\n| 指标 | 值 |\n|---|---|\n| 延迟 | 12ms |\n\n参考 [主页](https://example.com)";
    let full = format!("{chunk1}{chunk2}");
    let full_clone = full.clone();
    gw.set_streaming_handler(Arc::new(move |_, on_chunk| {
        let full = full_clone.clone();
        Box::pin(async move {
            on_chunk(chunk1.to_string());
            tokio::time::sleep(Duration::from_millis(45)).await;
            on_chunk(chunk2.to_string());
            tokio::time::sleep(Duration::from_millis(45)).await;
            Ok(full)
        })
    }))
    .await;

    gw.route_message(&dm_msg("stream formatted markdown"))
        .await
        .expect("streaming turn succeeds");

    let reqs = server.received_requests().await.expect("reqs");
    let sends: Vec<_> = reqs
        .iter()
        .filter(|r| r.url.path() == "/sendMessage")
        .collect();
    let edits: Vec<_> = reqs
        .iter()
        .filter(|r| r.url.path() == "/editMessageText")
        .collect();
    assert_eq!(sends.len(), 1);
    assert!(!edits.is_empty());

    // Every preview send & edit must be valid balanced HTML with parse_mode: "HTML"
    for req in sends.iter().chain(edits.iter()) {
        let body: Value = req.body_json().expect("json");
        assert_eq!(body["parse_mode"], "HTML");
        let text = body["text"].as_str().expect("text");
        assert_balanced_telegram_html(text);
    }

    let final_body: Value = edits.last().unwrap().body_json().expect("json");
    let final_text = final_body["text"].as_str().expect("text");
    assert!(final_text.contains("<b>实时流式报告</b>"));
    assert!(final_text.contains("<b>分析</b>"));
    assert!(final_text.contains("<pre><code class=\"language-rust\">let x = 1 &lt; 2;"));
    assert!(final_text.contains("<pre>指标"));
    assert!(final_text.contains("<a href=\"https://example.com\">主页</a>"));
    assert!(!final_text.contains("## "));
    assert!(!final_text.contains("**"));
}

#[tokio::test]
async fn fix_c_chunking_long_formatted_markdown_preserves_balanced_entities_and_utf16_limit() {
    let server = MockServer::start().await;
    let next_id = std::sync::atomic::AtomicI64::new(4300);
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(move |_req: &wiremock::Request| {
            let id = next_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "result": { "message_id": id }
            }))
        })
        .mount(&server)
        .await;

    let adapter = mock_telegram_adapter(&server);

    // Construct a long formatted Markdown message (> 7000 UTF-16 units) with:
    // - Headings, bold text with HTML entities (&, <, >) and emoji surrogate pairs (🚀)
    // - A giant fenced code block crossing the 4096 UTF-16 boundary
    // - A giant pipe table crossing a subsequent 4096 UTF-16 boundary
    // - Trailing link
    let bold_section = format!(
        "## 长文本分片测试\n\n**{}**\n\n",
        "验证🚀实体的 <安全> & 完整性测试段落 ".repeat(120)
    );
    let mut code_section = String::from("```rust\n");
    for idx in 0..90 {
        code_section.push_str(&format!(
            "let item_{idx} = check_value(a < b && c > {idx}); // 第{idx}行代码\n"
        ));
    }
    code_section.push_str("```\n\n");

    let mut table_section = String::from("| 编号 | 名称 | 状态 |\n|---|---|---|\n");
    for idx in 0..80 {
        table_section.push_str(&format!("| R{idx:02} | **模块_{idx}** & 校验 | 通过 |\n"));
    }
    let long_markdown = format!(
        "{bold_section}{code_section}{table_section}\n尾声见 [完整报告](https://example.com/report?k=1&v=2)。"
    );

    adapter
        .send_message("42", &long_markdown, None)
        .await
        .expect("long formatted send succeeds");

    let reqs = server.received_requests().await.expect("reqs");
    assert!(
        reqs.len() >= 3,
        "expected >= 3 chunked messages for long formatted payload, got {}",
        reqs.len()
    );

    let mut all_plain = String::new();
    for (idx, req) in reqs.iter().enumerate() {
        let body: Value = req.body_json().expect("json");
        assert_eq!(body["parse_mode"], "HTML", "chunk {idx} parse_mode");
        let text = body["text"].as_str().expect("text");
        let u16_len = utf16_len(text);
        assert!(
            u16_len <= MAX_MESSAGE_LENGTH,
            "chunk {idx} exceeds 4096 UTF-16: {u16_len}"
        );
        assert_balanced_telegram_html(text);
        assert!(!text.contains("## "), "chunk {idx} leaked ##");
        assert!(!text.contains("**"), "chunk {idx} leaked **");
        all_plain.push_str(&strip_telegram_html_tags(text));
    }

    assert!(all_plain.contains("长文本分片测试"));
    assert!(all_plain.contains("let item_0 = check_value(a < b && c > 0);"));
    assert!(all_plain.contains("let item_89 = check_value(a < b && c > 89);"));
    assert!(all_plain.contains("R00"));
    assert!(all_plain.contains("R79"));
    assert!(all_plain.contains("完整报告"));
}

#[tokio::test]
async fn fix_c_telegram_parse_entity_400_falls_back_to_plain_text() {
    let server = MockServer::start().await;
    let attempt = std::sync::atomic::AtomicUsize::new(0);
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(move |req: &wiremock::Request| {
            let n = attempt.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let body: Value = req.body_json().unwrap();
            if n == 0 && body.get("parse_mode").is_some() {
                ResponseTemplate::new(400).set_body_json(serde_json::json!({
                    "ok": false,
                    "error_code": 400,
                    "description": "Bad Request: can't parse entities: Can't find end tag"
                }))
            } else {
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "ok": true,
                    "result": { "message_id": 4401 }
                }))
            }
        })
        .mount(&server)
        .await;

    let adapter = mock_telegram_adapter(&server);
    adapter
        .send_message("42", "**重点** & <测试>", None)
        .await
        .expect("fallback retry succeeds");

    let reqs = server.received_requests().await.expect("reqs");
    assert_eq!(reqs.len(), 2);
    let first: Value = reqs[0].body_json().unwrap();
    assert_eq!(first["parse_mode"], "HTML");
    assert_eq!(first["text"], "<b>重点</b> &amp; &lt;测试&gt;");

    let second: Value = reqs[1].body_json().unwrap();
    assert!(
        second.get("parse_mode").is_none(),
        "fallback retry must omit parse_mode"
    );
    assert_eq!(second["text"], "重点 & <测试>");
}
