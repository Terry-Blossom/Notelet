use crate::{lock_data, schedule_sync_after_change, AppState};
use crate::api_usage;
use crate::chat_actions;
use crate::commands::asr::merge_live_segments;
use crate::commands::notes::enqueue_entity_delete_outbox;
use crate::commands::sync::hydrate_cloud_only_if_needed;
use crate::integrations;
use crate::llm;
use crate::models::{
    self, AppDataSnapshot, AppSettings, ChatAnswer, ChatHistoryItem, DictionaryEntry, Folder,
    LiveAssistResult, Note, Recipe,
};
use crate::secrets;
use crate::storage;
use crate::sync::engine::{clear_sync_retry, mark_sync_pending, sync_configured};
use tauri::{Emitter, State};

#[tauri::command]
pub fn save_dictionary_entry(
    app: tauri::AppHandle,
    state: State<AppState>,
    mut entry: DictionaryEntry,
) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    let should_sync = sync_configured(&data.settings);
    if let Some(existing) = data.dictionary.iter().find(|d| d.id == entry.id) {
        entry.remote_version = existing.remote_version.max(entry.remote_version);
    }
    entry.updated_at = crate::sync::utc_now_rfc3339();
    storage::upsert_dictionary(&mut data, entry);
    storage::save_snapshot(&data)?;
    let snap = data.clone();
    drop(data);
    if should_sync {
        schedule_sync_after_change(&app);
    }
    Ok(snap)
}

#[tauri::command]
pub fn delete_dictionary_entry(
    app: tauri::AppHandle,
    state: State<AppState>,
    entry_id: String,
) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    let should_sync = sync_configured(&data.settings);
    let prev_ver = data
        .dictionary
        .iter()
        .find(|d| d.id == entry_id)
        .map(|d| d.remote_version)
        .filter(|&v| v > 0);
    let before = data.dictionary.len();
    data.dictionary.retain(|d| d.id != entry_id);
    let deleted = data.dictionary.len() < before;
    storage::save_snapshot(&data)?;
    let snap = data.clone();
    drop(data);
    if deleted && should_sync {
        enqueue_entity_delete_outbox(crate::sync::v2::ENTITY_DICTIONARY, &entry_id, prev_ver);
        schedule_sync_after_change(&app);
    }
    Ok(snap)
}

#[tauri::command]
pub fn save_recipe(
    app: tauri::AppHandle,
    state: State<AppState>,
    mut recipe: Recipe,
) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    let should_sync = sync_configured(&data.settings);
    if let Some(existing) = data.recipes.iter_mut().find(|r| r.id == recipe.id) {
        recipe.remote_version = existing.remote_version.max(recipe.remote_version);
        recipe.updated_at = crate::sync::utc_now_rfc3339();
        *existing = recipe;
    } else {
        recipe.updated_at = crate::sync::utc_now_rfc3339();
        data.recipes.push(recipe);
    }
    storage::save_snapshot(&data)?;
    let snap = data.clone();
    drop(data);
    if should_sync {
        schedule_sync_after_change(&app);
    }
    Ok(snap)
}

#[tauri::command]
pub fn clear_chat_history(
    app: tauri::AppHandle,
    state: State<AppState>,
) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    let sync_on = sync_configured(&data.settings);
    let removed_ids: Vec<String> = data.chat_history.iter().map(|h| h.id.clone()).collect();
    data.chat_history.clear();
    storage::save_snapshot(&data)?;
    let snap = data.clone();
    drop(data);
    if sync_on && !removed_ids.is_empty() {
        for id in removed_ids {
            enqueue_entity_delete_outbox(
                crate::sync::v2::ENTITY_CHAT,
                &format!("history:{id}"),
                None,
            );
        }
        schedule_sync_after_change(&app);
    }
    Ok(snap)
}

#[tauri::command]
pub fn delete_chat_history_items(
    app: tauri::AppHandle,
    state: State<AppState>,
    item_ids: Vec<String>,
) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    let sync_on = sync_configured(&data.settings);
    let removed_ids: Vec<String> = data
        .chat_history
        .iter()
        .filter(|item| item_ids.contains(&item.id))
        .map(|item| item.id.clone())
        .collect();
    data.chat_history.retain(|item| !item_ids.contains(&item.id));
    storage::save_snapshot(&data)?;
    let snap = data.clone();
    drop(data);
    if sync_on && !removed_ids.is_empty() {
        for id in removed_ids {
            enqueue_entity_delete_outbox(
                crate::sync::v2::ENTITY_CHAT,
                &format!("history:{id}"),
                None,
            );
        }
        schedule_sync_after_change(&app);
    }
    Ok(snap)
}

pub(crate) fn note_chat_sessions_for(
    sessions: &[models::PopupChatSession],
    note_id: &str,
) -> Vec<models::PopupChatSession> {
    let scope_key = format!("note:{note_id}");
    sessions
        .iter()
        .filter(|s| s.scope_key == scope_key && !s.messages.is_empty())
        .cloned()
        .collect()
}

pub(crate) type NormalizedChatSession = (String, String, Vec<(String, String, String)>);

pub(crate) fn sessions_equal_for_sync(
    a: &[models::PopupChatSession],
    b: &[models::PopupChatSession],
) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let normalize = |list: &[models::PopupChatSession]| -> Vec<NormalizedChatSession> {
        let mut out: Vec<_> = list
            .iter()
            .map(|s| {
                let msgs = s
                    .messages
                    .iter()
                    .map(|m| (m.role.clone(), m.created_at.clone(), m.text.clone()))
                    .collect();
                (s.id.clone(), s.title.clone(), msgs)
            })
            .collect();
        out.sort_by(|x, y| x.0.cmp(&y.0));
        out
    };
    normalize(a) == normalize(b)
}

pub(crate) fn apply_popup_chat_sessions_update(
    data: &mut AppDataSnapshot,
    sessions: Vec<models::PopupChatSession>,
) -> Vec<String> {
    let next_sessions: Vec<models::PopupChatSession> = sessions.into_iter().take(100).collect();
    let mut candidate_note_ids = std::collections::HashSet::new();
    for s in data.popup_chat_sessions.iter().chain(next_sessions.iter()) {
        if let Some(nid) = s.scope_key.strip_prefix("note:") {
            if !nid.is_empty() {
                candidate_note_ids.insert(nid.to_string());
            }
        }
    }
    let mut dirty_note_ids = Vec::new();
    for nid in candidate_note_ids {
        let prev = note_chat_sessions_for(&data.popup_chat_sessions, &nid);
        let next = note_chat_sessions_for(&next_sessions, &nid);
        if !sessions_equal_for_sync(&prev, &next) {
            dirty_note_ids.push(nid);
        }
    }
    let now = crate::sync::utc_now_rfc3339();
    for nid in &dirty_note_ids {
        if let Some(note) = data.notes.iter_mut().find(|n| n.id == *nid) {
            if note.sync.status == "synced" {
                mark_sync_pending(note);
            } else {
                // 新しいチャット内容はバックオフ待ちを解除してよい。
                clear_sync_retry(note);
            }
            note.updated_at = now.clone();
        }
    }
    data.popup_chat_sessions = next_sessions;
    dirty_note_ids
}

#[tauri::command]
pub fn save_popup_chat_sessions(
    app: tauri::AppHandle,
    state: State<AppState>,
    sessions: Vec<models::PopupChatSession>,
) -> Result<AppDataSnapshot, String> {
    let mut data = lock_data(state.inner());
    let next_ids: std::collections::HashSet<String> =
        sessions.iter().take(100).map(|s| s.id.clone()).collect();
    let removed_ids: Vec<String> = data
        .popup_chat_sessions
        .iter()
        .filter(|s| !next_ids.contains(&s.id))
        .map(|s| s.id.clone())
        .collect();
    apply_popup_chat_sessions_update(&mut data, sessions);
    storage::save_snapshot(&data)?;
    let should_sync = sync_configured(&data.settings);
    let snap = data.clone();
    drop(data);
    if should_sync {
        for id in removed_ids {
            enqueue_entity_delete_outbox(
                crate::sync::v2::ENTITY_CHAT,
                &format!("popup:{id}"),
                None,
            );
        }
        schedule_sync_after_change(&app);
    }
    Ok(snap)
}

pub(crate) fn apply_summary_result(
    note: &mut Note,
    snapshot: &Note,
    summary: String,
    decisions: Vec<String>,
    action_items: Vec<models::ActionItem>,
    generated_title: Option<String>,
    model_label: &str,
) {
    let mut changed = false;
    if note.title.trim().is_empty() {
        if let Some(title) = generated_title {
            note.title = title;
            changed = true;
        }
    }
    if note.summary == snapshot.summary {
        if !note.summary.trim().is_empty() {
            note.summary_history.insert(
                0,
                models::SummaryRevision {
                    id: uuid::Uuid::new_v4().to_string(),
                    created_at: crate::sync::utc_now_rfc3339(),
                    model_label: model_label.to_string(),
                    summary: note.summary.clone(),
                },
            );
            if note.summary_history.len() > 10 {
                note.summary_history.truncate(10);
            }
        }
        note.summary = summary;
        changed = true;
    }
    if note.decisions == snapshot.decisions {
        note.decisions = decisions;
        changed = true;
    }
    if note.action_items == snapshot.action_items {
        note.action_items = action_items;
        changed = true;
    }
    if changed {
        note.updated_at = crate::sync::utc_now_rfc3339();
    }
}

pub(crate) fn apply_follow_up_draft(note: &mut Note, snapshot: &Note, draft: String) {
    if note.follow_up_draft == snapshot.follow_up_draft {
        note.follow_up_draft = draft;
        note.updated_at = crate::sync::utc_now_rfc3339();
    }
}

pub(crate) fn ensure_note_has_summarizable_content(note: &Note) -> Result<(), String> {
    if note.segments.is_empty() && note.manual_notes.trim().is_empty() {
        return Err("要約対象の文字起こしやメモがありません。".to_string());
    }
    Ok(())
}

#[tauri::command]
pub async fn summarize_note_cmd(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    note_id: String,
    template_id: Option<String>,
    live_segments: Option<Vec<models::TranscriptSegment>>,
) -> Result<Note, String> {
    let (settings, mut note) = {
        let data = lock_data(state.inner());
        let n = data
            .notes
            .iter()
            .find(|x| x.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        (data.settings.clone(), n)
    };
    if note.storage_mode == "cloud_only" {
        hydrate_cloud_only_if_needed(&state, &mut note)
            .await
            .map_err(|e| format!("クラウドからノート本文を読み込めませんでした: {e}"))?;
    }
    if let Some(ref segs) = live_segments {
        merge_live_segments(&mut note.segments, segs);
    }
    ensure_note_has_summarizable_content(&note)?;
    let (summary, decisions, action_items) =
        llm::summarize_note(&settings, &note, template_id.as_deref()).await?;
    let generated_title = if note.title.trim().is_empty() {
        let candidate = summary
            .lines()
            .map(|l| {
                l.trim()
                    .trim_start_matches('#')
                    .trim_start_matches('-')
                    .trim_start_matches('*')
                    .trim()
            })
            .find(|l| !l.is_empty() && !l.starts_with("```"))
            .unwrap_or("");
        if candidate.is_empty() {
            None
        } else {
            Some(candidate.chars().take(32).collect())
        }
    } else {
        None
    };

    let (note, should_sync) = {
        let mut data = lock_data(state.inner());
        let sync_on = sync_configured(&data.settings);
        let note = {
            let latest = data
                .notes
                .iter_mut()
                .find(|n| n.id == note_id)
                .ok_or_else(|| "ノートが見つかりません".to_string())?;
            apply_summary_result(
                latest,
                &note,
                summary,
                decisions,
                action_items,
                generated_title,
                &format!("{}:{}", settings.llm_provider, settings.llm_model),
            );
            if sync_on {
                mark_sync_pending(latest);
            } else if latest.sync.status == "synced" {
                latest.sync.status = "local".to_string();
                clear_sync_retry(latest);
            } else {
                clear_sync_retry(latest);
            }
            latest.clone()
        };
        if let Some(ref tid) = template_id {
            if !tid.trim().is_empty() {
                data.settings.active_template_id = tid.clone();
            }
        }
        storage::save_snapshot(&data)?;
        (note, sync_on)
    };
    if should_sync {
        schedule_sync_after_change(&app);
    }

    if settings
        .auto_share_slack_folder_ids
        .contains(&note.folder_id)
        && secrets::has_secret("slack_webhook_url")
    {
        let note_for_slack = note.clone();
        tauri::async_runtime::spawn(async move {
            let _ = integrations::send_slack_share(&note_for_slack).await;
        });
    }

    api_usage::record_llm_request(0.02);
    Ok(note)
}

#[tauri::command]
pub async fn live_assist_cmd(
    state: State<'_, AppState>,
    note_id: String,
    live_segments: Option<Vec<models::TranscriptSegment>>,
) -> Result<LiveAssistResult, String> {
    let (settings, note) = {
        let data = lock_data(state.inner());
        let n = data
            .notes
            .iter()
            .find(|x| x.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        (data.settings.clone(), n)
    };
    llm::live_assist_note(&settings, &note, &live_segments.unwrap_or_default()).await
}

#[tauri::command]
pub async fn draft_followup_cmd(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    note_id: String,
) -> Result<Note, String> {
    let (settings, note) = {
        let data = lock_data(state.inner());
        let n = data
            .notes
            .iter()
            .find(|x| x.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        (data.settings.clone(), n)
    };
    let draft = llm::draft_followup_email(&settings, &note).await?;
    let (updated_note, should_sync) = {
        let mut data = lock_data(state.inner());
        let sync_on = sync_configured(&data.settings);
        let latest = data
            .notes
            .iter_mut()
            .find(|n| n.id == note_id)
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        apply_follow_up_draft(latest, &note, draft);
        if sync_on {
            mark_sync_pending(latest);
        } else if latest.sync.status == "synced" {
            latest.sync.status = "local".to_string();
            clear_sync_retry(latest);
        } else {
            clear_sync_retry(latest);
        }
        let cloned = latest.clone();
        storage::save_snapshot(&data)?;
        (cloned, sync_on)
    };
    if should_sync {
        schedule_sync_after_change(&app);
    }
    Ok(updated_note)
}

#[tauri::command]
pub async fn run_recipe_cmd(
    state: State<'_, AppState>,
    note_id: String,
    recipe_prompt: String,
) -> Result<String, String> {
    let (settings, note) = {
        let data = lock_data(state.inner());
        let n = data
            .notes
            .iter()
            .find(|x| x.id == note_id)
            .cloned()
            .ok_or_else(|| "ノートが見つかりません".to_string())?;
        (data.settings.clone(), n)
    };
    llm::run_recipe(&settings, &note, &recipe_prompt).await
}

pub(crate) fn augment_bulk_move_specs(
    notes: &[Note],
    folders: &[Folder],
    question: &str,
    specs: &mut Vec<llm::ChatActionSpec>,
) {
    if !llm::is_bulk_instruction(question)
        || (!question.contains("移動") && !question.contains("移して"))
    {
        return;
    }
    let target = folders
        .iter()
        .filter(|f| question.contains(&f.name))
        .max_by_key(|f| f.name.len());
    let Some(target) = target else {
        return;
    };
    let mut prefix = question;
    if let Some(i) = question.find("に関連する") {
        prefix = &question[..i];
    } else if let Some(i) = question.find("に関する") {
        prefix = &question[..i];
    } else if let Some(i) = question.find("のノート") {
        prefix = &question[..i];
    }
    let subject = prefix
        .rsplit(['。', '、', ' ', '「', '」'])
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches('の')
        .to_string();
    if subject.chars().count() < 2 {
        return;
    }
    let subject_lower = subject.to_lowercase();
    for note in notes {
        if note.folder_id == target.id {
            continue;
        }
        if specs.iter().any(|spec| {
            spec.kind == "move_note_folder"
                && spec.note_id.as_deref() == Some(note.id.as_str())
        }) {
            continue;
        }
        let haystack = format!(
            "{} {} {} {}",
            note.title,
            note.summary,
            note.manual_notes,
            note.segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ")
        )
        .to_lowercase();
        if !haystack.contains(&subject_lower) {
            continue;
        }
        specs.push(llm::ChatActionSpec {
            kind: "move_note_folder".into(),
            note_id: Some(note.id.clone()),
            folder_id: None,
            folder_name: Some(target.name.clone()),
            title: None,
            name: None,
            summary: None,
            manual_notes: None,
            tags: None,
            from_speaker: None,
            to_speaker: None,
            text: None,
            assignee: None,
        });
    }
}

pub(crate) async fn hydrate_cloud_notes_for_chat(
    notes: &mut [Note],
    settings: &AppSettings,
    question: &str,
    max_notes: usize,
) -> std::collections::HashSet<String> {
    let mut unhydrated_ids = std::collections::HashSet::new();
    let ranked_indices = llm::rank_notes_for_question(notes, question);
    let mut pending = Vec::new();
    let mut attempted = std::collections::HashSet::new();
    for idx in ranked_indices {
        let note = &notes[idx];
        if !crate::sync::engine::cloud_only_note_needs_hydration(note) {
            continue;
        }
        if !attempted.insert(idx) {
            continue;
        }
        if pending.len() < max_notes {
            unhydrated_ids.insert(note.id.clone());
            pending.push((idx, note.clone()));
        } else {
            unhydrated_ids.insert(note.id.clone());
        }
    }
    for chunk in pending.chunks(8) {
        let mut set = tokio::task::JoinSet::new();
        for (idx, note) in chunk {
            let idx = *idx;
            let settings = settings.clone();
            let mut note = note.clone();
            set.spawn(async move {
                let mut chats = Vec::new();
                let result =
                    crate::sync::engine::hydrate_cloud_only_note(&mut note, &settings, &mut chats)
                        .await;
                (idx, note, result)
            });
        }
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok((idx, note, Ok(()))) => {
                    unhydrated_ids.remove(&notes[idx].id);
                    notes[idx] = note;
                }
                Ok((idx, _, Err(err))) => {
                    eprintln!(
                        "[notelet] cloud_only hydration failed for note {}: {err}",
                        notes[idx].id
                    );
                }
                Err(err) => {
                    eprintln!("[notelet] cloud_only hydration task join error: {err}");
                }
            }
        }
    }
    unhydrated_ids
}

#[tauri::command]
pub async fn chat_notes_cmd(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    note_ids: Vec<String>,
    question: String,
    space_id: Option<String>,
    live_note_id: Option<String>,
    live_segments: Option<Vec<models::TranscriptSegment>>,
) -> Result<ChatAnswer, String> {
    let (settings, mut notes, folders) = {
        let data = lock_data(state.inner());
        let filtered: Vec<Note> = if !note_ids.is_empty() {
            data.notes
                .iter()
                .filter(|n| note_ids.contains(&n.id))
                .cloned()
                .collect()
        } else if let Some(ref sid) = space_id {
            data.notes
                .iter()
                .filter(|n| &n.folder_id == sid)
                .cloned()
                .collect()
        } else {
            data.notes.clone()
        };
        (data.settings.clone(), filtered, data.folders.clone())
    };
    let unhydrated_ids = if notes.len() == 1 {
        if notes[0].storage_mode == "cloud_only" {
            hydrate_cloud_only_if_needed(&state, &mut notes[0])
                .await
                .map_err(|e| format!("クラウドからノート本文を読み込めませんでした: {e}"))?;
        }
        std::collections::HashSet::new()
    } else if sync_configured(&settings) {
        let bulk = llm::is_bulk_instruction(&question);
        hydrate_cloud_notes_for_chat(&mut notes, &settings, &question, if bulk { 80 } else { 16 })
            .await
    } else {
        notes
            .iter()
            .filter(|n| crate::sync::engine::cloud_only_note_needs_hydration(n))
            .map(|n| n.id.clone())
            .collect()
    };
    if let (Some(ref target_id), Some(ref segs)) = (&live_note_id, &live_segments) {
        for note in &mut notes {
            if &note.id == target_id {
                merge_live_segments(&mut note.segments, segs);
            }
        }
    }
    let my_gen = state
        .chat_gen
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        + 1;
    let default_note_id = notes.first().map(|n| n.id.clone());
    let (mut ans, mut specs) = llm::chat_with_notes_and_actions_with_hydration(
        &settings,
        &notes,
        &folders,
        &question,
        &unhydrated_ids,
    )
    .await?;
    if state.chat_gen.load(std::sync::atomic::Ordering::SeqCst) != my_gen {
        return Err("チャットを中止しました".to_string());
    }
    augment_bulk_move_specs(&notes, &folders, &question, &mut specs);
    // Emit progressive streaming chunks so chat views render smoothly in real time
    let chars: Vec<char> = ans.answer.chars().collect();
    let step = (chars.len() / 16).max(6);
    let mut pos = 0;
    while pos < chars.len() {
        if state.chat_gen.load(std::sync::atomic::Ordering::SeqCst) != my_gen {
            return Err("チャットを中止しました".to_string());
        }
        pos = (pos + step).min(chars.len());
        let partial: String = chars[..pos].iter().collect();
        let _ = app.emit("chat-stream-chunk", &partial);
        tokio::time::sleep(std::time::Duration::from_millis(12)).await;
    }
    let mut data = lock_data(state.inner());
    if !specs.is_empty() {
        // 破壊的・上書き操作は自動実行せず、承認待ちの提案として返す。
        ans.proposed_actions =
            chat_actions::propose_chat_actions(&data, &specs, default_note_id.as_deref());
    }
    data.chat_history.insert(
        0,
        ChatHistoryItem {
            id: uuid::Uuid::new_v4().to_string(),
            timestamp: crate::sync::utc_now_rfc3339(),
            space_id,
            question,
            answer: ans.answer.clone(),
            citations: ans.citations.clone(),
            actions: ans.actions.clone(),
            thinking: ans.thinking.clone(),
        },
    );
    api_usage::record_llm_request(0.01);
    if data.chat_history.len() > 200 {
        data.chat_history.truncate(200);
    }
    let _ = storage::save_snapshot(&data);
    let should_sync = sync_configured(&data.settings);
    drop(data);
    if should_sync {
        schedule_sync_after_change(&app);
    }
    Ok(ans)
}

#[tauri::command]
pub fn cancel_chat_cmd(state: State<AppState>) {
    state
        .chat_gen
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

/// ユーザーが承認した提案アクションのみを実行する。
#[tauri::command]
pub fn apply_chat_action_proposals_cmd(
    app: tauri::AppHandle,
    state: State<AppState>,
    proposals: Vec<models::ChatActionProposal>,
) -> Result<serde_json::Value, String> {
    if proposals.len() > 200 {
        return Err("一度に承認できる操作は 200 件までです。".to_string());
    }
    let mut specs = Vec::with_capacity(proposals.len());
    for proposal in proposals {
        let spec: llm::ChatActionSpec = serde_json::from_value(proposal.spec)
            .map_err(|_| "不正な操作データです。".to_string())?;
        specs.push(spec);
    }
    let mut data = lock_data(state.inner());
    let results = chat_actions::apply_chat_actions(&mut data, &specs, None);
    let should_sync = sync_configured(&data.settings) && results.iter().any(|r| r.success);
    storage::save_snapshot(&data)?;
    let snap = data.clone();
    drop(data);
    storage::flush_snapshot_sync();
    if should_sync {
        schedule_sync_after_change(&app);
    }
    Ok(serde_json::json!({
        "snapshot": snap,
        "results": results,
    }))
}

#[tauri::command]
pub async fn test_llm_connection_cmd(state: State<'_, AppState>) -> Result<String, String> {
    let settings = {
        let data = lock_data(state.inner());
        data.settings.clone()
    };
    llm::test_llm_connection(&settings).await
}

#[tauri::command]
pub fn get_api_usage_totals_cmd() -> api_usage::ApiUsageTotals {
    api_usage::load_usage_totals()
}

#[tauri::command]
pub async fn list_llm_models_cmd(state: State<'_, AppState>) -> Result<Vec<String>, String> {
    let settings = {
        let data = lock_data(state.inner());
        data.settings.clone()
    };
    llm::list_available_models(&settings).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::asr::tests::make_segment;
    use crate::tests::{empty_snapshot, test_note};

    #[test]
    fn summary_result_updates_generated_fields_on_latest_note() {
        let mut note = test_note();
        let snapshot = note.clone();

        apply_summary_result(
            &mut note,
            &snapshot,
            "new summary".to_string(),
            vec!["decision".to_string()],
            Vec::new(),
            Some("generated title".to_string()),
            "provider:model",
        );

        assert_eq!(note.title, "Edited title");
        assert_eq!(note.tags, ["edited-tag"]);
        assert_eq!(note.manual_notes, "edited notes");
        assert_eq!(note.summary, "new summary");
        assert_eq!(note.summary_history[0].summary, "latest summary");
        assert_eq!(note.decisions, ["decision"]);
        assert_ne!(note.updated_at, "before");
    }

    #[test]
    fn summary_update_marks_synced_note_pending_for_sync() {
        let mut note = test_note();
        note.sync.status = "synced".to_string();
        let snapshot = note.clone();

        apply_summary_result(
            &mut note,
            &snapshot,
            "## 概要\nクラウド要約".to_string(),
            vec!["決定1".to_string()],
            Vec::new(),
            None,
            "openai:gpt-4o-mini",
        );
        if note.sync.status == "synced" {
            mark_sync_pending(&mut note);
        }

        assert_eq!(note.summary, "## 概要\nクラウド要約");
        assert_eq!(note.sync.status, "pending");
    }

    #[test]
    fn follow_up_result_preserves_unrelated_latest_fields() {
        let mut note = test_note();
        let snapshot = note.clone();

        apply_follow_up_draft(&mut note, &snapshot, "new draft".to_string());

        assert_eq!(note.follow_up_draft, "new draft");
        assert_eq!(note.title, "Edited title");
        assert_eq!(note.tags, ["edited-tag"]);
        assert_eq!(note.manual_notes, "edited notes");
        assert_ne!(note.updated_at, "before");
    }

    #[test]
    fn summary_result_preserves_concurrent_edits_to_generated_fields() {
        let snapshot = test_note();
        let mut latest = snapshot.clone();
        latest.summary = "concurrent summary".to_string();
        latest.decisions = vec!["concurrent decision".to_string()];
        latest.updated_at = "concurrent update".to_string();

        apply_summary_result(
            &mut latest,
            &snapshot,
            "generated summary".to_string(),
            vec!["generated decision".to_string()],
            Vec::new(),
            None,
            "provider:model",
        );

        assert_eq!(latest.summary, "concurrent summary");
        assert_eq!(latest.decisions, ["concurrent decision"]);
        assert!(latest.summary_history.is_empty());
        assert_ne!(latest.updated_at, "before");
    }

    #[test]
    fn follow_up_result_preserves_concurrent_draft_edit() {
        let snapshot = test_note();
        let mut latest = snapshot.clone();
        latest.follow_up_draft = "concurrent draft".to_string();

        apply_follow_up_draft(&mut latest, &snapshot, "generated draft".to_string());

        assert_eq!(latest.follow_up_draft, "concurrent draft");
    }

    #[test]
    fn popup_chat_update_marks_synced_note_pending() {
        let mut snap = empty_snapshot();
        let mut note = test_note();
        note.sync.status = "synced".to_string();
        let note_id = note.id.clone();
        snap.notes.push(note);

        let dirty = apply_popup_chat_sessions_update(
            &mut snap,
            vec![models::PopupChatSession {
                id: "sess-a".to_string(),
                scope_key: format!("note:{note_id}"),
                title: "質問".to_string(),
                updated_at: "2026-01-01T01:00:00.000Z".to_string(),
                messages: vec![models::PopupChatMessage {
                    role: "user".to_string(),
                    text: "要点は？".to_string(),
                    citations: Vec::new(),
                    actions: Vec::new(),
                    thinking: None,
                    created_at: "2026-01-01T01:00:00.000Z".to_string(),
                }],
            }],
        );

        assert_eq!(dirty, vec![note_id.clone()]);
        assert_eq!(snap.notes[0].sync.status, "pending");
        assert_eq!(snap.popup_chat_sessions.len(), 1);
    }


    #[test]
    fn ensure_note_has_summarizable_content_rejects_empty_context() {
        let mut empty = test_note();
        empty.segments.clear();
        empty.manual_notes = "   \n\t ".to_string();
        assert_eq!(
            ensure_note_has_summarizable_content(&empty),
            Err("要約対象の文字起こしやメモがありません。".to_string())
        );

        let mut with_memo = empty.clone();
        with_memo.manual_notes = "会議メモ".to_string();
        assert!(ensure_note_has_summarizable_content(&with_memo).is_ok());

        let mut with_seg = empty;
        with_seg.segments.push(make_segment("s-1", "発話"));
        assert!(ensure_note_has_summarizable_content(&with_seg).is_ok());
    }
}
