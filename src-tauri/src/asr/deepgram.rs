use super::*;

pub(super) async fn transcribe_deepgram(
    wav_path: &Path,
    settings: &AppSettings,
    model: AsrModelInfo,
    progress_target: Option<(&tauri::AppHandle, &str)>,
) -> Result<(Vec<TranscriptSegment>, bool, String), String> {
    let api_key = secrets::get_secret("deepgram_api_key")?
        .ok_or_else(|| "Deepgram APIキーが未設定です。".to_string())?;
    let api_key = api_key.trim().to_string();
    let bytes = fs::read(wav_path).map_err(|e| format!("音声読み込み失敗: {e}"))?;
    let lang_param = if settings.language == "auto" || settings.language.is_empty() {
        "detect_language=true".to_string()
    } else {
        format!("language={}", settings.language)
    };
    let custom_asr_owned = resolve_asr_model_for_provider(settings, &settings.active_asr_provider);
    let custom_asr = custom_asr_owned.trim();
    let dg_model = if !custom_asr.is_empty() {
        custom_asr
    } else if model.id == "deepgram-nova-2" {
        "nova-2"
    } else {
        "nova-3"
    };
    let url = format!(
        "https://api.deepgram.com/v1/listen?model={dg_model}&smart_format=true&diarize=true&utterances=true&{lang_param}"
    );
    if let Some((app, note_id)) = progress_target {
        let _ = app.emit(
            "asr-transcribe-progress",
            serde_json::json!({
                "note_id": note_id,
                "progress": 35,
                "label": format!("{} へ送信・文字起こし中...", model.name)
            }),
        );
    }
    let client = cloud_http_client();
    let resp = client
        .post(url)
        .header("Authorization", format!("Token {api_key}"))
        .header("Content-Type", "audio/wav")
        .body(bytes)
        .send()
        .await
        .map_err(|e| format!("Deepgram 通信エラー: {e}"))?;
    if let Some((app, note_id)) = progress_target {
        let _ = app.emit(
            "asr-transcribe-progress",
            serde_json::json!({
                "note_id": note_id,
                "progress": 90,
                "label": "文字起こし結果を整形中..."
            }),
        );
    }
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("Deepgram API エラー ({status}): {body}"));
    }
    let json: Value = resp.json().await.map_err(|e| format!("応答解析失敗: {e}"))?;
    let mut segs = Vec::new();
    if let Some(utts) = json
        .get("results")
        .and_then(|r| r.get("utterances"))
        .and_then(|u| u.as_array())
    {
        for u in utts {
            let text = u.get("transcript").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if text.is_empty() {
                continue;
            }
            let speaker_num = u.get("speaker").and_then(|v| v.as_u64()).unwrap_or(0);
            let start_ms = (u.get("start").and_then(|v| v.as_f64()).unwrap_or(0.0) * 1000.0) as u64;
            let end_ms = (u.get("end").and_then(|v| v.as_f64()).unwrap_or(1.0) * 1000.0) as u64;
            segs.push(TranscriptSegment {
                id: Uuid::new_v4().to_string(),
                start_ms,
                end_ms,
                speaker: format!("話者{}", speaker_num + 1),
                text,
            });
        }
    }
    if segs.is_empty() {
        if let Some(transcript) = json
            .get("results")
            .and_then(|r| r.get("channels"))
            .and_then(|c| c.as_array())
            .and_then(|c| c.first())
            .and_then(|c| c.get("alternatives"))
            .and_then(|a| a.as_array())
            .and_then(|a| a.first())
            .and_then(|a| a.get("transcript"))
            .and_then(|t| t.as_str())
        {
            let trimmed = transcript.trim();
            if !trimmed.is_empty() {
                segs.push(TranscriptSegment {
                    id: Uuid::new_v4().to_string(),
                    start_ms: 0,
                    end_ms: 1000,
                    speaker: String::new(),
                    text: trimmed.to_string(),
                });
            }
        }
    }
    Ok((segs, true, model.name))
}
