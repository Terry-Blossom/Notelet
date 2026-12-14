use crate::models::{
    AudioCaptureCapabilities, AudioDeviceInfo, AudioSourceMode, RecordingStatus,
};
use crate::storage;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, Stream, StreamConfig};
use hound::{SampleFormat as WavSampleFormat, WavSpec, WavWriter};
use std::collections::VecDeque;
use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub(crate) const SILENCE_RMS_THRESHOLD: f64 = 0.002;
pub const TARGET_SAMPLE_RATE: u32 = 16_000;
pub const ANDROID_MIN_PLAYBACK_CAPTURE_API: u32 = 29;
/// Both モードでマイクと本体音声のタイムラインを揃える際に許容する最大スキュー（100ms @ 16kHz）。
pub const DUAL_MIX_MAX_SKEW_SAMPLES: usize = 1_600;

pub(crate) fn is_silent_rms(rms: f64) -> bool {
    rms < SILENCE_RMS_THRESHOLD
}

/// Android の API レベルから本体音声キャプチャ（AudioPlaybackCapture）の対応可否を判定する純粋関数。
pub fn evaluate_android_system_audio_support(api_level: u32) -> AudioCaptureCapabilities {
    if api_level >= ANDROID_MIN_PLAYBACK_CAPTURE_API {
        AudioCaptureCapabilities {
            supports_system_audio: true,
            android_api_level: Some(api_level),
            unsupported_reason: None,
        }
    } else {
        AudioCaptureCapabilities {
            supports_system_audio: false,
            android_api_level: Some(api_level),
            unsupported_reason: Some("android_api_below_29".to_string()),
        }
    }
}

/// 現在のプラットフォームにおける録音ソース対応状況を返す。
pub fn capture_capabilities() -> AudioCaptureCapabilities {
    #[cfg(target_os = "android")]
    {
        evaluate_android_system_audio_support(crate::android_audio::get_api_level())
    }
    #[cfg(not(target_os = "android"))]
    {
        AudioCaptureCapabilities {
            supports_system_audio: true,
            android_api_level: None,
            unsupported_reason: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemAudioCaptureAttempt {
    NotRequested,
    Succeeded,
    ApiUnsupported { api_level: u32 },
    PermissionDenied,
    CaptureFailed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FallbackDecision {
    pub effective_mode: AudioSourceMode,
    pub fallback_reason_code: Option<&'static str>,
    pub fallback_detail: Option<String>,
}

/// Android 本体音声キャプチャ結果から実効録音ソースとフォールバック理由を決定する純粋関数。
pub fn resolve_android_source_fallback(
    requested: AudioSourceMode,
    attempt: SystemAudioCaptureAttempt,
) -> FallbackDecision {
    if requested == AudioSourceMode::Mic {
        return FallbackDecision {
            effective_mode: AudioSourceMode::Mic,
            fallback_reason_code: None,
            fallback_detail: None,
        };
    }

    match attempt {
        SystemAudioCaptureAttempt::Succeeded => FallbackDecision {
            effective_mode: requested,
            fallback_reason_code: None,
            fallback_detail: None,
        },
        SystemAudioCaptureAttempt::ApiUnsupported { api_level } => FallbackDecision {
            effective_mode: AudioSourceMode::Mic,
            fallback_reason_code: Some("api_unsupported"),
            fallback_detail: if api_level > 0 {
                Some(format!("API {api_level}"))
            } else {
                None
            },
        },
        SystemAudioCaptureAttempt::PermissionDenied => FallbackDecision {
            effective_mode: AudioSourceMode::Mic,
            fallback_reason_code: Some("permission_denied"),
            fallback_detail: None,
        },
        SystemAudioCaptureAttempt::CaptureFailed(detail) => {
            let trimmed = detail.trim();
            FallbackDecision {
                effective_mode: AudioSourceMode::Mic,
                fallback_reason_code: Some("capture_failed"),
                fallback_detail: if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                },
            }
        }
        SystemAudioCaptureAttempt::NotRequested => FallbackDecision {
            effective_mode: AudioSourceMode::Mic,
            fallback_reason_code: Some("capture_failed"),
            fallback_detail: None,
        },
    }
}

/// インターリーブされた 16-bit PCM をモノラル f32（[-1.0, 1.0]）へ変換する純粋関数。
pub fn pcm_i16_interleaved_to_mono_f32(pcm: &[i16], channels: usize) -> Vec<f32> {
    if pcm.is_empty() {
        return Vec::new();
    }
    let ch = channels.max(1);
    if ch == 1 {
        return pcm
            .iter()
            .map(|&s| (s as f32 / 32_768.0).clamp(-1.0, 1.0))
            .collect();
    }
    pcm.chunks_exact(ch)
        .map(|frame| {
            let sum: f32 = frame.iter().map(|&s| s as f32 / 32_768.0).sum();
            (sum / ch as f32).clamp(-1.0, 1.0)
        })
        .collect()
}

/// チャンク境界を跨いで位相を保持する線形補間モノラルリサンプラー。
#[derive(Debug, Clone)]
pub struct LinearResampler {
    in_rate: u32,
    out_rate: u32,
    ratio: f64,
    pos: f64,
    prev_sample: Option<f32>,
}

impl LinearResampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let safe_in = in_rate.max(1);
        let safe_out = out_rate.max(1);
        Self {
            in_rate: safe_in,
            out_rate: safe_out,
            ratio: safe_in as f64 / safe_out as f64,
            pos: 0.0,
            prev_sample: None,
        }
    }

    pub fn in_rate(&self) -> u32 {
        self.in_rate
    }

    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if input.is_empty() {
            return Vec::new();
        }
        if self.in_rate == self.out_rate {
            self.prev_sample = input.last().copied();
            return input.iter().map(|&s| s.clamp(-1.0, 1.0)).collect();
        }

        let has_prev = self.prev_sample.is_some();
        let total_len = input.len() + usize::from(has_prev);
        let sample_at = |idx: usize| -> f32 {
            if let Some(prev) = self.prev_sample {
                if idx == 0 {
                    prev
                } else {
                    input[idx - 1]
                }
            } else {
                input[idx]
            }
        };

        let estimated = ((total_len as f64) / self.ratio).ceil().max(1.0) as usize + 2;
        let mut out = Vec::with_capacity(estimated);

        while (self.pos.floor() as usize) + 1 < total_len {
            let idx = self.pos.floor() as usize;
            let frac = (self.pos - idx as f64) as f32;
            let s0 = sample_at(idx);
            let s1 = sample_at(idx + 1);
            out.push((s0 + (s1 - s0) * frac).clamp(-1.0, 1.0));
            self.pos += self.ratio;
        }

        self.prev_sample = input.last().copied();
        if total_len > 1 {
            self.pos -= (total_len - 1) as f64;
            if self.pos < 0.0 {
                self.pos = 0.0;
            }
        }
        out
    }
}

/// クリップ防止のソフトリミッター。|x| <= 0.85 は無劣化で通し、超過分を滑らかに [-1.0, 1.0] に収める。
pub fn prevent_clip(sample: f32) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    const KNEE: f32 = 0.85;
    const HEADROOM: f32 = 1.0 - KNEE;
    let abs = sample.abs();
    if abs <= KNEE {
        sample
    } else {
        let compressed = KNEE + HEADROOM * ((abs - KNEE) / HEADROOM).tanh();
        sample.signum() * compressed.min(1.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MixedChunk {
    pub samples: Vec<f32>,
    pub mic_energy: f64,
    pub sys_energy: f64,
}

/// マイク・本体音声キューから時間合わせしてサンプルを取り出し、クリップ防止付きでミックスする純粋関数。
pub fn drain_and_mix_queues(
    mode: &AudioSourceMode,
    mic_queue: &mut VecDeque<f32>,
    sys_queue: &mut VecDeque<f32>,
    mic_gain: f32,
    system_gain: f32,
    max_skew_samples: usize,
    flush: bool,
) -> MixedChunk {
    let mut samples = Vec::new();
    let mut mic_energy = 0.0f64;
    let mut sys_energy = 0.0f64;

    match mode {
        AudioSourceMode::Mic => {
            sys_queue.clear();
            samples.reserve(mic_queue.len());
            while let Some(m) = mic_queue.pop_front() {
                mic_energy += (m as f64) * (m as f64);
                samples.push(prevent_clip(m * mic_gain));
            }
        }
        AudioSourceMode::System => {
            mic_queue.clear();
            samples.reserve(sys_queue.len());
            while let Some(s) = sys_queue.pop_front() {
                sys_energy += (s as f64) * (s as f64);
                samples.push(prevent_clip(s * system_gain));
            }
        }
        AudioSourceMode::Both => {
            let common = mic_queue.len().min(sys_queue.len());
            samples.reserve(common);
            for _ in 0..common {
                let m = mic_queue.pop_front().unwrap_or(0.0);
                let s = sys_queue.pop_front().unwrap_or(0.0);
                mic_energy += (m as f64) * (m as f64);
                sys_energy += (s as f64) * (s as f64);
                samples.push(prevent_clip(m * mic_gain + s * system_gain));
            }

            if flush {
                while let Some(m) = mic_queue.pop_front() {
                    mic_energy += (m as f64) * (m as f64);
                    samples.push(prevent_clip(m * mic_gain));
                }
                while let Some(s) = sys_queue.pop_front() {
                    sys_energy += (s as f64) * (s as f64);
                    samples.push(prevent_clip(s * system_gain));
                }
            } else if mic_queue.len() > max_skew_samples {
                let excess = mic_queue.len() - max_skew_samples;
                for _ in 0..excess {
                    if let Some(m) = mic_queue.pop_front() {
                        mic_energy += (m as f64) * (m as f64);
                        samples.push(prevent_clip(m * mic_gain));
                    }
                }
            } else if sys_queue.len() > max_skew_samples {
                let excess = sys_queue.len() - max_skew_samples;
                for _ in 0..excess {
                    if let Some(s) = sys_queue.pop_front() {
                        sys_energy += (s as f64) * (s as f64);
                        samples.push(prevent_clip(s * system_gain));
                    }
                }
            }
        }
    }

    MixedChunk {
        samples,
        mic_energy,
        sys_energy,
    }
}

type PendingSourceSwitch = Arc<Mutex<Option<(AudioSourceMode, Option<String>)>>>;

pub struct AudioManager {
    runtime: Arc<Mutex<RecordingRuntime>>,
    live_chunk_pcm: Arc<Mutex<Vec<i16>>>,
    live_chunk_energy: Arc<Mutex<(f64, f64)>>,
    stop_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    pending_source_switch: PendingSourceSwitch,
    #[cfg(target_os = "android")]
    android_sys_queue: Arc<Mutex<VecDeque<f32>>>,
    #[cfg(target_os = "android")]
    android_revoked_flag: Arc<AtomicBool>,
    #[cfg(target_os = "android")]
    android_revoked_reason: Arc<Mutex<Option<String>>>,
    #[cfg(target_os = "android")]
    android_fallback_to_mic_flag: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

struct RecordingRuntime {
    state: String,
    elapsed_ms: u64,
    level_rms: f32,
    waveform: Vec<f32>,
    device_name: String,
    source_mode: AudioSourceMode,
    is_silent_warning: bool,
    silent_since: Option<Instant>,
    error_message: Option<String>,
    recovery_hint: Option<String>,
    temp_wav_path: Option<PathBuf>,
    fallback_reason: Option<String>,
    fallback_detail: Option<String>,
}

impl Default for RecordingRuntime {
    fn default() -> Self {
        Self {
            state: "idle".to_string(),
            elapsed_ms: 0,
            level_rms: 0.0,
            waveform: vec![0.0; 48],
            device_name: String::new(),
            source_mode: AudioSourceMode::Mic,
            is_silent_warning: false,
            silent_since: None,
            error_message: None,
            recovery_hint: None,
            temp_wav_path: None,
            fallback_reason: None,
            fallback_detail: None,
        }
    }
}

impl RecordingRuntime {
    fn to_status(&self) -> RecordingStatus {
        RecordingStatus {
            state: self.state.clone(),
            elapsed_ms: self.elapsed_ms,
            level_rms: self.level_rms,
            waveform: self.waveform.clone(),
            device_name: self.device_name.clone(),
            source_mode: self.source_mode.clone(),
            is_silent_warning: self.is_silent_warning,
            error_message: self.error_message.clone(),
            recovery_hint: self.recovery_hint.clone(),
            temp_wav_path: self
                .temp_wav_path
                .as_ref()
                .map(|p| p.to_string_lossy().to_string()),
            fallback_reason: self.fallback_reason.clone(),
            fallback_detail: self.fallback_detail.clone(),
        }
    }
}

impl AudioManager {
    pub fn new() -> Self {
        Self {
            runtime: Arc::new(Mutex::new(RecordingRuntime::default())),
            live_chunk_pcm: Arc::new(Mutex::new(Vec::new())),
            live_chunk_energy: Arc::new(Mutex::new((0.0, 0.0))),
            stop_flag: Arc::new(AtomicBool::new(false)),
            paused_flag: Arc::new(AtomicBool::new(false)),
            pending_source_switch: Arc::new(Mutex::new(None)),
            #[cfg(target_os = "android")]
            android_sys_queue: Arc::new(Mutex::new(VecDeque::new())),
            #[cfg(target_os = "android")]
            android_revoked_flag: Arc::new(AtomicBool::new(false)),
            #[cfg(target_os = "android")]
            android_revoked_reason: Arc::new(Mutex::new(None)),
            #[cfg(target_os = "android")]
            android_fallback_to_mic_flag: Arc::new(AtomicBool::new(false)),
            worker: None,
        }
    }

    /// メモリ上の 16kHz/mono i16 録音バッファから直接 `pcm_s16le` バイト列を取り出す（ディスク WAV 書き出しゼロ）。
    /// 戻り値: `(pcm_s16le_bytes, rms, elapsed_ms)`
    pub fn take_live_pcm_bytes(&self, min_samples: usize) -> Option<(Vec<u8>, f64, u64)> {
        let samples = {
            let mut buf = self.live_chunk_pcm.lock().ok()?;
            if buf.len() < min_samples {
                return None;
            }
            std::mem::replace(&mut *buf, Vec::with_capacity(min_samples.max(4096)))
        };
        let mut sum_sq = 0.0f64;
        let mut pcm_bytes = Vec::with_capacity(samples.len() * 2);
        for &s in &samples {
            let f = s as f64 / i16::MAX as f64;
            sum_sq += f * f;
            pcm_bytes.extend_from_slice(&s.to_le_bytes());
        }
        let rms = (sum_sq / samples.len().max(1) as f64).sqrt();
        let elapsed_ms = self
            .runtime
            .lock()
            .ok()
            .map(|r| r.elapsed_ms)
            .unwrap_or(0);
        Some((pcm_bytes, rms, elapsed_ms))
    }

    pub fn take_live_chunk(&self, min_samples: usize) -> Option<(PathBuf, u64, &'static str)> {
        let samples = {
            let mut buf = self.live_chunk_pcm.lock().ok()?;
            if buf.len() < min_samples {
                return None;
            }
            std::mem::replace(&mut *buf, Vec::with_capacity(min_samples.max(4096)))
        };
        let (mic_e, sys_e) = self
            .live_chunk_energy
            .lock()
            .ok()
            .map(|mut e| {
                let cur = *e;
                *e = (0.0, 0.0);
                cur
            })
            .unwrap_or((0.0, 0.0));
        let mut sum_sq = 0.0f64;
        for &s in &samples {
            let f = s as f64 / i16::MAX as f64;
            sum_sq += f * f;
        }
        let rms = (sum_sq / samples.len().max(1) as f64).sqrt();
        if is_silent_rms(rms) {
            return None;
        }
        let (elapsed_ms, source_mode) = self
            .runtime
            .lock()
            .ok()
            .map(|r| (r.elapsed_ms, r.source_mode.clone()))
            .unwrap_or((0, AudioSourceMode::Mic));
        let dominant_source = match source_mode {
            AudioSourceMode::Mic => "mic",
            AudioSourceMode::System => "system",
            AudioSourceMode::Both => {
                if mic_e >= sys_e * 0.75 {
                    "mic"
                } else {
                    "system"
                }
            }
        };
        let dir = storage::app_data_dir().join("temp_recordings");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("live_{}.wav", Uuid::new_v4()));
        let spec = WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: WavSampleFormat::Int,
        };
        if let Ok(mut w) = WavWriter::create(&path, spec) {
            for s in samples {
                let _ = w.write_sample(s);
            }
            let _ = w.finalize();
            return Some((path, elapsed_ms, dominant_source));
        }
        None
    }

    pub fn list_devices() -> Vec<AudioDeviceInfo> {
        let host = cpal::default_host();
        #[cfg(target_os = "linux")]
        eprintln!("[audio] listing devices host={:?}", host.id());
        let mut devices = Vec::new();
        let default_in_name = host
            .default_input_device()
            .and_then(|d| d.name().ok())
            .unwrap_or_default();
        if let Ok(inputs) = host.input_devices() {
            for (idx, dev) in inputs.enumerate() {
                if let Ok(name) = dev.name() {
                    #[cfg(target_os = "linux")]
                    let is_monitor = name.to_ascii_lowercase().contains("monitor");
                    #[cfg(not(target_os = "linux"))]
                    let is_monitor = false;
                    devices.push(AudioDeviceInfo {
                        id: format!("in:{idx}:{name}"),
                        is_default: name == default_in_name,
                        name: if is_monitor {
                            format!("{name}（システム音声）")
                        } else {
                            name
                        },
                        kind: if is_monitor { "loopback" } else { "input" }.to_string(),
                    });
                }
            }
        }
        // Android はループバック録音非対応のため出力デバイスを列挙しない。
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let default_out_name = host
            .default_output_device()
            .and_then(|d| d.name().ok())
            .unwrap_or_default();
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        if let Ok(outputs) = host.output_devices() {
            for (idx, dev) in outputs.enumerate() {
                if let Ok(name) = dev.name() {
                    devices.push(AudioDeviceInfo {
                        id: format!("out:{idx}:{name}"),
                        is_default: name == default_out_name,
                        name: format!("{name}（システム音声）"),
                        kind: "loopback".to_string(),
                    });
                }
            }
        }
        #[cfg(target_os = "linux")]
        for device in &devices {
            eprintln!(
                "[audio] listed device id={:?} name={:?} kind={}",
                device.id, device.name, device.kind
            );
        }
        devices
    }

    pub fn status(&self) -> RecordingStatus {
        let rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        rt.to_status()
    }

    #[cfg(target_os = "android")]
    pub fn prepare_android_system_audio_sink(&mut self) {
        if let Ok(mut q) = self.android_sys_queue.lock() {
            q.clear();
        }
        self.android_revoked_flag.store(false, Ordering::SeqCst);
        self.android_fallback_to_mic_flag
            .store(false, Ordering::SeqCst);
        if let Ok(mut r) = self.android_revoked_reason.lock() {
            *r = None;
        }
        crate::android_audio::register_sink(
            Arc::clone(&self.android_sys_queue),
            Arc::clone(&self.paused_flag),
            Arc::clone(&self.android_revoked_flag),
            Arc::clone(&self.android_revoked_reason),
        );
    }

    #[cfg(target_os = "android")]
    pub fn paused_system_audio_mode(&self) -> Option<AudioSourceMode> {
        let rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.state == "paused"
            && matches!(rt.source_mode, AudioSourceMode::System | AudioSourceMode::Both)
        {
            Some(rt.source_mode.clone())
        } else {
            None
        }
    }

    #[cfg(target_os = "android")]
    pub fn apply_android_resume_fallback(&mut self, decision: &FallbackDecision) {
        if decision.effective_mode == AudioSourceMode::Mic
            && decision.fallback_reason_code.is_some()
        {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            rt.source_mode = AudioSourceMode::Mic;
            rt.fallback_reason = decision.fallback_reason_code.map(str::to_string);
            rt.fallback_detail = decision.fallback_detail.clone();
            self.android_fallback_to_mic_flag
                .store(true, Ordering::SeqCst);
        }
    }

    pub fn start(
        &mut self,
        source_mode: AudioSourceMode,
        device_id: Option<String>,
        mic_gain: f32,
        system_gain: f32,
        note_id: Option<&str>,
    ) -> Result<RecordingStatus, String> {
        self.start_with_decision(
            FallbackDecision {
                effective_mode: source_mode,
                fallback_reason_code: None,
                fallback_detail: None,
            },
            device_id,
            mic_gain,
            system_gain,
            note_id,
        )
    }

    pub fn start_with_decision(
        &mut self,
        decision: FallbackDecision,
        device_id: Option<String>,
        mic_gain: f32,
        system_gain: f32,
        note_id: Option<&str>,
    ) -> Result<RecordingStatus, String> {
        let mg = mic_gain.clamp(0.1, 3.0);
        let sg = system_gain.clamp(0.1, 3.0);
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.start_inner(decision, device_id, mg, sg, note_id)
        }))
        .unwrap_or_else(|_| Err("録音デバイスの初期化中に予期しないエラーが発生しました。入力デバイスを確認してください。".to_string()))
    }

    fn start_inner(
        &mut self,
        decision: FallbackDecision,
        device_id: Option<String>,
        mic_gain: f32,
        system_gain: f32,
        note_id: Option<&str>,
    ) -> Result<RecordingStatus, String> {
        if let Some(handle) = self.worker.take() {
            self.stop_flag.store(true, Ordering::SeqCst);
            let _ = handle.join();
        }

        let source_mode = decision.effective_mode;
        let fallback_reason = decision.fallback_reason_code.map(str::to_string);
        let fallback_detail = decision.fallback_detail;

        let host = cpal::default_host();

        let pick_input_device = |did: Option<&String>| -> Option<Device> {
            if let Some(d_str) = did {
                if d_str.starts_with("in:") {
                    let target_name = d_str.splitn(3, ':').nth(2).unwrap_or("");
                    if let Some(found) = host
                        .input_devices()
                        .ok()
                        .and_then(|mut it| it.find(|d| d.name().ok().as_deref() == Some(target_name)))
                    {
                        return Some(found);
                    }
                }
            }
            host.default_input_device()
        };

        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let pick_output_device = |did: Option<&String>| -> Option<Device> {
            if let Some(d_str) = did {
                if d_str.starts_with("out:") {
                    let target_name = d_str
                        .splitn(3, ':')
                        .nth(2)
                        .unwrap_or("")
                        .trim_end_matches("（システム音声）");
                    if let Some(found) = host
                        .output_devices()
                        .ok()
                        .and_then(|mut it| it.find(|d| d.name().ok().as_deref() == Some(target_name)))
                    {
                        return Some(found);
                    }
                }
            }
            host.default_output_device()
        };

        // System のみ指定時はマイクを開かない。
        let mic_device = if matches!(source_mode, AudioSourceMode::Mic | AudioSourceMode::Both) {
            Some(pick_input_device(device_id.as_ref()).ok_or_else(|| {
                "マイク入力デバイスが見つかりません。OSのマイク権限を確認してください。".to_string()
            })?)
        } else {
            None
        };

        #[cfg(target_os = "linux")]
        let sys_device = if matches!(source_mode, AudioSourceMode::System | AudioSourceMode::Both) {
            let default_output_name = host
                .default_output_device()
                .and_then(|device| device.name().ok())
                .map(|name| name.to_ascii_lowercase());
            let selected_monitor = if source_mode == AudioSourceMode::System {
                device_id.as_ref().and_then(|id| {
                    if id.starts_with("in:") {
                        let target_name = id.splitn(3, ':').nth(2).unwrap_or("");
                        host.input_devices().ok().and_then(|mut it| {
                            it.find(|d| {
                                d.name().ok().as_deref() == Some(target_name)
                                    && target_name.to_ascii_lowercase().contains("monitor")
                            })
                        })
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            Some(
                selected_monitor
                    .or_else(|| {
                        host.input_devices().ok().and_then(|mut devices| {
                            devices.find(|device| {
                                let Ok(name) = device.name() else {
                                    return false;
                                };
                                let name = name.to_ascii_lowercase();
                                name.contains("monitor")
                                    && default_output_name
                                        .as_ref()
                                        .is_some_and(|output| name.contains(output))
                            })
                        })
                    })
                    .or_else(|| {
                        host.input_devices().ok().and_then(|mut devices| {
                            devices.find(|device| {
                                device
                                    .name()
                                    .map(|name| name.to_ascii_lowercase().contains("monitor"))
                                    .unwrap_or(false)
                            })
                        })
                    })
                    .ok_or_else(|| {
                        "システム音声のモニターデバイスが見つかりません。PipeWire/PulseAudio のモニター入力を有効にしてください。".to_string()
                    })?,
            )
        } else {
            None
        };
        #[cfg(target_os = "android")]
        let sys_device: Option<Device> = None;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let sys_device = if matches!(source_mode, AudioSourceMode::System | AudioSourceMode::Both) {
            Some(pick_output_device(device_id.as_ref()).ok_or_else(|| {
                "システム音声（出力デバイス）が見つかりません。".to_string()
            })?)
        } else {
            None
        };

        eprintln!(
            "[audio] host={:?} mode={:?} microphone={:?} system_device={:?}",
            host.id(),
            source_mode,
            mic_device.as_ref().and_then(|device| device.name().ok()),
            sys_device.as_ref().and_then(|device| device.name().ok())
        );

        #[cfg(target_os = "android")]
        let device_name = match (&source_mode, &mic_device) {
            (AudioSourceMode::Both, Some(m)) => format!(
                "{} + 本体音声",
                m.name().unwrap_or_else(|_| "マイク".to_string())
            ),
            (AudioSourceMode::Both, None) => "マイク + 本体音声".to_string(),
            (AudioSourceMode::System, _) => "本体音声".to_string(),
            (AudioSourceMode::Mic, Some(m)) => m.name().unwrap_or_else(|_| "マイク".to_string()),
            (AudioSourceMode::Mic, None) => "マイク".to_string(),
        };
        #[cfg(not(target_os = "android"))]
        let device_name = match (&mic_device, &sys_device) {
            (Some(m), Some(s)) => format!(
                "{} + {}",
                m.name().unwrap_or_else(|_| "マイク".to_string()),
                s.name().unwrap_or_else(|_| "システム音声".to_string())
            ),
            (Some(m), None) => m.name().unwrap_or_else(|_| "マイク".to_string()),
            (None, Some(s)) => format!("{}（本体音声）", s.name().unwrap_or_else(|_| "スピーカー".to_string())),
            (None, None) => "既定デバイス".to_string(),
        };

        let temp_dir = storage::app_data_dir().join("temp_recordings");
        let _ = std::fs::create_dir_all(&temp_dir);
        let wav_filename = build_temp_recording_filename(note_id);
        let wav_path = temp_dir.join(wav_filename);

        self.stop_flag.store(false, Ordering::SeqCst);
        self.paused_flag.store(false, Ordering::SeqCst);
        if let Ok(mut buf) = self.live_chunk_pcm.lock() {
            buf.clear();
        }
        if let Ok(mut e) = self.live_chunk_energy.lock() {
            *e = (0.0, 0.0);
        }

        {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            *rt = RecordingRuntime {
                state: "recording".to_string(),
                elapsed_ms: 0,
                level_rms: 0.0,
                waveform: vec![0.0; 48],
                device_name: device_name.clone(),
                source_mode: source_mode.clone(),
                is_silent_warning: false,
                silent_since: Some(Instant::now()),
                error_message: None,
                recovery_hint: None,
                temp_wav_path: Some(wav_path.clone()),
                fallback_reason,
                fallback_detail,
            };
        }

        *self
            .pending_source_switch
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let runtime = Arc::clone(&self.runtime);
        let stop_flag = Arc::clone(&self.stop_flag);
        let paused_flag = Arc::clone(&self.paused_flag);
        let pending_source_switch = Arc::clone(&self.pending_source_switch);
        let chunk_cb = Arc::clone(&self.live_chunk_pcm);
        let energy_cb = Arc::clone(&self.live_chunk_energy);
        #[cfg(target_os = "android")]
        let android_sys_queue = Arc::clone(&self.android_sys_queue);
        #[cfg(target_os = "android")]
        let android_revoked_flag = Arc::clone(&self.android_revoked_flag);
        #[cfg(target_os = "android")]
        let android_revoked_reason = Arc::clone(&self.android_revoked_reason);
        #[cfg(target_os = "android")]
        let android_fallback_to_mic_flag = Arc::clone(&self.android_fallback_to_mic_flag);

        let wav_path_clone = wav_path.clone();
        let initial_mode = source_mode.clone();
        let handle = thread::spawn(move || {
            let spec = WavSpec {
                channels: 1,
                sample_rate: TARGET_SAMPLE_RATE,
                bits_per_sample: 16,
                sample_format: WavSampleFormat::Int,
            };
            let mut writer = match WavWriter::create(&wav_path_clone, spec) {
                Ok(w) => Some(w),
                Err(e) => {
                    let mut rt = runtime.lock().unwrap_or_else(|e| e.into_inner());
                    rt.state = "error".to_string();
                    rt.error_message = Some(format!("録音ファイルを作成できません: {e}"));
                    rt.recovery_hint = Some("ディスクの空き容量と書き込み権限を確認してください。".to_string());
                    #[cfg(target_os = "android")]
                    {
                        crate::android_audio::unregister_sink();
                        crate::android_audio::stop_system_audio_capture(false);
                    }
                    return;
                }
            };

            let mic_queue = Arc::new(Mutex::new(VecDeque::<f32>::new()));
            #[cfg(target_os = "android")]
            let sys_queue = android_sys_queue;
            #[cfg(not(target_os = "android"))]
            let sys_queue = Arc::new(Mutex::new(VecDeque::<f32>::new()));
            let mut streams: Vec<Stream> = Vec::new();
            #[cfg_attr(not(target_os = "android"), allow(unused_mut))]
            let mut active_mode = initial_mode;
            #[cfg(target_os = "android")]
            let mut mic_stream_open = false;

            if let Some(ref mdev) = mic_device {
                match build_resampled_stream(mdev, false, Arc::clone(&mic_queue), Arc::clone(&paused_flag), Arc::clone(&runtime)) {
                    Ok(s) => {
                        if let Err(e) = s.play() {
                            let mut rt = runtime.lock().unwrap_or_else(|e| e.into_inner());
                            rt.state = "error".to_string();
                            rt.error_message = Some(format!("マイクストリーム開始に失敗: {e}"));
                            #[cfg(target_os = "android")]
                            {
                                crate::android_audio::unregister_sink();
                                crate::android_audio::stop_system_audio_capture(false);
                            }
                            return;
                        }
                        streams.push(s);
                        #[cfg(target_os = "android")]
                        {
                            mic_stream_open = true;
                        }
                    }
                    Err(e) => {
                        let mut rt = runtime.lock().unwrap_or_else(|e| e.into_inner());
                        rt.state = "error".to_string();
                        rt.error_message = Some(e);
                        #[cfg(target_os = "android")]
                        {
                            crate::android_audio::unregister_sink();
                            crate::android_audio::stop_system_audio_capture(false);
                        }
                        return;
                    }
                }
            }

            if let Some(ref sdev) = sys_device {
                match build_resampled_stream(
                    sdev,
                    !cfg!(target_os = "linux"),
                    Arc::clone(&sys_queue),
                    Arc::clone(&paused_flag),
                    Arc::clone(&runtime),
                ) {
                    Ok(s) => {
                        if let Err(e) = s.play() {
                            if active_mode == AudioSourceMode::System {
                                let mut rt = runtime.lock().unwrap_or_else(|e| e.into_inner());
                                rt.state = "error".to_string();
                                rt.error_message = Some(format!("本体音声ストリーム開始に失敗: {e}"));
                                return;
                            }
                        } else {
                            streams.push(s);
                        }
                    }
                    Err(e) => {
                        if active_mode == AudioSourceMode::System {
                            let mut rt = runtime.lock().unwrap_or_else(|e| e.into_inner());
                            rt.state = "error".to_string();
                            rt.error_message = Some(e);
                            return;
                        }
                    }
                }
            }

            let mut last_tick = Instant::now();
            let stream_started = Instant::now();
            let mut mic_sample_count = 0usize;
            let mut sys_sample_count = 0usize;
            let mut mic_no_samples_reported = false;
            let mut sys_no_samples_reported = false;
            let mut last_flush = Instant::now();
            while !stop_flag.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(45));
                let now = Instant::now();
                let dt = now.duration_since(last_tick).as_millis() as u64;
                last_tick = now;

                if let Some((next_mode, next_did)) = pending_source_switch
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                {
                    streams.clear();
                    if let Ok(mut mq) = mic_queue.lock() {
                        mq.clear();
                    }
                    if let Ok(mut sq) = sys_queue.lock() {
                        sq.clear();
                    }
                    let switch_host = cpal::default_host();
                    let want_mic = matches!(next_mode, AudioSourceMode::Mic | AudioSourceMode::Both);
                    let want_sys = matches!(next_mode, AudioSourceMode::System | AudioSourceMode::Both);
                    let mut new_dev_name = String::new();

                    if want_mic {
                        let mdev = if let Some(ref d_str) = next_did {
                            if d_str.starts_with("in:") {
                                let target_name = d_str.splitn(3, ':').nth(2).unwrap_or("");
                                switch_host
                                    .input_devices()
                                    .ok()
                                    .and_then(|mut it| it.find(|d| d.name().ok().as_deref() == Some(target_name)))
                                    .or_else(|| switch_host.default_input_device())
                            } else {
                                switch_host.default_input_device()
                            }
                        } else {
                            switch_host.default_input_device()
                        };
                        if let Some(mdev) = mdev {
                            new_dev_name = mdev.name().unwrap_or_else(|_| "Microphone".to_string());
                            if let Ok(s) = build_resampled_stream(
                                &mdev,
                                false,
                                Arc::clone(&mic_queue),
                                Arc::clone(&paused_flag),
                                Arc::clone(&runtime),
                            ) {
                                if s.play().is_ok() {
                                    streams.push(s);
                                }
                            }
                        }
                    }

                    #[cfg(not(target_os = "android"))]
                    if want_sys {
                        #[cfg(target_os = "linux")]
                        let sdev = {
                            let default_output_name = switch_host
                                .default_output_device()
                                .and_then(|d| d.name().ok())
                                .map(|n| n.to_ascii_lowercase());
                            switch_host
                                .input_devices()
                                .ok()
                                .and_then(|it| {
                                    let list: Vec<Device> = it.collect();
                                    list.into_iter().find(|d| {
                                        let lower = d.name().unwrap_or_default().to_ascii_lowercase();
                                        lower.contains(".monitor")
                                            && default_output_name
                                                .as_ref()
                                                .map(|dn| lower.contains(dn))
                                                .unwrap_or(true)
                                    })
                                })
                        };
                        #[cfg(not(target_os = "linux"))]
                        let sdev = {
                            if let Some(ref d_str) = next_did {
                                if d_str.starts_with("out:") {
                                    let target_name = d_str
                                        .splitn(3, ':')
                                        .nth(2)
                                        .unwrap_or("")
                                        .trim_end_matches("（システム音声）");
                                    switch_host
                                        .output_devices()
                                        .ok()
                                        .and_then(|mut it| it.find(|d| d.name().ok().as_deref() == Some(target_name)))
                                        .or_else(|| switch_host.default_output_device())
                                } else {
                                    switch_host.default_output_device()
                                }
                            } else {
                                switch_host.default_output_device()
                            }
                        };
                        if let Some(sdev) = sdev {
                            let sname = sdev.name().unwrap_or_else(|_| "System Audio".to_string());
                            if new_dev_name.is_empty() {
                                new_dev_name = format!("{sname} (Loopback)");
                            } else {
                                new_dev_name = format!("{new_dev_name} + {sname}");
                            }
                            if let Ok(s) = build_resampled_stream(
                                &sdev,
                                !cfg!(target_os = "linux"),
                                Arc::clone(&sys_queue),
                                Arc::clone(&paused_flag),
                                Arc::clone(&runtime),
                            ) {
                                if s.play().is_ok() {
                                    streams.push(s);
                                }
                            }
                        }
                    }

                    active_mode = next_mode.clone();
                    let mut rt = runtime.lock().unwrap_or_else(|e| e.into_inner());
                    rt.source_mode = next_mode;
                    if !new_dev_name.is_empty() {
                        rt.device_name = new_dev_name;
                    }
                }

                if paused_flag.load(Ordering::SeqCst) {
                    if let Ok(mut mq) = mic_queue.lock() {
                        mq.clear();
                    }
                    if let Ok(mut sq) = sys_queue.lock() {
                        sq.clear();
                    }
                    continue;
                }

                #[cfg(target_os = "android")]
                {
                    let revoked = android_revoked_flag.swap(false, Ordering::SeqCst);
                    let resume_fallback = android_fallback_to_mic_flag.swap(false, Ordering::SeqCst);
                    if (revoked || resume_fallback) && active_mode != AudioSourceMode::Mic {
                        if revoked {
                            let detail = android_revoked_reason
                                .lock()
                                .ok()
                                .and_then(|mut r| r.take());
                            let mut rt = runtime.lock().unwrap_or_else(|e| e.into_inner());
                            rt.source_mode = AudioSourceMode::Mic;
                            rt.fallback_reason = Some("capture_failed".to_string());
                            rt.fallback_detail = detail;
                        }
                        active_mode = AudioSourceMode::Mic;
                        if !mic_stream_open {
                            let fallback_host = cpal::default_host();
                            match fallback_host
                                .default_input_device()
                                .ok_or_else(|| "マイク入力デバイスが見つかりません。".to_string())
                                .and_then(|mdev| {
                                    let mname = mdev.name().unwrap_or_else(|_| "マイク".to_string());
                                    let s = build_resampled_stream(
                                        &mdev,
                                        false,
                                        Arc::clone(&mic_queue),
                                        Arc::clone(&paused_flag),
                                        Arc::clone(&runtime),
                                    )?;
                                    s.play()
                                        .map_err(|e| format!("マイクストリーム開始に失敗: {e}"))?;
                                    Ok((s, mname))
                                }) {
                                Ok((s, mname)) => {
                                    streams.push(s);
                                    mic_stream_open = true;
                                    let mut rt = runtime.lock().unwrap_or_else(|e| e.into_inner());
                                    rt.device_name = mname;
                                }
                                Err(err) => {
                                    let mut rt = runtime.lock().unwrap_or_else(|e| e.into_inner());
                                    rt.state = "error".to_string();
                                    rt.error_message = Some(err);
                                    break;
                                }
                            }
                        } else {
                            let mut rt = runtime.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(m) = mic_device.as_ref() {
                                rt.device_name = m.name().unwrap_or_else(|_| "マイク".to_string());
                            }
                        }
                    }
                }

                {
                    let mut rt = runtime.lock().unwrap_or_else(|e| e.into_inner());
                    if rt.state == "recording" {
                        rt.elapsed_ms += dt;
                    }
                }

                let (mixed, drained_mic, drained_sys) = {
                    let mut mq = mic_queue.lock().unwrap_or_else(|e| e.into_inner());
                    let mut sq = sys_queue.lock().unwrap_or_else(|e| e.into_inner());
                    let mic_before = mq.len();
                    let sys_before = sq.len();
                    let chunk = drain_and_mix_queues(
                        &active_mode,
                        &mut mq,
                        &mut sq,
                        mic_gain,
                        system_gain,
                        DUAL_MIX_MAX_SKEW_SAMPLES,
                        false,
                    );
                    (
                        chunk,
                        mic_before.saturating_sub(mq.len()),
                        sys_before.saturating_sub(sq.len()),
                    )
                };
                mic_sample_count += drained_mic;
                sys_sample_count += drained_sys;

                let has_sys_source = sys_device.is_some()
                    || (cfg!(target_os = "android")
                        && matches!(active_mode, AudioSourceMode::System | AudioSourceMode::Both));
                if stream_started.elapsed() >= Duration::from_secs(2) {
                    if mic_device.is_some() && mic_sample_count == 0 && !mic_no_samples_reported {
                        eprintln!(
                            "[audio] no microphone samples received after 2s; total_samples={mic_sample_count}"
                        );
                        mic_no_samples_reported = true;
                    }
                    if has_sys_source && sys_sample_count == 0 && !sys_no_samples_reported {
                        eprintln!(
                            "[audio] no system-audio samples received after 2s; total_samples={sys_sample_count}"
                        );
                        sys_no_samples_reported = true;
                    }
                }

                if mixed.mic_energy > 0.0 || mixed.sys_energy > 0.0 {
                    if let Ok(mut eg) = energy_cb.lock() {
                        eg.0 += mixed.mic_energy;
                        eg.1 += mixed.sys_energy;
                    }
                }

                if mixed.samples.is_empty() {
                    // In System mode when nothing is playing, loopback may produce no packets
                    if active_mode == AudioSourceMode::System {
                        let mut rt = runtime.lock().unwrap_or_else(|e| e.into_inner());
                        rt.level_rms = 0.0;
                        rt.waveform.remove(0);
                        rt.waveform.push(0.0);
                    }
                    continue;
                }

                process_16k_samples(&mixed.samples, &mut writer, &chunk_cb, &runtime);
                if last_flush.elapsed() >= Duration::from_secs(1) {
                    if let Some(ref mut w) = writer {
                        let _ = w.flush();
                    }
                    last_flush = Instant::now();
                }
            }

            // 停止時にバッファへ残っている端数サンプルをフラッシュする。
            if !paused_flag.load(Ordering::SeqCst) {
                let flushed = {
                    let mut mq = mic_queue.lock().unwrap_or_else(|e| e.into_inner());
                    let mut sq = sys_queue.lock().unwrap_or_else(|e| e.into_inner());
                    drain_and_mix_queues(
                        &active_mode,
                        &mut mq,
                        &mut sq,
                        mic_gain,
                        system_gain,
                        DUAL_MIX_MAX_SKEW_SAMPLES,
                        true,
                    )
                };
                if !flushed.samples.is_empty() {
                    process_16k_samples(&flushed.samples, &mut writer, &chunk_cb, &runtime);
                }
            }

            drop(streams);
            #[cfg(target_os = "android")]
            {
                crate::android_audio::unregister_sink();
                crate::android_audio::stop_system_audio_capture(false);
            }
            eprintln!(
                "[audio] recording stream ended; microphone_samples={mic_sample_count} system_samples={sys_sample_count}"
            );
            if let Some(w) = writer.take() {
                let _ = w.finalize();
            }
        });

        self.worker = Some(handle);
        Ok(self.status())
    }

    pub fn switch_source(
        &mut self,
        source_mode: AudioSourceMode,
        device_id: Option<String>,
    ) -> Result<RecordingStatus, String> {
        let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.state != "recording" && rt.state != "paused" {
            return Err("録音中ではありません。".to_string());
        }
        *self
            .pending_source_switch
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((source_mode.clone(), device_id));
        rt.source_mode = source_mode;
        rt.fallback_reason = None;
        rt.fallback_detail = None;
        Ok(rt.to_status())
    }

    pub fn pause(&mut self) -> RecordingStatus {
        self.paused_flag.store(true, Ordering::SeqCst);
        #[cfg(target_os = "android")]
        let should_release_projection = {
            let rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            matches!(rt.source_mode, AudioSourceMode::System | AudioSourceMode::Both)
        };
        #[cfg(target_os = "android")]
        if should_release_projection {
            // 一時停止時に MediaProjection と AudioRecord を確実に解放する（通知サービスは継続）。
            crate::android_audio::stop_system_audio_capture(true);
        }
        let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.state == "recording" {
            rt.state = "paused".to_string();
        }
        let mut status = rt.to_status();
        status.level_rms = 0.0;
        status.is_silent_warning = false;
        status
    }

    pub fn resume(&mut self) -> RecordingStatus {
        self.paused_flag.store(false, Ordering::SeqCst);
        let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.state == "paused" {
            rt.state = "recording".to_string();
            rt.silent_since = Some(Instant::now());
        }
        rt.to_status()
    }

    pub fn begin_stop(&mut self) -> Option<std::thread::JoinHandle<()>> {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.worker.take()
    }

    pub fn finish_stop(&mut self) -> RecordingStatus {
        #[cfg(target_os = "android")]
        {
            crate::android_audio::unregister_sink();
            crate::android_audio::stop_system_audio_capture(false);
        }
        let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        rt.state = "idle".to_string();
        rt.level_rms = 0.0;
        rt.to_status()
    }

    pub fn stop(&mut self) -> RecordingStatus {
        if let Some(handle) = self.begin_stop() {
            let _ = handle.join();
        }
        self.finish_stop()
    }
}

pub fn build_temp_recording_filename(note_id: Option<&str>) -> String {
    let safe_id: String = note_id
        .unwrap_or("")
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if safe_id.is_empty() {
        format!("rec_{}.wav", Uuid::new_v4())
    } else {
        format!("rec_{}_{}.wav", safe_id, Uuid::new_v4())
    }
}

impl Default for AudioManager {
    fn default() -> Self {
        Self::new()
    }
}

pub type _UnusedBuf = BufWriter<File>;

fn normalize_i32(sample: i32) -> f32 {
    (sample as f64 / 2_147_483_648.0) as f32
}

fn normalize_u32(sample: u32) -> f32 {
    ((sample as f64 - 2_147_483_648.0) / 2_147_483_648.0) as f32
}

/// OS のオーディオ入力段階から 16kHz / モノラル（対応しない場合は 16kHz 以上の最小レート・最小チャンネル）を優先選択し、
/// リサンプリングとメモリ帯域の CPU 消費を抑える。
fn select_preferred_16k_mono_input(device: &Device) -> Option<cpal::SupportedStreamConfig> {
    let ranges = device.supported_input_configs().ok()?;
    let target_sr = cpal::SampleRate(TARGET_SAMPLE_RATE);
    let mut best: Option<(u16, u32, cpal::SupportedStreamConfig)> = None;
    for range in ranges {
        let ch = range.channels();
        let chosen_sr = if range.min_sample_rate() <= target_sr && range.max_sample_rate() >= target_sr {
            target_sr
        } else if range.min_sample_rate() > target_sr {
            range.min_sample_rate()
        } else {
            range.max_sample_rate()
        };
        let cfg = range.with_sample_rate(chosen_sr);
        let rate_penalty = chosen_sr.0.abs_diff(TARGET_SAMPLE_RATE);
        let better = match &best {
            None => true,
            Some((best_ch, best_pen, _)) => (ch, rate_penalty) < (*best_ch, *best_pen),
        };
        if better {
            best = Some((ch, rate_penalty, cfg));
        }
    }
    best.map(|(_, _, cfg)| cfg)
}

fn build_resampled_stream(
    device: &Device,
    is_loopback: bool,
    queue: Arc<Mutex<VecDeque<f32>>>,
    paused: Arc<AtomicBool>,
    err_runtime: Arc<Mutex<RecordingRuntime>>,
) -> Result<Stream, String> {
    let supported_config = if is_loopback {
        device
            .default_output_config()
            .or_else(|_| device.default_input_config())
    } else {
        select_preferred_16k_mono_input(device).or_else(|| device.default_input_config().ok())
            .ok_or(cpal::DefaultStreamConfigError::StreamTypeNotSupported)
    }
    .map_err(|e| format!("オーディオ設定を取得できませんでした（{e}）"))?;

    let sample_rate = supported_config.sample_rate().0;
    let channels = supported_config.channels().max(1) as usize;
    let sample_format = supported_config.sample_format();
    eprintln!(
        "[audio] stream device={:?} sample_rate={sample_rate} channels={channels} format={sample_format:?} loopback={is_loopback}",
        device.name().ok()
    );
    let stream_config: StreamConfig = supported_config.into();
    let resample_ratio = (sample_rate as f64 / 16_000.0).max(0.1);
    let phase = Arc::new(Mutex::new(0.0f64));

    let push_mono = move |mono: &[f32]| {
        if paused.load(Ordering::SeqCst) || mono.is_empty() {
            return;
        }
        let mut p = phase.lock().unwrap_or_else(|e| e.into_inner());
        let mut idx = *p;
        if let Ok(mut q) = queue.lock() {
            while (idx as usize) < mono.len() {
                q.push_back(mono[idx as usize].clamp(-1.0, 1.0));
                idx += resample_ratio;
            }
            // Keep queue bounded (~3 seconds max)
            while q.len() > 48_000 {
                q.pop_front();
            }
        }
        *p = idx - mono.len() as f64;
    };

    let err_fn = move |err: cpal::StreamError| {
        if let Ok(mut rt) = err_runtime.lock() {
            rt.state = "error".to_string();
            rt.error_message = Some(format!("録音中にデバイスエラーが発生しました: {err}"));
        }
    };

    macro_rules! build_typed_stream {
        ($sample_type:ty, $normalize:expr) => {
            device
                .build_input_stream(
                    &stream_config,
                    move |data: &[$sample_type], _| {
                        let mono: Vec<f32> = data
                            .chunks(channels)
                            .map(|frame| {
                                frame.iter().map(|&sample| $normalize(sample)).sum::<f32>()
                                    / channels as f32
                            })
                            .collect();
                        push_mono(&mono);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("オーディオ入力を開けませんでした: {e}"))
        };
    }

    match sample_format {
        SampleFormat::F32 => build_typed_stream!(f32, |sample: f32| sample),
        SampleFormat::F64 => build_typed_stream!(f64, |sample: f64| sample as f32),
        SampleFormat::I8 => build_typed_stream!(i8, |sample: i8| sample as f32 / 128.0),
        SampleFormat::I16 => build_typed_stream!(i16, |sample: i16| sample as f32 / 32768.0),
        SampleFormat::I32 => build_typed_stream!(i32, normalize_i32),
        SampleFormat::I64 => build_typed_stream!(i64, |sample: i64| (sample as f64
            / 9_223_372_036_854_775_808.0)
            as f32),
        SampleFormat::U8 => build_typed_stream!(u8, |sample: u8| (sample as f32 - 128.0) / 128.0),
        SampleFormat::U16 => {
            build_typed_stream!(u16, |sample: u16| (sample as f32 - 32768.0) / 32768.0)
        }
        SampleFormat::U32 => build_typed_stream!(u32, normalize_u32),
        SampleFormat::U64 => build_typed_stream!(u64, |sample: u64| ((sample as f64
            - 9_223_372_036_854_775_808.0)
            / 9_223_372_036_854_775_808.0)
            as f32),
        _ => Err("未対応の音声サンプル形式です".to_string()),
    }
}

fn process_16k_samples(
    samples: &[f32],
    writer: &mut Option<WavWriter<BufWriter<File>>>,
    chunk_pcm: &Arc<Mutex<Vec<i16>>>,
    runtime: &Arc<Mutex<RecordingRuntime>>,
) {
    if samples.is_empty() {
        return;
    }
    let mut sum_sq = 0.0f32;
    for &s in samples {
        sum_sq += s * s;
    }
    let rms = (sum_sq / samples.len() as f32).sqrt().min(1.0);
    // Perceptual loudness curve so quiet vs loud voice varies clearly
    let visual = if rms < 0.0015 {
        0.0
    } else {
        (rms * 14.0).sqrt().clamp(0.05, 1.0)
    };

    if let Some(ref mut w) = writer {
        let mut chunk_guard = chunk_pcm.lock().ok();
        for &s in samples {
            let pcm = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
            let _ = w.write_sample(pcm);
            if let Some(ref mut c) = chunk_guard {
                c.push(pcm);
            }
        }
        if let Some(ref mut c) = chunk_guard {
            const MAX_LIVE_SAMPLES: usize = 480_000;
            if c.len() > MAX_LIVE_SAMPLES {
                let excess = c.len() - MAX_LIVE_SAMPLES;
                c.drain(..excess);
            }
        }
    }

    if let Ok(mut rt) = runtime.lock() {
        rt.level_rms = rms;
        rt.waveform.remove(0);
        rt.waveform.push(visual);
        if is_silent_rms(rms as f64) {
            if let Some(since) = rt.silent_since {
                if since.elapsed() >= Duration::from_secs(6) {
                    rt.is_silent_warning = true;
                }
            } else {
                rt.silent_since = Some(Instant::now());
            }
        } else {
            rt.silent_since = None;
            rt.is_silent_warning = false;
        }
    }
}

static MIC_TEST_STOP: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);
static MIC_TEST_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn emit_mic_test_level(app: &tauri::AppHandle, payload: serde_json::Value) {
    let _ = tauri::Emitter::emit(app, "mic-test-level", payload);
}

pub fn stop_mic_test() {
    if let Ok(mut guard) = MIC_TEST_STOP.lock() {
        if let Some(flag) = guard.take() {
            flag.store(true, Ordering::SeqCst);
        }
    }
}

/// マイク入力を継続的にモニタリングし、80ms 間隔で `mic-test-level` イベントを配信する。
/// 録音と同じ入力経路（選択中の入力デバイス）を使う。
/// 返り値はセッション ID。古いセッションの終了イベントを画面側で無視するために使う。
pub fn start_mic_test(app: tauri::AppHandle, device_id: Option<String>) -> Result<u64, String> {
    stop_mic_test();
    let session = MIC_TEST_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let stop = Arc::new(AtomicBool::new(false));
    if let Ok(mut guard) = MIC_TEST_STOP.lock() {
        *guard = Some(stop.clone());
    } else {
        return Err("マイクテストの状態を初期化できませんでした。".to_string());
    }
    thread::spawn(move || run_mic_test(app, device_id, stop, session));
    Ok(session)
}

fn run_mic_test(
    app: tauri::AppHandle,
    device_id: Option<String>,
    stop: Arc<AtomicBool>,
    session: u64,
) {
    let fail = |app: &tauri::AppHandle, device_name: &str, message: String| {
        eprintln!("[audio] microphone test failed: {message}");
        emit_mic_test_level(
            app,
            serde_json::json!({
                "session": session,
                "active": false,
                "device_name": device_name,
                "rms": 0.0,
                "peak": 0.0,
                "elapsed_ms": 0,
                "error": message,
            }),
        );
    };

    let host = cpal::default_host();
    let device = if let Some(ref d_str) = device_id {
        if d_str.starts_with("in:") {
            let target_name = d_str.splitn(3, ':').nth(2).unwrap_or("");
            host.input_devices()
                .ok()
                .and_then(|mut it| it.find(|d| d.name().ok().as_deref() == Some(target_name)))
                .or_else(|| host.default_input_device())
        } else {
            host.default_input_device()
        }
    } else {
        host.default_input_device()
    };
    let Some(device) = device else {
        fail(&app, "既定のマイク", "マイク入力デバイスが見つかりません。OSのマイク権限と入力デバイスを確認してください。".to_string());
        return;
    };

    let dev_name = device.name().unwrap_or_else(|_| "既定のマイク".to_string());
    let config = match device.default_input_config() {
        Ok(config) => config,
        Err(e) => {
            fail(&app, &dev_name, format!("マイク設定の取得に失敗しました: {e}"));
            return;
        }
    };
    let channels = config.channels();
    let sample_rate = config.sample_rate().0;
    let sample_format = config.sample_format();
    eprintln!(
        "[audio] microphone test start host={:?} device={dev_name:?} sample_rate={sample_rate} channels={channels} format={sample_format:?}",
        host.id()
    );

    // (二乗和, サンプル数, ピーク) を 80ms ごとに取り出す。
    let acc = Arc::new(Mutex::new((0.0f64, 0usize, 0.0f32)));
    let acc_cb = acc.clone();

    macro_rules! build_test_stream {
        ($sample_type:ty, $normalize:expr) => {
            device.build_input_stream(
                &config.clone().into(),
                move |data: &[$sample_type], _| {
                    if let Ok(mut g) = acc_cb.lock() {
                        for &sample in data {
                            let normalized = $normalize(sample);
                            let abs = normalized.abs() as f32;
                            g.0 += normalized * normalized;
                            g.1 += 1;
                            if abs > g.2 {
                                g.2 = abs;
                            }
                        }
                    }
                },
                |_| {},
                None,
            )
        };
    }
    let stream = match sample_format {
        SampleFormat::F32 => build_test_stream!(f32, |sample: f32| sample as f64),
        SampleFormat::F64 => build_test_stream!(f64, |sample: f64| sample),
        SampleFormat::I8 => build_test_stream!(i8, |sample: i8| sample as f64 / 128.0),
        SampleFormat::I16 => build_test_stream!(i16, |sample: i16| sample as f64 / 32768.0),
        SampleFormat::I32 => build_test_stream!(i32, |sample: i32| normalize_i32(sample) as f64),
        SampleFormat::I64 => {
            build_test_stream!(i64, |sample: i64| sample as f64
                / 9_223_372_036_854_775_808.0)
        }
        SampleFormat::U8 => build_test_stream!(u8, |sample: u8| (sample as f64 - 128.0) / 128.0),
        SampleFormat::U16 => {
            build_test_stream!(u16, |sample: u16| (sample as f64 - 32768.0) / 32768.0)
        }
        SampleFormat::U32 => build_test_stream!(u32, |sample: u32| normalize_u32(sample) as f64),
        SampleFormat::U64 => build_test_stream!(u64, |sample: u64| (sample as f64
            - 9_223_372_036_854_775_808.0)
            / 9_223_372_036_854_775_808.0),
        _ => {
            let message = format!("非対応のマイクサンプル形式です: {sample_format:?}");
            fail(&app, &dev_name, message);
            return;
        }
    };
    let stream = match stream {
        Ok(stream) => stream,
        Err(e) => {
            fail(&app, &dev_name, format!("マイクテストの開始に失敗しました: {e}"));
            return;
        }
    };
    if let Err(e) = stream.play() {
        fail(&app, &dev_name, format!("マイクストリームの再生に失敗しました: {e}"));
        return;
    }

    let started = Instant::now();
    emit_mic_test_level(
        &app,
        serde_json::json!({
            "session": session,
            "active": true,
            "device_name": dev_name,
            "rms": 0.0,
            "peak": 0.0,
            "elapsed_ms": 0,
            "error": null,
        }),
    );

    while !stop.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(80));
        let (sum_sq, count, peak) = acc
            .lock()
            .map(|mut g| {
                let snapshot = *g;
                *g = (0.0, 0, 0.0);
                snapshot
            })
            .unwrap_or((0.0, 0, 0.0));
        let rms = if count > 0 {
            ((sum_sq / count as f64).sqrt() as f32).min(1.0)
        } else {
            0.0
        };
        emit_mic_test_level(
            &app,
            serde_json::json!({
                "session": session,
                "active": true,
                "device_name": dev_name,
                "rms": rms,
                "peak": peak,
                "elapsed_ms": started.elapsed().as_millis() as u64,
                "error": null,
            }),
        );
    }

    drop(stream);
    eprintln!("[audio] microphone test stopped device={dev_name:?}");
    emit_mic_test_level(
        &app,
        serde_json::json!({
            "session": session,
            "active": false,
            "device_name": dev_name,
            "rms": 0.0,
            "peak": 0.0,
            "elapsed_ms": started.elapsed().as_millis() as u64,
            "error": null,
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::{
        drain_and_mix_queues, evaluate_android_system_audio_support,
        pcm_i16_interleaved_to_mono_f32, prevent_clip, resolve_android_source_fallback,
        FallbackDecision, LinearResampler, SystemAudioCaptureAttempt, TARGET_SAMPLE_RATE,
    };
    use crate::models::AudioSourceMode;
    use std::collections::VecDeque;

    #[test]
    fn normalizes_32_bit_integer_audio_samples() {
        assert_eq!(super::normalize_i32(i32::MIN), -1.0);
        assert!(super::normalize_i32(i32::MAX) > 0.999_999);
        assert_eq!(super::normalize_u32(0), -1.0);
        assert!(super::normalize_u32(u32::MAX) > 0.999_999);
    }

    #[test]
    fn silence_threshold_is_consistent_for_live_chunk_and_warning() {
        assert!(super::is_silent_rms(0.0019));
        assert!(!super::is_silent_rms(0.0020));
        assert!(!super::is_silent_rms(0.0025));
        assert!(!super::is_silent_rms(0.0030));
    }

    #[test]
    fn evaluates_android_api_level_support() {
        let api28 = evaluate_android_system_audio_support(28);
        assert!(!api28.supports_system_audio);
        assert_eq!(api28.android_api_level, Some(28));
        assert_eq!(
            api28.unsupported_reason.as_deref(),
            Some("android_api_below_29")
        );

        let api29 = evaluate_android_system_audio_support(29);
        assert!(api29.supports_system_audio);
        assert_eq!(api29.android_api_level, Some(29));
        assert_eq!(api29.unsupported_reason, None);

        let api35 = evaluate_android_system_audio_support(35);
        assert!(api35.supports_system_audio);
        assert_eq!(api35.unsupported_reason, None);
    }

    #[test]
    fn resolves_android_source_fallback_for_all_modes_and_failures() {
        assert_eq!(
            resolve_android_source_fallback(
                AudioSourceMode::Mic,
                SystemAudioCaptureAttempt::NotRequested
            ),
            FallbackDecision {
                effective_mode: AudioSourceMode::Mic,
                fallback_reason_code: None,
                fallback_detail: None,
            }
        );

        assert_eq!(
            resolve_android_source_fallback(
                AudioSourceMode::System,
                SystemAudioCaptureAttempt::Succeeded
            ),
            FallbackDecision {
                effective_mode: AudioSourceMode::System,
                fallback_reason_code: None,
                fallback_detail: None,
            }
        );

        assert_eq!(
            resolve_android_source_fallback(
                AudioSourceMode::Both,
                SystemAudioCaptureAttempt::Succeeded
            ),
            FallbackDecision {
                effective_mode: AudioSourceMode::Both,
                fallback_reason_code: None,
                fallback_detail: None,
            }
        );

        assert_eq!(
            resolve_android_source_fallback(
                AudioSourceMode::System,
                SystemAudioCaptureAttempt::ApiUnsupported { api_level: 28 }
            ),
            FallbackDecision {
                effective_mode: AudioSourceMode::Mic,
                fallback_reason_code: Some("api_unsupported"),
                fallback_detail: Some("API 28".to_string()),
            }
        );

        assert_eq!(
            resolve_android_source_fallback(
                AudioSourceMode::Both,
                SystemAudioCaptureAttempt::PermissionDenied
            ),
            FallbackDecision {
                effective_mode: AudioSourceMode::Mic,
                fallback_reason_code: Some("permission_denied"),
                fallback_detail: None,
            }
        );

        assert_eq!(
            resolve_android_source_fallback(
                AudioSourceMode::System,
                SystemAudioCaptureAttempt::CaptureFailed("audio_record_init_failed".to_string())
            ),
            FallbackDecision {
                effective_mode: AudioSourceMode::Mic,
                fallback_reason_code: Some("capture_failed"),
                fallback_detail: Some("audio_record_init_failed".to_string()),
            }
        );
    }

    #[test]
    fn converts_mono_and_stereo_i16_pcm_to_mono_f32() {
        let mono = pcm_i16_interleaved_to_mono_f32(&[0, 16_384, i16::MIN], 1);
        assert_eq!(mono.len(), 3);
        assert!((mono[0] - 0.0).abs() < 1e-6);
        assert!((mono[1] - 0.5).abs() < 1e-6);
        assert!((mono[2] - (-1.0)).abs() < 1e-6);

        let stereo = pcm_i16_interleaved_to_mono_f32(&[16_384, -16_384, 16_384, 16_384], 2);
        assert_eq!(stereo.len(), 2);
        assert!(stereo[0].abs() < 1e-6);
        assert!((stereo[1] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn resamples_48khz_and_44100hz_to_16khz_continuously_across_chunks() {
        // 48kHz -> 16kHz (exact 3:1 across 10 chunks of 480 samples = 100ms)
        let mut r48 = LinearResampler::new(48_000, TARGET_SAMPLE_RATE);
        let mut out48 = Vec::new();
        for chunk_idx in 0..10 {
            let chunk: Vec<f32> = (0..480)
                .map(|i| {
                    let t = (chunk_idx * 480 + i) as f32 / 48_000.0;
                    (2.0 * std::f32::consts::PI * 1_000.0 * t).sin() * 0.5
                })
                .collect();
            out48.extend(r48.process(&chunk));
        }
        assert_eq!(out48.len(), 1_600);
        // 1kHz sine @ 16kHz has period 16 samples -> sample 4 should be near +0.5
        assert!((out48[4] - 0.5).abs() < 0.02);

        // 44.1kHz -> 16kHz (non-integer ratio across 100 chunks of 441 samples = 1.0s)
        let mut r44 = LinearResampler::new(44_100, TARGET_SAMPLE_RATE);
        let mut out44 = Vec::new();
        for _ in 0..100 {
            out44.extend(r44.process(&vec![0.25f32; 441]));
        }
        assert!((out44.len() as isize - 16_000).abs() <= 2);
        assert!(out44.iter().all(|&v| (v - 0.25).abs() < 1e-5));

        // 16kHz -> 16kHz passthrough
        let mut r16 = LinearResampler::new(16_000, TARGET_SAMPLE_RATE);
        let passthrough = r16.process(&[0.1, -0.2, 0.3]);
        assert_eq!(passthrough, vec![0.1, -0.2, 0.3]);
    }

    #[test]
    fn prevent_clip_is_transparent_in_normal_range_and_limits_peaks_smoothly() {
        assert_eq!(prevent_clip(0.0), 0.0);
        assert_eq!(prevent_clip(0.5), 0.5);
        assert_eq!(prevent_clip(-0.85), -0.85);
        assert_eq!(prevent_clip(f32::NAN), 0.0);

        let a = prevent_clip(1.2);
        let b = prevent_clip(2.0);
        assert!(a > 0.85 && a < 1.0);
        assert!(b > a && b <= 1.0);
        assert!(prevent_clip(-2.5) >= -1.0 && prevent_clip(-2.5) < -0.85);
    }

    #[test]
    fn drain_and_mix_queues_aligns_both_streams_and_prevents_clipping() {
        // Both mode: 5 mic samples vs 3 sys samples -> drains 3 aligned pairs and preserves 2 mic samples
        let mut mic = VecDeque::from(vec![0.8f32, 0.2, -0.8, 0.3, 0.4]);
        let mut sys = VecDeque::from(vec![0.8f32, 0.1, -0.9]);
        let mixed = drain_and_mix_queues(&AudioSourceMode::Both, &mut mic, &mut sys, 1.0, 1.0, 10, false);
        assert_eq!(mixed.samples.len(), 3);
        assert_eq!(mic.len(), 2);
        assert_eq!(sys.len(), 0);
        assert!(mixed.samples[0] <= 1.0 && mixed.samples[0] > 0.9); // soft-clipped 1.6
        assert!((mixed.samples[1] - 0.3).abs() < 1e-6); // exact 0.2 + 0.1
        assert!(mixed.samples[2] >= -1.0 && mixed.samples[2] < -0.9); // soft-clipped -1.7
        assert!(mixed.mic_energy > 0.0 && mixed.sys_energy > 0.0);

        // Next tick brings 2 more sys samples -> aligns with the 2 remaining mic samples
        sys.extend([0.1, 0.2]);
        let mixed2 = drain_and_mix_queues(&AudioSourceMode::Both, &mut mic, &mut sys, 1.0, 1.0, 10, false);
        assert_eq!(mixed2.samples.len(), 2);
        assert!((mixed2.samples[0] - 0.4).abs() < 1e-6);
        assert!((mixed2.samples[1] - 0.6).abs() < 1e-6);

        // Skew cap prevents stall when one stream stops delivering
        let mut stalled_mic = VecDeque::from(vec![0.25f32; 15]);
        let mut empty_sys = VecDeque::new();
        let capped = drain_and_mix_queues(&AudioSourceMode::Both, &mut stalled_mic, &mut empty_sys, 1.0, 1.0, 10, false);
        assert_eq!(capped.samples.len(), 5);
        assert_eq!(stalled_mic.len(), 10);

        // Flush drains everything remaining
        let flushed = drain_and_mix_queues(&AudioSourceMode::Both, &mut stalled_mic, &mut empty_sys, 1.0, 1.0, 10, true);
        assert_eq!(flushed.samples.len(), 10);
        assert!(stalled_mic.is_empty());

        // System-only mode drains only system queue
        let mut m2 = VecDeque::from(vec![0.5f32; 4]);
        let mut s2 = VecDeque::from(vec![0.25f32; 3]);
        let sys_only = drain_and_mix_queues(&AudioSourceMode::System, &mut m2, &mut s2, 1.0, 2.0, 10, false);
        assert_eq!(sys_only.samples, vec![0.5, 0.5, 0.5]);
        assert_eq!(sys_only.mic_energy, 0.0);
        assert!(sys_only.sys_energy > 0.0);
    }

    #[test]
    fn temp_recording_filename_includes_sanitized_note_id() {
        let with_id = super::build_temp_recording_filename(Some("note-123_abc"));
        assert!(with_id.starts_with("rec_note-123_abc_"));
        assert!(with_id.ends_with(".wav"));

        let sanitized = super::build_temp_recording_filename(Some("../evil/id:1"));
        assert!(sanitized.starts_with("rec_evilid1_"));
        assert!(sanitized.ends_with(".wav"));

        let without_id = super::build_temp_recording_filename(None);
        assert!(without_id.starts_with("rec_"));
        assert!(without_id.ends_with(".wav"));
    }
}
