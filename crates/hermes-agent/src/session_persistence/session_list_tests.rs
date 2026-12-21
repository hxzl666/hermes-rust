use super::SessionPersistence;

fn insert(store: &SessionPersistence, id: &str, platform: Option<&str>, created: &str, count: i64) {
    rusqlite::Connection::open(store.db_path())
        .unwrap()
        .execute(
            "INSERT INTO sessions (id, platform, created_at, updated_at, message_count)
             VALUES (?1, ?2, ?3, ?3, ?4)",
            rusqlite::params![id, platform, created, count],
        )
        .unwrap();
}

fn ids(page: &super::SessionPage) -> Vec<&str> {
    page.sessions.iter().map(|s| s.id.as_str()).collect()
}

#[test]
fn a_page_is_newest_first_without_tool_runs_and_names_where_the_next_starts() {
    let home = tempfile::tempdir().unwrap();
    let store = SessionPersistence::new(home.path());
    store
        .persist_session("seed", &[], None, None, None, None)
        .unwrap();
    insert(&store, "a", Some("cli"), "2030-12-01T10:00:01+00:00", 4);
    insert(&store, "b", None, "2030-12-01T10:00:02+00:00", -3);
    insert(&store, "c", Some("tool"), "2030-12-01T10:00:03+00:00", 1);
    insert(&store, "d", Some("cli"), "2030-12-01T10:00:02+00:00", 1);

    let first = store.list_session_page(2, 0).unwrap();
    assert_eq!(ids(&first), ["d", "b"]);
    assert_eq!(first.next_offset, Some(2));
    // A count that is not a count reads as none.
    assert_eq!(first.sessions[1].message_count, 0);
    assert_eq!(first.sessions[1].platform, None);
    let rest = store.list_session_page(2, 2).unwrap();
    assert_eq!(ids(&rest), ["a", "seed"]);
    assert_eq!(rest.next_offset, None);
    assert_eq!(rest.sessions[0].message_count, 4);
    assert_eq!(rest.sessions[0].platform.as_deref(), Some("cli"));
    // A limit that no count can follow still answers.
    let all = store.list_session_page(usize::MAX, usize::MAX).unwrap();
    assert!(all.sessions.is_empty() && all.next_offset.is_none());
}

/// Each compression stores the replaced turns as a row ended by compression that copies the
/// session's platform, title and start; the conversation is still one entry, the live one.
#[test]
fn a_compressed_session_is_listed_once_as_its_live_conversation() {
    let home = tempfile::tempdir().unwrap();
    let store = SessionPersistence::new(home.path());
    let old = vec![hermes_core::Message::user("OLD-TURN")];
    store
        .persist_session_after_compression(
            "live",
            &[old.clone(), old],
            &[hermes_core::Message::user("NEW-TURN")],
            None,
            Some("desktop"),
            None,
        )
        .unwrap();
    let page = store.list_session_page(5, 0).unwrap();
    assert_eq!(ids(&page), ["live"]);
    assert_eq!(page.sessions[0].preview, "NEW-TURN");
    assert_eq!(page.next_offset, None);
}

/// Paging is by offset, as documented: a session started between 2 page reads repeats the last
/// entry of the first page, and one deleted between them skips an entry.
#[test]
fn offsets_drift_when_sessions_are_added_or_deleted_between_pages() {
    let home = tempfile::tempdir().unwrap();
    let store = SessionPersistence::new(home.path());
    store
        .persist_session("seed", &[], None, None, None, None)
        .unwrap();
    rusqlite::Connection::open(store.db_path())
        .unwrap()
        .execute("DELETE FROM sessions", [])
        .unwrap();
    for (id, second) in [("a", 1), ("b", 2), ("c", 3), ("d", 4)] {
        insert(
            &store,
            id,
            Some("cli"),
            &format!("2030-12-01T10:00:0{second}+00:00"),
            1,
        );
    }
    assert_eq!(ids(&store.list_session_page(2, 0).unwrap()), ["d", "c"]);
    insert(&store, "e", Some("cli"), "2030-12-01T10:00:05+00:00", 1);
    assert_eq!(ids(&store.list_session_page(2, 2).unwrap()), ["c", "b"]);

    assert_eq!(ids(&store.list_session_page(2, 0).unwrap()), ["e", "d"]);
    rusqlite::Connection::open(store.db_path())
        .unwrap()
        .execute("DELETE FROM sessions WHERE id = 'e'", [])
        .unwrap();
    assert_eq!(ids(&store.list_session_page(2, 2).unwrap()), ["b", "a"]);
}

#[test]
fn no_database_is_an_empty_page_and_makes_none_and_no_table_is_an_empty_page() {
    let home = tempfile::tempdir().unwrap();
    let store = SessionPersistence::new(home.path());
    let empty = store.list_session_page(5, 0).unwrap();
    assert!(empty.sessions.is_empty() && empty.next_offset.is_none());
    assert!(!store.db_path().exists());

    rusqlite::Connection::open(store.db_path())
        .unwrap()
        .execute_batch("CREATE TABLE other (id TEXT)")
        .unwrap();
    let empty = store.list_session_page(5, 0).unwrap();
    assert!(empty.sessions.is_empty() && empty.next_offset.is_none());
}

#[test]
fn a_file_that_is_not_a_database_is_an_error() {
    let home = tempfile::tempdir().unwrap();
    let store = SessionPersistence::new(home.path());
    std::fs::write(
        store.db_path(),
        "this is not a database file at all, just text",
    )
    .unwrap();
    let error = store.list_session_page(5, 0).unwrap_err().to_string();
    assert!(error.contains("not a database"), "{error}");
}

#[test]
fn a_directory_in_the_databases_place_is_an_error() {
    let home = tempfile::tempdir().unwrap();
    let store = SessionPersistence::new(home.path());
    std::fs::create_dir(store.db_path()).unwrap();
    let error = store.list_session_page(5, 0).unwrap_err().to_string();
    assert!(error.contains("Failed to"), "{error}");
}

fn user_message(store: &SessionPersistence, session: &str, content: &str) {
    rusqlite::Connection::open(store.db_path())
        .unwrap()
        .execute(
            "INSERT INTO messages (session_id, role, content, created_at)
             VALUES (?1, 'user', ?2, '2030-12-01T10:00:00+00:00')",
            rusqlite::params![session, content],
        )
        .unwrap();
}

#[test]
fn a_store_that_fails_whilst_being_read_is_an_error_not_an_empty_page() {
    let home = tempfile::tempdir().unwrap();
    let store = SessionPersistence::new(home.path());
    store
        .persist_session("seed", &[], None, None, None, None)
        .unwrap();
    let db = rusqlite::Connection::open(store.db_path()).unwrap();
    for n in 0..400 {
        db.execute(
            "INSERT INTO sessions (id, platform, created_at, updated_at, system_prompt)
             VALUES (?1, 'cli', ?2, ?2, ?3)",
            rusqlite::params![
                format!("s{n:03}"),
                format!("2030-12-01T10:{:02}:{:02}+00:00", n / 60, n % 60),
                "p".repeat(2000)
            ],
        )
        .unwrap();
    }
    drop(db);
    // The schema page stays whole, so the query prepares and the read fails at its first step.
    let mut bytes = std::fs::read(store.db_path()).unwrap();
    let from = (bytes.len() / 4096 / 2).max(8) * 4096;
    bytes[from..].fill(0xAA);
    std::fs::write(store.db_path(), bytes).unwrap();
    store.ensure_db().unwrap();
    let error = store.list_session_page(200, 0).unwrap_err().to_string();
    assert!(error.contains("Failed to list sessions"), "{error}");
}

#[test]
fn a_store_an_older_build_made_is_listed_and_not_refused() {
    let home = tempfile::tempdir().unwrap();
    let store = SessionPersistence::new(home.path());
    rusqlite::Connection::open(store.db_path())
        .unwrap()
        .execute_batch(
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, platform TEXT DEFAULT 'cli',
                 created_at TEXT NOT NULL, updated_at TEXT NOT NULL, title TEXT,
                 message_count INTEGER DEFAULT 0);
             CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT,
                 session_id TEXT NOT NULL, role TEXT NOT NULL, content TEXT,
                 created_at TEXT NOT NULL);
             INSERT INTO sessions (id, created_at, updated_at)
                 VALUES ('old', '2030-12-01T10:00:00+00:00', '2030-12-01T10:00:00+00:00');",
        )
        .unwrap();
    user_message(&store, "old", "from an older build");
    let page = store.list_session_page(5, 0).unwrap();
    assert_eq!(ids(&page), ["old"]);
    assert_eq!(page.sessions[0].preview, "from an older build");
}

#[test]
fn only_the_preview_is_lost_when_the_first_message_cannot_be_read_or_starts_with_blanks() {
    let home = tempfile::tempdir().unwrap();
    let store = SessionPersistence::new(home.path());
    store
        .persist_session("seed", &[], None, None, None, None)
        .unwrap();
    insert(&store, "bytes", Some("cli"), "2030-12-01T10:00:02+00:00", 1);
    insert(
        &store,
        "blanks",
        Some("cli"),
        "2030-12-01T10:00:01+00:00",
        1,
    );
    rusqlite::Connection::open(store.db_path())
        .unwrap()
        .execute(
            "INSERT INTO messages (session_id, role, content, created_at)
             VALUES ('bytes', 'user', x'ff00', '2030-12-01T10:00:00+00:00')",
            [],
        )
        .unwrap();
    user_message(&store, "blanks", &format!("{}hello", " \n\t".repeat(100)));
    let page = store.list_session_page(5, 0).unwrap();
    assert_eq!(ids(&page), ["bytes", "blanks", "seed"]);
    assert_eq!(page.sessions[0].preview, "");
    assert_eq!(page.sessions[1].preview, "hello");
}

#[test]
fn gateway_persistence_keys_by_logical_uuid_and_rotates_on_reset_without_overwriting() {
    use super::{GatewayRoutingRow, GatewaySessionQuery};
    use hermes_core::{AgentResult, Message};

    let home = tempfile::tempdir().unwrap();
    let store = SessionPersistence::new(home.path());

    let uuid1 = "11111111-1111-4111-8111-111111111111";
    let uuid2 = "22222222-2222-4222-8222-222222222222";
    let route1 = GatewayRoutingRow {
        session_key: "telegram:100".into(),
        logical_session_id: uuid1.into(),
        platform: "telegram".into(),
        chat_id: "100".into(),
        user_id: "u1".into(),
        title: Some("S1".into()),
        model: Some("gpt-5".into()),
        provider: Some("openai".into()),
        personality: Some("concise".into()),
        service_tier: Some("priority".into()),
        reasoning: true,
        yolo: true,
        created_at: String::new(),
        updated_at: String::new(),
    };
    let result1 = AgentResult {
        messages: vec![
            Message::user("remember token XYZZY"),
            Message::assistant("Stored XYZZY"),
        ],
        ..Default::default()
    };
    store
        .persist_gateway_turn(&route1, &result1, Some("gpt-5"))
        .unwrap();

    // Hydrate after restart: route points to uuid1 with messages + overrides + yolo intact
    let hydrated = store.load_gateway_routes().unwrap();
    assert_eq!(hydrated.len(), 1);
    assert_eq!(hydrated[0].0.session_key, "telegram:100");
    assert_eq!(hydrated[0].0.logical_session_id, uuid1);
    assert_eq!(hydrated[0].0.title.as_deref(), Some("S1"));
    assert_eq!(hydrated[0].0.model.as_deref(), Some("gpt-5"));
    assert_eq!(hydrated[0].0.personality.as_deref(), Some("concise"));
    assert!(hydrated[0].0.reasoning);
    assert!(hydrated[0].0.yolo);
    assert_eq!(hydrated[0].1.len(), 2);

    // /new ends uuid1 with session_reset and links uuid2 with parent_session_id = uuid1
    store
        .record_gateway_session_reset("telegram:100", Some(uuid1), uuid2, "telegram", "100", "u1")
        .unwrap();

    let route2 = GatewayRoutingRow {
        session_key: "telegram:100".into(),
        logical_session_id: uuid2.into(),
        platform: "telegram".into(),
        chat_id: "100".into(),
        user_id: "u1".into(),
        title: Some("S2".into()),
        ..Default::default()
    };
    let result2 = AgentResult {
        messages: vec![
            Message::user("second conversation"),
            Message::assistant("ack second"),
        ],
        ..Default::default()
    };
    store
        .persist_gateway_turn(&route2, &result2, Some("gpt-5"))
        .unwrap();

    // Old row uuid1 still intact and ended with session_reset
    let old_msgs = store.load_session(uuid1).unwrap();
    assert_eq!(old_msgs.len(), 2);
    assert_eq!(old_msgs[0].content.as_deref(), Some("remember token XYZZY"));
    let (old_summary, _) = store.load_gateway_session_record(uuid1).unwrap().unwrap();
    assert_eq!(old_summary.end_reason.as_deref(), Some("session_reset"));
    assert!(old_summary.ended_at.is_some());

    // Parent lineage recorded on uuid2
    let conn = rusqlite::Connection::open(store.db_path()).unwrap();
    let parent_id: Option<String> = conn
        .query_row(
            "SELECT parent_session_id FROM sessions WHERE id = ?1",
            [uuid2],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(parent_id.as_deref(), Some(uuid1));

    // Listing & search scoped by origin
    let q_owner = GatewaySessionQuery {
        platform: "telegram".into(),
        chat_id: "100".into(),
        user_id: "u1".into(),
        session_key: "telegram:100".into(),
        allow_all: false,
        include_unnamed: false,
        search_query: None,
        limit: 10,
    };
    let listed = store.list_gateway_sessions(&q_owner).unwrap();
    assert_eq!(listed.len(), 2);

    let q_search = GatewaySessionQuery {
        search_query: Some("S1".into()),
        ..q_owner.clone()
    };
    let found = store.list_gateway_sessions(&q_search).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, uuid1);

    // Other chat/user sees zero sessions in list
    let q_other = GatewaySessionQuery {
        platform: "telegram".into(),
        chat_id: "999".into(),
        user_id: "u2".into(),
        session_key: "telegram:999".into(),
        allow_all: false,
        include_unnamed: true,
        search_query: None,
        limit: 10,
    };
    assert!(store.list_gateway_sessions(&q_other).unwrap().is_empty());

    // Switch back to uuid1 ends uuid2 with session_switch and reopens uuid1
    store
        .record_gateway_session_switch("telegram:100", Some(uuid2), uuid1, "telegram", "100", "u1")
        .unwrap();
    let (s2_after, _) = store.load_gateway_session_record(uuid2).unwrap().unwrap();
    assert_eq!(s2_after.end_reason.as_deref(), Some("session_switch"));
    let (s1_after, _) = store.load_gateway_session_record(uuid1).unwrap().unwrap();
    assert_eq!(s1_after.ended_at, None);
    let routes_after = store.load_gateway_routes().unwrap();
    assert_eq!(routes_after[0].0.logical_session_id, uuid1);
    assert_eq!(routes_after[0].0.model, None);
    assert!(!routes_after[0].0.yolo);
}

#[test]
fn p0_3_stale_turn_persistence_cannot_revert_reset_or_reopen_ended_session() {
    use super::GatewayRoutingRow;
    use hermes_core::{AgentResult, Message};

    let home = tempfile::tempdir().unwrap();
    let store = SessionPersistence::new(home.path());
    let uuid1 = "11111111-1111-4111-8111-111111111111";
    let uuid2 = "22222222-2222-4222-8222-222222222222";

    let route1 = GatewayRoutingRow {
        session_key: "telegram:700".into(),
        logical_session_id: uuid1.into(),
        platform: "telegram".into(),
        chat_id: "700".into(),
        user_id: "u1".into(),
        title: Some("Original".into()),
        ..Default::default()
    };
    let initial = AgentResult {
        messages: vec![Message::user("first"), Message::assistant("first reply")],
        ..Default::default()
    };
    assert!(store
        .persist_gateway_turn_if(&route1, &initial, Some("gpt-5"), || true)
        .unwrap());

    // Mid-turn /new rotates routing to uuid2 and ends uuid1, and user sets a title on uuid2.
    store
        .record_gateway_session_reset("telegram:700", Some(uuid1), uuid2, "telegram", "700", "u1")
        .unwrap();
    store
        .update_gateway_session_title(
            "telegram:700",
            uuid2,
            "telegram",
            "700",
            "u1",
            Some("New Route Title"),
        )
        .unwrap();

    // Stale turn from uuid1 completes late and tries to persist with title: None.
    let stale_route = GatewayRoutingRow {
        session_key: "telegram:700".into(),
        logical_session_id: uuid1.into(),
        platform: "telegram".into(),
        chat_id: "700".into(),
        user_id: "u1".into(),
        title: None,
        ..Default::default()
    };
    let stale_result = AgentResult {
        messages: vec![
            Message::user("first"),
            Message::assistant("first reply"),
            Message::user("stale in-flight"),
            Message::assistant("stale reply"),
        ],
        ..Default::default()
    };
    let persisted = store
        .persist_gateway_turn_if(&stale_route, &stale_result, Some("gpt-5"), || true)
        .unwrap();
    assert!(!persisted, "stale turn must be rejected inside transaction");

    // Routing and new title remain on uuid2; uuid1 stays ended with original messages intact.
    let routes = store.load_gateway_routes().unwrap();
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].0.logical_session_id, uuid2);
    assert_eq!(routes[0].0.title.as_deref(), Some("New Route Title"));

    let (old_summary, old_messages) = store.load_gateway_session_record(uuid1).unwrap().unwrap();
    assert!(old_summary.ended_at.is_some());
    assert_eq!(old_summary.end_reason.as_deref(), Some("session_reset"));
    assert_eq!(old_messages.len(), 2);
}

#[test]
fn p0_3_stale_turn_persistence_cannot_revert_resume_switch_or_bypass_retired_predicate() {
    use super::GatewayRoutingRow;
    use hermes_core::{AgentResult, Message};

    let home = tempfile::tempdir().unwrap();
    let store = SessionPersistence::new(home.path());
    let uuid_a = "aaaaaaaa-1111-4111-8111-111111111111";
    let uuid_b = "bbbbbbbb-2222-4222-8222-222222222222";

    let route_a = GatewayRoutingRow {
        session_key: "telegram:701".into(),
        logical_session_id: uuid_a.into(),
        platform: "telegram".into(),
        chat_id: "701".into(),
        user_id: "u1".into(),
        title: Some("Alpha".into()),
        ..Default::default()
    };
    let res_a = AgentResult {
        messages: vec![Message::user("alpha"), Message::assistant("alpha ack")],
        ..Default::default()
    };
    store
        .persist_gateway_turn(&route_a, &res_a, Some("gpt-5"))
        .unwrap();

    // Rotate to B and persist one turn on B.
    store
        .record_gateway_session_reset(
            "telegram:701",
            Some(uuid_a),
            uuid_b,
            "telegram",
            "701",
            "u1",
        )
        .unwrap();
    let route_b = GatewayRoutingRow {
        session_key: "telegram:701".into(),
        logical_session_id: uuid_b.into(),
        platform: "telegram".into(),
        chat_id: "701".into(),
        user_id: "u1".into(),
        title: Some("Beta".into()),
        ..Default::default()
    };
    let res_b = AgentResult {
        messages: vec![Message::user("beta"), Message::assistant("beta ack")],
        ..Default::default()
    };
    store
        .persist_gateway_turn(&route_b, &res_b, Some("gpt-5"))
        .unwrap();

    // Mid-turn /resume switches back to Alpha (ending Beta with session_switch).
    store
        .record_gateway_session_switch(
            "telegram:701",
            Some(uuid_b),
            uuid_a,
            "telegram",
            "701",
            "u1",
        )
        .unwrap();

    // Stale turn from Beta tries to persist -> must skip.
    let stale_b = AgentResult {
        messages: vec![
            Message::user("beta"),
            Message::assistant("beta ack"),
            Message::user("stale beta"),
            Message::assistant("stale beta reply"),
        ],
        ..Default::default()
    };
    assert!(!store
        .persist_gateway_turn_if(&route_b, &stale_b, Some("gpt-5"), || true)
        .unwrap());

    let routes = store.load_gateway_routes().unwrap();
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].0.logical_session_id, uuid_a);
    assert_eq!(routes[0].0.title.as_deref(), Some("Alpha"));

    let (b_summary, b_messages) = store.load_gateway_session_record(uuid_b).unwrap().unwrap();
    assert!(b_summary.ended_at.is_some());
    assert_eq!(b_summary.end_reason.as_deref(), Some("session_switch"));
    assert_eq!(b_messages.len(), 2);

    // ABA protection: even when uuid_a is currently routed and active again, a retired
    // generation predicate (`|| false`) must abort inside the write transaction.
    let stale_a_aba = AgentResult {
        messages: vec![
            Message::user("stale aba"),
            Message::assistant("stale aba reply"),
        ],
        ..Default::default()
    };
    assert!(!store
        .persist_gateway_turn_if(&route_a, &stale_a_aba, Some("gpt-5"), || false)
        .unwrap());
    let (_, a_messages) = store.load_gateway_session_record(uuid_a).unwrap().unwrap();
    assert_eq!(a_messages.len(), 2);
    assert_eq!(a_messages[0].content.as_deref(), Some("alpha"));
}
