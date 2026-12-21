# Mercury-Inspired Improvements Report (`mercury/acct3`)

- **Branch**: `mercury/acct3` (worktree `wt-mercury-acct3`, base `49f767c`)
- **Implementation commit**: `66de668a81b4f4ac483597a69f65f26c10accd65` (`66de668`)
- **Attribution**: Design inspiration from **Mercury** (`itsflownium/mercury-hermes-rust-rewrite`, MIT License, read-only text reference at HEAD `fc04bd3`). No files, code, assets, or binaries were copied, imported, built, or executed from `mercury/`. All implementations in Reformed were written from scratch and include `NOTICE:` comments where design patterns were adapted.

---

## 1. Design Inspiration Borrowed from Mercury (Reference Files Read)

### Area 1 — Desktop GUI Design
- **Mercury references read**:
  - `mercury/crates/desktop/src/ui.rs` (neutral sRGB ink-ladder surfaces over ground canvas, header/card surface hierarchy)
  - `mercury/crates/desktop/src/chat_view/listing.rs` (session list search/filter UX)
  - `mercury/crates/desktop/src/tool_summary.rs` (folding consecutive tool calls into a compact summary pill that auto-opens on failure or active execution)
  - `mercury/crates/desktop/src/capabilities/review.rs` ("Waiting for your review" pending-skills shelf above review detail, New/Update badges, exact-revision Approve/Reject actions)
- **Implemented in Reformed**:
  - `crates/reformed-desktop/src/palette.rs`: Added sRGB neutral surface mixing helpers (`srgb_mix`, `Roles::ink`, `surface_card`, `surface_sidebar`, `surface_accent_shelf`, `hairline`) layered cleanly over Reformed's existing WCAG-verified palette constants (all `tests/palette.rs` contrast checks remain green).
  - `crates/reformed-desktop/src/ui.rs`:
    - Cleaner surface hierarchy across header bar (`surface_sidebar`), message cards (`surface_card`), settings cards (`surface_card`), and composer container (`surface_card`).
    - Pending-proposals count pill (`待审 N`) in header bar when pending proposals exist.
    - Session history drawer upgraded with live search input (`session_entry_matches_query`) filtering by title, preview, or session ID, plus empty-match feedback.
    - Multi-step tool-call runs (`>= 2` consecutive `Role::Tool` messages) fold into a collapsible summary card (`工具活动 · N 步` / `工具活动执行中 · N 步` + optional failure count) that starts open when running/failed and folds/expands via `展开详情` / `收起详情` (single tool cards remain directly expanded for clarity and full test compatibility).
    - Composer displays an idle `/learn` discovery hint (`ComposerSlashHint`) alongside model/effort pills and Stop generation button.
  - `crates/reformed-desktop/src/onboarding.rs`: Added header language switcher (`简体中文` / `繁體中文`) and 3-step visual progress pills (`1. 选择服务商` → `2. 填写凭据` → `3. 校验连接`).
  - `crates/reformed-desktop/src/proposal_review.rs`: Upgraded into a "等待您的审阅" (Waiting for your review) accent shelf with count pill, `新建技能`/`更新技能` badges, unified-diff `+N / -M 行` summary, strict plain-text monospace diff rendering, and an interactive `/learn` skill-drafting card (`show_learn_draft_card`).

### Area 2 — Chinese i18n Locale Structure (`zh-CN` Default, `zh-TW` Selectable)
- **Mercury references read**:
  - `mercury/crates/desktop/src/i18n.rs` (active language state with per-thread test isolation, compile-time format-string validation macro, persisted preferences preserving unknown fields)
  - `mercury/docs/first-chat.zh-CN.md` (welcome/onboarding and Settings → Appearance → Interface Language switching UX)
- **Implemented in Reformed**:
  - `crates/reformed-desktop/src/i18n.rs`: New structured locale module with:
    - `Language::{ZhCn, ZhTw}` (`zh-CN` default), `Language::from_locale` (explicit `Hans`/`Hant` script precedence over regional `TW`/`HK`/`MO`), and `Language::detect` (`REFORMED_LANGUAGE` → `HERMES_LANGUAGE` → `LC_ALL` → `LANG` → `zh-CN`).
    - Compile-time exhaustive `TextKey` catalog (`lookup`, `t`, `t_for`), `select(cn, tw)`, and `tr_fmt!(cn, tw, ...)` preserving Rust format-string validation.
    - `load_language_preference` / `save_language_preference` persisting `<home>/desktop-preferences.json` while preserving unrelated JSON fields.
    - Per-thread `thread_local!` active language under `#[cfg(test)]` for parallel test isolation.
  - Routed all desktop UI modules (`ui.rs`, `app.rs`, `bridge.rs`, `composer.rs`, `onboarding.rs`, `proposal_review.rs`, `session_controls.rs`, `terminal_pane.rs`) through `i18n`, adding a live `简体中文` / `繁體中文` selector in both Settings and Onboarding that updates immediately and persists via `UiAction::SetLanguage`.
  - Preserved `tests/desktop_parity_zh.rs::non_test_desktop_source_has_no_unexempted_english_ui_strings` with zero unexempt English UI literals, plus exhaustive CJK verification across all `TextKey::ALL` entries in both `zh-CN` and `zh-TW`.

### Area 3 — `/learn` Pending-Review Lifecycle (Gateway + Telegram + Desktop)
- **Mercury references read**:
  - `mercury/crates/gateway/src/skill_commands.rs` (explicit `/learn [--skill <name>] <material>` drafting, mid-turn busy refusal, no live mutation until approved)
  - `mercury/crates/gateway/src/skill_reviews.rs` (exact-revision approve/reject settlement, stale-revision conflict rejection)
  - `mercury/crates/desktop/src/capabilities/review.rs` (review shelf + detail + exact-revision settlement flow)
- **Implemented in Reformed**:
  - **Shared staging & drafting (`crates/hermes-skills/src/learn.rs`, `proposals.rs`, `lib.rs`)**:
    - Built directly on Reformed's existing handle-contained `SkillProposalStore` (`<home>/skill-proposals/`, completely outside live `<home>/skills/`).
    - `parse_learn_draft_args`, `derive_learn_skill_id` (supports explicit `--skill <name>` or deterministic slug / `learned-skill-<hash>` for Chinese-only descriptions), `render_learn_skill_markdown` (new `SKILL.md` or incremental `## 新增学习条目` update against existing skill), and `SkillProposalStore::draft_learn_proposal` (pre-scans with `SkillGuard` before staging).
    - Drafted skills are **never active** until exact-revision `approve_proposal_by_revision` succeeds; `reject_proposal_checked` discards without modifying live skills.
  - **Desktop Gateway RPC & Desktop UI (`crates/hermes-desktop-gateway/src/rpc_scope.rs`, `chat/proposals.rs`, `crates/reformed-desktop/src/app.rs`, `proposal_review.rs`)**:
    - Registered `skills.proposals.draft` under `RpcScope::SkillProposalManage` (local-native only; Webapp denied with `-32003`).
    - Wired desktop `ProposalReviewAction::DraftLearn` → off-paint `skills.proposals.draft` → immediately surfaces the drafted proposal in the pending review shelf and diff viewer for exact-revision Approve/Reject.
  - **Gateway Slash Command & Authorization (`crates/hermes-core/src/traits.rs`, `crates/hermes-gateway/src/commands.rs`, `gateway.rs`, `gateway/slash_command_methods.rs`)**:
    - Added `LearnAction::{Draft, List, Show, Approve, Reject}` and `GatewayCommandResult::Learn`.
    - Supports `/learn [--skill <技能名>] <经验描述>`, `/learn list`, `/learn show <提案ID>`, `/learn approve <提案ID> [修订前缀]`, and `/learn reject <提案ID> [修订前缀]`.
    - **Mid-turn busy policy choice**: Changed `/learn` to `CommandBusyPolicy::Reject` (matching `/skills`, `/review`, `/refine`, and Mercury's busy fence) so drafting or approving skills cannot race an active turn; mid-turn calls return the standard Chinese busy refusal (`正在处理中，/learn 请等本轮结束后再发（可用 /stop 中断）`).
    - **Slash-admin authorization**: Enforced uniformly for both `/learn` slash commands and Telegram inline button callbacks via shared `Gateway::authorize_slash_callback` (channel/group/DM allowlist + per-scope slash-admin policy).
    - **Skill auto-reload reuse (`caeb452` / `17bad3d`)**: Upon approval, refreshes the installed skill slash-command snapshot (`installed_skill_slash_command_snapshot`), injects `build_skill_reload_system_note` into the session's `pending_system_notes`, and calls `self.refresh_command_menus().await`.
  - **Telegram Inline Review Cards (`crates/hermes-gateway/src/platforms/telegram.rs`, `adapter_impl/learn_review.rs`, `adapter_impl.rs`, `adapter_impl/core.rs`, `gateway_polling.rs`)**:
    - Implemented `PlatformAdapter::send_learn_review_card` on `TelegramAdapter`, sending a Chinese diff/content review card with inline buttons `✅ 批准生效` (`lr:a:<card_id>`) and `❌ 拒绝丢弃` (`lr:r:<card_id>`), well within Telegram's 64-byte `callback_data` limit.
    - Enforces `(card_chat, card_message_id)` binding, TTL eviction, slash-admin authorization, mid-turn busy refusal, exact-revision settlement, callback toast answers, and editing the message to remove buttons after settlement.
    - Non-Telegram adapters automatically fall back to a formatted Chinese text review message with exact `/learn approve` and `/learn reject` commands.

---

## 2. Verification & Exact Test Counts

Environment: `umask 0022`, `CARGO_BUILD_JOBS=1`, `CARGO_TARGET_DIR=~/workspace/hermes-model-picker/target-mercury-acct3`.

| Check / Suite | Command | Result |
|---|---|---|
| Formatting | `cargo fmt && cargo fmt --check` | Pass (0 diffs) |
| `hermes-skills` `/learn` unit tests | `cargo test -p hermes-skills --lib learn` | **2 passed, 0 failed, 0 ignored** |
| `hermes-desktop-gateway` proposals RPC tests | `cargo test -p hermes-desktop-gateway --lib proposals` | **4 passed, 0 failed, 0 ignored** |
| `reformed-desktop` full test suite | `cargo test -p reformed-desktop` | **228 passed, 0 failed, 0 ignored** (across 32 test targets, including 47 lib tests, 8 `desktop_parity_zh` tests, 7 `ui` tests, 5 `palette` WCAG tests, 3 `proposal_review` tests, 1 `proposal_review_rpc` test) |
| `hermes-gateway` Telegram targeted tests (`learn`/`skills`/`menu`/`commands`/fencing/picker) | `cargo test -p hermes-gateway --features telegram --lib -- learn skills menu routing_contract compress_fencing compress_approval_fencing model_picker commands::tests` | **82 passed, 0 failed, 0 ignored** (includes 6 new `learn_review` lifecycle/auth/busy tests + 2 updated `commands::tests` `/learn` parser/policy tests + updated `routing_contract` & fencing tests) |

**Total verified across executed suites**: **316 passed, 0 failed, 0 ignored**, zero compiler warnings.

---

## 3. Known Gaps & P2 Follow-Ups (P0 = 0, P1 = 0)

- **P2-1 (LLM-assisted drafting option for `/learn`)**: Current `/learn` drafting generates deterministic, guard-scanned `SKILL.md` drafts directly from the operator's description (and optional existing skill) without requiring a live LLM round-trip. An optional LLM-synthesized draft mode (like Mercury's oneshot drafter) can be layered onto `draft_learn_proposal` later without changing the staging store, RPC, or Telegram/Desktop approval contracts.
- **P2-2 (Multi-file supporting-script proposals)**: `SkillProposalStore` V1 stages root-level `<skill_id>/SKILL.md` proposals (fail-closed on categorised skills). Supporting multi-file (`scripts/`, `references/`) proposals in `SkillProposalStore` V2 would enable file-by-file multi-file review cards in desktop and Telegram.
- **P2-3 (Desktop active-skill catalog browser)**: The desktop `技能提案` screen now covers pending skill review and `/learn` drafting; adding a read-only installed-skills catalog list below the pending review shelf is a straightforward future enhancement once a `skills.list` desktop RPC is added.
- **P2-4 (Telegram command menu auto-pinning of `/learn`)**: `/learn` is registered in `all_commands()` with its updated Chinese description (`起草待审阅技能提案（审阅批准后生效）`), while keeping `TELEGRAM_COMMAND_MENU_PRIORITY` order untouched to preserve existing menu priority parity tests.
