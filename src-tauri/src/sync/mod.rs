#![allow(clippy::type_complexity)]

pub mod d1;
pub mod engine;
pub mod sse;
pub mod tailscale;
pub mod v2;

use crate::secrets;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderField {
    pub key: String,
    pub label_key: String,
    pub kind: String, // "text" | "secret"
    pub required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub fields: Vec<ProviderField>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RemoteNote {
    pub id: String,
    pub updated_at: String,
    pub deleted: bool,
    pub device_id: String,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RemoteChatRecord {
    pub id: String,
    pub kind: String, // "history" | "popup"
    pub updated_at: String,
    pub deleted: bool,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PresenceInfo {
    pub note_id: String,
    pub device_id: String,
    pub device_name: String,
    pub heartbeat_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PushConflict {
    pub id: String,
    pub reason: String,
    pub server_note: Option<RemoteNote>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PushBatchOutcome {
    pub pushed_ids: Vec<String>,
    pub conflicts: Vec<PushConflict>,
    pub failed: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncManifestItem {
    pub id: String,
    pub updated_at: String,
    pub deleted: bool,
    pub sync_seq: i64,
    pub seg_cnt: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncManifest {
    pub max_sync_seq: i64,
    pub items: Vec<SyncManifestItem>,
}

pub trait SyncProvider: Send + Sync {
    fn info(&self) -> ProviderInfo;
    fn ensure_schema(&self) -> BoxFuture<'_, Result<(), String>>;
    fn test_connection(&self) -> BoxFuture<'_, Result<(), String>>;
    fn push_notes<'a>(&'a self, notes: &'a [RemoteNote]) -> BoxFuture<'a, Result<(), String>>;
    fn push_notes_partial<'a>(
        &'a self,
        notes: &'a [RemoteNote],
    ) -> BoxFuture<'a, Result<PushBatchOutcome, String>> {
        Box::pin(async move {
            self.push_notes(notes).await?;
            Ok(PushBatchOutcome {
                pushed_ids: notes.iter().map(|n| n.id.clone()).collect(),
                conflicts: Vec::new(),
                failed: Vec::new(),
            })
        })
    }
    fn pull_notes_since(
        &self,
        cursor: Option<String>,
    ) -> BoxFuture<'_, Result<(Vec<RemoteNote>, Option<String>), String>>;
    fn pull_manifest(&self) -> BoxFuture<'_, Result<Option<SyncManifest>, String>> {
        Box::pin(async move { Ok(None) })
    }
    fn fetch_note<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<RemoteNote>, String>>;
    fn push_chats<'a>(&'a self, _chats: &'a [RemoteChatRecord]) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { Ok(()) })
    }
    fn pull_chats(&self) -> BoxFuture<'_, Result<Vec<RemoteChatRecord>, String>> {
        Box::pin(async move { Ok(Vec::new()) })
    }
    fn upsert_presence(&self, presence: PresenceInfo) -> BoxFuture<'_, Result<(), String>>;
    fn clear_presence<'a>(
        &'a self,
        note_id: &'a str,
        device_id: &'a str,
    ) -> BoxFuture<'a, Result<(), String>>;
    fn list_presence(&self) -> BoxFuture<'_, Result<Vec<PresenceInfo>, String>>;
}

pub fn normalize_provider_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        "none".to_string()
    } else if trimmed.eq_ignore_ascii_case("tailscale")
        || trimmed.eq_ignore_ascii_case("notelet_server")
        || trimmed.eq_ignore_ascii_case("notelet-server")
    {
        tailscale::PROVIDER_ID.to_string()
    } else if trimmed.eq_ignore_ascii_case("cloudflare_d1") || trimmed.eq_ignore_ascii_case("d1") {
        d1::PROVIDER_ID.to_string()
    } else {
        trimmed.to_string()
    }
}

/// 登録済み同期プロバイダ一覧を返す（Cloudflare D1 と Tailscale 経由の Notelet-Server）。
pub fn providers() -> Vec<ProviderInfo> {
    vec![d1::provider_info(), tailscale::provider_info()]
}

pub fn find_provider_info(provider_id: &str) -> Option<ProviderInfo> {
    let normalized = normalize_provider_id(provider_id);
    providers().into_iter().find(|p| p.id == normalized)
}

pub fn secret_key(provider_id: &str, field_key: &str) -> String {
    let normalized = normalize_provider_id(provider_id);
    format!("sync.{normalized}.{field_key}")
}

pub fn build(
    provider_id: &str,
    values: &BTreeMap<String, String>,
    provider_secrets: &BTreeMap<String, String>,
) -> Result<Option<Box<dyn SyncProvider>>, String> {
    let normalized = normalize_provider_id(provider_id);
    match normalized.as_str() {
        "none" => Ok(None),
        tailscale::PROVIDER_ID => Ok(Some(Box::new(tailscale::TailscaleServerProvider::from_config(
            values,
            provider_secrets,
        )?))),
        d1::PROVIDER_ID => Ok(Some(Box::new(d1::D1Provider::from_config(
            values,
            provider_secrets,
        )?))),
        other => Err(format!("未対応の同期プロバイダです: {other}")),
    }
}

pub fn load_provider_secrets(
    provider_id: &str,
) -> Result<(BTreeMap<String, String>, BTreeMap<String, bool>), String> {
    let mut secret_values = BTreeMap::new();
    let mut secrets_set = BTreeMap::new();
    let Some(info) = find_provider_info(provider_id) else {
        return Ok((secret_values, secrets_set));
    };
    for field in info.fields {
        if field.kind != "secret" {
            continue;
        }
        let key = secret_key(&info.id, &field.key);
        let value = secrets::get_secret(&key)?;
        let is_set = value.as_deref().map(|v| !v.trim().is_empty()).unwrap_or(false);
        secrets_set.insert(field.key.clone(), is_set);
        if let Some(v) = value {
            if !v.trim().is_empty() {
                secret_values.insert(field.key, v);
            }
        }
    }
    Ok((secret_values, secrets_set))
}

pub fn is_provider_configured(provider_id: &str, values: &BTreeMap<String, String>) -> bool {
    let normalized = normalize_provider_id(provider_id);
    if normalized == "none" {
        return false;
    }
    let Some(info) = find_provider_info(&normalized) else {
        return false;
    };
    for field in &info.fields {
        if !field.required {
            continue;
        }
        if field.kind == "secret" {
            if !secrets::has_secret(&secret_key(&info.id, &field.key)) {
                return false;
            }
        } else {
            let ok = values
                .get(&field.key)
                .map(|v| !v.trim().is_empty())
                .unwrap_or(false);
            if !ok {
                return false;
            }
        }
    }
    true
}

pub fn redact_secret(text: &str, secret: &str) -> String {
    let trimmed = secret.trim();
    if trimmed.is_empty() {
        return text.to_string();
    }
    text.replace(trimmed, "[REDACTED]")
}

pub fn normalize_utc_timestamp(ts: &str) -> String {
    let trimmed = ts.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return dt
            .with_timezone(&Utc)
            .to_rfc3339_opts(SecondsFormat::Millis, true);
    }
    if trimmed.is_empty() {
        return Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    }
    trimmed.to_string()
}

pub fn utc_now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn parse_rfc3339_utc(ts: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(ts.trim())
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

pub fn compare_timestamps(a: &str, b: &str) -> std::cmp::Ordering {
    match (parse_rfc3339_utc(a), parse_rfc3339_utc(b)) {
        (Some(da), Some(db)) => da.cmp(&db),
        (Some(_), None) => std::cmp::Ordering::Greater,
        (None, Some(_)) => std::cmp::Ordering::Less,
        (None, None) => a.trim().cmp(b.trim()),
    }
}

pub fn parse_rfc3339_millis(ts: &str) -> i64 {
    parse_rfc3339_utc(ts)
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_lists_d1_and_handles_none_provider() {
        let list = providers();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "d1");
        assert_eq!(list[0].name, "Cloudflare D1");
        let keys: Vec<&str> = list[0].fields.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, vec!["account_id", "database_id", "api_token"]);
        assert_eq!(list[1].id, "tailscale");

        let none_provider = build("none", &BTreeMap::new(), &BTreeMap::new()).unwrap();
        assert!(none_provider.is_none());

        let mut values = BTreeMap::new();
        values.insert("account_id".to_string(), "acc".to_string());
        values.insert("database_id".to_string(), "db".to_string());
        let mut secrets = BTreeMap::new();
        secrets.insert("api_token".to_string(), "token".to_string());
        let d1_provider = build("d1", &values, &secrets).unwrap();
        assert!(d1_provider.is_some());

        let unknown = build("unknown_db", &BTreeMap::new(), &BTreeMap::new());
        assert!(unknown.is_err());
    }

    #[test]
    fn secret_key_follows_sync_provider_field_format() {
        assert_eq!(secret_key("d1", "api_token"), "sync.d1.api_token");
        assert_eq!(secret_key("cloudflare_d1", "api_token"), "sync.d1.api_token");
    }

    #[test]
    fn normalize_utc_timestamp_canonicalizes_offsets_for_lww() {
        let jst = normalize_utc_timestamp("2026-01-01T09:00:01+09:00");
        let utc = normalize_utc_timestamp("2026-01-01T00:00:00Z");
        assert_eq!(jst, "2026-01-01T00:00:01.000Z");
        assert_eq!(utc, "2026-01-01T00:00:00.000Z");
        assert!(jst > utc);
    }

    #[test]
    fn compare_timestamps_handles_offsets_and_sub_millisecond_precision() {
        assert_eq!(
            compare_timestamps("2026-12-01T09:00:00+09:00", "2026-12-01T00:00:00.000Z"),
            std::cmp::Ordering::Equal
        );
        assert_eq!(
            compare_timestamps("2026-12-01T00:00:00.000500+00:00", "2026-12-01T00:00:00.000Z"),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            compare_timestamps("2026-12-01T00:00:00.000Z", "2026-12-01T00:00:00.001Z"),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            compare_timestamps("2026-12-01T00:00:00.000Z", "invalid"),
            std::cmp::Ordering::Greater
        );
    }
}
