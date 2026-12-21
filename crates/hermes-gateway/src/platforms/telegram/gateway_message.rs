//! Inbound Telegram message-to-gateway conversion and media carrier.
//!
//! Preserves all inbound Telegram media attachments (`photo`, `voice`, `audio`,
//! `document`, `video`, `animation`, `video_note`, `sticker`, `media_group_id`),
//! never silently drops captions alongside attachments, and downloads eligible
//! files via `getFile` with strict byte limits into the media cache.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tracing::warn;

use super::{
    Animation, Audio, Document, IncomingMessage, PhotoSize, Sticker, TelegramAdapter, Update,
    Video, VideoNote, Voice, TELEGRAM_MAX_DOCUMENT_SIZE_BYTES, TELEGRAM_MAX_VIDEO_SIZE_BYTES,
};
use crate::gateway::IncomingMessage as GatewayIncomingMessage;

/// Normalized inbound Telegram attachment kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboundMediaKind {
    Photo,
    Voice,
    Audio,
    Document,
    Video,
    Animation,
    VideoNote,
    Sticker,
}

impl InboundMediaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Photo => "photo",
            Self::Voice => "voice",
            Self::Audio => "audio",
            Self::Document => "document",
            Self::Video => "video",
            Self::Animation => "animation",
            Self::VideoNote => "video_note",
            Self::Sticker => "sticker",
        }
    }

    pub fn placeholder(self) -> &'static str {
        match self {
            Self::Photo => "[photo message]",
            Self::Voice => "[voice message]",
            Self::Audio => "[audio message]",
            Self::Document => "[document message]",
            Self::Video => "[video message]",
            Self::Animation => "[animation message]",
            Self::VideoNote => "[video note message]",
            Self::Sticker => "[sticker message]",
        }
    }

    pub fn default_mime(self) -> &'static str {
        match self {
            Self::Photo => "image/jpeg",
            Self::Voice => "audio/ogg",
            Self::Audio => "audio/mpeg",
            Self::Document => "application/octet-stream",
            Self::Video | Self::Animation | Self::VideoNote => "video/mp4",
            Self::Sticker => "image/webp",
        }
    }

    pub fn default_filename(self) -> &'static str {
        match self {
            Self::Photo => "photo.jpg",
            Self::Voice => "voice.ogg",
            Self::Audio => "audio.mp3",
            Self::Document => "document.bin",
            Self::Video => "video.mp4",
            Self::Animation => "animation.mp4",
            Self::VideoNote => "video_note.mp4",
            Self::Sticker => "sticker.webp",
        }
    }
}

/// Structured descriptor for a single inbound Telegram media item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramMediaDescriptor {
    pub kind: InboundMediaKind,
    pub file_id: String,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
    pub file_size: Option<u64>,
    pub duration_secs: Option<u32>,
    pub oversized: bool,
}

/// Full inbound Telegram payload including parsed media and album grouping metadata.
#[derive(Debug, Clone)]
pub struct TelegramInboundPayload {
    pub incoming: IncomingMessage,
    pub media: Vec<TelegramMediaDescriptor>,
    pub media_group_id: Option<String>,
    pub oversized_notices: Vec<String>,
}

/// Returns `true` when an inbound Telegram message is eligible for rapid text batching.
pub fn telegram_should_batch_text(msg: &IncomingMessage) -> bool {
    msg.text
        .as_deref()
        .map(|text| {
            let trimmed = text.trim();
            !trimmed.is_empty() && !trimmed.starts_with('/')
        })
        .unwrap_or(false)
        && !msg.is_voice
        && !msg.is_photo
        && !msg.is_sticker
        && !msg.is_document
        && !msg.is_video
        && msg.callback_query_id.is_none()
        && msg.callback_data.is_none()
}

/// Returns the routable Telegram forum topic thread ID (General topic `1` is root).
pub fn telegram_routable_topic_thread(thread_id: Option<i64>) -> Option<i64> {
    match thread_id {
        Some(id) if id > 1 => Some(id),
        _ => None,
    }
}

#[derive(Deserialize)]
struct ExtendedTelegramMessageMeta {
    #[serde(default)]
    photo: Option<Vec<PhotoSize>>,
    #[serde(default)]
    voice: Option<Voice>,
    #[serde(default)]
    audio: Option<Audio>,
    #[serde(default)]
    document: Option<Document>,
    #[serde(default)]
    video: Option<Video>,
    #[serde(default)]
    animation: Option<Animation>,
    #[serde(default)]
    video_note: Option<VideoNote>,
    #[serde(default)]
    sticker: Option<Sticker>,
    #[serde(default)]
    media_group_id: Option<String>,
}

/// Parse a raw Telegram Bot API `Update` JSON value into a full inbound payload
/// preserving `photo`, `voice`, `audio`, `document`, `video`, `animation`,
/// `video_note`, `sticker`, `media_group_id`, captions, and oversized notices.
pub fn parse_telegram_update_payload(raw: &serde_json::Value) -> Option<TelegramInboundPayload> {
    let update: Update = serde_json::from_value(raw.clone()).ok()?;
    let incoming = TelegramAdapter::parse_update(&update)?;
    let meta = raw
        .get("message")
        .and_then(|msg| serde_json::from_value::<ExtendedTelegramMessageMeta>(msg.clone()).ok());

    let mut media = Vec::new();
    let mut oversized_notices = Vec::new();
    let mut media_group_id = None;

    if let Some(meta) = meta {
        media_group_id = meta.media_group_id.clone();
        collect_extended_media(&meta, &mut media, &mut oversized_notices);
    }
    if media.is_empty() && oversized_notices.is_empty() {
        media = extract_telegram_media_descriptors(&incoming);
    }

    Some(TelegramInboundPayload {
        incoming,
        media,
        media_group_id,
        oversized_notices,
    })
}

fn push_descriptor_with_limit(
    desc: TelegramMediaDescriptor,
    max_bytes: u64,
    media: &mut Vec<TelegramMediaDescriptor>,
    oversized_notices: &mut Vec<String>,
) {
    if desc.oversized {
        let name = desc
            .file_name
            .as_deref()
            .unwrap_or_else(|| desc.kind.default_filename());
        let size_note = desc
            .file_size
            .map(|sz| format!("{sz} bytes"))
            .unwrap_or_else(|| "unknown size".to_string());
        oversized_notices.push(format!(
            "[oversized {} attachment '{}' ({size_note}) exceeds {} byte limit]",
            desc.kind.as_str(),
            sanitize_display_name(name),
            max_bytes
        ));
    }
    media.push(desc);
}

fn collect_extended_media(
    meta: &ExtendedTelegramMessageMeta,
    media: &mut Vec<TelegramMediaDescriptor>,
    oversized_notices: &mut Vec<String>,
) {
    if let Some(photo) = meta.photo.as_ref().and_then(|items| items.last()) {
        media.push(TelegramMediaDescriptor {
            kind: InboundMediaKind::Photo,
            file_id: photo.file_id.clone(),
            file_name: Some("photo.jpg".to_string()),
            mime_type: Some("image/jpeg".to_string()),
            file_size: None,
            duration_secs: None,
            oversized: false,
        });
    }
    if let Some(voice) = &meta.voice {
        media.push(TelegramMediaDescriptor {
            kind: InboundMediaKind::Voice,
            file_id: voice.file_id.clone(),
            file_name: Some("voice.ogg".to_string()),
            mime_type: Some("audio/ogg".to_string()),
            file_size: None,
            duration_secs: Some(voice.duration),
            oversized: false,
        });
    }
    if let Some(audio) = &meta.audio {
        let oversized = audio
            .file_size
            .is_some_and(|sz| sz > TELEGRAM_MAX_DOCUMENT_SIZE_BYTES);
        let name = audio
            .file_name
            .clone()
            .or_else(|| audio.title.as_deref().map(|t| format!("{t}.mp3")))
            .or_else(|| Some("audio.mp3".to_string()));
        push_descriptor_with_limit(
            TelegramMediaDescriptor {
                kind: InboundMediaKind::Audio,
                file_id: audio.file_id.clone(),
                file_name: name,
                mime_type: audio
                    .mime_type
                    .clone()
                    .or_else(|| Some("audio/mpeg".to_string())),
                file_size: audio.file_size,
                duration_secs: audio.duration,
                oversized,
            },
            TELEGRAM_MAX_DOCUMENT_SIZE_BYTES,
            media,
            oversized_notices,
        );
    }
    if let Some(doc) = &meta.document {
        let oversized = doc
            .file_size
            .is_some_and(|sz| sz > TELEGRAM_MAX_DOCUMENT_SIZE_BYTES);
        push_descriptor_with_limit(
            TelegramMediaDescriptor {
                kind: InboundMediaKind::Document,
                file_id: doc.file_id.clone(),
                file_name: doc.file_name.clone(),
                mime_type: doc.mime_type.clone(),
                file_size: doc.file_size,
                duration_secs: None,
                oversized,
            },
            TELEGRAM_MAX_DOCUMENT_SIZE_BYTES,
            media,
            oversized_notices,
        );
    }
    if let Some(video) = &meta.video {
        let oversized = video
            .file_size
            .is_some_and(|sz| sz > TELEGRAM_MAX_VIDEO_SIZE_BYTES);
        push_descriptor_with_limit(
            TelegramMediaDescriptor {
                kind: InboundMediaKind::Video,
                file_id: video.file_id.clone(),
                file_name: video.file_name.clone(),
                mime_type: video
                    .mime_type
                    .clone()
                    .or_else(|| Some("video/mp4".to_string())),
                file_size: video.file_size,
                duration_secs: video.duration,
                oversized,
            },
            TELEGRAM_MAX_VIDEO_SIZE_BYTES,
            media,
            oversized_notices,
        );
    }
    if let Some(anim) = &meta.animation {
        let oversized = anim
            .file_size
            .is_some_and(|sz| sz > TELEGRAM_MAX_VIDEO_SIZE_BYTES);
        push_descriptor_with_limit(
            TelegramMediaDescriptor {
                kind: InboundMediaKind::Animation,
                file_id: anim.file_id.clone(),
                file_name: anim
                    .file_name
                    .clone()
                    .or_else(|| Some("animation.mp4".to_string())),
                mime_type: anim
                    .mime_type
                    .clone()
                    .or_else(|| Some("video/mp4".to_string())),
                file_size: anim.file_size,
                duration_secs: anim.duration,
                oversized,
            },
            TELEGRAM_MAX_VIDEO_SIZE_BYTES,
            media,
            oversized_notices,
        );
    }
    if let Some(vn) = &meta.video_note {
        let oversized = vn
            .file_size
            .is_some_and(|sz| sz > TELEGRAM_MAX_VIDEO_SIZE_BYTES);
        push_descriptor_with_limit(
            TelegramMediaDescriptor {
                kind: InboundMediaKind::VideoNote,
                file_id: vn.file_id.clone(),
                file_name: Some("video_note.mp4".to_string()),
                mime_type: Some("video/mp4".to_string()),
                file_size: vn.file_size,
                duration_secs: vn.duration,
                oversized,
            },
            TELEGRAM_MAX_VIDEO_SIZE_BYTES,
            media,
            oversized_notices,
        );
    }
    if let Some(sticker) = &meta.sticker {
        let name = sticker
            .emoji
            .as_deref()
            .map(|e| format!("sticker_{e}.webp"))
            .unwrap_or_else(|| "sticker.webp".to_string());
        media.push(TelegramMediaDescriptor {
            kind: InboundMediaKind::Sticker,
            file_id: sticker.file_id.clone(),
            file_name: Some(name),
            mime_type: Some("image/webp".to_string()),
            file_size: None,
            duration_secs: None,
            oversized: false,
        });
    }
}

/// Extract structured media descriptors from a parsed `telegram::IncomingMessage`.
pub fn extract_telegram_media_descriptors(msg: &IncomingMessage) -> Vec<TelegramMediaDescriptor> {
    let mut out = Vec::new();
    if let Some(file_id) = &msg.photo_file_id {
        out.push(TelegramMediaDescriptor {
            kind: InboundMediaKind::Photo,
            file_id: file_id.clone(),
            file_name: Some("photo.jpg".to_string()),
            mime_type: Some("image/jpeg".to_string()),
            file_size: None,
            duration_secs: None,
            oversized: false,
        });
    }
    if let Some(file_id) = &msg.voice_file_id {
        out.push(TelegramMediaDescriptor {
            kind: InboundMediaKind::Voice,
            file_id: file_id.clone(),
            file_name: Some("voice.ogg".to_string()),
            mime_type: Some("audio/ogg".to_string()),
            file_size: None,
            duration_secs: None,
            oversized: false,
        });
    }
    if let Some(file_id) = &msg.document_file_id {
        let is_audio = msg
            .document_mime_type
            .as_deref()
            .is_some_and(|m| m.to_ascii_lowercase().starts_with("audio/"));
        let kind = if is_audio {
            InboundMediaKind::Audio
        } else {
            InboundMediaKind::Document
        };
        let oversized = msg
            .document_file_size
            .is_some_and(|sz| sz > TELEGRAM_MAX_DOCUMENT_SIZE_BYTES);
        out.push(TelegramMediaDescriptor {
            kind,
            file_id: file_id.clone(),
            file_name: msg.document_file_name.clone(),
            mime_type: msg.document_mime_type.clone(),
            file_size: msg.document_file_size,
            duration_secs: None,
            oversized,
        });
    }
    if let Some(file_id) = &msg.video_file_id {
        let kind = match msg.video_file_name.as_deref() {
            Some("animation.mp4") => InboundMediaKind::Animation,
            Some("video_note.mp4") => InboundMediaKind::VideoNote,
            _ => InboundMediaKind::Video,
        };
        let oversized = msg
            .video_file_size
            .is_some_and(|sz| sz > TELEGRAM_MAX_VIDEO_SIZE_BYTES);
        out.push(TelegramMediaDescriptor {
            kind,
            file_id: file_id.clone(),
            file_name: msg.video_file_name.clone(),
            mime_type: msg.video_mime_type.clone(),
            file_size: msg.video_file_size,
            duration_secs: None,
            oversized,
        });
    }
    if let Some(file_id) = &msg.sticker_file_id {
        out.push(TelegramMediaDescriptor {
            kind: InboundMediaKind::Sticker,
            file_id: file_id.clone(),
            file_name: Some("sticker.webp".to_string()),
            mime_type: Some("image/webp".to_string()),
            file_size: None,
            duration_secs: None,
            oversized: false,
        });
    }
    out
}

#[derive(Debug, Clone)]
struct PendingMediaGroup {
    payload: TelegramInboundPayload,
    updated_at: Instant,
}

/// Coalesces Telegram album updates sharing `(chat_id, media_group_id)` into one turn.
#[derive(Debug, Default)]
pub struct TelegramMediaGroupCoalescer {
    groups: HashMap<(i64, String), PendingMediaGroup>,
}

impl TelegramMediaGroupCoalescer {
    pub fn push(&mut self, payload: TelegramInboundPayload) -> Option<TelegramInboundPayload> {
        self.push_at(payload, Instant::now())
    }

    pub fn push_at(
        &mut self,
        payload: TelegramInboundPayload,
        now: Instant,
    ) -> Option<TelegramInboundPayload> {
        let Some(group_id) = payload.media_group_id.clone() else {
            return Some(payload);
        };
        let key = (payload.incoming.chat_id, group_id);
        match self.groups.get_mut(&key) {
            Some(entry) => {
                entry.updated_at = now;
                let existing = &mut entry.payload;
                existing.media.extend(payload.media);
                existing.oversized_notices.extend(payload.oversized_notices);
                if let Some(caption) = payload
                    .incoming
                    .text
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    match existing.incoming.text.as_deref().map(str::trim) {
                        Some(prev) if !prev.is_empty() => {
                            existing.incoming.text = Some(format!("{prev}\n{caption}"));
                        }
                        _ => {
                            existing.incoming.text = Some(caption.to_string());
                        }
                    }
                }
            }
            None => {
                self.groups.insert(
                    key,
                    PendingMediaGroup {
                        payload,
                        updated_at: now,
                    },
                );
            }
        }
        None
    }

    pub fn pending_len(&self) -> usize {
        self.groups.len()
    }

    /// Discard any buffered album updates belonging to `(chat_id, thread_id)`.
    pub fn clear_lane(&mut self, chat_id: i64, thread_id: Option<i64>) -> usize {
        let before = self.groups.len();
        self.groups.retain(|_, entry| {
            !(entry.payload.incoming.chat_id == chat_id
                && telegram_routable_topic_thread(entry.payload.incoming.message_thread_id)
                    == thread_id)
        });
        before.saturating_sub(self.groups.len())
    }

    pub fn next_ready_delay(&self, delay: Duration) -> Option<Duration> {
        let now = Instant::now();
        self.groups
            .values()
            .map(|entry| {
                let ready_at = entry.updated_at + delay;
                ready_at.saturating_duration_since(now)
            })
            .min()
    }

    pub fn drain_ready(&mut self, delay: Duration) -> Vec<TelegramInboundPayload> {
        self.drain_ready_at(Instant::now(), delay)
    }

    pub fn drain_ready_at(&mut self, now: Instant, delay: Duration) -> Vec<TelegramInboundPayload> {
        let mut ready_keys: Vec<_> = self
            .groups
            .iter()
            .filter(|(_, entry)| now.saturating_duration_since(entry.updated_at) >= delay)
            .map(|(key, entry)| (entry.updated_at, key.clone()))
            .collect();
        ready_keys.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        ready_keys
            .into_iter()
            .filter_map(|(_, key)| self.groups.remove(&key).map(|entry| entry.payload))
            .collect()
    }

    pub fn flush_group(
        &mut self,
        chat_id: i64,
        media_group_id: &str,
    ) -> Option<TelegramInboundPayload> {
        self.groups
            .remove(&(chat_id, media_group_id.to_string()))
            .map(|entry| entry.payload)
    }

    pub fn drain_all(&mut self) -> Vec<TelegramInboundPayload> {
        self.groups
            .drain()
            .map(|(_, entry)| entry.payload)
            .collect()
    }
}

/// Convert a parsed `telegram::IncomingMessage` into a `GatewayIncomingMessage`,
/// preserving all parsed media fields and captions (never dropping caption +
/// attachment, and never mapping documents/stickers/audio/animation/video_note
/// to `[unsupported message]`).
pub fn telegram_gateway_message(msg: IncomingMessage) -> GatewayIncomingMessage {
    let media = extract_telegram_media_descriptors(&msg);
    let mut oversized_notices = Vec::new();
    for item in &media {
        if item.oversized {
            let max_bytes = match item.kind {
                InboundMediaKind::Video
                | InboundMediaKind::Animation
                | InboundMediaKind::VideoNote => TELEGRAM_MAX_VIDEO_SIZE_BYTES,
                _ => TELEGRAM_MAX_DOCUMENT_SIZE_BYTES,
            };
            let name = item
                .file_name
                .as_deref()
                .unwrap_or_else(|| item.kind.default_filename());
            oversized_notices.push(format!(
                "[oversized {} attachment '{}' exceeds {} byte limit]",
                item.kind.as_str(),
                sanitize_display_name(name),
                max_bytes
            ));
        }
    }
    let notes = media
        .iter()
        .filter(|m| !m.oversized)
        .map(|m| format_inbound_media_carrier_line(m, None))
        .collect::<Vec<_>>();
    build_gateway_message(msg, &media, &notes, &oversized_notices)
}

/// Download all non-oversized Telegram attachments via `getFile` into `cache_dir`
/// with strict size limits and produce a `GatewayIncomingMessage` whose carrier
/// notes point at the real cached files for vision/STT/document enrichment.
pub async fn telegram_gateway_message_with_downloads(
    adapter: &TelegramAdapter,
    payload: TelegramInboundPayload,
    cache_dir: &Path,
    max_bytes: u64,
) -> GatewayIncomingMessage {
    let mut notes = Vec::new();
    let mut notices = payload.oversized_notices;

    for item in &payload.media {
        if item.oversized {
            continue;
        }
        let hint = item
            .file_name
            .as_deref()
            .unwrap_or_else(|| item.kind.default_filename());
        match adapter
            .download_file_to_cache(
                &item.file_id,
                cache_dir,
                item.kind.as_str(),
                Some(hint),
                max_bytes,
            )
            .await
        {
            Ok(path) => {
                notes.push(format_inbound_media_carrier_line(item, Some(&path)));
            }
            Err(err) => {
                warn!(
                    kind = item.kind.as_str(),
                    file_id = %item.file_id,
                    error = %err,
                    "Inbound Telegram media download failed"
                );
                let safe_name = sanitize_display_name(hint);
                if err.to_string().contains("exceeds size limit") {
                    notices.push(format!(
                        "[oversized {} attachment '{}' exceeds {} byte limit]",
                        item.kind.as_str(),
                        safe_name,
                        max_bytes
                    ));
                } else {
                    notices.push(format!(
                        "[inbound {} attachment '{}' could not be downloaded]",
                        item.kind.as_str(),
                        safe_name
                    ));
                }
            }
        }
    }

    build_gateway_message(payload.incoming, &payload.media, &notes, &notices)
}

fn format_inbound_media_carrier_line(
    item: &TelegramMediaDescriptor,
    cached_path: Option<&Path>,
) -> String {
    let kind = item.kind.as_str();
    let mime = item
        .mime_type
        .as_deref()
        .unwrap_or_else(|| item.kind.default_mime());
    let name = sanitize_display_name(
        item.file_name
            .as_deref()
            .unwrap_or_else(|| item.kind.default_filename()),
    );
    match cached_path {
        Some(path) => format!(
            "[inbound_media kind={kind} mime={mime} name={name} path={}]",
            path.display()
        ),
        None => format!(
            "[inbound_media kind={kind} mime={mime} name={name} file_id={}]",
            item.file_id
        ),
    }
}

fn build_gateway_message(
    msg: IncomingMessage,
    media: &[TelegramMediaDescriptor],
    media_notes: &[String],
    notices: &[String],
) -> GatewayIncomingMessage {
    let has_media_sections = !media.is_empty() || !media_notes.is_empty() || !notices.is_empty();
    let caption = if has_media_sections {
        msg.text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    } else {
        msg.text
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned)
    };

    let mut sections = Vec::new();
    if let Some(text) = caption {
        sections.push(text);
    } else if let Some(first) = media.first() {
        sections.push(first.kind.placeholder().to_string());
    } else if notices.is_empty() {
        let fallback = if msg.is_voice {
            InboundMediaKind::Voice.placeholder()
        } else if msg.is_photo {
            InboundMediaKind::Photo.placeholder()
        } else if msg.is_document {
            InboundMediaKind::Document.placeholder()
        } else if msg.is_sticker {
            InboundMediaKind::Sticker.placeholder()
        } else if msg.is_video {
            InboundMediaKind::Video.placeholder()
        } else {
            "[unsupported message]"
        };
        sections.push(fallback.to_string());
    }
    sections.extend(media_notes.iter().cloned());
    sections.extend(notices.iter().cloned());

    let text = sections.join("\n");
    let user_id = msg
        .user_id
        .map(|id| id.to_string())
        .or(msg.username)
        .unwrap_or_else(|| "unknown".to_string());
    let thread_id = telegram_routable_topic_thread(msg.message_thread_id);
    let chat_id = match thread_id {
        Some(tid) => format!("{}:{}", msg.chat_id, tid),
        None => msg.chat_id.to_string(),
    };

    GatewayIncomingMessage {
        platform: "telegram".to_string(),
        chat_id,
        user_id,
        text,
        message_id: Some(msg.message_id.to_string()),
        thread_id: thread_id.map(|id| id.to_string()),
        is_dm: msg.chat_id > 0,
    }
}

fn sanitize_display_name(raw: &str) -> String {
    let leaf = Path::new(raw)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(raw);
    let cleaned: String = leaf
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | '\0' | '\r' | '\n' | '[' | ']'))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "attachment".to_string()
    } else {
        trimmed.to_string()
    }
}
