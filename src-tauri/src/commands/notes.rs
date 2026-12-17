use crate::{lock_data, schedule_sync_after_change, AppState};
use crate::models::{self, AppDataSnapshot, Folder, Note};
use crate::storage;
use crate::sync::engine::{clear_sync_retry, mark_sync_pending, sync_configured, synced_content_changed};
use tauri::State;

pub(crate) fn bump_monotonic_updated_at(current: &mut String, candidate: &str) {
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

pub(crate) const STALE_PERSIST_METADATA_SKEW_MS: i64 = 5_000;

pub(crate) fn merge_stale_persist_note(existing: &Note, note: &mut Note) {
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

pub(crate) fn note_critical_metadata_changed(existing: Option<&Note>, incoming: &Note) -> bool {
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

pub(crate) fn persist_note(app: &tauri::AppHandle, state: &State<AppState>, mut note: Note) -> Result<Note, String> {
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
pub fn save_note(app: tauri::AppHandle, state: State<AppState>, note: Note) -> Result<AppDataSnapshot, String> {
    persist_note(&app, &state, note)?;
    Ok(lock_data(state.inner()).clone())
}

/// タイトル・メモ等の高頻度保存用。全スナップショットを返さず更新ノートのみ返す。
#[tauri::command]
pub fn save_note_fast(app: tauri::AppHandle, state: State<AppState>, note: Note) -> Result<Note, String> {
    persist_note(&app, &state, note)
}

#[tauri::command]
pub fn delete_note(app: tauri::AppHandle, state: State<AppState>, note_id: String) -> Result<AppDataSnapshot, String> {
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

pub(crate) fn enqueue_entity_delete_outbox(entity_type: &str, entity_id: &str, base_version: Option<u64>) {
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
pub fn save_folder(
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
pub fn delete_folder(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::asr::tests::make_segment;
    use crate::tests::test_note;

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
}
