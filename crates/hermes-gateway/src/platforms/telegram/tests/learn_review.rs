// Tests for Mercury-inspired `/learn` draft -> pending-review -> exact-revision
// approve/reject lifecycle, Telegram inline review buttons, slash-admin authorization,
// and mid-turn busy rejection policy.

fn learn_callback_query(
    id: &str,
    data: &str,
    chat_id: Option<i64>,
    from_id: i64,
    msg_id: i64,
) -> CallbackQuery {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "from": {
            "id": from_id,
            "is_bot": false,
            "first_name": "Reviewer",
            "username": "reviewer"
        },
        "message": chat_id.map(|cid| serde_json::json!({
            "message_id": msg_id,
            "chat": {
                "id": cid,
                "type": if cid < 0 { "supergroup" } else { "private" }
            },
            "text": "待审阅技能提案"
        })),
        "data": data
    }))
    .expect("learn callback query json")
}

fn build_learn_gateway(skills_home: &std::path::Path, authorized_users: &[&str]) -> Arc<Gateway> {
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_pair_behavior();
    for uid in authorized_users {
        dm.authorize_user(*uid);
    }
    let cfg = GatewayConfig {
        skills_home: Some(skills_home.to_path_buf()),
        ..GatewayConfig::default()
    };
    Arc::new(Gateway::new(sessions, dm, cfg))
}

#[test]
fn parse_learn_review_callback_handles_valid_and_invalid_tokens() {
    assert_eq!(
        parse_learn_review_callback("lr:a:1"),
        Some(LearnReviewCallbackAction::Approve { card_id: 1 })
    );
    assert_eq!(
        parse_learn_review_callback("lr:r:42"),
        Some(LearnReviewCallbackAction::Reject { card_id: 42 })
    );
    for invalid in ["", "mp:s:1:0", "lr:x:1", "lr:a:abc", "lr:a:1:extra", "lr:r"] {
        assert_eq!(parse_learn_review_callback(invalid), None, "{invalid:?}");
    }
}

#[tokio::test]
async fn telegram_learn_draft_review_approve_lifecycle_activates_exact_revision() {
    let temp = tempfile::tempdir().unwrap();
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
        .and(path("/answerCallbackQuery"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": true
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

    let mut adapter = test_adapter(test_config());
    adapter.api_base = server.uri();
    let adapter = Arc::new(adapter);

    let gw = build_learn_gateway(temp.path(), &["42"]);
    gw.register_adapter("telegram", adapter.clone()).await;

    // 1. Draft a skill via `/learn --skill release-gate ...`: must stage in pending-review, NOT active.
    let incoming = GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: "/learn --skill release-gate 发布前先跑 cargo fmt 和定向单测".into(),
        message_id: Some("10".into()),
        thread_id: None,
        is_dm: true,
    };
    gw.route_message(&incoming).await.expect("route /learn");

    let live_skill_path = temp.path().join("skills").join("release-gate").join("SKILL.md");
    assert!(
        !live_skill_path.exists(),
        "drafted /learn skill must NOT be active before approval"
    );

    let reqs = server.received_requests().await.unwrap();
    let send_req = reqs
        .iter()
        .find(|r| r.url.path() == "/sendMessage")
        .expect("review card sent");
    let body: Value = send_req.body_json().unwrap();
    let card_text = body["text"].as_str().unwrap();
    assert!(card_text.contains("待审阅技能提案"));
    assert!(card_text.contains("release-gate"));
    assert!(card_text.contains("cargo fmt"));
    let kb = body
        .pointer("/reply_markup/inline_keyboard")
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(kb[0][0]["text"].as_str(), Some("✅ 批准生效"));
    assert_eq!(kb[0][1]["text"].as_str(), Some("❌ 拒绝丢弃"));
    let approve_cb = kb[0][0]["callback_data"].as_str().unwrap().to_owned();
    assert!(approve_cb.starts_with("lr:a:"));
    assert!(approve_cb.len() <= TELEGRAM_CALLBACK_DATA_MAX_BYTES);

    // 2. Click Approve button: promotes exact revision to active skill, answers & edits card.
    let tap = learn_callback_query("cb-approve", &approve_cb, Some(42), 42, 501);
    assert!(adapter
        .handle_learn_review_callback(&gw, &tap)
        .await
        .expect("approve callback"));

    assert!(
        live_skill_path.exists(),
        "approved /learn skill must now be active on disk"
    );
    let live_content = std::fs::read_to_string(&live_skill_path).unwrap();
    assert!(live_content.contains("name: release-gate"));
    assert!(live_content.contains("cargo fmt"));

    let reqs_after = server.received_requests().await.unwrap();
    let edit_req = reqs_after
        .iter()
        .find(|r| r.url.path() == "/editMessageText")
        .expect("edited card");
    let edit_body: Value = edit_req.body_json().unwrap();
    assert!(edit_body["text"].as_str().unwrap().contains("已批准技能"));

    // 3. Replaying the same button tap after settlement returns expired notice (no double-apply).
    let replay = learn_callback_query("cb-replay", &approve_cb, Some(42), 42, 501);
    assert!(adapter
        .handle_learn_review_callback(&gw, &replay)
        .await
        .expect("replay callback"));
    let final_reqs = server.received_requests().await.unwrap();
    let answers: Vec<Value> = final_reqs
        .iter()
        .filter(|r| r.url.path() == "/answerCallbackQuery")
        .map(|r| r.body_json().unwrap())
        .collect();
    assert!(answers
        .last()
        .unwrap()["text"]
        .as_str()
        .unwrap()
        .contains("已过期"));
}

#[tokio::test]
async fn telegram_learn_draft_reject_discards_without_modifying_active_skill() {
    let temp = tempfile::tempdir().unwrap();
    let skill_dir = temp.path().join("skills").join("existing-rule");
    std::fs::create_dir_all(&skill_dir).unwrap();
    let original = "---\nname: existing-rule\ndescription: \"现有规则。\"\n---\n\n# existing-rule\n\n原始正文。\n";
    std::fs::write(skill_dir.join("SKILL.md"), original).unwrap();

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 601 }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/answerCallbackQuery"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": true
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/editMessageText"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 601 }
        })))
        .mount(&server)
        .await;

    let mut adapter = test_adapter(test_config());
    adapter.api_base = server.uri();
    let adapter = Arc::new(adapter);

    let gw = build_learn_gateway(temp.path(), &["42"]);
    gw.register_adapter("telegram", adapter.clone()).await;

    let incoming = GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: "/learn --skill existing-rule 追加一条不需要的新规则".into(),
        message_id: Some("11".into()),
        thread_id: None,
        is_dm: true,
    };
    gw.route_message(&incoming).await.unwrap();

    let reqs = server.received_requests().await.unwrap();
    let body: Value = reqs
        .iter()
        .find(|r| r.url.path() == "/sendMessage")
        .unwrap()
        .body_json()
        .unwrap();
    assert!(body["text"].as_str().unwrap().contains("更新技能"));
    assert!(body["text"].as_str().unwrap().contains("+## 新增学习条目"));
    let reject_cb = body["reply_markup"]["inline_keyboard"][0][1]["callback_data"]
        .as_str()
        .unwrap()
        .to_owned();

    let tap = learn_callback_query("cb-reject", &reject_cb, Some(42), 42, 601);
    assert!(adapter
        .handle_learn_review_callback(&gw, &tap)
        .await
        .unwrap());

    assert_eq!(
        std::fs::read_to_string(skill_dir.join("SKILL.md")).unwrap(),
        original,
        "rejecting a /learn proposal must leave active skill untouched"
    );
    let edit_body: Value = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .find(|r| r.url.path() == "/editMessageText")
        .unwrap()
        .body_json()
        .unwrap();
    assert!(edit_body["text"].as_str().unwrap().contains("已拒绝技能提案"));
}

#[tokio::test]
async fn telegram_learn_review_enforces_slash_admin_authorization_and_card_binding() {
    let temp = tempfile::tempdir().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 701 }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/answerCallbackQuery"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": true
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/editMessageText"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 701 }
        })))
        .mount(&server)
        .await;

    let mut adapter = test_adapter(test_config());
    adapter.api_base = server.uri();
    let adapter = Arc::new(adapter);

    let gw = build_learn_gateway(temp.path(), &["100", "200"]);
    let mut policy = crate::gateway::PlatformAccessPolicy::default();
    policy.group_mode = crate::gateway::GroupAccessMode::Open;
    policy.dm_slash_admin_users.insert("100".into());
    policy.group_slash_admin_users.insert("100".into());
    gw.set_platform_access_policies(HashMap::from([("telegram".to_string(), policy)]))
        .await;
    gw.register_adapter("telegram", adapter.clone()).await;

    // 1. Non-admin user 200 cannot invoke `/learn` in DM.
    let non_admin_cmd = GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "200".into(),
        user_id: "200".into(),
        text: "/learn --skill unauthorized-skill 非管理员尝试起草".into(),
        message_id: Some("1".into()),
        thread_id: None,
        is_dm: true,
    };
    gw.route_message(&non_admin_cmd).await.unwrap();
    let store = hermes_skills::SkillProposalStore::new(
        temp.path().join("skills"),
        temp.path().join("skill-proposals"),
    )
    .unwrap();
    assert!(
        store.list_pending().unwrap().is_empty(),
        "non-admin /learn must not stage any proposal"
    );

    // 2. Admin 100 drafts in group chat -900.
    let admin_cmd = GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "-900".into(),
        user_id: "100".into(),
        text: "/learn --skill admin-only-skill 管理员起草的技能".into(),
        message_id: Some("2".into()),
        thread_id: None,
        is_dm: false,
    };
    gw.route_message(&admin_cmd).await.unwrap();
    let reqs = server.received_requests().await.unwrap();
    let card_req = reqs
        .iter()
        .rev()
        .find(|r| r.url.path() == "/sendMessage")
        .unwrap();
    let card_body: Value = card_req.body_json().unwrap();
    let approve_cb = card_body["reply_markup"]["inline_keyboard"][0][0]["callback_data"]
        .as_str()
        .unwrap()
        .to_owned();

    // 3. Foreign chat & wrong message_id taps are rejected.
    let foreign = learn_callback_query("cb-foreign", &approve_cb, Some(-999), 100, 701);
    adapter.handle_learn_review_callback(&gw, &foreign).await.unwrap();
    let wrong_msg = learn_callback_query("cb-wrong-msg", &approve_cb, Some(-900), 100, 702);
    adapter.handle_learn_review_callback(&gw, &wrong_msg).await.unwrap();

    // 4. Non-admin user 200 clicking Approve on the real card is denied by slash-admin policy.
    let non_admin_tap = learn_callback_query("cb-non-admin", &approve_cb, Some(-900), 200, 701);
    adapter
        .handle_learn_review_callback(&gw, &non_admin_tap)
        .await
        .unwrap();
    assert!(
        !temp
            .path()
            .join("skills")
            .join("admin-only-skill")
            .join("SKILL.md")
            .exists(),
        "non-admin tap must not promote skill"
    );
    assert_eq!(store.list_pending().unwrap().len(), 1);

    // 5. Admin user 100 clicking Approve succeeds.
    let admin_tap = learn_callback_query("cb-admin", &approve_cb, Some(-900), 100, 701);
    adapter
        .handle_learn_review_callback(&gw, &admin_tap)
        .await
        .unwrap();
    assert!(temp
        .path()
        .join("skills")
        .join("admin-only-skill")
        .join("SKILL.md")
        .exists());
}

#[tokio::test]
async fn telegram_learn_command_and_callback_reject_mid_turn_busy_policy() {
    let temp = tempfile::tempdir().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 801 }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/answerCallbackQuery"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": true
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/editMessageText"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 801 }
        })))
        .mount(&server)
        .await;

    let mut adapter = test_adapter(test_config());
    adapter.api_base = server.uri();
    let adapter = Arc::new(adapter);

    let gw = build_learn_gateway(temp.path(), &["42"]);
    gw.register_adapter("telegram", adapter.clone()).await;

    // Draft while idle so we have an active review card.
    let draft_cmd = GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: "/learn --skill busy-test 忙碌拒绝策略测试技能".into(),
        message_id: Some("1".into()),
        thread_id: None,
        is_dm: true,
    };
    gw.route_message(&draft_cmd).await.unwrap();
    let approve_cb = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .find(|r| r.url.path() == "/sendMessage")
        .unwrap()
        .body_json::<Value>()
        .unwrap()["reply_markup"]["inline_keyboard"][0][0]["callback_data"]
        .as_str()
        .unwrap()
        .to_owned();

    // Start an in-flight turn in the same session.
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let s_tx = started.clone();
    let r_rx = release.clone();
    gw.set_message_handler(Arc::new(move |_| {
        let s_tx = s_tx.clone();
        let r_rx = r_rx.clone();
        Box::pin(async move {
            s_tx.notify_one();
            r_rx.notified().await;
            Ok("done".into())
        })
    }))
    .await;

    let gw_turn = gw.clone();
    let turn = tokio::spawn(async move {
        gw_turn
            .route_message(&GatewayIncomingMessage {
                platform: "telegram".into(),
                chat_id: "42".into(),
                user_id: "42".into(),
                text: "slow turn".into(),
                message_id: Some("2".into()),
                thread_id: None,
                is_dm: true,
            })
            .await
    });
    started.notified().await;

    // 1. Mid-turn `/learn` command is rejected with Chinese busy notice.
    gw.route_message(&GatewayIncomingMessage {
        platform: "telegram".into(),
        chat_id: "42".into(),
        user_id: "42".into(),
        text: "/learn --skill midturn-blocked 不应起草".into(),
        message_id: Some("3".into()),
        thread_id: None,
        is_dm: true,
    })
    .await
    .unwrap();
    let reqs_mid = server.received_requests().await.unwrap();
    assert!(reqs_mid.iter().any(|r| {
        r.url.path() == "/sendMessage"
            && r.body_json::<Value>()
                .ok()
                .and_then(|v| v["text"].as_str().map(|s| s.contains("正在处理中") && s.contains("/learn")))
                .unwrap_or(false)
    }));

    // 2. Mid-turn Approve callback is also rejected with Chinese busy alert; skill stays inactive.
    let busy_tap = learn_callback_query("cb-busy", &approve_cb, Some(42), 42, 801);
    adapter
        .handle_learn_review_callback(&gw, &busy_tap)
        .await
        .unwrap();
    assert!(!temp.path().join("skills").join("busy-test").join("SKILL.md").exists());

    // 3. Finish turn -> Approve callback succeeds.
    release.notify_one();
    turn.await.unwrap().unwrap();

    let idle_tap = learn_callback_query("cb-idle", &approve_cb, Some(42), 42, 801);
    adapter
        .handle_learn_review_callback(&gw, &idle_tap)
        .await
        .unwrap();
    assert!(temp.path().join("skills").join("busy-test").join("SKILL.md").exists());
}

#[tokio::test]
async fn gateway_learn_text_fallback_list_show_revision_mismatch_and_approve() {
    let temp = tempfile::tempdir().unwrap();
    let gw = build_learn_gateway(temp.path(), &["u1"]);
    let sent = Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
    struct CaptureAdapter {
        sent: Arc<std::sync::Mutex<Vec<(String, String)>>>,
    }
    #[async_trait]
    impl PlatformAdapter for CaptureAdapter {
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
            self.sent.lock().unwrap().push((chat_id.into(), text.into()));
            Ok(())
        }
        async fn edit_message(&self, _: &str, _: &str, _: &str) -> Result<(), GatewayError> {
            Ok(())
        }
        async fn send_file(&self, _: &str, _: &str, _: Option<&str>) -> Result<(), GatewayError> {
            Ok(())
        }
        fn is_running(&self) -> bool {
            true
        }
        fn platform_name(&self) -> &str {
            "textplat"
        }
    }
    gw.register_adapter("textplat", Arc::new(CaptureAdapter { sent: sent.clone() }))
        .await;

    let msg = |text: &str| GatewayIncomingMessage {
        platform: "textplat".into(),
        chat_id: "c1".into(),
        user_id: "u1".into(),
        text: text.into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    };

    gw.route_message(&msg("/learn --skill text-skill 仅在审核后生效"))
        .await
        .unwrap();
    let store = hermes_skills::SkillProposalStore::new(
        temp.path().join("skills"),
        temp.path().join("skill-proposals"),
    )
    .unwrap();
    let pending = store.list_pending_page(10, None).unwrap();
    assert_eq!(pending.items.len(), 1);
    let pid = pending.items[0].proposal_id.clone();
    let full_rev = pending.items[0].revision_sha256.clone();
    let rev_prefix: String = full_rev.chars().take(12).collect();
    let short_prefix: String = full_rev.chars().take(7).collect();

    // List and show
    gw.route_message(&msg("/learn list")).await.unwrap();
    gw.route_message(&msg(&format!("/learn show {pid}")))
        .await
        .unwrap();

    // Missing revision and <8-char prefix must be refused without activating the skill
    gw.route_message(&msg(&format!("/learn approve {pid}")))
        .await
        .unwrap();
    assert!(!temp
        .path()
        .join("skills")
        .join("text-skill")
        .join("SKILL.md")
        .exists());
    assert!(sent
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .1
        .contains("用法：/learn approve"));

    gw.route_message(&msg(&format!("/learn approve {pid} {short_prefix}")))
        .await
        .unwrap();
    assert!(!temp
        .path()
        .join("skills")
        .join("text-skill")
        .join("SKILL.md")
        .exists());
    assert!(sent
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .1
        .contains("至少 8 位"));

    // Wrong revision prefix refused
    gw.route_message(&msg(&format!("/learn approve {pid} deadbeef")))
        .await
        .unwrap();
    assert!(!temp
        .path()
        .join("skills")
        .join("text-skill")
        .join("SKILL.md")
        .exists());
    assert!(sent
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .1
        .contains("修订版本前缀"));

    // Exact revision prefix approves
    gw.route_message(&msg(&format!("/learn approve {pid} {rev_prefix}")))
        .await
        .unwrap();
    assert!(temp
        .path()
        .join("skills")
        .join("text-skill")
        .join("SKILL.md")
        .exists());
    assert!(sent
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .1
        .contains("已批准技能"));

    // Draft a second proposal and verify /learn reject enforces revision & accepts full 64-char SHA
    gw.route_message(&msg("/learn --skill text-reject-skill 待拒绝测试技能"))
        .await
        .unwrap();
    let pending2 = store.list_pending_page(10, None).unwrap();
    assert_eq!(pending2.items.len(), 1);
    let pid2 = pending2.items[0].proposal_id.clone();
    let full_rev2 = pending2.items[0].revision_sha256.clone();

    gw.route_message(&msg(&format!("/learn reject {pid2}")))
        .await
        .unwrap();
    assert_eq!(store.list_pending_page(10, None).unwrap().items.len(), 1);
    gw.route_message(&msg(&format!("/learn reject {pid2} {full_rev2}")))
        .await
        .unwrap();
    assert_eq!(store.list_pending_page(10, None).unwrap().items.len(), 0);
    assert!(sent
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .1
        .contains("已拒绝技能提案"));
}
