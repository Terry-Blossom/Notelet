use super::{
    build, is_provider_configured, load_provider_secrets, normalize_provider_id, parse_rfc3339_millis,
    utc_now_rfc3339, PresenceInfo, RemoteChatRecord, RemoteNote, SyncProvider,
};
use crate::models::{
    AppDataSnapshot, AppSettings, ChatHistoryItem, Note, PopupChatSession, RemoteRecordingInfo,
};
use crate::storage;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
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
        || existing.folder_id != incoming.folder_id
        || existing.manual_notes != incoming.manual_notes
        || existing.segments != incoming.segments
        || existing.summary != incoming.summary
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
    let remote_body_empty = payload_body_is_empty(&remote.payload);
    let local_body_empty = note_body_is_empty(existing);
    if remote_ms == local_ms {
        // Tie: keep the local copy unless only the remote has content.
        return local_body_empty && !remote_body_empty;
    }
    // Remote is newer, but an empty body still must not erase local content.
    !(remote_body_empty && !local_body_empty)
}

/// A note that already synced content must not be published again with an empty
/// body: a transient empty state (e.g. segments cleared before re-transcription)
/// would otherwise wipe the server copy for every device.
fn should_push_note(note: &Note) -> bool {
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
            if let Ok(segs) = serde_json::from_value(v.clone()) {
                note.segments = segs;
            }
        }
        if let Some(v) = payload.get("summary").and_then(|v| v.as_str()) {
            note.summary = v.to_string();
        }
    }
    if let Some(v) = payload.get("decisions").and_then(|v| v.as_array()) {
        note.decisions = v
            .iter()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect();
    }
    if let Some(v) = payload.get("action_items") {
        if let Ok(items) = serde_json::from_value(v.clone()) {
            note.action_items = items;
        }
    }
    if let Some(v) = payload.get("follow_up_draft").and_then(|v| v.as_str()) {
        note.follow_up_draft = v.to_string();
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
    if let Some(v) = payload.get("summary_history") {
        if let Ok(h) = serde_json::from_value(v.clone()) {
            note.summary_history = h;
        }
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

pub async fn hydrate_cloud_only_note(
    note: &mut Note,
    settings: &AppSettings,
    popup_chat_sessions: &mut Vec<PopupChatSession>,
) -> Result<(), String> {
    if note.storage_mode != "cloud_only" {
        return Ok(());
    }
    if !note.summary.is_empty() || !note.manual_notes.is_empty() || !note.segments.is_empty() {
        return Ok(());
    }
    let Some(provider) = build_provider(settings)? else {
        return Err("クラウド同期が未設定のため、ノート本文を取得できません。".to_string());
    };
    let remote = provider
        .fetch_note(&note.id)
        .await?
        .ok_or_else(|| "クラウド上にノートが見つかりません。".to_string())?;
    let mut chats = Vec::new();
    apply_remote_payload(note, &remote.payload, &mut chats);
    merge_note_chat_sessions(popup_chat_sessions, &note.id, chats);
    Ok(())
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
}

pub fn sync_cycle_mutex() -> &'static tokio::sync::Mutex<()> {
    static SYNC_CYCLE_MUTEX: std::sync::OnceLock<tokio::sync::Mutex<()>> =
        std::sync::OnceLock::new();
    SYNC_CYCLE_MUTEX.get_or_init(|| tokio::sync::Mutex::new(()))
}

pub async fn run_sync_cycle(
    data: &Arc<Mutex<AppDataSnapshot>>,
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
        for note in &mut data.lock().unwrap_or_else(|e| e.into_inner()).notes {
            if note.sync.status == "pending" || note.sync.status == "failed" {
                note.sync.status = "local".to_string();
            }
        }
        let snap = data.lock().unwrap_or_else(|e| e.into_inner()).clone();
        return Ok(SyncCycleResult {
            snapshot: snap,
            last_sync_at: storage::kv_get("last_sync_at")?.filter(|s| !s.trim().is_empty()),
            last_error: None,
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

    let ensure = provider.ensure_schema().await;
    if let Err(ref e) = ensure {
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

    for note in &notes_snapshot {
        let status = note.sync.status.as_str();
        let due = status == "local"
            || status == "pending"
            || (status == "failed" && sync_retry_is_due(note));
        if !due || !should_push_note(note) {
            continue;
        }
        let chats = note_chat_sessions_for(&popup_chat_sessions, &note.id);
        let payload = note_sync_payload(note, &folder_name(&note.folder_id), &chats);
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

    if let Err(e) = provider.push_notes(&push_batch).await {
        let _ = storage::kv_set("last_sync_error", &e);
        return Err(e);
    }

    // ローカルに同期済みノートが 0 件の場合はカーソルを使わず全件取得する（他デバイス初回接続時の取りこぼし防止）。
    let has_synced_local = notes_snapshot.iter().any(|n| n.sync.status == "synced");
    let cursor = if has_synced_local {
        storage::kv_get("sync_cursor")?.filter(|s| !s.trim().is_empty())
    } else {
        None
    };
    let (pulled, new_cursor) = provider
        .pull_notes_since(cursor)
        .await
        .inspect_err(|e| {
            let _ = storage::kv_set("last_sync_error", e);
        })?;

    // チャット履歴（ChatView）およびポップアップチャットセッション（全スコープ）の双方向同期
    let mut chat_push_batch: Vec<RemoteChatRecord> = Vec::new();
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
    let mut chat_fp = String::with_capacity(chat_push_batch.len() * 40);
    for r in &chat_push_batch {
        chat_fp.push_str(&r.id);
        chat_fp.push('|');
        chat_fp.push_str(&r.updated_at);
        chat_fp.push(';');
    }
    let prev_chat_fp = storage::kv_get("last_pushed_chats_fp").ok().flatten();
    if prev_chat_fp.as_deref() != Some(chat_fp.as_str())
        && provider.push_chats(&chat_push_batch).await.is_ok()
    {
        let _ = storage::kv_set("last_pushed_chats_fp", &chat_fp);
    }
    let pulled_chats = provider.pull_chats().await.unwrap_or_default();

    let presences = if notes_snapshot.is_empty() {
        None
    } else {
        provider.list_presence().await.ok()
    };

    let mut merged_chats: HashMap<String, Vec<PopupChatSession>> = HashMap::new();

    {
        let mut guard = data.lock().unwrap_or_else(|e| e.into_inner());
        let local_device_id = device_id.to_string();
        let now_synced = utc_now_rfc3339();

        for note in &mut guard.notes {
            if (note.sync.status == "local"
                || note.sync.status == "pending"
                || note.sync.status == "failed")
                && push_batch.iter().any(|r| r.id == note.id && !r.deleted)
            {
                note.sync.status = "synced".to_string();
                note.sync.error = None;
                note.sync.last_synced_at = Some(now_synced.clone());
                clear_sync_retry(note);
                if settings.cloud_only_mode && sync_configured(&settings) {
                    strip_cloud_only_local_body(note);
                }
            }
        }

        for remote in pulled {
            if remote.deleted {
                guard.notes.retain(|n| n.id != remote.id);
                guard.deleted_notes.retain(|d| d.note_id != remote.id);
                continue;
            }
            if let Some(existing) = guard.notes.iter_mut().find(|n| n.id == remote.id) {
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
            }
        }

        for (note_id, chats) in merged_chats {
            merge_note_chat_sessions(&mut guard.popup_chat_sessions, &note_id, chats);
        }

        // notelet_chats テーブルから取得したチャット履歴・全ポップアップチャットをマージ
        if !pulled_chats.is_empty() {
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
                        history_by_id.remove(raw_id);
                    } else if rec.kind == "popup" {
                        let raw_id = rec.id.strip_prefix("popup:").unwrap_or(&rec.id);
                        popup_by_id.remove(raw_id);
                    }
                    continue;
                }
                if rec.kind == "history" {
                    if let Ok(item) = serde_json::from_value::<ChatHistoryItem>(rec.payload) {
                        history_by_id.entry(item.id.clone()).or_insert(item);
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
                            }
                        }
                    }
                }
            }

            let mut next_history: Vec<ChatHistoryItem> = history_by_id.into_values().collect();
            next_history.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
            next_history.truncate(200);
            guard.chat_history = next_history;

            let mut next_popups: Vec<PopupChatSession> = popup_by_id.into_values().collect();
            next_popups.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            next_popups.truncate(100);
            guard.popup_chat_sessions = next_popups;
        }

        if let Some(presences) = presences {
            for note in &mut guard.notes {
                let peer = presences
                    .iter()
                    .find(|p| p.note_id == note.id)
                    .filter(|p| presence_visible_to_peer(p, &local_device_id, Utc::now()));
                note.remote_recording = peer.map(|p| RemoteRecordingInfo {
                    device_id: p.device_id.clone(),
                    device_name: p.device_name.clone(),
                    note_id: p.note_id.clone(),
                    heartbeat_at: p.heartbeat_at.clone(),
                });
            }
        }

        guard.notes.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        storage::save_snapshot(&guard)?;
    }

    if let Some(c) = new_cursor {
        let _ = storage::kv_set("sync_cursor", &c);
    }
    let synced_at = utc_now_rfc3339();
    let _ = storage::kv_set("last_sync_at", &synced_at);
    let _ = storage::kv_delete("last_sync_error");

    let snap = data.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Ok(SyncCycleResult {
        snapshot: snap,
        last_sync_at: Some(synced_at),
        last_error: None,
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
    device_id: String,
    device_name: String,
) -> Result<AppDataSnapshot, String> {
    match run_sync_cycle(&data, &device_id, &device_name).await {
        Ok(res) => {
            emit_sync_status(&app, res.last_sync_at.clone(), res.last_error.clone());
            let _ = app.emit("snapshot-updated", res.snapshot.clone());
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
}