use super::*;
use hermes_config::session::SessionConfig;

#[test]
fn command_name_resolves_only_the_first_slash_token() {
    for (text, expected) in [
        ("ordinary text", None),
        ("   / \t", None),
        ("  /STATUS\tverbose", Some("status")),
        ("/  Summary all", Some("summary")),
    ] {
        assert_eq!(Gateway::extract_command_name(text).as_deref(), expected);
    }
}

#[test]
fn command_preview_counts_characters_after_trimming() {
    let boundary = "é".repeat(60);
    assert_eq!(
        Gateway::gateway_command_preview(&format!("  {boundary}  ")),
        boundary
    );
    assert_eq!(
        Gateway::gateway_command_preview(&format!("  {boundary}x  ")),
        format!("{boundary}...")
    );
}

#[test]
fn compaction_excerpt_requires_nonempty_text_and_limits_long_messages() {
    let output_only = Message::assistant_with_tool_calls(None, Vec::new());
    let blank = Message::user(" \n\t ");
    assert!(Gateway::summarize_removed_messages(&[output_only.clone(), blank.clone()]).is_err());

    let long_message = "é".repeat(181);
    let summary = Gateway::summarize_removed_messages(&[
        output_only,
        blank,
        Message::user("workshop\n  agenda"),
        Message::assistant(long_message),
    ])
    .unwrap();
    let bullets: Vec<_> = summary.lines().skip(1).collect();
    let excerpt = format!("• assistant: {}...", "é".repeat(177));
    assert_eq!(bullets, ["• user: workshop agenda", excerpt.as_str()]);
}

#[test]
fn configuration_signature_is_stable_and_changes_with_the_model() {
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let first = Gateway::with_defaults(sessions.clone(), GatewayConfig::default());
    let same = Gateway::with_defaults(sessions.clone(), GatewayConfig::default());
    let changed = Gateway::with_defaults(
        sessions,
        GatewayConfig {
            model: Some("workshop-model".into()),
            ..GatewayConfig::default()
        },
    );

    assert_eq!(
        first.agent_config_signature(),
        same.agent_config_signature()
    );
    assert_ne!(
        first.agent_config_signature(),
        changed.agent_config_signature()
    );
}

#[tokio::test]
async fn smart_model_routing_requires_a_configured_model() {
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let missing = Gateway::with_defaults(sessions.clone(), GatewayConfig::default());
    missing
        .maybe_apply_smart_model_routing("workshop", "write a summary")
        .await;
    assert!(!missing.runtime_state.read().await.contains_key("workshop"));

    let configured = Gateway::with_defaults(
        sessions,
        GatewayConfig {
            model: Some("workshop-model".into()),
            ..GatewayConfig::default()
        },
    );
    configured
        .maybe_apply_smart_model_routing("workshop", "write a summary")
        .await;
    assert_eq!(
        configured.runtime_state.read().await["workshop"]
            .model
            .as_deref(),
        Some("workshop-model")
    );
}

#[test]
fn sanitized_media_failure_notice_hides_host_paths_and_labels_kind() {
    let cases = [
        (
            "/home/alice/secret/photo.png",
            false,
            false,
            "图片",
            "photo.png",
        ),
        ("/tmp/private/voice.ogg", true, false, "语音", "voice.ogg"),
        ("/var/data/doc.png", false, true, "文档", "doc.png"),
        ("/tmp/clip.mp4", false, false, "视频", "clip.mp4"),
    ];
    for (raw, as_voice, as_doc, kind, basename) in cases {
        let notice = sanitized_media_failure_notice(raw, as_voice, as_doc);
        assert!(notice.contains(kind), "{notice}");
        assert!(notice.contains(basename), "{notice}");
        assert!(
            !notice.contains("/home") && !notice.contains("/tmp") && !notice.contains("/var"),
            "must never leak host directories: {notice}"
        );
    }
}

#[test]
fn transcription_detection_covers_ogg_and_opus_and_parses_media_carrier_lines() {
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let gateway = Gateway::with_defaults(sessions, GatewayConfig::default());
    assert!(gateway
        .enrich_message_with_transcription("See note.ogg")
        .starts_with("[transcription_candidate]"));
    assert!(gateway
        .enrich_message_with_transcription("See note.opus")
        .starts_with("[transcription_candidate]"));

    let carrier = "Caption\n[inbound_media kind=voice mime=audio/ogg name=voice.ogg path=/tmp/cache/voice.ogg]";
    let parsed = Gateway::parse_inbound_media_carrier_lines(carrier);
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].kind, "voice");
    assert_eq!(parsed[0].mime_type, "audio/ogg");
    assert_eq!(parsed[0].file_name, "voice.ogg");
    assert_eq!(parsed[0].path.as_deref(), Some("/tmp/cache/voice.ogg"));
}
