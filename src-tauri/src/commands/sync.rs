use crate::{
    ensure_settings_device_id, local_device_name, lock_data, schedule_sync_after_change, AppState,
};
use crate::commands::llm::note_chat_sessions_for;
use crate::commands::recording::resolve_effective_active_recording_note_id;
use crate::models::{self, AppDataSnapshot, AppSettings, DictionaryEntry, Folder, Note, Recipe};
use crate::storage;
use crate::sync::engine::{
    clear_sync_retry, fetch_cloud_note, hydrate_cloud_only_note, merge_note_chat_sessions,
    run_sync_and_emit,
};
use crate::sync::ProviderInfo;
use std::collections::BTreeMap;
use std::sync::Arc;
use tauri::State;

pub(crate) async fn hydrate_cloud_only_if_needed(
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

#[tauri::command]
pub fn sync_list_providers() -> Vec<ProviderInfo> {
    crate::sync::providers()
}

#[tauri::command]
pub fn sync_get_config(state: State<AppState>) -> Result<crate::sync::engine::SyncConfigResponse, String> {
    let data = lock_data(state.inner());
    crate::sync::engine::read_sync_config(&data.settings)
}

/// `sync_set_config` の引数を設定へ反映する（秘密値の保存とは分離）。
/// 戻り値は正規化後のプロバイダ ID。
pub(crate) fn apply_sync_settings(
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
pub fn sync_set_config(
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
pub async fn sync_test_connection(state: State<'_, AppState>) -> Result<(), String> {
    let settings = {
        let data = lock_data(state.inner());
        data.settings.clone()
    };
    let provider = crate::sync::engine::build_provider(&settings)?
        .ok_or_else(|| "同期プロバイダが未設定です。".to_string())?;
    provider.test_connection().await
}

pub(crate) fn active_tailscale_url_and_token(settings: &AppSettings) -> (Option<String>, String) {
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
pub async fn test_sync_connection_detail(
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
pub fn get_sync_diagnostics(state: State<AppState>) -> Result<models::SyncDiagnostics, String> {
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
pub fn list_sync_conflicts() -> Result<Vec<models::SyncConflictRecord>, String> {
    storage::list_sync_conflicts()
}

pub(crate) fn apply_conflict_resolution(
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
pub fn resolve_sync_conflict(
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
pub async fn force_full_resync(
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
pub async fn retry_failed_sync(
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
pub fn restart_sync_sse(app: tauri::AppHandle, state: State<AppState>) -> Result<(), String> {
    state.sse_manager.start_or_restart(app);
    Ok(())
}

#[tauri::command]
pub async fn sync_now(app: tauri::AppHandle, state: State<'_, AppState>) -> Result<AppDataSnapshot, String> {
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

pub(crate) fn merge_fetched_cloud_note(existing: &Note, mut remote: Note) -> Note {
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
pub async fn fetch_cloud_note_content(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::test_note;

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
