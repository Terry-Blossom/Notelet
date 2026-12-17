use crate::models::{AppSettings, CalendarEventMock, IntegrationAdapterInfo, IssueCreateResult, Note, PlanTier};
use crate::net_security;
use crate::secrets;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::json;
use std::time::Duration;

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn is_valid_github_repo(repo: &str) -> bool {
    let parts: Vec<&str> = repo.split('/').collect();
    parts.len() == 2
        && parts.iter().all(|part| {
            !part.is_empty()
                && *part != "."
                && *part != ".."
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
        })
}

fn validate_slack_webhook(url: &str) -> Result<reqwest::Url, String> {
    let parsed = reqwest::Url::parse(url.trim())
        .map_err(|_| "Slack Webhook URL が不正です。".to_string())?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some("hooks.slack.com")
        || !parsed.path().starts_with("/services/")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(
            "Slack Webhook URL は https://hooks.slack.com/services/... のみ利用できます。"
                .to_string(),
        );
    }
    Ok(parsed)
}

pub fn list_adapters(settings: &AppSettings) -> Vec<IntegrationAdapterInfo> {
    let calendar_ready = !settings.calendar_ics_url.trim().is_empty();
    let pm_ready = !settings.github_repo.trim().is_empty()
        || !settings.linear_team_id.trim().is_empty()
        || !settings.jira_project_key.trim().is_empty();

    vec![
        IntegrationAdapterInfo {
            id: "notion".into(),
            name: "Notion".into(),
            category: "ドキュメント・DB".into(),
            status: "implemented".into(),
            min_plan: PlanTier::Basic,
            description: "OAuth / トークン接続、DB・ページ選択、プロパティマッピング、重複防止保存に対応。".into(),
            required_config: "Notion OAuth または Integration Token".into(),
        },
        IntegrationAdapterInfo {
            id: "slack".into(),
            name: "Slack".into(),
            category: "チーム共有".into(),
            status: "implemented".into(),
            min_plan: PlanTier::Basic,
            description: "選択したノートや要約を Slack Incoming Webhook へ明示操作で共有します。".into(),
            required_config: "Slack Incoming Webhook URL".into(),
        },
        IntegrationAdapterInfo {
            id: "webhook".into(),
            name: "Zapier / 汎用 Webhook".into(),
            category: "自動化".into(),
            status: "implemented".into(),
            min_plan: PlanTier::Business,
            description: "ノートのJSONペイロードを任意のWebhookエンドポイントへ送信します。".into(),
            required_config: "Webhook URL".into(),
        },
        IntegrationAdapterInfo {
            id: "mcp".into(),
            name: "MCP (Claude / ChatGPT / Cursor)".into(),
            category: "AIツール連携".into(),
            status: "implemented".into(),
            min_plan: PlanTier::Basic,
            description: format!(
                "同梱の mcp-server/index.mjs 経由でローカルノートを検索・参照します（現在の範囲: {}）。",
                resolve_mcp_scope(settings)
            ),
            required_config: "Node.js 18+ とクライアントへの設定登録".into(),
        },
        IntegrationAdapterInfo {
            id: "google_calendar".into(),
            name: "Google / Outlook Calendar (ICS)".into(),
            category: "カレンダー・会議前ブリーフ".into(),
            status: if calendar_ready { "implemented".into() } else { "adapter_ready".into() },
            min_plan: PlanTier::Business,
            description: "ICS（iCalendar）URL を購読し、直近の会議予定と参加者を取得します。".into(),
            required_config: "カレンダーの非公開 ICS URL".into(),
        },
        IntegrationAdapterInfo {
            id: "pm_suite".into(),
            name: "GitHub / Linear / Jira".into(),
            category: "タスク・開発管理".into(),
            status: if pm_ready { "implemented".into() } else { "adapter_ready".into() },
            min_plan: PlanTier::Business,
            description: "ノート内のアクション項目を GitHub Issue / Linear / Jira へワンクリック起票します。".into(),
            required_config: "各サービスの API トークンとリポジトリ/チーム/プロジェクト設定".into(),
        },
    ]
}

pub async fn send_slack_share(note: &Note) -> Result<(), String> {
    let url = secrets::get_secret("slack_webhook_url")?
        .ok_or_else(|| "Slack Webhook URL が未設定です。設定＞連携から登録してください。".to_string())?;
    validate_slack_webhook(&url)?;
    let (client, parsed_url) = net_security::pinned_client(&url, Duration::from_secs(20)).await?;
    let mut text = format!("*{}*\n日時: {}", note.title, note.created_at);
    if !note.summary.is_empty() {
        text.push_str(&format!("\n\n*要約*\n{}", note.summary));
    }
    if !note.action_items.is_empty() {
        text.push_str("\n\n*アクション項目*");
        for a in &note.action_items {
            text.push_str(&format!("\n• {}", a.text));
        }
    }
    let resp = client
        .post(parsed_url)
        .json(&json!({ "text": text }))
        .send()
        .await
        .map_err(|e| format!("Slack 送信エラー: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Slack Webhook エラー: HTTP {}", resp.status()));
    }
    Ok(())
}

pub async fn send_generic_webhook(note: &Note, url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err("Webhook URL が設定されていません。".to_string());
    }
    let resp = net_security::post_json_validated(trimmed, note).await?;
    if resp.status().is_redirection() {
        return Err(format!(
            "Webhook エラー: リダイレクト ({}) はセキュリティ上許可されていません。",
            resp.status()
        ));
    }
    if !resp.status().is_success() {
        return Err(format!("Webhook エラー: HTTP {}", resp.status()));
    }
    Ok(())
}

fn resolve_mcp_scope(settings: &AppSettings) -> &str {
    let raw_scope = settings.mcp_scope.trim();
    if raw_scope.is_empty()
        || (settings.plan_tier == PlanTier::Basic && raw_scope == "personal_30d")
    {
        "workspace"
    } else {
        raw_scope
    }
}

fn resolve_mcp_server_path(
    resource_dir: Option<&std::path::Path>,
    current_exe: Option<&std::path::Path>,
) -> std::path::PathBuf {
    if let Some(res_dir) = resource_dir {
        let bundled = res_dir.join("mcp-server").join("index.mjs");
        if bundled.exists() {
            return bundled;
        }
    }
    current_exe
        .and_then(|exe| {
            let parent = exe.parent()?;
            let direct = parent.join("mcp-server").join("index.mjs");
            if direct.exists() {
                return Some(direct);
            }
            parent
                .parent()
                .map(|p| p.join("Resources").join("mcp-server").join("index.mjs"))
                .filter(|p| p.exists())
        })
        .unwrap_or_else(|| std::path::PathBuf::from("mcp-server/index.mjs"))
}

pub fn build_mcp_config_preview(
    settings: &AppSettings,
    resource_dir: Option<&std::path::Path>,
) -> String {
    let scope_val = resolve_mcp_scope(settings);
    let exe = std::env::current_exe().ok();
    let server_path = resolve_mcp_server_path(resource_dir, exe.as_deref());

    serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "notelet": {
                "command": "node",
                "args": [
                    server_path,
                    "--data-dir",
                    crate::storage::app_data_dir(),
                    "--scope",
                    scope_val
                ]
            }
        }
    }))
    .unwrap_or_default()
}

#[allow(dead_code)]
pub fn sample_calendar_notice() -> Vec<CalendarEventMock> {
    Vec::new()
}

pub fn read_granola_local_cache() -> Result<String, String> {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Some(cfg) = dirs::config_dir() {
        candidates.push(cfg.join("Granola").join("cache-v3.json"));
        candidates.push(cfg.join("Granola").join("cache-v4.json"));
    }
    if let Some(data) = dirs::data_dir() {
        candidates.push(data.join("Granola").join("cache-v3.json"));
        candidates.push(data.join("Granola").join("cache-v4.json"));
    }
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join("Library/Application Support/Granola/cache-v3.json"));
        candidates.push(home.join(".config/Granola/cache-v3.json"));
        candidates.push(home.join(".local/share/Granola/cache-v3.json"));
    }

    for path in &candidates {
        if path.exists() {
            return std::fs::read_to_string(path)
                .map_err(|e| format!("Granola キャッシュの読み込みに失敗 ({}): {e}", path.display()));
        }
    }

    Err(format!(
        "Granola のローカルキャッシュが見つかりませんでした。検索パス例: {}",
        candidates
            .first()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "Granola/cache-v3.json".to_string())
    ))
}

pub async fn fetch_granola_notes_api(api_key_override: Option<String>) -> Result<String, String> {
    let token = match api_key_override {
        Some(k) if !k.trim().is_empty() => k.trim().to_string(),
        _ => secrets::get_secret("granola_api_key")?
            .ok_or_else(|| "Granola API キーが設定されていません。".to_string())?,
    };

    let client = http_client();
    let resp = client
        .post("https://api.granola.ai/v2/get-documents")
        .bearer_auth(&token)
        .header("Content-Type", "application/json")
        .json(&json!({ "limit": 100, "offset": 0, "include_last_viewed_panel": true }))
        .send()
        .await
        .map_err(|e| format!("Granola API 接続エラー: {e}"))?;

    if resp.status().is_success() {
        return resp
            .text()
            .await
            .map_err(|e| format!("Granola API 応答の読み取りに失敗: {e}"));
    }

    // Fallback to v1 GET endpoint
    let resp_v1 = client
        .get("https://api.granola.ai/v1/notes")
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("Granola API 接続エラー: {e}"))?;
    if !resp_v1.status().is_success() {
        let status = resp_v1.status();
        return Err(format!("Granola API エラー (HTTP {status})"));
    }
    resp_v1
        .text()
        .await
        .map_err(|e| format!("Granola API 応答の読み取りに失敗: {e}"))
}

fn parse_ics_datetime(raw: &str) -> String {
    let trimmed = raw.trim();
    let v = trimmed.trim_end_matches('Z');
    // Format: YYYYMMDDTHHMMSS or YYYYMMDD
    if v.is_ascii()
        && v.len() >= 15
        && v.as_bytes().get(8) == Some(&b'T')
        && v.as_bytes()[0..8].iter().all(|b| b.is_ascii_digit())
        && v.as_bytes()[9..15].iter().all(|b| b.is_ascii_digit())
    {
        return format!(
            "{}-{}-{}T{}:{}:{}{}",
            &v[0..4],
            &v[4..6],
            &v[6..8],
            &v[9..11],
            &v[11..13],
            &v[13..15],
            if trimmed.ends_with('Z') { "Z" } else { "" }
        );
    }
    if v.is_ascii() && v.len() >= 8 && v.as_bytes()[0..8].iter().all(|b| b.is_ascii_digit()) {
        return format!("{}-{}-{}", &v[0..4], &v[4..6], &v[6..8]);
    }
    trimmed.to_string()
}

pub async fn fetch_ics_calendar_events(ics_url: &str) -> Result<Vec<CalendarEventMock>, String> {
    let url = ics_url.trim();
    if url.is_empty() {
        return Ok(Vec::new());
    }
    let bytes = net_security::download_remote_bytes(url, 3)
        .await
        .map_err(|e| format!("カレンダー ICS 取得エラー: {e}"))?;
    let raw = String::from_utf8(bytes)
        .map_err(|e| format!("カレンダー ICS 読み取りエラー: {e}"))?;

    // Unfold RFC 5545 folded lines
    let unfolded = raw.replace("\r\n ", "").replace("\r\n\t", "").replace("\n ", "");
    let mut events = Vec::new();
    let mut in_event = false;
    let mut uid = String::new();
    let mut title = String::new();
    let mut start = String::new();
    let mut end = String::new();
    let mut participants: Vec<String> = Vec::new();

    for line in unfolded.lines() {
        let trimmed = line.trim();
        if trimmed == "BEGIN:VEVENT" {
            in_event = true;
            uid.clear();
            title.clear();
            start.clear();
            end.clear();
            participants.clear();
            continue;
        }
        if trimmed == "END:VEVENT" {
            if in_event && !title.is_empty() {
                events.push(CalendarEventMock {
                    id: if uid.is_empty() {
                        format!("ics-{}", events.len() + 1)
                    } else {
                        uid.clone()
                    },
                    title: title.clone(),
                    start_time: start.clone(),
                    end_time: end.clone(),
                    participants: participants.clone(),
                    provider: "ICS".to_string(),
                });
            }
            in_event = false;
            continue;
        }
        if !in_event {
            continue;
        }

        if let Some((key_part, val)) = trimmed.split_once(':') {
            let key = key_part.split(';').next().unwrap_or(key_part).to_uppercase();
            match key.as_str() {
                "UID" => uid = val.trim().to_string(),
                "SUMMARY" => title = val.replace("\\,", ",").replace("\\n", " ").trim().to_string(),
                "DTSTART" => start = parse_ics_datetime(val),
                "DTEND" => end = parse_ics_datetime(val),
                "ATTENDEE" => {
                    let email = val.trim().trim_start_matches("mailto:").trim_start_matches("MAILTO:");
                    if !email.is_empty() {
                        participants.push(email.to_string());
                    }
                }
                _ => {}
            }
        }
    }

    events.sort_by(|a, b| b.start_time.cmp(&a.start_time));
    events.truncate(20);
    Ok(events)
}

pub async fn create_issue_from_action(
    provider: &str,
    settings: &AppSettings,
    title: &str,
    body: &str,
) -> Result<IssueCreateResult, String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("HTTPクライアント初期化失敗: {e}"))?;
    match provider {
        "github" => {
            let token = secrets::get_secret("github_issue_token")?
                .ok_or_else(|| "GitHub Issue トークンが設定されていません。設定＞連携から登録してください。".to_string())?;
            let repo = settings.github_repo.trim();
            if !is_valid_github_repo(repo) {
                return Err("GitHub リポジトリは owner/repo 形式で設定してください。".to_string());
            }
            let resp = client
                .post(format!("https://api.github.com/repos/{repo}/issues"))
                .header("User-Agent", "Notelet-Desktop")
                .bearer_auth(token)
                .json(&json!({ "title": title, "body": body }))
                .send()
                .await
                .map_err(|e| format!("GitHub Issue 作成エラー: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("GitHub API エラー (HTTP {})", resp.status()));
            }
            let v: serde_json::Value = resp.json().await.map_err(|e| format!("GitHub 応答解析エラー: {e}"))?;
            Ok(IssueCreateResult {
                provider: "github".to_string(),
                key: format!("#{}", v["number"].as_u64().unwrap_or(0)),
                url: v["html_url"].as_str().unwrap_or_default().to_string(),
            })
        }
        "linear" => {
            let token = secrets::get_secret("linear_api_key")?
                .ok_or_else(|| "Linear API キーが設定されていません。設定＞連携から登録してください。".to_string())?;
            let team_id = settings.linear_team_id.trim();
            if team_id.is_empty() {
                return Err("Linear Team ID が設定されていません。".to_string());
            }
            let query = "mutation IssueCreate($teamId: String!, $title: String!, $description: String) { issueCreate(input: { teamId: $teamId, title: $title, description: $description }) { success issue { identifier url } } }";
            let resp = client
                .post("https://api.linear.app/graphql")
                .header("Authorization", token)
                .json(&json!({
                    "query": query,
                    "variables": { "teamId": team_id, "title": title, "description": body }
                }))
                .send()
                .await
                .map_err(|e| format!("Linear Issue 作成エラー: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("Linear API エラー (HTTP {})", resp.status()));
            }
            let v: serde_json::Value = resp.json().await.map_err(|e| format!("Linear 応答解析エラー: {e}"))?;
            let issue = &v["data"]["issueCreate"]["issue"];
            Ok(IssueCreateResult {
                provider: "linear".to_string(),
                key: issue["identifier"].as_str().unwrap_or("Linear").to_string(),
                url: issue["url"].as_str().unwrap_or_default().to_string(),
            })
        }
        "jira" => {
            let token = secrets::get_secret("jira_api_token")?
                .ok_or_else(|| "Jira API トークンが設定されていません。設定＞連携から登録してください。".to_string())?;
            let base = settings.jira_base_url.trim().trim_end_matches('/');
            let email = settings.jira_email.trim();
            let project = settings.jira_project_key.trim();
            if base.is_empty() || email.is_empty() || project.is_empty() {
                return Err("Jira の Base URL / Email / Project Key をすべて設定してください。".to_string());
            }
            if !project.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Err("Jira の Project Key が不正です。".to_string());
            }
            let parsed_base = reqwest::Url::parse(base)
                .map_err(|_| "Jira の Base URL が不正です。".to_string())?;
            if parsed_base.scheme() != "https"
                || parsed_base.host_str().is_none()
                || !parsed_base.username().is_empty()
                || parsed_base.password().is_some()
            {
                return Err(
                    "Jira の Base URL は認証情報を含まない https:// の URL を指定してください。"
                        .to_string(),
                );
            }
            let (jira_client, _) =
                net_security::pinned_client(base, Duration::from_secs(20)).await?;
            let base_path = parsed_base.path().trim_end_matches('/').to_string();
            let mut endpoint = parsed_base.clone();
            endpoint.set_path(&format!("{base_path}/rest/api/3/issue"));
            endpoint.set_query(None);
            endpoint.set_fragment(None);
            let auth = B64.encode(format!("{email}:{token}"));
            let resp = jira_client
                .post(endpoint)
                .header("Authorization", format!("Basic {auth}"))
                .json(&json!({
                    "fields": {
                        "project": { "key": project },
                        "summary": title,
                        "issuetype": { "name": "Task" },
                        "description": {
                            "type": "doc",
                            "version": 1,
                            "content": [{
                                "type": "paragraph",
                                "content": [{ "type": "text", "text": body }]
                            }]
                        }
                    }
                }))
                .send()
                .await
                .map_err(|e| format!("Jira Issue 作成エラー: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("Jira API エラー (HTTP {})", resp.status()));
            }
            let v: serde_json::Value = resp.json().await.map_err(|e| format!("Jira 応答解析エラー: {e}"))?;
            let key: String = v["key"]
                .as_str()
                .unwrap_or("JIRA")
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            let key = if key.is_empty() { "JIRA".to_string() } else { key };
            let mut browse = parsed_base.clone();
            browse.set_path(&format!("{base_path}/browse/{key}"));
            browse.set_query(None);
            browse.set_fragment(None);
            Ok(IssueCreateResult {
                provider: "jira".to_string(),
                url: browse.to_string(),
                key,
            })
        }
        _ => Err(format!("未対応の Issue プロバイダーです: {provider}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_github_repo_format() {
        assert!(is_valid_github_repo("owner/repo"));
        assert!(is_valid_github_repo("a-b_c.d/e_f"));
        assert!(!is_valid_github_repo("owner"));
        assert!(!is_valid_github_repo("owner/repo/extra"));
        assert!(!is_valid_github_repo("owner/.."));
        assert!(!is_valid_github_repo("owner/repo?x=1"));
        assert!(!is_valid_github_repo("../repo"));
        assert!(!is_valid_github_repo("owner//repo"));
    }

    #[test]
    fn validates_slack_webhook_host_and_path() {
        assert!(validate_slack_webhook("https://hooks.slack.com/services/T/B/X").is_ok());
        assert!(validate_slack_webhook("http://hooks.slack.com/services/T/B/X").is_err());
        assert!(validate_slack_webhook("https://evil.example/services/T/B/X").is_err());
        assert!(validate_slack_webhook("https://hooks.slack.com/other/T/B/X").is_err());
        assert!(validate_slack_webhook("https://user@hooks.slack.com/services/T/B/X").is_err());
    }

    #[test]
    fn build_mcp_config_preview_defaults_to_workspace_scope() {
        let default_settings = AppSettings::default();
        let parsed: serde_json::Value =
            serde_json::from_str(&build_mcp_config_preview(&default_settings, None)).unwrap();
        let args = parsed["mcpServers"]["notelet"]["args"].as_array().unwrap();
        let scope_idx = args.iter().position(|v| v == "--scope").unwrap();
        assert_eq!(args[scope_idx + 1], "workspace");

        // Legacy persisted settings saved with Basic + personal_30d (no UI existed to change it)
        let legacy = AppSettings {
            plan_tier: PlanTier::Basic,
            mcp_scope: "personal_30d".to_string(),
            ..AppSettings::default()
        };
        let parsed_legacy: serde_json::Value =
            serde_json::from_str(&build_mcp_config_preview(&legacy, None)).unwrap();
        let legacy_args = parsed_legacy["mcpServers"]["notelet"]["args"]
            .as_array()
            .unwrap();
        let legacy_idx = legacy_args.iter().position(|v| v == "--scope").unwrap();
        assert_eq!(legacy_args[legacy_idx + 1], "workspace");

        // Explicit custom scope on Enterprise or Basic is respected.
        let custom = AppSettings {
            plan_tier: PlanTier::Enterprise,
            mcp_scope: "admin_custom".to_string(),
            ..AppSettings::default()
        };
        let parsed_custom: serde_json::Value =
            serde_json::from_str(&build_mcp_config_preview(&custom, None)).unwrap();
        let custom_args = parsed_custom["mcpServers"]["notelet"]["args"]
            .as_array()
            .unwrap();
        let custom_idx = custom_args.iter().position(|v| v == "--scope").unwrap();
        assert_eq!(custom_args[custom_idx + 1], "admin_custom");

        let ent_30d = AppSettings {
            plan_tier: PlanTier::Enterprise,
            mcp_scope: "personal_30d".to_string(),
            ..AppSettings::default()
        };
        let parsed_ent_30d: serde_json::Value =
            serde_json::from_str(&build_mcp_config_preview(&ent_30d, None)).unwrap();
        let ent_args = parsed_ent_30d["mcpServers"]["notelet"]["args"]
            .as_array()
            .unwrap();
        let ent_idx = ent_args.iter().position(|v| v == "--scope").unwrap();
        assert_eq!(ent_args[ent_idx + 1], "personal_30d");
    }

    #[test]
    fn parse_ics_datetime_handles_non_ascii_and_invalid_inputs_without_panicking() {
        assert_eq!(parse_ics_datetime("20261216T093000Z"), "2026-12-16T09:30:00Z");
        assert_eq!(parse_ics_datetime("20261216T093000"), "2026-12-16T09:30:00");
        assert_eq!(parse_ics_datetime("20261216"), "2026-12-16");
        assert_eq!(parse_ics_datetime("あいうえお"), "あいうえお");
        assert_eq!(parse_ics_datetime("日本語テスト日時文字列"), "日本語テスト日時文字列");
        assert_eq!(parse_ics_datetime("ABCD1234T567890Z"), "ABCD1234T567890Z");
        assert_eq!(parse_ics_datetime("  "), "");
    }

    #[test]
    fn list_adapters_hides_unimplemented_docs_storage_stub() {
        let adapters = list_adapters(&AppSettings::default());
        assert!(!adapters.iter().any(|a| a.id == "docs_storage"));
        assert!(!adapters.iter().any(|a| a.status == "unimplemented"));
    }

    #[test]
    fn resolve_mcp_server_path_prefers_resource_dir_then_exe_fallbacks() {
        let base = std::env::temp_dir().join(format!("notelet_mcp_path_{}", uuid::Uuid::new_v4()));
        let res_dir = base.join("resources");
        let exe_dir = base.join("bin");
        let res_script = res_dir.join("mcp-server").join("index.mjs");
        let exe_script = exe_dir.join("mcp-server").join("index.mjs");
        std::fs::create_dir_all(res_script.parent().unwrap()).unwrap();
        std::fs::create_dir_all(exe_script.parent().unwrap()).unwrap();
        std::fs::write(&res_script, "// res").unwrap();
        std::fs::write(&exe_script, "// exe").unwrap();
        let fake_exe = exe_dir.join("notelet");

        assert_eq!(
            resolve_mcp_server_path(Some(&res_dir), Some(&fake_exe)),
            res_script
        );
        assert_eq!(
            resolve_mcp_server_path(Some(&base.join("missing")), Some(&fake_exe)),
            exe_script
        );
        let mac_exe = base.join("MacOS").join("notelet");
        assert!(resolve_mcp_server_path(None, Some(&mac_exe))
            .ends_with(std::path::Path::new("mcp-server").join("index.mjs")));
        let empty_dir =
            std::env::temp_dir().join(format!("notelet_mcp_empty_{}", uuid::Uuid::new_v4()));
        assert_eq!(
            resolve_mcp_server_path(
                Some(&empty_dir.join("missing")),
                Some(&empty_dir.join("other/notelet"))
            ),
            std::path::PathBuf::from("mcp-server/index.mjs")
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}

