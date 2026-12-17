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

use audio::AudioManager;
use models::{
    AppDataSnapshot, AppSettings, AsrModelInfo, AudioCaptureCapabilities, AudioDeviceInfo,
    AudioSourceMode, CalendarEventMock, ChatAnswer, ChatHistoryItem, DictionaryEntry, Folder,
    IntegrationAdapterInfo, LiveAssistResult, Note, Recipe, RecordingStatus, StorageStats,
};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use crate::sync::engine::{
    clear_sync_retry, fetch_cloud_note, hydrate_cloud_only_note, mark_sync_pending,
    merge_note_chat_sessions, run_sync_and_emit, sync_configured, synced_content_changed,
    SyncEngine, RECORDING_HEARTBEAT_INTERVAL_SECS,
};
use crate::sync::ProviderInfo;
use tauri::{Emitter, Manager, State};
use tauri_plugin_clipboard_manager::ClipboardExt;
#[cfg(desktop)]
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

struct AppState {
    audio: Mutex<AudioManager>,
    data: Arc<Mutex<AppDataSnapshot>>,
    recording_epoch: std::sync::atomic::AtomicU64,
    chat_gen: std::sync::atomic::AtomicU64,
    recording_notification: std::sync::Arc<recording_notification::RecordingNotificationController>,
    active_recording_note_id: Arc<Mutex<Option<String>>>,
    sync_protection: Arc<crate::sync::engine::SyncProtectionMap>,
    sync_engine: Arc<SyncEngine>,
    sse_manager: Arc<crate::sync::sse::SseManager>,
    soniox_ws_tx: Mutex<Option<tokio::sync::mpsc::Sender<asr::SonioxStreamMsg>>>,
    soniox_ws_result: Mutex<Option<tokio::sync::oneshot::Receiver<asr::SonioxRealtimeSessionResult>>>,
}

fn lock_data(state: &AppState) -> std::sync::MutexGuard<'_, AppDataSnapshot> {
    state.data.lock().unwrap_or_else(|e| e.into_inner())
}

fn local_device_name() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "Notelet".to_string())
}

fn ensure_settings_device_id_with_flag(settings: &mut models::AppSettings) -> (String, bool) {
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

fn ensure_settings_device_id(settings: &mut models::AppSettings) -> String {
    ensure_settings_device_id_with_flag(settings).0
}

async fn write_recording_heartbeat_for_note(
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

async fn clear_recording_heartbeat_for_note(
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

fn clear_active_recording_if_epoch(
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

fn resolve_active_recording_for_state(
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

fn resolve_effective_active_recording_note_id(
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

fn spawn_recording_sync_heartbeat(app: tauri::AppHandle, note_id: String, epoch: u64) {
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

fn schedule_sync_after_change(app: &tauri::AppHandle) {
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

#[derive(serde::Serialize)]
struct DeviceIdentity {
    device_id: String,
    device_name: String,
}

#[tauri::command]
fn get_device_identity(state: State<AppState>) -> Result<DeviceIdentity, String> {
    let mut data = lock_data(state.inner());
    let (device_id, created) = ensure_settings_device_id_with_flag(&mut data.settings);
    if created {
        storage::save_snapshot(&data)?;
    }
    Ok(DeviceIdentity {
        device_id,
        device_name: local_device_name(),
    })
}

#[tauri::command]
async fn get_snapshot(state: State<'_, AppState>) -> Result<AppDataSnapshot, String> {
    Ok(lock_data(state.inner()).clone())
}

#[tauri::command]
#[cfg_attr(not(desktop), allow(unused_variables))]
fn save_settings(
    app: tauri::AppHandle,
    state: State<AppState>,
    settings: AppSettings,
) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    data.settings = settings.clone();
    storage::append_audit(&mut data, "settings_updated", "アプリ設定を更新");
    storage::save_snapshot(&data)?;
    drop(data);

    state.recording_notification.on_settings_updated(
        &settings.ui_language,
        settings.show_transcript_on_lock_screen,
    );

    #[cfg(desktop)]
    {
        let _ = app.global_shortcut().unregister_all();
        if !settings.record_shortcut.trim().is_empty() {
            let _ = app.global_shortcut().register(settings.record_shortcut.trim());
        }
        if !settings.voice_typing_shortcut.trim().is_empty()
            && settings.voice_typing_shortcut.trim() != settings.record_shortcut.trim()
        {
            let _ = app
                .global_shortcut()
                .register(settings.voice_typing_shortcut.trim());
        }
    }
    Ok(lock_data(state.inner()).clone())
}

fn bump_monotonic_updated_at(current: &mut String, candidate: &str) {
    let cur_dt = crate::sync::parse_rfc3339_utc(current);
    let cand_dt = crate::sync::parse_rfc3339_utc(candidate);
    match (cur_dt, cand_dt) {
        (Some(c), Some(n)) if n > c => {
            *current = crate::sync::normalize_utc_timestamp(candidate);
        }
        (Some(c), _) => {
            let next_ms = c.timestamp_millis().saturating_add(1);
            if let Some(dt) = chrono::DateTime::from_timestamp_millis(next_ms) {
                *current = dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            }
        }
        (None, _) => {
            *current = crate::sync::normalize_utc_timestamp(candidate);
        }
    }
}

const STALE_PERSIST_METADATA_SKEW_MS: i64 = 5_000;

fn merge_stale_persist_note(existing: &Note, note: &mut Note) {
    let existing_dt = crate::sync::parse_rfc3339_utc(&existing.updated_at);
    let incoming_dt = crate::sync::parse_rfc3339_utc(&note.updated_at);
    let existing_is_newer = matches!((existing_dt, incoming_dt), (Some(e), Some(i)) if e > i);
    if (note.segments.is_empty() && !existing.segments.is_empty())
        || (existing.segments.len() > note.segments.len() && existing_is_newer)
    {
        note.segments = existing.segments.clone();
    }
    if note.duration_sec == 0 && existing.duration_sec > 0 {
        note.duration_sec = existing.duration_sec;
    }
    if note.summary.trim().is_empty() && !existing.summary.trim().is_empty() {
        note.summary = existing.summary.clone();
    }
    if existing_is_newer {
        let (Some(e_dt), Some(i_dt)) = (existing_dt, incoming_dt) else {
            return;
        };
        let skew_ms = (e_dt - i_dt).num_milliseconds();
        let preserve_recent_metadata_edits = skew_ms <= STALE_PERSIST_METADATA_SKEW_MS
            && (note.title != existing.title
                || note.folder_id != existing.folder_id
                || note.manual_notes != existing.manual_notes
                || note.tags != existing.tags);
        if skew_ms > STALE_PERSIST_METADATA_SKEW_MS {
            note.title = existing.title.clone();
            note.manual_notes = existing.manual_notes.clone();
            note.folder_id = existing.folder_id.clone();
            note.tags = existing.tags.clone();
        }
        note.summary = existing.summary.clone();
        note.decisions = existing.decisions.clone();
        note.action_items = existing.action_items.clone();
        note.follow_up_draft = existing.follow_up_draft.clone();
        note.participants = existing.participants.clone();
        note.pinned = existing.pinned;
        note.storage_mode = existing.storage_mode.clone();
        note.summary_history = existing.summary_history.clone();
        note.remote_recording = existing.remote_recording.clone();
        note.transcribe_pending = existing.transcribe_pending;
        note.sync = existing.sync.clone();
        note.updated_at = existing.updated_at.clone();
        if preserve_recent_metadata_edits {
            bump_monotonic_updated_at(&mut note.updated_at, &existing.updated_at);
        }
    }
}

fn note_critical_metadata_changed(existing: Option<&Note>, incoming: &Note) -> bool {
    match existing {
        None => true,
        Some(prev) => {
            prev.title != incoming.title
                || prev.folder_id != incoming.folder_id
                || prev.pinned != incoming.pinned
                || prev.storage_mode != incoming.storage_mode
        }
    }
}

fn persist_note(app: &tauri::AppHandle, state: &State<AppState>, mut note: Note) -> Result<Note, String> {
    let mut data = lock_data(state.inner());
    let id = note.id.clone();
    let encrypt = data.settings.encrypt_retained_audio;

    let existing_ix = data.notes.iter().position(|n| n.id == id);

    if let Some(ref p) = note.audio_path.clone() {
        let path_obj = std::path::Path::new(p);
        if p.contains("temp_recordings") && path_obj.exists() {
            match storage::retain_audio_file(path_obj, &id, encrypt) {
                Ok((retained_path, encrypted)) => {
                    storage::remove_file_if_exists(p);
                    note.audio_path = Some(retained_path);
                    note.audio_encrypted = encrypted;
                }
                Err(err) => {
                    eprintln!(
                        "[notelet] persist_note failed to retain audio (note_id={id}): {err}"
                    );
                }
            }
        }
    } else if let Some(ix) = existing_ix {
        let existing = &data.notes[ix];
        if existing.audio_path.is_some() {
            note.audio_path = existing.audio_path.clone();
            note.audio_encrypted = existing.audio_encrypted;
        }
    }

    if let Some(ref p) = note.audio_path {
        if storage::validate_note_audio_path(p, &id).is_none() {
            return Err("管理外または他ノートの音声パスは保存できません。".to_string());
        }
    }

    let settings_for_sync = data.settings.clone();
    if let Some(ix) = existing_ix {
        let existing = &data.notes[ix];
        merge_stale_persist_note(existing, &mut note);
        if synced_content_changed(existing, &note) {
            note.sync.local_rev = existing.sync.local_rev.max(note.sync.local_rev).saturating_add(1);
            if sync_configured(&settings_for_sync) {
                if note.sync.status == "synced" || note.sync.status == "local" {
                    mark_sync_pending(&mut note);
                } else {
                    clear_sync_retry(&mut note);
                }
            } else if note.sync.status == "synced" {
                note.sync.status = "local".to_string();
                clear_sync_retry(&mut note);
            } else {
                clear_sync_retry(&mut note);
            }
        } else {
            note.sync.local_rev = existing.sync.local_rev.max(note.sync.local_rev);
            note.sync.remote_version = existing.sync.remote_version.max(note.sync.remote_version);
        }
    } else {
        note.sync.local_rev = note.sync.local_rev.max(1);
        if sync_configured(&settings_for_sync) && note.sync.status == "local" {
            mark_sync_pending(&mut note);
        }
    }

    let flush_now =
        note_critical_metadata_changed(existing_ix.map(|ix| &data.notes[ix]), &note);
    storage::upsert_note(&mut data, note);
    storage::append_audit(&mut data, "note_saved", &format!("note_id={id}"));
    storage::save_snapshot(&data)?;
    let saved = data
        .notes
        .iter()
        .find(|n| n.id == id)
        .cloned()
        .ok_or_else(|| "保存したノートが見つかりません".to_string())?;
    drop(data);
    if flush_now {
        storage::flush_snapshot_sync();
    }
    if sync_configured(&settings_for_sync) {
        schedule_sync_after_change(app);
    }
    Ok(saved)
}

#[tauri::command]
fn save_note(app: tauri::AppHandle, state: State<AppState>, note: Note) -> Result<AppDataSnapshot, String> {
    persist_note(&app, &state, note)?;
    Ok(lock_data(state.inner()).clone())
}

/// タイトル・メモ等の高頻度保存用。全スナップショットを返さず更新ノートのみ返す。
#[tauri::command]
fn save_note_fast(app: tauri::AppHandle, state: State<AppState>, note: Note) -> Result<Note, String> {
    persist_note(&app, &state, note)
}

#[tauri::command]
fn delete_note(app: tauri::AppHandle, state: State<AppState>, note_id: String) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    let settings_for_sync = data.settings.clone();
    let deleted = storage::delete_note(&mut data, &note_id);
    if deleted {
        storage::append_audit(&mut data, "note_deleted", &format!("note_id={note_id}"));
        storage::save_snapshot(&data)?;
    }
    let snap = data.clone();
    drop(data);
    if deleted {
        storage::flush_snapshot_sync();
    }
    if sync_configured(&settings_for_sync) {
        schedule_sync_after_change(&app);
    }
    Ok(snap)
}

fn enqueue_entity_delete_outbox(entity_type: &str, entity_id: &str, base_version: Option<u64>) {
    let now = crate::sync::utc_now_rfc3339();
    let _ = storage::enqueue_outbox(&models::SyncOutboxEntry {
        entity_type: entity_type.to_string(),
        entity_id: entity_id.to_string(),
        op: "delete".to_string(),
        local_rev: 1,
        base_version,
        idempotency_key: format!("del:{entity_type}:{entity_id}:{}", uuid::Uuid::new_v4()),
        retry_count: 0,
        next_retry_at: None,
        last_error: None,
        updated_at: now,
    });
}

#[tauri::command]
fn save_dictionary_entry(
    app: tauri::AppHandle,
    state: State<AppState>,
    mut entry: DictionaryEntry,
) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    let should_sync = sync_configured(&data.settings);
    if let Some(existing) = data.dictionary.iter().find(|d| d.id == entry.id) {
        entry.remote_version = existing.remote_version.max(entry.remote_version);
    }
    entry.updated_at = crate::sync::utc_now_rfc3339();
    storage::upsert_dictionary(&mut data, entry);
    storage::save_snapshot(&data)?;
    let snap = data.clone();
    drop(data);
    if should_sync {
        schedule_sync_after_change(&app);
    }
    Ok(snap)
}

#[tauri::command]
fn delete_dictionary_entry(
    app: tauri::AppHandle,
    state: State<AppState>,
    entry_id: String,
) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    let should_sync = sync_configured(&data.settings);
    let prev_ver = data
        .dictionary
        .iter()
        .find(|d| d.id == entry_id)
        .map(|d| d.remote_version)
        .filter(|&v| v > 0);
    let before = data.dictionary.len();
    data.dictionary.retain(|d| d.id != entry_id);
    let deleted = data.dictionary.len() < before;
    storage::save_snapshot(&data)?;
    let snap = data.clone();
    drop(data);
    if deleted && should_sync {
        enqueue_entity_delete_outbox(crate::sync::v2::ENTITY_DICTIONARY, &entry_id, prev_ver);
        schedule_sync_after_change(&app);
    }
    Ok(snap)
}

#[tauri::command]
fn save_recipe(
    app: tauri::AppHandle,
    state: State<AppState>,
    mut recipe: Recipe,
) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    let should_sync = sync_configured(&data.settings);
    if let Some(existing) = data.recipes.iter_mut().find(|r| r.id == recipe.id) {
        recipe.remote_version = existing.remote_version.max(recipe.remote_version);
        recipe.updated_at = crate::sync::utc_now_rfc3339();
        *existing = recipe;
    } else {
        recipe.updated_at = crate::sync::utc_now_rfc3339();
        data.recipes.push(recipe);
    }
    storage::save_snapshot(&data)?;
    let snap = data.clone();
    drop(data);
    if should_sync {
        schedule_sync_after_change(&app);
    }
    Ok(snap)
}

#[tauri::command]
fn save_folder(
    app: tauri::AppHandle,
    state: State<AppState>,
    folder: Folder,
) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    let should_sync = sync_configured(&data.settings);
    let mut clean = Folder {
        is_shared: false,
        updated_at: crate::sync::utc_now_rfc3339(),
        ..folder
    };
    if let Some(existing) = data.folders.iter_mut().find(|f| f.id == clean.id) {
        clean.remote_version = existing.remote_version.max(clean.remote_version);
        *existing = clean;
    } else {
        data.folders.push(clean);
    }
    storage::save_snapshot(&data)?;
    let snap = data.clone();
    drop(data);
    if should_sync {
        schedule_sync_after_change(&app);
    }
    Ok(snap)
}

#[tauri::command]
fn delete_folder(
    app: tauri::AppHandle,
    state: State<AppState>,
    folder_id: String,
) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    if folder_id == "personal" {
        return Err("既定のスペースは削除できません。".to_string());
    }
    let sync_on = sync_configured(&data.settings);
    let prev_ver = data
        .folders
        .iter()
        .find(|f| f.id == folder_id)
        .map(|f| f.remote_version)
        .filter(|&v| v > 0);
    let now = crate::sync::utc_now_rfc3339();
    let mut moved_any = false;
    let before = data.folders.len();
    data.folders.retain(|f| f.id != folder_id);
    let removed_folder = data.folders.len() < before;
    for note in data.notes.iter_mut() {
        if note.folder_id == folder_id {
            note.folder_id = "personal".to_string();
            bump_monotonic_updated_at(&mut note.updated_at, &now);
            note.sync.local_rev = note.sync.local_rev.saturating_add(1);
            if sync_on {
                mark_sync_pending(note);
            } else if note.sync.status == "synced" {
                note.sync.status = "local".to_string();
                clear_sync_retry(note);
            } else {
                clear_sync_retry(note);
            }
            moved_any = true;
        }
    }
    storage::save_snapshot(&data)?;
    let snap = data.clone();
    drop(data);
    storage::flush_snapshot_sync();
    if removed_folder && sync_on {
        enqueue_entity_delete_outbox(crate::sync::v2::ENTITY_FOLDER, &folder_id, prev_ver);
    }
    if (moved_any || removed_folder) && sync_on {
        schedule_sync_after_change(&app);
    }
    Ok(snap)
}

#[tauri::command]
fn clear_chat_history(
    app: tauri::AppHandle,
    state: State<AppState>,
) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    let sync_on = sync_configured(&data.settings);
    let removed_ids: Vec<String> = data.chat_history.iter().map(|h| h.id.clone()).collect();
    data.chat_history.clear();
    storage::save_snapshot(&data)?;
    let snap = data.clone();
    drop(data);
    if sync_on && !removed_ids.is_empty() {
        for id in removed_ids {
            enqueue_entity_delete_outbox(
                crate::sync::v2::ENTITY_CHAT,
                &format!("history:{id}"),
                None,
            );
        }
        schedule_sync_after_change(&app);
    }
    Ok(snap)
}

#[tauri::command]
fn delete_chat_history_items(
    app: tauri::AppHandle,
    state: State<AppState>,
    item_ids: Vec<String>,
) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    let sync_on = sync_configured(&data.settings);
    let removed_ids: Vec<String> = data
        .chat_history
        .iter()
        .filter(|item| item_ids.contains(&item.id))
        .map(|item| item.id.clone())
        .collect();
    data.chat_history.retain(|item| !item_ids.contains(&item.id));
    storage::save_snapshot(&data)?;
    let snap = data.clone();
    drop(data);
    if sync_on && !removed_ids.is_empty() {
        for id in removed_ids {
            enqueue_entity_delete_outbox(
                crate::sync::v2::ENTITY_CHAT,
                &format!("history:{id}"),
                None,
            );
        }
        schedule_sync_after_change(&app);
    }
    Ok(snap)
}

fn note_chat_sessions_for(
    sessions: &[models::PopupChatSession],
    note_id: &str,
) -> Vec<models::PopupChatSession> {
    let scope_key = format!("note:{note_id}");
    sessions
        .iter()
        .filter(|s| s.scope_key == scope_key && !s.messages.is_empty())
        .cloned()
        .collect()
}

type NormalizedChatSession = (String, String, Vec<(String, String, String)>);

fn sessions_equal_for_sync(
    a: &[models::PopupChatSession],
    b: &[models::PopupChatSession],
) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let normalize = |list: &[models::PopupChatSession]| -> Vec<NormalizedChatSession> {
        let mut out: Vec<_> = list
            .iter()
            .map(|s| {
                let msgs = s
                    .messages
                    .iter()
                    .map(|m| (m.role.clone(), m.created_at.clone(), m.text.clone()))
                    .collect();
                (s.id.clone(), s.title.clone(), msgs)
            })
            .collect();
        out.sort_by(|x, y| x.0.cmp(&y.0));
        out
    };
    normalize(a) == normalize(b)
}

fn apply_popup_chat_sessions_update(
    data: &mut AppDataSnapshot,
    sessions: Vec<models::PopupChatSession>,
) -> Vec<String> {
    let next_sessions: Vec<models::PopupChatSession> = sessions.into_iter().take(100).collect();
    let mut candidate_note_ids = std::collections::HashSet::new();
    for s in data.popup_chat_sessions.iter().chain(next_sessions.iter()) {
        if let Some(nid) = s.scope_key.strip_prefix("note:") {
            if !nid.is_empty() {
                candidate_note_ids.insert(nid.to_string());
            }
        }
    }
    let mut dirty_note_ids = Vec::new();
    for nid in candidate_note_ids {
        let prev = note_chat_sessions_for(&data.popup_chat_sessions, &nid);
        let next = note_chat_sessions_for(&next_sessions, &nid);
        if !sessions_equal_for_sync(&prev, &next) {
            dirty_note_ids.push(nid);
        }
    }
    let now = crate::sync::utc_now_rfc3339();
    for nid in &dirty_note_ids {
        if let Some(note) = data.notes.iter_mut().find(|n| n.id == *nid) {
            if note.sync.status == "synced" {
                mark_sync_pending(note);
            } else {
                // 新しいチャット内容はバックオフ待ちを解除してよい。
                clear_sync_retry(note);
            }
            note.updated_at = now.clone();
        }
    }
    data.popup_chat_sessions = next_sessions;
    dirty_note_ids
}

#[tauri::command]
fn save_popup_chat_sessions(
    app: tauri::AppHandle,
    state: State<AppState>,
    sessions: Vec<models::PopupChatSession>,
) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    let next_ids: std::collections::HashSet<String> =
        sessions.iter().take(100).map(|s| s.id.clone()).collect();
    let removed_ids: Vec<String> = data
        .popup_chat_sessions
        .iter()
        .filter(|s| !next_ids.contains(&s.id))
        .map(|s| s.id.clone())
        .collect();
    apply_popup_chat_sessions_update(&mut data, sessions);
    storage::save_snapshot(&data)?;
    let should_sync = sync_configured(&data.settings);
    let snap = data.clone();
    drop(data);
    if should_sync {
        for id in removed_ids {
            enqueue_entity_delete_outbox(
                crate::sync::v2::ENTITY_CHAT,
                &format!("popup:{id}"),
                None,
            );
        }
        schedule_sync_after_change(&app);
    }
    Ok(snap)
}

#[tauri::command]
async fn list_audio_devices() -> Vec<AudioDeviceInfo> {
    tokio::task::spawn_blocking(AudioManager::list_devices)
        .await
        .unwrap_or_default()
}

fn validate_recording_asr(settings: &AppSettings, models: &[AsrModelInfo]) -> Result<(), String> {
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
fn get_audio_capture_capabilities() -> AudioCaptureCapabilities {
    audio::capture_capabilities()
}

fn persist_live_transcript_segment(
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
async fn start_recording(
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
            let _ = status_emitter.emit("recording-status", status);
            if state_name == "idle" || state_name == "error" {
                st.recording_notification.on_recording_stopped();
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
                            worker_stepfun
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push_bounded(asr::PendingLiveChunk {
                                    chunk_path: j.chunk_path,
                                    elapsed_ms: j.elapsed_ms,
                                    chunk_span_ms: j.chunk_span_ms,
                                    attempts: 0,
                                });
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
                            if queue_mode && (is_stepfun || is_soniox) && is_transient {
                                let requeued = worker_stepfun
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
            if let Some(leftover) = worker_job.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = std::fs::remove_file(&leftover.chunk_path);
            }
            worker_stepfun
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain_remove_files();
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
                    stepfun_pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push_bounded(asr::PendingLiveChunk {
                            chunk_path,
                            elapsed_ms,
                            chunk_span_ms,
                            attempts: 0,
                        });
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
async fn switch_recording_source(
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
async fn pause_recording(state: State<'_, AppState>) -> Result<RecordingStatus, String> {
    let status = state.audio.lock().unwrap_or_else(|e| e.into_inner()).pause();
    state.recording_notification.on_paused_changed(true);
    Ok(status)
}

#[tauri::command]
async fn resume_recording(state: State<'_, AppState>) -> Result<RecordingStatus, String> {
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
fn get_recording_overlay_config(state: State<AppState>) -> overlay::RecordingOverlayConfig {
    let (theme, locale) = {
        let data = lock_data(state.inner());
        (data.settings.theme.clone(), data.settings.ui_language.clone())
    };
    overlay::overlay_config(&theme, &locale)
}

#[tauri::command]
fn resize_recording_overlay(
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
async fn stop_recording(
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
fn read_note_audio(state: State<AppState>, note_id: String) -> Result<String, String> {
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
fn open_external_url(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("不正な文字を含むURLは開けません".to_string());
    }
    let parsed = reqwest::Url::parse(trimmed).map_err(|_| "有効なURLではありません".to_string())?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("http/https の URL のみ開けます".to_string());
    }
    let safe_url = parsed.as_str();
    #[cfg(target_os = "windows")]
    {
        #[link(name = "shell32")]
        extern "system" {
            fn ShellExecuteW(
                hwnd: *mut core::ffi::c_void,
                lp_operation: *const u16,
                lp_file: *const u16,
                lp_parameters: *const u16,
                lp_directory: *const u16,
                n_show_cmd: i32,
            ) -> isize;
        }
        let op_wide: Vec<u16> = "open\0".encode_utf16().collect();
        let url_wide: Vec<u16> = safe_url.encode_utf16().chain(std::iter::once(0)).collect();
        let rc = unsafe {
            ShellExecuteW(
                core::ptr::null_mut(),
                op_wide.as_ptr(),
                url_wide.as_ptr(),
                core::ptr::null(),
                core::ptr::null(),
                1,
            )
        };
        if rc <= 32 {
            return Err(format!("URL を開けませんでした (ShellExecuteW code={rc})"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(safe_url)
            .spawn()
            .map_err(|e| format!("URL を開けませんでした: {e}"))?;
    }
    #[cfg(target_os = "android")]
    {
        std::process::Command::new("am")
            .args(["start", "-a", "android.intent.action.VIEW", "-d", safe_url])
            .spawn()
            .map_err(|e| format!("URL を開けませんでした: {e}"))?;
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "android")))]
    {
        std::process::Command::new("xdg-open")
            .arg(safe_url)
            .spawn()
            .map_err(|e| format!("URL を開けませんでした: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
async fn get_recording_status(state: State<'_, AppState>) -> Result<RecordingStatus, String> {
    Ok(state.audio.lock().unwrap_or_else(|e| e.into_inner()).status())
}

#[tauri::command]
fn list_asr_models(state: State<AppState>) -> Vec<AsrModelInfo> {
    let data = lock_data(state.inner());
    asr::list_models(&data.settings)
}

#[tauri::command]
async fn download_asr_model(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    model_id: String,
) -> Result<String, String> {
    if cfg!(target_os = "android") {
        return Err("ローカルモデルのダウンロードはデスクトップ版の機能です。Android ではクラウド ASR を利用してください。".to_string());
    }
    let settings = lock_data(state.inner()).settings.clone();
    asr::download_whisper_model(&app, &model_id, &settings).await
}

#[tauri::command]
async fn install_asr_runtime(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    kind: String,
) -> Result<String, String> {
    if cfg!(target_os = "android") {
        return Err("ローカル実行エンジンの導入はデスクトップ版の機能です。Android ではクラウド ASR を利用してください。".to_string());
    }
    let installed_path = asr::install_runtime_binary(&app, &kind).await?;
    let mut data = lock_data(state.inner());
    if kind == "whisper" {
        data.settings.whisper_cli_path = installed_path.clone();
    } else if kind == "parakeet" {
        data.settings.parakeet_cli_path = installed_path.clone();
    }
    storage::save_snapshot(&data)?;
    Ok(installed_path)
}

#[tauri::command]
fn detect_gpu_capabilities_cmd() -> models::GpuCapabilities {
    asr::detect_gpu_capabilities()
}

fn apply_summary_result(
    note: &mut Note,
    snapshot: &Note,
    summary: String,
    decisions: Vec<String>,
    action_items: Vec<models::ActionItem>,
    generated_title: Option<String>,
    model_label: &str,
) {
    let mut changed = false;
    if note.title.trim().is_empty() {
        if let Some(title) = generated_title {
            note.title = title;
            changed = true;
        }
    }
    if note.summary == snapshot.summary {
        if !note.summary.trim().is_empty() {
            note.summary_history.insert(
                0,
                models::SummaryRevision {
                    id: uuid::Uuid::new_v4().to_string(),
                    created_at: crate::sync::utc_now_rfc3339(),
                    model_label: model_label.to_string(),
                    summary: note.summary.clone(),
                },
            );
            if note.summary_history.len() > 10 {
                note.summary_history.truncate(10);
            }
        }
        note.summary = summary;
        changed = true;
    }
    if note.decisions == snapshot.decisions {
        note.decisions = decisions;
        changed = true;
    }
    if note.action_items == snapshot.action_items {
        note.action_items = action_items;
        changed = true;
    }
    if changed {
        note.updated_at = crate::sync::utc_now_rfc3339();
    }
}

fn apply_follow_up_draft(note: &mut Note, snapshot: &Note, draft: String) {
    if note.follow_up_draft == snapshot.follow_up_draft {
        note.follow_up_draft = draft;
        note.updated_at = crate::sync::utc_now_rfc3339();
    }
}

async fn hydrate_cloud_only_if_needed(
    state: &State<'_, AppState>,
    note: &mut Note,
) -> Result<(), String> {
    if note.storage_mode != "cloud_only" {
        return Ok(());
    }
    let (settings, mut sessions) = {
        let data = lock_data(state.inner());
        (data.settings.clone(), data.popup_chat_sessions.clone())
    };
    hydrate_cloud_only_note(note, &settings, &mut sessions).await?;
    let note_chats = note_chat_sessions_for(&sessions, &note.id);
    let mut data = lock_data(state.inner());
    if merge_note_chat_sessions(&mut data.popup_chat_sessions, &note.id, note_chats) {
        storage::save_snapshot(&data)?;
    }
    Ok(())
}

fn should_decrypt_retained_audio(
    wav_path: &str,
    wav_exists: bool,
    note_audio_path: Option<&str>,
    note_audio_encrypted: bool,
) -> bool {
    if !note_audio_encrypted {
        return false;
    }
    let trimmed = wav_path.trim();
    let is_enc_ext = std::path::Path::new(trimmed)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("enc"))
        .unwrap_or(false);
    trimmed.is_empty()
        || !wav_exists
        || is_enc_ext
        || note_audio_path.map(str::trim) == Some(trimmed)
}

fn remove_managed_temp_recording(path_str: &str) {
    let trimmed = path_str.trim();
    if trimmed.is_empty() {
        return;
    }
    let Some(canonical) = storage::validate_managed_audio_path(trimmed) else {
        return;
    };
    let Ok(temp_root) = std::fs::canonicalize(storage::app_data_dir().join("temp_recordings"))
    else {
        return;
    };
    if !storage::path_is_within(&temp_root, &canonical) {
        return;
    }
    let fname = canonical.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if !fname.starts_with("rec_")
        || !canonical
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("wav"))
            .unwrap_or(false)
    {
        return;
    }
    if let Err(e) = std::fs::remove_file(&canonical) {
        if e.kind() != std::io::ErrorKind::NotFound {
            eprintln!(
                "[asr] 管理下の一時録音ファイル削除に失敗 ({}): {e}",
                canonical.display()
            );
        }
    }
}

fn apply_transcription_result_to_note(latest: &mut Note, note: Note) {
    latest.segments = note.segments;
    latest.audio_path = note.audio_path;
    latest.audio_encrypted = note.audio_encrypted;
    if latest.duration_sec == 0 && note.duration_sec > 0 {
        latest.duration_sec = note.duration_sec;
    }
    latest.diarization_supported = note.diarization_supported;
    latest.asr_model_id = note.asr_model_id;
    latest.asr_provider_label = note.asr_provider_label;
    latest.transcribe_pending = note.transcribe_pending;
    if crate::sync::parse_rfc3339_millis(&note.updated_at)
        > crate::sync::parse_rfc3339_millis(&latest.updated_at)
    {
        latest.updated_at = note.updated_at;
    }
}

#[tauri::command]
async fn transcribe_recording(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    wav_path: String,
    note_id: String,
    append: Option<bool>,
    live_segments: Option<Vec<models::TranscriptSegment>>,
    realtime_used: Option<bool>,
) -> Result<Note, String> {
    let _sync_protect_guard = state.sync_protection.acquire_guard(note_id.clone());
    let (settings, dictionary, existing_note) = {
        let data = lock_data(state.inner());
        let note = data.notes.iter().find(|n| n.id == note_id).cloned();
        (data.settings.clone(), data.dictionary.clone(), note)
    };

    let Some(mut note) = existing_note else {
        remove_managed_temp_recording(&wav_path);
        return Err("対象ノートが見つかりません".to_string());
    };
    let append_audio = append.unwrap_or(false);
    let existing_audio = if append_audio {
        note.audio_path.as_ref().and_then(|p| {
            let path = std::path::Path::new(p);
            if path.exists() {
                storage::read_retained_audio_bytes(p, note.audio_encrypted).ok()
            } else {
                None
            }
        })
    } else {
        None
    };
    let existing_duration_ms = existing_audio
        .as_deref()
        .and_then(storage::wav_duration_ms)
        .unwrap_or_else(|| {
            if append_audio {
                note.segments.iter().map(|s| s.end_ms).max().unwrap_or(0)
            } else {
                0
            }
        });
    let mut raw_path = std::path::PathBuf::from(&wav_path);
    if !wav_path.trim().is_empty() && !storage::is_managed_audio_path(&wav_path) {
        return Err("管理外の音声ファイルは文字起こしできません。".to_string());
    }
    let mut used_retained_copy = false;
    let mut cleanup_decrypted: Option<std::path::PathBuf> = None;

    let raw_exists = raw_path.exists();
    if wav_path.trim().is_empty()
        || !raw_exists
        || should_decrypt_retained_audio(
            &wav_path,
            raw_exists,
            note.audio_path.as_deref(),
            note.audio_encrypted,
        )
    {
        if let Some(ref ap) = note.audio_path {
            let ap_path = std::path::Path::new(ap);
            if ap_path.exists() {
                match storage::read_retained_audio_bytes(ap, note.audio_encrypted) {
                    Ok(bytes) => {
                        let temp_dir = storage::app_data_dir().join("temp_recordings");
                        let _ = std::fs::create_dir_all(&temp_dir);
                        let dec_path = temp_dir.join(format!("dec_{}.wav", uuid::Uuid::new_v4()));
                        if std::fs::write(&dec_path, &bytes).is_ok() {
                            raw_path = dec_path.clone();
                            used_retained_copy = true;
                            cleanup_decrypted = Some(dec_path);
                        }
                    }
                    Err(e) => {
                        eprintln!(
                            "[asr] 保持音声の復号・読み込みに失敗 (note_id={}): {e}",
                            note.id
                        );
                    }
                }
            }
        }
    }

    let _ = app.emit(
        "asr-transcribe-progress",
        serde_json::json!({
            "note_id": note.id,
            "progress": 10,
            "label": "音声を最適化中..."
        }),
    );
    let norm_input = raw_path.clone();
    let (path, detected_dur_sec) =
        tokio::task::spawn_blocking(move || storage::normalize_media_to_16k_wav(&norm_input))
            .await
            .map_err(|e| format!("音声最適化タスクに失敗しました: {e}"))?;
    if detected_dur_sec == 0 {
        if let Some(ref dec) = cleanup_decrypted {
            let _ = std::fs::remove_file(dec);
        }
        if used_retained_copy && path != raw_path {
            let _ = std::fs::remove_file(&path);
        }
        if !used_retained_copy {
            remove_managed_temp_recording(&wav_path);
        }
        return Err("音声データが含まれていません。ファイルが破損していないか確認してください。".to_string());
    }
    // If a 1-session Soniox real-time WebSocket stream ran for this recording and completed
    // cleanly, use its finalized segments directly without re-transcribing the WAV (zero double billing).
    // If the WebSocket disconnected or produced no segments, fall back to client-provided live segments
    // (when realtime was used) or to full WAV transcription as a last resort.
    let ws_result_opt = if !used_retained_copy
        && settings.active_asr_provider == models::AsrProviderKind::CloudSoniox
    {
        let rx = state
            .soniox_ws_result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(rx) = rx {
            let _ = app.emit(
                "asr-transcribe-progress",
                serde_json::json!({
                    "note_id": note.id,
                    "progress": 60,
                    "label": "リアルタイム文字起こしを確定中..."
                }),
            );
            match tokio::time::timeout(std::time::Duration::from_secs(12), rx).await {
                Ok(Ok(res)) if res.completed_cleanly && !res.segments.is_empty() => Some(res),
                _ => None,
            }
        } else {
            None
        }
    } else {
        // Drain any stale Soniox WS result so it doesn't leak into the next recording.
        let _ = state
            .soniox_ws_result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        None
    };

    let live_segments = live_segments.unwrap_or_default();
    let realtime_used = realtime_used.unwrap_or(false);
    let has_live_segments = !live_segments.is_empty();

    let transcribe_res = if let Some(ws_res) = ws_result_opt {
        Ok((ws_res.segments, true, ws_res.model_label))
    } else if realtime_used && has_live_segments {
        let _ = app.emit(
            "asr-transcribe-progress",
            serde_json::json!({
                "note_id": note.id,
                "progress": 60,
                "label": "リアルタイム文字起こしを確定中..."
            }),
        );
        let model_name = if settings.asr_custom_model.trim().is_empty() {
            settings.active_asr_model_id.clone()
        } else {
            settings.asr_custom_model.clone()
        };
        Ok((live_segments.clone(), false, model_name))
    } else {
        let trimmed_vad_path = if settings.silence_skip_enabled {
            let vad_input = path.clone();
            tokio::task::spawn_blocking(move || asr::trim_long_silence_wav(&vad_input))
                .await
                .unwrap_or(None)
        } else {
            None
        };
        let transcribe_input = trimmed_vad_path.as_deref().unwrap_or(&path);
        let _ = app.emit(
            "asr-transcribe-progress",
            serde_json::json!({
                "note_id": note.id,
                "progress": 20,
                "label": "文字起こし中..."
            }),
        );
        {
            let mut data = lock_data(state.inner());
            if let Some(latest) = data.notes.iter_mut().find(|n| n.id == note.id) {
                latest.transcribe_pending = true;
                let _ = storage::save_snapshot(&data);
            }
        }
        let res = asr::transcribe_wav_with_progress(
            transcribe_input,
            &settings,
            &dictionary,
            Some((&app, &note.id)),
        )
        .await;
        if let Some(ref tv) = trimmed_vad_path {
            let _ = std::fs::remove_file(tv);
        }
        res
    };

    let (mut segments, diarization_supported, model_name) = match transcribe_res {
        Ok(ok) => ok,
        Err(err) => {
            let _ = app.emit(
                "asr-transcribe-progress",
                serde_json::json!({
                    "note_id": note.id,
                    "progress": 100,
                    "label": "エラー"
                }),
            );
            if let Some(ref dec) = cleanup_decrypted {
                let _ = std::fs::remove_file(dec);
            }
            if used_retained_copy && path != raw_path {
                let _ = std::fs::remove_file(&path);
            }
            // Even when transcription fails, preserve the recorded audio so the user can retry
            if !used_retained_copy && path.exists() {
                let retain_source = if let Some(ref old) = existing_audio {
                    storage::concat_wav_audio(old, &path).unwrap_or_else(|_| path.clone())
                } else {
                    path.clone()
                };
                match storage::retain_audio_file(&retain_source, &note.id, settings.encrypt_retained_audio) {
                    Ok((retained_path, encrypted)) => {
                        let _ = std::fs::remove_file(&path);
                        if retain_source != path {
                            let _ = std::fs::remove_file(&retain_source);
                        }
                        storage::remove_file_if_exists(&wav_path);
                        let now_ts = crate::sync::utc_now_rfc3339();
                        let mut data = lock_data(state.inner());
                        if let Some(latest) = data.notes.iter_mut().find(|n| n.id == note.id) {
                            latest.audio_path = Some(retained_path);
                            latest.audio_encrypted = encrypted;
                            latest.transcribe_pending = true;
                            bump_monotonic_updated_at(&mut latest.updated_at, &now_ts);
                            let _ = storage::save_snapshot(&data);
                        } else {
                            storage::remove_file_if_exists(&retained_path);
                        }
                    }
                    Err(e) => {
                        eprintln!(
                            "[asr] 文字起こし失敗後の音声保持保存に失敗 (note_id={}): {e}",
                            note.id
                        );
                    }
                }
            }
            return Err(err);
        }
    };
    note.transcribe_pending = false;
    let _ = app.emit(
        "asr-transcribe-progress",
        serde_json::json!({
            "note_id": note.id,
            "progress": 95,
            "label": "音声・ノートを保存中..."
        }),
    );

    if append_audio && existing_duration_ms > 0 {
        for seg in segments.iter_mut() {
            seg.start_ms = seg.start_ms.saturating_add(existing_duration_ms);
            seg.end_ms = seg.end_ms.saturating_add(existing_duration_ms);
        }
    }

    if settings.enable_local_diarization
        && matches!(
            settings.active_asr_provider,
            models::AsrProviderKind::LocalWhisper
                | models::AsrProviderKind::LocalParakeet
                | models::AsrProviderKind::LocalQwen
        )
        && asr::apply_local_heuristic_diarization(
            &mut segments,
            &settings.user_speaker_name,
            &settings.remote_speaker_name,
        )
    {
        note.diarization_supported = true;
    } else {
        note.diarization_supported = diarization_supported;
    }

    let new_segments = segments;
    let computed_duration_sec = if note.duration_sec == 0 && detected_dur_sec > 0 {
        detected_dur_sec
    } else if note.duration_sec == 0 {
        new_segments
            .last()
            .map(|last| (last.end_ms / 1000).max(1))
            .unwrap_or(0)
    } else {
        note.duration_sec
    };
    let mut newly_retained_path: Option<String> = None;
    let mut retained_audio_update: Option<(Option<String>, bool)> = None;
    note.asr_model_id = settings.active_asr_model_id.clone();
    note.asr_provider_label = model_name;
    note.updated_at = crate::sync::utc_now_rfc3339();

    if used_retained_copy {
        if let Some(ref dec) = cleanup_decrypted {
            let _ = std::fs::remove_file(dec);
        }
        if path != raw_path {
            let _ = std::fs::remove_file(&path);
        }
    } else if path.exists() {
        let retain_source = if let Some(ref old) = existing_audio {
            storage::concat_wav_audio(old, &path).unwrap_or_else(|_| path.clone())
        } else {
            path.clone()
        };
        match storage::retain_audio_file(&retain_source, &note.id, settings.encrypt_retained_audio) {
            Ok((retained_path, encrypted)) => {
                let _ = std::fs::remove_file(&path);
                if retain_source != path {
                    let _ = std::fs::remove_file(&retain_source);
                }
                storage::remove_file_if_exists(&wav_path);
                newly_retained_path = Some(retained_path.clone());
                retained_audio_update = Some((Some(retained_path), encrypted));
            }
            Err(e) => {
                eprintln!(
                    "[asr] 文字起こし完了後の音声保持保存に失敗 (note_id={}): {e}",
                    note.id
                );
            }
        }
    }

    if settings.delete_audio_after_transcribe {
        if let Some((Some(ref p), _)) = retained_audio_update {
            storage::remove_file_if_exists(p);
        } else if let Some(ref p) = note.audio_path {
            storage::remove_file_if_exists(p);
        }
        newly_retained_path = None;
        retained_audio_update = Some((None, false));
    }

    let _ = app.emit(
        "asr-transcribe-progress",
        serde_json::json!({
            "note_id": note.id,
            "progress": 100,
            "label": "完了"
        }),
    );

    let now_ts = crate::sync::utc_now_rfc3339();
    let (final_note, should_sync) = {
        let mut data = lock_data(state.inner());
        let sync_on = sync_configured(&data.settings);
        let Some(latest) = data.notes.iter_mut().find(|n| n.id == note.id) else {
            if let Some(ref p) = newly_retained_path {
                storage::remove_file_if_exists(p);
            }
            return Err("対象ノートは文字起こし中に削除されました。".to_string());
        };
        if let Some((new_audio_path, new_enc)) = retained_audio_update {
            note.audio_path = new_audio_path;
            note.audio_encrypted = new_enc;
        } else {
            note.audio_path = latest.audio_path.clone();
            note.audio_encrypted = latest.audio_encrypted;
        }
        if new_segments.is_empty() && !latest.segments.is_empty() {
            note.segments = latest.segments.clone();
        } else if append_audio && !latest.segments.is_empty() && !new_segments.is_empty() {
            let mut merged = latest.segments.clone();
            merged.extend(new_segments);
            note.segments = merged;
        } else {
            note.segments = new_segments;
        }
        note.duration_sec = computed_duration_sec;
        apply_transcription_result_to_note(latest, note);
        bump_monotonic_updated_at(&mut latest.updated_at, &now_ts);
        if sync_on {
            mark_sync_pending(latest);
        } else if latest.sync.status == "synced" {
            latest.sync.status = "local".to_string();
            clear_sync_retry(latest);
        } else {
            clear_sync_retry(latest);
        }
        let cloned = latest.clone();
        storage::append_audit(&mut data, "transcribed", &format!("note_id={}", cloned.id));
        storage::save_snapshot(&data)?;
        (cloned, sync_on)
    };
    if should_sync {
        schedule_sync_after_change(&app);
    }
    api_usage::record_asr_request(u32::try_from(final_note.duration_sec).unwrap_or(u32::MAX));
    Ok(final_note)
}

#[tauri::command]
async fn transcribe_uploaded_audio(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    file_name: String,
    bytes: Vec<u8>,
    note_id: String,
) -> Result<Note, String> {
    let temp_dir = storage::app_data_dir().join("temp_recordings");
    let _ = std::fs::create_dir_all(&temp_dir);
    let safe_name = file_name.replace(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '_', "_");
    let temp_path = temp_dir.join(format!("upload_{}_{}", uuid::Uuid::new_v4(), safe_name));
    std::fs::write(&temp_path, &bytes).map_err(|e| format!("アップロードファイルの一時保存に失敗: {e}"))?;
    let path_str = temp_path.to_string_lossy().to_string();
    transcribe_recording(app, state, path_str, note_id, Some(false), None, None).await
}

#[tauri::command]
async fn transcribe_uploaded_url(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    url: String,
    note_id: String,
) -> Result<Note, String> {
    let parsed = net_security::validate_remote_url(&url)?;
    let trimmed = parsed.as_str().to_string();
    let temp_dir = storage::app_data_dir().join("temp_recordings");
    let _ = std::fs::create_dir_all(&temp_dir);
    let url_path = trimmed.split('?').next().unwrap_or(&trimmed);
    let ext = url_path
        .rsplit('.')
        .next()
        .filter(|e| matches!(e.to_ascii_lowercase().as_str(), "mp4" | "mov" | "webm" | "mkv" | "mp3" | "wav" | "m4a" | "ogg" | "flac"))
        .unwrap_or("mp4");
    let temp_path = temp_dir.join(format!("url_{}.{}", uuid::Uuid::new_v4(), ext));

    let bytes = net_security::download_remote_bytes(&trimmed, 5).await?;
    std::fs::write(&temp_path, &bytes)
        .map_err(|e| format!("一時ファイルの保存に失敗: {e}"))?;

    let path_str = temp_path.to_string_lossy().to_string();
    transcribe_recording(app, state, path_str, note_id, Some(false), None, None).await
}

/// Merge live transcript segments into `target`, preserving order and
/// skipping segments whose non-empty `id` is already present in `target`.
fn merge_live_segments(
    target: &mut Vec<models::TranscriptSegment>,
    live: &[models::TranscriptSegment],
) {
    if live.is_empty() {
        return;
    }
    let mut seen: std::collections::HashSet<String> = target
        .iter()
        .filter(|s| !s.id.is_empty())
        .map(|s| s.id.clone())
        .collect();
    for seg in live {
        if seg.id.is_empty() || seen.insert(seg.id.clone()) {
            target.push(seg.clone());
        }
    }
}

fn ensure_note_has_summarizable_content(note: &Note) -> Result<(), String> {
    if note.segments.is_empty() && note.manual_notes.trim().is_empty() {
        return Err("要約対象の文字起こしやメモがありません。".to_string());
    }
    Ok(())
}

#[tauri::command]
async fn summarize_note_cmd(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    note_id: String,
    template_id: Option<String>,
    live_segments: Option<Vec<models::TranscriptSegment>>,
) -> Result<Note, String> {
    let (settings, mut note) = {
        let data = lock_data(state.inner());
        let n = data
            .notes
            .iter()
            .find(|x| x.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        (data.settings.clone(), n)
    };
    if note.storage_mode == "cloud_only" {
        hydrate_cloud_only_if_needed(&state, &mut note)
            .await
            .map_err(|e| format!("クラウドからノート本文を読み込めませんでした: {e}"))?;
    }
    if let Some(ref segs) = live_segments {
        merge_live_segments(&mut note.segments, segs);
    }
    ensure_note_has_summarizable_content(&note)?;
    let (summary, decisions, action_items) =
        llm::summarize_note(&settings, &note, template_id.as_deref()).await?;
    let generated_title = if note.title.trim().is_empty() {
        let candidate = summary
            .lines()
            .map(|l| {
                l.trim()
                    .trim_start_matches('#')
                    .trim_start_matches('-')
                    .trim_start_matches('*')
                    .trim()
            })
            .find(|l| !l.is_empty() && !l.starts_with("```"))
            .unwrap_or("");
        if candidate.is_empty() {
            None
        } else {
            Some(candidate.chars().take(32).collect())
        }
    } else {
        None
    };

    let (note, should_sync) = {
        let mut data = lock_data(state.inner());
        let sync_on = sync_configured(&data.settings);
        let note = {
            let latest = data
                .notes
                .iter_mut()
                .find(|n| n.id == note_id)
                .ok_or_else(|| "ノートが見つかりません".to_string())?;
            apply_summary_result(
                latest,
                &note,
                summary,
                decisions,
                action_items,
                generated_title,
                &format!("{}:{}", settings.llm_provider, settings.llm_model),
            );
            if sync_on {
                mark_sync_pending(latest);
            } else if latest.sync.status == "synced" {
                latest.sync.status = "local".to_string();
                clear_sync_retry(latest);
            } else {
                clear_sync_retry(latest);
            }
            latest.clone()
        };
        if let Some(ref tid) = template_id {
            if !tid.trim().is_empty() {
                data.settings.active_template_id = tid.clone();
            }
        }
        storage::save_snapshot(&data)?;
        (note, sync_on)
    };
    if should_sync {
        schedule_sync_after_change(&app);
    }

    if settings
        .auto_share_slack_folder_ids
        .contains(&note.folder_id)
        && secrets::has_secret("slack_webhook_url")
    {
        let note_for_slack = note.clone();
        tauri::async_runtime::spawn(async move {
            let _ = integrations::send_slack_share(&note_for_slack).await;
        });
    }

    api_usage::record_llm_request(0.02);
    Ok(note)
}

#[tauri::command]
async fn live_assist_cmd(
    state: State<'_, AppState>,
    note_id: String,
    live_segments: Option<Vec<models::TranscriptSegment>>,
) -> Result<LiveAssistResult, String> {
    let (settings, note) = {
        let data = lock_data(state.inner());
        let n = data
            .notes
            .iter()
            .find(|x| x.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        (data.settings.clone(), n)
    };
    llm::live_assist_note(&settings, &note, &live_segments.unwrap_or_default()).await
}

#[tauri::command]
async fn draft_followup_cmd(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    note_id: String,
) -> Result<Note, String> {
    let (settings, note) = {
        let data = lock_data(state.inner());
        let n = data
            .notes
            .iter()
            .find(|x| x.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        (data.settings.clone(), n)
    };
    let draft = llm::draft_followup_email(&settings, &note).await?;
    let (updated_note, should_sync) = {
        let mut data = lock_data(state.inner());
        let sync_on = sync_configured(&data.settings);
        let latest = data
            .notes
            .iter_mut()
            .find(|n| n.id == note_id)
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        apply_follow_up_draft(latest, &note, draft);
        if sync_on {
            mark_sync_pending(latest);
        } else if latest.sync.status == "synced" {
            latest.sync.status = "local".to_string();
            clear_sync_retry(latest);
        } else {
            clear_sync_retry(latest);
        }
        let cloned = latest.clone();
        storage::save_snapshot(&data)?;
        (cloned, sync_on)
    };
    if should_sync {
        schedule_sync_after_change(&app);
    }
    Ok(updated_note)
}

#[tauri::command]
async fn run_recipe_cmd(
    state: State<'_, AppState>,
    note_id: String,
    recipe_prompt: String,
) -> Result<String, String> {
    let (settings, note) = {
        let data = lock_data(state.inner());
        let n = data
            .notes
            .iter()
            .find(|x| x.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        (data.settings.clone(), n)
    };
    llm::run_recipe(&settings, &note, &recipe_prompt).await
}

fn augment_bulk_move_specs(
    notes: &[Note],
    folders: &[Folder],
    question: &str,
    specs: &mut Vec<llm::ChatActionSpec>,
) {
    if !llm::is_bulk_instruction(question)
        || (!question.contains("移動") && !question.contains("移して"))
    {
        return;
    }
    let target = folders
        .iter()
        .filter(|f| question.contains(&f.name))
        .max_by_key(|f| f.name.len());
    let Some(target) = target else {
        return;
    };
    let mut prefix = question;
    if let Some(i) = question.find("に関連する") {
        prefix = &question[..i];
    } else if let Some(i) = question.find("に関する") {
        prefix = &question[..i];
    } else if let Some(i) = question.find("のノート") {
        prefix = &question[..i];
    }
    let subject = prefix
        .rsplit(['。', '、', ' ', '「', '」'])
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches('の')
        .to_string();
    if subject.chars().count() < 2 {
        return;
    }
    let subject_lower = subject.to_lowercase();
    for note in notes {
        if note.folder_id == target.id {
            continue;
        }
        if specs.iter().any(|spec| {
            spec.kind == "move_note_folder"
                && spec.note_id.as_deref() == Some(note.id.as_str())
        }) {
            continue;
        }
        let haystack = format!(
            "{} {} {} {}",
            note.title,
            note.summary,
            note.manual_notes,
            note.segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ")
        )
        .to_lowercase();
        if !haystack.contains(&subject_lower) {
            continue;
        }
        specs.push(llm::ChatActionSpec {
            kind: "move_note_folder".into(),
            note_id: Some(note.id.clone()),
            folder_id: None,
            folder_name: Some(target.name.clone()),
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

async fn hydrate_cloud_notes_for_chat(
    notes: &mut [Note],
    settings: &AppSettings,
    question: &str,
    max_notes: usize,
) -> std::collections::HashSet<String> {
    let mut unhydrated_ids = std::collections::HashSet::new();
    let ranked_indices = llm::rank_notes_for_question(notes, question);
    let mut pending = Vec::new();
    let mut attempted = std::collections::HashSet::new();
    for idx in ranked_indices {
        let note = &notes[idx];
        if !crate::sync::engine::cloud_only_note_needs_hydration(note) {
            continue;
        }
        if !attempted.insert(idx) {
            continue;
        }
        if pending.len() < max_notes {
            unhydrated_ids.insert(note.id.clone());
            pending.push((idx, note.clone()));
        } else {
            unhydrated_ids.insert(note.id.clone());
        }
    }
    for chunk in pending.chunks(8) {
        let mut set = tokio::task::JoinSet::new();
        for (idx, note) in chunk {
            let idx = *idx;
            let settings = settings.clone();
            let mut note = note.clone();
            set.spawn(async move {
                let mut chats = Vec::new();
                let result =
                    crate::sync::engine::hydrate_cloud_only_note(&mut note, &settings, &mut chats)
                        .await;
                (idx, note, result)
            });
        }
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok((idx, note, Ok(()))) => {
                    unhydrated_ids.remove(&notes[idx].id);
                    notes[idx] = note;
                }
                Ok((idx, _, Err(err))) => {
                    eprintln!(
                        "[notelet] cloud_only hydration failed for note {}: {err}",
                        notes[idx].id
                    );
                }
                Err(err) => {
                    eprintln!("[notelet] cloud_only hydration task join error: {err}");
                }
            }
        }
    }
    unhydrated_ids
}

#[tauri::command]
async fn chat_notes_cmd(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    note_ids: Vec<String>,
    question: String,
    space_id: Option<String>,
    live_note_id: Option<String>,
    live_segments: Option<Vec<models::TranscriptSegment>>,
) -> Result<ChatAnswer, String> {
    let (settings, mut notes, folders) = {
        let data = lock_data(state.inner());
        let filtered: Vec<Note> = if !note_ids.is_empty() {
            data.notes
                .iter()
                .filter(|n| note_ids.contains(&n.id))
                .cloned()
                .collect()
        } else if let Some(ref sid) = space_id {
            data.notes
                .iter()
                .filter(|n| &n.folder_id == sid)
                .cloned()
                .collect()
        } else {
            data.notes.clone()
        };
        (data.settings.clone(), filtered, data.folders.clone())
    };
    let unhydrated_ids = if notes.len() == 1 {
        if notes[0].storage_mode == "cloud_only" {
            hydrate_cloud_only_if_needed(&state, &mut notes[0])
                .await
                .map_err(|e| format!("クラウドからノート本文を読み込めませんでした: {e}"))?;
        }
        std::collections::HashSet::new()
    } else if sync_configured(&settings) {
        let bulk = llm::is_bulk_instruction(&question);
        hydrate_cloud_notes_for_chat(&mut notes, &settings, &question, if bulk { 80 } else { 16 })
            .await
    } else {
        notes
            .iter()
            .filter(|n| crate::sync::engine::cloud_only_note_needs_hydration(n))
            .map(|n| n.id.clone())
            .collect()
    };
    if let (Some(ref target_id), Some(ref segs)) = (&live_note_id, &live_segments) {
        for note in &mut notes {
            if &note.id == target_id {
                merge_live_segments(&mut note.segments, segs);
            }
        }
    }
    let my_gen = state
        .chat_gen
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        + 1;
    let default_note_id = notes.first().map(|n| n.id.clone());
    let (mut ans, mut specs) = llm::chat_with_notes_and_actions_with_hydration(
        &settings,
        &notes,
        &folders,
        &question,
        &unhydrated_ids,
    )
    .await?;
    if state.chat_gen.load(std::sync::atomic::Ordering::SeqCst) != my_gen {
        return Err("チャットを中止しました".to_string());
    }
    augment_bulk_move_specs(&notes, &folders, &question, &mut specs);
    // Emit progressive streaming chunks so chat views render smoothly in real time
    let chars: Vec<char> = ans.answer.chars().collect();
    let step = (chars.len() / 16).max(6);
    let mut pos = 0;
    while pos < chars.len() {
        if state.chat_gen.load(std::sync::atomic::Ordering::SeqCst) != my_gen {
            return Err("チャットを中止しました".to_string());
        }
        pos = (pos + step).min(chars.len());
        let partial: String = chars[..pos].iter().collect();
        let _ = app.emit("chat-stream-chunk", &partial);
        tokio::time::sleep(std::time::Duration::from_millis(12)).await;
    }
    let mut data = lock_data(state.inner());
    if !specs.is_empty() {
        // 破壊的・上書き操作は自動実行せず、承認待ちの提案として返す。
        ans.proposed_actions =
            chat_actions::propose_chat_actions(&data, &specs, default_note_id.as_deref());
    }
    data.chat_history.insert(
        0,
        ChatHistoryItem {
            id: uuid::Uuid::new_v4().to_string(),
            timestamp: crate::sync::utc_now_rfc3339(),
            space_id,
            question,
            answer: ans.answer.clone(),
            citations: ans.citations.clone(),
            actions: ans.actions.clone(),
            thinking: ans.thinking.clone(),
        },
    );
    api_usage::record_llm_request(0.01);
    if data.chat_history.len() > 200 {
        data.chat_history.truncate(200);
    }
    let _ = storage::save_snapshot(&data);
    let should_sync = sync_configured(&data.settings);
    drop(data);
    if should_sync {
        schedule_sync_after_change(&app);
    }
    Ok(ans)
}

#[tauri::command]
fn cancel_chat_cmd(state: State<AppState>) {
    state
        .chat_gen
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

/// ユーザーが承認した提案アクションのみを実行する。
#[tauri::command]
fn apply_chat_action_proposals_cmd(
    app: tauri::AppHandle,
    state: State<AppState>,
    proposals: Vec<models::ChatActionProposal>,
) -> Result<serde_json::Value, String> {
    if proposals.len() > 200 {
        return Err("一度に承認できる操作は 200 件までです。".to_string());
    }
    let mut specs = Vec::with_capacity(proposals.len());
    for proposal in proposals {
        let spec: llm::ChatActionSpec = serde_json::from_value(proposal.spec)
            .map_err(|_| "不正な操作データです。".to_string())?;
        specs.push(spec);
    }
    let mut data = lock_data(state.inner());
    let results = chat_actions::apply_chat_actions(&mut data, &specs, None);
    let should_sync = sync_configured(&data.settings) && results.iter().any(|r| r.success);
    storage::save_snapshot(&data)?;
    let snap = data.clone();
    drop(data);
    storage::flush_snapshot_sync();
    if should_sync {
        schedule_sync_after_change(&app);
    }
    Ok(serde_json::json!({
        "snapshot": snap,
        "results": results,
    }))
}

const ALLOWED_USER_SECRET_KEYS: &[&str] = &[
    "openai_api_key",
    "deepgram_api_key",
    "groq_api_key",
    "stepfun_api_key",
    "google_stt_api_key",
    "google_ai_studio_api_key",
    "soniox_api_key",
    "llm_openai_api_key",
    "llm_openai_compatible_api_key",
    "llm_anthropic_api_key",
    "llm_gemini_api_key",
    "slack_webhook_url",
    "github_update_token",
    "granola_api_key",
    "github_issue_token",
    "linear_api_key",
    "jira_api_token",
];

fn validate_user_secret_key(key: &str) -> Result<(), String> {
    if ALLOWED_USER_SECRET_KEYS.contains(&key) {
        Ok(())
    } else {
        Err(format!(
            "許可されていないシークレットキーです: {key}"
        ))
    }
}

#[tauri::command]
fn set_secret_cmd(key: String, value: String) -> Result<(), String> {
    validate_user_secret_key(&key)?;
    secrets::set_secret(&key, &value)
}

#[tauri::command]
fn get_secret_status_cmd(state: State<AppState>) -> serde_json::Value {
    let settings = lock_data(state.inner()).settings.clone();
    serde_json::json!({
        "openai_api_key": secrets::has_secret("openai_api_key") || secrets::has_secret("llm_openai_api_key"),
        "deepgram_api_key": secrets::has_secret("deepgram_api_key"),
        "groq_api_key": secrets::has_secret("groq_api_key"),
        "stepfun_api_key": secrets::has_secret("stepfun_api_key"),
        "google_stt_api_key": secrets::has_secret("google_stt_api_key"),
        "google_ai_studio_api_key": secrets::has_secret("google_ai_studio_api_key") || secrets::has_secret("llm_gemini_api_key"),
        "soniox_api_key": secrets::has_secret("soniox_api_key"),
        "llm_openai_api_key": secrets::has_secret("llm_openai_api_key"),
        "llm_openai_compatible_api_key": secrets::has_secret("llm_openai_compatible_api_key"),
        "llm_anthropic_api_key": secrets::has_secret("llm_anthropic_api_key"),
        "llm_gemini_api_key": secrets::has_secret("llm_gemini_api_key"),
        "sync_configured": sync_configured(&settings),
        "slack_webhook_url": secrets::has_secret("slack_webhook_url"),
        "github_update_token": secrets::has_secret("github_update_token"),
        "granola_api_key": secrets::has_secret("granola_api_key"),
        "github_issue_token": secrets::has_secret("github_issue_token"),
        "linear_api_key": secrets::has_secret("linear_api_key"),
        "jira_api_token": secrets::has_secret("jira_api_token"),
    })
}

#[tauri::command]
async fn check_app_update() -> Result<updater::UpdateCheckResult, String> {
    updater::check_latest_release().await
}

#[tauri::command]
async fn install_app_update(app: tauri::AppHandle) -> Result<String, String> {
    updater::install_latest_update(&app).await
}

#[tauri::command]
fn sync_list_providers() -> Vec<ProviderInfo> {
    crate::sync::providers()
}

#[tauri::command]
fn sync_get_config(state: State<AppState>) -> Result<crate::sync::engine::SyncConfigResponse, String> {
    let data = lock_data(state.inner());
    crate::sync::engine::read_sync_config(&data.settings)
}

/// `sync_set_config` の引数を設定へ反映する（秘密値の保存とは分離）。
/// 戻り値は正規化後のプロバイダ ID。
fn apply_sync_settings(
    settings: &mut AppSettings,
    provider: &str,
    values: BTreeMap<String, String>,
    cloud_only_mode: bool,
) -> String {
    let provider_id = crate::sync::normalize_provider_id(provider);
    settings.sync_provider = provider_id.clone();
    settings.sync_values = values;
    settings.cloud_only_mode = cloud_only_mode;
    provider_id
}

// フロント (src/lib/tauri.ts) は `{ provider, values, secrets, cloudOnlyMode }` を
// フラットに送る。Tauri が cloudOnlyMode → cloud_only_mode に対応付ける。
#[tauri::command]
fn sync_set_config(
    app: tauri::AppHandle,
    state: State<AppState>,
    provider: String,
    values: BTreeMap<String, String>,
    secrets: BTreeMap<String, String>,
    cloud_only_mode: bool,
) -> Result<(), String> {
    let mut data = lock_data(state.inner());
    let provider_id = apply_sync_settings(&mut data.settings, &provider, values, cloud_only_mode);
    if let Some(info) = crate::sync::find_provider_info(&provider_id) {
        for field in info.fields {
            if field.kind != "secret" {
                continue;
            }
            let key = crate::sync::secret_key(&info.id, &field.key);
            if let Some(value) = secrets.get(&field.key) {
                if !value.trim().is_empty() {
                    crate::secrets::set_secret(&key, value.trim())?;
                }
            }
        }
    }
    storage::save_snapshot(&data)?;
    drop(data);
    // 接続先やプロバイダ変更時に古いカーソル・スキーマ初期化キャッシュ・handshake キャッシュをリセットする。
    let _ = storage::kv_delete("sync_cursor");
    crate::sync::engine::invalidate_schema_cache();
    state.sse_manager.start_or_restart(app);
    Ok(())
}

#[tauri::command]
async fn sync_test_connection(state: State<'_, AppState>) -> Result<(), String> {
    let settings = {
        let data = lock_data(state.inner());
        data.settings.clone()
    };
    let provider = crate::sync::engine::build_provider(&settings)?
        .ok_or_else(|| "同期プロバイダが未設定です。".to_string())?;
    provider.test_connection().await
}

fn active_tailscale_url_and_token(settings: &AppSettings) -> (Option<String>, String) {
    if crate::sync::normalize_provider_id(&settings.sync_provider)
        != crate::sync::tailscale::PROVIDER_ID
    {
        return (None, String::new());
    }
    let url = settings
        .sync_values
        .get("server_url")
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty());
    let token = crate::sync::load_provider_secrets(crate::sync::tailscale::PROVIDER_ID)
        .ok()
        .and_then(|(m, _)| m.get("auth_token").cloned())
        .unwrap_or_default();
    (url, token)
}

#[tauri::command]
async fn test_sync_connection_detail(
    state: State<'_, AppState>,
) -> Result<models::SyncHandshakeInfo, String> {
    let settings = {
        let data = lock_data(state.inner());
        data.settings.clone()
    };
    let provider_id = crate::sync::normalize_provider_id(&settings.sync_provider);
    if provider_id == "none" {
        return Err("同期プロバイダが未設定です。".to_string());
    }
    if provider_id == crate::sync::tailscale::PROVIDER_ID {
        let (secret_values, _) = crate::sync::load_provider_secrets(&provider_id)?;
        let ts = crate::sync::tailscale::TailscaleServerProvider::from_config(
            &settings.sync_values,
            &secret_values,
        )?;
        match crate::sync::v2::handshake(&ts).await? {
            Some(info) => {
                crate::sync::v2::record_cached_handshake(ts.base_url(), info.clone());
                return Ok(info);
            }
            None => {
                use crate::sync::SyncProvider;
                ts.test_connection().await?;
                let fallback = models::SyncHandshakeInfo {
                    v2_supported: false,
                    protocol_version: 1,
                    server_version: "legacy".to_string(),
                    auth_ok: true,
                    ..Default::default()
                };
                crate::sync::v2::record_cached_handshake(ts.base_url(), fallback.clone());
                return Ok(fallback);
            }
        }
    }
    let provider = crate::sync::engine::build_provider(&settings)?
        .ok_or_else(|| "同期プロバイダが未設定です。".to_string())?;
    provider.test_connection().await?;
    Ok(models::SyncHandshakeInfo {
        v2_supported: false,
        protocol_version: 1,
        server_version: provider.info().name,
        auth_ok: true,
        ..Default::default()
    })
}

#[tauri::command]
fn get_sync_diagnostics(state: State<AppState>) -> Result<models::SyncDiagnostics, String> {
    let settings = lock_data(state.inner()).settings.clone();
    let sse = state.sse_manager.status();
    let (base_url_opt, auth_token) = active_tailscale_url_and_token(&settings);
    let cached_hs = base_url_opt
        .as_deref()
        .and_then(crate::sync::v2::get_cached_handshake);
    let last_server_seq = base_url_opt
        .as_deref()
        .and_then(|u| storage::get_last_server_seq(u).ok())
        .unwrap_or(0);
    let (outbox_pending_count, outbox_retry_count) = storage::count_outbox().unwrap_or((0, 0));
    let conflict_count = storage::count_sync_conflicts().unwrap_or(0);
    let last_sync_at = storage::kv_get("last_sync_at")
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty());
    let last_error_redacted = storage::kv_get("last_sync_error")
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .map(|s| crate::sync::redact_secret(&s, &auth_token));

    Ok(models::SyncDiagnostics {
        sse_state: sse.state,
        server_version: sse.server_version.or_else(|| {
            cached_hs
                .as_ref()
                .map(|h| h.server_version.clone())
                .filter(|s| !s.is_empty())
        }),
        protocol_version: cached_hs
            .as_ref()
            .map(|h| h.protocol_version)
            .filter(|&v| v > 0),
        v2_supported: cached_hs.as_ref().is_some_and(|h| h.v2_supported),
        outbox_pending_count,
        outbox_retry_count,
        conflict_count,
        last_sync_at,
        last_error_redacted,
        last_server_seq,
    })
}

#[tauri::command]
fn list_sync_conflicts() -> Result<Vec<models::SyncConflictRecord>, String> {
    storage::list_sync_conflicts()
}

fn apply_conflict_resolution(
    data: &mut AppDataSnapshot,
    conflict: &models::SyncConflictRecord,
    strategy: &str,
) -> Result<(), String> {
    use crate::sync::v2::{
        bump_timestamp_after, delete_note_base, remote_payload_to_note, save_note_base,
        ENTITY_CHAT, ENTITY_DICTIONARY, ENTITY_FOLDER, ENTITY_NOTE, ENTITY_RECIPE,
    };

    if !matches!(strategy, "keep_local" | "use_remote" | "keep_both") {
        return Err(format!("不正な競合解決戦略です: {strategy}"));
    }

    let remote_val: serde_json::Value =
        serde_json::from_str(&conflict.remote_payload).unwrap_or_else(|_| serde_json::json!({}));
    let remote_deleted = conflict.reason == "remote_deleted"
        || remote_val
            .get("deleted")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
    let now = crate::sync::utc_now_rfc3339();

    match conflict.entity_type.as_str() {
        ENTITY_NOTE => {
            let local_idx = data.notes.iter().position(|n| n.id == conflict.entity_id);
            match strategy {
                "keep_local" => {
                    let Some(idx) = local_idx else {
                        return Err("対象のローカルノートが見つかりません。".to_string());
                    };
                    let note = &mut data.notes[idx];
                    let next_rev = note.sync.local_rev.saturating_add(1);
                    note.sync.remote_version = conflict.server_version;
                    note.sync.local_rev = next_rev;
                    note.sync.status = "pending".to_string();
                    note.sync.error = None;
                    clear_sync_retry(note);
                    note.updated_at =
                        bump_timestamp_after(&note.updated_at, &conflict.remote_updated_at);
                    if !remote_deleted {
                        let rem = remote_payload_to_note(
                            &conflict.entity_id,
                            &conflict.remote_updated_at,
                            &remote_val,
                            None,
                        );
                        let _ = save_note_base(&rem);
                    }
                    let _ = storage::enqueue_outbox(&models::SyncOutboxEntry {
                        entity_type: ENTITY_NOTE.to_string(),
                        entity_id: note.id.clone(),
                        op: "upsert".to_string(),
                        local_rev: next_rev,
                        base_version: Some(conflict.server_version),
                        idempotency_key: format!(
                            "note:{}:{}:{}",
                            note.id,
                            next_rev,
                            uuid::Uuid::new_v4()
                        ),
                        retry_count: 0,
                        next_retry_at: None,
                        last_error: None,
                        updated_at: note.updated_at.clone(),
                    });
                }
                "use_remote" => {
                    if remote_deleted {
                        storage::delete_note(data, &conflict.entity_id);
                        if let Some(tomb) = data
                            .deleted_notes
                            .iter_mut()
                            .find(|d| d.note_id == conflict.entity_id)
                        {
                            tomb.synced = true;
                        }
                        let _ = delete_note_base(&conflict.entity_id);
                    } else {
                        let fallback = local_idx.map(|i| &data.notes[i]);
                        let mut rem = remote_payload_to_note(
                            &conflict.entity_id,
                            &conflict.remote_updated_at,
                            &remote_val,
                            fallback,
                        );
                        if let Some(existing) = fallback {
                            rem.audio_path = existing.audio_path.clone();
                            rem.audio_encrypted = existing.audio_encrypted;
                            rem.storage_mode = existing.storage_mode.clone();
                        }
                        rem.sync.remote_version = conflict.server_version;
                        rem.sync.status = "synced".to_string();
                        rem.sync.error = None;
                        rem.sync.last_synced_at = Some(if conflict.remote_updated_at.is_empty() {
                            now.clone()
                        } else {
                            conflict.remote_updated_at.clone()
                        });
                        clear_sync_retry(&mut rem);
                        let _ = save_note_base(&rem);
                        storage::upsert_note(data, rem);
                    }
                    let _ = storage::remove_outbox(ENTITY_NOTE, &conflict.entity_id);
                }
                "keep_both" => {
                    if let Some(idx) = local_idx {
                        let mut copy = data.notes[idx].clone();
                        copy.id = uuid::Uuid::new_v4().to_string();
                        copy.title = format!("{} (競合コピー)", copy.title);
                        copy.created_at = now.clone();
                        copy.updated_at = now.clone();
                        copy.audio_path = None;
                        copy.audio_encrypted = false;
                        copy.storage_mode = "local".to_string();
                        copy.sync = models::SyncState {
                            status: "pending".to_string(),
                            local_rev: 1,
                            remote_version: 0,
                            ..Default::default()
                        };
                        let copy_id = copy.id.clone();
                        let copy_updated = copy.updated_at.clone();
                        data.notes.insert(0, copy);
                        let _ = storage::enqueue_outbox(&models::SyncOutboxEntry {
                            entity_type: ENTITY_NOTE.to_string(),
                            entity_id: copy_id.clone(),
                            op: "upsert".to_string(),
                            local_rev: 1,
                            base_version: None,
                            idempotency_key: format!("note:{copy_id}:1:{}", uuid::Uuid::new_v4()),
                            retry_count: 0,
                            next_retry_at: None,
                            last_error: None,
                            updated_at: copy_updated,
                        });
                    }
                    apply_conflict_resolution(data, conflict, "use_remote")?;
                }
                _ => unreachable!(),
            }
        }
        ENTITY_FOLDER => {
            if strategy == "keep_local" {
                let _ = storage::enqueue_outbox(&models::SyncOutboxEntry {
                    entity_type: ENTITY_FOLDER.to_string(),
                    entity_id: conflict.entity_id.clone(),
                    op: "upsert".to_string(),
                    local_rev: 1,
                    base_version: Some(conflict.server_version),
                    idempotency_key: format!(
                        "folder:{}:{}",
                        conflict.entity_id,
                        uuid::Uuid::new_v4()
                    ),
                    retry_count: 0,
                    next_retry_at: None,
                    last_error: None,
                    updated_at: now,
                });
            } else {
                if strategy == "keep_both" {
                    if let Some(orig) =
                        data.folders.iter().find(|f| f.id == conflict.entity_id).cloned()
                    {
                        let copy_id = format!("folder-{}", uuid::Uuid::new_v4());
                        data.folders.push(Folder {
                            id: copy_id.clone(),
                            name: format!("{} (競合コピー)", orig.name),
                            is_shared: false,
                            permission: orig.permission,
                            updated_at: now.clone(),
                            remote_version: 0,
                        });
                        let _ = storage::enqueue_outbox(&models::SyncOutboxEntry {
                            entity_type: ENTITY_FOLDER.to_string(),
                            entity_id: copy_id.clone(),
                            op: "upsert".to_string(),
                            local_rev: 1,
                            base_version: None,
                            idempotency_key: format!("folder:{copy_id}:{}", uuid::Uuid::new_v4()),
                            retry_count: 0,
                            next_retry_at: None,
                            last_error: None,
                            updated_at: now.clone(),
                        });
                    }
                }
                let ch = crate::sync::v2::V2PulledChange {
                    server_seq: 0,
                    entity_type: ENTITY_FOLDER.to_string(),
                    id: conflict.entity_id.clone(),
                    version: conflict.server_version,
                    deleted: remote_deleted,
                    updated_at: conflict.remote_updated_at.clone(),
                    device_id: String::new(),
                    payload: remote_val,
                };
                crate::sync::v2::apply_v2_folder_change(&mut data.folders, &ch);
                let _ = storage::remove_outbox(ENTITY_FOLDER, &conflict.entity_id);
            }
        }
        ENTITY_RECIPE => {
            if strategy == "keep_local" {
                let _ = storage::enqueue_outbox(&models::SyncOutboxEntry {
                    entity_type: ENTITY_RECIPE.to_string(),
                    entity_id: conflict.entity_id.clone(),
                    op: "upsert".to_string(),
                    local_rev: 1,
                    base_version: Some(conflict.server_version),
                    idempotency_key: format!(
                        "recipe:{}:{}",
                        conflict.entity_id,
                        uuid::Uuid::new_v4()
                    ),
                    retry_count: 0,
                    next_retry_at: None,
                    last_error: None,
                    updated_at: now,
                });
            } else {
                if strategy == "keep_both" {
                    if let Some(orig) =
                        data.recipes.iter().find(|r| r.id == conflict.entity_id).cloned()
                    {
                        let copy_id = format!("recipe-{}", uuid::Uuid::new_v4());
                        data.recipes.push(Recipe {
                            id: copy_id,
                            name: format!("{} (競合コピー)", orig.name),
                            description: orig.description,
                            prompt: orig.prompt,
                            is_builtin: false,
                            updated_at: now.clone(),
                            remote_version: 0,
                        });
                    }
                }
                let ch = crate::sync::v2::V2PulledChange {
                    server_seq: 0,
                    entity_type: ENTITY_RECIPE.to_string(),
                    id: conflict.entity_id.clone(),
                    version: conflict.server_version,
                    deleted: remote_deleted,
                    updated_at: conflict.remote_updated_at.clone(),
                    device_id: String::new(),
                    payload: remote_val,
                };
                crate::sync::v2::apply_v2_recipe_change(&mut data.recipes, &ch);
                let _ = storage::remove_outbox(ENTITY_RECIPE, &conflict.entity_id);
            }
        }
        ENTITY_DICTIONARY => {
            if strategy == "keep_local" {
                let _ = storage::enqueue_outbox(&models::SyncOutboxEntry {
                    entity_type: ENTITY_DICTIONARY.to_string(),
                    entity_id: conflict.entity_id.clone(),
                    op: "upsert".to_string(),
                    local_rev: 1,
                    base_version: Some(conflict.server_version),
                    idempotency_key: format!(
                        "dict:{}:{}",
                        conflict.entity_id,
                        uuid::Uuid::new_v4()
                    ),
                    retry_count: 0,
                    next_retry_at: None,
                    last_error: None,
                    updated_at: now,
                });
            } else {
                if strategy == "keep_both" {
                    if let Some(orig) = data
                        .dictionary
                        .iter()
                        .find(|d| d.id == conflict.entity_id)
                        .cloned()
                    {
                        let copy_id = uuid::Uuid::new_v4().to_string();
                        data.dictionary.push(DictionaryEntry {
                            id: copy_id,
                            term: format!("{} (競合コピー)", orig.term),
                            reading: orig.reading,
                            note: orig.note,
                            scope: orig.scope,
                            updated_at: now.clone(),
                            remote_version: 0,
                        });
                    }
                }
                let ch = crate::sync::v2::V2PulledChange {
                    server_seq: 0,
                    entity_type: ENTITY_DICTIONARY.to_string(),
                    id: conflict.entity_id.clone(),
                    version: conflict.server_version,
                    deleted: remote_deleted,
                    updated_at: conflict.remote_updated_at.clone(),
                    device_id: String::new(),
                    payload: remote_val,
                };
                crate::sync::v2::apply_v2_dictionary_change(&mut data.dictionary, &ch);
                let _ = storage::remove_outbox(ENTITY_DICTIONARY, &conflict.entity_id);
            }
        }
        ENTITY_CHAT => {
            let ch = crate::sync::v2::V2PulledChange {
                server_seq: 0,
                entity_type: ENTITY_CHAT.to_string(),
                id: conflict.entity_id.clone(),
                version: conflict.server_version,
                deleted: remote_deleted,
                updated_at: conflict.remote_updated_at.clone(),
                device_id: String::new(),
                payload: remote_val,
            };
            if strategy != "keep_local" {
                crate::sync::v2::apply_v2_chat_change(
                    &mut data.chat_history,
                    &mut data.popup_chat_sessions,
                    &ch,
                );
                let _ = storage::remove_outbox(ENTITY_CHAT, &conflict.entity_id);
            }
        }
        other => {
            return Err(format!("未対応の競合エンティティ種別です: {other}"));
        }
    }

    Ok(())
}

#[tauri::command]
fn resolve_sync_conflict(
    app: tauri::AppHandle,
    state: State<AppState>,
    conflict_id: String,
    strategy: String,
) -> Result<AppDataSnapshot, String> {
    let conflict = storage::get_sync_conflict(&conflict_id)?
        .ok_or_else(|| "指定された競合レコードが見つかりません。".to_string())?;
    let mut data = lock_data(state.inner());
    apply_conflict_resolution(&mut data, &conflict, &strategy)?;
    storage::delete_sync_conflict(&conflict_id)?;
    storage::append_audit(
        &mut data,
        "sync_conflict_resolved",
        &format!("conflict_id={conflict_id} strategy={strategy}"),
    );
    storage::save_snapshot(&data)?;
    let snap = data.clone();
    drop(data);
    storage::flush_snapshot_sync();
    schedule_sync_after_change(&app);
    Ok(snap)
}

#[tauri::command]
async fn force_full_resync(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<AppDataSnapshot, String> {
    let _ = resolve_effective_active_recording_note_id(
        &state.active_recording_note_id,
        &state.audio,
    );
    let data = Arc::clone(&state.data);
    let active_rec = Arc::clone(&state.active_recording_note_id);
    let sync_protection = Arc::clone(&state.sync_protection);
    let (settings, device_id, device_name) = {
        let mut guard = lock_data(state.inner());
        let dev = ensure_settings_device_id(&mut guard.settings);
        (guard.settings.clone(), dev, local_device_name())
    };
    let (base_url_opt, _) = active_tailscale_url_and_token(&settings);
    if let Some(ref base_url) = base_url_opt {
        let _ = storage::reset_last_server_seq(base_url);
        let _ = crate::sync::v2::clear_entity_meta_map(base_url);
    }
    let _ = storage::kv_delete("sync_cursor");
    let _ = storage::kv_delete("last_pushed_chats_fp");
    crate::sync::engine::invalidate_schema_cache();
    run_sync_and_emit(
        app,
        data,
        Some(active_rec),
        Some(sync_protection),
        device_id,
        device_name,
        true,
    )
    .await
}

#[tauri::command]
async fn retry_failed_sync(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<AppDataSnapshot, String> {
    let _ = resolve_effective_active_recording_note_id(
        &state.active_recording_note_id,
        &state.audio,
    );
    let data = Arc::clone(&state.data);
    let active_rec = Arc::clone(&state.active_recording_note_id);
    let sync_protection = Arc::clone(&state.sync_protection);
    let (device_id, device_name) = {
        let mut guard = lock_data(state.inner());
        let mut changed = false;
        for note in &mut guard.notes {
            if note.sync.status == "failed" {
                note.sync.status = "pending".to_string();
                clear_sync_retry(note);
                changed = true;
            }
        }
        if changed {
            let _ = storage::save_snapshot(&guard);
        }
        (
            ensure_settings_device_id(&mut guard.settings),
            local_device_name(),
        )
    };
    let _ = storage::reset_all_outbox_retries();
    run_sync_and_emit(
        app,
        data,
        Some(active_rec),
        Some(sync_protection),
        device_id,
        device_name,
        false,
    )
    .await
}

#[tauri::command]
fn restart_sync_sse(app: tauri::AppHandle, state: State<AppState>) -> Result<(), String> {
    state.sse_manager.start_or_restart(app);
    Ok(())
}

#[tauri::command]
async fn sync_now(app: tauri::AppHandle, state: State<'_, AppState>) -> Result<AppDataSnapshot, String> {
    let _ = resolve_effective_active_recording_note_id(
        &state.active_recording_note_id,
        &state.audio,
    );
    let data = Arc::clone(&state.data);
    let active_rec = Arc::clone(&state.active_recording_note_id);
    let sync_protection = Arc::clone(&state.sync_protection);
    let (device_id, device_name) = {
        let mut guard = lock_data(state.inner());
        (
            ensure_settings_device_id(&mut guard.settings),
            local_device_name(),
        )
    };
    run_sync_and_emit(
        app,
        data,
        Some(active_rec),
        Some(sync_protection),
        device_id,
        device_name,
        true,
    )
    .await
}

fn merge_fetched_cloud_note(existing: &Note, mut remote: Note) -> Note {
    let existing_newer = crate::sync::parse_rfc3339_millis(&existing.updated_at)
        > crate::sync::parse_rfc3339_millis(&remote.updated_at);
    let keep_local_title = existing.sync.status == "pending"
        || existing_newer
        || (remote.title.trim().is_empty() && !existing.title.trim().is_empty());
    if keep_local_title {
        remote.title = existing.title.clone();
    }
    remote.folder_id = existing.folder_id.clone();
    remote.pinned = existing.pinned;
    if existing.sync.status == "pending" || existing_newer {
        remote.tags = existing.tags.clone();
        remote.participants = existing.participants.clone();
        if !existing.manual_notes.trim().is_empty() {
            remote.manual_notes = existing.manual_notes.clone();
        }
        remote.updated_at = existing.updated_at.clone();
    }
    remote.imported_notion_page_id = existing.imported_notion_page_id.clone();
    remote.sync = existing.sync.clone();
    remote
}

#[tauri::command]
async fn fetch_cloud_note_content(
    state: State<'_, AppState>,
    note_id: String,
) -> Result<Note, String> {
    let (settings, existing) = {
        let data = lock_data(state.inner());
        let existing = data
            .notes
            .iter()
            .find(|n| n.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        (data.settings.clone(), existing)
    };
    let (remote, chats) = fetch_cloud_note(&note_id, &settings).await?;
    let note = {
        let mut data = lock_data(state.inner());
        let current = data
            .notes
            .iter()
            .find(|n| n.id == note_id)
            .cloned()
            .unwrap_or(existing);
        let merged = merge_fetched_cloud_note(&current, remote);
        if merge_note_chat_sessions(&mut data.popup_chat_sessions, &note_id, chats) {
            storage::save_snapshot(&data)?;
        }
        merged
    };
    Ok(note)
}

#[tauri::command]
async fn notion_import_search(token: String, query: String) -> Result<Vec<notion::NotionTarget>, String> {
    notion::import_search(&token, &query).await
}

#[derive(Debug, Clone, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotionImportResult {
    pub imported: u32,
    pub updated: u32,
    pub skipped: u32,
    pub failed: u32,
    pub errors: Vec<String>,
}

#[tauri::command]
async fn notion_import_run(
    state: State<'_, AppState>,
    token: String,
    target_id: String,
    target_kind: String,
) -> Result<NotionImportResult, String> {
    let (before_note_updated, before_folder_ids, mut snapshot) = {
        let data = lock_data(state.inner());
        let note_updated: std::collections::HashMap<String, String> = data
            .notes
            .iter()
            .map(|n| (n.id.clone(), n.updated_at.clone()))
            .collect();
        let folder_ids: std::collections::HashSet<String> =
            data.folders.iter().map(|f| f.id.clone()).collect();
        (note_updated, folder_ids, data.clone())
    };
    let outcome = notion::import_run(&token, &target_id, &target_kind, &mut snapshot).await?;
    {
        let mut data = lock_data(state.inner());
        let mut touched = false;
        for folder in snapshot.folders {
            if !before_folder_ids.contains(&folder.id)
                && !data.folders.iter().any(|f| f.id == folder.id)
            {
                data.folders.push(folder);
                touched = true;
            }
        }
        let mut merged_note_ids = Vec::new();
        for note in snapshot.notes {
            match before_note_updated.get(&note.id) {
                None => {
                    let dup_page = note.imported_notion_page_id.as_deref().is_some_and(|pid| {
                        data.notes
                            .iter()
                            .any(|n| n.imported_notion_page_id.as_deref() == Some(pid))
                    });
                    if !dup_page {
                        merged_note_ids.push(note.id.clone());
                        storage::upsert_note(&mut data, note);
                        touched = true;
                    }
                }
                Some(prev_ts) if note.updated_at != *prev_ts => {
                    if data
                        .notes
                        .iter()
                        .any(|n| n.id == note.id && n.updated_at == *prev_ts)
                    {
                        merged_note_ids.push(note.id.clone());
                        storage::upsert_note(&mut data, note);
                        touched = true;
                    }
                }
                Some(_) => {}
            }
        }
        for nid in &merged_note_ids {
            let chats = note_chat_sessions_for(&snapshot.popup_chat_sessions, nid);
            if merge_note_chat_sessions(&mut data.popup_chat_sessions, nid, chats) {
                touched = true;
            }
        }
        if touched {
            storage::save_snapshot(&data)?;
        }
    }
    Ok(NotionImportResult {
        imported: outcome.imported,
        updated: outcome.updated,
        skipped: outcome.skipped,
        failed: outcome.failed,
        errors: outcome.errors,
    })
}

#[tauri::command]
fn list_integration_adapters(state: State<AppState>) -> Vec<IntegrationAdapterInfo> {
    let data = lock_data(state.inner());
    integrations::list_adapters(&data.settings)
}

#[tauri::command]
async fn share_to_slack_cmd(state: State<'_, AppState>, note_id: String) -> Result<(), String> {
    let note = {
        let data = lock_data(state.inner());
        data.notes
            .iter()
            .find(|x| x.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?
    };
    integrations::send_slack_share(&note).await
}

#[tauri::command]
async fn send_webhook_cmd(state: State<'_, AppState>, note_id: String) -> Result<(), String> {
    let (note, url) = {
        let data = lock_data(state.inner());
        let n = data
            .notes
            .iter()
            .find(|x| x.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        (n, data.settings.generic_webhook_url.clone())
    };
    integrations::send_generic_webhook(&note, &url).await
}

#[tauri::command]
fn get_mcp_config_preview(app: tauri::AppHandle, state: State<AppState>) -> String {
    let resource_dir = app.path().resource_dir().ok();
    let data = lock_data(state.inner());
    integrations::build_mcp_config_preview(&data.settings, resource_dir.as_deref())
}

#[tauri::command]
fn copy_and_prepare_paste(app: tauri::AppHandle, text: String) -> Result<String, String> {
    app.clipboard()
        .write_text(text)
        .map_err(|e| format!("クリップボードへの書き込みに失敗: {e}"))?;
    if cfg!(target_os = "macos") {
        Ok("クリップボードにコピーしました。他アプリへ貼り付けるには、貼り付け先を選択して Cmd+V を押してください（自動ペーストには macOS の「システム設定＞プライバシーとセキュリティ＞アクセシビリティ」許可が必要です）。".to_string())
    } else if cfg!(target_os = "android") {
        Ok("クリップボードにコピーしました。貼り付け先の入力欄を長押しして「貼り付け」を選択してください。".to_string())
    } else {
        Ok("クリップボードにコピーしました。貼り付け先の入力欄にフォーカスを移して Ctrl+V で貼り付けできます（アプリへ勝手に文字を送信しません）。".to_string())
    }
}

#[tauri::command]
fn export_all_data(state: State<AppState>) -> Result<String, String> {
    let data = lock_data(state.inner());
    storage::export_all_json(&data)
}

#[tauri::command]
fn save_export_file(
    file_name: String,
    bytes: Vec<u8>,
    mime_type: Option<String>,
) -> Result<storage::ExportFileResult, String> {
    let dest = storage::write_export_file(&file_name, &bytes)?;
    let path_str = dest.to_string_lossy().to_string();
    let mime = mime_type
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| "application/octet-stream".to_string());

    #[cfg(target_os = "android")]
    {
        match share_android_export(&dest, &mime) {
            Ok(display_location) => {
                return Ok(storage::ExportFileResult {
                    path: path_str,
                    shared: true,
                    display_location,
                });
            }
            Err(_) => {
                return Ok(storage::ExportFileResult {
                    path: path_str.clone(),
                    shared: false,
                    display_location: path_str,
                });
            }
        }
    }

    #[cfg(not(target_os = "android"))]
    {
        let _ = mime;
        Ok(storage::ExportFileResult {
            path: path_str.clone(),
            shared: false,
            display_location: path_str,
        })
    }
}

#[cfg(target_os = "android")]
fn share_android_export(export_path: &std::path::Path, mime_type: &str) -> Result<String, String> {
    use jni::objects::{JObject, JString, JValue};
    use jni::JavaVM;

    let ctx = ndk_context::android_context();
    let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) }
        .map_err(|e| format!("Android JVM 取得失敗: {e}"))?;
    let mut env = vm
        .attach_current_thread()
        .map_err(|e| format!("Android スレッド接続失敗: {e}"))?;
    let context_obj = unsafe { JObject::from_raw(ctx.context().cast()) };

    let class_loader = env
        .call_method(&context_obj, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])
        .and_then(|v| v.l())
        .map_err(|e| {
            let _ = env.exception_clear();
            format!("ClassLoader 取得失敗: {e}")
        })?;
    let class_name = env
        .new_string("app.notelet.desktop.FileExporter")
        .map_err(|e| format!("文字列生成失敗: {e}"))?;
    let exporter_class_obj = env
        .call_method(
            &class_loader,
            "loadClass",
            "(Ljava/lang/String;)Ljava/lang/Class;",
            &[JValue::Object(&class_name)],
        )
        .and_then(|v| v.l())
        .map_err(|e| {
            let _ = env.exception_clear();
            format!("FileExporter クラス読み込み失敗: {e}")
        })?;
    let exporter_class = jni::objects::JClass::from(exporter_class_obj);

    let path_str = export_path.to_string_lossy();
    let j_path = env
        .new_string(path_str.as_ref())
        .map_err(|e| format!("エクスポートパス文字列生成失敗: {e}"))?;
    let j_mime = env
        .new_string(mime_type)
        .map_err(|e| format!("MIME 型文字列生成失敗: {e}"))?;

    let result_obj = env
        .call_static_method(
            exporter_class,
            "export",
            "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
            &[
                JValue::Object(&context_obj),
                JValue::Object(&j_path),
                JValue::Object(&j_mime),
            ],
        )
        .and_then(|v| v.l());

    match result_obj {
        Ok(obj) => {
            let jstr = JString::from(obj);
            let msg: String = env
                .get_string(&jstr)
                .map_err(|e| format!("結果文字列変換失敗: {e}"))?
                .into();
            Ok(msg)
        }
        Err(e) => {
            let _ = env.exception_clear();
            Err(format!("Android 共有シートの起動に失敗しました: {e}"))
        }
    }
}

#[tauri::command]
fn purge_all_data(state: State<AppState>) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    let now = crate::sync::utc_now_rfc3339();
    let purged_tombstones: Vec<models::DeletedNoteRecord> = data
        .notes
        .iter()
        .filter(|n| n.sync.last_synced_at.is_some() || n.sync.status == "synced")
        .map(|n| models::DeletedNoteRecord {
            note_id: n.id.clone(),
            notion_page_id: n.imported_notion_page_id.clone(),
            deleted_at: now.clone(),
            synced: false,
        })
        .collect();
    for n in &data.notes {
        if let Some(ref p) = n.audio_path {
            storage::remove_file_if_exists(p);
        }
    }
    for rec in purged_tombstones {
        data.deleted_notes.retain(|d| d.note_id != rec.note_id);
        data.deleted_notes.push(rec);
    }
    let temp_dir = storage::temp_recordings_dir();
    if let Ok(entries) = std::fs::read_dir(&temp_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
            {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    data.notes.clear();
    data.audit_logs.clear();
    data.chat_history.clear();
    data.popup_chat_sessions.clear();
    storage::save_snapshot(&data)?;
    let snap = data.clone();
    drop(data);
    storage::flush_snapshot_sync();
    Ok(snap)
}

#[tauri::command]
fn get_storage_stats_cmd() -> StorageStats {
    storage::compute_storage_stats()
}

#[tauri::command]
fn open_storage_folder_cmd() -> Result<(), String> {
    let dir = storage::app_data_dir();
    let dir_str = dir.to_string_lossy().to_string();
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(&dir_str)
            .spawn()
            .map_err(|e| format!("フォルダを開けませんでした: {e}"))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&dir_str)
            .spawn()
            .map_err(|e| format!("フォルダを開けませんでした: {e}"))?;
    }
    #[cfg(target_os = "android")]
    {
        let _ = dir_str;
        return Err("Android 版では保存フォルダを直接開けません。バックアップのエクスポートをご利用ください。".to_string());
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "android")))]
    {
        std::process::Command::new("xdg-open")
            .arg(&dir_str)
            .spawn()
            .map_err(|e| format!("フォルダを開けませんでした: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
async fn compress_retained_audio_cmd(state: State<'_, AppState>) -> Result<serde_json::Value, String> {
    let (encrypt, candidates) = {
        let data = lock_data(state.inner());
        let candidates: Vec<(String, String, bool)> = data
            .notes
            .iter()
            .filter_map(|n| {
                n.audio_path
                    .as_ref()
                    .map(|p| (n.id.clone(), p.clone(), n.audio_encrypted))
            })
            .collect();
        (data.settings.encrypt_retained_audio, candidates)
    };
    let (updates, saved_bytes) = tokio::task::spawn_blocking(move || {
        storage::compress_retained_audio_items(encrypt, &candidates)
    })
    .await
    .map_err(|e| format!("音声圧縮タスクに失敗しました: {e}"))?;
    let count = {
        let mut data = lock_data(state.inner());
        let mut applied = 0usize;
        for upd in updates {
            if let Some(note) = data.notes.iter_mut().find(|n| n.id == upd.note_id) {
                if note.audio_path.as_deref() == Some(upd.original_path.as_str()) {
                    note.audio_path = Some(upd.new_path);
                    note.audio_encrypted = upd.new_encrypted;
                    applied += 1;
                }
            }
        }
        if applied > 0 {
            storage::save_snapshot(&data)?;
        }
        applied
    };
    let stats = tokio::task::spawn_blocking(storage::compute_storage_stats)
        .await
        .map_err(|e| format!("ストレージ統計取得に失敗しました: {e}"))?;
    Ok(serde_json::json!({
        "compressed_count": count,
        "saved_bytes": saved_bytes,
        "stats": stats,
    }))
}

#[tauri::command]
async fn get_upcoming_calendar_events_cmd(state: State<'_, AppState>) -> Result<Vec<CalendarEventMock>, String> {
    use chrono::{Local, Timelike};
    let ics_url = {
        let data = lock_data(state.inner());
        data.settings.calendar_ics_url.clone()
    };

    let now = Local::now();
    let hour = now.hour();
    let mut events = Vec::new();

    if let Some(active_app) = detect_active_meeting() {
        events.push(CalendarEventMock {
            id: "active-meeting".to_string(),
            title: format!("{} オンライン会議", active_app),
            start_time: format!("{:02}:00", hour),
            end_time: format!("{:02}:00", (hour + 1) % 24),
            participants: vec!["自分".to_string(), "相手".to_string()],
            provider: active_app,
        });
    }

    if !ics_url.trim().is_empty() {
        if let Ok(remote_events) = integrations::fetch_ics_calendar_events(&ics_url).await {
            events.extend(remote_events);
        }
    }

    // Parse local calendar.ics if user placed one in app_data_dir
    let ics_path = storage::app_data_dir().join("calendar.ics");
    if let Ok(ics_raw) = std::fs::read_to_string(&ics_path) {
        for block in ics_raw.split("BEGIN:VEVENT").skip(1).take(5) {
            let summary = block
                .lines()
                .find_map(|l| l.strip_prefix("SUMMARY:"))
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            if !summary.is_empty() {
                events.push(CalendarEventMock {
                    id: uuid::Uuid::new_v4().to_string(),
                    title: summary,
                    start_time: format!("{:02}:00", hour),
                    end_time: format!("{:02}:00", (hour + 1) % 24),
                    participants: vec!["自分".to_string()],
                    provider: "カレンダー (ICS)".to_string(),
                });
            }
        }
    }

    Ok(events)
}

#[tauri::command]
fn read_granola_local_cache_cmd() -> Result<String, String> {
    integrations::read_granola_local_cache()
}

#[tauri::command]
async fn fetch_granola_notes_cmd(api_key: Option<String>) -> Result<String, String> {
    integrations::fetch_granola_notes_api(api_key).await
}

#[tauri::command]
async fn create_issue_from_action_cmd(
    state: State<'_, AppState>,
    provider: String,
    title: String,
    body: String,
) -> Result<models::IssueCreateResult, String> {
    let settings = {
        let data = lock_data(state.inner());
        data.settings.clone()
    };
    let result = integrations::create_issue_from_action(&provider, &settings, &title, &body).await?;
    let mut data = lock_data(state.inner());
    storage::append_audit(&mut data, "issue_created", &format!("{}:{}", result.provider, result.key));
    storage::save_snapshot(&data)?;
    Ok(result)
}

#[tauri::command]
fn restore_backup_snapshot(
    state: State<'_, AppState>,
    snapshot: AppDataSnapshot,
) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    apply_backup_snapshot(&mut data, snapshot);
    let notes_count = data.notes.len();
    storage::append_audit(
        &mut data,
        "backup_restored",
        &format!("notes={notes_count}"),
    );
    storage::save_snapshot(&data)?;
    let snap = data.clone();
    drop(data);
    storage::flush_snapshot_sync();
    Ok(snap)
}

fn apply_backup_snapshot(data: &mut AppDataSnapshot, snapshot: AppDataSnapshot) {
    let restored_ids: std::collections::HashSet<String> =
        snapshot.notes.iter().map(|n| n.id.clone()).collect();
    data.deleted_notes
        .retain(|d| !restored_ids.contains(&d.note_id));
    data.notes = snapshot
        .notes
        .into_iter()
        .map(|mut note| {
            // バックアップ由来の音声パスはアプリ管理下のものだけ許可する。
            if note
                .audio_path
                .as_deref()
                .is_some_and(|p| storage::validate_note_audio_path(p, &note.id).is_none())
            {
                note.audio_path = None;
                note.audio_encrypted = false;
            }
            note
        })
        .collect();
    data.folders = if snapshot.folders.is_empty() {
        storage::default_folders()
    } else {
        snapshot.folders
    };
    data.dictionary = snapshot.dictionary;
    data.recipes = if snapshot.recipes.is_empty() {
        storage::default_recipes()
    } else {
        snapshot.recipes
    };
    data.popup_chat_sessions = snapshot.popup_chat_sessions;
}

fn detect_active_meeting() -> Option<String> {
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
async fn test_cloud_asr_connection_cmd(provider: models::AsrProviderKind) -> Result<String, String> {
    asr::test_cloud_asr_connection(&provider).await
}

#[tauri::command]
async fn test_llm_connection_cmd(state: State<'_, AppState>) -> Result<String, String> {
    let settings = {
        let data = lock_data(state.inner());
        data.settings.clone()
    };
    llm::test_llm_connection(&settings).await
}

#[tauri::command]
fn get_api_usage_totals_cmd() -> api_usage::ApiUsageTotals {
    api_usage::load_usage_totals()
}

#[tauri::command]
async fn list_llm_models_cmd(state: State<'_, AppState>) -> Result<Vec<String>, String> {
    let settings = {
        let data = lock_data(state.inner());
        data.settings.clone()
    };
    llm::list_available_models(&settings).await
}

#[tauri::command]
async fn list_cloud_asr_models_cmd(
    state: State<'_, AppState>,
    provider: models::AsrProviderKind,
) -> Result<Vec<String>, String> {
    let settings = {
        let data = lock_data(state.inner());
        data.settings.clone()
    };
    asr::list_cloud_asr_models(&provider, &settings).await
}

#[tauri::command]
fn start_mic_test_cmd(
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
fn stop_mic_test_cmd() {
    audio::stop_mic_test();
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
                            let detected = tokio::task::spawn_blocking(detect_active_meeting)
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
            get_device_identity,
            get_snapshot,
            save_settings,
            save_note,
            save_note_fast,
            delete_note,
            save_dictionary_entry,
            delete_dictionary_entry,
            save_recipe,
            save_folder,
            delete_folder,
            clear_chat_history,
            delete_chat_history_items,
            save_popup_chat_sessions,
            list_audio_devices,
            get_audio_capture_capabilities,
            start_recording,
            switch_recording_source,
            pause_recording,
            resume_recording,
            stop_recording,
            get_recording_overlay_config,
            resize_recording_overlay,
            read_note_audio,
            open_external_url,
            get_recording_status,
            list_asr_models,
            download_asr_model,
            install_asr_runtime,
            detect_gpu_capabilities_cmd,
            transcribe_recording,
            transcribe_uploaded_audio,
            transcribe_uploaded_url,
            summarize_note_cmd,
            live_assist_cmd,
            draft_followup_cmd,
            run_recipe_cmd,
            chat_notes_cmd,
            set_secret_cmd,
            get_secret_status_cmd,
            sync_list_providers,
            sync_get_config,
            sync_set_config,
            sync_test_connection,
            test_sync_connection_detail,
            get_sync_diagnostics,
            list_sync_conflicts,
            resolve_sync_conflict,
            force_full_resync,
            retry_failed_sync,
            restart_sync_sse,
            sync_now,
            fetch_cloud_note_content,
            notion_import_search,
            notion_import_run,
            list_integration_adapters,
            share_to_slack_cmd,
            send_webhook_cmd,
            get_mcp_config_preview,
            copy_and_prepare_paste,
            export_all_data,
            save_export_file,
            purge_all_data,
            get_storage_stats_cmd,
            open_storage_folder_cmd,
            compress_retained_audio_cmd,
            get_upcoming_calendar_events_cmd,
            read_granola_local_cache_cmd,
            fetch_granola_notes_cmd,
            create_issue_from_action_cmd,
            restore_backup_snapshot,
            check_app_update,
            install_app_update,
                test_cloud_asr_connection_cmd,
                test_llm_connection_cmd,
                get_api_usage_totals_cmd,
                list_llm_models_cmd,
                list_cloud_asr_models_cmd,
                apply_chat_action_proposals_cmd,
                cancel_chat_cmd,
            start_mic_test_cmd,
                stop_mic_test_cmd,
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
    use crate::sync::engine::{mark_sync_failed, sync_retry_delay_ms, sync_retry_is_due, SYNC_RETRY_MAX_MS};

    fn test_note() -> Note {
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

    fn empty_snapshot() -> AppDataSnapshot {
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
    fn summary_result_updates_generated_fields_on_latest_note() {
        let mut note = test_note();
        let snapshot = note.clone();

        apply_summary_result(
            &mut note,
            &snapshot,
            "new summary".to_string(),
            vec!["decision".to_string()],
            Vec::new(),
            Some("generated title".to_string()),
            "provider:model",
        );

        assert_eq!(note.title, "Edited title");
        assert_eq!(note.tags, ["edited-tag"]);
        assert_eq!(note.manual_notes, "edited notes");
        assert_eq!(note.summary, "new summary");
        assert_eq!(note.summary_history[0].summary, "latest summary");
        assert_eq!(note.decisions, ["decision"]);
        assert_ne!(note.updated_at, "before");
    }

    #[test]
    fn summary_update_marks_synced_note_pending_for_sync() {
        let mut note = test_note();
        note.sync.status = "synced".to_string();
        let snapshot = note.clone();

        apply_summary_result(
            &mut note,
            &snapshot,
            "## 概要\nクラウド要約".to_string(),
            vec!["決定1".to_string()],
            Vec::new(),
            None,
            "openai:gpt-4o-mini",
        );
        if note.sync.status == "synced" {
            mark_sync_pending(&mut note);
        }

        assert_eq!(note.summary, "## 概要\nクラウド要約");
        assert_eq!(note.sync.status, "pending");
    }

    #[test]
    fn follow_up_result_preserves_unrelated_latest_fields() {
        let mut note = test_note();
        let snapshot = note.clone();

        apply_follow_up_draft(&mut note, &snapshot, "new draft".to_string());

        assert_eq!(note.follow_up_draft, "new draft");
        assert_eq!(note.title, "Edited title");
        assert_eq!(note.tags, ["edited-tag"]);
        assert_eq!(note.manual_notes, "edited notes");
        assert_ne!(note.updated_at, "before");
    }

    #[test]
    fn summary_result_preserves_concurrent_edits_to_generated_fields() {
        let snapshot = test_note();
        let mut latest = snapshot.clone();
        latest.summary = "concurrent summary".to_string();
        latest.decisions = vec!["concurrent decision".to_string()];
        latest.updated_at = "concurrent update".to_string();

        apply_summary_result(
            &mut latest,
            &snapshot,
            "generated summary".to_string(),
            vec!["generated decision".to_string()],
            Vec::new(),
            None,
            "provider:model",
        );

        assert_eq!(latest.summary, "concurrent summary");
        assert_eq!(latest.decisions, ["concurrent decision"]);
        assert!(latest.summary_history.is_empty());
        assert_ne!(latest.updated_at, "before");
    }

    #[test]
    fn follow_up_result_preserves_concurrent_draft_edit() {
        let snapshot = test_note();
        let mut latest = snapshot.clone();
        latest.follow_up_draft = "concurrent draft".to_string();

        apply_follow_up_draft(&mut latest, &snapshot, "generated draft".to_string());

        assert_eq!(latest.follow_up_draft, "concurrent draft");
    }

    #[test]
    fn restores_popup_chat_sessions_from_backup() {
        let mut current = empty_snapshot();
        let mut backup = empty_snapshot();
        backup.popup_chat_sessions.push(models::PopupChatSession {
            id: "backup-session".to_string(),
            scope_key: "note:note-1".to_string(),
            title: "Backup chat".to_string(),
            updated_at: "2026-01-01T00:00:00.000Z".to_string(),
            messages: Vec::new(),
        });

        apply_backup_snapshot(&mut current, backup);

        assert_eq!(current.popup_chat_sessions.len(), 1);
        assert_eq!(current.popup_chat_sessions[0].id, "backup-session");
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

    #[test]
    fn popup_chat_update_marks_synced_note_pending() {
        let mut snap = empty_snapshot();
        let mut note = test_note();
        note.sync.status = "synced".to_string();
        let note_id = note.id.clone();
        snap.notes.push(note);

        let dirty = apply_popup_chat_sessions_update(
            &mut snap,
            vec![models::PopupChatSession {
                id: "sess-a".to_string(),
                scope_key: format!("note:{note_id}"),
                title: "質問".to_string(),
                updated_at: "2026-01-01T01:00:00.000Z".to_string(),
                messages: vec![models::PopupChatMessage {
                    role: "user".to_string(),
                    text: "要点は？".to_string(),
                    citations: Vec::new(),
                    actions: Vec::new(),
                    thinking: None,
                    created_at: "2026-01-01T01:00:00.000Z".to_string(),
                }],
            }],
        );

        assert_eq!(dirty, vec![note_id.clone()]);
        assert_eq!(snap.notes[0].sync.status, "pending");
        assert_eq!(snap.popup_chat_sessions.len(), 1);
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
    fn sync_set_config_applies_flat_arguments_to_settings() {
        let mut settings = AppSettings::default();
        let mut values = BTreeMap::new();
        values.insert("account_id".to_string(), "acc-1".to_string());

        let provider_id = apply_sync_settings(&mut settings, "cloudflare_d1", values.clone(), true);

        assert_eq!(provider_id, "d1");
        assert_eq!(settings.sync_provider, "d1");
        assert_eq!(settings.sync_values, values);
        assert!(settings.cloud_only_mode);

        assert_eq!(
            apply_sync_settings(&mut settings, "none", BTreeMap::new(), false),
            "none"
        );
        assert_eq!(settings.sync_provider, "none");
        assert!(!settings.cloud_only_mode);
    }

    fn make_segment(id: &str, text: &str) -> models::TranscriptSegment {
        models::TranscriptSegment {
            id: id.to_string(),
            start_ms: 0,
            end_ms: 1000,
            speaker: "S1".to_string(),
            text: text.to_string(),
        }
    }

    #[test]
    fn merge_live_segments_appends_all_for_new_recording() {
        let mut target = Vec::new();
        let live = vec![make_segment("live-1", "one"), make_segment("live-2", "two")];
        merge_live_segments(&mut target, &live);
        assert_eq!(target, live);
    }

    #[test]
    fn merge_live_segments_appends_shorter_live_to_existing_recording() {
        let mut target = vec![
            make_segment("seg-1", "first"),
            make_segment("seg-2", "second"),
            make_segment("seg-3", "third"),
        ];
        let live = vec![make_segment("live-4", "fourth")];
        merge_live_segments(&mut target, &live);
        assert_eq!(target.len(), 4);
        assert_eq!(target[3].id, "live-4");
    }

    #[test]
    fn merge_live_segments_deduplicates_non_empty_ids_and_keeps_empty_ids() {
        let mut target = vec![
            make_segment("seg-1", "existing-1"),
            make_segment("seg-2", "existing-2"),
        ];
        let live = vec![
            make_segment("seg-2", "duplicate-of-existing"),
            make_segment("live-1", "new-1"),
            make_segment("live-1", "duplicate-in-live"),
            make_segment("", "empty-id-1"),
            make_segment("", "empty-id-2"),
        ];
        merge_live_segments(&mut target, &live);
        let ids_and_texts: Vec<(&str, &str)> = target
            .iter()
            .map(|s| (s.id.as_str(), s.text.as_str()))
            .collect();
        assert_eq!(
            ids_and_texts,
            vec![
                ("seg-1", "existing-1"),
                ("seg-2", "existing-2"),
                ("live-1", "new-1"),
                ("", "empty-id-1"),
                ("", "empty-id-2"),
            ]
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
    fn should_decrypt_retained_audio_handles_encrypted_and_plain_paths() {
        assert!(should_decrypt_retained_audio(
            "/data/audio/n1.wav.enc",
            true,
            None,
            true
        ));
        assert!(should_decrypt_retained_audio(
            "/data/audio/n1.WAV.ENC",
            true,
            None,
            true
        ));
        assert!(should_decrypt_retained_audio(
            "/data/audio/n1.bin",
            true,
            Some("/data/audio/n1.bin"),
            true
        ));
        assert!(should_decrypt_retained_audio(
            "",
            false,
            Some("/data/audio/n1.wav.enc"),
            true
        ));
        assert!(should_decrypt_retained_audio(
            "/data/temp_recordings/missing.wav",
            false,
            Some("/data/audio/n1.wav.enc"),
            true
        ));
        assert!(!should_decrypt_retained_audio(
            "/data/temp_recordings/rec_1.wav",
            true,
            Some("/data/audio/n1.wav.enc"),
            true
        ));
        assert!(!should_decrypt_retained_audio(
            "/data/audio/n1.wav.enc",
            true,
            Some("/data/audio/n1.wav.enc"),
            false
        ));
    }

    #[test]
    fn apply_transcription_result_to_note_syncs_transcribe_pending() {
        let mut latest = Note {
            id: "n1".to_string(),
            title: "t".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
            duration_sec: 0,
            folder_id: "personal".to_string(),
            tags: Vec::new(),
            participants: Vec::new(),
            manual_notes: "keep".to_string(),
            segments: Vec::new(),
            summary: String::new(),
            decisions: Vec::new(),
            action_items: Vec::new(),
            follow_up_draft: String::new(),
            asr_model_id: String::new(),
            asr_provider_label: String::new(),
            language: "ja".to_string(),
            diarization_supported: false,
            sync: Default::default(),
            audio_path: None,
            audio_encrypted: false,
            storage_mode: "local".to_string(),
            pinned: false,
            summary_history: Vec::new(),
            transcribe_pending: true,
            remote_recording: None,
            imported_notion_page_id: None,
        };
        let mut updated = latest.clone();
        updated.transcribe_pending = false;
        updated.duration_sec = 12;
        updated.segments = vec![make_segment("s1", "hello")];
        updated.updated_at = "2026-01-01T00:05:00Z".to_string();

        apply_transcription_result_to_note(&mut latest, updated);
        assert!(!latest.transcribe_pending);
        assert_eq!(latest.duration_sec, 12);
        assert_eq!(latest.manual_notes, "keep");
        assert_eq!(latest.segments.len(), 1);
    }

    #[test]
    fn merge_stale_persist_note_preserves_newer_fields() {
        let mut existing = test_note();
        existing.title = "最新タイトル".to_string();
        existing.manual_notes = "最新メモ".to_string();
        existing.summary = "最新要約".to_string();
        existing.folder_id = "meeting".to_string();
        existing.tags = vec!["t1".to_string()];
        existing.pinned = true;
        existing.sync.status = "pending".to_string();
        existing.updated_at = "2026-12-10T01:00:00.000Z".to_string();

        let mut stale = existing.clone();
        stale.title = "古いタイトル".to_string();
        stale.manual_notes = "古いメモ".to_string();
        stale.summary = "古い要約".to_string();
        stale.folder_id = "personal".to_string();
        stale.tags.clear();
        stale.pinned = false;
        stale.sync.status = "synced".to_string();
        stale.updated_at = "2026-12-10T00:59:00.000Z".to_string();

        merge_stale_persist_note(&existing, &mut stale);
        assert_eq!(stale.title, "最新タイトル");
        assert_eq!(stale.manual_notes, "最新メモ");
        assert_eq!(stale.summary, "最新要約");
        assert_eq!(stale.folder_id, "meeting");
        assert_eq!(stale.tags, vec!["t1".to_string()]);
        assert!(stale.pinned);
        assert_eq!(stale.sync.status, "pending");
        assert_eq!(stale.updated_at, "2026-12-10T01:00:00.000Z");
    }

    #[test]
    fn merge_fetched_cloud_note_preserves_pending_or_newer_local_title() {
        let mut existing = test_note();
        existing.title = "リネーム後".to_string();
        existing.folder_id = "meeting".to_string();
        existing.pinned = true;
        existing.sync.status = "pending".to_string();
        existing.updated_at = "2026-12-10T00:50:00.000Z".to_string();

        let mut remote = test_note();
        remote.title = "クラウド旧タイトル".to_string();
        remote.folder_id = "personal".to_string();
        remote.pinned = false;
        remote.summary = "クラウド要約".to_string();
        remote.updated_at = "2026-12-10T01:00:00.000Z".to_string();

        let merged = merge_fetched_cloud_note(&existing, remote.clone());
        assert_eq!(merged.title, "リネーム後");
        assert_eq!(merged.folder_id, "meeting");
        assert!(merged.pinned);
        assert_eq!(merged.summary, "クラウド要約");

        let mut newer_synced = existing;
        newer_synced.sync.status = "synced".to_string();
        newer_synced.updated_at = "2026-12-10T02:00:00.000Z".to_string();
        let merged2 = merge_fetched_cloud_note(&newer_synced, remote);
        assert_eq!(merged2.title, "リネーム後");
    }

    #[test]
    fn apply_transcription_result_to_note_keeps_monotonic_updated_at() {
        let mut latest = test_note();
        latest.updated_at = "2026-12-10T02:00:00.000Z".to_string();
        let mut stale = latest.clone();
        stale.updated_at = "2026-12-10T01:00:00.000Z".to_string();
        stale.segments = vec![make_segment("s1", "hello")];

        apply_transcription_result_to_note(&mut latest, stale);
        assert_eq!(latest.updated_at, "2026-12-10T02:00:00.000Z");

        bump_monotonic_updated_at(&mut latest.updated_at, "2026-12-10T01:00:00.000Z");
        assert!(
            crate::sync::parse_rfc3339_millis(&latest.updated_at)
                > crate::sync::parse_rfc3339_millis("2026-12-10T02:00:00.000Z")
        );
    }

    #[test]
    fn apply_backup_snapshot_clears_tombstones_and_restores_defaults() {
        let mut data = empty_snapshot();
        data.deleted_notes.push(models::DeletedNoteRecord {
            note_id: "restored-1".to_string(),
            notion_page_id: None,
            deleted_at: "2026-12-10T00:00:00Z".to_string(),
            synced: false,
        });
        data.deleted_notes.push(models::DeletedNoteRecord {
            note_id: "still-deleted".to_string(),
            notion_page_id: None,
            deleted_at: "2026-12-10T00:00:00Z".to_string(),
            synced: false,
        });

        let mut backup = empty_snapshot();
        let mut restored = test_note();
        restored.id = "restored-1".to_string();
        backup.notes.push(restored);
        backup.folders.clear();
        backup.recipes.clear();

        apply_backup_snapshot(&mut data, backup);
        assert!(!data.deleted_notes.iter().any(|d| d.note_id == "restored-1"));
        assert!(data
            .deleted_notes
            .iter()
            .any(|d| d.note_id == "still-deleted"));
        assert!(!data.folders.is_empty());
        assert!(!data.recipes.is_empty());
    }

    #[test]
    fn note_critical_metadata_changed_tracks_metadata_and_ignores_body_edits() {
        let base = test_note();
        assert!(note_critical_metadata_changed(None, &base));
        assert!(!note_critical_metadata_changed(Some(&base), &base));

        let mut title = base.clone();
        title.title = "Renamed".to_string();
        assert!(note_critical_metadata_changed(Some(&base), &title));

        let mut folder = base.clone();
        folder.folder_id = "meeting".to_string();
        assert!(note_critical_metadata_changed(Some(&base), &folder));

        let mut pinned = base.clone();
        pinned.pinned = true;
        assert!(note_critical_metadata_changed(Some(&base), &pinned));

        let mut storage_mode = base.clone();
        storage_mode.storage_mode = "cloud_only".to_string();
        assert!(note_critical_metadata_changed(Some(&base), &storage_mode));

        let mut memo = base.clone();
        memo.manual_notes = "typing memo body".to_string();
        assert!(!note_critical_metadata_changed(Some(&base), &memo));

        let mut segments = base.clone();
        segments.segments.push(make_segment("s-1", "live transcript"));
        assert!(!note_critical_metadata_changed(Some(&base), &segments));
    }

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

    #[test]
    fn ensure_note_has_summarizable_content_rejects_empty_context() {
        let mut empty = test_note();
        empty.segments.clear();
        empty.manual_notes = "   \n\t ".to_string();
        assert_eq!(
            ensure_note_has_summarizable_content(&empty),
            Err("要約対象の文字起こしやメモがありません。".to_string())
        );

        let mut with_memo = empty.clone();
        with_memo.manual_notes = "会議メモ".to_string();
        assert!(ensure_note_has_summarizable_content(&with_memo).is_ok());

        let mut with_seg = empty;
        with_seg.segments.push(make_segment("s-1", "発話"));
        assert!(ensure_note_has_summarizable_content(&with_seg).is_ok());
    }

    #[test]
    fn merge_stale_persist_note_keeps_recent_metadata_edits_within_skew_window() {
        let mut existing = test_note();
        existing.title = "旧タイトル".to_string();
        existing.folder_id = "personal".to_string();
        existing.manual_notes = "旧メモ".to_string();
        existing.tags = vec!["old".to_string()];
        existing.segments = vec![make_segment("s1", "保持する発話")];
        existing.duration_sec = 1957;
        existing.updated_at = "2026-12-16T01:00:00.001Z".to_string();

        let mut incoming = existing.clone();
        incoming.title = "リネーム後".to_string();
        incoming.folder_id = "meeting".to_string();
        incoming.manual_notes = "追記メモ".to_string();
        incoming.tags = vec!["講義".to_string()];
        incoming.segments.clear();
        incoming.duration_sec = 0;
        // 1ms behind synthetic monotonic bump
        incoming.updated_at = "2026-12-16T01:00:00.000Z".to_string();

        merge_stale_persist_note(&existing, &mut incoming);
        assert_eq!(incoming.title, "リネーム後");
        assert_eq!(incoming.folder_id, "meeting");
        assert_eq!(incoming.manual_notes, "追記メモ");
        assert_eq!(incoming.tags, vec!["講義".to_string()]);
        assert_eq!(incoming.segments.len(), 1);
        assert_eq!(incoming.duration_sec, 1957);
        assert!(
            crate::sync::compare_timestamps(&incoming.updated_at, &existing.updated_at)
                == std::cmp::Ordering::Greater
        );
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

    #[test]
    fn set_secret_cmd_allowlist_permits_user_keys_and_blocks_internal_keys() {
        for key in ALLOWED_USER_SECRET_KEYS {
            assert!(
                validate_user_secret_key(key).is_ok(),
                "expected allowed key: {key}"
            );
        }
        assert_eq!(ALLOWED_USER_SECRET_KEYS.len(), 17);
        for blocked in [
            "",
            "__notelet_master_key__",
            "audio_encryption_key",
            "sync.tailscale.auth_token",
            "sync.d1.api_token",
            "sync_configured",
            "openai_api_key ",
            "unknown_key",
        ] {
            assert!(
                validate_user_secret_key(blocked).is_err(),
                "expected rejected key: {blocked:?}"
            );
        }
    }

    #[test]
    fn resolve_sync_conflict_supports_keep_local_use_remote_and_keep_both() {
        let dir = std::env::temp_dir().join(format!("notelet-resolve-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NOTELET_DATA_DIR", &dir);

        let make_note = |id: &str, title: &str, manual: &str| Note {
            id: id.to_string(),
            title: title.to_string(),
            created_at: "2026-12-17T01:00:00.000Z".to_string(),
            updated_at: "2026-12-17T01:00:00.000Z".to_string(),
            duration_sec: 10,
            folder_id: "personal".to_string(),
            tags: Vec::new(),
            participants: Vec::new(),
            manual_notes: manual.to_string(),
            segments: Vec::new(),
            summary: String::new(),
            decisions: Vec::new(),
            action_items: Vec::new(),
            follow_up_draft: String::new(),
            asr_model_id: String::new(),
            asr_provider_label: String::new(),
            language: "ja".to_string(),
            diarization_supported: false,
            sync: models::SyncState {
                status: "conflict".to_string(),
                remote_version: 5,
                local_rev: 2,
                ..Default::default()
            },
            audio_path: None,
            audio_encrypted: false,
            storage_mode: "local".to_string(),
            pinned: false,
            summary_history: Vec::new(),
            transcribe_pending: false,
            remote_recording: None,
            imported_notion_page_id: None,
        };

        let make_snap = |note: Note| AppDataSnapshot {
            notes: vec![note],
            folders: Vec::new(),
            dictionary: Vec::new(),
            recipes: Vec::new(),
            settings: AppSettings::default(),
            audit_logs: Vec::new(),
            chat_history: Vec::new(),
            popup_chat_sessions: Vec::new(),
            deleted_notes: Vec::new(),
        };

        let conflict = models::SyncConflictRecord {
            id: "note:n1".to_string(),
            entity_type: "note".to_string(),
            entity_id: "n1".to_string(),
            reason: "version_mismatch".to_string(),
            server_version: 5,
            local_payload: serde_json::to_string(&make_note("n1", "ローカル", "ローカル本文")).unwrap(),
            remote_payload: serde_json::to_string(&make_note("n1", "サーバー", "サーバー本文")).unwrap(),
            local_updated_at: "2026-12-17T01:00:00.000Z".to_string(),
            remote_updated_at: "2026-12-17T01:05:00.000Z".to_string(),
            created_at: "2026-12-17T01:06:00.000Z".to_string(),
        };

        // 1. keep_local
        let mut s_local = make_snap(make_note("n1", "ローカル", "ローカル本文"));
        apply_conflict_resolution(&mut s_local, &conflict, "keep_local").unwrap();
        assert_eq!(s_local.notes.len(), 1);
        assert_eq!(s_local.notes[0].title, "ローカル");
        assert_eq!(s_local.notes[0].manual_notes, "ローカル本文");
        assert_eq!(s_local.notes[0].sync.status, "pending");
        assert_eq!(s_local.notes[0].sync.remote_version, 5);
        assert_eq!(s_local.notes[0].sync.local_rev, 3);
        let ob = storage::get_outbox_entry("note", "n1").unwrap().unwrap();
        assert_eq!(ob.base_version, Some(5));

        // 2. use_remote
        let mut s_remote = make_snap(make_note("n1", "ローカル", "ローカル本文"));
        apply_conflict_resolution(&mut s_remote, &conflict, "use_remote").unwrap();
        assert_eq!(s_remote.notes.len(), 1);
        assert_eq!(s_remote.notes[0].title, "サーバー");
        assert_eq!(s_remote.notes[0].manual_notes, "サーバー本文");
        assert_eq!(s_remote.notes[0].sync.status, "synced");
        assert_eq!(s_remote.notes[0].sync.remote_version, 5);
        assert!(storage::get_outbox_entry("note", "n1").unwrap().is_none());

        // 3. keep_both
        let mut s_both = make_snap(make_note("n1", "ローカル", "ローカル本文"));
        apply_conflict_resolution(&mut s_both, &conflict, "keep_both").unwrap();
        assert_eq!(s_both.notes.len(), 2);
        let copy = s_both.notes.iter().find(|n| n.id != "n1").unwrap();
        let orig = s_both.notes.iter().find(|n| n.id == "n1").unwrap();
        assert_eq!(copy.title, "ローカル (競合コピー)");
        assert_eq!(copy.manual_notes, "ローカル本文");
        assert_eq!(copy.sync.status, "pending");
        assert_eq!(orig.title, "サーバー");
        assert_eq!(orig.manual_notes, "サーバー本文");
        assert_eq!(orig.sync.status, "synced");

        // 4. invalid strategy rejected
        assert!(apply_conflict_resolution(&mut s_both, &conflict, "invalid").is_err());

        storage::close_cached_db();
        std::env::remove_var("NOTELET_DATA_DIR");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
