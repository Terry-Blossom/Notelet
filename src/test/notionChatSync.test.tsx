import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, cleanup, act } from '@testing-library/react';
import { AppDataSnapshot, AppSettings, Note, PopupChatSession, SecretStatus } from '../types';
import { createEmptyNote } from '../lib/format';

const { invokeMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
}));

vi.mock('@tauri-apps/api/core', () => ({
  invoke: invokeMock,
  transformCallback: vi.fn(() => 1),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async () => () => {}),
}));

import { App, mergePulledNotionSnapshot } from '../App';

const makeSettings = (overrides: Partial<AppSettings> = {}): AppSettings => ({
  plan_tier: 'enterprise',
  active_asr_model_id: 'whisper-small-q5',
  active_asr_provider: 'local_whisper',
  language: 'ja',
  ui_language: 'ja',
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
  notion_target_id: 'db-123',
  notion_target_type: 'database',
  notion_target_name: '議事録DB',
  notion_mapping: {
    title_prop: 'Name',
    date_prop: 'Date',
    participants_prop: 'Participants',
    summary_prop: 'Summary',
    actions_prop: 'Action Items',
  },
  whisper_cli_path: '',
  parakeet_cli_path: '',
  slack_webhook_configured: false,
  generic_webhook_url: '',
  mcp_enabled: false,
  mcp_scope: 'workspace',
  active_template_id: 'standard',
  notion_viewer_mode: true,
  ...overrides,
});

const readySecrets: SecretStatus = {
  openai_api_key: false,
  deepgram_api_key: false,
  groq_api_key: false,
  llm_openai_api_key: true,
  llm_openai_compatible_api_key: false,
  llm_anthropic_api_key: false,
  llm_gemini_api_key: false,
  notion_access_token: true,
  slack_webhook_url: false,
};

describe('#106: Notion chat sync', () => {
  beforeEach(() => {
    invokeMock.mockReset();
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
    vi.useRealTimers();
    cleanup();
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__;
  });

  it('merges pulled popup_chat_sessions from Notion without duplicating and tracks newer updates', () => {
    const baseNote: Note = {
      ...createEmptyNote('personal'),
      id: 'note-1',
      title: '定例メモ',
      notion_sync: {
        page_id: 'page-1',
        page_url: 'https://notion.so/page-1',
        database_id: 'db-123',
        last_synced_at: '2026-01-01T00:00:00.000Z',
        status: 'synced',
        last_error: null,
      },
    };
    const prev: AppDataSnapshot = {
      notes: [baseNote],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings(),
      audit_logs: [],
      chat_history: [],
      popup_chat_sessions: [
        {
          id: 'sess-1',
          scopeKey: 'note:note-1',
          title: '進捗確認',
          updatedAt: '2026-01-01T00:10:00.000Z',
          messages: [{ role: 'user', text: '進捗は？', createdAt: '2026-01-01T00:10:00.000Z' }],
        },
      ],
    };
    const incoming: AppDataSnapshot = {
      ...prev,
      popup_chat_sessions: [
        {
          id: 'sess-1',
          scopeKey: 'note:note-1',
          title: '進捗確認',
          updatedAt: '2026-01-01T00:20:00.000Z',
          messages: [
            { role: 'user', text: '進捗は？', createdAt: '2026-01-01T00:10:00.000Z' },
            { role: 'assistant', text: '予定通りです。', createdAt: '2026-01-01T00:20:00.000Z' },
          ],
        },
        {
          id: 'sess-2',
          scopeKey: 'note:note-1',
          title: '別端末チャット',
          updatedAt: '2026-01-01T00:30:00.000Z',
          messages: [{ role: 'user', text: '次回日程は？', createdAt: '2026-01-01T00:30:00.000Z' }],
        },
      ],
    };

    const merged = mergePulledNotionSnapshot(prev, incoming);
    expect(merged.popup_chat_sessions).toHaveLength(2);
    const s1 = merged.popup_chat_sessions?.find((s) => s.id === 'sess-1');
    const s2 = merged.popup_chat_sessions?.find((s) => s.id === 'sess-2');
    expect(s1?.messages).toHaveLength(2);
    expect(s2?.title).toBe('別端末チャット');

    // 同じ内容をもう一度マージしても増えない（重複しない）
    const mergedAgain = mergePulledNotionSnapshot(merged, incoming);
    expect(mergedAgain).toBe(merged);
  });

  it('triggers Notion sync automatically when a note chat session is saved', async () => {
    const note: Note = {
      ...createEmptyNote('personal'),
      id: 'note-sync-chat',
      title: 'チャット同期テストノート',
      summary: 'テスト要約',
      storage_mode: 'notion_only',
      notion_sync: {
        page_id: 'page-sync-1',
        page_url: 'https://notion.so/page-sync-1',
        database_id: 'db-123',
        last_synced_at: '2026-01-01T00:00:00.000Z',
        status: 'synced',
        last_error: null,
      },
    };
    let currentSnap: AppDataSnapshot = {
      notes: [note],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings(),
      audit_logs: [],
      chat_history: [],
      popup_chat_sessions: [],
    };
    const syncedNoteIds: string[] = [];

    invokeMock.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      switch (cmd) {
        case 'get_snapshot':
        case 'notion_pull_notes':
          return currentSnap;
        case 'get_secret_status_cmd':
          return readySecrets;
        case 'list_asr_models':
        case 'list_audio_devices':
        case 'list_integration_adapters':
          return [];
        case 'get_mcp_config_preview':
          return '';
        case 'fetch_notion_note_content':
          return { ...note, summary: 'テスト要約' };
        case 'save_popup_chat_sessions': {
          const sessions = (args?.sessions as PopupChatSession[]) || [];
          currentSnap = { ...currentSnap, popup_chat_sessions: sessions };
          return currentSnap;
        }
        case 'chat_notes_cmd':
          return { answer: 'Notionにも同期される回答です。', citations: [] };
        case 'notion_save_note': {
          const nid = args?.noteId as string;
          syncedNoteIds.push(nid);
          return {
            ...note,
            notion_sync: { ...note.notion_sync, status: 'synced' },
          };
        }
        default:
          return null;
      }
    });

    render(<App />);
    await screen.findByText('チャット同期テストノート');
    fireEvent.click(screen.getByRole('button', { name: 'ノート' }));

    const chatInput = await screen.findByRole('textbox', { name: 'ノートについて何でも質問' });
    fireEvent.change(chatInput, { target: { value: '要点を教えて' } });
    await act(async () => {
      fireEvent.keyDown(chatInput, { key: 'Enter' });
    });

    expect(await screen.findByText('Notionにも同期される回答です。')).toBeInTheDocument();

    // デバウンス後に notion_save_note が対象ノートIDで呼ばれること
    await waitFor(
      () => {
        expect(syncedNoteIds).toContain('note-sync-chat');
      },
      { timeout: 4000 }
    );
  });

  it('restores Notion-synced chat sessions when opening a notion_only note', async () => {
    const note: Note = {
      ...createEmptyNote('personal'),
      id: 'note-remote-chat',
      title: '別端末のノート',
      storage_mode: 'notion_only',
      notion_sync: {
        page_id: 'page-remote-1',
        page_url: 'https://notion.so/page-remote-1',
        database_id: 'db-123',
        last_synced_at: '2026-01-01T00:00:00.000Z',
        status: 'synced',
        last_error: null,
      },
    };
    let currentSnap: AppDataSnapshot = {
      notes: [note],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings(),
      audit_logs: [],
      chat_history: [],
      popup_chat_sessions: [],
    };

    invokeMock.mockImplementation(async (cmd: string) => {
      switch (cmd) {
        case 'get_snapshot':
        case 'notion_pull_notes':
          return currentSnap;
        case 'get_secret_status_cmd':
          return readySecrets;
        case 'list_asr_models':
        case 'list_audio_devices':
        case 'list_integration_adapters':
          return [];
        case 'get_mcp_config_preview':
          return '';
        case 'fetch_notion_note_content':
          currentSnap = {
            ...currentSnap,
            popup_chat_sessions: [
              {
                id: 'remote-sess-1',
                scopeKey: 'note:note-remote-chat',
                title: 'Notionから復元した会話',
                updatedAt: '2026-01-01T02:00:00.000Z',
                messages: [
                  { role: 'user', text: '決定事項は？', createdAt: '2026-01-01T01:59:00.000Z' },
                  { role: 'assistant', text: '来週リリースです。', createdAt: '2026-01-01T02:00:00.000Z' },
                ],
              },
            ],
          };
          return { ...note, summary: 'リモート要約' };
        default:
          return null;
      }
    });

    render(<App />);
    await screen.findByText('別端末のノート');
    fireEvent.click(screen.getByRole('button', { name: 'ノート' }));

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('fetch_notion_note_content', {
        noteId: 'note-remote-chat',
      });
    });

    // チャット入力欄をクリックしてポップアップ＆履歴を開くと復元済みセッションが見える
    const chatInput = await screen.findByRole('textbox', { name: 'ノートについて何でも質問' });
    fireEvent.focus(chatInput);
    fireEvent.click(await screen.findByRole('button', { name: 'チャット履歴' }));

    expect(await screen.findByText('Notionから復元した会話')).toBeInTheDocument();
  });
});
