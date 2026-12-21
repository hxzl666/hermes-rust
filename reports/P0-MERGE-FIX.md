# P0 Merged Branch Fix Report (`p0/merged`)

- **Branch:** `p0/merged` (base merges: `8645d0f` ← `p0/acct2` `031c262`, `777b29c` ← `p0/acct3` `c994ca1`, on top of `p0/acct1` `2f37907` / `e9c5482`)
- **Fix Commit:** `60e6f425f004a700c71462acae66552fcf9cd9d1` (`60e6f42`) — `fix(p0-merged): align legacy gateway tests with merged W3/W4/W6 official Hermes behavior`
- **Scope:** `crates/hermes-gateway` only (4 test files touched; production code verified against official Hermes and left intact)
- **Verdict:** **PASS** — `770 passed; 0 failed; 0 ignored`

---

## Executive Summary

All 7 failing unit tests on `p0/merged` (initial run: `763 passed; 7 failed`) were caused by cross-workstream ownership boundaries during the parallel P0 split: each workstream intentionally updated runtime behavior to match official Hermes (W3 streaming edit-in-place, W4 `/approve [all] [session|always]`, W6 Telegram command menu priority & disabled-menu clearing), while legacy tests asserting the pre-P0 Reformed Agent behavior lived in files owned by other accounts (or outside the workstream's ownership matrix).

No production code regression was found in any of the 7 failures; every production path was audited against `official/` and the P0 specifications before updating the stale test expectations without weakening or removing any invariants.

---

## Detailed Failure-by-Failure Analysis

### 1. `gateway::tests::failed_stream_anchor_clears_pending_reply_before_retry`
- **Initial failure:**
  `crates/hermes-gateway/src/gateway/tests/reply_recovery.rs:844:5` — `assertion left == right failed` (`left: 1`, `right: 0` on `calls.load(Ordering::Relaxed)`).
- **Root cause (merge interaction):**
  `p0/acct2` commit `031c262` (merged in `8645d0f`, W3 Streaming Edit `A-P0-2`) removed the pre-W3 eager `"..."` placeholder send from `Gateway::route_streaming` (`crates/hermes-gateway/src/gateway/routing_send.rs`) to match official Hermes (`official/gateway/stream_consumer.py`), where no upfront `"..."` bubble is sent before tokens arrive. Previously, `FailThenOkAdapter` (`succeed_first: 0, fail_remaining: 1`) failed that pre-handler `"..."` send so the streaming handler was never invoked (`calls == 0`). Under W3, the handler runs (`calls == 1`) and the first preview anchor is sent via `flush_stream_preview` -> `send_message_tracked` only when streamed chunks cross `buffer_threshold` (24 chars); if the turn then fails, `route_streaming` calls `cleanup_streaming_preview` + `reply_finish` to clear the pending reply before retry.
- **Changed:** **Test** (`crates/hermes-gateway/src/gateway/tests/reply_recovery.rs:831-891`, commit `60e6f42`).
- **Justification & fix:**
  Official Hermes (`official/gateway/stream_consumer.py`) never sends an eager `"..."` anchor before invoking the agent (`AUDIT-A-session-streaming.md` Headline Blocker #2; `P0-acct2.md`). Updated the test handler to emit a real preview chunk (`>= 24` chars) so `flush_stream_preview` exercises a failing `send_message_tracked` anchor (`"Drafting the workshop outline sections now. ▉"`) on attempt 1, fails the turn, and verifies `active_stream_count() == 0` and `record_files(home.path()).is_empty()` before attempt 2 retries and delivers the 4 exact expected sends (failed preview anchor, error notice, retry preview anchor, final reply).

### 2. `gateway::tests::streaming_turns_record_recover_and_count_live_sends`
- **Initial failure:**
  `crates/hermes-gateway/src/gateway/tests/reply_recovery.rs:939:5` — `assertion failed: gw_fail.route_message(&incoming("stream fail")).await.is_err()`.
- **Root cause (merge interaction):**
  Same W3 change in `p0/acct2` commit `031c262` (merged in `8645d0f`). The test configured `FailThenOkAdapter` with `succeed_first: Mutex::new(1), fail_remaining: Mutex::new(10)` specifically so Call #1 (the pre-W3 eager `"..."` anchor) would succeed and Call #2 (the final `"failed stream reply"`) would fail and stay on disk for recovery. Without the eager `"..."` send, `"failed stream reply"` became Call #1 and unexpectedly succeeded.
- **Changed:** **Test** (`crates/hermes-gateway/src/gateway/tests/reply_recovery.rs:946`, commit `60e6f42`).
- **Justification & fix:**
  Per official Hermes `StreamConsumer` (`031c262`), no upfront `"..."` message is sent. Changed `succeed_first` from `1` to `0` so the live send of `"failed stream reply"` fails as intended, keeping all recovery assertions (`route_message().is_err()`, `simulate_restart() == 1`, `stream_reply_sends == MAX_SEND_ATTEMPTS`, `record_files().is_empty()`) completely intact.

### 3. `gateway::tests::runtime_controls::gateway_streaming_flushes_deferred_after_stream_finishes`
- **Initial failure:**
  `crates/hermes-gateway/src/gateway/tests/runtime_controls.rs:1845:9` — `assertion left == right failed`:
  `left: ["main-response", "💾 deferred-memory-update"]` vs `right: ["...", "main-response", "💾 deferred-memory-update"]`.
- **Root cause (merge interaction):**
  Same W3 change in `p0/acct2` commit `031c262` (merged in `8645d0f`). The test's streaming handler emits no chunks (`_on_chunk` unused) and returns `"main-response"` after queuing `"💾 deferred-memory-update"`. Under W3 (official Hermes), no `"..."` placeholder is emitted, so exact delivery order is `["main-response", "💾 deferred-memory-update"]`. (`p0/acct2` updated `routing_contract.rs` for the same change, but did not own `runtime_controls.rs`.)
- **Changed:** **Test** (`crates/hermes-gateway/src/gateway/tests/runtime_controls.rs:1834-1836`, commit `60e6f42`).
- **Justification & fix:**
  Aligned `expected` to `&["main-response", "💾 deferred-memory-update"]` per official Hermes `StreamConsumer` (`031c262`). All post-delivery ordering, `deferred_post_delivery_released` flag gating, and late-notification assertions remain identical.

### 4. `gateway::tests::runtime_controls::a_command_needing_confirmation_runs_once_after_its_requester_approves`
- **Initial failure:**
  `crates/hermes-gateway/src/gateway/tests/runtime_controls.rs:2247:5` — panicked with `ran git reset --hard HEAD~1` (expected `last_reply(&sent).contains("Only one-time approval")` after `/approve session`).
- **Root cause (merge interaction):**
  `p0/acct1` commit `e9c5482` (W4 Approvals `B-1 P0 #4`) implemented full official Hermes `/approve [all] [session|always]` support (`approval_commands.rs`, `approval_command_methods.rs`, `hermes_tools::gateway_approval::resolve_command`), intentionally replacing the pre-W4 Reformed Agent limitation in `slash_command_methods.rs:960` (`"Only one-time approval is available here: reply /approve."`). `runtime_controls.rs` was outside `acct1`'s ownership matrix and was not covered by the targeted `--lib approval` test filter.
- **Changed:** **Test** (`crates/hermes-gateway/src/gateway/tests/runtime_controls.rs:2242-2339`, commit `60e6f42`).
- **Justification & fix:**
  Official Hermes `official/gateway/slash_commands.py:1418-1439` (`_handle_approve_command`, Audit B Area 1 item 6) explicitly supports `/approve session` and `/approve always` across approval tiers. Preserved every existing assertion (`/deny` blocks execution, unused one-shot grant lapses on retry turn, `/new` drops pending request) and added explicit assertions verifying `/approve session` approves and executes the pending command, auto-approves matching commands for the remainder of the session without re-prompting, and is cleared by `/new`.

### 5. `platforms::telegram::gateway_polling::tests::gateway_polling_batches_updates_and_pauses_after_repeated_failures`
- **Initial failure:**
  `crates/hermes-gateway/src/platforms/telegram/gateway_polling_tests.rs:416:5` (via isolated subprocess check at `:271:9`) — `assertion failed: server.received_requests().await.expect("recorded HTTP requests").is_empty()`.
- **Root cause (merge interaction):**
  Cross-workstream interaction between `p0/acct3` commit `c994ca1` (merged in `777b29c`, W6 `B-3 P1 #5`) and `p0/acct1`-owned `gateway_polling_tests.rs`. Commit `c994ca1` updated `TelegramAdapter::register_command_menu` (`adapter_impl/core.rs:539-543`) so `command_menu_enabled: false` issues best-effort `POST /deleteMyCommands` for the 3 core scopes (`default`, `all_private_chats`, `all_group_chats`) on `adapter.start()` to clear stale menus (`w6_disabled_menu_calls_delete_my_commands_and_scope_loop_continues_on_error`, documented in `reports/P0-acct3.md` §4 Handoff #2). Because this polling test configured `command_menu_enabled: false, polling: false` and called `adapter.start()`, `server.received_requests()` received those 3 `/deleteMyCommands` calls instead of 0 requests.
- **Changed:** **Test** (`crates/hermes-gateway/src/platforms/telegram/gateway_polling_tests.rs:416-430`, commit `60e6f42`).
- **Justification & fix:**
  Per Audit B-3 P1 #5 (`AUDIT-B-approvals-media-menu.md:261-262,280`) and `c994ca1`, `command_menu_enabled: false` intentionally clears previously registered BotCommands via 3 `POST /deleteMyCommands` calls. Replaced `.is_empty()` with strict assertions that `pre_poll_requests.len() == 3` and every request path is `"/deleteMyCommands"` — preserving the exact invariant that `polling: false` issues zero `/deleteWebhook` or `/getUpdates` requests while strictly verifying the 3-scope menu clear.

### 6. `platforms::telegram::tests::telegram_command_menu_prioritizes_and_caps_commands`
- **Initial failure:**
  `crates/hermes-gateway/src/platforms/telegram/tests.rs:311:5` — `assertion left == right failed`: `left: ["status", "model", "help"]`, `right: ["status", "model", "start"]`.
- **Root cause (merge interaction):**
  Cross-workstream interaction between `p0/acct3` commit `c994ca1` (merged in `777b29c`, W6 `B-3 P1 #4`) and `p0/acct1`-owned `tests.rs`. Commit `c994ca1` demoted `"start"` out of default menu priority and placed `"help"` first (`adapter_impl/core.rs:262-279`, documented in `reports/P0-acct3.md` §4 Handoff #1).
- **Changed:** **Test** (`crates/hermes-gateway/src/platforms/telegram/tests.rs:311`, commit `60e6f42`).
- **Justification & fix:**
  Official Hermes `official/hermes_cli/commands_platforms.py:114-118` defines `_TELEGRAM_MENU_PRIORITY = ("help", "new", "stop", "status", "resume", "model", ...)` with `"help"` ranked #1 and `"start"` excluded from default priority. Updated expected 3rd command from `"start"` to `"help"`.

### 7. `platforms::telegram::tests::telegram_start_registers_command_menu_for_core_scopes`
- **Initial failure:**
  `crates/hermes-gateway/src/platforms/telegram/tests.rs:345:13` — `assertion left == right failed`: `left: Some("help")`, `right: Some("start")`.
- **Root cause (merge interaction):**
  Same `p0/acct3` commit `c994ca1` (`777b29c`, W6 `B-3 P1 #4`) vs `p0/acct1`-owned `tests.rs` (documented in `reports/P0-acct3.md` §4 Handoff #1). With `command_menu_priority = ["status"]` and `max_commands = 2`, slot 0 is `"status"` and slot 1 is now the #1 default-priority command `"help"` instead of `"start"`.
- **Changed:** **Test** (`crates/hermes-gateway/src/platforms/telegram/tests.rs:347`, commit `60e6f42`).
- **Justification & fix:**
  Same official Hermes evidence (`official/hermes_cli/commands_platforms.py:114-118`). Updated expected `/commands/1/command` from `Some("start")` to `Some("help")`.

---

## Verification Results

Environment: `CARGO_HOME=/home/hatch/.cargo RUSTUP_HOME=/home/hatch/.rustup PATH=/home/hatch/.cargo/bin:$PATH CARGO_BUILD_JOBS=2` (offline only).

1. **Unit test suite (`hermes-gateway --features telegram --lib`):**
   ```bash
   cargo test --offline -p hermes-gateway --features telegram --lib
   ```
   Verbatim final result line:
   ```text
   test result: ok. 770 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 8.67s
   ```

2. **Compile & warning check (`hermes-gateway --features telegram`):**
   ```bash
   cargo check --offline -p hermes-gateway --features telegram
   ```
   Result:
   ```text
   Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.47s
   ```
   Exit code `0`, **0 errors, 0 warnings** (also verified `--lib --tests`: 0 errors, 0 warnings).

---

## Commits on `p0/merged`

- `60e6f425f004a700c71462acae66552fcf9cd9d1` (`60e6f42`) — `fix(p0-merged): align legacy gateway tests with merged W3/W4/W6 official Hermes behavior`
- Follow-up commit adding `reports/P0-MERGE-FIX.md`.
