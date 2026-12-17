use super::*;

/// Soniox のファイル文字起こしは Async API (`/v1/transcriptions`) を使用するため、
/// リアルタイム用モデル（`stt-rt-*`）が指定された場合は対応する `stt-async-*` へ自動正規化する。
pub(super) fn normalize_soniox_async_model(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "stt-async-v6".to_string();
    }
    if let Some(rest) = trimmed.strip_prefix("stt-rt-") {
        return format!("stt-async-{rest}");
    }
    trimmed.to_string()
}

/// Soniox のリアルタイム文字起こしは WebSocket API (`wss://stt-rt.soniox.com/transcribe-websocket`) を使用するため、
/// Async 用モデル（`stt-async-*`）が指定された場合は対応する `stt-rt-*` へ自動正規化する。
pub fn normalize_soniox_rt_model(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "stt-rt-v6".to_string();
    }
    if let Some(rest) = trimmed.strip_prefix("stt-async-") {
        return format!("stt-rt-{rest}");
    }
    trimmed.to_string()
}

/// Soniox WebSocket の一時的な切断エラー（TLS `close_notify` 欠落、`UnexpectedEof`、接続リセット等）を判定する。
pub fn is_soniox_transient_disconnect(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("close_notify")
        || lower.contains("unexpectedeof")
        || lower.contains("unexpected eof")
        || lower.contains("connection reset")
        || lower.contains("broken pipe")
}

pub(super) async fn transcribe_soniox_async(
    wav_path: &Path,
    settings: &AppSettings,
    dictionary: &[DictionaryEntry],
    model: AsrModelInfo,
    progress_target: Option<(&tauri::AppHandle, &str)>,
) -> Result<(Vec<TranscriptSegment>, bool, String), String> {
    let api_key = secrets::get_secret("soniox_api_key")?
        .ok_or_else(|| {
            "Soniox APIキーが未設定です。設定＞音声認識＞クラウド API＞Soniox から登録してください。"
                .to_string()
        })?;
    let api_key = api_key.trim().to_string();
    let (local_wav, should_cleanup) = ensure_local_wav(wav_path).await?;
    let bytes_res = fs::read(&local_wav);
    let file_name = local_wav
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("recording.wav")
        .to_string();
    if should_cleanup {
        let _ = fs::remove_file(&local_wav);
    }
    let bytes = bytes_res.map_err(|e| format!("音声読み込み失敗: {e}"))?;

    if let Some((app, note_id)) = progress_target {
        let _ = app.emit(
            "asr-transcribe-progress",
            serde_json::json!({
                "note_id": note_id,
                "progress": 25,
                "label": "Soniox へ音声をアップロード中..."
            }),
        );
    }

    let client = cloud_http_client();
    let part = reqwest::multipart::Part::bytes(bytes)
        .file_name(file_name)
        .mime_str("audio/wav")
        .map_err(|e| format!("Soniox リクエスト構築失敗: {e}"))?;
    let form = reqwest::multipart::Form::new().part("file", part);
    let upload_resp = client
        .post("https://api.soniox.com/v1/files")
        .bearer_auth(&api_key)
        .multipart(form)
        .send()
        .await
        .map_err(|e| format!("Soniox ファイルアップロード通信エラー: {e}"))?;
    if !upload_resp.status().is_success() {
        let status = upload_resp.status();
        let body = upload_resp.text().await.unwrap_or_default();
        return Err(format!("Soniox ファイルアップロードエラー ({status}): {body}"));
    }
    let upload_json: Value = upload_resp
        .json()
        .await
        .map_err(|e| format!("Soniox アップロード応答の解析失敗: {e}"))?;
    let file_id = upload_json
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Soniox アップロード応答に file id がありません。".to_string())?
        .to_string();

    if let Some((app, note_id)) = progress_target {
        let _ = app.emit(
            "asr-transcribe-progress",
            serde_json::json!({
                "note_id": note_id,
                "progress": 40,
                "label": "Soniox 文字起こしジョブを作成中..."
            }),
        );
    }

    let soniox_model = normalize_soniox_async_model(&resolve_asr_model_for_provider(settings, &AsrProviderKind::CloudSoniox));
    let mut create_body = serde_json::json!({
        "model": soniox_model,
        "file_id": file_id,
        "enable_speaker_diarization": true,
        "enable_language_identification": true,
    });
    if settings.language != "auto" && !settings.language.is_empty() {
        create_body["language_hints"] = serde_json::json!([settings.language]);
    }
    let terms: Vec<&str> = dictionary
        .iter()
        .map(|d| d.term.trim())
        .filter(|t| !t.is_empty())
        .take(500)
        .collect();
    if !terms.is_empty() {
        create_body["context"] = serde_json::json!({ "terms": terms });
    }

    let create_resp = client
        .post("https://api.soniox.com/v1/transcriptions")
        .bearer_auth(&api_key)
        .json(&create_body)
        .send()
        .await
        .map_err(|e| format!("Soniox ジョブ作成通信エラー: {e}"))?;
    if !create_resp.status().is_success() {
        let status = create_resp.status();
        let body = create_resp.text().await.unwrap_or_default();
        let _ = client
            .delete(format!("https://api.soniox.com/v1/files/{file_id}"))
            .bearer_auth(&api_key)
            .send()
            .await;
        return Err(format!("Soniox ジョブ作成エラー ({status}): {body}"));
    }
    let create_json: Value = create_resp
        .json()
        .await
        .map_err(|e| format!("Soniox ジョブ作成応答の解析失敗: {e}"))?;
    let transcription_id = create_json
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Soniox ジョブ応答に transcription id がありません。".to_string())?
        .to_string();

    let mut completed = false;
    for attempt in 0..600u32 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
        }
        if let Some((app, note_id)) = progress_target {
            let pct = (45 + ((attempt.min(40) * 40) / 40)) as u8;
            let _ = app.emit(
                "asr-transcribe-progress",
                serde_json::json!({
                    "note_id": note_id,
                    "progress": pct,
                    "label": "Soniox で文字起こし中..."
                }),
            );
        }
        let poll_resp = client
            .get(format!(
                "https://api.soniox.com/v1/transcriptions/{transcription_id}"
            ))
            .bearer_auth(&api_key)
            .send()
            .await
            .map_err(|e| format!("Soniox ステータス取得通信エラー: {e}"))?;
        if !poll_resp.status().is_success() {
            let status = poll_resp.status();
            let body = poll_resp.text().await.unwrap_or_default();
            return Err(format!("Soniox ステータス取得エラー ({status}): {body}"));
        }
        let poll_json: Value = poll_resp
            .json()
            .await
            .map_err(|e| format!("Soniox ステータス解析失敗: {e}"))?;
        let job_status = poll_json
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if job_status == "completed" {
            completed = true;
            break;
        }
        if job_status == "error" || job_status == "failed" {
            let err_msg = poll_json
                .get("error_message")
                .and_then(|v| v.as_str())
                .unwrap_or("不明なエラー");
            let _ = client
                .delete(format!(
                    "https://api.soniox.com/v1/transcriptions/{transcription_id}"
                ))
                .bearer_auth(&api_key)
                .send()
                .await;
            let _ = client
                .delete(format!("https://api.soniox.com/v1/files/{file_id}"))
                .bearer_auth(&api_key)
                .send()
                .await;
            return Err(format!("Soniox 文字起こしエラー: {err_msg}"));
        }
    }
    if !completed {
        return Err("Soniox 文字起こしがタイムアウトしました。".to_string());
    }

    if let Some((app, note_id)) = progress_target {
        let _ = app.emit(
            "asr-transcribe-progress",
            serde_json::json!({
                "note_id": note_id,
                "progress": 88,
                "label": "文字起こし結果を取得中..."
            }),
        );
    }

    let tr_resp = client
        .get(format!(
            "https://api.soniox.com/v1/transcriptions/{transcription_id}/transcript"
        ))
        .bearer_auth(&api_key)
        .send()
        .await
        .map_err(|e| format!("Soniox 結果取得通信エラー: {e}"))?;
    if !tr_resp.status().is_success() {
        let status = tr_resp.status();
        let body = tr_resp.text().await.unwrap_or_default();
        return Err(format!("Soniox 結果取得エラー ({status}): {body}"));
    }
    let tr_json: Value = tr_resp
        .json()
        .await
        .map_err(|e| format!("Soniox 結果解析失敗: {e}"))?;

    // Best-effort cleanup of remote transcription and uploaded file
    let _ = client
        .delete(format!(
            "https://api.soniox.com/v1/transcriptions/{transcription_id}"
        ))
        .bearer_auth(&api_key)
        .send()
        .await;
    let _ = client
        .delete(format!("https://api.soniox.com/v1/files/{file_id}"))
        .bearer_auth(&api_key)
        .send()
        .await;

    let mut segs: Vec<TranscriptSegment> = Vec::new();
    if let Some(tokens) = tr_json.get("tokens").and_then(|v| v.as_array()) {
        let mut cur_text = String::new();
        let mut cur_speaker = String::new();
        let mut cur_start_ms: u64 = 0;
        let mut cur_end_ms: u64 = 0;

        for tok in tokens {
            let t_text = tok.get("text").and_then(|v| v.as_str()).unwrap_or("");
            if t_text.is_empty() || t_text == "<end>" {
                continue;
            }
            let t_start = tok.get("start_ms").and_then(|v| v.as_u64()).unwrap_or(cur_end_ms);
            let t_end = tok.get("end_ms").and_then(|v| v.as_u64()).unwrap_or(t_start);
            let t_speaker = tok
                .get("speaker")
                .and_then(|v| {
                    v.as_str()
                        .map(|s| s.to_string())
                        .or_else(|| v.as_u64().map(|n| format!("話者{n}")))
                })
                .unwrap_or_default();

            let speaker_changed =
                !cur_text.is_empty() && !t_speaker.is_empty() && t_speaker != cur_speaker;
            let gap_too_long =
                !cur_text.is_empty() && t_start.saturating_sub(cur_end_ms) > 800;

            if speaker_changed || gap_too_long {
                let trimmed = cur_text.trim().to_string();
                if !trimmed.is_empty() && !is_silence_hallucination(&trimmed) {
                    segs.push(TranscriptSegment {
                        id: Uuid::new_v4().to_string(),
                        start_ms: cur_start_ms,
                        end_ms: cur_end_ms.max(cur_start_ms + 100),
                        speaker: cur_speaker.clone(),
                        text: trimmed,
                    });
                }
                cur_text.clear();
                cur_start_ms = t_start;
                cur_speaker = t_speaker.clone();
            }

            if cur_text.is_empty() {
                cur_start_ms = t_start;
                cur_speaker = t_speaker;
            }
            cur_text.push_str(t_text);
            cur_end_ms = cur_end_ms.max(t_end);

            let ends_sentence = t_text.ends_with('。')
                || t_text.ends_with('！')
                || t_text.ends_with('？')
                || t_text.ends_with('.')
                || t_text.ends_with('!')
                || t_text.ends_with('?');
            if (ends_sentence && cur_text.chars().count() >= 12)
                || cur_text.chars().count() >= 80
            {
                let trimmed = cur_text.trim().to_string();
                if !trimmed.is_empty() && !is_silence_hallucination(&trimmed) {
                    segs.push(TranscriptSegment {
                        id: Uuid::new_v4().to_string(),
                        start_ms: cur_start_ms,
                        end_ms: cur_end_ms.max(cur_start_ms + 100),
                        speaker: cur_speaker.clone(),
                        text: trimmed,
                    });
                }
                cur_text.clear();
            }
        }
        let trimmed = cur_text.trim().to_string();
        if !trimmed.is_empty() && !is_silence_hallucination(&trimmed) {
            segs.push(TranscriptSegment {
                id: Uuid::new_v4().to_string(),
                start_ms: cur_start_ms,
                end_ms: cur_end_ms.max(cur_start_ms + 100),
                speaker: cur_speaker,
                text: trimmed,
            });
        }
    } else if let Some(text) = tr_json.get("text").and_then(|v| v.as_str()) {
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
    Ok((segs, true, model.name))
}

/// Soniox Real-time WebSocket API (`wss://stt-rt.soniox.com/transcribe-websocket`) を使って
/// ライブ録音チャンクをリアルタイム文字起こしする。
pub async fn transcribe_soniox_realtime_wav(
    wav_path: &Path,
    settings: &AppSettings,
    dictionary: &[DictionaryEntry],
) -> Result<(Vec<TranscriptSegment>, bool, String), String> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{
        client::IntoClientRequest,
        http::header::{HeaderValue, AUTHORIZATION},
        Message,
    };

    let api_key = secrets::get_secret("soniox_api_key")?.ok_or_else(|| {
        "Soniox APIキーが未設定です。設定＞音声認識＞クラウド API＞Soniox から登録してください。"
            .to_string()
    })?;
    let api_key = api_key.trim().to_string();
    let wav_bytes = fs::read(wav_path).map_err(|e| format!("音声読み込み失敗: {e}"))?;
    if wav_bytes.is_empty() {
        return Ok((Vec::new(), true, "Soniox Realtime".to_string()));
    }

    let rt_model = normalize_soniox_rt_model(&resolve_asr_model_for_provider(settings, &AsrProviderKind::CloudSoniox));
    let mut req = "wss://stt-rt.soniox.com/transcribe-websocket"
        .into_client_request()
        .map_err(|e| format!("Soniox WebSocket リクエスト構築失敗: {e}"))?;
    let auth_val = HeaderValue::from_str(&format!("Bearer {api_key}"))
        .map_err(|e| format!("Soniox Authorization ヘッダ不正: {e}"))?;
    req.headers_mut().insert(AUTHORIZATION, auth_val);

    let (mut ws, _) = tokio::time::timeout(
        std::time::Duration::from_secs(12),
        tokio_tungstenite::connect_async(req),
    )
    .await
    .map_err(|_| "Soniox WebSocket 接続がタイムアウトしました。".to_string())?
    .map_err(|e| format!("Soniox WebSocket 接続エラー: {e}"))?;

    let mut config = serde_json::json!({
        "model": rt_model,
        "audio_format": "auto",
        "enable_speaker_diarization": true,
        "enable_language_identification": true,
    });
    if settings.language != "auto" && !settings.language.is_empty() {
        config["language_hints"] = serde_json::json!([settings.language]);
    }
    let terms: Vec<&str> = dictionary
        .iter()
        .map(|d| d.term.trim())
        .filter(|t| !t.is_empty())
        .take(500)
        .collect();
    if !terms.is_empty() {
        config["context"] = serde_json::json!({ "terms": terms });
    }

    ws.send(Message::Text(config.to_string()))
        .await
        .map_err(|e| format!("Soniox WebSocket 設定送信エラー: {e}"))?;

    // Binary frames must be <= 2,097,144 bytes
    for chunk in wav_bytes.chunks(1_048_576) {
        ws.send(Message::Binary(chunk.to_vec()))
            .await
            .map_err(|e| format!("Soniox WebSocket 音声送信エラー: {e}"))?;
    }
    // Empty text frame gracefully signals end of audio stream
    ws.send(Message::Text(String::new()))
        .await
        .map_err(|e| format!("Soniox WebSocket 終了送信エラー: {e}"))?;

    let mut final_tokens: Vec<serde_json::Value> = Vec::new();
    let mut provisional_tokens: Vec<serde_json::Value> = Vec::new();

    let read_res = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while let Some(msg_res) = ws.next().await {
            let msg = match msg_res {
                Ok(m) => m,
                Err(e) => {
                    let err_str = e.to_string();
                    if is_soniox_transient_disconnect(&err_str)
                        && (!final_tokens.is_empty() || !provisional_tokens.is_empty())
                    {
                        break;
                    }
                    return Err(format!("Soniox WebSocket 受信エラー: {err_str}"));
                }
            };
            match msg {
                Message::Text(txt) => {
                    let v: serde_json::Value = match serde_json::from_str(&txt) {
                        Ok(parsed) => parsed,
                        Err(_) => continue,
                    };
                    if let Some(err_code) = v.get("error_code").and_then(|c| c.as_u64()) {
                        let err_msg = v
                            .get("error_message")
                            .and_then(|m| m.as_str())
                            .unwrap_or("Unknown error");
                        return Err(format!("Soniox WebSocket エラー ({err_code}): {err_msg}"));
                    }
                    if let Some(tokens) = v.get("tokens").and_then(|t| t.as_array()) {
                        let mut current_non_final = Vec::new();
                        for tok in tokens {
                            if tok.get("is_final").and_then(|f| f.as_bool()) == Some(true) {
                                final_tokens.push(tok.clone());
                            } else {
                                current_non_final.push(tok.clone());
                            }
                        }
                        if !current_non_final.is_empty() {
                            provisional_tokens = current_non_final;
                        }
                    }
                    if v.get("finished").and_then(|f| f.as_bool()) == Some(true) {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        Ok::<(), String>(())
    })
    .await
    .map_err(|_| "Soniox WebSocket 応答がタイムアウトしました。".to_string())?;
    read_res?;

    let _ = ws.close(None).await;

    let combined: Vec<serde_json::Value> = if !final_tokens.is_empty() {
        final_tokens
    } else {
        provisional_tokens
    };

    let mut segs: Vec<TranscriptSegment> = Vec::new();
    let mut cur_speaker = String::new();
    let mut cur_text = String::new();
    let mut cur_start_ms: u64 = 0;
    let mut cur_end_ms: u64 = 0;
    let mut has_cur = false;

    for tok in combined {
        let tok_text = tok.get("text").and_then(|t| t.as_str()).unwrap_or("");
        if tok_text.is_empty() {
            continue;
        }
        let spk = tok
            .get("speaker")
            .and_then(|s| {
                s.as_str()
                    .map(|x| x.to_string())
                    .or_else(|| s.as_u64().map(|n| n.to_string()))
            })
            .map(|s| format!("Speaker {s}"))
            .unwrap_or_default();
        let start_ms = tok.get("start_ms").and_then(|v| v.as_u64()).unwrap_or(cur_end_ms);
        let end_ms = tok.get("end_ms").and_then(|v| v.as_u64()).unwrap_or(start_ms + 200);

        if has_cur && spk != cur_speaker {
            let trimmed = cur_text.trim().to_string();
            if !trimmed.is_empty() {
                segs.push(TranscriptSegment {
                    id: Uuid::new_v4().to_string(),
                    start_ms: cur_start_ms,
                    end_ms: cur_end_ms.max(cur_start_ms + 200),
                    speaker: cur_speaker.clone(),
                    text: trimmed,
                });
            }
            cur_text.clear();
            has_cur = false;
        }

        if !has_cur {
            cur_speaker = spk;
            cur_start_ms = start_ms;
            cur_end_ms = end_ms;
            has_cur = true;
        } else {
            cur_end_ms = cur_end_ms.max(end_ms);
        }
        cur_text.push_str(tok_text);
    }

    if has_cur {
        let trimmed = cur_text.trim().to_string();
        if !trimmed.is_empty() {
            segs.push(TranscriptSegment {
                id: Uuid::new_v4().to_string(),
                start_ms: cur_start_ms,
                end_ms: cur_end_ms.max(cur_start_ms + 200),
                speaker: cur_speaker,
                text: trimmed,
            });
        }
    }

    Ok((segs, true, format!("Soniox Realtime ({rt_model})")))
}

pub enum SonioxStreamMsg {
    Pcm { bytes: Vec<u8>, rms: f64 },
    Stop,
}

#[derive(Debug, Clone, Default)]
pub struct SonioxRealtimeSessionResult {
    pub segments: Vec<TranscriptSegment>,
    pub completed_cleanly: bool,
    pub model_label: String,
    pub error: Option<String>,
}

async fn connect_soniox_ws_with_config(
    api_key: &str,
    config_json: &str,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    String,
> {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::{
        client::IntoClientRequest,
        http::header::{HeaderValue, AUTHORIZATION},
        Message,
    };

    let mut req = "wss://stt-rt.soniox.com/transcribe-websocket"
        .into_client_request()
        .map_err(|e| format!("Soniox WebSocket リクエスト構築失敗: {e}"))?;
    let auth_val = HeaderValue::from_str(&format!("Bearer {api_key}"))
        .map_err(|_| "Soniox Authorization ヘッダ不正".to_string())?;
    req.headers_mut().insert(AUTHORIZATION, auth_val);

    let (mut ws, _) = tokio::time::timeout(
        std::time::Duration::from_secs(12),
        tokio_tungstenite::connect_async(req),
    )
    .await
    .map_err(|_| "Soniox WebSocket 接続がタイムアウトしました。".to_string())?
    .map_err(|e| format!("Soniox WebSocket 接続エラー: {e}"))?;

    ws.send(Message::Text(config_json.to_string()))
        .await
        .map_err(|e| format!("Soniox WebSocket 設定送信エラー: {e}"))?;

    Ok(ws)
}

/// 1 録音 1 セッションの Soniox Real-time WebSocket (`wss://stt-rt.soniox.com/transcribe-websocket`)。
/// - メモリ上の `pcm_s16le` (16kHz/mono) をディスク経由せず直接送信
/// - 軽量 VAD（無音ゲート）＋ 15秒ごとの keepalive で通信量・電池・課金を削減
/// - `is_final: true` トークンを話者分離付きで確定セグメント化し、正常完了時は停止後の Async 再文字起こしを不要にする
/// - 録音中の一時切断（`close_notify` 欠落・`UnexpectedEof` 等）は最大 3 回まで自動再接続する
const SONIOX_WS_SEND_TIMEOUT_SECS: u64 = 8;

async fn send_soniox_ws_msg<S>(
    ws_sink: &mut S,
    msg: tokio_tungstenite::tungstenite::Message,
    context: &str,
) -> Result<(), (String, bool)>
where
    S: futures_util::Sink<
            tokio_tungstenite::tungstenite::Message,
            Error = tokio_tungstenite::tungstenite::Error,
        > + Unpin,
{
    use futures_util::SinkExt;
    match tokio::time::timeout(
        std::time::Duration::from_secs(SONIOX_WS_SEND_TIMEOUT_SECS),
        ws_sink.send(msg),
    )
    .await
    {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => {
            let err_str = e.to_string();
            let transient = is_soniox_transient_disconnect(&err_str);
            Err((format!("{context}: {err_str}"), transient))
        }
        Err(_) => Err((
            format!("{context}: タイムアウト ({SONIOX_WS_SEND_TIMEOUT_SECS}s)"),
            true,
        )),
    }
}

pub async fn run_soniox_realtime_session<F>(
    mut rx: tokio::sync::mpsc::Receiver<SonioxStreamMsg>,
    settings: AppSettings,
    dictionary: Vec<DictionaryEntry>,
    mut on_segment: F,
) -> SonioxRealtimeSessionResult
where
    F: FnMut(TranscriptSegment) + Send + 'static,
{
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let rt_model = normalize_soniox_rt_model(&resolve_asr_model_for_provider(&settings, &AsrProviderKind::CloudSoniox));
    let model_label = format!("Soniox Realtime ({rt_model})");

    let api_key = match secrets::get_secret("soniox_api_key") {
        Ok(Some(k)) if !k.trim().is_empty() => k.trim().to_string(),
        _ => {
            return SonioxRealtimeSessionResult {
                segments: Vec::new(),
                completed_cleanly: false,
                model_label,
                error: Some("Soniox APIキーが未設定です。".to_string()),
            };
        }
    };

    let mut config = serde_json::json!({
        "model": rt_model,
        "audio_format": "pcm_s16le",
        "sample_rate": 16000,
        "num_channels": 1,
        "enable_speaker_diarization": true,
        "enable_language_identification": true,
        "enable_endpoint_detection": true,
    });
    if settings.language != "auto" && !settings.language.is_empty() {
        config["language_hints"] = serde_json::json!([settings.language]);
    }
    let terms: Vec<&str> = dictionary
        .iter()
        .map(|d| d.term.trim())
        .filter(|t| !t.is_empty())
        .take(500)
        .collect();
    if !terms.is_empty() {
        config["context"] = serde_json::json!({ "terms": terms });
    }
    let config_json = config.to_string();

    let mut ws_conn = match connect_soniox_ws_with_config(&api_key, &config_json).await {
        Ok(ws) => ws,
        Err(e) => {
            return SonioxRealtimeSessionResult {
                segments: Vec::new(),
                completed_cleanly: false,
                model_label,
                error: Some(e),
            };
        }
    };

    let mut all_segments: Vec<TranscriptSegment> = Vec::new();
    let mut cur_speaker = String::new();
    let mut cur_text = String::new();
    let mut cur_start_ms: u64 = 0;
    let mut cur_end_ms: u64 = 0;
    let mut has_cur = false;
    let mut finished = false;
    let mut recv_err: Option<String> = None;
    let mut stop_requested = false;
    let mut stop_deadline: Option<tokio::time::Instant> = None;
    let mut reconnect_attempts: u32 = 0;
    const MAX_RECONNECT_ATTEMPTS: u32 = 3;
    const SONIOX_STOP_TIMEOUT_SECS: u64 = 10;

    let mut hangover_chunks: u8 = 0;
    let mut last_sent = std::time::Instant::now();
    let mut keepalive_interval = tokio::time::interval(std::time::Duration::from_secs(15));
    keepalive_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let flush_current = |has_cur: &mut bool,
                         cur_speaker: &mut String,
                         cur_text: &mut String,
                         cur_start_ms: u64,
                         cur_end_ms: u64,
                         all_segments: &mut Vec<TranscriptSegment>,
                         on_segment: &mut F| {
        if !*has_cur {
            return;
        }
        let trimmed = cur_text.trim().to_string();
        if !trimmed.is_empty() {
            let seg = TranscriptSegment {
                id: Uuid::new_v4().to_string(),
                start_ms: cur_start_ms,
                end_ms: cur_end_ms.max(cur_start_ms + 200),
                speaker: cur_speaker.clone(),
                text: trimmed,
            };
            on_segment(seg.clone());
            all_segments.push(seg);
        }
        cur_text.clear();
        *has_cur = false;
    };

    'session: loop {
        let (mut ws_sink, mut ws_stream) = ws_conn.split();

        let mut pending_err = loop {
            tokio::select! {
                msg_opt = rx.recv(), if !stop_requested => {
                    match msg_opt {
                        Some(SonioxStreamMsg::Pcm { bytes, rms }) => {
                            let is_speech = rms >= crate::audio::SILENCE_RMS_THRESHOLD;
                            if is_speech {
                                hangover_chunks = 4; // 約 1 秒の余韻を送信して語尾切れを防ぐ
                            }
                            if is_speech || hangover_chunks > 0 {
                                if !is_speech {
                                    hangover_chunks = hangover_chunks.saturating_sub(1);
                                }
                                if !bytes.is_empty() {
                                    match send_soniox_ws_msg(
                                        &mut ws_sink,
                                        Message::Binary(bytes),
                                        "Soniox WebSocket 音声送信エラー",
                                    )
                                    .await
                                    {
                                        Ok(()) => {
                                            last_sent = std::time::Instant::now();
                                        }
                                        Err((err_msg, transient)) => {
                                            if transient {
                                                break err_msg;
                                            }
                                            recv_err = Some(err_msg);
                                            break 'session;
                                        }
                                    }
                                }
                            } else if last_sent.elapsed() >= std::time::Duration::from_secs(15) {
                                match send_soniox_ws_msg(
                                    &mut ws_sink,
                                    Message::Text("{\"type\":\"keepalive\"}".to_string()),
                                    "Soniox WebSocket keepalive 送信エラー",
                                )
                                .await
                                {
                                    Ok(()) => {
                                        last_sent = std::time::Instant::now();
                                    }
                                    Err((err_msg, transient)) => {
                                        if transient {
                                            break err_msg;
                                        }
                                        recv_err = Some(err_msg);
                                        break 'session;
                                    }
                                }
                            }
                        }
                        Some(SonioxStreamMsg::Stop) | None => {
                            stop_requested = true;
                            stop_deadline = Some(
                                tokio::time::Instant::now()
                                    + std::time::Duration::from_secs(SONIOX_STOP_TIMEOUT_SECS),
                            );
                            let _ = tokio::time::timeout(
                                std::time::Duration::from_secs(SONIOX_WS_SEND_TIMEOUT_SECS),
                                ws_sink.send(Message::Text(String::new())),
                            )
                            .await;
                            let _ = tokio::time::timeout(
                                std::time::Duration::from_secs(SONIOX_WS_SEND_TIMEOUT_SECS),
                                ws_sink.flush(),
                            )
                            .await;
                        }
                    }
                }
                _ = keepalive_interval.tick(), if !stop_requested => {
                    if last_sent.elapsed() >= std::time::Duration::from_secs(15) {
                        match send_soniox_ws_msg(
                            &mut ws_sink,
                            Message::Text("{\"type\":\"keepalive\"}".to_string()),
                            "Soniox WebSocket keepalive 送信エラー",
                        )
                        .await
                        {
                            Ok(()) => {
                                last_sent = std::time::Instant::now();
                            }
                            Err((err_msg, transient)) => {
                                if transient {
                                    break err_msg;
                                }
                                recv_err = Some(err_msg);
                                break 'session;
                            }
                        }
                    }
                }
                _ = async {
                    if let Some(deadline) = stop_deadline {
                        tokio::time::sleep_until(deadline).await;
                    }
                }, if stop_deadline.is_some() => {
                    flush_current(
                        &mut has_cur,
                        &mut cur_speaker,
                        &mut cur_text,
                        cur_start_ms,
                        cur_end_ms,
                        &mut all_segments,
                        &mut on_segment,
                    );
                    if !all_segments.is_empty() || finished {
                        finished = true;
                        recv_err = None;
                    } else {
                        recv_err = Some("Soniox WebSocket の終了応答がタイムアウトしました。".to_string());
                    }
                    break 'session;
                }
                ws_msg = ws_stream.next() => {
                    match ws_msg {
                        Some(Ok(Message::Text(txt))) => {
                            let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) else {
                                continue;
                            };
                            if let Some(err_code) = v.get("error_code").and_then(|c| c.as_u64()) {
                                let err_msg = v
                                    .get("error_message")
                                    .and_then(|m| m.as_str())
                                    .unwrap_or("Unknown error");
                                recv_err = Some(format!("Soniox WebSocket エラー ({err_code}): {err_msg}"));
                                break 'session;
                            }
                            if let Some(tokens) = v.get("tokens").and_then(|t| t.as_array()) {
                                if !tokens.is_empty() {
                                    reconnect_attempts = 0;
                                }
                                let mut saw_final_in_msg = false;
                                for tok in tokens {
                                    if tok.get("is_final").and_then(|f| f.as_bool()) != Some(true) {
                                        continue;
                                    }
                                    let tok_text = tok.get("text").and_then(|t| t.as_str()).unwrap_or("");
                                    if tok_text == "<end>" {
                                        flush_current(
                                            &mut has_cur,
                                            &mut cur_speaker,
                                            &mut cur_text,
                                            cur_start_ms,
                                            cur_end_ms,
                                            &mut all_segments,
                                            &mut on_segment,
                                        );
                                        continue;
                                    }
                                    if tok_text.is_empty() {
                                        continue;
                                    }
                                    saw_final_in_msg = true;
                                    let spk = tok
                                        .get("speaker")
                                        .and_then(|s| {
                                            s.as_str()
                                                .map(|x| x.to_string())
                                                .or_else(|| s.as_u64().map(|n| n.to_string()))
                                        })
                                        .map(|s| format!("Speaker {s}"))
                                        .unwrap_or_default();
                                    let start_ms = tok.get("start_ms").and_then(|v| v.as_u64()).unwrap_or(cur_end_ms);
                                    let end_ms = tok.get("end_ms").and_then(|v| v.as_u64()).unwrap_or(start_ms + 200);

                                    if has_cur && (spk != cur_speaker || cur_text.chars().count() >= 120) {
                                        flush_current(
                                            &mut has_cur,
                                            &mut cur_speaker,
                                            &mut cur_text,
                                            cur_start_ms,
                                            cur_end_ms,
                                            &mut all_segments,
                                            &mut on_segment,
                                        );
                                    }
                                    if !has_cur {
                                        cur_speaker = spk;
                                        cur_start_ms = start_ms;
                                        cur_end_ms = end_ms;
                                        has_cur = true;
                                    } else {
                                        cur_end_ms = cur_end_ms.max(end_ms);
                                    }
                                    cur_text.push_str(tok_text);
                                }
                                if saw_final_in_msg
                                    && (cur_text.ends_with('。')
                                        || cur_text.ends_with('.')
                                        || cur_text.ends_with('？')
                                        || cur_text.ends_with('?')
                                        || cur_text.ends_with('！')
                                        || cur_text.ends_with('!'))
                                {
                                    flush_current(
                                        &mut has_cur,
                                        &mut cur_speaker,
                                        &mut cur_text,
                                        cur_start_ms,
                                        cur_end_ms,
                                        &mut all_segments,
                                        &mut on_segment,
                                    );
                                }
                            }
                            if v.get("finished").and_then(|f| f.as_bool()) == Some(true) {
                                finished = true;
                                break 'session;
                            }
                        }
                        Some(Ok(Message::Close(_))) | None => {
                            flush_current(
                                &mut has_cur,
                                &mut cur_speaker,
                                &mut cur_text,
                                cur_start_ms,
                                cur_end_ms,
                                &mut all_segments,
                                &mut on_segment,
                            );
                            if stop_requested {
                                if !all_segments.is_empty() || finished {
                                    finished = true;
                                    recv_err = None;
                                }
                                break 'session;
                            }
                            break "Soniox WebSocket が予期せず切断されました。".to_string();
                        }
                        Some(Err(e)) => {
                            let err_str = e.to_string();
                            flush_current(
                                &mut has_cur,
                                &mut cur_speaker,
                                &mut cur_text,
                                cur_start_ms,
                                cur_end_ms,
                                &mut all_segments,
                                &mut on_segment,
                            );
                            if is_soniox_transient_disconnect(&err_str) {
                                if stop_requested {
                                    if !all_segments.is_empty() || finished {
                                        finished = true;
                                        recv_err = None;
                                    } else {
                                        recv_err = Some(format!("Soniox WebSocket 受信エラー: {err_str}"));
                                    }
                                    break 'session;
                                }
                                break format!("Soniox WebSocket 受信エラー: {err_str}");
                            }
                            recv_err = Some(format!("Soniox WebSocket 受信エラー: {err_str}"));
                            break 'session;
                        }
                        Some(Ok(_)) => {}
                    }
                }
            }
        };

        flush_current(
            &mut has_cur,
            &mut cur_speaker,
            &mut cur_text,
            cur_start_ms,
            cur_end_ms,
            &mut all_segments,
            &mut on_segment,
        );

        loop {
            if reconnect_attempts >= MAX_RECONNECT_ATTEMPTS {
                recv_err = Some(pending_err);
                break 'session;
            }
            let backoff_ms = 500u64 << reconnect_attempts;
            reconnect_attempts += 1;
            let sleep = tokio::time::sleep(std::time::Duration::from_millis(backoff_ms));
            tokio::pin!(sleep);
            loop {
                tokio::select! {
                    _ = &mut sleep => break,
                    msg_opt = rx.recv() => {
                        match msg_opt {
                            Some(SonioxStreamMsg::Stop) | None => {
                                if !all_segments.is_empty() || finished {
                                    finished = true;
                                    recv_err = None;
                                } else {
                                    recv_err = Some(pending_err);
                                }
                                break 'session;
                            }
                            Some(SonioxStreamMsg::Pcm { .. }) => {}
                        }
                    }
                }
            }
            match connect_soniox_ws_with_config(&api_key, &config_json).await {
                Ok(new_ws) => {
                    ws_conn = new_ws;
                    last_sent = std::time::Instant::now();
                    hangover_chunks = 0;
                    continue 'session;
                }
                Err(e) => {
                    pending_err = e;
                }
            }
        }
    }

    flush_current(
        &mut has_cur,
        &mut cur_speaker,
        &mut cur_text,
        cur_start_ms,
        cur_end_ms,
        &mut all_segments,
        &mut on_segment,
    );

    SonioxRealtimeSessionResult {
        completed_cleanly: finished && recv_err.is_none(),
        segments: all_segments,
        model_label,
        error: recv_err,
    }
}
