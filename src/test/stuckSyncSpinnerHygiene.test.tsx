import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { AppDataSnapshot, AppSettings, Note, RecordingStatus, SecretStatus } from '../types';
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

const makeSecrets = (overrides: Partial<SecretStatus> = {}): SecretStatus => ({
  openai_api_key: false,
  deepgram_api_key: false,
  groq_api_key: false,
  llm_openai_api_key: false,
  llm_openai_compatible_api_key: false,
  llm_anthropic_api_key: false,
  llm_gemini_api_key: false,
  sync_configured: false,
  slack_webhook_url: false,
  ...overrides,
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

describe('stuck sync spinner and recording reset hygiene', () => {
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

  it('clears recordingNoteId and ref when recording-status emits error', async () => {
    const existingNote: Note = {
      ...createEmptyNote('personal'),
      id: 'note-existing',
      title: '既存ノート',
    };
    let snap: AppDataSnapshot = {
      notes: [existingNote],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings(),
      audit_logs: [],
      chat_history: [],
    };
    let createdNoteId = '';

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
          if (!createdNoteId) createdNoteId = note.id;
          snap = {
            ...snap,
            notes: [note, ...snap.notes.filter((n) => n.id !== note.id)],
          };
          return snap;
        }
        case 'start_recording':
          return makeRecordingStatus({
            state: 'recording',
            elapsed_ms: 500,
            temp_wav_path: 'temp_recordings/rec_err.wav',
          });
        default:
          return null;
      }
    });

    render(<App />);
    fireEvent.click(await screen.findByRole('button', { name: '録音' }));

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('start_recording', expect.anything());
    });
    expect(await screen.findByRole('button', { name: '停止' })).toBeInTheDocument();

    // Switch to the other note so the recording note sits in the sidebar with its indicator.
    const existingBtn = await screen.findByRole('button', { name: '既存ノート' });
    fireEvent.click(existingBtn);
    const recordingSidebarItem = await screen.findByRole('button', { name: /無題のノート/ });
    expect(within(recordingSidebarItem).getByLabelText('録音中')).toBeInTheDocument();

    await waitFor(() => {
      expect(listenHandlers.get('recording-status')?.length ?? 0).toBeGreaterThan(0);
      expect(listenHandlers.get('live-transcript-segment')?.length ?? 0).toBeGreaterThan(0);
    });

    await emitEvent(
      'recording-status',
      makeRecordingStatus({
        state: 'error',
        error_message: 'マイクが切断されました',
      })
    );

    expect(await screen.findByRole('button', { name: '録音' })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: '停止' })).not.toBeInTheDocument();
    expect(within(recordingSidebarItem).queryByLabelText('録音中')).not.toBeInTheDocument();

    // A stray live segment after error must not attach to the cleared recording note.
    await emitEvent('live-transcript-segment', {
      id: 'seg-after-error',
      start_ms: 0,
      end_ms: 1000,
      speaker: 'S1',
      text: 'エラー後の誤付与テキスト',
    });

    fireEvent.click(recordingSidebarItem);
    await waitFor(() => {
      expect(screen.queryByText('エラー後の誤付与テキスト')).not.toBeInTheDocument();
    });

    // Even if a recording event arrives later without start_recording, the old note must not light up.
    fireEvent.click(await screen.findByRole('button', { name: '既存ノート' }));
    const recordingSidebarItemAfter = await screen.findByRole('button', { name: /無題のノート/ });
    await emitEvent('recording-status', makeRecordingStatus({ state: 'recording' }));
    expect(within(recordingSidebarItemAfter).queryByLabelText('録音中')).not.toBeInTheDocument();
    expect(createdNoteId).not.toBe('');
  });

  it('resets recordingNoteId when start_recording throws while not recording', async () => {
    const existingNote: Note = {
      ...createEmptyNote('personal'),
      id: 'note-existing-2',
      title: '既存ノート2',
    };
    let snap: AppDataSnapshot = {
      notes: [existingNote],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings(),
      audit_logs: [],
      chat_history: [],
    };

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
          throw new Error('device busy');
        default:
          return null;
      }
    });

    render(<App />);
    fireEvent.click(await screen.findByRole('button', { name: '録音' }));

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('start_recording', expect.anything());
    });
    expect(await screen.findByText(/device busy/)).toBeInTheDocument();

    const existingBtn = await screen.findByRole('button', { name: '既存ノート2' });
    fireEvent.click(existingBtn);
    const createdSidebarItem = await screen.findByRole('button', { name: /無題のノート/ });

    await emitEvent('live-transcript-segment', {
      id: 'seg-after-throw',
      start_ms: 0,
      end_ms: 1000,
      speaker: 'S1',
      text: '開始失敗後の誤付与テキスト',
    });
    fireEvent.click(createdSidebarItem);
    await waitFor(() => {
      expect(screen.queryByText('開始失敗後の誤付与テキスト')).not.toBeInTheDocument();
    });

    fireEvent.click(await screen.findByRole('button', { name: '既存ノート2' }));
    const createdSidebarItemAfter = await screen.findByRole('button', { name: /無題のノート/ });
    await emitEvent('recording-status', makeRecordingStatus({ state: 'recording' }));
    expect(within(createdSidebarItemAfter).queryByLabelText('録音中')).not.toBeInTheDocument();
  });

  it('shows 同期失敗 instead of spinning 同期待ち in the fallback topbar SyncBadge when a note failed', async () => {
    const failedNote: Note = {
      ...createEmptyNote('personal'),
      id: 'note-failed-1',
      title: '同期失敗ノート',
      sync: {
        status: 'failed',
        last_synced_at: null,
        error: 'HTTP 500',
      },
    };
    const pendingNote: Note = {
      ...createEmptyNote('personal'),
      id: 'note-pending-1',
      title: '同期待ちノート',
      sync: {
        status: 'pending',
        last_synced_at: null,
        error: null,
      },
    };
    const snap: AppDataSnapshot = {
      notes: [pendingNote, failedNote],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings({ sync_provider: 'd1' }),
      audit_logs: [],
      chat_history: [],
    };

    invokeMock.mockImplementation(async (cmd: string) => {
      switch (cmd) {
        case 'get_snapshot':
          return snap;
        case 'get_secret_status_cmd':
          return makeSecrets({ sync_configured: true });
        case 'list_asr_models':
        case 'list_audio_devices':
        case 'list_integration_adapters':
          return [];
        case 'get_mcp_config_preview':
          return '';
        case 'sync_now':
          return snap;
        default:
          return null;
      }
    });

    const { container } = render(<App />);
    await screen.findByText('同期失敗ノート');

    const topbar = container.querySelector('.topbar') as HTMLElement;
    expect(topbar).toBeTruthy();
    const failedBadge = within(topbar).getByLabelText('同期失敗');
    expect(failedBadge).toBeInTheDocument();
    expect(failedBadge).toHaveTextContent('同期失敗');
    expect(failedBadge).toHaveAttribute('title', '同期失敗: HTTP 500');
    expect(within(topbar).queryByLabelText('同期待ち')).not.toBeInTheDocument();

    fireEvent.click(failedBadge);
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('sync_now');
    });
  });

  it('saves stopped recording into the original note when idle arrives before stop_recording resolves', async () => {
    const otherNote: Note = {
      ...createEmptyNote('personal'),
      id: 'note-other-midrec',
      title: '別ノート',
    };
    let snap: AppDataSnapshot = {
      notes: [otherNote],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings(),
      audit_logs: [],
      chat_history: [],
    };
    const savedIds: string[] = [];
    let recordingNoteIdCreated = '';
    let resolveStop: ((status: RecordingStatus) => void) | null = null;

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
          if (!recordingNoteIdCreated) recordingNoteIdCreated = note.id;
          savedIds.push(note.id);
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
            temp_wav_path: 'temp_recordings/rec_mid.wav',
          });
        case 'stop_recording':
          return new Promise<RecordingStatus>((resolve) => {
            resolveStop = resolve;
          });
        default:
          return null;
      }
    });

    render(<App />);
    fireEvent.click(await screen.findByRole('button', { name: '録音' }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('start_recording', expect.anything());
    });
    const stopBtn = await screen.findByRole('button', { name: '停止' });

    // Switch active note mid-recording so fallback to activeNoteId would pick the wrong note.
    fireEvent.click(await screen.findByRole('button', { name: '別ノート' }));
    const savedCountBeforeStop = savedIds.length;

    await waitFor(() => {
      expect(listenHandlers.get('recording-status')?.length ?? 0).toBeGreaterThan(0);
    });

    fireEvent.click(stopBtn);
    await waitFor(() => {
      expect(resolveStop).not.toBeNull();
    });

    // Backend emits idle BEFORE stop_recording resolves.
    await emitEvent('recording-status', makeRecordingStatus({ state: 'idle' }));
    await act(async () => {
      resolveStop?.(makeRecordingStatus({ state: 'idle', elapsed_ms: 2500 }));
    });

    await waitFor(() => {
      expect(savedIds.length).toBeGreaterThan(savedCountBeforeStop);
    });
    expect(recordingNoteIdCreated).not.toBe('');
    expect(recordingNoteIdCreated).not.toBe('note-other-midrec');
    expect(savedIds[savedIds.length - 1]).toBe(recordingNoteIdCreated);
  });

  it('prevents duplicate note creation on rapid double-tap of start recording and new note', async () => {
    let snap: AppDataSnapshot = {
      notes: [],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings(),
      audit_logs: [],
      chat_history: [],
    };
    const saveResolvers: Array<() => void> = [];

    invokeMock.mockImplementation((cmd: string, args?: Record<string, unknown>) => {
      switch (cmd) {
        case 'get_snapshot':
          return Promise.resolve(snap);
        case 'get_secret_status_cmd':
          return Promise.resolve(makeSecrets());
        case 'list_asr_models':
          return Promise.resolve([
            {
              id: 'soniox-stt-realtime-v3',
              name: 'Soniox Realtime',
              provider: 'cloud_soniox',
              is_local: false,
              installed: true,
              is_compatible: true,
              supports_realtime: true,
            },
          ]);
        case 'list_audio_devices':
        case 'list_integration_adapters':
          return Promise.resolve([]);
        case 'get_mcp_config_preview':
          return Promise.resolve('');
        case 'save_note': {
          const note = args?.note as Note;
          return new Promise<AppDataSnapshot>((resolve) => {
            saveResolvers.push(() => {
              snap = { ...snap, notes: [note, ...snap.notes.filter((n) => n.id !== note.id)] };
              resolve(snap);
            });
          });
        }
        case 'start_recording':
          return Promise.resolve(
            makeRecordingStatus({
              state: 'recording',
              elapsed_ms: 100,
              temp_wav_path: 'temp_recordings/rec_dbl.wav',
            })
          );
        default:
          return Promise.resolve(null);
      }
    });

    render(<App />);

    // Double-tap 新規ノート while first save_note is still in-flight
    const newNoteBtn = await screen.findByRole('button', { name: '新規ノート' });
    fireEvent.click(newNoteBtn);
    fireEvent.click(newNoteBtn);
    expect(saveResolvers).toHaveLength(1);

    await act(async () => {
      saveResolvers.shift()?.();
      await Promise.resolve();
    });

    // Double-tap 録音 while first save_note is still in-flight
    const recordBtn = await screen.findByRole('button', { name: '録音' });
    fireEvent.click(recordBtn);
    fireEvent.click(recordBtn);
    expect(saveResolvers).toHaveLength(1);

    await act(async () => {
      saveResolvers.shift()?.();
      await Promise.resolve();
    });
    expect(await screen.findByRole('button', { name: '停止' })).toBeInTheDocument();
  });

  it('flushes pending title edit before invoking sync_now from topbar SyncBadge', async () => {
    const initialNote: Note = {
      ...createEmptyNote('personal'),
      id: 'note-sync-flush',
      title: '変更前タイトル',
      sync: { status: 'pending', last_synced_at: '2026-12-01T00:00:00.000Z', error: null },
    };
    let snap: AppDataSnapshot = {
      notes: [initialNote],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings({ sync_provider: 'd1' }),
      audit_logs: [],
      chat_history: [],
    };
    const callOrder: string[] = [];

    invokeMock.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      switch (cmd) {
        case 'get_snapshot':
          return snap;
        case 'get_secret_status_cmd':
          return makeSecrets({ sync_configured: true });
        case 'list_asr_models':
        case 'list_audio_devices':
        case 'list_integration_adapters':
          return [];
        case 'get_mcp_config_preview':
          return '';
        case 'save_note_fast': {
          const note = args?.note as Note;
          callOrder.push(`save_note_fast:${note.title}`);
          snap = { ...snap, notes: snap.notes.map((n) => (n.id === note.id ? note : n)) };
          return note;
        }
        case 'sync_now':
          callOrder.push('sync_now');
          return snap;
        default:
          return null;
      }
    });

    const { container } = render(<App />);
    fireEvent.click(await screen.findByRole('button', { name: /変更前タイトル/ }));

    const titleInput = await screen.findByLabelText('ノートタイトル');
    fireEvent.focus(titleInput);
    fireEvent.change(titleInput, { target: { value: '同期前タイトル' } });

    const topbar = container.querySelector('.topbar') as HTMLElement;
    const syncBadge = within(topbar).getByRole('button', { name: /同期待ち/ });
    fireEvent.click(syncBadge);

    await waitFor(() => {
      expect(callOrder).toContain('sync_now');
    });
    expect(callOrder[0]).toBe('save_note_fast:同期前タイトル');
    expect(callOrder.indexOf('save_note_fast:同期前タイトル')).toBeLessThan(
      callOrder.indexOf('sync_now')
    );
  });
});
