use super::*;

pub(super) async fn transcribe_notelet_server(
    wav_path: &Path,
    settings: &AppSettings,
    model: AsrModelInfo,
    prompt_hint: String,
    progress_target: Option<(&tauri::AppHandle, &str)>,
) -> Result<(Vec<TranscriptSegment>, bool, String), String> {
    let raw_server_url = settings
        .sync_values
        .get("server_url")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "Notelet-Server の URL が未設定です。設定＞同期＞Notelet-Server (Tailscale) で設定してください。"
                .to_string()
        })?;
    let parsed_server_url =
        crate::net_security::validate_http_url(raw_server_url, "Notelet-Server")?;
    let server_url = parsed_server_url.as_str().trim_end_matches('/').to_string();
    let token = secrets::get_secret("sync.tailscale.auth_token")?
        .unwrap_or_default()
        .trim()
        .to_string();
    let bytes = fs::read(wav_path).map_err(|e| format!("音声読み込み失敗: {e}"))?;
    let file_name = wav_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("recording.wav")
        .to_string();
    let mime = match wav_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("wav")
        .to_lowercase()
        .as_str()
    {
        "mp3" => "audio/mpeg",
        "m4a" | "mp4" => "audio/mp4",
        "ogg" => "audio/ogg",
        "webm" => "audio/webm",
        "flac" => "audio/flac",
        _ => "audio/wav",
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let mut payload = serde_json::json!({
        "audio_base64": b64,
        "file_name": file_name,
        "mime_type": mime,
        "response_format": "verbose_json",
    });
    if settings.language != "auto" && !settings.language.is_empty() {
        payload["language"] = serde_json::json!(settings.language);
    }
    if !prompt_hint.is_empty() {
        payload["prompt"] = serde_json::json!(prompt_hint);
    }
    if let Some((app, note_id)) = progress_target {
        let _ = app.emit(
            "asr-transcribe-progress",
            serde_json::json!({
                "note_id": note_id,
                "progress": 35,
                "label": "Notelet-Server へ送信・文字起こし中..."
            }),
        );
    }
    let client = cloud_http_client();
    let mut req_builder = client
        .post(format!("{server_url}/api/asr/transcribe"))
        .json(&payload);
    if !token.is_empty() {
        req_builder = req_builder.bearer_auth(&token);
    }
    let resp = req_builder
        .send()
        .await
        .map_err(|e| format!("Notelet-Server ASR 通信エラー: {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("Notelet-Server ASR エラー ({status}): {body}"));
    }
    let json: Value = resp
        .json()
        .await
        .map_err(|e| format!("Notelet-Server ASR 応答の解析失敗: {e}"))?;
    let mut segs = Vec::new();
    if let Some(arr) = json.get("segments").and_then(|v| v.as_array()) {
        for item in arr {
            let no_speech = item
                .get("no_speech_prob")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            if no_speech > 0.75 {
                continue;
            }
            let text = item
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if text.is_empty() || is_silence_hallucination(&text) {
                continue;
            }
            let start_ms =
                (item.get("start").and_then(|v| v.as_f64()).unwrap_or(0.0) * 1000.0) as u64;
            let end_ms =
                (item.get("end").and_then(|v| v.as_f64()).unwrap_or(1.0) * 1000.0) as u64;
            segs.push(TranscriptSegment {
                id: Uuid::new_v4().to_string(),
                start_ms,
                end_ms,
                speaker: String::new(),
                text,
            });
        }
    } else if let Some(text) = json.get("text").and_then(|v| v.as_str()) {
        let trimmed = text.trim();
        if !trimmed.is_empty() && !is_silence_hallucination(trimmed) {
            segs.push(TranscriptSegment {
                id: Uuid::new_v4().to_string(),
                start_ms: 0,
                end_ms: 1000,
                speaker: String::new(),
                text: trimmed.to_string(),
            });
        }
    }
    Ok((segs, false, model.name))
}
