//! W5 Media inbound/outbound (B-2 P0 #1-#5) offline tests.

use std::sync::{Arc, Mutex};

use hermes_config::session::SessionConfig;
use hermes_core::traits::{MediaSendOptions, PlatformAdapter};
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::gateway_message::{
    parse_telegram_update_payload, telegram_gateway_message,
    telegram_gateway_message_with_downloads, InboundMediaKind, TelegramMediaGroupCoalescer,
};
use super::*;
use crate::dm::DmManager;
use crate::gateway::{
    Gateway, GatewayConfig, IncomingMessage as GatewayIncomingMessage, VisionEnrichmentOutcome,
};
use crate::session::SessionManager;

fn mock_telegram_adapter(server: &MockServer) -> TelegramAdapter {
    let mut cfg: TelegramConfig =
        serde_json::from_value(serde_json::json!({ "token": "fake_token_w5" })).expect("cfg");
    cfg.typing_indicator = false;
    let mut adapter = TelegramAdapter::new(cfg).expect("adapter");
    adapter.api_base = server.uri();
    adapter
}

#[test]
fn inbound_carrier_preserves_media_captions_and_new_types_without_unsupported() {
    let cases = [
        (
            serde_json::json!({
                "update_id": 1,
                "message": {
                    "message_id": 10,
                    "chat": {"id": 42, "type": "private"},
                    "from": {"id": 42, "username": "alice"},
                    "caption": "What is in this screenshot?",
                    "photo": [{"file_id": "ph_1", "file_unique_id": "u1", "width": 800, "height": 600}]
                }
            }),
            InboundMediaKind::Photo,
            Some("What is in this screenshot?"),
            "ph_1",
        ),
        (
            serde_json::json!({
                "update_id": 2,
                "message": {
                    "message_id": 11,
                    "chat": {"id": 42, "type": "private"},
                    "from": {"id": 42},
                    "voice": {"file_id": "vc_1", "file_unique_id": "u2", "duration": 5}
                }
            }),
            InboundMediaKind::Voice,
            None,
            "vc_1",
        ),
        (
            serde_json::json!({
                "update_id": 3,
                "message": {
                    "message_id": 12,
                    "chat": {"id": 42, "type": "private"},
                    "from": {"id": 42},
                    "document": {"file_id": "doc_1", "file_name": "report.pdf", "mime_type": "application/pdf", "file_size": 1024}
                }
            }),
            InboundMediaKind::Document,
            None,
            "doc_1",
        ),
        (
            serde_json::json!({
                "update_id": 4,
                "message": {
                    "message_id": 13,
                    "chat": {"id": 42, "type": "private"},
                    "from": {"id": 42},
                    "sticker": {"file_id": "st_1", "file_unique_id": "u4", "emoji": "🔥"}
                }
            }),
            InboundMediaKind::Sticker,
            None,
            "st_1",
        ),
        (
            serde_json::json!({
                "update_id": 5,
                "message": {
                    "message_id": 14,
                    "chat": {"id": 42, "type": "private"},
                    "from": {"id": 42},
                    "audio": {"file_id": "aud_1", "duration": 30, "file_name": "song.mp3", "mime_type": "audio/mpeg", "file_size": 2048}
                }
            }),
            InboundMediaKind::Audio,
            None,
            "aud_1",
        ),
        (
            serde_json::json!({
                "update_id": 6,
                "message": {
                    "message_id": 15,
                    "chat": {"id": 42, "type": "private"},
                    "from": {"id": 42},
                    "animation": {"file_id": "anim_1", "duration": 3, "width": 320, "height": 240, "file_name": "loop.gif", "mime_type": "video/mp4", "file_size": 4096}
                }
            }),
            InboundMediaKind::Animation,
            None,
            "anim_1",
        ),
        (
            serde_json::json!({
                "update_id": 7,
                "message": {
                    "message_id": 16,
                    "chat": {"id": 42, "type": "private"},
                    "from": {"id": 42},
                    "video_note": {"file_id": "vn_1", "length": 240, "duration": 4, "file_size": 3000}
                }
            }),
            InboundMediaKind::VideoNote,
            None,
            "vn_1",
        ),
    ];

    for (raw, expected_kind, expected_caption, expected_file_id) in cases {
        let payload = parse_telegram_update_payload(&raw).expect("payload parsed");
        assert_eq!(payload.media.len(), 1);
        assert_eq!(payload.media[0].kind, expected_kind);
        assert_eq!(payload.media[0].file_id, expected_file_id);

        let gw_msg = telegram_gateway_message(payload.incoming);
        assert!(
            !gw_msg.text.contains("[unsupported message]"),
            "{expected_kind:?} must never become [unsupported message]: {}",
            gw_msg.text
        );
        assert!(gw_msg.text.contains(expected_file_id));
        if let Some(cap) = expected_caption {
            assert!(gw_msg.text.contains(cap), "caption must be preserved");
        }
    }
}

#[test]
fn media_group_coalescer_merges_album_photos_and_caption() {
    let mut coalescer = TelegramMediaGroupCoalescer::default();
    for (idx, caption) in [(1, Some("Album caption")), (2, None), (3, None)] {
        let mut msg = serde_json::json!({
            "message_id": 100 + idx,
            "chat": {"id": 42, "type": "private"},
            "from": {"id": 42},
            "media_group_id": "grp_999",
            "photo": [{"file_id": format!("album_ph_{idx}"), "file_unique_id": format!("u{idx}"), "width": 640, "height": 480}]
        });
        if let Some(c) = caption {
            msg["caption"] = serde_json::Value::String(c.into());
        }
        let raw = serde_json::json!({"update_id": idx, "message": msg});
        let payload = parse_telegram_update_payload(&raw).expect("album item");
        assert_eq!(payload.media_group_id.as_deref(), Some("grp_999"));
        assert!(coalescer.push(payload).is_none());
    }
    let merged = coalescer.flush_group(42, "grp_999").expect("merged album");
    assert_eq!(merged.media.len(), 3);
    assert_eq!(merged.incoming.text.as_deref(), Some("Album caption"));
}

#[tokio::test]
async fn outbound_as_voice_and_as_document_select_expected_endpoints() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": {"message_id": 901}
        })))
        .mount(&server)
        .await;

    let adapter = mock_telegram_adapter(&server);
    let dir = tempfile::tempdir().unwrap();
    let ogg = dir.path().join("reply.ogg");
    let opus = dir.path().join("reply.opus");
    let png = dir.path().join("fullres.png");
    let mp3 = dir.path().join("clip.mp3");
    std::fs::write(&ogg, b"OggS-fake").unwrap();
    std::fs::write(&opus, b"Opus-fake").unwrap();
    std::fs::write(&png, b"\x89PNG-fake").unwrap();
    std::fs::write(&mp3, b"not-a-valid-mp3-forces-fallback").unwrap();

    adapter
        .send_file_with_media_options(
            "42",
            ogg.to_str().unwrap(),
            None,
            MediaSendOptions::default().with_as_voice(true),
        )
        .await
        .unwrap();
    adapter
        .send_file_with_media_options(
            "42",
            opus.to_str().unwrap(),
            None,
            MediaSendOptions::default().with_as_voice(true),
        )
        .await
        .unwrap();
    adapter
        .send_file_with_media_options(
            "42",
            png.to_str().unwrap(),
            Some("Uncompressed"),
            MediaSendOptions::default().with_as_document(true),
        )
        .await
        .unwrap();
    adapter
        .send_image_url_with_media_options(
            "42",
            "https://example.invalid/fullres.png",
            Some("URL as doc"),
            MediaSendOptions::default().with_as_document(true),
        )
        .await
        .unwrap();
    adapter
        .send_file_with_media_options(
            "42",
            mp3.to_str().unwrap(),
            None,
            MediaSendOptions::default().with_as_voice(true),
        )
        .await
        .unwrap();

    let reqs = server.received_requests().await.unwrap();
    let paths: Vec<_> = reqs.iter().map(|r| r.url.path()).collect();
    assert_eq!(paths[0], "/sendVoice", ".ogg with as_voice uses sendVoice");
    assert_eq!(paths[1], "/sendVoice", ".opus with as_voice uses sendVoice");
    assert_eq!(
        paths[2], "/sendDocument",
        "local png with as_document uses sendDocument"
    );
    assert_eq!(
        paths[3], "/sendDocument",
        "image url with as_document uses sendDocument"
    );
    assert_ne!(
        paths[4], "/sendAudio",
        "as_voice must never silently fall back to sendAudio"
    );
    assert!(
        paths[4] == "/sendVoice" || paths[4] == "/sendDocument",
        "as_voice non-ogg uses sendVoice (if transcoded) or documented sendDocument fallback, got {}",
        paths[4]
    );
}

#[tokio::test]
async fn mock_get_file_download_caches_within_limit_and_reports_oversized_notice() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/getFile"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": {
                "file_id": "ph_dl_1",
                "file_path": "photos/cat.jpg",
                "file_size": 12
            }
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/file/botfake_token_w5/photos/cat.jpg"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"FAKEJPEGDATA"))
        .mount(&server)
        .await;

    let adapter = mock_telegram_adapter(&server);
    let cache_dir = tempfile::tempdir().unwrap();

    // 1) Within limit: downloads and embeds cached path in carrier line.
    let raw_ok = serde_json::json!({
        "update_id": 100,
        "message": {
            "message_id": 200,
            "chat": {"id": 42, "type": "private"},
            "from": {"id": 42},
            "caption": "describe this",
            "photo": [{"file_id": "ph_dl_1", "file_unique_id": "u1", "width": 100, "height": 100}]
        }
    });
    let payload_ok = parse_telegram_update_payload(&raw_ok).unwrap();
    let gw_msg =
        telegram_gateway_message_with_downloads(&adapter, payload_ok, cache_dir.path(), 1024).await;
    assert!(gw_msg.text.contains("describe this"));
    assert!(gw_msg.text.contains("path="));
    let refs = Gateway::parse_inbound_media_carrier_lines(&gw_msg.text);
    assert_eq!(refs.len(), 1);
    let cached_path = refs[0].path.as_deref().expect("cached path");
    assert_eq!(std::fs::read(cached_path).unwrap(), b"FAKEJPEGDATA");

    // 2) Oversized video (>20MB) produces clear oversized notice, never silent drop.
    let raw_big = serde_json::json!({
        "update_id": 101,
        "message": {
            "message_id": 201,
            "chat": {"id": 42, "type": "private"},
            "from": {"id": 42},
            "video": {
                "file_id": "vid_big",
                "file_name": "huge.mp4",
                "mime_type": "video/mp4",
                "file_size": 25_000_000
            }
        }
    });
    let payload_big = parse_telegram_update_payload(&raw_big).unwrap();
    let gw_big = telegram_gateway_message_with_downloads(
        &adapter,
        payload_big,
        cache_dir.path(),
        20 * 1024 * 1024,
    )
    .await;
    assert!(
        gw_big.text.contains("oversized") && gw_big.text.contains("huge.mp4"),
        "expected oversized notice: {}",
        gw_big.text
    );
}

#[tokio::test]
async fn gateway_vision_and_stt_mockable_seams_enrich_and_echo_without_host_path_leak() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 301 }
        })))
        .mount(&server)
        .await;

    let adapter = Arc::new(mock_telegram_adapter(&server));
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("42");
    let gw = Gateway::new(sessions, dm, GatewayConfig::default());
    gw.register_adapter("telegram", adapter).await;

    gw.set_vision_enrichment_handler(Arc::new(|req| {
        Box::pin(async move {
            assert_eq!(req.mime_type, "image/jpeg");
            Ok(VisionEnrichmentOutcome::Description(
                "A terminal screenshot showing passing tests".into(),
            ))
        })
    }));
    gw.set_transcription_enrichment_handler(Arc::new(|req| {
        Box::pin(async move {
            assert!(req.is_voice);
            assert!(req.file_name.ends_with(".ogg"));
            Ok("check deployment status".into())
        })
    }));

    let seen_prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_clone = seen_prompts.clone();
    gw.set_message_handler(Arc::new(move |msgs| {
        let seen = seen_clone.clone();
        Box::pin(async move {
            let last = msgs
                .last()
                .and_then(|m| m.content.clone())
                .unwrap_or_default();
            seen.lock().unwrap().push(last);
            Ok("acknowledged".into())
        })
    }))
    .await;

    // Photo turn
    let photo_in = GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: "What is this?\n[inbound_media kind=photo mime=image/jpeg name=shot.jpg path=/tmp/hermes/shot.jpg]".into(),
        message_id: Some("1".into()),
        thread_id: None,
        is_dm: true,
    };
    gw.route_message(&photo_in).await.unwrap();

    // Voice (.ogg) turn
    let voice_in = GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: "[voice message]\n[inbound_media kind=voice mime=audio/ogg name=voice.ogg path=/tmp/hermes/voice.ogg]".into(),
        message_id: Some("2".into()),
        thread_id: None,
        is_dm: true,
    };
    gw.route_message(&voice_in).await.unwrap();

    {
        let prompts = seen_prompts.lock().unwrap();
        assert!(prompts[0].contains("A terminal screenshot showing passing tests"));
        assert!(prompts[1].contains("check deployment status"));
    }

    let reqs = server.received_requests().await.unwrap();
    let texts: Vec<String> = reqs
        .iter()
        .filter(|r| r.url.path() == "/sendMessage")
        .filter_map(|r| r.body_json::<Value>().ok())
        .filter_map(|v| v["text"].as_str().map(ToOwned::to_owned))
        .collect();
    assert!(
        texts
            .iter()
            .any(|t| t.contains("🎙️ \"check deployment status\"")),
        "voice transcript must be echoed back to chat: {texts:?}"
    );
}

#[tokio::test]
async fn multipart_429_retries_and_utf16_emoji_caption_truncates_safely() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendPhoto"))
        .respond_with(ResponseTemplate::new(429).set_body_json(serde_json::json!({
            "ok": false,
            "parameters": {"retry_after": 0}
        })))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sendPhoto"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": {"message_id": 999}
        })))
        .expect(1)
        .mount(&server)
        .await;

    let adapter = mock_telegram_adapter(&server);
    let dir = tempfile::tempdir().unwrap();
    let img = dir.path().join("emoji.png");
    std::fs::write(&img, b"PNG").unwrap();
    // 600 emojis = 1200 UTF-16 code units (> 1024 Telegram UTF-16 caption cap).
    let emoji_caption = "😀".repeat(600);
    let msg_id = adapter
        .send_photo("42", img.to_str().unwrap(), Some(&emoji_caption))
        .await
        .expect("429 retry should recover and succeed");
    assert_eq!(msg_id, 999);

    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 2);
    let body = std::str::from_utf8(&reqs[1].body).unwrap();
    let expected_caption = "😀".repeat(512);
    assert!(
        body.contains(&format!("name=\"caption\"\r\n\r\n{expected_caption}\r\n")),
        "caption must be bounded to 1024 UTF-16 code units (512 surrogate-pair emojis)"
    );
}

#[tokio::test]
async fn outbound_media_failure_never_leaks_home_or_tmp_paths() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendDocument"))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "ok": false,
            "description": "Bad Request: upload rejected"
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 700 }
        })))
        .mount(&server)
        .await;

    let adapter = Arc::new(mock_telegram_adapter(&server));
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let gw = Gateway::with_defaults(sessions, GatewayConfig::default());
    gw.register_adapter("telegram", adapter).await;

    let dir = tempfile::tempdir().unwrap();
    let secret_file = dir.path().join("quarterly.pdf");
    std::fs::write(&secret_file, b"%PDF-1.4").unwrap();

    gw.send_message(
        "telegram",
        "42",
        &format!("[[as_document]]\nMEDIA:{}", secret_file.display()),
        None,
    )
    .await
    .expect("failure notice sent");

    let reqs = server.received_requests().await.unwrap();
    let sent_texts: Vec<String> = reqs
        .iter()
        .filter(|r| r.url.path() == "/sendMessage")
        .filter_map(|r| r.body_json::<Value>().ok())
        .filter_map(|v| v["text"].as_str().map(ToOwned::to_owned))
        .collect();
    assert_eq!(sent_texts.len(), 1);
    let notice = &sent_texts[0];
    assert!(
        notice.contains("quarterly.pdf"),
        "should include basename: {notice}"
    );
    assert!(
        !notice.contains("/tmp")
            && !notice.contains("/home")
            && !notice.contains(&dir.path().display().to_string()),
        "failure notice must NEVER leak host path: {notice}"
    );
}

#[tokio::test]
async fn live_poll_gateway_routes_media_downloads_oversized_notices_and_coalesced_albums() {
    use std::time::Duration;
    use wiremock::matchers::body_partial_json;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/deleteWebhook"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"ok": true, "result": true})),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"ok": true, "result": {"message_id": 888}})),
        )
        .mount(&server)
        .await;

    // Mount getFile + download endpoints for document, sticker, captioned photo, and 2 album photos.
    let files = [
        ("live_doc_1", "docs/spec.pdf", b"%PDF-live".as_slice()),
        (
            "live_st_1",
            "stickers/fire.webp",
            b"RIFFWEBP-live".as_slice(),
        ),
        ("live_ph_1", "photos/chart.jpg", b"JPEG-CHART".as_slice()),
        ("live_alb_1", "photos/alb1.jpg", b"JPEG-ALB-1".as_slice()),
        ("live_alb_2", "photos/alb2.jpg", b"JPEG-ALB-2".as_slice()),
    ];
    for (file_id, remote_path, bytes) in files {
        Mock::given(method("POST"))
            .and(path("/getFile"))
            .and(body_partial_json(serde_json::json!({"file_id": file_id})))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "result": {
                    "file_id": file_id,
                    "file_path": remote_path,
                    "file_size": bytes.len()
                }
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/file/botfake_token_w5/{remote_path}")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes.to_vec()))
            .expect(1)
            .mount(&server)
            .await;
    }

    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .and(body_partial_json(serde_json::json!({"offset": 0})))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": [
                {
                    "update_id": 1,
                    "message": {
                        "message_id": 10,
                        "chat": {"id": 42, "type": "private"},
                        "from": {"id": 42, "username": "alice"},
                        "document": {
                            "file_id": "live_doc_1",
                            "file_name": "spec.pdf",
                            "mime_type": "application/pdf",
                            "file_size": 9
                        }
                    }
                },
                {
                    "update_id": 2,
                    "message": {
                        "message_id": 11,
                        "chat": {"id": 42, "type": "private"},
                        "from": {"id": 42, "username": "alice"},
                        "sticker": {
                            "file_id": "live_st_1",
                            "file_unique_id": "u_st_1",
                            "emoji": "🔥"
                        }
                    }
                },
                {
                    "update_id": 3,
                    "message": {
                        "message_id": 12,
                        "chat": {"id": 42, "type": "private"},
                        "from": {"id": 42, "username": "alice"},
                        "caption": "Summarize this chart",
                        "photo": [{
                            "file_id": "live_ph_1",
                            "file_unique_id": "u_ph_1",
                            "width": 640,
                            "height": 480
                        }]
                    }
                },
                {
                    "update_id": 4,
                    "message": {
                        "message_id": 13,
                        "chat": {"id": 42, "type": "private"},
                        "from": {"id": 42, "username": "alice"},
                        "video": {
                            "file_id": "live_vid_huge",
                            "file_name": "big_movie.mp4",
                            "mime_type": "video/mp4",
                            "file_size": 25000000
                        }
                    }
                },
                {
                    "update_id": 5,
                    "message": {
                        "message_id": 14,
                        "chat": {"id": 42, "type": "private"},
                        "from": {"id": 42, "username": "alice"},
                        "media_group_id": "live_album_77",
                        "caption": "Compare these two photos",
                        "photo": [{
                            "file_id": "live_alb_1",
                            "file_unique_id": "u_alb_1",
                            "width": 320,
                            "height": 240
                        }]
                    }
                },
                {
                    "update_id": 6,
                    "message": {
                        "message_id": 15,
                        "chat": {"id": 42, "type": "private"},
                        "from": {"id": 42, "username": "alice"},
                        "media_group_id": "live_album_77",
                        "photo": [{
                            "file_id": "live_alb_2",
                            "file_unique_id": "u_alb_2",
                            "width": 320,
                            "height": 240
                        }]
                    }
                }
            ]
        })))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/getUpdates"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"ok": true, "result": []}))
                .set_delay(Duration::from_millis(25)),
        )
        .mount(&server)
        .await;

    let cache_dir = tempfile::tempdir().unwrap();
    let mut cfg: TelegramConfig = serde_json::from_value(serde_json::json!({
        "token": "fake_token_w5",
        "allowed_users": ["42"],
        "text_batch_delay_ms": 0,
        "command_menu_enabled": false,
        "polling": true
    }))
    .expect("cfg");
    cfg.typing_indicator = false;
    let adapter = Arc::new(
        TelegramAdapter::new(cfg)
            .expect("adapter")
            .with_api_base_for_test(server.uri()),
    );
    adapter.start().await.expect("start adapter");

    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("42");
    let gw = Gateway::new(
        Arc::new(SessionManager::new(SessionConfig::default())),
        dm,
        GatewayConfig {
            media_cache_dir: Some(cache_dir.path().to_string_lossy().into_owned()),
            ..GatewayConfig::default()
        },
    );
    gw.register_adapter("telegram", adapter.clone()).await;

    let seen_prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_clone = seen_prompts.clone();
    gw.set_message_handler(Arc::new(move |msgs| {
        let seen = seen_clone.clone();
        Box::pin(async move {
            let last = msgs
                .last()
                .and_then(|m| m.content.clone())
                .unwrap_or_default();
            seen.lock().unwrap().push(last);
            Ok("ok".into())
        })
    }))
    .await;

    // 5 turns expected: doc, sticker, captioned photo, oversized video, and 1 coalesced album turn.
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            biased;
            () = adapter.poll_gateway(&gw) => panic!("poll_gateway exited unexpectedly"),
            () = async {
                loop {
                    if seen_prompts.lock().unwrap().len() >= 5 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            } => {}
        }
    })
    .await
    .expect("all 5 live media turns should be routed via poll_gateway");

    let prompts = seen_prompts.lock().unwrap().clone();
    assert_eq!(
        prompts.len(),
        5,
        "album must coalesce into 1 turn (5 total): {prompts:#?}"
    );

    // 1) Captionless document: cached on disk with [inbound_media kind=document ...]
    assert!(!prompts[0].contains("[unsupported message]"));
    let doc_refs = Gateway::parse_inbound_media_carrier_lines(&prompts[0]);
    assert_eq!(doc_refs.len(), 1);
    assert_eq!(doc_refs[0].kind, "document");
    assert_eq!(doc_refs[0].file_name, "spec.pdf");
    assert_eq!(
        std::fs::read(doc_refs[0].path.as_deref().expect("cached doc path")).unwrap(),
        b"%PDF-live"
    );

    // 2) Captionless sticker: cached on disk with [inbound_media kind=sticker ...]
    assert!(!prompts[1].contains("[unsupported message]"));
    let st_refs = Gateway::parse_inbound_media_carrier_lines(&prompts[1]);
    assert_eq!(st_refs.len(), 1);
    assert_eq!(st_refs[0].kind, "sticker");
    assert_eq!(
        std::fs::read(st_refs[0].path.as_deref().expect("cached sticker path")).unwrap(),
        b"RIFFWEBP-live"
    );

    // 3) Caption-bearing photo: keeps BOTH caption and cached photo carrier line
    assert!(prompts[2].contains("Summarize this chart"));
    let ph_refs = Gateway::parse_inbound_media_carrier_lines(&prompts[2]);
    assert_eq!(ph_refs.len(), 1);
    assert_eq!(ph_refs[0].kind, "photo");
    assert_eq!(
        std::fs::read(ph_refs[0].path.as_deref().expect("cached photo path")).unwrap(),
        b"JPEG-CHART"
    );

    // 4) Oversized video: clear oversized notice, never downloaded
    assert!(
        prompts[3].contains("oversized") && prompts[3].contains("big_movie.mp4"),
        "expected oversized video notice: {}",
        prompts[3]
    );

    // 5) Coalesced album: 1 turn with caption and both downloaded photo attachments
    assert!(prompts[4].contains("Compare these two photos"));
    let alb_refs = Gateway::parse_inbound_media_carrier_lines(&prompts[4]);
    assert_eq!(
        alb_refs.len(),
        2,
        "expected 2 coalesced album photos: {}",
        prompts[4]
    );
    assert_eq!(
        std::fs::read(alb_refs[0].path.as_deref().expect("alb1 path")).unwrap(),
        b"JPEG-ALB-1"
    );
    assert_eq!(
        std::fs::read(alb_refs[1].path.as_deref().expect("alb2 path")).unwrap(),
        b"JPEG-ALB-2"
    );

    server.verify().await;
}

#[tokio::test]
async fn native_image_outcome_attaches_real_bytes_to_turn_context_and_multimodal_message() {
    use base64::Engine as _;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"ok": true, "result": {"message_id": 401}})),
        )
        .mount(&server)
        .await;

    let tmp = tempfile::tempdir().unwrap();
    let png_path = tmp.path().join("chart.png");
    let png_bytes = b"\x89PNG\r\n\x1a\nFAKEPNGPAYLOAD".to_vec();
    std::fs::write(&png_path, &png_bytes).unwrap();
    let expected_data_url = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&png_bytes)
    );

    let adapter = Arc::new(mock_telegram_adapter(&server));
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("42");
    let gw = Gateway::new(sessions, dm, GatewayConfig::default());
    gw.register_adapter("telegram", adapter).await;

    gw.set_vision_enrichment_handler(Arc::new(|req| {
        Box::pin(async move {
            Ok(VisionEnrichmentOutcome::NativeImage {
                path: req.path_or_url,
            })
        })
    }));

    let captured_content = Arc::new(Mutex::new(None::<String>));
    let captured_images = Arc::new(Mutex::new(Vec::new()));
    let content_clone = captured_content.clone();
    let images_clone = captured_images.clone();
    gw.set_message_handler_with_context(Arc::new(move |msgs, ctx| {
        let content_slot = content_clone.clone();
        let images_slot = images_clone.clone();
        Box::pin(async move {
            *content_slot.lock().unwrap() = msgs.last().and_then(|m| m.content.clone());
            *images_slot.lock().unwrap() = ctx.native_images;
            Ok("saw the chart".into())
        })
    }))
    .await;

    let incoming = GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: format!(
            "Explain this chart\n[inbound_media kind=photo mime=image/png name=chart.png path={}]",
            png_path.display()
        ),
        message_id: Some("99".into()),
        thread_id: None,
        is_dm: true,
    };
    gw.route_message(&incoming).await.expect("route photo");

    let images = captured_images.lock().unwrap().clone();
    assert_eq!(
        images.len(),
        1,
        "turn context must carry NativeImageAttachment"
    );
    assert_eq!(images[0].path, png_path.display().to_string());
    assert_eq!(images[0].mime_type, "image/png");
    assert_eq!(images[0].file_name, "chart.png");
    assert_eq!(images[0].image_url, expected_data_url);

    let wire = captured_content
        .lock()
        .unwrap()
        .clone()
        .expect("multimodal user content");
    assert!(
        !wire.contains("[vision_native_image:"),
        "NativeImage must NOT downgrade to a filename-only note: {wire}"
    );
    let json_payload = wire
        .strip_prefix("__hermes_acp_parts_json__:")
        .expect("must encode multimodal parts array for LLM providers");
    let parts: Value = serde_json::from_str(json_payload).expect("valid parts json");
    let arr = parts.as_array().expect("parts array");
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0]["type"], "text");
    assert_eq!(arr[0]["text"], "Explain this chart");
    assert_eq!(arr[1]["type"], "image_url");
    assert_eq!(arr[1]["image_url"]["url"], expected_data_url);
}
