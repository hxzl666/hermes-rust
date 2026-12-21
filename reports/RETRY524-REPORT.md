# RETRY524 Report (`fix/retry524-acct2`, base `c2bcd42`)

## Bug
Sydney log 2026-12-18 09:49:36Z, attempt=0, error_class=Fatal: an LLM API 524 was classified Fatal. There was no retry and the turn aborted.

## Root cause
`classify_error` in `crates/hermes-agent/src/agent_loop/runtime_state.rs` listed 500/502/503 as Retryable but not 504 or 524.

## Changes
- `runtime_state.rs`: new `TRANSIENT_SERVER_STATUS` (500, 502, 503, 504, 520-524). It is matched with the existing `has_status_code`, so 1524, `req_524a` and `host:524` are not matched. `is_transient_stream_error` also recognises 502/503/504/520-524.
- Retry path (`methods_prompt_llm.rs`): the same-turn `jittered_backoff` retry is unchanged. Once retries are exhausted, with or without failover, a transient-status error becomes a Chinese message: `模型服务暂时不可用（524），已重试 N 次仍失败，请稍后重试。（详情：<raw>）`. The raw error is also logged with `tracing::warn`.
- `effective_max_retries`: `RetryConfig` defaults to 3, and the gateway only overrides it through `agent.api_max_retries`. That is at least 2, so no change was needed.
- Sweep:
  - `hermes-intelligence/error_classifier.rs`: 504/520-524 are now `ServerError`, with backoff retry for those codes (previously `NoRetry`). A standalone-token match avoids false positives.
  - `hermes-core/errors.rs`: `http 520`-`http 524` added to the platform-send transient list, next to the existing 502/503/504.
  - Vertex retry lists already include 504. Bedrock was left as is.

## Tests
- `classify_error`: 502/503/504/520-524 are Retryable. 1524, `req_524a` and `host:524` are Fatal. 401 is Auth and 429 is RateLimit.
- Retry loop, using `QueueProvider`: a 524 followed by success in the same turn; an exhausted 524 giving the Chinese message.
- The intelligence classifier tests are extended.
- `cargo test --offline -p hermes-agent --lib -- classify retries_exhausted gateway_524 retry`: 65 passed, 0 failed.
- `hermes-intelligence --lib`: 310 passed. The 504 check runs before the timeout phrase check, so `504 Gateway Timeout` is not classified as Timeout.
- `hermes-core --lib`: 233 passed, 5 failed. All 5 are `git::tests::*`, which also fail on the stashed baseline, so they are not caused by this change. The errors.rs tests pass.
- The full `hermes-agent` lib suite was not run, only the filtered subset above.
- Run with `CARGO_HOME=/home/hatch/.cargo`, `--offline`, `CARGO_BUILD_JOBS=1`, and `CARGO_TARGET_DIR` set to the shared `target-mercury-acct3`.

## FINALREVIEW-acct2 P1-2: Mercury MIT attribution
`NOTICE` now has a Mercury section (itsflownium/mercury-hermes-rust-rewrite, MIT, Copyright (c) 2026 Flownium) with the full MIT text. `UPSTREAM_ATTRIBUTION.md` has a matching section. Both say Mercury was design inspiration for the desktop GUI, i18n and learn features, and that no code was copied verbatim.

No deploy.
