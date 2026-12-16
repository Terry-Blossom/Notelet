import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, act, waitFor } from '@testing-library/react';
import { AppDataSnapshot, AppSettings, AsrModelInfo, ChatAnswer, Note, SecretStatus } from '../types';
import { createEmptyNote } from '../lib/format';

const { invokeMock, listenHandlers, callbackMap, registerCallback } = vi.hoisted(() => {
  let seq = 1;
  const callbackMap = new Map<number, (event: { payload: unknown }) => void>();
  return {
    invokeMock: vi.fn(),
    listenHandlers: new Map<string, Array<(event: { payload: unknown }) => void>>(),
    callbackMap,
    registerCallback: vi.fn((cb: (event: { payload: unknown }) => void) => {
      const id = seq++;
      callbackMap.set(id, cb);
      return id;
    }),
  };
});

vi.mock('@tauri-apps/api/core', () => ({
  invoke: invokeMock,
  transformCallback: registerCallback,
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
import { SettingsView } from '../components/SettingsView';

const baseSettings: AppSettings = {
  plan_tier: 'enterprise',
  active_asr_model_id: 'whisper-small-q5',
  active_asr_provider: 'local_whisper',
  language: 'ja',
  allow_cloud_asr: false,
  llm_provider: 'openai',
  llm_model: 'gpt-4o-mini',
  llm_endpoint: '',
  record_shortcut: 'CommandOrControl+Shift+R',
  voice_typing_shortcut: 'CommandOrControl+Shift+V',
  delete_audio_after_transcribe: false,
  encrypt_retained_audio: true,
  retention_days: 0,
  participant_notice_enabled: false,
  participant_notice_text: '録音しています。',
  admin_enforced_notice: false,
  opt_out_model_training: true,
  org_opt_out_model_training: true,
  copy_format: 'markdown',
  sync_provider: 'none',
  sync_values: {},
  cloud_only_mode: false,
  whisper_cli_path: '',
  parakeet_cli_path: 'C:\\tools\\sherpa-onnx-offline.exe',
  slack_webhook_configured: true,
  generic_webhook_url: 'https://example.com/hook',
  mcp_enabled: false,
  mcp_scope: 'workspace',
  active_template_id: 'standard',
};

function makeNote(overrides: Partial<Note> = {}): Note {
  return {
    ...createEmptyNote('personal'),
    id: 'note-1',
    title: 'テストノート',
    audio_path: null,
    segments: [],
    summary: '',
    ...overrides,
  };
}

function makeSnapshot(notes: Note[], settings: AppSettings = baseSettings): AppDataSnapshot {
  return {
    settings,
    notes,
    folders: [{ id: 'personal', name: '個人', is_shared: false, permission: 'owner' }],
    dictionary: [],
    recipes: [],
    audit_logs: [],
    chat_history: [],
  };
}

const installedModel: AsrModelInfo = {
  id: baseSettings.active_asr_model_id,
  name: 'Whisper Small',
  provider: 'local_whisper',
  is_local: true,
  languages: ['ja', 'en'],
  environment: 'local',
  memory_mb: 512,
  license: 'MIT',
  size_mb: 190,
  download_url: '',
  filename: 'ggml-small-q5_1.bin',
  supports_realtime: true,
  supports_diarization: false,
  is_compatible: true,
  compatibility_reason: null,
  installed: true,
  data_handling: 'local',
};

const baseSecretStatus: SecretStatus = {
  openai_api_key: false,
  deepgram_api_key: false,
  groq_api_key: false,
  llm_openai_api_key: true,
  llm_openai_compatible_api_key: false,
  llm_anthropic_api_key: false,
  llm_gemini_api_key: false,
  sync_configured: false,
  slack_webhook_url: false,
};

describe('Recovered notes, meeting reminder, space chat guard, and LLM error sanitization', () => {
  beforeEach(() => {
    invokeMock.mockReset();
    listenHandlers.clear();
    callbackMap.clear();
    localStorage.clear();
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      invoke: invokeMock,
      transformCallback: registerCallback,
      unregisterCallback: vi.fn(),
    };
    (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: vi.fn(),
    };
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('resumePending skips notes without audio_path, passes empty wavPath for .wav.enc, re-triggers on audio_path transition, and sanitizes warned errors', async () => {
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const audioLessPending = makeNote({
      id: 'pending-no-audio',
      title: '音声なし保留',
      audio_path: null,
      transcribe_pending: true,
    });
    const encryptedPending = makeNote({
      id: 'pending-enc',
      title: '暗号化復旧ノート',
      audio_path: 'C:\\data\\audio\\pending-enc.wav.enc',
      transcribe_pending: true,
    });

    const transcribeCalls: Array<{ wavPath: string; noteId: string }> = [];
    let currentSnap = makeSnapshot([audioLessPending, encryptedPending]);
    let failNext = true;

    invokeMock.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      switch (cmd) {
        case 'get_snapshot':
          return currentSnap;
        case 'list_asr_models':
          return [installedModel];
        case 'list_audio_devices':
        case 'list_integration_adapters':
          return [];
        case 'get_secret_status_cmd':
          return { openai: true, sync_configured: false };
        case 'get_mcp_config_preview':
          return '';
        case 'plugin:event|listen': {
          const { event, handler } = (args ?? {}) as { event: string; handler: number };
          const cb = callbackMap.get(handler);
          if (cb) {
            const arr = listenHandlers.get(event) ?? [];
            arr.push(cb);
            listenHandlers.set(event, arr);
          }
          return handler;
        }
        case 'plugin:event|unlisten':
          return null;
        case 'transcribe_recording': {
          const wavPath = String(args?.wavPath ?? '');
          const noteId = String(args?.noteId ?? '');
          transcribeCalls.push({ wavPath, noteId });
          if (failNext) {
            failNext = false;
            throw new Error('upstream failed with Bearer secret-token-1234567890');
          }
          const updated = {
            ...currentSnap.notes.find((n) => n.id === noteId)!,
            transcribe_pending: false,
          };
          currentSnap = makeSnapshot(
            currentSnap.notes.map((n) => (n.id === noteId ? updated : n))
          );
          return updated;
        }
        default:
          return null;
      }
    });

    render(<App />);
    await screen.findByText('暗号化復旧ノート');

    await waitFor(() => {
      expect(transcribeCalls).toEqual([{ wavPath: '', noteId: 'pending-enc' }]);
    });
    expect(warnSpy).toHaveBeenCalledTimes(1);
    const warnedText = warnSpy.mock.calls[0].map((v) => String(v)).join(' ');
    expect(warnedText).not.toContain('secret-token-1234567890');
    expect(warnedText).toContain('[REDACTED]');

    // Now transition audioLessPending from audio_path: null -> .wav.enc via snapshot-updated
    const newerUpdatedAt = new Date(Date.now() + 60_000).toISOString();
    const recoveredAudioLess: Note = {
      ...audioLessPending,
      audio_path: 'C:\\data\\audio\\pending-no-audio.wav.enc',
      updated_at: newerUpdatedAt,
    };
    const nextSnap = makeSnapshot([
      recoveredAudioLess,
      { ...encryptedPending, transcribe_pending: false, updated_at: newerUpdatedAt },
    ]);
    currentSnap = nextSnap;

    await waitFor(() => {
      expect((listenHandlers.get('snapshot-updated') ?? []).length).toBeGreaterThan(0);
    });
    await act(async () => {
      for (const h of listenHandlers.get('snapshot-updated') ?? []) {
        h({ payload: nextSnap });
      }
    });

    await waitFor(() => {
      expect(transcribeCalls).toEqual([
        { wavPath: '', noteId: 'pending-enc' },
        { wavPath: '', noteId: 'pending-no-audio' },
      ]);
    });
  });

  it('meetingReminder creates only one note and starts recording in that note', async () => {
    const savedNotes: Note[] = [];
    const startRecordingArgs: Array<Record<string, unknown>> = [];
    const startTime = new Date(Date.now() + 2 * 60 * 1000).toISOString();
    let currentSnap = makeSnapshot([], {
      ...baseSettings,
      calendar_reminder_enabled: true,
    });

    invokeMock.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      switch (cmd) {
        case 'get_snapshot':
          return currentSnap;
        case 'list_asr_models':
          return [installedModel];
        case 'list_audio_devices':
        case 'list_integration_adapters':
          return [];
        case 'get_secret_status_cmd':
          return { openai: true, sync_configured: false };
        case 'get_mcp_config_preview':
          return '';
        case 'get_upcoming_calendar_events_cmd':
          return [{ id: 'ev-1', title: '週次定例MTG', start_time: startTime }];
        case 'save_note': {
          const note = (args as { note: Note }).note;
          savedNotes.push(note);
          currentSnap = makeSnapshot([note, ...currentSnap.notes.filter((n) => n.id !== note.id)], currentSnap.settings);
          return currentSnap;
        }
        case 'start_recording':
          startRecordingArgs.push(args ?? {});
          return {
            state: 'recording',
            elapsed_ms: 0,
            rms_level: 0,
            temp_wav_path: 'C:\\tmp\\meeting.wav',
            source_mode: 'mic',
          };
        default:
          return null;
      }
    });

    render(<App />);
    await screen.findByText('週次定例MTG');

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: '録音を開始' }));
    });

    await waitFor(() => {
      expect(startRecordingArgs).toHaveLength(1);
    });
    expect(savedNotes).toHaveLength(1);
    expect(savedNotes[0].title).toBe('週次定例MTG');
    expect(startRecordingArgs[0].noteId).toBe(savedNotes[0].id);
  });

  it('NoteEditorView space chat ignores stale errors and does not clear newer request busy state', async () => {
    const note = makeNote({ folder_id: 'personal', title: 'スペース内ノート' });
    let rejectFirst!: (err: unknown) => void;
    let resolveSecond!: (ans: ChatAnswer) => void;
    const onChatNote = vi
      .fn<() => Promise<ChatAnswer>>()
      .mockImplementationOnce(
        () =>
          new Promise<ChatAnswer>((_resolve, reject) => {
            rejectFirst = reject;
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise<ChatAnswer>((resolve) => {
            resolveSecond = resolve;
          })
      );

    render(
      <NoteEditorView
        note={note}
        allNotes={[note]}
        folders={[{ id: 'personal', name: '個人', is_shared: false, permission: 'owner' }]}
        settings={baseSettings}
        recipes={[]}
        secretStatus={null}
        transcribing={false}
        transcribeError={null}
        onUpdateNote={vi.fn()}
        onCopyText={vi.fn()}
        onPastePrepare={vi.fn()}
        onSummarize={vi.fn()}
        onDraftFollowup={vi.fn()}
        onRunRecipe={vi.fn()}
        onSaveRecipe={vi.fn()}
        onChatNote={onChatNote}
        onShareSlack={vi.fn()}
        onSendWebhook={vi.fn()}
        onAddDictionaryTerm={vi.fn()}
        onGoSettings={vi.fn()}
      />
    );

    // Open space view
    fireEvent.click(screen.getByTitle('個人（スペースを開く）'));
    const input = await screen.findByLabelText('個人について何でも質問');

    // First request (will be cancelled and then fail late)
    fireEvent.change(input, { target: { value: '最初の質問' } });
    fireEvent.click(screen.getByRole('button', { name: '質問を送信' }));
    const cancelBtn = await screen.findByRole('button', { name: '送信を中止' });

    // Cancel first request and send second request
    fireEvent.click(cancelBtn);
    fireEvent.change(input, { target: { value: '二番目の質問' } });
    fireEvent.click(screen.getByRole('button', { name: '質問を送信' }));
    await screen.findByRole('button', { name: '送信を中止' });

    // Stale first request rejects while second is still pending
    await act(async () => {
      rejectFirst(new Error('古いリクエストのエラー'));
    });

    expect(screen.queryByText('古いリクエストのエラー')).not.toBeInTheDocument();
    expect(screen.getByRole('button', { name: '送信を中止' })).toBeInTheDocument();

    // Second request succeeds and clears busy state
    await act(async () => {
      resolveSecond({ answer: '新しい回答', citations: [] });
    });

    await screen.findByText('新しい回答');
    expect(screen.getByRole('button', { name: '質問を送信' })).toBeInTheDocument();
  });

  it('SettingsView sanitizes secrets in LLM connection test and model list errors', async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === 'test_llm_connection_cmd') {
        throw new Error('401 Unauthorized for key sk-1234567890abcdef');
      }
      if (cmd === 'list_llm_models_cmd') {
        throw new Error('Fetch failed: ?api_key=my-secret-value');
      }
      return null;
    });

    render(
      <SettingsView
        settings={baseSettings}
        models={[installedModel]}
        secretStatus={baseSecretStatus}
        downloadProgress={{}}
        updateProgress={null}
        onSaveSettings={vi.fn()}
        onDownloadModel={vi.fn()}
        onInstallRuntime={vi.fn()}
        onCheckUpdate={vi.fn()}
        onInstallUpdate={vi.fn()}
        onSetSecret={vi.fn()}
        onExportAll={vi.fn()}
        onPurgeAll={vi.fn()}
      />
    );

    fireEvent.click(screen.getByRole('button', { name: 'エージェント (LLM)' }));

    fireEvent.click(await screen.findByRole('button', { name: '接続テスト' }));
    await waitFor(() => {
      expect(screen.getByText(/401 Unauthorized for key \[REDACTED\]/)).toBeInTheDocument();
    });
    expect(screen.queryByText(/sk-1234567890abcdef/)).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: '接続先からモデル一覧を取得' }));
    await waitFor(() => {
      expect(screen.getByText(/Fetch failed: \?api_key=\[REDACTED\]/)).toBeInTheDocument();
    });
    expect(screen.queryByText(/my-secret-value/)).not.toBeInTheDocument();
  });
});
