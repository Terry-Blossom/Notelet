use crate::{lock_data, schedule_sync_after_change, AppState};
use crate::api_usage;
use crate::asr;
use crate::commands::notes::bump_monotonic_updated_at;
use crate::models::{self, AsrModelInfo, Note};
use crate::net_security;
use crate::storage;
use crate::sync::engine::{clear_sync_retry, mark_sync_pending, sync_configured};
use tauri::{Emitter, State};

#[tauri::command]
pub fn list_asr_models(state: State<AppState>) -> Vec<AsrModelInfo> {
    let data = lock_data(state.inner());
    asr::list_models(&data.settings)
}

#[tauri::command]
pub async fn download_asr_model(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    model_id: String,
) -> Result<String, String> {
    if cfg!(target_os = "android") {
        return Err("ローカルモデルのダウンロードはデスクトップ版の機能です。Android ではクラウド ASR を利用してください。".to_string());
    }
    let settings = lock_data(state.inner()).settings.clone();
    asr::download_whisper_model(&app, &model_id, &settings).await
}

#[tauri::command]
pub async fn install_asr_runtime(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    kind: String,
) -> Result<String, String> {
    if cfg!(target_os = "android") {
        return Err("ローカル実行エンジンの導入はデスクトップ版の機能です。Android ではクラウド ASR を利用してください。".to_string());
    }
    let installed_path = asr::install_runtime_binary(&app, &kind).await?;
    let mut data = lock_data(state.inner());
    if kind == "whisper" {
        data.settings.whisper_cli_path = installed_path.clone();
    } else if kind == "parakeet" {
        data.settings.parakeet_cli_path = installed_path.clone();
    }
    storage::save_snapshot(&data)?;
    Ok(installed_path)
}

#[tauri::command]
pub fn detect_gpu_capabilities_cmd() -> models::GpuCapabilities {
    asr::detect_gpu_capabilities()
}

pub(crate) fn should_decrypt_retained_audio(
    wav_path: &str,
    wav_exists: bool,
    note_audio_path: Option<&str>,
    note_audio_encrypted: bool,
) -> bool {
    if !note_audio_encrypted {
        return false;
    }
    let trimmed = wav_path.trim();
    let is_enc_ext = std::path::Path::new(trimmed)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("enc"))
        .unwrap_or(false);
    trimmed.is_empty()
        || !wav_exists
        || is_enc_ext
        || note_audio_path.map(str::trim) == Some(trimmed)
}

pub(crate) fn remove_managed_temp_recording(path_str: &str) {
    let trimmed = path_str.trim();
    if trimmed.is_empty() {
        return;
    }
    let Some(canonical) = storage::validate_managed_audio_path(trimmed) else {
        return;
    };
    let Ok(temp_root) = std::fs::canonicalize(storage::app_data_dir().join("temp_recordings"))
    else {
        return;
    };
    if !storage::path_is_within(&temp_root, &canonical) {
        return;
    }
    let fname = canonical.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if !fname.starts_with("rec_")
        || !canonical
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("wav"))
            .unwrap_or(false)
    {
        return;
    }
    if let Err(e) = std::fs::remove_file(&canonical) {
        if e.kind() != std::io::ErrorKind::NotFound {
            eprintln!(
                "[asr] 管理下の一時録音ファイル削除に失敗 ({}): {e}",
                canonical.display()
            );
        }
    }
}

pub(crate) fn should_skip_full_transcribe(
    realtime_used: bool,
    has_live_segments: bool,
    had_live_gap: bool,
) -> bool {
    realtime_used && has_live_segments && !had_live_gap
}

fn take_live_gap(state: &AppState, note_id: &str) -> bool {
    crate::commands::recording::remove_live_gap(&state.live_gap_note_ids, note_id)
}

pub(crate) fn apply_transcription_result_to_note(latest: &mut Note, note: Note) {
    latest.segments = note.segments;
    latest.audio_path = note.audio_path;
    latest.audio_encrypted = note.audio_encrypted;
    if latest.duration_sec == 0 && note.duration_sec > 0 {
        latest.duration_sec = note.duration_sec;
    }
    latest.diarization_supported = note.diarization_supported;
    latest.asr_model_id = note.asr_model_id;
    latest.asr_provider_label = note.asr_provider_label;
    latest.transcribe_pending = note.transcribe_pending;
    if crate::sync::parse_rfc3339_millis(&note.updated_at)
        > crate::sync::parse_rfc3339_millis(&latest.updated_at)
    {
        latest.updated_at = note.updated_at;
    }
}

#[tauri::command]
pub async fn transcribe_recording(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    wav_path: String,
    note_id: String,
    append: Option<bool>,
    live_segments: Option<Vec<models::TranscriptSegment>>,
    realtime_used: Option<bool>,
) -> Result<Note, String> {
    let _sync_protect_guard = state.sync_protection.acquire_guard(note_id.clone());
    let (settings, dictionary, existing_note) = {
        let data = lock_data(state.inner());
        let note = data.notes.iter().find(|n| n.id == note_id).cloned();
        (data.settings.clone(), data.dictionary.clone(), note)
    };

    let Some(mut note) = existing_note else {
        remove_managed_temp_recording(&wav_path);
        return Err("対象ノートが見つかりません".to_string());
    };
    let append_audio = append.unwrap_or(false);
    let existing_audio = if append_audio {
        note.audio_path.as_ref().and_then(|p| {
            let path = std::path::Path::new(p);
            if path.exists() {
                storage::read_retained_audio_bytes(p, note.audio_encrypted).ok()
            } else {
                None
            }
        })
    } else {
        None
    };
    let existing_duration_ms = existing_audio
        .as_deref()
        .and_then(storage::wav_duration_ms)
        .unwrap_or_else(|| {
            if append_audio {
                note.segments.iter().map(|s| s.end_ms).max().unwrap_or(0)
            } else {
                0
            }
        });
    let mut raw_path = std::path::PathBuf::from(&wav_path);
    if !wav_path.trim().is_empty() && !storage::is_managed_audio_path(&wav_path) {
        return Err("管理外の音声ファイルは文字起こしできません。".to_string());
    }
    let mut used_retained_copy = false;
    let mut cleanup_decrypted: Option<std::path::PathBuf> = None;

    let raw_exists = raw_path.exists();
    if wav_path.trim().is_empty()
        || !raw_exists
        || should_decrypt_retained_audio(
            &wav_path,
            raw_exists,
            note.audio_path.as_deref(),
            note.audio_encrypted,
        )
    {
        if let Some(ref ap) = note.audio_path {
            let ap_path = std::path::Path::new(ap);
            if ap_path.exists() {
                match storage::read_retained_audio_bytes(ap, note.audio_encrypted) {
                    Ok(bytes) => {
                        let temp_dir = storage::app_data_dir().join("temp_recordings");
                        let _ = std::fs::create_dir_all(&temp_dir);
                        let dec_path = temp_dir.join(format!("dec_{}.wav", uuid::Uuid::new_v4()));
                        if std::fs::write(&dec_path, &bytes).is_ok() {
                            raw_path = dec_path.clone();
                            used_retained_copy = true;
                            cleanup_decrypted = Some(dec_path);
                        }
                    }
                    Err(e) => {
                        eprintln!(
                            "[asr] 保持音声の復号・読み込みに失敗 (note_id={}): {e}",
                            note.id
                        );
                    }
                }
            }
        }
    }

    let _ = app.emit(
        "asr-transcribe-progress",
        serde_json::json!({
            "note_id": note.id,
            "progress": 10,
            "label": "音声を最適化中..."
        }),
    );
    let norm_input = raw_path.clone();
    let (path, detected_dur_sec) =
        tokio::task::spawn_blocking(move || storage::normalize_media_to_16k_wav(&norm_input))
            .await
            .map_err(|e| format!("音声最適化タスクに失敗しました: {e}"))?;
    if detected_dur_sec == 0 {
        if let Some(ref dec) = cleanup_decrypted {
            let _ = std::fs::remove_file(dec);
        }
        if used_retained_copy && path != raw_path {
            let _ = std::fs::remove_file(&path);
        }
        if !used_retained_copy {
            remove_managed_temp_recording(&wav_path);
        }
        return Err("音声データが含まれていません。ファイルが破損していないか確認してください。".to_string());
    }
    // If a 1-session Soniox real-time WebSocket stream ran for this recording and completed
    // cleanly, use its finalized segments directly without re-transcribing the WAV (zero double billing).
    // If the WebSocket disconnected or produced no segments, fall back to client-provided live segments
    // (when realtime was used) or to full WAV transcription as a last resort.
    let ws_result_opt = if !used_retained_copy
        && settings.active_asr_provider == models::AsrProviderKind::CloudSoniox
    {
        let rx = state
            .soniox_ws_result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(rx) = rx {
            let _ = app.emit(
                "asr-transcribe-progress",
                serde_json::json!({
                    "note_id": note.id,
                    "progress": 60,
                    "label": "リアルタイム文字起こしを確定中..."
                }),
            );
            match tokio::time::timeout(std::time::Duration::from_secs(12), rx).await {
                Ok(Ok(res)) if res.completed_cleanly && !res.segments.is_empty() => Some(res),
                _ => None,
            }
        } else {
            None
        }
    } else {
        // Drain any stale Soniox WS result so it doesn't leak into the next recording.
        let _ = state
            .soniox_ws_result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        None
    };

    let live_segments = live_segments.unwrap_or_default();
    let realtime_used = realtime_used.unwrap_or(false);
    let has_live_segments = !live_segments.is_empty();
    let had_live_gap = take_live_gap(state.inner(), &note.id);
    let ws_result_opt = if had_live_gap { None } else { ws_result_opt };

    let transcribe_res = if let Some(ws_res) = ws_result_opt {
        Ok((ws_res.segments, true, ws_res.model_label))
    } else if should_skip_full_transcribe(realtime_used, has_live_segments, had_live_gap) {
        let _ = app.emit(
            "asr-transcribe-progress",
            serde_json::json!({
                "note_id": note.id,
                "progress": 60,
                "label": "リアルタイム文字起こしを確定中..."
            }),
        );
        let model_name = if settings.asr_custom_model.trim().is_empty() {
            settings.active_asr_model_id.clone()
        } else {
            settings.asr_custom_model.clone()
        };
        Ok((live_segments.clone(), false, model_name))
    } else {
        let trimmed_vad_path = if settings.silence_skip_enabled {
            let vad_input = path.clone();
            tokio::task::spawn_blocking(move || asr::trim_long_silence_wav(&vad_input))
                .await
                .unwrap_or(None)
        } else {
            None
        };
        let transcribe_input = trimmed_vad_path.as_deref().unwrap_or(&path);
        let progress_label = if had_live_gap {
            "欠落区間を補完するため全体を再文字起こし中..."
        } else {
            "文字起こし中..."
        };
        let _ = app.emit(
            "asr-transcribe-progress",
            serde_json::json!({
                "note_id": note.id,
                "progress": 20,
                "label": progress_label
            }),
        );
        {
            let mut data = lock_data(state.inner());
            if let Some(latest) = data.notes.iter_mut().find(|n| n.id == note.id) {
                latest.transcribe_pending = true;
                let _ = storage::save_snapshot(&data);
            }
        }
        let res = asr::transcribe_wav_with_progress(
            transcribe_input,
            &settings,
            &dictionary,
            Some((&app, &note.id)),
        )
        .await;
        if let Some(ref tv) = trimmed_vad_path {
            let _ = std::fs::remove_file(tv);
        }
        res
    };

    let (mut segments, diarization_supported, model_name) = match transcribe_res {
        Ok(ok) => ok,
        Err(err) => {
            let _ = app.emit(
                "asr-transcribe-progress",
                serde_json::json!({
                    "note_id": note.id,
                    "progress": 100,
                    "label": "エラー"
                }),
            );
            if let Some(ref dec) = cleanup_decrypted {
                let _ = std::fs::remove_file(dec);
            }
            if used_retained_copy && path != raw_path {
                let _ = std::fs::remove_file(&path);
            }
            // Even when transcription fails, preserve the recorded audio so the user can retry
            if !used_retained_copy && path.exists() {
                let retain_source = if let Some(ref old) = existing_audio {
                    storage::concat_wav_audio(old, &path).unwrap_or_else(|_| path.clone())
                } else {
                    path.clone()
                };
                match storage::retain_audio_file(&retain_source, &note.id, settings.encrypt_retained_audio) {
                    Ok((retained_path, encrypted)) => {
                        let _ = std::fs::remove_file(&path);
                        if retain_source != path {
                            let _ = std::fs::remove_file(&retain_source);
                        }
                        storage::remove_file_if_exists(&wav_path);
                        let now_ts = crate::sync::utc_now_rfc3339();
                        let mut data = lock_data(state.inner());
                        if let Some(latest) = data.notes.iter_mut().find(|n| n.id == note.id) {
                            latest.audio_path = Some(retained_path);
                            latest.audio_encrypted = encrypted;
                            latest.transcribe_pending = true;
                            bump_monotonic_updated_at(&mut latest.updated_at, &now_ts);
                            let _ = storage::save_snapshot(&data);
                        } else {
                            storage::remove_file_if_exists(&retained_path);
                        }
                    }
                    Err(e) => {
                        eprintln!(
                            "[asr] 文字起こし失敗後の音声保持保存に失敗 (note_id={}): {e}",
                            note.id
                        );
                    }
                }
            }
            return Err(err);
        }
    };
    note.transcribe_pending = false;
    let _ = app.emit(
        "asr-transcribe-progress",
        serde_json::json!({
            "note_id": note.id,
            "progress": 95,
            "label": "音声・ノートを保存中..."
        }),
    );

    if append_audio && existing_duration_ms > 0 {
        for seg in segments.iter_mut() {
            seg.start_ms = seg.start_ms.saturating_add(existing_duration_ms);
            seg.end_ms = seg.end_ms.saturating_add(existing_duration_ms);
        }
    }

    if settings.enable_local_diarization
        && matches!(
            settings.active_asr_provider,
            models::AsrProviderKind::LocalWhisper
                | models::AsrProviderKind::LocalParakeet
                | models::AsrProviderKind::LocalQwen
        )
        && asr::apply_local_heuristic_diarization(
            &mut segments,
            &settings.user_speaker_name,
            &settings.remote_speaker_name,
        )
    {
        note.diarization_supported = true;
    } else {
        note.diarization_supported = diarization_supported;
    }

    let new_segments = segments;
    let computed_duration_sec = if note.duration_sec == 0 && detected_dur_sec > 0 {
        detected_dur_sec
    } else if note.duration_sec == 0 {
        new_segments
            .last()
            .map(|last| (last.end_ms / 1000).max(1))
            .unwrap_or(0)
    } else {
        note.duration_sec
    };
    let mut newly_retained_path: Option<String> = None;
    let mut retained_audio_update: Option<(Option<String>, bool)> = None;
    note.asr_model_id = settings.active_asr_model_id.clone();
    note.asr_provider_label = model_name;
    note.updated_at = crate::sync::utc_now_rfc3339();

    if used_retained_copy {
        if let Some(ref dec) = cleanup_decrypted {
            let _ = std::fs::remove_file(dec);
        }
        if path != raw_path {
            let _ = std::fs::remove_file(&path);
        }
    } else if path.exists() {
        let retain_source = if let Some(ref old) = existing_audio {
            storage::concat_wav_audio(old, &path).unwrap_or_else(|_| path.clone())
        } else {
            path.clone()
        };
        match storage::retain_audio_file(&retain_source, &note.id, settings.encrypt_retained_audio) {
            Ok((retained_path, encrypted)) => {
                let _ = std::fs::remove_file(&path);
                if retain_source != path {
                    let _ = std::fs::remove_file(&retain_source);
                }
                storage::remove_file_if_exists(&wav_path);
                newly_retained_path = Some(retained_path.clone());
                retained_audio_update = Some((Some(retained_path), encrypted));
            }
            Err(e) => {
                eprintln!(
                    "[asr] 文字起こし完了後の音声保持保存に失敗 (note_id={}): {e}",
                    note.id
                );
            }
        }
    }

    if settings.delete_audio_after_transcribe {
        if let Some((Some(ref p), _)) = retained_audio_update {
            storage::remove_file_if_exists(p);
        } else if let Some(ref p) = note.audio_path {
            storage::remove_file_if_exists(p);
        }
        newly_retained_path = None;
        retained_audio_update = Some((None, false));
    }

    let _ = app.emit(
        "asr-transcribe-progress",
        serde_json::json!({
            "note_id": note.id,
            "progress": 100,
            "label": "完了"
        }),
    );

    let now_ts = crate::sync::utc_now_rfc3339();
    let (final_note, should_sync) = {
        let mut data = lock_data(state.inner());
        let sync_on = sync_configured(&data.settings);
        let Some(latest) = data.notes.iter_mut().find(|n| n.id == note.id) else {
            if let Some(ref p) = newly_retained_path {
                storage::remove_file_if_exists(p);
            }
            return Err("対象ノートは文字起こし中に削除されました。".to_string());
        };
        if let Some((new_audio_path, new_enc)) = retained_audio_update {
            note.audio_path = new_audio_path;
            note.audio_encrypted = new_enc;
        } else {
            note.audio_path = latest.audio_path.clone();
            note.audio_encrypted = latest.audio_encrypted;
        }
        note.segments =
            finalize_note_segments(&latest.segments, new_segments, append_audio, &live_segments);
        note.duration_sec = computed_duration_sec;
        apply_transcription_result_to_note(latest, note);
        bump_monotonic_updated_at(&mut latest.updated_at, &now_ts);
        if sync_on {
            mark_sync_pending(latest);
        } else if latest.sync.status == "synced" {
            latest.sync.status = "local".to_string();
            clear_sync_retry(latest);
        } else {
            clear_sync_retry(latest);
        }
        let cloned = latest.clone();
        storage::append_audit(&mut data, "transcribed", &format!("note_id={}", cloned.id));
        storage::save_snapshot(&data)?;
        (cloned, sync_on)
    };
    if should_sync {
        schedule_sync_after_change(&app);
    }
    api_usage::record_asr_request(u32::try_from(final_note.duration_sec).unwrap_or(u32::MAX));
    Ok(final_note)
}

#[tauri::command]
pub async fn transcribe_uploaded_audio(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    file_name: String,
    bytes: Vec<u8>,
    note_id: String,
) -> Result<Note, String> {
    let temp_dir = storage::app_data_dir().join("temp_recordings");
    let _ = std::fs::create_dir_all(&temp_dir);
    let safe_name = file_name.replace(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '_', "_");
    let temp_path = temp_dir.join(format!("upload_{}_{}", uuid::Uuid::new_v4(), safe_name));
    std::fs::write(&temp_path, &bytes).map_err(|e| format!("アップロードファイルの一時保存に失敗: {e}"))?;
    let path_str = temp_path.to_string_lossy().to_string();
    transcribe_recording(app, state, path_str, note_id, Some(false), None, None).await
}

#[tauri::command]
pub async fn transcribe_uploaded_url(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    url: String,
    note_id: String,
) -> Result<Note, String> {
    let parsed = net_security::validate_remote_url(&url)?;
    let trimmed = parsed.as_str().to_string();
    let temp_dir = storage::app_data_dir().join("temp_recordings");
    let _ = std::fs::create_dir_all(&temp_dir);
    let url_path = trimmed.split('?').next().unwrap_or(&trimmed);
    let ext = url_path
        .rsplit('.')
        .next()
        .filter(|e| matches!(e.to_ascii_lowercase().as_str(), "mp4" | "mov" | "webm" | "mkv" | "mp3" | "wav" | "m4a" | "ogg" | "flac"))
        .unwrap_or("mp4");
    let temp_path = temp_dir.join(format!("url_{}.{}", uuid::Uuid::new_v4(), ext));

    let bytes = net_security::download_remote_bytes(&trimmed, 5).await?;
    std::fs::write(&temp_path, &bytes)
        .map_err(|e| format!("一時ファイルの保存に失敗: {e}"))?;

    let path_str = temp_path.to_string_lossy().to_string();
    transcribe_recording(app, state, path_str, note_id, Some(false), None, None).await
}

/// Merge live transcript segments into `target`, preserving order and
/// skipping segments whose non-empty `id` is already present in `target`.
pub(crate) fn merge_live_segments(
    target: &mut Vec<models::TranscriptSegment>,
    live: &[models::TranscriptSegment],
) {
    if live.is_empty() {
        return;
    }
    let mut seen: std::collections::HashSet<String> = target
        .iter()
        .filter(|s| !s.id.is_empty())
        .map(|s| s.id.clone())
        .collect();
    for seg in live {
        if seg.id.is_empty() || seen.insert(seg.id.clone()) {
            target.push(seg.clone());
        }
    }
}

/// Resolve final note segments when persisting transcription output.
///
/// - Preserves `latest_segments` if `new_segments` is empty (avoid empty overwrites).
/// - Replaces `latest_segments` when `append_audio` is false.
/// - When appending, strips live draft IDs from this recording session out of
///   `latest_segments` before merging `new_segments` with ID deduplication.
pub(crate) fn finalize_note_segments(
    latest_segments: &[models::TranscriptSegment],
    new_segments: Vec<models::TranscriptSegment>,
    append_audio: bool,
    live_segments: &[models::TranscriptSegment],
) -> Vec<models::TranscriptSegment> {
    if new_segments.is_empty() && !latest_segments.is_empty() {
        return latest_segments.to_vec();
    }
    if !append_audio {
        return new_segments;
    }
    if !latest_segments.is_empty() && !new_segments.is_empty() {
        let live_ids: std::collections::HashSet<&str> = live_segments
            .iter()
            .filter(|s| !s.id.is_empty())
            .map(|s| s.id.as_str())
            .collect();
        let mut base: Vec<models::TranscriptSegment> = latest_segments
            .iter()
            .filter(|s| s.id.is_empty() || !live_ids.contains(s.id.as_str()))
            .cloned()
            .collect();
        merge_live_segments(&mut base, &new_segments);
        return base;
    }
    new_segments
}

#[tauri::command]
pub async fn test_cloud_asr_connection_cmd(provider: models::AsrProviderKind) -> Result<String, String> {
    asr::test_cloud_asr_connection(&provider).await
}

#[tauri::command]
pub async fn list_cloud_asr_models_cmd(
    state: State<'_, AppState>,
    provider: models::AsrProviderKind,
) -> Result<Vec<String>, String> {
    let settings = {
        let data = lock_data(state.inner());
        data.settings.clone()
    };
    asr::list_cloud_asr_models(&provider, &settings).await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::tests::test_note;

    pub(crate) fn make_segment(id: &str, text: &str) -> models::TranscriptSegment {
        models::TranscriptSegment {
            id: id.to_string(),
            start_ms: 0,
            end_ms: 1000,
            speaker: "S1".to_string(),
            text: text.to_string(),
        }
    }

    #[test]
    fn merge_live_segments_appends_all_for_new_recording() {
        let mut target = Vec::new();
        let live = vec![make_segment("live-1", "one"), make_segment("live-2", "two")];
        merge_live_segments(&mut target, &live);
        assert_eq!(target, live);
    }

    #[test]
    fn merge_live_segments_appends_shorter_live_to_existing_recording() {
        let mut target = vec![
            make_segment("seg-1", "first"),
            make_segment("seg-2", "second"),
            make_segment("seg-3", "third"),
        ];
        let live = vec![make_segment("live-4", "fourth")];
        merge_live_segments(&mut target, &live);
        assert_eq!(target.len(), 4);
        assert_eq!(target[3].id, "live-4");
    }

    #[test]
    fn merge_live_segments_deduplicates_non_empty_ids_and_keeps_empty_ids() {
        let mut target = vec![
            make_segment("seg-1", "existing-1"),
            make_segment("seg-2", "existing-2"),
        ];
        let live = vec![
            make_segment("seg-2", "duplicate-of-existing"),
            make_segment("live-1", "new-1"),
            make_segment("live-1", "duplicate-in-live"),
            make_segment("", "empty-id-1"),
            make_segment("", "empty-id-2"),
        ];
        merge_live_segments(&mut target, &live);
        let ids_and_texts: Vec<(&str, &str)> = target
            .iter()
            .map(|s| (s.id.as_str(), s.text.as_str()))
            .collect();
        assert_eq!(
            ids_and_texts,
            vec![
                ("seg-1", "existing-1"),
                ("seg-2", "existing-2"),
                ("live-1", "new-1"),
                ("", "empty-id-1"),
                ("", "empty-id-2"),
            ]
        );
    }

    #[test]
    fn should_decrypt_retained_audio_handles_encrypted_and_plain_paths() {
        assert!(should_decrypt_retained_audio(
            "/data/audio/n1.wav.enc",
            true,
            None,
            true
        ));
        assert!(should_decrypt_retained_audio(
            "/data/audio/n1.WAV.ENC",
            true,
            None,
            true
        ));
        assert!(should_decrypt_retained_audio(
            "/data/audio/n1.bin",
            true,
            Some("/data/audio/n1.bin"),
            true
        ));
        assert!(should_decrypt_retained_audio(
            "",
            false,
            Some("/data/audio/n1.wav.enc"),
            true
        ));
        assert!(should_decrypt_retained_audio(
            "/data/temp_recordings/missing.wav",
            false,
            Some("/data/audio/n1.wav.enc"),
            true
        ));
        assert!(!should_decrypt_retained_audio(
            "/data/temp_recordings/rec_1.wav",
            true,
            Some("/data/audio/n1.wav.enc"),
            true
        ));
        assert!(!should_decrypt_retained_audio(
            "/data/audio/n1.wav.enc",
            true,
            Some("/data/audio/n1.wav.enc"),
            false
        ));
    }

    #[test]
    fn apply_transcription_result_to_note_syncs_transcribe_pending() {
        let mut latest = Note {
            id: "n1".to_string(),
            title: "t".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
            duration_sec: 0,
            folder_id: "personal".to_string(),
            tags: Vec::new(),
            participants: Vec::new(),
            manual_notes: "keep".to_string(),
            segments: Vec::new(),
            summary: String::new(),
            decisions: Vec::new(),
            action_items: Vec::new(),
            follow_up_draft: String::new(),
            asr_model_id: String::new(),
            asr_provider_label: String::new(),
            language: "ja".to_string(),
            diarization_supported: false,
            sync: Default::default(),
            audio_path: None,
            audio_encrypted: false,
            storage_mode: "local".to_string(),
            pinned: false,
            summary_history: Vec::new(),
            transcribe_pending: true,
            remote_recording: None,
            imported_notion_page_id: None,
        };
        let mut updated = latest.clone();
        updated.transcribe_pending = false;
        updated.duration_sec = 12;
        updated.segments = vec![make_segment("s1", "hello")];
        updated.updated_at = "2026-01-01T00:05:00Z".to_string();

        apply_transcription_result_to_note(&mut latest, updated);
        assert!(!latest.transcribe_pending);
        assert_eq!(latest.duration_sec, 12);
        assert_eq!(latest.manual_notes, "keep");
        assert_eq!(latest.segments.len(), 1);
    }

    #[test]
    fn should_skip_full_transcribe_respects_live_gap() {
        assert!(!should_skip_full_transcribe(false, false, false));
        assert!(!should_skip_full_transcribe(false, false, true));
        assert!(!should_skip_full_transcribe(false, true, false));
        assert!(!should_skip_full_transcribe(false, true, true));
        assert!(!should_skip_full_transcribe(true, false, false));
        assert!(!should_skip_full_transcribe(true, false, true));
        assert!(should_skip_full_transcribe(true, true, false));
        assert!(!should_skip_full_transcribe(true, true, true));
    }

    #[test]
    fn live_gap_flag_insert_remove_clear_lifecycle() {
        let gap_ids = std::sync::Mutex::new(std::collections::HashSet::new());

        assert!(!crate::commands::recording::insert_live_gap(&gap_ids, "   "));
        assert!(crate::commands::recording::insert_live_gap(&gap_ids, "note-1"));
        assert!(!crate::commands::recording::insert_live_gap(&gap_ids, "note-1"));
        assert!(crate::commands::recording::insert_live_gap(&gap_ids, "note-2"));

        assert!(crate::commands::recording::remove_live_gap(&gap_ids, "note-1"));
        assert!(!crate::commands::recording::remove_live_gap(&gap_ids, "note-1"));
        assert!(!crate::commands::recording::remove_live_gap(&gap_ids, "missing"));

        assert!(crate::commands::recording::remove_live_gap(&gap_ids, "note-2"));
        assert!(gap_ids.lock().unwrap().is_empty());
    }

    #[test]
    fn apply_transcription_result_to_note_keeps_monotonic_updated_at() {
        let mut latest = test_note();
        latest.updated_at = "2026-12-10T02:00:00.000Z".to_string();
        let mut stale = latest.clone();
        stale.updated_at = "2026-12-10T01:00:00.000Z".to_string();
        stale.segments = vec![make_segment("s1", "hello")];

        apply_transcription_result_to_note(&mut latest, stale);
        assert_eq!(latest.updated_at, "2026-12-10T02:00:00.000Z");

        bump_monotonic_updated_at(&mut latest.updated_at, "2026-12-10T01:00:00.000Z");
        assert!(
            crate::sync::parse_rfc3339_millis(&latest.updated_at)
                > crate::sync::parse_rfc3339_millis("2026-12-10T02:00:00.000Z")
        );
    }

    #[test]
    fn finalize_note_segments_replaces_live_draft_when_not_appending() {
        let live = vec![make_segment("live-1", "draft-1"), make_segment("live-2", "draft-2")];
        let latest = live.clone();
        let finalized = vec![
            make_segment("final-1", "clean-1"),
            make_segment("final-2", "clean-2"),
        ];

        let result = finalize_note_segments(&latest, finalized.clone(), false, &live);
        assert_eq!(result, finalized);
    }

    #[test]
    fn finalize_note_segments_append_strips_session_live_ids_and_avoids_duplicates_for_new_and_same_uuids() {
        let prior = vec![make_segment("prev-1", "previous session")];
        let live = vec![
            make_segment("live-1", "draft-1"),
            make_segment("live-2", "draft-2"),
        ];
        let mut latest = prior.clone();
        latest.extend(live.clone());
        latest.push(make_segment("", "unindexed note segment"));

        // Case 1: finalized segments use new UUIDs
        let finalized_new_ids = vec![
            make_segment("final-1", "final-1-text"),
            make_segment("final-2", "final-2-text"),
        ];
        let res_new = finalize_note_segments(&latest, finalized_new_ids, true, &live);
        assert_eq!(
            res_new
                .iter()
                .map(|s| (s.id.as_str(), s.text.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("prev-1", "previous session"),
                ("", "unindexed note segment"),
                ("final-1", "final-1-text"),
                ("final-2", "final-2-text"),
            ]
        );

        // Case 2: finalized segments reuse the same UUIDs as live_segments (including a duplicate inside new_segments)
        let finalized_same_ids = vec![
            make_segment("live-1", "final-live-1"),
            make_segment("live-2", "final-live-2"),
            make_segment("live-1", "dup-live-1"),
        ];
        let res_same = finalize_note_segments(&latest, finalized_same_ids, true, &live);
        assert_eq!(
            res_same
                .iter()
                .map(|s| (s.id.as_str(), s.text.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("prev-1", "previous session"),
                ("", "unindexed note segment"),
                ("live-1", "final-live-1"),
                ("live-2", "final-live-2"),
            ]
        );
    }

    #[test]
    fn finalize_note_segments_preserves_existing_when_new_is_empty() {
        let existing = vec![make_segment("seg-1", "keep-1"), make_segment("seg-2", "keep-2")];
        let res_replace = finalize_note_segments(&existing, Vec::new(), false, &existing);
        assert_eq!(res_replace, existing);

        let res_append = finalize_note_segments(&existing, Vec::new(), true, &existing);
        assert_eq!(res_append, existing);
    }

    #[test]
    fn finalize_note_segments_append_with_only_live_segments_in_latest_replaces_cleanly() {
        let live = vec![
            make_segment("live-1", "draft-1"),
            make_segment("live-2", "draft-2"),
        ];
        let finalized = vec![
            make_segment("final-1", "final-1"),
            make_segment("final-2", "final-2"),
        ];

        let res = finalize_note_segments(&live, finalized.clone(), true, &live);
        assert_eq!(res, finalized);
    }
}
