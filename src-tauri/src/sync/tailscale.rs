use super::{
    redact_secret, BoxFuture, PresenceInfo, ProviderField, ProviderInfo, RemoteChatRecord,
    RemoteNote, SyncProvider,
};
use reqwest::StatusCode;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;

pub const PROVIDER_ID: &str = "tailscale";

pub fn provider_info() -> ProviderInfo {
    ProviderInfo {
        id: PROVIDER_ID.to_string(),
        name: "Notelet-Server (Tailscale)".to_string(),
        fields: vec![
            ProviderField {
                key: "server_url".to_string(),
                label_key: "sync.tailscale.serverUrl".to_string(),
                kind: "text".to_string(),
                required: true,
            },
            ProviderField {
                key: "auth_token".to_string(),
                label_key: "sync.tailscale.authToken".to_string(),
                kind: "secret".to_string(),
                required: false,
            },
        ],
    }
}

pub struct TailscaleServerProvider {
    client: reqwest::Client,
    base_url: String,
    auth_token: String,
}

impl TailscaleServerProvider {
    pub fn from_config(
        values: &BTreeMap<String, String>,
        secrets: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        let raw_url = values
            .get("server_url")
            .map(|s| s.trim())
            .unwrap_or("");
        let parsed = reqwest::Url::parse(raw_url).map_err(|_| {
            "Notelet-Server の URL を http:// または https:// から入力してください（例: http://100.x.y.z:8765）。"
                .to_string()
        })?;
        if (parsed.scheme() != "http" && parsed.scheme() != "https") || parsed.host_str().is_none()
        {
            return Err(
                "Notelet-Server の URL を http:// または https:// から入力してください（例: http://100.x.y.z:8765）。"
                    .to_string(),
            );
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(
                "認証情報を含む URL はセキュリティ上許可されていません。トークン欄を使用してください。"
                    .to_string(),
            );
        }
        let base_url = parsed.as_str().trim_end_matches('/').to_string();
        let auth_token = secrets
            .get("auth_token")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        static SHARED_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
        let client = SHARED_CLIENT
            .get_or_init(|| {
                reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .connect_timeout(Duration::from_secs(5))
                    .timeout(Duration::from_secs(20))
                    .tcp_keepalive(Some(Duration::from_secs(60)))
                    .pool_max_idle_per_host(4)
                    .gzip(true)
                    .build()
                    .unwrap_or_else(|_| reqwest::Client::new())
            })
            .clone();
        Ok(Self {
            client,
            base_url,
            auth_token,
        })
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.auth_token.is_empty() {
            req
        } else {
            req.bearer_auth(&self.auth_token)
        }
    }

    fn sanitize(&self, msg: String) -> String {
        if self.auth_token.is_empty() {
            msg
        } else {
            redact_secret(&msg, &self.auth_token)
        }
    }
}

impl SyncProvider for TailscaleServerProvider {
    fn info(&self) -> ProviderInfo {
        provider_info()
    }

    fn ensure_schema(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move { Ok(()) })
    }

    fn test_connection(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let url = format!("{}/health", self.base_url);
            let resp = self
                .apply_auth(self.client.get(&url))
                .send()
                .await
                .map_err(|e| self.sanitize(format!("Notelet-Server 接続エラー: {e}")))?;
            if !resp.status().is_success() {
                return Err(self.sanitize(format!(
                    "Notelet-Server がエラーを返しました ({})",
                    resp.status()
                )));
            }
            Ok(())
        })
    }

    fn push_notes<'a>(&'a self, notes: &'a [RemoteNote]) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if notes.is_empty() {
                return Ok(());
            }
            let url = format!("{}/api/sync/notes", self.base_url);
            let resp = self
                .apply_auth(self.client.post(&url).json(&json!({ "notes": notes })))
                .send()
                .await
                .map_err(|e| self.sanitize(format!("Notelet-Server 送信エラー: {e}")))?;
            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(self.sanitize(format!(
                    "Notelet-Server 同期エラー ({status}): {body}"
                )));
            }
            Ok(())
        })
    }

    fn pull_notes_since(
        &self,
        cursor: Option<String>,
    ) -> BoxFuture<'_, Result<(Vec<RemoteNote>, Option<String>), String>> {
        Box::pin(async move {
            let url = format!("{}/api/sync/notes", self.base_url);
            let resp = self
                .apply_auth(
                    self.client
                        .post(&url)
                        .json(&json!({ "notes": [], "cursor": cursor })),
                )
                .send()
                .await
                .map_err(|e| self.sanitize(format!("Notelet-Server 取得エラー: {e}")))?;
            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(self.sanitize(format!(
                    "Notelet-Server 取得エラー ({status}): {body}"
                )));
            }
            let v: Value = resp
                .json()
                .await
                .map_err(|e| self.sanitize(format!("Notelet-Server 応答解析エラー: {e}")))?;
            let notes: Vec<RemoteNote> = match v.get("notes").cloned() {
                Some(arr) => serde_json::from_value(arr).map_err(|err| {
                    self.sanitize(format!("Notelet-Server ノート一覧解析エラー: {err}"))
                })?,
                None => Vec::new(),
            };
            let new_cursor = v
                .get("cursor")
                .and_then(|c| c.as_str())
                .map(str::to_string);
            Ok((notes, new_cursor))
        })
    }

    fn fetch_note<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<RemoteNote>, String>> {
        let note_id = id.to_string();
        Box::pin(async move {
            if !is_safe_note_path_segment(&note_id) {
                return Ok(None);
            }
            let url = format!("{}/api/notes/{}", self.base_url, note_id);
            let resp = self
                .apply_auth(self.client.get(&url))
                .send()
                .await
                .map_err(|e| self.sanitize(format!("Notelet-Server ノート取得エラー: {e}")))?;
            if resp.status() == StatusCode::NOT_FOUND {
                return Ok(None);
            }
            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(self.sanitize(format!(
                    "Notelet-Server ノート取得エラー ({status}): {body}"
                )));
            }
            let v: Value = resp
                .json()
                .await
                .map_err(|e| self.sanitize(format!("Notelet-Server ノート応答解析エラー: {e}")))?;
            match v.get("note") {
                None | Some(Value::Null) => Ok(None),
                Some(n) => serde_json::from_value(n.clone())
                    .map(Some)
                    .map_err(|e| self.sanitize(format!("Notelet-Server ノート解析エラー: {e}"))),
            }
        })
    }

    fn push_chats<'a>(&'a self, chats: &'a [RemoteChatRecord]) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if chats.is_empty() {
                return Ok(());
            }
            let url = format!("{}/api/sync/chats", self.base_url);
            let resp = self
                .apply_auth(self.client.post(&url).json(&json!({ "chats": chats })))
                .send()
                .await
                .map_err(|e| self.sanitize(format!("Notelet-Server チャット送信エラー: {e}")))?;
            if !resp.status().is_success() {
                return Err(self.sanitize(format!(
                    "Notelet-Server チャット同期エラー ({})",
                    resp.status()
                )));
            }
            Ok(())
        })
    }

    fn pull_chats(&self) -> BoxFuture<'_, Result<Vec<RemoteChatRecord>, String>> {
        Box::pin(async move {
            let url = format!("{}/api/sync/chats", self.base_url);
            let resp = self
                .apply_auth(self.client.post(&url).json(&json!({ "chats": [] })))
                .send()
                .await
                .map_err(|e| self.sanitize(format!("Notelet-Server チャット取得エラー: {e}")))?;
            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(self.sanitize(format!(
                    "Notelet-Server チャット取得エラー ({status}): {body}"
                )));
            }
            let v: Value = resp
                .json()
                .await
                .map_err(|e| self.sanitize(format!("Notelet-Server チャット応答解析エラー: {e}")))?;
            match v.get("chats") {
                None | Some(Value::Null) => Ok(Vec::new()),
                Some(c) => serde_json::from_value(c.clone())
                    .map_err(|e| self.sanitize(format!("Notelet-Server チャット解析エラー: {e}"))),
            }
        })
    }

    fn upsert_presence(&self, presence: PresenceInfo) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let url = format!("{}/api/presence", self.base_url);
            let _ = self
                .apply_auth(self.client.post(&url).json(&presence))
                .send()
                .await;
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
            let url = format!("{}/api/presence", self.base_url);
            let _ = self
                .apply_auth(
                    self.client
                        .delete(&url)
                        .query(&[("note_id", nid), ("device_id", did)]),
                )
                .send()
                .await;
            Ok(())
        })
    }

    fn list_presence(&self) -> BoxFuture<'_, Result<Vec<PresenceInfo>, String>> {
        Box::pin(async move {
            let url = format!("{}/api/presence", self.base_url);
            let resp = self
                .apply_auth(self.client.get(&url))
                .send()
                .await
                .map_err(|e| self.sanitize(format!("プレゼンス取得エラー: {e}")))?;
            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(self.sanitize(format!(
                    "プレゼンス取得エラー ({status}): {body}"
                )));
            }
            let v: Value = resp
                .json()
                .await
                .map_err(|e| self.sanitize(format!("プレゼンス応答解析エラー: {e}")))?;
            match v.get("presences") {
                None | Some(Value::Null) => Ok(Vec::new()),
                Some(p) => serde_json::from_value(p.clone())
                    .map_err(|e| self.sanitize(format!("プレゼンス解析エラー: {e}"))),
            }
        })
    }
}

fn is_safe_note_path_segment(id: &str) -> bool {
    !id.is_empty()
        && !id.contains("..")
        && !id.contains(['/', '\\', '?', '#'])
        && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_or_credentialed_server_urls() {
        let secrets = BTreeMap::new();
        for bad in [
            "",
            "ftp://100.64.0.1:8765",
            "http://user:pass@100.64.0.1:8765",
            "javascript:alert(1)",
        ] {
            let mut values = BTreeMap::new();
            values.insert("server_url".to_string(), bad.to_string());
            assert!(TailscaleServerProvider::from_config(&values, &secrets).is_err());
        }
        let mut ok_values = BTreeMap::new();
        ok_values.insert("server_url".to_string(), "http://100.64.0.1:8765/".to_string());
        let p = TailscaleServerProvider::from_config(&ok_values, &secrets).unwrap();
        assert_eq!(p.base_url, "http://100.64.0.1:8765");
    }

    #[test]
    fn blocks_path_traversal_in_note_id() {
        assert!(is_safe_note_path_segment("note-123_abc"));
        assert!(!is_safe_note_path_segment(""));
        assert!(!is_safe_note_path_segment("../admin"));
        assert!(!is_safe_note_path_segment("a/b"));
        assert!(!is_safe_note_path_segment("a?b=1"));
        assert!(!is_safe_note_path_segment("a#frag"));
    }
}
