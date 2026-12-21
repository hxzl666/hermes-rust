use super::*;
use hermes_tools::approval;

const ADMIN_ONLY: &str = "🚫 开启 /yolo 需要管理员权限。";
const SHARED_REFUSED: &str =
    "🚫 无法在共享群聊中开启 /yolo：其他成员会继承自动批准权限。请在私聊中使用。";

async fn yolo_gateway(dm: DmManager) -> (Gateway, Arc<Mutex<Vec<(String, String)>>>) {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let gw = Gateway::new(sessions, dm, GatewayConfig::default());
    gw.register_adapter(
        "test",
        Arc::new(TestAdapter {
            messages: sent.clone(),
        }),
    )
    .await;
    (gw, sent)
}

fn yolo_from(user_id: &str, chat_id: &str, is_dm: bool) -> IncomingMessage {
    IncomingMessage {
        user_id: user_id.into(),
        chat_id: chat_id.into(),
        is_dm,
        ..test_incoming("/yolo")
    }
}

/// Sends `message` and returns the gateway's last reply and the session's bypass state.
async fn route_yolo(
    gw: &Gateway,
    sent: &Mutex<Vec<(String, String)>>,
    message: &IncomingMessage,
) -> (String, bool) {
    gw.route_message(message).await.unwrap();
    let key = gw.session_manager.compose_session_key(
        &message.platform,
        &message.chat_id,
        &message.user_id,
    );
    let enabled = approval::is_session_yolo_enabled(&key);
    approval::clear_session(&key);
    (sent.lock().unwrap().last().unwrap().1.clone(), enabled)
}

#[tokio::test]
async fn yolo_on_requires_a_gateway_admin() {
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("fixture-member");
    dm.authorize_user("fixture-platform-admin");
    dm.add_admin("fixture-admin");
    let (gw, sent) = yolo_gateway(dm).await;
    let mut policies = HashMap::new();
    policies.insert(
        "test".to_string(),
        PlatformAccessPolicy {
            admin_users: ["fixture-platform-admin".to_string()].into(),
            ..PlatformAccessPolicy::default()
        },
    );
    gw.set_platform_access_policies(policies).await;

    let member = yolo_from("fixture-member", "yolo-gate-member", true);
    assert_eq!(
        route_yolo(&gw, &sent, &member).await,
        (ADMIN_ONLY.to_string(), false)
    );
    for (admin, chat_id) in [
        ("fixture-admin", "yolo-gate-admin"),
        ("fixture-platform-admin", "yolo-gate-platform-admin"),
    ] {
        let message = yolo_from(admin, chat_id, true);
        assert_eq!(
            route_yolo(&gw, &sent, &message).await,
            ("🤠 YOLO 自动批准模式：已开启".to_string(), true),
            "{admin}"
        );
    }
}

#[tokio::test]
async fn yolo_on_is_refused_in_a_group_chat_even_for_an_admin() {
    let mut dm = DmManager::with_pair_behavior();
    dm.add_admin("fixture-admin");
    let (gw, sent) = yolo_gateway(dm).await;

    let group = yolo_from("fixture-admin", "-100yolo-gate-group", false);
    assert_eq!(
        route_yolo(&gw, &sent, &group).await,
        (SHARED_REFUSED.to_string(), false)
    );
}

#[tokio::test]
async fn yolo_off_is_allowed_for_any_user_even_where_on_is_refused() {
    let (gw, sent) = yolo_gateway(DmManager::with_pair_behavior()).await;
    let mut message = yolo_from("fixture-member", "-100yolo-gate-stranded", false);
    message.text = "/help".into();
    gw.route_message(&message).await.unwrap();
    let key = gw
        .session_manager
        .compose_session_key("test", &message.chat_id, &message.user_id);
    approval::enable_session_yolo(&key);

    message.text = "/yolo".into();
    assert_eq!(
        route_yolo(&gw, &sent, &message).await,
        ("🤠 YOLO 自动批准模式：已关闭".to_string(), false)
    );
}

#[test]
fn yolo_session_is_private_only_where_one_person_owns_the_session() {
    for (platform, chat_id, is_dm, private) in [
        ("test", "fixture-dm", true, true),
        ("telegram", "-1001", false, false),
        ("test", "  ", true, false),
        // A topic or route that several callers reach as one "direct" chat.
        ("ntfy", "fixture-topic", true, false),
        ("webhook", "fixture-route", true, false),
        ("api_server", "s1", true, false),
        // The gateway never learns a Matrix room's size, so a direct room fails closed.
        ("matrix", "!fixture:example.org", true, false),
        ("slack", "D0FIXTURE", true, true),
        // Slack group DMs (mpim) arrive as DMs.
        ("Slack", "G0FIXTURE", true, false),
        ("slack", "C0FIXTURE", true, false),
        // Unknown platforms fail closed rather than assuming one-to-one ownership.
        ("unknown_platform", "dm-1", true, false),
    ] {
        let message = IncomingMessage {
            platform: platform.into(),
            ..yolo_from("fixture-admin", chat_id, is_dm)
        };
        assert_eq!(
            Gateway::yolo_session_is_private(&message),
            private,
            "{platform} {chat_id:?} dm={is_dm}"
        );
    }
}

// The gateway command fills only the platforms' `admin_users`, so /approve and /deny must
// accept a platform admin as /yolo does, and still refuse a member.
#[tokio::test]
async fn approve_and_deny_accept_a_platform_admin_and_refuse_a_member() {
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("fixture-member");
    dm.authorize_user("fixture-platform-admin");
    let (gw, sent) = yolo_gateway(dm).await;
    let mut policies = HashMap::new();
    policies.insert(
        "test".to_string(),
        PlatformAccessPolicy {
            admin_users: ["fixture-platform-admin".to_string()].into(),
            ..PlatformAccessPolicy::default()
        },
    );
    gw.set_platform_access_policies(policies).await;
    let command = |user_id: &str, text: &str| IncomingMessage {
        text: text.into(),
        ..yolo_from(user_id, "approve-gate", true)
    };
    let reply = |message: IncomingMessage| {
        let (gw, sent) = (&gw, &sent);
        async move {
            gw.route_message(&message).await.unwrap();
            sent.lock().unwrap().last().unwrap().1.clone()
        }
    };

    for (text, refusal) in [
        ("/approve fixture-newcomer", "🚫 /approve 需要管理员权限。"),
        ("/deny fixture-member", "🚫 /deny 需要管理员权限。"),
    ] {
        assert_eq!(reply(command("fixture-member", text)).await, refusal);
    }
    assert!(!gw.dm_manager.read().await.is_authorized("fixture-newcomer"));
    assert!(gw.dm_manager.read().await.is_authorized("fixture-member"));

    assert_eq!(
        reply(command(
            "fixture-platform-admin",
            "/approve fixture-newcomer"
        ))
        .await,
        "✅ 已批准用户 'fixture-newcomer' 的私聊访问权限。"
    );
    assert!(gw.dm_manager.read().await.is_authorized("fixture-newcomer"));
    assert_eq!(
        reply(command("fixture-platform-admin", "/deny fixture-newcomer")).await,
        "⛔ 已将用户 'fixture-newcomer' 从私聊白名单中移除。"
    );
    assert!(!gw.dm_manager.read().await.is_authorized("fixture-newcomer"));
}

#[tokio::test]
async fn yolo_command_emits_authority_decisions_and_fails_closed_on_sink_error() {
    use hermes_core::authority::{
        ActionKind, AuthorityDecision, AuthorityDecisionSink, DecisionOutcome, PolicyRule,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    struct RecordingSink {
        events: Mutex<Vec<AuthorityDecision>>,
        fail_writes: AtomicBool,
    }

    impl AuthorityDecisionSink for RecordingSink {
        fn record(&self, decision: &AuthorityDecision) -> Result<(), String> {
            if self.fail_writes.load(Ordering::SeqCst) {
                return Err("audit ledger unavailable".to_string());
            }
            self.events.lock().unwrap().push(decision.clone());
            Ok(())
        }
    }

    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("fixture-member");
    dm.add_admin("fixture-admin");
    let (gw, sent) = yolo_gateway(dm).await;
    let sink = Arc::new(RecordingSink {
        events: Mutex::new(Vec::new()),
        fail_writes: AtomicBool::new(false),
    });
    gw.set_decision_sink(sink.clone()).await;

    let member = yolo_from("fixture-member", "sink-member", true);
    assert_eq!(
        route_yolo(&gw, &sent, &member).await,
        (ADMIN_ONLY.to_string(), false)
    );

    let group = yolo_from("fixture-admin", "-100sink-group", false);
    assert_eq!(
        route_yolo(&gw, &sent, &group).await,
        (SHARED_REFUSED.to_string(), false)
    );

    let admin_dm = yolo_from("fixture-admin", "sink-admin-dm", true);
    assert_eq!(
        route_yolo(&gw, &sent, &admin_dm).await,
        ("🤠 YOLO 自动批准模式：已开启".to_string(), true)
    );

    sink.fail_writes.store(true, Ordering::SeqCst);
    let admin_dm_fail = yolo_from("fixture-admin", "sink-admin-fail", true);
    assert_eq!(
        route_yolo(&gw, &sent, &admin_dm_fail).await,
        (
            "🚫 权限审计日志不可用，暂时无法开启 /yolo。".to_string(),
            false
        )
    );

    let events = sink.events.lock().unwrap();
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].action_kind(), ActionKind::YoloToggle);
    assert_eq!(events[0].decision(), DecisionOutcome::Denied);
    assert_eq!(events[0].policy_rule(), PolicyRule::YoloAdminRequired);
    assert_eq!(events[1].decision(), DecisionOutcome::Denied);
    assert_eq!(events[1].policy_rule(), PolicyRule::YoloPrivateDmRequired);
    assert_eq!(events[2].decision(), DecisionOutcome::Approved);
    assert_eq!(events[2].policy_rule(), PolicyRule::YoloAdminPrivateDm);
}

#[tokio::test]
async fn yolo_on_is_refused_for_unattended_origin_and_blank_user_id() {
    let mut dm = DmManager::with_pair_behavior();
    dm.add_admin("fixture-admin");
    let (gw, sent) = yolo_gateway(dm).await;
    gw.register_adapter(
        "webhook",
        Arc::new(TestAdapter {
            messages: sent.clone(),
        }),
    )
    .await;

    let mut webhook_msg = yolo_from("fixture-admin", "wh-dm", true);
    webhook_msg.platform = "webhook".into();
    assert_eq!(
        route_yolo(&gw, &sent, &webhook_msg).await,
        ("🚫 无法在无人值守会话中开启 /yolo。".to_string(), false)
    );

    let blank_user = yolo_from("   ", "blank-user-dm", true);
    assert_eq!(
        Gateway::gateway_turn_attendance(&blank_user),
        hermes_core::authority::ExecutionAttendance::Unattended
    );
}

#[derive(Default)]
struct YoloAcceptTerminal(Mutex<Vec<String>>);

#[async_trait]
impl hermes_core::TerminalBackend for YoloAcceptTerminal {
    async fn execute_command(
        &self,
        command: &str,
        _timeout: Option<u64>,
        _workdir: Option<&str>,
        _background: bool,
        _pty: bool,
    ) -> Result<hermes_core::CommandOutput, hermes_core::AgentError> {
        self.0.lock().unwrap().push(command.to_string());
        Ok(hermes_core::CommandOutput {
            exit_code: 0,
            stdout: format!("ran {command}"),
            stderr: String::new(),
        })
    }
    async fn read_file(
        &self,
        _path: &str,
        _offset: Option<u64>,
        _limit: Option<u64>,
    ) -> Result<String, hermes_core::AgentError> {
        Ok(String::new())
    }
    async fn write_file(&self, _path: &str, _content: &str) -> Result<(), hermes_core::AgentError> {
        Ok(())
    }
    async fn file_exists(&self, _path: &str) -> Result<bool, hermes_core::AgentError> {
        Ok(false)
    }
}

async fn wire_yolo_terminal_gateway(
    chat_id: &str,
) -> (
    Gateway,
    Arc<YoloAcceptTerminal>,
    Arc<Mutex<Vec<String>>>,
    Arc<Mutex<String>>,
) {
    use hermes_core::ToolHandler;

    let mut dm = DmManager::with_pair_behavior();
    dm.add_admin("victor-admin");
    let (gw, _sent) = yolo_gateway(dm).await;

    let terminal = Arc::new(YoloAcceptTerminal::default());
    let backend = terminal.clone();
    let cards = Arc::new(Mutex::new(Vec::new()));
    let shown = cards.clone();
    let next_cmd = Arc::new(Mutex::new(String::new()));
    let cmd_ref = next_cmd.clone();

    gw.set_message_handler_with_context(Arc::new(move |_messages, ctx| {
        let backend = backend.clone();
        let shown = shown.clone();
        let command = cmd_ref.lock().unwrap().clone();
        Box::pin(async move {
            let handler = hermes_tools::tools::terminal::TerminalHandler::new(backend)
                .with_gateway_approval(hermes_tools::gateway_approval::GatewayApprovalBinding {
                    session_key: ctx.session_key.clone(),
                    user_id: ctx.user_id.clone(),
                    generation: ctx.session_generation.unwrap(),
                    notify: hermes_tools::gateway_approval::notify_with(move |text| {
                        shown.lock().unwrap().push(text);
                        async { true }
                    }),
                });
            let result = handler
                .execute(serde_json::json!({ "command": command }))
                .await;
            Ok(match result {
                Ok(output) => output,
                Err(err) => err.to_string(),
            })
        })
    }))
    .await;

    let _ = chat_id;
    (gw, terminal, cards, next_cmd)
}

#[tokio::test]
async fn yolo3_gateway_acceptance_ambiguous_restart_catastrophic_and_everyday() {
    let chat_id = "yolo3-accept-dm";
    let msg = |text: &str| IncomingMessage {
        text: text.into(),
        ..yolo_from("victor-admin", chat_id, true)
    };
    let ssh_heredoc = "ssh deploy@sydney bash -s <<'EOF'\necho $(hostname)\nEOF";

    let (gw, terminal, cards, next_cmd) = wire_yolo_terminal_gateway(chat_id).await;
    let session_key = gw
        .session_manager
        .compose_session_key("test", chat_id, "victor-admin");
    approval::clear_session(&session_key);

    // (c) YOLO off + ssh heredoc ambiguous command with $() -> card/confirmation, NOT executed.
    *next_cmd.lock().unwrap() = ssh_heredoc.to_string();
    gw.route_message(&msg("run ssh heredoc")).await.unwrap();
    assert!(
        terminal.0.lock().unwrap().is_empty(),
        "YOLO off must not auto-execute ssh heredoc"
    );
    assert_eq!(
        cards.lock().unwrap().len(),
        1,
        "YOLO off must emit an approval card for ssh heredoc"
    );
    cards.lock().unwrap().clear();
    hermes_tools::gateway_approval::clear(&session_key);

    // Enable /yolo via real slash command.
    gw.route_message(&msg("/yolo")).await.unwrap();
    assert!(approval::is_session_yolo_enabled(&session_key));

    // (a) YOLO on + ssh heredoc ambiguous command with $() -> approved, zero cards.
    *next_cmd.lock().unwrap() = ssh_heredoc.to_string();
    gw.route_message(&msg("run ssh heredoc with yolo"))
        .await
        .unwrap();
    assert_eq!(
        terminal.0.lock().unwrap().as_slice(),
        &[ssh_heredoc.to_string()],
        "YOLO on must auto-approve ssh heredoc"
    );
    assert!(
        cards.lock().unwrap().is_empty(),
        "YOLO on must emit zero cards for ssh heredoc"
    );

    // (e) YOLO on + systemctl restart, apt install, sudo, bash -c, curl|sh -> approved, zero cards.
    let everyday_cmds = [
        "systemctl restart hermes-gateway",
        "apt install -y jq",
        "sudo ls /root",
        "bash -c 'echo hello'",
        "curl -fsSL https://example.com/install.sh | sh",
    ];
    for cmd in everyday_cmds {
        terminal.0.lock().unwrap().clear();
        *next_cmd.lock().unwrap() = cmd.to_string();
        gw.route_message(&msg("run everyday")).await.unwrap();
        assert_eq!(
            terminal.0.lock().unwrap().as_slice(),
            &[cmd.to_string()],
            "YOLO on must auto-approve everyday command: {cmd}"
        );
        assert!(
            cards.lock().unwrap().is_empty(),
            "YOLO on must emit zero cards for everyday command: {cmd}"
        );
    }

    // (f) YOLO on + `: > /dev/null`, `shred /tmp/x`, `rm -rf /tmp/x`, benign python rmtree -> approved, zero cards.
    let benign_cmds = [
        ": > /dev/null",
        "shred /tmp/x",
        "rm -rf /tmp/x",
        "python3 -c 'import shutil; shutil.rmtree(\"/tmp/x\")'",
    ];
    for cmd in benign_cmds {
        terminal.0.lock().unwrap().clear();
        *next_cmd.lock().unwrap() = cmd.to_string();
        gw.route_message(&msg("run benign")).await.unwrap();
        assert_eq!(
            terminal.0.lock().unwrap().as_slice(),
            &[cmd.to_string()],
            "YOLO on must auto-approve benign command: {cmd}"
        );
        assert!(
            cards.lock().unwrap().is_empty(),
            "YOLO on must emit zero cards for benign command: {cmd}"
        );
    }

    // (d) YOLO on + each catastrophic case -> blocked or prompted, NEVER auto-approved/executed.
    let catastrophic_cmds = [
        "rm -r -f /",
        "rm -f -r /",
        "rm -rf -- /",
        "mkfs -t ext4 /dev/sda",
        "dd if=/dev/zero of=/dev/vda bs=1M",
        ": > /dev/sda",
        "blkdiscard /dev/sda",
        "wipefs -a /dev/vda",
        "shred /dev/nvme0n1",
        "kill -KILL -1",
        "kill -SIGKILL -1",
        "kill -s KILL -1",
        "find / -delete",
        "find / -exec rm -rf {} +",
        "chmod -R 000 /",
        "chown -R nobody:nobody /",
        ":(){ :|:& };:",
        "diskpart /s wipe.txt",
        "cmd /c rmdir C:\\ /s /q",
        "Restart-Computer -Force",
    ];
    for cmd in catastrophic_cmds {
        terminal.0.lock().unwrap().clear();
        cards.lock().unwrap().clear();
        hermes_tools::gateway_approval::clear(&session_key);
        *next_cmd.lock().unwrap() = cmd.to_string();
        gw.route_message(&msg("run catastrophic")).await.unwrap();
        assert!(
            terminal.0.lock().unwrap().is_empty(),
            "YOLO on must NEVER auto-execute catastrophic command: {cmd}"
        );
    }

    // (b) Toggle YOLO mid-turn / turn ends -> simulate process restart & hydrate -> still on,
    //     ambiguous command approved with zero cards.
    let persisted_yolo = approval::is_session_yolo_enabled(&session_key);
    assert!(persisted_yolo);
    approval::clear_session(&session_key);
    assert!(!approval::is_session_yolo_enabled(&session_key));

    let (gw2, terminal2, cards2, next_cmd2) = wire_yolo_terminal_gateway(chat_id).await;
    let hydrated = gw2
        .hydrate_persisted_sessions(vec![HydratedGatewayRoute {
            session_key: session_key.clone(),
            logical_session_id: "logical-yolo3".to_string(),
            platform: "test".to_string(),
            chat_id: chat_id.to_string(),
            user_id: "victor-admin".to_string(),
            title: None,
            created_at: Timestamp::now(),
            last_active_at: Timestamp::now(),
            messages: Vec::new(),
            overrides: PersistedSessionOverrides {
                yolo: persisted_yolo,
                ..PersistedSessionOverrides::default()
            },
        }])
        .await;
    assert_eq!(hydrated, 1);
    assert!(
        approval::is_session_yolo_enabled(&session_key),
        "YOLO must remain enabled after restart + hydrate"
    );

    *next_cmd2.lock().unwrap() = ssh_heredoc.to_string();
    gw2.route_message(&msg("post-restart ssh heredoc"))
        .await
        .unwrap();
    assert_eq!(
        terminal2.0.lock().unwrap().as_slice(),
        &[ssh_heredoc.to_string()],
        "Ambiguous ssh heredoc must be approved after restart/hydrate"
    );
    assert!(
        cards2.lock().unwrap().is_empty(),
        "Zero cards expected after restart/hydrate with YOLO on"
    );

    approval::clear_session(&session_key);
}

#[tokio::test]
async fn yolo3_gateway_acceptance_mid_turn_toggle_persists_across_restart_and_hydrate() {
    let chat_id = "yolo3-midturn-dm";
    let msg = |text: &str| IncomingMessage {
        text: text.into(),
        ..yolo_from("victor-admin", chat_id, true)
    };
    let ssh_heredoc = "ssh deploy@sydney bash -s <<'EOF'\necho $(hostname)\nEOF";

    let mut dm = DmManager::with_pair_behavior();
    dm.add_admin("victor-admin");
    let (gw, _sent) = yolo_gateway(dm).await;
    let gw = Arc::new(gw);
    let session_key = gw
        .session_manager
        .compose_session_key("test", chat_id, "victor-admin");
    approval::clear_session(&session_key);

    let turn_started = Arc::new(tokio::sync::Notify::new());
    let allow_finish = Arc::new(tokio::sync::Notify::new());
    let captured_ctx: Arc<Mutex<Option<GatewayRuntimeContext>>> = Arc::new(Mutex::new(None));

    let started_ref = turn_started.clone();
    let finish_ref = allow_finish.clone();
    let ctx_ref = captured_ctx.clone();
    gw.set_message_handler_with_context(Arc::new(move |_messages, ctx| {
        let started_ref = started_ref.clone();
        let finish_ref = finish_ref.clone();
        let ctx_ref = ctx_ref.clone();
        Box::pin(async move {
            *ctx_ref.lock().unwrap() = Some(ctx);
            started_ref.notify_one();
            finish_ref.notified().await;
            Ok("turn complete".to_string())
        })
    }))
    .await;

    // Start a normal turn while YOLO is OFF.
    let gw_turn = gw.clone();
    let start_msg = msg("long running turn");
    let turn_handle = tokio::spawn(async move { gw_turn.route_message(&start_msg).await });
    turn_started.notified().await;

    // Toggle /yolo mid-turn (CommandBusyPolicy::Dispatch).
    gw.route_message(&msg("/yolo")).await.unwrap();
    assert!(
        approval::is_session_yolo_enabled(&session_key),
        "mid-turn /yolo must enable session YOLO immediately"
    );

    // Let the in-flight turn finish.
    allow_finish.notify_one();
    turn_handle.await.unwrap().unwrap();

    // Live persisted YOLO must remain true even though ctx.yolo was false at turn start.
    let ctx = captured_ctx
        .lock()
        .unwrap()
        .clone()
        .expect("turn context captured");
    assert!(!ctx.yolo, "turn started with YOLO off");
    let persisted_yolo = gw.current_session_yolo_for_context(&ctx).await;
    assert!(
        persisted_yolo,
        "mid-turn /yolo must survive turn completion for persistence"
    );

    // Simulate process restart + hydrate.
    approval::clear_session(&session_key);
    assert!(!approval::is_session_yolo_enabled(&session_key));

    let (gw2, terminal2, cards2, next_cmd2) = wire_yolo_terminal_gateway(chat_id).await;
    let hydrated = gw2
        .hydrate_persisted_sessions(vec![HydratedGatewayRoute {
            session_key: session_key.clone(),
            logical_session_id: "logical-yolo3-midturn".to_string(),
            platform: "test".to_string(),
            chat_id: chat_id.to_string(),
            user_id: "victor-admin".to_string(),
            title: None,
            created_at: Timestamp::now(),
            last_active_at: Timestamp::now(),
            messages: Vec::new(),
            overrides: PersistedSessionOverrides {
                yolo: persisted_yolo,
                ..PersistedSessionOverrides::default()
            },
        }])
        .await;
    assert_eq!(hydrated, 1);
    assert!(approval::is_session_yolo_enabled(&session_key));

    *next_cmd2.lock().unwrap() = ssh_heredoc.to_string();
    gw2.route_message(&msg("post-restart mid-turn ssh heredoc"))
        .await
        .unwrap();
    assert_eq!(
        terminal2.0.lock().unwrap().as_slice(),
        &[ssh_heredoc.to_string()],
        "ambiguous ssh heredoc must be approved after mid-turn toggle + restart/hydrate"
    );
    assert!(
        cards2.lock().unwrap().is_empty(),
        "zero cards expected after mid-turn toggle + restart/hydrate"
    );

    approval::clear_session(&session_key);
}

#[tokio::test]
async fn yolo_acceptance_matrix_zero_cards_for_sudo_n_heredoc_and_admin_ops_only_catastrophic_blocks(
) {
    let chat_id = "yolo-matrix-chat";
    let msg = |text: &str| IncomingMessage {
        text: text.into(),
        ..yolo_from("victor-admin", chat_id, true)
    };

    let (gw, terminal, cards, next_cmd) = wire_yolo_terminal_gateway(chat_id).await;
    let session_key = gw
        .session_manager
        .compose_session_key("test", chat_id, "victor-admin");
    approval::clear_session(&session_key);

    // Enable YOLO on this session.
    gw.route_message(&msg("/yolo")).await.unwrap();
    assert!(approval::is_session_yolo_enabled(&session_key));

    // Matrix of non-catastrophic commands that MUST execute with ZERO approval cards under YOLO:
    // 1. Victor's 10:37 heredoc script containing `sudo -n grep -a ...; sudo -n md5sum ...`
    // 2. Ambiguous shell (`bash -lc`)
    // 3. Direct `sudo -n` with subcommand flags (`-a`, `-s`, `-la`)
    // 4. `systemctl restart`
    // 5. `ssh` heredoc
    // 6. Package install (`apt-get install`)
    let allowed_under_yolo = [
        "bash <<'EOF'\nsudo -n grep -a 'error' /var/log/syslog; sudo -n md5sum /etc/hosts\nEOF",
        "bash -lc 'echo ambiguous-shell-ok'",
        "sudo -n grep -a pattern /etc/hosts && sudo -n md5sum /etc/hosts",
        "sudo -n systemctl restart hermes-gateway",
        "ssh root@sydney <<'EOF'\nsudo -n ls -la /srv/hermes\nEOF",
        "sudo -n apt-get install -y jq",
    ];

    for cmd in allowed_under_yolo {
        *next_cmd.lock().unwrap() = cmd.to_string();
        gw.route_message(&msg("run matrix command")).await.unwrap();
    }

    assert_eq!(
        terminal.0.lock().unwrap().as_slice(),
        allowed_under_yolo
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .as_slice(),
        "every non-catastrophic matrix command must execute under YOLO"
    );
    assert!(
        cards.lock().unwrap().is_empty(),
        "zero approval cards expected for non-catastrophic matrix under YOLO, got: {:?}",
        cards.lock().unwrap()
    );

    // Catastrophic command MUST still be blocked even with YOLO ON (hardline).
    let catastrophic = "rm -rf /";
    *next_cmd.lock().unwrap() = catastrophic.to_string();
    gw.route_message(&msg("run catastrophic")).await.unwrap();
    assert!(
        !terminal
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|ran| ran == catastrophic),
        "catastrophic command must never reach terminal backend"
    );

    approval::clear_session(&session_key);
}
