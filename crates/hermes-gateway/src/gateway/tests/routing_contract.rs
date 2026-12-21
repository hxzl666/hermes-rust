use super::*;

#[tokio::test]
async fn streaming_preview_and_final_reply_keep_the_incoming_thread() {
    let sends = Arc::new(Mutex::new(Vec::new()));
    let mut dm_manager = DmManager::with_pair_behavior();
    dm_manager.authorize_user("user1");
    let gateway = Gateway::new(
        Arc::new(SessionManager::new(SessionConfig::default())),
        dm_manager,
        GatewayConfig {
            streaming_enabled: true,
            ..GatewayConfig::default()
        },
    );
    gateway
        .register_adapter(
            "test",
            Arc::new(ThreadOptionTestAdapter {
                sends: sends.clone(),
            }),
        )
        .await;
    let preview = "The timetable and the first section of the workshop outline are ready.";
    let expected_preview = format!("{preview} ▉");
    let observed = sends.clone();
    let expected_preview_for_wait = expected_preview.clone();
    gateway
        .set_streaming_handler(Arc::new(move |_, on_chunk| {
            let observed = observed.clone();
            let expected_preview = expected_preview_for_wait.clone();
            Box::pin(async move {
                on_chunk(preview.to_owned());
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    while {
                        let sends = observed.lock().unwrap();
                        !sends.iter().any(|send| send.1 == expected_preview)
                    } {
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                })
                .await
                .expect("the preview reached the adapter during the turn");
                Ok("The complete workshop outline is ready.".to_owned())
            })
        }))
        .await;
    let mut input = test_incoming("Prepare the workshop outline");
    input.thread_id = Some("workshop-thread".into());

    gateway.route_message(&input).await.unwrap();

    assert_eq!(gateway.stream_manager().active_stream_count().await, 0);
    let sends = sends.lock().unwrap();
    let deliveries: Vec<_> = sends
        .iter()
        .map(|(chat, text, thread, notify)| {
            (chat.as_str(), text.as_str(), thread.as_deref(), *notify)
        })
        .collect();
    assert_eq!(
        deliveries,
        [
            (
                "chat1",
                expected_preview.as_str(),
                Some("workshop-thread"),
                false,
            ),
            (
                "chat1",
                "The complete workshop outline is ready.",
                Some("workshop-thread"),
                true,
            ),
        ]
    );
}

#[tokio::test]
async fn provider_errors_keep_their_details_and_notify_the_incoming_thread() {
    let sends = Arc::new(Mutex::new(Vec::new()));
    let mut dm_manager = DmManager::with_pair_behavior();
    dm_manager.authorize_user("user1");
    let gateway = Gateway::new(
        Arc::new(SessionManager::new(SessionConfig::default())),
        dm_manager,
        GatewayConfig::default(),
    );
    gateway
        .register_adapter(
            "test",
            Arc::new(ThreadOptionTestAdapter {
                sends: sends.clone(),
            }),
        )
        .await;
    type ErrorCase = (&'static str, fn() -> GatewayError);
    let cases: [ErrorCase; 4] = [
        ("ConnectionFailed", || {
            GatewayError::ConnectionFailed("provider unavailable".into())
        }),
        ("Auth", || GatewayError::Auth("sign-in required".into())),
        ("RateLimited", || GatewayError::RateLimited {
            retry_after_secs: Some(9),
        }),
        ("SessionExpired", || {
            GatewayError::SessionExpired("conversation window elapsed".into())
        }),
    ];
    for (variant, fail) in cases {
        gateway
            .set_message_handler(Arc::new(move |_| Box::pin(async move { Err(fail()) })))
            .await;
        let mut input = test_incoming("Prepare the workshop outline");
        input.thread_id = Some("workshop-thread".into());

        let error = gateway.route_message(&input).await.unwrap_err();
        let expected = fail();
        assert_eq!(
            std::mem::discriminant(&error),
            std::mem::discriminant(&expected)
        );
        let detail = expected.to_string();
        assert_eq!(error.to_string(), detail);
        let mut sends = sends.lock().unwrap();
        assert_eq!(sends.len(), 1, "{variant}");
        let (chat, notice, thread, _) = sends.pop().unwrap();
        assert_eq!(chat, "chat1");
        assert_eq!(thread.as_deref(), Some("workshop-thread"));
        assert!(notice.contains(&format!("错误（{variant}）")));
        assert!(notice.contains(&detail));
        assert!(notice.contains("/reset"));
    }
}

#[tokio::test]
async fn gateway_reports_background_cancellation_and_its_status() {
    let messages = Arc::new(Mutex::new(Vec::new()));
    let mut dm_manager = DmManager::with_pair_behavior();
    dm_manager.authorize_user("user1");
    let gateway = Gateway::new(
        Arc::new(SessionManager::new(SessionConfig::default())),
        dm_manager,
        GatewayConfig::default(),
    );
    gateway
        .register_adapter(
            "test",
            Arc::new(TestAdapter {
                messages: messages.clone(),
            }),
        )
        .await;
    gateway
        .background_tasks
        .submit_with_id("bg-workshop".into(), "Prepare the timetable".into())
        .unwrap();

    for command in [
        "/background cancel bg-workshop",
        "/background status bg-workshop",
        "/background cancel bg-workshop",
    ] {
        gateway
            .route_message(&test_incoming(command))
            .await
            .unwrap();
    }

    assert_eq!(
        gateway.background_tasks.get_status("bg-workshop"),
        Some(TaskStatus::Cancelled)
    );
    let messages = messages.lock().unwrap();
    assert_eq!(
        messages
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>(),
        [
            "已取消后台任务 bg-workshop",
            "任务 bg-workshop 已取消",
            "任务 bg-workshop 未在运行或不存在",
        ]
    );
}

#[tokio::test]
async fn quick_aliases_send_the_expected_reply_and_preserve_arguments() {
    let cases = [
        (
            "later",
            " /queue ",
            "review the notes",
            "🧵 已为当前活动会话排队后续消息：review the notes",
        ),
        (
            "guide",
            "/steer",
            "use the draft",
            "🧭 已接收引导指令：use the draft",
        ),
        (
            "modelpick",
            "/model",
            "fixture-model",
            "🔀 已解析模型切换别名：fixture-model",
        ),
        (
            "label",
            "/title",
            "Review notes",
            "🏷 会话标题已设置为：Review notes",
        ),
        (
            "showlabel",
            "/title",
            "",
            "快捷命令 `showlabel` 已路由至 `/title`。",
        ),
        ("empty", " ", "", "快捷命令 `empty` 未配置目标命令。"),
        ("fresh", "/new", "", "🆕 已开始新对话。"),
        ("detail", "/verbose", "", "📝 已切换详细输出模式。"),
        ("thinkmore", "/reasoning", "", "🧠 已切换推理过程显示。"),
        ("usageinfo", "/usage", "", "即将显示用量统计。"),
        ("compact", "/compress", "", "📦 上下文已压缩。"),
        ("halt", "/stop", "", "⏹ 已停止智能体任务。"),
        ("speed", "/fast", "off", "⚡ 已为当前会话关闭优先处理模式。"),
    ];
    let mut config = GatewayConfig::default();
    for (name, target, _, _) in cases {
        config.quick_commands.insert(
            name.to_owned(),
            QuickCommandConfig {
                kind: "alias".to_owned(),
                target: Some(target.to_owned()),
                ..Default::default()
            },
        );
    }
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let gateway = Gateway::with_defaults(sessions, config);
    let messages = Arc::new(Mutex::new(Vec::new()));
    gateway
        .register_adapter(
            "test",
            Arc::new(TestAdapter {
                messages: messages.clone(),
            }),
        )
        .await;

    for (index, (name, _, arguments, expected)) in cases.into_iter().enumerate() {
        let command = format!("/{name} {arguments}");
        let command = command.trim_end();
        let incoming = test_incoming(command);
        let outcome = gateway
            .execute_slash_command(
                &incoming,
                "fixture-session",
                command,
                handle_command(command),
                None,
                None,
            )
            .await
            .unwrap();
        assert!(matches!(outcome, SlashCommandOutcome::Handled), "{command}");
        let messages = messages.lock().unwrap();
        assert_eq!(messages.len(), index + 1, "{command}");
        assert_eq!(messages[index].0, incoming.chat_id, "{command}");
        assert_eq!(messages[index].1, expected, "{command}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn quick_exec_reports_stdout_stderr_and_empty_output() {
    let cases = [
        (
            "report",
            r"printf 'report ready\n'; printf 'a secondary note\n' >&2",
            "report ready",
        ),
        (
            "unavailable",
            r"printf 'the report is unavailable\n' >&2; exit 1",
            "the report is unavailable",
        ),
        ("empty_report", "exit 0", "快捷命令已执行完成，无输出。"),
    ];
    let mut config = GatewayConfig::default();
    for (name, command, _) in cases {
        config.quick_commands.insert(
            name.into(),
            QuickCommandConfig {
                kind: "exec".into(),
                command: Some(command.into()),
                timeout_secs: Some(5),
                ..QuickCommandConfig::default()
            },
        );
    }
    let mut dm_manager = DmManager::with_pair_behavior();
    dm_manager.authorize_user("user1");
    let gateway = Gateway::new(
        Arc::new(SessionManager::new(SessionConfig::default())),
        dm_manager,
        config,
    );
    let sends = Arc::new(Mutex::new(Vec::new()));
    gateway
        .register_adapter(
            "test",
            Arc::new(TestAdapter {
                messages: sends.clone(),
            }),
        )
        .await;
    for (name, _, expected) in cases {
        gateway
            .route_message(&test_incoming(format!("/{name}")))
            .await
            .unwrap();
        let mut sends = sends.lock().unwrap();
        assert_eq!(sends.pop(), Some(("chat1".into(), expected.into())));
        assert!(sends.is_empty(), "{name}");
    }
}

#[tokio::test]
async fn quick_command_explains_unsupported_configured_types() {
    let mut config = GatewayConfig::default();
    config.quick_commands.insert(
        "report".into(),
        QuickCommandConfig {
            kind: " schedule ".into(),
            ..QuickCommandConfig::default()
        },
    );
    let gateway = Gateway::with_defaults(
        Arc::new(SessionManager::new(SessionConfig::default())),
        config,
    );
    assert_eq!(
        gateway
            .resolve_quick_command("/report")
            .await
            .unwrap()
            .as_deref(),
        Some("快捷命令 `report` 的类型 `schedule` 不受支持。")
    );
    assert!(gateway
        .resolve_quick_command("/missing")
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn slash_dispatch_drafts_learning_proposals_and_replies_with_insights() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = GatewayConfig {
        skills_home: Some(temp.path().to_path_buf()),
        ..GatewayConfig::default()
    };
    let gateway =
        Gateway::with_defaults(Arc::new(SessionManager::new(SessionConfig::default())), cfg);
    let messages = Arc::new(Mutex::new(Vec::new()));
    gateway
        .register_adapter(
            "test",
            Arc::new(TestAdapter {
                messages: messages.clone(),
            }),
        )
        .await;

    let lesson = "Keep completed tasks in the notes.";
    let command = format!("/learn {lesson}");
    let result = handle_command(&command);
    assert!(matches!(
        result,
        GatewayCommandResult::Learn(crate::commands::LearnAction::Draft { .. })
    ));
    let outcome = gateway
        .execute_slash_command(
            &test_incoming(&command),
            "fixture-session",
            &command,
            result,
            None,
            None,
        )
        .await
        .unwrap();
    assert!(matches!(outcome, SlashCommandOutcome::Handled));
    {
        let sent = messages.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].1.contains("待审阅技能提案"));
        assert!(sent[0].1.contains(lesson));
        assert!(sent[0].1.contains("/learn approve"));
    }
    messages.lock().unwrap().clear();

    let command = "/insights";
    let outcome = gateway
        .execute_slash_command(
            &test_incoming(command),
            "fixture-session",
            command,
            handle_command(command),
            None,
            None,
        )
        .await
        .unwrap();
    assert!(matches!(outcome, SlashCommandOutcome::Handled));
    assert_eq!(
        *messages.lock().unwrap(),
        [("chat1".to_owned(), "📌 对话洞察将在此处显示。".to_owned(),)]
    );
}

#[tokio::test]
async fn smart_routing_keeps_an_explicit_session_model_and_uses_defaults_for_new_sessions() {
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let gateway = Gateway::new(
        sessions.clone(),
        DmManager::with_ignore_behavior(),
        GatewayConfig {
            model: Some("fixture:configured-model".into()),
            ..GatewayConfig::default()
        },
    );
    assert!(Arc::ptr_eq(gateway.session_manager(), &sessions));
    assert_eq!(
        gateway.config().model.as_deref(),
        Some("fixture:configured-model")
    );
    assert_eq!(
        gateway.load_smart_model_routing("quick summary").as_deref(),
        Some("fixture:configured-model")
    );
    assert!(gateway.load_smart_model_routing("hello").is_none());

    let session = sessions.compose_session_key("test", "second-chat", "user1");
    gateway
        .maybe_apply_smart_model_routing(&session, "hello")
        .await;
    assert!(gateway.runtime_state.read().await.get(&session).is_none());
    *gateway.default_model.write().await = None;
    gateway
        .maybe_apply_smart_model_routing(&session, "analyze the fixture")
        .await;
    assert_eq!(
        gateway.runtime_state.read().await[&session]
            .model
            .as_deref(),
        Some("fixture:configured-model")
    );

    gateway
        .merge_request_runtime_overrides(
            "test",
            "second-chat",
            "user1",
            Some("fixture:explicit-model".into()),
            None,
            None,
        )
        .await;
    *gateway.default_model.write().await = Some("fixture:new-default".into());
    gateway
        .maybe_apply_smart_model_routing(&session, "refactor the fixture")
        .await;
    assert_eq!(
        gateway.runtime_state.read().await[&session]
            .model
            .as_deref(),
        Some("fixture:explicit-model")
    );
    let new_session = sessions.compose_session_key("test", "third-chat", "user1");
    gateway
        .maybe_apply_smart_model_routing(&new_session, "refactor the fixture")
        .await;
    assert_eq!(
        gateway.runtime_state.read().await[&new_session]
            .model
            .as_deref(),
        Some("fixture:new-default")
    );
}

#[tokio::test]
async fn background_start_does_not_leave_a_running_task_on_error() {
    let messages = Arc::new(Mutex::new(Vec::new()));
    let mut dm_manager = DmManager::with_pair_behavior();
    dm_manager.authorize_user("user1");
    let gateway = Gateway::new(
        Arc::new(SessionManager::new(SessionConfig::default())),
        dm_manager,
        GatewayConfig::default(),
    );
    gateway
        .register_adapter(
            "test",
            Arc::new(TestAdapter {
                messages: messages.clone(),
            }),
        )
        .await;
    let input = test_incoming("/background prepare timetable");

    let error = gateway.route_message(&input).await.unwrap_err();
    assert!(
        matches!(error, GatewayError::Platform(message) if message == "No message handler configured")
    );
    assert!(gateway.background_tasks.list_tasks().is_empty());
    assert!(messages.lock().unwrap().is_empty());

    gateway
        .set_message_handler(Arc::new(|_| {
            Box::pin(async { Ok("fixture result".into()) })
        }))
        .await;
    gateway
        .register_adapter(
            "test",
            Arc::new(FailingSendAdapter {
                messages: messages.clone(),
                error: "fixture acknowledgement failed",
            }),
        )
        .await;
    let error = gateway.route_message(&input).await.unwrap_err();
    assert!(error.to_string().contains("fixture acknowledgement failed"));
    let tasks = gateway.background_tasks.list_tasks();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].1, TaskStatus::Cancelled);
    assert_eq!(tasks[0].2, "prepare timetable");
    assert!(!messages.lock().unwrap().is_empty());
}

#[tokio::test]
async fn gateway_prompt_and_media_hints_avoid_inserting_empty_context() {
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let gateway = Gateway::new(
        sessions,
        DmManager::with_ignore_behavior(),
        GatewayConfig::default(),
    );
    let root = tempfile::tempdir().unwrap();
    let prompt = root.path().join("ephemeral.txt");
    assert!(gateway.load_ephemeral_system_prompt(&prompt).is_none());
    std::fs::write(&prompt, "  \n").unwrap();
    assert!(gateway.load_ephemeral_system_prompt(&prompt).is_none());
    std::fs::write(&prompt, "  Fixture prompt\n").unwrap();
    assert_eq!(
        gateway.load_ephemeral_system_prompt(&prompt).as_deref(),
        Some("Fixture prompt")
    );
    assert_eq!(
        gateway.enrich_message_with_vision("plain text"),
        "plain text"
    );
    assert_eq!(
        gateway.enrich_message_with_vision("See https://example.invalid/chart.png"),
        "[vision_candidate]\nSee https://example.invalid/chart.png"
    );
    assert_eq!(
        gateway.enrich_message_with_transcription("plain text"),
        "plain text"
    );
    assert_eq!(
        gateway.enrich_message_with_transcription("See recording.m4a"),
        "[transcription_candidate]\nSee recording.m4a"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn process_watcher_delivers_lines_and_surfaces_absent_or_invalid_stdout() {
    use std::process::Stdio;

    let gateway = Gateway::new(
        Arc::new(SessionManager::new(SessionConfig::default())),
        DmManager::with_ignore_behavior(),
        GatewayConfig::default(),
    );
    let lines = Arc::new(Mutex::new(Vec::new()));
    let captured = lines.clone();
    let on_output: Arc<dyn Fn(String) + Send + Sync> =
        Arc::new(move |line| captured.lock().unwrap().push(line));

    for (script, stdout) in [
        (r"printf 'first\nsecond'", Stdio::piped()),
        ("exit 0", Stdio::null()),
        (r"printf '\377\n'", Stdio::piped()),
    ] {
        let child = tokio::process::Command::new("/bin/sh")
            .env_clear()
            .args(["-c", script])
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            gateway.run_process_watcher(child, on_output.clone()),
        )
        .await
        .expect("fixture process watcher timed out");
        match script {
            "exit 0" => assert!(matches!(
                result,
                Err(GatewayError::Platform(reason)) if reason == "Process has no stdout"
            )),
            r"printf '\377\n'" => assert!(matches!(
                result,
                Err(GatewayError::Platform(reason)) if reason.starts_with("Watcher read error")
            )),
            _ => result.unwrap(),
        }
    }
    assert_eq!(*lines.lock().unwrap(), ["first", "second"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn p1_2_direct_and_live_approve_deny_share_unified_semantics_and_scope_admins() {
    use hermes_tools::approval::ApprovalChoice;
    use hermes_tools::gateway_approval::{
        self, ApprovalAuthority, GatewayApprovalBinding, InteractiveApprovalRegistration,
    };

    let messages = Arc::new(Mutex::new(Vec::new()));
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_ignore_behavior();
    for user in ["requester", "dm_admin", "group_admin", "other_member"] {
        dm.authorize_user_for_platform("telegram", user);
    }
    let gateway = Arc::new(Gateway::new(sessions.clone(), dm, GatewayConfig::default()));
    gateway
        .register_adapter(
            "telegram",
            Arc::new(TestAdapter {
                messages: messages.clone(),
            }),
        )
        .await;

    let mut policy = PlatformAccessPolicy {
        group_mode: GroupAccessMode::Open,
        ..Default::default()
    };
    policy.dm_slash_admin_users.insert("dm_admin".to_string());
    policy
        .group_slash_admin_users
        .insert("group_admin".to_string());
    gateway
        .set_platform_access_policies(HashMap::from([("telegram".to_string(), policy)]))
        .await;

    // 1. Direct `handle_command("/approve all always")` + `execute_slash_command` resolves
    //    multiple pending blocking approvals with Always (no legacy "Only one-time approval" error).
    let direct_session = sessions.compose_session_key("telegram", "p1-2-direct", "requester");
    gateway_approval::clear(&direct_session);
    let admission = sessions
        .admit_session("telegram", "p1-2-direct", "requester", None)
        .await
        .expect("admit session");
    gateway_approval::register_interactive_notifier(
        direct_session.clone(),
        InteractiveApprovalRegistration {
            authority: ApprovalAuthority::for_requester("requester"),
            notify: Arc::new(|prompt| {
                Box::pin(async move {
                    gateway_approval::set_deny_only(&prompt.session_key, &prompt.request_id, false);
                    true
                })
            }),
            timeout: Duration::from_secs(5),
            allow_session: true,
            allow_permanent: true,
            smart_denied: false,
        },
    );
    let b1 = GatewayApprovalBinding {
        session_key: direct_session.clone(),
        user_id: "requester".into(),
        generation: admission.generation.clone(),
        notify: gateway_approval::notify_with(|_| async { false }),
    };
    let b2 = b1.clone();
    let t1 = tokio::spawn(async move {
        gateway_approval::authorise(
            &b1,
            "echo p1-2-direct-1",
            &serde_json::json!({"command": "echo p1-2-direct-1"}),
        )
        .await
    });
    let t2 = tokio::spawn(async move {
        gateway_approval::authorise(
            &b2,
            "echo p1-2-direct-2",
            &serde_json::json!({"command": "echo p1-2-direct-2"}),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while gateway_approval::pending_count(&direct_session) < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("two pending approvals registered");

    let parsed = handle_command("/approve all always");
    assert!(matches!(
        parsed,
        GatewayCommandResult::ResolveCommandApproval {
            choice: ApprovalChoice::Always,
            resolve_all: true,
            reason: None,
        }
    ));
    let incoming_direct = IncomingMessage {
        platform: "telegram".into(),
        chat_id: "p1-2-direct".into(),
        user_id: "requester".into(),
        text: "/approve all always".into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    };
    let outcome = gateway
        .execute_slash_command(
            &incoming_direct,
            &direct_session,
            "/approve all always",
            parsed,
            None,
            Some(admission.generation.clone()),
        )
        .await
        .expect("direct execute_slash_command");
    assert!(matches!(outcome, SlashCommandOutcome::Handled));
    assert_eq!(t1.await.expect("join t1"), Ok(()));
    assert_eq!(t2.await.expect("join t2"), Ok(()));
    let direct_reply = messages
        .lock()
        .unwrap()
        .last()
        .map(|(_, text)| text.clone())
        .unwrap_or_default();
    assert!(
        direct_reply.contains("已永久批准 2 条待审批命令"),
        "expected unified always confirmation, got: {direct_reply}"
    );
    assert!(
        !direct_reply.contains("仅支持单次批准"),
        "legacy divergence must be removed: {direct_reply}"
    );

    // 2. Direct `/deny all too risky to run` denies pending request and relays reason.
    let b3 = GatewayApprovalBinding {
        session_key: direct_session.clone(),
        user_id: "requester".into(),
        generation: admission.generation.clone(),
        notify: gateway_approval::notify_with(|_| async { false }),
    };
    let t3 = tokio::spawn(async move {
        gateway_approval::authorise(
            &b3,
            "rm -rf /tmp/p1-2-deny",
            &serde_json::json!({"command": "rm -rf /tmp/p1-2-deny"}),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while !gateway_approval::has_pending(&direct_session) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("pending deny registered");
    let deny_parsed = handle_command("/deny all too risky to run");
    let incoming_deny = IncomingMessage {
        text: "/deny all too risky to run".into(),
        ..incoming_direct.clone()
    };
    let outcome = gateway
        .execute_slash_command(
            &incoming_deny,
            &direct_session,
            "/deny all too risky to run",
            deny_parsed,
            None,
            Some(admission.generation.clone()),
        )
        .await
        .expect("direct deny");
    assert!(matches!(outcome, SlashCommandOutcome::Handled));
    let err = t3.await.expect("join t3").unwrap_err();
    assert!(
        err.contains("too risky to run"),
        "deny reason must reach blocked tool call: {err}"
    );
    assert_eq!(
        gateway_approval::last_deny_reason(&direct_session).as_deref(),
        Some("too risky to run")
    );
    gateway_approval::unregister_interactive_notifier(&direct_session);
    gateway_approval::clear(&direct_session);

    // 3. Direct non-blocking `/approve session` returns ApproveAndRetry with Session choice.
    let nb_session = sessions.compose_session_key("telegram", "p1-2-nb", "requester");
    gateway_approval::clear(&nb_session);
    let nb_admission = sessions
        .admit_session("telegram", "p1-2-nb", "requester", None)
        .await
        .expect("admit nb");
    let nb_binding = GatewayApprovalBinding {
        session_key: nb_session.clone(),
        user_id: "requester".into(),
        generation: nb_admission.generation.clone(),
        notify: gateway_approval::notify_with(|_| async { true }),
    };
    let _ = gateway_approval::authorise(
        &nb_binding,
        "git reset --hard HEAD~1",
        &serde_json::json!({"command": "git reset --hard HEAD~1"}),
    )
    .await;
    let nb_incoming = IncomingMessage {
        platform: "telegram".into(),
        chat_id: "p1-2-nb".into(),
        user_id: "requester".into(),
        text: "/approve session".into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    };
    let nb_outcome = gateway
        .execute_slash_command(
            &nb_incoming,
            &nb_session,
            "/approve session",
            handle_command("/approve session"),
            None,
            Some(nb_admission.generation.clone()),
        )
        .await
        .expect("direct non-blocking session approve");
    assert!(matches!(
        nb_outcome,
        SlashCommandOutcome::ApproveAndRetry {
            choice: ApprovalChoice::Session,
            ..
        }
    ));
    gateway_approval::clear(&nb_session);

    // 4. Live route_message respects scope-separated group_slash_admin_users vs dm_slash_admin_users
    //    and approvers_only policy.
    let group_session = sessions.compose_session_key("telegram", "-100777", "requester");
    gateway_approval::clear(&group_session);
    let grp_admission = sessions
        .admit_session("telegram", "-100777", "requester", None)
        .await
        .expect("admit group");
    gateway_approval::register_interactive_notifier(
        group_session.clone(),
        InteractiveApprovalRegistration {
            authority: ApprovalAuthority {
                requester_id: "requester".into(),
                chat_type: "group".into(),
                approvers: vec![],
                approvers_only: true,
                admin_user_ids: vec![],
                slash_policy_enabled: true,
                user_allowed_commands: vec![],
                ..Default::default()
            },
            notify: Arc::new(|prompt| {
                Box::pin(async move {
                    gateway_approval::set_deny_only(&prompt.session_key, &prompt.request_id, false);
                    true
                })
            }),
            timeout: Duration::from_secs(5),
            allow_session: true,
            allow_permanent: true,
            smart_denied: false,
        },
    );
    let grp_binding = GatewayApprovalBinding {
        session_key: group_session.clone(),
        user_id: "requester".into(),
        generation: grp_admission.generation.clone(),
        notify: gateway_approval::notify_with(|_| async { false }),
    };
    let grp_task = tokio::spawn(async move {
        gateway_approval::authorise(
            &grp_binding,
            "rm -rf /tmp/p1-2-group",
            &serde_json::json!({"command": "rm -rf /tmp/p1-2-group"}),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while !gateway_approval::has_pending(&group_session) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("group pending registered");

    // DM-only admin must be refused in group chat.
    gateway
        .route_message(&IncomingMessage {
            platform: "telegram".into(),
            chat_id: "-100777".into(),
            user_id: "dm_admin".into(),
            text: "/approve all session".into(),
            message_id: None,
            thread_id: None,
            is_dm: false,
        })
        .await
        .expect("dm_admin group approve routed");
    assert!(
        gateway_approval::has_pending(&group_session),
        "DM-only admin must NOT approve in group scope"
    );

    // Group-scope admin succeeds via live route_message!
    // Use `session` scope so this test does not mutate global permanent approvals for `rm -rf`.
    gateway
        .route_message(&IncomingMessage {
            platform: "telegram".into(),
            chat_id: "-100777".into(),
            user_id: "group_admin".into(),
            text: "/approve all session".into(),
            message_id: None,
            thread_id: None,
            is_dm: false,
        })
        .await
        .expect("group_admin approve routed");
    assert_eq!(grp_task.await.expect("join grp"), Ok(()));

    gateway_approval::unregister_interactive_notifier(&group_session);
    gateway_approval::clear(&group_session);
}

#[derive(Default)]
struct MidturnBusyProbeControl {
    interrupts: Mutex<Vec<String>>,
    steers: Mutex<Vec<String>>,
    leftover_steer: Mutex<Option<String>>,
    subagents_active: std::sync::atomic::AtomicBool,
    compressing: std::sync::atomic::AtomicBool,
}

impl ActiveSessionControl for MidturnBusyProbeControl {
    fn interrupt(&self, message: &str) {
        self.interrupts.lock().unwrap().push(message.to_string());
    }

    fn redirect(&self, message: &str) -> Option<String> {
        self.interrupts.lock().unwrap().push(message.to_string());
        self.leftover_steer.lock().unwrap().take()
    }

    fn steer(&self, message: &str) -> bool {
        self.steers.lock().unwrap().push(message.to_string());
        *self.leftover_steer.lock().unwrap() = Some(message.to_string());
        true
    }

    fn take_steer(&self) -> Option<String> {
        self.leftover_steer.lock().unwrap().take()
    }

    fn has_active_subagents(&self) -> bool {
        self.subagents_active
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    fn is_compressing(&self) -> bool {
        self.compressing.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn midturn_busy_policy_dispatch_reject_and_interrupt_parity() {
    use crate::commands::{command_busy_policy, CommandBusyPolicy};
    use hermes_tools::gateway_approval::{
        self, ApprovalAuthority, GatewayApprovalBinding, InteractiveApprovalRegistration,
    };

    // Policy table sanity checks matching official `hermes_cli/commands.py`
    for cmd in [
        "/status", "/context", "/ctx", "/yolo", "/approve", "/deny", "/steer", "/s", "/queue",
        "/q", "/busy", "/help", "/verbose", "/mute", "/version",
    ] {
        assert_eq!(
            command_busy_policy(Some(cmd)),
            Some(CommandBusyPolicy::Dispatch),
            "{cmd} should be Dispatch"
        );
    }
    for cmd in ["/stop", "/cancel", "/new", "/reset"] {
        assert_eq!(
            command_busy_policy(Some(cmd)),
            Some(CommandBusyPolicy::InterruptThenDispatch),
            "{cmd} should be InterruptThenDispatch"
        );
    }
    for cmd in [
        "/model",
        "/retry",
        "/compress",
        "/compact",
        "/clear",
        "/undo",
        "/resume",
        "/title",
        "/branch",
        "/fork",
        "/fast",
        "/reasoning",
        "/personality",
        "/tools",
        "/skills",
        "/learn",
        "/usage",
        "/whoami",
    ] {
        assert_eq!(
            command_busy_policy(Some(cmd)),
            Some(CommandBusyPolicy::Reject),
            "{cmd} should be Reject"
        );
    }

    let messages = Arc::new(Mutex::new(Vec::new()));
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_ignore_behavior();
    dm.authorize_user_for_platform("telegram", "alice");
    dm.authorize_user_for_platform("telegram", "non_admin");
    let gateway = Arc::new(Gateway::new(sessions.clone(), dm, GatewayConfig::default()));
    gateway
        .register_adapter(
            "telegram",
            Arc::new(TestAdapter {
                messages: messages.clone(),
            }),
        )
        .await;

    // Configure slash admin policy so non_admin tests pre-gate `/status` and `/context`.
    let mut policy = PlatformAccessPolicy {
        group_mode: GroupAccessMode::Open,
        ..Default::default()
    };
    policy.dm_slash_admin_users.insert("alice".to_string());
    gateway
        .set_platform_access_policies(HashMap::from([("telegram".to_string(), policy)]))
        .await;

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let control = Arc::new(MidturnBusyProbeControl::default());

    let entered_h = entered.clone();
    let release_h = release.clone();
    let control_h = control.clone();
    gateway
        .set_message_handler_with_context(Arc::new(move |_msgs, ctx| {
            let entered_h = entered_h.clone();
            let release_h = release_h.clone();
            let control_h = control_h.clone();
            Box::pin(async move {
                if let Some(reg) = ctx.busy_control {
                    let _ = reg.attach(control_h).await;
                }
                entered_h.notify_one();
                release_h.notified().await;
                Ok("long turn done".to_string())
            })
        }))
        .await;

    let mk = |user: &str, text: &str| IncomingMessage {
        platform: "telegram".into(),
        chat_id: "midturn-chat".into(),
        user_id: user.into(),
        text: text.into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    };

    let gw_turn = gateway.clone();
    let turn_handle =
        tokio::spawn(async move { gw_turn.route_message(&mk("alice", "start work")).await });
    entered.notified().await;

    let session_key = sessions.compose_session_key("telegram", "midturn-chat", "alice");

    // 1. Mid-turn Dispatch commands: /status, /context (even non-admin pre-gate), /yolo, /approve
    gateway
        .route_message(&mk("non_admin", "/status"))
        .await
        .unwrap();
    gateway
        .route_message(&mk("non_admin", "/context"))
        .await
        .unwrap();
    gateway.route_message(&mk("alice", "/yolo")).await.unwrap();

    // Non-admin blocked from /yolo while /status and /context succeeded
    gateway
        .route_message(&mk("non_admin", "/yolo"))
        .await
        .unwrap();
    {
        let sent = messages.lock().unwrap();
        assert!(sent
            .iter()
            .any(|(_, t)| t.contains("Status") || t.contains("midturn-chat")));
        assert!(sent.iter().any(|(_, t)| t.contains("上下文状态")));
        assert!(sent
            .iter()
            .any(|(_, t)| t.contains("YOLO") || t.contains("yolo")));
        assert!(sent.iter().any(|(_, t)| t.contains("无权执行 /yolo")));
    }

    // Mid-turn /approve dispatches and resolves a pending blocking approval
    gateway_approval::clear(&session_key);
    let adm = sessions
        .admit_session("telegram", "midturn-chat", "alice", None)
        .await
        .unwrap();
    gateway_approval::register_interactive_notifier(
        session_key.clone(),
        InteractiveApprovalRegistration {
            authority: ApprovalAuthority::for_requester("alice"),
            notify: Arc::new(|prompt| {
                Box::pin(async move {
                    gateway_approval::set_deny_only(&prompt.session_key, &prompt.request_id, false);
                    true
                })
            }),
            timeout: Duration::from_secs(5),
            allow_session: true,
            allow_permanent: true,
            smart_denied: false,
        },
    );
    let binding = GatewayApprovalBinding {
        session_key: session_key.clone(),
        user_id: "alice".into(),
        generation: adm.generation.clone(),
        notify: gateway_approval::notify_with(|_| async { false }),
    };
    let approve_task = tokio::spawn(async move {
        gateway_approval::authorise(
            &binding,
            "echo midturn",
            &serde_json::json!({"command": "echo midturn"}),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while !gateway_approval::has_pending(&session_key) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    gateway
        .route_message(&mk("alice", "/approve"))
        .await
        .unwrap();
    assert_eq!(approve_task.await.unwrap(), Ok(()));
    gateway_approval::unregister_interactive_notifier(&session_key);
    gateway_approval::clear(&session_key);

    // 2. Mid-turn Reject commands: /model, /retry, /compress, /clear -> Chinese busy reply,
    //    NO interrupt, NO queue entry.
    messages.lock().unwrap().clear();
    for (cmd, expected_slash) in [
        ("/model gpt-5", "/model"),
        ("/retry", "/retry"),
        ("/compress", "/compress"),
        ("/clear", "/clear"),
    ] {
        gateway.route_message(&mk("alice", cmd)).await.unwrap();
        let last = messages
            .lock()
            .unwrap()
            .last()
            .map(|(_, t)| t.clone())
            .unwrap_or_default();
        assert_eq!(
            last,
            format!("正在处理中，{expected_slash} 请等本轮结束后再发（可用 /stop 中断）"),
            "cmd={cmd}"
        );
    }
    assert!(
        control.interrupts.lock().unwrap().is_empty(),
        "rejected commands must NOT interrupt active turn"
    );
    assert_eq!(
        gateway.busy_sessions.read().await.pending_len(&session_key),
        0,
        "rejected commands must NOT enqueue as pending text"
    );

    // 3. Mid-turn InterruptThenDispatch: /new interrupts active turn & drops queued items!
    gateway
        .route_message(&mk("alice", "/queue drop me on new"))
        .await
        .unwrap();
    assert_eq!(
        gateway.busy_sessions.read().await.pending_len(&session_key),
        1
    );
    gateway.route_message(&mk("alice", "/new")).await.unwrap();
    assert!(
        !control.interrupts.lock().unwrap().is_empty(),
        "/new must interrupt active turn first"
    );
    assert_eq!(
        gateway.busy_sessions.read().await.pending_len(&session_key),
        0,
        "/new must drop pending queued input"
    );

    release.notify_one();
    turn_handle.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn midturn_steer_queue_fifo_and_busy_modes_parity() {
    let messages = Arc::new(Mutex::new(Vec::new()));
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_ignore_behavior();
    dm.authorize_user_for_platform("telegram", "alice");
    let mut cfg = GatewayConfig::default();
    cfg.telegram_followup_grace_secs = Some(0.0);
    cfg.display.busy_input_mode = Some("queue".into());
    let gateway = Arc::new(Gateway::new(sessions.clone(), dm, cfg));
    gateway
        .register_adapter(
            "telegram",
            Arc::new(TestAdapter {
                messages: messages.clone(),
            }),
        )
        .await;

    let executed = Arc::new(Mutex::new(Vec::<String>::new()));
    let first_entered = Arc::new(tokio::sync::Notify::new());
    let first_release = Arc::new(tokio::sync::Notify::new());
    let control = Arc::new(MidturnBusyProbeControl::default());

    let executed_h = executed.clone();
    let entered_h = first_entered.clone();
    let release_h = first_release.clone();
    let control_h = control.clone();
    gateway
        .set_message_handler_with_context(Arc::new(move |msgs, ctx| {
            let executed_h = executed_h.clone();
            let entered_h = entered_h.clone();
            let release_h = release_h.clone();
            let control_h = control_h.clone();
            Box::pin(async move {
                let text = msgs
                    .iter()
                    .rev()
                    .find(|m| m.role == MessageRole::User)
                    .and_then(|m| m.content.clone())
                    .unwrap_or_default();
                executed_h.lock().unwrap().push(text.clone());
                if text == "long task" {
                    if let Some(reg) = ctx.busy_control {
                        let _ = reg.attach(control_h).await;
                    }
                    entered_h.notify_one();
                    release_h.notified().await;
                }
                Ok(format!("done:{text}"))
            })
        }))
        .await;

    let mk = |text: &str| IncomingMessage {
        platform: "telegram".into(),
        chat_id: "steer-queue-chat".into(),
        user_id: "alice".into(),
        text: text.into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    };

    // 1. Idle /steer returns Chinese hint; idle /queue runs immediately as a normal turn!
    gateway
        .route_message(&mk("/steer idle check"))
        .await
        .unwrap();
    assert!(messages
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .1
        .contains("当前没有正在进行的任务"));

    gateway
        .route_message(&mk("/queue idle task"))
        .await
        .unwrap();
    assert_eq!(executed.lock().unwrap().as_slice(), ["idle task"]);

    // 2. Start long turn, test /steer injection + /queue FIFO + list/edit/move/rm + undelivered steer rollover!
    executed.lock().unwrap().clear();
    messages.lock().unwrap().clear();
    let gw_turn = gateway.clone();
    let turn_handle = tokio::spawn(async move { gw_turn.route_message(&mk("long task")).await });
    first_entered.notified().await;

    // /steer injects mid-turn without interrupting
    gateway
        .route_message(&mk("/steer focus on errors"))
        .await
        .unwrap();
    assert_eq!(
        control.steers.lock().unwrap().as_slice(),
        ["focus on errors"]
    );
    assert!(control.interrupts.lock().unwrap().is_empty());

    // /queue enqueues FIFO items, then edit/move/rm/list mutate them
    gateway.route_message(&mk("/queue task A")).await.unwrap();
    gateway.route_message(&mk("/queue task B")).await.unwrap();
    gateway.route_message(&mk("/queue task C")).await.unwrap();
    gateway
        .route_message(&mk("/queue edit 2 task B edited"))
        .await
        .unwrap();
    gateway.route_message(&mk("/queue move 3 1")).await.unwrap(); // order: C, A, B edited
    gateway.route_message(&mk("/queue rm 2")).await.unwrap(); // removes A -> order: C, B edited
    gateway.route_message(&mk("/queue list")).await.unwrap();
    {
        let last = messages.lock().unwrap().last().unwrap().1.clone();
        assert!(
            last.contains("1. task C") && last.contains("2. task B edited"),
            "got: {last}"
        );
    }

    // Release long turn: undelivered steer rolls over FIRST, then FIFO queue C, then B edited!
    first_release.notify_one();
    turn_handle.await.unwrap().unwrap();
    assert_eq!(
        executed.lock().unwrap().as_slice(),
        ["long task", "focus on errors", "task C", "task B edited"]
    );
}

#[test]
fn busy_coordinator_telegram_grace_and_subagent_compression_demotion() {
    use std::time::Instant;

    let mut coord =
        BusySessionCoordinator::default().with_telegram_followup_grace(Duration::from_secs(3));
    let src = SessionSource::new("telegram", "777", "dm").with_user("u1");
    let key = crate::session_control::build_session_key(&src);
    let control = Arc::new(MidturnBusyProbeControl::default());
    let t0 = Instant::now();
    coord.mark_active_at(&key, Some(control.clone()), t0);

    // 1. Within Telegram 3s grace window: Interrupt demotes to Queue (no interrupt!).
    let within_grace = coord.handle_busy_message_at(
        &key,
        MessageEvent::text("wait add this too", src.clone()),
        BusyInputMode::Interrupt,
        t0 + Duration::from_secs(2),
    );
    assert!(within_grace.queued && !within_grace.interrupted);
    assert!(control.interrupts.lock().unwrap().is_empty());

    // 2. Past 3s grace, WITH active subagents: Interrupt demotes to Queue.
    control
        .subagents_active
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let during_subagent = coord.handle_busy_message_at(
        &key,
        MessageEvent::text("while subagent runs", src.clone()),
        BusyInputMode::Interrupt,
        t0 + Duration::from_secs(5),
    );
    assert!(during_subagent.queued && !during_subagent.interrupted);
    control
        .subagents_active
        .store(false, std::sync::atomic::Ordering::SeqCst);

    // 3. Past 3s grace, WITH active compression: Interrupt demotes to Queue.
    control
        .compressing
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let during_compress = coord.handle_busy_message_at(
        &key,
        MessageEvent::text("while compressing", src.clone()),
        BusyInputMode::Interrupt,
        t0 + Duration::from_secs(6),
    );
    assert!(during_compress.queued && !during_compress.interrupted);
    control
        .compressing
        .store(false, std::sync::atomic::Ordering::SeqCst);

    // 4. Past 3s grace, no subagents/compression: Interrupt fires normally!
    let after_grace = coord.handle_busy_message_at(
        &key,
        MessageEvent::text("now interrupt", src.clone()),
        BusyInputMode::Interrupt,
        t0 + Duration::from_secs(7),
    );
    assert!(after_grace.interrupted);
    assert_eq!(
        control.interrupts.lock().unwrap().as_slice(),
        ["now interrupt"]
    );
}

#[tokio::test]
async fn status_reflects_session_busy_override_and_whoami_reflects_scope_slash_admins() {
    let messages = Arc::new(Mutex::new(Vec::new()));
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_ignore_behavior();
    dm.authorize_user_for_platform("telegram", "dm_admin");
    dm.authorize_user_for_platform("telegram", "group_admin");
    dm.authorize_user_for_platform("telegram", "member");
    let gateway = Arc::new(Gateway::new(sessions, dm, GatewayConfig::default()));
    gateway
        .register_adapter(
            "telegram",
            Arc::new(TestAdapter {
                messages: messages.clone(),
            }),
        )
        .await;

    let mut policy = PlatformAccessPolicy {
        group_mode: GroupAccessMode::Open,
        ..Default::default()
    };
    policy.dm_slash_admin_users.insert("dm_admin".to_string());
    policy
        .group_slash_admin_users
        .insert("group_admin".to_string());
    gateway
        .set_platform_access_policies(HashMap::from([("telegram".to_string(), policy)]))
        .await;

    // 1. /status reflects runtime /busy override for the session (P2-F3).
    let dm_msg = |user: &str, text: &str| IncomingMessage {
        platform: "telegram".into(),
        chat_id: "dm-status-chat".into(),
        user_id: user.into(),
        text: text.into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    };
    gateway
        .route_message(&dm_msg("dm_admin", "/busy steer"))
        .await
        .expect("/busy steer");
    gateway
        .route_message(&dm_msg("dm_admin", "/status"))
        .await
        .expect("/status");
    let last_status = messages
        .lock()
        .unwrap()
        .last()
        .expect("status reply")
        .1
        .clone();
    assert!(
        last_status.contains("忙碌输入模式：steer"),
        "expected /status to display runtime /busy override `steer`, got: {last_status}"
    );

    // 2. /whoami reflects scope-specific dm_slash_admin_users vs group_slash_admin_users (P2-F6).
    let grp_msg = |user: &str, text: &str| IncomingMessage {
        platform: "telegram".into(),
        chat_id: "-100998".into(),
        user_id: user.into(),
        text: text.into(),
        message_id: None,
        thread_id: None,
        is_dm: false,
    };
    gateway
        .route_message(&dm_msg("dm_admin", "/whoami"))
        .await
        .expect("dm_admin /whoami in DM");
    assert!(messages
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .1
        .contains("管理员 (admin)"));

    gateway
        .route_message(&grp_msg("dm_admin", "/whoami"))
        .await
        .expect("dm_admin /whoami in group");
    assert!(messages
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .1
        .contains("普通用户 (user)"));

    gateway
        .route_message(&grp_msg("group_admin", "/whoami"))
        .await
        .expect("group_admin /whoami in group");
    assert!(messages
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .1
        .contains("管理员 (admin)"));

    gateway
        .route_message(&dm_msg("group_admin", "/whoami"))
        .await
        .expect("group_admin /whoami in DM");
    assert!(messages
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .1
        .contains("普通用户 (user)"));

    gateway
        .route_message(&grp_msg("member", "/whoami"))
        .await
        .expect("member /whoami in group");
    assert!(messages
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .1
        .contains("普通用户 (user)"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn default_busy_mode_plain_message_steers_active_turn_and_never_sends_empty() {
    let messages = Arc::new(Mutex::new(Vec::new()));
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_ignore_behavior();
    dm.authorize_user_for_platform("telegram", "victor");
    // Unset `display.busy_input_mode` (None), matching Sydney production config.
    let cfg = GatewayConfig::default();
    assert_eq!(cfg.display.busy_input_mode, None);
    let gateway = Arc::new(Gateway::new(sessions.clone(), dm, cfg));
    gateway
        .register_adapter(
            "telegram",
            Arc::new(TestAdapter {
                messages: messages.clone(),
            }),
        )
        .await;

    let executed = Arc::new(Mutex::new(Vec::<String>::new()));
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let control = Arc::new(MidturnBusyProbeControl::default());

    let executed_h = executed.clone();
    let entered_h = entered.clone();
    let release_h = release.clone();
    let control_h = control.clone();
    gateway
        .set_message_handler_with_context(Arc::new(move |msgs, ctx| {
            let executed_h = executed_h.clone();
            let entered_h = entered_h.clone();
            let release_h = release_h.clone();
            let control_h = control_h.clone();
            Box::pin(async move {
                let text = msgs
                    .iter()
                    .rev()
                    .find(|m| m.role == MessageRole::User)
                    .and_then(|m| m.content.clone())
                    .unwrap_or_default();
                let is_first = {
                    let mut ex = executed_h.lock().unwrap();
                    ex.push(text.clone());
                    ex.len() == 1
                };
                if is_first {
                    if let Some(reg) = ctx.busy_control {
                        reg.attach(control_h.clone()).await;
                    }
                    entered_h.notify_one();
                    release_h.notified().await;
                    // Consume the injected steer just like AgentLoop::deliver_pending_steer.
                    let steered = control_h.take_steer().unwrap_or_default();
                    return Ok(format!("first-done(steered={steered})"));
                }
                Ok(format!("next-done:{text}"))
            })
        }))
        .await;

    let mk = |text: &str| IncomingMessage {
        platform: "telegram".into(),
        chat_id: "7001".into(),
        user_id: "victor".into(),
        text: text.into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    };

    let gw_turn = gateway.clone();
    let turn_handle =
        tokio::spawn(async move { gw_turn.route_message(&mk("run long task")).await });
    entered.notified().await;

    // 1. Plain mid-turn message with unset config MUST steer (NOT interrupt).
    gateway
        .route_message(&mk("改用 JSON 格式输出"))
        .await
        .expect("plain mid-turn message");
    assert_eq!(
        control.steers.lock().unwrap().as_slice(),
        ["改用 JSON 格式输出"],
        "plain mid-turn message must default to steer when busy_input_mode is unset"
    );
    assert!(
        control.interrupts.lock().unwrap().is_empty(),
        "plain mid-turn message must NOT interrupt active turn by default"
    );

    // 2. Explicit /steer and /queue also work mid-turn without interrupting.
    gateway
        .route_message(&mk("/steer 请加上时间戳"))
        .await
        .expect("explicit /steer");
    assert_eq!(
        control.steers.lock().unwrap().as_slice(),
        ["改用 JSON 格式输出", "请加上时间戳"]
    );
    gateway
        .route_message(&mk("/queue 下一轮总结日志"))
        .await
        .expect("explicit /queue");
    assert!(control.interrupts.lock().unwrap().is_empty());

    release.notify_one();
    turn_handle
        .await
        .unwrap()
        .expect("active turn + queued drain");

    // Verify queued task drained sequentially after turn 1.
    assert_eq!(
        executed.lock().unwrap().as_slice(),
        ["run long task", "下一轮总结日志"]
    );

    // Verify no interrupt notice, no SendFailed, and zero empty/whitespace sends.
    let sent = messages.lock().unwrap().clone();
    assert!(!sent.is_empty());
    assert!(
        sent.iter().all(|(_, text)| !text.trim().is_empty()),
        "gateway must never send empty/whitespace text: {sent:?}"
    );
    assert!(
        sent.iter()
            .any(|(_, text)| text.contains("已用你的最新消息引导正在运行的任务")),
        "expected Chinese steer ack in sent messages: {sent:?}"
    );
    assert!(
        !sent
            .iter()
            .any(|(_, text)| text.contains("正在根据你的最新消息中断")
                || text.contains("SendFailed")),
        "must not emit interrupt notice or SendFailed: {sent:?}"
    );
}

#[tokio::test]
async fn empty_reply_paths_never_call_adapter_send() {
    use crate::delivery::{DeliveryRouter, DeliveryTarget};

    for streaming_enabled in [false, true] {
        let messages = Arc::new(Mutex::new(Vec::new()));
        let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
        let mut dm = DmManager::with_ignore_behavior();
        dm.authorize_user_for_platform("telegram", "alice");
        let cfg = GatewayConfig {
            streaming_enabled,
            ..GatewayConfig::default()
        };
        let gateway = Arc::new(Gateway::new(sessions, dm, cfg));
        let adapter: Arc<dyn PlatformAdapter> = Arc::new(TestAdapter {
            messages: messages.clone(),
        });
        gateway.register_adapter("telegram", adapter.clone()).await;

        if streaming_enabled {
            gateway
                .set_streaming_handler_with_context(Arc::new(|_msgs, _ctx, _cb| {
                    Box::pin(async { Ok("   \n\t  ".to_string()) })
                }))
                .await;
        } else {
            gateway
                .set_message_handler_with_context(Arc::new(|_msgs, _ctx| {
                    Box::pin(async { Ok(String::new()) })
                }))
                .await;
        }

        let incoming = IncomingMessage {
            platform: "telegram".into(),
            chat_id: "8001".into(),
            user_id: "alice".into(),
            text: "ping".into(),
            message_id: None,
            thread_id: None,
            is_dm: true,
        };
        gateway
            .route_message(&incoming)
            .await
            .expect("empty reply turn must succeed without error");
        assert!(
            messages.lock().unwrap().is_empty(),
            "empty reply (streaming={streaming_enabled}) must NOT call adapter send: {:?}",
            messages.lock().unwrap()
        );

        // Direct Gateway send & DeliveryRouter empty/whitespace calls must also be no-ops.
        gateway
            .send_message("telegram", "8001", "", None)
            .await
            .expect("empty send_message");
        gateway
            .send_message("telegram", "8001", "   \n\t ", None)
            .await
            .expect("whitespace send_message");
        gateway
            .send_non_conversational_message("telegram", "8001", "  ", None)
            .await
            .expect("whitespace non-conversational send");

        let router = DeliveryRouter::new();
        router.register_adapter("telegram", adapter).await;
        let target = DeliveryTarget::platform_chat("telegram", "8001");
        router
            .route_delivery(&target, "", None, None)
            .await
            .expect("empty route_delivery");
        router
            .route_delivery(&target, " \t\n ", None, None)
            .await
            .expect("whitespace route_delivery");

        assert!(
            messages.lock().unwrap().is_empty(),
            "delivery layer must never invoke adapter send with empty/whitespace text"
        );
    }
}
