use super::{
    normalize_utc_timestamp, redact_secret, BoxFuture, PresenceInfo, ProviderField, ProviderInfo,
    RemoteChatRecord, RemoteNote, SyncProvider,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

pub const PROVIDER_ID: &str = "d1";
pub const DEFAULT_D1_API_BASE: &str = "https://api.cloudflare.com/client/v4";

pub fn provider_info() -> ProviderInfo {
    ProviderInfo {
        id: PROVIDER_ID.to_string(),
        name: "Cloudflare D1".to_string(),
        fields: vec![
            ProviderField {
                key: "account_id".to_string(),
                label_key: "sync.d1.accountId".to_string(),
                kind: "text".to_string(),
                required: true,
            },
            ProviderField {
                key: "database_id".to_string(),
                label_key: "sync.d1.databaseId".to_string(),
                kind: "text".to_string(),
                required: true,
            },
            ProviderField {
                key: "api_token".to_string(),
                label_key: "sync.d1.apiToken".to_string(),
                kind: "secret".to_string(),
                required: true,
            },
        ],
    }
}

pub trait D1Transport: Send + Sync {
    fn query<'a>(
        &'a self,
        sql: &'a str,
        params: Vec<Value>,
    ) -> BoxFuture<'a, Result<Value, String>>;
}

fn is_safe_identifier(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn build_http_client(base_url: &str) -> reqwest::Client {
    static SHARED_DEFAULT_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    static SHARED_LOCAL_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();

    if base_url.starts_with("http://127.0.0.1") || base_url.starts_with("http://localhost") {
        SHARED_LOCAL_CLIENT
            .get_or_init(|| {
                reqwest::Client::builder()
                    .connect_timeout(Duration::from_secs(8))
                    .timeout(Duration::from_secs(30))
                    .no_proxy()
                    .build()
                    .unwrap_or_else(|_| reqwest::Client::new())
            })
            .clone()
    } else {
        SHARED_DEFAULT_CLIENT
            .get_or_init(|| {
                reqwest::Client::builder()
                    .connect_timeout(Duration::from_secs(8))
                    .timeout(Duration::from_secs(30))
                    .build()
                    .unwrap_or_else(|_| reqwest::Client::new())
            })
            .clone()
    }
}

pub struct HttpD1Transport {
    client: reqwest::Client,
    endpoint: String,
    api_token: String,
}

impl HttpD1Transport {
    pub fn new(
        base_url: &str,
        account_id: &str,
        database_id: &str,
        api_token: &str,
    ) -> Result<Self, String> {
        let acct = account_id.trim();
        let db = database_id.trim();
        let token = api_token.trim();
        if !is_safe_identifier(acct) {
            return Err("Cloudflare Account ID が未入力または不正です。".to_string());
        }
        if !is_safe_identifier(db) {
            return Err("Cloudflare D1 Database ID が未入力または不正です。".to_string());
        }
        if token.is_empty() {
            return Err("Cloudflare API Token が未設定です。".to_string());
        }
        let base = base_url.trim_end_matches('/');
        let endpoint = format!("{base}/accounts/{acct}/d1/database/{db}/query");
        Ok(Self {
            client: build_http_client(base),
            endpoint,
            api_token: token.to_string(),
        })
    }
}

impl D1Transport for HttpD1Transport {
    fn query<'a>(
        &'a self,
        sql: &'a str,
        params: Vec<Value>,
    ) -> BoxFuture<'a, Result<Value, String>> {
        let sql_owned = sql.to_string();
        Box::pin(async move {
            let body = json!({
                "sql": sql_owned,
                "params": params,
            });
            let resp = self
                .client
                .post(&self.endpoint)
                .bearer_auth(&self.api_token)
                .json(&body)
                .send()
                .await
                .map_err(|e| {
                    redact_secret(&format!("Cloudflare D1 通信エラー: {e}"), &self.api_token)
                })?;

            let status = resp.status();
            let raw_body = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                let msg = extract_d1_error_message(&raw_body)
                    .unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
                return Err(redact_secret(
                    &format!("Cloudflare D1 エラー ({status}): {msg}"),
                    &self.api_token,
                ));
            }
            let parsed: Value = serde_json::from_str(&raw_body).map_err(|e| {
                redact_secret(
                    &format!("Cloudflare D1 応答の解析に失敗しました: {e}"),
                    &self.api_token,
                )
            })?;
            validate_d1_envelope(&parsed)
                .map_err(|e| redact_secret(&e, &self.api_token))?;
            Ok(parsed)
        })
    }
}

fn extract_d1_error_message(raw: &str) -> Option<String> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let errors = v.get("errors")?.as_array()?;
    let msgs: Vec<String> = errors
        .iter()
        .filter_map(|e| e.get("message").and_then(|m| m.as_str()).map(str::to_string))
        .collect();
    if msgs.is_empty() {
        None
    } else {
        Some(msgs.join("; "))
    }
}

fn validate_d1_envelope(v: &Value) -> Result<(), String> {
    if v.get("success").and_then(|b| b.as_bool()) != Some(true) {
        let msgs: Vec<String> = v
            .get("errors")
            .and_then(|e| e.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.get("message").and_then(|m| m.as_str()).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let detail = if msgs.is_empty() {
            "Cloudflare D1 がエラーを返しました。".to_string()
        } else {
            msgs.join("; ")
        };
        return Err(format!("Cloudflare D1 クエリ失敗: {detail}"));
    }
    if let Some(results) = v.get("result").and_then(|r| r.as_array()) {
        for item in results {
            if item.get("success").and_then(|b| b.as_bool()) == Some(false) {
                return Err("Cloudflare D1 クエリの実行に失敗しました。".to_string());
            }
        }
    }
    Ok(())
}

fn extract_meta_changes(envelope: &Value) -> Option<i64> {
    envelope
        .get("result")
        .and_then(|r| r.as_array())
        .and_then(|arr| arr.first())
        .and_then(|first| first.get("meta"))
        .and_then(|meta| meta.get("changes"))
        .and_then(|c| c.as_i64())
}

fn extract_rows(envelope: &Value) -> Vec<Value> {
    envelope
        .get("result")
        .and_then(|r| r.as_array())
        .and_then(|arr| arr.first())
        .and_then(|first| first.get("results"))
        .and_then(|rows| rows.as_array())
        .cloned()
        .unwrap_or_default()
}

fn row_to_remote_note(row: &Value) -> Option<RemoteNote> {
    let id = row.get("id")?.as_str()?.to_string();
    let updated_at = row.get("updated_at")?.as_str()?.to_string();
    let deleted = match row.get("deleted") {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        _ => false,
    };
    let device_id = row
        .get("device_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let payload = match row.get("payload") {
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or_else(|err| {
            eprintln!("[notelet] d1 failed to parse note payload JSON for id={id}: {err}");
            json!({})
        }),
        Some(other) => other.clone(),
        None => json!({}),
    };
    Some(RemoteNote {
        id,
        updated_at,
        deleted,
        device_id,
        payload,
    })
}

fn row_to_remote_chat(row: &Value) -> Option<RemoteChatRecord> {
    let id = row.get("id")?.as_str()?.to_string();
    let kind = row.get("kind")?.as_str()?.to_string();
    let updated_at = row.get("updated_at")?.as_str()?.to_string();
    let deleted = match row.get("deleted") {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        _ => false,
    };
    let payload = match row.get("payload") {
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or_else(|err| {
            eprintln!("[notelet] d1 failed to parse chat payload JSON for id={id}: {err}");
            json!({})
        }),
        Some(other) => other.clone(),
        None => json!({}),
    };
    Some(RemoteChatRecord {
        id,
        kind,
        updated_at,
        deleted,
        payload,
    })
}

fn row_to_presence(row: &Value) -> Option<PresenceInfo> {
    Some(PresenceInfo {
        note_id: row.get("note_id")?.as_str()?.to_string(),
        device_id: row.get("device_id")?.as_str()?.to_string(),
        device_name: row
            .get("device_name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        heartbeat_at: row.get("heartbeat_at")?.as_str()?.to_string(),
    })
}

pub struct D1Provider {
    transport: Arc<dyn D1Transport>,
}

impl D1Provider {
    pub fn from_config(
        values: &BTreeMap<String, String>,
        secrets: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        Self::from_config_with_base_url(DEFAULT_D1_API_BASE, values, secrets)
    }

    pub fn from_config_with_base_url(
        base_url: &str,
        values: &BTreeMap<String, String>,
        secrets: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        let account_id = values.get("account_id").map(String::as_str).unwrap_or("");
        let database_id = values.get("database_id").map(String::as_str).unwrap_or("");
        let api_token = secrets.get("api_token").map(String::as_str).unwrap_or("");
        let transport = HttpD1Transport::new(base_url, account_id, database_id, api_token)?;
        Ok(Self {
            transport: Arc::new(transport),
        })
    }

    pub fn with_transport(transport: Arc<dyn D1Transport>) -> Self {
        Self { transport }
    }
}

impl SyncProvider for D1Provider {
    fn info(&self) -> ProviderInfo {
        provider_info()
    }

    fn ensure_schema(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let statements = [
                "CREATE TABLE IF NOT EXISTS notelet_notes (id TEXT PRIMARY KEY, updated_at TEXT NOT NULL, deleted INTEGER NOT NULL DEFAULT 0, device_id TEXT, payload TEXT NOT NULL)",
                "CREATE INDEX IF NOT EXISTS idx_notelet_notes_updated_at ON notelet_notes (updated_at)",
                "CREATE TABLE IF NOT EXISTS notelet_chats (id TEXT PRIMARY KEY, kind TEXT NOT NULL, updated_at TEXT NOT NULL, deleted INTEGER NOT NULL DEFAULT 0, payload TEXT NOT NULL)",
                "CREATE INDEX IF NOT EXISTS idx_notelet_chats_updated_at ON notelet_chats (updated_at)",
                "CREATE TABLE IF NOT EXISTS notelet_presence (note_id TEXT PRIMARY KEY, device_id TEXT NOT NULL, device_name TEXT, heartbeat_at TEXT NOT NULL)",
                "CREATE TABLE IF NOT EXISTS notelet_meta (key TEXT PRIMARY KEY, value TEXT)",
            ];
            for sql in statements {
                self.transport.query(sql, Vec::new()).await?;
            }
            self.transport
                .query(
                    "INSERT INTO notelet_meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO NOTHING",
                    vec![json!("schema_version"), json!("1")],
                )
                .await?;
            Ok(())
        })
    }

    fn test_connection(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.transport.query("SELECT 1 AS ok", Vec::new()).await?;
            Ok(())
        })
    }

    fn push_notes<'a>(&'a self, notes: &'a [RemoteNote]) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let outcome = self.push_notes_partial(notes).await?;
            if outcome.failed.is_empty() {
                Ok(())
            } else {
                let summary = outcome
                    .failed
                    .iter()
                    .map(|(id, err)| format!("{id}: {err}"))
                    .collect::<Vec<_>>()
                    .join("; ");
                Err(format!(
                    "{} 件のノート同期に失敗しました: {summary}",
                    outcome.failed.len()
                ))
            }
        })
    }

    fn push_notes_partial<'a>(
        &'a self,
        notes: &'a [RemoteNote],
    ) -> BoxFuture<'a, Result<super::PushBatchOutcome, String>> {
        Box::pin(async move {
            let sql = "INSERT INTO notelet_notes (id, updated_at, deleted, device_id, payload) \
                       VALUES (?1, ?2, ?3, ?4, ?5) \
                       ON CONFLICT(id) DO UPDATE SET \
                           updated_at = excluded.updated_at, \
                           deleted = excluded.deleted, \
                           device_id = excluded.device_id, \
                           payload = excluded.payload \
                       WHERE excluded.updated_at > notelet_notes.updated_at";
            let mut outcome = super::PushBatchOutcome::default();
            for note in notes {
                let updated_at = normalize_utc_timestamp(&note.updated_at);
                let deleted_int: i64 = if note.deleted { 1 } else { 0 };
                let payload_str = match serde_json::to_string(&note.payload) {
                    Ok(s) => s,
                    Err(e) => {
                        outcome.failed.push((
                            note.id.clone(),
                            format!("同期ペイロードのシリアライズに失敗: {e}"),
                        ));
                        continue;
                    }
                };
                match self
                    .transport
                    .query(
                        sql,
                        vec![
                            json!(note.id),
                            json!(updated_at),
                            json!(deleted_int),
                            json!(note.device_id),
                            json!(payload_str),
                        ],
                    )
                    .await
                {
                    Ok(resp) => {
                        if extract_meta_changes(&resp) == Some(0) {
                            outcome.conflicts.push(super::PushConflict {
                                id: note.id.clone(),
                                reason: "stale_timestamp".to_string(),
                                server_note: None,
                            });
                        } else {
                            outcome.pushed_ids.push(note.id.clone());
                        }
                    }
                    Err(e) if e.to_ascii_lowercase().contains("no such table") => {
                        return Err(e);
                    }
                    Err(e) => {
                        eprintln!("[notelet] D1 push failed for note {}: {e}", note.id);
                        outcome.failed.push((note.id.clone(), e));
                    }
                }
            }
            Ok(outcome)
        })
    }

    fn pull_notes_since(
        &self,
        cursor: Option<String>,
    ) -> BoxFuture<'_, Result<(Vec<RemoteNote>, Option<String>), String>> {
        Box::pin(async move {
            const PAGE_SIZE: usize = 20;
            const MAX_PAGES: usize = 500;
            let mut all_notes: Vec<RemoteNote> = Vec::new();
            let mut current_cursor = cursor
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(str::to_string);

            for _ in 0..MAX_PAGES {
                let resp = match current_cursor.as_deref() {
                    Some(raw_cursor) => {
                        if let Some((ts, last_id)) = raw_cursor.split_once('|') {
                            let norm_ts = normalize_utc_timestamp(ts);
                            self.transport
                                .query(
                                    "SELECT id, updated_at, deleted, device_id, payload \
                                     FROM notelet_notes \
                                     WHERE (updated_at > ?1) OR (updated_at = ?1 AND id > ?2) \
                                     ORDER BY updated_at ASC, id ASC \
                                     LIMIT ?3",
                                    vec![json!(norm_ts), json!(last_id), json!(PAGE_SIZE as i64)],
                                )
                                .await?
                        } else {
                            let norm_ts = normalize_utc_timestamp(raw_cursor);
                            self.transport
                                .query(
                                    "SELECT id, updated_at, deleted, device_id, payload \
                                     FROM notelet_notes \
                                     WHERE updated_at > ?1 \
                                     ORDER BY updated_at ASC, id ASC \
                                     LIMIT ?2",
                                    vec![json!(norm_ts), json!(PAGE_SIZE as i64)],
                                )
                                .await?
                        }
                    }
                    None => {
                        self.transport
                            .query(
                                "SELECT id, updated_at, deleted, device_id, payload \
                                 FROM notelet_notes \
                                 ORDER BY updated_at ASC, id ASC \
                                 LIMIT ?1",
                                vec![json!(PAGE_SIZE as i64)],
                            )
                            .await?
                    }
                };

                let batch: Vec<RemoteNote> = extract_rows(&resp)
                    .iter()
                    .filter_map(row_to_remote_note)
                    .collect();
                let batch_len = batch.len();
                if let Some(last) = batch.last() {
                    current_cursor = Some(format!("{}|{}", last.updated_at, last.id));
                }
                all_notes.extend(batch);
                if batch_len < PAGE_SIZE {
                    break;
                }
            }

            let new_cursor = current_cursor.or(cursor);
            Ok((all_notes, new_cursor))
        })
    }

    fn fetch_note<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<RemoteNote>, String>> {
        let note_id = id.to_string();
        Box::pin(async move {
            let resp = self
                .transport
                .query(
                    "SELECT id, updated_at, deleted, device_id, payload \
                     FROM notelet_notes WHERE id = ?1 LIMIT 1",
                    vec![json!(note_id)],
                )
                .await?;
            let row = extract_rows(&resp).into_iter().next();
            Ok(row.as_ref().and_then(row_to_remote_note))
        })
    }

    fn push_chats<'a>(&'a self, chats: &'a [RemoteChatRecord]) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if chats.is_empty() {
                return Ok(());
            }
            let sql = "INSERT INTO notelet_chats (id, kind, updated_at, deleted, payload) \
                       VALUES (?1, ?2, ?3, ?4, ?5) \
                       ON CONFLICT(id) DO UPDATE SET \
                           kind = excluded.kind, \
                           updated_at = excluded.updated_at, \
                           deleted = excluded.deleted, \
                           payload = excluded.payload \
                       WHERE excluded.updated_at >= notelet_chats.updated_at";
            for chat in chats {
                let updated_at = normalize_utc_timestamp(&chat.updated_at);
                let deleted_int: i64 = if chat.deleted { 1 } else { 0 };
                let payload_str = serde_json::to_string(&chat.payload)
                    .map_err(|e| format!("チャット同期ペイロードのシリアライズに失敗: {e}"))?;
                self.transport
                    .query(
                        sql,
                        vec![
                            json!(chat.id),
                            json!(chat.kind),
                            json!(updated_at),
                            json!(deleted_int),
                            json!(payload_str),
                        ],
                    )
                    .await?;
            }
            Ok(())
        })
    }

    fn pull_chats(&self) -> BoxFuture<'_, Result<Vec<RemoteChatRecord>, String>> {
        Box::pin(async move {
            const PAGE_SIZE: usize = 50;
            const MAX_PAGES: usize = 200;
            let mut all_chats: Vec<RemoteChatRecord> = Vec::new();
            let mut cursor: Option<(String, String)> = None;

            for _ in 0..MAX_PAGES {
                let resp = match cursor.as_ref() {
                    Some((ts, last_id)) => {
                        self.transport
                            .query(
                                "SELECT id, kind, updated_at, deleted, payload \
                                 FROM notelet_chats \
                                 WHERE (updated_at > ?1) OR (updated_at = ?1 AND id > ?2) \
                                 ORDER BY updated_at ASC, id ASC \
                                 LIMIT ?3",
                                vec![json!(ts), json!(last_id), json!(PAGE_SIZE as i64)],
                            )
                            .await?
                    }
                    None => {
                        self.transport
                            .query(
                                "SELECT id, kind, updated_at, deleted, payload \
                                 FROM notelet_chats \
                                 ORDER BY updated_at ASC, id ASC \
                                 LIMIT ?1",
                                vec![json!(PAGE_SIZE as i64)],
                            )
                            .await?
                    }
                };
                let batch: Vec<RemoteChatRecord> = extract_rows(&resp)
                    .iter()
                    .filter_map(row_to_remote_chat)
                    .collect();
                let batch_len = batch.len();
                if let Some(last) = batch.last() {
                    cursor = Some((last.updated_at.clone(), last.id.clone()));
                }
                all_chats.extend(batch);
                if batch_len < PAGE_SIZE {
                    break;
                }
            }
            Ok(all_chats)
        })
    }

    fn upsert_presence(&self, presence: PresenceInfo) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let hb = normalize_utc_timestamp(&presence.heartbeat_at);
            self.transport
                .query(
                    "INSERT INTO notelet_presence (note_id, device_id, device_name, heartbeat_at) \
                     VALUES (?1, ?2, ?3, ?4) \
                     ON CONFLICT(note_id) DO UPDATE SET \
                         device_id = excluded.device_id, \
                         device_name = excluded.device_name, \
                         heartbeat_at = excluded.heartbeat_at",
                    vec![
                        json!(presence.note_id),
                        json!(presence.device_id),
                        json!(presence.device_name),
                        json!(hb),
                    ],
                )
                .await?;
            Ok(())
        })
    }

    fn clear_presence<'a>(
        &'a self,
        note_id: &'a str,
        device_id: &'a str,
    ) -> BoxFuture<'a, Result<(), String>> {
        let nid = note_id.to_string();
        let did = device_id.to_string();
        Box::pin(async move {
            self.transport
                .query(
                    "DELETE FROM notelet_presence WHERE note_id = ?1 AND device_id = ?2",
                    vec![json!(nid), json!(did)],
                )
                .await?;
            Ok(())
        })
    }

    fn list_presence(&self) -> BoxFuture<'_, Result<Vec<PresenceInfo>, String>> {
        Box::pin(async move {
            let resp = self
                .transport
                .query(
                    "SELECT note_id, device_id, device_name, heartbeat_at FROM notelet_presence",
                    Vec::new(),
                )
                .await?;
            let list = extract_rows(&resp)
                .iter()
                .filter_map(row_to_presence)
                .collect();
            Ok(list)
        })
    }
}

#[cfg(test)]
pub(crate) mod mock {
    use super::*;
    use rusqlite::types::Value as SqlValue;
    use rusqlite::Connection;
    use std::sync::Mutex;

    /// インメモリ SQLite を使って Cloudflare D1 応答形式を返すテスト用モック。
    pub(crate) struct SqliteMockD1Transport {
        conn: Mutex<Connection>,
    }

    impl SqliteMockD1Transport {
        pub(crate) fn new() -> Self {
            Self {
                conn: Mutex::new(Connection::open_in_memory().expect("in-memory sqlite")),
            }
        }
    }

    fn json_to_sql_value(v: &Value) -> SqlValue {
        match v {
            Value::Null => SqlValue::Null,
            Value::Bool(b) => SqlValue::Integer(if *b { 1 } else { 0 }),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    SqlValue::Integer(i)
                } else {
                    SqlValue::Real(n.as_f64().unwrap_or(0.0))
                }
            }
            Value::String(s) => SqlValue::Text(s.clone()),
            other => SqlValue::Text(other.to_string()),
        }
    }

    fn sql_ref_to_json(v: rusqlite::types::ValueRef<'_>) -> Value {
        match v {
            rusqlite::types::ValueRef::Null => Value::Null,
            rusqlite::types::ValueRef::Integer(i) => json!(i),
            rusqlite::types::ValueRef::Real(f) => json!(f),
            rusqlite::types::ValueRef::Text(bytes) => {
                json!(String::from_utf8_lossy(bytes).to_string())
            }
            rusqlite::types::ValueRef::Blob(bytes) => json!(bytes),
        }
    }

    impl D1Transport for SqliteMockD1Transport {
        fn query<'a>(
            &'a self,
            sql: &'a str,
            params: Vec<Value>,
        ) -> BoxFuture<'a, Result<Value, String>> {
            let sql_owned = sql.to_string();
            Box::pin(async move {
                let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
                let sql_params: Vec<SqlValue> = params.iter().map(json_to_sql_value).collect();
                let mut stmt = conn
                    .prepare(&sql_owned)
                    .map_err(|e| format!("mock sqlite prepare failed: {e}"))?;
                let col_count = stmt.column_count();
                let mut results = Vec::new();
                let mut changes: usize = 0;
                if col_count > 0 {
                    let col_names: Vec<String> = (0..col_count)
                        .map(|i| stmt.column_name(i).unwrap_or("").to_string())
                        .collect();
                    let rows = stmt
                        .query_map(rusqlite::params_from_iter(sql_params.iter()), |row| {
                            let mut obj = serde_json::Map::new();
                            for (idx, name) in col_names.iter().enumerate() {
                                let val_ref = row.get_ref(idx)?;
                                obj.insert(name.clone(), sql_ref_to_json(val_ref));
                            }
                            Ok(Value::Object(obj))
                        })
                        .map_err(|e| format!("mock sqlite query failed: {e}"))?;
                    for row in rows {
                        results.push(row.map_err(|e| format!("mock sqlite row error: {e}"))?);
                    }
                } else {
                    changes = stmt
                        .execute(rusqlite::params_from_iter(sql_params.iter()))
                        .map_err(|e| format!("mock sqlite exec failed: {e}"))?;
                }
                Ok(json!({
                    "success": true,
                    "result": [{
                        "results": results,
                        "success": true,
                        "meta": {
                            "changes": changes
                        }
                    }]
                }))
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::mock::SqliteMockD1Transport;
    use super::*;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn d1_mock_push_pull_lww_tombstone_and_presence() {
        let transport = Arc::new(SqliteMockD1Transport::new());
        let provider = D1Provider::with_transport(transport);

        provider.ensure_schema().await.unwrap();
        provider.test_connection().await.unwrap();

        // Push initial note
        let n1 = RemoteNote {
            id: "note-1".to_string(),
            updated_at: "2026-01-01T00:00:10.000Z".to_string(),
            deleted: false,
            device_id: "dev-a".to_string(),
            payload: json!({ "id": "note-1", "title": "First" }),
        };
        provider.push_notes(&[n1]).await.unwrap();

        // LWW: older update must NOT overwrite newer row
        let older = RemoteNote {
            id: "note-1".to_string(),
            updated_at: "2026-01-01T00:00:05.000Z".to_string(),
            deleted: false,
            device_id: "dev-b".to_string(),
            payload: json!({ "id": "note-1", "title": "Stale" }),
        };
        provider.push_notes(&[older]).await.unwrap();
        let fetched = provider.fetch_note("note-1").await.unwrap().unwrap();
        assert_eq!(fetched.payload["title"], "First");

        // LWW: newer update DOES overwrite
        let newer = RemoteNote {
            id: "note-1".to_string(),
            updated_at: "2026-01-01T00:00:20.000Z".to_string(),
            deleted: false,
            device_id: "dev-b".to_string(),
            payload: json!({ "id": "note-1", "title": "Updated" }),
        };
        let n2 = RemoteNote {
            id: "note-2".to_string(),
            updated_at: "2026-01-01T00:00:20.000Z".to_string(),
            deleted: false,
            device_id: "dev-a".to_string(),
            payload: json!({ "id": "note-2", "title": "Second" }),
        };
        provider.push_notes(&[newer, n2]).await.unwrap();

        let (pulled_all, cursor1) = provider.pull_notes_since(None).await.unwrap();
        assert_eq!(pulled_all.len(), 2);
        assert_eq!(pulled_all[0].id, "note-1");
        assert_eq!(pulled_all[0].payload["title"], "Updated");
        assert_eq!(pulled_all[1].id, "note-2");
        assert!(cursor1.is_some());

        // Incremental pull with cursor1 returns nothing new
        let (pulled_empty, cursor2) = provider.pull_notes_since(cursor1.clone()).await.unwrap();
        assert!(pulled_empty.is_empty());
        assert_eq!(cursor2, cursor1);

        // Tombstone with newer timestamp overwrites note-2 and is pulled incrementally
        let tombstone = RemoteNote {
            id: "note-2".to_string(),
            updated_at: "2026-01-01T00:00:30.000Z".to_string(),
            deleted: true,
            device_id: "dev-a".to_string(),
            payload: json!({}),
        };
        provider.push_notes(&[tombstone]).await.unwrap();
        let (pulled_tomb, _cursor3) = provider.pull_notes_since(cursor1).await.unwrap();
        assert_eq!(pulled_tomb.len(), 1);
        assert_eq!(pulled_tomb[0].id, "note-2");
        assert!(pulled_tomb[0].deleted);

        // Presence lifecycle
        let p = PresenceInfo {
            note_id: "note-1".to_string(),
            device_id: "dev-a".to_string(),
            device_name: "Laptop A".to_string(),
            heartbeat_at: "2026-01-01T00:01:00.000Z".to_string(),
        };
        provider.upsert_presence(p.clone()).await.unwrap();
        let presences = provider.list_presence().await.unwrap();
        assert_eq!(presences, vec![p]);

        // Clearing with wrong device_id leaves it intact
        provider.clear_presence("note-1", "dev-other").await.unwrap();
        assert_eq!(provider.list_presence().await.unwrap().len(), 1);

        // Clearing with matching device_id removes it
        provider.clear_presence("note-1", "dev-a").await.unwrap();
        assert!(provider.list_presence().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn d1_http_transport_sends_expected_request_shape_and_redacts_token() {
        #[derive(Default)]
        struct Captured {
            method: String,
            path: String,
            auth_header: String,
            body: String,
            return_error: bool,
        }

        let captured = Arc::new(Mutex::new(Captured::default()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let cap_server = Arc::clone(&captured);

        tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let header_end;
                loop {
                    let n = stream.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = pos + 4;
                        let header_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
                        let mut content_length = 0usize;
                        for line in header_str.lines() {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.trim().eq_ignore_ascii_case("content-length") {
                                    content_length = v.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                        while buf.len() < header_end + content_length {
                            let m = stream.read(&mut chunk).await.unwrap_or(0);
                            if m == 0 {
                                break;
                            }
                            buf.extend_from_slice(&chunk[..m]);
                        }
                        let body_bytes =
                            &buf[header_end..header_end + content_length.min(buf.len() - header_end)];
                        let first_line = header_str.lines().next().unwrap_or("");
                        let mut parts = first_line.split_whitespace();
                        let method = parts.next().unwrap_or("").to_string();
                        let path = parts.next().unwrap_or("").to_string();
                        let auth_header = header_str
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                if k.trim().eq_ignore_ascii_case("authorization") {
                                    Some(v.trim().to_string())
                                } else {
                                    None
                                }
                            })
                            .unwrap_or_default();
                        let should_fail = {
                            let mut g = cap_server.lock().unwrap();
                            g.method = method;
                            g.path = path;
                            g.auth_header = auth_header;
                            g.body = String::from_utf8_lossy(body_bytes).to_string();
                            g.return_error
                        };

                        let (status, resp_body) = if should_fail {
                            (
                                "401 Unauthorized",
                                r#"{"success":false,"errors":[{"message":"Invalid token cf_secret_tok_999"}]}"#,
                            )
                        } else {
                            (
                                "200 OK",
                                r#"{"success":true,"result":[{"results":[{"ok":1}],"success":true}]}"#,
                            )
                        };
                        let resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                            resp_body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        break;
                    }
                }
            }
        });

        let mut values = BTreeMap::new();
        values.insert("account_id".to_string(), "acct-123".to_string());
        values.insert("database_id".to_string(), "db-456".to_string());
        let mut secrets = BTreeMap::new();
        secrets.insert("api_token".to_string(), "cf_secret_tok_999".to_string());

        let base_url = format!("http://{addr}/client/v4");
        let provider = D1Provider::from_config_with_base_url(&base_url, &values, &secrets).unwrap();
        provider.test_connection().await.unwrap();

        {
            let g = captured.lock().unwrap();
            assert_eq!(g.method, "POST");
            assert_eq!(g.path, "/client/v4/accounts/acct-123/d1/database/db-456/query");
            assert_eq!(g.auth_header, "Bearer cf_secret_tok_999");
            let body_json: Value = serde_json::from_str(&g.body).unwrap();
            assert_eq!(body_json["sql"], "SELECT 1 AS ok");
            assert_eq!(body_json["params"], json!([]));
        }

        // Token must never leak in error messages
        captured.lock().unwrap().return_error = true;
        let err = provider.test_connection().await.unwrap_err();
        assert!(!err.contains("cf_secret_tok_999"), "token leaked in error: {err}");
        assert!(err.contains("[REDACTED]"));
    }

    #[tokio::test]
    async fn d1_paginates_62_notes_and_syncs_chats() {
        let transport = Arc::new(mock::SqliteMockD1Transport::new());
        let provider = D1Provider::with_transport(transport);
        provider.ensure_schema().await.unwrap();

        let notes: Vec<RemoteNote> = (0..62)
            .map(|i| RemoteNote {
                id: format!("note-{i:03}"),
                updated_at: format!("2026-12-01T00:{:02}:00Z", i % 60),
                deleted: false,
                device_id: "dev-a".to_string(),
                payload: json!({ "title": format!("Note {i}") }),
            })
            .collect();
        provider.push_notes(&notes).await.unwrap();

        let (pulled, cursor) = provider.pull_notes_since(None).await.unwrap();
        assert_eq!(pulled.len(), 62);
        assert!(cursor.is_some());

        let chats = vec![
            RemoteChatRecord {
                id: "history:h1".to_string(),
                kind: "history".to_string(),
                updated_at: "2026-12-01T10:00:00Z".to_string(),
                deleted: false,
                payload: json!({ "id": "h1", "question": "Q1", "answer": "A1" }),
            },
            RemoteChatRecord {
                id: "popup:p1".to_string(),
                kind: "popup".to_string(),
                updated_at: "2026-12-01T10:01:00Z".to_string(),
                deleted: false,
                payload: json!({ "id": "p1", "scopeKey": "all", "messages": [] }),
            },
        ];
        provider.push_chats(&chats).await.unwrap();
        let pulled_chats = provider.pull_chats().await.unwrap();
        assert_eq!(pulled_chats.len(), 2);
    }

    struct FailingOneNoteTransport {
        inner: Arc<mock::SqliteMockD1Transport>,
        fail_id: String,
    }

    impl D1Transport for FailingOneNoteTransport {
        fn query<'a>(
            &'a self,
            sql: &'a str,
            params: Vec<Value>,
        ) -> BoxFuture<'a, Result<Value, String>> {
            if params.first().and_then(|v| v.as_str()) == Some(self.fail_id.as_str()) {
                return Box::pin(async move { Err("D1 payload too large".to_string()) });
            }
            self.inner.query(sql, params)
        }
    }

    #[tokio::test]
    async fn d1_push_notes_partial_isolates_failed_note_and_pushes_rest() {
        let inner = Arc::new(mock::SqliteMockD1Transport::new());
        let transport = Arc::new(FailingOneNoteTransport {
            inner,
            fail_id: "bad-note".to_string(),
        });
        let provider = D1Provider::with_transport(transport);
        provider.ensure_schema().await.unwrap();

        let batch = vec![
            RemoteNote {
                id: "bad-note".to_string(),
                updated_at: "2026-12-01T00:00:01Z".to_string(),
                deleted: false,
                device_id: "dev".to_string(),
                payload: json!({ "title": "Bad" }),
            },
            RemoteNote {
                id: "good-note".to_string(),
                updated_at: "2026-12-01T00:00:02Z".to_string(),
                deleted: false,
                device_id: "dev".to_string(),
                payload: json!({ "title": "Good" }),
            },
        ];

        let outcome = provider.push_notes_partial(&batch).await.unwrap();
        assert_eq!(outcome.pushed_ids, vec!["good-note".to_string()]);
        assert_eq!(outcome.failed.len(), 1);
        assert_eq!(outcome.failed[0].0, "bad-note");

        let (pulled, _) = provider.pull_notes_since(None).await.unwrap();
        assert_eq!(pulled.len(), 1);
        assert_eq!(pulled[0].id, "good-note");
    }

    #[tokio::test]
    async fn d1_push_notes_partial_classifies_zero_changes_as_stale_conflict() {
        let transport = Arc::new(mock::SqliteMockD1Transport::new());
        let provider = D1Provider::with_transport(transport);
        provider.ensure_schema().await.unwrap();

        let fresh = RemoteNote {
            id: "n1".to_string(),
            updated_at: "2026-12-16T00:00:10.000Z".to_string(),
            deleted: false,
            device_id: "dev-a".to_string(),
            payload: json!({ "title": "Newer" }),
        };
        let first = provider.push_notes_partial(&[fresh]).await.unwrap();
        assert_eq!(first.pushed_ids, vec!["n1".to_string()]);
        assert!(first.conflicts.is_empty());

        let stale = RemoteNote {
            id: "n1".to_string(),
            updated_at: "2026-12-16T00:00:05.000Z".to_string(),
            deleted: false,
            device_id: "dev-b".to_string(),
            payload: json!({ "title": "Stale" }),
        };
        let second = provider.push_notes_partial(&[stale]).await.unwrap();
        assert!(second.pushed_ids.is_empty());
        assert!(second.failed.is_empty());
        assert_eq!(second.conflicts.len(), 1);
        assert_eq!(second.conflicts[0].id, "n1");
        assert_eq!(second.conflicts[0].reason, "stale_timestamp");
        assert!(second.conflicts[0].server_note.is_none());

        let stored = provider.fetch_note("n1").await.unwrap().unwrap();
        assert_eq!(stored.payload["title"], "Newer");

        // Backward compat: transport omitting meta.changes still reports pushed_ids.
        struct NoMetaTransport;
        impl D1Transport for NoMetaTransport {
            fn query<'a>(
                &'a self,
                _sql: &'a str,
                _params: Vec<Value>,
            ) -> BoxFuture<'a, Result<Value, String>> {
                Box::pin(async {
                    Ok(json!({ "success": true, "result": [{ "results": [], "success": true }] }))
                })
            }
        }
        let compat_provider = D1Provider::with_transport(Arc::new(NoMetaTransport));
        let compat_out = compat_provider
            .push_notes_partial(&[RemoteNote {
                id: "compat-1".to_string(),
                updated_at: "2026-12-16T00:00:01.000Z".to_string(),
                deleted: false,
                device_id: "dev".to_string(),
                payload: json!({}),
            }])
            .await
            .unwrap();
        assert_eq!(compat_out.pushed_ids, vec!["compat-1".to_string()]);
        assert!(compat_out.conflicts.is_empty());
    }
}
