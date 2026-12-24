# hermes-rust P1 + guardrail blockers fix

Lead: Hermes gpt-6-luna; supervisor review/fixes: let-chain edition error, credential regex lookahead (unsupported by regex crate) rewritten, finalizers gate scope corrected, test fixtures.

## 4 P1
1. Orphan tool_call: fingerprint breaker now appends `blocked: repeated identical tool call` tool-result for every pending call before finish_incomplete. Test asserts call ids == result ids.
2. finalizers_apply gate: restored in maybe_retry_action_execution (`!finalizers_apply || !execution_required_intent`).
3. Intent substring: deferral markers must lead first sentence with word boundary; `let me know`/`i will note` excluded; claim_output_guard reuses same detector. Tests: Done+let me know finishes, quoted I will not deferral, I will proceed retries.
4. Chinese dedup: CJK character-bigram tokenization; near-duplicate Chinese Jaccard >=0.9, different <0.2 test.

## 3 blockers
A. Secret filter: password/secret assignment patterns require realistic value length/charset; placeholders (`${...}`, `***`, `<redacted>`, short values, keyword discussion) allowed; real-shaped values still blocked. Tests both ways.
B. Overwrite-unread: write_file gains `user_confirmed_full_replacement` (explicit user authorization only); refusal message now actionable (read+merge+retry / patch / confirmed replacement).
C. rm denied loop: denial message explicit do-not-retry + reversible trash alternative; test asserts.

## Build-required files previously untracked
Placeholder locales ({}), exfil_rules.tsv, adapter chaos testdata added so clean checkout / GitHub Actions can build. Release workflow added (tag v*, linux x86_64/aarch64, macos arm64, windows x64; tar.gz/zip + SHA256SUMS).

## Tests
- Targeted agent: 7 passed.
- hermes-agent --lib full: 1492 passed / 80 failed; baseline 181dc38: 1489 / 80, failure list identical (zero new).
- hermes-tools --lib full: 1592 passed / 16 failed / 4 ignored; all 16 also fail on baseline 181dc38 (zero new).
- Version bumped 0.25.3.
