# Hermes P0 Media Fix Report (`P0-1` & `P0-2`)

- **Branch:** `p0/merged`
- **Fix commit:** `20035ec` (`20035ec16324c3da6d6e73e2846af43ca4cccadd`)
- **Scope:** Strictly `P0-1` (live Telegram inbound media pipeline) and `P0-2` (production vision/STT enrichment registration and real `NativeImage` multimodal attachments) from `reports/HERMES-P0-REVIEW.md`. `P0-3` and `P1-*` were not modified.

---

## 1. What Was Wired (`file:line`)

### P0-1 — Live Telegram Polling Wired to `gateway_message.rs` Media Pipeline

- **`crates/hermes-gateway/src/platforms/telegram.rs:995-1000`** — Added `RawPollResult` carrying parsed `Update` alongside its verbatim raw `serde_json::Value` payload without breaking existing `Update` / `TelegramMessage` struct literals.
- **`crates/hermes-gateway/src/platforms/telegram/adapter_impl/polling.rs:11-53, 115-125`** — Added `TelegramAdapter::get_updates_with_raw()` and `poll_raw_with_backoff()`, preserving `audio`, `animation`, `video_note`, `media_group_id`, sticker emoji, and oversized metadata before `TelegramMessage` deserialization drops/flattens them; factored shared backoff/conflict state into `record_poll_success()`/`record_poll_error()`.
- **`crates/hermes-gateway/src/platforms/telegram/gateway_message.rs:108-120, 446-546, 650-690`** —
  - Updated `telegram_should_batch_text()` (`:108-120`) to exclude slash commands (`!trimmed.starts_with('/')`) so W1 slash-command bypass is preserved when switching `gateway_polling.rs` to this implementation.
  - Added timed album-coalescing helpers (`push_at`, `pending_len`, `next_ready_delay`, `drain_ready`, `drain_ready_at`) to `TelegramMediaGroupCoalescer` (`:446-546`) while keeping `push`, `flush_group`, and `drain_all` backwards-compatible.
  - Updated `build_gateway_message()` (`:650-690`) to preserve plain-text whitespace when no media/notices are present and fall back to media placeholders (`[document message]`, `[sticker message]`, etc.) rather than `[unsupported message]`.
- **`crates/hermes-gateway/src/platforms/telegram/gateway_polling.rs:10-20, 96-112, 246-400, 483-568`** —
  - Deleted the stale local `telegram_should_batch_text()`, `telegram_routable_topic_thread()`, and `telegram_gateway_message()` converters.
  - Wired `poll_gateway()` (`:483`) to `self.poll_raw_with_backoff()`.
  - Wired `TelegramPollDispatcher::dispatch_update()` (`:246`) to call `gateway_message::parse_telegram_update_payload(&raw)`, buffer `media_group_id` updates in `TelegramMediaGroupCoalescer` (`PollBatchState` at `:96`, driven by `media_group_timer` in `drive_until`), and dispatch media/oversized payloads through `route_telegram_payload()` (`:382`).
  - `route_telegram_payload()` calls `gateway_message::telegram_gateway_message_with_downloads(adapter, payload, &cache_dir, max_bytes)` for any update with media or oversized notices, downloading via `getFile` / `download_file_to_cache` into `gateway.config().media_cache_dir` (or `HERMES_MEDIA_CACHE_DIR`, defaulting to `<hermes_home>/cache`) with `media_cache_max_bytes` (defaulting to Telegram's 20 MB limit), emitting `[inbound_media ... path=...]` carrier lines and `[oversized ...]` notices on the live path.
- **`crates/hermes-gateway/src/platforms/telegram/gateway_polling_tests.rs:71-85, 372-391`** — Aligned legacy assertions that previously expected broken `[unsupported message]` for stickers/documents and no `/getFile` lookup for photos.
- **`crates/hermes-gateway/src/platforms/telegram/tests/media_p0.rs:543-818`** — Added live `poll_gateway` integration test `live_poll_gateway_routes_media_downloads_oversized_notices_and_coalesced_albums` exercising captionless `document`, captionless `sticker`, captioned `photo`, oversized `video`, and a 2-photo `media_group_id` album through `adapter.poll_gateway(&gw)` against wiremock.

### P0-2 — Production Vision/STT Enrichment Registration & Real `NativeImage` Attachment Flow

- **`crates/hermes-cli/src/main/gateway_command/media_enrichment.rs:1-305`** (included from **`crates/hermes-cli/src/main/gateway_command.rs:5`**) — Implemented production media enrichment registration:
  - `register_gateway_media_enrichment()` (`:287`) calls `gateway.set_vision_enrichment_handler(...)` and `gateway.set_transcription_enrichment_handler(...)` with real workspace providers.
  - Called during production gateway startup in **`crates/hermes-cli/src/main/gateway_command.rs:270`**.
- **`crates/hermes-gateway/src/gateway.rs:323, 434`**, **`crates/hermes-gateway/src/gateway/routing_methods.rs:213-270`**, **`crates/hermes-gateway/src/gateway/routing_send.rs:20-50, 425-460, 650-690, 1773-1850, 2127-2158, 2369-2455`**, **`crates/hermes-gateway/src/gateway/approval_command_methods.rs:410`**, **`crates/hermes-gateway/src/gateway/slash_command_methods.rs:2019`** —
  - Added `NativeImageAttachment { path, mime_type, file_name, image_url }` (`routing_send.rs:2127`) and `EnrichedIncomingMedia { text, native_images }` (`routing_send.rs:2140`).
  - Added `pub model: Option<String>` to `VisionEnrichmentRequest` (`routing_send.rs:2155`), populated from `Gateway::effective_model_for_session(...)`.
  - Added `pub native_images: Vec<NativeImageAttachment>` to `GatewayRuntimeContext` (`gateway.rs:323`) and `TurnDeliveryContext` (`gateway.rs:434`).
  - Replaced the old `"[vision_native_image: basename]"` text stub in `enrich_incoming_media_message_detailed()` (`routing_send.rs:1773`) with `load_native_image_attachment()` (`routing_send.rs:2369`), which reads the cached image file (up to 20 MiB), detects MIME type from magic bytes/declared MIME/extension, base64-encodes it as `data:<mime>;base64,...` (or validates safe remote `http(s)://` URLs via `hermes_tools::tools::url_safety::is_safe_url`), and attaches real `NativeImageAttachment` items.
  - Added `build_multimodal_user_content()` (`routing_send.rs:2433`) to encode multimodal text + `image_url` parts into the canonical `__hermes_acp_parts_json__:` payload understood by `hermes-agent` providers.
- **`crates/hermes-cli/src/main/gateway_access.rs:272-280`** — In `build_agent_for_gateway_context()`, sets `extra_body["supports_vision"] = true` (if not explicitly overridden) when `config.agent.native_image_input() || !ctx.native_images.is_empty()` so `GenericProvider` transmits multimodal image arrays instead of flattening them to text.
- **`crates/hermes-cli/src/main/gateway_command.rs:1774, 1820`** — Strips base64 image parts via `strip_multimodal_images_for_persistence()` (`media_enrichment.rs:297`) before writing turn results to `sessions.db` so persistent SQLite transcripts stay lightweight.
- **`crates/hermes-agent/src/api_bridge.rs:245-295`** — Extended `CodexProvider::convert_input()` to decode `__hermes_acp_parts_json__:` parts into Responses API `input_image` / `input_text` content blocks alongside existing `GenericProvider`, `AnthropicProvider`, and `BedrockProvider` support.
- **`crates/hermes-tools/src/tools/transcription.rs:70`** — Added `"opus"` alongside `"ogg" | "oga"` in `audio_extension_format()` so Telegram `.opus` voice notes send `audio/ogg` instead of falling back to `audio/wav`.

---

## 2. How Vision / STT Providers Are Registered in Production

During `reformed gateway` startup (`crates/hermes-cli/src/main/gateway_command.rs:270`), `register_gateway_media_enrichment(&gateway, config_arc)` wires both handlers onto the live `Gateway`:

1. **Vision (`build_production_vision_enrichment_handler`, `media_enrichment.rs:144`)**:
   - Resolves the session's effective model (`req.model` -> `config.model` -> `"gpt-5.5"`).
   - Evaluates `config.agent.image_input_mode`:
     - `"native"` -> always returns `VisionEnrichmentOutcome::NativeImage { path }`.
     - `"text"` -> always runs auxiliary vision analysis.
     - `"auto"` / unset -> checks `hermes_intelligence::supports_vision(effective_model)`; returns `NativeImage` for vision-capable models and runs auxiliary vision analysis for text-only models.
   - For text-only / description mode, constructs a real `hermes_tools::OpenAiVisionBackend` from `config.auxiliary["vision"]` (with `llm_providers`/env fallbacks) or `OpenAiVisionBackend::from_env()`, and calls `VisionBackend::analyze(&backend, &req.path_or_url, &question)`.
2. **STT (`build_production_transcription_enrichment_handler`, `media_enrichment.rs:220`)**:
   - Validates that `req.path_or_url` is a real local cached file.
   - If configured for Deepgram (`auxiliary["stt" | "transcription"].provider` or `HERMES_STT_PROVIDER` / `STT_PROVIDER == "deepgram"`), invokes `hermes_gateway::voice::VoiceManager` with `SttProvider::DeepgramNova`.
   - Otherwise invokes the real `hermes_tools::TranscriptionHandler` (supporting Nous-managed `openai-audio`, direct OpenAI Whisper/`gpt-4o-transcribe`, Groq Whisper, and Mistral Voxtral), parses JSON `text`, returns the transcript for prompt enrichment, and `Gateway` echoes voice transcripts back to chat (`🎙️ "..."`).

---

## 3. How `NativeImage` Flows to the Model

1. Telegram polling downloads the attachment into the media cache via `getFile` / `download_file_to_cache` and emits `[inbound_media kind=photo mime=... name=... path=<cached_file>]`.
2. `Gateway::route_message` (`routing_methods.rs:214`) calls `enrich_incoming_media_message_detailed()`.
3. The production vision handler returns `VisionEnrichmentOutcome::NativeImage { path }`.
4. `load_native_image_attachment()` (`routing_send.rs:2369`) reads the cached image bytes from disk, detects MIME type, and creates `NativeImageAttachment { path, mime_type, file_name, image_url: "data:<mime>;base64,..." }`.
5. `Gateway::route_message` appends lightweight text to `session_manager` (avoiding multi-MB base64 in session history), attaches `native_images` to `TurnDeliveryContext` -> `GatewayRuntimeContext.native_images`, and rewrites the current turn's final user `Message.content` via `build_multimodal_user_content()` (`__hermes_acp_parts_json__:` + `[{"type":"text",...},{"type":"image_url","image_url":{"url":"data:..."}}]`).
6. `build_agent_for_gateway_context()` sets `extra_body["supports_vision"] = true` when `ctx.native_images` is non-empty (stripped as a local control key before wire serialization).
7. Every `hermes-agent` LLM provider parses `__hermes_acp_parts_json__:` into native multimodal wire blocks:
   - `GenericProvider` (`OpenAiProvider`, `OpenRouterProvider`, `VertexProvider`, etc.): OpenAI `content: [{"type":"text",...}, {"type":"image_url","image_url":{"url":"data:..."}}]`.
   - `AnthropicProvider`: Anthropic `content: [{"type":"text",...}, {"type":"image","source":{"type":"base64",...}}]`.
   - `BedrockProvider`: Bedrock Converse `image` blocks.
   - `CodexProvider`: Responses API `input_image` / `input_text` blocks.
8. Before persisting to `sessions.db`, `strip_multimodal_images_for_persistence()` replaces inline base64 parts with text-only parts.

---

## 4. Tests Run (Verbatim Results)

Environment: `CARGO_HOME=/home/hatch/.cargo RUSTUP_HOME=/home/hatch/.rustup CARGO_TARGET_DIR=/home/hatch/workspace/hermes-model-picker/target-acct2 PATH="/home/hatch/.cargo/bin:$PATH"`

| Command | Verbatim Result |
|---|---|
| `cargo test --offline -p hermes-gateway --features telegram --lib -- platforms::telegram::media_p0 platforms::telegram::gateway_polling::tests platforms::telegram::gateway_polling::conformance_tests` | `test result: ok. 22 passed; 0 failed; 0 ignored; 0 measured; 750 filtered out; finished in 5.64s` |
| `cargo test --offline -p hermes-gateway --features telegram --lib -- media` | `test result: ok. 48 passed; 0 failed; 0 ignored; 0 measured; 724 filtered out; finished in 0.63s` |
| `cargo test --offline -p hermes-gateway --features telegram --test media_streaming_p0` | `test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.29s` |
| `cargo test --offline -p hermes-cli --bin reformed -- media_enrichment_p0_tests` | `test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 244 filtered out; finished in 3.40s` |
| `cargo test --offline -p hermes-agent --lib -- api_bridge` | `test result: ok. 16 passed; 0 failed; 0 ignored; 0 measured; 1514 filtered out; finished in 0.50s` |
| `cargo test --offline -p hermes-tools --lib -- tools::transcription` | `test result: ok. 18 passed; 0 failed; 0 ignored; 0 measured; 1566 filtered out; finished in 0.07s` |

### New Tests Added

- `platforms::telegram::media_p0::live_poll_gateway_routes_media_downloads_oversized_notices_and_coalesced_albums` — Live `poll_gateway` test covering captionless document, captionless sticker, captioned photo with `getFile`/cache download, oversized video notice, and 2-photo `media_group_id` album coalescing.
- `platforms::telegram::media_p0::native_image_outcome_attaches_real_bytes_to_turn_context_and_multimodal_message` — Verifies `VisionEnrichmentOutcome::NativeImage` populates `GatewayRuntimeContext.native_images` and encodes real base64 `image_url` parts into the user turn message.
- `media_enrichment_p0_tests::production_media_enrichment_attaches_native_image_to_llm_chat_completion_request` — Exercises `register_gateway_media_enrichment` + `build_gateway_message_handlers_with_home` end-to-end against wiremock `/v1/chat/completions`, asserting the HTTP request body carries the real multimodal `image_url` data URL array.
- `media_enrichment_p0_tests::production_media_enrichment_uses_vision_backend_for_text_only_model` — Exercises `register_gateway_media_enrichment` with a text-only model (`deepseek-chat`) and verifies `OpenAiVisionBackend` calls wiremock `/v1/chat/completions` and attaches `[vision_analysis (...): ...]`.
- `media_enrichment_p0_tests::production_media_enrichment_invokes_real_stt_handler_for_voice_carrier` — Exercises `register_gateway_media_enrichment` with a `.ogg` voice carrier line and verifies `TranscriptionHandler` calls wiremock `/v1/audio/transcriptions`, attaches `[voice_transcript (...): ...]`, and echoes `🎙️ "..."` to chat.

### Pre-existing Lint Failures Observed (Outside P0-1/P0-2 Scope)

Running `cargo clippy --offline -p hermes-gateway --features telegram --lib --tests -- -D warnings` surfaced 0 warnings in our final code (one `clippy::filter_map_bool_then` in `gateway_message.rs:533` was fixed immediately), plus pre-existing warnings outside P0-1/P0-2 scope that were left untouched:
- `crates/hermes-tools/src/gateway_approval.rs:534` (`clippy::too_many_arguments`)
- `crates/hermes-gateway/src/gateway.rs:725` (`clippy::type_complexity`)
- `crates/hermes-gateway/src/platforms/telegram/adapter_impl/image_approval.rs:732` (`clippy::needless_lifetimes`)
- `crates/hermes-gateway/src/platforms/telegram/tests/approval_p0.rs:975` (`clippy::redundant_closure`)

---

## 5. Remaining Limitations & Unverified Items

- **Full workspace suite not run:** Per task constraints, only targeted media/polling/CLI/transcription/api_bridge suites were executed; full workspace tests and `run-repo-ci` were not run.
- **No live Telegram Bot API / live LLM / live Whisper network verification:** All end-to-end verification used offline `wiremock` servers reproducing the Telegram Bot API (`/getUpdates`, `/getFile`, `/file/bot<token>/...`, `/sendMessage`), OpenAI `/v1/chat/completions`, and `/v1/audio/transcriptions` contracts.
- **Webhook Telegram path (`polling: false`) & non-Telegram adapters:** P0-1 specifically wired `TelegramAdapter::poll_gateway` (`gateway_polling.rs`). Non-Telegram adapters emitting `[inbound_media ...]` lines automatically benefit from P0-2's production vision/STT registration, but their inbound download pipelines were not modified here.
- **Animated/video Telegram stickers (`.tgs` / `.webm`):** Stickers are currently tagged `image/webp` in `gateway_message.rs` and downloaded/cached cleanly, but animated Lottie (`.tgs`) or video stickers are not rasterized to PNG before native image encoding.
- **Codex/Anthropic/Bedrock wire tests for `NativeImage`:** Production-path wire inspection was verified end-to-end against `OpenAiProvider`/`GenericProvider` (`/v1/chat/completions`); `CodexProvider::convert_input` multimodal `input_image` conversion was implemented and existing `api_bridge` tests (16/16) pass, while dedicated `CodexProvider` image wire tests were not added.
- **Audio/video native input:** `NativeImage` handles native image attachments (`image_url` data URLs); voice/audio attachments are transcribed via STT (`TranscriptionHandler` / `VoiceManager`) rather than attached as inline `input_audio` blocks.
