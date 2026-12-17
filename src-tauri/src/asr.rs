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

static STEPFUN_USE_CN_ENDPOINT: AtomicBool = AtomicBool::new(false);

fn cloud_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(stepfun::build_cloud_http_client)
}

use gpu::configure_bg_command;

mod futures_util_stub {
    // reqwest::Response::chunk() を使うため追加依存不要
}

fn find_file_recursive(dir: &Path, target_name: &str) -> Option<PathBuf> {
    if !dir.exists() {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(found) = find_file_recursive(&p, target_name) {
                return Some(found);
            }
        } else if p.file_name().and_then(|n| n.to_str()) == Some(target_name) {
            return Some(p);
        }
    }
    None
}

const WHISPER_CLI_BINARY_CANDIDATES: &[&str] = if cfg!(windows) {
    &[
        "whisper-cli.exe",
        "whisper-cpp-win32-x64-cpu.exe",
        "whisper-cpp-win32-x64-cuda.exe",
    ]
} else if cfg!(target_os = "macos") {
    if cfg!(target_arch = "aarch64") {
        &[
            "whisper-cpp-darwin-arm64",
            "whisper-cli",
            "whisper-cpp-darwin-x64",
        ]
    } else {
        &[
            "whisper-cpp-darwin-x64",
            "whisper-cli",
            "whisper-cpp-darwin-arm64",
        ]
    }
} else {
    &[
        "whisper-cli",
        "whisper-cpp-linux-x64-cpu",
        "whisper-cpp-linux-x64-cuda",
    ]
};

fn is_whisper_cli_file_name(name: &str) -> bool {
    WHISPER_CLI_BINARY_CANDIDATES.contains(&name)
        || ((name.starts_with("whisper-cli") || name.starts_with("whisper-cpp"))
            && !name.starts_with("whisper-server"))
}

fn find_cli_in_dir(dir: &Path) -> Option<PathBuf> {
    if !dir.exists() {
        return None;
    }
    for name in WHISPER_CLI_BINARY_CANDIDATES {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                if let Some(found) = find_cli_in_dir(&p) {
                    return Some(found);
                }
            } else if let Some(fname) = p.file_name().and_then(|n| n.to_str()) {
                if is_whisper_cli_file_name(fname) {
                    return Some(p);
                }
            }
        }
    }
    None
}

pub fn resolve_whisper_cli(custom_path: &str) -> Option<PathBuf> {
    if !custom_path.trim().is_empty() {
        let p = PathBuf::from(custom_path.trim());
        if p.is_dir() {
            if let Some(found) = find_cli_in_dir(&p) {
                return Some(found);
            }
        }
        if p.is_file() {
            let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !fname.starts_with("whisper-server") {
                return Some(p);
            }
            // whisper-server が指定された場合は、同じディレクトリの CLI を探す。
            if let Some(parent) = p.parent() {
                if let Some(found) = find_cli_in_dir(parent) {
                    return Some(found);
                }
            }
        }
    }
    let local_bin_dir = storage::app_data_dir().join("bin");
    if let Some(found) = find_cli_in_dir(&local_bin_dir) {
        return Some(found);
    }
    // PATH 検索
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for bin_name in WHISPER_CLI_BINARY_CANDIDATES {
                let cand = dir.join(bin_name);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

pub fn resolve_parakeet_cli(custom_path: &str) -> Option<PathBuf> {
    if !custom_path.trim().is_empty() {
        let p = PathBuf::from(custom_path.trim());
        if p.exists() {
            return Some(p);
        }
    }
    let bin_name = if cfg!(windows) {
        "sherpa-onnx-offline.exe"
    } else {
        "sherpa-onnx-offline"
    };
    let local_bin_dir = storage::app_data_dir().join("bin");
    if let Some(found) = find_file_recursive(&local_bin_dir, bin_name) {
        return Some(found);
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(bin_name);
            if cand.exists() {
                return Some(cand);
            }
        }
    }
    None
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

fn parse_sha256_digest(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches("W/").trim_matches('"').trim();
    let hex = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
        .unwrap_or(trimmed);
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(hex.to_ascii_lowercase())
    } else {
        None
    }
}

/// 固定バージョンの実行バイナリの既知 SHA-256。
fn pinned_runtime_sha256(asset_name: &str) -> Option<&'static str> {
    Some(match asset_name {
        "whisper-server-darwin-arm64.zip" => {
            "d248c01c8824271487fb3dea5aab1aa20ba4a47e04d99b5e0fa13e9efb25d313"
        }
        "whisper-server-darwin-x64.zip" => {
            "3a952899bf01d959f7459e1240bd900f7e2855a4fa0ce875e05885f2952a7b61"
        }
        "whisper-server-win32-x64-cpu.zip" => {
            "7fca73533d5ac5d30f8f6aa0967672321861887c8ea1000cb13196a7d5135fd3"
        }
        "whisper-server-win32-x64-cuda.zip" => {
            "5d0ce15234aed4e30c075010c13dd23771fb5c714c48047e287306ab340eea9a"
        }
        "whisper-server-win32-x64-vulkan.zip" => {
            "24790f91e3ffb161f4c2c9d1f3f6e9d138a23898808d13741b6cdd8921258029"
        }
        "whisper-server-linux-x64-cpu.zip" => {
            "d184b6037f33d15f639cf3363c583148a6b2cb8d0ae7b73aafb8e71950f9fbe7"
        }
        "whisper-server-linux-x64-cuda.zip" => {
            "702478df828069aca6e687b869b2f68d20105143328046cdb070551637b0b198"
        }
        "whisper-server-linux-x64-vulkan.zip" => {
            "aa14ad4196ceedbc958366ea5957b1f0497c9999eeef78a4159baa04236af497"
        }
        "ffmpeg-6.1-win-64.zip" => {
            "b0fb4bcef9d4b5f7a77d2e4854f80d4ce3e43809bc29fd1f97caa1b467f96993"
        }
        "ffmpeg-6.1-macos-64.zip" => {
            "ffcd56ce5ef50c4d36d675b0ee80674f5a0869f94746460ff5d058a33cbd3128"
        }
        "ffmpeg-6.1-linux-64.zip" => {
            "8bb4a27f5fd02f3dd9a5e75c9eddf6ace1d50a08929ee0d20bbf17eb467fb711"
        }
        _ => return None,
    })
}

/// Hugging Face の非 LFS ファイルは SHA-1 の ETag しか返さないため、既知ファイルは SHA-256 を固定する。
fn pinned_model_sha256(url: &str) -> Option<&'static str> {
    match url.trim() {
        "https://huggingface.co/csukuangfj2/sherpa-onnx-qwen3-asr-0.6B-int8-2026-03-25/resolve/main/tokenizer/merges.txt" => {
            Some("8831e4f1a044471340f7c0a83d7bd71306a5b867e95fd870f74d0c5308a904d5")
        }
        "https://huggingface.co/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main/tokens.txt" => {
            Some("f449eb28dc567533d7fa59be34e2abca8784f771850c78a47fb731a31429a1dc")
        }
        "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt_ctc-0.6b-ja-35000-int8/resolve/main/tokens.txt" => {
            Some("732f64c53909f2620c713f4106b487d92e6f54a6915b3cd3d1dbd32f9f4f392a")
        }
        _ => None,
    }
}

/// Hugging Face の LFS は X-Linked-ETag に SHA-256 を返す。取得できなければ失敗させる。
async fn fetch_remote_sha256(url: &str) -> Result<String, String> {
    if let Some(pinned) = pinned_model_sha256(url) {
        return Ok(pinned.to_string());
    }
    let client = reqwest::Client::builder()
        .user_agent("Notelet-Desktop/0.1")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| format!("HTTPクライアント初期化失敗: {e}"))?;
    let resp = client
        .head(url)
        .send()
        .await
        .map_err(|e| format!("検証情報の取得に失敗しました: {e}"))?;
    if !resp.status().is_success() && !resp.status().is_redirection() {
        return Err(format!("検証情報の取得に失敗しました (HTTP {})", resp.status()));
    }
    resp.headers()
        .get("x-linked-etag")
        .or_else(|| resp.headers().get("etag"))
        .and_then(|v| v.to_str().ok())
        .and_then(parse_sha256_digest)
        .ok_or_else(|| {
            "ダウンロード元から SHA-256 検証情報を取得できませんでした。安全のため中止します。"
                .to_string()
        })
}

async fn download_single_file(
    app: &tauri::AppHandle,
    model_id: &str,
    url: &str,
    dest: &Path,
    base_pct: f64,
    span_pct: f64,
    fallback_bytes: u64,
) -> Result<(), String> {
    let expected = fetch_remote_sha256(url).await?;
    download_single_file_verified(
        Some(app),
        model_id,
        url,
        dest,
        base_pct,
        span_pct,
        fallback_bytes,
        Some(&expected),
        1,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn download_single_file_verified(
    app: Option<&tauri::AppHandle>,
    model_id: &str,
    url: &str,
    dest: &Path,
    base_pct: f64,
    span_pct: f64,
    fallback_bytes: u64,
    expected_sha256: Option<&str>,
    min_bytes: u64,
) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    use std::io::Write;

    const MAX_DOWNLOAD_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB
    let tmp = dest.with_extension("part");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(600))
        .user_agent("Notelet-Desktop/0.1")
        .build()
        .map_err(|e| format!("HTTPクライアント初期化失敗: {e}"))?;
    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("ダウンロード接続に失敗しました: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("ダウンロードエラー: HTTP {} ({url})", resp.status()));
    }
    if let Some(len) = resp.content_length() {
        if len > MAX_DOWNLOAD_BYTES {
            return Err("ダウンロードサイズが上限を超えています。".to_string());
        }
    }

    let total = resp.content_length().unwrap_or(fallback_bytes.max(1));
    let mut downloaded: u64 = 0;
    let mut hasher = Sha256::new();
    let mut file = fs::File::create(&tmp).map_err(|e| format!("一時ファイル作成失敗: {e}"))?;

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("受信中にエラーが発生しました: {e}")
        })?
    {
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if downloaded > MAX_DOWNLOAD_BYTES {
            drop(file);
            let _ = fs::remove_file(&tmp);
            return Err("ダウンロードサイズが上限を超えています。".to_string());
        }
        hasher.update(&chunk);
        file.write_all(&chunk).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("ファイル書き込み失敗: {e}")
        })?;
        if let Some(app_handle) = app {
            let ratio = (downloaded as f64 / total.max(1) as f64).min(1.0);
            let pct = (base_pct + ratio * span_pct).min(100.0) as u8;
            let _ = app_handle.emit(
                "asr-download-progress",
                serde_json::json!({ "model_id": model_id, "progress": pct }),
            );
        }
    }
    drop(file);

    if downloaded < min_bytes {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "ダウンロードファイルが不完全です ({downloaded} bytes < {min_bytes} bytes)"
        ));
    }

    if let Some(expected) = expected_sha256.filter(|s| !s.trim().is_empty()) {
        let actual = format!("{:x}", hasher.finalize());
        if !actual.eq_ignore_ascii_case(expected.trim()) {
            let _ = fs::remove_file(&tmp);
            return Err(format!(
                "SHA-256 整合性検証に失敗しました (expected={}, actual={actual})",
                expected.trim()
            ));
        }
    }

    fs::rename(&tmp, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("モデルファイルの配置に失敗: {e}")
    })?;
    Ok(())
}

fn extract_zip_safely(zip_path: &Path, dest_dir: &Path, max_total_bytes: u64) -> Result<(), String> {
    let file = fs::File::open(zip_path)
        .map_err(|e| format!("ZIP アーカイブを開けませんでした: {e}"))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("ZIP アーカイブの解析に失敗しました: {e}"))?;

    let mut total_uncompressed: u64 = 0;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("ZIP エントリの読み込みに失敗しました: {e}"))?;
        let rel_path = entry
            .enclosed_name()
            .ok_or_else(|| format!("不正なアーカイブパスを検出しました (Zip Slip): {}", entry.name()))?;
        let out_path = dest_dir.join(rel_path);

        if entry.is_dir() {
            fs::create_dir_all(&out_path)
                .map_err(|e| format!("展開先ディレクトリ作成に失敗しました: {e}"))?;
            continue;
        }

        total_uncompressed = total_uncompressed
            .checked_add(entry.size())
            .ok_or_else(|| "ZIP 展開サイズが上限を超えています。".to_string())?;
        if total_uncompressed > max_total_bytes {
            return Err("ZIP 展開サイズが安全上限を超えています。".to_string());
        }
        // ヘッダーの size は偽装できるため、実書き込みバイト数で上限を強制する。
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("展開先親ディレクトリ作成に失敗しました: {e}"))?;
        }
        let mut out_file = fs::File::create(&out_path)
            .map_err(|e| format!("展開ファイル作成に失敗しました: {e}"))?;
        let remaining = max_total_bytes.saturating_sub(total_uncompressed);
        let mut limited = std::io::Read::take(&mut entry, remaining.saturating_add(1));
        let copied = std::io::copy(&mut limited, &mut out_file)
            .map_err(|e| format!("ZIP エントリの展開に失敗しました: {e}"))?;
        if copied > remaining {
            drop(out_file);
            let _ = fs::remove_file(&out_path);
            return Err("ZIP 展開サイズが安全上限を超えています。".to_string());
        }
        total_uncompressed += copied;

        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(mode & 0o777));
        }
    }
    Ok(())
}

fn validate_tar_entries(archive_path: &Path) -> Result<(), String> {
    let mut cmd = Command::new("tar");
    configure_bg_command(&mut cmd);
    let output = cmd
        .arg("-tvjf")
        .arg(archive_path)
        .output()
        .map_err(|e| format!("tar アーカイブ検証に失敗しました: {e}"))?;
    if !output.status.success() {
        return Err("tar.bz2 アーカイブの検証に失敗しました。".to_string());
    }
    let listing = String::from_utf8_lossy(&output.stdout);
    let mut total_bytes: u64 = 0;
    for line in listing.lines() {
        let p = line.trim();
        if p.is_empty() {
            continue;
        }
        // シンボリックリンク・ハードリンク・デバイス等は展開させない。
        match p.chars().next() {
            Some('-') | Some('d') => {}
            _ => {
                return Err(format!(
                    "アーカイブ内に許可されないエントリ種別 (リンク等) を検出しました: {p}"
                ))
            }
        }
        if p.contains(" -> ") {
            return Err(format!("アーカイブ内にシンボリックリンクを検出しました: {p}"));
        }
        let fields: Vec<&str> = p.split_whitespace().collect();
        // パスは末尾。空白入りパスは完全には扱えないが、危険な指定は拒否できる。
        let name = fields.last().copied().unwrap_or("");
        if name.starts_with('/')
            || name.starts_with('\\')
            || name.split(['/', '\\']).any(|seg| seg == "..")
        {
            return Err(format!("不正なアーカイブパスを検出しました: {name}"));
        }
        // サイズ列（3番目）を合算し、展開後の総量を制限する。
        if let Some(size) = fields.get(2).and_then(|s| s.parse::<u64>().ok()) {
            total_bytes = total_bytes.saturating_add(size);
            if total_bytes > 2 * 1024 * 1024 * 1024 {
                return Err("アーカイブの展開サイズが上限を超えています。".to_string());
            }
        }
    }
    Ok(())
}

pub async fn download_whisper_model(
    app: &tauri::AppHandle,
    model_id: &str,
    settings: &AppSettings,
) -> Result<String, String> {
    let models = list_models(settings);
    let model = models
        .into_iter()
        .find(|m| m.id == model_id)
        .ok_or_else(|| "指定されたモデルが見つかりません".to_string())?;

    if !model.is_local {
        return Err("クラウドモデルはダウンロード不要です。APIキーを設定して利用してください。".to_string());
    }

    if model.provider == AsrProviderKind::LocalWhisper {
        let dest = storage::models_dir().join(&model.filename);
        download_single_file(
            app,
            model_id,
            &model.download_url,
            &dest,
            0.0,
            100.0,
            model.size_mb as u64 * 1024 * 1024,
        )
        .await?;
        return Ok(dest.to_string_lossy().to_string());
    }

    if model.provider == AsrProviderKind::LocalQwen {
        let dir = storage::models_dir().join(&model.filename);
        let tok_dir = dir.join("tokenizer");
        fs::create_dir_all(&tok_dir).map_err(|e| format!("モデルディレクトリ作成失敗: {e}"))?;
        let base_url = model.download_url.trim_end_matches('/');
        let qwen_files = [
            ("tokenizer/vocab.json", tok_dir.join("vocab.json"), 0.0, 2.0, 2 * 1024 * 1024),
            ("tokenizer/merges.txt", tok_dir.join("merges.txt"), 2.0, 2.0, 2 * 1024 * 1024),
            ("tokenizer/tokenizer_config.json", tok_dir.join("tokenizer_config.json"), 4.0, 1.0, 64 * 1024),
            ("conv_frontend.onnx", dir.join("conv_frontend.onnx"), 5.0, 10.0, 100 * 1024 * 1024),
            ("encoder.int8.onnx", dir.join("encoder.int8.onnx"), 15.0, 45.0, (model.size_mb as u64 * 1024 * 1024) / 2),
            ("decoder.int8.onnx", dir.join("decoder.int8.onnx"), 60.0, 40.0, (model.size_mb as u64 * 1024 * 1024) / 2),
        ];
        for (remote, local, b, s, est) in qwen_files {
            download_single_file(app, model_id, &format!("{base_url}/{remote}"), &local, b, s, est).await?;
        }
        return Ok(dir.to_string_lossy().to_string());
    }

    // Parakeet ONNX モデルを直接ダウンロード
    let dir = storage::models_dir().join(&model.filename);
    fs::create_dir_all(&dir).map_err(|e| format!("モデルディレクトリ作成失敗: {e}"))?;
    let base_url = model.download_url.trim_end_matches('/');

    if model.id == "parakeet-tdt-ctc-0.6b-ja" || model.id == "sense-voice-int8-ja" {
        download_single_file(
            app,
            model_id,
            &format!("{base_url}/tokens.txt"),
            &dir.join("tokens.txt"),
            0.0,
            5.0,
            1024 * 512,
        )
        .await?;
        download_single_file(
            app,
            model_id,
            &format!("{base_url}/model.int8.onnx"),
            &dir.join("model.int8.onnx"),
            5.0,
            95.0,
            model.size_mb as u64 * 1024 * 1024,
        )
        .await?;
    } else {
        let files = [
            ("tokens.txt", 0.0, 4.0, 512 * 1024),
            ("decoder.int8.onnx", 4.0, 12.0, 20 * 1024 * 1024),
            ("joiner.int8.onnx", 16.0, 10.0, 15 * 1024 * 1024),
            ("encoder.int8.onnx", 26.0, 74.0, 600 * 1024 * 1024),
        ];
        for (fname, b, s, est) in files {
            download_single_file(
                app,
                model_id,
                &format!("{base_url}/{fname}"),
                &dir.join(fname),
                b,
                s,
                est,
            )
            .await?;
        }
    }

    Ok(dir.to_string_lossy().to_string())
}

pub fn whisper_runtime_dest_dir() -> PathBuf {
    storage::app_data_dir().join("bin").join("whisper")
}

/// 展開済みの whisper ランタイムから実行ファイルを解決する。
/// install_runtime_binary とテストで同じ配置・同じ解決処理を使う。
pub fn resolve_installed_whisper_runtime(dest_dir: &Path) -> Result<PathBuf, String> {
    crate::whisper_server::find_server_in_dir(dest_dir)
        .or_else(|| find_cli_in_dir(dest_dir))
        .or_else(|| crate::whisper_server::resolve_whisper_server(""))
        .or_else(|| resolve_whisper_cli(""))
        .ok_or_else(|| {
            "展開後に whisper-server / whisper-cli 実行ファイルが見つかりませんでした。".to_string()
        })
}

pub async fn install_runtime_binary(
    app: &tauri::AppHandle,
    kind: &str,
) -> Result<String, String> {
    let bin_root = storage::app_data_dir().join("bin");
    fs::create_dir_all(&bin_root).map_err(|e| format!("binディレクトリ作成失敗: {e}"))?;
    let client = reqwest::Client::builder()
        .user_agent("Notelet-Desktop/0.1")
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| format!("HTTPクライアント初期化失敗: {e}"))?;

    match kind {
        "whisper" => {
            crate::whisper_server::stop_server_async().await;
            let dest_dir = whisper_runtime_dest_dir();
            if dest_dir.exists() {
                let _ = fs::remove_dir_all(&dest_dir);
            }
            fs::create_dir_all(&dest_dir).map_err(|e| format!("展開先作成失敗: {e}"))?;
            let gpu = detect_gpu_capabilities();

            let asset_name = if cfg!(target_os = "macos") {
                if cfg!(target_arch = "aarch64") {
                    "whisper-server-darwin-arm64.zip"
                } else {
                    "whisper-server-darwin-x64.zip"
                }
            } else if cfg!(windows) {
                if gpu.has_cuda {
                    "whisper-server-win32-x64-cuda.zip"
                } else if Path::new(r"C:\Windows\System32\vulkan-1.dll").exists() {
                    "whisper-server-win32-x64-vulkan.zip"
                } else {
                    "whisper-server-win32-x64-cpu.zip"
                }
            } else if gpu.has_cuda {
                "whisper-server-linux-x64-cuda.zip"
            } else if Path::new("/usr/lib/libvulkan.so.1").exists()
                || Path::new("/usr/lib/x86_64-linux-gnu/libvulkan.so.1").exists()
            {
                "whisper-server-linux-x64-vulkan.zip"
            } else {
                "whisper-server-linux-x64-cpu.zip"
            };

            let asset_url = format!(
                "https://github.com/OpenWhispr/whisper.cpp/releases/download/0.0.11/{asset_name}"
            );
            let expected_sha256 = pinned_runtime_sha256(asset_name).ok_or_else(|| {
                "whisper 実行バイナリの検証情報が見つかりません。安全のため中止します。"
                    .to_string()
            })?;
            let zip_path = bin_root.join(asset_name);
            download_single_file_verified(
                Some(app),
                "runtime:whisper",
                &asset_url,
                &zip_path,
                0.0,
                90.0,
                20 * 1024 * 1024,
                Some(expected_sha256),
                1024,
            )
            .await?;

            let extract_res = extract_zip_safely(&zip_path, &dest_dir, 512 * 1024 * 1024);
            let _ = fs::remove_file(&zip_path);
            extract_res?;

            let _ = app.emit(
                "asr-download-progress",
                serde_json::json!({ "model_id": "runtime:whisper", "progress": 100 }),
            );
            let exe = resolve_installed_whisper_runtime(&dest_dir)?;
            Ok(exe.to_string_lossy().to_string())
        }
        "parakeet" => {
            let dest_dir = bin_root.join("parakeet");
            fs::create_dir_all(&dest_dir).map_err(|e| format!("展開先作成失敗: {e}"))?;
            let resp = client
                .get("https://api.github.com/repos/k2-fsa/sherpa-onnx/releases/latest")
                .send()
                .await
                .map_err(|e| format!("GitHub API 接続失敗: {e}"))?;
            let release: Value = resp.json().await.map_err(|e| format!("JSON解析失敗: {e}"))?;
            let target_suffix = if cfg!(windows) {
                "-win-x64-shared-MT-Release-no-tts.tar.bz2"
            } else if cfg!(target_os = "macos") {
                "-osx-universal2-shared-no-tts.tar.bz2"
            } else {
                return Err("このOS向けの sherpa-onnx 自動インストールは未対応です。".to_string());
            };
            let (asset_url, asset_sha256) = release["assets"]
                .as_array()
                .and_then(|arr| {
                    arr.iter().find_map(|a| {
                        let name = a["name"].as_str()?;
                        if !name.ends_with(target_suffix) {
                            return None;
                        }
                        let url = a["browser_download_url"].as_str()?.to_string();
                        let digest = a["digest"].as_str().and_then(parse_sha256_digest)?;
                        Some((url, digest))
                    })
                })
                .ok_or_else(|| {
                    "sherpa-onnx の配布アーカイブまたは SHA-256 検証情報が見つかりませんでした。"
                        .to_string()
                })?;

            let archive_path = bin_root.join("sherpa-onnx.tar.bz2");
            download_single_file_verified(
                Some(app),
                "runtime:parakeet",
                &asset_url,
                &archive_path,
                0.0,
                90.0,
                45 * 1024 * 1024,
                Some(&asset_sha256),
                1024,
            )
            .await?;

            if let Err(err) = validate_tar_entries(&archive_path) {
                let _ = fs::remove_file(&archive_path);
                return Err(err);
            }

            let mut cmd = Command::new("tar");
            configure_bg_command(&mut cmd);
            let status = cmd
                .arg("-xjf")
                .arg(&archive_path)
                .arg("-C")
                .arg(&dest_dir)
                .status()
                .map_err(|e| format!("tar.bz2 の展開に失敗しました: {e}"))?;
            let _ = fs::remove_file(&archive_path);
            if !status.success() {
                return Err("sherpa-onnx アーカイブの展開に失敗しました。".to_string());
            }
            let _ = app.emit(
                "asr-download-progress",
                serde_json::json!({ "model_id": "runtime:parakeet", "progress": 100 }),
            );
            let bin_name = if cfg!(windows) {
                "sherpa-onnx-offline.exe"
            } else {
                "sherpa-onnx-offline"
            };
            let exe = find_file_recursive(&dest_dir, bin_name)
                .ok_or_else(|| format!("展開後に {bin_name} が見つかりませんでした。"))?;
            Ok(exe.to_string_lossy().to_string())
        }
        other => Err(format!("未知のランタイム種別です: {other}")),
    }
}

async fn resolve_or_install_ffmpeg() -> Result<PathBuf, String> {
    let bin_name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let bin_dir = storage::app_data_dir().join("bin");
    let _ = fs::create_dir_all(&bin_dir);
    if let Some(found) = find_file_recursive(&bin_dir, bin_name) {
        return Ok(found);
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(bin_name);
            if cand.exists() {
                return Ok(cand);
            }
        }
    }

    // Auto-download portable ffmpeg binary into app_data_dir/bin
    let url = if cfg!(windows) {
        "https://github.com/ffbinaries/ffbinaries-prebuilt/releases/download/v6.1/ffmpeg-6.1-win-64.zip"
    } else if cfg!(target_os = "macos") {
        "https://github.com/ffbinaries/ffbinaries-prebuilt/releases/download/v6.1/ffmpeg-6.1-macos-64.zip"
    } else {
        "https://github.com/ffbinaries/ffbinaries-prebuilt/releases/download/v6.1/ffmpeg-6.1-linux-64.zip"
    };

    let zip_name = url.rsplit('/').next().unwrap_or("");
    let expected_sha256 = pinned_runtime_sha256(zip_name).ok_or_else(|| {
        "ffmpeg 実行バイナリの検証情報が見つかりません。安全のため中止します。".to_string()
    })?;
    let zip_path = bin_dir.join("ffmpeg.zip");
    download_single_file_verified(
        None,
        "runtime:ffmpeg",
        url,
        &zip_path,
        0.0,
        100.0,
        30 * 1024 * 1024,
        Some(expected_sha256),
        1024 * 100,
    )
    .await?;

    let ffmpeg_dest_dir = bin_dir.join("ffmpeg");
    let _ = fs::create_dir_all(&ffmpeg_dest_dir);

    let extract_res = extract_zip_safely(&zip_path, &ffmpeg_dest_dir, 256 * 1024 * 1024);
    let _ = fs::remove_file(&zip_path);
    extract_res?;

    find_file_recursive(&ffmpeg_dest_dir, bin_name)
        .ok_or_else(|| "展開後に ffmpeg が見つかりませんでした。".to_string())
}

async fn ensure_local_wav(input_path: &Path) -> Result<(PathBuf, bool), String> {
    let ext = input_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    if ext == "wav" {
        return Ok((input_path.to_path_buf(), false));
    }
    let ffmpeg_bin = resolve_or_install_ffmpeg().await?;
    let converted = input_path.with_extension("converted_16k.wav");
    let mut cmd = Command::new(ffmpeg_bin);
    configure_bg_command(&mut cmd);
    let status = cmd
        .args([
            "-y",
            "-i",
            &input_path.to_string_lossy(),
            "-ar",
            "16000",
            "-ac",
            "1",
            "-c:a",
            "pcm_s16le",
            &converted.to_string_lossy(),
        ])
        .status();
    match status {
        Ok(st) if st.success() && converted.exists() => Ok((converted, true)),
        _ => Err(format!(
            "音声ファイル（.{ext}）の 16kHz WAV 変換に失敗しました。"
        )),
    }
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
        AsrProviderKind::LocalParakeet => {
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
        AsrProviderKind::LocalQwen => {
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
        AsrProviderKind::CloudOpenAi | AsrProviderKind::CloudGroq => {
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
        AsrProviderKind::CloudGoogleStt => {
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
        AsrProviderKind::CloudGoogleAiStudio => {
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
        AsrProviderKind::NoteletServer => {
            let raw_server_url = settings
                .sync_values
                .get("server_url")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    "Notelet-Server の URL が未設定です。設定＞同期＞Notelet-Server (Tailscale) で設定してください。"
                        .to_string()
                })?;
            let parsed_server_url =
                crate::net_security::validate_http_url(raw_server_url, "Notelet-Server")?;
            let server_url = parsed_server_url.as_str().trim_end_matches('/').to_string();
            let token = secrets::get_secret("sync.tailscale.auth_token")?
                .unwrap_or_default()
                .trim()
                .to_string();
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
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            let mut payload = serde_json::json!({
                "audio_base64": b64,
                "file_name": file_name,
                "mime_type": mime,
                "response_format": "verbose_json",
            });
            if settings.language != "auto" && !settings.language.is_empty() {
                payload["language"] = serde_json::json!(settings.language);
            }
            if !prompt_hint.is_empty() {
                payload["prompt"] = serde_json::json!(prompt_hint);
            }
            if let Some((app, note_id)) = progress_target {
                let _ = app.emit(
                    "asr-transcribe-progress",
                    serde_json::json!({
                        "note_id": note_id,
                        "progress": 35,
                        "label": "Notelet-Server へ送信・文字起こし中..."
                    }),
                );
            }
            let client = cloud_http_client();
            let mut req_builder = client
                .post(format!("{server_url}/api/asr/transcribe"))
                .json(&payload);
            if !token.is_empty() {
                req_builder = req_builder.bearer_auth(&token);
            }
            let resp = req_builder
                .send()
                .await
                .map_err(|e| format!("Notelet-Server ASR 通信エラー: {e}"))?;
            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(format!("Notelet-Server ASR エラー ({status}): {body}"));
            }
            let json: Value = resp
                .json()
                .await
                .map_err(|e| format!("Notelet-Server ASR 応答の解析失敗: {e}"))?;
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
                    let text = item
                        .get("text")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if text.is_empty() || is_silence_hallucination(&text) {
                        continue;
                    }
                    let start_ms =
                        (item.get("start").and_then(|v| v.as_f64()).unwrap_or(0.0) * 1000.0) as u64;
                    let end_ms =
                        (item.get("end").and_then(|v| v.as_f64()).unwrap_or(1.0) * 1000.0) as u64;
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
        AsrProviderKind::CloudSoniox => {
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

fn summarize_whisper_stderr(raw: &str) -> String {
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

fn google_stt_language_code(lang: &str) -> String {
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

/// Soniox のファイル文字起こしは Async API (`/v1/transcriptions`) を使用するため、
/// リアルタイム用モデル（`stt-rt-*`）が指定された場合は対応する `stt-async-*` へ自動正規化する。
fn normalize_soniox_async_model(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "stt-async-v6".to_string();
    }
    if let Some(rest) = trimmed.strip_prefix("stt-rt-") {
        return format!("stt-async-{rest}");
    }
    trimmed.to_string()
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
