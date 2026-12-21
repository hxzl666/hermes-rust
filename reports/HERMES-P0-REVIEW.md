# Hermes P0 Merged Branch Review (`p0/merged`)

- **Repository:** `/home/hatch/workspace/hermes-model-picker/src`
- **Range reviewed:** `p0-baseline..HEAD` (`3b47c39..8369b1b`, 56 files, +13,015 / -566)
- **Scope:** polling concurrency, approvals, streaming edit, media inbound/outbound, session persistence/resume/stop, commands menu
- **Method:** static diff/code audit against `official/` references and the P0 task cards, plus targeted gateway test execution
- **Verdict:** **DO NOT SHIP** — 3 P0 findings remain open, including a live-path feature regression (Telegram inbound media) and a persistence route/data-integrity race.

---

## Severity summary

| Severity | Count | Summary |
|---|---:|---|
| **P0** | 3 | Inbound Telegram media still dead in live polling; vision/STT only test-injected seams; post-turn persistence can undo `/new`/`/resume` route changes |
| **P1** | 7 | Approval card registration race/flaky E2E; approval authority config/direct-command gaps; streaming config dropped; byte-based CJK/MarkdownV2 chunking; dispatcher busy/stop queue gap; menu skill slug/platform + missing plugin/bundle entries; default model/service tier pinned as session overrides |

---

## P0 findings

### P0-1 — Telegram inbound media pipeline is still completely dead in the live poll loop (W5 / B-2 P0 #1)

**Files:**
- `crates/hermes-gateway/src/platforms/telegram/gateway_polling.rs:23-73` — local stale `telegram_should_batch_text()` and `telegram_gateway_message()`
- `crates/hermes-gateway/src/platforms/telegram/gateway_polling.rs:303-307` — live `route_telegram_message()` calls the stale local `telegram_gateway_message()`
- `crates/hermes-gateway/src/platforms/telegram/gateway_message.rs:154-179,446-495,535-592` — new payload parser, coalescer, and downloader that are never called by production code
- `crates/hermes-gateway/src/platforms/telegram/tests/media_p0.rs` and `conformance_tests.rs` — the only callers of the new functions

**Evidence:** `route_telegram_message()` at `gateway_polling.rs:303-307` still calls the old local function at `gateway_polling.rs:55-84`. That old function only checks `voice`/`photo`/`video` and emits plain placeholders; it never reads `document`/`sticker`/`audio`/`animation`/`video_note`, never calls `getFile`/`download_file_to_cache`, and never emits `[inbound_media ...]` carrier lines. New `parse_telegram_update_payload`, `TelegramMediaGroupCoalescer`, `telegram_gateway_message_with_downloads`, and the new `telegram_gateway_message` are only referenced by tests (`grep` shows no production caller).

**Impact:** Live Telegram behavior remains the original broken behavior:
- captionless document/sticker becomes `[unsupported message]`;
- caption-bearing photo/voice/document/video loses all attachment metadata (only caption text survives);
- no inbound file caching, size-limit notices, or album coalescing;
- `Gateway::parse_inbound_media_carrier_lines` never sees anything from live Telegram.

This means Audit B Area 2 P0 #1 is not closed despite the new helper tests passing.

**Required fix:** Delete the stale local converter/batcher from `gateway_polling.rs` and call `gateway_message::parse_telegram_update_payload` + `telegram_gateway_message_with_downloads` (or equivalent new converter) on the live update path; wire the coalescer into update dispatch; add a live `poll_gateway` media test (current tests call helpers directly).

---

### P0-2 — Inbound vision/STT enrichment is only a test seam, not a production pipeline (W5 / B-2 P0 #2)

**Files:**
- `crates/hermes-gateway/src/gateway/routing_send.rs:1678-1718` — `set_vision_enrichment_handler` / `set_transcription_enrichment_handler` are the only registration APIs
- `crates/hermes-gateway/src/gateway/routing_send.rs:1752-1943` — `enrich_incoming_media_message()`
- `crates/hermes-gateway/src/gateway/routing_send.rs:2076-2081` — `VisionEnrichmentOutcome::NativeImage { path }` only produces a filename note
- `crates/hermes-cli/src/main/gateway_command.rs` — no calls to either setter

**Evidence:** `grep` over the workspace finds no production call site for `set_vision_enrichment_handler` or `set_transcription_enrichment_handler`; only `media_p0.rs` registers them. In `enrich_incoming_media_message()`, when no handlers are registered (always in production), it either returns text unchanged (if carrier lines exist) or falls back to the old prefix-string stubs. When a handler returns `NativeImage`, the code pushes `"[vision_native_image: {basename}]"` into text rather than attaching image bytes/path to the agent turn. No real STT or vision backend is invoked anywhere in production.

**Impact:** Even after fixing P0-1, the agent still gets no actual image attachment, vision analysis, or voice transcription on Telegram. B-2 P0 #2 remains unimplemented outside offline test callbacks.

**Required fix:** Wire real vision/STT providers into gateway turn setup (or a platform capability that returns native media attachments), preserve cached path/native image payload through the turn context, and make at least one production integration path exercise the hooks (not only tests).

---

### P0-3 — Post-turn persistence can revert `/new`/`/resume` route changes and reopen ended sessions

**Files:**
- `crates/hermes-cli/src/main/gateway_command.rs:1623-1670` — `persist_gateway_turn_result()` builds route from captured `ctx.logical_session_id`/`ctx.session_key` with no current-generation check; called after every handler completion at `:1743` and `:1781`
- `crates/hermes-agent/src/session_persistence/session_io.rs:1009-1045` — `persist_gateway_turn()` calls `upsert_session()`, then `UPDATE sessions ... ended_at = NULL, end_reason = NULL`, then upserts `gateway_routing`
- `crates/hermes-agent/src/session_persistence/session_io.rs:1061-1210` — reset/switch helpers that correctly rotate route and end/or reopen rows
- `crates/hermes-gateway/src/gateway/routing_methods.rs:135-189` — slash commands (including `/new`, `/resume`) execute directly without claiming the active turn permit

**Evidence:** W1 makes slash commands reachable while an ordinary turn is active (`routing_methods.rs:167-189`). If `/new` or `/resume` runs mid-turn, `reset_session_for_command`/`switch_session_for_command` retire the old generation and persist a new route. When the still-running old turn returns, `persist_gateway_turn_result()` unconditionally calls `persist_gateway_turn` with the stale `ctx.logical_session_id`:
- `upsert_session()` writes the old turn result to the old session row;
- the `UPDATE sessions SET ended_at = NULL, end_reason = NULL WHERE id = old_id` reopens the row ended by `/new` or `/resume`;
- `upsert_gateway_routing_on_conn` overwrites `gateway_routing` for the chat back to the old logical session id (and clears the route title when the logical id changed).

**Impact:** A mid-turn `/new` can appear to be lost after restart; a `/resume` switch can silently revert to the prior session in `sessions.db`; an ended session row is reopened. This is a data-integrity/route-corruption regression at the intersection of W1 concurrency and W2 persistence.

**Required fix:** Before persisting a turn result, verify the captured generation still owns `session_key` (e.g. compare `session_manager.logical_session_id(session_key, generation)` to the captured logical id / require `with_current_generation`) and skip or redirect persistence if the session rotated. Also make reset/switch persistence atomic with respect to stale turn completions and add a mid-turn `/new` + `/resume` persistence test.

---

## P1 findings

### P1-1 — Approval card callback race: state/meta stored after card send; early tap is lost and E2E test flakes/fails

**Files:**
- `crates/hermes-gateway/src/platforms/telegram/adapter_impl/image_approval.rs:214-261` — `send_text_with_keyboard(...).await?` completes **before** `approval_state.insert(...)` and `store_approval_card_meta(...)`
- `crates/hermes-gateway/src/platforms/telegram/adapter_impl/image_approval.rs:302-325` — callback peeks `approval_state`; missing state ⇒ "Approval already resolved", no resolution

**Evidence:** A callback update can be fetched and dispatched before the send task has stored the card's `(session_key, request_id, card_chat)` state and metadata. The tap is answered with `"Approval already resolved"` while the pending request remains blocked until its timeout. This is reproducible in the added E2E test under normal parallel test load:
- `cargo test --offline -p hermes-gateway --features telegram --lib -- p0_` → 12 passed; **1 failed** (`w4_p0_1_live_poll_gateway_sends_card_and_midturn_tap_unblocks_running_turn`, timeout at `approval_p0.rs:990`)
- `cargo test --offline -p hermes-gateway --features telegram --lib -- w4_p0_` → 7 passed; **1 failed** (same test, 5.20s timeout)
- isolated run of that test passed repeatedly (~0.55s), confirming a timing race rather than deterministic functional failure.

**Impact:** Fast/parallel approval taps can be silently lost; the user sees a misleading "already resolved" alert and the command stays waiting despite a valid tap. The claimed "770 passed" verification is not stable under parallel execution.

**Required fix:** Reserve/insert `approval_state` and meta **before** sending the Telegram message (and roll back on send failure), or make callback lookup tolerate an in-flight send; re-run parallel approval suites to confirm stability.

---

### P1-2 — Approval actor policy is still not wired from config, and direct `/approve`/`/deny` dispatch still uses legacy semantics

**Files:**
- `crates/hermes-cli/src/main/gateway_access.rs:163-167` — production `ApprovalAuthority` sets only `requester_id`/`chat_type`; `approvers`, `approvers_only`, `slash_policy_enabled`, `user_allowed_commands` remain defaults (`gateway_approval.rs:140-155`)
- `crates/hermes-config/src/config/runtime_surface.rs:317-...` — `ApprovalConfig` has no `approvers`/`approvers_only` fields; no `allow_admin_from`/`user_allowed_commands` parsing in production config
- `crates/hermes-gateway/src/commands.rs:792-842` and `crates/hermes-gateway/src/gateway/slash_command_methods.rs:947-988` — legacy `/approve`/`/deny` parser and legacy `resolve_command_approval` still reject/resolve differently when reached directly (outside the live `try_handle_approval_slash_command` pre-hook)

**Evidence:** `ApprovalAuthority::check_actor` implements the official engine, but production never populates its policy fields. With empty `approvers` and `approvers_only=false`, a non-requester group member is always refused, whereas official default `approvers=["*"]` allows admitted members (subject to slash policy); configured approver lists/admin scopes are ignored. Direct `commands::handle_command("/approve all always")` still maps to `ResolveCommandApproval` with legacy parsing; `slash_command_methods.rs:959-960` still returns `"Only one-time approval is available here: reply /approve."` for `/approve session/always` if the pre-hook did not intercept.

**Impact:** Admin/approver configuration from official Hermes config is not honored; non-live command paths retain pre-P0 behavior; group approval semantics diverge from official defaults.

**Required fix:** Parse and pass `approvals.approvers`/`approvers_only` and platform slash access policy into `InteractiveApprovalRegistration`/`ApprovalAuthority`; route `commands::handle_command` approval branches through `approval_commands.rs` (or remove duplicate legacy parsing) and cover both live and direct dispatch in tests.

---

### P1-3 — Streaming configuration is silently dropped at CLI gateway construction

**Files:**
- `crates/hermes-cli/src/main/gateway_command.rs:193-211` — `RuntimeGatewayConfig { ... }` sets `streaming_enabled: config.streaming.enabled` but omits `streaming: config.streaming.clone()`, then uses `..RuntimeGatewayConfig::default()`
- `crates/hermes-gateway/src/gateway.rs:69-95` — `GatewayConfig.streaming: StreamConfig`
- `crates/hermes-config/src/streaming.rs:11-27` — user-configurable `edit_interval_ms`, `buffer_threshold`, `max_message_length`

**Evidence:** The CLI never copies `config.streaming` into `RuntimeGatewayConfig`; the gateway always uses `StreamConfig::default()` (`800ms`, `24 chars`, `4096`) even when `config.yaml` sets different streaming values. This is the Phase 0 S8 seam (`P0-TASK-SPLIT.md §2.2 S8`) that was never applied.

**Impact:** User streaming tuning is silently ignored; only the new hardcoded defaults work. If defaults regress later, no configured override is possible through `reformed gateway`.

**Required fix:** Add `streaming: config.streaming.clone()` (or explicit conversion) to `RuntimeGatewayConfig` construction and add a CLI wiring test.

---

### P1-4 — Streaming preview/non-streaming chunking is still byte-based before MarkdownV2 escaping

**Files:**
- `crates/hermes-gateway/src/platforms/telegram/adapter_impl.rs:356-388` — `split_message()` checks/breaks on UTF-8 **byte** length before rendering
- `crates/hermes-gateway/src/platforms/telegram/adapter_impl/text_delivery.rs:56-116` — `send_text_inner()` splits raw text then calls `outgoing_text_for_parse_mode()` per chunk
- `crates/hermes-gateway/src/platforms/telegram/adapter_impl/text_delivery.rs:196-211` — `edit_text()` clips over-limit rendered text with `"..."` instead of splitting/escaping safely
- `crates/hermes-gateway/src/stream.rs:634-680` — `get_preview_text()` bounds by UTF-16 code units

**Evidence:** A long CJK preview capped by `get_preview_text()` at 4096 UTF-16 units can be >12 KB UTF-8; `send_text_inner()` splits by bytes into ~3 separate Telegram messages while `send_message_tracked()` returns only the first message id. Subsequent edits update only the first anchor, leaving extra stale preview messages in chat (duplicate-bubble regression for long CJK responses). With MarkdownV2 enabled, escaping after splitting can exceed Telegram's 4096 limit and `edit_text()` silently clips the final answer with `"..."`.

**Impact:** W3's "one visible message/no duplicate bubbles" guarantee and final-content completeness fail for long CJK/MarkdownV2 responses; Audit P1-2 chunking parity remains unresolved.

**Required fix:** Split using UTF-16 **after** parse-mode escaping (or make `send_text_inner`/`edit_text` UTF-16/MarkdownV2-aware), and ensure preview sends produce only one trackable anchor (or delete all overflow preview chunks).

---

### P1-5 — Same-lane plain follow-ups bypass BusySessionCoordinator and are not cleared by `/stop`

**Files:**
- `crates/hermes-gateway/src/platforms/telegram/gateway_polling.rs:156-190` — `dispatch_message()` queues same-lane non-slash messages in `pending_lanes`; `handle_completed()` starts the next one after the active lane turn finishes
- `crates/hermes-gateway/src/gateway/slash_command_methods.rs:1576-1628` — `/stop` clears `BusySessionCoordinator` pending human messages, background tasks, and typing, but never clears `TelegramPollDispatcher.pending_lanes`
- `crates/hermes-gateway/src/platforms/telegram/gateway_polling.rs:16-21` — only slash commands bypass the lane; plain follow-ups do not reach busy handling

**Evidence:** Ordinary mid-turn follow-ups (interrupt/queue/steer modes) are held in the Telegram dispatcher's per-lane `VecDeque` instead of being dispatched to `Gateway`/`BusySessionCoordinator`. Therefore:
- default `interrupt` does not interrupt the active turn on a plain follow-up;
- `steer` does not inject into the running turn;
- `/stop` clears the busy coordinator queue but a follow-up already sitting in `pending_lanes` runs immediately after `/stop` finishes the active turn.

This violates Audit A D1 (busy input modes handled immediately) and B4/W2 queue-clearing semantics; the workstream report notes the first part as a known W1 limitation but the dispatcher queue/`/stop` interaction is not covered by tests.

**Required fix:** Route same-lane follow-ups through `Gateway::route_message` while a turn is active so `BusySessionCoordinator` owns interrupt/queue/steer, or explicitly flush/clear dispatcher `pending_lanes` on `/stop`/`/new` and align behavior with official busy semantics. Add tests for queued same-chat follow-up + `/stop` and interrupt/steer modes.

---

### P1-6 — Commands menu derives skill entries from `skill_name` instead of the routed command slug; platform filter is OS-based; plugin/bundle entries remain missing

**Files:**
- `crates/hermes-gateway/src/platforms/telegram/adapter_impl/core.rs:299-333` — `collect_installed_skill_menu_entries()` uses `entry.skill_name` for `raw_name`, not `entry.command`
- `crates/hermes-tools/src/tools/skill_commands.rs:174-199,266-277` — actual slash route is `entry.command = "/{slugify(skill.name)}"`
- `crates/hermes-tools/src/tools/skill_commands.rs:57-64` — `SkillCommandResolverConfig::default()` sets `platform = Some(std::env::consts::OS)`, not `"telegram"`
- `crates/hermes-gateway/src/platforms/telegram/adapter_impl/core.rs:299-505` — only installed skills are collected; plugin commands and skill bundles are not discovered (tests inject synthetic `DynamicMenuEntry` values)

**Evidence:** For a skill named `"My Helper"`, `slugify_skill_command_name` produces `my-helper` (routable as `/my_helper` after normalization), but `sanitize_bot_command_name("My Helper")` becomes `myhelper`; the menu advertises `/myhelper`, which `resolve_installed_skill_slash_command` cannot resolve (`normalize_selector("myhelper")` ≠ `my-helper`). The platform filter checks the host OS instead of Telegram eligibility, so Telegram-targeted/disabled skills can be mis-included/excluded. The report itself labels B-3 P1 #1 as PARTIAL because no plugin-command or skill-bundle registry is wired.

**Impact:** Common installed skills with spaces in their display name are un-runnable from the Telegram `/` menu; menu skill eligibility differs by host OS; plugin/skill-bundle commands never appear.

**Required fix:** Build menu names from `entry.command.trim_start_matches('/')` (the actual slug), use a Telegram platform filter, and implement (or explicitly scope out) plugin/bundle command enumeration with tests against real skill discovery rather than only synthetic entries.

---

### P1-7 — Effective default model/service tier is persisted as a per-session override and re-applied on hydration

**Files:**
- `crates/hermes-gateway/src/gateway/routing_send.rs:640-672` — `build_runtime_context()` sets `model: state.model.or(default_model)` and `service_tier: state.service_tier.or(config.service_tier)`
- `crates/hermes-cli/src/main/gateway_command.rs:1649-1661` — `persist_gateway_turn_result()` persists `ctx.model` and `ctx.service_tier` into `gateway_routing`
- `crates/hermes-gateway/src/gateway/lifecycle_methods.rs:284-299` — hydration restores non-null `route.model`/`route.service_tier` into `runtime_state`

**Evidence:** On every turn with no explicit session override, `ctx.model` is the current process default (or configured default) and `ctx.service_tier` is the configured default. Persisting those effective values into `model`/`service_tier` columns makes hydrate restore them as explicit session overrides. After a restart, changing `config.yaml`'s default model/service tier no longer affects existing chats; they remain pinned to the old defaults. The same happens for `/resume` target sessions that never had a session override.

**Impact:** Config default changes silently do not apply to existing/hydrated gateway sessions; persisted override state differs from actual user-selected overrides.

**Required fix:** Persist only explicit `runtime_state` override fields (e.g., `state.model`, `state.service_tier`, not effective fallback values) and keep defaults recomputed from config at turn time; add a restart test that changes the configured default model/tier and verifies hydrated sessions follow it.

---

## Verification notes

- Working tree at review start: clean on `p0/merged`, `HEAD` `8369b1b`.
- Targeted test run (real output):
  - `cargo test --offline -p hermes-gateway --features telegram --lib -- p0_` → `12 passed; 1 failed` (`w4_p0_1_live_poll_gateway_sends_card_and_midturn_tap_unblocks_running_turn`, timeout at `approval_p0.rs:990`).
  - `cargo test --offline -p hermes-gateway --features telegram --lib -- w4_p0_` → `7 passed; 1 failed` (same test, 5.20s timeout).
  - Isolated rerun of `w4_p0_1_live_poll_gateway_sends_card_and_midturn_tap_unblocks_running_turn` passed 3/3 (~0.58s) and with `RUST_LOG=trace` passed, indicating a timing race rather than a deterministic logic failure.
- No live Telegram Bot API/real-device verification was performed; findings above are from static code/diff analysis and the targeted test runs.

---

## Verdict

**DO NOT SHIP.** The branch does not satisfy the P0 exit criteria:
1. B-2 P0 #1/#2 inbound media/vision/STT are not live-wired (P0-1/P0-2).
2. W2 persistence can be corrupted/reverted by stale turn completion under the new W1 concurrency (P0-3).
3. The approval E2E flow has a reproducible callback-state race and the reported green suite is not stable under parallel execution (P1-1), with additional P1 gaps in authority config, streaming wiring/chunking, polling queue/stop semantics, menu discovery, and override persistence.
