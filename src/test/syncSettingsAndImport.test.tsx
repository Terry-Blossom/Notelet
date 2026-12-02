import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, cleanup } from '@testing-library/react';
import { AppDataSnapshot, AppSettings, ProviderInfo, SyncConfig } from '../types';
import { setLocale } from '../i18n';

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

import { SettingsView } from '../components/SettingsView';
import { SyncSettingsPanel } from '../components/settings/SyncSettingsPanel';
import { NotionImportPanel } from '../components/settings/NotionImportPanel';

const baseSettings: AppSettings = {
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
};

const d1Provider: ProviderInfo = {
  id: 'd1',
  name: 'Cloudflare D1',
  fields: [
    { key: 'account_id', label_key: 'sync.d1.accountId', kind: 'text', required: true },
    { key: 'database_id', label_key: 'sync.d1.databaseId', kind: 'text', required: true },
    { key: 'api_token', label_key: 'sync.d1.apiToken', kind: 'secret', required: true },
  ],
};

describe('#137: SyncSettingsPanel & NotionImportPanel', () => {
  beforeEach(() => {
    setLocale('ja');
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
    setLocale('ja');
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__;
  });

  it('auto-renders provider fields, preserves saved secrets when left empty, and controls cloud-only toggle', async () => {
    let config: SyncConfig = {
      provider: 'd1',
      values: { account_id: 'acc-123', database_id: 'db-456' },
      secrets_set: { api_token: true },
      cloud_only_mode: false,
      last_sync_at: '2026-11-30T08:00:00.000Z',
      last_error: null,
    };

    const setConfigCalls: unknown[] = [];
    const onSyncSnapshot = vi.fn();
    const onConfigSaved = vi.fn();

    const syncSnapshot: AppDataSnapshot = {
      notes: [],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: { ...baseSettings, sync_provider: 'd1', cloud_only_mode: true },
      audit_logs: [],
      chat_history: [],
    };

    invokeMock.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      switch (cmd) {
        case 'sync_list_providers':
          return [d1Provider];
        case 'sync_get_config':
          return config;
        case 'sync_set_config': {
          setConfigCalls.push(args);
          const nextSecrets = (args?.secrets as Record<string, string>) ?? {};
          config = {
            ...config,
            provider: String(args?.provider ?? 'none'),
            values: (args?.values as Record<string, string>) ?? {},
            secrets_set: {
              api_token: config.secrets_set.api_token || Boolean(nextSecrets.api_token),
            },
            cloud_only_mode: Boolean(args?.cloudOnlyMode),
          };
          return null;
        }
        case 'sync_test_connection':
          return null;
        case 'sync_now':
          config = { ...config, last_sync_at: '2026-11-30T09:00:00.000Z', last_error: null };
          return syncSnapshot;
        default:
          return null;
      }
    });

    render(
      <SyncSettingsPanel
        settings={baseSettings}
        onSyncSnapshot={onSyncSnapshot}
        onConfigSaved={onConfigSaved}
      />
    );

    // Provider fields auto-rendered from sync_list_providers
    const accountInput = (await screen.findByLabelText(/アカウント ID/)) as HTMLInputElement;
    const dbInput = screen.getByLabelText(/データベース ID/) as HTMLInputElement;
    const tokenInput = screen.getByLabelText(/API トークン/) as HTMLInputElement;

    expect(accountInput.type).toBe('text');
    expect(accountInput.value).toBe('acc-123');
    expect(dbInput.value).toBe('db-456');
    expect(tokenInput.type).toBe('password');
    expect(tokenInput.value).toBe('');
    expect(screen.getByText('設定済み')).toBeInTheDocument();

    // Cloud-only mode toggle is enabled when provider is d1
    const cloudOnlyCheckbox = screen.getByLabelText(/クラウドのみモード/) as HTMLInputElement;
    expect(cloudOnlyCheckbox).not.toBeDisabled();
    fireEvent.click(cloudOnlyCheckbox);
    expect(cloudOnlyCheckbox.checked).toBe(true);

    // Edit database_id only, leave api_token blank -> sends empty string to preserve saved secret
    fireEvent.change(dbInput, { target: { value: 'db-789' } });
    fireEvent.click(screen.getByRole('button', { name: '保存' }));

    await waitFor(() => {
      expect(setConfigCalls).toHaveLength(1);
    });
    expect(setConfigCalls[0]).toEqual({
      provider: 'd1',
      values: { account_id: 'acc-123', database_id: 'db-789' },
      secrets: { api_token: '' },
      cloudOnlyMode: true,
    });
    expect(onConfigSaved).toHaveBeenCalled();

    // Test connection
    fireEvent.click(screen.getByRole('button', { name: '接続テスト' }));
    expect(await screen.findByText('接続に成功しました')).toBeInTheDocument();

    // Sync now
    fireEvent.click(screen.getByRole('button', { name: '今すぐ同期' }));
    expect(await screen.findByText('同期が完了しました')).toBeInTheDocument();
    expect(onSyncSnapshot).toHaveBeenCalledWith(syncSnapshot);

    // Switching provider to 'none' disables cloud-only mode toggle & test/sync buttons
    const providerSelect = screen.getByLabelText('同期プロバイダ') as HTMLSelectElement;
    fireEvent.change(providerSelect, { target: { value: 'none' } });
    expect(screen.getByLabelText(/クラウドのみモード/)).toBeDisabled();
    expect(screen.getByRole('button', { name: '接続テスト' })).toBeDisabled();
    expect(screen.getByRole('button', { name: '今すぐ同期' })).toBeDisabled();
  });

  it('displays sanitized connection errors and last_error status', async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      switch (cmd) {
        case 'sync_list_providers':
          return [d1Provider];
        case 'sync_get_config':
          return {
            provider: 'd1',
            values: { account_id: 'acc-1', database_id: 'db-1' },
            secrets_set: { api_token: true },
            cloud_only_mode: false,
            last_sync_at: null,
            last_error: 'D1 HTTP 401 Bearer secret-token-abc',
          } satisfies SyncConfig;
        case 'sync_test_connection':
          throw new Error('Unauthorized Bearer sk-leakedsecret123456');
        default:
          return null;
      }
    });

    render(<SyncSettingsPanel settings={baseSettings} />);

    const initialAlert = await screen.findByRole('alert');
    expect(initialAlert.textContent).toContain('D1 HTTP 401');
    expect(initialAlert.textContent).not.toContain('secret-token-abc');

    fireEvent.click(screen.getByRole('button', { name: '接続テスト' }));
    await waitFor(() => {
      const alerts = screen.getAllByRole('alert');
      expect(alerts.some((el) => el.textContent?.includes('Unauthorized'))).toBe(true);
      for (const el of alerts) {
        expect(el.textContent).not.toContain('sk-leakedsecret123456');
      }
    });
  });

  it('runs read-only Notion import flow (token -> search -> select -> import -> counts)', async () => {
    const onAfterImport = vi.fn();

    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === 'notion_import_search') {
        return [
          { id: 'db-1', title: '議事録DB', kind: 'database' },
          { id: 'pg-2', title: 'プロジェクトメモ', kind: 'page' },
        ];
      }
      if (cmd === 'notion_import_run') {
        return {
          imported: 5,
          updated: 0,
          skipped: 2,
          failed: 1,
          errors: ['page-x: unsupported block'],
        };
      }
      return null;
    });

    render(<NotionImportPanel onAfterImport={onAfterImport} />);

    // Read-only notice must be explicitly shown
    expect(screen.getByText(/Notion には書き込みません/)).toBeInTheDocument();

    const tokenInput = screen.getByLabelText('Notion トークン') as HTMLInputElement;
    expect(tokenInput.type).toBe('password');
    fireEvent.change(tokenInput, { target: { value: 'ntn_readonly_token' } });

    const queryInput = screen.getByLabelText('Notion 検索キーワード');
    fireEvent.change(queryInput, { target: { value: '議事録' } });

    fireEvent.click(screen.getByRole('button', { name: '検索' }));

    const targetOption = await screen.findByRole('option', { name: /議事録DB（データベース）/ });
    expect(invokeMock).toHaveBeenCalledWith('notion_import_search', {
      token: 'ntn_readonly_token',
      query: '議事録',
    });

    // Import button is disabled until a target is selected
    const importBtn = screen.getByRole('button', { name: '取り込みを実行' });
    expect(importBtn).toBeDisabled();

    fireEvent.click(targetOption);
    expect(importBtn).not.toBeDisabled();

    fireEvent.click(importBtn);

    expect(
      await screen.findByText('取り込み完了: 新規 5 件 / 更新 0 件 / スキップ 2 件 / 失敗 1 件')
    ).toBeInTheDocument();
    expect(screen.getByText('page-x: unsupported block')).toBeInTheDocument();
    expect(invokeMock).toHaveBeenCalledWith('notion_import_run', {
      token: 'ntn_readonly_token',
      targetId: 'db-1',
      targetKind: 'database',
    });
    expect(onAfterImport).toHaveBeenCalledTimes(1);
  });

  it('exposes Sync and Notion import inside SettingsView and removes Notion viewer from Storage tab', async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      switch (cmd) {
        case 'list_audio_devices':
          return [];
        case 'get_storage_stats_cmd':
          return { audio_bytes: 0, audio_count: 0, models_bytes: 0, data_dir: '/tmp' };
        case 'get_api_usage_totals_cmd':
          return {
            asr_requests: 0,
            llm_requests: 0,
            asr_estimated_usd: 0,
            llm_estimated_usd: 0,
            daily: [],
          };
        case 'sync_list_providers':
          return [d1Provider];
        case 'sync_get_config':
          return {
            provider: 'none',
            values: {},
            secrets_set: {},
            cloud_only_mode: false,
            last_sync_at: null,
            last_error: null,
          } satisfies SyncConfig;
        default:
          return null;
      }
    });

    render(
      <SettingsView
        settings={baseSettings}
        models={[]}
        secretStatus={null}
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

    // Sync tab
    fireEvent.click(screen.getByRole('button', { name: '同期' }));
    expect(await screen.findByLabelText('同期プロバイダ')).toBeInTheDocument();

    // Storage tab must no longer mention Notion online viewer
    fireEvent.click(screen.getByRole('button', { name: 'ストレージ' }));
    expect(await screen.findByText('ストレージ管理')).toBeInTheDocument();
    expect(screen.queryByText(/Notion/)).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'インポート' }));
    expect(await screen.findByText('データインポート')).toBeInTheDocument();
    expect(screen.queryByText('Notion から取り込む')).not.toBeInTheDocument();
  });
});
