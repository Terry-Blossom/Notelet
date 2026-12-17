use crate::models::{AppSettings, AsrModelInfo, AsrProviderKind, DictionaryEntry, TranscriptSegment};
use crate::secrets;
use crate::storage;
use base64::Engine;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use tauri::Emitter;
use uuid::Uuid;

#[path = "asr/gpu.rs"]
mod gpu;
#[path = "asr/silence.rs"]
mod silence;
mod cloud;
mod stepfun;

pub use gpu::detect_gpu_capabilities;
pub use silence::trim_long_silence_wav;

pub use cloud::{list_cloud_asr_models, test_cloud_asr_connection};
pub(crate) use stepfun::{
    classify_live_transcribe_error, format_reqwest_error, LiveChunkQueue, PendingLiveChunk,
};
mod cloud_providers;
mod deepgram;
mod notelet_server;
mod runtime;
mod soniox;
mod whisper;

pub use runtime::{
    download_whisper_model, install_runtime_binary, resolve_installed_whisper_runtime,
    resolve_parakeet_cli, resolve_whisper_cli, whisper_runtime_dest_dir,
};
pub use soniox::{
    is_soniox_transient_disconnect, normalize_soniox_rt_model, run_soniox_realtime_session,
    transcribe_soniox_realtime_wav, SonioxRealtimeSessionResult, SonioxStreamMsg,
};
pub use whisper::{prewarm_whisper_server, transcribe_chunk_sync};

use runtime::ensure_local_wav;
#[cfg(test)]
use cloud_providers::google_stt_language_code;
#[cfg(test)]
use runtime::{extract_zip_safely, parse_sha256_digest, pinned_runtime_sha256};
#[cfg(test)]
use soniox::normalize_soniox_async_model;

static STEPFUN_USE_CN_ENDPOINT: AtomicBool = AtomicBool::new(false);

fn cloud_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(stepfun::build_cloud_http_client)
}

use gpu::configure_bg_command;

mod futures_util_stub {
    // reqwest::Response::chunk() を使うため追加依存不要
}

pub fn list_models(settings: &AppSettings) -> Vec<AsrModelInfo> {
    let models_dir = storage::models_dir();
    let whisper_cli_ok = crate::whisper_server::resolve_whisper_server(&settings.whisper_cli_path).is_some()
        || resolve_whisper_cli(&settings.whisper_cli_path).is_some();
    let parakeet_cli_ok = resolve_parakeet_cli(&settings.parakeet_cli_path).is_some();

    let parakeet_arch_ok = cfg!(any(target_arch = "x86_64", target_arch = "aarch64"));
    let parakeet_reason = if !parakeet_arch_ok {
        Some("現在のCPUアーキテクチャは Parakeet ONNX ランタイムに未対応です（x86_64 / arm64 が必要）。".to_string())
    } else if !parakeet_cli_ok {
        Some("Parakeet 実行ランタイム（sherpa-onnx-offline）が未設定です。設定画面でランタイムパスを指定してください。".to_string())
    } else {
        None
    };

    let whisper_reason = if !whisper_cli_ok {
        Some("whisper-cli（whisper.cpp）が見つかりません。設定画面でパスを指定するか導入してください。".to_string())
    } else {
        None
    };

    let has_openai =
        secrets::has_secret("openai_api_key") || secrets::has_secret("llm_openai_api_key");
    let has_deepgram = secrets::has_secret("deepgram_api_key");
    let has_groq = secrets::has_secret("groq_api_key");
    let has_stepfun = secrets::has_secret("stepfun_api_key");
    let has_google_stt = secrets::has_secret("google_stt_api_key");
    let has_google_ai_studio = secrets::has_secret("google_ai_studio_api_key")
        || secrets::has_secret("llm_gemini_api_key");
    let has_soniox = secrets::has_secret("soniox_api_key");

    vec![
        AsrModelInfo {
            id: "whisper-small-q5".to_string(),
            name: "Whisper Small Q5_1 (推奨・軽量日本語)".to_string(),
            provider: AsrProviderKind::LocalWhisper,
            is_local: true,
            languages: vec!["日本語".into(), "英語".into(), "多言語(自動判定)".into()],
            environment: "ローカル CPU (whisper.cpp)".into(),
            memory_mb: 850,
            license: "MIT (OpenAI Whisper / whisper.cpp)".into(),
            size_mb: 181,
            download_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin".into(),
            filename: "ggml-small-q5_1.bin".into(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: whisper_cli_ok,
            compatibility_reason: whisper_reason.clone(),
            installed: models_dir.join("ggml-small-q5_1.bin").exists(),
            data_handling: "音声は外部送信されず、PC内のみで処理されます。".into(),
        },
        AsrModelInfo {
            id: "kotoba-whisper-v2-q5".to_string(),
            name: "Kotoba-Whisper v2.0 Q5_0 (日本語特化チューニング)".to_string(),
            provider: AsrProviderKind::LocalWhisper,
            is_local: true,
            languages: vec!["日本語".into()],
            environment: "ローカル CPU / GPU (whisper.cpp)".into(),
            memory_mb: 1500,
            license: "Apache-2.0 (kotoba-tech)".into(),
            size_mb: 538,
            download_url: "https://huggingface.co/kotoba-tech/kotoba-whisper-v2.0-ggml/resolve/main/ggml-kotoba-whisper-v2.0-q5_0.bin".into(),
            filename: "ggml-kotoba-whisper-v2.0-q5_0.bin".into(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: whisper_cli_ok,
            compatibility_reason: whisper_reason.clone(),
            installed: models_dir.join("ggml-kotoba-whisper-v2.0-q5_0.bin").exists(),
            data_handling: "音声は外部送信されず、PC内のみで処理されます。".into(),
        },
        AsrModelInfo {
            id: "whisper-large-v3-turbo-q5".to_string(),
            name: "Whisper Large v3 Turbo Q5_0 (高精度・バランス)".to_string(),
            provider: AsrProviderKind::LocalWhisper,
            is_local: true,
            languages: vec!["日本語".into(), "英語".into(), "多言語(自動判定)".into()],
            environment: "ローカル CPU / GPU (whisper.cpp)".into(),
            memory_mb: 1800,
            license: "MIT (OpenAI Whisper / whisper.cpp)".into(),
            size_mb: 547,
            download_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin".into(),
            filename: "ggml-large-v3-turbo-q5_0.bin".into(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: whisper_cli_ok,
            compatibility_reason: whisper_reason.clone(),
            installed: models_dir.join("ggml-large-v3-turbo-q5_0.bin").exists(),
            data_handling: "音声は外部送信されず、PC内のみで処理されます。".into(),
        },
        AsrModelInfo {
            id: "kotoba-whisper-v2".to_string(),
            name: "Kotoba-Whisper v2.0 (FP16・日本語特化上位)".to_string(),
            provider: AsrProviderKind::LocalWhisper,
            is_local: true,
            languages: vec!["日本語".into()],
            environment: "ローカル CPU / GPU (whisper.cpp)".into(),
            memory_mb: 2800,
            license: "Apache-2.0 (kotoba-tech)".into(),
            size_mb: 1449,
            download_url: "https://huggingface.co/kotoba-tech/kotoba-whisper-v2.0-ggml/resolve/main/ggml-kotoba-whisper-v2.0.bin".into(),
            filename: "ggml-kotoba-whisper-v2.0.bin".into(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: whisper_cli_ok,
            compatibility_reason: whisper_reason.clone(),
            installed: models_dir.join("ggml-kotoba-whisper-v2.0.bin").exists(),
            data_handling: "音声は外部送信されず、PC内のみで処理されます。".into(),
        },
        AsrModelInfo {
            id: "whisper-large-v3-turbo".to_string(),
            name: "Whisper Large v3 Turbo (FP16・高精度)".to_string(),
            provider: AsrProviderKind::LocalWhisper,
            is_local: true,
            languages: vec!["日本語".into(), "英語".into(), "多言語(自動判定)".into()],
            environment: "ローカル CPU / GPU (whisper.cpp)".into(),
            memory_mb: 3000,
            license: "MIT (OpenAI Whisper / whisper.cpp)".into(),
            size_mb: 1549,
            download_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo.bin".into(),
            filename: "ggml-large-v3-turbo.bin".into(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: whisper_cli_ok,
            compatibility_reason: whisper_reason.clone(),
            installed: models_dir.join("ggml-large-v3-turbo.bin").exists(),
            data_handling: "音声は外部送信されず、PC内のみで処理されます。".into(),
        },
        AsrModelInfo {
            id: "whisper-large-v3-q5".to_string(),
            name: "Whisper Large v3 Q5_0 (フルモデル・高精度)".to_string(),
            provider: AsrProviderKind::LocalWhisper,
            is_local: true,
            languages: vec!["日本語".into(), "英語".into(), "多言語(自動判定)".into()],
            environment: "ローカル CPU / GPU (whisper.cpp)".into(),
            memory_mb: 2400,
            license: "MIT (OpenAI Whisper / whisper.cpp)".into(),
            size_mb: 1031,
            download_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-q5_0.bin".into(),
            filename: "ggml-large-v3-q5_0.bin".into(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: whisper_cli_ok,
            compatibility_reason: whisper_reason.clone(),
            installed: models_dir.join("ggml-large-v3-q5_0.bin").exists(),
            data_handling: "音声は外部送信されず、PC内のみで処理されます。".into(),
        },
        AsrModelInfo {
            id: "whisper-large-v3".to_string(),
            name: "Whisper Large v3 (FP16・最高精度)".to_string(),
            provider: AsrProviderKind::LocalWhisper,
            is_local: true,
            languages: vec!["日本語".into(), "英語".into(), "多言語(自動判定)".into()],
            environment: "ローカル CPU / GPU (whisper.cpp)".into(),
            memory_mb: 4800,
            license: "MIT (OpenAI Whisper / whisper.cpp)".into(),
            size_mb: 2952,
            download_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3.bin".into(),
            filename: "ggml-large-v3.bin".into(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: whisper_cli_ok,
            compatibility_reason: whisper_reason,
            installed: models_dir.join("ggml-large-v3.bin").exists(),
            data_handling: "音声は外部送信されず、PC内のみで処理されます。".into(),
        },
        AsrModelInfo {
            id: "sense-voice-int8-ja".to_string(),
            name: "SenseVoice INT8 (日本語・超高速リアルタイム)".to_string(),
            provider: AsrProviderKind::LocalParakeet,
            is_local: true,
            languages: vec!["日本語".into(), "英語".into(), "中国語".into(), "韓国語".into()],
            environment: "ローカル ONNX Runtime / sherpa-onnx (x86_64 / arm64)".into(),
            memory_mb: 600,
            license: "FunAudioLLM / Apache-2.0 (sherpa-onnx)".into(),
            size_mb: 228,
            download_url: "https://huggingface.co/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main".into(),
            filename: "sense-voice-zh-en-ja-ko-yue-int8".into(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: parakeet_arch_ok && parakeet_cli_ok,
            compatibility_reason: parakeet_reason.clone(),
            installed: models_dir.join("sense-voice-zh-en-ja-ko-yue-int8").join("model.int8.onnx").exists()
                && models_dir.join("sense-voice-zh-en-ja-ko-yue-int8").join("tokens.txt").exists(),
            data_handling: "音声は外部送信されず、PC内のみで処理されます。".into(),
        },
        AsrModelInfo {
            id: "parakeet-tdt-ctc-0.6b-ja".to_string(),
            name: "NVIDIA Parakeet TDT/CTC 0.6B 日本語 (INT8 ONNX)".to_string(),
            provider: AsrProviderKind::LocalParakeet,
            is_local: true,
            languages: vec!["日本語（句読点対応）".into()],
            environment: "ローカル ONNX Runtime / sherpa-onnx (x86_64 / arm64)".into(),
            memory_mb: 1600,
            license: "CC-BY-4.0 (NVIDIA) / Apache-2.0 (sherpa-onnx)".into(),
            size_mb: 625,
            download_url: "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt_ctc-0.6b-ja-35000-int8/resolve/main".into(),
            filename: "parakeet-tdt_ctc-0.6b-ja".into(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: parakeet_arch_ok && parakeet_cli_ok,
            compatibility_reason: parakeet_reason.clone(),
            installed: models_dir.join("parakeet-tdt_ctc-0.6b-ja").join("model.int8.onnx").exists()
                && models_dir.join("parakeet-tdt_ctc-0.6b-ja").join("tokens.txt").exists(),
            data_handling: "音声は外部送信されず、PC内のみで処理されます。".into(),
        },
        AsrModelInfo {
            id: "qwen3-asr-0.6b".to_string(),
            name: "Qwen3-ASR 0.6B (軽量・多言語リアルタイム)".to_string(),
            provider: AsrProviderKind::LocalQwen,
            is_local: true,
            languages: vec!["日本語".into(), "英語".into(), "多言語(自動判定)".into()],
            environment: "ローカル ONNX Runtime / sherpa-onnx (x86_64 / arm64)".into(),
            memory_mb: 1500,
            license: "Apache-2.0 (Alibaba Qwen / sherpa-onnx)".into(),
            size_mb: 850,
            download_url: "https://huggingface.co/csukuangfj2/sherpa-onnx-qwen3-asr-0.6B-int8-2026-03-25/resolve/main".into(),
            filename: "sherpa-onnx-qwen3-asr-0.6B-int8".into(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: parakeet_arch_ok && parakeet_cli_ok,
            compatibility_reason: parakeet_reason.clone(),
            installed: models_dir.join("sherpa-onnx-qwen3-asr-0.6B-int8").join("conv_frontend.onnx").exists()
                && models_dir.join("sherpa-onnx-qwen3-asr-0.6B-int8").join("encoder.int8.onnx").exists()
                && models_dir.join("sherpa-onnx-qwen3-asr-0.6B-int8").join("decoder.int8.onnx").exists()
                && models_dir.join("sherpa-onnx-qwen3-asr-0.6B-int8").join("tokenizer").join("vocab.json").exists(),
            data_handling: "音声は外部送信されず、PC内のみで処理されます。".into(),
        },
        AsrModelInfo {
            id: "qwen3-asr-1.7b".to_string(),
            name: "Qwen3-ASR 1.7B (最高精度・52言語/方言対応)".to_string(),
            provider: AsrProviderKind::LocalQwen,
            is_local: true,
            languages: vec!["日本語".into(), "英語".into(), "多言語(自動判定)".into()],
            environment: "ローカル ONNX Runtime / sherpa-onnx (x86_64 / arm64)".into(),
            memory_mb: 3600,
            license: "Apache-2.0 (Alibaba Qwen / sherpa-onnx)".into(),
            size_mb: 1900,
            download_url: "https://huggingface.co/thieunv-asilla/sherpa-onnx-qwen3-asr-1.7B-int8/resolve/main".into(),
            filename: "sherpa-onnx-qwen3-asr-1.7B-int8".into(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: parakeet_arch_ok && parakeet_cli_ok,
            compatibility_reason: parakeet_reason,
            installed: models_dir.join("sherpa-onnx-qwen3-asr-1.7B-int8").join("conv_frontend.onnx").exists()
                && models_dir.join("sherpa-onnx-qwen3-asr-1.7B-int8").join("encoder.int8.onnx").exists()
                && models_dir.join("sherpa-onnx-qwen3-asr-1.7B-int8").join("decoder.int8.onnx").exists()
                && models_dir.join("sherpa-onnx-qwen3-asr-1.7B-int8").join("tokenizer").join("vocab.json").exists(),
            data_handling: "音声は外部送信されず、PC内のみで処理されます。".into(),
        },
        AsrModelInfo {
            id: "openai-gpt-transcribe".to_string(),
            name: "OpenAI GPT-Transcribe (クラウド・最新推奨)".to_string(),
            provider: AsrProviderKind::CloudOpenAi,
            is_local: false,
            languages: vec!["日本語".into(), "英語".into(), "多言語(自動判定)".into()],
            environment: "クラウド API (api.openai.com)".into(),
            memory_mb: 0,
            license: "商用 API (OpenAI 利用規約)".into(),
            size_mb: 0,
            download_url: String::new(),
            filename: String::new(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: has_openai,
            compatibility_reason: if has_openai {
                None
            } else {
                Some("OpenAI APIキーが未設定です。".into())
            },
            installed: true,
            data_handling: "録音音声ファイルを api.openai.com (gpt-transcribe) に送信します。".into(),
        },
        AsrModelInfo {
            id: "openai-whisper-1".to_string(),
            name: "OpenAI Whisper-1 (クラウド・旧世代)".to_string(),
            provider: AsrProviderKind::CloudOpenAi,
            is_local: false,
            languages: vec!["日本語".into(), "英語".into(), "多言語(自動判定)".into()],
            environment: "クラウド API (api.openai.com)".into(),
            memory_mb: 0,
            license: "商用 API (OpenAI 利用規約)".into(),
            size_mb: 0,
            download_url: String::new(),
            filename: String::new(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: has_openai,
            compatibility_reason: if has_openai {
                None
            } else {
                Some("OpenAI APIキーが未設定です。".into())
            },
            installed: true,
            data_handling: "録音音声ファイルを api.openai.com に送信します。API経由のデータは既定で学習に使用されません（要アカウント設定確認）。".into(),
        },
        AsrModelInfo {
            id: "deepgram-nova-3".to_string(),
            name: "Deepgram Nova-3 (クラウド・最新推奨・話者識別)".to_string(),
            provider: AsrProviderKind::CloudDeepgram,
            is_local: false,
            languages: vec!["日本語".into(), "英語".into(), "多言語(自動判定)".into()],
            environment: "クラウド API (api.deepgram.com)".into(),
            memory_mb: 0,
            license: "商用 API (Deepgram 利用規約)".into(),
            size_mb: 0,
            download_url: String::new(),
            filename: String::new(),
            supports_realtime: true,
            supports_diarization: true,
            is_compatible: has_deepgram,
            compatibility_reason: if has_deepgram {
                None
            } else {
                Some("Deepgram APIキーが未設定です。".into())
            },
            installed: true,
            data_handling: "録音音声ファイルを api.deepgram.com (nova-3) に送信し、自動話者識別付きで文字起こしします。".into(),
        },
        AsrModelInfo {
            id: "deepgram-nova-2".to_string(),
            name: "Deepgram Nova-2 (クラウド・話者識別対応)".to_string(),
            provider: AsrProviderKind::CloudDeepgram,
            is_local: false,
            languages: vec!["日本語".into(), "英語".into(), "多言語(自動判定)".into()],
            environment: "クラウド API (api.deepgram.com)".into(),
            memory_mb: 0,
            license: "商用 API (Deepgram 利用規約)".into(),
            size_mb: 0,
            download_url: String::new(),
            filename: String::new(),
            supports_realtime: true,
            supports_diarization: true,
            is_compatible: has_deepgram,
            compatibility_reason: if has_deepgram {
                None
            } else {
                Some("Deepgram APIキーが未設定です。".into())
            },
            installed: true,
            data_handling: "録音音声ファイルを api.deepgram.com に送信し、自動話者識別付きで文字起こしします。".into(),
        },
        AsrModelInfo {
            id: "groq-whisper-large-v3-turbo".to_string(),
            name: "Groq Whisper Large v3 Turbo (クラウド・高速)".to_string(),
            provider: AsrProviderKind::CloudGroq,
            is_local: false,
            languages: vec!["日本語".into(), "英語".into(), "多言語(自動判定)".into()],
            environment: "クラウド API (api.groq.com)".into(),
            memory_mb: 0,
            license: "商用 API (Groq 利用規約)".into(),
            size_mb: 0,
            download_url: String::new(),
            filename: String::new(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: has_groq,
            compatibility_reason: if has_groq {
                None
            } else {
                Some("Groq APIキーが未設定です。".into())
            },
            installed: true,
            data_handling: "録音音声ファイルを api.groq.com に送信して高速処理します。".into(),
        },
        AsrModelInfo {
            id: "stepfun-stepaudio-3-asr-max".to_string(),
            name: "StepFun StepAudio 3 ASR Max (クラウド・多言語/日本語対応)".to_string(),
            provider: AsrProviderKind::CloudStepFun,
            is_local: false,
            languages: vec![
                "日本語".into(),
                "英語".into(),
                "中国語".into(),
                "韓国語".into(),
                "多言語(自動判定)".into(),
            ],
            environment: "クラウド API (api.stepfun.ai / api.stepfun.com)".into(),
            memory_mb: 0,
            license: "商用 API (StepFun 利用規約)".into(),
            size_mb: 0,
            download_url: String::new(),
            filename: String::new(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: has_stepfun,
            compatibility_reason: if has_stepfun {
                None
            } else {
                Some("StepFun APIキーが未設定です。".into())
            },
            installed: true,
            data_handling: "録音音声ファイルを StepFun API (stepaudio-3-asr-max) に送信します。日本語を含む多言語の文脈認識・リアルタイム文字起こしに対応。".into(),
        },
        AsrModelInfo {
            id: "stepfun-stepaudio-2.5-asr".to_string(),
            name: "StepFun StepAudio 2.5 ASR (クラウド・超高速)".to_string(),
            provider: AsrProviderKind::CloudStepFun,
            is_local: false,
            languages: vec![
                "日本語".into(),
                "英語".into(),
                "中国語".into(),
                "多言語(自動判定)".into(),
            ],
            environment: "クラウド API (api.stepfun.ai / api.stepfun.com)".into(),
            memory_mb: 0,
            license: "商用 API (StepFun 利用規約)".into(),
            size_mb: 0,
            download_url: String::new(),
            filename: String::new(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: has_stepfun,
            compatibility_reason: if has_stepfun {
                None
            } else {
                Some("StepFun APIキーが未設定です。".into())
            },
            installed: true,
            data_handling: "録音音声ファイルを StepFun API に送信します（2.5は中英特化のため、日本語設定時は多言語対応の stepaudio-3-asr-max へ自動ルーティングします）。".into(),
        },
        AsrModelInfo {
            id: "google-cloud-stt".to_string(),
            name: "Google Cloud Speech-to-Text (クラウド・多言語)".to_string(),
            provider: AsrProviderKind::CloudGoogleStt,
            is_local: false,
            languages: vec![
                "日本語".into(),
                "英語".into(),
                "多言語(自動判定)".into(),
            ],
            environment: "クラウド API (speech.googleapis.com)".into(),
            memory_mb: 0,
            license: "商用 API (Google Cloud 利用規約)".into(),
            size_mb: 0,
            download_url: String::new(),
            filename: String::new(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: has_google_stt,
            compatibility_reason: if has_google_stt {
                None
            } else {
                Some("Google Cloud APIキーが未設定です。".into())
            },
            installed: true,
            data_handling: "録音音声ファイルを Google Cloud Speech-to-Text API (speech.googleapis.com) に送信して文字起こしします。".into(),
        },
        AsrModelInfo {
            id: "google-ai-studio-gemini-3.8-flash".to_string(),
            name: "Gemini 3.8 Flash (Google AI Studio・最新推奨)".to_string(),
            provider: AsrProviderKind::CloudGoogleAiStudio,
            is_local: false,
            languages: vec![
                "日本語".into(),
                "英語".into(),
                "多言語(自動判定)".into(),
            ],
            environment: "クラウド API (generativelanguage.googleapis.com)".into(),
            memory_mb: 0,
            license: "商用 API (Google AI Studio / Gemini)".into(),
            size_mb: 0,
            download_url: String::new(),
            filename: String::new(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: has_google_ai_studio,
            compatibility_reason: if has_google_ai_studio {
                None
            } else {
                Some("Google AI Studio (Gemini) APIキーが未設定です。".into())
            },
            installed: true,
            data_handling: "録音音声ファイルを Google AI Studio Gemini API (gemini-3.8-flash) に送信して文字起こしします。".into(),
        },
        AsrModelInfo {
            id: "google-ai-studio-gemini-3.5-flash-lite".to_string(),
            name: "Gemini 3.5 Flash-Lite (Google AI Studio・高速/低コスト)".to_string(),
            provider: AsrProviderKind::CloudGoogleAiStudio,
            is_local: false,
            languages: vec![
                "日本語".into(),
                "英語".into(),
                "多言語(自動判定)".into(),
            ],
            environment: "クラウド API (generativelanguage.googleapis.com)".into(),
            memory_mb: 0,
            license: "商用 API (Google AI Studio / Gemini)".into(),
            size_mb: 0,
            download_url: String::new(),
            filename: String::new(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: has_google_ai_studio,
            compatibility_reason: if has_google_ai_studio {
                None
            } else {
                Some("Google AI Studio (Gemini) APIキーが未設定です。".into())
            },
            installed: true,
            data_handling: "録音音声ファイルを Google AI Studio Gemini API (gemini-3.5-flash-lite) に送信して文字起こしします。".into(),
        },
        AsrModelInfo {
            id: "soniox-stt-async-v4".to_string(),
            name: "Soniox Async v6 (クラウド・多言語・話者分離)".to_string(),
            provider: AsrProviderKind::CloudSoniox,
            is_local: false,
            languages: vec![
                "日本語".into(),
                "英語".into(),
                "多言語(自動判定)".into(),
            ],
            environment: "クラウド API (api.soniox.com)".into(),
            memory_mb: 0,
            license: "商用 API (Soniox)".into(),
            size_mb: 0,
            download_url: String::new(),
            filename: String::new(),
            supports_realtime: true,
            supports_diarization: true,
            is_compatible: has_soniox,
            compatibility_reason: if has_soniox {
                None
            } else {
                Some("Soniox APIキーが未設定です。".into())
            },
            installed: true,
            data_handling: "録音音声ファイルを Soniox API (api.soniox.com) にアップロードして文字起こし（話者分離対応）し、取得後にリモート一時ファイルを削除します。".into(),
        },
        AsrModelInfo {
            id: "notelet-server-whisper".to_string(),
            name: "Notelet-Server ローカル Whisper (Tailscale)".to_string(),
            provider: AsrProviderKind::NoteletServer,
            is_local: false,
            languages: vec![
                "日本語".into(),
                "英語".into(),
                "多言語(自動判定)".into(),
            ],
            environment: "Notelet-Server (Tailscale / Windows GPU Whisper)".into(),
            memory_mb: 0,
            license: "ローカル (Notelet-Server)".into(),
            size_mb: 0,
            download_url: String::new(),
            filename: String::new(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible: true,
            compatibility_reason: None,
            installed: true,
            data_handling: "設定＞同期 で登録した Notelet-Server (/api/asr/transcribe) へ Tailscale 経由で音声を送信し、Windows 側のローカル whisper-server で文字起こしします。".into(),
        },
    ]
}

pub async fn transcribe_wav(
    wav_path: &Path,
    settings: &AppSettings,
    dictionary: &[DictionaryEntry],
) -> Result<(Vec<TranscriptSegment>, bool, String), String> {
    transcribe_wav_with_progress(wav_path, settings, dictionary, None).await
}

pub async fn transcribe_wav_with_progress(
    wav_path: &Path,
    settings: &AppSettings,
    dictionary: &[DictionaryEntry],
    progress_target: Option<(&tauri::AppHandle, &str)>,
) -> Result<(Vec<TranscriptSegment>, bool, String), String> {
    if !wav_path.exists() {
        return Err("録音された音声ファイルが見つかりません。".to_string());
    }
    let models = list_models(settings);
    let model = models
        .into_iter()
        .find(|m| m.id == settings.active_asr_model_id)
        .ok_or_else(|| "選択中のASRモデルが見つかりません。設定画面でモデルを選択してください。".to_string())?;

    // クラウド自動フォールバック禁止ガード
    if !model.is_local && !settings.allow_cloud_asr {
        return Err(
            "クラウドASRへの送信が許可されていません（設定で明示的に許可した上でクラウドモデルを選択してください）。"
                .to_string(),
        );
    }

    let prompt_terms: Vec<String> = dictionary.iter().map(|d| d.term.clone()).collect();
    let prompt_hint = prompt_terms.join("、");

    // 無音の音声をそのまま推論へ渡すと幻聴テキストが生成されるため、先に発話の有無を確認する。
    if wav_has_no_speech(wav_path) {
        return Ok((Vec::new(), false, model.name));
    }

    // Split large (>12MB) recordings into <=12MB / <=4-minute chunks so Cloud ASR providers
    // (StepFun 50MB limit, OpenAI/Groq 25MB limit, HTTP timeouts) handle multi-hour recordings reliably.
    if !model.is_local
        && model.provider != AsrProviderKind::CloudGoogleStt
        && model.provider != AsrProviderKind::CloudSoniox
    {
        let file_bytes = fs::metadata(wav_path).map(|m| m.len()).unwrap_or(0);
        if file_bytes > 12 * 1024 * 1024 {
            if let Ok((sample_rate, channels, all_samples)) = decode_wav_to_pcm_i16(wav_path) {
                let channels_usize = (channels as usize).max(1);
                let samples_by_time = (sample_rate as usize).max(1) * channels_usize * 240; // max 4 minutes
                let samples_by_size = 6_000_000usize; // ~12MB raw PCM (~16MB base64)
                let samples_per_chunk = samples_by_time
                    .min(samples_by_size)
                    .max((sample_rate as usize).max(1) * channels_usize);
                if all_samples.len() > samples_per_chunk {
                    let temp_dir = storage::app_data_dir().join("temp_recordings");
                    let _ = fs::create_dir_all(&temp_dir);
                    let total_chunks = all_samples.chunks(samples_per_chunk).len().max(1);
                    let mut merged_segments = Vec::new();
                    let mut offset_ms: u64 = 0;
                    let out_spec = hound::WavSpec {
                        channels,
                        sample_rate,
                        bits_per_sample: 16,
                        sample_format: hound::SampleFormat::Int,
                    };
                    for (idx, chunk) in all_samples.chunks(samples_per_chunk).enumerate() {
                        if let Some((app, note_id)) = progress_target {
                            let pct = (20 + ((idx * 70) / total_chunks)) as u8;
                            let _ = app.emit(
                                "asr-transcribe-progress",
                                serde_json::json!({
                                    "note_id": note_id,
                                    "progress": pct,
                                    "label": format!("{} ({}/{})", model.name, idx + 1, total_chunks)
                                }),
                            );
                        }
                        let chunk_path = temp_dir.join(format!("cloud_split_{}_{}.wav", Uuid::new_v4(), idx));
                        if let Ok(mut w) = hound::WavWriter::create(&chunk_path, out_spec) {
                            for &s in chunk {
                                let _ = w.write_sample(s);
                            }
                            let _ = w.finalize();
                        }
                        let res = Box::pin(transcribe_wav_with_progress(
                            &chunk_path,
                            settings,
                            dictionary,
                            None,
                        ))
                        .await;
                        let _ = fs::remove_file(&chunk_path);
                        let (segs, _, _) = res?;
                        for mut seg in segs {
                            seg.start_ms += offset_ms;
                            seg.end_ms += offset_ms;
                            merged_segments.push(seg);
                        }
                        let chunk_frames_len = (chunk.len() / channels_usize) as u64;
                        offset_ms += (chunk_frames_len * 1000) / (sample_rate as u64).max(1);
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
                    return Ok((merged_segments, false, model.name));
                }
            }
        }
    }

    match model.provider {
        AsrProviderKind::LocalWhisper => {
            whisper::transcribe_local_whisper(wav_path, settings, model, prompt_hint).await
        }
        AsrProviderKind::LocalParakeet => {
            whisper::transcribe_local_parakeet(wav_path, settings, model).await
        }
        AsrProviderKind::LocalQwen => {
            whisper::transcribe_local_qwen(wav_path, settings, dictionary, model).await
        }
        AsrProviderKind::CloudOpenAi | AsrProviderKind::CloudGroq => {
            cloud_providers::transcribe_openai_or_groq(
                wav_path,
                settings,
                model,
                prompt_hint,
                progress_target,
            )
            .await
        }
        AsrProviderKind::CloudStepFun => {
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
            let res = stepfun::transcribe_stepfun_wav(
                cloud_http_client(),
                wav_path,
                settings,
                &model,
                None,
            )
            .await;
            if res.is_ok() {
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
            }
            res
        }
        AsrProviderKind::CloudDeepgram => {
            deepgram::transcribe_deepgram(wav_path, settings, model, progress_target).await
        }
        AsrProviderKind::CloudGoogleStt => {
            cloud_providers::transcribe_google_stt(
                wav_path,
                settings,
                dictionary,
                model,
                progress_target,
            )
            .await
        }
        AsrProviderKind::CloudGoogleAiStudio => {
            cloud_providers::transcribe_google_ai_studio(wav_path, settings, model, prompt_hint)
                .await
        }
        AsrProviderKind::NoteletServer => {
            notelet_server::transcribe_notelet_server(
                wav_path,
                settings,
                model,
                prompt_hint,
                progress_target,
            )
            .await
        }
        AsrProviderKind::CloudSoniox => {
            soniox::transcribe_soniox_async(
                wav_path,
                settings,
                dictionary,
                model,
                progress_target,
            )
            .await
        }
    }
}

fn contains_japanese_kana(text: &str) -> bool {
    text.chars()
        .any(|c| ('\u{3040}'..='\u{309F}').contains(&c) || ('\u{30A0}'..='\u{30FF}').contains(&c))
}

/// 日本語認識モード時に、StepFun などが無音や短い発話を中国語文として誤認識した出力を検出する。
/// ひらがな・カタカナを1文字も含まないテキストのうち、日本語の新字体・常用漢字と重複しない
/// 簡体字・中国語特有の頻出文字を含むもののみを誤認識とみなす。
fn is_likely_chinese_misrecognition(text: &str) -> bool {
    if contains_japanese_kana(text) {
        return false;
    }
    const ZH_MARKERS: &[char] = &[
        '这', '那', '们', '什', '么', '吗', '呢', '啊', '呀', '哦', '嗯', '对', '说', '话',
        '请', '谢', '没', '还', '就', '个', '为', '过', '听', '你', '哪', '怎', '样',
        '并', '让', '给', '从', '您', '咱', '啥', '咋', '嘛', '呗', '啦', '咯', '嘞', '语', '读',
        '记', '计', '设', '议', '证', '评', '识', '认', '调', '谈', '论', '讲', '许', '译', '试',
        '误', '课', '谁', '词', '诉', '详', '访', '订', '讨', '训', '讯', '诚', '该', '诸', '诺',
        '谱', '谨', '时', '间', '门', '开', '闭', '问', '闻', '阅', '阁', '关', '发', '电', '录',
        '进', '远', '连', '运', '达', '违', '选', '适', '迟', '遗', '边', '邻', '经', '结', '线',
        '级', '组', '织', '维', '续', '约', '统', '总', '绝', '终', '细', '绘', '纪', '纯', '纳',
        '纸', '练', '编', '缩', '综', '绿', '缓', '缘', '继', '绩', '红', '网', '罗', '实', '际',
        '动', '机', '构', '题', '页', '顺', '须', '领', '额', '颜', '愿', '类', '预', '频', '顶',
        '项', '顾',
    ];
    text.chars().any(|c| ZH_MARKERS.contains(&c))
}

fn normalize_simplified_to_jp_shinjitai(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '说' => '説',
            '话' => '話',
            '语' => '語',
            '读' => '読',
            '记' => '記',
            '计' => '計',
            '设' => '設',
            '议' => '議',
            '证' => '証',
            '评' => '評',
            '识' => '識',
            '认' => '認',
            '请' => '請',
            '谢' => '謝',
            '调' => '調',
            '谈' => '談',
            '论' => '論',
            '讲' => '講',
            '许' => '許',
            '译' => '訳',
            '试' => '試',
            '误' => '誤',
            '课' => '課',
            '谁' => '誰',
            '词' => '詞',
            '诉' => '訴',
            '详' => '詳',
            '访' => '訪',
            '订' => '訂',
            '讨' => '討',
            '训' => '訓',
            '讯' => '訊',
            '诚' => '誠',
            '该' => '該',
            '诸' => '諸',
            '诺' => '諾',
            '谱' => '譜',
            '谨' => '謹',
            '让' => '譲',
            '时' => '時',
            '间' => '間',
            '门' => '門',
            '开' => '開',
            '闭' => '閉',
            '问' => '問',
            '闻' => '聞',
            '阅' => '閲',
            '阁' => '閣',
            '闲' => '閑',
            '闪' => '閃',
            '关' => '関',
            '发' => '発',
            '对' => '対',
            '电' => '電',
            '录' => '録',
            '进' => '進',
            '远' => '遠',
            '连' => '連',
            '运' => '運',
            '达' => '達',
            '违' => '違',
            '选' => '選',
            '适' => '適',
            '迟' => '遅',
            '遗' => '遺',
            '过' => '過',
            '还' => '還',
            '边' => '辺',
            '邻' => '隣',
            '经' => '経',
            '结' => '結',
            '线' => '線',
            '级' => '級',
            '组' => '組',
            '织' => '織',
            '维' => '維',
            '续' => '続',
            '约' => '約',
            '统' => '統',
            '总' => '総',
            '给' => '給',
            '绝' => '絶',
            '终' => '終',
            '细' => '細',
            '绘' => '絵',
            '纪' => '紀',
            '纯' => '純',
            '纳' => '納',
            '纸' => '紙',
            '纹' => '紋',
            '纷' => '紛',
            '纽' => '紐',
            '练' => '練',
            '编' => '編',
            '缩' => '縮',
            '综' => '総',
            '绿' => '緑',
            '缓' => '緩',
            '缘' => '縁',
            '继' => '継',
            '绩' => '績',
            '红' => '紅',
            '网' => '網',
            '罗' => '羅',
            '实' => '実',
            '际' => '際',
            '动' => '動',
            '机' => '機',
            '构' => '構',
            '题' => '題',
            '页' => '頁',
            '顺' => '順',
            '须' => '須',
            '领' => '領',
            '额' => '額',
            '颜' => '顔',
            '愿' => '願',
            '类' => '類',
            '预' => '予',
            '频' => '頻',
            '顶' => '頂',
            '项' => '項',
            '顾' => '顧',
            '顿' => '頓',
            '颗' => '顆',
            '见' => '見',
            '现' => '現',
            '观' => '観',
            '视' => '視',
            '规' => '規',
            '觉' => '覚',
            '览' => '覧',
            '亲' => '親',
            '场' => '場',
            '业' => '業',
            '务' => '務',
            '员' => '員',
            '长' => '長',
            '车' => '車',
            '转' => '転',
            '轮' => '輪',
            '轻' => '軽',
            '较' => '較',
            '载' => '載',
            '辅' => '輔',
            '输' => '輸',
            '辑' => '輯',
            '软' => '軟',
            '轨' => '軌',
            '辉' => '輝',
            '辈' => '輩',
            '东' => '東',
            '马' => '馬',
            '验' => '験',
            '驱' => '駆',
            '驻' => '駐',
            '驾' => '駕',
            '骑' => '騎',
            '骚' => '騒',
            '鸟' => '鳥',
            '鸡' => '鶏',
            '鸣' => '鳴',
            '鱼' => '魚',
            '鲜' => '鮮',
            '风' => '風',
            '云' => '雲',
            '气' => '気',
            '飞' => '飛',
            '饭' => '飯',
            '饮' => '飲',
            '馆' => '館',
            '养' => '養',
            '饰' => '飾',
            '饱' => '飽',
            '饼' => '餅',
            '书' => '書',
            '图' => '図',
            '广' => '広',
            '应' => '応',
            '庆' => '慶',
            '废' => '廃',
            '厅' => '庁',
            '库' => '庫',
            '换' => '換',
            '变' => '変',
            '传' => '伝',
            '择' => '択',
            '决' => '決',
            '标' => '標',
            '准' => '準',
            '测' => '測',
            '优' => '優',
            '质' => '質',
            '价' => '価',
            '费' => '費',
            '买' => '買',
            '卖' => '売',
            '货' => '貨',
            '资' => '資',
            '产' => '産',
            '财' => '財',
            '责' => '責',
            '负' => '負',
            '败' => '敗',
            '购' => '購',
            '贵' => '貴',
            '贷' => '貸',
            '贸' => '貿',
            '赞' => '賛',
            '赏' => '賞',
            '赖' => '頼',
            '赛' => '賽',
            '赠' => '贈',
            '贴' => '貼',
            '贫' => '貧',
            '贺' => '賀',
            '贯' => '貫',
            '账' => '帳',
            '单' => '単',
            '据' => '拠',
            '报' => '報',
            '导' => '導',
            '师' => '師',
            '习' => '習',
            '节' => '節',
            '简' => '簡',
            '复' => '複',
            '杂' => '雑',
            '难' => '難',
            '错' => '錯',
            '专' => '専',
            '别' => '別',
            '欢' => '歓',
            '听' => '聴',
            '护' => '護',
            '户' => '戸',
            '无' => '無',
            '为' => '為',
            '从' => '従',
            '众' => '衆',
            '伤' => '傷',
            '仅' => '僅',
            '侧' => '側',
            '债' => '債',
            '倾' => '傾',
            '储' => '儲',
            '儿' => '児',
            '兰' => '蘭',
            '兴' => '興',
            '举' => '挙',
            '军' => '軍',
            '农' => '農',
            '冻' => '凍',
            '净' => '浄',
            '击' => '撃',
            '则' => '則',
            '刚' => '剛',
            '创' => '創',
            '剂' => '剤',
            '剑' => '剣',
            '剧' => '劇',
            '劝' => '勧',
            '劳' => '労',
            '势' => '勢',
            '勋' => '勲',
            '华' => '華',
            '协' => '協',
            '卫' => '衛',
            '历' => '歴',
            '压' => '圧',
            '县' => '県',
            '团' => '団',
            '园' => '園',
            '围' => '囲',
            '圆' => '円',
            '圣' => '聖',
            '坏' => '壊',
            '块' => '塊',
            '坚' => '堅',
            '执' => '執',
            '扫' => '掃',
            '扬' => '揚',
            '扰' => '擾',
            '拥' => '擁',
            '损' => '損',
            '扩' => '拡',
            '摄' => '撮',
            '摇' => '揺',
            '搜' => '捜',
            '张' => '張',
            '弹' => '弾',
            '强' => '強',
            '归' => '帰',
            '彻' => '徹',
            '忆' => '憶',
            '忧' => '憂',
            '怀' => '懐',
            '态' => '態',
            '恶' => '悪',
            '恼' => '悩',
            '悬' => '懸',
            '惊' => '驚',
            '惯' => '慣',
            '戏' => '戯',
            '战' => '戦',
            '响' => '響',
            '龄' => '齢',
            '齿' => '歯',
            '齐' => '斉',
            '龙' => '龍',
            '龟' => '亀',
            '义' => '義',
            '职' => '職',
            '胜' => '勝',
            '脑' => '脳',
            '脏' => '臓',
            '艺' => '芸',
            '范' => '範',
            '药' => '薬',
            '获' => '獲',
            '营' => '営',
            '蓝' => '藍',
            '处' => '処',
            '补' => '補',
            '队' => '隊',
            '阳' => '陽',
            '阴' => '陰',
            '阵' => '陣',
            '阶' => '階',
            '陆' => '陸',
            '陈' => '陳',
            '险' => '険',
            '隐' => '隠',
            '雾' => '霧',
            '韩' => '韓',
            '铁' => '鉄',
            '银' => '銀',
            '铜' => '銅',
            '钢' => '鋼',
            '钱' => '銭',
            '钟' => '鐘',
            '镜' => '鏡',
            '键' => '鍵',
            '锁' => '鎖',
            '镇' => '鎮',
            '针' => '針',
            '铃' => '鈴',
            '铅' => '鉛',
            '铭' => '銘',
            '锅' => '鍋',
            '邮' => '郵',
            '乡' => '郷',
            '释' => '釈',
            '跃' => '躍',
            '辩' => '弁',
            '树' => '樹',
            '桥' => '橋',
            '检' => '検',
            '权' => '権',
            '极' => '極',
            '样' => '様',
            '乐' => '楽',
            '岁' => '歳',
            '汉' => '漢',
            '泽' => '沢',
            '济' => '済',
            '满' => '満',
            '灭' => '滅',
            '灵' => '霊',
            '热' => '熱',
            '爱' => '愛',
            '环' => '環',
            '疗' => '療',
            '盘' => '盤',
            '确' => '確',
            '础' => '礎',
            '离' => '離',
            '种' => '種',
            '积' => '積',
            '稳' => '穏',
            '穷' => '窮',
            '竞' => '競',
            '笔' => '筆',
            '粮' => '糧',
            '联' => '連',
            '荣' => '栄',
            _ => c,
        })
        .collect()
}

fn strip_sense_voice_tags(raw: &str) -> String {
    // 1. Extract `text` field if sherpa-onnx printed JSON lines (e.g. {"lang": ..., "text": "もしもし。", ...})
    let mut extracted_parts = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('{') && trimmed.ends_with('}') {
            if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                if let Some(t) = v["text"].as_str() {
                    if !t.trim().is_empty() {
                        extracted_parts.push(t.trim().to_string());
                    }
                    continue;
                }
            }
        }
    }
    let source = if !extracted_parts.is_empty() {
        extracted_parts.join(" ")
    } else {
        raw.to_string()
    };

    // 2. Strip SenseVoice <|...|> tags
    let mut out = String::with_capacity(source.len());
    let mut in_tag = false;
    let chars: Vec<char> = source.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if i + 1 < chars.len() && chars[i] == '<' && chars[i + 1] == '|' {
            in_tag = true;
            i += 2;
            continue;
        }
        if in_tag && i + 1 < chars.len() && chars[i] == '|' && chars[i + 1] == '>' {
            in_tag = false;
            i += 2;
            continue;
        }
        if !in_tag {
            out.push(chars[i]);
        }
        i += 1;
    }
    out.trim().to_string()
}

fn is_silence_hallucination(text: &str) -> bool {
    let cleaned = text
        .trim()
        .trim_end_matches(['。', '、', '.', '!', '！', '?', '？']);
    matches!(
        cleaned,
        "ご視聴ありがとうございました"
            | "ご視聴いただきありがとうございました"
            | "最後までご視聴ありがとうございました"
            | "チャンネル登録よろしくお願いします"
            | "チャンネル登録をお願いします"
            | "チャンネル登録をお願いいたします"
            | "チャンネル登録よろしくお願いいたします"
            | "高評価よろしくお願いします"
            | "お疲れ様でした"
            | "ありがとうございました"
            | "本日の会議を始めます"
            | "こんにちは本日の会議を始めます"
            | "Thank you for watching"
            | "Thanks for watching"
            | "Subscribe"
            | "MBC 뉴스"
            | "谢谢"
            | "谢谢大家"
            | "谢谢观看"
            | "感谢观看"
            | "请订阅"
            | "请不吝点赞"
            | "字幕由"
    )
}

fn wav_has_no_speech(path: &Path) -> bool {
    let Ok(mut reader) = hound::WavReader::open(path) else {
        return false;
    };
    let spec = reader.spec();
    if spec.sample_format != hound::SampleFormat::Int || spec.bits_per_sample != 16 {
        return false;
    }
    let mut sum = 0f64;
    let mut count = 0u64;
    let mut peak = 0i32;
    for sample in reader.samples::<i16>() {
        let Ok(v) = sample else {
            continue;
        };
        let abs = (v as i32).abs();
        sum += abs as f64;
        count += 1;
        if abs > peak {
            peak = abs;
        }
    }
    count > 0 && (sum / count as f64) < 60.0 && peak < 1200
}

pub async fn transcribe_chunk_async(
    chunk_wav: &Path,
    settings: &AppSettings,
    dictionary: &[DictionaryEntry],
) -> Result<String, String> {
    let models = list_models(settings);
    let model = models
        .into_iter()
        .find(|m| m.id == settings.active_asr_model_id)
        .ok_or_else(|| "ASRモデルが見つかりません".to_string())?;
    if !model.supports_realtime {
        return Ok(String::new());
    }

    if !model.is_local {
        if !settings.allow_cloud_asr {
            return Ok(String::new());
        }
        let (segs, _, _) = if model.provider == AsrProviderKind::CloudSoniox {
            transcribe_soniox_realtime_wav(chunk_wav, settings, dictionary).await?
        } else {
            transcribe_wav(chunk_wav, settings, dictionary).await?
        };
        let joined = segs
            .into_iter()
            .map(|s| s.text.trim().to_string())
            .filter(|t| !t.is_empty() && !is_silence_hallucination(t))
            .collect::<Vec<_>>()
            .join(" ");
        return Ok(joined);
    }

    if model.provider == AsrProviderKind::LocalWhisper {
        let model_path = storage::models_dir().join(&model.filename);
        if !model_path.exists() {
            return Err(format!(
                "モデルファイル（{}）が未取得です。設定＞音声認識からダウンロードしてください。",
                model.filename
            ));
        }
        if let Some(server_bin) =
            crate::whisper_server::resolve_whisper_server(&settings.whisper_cli_path)
        {
            let prompt_terms: Vec<String> = dictionary.iter().map(|d| d.term.clone()).collect();
            let prompt_hint = prompt_terms.join("、");
            let whisper_lang = if model.id.starts_with("kotoba-whisper") || settings.language.is_empty() {
                "ja"
            } else {
                &settings.language
            };
            let effective_prompt = if !prompt_hint.is_empty() {
                if whisper_lang == "ja" {
                    format!("以下は日本語の会話です。用語: {prompt_hint}")
                } else {
                    prompt_hint
                }
            } else if whisper_lang == "ja" {
                "こんにちは。本日の会議を始めます。".to_string()
            } else {
                String::new()
            };
            let parsed = crate::whisper_server::infer_wav(
                &server_bin,
                &model_path,
                chunk_wav,
                whisper_lang,
                &effective_prompt,
                settings.enable_gpu_asr,
            )
            .await?;
            if let Some(arr) = parsed.get("segments").and_then(|v| v.as_array()) {
                let joined = arr
                    .iter()
                    .filter(|s| s.get("no_speech_prob").and_then(|v| v.as_f64()).unwrap_or(0.0) <= 0.75)
                    .filter_map(|s| s.get("text").and_then(|t| t.as_str()))
                    .map(|t| t.trim())
                    .filter(|t| !t.is_empty() && !is_silence_hallucination(t))
                    .collect::<Vec<_>>()
                    .join(" ");
                if !joined.is_empty() {
                    return Ok(joined);
                }
            }
            if let Some(full_text) = parsed.get("text").and_then(|v| v.as_str()) {
                let trimmed = full_text.trim();
                if !trimmed.is_empty() && !is_silence_hallucination(trimmed) {
                    return Ok(trimmed.to_string());
                }
            }
            return Ok(String::new());
        }
    }

    let chunk_owned = chunk_wav.to_path_buf();
    let settings_owned = settings.clone();
    let dict_owned = dictionary.to_vec();
    tokio::task::spawn_blocking(move || {
        transcribe_chunk_sync(&chunk_owned, &settings_owned, &dict_owned)
    })
    .await
    .map_err(|e| format!("チャンク推論タスク失敗: {e}"))?
}

pub use crate::asr_diarization::apply_local_heuristic_diarization;

fn decode_wav_to_pcm_i16(wav_path: &Path) -> Result<(u32, u16, Vec<i16>), String> {
    let mut reader = hound::WavReader::open(wav_path)
        .map_err(|e| format!("WAVファイルの読み込みに失敗しました: {e}"))?;
    let spec = reader.spec();
    let samples: Vec<i16> = match spec.sample_format {
        hound::SampleFormat::Int => match spec.bits_per_sample {
            8 => reader
                .samples::<i8>()
                .filter_map(|s| s.ok())
                .map(|s| (s as i16) << 8)
                .collect(),
            16 => reader.samples::<i16>().filter_map(|s| s.ok()).collect(),
            24 => reader
                .samples::<i32>()
                .filter_map(|s| s.ok())
                .map(|s| (s >> 8).clamp(i16::MIN as i32, i16::MAX as i32) as i16)
                .collect(),
            32 => reader
                .samples::<i32>()
                .filter_map(|s| s.ok())
                .map(|s| (s >> 16) as i16)
                .collect(),
            other => {
                return Err(format!("未対応の PCM ビット深度です: {other} bit"));
            }
        },
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .filter_map(|s| s.ok())
            .map(|f| (f.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)
            .collect(),
    };
    Ok((spec.sample_rate.max(8000), spec.channels.max(1), samples))
}

pub fn provider_settings_key(provider: &AsrProviderKind) -> &'static str {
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

pub fn resolve_asr_model_for_provider(settings: &AppSettings, provider: &AsrProviderKind) -> String {
    let key = provider_settings_key(provider);
    if let Some(v) = settings.asr_models_by_provider.get(key) {
        let t = v.trim();
        if !t.is_empty() { return t.to_string(); }
    }
    settings.asr_custom_model.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sha256_headers_and_requires_pinned_runtime_hashes() {
        assert_eq!(
            parse_sha256_digest("\"ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb\""),
            Some("ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb".to_string())
        );
        assert_eq!(
            parse_sha256_digest("sha256:ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb"),
            Some("ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb".to_string())
        );
        assert_eq!(parse_sha256_digest("not-a-hash"), None);
        assert!(pinned_runtime_sha256("whisper-server-linux-x64-cpu.zip").is_some());
        assert!(pinned_runtime_sha256("ffmpeg-6.1-win-64.zip").is_some());
        assert!(pinned_runtime_sha256("unknown.zip").is_none());
    }

    #[test]
    fn chinese_misrecognition_preserves_japanese_kanji_compounds() {
        assert!(!is_likely_chinese_misrecognition("開発会議"));
        assert!(!is_likely_chinese_misrecognition("時間確認"));
        assert!(!is_likely_chinese_misrecognition("個人情報保護法"));
        assert!(!is_likely_chinese_misrecognition("東京都渋谷区"));
        assert!(!is_likely_chinese_misrecognition("電話確認済み"));
        assert!(!is_likely_chinese_misrecognition("これはテストです"));
    }

    #[test]
    fn chinese_misrecognition_catches_simplified_chinese() {
        assert!(is_likely_chinese_misrecognition("谢谢大家"));
        assert!(is_likely_chinese_misrecognition("你好请问"));
        assert!(is_likely_chinese_misrecognition("这个是什么"));
        assert!(is_likely_chinese_misrecognition("没有问题"));
    }

    #[test]
    fn google_stt_language_code_maps_non_ja_en_languages() {
        assert_eq!(google_stt_language_code("auto"), "ja-JP");
        assert_eq!(google_stt_language_code("ja"), "ja-JP");
        assert_eq!(google_stt_language_code("en"), "en-US");
        assert_eq!(google_stt_language_code("zh"), "zh-CN");
        assert_eq!(google_stt_language_code("ko"), "ko-KR");
        assert_eq!(google_stt_language_code("fr"), "fr-FR");
        assert_eq!(google_stt_language_code("es-MX"), "es-MX");
    }

    #[test]
    fn decode_wav_supports_8_16_24_32_int_and_float_pcm() {
        let dir = std::env::temp_dir().join(format!("notelet_wav_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        for bits in [8u16, 16, 24, 32] {
            let p = dir.join(format!("int_{bits}.wav"));
            let spec = hound::WavSpec {
                channels: 1,
                sample_rate: 16_000,
                bits_per_sample: bits,
                sample_format: hound::SampleFormat::Int,
            };
            let mut w = hound::WavWriter::create(&p, spec).unwrap();
            let val: i32 = match bits {
                8 => 64,
                16 => 16_384,
                24 => 4_194_304,
                32 => 1_073_741_824,
                _ => 0,
            };
            w.write_sample(val).unwrap();
            w.finalize().unwrap();
            let (sr, ch, pcm) = decode_wav_to_pcm_i16(&p).unwrap();
            assert_eq!(sr, 16_000);
            assert_eq!(ch, 1);
            assert_eq!(pcm.len(), 1);
            assert!(pcm[0] > 8_000, "unexpected decoded value for {bits}-bit: {}", pcm[0]);
        }

        let fp = dir.join("float_32.wav");
        let fspec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut fw = hound::WavWriter::create(&fp, fspec).unwrap();
        fw.write_sample(0.5f32).unwrap();
        fw.finalize().unwrap();
        let (_, _, fpcm) = decode_wav_to_pcm_i16(&fp).unwrap();
        assert_eq!(fpcm.len(), 1);
        assert!(fpcm[0] > 16_000);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_zip_safely_blocks_zip_slip_and_zip_bomb() {        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("notelet_zip_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        // 1. Valid ZIP extraction
        let valid_zip = dir.join("valid.zip");
        let valid_dest = dir.join("valid_out");
        {
            let f = fs::File::create(&valid_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("bin/tool.txt", opts).unwrap();
            zw.write_all(b"hello-notelet").unwrap();
            zw.finish().unwrap();
        }
        extract_zip_safely(&valid_zip, &valid_dest, 1024).unwrap();
        assert_eq!(
            fs::read_to_string(valid_dest.join("bin/tool.txt")).unwrap(),
            "hello-notelet"
        );

        // 2. Zip Slip rejection
        let slip_zip = dir.join("slip.zip");
        let slip_dest = dir.join("slip_out");
        {
            let f = fs::File::create(&slip_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("../evil.txt", opts).unwrap();
            zw.write_all(b"pwned").unwrap();
            zw.finish().unwrap();
        }
        let err = extract_zip_safely(&slip_zip, &slip_dest, 1024).unwrap_err();
        assert!(err.contains("Zip Slip"));
        assert!(!dir.join("evil.txt").exists());

        // 3. Size limit (Zip Bomb) rejection
        let err_bomb = extract_zip_safely(&valid_zip, &valid_dest, 5).unwrap_err();
        assert!(err_bomb.contains("安全上限"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn soniox_normalizes_realtime_model_to_async() {
        assert_eq!(normalize_soniox_async_model(""), "stt-async-v6");
        assert_eq!(normalize_soniox_async_model("  "), "stt-async-v6");
        assert_eq!(normalize_soniox_async_model("stt-rt-v6"), "stt-async-v6");
        assert_eq!(normalize_soniox_async_model("stt-rt-v4"), "stt-async-v4");
        assert_eq!(normalize_soniox_async_model("stt-async-v6"), "stt-async-v6");

        assert_eq!(normalize_soniox_rt_model(""), "stt-rt-v6");
        assert_eq!(normalize_soniox_rt_model("stt-async-v6"), "stt-rt-v6");
        assert_eq!(normalize_soniox_rt_model("stt-rt-v6"), "stt-rt-v6");
    }

    #[test]
    fn soniox_transient_disconnect_matches_expected_errors() {
        assert!(is_soniox_transient_disconnect(
            "Soniox WebSocket 受信エラー: IO error: peer closed connection without sending TLS close_notify"
        ));
        assert!(is_soniox_transient_disconnect("UnexpectedEof"));
        assert!(is_soniox_transient_disconnect("unexpected eof while reading"));
        assert!(is_soniox_transient_disconnect("Connection reset by peer"));
        assert!(is_soniox_transient_disconnect("Broken pipe"));
        assert!(is_soniox_transient_disconnect("CLOSE_NOTIFY missing"));
        assert!(!is_soniox_transient_disconnect(
            "Soniox WebSocket エラー (401): Unauthorized"
        ));
        assert!(!is_soniox_transient_disconnect("Soniox APIキーが未設定です。"));
    }
}
