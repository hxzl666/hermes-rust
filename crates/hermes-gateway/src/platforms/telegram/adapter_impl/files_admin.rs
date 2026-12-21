impl TelegramAdapter {
    /// Fetch Telegram file metadata via `getFile`.
    pub async fn get_file_metadata(&self, file_id: &str) -> Result<TelegramFile, GatewayError> {
        let url = format!("{}/getFile", self.api_base);
        let body = serde_json::json!({ "file_id": file_id });

        let resp: TelegramResponse<TelegramFile> = self.post_json(&url, &body).await?;

        resp.result.ok_or_else(|| {
            GatewayError::ConnectionFailed(
                resp.description.unwrap_or_else(|| "getFile failed".into()),
            )
        })
    }

    /// Build the download URL for a Telegram `file_path` returned by `getFile`.
    ///
    /// Preserves the canonical `https://api.telegram.org/file/bot<token>/<path>`
    /// format for the public Bot API while supporting custom/mock `api_base`
    /// origins for local Bot API servers and offline tests.
    pub fn file_download_url(&self, file_path: &str) -> String {
        let trimmed = file_path.trim_start_matches('/');
        let base = self.api_base.trim_end_matches('/');
        if base.starts_with("https://api.telegram.org/") {
            format!(
                "https://api.telegram.org/file/bot{}/{}",
                self.config.token, trimmed
            )
        } else {
            let origin = base
                .strip_suffix(&format!("/bot{}", self.config.token))
                .unwrap_or(base);
            format!("{}/file/bot{}/{}", origin, self.config.token, trimmed)
        }
    }

    /// Download a file from Telegram by file_id.
    /// Returns the URL from which the file can be downloaded.
    pub async fn get_file_url(&self, file_id: &str) -> Result<String, GatewayError> {
        let file = self.get_file_metadata(file_id).await?;
        let file_path = file
            .file_path
            .ok_or_else(|| GatewayError::ConnectionFailed("File path not available".into()))?;

        Ok(format!(
            "https://api.telegram.org/file/bot{}/{}",
            self.config.token, file_path
        ))
    }

    /// Download a Telegram file via `getFile` with strict byte limits into `cache_dir`.
    pub async fn download_file_to_cache(
        &self,
        file_id: &str,
        cache_dir: &std::path::Path,
        kind: &str,
        file_name_hint: Option<&str>,
        max_bytes: u64,
    ) -> Result<std::path::PathBuf, GatewayError> {
        let file = self.get_file_metadata(file_id).await?;
        if max_bytes > 0 {
            if let Some(size) = file.file_size.filter(|&sz| sz > max_bytes) {
                return Err(GatewayError::ConnectionFailed(format!(
                    "Inbound Telegram {kind} exceeds size limit ({size} > {max_bytes} bytes)"
                )));
            }
        }
        let remote_path = file
            .file_path
            .ok_or_else(|| GatewayError::ConnectionFailed("File path not available".into()))?;
        let url = self.file_download_url(&remote_path);
        let bytes = self
            .download_bytes_with_limit(&url, kind, max_bytes)
            .await?;
        let fallback_name = std::path::Path::new(&remote_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("attachment");
        let leaf = sanitize_telegram_cache_filename(file_name_hint.unwrap_or(fallback_name), kind);
        write_telegram_cache_file(cache_dir, kind, &leaf, &bytes).await
    }

    async fn download_bytes_with_limit(
        &self,
        url: &str,
        kind: &str,
        max_bytes: u64,
    ) -> Result<Vec<u8>, GatewayError> {
        let mut resp = self.client.get(url).send().await.map_err(|e| {
            GatewayError::ConnectionFailed(format!(
                "Telegram file download failed: {}",
                e.without_url()
            ))
        })?;
        if !resp.status().is_success() {
            return Err(GatewayError::ConnectionFailed(format!(
                "Telegram file download returned HTTP {}",
                resp.status()
            )));
        }
        if max_bytes > 0 {
            if let Some(len) = resp.content_length().filter(|&sz| sz > max_bytes) {
                return Err(GatewayError::ConnectionFailed(format!(
                    "Inbound Telegram {kind} exceeds size limit ({len} > {max_bytes} bytes)"
                )));
            }
        }
        let mut out = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| {
            GatewayError::ConnectionFailed(format!(
                "Telegram file read failed: {}",
                e.without_url()
            ))
        })? {
            let next_len = (out.len() as u64).saturating_add(chunk.len() as u64);
            if max_bytes > 0 && next_len > max_bytes {
                return Err(GatewayError::ConnectionFailed(format!(
                    "Inbound Telegram {kind} exceeds size limit ({next_len} > {max_bytes} bytes)"
                )));
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    // -----------------------------------------------------------------------
    // Group chat helpers
    // -----------------------------------------------------------------------

    /// Get information about a chat member (useful for admin checks).
    pub async fn get_chat_member(
        &self,
        chat_id: &str,
        user_id: i64,
    ) -> Result<ChatMember, GatewayError> {
        let url = format!("{}/getChatMember", self.api_base);
        let body = serde_json::json!({
            "chat_id": chat_id,
            "user_id": user_id,
        });

        let resp: TelegramResponse<ChatMember> = self.post_json(&url, &body).await?;

        resp.result.ok_or_else(|| {
            GatewayError::Platform(
                resp.description
                    .unwrap_or_else(|| "getChatMember failed".into()),
            )
        })
    }

    /// Check if a user is an admin or creator in a chat.
    pub async fn is_admin(&self, chat_id: &str, user_id: i64) -> Result<bool, GatewayError> {
        let member = self.get_chat_member(chat_id, user_id).await?;
        Ok(matches!(
            member.status.as_str(),
            "administrator" | "creator"
        ))
    }

    /// Check whether a text message mentions this bot (for group filtering).
    ///
    /// Returns `true` if the message contains `@bot_username` or if the
    /// bot_username is not configured (pass-through).
    pub fn is_mentioned_in(&self, text: &str) -> bool {
        match self.config.bot_username {
            Some(ref bot_user) => {
                let mention = format!("@{}", bot_user);
                text.contains(&mention)
            }
            None => true,
        }
    }

    /// Strip the bot mention from text, returning the cleaned message.
    pub fn strip_mention(&self, text: &str) -> String {
        match self.config.bot_username {
            Some(ref bot_user) => {
                let mention = format!("@{}", bot_user);
                text.replace(&mention, "").trim().to_string()
            }
            None => text.to_string(),
        }
    }

    /// Return true if this Telegram document can be processed by parity flows.
    pub fn is_supported_document(doc: &Document) -> bool {
        let ext = doc
            .file_name
            .as_deref()
            .and_then(Self::extract_extension)
            .or_else(|| doc.mime_type.as_deref().and_then(Self::extension_from_mime));
        ext.map(|e| SUPPORTED_DOCUMENT_EXTENSIONS.contains(&e.as_str()))
            .unwrap_or(false)
    }

    /// Return true if this Telegram document exceeds processing size limits.
    pub fn document_exceeds_size_limit(doc: &Document) -> bool {
        doc.file_size
            .map(|sz| sz > TELEGRAM_MAX_DOCUMENT_SIZE_BYTES)
            .unwrap_or(true)
    }

    /// Return true if this Telegram video exceeds processing size limits.
    pub fn video_exceeds_size_limit(video: &Video) -> bool {
        video
            .file_size
            .map(|sz| sz > TELEGRAM_MAX_VIDEO_SIZE_BYTES)
            .unwrap_or(true)
    }

    fn extract_extension(name: &str) -> Option<String> {
        std::path::Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .filter(|e| !e.is_empty())
    }

    fn extension_from_mime(mime: &str) -> Option<String> {
        let normalized = mime
            .split(';')
            .next()
            .unwrap_or(mime)
            .trim()
            .to_ascii_lowercase();
        match normalized.as_str() {
            "application/pdf" => Some("pdf".to_string()),
            "text/markdown" => Some("md".to_string()),
            "text/plain" => Some("txt".to_string()),
            "text/csv" => Some("csv".to_string()),
            "application/json" => Some("json".to_string()),
            "application/x-yaml" | "text/yaml" => Some("yaml".to_string()),
            "application/xml" | "text/xml" => Some("xml".to_string()),
            "text/html" => Some("html".to_string()),
            "application/zip" => Some("zip".to_string()),
            "image/png" => Some("png".to_string()),
            "image/jpeg" => Some("jpg".to_string()),
            "image/webp" => Some("webp".to_string()),
            "image/gif" => Some("gif".to_string()),
            "audio/ogg" | "audio/opus" => Some("ogg".to_string()),
            "audio/mpeg" => Some("mp3".to_string()),
            "audio/mp4" | "audio/x-m4a" => Some("m4a".to_string()),
            "audio/wav" | "audio/x-wav" => Some("wav".to_string()),
            "video/mp4" => Some("mp4".to_string()),
            "video/webm" => Some("webm".to_string()),
            "video/quicktime" => Some("mov".to_string()),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => {
                Some("docx".to_string())
            }
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => {
                Some("xlsx".to_string())
            }
            "application/vnd.openxmlformats-officedocument.presentationml.presentation" => {
                Some("pptx".to_string())
            }
            _ => None,
        }
    }
}

fn sanitize_telegram_cache_filename(raw: &str, kind: &str) -> String {
    let base = std::path::Path::new(raw)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | '\0' | '\r' | '\n'))
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.');
    if trimmed.is_empty() {
        format!("{kind}.bin")
    } else {
        trimmed.to_string()
    }
}

async fn write_telegram_cache_file(
    cache_dir: &std::path::Path,
    kind: &str,
    leaf_name: &str,
    bytes: &[u8],
) -> Result<std::path::PathBuf, GatewayError> {
    use tokio::io::AsyncWriteExt;

    let subdir = cache_dir.join(match kind {
        "photo" | "image" | "sticker" => "images",
        "voice" | "audio" => "audio",
        "video" | "animation" | "video_note" => "videos",
        _ => "documents",
    });
    tokio::fs::create_dir_all(&subdir).await.map_err(|e| {
        GatewayError::ConnectionFailed(format!("Failed to create media cache dir: {e}"))
    })?;
    let path = subdir.join(format!("{}_{}", uuid::Uuid::new_v4(), leaf_name));
    let mut opts = tokio::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let mut file = opts.open(&path).await.map_err(|e| {
        GatewayError::ConnectionFailed(format!("Failed to create cached media file: {e}"))
    })?;
    if let Err(err) = async {
        file.write_all(bytes).await?;
        file.flush().await
    }
    .await
    {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(GatewayError::ConnectionFailed(format!(
            "Failed to write cached media file: {err}"
        )));
    }
    Ok(path)
}
