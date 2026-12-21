use crate::models::{
    ActionItem, AppSettings, ChatAnswer, ChatCitation, Folder, LiveAssistResult, Note,
    TranscriptSegment,
};
use crate::secrets;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use uuid::Uuid;

fn format_ms(ms: u64) -> String {
    let sec = ms / 1000;
    format!("{:02}:{:02}", sec / 60, sec % 60)
}

fn clean_bearer_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("Bearer ") {
        rest.trim().to_string()
    } else if let Some(rest) = trimmed.strip_prefix("bearer ") {
        rest.trim().to_string()
    } else {
        trimmed.to_string()
    }
}

fn resolve_secret_candidates(keys: &[&str], env_vars: &[&str]) -> Option<String> {
    for k in keys {
        if let Ok(Some(v)) = secrets::get_secret(k) {
            let cleaned = clean_bearer_key(&v);
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    for env_name in env_vars {
        if let Ok(v) = std::env::var(env_name) {
            let cleaned = clean_bearer_key(&v);
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    None
}

pub fn note_context_text(note: &Note) -> String {
    let title = if note.title.trim().is_empty() {
        "無題のノート"
    } else {
        note.title.trim()
    };
    let mut out = format!("タイトル: {}\n日時: {}\n", title, note.created_at);
    if !note.summary.trim().is_empty() {
        out.push_str(&format!("\n[要約]\n{}\n", note.summary.trim()));
    }
    if !note.manual_notes.trim().is_empty() {
        out.push_str(&format!("\n[手入力メモ]\n{}\n", note.manual_notes.trim()));
    }
    out.push_str("\n[文字起こし]\n");
    for seg in &note.segments {
        out.push_str(&format!(
            "[{}] {}: {}\n",
            format_ms(seg.start_ms),
            seg.speaker,
            seg.text
        ));
    }
    out
}

const DEFAULT_LLM_TIMEOUT_MS: u64 = 300_000;
const DEFAULT_LLM_CONNECT_TIMEOUT_MS: u64 = 20_000;
const DEFAULT_LLM_POOL_IDLE_TIMEOUT_SECS: u64 = 15;
const LLM_TRANSIENT_DISCONNECT_MAX_RETRIES: u32 = 2;
#[cfg(not(test))]
const LLM_RETRY_BACKOFF_MS: &[u64] = &[300, 800];
#[cfg(test)]
const LLM_RETRY_BACKOFF_MS: &[u64] = &[10, 20];
const LONG_PROMPT_STREAM_THRESHOLD_CHARS: usize = 12_000;
const STREAM_IDLE_TIMEOUT_MAX_MS: u64 = 120_000;
const SUMMARY_CHUNK_THRESHOLD_CHARS: usize = 24_000;
const SUMMARY_CHUNK_MAX_CHARS: usize = 16_000;
const LIVE_ASSIST_MAX_CONTEXT_CHARS: usize = 12_000;

struct LlmEndpoints {
    openai: String,
    anthropic: String,
    gemini_base: String,
    timeout_ms: u64,
}

impl Default for LlmEndpoints {
    fn default() -> Self {
        Self {
            openai: "https://api.openai.com/v1/chat/completions".to_string(),
            anthropic: "https://api.anthropic.com/v1/messages".to_string(),
            gemini_base: "https://generativelanguage.googleapis.com/v1beta/models".to_string(),
            timeout_ms: DEFAULT_LLM_TIMEOUT_MS,
        }
    }
}

fn shared_llm_http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(std::time::Duration::from_millis(
                DEFAULT_LLM_CONNECT_TIMEOUT_MS,
            ))
            .timeout(std::time::Duration::from_millis(DEFAULT_LLM_TIMEOUT_MS))
            .pool_idle_timeout(Some(std::time::Duration::from_secs(
                DEFAULT_LLM_POOL_IDLE_TIMEOUT_SECS,
            )))
            .tcp_keepalive(Some(std::time::Duration::from_secs(60)))
            .pool_max_idle_per_host(4)
            .gzip(true)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn build_llm_http_client(timeout_ms: u64) -> Result<reqwest::Client, String> {
    if timeout_ms == DEFAULT_LLM_TIMEOUT_MS {
        return Ok(shared_llm_http_client().clone());
    }
    let connect_ms = timeout_ms.clamp(50, DEFAULT_LLM_CONNECT_TIMEOUT_MS);
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_millis(connect_ms))
        .timeout(std::time::Duration::from_millis(timeout_ms.max(50)))
        .pool_idle_timeout(Some(std::time::Duration::from_secs(
            DEFAULT_LLM_POOL_IDLE_TIMEOUT_SECS,
        )))
        .tcp_keepalive(Some(std::time::Duration::from_secs(60)))
        .pool_max_idle_per_host(4)
        .gzip(true)
        .build()
        .map_err(|e| {
            format_reqwest_error_sanitized_with_timeout("HTTPクライアント初期化失敗", &e, timeout_ms)
        })
}

fn resolve_provider_model(provider: &str, raw_model: &str) -> String {
    let trimmed = raw_model.trim();
    let lower = trimmed.to_ascii_lowercase();
    let is_openai_style = lower.starts_with("gpt-")
        || lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4");
    let is_gemini_style = lower.starts_with("gemini-");
    let is_anthropic_style = lower.starts_with("claude-");
    let is_ollama_style = trimmed.contains(':')
        || lower.starts_with("qwen")
        || lower.starts_with("llama")
        || lower.starts_with("mistral")
        || lower.starts_with("deepseek");

    match provider {
        "openai" => {
            if trimmed.is_empty()
                || trimmed.contains('/')
                || is_gemini_style
                || is_anthropic_style
                || is_ollama_style
            {
                "gpt-6.2-sol".to_string()
            } else {
                trimmed.to_string()
            }
        }
        "openai_compatible" => {
            if trimmed.is_empty() {
                "openai/gpt-6.2-sol".to_string()
            } else {
                trimmed.to_string()
            }
        }
        "anthropic" => {
            if trimmed.is_empty()
                || trimmed.contains('/')
                || is_openai_style
                || is_gemini_style
                || is_ollama_style
            {
                "claude-sonnet-5-5".to_string()
            } else {
                trimmed.to_string()
            }
        }
        "gemini" => {
            if trimmed.is_empty()
                || trimmed.contains('/')
                || is_openai_style
                || is_anthropic_style
                || is_ollama_style
            {
                "gemini-3.8-flash".to_string()
            } else {
                trimmed.to_string()
            }
        }
        "ollama" => {
            if trimmed.is_empty() {
                "qwen3:8b".to_string()
            } else {
                trimmed.to_string()
            }
        }
        _ => trimmed.to_string(),
    }
}

fn sanitize_error_message(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw.trim();
    while !rest.is_empty() {
        let lower = rest.to_ascii_lowercase();
        if lower.starts_with("bearer ") {
            out.push_str("Bearer [REDACTED]");
            let after_prefix = &rest["bearer ".len()..];
            let token_len = after_prefix
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | '}'))
                .unwrap_or(after_prefix.len());
            rest = &after_prefix[token_len..];
            continue;
        }
        if lower.starts_with("key=") || lower.starts_with("api_key=") {
            let eq = rest.find('=').unwrap_or(0) + 1;
            out.push_str(&rest[..eq]);
            out.push_str("[REDACTED]");
            let after_eq = &rest[eq..];
            let token_len = after_eq
                .find(|c: char| c.is_whitespace() || matches!(c, '&' | '"' | '\'' | ',' | ')' | '}'))
                .unwrap_or(after_eq.len());
            rest = &after_eq[token_len..];
            continue;
        }
        if rest.starts_with("sk-") || rest.starts_with("AIza") {
            let token_len = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | '}' | '&'))
                .unwrap_or(rest.len());
            if token_len >= 12 {
                out.push_str("[REDACTED]");
                rest = &rest[token_len..];
                continue;
            }
        }
        let Some(ch) = rest.chars().next() else {
            break;
        };
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    let single_line = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut truncated: String = single_line.chars().take(400).collect();
    if single_line.chars().count() > 400 {
        truncated.push('…');
    }
    truncated
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut iter = s.chars();
    let head: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn format_timeout_hint(timeout_ms: u64) -> String {
    let secs = timeout_ms.max(1).div_ceil(1000);
    format!(
        " — タイムアウトしました（上限 {secs} 秒）。長文プロンプトの処理に時間がかかっている可能性があります。対象範囲を絞るか、より高速なモデル・別エンドポイントを試してください。"
    )
}

fn format_llm_timeout_error(formatted: &str, timeout_ms: u64) -> String {
    let clean = sanitize_error_message(formatted);
    let hint = format_timeout_hint(timeout_ms);
    format!("{clean}{hint}")
}

fn is_transient_llm_disconnect_message(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("[timeout")
        || lower.contains("タイムアウトしました")
        || lower.contains("timeout")
    {
        return false;
    }
    crate::asr::is_soniox_transient_disconnect(msg)
        || lower.contains("unexpected-eof")
        || lower.contains("incomplete message")
        || lower.contains("connection closed before message completed")
        || lower.contains("end of file before message length reached")
        || lower.contains("sendrequest")
}

fn format_llm_disconnect_hint() -> &'static str {
    " — 接続が途中で切断されました（再試行後も解消しませんでした）。ネットワーク状態やプロキシ・エンドポイントの安定性を確認して再度お試しください。"
}

fn format_llm_disconnect_error(msg: &str) -> String {
    let clean = sanitize_error_message(msg);
    if clean.contains("接続が途中で切断されました") {
        clean
    } else {
        format!("{clean}{}", format_llm_disconnect_hint())
    }
}

fn llm_retry_backoff(attempt: u32) -> std::time::Duration {
    let idx = (attempt as usize).min(LLM_RETRY_BACKOFF_MS.len().saturating_sub(1));
    std::time::Duration::from_millis(LLM_RETRY_BACKOFF_MS.get(idx).copied().unwrap_or(0))
}

async fn send_with_disconnect_retry_budget<F>(
    mut build_request: F,
    error_prefix: &str,
    timeout_ms: u64,
    attempts_used: &mut u32,
    force_close_initial: bool,
) -> Result<reqwest::Response, String>
where
    F: FnMut() -> reqwest::RequestBuilder,
{
    loop {
        let force_close = force_close_initial || *attempts_used >= 1;
        let mut req = build_request();
        if force_close {
            req = req.header(reqwest::header::CONNECTION, "close");
        }
        match req.send().await {
            Ok(resp) => return Ok(resp),
            Err(err) => {
                let formatted = crate::asr::format_reqwest_error(error_prefix, &err);
                let is_disconnect = !err.is_timeout()
                    && (err.is_connect() || is_transient_llm_disconnect_message(&formatted));
                if is_disconnect && *attempts_used < LLM_TRANSIENT_DISCONNECT_MAX_RETRIES {
                    let backoff = llm_retry_backoff(*attempts_used);
                    *attempts_used += 1;
                    tokio::time::sleep(backoff).await;
                    continue;
                }
                if err.is_timeout() {
                    return Err(format_llm_timeout_error(&formatted, timeout_ms));
                }
                if is_disconnect {
                    return Err(format_llm_disconnect_error(&formatted));
                }
                return Err(sanitize_error_message(&formatted));
            }
        }
    }
}

async fn send_with_disconnect_retry<F>(
    build_request: F,
    error_prefix: &str,
    timeout_ms: u64,
) -> Result<reqwest::Response, String>
where
    F: FnMut() -> reqwest::RequestBuilder,
{
    let mut attempts_used = 0u32;
    send_with_disconnect_retry_budget(
        build_request,
        error_prefix,
        timeout_ms,
        &mut attempts_used,
        false,
    )
    .await
}

enum LlmReadError {
    Disconnect(String),
    Other(String),
}

impl LlmReadError {
    fn into_message(self) -> String {
        match self {
            Self::Disconnect(msg) | Self::Other(msg) => msg,
        }
    }
}

fn format_reqwest_error_sanitized(prefix: &str, err: &reqwest::Error) -> String {
    format_reqwest_error_sanitized_with_timeout(prefix, err, DEFAULT_LLM_TIMEOUT_MS)
}

fn format_reqwest_error_sanitized_with_timeout(
    prefix: &str,
    err: &reqwest::Error,
    timeout_ms: u64,
) -> String {
    let formatted = crate::asr::format_reqwest_error(prefix, err);
    if err.is_timeout() {
        format_llm_timeout_error(&formatted, timeout_ms)
    } else {
        sanitize_error_message(&formatted)
    }
}

fn response_content_type(resp: &reqwest::Response) -> String {
    resp.headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

fn format_http_error_bytes(
    status: reqwest::StatusCode,
    content_type: &str,
    bytes: &[u8],
    provider_label: &str,
) -> String {
    let _ = content_type;
    let text = String::from_utf8_lossy(bytes);
    let after_ws = text.trim_start();
    let trimmed = after_ws.strip_prefix('\u{feff}').unwrap_or(after_ws).trim();
    if status.as_u16() == 401 && provider_label == "OpenAI 互換 API" {
        return "OpenAI 互換 API の認証エラー (401): APIキーが未設定か無効です。設定＞AI・LLMで「OpenAI互換 API Key」を入力し「保存」を押してください。".to_string();
    }
    let snippet = truncate_chars(&sanitize_error_message(trimmed), 240);
    if snippet.is_empty() {
        format!("{provider_label} エラー ({status})")
    } else {
        format!("{provider_label} エラー ({status}): {snippet}")
    }
}

fn parse_json_response_bytes(
    status: reqwest::StatusCode,
    content_type: &str,
    bytes: &[u8],
    provider_label: &str,
) -> Result<Value, String> {
    let ct_display = if content_type.is_empty() {
        "なし"
    } else {
        content_type
    };
    let text = String::from_utf8_lossy(bytes);
    let after_ws = text.trim_start();
    let trimmed = after_ws.strip_prefix('\u{feff}').unwrap_or(after_ws).trim();

    if !status.is_success() {
        return Err(format_http_error_bytes(
            status,
            content_type,
            bytes,
            provider_label,
        ));
    }

    if trimmed.is_empty() {
        return Err(format!(
            "{provider_label} から空の応答が返されました (HTTP {status}, Content-Type: {ct_display})。"
        ));
    }

    let candidate = strip_leading_sse_comments(trimmed);
    if candidate.is_empty() {
        return Err(format!(
            "{provider_label} から空の応答が返されました (HTTP {status}, Content-Type: {ct_display})。"
        ));
    }

    let parsed = match serde_json::from_str::<Value>(candidate) {
        Ok(val) => val,
        Err(parse_err) => {
            let snippet = truncate_chars(&sanitize_error_message(candidate), 240);
            if content_type.contains("text/event-stream") || candidate.starts_with("data:") {
                return Err(format!(
                    "{provider_label} から非対応のストリーミング応答 (SSE) が返されました (HTTP {status}, Content-Type: {ct_display}); body={snippet}"
                ));
            }
            if content_type.contains("text/html") || candidate.starts_with('<') {
                return Err(format!(
                    "{provider_label} から JSON ではなく HTML 応答が返されました (HTTP {status}, Content-Type: {ct_display})。プロキシ・認証画面・エンドポイントURLを確認してください; body={snippet}"
                ));
            }
            return Err(format!(
                "{provider_label} 応答解析失敗 (HTTP {status}, Content-Type: {ct_display}): {parse_err}; body={snippet}"
            ));
        }
    };

    if let Some(err_val) = parsed.get("error").filter(|v| !v.is_null()) {
        let raw_err = err_val
            .as_str()
            .or_else(|| err_val.get("message").and_then(|m| m.as_str()))
            .map(str::to_string)
            .unwrap_or_else(|| err_val.to_string());
        let clean_err = sanitize_error_message(&raw_err);
        return Err(format!(
            "{provider_label} API エラー (HTTP {status}): {clean_err}"
        ));
    }

    Ok(parsed)
}

fn should_stream_openai_compatible(
    system_prompt: &str,
    user_prompt: &str,
    threshold_chars: usize,
) -> bool {
    system_prompt
        .chars()
        .count()
        .saturating_add(user_prompt.chars().count())
        >= threshold_chars
}

fn extract_openai_delta_text(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_string();
    }
    if let Some(parts) = content.as_array() {
        let joined: Vec<&str> = parts
            .iter()
            .filter_map(|p| p["text"].as_str().or_else(|| p.as_str()))
            .collect();
        return joined.concat();
    }
    String::new()
}

fn has_openai_reasoning_field(obj: &Value) -> bool {
    obj.get("reasoning_content")
        .or_else(|| obj.get("reasoning"))
        .is_some_and(|rv| match rv {
            Value::String(s) => !s.trim().is_empty(),
            Value::Null => false,
            _ => true,
        })
}

fn has_openai_reasoning_only(v: &Value) -> bool {
    has_openai_reasoning_field(&v["choices"][0]["message"])
}

fn format_reasoning_only_error(provider_label: &str) -> String {
    format!(
        "{provider_label} から最終回答本文ではなく推論内容のみが返されました。max_tokens を増やすか、別のモデルを試してください。"
    )
}

enum OpenAiBodyKind {
    Undecided,
    Sse,
    Json,
}

fn sniff_openai_body_kind(buf: &[u8]) -> OpenAiBodyKind {
    let text = String::from_utf8_lossy(buf);
    let mut rest = text.trim_start();
    rest = rest.strip_prefix('\u{feff}').unwrap_or(rest);
    loop {
        let trimmed = rest.trim_start();
        if trimmed.is_empty() {
            return OpenAiBodyKind::Undecided;
        }
        if trimmed.starts_with(':') {
            match trimmed.find('\n') {
                Some(idx) => {
                    rest = &trimmed[idx + 1..];
                    continue;
                }
                None => return OpenAiBodyKind::Undecided,
            }
        }
        if trimmed.starts_with("data:") {
            return OpenAiBodyKind::Sse;
        }
        if "data:".starts_with(trimmed) {
            return OpenAiBodyKind::Undecided;
        }
        return OpenAiBodyKind::Json;
    }
}

fn parse_openai_sse_line(
    line: &str,
    accumulated: &mut String,
    saw_reasoning: &mut bool,
    provider_label: &str,
) -> Result<bool, String> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.is_empty() || line.starts_with(':') {
        return Ok(false);
    }
    let Some(data) = line.strip_prefix("data:") else {
        return Ok(false);
    };
    let trimmed = data.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }
    if trimmed == "[DONE]" {
        return Ok(true);
    }
    let v = serde_json::from_str::<Value>(trimmed).map_err(|parse_err| {
        let snippet = truncate_chars(&sanitize_error_message(trimmed), 240);
        format!("{provider_label} SSE 応答解析失敗: {parse_err}; body={snippet}")
    })?;
    if let Some(err_val) = v.get("error").filter(|v| !v.is_null()) {
        let raw_err = err_val
            .as_str()
            .or_else(|| err_val.get("message").and_then(|m| m.as_str()))
            .map(str::to_string)
            .unwrap_or_else(|| err_val.to_string());
        let clean_err = sanitize_error_message(&raw_err);
        return Err(format!("{provider_label} API エラー (SSE): {clean_err}"));
    }
    let choice = &v["choices"][0];
    let delta = &choice["delta"];
    if !delta["content"].is_null() {
        accumulated.push_str(&extract_openai_delta_text(&delta["content"]));
    } else if !choice["message"]["content"].is_null() && accumulated.is_empty() {
        accumulated.push_str(&extract_openai_delta_text(&choice["message"]["content"]));
    }
    if has_openai_reasoning_field(delta) || has_openai_reasoning_field(&choice["message"]) {
        *saw_reasoning = true;
    }
    Ok(false)
}

fn drain_sse_lines(
    line_buf: &mut Vec<u8>,
    accumulated: &mut String,
    saw_reasoning: &mut bool,
    provider_label: &str,
) -> Result<bool, String> {
    while let Some(pos) = line_buf.iter().position(|&b| b == b'\n') {
        let line_bytes: Vec<u8> = line_buf.drain(..=pos).collect();
        let line = String::from_utf8_lossy(&line_bytes[..line_bytes.len() - 1]);
        if parse_openai_sse_line(&line, accumulated, saw_reasoning, provider_label)? {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn next_resp_chunk_with_timeout(
    resp: &mut reqwest::Response,
    idle_timeout: std::time::Duration,
    total_deadline: std::time::Instant,
    total_timeout: std::time::Duration,
    status: reqwest::StatusCode,
    ct_display: &str,
    provider_label: &str,
) -> Result<Option<Vec<u8>>, LlmReadError> {
    let remaining = total_deadline.saturating_duration_since(std::time::Instant::now());
    if remaining.is_zero() {
        return Err(LlmReadError::Other(format_llm_timeout_error(
            &format!("{provider_label} ストリーミング応答 [timeout, body]: 全体上限を超過"),
            total_timeout.as_millis() as u64,
        )));
    }
    let wait = idle_timeout.min(remaining);
    match tokio::time::timeout(wait, resp.chunk()).await {
        Ok(Ok(opt)) => Ok(opt.map(|b| b.to_vec())),
        Ok(Err(e)) => {
            let formatted = crate::asr::format_reqwest_error(
                &format!(
                    "{provider_label} 応答の読み取り失敗 (HTTP {status}, Content-Type: {ct_display})"
                ),
                &e,
            );
            if e.is_timeout() {
                return Err(LlmReadError::Other(format_llm_timeout_error(
                    &formatted,
                    total_timeout.as_millis() as u64,
                )));
            }
            if status.is_success() && is_transient_llm_disconnect_message(&formatted) {
                return Err(LlmReadError::Disconnect(sanitize_error_message(&formatted)));
            }
            Err(LlmReadError::Other(sanitize_error_message(&formatted)))
        }
        Err(_) => {
            let (timeout_ms, reason) = if wait == remaining {
                (total_timeout.as_millis() as u64, "全体上限を超過")
            } else {
                (
                    idle_timeout.as_millis() as u64,
                    "チャンク受信がアイドル上限を超過",
                )
            };
            Err(LlmReadError::Other(format_llm_timeout_error(
                &format!("{provider_label} ストリーミング応答 [timeout, body]: {reason}"),
                timeout_ms,
            )))
        }
    }
}

async fn read_openai_compatible_stream_or_json(
    mut resp: reqwest::Response,
    idle_timeout: std::time::Duration,
    total_timeout: std::time::Duration,
    provider_label: &str,
) -> Result<String, LlmReadError> {
    let status = resp.status();
    let content_type = response_content_type(&resp);
    let ct_display = if content_type.is_empty() {
        "なし"
    } else {
        content_type.as_str()
    };
    let total_deadline = std::time::Instant::now() + total_timeout;

    if !status.is_success() {
        let mut raw_buf = Vec::new();
        while let Some(chunk) = next_resp_chunk_with_timeout(
            &mut resp,
            idle_timeout,
            total_deadline,
            total_timeout,
            status,
            ct_display,
            provider_label,
        )
        .await?
        {
            raw_buf.extend_from_slice(&chunk);
        }
        return Err(LlmReadError::Other(format_http_error_bytes(
            status,
            &content_type,
            &raw_buf,
            provider_label,
        )));
    }

    let mut is_sse = content_type.contains("text/event-stream");
    let mut is_json = false;
    let mut raw_buf: Vec<u8> = Vec::new();
    let mut accumulated = String::new();
    let mut saw_reasoning = false;

    while let Some(chunk) = next_resp_chunk_with_timeout(
        &mut resp,
        idle_timeout,
        total_deadline,
        total_timeout,
        status,
        ct_display,
        provider_label,
    )
    .await?
    {
        raw_buf.extend_from_slice(&chunk);
        if !is_sse && !is_json {
            match sniff_openai_body_kind(&raw_buf) {
                OpenAiBodyKind::Sse => is_sse = true,
                OpenAiBodyKind::Json => is_json = true,
                OpenAiBodyKind::Undecided => continue,
            }
        }
        if is_sse
            && drain_sse_lines(
                &mut raw_buf,
                &mut accumulated,
                &mut saw_reasoning,
                provider_label,
            )
            .map_err(LlmReadError::Other)?
        {
            let trimmed = accumulated.trim().to_string();
            if trimmed.is_empty() && saw_reasoning {
                return Err(LlmReadError::Other(format_reasoning_only_error(
                    provider_label,
                )));
            }
            return Ok(trimmed);
        }
    }

    if is_sse {
        if !raw_buf.is_empty() {
            let tail = String::from_utf8_lossy(&raw_buf);
            let _ = parse_openai_sse_line(&tail, &mut accumulated, &mut saw_reasoning, provider_label);
        }
        let trimmed = accumulated.trim().to_string();
        if trimmed.is_empty() && saw_reasoning {
            return Err(LlmReadError::Other(format_reasoning_only_error(
                provider_label,
            )));
        }
        return Ok(trimmed);
    }

    let v = parse_json_response_bytes(status, &content_type, &raw_buf, provider_label)
        .map_err(LlmReadError::Other)?;
    let text = extract_openai_message_text(&v);
    if text.is_empty() && has_openai_reasoning_only(&v) {
        return Err(LlmReadError::Other(format_reasoning_only_error(
            provider_label,
        )));
    }
    Ok(text)
}

fn strip_leading_sse_comments(raw: &str) -> &str {
    let mut rest = raw;
    let mut stripped_any = false;
    loop {
        let trimmed = rest.trim_start();
        if trimmed.starts_with(':') {
            stripped_any = true;
            match trimmed.find('\n') {
                Some(idx) => rest = &trimmed[idx + 1..],
                None => return "",
            }
        } else {
            return if stripped_any { trimmed } else { raw };
        }
    }
}

async fn read_json_response_with_timeout(
    resp: reqwest::Response,
    provider_label: &str,
    timeout_ms: u64,
) -> Result<Value, LlmReadError> {
    let status = resp.status();
    let content_type = response_content_type(&resp);
    let ct_display = if content_type.is_empty() {
        "なし"
    } else {
        content_type.as_str()
    };

    let bytes = resp.bytes().await.map_err(|e| {
        let formatted = crate::asr::format_reqwest_error(
            &format!(
                "{provider_label} 応答の読み取り失敗 (HTTP {status}, Content-Type: {ct_display})"
            ),
            &e,
        );
        if e.is_timeout() {
            LlmReadError::Other(format_llm_timeout_error(&formatted, timeout_ms))
        } else if status.is_success() && is_transient_llm_disconnect_message(&formatted) {
            LlmReadError::Disconnect(sanitize_error_message(&formatted))
        } else {
            LlmReadError::Other(sanitize_error_message(&formatted))
        }
    })?;
    parse_json_response_bytes(status, &content_type, &bytes, provider_label)
        .map_err(LlmReadError::Other)
}

async fn read_json_response(resp: reqwest::Response, provider_label: &str) -> Result<Value, String> {
    read_json_response_with_timeout(resp, provider_label, DEFAULT_LLM_TIMEOUT_MS)
        .await
        .map_err(LlmReadError::into_message)
}

fn extract_openai_message_text(v: &Value) -> String {
    let content = &v["choices"][0]["message"]["content"];
    if let Some(s) = content.as_str() {
        return s.trim().to_string();
    }
    if let Some(parts) = content.as_array() {
        let joined: Vec<&str> = parts
            .iter()
            .filter_map(|p| p["text"].as_str().or_else(|| p.as_str()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        return joined.join("\n").trim().to_string();
    }
    String::new()
}

fn extract_anthropic_text(v: &Value) -> String {
    if let Some(blocks) = v["content"].as_array() {
        let texts: Vec<&str> = blocks
            .iter()
            .filter(|b| b["type"].as_str().map(|t| t == "text").unwrap_or(true))
            .filter_map(|b| b["text"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        return texts.join("\n").trim().to_string();
    }
    v["content"][0]["text"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string()
}

fn extract_gemini_text(v: &Value) -> String {
    if let Some(parts) = v["candidates"][0]["content"]["parts"].as_array() {
        let texts: Vec<&str> = parts
            .iter()
            .filter(|p| !p["thought"].as_bool().unwrap_or(false))
            .filter_map(|p| p["text"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !texts.is_empty() {
            return texts.join("\n").trim().to_string();
        }
    }
    v["candidates"][0]["content"]["parts"][0]["text"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string()
}

fn extract_json_object(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .trim_start_matches("```json")
        .trim_start_matches("```JSON")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    if let Ok(v) = serde_json::from_str::<Value>(stripped) {
        if v.is_object() {
            return Some(v);
        }
    }
    if let (Some(start), Some(end)) = (stripped.find('{'), stripped.rfind('}')) {
        if start < end {
            if let Ok(v) = serde_json::from_str::<Value>(&stripped[start..=end]) {
                if v.is_object() {
                    return Some(v);
                }
            }
        }
    }
    None
}

#[cfg(test)]
async fn call_openai_compatible_endpoint(
    client: &reqwest::Client,
    base_raw: &str,
    model_raw: &str,
    system_prompt: &str,
    user_prompt: &str,
    key_override: Option<&str>,
    max_tokens: Option<u32>,
) -> Result<String, String> {
    call_openai_compatible_endpoint_with_opts(
        client,
        base_raw,
        model_raw,
        system_prompt,
        user_prompt,
        key_override,
        max_tokens,
        DEFAULT_LLM_TIMEOUT_MS,
        LONG_PROMPT_STREAM_THRESHOLD_CHARS,
        STREAM_IDLE_TIMEOUT_MAX_MS,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn call_openai_compatible_endpoint_with_opts(
    client: &reqwest::Client,
    base_raw: &str,
    model_raw: &str,
    system_prompt: &str,
    user_prompt: &str,
    key_override: Option<&str>,
    max_tokens: Option<u32>,
    timeout_ms: u64,
    stream_threshold_chars: usize,
    idle_timeout_ms: u64,
) -> Result<String, String> {
    let raw_trimmed = base_raw.trim();
    if raw_trimmed.is_empty() {
        return Err("OpenAI 互換 API のベースURLを設定してください（例: https://openrouter.ai/api/v1 または http://localhost:1234/v1）。".to_string());
    }
    let parsed_base =
        crate::net_security::validate_http_url(raw_trimmed, "OpenAI 互換 API")?;
    let base = parsed_base.as_str().trim_end_matches('/');
    let url = if base.ends_with("/chat/completions") {
        base.to_string()
    } else if base.ends_with("/v1") {
        format!("{base}/chat/completions")
    } else if crate::net_security::url_host_matches_domain(&parsed_base, "openrouter.ai")
        && !parsed_base.path().contains("/api/v1")
    {
        format!("{base}/api/v1/chat/completions")
    } else {
        format!("{base}/chat/completions")
    };
    let model = if model_raw.trim().is_empty() {
        "openai/gpt-6.2-sol"
    } else {
        model_raw.trim()
    };
    let key = match key_override {
        Some(k) => clean_bearer_key(k),
        None => resolve_secret_candidates(
            &[
                "llm_openai_compatible_api_key",
                "llm_openai_api_key",
                "openai_api_key",
                "groq_api_key",
            ],
            &["OPENROUTER_API_KEY", "OPENAI_API_KEY"],
        )
        .unwrap_or_default(),
    };

    let is_local = crate::net_security::is_loopback_host(&parsed_base);
    if key.is_empty() && !is_local {
        return Err("OpenAI 互換 APIキーが保存されていません。設定（左下歯車）＞「AI・LLM」で「OpenAI互換 API Key」を入力して保存してください。".to_string());
    }

    let use_stream = should_stream_openai_compatible(system_prompt, user_prompt, stream_threshold_chars);
    let accept_header = if use_stream {
        "text/event-stream, application/json"
    } else {
        "application/json"
    };
    let mut body = json!({
        "model": model,
        "stream": use_stream,
        "messages": [
            { "role": "system", "content": system_prompt },
            { "role": "user", "content": user_prompt }
        ],
        "temperature": 0.2
    });
    if let Some(limit) = max_tokens {
        body["max_tokens"] = json!(limit);
    }
    let send_prefix = format!("OpenAI 互換 API 通信エラー ({url})");
    let mut attempts_used = 0u32;
    let mut force_close_next = false;

    loop {
        let resp = send_with_disconnect_retry_budget(
            || {
                let mut req = client
                    .post(&url)
                    .header(reqwest::header::ACCEPT, accept_header)
                    .header("HTTP-Referer", "https://github.com/Terry-Blossom/Notelet")
                    .header("X-Title", "Notelet")
                    .json(&body);
                if !key.is_empty() {
                    req = req.bearer_auth(&key);
                }
                req
            },
            &send_prefix,
            timeout_ms,
            &mut attempts_used,
            force_close_next,
        )
        .await?;

        if use_stream && resp.status() == reqwest::StatusCode::BAD_REQUEST {
            let status = resp.status();
            let content_type = response_content_type(&resp);
            let err_bytes = resp.bytes().await.map_err(|e| {
                format_reqwest_error_sanitized_with_timeout(
                    &format!("OpenAI 互換 API 応答の読み取り失敗 (HTTP {status})"),
                    &e,
                    timeout_ms,
                )
            })?;
            if String::from_utf8_lossy(&err_bytes)
                .to_ascii_lowercase()
                .contains("stream")
            {
                let mut fallback_body = body.clone();
                fallback_body["stream"] = json!(false);
                loop {
                    let fallback_resp = send_with_disconnect_retry_budget(
                        || {
                            let mut fallback_req = client
                                .post(&url)
                                .header(reqwest::header::ACCEPT, "application/json")
                                .header("HTTP-Referer", "https://github.com/Terry-Blossom/Notelet")
                                .header("X-Title", "Notelet")
                                .json(&fallback_body);
                            if !key.is_empty() {
                                fallback_req = fallback_req.bearer_auth(&key);
                            }
                            fallback_req
                        },
                        &send_prefix,
                        timeout_ms,
                        &mut attempts_used,
                        force_close_next,
                    )
                    .await?;
                    match read_json_response_with_timeout(
                        fallback_resp,
                        "OpenAI 互換 API",
                        timeout_ms,
                    )
                    .await
                    {
                        Ok(v) => {
                            let text = extract_openai_message_text(&v);
                            if text.is_empty() && has_openai_reasoning_only(&v) {
                                return Err(format_reasoning_only_error("OpenAI 互換 API"));
                            }
                            return Ok(text);
                        }
                        Err(LlmReadError::Disconnect(msg)) => {
                            if attempts_used < LLM_TRANSIENT_DISCONNECT_MAX_RETRIES {
                                let backoff = llm_retry_backoff(attempts_used);
                                attempts_used += 1;
                                force_close_next = true;
                                tokio::time::sleep(backoff).await;
                                continue;
                            }
                            return Err(format_llm_disconnect_error(&msg));
                        }
                        Err(LlmReadError::Other(msg)) => return Err(msg),
                    }
                }
            }
            return Err(format_http_error_bytes(
                status,
                &content_type,
                &err_bytes,
                "OpenAI 互換 API",
            ));
        }

        let read_res = if use_stream {
            let idle = std::time::Duration::from_millis(timeout_ms.min(idle_timeout_ms).max(50));
            let total = std::time::Duration::from_millis(timeout_ms.max(50));
            read_openai_compatible_stream_or_json(resp, idle, total, "OpenAI 互換 API").await
        } else {
            read_json_response_with_timeout(resp, "OpenAI 互換 API", timeout_ms)
                .await
                .and_then(|v| {
                    let text = extract_openai_message_text(&v);
                    if text.is_empty() && has_openai_reasoning_only(&v) {
                        Err(LlmReadError::Other(format_reasoning_only_error(
                            "OpenAI 互換 API",
                        )))
                    } else {
                        Ok(text)
                    }
                })
        };

        match read_res {
            Ok(text) => return Ok(text),
            Err(LlmReadError::Disconnect(msg)) => {
                if attempts_used < LLM_TRANSIENT_DISCONNECT_MAX_RETRIES {
                    let backoff = llm_retry_backoff(attempts_used);
                    attempts_used += 1;
                    force_close_next = true;
                    tokio::time::sleep(backoff).await;
                    continue;
                }
                return Err(format_llm_disconnect_error(&msg));
            }
            Err(LlmReadError::Other(msg)) => return Err(msg),
        }
    }
}

pub async fn call_llm(
    settings: &AppSettings,
    system_prompt: &str,
    user_prompt: &str,
) -> Result<String, String> {
    call_llm_with_config(
        settings,
        system_prompt,
        user_prompt,
        &LlmEndpoints::default(),
        None,
        None,
    )
    .await
}

fn normalized_llm_provider(settings: &AppSettings) -> String {
    settings.llm_provider.trim().to_ascii_lowercase()
}

fn is_llm_provider_configured(settings: &AppSettings) -> bool {
    let provider = normalized_llm_provider(settings);
    !provider.is_empty() && provider != "none"
}

async fn call_llm_with_config(
    settings: &AppSettings,
    system_prompt: &str,
    user_prompt: &str,
    endpoints: &LlmEndpoints,
    key_override: Option<&str>,
    max_tokens: Option<u32>,
) -> Result<String, String> {
    let provider = normalized_llm_provider(settings);
    if provider.is_empty() || provider == "none" {
        return Err("LLMが未設定です。設定＞AI・LLMでプロバイダーとAPIキー（またはローカルOllama）を設定してください。".to_string());
    }

    let effective_system = if settings.llm_custom_prompt.trim().is_empty() {
        system_prompt.to_string()
    } else {
        format!(
            "{system_prompt}\n\n【ユーザーの独自ルール・カスタム指示（必ず従うこと）】\n{}",
            settings.llm_custom_prompt.trim()
        )
    };
    let system_prompt = effective_system.as_str();

    let client = build_llm_http_client(endpoints.timeout_ms)?;
    match provider.as_str() {
        "openai" => {
            let key = match key_override {
                Some(k) if !clean_bearer_key(k).is_empty() => clean_bearer_key(k),
                Some(_) => {
                    return Err(
                        "OpenAI APIキーが未設定です。設定＞AI・LLMでAPIキーを入力し「保存」を押してください。"
                            .to_string(),
                    );
                }
                None => resolve_secret_candidates(
                    &[
                        "llm_openai_api_key",
                        "openai_api_key",
                        "llm_openai_compatible_api_key",
                    ],
                    &["OPENAI_API_KEY"],
                )
                .ok_or_else(|| {
                    "OpenAI APIキーが未設定です。設定＞AI・LLMでAPIキーを入力し「保存」を押してください。"
                        .to_string()
                })?,
            };
            let model = resolve_provider_model("openai", &settings.llm_model);
            let mut body = json!({
                "model": model,
                "stream": false,
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": user_prompt }
                ],
                "temperature": 0.2
            });
            if let Some(limit) = max_tokens {
                body["max_tokens"] = json!(limit);
            }
            let resp = send_with_disconnect_retry(
                || {
                    client
                        .post(&endpoints.openai)
                        .header(reqwest::header::ACCEPT, "application/json")
                        .bearer_auth(&key)
                        .json(&body)
                },
                "OpenAI 通信エラー",
                endpoints.timeout_ms,
            )
            .await?;
            let v = read_json_response(resp, "OpenAI API").await?;
            Ok(extract_openai_message_text(&v))
        }
        "openai_compatible" => {
            let model = resolve_provider_model("openai_compatible", &settings.llm_model);
            call_openai_compatible_endpoint_with_opts(
                &client,
                &settings.llm_endpoint,
                &model,
                system_prompt,
                user_prompt,
                key_override,
                max_tokens,
                endpoints.timeout_ms,
                LONG_PROMPT_STREAM_THRESHOLD_CHARS,
                STREAM_IDLE_TIMEOUT_MAX_MS,
            )
            .await
        }
        "anthropic" => {
            let key = match key_override {
                Some(k) if !clean_bearer_key(k).is_empty() => clean_bearer_key(k),
                Some(_) => return Err("Anthropic APIキーが未設定です。".to_string()),
                None => resolve_secret_candidates(
                    &["llm_anthropic_api_key"],
                    &["ANTHROPIC_API_KEY"],
                )
                .ok_or_else(|| "Anthropic APIキーが未設定です。".to_string())?,
            };
            let model = resolve_provider_model("anthropic", &settings.llm_model);
            let body = json!({
                "model": model,
                "stream": false,
                "max_tokens": max_tokens.unwrap_or(2048),
                "system": system_prompt,
                "messages": [{ "role": "user", "content": user_prompt }]
            });
            let resp = send_with_disconnect_retry(
                || {
                    client
                        .post(&endpoints.anthropic)
                        .header(reqwest::header::ACCEPT, "application/json")
                        .header("x-api-key", &key)
                        .header("anthropic-version", "2023-06-01")
                        .json(&body)
                },
                "Anthropic 通信エラー",
                endpoints.timeout_ms,
            )
            .await?;
            let v = read_json_response(resp, "Anthropic API").await?;
            Ok(extract_anthropic_text(&v))
        }
        "gemini" => {
            let key = match key_override {
                Some(k) if !clean_bearer_key(k).is_empty() => clean_bearer_key(k),
                Some(_) => return Err("Gemini APIキーが未設定です。".to_string()),
                None => resolve_secret_candidates(&["llm_gemini_api_key"], &["GEMINI_API_KEY"])
                    .ok_or_else(|| "Gemini APIキーが未設定です。".to_string())?,
            };
            let model = resolve_provider_model("gemini", &settings.llm_model);
            let base = endpoints.gemini_base.trim_end_matches('/');
            let url = format!("{base}/{model}:generateContent");
            let body = json!({
                "systemInstruction": { "parts": [{ "text": system_prompt }] },
                "contents": [{ "parts": [{ "text": user_prompt }] }],
                "generationConfig": {
                    "maxOutputTokens": max_tokens.unwrap_or(2048)
                }
            });
            let resp = send_with_disconnect_retry(
                || {
                    client
                        .post(&url)
                        .header(reqwest::header::ACCEPT, "application/json")
                        .header("x-goog-api-key", &key)
                        .json(&body)
                },
                "Gemini 通信エラー",
                endpoints.timeout_ms,
            )
            .await?;
            let v = read_json_response(resp, "Gemini API").await?;
            Ok(extract_gemini_text(&v))
        }
        "ollama" => {
            let raw_ep = settings.llm_endpoint.trim().trim_end_matches('/');
            let parsed_ep = if raw_ep.is_empty() {
                None
            } else {
                Some(crate::net_security::validate_http_url(raw_ep, "Ollama")?)
            };
            // If endpoint is actually a remote OpenRouter / Groq / OpenAI-compatible URL, route it directly
            // and propagate its error instead of silently falling back to localhost:11434.
            let is_remote_openai_compat = parsed_ep.as_ref().is_some_and(|u| {
                crate::net_security::url_host_matches_domain(u, "openrouter.ai")
                    || crate::net_security::url_host_matches_domain(u, "groq.com")
                    || crate::net_security::url_host_matches_domain(u, "openai.com")
            });
            let looks_openai_compat = is_remote_openai_compat || raw_ep.ends_with("/v1");
            if is_remote_openai_compat {
                return call_openai_compatible_endpoint_with_opts(
                    &client,
                    raw_ep,
                    &settings.llm_model,
                    system_prompt,
                    user_prompt,
                    key_override,
                    max_tokens,
                    endpoints.timeout_ms,
                    LONG_PROMPT_STREAM_THRESHOLD_CHARS,
                    STREAM_IDLE_TIMEOUT_MAX_MS,
                )
                .await;
            }
            if looks_openai_compat {
                let has_key = key_override
                    .map(|k| !clean_bearer_key(k).is_empty())
                    .unwrap_or_else(|| {
                        resolve_secret_candidates(
                            &[
                                "llm_openai_compatible_api_key",
                                "llm_openai_api_key",
                                "openai_api_key",
                                "groq_api_key",
                            ],
                            &["OPENROUTER_API_KEY", "OPENAI_API_KEY"],
                        )
                        .map(|k| !k.is_empty())
                        .unwrap_or(false)
                    });
                let is_local_ep = parsed_ep
                    .as_ref()
                    .is_some_and(crate::net_security::is_loopback_host);
                if has_key || is_local_ep {
                    if let Ok(ans) = call_openai_compatible_endpoint_with_opts(
                        &client,
                        raw_ep,
                        &settings.llm_model,
                        system_prompt,
                        user_prompt,
                        key_override,
                        max_tokens,
                        endpoints.timeout_ms,
                        LONG_PROMPT_STREAM_THRESHOLD_CHARS,
                        STREAM_IDLE_TIMEOUT_MAX_MS,
                    )
                    .await
                    {
                        return Ok(ans);
                    }
                }
            }

            let endpoint = match parsed_ep {
                None => "http://localhost:11434".to_string(),
                Some(ref u) => u
                    .as_str()
                    .trim_end_matches('/')
                    .trim_end_matches("/v1")
                    .to_string(),
            };
            let endpoint = endpoint.as_str();
            let mut model = resolve_provider_model("ollama", &settings.llm_model);
            let resp = client
                .post(format!("{endpoint}/api/chat"))
                .header(reqwest::header::ACCEPT, "application/json")
                .json(&json!({
                    "model": model,
                    "stream": false,
                    "messages": [
                        { "role": "system", "content": system_prompt },
                        { "role": "user", "content": user_prompt }
                    ]
                }))
                .send()
                .await
                .map_err(|e| {
                    format_reqwest_error_sanitized_with_timeout(
                        &format!("ローカル Ollama への接続に失敗しました ({endpoint})"),
                        &e,
                        endpoints.timeout_ms,
                    )
                })?;

            if resp.status() == reqwest::StatusCode::NOT_FOUND {
                // Model may not exist in local Ollama (e.g. "gpt-4o-mini"); query /api/tags for installed models
                if let Ok(tags_resp) = client
                    .get(format!("{endpoint}/api/tags"))
                    .header(reqwest::header::ACCEPT, "application/json")
                    .send()
                    .await
                {
                    if let Ok(tags_json) = read_json_response(tags_resp, "Ollama").await {
                        if let Some(first_model) = tags_json["models"]
                            .as_array()
                            .and_then(|arr| arr.first())
                            .and_then(|m| m["name"].as_str())
                        {
                            model = first_model.to_string();
                            let retry = client
                                .post(format!("{endpoint}/api/chat"))
                                .header(reqwest::header::ACCEPT, "application/json")
                                .json(&json!({
                                    "model": model,
                                    "stream": false,
                                    "messages": [
                                        { "role": "system", "content": system_prompt },
                                        { "role": "user", "content": user_prompt }
                                    ]
                                }))
                                .send()
                                .await
                                .map_err(|e| {
                                    format_reqwest_error_sanitized_with_timeout(
                                        "Ollama 再試行通信エラー",
                                        &e,
                                        endpoints.timeout_ms,
                                    )
                                })?;
                            if retry.status().is_success() {
                                let v = read_json_response(retry, "Ollama").await?;
                                return Ok(v["message"]["content"]
                                    .as_str()
                                    .unwrap_or("")
                                    .trim()
                                    .to_string());
                            }
                        }
                    }
                }
                // Or endpoint might be an OpenAI-compatible local server (/v1/chat/completions)
                if let Ok(ans) = call_openai_compatible_endpoint_with_opts(
                    &client,
                    &format!("{endpoint}/v1"),
                    &model,
                    system_prompt,
                    user_prompt,
                    key_override,
                    max_tokens,
                    endpoints.timeout_ms,
                    LONG_PROMPT_STREAM_THRESHOLD_CHARS,
                    STREAM_IDLE_TIMEOUT_MAX_MS,
                )
                .await
                {
                    return Ok(ans);
                }
            }

            let v = read_json_response(resp, "Ollama").await?;
            Ok(v["message"]["content"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string())
        }
        other => Err(format!("未対応のLLMプロバイダーです: {other}")),
    }
}

fn split_text_by_chars(text: &str, max_chars: usize) -> Vec<String> {
    if max_chars == 0 || text.is_empty() {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut count = 0usize;
    for ch in text.chars() {
        if count >= max_chars {
            chunks.push(std::mem::take(&mut current));
            count = 0;
        }
        current.push(ch);
        count += 1;
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

fn split_lines_into_chunks(lines: Vec<String>, max_chars: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_len = 0usize;
    for line in lines {
        let line_len = line.chars().count();
        if line_len > max_chars {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
                current_len = 0;
            }
            chunks.extend(split_text_by_chars(&line, max_chars));
            continue;
        }
        if current_len + line_len > max_chars && !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
            current_len = 0;
        }
        current.push_str(&line);
        current_len += line_len;
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

fn split_note_for_summary(note: &Note, max_chars: usize) -> (Vec<String>, bool) {
    let seg_lines: Vec<String> = note
        .segments
        .iter()
        .map(|seg| format!("[{}] {}: {}\n", format_ms(seg.start_ms), seg.speaker, seg.text))
        .collect();
    let manual_trimmed = note.manual_notes.trim();
    if manual_trimmed.chars().count() > max_chars {
        let mut lines = Vec::new();
        lines.push("[手入力メモ]\n".to_string());
        for line in manual_trimmed.split_inclusive('\n') {
            lines.push(line.to_string());
        }
        if !manual_trimmed.ends_with('\n') {
            lines.push("\n".to_string());
        }
        if !seg_lines.is_empty() {
            lines.push("\n[文字起こし]\n".to_string());
            lines.extend(seg_lines);
        }
        (split_lines_into_chunks(lines, max_chars), false)
    } else {
        (split_lines_into_chunks(seg_lines, max_chars), true)
    }
}

fn parse_summary_json_response(raw: &str) -> Result<(String, Vec<String>, Vec<ActionItem>), String> {
    if raw.trim().is_empty() {
        return Err("LLM から空の応答が返されました。モデル設定やプロバイダーの応答制限を確認してください。".to_string());
    }
    if let Some(v) = extract_json_object(raw) {
        let summary = v["summary"].as_str().unwrap_or("").trim().to_string();
        let decisions = v["decisions"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let action_items = v["action_items"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| {
                        x["text"].as_str().map(|t| ActionItem {
                            id: Uuid::new_v4().to_string(),
                            text: t.to_string(),
                            assignee: x["assignee"].as_str().unwrap_or("").to_string(),
                            done: false,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if summary.is_empty() {
            return Err("LLM の応答に要約本文が含まれていませんでした。モデル設定を確認して再試行してください。".to_string());
        }
        Ok((summary, decisions, action_items))
    } else {
        Ok((raw.trim().to_string(), Vec::new(), Vec::new()))
    }
}

fn build_live_assist_context(note: &Note, max_chars: usize) -> String {
    let title = if note.title.trim().is_empty() {
        "無題のノート"
    } else {
        note.title.trim()
    };
    let mut prefix = format!("タイトル: {}\n日時: {}\n", title, note.created_at);
    if !note.summary.trim().is_empty() {
        let summary_budget = (max_chars / 4).max(200);
        let bounded = truncate_chars(note.summary.trim(), summary_budget);
        prefix.push_str(&format!("\n[要約]\n{bounded}\n"));
    }
    if !note.manual_notes.trim().is_empty() {
        let memo_budget = (max_chars / 5).max(200);
        let bounded = truncate_chars(note.manual_notes.trim(), memo_budget);
        prefix.push_str(&format!("\n[手入力メモ]\n{bounded}\n"));
    }
    prefix.push_str("\n[直近の文字起こし]\n");

    let prefix_len = prefix.chars().count();
    if prefix_len >= max_chars {
        return prefix.chars().take(max_chars).collect();
    }
    let remaining = max_chars - prefix_len;
    let mut picked_rev: Vec<String> = Vec::new();
    let mut used = 0usize;
    for seg in note.segments.iter().rev() {
        let line = format!("[{}] {}: {}\n", format_ms(seg.start_ms), seg.speaker, seg.text);
        let line_len = line.chars().count();
        if used + line_len <= remaining {
            used += line_len;
            picked_rev.push(line);
        } else if picked_rev.is_empty() && remaining > 0 {
            let truncated: String = line.chars().take(remaining).collect();
            picked_rev.push(truncated);
            break;
        } else {
            break;
        }
    }
    picked_rev.reverse();
    let mut out = prefix;
    for line in picked_rev {
        out.push_str(&line);
    }
    out
}

pub async fn summarize_note(
    settings: &AppSettings,
    note: &Note,
    template_id: Option<&str>,
) -> Result<(String, Vec<String>, Vec<ActionItem>), String> {
    summarize_note_with_config(settings, note, template_id, &LlmEndpoints::default(), None).await
}

async fn summarize_note_with_config(
    settings: &AppSettings,
    note: &Note,
    template_id: Option<&str>,
    endpoints: &LlmEndpoints,
    key_override: Option<&str>,
) -> Result<(String, Vec<String>, Vec<ActionItem>), String> {
    let tpl = template_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if settings.active_template_id.trim().is_empty() {
                "standard"
            } else {
                settings.active_template_id.trim()
            }
        });
    let custom_preset_instruction = settings
        .summary_presets
        .iter()
        .find(|p| p.id == tpl)
        .filter(|p| !p.prompt.trim().is_empty())
        .map(|p| {
            let name = if p.name.trim().is_empty() {
                "カスタム"
            } else {
                p.name.trim()
            };
            format!("【{name}テンプレート】{}", p.prompt.trim())
        });
    let tpl_instruction = custom_preset_instruction.unwrap_or_else(|| match tpl {
        "1on1" => "【1on1・面談テンプレート】summaryフィールドには「## 相手の状況・共有事項」「## 課題・フィードバック」「## 次回までの目標・アクション」の見出しを使って整理してください。".to_string(),
        "lecture" => "【講義・セミナーテンプレート】summaryフィールドには「## テーマ・重要概念」「## 講義の要点まとめ」「## 疑問点・復習ポイント」の見出しを使って整理してください。".to_string(),
        "brainstorm" => "【ブレスト・アイデアテンプレート】summaryフィールドには「## 提案されたアイデア一覧」「## 有望案と優先度」「## 次の検証ステップ」の見出しを使って整理してください。".to_string(),
        _ => "【標準議事録テンプレート】summaryフィールドには「## 概要」「## 議論の要点」「## 今後の進め方」の見出しを使って整理してください。".to_string(),
    });
    let sys = format!(
        "あなたは正確な議事録・ノート要約アシスタントです。与えられた文字起こしとメモのみを根拠にし、会話にない事実を推測で補わないでください。{tpl_instruction} 必ずJSONのみで返答し、summaryフィールドは見出し(## )や箇条書き(- )、太字(**強調**)を用いた読みやすいMarkdown記事形式で記述してください: {{\"summary\": \"## 概要\\n...\\n\\n## 要点\\n- ...\", \"decisions\": [\"...\"], \"action_items\": [{{\"text\": \"...\", \"assignee\": \"...\"}}]}}"
    );
    let user = note_context_text(note);
    let raw = if user.chars().count() > SUMMARY_CHUNK_THRESHOLD_CHARS {
        let (chunks, include_manual_notes) = split_note_for_summary(note, SUMMARY_CHUNK_MAX_CHARS);
        if chunks.len() >= 2 {
            let title = if note.title.trim().is_empty() {
                "無題のノート"
            } else {
                note.title.trim()
            };
            let total = chunks.len();
            let map_sys = "あなたは正確な議事録・ノート要約アシスタントです。与えられた文字起こし・メモの一部分（パート）を、後続の統合要約のために簡潔で漏れのない構造化メモ（Markdown箇条書き）にまとめてください。元の発言にない事実を推測で補わず、決定事項・数値・固有名詞・担当者・課題・アクション候補を残してください。";
            let mut partials = Vec::with_capacity(total);
            for (idx, chunk) in chunks.iter().enumerate() {
                let part_no = idx + 1;
                let map_user = format!(
                    "タイトル: {title}\n日時: {}\nパート: {part_no}/{total}\n\n{chunk}",
                    note.created_at
                );
                let partial = call_llm_with_config(
                    settings,
                    map_sys,
                    &map_user,
                    endpoints,
                    key_override,
                    None,
                )
                .await
                .map_err(|e| {
                    format!("長文要約の分割処理に失敗しました (パート {part_no}/{total}): {e}")
                })?;
                if partial.trim().is_empty() {
                    return Err(format!(
                        "長文要約の分割処理で空の応答が返されました (パート {part_no}/{total})。"
                    ));
                }
                partials.push(format!("### パート {part_no}/{total}\n{}", partial.trim()));
            }
            let mut reduce_user = format!("タイトル: {title}\n日時: {}\n", note.created_at);
            if include_manual_notes && !note.manual_notes.trim().is_empty() {
                reduce_user.push_str(&format!("\n[手入力メモ]\n{}\n", note.manual_notes.trim()));
            }
            reduce_user.push_str("\n[分割要約]\n");
            reduce_user.push_str(&partials.join("\n\n"));
            call_llm_with_config(settings, &sys, &reduce_user, endpoints, key_override, None).await?
        } else {
            call_llm_with_config(settings, &sys, &user, endpoints, key_override, None).await?
        }
    } else {
        call_llm_with_config(settings, &sys, &user, endpoints, key_override, None).await?
    };
    parse_summary_json_response(&raw)
}

pub async fn live_assist_note(
    settings: &AppSettings,
    note: &Note,
    live_segments: &[TranscriptSegment],
) -> Result<LiveAssistResult, String> {
    let mut temp_note = note.clone();
    if !live_segments.is_empty() {
        temp_note.segments.extend_from_slice(live_segments);
    }

    if is_llm_provider_configured(settings) {
        let sys = "あなたは会議中のリアルタイムAIファシリテーターです。ここまでの文字起こしとメモから、1) ここまでの要点（最大3項目、各1行）、2) 次に確認・質問すべき論点（最大3項目、各1行）をJSON形式のみで出力してください: {\"summary_points\": [\"...\"], \"next_questions\": [\"...\"]}";
        let user = build_live_assist_context(&temp_note, LIVE_ASSIST_MAX_CONTEXT_CHARS);
        if let Ok(raw) = call_llm(settings, sys, &user).await {
            let cleaned = raw
                .trim()
                .trim_start_matches("```json")
                .trim_start_matches("```")
                .trim_end_matches("```")
                .trim();
            if let Ok(v) = serde_json::from_str::<Value>(cleaned) {
                let summary_points: Vec<String> = v["summary_points"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                let next_questions: Vec<String> = v["next_questions"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                if !summary_points.is_empty() || !next_questions.is_empty() {
                    return Ok(LiveAssistResult {
                        summary_points,
                        next_questions,
                    });
                }
            }
        }
    }

    // Fallback heuristic when LLM is off or unavailable
    let recent: Vec<String> = temp_note
        .segments
        .iter()
        .rev()
        .take(3)
        .rev()
        .map(|s| {
            let sp = if s.speaker.trim().is_empty() {
                "発言"
            } else {
                s.speaker.trim()
            };
            format!("[{}] {}: {}", format_ms(s.start_ms), sp, s.text)
        })
        .collect();
    let summary_points = if recent.is_empty() {
        vec!["まだ文字起こしセグメントがありません。録音を続けると直近の要点が表示されます。".to_string()]
    } else {
        recent
    };
    let next_questions = vec![
        "ここまでの決定事項と保留事項の切り分けは完了していますか？".to_string(),
        "次のアクションアイテムの担当者と期限は明確になっていますか？".to_string(),
        "反対意見やリスク・懸念点で未解消のものはありませんか？".to_string(),
    ];
    Ok(LiveAssistResult {
        summary_points,
        next_questions,
    })
}

pub async fn draft_followup_email(settings: &AppSettings, note: &Note) -> Result<String, String> {
    let sys = "会議の文字起こしと決定事項から、参加者向けの簡潔で丁寧なフォローアップメールの下書きを日本語で作成してください。会話に含まれない日程や約束を勝手に作らないでください。";
    let user = note_context_text(note);
    call_llm(settings, sys, &user).await
}

pub async fn run_recipe(
    settings: &AppSettings,
    note: &Note,
    recipe_prompt: &str,
) -> Result<String, String> {
    let sys = "指定された指示に従って文字起こしとメモを整理してください。会話にない事実を創作しないでください。";
    let user = format!("指示:\n{recipe_prompt}\n\n資料:\n{}", note_context_text(note));
    call_llm(settings, sys, &user).await
}

fn build_local_fallback_answer(
    notes: &[Note],
    question: &str,
    citations: &[ChatCitation],
    notice: Option<&str>,
) -> String {
    let mut lines = Vec::new();
    if let Some(msg) = notice {
        lines.push(format!("※ {msg}\n"));
    }
    if notes.is_empty() {
        lines.push("選択されたスペースにノートがまだありません。".to_string());
        return lines.join("\n");
    }
    if citations.is_empty() {
        lines.push(format!(
            "「{}」に関連するノート（全{}件）を検索しましたが、一致する発言やメモが見つかりませんでした。",
            question,
            notes.len()
        ));
    } else {
        lines.push(format!(
            "ローカル検索で関連する箇所が {} 件見つかりました:",
            citations.len()
        ));
        for (idx, c) in citations.iter().enumerate() {
            lines.push(format!(
                "- **{}** [{}]: {} [{}]",
                c.note_title, c.timestamp, c.excerpt, idx + 1
            ));
        }
    }
    lines.join("\n")
}

fn strip_html_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut inside = false;
    for ch in raw.chars() {
        if ch == '<' {
            inside = true;
            out.push(' ');
        } else if ch == '>' {
            inside = false;
        } else if !inside {
            out.push(ch);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn extract_sentence_excerpt(text: &str, query: &str) -> String {
    let clean = strip_html_tags(text);
    let sentences: Vec<&str> = clean
        .split(['。', '！', '？', '\n'])
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let terms = extract_query_terms(query);
    if !terms.phrases.is_empty() || !terms.subterms.is_empty() || !terms.bigrams.is_empty() {
        for s in &sentences {
            let s_low = s.to_lowercase();
            if citation_matches_text(&s_low, &terms) {
                let mut res: String = s.chars().take(200).collect();
                if !res.ends_with('。') {
                    res.push('。');
                }
                return res;
            }
        }
    }
    clean.chars().take(200).collect()
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct ChatActionSpec {
    #[serde(rename = "type")]
    pub kind: String,
    pub note_id: Option<String>,
    pub folder_id: Option<String>,
    pub folder_name: Option<String>,
    pub title: Option<String>,
    pub name: Option<String>,
    pub summary: Option<String>,
    pub manual_notes: Option<String>,
    pub tags: Option<Vec<String>>,
    pub from_speaker: Option<String>,
    pub to_speaker: Option<String>,
    pub text: Option<String>,
    pub assignee: Option<String>,
}

fn parse_partial_action_array(json_str: &str) -> Vec<ChatActionSpec> {
    let trimmed = json_str.trim();
    if let Ok(specs) = serde_json::from_str::<Vec<ChatActionSpec>>(trimmed) {
        return specs;
    }
    let mut specs = Vec::new();
    let mut in_str = false;
    let mut escape = false;
    let mut depth = 0usize;
    let mut obj_start: Option<usize> = None;
    for (idx, ch) in trimmed.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if ch == '\\' && in_str {
            escape = true;
            continue;
        }
        if ch == '"' {
            in_str = !in_str;
            continue;
        }
        if in_str {
            continue;
        }
        if ch == '{' {
            if depth == 0 {
                obj_start = Some(idx);
            }
            depth += 1;
        } else if ch == '}' && depth > 0 {
            depth -= 1;
            if depth == 0 {
                if let Some(start) = obj_start.take() {
                    if let Ok(spec) = serde_json::from_str::<ChatActionSpec>(&trimmed[start..=idx]) {
                        specs.push(spec);
                    }
                }
            }
        }
    }
    specs
}

fn extract_actions_and_clean_answer(raw: &str) -> (String, Vec<ChatActionSpec>) {
    for marker in ["```notelet-actions", "```json"] {
        if let Some(start_idx) = raw.find(marker) {
            let after_marker = &raw[start_idx + marker.len()..];
            if let Some(end_rel) = after_marker.find("```") {
                let json_block = after_marker[..end_rel].trim();
                let specs = parse_partial_action_array(json_block);
                if !specs.is_empty() || marker == "```notelet-actions" {
                    let before = raw[..start_idx].trim_end();
                    let after = after_marker[end_rel + 3..].trim_start();
                    let cleaned = if after.is_empty() {
                        before.to_string()
                    } else {
                        format!("{before}\n\n{after}")
                    };
                    return (cleaned, specs);
                }
            } else {
                let specs = parse_partial_action_array(after_marker);
                if !specs.is_empty() {
                    let before = raw[..start_idx].trim_end().to_string();
                    return (before, specs);
                }
            }
        }
    }

    if let Some(arr_idx) = raw
        .find("\n[")
        .or_else(|| if raw.trim_start().starts_with('[') { raw.find('[') } else { None })
    {
        let candidate = &raw[arr_idx..];
        if candidate.contains("\"type\"") {
            let specs = parse_partial_action_array(candidate);
            if !specs.is_empty() {
                let before = raw[..arr_idx].trim_end().to_string();
                let cleaned = if before.is_empty() {
                    format!("{}件の操作案を抽出しました。内容を確認して承認してください。", specs.len())
                } else {
                    before
                };
                return (cleaned, specs);
            }
        }
    }

    (raw.to_string(), Vec::new())
}

fn has_inline_citation_marker(text: &str, count: usize) -> bool {
    for i in 1..=count {
        if text.contains(&format!("[{i}]")) {
            return true;
        }
    }
    false
}

fn ensure_inline_citation_markers(answer: &str, citations: &[ChatCitation]) -> String {
    if citations.is_empty() || has_inline_citation_marker(answer, citations.len()) {
        return answer.to_string();
    }

    let mut out_lines = Vec::new();
    for line in answer.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("```") {
            out_lines.push(line.to_string());
            continue;
        }
        let line_low = trimmed.to_lowercase();
        let mut best_idx: Option<usize> = None;
        let mut best_score = 0usize;
        for (idx, c) in citations.iter().enumerate() {
            let mut score = 0usize;
            if !c.note_title.is_empty() && line_low.contains(&c.note_title.to_lowercase()) {
                score += 3;
            }
            for token in c.excerpt.split(|ch: char| ch.is_whitespace() || ch == '、' || ch == '。') {
                let t = token.trim().to_lowercase();
                if t.chars().count() >= 3 && line_low.contains(&t) {
                    score += 1;
                }
            }
            if score > best_score {
                best_score = score;
                best_idx = Some(idx);
            }
        }
        if let Some(idx) = best_idx {
            out_lines.push(format!("{line} [{}]", idx + 1));
        } else {
            out_lines.push(line.to_string());
        }
    }
    out_lines.join("\n")
}

fn parse_quoted_value(text: &str) -> Option<String> {
    for (open, close) in [('「', '」'), ('『', '』'), ('"', '"'), ('\'', '\'')] {
        if let Some(s) = text.find(open) {
            let rest = &text[s + open.len_utf8()..];
            if let Some(e) = rest.find(close) {
                let val = rest[..e].trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

fn infer_local_chat_actions(notes: &[Note], folders: &[Folder], question: &str) -> Vec<ChatActionSpec> {
    let mut specs = Vec::new();
    let default_note_id = notes.first().map(|n| n.id.clone());
    let quoted = parse_quoted_value(question);

    if (question.contains("タイトル") || question.contains("名前"))
        && (question.contains("変更") || question.contains("訂正") || question.contains("直して") || question.contains("変えて"))
    {
        if let (Some(nid), Some(new_title)) = (default_note_id.clone(), quoted.clone()) {
            specs.push(ChatActionSpec {
                kind: "rename_note".into(),
                note_id: Some(nid),
                folder_id: None,
                folder_name: None,
                title: Some(new_title),
                name: None,
                summary: None,
                manual_notes: None,
                tags: None,
                from_speaker: None,
                to_speaker: None,
                text: None,
                assignee: None,
            });
        }
    } else if (question.contains("カテゴリ") || question.contains("フォルダ"))
        && (question.contains("作成") || question.contains("作って") || question.contains("追加"))
    {
        if let Some(fname) = quoted.clone() {
            specs.push(ChatActionSpec {
                kind: "create_folder".into(),
                note_id: None,
                folder_id: None,
                folder_name: Some(fname.clone()),
                title: None,
                name: Some(fname),
                summary: None,
                manual_notes: None,
                tags: None,
                from_speaker: None,
                to_speaker: None,
                text: None,
                assignee: None,
            });
        }
    } else if (question.contains("カテゴリ") || question.contains("フォルダ"))
        && (question.contains("移動") || question.contains("変更") || question.contains("移して"))
    {
        if let Some(nid) = default_note_id.clone() {
            let target_folder = quoted.clone().or_else(|| {
                folders
                    .iter()
                    .find(|f| question.contains(&f.name))
                    .map(|f| f.name.clone())
            });
            if let Some(fname) = target_folder {
                specs.push(ChatActionSpec {
                    kind: "move_note_folder".into(),
                    note_id: Some(nid),
                    folder_id: None,
                    folder_name: Some(fname),
                    title: None,
                    name: None,
                    summary: None,
                    manual_notes: None,
                    tags: None,
                    from_speaker: None,
                    to_speaker: None,
                    text: None,
                    assignee: None,
                });
            }
        }
    }
    specs
}

fn contains_ascii_word(haystack_lower: &str, word: &str) -> bool {
    let bytes = haystack_lower.as_bytes();
    for (idx, _) in haystack_lower.match_indices(word) {
        let before_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        let after_idx = idx + word.len();
        let after_ok = after_idx >= bytes.len() || !bytes[after_idx].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

pub(crate) fn is_bulk_instruction(question: &str) -> bool {
    let q = question.to_lowercase();
    ["すべて", "全部", "全て", "一括", "何件", "一覧", "件数", "リスト"]
        .iter()
        .any(|needle| q.contains(needle))
        || ["all", "count", "how many"]
            .iter()
            .any(|word| contains_ascii_word(&q, word))
}

const MAX_EXPANDED_NOTES: usize = 16;
const MAX_NOTE_CONTEXT_CHARS: usize = 6_000;
const MAX_TOTAL_CONTEXT_CHARS: usize = 48_000;

struct QueryTerms {
    phrases: Vec<String>,
    subterms: Vec<String>,
    bigrams: Vec<(String, bool)>,
}

fn is_hiragana(ch: char) -> bool {
    ('\u{3040}'..='\u{309F}').contains(&ch)
}

fn is_match_delimiter(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '。' | '、'
                | '？'
                | '?'
                | '！'
                | '!'
                | '・'
                | '「'
                | '」'
                | '『'
                | '』'
                | '('
                | ')'
                | '（'
                | '）'
                | '['
                | ']'
                | '{'
                | '}'
                | '/'
                | '\\'
                | ','
                | ':'
                | '：'
                | ';'
                | '；'
                | '"'
                | '\''
                | '`'
        )
}

fn is_jp_particle(ch: char) -> bool {
    matches!(
        ch,
        'は' | 'が' | 'を' | 'に' | 'で' | 'と' | 'の' | 'も' | 'へ' | 'や' | 'か'
    )
}

fn extract_query_terms(question: &str) -> QueryTerms {
    let mut phrase_set = HashSet::new();
    let mut subterm_set = HashSet::new();
    let mut bigram_set = HashSet::new();

    let q_lower = question.to_lowercase();
    for raw_chunk in q_lower.split(is_match_delimiter) {
        let chunk = raw_chunk.trim();
        if chunk.is_empty() {
            continue;
        }
        if chunk.chars().count() >= 2 {
            phrase_set.insert(chunk.to_string());
        }
        for part in chunk.split(is_jp_particle) {
            let p = part.trim();
            if p.chars().count() >= 2 && !phrase_set.contains(p) {
                subterm_set.insert(p.to_string());
            }
        }
        let chars: Vec<char> = chunk.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i].is_ascii_alphanumeric() {
                let start = i;
                while i < chars.len() && chars[i].is_ascii_alphanumeric() {
                    i += 1;
                }
                if i - start >= 2 {
                    let ascii_run: String = chars[start..i].iter().collect();
                    if !phrase_set.contains(&ascii_run) {
                        subterm_set.insert(ascii_run);
                    }
                }
            } else if chars[i].is_alphanumeric() {
                let start = i;
                while i < chars.len() && chars[i].is_alphanumeric() && !chars[i].is_ascii() {
                    i += 1;
                }
                for win in chars[start..i].windows(2) {
                    let bg: String = win.iter().collect();
                    let has_non_hiragana = win.iter().any(|c| !is_hiragana(*c));
                    bigram_set.insert((bg, has_non_hiragana));
                }
            } else {
                i += 1;
            }
        }
    }

    QueryTerms {
        phrases: phrase_set.into_iter().collect(),
        subterms: subterm_set.into_iter().collect(),
        bigrams: bigram_set.into_iter().collect(),
    }
}

fn score_field(
    text_lower: &str,
    terms: &QueryTerms,
    phrase_w: usize,
    sub_w: usize,
    bg_w: usize,
) -> usize {
    if text_lower.is_empty() {
        return 0;
    }
    let mut score = 0usize;
    for p in &terms.phrases {
        if text_lower.contains(p.as_str()) {
            score += phrase_w;
        }
    }
    for s in &terms.subterms {
        if text_lower.contains(s.as_str()) {
            score += sub_w;
        }
    }
    for (bg, has_non_hiragana) in &terms.bigrams {
        if text_lower.contains(bg.as_str()) {
            score += if *has_non_hiragana { bg_w } else { 1 };
        }
    }
    score
}

fn citation_matches_text(text_lower: &str, terms: &QueryTerms) -> bool {
    if text_lower.is_empty() {
        return false;
    }
    terms.phrases.iter().any(|p| text_lower.contains(p.as_str()))
        || terms.subterms.iter().any(|s| text_lower.contains(s.as_str()))
        || terms
            .bigrams
            .iter()
            .any(|(bg, has_non_hiragana)| *has_non_hiragana && text_lower.contains(bg.as_str()))
}

pub(crate) fn rank_notes_for_question(notes: &[Note], question: &str) -> Vec<usize> {
    let terms = extract_query_terms(question);
    let has_terms =
        !terms.phrases.is_empty() || !terms.subterms.is_empty() || !terms.bigrams.is_empty();
    let mut scored: Vec<(usize, usize)> = notes
        .iter()
        .enumerate()
        .map(|(idx, note)| {
            if !has_terms {
                return (idx, 0);
            }
            let mut score = 0usize;
            score += score_field(&note.title.to_lowercase(), &terms, 10, 6, 3);
            if !note.tags.is_empty() {
                score += score_field(&note.tags.join(" ").to_lowercase(), &terms, 8, 5, 2);
            }
            if !note.decisions.is_empty() {
                score += score_field(&note.decisions.join(" ").to_lowercase(), &terms, 7, 4, 2);
            }
            if !note.action_items.is_empty() {
                let actions_text = note
                    .action_items
                    .iter()
                    .map(|a| format!("{} {}", a.text, a.assignee))
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase();
                score += score_field(&actions_text, &terms, 7, 4, 2);
            }
            score += score_field(&note.summary.to_lowercase(), &terms, 6, 3, 2);
            if !note.manual_notes.trim().is_empty() {
                let memo = strip_html_tags(&note.manual_notes).to_lowercase();
                score += score_field(&memo, &terms, 5, 3, 1);
            }
            if !note.segments.is_empty() {
                let transcript = note
                    .segments
                    .iter()
                    .map(|s| s.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase();
                score += score_field(&transcript, &terms, 4, 2, 1);
            }
            (idx, score)
        })
        .collect();
    scored.sort_by(|&(idx_a, score_a), &(idx_b, score_b)| {
        score_b
            .cmp(&score_a)
            .then_with(|| notes[idx_b].created_at.cmp(&notes[idx_a].created_at))
            .then_with(|| notes[idx_b].updated_at.cmp(&notes[idx_a].updated_at))
            .then_with(|| idx_a.cmp(&idx_b))
    });
    scored.into_iter().map(|(idx, _)| idx).collect()
}

fn note_timestamp_prefix(created_at: &str) -> String {
    let trimmed = created_at.trim();
    if trimmed.is_empty() {
        return "日時不明".to_string();
    }
    if trimmed.len() >= 16
        && trimmed.as_bytes().get(10) == Some(&b'T')
        && trimmed.is_char_boundary(10)
        && trimmed.is_char_boundary(16)
    {
        return format!("{} {}", &trimmed[..10], &trimmed[11..16]);
    }
    trimmed.chars().take(19).collect()
}

fn truncate_with_ellipsis(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("\n…（以下省略）\n");
    out
}

pub(crate) struct ChatPromptBundle {
    pub(crate) system: String,
    pub(crate) user: String,
    pub(crate) citations: Vec<ChatCitation>,
}

pub(crate) fn build_chat_prompts(
    notes: &[Note],
    folders: &[Folder],
    question: &str,
    unhydrated_ids: &HashSet<String>,
) -> ChatPromptBundle {
    let mut citations = Vec::new();
    let mut context = String::new();
    let trivial_query = is_greeting_or_trivial_query(question);
    let terms = extract_query_terms(question);
    let ranked_indices = rank_notes_for_question(notes, question);
    let bulk = is_bulk_instruction(question);

    let mut total_context_chars = 0usize;
    let mut expanded_loaded_count = 0usize;
    let mut expanded_order: Vec<usize> = Vec::new();

    for &idx in ranked_indices.iter().take(MAX_EXPANDED_NOTES) {
        let remaining = MAX_TOTAL_CONTEXT_CHARS.saturating_sub(total_context_chars);
        if remaining < 200 {
            break;
        }
        let note = &notes[idx];
        let unhydrated = unhydrated_ids.contains(&note.id);
        let note_title = if note.title.trim().is_empty() {
            "無題のノート".to_string()
        } else {
            note.title.clone()
        };
        let folder_name = folders
            .iter()
            .find(|f| f.id == note.folder_id)
            .map(|f| f.name.as_str())
            .unwrap_or("一般");
        let created_display = if note.created_at.trim().is_empty() {
            "日時不明"
        } else {
            note.created_at.trim()
        };
        let mut block = format!(
            "\n=== ノート: {} (ref:{}, カテゴリ: {}, 作成日時: {}) ===\n",
            note_title, note.id, folder_name, created_display
        );
        if unhydrated {
            block.push_str("[クラウド未取得・取得失敗のため本文・要約・文字起こしを確認できません]\n");
        }
        if !note.tags.is_empty() {
            block.push_str(&format!("[タグ] {}\n", note.tags.join(", ")));
        }
        if !note.participants.is_empty() {
            block.push_str(&format!("[参加者] {}\n", note.participants.join(", ")));
        }
        if !note.summary.trim().is_empty() {
            let summary_trimmed = note.summary.trim();
            block.push_str(&format!("[要約] {summary_trimmed}\n"));
            if !trivial_query
                && citations.len() < 8
                && citation_matches_text(&summary_trimmed.to_lowercase(), &terms)
            {
                citations.push(ChatCitation {
                    note_id: note.id.clone(),
                    note_title: note_title.clone(),
                    timestamp: "要約".to_string(),
                    excerpt: extract_sentence_excerpt(summary_trimmed, question),
                });
            }
        }
        if !note.decisions.is_empty() {
            block.push_str("[決定事項]\n");
            for d in &note.decisions {
                let d_trimmed = d.trim();
                if !d_trimmed.is_empty() {
                    block.push_str(&format!("- {d_trimmed}\n"));
                }
            }
        }
        if !note.action_items.is_empty() {
            block.push_str("[アクション項目]\n");
            for a in &note.action_items {
                let status = if a.done { "完了" } else { "未完了" };
                if a.assignee.trim().is_empty() {
                    block.push_str(&format!("- {}（{status}）\n", a.text.trim()));
                } else {
                    block.push_str(&format!(
                        "- {}（担当: {} / {status}）\n",
                        a.text.trim(),
                        a.assignee.trim()
                    ));
                }
            }
        }
        if !note.manual_notes.trim().is_empty() {
            let clean_memo = strip_html_tags(&note.manual_notes);
            if !clean_memo.is_empty() {
                block.push_str(&format!("[メモ] {clean_memo}\n"));
                if !trivial_query
                    && citations.len() < 8
                    && (citation_matches_text(&clean_memo.to_lowercase(), &terms)
                        || note.segments.is_empty())
                {
                    citations.push(ChatCitation {
                        note_id: note.id.clone(),
                        note_title: note_title.clone(),
                        timestamp: "メモ".to_string(),
                        excerpt: extract_sentence_excerpt(&clean_memo, question),
                    });
                }
            }
        }
        if !note.follow_up_draft.trim().is_empty() {
            block.push_str(&format!(
                "[フォローアップ下書き] {}\n",
                note.follow_up_draft.trim()
            ));
        }
        for seg in &note.segments {
            let ts = format_ms(seg.start_ms);
            block.push_str(&format!("[{ts}] {}: {}\n", seg.speaker, seg.text));
            if !trivial_query
                && citations.len() < 8
                && (citation_matches_text(&seg.text.to_lowercase(), &terms)
                    || note.segments.len() <= 3)
            {
                citations.push(ChatCitation {
                    note_id: note.id.clone(),
                    note_title: note_title.clone(),
                    timestamp: ts,
                    excerpt: extract_sentence_excerpt(&seg.text, question),
                });
            }
        }
        let per_note_budget = remaining.min(MAX_NOTE_CONTEXT_CHARS);
        let final_block = truncate_with_ellipsis(&block, per_note_budget);
        total_context_chars += final_block.chars().count();
        context.push_str(&final_block);
        expanded_order.push(idx);
        if !unhydrated {
            expanded_loaded_count += 1;
        }
    }

    if citations.is_empty() && !trivial_query {
        for &idx in expanded_order.iter().take(4) {
            let note = &notes[idx];
            let note_title = if note.title.trim().is_empty() {
                "無題のノート".to_string()
            } else {
                note.title.clone()
            };
            if let Some(seg) = note.segments.first() {
                citations.push(ChatCitation {
                    note_id: note.id.clone(),
                    note_title,
                    timestamp: format_ms(seg.start_ms),
                    excerpt: extract_sentence_excerpt(&seg.text, question),
                });
            } else if !note.summary.trim().is_empty() {
                citations.push(ChatCitation {
                    note_id: note.id.clone(),
                    note_title,
                    timestamp: "要約".to_string(),
                    excerpt: extract_sentence_excerpt(&note.summary, question),
                });
            } else if !note.manual_notes.trim().is_empty() {
                citations.push(ChatCitation {
                    note_id: note.id.clone(),
                    note_title,
                    timestamp: "メモ".to_string(),
                    excerpt: extract_sentence_excerpt(&note.manual_notes, question),
                });
            }
        }
    }

    let summary_limit = if bulk || notes.len() <= 20 { 240 } else { 120 };
    let all_notes_index = notes
        .iter()
        .map(|note| {
            let ts = note_timestamp_prefix(&note.created_at);
            let title = if note.title.trim().is_empty() {
                "無題のノート"
            } else {
                note.title.trim()
            };
            let folder_name = folders
                .iter()
                .find(|f| f.id == note.folder_id)
                .map(|f| f.name.as_str())
                .unwrap_or("一般");
            let unhydrated = unhydrated_ids.contains(&note.id);
            let mut meta_parts: Vec<String> = Vec::new();
            if unhydrated {
                meta_parts.push("[クラウド未取得/取得失敗]".to_string());
            }
            let summary_trimmed = note.summary.trim();
            if !summary_trimmed.is_empty() {
                let summary_len = summary_trimmed.chars().count();
                let flat: String = summary_trimmed
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                let snippet = if flat.chars().count() > summary_limit {
                    let mut s: String = flat.chars().take(summary_limit).collect();
                    s.push('…');
                    s
                } else {
                    flat
                };
                meta_parts.push(format!("要約あり({summary_len}文字): {snippet}"));
            } else if !unhydrated {
                meta_parts.push("要約なし".to_string());
            }
            if !note.segments.is_empty() {
                meta_parts.push(format!("文字起こしあり({}件)", note.segments.len()));
            } else if !unhydrated {
                meta_parts.push("文字起こしなし".to_string());
            }
            if !strip_html_tags(&note.manual_notes).is_empty() {
                meta_parts.push("メモあり".to_string());
            }
            if !note.decisions.is_empty() {
                meta_parts.push(format!("決定事項{}件", note.decisions.len()));
            }
            if !note.action_items.is_empty() {
                meta_parts.push(format!("アクション{}件", note.action_items.len()));
            }
            format!(
                "- [{ts}] {title} (ref:{}, カテゴリ:{folder_name}, {})",
                note.id,
                meta_parts.join(", ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let unhydrated_count = notes
        .iter()
        .filter(|n| unhydrated_ids.contains(&n.id))
        .count();
    let omitted_count = notes
        .len()
        .saturating_sub(expanded_loaded_count + unhydrated_count);
    let header = format!(
        "対象ノート総数: {}件（本文展開: {}件 / 本文未展開: {}件 / クラウド未取得・取得失敗: {}件）",
        notes.len(),
        expanded_loaded_count,
        omitted_count,
        unhydrated_count
    );

    let folder_list = folders
        .iter()
        .map(|f| format!("- {} (ref:{})", f.name, f.id))
        .collect::<Vec<_>>()
        .join("\n");
    let citation_list = if citations.is_empty() {
        "（引用候補なし）".to_string()
    } else {
        citations
            .iter()
            .enumerate()
            .map(|(i, c)| format!("[{}] {} ({}): {}", i + 1, c.note_title, c.timestamp, c.excerpt))
            .collect::<Vec<_>>()
            .join("\n")
    };

    let sys = r#"あなたは Notelet の検索・編集エージェントアシスタントです。
以下のルールを厳密に守ってください：

1. **思考プロセスの出力**:
   回答の先頭に `<think>...</think>` タグを置き、その中に簡潔な思考プロセス（どのノート・情報を見てどう判断したか）を日本語で書いてください。その後にユーザー向けの回答を書いてください。

2. **内部IDを回答に出力しない**:
   回答本文や思考プロセスの中で、`ID: personal`、`フォルダID: personal`、`note-...`、`folder-...`、`ref:...` のようなシステム内部IDを絶対にユーザーに見せないでください。必ず人間が読むノートタイトルやカテゴリ名（例：「一般」「会議」）のみを使ってください。

3. **インライン引用印の付与（必要な場合のみ）**:
   ノートの具体的な事実・発言を引用して回答する場合のみ、根拠となった引用番号（`[1]`, `[2]` 等）を該当する文章や箇条書きの文末に付けてください。挨拶・一般的な会話・操作完了報告など、ノートの引用が不要な回答には `[1]` 等を一切付けないでください。

4. **件数・一覧は「対象ノート総数」「全ノート一覧」を基準に答える**:
   ノートの件数・有無・一覧を尋ねられた場合は、必ず `対象ノート総数` と `全ノート一覧` に基づいて正確に数えて回答してください。`参照ノート` に本文展開された件数だけを総数として答えてはいけません。

5. **未取得・取得失敗・未展開ノートを「存在しない」と断定しない**:
   `[クラウド未取得/取得失敗]`・`未取得`・`取得失敗`・`未展開` と示されているノートについて、「要約がない」「文字起こしがない」「内容が空」と絶対に断定しないでください。取得・展開できていないため確認できない旨を正確に伝えてください。

6. **Notelet データ操作アクション**:
   ユーザーからノートのタイトル訂正・カテゴリ（フォルダ）の作成/変更/移動/削除・要約/メモの書き換え・話者名変更・アクション項目追加・ノート作成/削除などの操作依頼があった場合は、回答の最後に次のコードブロック形式で JSON アクション配列を出力してください（操作依頼がない場合は出力不要です）：
```notelet-actions
[
  {"type": "rename_note", "note_id": "対象ref", "title": "新しいタイトル"},
  {"type": "move_note_folder", "note_id": "対象ref", "folder_name": "カテゴリ名"},
  {"type": "create_folder", "name": "新しいカテゴリ名"},
  {"type": "rename_folder", "folder_id": "対象ref", "name": "新しいカテゴリ名"},
  {"type": "delete_folder", "folder_id": "対象ref"},
  {"type": "update_summary", "note_id": "対象ref", "summary": "新しい要約"},
  {"type": "update_manual_notes", "note_id": "対象ref", "manual_notes": "新しいメモ"},
  {"type": "rename_speaker", "note_id": "対象ref", "from_speaker": "旧話者名", "to_speaker": "新話者名"},
  {"type": "add_action_item", "note_id": "対象ref", "text": "タスク内容", "assignee": "担当者"},
  {"type": "create_note", "title": "新規タイトル", "folder_name": "カテゴリ名", "summary": "要約"},
  {"type": "delete_note", "note_id": "対象ref"}
]
```

7. **一括操作は全件出力（最重要）**:
   「すべて」「全部」「一括」「全て」などの指示では、下の「全ノート一覧」を必ず最初から最後まで確認し、条件に合うノートを1件も省略せず、ノートごとにアクションを出力してください。該当が10件なら10件、30件なら30件です。「代表例のみ」「いくつか」は禁止です。タイトルだけで判断せず、要約も読んで関連性を判断してください。該当ノートが既に移動先に入っている場合はそのノートのアクションを出さないでください。

8. **フォルダ作成を伴う一括移動**:
   移動先のカテゴリが存在しない場合は、最初に create_folder を1つ出力し、その後に該当ノートすべての move_note_folder を続けてください。"#
        .to_string();

    let user = format!(
        "質問・指示: {question}\n\n{header}\n\n利用可能なカテゴリ:\n{folder_list}\n\n引用候補番号:\n{citation_list}\n\n全ノート一覧（省略禁止。一括操作・件数確認では全件を確認）:\n{all_notes_index}\n\n参照ノート（本文・要約・メタデータ、関連度順・上限{MAX_EXPANDED_NOTES}件）:\n{context}"
    );

    ChatPromptBundle {
        system: sys,
        user,
        citations,
    }
}

fn is_greeting_or_trivial_query(question: &str) -> bool {
    let q = question.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let trivial = [
        "あ", "あー", "え", "お", "ん", "はい", "いいえ", "ok", "okay", "hi", "hello", "hey",
        "こんにちは", "こんばんは", "おはよう", "おはようございます", "ありがとう", "ありがとうございます",
        "よろしく", "お願いします", "テスト", "test",
    ];
    if trivial.contains(&q.as_str()) {
        return true;
    }
    q.chars().count() <= 2 && !q.contains('?') && !q.contains('？')
}

fn extract_thinking_and_clean(raw: &str) -> (Option<String>, String) {
    if let Some(start) = raw.find("<think>") {
        let after_start = &raw[start + "<think>".len()..];
        if let Some(end_rel) = after_start.find("</think>") {
            let thinking = after_start[..end_rel].trim().to_string();
            let before = raw[..start].trim_end();
            let after = after_start[end_rel + "</think>".len()..].trim_start();
            let cleaned = if before.is_empty() {
                after.to_string()
            } else if after.is_empty() {
                before.to_string()
            } else {
                format!("{before}\n\n{after}")
            };
            let opt = if thinking.is_empty() { None } else { Some(thinking) };
            return (opt, cleaned);
        }
    }
    (None, raw.to_string())
}

fn filter_and_renumber_used_citations(
    answer: &str,
    candidates: &[ChatCitation],
) -> (String, Vec<ChatCitation>) {
    if candidates.is_empty() {
        return (answer.to_string(), Vec::new());
    }
    // Scan [N] markers in order of appearance
    let mut used_indices: Vec<usize> = Vec::new();
    let bytes = answer.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 && j < bytes.len() && bytes[j] == b']' {
                if let Ok(num) = answer[i + 1..j].parse::<usize>() {
                    if num >= 1 && num <= candidates.len() && !used_indices.contains(&(num - 1)) {
                        used_indices.push(num - 1);
                    }
                }
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }

    if used_indices.is_empty() {
        return (answer.to_string(), Vec::new());
    }

    let mut renumbered_citations = Vec::with_capacity(used_indices.len());
    let mut updated_answer = answer.to_string();
    // Replace via temporary placeholders to avoid collisions during renumbering
    for (new_idx, &old_idx) in used_indices.iter().enumerate() {
        let old_marker = format!("[{}]", old_idx + 1);
        let temp_marker = format!("__NOTELET_CITE_{}__", new_idx + 1);
        updated_answer = updated_answer.replace(&old_marker, &temp_marker);
        renumbered_citations.push(candidates[old_idx].clone());
    }
    for new_idx in 0..used_indices.len() {
        let temp_marker = format!("__NOTELET_CITE_{}__", new_idx + 1);
        let final_marker = format!("[{}]", new_idx + 1);
        updated_answer = updated_answer.replace(&temp_marker, &final_marker);
    }

    (updated_answer, renumbered_citations)
}

pub async fn chat_with_notes_and_actions(
    settings: &AppSettings,
    notes: &[Note],
    folders: &[Folder],
    question: &str,
) -> Result<(ChatAnswer, Vec<ChatActionSpec>), String> {
    let empty_unhydrated = HashSet::new();
    chat_with_notes_and_actions_with_hydration(settings, notes, folders, question, &empty_unhydrated)
        .await
}

pub async fn chat_with_notes_and_actions_with_hydration(
    settings: &AppSettings,
    notes: &[Note],
    folders: &[Folder],
    question: &str,
    unhydrated_ids: &HashSet<String>,
) -> Result<(ChatAnswer, Vec<ChatActionSpec>), String> {
    chat_with_notes_and_actions_with_config_and_hydration(
        settings,
        notes,
        folders,
        question,
        &LlmEndpoints::default(),
        None,
        unhydrated_ids,
    )
    .await
}

#[cfg(test)]
async fn chat_with_notes_and_actions_with_config(
    settings: &AppSettings,
    notes: &[Note],
    folders: &[Folder],
    question: &str,
    endpoints: &LlmEndpoints,
    key_override: Option<&str>,
) -> Result<(ChatAnswer, Vec<ChatActionSpec>), String> {
    let empty_unhydrated = HashSet::new();
    chat_with_notes_and_actions_with_config_and_hydration(
        settings,
        notes,
        folders,
        question,
        endpoints,
        key_override,
        &empty_unhydrated,
    )
    .await
}

async fn chat_with_notes_and_actions_with_config_and_hydration(
    settings: &AppSettings,
    notes: &[Note],
    folders: &[Folder],
    question: &str,
    endpoints: &LlmEndpoints,
    key_override: Option<&str>,
    unhydrated_ids: &HashSet<String>,
) -> Result<(ChatAnswer, Vec<ChatActionSpec>), String> {
    let trivial_query = is_greeting_or_trivial_query(question);
    let prompts = build_chat_prompts(notes, folders, question, unhydrated_ids);
    let citations = prompts.citations;

    if !is_llm_provider_configured(settings) {
        let specs = infer_local_chat_actions(notes, folders, question);
        if !specs.is_empty() {
            return Ok((
                ChatAnswer {
                    answer: "ご指示の内容を変更案として提示します。内容を確認して「承認」してください。".to_string(),
                    citations: Vec::new(),
                    actions: Vec::new(),
                    proposed_actions: Vec::new(),
                    thinking: Some("ユーザーの編集指示を解析し、承認待ちの変更案を作成しました。".to_string()),
                },
                specs,
            ));
        }
        if trivial_query {
            return Ok((
                ChatAnswer {
                    answer: "こんにちは！ノートの内容に関する質問や、タイトル・カテゴリ・タグの編集などをお気軽にご指示ください。".to_string(),
                    citations: Vec::new(),
                    actions: Vec::new(),
                    proposed_actions: Vec::new(),
                    thinking: Some("挨拶・短文のため引用検索はスキップしました。".to_string()),
                },
                Vec::new(),
            ));
        }
        let answer = build_local_fallback_answer(notes, question, &citations, None);
        let (final_answer, used_citations) = filter_and_renumber_used_citations(&answer, &citations);
        return Ok((
            ChatAnswer {
                answer: final_answer,
                citations: used_citations,
                actions: Vec::new(),
                proposed_actions: Vec::new(),
                thinking: Some(format!("ローカル検索を実行し、{}件の関連箇所を確認しました。", citations.len())),
            },
            specs,
        ));
    }

    let raw_answer = call_llm_with_config(
        settings,
        &prompts.system,
        &prompts.user,
        endpoints,
        key_override,
        Some(8192),
    )
    .await?;
    if raw_answer.trim().is_empty() {
        return Err(
            "LLM から空の応答が返されました。モデル設定やプロバイダーの応答制限を確認してください。"
                .to_string(),
        );
    }
    let (thinking, without_think) = extract_thinking_and_clean(&raw_answer);
    let (clean_answer, specs) = extract_actions_and_clean_answer(&without_think);
    let clean_answer = if clean_answer.trim().is_empty() {
        if !specs.is_empty() {
            "ご指示の内容を変更案として提示します。内容を確認して承認してください。".to_string()
        } else {
            return Err(
                "LLM から回答本文が返されませんでした。モデル設定を確認して再試行してください。"
                    .to_string(),
            );
        }
    } else {
        clean_answer
    };
    let annotated = if !trivial_query && specs.is_empty() && !citations.is_empty() {
        ensure_inline_citation_markers(&clean_answer, &citations)
    } else {
        clean_answer
    };
    let (final_answer, used_citations) = filter_and_renumber_used_citations(&annotated, &citations);
    Ok((
        ChatAnswer {
            answer: final_answer,
            citations: used_citations,
            actions: Vec::new(),
            proposed_actions: Vec::new(),
            thinking,
        },
        specs,
    ))
}

#[allow(dead_code)]
pub async fn chat_with_notes(
    settings: &AppSettings,
    notes: &[Note],
    question: &str,
) -> Result<ChatAnswer, String> {
    let (ans, _) = chat_with_notes_and_actions(settings, notes, &[], question).await?;
    Ok(ans)
}

pub async fn test_llm_connection(settings: &AppSettings) -> Result<String, String> {
    if !is_llm_provider_configured(settings) {
        return Err("LLMプロバイダーが「利用しない」に設定されています。".to_string());
    }
    let reply = call_llm(
        settings,
        "Reply with OK only.",
        "ping",
    )
    .await?;
    let preview: String = reply.trim().chars().take(40).collect();
    Ok(format!("LLM ({}) への接続に成功しました: {preview}", settings.llm_provider))
}

pub async fn list_available_models(settings: &AppSettings) -> Result<Vec<String>, String> {
    list_available_models_with_key(settings, None).await
}

async fn list_available_models_with_key(
    settings: &AppSettings,
    key_override: Option<&str>,
) -> Result<Vec<String>, String> {
    if !is_llm_provider_configured(settings) {
        return Ok(Vec::new());
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(25))
        .gzip(true)
        .build()
        .map_err(|e| format_reqwest_error_sanitized("HTTPクライアント初期化失敗", &e))?;
    match settings.llm_provider.as_str() {
        "openai" => {
            let key = match key_override {
                Some(k) if !clean_bearer_key(k).is_empty() => clean_bearer_key(k),
                Some(_) => return Err("OpenAI APIキーが未設定です。".to_string()),
                None => match secrets::get_secret("llm_openai_api_key")? {
                    Some(k) => Some(k),
                    None => secrets::get_secret("openai_api_key")?,
                }
                .ok_or_else(|| "OpenAI APIキーが未設定です。".to_string())?,
            };
            let base = settings.llm_endpoint.trim();
            let url = if base.is_empty() {
                "https://api.openai.com/v1/models".to_string()
            } else {
                let parsed = crate::net_security::validate_http_url(base, "OpenAI API")?;
                format!("{}/models", parsed.as_str().trim_end_matches('/'))
            };
            let resp = client
                .get(url)
                .header(reqwest::header::ACCEPT, "application/json")
                .bearer_auth(key.trim())
                .send()
                .await
                .map_err(|e| format_reqwest_error_sanitized("OpenAI モデル一覧通信エラー", &e))?;
            let v = read_json_response(resp, "OpenAI API").await?;
            let mut models: Vec<String> = v["data"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| m["id"].as_str().map(str::to_string))
                        .filter(|id| id.contains("gpt") || id.contains("o1") || id.contains("o3"))
                        .collect()
                })
                .unwrap_or_default();
            models.sort();
            models.dedup();
            Ok(models)
        }
        "openai_compatible" | "ollama" => {
            let raw_ep = settings.llm_endpoint.trim();
            if settings.llm_provider == "ollama" {
                let endpoint = if raw_ep.is_empty() {
                    "http://localhost:11434".to_string()
                } else {
                    let parsed = crate::net_security::validate_http_url(raw_ep, "Ollama")?;
                    parsed
                        .as_str()
                        .trim_end_matches('/')
                        .trim_end_matches("/v1")
                        .to_string()
                };
                let resp = client
                    .get(format!("{endpoint}/api/tags"))
                    .header(reqwest::header::ACCEPT, "application/json")
                    .send()
                    .await
                    .map_err(|e| format_reqwest_error_sanitized("Ollama モデル一覧通信エラー", &e))?;
                let v = read_json_response(resp, "Ollama").await?;
                let mut models: Vec<String> = v["models"]
                    .as_array()
                    .map(|arr| arr.iter().filter_map(|m| m["name"].as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                models.sort();
                Ok(models)
            } else {
                let parsed = crate::net_security::validate_http_url(raw_ep, "OpenAI 互換 API")?;
                let url = format!("{}/models", parsed.as_str().trim_end_matches('/'));
                let key = match key_override {
                    Some(k) => clean_bearer_key(k),
                    None => secrets::get_secret("llm_openai_compatible_api_key")?.unwrap_or_default(),
                };
                let mut req = client
                    .get(url)
                    .header(reqwest::header::ACCEPT, "application/json");
                if !key.trim().is_empty() {
                    req = req.bearer_auth(key.trim());
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| format_reqwest_error_sanitized("OpenAI 互換モデル一覧通信エラー", &e))?;
                let v = read_json_response(resp, "OpenAI 互換 API").await?;
                let mut models: Vec<String> = v["data"]
                    .as_array()
                    .map(|arr| arr.iter().filter_map(|m| m["id"].as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                models.sort();
                models.dedup();
                Ok(models)
            }
        }
        "gemini" => Ok(vec![
            "gemini-3.8-flash".into(),
            "gemini-3.5-flash-lite".into(),
            "gemini-2.5-flash".into(),
            "gemini-2.5-pro".into(),
        ]),
        "anthropic" => Ok(vec![
            "claude-sonnet-5-5".into(),
            "claude-haiku-5-5".into(),
            "claude-opus-5-5".into(),
        ]),
        _ => Ok(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AsrProviderKind, SyncState};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct MockLlmServer {
        addr: std::net::SocketAddr,
        requests: Arc<Mutex<Vec<String>>>,
        handle: tokio::task::JoinHandle<()>,
    }

    impl MockLlmServer {
        async fn spawn(status: u16, body: String) -> Self {
            Self::spawn_raw(status, "application/json", None, body.into_bytes()).await
        }

        async fn spawn_raw(
            status: u16,
            content_type: &str,
            content_encoding: Option<&str>,
            body: Vec<u8>,
        ) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let reqs_clone = Arc::clone(&requests);
            let ct = content_type.to_string();
            let ce = content_encoding.map(str::to_string);
            let handle = tokio::spawn(async move {
                while let Ok((mut socket, _)) = listener.accept().await {
                    let mut buf = vec![0u8; 16384];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let raw_req = String::from_utf8_lossy(&buf[..n]).to_string();
                    reqs_clone.lock().unwrap().push(raw_req);
                    let reason = match status {
                        200 => "OK",
                        401 => "Unauthorized",
                        429 => "Too Many Requests",
                        _ => "Internal Server Error",
                    };
                    let encoding_header = ce
                        .as_deref()
                        .map(|v| format!("Content-Encoding: {v}\r\n"))
                        .unwrap_or_default();
                    let header = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: {ct}\r\n{encoding_header}Content-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len(),
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                    let _ = socket.shutdown().await;
                }
            });
            Self {
                addr,
                requests,
                handle,
            }
        }

        fn stop(self) {
            self.handle.abort();
        }
    }

    fn cloud_only_settings(provider: &str, model: &str, endpoint: &str) -> AppSettings {
        let mut s = AppSettings {
            allow_cloud_asr: true,
            active_asr_provider: AsrProviderKind::CloudOpenAi,
            active_asr_model_id: "openai-whisper-1".to_string(),
            ..Default::default()
        };
        s.whisper_cli_path.clear();
        s.parakeet_cli_path.clear();
        s.llm_provider = provider.to_string();
        s.llm_model = model.to_string();
        s.llm_endpoint = endpoint.to_string();
        s
    }

    fn sample_note() -> Note {
        Note {
            id: "note-cloud-1".to_string(),
            title: "クラウド会議".to_string(),
            created_at: "2026-11-30T00:00:00Z".to_string(),
            updated_at: "2026-11-30T00:00:00Z".to_string(),
            duration_sec: 12,
            folder_id: "personal".to_string(),
            tags: Vec::new(),
            participants: Vec::new(),
            manual_notes: String::new(),
            segments: vec![TranscriptSegment {
                id: "seg-1".to_string(),
                start_ms: 0,
                end_ms: 3000,
                speaker: "話者1".to_string(),
                text: "来週水曜日にリリース判断を行うことになりました。".to_string(),
            }],
            summary: String::new(),
            decisions: Vec::new(),
            action_items: Vec::new(),
            follow_up_draft: String::new(),
            asr_model_id: "openai-whisper-1".to_string(),
            asr_provider_label: "OpenAI Whisper API".to_string(),
            language: "ja".to_string(),
            diarization_supported: false,
            sync: SyncState::default(),
            audio_path: None,
            audio_encrypted: false,
            storage_mode: "local".to_string(),
            pinned: false,
            summary_history: Vec::new(),
            transcribe_pending: false,
            remote_recording: None,
            imported_notion_page_id: None,
        }
    }

    #[tokio::test]
    async fn cloud_only_openai_compatible_summarize_succeeds_and_parses_json() {
        let payload = json!({
            "choices": [{
                "message": {
                    "content": "{\"summary\":\"## 概要\\nリリース判断日程を合意。\",\"decisions\":[\"来週水曜日にリリース判断\"],\"action_items\":[{\"text\":\"リリースチェックリスト作成\",\"assignee\":\"田中\"}]}"
                }
            }]
        })
        .to_string();
        let mock = MockLlmServer::spawn(200, payload).await;
        let settings = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{}/v1", mock.addr),
        );
        let note = sample_note();

        let res = summarize_note_with_config(
            &settings,
            &note,
            Some("standard"),
            &LlmEndpoints::default(),
            Some("mock-api-key"),
        )
        .await;

        let reqs = mock.requests.lock().unwrap().clone();
        mock.stop();

        let (summary, decisions, actions) = res.expect("expected summary to succeed");
        assert!(summary.contains("リリース判断日程を合意"));
        assert_eq!(decisions, vec!["来週水曜日にリリース判断"]);
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].text, "リリースチェックリスト作成");
        assert_eq!(actions[0].assignee, "田中");
        assert!(reqs[0].starts_with("POST /v1/chat/completions HTTP/1.1"));
        assert!(reqs[0].to_ascii_lowercase().contains("authorization: bearer mock-api-key"));
    }

    #[tokio::test]
    async fn cloud_only_openai_summarize_handles_fenced_json_and_array_content() {
        let payload = json!({
            "choices": [{
                "message": {
                    "content": [
                        {
                            "type": "text",
                            "text": "結果は以下の通りです。\n```json\n{\"summary\":\"## 概要\\n配列形式の要約\",\"decisions\":[\"合意A\"],\"action_items\":[]}\n```"
                        }
                    ]
                }
            }]
        })
        .to_string();
        let mock = MockLlmServer::spawn(200, payload).await;
        let settings = cloud_only_settings("openai", "gpt-4o-mini", "");
        let endpoints = LlmEndpoints {
            openai: format!("http://{}/v1/chat/completions", mock.addr),
            ..LlmEndpoints::default()
        };

        let res = summarize_note_with_config(
            &settings,
            &sample_note(),
            None,
            &endpoints,
            Some("mock-openai-key"),
        )
        .await;
        mock.stop();

        let (summary, decisions, _) = res.expect("expected fenced JSON in array content to parse");
        assert_eq!(summary, "## 概要\n配列形式の要約");
        assert_eq!(decisions, vec!["合意A"]);
    }

    #[tokio::test]
    async fn cloud_only_gemini_sends_key_in_header_and_sanitizes_errors() {
        let mock = MockLlmServer::spawn(
            401,
            "{\"error\":\"invalid key=AIzaFakeSecretKey1234567890\"}".to_string(),
        )
        .await;
        let settings = cloud_only_settings("gemini", "gemini-2.5-flash", "");
        let endpoints = LlmEndpoints {
            gemini_base: format!("http://{}/v1beta/models", mock.addr),
            ..LlmEndpoints::default()
        };

        let err = summarize_note_with_config(
            &settings,
            &sample_note(),
            None,
            &endpoints,
            Some("AIzaFakeSecretKey1234567890"),
        )
        .await
        .expect_err("expected 401 error");

        let reqs = mock.requests.lock().unwrap().clone();
        mock.stop();

        assert!(reqs[0].starts_with("POST /v1beta/models/gemini-2.5-flash:generateContent HTTP/1.1"));
        assert!(!reqs[0].contains("?key="), "API key must not be sent in query string");
        assert!(reqs[0]
            .to_ascii_lowercase()
            .contains("x-goog-api-key: aizafakesecretkey1234567890"));
        assert!(err.contains("Gemini API エラー (401"));
        assert!(!err.contains("AIzaFakeSecretKey1234567890"));
        assert!(err.contains("[REDACTED]"));
    }

    #[tokio::test]
    async fn summarize_rejects_empty_llm_response_and_empty_summary_json() {
        let mock_empty = MockLlmServer::spawn(
            200,
            json!({ "choices": [{ "message": { "content": "" } }] }).to_string(),
        )
        .await;
        let settings_empty = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{}/v1", mock_empty.addr),
        );
        let err_empty = summarize_note_with_config(
            &settings_empty,
            &sample_note(),
            None,
            &LlmEndpoints::default(),
            Some("mock-key"),
        )
        .await
        .expect_err("empty content should error");
        mock_empty.stop();
        assert!(err_empty.contains("空の応答"));

        let mock_empty_field = MockLlmServer::spawn(
            200,
            json!({
                "choices": [{
                    "message": { "content": "{\"summary\":\"\",\"decisions\":[],\"action_items\":[]}" }
                }]
            })
            .to_string(),
        )
        .await;
        let settings_empty_field = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{}/v1", mock_empty_field.addr),
        );
        let err_empty_field = summarize_note_with_config(
            &settings_empty_field,
            &sample_note(),
            None,
            &LlmEndpoints::default(),
            Some("mock-key"),
        )
        .await
        .expect_err("empty summary json field should error");
        mock_empty_field.stop();
        assert!(err_empty_field.contains("要約本文が含まれていません"));
    }

    #[tokio::test]
    async fn summarize_returns_error_when_llm_provider_is_none() {
        let settings = cloud_only_settings("none", "", "");
        let err = summarize_note_with_config(
            &settings,
            &sample_note(),
            None,
            &LlmEndpoints::default(),
            None,
        )
        .await
        .expect_err("provider=none should fail");
        assert!(err.contains("LLMが未設定"));
    }

    #[tokio::test]
    async fn summarize_propagates_http_error_without_leaking_bearer_secret() {
        let mock = MockLlmServer::spawn(
            500,
            "upstream failed for Bearer sk-secret-token-999999999".to_string(),
        )
        .await;
        let settings = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{}/v1", mock.addr),
        );
        let err = summarize_note_with_config(
            &settings,
            &sample_note(),
            None,
            &LlmEndpoints::default(),
            Some("sk-secret-token-999999999"),
        )
        .await
        .expect_err("500 should error");
        mock.stop();
        assert!(err.contains("500"));
        assert!(!err.contains("sk-secret-token-999999999"));
        assert!(err.contains("[REDACTED]"));
    }

    #[tokio::test]
    async fn cloud_only_chat_returns_answer_thinking_and_citations() {
        let payload = json!({
            "choices": [{
                "message": {
                    "content": "<think>クラウド会議ノートの発言を確認しました。</think>\n来週水曜日にリリース判断を行う予定です [1]。"
                }
            }]
        })
        .to_string();
        let mock = MockLlmServer::spawn(200, payload).await;
        let settings = cloud_only_settings("openai", "gpt-4o-mini", "");
        let endpoints = LlmEndpoints {
            openai: format!("http://{}/v1/chat/completions", mock.addr),
            ..LlmEndpoints::default()
        };
        let folders = vec![Folder {
            id: "personal".to_string(),
            name: "一般".to_string(),
            is_shared: false,
            permission: "owner".to_string(),
            updated_at: String::new(),
            remote_version: 0,
        }];

        let (ans, specs) = chat_with_notes_and_actions_with_config(
            &settings,
            &[sample_note()],
            &folders,
            "リリース判断はいつですか？",
            &endpoints,
            Some("mock-openai-key"),
        )
        .await
        .expect("cloud-only chat should succeed");
        mock.stop();

        assert!(ans.answer.contains("来週水曜日にリリース判断"));
        assert_eq!(
            ans.thinking.as_deref(),
            Some("クラウド会議ノートの発言を確認しました。")
        );
        assert_eq!(ans.citations.len(), 1);
        assert_eq!(ans.citations[0].note_id, "note-cloud-1");
        assert!(specs.is_empty());
    }

    #[tokio::test]
    async fn cloud_only_chat_resolves_mismatched_legacy_model_for_gemini() {
        let payload = json!({
            "candidates": [{
                "content": {
                    "parts": [{ "text": "Gemini クラウド回答: リリース判断は来週水曜日です [1]。" }]
                }
            }]
        })
        .to_string();
        let mock = MockLlmServer::spawn(200, payload).await;
        // 既定値 "gpt-4o-mini" のまま provider=gemini になったケースを再現
        let settings = cloud_only_settings("gemini", "gpt-4o-mini", "http://localhost:11434");
        let endpoints = LlmEndpoints {
            gemini_base: format!("http://{}/v1beta/models", mock.addr),
            ..LlmEndpoints::default()
        };

        let (ans, _) = chat_with_notes_and_actions_with_config(
            &settings,
            &[sample_note()],
            &[],
            "リリース判断はいつ？",
            &endpoints,
            Some("AIzaMockGeminiKey1234567890"),
        )
        .await
        .expect("gemini chat should auto-resolve mismatched default model");

        let reqs = mock.requests.lock().unwrap().clone();
        mock.stop();

        assert!(reqs[0].starts_with("POST /v1beta/models/gemini-3.8-flash:generateContent HTTP/1.1"));
        assert!(ans.answer.contains("Gemini クラウド回答"));
    }

    #[tokio::test]
    async fn cloud_only_chat_propagates_api_error_without_silent_local_fallback() {
        let mock = MockLlmServer::spawn(
            401,
            "{\"error\":\"Unauthorized Bearer sk-secret-chat-1234567890\"}".to_string(),
        )
        .await;
        let settings = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{}/v1", mock.addr),
        );

        let err = chat_with_notes_and_actions_with_config(
            &settings,
            &[sample_note()],
            &[],
            "内容を教えて",
            &LlmEndpoints::default(),
            Some("sk-secret-chat-1234567890"),
        )
        .await
        .expect_err("configured cloud LLM error must be returned, not swallowed");
        mock.stop();

        assert!(err.contains("401"));
        assert!(!err.contains("sk-secret-chat-1234567890"));
    }

    #[tokio::test]
    async fn cloud_only_chat_rejects_empty_and_think_only_responses() {
        let mock_empty = MockLlmServer::spawn(
            200,
            json!({ "choices": [{ "message": { "content": "   " } }] }).to_string(),
        )
        .await;
        let settings_empty = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{}/v1", mock_empty.addr),
        );
        let err_empty = chat_with_notes_and_actions_with_config(
            &settings_empty,
            &[sample_note()],
            &[],
            "要約して",
            &LlmEndpoints::default(),
            Some("mock-key"),
        )
        .await
        .expect_err("empty chat response should error");
        mock_empty.stop();
        assert!(err_empty.contains("空の応答"));

        let mock_think_only = MockLlmServer::spawn(
            200,
            json!({ "choices": [{ "message": { "content": "<think>考え中のみ</think>" } }] })
                .to_string(),
        )
        .await;
        let settings_think = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{}/v1", mock_think_only.addr),
        );
        let err_think = chat_with_notes_and_actions_with_config(
            &settings_think,
            &[sample_note()],
            &[],
            "要約して",
            &LlmEndpoints::default(),
            Some("mock-key"),
        )
        .await
        .expect_err("think-only chat response without answer should error");
        mock_think_only.stop();
        assert!(err_think.contains("回答本文が返されませんでした"));
    }

    #[tokio::test]
    async fn cloud_only_chat_times_out_cleanly_instead_of_hanging_forever() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let stall_handle = tokio::spawn(async move {
            if let Ok((_socket, _)) = listener.accept().await {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
        });

        let settings = cloud_only_settings("openai", "gpt-4o-mini", "");
        let endpoints = LlmEndpoints {
            openai: format!("http://{addr}/v1/chat/completions"),
            timeout_ms: 150,
            ..LlmEndpoints::default()
        };

        let err = chat_with_notes_and_actions_with_config(
            &settings,
            &[sample_note()],
            &[],
            "タイムアウト確認",
            &endpoints,
            Some("mock-key"),
        )
        .await
        .expect_err("stalled server should trigger timeout error");
        stall_handle.abort();

        assert!(err.contains("OpenAI 通信エラー"));
    }

    #[tokio::test]
    async fn chat_uses_local_search_only_when_provider_is_none() {
        let settings = cloud_only_settings("none", "", "");
        let (ans, _) = chat_with_notes_and_actions_with_config(
            &settings,
            &[sample_note()],
            &[],
            "リリース判断",
            &LlmEndpoints::default(),
            None,
        )
        .await
        .expect("provider=none should fall back to local search");

        assert!(ans.answer.contains("ローカル検索"));
        assert_eq!(ans.citations.len(), 1);
    }

    #[tokio::test]
    async fn llm_handles_empty_html_sse_and_malformed_200_responses_with_redaction() {
        // 1. Empty 200 body
        let mock_empty = MockLlmServer::spawn_raw(200, "application/json", None, Vec::new()).await;
        let s_empty = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{}/v1", mock_empty.addr),
        );
        let err_empty = call_llm_with_config(&s_empty, "sys", "usr", &LlmEndpoints::default(), Some("k"), None)
            .await
            .unwrap_err();
        mock_empty.stop();
        assert!(err_empty.contains("空の応答"));
        assert!(err_empty.contains("200"));
        assert!(err_empty.contains("application/json"));
        assert!(!err_empty.contains("error decoding response body"));

        // 2. HTML 200 body containing secret
        let mock_html = MockLlmServer::spawn_raw(
            200,
            "text/html; charset=utf-8",
            None,
            b"<html><body>Login required for Bearer sk-htmlsecret123456</body></html>".to_vec(),
        )
        .await;
        let s_html = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{}/v1", mock_html.addr),
        );
        let err_html = call_llm_with_config(&s_html, "sys", "usr", &LlmEndpoints::default(), Some("k"), None)
            .await
            .unwrap_err();
        mock_html.stop();
        assert!(err_html.contains("HTML"));
        assert!(err_html.contains("200"));
        assert!(!err_html.contains("sk-htmlsecret123456"));
        assert!(err_html.contains("[REDACTED]"));

        // 3. SSE 200 body (data: ...)
        let mock_sse = MockLlmServer::spawn_raw(
            200,
            "text/event-stream",
            None,
            b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n".to_vec(),
        )
        .await;
        let s_sse = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{}/v1", mock_sse.addr),
        );
        let err_sse = call_llm_with_config(&s_sse, "sys", "usr", &LlmEndpoints::default(), Some("k"), None)
            .await
            .unwrap_err();
        mock_sse.stop();
        assert!(err_sse.contains("SSE"));
        assert!(err_sse.contains("text/event-stream"));

        // 4. Truncated/malformed JSON containing secret
        let mock_bad_json = MockLlmServer::spawn_raw(
            200,
            "application/json",
            None,
            b"{\"choices\":[{\"message\":{\"content\":\"oops sk-badjsonsecret12345".to_vec(),
        )
        .await;
        let s_bad = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{}/v1", mock_bad_json.addr),
        );
        let err_bad = call_llm_with_config(&s_bad, "sys", "usr", &LlmEndpoints::default(), Some("k"), None)
            .await
            .unwrap_err();
        mock_bad_json.stop();
        assert!(err_bad.contains("応答解析失敗"));
        assert!(err_bad.contains("200"));
        assert!(!err_bad.contains("sk-badjsonsecret12345"));
        assert!(err_bad.contains("[REDACTED]"));
    }

    #[tokio::test]
    async fn llm_strips_openrouter_sse_comment_prefix_and_surfaces_200_error_object() {
        let prefixed = b": OPENROUTER PROCESSING\n\n: keepalive\n\n{\"choices\":[{\"message\":{\"content\":\"OK from OpenRouter\"}}]}".to_vec();
        let mock_ok = MockLlmServer::spawn_raw(200, "application/json", None, prefixed).await;
        let s_ok = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{}/v1", mock_ok.addr),
        );
        let text = call_llm_with_config(&s_ok, "sys", "usr", &LlmEndpoints::default(), Some("k"), None)
            .await
            .expect("OpenRouter keep-alive comment prefix should parse cleanly");
        mock_ok.stop();
        assert_eq!(text, "OK from OpenRouter");

        let mock_err = MockLlmServer::spawn(
            200,
            json!({ "error": { "message": "upstream overloaded" } }).to_string(),
        )
        .await;
        let s_err = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{}/v1", mock_err.addr),
        );
        let err = call_llm_with_config(&s_err, "sys", "usr", &LlmEndpoints::default(), Some("k"), None)
            .await
            .unwrap_err();
        mock_err.stop();
        assert!(err.contains("API エラー"));
        assert!(err.contains("upstream overloaded"));
        assert!(!err.contains("空の応答"));
    }

    #[tokio::test]
    async fn llm_reports_decode_source_chain_for_corrupted_gzip_body() {
        let mock = MockLlmServer::spawn_raw(
            200,
            "application/json",
            Some("gzip"),
            b"not-valid-gzip-bytes".to_vec(),
        )
        .await;
        let s = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{}/v1", mock.addr),
        );
        let err = call_llm_with_config(&s, "sys", "usr", &LlmEndpoints::default(), Some("k"), None)
            .await
            .unwrap_err();
        mock.stop();
        assert!(err.contains("decode"), "expected [decode] tag, got: {err}");
        assert!(err.contains("->"), "expected source chain, got: {err}");
        assert!(err.contains("200"));
    }

    #[tokio::test]
    async fn llm_sends_stream_false_and_accept_json_across_providers() {
        let openai_body = json!({ "choices": [{ "message": { "content": "hi" } }] }).to_string();
        let mock_compat = MockLlmServer::spawn(200, openai_body.clone()).await;
        let s_compat = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{}/v1", mock_compat.addr),
        );
        call_llm_with_config(&s_compat, "sys", "usr", &LlmEndpoints::default(), Some("k"), None)
            .await
            .unwrap();
        let compat_req = mock_compat.requests.lock().unwrap()[0].clone();
        mock_compat.stop();
        assert!(compat_req.contains("\"stream\":false"));
        assert!(compat_req.to_ascii_lowercase().contains("accept: application/json"));

        let mock_openai = MockLlmServer::spawn(200, openai_body).await;
        let s_openai = cloud_only_settings("openai", "gpt-4o-mini", "");
        let ep_openai = LlmEndpoints {
            openai: format!("http://{}/v1/chat/completions", mock_openai.addr),
            ..LlmEndpoints::default()
        };
        call_llm_with_config(&s_openai, "sys", "usr", &ep_openai, Some("k"), None)
            .await
            .unwrap();
        let openai_req = mock_openai.requests.lock().unwrap()[0].clone();
        mock_openai.stop();
        assert!(openai_req.contains("\"stream\":false"));
        assert!(openai_req.to_ascii_lowercase().contains("accept: application/json"));

        let mock_anthropic = MockLlmServer::spawn(
            200,
            json!({ "content": [{ "type": "text", "text": "hi" }] }).to_string(),
        )
        .await;
        let s_anthropic = cloud_only_settings("anthropic", "claude-sonnet-5-5", "");
        let ep_anthropic = LlmEndpoints {
            anthropic: format!("http://{}/v1/messages", mock_anthropic.addr),
            ..LlmEndpoints::default()
        };
        call_llm_with_config(&s_anthropic, "sys", "usr", &ep_anthropic, Some("k"), None)
            .await
            .unwrap();
        let anthropic_req = mock_anthropic.requests.lock().unwrap()[0].clone();
        mock_anthropic.stop();
        assert!(anthropic_req.contains("\"stream\":false"));
        assert!(anthropic_req.to_ascii_lowercase().contains("accept: application/json"));
    }

    #[tokio::test]
    async fn list_available_models_returns_http_error_on_non_json_401_and_500() {
        let mock_401 = MockLlmServer::spawn_raw(
            401,
            "text/html",
            None,
            b"<html>Unauthorized</html>".to_vec(),
        )
        .await;
        let s_compat = cloud_only_settings(
            "openai_compatible",
            "",
            &format!("http://{}/v1", mock_401.addr),
        );
        let err_401 = list_available_models_with_key(&s_compat, Some("bad-key"))
            .await
            .unwrap_err();
        mock_401.stop();
        assert!(err_401.contains("401"));
        assert!(!err_401.contains("error decoding response body"));

        let mock_500 = MockLlmServer::spawn_raw(
            500,
            "text/plain",
            None,
            b"internal failure key=AIzaModelListSecret12345".to_vec(),
        )
        .await;
        let s_openai = cloud_only_settings(
            "openai",
            "",
            &format!("http://{}/v1", mock_500.addr),
        );
        let err_500 = list_available_models_with_key(&s_openai, Some("bad-key"))
            .await
            .unwrap_err();
        mock_500.stop();
        assert!(err_500.contains("500"));
        assert!(!err_500.contains("AIzaModelListSecret12345"));
        assert!(err_500.contains("[REDACTED]"));
        assert!(!err_500.contains("error decoding response body"));

        let mock_ollama_500 = MockLlmServer::spawn_raw(
            500,
            "text/plain",
            None,
            b"ollama crashed".to_vec(),
        )
        .await;
        let s_ollama = cloud_only_settings(
            "ollama",
            "",
            &format!("http://{}", mock_ollama_500.addr),
        );
        let err_ollama = list_available_models_with_key(&s_ollama, None)
            .await
            .unwrap_err();
        mock_ollama_500.stop();
        assert!(err_ollama.contains("500"));
        assert!(err_ollama.contains("ollama crashed"));
        assert!(!err_ollama.contains("error decoding response body"));
    }

    fn make_numbered_note(idx: usize) -> Note {
        let day = (idx % 28) + 1;
        let month = if idx < 28 { 12 } else if idx < 56 { 11 } else { 10 };
        Note {
            id: format!("note-{idx:02}"),
            title: format!("会議ノート{idx:02}"),
            created_at: format!("2026-{month:02}-{day:02}T10:00:00Z"),
            updated_at: format!("2026-{month:02}-{day:02}T10:00:00Z"),
            duration_sec: 60,
            folder_id: "personal".to_string(),
            tags: Vec::new(),
            participants: Vec::new(),
            manual_notes: String::new(),
            segments: vec![TranscriptSegment {
                id: format!("seg-{idx:02}"),
                start_ms: 0,
                end_ms: 5000,
                speaker: "話者A".to_string(),
                text: format!("定例話題{idx:02}についての進捗確認。"),
            }],
            summary: format!("第{idx:02}回の要約内容です。"),
            decisions: Vec::new(),
            action_items: Vec::new(),
            follow_up_draft: String::new(),
            asr_model_id: String::new(),
            asr_provider_label: String::new(),
            language: "ja".to_string(),
            diarization_supported: false,
            sync: SyncState::default(),
            audio_path: None,
            audio_encrypted: false,
            storage_mode: "local".to_string(),
            pinned: false,
            summary_history: Vec::new(),
            transcribe_pending: false,
            remote_recording: None,
            imported_notion_page_id: None,
        }
    }

    #[test]
    fn is_bulk_instruction_matches_japanese_and_word_safe_english() {
        assert!(is_bulk_instruction("何件ノートがありますか？"));
        assert!(is_bulk_instruction("一覧を出してください"));
        assert!(is_bulk_instruction("件数を教えて"));
        assert!(is_bulk_instruction("リストで表示"));
        assert!(is_bulk_instruction("全部まとめて"));
        assert!(is_bulk_instruction("Show all notes"));
        assert!(is_bulk_instruction("all?"));
        assert!(is_bulk_instruction("count notes"));
        assert!(is_bulk_instruction("how many meetings?"));
        assert!(!is_bulk_instruction("call me later"));
        assert!(!is_bulk_instruction("small update"));
        assert!(!is_bulk_instruction("account settings"));
        assert!(!is_bulk_instruction("リリース日程はいつ？"));
    }

    #[test]
    fn build_chat_prompts_lists_all_66_notes_with_counts_and_indicators() {
        let notes: Vec<Note> = (0..66).map(make_numbered_note).collect();
        let folders = vec![Folder {
            id: "personal".to_string(),
            name: "一般".to_string(),
            is_shared: false,
            permission: "owner".to_string(),
            updated_at: String::new(),
            remote_version: 0,
        }];
        let prompts = build_chat_prompts(
            &notes,
            &folders,
            "何件ノートがありますか？",
            &HashSet::new(),
        );

        assert!(prompts
            .user
            .contains("対象ノート総数: 66件（本文展開: 16件 / 本文未展開: 50件 / クラウド未取得・取得失敗: 0件）"));
        assert!(prompts.system.contains("対象ノート総数"));
        assert!(prompts.system.contains("クラウド未取得/取得失敗"));
        for idx in 0..66 {
            let marker = format!("ref:note-{idx:02}");
            assert!(
                prompts.user.contains(&marker),
                "all_notes_index must include {marker}"
            );
        }
        assert!(prompts.user.contains("要約あり("));
        assert!(prompts.user.contains("文字起こしあり(1件)"));
    }

    #[test]
    fn build_chat_prompts_ranks_japanese_keyword_match_into_context_and_citations() {
        let mut notes: Vec<Note> = (0..66).map(make_numbered_note).collect();
        notes[40].created_at = "2026-01-01T00:00:00Z".to_string();
        notes[40].title = "技術検討メモ".to_string();
        notes[40].summary = "特に記載なし".to_string();
        notes[40].segments = vec![TranscriptSegment {
            id: "seg-special".to_string(),
            start_ms: 12000,
            end_ms: 18000,
            speaker: "田中".to_string(),
            text: "量子暗号ゲートウェイの導入時期を来月に決定しました。".to_string(),
        }];

        let ranked = rank_notes_for_question(&notes, "量子暗号ゲートウェイの導入時期はいつですか？");
        assert_eq!(ranked[0], 40);

        let prompts = build_chat_prompts(
            &notes,
            &[],
            "量子暗号ゲートウェイの導入時期はいつですか？",
            &HashSet::new(),
        );
        let ref_section = prompts
            .user
            .split("参照ノート（")
            .nth(1)
            .expect("reference notes section");
        assert!(ref_section.contains("ref:note-40"));
        assert!(
            prompts.citations.iter().any(|c| c.note_id == "note-40"),
            "expected Japanese match citation for note-40, got {:?}",
            prompts.citations
        );
    }

    #[test]
    fn build_chat_prompts_marks_unhydrated_notes_and_avoids_no_summary_label() {
        let mut note = make_numbered_note(0);
        note.storage_mode = "cloud_only".to_string();
        note.summary.clear();
        note.segments.clear();
        note.manual_notes.clear();

        let mut unhydrated = HashSet::new();
        unhydrated.insert(note.id.clone());

        let prompts = build_chat_prompts(&[note], &[], "会議の内容を教えて", &unhydrated);
        assert!(prompts
            .user
            .contains("対象ノート総数: 1件（本文展開: 0件 / 本文未展開: 0件 / クラウド未取得・取得失敗: 1件）"));
        assert!(prompts.user.contains("[クラウド未取得/取得失敗]"));
        assert!(prompts
            .user
            .contains("[クラウド未取得・取得失敗のため本文・要約・文字起こしを確認できません]"));
        assert!(!prompts.user.contains("要約なし"));
        assert!(!prompts.user.contains("文字起こしなし"));
    }

    #[test]
    fn build_chat_prompts_includes_extended_metadata_and_truncates_huge_transcript() {
        let mut note = make_numbered_note(0);
        note.tags = vec!["設計".to_string(), "重要".to_string()];
        note.participants = vec!["佐藤".to_string(), "鈴木".to_string()];
        note.decisions = vec!["API仕様を凍結する".to_string()];
        note.action_items = vec![ActionItem {
            id: "act-1".to_string(),
            text: "テスト計画を作成する".to_string(),
            assignee: "佐藤".to_string(),
            done: false,
        }];
        note.follow_up_draft = "お疲れ様です。本日の議事録を送付します。".to_string();
        note.segments = vec![TranscriptSegment {
            id: "seg-long".to_string(),
            start_ms: 0,
            end_ms: 1000,
            speaker: "佐藤".to_string(),
            text: "あ".repeat(10_000),
        }];

        let prompts = build_chat_prompts(&[note], &[], "決定事項とアクションを教えて", &HashSet::new());
        let ref_section = prompts
            .user
            .split("参照ノート（")
            .nth(1)
            .expect("reference notes section");
        assert!(ref_section.contains("作成日時: 2026-12-01T10:00:00Z"));
        assert!(ref_section.contains("[タグ] 設計, 重要"));
        assert!(ref_section.contains("[参加者] 佐藤, 鈴木"));
        assert!(ref_section.contains("API仕様を凍結する"));
        assert!(ref_section.contains("テスト計画を作成する（担当: 佐藤 / 未完了）"));
        assert!(ref_section.contains("[フォローアップ下書き] お疲れ様です。"));
        assert!(ref_section.contains("…（以下省略）"));
    }

    #[tokio::test]
    async fn openai_compatible_endpoint_validates_url_and_exact_loopback_host() {
        let client = build_llm_http_client(5_000).unwrap();
        for bad in [
            "ftp://example.com/v1",
            "https://user:pass@example.com/v1",
            "javascript:alert(1)",
        ] {
            let err = call_openai_compatible_endpoint(&client, bad, "gpt", "sys", "usr", Some("k"), None)
                .await
                .unwrap_err();
            assert!(!err.is_empty(), "expected validation error for {bad}");
        }
        // Spoofed localhost domain must NOT be treated as local loopback.
        let err = call_openai_compatible_endpoint(
            &client,
            "https://localhost.evil.example/v1",
            "gpt",
            "sys",
            "usr",
            Some(""),
            None,
        )
        .await
        .unwrap_err();
        assert!(err.contains("APIキー"), "expected API key error, got: {err}");
    }

    async fn read_full_http_request(socket: &mut tokio::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 8192];
        let mut header_end: Option<usize> = None;
        let mut content_length: usize = 0;

        loop {
            let n = socket.read(&mut tmp).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if header_end.is_none() {
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let end = pos + 4;
                    header_end = Some(end);
                    let headers = String::from_utf8_lossy(&buf[..pos]);
                    for line in headers.lines() {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                content_length = v.trim().parse::<usize>().unwrap_or(0);
                            }
                        }
                    }
                }
            }
            if let Some(end) = header_end {
                if buf.len() >= end + content_length {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&buf).to_string()
    }

    #[test]
    fn default_llm_timeout_is_300_seconds() {
        assert_eq!(DEFAULT_LLM_TIMEOUT_MS, 300_000);
        assert_eq!(LlmEndpoints::default().timeout_ms, 300_000);
    }

    #[tokio::test]
    async fn long_prompt_streams_sse_with_keepalive_split_utf8_and_done() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let reqs_clone = Arc::clone(&requests);

        let handle = tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let raw_req = read_full_http_request(&mut socket).await;
                reqs_clone.lock().unwrap().push(raw_req);

                let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nConnection: close\r\n\r\n";
                let _ = socket.write_all(headers.as_bytes()).await;
                let _ = socket.write_all(b": keep-alive\n\n").await;

                // Split a multi-byte Japanese UTF-8 character across two TCP writes.
                let chunk1 = "data: {\"choices\":[{\"delta\":{\"content\":\"こんにち\"}}]}\n\n".as_bytes();
                let split_at = chunk1.windows(3).position(|w| w == "に".as_bytes()).unwrap() + 1;
                let _ = socket.write_all(&chunk1[..split_at]).await;
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                let _ = socket.write_all(&chunk1[split_at..]).await;

                let chunk2 = "data: {\"choices\":[{\"delta\":{\"content\":[{\"type\":\"text\",\"text\":\"は世界\"}]}}]}\n\n";
                let _ = socket.write_all(chunk2.as_bytes()).await;
                let _ = socket.write_all(b"data: [DONE]\n\n").await;
                let _ = socket.shutdown().await;
            }
        });

        let long_user = "あ".repeat(LONG_PROMPT_STREAM_THRESHOLD_CHARS);
        let settings = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{addr}/v1"),
        );
        let result = call_llm_with_config(
            &settings,
            "sys",
            &long_user,
            &LlmEndpoints::default(),
            Some("mock-key"),
            Some(512),
        )
        .await
        .expect("long prompt SSE stream should succeed");

        let reqs = requests.lock().unwrap().clone();
        handle.abort();

        assert_eq!(result, "こんにちは世界");
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].contains("\"stream\":true"));
        assert!(reqs[0].contains("\"max_tokens\":512"));
        assert!(reqs[0]
            .to_ascii_lowercase()
            .contains("accept: text/event-stream, application/json"));
    }

    #[tokio::test]
    async fn long_prompt_accepts_plain_json_response_when_server_ignores_stream_flag() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let _ = read_full_http_request(&mut socket).await;
                let body = json!({
                    "choices": [{ "message": { "content": "通常JSONで返答" } }]
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });

        let long_user = "長".repeat(LONG_PROMPT_STREAM_THRESHOLD_CHARS);
        let settings = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{addr}/v1"),
        );
        let text = call_llm_with_config(
            &settings,
            "sys",
            &long_user,
            &LlmEndpoints::default(),
            Some("mock-key"),
            None,
        )
        .await
        .expect("JSON response to stream:true request should parse transparently");
        handle.abort();
        assert_eq!(text, "通常JSONで返答");
    }

    #[tokio::test]
    async fn long_prompt_sse_error_is_sanitized_and_reasoning_only_is_rejected() {
        // 1. SSE error object containing secret
        let listener_err = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_err = listener_err.local_addr().unwrap();
        let handle_err = tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener_err.accept().await {
                let _ = read_full_http_request(&mut socket).await;
                let body = "data: {\"error\":{\"message\":\"rate limit Bearer sk-sse-secret-1234567890\"}}\n\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });

        let long_user = "え".repeat(LONG_PROMPT_STREAM_THRESHOLD_CHARS);
        let s_err = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{addr_err}/v1"),
        );
        let err = call_llm_with_config(&s_err, "sys", &long_user, &LlmEndpoints::default(), Some("k"), None)
            .await
            .expect_err("SSE error event should return Err");
        handle_err.abort();
        assert!(err.contains("SSE"));
        assert!(!err.contains("sk-sse-secret-1234567890"));
        assert!(err.contains("[REDACTED]"));

        // 2. Reasoning-only SSE response (no final content)
        let listener_r = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_r = listener_r.local_addr().unwrap();
        let handle_r = tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener_r.accept().await {
                let _ = read_full_http_request(&mut socket).await;
                let body = concat!(
                    "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"思考中...\"}}]}\n\n",
                    "data: [DONE]\n\n"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });

        let s_r = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{addr_r}/v1"),
        );
        let err_r = call_llm_with_config(&s_r, "sys", &long_user, &LlmEndpoints::default(), Some("k"), None)
            .await
            .expect_err("reasoning-only SSE should return Err");
        handle_r.abort();
        assert!(err_r.contains("推論内容のみ"));
        assert!(!err_r.contains("思考中"));
    }

    #[tokio::test]
    async fn long_prompt_falls_back_once_on_400_unsupported_stream_and_does_not_retry_401() {
        // 1. 400 mentioning stream -> retry once with stream:false
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let reqs_clone = Arc::clone(&requests);
        let handle = tokio::spawn(async move {
            for idx in 0..2 {
                if let Ok((mut socket, _)) = listener.accept().await {
                    let raw_req = read_full_http_request(&mut socket).await;
                    reqs_clone.lock().unwrap().push(raw_req);
                    let resp = if idx == 0 {
                        let body = "{\"error\":{\"message\":\"Unsupported parameter: stream\"}}";
                        format!(
                            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    } else {
                        let body = json!({
                            "choices": [{ "message": { "content": "フォールバック成功" } }]
                        })
                        .to_string();
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    };
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.shutdown().await;
                }
            }
        });

        let long_user = "ふ".repeat(LONG_PROMPT_STREAM_THRESHOLD_CHARS);
        let settings = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{addr}/v1"),
        );
        let out = call_llm_with_config(
            &settings,
            "sys",
            &long_user,
            &LlmEndpoints::default(),
            Some("mock-key"),
            None,
        )
        .await
        .expect("400 stream unsupported should fall back to stream:false");
        let reqs = requests.lock().unwrap().clone();
        handle.abort();

        assert_eq!(out, "フォールバック成功");
        assert_eq!(reqs.len(), 2);
        assert!(reqs[0].contains("\"stream\":true"));
        assert!(reqs[1].contains("\"stream\":false"));
        assert!(reqs[1].to_ascii_lowercase().contains("accept: application/json"));

        // 2. 401 must NOT retry
        let listener_401 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_401 = listener_401.local_addr().unwrap();
        let reqs_401 = Arc::new(Mutex::new(0usize));
        let reqs_401_clone = Arc::clone(&reqs_401);
        let handle_401 = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener_401.accept().await {
                let _ = read_full_http_request(&mut socket).await;
                *reqs_401_clone.lock().unwrap() += 1;
                let body = "{\"error\":\"unauthorized\"}";
                let resp = format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        let s_401 = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{addr_401}/v1"),
        );
        let err_401 = call_llm_with_config(
            &s_401,
            "sys",
            &long_user,
            &LlmEndpoints::default(),
            Some("bad-key"),
            None,
        )
        .await
        .expect_err("401 should fail immediately");
        handle_401.abort();
        assert!(err_401.contains("401"));
        assert_eq!(*reqs_401.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn sse_stream_enforces_idle_timeout_with_japanese_hint() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let _ = read_full_http_request(&mut socket).await;
                let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                let _ = socket.write_all(headers.as_bytes()).await;
                let _ = socket
                    .write_all("data: {\"choices\":[{\"delta\":{\"content\":\"途中\"}}]}\n\n".as_bytes())
                    .await;
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
        });

        let client = build_llm_http_client(5_000).unwrap();
        let err = call_openai_compatible_endpoint_with_opts(
            &client,
            &format!("http://{addr}/v1"),
            "gpt-4o-mini",
            "sys",
            "usr",
            Some("mock-key"),
            None,
            5_000,
            1, // force streaming
            120,
        )
        .await
        .expect_err("stalled SSE stream should hit idle timeout");
        handle.abort();

        assert!(err.contains("[timeout"));
        assert!(err.contains("タイムアウトしました"));
        assert!(err.contains("アイドル上限"));
    }

    #[test]
    fn timeout_error_formatting_preserves_tag_url_hint_and_redacts_secrets() {
        let raw = "OpenAI 互換 API 通信エラー (https://api.example.com/v1/chat/completions?key=AIzaSecretTimeoutKey12345) [timeout, request]: error sending request for url (https://api.example.com/v1/chat/completions?key=AIzaSecretTimeoutKey12345) -> operation timed out";
        let formatted = format_llm_timeout_error(raw, 300_000);
        assert!(formatted.contains("[timeout, request]"));
        assert!(formatted.contains("https://api.example.com/v1/chat/completions"));
        assert!(formatted.contains("タイムアウトしました（上限 300 秒）"));
        assert!(!formatted.contains("AIzaSecretTimeoutKey12345"));
        assert!(formatted.contains("[REDACTED]"));
    }

    #[tokio::test]
    async fn summarize_note_uses_map_reduce_for_long_notes_and_labels_chunk_errors() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let reqs_clone = Arc::clone(&requests);
        let handle = tokio::spawn(async move {
            let mut idx = 0usize;
            while let Ok((mut socket, _)) = listener.accept().await {
                let raw_req = read_full_http_request(&mut socket).await;
                reqs_clone.lock().unwrap().push(raw_req);
                idx += 1;
                let content = if idx <= 2 {
                    format!("- パート{idx}の重要事項")
                } else {
                    "{\"summary\":\"## 概要\\n統合された長文要約です。\",\"decisions\":[\"統合決定\"],\"action_items\":[{\"text\":\"後続対応\",\"assignee\":\"山田\"}]}".to_string()
                };
                let body = json!({ "choices": [{ "message": { "content": content } }] }).to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });

        let mut note = sample_note();
        note.manual_notes = "重要な手入力メモ".to_string();
        note.segments = (0..10)
            .map(|i| TranscriptSegment {
                id: format!("seg-{i}"),
                start_ms: (i as u64) * 10_000,
                end_ms: (i as u64 + 1) * 10_000,
                speaker: "講師".to_string(),
                text: "講".repeat(2_800), // 10 * ~2,812 > 24,000 -> 2 chunks <= 16,000
            })
            .collect();

        let settings = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{addr}/v1"),
        );
        let (summary, decisions, actions) = summarize_note_with_config(
            &settings,
            &note,
            Some("lecture"),
            &LlmEndpoints::default(),
            Some("mock-key"),
        )
        .await
        .expect("map-reduce summary should succeed");
        let reqs = requests.lock().unwrap().clone();
        handle.abort();

        assert_eq!(reqs.len(), 3, "expected 2 map calls + 1 reduce call");
        assert!(reqs[0].contains("パート: 1/2"));
        assert!(reqs[1].contains("パート: 2/2"));
        assert!(reqs[2].contains("重要な手入力メモ"));
        assert!(reqs[2].contains("パート1の重要事項"));
        assert!(reqs[2].contains("パート2の重要事項"));
        assert!(summary.contains("統合された長文要約です"));
        assert_eq!(decisions, vec!["統合決定"]);
        assert_eq!(actions.len(), 1);

        // Verify chunk error includes part index (2/2)
        let listener_fail = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_fail = listener_fail.local_addr().unwrap();
        let handle_fail = tokio::spawn(async move {
            for idx in 1..=2 {
                if let Ok((mut socket, _)) = listener_fail.accept().await {
                    let _ = read_full_http_request(&mut socket).await;
                    let resp = if idx == 1 {
                        let body = json!({ "choices": [{ "message": { "content": "- part1 ok" } }] }).to_string();
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    } else {
                        let body = "upstream failed";
                        format!(
                            "HTTP/1.1 500 Internal Server Error\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    };
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.shutdown().await;
                }
            }
        });
        let s_fail = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{addr_fail}/v1"),
        );
        let err = summarize_note_with_config(
            &s_fail,
            &note,
            None,
            &LlmEndpoints::default(),
            Some("mock-key"),
        )
        .await
        .expect_err("failing chunk 2/2 should report error");
        handle_fail.abort();
        assert!(err.contains("2/2"), "expected chunk label 2/2 in: {err}");
    }

    #[test]
    fn build_live_assist_context_limits_size_and_keeps_latest_segments() {
        let mut note = sample_note();
        note.summary = "要".repeat(6_000);
        note.manual_notes = "メ".repeat(6_000);
        note.segments = (0..100)
            .map(|i| TranscriptSegment {
                id: format!("seg-{i}"),
                start_ms: (i as u64) * 1000,
                end_ms: (i as u64 + 1) * 1000,
                speaker: "話者".to_string(),
                text: format!("発言{i:03}: {}", "あ".repeat(200)),
            })
            .collect();

        let ctx = build_live_assist_context(&note, LIVE_ASSIST_MAX_CONTEXT_CHARS);
        assert!(
            ctx.chars().count() <= LIVE_ASSIST_MAX_CONTEXT_CHARS,
            "context length {} exceeded limit",
            ctx.chars().count()
        );
        assert!(ctx.contains("発言099"), "latest segment must be retained");
        assert!(!ctx.contains("発言000"), "oldest segment should be trimmed");
    }

    #[test]
    fn pool_idle_timeout_is_15_seconds() {
        assert_eq!(DEFAULT_LLM_POOL_IDLE_TIMEOUT_SECS, 15);
    }

    #[test]
    fn is_transient_llm_disconnect_message_classifies_disconnects_and_rejects_others() {
        let real_err = "OpenAI 互換 API 通信エラー (https://api.commandcode.ai/provider/v1/chat/completions) [request]: error sending request for url (https://api.commandcode.ai/provider/v1/chat/completions) -> client error (SendRequest) -> connection error -> peer closed connection without sending TLS close_notify: https://docs.rs/rustls/latest/rustls/manual/_03_howto/index.html#unexpected-eof";
        assert!(is_transient_llm_disconnect_message(real_err));
        assert!(is_transient_llm_disconnect_message("close_notify"));
        assert!(is_transient_llm_disconnect_message("unexpected-eof"));
        assert!(is_transient_llm_disconnect_message("unexpected eof"));
        assert!(is_transient_llm_disconnect_message("UnexpectedEof"));
        assert!(is_transient_llm_disconnect_message("connection reset by peer"));
        assert!(is_transient_llm_disconnect_message("broken pipe"));
        assert!(is_transient_llm_disconnect_message("incomplete message"));
        assert!(is_transient_llm_disconnect_message(
            "connection closed before message completed"
        ));
        assert!(is_transient_llm_disconnect_message(
            "end of file before message length reached"
        ));
        assert!(is_transient_llm_disconnect_message("client error (SendRequest)"));

        // Must reject timeouts, auth errors, empty responses, JSON parse errors, empty string
        assert!(!is_transient_llm_disconnect_message(
            "OpenAI 互換 API 通信エラー [timeout, request]: operation timed out"
        ));
        assert!(!is_transient_llm_disconnect_message(
            "OpenAI 互換 API — タイムアウトしました（上限 300 秒）"
        ));
        assert!(!is_transient_llm_disconnect_message(
            "unexpected eof after timeout"
        ));
        assert!(!is_transient_llm_disconnect_message(
            "OpenAI 互換 API エラー (401): Unauthorized"
        ));
        assert!(!is_transient_llm_disconnect_message(
            "OpenAI 互換 API から空の応答が返されました (HTTP 200 OK)"
        ));
        assert!(!is_transient_llm_disconnect_message(
            "OpenAI 互換 API 応答解析失敗 (HTTP 200 OK): expected value"
        ));
        assert!(!is_transient_llm_disconnect_message(""));

        let formatted = format_llm_disconnect_error(
            "OpenAI 互換 API 通信エラー (https://api.example.com/v1/chat/completions?key=AIzaSecretEofKey12345) [request]: SendRequest -> unexpected-eof",
        );
        assert!(formatted.contains("[request]"));
        assert!(formatted.contains("https://api.example.com/v1/chat/completions"));
        assert!(formatted.contains(format_llm_disconnect_hint()));
        assert!(!formatted.contains("AIzaSecretEofKey12345"));
        assert!(formatted.contains("[REDACTED]"));
        // Calling again must not double-append the hint
        assert_eq!(format_llm_disconnect_error(&formatted), formatted);
    }

    #[tokio::test]
    async fn openai_compatible_retries_short_json_on_immediate_eof_with_connection_close() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let reqs_clone = Arc::clone(&requests);
        let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accepted_clone = Arc::clone(&accepted);

        let handle = tokio::spawn(async move {
            for attempt in 0..2 {
                if let Ok((mut socket, _)) = listener.accept().await {
                    accepted_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if attempt == 0 {
                        // Drop immediately with empty EOF
                        drop(socket);
                        continue;
                    }
                    let raw_req = read_full_http_request(&mut socket).await;
                    reqs_clone.lock().unwrap().push(raw_req);
                    let body =
                        json!({ "choices": [{ "message": { "content": "再試行で成功" } }] })
                            .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.shutdown().await;
                }
            }
        });

        let settings = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{addr}/v1"),
        );
        let out = call_llm_with_config(
            &settings,
            "sys",
            "短文テスト",
            &LlmEndpoints::default(),
            Some("mock-key"),
            None,
        )
        .await
        .expect("short JSON should retry once on immediate EOF and succeed");

        let reqs = requests.lock().unwrap().clone();
        handle.abort();

        assert_eq!(out, "再試行で成功");
        assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(reqs.len(), 1);
        assert!(
            reqs[0].to_ascii_lowercase().contains("connection: close"),
            "retry request must include Connection: close, got:\n{}",
            reqs[0]
        );
    }

    #[tokio::test]
    async fn openai_compatible_retries_long_sse_on_immediate_eof_with_connection_close() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let reqs_clone = Arc::clone(&requests);
        let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accepted_clone = Arc::clone(&accepted);

        let handle = tokio::spawn(async move {
            for attempt in 0..2 {
                if let Ok((mut socket, _)) = listener.accept().await {
                    accepted_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if attempt == 0 {
                        drop(socket);
                        continue;
                    }
                    let raw_req = read_full_http_request(&mut socket).await;
                    reqs_clone.lock().unwrap().push(raw_req);
                    let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nConnection: close\r\n\r\n";
                    let _ = socket.write_all(headers.as_bytes()).await;
                    let _ = socket
                        .write_all(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"SSE再試行成功\"}}]}\n\n"
                                .as_bytes(),
                        )
                        .await;
                    let _ = socket.write_all(b"data: [DONE]\n\n").await;
                    let _ = socket.shutdown().await;
                }
            }
        });

        let long_user = "長".repeat(LONG_PROMPT_STREAM_THRESHOLD_CHARS);
        let settings = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{addr}/v1"),
        );
        let out = call_llm_with_config(
            &settings,
            "sys",
            &long_user,
            &LlmEndpoints::default(),
            Some("mock-key"),
            None,
        )
        .await
        .expect("long SSE should retry once on immediate EOF and succeed");

        let reqs = requests.lock().unwrap().clone();
        handle.abort();

        assert_eq!(out, "SSE再試行成功");
        assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].contains("\"stream\":true"));
        assert!(
            reqs[0].to_ascii_lowercase().contains("connection: close"),
            "SSE retry request must include Connection: close, got:\n{}",
            reqs[0]
        );
    }

    #[tokio::test]
    async fn openai_compatible_retries_chunked_body_incomplete_message_with_connection_close() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let reqs_clone = Arc::clone(&requests);
        let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accepted_clone = Arc::clone(&accepted);

        let handle = tokio::spawn(async move {
            for attempt in 0..2 {
                if let Ok((mut socket, _)) = listener.accept().await {
                    accepted_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let raw_req = read_full_http_request(&mut socket).await;
                    reqs_clone.lock().unwrap().push(raw_req);
                    if attempt == 0 {
                        // Send truncated chunked 200 OK body and drop socket
                        let partial = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n20\r\n{\"choices\":[{\"message\":";
                        let _ = socket.write_all(partial.as_bytes()).await;
                        let _ = socket.shutdown().await;
                        drop(socket);
                        continue;
                    }
                    let body =
                        json!({ "choices": [{ "message": { "content": "本文途中切断から復帰" } }] })
                            .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.shutdown().await;
                }
            }
        });

        let settings = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{addr}/v1"),
        );
        let out = call_llm_with_config(
            &settings,
            "sys",
            "短文",
            &LlmEndpoints::default(),
            Some("mock-key"),
            None,
        )
        .await
        .expect("incomplete chunked body should retry with Connection: close and succeed");

        let reqs = requests.lock().unwrap().clone();
        handle.abort();

        assert_eq!(out, "本文途中切断から復帰");
        assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(reqs.len(), 2);
        assert!(
            reqs[1].to_ascii_lowercase().contains("connection: close"),
            "body-read retry request must include Connection: close, got:\n{}",
            reqs[1]
        );
    }

    #[tokio::test]
    async fn openai_compatible_fails_with_hint_after_three_consecutive_eof_drops() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accepted_clone = Arc::clone(&accepted);

        let handle = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                accepted_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                drop(socket);
            }
        });

        let settings = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{addr}/v1"),
        );
        let err = call_llm_with_config(
            &settings,
            "sys",
            "連続切断",
            &LlmEndpoints::default(),
            Some("mock-key"),
            None,
        )
        .await
        .expect_err("3 consecutive EOF drops must fail");
        handle.abort();

        let expected_url = format!("http://{addr}/v1/chat/completions");
        assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 3);
        assert!(
            err.contains("[request]") || err.contains("[connect]"),
            "expected diagnostic tag in error: {err}"
        );
        assert!(
            err.contains(&expected_url),
            "expected URL {expected_url} in error: {err}"
        );
        assert!(
            err.contains(format_llm_disconnect_hint()),
            "expected Japanese disconnect hint in error: {err}"
        );
    }

    #[tokio::test]
    async fn openai_compatible_does_not_retry_timeout_401_or_500_with_disconnect_text() {
        // 1. Timeout must NOT retry (attempts == 1)
        let listener_to = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_to = listener_to.local_addr().unwrap();
        let accepted_to = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accepted_to_clone = Arc::clone(&accepted_to);
        let handle_to = tokio::spawn(async move {
            while let Ok((_socket, _)) = listener_to.accept().await {
                accepted_to_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
        });

        let s_to = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{addr_to}/v1"),
        );
        let ep_to = LlmEndpoints {
            timeout_ms: 150,
            ..LlmEndpoints::default()
        };
        let err_to = call_llm_with_config(&s_to, "sys", "usr", &ep_to, Some("mock-key"), None)
            .await
            .expect_err("timeout must error");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        handle_to.abort();

        assert_eq!(accepted_to.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(err_to.contains("[timeout"), "got: {err_to}");
        assert!(err_to.contains("タイムアウトしました"), "got: {err_to}");

        // 2. HTTP 401 must NOT retry (attempts == 1)
        let listener_401 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_401 = listener_401.local_addr().unwrap();
        let accepted_401 = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accepted_401_clone = Arc::clone(&accepted_401);
        let handle_401 = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener_401.accept().await {
                accepted_401_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = read_full_http_request(&mut socket).await;
                let body = "{\"error\":\"unauthorized\"}";
                let resp = format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        let s_401 = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{addr_401}/v1"),
        );
        let err_401 = call_llm_with_config(
            &s_401,
            "sys",
            "usr",
            &LlmEndpoints::default(),
            Some("bad-key"),
            None,
        )
        .await
        .expect_err("401 must error");
        handle_401.abort();

        assert_eq!(accepted_401.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(err_401.contains("401"), "got: {err_401}");

        // 3. HTTP 500 whose body mentions disconnect words must NOT retry (attempts == 1)
        let listener_500 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_500 = listener_500.local_addr().unwrap();
        let accepted_500 = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accepted_500_clone = Arc::clone(&accepted_500);
        let handle_500 = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener_500.accept().await {
                accepted_500_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = read_full_http_request(&mut socket).await;
                let body = "upstream connection reset without close_notify";
                let resp = format!(
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        let s_500 = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{addr_500}/v1"),
        );
        let err_500 = call_llm_with_config(
            &s_500,
            "sys",
            "usr",
            &LlmEndpoints::default(),
            Some("mock-key"),
            None,
        )
        .await
        .expect_err("500 must error");
        handle_500.abort();

        assert_eq!(accepted_500.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(err_500.contains("500"), "got: {err_500}");
    }
}

