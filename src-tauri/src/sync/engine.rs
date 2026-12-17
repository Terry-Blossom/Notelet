use super::{
    build, compare_timestamps, is_provider_configured, load_provider_secrets,
    normalize_provider_id, parse_rfc3339_utc, utc_now_rfc3339, PresenceInfo, PushBatchOutcome,
    PushConflict, RemoteChatRecord, RemoteNote, SyncProvider,
};
use crate::models::{
    AppDataSnapshot, AppSettings, ChatHistoryItem, Note, PopupChatSession, RemoteRecordingInfo,
};
use crate::storage;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tauri::{AppHandle, Emitter};

pub const REMOTE_RECORDING_STALE_SECS: i64 = 180;
pub const RECORDING_HEARTBEAT_INTERVAL_SECS: u64 = 30;
pub const SYNC_DEBOUNCE_SECS: u64 = 3;
pub const SYNC_INTERVAL_SECS: u64 = 60;
pub const TRANSCRIBE_PROTECTION_GRACE_SECS: u64 = 15;

const SYNC_RETRY_BASE_MS: i64 = 5_000;
pub const SYNC_RETRY_MAX_MS: i64 = 300_000;
const MANIFEST_CHECK_INTERVAL_MS: u64 = 60_000;
const MANIFEST_FETCH_CAP: usize = 20;
const EMPTY_SEGMENTS_OVERWRITE_ERR: &str =
    "サーバー側の文字起こし保護により空データでの上書きを防止しました";
const STALE_CONFLICT_MERGED_ERR: &str =
    "サーバー側に新しい更新があり保存が競合しました。最新内容を取り込みました";
const STALE_CONFLICT_RETRY_ERR: &str =
    "サーバー側に新しい更新があり保存が競合しました（再同期してください）";

static LAST_MANIFEST_CHECK_MS: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub struct SyncProtectionMap {
    /// note_id -> (active_guard_count, optional_temporary_expiry)
    entries: Mutex<HashMap<String, (usize, Option<std::time::Instant>)>>,
}

pub struct SyncProtectionGuard {
    map: Arc<SyncProtectionMap>,
    note_id: String,
}

impl Drop for SyncProtectionGuard {
    fn drop(&mut self) {
        let mut entries = self.map.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((count, expiry)) = entries.get_mut(&self.note_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                // Guard completion ends any grace period started by stop_recording.
                *expiry = None;
                entries.remove(&self.note_id);
            }
        }
    }
}

impl SyncProtectionMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn protect_temporarily(&self, note_id: &str, duration: std::time::Duration) {
        let id = note_id.trim();
        if id.is_empty() {
            return;
        }
        let target = std::time::Instant::now() + duration;
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries.entry(id.to_string()).or_insert((0, None));
        entry.1 = Some(entry.1.map_or(target, |cur| cur.max(target)));
    }

    pub fn acquire_guard(self: &Arc<Self>, note_id: String) -> SyncProtectionGuard {
        let trimmed = note_id.trim().to_string();
        if !trimmed.is_empty() {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let entry = entries.entry(trimmed.clone()).or_insert((0, None));
            entry.0 = entry.0.saturating_add(1);
        }
        SyncProtectionGuard {
            map: Arc::clone(self),
            note_id: trimmed,
        }
    }

    pub fn snapshot_active(&self) -> HashSet<String> {
        let now = std::time::Instant::now();
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|_, (count, expiry)| *count > 0 || expiry.is_some_and(|exp| exp > now));
        entries.keys().cloned().collect()
    }

    #[cfg(test)]
    pub fn is_protected(&self, note_id: &str) -> bool {
        self.snapshot_active().contains(note_id)
    }
}

fn is_note_protected(
    note_id: &str,
    active_recording_note_id: Option<&str>,
    protected_note_ids: Option<&HashSet<String>>,
) -> bool {
    active_recording_note_id == Some(note_id)
        || protected_note_ids.is_some_and(|set| set.contains(note_id))
}

pub fn sync_retry_delay_ms(retry_count: u32) -> i64 {
    let exponent = retry_count.saturating_sub(1).min(6);
    SYNC_RETRY_BASE_MS
        .saturating_mul(1i64 << exponent)
        .min(SYNC_RETRY_MAX_MS)
}

pub fn clear_sync_retry(note: &mut Note) {
    note.sync.retry_count = 0;
    note.sync.next_retry_at = None;
}

pub fn mark_sync_pending(note: &mut Note) {
    if note.sync.status == "local" || note.sync.status == "synced" {
        note.sync.status = "pending".to_string();
    }
    clear_sync_retry(note);
}

pub fn mark_sync_failed(note: &mut Note, error: String) {
    let attempts = note.sync.retry_count.saturating_add(1);
    let next_at = Utc::now() + chrono::Duration::milliseconds(sync_retry_delay_ms(attempts));
    note.sync.status = "failed".to_string();
    note.sync.error = Some(error);
    note.sync.retry_count = attempts;
    note.sync.next_retry_at = Some(next_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
}

pub fn sync_retry_is_due(note: &Note) -> bool {
    let Some(ref next_at) = note.sync.next_retry_at else {
        return true;
    };
    DateTime::parse_from_rfc3339(next_at)
        .map(|dt| dt <= Utc::now())
        .unwrap_or(true)
}

pub fn synced_content_changed(existing: &Note, incoming: &Note) -> bool {
    existing.title != incoming.title
        || existing.created_at != incoming.created_at
        || existing.duration_sec != incoming.duration_sec
        || existing.folder_id != incoming.folder_id
        || existing.tags != incoming.tags
        || existing.participants != incoming.participants
        || existing.manual_notes != incoming.manual_notes
        || existing.segments != incoming.segments
        || existing.summary != incoming.summary
        || existing.decisions != incoming.decisions
        || existing.action_items != incoming.action_items
        || existing.follow_up_draft != incoming.follow_up_draft
        || existing.pinned != incoming.pinned
        || existing.summary_history != incoming.summary_history
        || existing.language != incoming.language
        || existing.imported_notion_page_id != incoming.imported_notion_page_id
}

pub fn presence_visible_to_peer(
    presence: &PresenceInfo,
    local_device_id: &str,
    now: DateTime<Utc>,
) -> bool {
    if presence.device_id == local_device_id {
        return false;
    }
    let Ok(hb) = DateTime::parse_from_rfc3339(presence.heartbeat_at.trim()) else {
        return false;
    };
    let age = now.signed_duration_since(hb.with_timezone(&Utc));
    age.num_seconds() >= 0 && age.num_seconds() <= REMOTE_RECORDING_STALE_SECS
}

pub fn resolve_peer_remote_recording(
    presence: Option<&PresenceInfo>,
    local_device_id: &str,
) -> Option<RemoteRecordingInfo> {
    let p = presence?;
    if !presence_visible_to_peer(p, local_device_id, Utc::now()) {
        return None;
    }
    Some(RemoteRecordingInfo {
        device_id: p.device_id.clone(),
        device_name: p.device_name.clone(),
        note_id: p.note_id.clone(),
        heartbeat_at: p.heartbeat_at.clone(),
    })
}

pub fn strip_cloud_only_local_body(note: &mut Note) {
    if let Some(ref p) = note.audio_path {
        storage::remove_file_if_exists(p);
    }
    note.audio_path = None;
    note.audio_encrypted = false;
    note.segments.clear();
    note.summary.clear();
    note.manual_notes.clear();
    note.decisions.clear();
    note.action_items.clear();
    note.follow_up_draft.clear();
    note.storage_mode = "cloud_only".to_string();
}

fn payload_segments_empty(payload: &Value) -> bool {
    payload
        .get("segments")
        .and_then(|v| v.as_array())
        .map(|a| a.is_empty())
        .unwrap_or(true)
}

fn payload_allows_clear_segments(payload: &Value) -> bool {
    payload
        .get("allow_clear_segments")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// True when a sync payload carries no transcript/summary/manual content.
/// Such a payload must never be allowed to erase content that already exists.
fn payload_body_is_empty(payload: &Value) -> bool {
    let segments_empty = payload_segments_empty(payload);
    let summary_empty = payload
        .get("summary")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().is_empty())
        .unwrap_or(true);
    let notes_empty = payload
        .get("manual_notes")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().is_empty())
        .unwrap_or(true);
    segments_empty && summary_empty && notes_empty
}

fn note_body_is_empty(note: &Note) -> bool {
    note.segments.is_empty()
        && note.summary.trim().is_empty()
        && note.manual_notes.trim().is_empty()
}

/// Conflict policy for a pulled remote note (last-write-wins with a content guard):
/// - A remote record that is not newer than the local one never replaces it, so
///   a stale device cannot roll newer content back.
/// - On equal timestamps the local copy wins, keeping the existing display stable.
/// - Non-empty local segments are never wiped by an empty remote segments array
///   unless `allow_clear_segments: true` is explicitly set.
/// - An empty remote body never erases a non-empty local body, even when the
///   remote timestamp is newer.
fn should_apply_remote_note(existing: &Note, remote: &RemoteNote) -> bool {
    let ord = compare_timestamps(&remote.updated_at, &existing.updated_at);
    if ord == std::cmp::Ordering::Less {
        return false;
    }
    if existing.sync.status == "pending" && ord == std::cmp::Ordering::Equal {
        return false;
    }
    if !existing.segments.is_empty()
        && payload_segments_empty(&remote.payload)
        && !payload_allows_clear_segments(&remote.payload)
    {
        return false;
    }
    let remote_body_empty = payload_body_is_empty(&remote.payload);
    let local_body_empty = note_body_is_empty(existing);
    if ord == std::cmp::Ordering::Equal {
        // Tie: keep the local copy unless only the remote has content.
        return local_body_empty && !remote_body_empty;
    }
    // Remote is newer, but an empty body still must not erase local content.
    !(remote_body_empty && !local_body_empty)
}

fn is_stripped_cloud_only_note(note: &Note) -> bool {
    note.storage_mode == "cloud_only"
        && note.sync.last_synced_at.is_some()
        && note.segments.is_empty()
}

#[cfg(test)]
pub(crate) fn is_stripped_cloud_only_pending(note: &Note) -> bool {
    is_stripped_cloud_only_note(note) && note.sync.status == "pending"
}

fn merge_local_metadata_onto_remote_cloud_only(
    local: &Note,
    remote: &RemoteNote,
    device_id: &str,
    folder_name: &str,
    local_chats: &[PopupChatSession],
) -> RemoteNote {
    let ts_ord = compare_timestamps(&local.updated_at, &remote.updated_at);
    let local_is_newer = ts_ord == std::cmp::Ordering::Greater;
    let local_is_equal = ts_ord == std::cmp::Ordering::Equal;
    let local_is_unhydrated_cloud_only = local.storage_mode == "cloud_only"
        && local.segments.is_empty()
        && local.summary.trim().is_empty()
        && local.manual_notes.trim().is_empty();
    let mut merged = local.clone();
    let mut combined_chats = Vec::new();
    apply_remote_payload(&mut merged, &remote.payload, &mut combined_chats);
    if local_is_newer || local_is_equal {
        merged.title = local.title.clone();
        merged.folder_id = local.folder_id.clone();
        merged.pinned = local.pinned;
        merged.tags = local.tags.clone();
        merged.participants = local.participants.clone();
        if local_is_newer {
            if !local_is_unhydrated_cloud_only {
                // Allow intentional clearing of manual_notes when local is strictly newer.
                merged.manual_notes = local.manual_notes.clone();
            }
        } else if !local.manual_notes.trim().is_empty() {
            merged.manual_notes = local.manual_notes.clone();
        }
        if !local.summary.trim().is_empty() {
            merged.summary = local.summary.clone();
            if local_is_newer {
                if !local.decisions.is_empty() {
                    merged.decisions = local.decisions.clone();
                }
                if !local.action_items.is_empty() {
                    merged.action_items = local.action_items.clone();
                }
                if !local.follow_up_draft.trim().is_empty() {
                    merged.follow_up_draft = local.follow_up_draft.clone();
                }
                if !local.summary_history.is_empty() {
                    merged.summary_history = local.summary_history.clone();
                }
            }
        }
    }
    merged.updated_at = local.updated_at.clone();
    if ts_ord != std::cmp::Ordering::Greater {
        if let Some(remote_dt) = parse_rfc3339_utc(&remote.updated_at) {
            let bumped = remote_dt + chrono::Duration::milliseconds(1);
            merged.updated_at = bumped.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        }
    }
    merge_note_chat_sessions(&mut combined_chats, &local.id, local_chats.to_vec());
    RemoteNote {
        id: local.id.clone(),
        updated_at: merged.updated_at.clone(),
        deleted: false,
        device_id: device_id.to_string(),
        payload: note_sync_payload(&merged, folder_name, &combined_chats),
    }
}

enum StrippedCloudOnlyAction {
    Push(RemoteNote),
    Failed(String),
    SkipDeleted,
}

async fn resolve_stripped_cloud_only_action(
    schema_cache: &Mutex<HashSet<String>>,
    schema_key: &str,
    provider: &dyn SyncProvider,
    note: &Note,
    device_id: &str,
    folder_name: &str,
    chats: &[PopupChatSession],
) -> StrippedCloudOnlyAction {
    match run_with_schema_retry(schema_cache, schema_key, provider, || {
        provider.fetch_note(&note.id)
    })
    .await
    {
        Ok(Some(remote)) if !remote.deleted => StrippedCloudOnlyAction::Push(
            merge_local_metadata_onto_remote_cloud_only(note, &remote, device_id, folder_name, chats),
        ),
        Ok(Some(_)) => {
            eprintln!(
                "[notelet] sync skipped stripped cloud_only note {} (remote deleted); keeping status",
                note.id
            );
            StrippedCloudOnlyAction::SkipDeleted
        }
        Ok(None) => {
            let msg = "クラウド上にノート本文が見つかりません。".to_string();
            eprintln!(
                "[notelet] sync failed to fetch remote for cloud_only note {} (remote missing); marking failed",
                note.id
            );
            StrippedCloudOnlyAction::Failed(msg)
        }
        Err(err) => {
            eprintln!(
                "[notelet] sync failed to fetch remote for cloud_only note {}; marking failed: {err}",
                note.id
            );
            StrippedCloudOnlyAction::Failed(format!("クラウド本文の取得に失敗しました: {err}"))
        }
    }
}

/// A note that already synced content must not be published again with an empty
/// body: a transient empty state (e.g. segments cleared before re-transcription)
/// would otherwise wipe the server copy for every device.
/// Likewise, a stripped cloud_only note must never be pushed raw (it must go
/// through fetch-and-merge in `run_sync_cycle` first), and a note awaiting
/// transcription with an empty body stays local until it has real content.
fn should_push_note(note: &Note) -> bool {
    if is_stripped_cloud_only_note(note) {
        return false;
    }
    if note.transcribe_pending && note_body_is_empty(note) {
        return false;
    }
    // Never push empty segments directly over a previously synced note;
    // non-empty body edits route through fetch-and-merge in `run_sync_cycle_with_options`.
    if note.segments.is_empty() && note.sync.last_synced_at.is_some() {
        return false;
    }
    true
}

fn note_sync_payload(
    note: &Note,
    folder_name: &str,
    chat_sessions: &[PopupChatSession],
) -> Value {
    serde_json::json!({
        "id": note.id,
        "title": note.title,
        "created_at": note.created_at,
        "updated_at": note.updated_at,
        "duration_sec": note.duration_sec,
        "folder_id": note.folder_id,
        "folder_name": folder_name,
        "tags": note.tags,
        "participants": note.participants,
        "manual_notes": note.manual_notes,
        "segments": note.segments,
        "summary": note.summary,
        "decisions": note.decisions,
        "action_items": note.action_items,
        "follow_up_draft": note.follow_up_draft,
        "asr_model_id": note.asr_model_id,
        "asr_provider_label": note.asr_provider_label,
        "language": note.language,
        "diarization_supported": note.diarization_supported,
        "pinned": note.pinned,
        "summary_history": note.summary_history,
        "imported_notion_page_id": note.imported_notion_page_id,
        "chat_sessions": chat_sessions,
    })
}

fn apply_remote_payload(
    note: &mut Note,
    payload: &Value,
    merge_chats: &mut Vec<PopupChatSession>,
) {
    // Defense in depth: even if a caller bypasses `should_apply_remote_note`,
    // an empty incoming body must not clear an existing transcript/summary.
    let protect_local_body = payload_body_is_empty(payload) && !note_body_is_empty(note);
    let protect_local_segments = !note.segments.is_empty()
        && payload_segments_empty(payload)
        && !payload_allows_clear_segments(payload);
    if let Some(v) = payload.get("title").and_then(|v| v.as_str()) {
        note.title = v.to_string();
    }
    if let Some(v) = payload.get("created_at").and_then(|v| v.as_str()) {
        note.created_at = v.to_string();
    }
    if let Some(v) = payload.get("updated_at").and_then(|v| v.as_str()) {
        note.updated_at = v.to_string();
    }
    if let Some(v) = payload.get("duration_sec").and_then(|v| v.as_u64()) {
        if v > 0 || note.duration_sec == 0 {
            note.duration_sec = v;
        }
    }
    if let Some(v) = payload.get("folder_id").and_then(|v| v.as_str()) {
        note.folder_id = v.to_string();
    }
    if let Some(v) = payload.get("tags").and_then(|v| v.as_array()) {
        note.tags = v
            .iter()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect();
    }
    if let Some(v) = payload.get("participants").and_then(|v| v.as_array()) {
        note.participants = v
            .iter()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect();
    }
    if !protect_local_body {
        if let Some(v) = payload.get("manual_notes").and_then(|v| v.as_str()) {
            note.manual_notes = v.to_string();
        }
        if !protect_local_segments {
            if let Some(v) = payload.get("segments") {
                match serde_json::from_value::<Vec<crate::models::TranscriptSegment>>(v.clone()) {
                    Ok(segs) => {
                        if !segs.is_empty()
                            || note.segments.is_empty()
                            || payload_allows_clear_segments(payload)
                        {
                            note.segments = segs;
                        }
                    }
                    Err(err) => eprintln!(
                        "[notelet] sync failed to deserialize segments for note {}: {err}",
                        note.id
                    ),
                }
            }
        }
        if let Some(v) = payload.get("summary").and_then(|v| v.as_str()) {
            note.summary = v.to_string();
        }
        if let Some(v) = payload.get("decisions").and_then(|v| v.as_array()) {
            note.decisions = v
                .iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect();
        }
        if let Some(v) = payload.get("action_items") {
            match serde_json::from_value(v.clone()) {
                Ok(items) => note.action_items = items,
                Err(err) => eprintln!(
                    "[notelet] sync failed to deserialize action_items for note {}: {err}",
                    note.id
                ),
            }
        }
        if let Some(v) = payload.get("follow_up_draft").and_then(|v| v.as_str()) {
            note.follow_up_draft = v.to_string();
        }
        if let Some(v) = payload.get("summary_history") {
            match serde_json::from_value(v.clone()) {
                Ok(h) => note.summary_history = h,
                Err(err) => eprintln!(
                    "[notelet] sync failed to deserialize summary_history for note {}: {err}",
                    note.id
                ),
            }
        }
    }
    if let Some(v) = payload.get("asr_model_id").and_then(|v| v.as_str()) {
        note.asr_model_id = v.to_string();
    }
    if let Some(v) = payload.get("asr_provider_label").and_then(|v| v.as_str()) {
        note.asr_provider_label = v.to_string();
    }
    if let Some(v) = payload.get("language").and_then(|v| v.as_str()) {
        note.language = v.to_string();
    }
    if let Some(v) = payload.get("diarization_supported").and_then(|v| v.as_bool()) {
        note.diarization_supported = v;
    }
    if let Some(v) = payload.get("pinned").and_then(|v| v.as_bool()) {
        note.pinned = v;
    }
    if let Some(v) = payload.get("imported_notion_page_id").and_then(|v| v.as_str()) {
        note.imported_notion_page_id = Some(v.to_string());
    }
    if let Some(v) = payload.get("chat_sessions") {
        if let Ok(chats) = serde_json::from_value::<Vec<PopupChatSession>>(v.clone()) {
            merge_chats.extend(chats);
        }
    }
}

pub fn build_provider(settings: &AppSettings) -> Result<Option<Box<dyn SyncProvider>>, String> {
    let provider_id = normalize_provider_id(&settings.sync_provider);
    if provider_id == "none" {
        return Ok(None);
    }
  if !is_provider_configured(&provider_id, &settings.sync_values) {
        return Err("同期プロバイダが未設定です。".to_string());
    }
    let (secret_values, _) = load_provider_secrets(&provider_id)?;
    build(&provider_id, &settings.sync_values, &secret_values)
}

pub fn sync_configured(settings: &AppSettings) -> bool {
    let provider_id = normalize_provider_id(&settings.sync_provider);
    provider_id != "none" && is_provider_configured(&provider_id, &settings.sync_values)
}

#[derive(Clone, serde::Serialize)]
pub struct SyncConfigResponse {
    pub provider: String,
    pub values: BTreeMap<String, String>,
    pub secrets_set: BTreeMap<String, bool>,
    pub cloud_only_mode: bool,
    pub last_sync_at: Option<String>,
    pub last_error: Option<String>,
}

pub fn read_sync_config(settings: &AppSettings) -> Result<SyncConfigResponse, String> {
    let provider_id = normalize_provider_id(&settings.sync_provider);
    let (_, secrets_set) = load_provider_secrets(&provider_id)?;
    let last_sync_at = storage::kv_get("last_sync_at")?.filter(|s| !s.trim().is_empty());
    let last_error = storage::kv_get("last_sync_error")?.filter(|s| !s.trim().is_empty());
    Ok(SyncConfigResponse {
        provider: provider_id,
        values: settings.sync_values.clone(),
        secrets_set,
        cloud_only_mode: settings.cloud_only_mode,
        last_sync_at,
        last_error,
    })
}

fn note_chat_sessions_for(
    sessions: &[PopupChatSession],
    note_id: &str,
) -> Vec<PopupChatSession> {
    let scope_key = format!("note:{note_id}");
    sessions
        .iter()
        .filter(|s| s.scope_key == scope_key && !s.messages.is_empty())
        .cloned()
        .collect()
}

pub fn merge_note_chat_sessions(
    existing: &mut Vec<PopupChatSession>,
    note_id: &str,
    incoming: Vec<PopupChatSession>,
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
            let ord = compare_timestamps(&sess.updated_at, &cur.updated_at);
            let incoming_newer = ord == std::cmp::Ordering::Greater
                || (ord == std::cmp::Ordering::Equal && sess.messages.len() > cur.messages.len())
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
        existing.sort_by(|a, b| {
            compare_timestamps(&b.updated_at, &a.updated_at).then_with(|| a.id.cmp(&b.id))
        });
        if existing.len() > 100 {
            existing.truncate(100);
        }
    }
    changed
}

pub struct SyncEngine {
    debounce_gen: Arc<AtomicU64>,
}

impl Default for SyncEngine {
    fn default() -> Self {
        Self {
            debounce_gen: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl SyncEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn schedule_debounced<F>(&self, run: F)
    where
        F: FnOnce() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + 'static,
    {
        let gen = self.debounce_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let debounce = Arc::clone(&self.debounce_gen);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(SYNC_DEBOUNCE_SECS)).await;
            if debounce.load(Ordering::SeqCst) != gen {
                return;
            }
            run().await;
        });
    }

    pub fn spawn_interval_loop<F>(&self, run: F)
    where
        F: Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync + 'static,
    {
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(SYNC_INTERVAL_SECS)).await;
                run().await;
            }
        });
    }
}

pub(crate) fn cloud_only_note_needs_hydration(note: &Note) -> bool {
    note.storage_mode == "cloud_only"
        && (note.summary.trim().is_empty() || note.segments.is_empty())
}

async fn hydrate_cloud_only_note_with_provider(
    note: &mut Note,
    provider: &dyn SyncProvider,
    popup_chat_sessions: &mut Vec<PopupChatSession>,
) -> Result<(), String> {
    if !cloud_only_note_needs_hydration(note) {
        return Ok(());
    }
    let remote = provider
        .fetch_note(&note.id)
        .await?
        .ok_or_else(|| "クラウド上にノートが見つかりません。".to_string())?;
    let mut chats = Vec::new();
    apply_remote_payload(note, &remote.payload, &mut chats);
    merge_note_chat_sessions(popup_chat_sessions, &note.id, chats);
    Ok(())
}

pub async fn hydrate_cloud_only_note(
    note: &mut Note,
    settings: &AppSettings,
    popup_chat_sessions: &mut Vec<PopupChatSession>,
) -> Result<(), String> {
    if !cloud_only_note_needs_hydration(note) {
        return Ok(());
    }
    let Some(provider) = build_provider(settings)? else {
        return Err("クラウド同期が未設定のため、ノート本文を取得できません。".to_string());
    };
    hydrate_cloud_only_note_with_provider(note, provider.as_ref(), popup_chat_sessions).await
}

pub async fn fetch_cloud_note(
    note_id: &str,
    settings: &AppSettings,
) -> Result<(Note, Vec<PopupChatSession>), String> {
    let provider = build_provider(settings)?
        .ok_or_else(|| "クラウド同期が未設定です。".to_string())?;
    let remote = provider
        .fetch_note(note_id)
        .await?
        .ok_or_else(|| "クラウド上にノートが見つかりません。".to_string())?;
    let mut note = Note {
        id: note_id.to_string(),
        title: String::new(),
        created_at: remote.updated_at.clone(),
        updated_at: remote.updated_at,
        duration_sec: 0,
        folder_id: "personal".to_string(),
        tags: Vec::new(),
        participants: Vec::new(),
        manual_notes: String::new(),
        segments: Vec::new(),
        summary: String::new(),
        decisions: Vec::new(),
        action_items: Vec::new(),
        follow_up_draft: String::new(),
        asr_model_id: String::new(),
        asr_provider_label: String::new(),
        language: settings.language.clone(),
        diarization_supported: false,
        sync: Default::default(),
        audio_path: None,
        audio_encrypted: false,
        storage_mode: "cloud_only".to_string(),
        pinned: false,
        summary_history: Vec::new(),
        transcribe_pending: false,
        remote_recording: None,
        imported_notion_page_id: None,
    };
    let mut chats = Vec::new();
    apply_remote_payload(&mut note, &remote.payload, &mut chats);
    Ok((note, chats))
}

pub struct SyncCycleResult {
    pub snapshot: AppDataSnapshot,
    pub last_sync_at: Option<String>,
    pub last_error: Option<String>,
    pub changed: bool,
}

fn initialized_schemas() -> &'static Mutex<HashSet<String>> {
    static SCHEMAS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    SCHEMAS.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn invalidate_schema_cache() {
    initialized_schemas()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    LAST_MANIFEST_CHECK_MS.store(0, Ordering::Relaxed);
    super::v2::invalidate_handshake_cache();
}

/// ハッシュ化された非機密設定からスキーマ初期化キャッシュキーを生成する（トークン類は含めない）。
fn schema_cache_key(settings: &AppSettings) -> String {
    use sha2::{Digest, Sha256};
    let provider_id = normalize_provider_id(&settings.sync_provider);
    let mut hasher = Sha256::new();
    hasher.update(provider_id.as_bytes());
    hasher.update([0u8]);
    for (k, v) in &settings.sync_values {
        hasher.update(k.as_bytes());
        hasher.update(*b"=");
        hasher.update(v.as_bytes());
        hasher.update([0u8]);
    }
    format!("{:x}", hasher.finalize())
}

fn is_no_such_table_error(err: &str) -> bool {
    err.to_ascii_lowercase().contains("no such table")
}

async fn ensure_schema_cached(
    cache: &Mutex<HashSet<String>>,
    schema_key: &str,
    provider: &dyn SyncProvider,
) -> Result<(), String> {
    let already = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(schema_key);
    if already {
        return Ok(());
    }
    provider.ensure_schema().await?;
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(schema_key.to_string());
    Ok(())
}

async fn run_with_schema_retry<T, F, Fut>(
    cache: &Mutex<HashSet<String>>,
    schema_key: &str,
    provider: &dyn SyncProvider,
    mut op: F,
) -> Result<T, String>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, String>>,
{
    match op().await {
        Ok(val) => Ok(val),
        Err(err) if is_no_such_table_error(&err) => {
            cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(schema_key);
            provider.ensure_schema().await?;
            cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(schema_key.to_string());
            op().await
        }
        Err(err) => Err(err),
    }
}

fn compute_chats_fingerprint(
    chat_history: &[ChatHistoryItem],
    popup_chat_sessions: &[PopupChatSession],
) -> String {
    let mut chat_fp =
        String::with_capacity((chat_history.len() + popup_chat_sessions.len()) * 40);
    for item in chat_history {
        chat_fp.push_str("history:");
        chat_fp.push_str(&item.id);
        chat_fp.push('|');
        chat_fp.push_str(&item.timestamp);
        chat_fp.push(';');
    }
    for session in popup_chat_sessions {
        chat_fp.push_str("popup:");
        chat_fp.push_str(&session.id);
        chat_fp.push('|');
        chat_fp.push_str(&session.updated_at);
        chat_fp.push(';');
    }
    chat_fp
}

pub fn sync_cycle_mutex() -> &'static tokio::sync::Mutex<()> {
    static SYNC_CYCLE_MUTEX: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    SYNC_CYCLE_MUTEX.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn sync_rerun_requested() -> &'static AtomicBool {
    static RERUN_REQUESTED: AtomicBool = AtomicBool::new(false);
    &RERUN_REQUESTED
}

fn sync_done_notify() -> &'static tokio::sync::Notify {
    static DONE_NOTIFY: OnceLock<tokio::sync::Notify> = OnceLock::new();
    DONE_NOTIFY.get_or_init(tokio::sync::Notify::new)
}

async fn run_coalesced_leader<T, F, Fut>(
    guard: tokio::sync::MutexGuard<'_, ()>,
    rerun_requested: &AtomicBool,
    done_notify: &tokio::sync::Notify,
    mut op: F,
) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = (T, bool)>,
{
    let result = loop {
        rerun_requested.store(false, Ordering::SeqCst);
        let (res, allow_rerun) = op().await;
        let requested = rerun_requested.swap(false, Ordering::SeqCst);
        if !allow_rerun || !requested {
            break res;
        }
    };
    drop(guard);
    done_notify.notify_waiters();
    result
}

async fn run_coalesced<T, F, Fut>(
    mutex: &tokio::sync::Mutex<()>,
    rerun_requested: &AtomicBool,
    done_notify: &tokio::sync::Notify,
    op: F,
) -> Option<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = (T, bool)>,
{
    let mut notified = std::pin::pin!(done_notify.notified());
    notified.as_mut().enable();

    if let Ok(guard) = mutex.try_lock() {
        return Some(run_coalesced_leader(guard, rerun_requested, done_notify, op).await);
    }

    rerun_requested.store(true, Ordering::SeqCst);
    // Re-check once in case the previous leader dropped the guard before we set the flag.
    if let Ok(guard) = mutex.try_lock() {
        return Some(run_coalesced_leader(guard, rerun_requested, done_notify, op).await);
    }

    notified.await;
    None
}

fn mark_push_batch_failed(
    guard: &mut AppDataSnapshot,
    push_batch: &[RemoteNote],
    pushed_local_updated_at: &HashMap<String, String>,
    err: &str,
    active_recording_note_id: Option<&str>,
    protected_note_ids: Option<&HashSet<String>>,
) -> bool {
    let mut changed = false;
    let batch_ids: HashSet<&str> = push_batch
        .iter()
        .filter(|r| !r.deleted)
        .map(|r| r.id.as_str())
        .collect();
    for note in &mut guard.notes {
        if !batch_ids.contains(note.id.as_str()) {
            continue;
        }
        let Some(pushed_ts) = pushed_local_updated_at.get(&note.id) else {
            continue;
        };
        if note.updated_at != *pushed_ts {
            continue;
        }
        if is_note_protected(&note.id, active_recording_note_id, protected_note_ids) {
            continue;
        }
        let is_dirty = matches!(note.sync.status.as_str(), "local" | "pending" | "failed");
        if !is_dirty {
            continue;
        }
        mark_sync_failed(note, err.to_string());
        changed = true;
    }
    changed
}

#[allow(clippy::too_many_arguments)]
fn apply_sync_changes(
    guard: &mut AppDataSnapshot,
    settings: &AppSettings,
    local_device_id: &str,
    push_batch: &[RemoteNote],
    pushed_local_updated_at: &HashMap<String, String>,
    push_outcome: &PushBatchOutcome,
    pulled: Vec<RemoteNote>,
    pulled_chats: Vec<RemoteChatRecord>,
    presences: Option<Vec<PresenceInfo>>,
    active_recording_note_id: Option<&str>,
    protected_note_ids: Option<&HashSet<String>>,
) -> bool {
    let mut merged_chats: HashMap<String, Vec<PopupChatSession>> = HashMap::new();
    let mut did_change = false;
    let now_synced = utc_now_rfc3339();
    let pushed_ok: HashSet<&str> = push_outcome.pushed_ids.iter().map(String::as_str).collect();
    let push_failed_map: HashMap<&str, &str> = push_outcome
        .failed
        .iter()
        .map(|(id, err)| (id.as_str(), err.as_str()))
        .collect();
    let push_conflict_map: HashMap<&str, &PushConflict> = push_outcome
        .conflicts
        .iter()
        .map(|c| (c.id.as_str(), c))
        .collect();
    let mut deferred_stale_without_server_note: HashSet<String> = HashSet::new();
    let mut pulled_applied_ids: HashSet<String> = HashSet::new();

    for note in &mut guard.notes {
        let Some(pushed_ts) = pushed_local_updated_at.get(&note.id) else {
            continue;
        };
        if note.updated_at != *pushed_ts {
            // Note was edited while push was in flight; keep pending and never strip its body.
            continue;
        }
        if is_note_protected(&note.id, active_recording_note_id, protected_note_ids) {
            // Never mark synced or strip body while this note is actively recording or transcribing.
            continue;
        }
        let is_dirty = note.sync.status == "local"
            || note.sync.status == "pending"
            || note.sync.status == "failed";
        if !is_dirty {
            continue;
        }
        if let Some(err) = push_failed_map.get(note.id.as_str()) {
            mark_sync_failed(note, (*err).to_string());
            did_change = true;
            continue;
        }
        if let Some(conflict) = push_conflict_map.get(note.id.as_str()) {
            // Conflicts must NEVER mark synced or strip cloud_only body/audio.
            if conflict.reason == "empty_segments_overwrite" {
                if let Some(ref server_note) = conflict.server_note {
                    if !server_note.deleted {
                        let mut chats = Vec::new();
                        apply_remote_payload(note, &server_note.payload, &mut chats);
                        if !chats.is_empty() {
                            merged_chats.insert(note.id.clone(), chats);
                        }
                    }
                }
                mark_sync_failed(note, EMPTY_SEGMENTS_OVERWRITE_ERR.to_string());
                did_change = true;
            } else if let Some(ref server_note) = conflict.server_note {
                if !server_note.deleted {
                    let mut chats = Vec::new();
                    apply_remote_payload(note, &server_note.payload, &mut chats);
                    if !chats.is_empty() {
                        merged_chats.insert(note.id.clone(), chats);
                    }
                    mark_sync_failed(note, STALE_CONFLICT_MERGED_ERR.to_string());
                } else {
                    mark_sync_failed(
                        note,
                        "サーバー側で削除済みのノートと競合しました".to_string(),
                    );
                }
                did_change = true;
            } else if conflict.reason == "stale_timestamp" {
                // Defer until `pulled` runs so a newer pulled copy isn't overwritten with failed.
                deferred_stale_without_server_note.insert(note.id.clone());
            } else {
                mark_sync_failed(
                    note,
                    format!("同期競合が発生しました ({})", conflict.reason),
                );
                did_change = true;
            }
            continue;
        }
        if let Some(pushed_remote) = push_batch
            .iter()
            .find(|r| r.id == note.id && !r.deleted && pushed_ok.contains(r.id.as_str()))
        {
            if compare_timestamps(&pushed_remote.updated_at, &note.updated_at)
                == std::cmp::Ordering::Greater
            {
                note.updated_at = pushed_remote.updated_at.clone();
            }
            note.sync.status = "synced".to_string();
            note.sync.error = None;
            note.sync.last_synced_at = Some(now_synced.clone());
            clear_sync_retry(note);
            if settings.cloud_only_mode && sync_configured(settings) {
                strip_cloud_only_local_body(note);
            }
            did_change = true;
        }
    }

    // Mark pushed local tombstones as synced so they are not re-pushed on every cycle.
    for deleted_rec in &mut guard.deleted_notes {
        if deleted_rec.synced {
            continue;
        }
        let pushed_match = push_batch.iter().any(|r| {
            r.deleted
                && r.id == deleted_rec.note_id
                && r.updated_at == deleted_rec.deleted_at
                && pushed_ok.contains(r.id.as_str())
        });
        if pushed_match {
            deleted_rec.synced = true;
            did_change = true;
        }
    }

    for remote in pulled {
        if remote.deleted {
            if is_note_protected(&remote.id, active_recording_note_id, protected_note_ids) {
                continue;
            }
            let mut removed_notion_page_id = None;
            if let Some(local) = guard.notes.iter().find(|n| n.id == remote.id) {
                let ord = compare_timestamps(&remote.updated_at, &local.updated_at);
                let local_unsynced = matches!(
                    local.sync.status.as_str(),
                    "local" | "pending" | "failed"
                );
                if ord == std::cmp::Ordering::Less
                    || (local_unsynced && ord == std::cmp::Ordering::Equal)
                {
                    continue;
                }
                removed_notion_page_id = local.imported_notion_page_id.clone();
            }
            let notes_before = guard.notes.len();
            guard.notes.retain(|n| n.id != remote.id);
            if guard.notes.len() != notes_before {
                did_change = true;
            }
            // Keep a synced tombstone in snapshot.deleted_notes so the React UI removes
            // remotely deleted notes immediately without causing an echo re-push loop.
            if let Some(existing_tomb) = guard
                .deleted_notes
                .iter_mut()
                .find(|d| d.note_id == remote.id)
            {
                let ord = compare_timestamps(&remote.updated_at, &existing_tomb.deleted_at);
                if ord == std::cmp::Ordering::Greater
                    || (ord == std::cmp::Ordering::Equal && !existing_tomb.synced)
                {
                    existing_tomb.deleted_at = remote.updated_at.clone();
                    existing_tomb.synced = true;
                    did_change = true;
                }
            } else {
                guard.deleted_notes.push(crate::models::DeletedNoteRecord {
                    note_id: remote.id.clone(),
                    notion_page_id: removed_notion_page_id,
                    deleted_at: remote.updated_at.clone(),
                    synced: true,
                });
                did_change = true;
            }
            continue;
        }
        if let Some(existing) = guard.notes.iter_mut().find(|n| n.id == remote.id) {
            if is_note_protected(&existing.id, active_recording_note_id, protected_note_ids) {
                continue;
            }
            let is_conflict = push_conflict_map.contains_key(existing.id.as_str());
            let is_deferred_stale = deferred_stale_without_server_note.contains(&existing.id);
            if is_conflict && !is_deferred_stale {
                // Keep the conflict state and never strip body in the same cycle.
                continue;
            }
            if !should_apply_remote_note(existing, &remote) {
                continue;
            }
            let mut chats = Vec::new();
            apply_remote_payload(existing, &remote.payload, &mut chats);
            if !chats.is_empty() {
                merged_chats.insert(existing.id.clone(), chats);
            }
            existing.sync.status = "synced".to_string();
            existing.sync.error = None;
            existing.sync.last_synced_at = Some(remote.updated_at.clone());
            clear_sync_retry(existing);
            if is_deferred_stale {
                pulled_applied_ids.insert(existing.id.clone());
            } else if settings.cloud_only_mode {
                strip_cloud_only_local_body(existing);
            }
            did_change = true;
        } else {
            if let Some(tomb) = guard.deleted_notes.iter().find(|d| d.note_id == remote.id) {
                if !tomb.synced
                    && compare_timestamps(&tomb.deleted_at, &remote.updated_at)
                        == std::cmp::Ordering::Greater
                {
                    // Local unsynced delete is newer than the pulled note; don't resurrect it.
                    continue;
                }
                if compare_timestamps(&remote.updated_at, &tomb.deleted_at)
                    != std::cmp::Ordering::Less
                {
                    // Server restored or re-created this note with a newer timestamp.
                    guard.deleted_notes.retain(|d| d.note_id != remote.id);
                }
            }
            let mut note = Note {
                id: remote.id.clone(),
                title: String::new(),
                created_at: remote.updated_at.clone(),
                updated_at: remote.updated_at.clone(),
                duration_sec: 0,
                folder_id: "personal".to_string(),
                tags: Vec::new(),
                participants: Vec::new(),
                manual_notes: String::new(),
                segments: Vec::new(),
                summary: String::new(),
                decisions: Vec::new(),
                action_items: Vec::new(),
                follow_up_draft: String::new(),
                asr_model_id: settings.active_asr_model_id.clone(),
                asr_provider_label: String::new(),
                language: settings.language.clone(),
                diarization_supported: false,
                sync: Default::default(),
                audio_path: None,
                audio_encrypted: false,
                storage_mode: if settings.cloud_only_mode {
                    "cloud_only".to_string()
                } else {
                    "local".to_string()
                },
                pinned: false,
                summary_history: Vec::new(),
                transcribe_pending: false,
                remote_recording: None,
                imported_notion_page_id: None,
            };
            let mut chats = Vec::new();
            apply_remote_payload(&mut note, &remote.payload, &mut chats);
            if settings.cloud_only_mode {
                strip_cloud_only_local_body(&mut note);
            }
            note.sync.status = "synced".to_string();
            note.sync.last_synced_at = Some(remote.updated_at.clone());
            if !chats.is_empty() {
                merged_chats.insert(note.id.clone(), chats);
            }
            guard.notes.push(note);
            did_change = true;
        }
    }

    for id in deferred_stale_without_server_note {
        if pulled_applied_ids.contains(&id) {
            continue;
        }
        if is_note_protected(&id, active_recording_note_id, protected_note_ids) {
            continue;
        }
        if let Some(note) = guard.notes.iter_mut().find(|n| n.id == id) {
            if pushed_local_updated_at.get(&id).map(String::as_str)
                == Some(note.updated_at.as_str())
            {
                mark_sync_failed(note, STALE_CONFLICT_RETRY_ERR.to_string());
                did_change = true;
            }
        }
    }

    for (note_id, chats) in merged_chats {
        if merge_note_chat_sessions(&mut guard.popup_chat_sessions, &note_id, chats) {
            did_change = true;
        }
    }

    // notelet_chats テーブルから取得したチャット履歴・全ポップアップチャットをマージ
    if !pulled_chats.is_empty() {
        let mut chats_changed = false;
        let mut history_by_id: HashMap<String, ChatHistoryItem> = guard
            .chat_history
            .iter()
            .cloned()
            .map(|h| (h.id.clone(), h))
            .collect();
        let mut popup_by_id: HashMap<String, PopupChatSession> = guard
            .popup_chat_sessions
            .iter()
            .cloned()
            .map(|s| (s.id.clone(), s))
            .collect();

        for rec in pulled_chats {
            if rec.deleted {
                if rec.kind == "history" {
                    let raw_id = rec.id.strip_prefix("history:").unwrap_or(&rec.id);
                    if history_by_id.remove(raw_id).is_some() {
                        chats_changed = true;
                    }
                } else if rec.kind == "popup" {
                    let raw_id = rec.id.strip_prefix("popup:").unwrap_or(&rec.id);
                    if popup_by_id.remove(raw_id).is_some() {
                        chats_changed = true;
                    }
                }
                continue;
            }
            if rec.kind == "history" {
                if let Ok(item) = serde_json::from_value::<ChatHistoryItem>(rec.payload) {
                    if let std::collections::hash_map::Entry::Vacant(e) =
                        history_by_id.entry(item.id.clone())
                    {
                        e.insert(item);
                        chats_changed = true;
                    }
                }
            } else if rec.kind == "popup" {
                if let Ok(session) = serde_json::from_value::<PopupChatSession>(rec.payload) {
                    match popup_by_id.get(&session.id) {
                        Some(cur)
                            if cur.messages.len() > session.messages.len()
                                || (cur.messages.len() == session.messages.len()
                                    && compare_timestamps(&cur.updated_at, &session.updated_at)
                                        != std::cmp::Ordering::Less) => {}
                        _ => {
                            popup_by_id.insert(session.id.clone(), session);
                            chats_changed = true;
                        }
                    }
                }
            }
        }

        if chats_changed {
            let mut next_history: Vec<ChatHistoryItem> = history_by_id.into_values().collect();
            next_history.sort_by(|a, b| compare_timestamps(&b.timestamp, &a.timestamp));
            next_history.truncate(200);
            guard.chat_history = next_history;

            let mut next_popups: Vec<PopupChatSession> = popup_by_id.into_values().collect();
            next_popups.sort_by(|a, b| compare_timestamps(&b.updated_at, &a.updated_at));
            next_popups.truncate(100);
            guard.popup_chat_sessions = next_popups;
            did_change = true;
        }
    }

    if let Some(presences) = presences {
        for note in &mut guard.notes {
            let peer = presences
                .iter()
                .find(|p| p.note_id == note.id)
                .filter(|p| presence_visible_to_peer(p, local_device_id, Utc::now()));
            let next_rr = peer.map(|p| RemoteRecordingInfo {
                device_id: p.device_id.clone(),
                device_name: p.device_name.clone(),
                note_id: p.note_id.clone(),
                heartbeat_at: p.heartbeat_at.clone(),
            });
            if note.remote_recording != next_rr {
                note.remote_recording = next_rr;
                did_change = true;
            }
        }
    }

    if did_change {
        guard
            .notes
            .sort_by(|a, b| compare_timestamps(&b.created_at, &a.created_at));
    }
    did_change
}

async fn reconcile_manifest_missing_notes(
    provider: &dyn SyncProvider,
    notes_snapshot: &[Note],
    deleted_notes: &[crate::models::DeletedNoteRecord],
    pulled: &mut Vec<RemoteNote>,
    cursor: Option<&str>,
    last_check_ms: &AtomicU64,
    force_manifest: bool,
) -> usize {
    let now_ms = Utc::now().timestamp_millis().max(0) as u64;
    let last_ms = last_check_ms.load(Ordering::Relaxed);
    let due = force_manifest
        || cursor.is_none()
        || last_ms == 0
        || now_ms.saturating_sub(last_ms) >= MANIFEST_CHECK_INTERVAL_MS;
    if !due {
        return 0;
    }

    let manifest = match provider.pull_manifest().await {
        Ok(Some(m)) => m,
        Ok(None) => {
            last_check_ms.store(now_ms, Ordering::Relaxed);
            return 0;
        }
        Err(err) => {
            eprintln!("[notelet] sync pull_manifest failed: {err}");
            return 0;
        }
    };

    let mut known_ids: HashSet<&str> = notes_snapshot.iter().map(|n| n.id.as_str()).collect();
    known_ids.extend(deleted_notes.iter().map(|d| d.note_id.as_str()));
    known_ids.extend(pulled.iter().map(|r| r.id.as_str()));

    let mut seen_missing = HashSet::new();
    let mut missing_ids: Vec<String> = Vec::new();
    for item in manifest.items {
        if item.deleted || known_ids.contains(item.id.as_str()) {
            continue;
        }
        if seen_missing.insert(item.id.clone()) {
            missing_ids.push(item.id);
        }
    }

    let has_more_missing = missing_ids.len() > MANIFEST_FETCH_CAP;
    let mut fetched = 0usize;
    let mut had_error = false;
    for id in missing_ids.into_iter().take(MANIFEST_FETCH_CAP) {
        match provider.fetch_note(&id).await {
            Ok(Some(note)) => {
                if !note.deleted {
                    pulled.push(note);
                    fetched += 1;
                }
            }
            Ok(None) => {}
            Err(err) => {
                had_error = true;
                eprintln!("[notelet] sync manifest fetch_note failed for {id}: {err}");
            }
        }
    }

    if !has_more_missing && !had_error {
        last_check_ms.store(now_ms, Ordering::Relaxed);
    }
    fetched
}

pub async fn run_sync_cycle(
    data: &Arc<Mutex<AppDataSnapshot>>,
    active_recording_note_id: Option<&Mutex<Option<String>>>,
    device_id: &str,
    device_name: &str,
) -> Result<SyncCycleResult, String> {
    run_sync_cycle_with_options(
        data,
        active_recording_note_id,
        None,
        device_id,
        device_name,
        false,
    )
    .await
}

pub async fn run_sync_cycle_with_options(
    data: &Arc<Mutex<AppDataSnapshot>>,
    active_recording_note_id: Option<&Mutex<Option<String>>>,
    sync_protection: Option<&SyncProtectionMap>,
    device_id: &str,
    device_name: &str,
    force_manifest: bool,
) -> Result<SyncCycleResult, String> {
    let coalesced = run_coalesced(
        sync_cycle_mutex(),
        sync_rerun_requested(),
        sync_done_notify(),
        || async {
            let res = run_sync_cycle_once(
                data,
                active_recording_note_id,
                sync_protection,
                device_id,
                device_name,
                force_manifest,
            )
            .await;
            let allow_rerun = res.is_ok();
            (res, allow_rerun)
        },
    )
    .await;

    match coalesced {
        Some(res) => res,
        None => {
            let snap = data.lock().unwrap_or_else(|e| e.into_inner()).clone();
            Ok(SyncCycleResult {
                snapshot: snap,
                last_sync_at: storage::kv_get("last_sync_at")
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty()),
                last_error: storage::kv_get("last_sync_error")
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty()),
                changed: false,
            })
        }
    }
}

async fn run_sync_cycle_once(
    data: &Arc<Mutex<AppDataSnapshot>>,
    active_recording_note_id: Option<&Mutex<Option<String>>>,
    sync_protection: Option<&SyncProtectionMap>,
    device_id: &str,
    device_name: &str,
    force_manifest: bool,
) -> Result<SyncCycleResult, String> {
    let (settings, folders, popup_chat_sessions, chat_history, deleted_notes, notes_snapshot) = {
        let guard = data.lock().unwrap_or_else(|e| e.into_inner());
        (
            guard.settings.clone(),
            guard.folders.clone(),
            guard.popup_chat_sessions.clone(),
            guard.chat_history.clone(),
            guard.deleted_notes.clone(),
            guard.notes.clone(),
        )
    };

    let provider_id = normalize_provider_id(&settings.sync_provider);
    if provider_id == "none" {
        let mut changed = false;
        for note in &mut data.lock().unwrap_or_else(|e| e.into_inner()).notes {
            if note.sync.status == "pending" || note.sync.status == "failed" {
                note.sync.status = "local".to_string();
                changed = true;
            }
        }
        let snap = data.lock().unwrap_or_else(|e| e.into_inner()).clone();
        return Ok(SyncCycleResult {
            snapshot: snap,
            last_sync_at: storage::kv_get("last_sync_at")?.filter(|s| !s.trim().is_empty()),
            last_error: None,
            changed,
        });
    }

    if provider_id == super::tailscale::PROVIDER_ID {
        if !is_provider_configured(&provider_id, &settings.sync_values) {
            let e = "同期プロバイダが未設定です。".to_string();
            let _ = storage::kv_set("last_sync_error", &e);
            return Err(e);
        }
        let (secret_values, _) = load_provider_secrets(&provider_id).inspect_err(|e| {
            let _ = storage::kv_set("last_sync_error", e);
        })?;
        let ts_provider =
            super::tailscale::TailscaleServerProvider::from_config(&settings.sync_values, &secret_values)
                .inspect_err(|e| {
                    let _ = storage::kv_set("last_sync_error", e);
                })?;
        match super::v2::probe_handshake_cached(&ts_provider, force_manifest).await {
            Ok(Some(_handshake)) => {
                return run_sync_cycle_v2(
                    &ts_provider,
                    data,
                    active_recording_note_id,
                    sync_protection,
                    device_id,
                    device_name,
                )
                .await;
            }
            Ok(None) => {
                // Legacy v1 server (404/405): fall back seamlessly to v1 sync below.
            }
            Err(e) => {
                let redacted = ts_provider.sanitize(e);
                let _ = storage::kv_set("last_sync_error", &redacted);
                return Err(redacted);
            }
        }
    }

    let provider = match build_provider(&settings) {
        Ok(Some(p)) => p,
        Ok(None) => {
            return Err("同期プロバイダが未設定です。".to_string());
        }
        Err(e) => {
            let _ = storage::kv_set("last_sync_error", &e);
            return Err(e);
        } // keep explicit return for clarity
    };

    let schema_key = schema_cache_key(&settings);
    let schema_cache = initialized_schemas();
    if let Err(ref e) = ensure_schema_cached(schema_cache, &schema_key, provider.as_ref()).await {
        let _ = storage::kv_set("last_sync_error", e);
        return Err(e.clone());
    }

    let folder_name = |folder_id: &str| -> String {
        folders
            .iter()
            .find(|f| f.id == folder_id)
            .map(|f| f.name.clone())
            .unwrap_or_else(|| "一般".to_string())
    };

    let mut push_batch: Vec<RemoteNote> = Vec::new();
    let mut pushed_local_updated_at: HashMap<String, String> = HashMap::new();
    let mut fetch_failed: Vec<(String, String)> = Vec::new();

    let protected_before_push = sync_protection.map(SyncProtectionMap::snapshot_active);
    let active_rec_before_push = active_recording_note_id
        .and_then(|m| m.lock().unwrap_or_else(|e| e.into_inner()).clone());

    for note in &notes_snapshot {
        if is_note_protected(
            &note.id,
            active_rec_before_push.as_deref(),
            protected_before_push.as_ref(),
        ) {
            continue;
        }
        let status = note.sync.status.as_str();
        let due = status == "local"
            || status == "pending"
            || (status == "failed" && sync_retry_is_due(note));
        if !due {
            continue;
        }
        let chats = note_chat_sessions_for(&popup_chat_sessions, &note.id);
        let fname = folder_name(&note.folder_id);
        if is_stripped_cloud_only_note(note)
            || (note.sync.last_synced_at.is_some()
                && note.segments.is_empty()
                && !note_body_is_empty(note))
        {
            // Fetch remote full body first so local metadata/renames/partial summaries never wipe cloud content.
            match resolve_stripped_cloud_only_action(
                schema_cache,
                &schema_key,
                provider.as_ref(),
                note,
                device_id,
                &fname,
                &chats,
            )
            .await
            {
                StrippedCloudOnlyAction::Push(merged) => {
                    pushed_local_updated_at.insert(note.id.clone(), note.updated_at.clone());
                    push_batch.push(merged);
                }
                StrippedCloudOnlyAction::Failed(err) => {
                    pushed_local_updated_at.insert(note.id.clone(), note.updated_at.clone());
                    fetch_failed.push((note.id.clone(), err));
                }
                StrippedCloudOnlyAction::SkipDeleted => {}
            }
            continue;
        }
        if !should_push_note(note) {
            continue;
        }
        let payload = note_sync_payload(note, &fname, &chats);
        pushed_local_updated_at.insert(note.id.clone(), note.updated_at.clone());
        push_batch.push(RemoteNote {
            id: note.id.clone(),
            updated_at: note.updated_at.clone(),
            deleted: false,
            device_id: device_id.to_string(),
            payload,
        });
    }

    for deleted in &deleted_notes {
        if deleted.synced {
            continue;
        }
        push_batch.push(RemoteNote {
            id: deleted.note_id.clone(),
            updated_at: deleted.deleted_at.clone(),
            deleted: true,
            device_id: device_id.to_string(),
            payload: json!({}),
        });
    }

    let mut push_outcome = match run_with_schema_retry(
        schema_cache,
        &schema_key,
        provider.as_ref(),
        || provider.push_notes_partial(&push_batch),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(e) => {
            let active_rec_id = active_recording_note_id
                .and_then(|m| m.lock().unwrap_or_else(|err| err.into_inner()).clone());
            let protected_ids = sync_protection.map(SyncProtectionMap::snapshot_active);
            let did_mark = {
                let mut guard = data.lock().unwrap_or_else(|err| err.into_inner());
                let changed = mark_push_batch_failed(
                    &mut guard,
                    &push_batch,
                    &pushed_local_updated_at,
                    &e,
                    active_rec_id.as_deref(),
                    protected_ids.as_ref(),
                );
                if changed {
                    if let Err(save_err) = storage::save_snapshot(&guard) {
                        eprintln!(
                            "[notelet] sync failed to persist mark_sync_failed snapshot: {save_err}"
                        );
                    }
                }
                changed
            };
            if did_mark {
                if let Err(flush_err) = storage::flush_snapshot_sync_checked() {
                    eprintln!(
                        "[notelet] sync failed to flush mark_sync_failed snapshot: {flush_err}"
                    );
                }
            }
            let _ = storage::kv_set("last_sync_error", &e);
            return Err(e);
        }
    };
    push_outcome.failed.extend(fetch_failed);

    // ローカルに同期済みノートが 0 件の場合はカーソルを使わず全件取得する（他デバイス初回接続時の取りこぼし防止）。
    let has_synced_local = notes_snapshot.iter().any(|n| n.sync.status == "synced");
    let cursor = if has_synced_local {
        storage::kv_get("sync_cursor")?.filter(|s| !s.trim().is_empty())
    } else {
        None
    };
    let (mut pulled, new_cursor) =
        run_with_schema_retry(schema_cache, &schema_key, provider.as_ref(), || {
            provider.pull_notes_since(cursor.clone())
        })
        .await
        .inspect_err(|e| {
            let _ = storage::kv_set("last_sync_error", e);
        })?;

    reconcile_manifest_missing_notes(
        provider.as_ref(),
        &notes_snapshot,
        &deleted_notes,
        &mut pulled,
        cursor.as_deref(),
        &LAST_MANIFEST_CHECK_MS,
        force_manifest,
    )
    .await;

    // チャット履歴（ChatView）およびポップアップチャットセッション（全スコープ）の双方向同期
    let chat_fp = compute_chats_fingerprint(&chat_history, &popup_chat_sessions);
    let prev_chat_fp = storage::kv_get("last_pushed_chats_fp").ok().flatten();
    if prev_chat_fp.as_deref() != Some(chat_fp.as_str()) {
        let mut chat_push_batch: Vec<RemoteChatRecord> =
            Vec::with_capacity(chat_history.len() + popup_chat_sessions.len());
        for item in &chat_history {
            if let Ok(payload) = serde_json::to_value(item) {
                chat_push_batch.push(RemoteChatRecord {
                    id: format!("history:{}", item.id),
                    kind: "history".to_string(),
                    updated_at: item.timestamp.clone(),
                    deleted: false,
                    payload,
                });
            }
        }
        for session in &popup_chat_sessions {
            if let Ok(payload) = serde_json::to_value(session) {
                chat_push_batch.push(RemoteChatRecord {
                    id: format!("popup:{}", session.id),
                    kind: "popup".to_string(),
                    updated_at: session.updated_at.clone(),
                    deleted: false,
                    payload,
                });
            }
        }
        if run_with_schema_retry(schema_cache, &schema_key, provider.as_ref(), || {
            provider.push_chats(&chat_push_batch)
        })
        .await
        .is_ok()
        {
            let _ = storage::kv_set("last_pushed_chats_fp", &chat_fp);
        }
    }
    let pulled_chats =
        run_with_schema_retry(schema_cache, &schema_key, provider.as_ref(), || {
            provider.pull_chats()
        })
        .await
        .unwrap_or_default();

    let presences = if notes_snapshot.is_empty() {
        None
    } else {
        provider.list_presence().await.ok()
    };

    let active_rec_id = active_recording_note_id
        .and_then(|m| m.lock().unwrap_or_else(|e| e.into_inner()).clone());
    let protected_ids = sync_protection.map(SyncProtectionMap::snapshot_active);
    let did_change = {
        let mut guard = data.lock().unwrap_or_else(|e| e.into_inner());
        let changed = apply_sync_changes(
            &mut guard,
            &settings,
            device_id,
            &push_batch,
            &pushed_local_updated_at,
            &push_outcome,
            pulled,
            pulled_chats,
            presences,
            active_rec_id.as_deref(),
            protected_ids.as_ref(),
        );
        if changed {
            storage::save_snapshot(&guard)?;
        }
        changed
    };

    if did_change {
        // Ensure pulled/updated notes are durably committed to SQLite before advancing sync_cursor.
        storage::flush_snapshot_sync_checked().inspect_err(|e| {
            let _ = storage::kv_set("last_sync_error", e);
        })?;
    }

    if let Some(c) = new_cursor {
        if cursor.as_deref() != Some(c.as_str()) {
            let _ = storage::kv_set("sync_cursor", &c);
        }
    }
    let synced_at = utc_now_rfc3339();
    let _ = storage::kv_set("last_sync_at", &synced_at);
    let mut error_items: Vec<(String, String)> = push_outcome.failed.clone();
    for conflict in &push_outcome.conflicts {
        if conflict.reason == "empty_segments_overwrite" {
            error_items.push((conflict.id.clone(), EMPTY_SEGMENTS_OVERWRITE_ERR.to_string()));
        } else if conflict.server_note.is_some() {
            error_items.push((conflict.id.clone(), STALE_CONFLICT_MERGED_ERR.to_string()));
        }
    }
    let partial_error = if error_items.is_empty() {
        let _ = storage::kv_delete("last_sync_error");
        None
    } else {
        let msg = format!(
            "{} 件のノート同期に失敗しました: {}",
            error_items.len(),
            error_items
                .iter()
                .map(|(id, err)| format!("{id}: {err}"))
                .collect::<Vec<_>>()
                .join("; ")
        );
        let _ = storage::kv_set("last_sync_error", &msg);
        Some(msg)
    };

    let snap = data.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Ok(SyncCycleResult {
        snapshot: snap,
        last_sync_at: Some(synced_at),
        last_error: partial_error,
        changed: did_change,
    })
}

fn outbox_retry_is_due(entry: &crate::models::SyncOutboxEntry) -> bool {
    let Some(ref next_at) = entry.next_retry_at else {
        return true;
    };
    DateTime::parse_from_rfc3339(next_at)
        .map(|dt| dt <= Utc::now())
        .unwrap_or(true)
}

fn schedule_next_retry_iso(retry_count: u32) -> String {
    (Utc::now() + chrono::Duration::milliseconds(sync_retry_delay_ms(retry_count)))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn record_outbox_failure(entity_type: &str, entity_id: &str, error: &str) {
    let prev_retry = storage::get_outbox_entry(entity_type, entity_id)
        .ok()
        .flatten()
        .map(|e| e.retry_count)
        .unwrap_or(0);
    let attempts = prev_retry.saturating_add(1);
    let next_at = schedule_next_retry_iso(attempts);
    let _ = storage::update_outbox_retry(
        entity_type,
        entity_id,
        attempts,
        Some(&next_at),
        Some(error),
    );
}

#[derive(Default)]
struct V2PushContext {
    pushed_note_ts: HashMap<String, String>,
    pushed_deleted_note_ts: HashMap<String, String>,
    pushed_entity_fps: HashMap<String, String>,
    pushed_items: Vec<(String, String)>, // (entity_type, id)
    fetch_failed: Vec<(String, String)>,
}

fn enqueue_and_make_change(
    entity_type: &str,
    entity_id: &str,
    op: &str,
    local_rev: u64,
    base_version: Option<u64>,
    updated_at: String,
    payload: Value,
) -> Option<super::v2::V2ChangeInput> {
    let candidate_key = format!("{entity_type}:{entity_id}:{local_rev}:{}", uuid::Uuid::new_v4());
    let entry = crate::models::SyncOutboxEntry {
        entity_type: entity_type.to_string(),
        entity_id: entity_id.to_string(),
        op: op.to_string(),
        local_rev,
        base_version,
        idempotency_key: candidate_key.clone(),
        retry_count: 0,
        next_retry_at: None,
        last_error: None,
        updated_at: updated_at.clone(),
    };
    let effective_key = if storage::enqueue_outbox(&entry).is_ok() {
        if let Ok(Some(saved)) = storage::get_outbox_entry(entity_type, entity_id) {
            if !outbox_retry_is_due(&saved) {
                return None;
            }
            saved.idempotency_key
        } else {
            candidate_key
        }
    } else {
        candidate_key
    };
    Some(super::v2::V2ChangeInput {
        entity_type: entity_type.to_string(),
        id: entity_id.to_string(),
        base_version,
        idempotency_key: Some(effective_key),
        deleted: op == "delete",
        updated_at,
        payload,
    })
}

#[allow(clippy::too_many_arguments)]
fn apply_v2_sync_response(
    guard: &mut AppDataSnapshot,
    settings: &AppSettings,
    base_url: &str,
    local_device_id: &str,
    push_ctx: &V2PushContext,
    resp: &super::v2::V2SyncResponse,
    entity_meta_map: &mut HashMap<String, super::v2::EntitySyncMeta>,
    presences: Option<Vec<PresenceInfo>>,
    active_recording_note_id: Option<&str>,
    protected_note_ids: Option<&HashSet<String>>,
    sanitize_err: &dyn Fn(String) -> String,
) -> (bool, Vec<(String, String)>, bool) {
    use super::v2::{
        apply_v2_chat_change, apply_v2_dictionary_change, apply_v2_folder_change,
        apply_v2_recipe_change, bump_timestamp_after, delete_note_base, entity_meta_map_key,
        load_note_base, remote_payload_to_note, save_note_base, try_auto_merge_note_conflict,
        MergeOutcome, ENTITY_CHAT, ENTITY_DICTIONARY, ENTITY_FOLDER, ENTITY_NOTE, ENTITY_RECIPE,
    };

    let mut did_change = false;
    let mut needs_followup = false;
    let mut error_items: Vec<(String, String)> = push_ctx.fetch_failed.clone();
    let now_synced = utc_now_rfc3339();
    let mut handled_notes_this_cycle: HashSet<String> = HashSet::new();
    let mut merged_chats: HashMap<String, Vec<PopupChatSession>> = HashMap::new();

    // 1. Accepted items
    for acc in &resp.accepted {
        let meta_key = entity_meta_map_key(&acc.entity_type, &acc.id);
        match acc.entity_type.as_str() {
            ENTITY_NOTE => {
                if let Some(pushed_ts) = push_ctx.pushed_note_ts.get(&acc.id) {
                    if let Some(note) = guard.notes.iter_mut().find(|n| n.id == acc.id) {
                        if note.updated_at == *pushed_ts
                            && !is_note_protected(&note.id, active_recording_note_id, protected_note_ids)
                            && matches!(note.sync.status.as_str(), "local" | "pending" | "failed")
                        {
                            if compare_timestamps(&acc.updated_at, &note.updated_at)
                                == std::cmp::Ordering::Greater
                            {
                                note.updated_at = acc.updated_at.clone();
                            }
                            note.sync.remote_version = acc.version;
                            note.sync.status = "synced".to_string();
                            note.sync.error = None;
                            note.sync.last_synced_at = Some(now_synced.clone());
                            clear_sync_retry(note);
                            let _ = save_note_base(note);
                            if settings.cloud_only_mode && sync_configured(settings) {
                                strip_cloud_only_local_body(note);
                            }
                            handled_notes_this_cycle.insert(note.id.clone());
                            did_change = true;
                        }
                    }
                    let _ = storage::remove_outbox(ENTITY_NOTE, &acc.id);
                    let _ = storage::delete_sync_conflict_by_entity(ENTITY_NOTE, &acc.id);
                } else if let Some(del_ts) = push_ctx.pushed_deleted_note_ts.get(&acc.id) {
                    if let Some(rec) = guard
                        .deleted_notes
                        .iter_mut()
                        .find(|d| d.note_id == acc.id && d.deleted_at == *del_ts)
                    {
                        rec.synced = true;
                        did_change = true;
                    }
                    let _ = delete_note_base(&acc.id);
                    let _ = storage::remove_outbox(ENTITY_NOTE, &acc.id);
                    let _ = storage::delete_sync_conflict_by_entity(ENTITY_NOTE, &acc.id);
                }
            }
            ENTITY_FOLDER => {
                if let Some(f) = guard.folders.iter_mut().find(|f| f.id == acc.id) {
                    f.remote_version = acc.version;
                    if !acc.updated_at.is_empty() {
                        f.updated_at = acc.updated_at.clone();
                    }
                    did_change = true;
                }
                if let Some(fp) = push_ctx.pushed_entity_fps.get(&meta_key) {
                    entity_meta_map.insert(
                        meta_key,
                        super::v2::EntitySyncMeta {
                            fp: fp.clone(),
                            version: acc.version,
                        },
                    );
                }
                let _ = storage::remove_outbox(ENTITY_FOLDER, &acc.id);
                let _ = storage::delete_sync_conflict_by_entity(ENTITY_FOLDER, &acc.id);
            }
            ENTITY_RECIPE => {
                if let Some(r) = guard.recipes.iter_mut().find(|r| r.id == acc.id) {
                    r.remote_version = acc.version;
                    if !acc.updated_at.is_empty() {
                        r.updated_at = acc.updated_at.clone();
                    }
                    did_change = true;
                }
                if let Some(fp) = push_ctx.pushed_entity_fps.get(&meta_key) {
                    entity_meta_map.insert(
                        meta_key,
                        super::v2::EntitySyncMeta {
                            fp: fp.clone(),
                            version: acc.version,
                        },
                    );
                }
                let _ = storage::remove_outbox(ENTITY_RECIPE, &acc.id);
                let _ = storage::delete_sync_conflict_by_entity(ENTITY_RECIPE, &acc.id);
            }
            ENTITY_DICTIONARY => {
                if let Some(d) = guard.dictionary.iter_mut().find(|d| d.id == acc.id) {
                    d.remote_version = acc.version;
                    if !acc.updated_at.is_empty() {
                        d.updated_at = acc.updated_at.clone();
                    }
                    did_change = true;
                }
                if let Some(fp) = push_ctx.pushed_entity_fps.get(&meta_key) {
                    entity_meta_map.insert(
                        meta_key,
                        super::v2::EntitySyncMeta {
                            fp: fp.clone(),
                            version: acc.version,
                        },
                    );
                }
                let _ = storage::remove_outbox(ENTITY_DICTIONARY, &acc.id);
                let _ = storage::delete_sync_conflict_by_entity(ENTITY_DICTIONARY, &acc.id);
            }
            ENTITY_CHAT => {
                if let Some(fp) = push_ctx.pushed_entity_fps.get(&meta_key) {
                    entity_meta_map.insert(
                        meta_key,
                        super::v2::EntitySyncMeta {
                            fp: fp.clone(),
                            version: acc.version,
                        },
                    );
                } else {
                    entity_meta_map.remove(&meta_key);
                }
                let _ = storage::remove_outbox(ENTITY_CHAT, &acc.id);
                let _ = storage::delete_sync_conflict_by_entity(ENTITY_CHAT, &acc.id);
            }
            _ => {}
        }
    }

    // 2. Failed items
    for fail in &resp.failed {
        let clean_err = sanitize_err(fail.error.clone());
        record_outbox_failure(&fail.entity_type, &fail.id, &clean_err);
        if fail.entity_type == ENTITY_NOTE {
            if let Some(pushed_ts) = push_ctx.pushed_note_ts.get(&fail.id) {
                if let Some(note) = guard.notes.iter_mut().find(|n| n.id == fail.id) {
                    if note.updated_at == *pushed_ts
                        && !is_note_protected(&note.id, active_recording_note_id, protected_note_ids)
                        && matches!(note.sync.status.as_str(), "local" | "pending" | "failed")
                    {
                        mark_sync_failed(note, clean_err.clone());
                        handled_notes_this_cycle.insert(note.id.clone());
                        did_change = true;
                    }
                }
            }
        }
        error_items.push((format!("{}:{}", fail.entity_type, fail.id), clean_err));
    }

    // 3. Conflicts (3-way auto-merge or persist to sync_conflicts — NEVER silently overwrite!)
    for conflict in &resp.conflicts {
        if conflict.entity_type == ENTITY_NOTE {
            if let Some(pushed_ts) = push_ctx.pushed_note_ts.get(&conflict.id) {
                if let Some(note) = guard.notes.iter_mut().find(|n| n.id == conflict.id) {
                    if note.updated_at != *pushed_ts
                        || is_note_protected(&note.id, active_recording_note_id, protected_note_ids)
                    {
                        continue;
                    }
                    handled_notes_this_cycle.insert(note.id.clone());
                    let remote_note = remote_payload_to_note(
                        &conflict.id,
                        &conflict.updated_at,
                        &conflict.payload,
                        None,
                    );
                    let local_json = serde_json::to_string(note).unwrap_or_else(|_| "{}".to_string());
                    let remote_json = if conflict.deleted {
                        serde_json::json!({ "id": conflict.id, "deleted": true, "updated_at": conflict.updated_at })
                            .to_string()
                    } else {
                        serde_json::to_string(&conflict.payload)
                            .unwrap_or_else(|_| "{}".to_string())
                    };
                    let save_conflict = |reason: &str, user_msg: &str, note: &mut Note| {
                        let rec = crate::models::SyncConflictRecord {
                            id: format!("{}:{}", ENTITY_NOTE, note.id),
                            entity_type: ENTITY_NOTE.to_string(),
                            entity_id: note.id.clone(),
                            reason: reason.to_string(),
                            server_version: conflict.server_version,
                            local_payload: local_json.clone(),
                            remote_payload: remote_json.clone(),
                            local_updated_at: note.updated_at.clone(),
                            remote_updated_at: conflict.updated_at.clone(),
                            created_at: now_synced.clone(),
                        };
                        let _ = storage::upsert_sync_conflict(&rec);
                        let _ = storage::remove_outbox(ENTITY_NOTE, &note.id);
                        note.sync.status = "conflict".to_string();
                        note.sync.remote_version = conflict.server_version;
                        note.sync.error = Some(user_msg.to_string());
                        clear_sync_retry(note);
                    };

                    if conflict.reason == "empty_segments_overwrite" {
                        save_conflict("empty_segments_overwrite", EMPTY_SEGMENTS_OVERWRITE_ERR, note);
                        error_items.push((note.id.clone(), EMPTY_SEGMENTS_OVERWRITE_ERR.to_string()));
                        did_change = true;
                        continue;
                    }
                    if conflict.deleted {
                        let msg = "サーバー側で削除済みのノートと競合しました。競合解決画面で確認してください。";
                        save_conflict("remote_deleted", msg, note);
                        error_items.push((note.id.clone(), msg.to_string()));
                        did_change = true;
                        continue;
                    }

                    let base = load_note_base(&note.id);
                    match try_auto_merge_note_conflict(note, &remote_note, base.as_ref()) {
                        MergeOutcome::Merged(merged_box) => {
                            let mut merged = *merged_box;
                            let next_rev = note.sync.local_rev.saturating_add(1);
                            merged.sync.remote_version = conflict.server_version;
                            merged.sync.local_rev = next_rev;
                            merged.sync.status = "pending".to_string();
                            merged.sync.error = None;
                            clear_sync_retry(&mut merged);
                            merged.updated_at =
                                bump_timestamp_after(&note.updated_at, &conflict.updated_at);
                            let _ = save_note_base(&remote_note);
                            let _ = storage::enqueue_outbox(&crate::models::SyncOutboxEntry {
                                entity_type: ENTITY_NOTE.to_string(),
                                entity_id: merged.id.clone(),
                                op: "upsert".to_string(),
                                local_rev: next_rev,
                                base_version: Some(conflict.server_version),
                                idempotency_key: format!(
                                    "note:{}:{}:{}",
                                    merged.id,
                                    next_rev,
                                    uuid::Uuid::new_v4()
                                ),
                                retry_count: 0,
                                next_retry_at: None,
                                last_error: None,
                                updated_at: merged.updated_at.clone(),
                            });
                            let _ = storage::delete_sync_conflict_by_entity(ENTITY_NOTE, &merged.id);
                            *note = merged;
                            needs_followup = true;
                            did_change = true;
                        }
                        MergeOutcome::NeedsUserResolution { .. } => {
                            let msg = "同期競合が発生しました。競合解決画面で内容を確認してください。";
                            save_conflict(&conflict.reason, msg, note);
                            error_items.push((note.id.clone(), msg.to_string()));
                            did_change = true;
                        }
                    }
                }
            }
            continue;
        }

        // Non-note entity conflict: if content is identical, accept silently; otherwise persist conflict.
        let meta_key = entity_meta_map_key(&conflict.entity_type, &conflict.id);
        let identical = !conflict.deleted
            && match conflict.entity_type.as_str() {
                ENTITY_FOLDER => serde_json::from_value::<crate::models::Folder>(conflict.payload.clone())
                    .ok()
                    .zip(guard.folders.iter().find(|f| f.id == conflict.id))
                    .is_some_and(|(rem, loc)| {
                        super::v2::folder_fingerprint(&rem) == super::v2::folder_fingerprint(loc)
                    }),
                ENTITY_RECIPE => serde_json::from_value::<crate::models::Recipe>(conflict.payload.clone())
                    .ok()
                    .zip(guard.recipes.iter().find(|r| r.id == conflict.id))
                    .is_some_and(|(rem, loc)| {
                        super::v2::recipe_fingerprint(&rem) == super::v2::recipe_fingerprint(loc)
                    }),
                ENTITY_DICTIONARY => serde_json::from_value::<crate::models::DictionaryEntry>(conflict.payload.clone())
                    .ok()
                    .zip(guard.dictionary.iter().find(|d| d.id == conflict.id))
                    .is_some_and(|(rem, loc)| {
                        super::v2::dictionary_fingerprint(&rem)
                            == super::v2::dictionary_fingerprint(loc)
                    }),
                _ => false,
            };
        if identical {
            if let Some(fp) = push_ctx.pushed_entity_fps.get(&meta_key) {
                entity_meta_map.insert(
                    meta_key,
                    super::v2::EntitySyncMeta {
                        fp: fp.clone(),
                        version: conflict.server_version,
                    },
                );
            }
            match conflict.entity_type.as_str() {
                ENTITY_FOLDER => {
                    if let Some(f) = guard.folders.iter_mut().find(|f| f.id == conflict.id) {
                        f.remote_version = conflict.server_version;
                        did_change = true;
                    }
                }
                ENTITY_RECIPE => {
                    if let Some(r) = guard.recipes.iter_mut().find(|r| r.id == conflict.id) {
                        r.remote_version = conflict.server_version;
                        did_change = true;
                    }
                }
                ENTITY_DICTIONARY => {
                    if let Some(d) = guard.dictionary.iter_mut().find(|d| d.id == conflict.id) {
                        d.remote_version = conflict.server_version;
                        did_change = true;
                    }
                }
                _ => {}
            }
            let _ = storage::remove_outbox(&conflict.entity_type, &conflict.id);
            let _ = storage::delete_sync_conflict_by_entity(&conflict.entity_type, &conflict.id);
            continue;
        }

        let local_payload = match conflict.entity_type.as_str() {
            ENTITY_FOLDER => guard
                .folders
                .iter()
                .find(|f| f.id == conflict.id)
                .and_then(|f| serde_json::to_string(f).ok())
                .unwrap_or_else(|| "{}".to_string()),
            ENTITY_RECIPE => guard
                .recipes
                .iter()
                .find(|r| r.id == conflict.id)
                .and_then(|r| serde_json::to_string(r).ok())
                .unwrap_or_else(|| "{}".to_string()),
            ENTITY_DICTIONARY => guard
                .dictionary
                .iter()
                .find(|d| d.id == conflict.id)
                .and_then(|d| serde_json::to_string(d).ok())
                .unwrap_or_else(|| "{}".to_string()),
            _ => "{}".to_string(),
        };
        let remote_payload = if conflict.deleted {
            serde_json::json!({ "id": conflict.id, "deleted": true, "updated_at": conflict.updated_at })
                .to_string()
        } else {
            serde_json::to_string(&conflict.payload).unwrap_or_else(|_| "{}".to_string())
        };
        let rec = crate::models::SyncConflictRecord {
            id: format!("{}:{}", conflict.entity_type, conflict.id),
            entity_type: conflict.entity_type.clone(),
            entity_id: conflict.id.clone(),
            reason: if conflict.deleted {
                "remote_deleted".to_string()
            } else {
                conflict.reason.clone()
            },
            server_version: conflict.server_version,
            local_payload,
            remote_payload,
            local_updated_at: String::new(),
            remote_updated_at: conflict.updated_at.clone(),
            created_at: now_synced.clone(),
        };
        let _ = storage::upsert_sync_conflict(&rec);
        let _ = storage::remove_outbox(&conflict.entity_type, &conflict.id);
        error_items.push((
            format!("{}:{}", conflict.entity_type, conflict.id),
            "同期競合が発生しました".to_string(),
        ));
    }

    // 4. Pulled changes ordered by server_seq ASC (immune to client clock skew!).
    let mut pulled_changes = resp.changes.clone();
    pulled_changes.sort_by_key(|c| c.server_seq);
    for change in &pulled_changes {
        let meta_key = entity_meta_map_key(&change.entity_type, &change.id);
        match change.entity_type.as_str() {
            ENTITY_NOTE => {
                if is_note_protected(&change.id, active_recording_note_id, protected_note_ids) {
                    continue;
                }
                if handled_notes_this_cycle.contains(&change.id) {
                    continue;
                }
                if change.deleted {
                    if let Some(local) = guard.notes.iter().find(|n| n.id == change.id) {
                        if local.sync.status == "conflict" {
                            continue;
                        }
                        if matches!(local.sync.status.as_str(), "local" | "pending" | "failed")
                            && change.version > local.sync.remote_version
                        {
                            // Local unsynced edit collides with remote delete -> record conflict.
                            let local_json =
                                serde_json::to_string(local).unwrap_or_else(|_| "{}".to_string());
                            let rec = crate::models::SyncConflictRecord {
                                id: format!("{}:{}", ENTITY_NOTE, local.id),
                                entity_type: ENTITY_NOTE.to_string(),
                                entity_id: local.id.clone(),
                                reason: "remote_deleted".to_string(),
                                server_version: change.version,
                                local_payload: local_json,
                                remote_payload: serde_json::json!({
                                    "id": change.id,
                                    "deleted": true,
                                    "updated_at": change.updated_at
                                })
                                .to_string(),
                                local_updated_at: local.updated_at.clone(),
                                remote_updated_at: change.updated_at.clone(),
                                created_at: now_synced.clone(),
                            };
                            let _ = storage::upsert_sync_conflict(&rec);
                            let _ = storage::remove_outbox(ENTITY_NOTE, &local.id);
                            if let Some(n) = guard.notes.iter_mut().find(|n| n.id == change.id) {
                                n.sync.status = "conflict".to_string();
                                n.sync.remote_version = change.version;
                                n.sync.error = Some(
                                    "サーバー側で削除済みのノートと競合しました。競合解決画面で確認してください。"
                                        .to_string(),
                                );
                            }
                            did_change = true;
                            continue;
                        }
                    }
                    let removed_notion_page_id = guard
                        .notes
                        .iter()
                        .find(|n| n.id == change.id)
                        .and_then(|n| n.imported_notion_page_id.clone());
                    let before = guard.notes.len();
                    guard.notes.retain(|n| n.id != change.id);
                    if guard.notes.len() != before {
                        did_change = true;
                    }
                    if let Some(tomb) = guard
                        .deleted_notes
                        .iter_mut()
                        .find(|d| d.note_id == change.id)
                    {
                        if !tomb.synced
                            || compare_timestamps(&change.updated_at, &tomb.deleted_at)
                                == std::cmp::Ordering::Greater
                        {
                            tomb.deleted_at = change.updated_at.clone();
                            tomb.synced = true;
                            did_change = true;
                        }
                    } else {
                        guard.deleted_notes.push(crate::models::DeletedNoteRecord {
                            note_id: change.id.clone(),
                            notion_page_id: removed_notion_page_id,
                            deleted_at: change.updated_at.clone(),
                            synced: true,
                        });
                        did_change = true;
                    }
                    let _ = delete_note_base(&change.id);
                    let _ = storage::remove_outbox(ENTITY_NOTE, &change.id);
                    continue;
                }

                // Upsert note from server_seq stream
                if let Some(existing) = guard.notes.iter_mut().find(|n| n.id == change.id) {
                    if existing.sync.status == "conflict" {
                        continue;
                    }
                    // Self-echo or already-applied version: skip safely.
                    if existing.sync.status == "synced"
                        && existing.sync.remote_version > 0
                        && change.version <= existing.sync.remote_version
                    {
                        continue;
                    }
                    if existing.sync.status == "synced" {
                        // Trust server_seq/version even if peer device clock drifted backward!
                        if !existing.segments.is_empty()
                            && payload_segments_empty(&change.payload)
                            && !payload_allows_clear_segments(&change.payload)
                        {
                            continue;
                        }
                        if payload_body_is_empty(&change.payload) && !note_body_is_empty(existing) {
                            continue;
                        }
                        let mut chats = Vec::new();
                        apply_remote_payload(existing, &change.payload, &mut chats);
                        if !chats.is_empty() {
                            merged_chats.insert(existing.id.clone(), chats);
                        }
                        existing.sync.remote_version = change.version;
                        existing.sync.status = "synced".to_string();
                        existing.sync.error = None;
                        existing.sync.last_synced_at = Some(change.updated_at.clone());
                        clear_sync_retry(existing);
                        let _ = save_note_base(existing);
                        if settings.cloud_only_mode {
                            strip_cloud_only_local_body(existing);
                        }
                        did_change = true;
                    } else if change.version > existing.sync.remote_version {
                        // Local unsynced edit + newer remote change arrived -> 3-way merge or conflict!
                        let remote_note = remote_payload_to_note(
                            &change.id,
                            &change.updated_at,
                            &change.payload,
                            None,
                        );
                        let base = load_note_base(&existing.id);
                        match try_auto_merge_note_conflict(existing, &remote_note, base.as_ref()) {
                            MergeOutcome::Merged(merged_box) => {
                                let mut merged = *merged_box;
                                let next_rev = existing.sync.local_rev.saturating_add(1);
                                merged.sync.remote_version = change.version;
                                merged.sync.local_rev = next_rev;
                                merged.sync.status = "pending".to_string();
                                merged.sync.error = None;
                                clear_sync_retry(&mut merged);
                                merged.updated_at =
                                    bump_timestamp_after(&existing.updated_at, &change.updated_at);
                                let _ = save_note_base(&remote_note);
                                let _ = storage::enqueue_outbox(&crate::models::SyncOutboxEntry {
                                    entity_type: ENTITY_NOTE.to_string(),
                                    entity_id: merged.id.clone(),
                                    op: "upsert".to_string(),
                                    local_rev: next_rev,
                                    base_version: Some(change.version),
                                    idempotency_key: format!(
                                        "note:{}:{}:{}",
                                        merged.id,
                                        next_rev,
                                        uuid::Uuid::new_v4()
                                    ),
                                    retry_count: 0,
                                    next_retry_at: None,
                                    last_error: None,
                                    updated_at: merged.updated_at.clone(),
                                });
                                *existing = merged;
                                needs_followup = true;
                                did_change = true;
                            }
                            MergeOutcome::NeedsUserResolution { .. } => {
                                let local_json = serde_json::to_string(existing)
                                    .unwrap_or_else(|_| "{}".to_string());
                                let remote_json = serde_json::to_string(&change.payload)
                                    .unwrap_or_else(|_| "{}".to_string());
                                let rec = crate::models::SyncConflictRecord {
                                    id: format!("{}:{}", ENTITY_NOTE, existing.id),
                                    entity_type: ENTITY_NOTE.to_string(),
                                    entity_id: existing.id.clone(),
                                    reason: "version_mismatch".to_string(),
                                    server_version: change.version,
                                    local_payload: local_json,
                                    remote_payload: remote_json,
                                    local_updated_at: existing.updated_at.clone(),
                                    remote_updated_at: change.updated_at.clone(),
                                    created_at: now_synced.clone(),
                                };
                                let _ = storage::upsert_sync_conflict(&rec);
                                let _ = storage::remove_outbox(ENTITY_NOTE, &existing.id);
                                existing.sync.status = "conflict".to_string();
                                existing.sync.remote_version = change.version;
                                existing.sync.error = Some(
                                    "同期競合が発生しました。競合解決画面で内容を確認してください。"
                                        .to_string(),
                                );
                                clear_sync_retry(existing);
                                did_change = true;
                            }
                        }
                    }
                } else {
                    // New remote note
                    if let Some(tomb) = guard
                        .deleted_notes
                        .iter()
                        .find(|d| d.note_id == change.id)
                    {
                        if !tomb.synced {
                            continue;
                        }
                        guard.deleted_notes.retain(|d| d.note_id != change.id);
                    }
                    let mut note = Note {
                        id: change.id.clone(),
                        title: String::new(),
                        created_at: change.updated_at.clone(),
                        updated_at: change.updated_at.clone(),
                        duration_sec: 0,
                        folder_id: "personal".to_string(),
                        tags: Vec::new(),
                        participants: Vec::new(),
                        manual_notes: String::new(),
                        segments: Vec::new(),
                        summary: String::new(),
                        decisions: Vec::new(),
                        action_items: Vec::new(),
                        follow_up_draft: String::new(),
                        asr_model_id: settings.active_asr_model_id.clone(),
                        asr_provider_label: String::new(),
                        language: settings.language.clone(),
                        diarization_supported: false,
                        sync: Default::default(),
                        audio_path: None,
                        audio_encrypted: false,
                        storage_mode: if settings.cloud_only_mode {
                            "cloud_only".to_string()
                        } else {
                            "local".to_string()
                        },
                        pinned: false,
                        summary_history: Vec::new(),
                        transcribe_pending: false,
                        remote_recording: None,
                        imported_notion_page_id: None,
                    };
                    let mut chats = Vec::new();
                    apply_remote_payload(&mut note, &change.payload, &mut chats);
                    note.sync.remote_version = change.version;
                    note.sync.status = "synced".to_string();
                    note.sync.last_synced_at = Some(change.updated_at.clone());
                    let _ = save_note_base(&note);
                    if settings.cloud_only_mode {
                        strip_cloud_only_local_body(&mut note);
                    }
                    if !chats.is_empty() {
                        merged_chats.insert(note.id.clone(), chats);
                    }
                    guard.notes.push(note);
                    did_change = true;
                }
            }
            ENTITY_FOLDER => {
                if storage::get_outbox_entry(ENTITY_FOLDER, &change.id)
                    .ok()
                    .flatten()
                    .is_some()
                {
                    continue;
                }
                if apply_v2_folder_change(&mut guard.folders, change) {
                    did_change = true;
                }
                if change.deleted {
                    entity_meta_map.remove(&meta_key);
                } else if let Some(f) = guard.folders.iter().find(|f| f.id == change.id) {
                    entity_meta_map.insert(
                        meta_key,
                        super::v2::EntitySyncMeta {
                            fp: super::v2::folder_fingerprint(f),
                            version: change.version,
                        },
                    );
                }
            }
            ENTITY_RECIPE => {
                if storage::get_outbox_entry(ENTITY_RECIPE, &change.id)
                    .ok()
                    .flatten()
                    .is_some()
                {
                    continue;
                }
                if apply_v2_recipe_change(&mut guard.recipes, change) {
                    did_change = true;
                }
                if change.deleted {
                    entity_meta_map.remove(&meta_key);
                } else if let Some(r) = guard.recipes.iter().find(|r| r.id == change.id) {
                    entity_meta_map.insert(
                        meta_key,
                        super::v2::EntitySyncMeta {
                            fp: super::v2::recipe_fingerprint(r),
                            version: change.version,
                        },
                    );
                }
            }
            ENTITY_DICTIONARY => {
                if storage::get_outbox_entry(ENTITY_DICTIONARY, &change.id)
                    .ok()
                    .flatten()
                    .is_some()
                {
                    continue;
                }
                if apply_v2_dictionary_change(&mut guard.dictionary, change) {
                    did_change = true;
                }
                if change.deleted {
                    entity_meta_map.remove(&meta_key);
                } else if let Some(d) = guard.dictionary.iter().find(|d| d.id == change.id) {
                    entity_meta_map.insert(
                        meta_key,
                        super::v2::EntitySyncMeta {
                            fp: super::v2::dictionary_fingerprint(d),
                            version: change.version,
                        },
                    );
                }
            }
            ENTITY_CHAT => {
                if storage::get_outbox_entry(ENTITY_CHAT, &change.id)
                    .ok()
                    .flatten()
                    .is_some()
                {
                    continue;
                }
                if apply_v2_chat_change(
                    &mut guard.chat_history,
                    &mut guard.popup_chat_sessions,
                    change,
                ) {
                    did_change = true;
                }
                if change.deleted {
                    entity_meta_map.remove(&meta_key);
                } else if let Some(raw_id) = change.id.strip_prefix("history:") {
                    if let Some(h) = guard.chat_history.iter().find(|h| h.id == raw_id) {
                        entity_meta_map.insert(
                            meta_key,
                            super::v2::EntitySyncMeta {
                                fp: super::v2::chat_history_fingerprint(h),
                                version: change.version,
                            },
                        );
                    }
                } else if let Some(raw_id) = change.id.strip_prefix("popup:") {
                    if let Some(s) = guard.popup_chat_sessions.iter().find(|s| s.id == raw_id) {
                        entity_meta_map.insert(
                            meta_key,
                            super::v2::EntitySyncMeta {
                                fp: super::v2::popup_chat_fingerprint(s),
                                version: change.version,
                            },
                        );
                    }
                }
            }
            _ => {}
        }
    }

    // Legacy `payload.chat_sessions` read compatibility on pull
    for (note_id, chats) in merged_chats {
        if merge_note_chat_sessions(&mut guard.popup_chat_sessions, &note_id, chats) {
            did_change = true;
        }
    }

    if let Some(presences) = presences {
        for note in &mut guard.notes {
            let peer = presences
                .iter()
                .find(|p| p.note_id == note.id)
                .filter(|p| presence_visible_to_peer(p, local_device_id, Utc::now()));
            let next_rr = peer.map(|p| RemoteRecordingInfo {
                device_id: p.device_id.clone(),
                device_name: p.device_name.clone(),
                note_id: p.note_id.clone(),
                heartbeat_at: p.heartbeat_at.clone(),
            });
            if note.remote_recording != next_rr {
                note.remote_recording = next_rr;
                did_change = true;
            }
        }
    }

    if did_change {
        guard
            .notes
            .sort_by(|a, b| compare_timestamps(&b.created_at, &a.created_at));
    }

    let _ = base_url;
    (did_change, error_items, needs_followup)
}

async fn run_sync_cycle_v2(
    ts_provider: &super::tailscale::TailscaleServerProvider,
    data: &Arc<Mutex<AppDataSnapshot>>,
    active_recording_note_id: Option<&Mutex<Option<String>>>,
    sync_protection: Option<&SyncProtectionMap>,
    device_id: &str,
    device_name: &str,
) -> Result<SyncCycleResult, String> {
    use super::v2::{
        chat_history_fingerprint, chat_history_v2_payload, current_platform,
        dictionary_fingerprint, entity_meta_map_key, folder_fingerprint, load_entity_meta_map,
        popup_chat_fingerprint, popup_chat_v2_payload, recipe_fingerprint, save_entity_meta_map,
        ENTITY_CHAT, ENTITY_DICTIONARY, ENTITY_FOLDER, ENTITY_NOTE, ENTITY_RECIPE,
    };

    let (settings, folders, recipes, dictionary, popup_chat_sessions, chat_history, deleted_notes, notes_snapshot) = {
        let guard = data.lock().unwrap_or_else(|e| e.into_inner());
        (
            guard.settings.clone(),
            guard.folders.clone(),
            guard.recipes.clone(),
            guard.dictionary.clone(),
            guard.popup_chat_sessions.clone(),
            guard.chat_history.clone(),
            guard.deleted_notes.clone(),
            guard.notes.clone(),
        )
    };
    let folder_name = |folder_id: &str| -> String {
        folders
            .iter()
            .find(|f| f.id == folder_id)
            .map(|f| f.name.clone())
            .unwrap_or_else(|| "一般".to_string())
    };
    let base_url = ts_provider.base_url().to_string();
    let since_seq = storage::get_last_server_seq(&base_url)?;
    let mut entity_meta_map = load_entity_meta_map(&base_url);
    let mut push_changes: Vec<super::v2::V2ChangeInput> = Vec::new();
    let mut push_ctx = V2PushContext::default();

    let protected_before_push = sync_protection.map(SyncProtectionMap::snapshot_active);
    let active_rec_before_push = active_recording_note_id
        .and_then(|m| m.lock().unwrap_or_else(|e| e.into_inner()).clone());

    // 1. Notes (never include duplicate `chat_sessions` inside note payloads on v2!)
    for note in &notes_snapshot {
        if is_note_protected(
            &note.id,
            active_rec_before_push.as_deref(),
            protected_before_push.as_ref(),
        ) {
            continue;
        }
        let status = note.sync.status.as_str();
        let due = status == "local"
            || status == "pending"
            || (status == "failed" && sync_retry_is_due(note));
        if !due {
            continue;
        }
        let fname = folder_name(&note.folder_id);
        let base_version = if note.sync.remote_version > 0 {
            Some(note.sync.remote_version)
        } else {
            None
        };
        if is_stripped_cloud_only_note(note)
            || (note.sync.last_synced_at.is_some()
                && note.segments.is_empty()
                && !note_body_is_empty(note))
        {
            match ts_provider.fetch_note(&note.id).await {
                Ok(Some(remote)) if !remote.deleted => {
                    let merged = merge_local_metadata_onto_remote_cloud_only(
                        note, &remote, device_id, &fname, &[],
                    );
                    if let Some(ch) = enqueue_and_make_change(
                        ENTITY_NOTE,
                        &note.id,
                        "upsert",
                        note.sync.local_rev,
                        base_version,
                        merged.updated_at,
                        merged.payload,
                    ) {
                        push_ctx
                            .pushed_note_ts
                            .insert(note.id.clone(), note.updated_at.clone());
                        push_ctx
                            .pushed_items
                            .push((ENTITY_NOTE.to_string(), note.id.clone()));
                        push_changes.push(ch);
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => {
                    push_ctx
                        .pushed_note_ts
                        .insert(note.id.clone(), note.updated_at.clone());
                    push_ctx.fetch_failed.push((
                        note.id.clone(),
                        "クラウド上にノート本文が見つかりません。".to_string(),
                    ));
                }
                Err(err) => {
                    push_ctx
                        .pushed_note_ts
                        .insert(note.id.clone(), note.updated_at.clone());
                    push_ctx.fetch_failed.push((
                        note.id.clone(),
                        ts_provider.sanitize(format!("クラウド本文の取得に失敗しました: {err}")),
                    ));
                }
            }
            continue;
        }
        if !should_push_note(note) {
            continue;
        }
        let payload = note_sync_payload(note, &fname, &[]);
        if let Some(ch) = enqueue_and_make_change(
            ENTITY_NOTE,
            &note.id,
            "upsert",
            note.sync.local_rev,
            base_version,
            note.updated_at.clone(),
            payload,
        ) {
            push_ctx
                .pushed_note_ts
                .insert(note.id.clone(), note.updated_at.clone());
            push_ctx
                .pushed_items
                .push((ENTITY_NOTE.to_string(), note.id.clone()));
            push_changes.push(ch);
        }
    }

    // 2. Deleted note tombstones
    for deleted in &deleted_notes {
        if deleted.synced {
            continue;
        }
        if let Some(ch) = enqueue_and_make_change(
            ENTITY_NOTE,
            &deleted.note_id,
            "delete",
            0,
            None,
            deleted.deleted_at.clone(),
            json!({}),
        ) {
            push_ctx
                .pushed_deleted_note_ts
                .insert(deleted.note_id.clone(), deleted.deleted_at.clone());
            push_ctx
                .pushed_items
                .push((ENTITY_NOTE.to_string(), deleted.note_id.clone()));
            push_changes.push(ch);
        }
    }

    let now_ts = utc_now_rfc3339();
    // 3. Folders / Recipes / Dictionary
    for folder in &folders {
        let fp = folder_fingerprint(folder);
        let mk = entity_meta_map_key(ENTITY_FOLDER, &folder.id);
        let prev = entity_meta_map.get(&mk);
        if prev.is_some_and(|m| m.fp == fp) {
            continue;
        }
        let base_ver = if folder.remote_version > 0 {
            Some(folder.remote_version)
        } else {
            prev.map(|m| m.version).filter(|&v| v > 0)
        };
        let ts = if folder.updated_at.trim().is_empty() {
            now_ts.clone()
        } else {
            folder.updated_at.clone()
        };
        if let Ok(payload) = serde_json::to_value(folder) {
            if let Some(ch) = enqueue_and_make_change(
                ENTITY_FOLDER,
                &folder.id,
                "upsert",
                0,
                base_ver,
                ts,
                payload,
            ) {
                push_ctx.pushed_entity_fps.insert(mk, fp);
                push_ctx
                    .pushed_items
                    .push((ENTITY_FOLDER.to_string(), folder.id.clone()));
                push_changes.push(ch);
            }
        }
    }
    for recipe in &recipes {
        let fp = recipe_fingerprint(recipe);
        let mk = entity_meta_map_key(ENTITY_RECIPE, &recipe.id);
        let prev = entity_meta_map.get(&mk);
        if prev.is_some_and(|m| m.fp == fp) {
            continue;
        }
        let base_ver = if recipe.remote_version > 0 {
            Some(recipe.remote_version)
        } else {
            prev.map(|m| m.version).filter(|&v| v > 0)
        };
        let ts = if recipe.updated_at.trim().is_empty() {
            now_ts.clone()
        } else {
            recipe.updated_at.clone()
        };
        if let Ok(payload) = serde_json::to_value(recipe) {
            if let Some(ch) = enqueue_and_make_change(
                ENTITY_RECIPE,
                &recipe.id,
                "upsert",
                0,
                base_ver,
                ts,
                payload,
            ) {
                push_ctx.pushed_entity_fps.insert(mk, fp);
                push_ctx
                    .pushed_items
                    .push((ENTITY_RECIPE.to_string(), recipe.id.clone()));
                push_changes.push(ch);
            }
        }
    }
    for entry in &dictionary {
        let fp = dictionary_fingerprint(entry);
        let mk = entity_meta_map_key(ENTITY_DICTIONARY, &entry.id);
        let prev = entity_meta_map.get(&mk);
        if prev.is_some_and(|m| m.fp == fp) {
            continue;
        }
        let base_ver = if entry.remote_version > 0 {
            Some(entry.remote_version)
        } else {
            prev.map(|m| m.version).filter(|&v| v > 0)
        };
        let ts = if entry.updated_at.trim().is_empty() {
            now_ts.clone()
        } else {
            entry.updated_at.clone()
        };
        if let Ok(payload) = serde_json::to_value(entry) {
            if let Some(ch) = enqueue_and_make_change(
                ENTITY_DICTIONARY,
                &entry.id,
                "upsert",
                0,
                base_ver,
                ts,
                payload,
            ) {
                push_ctx.pushed_entity_fps.insert(mk, fp);
                push_ctx
                    .pushed_items
                    .push((ENTITY_DICTIONARY.to_string(), entry.id.clone()));
                push_changes.push(ch);
            }
        }
    }

    // 4. Unified chats (history + popup)
    for item in &chat_history {
        let cid = format!("history:{}", item.id);
        let fp = chat_history_fingerprint(item);
        let mk = entity_meta_map_key(ENTITY_CHAT, &cid);
        let prev = entity_meta_map.get(&mk);
        if prev.is_some_and(|m| m.fp == fp) {
            continue;
        }
        let base_ver = prev.map(|m| m.version).filter(|&v| v > 0);
        if let Some(ch) = enqueue_and_make_change(
            ENTITY_CHAT,
            &cid,
            "upsert",
            0,
            base_ver,
            item.timestamp.clone(),
            chat_history_v2_payload(item),
        ) {
            push_ctx.pushed_entity_fps.insert(mk, fp);
            push_ctx.pushed_items.push((ENTITY_CHAT.to_string(), cid));
            push_changes.push(ch);
        }
    }
    for session in &popup_chat_sessions {
        let cid = format!("popup:{}", session.id);
        let fp = popup_chat_fingerprint(session);
        let mk = entity_meta_map_key(ENTITY_CHAT, &cid);
        let prev = entity_meta_map.get(&mk);
        if prev.is_some_and(|m| m.fp == fp) {
            continue;
        }
        let base_ver = prev.map(|m| m.version).filter(|&v| v > 0);
        if let Some(ch) = enqueue_and_make_change(
            ENTITY_CHAT,
            &cid,
            "upsert",
            0,
            base_ver,
            session.updated_at.clone(),
            popup_chat_v2_payload(session),
        ) {
            push_ctx.pushed_entity_fps.insert(mk, fp);
            push_ctx.pushed_items.push((ENTITY_CHAT.to_string(), cid));
            push_changes.push(ch);
        }
    }

    // 5. Pending delete tombstones already queued in sync_outbox for non-note entities
    if let Ok(outbox_rows) = storage::list_outbox() {
        for row in outbox_rows {
            if row.op != "delete" || row.entity_type == ENTITY_NOTE {
                continue;
            }
            if !outbox_retry_is_due(&row) {
                continue;
            }
            push_ctx
                .pushed_items
                .push((row.entity_type.clone(), row.entity_id.clone()));
            push_changes.push(super::v2::V2ChangeInput {
                entity_type: row.entity_type,
                id: row.entity_id,
                base_version: row.base_version,
                idempotency_key: Some(row.idempotency_key),
                deleted: true,
                updated_at: row.updated_at,
                payload: json!({}),
            });
        }
    }

    let req = super::v2::V2SyncRequest {
        device_id: device_id.to_string(),
        device_name: device_name.to_string(),
        platform: current_platform().to_string(),
        app_version: super::v2::app_version().to_string(),
        since_seq,
        limit: 200,
        changes: push_changes,
    };

    let resp = match super::v2::sync_v2(ts_provider, &req).await {
        Ok(r) => r,
        Err(e) => {
            let redacted = ts_provider.sanitize(e);
            for (et, eid) in &push_ctx.pushed_items {
                record_outbox_failure(et, eid, &redacted);
            }
            let active_rec_id = active_recording_note_id
                .and_then(|m| m.lock().unwrap_or_else(|err| err.into_inner()).clone());
            let protected_ids = sync_protection.map(SyncProtectionMap::snapshot_active);
            let did_mark = {
                let mut guard = data.lock().unwrap_or_else(|err| err.into_inner());
                let mut changed = false;
                for note in &mut guard.notes {
                    let Some(pushed_ts) = push_ctx.pushed_note_ts.get(&note.id) else {
                        continue;
                    };
                    if note.updated_at != *pushed_ts
                        || is_note_protected(&note.id, active_rec_id.as_deref(), protected_ids.as_ref())
                        || !matches!(note.sync.status.as_str(), "local" | "pending" | "failed")
                    {
                        continue;
                    }
                    mark_sync_failed(note, redacted.clone());
                    changed = true;
                }
                if changed {
                    let _ = storage::save_snapshot(&guard);
                }
                changed
            };
            if did_mark {
                let _ = storage::flush_snapshot_sync_checked();
            }
            let _ = storage::kv_set("last_sync_error", &redacted);
            return Err(redacted);
        }
    };

    let presences = if notes_snapshot.is_empty() {
        None
    } else {
        ts_provider.list_presence().await.ok()
    };

    let active_rec_id = active_recording_note_id
        .and_then(|m| m.lock().unwrap_or_else(|e| e.into_inner()).clone());
    let protected_ids = sync_protection.map(SyncProtectionMap::snapshot_active);

    let (did_change, error_items, needs_followup) = {
        let mut guard = data.lock().unwrap_or_else(|e| e.into_inner());
        let res = apply_v2_sync_response(
            &mut guard,
            &settings,
            &base_url,
            device_id,
            &push_ctx,
            &resp,
            &mut entity_meta_map,
            presences,
            active_rec_id.as_deref(),
            protected_ids.as_ref(),
            &|s| ts_provider.sanitize(s),
        );
        if res.0 {
            storage::save_snapshot(&guard)?;
        }
        res
    };

    // CRITICAL durability order: flush SQLite snapshot BEFORE advancing last_server_seq!
    if did_change {
        storage::flush_snapshot_sync_checked().inspect_err(|e| {
            let redacted = ts_provider.sanitize(e.clone());
            let _ = storage::kv_set("last_sync_error", &redacted);
        })?;
    }

    let _ = save_entity_meta_map(&base_url, &entity_meta_map);
    if resp.next_seq > since_seq {
        storage::set_last_server_seq(&base_url, resp.next_seq)?;
    }

    let synced_at = utc_now_rfc3339();
    let _ = storage::kv_set("last_sync_at", &synced_at);
    let partial_error = if error_items.is_empty() {
        let _ = storage::kv_delete("last_sync_error");
        None
    } else {
        let msg = ts_provider.sanitize(format!(
            "{} 件の同期項目でエラーまたは競合が発生しました: {}",
            error_items.len(),
            error_items
                .iter()
                .map(|(id, err)| format!("{id}: {err}"))
                .collect::<Vec<_>>()
                .join("; ")
        ));
        let _ = storage::kv_set("last_sync_error", &msg);
        Some(msg)
    };

    if needs_followup {
        sync_rerun_requested().store(true, Ordering::SeqCst);
    }

    let snap = data.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Ok(SyncCycleResult {
        snapshot: snap,
        last_sync_at: Some(synced_at),
        last_error: partial_error,
        changed: did_change,
    })
}

pub async fn upsert_recording_presence(
    settings: &AppSettings,
    note_id: &str,
    device_id: &str,
    device_name: &str,
) -> Result<(), String> {
    let Some(provider) = build_provider(settings)? else {
        return Ok(());
    };
    provider
        .upsert_presence(PresenceInfo {
            note_id: note_id.to_string(),
            device_id: device_id.to_string(),
            device_name: device_name.to_string(),
            heartbeat_at: utc_now_rfc3339(),
        })
        .await
}

pub async fn clear_recording_presence(
    settings: &AppSettings,
    note_id: &str,
    device_id: &str,
) -> Result<(), String> {
    let Some(provider) = build_provider(settings)? else {
        return Ok(());
    };
    provider.clear_presence(note_id, device_id).await
}

pub fn emit_sync_status(app: &AppHandle, last_sync_at: Option<String>, last_error: Option<String>) {
    let _ = app.emit(
        "sync-status",
        json!({
            "last_sync_at": last_sync_at,
            "last_error": last_error,
        }),
    );
}

pub async fn run_sync_and_emit(
    app: AppHandle,
    data: Arc<Mutex<AppDataSnapshot>>,
    active_recording_note_id: Option<Arc<Mutex<Option<String>>>>,
    sync_protection: Option<Arc<SyncProtectionMap>>,
    device_id: String,
    device_name: String,
    force_manifest: bool,
) -> Result<AppDataSnapshot, String> {
    match run_sync_cycle_with_options(
        &data,
        active_recording_note_id.as_deref(),
        sync_protection.as_deref(),
        &device_id,
        &device_name,
        force_manifest,
    )
    .await
    {
        Ok(res) => {
            emit_sync_status(&app, res.last_sync_at.clone(), res.last_error.clone());
            if res.changed {
                let _ = app.emit("snapshot-updated", res.snapshot.clone());
            }
            Ok(res.snapshot)
        }
        Err(e) => {
            emit_sync_status(
                &app,
                storage::kv_get("last_sync_at")
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty()),
                Some(e.clone()),
            );
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::TranscriptSegment;

    fn test_note(updated_at: &str) -> Note {
        Note {
            id: "n1".to_string(),
            title: "国際貿易論".to_string(),
            created_at: updated_at.to_string(),
            updated_at: updated_at.to_string(),
            duration_sec: 0,
            folder_id: "personal".to_string(),
            tags: Vec::new(),
            participants: Vec::new(),
            manual_notes: String::new(),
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
            transcribe_pending: false,
            remote_recording: None,
            imported_notion_page_id: None,
        }
    }

    fn with_content(mut note: Note) -> Note {
        note.segments.push(TranscriptSegment {
            id: "s1".to_string(),
            start_ms: 0,
            end_ms: 1000,
            speaker: String::new(),
            text: "テスト発話".to_string(),
        });
        note.summary = "要約".to_string();
        note.manual_notes = "メモ".to_string();
        note
    }

    fn remote_note(updated_at: &str, payload: Value) -> RemoteNote {
        RemoteNote {
            id: "n1".to_string(),
            updated_at: updated_at.to_string(),
            deleted: false,
            device_id: "other-device".to_string(),
            payload,
        }
    }

    #[test]
    fn newer_empty_remote_does_not_erase_local_body() {
        let local = with_content(test_note("2026-12-09T07:00:00.000Z"));
        let remote = remote_note(
            "2026-12-09T07:22:29.000Z",
            json!({ "segments": [], "summary": "", "manual_notes": "" }),
        );

        assert!(!should_apply_remote_note(&local, &remote));

        // Defense in depth: applying the payload anyway must keep the body.
        let mut note = local.clone();
        apply_remote_payload(&mut note, &remote.payload, &mut Vec::new());
        assert_eq!(note.segments.len(), 1);
        assert_eq!(note.summary, "要約");
        assert_eq!(note.manual_notes, "メモ");
    }

    #[test]
    fn older_remote_does_not_overwrite_newer_local() {
        let local = with_content(test_note("2026-12-09T07:22:29.000Z"));
        let remote = remote_note(
            "2026-12-09T07:00:00.000Z",
            json!({ "segments": [{"id":"old","start_ms":0,"end_ms":1,"speaker":"","text":"古い"}], "summary": "古い要約", "manual_notes": "" }),
        );

        assert!(!should_apply_remote_note(&local, &remote));
    }

    #[test]
    fn newer_remote_with_content_applies() {
        let local = test_note("2026-12-09T07:00:00.000Z");
        let remote = remote_note(
            "2026-12-09T07:22:29.000Z",
            json!({ "segments": [{"id":"s2","start_ms":0,"end_ms":1,"speaker":"","text":"新しい"}], "summary": "新要約", "manual_notes": "" }),
        );

        assert!(should_apply_remote_note(&local, &remote));
        let mut note = local;
        apply_remote_payload(&mut note, &remote.payload, &mut Vec::new());
        assert_eq!(note.segments.len(), 1);
        assert_eq!(note.segments[0].text, "新しい");
    }

    #[test]
    fn equal_timestamp_keeps_local_content_but_accepts_missing_content() {
        let empty = test_note("2026-12-09T07:22:29.000Z");
        let filled_remote = remote_note(
            "2026-12-09T07:22:29.000Z",
            json!({ "segments": [{"id":"s2","start_ms":0,"end_ms":1,"speaker":"","text":"新しい"}], "summary": "", "manual_notes": "" }),
        );
        assert!(should_apply_remote_note(&empty, &filled_remote));

        let local = with_content(test_note("2026-12-09T07:22:29.000Z"));
        let other_remote = remote_note(
            "2026-12-09T07:22:29.000Z",
            json!({ "segments": [{"id":"s3","start_ms":0,"end_ms":1,"speaker":"","text":"別の"}], "summary": "", "manual_notes": "" }),
        );
        assert!(!should_apply_remote_note(&local, &other_remote));
    }

    #[test]
    fn empty_body_is_not_pushed_after_a_successful_sync() {
        let mut note = test_note("2026-12-09T07:22:29.000Z");
        note.sync.last_synced_at = Some("2026-12-09T07:00:00.000Z".to_string());
        assert!(!should_push_note(&note));

        // A brand-new note that has never synced may still go up empty.
        let fresh = test_note("2026-12-09T07:22:29.000Z");
        assert!(should_push_note(&fresh));

        assert!(should_push_note(&with_content(note)));
    }

    #[test]
    fn pending_empty_note_is_not_pushed_until_it_has_content() {
        let mut note = test_note("2026-12-09T07:22:29.000Z");
        note.transcribe_pending = true;
        assert!(!should_push_note(&note));

        assert!(should_push_note(&with_content(note)));
    }

    #[test]
    fn sync_retry_backoff_is_exponential_and_capped() {
        assert_eq!(sync_retry_delay_ms(1), 5_000);
        assert_eq!(sync_retry_delay_ms(2), 10_000);
        assert_eq!(sync_retry_delay_ms(20), SYNC_RETRY_MAX_MS);
    }

    #[test]
    fn presence_stale_after_three_minutes() {
        let p = PresenceInfo {
            note_id: "n1".to_string(),
            device_id: "other".to_string(),
            device_name: "Other".to_string(),
            heartbeat_at: (Utc::now() - chrono::Duration::seconds(181)).to_rfc3339(),
        };
        assert!(!presence_visible_to_peer(&p, "local", Utc::now()));
    }

    #[test]
    fn sync_cycle_mutex_serializes_concurrent_syncs() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let max_concurrent = Arc::new(std::sync::atomic::AtomicUsize::new(0));

            let run_one = |active: Arc<std::sync::atomic::AtomicUsize>,
                           max_concurrent: Arc<std::sync::atomic::AtomicUsize>| async move {
                let _guard = sync_cycle_mutex().lock().await;
                let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                max_concurrent.fetch_max(cur, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                active.fetch_sub(1, Ordering::SeqCst);
            };

            tokio::join!(
                run_one(Arc::clone(&active), Arc::clone(&max_concurrent)),
                run_one(Arc::clone(&active), Arc::clone(&max_concurrent)),
                run_one(Arc::clone(&active), Arc::clone(&max_concurrent)),
            );

            assert_eq!(max_concurrent.load(Ordering::SeqCst), 1);
        });
    }

    struct StubSchemaProvider {
        ensure_calls: std::sync::atomic::AtomicUsize,
    }

    impl StubSchemaProvider {
        fn new() -> Self {
            Self {
                ensure_calls: std::sync::atomic::AtomicUsize::new(0),
            }
        }
    }

    impl SyncProvider for StubSchemaProvider {
        fn info(&self) -> super::super::ProviderInfo {
            super::super::ProviderInfo {
                id: "stub".to_string(),
                name: "Stub".to_string(),
                fields: Vec::new(),
            }
        }
        fn ensure_schema(&self) -> super::super::BoxFuture<'_, Result<(), String>> {
            self.ensure_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }
        fn test_connection(&self) -> super::super::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn push_notes<'a>(
            &'a self,
            _notes: &'a [RemoteNote],
        ) -> super::super::BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn pull_notes_since(
            &self,
            cursor: Option<String>,
        ) -> super::super::BoxFuture<'_, Result<(Vec<RemoteNote>, Option<String>), String>> {
            Box::pin(async move { Ok((Vec::new(), cursor)) })
        }
        fn fetch_note<'a>(
            &'a self,
            _id: &'a str,
        ) -> super::super::BoxFuture<'a, Result<Option<RemoteNote>, String>> {
            Box::pin(async { Ok(None) })
        }
        fn upsert_presence(
            &self,
            _presence: PresenceInfo,
        ) -> super::super::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn clear_presence<'a>(
            &'a self,
            _note_id: &'a str,
            _device_id: &'a str,
        ) -> super::super::BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn list_presence(&self) -> super::super::BoxFuture<'_, Result<Vec<PresenceInfo>, String>> {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    #[tokio::test]
    async fn ensure_schema_runs_once_per_config_and_retries_on_no_such_table() {
        let cache = Mutex::new(HashSet::new());
        let provider = StubSchemaProvider::new();

        let mut s1 = AppSettings {
            sync_provider: "d1".to_string(),
            ..AppSettings::default()
        };
        s1.sync_values.insert("account_id".to_string(), "acct-1".to_string());
        s1.sync_values.insert("database_id".to_string(), "db-1".to_string());
        let key1 = schema_cache_key(&s1);

        ensure_schema_cached(&cache, &key1, &provider).await.unwrap();
        ensure_schema_cached(&cache, &key1, &provider).await.unwrap();
        assert_eq!(provider.ensure_calls.load(Ordering::SeqCst), 1);

        // Changing DB ID triggers a fresh ensure_schema.
        let mut s2 = s1.clone();
        s2.sync_values.insert("database_id".to_string(), "db-2".to_string());
        let key2 = schema_cache_key(&s2);
        assert_ne!(key1, key2);
        assert!(!key1.contains("acct-1") && !key1.contains("db-1"));
        ensure_schema_cached(&cache, &key2, &provider).await.unwrap();
        assert_eq!(provider.ensure_calls.load(Ordering::SeqCst), 2);

        // "no such table" error invalidates cache, runs ensure_schema once, and retries op once.
        let attempts = std::sync::atomic::AtomicUsize::new(0);
        let result = run_with_schema_retry(&cache, &key1, &provider, || {
            let n = attempts.fetch_add(1, Ordering::SeqCst);
            async move {
                if n == 0 {
                    Err("Cloudflare D1 error: no such table: notelet_notes".to_string())
                } else {
                    Ok("recovered")
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(result, "recovered");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_eq!(provider.ensure_calls.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn compute_chats_fingerprint_matches_legacy_format() {
        let history = vec![ChatHistoryItem {
            id: "h1".to_string(),
            timestamp: "2026-12-01T00:00:00Z".to_string(),
            space_id: None,
            question: "q".to_string(),
            answer: "a".to_string(),
            citations: Vec::new(),
            actions: Vec::new(),
            thinking: None,
        }];
        let popups = vec![PopupChatSession {
            id: "p1".to_string(),
            scope_key: "all".to_string(),
            title: "t".to_string(),
            updated_at: "2026-12-01T00:01:00Z".to_string(),
            messages: Vec::new(),
        }];
        assert_eq!(
            compute_chats_fingerprint(&history, &popups),
            "history:h1|2026-12-01T00:00:00Z;popup:p1|2026-12-01T00:01:00Z;"
        );
    }

    #[test]
    fn apply_sync_changes_returns_false_when_nothing_changed_and_true_on_updates() {
        let settings = AppSettings::default();
        let mut snap = AppDataSnapshot {
            notes: vec![with_content(test_note("2026-12-09T07:22:29.000Z"))],
            folders: Vec::new(),
            dictionary: Vec::new(),
            recipes: Vec::new(),
            settings: settings.clone(),
            audit_logs: Vec::new(),
            chat_history: Vec::new(),
            popup_chat_sessions: Vec::new(),
            deleted_notes: Vec::new(),
        };
        snap.notes[0].sync.status = "synced".to_string();

        // Identical/older remote + empty chats + unchanged presence => no change.
        let empty_ts = HashMap::new();
        let empty_outcome = PushBatchOutcome::default();
        let changed_none = apply_sync_changes(
            &mut snap,
            &settings,
            "local-dev",
            &[],
            &empty_ts,
            &empty_outcome,
            vec![remote_note(
                "2026-12-09T07:00:00.000Z",
                json!({ "title": "old", "summary": "old" }),
            )],
            Vec::new(),
            Some(Vec::new()),
            None,
            None,
        );
        assert!(!changed_none);

        // New remote note => changed.
        let mut n2 = remote_note(
            "2026-12-09T08:00:00.000Z",
            json!({ "title": "New", "summary": "sum" }),
        );
        n2.id = "n2".to_string();
        let changed_add = apply_sync_changes(
            &mut snap,
            &settings,
            "local-dev",
            &[],
            &empty_ts,
            &empty_outcome,
            vec![n2],
            Vec::new(),
            Some(Vec::new()),
            None,
            None,
        );
        assert!(changed_add);
        assert_eq!(snap.notes.len(), 2);

        // Same presence twice => only first change returns true.
        let hb = Utc::now().to_rfc3339();
        let presence = vec![PresenceInfo {
            note_id: "n1".to_string(),
            device_id: "peer-1".to_string(),
            device_name: "Phone".to_string(),
            heartbeat_at: hb,
        }];
        assert!(apply_sync_changes(
            &mut snap,
            &settings,
            "local-dev",
            &[],
            &empty_ts,
            &empty_outcome,
            Vec::new(),
            Vec::new(),
            Some(presence.clone()),
            None,
            None,
        ));
        assert!(!apply_sync_changes(
            &mut snap,
            &settings,
            "local-dev",
            &[],
            &empty_ts,
            &empty_outcome,
            Vec::new(),
            Vec::new(),
            Some(presence),
            None,
            None,
        ));
    }

    struct StubFetchProvider {
        calls: std::sync::atomic::AtomicUsize,
        payload: Value,
    }

    impl SyncProvider for StubFetchProvider {
        fn info(&self) -> super::super::ProviderInfo {
            super::super::ProviderInfo {
                id: "stub-fetch".to_string(),
                name: "StubFetch".to_string(),
                fields: Vec::new(),
            }
        }
        fn ensure_schema(&self) -> super::super::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn test_connection(&self) -> super::super::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn push_notes<'a>(
            &'a self,
            _notes: &'a [RemoteNote],
        ) -> super::super::BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn pull_notes_since(
            &self,
            cursor: Option<String>,
        ) -> super::super::BoxFuture<'_, Result<(Vec<RemoteNote>, Option<String>), String>> {
            Box::pin(async move { Ok((Vec::new(), cursor)) })
        }
        fn fetch_note<'a>(
            &'a self,
            id: &'a str,
        ) -> super::super::BoxFuture<'a, Result<Option<RemoteNote>, String>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let note = RemoteNote {
                id: id.to_string(),
                updated_at: "2026-12-10T00:00:00.000Z".to_string(),
                deleted: false,
                device_id: "remote".to_string(),
                payload: self.payload.clone(),
            };
            Box::pin(async move { Ok(Some(note)) })
        }
        fn upsert_presence(
            &self,
            _presence: PresenceInfo,
        ) -> super::super::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn clear_presence<'a>(
            &'a self,
            _note_id: &'a str,
            _device_id: &'a str,
        ) -> super::super::BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn list_presence(&self) -> super::super::BoxFuture<'_, Result<Vec<PresenceInfo>, String>> {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    #[tokio::test]
    async fn hydrate_cloud_only_note_fetches_partial_and_whitespace_only_notes() {
        let provider = StubFetchProvider {
            calls: std::sync::atomic::AtomicUsize::new(0),
            payload: json!({
                "manual_notes": "手入力メモ",
                "summary": "クラウドの要約",
                "segments": [{
                    "id": "s-cloud",
                    "start_ms": 0,
                    "end_ms": 2000,
                    "speaker": "話者1",
                    "text": "クラウドの文字起こし"
                }]
            }),
        };

        // Case 1: manual_notes present, summary & segments empty
        let mut partial_memo = test_note("2026-12-09T07:22:29.000Z");
        partial_memo.storage_mode = "cloud_only".to_string();
        partial_memo.manual_notes = "手入力メモ".to_string();
        assert!(cloud_only_note_needs_hydration(&partial_memo));
        let mut chats = Vec::new();
        hydrate_cloud_only_note_with_provider(&mut partial_memo, &provider, &mut chats)
            .await
            .unwrap();
        assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
        assert_eq!(partial_memo.summary, "クラウドの要約");
        assert_eq!(partial_memo.segments.len(), 1);

        // Once both summary and segments are present, no further fetch occurs.
        assert!(!cloud_only_note_needs_hydration(&partial_memo));
        hydrate_cloud_only_note_with_provider(&mut partial_memo, &provider, &mut chats)
            .await
            .unwrap();
        assert_eq!(provider.calls.load(Ordering::SeqCst), 1);

        // Case 2: whitespace-only summary with segments present still hydrates.
        let mut ws_summary = test_note("2026-12-09T07:22:29.000Z");
        ws_summary.storage_mode = "cloud_only".to_string();
        ws_summary.summary = "   \n\t ".to_string();
        ws_summary.segments = vec![TranscriptSegment {
            id: "s-local".to_string(),
            start_ms: 0,
            end_ms: 1000,
            speaker: "話者1".to_string(),
            text: "ローカル".to_string(),
        }];
        assert!(cloud_only_note_needs_hydration(&ws_summary));
        hydrate_cloud_only_note_with_provider(&mut ws_summary, &provider, &mut chats)
            .await
            .unwrap();
        assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
        assert_eq!(ws_summary.summary, "クラウドの要約");

        // Case 3: summary present but segments empty still hydrates.
        let mut missing_segs = test_note("2026-12-09T07:22:29.000Z");
        missing_segs.storage_mode = "cloud_only".to_string();
        missing_segs.summary = "既存要約".to_string();
        assert!(cloud_only_note_needs_hydration(&missing_segs));
        hydrate_cloud_only_note_with_provider(&mut missing_segs, &provider, &mut chats)
            .await
            .unwrap();
        assert_eq!(provider.calls.load(Ordering::SeqCst), 3);
        assert_eq!(missing_segs.segments.len(), 1);
    }

    #[test]
    fn apply_remote_payload_protect_local_body_keeps_decisions_actions_draft_and_history() {
        let mut local = with_content(test_note("2026-12-09T07:00:00.000Z"));
        local.decisions = vec!["決定A".to_string()];
        local.action_items = vec![crate::models::ActionItem {
            id: "act-1".to_string(),
            text: "資料作成".to_string(),
            assignee: "自分".to_string(),
            done: false,
        }];
        local.follow_up_draft = "お疲れ様です".to_string();
        local.summary_history = vec![crate::models::SummaryRevision {
            id: "rev-1".to_string(),
            created_at: "2026-12-09T06:50:00.000Z".to_string(),
            model_label: "llm".to_string(),
            summary: "旧要約".to_string(),
        }];

        let empty_remote_payload = json!({
            "title": "新タイトル",
            "segments": [],
            "summary": "",
            "manual_notes": "",
            "decisions": [],
            "action_items": [],
            "follow_up_draft": "",
            "summary_history": []
        });
        apply_remote_payload(&mut local, &empty_remote_payload, &mut Vec::new());

        assert_eq!(local.title, "新タイトル");
        assert_eq!(local.segments.len(), 1);
        assert_eq!(local.summary, "要約");
        assert_eq!(local.manual_notes, "メモ");
        assert_eq!(local.decisions, vec!["決定A".to_string()]);
        assert_eq!(local.action_items.len(), 1);
        assert_eq!(local.follow_up_draft, "お疲れ様です");
        assert_eq!(local.summary_history.len(), 1);
    }

    #[test]
    fn apply_sync_changes_protects_mid_sync_edits_active_recording_and_pending_notes() {
        let mut settings = AppSettings {
            sync_provider: "d1".to_string(),
            cloud_only_mode: true,
            ..AppSettings::default()
        };
        settings
            .sync_values
            .insert("account_id".to_string(), "acc".to_string());
        settings
            .sync_values
            .insert("database_id".to_string(), "db".to_string());

        let mut edited = with_content(test_note("2026-12-10T00:00:05.000Z"));
        edited.id = "edited".to_string();
        edited.sync.status = "pending".to_string();

        let mut recording = with_content(test_note("2026-12-10T00:00:01.000Z"));
        recording.id = "rec".to_string();
        recording.sync.status = "pending".to_string();

        let mut pending_vs_tombstone = with_content(test_note("2026-12-10T00:00:10.000Z"));
        pending_vs_tombstone.id = "pend-del".to_string();
        pending_vs_tombstone.sync.status = "pending".to_string();

        let mut pending_vs_equal_remote = test_note("2026-12-10T00:00:10.000Z");
        pending_vs_equal_remote.id = "pend-eq".to_string();
        pending_vs_equal_remote.title = "ローカル変更タイトル".to_string();
        pending_vs_equal_remote.storage_mode = "cloud_only".to_string();
        pending_vs_equal_remote.sync.status = "pending".to_string();

        let mut snap = AppDataSnapshot {
            notes: vec![edited, recording, pending_vs_tombstone, pending_vs_equal_remote],
            folders: Vec::new(),
            dictionary: Vec::new(),
            recipes: Vec::new(),
            settings: settings.clone(),
            audit_logs: Vec::new(),
            chat_history: Vec::new(),
            popup_chat_sessions: Vec::new(),
            deleted_notes: Vec::new(),
        };

        let push_batch = vec![
            RemoteNote {
                id: "edited".to_string(),
                updated_at: "2026-12-10T00:00:01.000Z".to_string(),
                deleted: false,
                device_id: "local".to_string(),
                payload: json!({}),
            },
            RemoteNote {
                id: "rec".to_string(),
                updated_at: "2026-12-10T00:00:01.000Z".to_string(),
                deleted: false,
                device_id: "local".to_string(),
                payload: json!({}),
            },
        ];
        let mut pushed_local_ts = HashMap::new();
        pushed_local_ts.insert("edited".to_string(), "2026-12-10T00:00:01.000Z".to_string());
        pushed_local_ts.insert("rec".to_string(), "2026-12-10T00:00:01.000Z".to_string());
        let outcome = PushBatchOutcome {
            pushed_ids: vec!["edited".to_string(), "rec".to_string()],
            conflicts: Vec::new(),
            failed: Vec::new(),
        };
        let pulled = vec![
            RemoteNote {
                id: "pend-del".to_string(),
                updated_at: "2026-12-10T00:00:05.000Z".to_string(),
                deleted: true,
                device_id: "other".to_string(),
                payload: json!({}),
            },
            RemoteNote {
                id: "pend-eq".to_string(),
                updated_at: "2026-12-10T00:00:10.000Z".to_string(),
                deleted: false,
                device_id: "other".to_string(),
                payload: json!({ "title": "リモート旧タイトル", "summary": "本文あり" }),
            },
        ];

        let changed = apply_sync_changes(
            &mut snap,
            &settings,
            "local",
            &push_batch,
            &pushed_local_ts,
            &outcome,
            pulled,
            Vec::new(),
            None,
            Some("rec"),
            None,
        );
        assert!(!changed);

        let edited_after = snap.notes.iter().find(|n| n.id == "edited").unwrap();
        assert_eq!(edited_after.sync.status, "pending");
        assert_eq!(edited_after.segments.len(), 1);

        let rec_after = snap.notes.iter().find(|n| n.id == "rec").unwrap();
        assert_eq!(rec_after.sync.status, "pending");
        assert_eq!(rec_after.segments.len(), 1);

        assert!(snap.notes.iter().any(|n| n.id == "pend-del"));
        let eq_after = snap.notes.iter().find(|n| n.id == "pend-eq").unwrap();
        assert_eq!(eq_after.title, "ローカル変更タイトル");
        assert_eq!(eq_after.sync.status, "pending");
    }

    #[test]
    fn cloud_only_stripped_note_never_pushes_raw_and_merges_local_edits_onto_remote() {
        let mut local = test_note("2026-12-10T01:00:00.000Z");
        local.title = "リネーム済み".to_string();
        local.folder_id = "meeting".to_string();
        local.pinned = true;
        local.tags = vec!["講義".to_string()];
        local.participants = vec!["哲也".to_string()];
        local.manual_notes = "追記メモ".to_string();
        local.storage_mode = "cloud_only".to_string();
        local.sync.status = "pending".to_string();
        local.sync.last_synced_at = Some("2026-12-10T00:00:00.000Z".to_string());

        assert!(is_stripped_cloud_only_pending(&local));
        assert!(!should_push_note(&local));

        let remote = RemoteNote {
            id: local.id.clone(),
            updated_at: "2026-12-10T01:00:00.000Z".to_string(),
            deleted: false,
            device_id: "other".to_string(),
            payload: json!({
                "title": "旧タイトル",
                "folder_id": "personal",
                "pinned": false,
                "manual_notes": "旧メモ",
                "summary": "クラウド要約",
                "segments": [{
                    "id": "s1",
                    "start_ms": 0,
                    "end_ms": 1000,
                    "speaker": "S1",
                    "text": "クラウド本文"
                }],
            }),
        };
        let merged = merge_local_metadata_onto_remote_cloud_only(
            &local,
            &remote,
            "local-dev",
            "会議",
            &[],
        );
        assert_eq!(merged.device_id, "local-dev");
        assert_eq!(merged.payload["title"], "リネーム済み");
        assert_eq!(merged.payload["folder_id"], "meeting");
        assert_eq!(merged.payload["pinned"], true);
        assert_eq!(merged.payload["tags"], json!(["講義"]));
        assert_eq!(merged.payload["participants"], json!(["哲也"]));
        assert_eq!(merged.payload["manual_notes"], "追記メモ");
        assert_eq!(merged.payload["summary"], "クラウド要約");
        assert_eq!(merged.payload["segments"].as_array().unwrap().len(), 1);
        assert!(
            compare_timestamps(&merged.updated_at, &remote.updated_at)
                == std::cmp::Ordering::Greater
        );
    }

    struct StubResultFetchProvider {
        result: Result<Option<RemoteNote>, String>,
    }

    impl SyncProvider for StubResultFetchProvider {
        fn info(&self) -> super::super::ProviderInfo {
            super::super::ProviderInfo {
                id: "stub-result-fetch".to_string(),
                name: "StubResultFetch".to_string(),
                fields: Vec::new(),
            }
        }
        fn test_connection(&self) -> super::super::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn ensure_schema(&self) -> super::super::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn push_notes<'a>(
            &'a self,
            _notes: &'a [RemoteNote],
        ) -> super::super::BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn pull_notes_since(
            &self,
            _cursor: Option<String>,
        ) -> super::super::BoxFuture<'_, Result<(Vec<RemoteNote>, Option<String>), String>> {
            Box::pin(async { Ok((Vec::new(), None)) })
        }
        fn fetch_note<'a>(
            &'a self,
            _note_id: &'a str,
        ) -> super::super::BoxFuture<'a, Result<Option<RemoteNote>, String>> {
            let res = self.result.clone();
            Box::pin(async move { res })
        }
        fn upsert_presence(
            &self,
            _presence: PresenceInfo,
        ) -> super::super::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn clear_presence<'a>(
            &'a self,
            _note_id: &'a str,
            _device_id: &'a str,
        ) -> super::super::BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn list_presence(&self) -> super::super::BoxFuture<'_, Result<Vec<PresenceInfo>, String>> {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    #[tokio::test]
    async fn cloud_only_partial_note_with_summary_fetches_and_preserves_remote_segments() {
        let local_summary = "あ".repeat(227);
        let mut local = test_note("2026-12-10T02:00:00.000Z");
        local.storage_mode = "cloud_only".to_string();
        local.sync.status = "pending".to_string();
        local.sync.last_synced_at = Some("2026-12-10T00:00:00.000Z".to_string());
        local.summary = local_summary.clone();
        local.decisions = vec!["新決定".to_string()];
        local.action_items = vec![crate::models::ActionItem {
            id: "act-new".to_string(),
            text: "新タスク".to_string(),
            assignee: "哲也".to_string(),
            done: false,
        }];
        local.follow_up_draft = "新フォローアップ".to_string();
        local.summary_history = vec![crate::models::SummaryRevision {
            id: "rev-new".to_string(),
            created_at: "2026-12-10T01:50:00.000Z".to_string(),
            model_label: "openai:gpt".to_string(),
            summary: "旧ローカル要約".to_string(),
        }];

        assert!(is_stripped_cloud_only_note(&local));
        assert!(is_stripped_cloud_only_pending(&local));
        assert!(!should_push_note(&local));

        let remote = RemoteNote {
            id: local.id.clone(),
            updated_at: "2026-12-10T01:00:00.000Z".to_string(),
            deleted: false,
            device_id: "other".to_string(),
            payload: json!({
                "title": "リモート題名",
                "summary": "旧リモート要約",
                "decisions": ["旧決定"],
                "action_items": [{"id": "act-old", "text": "旧タスク", "assignee": "他者", "done": true}],
                "follow_up_draft": "旧フォローアップ",
                "summary_history": [{"id": "rev-old", "created_at": "2026-12-10T00:30:00.000Z", "model_label": "old", "summary": "r"}],
                "segments": [{
                    "id": "s-remote",
                    "start_ms": 0,
                    "end_ms": 2000,
                    "speaker": "S1",
                    "text": "失ってはいけない文字起こし"
                }],
            }),
        };
        let provider = StubResultFetchProvider {
            result: Ok(Some(remote.clone())),
        };
        let schema_cache = Mutex::new(HashSet::from(["stub-key".to_string()]));
        let action = resolve_stripped_cloud_only_action(
            &schema_cache,
            "stub-key",
            &provider,
            &local,
            "local-dev",
            "一般",
            &[],
        )
        .await;
        let StrippedCloudOnlyAction::Push(merged) = action else {
            panic!("expected Push action for partial cloud_only note");
        };
        assert_eq!(merged.payload["segments"].as_array().unwrap().len(), 1);
        assert_eq!(
            merged.payload["segments"][0]["text"],
            "失ってはいけない文字起こし"
        );
        assert_eq!(merged.payload["summary"], local_summary);
        assert_eq!(merged.payload["decisions"], json!(["新決定"]));
        assert_eq!(merged.payload["action_items"][0]["id"], "act-new");
        assert_eq!(merged.payload["follow_up_draft"], "新フォローアップ");
        assert_eq!(merged.payload["summary_history"][0]["id"], "rev-new");

        // When local is not newer than remote, remote decisions/actions/draft/history stay intact.
        let mut older_local = local;
        older_local.updated_at = "2026-12-10T00:30:00.000Z".to_string();
        let merged_older = merge_local_metadata_onto_remote_cloud_only(
            &older_local,
            &remote,
            "local-dev",
            "一般",
            &[],
        );
        assert_eq!(merged_older.payload["segments"].as_array().unwrap().len(), 1);
        assert_eq!(merged_older.payload["decisions"], json!(["旧決定"]));
        assert_eq!(merged_older.payload["action_items"][0]["id"], "act-old");
        assert_eq!(merged_older.payload["follow_up_draft"], "旧フォローアップ");
        assert_eq!(merged_older.payload["summary_history"][0]["id"], "rev-old");
    }

    #[tokio::test]
    async fn stripped_cloud_only_fetch_failure_marks_failed_instead_of_spinning_pending() {
        let mut failed_note = test_note("2026-12-10T01:00:00.000Z");
        failed_note.id = "cloud-err".to_string();
        failed_note.storage_mode = "cloud_only".to_string();
        failed_note.sync.status = "pending".to_string();
        failed_note.sync.last_synced_at = Some("2026-12-10T00:00:00.000Z".to_string());

        let schema_cache = Mutex::new(HashSet::from(["stub-key".to_string()]));
        let err_provider = StubResultFetchProvider {
            result: Err("network timeout".to_string()),
        };
        let err_action = resolve_stripped_cloud_only_action(
            &schema_cache,
            "stub-key",
            &err_provider,
            &failed_note,
            "local-dev",
            "一般",
            &[],
        )
        .await;
        let StrippedCloudOnlyAction::Failed(err_msg) = err_action else {
            panic!("expected Failed action on fetch_note Err");
        };
        assert!(err_msg.contains("network timeout"));

        let missing_provider = StubResultFetchProvider { result: Ok(None) };
        let missing_action = resolve_stripped_cloud_only_action(
            &schema_cache,
            "stub-key",
            &missing_provider,
            &failed_note,
            "local-dev",
            "一般",
            &[],
        )
        .await;
        let StrippedCloudOnlyAction::Failed(missing_msg) = missing_action else {
            panic!("expected Failed action on fetch_note Ok(None)");
        };
        assert!(missing_msg.contains("見つかりません"));

        let mut edited = failed_note.clone();
        edited.id = "cloud-edited".to_string();
        edited.updated_at = "2026-12-10T01:05:00.000Z".to_string();

        let mut recording = failed_note.clone();
        recording.id = "cloud-rec".to_string();

        let mut snap = AppDataSnapshot {
            notes: vec![failed_note, edited, recording],
            folders: Vec::new(),
            dictionary: Vec::new(),
            recipes: Vec::new(),
            settings: AppSettings::default(),
            audit_logs: Vec::new(),
            chat_history: Vec::new(),
            popup_chat_sessions: Vec::new(),
            deleted_notes: Vec::new(),
        };
        let mut pushed_ts = HashMap::new();
        pushed_ts.insert("cloud-err".to_string(), "2026-12-10T01:00:00.000Z".to_string());
        pushed_ts.insert("cloud-edited".to_string(), "2026-12-10T01:00:00.000Z".to_string());
        pushed_ts.insert("cloud-rec".to_string(), "2026-12-10T01:00:00.000Z".to_string());
        let outcome = PushBatchOutcome {
            pushed_ids: Vec::new(),
            conflicts: Vec::new(),
            failed: vec![
                ("cloud-err".to_string(), err_msg.clone()),
                ("cloud-edited".to_string(), err_msg.clone()),
                ("cloud-rec".to_string(), err_msg),
            ],
        };

        let changed = apply_sync_changes(
            &mut snap,
            &AppSettings::default(),
            "local-dev",
            &[],
            &pushed_ts,
            &outcome,
            Vec::new(),
            Vec::new(),
            None,
            Some("cloud-rec"),
            None,
        );
        assert!(changed);

        let err_after = snap.notes.iter().find(|n| n.id == "cloud-err").unwrap();
        assert_eq!(err_after.sync.status, "failed");
        assert_eq!(err_after.sync.retry_count, 1);
        assert!(err_after.sync.next_retry_at.is_some());
        assert!(err_after
            .sync
            .error
            .as_deref()
            .unwrap_or("")
            .contains("network timeout"));

        let edited_after = snap.notes.iter().find(|n| n.id == "cloud-edited").unwrap();
        assert_eq!(edited_after.sync.status, "pending");

        let rec_after = snap.notes.iter().find(|n| n.id == "cloud-rec").unwrap();
        assert_eq!(rec_after.sync.status, "pending");
    }

    #[test]
    fn non_empty_segments_and_duration_are_never_wiped_by_empty_remote_segments() {
        let mut local = with_content(test_note("2026-12-16T00:00:00.000Z"));
        local.duration_sec = 1957;
        let partial_empty_segs = remote_note(
            "2026-12-16T00:05:00.000Z",
            json!({
                "title": "更新タイトル",
                "segments": [],
                "summary": "新しい要約",
                "duration_sec": 0
            }),
        );
        assert!(!should_apply_remote_note(&local, &partial_empty_segs));

        let mut note = local.clone();
        apply_remote_payload(&mut note, &partial_empty_segs.payload, &mut Vec::new());
        assert_eq!(note.segments.len(), 1);
        assert_eq!(note.duration_sec, 1957);
        assert_eq!(note.summary, "新しい要約");

        // Explicit allow_clear_segments overrides the protection.
        let explicit_clear = remote_note(
            "2026-12-16T00:05:00.000Z",
            json!({
                "segments": [],
                "summary": "クリア済み",
                "allow_clear_segments": true
            }),
        );
        assert!(should_apply_remote_note(&local, &explicit_clear));
        let mut cleared = local;
        apply_remote_payload(&mut cleared, &explicit_clear.payload, &mut Vec::new());
        assert!(cleared.segments.is_empty());

        // Synced note with empty segments (even with summary) must not push raw.
        let mut synced_empty_segs = test_note("2026-12-16T00:05:00.000Z");
        synced_empty_segs.summary = "要約のみ".to_string();
        synced_empty_segs.duration_sec = 1957;
        synced_empty_segs.sync.last_synced_at = Some("2026-12-16T00:00:00.000Z".to_string());
        assert!(!should_push_note(&synced_empty_segs));
    }

    #[test]
    fn apply_sync_changes_never_marks_conflicts_synced_or_strips_cloud_only() {
        let mut settings = AppSettings {
            sync_provider: "d1".to_string(),
            cloud_only_mode: true,
            ..AppSettings::default()
        };
        settings
            .sync_values
            .insert("account_id".to_string(), "acc".to_string());
        settings
            .sync_values
            .insert("database_id".to_string(), "db".to_string());

        let mut c_empty = test_note("2026-12-16T00:01:00.000Z");
        c_empty.id = "c-empty".to_string();
        c_empty.sync.status = "pending".to_string();
        c_empty.summary = "ローカル要約".to_string();

        let mut c_stale_srv = with_content(test_note("2026-12-16T00:01:00.000Z"));
        c_stale_srv.id = "c-stale-srv".to_string();
        c_stale_srv.sync.status = "pending".to_string();

        let mut c_d1_unpulled = with_content(test_note("2026-12-16T00:01:00.000Z"));
        c_d1_unpulled.id = "c-d1-unpulled".to_string();
        c_d1_unpulled.sync.status = "pending".to_string();

        let mut c_d1_pulled = with_content(test_note("2026-12-16T00:01:00.000Z"));
        c_d1_pulled.id = "c-d1-pulled".to_string();
        c_d1_pulled.sync.status = "pending".to_string();

        let mut protected = with_content(test_note("2026-12-16T00:01:00.000Z"));
        protected.id = "prot".to_string();
        protected.sync.status = "pending".to_string();

        let mut snap = AppDataSnapshot {
            notes: vec![c_empty, c_stale_srv, c_d1_unpulled, c_d1_pulled, protected],
            folders: Vec::new(),
            dictionary: Vec::new(),
            recipes: Vec::new(),
            settings: settings.clone(),
            audit_logs: Vec::new(),
            chat_history: Vec::new(),
            popup_chat_sessions: Vec::new(),
            deleted_notes: Vec::new(),
        };

        let mut pushed_ts = HashMap::new();
        for id in ["c-empty", "c-stale-srv", "c-d1-unpulled", "c-d1-pulled", "prot"] {
            pushed_ts.insert(id.to_string(), "2026-12-16T00:01:00.000Z".to_string());
        }
        let server_empty_note = RemoteNote {
            id: "c-empty".to_string(),
            updated_at: "2026-12-16T00:05:00.000Z".to_string(),
            deleted: false,
            device_id: "srv".to_string(),
            payload: json!({
                "title": "保護された題名",
                "summary": "サーバー要約",
                "segments": [{ "id": "srv-s1", "start_ms": 0, "end_ms": 1000, "speaker": "", "text": "本文" }]
            }),
        };
        let server_stale_note = RemoteNote {
            id: "c-stale-srv".to_string(),
            updated_at: "2026-12-16T00:05:00.000Z".to_string(),
            deleted: false,
            device_id: "srv".to_string(),
            payload: json!({
                "title": "新しいリモート題名",
                "segments": []
            }),
        };
        let pulled_d1_note = RemoteNote {
            id: "c-d1-pulled".to_string(),
            updated_at: "2026-12-16T00:05:00.000Z".to_string(),
            deleted: false,
            device_id: "srv".to_string(),
            payload: json!({
                "title": "D1最新",
                "segments": [{ "id": "d1-s1", "start_ms": 0, "end_ms": 1000, "speaker": "", "text": "D1本文" }]
            }),
        };

        let outcome = PushBatchOutcome {
            pushed_ids: vec!["c-empty".to_string(), "prot".to_string()],
            conflicts: vec![
                PushConflict {
                    id: "c-empty".to_string(),
                    reason: "empty_segments_overwrite".to_string(),
                    server_note: Some(server_empty_note.clone()),
                },
                PushConflict {
                    id: "c-stale-srv".to_string(),
                    reason: "stale_timestamp".to_string(),
                    server_note: Some(server_stale_note),
                },
                PushConflict {
                    id: "c-d1-unpulled".to_string(),
                    reason: "stale_timestamp".to_string(),
                    server_note: None,
                },
                PushConflict {
                    id: "c-d1-pulled".to_string(),
                    reason: "stale_timestamp".to_string(),
                    server_note: None,
                },
            ],
            failed: Vec::new(),
        };
        let push_batch = vec![RemoteNote {
            id: "prot".to_string(),
            updated_at: "2026-12-16T00:01:00.000Z".to_string(),
            deleted: false,
            device_id: "local".to_string(),
            payload: json!({}),
        }];
        let protected_set = HashSet::from(["prot".to_string()]);

        let changed = apply_sync_changes(
            &mut snap,
            &settings,
            "local",
            &push_batch,
            &pushed_ts,
            &outcome,
            vec![server_empty_note, pulled_d1_note],
            Vec::new(),
            None,
            None,
            Some(&protected_set),
        );
        assert!(changed);

        let e_after = snap.notes.iter().find(|n| n.id == "c-empty").unwrap();
        assert_eq!(e_after.sync.status, "failed");
        assert_eq!(
            e_after.sync.error.as_deref(),
            Some(EMPTY_SEGMENTS_OVERWRITE_ERR)
        );
        assert_eq!(e_after.storage_mode, "local");
        assert_eq!(e_after.segments.len(), 1);

        let s_after = snap.notes.iter().find(|n| n.id == "c-stale-srv").unwrap();
        assert_eq!(s_after.sync.status, "failed");
        assert_eq!(s_after.storage_mode, "local");
        assert_eq!(s_after.title, "新しいリモート題名");
        assert_eq!(s_after.segments.len(), 1);

        let u_after = snap.notes.iter().find(|n| n.id == "c-d1-unpulled").unwrap();
        assert_eq!(u_after.sync.status, "failed");
        assert_eq!(u_after.storage_mode, "local");
        assert_eq!(u_after.segments.len(), 1);

        // Pulled copy in same cycle updated c-d1-pulled without overwriting to failed or stripping.
        let p_after = snap.notes.iter().find(|n| n.id == "c-d1-pulled").unwrap();
        assert_eq!(p_after.title, "D1最新");
        assert_eq!(p_after.segments[0].id, "d1-s1");
        assert_eq!(p_after.storage_mode, "local");
        assert_ne!(p_after.sync.status, "failed");

        // Protected note is never marked synced or stripped even if listed in pushed_ids.
        let prot_after = snap.notes.iter().find(|n| n.id == "prot").unwrap();
        assert_eq!(prot_after.sync.status, "pending");
        assert_eq!(prot_after.storage_mode, "local");
        assert_eq!(prot_after.segments.len(), 1);
    }

    #[test]
    fn merge_local_metadata_respects_older_local_and_allows_clearing_manual_notes() {
        let remote = RemoteNote {
            id: "n1".to_string(),
            updated_at: "2026-12-16T02:00:00.000Z".to_string(),
            deleted: false,
            device_id: "remote".to_string(),
            payload: json!({
                "title": "新しいリモート題名",
                "folder_id": "meeting",
                "pinned": true,
                "tags": ["remote-tag"],
                "participants": ["Alice"],
                "manual_notes": "リモートメモ",
                "summary": "リモート要約",
                "segments": [{ "id": "s1", "start_ms": 0, "end_ms": 1, "speaker": "", "text": "本文" }]
            }),
        };

        let mut older_local = test_note("2026-12-16T01:00:00.000Z");
        older_local.title = "古いローカル題名".to_string();
        older_local.folder_id = "personal".to_string();
        older_local.pinned = false;
        older_local.tags = vec!["old-tag".to_string()];
        older_local.manual_notes = "古いメモ".to_string();
        older_local.summary = "古い要約".to_string();

        let merged_old = merge_local_metadata_onto_remote_cloud_only(
            &older_local,
            &remote,
            "local",
            "会議",
            &[],
        );
        assert_eq!(merged_old.payload["title"], "新しいリモート題名");
        assert_eq!(merged_old.payload["folder_id"], "meeting");
        assert_eq!(merged_old.payload["pinned"], true);
        assert_eq!(merged_old.payload["tags"], json!(["remote-tag"]));
        assert_eq!(merged_old.payload["participants"], json!(["Alice"]));
        assert_eq!(merged_old.payload["manual_notes"], "リモートメモ");
        assert_eq!(merged_old.payload["summary"], "リモート要約");

        // Newer non-stripped local note clearing manual_notes propagates the empty string.
        let mut newer_cleared = test_note("2026-12-16T03:00:00.000Z");
        newer_cleared.storage_mode = "local".to_string();
        newer_cleared.title = "編集後".to_string();
        newer_cleared.manual_notes = String::new();
        let merged_clear = merge_local_metadata_onto_remote_cloud_only(
            &newer_cleared,
            &remote,
            "local",
            "一般",
            &[],
        );
        assert_eq!(merged_clear.payload["title"], "編集後");
        assert_eq!(merged_clear.payload["manual_notes"], "");
        assert_eq!(merged_clear.payload["segments"].as_array().unwrap().len(), 1);

        // Unhydrated stripped cloud_only rename does NOT accidentally erase remote manual_notes.
        let mut stripped_rename = test_note("2026-12-16T03:00:00.000Z");
        stripped_rename.storage_mode = "cloud_only".to_string();
        stripped_rename.title = "リネーム後".to_string();
        stripped_rename.manual_notes = String::new();
        stripped_rename.summary = String::new();
        let merged_rename = merge_local_metadata_onto_remote_cloud_only(
            &stripped_rename,
            &remote,
            "local",
            "一般",
            &[],
        );
        assert_eq!(merged_rename.payload["title"], "リネーム後");
        assert_eq!(merged_rename.payload["manual_notes"], "リモートメモ");
    }

    #[tokio::test]
    async fn reconcile_manifest_fetches_missing_active_notes_with_cap_and_skips_deleted() {
        struct StubManifestProvider {
            manifest: super::super::SyncManifest,
            fetched: Mutex<Vec<String>>,
        }
        impl SyncProvider for StubManifestProvider {
            fn info(&self) -> super::super::ProviderInfo {
                super::super::ProviderInfo {
                    id: "stub-manifest".to_string(),
                    name: "StubManifest".to_string(),
                    fields: Vec::new(),
                }
            }
            fn ensure_schema(&self) -> super::super::BoxFuture<'_, Result<(), String>> {
                Box::pin(async { Ok(()) })
            }
            fn test_connection(&self) -> super::super::BoxFuture<'_, Result<(), String>> {
                Box::pin(async { Ok(()) })
            }
            fn push_notes<'a>(
                &'a self,
                _notes: &'a [RemoteNote],
            ) -> super::super::BoxFuture<'a, Result<(), String>> {
                Box::pin(async { Ok(()) })
            }
            fn pull_notes_since(
                &self,
                cursor: Option<String>,
            ) -> super::super::BoxFuture<'_, Result<(Vec<RemoteNote>, Option<String>), String>> {
                Box::pin(async move { Ok((Vec::new(), cursor)) })
            }
            fn pull_manifest(
                &self,
            ) -> super::super::BoxFuture<'_, Result<Option<super::super::SyncManifest>, String>>
            {
                let m = self.manifest.clone();
                Box::pin(async move { Ok(Some(m)) })
            }
            fn fetch_note<'a>(
                &'a self,
                id: &'a str,
            ) -> super::super::BoxFuture<'a, Result<Option<RemoteNote>, String>> {
                let id_str = id.to_string();
                self.fetched.lock().unwrap().push(id_str.clone());
                let note = RemoteNote {
                    id: id_str,
                    updated_at: "2026-12-16T00:00:00.000Z".to_string(),
                    deleted: false,
                    device_id: "srv".to_string(),
                    payload: json!({ "title": "Recovered" }),
                };
                Box::pin(async move { Ok(Some(note)) })
            }
            fn upsert_presence(
                &self,
                _presence: PresenceInfo,
            ) -> super::super::BoxFuture<'_, Result<(), String>> {
                Box::pin(async { Ok(()) })
            }
            fn clear_presence<'a>(
                &'a self,
                _note_id: &'a str,
                _device_id: &'a str,
            ) -> super::super::BoxFuture<'a, Result<(), String>> {
                Box::pin(async { Ok(()) })
            }
            fn list_presence(
                &self,
            ) -> super::super::BoxFuture<'_, Result<Vec<PresenceInfo>, String>> {
                Box::pin(async { Ok(Vec::new()) })
            }
        }

        let mut items = Vec::new();
        // 25 missing active notes (should cap at 20 and leave last_check_ms at 0)
        for i in 0..25 {
            items.push(super::super::SyncManifestItem {
                id: format!("miss-{i:02}"),
                updated_at: "2026-12-16T00:00:00.000Z".to_string(),
                deleted: false,
                sync_seq: i + 1,
                seg_cnt: 3,
            });
        }
        items.push(super::super::SyncManifestItem {
            id: "local-active".to_string(),
            updated_at: "2026-12-16T00:00:00.000Z".to_string(),
            deleted: false,
            sync_seq: 30,
            seg_cnt: 1,
        });
        items.push(super::super::SyncManifestItem {
            id: "local-deleted".to_string(),
            updated_at: "2026-12-16T00:00:00.000Z".to_string(),
            deleted: false,
            sync_seq: 31,
            seg_cnt: 1,
        });
        items.push(super::super::SyncManifestItem {
            id: "remote-deleted".to_string(),
            updated_at: "2026-12-16T00:00:00.000Z".to_string(),
            deleted: true,
            sync_seq: 32,
            seg_cnt: 0,
        });

        let provider = StubManifestProvider {
            manifest: super::super::SyncManifest {
                max_sync_seq: 32,
                items,
            },
            fetched: Mutex::new(Vec::new()),
        };

        let mut local_note = test_note("2026-12-16T00:00:00.000Z");
        local_note.id = "local-active".to_string();
        let deleted = vec![crate::models::DeletedNoteRecord {
            note_id: "local-deleted".to_string(),
            notion_page_id: None,
            deleted_at: "2026-12-16T00:00:00.000Z".to_string(),
            synced: false,
        }];
        let mut pulled = Vec::new();
        let last_check = AtomicU64::new(0);

        let count1 = reconcile_manifest_missing_notes(
            &provider,
            &[local_note.clone()],
            &deleted,
            &mut pulled,
            Some("seq:10"),
            &last_check,
            false,
        )
        .await;
        assert_eq!(count1, 20);
        assert_eq!(pulled.len(), 20);
        assert_eq!(last_check.load(Ordering::Relaxed), 0);
        let fetched1 = provider.fetched.lock().unwrap().clone();
        assert!(!fetched1.contains(&"local-active".to_string()));
        assert!(!fetched1.contains(&"local-deleted".to_string()));
        assert!(!fetched1.contains(&"remote-deleted".to_string()));

        // Second cycle fetches remaining 5 and advances last_check.
        let count2 = reconcile_manifest_missing_notes(
            &provider,
            &[local_note],
            &deleted,
            &mut pulled,
            Some("seq:10"),
            &last_check,
            false,
        )
        .await;
        assert_eq!(count2, 5);
        assert_eq!(pulled.len(), 25);
        assert!(last_check.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn remote_delete_records_synced_tombstone_and_newer_restore_clears_it() {
        // Legacy JSON without `synced` defaults to false.
        let legacy: crate::models::DeletedNoteRecord = serde_json::from_str(
            r#"{"note_id":"leg","notion_page_id":null,"deleted_at":"2026-12-16T00:00:00.000Z"}"#,
        )
        .unwrap();
        assert!(!legacy.synced);

        let settings = AppSettings::default();
        let mut active = with_content(test_note("2026-12-16T00:00:00.000Z"));
        active.id = "del-remote".to_string();
        active.imported_notion_page_id = Some("notion-1".to_string());

        let mut snap = AppDataSnapshot {
            notes: vec![active],
            folders: Vec::new(),
            dictionary: Vec::new(),
            recipes: Vec::new(),
            settings: settings.clone(),
            audit_logs: Vec::new(),
            chat_history: Vec::new(),
            popup_chat_sessions: Vec::new(),
            deleted_notes: vec![crate::models::DeletedNoteRecord {
                note_id: "del-local".to_string(),
                notion_page_id: None,
                deleted_at: "2026-12-16T00:01:00.000Z".to_string(),
                synced: false,
            }],
        };

        let push_batch = vec![RemoteNote {
            id: "del-local".to_string(),
            updated_at: "2026-12-16T00:01:00.000Z".to_string(),
            deleted: true,
            device_id: "local".to_string(),
            payload: json!({}),
        }];
        let outcome = PushBatchOutcome {
            pushed_ids: vec!["del-local".to_string()],
            conflicts: Vec::new(),
            failed: Vec::new(),
        };
        let remote_del = RemoteNote {
            id: "del-remote".to_string(),
            updated_at: "2026-12-16T00:02:00.000Z".to_string(),
            deleted: true,
            device_id: "other".to_string(),
            payload: json!({}),
        };

        let changed = apply_sync_changes(
            &mut snap,
            &settings,
            "local",
            &push_batch,
            &HashMap::new(),
            &outcome,
            vec![remote_del.clone()],
            Vec::new(),
            None,
            None,
            None,
        );
        assert!(changed);
        assert!(snap.notes.is_empty());

        let local_tomb = snap
            .deleted_notes
            .iter()
            .find(|d| d.note_id == "del-local")
            .unwrap();
        assert!(local_tomb.synced);

        let remote_tomb = snap
            .deleted_notes
            .iter()
            .find(|d| d.note_id == "del-remote")
            .unwrap();
        assert!(remote_tomb.synced);
        assert_eq!(remote_tomb.deleted_at, "2026-12-16T00:02:00.000Z");
        assert_eq!(remote_tomb.notion_page_id.as_deref(), Some("notion-1"));

        // Re-receiving the same remote tombstone is idempotent (no change).
        let changed_again = apply_sync_changes(
            &mut snap,
            &settings,
            "local",
            &[],
            &HashMap::new(),
            &PushBatchOutcome::default(),
            vec![remote_del],
            Vec::new(),
            None,
            None,
            None,
        );
        assert!(!changed_again);

        // Server restore with a strictly newer timestamp clears the tombstone and restores the note.
        let restored = RemoteNote {
            id: "del-remote".to_string(),
            updated_at: "2026-12-16T00:05:00.000Z".to_string(),
            deleted: false,
            device_id: "other".to_string(),
            payload: json!({ "title": "復元ノート", "summary": "復元済み" }),
        };
        let changed_restore = apply_sync_changes(
            &mut snap,
            &settings,
            "local",
            &[],
            &HashMap::new(),
            &PushBatchOutcome::default(),
            vec![restored],
            Vec::new(),
            None,
            None,
            None,
        );
        assert!(changed_restore);
        assert_eq!(snap.notes.len(), 1);
        assert_eq!(snap.notes[0].id, "del-remote");
        assert!(!snap.deleted_notes.iter().any(|d| d.note_id == "del-remote"));
    }

    #[tokio::test]
    async fn run_coalesced_runs_at_most_one_extra_cycle_for_concurrent_waiters() {
        let mutex = Arc::new(tokio::sync::Mutex::new(()));
        let rerun = Arc::new(AtomicBool::new(false));
        let notify = Arc::new(tokio::sync::Notify::new());
        let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max_active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let started = Arc::new(tokio::sync::Notify::new());

        let leader_mutex = Arc::clone(&mutex);
        let leader_rerun = Arc::clone(&rerun);
        let leader_notify = Arc::clone(&notify);
        let leader_active = Arc::clone(&active);
        let leader_max = Arc::clone(&max_active);
        let leader_runs = Arc::clone(&runs);
        let leader_started = Arc::clone(&started);
        let leader = tokio::spawn(async move {
            run_coalesced(&leader_mutex, &leader_rerun, &leader_notify, || {
                let active = Arc::clone(&leader_active);
                let max = Arc::clone(&leader_max);
                let runs = Arc::clone(&leader_runs);
                let started = Arc::clone(&leader_started);
                async move {
                    let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                    max.fetch_max(cur, Ordering::SeqCst);
                    let n = runs.fetch_add(1, Ordering::SeqCst) + 1;
                    if n == 1 {
                        started.notify_waiters();
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                    active.fetch_sub(1, Ordering::SeqCst);
                    (n, true)
                }
            })
            .await
        });

        started.notified().await;
        let mut waiters = Vec::new();
        for _ in 0..4 {
            let m = Arc::clone(&mutex);
            let r = Arc::clone(&rerun);
            let n = Arc::clone(&notify);
            let runs_w = Arc::clone(&runs);
            waiters.push(tokio::spawn(async move {
                run_coalesced(&m, &r, &n, || {
                    let runs_inner = Arc::clone(&runs_w);
                    async move {
                        let k = runs_inner.fetch_add(1, Ordering::SeqCst) + 1;
                        (k, true)
                    }
                })
                .await
            }));
        }

        let leader_res = leader.await.unwrap();
        assert_eq!(leader_res, Some(2));
        for w in waiters {
            assert_eq!(w.await.unwrap(), None);
        }
        assert_eq!(max_active.load(Ordering::SeqCst), 1);
        assert_eq!(runs.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn synced_content_changed_detects_tags_action_items_pinned_language_and_notion_id() {
        let base = test_note("2026-12-16T00:00:00.000Z");
        assert!(!synced_content_changed(&base, &base.clone()));

        let mut tags = base.clone();
        tags.tags.push("重要".to_string());
        assert!(synced_content_changed(&base, &tags));

        let mut actions = base.clone();
        actions.action_items.push(crate::models::ActionItem {
            id: "a1".to_string(),
            text: "確認".to_string(),
            assignee: "自分".to_string(),
            done: false,
        });
        assert!(synced_content_changed(&base, &actions));

        let mut pinned = base.clone();
        pinned.pinned = true;
        assert!(synced_content_changed(&base, &pinned));

        let mut lang = base.clone();
        lang.language = "en".to_string();
        assert!(synced_content_changed(&base, &lang));

        let mut notion = base.clone();
        notion.imported_notion_page_id = Some("page-123".to_string());
        assert!(synced_content_changed(&base, &notion));
    }

    #[test]
    fn old_remote_tombstone_never_deletes_newer_local_note_regardless_of_status() {
        let settings = AppSettings::default();
        let make = |id: &str, status: &str, ts: &str| {
            let mut n = with_content(test_note(ts));
            n.id = id.to_string();
            n.sync.status = status.to_string();
            n
        };
        let mut snap = AppDataSnapshot {
            notes: vec![
                make("n-local", "local", "2026-12-16T00:05:00.000Z"),
                make("n-pending", "pending", "2026-12-16T00:05:00.000Z"),
                make("n-failed", "failed", "2026-12-16T00:05:00.000Z"),
                make("n-eq-local", "local", "2026-12-16T00:02:00.000Z"),
                make("n-eq-synced", "synced", "2026-12-16T00:02:00.000Z"),
                make("n-older", "pending", "2026-12-16T00:01:00.000Z"),
            ],
            folders: Vec::new(),
            dictionary: Vec::new(),
            recipes: Vec::new(),
            settings: settings.clone(),
            audit_logs: Vec::new(),
            chat_history: Vec::new(),
            popup_chat_sessions: Vec::new(),
            deleted_notes: Vec::new(),
        };
        let pulled = ["n-local", "n-pending", "n-failed", "n-eq-local", "n-eq-synced", "n-older"]
            .into_iter()
            .map(|id| RemoteNote {
                id: id.to_string(),
                updated_at: "2026-12-16T00:02:00.000Z".to_string(),
                deleted: true,
                device_id: "other".to_string(),
                payload: json!({}),
            })
            .collect();

        let changed = apply_sync_changes(
            &mut snap,
            &settings,
            "local",
            &[],
            &HashMap::new(),
            &PushBatchOutcome::default(),
            pulled,
            Vec::new(),
            None,
            None,
            None,
        );
        assert!(changed);
        assert!(snap.notes.iter().any(|n| n.id == "n-local"));
        assert!(snap.notes.iter().any(|n| n.id == "n-pending"));
        assert!(snap.notes.iter().any(|n| n.id == "n-failed"));
        assert!(snap.notes.iter().any(|n| n.id == "n-eq-local"));
        assert!(!snap.notes.iter().any(|n| n.id == "n-eq-synced"));
        assert!(!snap.notes.iter().any(|n| n.id == "n-older"));
    }

    #[test]
    fn mark_push_batch_failed_marks_eligible_notes_and_respects_guards() {
        let make = |id: &str, status: &str, ts: &str| {
            let mut n = with_content(test_note(ts));
            n.id = id.to_string();
            n.sync.status = status.to_string();
            n
        };
        let mut snap = AppDataSnapshot {
            notes: vec![
                make("n-local", "local", "2026-12-16T00:00:00.000Z"),
                make("n-pending", "pending", "2026-12-16T00:00:00.000Z"),
                make("n-edited", "pending", "2026-12-16T00:01:00.000Z"),
                make("n-rec", "pending", "2026-12-16T00:00:00.000Z"),
                make("n-prot", "pending", "2026-12-16T00:00:00.000Z"),
                make("n-synced", "synced", "2026-12-16T00:00:00.000Z"),
            ],
            folders: Vec::new(),
            dictionary: Vec::new(),
            recipes: Vec::new(),
            settings: AppSettings::default(),
            audit_logs: Vec::new(),
            chat_history: Vec::new(),
            popup_chat_sessions: Vec::new(),
            deleted_notes: Vec::new(),
        };
        let ids = ["n-local", "n-pending", "n-edited", "n-rec", "n-prot", "n-synced"];
        let mut push_batch: Vec<RemoteNote> = ids
            .iter()
            .map(|id| RemoteNote {
                id: (*id).to_string(),
                updated_at: "2026-12-16T00:00:00.000Z".to_string(),
                deleted: false,
                device_id: "local".to_string(),
                payload: json!({}),
            })
            .collect();
        push_batch.push(RemoteNote {
            id: "deleted-note".to_string(),
            updated_at: "2026-12-16T00:00:00.000Z".to_string(),
            deleted: true,
            device_id: "local".to_string(),
            payload: json!({}),
        });
        let pushed_ts: HashMap<String, String> = ids
            .iter()
            .map(|id| ((*id).to_string(), "2026-12-16T00:00:00.000Z".to_string()))
            .collect();
        let protected = HashSet::from(["n-prot".to_string()]);

        let changed = mark_push_batch_failed(
            &mut snap,
            &push_batch,
            &pushed_ts,
            "connection reset",
            Some("n-rec"),
            Some(&protected),
        );
        assert!(changed);

        for id in ["n-local", "n-pending"] {
            let n = snap.notes.iter().find(|n| n.id == id).unwrap();
            assert_eq!(n.sync.status, "failed");
            assert_eq!(n.sync.retry_count, 1);
            assert!(n.sync.next_retry_at.is_some());
            assert_eq!(n.sync.error.as_deref(), Some("connection reset"));
        }
        for id in ["n-edited", "n-rec", "n-prot"] {
            let n = snap.notes.iter().find(|n| n.id == id).unwrap();
            assert_eq!(n.sync.status, "pending");
            assert_eq!(n.sync.retry_count, 0);
        }
        assert_eq!(
            snap.notes.iter().find(|n| n.id == "n-synced").unwrap().sync.status,
            "synced"
        );
    }

    #[test]
    fn v2_sync_handles_clock_skew_conflicts_auto_merge_and_empty_segments_guard() {
        let dir = std::env::temp_dir().join(format!("notelet-v2-eng-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NOTELET_DATA_DIR", &dir);

        let mut base = with_content(test_note("2026-12-17T10:00:00.000Z"));
        base.sync.status = "synced".to_string();
        base.sync.remote_version = 3;

        // Note 1: synced note receives a change with a 10-minute-PAST clock timestamp -> MUST still apply via server_seq!
        let mut n_skew = base.clone();
        n_skew.id = "n-skew".to_string();

        // Note 2: disjoint metadata edit (local tags) vs remote manual_notes -> auto-merge!
        let mut n_merge = base.clone();
        n_merge.id = "n-merge".to_string();
        super::super::v2::save_note_base(&n_merge).unwrap();
        n_merge.tags = vec!["local-tag".to_string()];
        n_merge.sync.status = "pending".to_string();
        n_merge.sync.local_rev = 1;

        // Note 3: overlapping manual_notes conflict -> MUST save to sync_conflicts and mark status="conflict"!
        let mut n_conflict = base.clone();
        n_conflict.id = "n-conflict".to_string();
        super::super::v2::save_note_base(&n_conflict).unwrap();
        n_conflict.manual_notes = "ローカル本文編集".to_string();
        n_conflict.sync.status = "pending".to_string();
        n_conflict.sync.local_rev = 1;

        // Note 4: empty_segments_overwrite -> MUST preserve local segments and save conflict!
        let mut n_empty = base.clone();
        n_empty.id = "n-empty".to_string();
        n_empty.sync.status = "pending".to_string();

        let settings = AppSettings::default();
        let mut snap = AppDataSnapshot {
            notes: vec![n_skew.clone(), n_merge.clone(), n_conflict.clone(), n_empty.clone()],
            folders: Vec::new(),
            dictionary: Vec::new(),
            recipes: Vec::new(),
            settings: settings.clone(),
            audit_logs: Vec::new(),
            chat_history: Vec::new(),
            popup_chat_sessions: Vec::new(),
            deleted_notes: Vec::new(),
        };

        let mut push_ctx = V2PushContext::default();
        for n in [&n_merge, &n_conflict, &n_empty] {
            push_ctx.pushed_note_ts.insert(n.id.clone(), n.updated_at.clone());
        }

        let mut remote_merge_payload = serde_json::to_value(&base).unwrap();
        remote_merge_payload["id"] = json!("n-merge");
        remote_merge_payload["manual_notes"] = json!("リモート追記");

        let mut remote_conflict_payload = serde_json::to_value(&base).unwrap();
        remote_conflict_payload["id"] = json!("n-conflict");
        remote_conflict_payload["manual_notes"] = json!("リモート競合編集");

        let mut remote_skew_payload = serde_json::to_value(&base).unwrap();
        remote_skew_payload["id"] = json!("n-skew");
        remote_skew_payload["summary"] = json!("10分遅れ端末からの更新");

        let resp = super::super::v2::V2SyncResponse {
            protocol_version: 2,
            latest_seq: 100,
            next_seq: 100,
            has_more: false,
            accepted: Vec::new(),
            conflicts: vec![
                super::super::v2::V2ConflictItem {
                    entity_type: "note".to_string(),
                    id: "n-merge".to_string(),
                    reason: "version_mismatch".to_string(),
                    server_version: 4,
                    server_seq: 98,
                    deleted: false,
                    updated_at: "2026-12-17T10:01:00.000Z".to_string(),
                    device_id: "peer".to_string(),
                    payload: remote_merge_payload,
                },
                super::super::v2::V2ConflictItem {
                    entity_type: "note".to_string(),
                    id: "n-conflict".to_string(),
                    reason: "version_mismatch".to_string(),
                    server_version: 5,
                    server_seq: 99,
                    deleted: false,
                    updated_at: "2026-12-17T10:02:00.000Z".to_string(),
                    device_id: "peer".to_string(),
                    payload: remote_conflict_payload,
                },
                super::super::v2::V2ConflictItem {
                    entity_type: "note".to_string(),
                    id: "n-empty".to_string(),
                    reason: "empty_segments_overwrite".to_string(),
                    server_version: 6,
                    server_seq: 100,
                    deleted: false,
                    updated_at: "2026-12-17T10:03:00.000Z".to_string(),
                    device_id: "peer".to_string(),
                    payload: json!({ "segments": [] }),
                },
            ],
            failed: Vec::new(),
            changes: vec![super::super::v2::V2PulledChange {
                server_seq: 97,
                entity_type: "note".to_string(),
                id: "n-skew".to_string(),
                version: 4,
                deleted: false,
                // 10 minutes earlier than local updated_at!
                updated_at: "2026-12-17T09:50:00.000Z".to_string(),
                device_id: "skewed-peer".to_string(),
                payload: remote_skew_payload,
            }],
            server_time: "2026-12-17T10:03:01.000Z".to_string(),
        };

        let mut entity_meta = HashMap::new();
        let (changed, _errs, followup) = apply_v2_sync_response(
            &mut snap,
            &settings,
            "http://example.invalid",
            "local-dev",
            &push_ctx,
            &resp,
            &mut entity_meta,
            None,
            None,
            None,
            &|s| s,
        );
        assert!(changed);
        assert!(followup);

        // Clock-skewed pull applied via server_seq/version
        let skew_after = snap.notes.iter().find(|n| n.id == "n-skew").unwrap();
        assert_eq!(skew_after.summary, "10分遅れ端末からの更新");
        assert_eq!(skew_after.sync.remote_version, 4);

        // Auto-merged note combined tags + remote manual_notes and queued follow-up push
        let merge_after = snap.notes.iter().find(|n| n.id == "n-merge").unwrap();
        assert_eq!(merge_after.tags, vec!["local-tag".to_string()]);
        assert_eq!(merge_after.manual_notes, "リモート追記");
        assert_eq!(merge_after.sync.status, "pending");
        assert_eq!(merge_after.sync.remote_version, 4);
        assert!(storage::get_outbox_entry("note", "n-merge").unwrap().is_some());

        // Overlapping conflict saved to sync_conflicts and NEVER overwritten
        let conflict_after = snap.notes.iter().find(|n| n.id == "n-conflict").unwrap();
        assert_eq!(conflict_after.sync.status, "conflict");
        assert_eq!(conflict_after.manual_notes, "ローカル本文編集");
        assert!(storage::get_sync_conflict("note:n-conflict").unwrap().is_some());

        // Empty segments overwrite preserved local segments and saved conflict
        let empty_after = snap.notes.iter().find(|n| n.id == "n-empty").unwrap();
        assert_eq!(empty_after.sync.status, "conflict");
        assert_eq!(empty_after.segments.len(), 1);
        assert!(storage::get_sync_conflict("note:n-empty").unwrap().is_some());

        storage::close_cached_db();
        std::env::remove_var("NOTELET_DATA_DIR");
        let _ = std::fs::remove_dir_all(&dir);
    }
}