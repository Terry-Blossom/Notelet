use super::*;

pub(super) async fn transcribe_local_whisper(
    wav_path: &Path,
    settings: &AppSettings,
    model: AsrModelInfo,
    prompt_hint: String,
) -> Result<(Vec<TranscriptSegment>, bool, String), String> {
    let (local_wav, should_cleanup) = ensure_local_wav(wav_path).await?;
    let model_path = storage::models_dir().join(&model.filename);
    if !model_path.exists() {
        if should_cleanup {
            let _ = fs::remove_file(&local_wav);
        }
        return Err(format!(
            "モデルファイル（{}）が未取得です。設定＞音声認識からダウンロードしてください。",
            model.filename
        ));
    }
    let whisper_lang = if model.id.starts_with("kotoba-whisper") || settings.language.is_empty() {
        "ja"
    } else {
        &settings.language
    };
    let effective_prompt = if !prompt_hint.is_empty() {
        if whisper_lang == "ja" {
            format!("以下は日本語の会話です。用語: {prompt_hint}")
        } else {
            prompt_hint.clone()
        }
    } else if whisper_lang == "ja" {
        "こんにちは。本日の会議を始めます。".to_string()
    } else {
        String::new()
    };

    if let Some(server_bin) = crate::whisper_server::resolve_whisper_server(&settings.whisper_cli_path) {
        let res = crate::whisper_server::infer_wav(
            &server_bin,
            &model_path,
            &local_wav,
            whisper_lang,
            &effective_prompt,
            settings.enable_gpu_asr,
        )
        .await;
        if should_cleanup {
            let _ = fs::remove_file(&local_wav);
        }
        let parsed = res?;
        let mut segs = Vec::new();
        if let Some(arr) = parsed.get("segments").and_then(|v| v.as_array()) {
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
                let start_ms = item
                    .get("start")
                    .and_then(|v| v.as_f64())
                    .map(|s| (s.max(0.0) * 1000.0) as u64)
                    .unwrap_or(0);
                let end_ms = item
                    .get("end")
                    .and_then(|v| v.as_f64())
                    .map(|s| (s.max(0.0) * 1000.0) as u64)
                    .unwrap_or(start_ms + 1000);
                segs.push(TranscriptSegment {
                    id: Uuid::new_v4().to_string(),
                    start_ms,
                    end_ms,
                    speaker: String::new(),
                    text,
                });
            }
        }
        if segs.is_empty() {
            if let Some(full_text) = parsed.get("text").and_then(|v| v.as_str()) {
                let trimmed = full_text.trim().to_string();
                if !trimmed.is_empty() && !is_silence_hallucination(&trimmed) {
                    segs.push(TranscriptSegment {
                        id: Uuid::new_v4().to_string(),
                        start_ms: 0,
                        end_ms: 1000,
                        speaker: String::new(),
                        text: trimmed,
                    });
                }
            }
        }
        return Ok((segs, false, model.name));
    }

    let cli = resolve_whisper_cli(&settings.whisper_cli_path).ok_or_else(|| {
        if should_cleanup {
            let _ = fs::remove_file(&local_wav);
        }
        "ローカルWhisperランタイム（whisper-server / whisper-cli）が見つかりません。設定＞音声認識から導入してください。クラウドへの自動切替は行いません。"
            .to_string()
    })?;
    let out_base = local_wav.with_extension("whisper_out");
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().clamp(2, 8))
        .unwrap_or(4);
    let build_whisper_cmd = |no_gpu: bool| {
        let mut c = Command::new(&cli);
        configure_bg_command(&mut c);
        c.arg("-m")
            .arg(&model_path)
            .arg("-f")
            .arg(&local_wav)
            .arg("-oj")
            .arg("-of")
            .arg(&out_base)
            .arg("-t")
            .arg(threads.to_string())
            .arg("--beam-size")
            .arg("5")
            .arg("--best-of")
            .arg("5")
            .arg("--entropy-thold")
            .arg("2.8")
            .arg("--logprob-thold")
            .arg("-1.25")
            .arg("-l")
            .arg(whisper_lang);
        if no_gpu {
            c.arg("-ng");
        }
        if !effective_prompt.is_empty() {
            c.arg("--prompt").arg(&effective_prompt);
        }
        c
    };
    let mut output = build_whisper_cmd(!settings.enable_gpu_asr)
        .output()
        .map_err(|e| format!("whisper-cli の実行に失敗しました: {e}"))?;
    if !output.status.success() && settings.enable_gpu_asr {
        output = build_whisper_cmd(true)
            .output()
            .map_err(|e| format!("whisper-cli の実行に失敗しました: {e}"))?;
    }
    if should_cleanup {
        let _ = fs::remove_file(&local_wav);
    }
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Whisper 文字起こしエラー: {}", summarize_whisper_stderr(&stderr)));
    }
    let json_path = PathBuf::from(format!("{}.json", out_base.to_string_lossy()));
    let raw = fs::read_to_string(&json_path)
        .map_err(|e| format!("文字起こし結果JSONの読み込みに失敗しました: {e}"))?;
    let _ = fs::remove_file(&json_path);
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|e| format!("JSON解析に失敗: {e}"))?;
    let mut segs = Vec::new();
    if let Some(arr) = parsed.get("transcription").and_then(|v| v.as_array()) {
        for item in arr {
            let text = item
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if text.is_empty() || is_silence_hallucination(&text) {
                continue;
            }
            let start_ms = item
                .get("offsets")
                .and_then(|o| o.get("from"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let end_ms = item
                .get("offsets")
                .and_then(|o| o.get("to"))
                .and_then(|v| v.as_u64())
                .unwrap_or(start_ms + 1000);
            segs.push(TranscriptSegment {
                id: Uuid::new_v4().to_string(),
                start_ms,
                end_ms,
                speaker: String::new(),
                text,
            });
        }
    }
    Ok((segs, false, model.name))
}

pub(super) async fn transcribe_local_parakeet(
    wav_path: &Path,
    settings: &AppSettings,
    model: AsrModelInfo,
) -> Result<(Vec<TranscriptSegment>, bool, String), String> {
    let (local_wav, should_cleanup) = ensure_local_wav(wav_path).await?;
    let cli = resolve_parakeet_cli(&settings.parakeet_cli_path).ok_or_else(|| {
        if should_cleanup {
            let _ = fs::remove_file(&local_wav);
        }
        "Parakeet ランタイム（sherpa-onnx-offline）が未設定です。設定＞音声認識から導入してください。"
            .to_string()
    })?;
    let model_dir = storage::models_dir().join(&model.filename);
    if !model_dir.exists() {
        if should_cleanup {
            let _ = fs::remove_file(&local_wav);
        }
        return Err(format!(
            "Parakeet モデルフォルダ（{}）が見つかりません。設定＞音声認識からモデルを取得してください。",
            model_dir.display()
        ));
    }
    let ctc_model = model_dir.join("model.int8.onnx");
    let tokens = model_dir.join("tokens.txt");
    let mut cmd = Command::new(cli);
    configure_bg_command(&mut cmd);
    if model.id == "sense-voice-int8-ja" {
        let sv_lang = match settings.language.as_str() {
            "en" => "en",
            "auto" => "auto",
            _ => "ja",
        };
        cmd.arg(format!("--sense-voice-model={}", ctc_model.display()))
            .arg("--sense-voice-use-itn=1")
            .arg(format!("--sense-voice-language={sv_lang}"))
            .arg(format!("--tokens={}", tokens.display()))
            .arg(&local_wav);
    } else if ctc_model.exists() {
        cmd.arg(format!("--nemo-ctc-model={}", ctc_model.display()))
            .arg(format!("--tokens={}", tokens.display()))
            .arg(&local_wav);
    } else {
        let encoder = model_dir.join("encoder.int8.onnx");
        let decoder = model_dir.join("decoder.int8.onnx");
        let joiner = model_dir.join("joiner.int8.onnx");
        cmd.arg(format!("--encoder={}", encoder.display()))
            .arg(format!("--decoder={}", decoder.display()))
            .arg(format!("--joiner={}", joiner.display()))
            .arg(format!("--tokens={}", tokens.display()))
            .arg("--model-type=nemo_transducer")
            .arg(&local_wav);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("Parakeet ランタイム実行失敗: {e}"))?;
    if should_cleanup {
        let _ = fs::remove_file(&local_wav);
    }
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Parakeet 文字起こしエラー: {stderr}"));
    }
    let raw_out = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = strip_sense_voice_tags(&raw_out);
    let seg = TranscriptSegment {
        id: Uuid::new_v4().to_string(),
        start_ms: 0,
        end_ms: 1000,
        speaker: String::new(),
        text: if stdout.is_empty() {
            "（発話が検出されませんでした）".to_string()
        } else {
            stdout
        },
    };
    Ok((vec![seg], false, model.name))
}

pub(super) async fn transcribe_local_qwen(
    wav_path: &Path,
    settings: &AppSettings,
    dictionary: &[DictionaryEntry],
    model: AsrModelInfo,
) -> Result<(Vec<TranscriptSegment>, bool, String), String> {
    let (local_wav, should_cleanup) = ensure_local_wav(wav_path).await?;
    let cli = resolve_parakeet_cli(&settings.parakeet_cli_path).ok_or_else(|| {
        if should_cleanup {
            let _ = fs::remove_file(&local_wav);
        }
        "Qwen3-ASR 実行ランタイム（sherpa-onnx-offline）が未設定です。設定＞音声認識から導入してください。"
            .to_string()
    })?;
    let model_dir = storage::models_dir().join(&model.filename);
    if !model_dir.exists() {
        if should_cleanup {
            let _ = fs::remove_file(&local_wav);
        }
        return Err(format!(
            "Qwen3-ASR モデルフォルダ（{}）が見つかりません。設定＞音声認識からモデルをダウンロードしてください。",
            model_dir.display()
        ));
    }
    let conv_frontend = model_dir.join("conv_frontend.onnx");
    let encoder = model_dir.join("encoder.int8.onnx");
    let decoder = model_dir.join("decoder.int8.onnx");
    let tokenizer = model_dir.join("tokenizer");
    let mut cmd = Command::new(cli);
    configure_bg_command(&mut cmd);
    cmd.arg(format!("--qwen3-asr-conv-frontend={}", conv_frontend.display()))
        .arg(format!("--qwen3-asr-encoder={}", encoder.display()))
        .arg(format!("--qwen3-asr-decoder={}", decoder.display()))
        .arg(format!("--qwen3-asr-tokenizer={}", tokenizer.display()));
    let hotwords = dictionary
        .iter()
        .map(|d| d.term.trim())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(",");
    if !hotwords.is_empty() {
        cmd.arg(format!("--qwen3-asr-hotwords={hotwords}"));
    }
    cmd.arg(&local_wav);
    let output = cmd
        .output()
        .map_err(|e| format!("Qwen3-ASR 実行失敗: {e}"))?;
    if should_cleanup {
        let _ = fs::remove_file(&local_wav);
    }
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Qwen3-ASR 文字起こしエラー: {stderr}"));
    }
    let raw_out = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let text = strip_sense_voice_tags(&raw_out);
    let seg = TranscriptSegment {
        id: Uuid::new_v4().to_string(),
        start_ms: 0,
        end_ms: 1000,
        speaker: String::new(),
        text: if text.is_empty() {
            "（発話が検出されませんでした）".to_string()
        } else {
            text
        },
    };
    Ok((vec![seg], false, model.name))
}

pub(super) fn summarize_whisper_stderr(raw: &str) -> String {
    let noise = [
        "whisper_init",
        "loading model",
        "whisper_model_load",
        "ggml_",
        "system_info",
        "main: processing",
        "WHISPER :",
        "whisper.cpp",
    ];
    let detail = raw
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| !noise.iter().any(|n| line.contains(n)))
        .collect::<Vec<_>>()
        .join("\n");
    let trimmed: String = detail.chars().rev().take(400).collect::<Vec<_>>().into_iter().rev().collect();
    if trimmed.trim().is_empty() {
        "音声ファイルを読み込めなかったか、文字起こし処理に失敗しました。".to_string()
    } else {
        format!("音声ファイルの読み込みまたは文字起こしに失敗しました: {}", trimmed.trim())
    }
}

pub async fn prewarm_whisper_server(settings: &AppSettings) {
    let models = list_models(settings);
    let Some(model) = models
        .into_iter()
        .find(|m| m.id == settings.active_asr_model_id)
    else {
        return;
    };
    if model.provider != AsrProviderKind::LocalWhisper {
        return;
    }
    let Some(server_bin) =
        crate::whisper_server::resolve_whisper_server(&settings.whisper_cli_path)
    else {
        return;
    };
    let model_path = storage::models_dir().join(&model.filename);
    if !model_path.exists() {
        return;
    }
    let whisper_lang = if model.id.starts_with("kotoba-whisper") || settings.language.is_empty() {
        "ja"
    } else {
        &settings.language
    };
    crate::whisper_server::prewarm(&server_bin, &model_path, whisper_lang, settings.enable_gpu_asr)
        .await;
}

pub fn transcribe_chunk_sync(
    chunk_wav: &Path,
    settings: &AppSettings,
    dictionary: &[DictionaryEntry],
) -> Result<String, String> {
    let models = list_models(settings);
    let model = models
        .into_iter()
        .find(|m| m.id == settings.active_asr_model_id)
        .ok_or_else(|| "ASRモデルが見つかりません".to_string())?;
    if !model.is_local || !model.supports_realtime {
        return Ok(String::new());
    }

    let prompt_terms: Vec<String> = dictionary.iter().map(|d| d.term.clone()).collect();
    let prompt_hint = prompt_terms.join("、");

    match model.provider {
        AsrProviderKind::LocalWhisper => {
            let cli = resolve_whisper_cli(&settings.whisper_cli_path)
                .ok_or_else(|| "whisper-cli 未設定".to_string())?;
            let model_path = storage::models_dir().join(&model.filename);
            if !model_path.exists() {
                return Err(format!(
                    "モデルファイル（{}）が未取得です。設定＞音声認識からダウンロードしてください。",
                    model.filename
                ));
            }
            let out_base = chunk_wav.with_extension("chunk_out");
            let whisper_lang = if model.id.starts_with("kotoba-whisper") || settings.language.is_empty() {
                "ja"
            } else {
                &settings.language
            };
            let effective_prompt = if !prompt_hint.is_empty() {
                if whisper_lang == "ja" {
                    format!("以下は日本語の会話です。用語: {prompt_hint}")
                } else {
                    prompt_hint.clone()
                }
            } else if whisper_lang == "ja" {
                "こんにちは。本日の会議を始めます。".to_string()
            } else {
                String::new()
            };
            let threads = std::thread::available_parallelism()
                .map(|n| n.get().clamp(2, 8))
                .unwrap_or(4);
            let build_chunk_cmd = |no_gpu: bool| {
                let mut c = Command::new(&cli);
                configure_bg_command(&mut c);
                c.arg("-m")
                    .arg(&model_path)
                    .arg("-f")
                    .arg(chunk_wav)
                    .arg("-nt")
                    .arg("-np")
                    .arg("-t")
                    .arg(threads.to_string())
                    .arg("-l")
                    .arg(whisper_lang)
                    .arg("-of")
                    .arg(&out_base)
                    .arg("-otxt");
                if no_gpu {
                    c.arg("-ng");
                }
                if !effective_prompt.is_empty() {
                    c.arg("--prompt").arg(&effective_prompt);
                }
                c
            };
            let mut output = build_chunk_cmd(!settings.enable_gpu_asr)
                .output()
                .map_err(|e| format!("チャンク文字起こし失敗: {e}"))?;
            if !output.status.success() && settings.enable_gpu_asr {
                output = build_chunk_cmd(true)
                    .output()
                    .map_err(|e| format!("チャンク文字起こし失敗: {e}"))?;
            }
            let txt_path = PathBuf::from(format!("{}.txt", out_base.to_string_lossy()));
            let text = if txt_path.exists() {
                let s = fs::read_to_string(&txt_path).unwrap_or_default();
                let _ = fs::remove_file(&txt_path);
                s
            } else {
                String::from_utf8_lossy(&output.stdout).to_string()
            };
            Ok(text.trim().to_string())
        }
        AsrProviderKind::LocalParakeet => {
            let cli = resolve_parakeet_cli(&settings.parakeet_cli_path)
                .ok_or_else(|| "sherpa-onnx-offline 未設定".to_string())?;
            let model_dir = storage::models_dir().join(&model.filename);
            if !model_dir.exists() {
                return Ok(String::new());
            }
            let ctc_model = model_dir.join("model.int8.onnx");
            let tokens = model_dir.join("tokens.txt");
            let mut cmd = Command::new(cli);
            configure_bg_command(&mut cmd);
            if model.id == "sense-voice-int8-ja" {
                let sv_lang = match settings.language.as_str() {
                    "en" => "en",
                    "auto" => "auto",
                    _ => "ja",
                };
                cmd.arg(format!("--sense-voice-model={}", ctc_model.display()))
                    .arg("--sense-voice-use-itn=1")
                    .arg(format!("--sense-voice-language={sv_lang}"))
                    .arg(format!("--tokens={}", tokens.display()))
                    .arg(chunk_wav);
            } else if ctc_model.exists() {
                cmd.arg(format!("--nemo-ctc-model={}", ctc_model.display()))
                    .arg(format!("--tokens={}", tokens.display()))
                    .arg(chunk_wav);
            } else {
                return Ok(String::new());
            }
            let output = cmd
                .output()
                .map_err(|e| format!("チャンク推論失敗: {e}"))?;
            let raw = format!(
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            Ok(strip_sense_voice_tags(&raw))
        }
        AsrProviderKind::LocalQwen => {
            let cli = resolve_parakeet_cli(&settings.parakeet_cli_path)
                .ok_or_else(|| "sherpa-onnx-offline 未設定".to_string())?;
            let model_dir = storage::models_dir().join(&model.filename);
            if !model_dir.exists() {
                return Ok(String::new());
            }
            let conv_frontend = model_dir.join("conv_frontend.onnx");
            let encoder = model_dir.join("encoder.int8.onnx");
            let decoder = model_dir.join("decoder.int8.onnx");
            let tokenizer = model_dir.join("tokenizer");
            let mut cmd = Command::new(cli);
            configure_bg_command(&mut cmd);
            cmd.arg(format!("--qwen3-asr-conv-frontend={}", conv_frontend.display()))
                .arg(format!("--qwen3-asr-encoder={}", encoder.display()))
                .arg(format!("--qwen3-asr-decoder={}", decoder.display()))
                .arg(format!("--qwen3-asr-tokenizer={}", tokenizer.display()))
                .arg(chunk_wav);
            let output = cmd
                .output()
                .map_err(|e| format!("チャンク推論失敗: {e}"))?;
            let raw = format!(
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            Ok(strip_sense_voice_tags(&raw))
        }
        _ => Ok(String::new()),
    }
}
