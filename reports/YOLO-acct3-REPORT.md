# Gateway YOLO Bypass Verification & zh-CN Approval Descriptions Report (`fix/yolo-acct3`)

- **Worktree / Branch**: `wt-yolo-acct3` / `fix/yolo-acct3` (base `c2bcd42`)
- **Implementation commit**: `b45afcfb05c79d88328ca140248398041fba7415` (`b45afcf`)
- **Deploy**: None (as requested)

---

## 1. Root Cause Analysis

### (1) Gateway Session YOLO ON + `systemctl stop/restart` Bypass Verification
We audited the full production execution path on merged candidate `c2bcd42` from Telegram `/yolo` toggle through `TerminalHandler::execute`:

1. **`session_key` equality (`/yolo` enable ↔ gateway approval binding)**:
   - Both `/yolo` (`crates/hermes-gateway/src/gateway/routing_methods.rs:128` → `slash_command_methods.rs:783`) and regular turns (`routing_methods.rs:128` → `routing_send.rs:660` → `GatewayRuntimeContext.session_key`) compute the exact same canonical key via `SessionManager::compose_session_key(&incoming.platform, &incoming.chat_id, &incoming.user_id)` (e.g., `telegram:<chat_id>` for private DMs).
   - `prepare_gateway_agent_turn` (`crates/hermes-cli/src/main/gateway_command.rs:1380`) invokes `gateway_turn_tool_overrides(..., ctx)` **before** `agent_ctx.session_key` is swapped to `logical_session_id` (lines 1403–1412), so `GatewayApprovalBinding.session_key` receives `ctx.session_key` verbatim and matches the key written by `enable_session_yolo(session_key)`.
2. **`TerminalHandler` gateway binding → `resolve_execution_authority` → `check_approval_with_authority`**:
   - In `crates/hermes-tools/src/tools/terminal.rs:230-251`, when `self.gateway_approval` is `Some(binding)`:
     - Reads `session_yolo = approval::is_session_yolo_enabled(&binding.session_key)`.
     - Calls `self.approval.resolve_execution_authority(session_yolo, true)`.
     - Production `bind_terminal_approval` (`crates/hermes-app-runtime/src/tool_wiring.rs:116`) constructs `TerminalHandler::new(backend).with_gateway_approval(binding)` without `.with_authority(...)`, so `self.authority` is `None` and `resolve_execution_authority` delegates to `resolve_authority_from_env(session_yolo, true)`.
     - With `gateway_interactive = true` (and no `HERMES_UNATTENDED`/`HERMES_CRON_SESSION`/`HERMES_WEBHOOK_SESSION` set), `resolve_authority_from_env(true, true)` produces `ExecutionOrigin::Gateway`, `ExecutionAttendance::Interactive`, `ApprovalPolicy::Yolo`, for which `authority.allows_yolo() == true`.
     - Inside `check_approval_with_authority` (`crates/hermes-tools/src/approval.rs:1609-1680`), hardline guards (`hardline_reason`: `systemctl poweroff|reboot|halt|kexec`, `rm -rf /`, etc.) run first (line 1634) and still return `ApprovalDecision::Denied`. Recoverable patterns such as `systemctl restart nginx` / `systemctl stop ...` then hit `bypass_authorized = (yolo_mode && authority.allows_yolo()) || authority.allows_cron_recoverable_approve()` (line 1657) and return `ApprovalDecision::Approved` without invoking `gateway_approval::authorise` (no approval card, no notify callback).
   - Configured-authority override check: when an explicit `.with_authority(unattended)` is configured on `TerminalHandler`, `resolve_execution_authority` honors `self.authority` and fails closed (`allows_yolo() == false`), preventing unintended YOLO bypass.
   - **Conclusion on Victor device evidence**: On the current merged candidate (`c2bcd42`), the gateway YOLO bypass path for `systemctl stop/restart` works end-to-end without producing an approval card; the approval card with English text observed on Victor's device came from the older deployed package prior to the merged candidate. No production logic bug existed in `terminal.rs` / `approval.rs` bypass wiring, so no speculative production code changes were made; comprehensive unit and Telegram integration regression tests were added to lock this behavior down.

### (2) Approval Card Description Strings (English → zh-CN)
- Even on `c2bcd42`, while Telegram approval card chrome, buttons (`本次允许` / `本会话允许` / `始终允许` / `拒绝`), refusal messages (`format_approval_refusal_zh`), `/approve` & `/deny` confirmations (`approval_command_methods.rs`), and `/yolo` messages (`slash_command_methods.rs`, `commands.rs`) were already localized to zh-CN, **two user-visible description sources feeding the approval card's `*拦截原因：* {description}` field were still English**:
  1. All 29 `CommandPatternRule.description` fields in `crates/hermes-tools/src/approval/patterns.rs` (including `"stop/restart system service"`, `"recursive delete"`, etc.).
  2. `describe_dangerous_command_for_gateway` in `crates/hermes-tools/src/approval.rs`:
     - Its fallback description (`"Command matched a dangerous pattern and requires your approval"` — hit e.g. by `sudo apt-get update`).
     - Non-`DANGEROUS_COMMAND_RULES` findings (`"SQL DELETE without WHERE"`, `command_lines` ask reasons, and Windows dangerous-command floor descriptions).

---

## 2. Changes Made

1. **`crates/hermes-tools/src/approval/patterns.rs`**:
   - Translated all 29 `CommandPatternRule.description` strings in `DANGEROUS_COMMAND_RULES` to zh-CN (e.g., `"stop/restart system service"` → `"停止/重启/禁用系统服务（systemctl）"`).
   - Kept every `CommandPatternRule.key` **strictly unchanged** to preserve permanent-allowlist matching (`permanent_approved` / `is_approved`).
2. **`crates/hermes-tools/src/approval.rs`**:
   - Added `localize_gateway_approval_description` and updated `describe_dangerous_command_for_gateway` so fallback and non-rule findings (`SQL DELETE without WHERE`, `command_lines` expansion/zsh prompts, Windows floor prompts) render in zh-CN on gateway/Telegram approval cards without breaking existing CLI/desktop-gateway internal assertions.
3. **Gateway/Telegram approval & YOLO string sweep**:
   - Audited `crates/hermes-gateway/src/gateway/approval_command_methods.rs`, `slash_command_methods.rs`, `routing_send.rs`, `commands.rs`, and `crates/hermes-gateway/src/platforms/telegram/adapter_impl/image_approval.rs`. Confirmed all user-visible approval cards, inline button labels, callback toasts, `/approve`/`/deny` confirmations, refusal notices, and `/yolo` responses/menu descriptions are zh-CN.
4. **Regression Tests Added / Updated**:
   - `crates/hermes-tools/src/tools/terminal.rs`: Added `test_gateway_bound_terminal_session_yolo_bypasses_systemctl_and_preserves_hardline` verifying:
     - Gateway-bound `TerminalHandler` + `enable_session_yolo(same_key)` executes `systemctl restart nginx` on mock backend with 0 approval callbacks and no pending approval.
     - Hardline commands (`systemctl poweroff`, `systemctl reboot`, `rm -rf /`) still deny under YOLO ON without executing or prompting.
     - Explicit unattended `.with_authority(...)` override fails closed and does not allow YOLO bypass.
     - With YOLO OFF (`disable_session_yolo(same_key)`), `systemctl restart nginx` requires confirmation, triggers the approval callback, creates a pending approval, and does not execute.
   - `crates/hermes-tools/src/approval/tests/patterns.rs`: Added `test_dangerous_command_rule_descriptions_are_zh_cn_and_keys_unchanged` (verifies every `DANGEROUS_COMMAND_RULES` entry has a CJK description and ASCII key, plus gateway descriptions for `systemctl restart nginx`, `DELETE FROM users`, and fallback `sudo apt-get update`); updated line 310 assertion to check `pattern_key` + Chinese description.
   - `crates/hermes-tools/src/approval/tests/tirith_guards.rs`: Updated combined-prompt description assertion (`递归删除`) while keeping `pattern_key == "recursive delete"` check intact.
   - `crates/hermes-gateway/src/platforms/telegram/tests/typing_and_yolo.rs`: Added `telegram_yolo_on_bypasses_systemctl_card_and_off_sends_zh_cn_card` exercising live Telegram DM `/yolo` toggle → `compose_session_key` equality → gateway-bound `TerminalHandler` bypassing `systemctl restart nginx` under YOLO ON, hardline denials (`systemctl poweroff`, `systemctl reboot`, `rm -rf /`) under YOLO ON, and YOLO OFF delivering a zh-CN Telegram inline approval card (`停止/重启/禁用系统服务（systemctl）`) that resumes execution upon tap.

---

## 3. Verified Test Counts

Environment: `umask 0022`, `CARGO_BUILD_JOBS=1`, `CARGO_TARGET_DIR=/home/hatch/workspace/hermes-model-picker/target-mercury-acct3`.

| Suite | Command | Result |
|---|---|---|
| `hermes-tools` lib (`approval::`, `gateway_approval::`, `tools::terminal::`) | `cargo test -p hermes-tools --lib -- approval:: gateway_approval:: tools::terminal:: --skip git_hook_approval --test-threads=2` | **194 passed, 0 failed, 0 ignored** (160 `approval::`/`gateway_approval::` + 34 `tools::terminal::`) |
| `hermes-tools` authority integration (`v1_1b_authority_and_windows_floor`) | `cargo test -p hermes-tools --test v1_1b_authority_and_windows_floor` | **3 passed, 0 failed, 0 ignored** |
| `hermes-tools` authority integration (`v1_1b_authority_coverage`) | `cargo test -p hermes-tools --test v1_1b_authority_coverage` | **4 passed, 0 failed, 0 ignored** |
| `hermes-gateway` (`--features telegram`) approval/YOLO/W4-P0 unit tests | `cargo test -p hermes-gateway --features telegram --lib -- approval yolo w4_p0_` | **43 passed, 0 failed, 0 ignored** |

**Total verified**: **244 passed, 0 failed, 0 ignored** (note: `git_hook_approval::*` in `hermes-tools` was skipped because the sandbox's `hatch-git` wrapper quarantines temporary repo `.git/hooks` directories to `.git/hooks.untrusted.*`, unrelated to command approval/YOLO).
