#![allow(dead_code)]

use crate::models::{
    AppDataSnapshot, AppSettings, Note, PopupChatMessage, PopupChatSession, SyncState,
    TranscriptSegment,
};
use crate::storage;
use crate::sync::engine::merge_note_chat_sessions;
use crate::secrets;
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
    pub kind: String, // "database" | "page"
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

#[allow(dead_code)]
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

pub fn resolve_import_token(token: &str) -> Result<String, String> {
    let trimmed = token.trim();
    if !trimmed.is_empty() {
        return Ok(trimmed.to_string());
    }
    secrets::get_secret("notion_access_token")?
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| "Notion トークンが未設定です。".to_string())
}

pub async fn import_search(token: &str, query: &str) -> Result<Vec<NotionTarget>, String> {
    let auth = resolve_import_token(token)?;
    search_targets_with_token(DEFAULT_NOTION_API_BASE, &auth, query).await
}

pub(crate) async fn search_targets_with_token(
    base_url: &str,
    token: &str,
    query: &str,
) -> Result<Vec<NotionTarget>, String> {
    let client = build_http_client(base_url);
    let mut body = json!({ "page_size": 20 });
    if !query.trim().is_empty() {
        body["query"] = json!(query.trim());
    }
    let resp = client
        .post(format!("{base_url}/search"))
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
            if obj_type != "database" && obj_type != "page" {
                continue;
            }
            let id = item["id"].as_str().unwrap_or("").to_string();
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
                    kind: obj_type,
                });
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct NotionImportOutcome {
    pub imported: u32,
    pub updated: u32,
    pub skipped: u32,
    pub failed: u32,
    pub errors: Vec<String>,
}

fn note_from_notion_page(
    page_id: &str,
    page: &Value,
    parsed: &ParsedBlocksState,
    settings: &AppSettings,
) -> Note {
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
    Note {
        id: Uuid::new_v4().to_string(),
        title,
        created_at,
        updated_at,
        duration_sec: (parsed.segments.len() as u64).saturating_mul(5),
        folder_id: "personal".to_string(),
        tags: Vec::new(),
        participants: Vec::new(),
        manual_notes: parsed.manual_notes.clone(),
        segments: parsed.segments.clone(),
        summary: parsed.summary.clone(),
        decisions: Vec::new(),
        action_items: Vec::new(),
        follow_up_draft: String::new(),
        asr_model_id: settings.active_asr_model_id.clone(),
        asr_provider_label: format!("{:?}", settings.active_asr_provider),
        language: settings.language.clone(),
        diarization_supported: false,
        sync: SyncState::default(),
        audio_path: None,
        audio_encrypted: false,
        storage_mode: "local".to_string(),
        pinned: false,
        summary_history: Vec::new(),
        remote_recording: None,
        imported_notion_page_id: Some(page_id.to_string()),
    }
}

pub async fn import_run(
    token: &str,
    target_id: &str,
    target_kind: &str,
    data: &mut AppDataSnapshot,
) -> Result<NotionImportOutcome, String> {
    let auth = resolve_import_token(token)?;
    let client = build_http_client(DEFAULT_NOTION_API_BASE);
    let kind = target_kind.trim();
    let target = target_id.trim();
    if target.is_empty() {
        return Err("取り込み対象が未指定です。".to_string());
    }
    let mut imported = 0u32;
    let mut skipped = 0u32;
    let failed = 0u32;
    let errors: Vec<String> = Vec::new();
    let settings = data.settings.clone();

    let pages: Vec<Value> = if kind == "database" {
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..10 {
            let body = if let Some(ref c) = cursor {
                json!({ "page_size": 100, "start_cursor": c })
            } else {
                json!({ "page_size": 100 })
            };
            let resp = client
                .post(format!("{DEFAULT_NOTION_API_BASE}/databases/{target}/query"))
                .bearer_auth(&auth)
                .header("Notion-Version", NOTION_VERSION)
                .json(&body)
                .send()
                .await
                .map_err(|e| format!("Notion DB 取得通信エラー: {e}"))?;
            if !resp.status().is_success() {
                let s = resp.status();
                let b = resp.text().await.unwrap_or_default();
                return Err(format!("Notion DB 取得エラー ({s}): {b}"));
            }
            let v: Value = resp.json().await.map_err(|e| format!("応答解析失敗: {e}"))?;
            if let Some(rows) = v["results"].as_array() {
                all.extend(rows.iter().cloned());
            }
            if v["has_more"].as_bool() == Some(true) {
                cursor = v["next_cursor"].as_str().map(str::to_string);
                if cursor.is_none() { break; }
            } else { break; }
        }
        all
    } else {
        let resp = client
            .get(format!("{DEFAULT_NOTION_API_BASE}/pages/{target}"))
            .bearer_auth(&auth)
            .header("Notion-Version", NOTION_VERSION)
            .send()
            .await
            .map_err(|e| format!("Notion ページ取得通信エラー: {e}"))?;
        if !resp.status().is_success() {
            let s = resp.status();
            let b = resp.text().await.unwrap_or_default();
            return Err(format!("Notion ページ取得エラー ({s}): {b}"));
        }
        let page: Value = resp.json().await.map_err(|e| format!("応答解析失敗: {e}"))?;
        vec![page]
    };

    for page in pages {
        let page_id = page["id"].as_str().unwrap_or("").to_string();
        if page_id.is_empty() {
            continue;
        }
        if data.notes.iter().any(|n| n.imported_notion_page_id.as_deref() == Some(page_id.as_str())) {
            skipped += 1;
            continue;
        }
        let parsed = fetch_page_blocks_parsed(&client, DEFAULT_NOTION_API_BASE, &auth, &page_id).await;
        let note = note_from_notion_page(&page_id, &page, &parsed, &settings);
        let note_id = note.id.clone();
        let chats = parsed.chat_sessions;
        storage::upsert_note(data, note);
        merge_note_chat_sessions(&mut data.popup_chat_sessions, &note_id, chats);
        imported += 1;
    }
    Ok(NotionImportOutcome {
        imported,
        updated: 0,
        skipped,
        failed,
        errors,
    })
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_token_prefers_explicit_value() {
        let ok = resolve_import_token("tok_test");
        assert_eq!(ok.unwrap(), "tok_test");
    }
}
