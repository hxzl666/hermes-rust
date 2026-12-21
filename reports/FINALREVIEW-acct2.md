# FINAL REVIEW — acct2 (read-only; no edits/commits/deploy to source)

HEAD reviewed: `c2bcd42` (p0/merged; merge of mercury/acct3, 35 files, +4566/-502).
Env: umask 0022, CARGO_BUILD_JOBS=1, CARGO_TARGET_DIR=target-mercury-acct3, uid 0, `--offline`.
(Note: shell needed CARGO_HOME=/home/hatch/.cargo; the default HOME has no registry.)

## Verdict: **GATE NOT MET — P0=0, P1=2, P2=3**

## P1
### P1-1 `desktop_parity_zh::settings_screen_renders_honest_unavailable_states_and_reopens_onboarding` FAILS at HEAD
- Evidence: `crates/reformed-desktop/tests/desktop_parity_zh.rs:219` — `harness.get_by_label("配置模型服务商")` → "No nodes found matching the query". Failed in the full run and in an isolated re-run (7 passed / 1 failed both times). The other 7 parity tests pass (zh-CN/zh-TW switch, proposals draft via RPC, tool cards, session search, terminal, no-unexempted-English scan).
- **Update (reruns of desktop_parity_zh, default parallel): fail(1 failed), pass(8/8), fail(2 failed); alone: pass; `--test-threads=1`: pass 8/8.** So it is a FLAKY race, not a deterministic render bug: `i18n::ACTIVE_LANGUAGE` is a process-global (`RwLock`, i18n.rs:114) and `settings_switches_zh_cn_and_zh_tw...` (and the onboarding language picker) call `set_language(ZhTw)` concurrently with tests asserting zh-CN labels. Fix: serialise these tests with a shared mutex / reset language in a guard, or make language per-state.
- Earlier hypothesis (superseded): `OnboardingTitle` heading (`onboarding.rs:441`) is rendered inside `horizontal_wrapped` together with a nested `right_to_left` language-picker layout, so the AccessKit label node is not exposed/matched under that exact label. Click on "配置模型服务商与凭据" did activate onboarding (assert at L217 passed), so this is a render/label-exposure issue or a test-query issue — either way the delivered parity suite is red.
- Fix: expose the heading as its own labelled node (or change the test to the real node label) and re-run desktop_parity_zh.

### P1-2 MIT attribution is incomplete
- Source comments cite "itsflownium/mercury-hermes-rust-rewrite, MIT" in i18n.rs, ui.rs, palette.rs, proposal_review.rs, onboarding.rs, learn.rs, commands.rs, learn_review.rs. But `NOTICE`, `UPSTREAM_ATTRIBUTION.md`, `LICENSE`, `third_party/` contain **no** Mercury/Flownium entry, and the MIT text + `Copyright (c) 2026 Flownium` (from `mercury/LICENSE`) is not reproduced anywhere in the repo. Files say "adapted from", which is derivative-work language; MIT requires the copyright + permission notice be carried.
- Fix: add a Mercury section to NOTICE/UPSTREAM_ATTRIBUTION.md with the copyright line and full MIT text, listing the adapted files.

## P2
1. `hermes-desktop-gateway --lib`: 643 pass / 54 fail. Failures are in files untouched by this merge (git sandbox/landlock, `webapp::routes::files::*`, `admissions_tests` sqlite perm, `tools_tests` stop, `code_index_tests`) and look environmental (running as uid 0 defeats chmod-based failure injection; landlock/mountinfo unavailable). No failure involves proposals/rpc_scope. Should be confirmed against base `c2bcd42^1` and on a non-root runner; I could not complete that comparison.
2. Not run to completion: `hermes-gateway` (slash_command_methods, telegram learn_review, routing_contract, compress_*) — session/model/terminal gateway regression was therefore **not verified** by tests in this run (only static diff review). Desktop-side session/terminal tests (`stale_session_list_and_terminal_outcomes_are_ignored`, `desktop_app_wires_tool_events_interrupt_sessions_and_terminal_rpcs`) pass.
3. `save_language_preference` uses a non-atomic `fs::write` (read-modify-write preserves unknown fields; fine functionally). Minor.

## Checked and OK
- **RPC scope**: `skills.proposals.draft` registered in `rpc_scope.rs` METHOD_POLICIES as `SkillProposalManage`, `NO_SID`, same as list/get/approve/reject; handler calls `require_local_native`, validates `description` (non-empty) and `target_skill_id` (string/null), writes via `draft_learn_proposal` into the proposal store (staged, not live skills — covered by `hermes-skills` test `draft_learn_proposal_stages_outside_live_skills_until_approved`). Webapp/unscoped denial tests in `proposals_tests.rs`. Passed in the gateway run (no proposals failures).
- **i18n persistence**: `Language` zh-CN default / zh-TW (aliases zh-Hant, zh_TW, TW/HK/MO detect); load/save to prefs JSON preserving unknown fields; unit test `language_preference_persists_and_preserves_other_fields` and `settings_switches_zh_cn_and_zh_tw_and_updates_desktop_chrome` pass; catalog test asserts non-empty CJK for both locales.
- **No verbatim Mercury copy**: exact-line overlap (trimmed lines ≥60 chars, vs. all ../mercury crates .rs) across all changed desktop/gateway/skills files = 0 except 2 generic boilerplate lines (a serde `#[derive(...)]` line in i18n.rs; a `.filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))` idiom in learn.rs). Not copying.
- Tests green: `hermes-skills` 231 lib + 5 integration; `reformed-desktop` 47 lib + app/bridge/chat*/etc. suites; only the one failure above.

## Commands
`cargo test --offline [--no-fail-fast] -p reformed-desktop -p hermes-desktop-gateway -p hermes-skills` (logs /tmp/fr-test2.log, /tmp/fr-test3.log).
