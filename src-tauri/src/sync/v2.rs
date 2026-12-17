use super::tailscale::{TailscaleServerProvider, PUSH_CHUNK_SIZE, PUSH_TIMEOUT};
use super::{compare_timestamps, utc_now_rfc3339};
use crate::models::{
    ActionItem, ChatHistoryItem, DictionaryEntry, Folder, Note, PopupChatSession, Recipe,
    SummaryRevision, SyncHandshakeInfo, TranscriptSegment,
};
use crate::storage;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const ENTITY_NOTE: &str = "note";
pub const ENTITY_CHAT: &str = "chat";
pub const ENTITY_FOLDER: &str = "folder";
pub const ENTITY_RECIPE: &str = "recipe";
pub const ENTITY_DICTIONARY: &str = "dictionary";

const HANDSHAKE_CACHE_TTL: Duration = Duration::from_secs(300);
const DEFAULT_PULL_LIMIT: usize = 200;
const MAX_PULL_LIMIT: usize = 500;
const MAX_PULL_PAGES: usize = 50;

pub fn current_platform() -> &'static str {
    if cfg!(target_os = "android") {
        "android"
    } else if cfg!(target_os = "ios") {
        "ios"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

pub fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[derive(Debug, Clone, Deserialize)]
struct RawHandshakeResponse {
    #[serde(default)]
    protocol_version: u32,
    #[serde(default)]
    server_version: String,
    #[serde(default)]
    server_time: Option<String>,
    #[serde(default)]
    latest_seq: i64,
    #[serde(default)]
    auth_required: bool,
    #[serde(default)]
    features: Vec<String>,
    #[serde(default)]
    entity_counts: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct V2ChangeInput {
    pub entity_type: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_version: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    pub deleted: bool,
    pub updated_at: String,
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct V2SyncRequest {
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub app_version: String,
    pub since_seq: i64,
    pub limit: usize,
    pub changes: Vec<V2ChangeInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct V2AcceptedItem {
    pub entity_type: String,
    pub id: String,
    pub version: u64,
    pub server_seq: i64,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct V2ConflictItem {
    pub entity_type: String,
    pub id: String,
    pub reason: String,
    #[serde(default)]
    pub server_version: u64,
    #[serde(default)]
    pub server_seq: i64,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct V2FailedItem {
    pub entity_type: String,
    pub id: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct V2PulledChange {
    pub server_seq: i64,
    pub entity_type: String,
    pub id: String,
    #[serde(default)]
    pub version: u64,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct V2SyncResponse {
    #[serde(default)]
    pub protocol_version: u32,
    #[serde(default)]
    pub server_time: String,
    #[serde(default)]
    pub latest_seq: i64,
    #[serde(default)]
    pub next_seq: i64,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub accepted: Vec<V2AcceptedItem>,
    #[serde(default)]
    pub conflicts: Vec<V2ConflictItem>,
    #[serde(default)]
    pub failed: Vec<V2FailedItem>,
    #[serde(default)]
    pub changes: Vec<V2PulledChange>,
}

struct CachedHandshake {
    info: SyncHandshakeInfo,
    checked_at: Instant,
}

fn handshake_cache() -> &'static Mutex<HashMap<String, CachedHandshake>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedHandshake>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn invalidate_handshake_cache() {
    handshake_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

pub fn get_cached_handshake(base_url: &str) -> Option<SyncHandshakeInfo> {
    let key = storage::server_url_hash(base_url);
    handshake_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .map(|entry| entry.info.clone())
}

pub fn record_cached_handshake(base_url: &str, info: SyncHandshakeInfo) {
    let key = storage::server_url_hash(base_url);
    handshake_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            key,
            CachedHandshake {
                info,
                checked_at: Instant::now(),
            },
        );
}

/// `GET /api/v2/handshake`.
/// Returns `Ok(None)` when the server answers 404/405 (legacy v1 server).
/// Fails loudly on 401/403 or other error responses.
pub async fn handshake(
    provider: &TailscaleServerProvider,
) -> Result<Option<SyncHandshakeInfo>, String> {
    let url = format!("{}/api/v2/handshake", provider.base_url());
    let resp = provider
        .send_with_retry(|client| provider.apply_auth(client.get(&url)))
        .await
        .map_err(|e| provider.format_reqwest_error("Notelet-Server handshake 接続エラー", &e))?;
    let status = resp.status();
    if matches!(status, StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED) {
        return Ok(None);
    }
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        return Err(provider.sanitize(format!(
            "Notelet-Server の認証に失敗しました ({status})。認証トークンを確認してください。"
        )));
    }
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(provider.sanitize(format!(
            "Notelet-Server handshake エラー ({status}): {body}"
        )));
    }
    let raw: RawHandshakeResponse = resp
        .json()
        .await
        .map_err(|e| provider.format_reqwest_error("Notelet-Server handshake 解析エラー", &e))?;
    Ok(Some(SyncHandshakeInfo {
        v2_supported: raw.protocol_version >= 2,
        protocol_version: raw.protocol_version,
        server_version: raw.server_version,
        server_time: raw.server_time,
        latest_seq: raw.latest_seq,
        auth_required: raw.auth_required,
        auth_ok: true,
        features: raw.features,
        entity_counts: raw.entity_counts,
    }))
}

pub async fn probe_handshake_cached(
    provider: &TailscaleServerProvider,
    force: bool,
) -> Result<Option<SyncHandshakeInfo>, String> {
    let key = storage::server_url_hash(provider.base_url());
    if !force {
        let cached = handshake_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .and_then(|entry| {
                if entry.checked_at.elapsed() < HANDSHAKE_CACHE_TTL {
                    Some(entry.info.clone())
                } else {
                    None
                }
            });
        if let Some(info) = cached {
            return Ok(if info.v2_supported { Some(info) } else { None });
        }
    }

    match handshake(provider).await? {
        Some(info) => {
            let v2_ok = info.v2_supported;
            record_cached_handshake(provider.base_url(), info.clone());
            Ok(if v2_ok { Some(info) } else { None })
        }
        None => {
            record_cached_handshake(
                provider.base_url(),
                SyncHandshakeInfo {
                    v2_supported: false,
                    protocol_version: 1,
                    server_version: "legacy".to_string(),
                    auth_ok: true,
                    ..Default::default()
                },
            );
            Ok(None)
        }
    }
}

async fn send_sync_v2_request(
    provider: &TailscaleServerProvider,
    req: &V2SyncRequest,
) -> Result<(V2SyncResponse, bool), String> {
    let url = format!("{}/api/v2/sync", provider.base_url());
    let resp = provider
        .send_with_retry(|client| {
            provider.apply_auth(client.post(&url).timeout(PUSH_TIMEOUT).json(req))
        })
        .await
        .map_err(|e| provider.format_reqwest_error("Notelet-Server v2 同期エラー", &e))?;
    let status = resp.status();
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        let body = resp.text().await.unwrap_or_default();
        return Err(provider.sanitize(format!(
            "Notelet-Server v2 認証エラー ({status}): {body}"
        )));
    }
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(provider.sanitize(format!(
            "Notelet-Server v2 同期エラー ({status}): {body}"
        )));
    }
    let parsed: V2SyncResponse = resp
        .json()
        .await
        .map_err(|e| provider.format_reqwest_error("Notelet-Server v2 応答解析エラー", &e))?;
    Ok((parsed, true))
}

fn is_auth_error_msg(msg: &str) -> bool {
    msg.contains("(401") || msg.contains("(403")
}

/// Calls `POST /api/v2/sync` with chunked pushes (batches of 10) and paginated pulls (`has_more`).
pub async fn sync_v2(
    provider: &TailscaleServerProvider,
    req: &V2SyncRequest,
) -> Result<V2SyncResponse, String> {
    let limit = if req.limit == 0 {
        DEFAULT_PULL_LIMIT
    } else {
        req.limit.clamp(1, MAX_PULL_LIMIT)
    };
    let mut combined = V2SyncResponse {
        protocol_version: 2,
        next_seq: req.since_seq,
        latest_seq: req.since_seq,
        ..Default::default()
    };
    let mut pull_cursor = req.since_seq;
    let mut has_more = false;
    let mut succeeded_requests = 0usize;
    let mut last_err: Option<String> = None;

    if !req.changes.is_empty() {
        for chunk in req.changes.chunks(PUSH_CHUNK_SIZE) {
            let chunk_req = V2SyncRequest {
                device_id: req.device_id.clone(),
                device_name: req.device_name.clone(),
                platform: req.platform.clone(),
                app_version: req.app_version.clone(),
                since_seq: pull_cursor,
                limit,
                changes: chunk.to_vec(),
            };
            match send_sync_v2_request(provider, &chunk_req).await {
                Ok((resp, _)) => {
                    succeeded_requests += 1;
                    if resp.protocol_version > 0 {
                        combined.protocol_version = resp.protocol_version;
                    }
                    if !resp.server_time.is_empty() {
                        combined.server_time = resp.server_time;
                    }
                    combined.latest_seq = combined.latest_seq.max(resp.latest_seq);
                    if resp.next_seq > pull_cursor {
                        pull_cursor = resp.next_seq;
                    }
                    has_more = resp.has_more;
                    combined.accepted.extend(resp.accepted);
                    combined.conflicts.extend(resp.conflicts);
                    combined.failed.extend(resp.failed);
                    combined.changes.extend(resp.changes);
                }
                Err(err) => {
                    if is_auth_error_msg(&err) {
                        return Err(err);
                    }
                    for item in chunk {
                        combined.failed.push(V2FailedItem {
                            entity_type: item.entity_type.clone(),
                            id: item.id.clone(),
                            error: err.clone(),
                        });
                    }
                    last_err = Some(err);
                }
            }
        }
        if succeeded_requests == 0 {
            if let Some(err) = last_err {
                return Err(err);
            }
        }
    } else {
        has_more = true;
    }

    if has_more {
        let mut remaining_pages = MAX_PULL_PAGES;
        while has_more && remaining_pages > 0 {
            remaining_pages -= 1;
            let pull_req = V2SyncRequest {
                device_id: req.device_id.clone(),
                device_name: req.device_name.clone(),
                platform: req.platform.clone(),
                app_version: req.app_version.clone(),
                since_seq: pull_cursor,
                limit,
                changes: Vec::new(),
            };
            let (resp, _) = send_sync_v2_request(provider, &pull_req).await?;
            succeeded_requests += 1;
            if resp.protocol_version > 0 {
                combined.protocol_version = resp.protocol_version;
            }
            if !resp.server_time.is_empty() {
                combined.server_time = resp.server_time;
            }
            combined.latest_seq = combined.latest_seq.max(resp.latest_seq);
            let advanced = resp.next_seq > pull_cursor;
            if advanced {
                pull_cursor = resp.next_seq;
            }
            combined.changes.extend(resp.changes);
            if !resp.has_more {
                has_more = false;
                break;
            }
            if !advanced {
                eprintln!(
                    "[notelet] v2 pull stopped: has_more=true but next_seq did not advance ({} -> {})",
                    pull_cursor, resp.next_seq
                );
                has_more = true;
                break;
            }
        }
    }

    if succeeded_requests == 0 {
        if let Some(err) = last_err {
            return Err(err);
        }
    }

    combined.changes.sort_by_key(|c| c.server_seq);
    let mut seen_seq = HashSet::new();
    combined.changes.retain(|c| {
        if c.server_seq <= 0 {
            true
        } else {
            seen_seq.insert(c.server_seq)
        }
    });
    combined.next_seq = pull_cursor;
    combined.has_more = has_more;
    Ok(combined)
}

#[derive(Debug, Clone)]
pub enum MergeOutcome {
    Merged(Box<Note>),
    NeedsUserResolution { reason: String },
}

fn note_base_kv_key(note_id: &str) -> String {
    format!("sync_base:{note_id}")
}

pub fn load_note_base(note_id: &str) -> Option<Note> {
    let raw = storage::kv_get(&note_base_kv_key(note_id)).ok()??;
    serde_json::from_str::<Note>(&raw).ok()
}

pub fn save_note_base(note: &Note) -> Result<(), String> {
    let raw = serde_json::to_string(note)
        .map_err(|e| format!("sync_base シリアライズ失敗 ({}): {e}", note.id))?;
    storage::kv_set(&note_base_kv_key(&note.id), &raw)
}

pub fn delete_note_base(note_id: &str) -> Result<(), String> {
    storage::kv_delete(&note_base_kv_key(note_id))
}

/// Parses a remote note payload faithfully without masking empty body fields,
/// so conflict inspection and 3-way merging see the exact remote values.
pub fn remote_payload_to_note(
    id: &str,
    updated_at: &str,
    payload: &Value,
    fallback: Option<&Note>,
) -> Note {
    let mut note = fallback.cloned().unwrap_or_else(|| Note {
        id: id.to_string(),
        title: String::new(),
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
    });
    note.id = id.to_string();
    if let Some(v) = payload.get("title").and_then(|v| v.as_str()) {
        note.title = v.to_string();
    }
    if let Some(v) = payload.get("created_at").and_then(|v| v.as_str()) {
        note.created_at = v.to_string();
    }
    if let Some(v) = payload.get("updated_at").and_then(|v| v.as_str()) {
        note.updated_at = v.to_string();
    } else if !updated_at.trim().is_empty() {
        note.updated_at = updated_at.to_string();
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
    if let Some(v) = payload.get("manual_notes").and_then(|v| v.as_str()) {
        note.manual_notes = v.to_string();
    }
    if let Some(v) = payload.get("segments") {
        if let Ok(segs) = serde_json::from_value::<Vec<TranscriptSegment>>(v.clone()) {
            note.segments = segs;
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
        if let Ok(items) = serde_json::from_value::<Vec<ActionItem>>(v.clone()) {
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
        if let Ok(history) = serde_json::from_value::<Vec<SummaryRevision>>(v.clone()) {
            note.summary_history = history;
        }
    }
    if let Some(v) = payload.get("imported_notion_page_id") {
        note.imported_notion_page_id = v.as_str().map(str::to_string);
    }
    note
}

fn synced_fields_equal(a: &Note, b: &Note) -> bool {
    a.title == b.title
        && a.created_at == b.created_at
        && a.duration_sec == b.duration_sec
        && a.folder_id == b.folder_id
        && a.tags == b.tags
        && a.participants == b.participants
        && a.manual_notes == b.manual_notes
        && a.segments == b.segments
        && a.summary == b.summary
        && a.decisions == b.decisions
        && a.action_items == b.action_items
        && a.follow_up_draft == b.follow_up_draft
        && a.asr_model_id == b.asr_model_id
        && a.asr_provider_label == b.asr_provider_label
        && a.language == b.language
        && a.diarization_supported == b.diarization_supported
        && a.pinned == b.pinned
        && a.summary_history == b.summary_history
        && a.imported_notion_page_id == b.imported_notion_page_id
}

fn merge_field<T: Clone + PartialEq>(
    field_name: &str,
    local: &T,
    remote: &T,
    base: &T,
) -> Result<T, String> {
    if local == remote {
        Ok(local.clone())
    } else if local == base {
        Ok(remote.clone())
    } else if remote == base {
        Ok(local.clone())
    } else {
        Err(format!("overlap:{field_name}"))
    }
}

/// Conservative 3-way field merge for note conflicts.
/// When `base` is available, independent non-overlapping field changes
/// (e.g. local `tags`/`folder_id`/`pinned` vs remote `manual_notes`/`summary`/`segments`)
/// merge cleanly. Any same-field divergence or missing base snapshot returns
/// `NeedsUserResolution` so content is never silently overwritten.
pub fn try_auto_merge_note_conflict(
    local: &Note,
    remote: &Note,
    base: Option<&Note>,
) -> MergeOutcome {
    if synced_fields_equal(local, remote) {
        return MergeOutcome::Merged(Box::new(local.clone()));
    }
    let Some(base) = base else {
        return MergeOutcome::NeedsUserResolution {
            reason: "no_base_snapshot".to_string(),
        };
    };

    let merge_result = (|| -> Result<Note, String> {
        let mut merged = local.clone();
        merged.title = merge_field("title", &local.title, &remote.title, &base.title)?;
        merged.created_at =
            merge_field("created_at", &local.created_at, &remote.created_at, &base.created_at)?;
        merged.duration_sec =
            merge_field("duration_sec", &local.duration_sec, &remote.duration_sec, &base.duration_sec)?;
        merged.folder_id =
            merge_field("folder_id", &local.folder_id, &remote.folder_id, &base.folder_id)?;
        merged.tags = merge_field("tags", &local.tags, &remote.tags, &base.tags)?;
        merged.participants =
            merge_field("participants", &local.participants, &remote.participants, &base.participants)?;
        merged.manual_notes =
            merge_field("manual_notes", &local.manual_notes, &remote.manual_notes, &base.manual_notes)?;
        merged.segments =
            merge_field("segments", &local.segments, &remote.segments, &base.segments)?;
        if merged.segments.is_empty() && (!local.segments.is_empty() || !remote.segments.is_empty())
        {
            return Err("empty_segments_overwrite".to_string());
        }
        merged.summary = merge_field("summary", &local.summary, &remote.summary, &base.summary)?;
        merged.decisions =
            merge_field("decisions", &local.decisions, &remote.decisions, &base.decisions)?;
        merged.action_items =
            merge_field("action_items", &local.action_items, &remote.action_items, &base.action_items)?;
        merged.follow_up_draft = merge_field(
            "follow_up_draft",
            &local.follow_up_draft,
            &remote.follow_up_draft,
            &base.follow_up_draft,
        )?;
        merged.asr_model_id =
            merge_field("asr_model_id", &local.asr_model_id, &remote.asr_model_id, &base.asr_model_id)?;
        merged.asr_provider_label = merge_field(
            "asr_provider_label",
            &local.asr_provider_label,
            &remote.asr_provider_label,
            &base.asr_provider_label,
        )?;
        merged.language =
            merge_field("language", &local.language, &remote.language, &base.language)?;
        merged.diarization_supported = merge_field(
            "diarization_supported",
            &local.diarization_supported,
            &remote.diarization_supported,
            &base.diarization_supported,
        )?;
        merged.pinned = merge_field("pinned", &local.pinned, &remote.pinned, &base.pinned)?;
        merged.summary_history = merge_field(
            "summary_history",
            &local.summary_history,
            &remote.summary_history,
            &base.summary_history,
        )?;
        merged.imported_notion_page_id = merge_field(
            "imported_notion_page_id",
            &local.imported_notion_page_id,
            &remote.imported_notion_page_id,
            &base.imported_notion_page_id,
        )?;
        Ok(merged)
    })();

    match merge_result {
        Ok(merged) => MergeOutcome::Merged(Box::new(merged)),
        Err(reason) => MergeOutcome::NeedsUserResolution { reason },
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct EntitySyncMeta {
    pub fp: String,
    pub version: u64,
}

fn entity_meta_kv_key(base_url: &str) -> String {
    format!("v2_entity_fps:{}", storage::server_url_hash(base_url))
}

pub fn entity_meta_map_key(entity_type: &str, entity_id: &str) -> String {
    format!("{entity_type}:{entity_id}")
}

pub fn load_entity_meta_map(base_url: &str) -> HashMap<String, EntitySyncMeta> {
    let key = entity_meta_kv_key(base_url);
    storage::kv_get(&key)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

pub fn save_entity_meta_map(
    base_url: &str,
    map: &HashMap<String, EntitySyncMeta>,
) -> Result<(), String> {
    let key = entity_meta_kv_key(base_url);
    let raw = serde_json::to_string(map)
        .map_err(|e| format!("v2_entity_fps シリアライズ失敗: {e}"))?;
    storage::kv_set(&key, &raw)
}

pub fn clear_entity_meta_map(base_url: &str) -> Result<(), String> {
    storage::kv_delete(&entity_meta_kv_key(base_url))
}

fn hash_json_value(v: &Value) -> String {
    let serialized = serde_json::to_vec(v).unwrap_or_default();
    format!("{:x}", Sha256::digest(&serialized))
}

pub fn folder_fingerprint(folder: &Folder) -> String {
    hash_json_value(&json!({
        "id": folder.id,
        "name": folder.name,
        "is_shared": folder.is_shared,
        "permission": folder.permission,
    }))
}

pub fn recipe_fingerprint(recipe: &Recipe) -> String {
    hash_json_value(&json!({
        "id": recipe.id,
        "name": recipe.name,
        "description": recipe.description,
        "prompt": recipe.prompt,
        "is_builtin": recipe.is_builtin,
    }))
}

pub fn dictionary_fingerprint(entry: &DictionaryEntry) -> String {
    hash_json_value(&json!({
        "id": entry.id,
        "term": entry.term,
        "reading": entry.reading,
        "note": entry.note,
        "scope": entry.scope,
    }))
}

pub fn chat_history_fingerprint(item: &ChatHistoryItem) -> String {
    serde_json::to_value(item)
        .map(|v| hash_json_value(&v))
        .unwrap_or_default()
}

pub fn popup_chat_fingerprint(session: &PopupChatSession) -> String {
    serde_json::to_value(session)
        .map(|v| hash_json_value(&v))
        .unwrap_or_default()
}

pub fn chat_history_v2_payload(item: &ChatHistoryItem) -> Value {
    let mut v = serde_json::to_value(item).unwrap_or_else(|_| json!({}));
    if let Some(obj) = v.as_object_mut() {
        obj.insert("kind".to_string(), Value::String("history".to_string()));
    }
    v
}

pub fn popup_chat_v2_payload(session: &PopupChatSession) -> Value {
    let mut v = serde_json::to_value(session).unwrap_or_else(|_| json!({}));
    if let Some(obj) = v.as_object_mut() {
        obj.insert("kind".to_string(), Value::String("popup".to_string()));
    }
    v
}

pub fn apply_v2_folder_change(
    folders: &mut Vec<Folder>,
    change: &V2PulledChange,
) -> bool {
    if change.deleted {
        if change.id == "personal" {
            return false;
        }
        let before = folders.len();
        folders.retain(|f| f.id != change.id);
        return folders.len() != before;
    }
    let mut parsed: Folder = match serde_json::from_value(change.payload.clone()) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("[notelet] v2 folder parse failed for id={}: {err}", change.id);
            return false;
        }
    };
    parsed.id = change.id.clone();
    parsed.is_shared = false;
    if !change.updated_at.trim().is_empty() {
        parsed.updated_at = change.updated_at.clone();
    }
    parsed.remote_version = change.version;
    if let Some(existing) = folders.iter_mut().find(|f| f.id == parsed.id) {
        if existing.remote_version > 0 && change.version > 0 && change.version < existing.remote_version {
            return false;
        }
        let changed = existing.name != parsed.name
            || existing.permission != parsed.permission
            || existing.remote_version != parsed.remote_version
            || existing.updated_at != parsed.updated_at;
        if changed {
            *existing = parsed;
        }
        changed
    } else {
        folders.push(parsed);
        true
    }
}

pub fn apply_v2_recipe_change(
    recipes: &mut Vec<Recipe>,
    change: &V2PulledChange,
) -> bool {
    if change.deleted {
        let before = recipes.len();
        recipes.retain(|r| r.id != change.id);
        return recipes.len() != before;
    }
    let mut parsed: Recipe = match serde_json::from_value(change.payload.clone()) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("[notelet] v2 recipe parse failed for id={}: {err}", change.id);
            return false;
        }
    };
    parsed.id = change.id.clone();
    if !change.updated_at.trim().is_empty() {
        parsed.updated_at = change.updated_at.clone();
    }
    parsed.remote_version = change.version;
    if let Some(existing) = recipes.iter_mut().find(|r| r.id == parsed.id) {
        if existing.remote_version > 0 && change.version > 0 && change.version < existing.remote_version {
            return false;
        }
        let changed = existing.name != parsed.name
            || existing.description != parsed.description
            || existing.prompt != parsed.prompt
            || existing.is_builtin != parsed.is_builtin
            || existing.remote_version != parsed.remote_version
            || existing.updated_at != parsed.updated_at;
        if changed {
            *existing = parsed;
        }
        changed
    } else {
        recipes.push(parsed);
        true
    }
}

pub fn apply_v2_dictionary_change(
    dictionary: &mut Vec<DictionaryEntry>,
    change: &V2PulledChange,
) -> bool {
    if change.deleted {
        let before = dictionary.len();
        dictionary.retain(|d| d.id != change.id);
        return dictionary.len() != before;
    }
    let mut parsed: DictionaryEntry = match serde_json::from_value(change.payload.clone()) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("[notelet] v2 dictionary parse failed for id={}: {err}", change.id);
            return false;
        }
    };
    parsed.id = change.id.clone();
    if !change.updated_at.trim().is_empty() {
        parsed.updated_at = change.updated_at.clone();
    }
    parsed.remote_version = change.version;
    if let Some(existing) = dictionary.iter_mut().find(|d| d.id == parsed.id) {
        if existing.remote_version > 0 && change.version > 0 && change.version < existing.remote_version {
            return false;
        }
        let changed = existing.term != parsed.term
            || existing.reading != parsed.reading
            || existing.note != parsed.note
            || existing.scope != parsed.scope
            || existing.remote_version != parsed.remote_version
            || existing.updated_at != parsed.updated_at;
        if changed {
            *existing = parsed;
        }
        changed
    } else {
        dictionary.push(parsed);
        true
    }
}

fn detect_chat_kind_and_payload(change: &V2PulledChange) -> Option<(&'static str, String, &Value)> {
    let inner = change
        .payload
        .get("payload")
        .filter(|v| v.is_object())
        .unwrap_or(&change.payload);
    let kind_str = change
        .payload
        .get("kind")
        .and_then(|v| v.as_str())
        .or_else(|| {
            if change.id.starts_with("history:") {
                Some("history")
            } else if change.id.starts_with("popup:") {
                Some("popup")
            } else {
                None
            }
        })?;
    match kind_str {
        "history" => {
            let raw_id = change
                .id
                .strip_prefix("history:")
                .unwrap_or(&change.id)
                .to_string();
            Some(("history", raw_id, inner))
        }
        "popup" => {
            let raw_id = change
                .id
                .strip_prefix("popup:")
                .unwrap_or(&change.id)
                .to_string();
            Some(("popup", raw_id, inner))
        }
        _ => None,
    }
}

pub fn apply_v2_chat_change(
    chat_history: &mut Vec<ChatHistoryItem>,
    popup_chat_sessions: &mut Vec<PopupChatSession>,
    change: &V2PulledChange,
) -> bool {
    let Some((kind, raw_id, inner)) = detect_chat_kind_and_payload(change) else {
        return false;
    };
    if change.deleted {
        if kind == "history" {
            let before = chat_history.len();
            chat_history.retain(|h| h.id != raw_id);
            return chat_history.len() != before;
        }
        let before = popup_chat_sessions.len();
        popup_chat_sessions.retain(|s| s.id != raw_id);
        return popup_chat_sessions.len() != before;
    }

    if kind == "history" {
        let Ok(mut item) = serde_json::from_value::<ChatHistoryItem>(inner.clone()) else {
            return false;
        };
        if item.id.trim().is_empty() {
            item.id = raw_id;
        }
        if let Some(existing) = chat_history.iter_mut().find(|h| h.id == item.id) {
            if compare_timestamps(&item.timestamp, &existing.timestamp)
                == std::cmp::Ordering::Greater
            {
                *existing = item;
                chat_history.sort_by(|a, b| compare_timestamps(&b.timestamp, &a.timestamp));
                chat_history.truncate(200);
                return true;
            }
            return false;
        }
        chat_history.push(item);
        chat_history.sort_by(|a, b| compare_timestamps(&b.timestamp, &a.timestamp));
        chat_history.truncate(200);
        true
    } else {
        let Ok(mut session) = serde_json::from_value::<PopupChatSession>(inner.clone()) else {
            return false;
        };
        if session.id.trim().is_empty() {
            session.id = raw_id;
        }
        if let Some(existing) = popup_chat_sessions.iter_mut().find(|s| s.id == session.id) {
            let prefer_local = existing.messages.len() > session.messages.len()
                || (existing.messages.len() == session.messages.len()
                    && compare_timestamps(&existing.updated_at, &session.updated_at)
                        != std::cmp::Ordering::Less);
            if prefer_local {
                return false;
            }
            *existing = session;
        } else {
            popup_chat_sessions.push(session);
        }
        popup_chat_sessions.sort_by(|a, b| compare_timestamps(&b.updated_at, &a.updated_at));
        popup_chat_sessions.truncate(100);
        true
    }
}

pub fn bump_timestamp_after(a: &str, b: &str) -> String {
    let now = utc_now_rfc3339();
    let max_ts = [a, b, now.as_str()]
        .into_iter()
        .max_by(|x, y| compare_timestamps(x, y))
        .unwrap_or(&now);
    if let Some(dt) = super::parse_rfc3339_utc(max_ts) {
        (dt + chrono::Duration::milliseconds(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    } else {
        now
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::tailscale::tests::{localhost_provider_with_token, spawn_mock_http_server};

    fn base_note() -> Note {
        Note {
            id: "n1".to_string(),
            title: "講義メモ".to_string(),
            created_at: "2026-12-17T00:00:00.000Z".to_string(),
            updated_at: "2026-12-17T00:00:00.000Z".to_string(),
            duration_sec: 120,
            folder_id: "personal".to_string(),
            tags: vec!["base".to_string()],
            participants: vec!["Alice".to_string()],
            manual_notes: "初期メモ".to_string(),
            segments: vec![TranscriptSegment {
                id: "s1".to_string(),
                start_ms: 0,
                end_ms: 1000,
                speaker: "Alice".to_string(),
                text: "発話1".to_string(),
            }],
            summary: "初期要約".to_string(),
            decisions: Vec::new(),
            action_items: Vec::new(),
            follow_up_draft: String::new(),
            asr_model_id: "whisper".to_string(),
            asr_provider_label: "Local".to_string(),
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

    #[tokio::test]
    async fn handshake_handles_200_401_404_and_405() {
        let ok_body = json!({
            "protocol_version": 2,
            "server_version": "0.4.0",
            "server_time": "2026-12-17T01:30:00.000Z",
            "latest_seq": 225,
            "auth_required": true,
            "features": ["sync_v2", "sse"],
            "entity_counts": { "note": 65, "chat": 41 }
        })
        .to_string();
        let (addr, cap) = spawn_mock_http_server(vec![
            ("200 OK", ok_body),
            ("401 Unauthorized", "secret-tok-99".to_string()),
            ("404 Not Found", r#"{"error":"not found"}"#.to_string()),
            ("405 Method Not Allowed", String::new()),
        ])
        .await;
        let provider = localhost_provider_with_token(addr, "secret-tok-99");

        let info = handshake(&provider).await.unwrap().unwrap();
        assert!(info.v2_supported);
        assert_eq!(info.protocol_version, 2);
        assert_eq!(info.server_version, "0.4.0");
        assert_eq!(info.latest_seq, 225);
        assert!(info.auth_ok);
        assert_eq!(info.entity_counts.get("note"), Some(&65));

        let err = handshake(&provider).await.unwrap_err();
        assert!(err.contains("401"));
        assert!(!err.contains("secret-tok-99"));

        assert_eq!(handshake(&provider).await.unwrap(), None);
        assert_eq!(handshake(&provider).await.unwrap(), None);

        let reqs = cap.lock().unwrap();
        assert_eq!(reqs.len(), 4);
        assert_eq!(reqs[0].0, "GET");
        assert_eq!(reqs[0].1, "/api/v2/handshake");
    }

    #[tokio::test]
    async fn sync_v2_chunks_pushes_and_paginates_pulls() {
        let changes: Vec<V2ChangeInput> = (0..12)
            .map(|i| V2ChangeInput {
                entity_type: ENTITY_NOTE.to_string(),
                id: format!("n{i}"),
                base_version: Some(1),
                idempotency_key: Some(format!("idem-{i}")),
                deleted: false,
                updated_at: "2026-12-17T01:00:00.000Z".to_string(),
                payload: json!({ "title": format!("Note {i}") }),
            })
            .collect();

        let page1 = json!({
            "protocol_version": 2,
            "server_time": "2026-12-17T01:00:01.000Z",
            "latest_seq": 15,
            "next_seq": 10,
            "has_more": true,
            "accepted": (0..10).map(|i| json!({
                "entity_type": "note",
                "id": format!("n{i}"),
                "version": 2,
                "server_seq": i + 1,
                "updated_at": "2026-12-17T01:00:01.000Z"
            })).collect::<Vec<_>>(),
            "conflicts": [],
            "failed": [],
            "changes": [{
                "server_seq": 10,
                "entity_type": "note",
                "id": "remote-1",
                "version": 1,
                "deleted": false,
                "updated_at": "2026-12-17T01:00:01.000Z",
                "device_id": "peer",
                "payload": { "title": "Remote 1" }
            }]
        })
        .to_string();

        let page2 = json!({
            "protocol_version": 2,
            "server_time": "2026-12-17T01:00:02.000Z",
            "latest_seq": 15,
            "next_seq": 12,
            "has_more": true,
            "accepted": (10..12).map(|i| json!({
                "entity_type": "note",
                "id": format!("n{i}"),
                "version": 2,
                "server_seq": i + 1,
                "updated_at": "2026-12-17T01:00:02.000Z"
            })).collect::<Vec<_>>(),
            "conflicts": [],
            "failed": [],
            "changes": [{
                "server_seq": 12,
                "entity_type": "note",
                "id": "remote-2",
                "version": 1,
                "deleted": false,
                "updated_at": "2026-12-17T01:00:02.000Z",
                "device_id": "peer",
                "payload": { "title": "Remote 2" }
            }]
        })
        .to_string();

        let page3 = json!({
            "protocol_version": 2,
            "server_time": "2026-12-17T01:00:03.000Z",
            "latest_seq": 15,
            "next_seq": 15,
            "has_more": false,
            "accepted": [],
            "conflicts": [],
            "failed": [],
            "changes": [{
                "server_seq": 15,
                "entity_type": "folder",
                "id": "f1",
                "version": 1,
                "deleted": false,
                "updated_at": "2026-12-17T01:00:03.000Z",
                "device_id": "peer",
                "payload": { "id": "f1", "name": "研究", "is_shared": false, "permission": "owner" }
            }]
        })
        .to_string();

        let (addr, cap) = spawn_mock_http_server(vec![
            ("200 OK", page1),
            ("200 OK", page2),
            ("200 OK", page3),
        ])
        .await;
        let provider = localhost_provider_with_token(addr, "tok");
        let resp = sync_v2(
            &provider,
            &V2SyncRequest {
                device_id: "dev-1".to_string(),
                device_name: "PC".to_string(),
                platform: "windows".to_string(),
                app_version: "0.36.0".to_string(),
                since_seq: 0,
                limit: 200,
                changes,
            },
        )
        .await
        .unwrap();

        assert_eq!(resp.accepted.len(), 12);
        assert_eq!(resp.changes.len(), 3);
        assert_eq!(resp.next_seq, 15);
        assert_eq!(resp.latest_seq, 15);
        assert!(!resp.has_more);

        let reqs = cap.lock().unwrap();
        assert_eq!(reqs.len(), 3);
        let b0: Value = serde_json::from_str(&reqs[0].2).unwrap();
        let b1: Value = serde_json::from_str(&reqs[1].2).unwrap();
        let b2: Value = serde_json::from_str(&reqs[2].2).unwrap();
        assert_eq!(b0["changes"].as_array().unwrap().len(), 10);
        assert_eq!(b1["changes"].as_array().unwrap().len(), 2);
        assert_eq!(b1["since_seq"], 10);
        assert_eq!(b2["changes"].as_array().unwrap().len(), 0);
        assert_eq!(b2["since_seq"], 12);
    }

    #[test]
    fn three_way_merge_auto_merges_disjoint_fields_and_flags_content_overlap() {
        let base = base_note();
        let mut local = base.clone();
        local.tags = vec!["exam".to_string()];
        local.folder_id = "uni".to_string();
        local.pinned = true;

        let mut remote = base.clone();
        remote.manual_notes = "リモートで追記したメモ".to_string();
        remote.summary = "更新された要約".to_string();
        remote.segments.push(TranscriptSegment {
            id: "s2".to_string(),
            start_ms: 1000,
            end_ms: 2000,
            speaker: "Bob".to_string(),
            text: "発話2".to_string(),
        });

        match try_auto_merge_note_conflict(&local, &remote, Some(&base)) {
            MergeOutcome::Merged(m) => {
                assert_eq!(m.tags, vec!["exam".to_string()]);
                assert_eq!(m.folder_id, "uni");
                assert!(m.pinned);
                assert_eq!(m.manual_notes, "リモートで追記したメモ");
                assert_eq!(m.summary, "更新された要約");
                assert_eq!(m.segments.len(), 2);
            }
            other => panic!("expected Merged, got {other:?}"),
        }

        // Overlapping manual_notes edit must NOT silently overwrite
        let mut local_overlap = base.clone();
        local_overlap.manual_notes = "ローカル編集".to_string();
        match try_auto_merge_note_conflict(&local_overlap, &remote, Some(&base)) {
            MergeOutcome::NeedsUserResolution { reason } => {
                assert_eq!(reason, "overlap:manual_notes");
            }
            other => panic!("expected NeedsUserResolution, got {other:?}"),
        }

        // Missing base snapshot is conservative
        match try_auto_merge_note_conflict(&local, &remote, None) {
            MergeOutcome::NeedsUserResolution { reason } => {
                assert_eq!(reason, "no_base_snapshot");
            }
            other => panic!("expected NeedsUserResolution, got {other:?}"),
        }

        // Empty segments must never wipe non-empty segments
        let mut remote_empty = base.clone();
        remote_empty.segments.clear();
        let mut local_segs = base.clone();
        local_segs.segments.push(TranscriptSegment {
            id: "s3".to_string(),
            start_ms: 2000,
            end_ms: 3000,
            speaker: "Alice".to_string(),
            text: "発話3".to_string(),
        });
        assert!(matches!(
            try_auto_merge_note_conflict(&local_segs, &remote_empty, Some(&base)),
            MergeOutcome::NeedsUserResolution { .. }
        ));
    }

    #[test]
    fn unified_entity_appliers_handle_upsert_and_tombstones() {
        let mut folders = vec![Folder {
            id: "personal".to_string(),
            name: "一般".to_string(),
            is_shared: false,
            permission: "owner".to_string(),
            updated_at: String::new(),
            remote_version: 0,
        }];
        let add_folder = V2PulledChange {
            server_seq: 1,
            entity_type: ENTITY_FOLDER.to_string(),
            id: "f-uni".to_string(),
            version: 2,
            deleted: false,
            updated_at: "2026-12-17T01:00:00.000Z".to_string(),
            device_id: "peer".to_string(),
            payload: json!({ "id": "f-uni", "name": "大学", "is_shared": false, "permission": "owner" }),
        };
        assert!(apply_v2_folder_change(&mut folders, &add_folder));
        assert_eq!(folders.len(), 2);
        assert_eq!(folders[1].remote_version, 2);

        // Cannot delete default "personal" folder
        let del_personal = V2PulledChange {
            server_seq: 2,
            entity_type: ENTITY_FOLDER.to_string(),
            id: "personal".to_string(),
            version: 3,
            deleted: true,
            updated_at: "2026-12-17T01:01:00.000Z".to_string(),
            device_id: "peer".to_string(),
            payload: json!({}),
        };
        assert!(!apply_v2_folder_change(&mut folders, &del_personal));
        assert!(folders.iter().any(|f| f.id == "personal"));

        // Recipe & dictionary upserts + deletes
        let mut recipes = Vec::new();
        assert!(apply_v2_recipe_change(
            &mut recipes,
            &V2PulledChange {
                server_seq: 3,
                entity_type: ENTITY_RECIPE.to_string(),
                id: "r1".to_string(),
                version: 1,
                deleted: false,
                updated_at: "2026-12-17T01:02:00.000Z".to_string(),
                device_id: "peer".to_string(),
                payload: json!({ "id": "r1", "name": "要約", "description": "d", "prompt": "p", "is_builtin": false }),
            }
        ));
        assert_eq!(recipes.len(), 1);
        assert!(apply_v2_recipe_change(
            &mut recipes,
            &V2PulledChange {
                server_seq: 4,
                entity_type: ENTITY_RECIPE.to_string(),
                id: "r1".to_string(),
                version: 2,
                deleted: true,
                updated_at: "2026-12-17T01:03:00.000Z".to_string(),
                device_id: "peer".to_string(),
                payload: json!({}),
            }
        ));
        assert!(recipes.is_empty());

        let mut dictionary = Vec::new();
        assert!(apply_v2_dictionary_change(
            &mut dictionary,
            &V2PulledChange {
                server_seq: 5,
                entity_type: ENTITY_DICTIONARY.to_string(),
                id: "d1".to_string(),
                version: 1,
                deleted: false,
                updated_at: "2026-12-17T01:04:00.000Z".to_string(),
                device_id: "peer".to_string(),
                payload: json!({ "id": "d1", "term": "国際関係論", "reading": "こくさいかんけいろん", "note": "", "scope": "personal" }),
            }
        ));
        assert_eq!(dictionary.len(), 1);

        // Chat upsert & tombstone
        let mut history = Vec::new();
        let mut popups = Vec::new();
        let h_item = ChatHistoryItem {
            id: "h1".to_string(),
            timestamp: "2026-12-17T01:05:00.000Z".to_string(),
            space_id: None,
            question: "Q?".to_string(),
            answer: "A!".to_string(),
            citations: Vec::new(),
            actions: Vec::new(),
            thinking: None,
        };
        assert!(apply_v2_chat_change(
            &mut history,
            &mut popups,
            &V2PulledChange {
                server_seq: 6,
                entity_type: ENTITY_CHAT.to_string(),
                id: "history:h1".to_string(),
                version: 1,
                deleted: false,
                updated_at: "2026-12-17T01:05:00.000Z".to_string(),
                device_id: "peer".to_string(),
                payload: chat_history_v2_payload(&h_item),
            }
        ));
        assert_eq!(history.len(), 1);
        assert!(apply_v2_chat_change(
            &mut history,
            &mut popups,
            &V2PulledChange {
                server_seq: 7,
                entity_type: ENTITY_CHAT.to_string(),
                id: "history:h1".to_string(),
                version: 2,
                deleted: true,
                updated_at: "2026-12-17T01:06:00.000Z".to_string(),
                device_id: "peer".to_string(),
                payload: json!({}),
            }
        ));
        assert!(history.is_empty());
    }
}
