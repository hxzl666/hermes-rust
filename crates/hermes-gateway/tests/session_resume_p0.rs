//! P0 integration tests for W2:
//! - A-P0-3: session persistence & restart hydration, `/new` rotation without overwrite
//! - A-P0-4: `/resume` & `/sessions` list/search/switch, identity switch, override clearing, IDOR refusal
//! - A-P0-5: `/stop` chat scoping & idle reply distinction

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use hermes_config::session::SessionConfig;
use hermes_core::errors::GatewayError;
use hermes_core::traits::{ParseMode, PlatformAdapter};
use hermes_core::types::{Message, MessageRole};
use hermes_gateway::dm::DmManager;
use hermes_gateway::gateway::{
    Gateway, GatewayConfig, GatewaySessionStore, HydratedGatewayRoute, IncomingMessage,
    PersistedSessionOverrides, PersistedSessionRecord, PersistedSessionSummary, SessionListQuery,
    SessionResetRecord, SessionSwitchRecord,
};
use hermes_gateway::session::SessionManager;
use jiff::Timestamp;

struct RecordingAdapter {
    platform: String,
    sent: Arc<Mutex<Vec<(String, String)>>>,
}

impl RecordingAdapter {
    fn new(platform: &str) -> (Arc<Self>, Arc<Mutex<Vec<(String, String)>>>) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(Self {
                platform: platform.to_string(),
                sent: Arc::clone(&sent),
            }),
            sent,
        )
    }
}

#[async_trait]
impl PlatformAdapter for RecordingAdapter {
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
            .push((chat_id.to_string(), text.to_string()));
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
        _path: &str,
        _caption: Option<&str>,
    ) -> Result<(), GatewayError> {
        Ok(())
    }
    fn is_running(&self) -> bool {
        true
    }
    fn platform_name(&self) -> &str {
        &self.platform
    }
}

#[derive(Debug, Clone)]
struct StoredRow {
    summary: PersistedSessionSummary,
    parent_session_id: Option<String>,
    messages: Vec<Message>,
}

#[derive(Debug, Default)]
struct FakeDbState {
    sessions: HashMap<String, StoredRow>,
    routes: HashMap<String, HydratedGatewayRoute>,
    seq: u64,
}

#[derive(Clone, Default)]
struct FakePersistentStore {
    state: Arc<Mutex<FakeDbState>>,
}

impl FakePersistentStore {
    fn next_ts(st: &mut FakeDbState) -> String {
        st.seq += 1;
        format!("2026-12-17T16:00:{:02}Z", st.seq % 60)
    }

    fn persist_turn(
        &self,
        session_key: &str,
        logical_session_id: &str,
        platform: &str,
        chat_id: &str,
        user_id: &str,
        messages: Vec<Message>,
        overrides: PersistedSessionOverrides,
    ) {
        let mut st = self.state.lock().unwrap();
        let now_str = Self::next_ts(&mut st);
        let now_ts = Timestamp::now();
        let preview = messages
            .iter()
            .find(|m| m.role == MessageRole::User)
            .and_then(|m| m.content.clone())
            .unwrap_or_default();
        let existing_title = st
            .sessions
            .get(logical_session_id)
            .and_then(|r| r.summary.title.clone());
        let existing_parent = st
            .sessions
            .get(logical_session_id)
            .and_then(|r| r.parent_session_id.clone());
        let existing_created = st
            .sessions
            .get(logical_session_id)
            .map(|r| r.summary.created_at.clone())
            .unwrap_or_else(|| now_str.clone());
        let msg_count = messages.len() as u64;
        st.sessions.insert(
            logical_session_id.to_string(),
            StoredRow {
                summary: PersistedSessionSummary {
                    id: logical_session_id.to_string(),
                    session_key: Some(session_key.to_string()),
                    platform: Some(platform.to_string()),
                    chat_id: Some(chat_id.to_string()),
                    user_id: Some(user_id.to_string()),
                    title: existing_title.clone(),
                    created_at: existing_created,
                    updated_at: now_str,
                    message_count: msg_count,
                    preview,
                    ended_at: None,
                    end_reason: None,
                },
                parent_session_id: existing_parent,
                messages: messages.clone(),
            },
        );
        st.routes.insert(
            session_key.to_string(),
            HydratedGatewayRoute {
                session_key: session_key.to_string(),
                logical_session_id: logical_session_id.to_string(),
                platform: platform.to_string(),
                chat_id: chat_id.to_string(),
                user_id: user_id.to_string(),
                title: existing_title,
                created_at: now_ts,
                last_active_at: now_ts,
                messages,
                overrides,
            },
        );
    }

    fn row(&self, logical_id: &str) -> Option<StoredRow> {
        self.state.lock().unwrap().sessions.get(logical_id).cloned()
    }

    fn route(&self, session_key: &str) -> Option<HydratedGatewayRoute> {
        self.state.lock().unwrap().routes.get(session_key).cloned()
    }
}

fn matches_origin(s: &PersistedSessionSummary, q: &SessionListQuery) -> bool {
    if let Some(uid) = s.user_id.as_deref() {
        if uid != q.user_id {
            return false;
        }
    }
    if q.allow_all {
        return true;
    }
    s.session_key.as_deref() == Some(q.session_key.as_str())
        || (s.platform.as_deref() == Some(q.platform.as_str())
            && s.chat_id.as_deref() == Some(q.chat_id.as_str()))
}

impl GatewaySessionStore for FakePersistentStore {
    fn load_routes(&self) -> Result<Vec<HydratedGatewayRoute>, String> {
        let st = self.state.lock().unwrap();
        let mut out = Vec::new();
        for route in st.routes.values() {
            let mut hydrated = route.clone();
            if let Some(row) = st.sessions.get(&route.logical_session_id) {
                hydrated.messages = row.messages.clone();
                hydrated.title = row.summary.title.clone();
            }
            out.push(hydrated);
        }
        Ok(out)
    }

    fn list_sessions(
        &self,
        query: &SessionListQuery,
    ) -> Result<Vec<PersistedSessionSummary>, String> {
        let st = self.state.lock().unwrap();
        let mut rows: Vec<PersistedSessionSummary> = st
            .sessions
            .values()
            .map(|r| r.summary.clone())
            .filter(|s| matches_origin(s, query))
            .filter(|s| s.message_count > 0 || s.title.is_some())
            .filter(|s| query.include_unnamed || query.search_query.is_some() || s.title.is_some())
            .filter(|s| {
                let Some(q) = query
                    .search_query
                    .as_deref()
                    .map(str::trim)
                    .filter(|q| !q.is_empty())
                else {
                    return true;
                };
                let needle = q.to_ascii_lowercase();
                s.id.to_ascii_lowercase().contains(&needle)
                    || s.title
                        .as_deref()
                        .is_some_and(|t| t.to_ascii_lowercase().contains(&needle))
                    || s.preview.to_ascii_lowercase().contains(&needle)
            })
            .collect();
        rows.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        if query.limit > 0 {
            rows.truncate(query.limit);
        }
        Ok(rows)
    }

    fn load_session(&self, session_id: &str) -> Result<Option<PersistedSessionRecord>, String> {
        let st = self.state.lock().unwrap();
        Ok(st.sessions.get(session_id).map(|r| PersistedSessionRecord {
            summary: r.summary.clone(),
            messages: r.messages.clone(),
        }))
    }

    fn resolve_target(
        &self,
        query: &SessionListQuery,
        target: &str,
    ) -> Result<Option<PersistedSessionSummary>, String> {
        let st = self.state.lock().unwrap();
        let mut rows: Vec<&PersistedSessionSummary> =
            st.sessions.values().map(|r| &r.summary).collect();
        rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        for owned_only in [true, false] {
            if let Some(found) = rows.iter().find(|s| {
                (!owned_only || matches_origin(s, query))
                    && (s.id.eq_ignore_ascii_case(target)
                        || s.title
                            .as_deref()
                            .is_some_and(|t| t.eq_ignore_ascii_case(target))
                        || s.session_key
                            .as_deref()
                            .is_some_and(|k| k.eq_ignore_ascii_case(target)))
            }) {
                return Ok(Some((*found).clone()));
            }
        }
        Ok(None)
    }

    fn record_reset(&self, record: &SessionResetRecord) -> Result<(), String> {
        let mut st = self.state.lock().unwrap();
        let now_str = Self::next_ts(&mut st);
        let now_ts = Timestamp::now();
        if let Some(old_id) = record.old_session_id.as_deref() {
            if let Some(old_row) = st.sessions.get_mut(old_id) {
                old_row.summary.end_reason = Some("session_reset".to_string());
                old_row.summary.ended_at = Some(now_str.clone());
            }
        }
        st.sessions.insert(
            record.new_session_id.clone(),
            StoredRow {
                summary: PersistedSessionSummary {
                    id: record.new_session_id.clone(),
                    session_key: Some(record.session_key.clone()),
                    platform: Some(record.platform.clone()),
                    chat_id: Some(record.chat_id.clone()),
                    user_id: Some(record.user_id.clone()),
                    title: None,
                    created_at: now_str.clone(),
                    updated_at: now_str,
                    message_count: 0,
                    preview: String::new(),
                    ended_at: None,
                    end_reason: None,
                },
                parent_session_id: record.old_session_id.clone(),
                messages: Vec::new(),
            },
        );
        st.routes.insert(
            record.session_key.clone(),
            HydratedGatewayRoute {
                session_key: record.session_key.clone(),
                logical_session_id: record.new_session_id.clone(),
                platform: record.platform.clone(),
                chat_id: record.chat_id.clone(),
                user_id: record.user_id.clone(),
                title: None,
                created_at: now_ts,
                last_active_at: now_ts,
                messages: Vec::new(),
                overrides: PersistedSessionOverrides::default(),
            },
        );
        Ok(())
    }

    fn record_switch(&self, record: &SessionSwitchRecord) -> Result<(), String> {
        let mut st = self.state.lock().unwrap();
        let now_str = Self::next_ts(&mut st);
        let now_ts = Timestamp::now();
        if let Some(old_id) = record.old_session_id.as_deref() {
            if let Some(old_row) = st.sessions.get_mut(old_id) {
                old_row.summary.end_reason = Some("session_switch".to_string());
                old_row.summary.ended_at = Some(now_str.clone());
            }
        }
        let (title, messages) =
            if let Some(target_row) = st.sessions.get_mut(&record.target_session_id) {
                target_row.summary.ended_at = None;
                target_row.summary.end_reason = None;
                target_row.summary.updated_at = now_str;
                (
                    target_row.summary.title.clone(),
                    target_row.messages.clone(),
                )
            } else {
                (None, Vec::new())
            };
        st.routes.insert(
            record.session_key.clone(),
            HydratedGatewayRoute {
                session_key: record.session_key.clone(),
                logical_session_id: record.target_session_id.clone(),
                platform: record.platform.clone(),
                chat_id: record.chat_id.clone(),
                user_id: record.user_id.clone(),
                title,
                created_at: now_ts,
                last_active_at: now_ts,
                messages,
                overrides: PersistedSessionOverrides::default(),
            },
        );
        Ok(())
    }

    fn update_title(
        &self,
        session_key: &str,
        logical_session_id: &str,
        platform: &str,
        chat_id: &str,
        user_id: &str,
        title: Option<&str>,
    ) -> Result<(), String> {
        let mut st = self.state.lock().unwrap();
        let now_str = Self::next_ts(&mut st);
        let entry = st
            .sessions
            .entry(logical_session_id.to_string())
            .or_insert_with(|| StoredRow {
                summary: PersistedSessionSummary {
                    id: logical_session_id.to_string(),
                    session_key: Some(session_key.to_string()),
                    platform: Some(platform.to_string()),
                    chat_id: Some(chat_id.to_string()),
                    user_id: Some(user_id.to_string()),
                    title: None,
                    created_at: now_str.clone(),
                    updated_at: now_str.clone(),
                    message_count: 0,
                    preview: String::new(),
                    ended_at: None,
                    end_reason: None,
                },
                parent_session_id: None,
                messages: Vec::new(),
            });
        entry.summary.title = title.map(ToOwned::to_owned);
        entry.summary.updated_at = now_str;
        if let Some(route) = st.routes.get_mut(session_key) {
            route.title = title.map(ToOwned::to_owned);
        }
        Ok(())
    }

    fn update_route_overrides(
        &self,
        session_key: &str,
        logical_session_id: &str,
        platform: &str,
        chat_id: &str,
        user_id: &str,
        title: Option<&str>,
        overrides: &PersistedSessionOverrides,
    ) -> Result<(), String> {
        let mut st = self.state.lock().unwrap();
        let now_ts = Timestamp::now();
        let route =
            st.routes
                .entry(session_key.to_string())
                .or_insert_with(|| HydratedGatewayRoute {
                    session_key: session_key.to_string(),
                    logical_session_id: logical_session_id.to_string(),
                    platform: platform.to_string(),
                    chat_id: chat_id.to_string(),
                    user_id: user_id.to_string(),
                    title: title.map(ToOwned::to_owned),
                    created_at: now_ts,
                    last_active_at: now_ts,
                    messages: Vec::new(),
                    overrides: overrides.clone(),
                });
        route.logical_session_id = logical_session_id.to_string();
        route.overrides = overrides.clone();
        if title.is_some() {
            route.title = title.map(ToOwned::to_owned);
        }
        Ok(())
    }
}

fn dm_message(chat_id: &str, user_id: &str, text: &str) -> IncomingMessage {
    IncomingMessage {
        platform: "telegram".into(),
        chat_id: chat_id.into(),
        user_id: user_id.into(),
        text: text.into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    }
}

async fn make_gateway(
    store: FakePersistentStore,
    seen_history: Arc<Mutex<Vec<(String, Vec<String>)>>>,
) -> (
    Arc<Gateway>,
    Arc<SessionManager>,
    Arc<Mutex<Vec<(String, String)>>>,
) {
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("u1");
    dm.authorize_user("u2");
    let gw = Arc::new(Gateway::new(
        Arc::clone(&sessions),
        dm,
        GatewayConfig::default(),
    ));
    let (adapter, sent) = RecordingAdapter::new("telegram");
    gw.register_adapter("telegram", adapter).await;
    gw.set_session_store(Arc::new(store.clone())).await;

    let store_handler = store.clone();
    gw.set_message_handler_with_context(Arc::new(move |mut messages, ctx| {
        let store_inner = store_handler.clone();
        let seen = Arc::clone(&seen_history);
        Box::pin(async move {
            let logical_id = ctx
                .logical_session_id
                .clone()
                .expect("logical_session_id must be present");
            let user_texts: Vec<String> = messages
                .iter()
                .filter(|m| m.role == MessageRole::User)
                .filter_map(|m| m.content.clone())
                .collect();
            seen.lock()
                .unwrap()
                .push((logical_id.clone(), user_texts.clone()));
            let reply = if user_texts.iter().any(|t| t.contains("XYZZY")) {
                "Token is XYZZY".to_string()
            } else if user_texts.iter().any(|t| t.contains("ALPHA-SECRET")) {
                "Recalled ALPHA-SECRET".to_string()
            } else {
                format!("ack: {}", user_texts.last().cloned().unwrap_or_default())
            };
            messages.push(Message::assistant(reply.clone()));
            store_inner.persist_turn(
                &ctx.session_key,
                &logical_id,
                &ctx.platform,
                &ctx.chat_id,
                &ctx.user_id,
                messages,
                PersistedSessionOverrides {
                    model: ctx.model_override.clone(),
                    provider: ctx.provider.clone(),
                    personality: ctx.personality.clone(),
                    service_tier: ctx.service_tier_override.clone(),
                    reasoning: ctx.reasoning,
                    yolo: ctx.yolo,
                },
            );
            Ok(reply)
        })
    }))
    .await;

    (gw, sessions, sent)
}

#[tokio::test]
async fn c1_restart_preserves_history_logical_id_and_overrides() {
    let store = FakePersistentStore::default();
    let seen = Arc::new(Mutex::new(Vec::new()));

    let (gw1, sessions1, sent1) = make_gateway(store.clone(), Arc::clone(&seen)).await;
    gw1.route_message(&dm_message("100", "u1", "remember token XYZZY"))
        .await
        .unwrap();
    gw1.route_message(&dm_message("100", "u1", "/title SecretSession"))
        .await
        .unwrap();
    gw1.route_message(&dm_message("100", "u1", "/model custom-m --session"))
        .await
        .unwrap();
    gw1.route_message(&dm_message("100", "u1", "/reasoning"))
        .await
        .unwrap();
    let s1 = sessions1.get_session("telegram:100").await.unwrap();
    assert_ne!(s1.id, "telegram:100");
    assert!(!sent1.lock().unwrap().is_empty());

    // Simulate clean restart with brand new SessionManager + Gateway hydrated from store.
    let (gw2, sessions2, sent2) = make_gateway(store.clone(), Arc::clone(&seen)).await;
    let hydrated = gw2.hydrate_from_session_store().await.unwrap();
    assert_eq!(hydrated, 1);

    let s2 = sessions2.get_session("telegram:100").await.unwrap();
    assert_eq!(s2.id, s1.id);
    assert_eq!(s2.title.as_deref(), Some("SecretSession"));
    assert_eq!(
        gw2.effective_model_for_session("telegram", "100", "u1")
            .await
            .as_deref(),
        Some("custom-m")
    );

    gw2.route_message(&dm_message("100", "u1", "what is the token?"))
        .await
        .unwrap();
    let replies = sent2.lock().unwrap();
    assert!(
        replies.iter().any(|(_, text)| text.contains("XYZZY")),
        "expected XYZZY recall after restart, got: {replies:?}"
    );
    let recorded = seen.lock().unwrap();
    let last_turn = recorded.last().unwrap();
    assert_eq!(
        last_turn.0, s1.id,
        "must keep same logical UUID after restart"
    );
    assert!(last_turn.1.iter().any(|t| t.contains("XYZZY")));
}

#[tokio::test]
async fn new_rotates_logical_id_ends_old_row_and_does_not_overwrite() {
    let store = FakePersistentStore::default();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (gw, sessions, _) = make_gateway(store.clone(), Arc::clone(&seen)).await;

    gw.route_message(&dm_message("200", "u1", "first session message"))
        .await
        .unwrap();
    gw.route_message(&dm_message("200", "u1", "/title OldTitle"))
        .await
        .unwrap();
    let old_id = sessions.get_session("telegram:200").await.unwrap().id;

    gw.route_message(&dm_message("200", "u1", "/new"))
        .await
        .unwrap();
    let new_session = sessions.get_session("telegram:200").await.unwrap();
    assert_ne!(new_session.id, old_id);
    assert_eq!(new_session.title, None);

    let old_row = store.row(&old_id).expect("old row must still exist");
    assert_eq!(old_row.summary.end_reason.as_deref(), Some("session_reset"));
    assert!(old_row.summary.ended_at.is_some());
    assert!(old_row
        .messages
        .iter()
        .any(|m| m.content.as_deref() == Some("first session message")));

    let new_row = store
        .row(&new_session.id)
        .expect("new row must be recorded");
    assert_eq!(new_row.parent_session_id.as_deref(), Some(old_id.as_str()));

    gw.route_message(&dm_message("200", "u1", "second session message"))
        .await
        .unwrap();
    // Old row's transcript is untouched after writing to new session.
    let old_row_after = store.row(&old_id).unwrap();
    assert!(old_row_after
        .messages
        .iter()
        .all(|m| m.content.as_deref() != Some("second session message")));
    assert!(old_row_after
        .messages
        .iter()
        .any(|m| m.content.as_deref() == Some("first session message")));
}

#[tokio::test]
async fn b2_resume_list_search_switch_clears_overrides_and_refuses_cross_chat_idor() {
    let store = FakePersistentStore::default();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (gw1, sessions1, _) = make_gateway(store.clone(), Arc::clone(&seen)).await;

    // Create S1 in chat 300
    gw1.route_message(&dm_message("300", "u1", "remember ALPHA-SECRET"))
        .await
        .unwrap();
    gw1.route_message(&dm_message("300", "u1", "/title S1"))
        .await
        .unwrap();
    let s1_id = sessions1.get_session("telegram:300").await.unwrap().id;

    // /new and create S2 in chat 300 with session overrides
    gw1.route_message(&dm_message("300", "u1", "/new"))
        .await
        .unwrap();
    gw1.route_message(&dm_message("300", "u1", "working on S2"))
        .await
        .unwrap();
    gw1.route_message(&dm_message("300", "u1", "/title S2"))
        .await
        .unwrap();
    gw1.route_message(&dm_message("300", "u1", "/model temp-model --session"))
        .await
        .unwrap();
    gw1.route_message(&dm_message("300", "u1", "/personality pirate"))
        .await
        .unwrap();
    let s2_id = sessions1.get_session("telegram:300").await.unwrap().id;
    assert_ne!(s1_id, s2_id);

    // Restart gateway
    let (gw2, sessions2, sent2) = make_gateway(store.clone(), Arc::clone(&seen)).await;
    gw2.hydrate_from_session_store().await.unwrap();

    // /sessions after restart is non-empty
    gw2.route_message(&dm_message("300", "u1", "/sessions"))
        .await
        .unwrap();
    let sessions_reply = sent2.lock().unwrap().last().unwrap().1.clone();
    assert!(sessions_reply.contains("S1"), "got: {sessions_reply}");
    assert!(sessions_reply.contains("S2"), "got: {sessions_reply}");

    // /resume lists S1 (excludes current S2)
    gw2.route_message(&dm_message("300", "u1", "/resume"))
        .await
        .unwrap();
    let list_reply = sent2.lock().unwrap().last().unwrap().1.clone();
    assert!(
        list_reply.contains("1.") && list_reply.contains("S1"),
        "got: {list_reply}"
    );
    assert!(
        !list_reply.contains("标题 `S2`"),
        "current session should not dominate /resume list: {list_reply}"
    );

    // /resume search S1
    gw2.route_message(&dm_message("300", "u1", "/resume search S1"))
        .await
        .unwrap();
    let search_reply = sent2.lock().unwrap().last().unwrap().1.clone();
    assert!(search_reply.contains("S1"), "got: {search_reply}");
    assert!(!search_reply.contains("标题 `S2`"), "got: {search_reply}");

    // Cross-chat IDOR refusal: u2 in chat 999 cannot resume S1 by exact UUID or title
    gw2.route_message(&dm_message("999", "u2", &format!("/resume {s1_id}")))
        .await
        .unwrap();
    let idor_reply = sent2.lock().unwrap().last().unwrap().1.clone();
    assert!(
        idor_reply.contains("无访问权限") || idor_reply.contains("其他聊天"),
        "expected IDOR refusal, got: {idor_reply}"
    );
    assert_ne!(
        sessions2.get_session("telegram:999").await.unwrap().id,
        s1_id
    );

    // Even same user u1 in a different chat 301 cannot resume chat 300's session without `all`
    gw2.route_message(&dm_message("301", "u1", &format!("/resume {s1_id}")))
        .await
        .unwrap();
    let cross_chat_reply = sent2.lock().unwrap().last().unwrap().1.clone();
    assert!(
        cross_chat_reply.contains("无访问权限") || cross_chat_reply.contains("其他聊天"),
        "expected cross-chat refusal, got: {cross_chat_reply}"
    );

    // Legitimate switch via `/resume 1` in chat 300
    gw2.route_message(&dm_message("300", "u1", "/resume"))
        .await
        .unwrap();
    gw2.route_message(&dm_message("300", "u1", "/resume 1"))
        .await
        .unwrap();
    let switch_reply = sent2.lock().unwrap().last().unwrap().1.clone();
    assert!(
        switch_reply.contains("已恢复会话 `S1`") && switch_reply.contains("1 条用户消息"),
        "got: {switch_reply}"
    );

    // Logical identity switched (NOT copied onto S2's id!)
    let active = sessions2.get_session("telegram:300").await.unwrap();
    assert_eq!(active.id, s1_id);
    assert_eq!(active.title.as_deref(), Some("S1"));

    // Runtime overrides cleared on switch
    assert_eq!(
        gw2.effective_model_for_session("telegram", "300", "u1")
            .await,
        None
    );

    // S2 DB row ended, S1 DB row reopened, route points to S1
    assert_eq!(
        store.row(&s2_id).unwrap().summary.end_reason.as_deref(),
        Some("session_switch")
    );
    assert_eq!(store.row(&s1_id).unwrap().summary.ended_at, None);
    assert_eq!(
        store.route("telegram:300").unwrap().logical_session_id,
        s1_id
    );

    // Next turn recalls S1's ALPHA-SECRET history
    gw2.route_message(&dm_message("300", "u1", "what did we remember?"))
        .await
        .unwrap();
    let next_reply = sent2.lock().unwrap().last().unwrap().1.clone();
    assert!(next_reply.contains("ALPHA-SECRET"), "got: {next_reply}");
}

#[tokio::test]
async fn p1_7_hydration_follows_updated_defaults_while_explicit_override_wins() {
    let store = FakePersistentStore::default();
    let make_gw_with_cfg = |cfg: GatewayConfig, store: FakePersistentStore| async move {
        let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
        let mut dm = DmManager::with_pair_behavior();
        dm.authorize_user("u1");
        dm.authorize_user("u2");
        let gw = Arc::new(Gateway::new(Arc::clone(&sessions), dm, cfg));
        let (adapter, _sent) = RecordingAdapter::new("telegram");
        gw.register_adapter("telegram", adapter).await;
        gw.set_session_store(Arc::new(store.clone())).await;

        let observed = Arc::new(Mutex::new(Vec::<(
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        )>::new()));
        let obs_h = Arc::clone(&observed);
        let store_h = store.clone();
        gw.set_message_handler_with_context(Arc::new(move |mut messages, ctx| {
            let obs = Arc::clone(&obs_h);
            let store_inner = store_h.clone();
            Box::pin(async move {
                let logical_id = ctx.logical_session_id.clone().unwrap();
                obs.lock().unwrap().push((
                    ctx.session_key.clone(),
                    ctx.model.clone(),
                    ctx.model_override.clone(),
                    ctx.service_tier.clone(),
                    ctx.service_tier_override.clone(),
                ));
                messages.push(Message::assistant("ok"));
                store_inner.persist_turn(
                    &ctx.session_key,
                    &logical_id,
                    &ctx.platform,
                    &ctx.chat_id,
                    &ctx.user_id,
                    messages,
                    PersistedSessionOverrides {
                        model: ctx.model_override.clone(),
                        provider: ctx.provider.clone(),
                        personality: ctx.personality.clone(),
                        service_tier: ctx.service_tier_override.clone(),
                        reasoning: ctx.reasoning,
                        yolo: ctx.yolo,
                    },
                );
                Ok("ok".into())
            })
        }))
        .await;
        (gw, observed)
    };

    let (gw1, obs1) = make_gw_with_cfg(
        GatewayConfig {
            model: Some("default-a".into()),
            service_tier: Some("flex".into()),
            ..GatewayConfig::default()
        },
        store.clone(),
    )
    .await;

    gw1.route_message(&dm_message("901", "u1", "plain default turn"))
        .await
        .unwrap();
    gw1.route_message(&dm_message("902", "u2", "/model explicit-m --session"))
        .await
        .unwrap();
    gw1.route_message(&dm_message("902", "u2", "/fast priority"))
        .await
        .unwrap();
    gw1.route_message(&dm_message("902", "u2", "explicit override turn"))
        .await
        .unwrap();

    assert_eq!(
        obs1.lock().unwrap()[0],
        (
            "telegram:901".into(),
            Some("default-a".into()),
            None,
            Some("flex".into()),
            None,
        )
    );
    assert_eq!(store.route("telegram:901").unwrap().overrides.model, None);
    assert_eq!(
        store.route("telegram:901").unwrap().overrides.service_tier,
        None
    );
    assert_eq!(
        store
            .route("telegram:902")
            .unwrap()
            .overrides
            .model
            .as_deref(),
        Some("explicit-m")
    );
    assert_eq!(
        store
            .route("telegram:902")
            .unwrap()
            .overrides
            .service_tier
            .as_deref(),
        Some("priority")
    );

    // Restart with changed defaults and hydrate.
    let (gw2, obs2) = make_gw_with_cfg(
        GatewayConfig {
            model: Some("default-b".into()),
            service_tier: Some("auto".into()),
            ..GatewayConfig::default()
        },
        store.clone(),
    )
    .await;
    assert_eq!(gw2.hydrate_from_session_store().await.unwrap(), 2);

    gw2.route_message(&dm_message("901", "u1", "follow new defaults"))
        .await
        .unwrap();
    gw2.route_message(&dm_message("902", "u2", "keep explicit overrides"))
        .await
        .unwrap();

    let seen2 = obs2.lock().unwrap().clone();
    assert_eq!(
        seen2[0],
        (
            "telegram:901".into(),
            Some("default-b".into()),
            None,
            Some("auto".into()),
            None,
        )
    );
    assert_eq!(
        seen2[1],
        (
            "telegram:902".into(),
            Some("explicit-m".into()),
            Some("explicit-m".into()),
            Some("priority".into()),
            Some("priority".into()),
        )
    );
}

#[tokio::test]
async fn p0_3_is_turn_context_current_rejects_stale_turn_after_mid_turn_new_and_resume() {
    let store = FakePersistentStore::default();
    let sessions = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("u1");
    let gw = Arc::new(Gateway::new(
        Arc::clone(&sessions),
        dm,
        GatewayConfig::default(),
    ));
    let (adapter, sent) = RecordingAdapter::new("telegram");
    gw.register_adapter("telegram", adapter).await;
    gw.set_session_store(Arc::new(store.clone())).await;

    let turn_started = Arc::new(tokio::sync::Notify::new());
    let release_turn = Arc::new(tokio::sync::Notify::new());
    let current_checks = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
    let last_ctx = Arc::new(Mutex::new(None::<hermes_gateway::GatewayRuntimeContext>));

    let gw_h = Arc::clone(&gw);
    let store_h = store.clone();
    let started_h = Arc::clone(&turn_started);
    let release_h = Arc::clone(&release_turn);
    let checks_h = Arc::clone(&current_checks);
    let last_ctx_h = Arc::clone(&last_ctx);
    gw.set_message_handler_with_context(Arc::new(move |mut messages, ctx| {
        let gw_inner = Arc::clone(&gw_h);
        let store_inner = store_h.clone();
        let started = Arc::clone(&started_h);
        let release = Arc::clone(&release_h);
        let checks = Arc::clone(&checks_h);
        let last_ctx_inner = Arc::clone(&last_ctx_h);
        Box::pin(async move {
            let last_user = messages
                .iter()
                .rev()
                .find(|m| m.role == MessageRole::User)
                .and_then(|m| m.content.clone())
                .unwrap_or_default();
            *last_ctx_inner.lock().unwrap() = Some(ctx.clone());
            if last_user.starts_with("block-") {
                started.notify_one();
                release.notified().await;
            }
            let still_current = gw_inner.is_turn_context_current(&ctx).await;
            checks
                .lock()
                .unwrap()
                .push((last_user.clone(), still_current));
            if still_current {
                let logical_id = ctx.logical_session_id.clone().unwrap();
                messages.push(Message::assistant("ok"));
                store_inner.persist_turn(
                    &ctx.session_key,
                    &logical_id,
                    &ctx.platform,
                    &ctx.chat_id,
                    &ctx.user_id,
                    messages,
                    PersistedSessionOverrides::default(),
                );
            }
            Ok("ok".into())
        })
    }))
    .await;

    // Establish Session 1 with title "S1".
    gw.route_message(&dm_message("950", "u1", "seed-s1"))
        .await
        .unwrap();
    let s1_id = sessions.get_session("telegram:950").await.unwrap().id;
    gw.route_message(&dm_message("950", "u1", "/title S1"))
        .await
        .unwrap();

    // Mid-turn `/new` must invalidate the in-flight S1 turn context.
    let gw_t1 = Arc::clone(&gw);
    let h1 = tokio::spawn(async move {
        gw_t1
            .route_message(&dm_message("950", "u1", "block-new"))
            .await
            .unwrap();
    });
    turn_started.notified().await;
    gw.route_message(&dm_message("950", "u1", "/new"))
        .await
        .unwrap();
    let s2_id = sessions.get_session("telegram:950").await.unwrap().id;
    assert_ne!(s1_id, s2_id);
    release_turn.notify_one();
    h1.await.unwrap();

    assert_eq!(
        store.route("telegram:950").unwrap().logical_session_id,
        s2_id
    );
    assert_eq!(
        store.row(&s1_id).unwrap().summary.end_reason.as_deref(),
        Some("session_reset")
    );

    // Seed S2, then verify mid-turn `/resume S1` is rejected by busy_policy without
    // interrupting S2, and once idle `/resume S1` switches back and invalidates the S2 context.
    gw.route_message(&dm_message("950", "u1", "seed-s2"))
        .await
        .unwrap();
    let gw_t2 = Arc::clone(&gw);
    let h2 = tokio::spawn(async move {
        gw_t2
            .route_message(&dm_message("950", "u1", "block-resume"))
            .await
            .unwrap();
    });
    turn_started.notified().await;
    gw.route_message(&dm_message("950", "u1", "/resume S1"))
        .await
        .unwrap();
    {
        let messages_sent = sent.lock().unwrap();
        assert!(
            messages_sent
                .iter()
                .any(|(_, text)| text.contains("正在处理中") && text.contains("/resume")),
            "mid-turn /resume should be rejected with Chinese busy notice; got: {:?}",
            *messages_sent
        );
    }
    release_turn.notify_one();
    h2.await.unwrap();

    let s2_ctx = last_ctx
        .lock()
        .unwrap()
        .clone()
        .expect("captured S2 context");
    assert!(gw.is_turn_context_current(&s2_ctx).await);

    gw.route_message(&dm_message("950", "u1", "/resume S1"))
        .await
        .unwrap();
    assert!(!gw.is_turn_context_current(&s2_ctx).await);
    assert_eq!(
        store.route("telegram:950").unwrap().logical_session_id,
        s1_id
    );
    assert_eq!(
        store.row(&s2_id).unwrap().summary.end_reason.as_deref(),
        Some("session_switch")
    );
    assert_eq!(
        *current_checks.lock().unwrap(),
        vec![
            ("seed-s1".into(), true),
            ("block-new".into(), false),
            ("seed-s2".into(), true),
            ("block-resume".into(), true),
        ]
    );
}
