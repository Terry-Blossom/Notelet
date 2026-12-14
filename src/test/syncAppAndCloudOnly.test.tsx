import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, cleanup, act } from '@testing-library/react';
import { AppDataSnapshot, AppSettings, Note, SecretStatus } from '../types';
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

import { App, mergeSyncedSnapshot, syncedContentChanged } from '../App';
import { NoteEditorView } from '../components/NoteEditorView';
import { SyncBadge } from '../components/SyncBadge';

const makeSettings = (overrides: Partial<AppSettings> = {}): AppSettings => ({
  plan_tier: 'enterprise',
  active_asr_model_id: 'whisper-small-q5',
  active_asr_provider: 'local_whisper',
  language: 'ja',
  ui_language: 'ja',
  allow_cloud_asr: false,
  llm_provider: 'none',
  llm_model: '',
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

describe('#137: Local-first launch (#104 gate removed), SyncBadge, and cloud-only note loading', () => {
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

  it('opens immediately without any setup block when sync_provider is none (#104 gate removed)', async () => {
    const localNote: Note = {
      ...createEmptyNote('personal'),
      id: 'local-1',
      title: 'ローカル専用ノート',
      summary: '同期なしでも閲覧できる要約',
      storage_mode: 'local',
    };
    const snapshot: AppDataSnapshot = {
      notes: [localNote],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings({ sync_provider: 'none' }),
      audit_logs: [],
      chat_history: [],
    };

    invokeMock.mockImplementation(async (cmd: string) => {
      switch (cmd) {
        case 'get_snapshot':
          return snapshot;
        case 'get_secret_status_cmd':
          return makeSecrets({ sync_configured: false });
        case 'list_asr_models':
        case 'list_audio_devices':
        case 'list_integration_adapters':
          return [];
        case 'get_mcp_config_preview':
          return '';
        default:
          return null;
      }
    });

    render(<App />);

    expect(await screen.findByRole('button', { name: 'ホーム' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: '録音' })).toBeInTheDocument();
    expect(screen.getByText('ローカル専用ノート')).toBeInTheDocument();
    expect(screen.queryByTestId('notion-setup-gate')).not.toBeInTheDocument();
    expect(screen.queryByText(/Notion 連携の設定が必要です/)).not.toBeInTheDocument();
  });

  it('renders SyncBadge for all sync states and cloud_only mode in Japanese and English', () => {
    const { rerender } = render(
      <SyncBadge
        sync={{ status: 'local', last_synced_at: null, error: null }}
        storageMode="local"
      />
    );
    expect(screen.getByLabelText('ローカル保存')).toBeInTheDocument();

    rerender(
      <SyncBadge
        sync={{ status: 'pending', last_synced_at: null, error: null }}
        storageMode="local"
      />
    );
    expect(screen.getByLabelText('同期待ち')).toBeInTheDocument();
    expect(screen.queryByText('同期待ち')).not.toBeInTheDocument();

    rerender(
      <SyncBadge
        sync={{ status: 'synced', last_synced_at: '2026-11-30T00:00:00.000Z', error: null }}
        storageMode="local"
      />
    );
    expect(screen.getByLabelText('同期済み')).toBeInTheDocument();

    rerender(
      <SyncBadge
        sync={{ status: 'synced', last_synced_at: '2026-11-30T00:00:00.000Z', error: null }}
        storageMode="cloud_only"
      />
    );
    expect(screen.getByLabelText('クラウドのみ')).toBeInTheDocument();
    expect(screen.queryByText('クラウドのみ')).not.toBeInTheDocument();

    rerender(
      <SyncBadge
        sync={{ status: 'failed', last_synced_at: null, error: 'timeout' }}
        storageMode="local"
      />
    );
    expect(screen.getByText('同期失敗')).toBeInTheDocument();
    expect(screen.getByLabelText('同期失敗')).toHaveAttribute('title', '同期失敗: timeout');

    setLocale('en');
    rerender(
      <SyncBadge
        sync={{ status: 'synced', last_synced_at: '2026-11-30T00:00:00.000Z', error: null }}
        storageMode="cloud_only"
      />
    );
    expect(screen.getByLabelText('Cloud only')).toBeInTheDocument();
    expect(screen.queryByText('Cloud only')).not.toBeInTheDocument();
  });

  it('loads cloud_only note body via fetch_cloud_note_content and removes Notion save UI from NoteEditorView', async () => {
    const cloudOnlyNote: Note = {
      ...createEmptyNote('personal'),
      id: 'note-cloud-1',
      title: 'クラウド専用ノート',
      storage_mode: 'cloud_only',
      sync: {
        status: 'synced',
        last_synced_at: '2026-11-30T00:00:00.000Z',
        error: null,
      },
    };

    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === 'fetch_cloud_note_content') {
        return {
          ...cloudOnlyNote,
          summary: 'クラウドDBから取得した要約です。',
          segments: [
            {
              id: 'seg-1',
              start_ms: 0,
              end_ms: 3000,
              speaker: '話者1',
              text: 'クラウドから読み込んだ発話テキスト',
            },
          ],
        };
      }
      return null;
    });

    render(
      <NoteEditorView
        note={cloudOnlyNote}
        allNotes={[cloudOnlyNote]}
        folders={[{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }]}
        settings={makeSettings({ sync_provider: 'd1', cloud_only_mode: true })}
        recipes={[]}
        secretStatus={makeSecrets({ sync_configured: true })}
        transcribing={false}
        transcribeError={null}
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

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('fetch_cloud_note_content', {
        noteId: 'note-cloud-1',
      });
    });
    expect(await screen.findByText('クラウドから読み込んだ発話テキスト')).toBeInTheDocument();

    // Share menu must not contain any Notion save buttons
    fireEvent.click(screen.getByRole('button', { name: '共有' }));
    expect(screen.queryByText(/Notion/)).not.toBeInTheDocument();
  });

  it('triggers sync_now from topbar pending badge and updates snapshot on sync-status event', async () => {
    const pendingNote: Note = {
      ...createEmptyNote('personal'),
      id: 'note-pending-1',
      title: '同期待ちノート',
      updated_at: '2026-11-30T01:00:00.000Z',
      sync: {
        status: 'pending',
        last_synced_at: null,
        error: null,
      },
    };
    const syncedNote: Note = {
      ...pendingNote,
      sync: {
        status: 'synced',
        last_synced_at: '2026-11-30T01:05:00.000Z',
        error: null,
      },
    };
    let currentSnap: AppDataSnapshot = {
      notes: [pendingNote],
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
          return currentSnap;
        case 'get_secret_status_cmd':
          return makeSecrets({ sync_configured: true });
        case 'list_asr_models':
        case 'list_audio_devices':
        case 'list_integration_adapters':
          return [];
        case 'get_mcp_config_preview':
          return '';
        case 'sync_now':
          currentSnap = { ...currentSnap, notes: [syncedNote] };
          return currentSnap;
        default:
          return null;
      }
    });

    render(<App />);

    const pendingBtn = await screen.findByRole('button', { name: '同期待ち' });
    expect(pendingBtn.textContent).toBe('');
    expect(screen.queryByText(/^同期待ち( \d+件)?$/)).not.toBeInTheDocument();
    const searchBtn = screen.getByRole('button', { name: 'ノートや会話を検索' });
    expect(
      Boolean(pendingBtn.compareDocumentPosition(searchBtn) & Node.DOCUMENT_POSITION_FOLLOWING)
    ).toBe(true);
    fireEvent.click(pendingBtn);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('sync_now');
    });
    await waitFor(() => {
      expect(screen.queryByRole('button', { name: '同期待ち' })).not.toBeInTheDocument();
    });

    // Emit snapshot-updated event with a newly pulled note (sync-status alone no longer triggers redundant get_snapshot)
    const remoteNote: Note = {
      ...createEmptyNote('personal'),
      id: 'note-pulled-2',
      title: '別端末から同期されたノート',
      sync: { status: 'synced', last_synced_at: '2026-11-30T02:00:00.000Z', error: null },
    };
    currentSnap = { ...currentSnap, notes: [remoteNote, syncedNote] };

    const getSnapshotCallsBeforeStatus = invokeMock.mock.calls.filter(
      ([cmd]) => cmd === 'get_snapshot'
    ).length;

    await act(async () => {
      for (const h of listenHandlers.get('sync-status') ?? []) {
        h({ payload: { last_sync_at: '2026-11-30T02:00:00.000Z', last_error: null } });
      }
    });

    const getSnapshotCallsAfterStatus = invokeMock.mock.calls.filter(
      ([cmd]) => cmd === 'get_snapshot'
    ).length;
    expect(getSnapshotCallsAfterStatus).toBe(getSnapshotCallsBeforeStatus);

    await waitFor(() => {
      const keys = Array.from(listenHandlers.keys());
      if (!keys.includes('snapshot-updated')) {
        throw new Error(`keys=${JSON.stringify(keys)}`);
      }
    });

    await act(async () => {
      for (const h of listenHandlers.get('snapshot-updated') ?? []) {
        h({ payload: currentSnap });
      }
    });

    expect(await screen.findByText('別端末から同期されたノート')).toBeInTheDocument();
  });

  it('prevents concurrent sync_now calls between 3s polling and visibilitychange resume', async () => {
    vi.useFakeTimers();
    let resolveSync: ((snap: AppDataSnapshot) => void) | null = null;
    const snap: AppDataSnapshot = {
      notes: [],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings({ sync_provider: 'd1' }),
      audit_logs: [],
      chat_history: [],
    };
    let syncNowCount = 0;

    invokeMock.mockImplementation((cmd: string) => {
      switch (cmd) {
        case 'get_snapshot':
          return Promise.resolve(snap);
        case 'get_secret_status_cmd':
          return Promise.resolve(makeSecrets({ sync_configured: true }));
        case 'list_asr_models':
        case 'list_audio_devices':
        case 'list_integration_adapters':
          return Promise.resolve([]);
        case 'get_mcp_config_preview':
          return Promise.resolve('');
        case 'sync_now':
          syncNowCount += 1;
          return new Promise<AppDataSnapshot>((resolve) => {
            resolveSync = resolve;
          });
        default:
          return Promise.resolve(null);
      }
    });

    render(<App />);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    // Advance 3s to trigger polling sync_now (stays in-flight)
    await act(async () => {
      vi.advanceTimersByTime(3000);
      await Promise.resolve();
    });
    expect(syncNowCount).toBe(1);

    // Simulate background -> foreground resume while poll sync_now is still in-flight
    Object.defineProperty(document, 'visibilityState', {
      configurable: true,
      value: 'visible',
    });
    await act(async () => {
      document.dispatchEvent(new Event('visibilitychange'));
      await Promise.resolve();
    });

    // Must not start a concurrent sync_now while one is already in flight
    expect(syncNowCount).toBe(1);

    await act(async () => {
      resolveSync?.(snap);
      await Promise.resolve();
    });
    vi.useRealTimers();
  });

  it('merges synced snapshots without regressing sync state and ignores metadata-only edits', () => {
    const syncedNote: Note = {
      ...createEmptyNote('personal'),
      id: 'note-merge-1',
      title: '競合テスト',
      updated_at: '2026-11-30T00:00:00.000Z',
      sync: {
        status: 'synced',
        last_synced_at: '2026-11-30T00:05:00.000Z',
        error: null,
      },
    };
    const prev: AppDataSnapshot = {
      notes: [syncedNote],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings({ sync_provider: 'd1' }),
      audit_logs: [],
      chat_history: [],
      popup_chat_sessions: [],
    };
    const staleIncoming: AppDataSnapshot = {
      ...prev,
      notes: [
        {
          ...syncedNote,
          sync: {
            status: 'pending',
            last_synced_at: '2026-11-30T00:00:00.000Z',
            error: null,
          },
        },
      ],
    };

    expect(mergeSyncedSnapshot(prev, staleIncoming)).toBe(prev);

    const deletedElsewhere: AppDataSnapshot = {
      ...prev,
      notes: [],
    };
    const mergedAfterDelete = mergeSyncedSnapshot(prev, deletedElsewhere);
    expect(mergedAfterDelete.notes).toHaveLength(0);

    const metadataOnly: Note = {
      ...syncedNote,
      tags: ['tag-1'],
      pinned: true,
      updated_at: '2026-11-30T01:00:00.000Z',
    };
    expect(syncedContentChanged(syncedNote, metadataOnly)).toBe(false);
    expect(syncedContentChanged(syncedNote, { ...syncedNote, summary: '更新要約' })).toBe(true);
  });
});
