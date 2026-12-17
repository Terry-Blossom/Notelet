import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, cleanup, act, within } from '@testing-library/react';
import {
  AppDataSnapshot,
  AppSettings,
  ProviderInfo,
  SecretStatus,
  SyncConfig,
  SyncConflictRecord,
  SyncDiagnostics,
  SyncHandshakeInfo,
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
import { SyncBadge } from '../components/SyncBadge';
import { ConflictResolutionModal } from '../components/ConflictResolutionModal';
import { SyncSettingsPanel } from '../components/settings/SyncSettingsPanel';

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
  sync_provider: 'tailscale',
  sync_values: { server_url: 'https://notelet.example.com' },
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
  sync_configured: true,
  slack_webhook_url: false,
  ...overrides,
});

const sampleConflict: SyncConflictRecord = {
  id: 'conflict-1',
  entity_type: 'note',
  entity_id: 'note-1',
  reason: 'version_mismatch',
  server_version: 5,
  local_updated_at: '2026-12-17T01:30:00.000Z',
  remote_updated_at: '2026-12-17T01:28:00.000Z',
  created_at: '2026-12-17T01:31:00.000Z',
  local_payload: {
    title: 'ローカル版の会議タイトル',
    updated_at: '2026-12-17T01:30:00.000Z',
    summary: 'ローカル要約内容',
    manual_notes: '<p>ローカル手書きメモ</p>',
    segments: [
      { id: 's1', start_ms: 0, end_ms: 1000, speaker: 'A', text: '発話1' },
      { id: 's2', start_ms: 1000, end_ms: 2000, speaker: 'B', text: '発話2' },
    ],
    tags: ['設計', 'ローカル'],
  },
  remote_payload: {
    title: 'サーバー版の会議タイトル',
    updated_at: '2026-12-17T01:28:00.000Z',
    summary: 'サーバー要約内容',
    manual_notes: '<p>サーバー手書きメモ</p>',
    segments: [{ id: 's1', start_ms: 0, end_ms: 1000, speaker: 'A', text: '発話1' }],
    tags: ['設計'],
  },
};

const tailscaleProvider: ProviderInfo = {
  id: 'tailscale',
  name: 'Notelet-Server (Tailscale)',
  fields: [
    { key: 'server_url', label_key: 'sync.tailscale.server_url', kind: 'text', required: true },
    { key: 'auth_token', label_key: 'sync.tailscale.auth_token', kind: 'secret', required: false },
  ],
};

describe('Sync v2 frontend (#165, #166)', () => {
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
    vi.useRealTimers();
    cleanup();
    setLocale('ja');
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__;
  });

  it('SyncBadge renders conflict state in warning style and invokes onClick', () => {
    const onClick = vi.fn();
    const { rerender } = render(
      <SyncBadge
        sync={{ status: 'conflict', last_synced_at: null, error: 'version_mismatch' }}
        onClick={onClick}
      />
    );

    const btn = screen.getByRole('button', { name: '競合' });
    expect(btn).toBeInTheDocument();
    expect(btn).toHaveAttribute('title', '同期競合: version_mismatch');
    fireEvent.click(btn);
    expect(onClick).toHaveBeenCalledTimes(1);

    setLocale('en');
    rerender(
      <SyncBadge sync={{ status: 'conflict', last_synced_at: null, error: null }} />
    );
    expect(screen.getByLabelText('Conflict')).toBeInTheDocument();
  });

  it('ConflictResolutionModal renders local vs remote diff and triggers resolution strategies', async () => {
    const onResolve = vi.fn(async () => {});
    const onClose = vi.fn();

    render(
      <ConflictResolutionModal
        open={true}
        conflicts={[sampleConflict]}
        onClose={onClose}
        onResolve={onResolve}
      />
    );

    expect(screen.getByRole('dialog')).toBeInTheDocument();
    expect(screen.getByText('同期競合の解決')).toBeInTheDocument();
    expect(screen.getByText('バージョン不一致')).toBeInTheDocument();

    const localCard = screen.getByRole('region', { name: 'ローカル版' });
    const remoteCard = screen.getByRole('region', { name: 'サーバー版' });

    expect(within(localCard).getByText('ローカル版の会議タイトル')).toBeInTheDocument();
    expect(within(localCard).getByText('ローカル要約内容')).toBeInTheDocument();
    expect(within(localCard).getByText('ローカル手書きメモ')).toBeInTheDocument();
    expect(within(localCard).getByText('2')).toBeInTheDocument();
    expect(within(localCard).getByText('ローカル')).toBeInTheDocument();

    expect(within(remoteCard).getByText('サーバー版の会議タイトル')).toBeInTheDocument();
    expect(within(remoteCard).getByText('サーバー要約内容')).toBeInTheDocument();
    expect(within(remoteCard).getByText('サーバー手書きメモ')).toBeInTheDocument();
    expect(within(remoteCard).getByText('1')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'ローカルを採用' }));
    await waitFor(() => {
      expect(onResolve).toHaveBeenCalledWith('conflict-1', 'keep_local');
    });

    fireEvent.click(screen.getByRole('button', { name: 'サーバーを採用' }));
    await waitFor(() => {
      expect(onResolve).toHaveBeenCalledWith('conflict-1', 'use_remote');
    });

    fireEvent.click(screen.getByRole('button', { name: '両方残す（コピー作成）' }));
    await waitFor(() => {
      expect(onResolve).toHaveBeenCalledWith('conflict-1', 'keep_both');
    });

    fireEvent.keyDown(window, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('ConflictResolutionModal parses JSON string payloads emitted by Rust backend', () => {
    const jsonStringConflict: SyncConflictRecord = {
      ...sampleConflict,
      id: 'conflict-json-str',
      local_payload: JSON.stringify(sampleConflict.local_payload),
      remote_payload: JSON.stringify(sampleConflict.remote_payload),
    };
    render(
      <ConflictResolutionModal
        open={true}
        conflicts={[jsonStringConflict]}
        onClose={vi.fn()}
        onResolve={vi.fn()}
      />
    );
    expect(screen.getByText('ローカル版の会議タイトル')).toBeInTheDocument();
    expect(screen.getByText('サーバー版の会議タイトル')).toBeInTheDocument();
    expect(screen.getByText('ローカル手書きメモ')).toBeInTheDocument();
  });

  it('SyncSettingsPanel shows generalized label, handshake metadata, diagnostics, and recovery actions', async () => {
    const writeTextMock = vi.fn(async () => {});
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: writeTextMock },
    });

    const handshake: SyncHandshakeInfo = {
      protocol_version: 2,
      server_version: '0.4.0',
      server_time: '2026-12-17T01:30:00.000Z',
      latest_seq: 225,
      auth_required: true,
      features: ['sync_v2', 'sse'],
      entity_counts: { note: 65, chat: 41 },
      v2_supported: true,
    };

    const diagnostics: SyncDiagnostics = {
      sse_state: 'connected',
      server_version: '0.4.0',
      protocol_version: 2,
      v2_supported: true,
      outbox_pending_count: 3,
      outbox_retry_count: 1,
      conflict_count: 2,
      last_sync_at: '2026-12-17T01:25:00.000Z',
      last_error_redacted: 'HTTP 502 Bearer [REDACTED]',
      last_server_seq: 225,
    };

    const config: SyncConfig = {
      provider: 'tailscale',
      values: { server_url: 'https://notelet.example.com' },
      secrets_set: { auth_token: true },
      cloud_only_mode: false,
      last_sync_at: '2026-12-17T01:25:00.000Z',
      last_error: null,
    };

    const emptySnap: AppDataSnapshot = {
      notes: [],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings(),
      audit_logs: [],
      chat_history: [],
    };

    invokeMock.mockImplementation(async (cmd: string) => {
      switch (cmd) {
        case 'sync_list_providers':
          return [tailscaleProvider];
        case 'sync_get_config':
          return config;
        case 'get_sync_diagnostics':
          return diagnostics;
        case 'test_sync_connection_detail':
          return handshake;
        case 'force_full_resync':
        case 'retry_failed_sync':
          return emptySnap;
        default:
          return null;
      }
    });

    const onOpenConflicts = vi.fn();
    render(
      <SyncSettingsPanel
        settings={makeSettings()}
        onOpenConflicts={onOpenConflicts}
      />
    );

    const providerSelect = (await screen.findByLabelText('同期プロバイダ')) as HTMLSelectElement;
    await waitFor(() => {
      expect(screen.getByRole('option', { name: 'セルフホストサーバー (Notelet-Server)' })).toBeInTheDocument();
    });
    expect(providerSelect.value).toBe('tailscale');
    expect(screen.queryByRole('option', { name: 'Notelet-Server (Tailscale)' })).not.toBeInTheDocument();
    expect(screen.getByText(/Tailscale・LAN・Caddy・Nginx・Cloudflare Tunnel/)).toBeInTheDocument();

    // Diagnostics card
    expect(screen.getByText('リアルタイム接続中')).toBeInTheDocument();
    expect(screen.getByText('v0.4.0')).toBeInTheDocument();
    expect(screen.getByText('225')).toBeInTheDocument();
    expect(screen.getByText('3')).toBeInTheDocument();
    expect(screen.getByText('1')).toBeInTheDocument();

    const conflictBtn = screen.getByRole('button', { name: /2 件の競合を解決/ });
    fireEvent.click(conflictBtn);
    expect(onOpenConflicts).toHaveBeenCalledTimes(1);

    // Handshake connection test
    fireEvent.click(screen.getByRole('button', { name: '接続テスト' }));
    expect(await screen.findByText('接続に成功しました')).toBeInTheDocument();
    expect(screen.getByText('v2')).toBeInTheDocument();
    expect(screen.getByText('認証あり')).toBeInTheDocument();
    expect(screen.getByText('65 件')).toBeInTheDocument();

    // Force full resync
    fireEvent.click(screen.getByRole('button', { name: '強制フル再同期' }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('force_full_resync');
    });

    // Retry failed
    fireEvent.click(screen.getByRole('button', { name: '失敗を再試行' }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('retry_failed_sync');
    });

    // Copy redacted error log
    fireEvent.click(screen.getByRole('button', { name: 'エラーログをコピー' }));
    await waitFor(() => {
      expect(writeTextMock).toHaveBeenCalledTimes(1);
    });
    const copied = (writeTextMock.mock.calls[0] as unknown[])[0] as string;
    expect(copied).toContain('sse_state: connected');
    expect(copied).toContain('server_version: 0.4.0');
    expect(copied).toContain('last_server_seq: 225');
    expect(copied).toContain('HTTP 502 Bearer [REDACTED]');
  });

  it('MainApp pauses periodic polling when SSE is connected and resumes 15s polling when offline/unsupported', async () => {
    vi.useFakeTimers();

    const snap: AppDataSnapshot = {
      notes: [],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings({ sync_provider: 'tailscale' }),
      audit_logs: [],
      chat_history: [],
    };
    let syncNowCount = 0;

    invokeMock.mockImplementation(async (cmd: string) => {
      switch (cmd) {
        case 'get_snapshot':
          return snap;
        case 'get_secret_status_cmd':
          return makeSecrets();
        case 'list_asr_models':
        case 'list_audio_devices':
        case 'list_integration_adapters':
        case 'list_sync_conflicts':
          return [];
        case 'get_mcp_config_preview':
          return '';
        case 'sync_now':
          syncNowCount += 1;
          return snap;
        case 'restart_sync_sse':
          return null;
        default:
          return null;
      }
    });

    render(<App />);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    // Emit SSE connected -> no periodic sync_now polling
    await act(async () => {
      for (const h of listenHandlers.get('sync-sse-status') ?? []) {
        h({ payload: { state: 'connected', server_version: '0.4.0', latest_seq: 100 } });
      }
      await Promise.resolve();
    });

    await act(async () => {
      vi.advanceTimersByTime(30000);
      await Promise.resolve();
    });
    expect(syncNowCount).toBe(0);

    // Emit SSE offline -> fallback 15s polling activates
    await act(async () => {
      for (const h of listenHandlers.get('sync-sse-status') ?? []) {
        h({ payload: { state: 'offline', error: 'network down' } });
      }
      await Promise.resolve();
    });

    await act(async () => {
      vi.advanceTimersByTime(3000);
      await Promise.resolve();
    });
    expect(syncNowCount).toBe(0);

    await act(async () => {
      vi.advanceTimersByTime(12000);
      await Promise.resolve();
    });
    expect(syncNowCount).toBe(1);

    // Emit SSE unsupported -> remains on 15s fallback polling
    await act(async () => {
      for (const h of listenHandlers.get('sync-sse-status') ?? []) {
        h({ payload: { state: 'unsupported' } });
      }
      await Promise.resolve();
    });

    await act(async () => {
      vi.advanceTimersByTime(15000);
      await Promise.resolve();
    });
    expect(syncNowCount).toBe(2);

    // Foreground focus restarts SSE and triggers immediate sync
    await act(async () => {
      window.dispatchEvent(new Event('focus'));
      await Promise.resolve();
    });
    expect(invokeMock).toHaveBeenCalledWith('restart_sync_sse');
    expect(syncNowCount).toBe(3);
  });

  it('MainApp updates presence on presence-updated and opens ConflictResolutionModal from topbar badge', async () => {
    const conflictNote = {
      ...createEmptyNote('personal'),
      id: 'note-1',
      title: 'ローカル版の会議タイトル',
      sync: { status: 'conflict' as const, last_synced_at: null, error: 'version_mismatch' },
    };
    const resolvedNote = {
      ...conflictNote,
      sync: { status: 'synced' as const, last_synced_at: '2026-12-17T01:40:00.000Z', error: null },
    };
    let currentConflicts: SyncConflictRecord[] = [sampleConflict];
    const snap: AppDataSnapshot = {
      notes: [conflictNote],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: makeSettings({ sync_provider: 'tailscale' }),
      audit_logs: [],
      chat_history: [],
    };

    invokeMock.mockImplementation(async (cmd: string) => {
      switch (cmd) {
        case 'get_snapshot':
          return snap;
        case 'get_device_identity':
          return { device_id: 'device-local', device_name: 'Local PC' };
        case 'get_secret_status_cmd':
          return makeSecrets();
        case 'list_asr_models':
        case 'list_audio_devices':
        case 'list_integration_adapters':
          return [];
        case 'get_mcp_config_preview':
          return '';
        case 'list_sync_conflicts':
          return currentConflicts;
        case 'resolve_sync_conflict':
          currentConflicts = [];
          return { ...snap, notes: [resolvedNote] };
        default:
          return null;
      }
    });

    render(<App />);

    const conflictBadge = await screen.findByRole('button', { name: '競合' });
    fireEvent.click(conflictBadge);

    expect(await screen.findByRole('dialog')).toBeInTheDocument();
    expect(screen.getByText('サーバー版の会議タイトル')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'サーバーを採用' }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('resolve_sync_conflict', {
        conflictId: 'conflict-1',
        strategy: 'use_remote',
      });
    });

    // Verify presence-updated upsert/delete updates remote recording chip without crashing
    await act(async () => {
      for (const h of listenHandlers.get('presence-updated') ?? []) {
        h({
          payload: {
            action: 'upsert',
            note_id: 'note-1',
            device_id: 'device-remote',
            device_name: 'Office PC',
            heartbeat_at: new Date().toISOString(),
          },
        });
      }
    });
    expect(await screen.findByText('他のデバイスで録音中（Office PC）')).toBeInTheDocument();

    await act(async () => {
      for (const h of listenHandlers.get('presence-updated') ?? []) {
        h({
          payload: {
            action: 'delete',
            note_id: 'note-1',
            device_id: 'device-remote',
          },
        });
      }
    });
    await waitFor(() => {
      expect(screen.queryByText('他のデバイスで録音中（Office PC）')).not.toBeInTheDocument();
    });
  });
});
