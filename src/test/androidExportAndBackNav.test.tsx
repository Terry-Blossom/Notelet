import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { cleanup, render, screen, fireEvent, waitFor, act } from '@testing-library/react';
import { App } from '../App';
import { exportBinaryFile, exportTextFile, formatExportSavedMessage } from '../lib/exportFile';
import { getBackStackDepth, resetBackNavigationForTest } from '../lib/backNavigation';
import { MOBILE_LAYOUT_QUERY } from '../lib/platform';
import { setLocale } from '../i18n';
import { DEFAULT_SUMMARY_PRESETS } from '../types';

const invokeMock = vi.fn();

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async () => () => {}),
  emit: vi.fn(async () => {}),
}));

const setMobileViewport = (mobile: boolean) => {
  Object.defineProperty(window, 'matchMedia', {
    writable: true,
    configurable: true,
    value: (query: string) => ({
      matches: mobile && query === MOBILE_LAYOUT_QUERY,
      media: query,
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }),
  });
};

const setTauriRuntime = (enabled: boolean) => {
  if (enabled) {
    Object.defineProperty(window, '__TAURI_INTERNALS__', {
      value: {
        invoke: invokeMock,
        transformCallback: vi.fn(() => 0),
        unregisterCallback: vi.fn(),
      },
      configurable: true,
      writable: true,
    });
    Object.defineProperty(window, '__TAURI_EVENT_PLUGIN_INTERNALS__', {
      value: { unregisterListener: vi.fn() },
      configurable: true,
      writable: true,
    });
  } else {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__;
  }
};

const dispatchBack = () => {
  act(() => {
    window.dispatchEvent(new PopStateEvent('popstate', { state: null }));
  });
};

const originalCreateObjectURL = URL.createObjectURL;
const originalRevokeObjectURL = URL.revokeObjectURL;

beforeEach(() => {
  invokeMock.mockReset();
  resetBackNavigationForTest();
  setTauriRuntime(false);
  setMobileViewport(false);
  setLocale('ja');
});

afterEach(() => {
  // アンマウント時の Tauri イベント解除が internals 削除後にならないよう先に cleanup する。
  cleanup();
  setTauriRuntime(false);
  setMobileViewport(false);
  setLocale('ja');
  resetBackNavigationForTest();
  Object.defineProperty(URL, 'createObjectURL', {
    value: originalCreateObjectURL,
    configurable: true,
    writable: true,
  });
  Object.defineProperty(URL, 'revokeObjectURL', {
    value: originalRevokeObjectURL,
    configurable: true,
    writable: true,
  });
  vi.restoreAllMocks();
});

describe('#125: native export command & browser fallback', () => {
  it('saves via Rust command save_export_file in Tauri runtime without blob <a download>', async () => {
    setTauriRuntime(true);
    invokeMock.mockResolvedValue({
      path: '/data/data/app.notelet.desktop/files/Notelet/exports/notelet-export.json',
      shared: true,
      display_location: 'Download/Notelet/notelet-export.json',
    });
    const createObjectUrlMock = vi.fn(() => 'blob:mock');
    Object.defineProperty(URL, 'createObjectURL', {
      value: createObjectUrlMock,
      configurable: true,
      writable: true,
    });

    const outcome = await exportTextFile(
      'notelet-export.json',
      '{"notes":[]}',
      'application/json'
    );

    expect(createObjectUrlMock).not.toHaveBeenCalled();
    expect(invokeMock).toHaveBeenCalledWith('save_export_file', {
      fileName: 'notelet-export.json',
      bytes: Array.from(new TextEncoder().encode('{"notes":[]}')),
      mimeType: 'application/json',
    });
    expect(outcome).toEqual({
      method: 'native',
      fileName: 'notelet-export.json',
      path: '/data/data/app.notelet.desktop/files/Notelet/exports/notelet-export.json',
      displayLocation: 'Download/Notelet/notelet-export.json',
      shared: true,
    });

    setLocale('ja');
    expect(formatExportSavedMessage(outcome)).toContain('Download/Notelet/notelet-export.json');
    expect(formatExportSavedMessage(outcome)).toContain('共有シート');

    setLocale('en');
    expect(formatExportSavedMessage(outcome)).toContain('Download/Notelet/notelet-export.json');
    expect(formatExportSavedMessage(outcome)).toContain('share sheet');
  });

  it('formats non-shared native save location in both ja and en', () => {
    const desktopOutcome = {
      method: 'native' as const,
      fileName: 'notelet-obsidian-markdown.zip',
      path: '/home/user/Downloads/notelet-obsidian-markdown.zip',
      displayLocation: '/home/user/Downloads/notelet-obsidian-markdown.zip',
      shared: false,
    };
    setLocale('ja');
    expect(formatExportSavedMessage(desktopOutcome)).toBe(
      'notelet-obsidian-markdown.zip を保存しました（保存先: /home/user/Downloads/notelet-obsidian-markdown.zip）'
    );
    setLocale('en');
    expect(formatExportSavedMessage(desktopOutcome)).toBe(
      'Saved notelet-obsidian-markdown.zip (Location: /home/user/Downloads/notelet-obsidian-markdown.zip)'
    );
  });

  it('falls back to blob download in browser runtime', async () => {
    setTauriRuntime(false);
    const createObjectUrlMock = vi.fn(() => 'blob:test-url');
    const revokeObjectUrlMock = vi.fn();
    Object.defineProperty(URL, 'createObjectURL', {
      value: createObjectUrlMock,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(URL, 'revokeObjectURL', {
      value: revokeObjectUrlMock,
      configurable: true,
      writable: true,
    });
    const clickSpy = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});

    const outcome = await exportBinaryFile(
      'notelet-obsidian-markdown.zip',
      new Uint8Array([0x50, 0x4b, 0x05, 0x06]),
      'application/zip'
    );

    expect(invokeMock).not.toHaveBeenCalled();
    expect(createObjectUrlMock).toHaveBeenCalledTimes(1);
    expect(clickSpy).toHaveBeenCalledTimes(1);
    expect(revokeObjectUrlMock).toHaveBeenCalledWith('blob:test-url');
    expect(outcome).toEqual({
      method: 'browser',
      fileName: 'notelet-obsidian-markdown.zip',
    });
  });

  it('exports JSON backup and Obsidian ZIP from Settings via save_export_file and notifies location in Tauri', async () => {
    setTauriRuntime(true);
    const mockSnapshot = {
      notes: [
        {
          id: 'n-1',
          title: 'Android Test Note',
          created_at: '2026-11-30T09:00:00Z',
          updated_at: '2026-11-30T09:00:00Z',
          duration_sec: 10,
          folder_id: 'personal',
          tags: [],
          participants: [],
          manual_notes: 'memo body',
          segments: [],
          summary: 'summary body',
          decisions: [],
          action_items: [],
          follow_up_draft: '',
          asr_model_id: '',
          asr_provider_label: '',
          language: 'ja',
          diarization_supported: false,
          sync: { status: 'synced', last_synced_at: null, error: null },
          audio_path: null,
          audio_encrypted: false,
        },
      ],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: {
        plan_tier: 'enterprise',
        active_asr_model_id: '',
        active_asr_provider: 'local_whisper',
        language: 'ja',
        ui_language: 'ja',
        allow_cloud_asr: false,
        llm_provider: 'none',
        llm_model: 'gpt-4o-mini',
        llm_endpoint: 'http://localhost:11434',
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
        enable_gpu_asr: true,
        summary_presets: DEFAULT_SUMMARY_PRESETS,
        preferred_mic_device_id: null,
      },
      audit_logs: [],
      chat_history: [],
    };

    invokeMock.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      switch (cmd) {
        case 'get_snapshot':
          return mockSnapshot;
        case 'list_asr_models':
        case 'list_audio_devices':
        case 'list_integration_adapters':
          return [];
        case 'get_secret_status_cmd':
          return {
            openai_api_key: false,
            anthropic_api_key: false,
            google_api_key: false,
            openrouter_api_key: false,
            sync_configured: false,
            slack_webhook_url: false,
            deepgram_api_key: false,
            assemblyai_api_key: false,
            speechmatics_api_key: false,
            github_token: false,
            linear_api_key: false,
            granola_api_key: false,
          };
        case 'get_mcp_config_preview':
          return '';
        case 'get_storage_stats_cmd':
          return {
            data_dir: '/tmp/Notelet',
            total_bytes: 1024,
            audio_bytes: 0,
            audio_count: 0,
            encrypted_audio_count: 0,
            models_bytes: 0,
            models_count: 0,
            notes_bytes: 512,
          };
        case 'get_api_usage_totals_cmd':
          return {
            asr_requests: 0,
            llm_requests: 0,
            asr_estimated_usd: 0,
            llm_estimated_usd: 0,
            daily: [],
          };
        case 'export_all_data':
          return JSON.stringify(mockSnapshot);
        case 'save_export_file':
          return {
            path: `/exports/${String(args?.fileName ?? '')}`,
            shared: true,
            display_location: `Download/Notelet/${String(args?.fileName ?? '')}`,
          };
        default:
          return null;
      }
    });

    render(<App />);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: '設定' })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: '設定' }));
    fireEvent.click(await screen.findByRole('button', { name: 'ストレージ' }, { timeout: 5000 }));
    fireEvent.click(
      screen.getByText('高度なデータ管理（暗号化・バックアップ・初期化）')
    );

    fireEvent.click(screen.getByRole('button', { name: '全データをJSONエクスポート' }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        'save_export_file',
        expect.objectContaining({
          fileName: 'notelet-export.json',
          mimeType: 'application/json',
        })
      );
    });
    await waitFor(() => {
      expect(
        screen.getAllByText(/Download\/Notelet\/notelet-export\.json/).length
      ).toBeGreaterThan(0);
    });

    fireEvent.click(
      screen.getByRole('button', { name: 'Markdown / Obsidian 一括エクスポート (ZIP)' })
    );
    await waitFor(() => {
      const zipCall = invokeMock.mock.calls.find(
        ([cmd, arg]) =>
          cmd === 'save_export_file' &&
          (arg as Record<string, unknown>)?.fileName === 'notelet-obsidian-markdown.zip'
      );
      expect(zipCall).toBeTruthy();
      const payload = zipCall?.[1] as { bytes: number[]; mimeType: string };
      expect(payload.mimeType).toBe('application/zip');
      // ZIP local file header signature "PK\x03\x04"
      expect(payload.bytes.slice(0, 4)).toEqual([0x50, 0x4b, 0x03, 0x04]);
    });
    await waitFor(() => {
      expect(
        screen.getAllByText(/Download\/Notelet\/notelet-obsidian-markdown\.zip/).length
      ).toBeGreaterThan(0);
    });
  });
});

describe('#125: Android back navigation (history.pushState & popstate)', () => {
  it('closes stacked overlays step-by-step on popstate (search -> settings -> drawer -> note detail -> root)', async () => {
    setMobileViewport(true);
    const pushStateSpy = vi.spyOn(window.history, 'pushState');

    const { container } = render(<App />);
    expect(getBackStackDepth()).toBe(0);

    // 1. Open note detail (create new note from topbar)
    fireEvent.click(screen.getByRole('button', { name: '新規ノート' }));
    await waitFor(() => {
      expect(container.querySelector('.note-sidebar')).toBeInTheDocument();
    });
    expect(getBackStackDepth()).toBe(1);

    // 2. Open left drawer inside note detail
    fireEvent.click(screen.getByRole('button', { name: 'ノート一覧を開く' }));
    expect(container.querySelector('.note-sidebar')).toHaveClass('drawer-open');
    expect(getBackStackDepth()).toBe(2);

    // 3. Open more sheet -> tap settings (sheet closes and settings opens in same commit)
    fireEvent.click(screen.getByRole('button', { name: 'その他' }));
    expect(screen.getByRole('dialog', { name: 'その他のメニュー' })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: '設定' }));
    expect(screen.queryByRole('dialog', { name: 'その他のメニュー' })).not.toBeInTheDocument();
    expect(await screen.findByRole('dialog', { name: '設定' })).toBeInTheDocument();
    expect(getBackStackDepth()).toBe(3);

    // 4. Open quick search modal on top of settings
    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    expect(screen.getByRole('dialog', { name: 'クイック検索' })).toBeInTheDocument();
    expect(getBackStackDepth()).toBe(4);
    expect(pushStateSpy.mock.calls.length).toBeGreaterThanOrEqual(4);

    // Back #1: closes quick search only
    dispatchBack();
    expect(screen.queryByRole('dialog', { name: 'クイック検索' })).not.toBeInTheDocument();
    expect(screen.getByRole('dialog', { name: '設定' })).toBeInTheDocument();
    expect(container.querySelector('.note-sidebar')).toHaveClass('drawer-open');
    expect(getBackStackDepth()).toBe(3);

    // Back #2: closes settings only
    dispatchBack();
    expect(screen.queryByRole('dialog', { name: '設定' })).not.toBeInTheDocument();
    expect(container.querySelector('.note-sidebar')).toHaveClass('drawer-open');
    expect(getBackStackDepth()).toBe(2);

    // Back #3: closes left drawer only, stays on note detail
    dispatchBack();
    expect(container.querySelector('.note-sidebar')).not.toHaveClass('drawer-open');
    expect(container.querySelector('.note-sidebar')).toBeInTheDocument();
    expect(getBackStackDepth()).toBe(1);

    // Back #4: exits note detail and returns to Home root screen
    dispatchBack();
    expect(container.querySelector('.note-sidebar')).not.toBeInTheDocument();
    expect(getBackStackDepth()).toBe(0);

    // Back #5 at root screen: no-op (allows default app behavior)
    dispatchBack();
    expect(getBackStackDepth()).toBe(0);
  });

  it('closes the mobile more sheet on popstate and keeps Escape key behavior intact', () => {
    setMobileViewport(true);
    render(<App />);

    // Open mobile more sheet -> popstate closes it
    fireEvent.click(screen.getByRole('button', { name: 'その他' }));
    expect(screen.getByRole('dialog', { name: 'その他のメニュー' })).toBeInTheDocument();
    expect(getBackStackDepth()).toBe(1);

    dispatchBack();
    expect(screen.queryByRole('dialog', { name: 'その他のメニュー' })).not.toBeInTheDocument();
    expect(getBackStackDepth()).toBe(0);

    // Escape still closes quick search and shortcuts modals
    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    expect(screen.getByRole('dialog', { name: 'クイック検索' })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: 'クイック検索' })).not.toBeInTheDocument();
    expect(getBackStackDepth()).toBe(0);

    fireEvent.keyDown(window, { key: '?' });
    expect(screen.getByRole('dialog', { name: 'キーボードショートカット一覧' })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: 'キーボードショートカット一覧' })).not.toBeInTheDocument();
    expect(getBackStackDepth()).toBe(0);
  });

  it('syncs history when closing a modal via UI button so subsequent popstate closes the underlying layer', async () => {
    setMobileViewport(true);
    const { container } = render(<App />);

    fireEvent.click(screen.getByRole('button', { name: '新規ノート' }));
    expect(getBackStackDepth()).toBe(1);

    fireEvent.click(screen.getByRole('button', { name: 'その他' }));
    fireEvent.click(screen.getByRole('button', { name: '設定' }));
    expect(await screen.findByRole('dialog', { name: '設定' })).toBeInTheDocument();
    expect(getBackStackDepth()).toBe(2);

    // Close settings via close button (not popstate)
    fireEvent.click(await screen.findByRole('button', { name: '設定を閉じる' }));
    expect(screen.queryByRole('dialog', { name: '設定' })).not.toBeInTheDocument();
    expect(getBackStackDepth()).toBe(1);

    // Flush microtask & jsdom history.go(-1) popstate
    await act(async () => {
      await new Promise((r) => setTimeout(r, 20));
    });

    // Note detail must still be open after programmatic history.go(-1)
    expect(container.querySelector('.note-sidebar')).toBeInTheDocument();
    expect(getBackStackDepth()).toBe(1);

    // Next real popstate closes note detail and returns to Home
    dispatchBack();
    expect(container.querySelector('.note-sidebar')).not.toBeInTheDocument();
    expect(getBackStackDepth()).toBe(0);
  });
});
