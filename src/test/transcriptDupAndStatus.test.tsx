import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import {
  AppDataSnapshot,
  AppSettings,
  Note,
  RecordingStatus,
  SecretStatus,
  TranscriptSegment,
} from '../types';
import { createEmptyNote } from '../lib/format';
import { setLocale } from '../i18n';

const { invokeMock, listenHandlers } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
  listenHandlers: new Map<string, Array<(event: { payload: unknown }) => void>>(),
}));

vi.mock('@tauri-apps/api/core', () => ({
  invoke: invokeMock,
  transformCallback: vi.fn(() => 1),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (eventName: string, cb: (event: { payload: unknown }) => void) => {
    const arr = listenHandlers.get(eventName) ?? [];
    arr.push(cb);
    listenHandlers.set(eventName, arr);
    return () => {
      const list = listenHandlers.get(eventName);
      if (list) {
        listenHandlers.set(
          eventName,
          list.filter((fn) => fn !== cb)
        );
      }
    };
  }),
}));

import { App } from '../App';
import { NoteEditorView } from '../components/NoteEditorView';

const makeSettings = (overrides: Partial<AppSettings> = {}): AppSettings => ({
  plan_tier: 'enterprise',
  active_asr_model_id: 'soniox-stt-realtime-v3',
  active_asr_provider: 'cloud_soniox',
  language: 'ja',
  ui_language: 'ja',
  allow_cloud_asr: true,
  realtime_transcription_enabled: true,
  llm_provider: 'none',
  llm_model: '',
  llm_endpoint: '',
  record_shortcut: 'CommandOrControl+Shift+R',
  voice_typing_shortcut: 'CommandOrControl+Shift+V',
  delete_audio_after_transcribe: false,
  encrypt_retained_audio: true,
  retention_days: 0,
  participant_notice_enabled: false,
  participant_notice_text: '',
  admin_enforced_notice: false,
  opt_out_model_training: true,
  org_opt_out_model_training: true,
  copy_format: 'markdown',
  sync_provider: 'none',
  sync_values: {},
  cloud_only_mode: false,
  whisper_cli_path: '',
  parakeet_cli_path: '',
  slack_webhook_configured: false,
  generic_webhook_url: '',
  mcp_enabled: false,
  mcp_scope: 'workspace',
  active_template_id: 'standard',
  ...overrides,
});

const makeSecrets = (): SecretStatus => ({
  openai_api_key: false,
  deepgram_api_key: false,
  groq_api_key: false,
  llm_openai_api_key: false,
  llm_openai_compatible_api_key: false,
  llm_anthropic_api_key: false,
  llm_gemini_api_key: false,
  sync_configured: false,
  slack_webhook_url: false,
});

const makeRecordingStatus = (overrides: Partial<RecordingStatus> = {}): RecordingStatus => ({
  state: 'idle',
  elapsed_ms: 0,
  level_rms: 0,
  waveform: [],
  device_name: 'Mic',
  source_mode: 'mic',
  is_silent_warning: false,
  error_message: null,
  recovery_hint: null,
  temp_wav_path: null,
  ...overrides,
});

const emitEvent = async (name: string, payload: unknown) => {
  await act(async () => {
    for (const handler of listenHandlers.get(name) ?? []) {
      handler({ payload });
    }
  });
};

const setupMockInvoke = (
  initialSnap: AppDataSnapshot,
  handlers?: {
    onTranscribe?: (args: Record<string, unknown>) => Promise<Note>;
    stopWavPath?: string | null;
  }
) => {
  let snap = initialSnap;
  const transcribeCalls: Array<Record<string, unknown>> = [];

  invokeMock.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
    switch (cmd) {
      case 'get_snapshot':
        return snap;
      case 'get_secret_status_cmd':
        return makeSecrets();
      case 'list_asr_models':
        return [
          {
            id: 'soniox-stt-realtime-v3',
            name: 'Soniox Realtime',
            provider: 'cloud_soniox',
            is_local: false,
            installed: true,
            is_compatible: true,
            supports_realtime: true,
          },
        ];
      case 'list_audio_devices':
      case 'list_integration_adapters':
        return [];
      case 'get_mcp_config_preview':
        return '';
      case 'save_note': {
        const note = args?.note as Note;
        snap = {
          ...snap,
          notes: [note, ...snap.notes.filter((n) => n.id !== note.id)],
        };
        return snap;
      }
      case 'start_recording':
        return makeRecordingStatus({
          state: 'recording',
          elapsed_ms: 1000,
          temp_wav_path: 'temp_recordings/rec_test.wav',
        });
      case 'stop_recording':
        return makeRecordingStatus({
          state: 'idle',
          elapsed_ms: 3000,
          temp_wav_path: handlers?.stopWavPath ?? 'temp_recordings/rec_test.wav',
        });
      case 'transcribe_recording': {
        const payload = args ?? {};
        transcribeCalls.push(payload);
        if (handlers?.onTranscribe) {
          return handlers.onTranscribe(payload);
        }
        const noteId = String(payload.noteId ?? '');
        const existing = snap.notes.find((n) => n.id === noteId) ?? createEmptyNote('personal');
        return {
          ...existing,
          id: noteId,
          segments: [
            {
              id: 'seg-final-1',
              start_ms: 0,
              end_ms: 1500,
              speaker: 'S1',
              text: '確定文字起こし',
            },
          ],
        };
      }
      default:
        return null;
    }
  });

  return { transcribeCalls };
};

describe('transcript deduplication and per-note transcribing status', () => {
  beforeEach(() => {
    setLocale('ja');
    invokeMock.mockReset();
    listenHandlers.clear();
    localStorage.clear();
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      invoke: invokeMock,
      transformCallback: vi.fn(() => 1),
      unregisterCallback: vi.fn(),
    };
    (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: vi.fn(),
    };
  });

  afterEach(() => {
    cleanup();
    setLocale('ja');
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__;
  });

  it('deduplicates segments with the same non-empty id across note.segments and liveSegments while preserving empty-id items', () => {
    const seg1: TranscriptSegment = {
      id: 'seg-1',
      start_ms: 0,
      end_ms: 1000,
      speaker: 'S1',
      text: '重複テスト発話1',
    };
    const seg1Duplicate: TranscriptSegment = {
      id: 'seg-1',
      start_ms: 0,
      end_ms: 1000,
      speaker: 'S1',
      text: '重複側テキスト（非表示になるべき）',
    };
    const seg2: TranscriptSegment = {
      id: 'seg-2',
      start_ms: 1000,
      end_ms: 2000,
      speaker: 'S1',
      text: 'ライブのみの発話2',
    };
    const emptyIdA: TranscriptSegment = {
      id: '',
      start_ms: 2000,
      end_ms: 2500,
      speaker: 'S1',
      text: '空ID発話A',
    };
    const emptyIdB: TranscriptSegment = {
      id: '',
      start_ms: 2500,
      end_ms: 3000,
      speaker: 'S1',
      text: '空ID発話B',
    };

    const note: Note = {
      ...createEmptyNote('personal'),
      id: 'note-dup-ui',
      title: '重複確認ノート',
      segments: [seg1, emptyIdA],
    };

    render(
      <NoteEditorView
        note={note}
        allNotes={[note]}
        folders={[{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }]}
        settings={makeSettings()}
        recipes={[]}
        secretStatus={null}
        transcribing={false}
        transcribeError={null}
        recordingStatus={makeRecordingStatus({ state: 'recording', elapsed_ms: 3000 })}
        liveSegments={[seg1Duplicate, seg2, emptyIdB]}
        onUpdateNote={vi.fn()}
        onCopyText={vi.fn()}
        onPastePrepare={vi.fn()}
        onSummarize={vi.fn()}
        onDraftFollowup={vi.fn()}
        onRunRecipe={vi.fn()}
        onSaveRecipe={vi.fn()}
        onChatNote={vi.fn()}
        onShareSlack={vi.fn()}
        onSendWebhook={vi.fn()}
        onAddDictionaryTerm={vi.fn()}
        onGoSettings={vi.fn()}
      />
    );

    expect(screen.getAllByText('重複テスト発話1')).toHaveLength(1);
    expect(screen.queryByText('重複側テキスト（非表示になるべき）')).not.toBeInTheDocument();
    expect(screen.getAllByText('ライブのみの発話2')).toHaveLength(1);
    expect(screen.getAllByText('空ID発話A')).toHaveLength(1);
    expect(screen.getAllByText('空ID発話B')).toHaveLength(1);
  });

  it('passes append=false when stopping a fresh recording even though the empty note was pre-saved', async () => {
    const snap: AppDataSnapshot = {
      notes: [],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings(),
      audit_logs: [],
      chat_history: [],
    };
    const { transcribeCalls } = setupMockInvoke(snap);

    render(<App />);
    fireEvent.click(await screen.findByRole('button', { name: '録音' }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('start_recording', expect.anything());
    });

    fireEvent.click(await screen.findByRole('button', { name: '停止' }));
    await waitFor(() => {
      expect(transcribeCalls).toHaveLength(1);
    });
    expect(transcribeCalls[0].append).toBe(false);
  });

  it('passes append=true when resuming recording in a note with existing segments or audio_path', async () => {
    const noteWithSegments: Note = {
      ...createEmptyNote('personal'),
      id: 'note-with-segs',
      title: '既存セグメントノート',
      segments: [
        {
          id: 'seg-existing-1',
          start_ms: 0,
          end_ms: 1000,
          speaker: 'S1',
          text: '既存発話',
        },
      ],
    };
    const noteWithAudioOnly: Note = {
      ...createEmptyNote('personal'),
      id: 'note-with-audio',
      title: '既存音声ノート',
      audio_path: 'audio/existing.wav',
      segments: [],
    };
    const snap: AppDataSnapshot = {
      notes: [noteWithSegments, noteWithAudioOnly],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings(),
      audit_logs: [],
      chat_history: [],
    };
    const { transcribeCalls } = setupMockInvoke(snap);

    render(<App />);
    fireEvent.click(await screen.findByRole('button', { name: /既存セグメントノート/ }));
    fireEvent.click(await screen.findByRole('button', { name: '録音を再開' }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('start_recording', expect.anything());
    });
    fireEvent.click(await screen.findByRole('button', { name: '停止' }));
    await waitFor(() => {
      expect(transcribeCalls).toHaveLength(1);
    });
    expect(transcribeCalls[0].noteId).toBe('note-with-segs');
    expect(transcribeCalls[0].append).toBe(true);

    // Also verify a note with only audio_path passes append=true
    fireEvent.click(await screen.findByRole('button', { name: /既存音声ノート/ }));
    fireEvent.click(await screen.findByRole('button', { name: '録音を再開' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: '停止' })).toBeInTheDocument();
    });
    fireEvent.click(await screen.findByRole('button', { name: '停止' }));
    await waitFor(() => {
      expect(transcribeCalls).toHaveLength(2);
    });
    expect(transcribeCalls[1].noteId).toBe('note-with-audio');
    expect(transcribeCalls[1].append).toBe(true);
  });

  it('scopes transcribing indicator and progress to the active transcribing note and clears progress on error', async () => {
    const noteA: Note = {
      ...createEmptyNote('personal'),
      id: 'note-a',
      title: 'ノートA',
      audio_path: 'audio/a.wav',
    };
    const noteB: Note = {
      ...createEmptyNote('personal'),
      id: 'note-b',
      title: 'ノートB',
    };
    const snap: AppDataSnapshot = {
      notes: [noteA, noteB],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings(),
      audit_logs: [],
      chat_history: [],
    };

    let rejectTranscribe!: (reason: Error) => void;
    let transcribeCallCount = 0;
    const { transcribeCalls } = setupMockInvoke(snap, {
      onTranscribe: () =>
        new Promise<Note>((_, reject) => {
          transcribeCallCount += 1;
          rejectTranscribe = reject;
        }),
    });

    render(<App />);
    fireEvent.click(await screen.findByRole('button', { name: /ノートA/ }));
    fireEvent.click(await screen.findByRole('button', { name: '録音を再開' }));
    await waitFor(() => {
      expect(listenHandlers.get('asr-transcribe-progress')?.length ?? 0).toBeGreaterThan(0);
    });
    fireEvent.click(await screen.findByRole('button', { name: '停止' }));

    await waitFor(() => {
      expect(transcribeCalls).toHaveLength(1);
    });
    await waitFor(() => {
      expect(screen.getAllByText('文字起こし処理中...').length).toBeGreaterThan(0);
    });

    // Progress for note-a updates note-a
    await emitEvent('asr-transcribe-progress', {
      note_id: 'note-a',
      progress: 55,
      label: '音声を解析中...',
    });
    expect(await screen.findByText('音声を解析中...')).toBeInTheDocument();
    expect(screen.getByText('55%')).toBeInTheDocument();

    // Background progress for note-b must not overwrite note-a's displayed progress
    await emitEvent('asr-transcribe-progress', {
      note_id: 'note-b',
      progress: 20,
      label: '別ノートの処理中...',
    });
    expect(screen.getByText('音声を解析中...')).toBeInTheDocument();
    expect(screen.getByText('55%')).toBeInTheDocument();
    expect(screen.queryByText('別ノートの処理中...')).not.toBeInTheDocument();

    // Switching to note-b must NOT show any transcribing indicator
    fireEvent.click(await screen.findByRole('button', { name: /ノートB/ }));
    await waitFor(() => {
      expect(screen.queryByText('文字起こし処理中...')).not.toBeInTheDocument();
      expect(screen.queryByText('音声を解析中...')).not.toBeInTheDocument();
      expect(screen.queryByText('別ノートの処理中...')).not.toBeInTheDocument();
    });

    // Switching back to note-a shows its active progress again
    fireEvent.click(await screen.findByRole('button', { name: /ノートA/ }));
    expect(await screen.findByText('音声を解析中...')).toBeInTheDocument();
    expect(screen.getByText('55%')).toBeInTheDocument();

    // Error during transcription clears transcribing state and progress
    await act(async () => {
      rejectTranscribe(new Error('ASR server error'));
    });
    await waitFor(() => {
      expect(screen.queryByText('音声を解析中...')).not.toBeInTheDocument();
      expect(screen.queryByText('55%')).not.toBeInTheDocument();
      expect(screen.queryByText('文字起こし処理中...')).not.toBeInTheDocument();
    });
    expect(await screen.findByText(/ASR server error/)).toBeInTheDocument();

    // Starting another transcription must not resurrect the stale progress label/percentage
    fireEvent.click(await screen.findByRole('button', { name: '録音を再開' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: '停止' })).toBeInTheDocument();
    });
    fireEvent.click(await screen.findByRole('button', { name: '停止' }));
    await waitFor(() => {
      expect(transcribeCallCount).toBe(2);
    });
    await waitFor(() => {
      expect(screen.getAllByText('文字起こし処理中...').length).toBeGreaterThan(0);
    });
    expect(screen.queryByText('音声を解析中...')).not.toBeInTheDocument();
    expect(screen.queryByText('55%')).not.toBeInTheDocument();

    // Clean up pending promise
    await act(async () => {
      rejectTranscribe(new Error('cleanup'));
    });
  });
});
