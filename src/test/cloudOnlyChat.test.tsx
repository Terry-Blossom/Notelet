import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, cleanup } from '@testing-library/react';
import { AppDataSnapshot, AppSettings, ChatAnswer, Note, PopupChatSession } from '../types';
import { createEmptyNote } from '../lib/format';

const { invokeMock, listenHandlers, registerCallback } = vi.hoisted(() => {
  let seq = 1;
  return {
    invokeMock: vi.fn(),
    listenHandlers: new Map<string, Array<(event: { payload: unknown }) => void>>(),
    registerCallback: vi.fn(() => seq++),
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

const cloudOnlySettings: AppSettings = {
  plan_tier: 'enterprise',
  active_asr_model_id: 'openai-whisper-1',
  active_asr_provider: 'cloud_openai',
  language: 'ja',
  ui_language: 'ja',
  allow_cloud_asr: true,
  llm_provider: 'openai',
  llm_model: 'gpt-4o-mini',
  llm_endpoint: 'http://localhost:11434',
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
};

function makeCloudNote(): Note {
  return {
    ...createEmptyNote('personal'),
    id: 'note-cloud-chat-1',
    title: 'クラウド会議ノート',
    summary: '## 概要\n来週水曜日にリリース判断を行う。',
    segments: [
      {
        id: 'seg-1',
        start_ms: 15000,
        end_ms: 22000,
        speaker: '話者1',
        text: '来週水曜日にリリース判断を行うことになりました。',
      },
    ],
    asr_model_id: 'openai-whisper-1',
    asr_provider_label: 'OpenAI Whisper API',
    notion_sync: {
      page_id: 'page-1',
      page_url: 'https://notion.so/page-1',
      database_id: 'db-123',
      last_synced_at: '2026-11-30T00:00:00.000Z',
      status: 'synced',
      last_error: null,
    },
  };
}

function setupCloudOnlyChatMocks(options: {
  chatHandler: (args: { noteIds: string[]; question: string; spaceId: string | null }) => Promise<ChatAnswer>;
  failSecondaryCommands?: boolean;
  initialPopupSessions?: PopupChatSession[];
}) {
  const note = makeCloudNote();
  let snapshot: AppDataSnapshot = {
    notes: [note],
    folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
    dictionary: [],
    recipes: [],
    settings: cloudOnlySettings,
    audit_logs: [],
    chat_history: [],
    popup_chat_sessions: options.initialPopupSessions ?? [],
  };

  invokeMock.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
    switch (cmd) {
      case 'get_snapshot':
      case 'notion_pull_notes':
        return snapshot;
      case 'get_secret_status_cmd':
        return {
          openai_api_key: true,
          deepgram_api_key: false,
          groq_api_key: false,
          stepfun_api_key: false,
          google_stt_api_key: false,
          llm_openai_api_key: true,
          llm_openai_compatible_api_key: false,
          llm_anthropic_api_key: false,
          llm_gemini_api_key: false,
          notion_access_token: true,
          slack_webhook_url: false,
          github_update_token: false,
        };
      case 'list_asr_models':
        if (options.failSecondaryCommands) throw new Error('local model dir unavailable');
        return [];
      case 'list_audio_devices':
        if (options.failSecondaryCommands) throw new Error('audio device enumeration failed');
        return [];
      case 'list_integration_adapters':
        return [];
      case 'get_mcp_config_preview':
        if (options.failSecondaryCommands) throw new Error('mcp preview unavailable');
        return '';
      case 'get_device_identity':
        return { device_id: 'dev-cloud-1', device_name: 'Cloud Device' };
      case 'save_popup_chat_sessions': {
        const sessions = (args?.sessions as PopupChatSession[]) || [];
        snapshot = { ...snapshot, popup_chat_sessions: sessions };
        return snapshot;
      }
      case 'chat_notes_cmd': {
        const noteIds = (args?.noteIds as string[]) ?? [];
        const question = String(args?.question ?? '');
        const spaceId = (args?.spaceId as string | null) ?? null;
        const ans = await options.chatHandler({ noteIds, question, spaceId });
        snapshot = {
          ...snapshot,
          chat_history: [
            {
              id: `hist-${Date.now()}`,
              timestamp: new Date().toISOString(),
              space_id: spaceId,
              question,
              answer: ans.answer,
              citations: ans.citations,
              actions: ans.actions,
              thinking: ans.thinking ?? null,
            },
            ...(snapshot.chat_history ?? []),
          ],
        };
        return ans;
      }
      default:
        return null;
    }
  });
}

describe('Cloud-only chat (#134)', () => {
  beforeEach(() => {
    invokeMock.mockReset();
    listenHandlers.clear();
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
    cleanup();
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__;
  });

  it('displays cloud LLM response in ChatView even when local audio/ASR/MCP commands fail', async () => {
    setupCloudOnlyChatMocks({
      failSecondaryCommands: true,
      chatHandler: async () => ({
        answer: 'リリース判断は来週水曜日に実施予定です [1]。',
        thinking: 'クラウド会議ノートを参照しました。',
        citations: [
          {
            note_id: 'note-cloud-chat-1',
            note_title: 'クラウド会議ノート',
            timestamp: '00:15',
            excerpt: '来週水曜日にリリース判断を行うことになりました。',
          },
        ],
      }),
    });

    render(<App />);
    fireEvent.click(await screen.findByRole('button', { name: 'チャット' }));

    const input = await screen.findByRole('textbox', { name: '全ノートへの質問' });
    fireEvent.change(input, { target: { value: 'リリース判断はいつですか？' } });
    fireEvent.click(screen.getByRole('button', { name: '質問を送信' }));

    expect(
      await screen.findByText(/リリース判断は来週水曜日に実施予定です/)
    ).toBeInTheDocument();
    expect(screen.getByText('クラウド会議ノートを参照しました。')).toBeInTheDocument();
    expect(screen.queryByText('思考中...')).not.toBeInTheDocument();
    expect(input).not.toBeDisabled();
  });

  it('displays failure reason with redacted secrets in ChatView and never stays stuck loading', async () => {
    setupCloudOnlyChatMocks({
      chatHandler: async () => {
        throw new Error(
          'OpenAI API エラー (401 Unauthorized): invalid Bearer sk-chatsecret1234567890'
        );
      },
    });

    render(<App />);
    fireEvent.click(await screen.findByRole('button', { name: 'チャット' }));

    const input = await screen.findByRole('textbox', { name: '全ノートへの質問' });
    fireEvent.change(input, { target: { value: '要点を教えて' } });
    fireEvent.click(screen.getByRole('button', { name: '質問を送信' }));

    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent('OpenAI API エラー (401 Unauthorized)');
    expect(alert.textContent).not.toContain('sk-chatsecret1234567890');
    expect(alert).toHaveTextContent('[REDACTED]');

    // ローディングのまま固まらず、入力欄が再入力可能になっていること
    expect(screen.queryByText('思考中...')).not.toBeInTheDocument();
    expect(input).not.toBeDisabled();
    expect((input as HTMLTextAreaElement).value).toBe('要点を教えて');
  });

  it('displays cloud LLM response in NoteChatPopup without dropping session on snapshot refresh', async () => {
    setupCloudOnlyChatMocks({
      failSecondaryCommands: true,
      initialPopupSessions: [
        {
          id: 'existing-sess-1',
          scopeKey: 'note:note-cloud-chat-1',
          title: '過去の質問',
          updatedAt: '2026-11-29T10:00:00.000Z',
          messages: [
            { role: 'user', text: '前回の確認', createdAt: '2026-11-29T10:00:00.000Z' },
            { role: 'assistant', text: '前回回答です。', createdAt: '2026-11-29T10:00:01.000Z' },
          ],
        },
      ],
      chatHandler: async () => ({
        answer: 'ポップアップからのクラウド回答です。',
        citations: [],
      }),
    });

    render(<App />);
    await screen.findByText('クラウド会議ノート');
    fireEvent.click(screen.getByRole('button', { name: 'ノート' }));

    const chatInput = await screen.findByRole('textbox', { name: 'ノートについて何でも質問' });
    fireEvent.change(chatInput, { target: { value: 'リリース日は？' } });
    fireEvent.keyDown(chatInput, { key: 'Enter' });

    expect(
      await screen.findByText('ポップアップからのクラウド回答です。')
    ).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.queryByText('思考中...')).not.toBeInTheDocument();
    });
  });

  it('shows failure reason in NoteChatPopup and clears loading state on cloud API error', async () => {
    setupCloudOnlyChatMocks({
      chatHandler: async () => {
        throw new Error('Gemini 通信エラー: operation timed out');
      },
    });

    render(<App />);
    await screen.findByText('クラウド会議ノート');
    fireEvent.click(screen.getByRole('button', { name: 'ノート' }));

    const chatInput = await screen.findByRole('textbox', { name: 'ノートについて何でも質問' });
    fireEvent.change(chatInput, { target: { value: '決定事項は？' } });
    fireEvent.keyDown(chatInput, { key: 'Enter' });

    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent('Gemini 通信エラー: operation timed out');
    expect(screen.queryByText('思考中...')).not.toBeInTheDocument();
  });

  it('surfaces an explicit error when cloud chat returns an empty answer', async () => {
    setupCloudOnlyChatMocks({
      chatHandler: async () => ({
        answer: '   ',
        citations: [],
      }),
    });

    render(<App />);
    fireEvent.click(await screen.findByRole('button', { name: 'チャット' }));

    const input = await screen.findByRole('textbox', { name: '全ノートへの質問' });
    fireEvent.change(input, { target: { value: '空応答のテスト' } });
    fireEvent.click(screen.getByRole('button', { name: '質問を送信' }));

    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent('AIから空の応答が返されました');
    expect(screen.queryByText('思考中...')).not.toBeInTheDocument();
  });
});
