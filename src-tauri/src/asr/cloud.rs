use super::*;

fn provider_key(provider: &AsrProviderKind) -> &'static str {
    match provider {
        AsrProviderKind::LocalWhisper => "local_whisper",
        AsrProviderKind::LocalParakeet => "local_parakeet",
        AsrProviderKind::LocalQwen => "local_qwen",
        AsrProviderKind::CloudOpenAi => "cloud_openai",
        AsrProviderKind::CloudDeepgram => "cloud_deepgram",
        AsrProviderKind::CloudGroq => "cloud_groq",
        AsrProviderKind::CloudStepFun => "cloud_stepfun",
        AsrProviderKind::CloudGoogleStt => "cloud_google",
        AsrProviderKind::CloudGoogleAiStudio => "cloud_google_ai_studio",
        AsrProviderKind::CloudSoniox => "cloud_soniox",
        AsrProviderKind::NoteletServer => "notelet_server",
    }
}

fn provider_endpoint(settings: &AppSettings, provider: &AsrProviderKind) -> Option<String> {
    let key = provider_key(provider);
    settings
        .asr_endpoints_by_provider
        .get(key)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if &settings.active_asr_provider == provider {
                let v = settings.asr_custom_endpoint.trim().to_string();
                if v.is_empty() { None } else { Some(v) }
            } else {
                None
            }
        })
}

fn trim_trailing_slash(s: &str) -> String {
    s.trim().trim_end_matches('/').to_string()
}

pub async fn test_cloud_asr_connection(provider: &AsrProviderKind) -> Result<String, String> {
    let client = cloud_http_client();
    match provider {
        AsrProviderKind::CloudOpenAi => {
            let api_key = match secrets::get_secret("openai_api_key")? {
                Some(k) => k,
                None => secrets::get_secret("llm_openai_api_key")?
                    .ok_or_else(|| "OpenAI APIキーが未設定です。".to_string())?,
            };
            let resp = client
                .get("https://api.openai.com/v1/models")
                .bearer_auth(api_key.trim())
                .send()
                .await
                .map_err(|e| format!("OpenAI 接続エラー: {e}"))?;
            if resp.status().is_success() {
                Ok("OpenAI Whisper API への接続に成功しました。".to_string())
            } else {
                let s = resp.status();
                let b = resp.text().await.unwrap_or_default();
                Err(format!("OpenAI 認証/接続エラー ({s}): {b}"))
            }
        }
        AsrProviderKind::CloudGroq => {
            let api_key = secrets::get_secret("groq_api_key")?
                .ok_or_else(|| "Groq APIキーが未設定です。".to_string())?;
            let resp = client
                .get("https://api.groq.com/openai/v1/models")
                .bearer_auth(api_key.trim())
                .send()
                .await
                .map_err(|e| format!("Groq 接続エラー: {e}"))?;
            if resp.status().is_success() {
                Ok("Groq Whisper API への接続に成功しました。".to_string())
            } else {
                let s = resp.status();
                let b = resp.text().await.unwrap_or_default();
                Err(format!("Groq 認証/接続エラー ({s}): {b}"))
            }
        }
        AsrProviderKind::CloudDeepgram => {
            let api_key = secrets::get_secret("deepgram_api_key")?
                .ok_or_else(|| "Deepgram APIキーが未設定です。".to_string())?;
            let resp = client
                .get("https://api.deepgram.com/v1/projects")
                .header("Authorization", format!("Token {}", api_key.trim()))
                .send()
                .await
                .map_err(|e| format!("Deepgram 接続エラー: {e}"))?;
            if resp.status().is_success() {
                Ok("Deepgram API への接続に成功しました。".to_string())
            } else {
                let s = resp.status();
                let b = resp.text().await.unwrap_or_default();
                Err(format!("Deepgram 認証/接続エラー ({s}): {b}"))
            }
        }
        AsrProviderKind::CloudStepFun => {
            let api_key = secrets::get_secret("stepfun_api_key")?
                .ok_or_else(|| "StepFun APIキーが未設定です。".to_string())?;
            let endpoints = [
                ("https://api.stepfun.ai/v1/models", false),
                ("https://api.stepfun.com/v1/models", true),
            ];
            let mut last_err = String::new();
            for (url, is_cn) in endpoints {
                let resp = client
                    .get(url)
                    .bearer_auth(api_key.trim())
                    .send()
                    .await
                    .map_err(|e| super::stepfun::format_reqwest_error("StepFun 接続エラー", &e))?;
                if resp.status().is_success() {
                    STEPFUN_USE_CN_ENDPOINT.store(is_cn, Ordering::Relaxed);
                    return Ok(format!(
                        "StepFun API ({}) への接続に成功しました。",
                        if is_cn { "api.stepfun.com" } else { "api.stepfun.ai" }
                    ));
                }
                let s = resp.status();
                let b = resp.text().await.unwrap_or_default();
                last_err = format!("StepFun 認証/接続エラー ({s}): {b}");
                if s != reqwest::StatusCode::UNAUTHORIZED && s != reqwest::StatusCode::FORBIDDEN {
                    break;
                }
            }
            Err(last_err)
        }
        AsrProviderKind::CloudGoogleStt => {
            let raw_key = secrets::get_secret("google_stt_api_key")?
                .ok_or_else(|| "Google Cloud STT 認証情報が未設定です。".to_string())?;
            let trimmed = raw_key.trim();
            let silent_b64 = base64::engine::general_purpose::STANDARD.encode(vec![0u8; 3200]);
            let payload = serde_json::json!({
                "config": { "encoding": "LINEAR16", "sampleRateHertz": 16000, "languageCode": "ja-JP" },
                "audio": { "content": silent_b64 }
            });
            let mut req = client.post("https://speech.googleapis.com/v1/speech:recognize");
            if let Some(tok) = trimmed.strip_prefix("Bearer ").or_else(|| trimmed.strip_prefix("bearer ")) {
                req = req.bearer_auth(tok.trim());
            } else if trimmed.starts_with("ya29.") {
                req = req.bearer_auth(trimmed);
            } else {
                req = req.header("X-Goog-Api-Key", trimmed);
            }
            let resp = req.json(&payload).send().await.map_err(|e| format!("Google Cloud STT 接続エラー: {e}"))?;
            if resp.status().is_success() {
                Ok("Google Cloud Speech-to-Text API への接続に成功しました。".to_string())
            } else {
                let s = resp.status();
                let b = resp.text().await.unwrap_or_default();
                if s == reqwest::StatusCode::UNAUTHORIZED && b.contains("API keys are not supported") {
                    return Err("Google Cloud Speech-to-Text API は APIキー (AIza...) に対応していません。Google AI Studio (Gemini) を選択するか、OAuth2 アクセストークン (ya29...) を入力してください。".to_string());
                }
                Err(format!("Google Cloud STT 認証/接続エラー ({s}): {b}"))
            }
        }
        AsrProviderKind::CloudGoogleAiStudio => {
            let api_key = match secrets::get_secret("google_ai_studio_api_key")? {
                Some(k) if !k.trim().is_empty() => k,
                _ => secrets::get_secret("llm_gemini_api_key")?
                    .ok_or_else(|| "Google AI Studio (Gemini) APIキーが未設定です。".to_string())?,
            };
            let url = format!("https://generativelanguage.googleapis.com/v1beta/models?key={}", api_key.trim());
            let resp = client.get(&url).send().await.map_err(|e| format!("Google AI Studio 接続エラー: {e}"))?;
            if resp.status().is_success() {
                Ok("Google AI Studio (Gemini) API への接続に成功しました。".to_string())
            } else {
                let s = resp.status();
                let b = resp.text().await.unwrap_or_default();
                Err(format!("Google AI Studio 認証/接続エラー ({s}): {b}"))
            }
        }
        AsrProviderKind::CloudSoniox => {
            let api_key = secrets::get_secret("soniox_api_key")?
                .ok_or_else(|| "Soniox APIキーが未設定です。".to_string())?;
            let resp = client
                .get("https://api.soniox.com/v1/models")
                .bearer_auth(api_key.trim())
                .send()
                .await
                .map_err(|e| format!("Soniox 接続エラー: {e}"))?;
            if resp.status().is_success() {
                Ok("Soniox API への接続に成功しました。".to_string())
            } else {
                let s = resp.status();
                let b = resp.text().await.unwrap_or_default();
                Err(format!("Soniox 認証/接続エラー ({s}): {b}"))
            }
        }
        _ => Err("選択されたプロバイダーはローカルモデルです。".to_string()),
    }
}

pub async fn list_cloud_asr_models(provider: &AsrProviderKind, settings: &AppSettings) -> Result<Vec<String>, String> {
    let client = cloud_http_client();
    let endpoint = provider_endpoint(settings, provider);
    let parse_openai_models = |body: &str| -> Vec<String> {
        serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|v| v["data"].as_array().cloned())
            .map(|arr| {
                arr.into_iter()
                    .filter_map(|m| m["id"].as_str().map(str::to_string))
                    .filter(|id| {
                        let l = id.to_lowercase();
                        l.contains("whisper") || l.contains("transcribe") || l.contains("gpt-4o") || l.contains("asr") || l.contains("audio")
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    match provider {
        AsrProviderKind::CloudOpenAi => {
            let api_key = match secrets::get_secret("openai_api_key")? {
                Some(k) => k,
                None => secrets::get_secret("llm_openai_api_key")?.ok_or_else(|| "OpenAI APIキーが未設定です。".to_string())?,
            };
            let base = endpoint.unwrap_or_else(|| "https://api.openai.com".to_string());
            let url = format!("{}/v1/models", trim_trailing_slash(&base));
            let resp = client.get(&url).bearer_auth(api_key.trim()).send().await.map_err(|e| format!("OpenAI: {e}"))?;
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            if !status.is_success() { return Err(format!("OpenAI models HTTP {status}: {body}")); }
            let mut models = parse_openai_models(&body);
            if models.is_empty() {
                // fallback: list all ids
                models = serde_json::from_str::<serde_json::Value>(&body).ok()
                    .and_then(|v| v["data"].as_array().cloned())
                    .map(|arr| arr.into_iter().filter_map(|m| m["id"].as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
            }
            Ok(models)
        }
        AsrProviderKind::CloudGroq => {
            let api_key = secrets::get_secret("groq_api_key")?.ok_or_else(|| "Groq APIキーが未設定です。".to_string())?;
            let base = endpoint.unwrap_or_else(|| "https://api.groq.com/openai".to_string());
            let url = format!("{}/v1/models", trim_trailing_slash(&base));
            let resp = client.get(&url).bearer_auth(api_key.trim()).send().await.map_err(|e| format!("Groq: {e}"))?;
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            if !status.is_success() { return Err(format!("Groq models HTTP {status}: {body}")); }
            let mut models = parse_openai_models(&body);
            if models.is_empty() {
                models = serde_json::from_str::<serde_json::Value>(&body).ok()
                    .and_then(|v| v["data"].as_array().cloned())
                    .map(|arr| arr.into_iter().filter_map(|m| m["id"].as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
            }
            Ok(models)
        }
        AsrProviderKind::CloudDeepgram => {
            let api_key = secrets::get_secret("deepgram_api_key")?.ok_or_else(|| "Deepgram APIキーが未設定です。".to_string())?;
            let base = endpoint.unwrap_or_else(|| "https://api.deepgram.com".to_string());
            let url = format!("{}/v1/models", trim_trailing_slash(&base));
            let resp = client.get(&url).header("Authorization", format!("Token {}", api_key.trim())).send().await
                .map_err(|e| format!("Deepgram: {e}"))?;
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            if !status.is_success() { return Err(format!("Deepgram models HTTP {status}: {body}")); }
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            let mut models: Vec<String> = Vec::new();
            if let Some(stt) = v.get("stt").and_then(|x| x.as_array()) {
                for m in stt {
                    if let Some(name) = m.get("canonical_name").and_then(|x| x.as_str()).or_else(|| m.get("name").and_then(|x| x.as_str())) {
                        models.push(name.to_string());
                    }
                }
            }
            // fallback shape
            if models.is_empty() {
                if let Some(arr) = v.get("models").and_then(|x| x.as_array()) {
                    for m in arr {
                        if let Some(name) = m.get("name").and_then(|x| x.as_str()).or_else(|| m.get("id").and_then(|x| x.as_str())) {
                            models.push(name.to_string());
                        }
                    }
                }
            }
            models.sort();
            models.dedup();
            Ok(models)
        }
        AsrProviderKind::CloudSoniox => {
            let api_key = secrets::get_secret("soniox_api_key")?.ok_or_else(|| "Soniox APIキーが未設定です。".to_string())?;
            let base = endpoint.unwrap_or_else(|| "https://api.soniox.com".to_string());
            let url = format!("{}/v1/models", trim_trailing_slash(&base));
            let resp = client.get(&url).bearer_auth(api_key.trim()).send().await.map_err(|e| format!("Soniox: {e}"))?;
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            if !status.is_success() { return Err(format!("Soniox models HTTP {status}: {body}")); }
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            let mut models: Vec<String> = v.get("models").and_then(|x| x.as_array())
                .map(|arr| arr.iter().filter_map(|m| m.get("id").and_then(|x| x.as_str()).map(str::to_string)).collect())
                .unwrap_or_default();
            if models.is_empty() {
                // Some responses may be {data:[{id:...}]}
                models = v.get("data").and_then(|x| x.as_array())
                    .map(|arr| arr.iter().filter_map(|m| m.get("id").and_then(|x| x.as_str()).map(str::to_string)).collect())
                    .unwrap_or_default();
            }
            models.sort();
            models.dedup();
            Ok(models)
        }
        AsrProviderKind::CloudStepFun => {
            let api_key = secrets::get_secret("stepfun_api_key")?.ok_or_else(|| "StepFun APIキーが未設定です。".to_string())?;
            let bases: Vec<String> = if let Some(ep) = endpoint {
                vec![ep]
            } else {
                vec!["https://api.stepfun.ai".to_string(), "https://api.stepfun.com".to_string()]
            };
            let mut last_err = String::new();
            for base in bases {
                let url = format!("{}/v1/models", trim_trailing_slash(&base));
                let resp = match client.get(&url).bearer_auth(api_key.trim()).send().await {
                    Ok(r) => r,
                    Err(e) => { last_err = format!("StepFun: {e}"); continue; }
                };
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                if !status.is_success() { last_err = format!("StepFun models HTTP {status}: {body}"); continue; }
                let mut models = parse_openai_models(&body);
                if models.is_empty() {
                    models = serde_json::from_str::<serde_json::Value>(&body).ok()
                        .and_then(|v| v["data"].as_array().cloned())
                        .map(|arr| arr.into_iter().filter_map(|m| m["id"].as_str().map(str::to_string))
                            .filter(|id| { let l=id.to_lowercase(); l.contains("step") || l.contains("asr") || l.contains("audio") || l.contains("transcribe") })
                            .collect())
                        .unwrap_or_default();
                }
                if !models.is_empty() { return Ok(models); }
                last_err = "StepFun: 利用可能なASRモデルが見つかりませんでした".to_string();
            }
            Err(last_err)
        }
        AsrProviderKind::CloudGoogleAiStudio => {
            let api_key = match secrets::get_secret("google_ai_studio_api_key")? {
                Some(k) if !k.trim().is_empty() => k,
                _ => secrets::get_secret("llm_gemini_api_key")?.ok_or_else(|| "Google AI Studio (Gemini) APIキーが未設定です。".to_string())?,
            };
            let base = endpoint.unwrap_or_else(|| "https://generativelanguage.googleapis.com".to_string());
            let url = format!("{}/v1beta/models?key={}", trim_trailing_slash(&base), api_key.trim());
            let resp = client.get(&url).send().await.map_err(|e| format!("Google AI Studio: {e}"))?;
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            if !status.is_success() { return Err(format!("Google AI Studio models HTTP {status}: {body}")); }
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            let mut models: Vec<String> = v.get("models").and_then(|x| x.as_array())
                .map(|arr| {
                    arr.iter().filter_map(|m| {
                        let name = m.get("name").and_then(|x| x.as_str())?;
                        let methods = m.get("supportedGenerationMethods").and_then(|x| x.as_array());
                        let supports = methods.map(|ms| ms.iter().any(|v| v.as_str() == Some("generateContent"))).unwrap_or(true);
                        let short = name.strip_prefix("models/").unwrap_or(name);
                        let l = short.to_lowercase();
                        if supports && l.contains("gemini") { Some(short.to_string()) } else { None }
                    }).collect()
                })
                .unwrap_or_default();
            models.sort();
            models.dedup();
            Ok(models)
        }
        AsrProviderKind::CloudGoogleStt => {
            // Google Cloud STT has no simple models listing via API key; return documented/common models.
            Ok(vec![
                "latest_long".into(),
                "latest_short".into(),
                "chirp_2".into(),
                "chirp".into(),
                "telephony".into(),
            ])
        }
        AsrProviderKind::NoteletServer => {
            let base = endpoint.ok_or_else(|| "Notelet-Server の接続先URLが未設定です。".to_string())?;
            let parsed = crate::net_security::validate_http_url(&base, "Notelet-Server")?;
            let url = format!("{}/v1/models", trim_trailing_slash(parsed.as_str()));
            let resp = client.get(&url).send().await.map_err(|e| format!("Notelet-Server: {e}"))?;
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            if !status.is_success() { return Err(format!("Notelet-Server models HTTP {status}: {body}")); }
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            let mut models: Vec<String> = v.get("data").and_then(|x| x.as_array())
                .map(|arr| arr.iter().filter_map(|m| m.get("id").and_then(|x| x.as_str()).map(str::to_string)).collect())
                .unwrap_or_default();
            if models.is_empty() {
                models = v.get("models").and_then(|x| x.as_array())
                    .map(|arr| arr.iter().filter_map(|m| m.get("id").and_then(|x| x.as_str()).or_else(|| m.as_str()).map(str::to_string)).collect())
                    .unwrap_or_default();
            }
            models.sort();
            models.dedup();
            Ok(models)
        }
        _ => Ok(Vec::new()),
    }
}
