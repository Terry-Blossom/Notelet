use super::*;

pub(super) async fn transcribe_openai_or_groq(
    wav_path: &Path,
    settings: &AppSettings,
    model: AsrModelInfo,
    prompt_hint: String,
    progress_target: Option<(&tauri::AppHandle, &str)>,
) -> Result<(Vec<TranscriptSegment>, bool, String), String> {
    let is_groq = model.provider == AsrProviderKind::CloudGroq;
    let api_key = if is_groq {
        secrets::get_secret("groq_api_key")?
            .ok_or_else(|| "Groq APIキーが設定されていません。設定＞音声認識＞クラウド API から登録してください。".to_string())?
    } else {
        match secrets::get_secret("openai_api_key")? {
            Some(k) => k,
            None => secrets::get_secret("llm_openai_api_key")?
                .ok_or_else(|| "OpenAI APIキーが設定されていません。設定＞音声認識＞クラウド API から登録してください。".to_string())?,
        }
    };
    let api_key = api_key.trim().to_string();
    let custom_ep = settings.asr_custom_endpoint.trim().trim_end_matches('/');
    let url = if is_groq {
        if custom_ep.is_empty() {
            "https://api.groq.com/openai/v1/audio/transcriptions".to_string()
        } else {
            format!("{custom_ep}/audio/transcriptions")
        }
    } else if custom_ep.is_empty() {
        "https://api.openai.com/v1/audio/transcriptions".to_string()
    } else {
        format!("{custom_ep}/audio/transcriptions")
    };
    let custom_asr_owned = resolve_asr_model_for_provider(settings, &settings.active_asr_provider);
    let custom_asr = custom_asr_owned.trim();
    let api_model = if !custom_asr.is_empty() {
        custom_asr
    } else if is_groq {
        "whisper-large-v3-turbo"
    } else if model.id == "openai-whisper-1" {
        "whisper-1"
    } else {
        "gpt-transcribe"
    };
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
    let part = reqwest::multipart::Part::bytes(bytes)
        .file_name(file_name)
        .mime_str(mime)
        .map_err(|e| format!("リクエスト構築失敗: {e}"))?;
    let mut form = reqwest::multipart::Form::new()
        .part("file", part)
        .text("model", api_model.to_string())
        .text("response_format", "verbose_json".to_string());
    if settings.language != "auto" && !settings.language.is_empty() {
        form = form.text("language", settings.language.clone());
    }
    if !prompt_hint.is_empty() {
        form = form.text("prompt", prompt_hint);
    }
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
        .bearer_auth(&api_key)
        .multipart(form)
        .send()
        .await
        .map_err(|e| format!("クラウドASR通信エラー: {e}"))?;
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
        if status == reqwest::StatusCode::UNAUTHORIZED {
            let hint = if is_groq {
                "Groq APIキー（gsk_...）が正しく保存されているか、設定＞音声認識＞クラウド API＞Groq Whisper で再入力・保存してください。"
            } else {
                "OpenAI APIキー（sk-...）が正しく保存されているか、設定＞音声認識＞クラウド API＞OpenAI Whisper で再入力・保存してください。"
            };
            return Err(format!("クラウドASR API エラー ({status}): {hint} ({body})"));
        }
        return Err(format!("クラウドASR API エラー ({status}): {body}"));
    }
    let json: Value = resp
        .json()
        .await
        .map_err(|e| format!("クラウドASR応答の解析失敗: {e}"))?;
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
            let text = item.get("text").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if text.is_empty() || is_silence_hallucination(&text) {
                continue;
            }
            let start_ms = (item.get("start").and_then(|v| v.as_f64()).unwrap_or(0.0) * 1000.0) as u64;
            let end_ms = (item.get("end").and_then(|v| v.as_f64()).unwrap_or(1.0) * 1000.0) as u64;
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

pub(super) fn google_stt_language_code(lang: &str) -> String {
    let trimmed = lang.trim();
    match trimmed {
        "" | "auto" | "ja" => "ja-JP".to_string(),
        "en" => "en-US".to_string(),
        "zh" | "zh-cn" => "zh-CN".to_string(),
        "zh-tw" => "zh-TW".to_string(),
        "ko" => "ko-KR".to_string(),
        "fr" => "fr-FR".to_string(),
        "de" => "de-DE".to_string(),
        "es" => "es-ES".to_string(),
        "pt" => "pt-BR".to_string(),
        "it" => "it-IT".to_string(),
        "vi" => "vi-VN".to_string(),
        "th" => "th-TH".to_string(),
        "id" => "id-ID".to_string(),
        other if other.contains('-') => other.to_string(),
        _ => "ja-JP".to_string(),
    }
}

pub(super) async fn transcribe_google_stt(
    wav_path: &Path,
    settings: &AppSettings,
    dictionary: &[DictionaryEntry],
    model: AsrModelInfo,
    progress_target: Option<(&tauri::AppHandle, &str)>,
) -> Result<(Vec<TranscriptSegment>, bool, String), String> {
    let api_key = secrets::get_secret("google_stt_api_key")?
        .ok_or_else(|| "Google Cloud APIキーが設定されていません。設定＞音声認識＞クラウド API から登録してください。".to_string())?;
    let api_key = api_key.trim().to_string();
    let (local_wav, should_cleanup) = ensure_local_wav(wav_path).await?;
    let decode_res = decode_wav_to_pcm_i16(&local_wav);
    if should_cleanup {
        let _ = fs::remove_file(&local_wav);
    }
    let (sample_rate, channels, pcm_i16) = decode_res?;
    if pcm_i16.is_empty() {
        return Ok((Vec::new(), false, model.name));
    }

    let language_code = google_stt_language_code(&settings.language);
    let mut config = serde_json::json!({
        "encoding": "LINEAR16",
        "sampleRateHertz": sample_rate,
        "audioChannelCount": channels,
        "languageCode": language_code,
        "enableAutomaticPunctuation": true,
    });
    if settings.language == "auto" {
        config["alternativeLanguageCodes"] = serde_json::json!(["en-US"]);
    }
    let phrases: Vec<&str> = dictionary
        .iter()
        .map(|d| d.term.trim())
        .filter(|t| !t.is_empty())
        .take(500)
        .collect();
    if !phrases.is_empty() {
        config["speechContexts"] = serde_json::json!([{ "phrases": phrases }]);
    }

    // Google Cloud STT synchronous v1/speech:recognize supports up to 60s per request.
    // Split into 50-second chunks so long recordings also succeed without GCS.
    let samples_per_chunk = (sample_rate as usize) * (channels as usize) * 50;
    let client = cloud_http_client();
    let mut segs = Vec::new();
    let mut offset_samples = 0usize;

    let total_chunks = pcm_i16.chunks(samples_per_chunk.max(16000)).len().max(1);
    for (chunk_idx, chunk) in pcm_i16.chunks(samples_per_chunk.max(16000)).enumerate() {
        if let Some((app, note_id)) = progress_target {
            let pct = (20 + ((chunk_idx * 75) / total_chunks)) as u8;
            let _ = app.emit(
                "asr-transcribe-progress",
                serde_json::json!({
                    "note_id": note_id,
                    "progress": pct,
                    "label": format!("{} ({}/{})", model.name, chunk_idx + 1, total_chunks),
                }),
            );
        }
        let mut raw_bytes = Vec::with_capacity(chunk.len() * 2);
        for &s in chunk {
            raw_bytes.extend_from_slice(&s.to_le_bytes());
        }
        let audio_b64 = base64::engine::general_purpose::STANDARD.encode(&raw_bytes);
        let payload = serde_json::json!({
            "config": config,
            "audio": {
                "content": audio_b64
            }
        });
        let mut req = client.post("https://speech.googleapis.com/v1/speech:recognize");
        if let Some(tok) = api_key
            .strip_prefix("Bearer ")
            .or_else(|| api_key.strip_prefix("bearer "))
        {
            req = req.bearer_auth(tok.trim());
        } else if api_key.starts_with("ya29.") {
            req = req.bearer_auth(&api_key);
        } else {
            req = req.header("X-Goog-Api-Key", &api_key);
        }
        let resp = req
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("Google Cloud STT 通信エラー: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            if status == reqwest::StatusCode::UNAUTHORIZED
                && body.contains("API keys are not supported")
            {
                return Err(
                    "Google Cloud Speech-to-Text API は APIキー (AIza...) に対応していません。Google AI Studio (Gemini) を選択するか、OAuth2 アクセストークン (ya29...) を入力してください。"
                        .to_string(),
                );
            }
            if status == reqwest::StatusCode::UNAUTHORIZED
                || status == reqwest::StatusCode::FORBIDDEN
            {
                return Err(format!(
                    "Google Cloud STT API エラー ({status}): 認証情報が正しいか、Google Cloud で Speech-to-Text API が有効化されているか確認してください。({body})"
                ));
            }
            return Err(format!("Google Cloud STT API エラー ({status}): {body}"));
        }
        let json: Value = resp
            .json()
            .await
            .map_err(|e| format!("Google Cloud STT 応答解析失敗: {e}"))?;
        let chunk_start_ms = ((offset_samples as u64) * 1000)
            / ((sample_rate as u64) * (channels as u64)).max(1);
        let chunk_dur_ms = ((chunk.len() as u64) * 1000)
            / ((sample_rate as u64) * (channels as u64)).max(1);
        if let Some(results) = json.get("results").and_then(|r| r.as_array()) {
            for r in results {
                if let Some(transcript) = r
                    .get("alternatives")
                    .and_then(|a| a.as_array())
                    .and_then(|a| a.first())
                    .and_then(|a| a.get("transcript"))
                    .and_then(|t| t.as_str())
                {
                    let trimmed = transcript.trim();
                    if !trimmed.is_empty() && !is_silence_hallucination(trimmed) {
                        segs.push(TranscriptSegment {
                            id: Uuid::new_v4().to_string(),
                            start_ms: chunk_start_ms,
                            end_ms: chunk_start_ms + chunk_dur_ms.max(1000),
                            speaker: String::new(),
                            text: trimmed.to_string(),
                        });
                    }
                }
            }
        }
        offset_samples += chunk.len();
    }

    Ok((segs, false, model.name))
}

pub(super) async fn transcribe_google_ai_studio(
    wav_path: &Path,
    settings: &AppSettings,
    model: AsrModelInfo,
    prompt_hint: String,
) -> Result<(Vec<TranscriptSegment>, bool, String), String> {
    let api_key = match secrets::get_secret("google_ai_studio_api_key")? {
        Some(k) if !k.trim().is_empty() => k.trim().to_string(),
        _ => secrets::get_secret("llm_gemini_api_key")?
            .ok_or_else(|| "Google AI Studio (Gemini) APIキーが設定されていません。設定＞音声認識から登録してください。".to_string())?
            .trim()
            .to_string(),
    };
    let (local_wav, should_cleanup) = ensure_local_wav(wav_path).await?;
    let wav_bytes = fs::read(&local_wav)
        .map_err(|e| format!("音声ファイルの読み込みに失敗しました: {e}"))?;
    let dur_ms = hound::WavReader::open(&local_wav)
        .map(|r| {
            let sr = r.spec().sample_rate.max(1) as u64;
            (r.duration() as u64 * 1000) / sr
        })
        .unwrap_or(1000)
        .max(1000);
    if should_cleanup {
        let _ = fs::remove_file(&local_wav);
    }
    if wav_bytes.is_empty() {
        return Ok((Vec::new(), false, model.name));
    }
    let custom_asr_owned = resolve_asr_model_for_provider(settings, &settings.active_asr_provider);
    let custom_asr = custom_asr_owned.trim();
    let gemini_model = if !custom_asr.is_empty() {
        custom_asr
    } else {
        match model.id.as_str() {
            "google-ai-studio-gemini-3.5-flash-lite" => "gemini-3.5-flash-lite",
            "google-ai-studio-gemini-2.5-pro" => "gemini-3.8-flash",
            "google-ai-studio-gemini-2.5-flash" => "gemini-3.5-flash-lite",
            _ => "gemini-3.8-flash",
        }
    };
    let lang_instruction = match settings.language.as_str() {
        "en" => "Transcribe the audio accurately in English. Output only the spoken transcript without commentary or timestamps.",
        "ja" | "auto" | "" => "音声を正確に日本語で文字起こししてください。解説や前置きは書かず、発話内容のみを出力してください。",
        other => {
            let _ = other;
            "Transcribe the audio accurately in its spoken language. Output only the spoken transcript without commentary."
        }
    };
    let prompt = if prompt_hint.is_empty() {
        lang_instruction.to_string()
    } else {
        format!("{lang_instruction}\n用語ヒント: {prompt_hint}")
    };
    let audio_b64 = base64::engine::general_purpose::STANDARD.encode(&wav_bytes);
    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{gemini_model}:generateContent?key={api_key}"
    );
    let payload = serde_json::json!({
        "contents": [{
            "parts": [
                { "text": prompt },
                {
                    "inline_data": {
                        "mime_type": "audio/wav",
                        "data": audio_b64
                    }
                }
            ]
        }],
        "generationConfig": {
            "temperature": 0.0
        }
    });
    let resp = cloud_http_client()
        .post(&url)
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("Google AI Studio 通信エラー: {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("Google AI Studio API エラー ({status}): {body}"));
    }
    let json: Value = resp
        .json()
        .await
        .map_err(|e| format!("Google AI Studio 応答解析失敗: {e}"))?;
    let text = json["candidates"][0]["content"]["parts"][0]["text"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    let mut segs = Vec::new();
    if !text.is_empty() {
        let lines: Vec<&str> = text
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect();
        let count = lines.len().max(1) as u64;
        let slice_ms = (dur_ms / count).max(1000);
        for (idx, line) in lines.into_iter().enumerate() {
            let start_ms = (idx as u64) * slice_ms;
            let end_ms = if (idx as u64) + 1 == count {
                dur_ms
            } else {
                ((idx as u64) + 1) * slice_ms
            };
            segs.push(TranscriptSegment {
                id: Uuid::new_v4().to_string(),
                start_ms,
                end_ms,
                speaker: String::new(),
                text: line.to_string(),
            });
        }
    }
    Ok((segs, false, model.name))
}
