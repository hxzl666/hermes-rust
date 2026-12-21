// Production vision and speech-to-text enrichment wiring for the gateway.
//
// Registers real workspace backends (`OpenAiVisionBackend`,
// `TranscriptionHandler`, and `VoiceManager` for Deepgram) onto `Gateway`
// during production startup so inbound media carrier lines are enriched with
// native multimodal image attachments, vision descriptions, or audio
// transcriptions rather than falling back to offline test seams.

fn vision_provider_default_base_url(provider: &str) -> Option<&'static str> {
    match provider
        .trim()
        .to_ascii_lowercase()
        .replace('_', "-")
        .as_str()
    {
        "openai" => Some("https://api.openai.com/v1"),
        "openrouter" | "open-router" => Some("https://openrouter.ai/api/v1"),
        "nous" | "nousresearch" | "nous-research" => {
            Some("https://inference-api.nousresearch.com/v1")
        }
        "gemini" | "google" | "google-ai-studio" | "google-gemini" => {
            Some("https://generativelanguage.googleapis.com/v1beta/openai")
        }
        "xai" | "x-ai" | "grok" => Some("https://api.x.ai/v1"),
        "zai" | "z-ai" | "glm" => Some("https://api.z.ai/api/paas/v4"),
        "gmi" => Some("https://api.gmi-serving.com/v1"),
        "huggingface" => Some("https://router.huggingface.co/v1"),
        "ollama" | "ollama-local" => Some("http://127.0.0.1:11434/v1"),
        _ => None,
    }
}

fn vision_provider_default_model(provider: &str) -> &'static str {
    match provider
        .trim()
        .to_ascii_lowercase()
        .replace('_', "-")
        .as_str()
    {
        "openrouter" | "open-router" | "nous" | "nousresearch" | "nous-research" => "openai/gpt-4o",
        "gemini" | "google" | "google-ai-studio" | "google-gemini" => "gemini-2.5-flash",
        "xai" | "x-ai" | "grok" => "grok-2-vision-1212",
        "zai" | "z-ai" | "glm" => "glm-4.5v",
        "gmi" => "google/gemini-2.5-flash",
        "ollama" | "ollama-local" => "llava",
        _ => "gpt-4o",
    }
}

fn media_non_empty_trimmed(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn media_env_non_empty(keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        std::env::var(key)
            .ok()
            .and_then(|v| media_non_empty_trimmed(&v))
    })
}

fn build_vision_backend_for_config(
    config: &GatewayConfig,
) -> Result<hermes_tools::OpenAiVisionBackend, String> {
    if let Some(aux) = config.auxiliary.get("vision") {
        let explicit_base = media_non_empty_trimmed(&aux.base_url);
        let explicit_key = media_non_empty_trimmed(&aux.api_key);
        let explicit_model = media_non_empty_trimmed(&aux.model);
        let explicit_provider =
            media_non_empty_trimmed(&aux.provider).filter(|p| !p.eq_ignore_ascii_case("auto"));

        if explicit_base.is_some()
            || explicit_key.is_some()
            || explicit_model.is_some()
            || explicit_provider.is_some()
        {
            let provider = explicit_provider
                .as_deref()
                .unwrap_or(if explicit_base.is_some() {
                    "custom"
                } else {
                    "openai"
                });
            let base_url = explicit_base
                .or_else(|| media_env_non_empty(&["AUXILIARY_VISION_BASE_URL", "VISION_BASE_URL"]))
                .or_else(|| {
                    config
                        .llm_providers
                        .get(provider)
                        .and_then(|p| p.base_url.as_deref())
                        .and_then(media_non_empty_trimmed)
                })
                .or_else(|| vision_provider_default_base_url(provider).map(str::to_string))
                .ok_or_else(|| {
                    format!("No base_url configured for auxiliary vision provider `{provider}`")
                })?;
            let api_key = explicit_key
                .or_else(|| media_env_non_empty(&["AUXILIARY_VISION_API_KEY", "VISION_API_KEY"]))
                .or_else(|| {
                    config
                        .llm_providers
                        .get(provider)
                        .and_then(|p| p.api_key.as_deref())
                        .and_then(media_non_empty_trimmed)
                })
                .or_else(|| media_env_non_empty(&["HERMES_OPENAI_API_KEY", "OPENAI_API_KEY"]))
                .or_else(|| {
                    provider
                        .eq_ignore_ascii_case("ollama")
                        .then(|| "ollama".to_string())
                })
                .ok_or_else(|| {
                    format!("No API key configured for auxiliary vision provider `{provider}`")
                })?;
            let model = explicit_model
                .or_else(|| media_env_non_empty(&["AUXILIARY_VISION_MODEL", "VISION_MODEL"]))
                .unwrap_or_else(|| vision_provider_default_model(provider).to_string());
            return Ok(hermes_tools::OpenAiVisionBackend::new(
                api_key,
                base_url.trim_end_matches('/').to_string(),
                model,
            ));
        }
    }

    hermes_tools::OpenAiVisionBackend::from_env().map_err(|e| e.to_string())
}

fn should_use_native_image_input(config: &GatewayConfig, effective_model: &str) -> bool {
    match config
        .agent
        .image_input_mode
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("native") => true,
        Some("text") => false,
        _ => hermes_intelligence::supports_vision(effective_model),
    }
}

fn build_production_vision_enrichment_handler(
    config: Arc<GatewayConfig>,
) -> hermes_gateway::gateway::VisionEnrichmentHandler {
    Arc::new(move |req| {
        let config = config.clone();
        Box::pin(async move {
            let effective_model = req
                .model
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .or_else(|| {
                    config
                        .model
                        .as_deref()
                        .map(str::trim)
                        .filter(|m| !m.is_empty())
                })
                .unwrap_or("gpt-5.5");

            if should_use_native_image_input(config.as_ref(), effective_model) {
                let target = req.path_or_url.trim();
                let is_remote = target.starts_with("http://") || target.starts_with("https://");
                if is_remote || Path::new(target).is_file() {
                    return Ok(
                        hermes_gateway::gateway::VisionEnrichmentOutcome::NativeImage {
                            path: target.to_string(),
                        },
                    );
                }
                return Err(
                    "No local cached image file available for native vision attachment".to_string(),
                );
            }

            let backend = build_vision_backend_for_config(config.as_ref())?;
            let question = if !req.caption.trim().is_empty() {
                format!(
                    "Describe this image accurately, focusing on what is relevant to the user's message: {}",
                    req.caption.trim()
                )
            } else {
                "Describe this image in detail, including any visible text, UI elements, errors, or key subjects."
                    .to_string()
            };
            let description =
                hermes_tools::VisionBackend::analyze(&backend, &req.path_or_url, &question)
                    .await
                    .map_err(|e| e.to_string())?;
            Ok(hermes_gateway::gateway::VisionEnrichmentOutcome::Description(description))
        })
    })
}

fn audio_format_for_voice_manager(path: &str, mime_type: &str) -> &'static str {
    match Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("ogg" | "oga" | "opus") => "ogg",
        Some("mp3") => "mp3",
        Some("webm") => "webm",
        Some("flac") => "flac",
        Some("wav") => "wav",
        _ => match mime_type.trim().to_ascii_lowercase().as_str() {
            "audio/ogg" | "audio/opus" => "ogg",
            "audio/mpeg" => "mp3",
            "audio/webm" => "webm",
            "audio/flac" => "flac",
            _ => "wav",
        },
    }
}

fn build_production_transcription_enrichment_handler(
    config: Arc<GatewayConfig>,
) -> hermes_gateway::gateway::TranscriptionEnrichmentHandler {
    Arc::new(move |req| {
        let config = config.clone();
        Box::pin(async move {
            let audio_path = req.path_or_url.trim();
            if audio_path.is_empty() || !Path::new(audio_path).is_file() {
                return Err("No local cached audio file available for transcription".to_string());
            }

            let aux_stt = config
                .auxiliary
                .get("stt")
                .or_else(|| config.auxiliary.get("transcription"));
            let configured_provider = aux_stt
                .and_then(|aux| media_non_empty_trimmed(&aux.provider))
                .filter(|p| !p.eq_ignore_ascii_case("auto"))
                .or_else(|| media_env_non_empty(&["HERMES_STT_PROVIDER", "STT_PROVIDER"]));

            if configured_provider
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case("deepgram"))
            {
                let bytes = tokio::fs::read(audio_path)
                    .await
                    .map_err(|e| format!("Cannot read audio file: {e}"))?;
                let fmt = audio_format_for_voice_manager(audio_path, &req.mime_type);
                let voice =
                    hermes_gateway::voice::VoiceManager::new(hermes_gateway::voice::VoiceConfig {
                        stt_provider: hermes_gateway::voice::SttProvider::DeepgramNova,
                        ..Default::default()
                    });
                return voice
                    .transcribe(&bytes, fmt)
                    .await
                    .map_err(|e| e.to_string());
            }

            let mut params = serde_json::json!({
                "audio_path": audio_path,
            });
            if let Some(provider) = configured_provider {
                params["provider"] = serde_json::Value::String(provider);
            }
            if let Some(model) = aux_stt.and_then(|aux| media_non_empty_trimmed(&aux.model)) {
                params["model"] = serde_json::Value::String(model);
            }

            let handler = hermes_tools::TranscriptionHandler;
            let raw = hermes_core::ToolHandler::execute(&handler, params)
                .await
                .map_err(|e| e.to_string())?;
            let parsed: serde_json::Value = serde_json::from_str(&raw)
                .map_err(|e| format!("Failed to parse transcription output: {e}"))?;
            let transcript = parsed
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            Ok(transcript)
        })
    })
}

/// Wire real production vision and STT enrichment providers onto `gateway`.
fn register_gateway_media_enrichment(gateway: &Gateway, config: Arc<GatewayConfig>) {
    gateway
        .set_vision_enrichment_handler(build_production_vision_enrichment_handler(config.clone()));
    gateway.set_transcription_enrichment_handler(
        build_production_transcription_enrichment_handler(config),
    );
}

/// Replace inline multimodal image data URLs in `result.messages` with text-only
/// parts before persisting to `sessions.db` so SQLite does not bloat with base64.
fn strip_multimodal_images_for_persistence(
    result: &hermes_core::AgentResult,
) -> hermes_core::AgentResult {
    const PARTS_PREFIX: &str = "__hermes_acp_parts_json__:";
    let mut cleaned = result.clone();
    for msg in &mut cleaned.messages {
        if msg.role != hermes_core::MessageRole::User {
            continue;
        }
        let Some(parts) = msg
            .content
            .as_deref()
            .and_then(|c| c.trim().strip_prefix(PARTS_PREFIX))
            .and_then(|json| serde_json::from_str::<Vec<serde_json::Value>>(json).ok())
        else {
            continue;
        };
        let text: Vec<&str> = parts
            .iter()
            .filter(|part| part.get("type").and_then(|v| v.as_str()) == Some("text"))
            .filter_map(|part| part.get("text").and_then(|v| v.as_str()))
            .collect();
        msg.content = Some(text.join("\n"));
    }
    cleaned
}

#[cfg(test)]
mod media_enrichment_p0_tests {
    use super::*;
    use async_trait::async_trait;
    use hermes_config::session::SessionConfig;
    use hermes_core::errors::GatewayError;
    use hermes_core::traits::{ParseMode, PlatformAdapter, SendMessageOptions};
    use hermes_gateway::dm::DmManager;
    use hermes_gateway::gateway::{
        GatewayConfig as RuntimeGatewayCfg, IncomingMessage as GatewayIncoming,
    };
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[derive(Default)]
    struct CapturingAdapter {
        sent: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl PlatformAdapter for CapturingAdapter {
        async fn start(&self) -> Result<(), GatewayError> {
            Ok(())
        }
        async fn stop(&self) -> Result<(), GatewayError> {
            Ok(())
        }
        async fn send_message(
            &self,
            _chat_id: &str,
            text: &str,
            _parse_mode: Option<ParseMode>,
        ) -> Result<(), GatewayError> {
            self.sent.lock().unwrap().push(text.to_string());
            Ok(())
        }
        async fn send_message_with_options(
            &self,
            _chat_id: &str,
            text: &str,
            _parse_mode: Option<ParseMode>,
            _options: SendMessageOptions,
        ) -> Result<(), GatewayError> {
            self.sent.lock().unwrap().push(text.to_string());
            Ok(())
        }
        async fn edit_message(
            &self,
            _chat_id: &str,
            _message_id: &str,
            _text: &str,
        ) -> Result<(), GatewayError> {
            Ok(())
        }
        async fn send_file(
            &self,
            _chat_id: &str,
            _file_path: &str,
            _caption: Option<&str>,
        ) -> Result<(), GatewayError> {
            Ok(())
        }
        fn is_running(&self) -> bool {
            true
        }
        fn platform_name(&self) -> &str {
            "telegram"
        }
    }

    #[tokio::test]
    async fn production_media_enrichment_attaches_native_image_to_llm_chat_completion_request() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "chatcmpl-vis-1",
                "object": "chat.completion",
                "choices": [{
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": "The diagram shows three services."
                    },
                    "finish_reason": "stop"
                }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 6, "total_tokens": 16 }
            })))
            .expect(1)
            .mount(&server)
            .await;

        let tmp = tempfile::tempdir().unwrap();
        let png_path = tmp.path().join("diagram.png");
        let png_bytes = b"\x89PNG\r\n\x1a\nREALPIXELDATA".to_vec();
        std::fs::write(&png_path, &png_bytes).unwrap();
        let expected_data_url = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&png_bytes)
        );

        let mut cfg = GatewayConfig::default();
        cfg.model = Some("openai:gpt-4o".to_string());
        cfg.home_dir = Some(tmp.path().display().to_string());
        cfg.llm_providers.insert(
            "openai".to_string(),
            hermes_config::LlmProviderConfig {
                api_key: Some("sk-test-native-vision".to_string()),
                base_url: Some(format!("{}/v1", server.uri())),
                model: Some("gpt-4o".to_string()),
                ..Default::default()
            },
        );
        let cfg_arc = Arc::new(cfg);

        let mut dm = DmManager::with_pair_behavior();
        dm.authorize_user("42");
        let gateway = Arc::new(Gateway::new(
            Arc::new(SessionManager::new(SessionConfig::default())),
            dm,
            RuntimeGatewayCfg {
                model: cfg_arc.model.clone(),
                ..RuntimeGatewayCfg::default()
            },
        ));
        let adapter = Arc::new(CapturingAdapter::default());
        gateway.register_adapter("telegram", adapter.clone()).await;

        // Exercise the exact production registration + message handler factory.
        register_gateway_media_enrichment(&gateway, cfg_arc.clone());
        let tools = Arc::new(ToolRegistry::new());
        let term = build_terminal_backend(cfg_arc.as_ref());
        let clarify = ClarifyDispatcher::new();
        let (msg_handler, _stream_handler) = build_gateway_message_handlers_with_home(
            cfg_arc.clone(),
            tools,
            term,
            gateway.clone(),
            clarify,
            tmp.path().to_path_buf(),
        );
        gateway.set_message_handler_with_context(msg_handler).await;

        gateway
            .route_message(&GatewayIncoming {
                platform: "telegram".into(),
                chat_id: "42".into(),
                user_id: "42".into(),
                text: format!(
                    "What is in this diagram?\n[inbound_media kind=photo mime=image/png name=diagram.png path={}]",
                    png_path.display()
                ),
                message_id: Some("10".into()),
                thread_id: None,
                is_dm: true,
            })
            .await
            .expect("route photo through production pipeline");

        // Verify the ACTUAL HTTP request sent to the LLM provider contained multimodal image_url bytes.
        let reqs = server.received_requests().await.expect("requests");
        assert_eq!(reqs.len(), 1);
        let body: serde_json::Value = reqs[0].body_json().expect("json body");
        let messages = body["messages"].as_array().expect("messages array");
        let user_msg = messages
            .iter()
            .rev()
            .find(|m| m["role"] == "user")
            .expect("user message in LLM request");
        let parts = user_msg["content"]
            .as_array()
            .expect("user content sent to model must be a multimodal array");
        assert!(
            parts
                .iter()
                .any(|p| p["type"] == "text" && p["text"] == "What is in this diagram?"),
            "missing text part: {parts:?}"
        );
        assert!(
            parts
                .iter()
                .any(|p| p["type"] == "image_url" && p["image_url"]["url"] == expected_data_url),
            "missing real base64 image_url part in LLM request: {parts:?}"
        );

        let sent = adapter.sent.lock().unwrap();
        assert_eq!(sent.as_slice(), ["The diagram shows three services."]);
    }

    #[tokio::test]
    async fn production_media_enrichment_uses_vision_backend_for_text_only_model() {
        let vision_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{
                    "message": {
                        "content": "A dashboard showing 99.9% uptime."
                    }
                }]
            })))
            .expect(1)
            .mount(&vision_server)
            .await;

        let tmp = tempfile::tempdir().unwrap();
        let img_path = tmp.path().join("dash.png");
        std::fs::write(&img_path, b"\x89PNG\r\n\x1a\nDASHBOARD").unwrap();

        let mut cfg = GatewayConfig::default();
        cfg.model = Some("deepseek-chat".to_string());
        cfg.auxiliary.insert(
            "vision".to_string(),
            hermes_config::AuxiliaryTaskConfig {
                provider: "custom".to_string(),
                model: "gpt-4o".to_string(),
                base_url: format!("{}/v1", vision_server.uri()),
                api_key: "sk-aux-vision".to_string(),
                ..Default::default()
            },
        );

        let mut dm = DmManager::with_pair_behavior();
        dm.authorize_user("42");
        let gateway = Arc::new(Gateway::new(
            Arc::new(SessionManager::new(SessionConfig::default())),
            dm,
            RuntimeGatewayCfg {
                model: cfg.model.clone(),
                ..RuntimeGatewayCfg::default()
            },
        ));
        gateway
            .register_adapter("telegram", Arc::new(CapturingAdapter::default()))
            .await;
        register_gateway_media_enrichment(&gateway, Arc::new(cfg));

        let seen = Arc::new(Mutex::new(None::<String>));
        let seen_clone = seen.clone();
        gateway
            .set_message_handler_with_context(Arc::new(move |msgs, ctx| {
                let slot = seen_clone.clone();
                Box::pin(async move {
                    assert!(
                        ctx.native_images.is_empty(),
                        "text-only model should receive description rather than native image"
                    );
                    *slot.lock().unwrap() = msgs.last().and_then(|m| m.content.clone());
                    Ok("noted".into())
                })
            }))
            .await;

        gateway
            .route_message(&GatewayIncoming {
                platform: "telegram".into(),
                chat_id: "42".into(),
                user_id: "42".into(),
                text: format!(
                    "Check status\n[inbound_media kind=photo mime=image/png name=dash.png path={}]",
                    img_path.display()
                ),
                message_id: Some("11".into()),
                thread_id: None,
                is_dm: true,
            })
            .await
            .expect("route photo to text-only model");

        let prompt = seen.lock().unwrap().clone().expect("seen prompt");
        assert!(
            prompt.contains("[vision_analysis (dash.png): A dashboard showing 99.9% uptime.]"),
            "expected real vision backend description in prompt: {prompt}"
        );
        vision_server.verify().await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn production_media_enrichment_invokes_real_stt_handler_for_voice_carrier() {
        struct EnvRestore(Vec<(&'static str, Option<String>)>);
        impl Drop for EnvRestore {
            fn drop(&mut self) {
                for (k, v) in &self.0 {
                    match v {
                        Some(val) => std::env::set_var(k, val),
                        None => std::env::remove_var(k),
                    }
                }
            }
        }

        static STT_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _env_lock = STT_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let stt_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/audio/transcriptions"))
            .respond_with(ResponseTemplate::new(200).set_body_string("deploy release forty two"))
            .expect(1)
            .mount(&stt_server)
            .await;

        let keys = [
            "HERMES_ENABLE_NOUS_MANAGED_TOOLS",
            "HERMES_STT_PROVIDER",
            "STT_PROVIDER",
            "STT_OPENAI_BASE_URL",
            "STT_OPENAI_MODEL",
            "VOICE_TOOLS_OPENAI_KEY",
        ];
        let _restore = EnvRestore(keys.iter().map(|k| (*k, std::env::var(k).ok())).collect());
        std::env::set_var("HERMES_ENABLE_NOUS_MANAGED_TOOLS", "0");
        std::env::set_var("HERMES_STT_PROVIDER", "openai");
        std::env::set_var("STT_OPENAI_BASE_URL", format!("{}/v1", stt_server.uri()));
        std::env::set_var("STT_OPENAI_MODEL", "whisper-1");
        std::env::set_var("VOICE_TOOLS_OPENAI_KEY", "sk-stt-test");

        let tmp = tempfile::tempdir().unwrap();
        let voice_path = tmp.path().join("note.ogg");
        std::fs::write(&voice_path, b"OggS-fake-voice-payload").unwrap();

        let mut dm = DmManager::with_pair_behavior();
        dm.authorize_user("42");
        let gateway = Arc::new(Gateway::new(
            Arc::new(SessionManager::new(SessionConfig::default())),
            dm,
            RuntimeGatewayCfg::default(),
        ));
        let adapter = Arc::new(CapturingAdapter::default());
        gateway.register_adapter("telegram", adapter.clone()).await;
        register_gateway_media_enrichment(&gateway, Arc::new(GatewayConfig::default()));

        let seen = Arc::new(Mutex::new(None::<String>));
        let seen_clone = seen.clone();
        gateway
            .set_message_handler(Arc::new(move |msgs| {
                let slot = seen_clone.clone();
                Box::pin(async move {
                    *slot.lock().unwrap() = msgs.last().and_then(|m| m.content.clone());
                    Ok("acknowledged".into())
                })
            }))
            .await;

        gateway
            .route_message(&GatewayIncoming {
                platform: "telegram".into(),
                chat_id: "42".into(),
                user_id: "42".into(),
                text: format!(
                    "[voice message]\n[inbound_media kind=voice mime=audio/ogg name=note.ogg path={}]",
                    voice_path.display()
                ),
                message_id: Some("12".into()),
                thread_id: None,
                is_dm: true,
            })
            .await
            .expect("route voice note through production STT");

        let prompt = seen.lock().unwrap().clone().expect("seen prompt");
        assert!(
            prompt.contains("[voice_transcript (note.ogg): deploy release forty two]"),
            "expected real STT transcript in prompt: {prompt}"
        );
        let sent = adapter.sent.lock().unwrap();
        assert!(
            sent.iter()
                .any(|m| m.contains("🎙️ \"deploy release forty two\"")),
            "voice transcript should be echoed back to chat: {sent:?}"
        );
        stt_server.verify().await;
    }
}
