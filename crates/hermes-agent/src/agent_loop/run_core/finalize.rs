#[derive(PartialEq, Eq)]
enum NoProgressDecision {
    Retry,
    Correct,
    Terminate,
}

fn is_deferral_narration(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let first_sentence = lower
        .lines()
        .flat_map(|line| line.split(['.', '!', '?']))
        .find(|sentence| !sentence.trim().is_empty())
        .unwrap_or_default()
        .trim();
    if first_sentence.starts_with("let me know") || first_sentence.starts_with("i will note") {
        return false;
    }
    [
        "i will",
        "i'll",
        "let me",
        "i'm going to",
        "i can",
        "i should",
        "i would",
        "proceeding",
        "next i",
        "report back shortly",
    ]
    .iter()
    .any(|marker| {
        first_sentence.starts_with(marker)
            && first_sentence
                .get(marker.len()..)
                .is_some_and(|tail| tail.starts_with(|ch: char| !ch.is_ascii_alphanumeric()))
    }) || ["我将", "接下来我", "马上处理"]
        .iter()
        .any(|marker| first_sentence.starts_with(marker))
}

fn normalized_narration(text: &str) -> String {
    let chars: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let mut tokens = Vec::new();
    let mut ascii = String::new();
    let mut cjk = Vec::new();
    let flush_ascii = |ascii: &mut String, tokens: &mut Vec<String>| {
        if !ascii.is_empty() {
            tokens.push(std::mem::take(ascii));
        }
    };
    let flush_cjk = |cjk: &mut Vec<char>, tokens: &mut Vec<String>| {
        if cjk.len() == 1 {
            tokens.push(cjk[0].to_string());
        } else {
            tokens.extend(cjk.windows(2).map(|pair| pair.iter().collect()));
        }
        cjk.clear();
    };
    for ch in chars {
        if is_cjk(ch) {
            flush_ascii(&mut ascii, &mut tokens);
            cjk.push(ch);
        } else if ch.is_alphanumeric() {
            flush_cjk(&mut cjk, &mut tokens);
            ascii.push(ch);
        } else {
            flush_ascii(&mut ascii, &mut tokens);
            flush_cjk(&mut cjk, &mut tokens);
        }
    }
    flush_ascii(&mut ascii, &mut tokens);
    flush_cjk(&mut cjk, &mut tokens);
    tokens.join(" ")
}

fn is_cjk(ch: char) -> bool {
    matches!(ch as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
}

fn token_jaccard(left: &str, right: &str) -> f64 {
    let left: HashSet<&str> = left.split_whitespace().collect();
    let right: HashSet<&str> = right.split_whitespace().collect();
    let union = left.union(&right).count();
    if union == 0 {
        return 1.0;
    }
    left.intersection(&right).count() as f64 / union as f64
}

fn normalized_tool_fingerprint(tool_calls: &[ToolCall]) -> Option<String> {
    let mut fingerprints = Vec::with_capacity(tool_calls.len());
    for call in tool_calls {
        let arguments = serde_json::from_str::<Value>(&call.function.arguments)
            .map(|value| serde_json::to_string(&value).unwrap_or_default())
            .unwrap_or_else(|_| call.function.arguments.split_whitespace().collect());
        fingerprints.push(format!("{}:{arguments}", call.function.name.trim()));
    }
    (!fingerprints.is_empty()).then(|| fingerprints.join("|"))
}

#[test]
fn deferral_detection_ignores_completed_followup_and_requires_sentence_lead() {
    assert!(!is_deferral_narration(
        "Done. Let me know if you need more."
    ));
    assert!(!is_deferral_narration(
        "The notes say I will proceed tomorrow."
    ));
    assert!(!is_deferral_narration("The tokenized output is complete."));
    assert!(is_deferral_narration("I will proceed now."));
}

#[test]
fn chinese_narration_uses_character_bigrams_for_similarity() {
    let near_a = normalized_narration("我将立即检查这个仓库并修复当前发现的问题然后运行完整测试确认所有功能正常并确保每项改动都经过验证并记录结果");
    let near_b = normalized_narration("我将立即检查此仓库并修复当前发现的问题然后运行完整测试确认所有功能正常并确保每项改动都经过验证并记录结果");
    let different = normalized_narration("今天的天气非常晴朗适合散步并欣赏海边的日落景色");
    assert!(token_jaccard(&near_a, &near_b) >= 0.9);
    assert!(token_jaccard(&near_a, &different) < 0.2);
}

impl AgentLoop {
    fn repeated_tool_call_limit_reached(state: &mut RunLoopState, tool_calls: &[ToolCall]) -> bool {
        let Some(fingerprint) = normalized_tool_fingerprint(tool_calls) else {
            return false;
        };
        if state.last_tool_call_fingerprint.as_deref() == Some(&fingerprint) {
            state.repeated_tool_call_count = state.repeated_tool_call_count.saturating_add(1);
        } else {
            state.last_tool_call_fingerprint = Some(fingerprint);
            state.repeated_tool_call_count = 1;
        }
        state.repeated_tool_call_count >= 3
    }

    /// Handles a turn whose assistant response has no tool calls.
    /// Returns `Some(AgentResult)` when the loop finishes naturally, or `None`
    /// when a continuation / finalizer / objective-guard retry was injected.
    async fn handle_no_tool_calls_turn(
        &self,
        state: &mut RunLoopState,
        mode: &RunMode,
        assistant_msg: &Message,
        history_includes_tool: bool,
    ) -> Option<AgentResult> {
        if self.maybe_retry_codex_ack(state, assistant_msg, history_includes_tool) {
            return None;
        }
        Self::restore_fallback_visible_text(state, assistant_msg);
        if self.maybe_retry_finalizers(state, assistant_msg) {
            return None;
        }
        if Self::intent_action_is_incomplete(state, assistant_msg) {
            return Some(
                self.finish_incomplete(
                    state,
                    mode,
                    "The requested action was not completed after two execution retries.",
                )
                .await,
            );
        }
        if state.execution_required_intent
            && is_deferral_narration(assistant_msg.content.as_deref().unwrap_or_default())
            && !assistant_response_has_execution_evidence(
                &assistant_msg
                    .content
                    .as_deref()
                    .unwrap_or_default()
                    .to_ascii_lowercase(),
            )
        {
            if state.finalizer_action_execution_retries >= FINALIZER_ACTION_EXECUTION_MAX_RETRIES {
                return Some(
                    self.finish_incomplete(
                        state,
                        mode,
                        "The requested action was not completed after two execution retries.",
                    )
                    .await,
                );
            }
            state.finalizer_action_execution_retries =
                state.finalizer_action_execution_retries.saturating_add(1);
            state.ctx.add_message(Message::system(
                "[SYSTEM] The user requested an action. Do not narrate intent; execute it now with a concrete tool call, or state the specific blocker.",
            ));
            state.ctx.add_message(Message::user(
                "Continue by taking the requested action now.",
            ));
            return None;
        }
        let no_progress = Self::record_no_progress_narration(state, assistant_msg);
        if let Some(reason) = no_progress {
            match reason {
                NoProgressDecision::Retry => {
                    state.ctx.add_message(Message::system(
                        "[SYSTEM] The user requested an action. Do not narrate intent; execute it now with a concrete tool call, or state the specific blocker.",
                    ));
                    state.ctx.add_message(Message::user(
                        "Continue by taking the requested action now.",
                    ));
                    return None;
                }
                NoProgressDecision::Correct => {
                    state.ctx.add_message(Message::system(
                        "[SYSTEM] No progress has been made. Take a concrete action with a tool now, or state the specific blocker; do not repeat narration.",
                    ));
                    state.ctx.add_message(Message::user(
                        "Continue with a concrete tool action or explain the blocker.",
                    ));
                    return None;
                }
                NoProgressDecision::Terminate => {
                    return Some(self.finish_incomplete(
                        state,
                        mode,
                        "Stopped because the assistant repeated the same narration without making tool progress.",
                    ).await);
                }
            }
        }
        state.reset_finalizer_retries();
        if self.maybe_retry_objective_guard(state, assistant_msg) {
            return None;
        }
        Some(self.finish_naturally(state, mode, assistant_msg).await)
    }

    fn intent_action_is_incomplete(state: &RunLoopState, assistant_msg: &Message) -> bool {
        state.execution_required_intent
            && is_deferral_narration(assistant_msg.content.as_deref().unwrap_or_default())
            && state.finalizer_action_execution_retries >= FINALIZER_ACTION_EXECUTION_MAX_RETRIES
            && !assistant_response_has_execution_evidence(
                &assistant_msg
                    .content
                    .as_deref()
                    .unwrap_or_default()
                    .to_ascii_lowercase(),
            )
    }

    fn record_no_progress_narration(
        state: &mut RunLoopState,
        assistant_msg: &Message,
    ) -> Option<NoProgressDecision> {
        let current = normalized_narration(assistant_msg.content.as_deref().unwrap_or_default());
        if current.is_empty() {
            return None;
        }
        match state.no_progress_narration.as_deref() {
            Some(previous) if token_jaccard(previous, &current) >= 0.9 => {
                state.no_progress_narration_count =
                    state.no_progress_narration_count.saturating_add(1);
            }
            _ => {
                state.no_progress_narration = Some(current);
                state.no_progress_narration_count = 1;
                state.no_progress_correction_sent = false;
            }
        }
        if state.no_progress_correction_sent {
            return Some(NoProgressDecision::Terminate);
        }
        if state.no_progress_narration_count < 3 {
            // Intent-only narration must not finish the turn, otherwise
            // repeats can never be observed by the breaker.
            if is_deferral_narration(assistant_msg.content.as_deref().unwrap_or_default()) {
                return Some(NoProgressDecision::Retry);
            }
            return None;
        }
        state.no_progress_correction_sent = true;
        Some(NoProgressDecision::Correct)
    }

    fn maybe_retry_codex_ack(
        &self,
        state: &mut RunLoopState,
        assistant_msg: &Message,
        history_includes_tool: bool,
    ) -> bool {
        if !state.tool_schemas.is_empty()
            && state.codex_ack_continuations < 2
            && looks_like_codex_intermediate_ack(
                &state.task_hint,
                assistant_msg.content.as_deref().unwrap_or(""),
                history_includes_tool,
            )
        {
            state.codex_ack_continuations += 1;
            state
                .ctx
                .add_message(Message::user(CODEX_CONTINUE_USER_MESSAGE));
            return true;
        }
        false
    }

    fn restore_fallback_visible_text(state: &mut RunLoopState, assistant_msg: &Message) {
        if !Self::assistant_visible_text_after_think_blocks(assistant_msg) {
            if let Some(fallback) = state.last_content_with_tools.take() {
                if let Some(last) = state.ctx.get_messages_mut().last_mut() {
                    last.content = Some(fallback);
                }
            }
        }
    }

    fn maybe_retry_finalizers(&self, state: &mut RunLoopState, assistant_msg: &Message) -> bool {
        if self.config.quiet_mode {
            return false;
        }
        let content = assistant_msg.content.as_deref().unwrap_or_default();
        if self.maybe_retry_web_or_workspace_finalizer(
            &mut state.ctx,
            content,
            state.finalizers_apply,
            &mut state.finalizer_web_research_retries,
            &mut state.finalizer_google_workspace_retries,
        ) {
            return true;
        }
        if self.maybe_retry_focus_or_repo_finalizer(
            &mut state.ctx,
            content,
            state.finalizers_apply,
            &mut state.finalizer_task_focus_retries,
            &mut state.finalizer_repo_research_plan_retries,
        ) {
            return true;
        }
        if self.maybe_retry_evidence_finalizer(state, content) {
            return true;
        }
        if self.maybe_retry_output_quality_finalizer(state, content) {
            return true;
        }
        self.maybe_retry_action_execution_finalizer(state, content)
    }

    fn maybe_retry_evidence_finalizer(&self, state: &mut RunLoopState, content: &str) -> bool {
        if self.config.isolated
            || !finalizer_claim_requires_evidence_retry(
                state.ctx.get_messages(),
                content,
                state.finalizer_evidence_retries,
            )
        {
            return false;
        }
        state.finalizer_evidence_retries = state.finalizer_evidence_retries.saturating_add(1);
        state.ctx.add_message(Message::system(
            "[SYSTEM] Finalizer evidence contract: include explicit evidence lines and confidence calibration.\n\
             Required format:\n\
             - confidence=<high|medium|low>\n\
             - file=<absolute-or-repo-path>\n\
             - cmd=<verification command or exact probe>\n\
             - every file/path evidence marker must refer to a path that exists now\n\
             If evidence is missing, state `objective_state=unproven` and blockers.",
        ));
        state.ctx.add_message(Message::user(
            "Re-issue the final response with explicit evidence + confidence now.",
        ));
        true
    }

    fn maybe_retry_output_quality_finalizer(
        &self,
        state: &mut RunLoopState,
        content: &str,
    ) -> bool {
        if !finalizer_output_quality_requires_retry(content, state.finalizer_output_quality_retries)
        {
            return false;
        }
        state.finalizer_output_quality_retries =
            state.finalizer_output_quality_retries.saturating_add(1);
        self.emit_status(
            "lifecycle",
            "Detected templated/duplicated output; forcing concrete unique rewrite.",
        );
        state.ctx.add_message(Message::system(
            "[SYSTEM] Output quality contract: do not use placeholders or template filler.\n\
             Requirements:\n\
             - no unresolved placeholders (`[URL](URL)`, `(URL)`, `pack of authors`, `<insert...>`)\n\
             - no repeated list items or duplicated paragraphs\n\
             - provide concrete, unique, user-relevant items only; if unknown, mark as `UNPROVEN` instead of fabricating.",
        ));
        state.ctx.add_message(Message::user(
            "Re-issue the response now with concrete unique items and zero placeholders.",
        ));
        true
    }

    fn maybe_retry_action_execution_finalizer(
        &self,
        state: &mut RunLoopState,
        content: &str,
    ) -> bool {
        if !state.finalizers_apply
            || !state.execution_required_intent
            || !finalizer_action_execution_requires_retry(
                state.ctx.get_messages(),
                content,
                state.finalizer_action_execution_retries,
            )
        {
            return false;
        }
        state.finalizer_action_execution_retries =
            state.finalizer_action_execution_retries.saturating_add(1);
        self.emit_status(
            "lifecycle",
            "Detected intent narration without execution evidence; forcing action run.",
        );
        state.ctx.add_message(Message::system(
            "[SYSTEM] 执行约束：当前请求需要立即执行具体操作。\n\
             要求：\n\
             - 在本轮中直接调用相关工具（不要只描述打算做什么）\n\
             - 如遇阻塞，输出 `受阻：` 并写明具体命令/工具报错及下一步排查方案\n\
             - 最终回复需包含至少一条证据（`cmd=...` 或 `file=...`）。",
        ));
        state.ctx.add_message(Message::user(
            "请立即执行。不要只描述计划，请返回具体执行证据或明确说明受阻状态。",
        ));
        true
    }

    fn maybe_retry_objective_guard(
        &self,
        state: &mut RunLoopState,
        assistant_msg: &Message,
    ) -> bool {
        let (active, requires_analytics, deep_audit_required) =
            objective_guard_policy(state.ctx.get_messages());
        if !active {
            return false;
        }
        let assistant_text = assistant_msg.content.as_deref().unwrap_or_default();
        let max_guard_retries = if deep_audit_required {
            OBJECTIVE_DEEP_AUDIT_MAX_RETRIES
        } else {
            OBJECTIVE_GUARD_MAX_RETRIES
        };
        if objective_guard_satisfied(assistant_text, requires_analytics, deep_audit_required)
            || state.objective_guard_retries >= max_guard_retries
        {
            return false;
        }
        state.objective_guard_retries = state.objective_guard_retries.saturating_add(1);
        state
            .ctx
            .add_message(Message::system(objective_guard_retry_prompt(
                requires_analytics,
                deep_audit_required,
            )));
        state.ctx.add_message(Message::user(
            "Re-issue the final response with required verified sections now.",
        ));
        true
    }

    async fn finish_incomplete(
        &self,
        state: &mut RunLoopState,
        mode: &RunMode,
        reason: &str,
    ) -> AgentResult {
        state.ctx.add_message(Message::assistant(reason));
        state.replay.record(
            "session_end",
            serde_json::json!({
                "reason": "incomplete_no_progress",
                "detail": reason,
                "total_turns": state.total_turns,
                "session_cost_usd": state.session_cost_usd,
            }),
        );
        mode.emit_incomplete_reason(reason);
        self.emit_status("lifecycle", reason);
        mode.unmute_if_muted();
        let mut result = self.stopped_result(state);
        result.finished_naturally = false;
        result
    }

    async fn finish_naturally(
        &self,
        state: &mut RunLoopState,
        mode: &RunMode,
        assistant_msg: &Message,
    ) -> AgentResult {
        tracing::debug!("No tool calls in response, finishing naturally");
        if let Err(err) = self.append_objective_runtime_ledger(
            state.ctx.get_messages(),
            assistant_msg.content.as_deref().unwrap_or_default(),
            state.total_turns,
        ) {
            self.emit_status(
                "lifecycle",
                &format!("Objective runtime ledger append skipped: {}", err),
            );
        }
        let msgs = state.ctx.get_messages();
        let (u, a) = extract_last_user_assistant(msgs);
        self.memory_sync(&u, &a, &state.session_id, msgs);
        self.spawn_background_review(state.total_turns, &state.ctx, state.review_memory_at_end);
        self.memory_on_session_end(state.ctx.get_messages());
        Self::flush_ending_memory().await;
        state.replay.record(
            "session_end",
            serde_json::json!({
                "reason": "finished_naturally",
                "total_turns": state.total_turns,
                "session_cost_usd": state.session_cost_usd,
            }),
        );
        state
            .turn_meter
            .set_elapsed(state.run_meter_start.elapsed());
        let meter = std::mem::replace(
            &mut state.turn_meter,
            crate::resource_meter::TurnResourceMeter::new(),
        );
        self.finalize_turn_meter(meter);
        mode.unmute_if_muted();
        let mut result = self.stopped_result(state);
        result.finished_naturally = true;
        result
    }
}
