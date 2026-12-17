use crate::{lock_data, AppState};
use crate::commands::llm::note_chat_sessions_for;
use crate::commands::recording::detect_active_meeting;
use crate::integrations;
use crate::models::{self, CalendarEventMock, IntegrationAdapterInfo};
use crate::notion;
use crate::storage;
use crate::sync::engine::merge_note_chat_sessions;
use crate::updater;
use serde::Deserialize;
use tauri::{Manager, State};
use tauri_plugin_clipboard_manager::ClipboardExt;

#[tauri::command]
pub fn open_external_url(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("不正な文字を含むURLは開けません".to_string());
    }
    let parsed = reqwest::Url::parse(trimmed).map_err(|_| "有効なURLではありません".to_string())?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("http/https の URL のみ開けます".to_string());
    }
    let safe_url = parsed.as_str();
    #[cfg(target_os = "windows")]
    {
        #[link(name = "shell32")]
        extern "system" {
            fn ShellExecuteW(
                hwnd: *mut core::ffi::c_void,
                lp_operation: *const u16,
                lp_file: *const u16,
                lp_parameters: *const u16,
                lp_directory: *const u16,
                n_show_cmd: i32,
            ) -> isize;
        }
        let op_wide: Vec<u16> = "open\0".encode_utf16().collect();
        let url_wide: Vec<u16> = safe_url.encode_utf16().chain(std::iter::once(0)).collect();
        let rc = unsafe {
            ShellExecuteW(
                core::ptr::null_mut(),
                op_wide.as_ptr(),
                url_wide.as_ptr(),
                core::ptr::null(),
                core::ptr::null(),
                1,
            )
        };
        if rc <= 32 {
            return Err(format!("URL を開けませんでした (ShellExecuteW code={rc})"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(safe_url)
            .spawn()
            .map_err(|e| format!("URL を開けませんでした: {e}"))?;
    }
    #[cfg(target_os = "android")]
    {
        std::process::Command::new("am")
            .args(["start", "-a", "android.intent.action.VIEW", "-d", safe_url])
            .spawn()
            .map_err(|e| format!("URL を開けませんでした: {e}"))?;
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "android")))]
    {
        std::process::Command::new("xdg-open")
            .arg(safe_url)
            .spawn()
            .map_err(|e| format!("URL を開けませんでした: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
pub async fn check_app_update() -> Result<updater::UpdateCheckResult, String> {
    updater::check_latest_release().await
}

#[tauri::command]
pub async fn install_app_update(app: tauri::AppHandle) -> Result<String, String> {
    updater::install_latest_update(&app).await
}

#[tauri::command]
pub async fn notion_import_search(token: String, query: String) -> Result<Vec<notion::NotionTarget>, String> {
    notion::import_search(&token, &query).await
}

#[derive(Debug, Clone, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotionImportResult {
    pub imported: u32,
    pub updated: u32,
    pub skipped: u32,
    pub failed: u32,
    pub errors: Vec<String>,
}

#[tauri::command]
pub async fn notion_import_run(
    state: State<'_, AppState>,
    token: String,
    target_id: String,
    target_kind: String,
) -> Result<NotionImportResult, String> {
    let (before_note_updated, before_folder_ids, mut snapshot) = {
        let data = lock_data(state.inner());
        let note_updated: std::collections::HashMap<String, String> = data
            .notes
            .iter()
            .map(|n| (n.id.clone(), n.updated_at.clone()))
            .collect();
        let folder_ids: std::collections::HashSet<String> =
            data.folders.iter().map(|f| f.id.clone()).collect();
        (note_updated, folder_ids, data.clone())
    };
    let outcome = notion::import_run(&token, &target_id, &target_kind, &mut snapshot).await?;
    {
        let mut data = lock_data(state.inner());
        let mut touched = false;
        for folder in snapshot.folders {
            if !before_folder_ids.contains(&folder.id)
                && !data.folders.iter().any(|f| f.id == folder.id)
            {
                data.folders.push(folder);
                touched = true;
            }
        }
        let mut merged_note_ids = Vec::new();
        for note in snapshot.notes {
            match before_note_updated.get(&note.id) {
                None => {
                    let dup_page = note.imported_notion_page_id.as_deref().is_some_and(|pid| {
                        data.notes
                            .iter()
                            .any(|n| n.imported_notion_page_id.as_deref() == Some(pid))
                    });
                    if !dup_page {
                        merged_note_ids.push(note.id.clone());
                        storage::upsert_note(&mut data, note);
                        touched = true;
                    }
                }
                Some(prev_ts) if note.updated_at != *prev_ts => {
                    if data
                        .notes
                        .iter()
                        .any(|n| n.id == note.id && n.updated_at == *prev_ts)
                    {
                        merged_note_ids.push(note.id.clone());
                        storage::upsert_note(&mut data, note);
                        touched = true;
                    }
                }
                Some(_) => {}
            }
        }
        for nid in &merged_note_ids {
            let chats = note_chat_sessions_for(&snapshot.popup_chat_sessions, nid);
            if merge_note_chat_sessions(&mut data.popup_chat_sessions, nid, chats) {
                touched = true;
            }
        }
        if touched {
            storage::save_snapshot(&data)?;
        }
    }
    Ok(NotionImportResult {
        imported: outcome.imported,
        updated: outcome.updated,
        skipped: outcome.skipped,
        failed: outcome.failed,
        errors: outcome.errors,
    })
}

#[tauri::command]
pub fn list_integration_adapters(state: State<AppState>) -> Vec<IntegrationAdapterInfo> {
    let data = lock_data(state.inner());
    integrations::list_adapters(&data.settings)
}

#[tauri::command]
pub async fn share_to_slack_cmd(state: State<'_, AppState>, note_id: String) -> Result<(), String> {
    let note = {
        let data = lock_data(state.inner());
        data.notes
            .iter()
            .find(|x| x.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?
    };
    integrations::send_slack_share(&note).await
}

#[tauri::command]
pub async fn send_webhook_cmd(state: State<'_, AppState>, note_id: String) -> Result<(), String> {
    let (note, url) = {
        let data = lock_data(state.inner());
        let n = data
            .notes
            .iter()
            .find(|x| x.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        (n, data.settings.generic_webhook_url.clone())
    };
    integrations::send_generic_webhook(&note, &url).await
}

#[tauri::command]
pub fn get_mcp_config_preview(app: tauri::AppHandle, state: State<AppState>) -> String {
    let resource_dir = app.path().resource_dir().ok();
    let data = lock_data(state.inner());
    integrations::build_mcp_config_preview(&data.settings, resource_dir.as_deref())
}

#[tauri::command]
pub fn copy_and_prepare_paste(app: tauri::AppHandle, text: String) -> Result<String, String> {
    app.clipboard()
        .write_text(text)
        .map_err(|e| format!("クリップボードへの書き込みに失敗: {e}"))?;
    if cfg!(target_os = "macos") {
        Ok("クリップボードにコピーしました。他アプリへ貼り付けるには、貼り付け先を選択して Cmd+V を押してください（自動ペーストには macOS の「システム設定＞プライバシーとセキュリティ＞アクセシビリティ」許可が必要です）。".to_string())
    } else if cfg!(target_os = "android") {
        Ok("クリップボードにコピーしました。貼り付け先の入力欄を長押しして「貼り付け」を選択してください。".to_string())
    } else {
        Ok("クリップボードにコピーしました。貼り付け先の入力欄にフォーカスを移して Ctrl+V で貼り付けできます（アプリへ勝手に文字を送信しません）。".to_string())
    }
}

#[tauri::command]
pub async fn get_upcoming_calendar_events_cmd(state: State<'_, AppState>) -> Result<Vec<CalendarEventMock>, String> {
    use chrono::{Local, Timelike};
    let ics_url = {
        let data = lock_data(state.inner());
        data.settings.calendar_ics_url.clone()
    };

    let now = Local::now();
    let hour = now.hour();
    let mut events = Vec::new();

    if let Some(active_app) = detect_active_meeting() {
        events.push(CalendarEventMock {
            id: "active-meeting".to_string(),
            title: format!("{} オンライン会議", active_app),
            start_time: format!("{:02}:00", hour),
            end_time: format!("{:02}:00", (hour + 1) % 24),
            participants: vec!["自分".to_string(), "相手".to_string()],
            provider: active_app,
        });
    }

    if !ics_url.trim().is_empty() {
        if let Ok(remote_events) = integrations::fetch_ics_calendar_events(&ics_url).await {
            events.extend(remote_events);
        }
    }

    // Parse local calendar.ics if user placed one in app_data_dir
    let ics_path = storage::app_data_dir().join("calendar.ics");
    if let Ok(ics_raw) = std::fs::read_to_string(&ics_path) {
        for block in ics_raw.split("BEGIN:VEVENT").skip(1).take(5) {
            let summary = block
                .lines()
                .find_map(|l| l.strip_prefix("SUMMARY:"))
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            if !summary.is_empty() {
                events.push(CalendarEventMock {
                    id: uuid::Uuid::new_v4().to_string(),
                    title: summary,
                    start_time: format!("{:02}:00", hour),
                    end_time: format!("{:02}:00", (hour + 1) % 24),
                    participants: vec!["自分".to_string()],
                    provider: "カレンダー (ICS)".to_string(),
                });
            }
        }
    }

    Ok(events)
}

#[tauri::command]
pub fn read_granola_local_cache_cmd() -> Result<String, String> {
    integrations::read_granola_local_cache()
}

#[tauri::command]
pub async fn fetch_granola_notes_cmd(api_key: Option<String>) -> Result<String, String> {
    integrations::fetch_granola_notes_api(api_key).await
}

#[tauri::command]
pub async fn create_issue_from_action_cmd(
    state: State<'_, AppState>,
    provider: String,
    title: String,
    body: String,
) -> Result<models::IssueCreateResult, String> {
    let settings = {
        let data = lock_data(state.inner());
        data.settings.clone()
    };
    let result = integrations::create_issue_from_action(&provider, &settings, &title, &body).await?;
    let mut data = lock_data(state.inner());
    storage::append_audit(&mut data, "issue_created", &format!("{}:{}", result.provider, result.key));
    storage::save_snapshot(&data)?;
    Ok(result)
}
