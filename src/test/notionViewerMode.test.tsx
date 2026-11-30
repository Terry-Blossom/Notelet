import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, cleanup } from '@testing-library/react';
import { AppDataSnapshot, AppSettings, Note, SecretStatus } from '../types';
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

import { App } from '../App';
import { NoteEditorView } from '../components/NoteEditorView';
import { SettingsView } from '../components/SettingsView';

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
  notion_target_id: '',
  notion_target_type: 'database',
  notion_target_name: '',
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

const emptySecretStatus = (overrides: Partial<SecretStatus> = {}): SecretStatus => ({
  openai_api_key: false,
  deepgram_api_key: false,
  groq_api_key: false,
  llm_openai_api_key: false,
  llm_openai_compatible_api_key: false,
  llm_anthropic_api_key: false,
  llm_gemini_api_key: false,
  notion_access_token: false,
  slack_webhook_url: false,
  ...overrides,
});

describe('#104: Notion online viewer mode always-on & setup gate', () => {
  beforeEach(() => {
    invokeMock.mockReset();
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
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__;
  });

  it('blocks app usage when Notion sync is not configured and unlocks after setup without deleting local notes', async () => {
    const existingLocalNote: Note = {
      ...createEmptyNote('personal'),
      id: 'local-note-1',
      title: '既存のローカルノート',
      summary: '削除されないローカル要約',
      storage_mode: 'local',
    };
    let currentSnapshot: AppDataSnapshot = {
      notes: [existingLocalNote],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings({ notion_target_id: '', notion_target_name: '' }),
      audit_logs: [],
      chat_history: [],
    };
    let currentSecrets = emptySecretStatus({ notion_access_token: false });

    invokeMock.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      switch (cmd) {
        case 'get_snapshot':
        case 'notion_pull_notes':
          return currentSnapshot;
        case 'get_secret_status_cmd':
          return currentSecrets;
        case 'list_asr_models':
        case 'list_audio_devices':
        case 'list_integration_adapters':
          return [];
        case 'get_mcp_config_preview':
          return '';
        case 'set_secret_cmd':
          if (args?.key === 'notion_access_token' && typeof args?.value === 'string' && args.value.trim()) {
            currentSecrets = { ...currentSecrets, notion_access_token: true };
          }
          return null;
        case 'notion_search_targets':
          return [
            { id: 'db-notion-1', title: '議事録DB', object_type: 'database', url: 'https://notion.so/db-1' },
          ];
        case 'save_settings':
          currentSnapshot = {
            ...currentSnapshot,
            settings: { ...(args?.settings as AppSettings), notion_viewer_mode: true },
          };
          return currentSnapshot;
        default:
          return null;
      }
    });

    render(<App />);

    // 未設定時はブロック画面が表示され、通常ナビゲーションは使えない
    expect(await screen.findByTestId('notion-setup-gate')).toBeInTheDocument();
    expect(screen.getByText('Notion 連携の設定が必要です')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'ホーム' })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: '録音' })).not.toBeInTheDocument();

    // 1. ブロック画面からトークンを保存（同期先はまだ未設定なのでブロック継続）
    const tokenInput = screen.getByLabelText('Notion Integration Token');
    fireEvent.change(tokenInput, { target: { value: 'secret_test_token' } });
    fireEvent.click(screen.getByRole('button', { name: '保存' }));

    expect(await screen.findByText('1. トークン登録済み')).toBeInTheDocument();
    expect(screen.getByTestId('notion-setup-gate')).toBeInTheDocument();

    // 2. 同期先を検索して選択すると通常画面へ遷移する
    fireEvent.click(screen.getByRole('button', { name: '同期先を検索' }));
    const targetBtn = await screen.findByText('議事録DB（database）');
    fireEvent.click(targetBtn);

    await waitFor(() => {
      expect(screen.queryByTestId('notion-setup-gate')).not.toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: 'ホーム' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: '録音' })).toBeInTheDocument();
    // 既存のローカルノートは削除されていない
    expect(screen.getByText('既存のローカルノート')).toBeInTheDocument();
    expect(invokeMock).not.toHaveBeenCalledWith('purge_synced_local_notes', expect.anything());
  });

  it('opens the normal app immediately when Notion sync is already configured', async () => {
    const snapshot: AppDataSnapshot = {
      notes: [],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings({ notion_target_id: 'db-ready', notion_target_name: '議事録DB' }),
      audit_logs: [],
      chat_history: [],
    };
    invokeMock.mockImplementation(async (cmd: string) => {
      switch (cmd) {
        case 'get_snapshot':
        case 'notion_pull_notes':
          return snapshot;
        case 'get_secret_status_cmd':
          return emptySecretStatus({ notion_access_token: true });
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
    expect(screen.queryByTestId('notion-setup-gate')).not.toBeInTheDocument();
  });

  it('removes online viewer banner, reload button, and local-save toggle buttons from NoteEditorView', async () => {
    const note: Note = {
      ...createEmptyNote('personal'),
      id: 'note-online-1',
      title: 'オンラインノート',
      storage_mode: 'notion_only',
      notion_sync: {
        page_id: 'page-1',
        page_url: 'https://notion.so/page-1',
        database_id: 'db-ready',
        last_synced_at: '2026-01-01T00:00:00.000Z',
        status: 'synced',
        last_error: null,
      },
    };
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === 'fetch_notion_note_content') return { ...note, summary: 'Notion上の要約' };
      return null;
    });

    render(
      <NoteEditorView
        note={note}
        allNotes={[note]}
        folders={[{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }]}
        settings={makeSettings({ notion_target_id: 'db-ready', notion_target_name: '議事録DB' })}
        recipes={[]}
        secretStatus={emptySecretStatus({ notion_access_token: true })}
        transcribing={false}
        transcribeError={null}
        onUpdateNote={vi.fn()}
        onCopyText={vi.fn()}
        onPastePrepare={vi.fn()}
        onSaveToNotion={vi.fn()}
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
      expect(invokeMock).toHaveBeenCalledWith('fetch_notion_note_content', { noteId: 'note-online-1' });
    });

    expect(screen.queryByText('オンライン閲覧中（Notionのみ）')).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: '最新を読み込む' })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'ローカルに保存' })).not.toBeInTheDocument();

    // 共有メニュー内にもローカル保存切替ボタンが無いこと
    fireEvent.click(screen.getByRole('button', { name: '共有' }));
    expect(screen.queryByText('ローカルにダウンロード')).not.toBeInTheDocument();
    expect(screen.queryByText('Notionのみにする（ローカル削除）')).not.toBeInTheDocument();
    expect(screen.queryByText('ローカルに保存')).not.toBeInTheDocument();
  });

  it('removes the Notion online viewer on/off toggle in SettingsView', async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === 'list_audio_devices') return [];
      if (cmd === 'get_storage_stats_cmd') {
        return { audio_bytes: 0, audio_count: 0, models_bytes: 0, data_dir: '/tmp' };
      }
      return null;
    });

    render(
      <SettingsView
        settings={makeSettings({ notion_target_id: 'db-ready', notion_target_name: '議事録DB' })}
        models={[]}
        secretStatus={emptySecretStatus({ notion_access_token: true })}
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

    fireEvent.click(screen.getByRole('button', { name: 'ストレージ' }));
    expect(await screen.findByText('Notion オンラインビュワーモード')).toBeInTheDocument();
    expect(screen.getByText('常時有効')).toBeInTheDocument();
    expect(
      screen.queryByLabelText('Notion 同期後にローカルの本文・音声を自動削除する')
    ).not.toBeInTheDocument();
  });
});
