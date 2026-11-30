pub mod android_audio;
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
pub mod updater;
pub mod whisper_server;

use audio::AudioManager;
use models::{
    AppDataSnapshot, AppSettings, AsrModelInfo, AudioCaptureCapabilities, AudioDeviceInfo,
    AudioSourceMode, CalendarEventMock, ChatAnswer, ChatHistoryItem, DictionaryEntry, Folder,
    IntegrationAdapterInfo, LiveAssistResult, Note, Recipe, RecordingStatus, StorageStats,
};
use notion::NotionTarget;
use std::sync::Mutex;
use tauri::{Emitter, Manager, State};
use tauri_plugin_clipboard_manager::ClipboardExt;
#[cfg(desktop)]
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

struct AppState {
    audio: Mutex<AudioManager>,
    data: Mutex<AppDataSnapshot>,
    recording_epoch: std::sync::atomic::AtomicU64,
    recording_notification: std::sync::Arc<recording_notification::RecordingNotificationController>,
    active_recording_note_id: Mutex<Option<String>>,
}

const RECORDING_HEARTBEAT_INTERVAL_SECS: u64 = 60;

fn local_device_name() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "Notelet".to_string())
}

fn ensure_settings_device_id(settings: &mut models::AppSettings) -> String {
    if settings
        .device_id
        .as_ref()
        .map(|s| s.trim().is_empty())
        .unwrap_or(true)
    {
        settings.device_id = Some(uuid::Uuid::new_v4().to_string());
    }
    settings.device_id.clone().unwrap_or_default()
}

fn resolve_peer_remote_recording(
    status: Option<&notion::NotionRecordingStatus>,
    local_device_id: &str,
) -> Option<models::NotionRemoteRecordingInfo> {
    let raw = status?;
    if !notion::recording_status_visible_to_peer(raw, local_device_id, chrono::Utc::now()) {
        return None;
    }
    Some(models::NotionRemoteRecordingInfo {
        device_id: raw.device_id.clone(),
        device_name: raw.device_name.clone(),
        heartbeat_at: raw.heartbeat_at.clone(),
    })
}

async fn write_recording_heartbeat_for_note(
    state: &AppState,
    note_id: &str,
) -> Result<(), String> {
    let (page_id, device_id, device_name) = {
        let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
        let device_id = ensure_settings_device_id(&mut data.settings);
        let note = data
            .notes
            .iter()
            .find(|n| n.id == note_id)
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        let page_id = note
            .notion_sync
            .page_id
            .clone()
            .ok_or_else(|| "Notion ページ ID がありません".to_string())?;
        (page_id, device_id, local_device_name())
    };
    let status = notion::NotionRecordingStatus {
        device_id,
        device_name,
        heartbeat_at: chrono::Utc::now().to_rfc3339(),
    };
    notion::patch_notion_recording_status(&page_id, Some(&status)).await
}

async fn clear_recording_heartbeat_for_note(
    state: &AppState,
    note_id: &str,
) -> Result<(), String> {
    let page_id = {
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
        let note = data
            .notes
            .iter()
            .find(|n| n.id == note_id)
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        note.notion_sync.page_id.clone()
    };
    let Some(page_id) = page_id else {
        return Ok(());
    };
    notion::patch_notion_recording_status(&page_id, None).await
}

fn spawn_recording_notion_heartbeat(app: tauri::AppHandle, note_id: String, epoch: u64) {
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

fn enforce_always_on_notion_viewer(settings: &mut AppSettings) {
    settings.notion_viewer_mode = true;
}

#[derive(serde::Serialize)]
struct DeviceIdentity {
    device_id: String,
    device_name: String,
}

#[tauri::command]
fn get_device_identity(state: State<AppState>) -> Result<DeviceIdentity, String> {
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    let device_id = ensure_settings_device_id(&mut data.settings);
    storage::save_snapshot(&data)?;
    Ok(DeviceIdentity {
        device_id,
        device_name: local_device_name(),
    })
}

#[tauri::command]
fn get_snapshot(state: State<AppState>) -> AppDataSnapshot {
    let mut snapshot = state.data.lock().unwrap_or_else(|e| e.into_inner()).clone();
    enforce_always_on_notion_viewer(&mut snapshot.settings);
    snapshot
}

#[tauri::command]
#[cfg_attr(not(desktop), allow(unused_variables))]
fn save_settings(
    app: tauri::AppHandle,
    state: State<AppState>,
    mut settings: AppSettings,
) -> Result<AppDataSnapshot, String> {
    enforce_always_on_notion_viewer(&mut settings);
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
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
    if settings.notion_target_type == "database" && !settings.notion_target_id.trim().is_empty() {
        let db_id = settings.notion_target_id.clone();
        tauri::async_runtime::spawn(async move {
            let _ = notion::ensure_database_schema(&db_id).await;
        });
    }
    Ok(state.data.lock().unwrap_or_else(|e| e.into_inner()).clone())
}

fn persist_note(state: &State<AppState>, mut note: Note) -> Result<Note, String> {
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    let id = note.id.clone();
    let encrypt = data.settings.encrypt_retained_audio;

    if let Some(ref p) = note.audio_path.clone() {
        let path_obj = std::path::Path::new(p);
        if p.contains("temp_recordings") && path_obj.exists() {
            if let Ok((retained_path, encrypted)) =
                storage::retain_audio_file(path_obj, &id, encrypt)
            {
                storage::remove_file_if_exists(p);
                note.audio_path = Some(retained_path);
                note.audio_encrypted = encrypted;
            }
        }
    } else if let Some(existing) = data.notes.iter().find(|n| n.id == id) {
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

    if let Some(existing) = data.notes.iter().find(|n| n.id == id) {
        if notion_synced_content_changed(existing, &note) {
            if note.notion_sync.status == "synced" {
                mark_notion_pending(&mut note);
            } else {
                clear_notion_retry(&mut note);
            }
        }
    }

    storage::upsert_note(&mut data, note);
    storage::append_audit(&mut data, "note_saved", &format!("note_id={id}"));
    storage::save_snapshot(&data)?;
    data.notes
        .iter()
        .find(|n| n.id == id)
        .cloned()
        .ok_or_else(|| "保存したノートが見つかりません".to_string())
}

#[tauri::command]
fn save_note(state: State<AppState>, note: Note) -> Result<AppDataSnapshot, String> {
    persist_note(&state, note)?;
    Ok(state.data.lock().unwrap_or_else(|e| e.into_inner()).clone())
}

/// タイトル・メモ等の高頻度保存用。全スナップショットを返さず更新ノートのみ返す。
#[tauri::command]
fn save_note_fast(state: State<AppState>, note: Note) -> Result<Note, String> {
    persist_note(&state, note)
}

#[tauri::command]
fn delete_note(state: State<AppState>, note_id: String) -> Result<AppDataSnapshot, String> {
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    let page_id_to_archive = data
        .notes
        .iter()
        .find(|n| n.id == note_id)
        .and_then(|n| n.notion_sync.page_id.clone());
    if storage::delete_note(&mut data, &note_id) {
        storage::append_audit(&mut data, "note_deleted", &format!("note_id={note_id}"));
        storage::save_snapshot(&data)?;
        if let Some(pid) = page_id_to_archive {
            tauri::async_runtime::spawn(async move {
                let _ = notion::archive_notion_page(&pid).await;
            });
        }
    }
    Ok(data.clone())
}

#[tauri::command]
fn save_dictionary_entry(
    state: State<AppState>,
    entry: DictionaryEntry,
) -> Result<AppDataSnapshot, String> {
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    storage::upsert_dictionary(&mut data, entry);
    storage::save_snapshot(&data)?;
    Ok(data.clone())
}

#[tauri::command]
fn delete_dictionary_entry(
    state: State<AppState>,
    entry_id: String,
) -> Result<AppDataSnapshot, String> {
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    data.dictionary.retain(|d| d.id != entry_id);
    storage::save_snapshot(&data)?;
    Ok(data.clone())
}

#[tauri::command]
fn save_recipe(state: State<AppState>, recipe: Recipe) -> Result<AppDataSnapshot, String> {
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = data.recipes.iter_mut().find(|r| r.id == recipe.id) {
        *existing = recipe;
    } else {
        data.recipes.push(recipe);
    }
    storage::save_snapshot(&data)?;
    Ok(data.clone())
}

#[tauri::command]
fn save_folder(state: State<AppState>, folder: Folder) -> Result<AppDataSnapshot, String> {
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    let clean = Folder {
        is_shared: false,
        ..folder
    };
    if let Some(existing) = data.folders.iter_mut().find(|f| f.id == clean.id) {
        *existing = clean;
    } else {
        data.folders.push(clean);
    }
    storage::save_snapshot(&data)?;
    Ok(data.clone())
}

#[tauri::command]
fn delete_folder(state: State<AppState>, folder_id: String) -> Result<AppDataSnapshot, String> {
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    if folder_id == "personal" {
        return Err("既定のスペースは削除できません。".to_string());
    }
    data.folders.retain(|f| f.id != folder_id);
    for note in data.notes.iter_mut() {
        if note.folder_id == folder_id {
            note.folder_id = "personal".to_string();
        }
    }
    storage::save_snapshot(&data)?;
    Ok(data.clone())
}

#[tauri::command]
fn clear_chat_history(state: State<AppState>) -> Result<AppDataSnapshot, String> {
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    data.chat_history.clear();
    storage::save_snapshot(&data)?;
    Ok(data.clone())
}

#[tauri::command]
fn delete_chat_history_items(
    state: State<AppState>,
    item_ids: Vec<String>,
) -> Result<AppDataSnapshot, String> {
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    data.chat_history.retain(|item| !item_ids.contains(&item.id));
    storage::save_snapshot(&data)?;
    Ok(data.clone())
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

fn merge_note_chat_sessions(
    existing: &mut Vec<models::PopupChatSession>,
    note_id: &str,
    incoming: Vec<models::PopupChatSession>,
) -> bool {
    if incoming.is_empty() {
        return false;
    }
    let scope_key = format!("note:{note_id}");
    let mut changed = false;
    for mut sess in incoming {
        if sess.messages.is_empty() {
            continue;
        }
        sess.scope_key = scope_key.clone();
        if let Some(pos) = existing.iter().position(|s| s.id == sess.id) {
            let cur = &existing[pos];
            let incoming_newer = sess.updated_at > cur.updated_at
                || (sess.updated_at == cur.updated_at && sess.messages.len() > cur.messages.len())
                || cur.messages.is_empty();
            if incoming_newer {
                existing[pos] = sess;
                changed = true;
            }
        } else {
            existing.push(sess);
            changed = true;
        }
    }
    if changed {
        existing.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.id.cmp(&b.id)));
        if existing.len() > 100 {
            existing.truncate(100);
        }
    }
    changed
}

const NOTION_RETRY_BASE_MS: i64 = 5_000;
const NOTION_RETRY_MAX_MS: i64 = 300_000;

fn notion_retry_delay_ms(retry_count: u32) -> i64 {
    let exponent = retry_count.saturating_sub(1).min(6);
    NOTION_RETRY_BASE_MS
        .saturating_mul(1i64 << exponent)
        .min(NOTION_RETRY_MAX_MS)
}

fn clear_notion_retry(note: &mut Note) {
    note.notion_sync.retry_count = 0;
    note.notion_sync.next_retry_at = None;
}

fn mark_notion_pending(note: &mut Note) {
    note.notion_sync.status = "not_synced".to_string();
    clear_notion_retry(note);
}

fn mark_notion_sync_failed(note: &mut Note, error: String) {
    let attempts = note.notion_sync.retry_count.saturating_add(1);
    let next_at = chrono::Utc::now()
        + chrono::Duration::milliseconds(notion_retry_delay_ms(attempts));
    note.notion_sync.status = "failed".to_string();
    note.notion_sync.last_error = Some(error);
    note.notion_sync.retry_count = attempts;
    note.notion_sync.next_retry_at = Some(next_at.to_rfc3339());
}

fn notion_retry_is_due(note: &Note) -> bool {
    let Some(ref next_at) = note.notion_sync.next_retry_at else {
        return true;
    };
    chrono::DateTime::parse_from_rfc3339(next_at)
        .map(|dt| dt <= chrono::Utc::now())
        .unwrap_or(true)
}

fn notion_synced_content_changed(existing: &Note, incoming: &Note) -> bool {
    // Notion に実際に書き出される内容だけを比較する。
    // タグ・参加者・ピン留めなどのメタデータ変更で不要な再同期を起こさない。
    existing.title != incoming.title
        || existing.created_at != incoming.created_at
        || existing.folder_id != incoming.folder_id
        || existing.manual_notes != incoming.manual_notes
        || existing.segments != incoming.segments
        || existing.summary != incoming.summary
}

fn notion_pull_reference_timestamp(note: &Note) -> String {
    if note.notion_sync.status == "synced" {
        if let Some(ref synced_at) = note.notion_sync.last_synced_at {
            let synced_ms = parse_rfc3339_millis(synced_at);
            if synced_ms > 0 && synced_ms >= parse_rfc3339_millis(&note.updated_at) {
                return synced_at.clone();
            }
        }
    }
    note.updated_at.clone()
}

fn notion_push_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    &LOCK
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
    let now = chrono::Utc::now().to_rfc3339();
    for nid in &dirty_note_ids {
        if let Some(note) = data.notes.iter_mut().find(|n| n.id == *nid) {
            if note.notion_sync.status == "synced" {
                mark_notion_pending(note);
            } else {
                // 新しいチャット内容はバックオフ待ちを解除してよい。
                clear_notion_retry(note);
            }
            note.updated_at = now.clone();
        }
    }
    data.popup_chat_sessions = next_sessions;
    dirty_note_ids
}

#[tauri::command]
fn save_popup_chat_sessions(
    state: State<AppState>,
    sessions: Vec<models::PopupChatSession>,
) -> Result<AppDataSnapshot, String> {
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    apply_popup_chat_sessions_update(&mut data, sessions);
    storage::save_snapshot(&data)?;
    Ok(data.clone())
}

#[tauri::command]
fn list_audio_devices() -> Vec<AudioDeviceInfo> {
    AudioManager::list_devices()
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

#[tauri::command]
async fn start_recording(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    source_mode: AudioSourceMode,
    device_id: Option<String>,
    note_id: Option<String>,
) -> Result<RecordingStatus, String> {
    let settings = {
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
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
            )
        };
        match res {
            Ok(st) => st,
            Err(err) => {
                android_audio::unregister_sink();
                android_audio::stop_system_audio_capture(false);
                return Err(err);
            }
        }
    };
    #[cfg(not(target_os = "android"))]
    let status = {
        let mut audio = state.audio.lock().unwrap_or_else(|e| e.into_inner());
        audio.start(
            source_mode,
            device_id,
            settings.mic_gain,
            settings.system_gain,
        )?
    };
    state.recording_notification.on_recording_started(
        &settings.ui_language,
        settings.show_transcript_on_lock_screen,
    );

    let epoch = state
        .recording_epoch
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        + 1;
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
                break;
            }
        }
    });

    if let Some(notify_win) = app.get_webview_window("meeting-notify") {
        let _ = notify_win.hide();
    }

    if let Some(win) = app.get_webview_window(overlay::OVERLAY_WINDOW_LABEL) {
        let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
        let _ = overlay::show_overlay_window(&app, &win, &mut data.settings);
    }

    if let Some(note_id) = note_id.filter(|s| !s.trim().is_empty()) {
        {
            let mut active = state
                .active_recording_note_id
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *active = Some(note_id.clone());
        }
        spawn_recording_notion_heartbeat(app.clone(), note_id, epoch);
    }

    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        // Pre-warm OpenWhispr-style persistent whisper-server immediately when recording starts
        #[cfg(desktop)]
        {
            let st_ref = app_handle.state::<AppState>();
            let initial_settings = {
                let data = st_ref.data.lock().unwrap_or_else(|e| e.into_inner());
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

        tauri::async_runtime::spawn(async move {
            let mut error_reported = false;
            let mut backoff_secs = 0u64;
            loop {
                worker_notify.notified().await;
                if worker_stop.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                loop {
                    let stepfun_mode = {
                        let st = worker_app.state::<AppState>();
                        let data = st.data.lock().unwrap_or_else(|e| e.into_inner());
                        data.settings.active_asr_provider == models::AsrProviderKind::CloudStepFun
                    };

                    let job = if stepfun_mode {
                        if let Some(j) = worker_job.lock().unwrap_or_else(|e| e.into_inner()).take()
                        {
                            worker_stepfun
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push_bounded(asr::PendingLiveChunk {
                                    chunk_path: j.chunk_path,
                                    elapsed_ms: j.elapsed_ms,
                                    chunk_span_ms: j.chunk_span_ms,
                                });
                        }
                        worker_stepfun
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .pop_front()
                            .map(|pending| {
                                let st = worker_app.state::<AppState>();
                                let (settings, dictionary) = {
                                    let data = st.data.lock().unwrap_or_else(|e| e.into_inner());
                                    (data.settings.clone(), data.dictionary.clone())
                                };
                                LiveChunkJob {
                                    chunk_path: pending.chunk_path,
                                    elapsed_ms: pending.elapsed_ms,
                                    chunk_span_ms: pending.chunk_span_ms,
                                    settings,
                                    dictionary,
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
                                st_ref.recording_notification.on_transcript_segment(&text);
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
                            if is_stepfun && is_transient {
                                worker_stepfun
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .requeue_front(asr::PendingLiveChunk {
                                        chunk_path: job.chunk_path,
                                        elapsed_ms: job.elapsed_ms,
                                        chunk_span_ms: job.chunk_span_ms,
                                    });
                                backoff_secs = if backoff_secs == 0 {
                                    2
                                } else {
                                    (backoff_secs * 2).min(30)
                                };
                                let jitter = rand::random::<u64>() % (backoff_secs / 2 + 1);
                                tokio::time::sleep(std::time::Duration::from_secs(
                                    backoff_secs + jitter,
                                ))
                                .await;
                                continue;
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
                let data = st_ref.data.lock().unwrap_or_else(|e| e.into_inner());
                (data.settings.clone(), data.dictionary.clone())
            };
            let is_cloud_provider = matches!(
                settings.active_asr_provider,
                models::AsrProviderKind::CloudOpenAi
                    | models::AsrProviderKind::CloudDeepgram
                    | models::AsrProviderKind::CloudGroq
                    | models::AsrProviderKind::CloudStepFun
                    | models::AsrProviderKind::CloudGoogleStt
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
                if is_stepfun {
                    stepfun_pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push_bounded(asr::PendingLiveChunk {
                            chunk_path,
                            elapsed_ms,
                            chunk_span_ms,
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

    Ok(status)
}

#[tauri::command]
fn pause_recording(state: State<AppState>) -> RecordingStatus {
    let status = state.audio.lock().unwrap_or_else(|e| e.into_inner()).pause();
    state.recording_notification.on_paused_changed(true);
    status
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
                let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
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
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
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
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    overlay::resize_overlay_window(&app, &win, &mut data.settings, width, height)
}

#[tauri::command]
fn stop_recording(app: tauri::AppHandle, state: State<AppState>) -> RecordingStatus {
    let status = state.audio.lock().unwrap_or_else(|e| e.into_inner()).stop();
    state.recording_notification.on_recording_stopped();
    let note_id = state
        .active_recording_note_id
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(note_id) = note_id {
        let app_handle = app.clone();
        tauri::async_runtime::spawn(async move {
            let st = app_handle.state::<AppState>();
            let _ = clear_recording_heartbeat_for_note(st.inner(), &note_id).await;
        });
    }
    if let Some(win) = app.get_webview_window(overlay::OVERLAY_WINDOW_LABEL) {
        let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
        if overlay::save_overlay_position_from_window(&app, &win, &mut data.settings) {
            let _ = storage::save_snapshot(&data);
        }
        drop(data);
        let _ = win.hide();
    }
    status
}

#[tauri::command]
fn read_note_audio(state: State<AppState>, note_id: String) -> Result<String, String> {
    let (audio_path, encrypted) = {
        let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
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
fn get_recording_status(state: State<AppState>) -> RecordingStatus {
    state.audio.lock().unwrap_or_else(|e| e.into_inner()).status()
}

#[tauri::command]
fn list_asr_models(state: State<AppState>) -> Vec<AsrModelInfo> {
    let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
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
    let settings = state.data.lock().unwrap_or_else(|e| e.into_inner()).settings.clone();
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
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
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
                    created_at: chrono::Utc::now().to_rfc3339(),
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
        note.updated_at = chrono::Utc::now().to_rfc3339();
    }
}

fn apply_follow_up_draft(note: &mut Note, snapshot: &Note, draft: String) {
    if note.follow_up_draft == snapshot.follow_up_draft {
        note.follow_up_draft = draft;
        note.updated_at = chrono::Utc::now().to_rfc3339();
    }
}

fn note_changed_since_snapshot(latest: &Note, snapshot: &Note) -> bool {
    latest.updated_at != snapshot.updated_at
        || latest.title != snapshot.title
        || latest.folder_id != snapshot.folder_id
        || latest.audio_path != snapshot.audio_path
        || latest.audio_encrypted != snapshot.audio_encrypted
        || latest.segments != snapshot.segments
        || latest.summary != snapshot.summary
        || latest.manual_notes != snapshot.manual_notes
        || latest.decisions != snapshot.decisions
        || latest.action_items != snapshot.action_items
        || latest.follow_up_draft != snapshot.follow_up_draft
}

fn apply_notion_content(
    latest: &mut Note,
    snapshot: &Note,
    content: notion::FetchedNotionPage,
) {
    let notion::FetchedNotionPage {
        title,
        summary,
        manual_notes,
        segments,
        updated_at,
        ..
    } = content;
    let content_unchanged = latest.title == snapshot.title
        && latest.summary == snapshot.summary
        && latest.manual_notes == snapshot.manual_notes
        && latest.segments == snapshot.segments;
    if latest.title == snapshot.title {
        latest.title = title;
    }
    if latest.summary == snapshot.summary {
        latest.summary = summary;
    }
    if latest.manual_notes == snapshot.manual_notes {
        latest.manual_notes = manual_notes;
    }
    if latest.segments == snapshot.segments {
        latest.segments = segments;
    }
    if content_unchanged && latest.updated_at == snapshot.updated_at {
        latest.updated_at = updated_at;
    }
}

#[tauri::command]
async fn transcribe_recording(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    wav_path: String,
    note_id: String,
    append: Option<bool>,
) -> Result<Note, String> {
    let (settings, dictionary, existing_note) = {
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
        let note = data.notes.iter().find(|n| n.id == note_id).cloned();
        (data.settings.clone(), data.dictionary.clone(), note)
    };

    let mut note = existing_note.ok_or_else(|| "対象ノートが見つかりません".to_string())?;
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

    if wav_path.trim().is_empty() || !raw_path.exists() {
        if let Some(ref ap) = note.audio_path {
            let ap_path = std::path::Path::new(ap);
            if ap_path.exists() {
                if let Ok(bytes) = storage::read_retained_audio_bytes(ap, note.audio_encrypted) {
                    let temp_dir = storage::app_data_dir().join("temp_recordings");
                    let _ = std::fs::create_dir_all(&temp_dir);
                    let dec_path = temp_dir.join(format!("dec_{}.wav", uuid::Uuid::new_v4()));
                    if std::fs::write(&dec_path, &bytes).is_ok() {
                        raw_path = dec_path.clone();
                        used_retained_copy = true;
                        cleanup_decrypted = Some(dec_path);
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
    let (path, detected_dur_sec) = storage::normalize_media_to_16k_wav(&raw_path);
    if detected_dur_sec == 0 {
        if let Some(ref dec) = cleanup_decrypted {
            let _ = std::fs::remove_file(dec);
        }
        if used_retained_copy && path != raw_path {
            let _ = std::fs::remove_file(&path);
        }
        return Err("音声データが含まれていません。ファイルが破損していないか確認してください。".to_string());
    }
    let trimmed_vad_path = if settings.silence_skip_enabled {
        asr::trim_long_silence_wav(&path)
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
    let transcribe_res = asr::transcribe_wav_with_progress(
        transcribe_input,
        &settings,
        &dictionary,
        Some((&app, &note.id)),
    )
    .await;
    if let Some(ref tv) = trimmed_vad_path {
        let _ = std::fs::remove_file(tv);
    }

    let (mut segments, diarization_supported, model_name) = match transcribe_res {
        Ok(ok) => ok,
        Err(err) => {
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
                if let Ok((retained_path, encrypted)) =
                    storage::retain_audio_file(&retain_source, &note.id, settings.encrypt_retained_audio)
                {
                    let _ = std::fs::remove_file(&path);
                    if retain_source != path {
                        let _ = std::fs::remove_file(&retain_source);
                    }
                    storage::remove_file_if_exists(&wav_path);
                    note.audio_path = Some(retained_path);
                    note.audio_encrypted = encrypted;
                    note.updated_at = chrono::Utc::now().to_rfc3339();
                    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
                    storage::upsert_note(&mut data, note);
                    let _ = storage::save_snapshot(&data);
                }
            }
            return Err(err);
        }
    };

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

    if note.duration_sec == 0 && detected_dur_sec > 0 {
        note.duration_sec = detected_dur_sec;
    } else if note.duration_sec == 0 {
        if let Some(last) = segments.last() {
            note.duration_sec = (last.end_ms / 1000).max(1);
        }
    }
    note.segments = segments;
    note.asr_model_id = settings.active_asr_model_id.clone();
    note.asr_provider_label = model_name;
    note.updated_at = chrono::Utc::now().to_rfc3339();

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
        if let Ok((retained_path, encrypted)) =
            storage::retain_audio_file(&retain_source, &note.id, settings.encrypt_retained_audio)
        {
            let _ = std::fs::remove_file(&path);
            if retain_source != path {
                let _ = std::fs::remove_file(&retain_source);
            }
            storage::remove_file_if_exists(&wav_path);
            note.audio_path = Some(retained_path);
            note.audio_encrypted = encrypted;
        }
    }

    if settings.delete_audio_after_transcribe {
        if let Some(ref p) = note.audio_path {
            storage::remove_file_if_exists(p);
        }
        note.audio_path = None;
        note.audio_encrypted = false;
    }

    let _ = app.emit(
        "asr-transcribe-progress",
        serde_json::json!({
            "note_id": note.id,
            "progress": 100,
            "label": "完了"
        }),
    );

    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    let final_note = if let Some(latest) = data.notes.iter_mut().find(|n| n.id == note.id) {
        latest.segments = note.segments;
        latest.audio_path = note.audio_path;
        latest.audio_encrypted = note.audio_encrypted;
        if latest.duration_sec == 0 && note.duration_sec > 0 {
            latest.duration_sec = note.duration_sec;
        }
        latest.diarization_supported = note.diarization_supported;
        latest.asr_model_id = note.asr_model_id;
        latest.asr_provider_label = note.asr_provider_label;
        latest.updated_at = note.updated_at;
        latest.clone()
    } else {
        storage::upsert_note(&mut data, note.clone());
        note
    };
    storage::append_audit(&mut data, "transcribed", &format!("note_id={}", final_note.id));
    storage::save_snapshot(&data)?;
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
    transcribe_recording(app, state, path_str, note_id, Some(false)).await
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
    transcribe_recording(app, state, path_str, note_id, Some(false)).await
}

#[tauri::command]
async fn summarize_note_cmd(
    state: State<'_, AppState>,
    note_id: String,
    template_id: Option<String>,
) -> Result<Note, String> {
    let (settings, mut note) = {
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
        let n = data
            .notes
            .iter()
            .find(|x| x.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        (data.settings.clone(), n)
    };
    if note.storage_mode == "notion_only" && note.notion_sync.page_id.is_some() {
        hydrate_notion_only_body_before_push(&mut note)
            .await
            .map_err(|e| format!("Notion からノート本文を読み込めませんでした: {e}"))?;
    }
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

    let note = {
        let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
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
            if latest.notion_sync.status == "synced" {
                mark_notion_pending(latest);
            } else {
                clear_notion_retry(latest);
            }
            latest.clone()
        };
        if let Some(ref tid) = template_id {
            if !tid.trim().is_empty() {
                data.settings.active_template_id = tid.clone();
            }
        }
        storage::save_snapshot(&data)?;
        note
    };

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

    Ok(note)
}

#[tauri::command]
async fn live_assist_cmd(
    state: State<'_, AppState>,
    note_id: String,
    live_segments: Option<Vec<models::TranscriptSegment>>,
) -> Result<LiveAssistResult, String> {
    let (settings, note) = {
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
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
async fn draft_followup_cmd(state: State<'_, AppState>, note_id: String) -> Result<Note, String> {
    let (settings, note) = {
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
        let n = data
            .notes
            .iter()
            .find(|x| x.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        (data.settings.clone(), n)
    };
    let draft = llm::draft_followup_email(&settings, &note).await?;
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    let latest = data
        .notes
        .iter_mut()
        .find(|n| n.id == note_id)
        .ok_or_else(|| "ノートが見つかりません".to_string())?;
    apply_follow_up_draft(latest, &note, draft);
    let note = latest.clone();
    storage::save_snapshot(&data)?;
    Ok(note)
}

#[tauri::command]
async fn run_recipe_cmd(
    state: State<'_, AppState>,
    note_id: String,
    recipe_prompt: String,
) -> Result<String, String> {
    let (settings, note) = {
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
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

#[tauri::command]
async fn chat_notes_cmd(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    note_ids: Vec<String>,
    question: String,
    space_id: Option<String>,
) -> Result<ChatAnswer, String> {
    let (settings, mut notes, folders) = {
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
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
    // クラウド保存のみ（notion_only）のノートはローカル本文が空のため、チャット前に Notion から本文を補完する。
    if notes.len() == 1 {
        if notes[0].storage_mode == "notion_only" && notes[0].notion_sync.page_id.is_some() {
            hydrate_notion_only_body_before_push(&mut notes[0])
                .await
                .map_err(|e| format!("Notion からノート本文を読み込めませんでした: {e}"))?;
        }
    } else if notion::is_connected() {
        let mut hydrated_count = 0usize;
        for note in notes.iter_mut() {
            if hydrated_count >= 5 {
                break;
            }
            if note.storage_mode == "notion_only"
                && note.notion_sync.page_id.is_some()
                && note.summary.is_empty()
                && note.manual_notes.is_empty()
                && note.segments.is_empty()
            {
                let _ = hydrate_notion_only_body_before_push(note).await;
                hydrated_count += 1;
            }
        }
    }
    let default_note_id = notes.first().map(|n| n.id.clone());
    let (mut ans, specs) = llm::chat_with_notes_and_actions(&settings, &notes, &folders, &question).await?;
    // Emit progressive streaming chunks so chat views render smoothly in real time
    let chars: Vec<char> = ans.answer.chars().collect();
    let step = (chars.len() / 16).max(6);
    let mut pos = 0;
    while pos < chars.len() {
        pos = (pos + step).min(chars.len());
        let partial: String = chars[..pos].iter().collect();
        let _ = app.emit("chat-stream-chunk", &partial);
        tokio::time::sleep(std::time::Duration::from_millis(12)).await;
    }
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    if !specs.is_empty() {
        // 破壊的・上書き操作は自動実行せず、承認待ちの提案として返す。
        ans.proposed_actions =
            chat_actions::propose_chat_actions(&data, &specs, default_note_id.as_deref());
    }
    data.chat_history.insert(
        0,
        ChatHistoryItem {
            id: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            space_id,
            question,
            answer: ans.answer.clone(),
            citations: ans.citations.clone(),
            actions: ans.actions.clone(),
            thinking: ans.thinking.clone(),
        },
    );
    if data.chat_history.len() > 200 {
        data.chat_history.truncate(200);
    }
    let _ = storage::save_snapshot(&data);
    Ok(ans)
}

/// ユーザーが承認した提案アクションのみを実行する。
#[tauri::command]
fn apply_chat_action_proposals_cmd(
    state: State<AppState>,
    proposals: Vec<models::ChatActionProposal>,
) -> Result<serde_json::Value, String> {
    if proposals.len() > 20 {
        return Err("一度に承認できる操作は 20 件までです。".to_string());
    }
    let mut specs = Vec::with_capacity(proposals.len());
    for proposal in proposals {
        let spec: llm::ChatActionSpec = serde_json::from_value(proposal.spec)
            .map_err(|_| "不正な操作データです。".to_string())?;
        specs.push(spec);
    }
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    let results = chat_actions::apply_chat_actions(&mut data, &specs, None);
    storage::save_snapshot(&data)?;
    Ok(serde_json::json!({
        "snapshot": data.clone(),
        "results": results,
    }))
}

#[tauri::command]
fn set_secret_cmd(key: String, value: String) -> Result<(), String> {
    secrets::set_secret(&key, &value)
}

#[tauri::command]
fn get_secret_status_cmd() -> serde_json::Value {
    serde_json::json!({
        "openai_api_key": secrets::has_secret("openai_api_key") || secrets::has_secret("llm_openai_api_key"),
        "deepgram_api_key": secrets::has_secret("deepgram_api_key"),
        "groq_api_key": secrets::has_secret("groq_api_key"),
        "stepfun_api_key": secrets::has_secret("stepfun_api_key"),
        "google_stt_api_key": secrets::has_secret("google_stt_api_key"),
        "llm_openai_api_key": secrets::has_secret("llm_openai_api_key"),
        "llm_openai_compatible_api_key": secrets::has_secret("llm_openai_compatible_api_key"),
        "llm_anthropic_api_key": secrets::has_secret("llm_anthropic_api_key"),
        "llm_gemini_api_key": secrets::has_secret("llm_gemini_api_key"),
        "notion_access_token": notion::is_connected(),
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
fn notion_oauth_url(client_id: String, redirect_uri: String) -> String {
    notion::build_oauth_authorize_url(&client_id, &redirect_uri)
}

#[tauri::command]
async fn notion_exchange_code(
    client_id: String,
    client_secret: String,
    code: String,
    redirect_uri: String,
) -> Result<String, String> {
    notion::exchange_oauth_code(&client_id, &client_secret, &code, &redirect_uri).await
}

#[tauri::command]
async fn notion_search_targets(query: String) -> Result<Vec<NotionTarget>, String> {
    notion::search_targets(&query).await
}

fn strip_local_note_body(note: &mut Note) {
    if let Some(ref p) = note.audio_path {
        let _ = std::fs::remove_file(p);
    }
    note.audio_path = None;
    note.audio_encrypted = false;
    note.segments.clear();
    note.summary.clear();
    note.manual_notes.clear();
    note.decisions.clear();
    note.action_items.clear();
    note.follow_up_draft.clear();
    note.storage_mode = "notion_only".to_string();
}

async fn hydrate_notion_only_body_before_push(note: &mut Note) -> Result<(), String> {
    if note.storage_mode != "notion_only" {
        return Ok(());
    }
    if !note.summary.is_empty() || !note.manual_notes.is_empty() || !note.segments.is_empty() {
        return Ok(());
    }
    let Some(ref page_id) = note.notion_sync.page_id else {
        return Ok(());
    };
    // 本文の取得に失敗したまま空の本文を書き込むと、Notion 側の内容を消してしまう。
    let page = notion::fetch_notion_page_for_viewer(page_id).await?;
    if note.title.trim().is_empty() && !page.title.trim().is_empty() {
        note.title = page.title;
    }
    note.summary = page.summary;
    note.manual_notes = page.manual_notes;
    note.segments = page.segments;
    Ok(())
}

async fn push_note_to_notion_locked(state: &AppState, note_id: &str) -> Result<Note, String> {
    let (settings, mut note, folder_name, chat_sessions) = {
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
        let n = data
            .notes
            .iter()
            .find(|x| x.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        let fname = data
            .folders
            .iter()
            .find(|f| f.id == n.folder_id)
            .map(|f| f.name.clone())
            .unwrap_or_else(|| "一般".to_string());
        let chats = note_chat_sessions_for(&data.popup_chat_sessions, &n.id);
        (data.settings.clone(), n, fname, chats)
    };

    // 前回成功時から変更が無ければ、Notion への通信を一切行わない。
    if note.notion_sync.status == "synced"
        && note.notion_sync.page_id.is_some()
        && note.notion_sync.last_synced_fingerprint.is_some()
    {
        return Ok(note);
    }

    if let Err(err) = hydrate_notion_only_body_before_push(&mut note).await {
        let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(latest) = data.notes.iter_mut().find(|n| n.id == note.id) {
            mark_notion_sync_failed(latest, err.clone());
        }
        let _ = storage::save_snapshot(&data);
        return Err(err);
    }

    let fingerprint = notion::note_sync_fingerprint(&note, &folder_name, &chat_sessions);
    if notion::note_content_matches_last_sync(&note, &folder_name, &chat_sessions) {
        // 状態だけが not_synced / failed に戻っている場合は、再送せず状態を揃える。
        let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
        let result_note = if let Some(latest) = data.notes.iter_mut().find(|n| n.id == note.id) {
            latest.notion_sync.status = "synced".to_string();
            latest.notion_sync.last_error = None;
            clear_notion_retry(latest);
            latest.clone()
        } else {
            note.notion_sync.status = "synced".to_string();
            note.notion_sync.last_error = None;
            clear_notion_retry(&mut note);
            storage::upsert_note(&mut data, note.clone());
            note
        };
        storage::save_snapshot(&data)?;
        return Ok(result_note);
    }

    match notion::save_note_to_notion(&note, &folder_name, &chat_sessions, &settings).await {
        Ok((page_id, page_url, synced_at)) => {
            let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
            let result_note = if let Some(latest) = data.notes.iter_mut().find(|n| n.id == note.id) {
                let locally_edited_during_sync = latest.updated_at != note.updated_at
                    || latest.title != note.title
                    || latest.folder_id != note.folder_id;
                latest.notion_sync.page_id = Some(page_id);
                latest.notion_sync.page_url = Some(page_url);
                latest.notion_sync.database_id = Some(settings.notion_target_id.clone());
                latest.notion_sync.last_synced_at = Some(synced_at);
                latest.notion_sync.last_error = None;
                latest.notion_sync.last_synced_fingerprint = Some(fingerprint);
                if locally_edited_during_sync {
                    // 同期中にローカル編集された内容は未同期のまま残す。
                    mark_notion_pending(latest);
                } else {
                    latest.notion_sync.status = "synced".to_string();
                    clear_notion_retry(latest);
                    strip_local_note_body(latest);
                }
                latest.clone()
            } else {
                note.notion_sync.page_id = Some(page_id);
                note.notion_sync.page_url = Some(page_url);
                note.notion_sync.database_id = Some(settings.notion_target_id.clone());
                note.notion_sync.last_synced_at = Some(synced_at);
                note.notion_sync.status = "synced".to_string();
                note.notion_sync.last_error = None;
                note.notion_sync.last_synced_fingerprint = Some(fingerprint);
                clear_notion_retry(&mut note);
                strip_local_note_body(&mut note);
                storage::upsert_note(&mut data, note.clone());
                note
            };
            storage::append_audit(&mut data, "notion_synced", &format!("note_id={}", result_note.id));
            storage::save_snapshot(&data)?;
            Ok(result_note)
        }
        Err(err) => {
            let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(latest) = data.notes.iter_mut().find(|n| n.id == note.id) {
                mark_notion_sync_failed(latest, err.clone());
            } else {
                mark_notion_sync_failed(&mut note, err.clone());
                storage::upsert_note(&mut data, note);
            }
            let _ = storage::save_snapshot(&data);
            Err(err)
        }
    }
}

async fn push_note_to_notion(state: &AppState, note_id: &str) -> Result<Note, String> {
    // 同じノート（および他のノート）への Notion 書き込みを直列化し、
    // 新規ページの二重作成やブロック更新の競合を防ぐ。
    let _guard = notion_push_lock().lock().await;
    push_note_to_notion_locked(state, note_id).await
}

#[tauri::command]
async fn notion_save_note(state: State<'_, AppState>, note_id: String) -> Result<Note, String> {
    push_note_to_notion(state.inner(), &note_id).await
}

#[tauri::command]
async fn fetch_notion_note_content(
    state: State<'_, AppState>,
    note_id: String,
) -> Result<Note, String> {
    let mut note = {
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
        data.notes
            .iter()
            .find(|n| n.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?
    };
    let page_id = note
        .notion_sync
        .page_id
        .clone()
        .ok_or_else(|| "このノートはまだ Notion に保存されていません".to_string())?;
    let page = notion::fetch_notion_page_for_viewer(&page_id).await?;
    if !page.chat_sessions.is_empty() {
        let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
        if merge_note_chat_sessions(&mut data.popup_chat_sessions, &note.id, page.chat_sessions) {
            let _ = storage::save_snapshot(&data);
        }
    }
    note.title = page.title;
    note.summary = page.summary;
    note.manual_notes = page.manual_notes;
    note.segments = page.segments;
    note.updated_at = page.updated_at;
    Ok(note)
}

#[tauri::command]
async fn set_note_storage_mode(
    state: State<'_, AppState>,
    note_id: String,
    notion_only: bool,
) -> Result<Note, String> {
    let (settings, note, folder_name, chat_sessions) = {
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
        let n = data
            .notes
            .iter()
            .find(|x| x.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        let fname = data
            .folders
            .iter()
            .find(|f| f.id == n.folder_id)
            .map(|f| f.name.clone())
            .unwrap_or_else(|| "一般".to_string());
        let chats = note_chat_sessions_for(&data.popup_chat_sessions, &n.id);
        (data.settings.clone(), n, fname, chats)
    };

    let _notion_guard = notion_push_lock().lock().await;
    let notion_fingerprint = notion::note_sync_fingerprint(&note, &folder_name, &chat_sessions);
    let notion_sync_update = if notion_only {
        if note.notion_sync.page_id.is_none() || note.notion_sync.status != "synced" {
            let (page_id, page_url, synced_at) =
                notion::save_note_to_notion(&note, &folder_name, &chat_sessions, &settings).await?;
            Some((page_id, page_url, synced_at))
        } else {
            None
        }
    } else {
        None
    };
    let notion_content = if !notion_only {
        if let Some(ref page_id) = note.notion_sync.page_id {
            Some(notion::fetch_notion_page_for_viewer(page_id).await?)
        } else {
            None
        }
    } else {
        None
    };

    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    let latest = data
        .notes
        .iter_mut()
        .find(|n| n.id == note_id)
        .ok_or_else(|| "ノートが見つかりません".to_string())?;
    let locally_edited = note_changed_since_snapshot(latest, &note);
    if let Some((page_id, page_url, synced_at)) = notion_sync_update {
        latest.notion_sync.page_id = Some(page_id);
        latest.notion_sync.page_url = Some(page_url);
        latest.notion_sync.database_id = Some(settings.notion_target_id.clone());
        latest.notion_sync.last_synced_at = Some(synced_at);
        latest.notion_sync.status = if locally_edited {
            "not_synced".to_string()
        } else {
            "synced".to_string()
        };
        latest.notion_sync.last_error = None;
        latest.notion_sync.last_synced_fingerprint = Some(notion_fingerprint);
        clear_notion_retry(latest);
    }
    if notion_only {
        if locally_edited {
            latest.notion_sync.status = "not_synced".to_string();
            storage::save_snapshot(&data)?;
            return Err(
                "ノートが処理中に変更されました。変更内容を保持するため、もう一度お試しください。"
                    .to_string(),
            );
        }
        strip_local_note_body(latest);
    } else {
        if let Some(content) = notion_content {
            apply_notion_content(latest, &note, content);
        }
        latest.storage_mode = "local".to_string();
    }
    let note = latest.clone();
    storage::save_snapshot(&data)?;
    Ok(note)
}

#[tauri::command]
async fn purge_synced_local_notes(state: State<'_, AppState>) -> Result<AppDataSnapshot, String> {
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    for n in &mut data.notes {
        if n.notion_sync.status == "synced" && n.notion_sync.page_id.is_some() {
            strip_local_note_body(n);
        }
    }
    storage::append_audit(&mut data, "purge_synced_local_notes", "converted synced notes to notion_only");
    storage::save_snapshot(&data)?;
    Ok(data.clone())
}

fn parse_rfc3339_millis(s: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(0)
}

#[tauri::command]
async fn notion_pull_notes(state: State<'_, AppState>) -> Result<AppDataSnapshot, String> {
    let (settings, known_timestamps, known_fingerprints, local_device_id) = {
        let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
        let local_device_id = ensure_settings_device_id(&mut data.settings);
        let mut timestamps = std::collections::HashMap::new();
        let mut fingerprints = std::collections::HashMap::new();
        for n in &data.notes {
            if let Some(ref pid) = n.notion_sync.page_id {
                timestamps.insert(pid.clone(), notion_pull_reference_timestamp(n));
                if let Some(ref fp) = n.notion_sync.last_synced_fingerprint {
                    fingerprints.insert(pid.clone(), fp.clone());
                }
            }
        }
        (data.settings.clone(), timestamps, fingerprints, local_device_id)
    };
    let pulled = notion::pull_notes_from_notion(&settings, &known_timestamps, &known_fingerprints).await?;

    let mut pulled_page_ids = std::collections::HashSet::new();
    for item in &pulled {
        if let Some(pid) = &item.note.notion_sync.page_id {
            pulled_page_ids.insert(pid.clone());
        }
    }

    // Check if any locally synced notes missing from query results were archived/deleted in Notion
    let missing_synced: Vec<(String, String, String)> = {
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
        data.notes
            .iter()
            .filter_map(|n| {
                let pid = n.notion_sync.page_id.as_ref()?;
                let db_matches = n.notion_sync.database_id.as_deref() == Some(settings.notion_target_id.as_str());
                if db_matches && n.notion_sync.status == "synced" && !pulled_page_ids.contains(pid) {
                    Some((n.id.clone(), pid.clone(), notion_pull_reference_timestamp(n)))
                } else {
                    None
                }
            })
            .collect()
    };

    let mut notion_deleted_note_ids = Vec::new();
    for (nid, pid, local_updated) in missing_synced {
        if let Ok(Some((archived, notion_edited))) = notion::fetch_page_archive_status(&pid).await {
            if archived && parse_rfc3339_millis(&notion_edited) > parse_rfc3339_millis(&local_updated) {
                notion_deleted_note_ids.push(nid);
            }
        }
    }

    let mut pages_to_archive_in_notion: Vec<String> = Vec::new();
    let mut notes_to_push_to_notion: Vec<String> = Vec::new();

    {
        let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());

        for nid in notion_deleted_note_ids {
            storage::delete_note(&mut data, &nid);
        }

        for item in pulled {
            let mut note = item.note;
            let space_name = item.space_name;
            let blocks_loaded = item.blocks_loaded;
            let pulled_chats = item.chat_sessions;
            let remote_recording =
                resolve_peer_remote_recording(item.remote_recording.as_ref(), &local_device_id);
            let notion_ts = parse_rfc3339_millis(&note.updated_at);
            let page_id_opt = note.notion_sync.page_id.clone();
            note.notion_remote_recording = remote_recording.clone();

            // Check local deletion tombstone first (Last-Write-Wins)
            if let Some(ref pid) = page_id_opt {
                if let Some(del_rec) = data
                    .deleted_notes
                    .iter()
                    .find(|d| d.notion_page_id.as_deref() == Some(pid.as_str()))
                    .cloned()
                {
                    let del_ts = parse_rfc3339_millis(&del_rec.deleted_at);
                    if del_ts >= notion_ts {
                        // Local deletion is newer -> keep deleted and archive on Notion
                        pages_to_archive_in_notion.push(pid.clone());
                        continue;
                    } else {
                        // Notion was re-edited after local deletion -> restore
                        data.deleted_notes
                            .retain(|d| d.notion_page_id.as_deref() != Some(pid.as_str()));
                    }
                }
            }

            if let Some(ref page_id) = page_id_opt {
                if let Some(idx) = data
                    .notes
                    .iter()
                    .position(|n| n.notion_sync.page_id.as_ref() == Some(page_id))
                {
                    data.notes[idx].notion_remote_recording = remote_recording.clone();
                    if blocks_loaded {
                        if let (Some(local_fp), Some(pulled_fp)) = (
                            data.notes[idx].notion_sync.last_synced_fingerprint.as_deref(),
                            note.notion_sync.last_synced_fingerprint.as_deref(),
                        ) {
                            if local_fp == pulled_fp {
                                continue;
                            }
                        }
                    }
                    let local_ts = parse_rfc3339_millis(&data.notes[idx].updated_at);
                    let has_pending_local_edits = data.notes[idx].notion_sync.status != "synced";
                    if !blocks_loaded || has_pending_local_edits || local_ts >= notion_ts {
                        // Local is up-to-date, newer, or has pending unpushed edits -> preserve local title & folder_id
                        if has_pending_local_edits
                            || (data.notes[idx].storage_mode != "notion_only" && local_ts > notion_ts)
                        {
                            let existing_clone = data.notes[idx].clone();
                            let folder_name = data
                                .folders
                                .iter()
                                .find(|f| f.id == existing_clone.folder_id)
                                .map(|f| f.name.clone())
                                .unwrap_or_else(|| "一般".to_string());
                            let chats = note_chat_sessions_for(&data.popup_chat_sessions, &existing_clone.id);
                            if notion::note_content_matches_last_sync(
                                &existing_clone,
                                &folder_name,
                                &chats,
                            ) {
                                let n = &mut data.notes[idx];
                                n.notion_sync.status = "synced".to_string();
                                n.notion_sync.last_error = None;
                                clear_notion_retry(n);
                            } else if notion_retry_is_due(&existing_clone) {
                                notes_to_push_to_notion.push(existing_clone.id);
                            }
                        }
                        continue;
                    }
                    // Notion is strictly newer and local has no pending edits -> update local note
                    let resolved_folder_id = if let Some(existing_f) = data.folders.iter().find(|f| f.name == space_name) {
                        existing_f.id.clone()
                    } else {
                        let new_f = Folder {
                            id: uuid::Uuid::new_v4().to_string(),
                            name: space_name.clone(),
                            is_shared: false,
                            permission: "owner".to_string(),
                        };
                        let id = new_f.id.clone();
                        data.folders.push(new_f);
                        id
                    };
                    let existing_note_id = data.notes[idx].id.clone();
                    let fingerprint =
                        notion::note_sync_fingerprint(&note, &space_name, &pulled_chats);
                    let existing_n = &mut data.notes[idx];
                    existing_n.title = note.title;
                    existing_n.folder_id = resolved_folder_id;
                    existing_n.updated_at = note.updated_at;
                    strip_local_note_body(existing_n);
                    existing_n.notion_sync.status = "synced".to_string();
                    existing_n.notion_sync.last_error = None;
                    existing_n.notion_sync.last_synced_at = Some(existing_n.updated_at.clone());
                    existing_n.notion_sync.last_synced_fingerprint = Some(fingerprint);
                    clear_notion_retry(existing_n);
                    merge_note_chat_sessions(&mut data.popup_chat_sessions, &existing_note_id, pulled_chats);
                    continue;
                }
            }
            if blocks_loaded {
                let resolved_folder_id = if let Some(existing_f) = data.folders.iter().find(|f| f.name == space_name) {
                    existing_f.id.clone()
                } else {
                    let new_f = Folder {
                        id: uuid::Uuid::new_v4().to_string(),
                        name: space_name.clone(),
                        is_shared: false,
                        permission: "owner".to_string(),
                    };
                    let id = new_f.id.clone();
                    data.folders.push(new_f);
                    id
                };
                note.folder_id = resolved_folder_id;
            }
            let new_note_id = note.id.clone();
            strip_local_note_body(&mut note);
            data.notes.push(note);
            merge_note_chat_sessions(&mut data.popup_chat_sessions, &new_note_id, pulled_chats);
        }
        data.notes.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        storage::save_snapshot(&data)?;
    }

    for pid in pages_to_archive_in_notion {
        let _ = notion::archive_notion_page(&pid).await;
    }
    for note_id in notes_to_push_to_notion {
        // 既に UI 側の同期が完了している場合も含め、push_note_to_notion が
        // 最新状態を読み直して「変更なし」なら通信せずに終了する。
        let _ = push_note_to_notion(&state, &note_id).await;
    }

    let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    Ok(data.clone())
}

#[tauri::command]
fn list_integration_adapters(state: State<AppState>) -> Vec<IntegrationAdapterInfo> {
    let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    integrations::list_adapters(&data.settings)
}

#[tauri::command]
async fn share_to_slack_cmd(state: State<'_, AppState>, note_id: String) -> Result<(), String> {
    let note = {
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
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
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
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
fn get_mcp_config_preview(state: State<AppState>) -> String {
    let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    integrations::build_mcp_config_preview(&data.settings)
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
    let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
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
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    for n in &data.notes {
        if let Some(ref p) = n.audio_path {
            storage::remove_file_if_exists(p);
        }
    }
    data.notes.clear();
    data.audit_logs.clear();
    storage::save_snapshot(&data)?;
    Ok(data.clone())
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
fn compress_retained_audio_cmd(state: State<AppState>) -> Result<serde_json::Value, String> {
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    let (count, saved_bytes) = storage::compress_all_retained_audio(&mut data)?;
    storage::save_snapshot(&data)?;
    let stats = storage::compute_storage_stats();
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
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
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
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
        data.settings.clone()
    };
    let result = integrations::create_issue_from_action(&provider, &settings, &title, &body).await?;
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    storage::append_audit(&mut data, "issue_created", &format!("{}:{}", result.provider, result.key));
    storage::save_snapshot(&data)?;
    Ok(result)
}

#[tauri::command]
fn restore_backup_snapshot(
    state: State<'_, AppState>,
    snapshot: AppDataSnapshot,
) -> Result<AppDataSnapshot, String> {
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    apply_backup_snapshot(&mut data, snapshot);
    let notes_count = data.notes.len();
    storage::append_audit(
        &mut data,
        "backup_restored",
        &format!("notes={notes_count}"),
    );
    storage::save_snapshot(&data)?;
    Ok(data.clone())
}

fn apply_backup_snapshot(data: &mut AppDataSnapshot, snapshot: AppDataSnapshot) {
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
    data.folders = snapshot.folders;
    data.dictionary = snapshot.dictionary;
    data.recipes = snapshot.recipes;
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
        let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
        data.settings.clone()
    };
    llm::test_llm_connection(&settings).await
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
    enforce_always_on_notion_viewer(&mut snapshot.settings);
    ensure_settings_device_id(&mut snapshot.settings);
    let _ = storage::save_snapshot(&snapshot);
    let app_state = AppState {
        audio: Mutex::new(AudioManager::new()),
        data: Mutex::new(snapshot),
        recording_epoch: std::sync::atomic::AtomicU64::new(0),
        recording_notification: std::sync::Arc::new(
            recording_notification::RecordingNotificationController::new(),
        ),
        active_recording_note_id: Mutex::new(None),
    };

    let builder = tauri::Builder::default()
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
                            let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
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
            #[cfg(not(desktop))]
            let _ = &app;
            #[cfg(desktop)]
            desktop_integration::ensure_appimage_desktop_integration_async();
            #[cfg(desktop)]
            {
                let (shortcut_str, voice_typing_str, mw_x, mw_y, mw_w, mw_h) = {
                    let state = app.state::<AppState>();
                    let data = state.data.lock().unwrap_or_else(|e| e.into_inner());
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

                let app_handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let mut last_notified: Option<String> = None;
                    loop {
                        tokio::time::sleep(std::time::Duration::from_secs(8)).await;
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
                                if let Ok(mut data) = st.data.lock() {
                                    data.settings.main_window_x = Some(logical.x);
                                    data.settings.main_window_y = Some(logical.y);
                                };
                            }
                        }
                    }
                    tauri::WindowEvent::Resized(size) => {
                        if let Ok(scale) = window.scale_factor() {
                            let logical = size.to_logical::<f64>(scale);
                            if logical.width >= 760.0 && logical.height >= 480.0 {
                                let st = window.app_handle().state::<AppState>();
                                if let Ok(mut data) = st.data.lock() {
                                    data.settings.main_window_width = Some(logical.width);
                                    data.settings.main_window_height = Some(logical.height);
                                };
                            }
                        }
                    }
                    tauri::WindowEvent::CloseRequested { .. } => {
                        let st = window.app_handle().state::<AppState>();
                        if let Ok(data) = st.data.lock() {
                            let _ = storage::save_snapshot(&data);
                        };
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
                            if let Ok(mut data) = st.data.lock() {
                                overlay::record_overlay_moved(
                                    app_handle,
                                    &win,
                                    *pos,
                                    &mut data.settings,
                                );
                            };
                        }
                        tauri::WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                            let st = app_handle.state::<AppState>();
                            if let Ok(mut data) = st.data.lock() {
                                overlay::handle_overlay_scale_factor_changed(
                                    app_handle,
                                    &win,
                                    *scale_factor,
                                    &mut data.settings,
                                );
                            };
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
            notion_oauth_url,
            notion_exchange_code,
            notion_search_targets,
            notion_save_note,
            notion_pull_notes,
            fetch_notion_note_content,
            set_note_storage_mode,
            purge_synced_local_notes,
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
                apply_chat_action_proposals_cmd,
            start_mic_test_cmd,
                stop_mic_test_cmd,
            ])
        .build(tauri::generate_context!())
        .expect("Notelet のビルド中にエラーが発生しました")
        .run(|app_handle, event| {
            if let tauri::RunEvent::Exit = event {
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
            notion_sync: models::NotionSyncState::default(),
            audio_path: None,
            audio_encrypted: false,
            storage_mode: "local".to_string(),
            pinned: false,
            summary_history: Vec::new(),
            notion_remote_recording: None,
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
    fn summary_update_marks_synced_note_pending_for_notion() {
        let mut note = test_note();
        note.notion_sync.status = "synced".to_string();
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
        if note.notion_sync.status == "synced" {
            mark_notion_pending(&mut note);
        }

        assert_eq!(note.summary, "## 概要\nクラウド要約");
        assert_eq!(note.notion_sync.status, "not_synced");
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
    fn notion_content_preserves_fields_edited_during_fetch() {
        let snapshot = test_note();
        let mut latest = snapshot.clone();
        latest.title = "Concurrent title".to_string();
        latest.summary = "concurrent summary".to_string();
        latest.updated_at = "concurrent update".to_string();

        apply_notion_content(
            &mut latest,
            &snapshot,
            notion::FetchedNotionPage {
                title: "Notion title".to_string(),
                summary: "Notion summary".to_string(),
                manual_notes: "Notion notes".to_string(),
                segments: Vec::new(),
                chat_sessions: Vec::new(),
                updated_at: "Notion timestamp".to_string(),
            },
        );

        assert_eq!(latest.title, "Concurrent title");
        assert_eq!(latest.summary, "concurrent summary");
        assert_eq!(latest.manual_notes, "Notion notes");
        assert_eq!(latest.updated_at, "concurrent update");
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
    fn always_on_notion_viewer_enforces_true_without_deleting_local_notes() {
        let mut snapshot = empty_snapshot();
        snapshot.settings.notion_viewer_mode = false;
        let mut local_note = test_note();
        local_note.storage_mode = "local".to_string();
        local_note.summary = "ローカルに保持された要約".to_string();
        snapshot.notes.push(local_note);

        enforce_always_on_notion_viewer(&mut snapshot.settings);

        assert!(snapshot.settings.notion_viewer_mode);
        assert_eq!(snapshot.notes.len(), 1);
        assert_eq!(snapshot.notes[0].summary, "ローカルに保持された要約");
        assert_eq!(snapshot.notes[0].storage_mode, "local");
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
    fn notion_retry_backoff_is_exponential_and_capped() {
        assert_eq!(notion_retry_delay_ms(1), 5_000);
        assert_eq!(notion_retry_delay_ms(2), 10_000);
        assert_eq!(notion_retry_delay_ms(3), 20_000);
        assert_eq!(notion_retry_delay_ms(4), 40_000);
        assert_eq!(notion_retry_delay_ms(20), NOTION_RETRY_MAX_MS);
    }

    #[test]
    fn notion_failure_waits_for_backoff_and_new_content_clears_it() {
        let mut note = test_note();
        mark_notion_sync_failed(&mut note, "temporary failure".to_string());

        assert_eq!(note.notion_sync.status, "failed");
        assert_eq!(note.notion_sync.retry_count, 1);
        assert!(note.notion_sync.next_retry_at.is_some());
        assert!(!notion_retry_is_due(&note));

        note.notion_sync.next_retry_at = Some("2000-01-01T00:00:00Z".to_string());
        assert!(notion_retry_is_due(&note));

        clear_notion_retry(&mut note);
        assert_eq!(note.notion_sync.retry_count, 0);
        assert!(note.notion_sync.next_retry_at.is_none());
    }

    #[test]
    fn notion_content_change_ignores_metadata_only_edits() {
        let previous = test_note();
        let mut next = previous.clone();
        next.tags.push("new-tag".to_string());
        next.participants.push("new-participant".to_string());
        next.pinned = true;
        next.follow_up_draft = "changed draft".to_string();
        next.updated_at = "later".to_string();
        assert!(!notion_synced_content_changed(&previous, &next));

        next.summary = "new summary".to_string();
        assert!(notion_synced_content_changed(&previous, &next));
    }

    #[test]
    fn pull_reference_uses_last_synced_time_for_synced_notes() {
        let mut note = test_note();
        note.updated_at = "2026-01-01T00:00:00Z".to_string();
        note.notion_sync.status = "synced".to_string();
        note.notion_sync.last_synced_at = Some("2026-01-01T00:10:00Z".to_string());
        assert_eq!(
            notion_pull_reference_timestamp(&note),
            "2026-01-01T00:10:00Z"
        );

        note.updated_at = "2026-01-01T00:20:00Z".to_string();
        assert_eq!(
            notion_pull_reference_timestamp(&note),
            "2026-01-01T00:20:00Z"
        );

        note.notion_sync.status = "not_synced".to_string();
        assert_eq!(
            notion_pull_reference_timestamp(&note),
            "2026-01-01T00:20:00Z"
        );
    }

    #[test]
    fn popup_chat_update_marks_synced_note_not_synced() {
        let mut snap = empty_snapshot();
        let mut note = test_note();
        note.notion_sync.status = "synced".to_string();
        note.notion_sync.page_id = Some("page-1".to_string());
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
        assert_eq!(snap.notes[0].notion_sync.status, "not_synced");
        assert_eq!(snap.popup_chat_sessions.len(), 1);
    }
}
