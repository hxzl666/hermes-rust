/// Primary runtime that fails every request with a retryable error and
/// records the model each request asked for.
#[derive(Default)]
struct FailingPrimary {
    models: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl LlmProvider for FailingPrimary {
    async fn chat_completion(
        &self,
        _messages: &[Message],
        _tools: &[ToolSchema],
        _max_tokens: Option<u32>,
        _temperature: Option<f64>,
        model: Option<&str>,
        _extra_body: Option<&serde_json::Value>,
    ) -> Result<hermes_core::LlmResponse, AgentError> {
        self.models
            .lock()
            .unwrap()
            .push(model.unwrap_or_default().to_string());
        Err(AgentError::LlmApi("HTTP 404 Not Found".into()))
    }

    fn chat_completion_stream(
        &self,
        _messages: &[Message],
        _tools: &[ToolSchema],
        _max_tokens: Option<u32>,
        _temperature: Option<f64>,
        _model: Option<&str>,
        _extra_body: Option<&serde_json::Value>,
    ) -> futures::stream::BoxStream<'static, Result<StreamChunk, AgentError>> {
        Box::pin(futures::stream::empty())
    }
}

/// Unsets an environment variable and restores it when dropped, even on panic.
struct UnsetVar(&'static str, Option<String>);

impl UnsetVar {
    fn new(key: &'static str) -> Self {
        let previous = std::env::var(key).ok();
        std::env::remove_var(key);
        Self(key, previous)
    }
}

impl Drop for UnsetVar {
    fn drop(&mut self) {
        if let Some(value) = &self.1 {
            std::env::set_var(self.0, value);
        }
    }
}

/// When the turn's route cannot be built, the primary answers, so the retry
/// failover chain starts from the primary's model: it must not resend the
/// primary model that just failed.
#[test]
fn after_a_route_falls_back_the_failover_chain_starts_from_the_primary() {
    let _env_lock = super::tests::env_test_lock();
    // No key and no local base URL, so the route cannot be built.
    let _no_key = UnsetVar::new("DEEPSEEK_API_KEY");
    let _no_base_url = UnsetVar::new("DEEPSEEK_BASE_URL");
    let mut config = AgentConfig {
        model: "openai:primary-model".to_string(),
        provider: Some("openai".to_string()),
        retry: RetryConfig {
            max_retries: 0,
            fallback_models: vec![
                "openai:primary-model".to_string(),
                "openai:spare-model".to_string(),
            ],
            ..RetryConfig::default()
        },
        ..AgentConfig::default()
    };
    let home = tempfile::tempdir().expect("tempdir");
    config.hermes_home = Some(home.path().to_string_lossy().to_string());
    let primary = Arc::new(FailingPrimary::default());
    let agent = AgentLoop::new(config, Arc::new(ToolRegistry::new()), primary.clone());
    // A route to a provider with no key: it cannot be built, so the primary answers.
    let mut route = agent.turn_route_cost_guard("deepseek:route-model".to_string());
    route.provider = Some("deepseek".to_string());
    route.api_key_env = Some("HERMES_TEST_ABSENT_ROUTE_KEY".to_string());
    route.credential_pool = None;
    route.credential_pool_fallback = false;
    let mut ctx = ContextManager::new(100_000);
    ctx.add_message(Message::user("hello"));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");

    let result = runtime.block_on(agent.call_llm_with_retry(&ctx, &[], Some(&route), None));

    assert!(result.is_err());
    let models = primary.models.lock().unwrap().clone();
    assert_eq!(
        models
            .iter()
            .filter(|m| m.contains("primary-model"))
            .count(),
        1,
        "{models:?}"
    );
    assert!(
        models.iter().any(|m| m.contains("spare-model")),
        "{models:?}"
    );
}

#[derive(Clone)]
struct RecordedCall {
    streaming: bool,
    model: String,
    had_any_name: bool,
}

enum ScriptedOutcome {
    Err(String),
    Ok(String),
}

struct ScriptedSequenceProvider {
    outcomes: Mutex<std::collections::VecDeque<ScriptedOutcome>>,
    calls: Mutex<Vec<RecordedCall>>,
}

impl ScriptedSequenceProvider {
    fn new(outcomes: Vec<ScriptedOutcome>) -> Self {
        Self {
            outcomes: Mutex::new(outcomes.into()),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn take_outcome(
        &self,
        streaming: bool,
        messages: &[Message],
        model: Option<&str>,
    ) -> Result<hermes_core::LlmResponse, AgentError> {
        let model_str = model.unwrap_or_default().to_string();
        let had_any_name = messages.iter().any(|m| m.name.is_some());
        self.calls.lock().unwrap().push(RecordedCall {
            streaming,
            model: model_str.clone(),
            had_any_name,
        });
        match self.outcomes.lock().unwrap().pop_front() {
            Some(ScriptedOutcome::Err(msg)) => Err(AgentError::LlmApi(msg)),
            Some(ScriptedOutcome::Ok(text)) => Ok(hermes_core::LlmResponse {
                message: Message::assistant(text),
                usage: None,
                model: model_str,
                finish_reason: Some("stop".to_string()),
            }),
            None => Err(AgentError::LlmApi("unexpected extra call".into())),
        }
    }
}

#[async_trait::async_trait]
impl LlmProvider for ScriptedSequenceProvider {
    async fn chat_completion(
        &self,
        messages: &[Message],
        _tools: &[ToolSchema],
        _max_tokens: Option<u32>,
        _temperature: Option<f64>,
        model: Option<&str>,
        _extra_body: Option<&serde_json::Value>,
    ) -> Result<hermes_core::LlmResponse, AgentError> {
        self.take_outcome(false, messages, model)
    }

    fn chat_completion_stream(
        &self,
        messages: &[Message],
        _tools: &[ToolSchema],
        _max_tokens: Option<u32>,
        _temperature: Option<f64>,
        model: Option<&str>,
        _extra_body: Option<&serde_json::Value>,
    ) -> futures::stream::BoxStream<'static, Result<StreamChunk, AgentError>> {
        match self.take_outcome(true, messages, model) {
            Ok(resp) => Box::pin(futures::stream::iter(vec![Ok(StreamChunk {
                delta: Some(hermes_core::StreamDelta {
                    content: resp.message.content,
                    tool_calls: None,
                    extra: None,
                }),
                usage: None,
                finish_reason: Some("stop".to_string()),
            })])),
            Err(err) => Box::pin(futures::stream::iter(vec![Err(err)])),
        }
    }
}

#[test]
fn classify_error_recognizes_content_policy_and_message_name_400() {
    // Exact incident 20:53 CST content_policy_violation string
    assert_eq!(
        classify_error(
            "API error 400 Upstream request failed: [content_policy_violation] response filtered due to prompt triggering content management policy"
        ),
        ErrorClass::ContentPolicy
    );
    assert_eq!(
        classify_error("HTTP 400: content_filter blocked prompt"),
        ErrorClass::ContentPolicy
    );
    assert_eq!(
        classify_error("400 ResponsibleAIPolicyViolation"),
        ErrorClass::ContentPolicy
    );

    // Exact incident 20:30 CST messages[1].name string
    assert_eq!(
        classify_error(
            "HTTP 400: messages[1].name: \"Responses cannot preserve named conversation participants\""
        ),
        ErrorClass::MessageName
    );
    assert_eq!(
        classify_error("API error 400 invalid field messages[3].name"),
        ErrorClass::MessageName
    );

    // Unrelated 400 remains Fatal
    assert_eq!(
        classify_error("HTTP 400 Bad Request: invalid temperature"),
        ErrorClass::Fatal
    );
}

#[tokio::test]
async fn content_policy_400_falls_back_to_configured_chain_and_strips_names() {
    let provider = Arc::new(ScriptedSequenceProvider::new(vec![
        ScriptedOutcome::Err(
            "API error 400 Upstream request failed: [content_policy_violation] response filtered due to prompt triggering content management policy"
                .into(),
        ),
        ScriptedOutcome::Ok("fallback answered cleanly".into()),
    ]));
    let home = tempfile::tempdir().expect("home");
    let config = AgentConfig {
        model: "newapi:muse-ember".to_string(),
        provider: Some("newapi".to_string()),
        hermes_home: Some(home.path().to_string_lossy().to_string()),
        skip_memory: true,
        skip_context_files: true,
        retry: RetryConfig {
            max_retries: 0,
            fallback_models: vec!["newapi:backup-chat".to_string()],
            ..RetryConfig::default()
        },
        ..AgentConfig::default()
    };
    let statuses = Arc::new(Mutex::new(Vec::<String>::new()));
    let statuses_cb = Arc::clone(&statuses);
    let agent = AgentLoop::new(config, Arc::new(ToolRegistry::new()), provider.clone())
        .with_callbacks(AgentCallbacks {
            status_callback: Some(Arc::new(move |_kind, msg| {
                statuses_cb.lock().unwrap().push(msg.to_string());
            })),
            ..AgentCallbacks::default()
        });

    let res = agent
        .run(
            vec![Message {
                name: Some("victor".into()),
                ..Message::user("check logs")
            }],
            Some(vec![]),
        )
        .await
        .expect("turn must complete via fallback model");
    assert_eq!(
        res.messages.last().and_then(|m| m.content.as_deref()),
        Some("fallback answered cleanly")
    );
    let calls = provider.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].model, "muse-ember");
    assert!(calls[0].had_any_name);
    assert_eq!(calls[1].model, "backup-chat");
    assert!(
        !calls[1].had_any_name,
        "fallback retry must strip all Message.name fields"
    );
    assert!(statuses
        .lock()
        .unwrap()
        .iter()
        .any(|s| s.contains("已自动切换到备用模型") && s.contains("newapi:backup-chat")));
}

#[tokio::test]
async fn content_policy_400_streaming_falls_back_without_duplicate_primary_call() {
    let provider = Arc::new(ScriptedSequenceProvider::new(vec![
        ScriptedOutcome::Err(
            "API error 400 Upstream request failed: [content_policy_violation] response filtered due to prompt triggering content management policy"
                .into(),
        ),
        ScriptedOutcome::Ok("stream fallback ok".into()),
    ]));
    let home = tempfile::tempdir().expect("home");
    let config = AgentConfig {
        model: "newapi:muse-ember".to_string(),
        provider: Some("newapi".to_string()),
        hermes_home: Some(home.path().to_string_lossy().to_string()),
        skip_memory: true,
        skip_context_files: true,
        retry: RetryConfig {
            max_retries: 0,
            fallback_models: vec!["newapi:stream-backup".to_string()],
            ..RetryConfig::default()
        },
        ..AgentConfig::default()
    };
    let agent = AgentLoop::new(config, Arc::new(ToolRegistry::new()), provider.clone());

    let res = agent
        .run_stream(
            vec![Message {
                name: Some("victor".into()),
                ..Message::user("hello")
            }],
            Some(vec![]),
            Some(Box::new(|_| {})),
        )
        .await
        .expect("streaming turn must recover via fallback");
    assert_eq!(
        res.messages.last().and_then(|m| m.content.as_deref()),
        Some("stream fallback ok")
    );
    let calls = provider.calls.lock().unwrap().clone();
    assert_eq!(
        calls.len(),
        2,
        "must not send a duplicate primary blocking call after streaming 400"
    );
    assert!(calls[0].streaming);
    assert_eq!(calls[0].model, "muse-ember");
    assert!(!calls[1].streaming);
    assert_eq!(calls[1].model, "stream-backup");
    assert!(!calls[1].had_any_name);
}

#[tokio::test]
async fn message_name_400_strips_names_and_retries_same_model_then_fallback() {
    // Case A: stripping `name` lets the active model succeed immediately.
    let provider_a = Arc::new(ScriptedSequenceProvider::new(vec![
        ScriptedOutcome::Err(
            "HTTP 400: messages[1].name: \"Responses cannot preserve named conversation participants\""
                .into(),
        ),
        ScriptedOutcome::Ok("stripped retry ok".into()),
    ]));
    let home = tempfile::tempdir().expect("home");
    let config_a = AgentConfig {
        model: "newapi:muse-ember".to_string(),
        provider: Some("newapi".to_string()),
        hermes_home: Some(home.path().to_string_lossy().to_string()),
        skip_memory: true,
        skip_context_files: true,
        retry: RetryConfig {
            max_retries: 0,
            fallback_models: vec!["newapi:backup-chat".to_string()],
            ..RetryConfig::default()
        },
        ..AgentConfig::default()
    };
    let agent_a = AgentLoop::new(config_a.clone(), Arc::new(ToolRegistry::new()), provider_a.clone());
    let res_a = agent_a
        .run(
            vec![
                Message {
                    name: Some("reformed_context_summary".into()),
                    ..Message::system("[Conversation summary]")
                },
                Message::user("continue"),
            ],
            Some(vec![]),
        )
        .await
        .expect("stripped retry must succeed");
    assert_eq!(
        res_a.messages.last().and_then(|m| m.content.as_deref()),
        Some("stripped retry ok")
    );
    let calls_a = provider_a.calls.lock().unwrap().clone();
    assert_eq!(calls_a.len(), 2);
    assert_eq!(calls_a[0].model, "muse-ember");
    assert!(calls_a[0].had_any_name);
    assert_eq!(calls_a[1].model, "muse-ember");
    assert!(!calls_a[1].had_any_name);

    // Case B: active model still rejects after stripping -> falls back to configured chain.
    let provider_b = Arc::new(ScriptedSequenceProvider::new(vec![
        ScriptedOutcome::Err("HTTP 400: messages[1].name rejected".into()),
        ScriptedOutcome::Err("HTTP 400: still rejected".into()),
        ScriptedOutcome::Ok("fallback after name-400 ok".into()),
    ]));
    let agent_b = AgentLoop::new(config_a, Arc::new(ToolRegistry::new()), provider_b.clone());
    let res_b = agent_b
        .run(
            vec![Message {
                name: Some("victor".into()),
                ..Message::user("continue")
            }],
            Some(vec![]),
        )
        .await
        .expect("fallback must recover when stripped active model still fails");
    assert_eq!(
        res_b.messages.last().and_then(|m| m.content.as_deref()),
        Some("fallback after name-400 ok")
    );
    let calls_b = provider_b.calls.lock().unwrap().clone();
    assert_eq!(calls_b.len(), 3);
    assert_eq!(calls_b[2].model, "backup-chat");
    assert!(!calls_b[2].had_any_name);
}

#[tokio::test]
async fn content_policy_400_exhausted_and_empty_chain_return_chinese_error_without_paid_degrade() {
    let home = tempfile::tempdir().expect("home");

    // Empty fallback chain: replays once on active model with names stripped, never invents a paid model.
    let provider_empty = Arc::new(ScriptedSequenceProvider::new(vec![
        ScriptedOutcome::Err("API error 400 [content_policy_violation]".into()),
        ScriptedOutcome::Err("API error 400 [content_policy_violation] again".into()),
    ]));
    let config_empty = AgentConfig {
        model: "newapi:muse-ember".to_string(),
        provider: Some("newapi".to_string()),
        hermes_home: Some(home.path().to_string_lossy().to_string()),
        skip_memory: true,
        skip_context_files: true,
        retry: RetryConfig {
            max_retries: 0,
            fallback_models: Vec::new(),
            fallback_model: None,
            ..RetryConfig::default()
        },
        ..AgentConfig::default()
    };
    let agent_empty = AgentLoop::new(
        config_empty,
        Arc::new(ToolRegistry::new()),
        provider_empty.clone(),
    );
    let err_empty = agent_empty
        .run(vec![Message::user("test")], Some(vec![]))
        .await
        .expect_err("empty chain must surface Chinese error after stripped replay fails");
    let err_empty_str = err_empty.to_string();
    assert!(
        err_empty_str.contains("内容安全策略") && err_empty_str.contains("retry.fallback_models"),
        "expected Chinese empty-chain error, got: {err_empty_str}"
    );
    let calls_empty = provider_empty.calls.lock().unwrap().clone();
    assert_eq!(calls_empty.len(), 2);
    assert!(
        calls_empty.iter().all(|c| c.model == "muse-ember"),
        "must never inject built-in paid degrade model: {:?}",
        calls_empty.iter().map(|c| &c.model).collect::<Vec<_>>()
    );

    // Configured chain exhausted: tries only configured models, surfaces Chinese exhausted error.
    let provider_exhausted = Arc::new(ScriptedSequenceProvider::new(vec![
        ScriptedOutcome::Err("API error 400 [content_policy_violation] primary".into()),
        ScriptedOutcome::Err("API error 400 [content_policy_violation] fb1".into()),
        ScriptedOutcome::Err("API error 400 [content_policy_violation] fb2".into()),
    ]));
    let config_exhausted = AgentConfig {
        model: "newapi:muse-ember".to_string(),
        provider: Some("newapi".to_string()),
        hermes_home: Some(home.path().to_string_lossy().to_string()),
        skip_memory: true,
        skip_context_files: true,
        retry: RetryConfig {
            max_retries: 0,
            fallback_models: vec![
                "newapi:fallback-one".to_string(),
                "newapi:fallback-two".to_string(),
            ],
            ..RetryConfig::default()
        },
        ..AgentConfig::default()
    };
    let agent_exhausted = AgentLoop::new(
        config_exhausted,
        Arc::new(ToolRegistry::new()),
        provider_exhausted.clone(),
    );
    let err_exhausted = agent_exhausted
        .run(vec![Message::user("test")], Some(vec![]))
        .await
        .expect_err("exhausted chain must surface Chinese error");
    let err_exhausted_str = err_exhausted.to_string();
    assert!(
        err_exhausted_str.contains("内容安全策略") && err_exhausted_str.contains("2 个备用模型"),
        "expected Chinese exhausted-chain error with count, got: {err_exhausted_str}"
    );
    let calls_exhausted = provider_exhausted.calls.lock().unwrap().clone();
    assert_eq!(
        calls_exhausted
            .iter()
            .map(|c| c.model.as_str())
            .collect::<Vec<_>>(),
        vec!["muse-ember", "fallback-one", "fallback-two"]
    );
}

#[tokio::test]
async fn cross_provider_fallback_builds_runtime_provider_for_fallback_endpoint_and_strips_names() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let primary_server = MockServer::start().await;
    let deepseek_server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "error": {
                "message": "Upstream request failed: [content_policy_violation] response filtered due to prompt triggering content management policy",
                "type": "invalid_request_error"
            }
        })))
        .mount(&primary_server)
        .await;

    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "chatcmpl-deepseek-fb",
            "object": "chat.completion",
            "model": "deepseek-chat",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "deepseek cross-provider ok" },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 12, "completion_tokens": 6, "total_tokens": 18 }
        })))
        .mount(&deepseek_server)
        .await;

    let home = tempfile::tempdir().expect("home");
    let primary_provider = Arc::new(
        crate::provider::GenericProvider::new(
            format!("{}/v1", primary_server.uri()),
            "newapi-primary-key",
            "muse-ember",
        )
        .with_provider_profile("newapi"),
    );

    let mut runtime_providers = std::collections::HashMap::new();
    runtime_providers.insert(
        "deepseek".to_string(),
        RuntimeProviderConfig {
            api_key: Some("deepseek-fallback-key".to_string()),
            base_url: Some(format!("{}/v1", deepseek_server.uri())),
            api_mode: Some(ApiMode::ChatCompletions),
            ..RuntimeProviderConfig::default()
        },
    );

    let config = AgentConfig {
        model: "newapi:muse-ember".to_string(),
        provider: Some("newapi".to_string()),
        hermes_home: Some(home.path().to_string_lossy().to_string()),
        skip_memory: true,
        skip_context_files: true,
        runtime_providers,
        retry: RetryConfig {
            max_retries: 0,
            fallback_models: vec![
                // Unconfigured cross-provider fallback: build fails cleanly without hitting primary.
                "unconfigured-gw:missing-model".to_string(),
                // Configured cross-provider fallback: routes to deepseek_server with its own key & model.
                "deepseek:deepseek-chat".to_string(),
            ],
            ..RetryConfig::default()
        },
        ..AgentConfig::default()
    };

    let statuses = Arc::new(Mutex::new(Vec::<String>::new()));
    let statuses_cb = Arc::clone(&statuses);
    let agent = AgentLoop::new(config, Arc::new(ToolRegistry::new()), primary_provider)
        .with_callbacks(AgentCallbacks {
            status_callback: Some(Arc::new(move |_kind, msg| {
                statuses_cb.lock().unwrap().push(msg.to_string());
            })),
            ..AgentCallbacks::default()
        });

    let res = agent
        .run(
            vec![
                Message {
                    name: Some("reformed_context_summary".into()),
                    ..Message::system("[summary]")
                },
                Message {
                    name: Some("victor".into()),
                    ..Message::user("check logs")
                },
            ],
            Some(vec![]),
        )
        .await
        .expect("cross-provider fallback must complete the turn");

    assert_eq!(
        res.messages.last().and_then(|m| m.content.as_deref()),
        Some("deepseek cross-provider ok")
    );

    // Primary endpoint must have been hit ONLY once (for its own primary model),
    // never with foreign fallback model IDs.
    let primary_reqs = primary_server.received_requests().await.expect("primary reqs");
    assert_eq!(
        primary_reqs.len(),
        1,
        "primary endpoint must not receive foreign cross-provider fallback models"
    );
    let primary_body: serde_json::Value =
        serde_json::from_slice(&primary_reqs[0].body).expect("primary json");
    assert_eq!(primary_body["model"], "muse-ember");

    // DeepSeek endpoint must receive the fallback request with DeepSeek's key, model, and stripped names.
    let ds_reqs = deepseek_server
        .received_requests()
        .await
        .expect("deepseek reqs");
    assert_eq!(
        ds_reqs.len(),
        1,
        "fallback provider endpoint must receive exactly 1 request"
    );
    let auth_header = ds_reqs[0]
        .headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert_eq!(
        auth_header, "Bearer deepseek-fallback-key",
        "cross-provider fallback must authenticate with the fallback provider's key"
    );
    let ds_body: serde_json::Value =
        serde_json::from_slice(&ds_reqs[0].body).expect("deepseek json");
    assert_eq!(ds_body["model"], "deepseek-chat");
    let ds_messages = ds_body["messages"].as_array().expect("messages array");
    for msg in ds_messages {
        assert!(
            msg.get("name").is_none(),
            "cross-provider fallback wire payload must strip messages[].name: {msg}"
        );
    }
    assert!(statuses
        .lock()
        .unwrap()
        .iter()
        .any(|s| s.contains("已自动切换到备用模型") && s.contains("deepseek:deepseek-chat")));
}

#[tokio::test]
async fn cross_provider_fallback_streaming_routes_to_openrouter_endpoint_with_own_key_and_model() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let primary_server = MockServer::start().await;
    let openrouter_server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "error": {
                "message": "Upstream request failed: [content_policy_violation] prompt filtered"
            }
        })))
        .mount(&primary_server)
        .await;

    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "chatcmpl-or-fb",
            "object": "chat.completion",
            "model": "z-ai/glm-4.5-air:free",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "openrouter cross-provider stream ok" },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 }
        })))
        .mount(&openrouter_server)
        .await;

    let home = tempfile::tempdir().expect("home");
    let primary_provider = Arc::new(
        crate::provider::GenericProvider::new(
            format!("{}/v1", primary_server.uri()),
            "newapi-primary-key",
            "muse-ember",
        )
        .with_provider_profile("newapi"),
    );

    let mut runtime_providers = std::collections::HashMap::new();
    runtime_providers.insert(
        "openrouter".to_string(),
        RuntimeProviderConfig {
            api_key: Some("or-fallback-key".to_string()),
            base_url: Some(format!("{}/api/v1", openrouter_server.uri())),
            api_mode: Some(ApiMode::ChatCompletions),
            ..RuntimeProviderConfig::default()
        },
    );

    let config = AgentConfig {
        model: "newapi:muse-ember".to_string(),
        provider: Some("newapi".to_string()),
        hermes_home: Some(home.path().to_string_lossy().to_string()),
        skip_memory: true,
        skip_context_files: true,
        runtime_providers,
        retry: RetryConfig {
            max_retries: 0,
            fallback_models: vec!["openrouter:z-ai/glm-4.5-air:free".to_string()],
            ..RetryConfig::default()
        },
        ..AgentConfig::default()
    };

    let agent = AgentLoop::new(config, Arc::new(ToolRegistry::new()), primary_provider);
    let res = agent
        .run_stream(
            vec![Message {
                name: Some("victor".into()),
                ..Message::user("hello")
            }],
            Some(vec![]),
            Some(Box::new(|_| {})),
        )
        .await
        .expect("streaming cross-provider fallback must succeed");

    assert_eq!(
        res.messages.last().and_then(|m| m.content.as_deref()),
        Some("openrouter cross-provider stream ok")
    );
    let primary_reqs = primary_server.received_requests().await.expect("primary reqs");
    assert_eq!(primary_reqs.len(), 1);
    let or_reqs = openrouter_server
        .received_requests()
        .await
        .expect("openrouter reqs");
    assert_eq!(or_reqs.len(), 1);
    assert_eq!(
        or_reqs[0]
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok()),
        Some("Bearer or-fallback-key")
    );
    let or_body: serde_json::Value =
        serde_json::from_slice(&or_reqs[0].body).expect("openrouter json");
    assert_eq!(or_body["model"], "z-ai/glm-4.5-air:free");
    for msg in or_body["messages"].as_array().expect("messages") {
        assert!(msg.get("name").is_none(), "wire message must omit name: {msg}");
    }
}

#[tokio::test]
async fn recover_from_request_rejection_honors_interrupt_between_fallback_attempts() {
    struct InterruptingFallbackProvider {
        calls: Mutex<Vec<String>>,
        interrupt: crate::interrupt::InterruptController,
    }

    #[async_trait::async_trait]
    impl LlmProvider for InterruptingFallbackProvider {
        async fn chat_completion(
            &self,
            _messages: &[Message],
            _tools: &[ToolSchema],
            _max_tokens: Option<u32>,
            _temperature: Option<f64>,
            model: Option<&str>,
            _extra_body: Option<&serde_json::Value>,
        ) -> Result<hermes_core::LlmResponse, AgentError> {
            let m = model.unwrap_or_default().to_string();
            let mut calls = self.calls.lock().unwrap();
            calls.push(m.clone());
            if calls.len() == 2 {
                // User sent /stop while fallback #1 was in flight.
                self.interrupt.interrupt(None);
            }
            Err(AgentError::LlmApi(
                "API error 400 [content_policy_violation]".into(),
            ))
        }

        fn chat_completion_stream(
            &self,
            _messages: &[Message],
            _tools: &[ToolSchema],
            _max_tokens: Option<u32>,
            _temperature: Option<f64>,
            _model: Option<&str>,
            _extra_body: Option<&serde_json::Value>,
        ) -> futures::stream::BoxStream<'static, Result<StreamChunk, AgentError>> {
            Box::pin(futures::stream::empty())
        }
    }

    let interrupt = crate::interrupt::InterruptController::new();
    let provider = Arc::new(InterruptingFallbackProvider {
        calls: Mutex::new(Vec::new()),
        interrupt: interrupt.clone(),
    });
    let home = tempfile::tempdir().expect("home");
    let config = AgentConfig {
        model: "newapi:muse-ember".to_string(),
        provider: Some("newapi".to_string()),
        hermes_home: Some(home.path().to_string_lossy().to_string()),
        skip_memory: true,
        skip_context_files: true,
        retry: RetryConfig {
            max_retries: 0,
            fallback_models: vec![
                "newapi:fb-1".to_string(),
                "newapi:fb-2".to_string(),
            ],
            ..RetryConfig::default()
        },
        ..AgentConfig::default()
    };
    let agent = AgentLoop::with_interrupt(
        config,
        Arc::new(ToolRegistry::new()),
        provider.clone(),
        interrupt,
    );

    let res = agent
        .run(vec![Message::user("test")], Some(vec![]))
        .await
        .expect("interrupted fallback recovery should finish gracefully");
    assert!(res.interrupted, "turn should record interrupted=true");
    let calls = provider.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec!["muse-ember", "fb-1"],
        "fb-2 must not be attempted after interrupt was requested during fb-1"
    );
}

#[test]
fn runtime_provider_config_does_not_collide_distinct_custom_endpoint_slugs() {
    let mut runtime_providers = std::collections::HashMap::new();
    runtime_providers.insert(
        "custom:beta".to_string(),
        RuntimeProviderConfig {
            api_key: Some("beta-key".to_string()),
            base_url: Some("http://beta.local/v1".to_string()),
            ..RuntimeProviderConfig::default()
        },
    );
    let config = AgentConfig {
        model: "newapi:muse-ember".to_string(),
        provider: Some("newapi".to_string()),
        runtime_providers,
        ..AgentConfig::default()
    };
    let agent = AgentLoop::new(
        config,
        Arc::new(ToolRegistry::new()),
        Arc::new(FailingPrimary::default()),
    );

    assert!(
        agent.runtime_provider_config("custom:beta").is_some(),
        "exact custom:beta lookup must succeed"
    );
    assert!(
        agent.runtime_provider_config("custom:alpha").is_none(),
        "missing custom:alpha must NOT fall back to custom:beta via shared custom-endpoint profile"
    );
}
