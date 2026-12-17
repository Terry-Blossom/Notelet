import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import {
  AppDataSnapshot,
  AppSettings,
  AsrModelInfo,
  AudioCaptureCapabilities,
  AudioDeviceInfo,
  AudioSourceMode,
  CalendarEventItem,
  ChatActionProposal,
  ChatActionResult,
  ChatAnswer,
  DictionaryEntry,
  Folder,
  GpuCapabilities,
  IntegrationAdapterInfo,
  IssueCreateResult,
  LiveAssistResult,
  Note,
  NotionImportResult,
  NotionTarget,
  PopupChatSession,
  PresenceUpdatedEvent,
  ProviderInfo,
  Recipe,
  RecordingOverlayConfig,
  RecordingStatus,
  ResolvedOverlayPlacement,
  SecretStatus,
  StorageStats,
  SyncConfig,
  SyncConflictRecord,
  SyncConflictStrategy,
  SyncDiagnostics,
  SyncHandshakeInfo,
  SyncSseStatusEvent,
  TranscriptSegment,
  UpdateCheckResult,
} from '../types';

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export async function apiGetSnapshot(): Promise<AppDataSnapshot> {
  return invoke<AppDataSnapshot>('get_snapshot');
}

export async function apiSaveSettings(settings: AppSettings): Promise<AppDataSnapshot> {
  return invoke<AppDataSnapshot>('save_settings', { settings });
}

export async function apiSaveNote(note: Note): Promise<AppDataSnapshot> {
  return invoke<AppDataSnapshot>('save_note', { note });
}

export async function apiSaveNoteFast(note: Note): Promise<Note> {
  return invoke<Note>('save_note_fast', { note });
}

export async function apiDeleteNote(noteId: string): Promise<AppDataSnapshot> {
  return invoke<AppDataSnapshot>('delete_note', { noteId });
}

export async function apiSaveDictionaryEntry(entry: DictionaryEntry): Promise<AppDataSnapshot> {
  return invoke<AppDataSnapshot>('save_dictionary_entry', { entry });
}

export async function apiDeleteDictionaryEntry(entryId: string): Promise<AppDataSnapshot> {
  return invoke<AppDataSnapshot>('delete_dictionary_entry', { entryId });
}

export async function apiSaveRecipe(recipe: Recipe): Promise<AppDataSnapshot> {
  return invoke<AppDataSnapshot>('save_recipe', { recipe });
}

export async function apiSaveFolder(folder: Folder): Promise<AppDataSnapshot> {
  return invoke<AppDataSnapshot>('save_folder', { folder });
}

export async function apiDeleteFolder(folderId: string): Promise<AppDataSnapshot> {
  return invoke<AppDataSnapshot>('delete_folder', { folderId });
}

export async function apiClearChatHistory(): Promise<AppDataSnapshot> {
  return invoke<AppDataSnapshot>('clear_chat_history');
}

export async function apiDeleteChatHistoryItems(itemIds: string[]): Promise<AppDataSnapshot> {
  return invoke<AppDataSnapshot>('delete_chat_history_items', { itemIds });
}

export async function apiListAudioDevices(): Promise<AudioDeviceInfo[]> {
  return invoke<AudioDeviceInfo[]>('list_audio_devices');
}

export async function apiGetAudioCaptureCapabilities(): Promise<AudioCaptureCapabilities> {
  return invoke<AudioCaptureCapabilities>('get_audio_capture_capabilities');
}

export async function apiStartRecording(
  sourceMode: AudioSourceMode,
  deviceId: string | null,
  noteId?: string | null
): Promise<RecordingStatus> {
  return invoke<RecordingStatus>('start_recording', {
    sourceMode,
    deviceId,
    noteId: noteId ?? null,
  });
}

export async function apiSwitchRecordingSource(
  sourceMode: AudioSourceMode,
  deviceId?: string | null
): Promise<RecordingStatus> {
  return invoke<RecordingStatus>('switch_recording_source', {
    sourceMode,
    deviceId: deviceId ?? null,
  });
}

export async function apiGetDeviceIdentity(): Promise<{
  device_id: string;
  device_name: string;
}> {
  return invoke('get_device_identity');
}

export async function apiPauseRecording(): Promise<RecordingStatus> {
  return invoke<RecordingStatus>('pause_recording');
}

export async function apiResumeRecording(): Promise<RecordingStatus> {
  return invoke<RecordingStatus>('resume_recording');
}

export async function apiStopRecording(): Promise<RecordingStatus> {
  return invoke<RecordingStatus>('stop_recording');
}

export async function apiGetRecordingStatus(): Promise<RecordingStatus> {
  return invoke<RecordingStatus>('get_recording_status');
}

export async function apiGetRecordingOverlayConfig(): Promise<RecordingOverlayConfig> {
  return invoke<RecordingOverlayConfig>('get_recording_overlay_config');
}

export async function apiResizeRecordingOverlay(
  width: number,
  height: number
): Promise<ResolvedOverlayPlacement | null> {
  return invoke<ResolvedOverlayPlacement | null>('resize_recording_overlay', { width, height });
}

export async function apiListAsrModels(): Promise<AsrModelInfo[]> {
  return invoke<AsrModelInfo[]>('list_asr_models');
}

export async function apiDownloadAsrModel(modelId: string): Promise<string> {
  return invoke<string>('download_asr_model', { modelId });
}

export async function apiInstallAsrRuntime(kind: 'whisper' | 'parakeet'): Promise<string> {
  return invoke<string>('install_asr_runtime', { kind });
}

export async function apiDetectGpuCapabilities(): Promise<GpuCapabilities> {
  return invoke<GpuCapabilities>('detect_gpu_capabilities_cmd');
}

export async function apiTranscribeRecording(
  wavPath: string,
  noteId: string,
  append = false,
  liveSegments?: TranscriptSegment[],
  realtimeUsed?: boolean
): Promise<Note> {
  return invoke<Note>('transcribe_recording', {
    wavPath,
    noteId,
    append,
    liveSegments: liveSegments && liveSegments.length > 0 ? liveSegments : null,
    realtimeUsed: realtimeUsed ?? null,
  });
}

export async function apiTranscribeUploadedAudio(
  fileName: string,
  bytes: number[],
  noteId: string
): Promise<Note> {
  return invoke<Note>('transcribe_uploaded_audio', { fileName, bytes, noteId });
}

export async function apiTranscribeUploadedUrl(url: string, noteId: string): Promise<Note> {
  return invoke<Note>('transcribe_uploaded_url', { url, noteId });
}

export async function apiSummarizeNote(
  noteId: string,
  templateId?: string,
  liveSegments?: TranscriptSegment[]
): Promise<Note> {
  return invoke<Note>('summarize_note_cmd', {
    noteId,
    templateId: templateId ?? null,
    liveSegments: liveSegments && liveSegments.length > 0 ? liveSegments : null,
  });
}

export async function apiLiveAssist(
  noteId: string,
  liveSegments?: TranscriptSegment[]
): Promise<LiveAssistResult> {
  return invoke<LiveAssistResult>('live_assist_cmd', {
    noteId,
    liveSegments: liveSegments ?? null,
  });
}

export async function apiDraftFollowup(noteId: string): Promise<Note> {
  return invoke<Note>('draft_followup_cmd', { noteId });
}

export async function apiRunRecipe(noteId: string, recipePrompt: string): Promise<string> {
  return invoke<string>('run_recipe_cmd', { noteId, recipePrompt });
}

export async function apiChatNotes(
  noteIds: string[],
  question: string,
  spaceId?: string | null,
  liveNoteId?: string | null,
  liveSegments?: TranscriptSegment[]
): Promise<ChatAnswer> {
  return invoke<ChatAnswer>('chat_notes_cmd', {
    noteIds,
    question,
    spaceId: spaceId ?? null,
    liveNoteId: liveNoteId ?? null,
    liveSegments: liveSegments && liveSegments.length > 0 ? liveSegments : null,
  });
}

export async function apiCancelChat(): Promise<void> {
  return invoke<void>('cancel_chat_cmd');
}

export async function apiApplyChatActionProposals(
  proposals: ChatActionProposal[]
): Promise<{ snapshot: AppDataSnapshot; results: ChatActionResult[] }> {
  return invoke<{ snapshot: AppDataSnapshot; results: ChatActionResult[] }>(
    'apply_chat_action_proposals_cmd',
    { proposals }
  );
}

export async function apiSetSecret(key: string, value: string): Promise<void> {
  return invoke<void>('set_secret_cmd', { key, value });
}

export async function apiGetSecretStatus(): Promise<SecretStatus> {
  return invoke<SecretStatus>('get_secret_status_cmd');
}

export async function apiSyncListProviders(): Promise<ProviderInfo[]> {
  return invoke<ProviderInfo[]>('sync_list_providers');
}

export async function apiSyncGetConfig(): Promise<SyncConfig> {
  return invoke<SyncConfig>('sync_get_config');
}

export async function apiSyncSetConfig(params: {
  provider: string;
  values: Record<string, string>;
  secrets: Record<string, string>;
  cloudOnlyMode: boolean;
}): Promise<void> {
  return invoke<void>('sync_set_config', params);
}

export async function apiSyncTestConnection(): Promise<void> {
  return invoke<void>('sync_test_connection');
}

const DEFAULT_SYNC_DIAGNOSTICS: SyncDiagnostics = {
  sse_state: 'offline',
  server_version: null,
  protocol_version: null,
  v2_supported: false,
  outbox_pending_count: 0,
  outbox_retry_count: 0,
  conflict_count: 0,
  last_sync_at: null,
  last_error_redacted: null,
  last_server_seq: 0,
};

function isMissingTauriCommandError(err: unknown): boolean {
  const msg = err instanceof Error ? err.message : String(err ?? '');
  return /unknown command|command .* not found|does not exist/i.test(msg);
}

export async function apiGetSyncDiagnostics(): Promise<SyncDiagnostics> {
  if (!isTauriRuntime()) return DEFAULT_SYNC_DIAGNOSTICS;
  try {
    const res = await invoke<SyncDiagnostics | null>('get_sync_diagnostics');
    if (res && typeof res === 'object' && 'sse_state' in res) {
      return res;
    }
    return DEFAULT_SYNC_DIAGNOSTICS;
  } catch (err) {
    if (isMissingTauriCommandError(err)) {
      return DEFAULT_SYNC_DIAGNOSTICS;
    }
    throw err;
  }
}

export async function apiTestSyncConnectionDetail(): Promise<SyncHandshakeInfo | null> {
  if (!isTauriRuntime()) return null;
  try {
    const res = await invoke<SyncHandshakeInfo | null>('test_sync_connection_detail');
    if (res && typeof res === 'object' && 'protocol_version' in res) {
      return res;
    }
    // Fallback for legacy mocks/runtimes that do not implement test_sync_connection_detail
    await invoke<void>('sync_test_connection');
    return null;
  } catch (err) {
    if (isMissingTauriCommandError(err)) {
      await invoke<void>('sync_test_connection');
      return null;
    }
    throw err;
  }
}

export async function apiListSyncConflicts(): Promise<SyncConflictRecord[]> {
  if (!isTauriRuntime()) return [];
  try {
    const res = await invoke<SyncConflictRecord[] | null>('list_sync_conflicts');
    return Array.isArray(res) ? res : [];
  } catch (err) {
    if (isMissingTauriCommandError(err)) {
      return [];
    }
    throw err;
  }
}

export async function apiResolveSyncConflict(
  conflictId: string,
  strategy: SyncConflictStrategy
): Promise<AppDataSnapshot | null> {
  return invoke<AppDataSnapshot | null>('resolve_sync_conflict', { conflictId, strategy });
}

export async function apiForceFullResync(): Promise<AppDataSnapshot | null> {
  return invoke<AppDataSnapshot | null>('force_full_resync');
}

export async function apiRetryFailedSync(): Promise<AppDataSnapshot | null> {
  return invoke<AppDataSnapshot | null>('retry_failed_sync');
}

export async function apiRestartSyncSse(): Promise<void> {
  if (!isTauriRuntime()) return;
  try {
    await invoke<void>('restart_sync_sse');
  } catch (err) {
    if (!isMissingTauriCommandError(err)) {
      throw err;
    }
  }
}

export function onSyncSseStatus(
  handler: (payload: SyncSseStatusEvent) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return Promise.resolve(() => {});
  return listen<SyncSseStatusEvent>('sync-sse-status', (ev) => handler(ev.payload));
}

export function onPresenceUpdated(
  handler: (payload: PresenceUpdatedEvent) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return Promise.resolve(() => {});
  return listen<PresenceUpdatedEvent>('presence-updated', (ev) => handler(ev.payload));
}

export async function apiSyncNow(): Promise<AppDataSnapshot> {
  return invoke<AppDataSnapshot>('sync_now');
}

export async function apiFetchCloudNoteContent(noteId: string): Promise<Note> {
  return invoke<Note>('fetch_cloud_note_content', { noteId });
}

export async function apiNotionImportSearch(
  token: string,
  query: string
): Promise<NotionTarget[]> {
  return invoke<NotionTarget[]>('notion_import_search', { token, query });
}

export async function apiNotionImportRun(
  token: string,
  targetId: string,
  targetKind: 'database' | 'page'
): Promise<NotionImportResult> {
  return invoke<NotionImportResult>('notion_import_run', { token, targetId, targetKind });
}

export async function apiListIntegrationAdapters(): Promise<IntegrationAdapterInfo[]> {
  return invoke<IntegrationAdapterInfo[]>('list_integration_adapters');
}

export async function apiShareToSlack(noteId: string): Promise<void> {
  return invoke<void>('share_to_slack_cmd', { noteId });
}

export async function apiSendWebhook(noteId: string): Promise<void> {
  return invoke<void>('send_webhook_cmd', { noteId });
}

export async function apiGetMcpConfigPreview(): Promise<string> {
  return invoke<string>('get_mcp_config_preview');
}

export async function apiCopyAndPreparePaste(text: string): Promise<string> {
  return invoke<string>('copy_and_prepare_paste', { text });
}

export interface ExportFileResult {
  path: string;
  shared: boolean;
  display_location: string;
}

export async function apiExportAllData(): Promise<string> {
  return invoke<string>('export_all_data');
}

export async function apiSaveExportFile(
  fileName: string,
  bytes: number[],
  mimeType?: string
): Promise<ExportFileResult> {
  return invoke<ExportFileResult>('save_export_file', {
    fileName,
    bytes,
    mimeType: mimeType ?? null,
  });
}

export async function apiPurgeAllData(): Promise<AppDataSnapshot> {
  return invoke<AppDataSnapshot>('purge_all_data');
}

export async function apiCheckAppUpdate(): Promise<UpdateCheckResult> {
  return invoke<UpdateCheckResult>('check_app_update');
}

export async function apiInstallAppUpdate(): Promise<string> {
  return invoke<string>('install_app_update');
}

export async function apiReadNoteAudio(noteId: string): Promise<string> {
  return invoke<string>('read_note_audio', { noteId });
}

export async function apiOpenExternalUrl(url: string): Promise<void> {
  return invoke<void>('open_external_url', { url });
}

export async function apiGetStorageStats(): Promise<StorageStats> {
  return invoke<StorageStats>('get_storage_stats_cmd');
}

export async function apiOpenStorageFolder(): Promise<void> {
  return invoke<void>('open_storage_folder_cmd');
}

export async function apiCompressRetainedAudio(): Promise<{
  compressed_count: number;
  saved_bytes: number;
  stats: StorageStats;
}> {
  return invoke<{
    compressed_count: number;
    saved_bytes: number;
    stats: StorageStats;
  }>('compress_retained_audio_cmd');
}

export async function apiGetUpcomingCalendarEvents(): Promise<CalendarEventItem[]> {
  return invoke<CalendarEventItem[]>('get_upcoming_calendar_events_cmd');
}

export async function apiReadGranolaLocalCache(): Promise<string> {
  return invoke<string>('read_granola_local_cache_cmd');
}

export async function apiFetchGranolaNotes(apiKey?: string): Promise<string> {
  return invoke<string>('fetch_granola_notes_cmd', { apiKey: apiKey ?? null });
}

export async function apiCreateIssueFromAction(
  provider: string,
  title: string,
  body: string
): Promise<IssueCreateResult> {
  return invoke<IssueCreateResult>('create_issue_from_action_cmd', { provider, title, body });
}

export async function apiRestoreBackupSnapshot(snapshot: AppDataSnapshot): Promise<AppDataSnapshot> {
  return invoke<AppDataSnapshot>('restore_backup_snapshot', { snapshot });
}

export async function apiTestCloudAsrConnection(provider: string): Promise<string> {
  return invoke<string>('test_cloud_asr_connection_cmd', { provider });
}

export async function apiTestLlmConnection(): Promise<string> {
  return invoke<string>('test_llm_connection_cmd');
}

export async function apiGetApiUsageTotals(): Promise<import('../types').ApiUsageTotals> {
  return invoke('get_api_usage_totals_cmd');
}

export async function apiListLlmModels(): Promise<string[]> {
  return invoke<string[]>('list_llm_models_cmd');
}

export async function apiListCloudAsrModels(provider: string): Promise<string[]> {
  return invoke<string[]>('list_cloud_asr_models_cmd', { provider });
}

export async function apiStartMicTest(deviceId?: string | null): Promise<number> {
  return invoke<number>('start_mic_test_cmd', { deviceId: deviceId ?? null });
}

export async function apiStopMicTest(): Promise<void> {
  return invoke<void>('stop_mic_test_cmd');
}

export async function apiSavePopupChatSessions(
  sessions: PopupChatSession[]
): Promise<AppDataSnapshot> {
  return invoke<AppDataSnapshot>('save_popup_chat_sessions', { sessions });
}
