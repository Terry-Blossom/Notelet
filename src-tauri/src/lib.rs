pub mod android_audio;
mod api_usage;
pub mod asr;
pub mod asr_diarization;
pub mod audio;
mod audio_server;
mod chat_actions;
#[cfg(desktop)]
mod desktop_integration;
mod integrations;
pub mod island_overlay;
mod llm;
pub mod models;
pub mod net_security;
mod notion;
pub mod overlay;
pub mod recording_notification;
mod secrets;
pub mod storage;
pub mod sync;
pub mod updater;
pub mod whisper_server;
pub(crate) mod commands;

use audio::AudioManager;
use models::AppDataSnapshot;
use std::sync::{Arc, Mutex};
use crate::sync::engine::{run_sync_and_emit, SyncEngine};
#[cfg(desktop)]
use tauri::Emitter;
use tauri::Manager;
#[cfg(desktop)]
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

pub(crate) use commands::recording::resolve_effective_active_recording_note_id;

pub(crate) struct AppState {
    pub(crate) audio: Mutex<AudioManager>,
    pub(crate) data: Arc<Mutex<AppDataSnapshot>>,
    pub(crate) recording_epoch: std::sync::atomic::AtomicU64,
    pub(crate) chat_gen: std::sync::atomic::AtomicU64,
    pub(crate) recording_notification: std::sync::Arc<recording_notification::RecordingNotificationController>,
    pub(crate) active_recording_note_id: Arc<Mutex<Option<String>>>,
    pub(crate) sync_protection: Arc<crate::sync::engine::SyncProtectionMap>,
    pub(crate) sync_engine: Arc<SyncEngine>,
    pub(crate) sse_manager: Arc<crate::sync::sse::SseManager>,
    pub(crate) soniox_ws_tx: Mutex<Option<tokio::sync::mpsc::Sender<asr::SonioxStreamMsg>>>,
    pub(crate) soniox_ws_result: Mutex<Option<tokio::sync::oneshot::Receiver<asr::SonioxRealtimeSessionResult>>>,
    pub(crate) live_gap_note_ids: Mutex<std::collections::HashSet<String>>,
}

pub(crate) fn lock_data(state: &AppState) -> std::sync::MutexGuard<'_, AppDataSnapshot> {
    state.data.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn local_device_name() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "Notelet".to_string())
}

pub(crate) fn ensure_settings_device_id_with_flag(settings: &mut models::AppSettings) -> (String, bool) {
    if settings
        .device_id
        .as_ref()
        .map(|s| s.trim().is_empty())
        .unwrap_or(true)
    {
        settings.device_id = Some(uuid::Uuid::new_v4().to_string());
        return (settings.device_id.clone().unwrap_or_default(), true);
    }
    (settings.device_id.clone().unwrap_or_default(), false)
}

pub(crate) fn ensure_settings_device_id(settings: &mut models::AppSettings) -> String {
    ensure_settings_device_id_with_flag(settings).0
}

pub(crate) fn schedule_sync_after_change(app: &tauri::AppHandle) {
    let app = app.clone();
    let (data, active_rec, sync_protection, sync_engine) = {
        let state = app.state::<AppState>();
        (
            Arc::clone(&state.data),
            Arc::clone(&state.active_recording_note_id),
            Arc::clone(&state.sync_protection),
            Arc::clone(&state.sync_engine),
        )
    };
    sync_engine.schedule_debounced(move || {
        let app = app.clone();
        let data = Arc::clone(&data);
        let active_rec = Arc::clone(&active_rec);
        let sync_protection = Arc::clone(&sync_protection);
        Box::pin(async move {
            let (device_id, device_name) = {
                let st = app.state::<AppState>();
                let _ = resolve_effective_active_recording_note_id(
                    &st.active_recording_note_id,
                    &st.audio,
                );
                let mut guard = lock_data(st.inner());
                (
                    ensure_settings_device_id(&mut guard.settings),
                    local_device_name(),
                )
            };
            let _ = run_sync_and_emit(
                app,
                data,
                Some(active_rec),
                Some(sync_protection),
                device_id,
                device_name,
                false,
            )
            .await;
        })
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    storage::migrate_legacy_app_data();
    let mut snapshot = storage::load_snapshot();
    let had_device_id = snapshot
        .settings
        .device_id
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    ensure_settings_device_id(&mut snapshot.settings);
    if !had_device_id {
        let _ = storage::save_snapshot(&snapshot);
    }
    let data = Arc::new(Mutex::new(snapshot));
    let sync_engine = Arc::new(SyncEngine::new());
    let app_state = AppState {
        audio: Mutex::new(AudioManager::new()),
        data: Arc::clone(&data),
        recording_epoch: std::sync::atomic::AtomicU64::new(0),
        chat_gen: std::sync::atomic::AtomicU64::new(0),
        recording_notification: std::sync::Arc::new(
            recording_notification::RecordingNotificationController::new(),
        ),
        active_recording_note_id: Arc::new(Mutex::new(None)),
        sync_protection: Arc::new(crate::sync::engine::SyncProtectionMap::new()),
        sync_engine: Arc::clone(&sync_engine),
        sse_manager: Arc::new(crate::sync::sse::SseManager::new()),
        soniox_ws_tx: Mutex::new(None),
        soniox_ws_result: Mutex::new(None),
        live_gap_note_ids: Mutex::new(std::collections::HashSet::new()),
    };

    let builder = tauri::Builder::default();
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.show();
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
    }));
    let builder = builder
        .manage(app_state)
        .plugin(tauri_plugin_clipboard_manager::init());
    #[cfg(desktop)]
    let builder = builder.plugin(
        tauri_plugin_global_shortcut::Builder::new()
            .with_handler(|app, shortcut, event| {
                if event.state() == ShortcutState::Pressed {
                    let role = {
                        let state = app.state::<AppState>();
                        let (record, voice) = {
                            let data = lock_data(state.inner());
                            (
                                data.settings.record_shortcut.clone(),
                                data.settings.voice_typing_shortcut.clone(),
                            )
                        };
                        let pressed = shortcut.to_string();
                        let matches = |value: &str| {
                            value
                                .trim()
                                .parse::<tauri_plugin_global_shortcut::Shortcut>()
                                .map(|s| s.to_string() == pressed)
                                .unwrap_or(false)
                        };
                        if !voice.trim().is_empty()
                            && voice.trim() != record.trim()
                            && matches(&voice)
                        {
                            "voice_typing"
                        } else {
                            "record"
                        }
                    };
                    let _ = app.emit(
                        "global-shortcut-triggered",
                        serde_json::json!({ "role": role, "shortcut": shortcut.to_string() }),
                    );
                }
            })
            .build(),
    );
    builder
        .setup(|app| {
            {
                let st = app.state::<AppState>();
                let mut guard = lock_data(st.inner());
                if storage::recover_startup_temp_recordings(&mut guard) > 0 {
                    let _ = storage::save_snapshot(&guard);
                    storage::flush_snapshot_sync();
                }
            }
            let app_handle = app.handle().clone();
            let sync_data = app.state::<AppState>().data.clone();
            let sync_active_rec = app.state::<AppState>().active_recording_note_id.clone();
            let sync_protection = app.state::<AppState>().sync_protection.clone();
            // 省電力のため 60 秒定期ポーリングは廃止し、起動時・編集デバウンス・手動同期・画面復帰時および SSE のイベント駆動同期のみ行う。
            app.state::<AppState>()
                .sse_manager
                .start_or_restart(app_handle.clone());
            tauri::async_runtime::spawn({
                let app_handle = app_handle.clone();
                let sync_data = Arc::clone(&sync_data);
                async move {
                    let st = app_handle.state::<AppState>();
                    let _ = resolve_effective_active_recording_note_id(
                        &st.active_recording_note_id,
                        &st.audio,
                    );
                    let (device_id, device_name) = {
                        let mut guard = lock_data(st.inner());
                        (
                            ensure_settings_device_id(&mut guard.settings),
                            local_device_name(),
                        )
                    };
                    let _ = run_sync_and_emit(
                        app_handle,
                        sync_data,
                        Some(sync_active_rec),
                        Some(sync_protection),
                        device_id,
                        device_name,
                        true,
                    )
                    .await;
                }
            });
            #[cfg(not(desktop))]
            let _ = &app;
            #[cfg(desktop)]
            desktop_integration::ensure_appimage_desktop_integration_async();
            #[cfg(desktop)]
            {
                let (shortcut_str, voice_typing_str, mw_x, mw_y, mw_w, mw_h) = {
                    let state = app.state::<AppState>();
                    let data = lock_data(state.inner());
                    (
                        data.settings.record_shortcut.clone(),
                        data.settings.voice_typing_shortcut.clone(),
                        data.settings.main_window_x,
                        data.settings.main_window_y,
                        data.settings.main_window_width,
                        data.settings.main_window_height,
                    )
                };
                if !shortcut_str.trim().is_empty() {
                    let _ = app.global_shortcut().register(shortcut_str.trim());
                }
                if !voice_typing_str.trim().is_empty() && voice_typing_str.trim() != shortcut_str.trim() {
                    let _ = app.global_shortcut().register(voice_typing_str.trim());
                }

                if let Some(main_win) = app.get_webview_window("main") {
                    #[cfg(target_os = "linux")]
                    let _ = main_win.set_icon(tauri::include_image!("icons/128x128.png"));
                    #[cfg(not(target_os = "linux"))]
                    let _ = main_win.set_icon(tauri::include_image!("icons/icon.png"));
                    if let (Some(w), Some(h)) = (mw_w, mw_h) {
                        if w >= 760.0 && h >= 480.0 && w <= 3840.0 && h <= 2160.0 {
                            let _ = main_win.set_size(tauri::Size::Logical(tauri::LogicalSize::new(w, h)));
                        }
                    }
                    if let (Some(x), Some(y)) = (mw_x, mw_y) {
                        if x >= -100.0 && y >= -50.0 && x <= 3800.0 && y <= 2100.0 {
                            let _ = main_win.set_position(tauri::Position::Logical(tauri::LogicalPosition::new(x, y)));
                        }
                    }
                }

                if let Some(overlay_win) = app.get_webview_window(overlay::OVERLAY_WINDOW_LABEL) {
                    overlay::apply_window_constraints(&overlay_win);
                }

                #[cfg(not(target_os = "android"))]
                {
                    let app_handle = app.handle().clone();
                    tauri::async_runtime::spawn(async move {
                        let mut last_notified: Option<String> = None;
                        loop {
                            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                            let is_rec = {
                                let st = app_handle.state::<AppState>();
                                let audio = st.audio.lock().unwrap_or_else(|e| e.into_inner());
                                let s = audio.status().state;
                                s == "recording" || s == "paused"
                            };
                            if is_rec {
                                continue;
                            }
                            let detected = tokio::task::spawn_blocking(commands::recording::detect_active_meeting)
                                .await
                                .ok()
                                .flatten();
                        match detected {
                            Some(meeting_label) => {
                                if last_notified.as_deref() != Some(meeting_label.as_str()) {
                                    if let Some(win) = app_handle.get_webview_window("meeting-notify") {
                                        let is_visible = win.is_visible().unwrap_or(false);
                                        if !is_visible {
                                            last_notified = Some(meeting_label.clone());
                                            if let Ok(Some(monitor)) = app_handle.primary_monitor() {
                                                let scale = monitor.scale_factor();
                                                let sw = monitor.size().width as f64 / scale;
                                                let _ = win.set_position(tauri::Position::Logical(
                                                    tauri::LogicalPosition::new((sw - 360.0).max(16.0), 24.0),
                                                ));
                                            }
                                            let _ = app_handle.emit_to("meeting-notify", "meeting-detected", meeting_label);
                                            let _ = win.show();
                                        }
                                    }
                                }
                            }
                            None => {
                                last_notified = None;
                            }
                            }
                        }
                    });
                }
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                match event {
                    tauri::WindowEvent::Moved(pos) => {
                        if let Ok(scale) = window.scale_factor() {
                            let logical = pos.to_logical::<f64>(scale);
                            if logical.x > -10000.0 && logical.y > -10000.0 {
                                let st = window.app_handle().state::<AppState>();
                                let mut data = lock_data(st.inner());
                                data.settings.main_window_x = Some(logical.x);
                                data.settings.main_window_y = Some(logical.y);
                            }
                        }
                    }
                    tauri::WindowEvent::Resized(size) => {
                        if let Ok(scale) = window.scale_factor() {
                            let logical = size.to_logical::<f64>(scale);
                            if logical.width >= 760.0 && logical.height >= 480.0 {
                                let st = window.app_handle().state::<AppState>();
                                let mut data = lock_data(st.inner());
                                data.settings.main_window_width = Some(logical.width);
                                data.settings.main_window_height = Some(logical.height);
                            }
                        }
                    }
                    tauri::WindowEvent::CloseRequested { .. } => {
                        let st = window.app_handle().state::<AppState>();
                        {
                            let mut audio = st.audio.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = audio.stop();
                        }
                        let snap = {
                            let data = lock_data(st.inner());
                            data.clone()
                        };
                        let _ = storage::save_snapshot(&snap);
                        storage::flush_snapshot_sync();
                        window.app_handle().exit(0);
                    }
                    _ => {}
                }
            } else if window.label() == overlay::OVERLAY_WINDOW_LABEL {
                let app_handle = window.app_handle();
                if let Some(win) = app_handle.get_webview_window(overlay::OVERLAY_WINDOW_LABEL) {
                    match event {
                        tauri::WindowEvent::Moved(pos) => {
                            let st = app_handle.state::<AppState>();
                            let mut data = lock_data(st.inner());
                            overlay::record_overlay_moved(
                                app_handle,
                                &win,
                                *pos,
                                &mut data.settings,
                            );
                        }
                        tauri::WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                            let st = app_handle.state::<AppState>();
                            let mut data = lock_data(st.inner());
                            overlay::handle_overlay_scale_factor_changed(
                                app_handle,
                                &win,
                                *scale_factor,
                                &mut data.settings,
                            );
                        }
                        _ => {}
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![

            commands::storage::get_device_identity,
            commands::storage::get_snapshot,
            commands::storage::save_settings,
            commands::notes::save_note,
            commands::notes::save_note_fast,
            commands::notes::delete_note,
            commands::llm::save_dictionary_entry,
            commands::llm::delete_dictionary_entry,
            commands::llm::save_recipe,
            commands::notes::save_folder,
            commands::notes::delete_folder,
            commands::llm::clear_chat_history,
            commands::llm::delete_chat_history_items,
            commands::llm::save_popup_chat_sessions,
            commands::recording::list_audio_devices,
            commands::recording::get_audio_capture_capabilities,
            commands::recording::start_recording,
            commands::recording::switch_recording_source,
            commands::recording::pause_recording,
            commands::recording::resume_recording,
            commands::recording::stop_recording,
            commands::recording::get_recording_overlay_config,
            commands::recording::resize_recording_overlay,
            commands::recording::read_note_audio,
            commands::integrations::open_external_url,
            commands::recording::get_recording_status,
            commands::asr::list_asr_models,
            commands::asr::download_asr_model,
            commands::asr::install_asr_runtime,
            commands::asr::detect_gpu_capabilities_cmd,
            commands::asr::transcribe_recording,
            commands::asr::transcribe_uploaded_audio,
            commands::asr::transcribe_uploaded_url,
            commands::llm::summarize_note_cmd,
            commands::llm::live_assist_cmd,
            commands::llm::draft_followup_cmd,
            commands::llm::run_recipe_cmd,
            commands::llm::chat_notes_cmd,
            commands::storage::set_secret_cmd,
            commands::storage::get_secret_status_cmd,
            commands::sync::sync_list_providers,
            commands::sync::sync_get_config,
            commands::sync::sync_set_config,
            commands::sync::sync_test_connection,
            commands::sync::test_sync_connection_detail,
            commands::sync::get_sync_diagnostics,
            commands::sync::list_sync_conflicts,
            commands::sync::resolve_sync_conflict,
            commands::sync::force_full_resync,
            commands::sync::retry_failed_sync,
            commands::sync::restart_sync_sse,
            commands::sync::sync_now,
            commands::sync::fetch_cloud_note_content,
            commands::integrations::notion_import_search,
            commands::integrations::notion_import_run,
            commands::integrations::list_integration_adapters,
            commands::integrations::share_to_slack_cmd,
            commands::integrations::send_webhook_cmd,
            commands::integrations::get_mcp_config_preview,
            commands::integrations::copy_and_prepare_paste,
            commands::storage::export_all_data,
            commands::storage::save_export_file,
            commands::storage::purge_all_data,
            commands::storage::get_storage_stats_cmd,
            commands::storage::open_storage_folder_cmd,
            commands::storage::compress_retained_audio_cmd,
            commands::integrations::get_upcoming_calendar_events_cmd,
            commands::integrations::read_granola_local_cache_cmd,
            commands::integrations::fetch_granola_notes_cmd,
            commands::integrations::create_issue_from_action_cmd,
            commands::storage::restore_backup_snapshot,
            commands::integrations::check_app_update,
            commands::integrations::install_app_update,
            commands::asr::test_cloud_asr_connection_cmd,
            commands::llm::test_llm_connection_cmd,
            commands::llm::get_api_usage_totals_cmd,
            commands::llm::list_llm_models_cmd,
            commands::asr::list_cloud_asr_models_cmd,
            commands::llm::apply_chat_action_proposals_cmd,
            commands::llm::cancel_chat_cmd,
            commands::recording::start_mic_test_cmd,
            commands::recording::stop_mic_test_cmd,
            island_overlay::island_overlay_control,
        ])
        .build(tauri::generate_context!())
        .expect("Notelet のビルド中にエラーが発生しました")
        .run(|app_handle, event| {
            if let tauri::RunEvent::Exit = event {
                app_handle.state::<AppState>().sse_manager.stop();
                app_handle
                    .state::<AppState>()
                    .recording_notification
                    .on_recording_stopped();
                storage::flush_snapshot_sync();
                #[cfg(desktop)]
                whisper_server::stop_server_sync();
                audio::stop_mic_test();
            }
            #[cfg(not(desktop))]
            let _ = event;
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::integrations::NotionImportResult;
    use crate::models::{AppSettings, Note};
    use crate::sync::engine::{
        clear_sync_retry, mark_sync_failed, merge_note_chat_sessions, sync_retry_delay_ms,
        sync_retry_is_due, synced_content_changed, SYNC_RETRY_MAX_MS,
    };
    use std::collections::BTreeMap;

    pub(crate) fn test_note() -> Note {
        Note {
            id: "note-1".to_string(),
            title: "Edited title".to_string(),
            created_at: "created".to_string(),
            updated_at: "before".to_string(),
            duration_sec: 0,
            folder_id: "folder-1".to_string(),
            tags: vec!["edited-tag".to_string()],
            participants: vec!["edited-participant".to_string()],
            manual_notes: "edited notes".to_string(),
            segments: Vec::new(),
            summary: "latest summary".to_string(),
            decisions: Vec::new(),
            action_items: Vec::new(),
            follow_up_draft: "old draft".to_string(),
            asr_model_id: String::new(),
            asr_provider_label: String::new(),
            language: "ja".to_string(),
            diarization_supported: false,
            sync: models::SyncState::default(),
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

    pub(crate) fn empty_snapshot() -> AppDataSnapshot {
        AppDataSnapshot {
            notes: Vec::new(),
            folders: Vec::new(),
            dictionary: Vec::new(),
            recipes: Vec::new(),
            settings: AppSettings::default(),
            audit_logs: Vec::new(),
            chat_history: Vec::new(),
            popup_chat_sessions: Vec::new(),
            deleted_notes: Vec::new(),
        }
    }

    #[test]
    fn merge_note_chat_sessions_deduplicates_and_updates_newer() {
        let mut existing = vec![models::PopupChatSession {
            id: "sess-1".to_string(),
            scope_key: "note:note-1".to_string(),
            title: "初回質問".to_string(),
            updated_at: "2026-01-01T00:10:00.000Z".to_string(),
            messages: vec![models::PopupChatMessage {
                role: "user".to_string(),
                text: "質問1".to_string(),
                citations: Vec::new(),
                actions: Vec::new(),
                thinking: None,
                created_at: "2026-01-01T00:10:00.000Z".to_string(),
            }],
        }];
        let incoming = vec![models::PopupChatSession {
            id: "sess-1".to_string(),
            scope_key: String::new(),
            title: "初回質問".to_string(),
            updated_at: "2026-01-01T00:20:00.000Z".to_string(),
            messages: vec![
                models::PopupChatMessage {
                    role: "user".to_string(),
                    text: "質問1".to_string(),
                    citations: Vec::new(),
                    actions: Vec::new(),
                    thinking: None,
                    created_at: "2026-01-01T00:10:00.000Z".to_string(),
                },
                models::PopupChatMessage {
                    role: "assistant".to_string(),
                    text: "回答1".to_string(),
                    citations: Vec::new(),
                    actions: Vec::new(),
                    thinking: None,
                    created_at: "2026-01-01T00:20:00.000Z".to_string(),
                },
            ],
        }];

        let changed = merge_note_chat_sessions(&mut existing, "note-1", incoming);
        assert!(changed);
        assert_eq!(existing.len(), 1);
        assert_eq!(existing[0].scope_key, "note:note-1");
        assert_eq!(existing[0].messages.len(), 2);
    }

    #[test]
    fn sync_retry_backoff_is_exponential_and_capped() {
        assert_eq!(sync_retry_delay_ms(1), 5_000);
        assert_eq!(sync_retry_delay_ms(2), 10_000);
        assert_eq!(sync_retry_delay_ms(3), 20_000);
        assert_eq!(sync_retry_delay_ms(4), 40_000);
        assert_eq!(sync_retry_delay_ms(20), SYNC_RETRY_MAX_MS);
    }

    #[test]
    fn sync_failure_waits_for_backoff_and_new_content_clears_it() {
        let mut note = test_note();
        mark_sync_failed(&mut note, "temporary failure".to_string());

        assert_eq!(note.sync.status, "failed");
        assert_eq!(note.sync.retry_count, 1);
        assert!(note.sync.next_retry_at.is_some());
        assert!(!sync_retry_is_due(&note));

        note.sync.next_retry_at = Some("2000-01-01T00:00:00Z".to_string());
        assert!(sync_retry_is_due(&note));

        clear_sync_retry(&mut note);
        assert_eq!(note.sync.retry_count, 0);
        assert!(note.sync.next_retry_at.is_none());
    }

    #[test]
    fn sync_content_change_detects_all_synced_fields() {
        let previous = test_note();

        let mut tags = previous.clone();
        tags.tags.push("new-tag".to_string());
        assert!(synced_content_changed(&previous, &tags));

        let mut participants = previous.clone();
        participants.participants.push("new-participant".to_string());
        assert!(synced_content_changed(&previous, &participants));

        let mut pinned = previous.clone();
        pinned.pinned = true;
        assert!(synced_content_changed(&previous, &pinned));

        let mut draft = previous.clone();
        draft.follow_up_draft = "changed draft".to_string();
        assert!(synced_content_changed(&previous, &draft));

        let mut decisions = previous.clone();
        decisions.decisions.push("decided".to_string());
        assert!(synced_content_changed(&previous, &decisions));

        let mut items = previous.clone();
        items.action_items.push(models::ActionItem {
            id: "a1".to_string(),
            text: "do".to_string(),
            assignee: "me".to_string(),
            done: false,
        });
        assert!(synced_content_changed(&previous, &items));

        let mut hist = previous.clone();
        hist.summary_history.push(models::SummaryRevision {
            id: "r1".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            model_label: "llm".to_string(),
            summary: "old".to_string(),
        });
        assert!(synced_content_changed(&previous, &hist));

        let mut dur = previous.clone();
        dur.duration_sec = 42;
        assert!(synced_content_changed(&previous, &dur));

        let mut only_updated_at = previous.clone();
        only_updated_at.updated_at = "later".to_string();
        assert!(!synced_content_changed(&previous, &only_updated_at));
    }

    /// TS (src/types.ts) と Rust の serde フィールド名の契約を検証する。
    fn assert_json_keys<T: serde::Serialize>(value: &T, expected: &[&str]) {
        let json = serde_json::to_value(value).expect("serialize");
        let actual: std::collections::BTreeSet<String> = json
            .as_object()
            .expect("serialized value must be an object")
            .keys()
            .cloned()
            .collect();
        let expected: std::collections::BTreeSet<String> =
            expected.iter().map(|key| key.to_string()).collect();
        assert_eq!(actual, expected);
        for key in &actual {
            assert_eq!(*key, key.to_lowercase(), "TS 契約は snake_case: {key}");
        }
    }

    #[test]
    fn note_sync_and_remote_recording_json_contract_matches_typescript() {
        assert_json_keys(
            &test_note(),
            &[
                "id",
                "title",
                "created_at",
                "updated_at",
                "duration_sec",
                "folder_id",
                "tags",
                "participants",
                "manual_notes",
                "segments",
                "summary",
                "decisions",
                "action_items",
                "follow_up_draft",
                "asr_model_id",
                "asr_provider_label",
                "language",
                "diarization_supported",
                "sync",
                "audio_path",
                "audio_encrypted",
                "storage_mode",
                "pinned",
                "summary_history",
                "remote_recording",
                "transcribe_pending",
                "imported_notion_page_id",
            ],
        );
        assert_json_keys(
            &models::SyncState::default(),
            &[
                "status",
                "last_synced_at",
                "error",
                "retry_count",
                "next_retry_at",
                "remote_version",
                "local_rev",
            ],
        );
        assert_json_keys(
            &models::RemoteRecordingInfo {
                device_id: "device-1".to_string(),
                device_name: "Mac".to_string(),
                note_id: "note-1".to_string(),
                heartbeat_at: "2026-01-01T00:00:00.000Z".to_string(),
            },
            &["device_id", "device_name", "note_id", "heartbeat_at"],
        );
    }

    #[test]
    fn app_settings_json_contract_matches_typescript() {
        assert_json_keys(
            &AppSettings::default(),
            &[
                "plan_tier",
                "active_asr_model_id",
                "active_asr_provider",
                "asr_custom_model",
                "asr_custom_endpoint",
                "asr_models_by_provider",
                "asr_endpoints_by_provider",
                "language",
                "ui_language",
                "allow_cloud_asr",
                "realtime_transcription_enabled",
                "llm_provider",
                "llm_model",
                "llm_endpoint",
                "record_shortcut",
                "voice_typing_shortcut",
                "delete_audio_after_transcribe",
                "encrypt_retained_audio",
                "retention_days",
                "participant_notice_enabled",
                "participant_notice_text",
                "admin_enforced_notice",
                "opt_out_model_training",
                "org_opt_out_model_training",
                "copy_format",
                "sync_provider",
                "sync_values",
                "cloud_only_mode",
                "whisper_cli_path",
                "parakeet_cli_path",
                "slack_webhook_configured",
                "generic_webhook_url",
                "mcp_enabled",
                "mcp_scope",
                "active_template_id",
                "recording_overlay_x",
                "recording_overlay_y",
                "recording_overlay_width",
                "recording_overlay_height",
                "recording_overlay_scale",
                "llm_custom_prompt",
                "main_window_x",
                "main_window_y",
                "main_window_width",
                "main_window_height",
                "user_speaker_name",
                "remote_speaker_name",
                "calendar_ics_url",
                "github_repo",
                "linear_team_id",
                "jira_base_url",
                "jira_email",
                "jira_project_key",
                "enable_local_diarization",
                "silence_skip_enabled",
                "enable_gpu_asr",
                "summary_presets",
                "theme",
                "mic_gain",
                "system_gain",
                "auto_share_slack_folder_ids",
                "calendar_reminder_enabled",
                "preferred_mic_device_id",
                "audio_source_mode",
                "show_transcript_on_lock_screen",
                "device_id",
            ],
        );
    }

    #[test]
    fn sync_provider_json_contract_matches_typescript() {
        assert_json_keys(
            &crate::sync::ProviderField {
                key: "account_id".to_string(),
                label_key: "sync.d1.accountId".to_string(),
                kind: "text".to_string(),
                required: true,
            },
            &["key", "label_key", "kind", "required"],
        );
        assert_json_keys(
            &crate::sync::ProviderInfo {
                id: "d1".to_string(),
                name: "Cloudflare D1".to_string(),
                fields: Vec::new(),
            },
            &["id", "name", "fields"],
        );
        assert_json_keys(
            &crate::sync::engine::SyncConfigResponse {
                provider: "d1".to_string(),
                values: BTreeMap::new(),
                secrets_set: BTreeMap::new(),
                cloud_only_mode: false,
                last_sync_at: None,
                last_error: None,
            },
            &[
                "provider",
                "values",
                "secrets_set",
                "cloud_only_mode",
                "last_sync_at",
                "last_error",
            ],
        );
        assert_json_keys(
            &NotionImportResult {
                imported: 0,
                updated: 0,
                skipped: 0,
                failed: 0,
                errors: Vec::new(),
            },
            &["imported", "updated", "skipped", "failed", "errors"],
        );
    }

    #[test]
    fn ensure_settings_device_id_with_flag_reports_creation_only_once() {
        let mut settings = AppSettings::default();
        assert!(settings.device_id.is_none());
        let (id1, created1) = ensure_settings_device_id_with_flag(&mut settings);
        assert!(created1);
        assert!(!id1.is_empty());
        let (id2, created2) = ensure_settings_device_id_with_flag(&mut settings);
        assert!(!created2);
        assert_eq!(id1, id2);
    }

    #[test]
    fn sync_protection_map_handles_raii_guard_and_expiry() {
        let map = Arc::new(crate::sync::engine::SyncProtectionMap::new());
        map.protect_temporarily("n-exp", std::time::Duration::from_millis(20));
        assert!(map.is_protected("n-exp"));
        std::thread::sleep(std::time::Duration::from_millis(40));
        assert!(!map.is_protected("n-exp"));

        map.protect_temporarily("n-guard", std::time::Duration::from_secs(15));
        let g1 = map.acquire_guard("n-guard".to_string());
        let g2 = map.acquire_guard("n-guard".to_string());
        assert!(map.is_protected("n-guard"));
        drop(g1);
        assert!(map.is_protected("n-guard"));
        drop(g2);
        // Dropping the last guard clears any remaining grace period immediately.
        assert!(!map.is_protected("n-guard"));
    }
}
