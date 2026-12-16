use super::{
    redact_secret, BoxFuture, PresenceInfo, ProviderField, ProviderInfo, PushBatchOutcome,
    PushConflict, RemoteChatRecord, RemoteNote, SyncManifest, SyncProvider,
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
    ) -> BoxFuture<'a, Result<PushBatchOutcome, String>> {
        Box::pin(async move {
            if notes.is_empty() {
                return Ok(PushBatchOutcome::default());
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
            let v: Value = resp
                .json()
                .await
                .map_err(|e| self.sanitize(format!("Notelet-Server 応答解析エラー: {e}")))?;
            Ok(parse_push_response(&v, notes))
        })
    }

    fn pull_notes_since(
        &self,
        cursor: Option<String>,
    ) -> BoxFuture<'_, Result<(Vec<RemoteNote>, Option<String>), String>> {
        Box::pin(async move {
            const PAGE_LIMIT: usize = 500;
            const MAX_PAGES: usize = 50;
            let url = format!("{}/api/sync/notes", self.base_url);
            let mut all_notes: Vec<RemoteNote> = Vec::new();
            let mut current_cursor = cursor;

            for _ in 0..MAX_PAGES {
                let resp = self
                    .apply_auth(self.client.post(&url).json(&json!({
                        "notes": [],
                        "cursor": current_cursor,
                        "limit": PAGE_LIMIT,
                    })))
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
                let has_more = v.get("has_more").and_then(|b| b.as_bool()).unwrap_or(false);
                all_notes.extend(notes);
                if !has_more {
                    current_cursor = new_cursor.or(current_cursor);
                    break;
                }
                if new_cursor.is_none() || new_cursor == current_cursor {
                    eprintln!(
                        "[notelet] tailscale pull_notes_since stopped: has_more=true but cursor did not advance ({new_cursor:?})"
                    );
                    current_cursor = new_cursor.or(current_cursor);
                    break;
                }
                current_cursor = new_cursor;
            }
            Ok((all_notes, current_cursor))
        })
    }

    fn pull_manifest(&self) -> BoxFuture<'_, Result<Option<SyncManifest>, String>> {
        Box::pin(async move {
            let url = format!("{}/api/sync/manifest", self.base_url);
            let resp = self
                .apply_auth(self.client.get(&url))
                .send()
                .await
                .map_err(|e| self.sanitize(format!("Notelet-Server マニフェスト取得エラー: {e}")))?;
            if matches!(
                resp.status(),
                StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
            ) {
                return Ok(None);
            }
            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(self.sanitize(format!(
                    "Notelet-Server マニフェスト取得エラー ({status}): {body}"
                )));
            }
            let manifest: SyncManifest = resp.json().await.map_err(|e| {
                self.sanitize(format!("Notelet-Server マニフェスト解析エラー: {e}"))
            })?;
            Ok(Some(manifest))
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

fn parse_push_response(v: &Value, sent_notes: &[RemoteNote]) -> PushBatchOutcome {
    let has_v2_fields = v.get("accepted").is_some()
        || v.get("conflicts").is_some()
        || v.get("failed").is_some();
    if !has_v2_fields {
        return PushBatchOutcome {
            pushed_ids: sent_notes.iter().map(|n| n.id.clone()).collect(),
            conflicts: Vec::new(),
            failed: Vec::new(),
        };
    }

    let pushed_ids = v
        .get("accepted")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let conflicts = v
        .get("conflicts")
        .and_then(|c| c.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let id = item.get("id")?.as_str()?.to_string();
                    let reason = item
                        .get("reason")
                        .and_then(|r| r.as_str())
                        .unwrap_or("conflict")
                        .to_string();
                    let server_note = match item.get("note") {
                        Some(n) if !n.is_null() => serde_json::from_value(n.clone())
                            .map_err(|err| {
                                eprintln!(
                                    "[notelet] tailscale failed to parse conflict server_note for id={id}: {err}"
                                );
                                err
                            })
                            .ok(),
                        _ => None,
                    };
                    Some(PushConflict {
                        id,
                        reason,
                        server_note,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let failed = v
        .get("failed")
        .and_then(|f| f.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let id = item.get("id")?.as_str()?.to_string();
                    let err = item
                        .get("error")
                        .and_then(|e| e.as_str())
                        .unwrap_or("同期に失敗しました")
                        .to_string();
                    Some((id, err))
                })
                .collect()
        })
        .unwrap_or_default();

    PushBatchOutcome {
        pushed_ids,
        conflicts,
        failed,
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

    fn make_remote_note(id: &str, updated_at: &str) -> RemoteNote {
        RemoteNote {
            id: id.to_string(),
            updated_at: updated_at.to_string(),
            deleted: false,
            device_id: "dev".to_string(),
            payload: json!({ "id": id, "title": id }),
        }
    }

    async fn spawn_mock_http_server(
        responses: Vec<(&'static str, String)>,
    ) -> (
        std::net::SocketAddr,
        std::sync::Arc<std::sync::Mutex<Vec<(String, String, String)>>>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let cap_clone = std::sync::Arc::clone(&captured);

        tokio::spawn(async move {
            for (status, body) in responses {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = stream.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let header_end = pos + 4;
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
                        let first_line = header_str.lines().next().unwrap_or("");
                        let mut parts = first_line.split_whitespace();
                        let method = parts.next().unwrap_or("").to_string();
                        let path = parts.next().unwrap_or("").to_string();
                        let req_body = String::from_utf8_lossy(
                            &buf[header_end..header_end + content_length.min(buf.len() - header_end)],
                        )
                        .to_string();
                        cap_clone.lock().unwrap().push((method, path, req_body));
                        let resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        break;
                    }
                }
            }
        });

        (addr, captured)
    }

    fn localhost_provider(addr: std::net::SocketAddr) -> TailscaleServerProvider {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        TailscaleServerProvider {
            client,
            base_url: format!("http://{addr}"),
            auth_token: String::new(),
        }
    }

    #[tokio::test]
    async fn push_notes_partial_parses_v3_and_falls_back_for_v2() {
        let v3_body = json!({
            "notes": [],
            "cursor": "seq:10",
            "accepted": ["n1"],
            "conflicts": [{
                "id": "n2",
                "reason": "empty_segments_overwrite",
                "note": {
                    "id": "n2",
                    "updated_at": "2026-12-16T00:00:05.000Z",
                    "deleted": false,
                    "device_id": "srv",
                    "payload": { "title": "Server", "segments": [{ "id": "s1", "start_ms": 0, "end_ms": 1, "speaker": "", "text": "ok" }] }
                }
            }],
            "failed": [{ "id": "n3", "error": "disk full" }],
            "protocol_version": 2
        })
        .to_string();
        let v2_body = json!({ "notes": [], "cursor": "2026-12-16T00:00:00Z" }).to_string();

        let (addr, _cap) = spawn_mock_http_server(vec![
            ("200 OK", v3_body),
            ("200 OK", v2_body),
        ])
        .await;
        let provider = localhost_provider(addr);
        let batch = vec![
            make_remote_note("n1", "2026-12-16T00:00:01.000Z"),
            make_remote_note("n2", "2026-12-16T00:00:02.000Z"),
            make_remote_note("n3", "2026-12-16T00:00:03.000Z"),
        ];

        let outcome = provider.push_notes_partial(&batch).await.unwrap();
        assert_eq!(outcome.pushed_ids, vec!["n1".to_string()]);
        assert_eq!(outcome.conflicts.len(), 1);
        assert_eq!(outcome.conflicts[0].id, "n2");
        assert_eq!(outcome.conflicts[0].reason, "empty_segments_overwrite");
        assert_eq!(
            outcome.conflicts[0].server_note.as_ref().unwrap().payload["title"],
            "Server"
        );
        assert_eq!(outcome.failed, vec![("n3".to_string(), "disk full".to_string())]);

        let fallback = provider.push_notes_partial(&batch).await.unwrap();
        assert_eq!(
            fallback.pushed_ids,
            vec!["n1".to_string(), "n2".to_string(), "n3".to_string()]
        );
        assert!(fallback.conflicts.is_empty());
        assert!(fallback.failed.is_empty());
    }

    #[tokio::test]
    async fn pull_notes_since_loops_has_more_and_stops_on_stalled_cursor() {
        let page1 = json!({
            "notes": [make_remote_note("p1", "2026-12-16T00:00:01.000Z")],
            "cursor": "seq:1",
            "has_more": true
        })
        .to_string();
        let page2 = json!({
            "notes": [make_remote_note("p2", "2026-12-16T00:00:02.000Z")],
            "cursor": "seq:2",
            "has_more": false
        })
        .to_string();
        let stalled1 = json!({
            "notes": [make_remote_note("p3", "2026-12-16T00:00:03.000Z")],
            "cursor": "seq:5",
            "has_more": true
        })
        .to_string();
        let stalled2 = json!({
            "notes": [],
            "cursor": "seq:5",
            "has_more": true
        })
        .to_string();

        let (addr, cap) = spawn_mock_http_server(vec![
            ("200 OK", page1),
            ("200 OK", page2),
            ("200 OK", stalled1),
            ("200 OK", stalled2),
        ])
        .await;
        let provider = localhost_provider(addr);

        let (notes, cursor) = provider.pull_notes_since(None).await.unwrap();
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].id, "p1");
        assert_eq!(notes[1].id, "p2");
        assert_eq!(cursor.as_deref(), Some("seq:2"));

        {
            let reqs = cap.lock().unwrap();
            let req1: Value = serde_json::from_str(&reqs[0].2).unwrap();
            let req2: Value = serde_json::from_str(&reqs[1].2).unwrap();
            assert_eq!(req1["limit"], 500);
            assert_eq!(req2["cursor"], "seq:1");
        }

        let (stalled_notes, stalled_cursor) = provider
            .pull_notes_since(Some("seq:2".to_string()))
            .await
            .unwrap();
        assert_eq!(stalled_notes.len(), 1);
        assert_eq!(stalled_cursor.as_deref(), Some("seq:5"));
    }

    #[tokio::test]
    async fn pull_manifest_returns_none_on_404_and_parses_v3_manifest() {
        let manifest_body = json!({
            "max_sync_seq": 42,
            "items": [{
                "id": "m1",
                "updated_at": "2026-12-16T00:00:01.000Z",
                "deleted": false,
                "sync_seq": 42,
                "seg_cnt": 12
            }]
        })
        .to_string();

        let (addr, _cap) = spawn_mock_http_server(vec![
            ("404 Not Found", r#"{"error":"not found"}"#.to_string()),
            ("405 Method Not Allowed", String::new()),
            ("200 OK", manifest_body),
        ])
        .await;
        let provider = localhost_provider(addr);

        assert_eq!(provider.pull_manifest().await.unwrap(), None);
        assert_eq!(provider.pull_manifest().await.unwrap(), None);
        let manifest = provider.pull_manifest().await.unwrap().unwrap();
        assert_eq!(manifest.max_sync_seq, 42);
        assert_eq!(manifest.items.len(), 1);
        assert_eq!(manifest.items[0].id, "m1");
        assert_eq!(manifest.items[0].seg_cnt, 12);
    }
}
