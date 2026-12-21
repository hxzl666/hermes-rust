//! Integration tests for W3 streaming edit and W5 media safety/routing contracts.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use hermes_config::session::SessionConfig;
use hermes_core::errors::GatewayError;
use hermes_core::traits::{MediaSendOptions, ParseMode, PlatformAdapter, SendMessageOptions};
use hermes_gateway::dm::DmManager;
use hermes_gateway::gateway::{
    sanitized_media_failure_notice, Gateway, GatewayConfig, IncomingMessage,
    VisionEnrichmentOutcome,
};
use hermes_gateway::platforms::helpers::{extract_media_markers, text_has_as_document_directive};
use hermes_gateway::session::SessionManager;
use hermes_gateway::stream::{utf16_len, StreamConfig, StreamManager};

#[derive(Default)]
struct RecordingTrackedAdapter {
    sent: Mutex<Vec<(String, String, Option<String>)>>,
    edits: Mutex<Vec<(String, String, String)>>,
    deletes: Mutex<Vec<(String, String)>>,
    files: Mutex<Vec<(String, String, bool, bool)>>,
    fail_files: bool,
}

#[async_trait]
impl PlatformAdapter for RecordingTrackedAdapter {
    async fn start(&self) -> Result<(), GatewayError> {
        Ok(())
    }
    async fn stop(&self) -> Result<(), GatewayError> {
        Ok(())
    }
    async fn send_message(
        &self,
        chat_id: &str,
        text: &str,
        _parse_mode: Option<ParseMode>,
    ) -> Result<(), GatewayError> {
        self.sent
            .lock()
            .unwrap()
            .push((chat_id.to_string(), text.to_string(), None));
        Ok(())
    }
    async fn send_message_with_options(
        &self,
        chat_id: &str,
        text: &str,
        _parse_mode: Option<ParseMode>,
        options: SendMessageOptions,
    ) -> Result<(), GatewayError> {
        self.sent
            .lock()
            .unwrap()
            .push((chat_id.to_string(), text.to_string(), options.thread_id));
        Ok(())
    }
    async fn send_message_tracked(
        &self,
        chat_id: &str,
        text: &str,
        _parse_mode: Option<ParseMode>,
        options: SendMessageOptions,
    ) -> Result<Option<String>, GatewayError> {
        let mut sent = self.sent.lock().unwrap();
        let id = format!("msg_{}", sent.len() + 1);
        sent.push((chat_id.to_string(), text.to_string(), options.thread_id));
        Ok(Some(id))
    }
    async fn edit_message(
        &self,
        chat_id: &str,
        message_id: &str,
        text: &str,
    ) -> Result<(), GatewayError> {
        self.edits.lock().unwrap().push((
            chat_id.to_string(),
            message_id.to_string(),
            text.to_string(),
        ));
        Ok(())
    }
    async fn delete_message(&self, chat_id: &str, message_id: &str) -> Result<bool, GatewayError> {
        self.deletes
            .lock()
            .unwrap()
            .push((chat_id.to_string(), message_id.to_string()));
        Ok(true)
    }
    async fn send_file(
        &self,
        chat_id: &str,
        file_path: &str,
        _caption: Option<&str>,
    ) -> Result<(), GatewayError> {
        self.files
            .lock()
            .unwrap()
            .push((chat_id.to_string(), file_path.to_string(), false, false));
        if self.fail_files {
            return Err(GatewayError::SendFailed("simulated upload failure".into()));
        }
        Ok(())
    }
    async fn send_file_with_media_options(
        &self,
        chat_id: &str,
        file_path: &str,
        _caption: Option<&str>,
        options: MediaSendOptions,
    ) -> Result<(), GatewayError> {
        self.files.lock().unwrap().push((
            chat_id.to_string(),
            file_path.to_string(),
            options.as_voice,
            options.as_document,
        ));
        if self.fail_files {
            return Err(GatewayError::SendFailed("simulated upload failure".into()));
        }
        Ok(())
    }
    fn is_running(&self) -> bool {
        true
    }
    fn platform_name(&self) -> &str {
        "recording"
    }
}

#[tokio::test]
async fn w3_streaming_defaults_and_in_place_edit_flow() {
    let cfg = StreamConfig::default();
    assert_eq!(cfg.edit_interval_ms, 800);
    assert_eq!(cfg.buffer_threshold, 24);
    assert_eq!(cfg.cursor, " ▉");
    assert_eq!(cfg.fresh_final_after_seconds, 0.0);

    let mgr = StreamManager::new(StreamConfig {
        max_message_length: 7,
        ..Default::default()
    });
    let utf8_text = "こんにちは🎉🚀world";
    assert_eq!(mgr.split_content(utf8_text).concat(), utf8_text);
    assert!(utf16_len("😀") == 2);

    let adapter = Arc::new(RecordingTrackedAdapter::default());
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("u1");
    let gw = Gateway::new(
        Arc::new(SessionManager::new(SessionConfig::default())),
        dm,
        GatewayConfig {
            streaming_enabled: true,
            streaming: StreamConfig {
                edit_interval_ms: 20,
                buffer_threshold: 24,
                max_message_length: 8192,
                cursor: " ▉".into(),
                fresh_final_after_seconds: 0.0,
            },
            ..GatewayConfig::default()
        },
    );
    gw.register_adapter("recording", adapter.clone()).await;
    let full_5000 = "X".repeat(5000);
    let full_for_handler = full_5000.clone();
    gw.set_streaming_handler(Arc::new(move |_, on_chunk| {
        let full = full_for_handler.clone();
        Box::pin(async move {
            for chunk in full.as_bytes().chunks(500) {
                on_chunk(std::str::from_utf8(chunk).unwrap().to_string());
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Ok(full)
        })
    }))
    .await;

    gw.route_message(&IncomingMessage {
        platform: "recording".into(),
        chat_id: "c1".into(),
        user_id: "u1".into(),
        text: "go".into(),
        message_id: Some("1".into()),
        thread_id: Some("t9".into()),
        is_dm: true,
    })
    .await
    .unwrap();

    let sent = adapter.sent.lock().unwrap();
    let edits = adapter.edits.lock().unwrap();
    assert_eq!(sent.len(), 1, "one anchor only across 5000-char stream");
    assert_eq!(sent[0].2.as_deref(), Some("t9"));
    assert!(edits.len() >= 2, "expected multiple ordered edits");
    assert_eq!(edits.last().unwrap().1, "msg_1");
    assert_eq!(edits.last().unwrap().2, full_5000);
}

#[tokio::test]
async fn w5_media_directives_enrichment_and_path_secrecy_end_to_end() {
    let raw = "Done\n[[audio_as_voice]]\n[[as_document]]\nMEDIA:/tmp/voice.ogg";
    assert!(text_has_as_document_directive(raw));
    let (cleaned, refs) = extract_media_markers(raw);
    assert_eq!(cleaned, "Done");
    assert_eq!(refs.len(), 1);
    assert!(refs[0].as_voice);
    assert!(refs[0].as_document);

    let notice = sanitized_media_failure_notice("/home/alice/private/secret.png", false, false);
    assert!(notice.contains("secret.png"));
    assert!(!notice.contains("/home"));
    assert!(!notice.contains("alice"));

    let adapter = Arc::new(RecordingTrackedAdapter {
        fail_files: true,
        ..Default::default()
    });
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("u1");
    let gw = Gateway::new(
        Arc::new(SessionManager::new(SessionConfig::default())),
        dm,
        GatewayConfig::default(),
    );
    gw.register_adapter("recording", adapter.clone()).await;
    gw.set_vision_enrichment_handler(Arc::new(|_| {
        Box::pin(async {
            Ok(VisionEnrichmentOutcome::NativeImage {
                path: "/tmp/cache/pic.png".into(),
            })
        })
    }));
    gw.set_transcription_enrichment_handler(Arc::new(|_| {
        Box::pin(async { Err("offline stt error".into()) })
    }));

    let tmp = tempfile::tempdir().unwrap();
    let voice = tmp.path().join("reply.ogg");
    std::fs::write(&voice, b"ogg").unwrap();

    gw.send_message(
        "recording",
        "c1",
        &format!("[[audio_as_voice]]\nMEDIA:{}", voice.display()),
        None,
    )
    .await
    .unwrap();

    let files = adapter.files.lock().unwrap();
    assert_eq!(files.len(), 1);
    assert!(files[0].2, "as_voice flag must reach adapter");
    assert!(!files[0].3);

    let sent = adapter.sent.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].1.contains("reply.ogg"));
    assert!(!sent[0].1.contains("/tmp"));
    assert!(!sent[0].1.contains("/home"));
}
