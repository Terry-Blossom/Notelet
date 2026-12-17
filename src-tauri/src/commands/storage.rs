use crate::{ensure_settings_device_id_with_flag, local_device_name, lock_data, AppState};
use crate::models::{self, AppDataSnapshot, AppSettings, StorageStats};
use crate::secrets;
use crate::storage;
use crate::sync::engine::sync_configured;
use tauri::State;
#[cfg(desktop)]
use tauri_plugin_global_shortcut::GlobalShortcutExt;

#[derive(serde::Serialize)]
pub struct DeviceIdentity {
    pub device_id: String,
    pub device_name: String,
}

#[tauri::command]
pub fn get_device_identity(state: State<AppState>) -> Result<DeviceIdentity, String> {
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
pub async fn get_snapshot(state: State<'_, AppState>) -> Result<AppDataSnapshot, String> {
    Ok(lock_data(state.inner()).clone())
}

#[tauri::command]
#[cfg_attr(not(desktop), allow(unused_variables))]
pub fn save_settings(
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

pub(crate) const ALLOWED_USER_SECRET_KEYS: &[&str] = &[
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

pub(crate) fn validate_user_secret_key(key: &str) -> Result<(), String> {
    if ALLOWED_USER_SECRET_KEYS.contains(&key) {
        Ok(())
    } else {
        Err(format!(
            "許可されていないシークレットキーです: {key}"
        ))
    }
}

#[tauri::command]
pub fn set_secret_cmd(key: String, value: String) -> Result<(), String> {
    validate_user_secret_key(&key)?;
    secrets::set_secret(&key, &value)
}

#[tauri::command]
pub fn get_secret_status_cmd(state: State<AppState>) -> serde_json::Value {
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
pub fn export_all_data(state: State<AppState>) -> Result<String, String> {
    let data = lock_data(state.inner());
    storage::export_all_json(&data)
}

#[tauri::command]
pub fn save_export_file(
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
pub fn purge_all_data(state: State<AppState>) -> Result<AppDataSnapshot, String> {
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
pub fn get_storage_stats_cmd() -> StorageStats {
    storage::compute_storage_stats()
}

#[tauri::command]
pub fn open_storage_folder_cmd() -> Result<(), String> {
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
pub async fn compress_retained_audio_cmd(state: State<'_, AppState>) -> Result<serde_json::Value, String> {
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
pub fn restore_backup_snapshot(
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

pub(crate) fn apply_backup_snapshot(data: &mut AppDataSnapshot, snapshot: AppDataSnapshot) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{empty_snapshot, test_note};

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
}
