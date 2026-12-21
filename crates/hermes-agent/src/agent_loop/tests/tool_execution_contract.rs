#[test]
fn agent_turn_continues_past_acknowledgements_and_pairs_textual_tool_results() {
    const TOOL_REPLY: &str = "The fixture note is ready.";

    #[derive(Default)]
    struct TextReplyProvider {
        requests: Mutex<Vec<(bool, Vec<Message>)>>,
    }

    impl TextReplyProvider {
        fn next_reply(&self, streaming: bool, messages: &[Message]) -> &'static str {
            let mut requests = self.requests.lock().unwrap();
            requests.push((streaming, messages.to_vec()));
            match requests.len() {
                1 => "I'll inspect the project note.",
                2 => "I will read the fixture note.",
                3 => concat!(
                    "The first note is ready.\n",
                    r#"<tool_call name="fixture_echo"><argument name="text">seed inventory</argument></tool_call>"#,
                ),
                4 => concat!(
                    "The fixture note is ready.\n",
                    r#"<tool_call name="fixture_echo"><argument name="text">seed recount</argument></tool_call>"#,
                ),
                5 => "<thinking>Finish without adding another visible reply.</thinking>",
                n => panic!("unexpected fixture request {n}"),
            }
        }
    }

    #[async_trait::async_trait]
    impl LlmProvider for TextReplyProvider {
        async fn chat_completion(
            &self,
            messages: &[Message],
            _tools: &[ToolSchema],
            _max_tokens: Option<u32>,
            _temperature: Option<f64>,
            _model: Option<&str>,
            _extra_body: Option<&Value>,
        ) -> Result<hermes_core::LlmResponse, AgentError> {
            Ok(hermes_core::LlmResponse {
                message: Message::assistant(self.next_reply(false, messages)),
                usage: None,
                model: "fixture-model".into(),
                finish_reason: Some("stop".into()),
            })
        }

        fn chat_completion_stream(
            &self,
            messages: &[Message],
            _tools: &[ToolSchema],
            _max_tokens: Option<u32>,
            _temperature: Option<f64>,
            _model: Option<&str>,
            _extra_body: Option<&Value>,
        ) -> BoxStream<'static, Result<StreamChunk, AgentError>> {
            futures::stream::iter([
                Ok(stream_chunk_content(self.next_reply(true, messages))),
                Ok(stream_chunk_finish("stop")),
            ])
            .boxed()
        }
    }

    let _env = env_test_lock();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let schema = ToolSchema::new(
        "fixture_echo",
        "Echo a local note",
        JsonSchema::new("object"),
    );
    let mut registry = ToolRegistry::new();
    let long_note = "seed recount ".repeat(300);
    let recount = long_note.clone();
    registry.register(
        "fixture_echo",
        schema.clone(),
        Arc::new(move |args| {
            let text = args["text"].as_str().unwrap();
            if text == "seed recount" {
                Ok(recount.clone())
            } else {
                Ok(text.to_string())
            }
        }),
    );
    let registry = Arc::new(registry);
    let context_budget = ContextManager::default_budget().max_context_chars();
    for streaming in [false, true] {
        let mut config = AgentConfig {
            max_turns: 6,
            isolated: true,
            skip_memory: true,
            skip_context_files: true,
            budget_pressure_enabled: false,
            stored_system_prompt: Some("Local fixture session".into()),
            ..Default::default()
        };
        let _home = isolate_route_learning_home(&mut config);
        let provider = Arc::new(TextReplyProvider::default());
        let warnings = Arc::new(Mutex::new(Vec::new()));
        let recorded = warnings.clone();
        let agent = AgentLoop::new(config, registry.clone(), provider.clone()).with_callbacks(
            AgentCallbacks {
                status_callback: Some(Arc::new(move |kind, message| {
                    if kind == "lifecycle" && message.starts_with("上下文压力已达压缩阈值的 ") {
                        recorded.lock().unwrap().push(message.to_string());
                    }
                })),
                ..Default::default()
            },
        );
        let input = vec![
            Message::assistant("x".repeat(context_budget * 3 / 4)),
            Message::user("Read the project note using fixture_echo."),
        ];
        let schemas = Some(vec![schema.clone()]);
        let result = if streaming {
            runtime.block_on(agent.run_stream(input, schemas, Some(Box::new(|_| {}))))
        } else {
            runtime.block_on(agent.run(input, schemas))
        }
        .unwrap();

        assert!(result.finished_naturally, "streaming={streaming}");
        assert!(result.tool_errors.is_empty(), "streaming={streaming}");
        assert!(
            result.compressed_transcripts.is_empty(),
            "streaming={streaming}"
        );
        let warnings = warnings.lock().unwrap();
        // The recount crosses the higher tier with less than a five-point rise.
        // Only a tier upgrade can produce both warnings at that distance.
        let [first_warning, second_warning] = warnings.as_slice() else {
            panic!("expected 2 pressure warnings with streaming={streaming}: {warnings:?}");
        };
        let percent = |warning: &str| {
            warning
                .strip_prefix("上下文压力已达压缩阈值的 ")
                .and_then(|text| text.split_once("%（"))
                .and_then(|(value, _)| value.parse::<u32>().ok())
                .expect("reported context pressure percentage")
        };
        let lower = percent(first_warning);
        let higher = percent(second_warning);
        assert!(
            (85..95).contains(&lower) && (95..100).contains(&higher) && higher - lower < 5,
            "streaming={streaming}: {warnings:?}"
        );
        let requests = provider.requests.lock().unwrap();
        let [_, (_, first_retry), (_, second_retry), (_, after_first_tool), (_, after_second_tool)] =
            requests.as_slice()
        else {
            panic!("expected 5 fixture requests with streaming={streaming}");
        };
        assert!(requests
            .iter()
            .all(|(called_streaming, _)| *called_streaming == streaming));
        for request in [first_retry, second_retry] {
            let last = request.last().unwrap();
            assert_eq!(last.role, MessageRole::User);
            assert_eq!(last.content.as_deref(), Some(CODEX_CONTINUE_USER_MESSAGE));
        }
        let calls: Vec<_> = result
            .messages
            .iter()
            .filter_map(|message| message.tool_calls.as_ref())
            .flatten()
            .collect();
        let [first_call, second_call] = calls.as_slice() else {
            panic!("expected two persisted tool calls with streaming={streaming}");
        };
        for (call, request, expected) in [
            (first_call, after_first_tool, "seed inventory"),
            (second_call, after_second_tool, long_note.as_str()),
        ] {
            let last = request.last().unwrap();
            assert_eq!(last.role, MessageRole::Tool);
            assert_eq!(last.content.as_deref(), Some(expected));
            assert_eq!(call.function.name, "fixture_echo");
            assert_eq!(last.tool_call_id.as_deref(), Some(call.id.as_str()));
        }
        let final_reply = result.messages.last().unwrap();
        assert_eq!(final_reply.role, MessageRole::Assistant);
        assert_eq!(final_reply.content.as_deref(), Some(TOOL_REPLY));
    }
}

#[test]
fn terminal_delegate_passes_depth_and_remaining_budget_to_the_handler() {
    let mut registry = ToolRegistry::new();
    registry.register(
        "delegate_task",
        ToolSchema::new(
            "delegate_task",
            "Record delegation arguments",
            JsonSchema::new("object"),
        ),
        Arc::new(|args| Ok(args.to_string())),
    );
    let arguments = serde_json::json!({"task": "Summarise the railway timetable"});
    let delegated = AgentLoop::execute_tool_call_terminal(
        &registry,
        "delegate",
        "delegate_task",
        arguments.clone(),
        2,
        1,
        Some(0.25),
    );
    assert_eq!(delegated.tool_call_id, "delegate");
    assert!(!delegated.is_error);
    assert_eq!(
        serde_json::from_str::<Value>(&delegated.content).unwrap(),
        serde_json::json!({
            "task": "Summarise the railway timetable",
            "child_depth": 2,
            "max_depth": 2,
            "parent_budget_remaining_usd": 0.25,
        })
    );

    let refused = AgentLoop::execute_tool_call_terminal(
        &registry,
        "at-limit",
        "delegate_task",
        arguments,
        2,
        2,
        None,
    );
    assert_eq!(refused.tool_call_id, "at-limit");
    assert!(refused.is_error);
    assert_eq!(refused.content, "Delegation depth limit reached (2/2).");
}

#[test]
fn tool_dispatch_accounts_for_errors_and_keeps_valid_results() {
    let _env = env_test_lock();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut registry = ToolRegistry::new();
    registry.register(
        "fixture_echo",
        ToolSchema::new(
            "fixture_echo",
            "Return the given text",
            JsonSchema::new("object"),
        ),
        Arc::new(|args| Ok(args["text"].as_str().unwrap().to_string())),
    );
    registry.register(
        "terminal",
        ToolSchema::new(
            "terminal",
            "Runs a local command",
            JsonSchema::new("object"),
        ),
        Arc::new(|_| panic!("the ContextLattice command must be redirected before execution")),
    );
    let mut config = AgentConfig {
        isolated: true,
        skip_memory: true,
        skip_context_files: true,
        ..Default::default()
    };
    let home = isolate_route_learning_home(&mut config);
    let agent = AgentLoop::new(config, Arc::new(registry), Arc::new(DummyProvider));
    let orchestrator = Arc::new(
        crate::sub_agent_orchestrator::SubAgentOrchestrator::from_parent(
            &agent,
            home.path().to_path_buf(),
        ),
    );
    let agent = agent.with_sub_agent_orchestrator(orchestrator);
    let call = |id: &str, name: &str, arguments: &str| ToolCall {
        id: id.into(),
        function: hermes_core::FunctionCall {
            name: name.into(),
            arguments: arguments.into(),
        },
        extra_content: None,
    };
    let rejected = [
        (
            call("malformed", "fixture_echo", "{"),
            "Invalid JSON params for tool 'fixture_echo'",
        ),
        (
            call("missing", "missing_fixture", "{}"),
            "Unknown tool 'missing_fixture'",
        ),
        (
            call("bad-delegate", "delegate_task", "{"),
            "Invalid JSON params for tool 'delegate_task'",
        ),
        (
            call("blank-delegate", "delegate_task", r#"{"task":"  "}"#),
            "delegate_task requires non-empty 'task' string.",
        ),
        (
            call(
                "context",
                "terminal",
                r#"{"command":"contextlattice status"}"#,
            ),
            "ContextLattice integration requests must use",
        ),
    ];
    let mut calls: Vec<_> = rejected.iter().map(|(call, _)| call.clone()).collect();
    calls.push(call(
        "valid",
        "fixture_echo",
        r#"{"text":"Northbound timetable"}"#,
    ));
    for concurrency in [1, calls.len()] {
        let mut errors = Vec::new();
        let results = runtime.block_on(agent.execute_tool_calls(
            &calls,
            3,
            concurrency,
            &[],
            true,
            None,
            None,
            usize::MAX,
            &mut errors,
        ));

        assert_eq!(results.len(), calls.len());
        assert_eq!(errors.len(), rejected.len());
        for (call, expected) in &rejected {
            let result = results
                .iter()
                .find(|result| result.tool_call_id == call.id)
                .unwrap();
            assert!(
                result.is_error && result.content.contains(*expected),
                "{result:?}"
            );
            assert!(errors.iter().any(|error| error.turn == 3
                && error.tool_name == call.function.name
                && error.error == result.content));
        }
        let valid = results
            .iter()
            .find(|result| result.tool_call_id == "valid")
            .unwrap();
        assert!(!valid.is_error);
        assert_eq!(valid.content, "Northbound timetable");
    }

    let limit = agent.resolve_max_delegate_depth();
    let agent = agent.with_delegate_depth(limit);
    let mut errors = Vec::new();
    let results = runtime.block_on(agent.execute_tool_calls(
        &[call(
            "depth",
            "delegate_task",
            r#"{"task":"Summarise the timetable"}"#,
        )],
        4,
        1,
        &[],
        false,
        None,
        None,
        usize::MAX,
        &mut errors,
    ));
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].tool_call_id, "depth");
    assert!(results[0].is_error);
    assert_eq!(
        results[0].content,
        format!("Delegation depth limit reached ({limit}/{limit}).")
    );
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].tool_name, "delegate_task");
    assert_eq!(errors[0].turn, 4);
    assert_eq!(errors[0].error, results[0].content);
}

/// The kanban tools refuse every call below the top level, so a delegated
/// child is not offered them, inherited from its parent or not.
#[test]
fn a_delegated_child_is_not_offered_the_kanban_tools() {
    let mut registry = ToolRegistry::new();
    for name in ["kanban_show", "read_file"] {
        registry.register(
            name,
            ToolSchema::new(name, "Test tool", JsonSchema::new("object")),
            Arc::new(|_args| Ok(String::new())),
        );
    }
    let mut config = AgentConfig::default();
    let _home = isolate_route_learning_home(&mut config);
    let parent = AgentLoop::new(config, Arc::new(registry), Arc::new(CounterReplyProvider));
    let offered = |agent: &AgentLoop, tools: Option<Vec<ToolSchema>>| {
        let mut names: Vec<String> = agent
            .tool_schemas_for_turn(tools)
            .into_iter()
            .map(|schema| schema.name)
            .collect();
        names.sort();
        names
    };
    let inherited = parent.tool_registry.schemas();
    assert_eq!(offered(&parent, None), ["kanban_show", "read_file"]);

    let child = parent.with_delegate_depth(1);
    assert_eq!(offered(&child, None), ["read_file"]);
    assert_eq!(offered(&child, Some(inherited)), ["read_file"]);
}

#[test]
fn segment_planner_read_only_allowlist_path_reservations_and_barriers_match_official() {
    let mut registry = ToolRegistry::new();
    for name in [
        "read_file",
        "search_files",
        "write_file",
        "patch",
        "web_search",
        "web_extract",
        "terminal",
        "clarify",
        "mcp_fast_query",
        "mcp_serial_op",
    ] {
        registry.register(
            name,
            ToolSchema::new(name, "Test", JsonSchema::new("object")),
            Arc::new(|_| Ok("ok".into())),
        );
    }
    registry.set_parallel_safe("mcp_fast_query", true);

    let call = |id: &str, name: &str, arguments: &str| ToolCall {
        id: id.into(),
        function: hermes_core::FunctionCall {
            name: name.into(),
            arguments: arguments.into(),
        },
        extra_content: None,
    };
    let cwd = std::path::Path::new("/tmp/hermes-planner-test");

    // 1. Overlapping readers + unscoped read-only + opted-in MCP stay in one Parallel segment.
    let batch_read = vec![
        call("c0", "read_file", r#"{"path":"src/lib.rs"}"#),
        call("c1", "read_file", r#"{"path":"src/lib.rs"}"#),
        call("c2", "search_files", r#"{"path":"src"}"#),
        call("c3", "web_search", r#"{"query":"rust"}"#),
        call("c4", "mcp_fast_query", r#"{"q":"x"}"#),
    ];
    assert_eq!(
        plan_tool_batch_segments(&batch_read, &registry, Some(cwd)),
        vec![ToolBatchSegment::Parallel(vec![0, 1, 2, 3, 4])]
    );

    // 2. Reader -> Writer on overlapping subtree splits so writer runs after reader;
    //    disjoint writers stay parallel!
    let batch_rw = vec![
        call("c0", "read_file", r#"{"path":"src/a.rs"}"#),
        call("c1", "read_file", r#"{"path":"src/b.rs"}"#),
        call("c2", "write_file", r#"{"path":"src/a.rs","content":"x"}"#),
        call("c3", "write_file", r#"{"path":"src/c.rs","content":"y"}"#),
    ];
    assert_eq!(
        plan_tool_batch_segments(&batch_rw, &registry, Some(cwd)),
        vec![
            ToolBatchSegment::Parallel(vec![0, 1]),
            ToolBatchSegment::Parallel(vec![2, 3]),
        ]
    );

    // 3. V4A patch reserves ALL header targets (including Move File src & dst), conflicting
    //    with a subsequent read of the moved destination.
    let v4a_patch = serde_json::json!({
        "patch": "*** Begin Patch\n*** Update File: src/x.rs\n-old\n+new\n*** Move File: src/old.rs -> src/new.rs\n*** End Patch"
    })
    .to_string();
    let batch_v4a = vec![
        call("c0", "patch", &v4a_patch),
        call("c1", "write_file", r#"{"path":"src/other.rs","content":"ok"}"#),
        call("c2", "read_file", r#"{"path":"src/new.rs"}"#),
    ];
    assert_eq!(
        plan_tool_batch_segments(&batch_v4a, &registry, Some(cwd)),
        vec![
            ToolBatchSegment::Parallel(vec![0, 1]),
            ToolBatchSegment::Sequential(vec![2]),
        ]
    );

    // 4. Interactive / terminal / unopted MCP / invalid args act as sequential barriers;
    //    single parallel-safe calls demote to Sequential and merge with adjacent Sequential.
    let batch_barriers = vec![
        call("c0", "web_search", r#"{"query":"a"}"#),
        call("c1", "web_extract", r#"{"url":"https://example.com"}"#),
        call("c2", "terminal", r#"{"command":"ls"}"#),
        call("c3", "clarify", r#"{"question":"which?"}"#),
        call("c4", "mcp_serial_op", r#"{}"#),
        call("c5", "read_file", "{"),
        call("c6", "read_file", r#"{"path":"only_one.rs"}"#),
    ];
    assert_eq!(
        plan_tool_batch_segments(&batch_barriers, &registry, Some(cwd)),
        vec![
            ToolBatchSegment::Parallel(vec![0, 1]),
            ToolBatchSegment::Sequential(vec![2, 3, 4, 5, 6]),
        ]
    );
}

#[test]
fn segmented_executor_runs_parallel_in_original_order_and_serializes_conflicts_and_barriers() {
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    let _env = env_test_lock();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    let in_flight = Arc::new(AtomicUsize::new(0));
    let parallel_peak = Arc::new(AtomicUsize::new(0));
    let events = Arc::new(Mutex::new(Vec::<String>::new()));

    let mut registry = ToolRegistry::new();
    {
        let in_flight = in_flight.clone();
        let parallel_peak = parallel_peak.clone();
        let events = events.clone();
        registry.register(
            "read_file",
            ToolSchema::new("read_file", "Read", JsonSchema::new("object")),
            Arc::new(move |args| {
                let path = args["path"].as_str().unwrap_or("").to_string();
                let cur = in_flight.fetch_add(1, AtomicOrdering::SeqCst) + 1;
                parallel_peak.fetch_max(cur, AtomicOrdering::SeqCst);
                events.lock().unwrap().push(format!("start:read:{path}"));
                // Make the FIRST call slower than the SECOND call so completion order differs
                // from original call order, proving original-order result assembly!
                let delay_ms = if path.ends_with("slow.rs") { 120 } else { 20 };
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                events.lock().unwrap().push(format!("end:read:{path}"));
                in_flight.fetch_sub(1, AtomicOrdering::SeqCst);
                Ok(format!("read:{path}"))
            }),
        );
    }
    {
        let in_flight = in_flight.clone();
        let events = events.clone();
        registry.register(
            "write_file",
            ToolSchema::new("write_file", "Write", JsonSchema::new("object")),
            Arc::new(move |args| {
                let path = args["path"].as_str().unwrap_or("").to_string();
                let cur = in_flight.fetch_add(1, AtomicOrdering::SeqCst) + 1;
                assert_eq!(
                    cur, 1,
                    "conflicting write_file must not overlap with earlier read_file"
                );
                events.lock().unwrap().push(format!("start:write:{path}"));
                std::thread::sleep(std::time::Duration::from_millis(20));
                events.lock().unwrap().push(format!("end:write:{path}"));
                in_flight.fetch_sub(1, AtomicOrdering::SeqCst);
                Ok(format!("wrote:{path}"))
            }),
        );
    }

    let mut config = AgentConfig {
        isolated: true,
        skip_memory: true,
        skip_context_files: true,
        ..Default::default()
    };
    let _home = isolate_route_learning_home(&mut config);
    let agent = AgentLoop::new(config, Arc::new(registry), Arc::new(DummyProvider));

    let call = |id: &str, name: &str, arguments: &str| ToolCall {
        id: id.into(),
        function: hermes_core::FunctionCall {
            name: name.into(),
            arguments: arguments.into(),
        },
        extra_content: None,
    };
    let calls = vec![
        call("id-0", "read_file", r#"{"path":"slow.rs"}"#),
        call("id-1", "read_file", r#"{"path":"fast.rs"}"#),
        call("id-2", "write_file", r#"{"path":"slow.rs","content":"v2"}"#),
    ];

    let mut errors = Vec::new();
    let results = runtime.block_on(agent.execute_tool_calls(
        &calls,
        1,
        8,
        &[],
        false,
        None,
        None,
        usize::MAX,
        &mut errors,
    ));

    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert!(
        parallel_peak.load(AtomicOrdering::SeqCst) >= 2,
        "independent read_file calls must run concurrently"
    );
    // Exact original order preserved even though `fast.rs` finished before `slow.rs`!
    let ids: Vec<&str> = results.iter().map(|r| r.tool_call_id.as_str()).collect();
    let contents: Vec<&str> = results.iter().map(|r| r.content.as_str()).collect();
    assert_eq!(ids, vec!["id-0", "id-1", "id-2"]);
    assert_eq!(
        contents,
        vec!["read:slow.rs", "read:fast.rs", "wrote:slow.rs"]
    );

    // Verify conflicting write_file started strictly AFTER slow.rs read finished!
    let ev = events.lock().unwrap();
    let end_slow = ev.iter().position(|e| e == "end:read:slow.rs").unwrap();
    let start_write = ev.iter().position(|e| e == "start:write:slow.rs").unwrap();
    assert!(
        end_slow < start_write,
        "write_file must wait for conflicting read_file to finish: {ev:?}"
    );
}

#[test]
fn parallel_batch_deadline_aborts_hung_call_and_preserves_completed_results_in_order() {
    let _env = env_test_lock();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    let mut registry = ToolRegistry::new();
    registry.register(
        "web_search",
        ToolSchema::new("web_search", "Search", JsonSchema::new("object")),
        Arc::new(|args| {
            let q = args["query"].as_str().unwrap_or("");
            if q == "hang" {
                std::thread::sleep(std::time::Duration::from_secs(5));
                Ok("late".into())
            } else {
                std::thread::sleep(std::time::Duration::from_millis(20));
                Ok(format!("hit:{q}"))
            }
        }),
    );

    let mut config = AgentConfig {
        isolated: true,
        skip_memory: true,
        skip_context_files: true,
        concurrent_tool_timeout_secs: Some(0.15),
        ..Default::default()
    };
    let _home = isolate_route_learning_home(&mut config);
    let agent = AgentLoop::new(config, Arc::new(registry), Arc::new(DummyProvider));

    let call = |id: &str, query: &str| ToolCall {
        id: id.into(),
        function: hermes_core::FunctionCall {
            name: "web_search".into(),
            arguments: serde_json::json!({"query": query}).to_string(),
        },
        extra_content: None,
    };
    let calls = vec![call("c-hang", "hang"), call("c-fast", "quick")];

    let started = std::time::Instant::now();
    let mut errors = Vec::new();
    let results = runtime.block_on(agent.execute_tool_calls(
        &calls,
        2,
        8,
        &[],
        false,
        None,
        None,
        usize::MAX,
        &mut errors,
    ));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "batch deadline must fire promptly without waiting 5s"
    );
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].tool_call_id, "c-hang");
    assert!(results[0].is_error);
    assert!(
        results[0].content.contains("timed out"),
        "got: {}",
        results[0].content
    );
    assert_eq!(results[1].tool_call_id, "c-fast");
    assert!(!results[1].is_error);
    assert_eq!(results[1].content, "hit:quick");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].tool_name, "web_search");
}

#[test]
fn system_prompt_includes_parallel_tool_call_guidance_universally_when_tools_present() {
    let home = tempfile::tempdir().unwrap();
    let tools = vec![ToolSchema::new(
        "read_file",
        "Read file",
        JsonSchema::new("object"),
    )];
    for model in [
        "anthropic/claude-sonnet-4",
        "gpt-5.4",
        "kimi-k2",
        "qwen3-coder",
        "google/gemini-2.5-pro",
        "custom-newapi-model",
    ] {
        let prompt = AgentLoop::new(
            AgentConfig {
                hermes_home: Some(home.path().to_string_lossy().into_owned()),
                skip_memory: true,
                skip_context_files: true,
                ..AgentConfig::default()
            },
            Arc::new(ToolRegistry::new()),
            Arc::new(DummyProvider),
        )
        .build_system_prompt("", &tools, model);
        assert!(
            prompt.contains(PARALLEL_TOOL_CALL_GUIDANCE),
            "model={model} must receive PARALLEL_TOOL_CALL_GUIDANCE"
        );
    }

    let no_tools = AgentLoop::new(
        AgentConfig {
            hermes_home: Some(home.path().to_string_lossy().into_owned()),
            skip_memory: true,
            skip_context_files: true,
            ..AgentConfig::default()
        },
        Arc::new(ToolRegistry::new()),
        Arc::new(DummyProvider),
    )
    .build_system_prompt("", &[], "custom-newapi-model");
    assert!(
        !no_tools.contains(PARALLEL_TOOL_CALL_GUIDANCE),
        "no-tools prompt must omit PARALLEL_TOOL_CALL_GUIDANCE"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_loop_tracks_active_subagent_and_compression_state_on_interrupt_controller() {
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

    // 1. Direct delegate_task tool call flips `has_active_subagents()` during execution.
    let saw_subagent_active = Arc::new(AtomicBool::new(false));
    let interrupt_holder: Arc<std::sync::Mutex<Option<crate::InterruptController>>> =
        Arc::new(std::sync::Mutex::new(None));

    let mut registry = ToolRegistry::new();
    {
        let saw_subagent_active = saw_subagent_active.clone();
        let interrupt_holder = interrupt_holder.clone();
        registry.register(
            "delegate_task",
            ToolSchema::new("delegate_task", "Delegate", JsonSchema::new("object")),
            Arc::new(move |_args| {
                let active = interrupt_holder
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|ctrl| ctrl.has_active_subagents());
                saw_subagent_active.store(active, AtomicOrdering::SeqCst);
                Ok(r#"{"sub_agent_id":"sub-1","status":"completed"}"#.to_string())
            }),
        );
    }

    let saw_compressing_active = Arc::new(AtomicBool::new(false));
    let mut config = AgentConfig {
        isolated: true,
        skip_memory: true,
        skip_context_files: true,
        ..Default::default()
    };
    let _home = isolate_route_learning_home(&mut config);
    let mut agent = AgentLoop::new(config, Arc::new(registry), Arc::new(DummyProvider));
    *interrupt_holder.lock().unwrap() = Some(agent.interrupt.clone());

    let compress_ctrl = agent.interrupt.clone();
    let saw_compressing_cb = saw_compressing_active.clone();
    agent = agent.with_callbacks(AgentCallbacks {
        status_callback: Some(Arc::new(move |event_type, _msg| {
            if event_type == "lifecycle" && compress_ctrl.is_compressing() {
                saw_compressing_cb.store(true, AtomicOrdering::SeqCst);
            }
        })),
        ..AgentCallbacks::default()
    });

    assert!(!agent.interrupt.has_active_subagents());
    let calls = vec![ToolCall {
        id: "del-1".into(),
        function: hermes_core::FunctionCall {
            name: "delegate_task".into(),
            arguments: r#"{"task":"inspect logs"}"#.into(),
        },
        extra_content: None,
    }];
    let mut errors = Vec::new();
    let results = agent
        .execute_tool_calls(&calls, 1, 4, &[], false, None, None, usize::MAX, &mut errors)
        .await;
    assert_eq!(results.len(), 1);
    assert!(!results[0].is_error, "unexpected error: {:?}", results[0]);
    assert!(
        saw_subagent_active.load(AtomicOrdering::SeqCst),
        "delegate_task execution must set interrupt.has_active_subagents() = true"
    );
    assert!(
        !agent.interrupt.has_active_subagents(),
        "delegate_task completion must clear interrupt.has_active_subagents()"
    );

    // 2. Context compression via `compress_with_status` flips `is_compressing()` during compression.
    assert!(!agent.interrupt.is_compressing());
    let mut ctx = ContextManager::new(1000);
    ctx.add_message(Message::user("hello ".repeat(200)));
    ctx.add_message(Message::assistant("world ".repeat(200)));
    let before_chars = ctx.total_chars();
    agent.compress_with_status(&mut ctx, "Compressing test context", true, before_chars);
    assert!(
        saw_compressing_active.load(AtomicOrdering::SeqCst),
        "compress_with_status must set interrupt.is_compressing() = true while running"
    );
    assert!(
        !agent.interrupt.is_compressing(),
        "compress_with_status completion must clear interrupt.is_compressing()"
    );
}
