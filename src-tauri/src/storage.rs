use crate::models::{
    AppDataSnapshot, AppSettings, AuditEvent, ChatHistoryItem, DeletedNoteRecord, DictionaryEntry,
    Folder, Note, PopupChatSession, Recipe, SyncConflictRecord, SyncOutboxEntry,
};
use crate::secrets;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use rand::RngCore;
use rusqlite::{params, Connection, OptionalExtension};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;
use uuid::Uuid;

pub fn app_data_dir() -> PathBuf {
    // テストや検証用に、アプリデータのルートを環境変数で差し替えられるようにする。
    let custom = std::env::var_os("NOTELET_DATA_DIR");
    if let Some(custom) = custom {
        let dir = PathBuf::from(custom);
        if !dir.as_os_str().is_empty() {
            let _ = fs::create_dir_all(&dir);
            return dir;
        }
    }
    let dir = default_data_root().join("Notelet");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn default_data_root() -> PathBuf {
    #[cfg(target_os = "android")]
    {
        if let Some(dir) = android_app_files_dir() {
            return dir;
        }
    }
    dirs::data_local_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// Android のアプリ専用 files ディレクトリ。
/// dirs クレートは Android をサポートしないため、/proc/self/cmdline から
/// パッケージ名を求めて /data/data/<package>/files を使う。
#[cfg(target_os = "android")]
fn android_app_files_dir() -> Option<PathBuf> {
    let cmdline = fs::read_to_string("/proc/self/cmdline").ok()?;
    let package = cmdline.split('\0').next()?.trim();
    if package.is_empty() || !package.contains('.') {
        return None;
    }
    Some(PathBuf::from(format!("/data/data/{package}/files")))
}

pub fn migrate_legacy_app_data() {}

#[cfg(test)]
fn copy_missing_dir_contents(src: &Path, dst: &Path) {
    let _ = fs::create_dir_all(dst);
    let Ok(entries) = fs::read_dir(src) else {
        return;
    };
    for entry in entries.flatten() {
        let from = entry.path();
        let Some(name) = from.file_name() else {
            continue;
        };
        let to = dst.join(name);
        if from.is_dir() {
            if !to.exists() {
                let _ = fs::rename(&from, &to);
            } else {
                copy_missing_dir_contents(&from, &to);
            }
        } else if !to.exists() {
            let _ = fs::copy(&from, &to);
        }
    }
}

#[cfg(test)]
fn rewrite_legacy_paths(file: &Path, old_dir: &Path, new_dir: &Path) {
    let Ok(raw) = fs::read_to_string(file) else {
        return;
    };
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return;
    };
    let old_prefix = old_dir.to_string_lossy().to_string();
    let new_prefix = new_dir.to_string_lossy().to_string();
    let mut changed = false;
    if let Some(notes) = value.get_mut("notes").and_then(|v| v.as_array_mut()) {
        for note in notes {
            let Some(path) = note
                .get("audio_path")
                .and_then(|v| v.as_str()).map(|s| s.to_string())
            else {
                continue;
            };
            if !old_prefix.is_empty() && path.contains(&old_prefix) {
                note["audio_path"] =
                    serde_json::Value::String(path.replace(&old_prefix, &new_prefix));
                changed = true;
            }
        }
    }
    if let Some(settings) = value.get_mut("settings") {
        for key in ["whisper_cli_path", "parakeet_cli_path"] {
            let Some(path) = settings
                .get(key)
                .and_then(|v| v.as_str()).map(|s| s.to_string())
            else {
                continue;
            };
            if !old_prefix.is_empty() && path.contains(&old_prefix) {
                settings[key] =
                    serde_json::Value::String(path.replace(&old_prefix, &new_prefix));
                changed = true;
            }
        }
    }
    if changed {
        if let Ok(json) = serde_json::to_string_pretty(&value) {
            let _ = fs::write(file, json);
        }
    }
}

pub fn models_dir() -> PathBuf {
    let dir = app_data_dir().join("models");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn audio_dir() -> PathBuf {
    let dir = app_data_dir().join("audio");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn temp_recordings_dir() -> PathBuf {
    let dir = app_data_dir().join("temp_recordings");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn managed_audio_roots() -> Vec<PathBuf> {
    vec![audio_dir(), temp_recordings_dir()]
}

pub(crate) fn path_is_within(root: &Path, candidate: &Path) -> bool {
    candidate != root && candidate.starts_with(root)
}

/// アプリ管理下の音声ファイルのみ許可する。
/// `canonicalize` でシンボリックリンクを解決したうえで判定するため、`..` やリンクによる脱出も拒否する。
pub fn validate_managed_audio_path(path: &str) -> Option<PathBuf> {
    let candidate = Path::new(path);
    if !candidate.is_absolute() {
        return None;
    }
    let canonical = fs::canonicalize(candidate).ok()?;
    for root in managed_audio_roots() {
        if let Ok(root) = fs::canonicalize(&root) {
            if path_is_within(&root, &canonical) {
                return Some(canonical);
            }
        }
    }
    None
}

pub fn is_managed_audio_path(path: &str) -> bool {
    validate_managed_audio_path(path).is_some()
}

/// 管理下の音声パスのうち、対象ノート自身の保存ファイル（`<note_id>.wav[.enc]`）または一時録音のみ許可する。
pub fn validate_note_audio_path(path: &str, note_id: &str) -> Option<PathBuf> {
    let canonical = validate_managed_audio_path(path)?;
    let audio_root = fs::canonicalize(audio_dir()).ok()?;
    if !canonical.starts_with(&audio_root) {
        // temp_recordings 配下は録音中の一時ファイルとして許可する。
        return Some(canonical);
    }
    let file_name = canonical.file_name()?.to_string_lossy().to_string();
    if file_name == format!("{note_id}.wav") || file_name == format!("{note_id}.wav.enc") {
        Some(canonical)
    } else {
        None
    }
}

pub fn db_file_path() -> PathBuf {
    app_data_dir().join("notelet.db")
}

fn legacy_data_file_path() -> PathBuf {
    let primary = app_data_dir().join("notelet_data.json");
    if primary.exists() {
        primary
    } else {
        let alt = app_data_dir().join("data.json");
        if alt.exists() {
            alt
        } else {
            primary
        }
    }
}

fn legacy_journal_path() -> PathBuf {
    app_data_dir().join("notelet_journal.ndjson")
}

struct CachedDb {
    path: PathBuf,
    conn: Connection,
}

static DB_LOCK: Mutex<Option<CachedDb>> = Mutex::new(None);

fn open_db_at(path: &Path) -> Result<Connection, String> {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let conn = Connection::open(path).map_err(|e| format!("SQLite データベースを開けませんでした: {e}"))?;
    conn.busy_timeout(Duration::from_secs(5))
        .map_err(|e| format!("SQLite busy_timeout 設定失敗: {e}"))?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         CREATE TABLE IF NOT EXISTS notes (
             id TEXT PRIMARY KEY,
             updated_at TEXT NOT NULL,
             json TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_notes_updated_at ON notes (updated_at);
         CREATE TABLE IF NOT EXISTS kv (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS sync_outbox (
             entity_type TEXT NOT NULL,
             entity_id TEXT NOT NULL,
             op TEXT NOT NULL,
             local_rev INTEGER NOT NULL DEFAULT 0,
             base_version INTEGER,
             idempotency_key TEXT NOT NULL,
             retry_count INTEGER NOT NULL DEFAULT 0,
             next_retry_at TEXT,
             last_error TEXT,
             updated_at TEXT NOT NULL,
             PRIMARY KEY (entity_type, entity_id)
         );
         CREATE INDEX IF NOT EXISTS idx_sync_outbox_next_retry ON sync_outbox (next_retry_at);
         CREATE TABLE IF NOT EXISTS sync_conflicts (
             id TEXT PRIMARY KEY,
             entity_type TEXT NOT NULL,
             entity_id TEXT NOT NULL,
             reason TEXT NOT NULL,
             server_version INTEGER NOT NULL,
             local_payload TEXT NOT NULL,
             remote_payload TEXT NOT NULL,
             local_updated_at TEXT NOT NULL,
             remote_updated_at TEXT NOT NULL,
             created_at TEXT NOT NULL
         );
         CREATE UNIQUE INDEX IF NOT EXISTS idx_sync_conflicts_entity ON sync_conflicts (entity_type, entity_id);",
    )
    .map_err(|e| format!("SQLite スキーマ初期化に失敗: {e}"))?;
    Ok(conn)
}

fn with_db<T, F>(f: F) -> Result<T, String>
where
    F: FnOnce(&mut Connection) -> Result<T, String>,
{
    let target_path = db_file_path();
    let mut guard = DB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let needs_open = guard
        .as_ref()
        .is_none_or(|cached| cached.path != target_path)
        || !target_path.exists();
    if needs_open {
        *guard = None;
        let conn = open_db_at(&target_path)?;
        *guard = Some(CachedDb {
            path: target_path,
            conn,
        });
    }
    let cached = guard
        .as_mut()
        .ok_or_else(|| "SQLite 接続キャッシュの初期化に失敗しました".to_string())?;
    f(&mut cached.conn)
}

#[cfg(test)]
pub(crate) fn close_cached_db() {
    let mut guard = DB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    *guard = None;
}

pub fn kv_get(key: &str) -> Result<Option<String>, String> {
    with_db(|conn| {
        conn.query_row("SELECT value FROM kv WHERE key = ?1", params![key], |row| {
            row.get::<_, String>(0)
        })
        .optional()
        .map_err(|e| format!("SQLite kv 読み込みに失敗 ({key}): {e}"))
    })
}

pub fn kv_set(key: &str, value: &str) -> Result<(), String> {
    with_db(|conn| {
        conn.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )
        .map_err(|e| format!("SQLite kv 書き込みに失敗 ({key}): {e}"))?;
        Ok(())
    })
}

pub fn kv_delete(key: &str) -> Result<(), String> {
    with_db(|conn| {
        conn.execute("DELETE FROM kv WHERE key = ?1", params![key])
            .map_err(|e| format!("SQLite kv 削除に失敗 ({key}): {e}"))?;
        Ok(())
    })
}

pub fn server_url_hash(base_url: &str) -> String {
    use sha2::{Digest, Sha256};
    let canonical = base_url.trim().trim_end_matches('/').to_ascii_lowercase();
    let digest = Sha256::digest(canonical.as_bytes());
    let mut out = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub fn server_seq_kv_key(base_url: &str) -> String {
    format!("last_server_seq:{}", server_url_hash(base_url))
}

pub fn get_last_server_seq(base_url: &str) -> Result<i64, String> {
    let key = server_seq_kv_key(base_url);
    Ok(kv_get(&key)?
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|seq| *seq >= 0)
        .unwrap_or(0))
}

pub fn set_last_server_seq(base_url: &str, seq: i64) -> Result<(), String> {
    let key = server_seq_kv_key(base_url);
    kv_set(&key, &seq.max(0).to_string())
}

pub fn reset_last_server_seq(base_url: &str) -> Result<(), String> {
    let key = server_seq_kv_key(base_url);
    kv_delete(&key)
}

pub fn enqueue_outbox(entry: &SyncOutboxEntry) -> Result<(), String> {
    let base_version_i64 = entry.base_version.map(|v| v as i64);
    let local_rev_i64 = entry.local_rev as i64;
    with_db(|conn| {
        conn.execute(
            "INSERT INTO sync_outbox (
                 entity_type, entity_id, op, local_rev, base_version,
                 idempotency_key, retry_count, next_retry_at, last_error, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(entity_type, entity_id) DO UPDATE SET
                 idempotency_key = CASE
                     WHEN sync_outbox.op = excluded.op
                      AND sync_outbox.local_rev = excluded.local_rev
                      AND sync_outbox.base_version IS excluded.base_version
                     THEN sync_outbox.idempotency_key
                     ELSE excluded.idempotency_key
                 END,
                 retry_count = CASE
                     WHEN sync_outbox.op = excluded.op
                      AND sync_outbox.local_rev = excluded.local_rev
                      AND sync_outbox.base_version IS excluded.base_version
                     THEN sync_outbox.retry_count
                     ELSE excluded.retry_count
                 END,
                 next_retry_at = CASE
                     WHEN sync_outbox.op = excluded.op
                      AND sync_outbox.local_rev = excluded.local_rev
                      AND sync_outbox.base_version IS excluded.base_version
                     THEN sync_outbox.next_retry_at
                     ELSE excluded.next_retry_at
                 END,
                 last_error = CASE
                     WHEN sync_outbox.op = excluded.op
                      AND sync_outbox.local_rev = excluded.local_rev
                      AND sync_outbox.base_version IS excluded.base_version
                     THEN sync_outbox.last_error
                     ELSE excluded.last_error
                 END,
                 op = excluded.op,
                 local_rev = excluded.local_rev,
                 base_version = excluded.base_version,
                 updated_at = excluded.updated_at",
            params![
                entry.entity_type,
                entry.entity_id,
                entry.op,
                local_rev_i64,
                base_version_i64,
                entry.idempotency_key,
                entry.retry_count,
                entry.next_retry_at,
                entry.last_error,
                entry.updated_at,
            ],
        )
        .map_err(|e| format!("sync_outbox 書き込みに失敗: {e}"))?;
        Ok(())
    })
}

pub fn update_outbox_retry(
    entity_type: &str,
    entity_id: &str,
    retry_count: u32,
    next_retry_at: Option<&str>,
    last_error: Option<&str>,
) -> Result<(), String> {
    with_db(|conn| {
        conn.execute(
            "UPDATE sync_outbox
             SET retry_count = ?3, next_retry_at = ?4, last_error = ?5
             WHERE entity_type = ?1 AND entity_id = ?2",
            params![entity_type, entity_id, retry_count, next_retry_at, last_error],
        )
        .map_err(|e| format!("sync_outbox 再試行更新に失敗: {e}"))?;
        Ok(())
    })
}

pub fn reset_all_outbox_retries() -> Result<(), String> {
    with_db(|conn| {
        conn.execute(
            "UPDATE sync_outbox SET next_retry_at = NULL, last_error = NULL",
            [],
        )
        .map_err(|e| format!("sync_outbox 再試行リセットに失敗: {e}"))?;
        Ok(())
    })
}

fn map_outbox_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SyncOutboxEntry> {
    Ok(SyncOutboxEntry {
        entity_type: row.get(0)?,
        entity_id: row.get(1)?,
        op: row.get(2)?,
        local_rev: row.get::<_, i64>(3)?.max(0) as u64,
        base_version: row.get::<_, Option<i64>>(4)?.map(|v| v.max(0) as u64),
        idempotency_key: row.get(5)?,
        retry_count: row.get::<_, i64>(6)?.max(0) as u32,
        next_retry_at: row.get(7)?,
        last_error: row.get(8)?,
        updated_at: row.get(9)?,
    })
}

pub fn get_outbox_entry(
    entity_type: &str,
    entity_id: &str,
) -> Result<Option<SyncOutboxEntry>, String> {
    with_db(|conn| {
        conn.query_row(
            "SELECT entity_type, entity_id, op, local_rev, base_version,
                    idempotency_key, retry_count, next_retry_at, last_error, updated_at
             FROM sync_outbox
             WHERE entity_type = ?1 AND entity_id = ?2",
            params![entity_type, entity_id],
            map_outbox_row,
        )
        .optional()
        .map_err(|e| format!("sync_outbox 読み込みに失敗: {e}"))
    })
}

pub fn list_outbox() -> Result<Vec<SyncOutboxEntry>, String> {
    with_db(|conn| {
        let mut stmt = conn
            .prepare(
                "SELECT entity_type, entity_id, op, local_rev, base_version,
                        idempotency_key, retry_count, next_retry_at, last_error, updated_at
                 FROM sync_outbox
                 ORDER BY updated_at ASC, entity_type ASC, entity_id ASC",
            )
            .map_err(|e| format!("sync_outbox 一覧準備に失敗: {e}"))?;
        let rows = stmt
            .query_map([], map_outbox_row)
            .map_err(|e| format!("sync_outbox 一覧取得に失敗: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("sync_outbox 行解析に失敗: {e}"))?);
        }
        Ok(out)
    })
}

pub fn remove_outbox(entity_type: &str, entity_id: &str) -> Result<(), String> {
    with_db(|conn| {
        conn.execute(
            "DELETE FROM sync_outbox WHERE entity_type = ?1 AND entity_id = ?2",
            params![entity_type, entity_id],
        )
        .map_err(|e| format!("sync_outbox 削除に失敗: {e}"))?;
        Ok(())
    })
}

/// Returns `(pending_count, retry_count)`.
pub fn count_outbox() -> Result<(u64, u64), String> {
    with_db(|conn| {
        let pending: i64 = conn
            .query_row("SELECT COUNT(*) FROM sync_outbox", [], |r| r.get(0))
            .map_err(|e| format!("sync_outbox 件数取得に失敗: {e}"))?;
        let retry: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sync_outbox WHERE retry_count > 0",
                [],
                |r| r.get(0),
            )
            .map_err(|e| format!("sync_outbox 再試行件数取得に失敗: {e}"))?;
        Ok((pending.max(0) as u64, retry.max(0) as u64))
    })
}

fn map_conflict_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SyncConflictRecord> {
    Ok(SyncConflictRecord {
        id: row.get(0)?,
        entity_type: row.get(1)?,
        entity_id: row.get(2)?,
        reason: row.get(3)?,
        server_version: row.get::<_, i64>(4)?.max(0) as u64,
        local_payload: row.get(5)?,
        remote_payload: row.get(6)?,
        local_updated_at: row.get(7)?,
        remote_updated_at: row.get(8)?,
        created_at: row.get(9)?,
    })
}

pub fn upsert_sync_conflict(record: &SyncConflictRecord) -> Result<(), String> {
    with_db(|conn| {
        conn.execute(
            "INSERT INTO sync_conflicts (
                 id, entity_type, entity_id, reason, server_version,
                 local_payload, remote_payload, local_updated_at, remote_updated_at, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(entity_type, entity_id) DO UPDATE SET
                 reason = excluded.reason,
                 server_version = excluded.server_version,
                 local_payload = excluded.local_payload,
                 remote_payload = excluded.remote_payload,
                 local_updated_at = excluded.local_updated_at,
                 remote_updated_at = excluded.remote_updated_at,
                 created_at = excluded.created_at",
            params![
                record.id,
                record.entity_type,
                record.entity_id,
                record.reason,
                record.server_version as i64,
                record.local_payload,
                record.remote_payload,
                record.local_updated_at,
                record.remote_updated_at,
                record.created_at,
            ],
        )
        .map_err(|e| format!("sync_conflicts 保存に失敗: {e}"))?;
        Ok(())
    })
}

pub fn list_sync_conflicts() -> Result<Vec<SyncConflictRecord>, String> {
    with_db(|conn| {
        let mut stmt = conn
            .prepare(
                "SELECT id, entity_type, entity_id, reason, server_version,
                        local_payload, remote_payload, local_updated_at, remote_updated_at, created_at
                 FROM sync_conflicts
                 ORDER BY created_at DESC, entity_type ASC, entity_id ASC",
            )
            .map_err(|e| format!("sync_conflicts 一覧準備に失敗: {e}"))?;
        let rows = stmt
            .query_map([], map_conflict_row)
            .map_err(|e| format!("sync_conflicts 一覧取得に失敗: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("sync_conflicts 行解析に失敗: {e}"))?);
        }
        Ok(out)
    })
}

pub fn get_sync_conflict(conflict_id: &str) -> Result<Option<SyncConflictRecord>, String> {
    with_db(|conn| {
        conn.query_row(
            "SELECT id, entity_type, entity_id, reason, server_version,
                    local_payload, remote_payload, local_updated_at, remote_updated_at, created_at
             FROM sync_conflicts
             WHERE id = ?1",
            params![conflict_id],
            map_conflict_row,
        )
        .optional()
        .map_err(|e| format!("sync_conflicts 読み込みに失敗: {e}"))
    })
}

pub fn delete_sync_conflict(conflict_id: &str) -> Result<bool, String> {
    with_db(|conn| {
        let rows = conn
            .execute(
                "DELETE FROM sync_conflicts WHERE id = ?1",
                params![conflict_id],
            )
            .map_err(|e| format!("sync_conflicts 削除に失敗: {e}"))?;
        Ok(rows > 0)
    })
}

pub fn delete_sync_conflict_by_entity(entity_type: &str, entity_id: &str) -> Result<bool, String> {
    with_db(|conn| {
        let rows = conn
            .execute(
                "DELETE FROM sync_conflicts WHERE entity_type = ?1 AND entity_id = ?2",
                params![entity_type, entity_id],
            )
            .map_err(|e| format!("sync_conflicts 削除に失敗: {e}"))?;
        Ok(rows > 0)
    })
}

pub fn count_sync_conflicts() -> Result<u64, String> {
    with_db(|conn| {
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM sync_conflicts", [], |r| r.get(0))
            .map_err(|e| format!("sync_conflicts 件数取得に失敗: {e}"))?;
        Ok(count.max(0) as u64)
    })
}

pub(crate) fn default_folders() -> Vec<Folder> {
    vec![
        Folder {
            id: "personal".to_string(),
            name: "一般".to_string(),
            is_shared: false,
            permission: "owner".to_string(),
            updated_at: String::new(),
            remote_version: 0,
        },
        Folder {
            id: "meeting".to_string(),
            name: "会議".to_string(),
            is_shared: false,
            permission: "owner".to_string(),
            updated_at: String::new(),
            remote_version: 0,
        },
    ]
}

pub(crate) fn default_recipes() -> Vec<Recipe> {
    vec![
        Recipe {
            id: "recipe-minutes".to_string(),
            name: "標準議事録".to_string(),
            description: "議題・決定事項・担当者付きアクション項目に整理します".to_string(),
            prompt: "以下の文字起こしと手入力メモから、1) 概要（3行以内）、2) 決定事項、3) アクション項目（担当者と期限が会話に出た場合のみ記載）を日本語で整理してください。会話にない情報は推測で補わないでください。".to_string(),
            is_builtin: true,
            updated_at: String::new(),
            remote_version: 0,
        },
        Recipe {
            id: "recipe-1on1".to_string(),
            name: "1on1 振り返り".to_string(),
            description: "話された論点、困りごと、次の行動を抽出します".to_string(),
            prompt: "1on1の記録から、相談されたトピック、共有された事実、合意した次のステップを簡潔にまとめてください。".to_string(),
            is_builtin: true,
            updated_at: String::new(),
            remote_version: 0,
        },
        Recipe {
            id: "recipe-customer".to_string(),
            name: "顧客ヒアリング".to_string(),
            description: "要望・課題・導入条件を構造化します".to_string(),
            prompt: "顧客ヒアリングの文字起こしから、現在の課題、要望された機能や条件、次回までの宿題を抽出してください。".to_string(),
            is_builtin: true,
            updated_at: String::new(),
            remote_version: 0,
        },
    ]
}

fn write_meta_kv_in_tx(tx: &rusqlite::Transaction<'_>, snapshot: &AppDataSnapshot) -> Result<(), String> {
    let pairs: [(&str, String); 9] = [
        (
            "settings",
            serde_json::to_string(&snapshot.settings)
                .map_err(|e| format!("settings シリアライズ失敗: {e}"))?,
        ),
        (
            "folders",
            serde_json::to_string(&snapshot.folders)
                .map_err(|e| format!("folders シリアライズ失敗: {e}"))?,
        ),
        (
            "dictionary",
            serde_json::to_string(&snapshot.dictionary)
                .map_err(|e| format!("dictionary シリアライズ失敗: {e}"))?,
        ),
        (
            "recipes",
            serde_json::to_string(&snapshot.recipes)
                .map_err(|e| format!("recipes シリアライズ失敗: {e}"))?,
        ),
        (
            "audit_logs",
            serde_json::to_string(&snapshot.audit_logs)
                .map_err(|e| format!("audit_logs シリアライズ失敗: {e}"))?,
        ),
        (
            "chat_history",
            serde_json::to_string(&snapshot.chat_history)
                .map_err(|e| format!("chat_history シリアライズ失敗: {e}"))?,
        ),
        (
            "popup_chat_sessions",
            serde_json::to_string(&snapshot.popup_chat_sessions)
                .map_err(|e| format!("popup_chat_sessions シリアライズ失敗: {e}"))?,
        ),
        (
            "deleted_notes",
            serde_json::to_string(&snapshot.deleted_notes)
                .map_err(|e| format!("deleted_notes シリアライズ失敗: {e}"))?,
        ),
        ("schema_version", "1".to_string()),
    ];
    let mut stmt = tx
        .prepare(
            "INSERT INTO kv (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .map_err(|e| format!("kv 書き込み準備失敗: {e}"))?;
    for (k, v) in &pairs {
        stmt.execute(params![k, v])
            .map_err(|e| format!("kv 書き込み失敗 ({k}): {e}"))?;
    }
    Ok(())
}

fn write_snapshot_to_conn(conn: &mut Connection, snapshot: &AppDataSnapshot) -> Result<(), String> {
    let tx = conn
        .transaction()
        .map_err(|e| format!("SQLite トランザクション開始失敗: {e}"))?;

    let existing_ids: Vec<String> = {
        let mut stmt = tx
            .prepare("SELECT id FROM notes")
            .map_err(|e| format!("notes ID 取得失敗: {e}"))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| format!("notes ID 走査失敗: {e}"))?;
        rows.filter_map(Result::ok).collect()
    };

    let current_ids: std::collections::HashSet<&str> =
        snapshot.notes.iter().map(|n| n.id.as_str()).collect();
    {
        let mut del_stmt = tx
            .prepare("DELETE FROM notes WHERE id = ?1")
            .map_err(|e| format!("note 削除準備失敗: {e}"))?;
        for old_id in &existing_ids {
            if !current_ids.contains(old_id.as_str()) {
                del_stmt
                    .execute(params![old_id])
                    .map_err(|e| format!("note 削除失敗 ({old_id}): {e}"))?;
            }
        }
    }

    {
        let mut upsert_stmt = tx
            .prepare(
                "INSERT INTO notes (id, updated_at, json) VALUES (?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET
                     updated_at = excluded.updated_at,
                     json = excluded.json",
            )
            .map_err(|e| format!("note upsert 準備失敗: {e}"))?;
        for note in &snapshot.notes {
            let json = serde_json::to_string(note)
                .map_err(|e| format!("note シリアライズ失敗 ({}): {e}", note.id))?;
            upsert_stmt
                .execute(params![note.id, note.updated_at, json])
                .map_err(|e| format!("note 保存失敗 ({}): {e}", note.id))?;
        }
    }

    write_meta_kv_in_tx(&tx, snapshot)?;
    tx.commit()
        .map_err(|e| format!("SQLite コミット失敗: {e}"))?;
    Ok(())
}

fn rename_to_pre_sqlite_bak(path: &Path) {
    if !path.exists() {
        return;
    }
    let Some(file_name) = path.file_name() else {
        return;
    };
    let mut bak_name = file_name.to_os_string();
    bak_name.push(".pre-sqlite.bak");
    let bak_path = path.with_file_name(bak_name);
    if !bak_path.exists() {
        let _ = fs::rename(path, &bak_path);
    }
}

fn migrate_legacy_json_to_sqlite_if_needed(conn: &mut Connection) {
    let row_count: i64 = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM notes) + (SELECT COUNT(*) FROM kv)",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    if row_count > 0 {
        return;
    }

    let json_path = legacy_data_file_path();
    let journal = legacy_journal_path();
    if !json_path.exists() && !journal.exists() {
        return;
    }

    let raw = match fs::read_to_string(&json_path) {
        Ok(content) => content,
        Err(_) => {
            if journal.exists() {
                eprintln!("notelet: legacy JSON migration skipped (missing notelet_data.json, journal present)");
            }
            return;
        }
    };
    let mut snap = match serde_json::from_str::<AppDataSnapshot>(&raw) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("notelet: legacy JSON migration skipped (invalid JSON): {err}");
            return;
        }
    };
    apply_legacy_journal(&mut snap, &journal);
    snap.folders.retain(|f| f.id != "team-shared" && !f.is_shared);
    if snap.folders.is_empty() {
        snap.folders = default_folders();
    }
    if snap.recipes.is_empty() {
        snap.recipes = default_recipes();
    }

    if write_snapshot_to_conn(conn, &snap).is_ok() {
        rename_to_pre_sqlite_bak(&json_path);
        rename_to_pre_sqlite_bak(&journal);
    }
}

fn read_kv_json<T: serde::de::DeserializeOwned>(conn: &Connection, key: &str) -> Option<T> {
    let raw: String = conn
        .query_row("SELECT value FROM kv WHERE key = ?1", params![key], |row| {
            row.get(0)
        })
        .optional()
        .ok()??;
    serde_json::from_str(&raw).ok()
}

fn parse_note_row_json(raw: &str) -> Option<Note> {
    let mut note: Note = match serde_json::from_str(raw) {
        Ok(note) => note,
        Err(err) => {
            eprintln!(
                "[notelet] failed to deserialize note row JSON (len={}): {err}",
                raw.len()
            );
            return None;
        }
    };
    if note.imported_notion_page_id.is_none() && raw.contains("\"page_id\"") {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
            note.imported_notion_page_id = v
                .get("notion_sync")
                .or_else(|| v.get("sync"))
                .and_then(|s| s.get("page_id"))
                .and_then(|p| p.as_str())
                .map(str::to_string);
        }
    }
    note.normalize_legacy_fields();
    Some(note)
}

fn load_snapshot_from_conn(conn: &Connection) -> AppDataSnapshot {
    let mut snap = default_snapshot();
    match conn.prepare("SELECT id, json FROM notes ORDER BY updated_at DESC, id ASC") {
        Ok(mut stmt) => match stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) {
            Ok(rows) => {
                let mut notes: Vec<Note> = Vec::new();
                for row in rows {
                    match row {
                        Ok((id, raw)) => {
                            if let Some(note) = parse_note_row_json(&raw) {
                                notes.push(note);
                            } else {
                                eprintln!("[notelet] dropped unreadable note row id={id}");
                            }
                        }
                        Err(err) => {
                            eprintln!("[notelet] failed to read note row from sqlite: {err}");
                        }
                    }
                }
                notes.sort_by(|a, b| {
                    b.created_at
                        .cmp(&a.created_at)
                        .then_with(|| b.updated_at.cmp(&a.updated_at))
                        .then_with(|| a.id.cmp(&b.id))
                });
                snap.notes = notes;
            }
            Err(err) => {
                eprintln!("[notelet] failed to query notes table: {err}");
            }
        },
        Err(err) => {
            eprintln!("[notelet] failed to prepare notes query: {err}");
        }
    }
    if let Some(settings) = read_kv_json::<AppSettings>(conn, "settings") {
        snap.settings = settings;
    }
    if let Some(folders) = read_kv_json::<Vec<Folder>>(conn, "folders") {
        snap.folders = folders;
    }
    if let Some(dictionary) = read_kv_json::<Vec<DictionaryEntry>>(conn, "dictionary") {
        snap.dictionary = dictionary;
    }
    if let Some(recipes) = read_kv_json::<Vec<Recipe>>(conn, "recipes") {
        snap.recipes = recipes;
    }
    if let Some(audit_logs) = read_kv_json::<Vec<AuditEvent>>(conn, "audit_logs") {
        snap.audit_logs = audit_logs;
    }
    if let Some(chat_history) = read_kv_json::<Vec<ChatHistoryItem>>(conn, "chat_history") {
        snap.chat_history = chat_history;
    }
    if let Some(popup_chat_sessions) =
        read_kv_json::<Vec<PopupChatSession>>(conn, "popup_chat_sessions")
    {
        snap.popup_chat_sessions = popup_chat_sessions;
    }
    if let Some(deleted_notes) = read_kv_json::<Vec<DeletedNoteRecord>>(conn, "deleted_notes") {
        snap.deleted_notes = deleted_notes;
    }
    snap
}

pub fn load_snapshot() -> AppDataSnapshot {
    let mut snap = match with_db(|conn| {
        migrate_legacy_json_to_sqlite_if_needed(conn);
        Ok(load_snapshot_from_conn(conn))
    }) {
        Ok(snap) => snap,
        Err(err) => {
            eprintln!("[notelet] failed to open sqlite db: {err}");
            default_snapshot()
        }
    };
    snap.folders.retain(|f| f.id != "team-shared" && !f.is_shared);
    if snap.folders.is_empty() {
        snap.folders = default_folders();
    }
    if snap.recipes.is_empty() {
        snap.recipes = default_recipes();
    }
    if !cfg!(test) {
        let w = snapshot_writer();
        let mut last = w.last_saved.lock().unwrap_or_else(|e| e.into_inner());
        last.clear();
        for note in &snap.notes {
            last.insert(note.id.clone(), note_persistence_version(note));
        }
    }
    snap
}

fn default_snapshot() -> AppDataSnapshot {
    AppDataSnapshot {
        notes: Vec::new(),
        folders: default_folders(),
        dictionary: Vec::new(),
        recipes: default_recipes(),
        settings: AppSettings::default(),
        audit_logs: Vec::new(),
        chat_history: Vec::new(),
        popup_chat_sessions: Vec::new(),
        deleted_notes: Vec::new(),
    }
}

fn snapshot_meta(snapshot: &AppDataSnapshot) -> AppDataSnapshot {
    AppDataSnapshot {
        notes: Vec::new(),
        folders: snapshot.folders.clone(),
        dictionary: snapshot.dictionary.clone(),
        recipes: snapshot.recipes.clone(),
        settings: snapshot.settings.clone(),
        audit_logs: snapshot.audit_logs.clone(),
        chat_history: snapshot.chat_history.clone(),
        popup_chat_sessions: snapshot.popup_chat_sessions.clone(),
        deleted_notes: snapshot.deleted_notes.clone(),
    }
}

fn apply_legacy_journal(snapshot: &mut AppDataSnapshot, journal: &Path) {
    let Ok(raw) = fs::read_to_string(journal) else {
        return;
    };
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        // 末尾の書きかけ行は無視する。
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        match value["op"].as_str() {
            Some("meta") => {
                if let Ok(meta) =
                    serde_json::from_value::<AppDataSnapshot>(value["snapshot"].clone())
                {
                    // メタ情報のみ反映し、ジャーナルで既に適用したノートは保持する。
                    snapshot.folders = meta.folders;
                    snapshot.dictionary = meta.dictionary;
                    snapshot.recipes = meta.recipes;
                    snapshot.settings = meta.settings;
                    snapshot.audit_logs = meta.audit_logs;
                    snapshot.chat_history = meta.chat_history;
                    snapshot.popup_chat_sessions = meta.popup_chat_sessions;
                    snapshot.deleted_notes = meta.deleted_notes;
                }
            }
            Some("note") => {
                if let Ok(note) = serde_json::from_value::<Note>(value["note"].clone()) {
                    upsert_note(snapshot, note);
                }
            }
            Some("delete") => {
                if let Some(id) = value["id"].as_str() {
                    snapshot.notes.retain(|n| n.id != id);
                }
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct PendingDelta {
    meta: Option<AppDataSnapshot>,
    changed: std::collections::HashMap<String, Note>,
    removed: std::collections::HashSet<String>,
    versions: std::collections::HashMap<String, String>,
}

impl PendingDelta {
    fn is_empty(&self) -> bool {
        self.meta.is_none() && self.changed.is_empty() && self.removed.is_empty()
    }
}

struct PendingSave {
    delta: Option<PendingDelta>,
    seq: u64,
    in_flight: bool,
    flush_requested: bool,
}

fn merge_failed_delta(pending: &mut PendingDelta, failed: &PendingDelta) {
    for (id, note) in &failed.changed {
        if pending.removed.contains(id) {
            continue;
        }
        pending
            .changed
            .entry(id.clone())
            .or_insert_with(|| note.clone());
    }
    for id in &failed.removed {
        if pending.changed.contains_key(id) {
            continue;
        }
        pending.removed.insert(id.clone());
    }
    for (id, version) in &failed.versions {
        pending
            .versions
            .entry(id.clone())
            .or_insert_with(|| version.clone());
    }
    if pending.meta.is_none() {
        pending.meta = failed.meta.clone();
    }
}

struct SnapshotWriter {
    state: Mutex<PendingSave>,
    cv: Condvar,
    flushed_cv: Condvar,
    last_saved: Mutex<std::collections::HashMap<String, String>>,
}

static SNAPSHOT_WRITER: OnceLock<SnapshotWriter> = OnceLock::new();

fn write_delta(delta: &PendingDelta) -> Result<(), String> {
    with_db(|conn| {
        let tx = conn
            .transaction()
            .map_err(|e| format!("SQLite トランザクション開始失敗: {e}"))?;
        if !delta.removed.is_empty() {
            let mut del_stmt = tx
                .prepare("DELETE FROM notes WHERE id = ?1")
                .map_err(|e| format!("note 削除準備失敗: {e}"))?;
            for id in &delta.removed {
                del_stmt
                    .execute(params![id])
                    .map_err(|e| format!("note 削除失敗 ({id}): {e}"))?;
            }
        }
        if !delta.changed.is_empty() {
            let mut upsert_stmt = tx
                .prepare(
                    "INSERT INTO notes (id, updated_at, json) VALUES (?1, ?2, ?3)
                     ON CONFLICT(id) DO UPDATE SET
                         updated_at = excluded.updated_at,
                         json = excluded.json",
                )
                .map_err(|e| format!("note upsert 準備失敗: {e}"))?;
            for note in delta.changed.values() {
                let json = serde_json::to_string(note)
                    .map_err(|e| format!("note シリアライズ失敗 ({}): {e}", note.id))?;
                upsert_stmt
                    .execute(params![note.id, note.updated_at, json])
                    .map_err(|e| format!("note 保存失敗 ({}): {e}", note.id))?;
            }
        }
        if let Some(meta) = delta.meta.as_ref() {
            write_meta_kv_in_tx(&tx, meta)?;
        }
        tx.commit()
            .map_err(|e| format!("SQLite コミット失敗: {e}"))?;
        Ok(())
    })
}

fn snapshot_writer() -> &'static SnapshotWriter {
    SNAPSHOT_WRITER.get_or_init(|| {
        let writer = SnapshotWriter {
            state: Mutex::new(PendingSave {
                delta: None,
                seq: 0,
                in_flight: false,
                flush_requested: false,
            }),
            cv: Condvar::new(),
            flushed_cv: Condvar::new(),
            last_saved: Mutex::new(std::collections::HashMap::new()),
        };
        let _ = std::thread::Builder::new()
            .name("notelet-storage-writer".to_string())
            .spawn(|| {
                let w = snapshot_writer();
                loop {
                    let delta = {
                        let mut guard = w.state.lock().unwrap_or_else(|e| e.into_inner());
                        while guard.delta.as_ref().is_none_or(PendingDelta::is_empty) {
                            guard.flush_requested = false;
                            w.flushed_cv.notify_all();
                            guard = w.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                        if !guard.flush_requested {
                            let seq_seen = guard.seq;
                            // 250ms デバウンスで連続更新を合流させる。
                            let (g, _) = w
                                .cv
                                .wait_timeout_while(
                                    guard,
                                    Duration::from_millis(250),
                                    |st| st.seq == seq_seen && !st.flush_requested,
                                )
                                .unwrap_or_else(|e| e.into_inner());
                            guard = g;
                        }
                        let taken = guard.delta.take();
                        if taken.as_ref().is_some_and(|d| !d.is_empty()) {
                            guard.in_flight = true;
                        }
                        taken
                    };
                    let Some(delta) = delta else {
                        continue;
                    };
                    if delta.is_empty() {
                        continue;
                    }
                    if let Err(err) = write_delta(&delta) {
                        eprintln!("[notelet] async snapshot save failed: {err}");
                        // 失敗した変更を保留へ戻し、last_saved を巻き戻して再試行する。
                        let notify_flush = {
                            let mut guard = w.state.lock().unwrap_or_else(|e| e.into_inner());
                            guard.in_flight = false;
                            let pending = guard.delta.get_or_insert_with(PendingDelta::default);
                            merge_failed_delta(pending, &delta);
                            let had_flush = guard.flush_requested;
                            guard.flush_requested = false;
                            had_flush
                        };
                        let mut last = w.last_saved.lock().unwrap_or_else(|e| e.into_inner());
                        for (id, version) in &delta.versions {
                            if last.get(id) == Some(version) {
                                last.remove(id);
                            }
                        }
                        drop(last);
                        if notify_flush {
                            w.flushed_cv.notify_all();
                        }
                        std::thread::sleep(Duration::from_secs(1));
                        w.cv.notify_all();
                        continue;
                    }
                    let mut guard = w.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.in_flight = false;
                    if guard.delta.as_ref().is_none_or(PendingDelta::is_empty) {
                        guard.flush_requested = false;
                        w.flushed_cv.notify_all();
                    }
                }
            });
        writer
    })
}

fn note_persistence_version(note: &Note) -> String {
    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();
    for field in [
        note.title.as_str(),
        note.folder_id.as_str(),
        note.summary.as_str(),
        note.manual_notes.as_str(),
        note.follow_up_draft.as_str(),
    ] {
        hasher.update((field.len() as u64).to_le_bytes());
        hasher.update(field.as_bytes());
    }
    hasher.update((note.segments.len() as u64).to_le_bytes());
    for seg in &note.segments {
        hasher.update((seg.id.len() as u64).to_le_bytes());
        hasher.update(seg.id.as_bytes());
        hasher.update(seg.start_ms.to_le_bytes());
        hasher.update(seg.end_ms.to_le_bytes());
        hasher.update((seg.speaker.len() as u64).to_le_bytes());
        hasher.update(seg.speaker.as_bytes());
        hasher.update((seg.text.len() as u64).to_le_bytes());
        hasher.update(seg.text.as_bytes());
    }
    for list in [&note.tags, &note.participants, &note.decisions] {
        hasher.update((list.len() as u64).to_le_bytes());
        for item in list {
            hasher.update((item.len() as u64).to_le_bytes());
            hasher.update(item.as_bytes());
        }
    }
    hasher.update((note.action_items.len() as u64).to_le_bytes());
    for a in &note.action_items {
        hasher.update((a.id.len() as u64).to_le_bytes());
        hasher.update(a.id.as_bytes());
        hasher.update((a.text.len() as u64).to_le_bytes());
        hasher.update(a.text.as_bytes());
        hasher.update((a.assignee.len() as u64).to_le_bytes());
        hasher.update(a.assignee.as_bytes());
        hasher.update([u8::from(a.done)]);
    }
    hasher.update((note.summary_history.len() as u64).to_le_bytes());
    for rev in &note.summary_history {
        for field in [
            rev.id.as_str(),
            rev.created_at.as_str(),
            rev.model_label.as_str(),
            rev.summary.as_str(),
        ] {
            hasher.update((field.len() as u64).to_le_bytes());
            hasher.update(field.as_bytes());
        }
    }
    let content_fp = format!("{:x}", hasher.finalize());

    // updated_at を変えずに更新される本文・メタデータ・同期状態・storage_mode・音声保持状態等も差分判定に含める。
    serde_json::json!([
        note.created_at,
        note.updated_at,
        note.duration_sec,
        note.title,
        note.folder_id,
        note.summary.len(),
        note.manual_notes.len(),
        note.segments.len(),
        content_fp,
        note.asr_model_id,
        note.asr_provider_label,
        note.language,
        note.diarization_supported,
        note.pinned,
        note.storage_mode,
        note.audio_path,
        note.audio_encrypted,
        note.transcribe_pending,
        note.sync.status,
        note.sync.last_synced_at,
        note.sync.error,
        note.sync.retry_count,
        note.sync.next_retry_at,
        note.sync.remote_version,
        note.sync.local_rev,
        note.remote_recording,
        note.imported_notion_page_id,
    ])
    .to_string()
}

fn queue_snapshot_delta(
    snapshot: &AppDataSnapshot,
    last: &mut std::collections::HashMap<String, String>,
    delta: &mut PendingDelta,
) {
    delta.meta = Some(snapshot_meta(snapshot));

    let current_ids: std::collections::HashSet<&str> =
        snapshot.notes.iter().map(|n| n.id.as_str()).collect();
    for note in &snapshot.notes {
        let version = note_persistence_version(note);
        if last.get(&note.id) != Some(&version) {
            delta.changed.insert(note.id.clone(), note.clone());
            delta.removed.remove(&note.id);
            delta.versions.insert(note.id.clone(), version);
        }
    }
    let removed_ids: Vec<String> = last
        .keys()
        .filter(|id| !current_ids.contains(id.as_str()))
        .cloned()
        .collect();
    for id in removed_ids {
        delta.changed.remove(&id);
        delta.removed.insert(id.clone());
        delta.versions.insert(id, String::new());
    }
    for (id, version) in &delta.versions {
        if version.is_empty() {
            last.remove(id);
        } else {
            last.insert(id.clone(), version.clone());
        }
    }
}

pub fn save_snapshot(snapshot: &AppDataSnapshot) -> Result<(), String> {
    if cfg!(test) {
        return with_db(|conn| write_snapshot_to_conn(conn, snapshot));
    }
    let w = snapshot_writer();
    let mut last = w.last_saved.lock().unwrap_or_else(|e| e.into_inner());
    let mut guard = w.state.lock().unwrap_or_else(|e| e.into_inner());
    let delta = guard.delta.get_or_insert_with(PendingDelta::default);
    queue_snapshot_delta(snapshot, &mut last, delta);
    guard.seq = guard.seq.wrapping_add(1);
    w.cv.notify_all();
    Ok(())
}

pub fn flush_snapshot_sync_checked() -> Result<(), String> {
    if let Some(w) = SNAPSHOT_WRITER.get() {
        let mut flush_err: Option<String> = None;
        {
            let mut guard = w.state.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.delta.as_ref().is_none_or(PendingDelta::is_empty) || guard.in_flight {
                guard.flush_requested = true;
                w.cv.notify_all();
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                while !guard.delta.as_ref().is_none_or(PendingDelta::is_empty) || guard.in_flight {
                    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                    if remaining.is_zero() {
                        flush_err = Some(
                            "flush_snapshot_sync timed out waiting for writer thread".to_string(),
                        );
                        eprintln!("[notelet] flush_snapshot_sync timed out waiting for writer thread");
                        break;
                    }
                    let (g, timeout_res) = w
                        .flushed_cv
                        .wait_timeout(guard, remaining)
                        .unwrap_or_else(|e| e.into_inner());
                    guard = g;
                    if timeout_res.timed_out() {
                        flush_err = Some(
                            "flush_snapshot_sync timed out waiting for writer thread".to_string(),
                        );
                        eprintln!("[notelet] flush_snapshot_sync timed out waiting for writer thread");
                        break;
                    }
                    if !guard.flush_requested
                        && !guard.in_flight
                        && !guard.delta.as_ref().is_none_or(PendingDelta::is_empty)
                    {
                        flush_err =
                            Some("flush_snapshot_sync stopped after writer error".to_string());
                        eprintln!("[notelet] flush_snapshot_sync stopped after writer error");
                        break;
                    }
                }
            }
        }
        if let Some(err) = flush_err {
            return Err(err);
        }
        if let Err(err) = with_db(|conn| {
            conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);")
                .map_err(|e| format!("WAL checkpoint 失敗: {e}"))
        }) {
            eprintln!("[notelet] flush_snapshot_sync checkpoint error: {err}");
            return Err(err);
        }
    }
    Ok(())
}

pub fn flush_snapshot_sync() {
    let _ = flush_snapshot_sync_checked();
}

pub fn append_audit(snapshot: &mut AppDataSnapshot, action: &str, detail: &str) {
    // プライバシー原則: 文字起こし本文や音声内容を監査ログに含めない
    snapshot.audit_logs.insert(
        0,
        AuditEvent {
            id: Uuid::new_v4().to_string(),
            timestamp: crate::sync::utc_now_rfc3339(),
            action: action.to_string(),
            detail: detail.to_string(),
        },
    );
    if snapshot.audit_logs.len() > 500 {
        snapshot.audit_logs.truncate(500);
    }
}

fn dir_has_enc_files(dir: &Path) -> bool {
    fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.ends_with(".enc"))
        })
}

fn get_or_create_audio_key_with<G, S>(
    audio_root: &Path,
    get_secret: G,
    set_secret: S,
) -> Result<[u8; 32], String>
where
    G: FnOnce() -> Result<Option<String>, String>,
    S: FnOnce(&str) -> Result<(), String>,
{
    match get_secret()? {
        Some(encoded) => {
            let bytes = B64
                .decode(encoded)
                .map_err(|e| format!("音声暗号化キーのデコードに失敗しました: {e}"))?;
            if bytes.len() != 32 {
                return Err(format!(
                    "音声暗号化キーの長さが不正です ({} bytes)。既存音声を保護するため新しいキーは生成しません。",
                    bytes.len()
                ));
            }
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            Ok(key)
        }
        None => {
            if dir_has_enc_files(audio_root) {
                return Err(
                    "既存の暗号化音声ファイルが存在しますが音声暗号化キーを取得できないため、復号不能になるのを防ぐ目的で新規キー生成を中止しました。"
                        .to_string(),
                );
            }
            let mut key = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut key);
            set_secret(&B64.encode(key))?;
            Ok(key)
        }
    }
}

fn get_or_create_audio_key() -> Result<[u8; 32], String> {
    get_or_create_audio_key_with(
        &audio_dir(),
        || secrets::get_secret("audio_encryption_key"),
        |encoded| secrets::set_secret("audio_encryption_key", encoded),
    )
}

pub fn atomic_write_file(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = dest
        .parent()
        .ok_or_else(|| "保存先ディレクトリが不正です".to_string())?;
    fs::create_dir_all(parent).map_err(|e| format!("保存先ディレクトリの作成に失敗: {e}"))?;
    let tmp_name = format!(".tmp_{}", Uuid::new_v4());
    let tmp_path = parent.join(tmp_name);

    let write_res = (|| -> Result<(), String> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|e| format!("一時ファイルの作成に失敗: {e}"))?;
        f.write_all(bytes)
            .map_err(|e| format!("一時ファイルの書き込みに失敗: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("一時ファイルの同期に失敗: {e}"))?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    if let Err(e) = fs::rename(&tmp_path, dest) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("ファイルの置換に失敗: {e}"));
    }
    Ok(())
}

pub fn retain_audio_file_to_dir(
    temp_wav: &Path,
    dest_dir: &Path,
    note_id: &str,
    encrypt: bool,
) -> Result<(String, bool), String> {
    let ext = if encrypt { "wav.enc" } else { "wav" };
    let dest = dest_dir.join(format!("{note_id}.{ext}"));
    let data = fs::read(temp_wav).map_err(|e| format!("録音ファイルの読み込みに失敗: {e}"))?;
    if encrypt {
        let key = get_or_create_audio_key()?;
        let cipher = Aes256Gcm::new_from_slice(&key)
            .map_err(|e| format!("暗号化器の初期化に失敗: {e}"))?;
        let mut nonce_bytes = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ciphertext = cipher
            .encrypt(nonce, data.as_ref())
            .map_err(|e| format!("音声の暗号化に失敗: {e}"))?;
        let mut out = Vec::with_capacity(12 + ciphertext.len());
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ciphertext);
        atomic_write_file(&dest, &out).map_err(|e| format!("暗号化音声の保存に失敗: {e}"))?;
        Ok((dest.to_string_lossy().to_string(), true))
    } else {
        atomic_write_file(&dest, &data).map_err(|e| format!("音声ファイルの保存に失敗: {e}"))?;
        Ok((dest.to_string_lossy().to_string(), false))
    }
}

pub fn retain_audio_file(temp_wav: &Path, note_id: &str, encrypt: bool) -> Result<(String, bool), String> {
    if validate_managed_audio_path(&temp_wav.to_string_lossy()).is_none() {
        return Err("管理外の音声ファイルは取り込めません。".to_string());
    }
    retain_audio_file_to_dir(temp_wav, &audio_dir(), note_id, encrypt)
}

/// 未 finalize の WAV ファイル（RIFF / data チャンクサイズが 0 または実サイズと不整合）を
/// 実ファイルサイズから修復し、hound::WavReader 等で読み込める状態にする。
pub fn repair_unfinalized_wav(path: &Path) -> Result<bool, String> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("WAV ファイルを開けません: {e}"))?;
    let file_len = file
        .metadata()
        .map_err(|e| format!("WAV メタデータの取得に失敗: {e}"))?
        .len();
    if file_len < 44 {
        return Err("WAV ファイルが小さすぎます".to_string());
    }

    let mut header = [0u8; 12];
    file.read_exact(&mut header)
        .map_err(|e| format!("WAV ヘッダの読み込みに失敗: {e}"))?;
    if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
        return Err("RIFF/WAVE ヘッダではありません".to_string());
    }
    let riff_size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);

    let mut pos: u64 = 12;
    let mut block_align: u64 = 2;
    let mut data_chunk: Option<(u64, u32)> = None;

    while pos + 8 <= file_len {
        file.seek(SeekFrom::Start(pos))
            .map_err(|e| format!("WAV シークに失敗: {e}"))?;
        let mut chunk_hdr = [0u8; 8];
        if file.read_exact(&mut chunk_hdr).is_err() {
            break;
        }
        let chunk_id = &chunk_hdr[0..4];
        let chunk_size =
            u32::from_le_bytes([chunk_hdr[4], chunk_hdr[5], chunk_hdr[6], chunk_hdr[7]]);

        if chunk_id == b"fmt " && chunk_size >= 14 && pos + 8 + 14 <= file_len {
            let mut fmt_buf = [0u8; 14];
            if file.read_exact(&mut fmt_buf).is_ok() {
                let align = u16::from_le_bytes([fmt_buf[12], fmt_buf[13]]) as u64;
                if align > 0 {
                    block_align = align;
                }
            }
        } else if chunk_id == b"data" {
            data_chunk = Some((pos, chunk_size));
            break;
        }

        let padded = (chunk_size as u64) + ((chunk_size as u64) % 2);
        let Some(next_pos) = pos.checked_add(8).and_then(|p| p.checked_add(padded)) else {
            break;
        };
        if next_pos <= pos {
            break;
        }
        pos = next_pos;
    }

    let Some((data_pos, recorded_data_size)) = data_chunk else {
        return Err("WAV に data チャンクが見つかりません".to_string());
    };
    let data_start = data_pos + 8;
    let raw_data_bytes = file_len.saturating_sub(data_start);
    let aligned_data_bytes = if block_align > 1 {
        (raw_data_bytes / block_align) * block_align
    } else {
        raw_data_bytes
    }
    .min(u32::MAX as u64);

    let expected_riff_size = (data_start + aligned_data_bytes)
        .saturating_sub(8)
        .min(u32::MAX as u64) as u32;
    let expected_data_size = aligned_data_bytes as u32;

    if riff_size == expected_riff_size && recorded_data_size == expected_data_size {
        return Ok(false);
    }

    if raw_data_bytes > aligned_data_bytes {
        file.set_len(data_start + aligned_data_bytes)
            .map_err(|e| format!("WAV 末尾の切り詰めに失敗: {e}"))?;
    }

    file.seek(SeekFrom::Start(4))
        .map_err(|e| format!("RIFF サイズ位置へのシークに失敗: {e}"))?;
    file.write_all(&expected_riff_size.to_le_bytes())
        .map_err(|e| format!("RIFF サイズの更新に失敗: {e}"))?;

    file.seek(SeekFrom::Start(data_pos + 4))
        .map_err(|e| format!("data サイズ位置へのシークに失敗: {e}"))?;
    file.write_all(&expected_data_size.to_le_bytes())
        .map_err(|e| format!("data サイズの更新に失敗: {e}"))?;

    file.sync_all()
        .map_err(|e| format!("WAV 修復結果の同期に失敗: {e}"))?;
    Ok(true)
}

pub fn extract_note_id_from_temp_filename(fname: &str) -> Option<String> {
    let lower = fname.to_ascii_lowercase();
    if !lower.starts_with("rec_") || !lower.ends_with(".wav") {
        return None;
    }
    let stem = &fname[4..fname.len() - 4];
    let (note_part, uuid_part) = stem.rsplit_once('_')?;
    if note_part.is_empty() || Uuid::parse_str(uuid_part).is_err() {
        return None;
    }
    Some(note_part.to_string())
}

const TEMP_RECOVERY_MIN_AGE: Duration = Duration::from_secs(10);

fn remove_temp_file_logged(path: &Path, reason: &str) {
    if let Err(e) = fs::remove_file(path) {
        if e.kind() != std::io::ErrorKind::NotFound {
            eprintln!(
                "[storage] 一時録音ファイルの削除に失敗 ({reason}, {}): {e}",
                path.display()
            );
        }
    }
}

pub fn deterministic_recovered_note_id(fname: &str) -> String {
    let lower = fname.to_ascii_lowercase();
    let stem = if lower.starts_with("rec_") && lower.ends_with(".wav") && fname.len() > 8 {
        &fname[4..fname.len() - 4]
    } else {
        fname
    };
    if Uuid::parse_str(stem).is_ok() {
        return format!("recovered-{}", stem.to_ascii_lowercase());
    }
    if let Some((_, uuid_part)) = stem.rsplit_once('_') {
        if Uuid::parse_str(uuid_part).is_ok() {
            return format!("recovered-{}", uuid_part.to_ascii_lowercase());
        }
    }
    let sanitized: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = sanitized.trim_matches('-');
    if trimmed.is_empty() {
        "recovered-unknown".to_string()
    } else {
        format!("recovered-{trimmed}")
    }
}

fn inspect_wav_for_recovery(path: &Path) -> Option<u64> {
    let mut reader = hound::WavReader::open(path).ok()?;
    let spec = reader.spec();
    let sample_rate = spec.sample_rate.max(1) as u64;
    let frames = reader.duration() as u64;
    if frames < sample_rate {
        return None;
    }
    let has_signal = match spec.sample_format {
        hound::SampleFormat::Float => {
            let threshold = 16.0_f32 / 32768.0_f32;
            reader.samples::<f32>().any(|r| {
                r.map(|s| s.is_finite() && s.abs() > threshold)
                    .unwrap_or(false)
            })
        }
        hound::SampleFormat::Int => {
            let threshold: u32 = match spec.bits_per_sample {
                0..=8 => 0,
                9..=16 => 16,
                17..=24 => 4096,
                _ => 1_048_576,
            };
            reader
                .samples::<i32>()
                .any(|r| r.map(|s| s.unsigned_abs() > threshold).unwrap_or(false))
        }
    };
    if !has_signal {
        return None;
    }
    Some(frames.div_ceil(sample_rate))
}

pub fn cleanup_temp_recordings_for_note_in(temp_dir: &Path, note_id: &str) {
    let Ok(entries) = fs::read_dir(temp_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !fname.starts_with("rec_")
            || !path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.eq_ignore_ascii_case("wav"))
                .unwrap_or(false)
        {
            continue;
        }
        if extract_note_id_from_temp_filename(fname).as_deref() == Some(note_id) {
            remove_temp_file_logged(&path, "ノート削除");
        }
    }
}

pub fn recover_startup_temp_recordings_in(
    temp_dir: &Path,
    dest_audio_dir: &Path,
    snapshot: &mut AppDataSnapshot,
) -> usize {
    let Ok(entries) = fs::read_dir(temp_dir) else {
        return 0;
    };
    let encrypt = snapshot.settings.encrypt_retained_audio;
    let mut recovered = 0usize;

    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            fname.starts_with("rec_")
                && p.extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| ext.eq_ignore_ascii_case("wav"))
                    .unwrap_or(false)
        })
        .collect();
    files.sort();

    for path in files {
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        if std::time::SystemTime::now()
            .duration_since(mtime)
            .map(|age| age < TEMP_RECOVERY_MIN_AGE)
            .unwrap_or(true)
        {
            continue;
        }

        let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let matched_note_id = extract_note_id_from_temp_filename(fname);
        if let Some(ref nid) = matched_note_id {
            if snapshot.deleted_notes.iter().any(|d| d.note_id == *nid) {
                remove_temp_file_logged(&path, "削除済みノート");
                continue;
            }
        }

        let existing_idx = matched_note_id
            .as_ref()
            .and_then(|nid| snapshot.notes.iter().position(|n| n.id == *nid));
        if existing_idx.is_none() {
            let det_id = deterministic_recovered_note_id(fname);
            if snapshot.notes.iter().any(|n| n.id == det_id)
                || snapshot.deleted_notes.iter().any(|d| d.note_id == det_id)
            {
                remove_temp_file_logged(&path, "既に復旧済みまたは削除済み");
                continue;
            }
        }

        if meta.len() <= 44 {
            remove_temp_file_logged(&path, "ヘッダのみ");
            continue;
        }
        if let Err(e) = repair_unfinalized_wav(&path) {
            eprintln!(
                "[storage] 一時録音 WAV の修復に失敗 ({}): {e}",
                path.display()
            );
            continue;
        }
        let Some(duration_sec) = inspect_wav_for_recovery(&path) else {
            remove_temp_file_logged(&path, "1秒未満または無音/破損");
            continue;
        };

        if let Some(idx) = existing_idx {
            let note_id = snapshot.notes[idx].id.clone();
            let already_has_audio = snapshot.notes[idx]
                .audio_path
                .as_ref()
                .map(|p| Path::new(p).exists())
                .unwrap_or(false);
            if already_has_audio {
                remove_temp_file_logged(&path, "既存ノートに音声あり");
                continue;
            }
            match retain_audio_file_to_dir(&path, dest_audio_dir, &note_id, encrypt) {
                Ok((retained_path, enc)) => {
                    let note = &mut snapshot.notes[idx];
                    note.audio_path = Some(retained_path);
                    note.audio_encrypted = enc;
                    note.transcribe_pending = true;
                    if note.duration_sec == 0 {
                        note.duration_sec = duration_sec;
                    }
                    note.updated_at = crate::sync::utc_now_rfc3339();
                    remove_temp_file_logged(&path, "既存ノートへ復旧完了");
                    recovered += 1;
                }
                Err(e) => {
                    eprintln!(
                        "[storage] 既存ノートへの音声復旧保存に失敗 (note_id={note_id}, {}): {e}",
                        path.display()
                    );
                }
            }
        } else {
            let new_id = deterministic_recovered_note_id(fname);
            match retain_audio_file_to_dir(&path, dest_audio_dir, &new_id, encrypt) {
                Ok((retained_path, enc)) => {
                    let now = crate::sync::utc_now_rfc3339();
                    let folder_id = snapshot
                        .folders
                        .first()
                        .map(|f| f.id.clone())
                        .unwrap_or_else(|| "personal".to_string());
                    let new_note = Note {
                        id: new_id,
                        title: "復旧された録音ノート".to_string(),
                        created_at: now.clone(),
                        updated_at: now,
                        duration_sec,
                        folder_id,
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
                        language: snapshot.settings.language.clone(),
                        diarization_supported: false,
                        sync: Default::default(),
                        audio_path: Some(retained_path),
                        audio_encrypted: enc,
                        storage_mode: "local".to_string(),
                        pinned: false,
                        summary_history: Vec::new(),
                        transcribe_pending: true,
                        remote_recording: None,
                        imported_notion_page_id: None,
                    };
                    upsert_note(snapshot, new_note);
                    remove_temp_file_logged(&path, "孤立ノートとして復旧完了");
                    recovered += 1;
                }
                Err(e) => {
                    eprintln!(
                        "[storage] 孤立録音ノートの音声復旧保存に失敗 (note_id={new_id}, {}): {e}",
                        path.display()
                    );
                }
            }
        }
    }

    recovered
}

pub fn recover_startup_temp_recordings(snapshot: &mut AppDataSnapshot) -> usize {
    let temp_dir = app_data_dir().join("temp_recordings");
    let dest_dir = audio_dir();
    recover_startup_temp_recordings_in(&temp_dir, &dest_dir, snapshot)
}

pub fn read_retained_audio_bytes(path: &str, encrypted: bool) -> Result<Vec<u8>, String> {
    if validate_managed_audio_path(path).is_none() {
        return Err("管理外の音声ファイルは読み込めません。".to_string());
    }
    let raw = fs::read(path).map_err(|e| format!("録音ファイルの読み込みに失敗: {e}"))?;
    if !encrypted {
        return Ok(raw);
    }
    if raw.len() < 12 {
        return Err("暗号化音声データが破損しています".to_string());
    }
    let key = get_or_create_audio_key()?;
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|e| format!("復号器の初期化に失敗: {e}"))?;
    let nonce = Nonce::from_slice(&raw[..12]);
    cipher
        .decrypt(nonce, &raw[12..])
        .map_err(|e| format!("音声の復号に失敗しました: {e}"))
}

pub fn recover_orphan_temp_audio(note_id: &str, encrypt: bool) -> Option<(String, bool)> {
    let temp_dir = app_data_dir().join("temp_recordings");
    let entries = fs::read_dir(&temp_dir).ok()?;
    let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let p = entry.path();
        let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if fname.starts_with("live_") || !fname.contains(note_id) {
            continue;
        }
        let is_audio = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("wav"))
            .unwrap_or(false);
        if !is_audio {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            if meta.len() > 1000 {
                let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                if newest.as_ref().map(|(t, _)| mtime > *t).unwrap_or(true) {
                    newest = Some((mtime, p));
                }
            }
        }
    }
    let (_, cand_path) = newest?;
    let res = retain_audio_file(&cand_path, note_id, encrypt).ok()?;
    let _ = fs::remove_file(&cand_path);
    Some(res)
}

pub fn remove_file_if_exists(path: &str) {
    // 管理ディレクトリ配下のみ削除する（任意ファイル削除の防止）。
    if let Some(p) = validate_managed_audio_path(path) {
        let _ = fs::remove_file(p);
    }
}

pub fn export_all_json(snapshot: &AppDataSnapshot) -> Result<String, String> {
    serde_json::to_string_pretty(snapshot).map_err(|e| format!("エクスポート生成に失敗: {e}"))
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ExportFileResult {
    pub path: String,
    pub shared: bool,
    pub display_location: String,
}

pub fn export_dir() -> PathBuf {
    if let Some(custom) = std::env::var_os("NOTELET_EXPORT_DIR") {
        let dir = PathBuf::from(custom);
        if !dir.as_os_str().is_empty() {
            let _ = fs::create_dir_all(&dir);
            return dir;
        }
    }
    #[cfg(target_os = "android")]
    {
        let dir = app_data_dir().join("exports");
        let _ = fs::create_dir_all(&dir);
        return dir;
    }
    #[cfg(not(target_os = "android"))]
    {
        let dir = dirs::download_dir()
            .or_else(dirs::document_dir)
            .unwrap_or_else(|| app_data_dir().join("exports"));
        let _ = fs::create_dir_all(&dir);
        dir
    }
}

fn is_windows_reserved_stem(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub fn sanitize_export_filename(name: &str) -> String {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name);
    let mut cleaned: String = base
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .collect();
    cleaned = cleaned
        .trim()
        .trim_end_matches(['.', ' '])
        .trim_start_matches('.')
        .to_string();

    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return "notelet-export.dat".to_string();
    }

    let (stem, ext) = match cleaned.rfind('.') {
        Some(idx) if idx > 0 && idx + 1 < cleaned.len() => {
            (&cleaned[..idx], Some(&cleaned[idx + 1..]))
        }
        _ => (cleaned.as_str(), None),
    };

    let mut safe_stem = if is_windows_reserved_stem(stem) {
        format!("_{stem}")
    } else {
        stem.to_string()
    };

    let max_stem_chars = match ext {
        Some(e) => 120usize.saturating_sub(e.chars().count() + 1).max(16),
        None => 120,
    };
    if safe_stem.chars().count() > max_stem_chars {
        safe_stem = safe_stem.chars().take(max_stem_chars).collect();
        safe_stem = safe_stem.trim_end_matches(['.', ' ']).to_string();
        if safe_stem.is_empty() {
            safe_stem = "notelet-export".to_string();
        }
    }

    match ext {
        Some(e) => format!("{safe_stem}.{e}"),
        None => safe_stem,
    }
}

pub fn write_export_file_to_dir(dir: &Path, file_name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("エクスポート先フォルダの作成に失敗: {e}"))?;
    let safe_name = sanitize_export_filename(file_name);
    let mut dest = dir.join(&safe_name);
    if dest.exists() {
        let (stem, ext) = match safe_name.rfind('.') {
            Some(idx) if idx > 0 && idx + 1 < safe_name.len() => {
                (&safe_name[..idx], Some(&safe_name[idx + 1..]))
            }
            _ => (safe_name.as_str(), None),
        };
        let mut found = None;
        for n in 2..=9999 {
            let candidate_name = match ext {
                Some(e) => format!("{stem}_{n}.{e}"),
                None => format!("{stem}_{n}"),
            };
            let candidate = dir.join(candidate_name);
            if !candidate.exists() {
                found = Some(candidate);
                break;
            }
        }
        dest = found.unwrap_or_else(|| {
            let fallback_name = match ext {
                Some(e) => format!("{stem}_{}.{e}", Uuid::new_v4()),
                None => format!("{stem}_{}", Uuid::new_v4()),
            };
            dir.join(fallback_name)
        });
    }
    if dest.parent() != Some(dir) {
        return Err("不正なエクスポートファイル名です".to_string());
    }
    atomic_write_file(&dest, bytes)
        .map_err(|e| format!("エクスポートファイルの書き込みに失敗: {e}"))?;
    Ok(dest)
}

pub fn write_export_file(file_name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    write_export_file_to_dir(&export_dir(), file_name, bytes)
}

pub fn upsert_note(snapshot: &mut AppDataSnapshot, note: Note) {
    snapshot.deleted_notes.retain(|d| d.note_id != note.id);
    if let Some(existing) = snapshot.notes.iter_mut().find(|n| n.id == note.id) {
        *existing = note;
    } else {
        snapshot.notes.insert(0, note);
    }
}

pub fn delete_note(snapshot: &mut AppDataSnapshot, note_id: &str) -> bool {
    let before = snapshot.notes.len();
    let mut notion_page_id: Option<String> = None;
    if let Some(n) = snapshot.notes.iter().find(|n| n.id == note_id) {
        if let Some(ref p) = n.audio_path {
            remove_file_if_exists(p);
        }
        notion_page_id = n.imported_notion_page_id.clone();
    }
    cleanup_temp_recordings_for_note_in(&app_data_dir().join("temp_recordings"), note_id);
    snapshot.notes.retain(|n| n.id != note_id);
    if snapshot.notes.len() < before {
        let now = crate::sync::utc_now_rfc3339();
        snapshot.deleted_notes.retain(|d| d.note_id != note_id);
        snapshot.deleted_notes.push(crate::models::DeletedNoteRecord {
            note_id: note_id.to_string(),
            notion_page_id,
            deleted_at: now,
            synced: false,
        });
        true
    } else {
        false
    }
}

pub fn upsert_dictionary(snapshot: &mut AppDataSnapshot, entry: DictionaryEntry) {
    if let Some(existing) = snapshot.dictionary.iter_mut().find(|d| d.id == entry.id) {
        *existing = entry;
    } else {
        snapshot.dictionary.push(entry);
    }
}

fn dir_size_bytes(dir: &Path) -> (u64, usize) {
    let mut total = 0u64;
    let mut count = 0usize;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                let (sub_b, sub_c) = dir_size_bytes(&p);
                total += sub_b;
                count += sub_c;
            } else if let Ok(meta) = entry.metadata() {
                total += meta.len();
                count += 1;
            }
        }
    }
    (total, count)
}

pub fn compute_storage_stats() -> crate::models::StorageStats {
    let (audio_bytes, audio_count) = dir_size_bytes(&audio_dir());
    let (models_bytes, _) = dir_size_bytes(&models_dir());
    crate::models::StorageStats {
        audio_bytes,
        audio_count,
        models_bytes,
        data_dir: app_data_dir().to_string_lossy().to_string(),
    }
}

pub struct CompressedAudioUpdate {
    pub note_id: String,
    pub original_path: String,
    pub new_path: String,
    pub new_encrypted: bool,
}

pub fn compress_retained_audio_items(
    encrypt: bool,
    candidates: &[(String, String, bool)],
) -> (Vec<CompressedAudioUpdate>, u64) {
    let mut updates = Vec::new();
    let mut saved_bytes = 0u64;

    for (note_id, path_str, audio_encrypted) in candidates {
        let path_obj = Path::new(path_str);
        if !path_obj.exists() {
            continue;
        }
        let before_len = fs::metadata(path_obj).map(|m| m.len()).unwrap_or(0);
        let temp_dir = app_data_dir().join("temp_recordings");
        let _ = fs::create_dir_all(&temp_dir);
        let tmp_wav = temp_dir.join(format!("comp_{note_id}.wav"));

        let encoded = if *audio_encrypted {
            match read_retained_audio_bytes(path_str, true) {
                Ok(raw) => {
                    let reader = hound::WavReader::new(std::io::Cursor::new(raw));
                    match reader {
                        Ok(mut reader) => compress_wav_reader_to_8k(&mut reader, &tmp_wav).unwrap_or(false),
                        Err(_) => false,
                    }
                }
                Err(_) => false,
            }
        } else {
            match hound::WavReader::open(path_obj) {
                Ok(mut reader) => compress_wav_reader_to_8k(&mut reader, &tmp_wav).unwrap_or(false),
                Err(_) => false,
            }
        };

        if encoded {
            if let Ok((new_path, new_enc)) = retain_audio_file(&tmp_wav, note_id, encrypt) {
                let _ = fs::remove_file(&tmp_wav);
                let after_len = fs::metadata(&new_path).map(|m| m.len()).unwrap_or(before_len);
                if before_len > after_len {
                    saved_bytes += before_len - after_len;
                }
                updates.push(CompressedAudioUpdate {
                    note_id: note_id.clone(),
                    original_path: path_str.clone(),
                    new_path,
                    new_encrypted: new_enc,
                });
            }
        } else {
            let _ = fs::remove_file(&tmp_wav);
        }
    }
    (updates, saved_bytes)
}

#[allow(dead_code)]
pub fn compress_all_retained_audio(snapshot: &mut AppDataSnapshot) -> Result<(usize, u64), String> {
    let encrypt = snapshot.settings.encrypt_retained_audio;
    let candidates: Vec<(String, String, bool)> = snapshot
        .notes
        .iter()
        .filter_map(|n| {
            n.audio_path
                .as_ref()
                .map(|p| (n.id.clone(), p.clone(), n.audio_encrypted))
        })
        .collect();
    let (updates, saved_bytes) = compress_retained_audio_items(encrypt, &candidates);
    let count = updates.len();
    for upd in updates {
        if let Some(note) = snapshot.notes.iter_mut().find(|n| n.id == upd.note_id) {
            if note.audio_path.as_deref() == Some(upd.original_path.as_str()) {
                note.audio_path = Some(upd.new_path);
                note.audio_encrypted = upd.new_encrypted;
            }
        }
    }
    Ok((count, saved_bytes))
}

/// WAV をチャンク単位で 8kHz モノラルに変換する。変換不要なら Ok(false)。
fn compress_wav_reader_to_8k<R: std::io::Read>(
    reader: &mut hound::WavReader<R>,
    tmp_wav: &Path,
) -> Result<bool, String> {
    let spec = reader.spec();
    if spec.sample_rate <= 8000 && spec.channels == 1 {
        return Ok(false);
    }
    let out_spec = hound::WavSpec {
        channels: 1,
        sample_rate: 8000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(tmp_wav, out_spec)
        .map_err(|e| format!("軽量音声ファイルの作成に失敗: {e}"))?;
    let written = stream_wav_to_rate_writer(reader, &mut writer, 8000)?;
    writer
        .finalize()
        .map_err(|e| format!("軽量音声ファイルの確定に失敗: {e}"))?;
    Ok(written > 0)
}

fn resample_mono(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if from_rate == to_rate || input.is_empty() {
        return input.to_vec();
    }
    let ratio = from_rate as f64 / to_rate as f64;
    let out_len = ((input.len() as f64) / ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src = i as f64 * ratio;
        let i0 = src.floor() as usize;
        let frac = (src - i0 as f64) as f32;
        let a = input.get(i0).copied().unwrap_or(0.0);
        let b = input.get(i0 + 1).copied().unwrap_or(a);
        out.push(a + (b - a) * frac);
    }
    out
}

fn stream_wav_to_rate_writer<R: std::io::Read, W: std::io::Write + std::io::Seek>(
    reader: &mut hound::WavReader<R>,
    writer: &mut hound::WavWriter<W>,
    target_rate: u32,
) -> Result<usize, String> {
    const FRAME_CHUNK: usize = 4096;
    let spec = reader.spec();
    let ch = spec.channels.max(1) as usize;
    let from_rate = spec.sample_rate.max(1);

    let mut raw_iter: Box<dyn Iterator<Item = f32> + '_> = match spec.sample_format {
        hound::SampleFormat::Int => match spec.bits_per_sample {
            8 => Box::new(
                reader
                    .samples::<i8>()
                    .filter_map(|s| s.ok())
                    .map(|v| (v as u8 as f32 - 128.0) / 128.0),
            ),
            16 => Box::new(
                reader
                    .samples::<i16>()
                    .filter_map(|s| s.ok())
                    .map(|v| v as f32 / 32_768.0),
            ),
            bits => {
                let scale = (1i64 << (bits.min(32).saturating_sub(1))) as f32;
                Box::new(
                    reader
                        .samples::<i32>()
                        .filter_map(|s| s.ok())
                        .map(move |v| v as f32 / scale.max(1.0)),
                )
            }
        },
        hound::SampleFormat::Float => Box::new(reader.samples::<f32>().filter_map(|s| s.ok())),
    };

    let mut total_written = 0usize;
    let mut carry = Vec::with_capacity(ch);
    let mut chunk_mono = Vec::with_capacity(FRAME_CHUNK);
    loop {
        chunk_mono.clear();
        for _ in 0..FRAME_CHUNK {
            carry.clear();
            for _ in 0..ch {
                match raw_iter.next() {
                    Some(v) => carry.push(v),
                    None => break,
                }
            }
            if carry.len() < ch {
                break;
            }
            chunk_mono.push(carry.iter().sum::<f32>() / ch as f32);
        }
        if chunk_mono.is_empty() {
            break;
        }
        let out_chunk = resample_mono(&chunk_mono, from_rate, target_rate);
        for s in out_chunk {
            let sample = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
            writer
                .write_sample(sample)
                .map_err(|e| format!("連結音声の書き込みに失敗: {e}"))?;
            total_written += 1;
        }
    }
    Ok(total_written)
}

/// 保持済みの音声（復号済みバイト列）の末尾に新しい録音を連結した 16kHz WAV を作る（チャンク単位ストリーミング処理）。
pub fn concat_wav_audio(existing: &[u8], additional: &Path) -> Result<PathBuf, String> {
    let mut old_reader = hound::WavReader::new(std::io::Cursor::new(existing))
        .map_err(|e| format!("既存音声の読み込みに失敗: {e}"))?;
    let mut new_reader = hound::WavReader::open(additional)
        .map_err(|e| format!("追加音声の読み込みに失敗: {e}"))?;

    let temp_dir = app_data_dir().join("temp_recordings");
    let _ = fs::create_dir_all(&temp_dir);
    let out_wav = temp_dir.join(format!("concat_{}.wav", Uuid::new_v4()));
    let out_spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&out_wav, out_spec)
        .map_err(|e| format!("連結音声の作成に失敗: {e}"))?;

    let n1 = stream_wav_to_rate_writer(&mut old_reader, &mut writer, 16_000)?;
    let n2 = stream_wav_to_rate_writer(&mut new_reader, &mut writer, 16_000)?;
    if n1 == 0 && n2 == 0 {
        drop(writer);
        let _ = fs::remove_file(&out_wav);
        return Err("連結する音声データがありません".to_string());
    }

    writer
        .finalize()
        .map_err(|e| format!("連結音声の確定に失敗: {e}"))?;
    Ok(out_wav)
}

pub fn wav_duration_ms(bytes: &[u8]) -> Option<u64> {
    let reader = hound::WavReader::new(std::io::Cursor::new(bytes)).ok()?;
    let spec = reader.spec();
    if spec.sample_rate == 0 {
        return None;
    }
    Some(reader.duration() as u64 * 1000 / spec.sample_rate as u64)
}

pub fn normalize_media_to_16k_wav(input_path: &Path) -> (PathBuf, u64) {
    let temp_dir = app_data_dir().join("temp_recordings");
    let _ = fs::create_dir_all(&temp_dir);
    let out_wav = temp_dir.join(format!("norm_{}.wav", Uuid::new_v4()));

    // 1. Check if already a readable WAV
    if let Ok(mut reader) = hound::WavReader::open(input_path) {
        let spec = reader.spec();
        let frames = reader.duration() as u64;
        let dur_sec = if spec.sample_rate > 0 {
            frames.div_ceil(spec.sample_rate as u64)
        } else {
            0
        };
        if frames == 0 {
            return (input_path.to_path_buf(), 0);
        }
        if spec.channels == 1 && spec.sample_rate == 16_000 && spec.bits_per_sample == 16 {
            return (input_path.to_path_buf(), dur_sec);
        }
        // Resample WAV to 16kHz mono 16-bit in streaming chunks
        let out_spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        if let Ok(mut writer) = hound::WavWriter::create(&out_wav, out_spec) {
            let res = stream_wav_to_rate_writer(&mut reader, &mut writer, 16_000);
            let _ = writer.finalize();
            if res.map(|n| n > 0).unwrap_or(false) {
                let _ = fs::remove_file(input_path);
                return (out_wav, dur_sec);
            }
        }
        return (input_path.to_path_buf(), dur_sec);
    }

    // 2. Non-WAV file (.mp3, .m4a, .mp4, .webm, .ogg, .flac): try ffmpeg or macOS afconvert
    let mut ff_cmd = std::process::Command::new("ffmpeg");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        ff_cmd.creation_flags(0x0800_0000);
    }
    if let Ok(status) = ff_cmd
        .args(["-y", "-i"])
        .arg(input_path)
        .args(["-vn", "-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le"])
        .arg(&out_wav)
        .status()
    {
        if status.success() && out_wav.exists() {
            let dur_sec = hound::WavReader::open(&out_wav)
                .ok()
                .map(|r| {
                    let rate = r.spec().sample_rate.max(1) as u64;
                    (r.duration() as u64).div_ceil(rate)
                })
                .unwrap_or(0);
            let _ = fs::remove_file(input_path);
            return (out_wav, dur_sec);
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Ok(status) = std::process::Command::new("afconvert")
            .args(["-f", "WAVE", "-d", "LEI16@16000", "-c", "1"])
            .arg(input_path)
            .arg(&out_wav)
            .status()
        {
            if status.success() && out_wav.exists() {
                let dur_sec = hound::WavReader::open(&out_wav)
                    .ok()
                    .map(|r| {
                        let rate = r.spec().sample_rate.max(1) as u64;
                        (r.duration() as u64).div_ceil(rate)
                    })
                    .unwrap_or(0);
                let _ = fs::remove_file(input_path);
                return (out_wav, dur_sec);
            }
        }
    }

    (input_path.to_path_buf(), 0)
}

#[cfg(test)]
mod migration_tests {
    use super::*;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn sample_note(id: &str, title: &str, updated_at: &str) -> Note {
        Note {
            id: id.to_string(),
            title: title.to_string(),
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
            sync: crate::models::SyncState::default(),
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

    #[test]
    fn sqlite_migration_from_legacy_json_and_journal_is_idempotent_and_keeps_bak() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("notelet-sqlite-mig-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NOTELET_DATA_DIR", &dir);

        let mut base = default_snapshot();
        base.notes = vec![
            sample_note("a", "Old A", "2026-01-01T00:00:00Z"),
            sample_note("keep", "Keep Me", "2026-01-01T01:00:00Z"),
        ];
        let legacy_json = dir.join("notelet_data.json");
        fs::write(&legacy_json, serde_json::to_vec(&base).unwrap()).unwrap();

        let legacy_journal = dir.join("notelet_journal.ndjson");
        let note_b = sample_note("b", "Journal B", "2026-01-02T00:00:00Z");
        let journal_lines = format!(
            "{}\n{}\n",
            serde_json::json!({ "op": "note", "note": note_b }),
            serde_json::json!({ "op": "delete", "id": "a" }),
        );
        fs::write(&legacy_journal, journal_lines).unwrap();

        let loaded = load_snapshot();
        assert!(loaded.notes.iter().any(|n| n.id == "b" && n.title == "Journal B"));
        assert!(loaded.notes.iter().any(|n| n.id == "keep"));
        assert!(!loaded.notes.iter().any(|n| n.id == "a"));

        assert!(db_file_path().exists());
        assert!(!legacy_json.exists());
        assert!(!legacy_journal.exists());
        assert!(dir.join("notelet_data.json.pre-sqlite.bak").exists());
        assert!(dir.join("notelet_journal.ndjson.pre-sqlite.bak").exists());

        // WAL mode check
        {
            let conn = open_db_at(&db_file_path()).unwrap();
            let mode: String = conn
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .unwrap();
            assert_eq!(mode.to_ascii_lowercase(), "wal");
        }

        // Idempotency: even if another legacy json reappears, non-empty DB must not re-migrate.
        fs::write(&legacy_json, b"{\"notes\":[]}").unwrap();
        let loaded_again = load_snapshot();
        assert_eq!(loaded_again.notes.len(), 2);
        assert!(loaded_again.notes.iter().any(|n| n.id == "b"));
        assert!(legacy_json.exists());

        std::env::remove_var("NOTELET_DATA_DIR");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sqlite_save_load_roundtrip_and_row_level_delta() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("notelet-sqlite-rt-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NOTELET_DATA_DIR", &dir);

        let mut snap = default_snapshot();
        snap.notes = vec![
            sample_note("n1", "First", "2026-01-01T00:00:00Z"),
            sample_note("n2", "Second", "2026-01-02T00:00:00Z"),
        ];
        save_snapshot(&snap).unwrap();

        // Must not create legacy JSON files
        assert!(!dir.join("notelet_data.json").exists());
        assert!(!dir.join("notelet_journal.ndjson").exists());

        let loaded = load_snapshot();
        assert_eq!(loaded.notes.len(), 2);
        assert_eq!(loaded.notes[0].id, "n2");
        assert_eq!(loaded.notes[1].id, "n1");

        // Row-level delta update and delete
        let mut delta = PendingDelta {
            meta: Some(snapshot_meta(&loaded)),
            ..Default::default()
        };
        delta.changed.insert(
            "n2".to_string(),
            sample_note("n2", "Second Updated", "2026-01-03T00:00:00Z"),
        );
        delta.removed.insert("n1".to_string());
        write_delta(&delta).unwrap();

        let reloaded = load_snapshot();
        assert_eq!(reloaded.notes.len(), 1);
        assert_eq!(reloaded.notes[0].id, "n2");
        assert_eq!(reloaded.notes[0].title, "Second Updated");

        // KV helpers
        kv_set("sync_cursor", "2026-01-03T00:00:00Z|n2").unwrap();
        assert_eq!(
            kv_get("sync_cursor").unwrap().as_deref(),
            Some("2026-01-03T00:00:00Z|n2")
        );
        kv_delete("sync_cursor").unwrap();
        assert_eq!(kv_get("sync_cursor").unwrap(), None);

        std::env::remove_var("NOTELET_DATA_DIR");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_state_changes_are_queued_without_updated_at_change() {
        let mut note = sample_note("a", "A", "2026-01-01T00:00:00Z");
        let original = note_persistence_version(&note);
        let mut last = std::collections::HashMap::new();
        last.insert(note.id.clone(), original);

        let mut delta = PendingDelta::default();
        queue_snapshot_delta(
            &AppDataSnapshot {
                notes: vec![note.clone()],
                ..default_snapshot()
            },
            &mut last,
            &mut delta,
        );
        assert!(!delta.changed.contains_key("a"));

        // updated_at を変えずに同期成功状態だけを更新する。
        note.imported_notion_page_id = Some("page-1".to_string());
        note.sync.last_synced_at = Some("2026-01-01T00:05:00Z".to_string());
        note.sync.status = "synced".to_string();
        note.storage_mode = "cloud_only".to_string();

        let mut delta = PendingDelta::default();
        queue_snapshot_delta(
            &AppDataSnapshot {
                notes: vec![note.clone()],
                ..default_snapshot()
            },
            &mut last,
            &mut delta,
        );

        let queued = delta.changed.get("a").expect("synced note must be journaled");
        assert_eq!(queued.sync.status, "synced");
        assert_eq!(queued.imported_notion_page_id.as_deref(), Some("page-1"));
        assert_eq!(queued.storage_mode, "cloud_only");
    }

    #[test]
    fn audio_and_pending_changes_update_note_persistence_version() {
        let base = sample_note("n-ver", "V", "2026-01-01T00:00:00Z");
        let v0 = note_persistence_version(&base);

        let mut with_path = base.clone();
        with_path.audio_path = Some("/tmp/n-ver.wav".to_string());
        assert_ne!(note_persistence_version(&with_path), v0);

        let mut with_enc = base.clone();
        with_enc.audio_encrypted = true;
        assert_ne!(note_persistence_version(&with_enc), v0);

        let mut with_pending = base.clone();
        with_pending.transcribe_pending = true;
        assert_ne!(note_persistence_version(&with_pending), v0);
    }

    #[test]
    fn body_and_metadata_edits_update_note_persistence_version_without_updated_at_change() {
        let base = sample_note("n-body", "元タイトル", "2026-01-01T00:00:00Z");
        let v0 = note_persistence_version(&base);

        let mut with_title = base.clone();
        with_title.title = "新タイトル".to_string();
        assert_ne!(note_persistence_version(&with_title), v0);

        let mut with_folder = base.clone();
        with_folder.folder_id = "work".to_string();
        assert_ne!(note_persistence_version(&with_folder), v0);

        let mut with_summary = base.clone();
        with_summary.summary = "要約ABC".to_string();
        let v_summary = note_persistence_version(&with_summary);
        assert_ne!(v_summary, v0);

        // Same-length body edit must also invalidate the version.
        let mut with_summary_same_len = with_summary.clone();
        with_summary_same_len.summary = "要約XYZ".to_string();
        assert_ne!(note_persistence_version(&with_summary_same_len), v_summary);

        let mut with_memo = base.clone();
        with_memo.manual_notes = "追記メモ".to_string();
        assert_ne!(note_persistence_version(&with_memo), v0);

        let mut with_seg = base;
        with_seg.segments.push(crate::models::TranscriptSegment {
            id: "seg-1".to_string(),
            start_ms: 0,
            end_ms: 1000,
            speaker: "話者1".to_string(),
            text: "本文".to_string(),
        });
        assert_ne!(note_persistence_version(&with_seg), v0);
    }

    #[test]
    fn rewrites_legacy_paths_in_snapshot() {
        let root = std::env::temp_dir().join(format!("notelet-migration-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let old_dir = root.join("LegacyNotelet");
        let new_dir = root.join("Notelet");
        fs::create_dir_all(old_dir.join("audio")).unwrap();
        let old_audio = old_dir.join("audio").join("n1.wav");
        let old_cli = old_dir.join("bin").join("whisper").join("whisper-server");
        let file = root.join("notelet_data.json");
        let payload = serde_json::json!({
            "notes": [{ "id": "n1", "audio_path": old_audio.to_string_lossy() }],
            "settings": { "whisper_cli_path": old_cli.to_string_lossy() }
        });
        fs::write(&file, serde_json::to_string(&payload).unwrap()).unwrap();

        rewrite_legacy_paths(&file, &old_dir, &new_dir);

        let value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        let audio = value["notes"][0]["audio_path"].as_str().unwrap();
        let cli = value["settings"]["whisper_cli_path"].as_str().unwrap();
        let new_prefix = new_dir.to_string_lossy().to_string();
        assert!(audio.starts_with(&new_prefix));
        assert!(cli.starts_with(&new_prefix));
        assert!(!audio.contains("LegacyNotelet"));
        assert!(!cli.contains("LegacyNotelet"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn copies_missing_legacy_files_without_overwriting() {
        let root = std::env::temp_dir().join(format!("notelet-copy-{}", Uuid::new_v4()));
        let old = root.join("LegacyNotelet");
        let new = root.join("Notelet");
        fs::create_dir_all(old.join("audio")).unwrap();
        fs::create_dir_all(&new).unwrap();
        fs::write(old.join("audio").join("a.wav"), b"legacy").unwrap();
        fs::write(old.join("keep.txt"), b"old").unwrap();
        fs::write(new.join("keep.txt"), b"new").unwrap();

        copy_missing_dir_contents(&old, &new);

        assert!(new.join("audio").join("a.wav").exists());
        assert_eq!(fs::read_to_string(new.join("keep.txt")).unwrap(), "new");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn managed_audio_path_rejects_parent_and_outside_paths() {        let root = std::env::temp_dir().join(format!("notelet-audio-{}", Uuid::new_v4()));
        let audio = root.join("audio");
        let temp = root.join("temp_recordings");
        fs::create_dir_all(&audio).unwrap();
        fs::create_dir_all(&temp).unwrap();
        let inside = audio.join("n1.wav");
        let temp_file = temp.join("live_1.wav");
        let outside = root.join("secret.txt");
        fs::write(&inside, b"x").unwrap();
        fs::write(&temp_file, b"x").unwrap();
        fs::write(&outside, b"x").unwrap();

        let canonical_audio = fs::canonicalize(&audio).unwrap();
        let canonical_temp = fs::canonicalize(&temp).unwrap();
        assert!(path_is_within(&canonical_audio, &fs::canonicalize(&inside).unwrap()));
        assert!(path_is_within(&canonical_temp, &fs::canonicalize(&temp_file).unwrap()));
        assert!(!path_is_within(&canonical_audio, &fs::canonicalize(&outside).unwrap()));
        assert!(!path_is_within(
            &canonical_audio,
            &fs::canonicalize(audio.join("../secret.txt")).unwrap()
        ));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sanitize_export_filename_strips_traversal_and_reserved_names() {
        assert_eq!(sanitize_export_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_export_filename("..\\..\\evil:name?.json"), "evil_name_.json");
        assert_eq!(sanitize_export_filename("CON.json"), "_CON.json");
        assert_eq!(sanitize_export_filename(".."), "notelet-export.dat");
        assert_eq!(sanitize_export_filename("notelet-export.json"), "notelet-export.json");
        assert_eq!(
            sanitize_export_filename("notelet-obsidian-markdown.zip"),
            "notelet-obsidian-markdown.zip"
        );
    }

    #[test]
    fn write_export_file_deduplicates_and_stays_in_dir() {
        let root = std::env::temp_dir().join(format!("notelet-export-{}", Uuid::new_v4()));
        let first = write_export_file_to_dir(&root, "notelet-export.json", b"{\"v\":1}").unwrap();
        let second = write_export_file_to_dir(&root, "notelet-export.json", b"{\"v\":2}").unwrap();
        let traversal = write_export_file_to_dir(&root, "../escape.zip", b"PK\x05\x06").unwrap();

        assert_eq!(first, root.join("notelet-export.json"));
        assert_eq!(second, root.join("notelet-export_2.json"));
        assert_eq!(traversal, root.join("escape.zip"));
        assert_eq!(fs::read(&first).unwrap(), b"{\"v\":1}");
        assert_eq!(fs::read(&second).unwrap(), b"{\"v\":2}");
        assert_eq!(fs::read(&traversal).unwrap(), b"PK\x05\x06");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn repair_unfinalized_wav_fixes_zero_sizes_and_opens_in_wav_reader() {
        let root = std::env::temp_dir().join(format!("notelet-wav-repair-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let wav_path = root.join("broken.wav");

        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        {
            let mut writer = hound::WavWriter::create(&wav_path, spec).unwrap();
            for i in 0..1600i16 {
                writer.write_sample(i).unwrap();
            }
            writer.flush().unwrap();
            // Simulate crash without calling finalize(): forget writer and zero out RIFF/data sizes
            std::mem::forget(writer);
        }
        {
            let mut f = fs::OpenOptions::new().write(true).open(&wav_path).unwrap();
            f.seek(SeekFrom::Start(4)).unwrap();
            f.write_all(&[0u8; 4]).unwrap();
            f.seek(SeekFrom::Start(40)).unwrap();
            f.write_all(&[0u8; 4]).unwrap();
            f.sync_all().unwrap();
        }

        // Verify raw header has 0 data size before repair
        let raw_before = fs::read(&wav_path).unwrap();
        assert_eq!(
            u32::from_le_bytes([raw_before[40], raw_before[41], raw_before[42], raw_before[43]]),
            0
        );

        let repaired = repair_unfinalized_wav(&wav_path).unwrap();
        assert!(repaired);

        let reader = hound::WavReader::open(&wav_path).unwrap();
        assert_eq!(reader.spec().sample_rate, 16_000);
        assert_eq!(reader.len(), 1600);

        // Second repair is a no-op
        assert!(!repair_unfinalized_wav(&wav_path).unwrap());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn retain_audio_file_to_dir_writes_and_reads_atomically() {
        let root = std::env::temp_dir().join(format!("notelet-retain-{}", Uuid::new_v4()));
        let temp_dir = root.join("temp_recordings");
        let audio_dest = root.join("audio");
        fs::create_dir_all(&temp_dir).unwrap();
        fs::create_dir_all(&audio_dest).unwrap();

        let src_wav = temp_dir.join("rec_n1_1234.wav");
        let payload = b"RIFF\x24\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00\x80>\x00\x00\x00}\x00\x00\x02\x00\x10\x00data\x00\x00\x00\x00";
        fs::write(&src_wav, payload).unwrap();

        let (dest_path, encrypted) =
            retain_audio_file_to_dir(&src_wav, &audio_dest, "n1", false).unwrap();
        assert!(!encrypted);
        assert_eq!(Path::new(&dest_path), audio_dest.join("n1.wav"));
        assert_eq!(fs::read(&dest_path).unwrap(), payload);

        let _ = fs::remove_dir_all(&root);
    }

    fn write_test_wav(path: &Path, sample_rate: u32, frames: usize, amplitude: i16, finalize: bool) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for i in 0..frames {
            let sample = if i % 2 == 0 { amplitude } else { -amplitude };
            writer.write_sample(sample).unwrap();
        }
        writer.flush().unwrap();
        if finalize {
            writer.finalize().unwrap();
        } else {
            std::mem::forget(writer);
        }
    }

    fn backdate_file(path: &Path, age_secs: u64) {
        let old = std::time::SystemTime::now() - Duration::from_secs(age_secs);
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(old).unwrap();
    }

    fn recovery_snapshot(notes: Vec<Note>) -> AppDataSnapshot {
        AppDataSnapshot {
            notes,
            folders: vec![Folder {
                id: "personal".to_string(),
                name: "一般".to_string(),
                is_shared: false,
                permission: "owner".to_string(),
                updated_at: String::new(),
                remote_version: 0,
            }],
            dictionary: Vec::new(),
            recipes: Vec::new(),
            settings: AppSettings {
                encrypt_retained_audio: false,
                ..AppSettings::default()
            },
            audit_logs: Vec::new(),
            chat_history: Vec::new(),
            popup_chat_sessions: Vec::new(),
            deleted_notes: Vec::new(),
        }
    }

    #[test]
    fn recover_startup_temp_recordings_attaches_matching_note_and_creates_orphan_note() {
        let root = std::env::temp_dir().join(format!("notelet-recover-{}", Uuid::new_v4()));
        let temp_dir = root.join("temp_recordings");
        let audio_dest = root.join("audio");
        fs::create_dir_all(&temp_dir).unwrap();
        fs::create_dir_all(&audio_dest).unwrap();

        let matching_uuid = Uuid::new_v4();
        let matching_wav = temp_dir.join(format!("rec_note-existing_{matching_uuid}.wav"));
        write_test_wav(&matching_wav, 16_000, 16_000, 1000, false);
        backdate_file(&matching_wav, 30);

        let orphan_uuid = Uuid::new_v4();
        let orphan_wav = temp_dir.join(format!("rec_note-missing_{orphan_uuid}.wav"));
        write_test_wav(&orphan_wav, 16_000, 24_000, 1000, false);
        backdate_file(&orphan_wav, 30);

        let mut snap = recovery_snapshot(vec![sample_note(
            "note-existing",
            "既存ノート",
            "2026-01-01T00:00:00Z",
        )]);

        let count = recover_startup_temp_recordings_in(&temp_dir, &audio_dest, &mut snap);
        assert_eq!(count, 2);
        assert!(!matching_wav.exists());
        assert!(!orphan_wav.exists());

        let existing = snap.notes.iter().find(|n| n.id == "note-existing").unwrap();
        assert!(existing.transcribe_pending);
        assert_eq!(existing.duration_sec, 1);
        assert!(existing.audio_path.as_ref().is_some_and(|p| Path::new(p).exists()));
        let reader = hound::WavReader::open(existing.audio_path.as_ref().unwrap()).unwrap();
        assert_eq!(reader.len(), 16_000);

        assert_eq!(snap.notes.len(), 2);
        let expected_orphan_id = format!("recovered-{}", orphan_uuid.to_string().to_ascii_lowercase());
        let orphan_note = snap.notes.iter().find(|n| n.id == expected_orphan_id).unwrap();
        assert!(orphan_note.transcribe_pending);
        assert_eq!(orphan_note.title, "復旧された録音ノート");
        assert_eq!(orphan_note.duration_sec, 2);
        assert!(orphan_note.audio_path.as_ref().is_some_and(|p| Path::new(p).exists()));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn recover_skips_deleted_note_temp_wav_and_removes_it() {
        let root = std::env::temp_dir().join(format!("notelet-recover-del-{}", Uuid::new_v4()));
        let temp_dir = root.join("temp_recordings");
        let audio_dest = root.join("audio");
        fs::create_dir_all(&temp_dir).unwrap();
        fs::create_dir_all(&audio_dest).unwrap();

        let wav = temp_dir.join(format!("rec_note-gone_{}.wav", Uuid::new_v4()));
        write_test_wav(&wav, 16_000, 16_000, 1000, true);
        backdate_file(&wav, 30);

        let mut snap = recovery_snapshot(Vec::new());
        snap.deleted_notes.push(DeletedNoteRecord {
            note_id: "note-gone".to_string(),
            notion_page_id: None,
            deleted_at: "2026-01-01T00:00:00Z".to_string(),
            synced: false,
        });

        let count = recover_startup_temp_recordings_in(&temp_dir, &audio_dest, &mut snap);
        assert_eq!(count, 0);
        assert!(snap.notes.is_empty());
        assert!(!wav.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn recover_removes_short_and_silent_wavs_without_creating_notes() {
        let root = std::env::temp_dir().join(format!("notelet-recover-noise-{}", Uuid::new_v4()));
        let temp_dir = root.join("temp_recordings");
        let audio_dest = root.join("audio");
        fs::create_dir_all(&temp_dir).unwrap();
        fs::create_dir_all(&audio_dest).unwrap();

        let short_wav = temp_dir.join(format!("rec_{}.wav", Uuid::new_v4()));
        write_test_wav(&short_wav, 16_000, 8_000, 1000, true);
        backdate_file(&short_wav, 30);

        let silent_wav = temp_dir.join(format!("rec_{}.wav", Uuid::new_v4()));
        write_test_wav(&silent_wav, 16_000, 16_000, 0, true);
        backdate_file(&silent_wav, 30);

        let quiet_wav = temp_dir.join(format!("rec_{}.wav", Uuid::new_v4()));
        write_test_wav(&quiet_wav, 16_000, 16_000, 16, true);
        backdate_file(&quiet_wav, 30);

        let mut snap = recovery_snapshot(Vec::new());
        let count = recover_startup_temp_recordings_in(&temp_dir, &audio_dest, &mut snap);
        assert_eq!(count, 0);
        assert!(snap.notes.is_empty());
        assert!(!short_wav.exists());
        assert!(!silent_wav.exists());
        assert!(!quiet_wav.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn recover_is_idempotent_and_skips_deleted_deterministic_id() {
        let root = std::env::temp_dir().join(format!("notelet-recover-idem-{}", Uuid::new_v4()));
        let temp_dir = root.join("temp_recordings");
        let audio_dest = root.join("audio");
        fs::create_dir_all(&temp_dir).unwrap();
        fs::create_dir_all(&audio_dest).unwrap();

        let rec_uuid = Uuid::new_v4();
        let fname = format!("rec_orphan_{rec_uuid}.wav");
        let wav = temp_dir.join(&fname);
        write_test_wav(&wav, 16_000, 16_000, 500, true);
        backdate_file(&wav, 30);

        let mut snap = recovery_snapshot(Vec::new());
        assert_eq!(recover_startup_temp_recordings_in(&temp_dir, &audio_dest, &mut snap), 1);
        assert_eq!(snap.notes.len(), 1);
        let det_id = format!("recovered-{}", rec_uuid.to_string().to_ascii_lowercase());
        assert_eq!(snap.notes[0].id, det_id);
        assert!(!wav.exists());

        // Simulate a temp file that survived deletion across restarts.
        write_test_wav(&wav, 16_000, 16_000, 500, true);
        backdate_file(&wav, 30);
        assert_eq!(recover_startup_temp_recordings_in(&temp_dir, &audio_dest, &mut snap), 0);
        assert_eq!(snap.notes.len(), 1);
        assert!(!wav.exists());

        // Once the user deletes that recovered note, it must never be resurrected.
        snap.notes.clear();
        snap.deleted_notes.push(DeletedNoteRecord {
            note_id: det_id,
            notion_page_id: None,
            deleted_at: "2026-01-01T00:00:00Z".to_string(),
            synced: false,
        });
        write_test_wav(&wav, 16_000, 16_000, 500, true);
        backdate_file(&wav, 30);
        assert_eq!(recover_startup_temp_recordings_in(&temp_dir, &audio_dest, &mut snap), 0);
        assert!(snap.notes.is_empty());
        assert!(!wav.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn recover_is_idempotent_when_temp_file_cannot_be_deleted() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = std::env::temp_dir().join(format!("notelet-recover-lock-{}", Uuid::new_v4()));
        let temp_dir = root.join("temp_recordings");
        let audio_dest = root.join("audio");
        fs::create_dir_all(&temp_dir).unwrap();
        fs::create_dir_all(&audio_dest).unwrap();

        let rec_uuid = Uuid::new_v4();
        let wav = temp_dir.join(format!("rec_{rec_uuid}.wav"));
        write_test_wav(&wav, 16_000, 16_000, 500, true);
        backdate_file(&wav, 30);

        // Hold handle with FILE_SHARE_READ | FILE_SHARE_WRITE (no FILE_SHARE_DELETE).
        let lock_handle = fs::OpenOptions::new()
            .read(true)
            .share_mode(0x01 | 0x02)
            .open(&wav)
            .unwrap();

        let mut snap = recovery_snapshot(Vec::new());
        assert_eq!(recover_startup_temp_recordings_in(&temp_dir, &audio_dest, &mut snap), 1);
        assert!(wav.exists());
        assert_eq!(recover_startup_temp_recordings_in(&temp_dir, &audio_dest, &mut snap), 0);
        assert_eq!(snap.notes.len(), 1);

        drop(lock_handle);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn recover_skips_recently_modified_temp_wav_untouched() {
        let root = std::env::temp_dir().join(format!("notelet-recover-recent-{}", Uuid::new_v4()));
        let temp_dir = root.join("temp_recordings");
        let audio_dest = root.join("audio");
        fs::create_dir_all(&temp_dir).unwrap();
        fs::create_dir_all(&audio_dest).unwrap();

        let wav = temp_dir.join(format!("rec_{}.wav", Uuid::new_v4()));
        write_test_wav(&wav, 16_000, 16_000, 1000, false);
        let bytes_before = fs::read(&wav).unwrap();

        let mut snap = recovery_snapshot(Vec::new());
        let count = recover_startup_temp_recordings_in(&temp_dir, &audio_dest, &mut snap);
        assert_eq!(count, 0);
        assert!(snap.notes.is_empty());
        assert!(wav.exists());
        assert_eq!(fs::read(&wav).unwrap(), bytes_before);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn delete_note_removes_matching_temp_recordings() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("notelet-delete-temp-{}", Uuid::new_v4()));
        let temp_dir = dir.join("temp_recordings");
        fs::create_dir_all(&temp_dir).unwrap();
        std::env::set_var("NOTELET_DATA_DIR", &dir);

        let matching = temp_dir.join(format!("rec_note-del_{}.wav", Uuid::new_v4()));
        let other = temp_dir.join(format!("rec_note-keep_{}.wav", Uuid::new_v4()));
        fs::write(&matching, b"match").unwrap();
        fs::write(&other, b"keep").unwrap();

        let mut snap = recovery_snapshot(vec![sample_note(
            "note-del",
            "消すノート",
            "2026-01-01T00:00:00Z",
        )]);
        assert!(delete_note(&mut snap, "note-del"));
        assert!(!matching.exists());
        assert!(other.exists());

        std::env::remove_var("NOTELET_DATA_DIR");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_note_row_json_preserves_legacy_page_id_and_skips_when_present() {
        let legacy_note = serde_json::json!({
            "id": "n-legacy",
            "title": "Legacy",
            "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z",
            "duration_sec": 0,
            "folder_id": "personal",
            "tags": [],
            "participants": [],
            "manual_notes": "",
            "segments": [],
            "summary": "",
            "decisions": [],
            "action_items": [],
            "follow_up_draft": "",
            "asr_model_id": "",
            "asr_provider_label": "",
            "language": "ja",
            "diarization_supported": false,
            "notion_sync": { "status": "synced", "page_id": "page-legacy-1" },
            "audio_path": null,
            "audio_encrypted": false
        });
        let parsed = parse_note_row_json(&legacy_note.to_string()).unwrap();
        assert_eq!(
            parsed.imported_notion_page_id.as_deref(),
            Some("page-legacy-1")
        );

        let mut with_existing = legacy_note.clone();
        with_existing["imported_notion_page_id"] = serde_json::json!("page-existing-2");
        let parsed_existing = parse_note_row_json(&with_existing.to_string()).unwrap();
        assert_eq!(
            parsed_existing.imported_notion_page_id.as_deref(),
            Some("page-existing-2")
        );

        let mut no_page_id = legacy_note;
        no_page_id["notion_sync"] = serde_json::json!({ "status": "local" });
        let parsed_none = parse_note_row_json(&no_page_id.to_string()).unwrap();
        assert_eq!(parsed_none.imported_notion_page_id, None);
    }

    #[test]
    fn merge_failed_delta_skips_removed_notes_and_keeps_newer_versions() {
        let mut pending = PendingDelta::default();
        pending.removed.insert("n-deleted".to_string());
        pending
            .versions
            .insert("n-deleted".to_string(), String::new());
        let newer_note = sample_note("n-updated", "New", "2026-01-02T00:00:00Z");
        pending
            .changed
            .insert("n-updated".to_string(), newer_note.clone());
        pending
            .versions
            .insert("n-updated".to_string(), "v-new".to_string());

        let mut failed = PendingDelta::default();
        failed.changed.insert(
            "n-deleted".to_string(),
            sample_note("n-deleted", "Old", "2026-01-01T00:00:00Z"),
        );
        failed
            .versions
            .insert("n-deleted".to_string(), "v-old-del".to_string());
        failed.changed.insert(
            "n-updated".to_string(),
            sample_note("n-updated", "Old", "2026-01-01T00:00:00Z"),
        );
        failed
            .versions
            .insert("n-updated".to_string(), "v-old".to_string());
        failed.removed.insert("n-updated".to_string());

        merge_failed_delta(&mut pending, &failed);

        assert!(!pending.changed.contains_key("n-deleted"));
        assert!(pending.removed.contains("n-deleted"));
        assert_eq!(pending.versions.get("n-deleted").map(String::as_str), Some(""));
        assert_eq!(
            pending.changed.get("n-updated").map(|n| n.title.as_str()),
            Some("New")
        );
        assert!(!pending.removed.contains("n-updated"));
        assert_eq!(
            pending.versions.get("n-updated").map(String::as_str),
            Some("v-new")
        );
    }

    #[test]
    fn note_persistence_version_tracks_all_persisted_fields() {
        let base = sample_note("n1", "Title", "2026-01-01T00:00:00Z");
        let base_v = note_persistence_version(&base);

        let mut pinned = base.clone();
        pinned.pinned = true;
        assert_ne!(note_persistence_version(&pinned), base_v);

        let mut hist = base.clone();
        hist.summary_history.push(crate::models::SummaryRevision {
            id: "r1".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            model_label: "llm".to_string(),
            summary: "rev".to_string(),
        });
        assert_ne!(note_persistence_version(&hist), base_v);

        let mut dur = base.clone();
        dur.duration_sec = 99;
        assert_ne!(note_persistence_version(&dur), base_v);

        let mut model = base.clone();
        model.asr_model_id = "other".to_string();
        assert_ne!(note_persistence_version(&model), base_v);

        let mut label = base.clone();
        label.asr_provider_label = "Other".to_string();
        assert_ne!(note_persistence_version(&label), base_v);

        let mut lang = base.clone();
        lang.language = "en".to_string();
        assert_ne!(note_persistence_version(&lang), base_v);

        let mut diar = base.clone();
        diar.diarization_supported = true;
        assert_ne!(note_persistence_version(&diar), base_v);

        let mut created = base.clone();
        created.created_at = "2025-12-31T00:00:00Z".to_string();
        assert_ne!(note_persistence_version(&created), base_v);
    }

    #[test]
    fn get_or_create_audio_key_propagates_errors_and_guards_existing_enc_files() {
        let dir = std::env::temp_dir().join(format!("notelet-audio-key-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let err = get_or_create_audio_key_with(
            &dir,
            || Err("keychain locked".to_string()),
            |_| panic!("must not generate new key on transient error"),
        )
        .unwrap_err();
        assert!(err.contains("keychain locked"));

        fs::write(dir.join("note1.wav.enc"), b"encrypted").unwrap();
        let err_enc = get_or_create_audio_key_with(
            &dir,
            || Ok(None),
            |_| panic!("must not regenerate key when .enc exists"),
        )
        .unwrap_err();
        assert!(err_enc.contains("暗号化音声"));

        let err_len = get_or_create_audio_key_with(
            &dir,
            || Ok(Some(B64.encode([1u8; 16]))),
            |_| panic!("must not overwrite bad-length key"),
        )
        .unwrap_err();
        assert!(err_len.contains("不正"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sqlite_connection_is_reused_for_same_path_and_switches_on_path_change() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir_a = std::env::temp_dir().join(format!("notelet-db-reuse-a-{}", Uuid::new_v4()));
        let dir_b = std::env::temp_dir().join(format!("notelet-db-reuse-b-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir_a).unwrap();
        fs::create_dir_all(&dir_b).unwrap();

        std::env::set_var("NOTELET_DATA_DIR", &dir_a);
        kv_set("k", "val_a").unwrap();
        assert_eq!(kv_get("k").unwrap().as_deref(), Some("val_a"));
        {
            let guard = DB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                guard.as_ref().map(|c| c.path.as_path()),
                Some(dir_a.join("notelet.db").as_path())
            );
        }

        std::env::set_var("NOTELET_DATA_DIR", &dir_b);
        assert_eq!(kv_get("k").unwrap(), None);
        kv_set("k", "val_b").unwrap();
        assert_eq!(kv_get("k").unwrap().as_deref(), Some("val_b"));
        {
            let guard = DB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                guard.as_ref().map(|c| c.path.as_path()),
                Some(dir_b.join("notelet.db").as_path())
            );
        }

        close_cached_db();
        std::env::remove_var("NOTELET_DATA_DIR");
        let _ = fs::remove_dir_all(&dir_a);
        let _ = fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn sync_outbox_conflicts_and_per_url_server_seq_crud() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("notelet-sync-v2-store-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NOTELET_DATA_DIR", &dir);

        // Outbox enqueue preserves idempotency_key for same (op, local_rev, base_version)
        let e1 = SyncOutboxEntry {
            entity_type: "note".to_string(),
            entity_id: "n1".to_string(),
            op: "upsert".to_string(),
            local_rev: 1,
            base_version: Some(2),
            idempotency_key: "key-1".to_string(),
            retry_count: 0,
            next_retry_at: None,
            last_error: None,
            updated_at: "2026-12-17T01:00:00.000Z".to_string(),
        };
        enqueue_outbox(&e1).unwrap();
        let mut e1_dup = e1.clone();
        e1_dup.idempotency_key = "key-should-not-replace".to_string();
        enqueue_outbox(&e1_dup).unwrap();
        assert_eq!(
            get_outbox_entry("note", "n1").unwrap().unwrap().idempotency_key,
            "key-1"
        );
        assert_eq!(count_outbox().unwrap(), (1, 0));

        update_outbox_retry("note", "n1", 2, Some("2026-12-17T02:00:00.000Z"), Some("boom")).unwrap();
        assert_eq!(count_outbox().unwrap(), (1, 1));

        // Bumping local_rev resets retry & accepts new idempotency_key
        let mut e2 = e1.clone();
        e2.local_rev = 2;
        e2.idempotency_key = "key-2".to_string();
        enqueue_outbox(&e2).unwrap();
        let loaded = get_outbox_entry("note", "n1").unwrap().unwrap();
        assert_eq!(loaded.idempotency_key, "key-2");
        assert_eq!(loaded.retry_count, 0);
        assert_eq!(count_outbox().unwrap(), (1, 0));

        // Remove outbox
        remove_outbox("note", "n1").unwrap();
        assert_eq!(count_outbox().unwrap(), (0, 0));

        // Conflicts CRUD (upsert by (entity_type, entity_id))
        let c1 = SyncConflictRecord {
            id: "c-1".to_string(),
            entity_type: "note".to_string(),
            entity_id: "n1".to_string(),
            reason: "version_mismatch".to_string(),
            server_version: 5,
            local_payload: r#"{"title":"local"}"#.to_string(),
            remote_payload: r#"{"title":"remote"}"#.to_string(),
            local_updated_at: "2026-12-17T01:00:00.000Z".to_string(),
            remote_updated_at: "2026-12-17T01:01:00.000Z".to_string(),
            created_at: "2026-12-17T01:02:00.000Z".to_string(),
        };
        upsert_sync_conflict(&c1).unwrap();
        let mut c1_upd = c1.clone();
        c1_upd.id = "c-2".to_string();
        c1_upd.server_version = 6;
        upsert_sync_conflict(&c1_upd).unwrap();
        let list = list_sync_conflicts().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "c-1");
        assert_eq!(list[0].server_version, 6);
        assert_eq!(get_sync_conflict("c-1").unwrap().unwrap().server_version, 6);
        assert!(delete_sync_conflict("c-1").unwrap());
        assert_eq!(count_sync_conflicts().unwrap(), 0);

        // Per-server-URL seq cursor isolation
        set_last_server_seq("https://server-a.example.com/", 100).unwrap();
        set_last_server_seq("https://server-b.example.com", 42).unwrap();
        assert_eq!(get_last_server_seq("https://server-a.example.com").unwrap(), 100);
        assert_eq!(get_last_server_seq("https://SERVER-A.EXAMPLE.COM/").unwrap(), 100);
        assert_eq!(get_last_server_seq("https://server-b.example.com/").unwrap(), 42);
        assert_eq!(get_last_server_seq("https://server-c.example.com").unwrap(), 0);
        reset_last_server_seq("https://server-a.example.com").unwrap();
        assert_eq!(get_last_server_seq("https://server-a.example.com").unwrap(), 0);
        assert_eq!(get_last_server_seq("https://server-b.example.com").unwrap(), 42);

        close_cached_db();
        std::env::remove_var("NOTELET_DATA_DIR");
        let _ = fs::remove_dir_all(&dir);
    }
}