//! Unit tests for gateway `/stop` subagent continuation cancellation hook.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use hermes_config::session::SessionConfig;

use super::{
    format_stop_continuation_outcome, Gateway, GatewayConfig, IncomingMessage,
    StopContinuationOutcome,
};
use crate::commands::GatewayCommandResult;
use crate::dm::DmManager;
use crate::session::SessionManager;
use crate::{GatewayError, ParseMode, PlatformAdapter};

struct CaptureAdapter(Arc<Mutex<Vec<String>>>);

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
        _chat_id: &str,
        text: &str,
        _parse_mode: Option<ParseMode>,
    ) -> Result<(), GatewayError> {
        self.0.lock().unwrap().push(text.to_string());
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
        "test"
    }
}

#[tokio::test]
async fn gateway_stop_command_invokes_continuation_handler_with_key_and_session_id() {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let seen_ids = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let session_mgr = Arc::new(SessionManager::new(SessionConfig::default()));
    let gw = Gateway::new(
        Arc::clone(&session_mgr),
        DmManager::with_pair_behavior(),
        GatewayConfig::default(),
    );
    gw.register_adapter("test", Arc::new(CaptureAdapter(Arc::clone(&sent))))
        .await;

    let seen_clone = Arc::clone(&seen_ids);
    gw.set_session_stop_continuation_handler(Arc::new(move |ids| {
        seen_clone.lock().unwrap().push(ids.to_vec());
        StopContinuationOutcome {
            pending_locked_ids: vec!["gw-live-2".to_string()],
            had_error: false,
        }
    }))
    .await;

    let session_key = session_mgr.compose_session_key("test", "chat-s3", "user-s3");
    let session = session_mgr
        .get_or_create_session("test", "chat-s3", "user-s3")
        .await;
    let incoming = IncomingMessage {
        platform: "test".into(),
        chat_id: "chat-s3".into(),
        user_id: "user-s3".into(),
        text: "/stop".into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    };

    let handled = gw
        .apply_command_result(
            &incoming,
            &session_key,
            GatewayCommandResult::StopAgent("Stopped.".into()),
            None,
            None,
        )
        .await
        .expect("apply StopAgent");
    assert!(handled);

    let recorded = seen_ids.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0], vec![session_key, session.id]);

    let replies = sent.lock().unwrap();
    assert!(
        replies[0].contains("Stopped.")
            && replies[0].contains("仍有 1 个后台子代理正在收尾并等待取消：gw-live-2"),
        "unexpected reply: {}",
        replies[0]
    );
}

#[test]
fn format_stop_continuation_outcome_covers_pending_error_and_clean_paths() {
    let pending = format_stop_continuation_outcome(&StopContinuationOutcome {
        pending_locked_ids: vec!["c1".into(), "c2".into()],
        had_error: true,
    });
    assert!(pending.contains("2 个后台子代理"));
    assert!(pending.contains("c1, c2"));

    let err = format_stop_continuation_outcome(&StopContinuationOutcome {
        pending_locked_ids: Vec::new(),
        had_error: true,
    });
    assert!(err.contains("无法更新持久化后台子代理记录"));

    let clean = format_stop_continuation_outcome(&StopContinuationOutcome::default());
    assert!(clean.is_empty());
}

#[tokio::test]
async fn stop_cancels_only_requesting_chat_tasks_and_preserves_other_chat_tasks() {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let session_mgr = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("user-a");
    dm.authorize_user("user-b");
    let gw = Gateway::new(Arc::clone(&session_mgr), dm, GatewayConfig::default());
    gw.register_adapter("test", Arc::new(CaptureAdapter(Arc::clone(&sent))))
        .await;

    let key_a = session_mgr.compose_session_key("test", "chat-a", "user-a");
    let key_b = session_mgr.compose_session_key("test", "chat-b", "user-b");
    session_mgr.get_or_create_session("test", "chat-a", "user-a").await;
    session_mgr.get_or_create_session("test", "chat-b", "user-b").await;

    let task_a = gw
        .background_tasks
        .submit_for_session(
            "bg_a".into(),
            "chat a work".into(),
            key_a.clone(),
            "test".into(),
            "chat-a".into(),
        )
        .unwrap();
    let task_b = gw
        .background_tasks
        .submit_for_session(
            "bg_b".into(),
            "chat b work".into(),
            key_b.clone(),
            "test".into(),
            "chat-b".into(),
        )
        .unwrap();

    // Queue both a human message and an internal wake on chat A
    {
        let mut busy = gw.busy_sessions.write().await;
        let src_a = crate::session_control::SessionSource::new("test", "chat-a", "dm")
            .with_user("user-a");
        busy.queue_message(
            &key_a,
            crate::session_control::MessageEvent::text("stale human follow-up", src_a.clone()),
        );
        let mut wake =
            crate::session_control::MessageEvent::text("delegation complete", src_a);
        wake.metadata
            .insert("internal_wake".into(), serde_json::Value::Bool(true));
        busy.queue_message(&key_a, wake);
    }

    let stop_a = IncomingMessage {
        platform: "test".into(),
        chat_id: "chat-a".into(),
        user_id: "user-a".into(),
        text: "/stop".into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    };
    gw.route_message(&stop_a).await.unwrap();

    assert_eq!(
        gw.background_tasks.get_status(&task_a),
        Some(crate::background::TaskStatus::Cancelled)
    );
    assert_eq!(
        gw.background_tasks.get_status(&task_b),
        Some(crate::background::TaskStatus::Running),
        "Chat B's background task must NOT be cancelled by Chat A's /stop"
    );

    // Human message discarded, internal wake preserved
    {
        let busy = gw.busy_sessions.read().await;
        assert_eq!(busy.pending_len(&key_a), 1);
        assert_eq!(
            busy.pending(&key_a).map(|e| e.text.as_str()),
            Some("delegation complete")
        );
    }

    let replies = sent.lock().unwrap();
    assert!(
        replies.last().unwrap().contains("已停止智能体任务"),
        "active /stop should confirm stopped, got: {:?}",
        replies.last()
    );
}

#[tokio::test]
async fn stop_while_idle_returns_distinct_no_active_reply() {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let session_mgr = Arc::new(SessionManager::new(SessionConfig::default()));
    let mut dm = DmManager::with_pair_behavior();
    dm.authorize_user("user-idle");
    let gw = Gateway::new(Arc::clone(&session_mgr), dm, GatewayConfig::default());
    gw.register_adapter("test", Arc::new(CaptureAdapter(Arc::clone(&sent))))
        .await;

    let stop_idle = IncomingMessage {
        platform: "test".into(),
        chat_id: "chat-idle".into(),
        user_id: "user-idle".into(),
        text: "/stop".into(),
        message_id: None,
        thread_id: None,
        is_dm: true,
    };
    gw.route_message(&stop_idle).await.unwrap();

    let replies = sent.lock().unwrap();
    assert_eq!(replies.len(), 1);
    assert!(
        replies[0].contains("没有正在运行的智能体任务"),
        "expected distinct idle reply, got: {}",
        replies[0]
    );
    assert!(!replies[0].contains("已停止智能体任务"));
}
