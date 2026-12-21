impl TelegramAdapter {
    /// Send a document file.
    pub async fn send_document(
        &self,
        chat_id: &str,
        file_path: &str,
        caption: Option<&str>,
    ) -> Result<i64, GatewayError> {
        self.send_multipart_with_options(TelegramMultipartRequest {
            chat_id,
            file_path,
            caption,
            method: "sendDocument",
            field_name: "document",
            reply_to_message_id: None,
            message_thread_id: None,
        })
        .await
    }

    pub async fn send_document_with_options(
        &self,
        chat_id: &str,
        file_path: &str,
        caption: Option<&str>,
        reply_to_message_id: Option<i64>,
        message_thread_id: Option<i64>,
    ) -> Result<i64, GatewayError> {
        self.send_multipart_with_options(TelegramMultipartRequest {
            chat_id,
            file_path,
            caption,
            method: "sendDocument",
            field_name: "document",
            reply_to_message_id,
            message_thread_id,
        })
        .await
    }

    /// Send a photo file.
    pub async fn send_photo(
        &self,
        chat_id: &str,
        file_path: &str,
        caption: Option<&str>,
    ) -> Result<i64, GatewayError> {
        self.send_multipart_with_options(TelegramMultipartRequest {
            chat_id,
            file_path,
            caption,
            method: "sendPhoto",
            field_name: "photo",
            reply_to_message_id: None,
            message_thread_id: None,
        })
        .await
    }

    pub async fn send_photo_with_options(
        &self,
        chat_id: &str,
        file_path: &str,
        caption: Option<&str>,
        reply_to_message_id: Option<i64>,
        message_thread_id: Option<i64>,
    ) -> Result<i64, GatewayError> {
        self.send_multipart_with_options(TelegramMultipartRequest {
            chat_id,
            file_path,
            caption,
            method: "sendPhoto",
            field_name: "photo",
            reply_to_message_id,
            message_thread_id,
        })
        .await
    }

    /// Send an audio file.
    pub async fn send_audio(
        &self,
        chat_id: &str,
        file_path: &str,
        caption: Option<&str>,
    ) -> Result<i64, GatewayError> {
        self.send_multipart(chat_id, file_path, caption, "sendAudio", "audio")
            .await
    }

    /// Send a video file.
    pub async fn send_video(
        &self,
        chat_id: &str,
        file_path: &str,
        caption: Option<&str>,
    ) -> Result<i64, GatewayError> {
        self.send_multipart(chat_id, file_path, caption, "sendVideo", "video")
            .await
    }

    /// Send a voice message (OGG Opus).
    pub async fn send_voice(
        &self,
        chat_id: &str,
        file_path: &str,
        caption: Option<&str>,
    ) -> Result<i64, GatewayError> {
        self.send_multipart(chat_id, file_path, caption, "sendVoice", "voice")
            .await
    }

    /// Send an animation (GIF / MPEG4).
    pub async fn send_animation(
        &self,
        chat_id: &str,
        file_path: &str,
        caption: Option<&str>,
    ) -> Result<i64, GatewayError> {
        self.send_multipart(chat_id, file_path, caption, "sendAnimation", "animation")
            .await
    }

    /// Send a sticker by file path.
    pub async fn send_sticker(&self, chat_id: &str, file_path: &str) -> Result<i64, GatewayError> {
        self.send_multipart(chat_id, file_path, None, "sendSticker", "sticker")
            .await
    }

    /// Send a sticker by its `file_id` (already on Telegram servers).
    pub async fn send_sticker_by_id(
        &self,
        chat_id: &str,
        sticker_file_id: &str,
    ) -> Result<i64, GatewayError> {
        let body = serde_json::json!({
            "chat_id": chat_id,
            "sticker": sticker_file_id,
        });

        let url = format!("{}/sendSticker", self.api_base);
        let resp: TelegramResponse<SentMessage> = self.post_json(&url, &body).await?;

        resp.result.map(|m| m.message_id).ok_or_else(|| {
            GatewayError::SendFailed(
                resp.description
                    .unwrap_or_else(|| "sendSticker failed".into()),
            )
        })
    }

    /// Send a remote image URL via `sendDocument` (`[[as_document]]` uncompressed mode).
    pub async fn send_image_url_as_document(
        &self,
        chat_id: &str,
        image_url: &str,
        caption: Option<&str>,
        reply_to_message_id: Option<i64>,
        message_thread_id: Option<i64>,
    ) -> Result<(), GatewayError> {
        let (chat_id, inferred_thread_id) = Self::split_gateway_chat_thread(chat_id);
        let message_thread_id = message_thread_id.or(inferred_thread_id);
        let mut body = serde_json::json!({
            "chat_id": chat_id,
            "document": image_url,
        });
        if let Some(cap) = caption.map(str::trim).filter(|s| !s.is_empty()) {
            let truncated = crate::stream::truncate_utf16(cap, MAX_CAPTION_LENGTH);
            body["caption"] = serde_json::Value::String(truncated);
        }
        if let Some(reply_id) = reply_to_message_id {
            body["reply_to_message_id"] = serde_json::Value::Number(reply_id.into());
        }
        if let Some(thread_id) = message_thread_id {
            body["message_thread_id"] = serde_json::Value::Number(thread_id.into());
        }
        let _resp: TelegramResponse<SentMessage> = self
            .send_json_with_thread_fallback("sendDocument", body)
            .await?;
        Ok(())
    }

    /// Route a local file upload honoring `[[as_document]]` and `[[audio_as_voice]]`,
    /// preserving per-reply `reply_to_message_id` and `message_thread_id`.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_file_routed_with_options(
        &self,
        chat_id: &str,
        file_path: &str,
        caption: Option<&str>,
        as_voice: bool,
        as_document: bool,
        reply_to_message_id: Option<i64>,
        message_thread_id: Option<i64>,
    ) -> Result<i64, GatewayError> {
        if as_document {
            return self
                .send_document_with_options(
                    chat_id,
                    file_path,
                    caption,
                    reply_to_message_id,
                    message_thread_id,
                )
                .await;
        }

        let ext = std::path::Path::new(file_path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        if as_voice && Self::is_voice_convertible_audio_ext(&ext) {
            if matches!(ext.as_str(), "ogg" | "oga" | "opus") {
                return self
                    .send_multipart_with_options(TelegramMultipartRequest {
                        chat_id,
                        file_path,
                        caption: None,
                        method: "sendVoice",
                        field_name: "voice",
                        reply_to_message_id,
                        message_thread_id,
                    })
                    .await;
            }
            match transcode_audio_to_ogg_opus(file_path).await {
                Ok(temp_ogg) => {
                    let result = self
                        .send_multipart_with_options(TelegramMultipartRequest {
                            chat_id,
                            file_path: temp_ogg.to_str().unwrap_or(file_path),
                            caption: None,
                            method: "sendVoice",
                            field_name: "voice",
                            reply_to_message_id,
                            message_thread_id,
                        })
                        .await;
                    let _ = tokio::fs::remove_file(&temp_ogg).await;
                    return result;
                }
                Err(reason) => {
                    warn!(
                        ext = %ext,
                        reason = %reason,
                        "[[audio_as_voice]] OGG Opus transcoder unavailable; falling back to sendDocument instead of silent sendAudio"
                    );
                    return self
                        .send_document_with_options(
                            chat_id,
                            file_path,
                            caption,
                            reply_to_message_id,
                            message_thread_id,
                        )
                        .await;
                }
            }
        }

        let (method, field_name) = Self::media_method_for_extension(&ext);
        self.send_multipart_with_options(TelegramMultipartRequest {
            chat_id,
            file_path,
            caption,
            method,
            field_name,
            reply_to_message_id,
            message_thread_id,
        })
        .await
    }

    fn is_voice_convertible_audio_ext(ext: &str) -> bool {
        matches!(
            ext,
            "ogg" | "oga" | "opus" | "mp3" | "wav" | "m4a" | "aac" | "flac" | "wma" | "webm"
        )
    }

    /// Shared multipart upload for all media-sending endpoints.
    async fn send_multipart(
        &self,
        chat_id: &str,
        file_path: &str,
        caption: Option<&str>,
        method: &str,
        field_name: &str,
    ) -> Result<i64, GatewayError> {
        self.send_multipart_with_options(TelegramMultipartRequest {
            chat_id,
            file_path,
            caption,
            method,
            field_name,
            reply_to_message_id: None,
            message_thread_id: None,
        })
        .await
    }

    async fn send_multipart_with_options(
        &self,
        mut request: TelegramMultipartRequest<'_>,
    ) -> Result<i64, GatewayError> {
        let (chat_id, inferred_thread_id) = Self::split_gateway_chat_thread(request.chat_id);
        request.chat_id = chat_id;
        request.message_thread_id = request.message_thread_id.or(inferred_thread_id);
        match self.send_multipart_with_rate_limit_retry(request).await {
            Ok(id) => Ok(id),
            Err(err)
                if Self::gateway_error_thread_or_reply_missing(&err)
                    && request.has_thread_context() =>
            {
                if let Some(thread_id) = request.message_thread_id {
                    self.prune_stale_dm_topic_binding_target(Some((
                        request.chat_id.to_string(),
                        thread_id.to_string(),
                    )));
                }
                self.send_multipart_with_rate_limit_retry(request.without_thread_context())
                    .await
            }
            Err(err) => Err(err),
        }
    }

    async fn send_multipart_with_rate_limit_retry(
        &self,
        request: TelegramMultipartRequest<'_>,
    ) -> Result<i64, GatewayError> {
        let mut retries = 0u32;
        loop {
            match self.send_multipart_once(request).await {
                Ok(id) => return Ok(id),
                Err(GatewayError::RateLimited { retry_after_secs }) => {
                    retries += 1;
                    if retries > RATE_LIMIT_MAX_RETRIES {
                        return Err(GatewayError::RateLimited { retry_after_secs });
                    }
                    let wait_secs = retry_after_secs.unwrap_or(1).min(30);
                    warn!(
                        method = request.method,
                        retry_after_secs = wait_secs,
                        attempt = retries,
                        "Telegram multipart API rate limited, backing off"
                    );
                    if wait_secs > 0 {
                        tokio::time::sleep(Duration::from_secs(wait_secs)).await;
                    }
                }
                Err(err) => return Err(err),
            }
        }
    }

    async fn send_multipart_once(
        &self,
        request: TelegramMultipartRequest<'_>,
    ) -> Result<i64, GatewayError> {
        let url = format!("{}/{}", self.api_base, request.method);

        let file_bytes = tokio::fs::read(request.file_path).await.map_err(|e| {
            GatewayError::SendFailed(format!("Failed to read file {}: {}", request.file_path, e))
        })?;

        let file_name = std::path::Path::new(request.file_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();

        let part = reqwest::multipart::Part::bytes(file_bytes).file_name(file_name);

        let mut form = reqwest::multipart::Form::new()
            .text("chat_id", request.chat_id.to_string())
            .part(request.field_name.to_string(), part);

        if let Some(cap) = request.caption.map(str::trim).filter(|s| !s.is_empty()) {
            let truncated = crate::stream::truncate_utf16(cap, MAX_CAPTION_LENGTH);
            form = form.text("caption", truncated);
        }

        if let Some(reply_id) = request.reply_to_message_id {
            form = form.text("reply_to_message_id", reply_id.to_string());
        }

        if let Some(thread_id) = request.message_thread_id {
            form = form.text("message_thread_id", thread_id.to_string());
        }

        let resp = self
            .client
            .post(&url)
            .multipart(form)
            .send()
            .await
            .map_err(|e| {
                GatewayError::SendFailed(format!("{} failed: {}", request.method, e.without_url()))
            })?;

        let status = resp.status();
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            let body_text = resp.text().await.unwrap_or_default();
            return Err(GatewayError::RateLimited {
                retry_after_secs: Self::retry_after_from_telegram_body(&body_text),
            });
        }

        let result: TelegramResponse<SentMessage> = resp.json().await.map_err(|e| {
            GatewayError::SendFailed(format!(
                "Failed to parse {} response: {}",
                request.method,
                e.without_url()
            ))
        })?;

        if result.ok {
            result.result.map(|m| m.message_id).ok_or_else(|| {
                GatewayError::SendFailed(
                    result
                        .description
                        .unwrap_or_else(|| format!("{} returned no message", request.method)),
                )
            })
        } else {
            Err(Self::telegram_response_error(request.method, &result))
        }
    }

    // -----------------------------------------------------------------------
    // Receiving messages (long polling)
    // -----------------------------------------------------------------------
}

async fn transcode_audio_to_ogg_opus(src_path: &str) -> Result<std::path::PathBuf, String> {
    let temp_ogg = std::env::temp_dir().join(format!("hermes_voice_{}.ogg", uuid::Uuid::new_v4()));
    let output = tokio::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-i",
            src_path,
            "-c:a",
            "libopus",
            "-b:a",
            "48k",
            "-vn",
        ])
        .arg(&temp_ogg)
        .output()
        .await
        .map_err(|e| format!("ffmpeg unavailable: {e}"))?;

    if !output.status.success() {
        let _ = tokio::fs::remove_file(&temp_ogg).await;
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "ffmpeg exited with {}: {}",
            output.status,
            stderr.trim()
        ));
    }
    Ok(temp_ogg)
}
