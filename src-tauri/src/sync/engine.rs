use super::{
    build, is_provider_configured, load_provider_secrets, normalize_provider_id, parse_rfc3339_millis,
    utc_now_rfc3339, PresenceInfo, PushBatchOutcome, RemoteChatRecord, RemoteNote, SyncProvider,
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
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tauri::{AppHandle, Emitter};

pub const REMOTE_RECORDING_STALE_SECS: i64 = 180;
pub const RECORDING_HEARTBEAT_INTERVAL_SECS: u64 = 30;
pub const SYNC_DEBOUNCE_SECS: u64 = 3;
pub const SYNC_INTERVAL_SECS: u64 = 60;

const SYNC_RETRY_BASE_MS: i64 = 5_000;
pub const SYNC_RETRY_MAX_MS: i64 = 300_000;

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
    note.sync.next_retry_at = Some(next_at.to_rfc3339());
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

/// True when a sync payload carries no transcript/summary/manual content.
/// Such a payload must never be allowed to erase content that already exists.
fn payload_body_is_empty(payload: &Value) -> bool {
    let segments_empty = payload
        .get("segments")
        .and_then(|v| v.as_array())
        .map(|a| a.is_empty())
        .unwrap_or(true);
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
/// - An empty remote body never erases a non-empty local body, even when the
///   remote timestamp is newer.
fn should_apply_remote_note(existing: &Note, remote: &RemoteNote) -> bool {
    let remote_ms = parse_rfc3339_millis(&remote.updated_at);
    let local_ms = parse_rfc3339_millis(&existing.updated_at);
    if remote_ms < local_ms {
        return false;
    }
    if existing.sync.status == "pending" && remote_ms == local_ms {
        return false;
    }
    let remote_body_empty = payload_body_is_empty(&remote.payload);
    let local_body_empty = note_body_is_empty(existing);
    if remote_ms == local_ms {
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
        && note.summary.trim().is_empty()
}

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
    let mut merged = local.clone();
    let mut combined_chats = Vec::new();
    apply_remote_payload(&mut merged, &remote.payload, &mut combined_chats);
    merged.title = local.title.clone();
    merged.folder_id = local.folder_id.clone();
    merged.pinned = local.pinned;
    merged.tags = local.tags.clone();
    merged.participants = local.participants.clone();
    if !local.manual_notes.trim().is_empty() {
        merged.manual_notes = local.manual_notes.clone();
    }
    if !local.summary.trim().is_empty() {
        merged.summary = local.summary.clone();
    }
    merged.updated_at = local.updated_at.clone();
    let remote_ms = parse_rfc3339_millis(&remote.updated_at);
    let local_ms = parse_rfc3339_millis(&local.updated_at);
    if remote_ms >= local_ms && remote_ms > 0 {
        let bumped = remote_ms.saturating_add(1);
        if let Some(dt) = chrono::DateTime::from_timestamp_millis(bumped) {
            merged.updated_at = dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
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
    !(note_body_is_empty(note) && note.sync.last_synced_at.is_some())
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
        note.duration_sec = v;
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
        if let Some(v) = payload.get("segments") {
            match serde_json::from_value(v.clone()) {
                Ok(segs) => note.segments = segs,
                Err(err) => eprintln!(
                    "[notelet] sync failed to deserialize segments for note {}: {err}",
                    note.id
                ),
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

    for note in &mut guard.notes {
        let Some(pushed_ts) = pushed_local_updated_at.get(&note.id) else {
            continue;
        };
        if note.updated_at != *pushed_ts {
            // Note was edited while push was in flight; keep pending and never strip its body.
            continue;
        }
        if active_recording_note_id == Some(note.id.as_str()) {
            // Never mark synced or strip body while this note is actively recording.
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
        if let Some(pushed_remote) = push_batch
            .iter()
            .find(|r| r.id == note.id && !r.deleted && pushed_ok.contains(r.id.as_str()))
        {
            if parse_rfc3339_millis(&pushed_remote.updated_at)
                > parse_rfc3339_millis(&note.updated_at)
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

    for remote in pulled {
        if remote.deleted {
            if active_recording_note_id == Some(remote.id.as_str()) {
                continue;
            }
            if let Some(local) = guard.notes.iter().find(|n| n.id == remote.id) {
                let local_ms = parse_rfc3339_millis(&local.updated_at);
                let deleted_ms = parse_rfc3339_millis(&remote.updated_at);
                if local.sync.status == "pending" && deleted_ms > 0 && local_ms > deleted_ms {
                    continue;
                }
            }
            let notes_before = guard.notes.len();
            let deleted_before = guard.deleted_notes.len();
            guard.notes.retain(|n| n.id != remote.id);
            guard.deleted_notes.retain(|d| d.note_id != remote.id);
            if guard.notes.len() != notes_before || guard.deleted_notes.len() != deleted_before {
                did_change = true;
            }
            continue;
        }
        if let Some(existing) = guard.notes.iter_mut().find(|n| n.id == remote.id) {
            if active_recording_note_id == Some(existing.id.as_str()) {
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
            if settings.cloud_only_mode {
                strip_cloud_only_local_body(existing);
            }
            did_change = true;
        } else {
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
                                    && cur.updated_at >= session.updated_at) => {}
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
            next_history.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
            next_history.truncate(200);
            guard.chat_history = next_history;

            let mut next_popups: Vec<PopupChatSession> = popup_by_id.into_values().collect();
            next_popups.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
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
        guard.notes.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    }
    did_change
}

pub async fn run_sync_cycle(
    data: &Arc<Mutex<AppDataSnapshot>>,
    active_recording_note_id: Option<&Mutex<Option<String>>>,
    device_id: &str,
    _device_name: &str,
) -> Result<SyncCycleResult, String> {
    let _sync_guard = sync_cycle_mutex().lock().await;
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

    for note in &notes_snapshot {
        let status = note.sync.status.as_str();
        let due = status == "local"
            || status == "pending"
            || (status == "failed" && sync_retry_is_due(note));
        if !due {
            continue;
        }
        let chats = note_chat_sessions_for(&popup_chat_sessions, &note.id);
        let fname = folder_name(&note.folder_id);
        if is_stripped_cloud_only_pending(note) {
            // Fetch remote full body first so local metadata/renames never wipe cloud content.
            match run_with_schema_retry(schema_cache, &schema_key, provider.as_ref(), || {
                provider.fetch_note(&note.id)
            })
            .await
            {
                Ok(Some(remote)) if !remote.deleted => {
                    let merged = merge_local_metadata_onto_remote_cloud_only(
                        note, &remote, device_id, &fname, &chats,
                    );
                    pushed_local_updated_at.insert(note.id.clone(), note.updated_at.clone());
                    push_batch.push(merged);
                }
                Ok(_) => {
                    eprintln!(
                        "[notelet] sync skipped stripped cloud_only note {} (remote missing or deleted); keeping pending",
                        note.id
                    );
                }
                Err(err) => {
                    eprintln!(
                        "[notelet] sync failed to fetch remote for cloud_only note {}; keeping pending: {err}",
                        note.id
                    );
                }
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
        push_batch.push(RemoteNote {
            id: deleted.note_id.clone(),
            updated_at: deleted.deleted_at.clone(),
            deleted: true,
            device_id: device_id.to_string(),
            payload: json!({}),
        });
    }

    let push_outcome = match run_with_schema_retry(
        schema_cache,
        &schema_key,
        provider.as_ref(),
        || provider.push_notes_partial(&push_batch),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(e) => {
            let _ = storage::kv_set("last_sync_error", &e);
            return Err(e);
        }
    };

    // ローカルに同期済みノートが 0 件の場合はカーソルを使わず全件取得する（他デバイス初回接続時の取りこぼし防止）。
    let has_synced_local = notes_snapshot.iter().any(|n| n.sync.status == "synced");
    let cursor = if has_synced_local {
        storage::kv_get("sync_cursor")?.filter(|s| !s.trim().is_empty())
    } else {
        None
    };
    let (pulled, new_cursor) =
        run_with_schema_retry(schema_cache, &schema_key, provider.as_ref(), || {
            provider.pull_notes_since(cursor.clone())
        })
        .await
        .inspect_err(|e| {
            let _ = storage::kv_set("last_sync_error", e);
        })?;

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
        );
        if changed {
            storage::save_snapshot(&guard)?;
        }
        changed
    };

    if let Some(c) = new_cursor {
        if cursor.as_deref() != Some(c.as_str()) {
            let _ = storage::kv_set("sync_cursor", &c);
        }
    }
    let synced_at = utc_now_rfc3339();
    let _ = storage::kv_set("last_sync_at", &synced_at);
    let partial_error = if push_outcome.failed.is_empty() {
        let _ = storage::kv_delete("last_sync_error");
        None
    } else {
        let msg = format!(
            "{} 件のノート同期に失敗しました: {}",
            push_outcome.failed.len(),
            push_outcome
                .failed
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
    device_id: String,
    device_name: String,
) -> Result<AppDataSnapshot, String> {
    match run_sync_cycle(&data, active_recording_note_id.as_deref(), &device_id, &device_name).await {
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
        assert!(parse_rfc3339_millis(&merged.updated_at) > parse_rfc3339_millis(&remote.updated_at));
    }
}