use super::*;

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
                        if is_cn {
                            "api.stepfun.com"
                        } else {
                            "api.stepfun.ai"
                        }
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
                "config": {
                    "encoding": "LINEAR16",
                    "sampleRateHertz": 16000,
                    "languageCode": "ja-JP"
                },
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
            let resp = req
                .json(&payload)
                .send()
                .await
                .map_err(|e| format!("Google Cloud STT 接続エラー: {e}"))?;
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
            let url = format!(
                "https://generativelanguage.googleapis.com/v1beta/models?key={}",
                api_key.trim()
            );
            let resp = client
                .get(&url)
                .send()
                .await
                .map_err(|e| format!("Google AI Studio 接続エラー: {e}"))?;
            if resp.status().is_success() {
                Ok("Google AI Studio (Gemini) API への接続に成功しました。".to_string())
            } else {
                let s = resp.status();
                let b = resp.text().await.unwrap_or_default();
                Err(format!("Google AI Studio 認証/接続エラー ({s}): {b}"))
            }
        }
        _ => Err("選択されたプロバイダーはローカルモデルです。".to_string()),
    }
}

pub async fn list_cloud_asr_models(provider: &AsrProviderKind) -> Result<Vec<String>, String> {
    let client = cloud_http_client();
    let parse_openai_models = |body: &str| -> Vec<String> {
        serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|v| v["data"].as_array().cloned())
            .map(|arr| {
                arr.into_iter()
                    .filter_map(|m| m["id"].as_str().map(str::to_string))
                    .filter(|id| {
                        id.contains("whisper")
                            || id.contains("transcribe")
                            || id.contains("gpt-4o")
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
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
                .map_err(|e| format!("OpenAI: {e}"))?;
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                return Err(format!("OpenAI models HTTP {status}"));
            }
            let mut models = parse_openai_models(&body);
            if models.is_empty() {
                models = vec![
                    "gpt-4o-transcribe".into(),
                    "gpt-4o-mini-transcribe".into(),
                    "whisper-1".into(),
                ];
            }
            Ok(models)
        }
        AsrProviderKind::CloudGroq => {
            let api_key = secrets::get_secret("groq_api_key")?
                .ok_or_else(|| "Groq APIキーが未設定です。".to_string())?;
            let resp = client
                .get("https://api.groq.com/openai/v1/models")
                .bearer_auth(api_key.trim())
                .send()
                .await
                .map_err(|e| format!("Groq: {e}"))?;
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                return Err(format!("Groq models HTTP {status}"));
            }
            Ok(parse_openai_models(&body))
        }
        AsrProviderKind::CloudDeepgram => Ok(vec![
            "nova-3".into(),
            "nova-2".into(),
            "nova".into(),
        ]),
        AsrProviderKind::CloudSoniox => Ok(vec![
            "stt-async-v6".into(),
            "stt-rt-v6".into(),
        ]),
        AsrProviderKind::CloudStepFun => Ok(vec![
            "step-audio-3-asr-max".into(),
            "step-audio-2.5-asr".into(),
        ]),
        _ => Ok(Vec::new()),
    }
}
