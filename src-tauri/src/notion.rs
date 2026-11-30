use crate::models::{
    AppSettings, Note, NotionSyncState, PopupChatMessage, PopupChatSession, TranscriptSegment,
};
use crate::secrets;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

const NOTION_VERSION: &str = "2022-06-28";
const DEFAULT_NOTION_API_BASE: &str = "https://api.notion.com/v1";
pub const RECORDING_STATUS_PROP: &str = "Notelet Recording";
pub const RECORDING_STALE_SECS: i64 = 180;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotionRecordingStatus {
    pub device_id: String,
    pub device_name: String,
    pub heartbeat_at: String,
}

#[derive(Debug, Clone, Default)]
pub struct FetchedNotionPage {
    pub title: String,
    pub summary: String,
    pub manual_notes: String,
    pub segments: Vec<TranscriptSegment>,
    pub chat_sessions: Vec<PopupChatSession>,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct PulledNotionNote {
    pub note: Note,
    pub space_name: String,
    pub blocks_loaded: bool,
    pub chat_sessions: Vec<PopupChatSession>,
    pub remote_recording: Option<NotionRecordingStatus>,
}

fn build_http_client(base_url: &str) -> reqwest::Client {
    if base_url.starts_with("http://127.0.0.1") || base_url.starts_with("http://localhost") {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    } else {
        reqwest::Client::new()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotionTarget {
    pub id: String,
    pub title: String,
    pub object_type: String, // "database" | "page"
    pub url: String,
}

pub fn is_connected() -> bool {
    secrets::has_secret("notion_access_token")
}

pub fn build_oauth_authorize_url(client_id: &str, redirect_uri: &str) -> String {
    format!(
        "https://api.notion.com/v1/oauth/authorize?client_id={}&response_type=code&owner=user&redirect_uri={}",
        urlencoding_simple(client_id),
        urlencoding_simple(redirect_uri)
    )
}

fn urlencoding_simple(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

pub async fn exchange_oauth_code(
    client_id: &str,
    client_secret: &str,
    code: &str,
    redirect_uri: &str,
) -> Result<String, String> {
    let auth = B64.encode(format!("{client_id}:{client_secret}"));
    let client = reqwest::Client::new();
    let resp = client
        .post("https://api.notion.com/v1/oauth/token")
        .header("Authorization", format!("Basic {auth}"))
        .header("Notion-Version", NOTION_VERSION)
        .json(&json!({
            "grant_type": "authorization_code",
            "code": code,
            "redirect_uri": redirect_uri
        }))
        .send()
        .await
        .map_err(|e| format!("Notion OAuth 通信エラー: {e}"))?;

    if !resp.status().is_success() {
        let s = resp.status();
        let b = resp.text().await.unwrap_or_default();
        return Err(format!("Notion OAuth トークン交換に失敗 ({s}): {b}"));
    }
    let v: Value = resp.json().await.map_err(|e| format!("応答解析失敗: {e}"))?;
    let token = v["access_token"]
        .as_str()
        .ok_or_else(|| "access_token が応答に含まれていません".to_string())?
        .to_string();
    secrets::set_secret("notion_access_token", &token)?;
    Ok(v["workspace_name"]
        .as_str()
        .unwrap_or("Notion ワークスペース")
        .to_string())
}

pub async fn search_targets(query: &str) -> Result<Vec<NotionTarget>, String> {
    let token = secrets::get_secret("notion_access_token")?
        .ok_or_else(|| "Notion が未接続です。設定からOAuth接続またはトークンを登録してください。".to_string())?;
    let client = reqwest::Client::new();
    let mut body = json!({ "page_size": 20 });
    if !query.trim().is_empty() {
        body["query"] = json!(query.trim());
    }
    let resp = client
        .post("https://api.notion.com/v1/search")
        .bearer_auth(token)
        .header("Notion-Version", NOTION_VERSION)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Notion 検索通信エラー: {e}"))?;

    if !resp.status().is_success() {
        let s = resp.status();
        let b = resp.text().await.unwrap_or_default();
        return Err(format!("Notion 検索に失敗 ({s}): {b}"));
    }
    let v: Value = resp.json().await.map_err(|e| format!("応答解析失敗: {e}"))?;
    let mut out = Vec::new();
    if let Some(results) = v["results"].as_array() {
        for item in results {
            let obj_type = item["object"].as_str().unwrap_or("page").to_string();
            let id = item["id"].as_str().unwrap_or("").to_string();
            let url = item["url"].as_str().unwrap_or("").to_string();
            let title = if obj_type == "database" {
                item["title"][0]["plain_text"]
                    .as_str()
                    .unwrap_or("無題のデータベース")
                    .to_string()
            } else {
                item["properties"]["title"]["title"][0]["plain_text"]
                    .as_str()
                    .or_else(|| item["properties"]["Name"]["title"][0]["plain_text"].as_str())
                    .unwrap_or("無題のページ")
                    .to_string()
            };
            if !id.is_empty() {
                out.push(NotionTarget {
                    id,
                    title,
                    object_type: obj_type,
                    url,
                });
            }
        }
    }
    Ok(out)
}

fn format_ms(ms: u64) -> String {
    let sec = ms / 1000;
    format!("{:02}:{:02}", sec / 60, sec % 60)
}

fn strip_html_to_text(raw: &str) -> String {
    let mut s = raw
        .replace("<br>", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("</p>", "\n")
        .replace("</div>", "\n")
        .replace("</h1>", "\n")
        .replace("</h2>", "\n")
        .replace("</h3>", "\n")
        .replace("</li>", "\n")
        .replace("<li>", "・")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        if ch == '<' {
            in_tag = true;
        } else if ch == '>' {
            in_tag = false;
        } else if !in_tag {
            out.push(ch);
        }
    }
    s.clear();
    out.trim().to_string()
}

fn split_text_chunks(text: &str, max_chars: usize) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut count = 0usize;
    for ch in trimmed.chars() {
        current.push(ch);
        count += 1;
        if count >= max_chars {
            chunks.push(current);
            current = String::new();
            count = 0;
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

fn push_paragraph_chunks(blocks: &mut Vec<Value>, text: &str) {
    for chunk in split_text_chunks(text, 1900) {
        blocks.push(json!({
            "object": "block",
            "type": "paragraph",
            "paragraph": { "rich_text": [{ "type": "text", "text": { "content": chunk } }] }
        }));
    }
}

pub async fn ensure_database_schema(database_id: &str) -> Result<(), String> {
    if database_id.trim().is_empty() {
        return Ok(());
    }
    let token = match secrets::get_secret("notion_access_token")? {
        Some(t) => t,
        None => return Ok(()),
    };
    let client = build_http_client(DEFAULT_NOTION_API_BASE);
    ensure_database_schema_with_base_url(&client, DEFAULT_NOTION_API_BASE, &token, database_id).await
}

async fn ensure_database_schema_with_base_url(
    client: &reqwest::Client,
    base_url: &str,
    token: &str,
    database_id: &str,
) -> Result<(), String> {
    if database_id.trim().is_empty() {
        return Ok(());
    }
    let db_url = format!("{base_url}/databases/{database_id}");
    let resp = client
        .get(&db_url)
        .bearer_auth(token)
        .header("Notion-Version", NOTION_VERSION)
        .send()
        .await
        .map_err(|e| format!("Notion DB 取得エラー: {e}"))?;
    if !resp.status().is_success() {
        return Ok(());
    }
    let db_json: Value = resp.json().await.map_err(|e| format!("Notion DB 解析エラー: {e}"))?;
    let props = db_json["properties"].as_object();
    let mut patch_props = serde_json::Map::new();

    let has_category = props.map(|p| p.contains_key("カテゴリ")).unwrap_or(false);
    let has_date = props.map(|p| p.contains_key("日付")).unwrap_or(false);
    let has_pages = props.map(|p| p.contains_key("ページ数")).unwrap_or(false);

    if !has_category {
        patch_props.insert("カテゴリ".to_string(), json!({ "select": {} }));
    }
    if !has_date {
        patch_props.insert("日付".to_string(), json!({ "date": {} }));
    }
    if !has_pages {
        patch_props.insert("ページ数".to_string(), json!({ "number": { "format": "number" } }));
    }
    let has_recording = props
        .map(|p| p.contains_key(RECORDING_STATUS_PROP))
        .unwrap_or(false);
    if !has_recording {
        patch_props.insert(RECORDING_STATUS_PROP.to_string(), json!({ "rich_text": {} }));
    }

    if !patch_props.is_empty() {
        let _ = client
            .patch(&db_url)
            .bearer_auth(token)
            .header("Notion-Version", NOTION_VERSION)
            .json(&json!({ "properties": patch_props }))
            .send()
            .await;
    }
    Ok(())
}

fn push_chat_message_blocks(blocks: &mut Vec<Value>, msg: &PopupChatMessage) {
    let role_label = if msg.role == "user" { "ユーザー" } else { "AI" };
    let ts = msg.created_at.trim();
    let prefix = if ts.is_empty() {
        format!("[{role_label}] ")
    } else {
        format!("[{role_label}] ({ts}) ")
    };
    let text = msg.text.trim();
    if text.is_empty() {
        return;
    }
    let prefix_chars = prefix.chars().count();
    let first_budget = 1900usize.saturating_sub(prefix_chars).max(200);
    let mut chars = text.chars();
    let first_part: String = chars.by_ref().take(first_budget).collect();
    blocks.push(json!({
        "object": "block",
        "type": "paragraph",
        "paragraph": { "rich_text": [{ "type": "text", "text": { "content": format!("{prefix}{first_part}") } }] }
    }));
    let rest: String = chars.collect();
    if !rest.is_empty() {
        push_paragraph_chunks(blocks, &rest);
    }
}

fn build_children_blocks(
    note: &Note,
    folder_name: &str,
    chat_sessions: &[PopupChatSession],
) -> Vec<Value> {
    let mut blocks = Vec::new();

    // 0. スペース情報
    let space_label = if folder_name.trim().is_empty() {
        "一般"
    } else {
        folder_name.trim()
    };
    blocks.push(json!({
        "object": "block",
        "type": "paragraph",
        "paragraph": { "rich_text": [{ "type": "text", "text": { "content": format!("スペース: {space_label}") } }] }
    }));

    // 1. 要約
    blocks.push(json!({
        "object": "block",
        "type": "heading_2",
        "heading_2": { "rich_text": [{ "type": "text", "text": { "content": "要約" } }] }
    }));
    if note.summary.trim().is_empty() {
        push_paragraph_chunks(&mut blocks, "（要約なし）");
    } else {
        push_paragraph_chunks(&mut blocks, &note.summary);
    }

    // 2. メモ
    blocks.push(json!({
        "object": "block",
        "type": "heading_2",
        "heading_2": { "rich_text": [{ "type": "text", "text": { "content": "メモ" } }] }
    }));
    let clean_memo = strip_html_to_text(&note.manual_notes);
    if clean_memo.is_empty() {
        push_paragraph_chunks(&mut blocks, "（メモなし）");
    } else {
        push_paragraph_chunks(&mut blocks, &clean_memo);
    }

    // 3. 文字起こし（全発話を2000文字未満単位で分割し無制限保持）
    blocks.push(json!({
        "object": "block",
        "type": "heading_2",
        "heading_2": { "rich_text": [{ "type": "text", "text": { "content": "文字起こし" } }] }
    }));
    if note.segments.is_empty() {
        push_paragraph_chunks(&mut blocks, "（文字起こしなし）");
    } else {
        for seg in &note.segments {
            let line = if seg.speaker.trim().is_empty() {
                format!("[{}] {}", format_ms(seg.start_ms), seg.text)
            } else {
                format!("[{}] {}: {}", format_ms(seg.start_ms), seg.speaker, seg.text)
            };
            push_paragraph_chunks(&mut blocks, &line);
        }
    }

    // 4. チャット履歴（ノートに紐づく AI チャットセッション）
    let mut non_empty_sessions: Vec<&PopupChatSession> = chat_sessions
        .iter()
        .filter(|s| !s.messages.is_empty())
        .collect();
    if !non_empty_sessions.is_empty() {
        non_empty_sessions.sort_by(|a, b| a.updated_at.cmp(&b.updated_at).then_with(|| a.id.cmp(&b.id)));
        blocks.push(json!({
            "object": "block",
            "type": "heading_2",
            "heading_2": { "rich_text": [{ "type": "text", "text": { "content": "チャット履歴" } }] }
        }));
        for session in non_empty_sessions {
            let heading_title = if session.title.trim().is_empty() {
                "チャット"
            } else {
                session.title.trim()
            };
            let title_truncated: String = heading_title.chars().take(1800).collect();
            blocks.push(json!({
                "object": "block",
                "type": "heading_3",
                "heading_3": { "rich_text": [{ "type": "text", "text": { "content": title_truncated } }] }
            }));
            blocks.push(json!({
                "object": "block",
                "type": "paragraph",
                "paragraph": {
                    "rich_text": [{
                        "type": "text",
                        "text": {
                            "content": format!("セッションID: {} | 更新: {}", session.id, session.updated_at)
                        }
                    }]
                }
            }));
            for msg in &session.messages {
                push_chat_message_blocks(&mut blocks, msg);
            }
        }
    }

    blocks
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for b in bytes {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Notion に実際に書き出される内容だけから作るフィンガープリント。
/// updated_at や同期状態が変わっても内容が同じなら再同期しないために使う。
pub(crate) fn note_sync_fingerprint(
    note: &Note,
    folder_name: &str,
    chat_sessions: &[PopupChatSession],
) -> String {
    let title = if note.title.trim().is_empty() {
        "無題のノート"
    } else {
        note.title.trim()
    };
    let folder = if folder_name.trim().is_empty() {
        "一般"
    } else {
        folder_name.trim()
    };

    let mut sessions: Vec<&PopupChatSession> = chat_sessions
        .iter()
        .filter(|s| !s.messages.is_empty())
        .collect();
    sessions.sort_by(|a, b| a.updated_at.cmp(&b.updated_at).then_with(|| a.id.cmp(&b.id)));
    let session_values: Vec<Value> = sessions
        .iter()
        .map(|s| {
            let title = if s.title.trim().is_empty() {
                "チャット"
            } else {
                s.title.trim()
            };
            let messages: Vec<Value> = s
                .messages
                .iter()
                .map(|m| {
                    json!({
                        "role": m.role,
                        "text": m.text.trim(),
                        "created_at": m.created_at.trim(),
                    })
                })
                .collect();
            json!({
                "id": s.id,
                "title": title,
                "updated_at": s.updated_at.trim(),
                "messages": messages,
            })
        })
        .collect();
    let segments: Vec<Value> = note
        .segments
        .iter()
        .map(|s| {
            json!({
                "start_ms": s.start_ms,
                "speaker": s.speaker.trim(),
                "text": s.text,
            })
        })
        .collect();

    let payload = json!({
        "title": title,
        "created_at": note.created_at,
        "folder": folder,
        "summary": note.summary,
        "manual_notes": strip_html_to_text(&note.manual_notes),
        "segments": segments,
        "chat_sessions": session_values,
    });
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    format!("{:016x}", fnv1a64(&bytes))
}

/// 前回成功時と同じ内容なら Notion への書き込みは不要。
pub(crate) fn note_content_matches_last_sync(
    note: &Note,
    folder_name: &str,
    chat_sessions: &[PopupChatSession],
) -> bool {
    if note.notion_sync.page_id.is_none() {
        return false;
    }
    let Some(ref saved) = note.notion_sync.last_synced_fingerprint else {
        return false;
    };
    saved == &note_sync_fingerprint(note, folder_name, chat_sessions)
}

async fn resolve_db_title_prop(
    client: &reqwest::Client,
    base_url: &str,
    token: &str,
    settings: &AppSettings,
) -> String {
    let mut resolved = settings.notion_mapping.title_prop.clone();
    if settings.notion_target_type != "database" {
        return resolved;
    }
    let db_url = format!("{base_url}/databases/{}", settings.notion_target_id);
    if let Ok(db_resp) = client
        .get(&db_url)
        .bearer_auth(token)
        .header("Notion-Version", NOTION_VERSION)
        .send()
        .await
    {
        if let Ok(db_json) = db_resp.json::<Value>().await {
            if let Some(props) = db_json["properties"].as_object() {
                for (prop_name, prop_val) in props {
                    if prop_val["type"].as_str() == Some("title") {
                        resolved = prop_name.clone();
                        break;
                    }
                }
            }
        }
    }
    resolved
}

async fn delete_all_child_blocks(
    client: &reqwest::Client,
    base_url: &str,
    token: &str,
    page_id: &str,
) -> Result<(), String> {
    let mut cursor: Option<String> = None;
    for _ in 0..20 {
        let blocks_url = if let Some(ref c) = cursor {
            format!("{base_url}/blocks/{page_id}/children?page_size=100&start_cursor={c}")
        } else {
            format!("{base_url}/blocks/{page_id}/children?page_size=100")
        };
        let list_resp = notion_send_with_retry(|| {
            client
                .get(&blocks_url)
                .bearer_auth(token)
                .header("Notion-Version", NOTION_VERSION)
        })
        .await?;
        if !list_resp.status().is_success() {
            let status = list_resp.status();
            let body = list_resp.text().await.unwrap_or_default();
            return Err(format!("Notion ブロック一覧取得エラー ({status}): {body}"));
        }
        let list_json: Value = list_resp
            .json()
            .await
            .map_err(|e| format!("Notion ブロック一覧の解析に失敗: {e}"))?;
        if let Some(results) = list_json["results"].as_array() {
            for b in results {
                if let Some(bid) = b["id"].as_str() {
                    let del_url = format!("{base_url}/blocks/{bid}");
                    let resp = notion_send_with_retry(|| {
                        client
                            .delete(&del_url)
                            .bearer_auth(token)
                            .header("Notion-Version", NOTION_VERSION)
                    })
                    .await?;
                    if !resp.status().is_success() && resp.status() != reqwest::StatusCode::NOT_FOUND
                    {
                        let status = resp.status();
                        let body = resp.text().await.unwrap_or_default();
                        return Err(format!("Notion ブロック削除エラー ({status}): {body}"));
                    }
                }
            }
        }
        if list_json["has_more"].as_bool() == Some(true) {
            cursor = list_json["next_cursor"].as_str().map(|s| s.to_string());
            if cursor.is_none() {
                break;
            }
        } else {
            break;
        }
    }
    Ok(())
}

pub async fn save_note_to_notion(
    note: &Note,
    folder_name: &str,
    chat_sessions: &[PopupChatSession],
    settings: &AppSettings,
) -> Result<(String, String, String), String> {
    let token = secrets::get_secret("notion_access_token")?
        .ok_or_else(|| "Notion が未接続です。設定＞Notion連携から接続してください。".to_string())?;
    save_note_to_notion_with_base_url(
        DEFAULT_NOTION_API_BASE,
        &token,
        note,
        folder_name,
        chat_sessions,
        settings,
    )
    .await
}

pub(crate) async fn save_note_to_notion_with_base_url(
    base_url: &str,
    token: &str,
    note: &Note,
    folder_name: &str,
    chat_sessions: &[PopupChatSession],
    settings: &AppSettings,
) -> Result<(String, String, String), String> {
    if settings.notion_target_id.trim().is_empty() {
        return Err("Notion の保存先ページまたはデータベースが未選択です。".to_string());
    }

    let client = build_http_client(base_url);
    let title_text = if note.title.trim().is_empty() {
        "無題のノート"
    } else {
        note.title.trim()
    };
    let title_prop_name = resolve_db_title_prop(&client, base_url, token, settings).await;

    // 既に notion_page_id がある場合は重複作成を防ぎ、既存ページのタイトルと全セクション（要約・メモ・文字起こし・チャット履歴）を更新する
    if let Some(ref existing_page_id) = note.notion_sync.page_id {
        let page_url = format!("{base_url}/pages/{existing_page_id}");
        let resp = notion_send_mutation_with_retry(|| {
            client
                .patch(&page_url)
                .bearer_auth(token)
                .header("Notion-Version", NOTION_VERSION)
                .json(&json!({
                    "properties": {
                        &title_prop_name: {
                            "title": [{ "text": { "content": title_text } }]
                        }
                    }
                }))
        })
        .await
        .map_err(|e| format!("Notion 更新通信エラー（ローカルに保持済み・再試行可能）: {e}"))?;

        // 更新に失敗したときに新規ページ作成へフォールバックすると、
        // 同じノートのページが Notion 側に増えてしまう。必ずエラーとして返し、
        // バックオフ付きで既存ページへの更新を再試行する。
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(format!("Notion 更新エラー ({status}): {body}"));
        }
        let v: Value = resp.json().await.map_err(|e| format!("応答解析失敗: {e}"))?;
        let url = v["url"].as_str().unwrap_or("").to_string();

        delete_all_child_blocks(&client, base_url, token, existing_page_id).await?;

        let all_blocks = build_children_blocks(note, folder_name, chat_sessions);
        let total_pages = write_blocks_with_portal(
            &client,
            base_url,
            token,
            existing_page_id,
            title_text,
            note,
            folder_name,
            &all_blocks,
        )
        .await?;
        if settings.notion_target_type == "database" {
            let _ = ensure_database_schema_with_base_url(
                &client,
                base_url,
                token,
                &settings.notion_target_id,
            )
            .await;
            let space_label = if folder_name.trim().is_empty() { "一般" } else { folder_name.trim() };
            let mut patch_props = json!({
                &title_prop_name: { "title": [{ "text": { "content": title_text } }] },
                "カテゴリ": { "select": { "name": space_label } },
                "ページ数": { "number": total_pages }
            });
            if !note.created_at.is_empty() {
                patch_props["日付"] = json!({ "date": { "start": note.created_at } });
            }
            let _ = notion_send_mutation_with_retry(|| {
                client
                    .patch(format!("{base_url}/pages/{existing_page_id}"))
                    .bearer_auth(token)
                    .header("Notion-Version", NOTION_VERSION)
                    .json(&json!({ "properties": patch_props }))
            })
            .await;
        }

        return Ok((existing_page_id.clone(), url, Utc::now().to_rfc3339()));
    }

    if settings.notion_target_type == "database" {
        let _ = ensure_database_schema_with_base_url(
            &client,
            base_url,
            token,
            &settings.notion_target_id,
        )
        .await;
    }

    let parent = if settings.notion_target_type == "database" {
        json!({ "database_id": settings.notion_target_id })
    } else {
        json!({ "page_id": settings.notion_target_id })
    };

    let all_blocks = build_children_blocks(note, folder_name, chat_sessions);
    let total_pages = if all_blocks.len() <= 100 {
        1usize
    } else {
        all_blocks.chunks(95).count()
    };
    let space_label = if folder_name.trim().is_empty() { "一般" } else { folder_name.trim() };

    let mut properties = json!({
        &title_prop_name: {
            "title": [{ "text": { "content": title_text } }]
        }
    });

    if settings.notion_target_type == "database" {
        properties["カテゴリ"] = json!({ "select": { "name": space_label } });
        properties["ページ数"] = json!({ "number": total_pages });
        if !note.created_at.is_empty() {
            properties["日付"] = json!({ "date": { "start": note.created_at } });
        }
        if !settings.notion_mapping.summary_prop.is_empty() && !note.summary.is_empty() {
            properties[&settings.notion_mapping.summary_prop] = json!({
                "rich_text": [{ "text": { "content": note.summary.chars().take(1900).collect::<String>() } }]
            });
        }
        if !settings.notion_mapping.date_prop.is_empty() && !note.created_at.is_empty() {
            properties[&settings.notion_mapping.date_prop] = json!({
                "date": { "start": note.created_at }
            });
        }
    }

    // Create parent/portal page first (with empty children if >100 so we can build portal + child pages cleanly)
    let initial_children: Vec<Value> = if total_pages == 1 {
        all_blocks.clone()
    } else {
        Vec::new()
    };
    let payload = json!({
        "parent": parent,
        "properties": properties,
        "children": initial_children
    });

    let pages_url = format!("{base_url}/pages");
    let mut resp = notion_send_mutation_with_retry(|| {
        client
            .post(&pages_url)
            .bearer_auth(token)
            .header("Notion-Version", NOTION_VERSION)
            .json(&payload)
    })
    .await
    .map_err(|e| format!("Notion 保存通信エラー（ノートはローカルに安全に保持されています）: {e}"))?;

    // DB側のプロパティ名が一致しない(400)場合は、DBスキーマから実際のtitleプロパティ名を取得して再試行
    if resp.status() == reqwest::StatusCode::BAD_REQUEST && settings.notion_target_type == "database" {
        let resolved_title_prop = resolve_db_title_prop(&client, base_url, token, settings).await;
        let mut fallback_props = json!({
            resolved_title_prop: {
                "title": [{ "text": { "content": title_text } }]
            },
            "カテゴリ": { "select": { "name": space_label } },
            "ページ数": { "number": total_pages }
        });
        if !note.created_at.is_empty() {
            fallback_props["日付"] = json!({ "date": { "start": note.created_at } });
        }
        let fallback_payload = json!({
            "parent": parent,
            "properties": fallback_props,
            "children": initial_children
        });
        resp = notion_send_mutation_with_retry(|| {
            client
                .post(&pages_url)
                .bearer_auth(token)
                .header("Notion-Version", NOTION_VERSION)
                .json(&fallback_payload)
        })
        .await
        .map_err(|e| format!("Notion 保存通信エラー: {e}"))?;
    }

    if !resp.status().is_success() {
        let s = resp.status();
        let b = resp.text().await.unwrap_or_default();
        return Err(format!("Notion 保存エラー ({s}): {b}"));
    }

    let v: Value = resp.json().await.map_err(|e| format!("応答解析失敗: {e}"))?;
    let page_id = v["id"].as_str().unwrap_or("").to_string();
    let url = v["url"].as_str().unwrap_or("").to_string();

    if total_pages > 1 && !page_id.is_empty() {
        let _ = write_blocks_with_portal(
            &client,
            base_url,
            token,
            &page_id,
            title_text,
            note,
            folder_name,
            &all_blocks,
        )
        .await?;
    }

    Ok((page_id, url, Utc::now().to_rfc3339()))
}

async fn append_blocks_chunked(
    client: &reqwest::Client,
    base_url: &str,
    token: &str,
    page_id: &str,
    blocks: &[Value],
) -> Result<(), String> {
    let url = format!("{base_url}/blocks/{page_id}/children");
    for chunk in blocks.chunks(100) {
        let resp = notion_send_mutation_with_retry(|| {
            client
                .patch(&url)
                .bearer_auth(token)
                .header("Notion-Version", NOTION_VERSION)
                .json(&json!({ "children": chunk }))
        })
        .await?;
        if !resp.status().is_success() {
            let s = resp.status();
            let b = resp.text().await.unwrap_or_default();
            return Err(format!("Notion ブロック追記エラー ({s}): {b}"));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn write_blocks_with_portal(
    client: &reqwest::Client,
    base_url: &str,
    token: &str,
    portal_page_id: &str,
    title: &str,
    note: &Note,
    folder_name: &str,
    all_blocks: &[Value],
) -> Result<usize, String> {
    if all_blocks.len() <= 100 {
        append_blocks_chunked(client, base_url, token, portal_page_id, all_blocks).await?;
        return Ok(1);
    }

    let parts: Vec<&[Value]> = all_blocks.chunks(95).collect();
    let total_pages = parts.len();
    let space_label = if folder_name.trim().is_empty() { "一般" } else { folder_name.trim() };

    let mut portal_blocks = vec![
        json!({
            "object": "block",
            "type": "callout",
            "callout": {
                "icon": { "type": "emoji", "emoji": "📑" },
                "rich_text": [{
                    "type": "text",
                    "text": {
                        "content": format!(
                            "このノートは長文のため全 {total_pages} ページに分割保存されています（カテゴリ: {space_label}）。下の各パートから詳細を開けます。"
                        )
                    }
                }]
            }
        }),
        json!({
            "object": "block",
            "type": "heading_2",
            "heading_2": { "rich_text": [{ "type": "text", "text": { "content": "要約プレビュー" } }] }
        }),
    ];
    if note.summary.trim().is_empty() {
        push_paragraph_chunks(&mut portal_blocks, "（要約なし）");
    } else {
        push_paragraph_chunks(&mut portal_blocks, &note.summary.chars().take(1800).collect::<String>());
    }
    portal_blocks.push(json!({
        "object": "block",
        "type": "heading_2",
        "heading_2": { "rich_text": [{ "type": "text", "text": { "content": "分割ページ一覧" } }] }
    }));

    append_blocks_chunked(client, base_url, token, portal_page_id, &portal_blocks).await?;

    let pages_url = format!("{base_url}/pages");
    for (idx, part_blocks) in parts.iter().enumerate() {
        let part_title = format!("Part {}/{total_pages} — {title}", idx + 1);
        let child_payload = json!({
            "parent": { "page_id": portal_page_id },
            "properties": {
                "title": {
                    "title": [{ "type": "text", "text": { "content": part_title } }]
                }
            },
            "children": part_blocks
        });
        let _ = notion_send_mutation_with_retry(|| {
            client
                .post(&pages_url)
                .bearer_auth(token)
                .header("Notion-Version", NOTION_VERSION)
                .json(&child_payload)
        })
        .await;
    }

    Ok(total_pages)
}

fn extract_rich_text(arr: Option<&Vec<Value>>) -> String {
    let Some(items) = arr else {
        return String::new();
    };
    items
        .iter()
        .filter_map(|x| x["plain_text"].as_str())
        .collect::<Vec<_>>()
        .join("")
}

async fn notion_send_with_retry<F>(build_req: F) -> Result<reqwest::Response, String>
where
    F: Fn() -> reqwest::RequestBuilder,
{
    let mut attempt = 0u32;
    loop {
        let resp_res = build_req().send().await;
        match resp_res {
            Ok(resp) => {
                let status = resp.status();
                if (status.as_u16() == 429 || status.is_server_error()) && attempt < 3 {
                    let retry_after_secs = resp
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.trim().parse::<u64>().ok())
                        .unwrap_or(1 + attempt as u64);
                    tokio::time::sleep(std::time::Duration::from_millis(
                        (retry_after_secs * 1000).min(8000),
                    ))
                    .await;
                    attempt += 1;
                    continue;
                }
                return Ok(resp);
            }
            Err(e) => {
                if attempt < 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(600 * (attempt as u64 + 1))).await;
                    attempt += 1;
                    continue;
                }
                return Err(format!("Notion 通信エラー: {e}"));
            }
        }
    }
}

async fn notion_send_mutation_with_retry<F>(build_req: F) -> Result<reqwest::Response, String>
where
    F: Fn() -> reqwest::RequestBuilder,
{
    // 429 はリクエストが処理されていないため、書き込み系でも安全に再試行できる。
    // 5xx / 通信エラーは二重書き込みの可能性があるので再試行しない。
    let mut attempt = 0u32;
    loop {
        let resp = build_req()
            .send()
            .await
            .map_err(|e| format!("Notion 通信エラー: {e}"))?;
        if resp.status().as_u16() == 429 && attempt < 3 {
            let retry_after_secs = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(1 + attempt as u64);
            tokio::time::sleep(std::time::Duration::from_millis(
                (retry_after_secs * 1000).min(8000),
            ))
            .await;
            attempt += 1;
            continue;
        }
        return Ok(resp);
    }
}

struct ParsedBlocksState {
    section: &'static str,
    space_name: String,
    summary: String,
    manual_notes: String,
    segments: Vec<TranscriptSegment>,
    chat_sessions: Vec<PopupChatSession>,
    child_page_ids: Vec<String>,
}

impl Default for ParsedBlocksState {
    fn default() -> Self {
        Self {
            section: "",
            space_name: "一般".to_string(),
            summary: String::new(),
            manual_notes: String::new(),
            segments: Vec::new(),
            chat_sessions: Vec::new(),
            child_page_ids: Vec::new(),
        }
    }
}

fn parse_chat_message_line(trimmed: &str) -> Option<(&'static str, String, String)> {
    let (role, rest) = if let Some(r) = trimmed.strip_prefix("[ユーザー]") {
        ("user", r.trim_start())
    } else {
        let r = trimmed.strip_prefix("[AI]")?;
        ("assistant", r.trim_start())
    };
    if let Some(after_open) = rest.strip_prefix('(') {
        if let Some(close_idx) = after_open.find(')') {
            let ts = after_open[..close_idx].trim().to_string();
            let text = after_open[close_idx + 1..].trim_start().to_string();
            return Some((role, ts, text));
        }
    }
    Some((role, String::new(), rest.to_string()))
}

fn parse_blocks_into_note_parts(blocks: &[Value], state: &mut ParsedBlocksState, collect_children: bool) {
    for b in blocks {
        let btype = b["type"].as_str().unwrap_or("");
        if btype == "child_page" {
            if collect_children {
                if let Some(cid) = b["id"].as_str() {
                    if !cid.is_empty() {
                        state.child_page_ids.push(cid.to_string());
                    }
                }
            }
            continue;
        }
        if btype == "heading_2" {
            let h = extract_rich_text(b["heading_2"]["rich_text"].as_array());
            if h.contains("要約") {
                state.section = "summary";
            } else if h.contains("メモ") {
                state.section = "memo";
            } else if h.contains("文字起こし") {
                state.section = "transcript";
            } else if h.contains("チャット") {
                state.section = "chat";
            }
            continue;
        }
        if btype == "heading_3" && state.section == "chat" {
            let h = extract_rich_text(b["heading_3"]["rich_text"].as_array());
            let title = if h.trim().is_empty() {
                "チャット".to_string()
            } else {
                h.trim().to_string()
            };
            state.chat_sessions.push(PopupChatSession {
                id: format!("notion-chat-{}", state.chat_sessions.len() + 1),
                scope_key: String::new(),
                title,
                updated_at: String::new(),
                messages: Vec::new(),
            });
            continue;
        }
        if btype == "paragraph" {
            let text = extract_rich_text(b["paragraph"]["rich_text"].as_array());
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(sp) = trimmed.strip_prefix("スペース:") {
                let sp_trim = sp.trim();
                if !sp_trim.is_empty() {
                    state.space_name = sp_trim.to_string();
                }
                continue;
            }
            match state.section {
                "summary" if trimmed != "（要約なし）" => {
                    if !state.summary.is_empty() {
                        state.summary.push('\n');
                    }
                    state.summary.push_str(trimmed);
                }
                "memo" if trimmed != "（メモなし）" && trimmed != "（手入力メモなし）" => {
                    if !state.manual_notes.is_empty() {
                        state.manual_notes.push_str("<br>");
                    }
                    state.manual_notes.push_str(trimmed);
                }
                "transcript" if trimmed != "（文字起こしなし）" => {
                    let body = if let Some(rest) = trimmed.strip_prefix('[') {
                        if let Some(pos) = rest.find(']') {
                            rest[pos + 1..].trim()
                        } else {
                            trimmed
                        }
                    } else {
                        trimmed
                    };
                    if !body.is_empty() {
                        state.segments.push(TranscriptSegment {
                            id: Uuid::new_v4().to_string(),
                            start_ms: (state.segments.len() as u64) * 5000,
                            end_ms: ((state.segments.len() as u64) + 1) * 5000,
                            speaker: String::new(),
                            text: body.to_string(),
                        });
                    }
                }
                "chat" if trimmed != "（チャット履歴なし）" => {
                    if let Some(meta) = trimmed.strip_prefix("セッションID:") {
                        if state.chat_sessions.is_empty() {
                            state.chat_sessions.push(PopupChatSession {
                                id: Uuid::new_v4().to_string(),
                                scope_key: String::new(),
                                title: "チャット".to_string(),
                                updated_at: String::new(),
                                messages: Vec::new(),
                            });
                        }
                        if let Some(current) = state.chat_sessions.last_mut() {
                            if let Some((id_part, upd_part)) = meta.split_once("| 更新:") {
                                let id_trimmed = id_part.trim();
                                if !id_trimmed.is_empty() {
                                    current.id = id_trimmed.to_string();
                                }
                                let upd_trimmed = upd_part.trim();
                                if !upd_trimmed.is_empty() {
                                    current.updated_at = upd_trimmed.to_string();
                                }
                            } else {
                                let id_trimmed = meta.trim();
                                if !id_trimmed.is_empty() {
                                    current.id = id_trimmed.to_string();
                                }
                            }
                        }
                        continue;
                    }
                    if let Some((role, ts, msg_text)) = parse_chat_message_line(trimmed) {
                        if state.chat_sessions.is_empty() {
                            state.chat_sessions.push(PopupChatSession {
                                id: format!("notion-chat-{}", state.chat_sessions.len() + 1),
                                scope_key: String::new(),
                                title: msg_text.chars().take(28).collect(),
                                updated_at: ts.clone(),
                                messages: Vec::new(),
                            });
                        }
                        if let Some(current) = state.chat_sessions.last_mut() {
                            let created_at = if !ts.is_empty() {
                                ts
                            } else if !current.updated_at.is_empty() {
                                current.updated_at.clone()
                            } else {
                                Utc::now().to_rfc3339()
                            };
                            if current.updated_at.is_empty() {
                                current.updated_at = created_at.clone();
                            }
                            current.messages.push(PopupChatMessage {
                                role: role.to_string(),
                                text: msg_text,
                                citations: Vec::new(),
                                actions: Vec::new(),
                                thinking: None,
                                created_at,
                            });
                        }
                    } else if let Some(current) = state.chat_sessions.last_mut() {
                        if let Some(last_msg) = current.messages.last_mut() {
                            if !last_msg.text.is_empty() {
                                last_msg.text.push('\n');
                            }
                            last_msg.text.push_str(trimmed);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

async fn fetch_block_children_all(
    client: &reqwest::Client,
    base_url: &str,
    token: &str,
    block_id: &str,
) -> Vec<Value> {
    let mut all = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..20 {
        let blocks_url = if let Some(ref c) = cursor {
            format!("{base_url}/blocks/{block_id}/children?page_size=100&start_cursor={c}")
        } else {
            format!("{base_url}/blocks/{block_id}/children?page_size=100")
        };
        let Ok(b_resp) = notion_send_with_retry(|| {
            client
                .get(&blocks_url)
                .bearer_auth(token)
                .header("Notion-Version", NOTION_VERSION)
        })
        .await
        else {
            break;
        };
        let Ok(b_json) = b_resp.json::<Value>().await else {
            break;
        };
        if let Some(blocks) = b_json["results"].as_array() {
            all.extend(blocks.iter().cloned());
        }
        if b_json["has_more"].as_bool() == Some(true) {
            cursor = b_json["next_cursor"].as_str().map(|s| s.to_string());
            if cursor.is_none() {
                break;
            }
        } else {
            break;
        }
    }
    all
}

async fn fetch_page_blocks_parsed(
    client: &reqwest::Client,
    base_url: &str,
    token: &str,
    page_id: &str,
) -> ParsedBlocksState {
    let mut state = ParsedBlocksState::default();
    let root_blocks = fetch_block_children_all(client, base_url, token, page_id).await;
    parse_blocks_into_note_parts(&root_blocks, &mut state, true);

    // If this page is a portal with Part X/Y child pages, fetch their blocks too
    let child_ids = std::mem::take(&mut state.child_page_ids);
    for cid in child_ids {
        let child_blocks = fetch_block_children_all(client, base_url, token, &cid).await;
        parse_blocks_into_note_parts(&child_blocks, &mut state, false);
    }

    state.chat_sessions.retain(|s| !s.messages.is_empty());
    state
}

pub async fn fetch_notion_page_for_viewer(page_id: &str) -> Result<FetchedNotionPage, String> {
    let token = secrets::get_secret("notion_access_token")?
        .ok_or_else(|| "Notion が未接続です。".to_string())?;
    fetch_notion_page_for_viewer_with_base_url(DEFAULT_NOTION_API_BASE, &token, page_id).await
}

pub(crate) async fn fetch_notion_page_for_viewer_with_base_url(
    base_url: &str,
    token: &str,
    page_id: &str,
) -> Result<FetchedNotionPage, String> {
    let client = build_http_client(base_url);
    let page_url = format!("{base_url}/pages/{page_id}");
    let resp = notion_send_with_retry(|| {
        client
            .get(&page_url)
            .bearer_auth(token)
            .header("Notion-Version", NOTION_VERSION)
    })
    .await?;
    if !resp.status().is_success() {
        let s = resp.status();
        let b = resp.text().await.unwrap_or_default();
        return Err(format!("Notion ページ取得エラー ({s}): {b}"));
    }
    let page: Value = resp.json().await.map_err(|e| format!("応答解析失敗: {e}"))?;
    let updated_at = page["last_edited_time"]
        .as_str()
        .unwrap_or(&Utc::now().to_rfc3339())
        .to_string();
    let mut title = String::new();
    if let Some(props) = page["properties"].as_object() {
        for (_k, pv) in props {
            if pv["type"].as_str() == Some("title") {
                title = extract_rich_text(pv["title"].as_array());
                break;
            }
        }
    }
    if title.trim().is_empty() {
        title = "無題のノート".to_string();
    }
    let parsed = fetch_page_blocks_parsed(&client, base_url, token, page_id).await;
    Ok(FetchedNotionPage {
        title,
        summary: parsed.summary,
        manual_notes: parsed.manual_notes,
        segments: parsed.segments,
        chat_sessions: parsed.chat_sessions,
        updated_at,
    })
}

fn parse_rfc3339_millis(value: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(value)
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(0)
}

fn extract_rich_text_payload(arr: Option<&Vec<Value>>) -> String {
    let text = extract_rich_text(arr);
    if !text.is_empty() {
        return text;
    }
    let Some(items) = arr else {
        return String::new();
    };
    items
        .iter()
        .filter_map(|x| x["text"]["content"].as_str())
        .collect::<Vec<_>>()
        .join("")
}

pub fn parse_recording_status_from_properties(
    props: Option<&serde_json::Map<String, Value>>,
) -> Option<NotionRecordingStatus> {
    let props = props?;
    let pv = props.get(RECORDING_STATUS_PROP)?;
    let text = extract_rich_text_payload(pv["rich_text"].as_array());
    if text.trim().is_empty() {
        return None;
    }
    serde_json::from_str(text.trim()).ok()
}

pub fn recording_heartbeat_only_edit(
    reference_ts: &str,
    remote_updated: &str,
    recording: &NotionRecordingStatus,
) -> bool {
    let ref_ms = parse_rfc3339_millis(reference_ts);
    let remote_ms = parse_rfc3339_millis(remote_updated);
    let hb_ms = parse_rfc3339_millis(&recording.heartbeat_at);
    if ref_ms <= 0 || remote_ms <= ref_ms || hb_ms <= 0 {
        return false;
    }
    remote_ms >= hb_ms.saturating_sub(5_000) && remote_ms <= hb_ms.saturating_add(120_000)
}

pub fn recording_status_visible_to_peer(
    status: &NotionRecordingStatus,
    local_device_id: &str,
    now: chrono::DateTime<Utc>,
) -> bool {
    if status.device_id == local_device_id {
        return false;
    }
    let Ok(hb) = chrono::DateTime::parse_from_rfc3339(&status.heartbeat_at) else {
        return false;
    };
    let age = now.signed_duration_since(hb.with_timezone(&Utc));
    age.num_seconds() >= 0 && age.num_seconds() <= RECORDING_STALE_SECS
}

fn recording_status_to_property_value(status: Option<&NotionRecordingStatus>) -> Value {
    match status {
        None => json!({
            "rich_text": []
        }),
        Some(s) => {
            let payload = serde_json::to_string(s).unwrap_or_default();
            json!({
                "rich_text": [{
                    "type": "text",
                    "text": { "content": payload }
                }]
            })
        }
    }
}

pub async fn patch_notion_recording_status(
    page_id: &str,
    status: Option<&NotionRecordingStatus>,
) -> Result<(), String> {
    let token = secrets::get_secret("notion_access_token")?
        .ok_or_else(|| "Notion が未接続です。".to_string())?;
    patch_notion_recording_status_with_base_url(DEFAULT_NOTION_API_BASE, &token, page_id, status).await
}

pub(crate) async fn patch_notion_recording_status_with_base_url(
    base_url: &str,
    token: &str,
    page_id: &str,
    status: Option<&NotionRecordingStatus>,
) -> Result<(), String> {
    if page_id.trim().is_empty() {
        return Ok(());
    }
    let client = build_http_client(base_url);
    let url = format!("{base_url}/pages/{page_id}");
    let body = json!({
        "properties": {
            RECORDING_STATUS_PROP: recording_status_to_property_value(status)
        }
    });
    let resp = notion_send_mutation_with_retry(|| {
        client
            .patch(&url)
            .bearer_auth(token)
            .header("Notion-Version", NOTION_VERSION)
            .json(&body)
    })
    .await?;
    if !resp.status().is_success() {
        let s = resp.status();
        let b = resp.text().await.unwrap_or_default();
        return Err(format!("Notion 録音状態更新エラー ({s}): {b}"));
    }
    Ok(())
}

pub async fn pull_notes_from_notion(
    settings: &AppSettings,
    known_timestamps: &std::collections::HashMap<String, String>,
    known_fingerprints: &std::collections::HashMap<String, String>,
) -> Result<Vec<PulledNotionNote>, String> {
    let token = secrets::get_secret("notion_access_token")?
        .ok_or_else(|| "Notion が未接続です。".to_string())?;
    pull_notes_from_notion_with_base_url(
        DEFAULT_NOTION_API_BASE,
        &token,
        settings,
        known_timestamps,
        known_fingerprints,
    )
    .await
}

pub(crate) async fn pull_notes_from_notion_with_base_url(
    base_url: &str,
    token: &str,
    settings: &AppSettings,
    known_timestamps: &std::collections::HashMap<String, String>,
    known_fingerprints: &std::collections::HashMap<String, String>,
) -> Result<Vec<PulledNotionNote>, String> {
    if settings.notion_target_id.trim().is_empty() || settings.notion_target_type != "database" {
        return Ok(Vec::new());
    }

    let client = build_http_client(base_url);
    let query_url = format!("{base_url}/databases/{}/query", settings.notion_target_id);

    let mut all_pages: Vec<Value> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..10 {
        let body = if let Some(ref c) = cursor {
            json!({ "page_size": 100, "start_cursor": c })
        } else {
            json!({ "page_size": 100 })
        };
        let resp = notion_send_with_retry(|| {
            client
                .post(&query_url)
                .bearer_auth(token)
                .header("Notion-Version", NOTION_VERSION)
                .json(&body)
        })
        .await?;

        if !resp.status().is_success() {
            let s = resp.status();
            let b = resp.text().await.unwrap_or_default();
            return Err(format!("Notion データベース取得エラー ({s}): {b}"));
        }

        let v: Value = resp.json().await.map_err(|e| format!("応答解析失敗: {e}"))?;
        if let Some(pages) = v["results"].as_array() {
            all_pages.extend(pages.iter().cloned());
        }
        if v["has_more"].as_bool() == Some(true) {
            cursor = v["next_cursor"].as_str().map(|s| s.to_string());
            if cursor.is_none() {
                break;
            }
        } else {
            break;
        }
    }

    let mut out = Vec::new();
    for page in all_pages {
        let page_id = page["id"].as_str().unwrap_or("").to_string();
        if page_id.is_empty() {
            continue;
        }
        let page_url = page["url"].as_str().unwrap_or("").to_string();
        let created_at = page["created_time"]
            .as_str()
            .unwrap_or(&Utc::now().to_rfc3339())
            .to_string();
        let updated_at = page["last_edited_time"]
            .as_str()
            .unwrap_or(&created_at)
            .to_string();

        let mut title = String::new();
        if let Some(props) = page["properties"].as_object() {
            for (_k, pv) in props {
                if pv["type"].as_str() == Some("title") {
                    title = extract_rich_text(pv["title"].as_array());
                    break;
                }
            }
        }
        if title.trim().is_empty() {
            title = "無題のノート".to_string();
        }

        let props_map = page["properties"].as_object();
        let remote_recording = parse_recording_status_from_properties(props_map);

        // Skip block fetch if local copy is already up-to-date or newer
        let remote_ms = parse_rfc3339_millis(&updated_at);
        let reference_ts = known_timestamps
            .get(&page_id)
            .map(|s| s.as_str())
            .unwrap_or("");
        let ref_ms = parse_rfc3339_millis(reference_ts);
        let unchanged = if reference_ts == updated_at {
            true
        } else if ref_ms > 0 && remote_ms <= ref_ms {
            true
        } else if let Some(ref rec) = remote_recording {
            known_fingerprints.contains_key(&page_id) && recording_heartbeat_only_edit(reference_ts, &updated_at, rec)
        } else {
            known_timestamps
                .get(&page_id)
                .map(|local_ts| {
                    if local_ts == &updated_at {
                        return true;
                    }
                    let local_ms = parse_rfc3339_millis(local_ts);
                    local_ms > 0 && local_ms >= remote_ms
                })
                .unwrap_or(false)
        };

        let (parsed, blocks_loaded) = if unchanged {
            (ParsedBlocksState::default(), false)
        } else {
            (
                fetch_page_blocks_parsed(&client, base_url, token, &page_id).await,
                true,
            )
        };

        let mut note = Note {
            id: Uuid::new_v4().to_string(),
            title,
            created_at,
            updated_at: updated_at.clone(),
            duration_sec: (parsed.segments.len() as u64) * 5,
            folder_id: "personal".to_string(),
            tags: Vec::new(),
            participants: Vec::new(),
            manual_notes: parsed.manual_notes,
            segments: parsed.segments,
            summary: parsed.summary,
            decisions: Vec::new(),
            action_items: Vec::new(),
            follow_up_draft: String::new(),
            asr_model_id: settings.active_asr_model_id.clone(),
            asr_provider_label: format!("{:?}", settings.active_asr_provider),
            language: settings.language.clone(),
            diarization_supported: false,
            notion_sync: NotionSyncState {
                page_id: Some(page_id),
                page_url: Some(page_url),
                database_id: Some(settings.notion_target_id.clone()),
                last_synced_at: Some(updated_at),
                status: "synced".to_string(),
                last_error: None,
                last_synced_fingerprint: None,
                retry_count: 0,
                next_retry_at: None,
            },
            audio_path: None,
            audio_encrypted: false,
            storage_mode: "notion_only".to_string(),
            pinned: false,
            summary_history: Vec::new(),
            notion_remote_recording: None,
        };
        let fingerprint = note_sync_fingerprint(&note, &parsed.space_name, &parsed.chat_sessions);
        note.notion_sync.last_synced_fingerprint = Some(fingerprint);
        out.push(PulledNotionNote {
            note,
            space_name: parsed.space_name,
            blocks_loaded,
            chat_sessions: parsed.chat_sessions,
            remote_recording,
        });
    }

    Ok(out)
}

pub async fn archive_notion_page(page_id: &str) -> Result<(), String> {
    let token = match secrets::get_secret("notion_access_token")? {
        Some(t) if !t.trim().is_empty() => t,
        _ => return Ok(()),
    };
    let client = reqwest::Client::new();
    let url = format!("https://api.notion.com/v1/pages/{page_id}");
    let resp = client
        .patch(&url)
        .bearer_auth(&token)
        .header("Notion-Version", NOTION_VERSION)
        .json(&json!({ "archived": true }))
        .send()
        .await
        .map_err(|e| format!("Notion アーカイブ通信エラー: {e}"))?;
    if !resp.status().is_success() {
        let s = resp.status();
        let b = resp.text().await.unwrap_or_default();
        return Err(format!("Notion アーカイブエラー ({s}): {b}"));
    }
    Ok(())
}

pub async fn fetch_page_archive_status(page_id: &str) -> Result<Option<(bool, String)>, String> {
    let token = match secrets::get_secret("notion_access_token")? {
        Some(t) if !t.trim().is_empty() => t,
        _ => return Ok(None),
    };
    let client = reqwest::Client::new();
    let url = format!("https://api.notion.com/v1/pages/{page_id}");
    let resp = client
        .get(&url)
        .bearer_auth(&token)
        .header("Notion-Version", NOTION_VERSION)
        .send()
        .await
        .map_err(|e| format!("Notion ページ確認通信エラー: {e}"))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(Some((true, Utc::now().to_rfc3339())));
    }
    if !resp.status().is_success() {
        return Ok(None);
    }
    let v: Value = resp.json().await.map_err(|e| format!("応答解析失敗: {e}"))?;
    let archived = v["archived"].as_bool().unwrap_or(false) || v["in_trash"].as_bool().unwrap_or(false);
    let last_edited = v["last_edited_time"]
        .as_str()
        .unwrap_or(&Utc::now().to_rfc3339())
        .to_string();
    Ok(Some((archived, last_edited)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[derive(Default)]
    struct MockNotionState {
        next_page_seq: usize,
        next_block_seq: usize,
        pages: HashMap<String, Value>,
        blocks: HashMap<String, Vec<Value>>,
        deleted_block_ids: Vec<String>,
        fail_page_patch: bool,
    }

    fn normalize_block_for_read(mut block: Value, id: String) -> Value {
        block["id"] = json!(id);
        let btype = block["type"].as_str().unwrap_or("").to_string();
        if let Some(arr) = block[&btype]["rich_text"].as_array_mut() {
            for rt in arr {
                if let Some(content) = rt["text"]["content"].as_str() {
                    let owned = content.to_string();
                    rt["plain_text"] = json!(owned);
                }
            }
        }
        block
    }

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Option<(String, String, Vec<u8>)> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end;
        loop {
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = pos + 4;
                break;
            }
        }
        let header_str = String::from_utf8_lossy(&buf[..header_end]);
        let mut lines = header_str.lines();
        let first = lines.next()?;
        let mut parts = first.split_whitespace();
        let method = parts.next()?.to_string();
        let path = parts.next()?.to_string();
        let mut content_length = 0usize;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-length") {
                    content_length = v.trim().parse().unwrap_or(0);
                }
            }
        }
        while buf.len() < header_end + content_length {
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        let body = buf[header_end..header_end + content_length.min(buf.len() - header_end)].to_vec();
        Some((method, path, body))
    }

    async fn spawn_mock_notion_server(
        state: Arc<Mutex<MockNotionState>>,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let st = Arc::clone(&state);
                tokio::spawn(async move {
                    let Some((method, raw_path, body)) = read_http_request(&mut stream).await else {
                        return;
                    };
                    let path = raw_path.split('?').next().unwrap_or(&raw_path);
                    let body_json: Value =
                        serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));

                    let (status, resp_json) = {
                        let mut guard = st.lock().unwrap();
                        if method == "GET" && path.starts_with("/v1/databases/") {
                            (
                                200,
                                json!({
                                    "id": "db-mock",
                                    "properties": {
                                        "Name": { "type": "title" },
                                        "カテゴリ": { "type": "select" },
                                        "日付": { "type": "date" },
                                        "ページ数": { "type": "number" },
                                        RECORDING_STATUS_PROP: { "type": "rich_text" }
                                    }
                                }),
                            )
                        } else if method == "POST" && path == "/v1/databases/db-mock/query" {
                            let pages: Vec<Value> = guard.pages.values().cloned().collect();
                            (200, json!({ "results": pages, "has_more": false }))
                        } else if method == "POST" && path == "/v1/pages" {
                            guard.next_page_seq += 1;
                            let pid = format!("page-{}", guard.next_page_seq);
                            let title_text = body_json["properties"]["Name"]["title"][0]["text"]["content"]
                                .as_str()
                                .unwrap_or("無題のノート")
                                .to_string();
                            let page = json!({
                                "id": pid,
                                "url": format!("https://notion.so/{pid}"),
                                "created_time": "2026-01-01T00:00:00.000Z",
                                "last_edited_time": "2026-01-01T01:00:00.000Z",
                                "properties": {
                                    "Name": {
                                        "type": "title",
                                        "title": [{ "plain_text": title_text }]
                                    }
                                }
                            });
                            let mut stored_blocks = Vec::new();
                            if let Some(children) = body_json["children"].as_array() {
                                for c in children {
                                    guard.next_block_seq += 1;
                                    let bid = format!("blk-{}", guard.next_block_seq);
                                    stored_blocks.push(normalize_block_for_read(c.clone(), bid));
                                }
                            }
                            guard.pages.insert(pid.clone(), page.clone());
                            guard.blocks.insert(pid.clone(), stored_blocks);
                            (200, page)
                        } else if method == "GET" && path.starts_with("/v1/pages/") {
                            let pid = path.trim_start_matches("/v1/pages/");
                            if let Some(p) = guard.pages.get(pid) {
                                (200, p.clone())
                            } else {
                                (404, json!({ "error": "not found" }))
                            }
                        } else if method == "PATCH" && path.starts_with("/v1/pages/") {
                            let pid = path.trim_start_matches("/v1/pages/").to_string();
                            if guard.fail_page_patch {
                                (500, json!({ "error": "mock patch failure" }))
                            } else if let Some(p) = guard.pages.get_mut(&pid) {
                                if let Some(title_arr) =
                                    body_json["properties"]["Name"]["title"].as_array()
                                {
                                    if let Some(t) = title_arr
                                        .first()
                                        .and_then(|x| x["text"]["content"].as_str())
                                    {
                                        p["properties"]["Name"]["title"][0]["plain_text"] = json!(t);
                                    }
                                }
                                if let Some(rec_prop) = body_json["properties"].get(RECORDING_STATUS_PROP) {
                                    if let Some(props) = p["properties"].as_object_mut() {
                                        props.insert(RECORDING_STATUS_PROP.to_string(), rec_prop.clone());
                                    }
                                    if let Some(rich) = rec_prop["rich_text"].as_array() {
                                        if let Some(content) = rich
                                            .first()
                                            .and_then(|x| x["text"]["content"].as_str())
                                        {
                                            if content.trim().is_empty() {
                                                p["last_edited_time"] =
                                                    json!("2026-01-01T01:30:00.000Z");
                                            } else if let Ok(parsed) =
                                                serde_json::from_str::<NotionRecordingStatus>(content)
                                            {
                                                p["last_edited_time"] =
                                                    json!(parsed.heartbeat_at);
                                            }
                                        }
                                    }
                                } else {
                                    p["last_edited_time"] = json!("2026-01-01T02:00:00.000Z");
                                }
                                (200, p.clone())
                            } else {
                                (404, json!({ "error": "not found" }))
                            }
                        } else if method == "GET" && path.starts_with("/v1/blocks/") && path.ends_with("/children") {
                            let pid = path
                                .trim_start_matches("/v1/blocks/")
                                .trim_end_matches("/children");
                            let list = guard.blocks.get(pid).cloned().unwrap_or_default();
                            (200, json!({ "results": list, "has_more": false }))
                        } else if method == "PATCH" && path.starts_with("/v1/blocks/") && path.ends_with("/children") {
                            let pid = path
                                .trim_start_matches("/v1/blocks/")
                                .trim_end_matches("/children")
                                .to_string();
                            let mut appended = Vec::new();
                            if let Some(children) = body_json["children"].as_array() {
                                for c in children {
                                    guard.next_block_seq += 1;
                                    let bid = format!("blk-{}", guard.next_block_seq);
                                    appended.push(normalize_block_for_read(c.clone(), bid));
                                }
                            }
                            guard.blocks.entry(pid).or_default().extend(appended);
                            (200, json!({ "results": [] }))
                        } else if method == "DELETE" && path.starts_with("/v1/blocks/") {
                            let bid = path.trim_start_matches("/v1/blocks/").to_string();
                            guard.deleted_block_ids.push(bid.clone());
                            for list in guard.blocks.values_mut() {
                                list.retain(|b| b["id"].as_str() != Some(bid.as_str()));
                            }
                            (200, json!({ "archived": true }))
                        } else {
                            (200, json!({}))
                        }
                    };

                    let resp_body = serde_json::to_vec(&resp_json).unwrap();
                    let header = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        resp_body.len()
                    );
                    let _ = stream.write_all(header.as_bytes()).await;
                    let _ = stream.write_all(&resp_body).await;
                });
            }
        });
        format!("http://{addr}/v1")
    }

    fn make_test_note() -> Note {
        Note {
            id: "note-chat-1".to_string(),
            title: "開発定例".to_string(),
            created_at: "2026-01-01T00:00:00.000Z".to_string(),
            updated_at: "2026-01-01T00:10:00.000Z".to_string(),
            duration_sec: 120,
            folder_id: "personal".to_string(),
            tags: Vec::new(),
            participants: Vec::new(),
            manual_notes: "<p>メモ本文</p>".to_string(),
            segments: vec![TranscriptSegment {
                id: "seg-1".to_string(),
                start_ms: 0,
                end_ms: 5000,
                speaker: "田中".to_string(),
                text: "進捗を共有します。".to_string(),
            }],
            summary: "リリース予定を確認した。".to_string(),
            decisions: Vec::new(),
            action_items: Vec::new(),
            follow_up_draft: String::new(),
            asr_model_id: String::new(),
            asr_provider_label: String::new(),
            language: "ja".to_string(),
            diarization_supported: false,
            notion_sync: NotionSyncState::default(),
            audio_path: None,
            audio_encrypted: false,
            storage_mode: "local".to_string(),
            pinned: false,
            summary_history: Vec::new(),
            notion_remote_recording: None,
        }
    }

    #[tokio::test]
    async fn save_and_update_note_syncs_chat_without_duplication_and_restores_on_pull() {
        let mock_state = Arc::new(Mutex::new(MockNotionState::default()));
        let base_url = spawn_mock_notion_server(Arc::clone(&mock_state)).await;

        let settings = AppSettings {
            notion_target_id: "db-mock".to_string(),
            notion_target_type: "database".to_string(),
            notion_target_name: "議事録DB".to_string(),
            ..Default::default()
        };

        let mut note = make_test_note();
        let mut sessions = vec![PopupChatSession {
            id: "sess-1".to_string(),
            scope_key: "note:note-chat-1".to_string(),
            title: "リリース日について".to_string(),
            updated_at: "2026-01-01T00:20:00.000Z".to_string(),
            messages: vec![
                PopupChatMessage {
                    role: "user".to_string(),
                    text: "リリース日はいつ？".to_string(),
                    citations: Vec::new(),
                    actions: Vec::new(),
                    thinking: None,
                    created_at: "2026-01-01T00:19:00.000Z".to_string(),
                },
                PopupChatMessage {
                    role: "assistant".to_string(),
                    text: "来週水曜日の予定です。".to_string(),
                    citations: Vec::new(),
                    actions: Vec::new(),
                    thinking: None,
                    created_at: "2026-01-01T00:20:00.000Z".to_string(),
                },
            ],
        }];

        // 1回目の同期（新規ページ作成）
        let (page_id, _url, _synced_at) = save_note_to_notion_with_base_url(
            &base_url,
            "test-token",
            &note,
            "開発",
            &sessions,
            &settings,
        )
        .await
        .unwrap();
        assert_eq!(page_id, "page-1");

        // 2回目の同期（チャットに追記して既存ページを更新 -> 重複追記せず最新に追従）
        note.notion_sync.page_id = Some(page_id.clone());
        sessions[0].updated_at = "2026-01-01T00:30:00.000Z".to_string();
        sessions[0].messages.push(PopupChatMessage {
            role: "user".to_string(),
            text: "担当者は誰？".to_string(),
            citations: Vec::new(),
            actions: Vec::new(),
            thinking: None,
            created_at: "2026-01-01T00:29:00.000Z".to_string(),
        });
        sessions[0].messages.push(PopupChatMessage {
            role: "assistant".to_string(),
            text: "田中さんが担当です。".to_string(),
            citations: Vec::new(),
            actions: Vec::new(),
            thinking: None,
            created_at: "2026-01-01T00:30:00.000Z".to_string(),
        });

        let (updated_page_id, _, _) = save_note_to_notion_with_base_url(
            &base_url,
            "test-token",
            &note,
            "開発",
            &sessions,
            &settings,
        )
        .await
        .unwrap();
        assert_eq!(updated_page_id, "page-1");

        // ブロック数・重複チェック: 「チャット履歴」見出しは1つだけ、旧ブロックは削除済み
        {
            let guard = mock_state.lock().unwrap();
            assert!(!guard.deleted_block_ids.is_empty());
            let page_blocks = guard.blocks.get("page-1").unwrap();
            let chat_heading_count = page_blocks
                .iter()
                .filter(|b| {
                    b["type"].as_str() == Some("heading_2")
                        && extract_rich_text(b["heading_2"]["rich_text"].as_array()) == "チャット履歴"
                })
                .count();
            assert_eq!(chat_heading_count, 1);
        }

        // Viewer Fetch で本文とチャット履歴（4メッセージ）が復元されること
        let fetched =
            fetch_notion_page_for_viewer_with_base_url(&base_url, "test-token", "page-1")
                .await
                .unwrap();
        assert_eq!(fetched.title, "開発定例");
        assert_eq!(fetched.summary, "リリース予定を確認した。");
        assert_eq!(fetched.chat_sessions.len(), 1);
        assert_eq!(fetched.chat_sessions[0].id, "sess-1");
        assert_eq!(fetched.chat_sessions[0].title, "リリース日について");
        assert_eq!(fetched.chat_sessions[0].updated_at, "2026-01-01T00:30:00.000Z");
        assert_eq!(fetched.chat_sessions[0].messages.len(), 4);
        assert_eq!(fetched.chat_sessions[0].messages[0].role, "user");
        assert_eq!(fetched.chat_sessions[0].messages[0].text, "リリース日はいつ？");
        assert_eq!(fetched.chat_sessions[0].messages[3].role, "assistant");
        assert_eq!(fetched.chat_sessions[0].messages[3].text, "田中さんが担当です。");

        // Pull でもチャット履歴が一緒に取得されること
        let pulled = pull_notes_from_notion_with_base_url(
            &base_url,
            "test-token",
            &settings,
            &HashMap::new(),
            &HashMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(pulled.len(), 1);
        assert!(pulled[0].blocks_loaded);
        assert_eq!(pulled[0].chat_sessions.len(), 1);
        assert_eq!(pulled[0].chat_sessions[0].messages.len(), 4);
    }

    #[tokio::test]
    async fn existing_page_update_failure_does_not_create_a_duplicate_page() {
        let mock_state = Arc::new(Mutex::new(MockNotionState::default()));
        let base_url = spawn_mock_notion_server(Arc::clone(&mock_state)).await;
        let settings = AppSettings {
            notion_target_id: "db-mock".to_string(),
            notion_target_type: "database".to_string(),
            notion_target_name: "議事録DB".to_string(),
            ..Default::default()
        };
        let mut note = make_test_note();

        let (page_id, _, _) = save_note_to_notion_with_base_url(
            &base_url,
            "test-token",
            &note,
            "開発",
            &[],
            &settings,
        )
        .await
        .unwrap();
        assert_eq!(page_id, "page-1");

        note.notion_sync.page_id = Some(page_id);
        note.summary = "更新後の要約".to_string();
        mock_state.lock().unwrap().fail_page_patch = true;

        let error = save_note_to_notion_with_base_url(
            &base_url,
            "test-token",
            &note,
            "開発",
            &[],
            &settings,
        )
        .await
        .unwrap_err();
        assert!(error.contains("Notion 更新エラー"));

        let guard = mock_state.lock().unwrap();
        assert_eq!(guard.pages.len(), 1);
        assert_eq!(guard.next_page_seq, 1);
    }

    #[test]
    fn sync_fingerprint_ignores_sync_metadata_but_tracks_content_and_chat() {
        let mut note = make_test_note();
        let mut sessions = vec![PopupChatSession {
            id: "sess-1".to_string(),
            scope_key: "note:note-chat-1".to_string(),
            title: "質問".to_string(),
            updated_at: "2026-01-01T00:20:00.000Z".to_string(),
            messages: vec![PopupChatMessage {
                role: "user".to_string(),
                text: "要点は？".to_string(),
                citations: Vec::new(),
                actions: Vec::new(),
                thinking: None,
                created_at: "2026-01-01T00:20:00.000Z".to_string(),
            }],
        }];
        let original = note_sync_fingerprint(&note, "開発", &sessions);

        note.updated_at = "2026-01-02T00:00:00.000Z".to_string();
        note.notion_sync.status = "synced".to_string();
        note.notion_sync.page_id = Some("page-1".to_string());
        note.notion_sync.last_synced_at = Some("2026-01-02T00:00:00.000Z".to_string());
        assert_eq!(
            note_sync_fingerprint(&note, "開発", &sessions),
            original,
            "sync metadata must not trigger a re-sync"
        );
        assert!(note_content_matches_last_sync(
            &Note {
                notion_sync: NotionSyncState {
                    last_synced_fingerprint: Some(original.clone()),
                    ..note.notion_sync.clone()
                },
                ..note.clone()
            },
            "開発",
            &sessions
        ));

        sessions[0].messages.push(PopupChatMessage {
            role: "assistant".to_string(),
            text: "回答です。".to_string(),
            citations: Vec::new(),
            actions: Vec::new(),
            thinking: None,
            created_at: "2026-01-01T00:21:00.000Z".to_string(),
        });
        assert_ne!(note_sync_fingerprint(&note, "開発", &sessions), original);
    }

    #[test]
    fn long_chat_message_chunks_roundtrip_without_truncation() {
        let note = make_test_note();
        let long_reply = "あ".repeat(2400);
        let sessions = vec![PopupChatSession {
            id: "sess-long".to_string(),
            scope_key: "note:note-chat-1".to_string(),
            title: "長文チャット".to_string(),
            updated_at: "2026-01-01T01:00:00.000Z".to_string(),
            messages: vec![PopupChatMessage {
                role: "assistant".to_string(),
                text: long_reply.clone(),
                citations: Vec::new(),
                actions: Vec::new(),
                thinking: None,
                created_at: "2026-01-01T01:00:00.000Z".to_string(),
            }],
        }];

        let raw_blocks = build_children_blocks(&note, "開発", &sessions);
        let readable_blocks: Vec<Value> = raw_blocks
            .into_iter()
            .enumerate()
            .map(|(i, b)| normalize_block_for_read(b, format!("b-{i}")))
            .collect();

        let mut parsed = ParsedBlocksState::default();
        parse_blocks_into_note_parts(&readable_blocks, &mut parsed, true);
        assert_eq!(parsed.chat_sessions.len(), 1);
        assert_eq!(parsed.chat_sessions[0].messages.len(), 1);
        assert_eq!(
            parsed.chat_sessions[0].messages[0].text.replace('\n', ""),
            long_reply
        );
    }

    #[test]
    fn recording_status_parse_and_stale_detection() {
        let fresh = NotionRecordingStatus {
            device_id: "device-a".to_string(),
            device_name: "Alpha".to_string(),
            heartbeat_at: "2026-01-01T00:00:00.000Z".to_string(),
        };
        let now = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:01:00.000Z")
            .unwrap()
            .with_timezone(&Utc);
        assert!(recording_status_visible_to_peer(
            &fresh,
            "device-b",
            now
        ));
        assert!(!recording_status_visible_to_peer(&fresh, "device-a", now));

        let stale_now = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:04:30.000Z")
            .unwrap()
            .with_timezone(&Utc);
        assert!(!recording_status_visible_to_peer(&fresh, "device-b", stale_now));
    }

    #[test]
    fn recording_heartbeat_edit_detection_skips_block_fetch() {
        let status = NotionRecordingStatus {
            device_id: "device-a".to_string(),
            device_name: "Alpha".to_string(),
            heartbeat_at: "2026-01-01T01:00:00.000Z".to_string(),
        };
        assert!(recording_heartbeat_only_edit(
            "2026-01-01T00:50:00.000Z",
            "2026-01-01T01:00:00.000Z",
            &status
        ));
        assert!(!recording_heartbeat_only_edit(
            "2026-01-01T00:50:00.000Z",
            "2026-01-01T02:00:00.000Z",
            &status
        ));
    }

    #[tokio::test]
    async fn recording_status_lifecycle_visible_to_other_devices_on_pull() {
        let mock_state = Arc::new(Mutex::new(MockNotionState::default()));
        let base_url = spawn_mock_notion_server(Arc::clone(&mock_state)).await;
        let settings = AppSettings {
            notion_target_id: "db-mock".to_string(),
            notion_target_type: "database".to_string(),
            notion_target_name: "議事録DB".to_string(),
            ..Default::default()
        };
        let note = make_test_note();
        let (page_id, _, _) = save_note_to_notion_with_base_url(
            &base_url,
            "test-token",
            &note,
            "開発",
            &[],
            &settings,
        )
        .await
        .unwrap();

        let heartbeat = NotionRecordingStatus {
            device_id: "device-a".to_string(),
            device_name: "Laptop A".to_string(),
            heartbeat_at: "2026-01-01T01:00:00.000Z".to_string(),
        };
        patch_notion_recording_status_with_base_url(
            &base_url,
            "test-token",
            &page_id,
            Some(&heartbeat),
        )
        .await
        .unwrap();

        let fp = note_sync_fingerprint(&note, "開発", &[]);
        let mut known_ts = HashMap::new();
        known_ts.insert(page_id.clone(), "2026-01-01T00:50:00.000Z".to_string());
        let mut known_fp = HashMap::new();
        known_fp.insert(page_id.clone(), fp);

        let pulled = pull_notes_from_notion_with_base_url(
            &base_url,
            "test-token",
            &settings,
            &known_ts,
            &known_fp,
        )
        .await
        .unwrap();
        assert_eq!(pulled.len(), 1);
        assert!(!pulled[0].blocks_loaded, "heartbeat-only edit should skip blocks");
        assert_eq!(pulled[0].remote_recording.as_ref(), Some(&heartbeat));
        assert!(recording_status_visible_to_peer(
            pulled[0].remote_recording.as_ref().unwrap(),
            "device-b",
            chrono::DateTime::parse_from_rfc3339("2026-01-01T01:01:00.000Z")
                .unwrap()
                .with_timezone(&Utc)
        ));
        assert!(!recording_status_visible_to_peer(
            pulled[0].remote_recording.as_ref().unwrap(),
            "device-a",
            chrono::DateTime::parse_from_rfc3339("2026-01-01T01:01:00.000Z")
                .unwrap()
                .with_timezone(&Utc)
        ));

        patch_notion_recording_status_with_base_url(&base_url, "test-token", &page_id, None)
            .await
            .unwrap();
        let pulled_after_clear = pull_notes_from_notion_with_base_url(
            &base_url,
            "test-token",
            &settings,
            &known_ts,
            &known_fp,
        )
        .await
        .unwrap();
        assert_eq!(pulled_after_clear[0].remote_recording, None);
    }

    #[test]
    fn recording_status_does_not_change_sync_fingerprint() {
        let mut note = make_test_note();
        let fp = note_sync_fingerprint(&note, "開発", &[]);
        note.notion_remote_recording = Some(crate::models::NotionRemoteRecordingInfo {
            device_id: "device-b".to_string(),
            device_name: "Phone".to_string(),
            heartbeat_at: "2026-01-01T00:00:00.000Z".to_string(),
        });
        assert_eq!(note_sync_fingerprint(&note, "開発", &[]), fp);
    }
}
