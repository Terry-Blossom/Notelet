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

  it('prevents concurrent sync_now calls between 15s fallback polling and visibilitychange resume', async () => {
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

    // Advance 15s to trigger fallback polling sync_now (stays in-flight)
    await act(async () => {
      vi.advanceTimersByTime(15000);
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

    const missingWithoutTombstone: AppDataSnapshot = {
      ...prev,
      notes: [],
    };
    const mergedWithoutTombstone = mergeSyncedSnapshot(prev, missingWithoutTombstone);
    expect(mergedWithoutTombstone.notes).toHaveLength(1);
    expect(mergedWithoutTombstone.notes[0].id).toBe('note-merge-1');

    const deletedWithTombstone: AppDataSnapshot = {
      ...prev,
      notes: [],
      deleted_notes: [
        { note_id: 'note-merge-1', deleted_at: '2026-11-30T00:10:00.000Z' },
      ],
    };
    const mergedAfterDelete = mergeSyncedSnapshot(prev, deletedWithTombstone);
    expect(mergedAfterDelete.notes).toHaveLength(0);

    // Tombstone does not override a strictly newer pending local edit
    const newerPendingPrev: AppDataSnapshot = {
      ...prev,
      notes: [
        {
          ...syncedNote,
          updated_at: '2026-11-30T00:20:00.000Z',
          sync: { status: 'pending', last_synced_at: null, error: null },
        },
      ],
    };
    expect(mergeSyncedSnapshot(newerPendingPrev, deletedWithTombstone).notes).toHaveLength(1);

    const metadataOnly: Note = {
      ...syncedNote,
      remote_recording: {
        device_id: 'dev-other',
        device_name: 'Other',
        note_id: syncedNote.id,
        heartbeat_at: '2026-11-30T01:00:00.000Z',
      },
      updated_at: '2026-11-30T01:00:00.000Z',
    };
    expect(syncedContentChanged(syncedNote, metadataOnly)).toBe(false);
    expect(syncedContentChanged(syncedNote, { ...syncedNote, summary: '更新要約' })).toBe(true);
    expect(syncedContentChanged(syncedNote, { ...syncedNote, tags: ['tag-1'] })).toBe(true);
    expect(syncedContentChanged(syncedNote, { ...syncedNote, pinned: true })).toBe(true);
    expect(syncedContentChanged(syncedNote, { ...syncedNote, participants: ['Alice'] })).toBe(true);
    expect(syncedContentChanged(syncedNote, { ...syncedNote, decisions: ['決定A'] })).toBe(true);
    expect(
      syncedContentChanged(syncedNote, {
        ...syncedNote,
        action_items: [{ id: 'a1', text: 'タスク', assignee: 'Alice', done: false }],
      })
    ).toBe(true);
    expect(syncedContentChanged(syncedNote, { ...syncedNote, follow_up_draft: '返信案' })).toBe(true);
    expect(syncedContentChanged(syncedNote, { ...syncedNote, duration_sec: 42 })).toBe(true);
    expect(
      syncedContentChanged(syncedNote, {
        ...syncedNote,
        summary_history: [
          { id: 'rev-1', created_at: '2026-11-30T01:00:00.000Z', model_label: 'm1', summary: 'old' },
        ],
      })
    ).toBe(true);

    // Timestamp tie keeps local when local is pending
    const pendingLocal: Note = {
      ...syncedNote,
      title: 'ローカル未同期タイトル',
      sync: { status: 'pending', last_synced_at: null, error: null },
    };
    const pendingPrev: AppDataSnapshot = { ...prev, notes: [pendingLocal] };
    const tiedIncoming: AppDataSnapshot = {
      ...prev,
      notes: [
        {
          ...syncedNote,
          title: '古いサーバータイトル',
          sync: { status: 'synced', last_synced_at: '2026-11-30T00:05:00.000Z', error: null },
        },
      ],
    };
    expect(mergeSyncedSnapshot(pendingPrev, tiedIncoming)).toBe(pendingPrev);

    // mergeSyncedSnapshot detects action_items / decisions / tags / follow_up_draft / pinned on same timestamp
    const incomingWithFields: AppDataSnapshot = {
      ...prev,
      notes: [
        {
          ...syncedNote,
          action_items: [{ id: 'a1', text: '対応', assignee: 'Bob', done: false }],
          decisions: ['採用'],
          tags: ['t1'],
          follow_up_draft: '確認お願いします',
          pinned: true,
        },
      ],
    };
    const mergedFields = mergeSyncedSnapshot(prev, incomingWithFields);
    expect(mergedFields.notes[0].action_items).toHaveLength(1);
    expect(mergedFields.notes[0].decisions).toEqual(['採用']);
    expect(mergedFields.notes[0].tags).toEqual(['t1']);
    expect(mergedFields.notes[0].follow_up_draft).toBe('確認お願いします');
    expect(mergedFields.notes[0].pinned).toBe(true);

    // mergeSyncedSnapshot detects segments / duration_sec / summary_history diffs at the same updated_at
    const incomingWithBodyDiff: AppDataSnapshot = {
      ...prev,
      notes: [
        {
          ...syncedNote,
          duration_sec: 120,
          segments: [{ id: 's-new', start_ms: 0, end_ms: 5000, speaker: 'S1', text: '追記' }],
          summary_history: [
            { id: 'rev-new', created_at: '2026-11-30T00:00:00.000Z', model_label: 'm1', summary: 'v1' },
          ],
        },
      ],
    };
    const mergedBodyDiff = mergeSyncedSnapshot(prev, incomingWithBodyDiff);
    expect(mergedBodyDiff).not.toBe(prev);
    expect(mergedBodyDiff.notes[0].duration_sec).toBe(120);
    expect(mergedBodyDiff.notes[0].segments).toHaveLength(1);
    expect(mergedBodyDiff.notes[0].summary_history).toHaveLength(1);
  });

  it('detects language and imported_notion_page_id diffs even at equal updated_at (#164)', () => {
    const baseNote: Note = {
      ...createEmptyNote('personal'),
      id: 'note-meta-diff-1',
      title: 'フィールド差分テスト',
      language: 'ja',
      imported_notion_page_id: null,
      updated_at: '2026-12-01T00:00:00.000Z',
      sync: {
        status: 'synced',
        last_synced_at: '2026-12-01T00:05:00.000Z',
        error: null,
      },
    };
    const prev: AppDataSnapshot = {
      notes: [baseNote],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings({ sync_provider: 'd1' }),
      audit_logs: [],
      chat_history: [],
      popup_chat_sessions: [],
    };

    // undefined vs null for optional imported_notion_page_id is treated as equal
    expect(syncedContentChanged(baseNote, { ...baseNote, imported_notion_page_id: undefined })).toBe(
      false
    );
    expect(syncedContentChanged(baseNote, { ...baseNote, language: 'en' })).toBe(true);
    expect(
      syncedContentChanged(baseNote, { ...baseNote, imported_notion_page_id: 'notion-page-123' })
    ).toBe(true);

    const incomingLangDiff: AppDataSnapshot = {
      ...prev,
      notes: [{ ...baseNote, language: 'en' }],
    };
    const mergedLang = mergeSyncedSnapshot(prev, incomingLangDiff);
    expect(mergedLang).not.toBe(prev);
    expect(mergedLang.notes[0].language).toBe('en');

    const incomingNotionIdDiff: AppDataSnapshot = {
      ...prev,
      notes: [{ ...baseNote, imported_notion_page_id: 'notion-page-123' }],
    };
    const mergedNotionId = mergeSyncedSnapshot(prev, incomingNotionIdDiff);
    expect(mergedNotionId).not.toBe(prev);
    expect(mergedNotionId.notes[0].imported_notion_page_id).toBe('notion-page-123');
  });

  it('does not roll back pending local rename when fetch_cloud_note_content returns old title', async () => {
    const cloudOnlyPending: Note = {
      ...createEmptyNote('personal'),
      id: 'note-cloud-pending-title',
      title: 'ローカル新タイトル',
      updated_at: '2026-12-01T10:00:00.000Z',
      storage_mode: 'cloud_only',
      sync: { status: 'pending', last_synced_at: null, error: null },
    };
    const onUpdateNote = vi.fn();

    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === 'fetch_cloud_note_content') {
        return {
          ...cloudOnlyPending,
          title: '古いクラウドタイトル',
          updated_at: '2026-12-01T09:00:00.000Z',
          summary: 'クラウド要約',
          segments: [
            { id: 'seg-1', start_ms: 0, end_ms: 1000, speaker: 'S1', text: 'クラウド本文' },
          ],
          sync: { status: 'synced', last_synced_at: '2026-12-01T09:05:00.000Z', error: null },
        };
      }
      return null;
    });

    render(
      <NoteEditorView
        note={cloudOnlyPending}
        allNotes={[cloudOnlyPending]}
        folders={[{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }]}
        settings={makeSettings({ sync_provider: 'd1', cloud_only_mode: true })}
        recipes={[]}
        secretStatus={makeSecrets({ sync_configured: true })}
        transcribing={false}
        transcribeError={null}
        onUpdateNote={onUpdateNote}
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

    expect(await screen.findByText('クラウド本文')).toBeInTheDocument();
    expect(screen.getByLabelText('ノートタイトル')).toHaveValue('ローカル新タイトル');
    expect(onUpdateNote).not.toHaveBeenCalled();
  });

  it('ignores stale fetch_cloud_note_content response after switching cloud_only notes', async () => {
    const noteA: Note = {
      ...createEmptyNote('personal'),
      id: 'note-cloud-a',
      title: 'Note A',
      storage_mode: 'cloud_only',
      sync: { status: 'synced', last_synced_at: '2026-12-01T00:00:00.000Z', error: null },
    };
    const noteB: Note = {
      ...createEmptyNote('personal'),
      id: 'note-cloud-b',
      title: 'Note B',
      storage_mode: 'cloud_only',
      sync: { status: 'synced', last_synced_at: '2026-12-01T00:00:00.000Z', error: null },
    };
    let resolveA!: (n: Note) => void;
    let resolveB!: (n: Note) => void;

    invokeMock.mockImplementation((cmd: string, args: { noteId: string }) => {
      if (cmd === 'fetch_cloud_note_content') {
        if (args.noteId === 'note-cloud-a') {
          return new Promise<Note>((resolve) => {
            resolveA = resolve;
          });
        }
        return new Promise<Note>((resolve) => {
          resolveB = resolve;
        });
      }
      return Promise.resolve(null);
    });

    const props = {
      allNotes: [noteA, noteB],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' as const }],
      settings: makeSettings({ sync_provider: 'd1', cloud_only_mode: true }),
      recipes: [],
      secretStatus: makeSecrets({ sync_configured: true }),
      transcribing: false,
      transcribeError: null,
      onUpdateNote: vi.fn(),
      onCopyText: vi.fn(),
      onPastePrepare: vi.fn(),
      onSummarize: vi.fn(),
      onDraftFollowup: vi.fn(),
      onRunRecipe: vi.fn(),
      onSaveRecipe: vi.fn(),
      onChatNote: vi.fn(),
      onShareSlack: vi.fn(),
      onSendWebhook: vi.fn(),
      onAddDictionaryTerm: vi.fn(),
      onGoSettings: vi.fn(),
    };

    const { rerender } = render(<NoteEditorView {...props} note={noteA} />);
    rerender(<NoteEditorView {...props} note={noteB} />);

    await act(async () => {
      resolveB({
        ...noteB,
        segments: [{ id: 'sb', start_ms: 0, end_ms: 1000, speaker: 'S1', text: 'Bの本文' }],
      });
      await Promise.resolve();
    });
    expect(await screen.findByText('Bの本文')).toBeInTheDocument();

    await act(async () => {
      resolveA({
        ...noteA,
        segments: [{ id: 'sa', start_ms: 0, end_ms: 1000, speaker: 'S1', text: 'Aの本文' }],
      });
      await Promise.resolve();
    });
    expect(screen.getByText('Bの本文')).toBeInTheDocument();
    expect(screen.queryByText('Aの本文')).not.toBeInTheDocument();
  });

  it('preserves hydrated viewerNote body on manual_notes edit and skips save before hydration for cloud_only notes', async () => {
    const strippedCloudNote: Note = {
      ...createEmptyNote('personal'),
      id: 'note-cloud-memo',
      title: 'クラウドメモ保護',
      storage_mode: 'cloud_only',
      segments: [],
      summary: '',
      decisions: [],
      action_items: [],
      follow_up_draft: '',
      manual_notes: '',
      sync: { status: 'synced', last_synced_at: '2026-12-01T00:00:00.000Z', error: null },
    };
    const hydratedPayload: Note = {
      ...strippedCloudNote,
      summary: 'クラウド要約本文',
      decisions: ['重要決定'],
      action_items: [{ id: 'ai-1', text: 'フォロー', assignee: 'Tetsuya', done: false }],
      follow_up_draft: 'お礼メール',
      summary_history: [
        { id: 'rev-1', created_at: '2026-12-01T00:00:00.000Z', model_label: 'gpt', summary: '旧要約' },
      ],
      segments: [
        { id: 'seg-c1', start_ms: 0, end_ms: 2000, speaker: '話者1', text: '保護対象の発話' },
      ],
    };

    let resolveFetch!: (n: Note) => void;
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === 'fetch_cloud_note_content') {
        return new Promise<Note>((resolve) => {
          resolveFetch = resolve;
        });
      }
      return Promise.resolve(null);
    });
    const onUpdateNote = vi.fn();

    render(
      <NoteEditorView
        note={strippedCloudNote}
        allNotes={[strippedCloudNote]}
        folders={[{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }]}
        settings={makeSettings({ sync_provider: 'd1', cloud_only_mode: true })}
        recipes={[]}
        secretStatus={makeSecrets({ sync_configured: true })}
        transcribing={false}
        transcribeError={null}
        onUpdateNote={onUpdateNote}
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

    fireEvent.click(screen.getByRole('tab', { name: 'メモ' }));
    const memoBox = screen.getByRole('textbox', { name: '自由メモ帳' });
    memoBox.innerHTML = '<p>早すぎる編集</p>';
    fireEvent.input(memoBox);

    // Before hydration completes: must skip saving stripped empty fields and surface warning
    expect(onUpdateNote).not.toHaveBeenCalled();
    expect(
      await screen.findByText('クラウドから本文を読み込み中のため、メモの保存を保留しました')
    ).toBeInTheDocument();

    // Hydrate viewerNote
    await act(async () => {
      resolveFetch(hydratedPayload);
      await Promise.resolve();
    });

    memoBox.innerHTML = '<p>安全なメモ編集</p>';
    fireEvent.input(memoBox);

    expect(onUpdateNote).toHaveBeenCalledTimes(1);
    const saved = onUpdateNote.mock.calls[0][0] as Note;
    expect(saved.manual_notes).toBe('<p>安全なメモ編集</p>');
    expect(saved.segments).toEqual(hydratedPayload.segments);
    expect(saved.summary).toBe('クラウド要約本文');
    expect(saved.decisions).toEqual(['重要決定']);
    expect(saved.action_items).toEqual(hydratedPayload.action_items);
    expect(saved.follow_up_draft).toBe('お礼メール');
    expect(saved.summary_history).toEqual(hydratedPayload.summary_history);
  });

  it('shows hydrated summary, history, decisions, actions, and follow-up draft for cloud_only notes and restores safely', async () => {
    const strippedCloudNote: Note = {
      ...createEmptyNote('personal'),
      id: 'note-cloud-summary-hydrated',
      title: 'クラウド要約履歴テスト',
      storage_mode: 'cloud_only',
      manual_notes: '',
      segments: [],
      summary: '',
      decisions: [],
      action_items: [],
      follow_up_draft: '',
      summary_history: [],
      sync: { status: 'synced', last_synced_at: '2026-12-01T00:00:00.000Z', error: null },
    };
    const hydratedPayload: Note = {
      ...strippedCloudNote,
      manual_notes: '<p>クラウド手書きメモ</p>',
      summary: 'クラウドから復元した現行要約',
      decisions: ['クラウド決定事項A'],
      action_items: [
        { id: 'ai-1', text: '見積書を送付', assignee: '佐藤', done: false },
        { id: 'ai-2', text: '日程を確定', assignee: '', done: true },
      ],
      follow_up_draft: '本日はありがとうございました。',
      summary_history: [
        {
          id: 'rev-cloud-1',
          created_at: '2026-12-01T09:00:00.000Z',
          model_label: 'gpt-4o-mini',
          summary: '復元対象の旧クラウド要約',
        },
        {
          id: 'rev-cloud-2',
          created_at: '2026-12-01T08:00:00.000Z',
          model_label: 'claude',
          summary: 'さらに古いクラウド要約',
        },
      ],
      segments: [
        { id: 'seg-h1', start_ms: 0, end_ms: 2500, speaker: '話者1', text: '保持すべき発話本文' },
      ],
    };

    let resolveFetch!: (n: Note) => void;
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === 'fetch_cloud_note_content') {
        return new Promise<Note>((resolve) => {
          resolveFetch = resolve;
        });
      }
      return Promise.resolve(null);
    });
    const onUpdateNote = vi.fn();

    render(
      <NoteEditorView
        note={strippedCloudNote}
        allNotes={[strippedCloudNote]}
        folders={[{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }]}
        settings={makeSettings({ sync_provider: 'd1', cloud_only_mode: true, llm_provider: 'openai' })}
        recipes={[]}
        secretStatus={makeSecrets({ sync_configured: true, llm_openai_api_key: true })}
        transcribing={false}
        transcribeError={null}
        onUpdateNote={onUpdateNote}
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

    fireEvent.click(screen.getByRole('tab', { name: '要約' }));
    expect(screen.getByText('クラウドから要約・履歴を読み込み中...')).toBeInTheDocument();
    expect(
      screen.queryByText('要約はまだ生成されていません（下のボタンまたは右上から生成できます）')
    ).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /履歴 \(/ })).not.toBeInTheDocument();

    await act(async () => {
      resolveFetch(hydratedPayload);
      await Promise.resolve();
    });

    expect(await screen.findByText('クラウドから復元した現行要約')).toBeInTheDocument();
    expect(screen.getByText('クラウド決定事項A')).toBeInTheDocument();
    expect(screen.getByText('見積書を送付')).toBeInTheDocument();
    expect(screen.getByText('（担当: 佐藤）')).toBeInTheDocument();
    expect(screen.getByText('日程を確定')).toBeInTheDocument();
    expect(screen.getByText('本日はありがとうございました。')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: '履歴 (2)' }));
    fireEvent.click(screen.getByRole('button', { name: /2026-12-01 09:00 \(gpt-4o-mini\)/ }));
    expect(screen.getByText('復元対象の旧クラウド要約')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'このバージョンを復元' }));

    expect(onUpdateNote).toHaveBeenCalledTimes(1);
    const saved = onUpdateNote.mock.calls[0][0] as Note;
    expect(saved.summary).toBe('復元対象の旧クラウド要約');
    expect(saved.segments).toEqual(hydratedPayload.segments);
    expect(saved.decisions).toEqual(hydratedPayload.decisions);
    expect(saved.action_items).toEqual(hydratedPayload.action_items);
    expect(saved.follow_up_draft).toBe(hydratedPayload.follow_up_draft);
    expect(saved.summary_history).toEqual(hydratedPayload.summary_history);
    expect(saved.manual_notes).toBe(hydratedPayload.manual_notes);
  });

  it('shows localized error or unavailable status in NoteSummaryPanel when cloud_only content is not hydrated', async () => {
    const strippedCloudNote: Note = {
      ...createEmptyNote('personal'),
      id: 'note-cloud-summary-fail',
      title: 'クラウド読み込み失敗ノート',
      storage_mode: 'cloud_only',
      segments: [],
      summary: '',
      decisions: [],
      action_items: [],
      follow_up_draft: '',
      summary_history: [],
      sync: { status: 'synced', last_synced_at: '2026-12-01T00:00:00.000Z', error: null },
    };

    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === 'fetch_cloud_note_content') {
        throw new Error('offline');
      }
      return null;
    });

    const { unmount } = render(
      <NoteEditorView
        note={strippedCloudNote}
        allNotes={[strippedCloudNote]}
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

    fireEvent.click(screen.getByRole('tab', { name: '要約' }));
    const alerts = await screen.findAllByRole('alert');
    expect(alerts.some((el) => el.textContent?.includes('読み込み失敗: offline'))).toBe(true);
    expect(
      screen.queryByText('要約はまだ生成されていません（下のボタンまたは右上から生成できます）')
    ).not.toBeInTheDocument();
    unmount();

    // Unavailable state outside Tauri runtime (English locale)
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    setLocale('en');
    render(
      <NoteEditorView
        note={strippedCloudNote}
        allNotes={[strippedCloudNote]}
        folders={[{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }]}
        settings={makeSettings({ sync_provider: 'd1', cloud_only_mode: true, ui_language: 'en' })}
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
    fireEvent.click(screen.getByRole('tab', { name: 'Summary' }));
    expect(
      screen.getByText('Summary and history are unavailable because the cloud note content is not loaded.')
    ).toBeInTheDocument();
    expect(
      screen.queryByText('No summary yet (generate one with the button below or at the top right)')
    ).not.toBeInTheDocument();
  });

  it('keeps cached viewerNote visible during cloud_only re-fetch on updated_at change and shows orphan folder notes in sidebar', async () => {
    const cloudNoteV1: Note = {
      ...createEmptyNote('missing-folder-id'),
      id: 'note-cloud-cache',
      title: 'キャッシュ保持ノート',
      updated_at: '2026-12-01T10:00:00.000Z',
      storage_mode: 'cloud_only',
      segments: [],
      sync: { status: 'synced', last_synced_at: '2026-12-01T10:00:00.000Z', error: null },
    };
    const resolvers: Array<(n: Note) => void> = [];
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === 'fetch_cloud_note_content') {
        return new Promise<Note>((resolve) => {
          resolvers.push(resolve);
        });
      }
      return Promise.resolve(null);
    });

    const props = {
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' as const }],
      settings: makeSettings({ sync_provider: 'd1', cloud_only_mode: true }),
      recipes: [],
      secretStatus: makeSecrets({ sync_configured: true }),
      transcribing: false,
      transcribeError: null,
      onUpdateNote: vi.fn(),
      onCopyText: vi.fn(),
      onPastePrepare: vi.fn(),
      onSummarize: vi.fn(),
      onDraftFollowup: vi.fn(),
      onRunRecipe: vi.fn(),
      onSaveRecipe: vi.fn(),
      onChatNote: vi.fn(),
      onShareSlack: vi.fn(),
      onSendWebhook: vi.fn(),
      onAddDictionaryTerm: vi.fn(),
      onGoSettings: vi.fn(),
    };

    const { rerender } = render(
      <NoteEditorView {...props} note={cloudNoteV1} allNotes={[cloudNoteV1]} />
    );

    // Note with unknown folder_id must still render in the sidebar under the fallback folder.
    expect(screen.getByRole('button', { name: 'キャッシュ保持ノート' })).toBeInTheDocument();
    expect(resolvers).toHaveLength(1);

    await act(async () => {
      resolvers[0]({
        ...cloudNoteV1,
        duration_sec: 15,
        segments: [{ id: 's1', start_ms: 0, end_ms: 15000, speaker: 'S1', text: '初回本文' }],
      });
      await Promise.resolve();
    });
    expect(await screen.findByText('初回本文')).toBeInTheDocument();

    // updated_at changes -> re-fetches while keeping cached viewerNote visible (no blank flash!)
    const cloudNoteV2: Note = {
      ...cloudNoteV1,
      updated_at: '2026-12-01T10:05:00.000Z',
    };
    rerender(<NoteEditorView {...props} note={cloudNoteV2} allNotes={[cloudNoteV2]} />);
    expect(resolvers).toHaveLength(2);
    expect(screen.getByText('初回本文')).toBeInTheDocument();
    expect(screen.getByText('クラウドから読み込み中...')).toBeInTheDocument();

    await act(async () => {
      resolvers[1]({
        ...cloudNoteV2,
        duration_sec: 30,
        segments: [{ id: 's1', start_ms: 0, end_ms: 30000, speaker: 'S1', text: '更新後本文' }],
      });
      await Promise.resolve();
    });
    expect(await screen.findByText('更新後本文')).toBeInTheDocument();
  });
});
