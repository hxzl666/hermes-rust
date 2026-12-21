# P0-3 & P1-7 Fix Report — Stale-Turn Persistence Guard & Hydration Default Pinning

- **Branch:** `p0/merged`
- **Base commit:** `8369b1b`
- **Scope:** Strictly `P0-3` (stale turn persistence overwriting `/new`/`/resume` routing and reopening ended sessions) and `P1-7` (effective default model/service tier pinned as per-session overrides on hydration) from `reports/HERMES-P0-REVIEW.md`.

---

## 1. Root Cause Analysis

### P0-3 — Post-turn persistence could revert `/new`/`/resume` and reopen ended rows
1. **Unchecked post-turn persistence (`crates/hermes-cli/src/main/gateway_command.rs`)**:
   - Slash commands (`/new`, `/resume`) execute directly while an ordinary turn is active (`routing_methods.rs:167-189`), retiring the active `SessionGeneration`, rotating `SessionManager`'s logical session ID, and persisting the new route (`record_gateway_session_reset` / `record_gateway_session_switch`).
   - When the older in-flight turn finished, `persist_gateway_turn_result()` unconditionally wrote the captured `ctx.logical_session_id` back to `sessions.db` with no check that `ctx.session_generation` still owned `ctx.session_key`.
2. **Unconditional reopen & route overwrite (`crates/hermes-agent/src/session_persistence/session_io.rs`)**:
   - `SessionPersistence::persist_gateway_turn()` unconditionally called `upsert_session()`, then executed `UPDATE sessions SET ... ended_at = NULL, end_reason = NULL WHERE id = ?4` (reopening rows ended by `/new` or `/resume`), and then ran `upsert_gateway_routing_on_conn()` (reverting `gateway_routing.logical_session_id` back to the stale UUID and clearing the replacement route's `title` to `NULL` because `title` was `None` and `logical_session_id` changed).

### P1-7 — Config defaults pinned as per-session overrides on hydration
1. **Effective fallback values persisted as overrides**:
   - `Gateway::build_runtime_context()` (`crates/hermes-gateway/src/gateway/routing_send.rs`) computed effective execution fields `ctx.model = state.model.or(default_model)` and `ctx.service_tier = state.service_tier.or_else(|| normalize_service_tier(self.config.service_tier.as_deref()))`.
   - `persist_gateway_turn_result()` (`crates/hermes-cli/src/main/gateway_command.rs`) persisted `ctx.model` and `ctx.service_tier` into `gateway_routing.model` / `gateway_routing.service_tier`.
   - On restart, `Gateway::hydrate_persisted_sessions()` (`crates/hermes-gateway/src/gateway/lifecycle_methods.rs`) restored any non-null `route.model`/`route.service_tier` into `runtime_state`, turning old config defaults into sticky per-session overrides so subsequent config default changes no longer took effect on existing chats.

---

## 2. Fix Design

### P0-3 — Two-Layer Generation & Atomic Transaction Guard
1. **In-memory generation + logical-ID ownership check (`Gateway::is_turn_context_current`)**:
   - Added `Gateway::is_turn_context_current(&self, ctx: &GatewayRuntimeContext) -> bool` in `crates/hermes-gateway/src/gateway/lifecycle_methods.rs`.
   - When `ctx.session_generation` is present (all real gateway turns), it requires:
     1. `!generation.is_retired()` (immediately false as soon as `reset_session_for_command`, `switch_session_for_command`, idle expiry, or `remove_session` retires the generation), AND
     2. `self.session_manager.logical_session_id(session_key, generation).await` returns `Some(current_id)` matching `ctx.logical_session_id` (if set).
   - When `ctx.session_generation` is `None` (synthetic callers), it still rejects if `session_manager.get_session(session_key)` exists with a different logical ID.
   - `persist_gateway_turn_result` (`crates/hermes-cli/src/main/gateway_command.rs`) is now `async`, takes `&Gateway`, and checks `gateway.is_turn_context_current(ctx).await` before touching SQLite; if false, it skips persistence and returns `false`. Both `msg_handler` and `stream_handler` in `build_gateway_message_handlers_with_home` pass `&gateway_for_review` and await it.
2. **Atomic SQLite `IMMEDIATE` transaction guard (`SessionPersistence::persist_gateway_turn_if`)**:
   - Added `SessionPersistence::persist_gateway_turn_if(&self, route, result, model, still_current)` in `crates/hermes-agent/src/session_persistence/session_io.rs`, and delegated `persist_gateway_turn()` to `persist_gateway_turn_if(..., || true)`.
   - Inside `self.write_session(|tx| ...)` (which opens a `TransactionBehavior::Immediate` transaction serialized atomically against `record_gateway_session_reset` and `record_gateway_session_switch`):
     1. Evaluates `still_current()` (`|| generation.as_ref().is_none_or(|g| !g.is_retired())` from `persist_gateway_turn_result`) — catches mid-flight rotations even before the reset/switch transaction acquires SQLite's write lock and defends against ABA `/new` → `/resume old_id` races.
     2. Queries `SELECT logical_session_id FROM gateway_routing WHERE session_key = ?1`; if a row exists with a different `logical_session_id`, aborts as a no-op (`Ok(false)`), preserving the rotated route and its title.
     3. Queries `SELECT ended_at, end_reason FROM sessions WHERE id = ?1`; if either `ended_at` or `end_reason` is non-empty, aborts as a no-op (`Ok(false)`), keeping the ended session closed.
     4. Removed `ended_at = NULL, end_reason = NULL` from `persist_gateway_turn_if`'s origin `UPDATE sessions` statement so turn persistence can never reopen an ended session row (only explicit `/resume` via `record_gateway_session_switch` reopens a row).

### P1-7 — Explicit Override Fields Through Turn Context
1. **Separate explicit overrides from effective execution values (`GatewayRuntimeContext`)**:
   - Added `pub model_override: Option<String>` and `pub service_tier_override: Option<String>` (defaulting to `None`) to `GatewayRuntimeContext` in `crates/hermes-gateway/src/gateway.rs`.
   - Updated `Gateway::build_runtime_context()` in `crates/hermes-gateway/src/gateway/routing_send.rs` to populate:
     - `model`: `model_override.clone().or(default_model)` (effective model for turn execution)
     - `model_override`: `state.model` (explicit per-session override only)
     - `service_tier`: `service_tier_override.clone().or_else(|| normalize_service_tier(self.config.service_tier.as_deref()))` (effective tier for turn execution)
     - `service_tier_override`: `state.service_tier` (explicit per-session override only)
2. **Persist only explicit overrides**:
   - Updated `persist_gateway_turn_result()` (`crates/hermes-cli/src/main/gateway_command.rs`) to write `model: ctx.model_override.clone()` and `service_tier: ctx.service_tier_override.clone()` into `GatewayRoutingRow` (while still recording `Some(effective_model)` in `sessions.model` for transcript history).
   - Updated `crates/hermes-gateway/tests/session_resume_p0.rs` test harness (`make_gateway`) and `c2_sethome_never_creates_sessions_db_in_cwd_and_sqlite_store_hydrates_on_restart` to mirror explicit override persistence.

---

## 3. Files Changed

| File | Purpose |
|---|---|
| `crates/hermes-agent/src/session_persistence/session_io.rs` | Add `persist_gateway_turn_if` with atomic `IMMEDIATE` transaction checks (`still_current`, `gateway_routing.logical_session_id`, `sessions.ended_at`/`end_reason`); stop clearing `ended_at`/`end_reason` on turn save; delegate `persist_gateway_turn`. |
| `crates/hermes-agent/src/session_persistence/session_list_tests.rs` | Add DB-layer atomic persistence tests for P0-3 (`/new`, `/resume`, and ABA retired-generation predicate). |
| `crates/hermes-gateway/src/gateway.rs` | Add `model_override` and `service_tier_override` to `GatewayRuntimeContext`. |
| `crates/hermes-gateway/src/gateway/routing_send.rs` | Populate explicit `model_override` / `service_tier_override` separately from effective `model` / `service_tier` in `build_runtime_context`. |
| `crates/hermes-gateway/src/gateway/lifecycle_methods.rs` | Add `Gateway::is_turn_context_current(&self, ctx)` verifying non-retired generation and current `logical_session_id` ownership. |
| `crates/hermes-gateway/tests/session_resume_p0.rs` | Align mock handler to persist explicit overrides; add P0-3 mid-turn `/new` + `/resume` context invalidation test and P1-7 restart/hydration default-following vs explicit-override test. |
| `crates/hermes-cli/src/main/gateway_command.rs` | Guard `persist_gateway_turn_result` with `gateway.is_turn_context_current` + `persist_gateway_turn_if` (`!g.is_retired()`), persist `ctx.model_override`/`ctx.service_tier_override`, update both handler call sites, and add end-to-end SQLite + Gateway tests for P0-3 and P1-7. |
| `reports/P0-FIX-SESSION.md` | This report. |

---

## 4. Tests Added

- **hermes-agent** (`crates/hermes-agent/src/session_persistence/session_list_tests.rs`):
  - `p0_3_stale_turn_persistence_cannot_revert_reset_or_reopen_ended_session`
  - `p0_3_stale_turn_persistence_cannot_revert_resume_switch_or_bypass_retired_predicate`
- **hermes-gateway** (`crates/hermes-gateway/tests/session_resume_p0.rs`):
  - `p0_3_is_turn_context_current_rejects_stale_turn_after_mid_turn_new_and_resume`
  - `p1_7_hydration_follows_updated_defaults_while_explicit_override_wins`
- **hermes-cli** (`crates/hermes-cli/src/main/gateway_command.rs`):
  - `p0_3_mid_turn_new_prevents_stale_turn_from_reverting_route_title_or_reopening_ended_session`
  - `p0_3_mid_turn_resume_prevents_stale_turn_from_reverting_route_or_reopening_switched_session`
  - `p1_7_hydrated_session_follows_new_config_defaults_unless_explicitly_overridden`

---

## 5. Exact Commands & Verbatim Test Results

All tests were executed offline (`--offline`) with `CARGO_HOME=/home/hatch/.cargo RUSTUP_HOME=/home/hatch/.rustup PATH="/home/hatch/.cargo/bin:$PATH"`.

1. **hermes-agent — targeted session list & P0-3 persistence tests:**
   ```bash
   cargo test --offline -p hermes-agent --lib -- session_persistence::session_list_tests
   ```
   ```text
   running 12 tests
   test session_persistence::session_list_tests::a_directory_in_the_databases_place_is_an_error ... ok
   test session_persistence::session_list_tests::a_file_that_is_not_a_database_is_an_error ... ok
   test session_persistence::session_list_tests::a_store_an_older_build_made_is_listed_and_not_refused ... ok
   test session_persistence::session_list_tests::a_compressed_session_is_listed_once_as_its_live_conversation ... ok
   test session_persistence::session_list_tests::a_page_is_newest_first_without_tool_runs_and_names_where_the_next_starts ... ok
   test session_persistence::session_list_tests::no_database_is_an_empty_page_and_makes_none_and_no_table_is_an_empty_page ... ok
   test session_persistence::session_list_tests::only_the_preview_is_lost_when_the_first_message_cannot_be_read_or_starts_with_blanks ... ok
   test session_persistence::session_list_tests::offsets_drift_when_sessions_are_added_or_deleted_between_pages ... ok
   test session_persistence::session_list_tests::gateway_persistence_keys_by_logical_uuid_and_rotates_on_reset_without_overwriting ... ok
   test session_persistence::session_list_tests::a_store_that_fails_whilst_being_read_is_an_error_not_an_empty_page ... ok
   test session_persistence::session_list_tests::p0_3_stale_turn_persistence_cannot_revert_reset_or_reopen_ended_session ... ok
   test session_persistence::session_list_tests::p0_3_stale_turn_persistence_cannot_revert_resume_switch_or_bypass_retired_predicate ... ok

   test result: ok. 12 passed; 0 failed; 0 ignored; 0 measured; 1518 filtered out; finished in 0.39s
   ```

2. **hermes-agent — full `session_persistence` unit suite:**
   ```bash
   cargo test --offline -p hermes-agent --lib -- session_persistence
   ```
   ```text
   test result: ok. 130 passed; 0 failed; 0 ignored; 0 measured; 1400 filtered out; finished in 30.52s
   ```

3. **hermes-gateway — `session_resume_p0` integration suite:**
   ```bash
   cargo test --offline -p hermes-gateway --test session_resume_p0
   ```
   ```text
   running 5 tests
   test new_rotates_logical_id_ends_old_row_and_does_not_overwrite ... ok
   test c1_restart_preserves_history_logical_id_and_overrides ... ok
   test p0_3_is_turn_context_current_rejects_stale_turn_after_mid_turn_new_and_resume ... ok
   test p1_7_hydration_follows_updated_defaults_while_explicit_override_wins ... ok
   test b2_resume_list_search_switch_clears_overrides_and_refuses_cross_chat_idor ... ok

   test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.61s
   ```

4. **hermes-gateway — `session` unit tests:**
   ```bash
   cargo test --offline -p hermes-gateway --lib -- session
   ```
   ```text
   test result: ok. 85 passed; 0 failed; 0 ignored; 0 measured; 526 filtered out; finished in 1.63s
   ```

5. **hermes-cli — `gateway_command_cov_tests` (end-to-end SQLite + Gateway P0-3 & P1-7 tests):**
   ```bash
   cargo test --offline -p hermes-cli --bin reformed -- gateway_command_cov_tests
   ```
   ```text
   running 8 tests
   test gateway_command_cov_tests::ensure_starts_no_gateway_when_its_streams_stay_attached ... ok
   test gateway_command_cov_tests::gateway_command_recovery_and_shutdown_helpers_cover_error_paths ... ok
   test gateway_command_cov_tests::c2_sethome_never_creates_sessions_db_in_cwd_and_sqlite_store_hydrates_on_restart ... ok
   test gateway_command_cov_tests::p0_3_mid_turn_new_prevents_stale_turn_from_reverting_route_title_or_reopening_ended_session ... ok
   test gateway_command_cov_tests::p1_7_hydrated_session_follows_new_config_defaults_unless_explicitly_overridden ... ok
   test gateway_command_cov_tests::p0_3_mid_turn_resume_prevents_stale_turn_from_reverting_route_or_reopening_switched_session ... ok
   test gateway_command_cov_tests::sessions_auto_maintenance_prunes_with_and_without_vacuum ... ok
   test gateway_command_cov_tests::gateway_actions_clarify_callbacks_stream_chunks_and_up ... ok

   test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 239 filtered out; finished in 1.09s
   ```

6. **hermes-cli — broader `gateway` filter (noting pre-existing unrelated PID-doctor failures):**
   ```bash
   cargo test --offline -p hermes-cli --bin reformed -- gateway
   ```
   ```text
   test result: FAILED. 56 passed; 3 failed; 0 ignored; 0 measured; 188 filtered out; finished in 4.33s
   ```
   The 3 failures (`gateway_pid_repair_tests::doctor_distinguishes_missing_invalid_and_stale_pid_records`, `gateway_pid_repair_tests::leaves_an_unverified_or_replaced_gateway_record_alone`, `tests::env_profile_diagnostics::doctor_self_heal_removes_stale_gateway_pid_file`) are pre-existing PID/process-verification tests in `doctor_routes/gateway_pid.rs` unrelated to session persistence or hydration.
