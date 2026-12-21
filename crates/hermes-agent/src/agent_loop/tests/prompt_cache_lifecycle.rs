/// Answers "done" with a cached-prefix usage and records each request's
/// message count and output cap.
struct LifecycleProvider {
    seen: Mutex<Vec<(usize, Option<u32>)>>,
}

#[async_trait::async_trait]
impl LlmProvider for LifecycleProvider {
    async fn chat_completion(
        &self,
        messages: &[Message],
        _tools: &[ToolSchema],
        max_tokens: Option<u32>,
        _temperature: Option<f64>,
        _model: Option<&str>,
        _extra_body: Option<&serde_json::Value>,
    ) -> Result<LlmResponse, AgentError> {
        self.seen
            .lock()
            .expect("seen")
            .push((messages.len(), max_tokens));
        Ok(LlmResponse {
            message: Message::assistant("done"),
            usage: Some(hermes_core::UsageStats {
                prompt_tokens: 40_010,
                completion_tokens: 2,
                total_tokens: 40_012,
                estimated_cost: None,
                cache_read_tokens: 40_000,
                cache_write_tokens: 0,
            }),
            model: "claude-test".to_string(),
            finish_reason: Some("stop".to_string()),
        })
    }

    fn chat_completion_stream(
        &self,
        _messages: &[Message],
        _tools: &[ToolSchema],
        _max_tokens: Option<u32>,
        _temperature: Option<f64>,
        _model: Option<&str>,
        _extra_body: Option<&serde_json::Value>,
    ) -> BoxStream<'static, Result<StreamChunk, AgentError>> {
        futures::stream::empty().boxed()
    }
}

fn lifecycle_agent(
    session: &str,
    prompt_caching: hermes_config::PromptCachingConfig,
) -> (AgentLoop, Arc<LifecycleProvider>, tempfile::TempDir) {
    let provider = Arc::new(LifecycleProvider {
        seen: Mutex::new(Vec::new()),
    });
    let mut config = AgentConfig {
        model: "anthropic:claude-test".to_string(),
        skip_memory: true,
        skip_context_files: true,
        session_id: Some(session.to_string()),
        // A keep-alive needs a known price; the test model has none of its own.
        prompt_cost_per_million_usd: Some(5.0),
        completion_cost_per_million_usd: Some(25.0),
        prompt_caching,
        ..AgentConfig::default()
    };
    let home = isolate_route_learning_home(&mut config);
    let agent = AgentLoop::new(config, Arc::new(ToolRegistry::new()), provider.clone());
    (agent, provider, home)
}

#[tokio::test(start_paused = true)]
async fn keep_alive_replays_the_last_request_after_a_run_only_when_opted_in() {
    let (agent, provider, _home) =
        lifecycle_agent("lifecycle-off", hermes_config::PromptCachingConfig::default());
    agent
        .run(vec![Message::user("hi")], Some(Vec::new()))
        .await
        .expect("run");
    tokio::time::sleep(Duration::from_secs(7_200)).await;
    assert_eq!(provider.seen.lock().expect("seen").len(), 1, "off by default");

    let on = hermes_config::PromptCachingConfig {
        // Explicit 5m TTL: keep-alive interval is 5/6 * 5m = 250s, so 2 pings land inside 60m.
        cache_ttl: hermes_config::PromptCacheTtl::FiveMinutes,
        keep_alive: hermes_config::PromptCacheKeepAliveConfig {
            max_pings: 2,
            max_idle_minutes: 60,
        },
        ..Default::default()
    };
    let (agent, provider, _home) = lifecycle_agent("lifecycle-on", on);
    agent
        .run(vec![Message::user("hi")], Some(Vec::new()))
        .await
        .expect("run");
    tokio::time::sleep(Duration::from_secs(7_200)).await;
    let seen = provider.seen.lock().expect("seen").clone();
    assert_eq!(seen.len(), 3, "the turn, then 2 keep-alives: {seen:?}");
    assert_eq!(seen[1], (seen[0].0, Some(1)));
    assert_eq!(seen[2], (seen[0].0, Some(1)));
    crate::context::cache_keep_alive::forget("lifecycle-on");
}

#[tokio::test(start_paused = true)]
async fn keep_alive_under_auto_ttl_uses_one_hour_cadence_and_respects_idle_cap() {
    // Default PromptCacheTtl::Auto resolves interactive `anthropic:claude-test` to 1h (50m ping interval).
    // With max_idle_minutes=60, ping #1 fires at 50m and ping #2 at 100m stops at IdleCap.
    let capped = hermes_config::PromptCachingConfig {
        cache_ttl: hermes_config::PromptCacheTtl::Auto,
        keep_alive: hermes_config::PromptCacheKeepAliveConfig {
            max_pings: 2,
            max_idle_minutes: 60,
        },
        ..Default::default()
    };
    let (agent, provider, _home) = lifecycle_agent("lifecycle-auto-capped", capped);
    agent
        .run(vec![Message::user("hi")], Some(Vec::new()))
        .await
        .expect("run");
    tokio::time::sleep(Duration::from_secs(7_200)).await;
    let seen = provider.seen.lock().expect("seen").clone();
    assert_eq!(
        seen.len(),
        2,
        "1h Auto TTL with 60m idle cap fires 1 ping (50m) then stops before 100m: {seen:?}"
    );
    assert_eq!(seen[1], (seen[0].0, Some(1)));
    crate::context::cache_keep_alive::forget("lifecycle-auto-capped");

    // Raising max_idle_minutes to 120 admits both 1h pings (50m and 100m).
    let two_pings = hermes_config::PromptCachingConfig {
        cache_ttl: hermes_config::PromptCacheTtl::Auto,
        keep_alive: hermes_config::PromptCacheKeepAliveConfig {
            max_pings: 2,
            max_idle_minutes: 120,
        },
        ..Default::default()
    };
    let (agent, provider, _home) = lifecycle_agent("lifecycle-auto-120m", two_pings);
    agent
        .run(vec![Message::user("hi")], Some(Vec::new()))
        .await
        .expect("run");
    tokio::time::sleep(Duration::from_secs(10_800)).await;
    let seen = provider.seen.lock().expect("seen").clone();
    assert_eq!(
        seen.len(),
        3,
        "1h Auto TTL with 120m idle cap fires both pings (50m and 100m): {seen:?}"
    );
    assert_eq!(seen[1], (seen[0].0, Some(1)));
    assert_eq!(seen[2], (seen[0].0, Some(1)));
    crate::context::cache_keep_alive::forget("lifecycle-auto-120m");

    // PromptCacheTtl::Off must never arm keep-alive pings.
    let disabled = hermes_config::PromptCachingConfig {
        cache_ttl: hermes_config::PromptCacheTtl::Off,
        keep_alive: hermes_config::PromptCacheKeepAliveConfig {
            max_pings: 2,
            max_idle_minutes: 120,
        },
        ..Default::default()
    };
    let (agent, provider, _home) = lifecycle_agent("lifecycle-off-ttl", disabled);
    agent
        .run(vec![Message::user("hi")], Some(Vec::new()))
        .await
        .expect("run");
    tokio::time::sleep(Duration::from_secs(10_800)).await;
    assert_eq!(
        provider.seen.lock().expect("seen").len(),
        1,
        "PromptCacheTtl::Off must not fire keep-alive pings"
    );
    crate::context::cache_keep_alive::forget("lifecycle-off-ttl");
}

#[tokio::test(start_paused = true)]
async fn a_background_review_leaves_the_sessions_keep_alive_alone() {
    let on = hermes_config::PromptCachingConfig {
        // Explicit 5m TTL so both keep-alive pings fit within max_idle_minutes: 60.
        cache_ttl: hermes_config::PromptCacheTtl::FiveMinutes,
        keep_alive: hermes_config::PromptCacheKeepAliveConfig {
            max_pings: 2,
            max_idle_minutes: 60,
        },
        ..Default::default()
    };
    let (agent, provider, _home) = lifecycle_agent("lifecycle-review", on);
    agent
        .run(vec![Message::user("hi")], Some(Vec::new()))
        .await
        .expect("run");
    let review_provider = Arc::new(LifecycleProvider {
        seen: Mutex::new(Vec::new()),
    });
    let review = AgentLoop::new(
        agent.background_review_config(),
        Arc::new(ToolRegistry::new()),
        review_provider.clone(),
    );
    review
        .run(
            vec![Message::user("hi"), Message::user("review")],
            Some(Vec::new()),
        )
        .await
        .expect("review run");
    tokio::time::sleep(Duration::from_secs(7_200)).await;
    let seen = provider.seen.lock().expect("seen").clone();
    assert_eq!(seen.len(), 3, "the turn, then its 2 keep-alives: {seen:?}");
    assert_eq!(seen[1], (seen[0].0, Some(1)));
    let review_seen = review_provider.seen.lock().expect("seen").clone();
    assert_eq!(review_seen.len(), 1, "the review only: {review_seen:?}");
    crate::context::cache_keep_alive::forget("lifecycle-review");
}

#[test]
fn the_one_hour_tier_applies_only_on_the_anthropic_provider() {
    let one_hour = hermes_config::PromptCachingConfig {
        cache_ttl: hermes_config::PromptCacheTtl::OneHour,
        ..Default::default()
    };
    for (model, tier) in [
        ("anthropic:claude-test", hermes_config::PromptCacheTtl::OneHour),
        ("bedrock:anthropic.claude-test", hermes_config::PromptCacheTtl::FiveMinutes),
        ("openrouter:anthropic/claude-test", hermes_config::PromptCacheTtl::FiveMinutes),
    ] {
        let config = AgentConfig {
            model: model.to_string(),
            prompt_caching: one_hour,
            ..AgentConfig::default()
        };
        let agent = AgentLoop::new(
            config,
            Arc::new(ToolRegistry::new()),
            Arc::new(LifecycleProvider {
                seen: Mutex::new(Vec::new()),
            }),
        );
        assert_eq!(agent.prompt_cache_ttl(), tier, "{model}");
        let body = agent
            .extra_body_for_api_mode(&agent.config.api_mode)
            .unwrap_or_default();
        assert_eq!(
            body.get(crate::provider::PROMPT_CACHE_TTL_KEY).is_some(),
            tier == hermes_config::PromptCacheTtl::OneHour,
            "{model}: {body}"
        );
    }
}

#[tokio::test]
async fn a_cold_return_compacts_a_half_full_history_before_the_first_request_when_opted_in() {
    let history = || {
        let mut messages = Vec::new();
        for i in 0..20 {
            messages.push(Message::user(format!("question {i} {}", "x".repeat(3_000))));
            messages.push(Message::assistant(format!("answer {i} {}", "y".repeat(3_000))));
        }
        messages.push(Message::user("and now?"));
        messages
    };
    let cold = Instant::now()
        .checked_sub(Duration::from_secs(7_200))
        .expect("2 hours ago");
    let mut sent = Vec::new();
    for (session, compact_when_cold, cold_clock) in [
        ("lifecycle-cold-off", false, true),
        ("lifecycle-warm-on", true, false),
        ("lifecycle-cold-on", true, true),
    ] {
        let (agent, provider, _home) = lifecycle_agent(
            session,
            hermes_config::PromptCachingConfig {
                compact_when_cold,
                ..Default::default()
            },
        );
        let at = if cold_clock { cold } else { Instant::now() };
        crate::context::tool_result_prune::record_cache_touch_at(session, at);
        agent.run(history(), Some(Vec::new())).await.expect("run");
        sent.push(provider.seen.lock().expect("seen")[0].0);
    }
    // About 120,000 characters of a 200,000 budget is over half the 80%
    // threshold but under the threshold itself.
    assert_eq!(sent[0], sent[1], "no compaction unless opted in and cold");
    assert!(sent[2] < sent[0] / 2, "compacted first: {sent:?}");
}


#[tokio::test]
async fn custom_newapi_provider_emits_envelope_cache_breakpoints_prompt_cache_key_and_ttl_auto() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
            "id": "chatcmpl_1",
            "object": "chat.completion",
            "model": "muse-ember-1.1",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "ok" },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 100, "completion_tokens": 5, "total_tokens": 105 }
        })))
        .mount(&server)
        .await;

    let home = tempfile::tempdir().expect("home");
    let mut runtime_providers = HashMap::new();
    runtime_providers.insert(
        "new-api".to_string(),
        RuntimeProviderConfig {
            base_url: Some(server.uri()),
            api_key: Some("test-key".to_string()),
            ..Default::default()
        },
    );
    let config = AgentConfig {
        model: "new-api:muse-ember-1.1".to_string(),
        platform: Some("telegram".to_string()),
        session_id: Some("tg-sydney-1".to_string()),
        hermes_home: Some(home.path().to_string_lossy().to_string()),
        skip_memory: true,
        skip_context_files: true,
        runtime_providers,
        prompt_caching: hermes_config::PromptCachingConfig {
            cache_ttl: hermes_config::PromptCacheTtl::Auto,
            ..Default::default()
        },
        ..AgentConfig::default()
    };

    let mut tools = ToolRegistry::new();
    let alpha_schema = ToolSchema::new("alpha", "Alpha tool", hermes_core::JsonSchema::object(Default::default(), Vec::new()));
    tools.register(
        "alpha",
        alpha_schema.clone(),
        Arc::new(|_| Ok("ok".to_string())),
    );
    let provider = Arc::new(GenericProvider::new(
        server.uri(),
        "test-key",
        "muse-ember-1.1",
    ));
    let agent = AgentLoop::new(config, Arc::new(tools), provider);

    agent
        .run(
            vec![
                Message::user("first turn"),
                Message::assistant("first reply"),
                Message::user("second turn"),
            ],
            Some(vec![alpha_schema]),
        )
        .await
        .expect("run");

    let requests = server.received_requests().await.expect("requests");
    assert_eq!(requests.len(), 1);
    let body: Value = serde_json::from_slice(&requests[0].body).expect("json body");

    // No local control keys leaked onto wire
    for control_key in [
        crate::provider::PROMPT_CACHE_TTL_KEY,
        crate::provider::PROMPT_CACHE_ENVELOPE_KEY,
        crate::provider::PROMPT_CACHE_KEY_ENABLED_KEY,
        crate::provider::PROMPT_CACHE_SCOPE_KEY,
        crate::provider::PROMPT_CACHE_STATIC_SYSTEM_PREFIX_KEY,
        crate::provider::PROMPT_CACHE_TOOL_PART_MARKERS_KEY,
    ] {
        assert!(
            body.get(control_key).is_none(),
            "local control key `{control_key}` leaked onto wire: {body}"
        );
    }

    // Content-addressed prompt_cache_key present
    let pck = body["prompt_cache_key"]
        .as_str()
        .expect("prompt_cache_key missing on new-api request");
    assert!(pck.starts_with("pck_"), "unexpected prompt_cache_key: {pck}");
    assert_eq!(pck.len(), 28);

    // System message split into [static_prefix(1h), volatile_tail(1h)] with date-only timestamp
    let sys_parts = body["messages"][0]["content"]
        .as_array()
        .expect("system message should be converted to text-part array");
    assert_eq!(sys_parts.len(), 2, "expected static+volatile split: {sys_parts:?}");
    assert_eq!(
        sys_parts[0]["cache_control"],
        json!({"type": "ephemeral", "ttl": "1h"})
    );
    assert_eq!(
        sys_parts[1]["cache_control"],
        json!({"type": "ephemeral", "ttl": "1h"})
    );
    let volatile_text = sys_parts[1]["text"].as_str().unwrap_or("");
    assert!(
        volatile_text.contains("Conversation started:"),
        "expected date-only timestamp in volatile tail: {volatile_text}"
    );
    assert!(
        !volatile_text.contains(" AM") && !volatile_text.contains(" PM"),
        "timestamp must be date-only (no minute clock): {volatile_text}"
    );

    // Total breakpoints across request == 4 (2 system + last 2 conversation messages)
    let mut marker_count = 0usize;
    for msg in body["messages"].as_array().unwrap() {
        if let Some(parts) = msg["content"].as_array() {
            for part in parts {
                if let Some(cc) = part.get("cache_control") {
                    assert_eq!(cc, &json!({"type": "ephemeral", "ttl": "1h"}));
                    marker_count += 1;
                }
            }
        }
    }
    assert_eq!(marker_count, 4, "expected exactly 4 breakpoints: {body}");
}

#[tokio::test]
async fn post_compression_request_to_custom_newapi_omits_summary_and_tool_message_names() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
            "id": "chatcmpl_newapi_compressed",
            "object": "chat.completion",
            "model": "muse-ember",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "compressed turn succeeded" },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 50, "completion_tokens": 10, "total_tokens": 60 }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let home = tempfile::tempdir().expect("home");
    let config = AgentConfig {
        model: "newapi:muse-ember".to_string(),
        provider: Some("newapi".to_string()),
        system_prompt: Some("Base system instructions".to_string()),
        hermes_home: Some(home.path().to_string_lossy().to_string()),
        skip_memory: true,
        skip_context_files: true,
        ..AgentConfig::default()
    };
    let captured_status = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let captured_cb = Arc::clone(&captured_status);
    let provider = Arc::new(
        GenericProvider::new(server.uri(), "test-key", "muse-ember").with_provider_profile("newapi"),
    );
    let agent = AgentLoop::new(config, Arc::new(ToolRegistry::new()), provider).with_callbacks(
        AgentCallbacks {
            status_callback: Some(Arc::new(move |kind, msg| {
                captured_cb
                    .lock()
                    .unwrap()
                    .push((kind.to_string(), msg.to_string()));
            })),
            ..AgentCallbacks::default()
        },
    );

    // Seed history that crosses the 80% auto-compression threshold (> 160_000 of
    // default 200_000 chars) even after any tool-result pruning, and includes both
    // named user messages and named tool results.
    let big = "x".repeat(45_000);
    let messages = vec![
        Message {
            name: Some("victor".to_string()),
            ..Message::user(format!("turn 1 {big}"))
        },
        Message::assistant_with_tool_calls(
            None,
            vec![hermes_core::ToolCall {
                id: "call-old".to_string(),
                function: hermes_core::FunctionCall {
                    name: "terminal".to_string(),
                    arguments: r#"{"command":"ls"}"#.to_string(),
                },
                extra_content: None,
            }],
        ),
        Message::tool_result_with_name("call-old", "terminal", format!("output {big}")),
        Message::assistant(format!("reply 1 {big}")),
        Message::user(format!("turn 2 {big}")),
        Message::assistant(format!("reply 2 {big}")),
        Message {
            name: Some("victor".to_string()),
            ..Message::user("final question")
        },
    ];

    let result = agent.run(messages, Some(vec![])).await.expect("run");
    assert_eq!(
        result.messages.last().and_then(|m| m.content.as_deref()),
        Some("compressed turn succeeded")
    );

    let statuses = captured_status.lock().unwrap().clone();
    assert!(
        statuses.iter().any(|(kind, msg)| {
            kind == "lifecycle"
                && (msg.contains("上下文占用已达") && msg.contains("正在触发压缩")
                    || msg.contains("启动前上下文检查") && msg.contains("将在首轮前执行压缩"))
        }),
        "expected Chinese compression lifecycle status, got: {statuses:?}"
    );
    assert!(
        statuses.iter().all(|(_, msg)| {
            !msg.contains("Context pressure")
                && !msg.contains("triggering compression")
                && !msg.contains("Preflight compression")
        }),
        "English compression status leaked: {statuses:?}"
    );

    let requests = server.received_requests().await.expect("requests");
    assert_eq!(requests.len(), 1);
    let body: Value = serde_json::from_slice(&requests[0].body).expect("json body");
    let wire_messages = body["messages"].as_array().expect("messages array");
    assert!(
        wire_messages.len() >= 2,
        "expected system + compressed summary: {body}"
    );
    assert_eq!(wire_messages[1]["role"], "system");
    let summary_text = wire_messages[1]["content"]
        .as_str()
        .map(str::to_string)
        .or_else(|| {
            wire_messages[1]["content"].as_array().map(|parts| {
                parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        })
        .unwrap_or_default();
    assert!(
        summary_text.contains("[Conversation summary]"),
        "expected compressed summary at messages[1]: {}",
        wire_messages[1]
    );
    assert!(
        wire_messages[1].get("name").is_none(),
        "messages[1].name leaked on wire: {}",
        wire_messages[1]
    );
    for (idx, msg) in wire_messages.iter().enumerate() {
        assert!(
            msg.get("name").is_none(),
            "messages[{idx}].name leaked on newapi wire body: {msg}"
        );
        assert!(
            msg.get("tool_name").is_none(),
            "messages[{idx}].tool_name leaked on newapi wire body: {msg}"
        );
    }
    server.verify().await;
}

#[tokio::test]
async fn direct_call_to_deferred_tool_routes_transparently_through_tool_call_bridge() {
    let server = wiremock::MockServer::start().await;
    // Turn 1: model calls deferred tool `session_search` directly by name
    // Turn 2: model returns final text
    let seq = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seq_clone = Arc::clone(&seq);
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(move |_req: &wiremock::Request| {
            let idx = seq_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if idx == 0 {
                wiremock::ResponseTemplate::new(200).set_body_json(json!({
                    "id": "chatcmpl_1",
                    "object": "chat.completion",
                    "model": "test-model",
                    "choices": [{
                        "index": 0,
                        "message": {
                            "role": "assistant",
                            "content": null,
                            "tool_calls": [{
                                "id": "call_1",
                                "type": "function",
                                "function": {
                                    "name": "session_search",
                                    "arguments": "{\"query\":\"deploy\"}"
                                }
                            }]
                        },
                        "finish_reason": "tool_calls"
                    }],
                    "usage": { "prompt_tokens": 20, "completion_tokens": 10, "total_tokens": 30 }
                }))
            } else {
                wiremock::ResponseTemplate::new(200).set_body_json(json!({
                    "id": "chatcmpl_2",
                    "object": "chat.completion",
                    "model": "test-model",
                    "choices": [{
                        "index": 0,
                        "message": { "role": "assistant", "content": "found it" },
                        "finish_reason": "stop"
                    }],
                    "usage": { "prompt_tokens": 30, "completion_tokens": 5, "total_tokens": 35 }
                }))
            }
        })
        .mount(&server)
        .await;

    let mut tools = ToolRegistry::new();
    let seen_calls = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen_calls_clone = Arc::clone(&seen_calls);
    let bridge_schema = ToolSchema::new(
        "tool_call",
        "Invoke deferred tool",
        hermes_core::JsonSchema::object(Default::default(), Vec::new()),
    );
    tools.register(
        "tool_call",
        bridge_schema.clone(),
        Arc::new(move |params| {
            seen_calls_clone.lock().unwrap().push(params);
            Ok(json!({"hits": ["session-42"]}).to_string())
        }),
    );
    tools.set_deferred_tool_names(["session_search".to_string()].into_iter().collect());

    let home = tempfile::tempdir().expect("home");
    let config = AgentConfig {
        model: "openai:test-model".to_string(),
        hermes_home: Some(home.path().to_string_lossy().to_string()),
        skip_memory: true,
        skip_context_files: true,
        ..AgentConfig::default()
    };
    let provider = Arc::new(GenericProvider::new(server.uri(), "key", "test-model"));
    let agent = AgentLoop::new(config, Arc::new(tools), provider);

    let result = agent
        .run(vec![Message::user("search deploy")], Some(vec![bridge_schema]))
        .await
        .expect("run");

    assert_eq!(
        result.messages.last().and_then(|m| m.content.as_deref()),
        Some("found it")
    );
    let calls = seen_calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["calls"][0]["name"], "session_search");
    assert_eq!(calls[0]["calls"][0]["arguments"]["query"], "deploy");
}
