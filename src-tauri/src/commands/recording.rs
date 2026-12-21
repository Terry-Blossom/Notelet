use crate::{ensure_settings_device_id, local_device_name, lock_data, AppState};
#[cfg(target_os = "android")]
use crate::android_audio;
use crate::asr;
use crate::audio::{self, AudioManager};
use crate::audio_server;
use crate::commands::notes::bump_monotonic_updated_at;
use crate::models::{
    self, AppSettings, AsrModelInfo, AudioCaptureCapabilities, AudioDeviceInfo, AudioSourceMode,
    DictionaryEntry, RecordingStatus,
};
use crate::overlay;
#[cfg(target_os = "android")]
use crate::recording_notification;
use crate::storage;
use crate::sync::engine::RECORDING_HEARTBEAT_INTERVAL_SECS;
use std::sync::Mutex;
use tauri::{Emitter, Manager, State};

pub(crate) async fn write_recording_heartbeat_for_note(
    state: &AppState,
    note_id: &str,
) -> Result<(), String> {
    let (settings, device_id, device_name) = {
        let mut data = lock_data(state);
        let device_id = ensure_settings_device_id(&mut data.settings);
        let _note = data
            .notes
            .iter()
            .find(|n| n.id == note_id)
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        (data.settings.clone(), device_id, local_device_name())
    };
    crate::sync::engine::upsert_recording_presence(&settings, note_id, &device_id, &device_name).await
}

pub(crate) async fn clear_recording_heartbeat_for_note(
    state: &AppState,
    note_id: &str,
) -> Result<(), String> {
    let (settings, device_id) = {
        let mut data = lock_data(state);
        let device_id = ensure_settings_device_id(&mut data.settings);
        (data.settings.clone(), device_id)
    };
    crate::sync::engine::clear_recording_presence(&settings, note_id, &device_id).await
}

pub(crate) fn insert_live_gap(
    gap_ids: &Mutex<std::collections::HashSet<String>>,
    note_id: &str,
) -> bool {
    if note_id.trim().is_empty() {
        return false;
    }
    gap_ids
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(note_id.to_string())
}

pub(crate) fn remove_live_gap(
    gap_ids: &Mutex<std::collections::HashSet<String>>,
    note_id: &str,
) -> bool {
    gap_ids
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(note_id)
}

pub(crate) fn mark_live_gap(state: &AppState, note_id: Option<&str>) {
    let resolved = match note_id {
        Some(id) if !id.trim().is_empty() => Some(id.to_string()),
        _ => state
            .active_recording_note_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .filter(|id| !id.trim().is_empty()),
    };
    let Some(id) = resolved else {
        return;
    };
    if insert_live_gap(&state.live_gap_note_ids, &id) {
        eprintln!("[live-asr] marked live gap for note_id={id}");
    }
}

pub(crate) fn clear_live_gap(state: &AppState, note_id: &str) {
    if !note_id.trim().is_empty() {
        remove_live_gap(&state.live_gap_note_ids, note_id);
    }
}

pub(crate) fn clear_active_recording_if_epoch(
    active: &Mutex<Option<String>>,
    current_epoch: &std::sync::atomic::AtomicU64,
    expected_epoch: u64,
) -> Option<String> {
    if current_epoch.load(std::sync::atomic::Ordering::SeqCst) != expected_epoch {
        return None;
    }
    let mut guard = active.lock().unwrap_or_else(|e| e.into_inner());
    if current_epoch.load(std::sync::atomic::Ordering::SeqCst) != expected_epoch {
        return None;
    }
    guard.take()
}

pub(crate) fn resolve_active_recording_for_state(
    active: &Mutex<Option<String>>,
    rec_state: &str,
) -> Option<String> {
    let mut guard = active.lock().unwrap_or_else(|e| e.into_inner());
    if matches!(rec_state, "recording" | "paused") {
        guard.clone()
    } else {
        *guard = None;
        None
    }
}

pub(crate) fn resolve_effective_active_recording_note_id(
    active: &Mutex<Option<String>>,
    audio: &Mutex<AudioManager>,
) -> Option<String> {
    let rec_state = audio
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .status()
        .state;
    resolve_active_recording_for_state(active, &rec_state)
}

/// 通知アクション（一時停止／再開／停止）を Rust 側のコマンドへ橋渡しするハンドラを登録する。
///
/// Kotlin の `RecordingNotificationBridge.nativeOnNotificationAction` から呼ばれる。
/// JNI スレッド上で動くため、実際のコマンド実行は `tauri::async_runtime` へ移譲する。
fn install_notification_action_handler(app: tauri::AppHandle) {
    let handle = app.clone();
    crate::recording_notification::set_action_handler(std::sync::Arc::new(move |action| {
        let app = handle.clone();
        tauri::async_runtime::spawn(async move {
            let st = app.state::<AppState>();
            match action {
                crate::recording_notification::NotificationAction::Pause => {
                    if let Err(err) = pause_recording(st).await {
                        eprintln!("notification pause action failed: {err}");
                    }
                }
                crate::recording_notification::NotificationAction::Resume => {
                    if let Err(err) = resume_recording(st).await {
                        eprintln!("notification resume action failed: {err}");
                    }
                }
                crate::recording_notification::NotificationAction::Stop => {
                    if let Err(err) = stop_recording(app.clone(), st).await {
                        eprintln!("notification stop action failed: {err}");
                    }
                }
            }
        });
    }));
}

pub(crate) fn spawn_recording_sync_heartbeat(app: tauri::AppHandle, note_id: String, epoch: u64) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        if let Err(err) = write_recording_heartbeat_for_note(state.inner(), &note_id).await {
            eprintln!("recording heartbeat failed: {err}");
        }
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(RECORDING_HEARTBEAT_INTERVAL_SECS))
                .await;
            let st = app.state::<AppState>();
            if st.recording_epoch.load(std::sync::atomic::Ordering::SeqCst) != epoch {
                break;
            }
            let rec_state = {
                let audio = st.audio.lock().unwrap_or_else(|e| e.into_inner());
                audio.status().state
            };
            if rec_state == "idle" || rec_state == "error" {
                if let Some(cleared_id) = clear_active_recording_if_epoch(
                    &st.active_recording_note_id,
                    &st.recording_epoch,
                    epoch,
                ) {
                    let _ = clear_recording_heartbeat_for_note(st.inner(), &cleared_id).await;
                }
                break;
            }
            if rec_state != "recording" {
                continue;
            }
            if let Err(err) = write_recording_heartbeat_for_note(st.inner(), &note_id).await {
                eprintln!("recording heartbeat failed: {err}");
            }
        }
    });
}

#[tauri::command]
pub async fn list_audio_devices() -> Vec<AudioDeviceInfo> {
    tokio::task::spawn_blocking(AudioManager::list_devices)
        .await
        .unwrap_or_default()
}

pub(crate) fn validate_recording_asr(settings: &AppSettings, models: &[AsrModelInfo]) -> Result<(), String> {
    let model_id = settings.active_asr_model_id.trim();
    if model_id.is_empty() {
        return Err(
            "ASRモデルが選択されていません。設定画面でモデルを選択してください。".to_string(),
        );
    }

    let model = models
        .iter()
        .find(|model| model.id == model_id)
        .ok_or_else(|| {
            "選択中のASRモデルが見つかりません。設定画面でモデルを選択してください。".to_string()
        })?;

    if model.is_local {
        if !model.is_compatible {
            return Err(model.compatibility_reason.clone().unwrap_or_else(|| {
                "ASRランタイムが利用できません。設定画面を確認してください。".to_string()
            }));
        }
        if !model.installed {
            return Err(
                "選択中のローカルASRモデルが未導入です。設定画面からモデルをダウンロードしてください。"
                    .to_string(),
            );
        }
    } else {
        if !model.is_compatible {
            return Err(model.compatibility_reason.clone().unwrap_or_else(|| {
                "クラウドASRのAPIキーが未設定です。設定画面を確認してください。".to_string()
            }));
        }
        if !settings.allow_cloud_asr {
            return Err(
                "クラウドASRが許可されていません。設定画面で利用を許可してください。".to_string(),
            );
        }
    }

    Ok(())
}

#[cfg(test)]
mod recording_asr_tests {
    use super::*;
    use models::AsrProviderKind;

    fn test_model(is_local: bool, is_compatible: bool, installed: bool) -> AsrModelInfo {
        AsrModelInfo {
            id: "test-model".to_string(),
            name: "Test model".to_string(),
            provider: if is_local {
                AsrProviderKind::LocalWhisper
            } else {
                AsrProviderKind::CloudOpenAi
            },
            is_local,
            languages: Vec::new(),
            environment: String::new(),
            memory_mb: 0,
            license: String::new(),
            size_mb: 0,
            download_url: String::new(),
            filename: String::new(),
            supports_realtime: true,
            supports_diarization: false,
            is_compatible,
            compatibility_reason: None,
            installed,
            data_handling: String::new(),
        }
    }

    #[test]
    fn recording_requires_a_selected_asr_model() {
        let mut settings = AppSettings::default();
        settings.active_asr_model_id.clear();

        let error = validate_recording_asr(&settings, &[]).unwrap_err();

        assert!(error.contains("ASRモデルが選択されていません"));
    }

    #[test]
    fn recording_requires_an_installed_compatible_local_asr_model() {
        let settings = AppSettings {
            active_asr_model_id: "test-model".to_string(),
            ..AppSettings::default()
        };
        let model = test_model(true, true, false);

        let error = validate_recording_asr(&settings, &[model]).unwrap_err();

        assert!(error.contains("未導入"));
    }

    #[test]
    fn recording_requires_cloud_asr_permission_and_api_key() {
        let mut settings = AppSettings {
            active_asr_model_id: "test-model".to_string(),
            ..AppSettings::default()
        };
        settings.allow_cloud_asr = true;
        let model = test_model(false, false, true);

        let error = validate_recording_asr(&settings, &[model]).unwrap_err();

        assert!(error.contains("クラウドASRのAPIキーが未設定"));
    }
}

#[tauri::command]
pub fn get_audio_capture_capabilities() -> AudioCaptureCapabilities {
    audio::capture_capabilities()
}

pub(crate) fn persist_live_transcript_segment(
    app: &tauri::AppHandle,
    epoch: u64,
    target_note_id: Option<&str>,
    seg: &models::TranscriptSegment,
) {
    let st_ref = app.state::<AppState>();
    if st_ref
        .recording_epoch
        .load(std::sync::atomic::Ordering::SeqCst)
        != epoch
    {
        return;
    }
    let note_id = match target_note_id {
        Some(id) if !id.trim().is_empty() => id.to_string(),
        _ => {
            let Some(id) = st_ref
                .active_recording_note_id
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
            else {
                return;
            };
            id
        }
    };
    let mut data = lock_data(st_ref.inner());
    if let Some(note) = data.notes.iter_mut().find(|n| n.id == note_id) {
        if !note.segments.iter().any(|s| s.id == seg.id) {
            note.segments.push(seg.clone());
            bump_monotonic_updated_at(&mut note.updated_at, &crate::sync::utc_now_rfc3339());
            let _ = storage::save_snapshot(&data);
        }
    }
}

#[tauri::command]
pub async fn start_recording(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    source_mode: AudioSourceMode,
    device_id: Option<String>,
    note_id: Option<String>,
) -> Result<RecordingStatus, String> {
    let settings = {
        let data = lock_data(state.inner());
        data.settings.clone()
    };
    validate_recording_asr(&settings, &asr::list_models(&settings))?;
    audio::stop_mic_test();

    #[cfg(target_os = "android")]
    let status = {
        let decision = if source_mode != AudioSourceMode::Mic {
            {
                let mut audio = state.audio.lock().unwrap_or_else(|e| e.into_inner());
                audio.prepare_android_system_audio_sink();
            }
            let include_mic = source_mode == AudioSourceMode::Both;
            let initial_notif = recording_notification::build_notification_payload(
                &[],
                false,
                &settings.ui_language,
                settings.show_transcript_on_lock_screen,
            );
            let attempt = tokio::task::spawn_blocking(move || {
                android_audio::start_system_audio_capture(include_mic, &initial_notif)
            })
            .await
            .unwrap_or_else(|e| {
                audio::SystemAudioCaptureAttempt::CaptureFailed(format!("join_error: {e}"))
            });
            let decision = audio::resolve_android_source_fallback(source_mode, attempt);
            if decision.effective_mode == AudioSourceMode::Mic {
                android_audio::unregister_sink();
                android_audio::stop_system_audio_capture(false);
            }
            decision
        } else {
            audio::FallbackDecision {
                effective_mode: AudioSourceMode::Mic,
                fallback_reason_code: None,
                fallback_detail: None,
            }
        };
        let res = {
            let mut audio = state.audio.lock().unwrap_or_else(|e| e.into_inner());
            audio.start_with_decision(
                decision,
                device_id,
                settings.mic_gain,
                settings.system_gain,
                note_id.as_deref(),
            )
        };
        match res {
            Ok(st) => st,
            Err(err) => {
                android_audio::unregister_sink();
                android_audio::stop_system_audio_capture(false);
                let _ = resolve_effective_active_recording_note_id(
                    &state.active_recording_note_id,
                    &state.audio,
                );
                return Err(err);
            }
        }
    };
    #[cfg(not(target_os = "android"))]
    let status = {
        let res = {
            let mut audio = state.audio.lock().unwrap_or_else(|e| e.into_inner());
            audio.start(
                source_mode,
                device_id,
                settings.mic_gain,
                settings.system_gain,
                note_id.as_deref(),
            )
        };
        match res {
            Ok(st) => st,
            Err(err) => {
                let _ = resolve_effective_active_recording_note_id(
                    &state.active_recording_note_id,
                    &state.audio,
                );
                return Err(err);
            }
        }
    };
    state.recording_notification.on_recording_started(
        &settings.ui_language,
        settings.show_transcript_on_lock_screen,
    );
    // 通知アクション（一時停止／再開／停止）の受け口を登録する。
    install_notification_action_handler(app.clone());

    let target_note_id = note_id.clone().filter(|s| !s.trim().is_empty());
    let epoch = state
        .recording_epoch
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        + 1;
    {
        let mut active = state
            .active_recording_note_id
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *active = target_note_id.clone();
    }
    let immediate_state = state
        .audio
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .status()
        .state;
    let failed_immediately = matches!(status.state.as_str(), "idle" | "error")
        || matches!(immediate_state.as_str(), "idle" | "error");
    if failed_immediately {
        let _ = clear_active_recording_if_epoch(
            &state.active_recording_note_id,
            &state.recording_epoch,
            epoch,
        );
    }

    let status_emitter = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            let st = status_emitter.state::<AppState>();
            if st.recording_epoch.load(std::sync::atomic::Ordering::SeqCst) != epoch {
                break;
            }
            let status = {
                let audio = st.audio.lock().unwrap_or_else(|e| e.into_inner());
                audio.status()
            };
            let state_name = status.state.clone();
            let tick_elapsed_ms = status.elapsed_ms;
            let tick_level_rms = status.level_rms;
            let _ = status_emitter.emit("recording-status", status);
            // ライブ通知（経過時間クロノメーター・入力レベル・RecordingLiveState）を更新する。
            // 実際の通知更新は recording_notification 側が 1 秒間隔へ間引く。
            st.recording_notification
                .on_tick(tick_elapsed_ms, tick_level_rms);
            if state_name == "idle" || state_name == "error" {
                st.recording_notification.on_recording_stopped();
                crate::recording_notification::clear_action_handler();
                if let Some(cleared_id) = clear_active_recording_if_epoch(
                    &st.active_recording_note_id,
                    &st.recording_epoch,
                    epoch,
                ) {
                    let app_handle = status_emitter.clone();
                    tauri::async_runtime::spawn(async move {
                        let st = app_handle.state::<AppState>();
                        let _ = clear_recording_heartbeat_for_note(st.inner(), &cleared_id).await;
                    });
                }
                break;
            }
        }
    });

    if let Some(notify_win) = app.get_webview_window("meeting-notify") {
        let _ = notify_win.hide();
    }

    if let Some(win) = app.get_webview_window(overlay::OVERLAY_WINDOW_LABEL) {
        let mut data = lock_data(state.inner());
        let _ = overlay::show_overlay_window(&app, &win, &mut data.settings);
    }

    if !failed_immediately {
        if let Some(ref id) = target_note_id {
            clear_live_gap(state.inner(), id);
        }
        if let Some(note_id) = target_note_id.clone() {
            spawn_recording_sync_heartbeat(app.clone(), note_id, epoch);
        }
    }

    // Clear any leftover Soniox WebSocket handles from a prior recording session.
    {
        if let Some(prev_tx) = state
            .soniox_ws_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = prev_tx.try_send(asr::SonioxStreamMsg::Stop);
        }
        let _ = state
            .soniox_ws_result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }

    let app_handle = app.clone();
    let realtime_enabled = settings.realtime_transcription_enabled;
    let use_soniox_realtime_ws = realtime_enabled
        && settings.active_asr_provider == models::AsrProviderKind::CloudSoniox
        && settings.allow_cloud_asr;

    if use_soniox_realtime_ws {
        let (ws_tx, ws_rx) = tokio::sync::mpsc::channel::<asr::SonioxStreamMsg>(64);
        let (res_tx, res_rx) = tokio::sync::oneshot::channel::<asr::SonioxRealtimeSessionResult>();
        {
            *state
                .soniox_ws_tx
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(ws_tx.clone());
            *state
                .soniox_ws_result
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(res_rx);
        }
        let (ws_settings, ws_dict) = {
            let data = lock_data(state.inner());
            (data.settings.clone(), data.dictionary.clone())
        };
        let ws_app = app.clone();
        let ws_target_note_id = target_note_id.clone();
        tauri::async_runtime::spawn(async move {
            let emit_app = ws_app.clone();
            let emit_target_note_id = ws_target_note_id.clone();
            let result = asr::run_soniox_realtime_session(ws_rx, ws_settings, ws_dict, move |seg| {
                let st_ref = emit_app.state::<AppState>();
                if st_ref
                    .recording_epoch
                    .load(std::sync::atomic::Ordering::SeqCst)
                    != epoch
                {
                    return;
                }
                st_ref.recording_notification.on_transcript_segment(&seg.text);
                persist_live_transcript_segment(
                    &emit_app,
                    epoch,
                    emit_target_note_id.as_deref(),
                    &seg,
                );
                let _ = emit_app.emit("live-transcript-segment", seg);
            })
            .await;
            if let Some(ref err) = result.error {
                let _ = ws_app.emit("live-transcript-error", err.clone());
            }
            let _ = res_tx.send(result);
        });

        let feeder_app = app.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                let st_ref = feeder_app.state::<AppState>();
                if st_ref.recording_epoch.load(std::sync::atomic::Ordering::SeqCst) != epoch {
                    break;
                }
                let rec_state = {
                    let audio = st_ref.audio.lock().unwrap_or_else(|e| e.into_inner());
                    audio.status().state
                };
                if rec_state == "idle" || rec_state == "error" {
                    break;
                }
                if rec_state != "recording" {
                    continue;
                }
                let pcm_opt = {
                    let audio = st_ref.audio.lock().unwrap_or_else(|e| e.into_inner());
                    audio.take_live_pcm_bytes(3200)
                };
                if let Some((bytes, rms, _elapsed_ms)) = pcm_opt {
                    if ws_tx.send(asr::SonioxStreamMsg::Pcm { bytes, rms }).await.is_err() {
                        break;
                    }
                }
            }
            // Flush any trailing PCM samples left in the ring buffer before signaling Stop.
            let tail_opt = {
                let st_ref = feeder_app.state::<AppState>();
                let audio = st_ref.audio.lock().unwrap_or_else(|e| e.into_inner());
                audio.take_live_pcm_bytes(1)
            };
            if let Some((bytes, rms, _elapsed_ms)) = tail_opt {
                let _ = ws_tx.send(asr::SonioxStreamMsg::Pcm { bytes, rms }).await;
            }
            let _ = ws_tx.send(asr::SonioxStreamMsg::Stop).await;
        });
    } else if realtime_enabled {
    let chunk_target_note_id = target_note_id.clone();
    tauri::async_runtime::spawn(async move {
        // Pre-warm OpenWhispr-style persistent whisper-server immediately when recording starts
        #[cfg(desktop)]
        {
            let st_ref = app_handle.state::<AppState>();
            let initial_settings = {
                let data = lock_data(st_ref.inner());
                data.settings.clone()
            };
            asr::prewarm_whisper_server(&initial_settings).await;
        }

        struct LiveChunkJob {
            chunk_path: std::path::PathBuf,
            elapsed_ms: u64,
            chunk_span_ms: u64,
            settings: AppSettings,
            dictionary: Vec<DictionaryEntry>,
            attempts: u8,
        }

        let latest_job: std::sync::Arc<std::sync::Mutex<Option<LiveChunkJob>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let stepfun_pending: std::sync::Arc<std::sync::Mutex<asr::LiveChunkQueue>> =
            std::sync::Arc::new(std::sync::Mutex::new(asr::LiveChunkQueue::default()));
        let notify = std::sync::Arc::new(tokio::sync::Notify::new());
        let stop_worker = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

        let worker_job = std::sync::Arc::clone(&latest_job);
        let worker_stepfun = std::sync::Arc::clone(&stepfun_pending);
        let worker_notify = std::sync::Arc::clone(&notify);
        let worker_stop = std::sync::Arc::clone(&stop_worker);
        let worker_app = app_handle.clone();
        let worker_target_note_id = chunk_target_note_id.clone();

        tauri::async_runtime::spawn(async move {
            let mut error_reported = false;
            let mut backoff_secs = 0u64;
            loop {
                worker_notify.notified().await;
                if worker_stop.load(std::sync::atomic::Ordering::Relaxed)
                    || worker_app
                        .state::<AppState>()
                        .recording_epoch
                        .load(std::sync::atomic::Ordering::SeqCst)
                        != epoch
                {
                    break;
                }
                loop {
                    if worker_stop.load(std::sync::atomic::Ordering::Relaxed)
                        || worker_app
                            .state::<AppState>()
                            .recording_epoch
                            .load(std::sync::atomic::Ordering::SeqCst)
                            != epoch
                    {
                        break;
                    }
                    // Chunked cloud providers keep a FIFO of pending chunks so a
                    // transient failure can be retried instead of dropping audio.
                    let queue_mode = {
                        let st = worker_app.state::<AppState>();
                        let data = lock_data(&st);
                        matches!(
                            data.settings.active_asr_provider,
                            models::AsrProviderKind::CloudStepFun
                                | models::AsrProviderKind::CloudSoniox
                        )
                    };

                    let job = if queue_mode {
                        if let Some(j) = worker_job.lock().unwrap_or_else(|e| e.into_inner()).take()
                        {
                            let dropped = worker_stepfun
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push_bounded(asr::PendingLiveChunk {
                                    chunk_path: j.chunk_path,
                                    elapsed_ms: j.elapsed_ms,
                                    chunk_span_ms: j.chunk_span_ms,
                                    attempts: 0,
                                });
                            if dropped {
                                let st = worker_app.state::<AppState>();
                                mark_live_gap(st.inner(), worker_target_note_id.as_deref());
                            }
                        }
                        worker_stepfun
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .pop_front()
                            .map(|pending| {
                                let st = worker_app.state::<AppState>();
                                let (settings, dictionary) = {
                                    let data = lock_data(&st);
                                    (data.settings.clone(), data.dictionary.clone())
                                };
                                LiveChunkJob {
                                    chunk_path: pending.chunk_path,
                                    elapsed_ms: pending.elapsed_ms,
                                    chunk_span_ms: pending.chunk_span_ms,
                                    settings,
                                    dictionary,
                                    attempts: pending.attempts,
                                }
                            })
                    } else {
                        worker_job.lock().unwrap_or_else(|e| e.into_inner()).take()
                    };

                    let Some(job) = job else {
                        break;
                    };

                    let is_stepfun = job.settings.active_asr_provider
                        == models::AsrProviderKind::CloudStepFun;
                    let is_soniox = job.settings.active_asr_provider
                        == models::AsrProviderKind::CloudSoniox;

                    let res = asr::transcribe_chunk_async(
                        &job.chunk_path,
                        &job.settings,
                        &job.dictionary,
                    )
                    .await;

                    match res {
                        Ok(text) => {
                            let _ = std::fs::remove_file(&job.chunk_path);
                            if error_reported {
                                error_reported = false;
                                backoff_secs = 0;
                                let _ = worker_app.emit("live-transcript-recovered", ());
                            }
                            if !text.is_empty() {
                                let start_ms = job.elapsed_ms.saturating_sub(job.chunk_span_ms);
                                let seg = models::TranscriptSegment {
                                    id: uuid::Uuid::new_v4().to_string(),
                                    start_ms,
                                    end_ms: job.elapsed_ms,
                                    speaker: String::new(),
                                    text: text.clone(),
                                };
                                let st_ref = worker_app.state::<AppState>();
                                if st_ref
                                    .recording_epoch
                                    .load(std::sync::atomic::Ordering::SeqCst)
                                    != epoch
                                {
                                    break;
                                }
                                st_ref.recording_notification.on_transcript_segment(&text);
                                persist_live_transcript_segment(
                                    &worker_app,
                                    epoch,
                                    worker_target_note_id.as_deref(),
                                    &seg,
                                );
                                let _ = worker_app.emit("live-transcript-segment", seg);
                            }
                        }
                        Err(err) => {
                            let (is_transient, _permanent) =
                                asr::classify_live_transcribe_error(&err);
                            if !error_reported {
                                error_reported = true;
                                let _ = worker_app.emit("live-transcript-error", err.clone());
                            }
                            let mut requeued = false;
                            if queue_mode && (is_stepfun || is_soniox) && is_transient {
                                requeued = worker_stepfun
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .requeue_retry(asr::PendingLiveChunk {
                                        chunk_path: job.chunk_path.clone(),
                                        elapsed_ms: job.elapsed_ms,
                                        chunk_span_ms: job.chunk_span_ms,
                                        attempts: job.attempts,
                                    });
                                if requeued {
                                    backoff_secs = if backoff_secs == 0 {
                                        2
                                    } else {
                                        (backoff_secs * 2).min(30)
                                    };
                                    let jitter =
                                        rand::random::<u64>() % (backoff_secs / 2 + 1);
                                    tokio::time::sleep(std::time::Duration::from_secs(
                                        backoff_secs + jitter,
                                    ))
                                    .await;
                                    if worker_stop.load(std::sync::atomic::Ordering::Relaxed)
                                        || worker_app
                                            .state::<AppState>()
                                            .recording_epoch
                                            .load(std::sync::atomic::Ordering::SeqCst)
                                            != epoch
                                    {
                                        break;
                                    }
                                    continue;
                                }
                                eprintln!(
                                    "[live-asr] chunk retries exhausted; dropping one chunk after {} attempts",
                                    job.attempts
                                );
                            }
                            if !requeued {
                                let st = worker_app.state::<AppState>();
                                mark_live_gap(st.inner(), worker_target_note_id.as_deref());
                            }
                            let _ = std::fs::remove_file(&job.chunk_path);
                            if is_transient {
                                backoff_secs = if backoff_secs == 0 {
                                    2
                                } else {
                                    (backoff_secs * 2).min(30)
                                };
                                tokio::time::sleep(std::time::Duration::from_secs(backoff_secs))
                                    .await;
                            }
                        }
                    }
                    if worker_stop.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                }
            }
            let mut had_dropped_leftover = false;
            if let Some(leftover) = worker_job.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = std::fs::remove_file(&leftover.chunk_path);
                had_dropped_leftover = true;
            }
            let drained_count = worker_stepfun
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain_remove_files();
            if had_dropped_leftover || drained_count > 0 {
                let st = worker_app.state::<AppState>();
                mark_live_gap(st.inner(), worker_target_note_id.as_deref());
            }
        });

        loop {
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            let st_ref = app_handle.state::<AppState>();
            if st_ref
                .recording_epoch
                .load(std::sync::atomic::Ordering::SeqCst)
                != epoch
            {
                break;
            }
            let rec_state = {
                let audio = st_ref.audio.lock().unwrap_or_else(|e| e.into_inner());
                audio.status().state
            };
            if rec_state == "idle" || rec_state == "error" {
                break;
            }
            if rec_state != "recording" {
                continue;
            }
            let (settings, dictionary) = {
                let data = lock_data(st_ref.inner());
                (data.settings.clone(), data.dictionary.clone())
            };
            let is_cloud_provider = matches!(
                settings.active_asr_provider,
                models::AsrProviderKind::CloudOpenAi
                    | models::AsrProviderKind::CloudDeepgram
                    | models::AsrProviderKind::CloudGroq
                    | models::AsrProviderKind::CloudStepFun
                    | models::AsrProviderKind::CloudGoogleStt
                    | models::AsrProviderKind::CloudGoogleAiStudio
                    | models::AsrProviderKind::CloudSoniox
            );
            if is_cloud_provider && !settings.allow_cloud_asr {
                continue;
            }
            // StepFun (stepaudio-3-asr-max) is an LLM-fused ASR model that relies on longer
            // acoustic/semantic context to avoid misclassifying short Japanese fragments as Chinese.
            // Other cloud APIs use 3.0s chunks; local models use 2.0s chunks.
            let is_stepfun = matches!(
                settings.active_asr_provider,
                models::AsrProviderKind::CloudStepFun
            );
            let is_soniox_chunked = matches!(
                settings.active_asr_provider,
                models::AsrProviderKind::CloudSoniox
            );
            let (min_samples, chunk_span_ms) = if is_stepfun {
                (80_000, 5000)
            } else if is_cloud_provider {
                (48_000, 3000)
            } else {
                (32_000, 2000)
            };
            let chunk_opt = {
                let audio = st_ref.audio.lock().unwrap_or_else(|e| e.into_inner());
                audio.take_live_chunk(min_samples)
            };
            if let Some((chunk_path, elapsed_ms, _dominant_source)) = chunk_opt {
                if is_stepfun || is_soniox_chunked {
                    let dropped = stepfun_pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push_bounded(asr::PendingLiveChunk {
                            chunk_path,
                            elapsed_ms,
                            chunk_span_ms,
                            attempts: 0,
                        });
                    if dropped {
                        mark_live_gap(st_ref.inner(), chunk_target_note_id.as_deref());
                    }
                    notify.notify_one();
                } else {
                    let replaced = {
                        let mut guard = latest_job.lock().unwrap_or_else(|e| e.into_inner());
                        guard.replace(LiveChunkJob {
                            chunk_path,
                            elapsed_ms,
                            chunk_span_ms,
                            settings,
                            dictionary,
                            attempts: 0,
                        })
                    };
                    if let Some(old) = replaced {
                        let _ = std::fs::remove_file(&old.chunk_path);
                    }
                    notify.notify_one();
                }
            }
        }
        stop_worker.store(true, std::sync::atomic::Ordering::Relaxed);
        notify.notify_one();
    });
    }

    Ok(status)
}

#[tauri::command]
pub async fn switch_recording_source(
    state: State<'_, AppState>,
    source_mode: AudioSourceMode,
    device_id: Option<String>,
) -> Result<RecordingStatus, String> {
    #[cfg(target_os = "android")]
    {
        let settings = {
            let data = lock_data(state.inner());
            data.settings.clone()
        };
        if source_mode == AudioSourceMode::Mic {
            android_audio::unregister_sink();
            android_audio::stop_system_audio_capture(false);
            let mut audio = state.audio.lock().unwrap_or_else(|e| e.into_inner());
            return audio.switch_source(AudioSourceMode::Mic, device_id);
        } else {
            {
                let mut audio = state.audio.lock().unwrap_or_else(|e| e.into_inner());
                audio.prepare_android_system_audio_sink();
            }
            let include_mic = source_mode == AudioSourceMode::Both;
            let initial_notif = recording_notification::build_notification_payload(
                &[],
                false,
                &settings.ui_language,
                settings.show_transcript_on_lock_screen,
            );
            let attempt = tokio::task::spawn_blocking(move || {
                android_audio::start_system_audio_capture(include_mic, &initial_notif)
            })
            .await
            .unwrap_or_else(|e| {
                audio::SystemAudioCaptureAttempt::CaptureFailed(format!("join_error: {e}"))
            });
            let decision = audio::resolve_android_source_fallback(source_mode, attempt);
            if decision.effective_mode == AudioSourceMode::Mic {
                android_audio::unregister_sink();
                android_audio::stop_system_audio_capture(false);
            }
            let mut audio = state.audio.lock().unwrap_or_else(|e| e.into_inner());
            return audio.switch_source_with_decision(decision, device_id);
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        let mut audio = state.audio.lock().unwrap_or_else(|e| e.into_inner());
        audio.switch_source(source_mode, device_id)
    }
}

#[tauri::command]
pub async fn pause_recording(state: State<'_, AppState>) -> Result<RecordingStatus, String> {
    let status = state.audio.lock().unwrap_or_else(|e| e.into_inner()).pause();
    state.recording_notification.on_paused_changed(true);
    Ok(status)
}

#[tauri::command]
pub async fn resume_recording(state: State<'_, AppState>) -> Result<RecordingStatus, String> {
    #[cfg(target_os = "android")]
    {
        let paused_sys_mode = {
            let audio = state.audio.lock().unwrap_or_else(|e| e.into_inner());
            audio.paused_system_audio_mode()
        };
        if let Some(sys_mode) = paused_sys_mode {
            let (ui_language, show_on_lock_screen) = {
                let data = lock_data(state.inner());
                (
                    data.settings.ui_language.clone(),
                    data.settings.show_transcript_on_lock_screen,
                )
            };
            let include_mic = sys_mode == AudioSourceMode::Both;
            let notif = recording_notification::build_notification_payload(
                &[],
                false,
                &ui_language,
                show_on_lock_screen,
            );
            let attempt = tokio::task::spawn_blocking(move || {
                android_audio::start_system_audio_capture(include_mic, &notif)
            })
            .await
            .unwrap_or_else(|e| {
                audio::SystemAudioCaptureAttempt::CaptureFailed(format!("join_error: {e}"))
            });
            let decision = audio::resolve_android_source_fallback(sys_mode, attempt);
            if decision.effective_mode == AudioSourceMode::Mic {
                android_audio::stop_system_audio_capture(true);
                let mut audio = state.audio.lock().unwrap_or_else(|e| e.into_inner());
                audio.apply_android_resume_fallback(&decision);
            }
        }
    }
    let status = state.audio.lock().unwrap_or_else(|e| e.into_inner()).resume();
    state.recording_notification.on_paused_changed(false);
    Ok(status)
}

#[tauri::command]
pub fn get_recording_overlay_config(state: State<AppState>) -> overlay::RecordingOverlayConfig {
    let (theme, locale) = {
        let data = lock_data(state.inner());
        (data.settings.theme.clone(), data.settings.ui_language.clone())
    };
    overlay::overlay_config(&theme, &locale)
}

#[tauri::command]
pub fn resize_recording_overlay(
    app: tauri::AppHandle,
    state: State<AppState>,
    width: f64,
    height: f64,
) -> Option<overlay::ResolvedOverlayPlacement> {
    let win = app.get_webview_window(overlay::OVERLAY_WINDOW_LABEL)?;
    let mut data = lock_data(state.inner());
    overlay::resize_overlay_window(&app, &win, &mut data.settings, width, height)
}

#[tauri::command]
pub async fn stop_recording(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<RecordingStatus, String> {
    let (tail_pcm, worker_handle) = {
        let mut audio = state.audio.lock().unwrap_or_else(|e| e.into_inner());
        let tail = audio.take_live_pcm_bytes(1);
        let handle = audio.begin_stop();
        (tail, handle)
    };
    if let Some(handle) = worker_handle {
        let _ = tokio::task::spawn_blocking(move || {
            let _ = handle.join();
        })
        .await;
    }
    let status = {
        let mut audio = state.audio.lock().unwrap_or_else(|e| e.into_inner());
        audio.finish_stop()
    };
    if let Some(ws_tx) = state
        .soniox_ws_tx
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        if let Some((bytes, rms, _)) = tail_pcm {
            let _ = ws_tx.try_send(asr::SonioxStreamMsg::Pcm { bytes, rms });
        }
        let _ = ws_tx.try_send(asr::SonioxStreamMsg::Stop);
    }
    state.recording_notification.on_recording_stopped();
    crate::recording_notification::clear_action_handler();
    let note_id = {
        let mut active = state
            .active_recording_note_id
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let taken = active.take();
        if let Some(ref id) = taken {
            // Keep sync off this note across the handoff gap until transcribe_recording finishes
            // (with a bounded grace timeout in case transcribe_recording is never invoked).
            state.sync_protection.protect_temporarily(
                id,
                std::time::Duration::from_secs(
                    crate::sync::engine::TRANSCRIBE_PROTECTION_GRACE_SECS,
                ),
            );
        }
        taken
    };
    if let Some(note_id) = note_id {
        let app_handle = app.clone();
        tauri::async_runtime::spawn(async move {
            let st = app_handle.state::<AppState>();
            let _ = clear_recording_heartbeat_for_note(st.inner(), &note_id).await;
        });
    }
    if let Some(win) = app.get_webview_window(overlay::OVERLAY_WINDOW_LABEL) {
        let mut data = lock_data(state.inner());
        if overlay::save_overlay_position_from_window(&app, &win, &mut data.settings) {
            let _ = storage::save_snapshot(&data);
        }
        drop(data);
        let _ = win.hide();
    }
    Ok(status)
}

#[tauri::command]
pub fn read_note_audio(state: State<AppState>, note_id: String) -> Result<String, String> {
    let (audio_path, encrypted) = {
        let mut data = lock_data(state.inner());
        let encrypt_pref = data.settings.encrypt_retained_audio;
        let note = data
            .notes
            .iter_mut()
            .find(|n| n.id == note_id)
            .ok_or_else(|| "対象ノートが見つかりません".to_string())?;
        let existing_valid = note
            .audio_path
            .as_ref()
            .filter(|p| storage::validate_note_audio_path(p, &note_id).is_some())
            .cloned();
        if let Some(p) = existing_valid {
            (p, note.audio_encrypted)
        } else if let Some((recovered_path, enc)) =
            storage::recover_orphan_temp_audio(&note_id, encrypt_pref)
        {
            note.audio_path = Some(recovered_path.clone());
            note.audio_encrypted = enc;
            let _ = storage::save_snapshot(&data);
            (recovered_path, enc)
        } else {
            return Err("このノートには保存された録音音声がありません".to_string());
        }
    };
    audio_server::register_note_audio(&note_id, std::path::PathBuf::from(audio_path), encrypted)
}

#[tauri::command]
pub async fn get_recording_status(state: State<'_, AppState>) -> Result<RecordingStatus, String> {
    Ok(state.audio.lock().unwrap_or_else(|e| e.into_inner()).status())
}

pub(crate) fn detect_active_meeting() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let script = r#"
$procs = Get-Process | Where-Object { $_.MainWindowTitle -ne '' } | Select-Object ProcessName, MainWindowTitle
foreach ($p in $procs) {
  $n = $p.ProcessName
  $t = $p.MainWindowTitle
  if ($n -match '^(Zoom|CptHost)$' -and $t -match 'Zoom') { Write-Output 'Zoom'; break }
  if ($n -match '^(ms-teams|Teams)$' -and $t -match '(Teams|会議|Meeting)') { Write-Output 'Microsoft Teams'; break }
  if ($n -match '^(webex|CiscoCollabHost)$') { Write-Output 'Webex'; break }
  if ($t -match 'Meet - |Google Meet') { Write-Output 'Google Meet'; break }
  if ($t -match 'Huddle|ハドル') { Write-Output 'Slack Huddle'; break }
}
"#;
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !text.is_empty() {
            return Some(text);
        }
        None
    }

    #[cfg(target_os = "macos")]
    {
        let script = r#"tell application "System Events" to get name of every process whose visible is true"#;
        let out = std::process::Command::new("osascript")
            .args(["-e", script])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        for (needle, label) in [
            ("zoom.us", "Zoom"),
            ("Microsoft Teams", "Microsoft Teams"),
            ("Webex", "Webex"),
        ] {
            if text.contains(needle) {
                return Some(label.to_string());
            }
        }
        return None;
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        None
    }
}

#[tauri::command]
pub fn start_mic_test_cmd(
    app: tauri::AppHandle,
    state: State<AppState>,
    device_id: Option<String>,
) -> Result<u64, String> {
    let recording = {
        let audio = state.audio.lock().unwrap_or_else(|e| e.into_inner());
        audio.status().state
    };
    if recording == "recording" || recording == "paused" {
        return Err("録音中はマイクテストを開始できません。録音を停止してから試してください。".to_string());
    }
    audio::start_mic_test(app, device_id)
}

#[tauri::command]
pub fn stop_mic_test_cmd() {
    audio::stop_mic_test();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_active_recording_if_epoch_only_clears_matching_epoch() {
        let active = Mutex::new(Some("rec-1".to_string()));
        let epoch = std::sync::atomic::AtomicU64::new(5);

        assert_eq!(clear_active_recording_if_epoch(&active, &epoch, 4), None);
        assert_eq!(active.lock().unwrap().as_deref(), Some("rec-1"));

        epoch.store(6, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(clear_active_recording_if_epoch(&active, &epoch, 5), None);
        assert_eq!(active.lock().unwrap().as_deref(), Some("rec-1"));

        assert_eq!(
            clear_active_recording_if_epoch(&active, &epoch, 6),
            Some("rec-1".to_string())
        );
        assert_eq!(*active.lock().unwrap(), None);
        assert_eq!(clear_active_recording_if_epoch(&active, &epoch, 6), None);
    }

    #[test]
    fn resolve_effective_active_recording_clears_stale_id_for_idle_and_error() {
        let idle_audio = Mutex::new(AudioManager::new());
        let active = Mutex::new(Some("stale-note".to_string()));
        assert_eq!(
            resolve_effective_active_recording_note_id(&active, &idle_audio),
            None
        );
        assert_eq!(*active.lock().unwrap(), None);

        let err_active = Mutex::new(Some("err-note".to_string()));
        assert_eq!(resolve_active_recording_for_state(&err_active, "error"), None);
        assert_eq!(*err_active.lock().unwrap(), None);

        let rec_active = Mutex::new(Some("live-note".to_string()));
        assert_eq!(
            resolve_active_recording_for_state(&rec_active, "recording"),
            Some("live-note".to_string())
        );
        assert_eq!(
            resolve_active_recording_for_state(&rec_active, "paused"),
            Some("live-note".to_string())
        );
        assert_eq!(rec_active.lock().unwrap().as_deref(), Some("live-note"));
    }
}
