use crate::models::{AppSettings, AsrModelInfo, TranscriptSegment};
use crate::secrets;
use rand::Rng;
use reqwest::StatusCode;
use serde_json::Value;
use std::collections::VecDeque;
use std::error::Error;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::sync::Mutex;
use uuid::Uuid;

use super::{
    contains_japanese_kana, ensure_local_wav, is_likely_chinese_misrecognition,
    is_silence_hallucination, normalize_simplified_to_jp_shinjitai, STEPFUN_USE_CN_ENDPOINT,
};
use base64::Engine;
use std::fs;

#[cfg(not(test))]
pub const MAX_RETRY_ATTEMPTS: u32 = 6;
#[cfg(test)]
pub const MAX_RETRY_ATTEMPTS: u32 = 4;

#[cfg(not(test))]
pub const MAX_BACKOFF_SECS: u64 = 30;
#[cfg(test)]
pub const MAX_BACKOFF_SECS: u64 = 1;
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
pub const SSE_READ_TIMEOUT: Duration = Duration::from_secs(180);
/// Pending live chunks (paths on disk); bounded so RAM/disk use stays predictable.
pub const MAX_LIVE_CHUNK_QUEUE: usize = 12;

/// Transient live-chunk failures (Soniox 408, network blips) are retried a few
/// times before the chunk is given up, so a single server timeout cannot punch
/// a hole in the transcript.
pub const MAX_LIVE_CHUNK_RETRIES: u8 = 3;

static STEPFUN_REQUEST_MUTEX: OnceLock<Mutex<()>> = OnceLock::new();

fn stepfun_request_mutex() -> &'static Mutex<()> {
    STEPFUN_REQUEST_MUTEX.get_or_init(|| Mutex::new(()))
}

pub fn build_cloud_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .tcp_keepalive(Some(Duration::from_secs(60)))
        .pool_max_idle_per_host(4)
        .gzip(true)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

pub fn format_reqwest_error(prefix: &str, e: &reqwest::Error) -> String {
    let kinds = reqwest_error_kinds(e);
    let chain = error_source_chain(e);
    if kinds.is_empty() {
        format!("{prefix}: {chain}")
    } else {
        format!("{prefix} [{kinds}]: {chain}")
    }
}

fn reqwest_error_kinds(e: &reqwest::Error) -> String {
    let mut tags: Vec<String> = Vec::new();
    if e.is_timeout() {
        tags.push("timeout".into());
    }
    if e.is_connect() {
        tags.push("connect".into());
    }
    if e.is_request() {
        tags.push("request".into());
    }
    if e.is_body() {
        tags.push("body".into());
    }
    if e.is_decode() {
        tags.push("decode".into());
    }
    if e.is_status() {
        if let Some(s) = e.status() {
            tags.push(format!("http_status({s})"));
        } else {
            tags.push("http_status".into());
        }
    }
    tags.join(", ")
}

pub fn error_source_chain(err: &(dyn Error + 'static)) -> String {
    let mut msg = err.to_string();
    let mut src = err.source();
    while let Some(s) = src {
        msg.push_str(" -> ");
        msg.push_str(&s.to_string());
        src = s.source();
    }
    msg
}

pub fn is_permanent_http_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::UNAUTHORIZED
            | StatusCode::FORBIDDEN
            | StatusCode::BAD_REQUEST
            | StatusCode::NOT_FOUND
    )
}

pub fn is_transient_http_status(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS
        || status == StatusCode::REQUEST_TIMEOUT
        || status.is_server_error()
}

pub fn is_transient_stepfun_message(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("429")
        || lower.contains("500")
        || lower.contains("502")
        || lower.contains("503")
        || lower.contains("504")
        || lower.contains("408")
        || lower.contains("timeout")
        || lower.contains("レート")
        || lower.contains("error sending request")
        || lower.contains("connection")
        || lower.contains("connect")
        || lower.contains("dns")
        || lower.contains("tls")
        || lower.contains("certificate")
        || lower.contains("reset")
        || lower.contains("broken pipe")
        || lower.contains("unexpected eof")
        || lower.contains("切断")
        || lower.contains("[connect")
        || lower.contains("[timeout")
        || super::is_soniox_transient_disconnect(msg)
}

pub fn should_retry_stepfun(err_msg: &str, status: Option<StatusCode>, attempt: u32) -> bool {
    if attempt >= MAX_RETRY_ATTEMPTS {
        return false;
    }
    if let Some(s) = status {
        if is_permanent_http_status(s) {
            return false;
        }
        if is_transient_http_status(s) || !s.is_success() {
            return true;
        }
    }
    is_transient_stepfun_message(err_msg)
}

pub fn retry_backoff_with_jitter(attempt: u32) -> Duration {
    let exp = 1u64 << attempt.min(5);
    let capped = exp.min(MAX_BACKOFF_SECS);
    let jitter = rand::thread_rng().gen_range(0..=capped / 4 + 1);
    Duration::from_secs(capped + jitter)
}

fn stepfun_endpoints() -> [(&'static str, bool); 3] {
    if STEPFUN_USE_CN_ENDPOINT.load(Ordering::Relaxed) {
        [
            ("https://api.stepfun.com/v1/audio/asr/sse", true),
            ("https://api.stepfun.ai/v1/audio/asr/sse", false),
            ("https://api.stepfun.ai/step_plan/v1/audio/asr/sse", false),
        ]
    } else {
        [
            ("https://api.stepfun.ai/v1/audio/asr/sse", false),
            ("https://api.stepfun.com/v1/audio/asr/sse", true),
            ("https://api.stepfun.ai/step_plan/v1/audio/asr/sse", false),
        ]
    }
}

fn candidate_models(model: &AsrModelInfo, settings: &AppSettings) -> Vec<String> {
    let custom = settings.asr_custom_model.trim();
    if !custom.is_empty() {
        return vec![custom.to_string()];
    }
    let is_ja_or_multilingual = settings.language.is_empty()
        || settings.language == "ja"
        || settings.language == "auto";
    if model.id == "stepfun-stepaudio-3-asr-max" {
        vec!["stepaudio-3-asr-max".to_string()]
    } else if is_ja_or_multilingual {
        vec![
            "stepaudio-3-asr-max".to_string(),
            "stepaudio-2.5-asr".to_string(),
        ]
    } else {
        vec!["stepaudio-2.5-asr".to_string()]
    }
}

#[derive(Clone)]
struct StepfunSsePayload {
    audio_b64: String,
    api_model: String,
    language: Option<String>,
}

async fn post_stepfun_sse_once(
    client: &reqwest::Client,
    endpoint: &str,
    api_key: &str,
    payload: &StepfunSsePayload,
) -> Result<(StatusCode, String), String> {
    let mut transcription = serde_json::json!({
        "model": payload.api_model,
        "enable_itn": true,
    });
    if let Some(lang) = &payload.language {
        transcription["language"] = serde_json::json!(lang);
    }
    let body = serde_json::json!({
        "audio": {
            "data": &payload.audio_b64,
            "input": {
                "transcription": transcription,
                "format": {
                    "type": "wav"
                }
            }
        }
    });

    let send_fut = async {
        client
            .post(endpoint)
            .bearer_auth(api_key)
            .header("Accept", "text/event-stream")
            .json(&body)
            .send()
            .await
    };

    let resp = match tokio::time::timeout(SSE_READ_TIMEOUT, send_fut).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            let msg = format_reqwest_error("StepFun ASR 通信エラー", &e);
            eprintln!("[stepfun] {msg}");
            return Err(msg);
        }
        Err(_) => {
            let msg = "StepFun ASR 通信エラー [timeout]: リクエスト送信がタイムアウトしました".to_string();
            eprintln!("[stepfun] {msg}");
            return Err(msg);
        }
    };

    let status = resp.status();
    let read_fut = resp.text();
    let body_text = match tokio::time::timeout(SSE_READ_TIMEOUT, read_fut).await {
        Ok(Ok(t)) => t,
        Ok(Err(e)) => {
            let msg = format_reqwest_error("StepFun ASR 応答読み込みエラー", &e);
            eprintln!("[stepfun] {msg}");
            return Err(msg);
        }
        Err(_) => {
            let msg =
                "StepFun ASR 通信エラー [timeout]: SSE 応答の読み込みがタイムアウトしました".to_string();
            eprintln!("[stepfun] {msg}");
            return Err(msg);
        }
    };

    Ok((status, body_text))
}

pub async fn transcribe_stepfun_wav(
    client: &reqwest::Client,
    wav_path: &Path,
    settings: &AppSettings,
    model: &AsrModelInfo,
    endpoints_override: Option<&[(&str, bool)]>,
) -> Result<(Vec<TranscriptSegment>, bool, String), String> {
    transcribe_stepfun_wav_with_key(
        client,
        wav_path,
        settings,
        model,
        endpoints_override,
        None,
    )
    .await
}

pub async fn transcribe_stepfun_wav_with_key(
    client: &reqwest::Client,
    wav_path: &Path,
    settings: &AppSettings,
    model: &AsrModelInfo,
    endpoints_override: Option<&[(&str, bool)]>,
    api_key_override: Option<&str>,
) -> Result<(Vec<TranscriptSegment>, bool, String), String> {
    let api_key = match api_key_override {
        Some(k) => k.trim().to_string(),
        None => secrets::get_secret("stepfun_api_key")?
            .ok_or_else(|| {
                "StepFun APIキーが設定されていません。設定＞音声認識＞クラウド API から登録してください。"
                    .to_string()
            })?
            .trim()
            .to_string(),
    };

    let (local_wav, should_cleanup) = ensure_local_wav(wav_path).await?;
    let bytes_res = fs::read(&local_wav);
    if should_cleanup {
        let _ = fs::remove_file(&local_wav);
    }
    let bytes = bytes_res.map_err(|e| format!("音声読み込み失敗: {e}"))?;
    let audio_b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);

    let models_list = candidate_models(model, settings);
    let lang = if settings.language != "auto" {
        Some(if settings.language.is_empty() {
            "ja".to_string()
        } else {
            settings.language.clone()
        })
    } else {
        None
    };

    let endpoints: Vec<(&str, bool)> = if let Some(ov) = endpoints_override {
        ov.to_vec()
    } else {
        stepfun_endpoints()
            .iter()
            .map(|(u, cn)| (*u, *cn))
            .collect()
    };

    let _guard = stepfun_request_mutex().lock().await;

    let mut attempt = 0u32;
    loop {
        let mut last_status = StatusCode::INTERNAL_SERVER_ERROR;
        let mut last_body = String::new();
        let mut success_body: Option<String> = None;
        let mut last_transient_err: Option<String> = None;

        'model_loop: for api_model in &models_list {
            let payload = StepfunSsePayload {
                audio_b64: audio_b64.clone(),
                api_model: (*api_model).to_string(),
                language: lang.clone(),
            };

            for (endpoint, is_cn) in &endpoints {
                match post_stepfun_sse_once(client, endpoint, &api_key, &payload).await {
                    Ok((status, body)) => {
                        if status.is_success() {
                            STEPFUN_USE_CN_ENDPOINT.store(*is_cn, Ordering::Relaxed);
                            success_body = Some(body);
                            break 'model_loop;
                        }
                        last_status = status;
                        last_body = body;
                        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
                            // グローバル版と中国版で認証結果が変わることがあるため、
                            // 次のエンドポイントを試す。
                            continue;
                        }
                        if status == StatusCode::BAD_REQUEST || status == StatusCode::NOT_FOUND {
                            // モデルが有効でない場合は次のモデルへ。
                            continue 'model_loop;
                        }
                        // 429/5xx などは外側のバックオフ再試行に任せる。
                        break 'model_loop;
                    }
                    Err(e) => {
                        // 接続エラー等は次のエンドポイントを試し、全滅した場合は
                        // last_transient_err を残して外側のバックオフへ回す。
                        last_transient_err = Some(e);
                    }
                }
            }

            if last_transient_err.is_some() {
                break 'model_loop;
            }
        }

        if let Some(body) = success_body {
            let mut segs = parse_stepfun_sse_response(&body)?;
            let force_jp_kanji = settings.language.is_empty() || settings.language == "ja";
            if force_jp_kanji {
                segs.retain(|seg| {
                    let t = seg.text.trim();
                    !t.is_empty()
                        && !is_silence_hallucination(t)
                        && !is_likely_chinese_misrecognition(t)
                });
            }
            for seg in &mut segs {
                if force_jp_kanji
                    || (settings.language == "auto" && contains_japanese_kana(&seg.text))
                {
                    seg.text = normalize_simplified_to_jp_shinjitai(&seg.text);
                }
            }
            return Ok((segs, false, model.name.clone()));
        }

        if let Some(err) = last_transient_err {
            if !should_retry_stepfun(&err, None, attempt) {
                return Err(err);
            }
            let wait = retry_backoff_with_jitter(attempt);
            eprintln!(
                "[stepfun] transient error (attempt {}), retry in {:?}: {}",
                attempt + 1,
                wait,
                err
            );
            attempt += 1;
            tokio::time::sleep(wait).await;
            continue;
        }

        if is_permanent_http_status(last_status) {
            if last_status == StatusCode::UNAUTHORIZED || last_status == StatusCode::FORBIDDEN {
                return Err(format!(
                    "StepFun ASR API エラー ({last_status}): StepFun APIキーが正しいか確認し、設定＞音声認識＞クラウド API で再保存してください。({last_body})"
                ));
            }
            return Err(format!("StepFun ASR API エラー ({last_status}): {last_body}"));
        }

        let api_err = format!("StepFun ASR API エラー ({last_status}): {last_body}");
        if !should_retry_stepfun(&api_err, Some(last_status), attempt) {
            return Err(api_err);
        }
        let wait = retry_backoff_with_jitter(attempt);
        eprintln!(
            "[stepfun] HTTP {} (attempt {}), retry in {:?}",
            last_status,
            attempt + 1,
            wait
        );
        attempt += 1;
        tokio::time::sleep(wait).await;
    }
}

pub fn parse_stepfun_sse_response(body: &str) -> Result<Vec<TranscriptSegment>, String> {
    let mut done_text: Option<String> = None;
    let mut delta_acc = String::new();

    for line in body.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("data:") else {
            continue;
        };
        let data = rest.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(data) {
            let ev_type = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if ev_type == "error" || v.get("error").is_some() {
                let msg = v
                    .get("message")
                    .and_then(|m| m.as_str())
                    .or_else(|| {
                        v.get("error")
                            .and_then(|e| e.get("message"))
                            .and_then(|m| m.as_str())
                    })
                    .unwrap_or(data);
                return Err(format!("StepFun ASR エラー: {msg}"));
            }
            if ev_type == "transcript.text.done" {
                if let Some(t) = v.get("text").and_then(|t| t.as_str()) {
                    let t = t.trim();
                    if !t.is_empty() {
                        done_text = Some(t.to_string());
                    }
                }
            } else if ev_type == "transcript.text.delta" {
                if let Some(d) = v.get("delta").and_then(|t| t.as_str()) {
                    delta_acc.push_str(d);
                }
            } else if done_text.is_none() {
                if let Some(t) = v.get("text").and_then(|t| t.as_str()) {
                    let t = t.trim();
                    if !t.is_empty() {
                        done_text = Some(t.to_string());
                    }
                }
            }
        }
    }

    let mut final_text = done_text.unwrap_or_else(|| delta_acc.trim().to_string());
    if final_text.is_empty() {
        if let Ok(v) = serde_json::from_str::<Value>(body.trim()) {
            if v.get("error").is_some() {
                let msg = v
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(|m| m.as_str())
                    .unwrap_or(body.trim());
                return Err(format!("StepFun ASR エラー: {msg}"));
            }
            if let Some(t) = v.get("text").and_then(|t| t.as_str()) {
                final_text = t.trim().to_string();
            }
        }
    }

    let final_text = final_text.trim();
    if final_text.is_empty() {
        return Ok(Vec::new());
    }
    Ok(vec![TranscriptSegment {
        id: Uuid::new_v4().to_string(),
        start_ms: 0,
        end_ms: 1000,
        speaker: String::new(),
        text: final_text.to_string(),
    }])
}

/// Metadata for a live audio chunk waiting for StepFun/Soniox transcription.
#[derive(Clone)]
pub struct PendingLiveChunk {
    pub chunk_path: std::path::PathBuf,
    pub elapsed_ms: u64,
    pub chunk_span_ms: u64,
    /// How many transient failures this chunk already survived.
    pub attempts: u8,
}

/// FIFO queue for live StepFun chunks; drops oldest when over limit (local recording keeps full audio).
#[derive(Default)]
pub struct LiveChunkQueue {
    inner: VecDeque<PendingLiveChunk>,
}

#[allow(dead_code)]
impl LiveChunkQueue {
    pub fn push_bounded(&mut self, job: PendingLiveChunk) -> bool {
        let mut dropped = false;
        self.inner.push_back(job);
        while self.inner.len() > MAX_LIVE_CHUNK_QUEUE {
            if let Some(old) = self.inner.pop_front() {
                let _ = std::fs::remove_file(&old.chunk_path);
                eprintln!("[stepfun] live chunk queue full; dropped oldest pending chunk");
                dropped = true;
            }
        }
        dropped
    }

    pub fn pop_front(&mut self) -> Option<PendingLiveChunk> {
        self.inner.pop_front()
    }

    pub fn requeue_front(&mut self, job: PendingLiveChunk) {
        self.inner.push_front(job);
    }

    /// Re-queues a chunk after a transient failure and counts the attempt.
    /// Returns false once `MAX_LIVE_CHUNK_RETRIES` is spent, so the caller can
    /// stop retrying instead of looping forever.
    pub fn requeue_retry(&mut self, mut job: PendingLiveChunk) -> bool {
        if job.attempts >= MAX_LIVE_CHUNK_RETRIES {
            return false;
        }
        job.attempts += 1;
        self.inner.push_front(job);
        true
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn drain_remove_files(&mut self) -> usize {
        let mut count = 0;
        while let Some(old) = self.inner.pop_front() {
            let _ = std::fs::remove_file(&old.chunk_path);
            count += 1;
        }
        count
    }
}

pub fn classify_live_transcribe_error(err: &str) -> (bool, bool) {
    let permanent = err.contains("401")
        || err.contains("403")
        || err.contains("UNAUTHORIZED")
        || err.contains("FORBIDDEN")
        || err.contains("APIキー")
        || err.contains("(400)")
        || err.contains("(404)")
        || err.contains("BAD_REQUEST");
    let transient = !permanent && is_transient_stepfun_message(err);
    (transient, permanent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering as AOrdering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

  struct MockServer {
        addr: SocketAddr,
        shutdown: tokio::sync::oneshot::Sender<()>,
    }

    impl MockServer {
        async fn stop(self) {
            let _ = self.shutdown.send(());
        }
    }

    /// Serializes tests that update the global CN-endpoint flag so their
    /// assertions cannot race with each other.
    fn test_serial_lock() -> &'static tokio::sync::Mutex<()> {
        static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
    }

    /// Accepts connections and immediately closes them to simulate a transport
    /// failure without waiting for timeouts.
    async fn spawn_drop_mock() -> MockServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, mut rx) = tokio::sync::oneshot::channel::<()>();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => break,
                    accept = listener.accept() => {
                        let Ok((stream, _)) = accept else { continue };
                        drop(stream);
                    }
                }
            }
        });

        MockServer {
            addr,
            shutdown: tx,
        }
    }

    fn test_stepfun_model() -> AsrModelInfo {
        AsrModelInfo {
            id: "stepfun-stepaudio-3-asr-max".to_string(),
            name: "test".to_string(),
            provider: crate::models::AsrProviderKind::CloudStepFun,
            is_local: false,
            languages: vec!["ja".into()],
            environment: String::new(),
            memory_mb: 0,
            license: String::new(),
            size_mb: 0,
            download_url: String::new(),
            filename: String::new(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: true,
            compatibility_reason: None,
            installed: true,
            data_handling: String::new(),
        }
    }

    async fn spawn_mock(
        handler: Arc<dyn Fn(u32) -> (u16, String) + Send + Sync>,
    ) -> MockServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicU32::new(0));
        let hits_c = Arc::clone(&hits);
        let (tx, mut rx) = tokio::sync::oneshot::channel::<()>();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => break,
                    accept = listener.accept() => {
                        let Ok((mut stream, _)) = accept else { continue };
                        let n = hits_c.fetch_add(1, AOrdering::SeqCst) + 1;
                        let mut buf = [0u8; 16_384];
                        let mut filled = 0usize;
                        while filled < buf.len() {
                            let Ok(read) = stream.read(&mut buf[filled..]).await else {
                                break;
                            };
                            if read == 0 {
                                break;
                            }
                            filled += read;
                            if filled >= 4 && buf[..filled].windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                        let (status, body) = handler(n);
                        let status_line = match status {
                            401 => "401 Unauthorized",
                            503 => "503 Service Unavailable",
                            _ => "200 OK",
                        };
                        let resp = format!(
                            "HTTP/1.1 {status_line}\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        let _ = stream.shutdown().await;
                    }
                }
            }
        });

        MockServer {
            addr,
            shutdown: tx,
        }
    }

    fn minimal_wav() -> Vec<u8> {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut w = hound::WavWriter::new(&mut cursor, spec).unwrap();
            for _ in 0..1600 {
                w.write_sample(0i16).unwrap();
            }
            w.finalize().unwrap();
        }
        cursor.into_inner()
    }

    fn sse_done(text: &str) -> String {
        format!("data: {{\"type\":\"transcript.text.done\",\"text\":\"{text}\"}}\n\n")
    }

    fn test_http_client() -> reqwest::Client {
        reqwest::Client::builder()
            .http1_only()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .unwrap()
    }

    #[test]
    fn error_source_chain_includes_nested_causes() {
        #[derive(Debug)]
        struct Outer(String);
        impl std::fmt::Display for Outer {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}", self.0)
            }
        }
        #[derive(Debug)]
        struct Inner;
        impl std::fmt::Display for Inner {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "inner cause")
            }
        }
        impl Error for Inner {}
        impl Error for Outer {
            fn source(&self) -> Option<&(dyn Error + 'static)> {
                Some(&Inner)
            }
        }
        let o = Outer("error sending request for url".to_string());
        let chain = error_source_chain(&o);
        assert!(chain.contains("error sending request"));
        assert!(chain.contains("inner cause"));
    }

    #[test]
    fn transient_vs_permanent_http_status() {
        assert!(is_permanent_http_status(StatusCode::UNAUTHORIZED));
        assert!(is_permanent_http_status(StatusCode::FORBIDDEN));
        assert!(!is_permanent_http_status(StatusCode::SERVICE_UNAVAILABLE));
        assert!(!should_retry_stepfun("x", Some(StatusCode::UNAUTHORIZED), 0));
        assert!(!should_retry_stepfun(
            "StepFun ASR API エラー (401 Unauthorized)",
            Some(StatusCode::UNAUTHORIZED),
            0
        ));
        assert!(should_retry_stepfun(
            "StepFun ASR 通信エラー [connect]",
            None,
            0
        ));
    }

    #[tokio::test]
    async fn mock_rejects_then_succeeds_with_backoff() {
        let _serial = test_serial_lock().lock().await;
        let successes = Arc::new(AtomicUsize::new(0));
        let succ_c = Arc::clone(&successes);
        let mock = spawn_mock(Arc::new(move |n| {
            if n <= 2 {
                (503, "unavailable".to_string())
            } else {
                succ_c.fetch_add(1, AOrdering::SeqCst);
                (200, sse_done("hello back"))
            }
        }))
        .await;

        let dir = std::env::temp_dir().join(format!("stepfun_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("t.wav");
        fs::write(&wav, minimal_wav()).unwrap();

        let client = test_http_client();
        let endpoint = format!("http://{}/v1/audio/asr/sse", mock.addr);
        let settings = AppSettings::default();
        let model = test_stepfun_model();

        let res = transcribe_stepfun_wav_with_key(
            &client,
            &wav,
            &settings,
            &model,
            Some(&[(endpoint.as_str(), false)]),
            Some("test-key-mock"),
        )
        .await;

        let _ = fs::remove_dir_all(&dir);
        mock.stop().await;

        assert!(res.is_ok(), "expected success after retries: {:?}", res.err());
        let (segs, _, _) = res.unwrap();
        assert_eq!(segs.first().map(|s| s.text.as_str()), Some("hello back"));
        assert!(successes.load(AOrdering::SeqCst) >= 1);
    }

    #[tokio::test]
    async fn mock_401_does_not_retry() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let mock = spawn_mock(Arc::new(move |_| {
            hits_c.fetch_add(1, AOrdering::SeqCst);
            (401, "bad key".to_string())
        }))
        .await;

        let dir = std::env::temp_dir().join(format!("stepfun_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("t.wav");
        fs::write(&wav, minimal_wav()).unwrap();

        let client = test_http_client();
        let endpoint = format!("http://{}/v1/audio/asr/sse", mock.addr);
        let settings = AppSettings::default();
        let model = test_stepfun_model();

        let res = transcribe_stepfun_wav_with_key(
            &client,
            &wav,
            &settings,
            &model,
            Some(&[(endpoint.as_str(), false)]),
            Some("bad"),
        )
        .await;

        let _ = fs::remove_dir_all(&dir);
        mock.stop().await;

        assert!(res.is_err());
        assert!(hits.load(AOrdering::SeqCst) <= 1);
    }

    #[tokio::test]
    async fn mock_401_falls_back_to_second_endpoint_and_updates_cn_flag() {
        let _serial = test_serial_lock().lock().await;
        let first = spawn_mock(Arc::new(|_| (401, "bad key".to_string()))).await;
        let success_hits = Arc::new(AtomicUsize::new(0));
        let success_hits_c = Arc::clone(&success_hits);
        let second = spawn_mock(Arc::new(move |_| {
            success_hits_c.fetch_add(1, AOrdering::SeqCst);
            (200, sse_done("fallback ok"))
        }))
        .await;

        let dir = std::env::temp_dir().join(format!("stepfun_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("t.wav");
        fs::write(&wav, minimal_wav()).unwrap();

        let client = test_http_client();
        let first_endpoint = format!("http://{}/v1/audio/asr/sse", first.addr);
        let second_endpoint = format!("http://{}/v1/audio/asr/sse", second.addr);
        let endpoints = [
            (first_endpoint.as_str(), false),
            (second_endpoint.as_str(), true),
        ];
        let settings = AppSettings::default();
        let model = test_stepfun_model();

        let res = transcribe_stepfun_wav_with_key(
            &client,
            &wav,
            &settings,
            &model,
            Some(&endpoints),
            Some("test-key-mock"),
        )
        .await;

        let _ = fs::remove_dir_all(&dir);
        first.stop().await;
        second.stop().await;

        assert!(
            res.is_ok(),
            "expected success on second endpoint: {:?}",
            res.err()
        );
        let (segs, _, _) = res.unwrap();
        assert_eq!(segs.first().map(|s| s.text.as_str()), Some("fallback ok"));
        assert_eq!(success_hits.load(AOrdering::SeqCst), 1);
        assert!(STEPFUN_USE_CN_ENDPOINT.load(AOrdering::Relaxed));
    }

    #[tokio::test]
    async fn mock_connect_error_falls_back_to_second_endpoint() {
        let _serial = test_serial_lock().lock().await;
        let first = spawn_drop_mock().await;
        let success_hits = Arc::new(AtomicUsize::new(0));
        let success_hits_c = Arc::clone(&success_hits);
        let second = spawn_mock(Arc::new(move |_| {
            success_hits_c.fetch_add(1, AOrdering::SeqCst);
            (200, sse_done("connected fallback"))
        }))
        .await;

        let dir = std::env::temp_dir().join(format!("stepfun_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("t.wav");
        fs::write(&wav, minimal_wav()).unwrap();

        let client = test_http_client();
        let first_endpoint = format!("http://{}/v1/audio/asr/sse", first.addr);
        let second_endpoint = format!("http://{}/v1/audio/asr/sse", second.addr);
        let endpoints = [
            (first_endpoint.as_str(), false),
            (second_endpoint.as_str(), true),
        ];
        let settings = AppSettings::default();
        let model = test_stepfun_model();

        let res = transcribe_stepfun_wav_with_key(
            &client,
            &wav,
            &settings,
            &model,
            Some(&endpoints),
            Some("test-key-mock"),
        )
        .await;

        let _ = fs::remove_dir_all(&dir);
        first.stop().await;
        second.stop().await;

        assert!(
            res.is_ok(),
            "expected success on second endpoint: {:?}",
            res.err()
        );
        let (segs, _, _) = res.unwrap();
        assert_eq!(
            segs.first().map(|s| s.text.as_str()),
            Some("connected fallback")
        );
        assert_eq!(success_hits.load(AOrdering::SeqCst), 1);
    }

    #[tokio::test]
    async fn mock_disconnect_then_resends_chunk() {
        let _serial = test_serial_lock().lock().await;
        let completed = Arc::new(AtomicUsize::new(0));
        let done_c = Arc::clone(&completed);
        let mock = spawn_mock(Arc::new(move |n| {
            if n == 1 {
                (503, String::new())
            } else {
                done_c.fetch_add(1, AOrdering::SeqCst);
                (200, sse_done("chunk ok"))
            }
        }))
        .await;

        let dir = std::env::temp_dir().join(format!("stepfun_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("t.wav");
        fs::write(&wav, minimal_wav()).unwrap();

        let client = test_http_client();
        let endpoint = format!("http://{}/v1/audio/asr/sse", mock.addr);
        let settings = AppSettings::default();
        let model = test_stepfun_model();

        let res = transcribe_stepfun_wav_with_key(
            &client,
            &wav,
            &settings,
            &model,
            Some(&[(endpoint.as_str(), false)]),
            Some("test"),
        )
        .await;

        let _ = fs::remove_dir_all(&dir);
        mock.stop().await;

        assert!(res.is_ok());
        assert_eq!(completed.load(AOrdering::SeqCst), 1);
    }

    #[test]
    fn live_chunk_queue_bounds() {
        let mut q = LiveChunkQueue::default();
        let dir = std::env::temp_dir().join(format!("stepfun_q_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let mut dropped_count = 0usize;
        for i in 0..MAX_LIVE_CHUNK_QUEUE + 3 {
            let p = dir.join(format!("c{i}.wav"));
            fs::write(&p, b"x").unwrap();
            let dropped = q.push_bounded(PendingLiveChunk {
                chunk_path: p,
                elapsed_ms: i as u64 * 1000,
                chunk_span_ms: 5000,
                attempts: 0,
            });
            if i < MAX_LIVE_CHUNK_QUEUE {
                assert!(!dropped, "unexpected drop at index {i}");
            } else {
                assert!(dropped, "expected drop at index {i}");
                dropped_count += 1;
            }
        }
        assert_eq!(dropped_count, 3);
        assert_eq!(q.len(), MAX_LIVE_CHUNK_QUEUE);
        let drained = q.drain_remove_files();
        assert_eq!(drained, MAX_LIVE_CHUNK_QUEUE);
        assert!(q.is_empty());
        assert_eq!(q.drain_remove_files(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn requeue_retry_is_capped() {
        let mut q = LiveChunkQueue::default();
        let mut job = PendingLiveChunk {
            chunk_path: std::path::PathBuf::from("chunk.wav"),
            elapsed_ms: 3000,
            chunk_span_ms: 3000,
            attempts: 0,
        };

        for expected_attempt in 1..=MAX_LIVE_CHUNK_RETRIES {
            assert!(q.requeue_retry(job));
            let queued = q.pop_front().unwrap();
            assert_eq!(queued.attempts, expected_attempt);
            job = queued;
        }

        // Retry budget spent: the chunk is no longer queued.
        assert!(!q.requeue_retry(job));
        assert!(q.is_empty());
    }

    #[test]
    fn soniox_408_is_transient() {
        let (transient, permanent) =
            classify_live_transcribe_error("Soniox WebSocket エラー (408): Request timeout");
        assert!(transient);
        assert!(!permanent);
    }

    #[test]
    fn recording_continues_on_transient_connect_errors() {
        let (transient, permanent) =
            classify_live_transcribe_error("StepFun ASR 通信エラー [connect]: error sending request");
        assert!(transient);
        assert!(!permanent);
    }

    #[test]
    fn soniox_tls_close_notify_and_unexpected_eof_are_transient() {
        for err in [
            "Soniox WebSocket 受信エラー: IO error: peer closed connection without sending TLS close_notify",
            "Soniox WebSocket 受信エラー: UnexpectedEof",
            "Soniox WebSocket 受信エラー: connection reset by peer",
            "Soniox WebSocket 送信エラー: broken pipe",
        ] {
            let (transient, permanent) = classify_live_transcribe_error(err);
            assert!(transient, "expected transient for: {err}");
            assert!(!permanent, "expected non-permanent for: {err}");
        }
    }
}