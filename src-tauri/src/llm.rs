use crate::models::{
    ActionItem, AppSettings, ChatAnswer, ChatCitation, Folder, LiveAssistResult, Note,
    TranscriptSegment,
};
use crate::secrets;
use serde::Deserialize;
use serde_json::{json, Value};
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
            timeout_ms: 90_000,
        }
    }
}

fn shared_llm_http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(15))
            .timeout(std::time::Duration::from_secs(90))
            .tcp_keepalive(Some(std::time::Duration::from_secs(60)))
            .pool_max_idle_per_host(4)
            .gzip(true)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn build_llm_http_client(timeout_ms: u64) -> Result<reqwest::Client, String> {
    if timeout_ms == 90_000 {
        return Ok(shared_llm_http_client().clone());
    }
    let connect_ms = timeout_ms.clamp(50, 15_000);
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_millis(connect_ms))
        .timeout(std::time::Duration::from_millis(timeout_ms.max(50)))
        .tcp_keepalive(Some(std::time::Duration::from_secs(60)))
        .pool_max_idle_per_host(4)
        .gzip(true)
        .build()
        .map_err(|e| format!("HTTPクライアント初期化失敗: {}", sanitize_error_message(&e.to_string())))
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

struct ProviderText {
    text: String,
    truncated: bool,
}

fn text_from_llm_content(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.trim().to_string();
    }
    if let Some(parts) = content.as_array() {
        let joined: Vec<&str> = parts
            .iter()
            .filter(|p| p.get("thought").and_then(|t| t.as_bool()) != Some(true))
            .filter(|p| p.get("type").and_then(|t| t.as_str()) != Some("thinking"))
            .filter_map(|p| {
                p.get("text")
                    .and_then(|t| t.as_str())
                    .or_else(|| p.as_str())
                    .or_else(|| p.get("summary").and_then(|t| t.as_str()))
                    .or_else(|| p.get("content").and_then(|t| t.as_str()))
                    .or_else(|| p.get("reasoning").and_then(|t| t.as_str()))
                    .or_else(|| p.get("reasoning_content").and_then(|t| t.as_str()))
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        return joined.join("\n").trim().to_string();
    }
    String::new()
}

fn first_alt_text(msg: &Value) -> String {
    for key in ["reasoning_content", "reasoning", "thinking", "reasoning_details"] {
        let text = text_from_llm_content(&msg[key]);
        if !text.is_empty() {
            return text;
        }
    }
    String::new()
}

fn visible_or_alt(primary: String, msg: &Value) -> String {
    if primary.trim().is_empty() {
        first_alt_text(msg)
    } else {
        primary
    }
}

fn extract_openai_message_text(v: &Value) -> ProviderText {
    let msg = &v["choices"][0]["message"];
    let finish = v["choices"][0]["finish_reason"].as_str().unwrap_or("");
    ProviderText {
        text: visible_or_alt(text_from_llm_content(&msg["content"]), msg),
        truncated: finish == "length",
    }
}

fn extract_anthropic_text(v: &Value) -> ProviderText {
    let truncated = v["stop_reason"].as_str() == Some("max_tokens");
    if let Some(blocks) = v["content"].as_array() {
        let texts: Vec<&str> = blocks
            .iter()
            .filter(|b| b["type"].as_str() != Some("thinking"))
            .filter_map(|b| b["text"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !texts.is_empty() {
            return ProviderText {
                text: texts.join("\n"),
                truncated,
            };
        }
        let thoughts: Vec<&str> = blocks
            .iter()
            .filter_map(|b| b["thinking"].as_str().or_else(|| b["text"].as_str()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        return ProviderText {
            text: thoughts.join("\n"),
            truncated,
        };
    }
    ProviderText {
        text: v["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string(),
        truncated,
    }
}

fn extract_gemini_text(v: &Value) -> ProviderText {
    let finish = v["candidates"][0]["finishReason"].as_str().unwrap_or("");
    let truncated = finish == "MAX_TOKENS";
    if let Some(parts) = v["candidates"][0]["content"]["parts"].as_array() {
        let visible: Vec<&str> = parts
            .iter()
            .filter(|p| !p["thought"].as_bool().unwrap_or(false))
            .filter_map(|p| p["text"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !visible.is_empty() {
            return ProviderText {
                text: visible.join("\n"),
                truncated,
            };
        }
        let thoughts: Vec<&str> = parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !thoughts.is_empty() {
            return ProviderText {
                text: thoughts.join("\n"),
                truncated,
            };
        }
    }
    ProviderText {
        text: v["candidates"][0]["content"]["parts"][0]["text"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string(),
        truncated,
    }
}

fn extract_ollama_text(v: &Value) -> ProviderText {
    let msg = &v["message"];
    let reason = v["done_reason"].as_str().unwrap_or("");
    ProviderText {
        text: visible_or_alt(msg["content"].as_str().unwrap_or("").trim().to_string(), msg),
        truncated: reason == "length",
    }
}

fn continuation_user_prompt(original: &str, partial: &str) -> String {
    let tail: String = partial.chars().rev().take(500).collect::<Vec<_>>().into_iter().rev().collect();
    format!(
        "{original}\n\n【続き】直前の応答はトークン上限で途中までです。次の断片の直後から続きだけを出力してください。断片のやり直しや前置きは書かないでください。\n{tail}"
    )
}

fn stitch_llm_text(partial: &str, more: &str) -> String {
    let more = more.trim_start();
    if more.is_empty() {
        return partial.to_string();
    }
    let partial_chars: Vec<char> = partial.chars().collect();
    let more_chars: Vec<char> = more.chars().collect();
    let max = partial_chars.len().min(more_chars.len()).min(400);
    let mut overlap = 0usize;
    for len in (1..=max).rev() {
        if partial_chars[partial_chars.len() - len..] == more_chars[..len] {
            overlap = len;
            break;
        }
    }
    let mut out = partial.to_string();
    out.extend(more_chars[overlap..].iter().copied());
    out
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

async fn call_openai_compatible_endpoint(
    client: &reqwest::Client,
    base_raw: &str,
    model_raw: &str,
    system_prompt: &str,
    user_prompt: &str,
    key_override: Option<&str>,
    max_tokens: Option<u32>,
) -> Result<ProviderText, String> {
    let base = base_raw.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("OpenAI 互換 API のベースURLを設定してください（例: https://openrouter.ai/api/v1 または http://localhost:1234/v1）。".to_string());
    }
    let url = if base.ends_with("/chat/completions") {
        base.to_string()
    } else if base.ends_with("/v1") {
        format!("{base}/chat/completions")
    } else if base.contains("openrouter.ai") && !base.contains("/api/v1") {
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

    let is_local = base.contains("localhost") || base.contains("127.0.0.1");
    if key.is_empty() && !is_local {
        return Err("OpenAI 互換 APIキーが保存されていません。設定（左下歯車）＞「AI・LLM」で「OpenAI互換 API Key」を入力して保存してください。".to_string());
    }

    let mut body = json!({
        "model": model,
        "messages": [
            { "role": "system", "content": system_prompt },
            { "role": "user", "content": user_prompt }
        ],
        "temperature": 0.2
    });
    if let Some(limit) = max_tokens {
        body["max_tokens"] = json!(limit);
    }
    let mut req = client
        .post(&url)
        .header("HTTP-Referer", "https://github.com/Terry-Blossom/Notelet")
        .header("X-Title", "Notelet")
        .json(&body);
    if !key.is_empty() {
        req = req.bearer_auth(&key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("OpenAI 互換 API 通信エラー ({url}): {}", sanitize_error_message(&e.to_string())))?;
    if !resp.status().is_success() {
        let s = resp.status();
        let b = sanitize_error_message(&resp.text().await.unwrap_or_default());
        if s.as_u16() == 401 {
            return Err("OpenAI 互換 API の認証エラー (401): APIキーが未設定か無効です。設定＞AI・LLMで「OpenAI互換 API Key」を入力し「保存」を押してください。".to_string());
        }
        return Err(format!("OpenAI 互換 API エラー ({s}): {b}"));
    }
    let v: Value = resp
        .json()
        .await
        .map_err(|e| format!("応答解析失敗: {}", sanitize_error_message(&e.to_string())))?;
    Ok(extract_openai_message_text(&v))
}

#[allow(clippy::too_many_arguments)]
fn finish_llm_text<'a>(
    got: ProviderText,
    settings: &'a AppSettings,
    system_prompt: &'a str,
    user_prompt: &'a str,
    endpoints: &'a LlmEndpoints,
    key_override: Option<&'a str>,
    max_tokens: Option<u32>,
    depth: u8,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send + 'a>> {
    Box::pin(async move {
        if got.truncated && depth < 1 {
            if got.text.trim().is_empty() {
                let boosted = Some(max_tokens.unwrap_or(0).max(16384));
                return call_llm_with_config(
                    settings,
                    system_prompt,
                    user_prompt,
                    endpoints,
                    key_override,
                    boosted,
                    depth + 1,
                )
                .await;
            }
            let follow = continuation_user_prompt(user_prompt, &got.text);
            let more = call_llm_with_config(
                settings,
                system_prompt,
                &follow,
                endpoints,
                key_override,
                max_tokens,
                depth + 1,
            )
            .await?;
            return Ok(stitch_llm_text(&got.text, &more));
        }
        Ok(got.text)
    })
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
        0,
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
    depth: u8,
) -> Result<String, String> {
    let provider = normalized_llm_provider(settings);
    if provider.is_empty() || provider == "none" {
        return Err("LLMが未設定です。設定＞AI・LLMでプロバイダーとAPIキー（またはローカルOllama）を設定してください。".to_string());
    }

    let effective_system = if depth == 0 && !settings.llm_custom_prompt.trim().is_empty() {
        format!(
            "{system_prompt}\n\n【ユーザーの独自ルール・カスタム指示（必ず従うこと）】\n{}",
            settings.llm_custom_prompt.trim()
        )
    } else {
        system_prompt.to_string()
    };
    let system_prompt = effective_system.as_str();

    macro_rules! done {
        ($got:expr) => {
            finish_llm_text(
                $got,
                settings,
                system_prompt,
                user_prompt,
                endpoints,
                key_override,
                max_tokens,
                depth,
            )
            .await
        };
    }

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
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": user_prompt }
                ],
                "temperature": 0.2
            });
            if let Some(limit) = max_tokens {
                body["max_tokens"] = json!(limit);
            }
            let resp = client
                .post(&endpoints.openai)
                .bearer_auth(key)
                .json(&body)
                .send()
                .await
                .map_err(|e| format!("OpenAI 通信エラー: {}", sanitize_error_message(&e.to_string())))?;
            if !resp.status().is_success() {
                let s = resp.status();
                let b = sanitize_error_message(&resp.text().await.unwrap_or_default());
                return Err(format!("OpenAI API エラー ({s}): {b}"));
            }
            let v: Value = resp
                .json()
                .await
                .map_err(|e| format!("応答解析失敗: {}", sanitize_error_message(&e.to_string())))?;
            done!(extract_openai_message_text(&v))
        }
        "openai_compatible" => {
            let model = resolve_provider_model("openai_compatible", &settings.llm_model);
            let got = call_openai_compatible_endpoint(
                &client,
                &settings.llm_endpoint,
                &model,
                system_prompt,
                user_prompt,
                key_override,
                max_tokens,
            )
            .await?;
            done!(got)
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
            let resp = client
                .post(&endpoints.anthropic)
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01")
                .json(&json!({
                    "model": model,
                    "max_tokens": max_tokens.unwrap_or(8192),
                    "system": system_prompt,
                    "messages": [{ "role": "user", "content": user_prompt }]
                }))
                .send()
                .await
                .map_err(|e| format!("Anthropic 通信エラー: {}", sanitize_error_message(&e.to_string())))?;
            if !resp.status().is_success() {
                let s = resp.status();
                let b = sanitize_error_message(&resp.text().await.unwrap_or_default());
                return Err(format!("Anthropic API エラー ({s}): {b}"));
            }
            let v: Value = resp
                .json()
                .await
                .map_err(|e| format!("応答解析失敗: {}", sanitize_error_message(&e.to_string())))?;
            done!(extract_anthropic_text(&v))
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
            let resp = client
                .post(&url)
                .header("x-goog-api-key", &key)
                .json(&json!({
                    "systemInstruction": { "parts": [{ "text": system_prompt }] },
                    "contents": [{ "parts": [{ "text": user_prompt }] }],
                    "generationConfig": {
                        "maxOutputTokens": max_tokens.unwrap_or(8192)
                    }
                }))
                .send()
                .await
                .map_err(|e| format!("Gemini 通信エラー: {}", sanitize_error_message(&e.to_string())))?;
            if !resp.status().is_success() {
                let s = resp.status();
                let b = sanitize_error_message(&resp.text().await.unwrap_or_default());
                return Err(format!("Gemini API エラー ({s}): {b}"));
            }
            let v: Value = resp
                .json()
                .await
                .map_err(|e| format!("応答解析失敗: {}", sanitize_error_message(&e.to_string())))?;
            done!(extract_gemini_text(&v))
        }
        "ollama" => {
            let raw_ep = settings.llm_endpoint.trim().trim_end_matches('/');
            // If endpoint is actually a remote OpenRouter / Groq / OpenAI-compatible URL, route it directly
            // and propagate its error instead of silently falling back to localhost:11434.
            let is_remote_openai_compat = raw_ep.contains("openrouter.ai")
                || raw_ep.contains("groq.com")
                || raw_ep.contains("openai.com");
            let looks_openai_compat = is_remote_openai_compat || raw_ep.ends_with("/v1");
            if is_remote_openai_compat {
                let got = call_openai_compatible_endpoint(
                    &client,
                    raw_ep,
                    &settings.llm_model,
                    system_prompt,
                    user_prompt,
                    key_override,
                    max_tokens,
                )
                .await?;
                return done!(got);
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
                if has_key || raw_ep.contains("localhost") || raw_ep.contains("127.0.0.1") {
                    if let Ok(ans) = call_openai_compatible_endpoint(
                        &client,
                        raw_ep,
                        &settings.llm_model,
                        system_prompt,
                        user_prompt,
                        key_override,
                        max_tokens,
                    )
                    .await
                    {
                        return done!(ans);
                    }
                }
            }

            let endpoint = if raw_ep.is_empty() {
                "http://localhost:11434"
            } else {
                raw_ep.trim_end_matches("/v1")
            };
            let mut model = resolve_provider_model("ollama", &settings.llm_model);
            let resp = client
                .post(format!("{endpoint}/api/chat"))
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
                .map_err(|e| format!("ローカル Ollama への接続に失敗しました ({endpoint}): {}", sanitize_error_message(&e.to_string())))?;

            if resp.status() == reqwest::StatusCode::NOT_FOUND {
                // Model may not exist in local Ollama (e.g. "gpt-4o-mini"); query /api/tags for installed models
                if let Ok(tags_resp) = client.get(format!("{endpoint}/api/tags")).send().await {
                    if let Ok(tags_json) = tags_resp.json::<Value>().await {
                        if let Some(first_model) = tags_json["models"]
                            .as_array()
                            .and_then(|arr| arr.first())
                            .and_then(|m| m["name"].as_str())
                        {
                            model = first_model.to_string();
                            let retry = client
                                .post(format!("{endpoint}/api/chat"))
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
                                .map_err(|e| format!("Ollama 再試行通信エラー: {}", sanitize_error_message(&e.to_string())))?;
                            if retry.status().is_success() {
                                let v: Value = retry.json().await.map_err(|e| format!("応答解析失敗: {e}"))?;
                                return done!(extract_ollama_text(&v));
                            }
                        }
                    }
                }
                // Or endpoint might be an OpenAI-compatible local server (/v1/chat/completions)
                if let Ok(ans) = call_openai_compatible_endpoint(
                    &client,
                    &format!("{endpoint}/v1"),
                    &model,
                    system_prompt,
                    user_prompt,
                    key_override,
                    max_tokens,
                )
                .await
                {
                    return done!(ans);
                }
            }

            if !resp.status().is_success() {
                let s = resp.status();
                let b = sanitize_error_message(&resp.text().await.unwrap_or_default());
                return Err(format!("Ollama エラー ({s}): {b}"));
            }
            let v: Value = resp.json().await.map_err(|e| format!("応答解析失敗: {e}"))?;
            done!(extract_ollama_text(&v))
        }
        other => Err(format!("未対応のLLMプロバイダーです: {other}")),
    }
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
    let raw = call_llm_with_config(settings, &sys, &user, endpoints, key_override, None, 0).await?;
    if raw.trim().is_empty() {
        return Err("LLM から空の応答が返されました。モデル設定やプロバイダーの応答制限を確認してください。".to_string());
    }
    if let Some(v) = extract_json_object(&raw) {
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
        let user = note_context_text(&temp_note);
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

fn extract_sentence_excerpt(text: &str, query_lower: &str) -> String {
    let clean = strip_html_tags(text);
    let sentences: Vec<&str> = clean
        .split(['。', '！', '？', '\n'])
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let terms: Vec<&str> = query_lower
        .split_whitespace()
        .filter(|w| !w.is_empty())
        .collect();
    if !terms.is_empty() {
        for s in &sentences {
            let s_low = s.to_lowercase();
            if terms.iter().any(|w| s_low.contains(w)) {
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

pub(crate) fn is_bulk_instruction(question: &str) -> bool {
    let q = question.to_lowercase();
    ["すべて", "全部", "全て", "一括", "全部の", "all "]
        .iter()
        .any(|needle| q.contains(needle))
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
    chat_with_notes_and_actions_with_config(
        settings,
        notes,
        folders,
        question,
        &LlmEndpoints::default(),
        None,
    )
    .await
}

async fn chat_with_notes_and_actions_with_config(
    settings: &AppSettings,
    notes: &[Note],
    folders: &[Folder],
    question: &str,
    endpoints: &LlmEndpoints,
    key_override: Option<&str>,
) -> Result<(ChatAnswer, Vec<ChatActionSpec>), String> {
    let mut citations = Vec::new();
    let mut context = String::new();
    let q_lower = question.to_lowercase();
    let trivial_query = is_greeting_or_trivial_query(question);

    for note in notes.iter().take(16) {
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
        context.push_str(&format!(
            "\n=== ノート: {} (ref:{}, カテゴリ: {}) ===\n",
            note_title,
            note.id,
            folder_name
        ));
        if !note.summary.trim().is_empty() {
            context.push_str(&format!("[要約] {}\n", note.summary.trim()));
            if !trivial_query
                && citations.len() < 8
                && q_lower
                    .split_whitespace()
                    .any(|w| !w.is_empty() && note.summary.to_lowercase().contains(w))
            {
                citations.push(ChatCitation {
                    note_id: note.id.clone(),
                    note_title: note_title.clone(),
                    timestamp: "要約".to_string(),
                    excerpt: extract_sentence_excerpt(&note.summary, &q_lower),
                });
            }
        }
        if !note.manual_notes.trim().is_empty() {
            let clean_memo = strip_html_tags(&note.manual_notes);
            context.push_str(&format!("[メモ] {}\n", clean_memo));
            if !trivial_query
                && citations.len() < 8
                && (q_lower
                    .split_whitespace()
                    .any(|w| !w.is_empty() && clean_memo.to_lowercase().contains(w))
                    || note.segments.is_empty())
            {
                citations.push(ChatCitation {
                    note_id: note.id.clone(),
                    note_title: note_title.clone(),
                    timestamp: "メモ".to_string(),
                    excerpt: extract_sentence_excerpt(&clean_memo, &q_lower),
                });
            }
        }
        for seg in &note.segments {
            let ts = format_ms(seg.start_ms);
            context.push_str(&format!("[{ts}] {}: {}\n", seg.speaker, seg.text));
            if !trivial_query
                && citations.len() < 8
                && (q_lower
                    .split_whitespace()
                    .any(|w| !w.is_empty() && seg.text.to_lowercase().contains(w))
                    || note.segments.len() <= 3)
            {
                citations.push(ChatCitation {
                    note_id: note.id.clone(),
                    note_title: note_title.clone(),
                    timestamp: ts,
                    excerpt: extract_sentence_excerpt(&seg.text, &q_lower),
                });
            }
        }
    }

    if citations.is_empty() && !trivial_query {
        for note in notes.iter().take(4) {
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
                    excerpt: extract_sentence_excerpt(&seg.text, &q_lower),
                });
            } else if !note.summary.trim().is_empty() {
                citations.push(ChatCitation {
                    note_id: note.id.clone(),
                    note_title,
                    timestamp: "要約".to_string(),
                    excerpt: extract_sentence_excerpt(&note.summary, &q_lower),
                });
            } else if !note.manual_notes.trim().is_empty() {
                citations.push(ChatCitation {
                    note_id: note.id.clone(),
                    note_title,
                    timestamp: "メモ".to_string(),
                    excerpt: extract_sentence_excerpt(&note.manual_notes, &q_lower),
                });
            }
        }
    }

    let all_notes_index = if is_bulk_instruction(question) {
        notes
            .iter()
            .map(|note| {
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
                let summary: String = note
                    .summary
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(240)
                    .collect();
                let summary_label = if summary.is_empty() {
                    "要約なし".to_string()
                } else {
                    format!("要約: {summary}")
                };
                format!(
                    "- {title} (ref:{}, カテゴリ: {folder_name}, {summary_label})",
                    note.id
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        String::new()
    };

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

4. **Notelet データ操作アクション**:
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

5. **一括操作は全件出力（最重要）**:
   「すべて」「全部」「一括」「全て」などの指示では、下の「全ノート一覧」を必ず最初から最後まで確認し、条件に合うノートを1件も省略せず、ノートごとにアクションを出力してください。該当が10件なら10件、30件なら30件です。「代表例のみ」「いくつか」は禁止です。タイトルだけで判断せず、要約も読んで関連性を判断してください。該当ノートが既に移動先に入っている場合はそのノートのアクションを出さないでください。

6. **フォルダ作成を伴う一括移動**:
   移動先のカテゴリが存在しない場合は、最初に create_folder を1つ出力し、その後に該当ノートすべての move_note_folder を続けてください。
```"#;

    let user = format!(
        "質問・指示: {question}\n\n利用可能なカテゴリ:\n{folder_list}\n\n引用候補番号:\n{citation_list}\n\n全ノート一覧（省略禁止。一括操作では全件を確認）:\n{all_notes_index}\n\n参照ノート（本文・要約）:\n{context}"
    );
    let raw_answer =
        call_llm_with_config(settings, sys, &user, endpoints, key_override, Some(8192), 0).await?;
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
    if !is_llm_provider_configured(settings) {
        return Ok(Vec::new());
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(25))
        .build()
        .map_err(|e| format!("HTTP client: {e}"))?;
    match settings.llm_provider.as_str() {
        "openai" => {
            let key = match secrets::get_secret("llm_openai_api_key")? {
                Some(k) => Some(k),
                None => secrets::get_secret("openai_api_key")?,
            }
            .ok_or_else(|| "OpenAI APIキーが未設定です。".to_string())?;
            let base = settings.llm_endpoint.trim();
            let url = if base.is_empty() {
                "https://api.openai.com/v1/models".to_string()
            } else {
                format!("{}/models", base.trim_end_matches('/'))
            };
            let resp = client.get(url).bearer_auth(key.trim()).send().await.map_err(|e| format!("{e}"))?;
            let v: Value = resp.json().await.map_err(|e| format!("{e}"))?;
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
                    "http://localhost:11434"
                } else {
                    raw_ep.trim_end_matches("/v1")
                };
                let resp = client
                    .get(format!("{endpoint}/api/tags"))
                    .send()
                    .await
                    .map_err(|e| format!("Ollama: {e}"))?;
                let v: Value = resp.json().await.map_err(|e| format!("{e}"))?;
                let mut models: Vec<String> = v["models"]
                    .as_array()
                    .map(|arr| arr.iter().filter_map(|m| m["name"].as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                models.sort();
                Ok(models)
            } else {
                let url = format!("{}/models", raw_ep.trim_end_matches('/'));
                let key = secrets::get_secret("llm_openai_compatible_api_key")?.unwrap_or_default();
                let mut req = client.get(url);
                if !key.trim().is_empty() {
                    req = req.bearer_auth(key.trim());
                }
                let resp = req.send().await.map_err(|e| format!("{e}"))?;
                let v: Value = resp.json().await.map_err(|e| format!("{e}"))?;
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
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let reqs_clone = Arc::clone(&requests);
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
                    let resp = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.shutdown().await;
                }
            });
            Self {
                addr,
                requests,
                handle,
            }
        }

        async fn spawn_sequence(status: u16, bodies: Vec<String>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let reqs_clone = Arc::clone(&requests);
            let bodies = Arc::new(Mutex::new(bodies));
            let handle = tokio::spawn(async move {
                while let Ok((mut socket, _)) = listener.accept().await {
                    let mut buf = vec![0u8; 16384];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let raw_req = String::from_utf8_lossy(&buf[..n]).to_string();
                    reqs_clone.lock().unwrap().push(raw_req);
                    let body = {
                        let mut guard = bodies.lock().unwrap();
                        if guard.len() > 1 {
                            guard.remove(0)
                        } else {
                            guard.first().cloned().unwrap_or_default()
                        }
                    };
                    let reason = match status {
                        200 => "OK",
                        401 => "Unauthorized",
                        429 => "Too Many Requests",
                        _ => "Internal Server Error",
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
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

    #[test]
    fn stitch_drops_repeated_tail() {
        let partial = "前半です。続きはこちら";
        let more = "続きはこちら。最後まで書きました。";
        assert_eq!(
            stitch_llm_text(partial, more),
            "前半です。続きはこちら。最後まで書きました。"
        );
    }

    #[tokio::test]
    async fn summarize_reads_reasoning_content_when_visible_content_is_empty() {
        let payload = json!({
            "choices": [{
                "finish_reason": "stop",
                "message": {
                    "content": "",
                    "reasoning_content": "{\"summary\":\"## 概要\\n思考欄に本文\",\"decisions\":[],\"action_items\":[]}"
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
        let (summary, _, _) = summarize_note_with_config(
            &settings,
            &sample_note(),
            None,
            &LlmEndpoints::default(),
            Some("mock-key"),
        )
        .await
        .expect("reasoning_content should be used when content is empty");
        mock.stop();
        assert!(summary.contains("思考欄に本文"));
    }

    #[tokio::test]
    async fn summarize_reads_reasoning_details_when_visible_content_is_empty() {
        let payload = json!({
            "choices": [{
                "finish_reason": "stop",
                "message": {
                    "content": "",
                    "reasoning_details": [{
                        "type": "reasoning.text",
                        "text": "{\"summary\":\"## 概要\\n詳細欄の本文\",\"decisions\":[],\"action_items\":[]}"
                    }]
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
        let (summary, _, _) = summarize_note_with_config(
            &settings,
            &sample_note(),
            None,
            &LlmEndpoints::default(),
            Some("mock-key"),
        )
        .await
        .expect("reasoning_details should be used when content is empty");
        mock.stop();
        assert!(summary.contains("詳細欄の本文"));
    }

    #[tokio::test]
    async fn summarize_retries_once_when_truncated_response_is_empty() {
        let empty = json!({
            "choices": [{
                "finish_reason": "length",
                "message": { "content": "" }
            }]
        })
        .to_string();
        let filled = json!({
            "choices": [{
                "finish_reason": "stop",
                "message": {
                    "content": "{\"summary\":\"## 概要\\n取り直しの本文\",\"decisions\":[],\"action_items\":[]}"
                }
            }]
        })
        .to_string();
        let mock = MockLlmServer::spawn_sequence(200, vec![empty, filled]).await;
        let settings = cloud_only_settings(
            "openai_compatible",
            "openai/gpt-4o-mini",
            &format!("http://{}/v1", mock.addr),
        );
        let (summary, _, _) = summarize_note_with_config(
            &settings,
            &sample_note(),
            None,
            &LlmEndpoints::default(),
            Some("mock-key"),
        )
        .await
        .expect("an empty truncated reply should be retried once");
        let request_count = mock.requests.lock().unwrap().len();
        mock.stop();
        assert_eq!(request_count, 2);
        assert!(summary.contains("取り直しの本文"));
    }
}

