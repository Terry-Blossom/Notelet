import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { AppDataSnapshot, AppSettings, DEFAULT_SUMMARY_PRESETS } from '../types';
import { setLocale } from '../i18n';
import { formatSourceFallbackMessage } from '../lib/audioSourceFallback';
import { MOBILE_LAYOUT_QUERY } from '../lib/platform';

const invokeMock = vi.hoisted(() => vi.fn());
const platformState = vi.hoisted(() => ({ android: true }));

vi.mock('@tauri-apps/api/core', () => ({
  invoke: invokeMock,
  transformCallback: vi.fn(() => 1),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
}));

vi.mock('../lib/platform', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/platform')>();
  return {
    ...actual,
    isAndroidRuntime: () => platformState.android,
  };
});

import { App } from '../App';
import { SettingsView } from '../components/SettingsView';
import { RecordingView } from '../components/RecordingView';
import { NoteEditorView } from '../components/NoteEditorView';

const makeSettings = (overrides: Partial<AppSettings> = {}): AppSettings => ({
  plan_tier: 'enterprise',
  active_asr_model_id: 'cloud-stepfun',
  active_asr_provider: 'cloud_stepfun',
  language: 'ja',
  ui_language: 'ja',
  allow_cloud_asr: true,
  llm_provider: 'openai',
  llm_model: 'gpt-4o-mini',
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
  enable_gpu_asr: true,
  summary_presets: DEFAULT_SUMMARY_PRESETS,
  preferred_mic_device_id: null,
  audio_source_mode: 'mic',
  ...overrides,
});

const makeSnapshot = (settingsOverrides: Partial<AppSettings> = {}): AppDataSnapshot => ({
  notes: [],
  folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
  dictionary: [],
  recipes: [],
  settings: makeSettings(settingsOverrides),
  audit_logs: [],
  chat_history: [],
});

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

const setupAndroidAppInvoke = (opts: {
  supportsSystemAudio: boolean;
  apiLevel: number;
  uiLanguage?: 'ja' | 'en';
  savedSourceMode?: 'mic' | 'system' | 'both';
  startFallbackReason?: string | null;
  startFallbackDetail?: string | null;
  switchFallbackReason?: string | null;
  switchFallbackDetail?: string | null;
  switchReturnMode?: 'mic' | 'system' | 'both';
  switchError?: string | null;
}) => {
  let currentSnapshot = makeSnapshot({
    ui_language: opts.uiLanguage ?? 'ja',
    audio_source_mode: opts.savedSourceMode ?? 'mic',
  });

  invokeMock.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
    switch (cmd) {
      case 'get_snapshot':
        return currentSnapshot;
      case 'list_asr_models':
        return [
          {
            id: 'cloud-stepfun',
            name: 'StepFun',
            provider: 'cloud_stepfun',
            is_local: false,
            is_compatible: true,
            installed: true,
            supports_realtime: true,
            languages: ['ja', 'en'],
            environment: 'cloud',
            memory_mb: 0,
            license: 'commercial',
            size_mb: 0,
            download_url: '',
            filename: '',
            supports_diarization: false,
            compatibility_reason: null,
            data_handling: 'cloud',
          },
        ];
      case 'list_audio_devices':
        return [{ id: 'in:0:Android Mic', name: 'Android Mic', kind: 'input', is_default: true }];
      case 'get_audio_capture_capabilities':
        return {
          supports_system_audio: opts.supportsSystemAudio,
          android_api_level: opts.apiLevel,
          unsupported_reason: opts.supportsSystemAudio ? null : 'android_api_below_29',
        };
      case 'list_integration_adapters':
        return [];
      case 'get_secret_status_cmd':
        return { sync_configured: false, stepfun_api_key: true };
      case 'get_mcp_config_preview':
        return '';
      case 'get_device_identity':
        return { device_id: 'android-dev-1', device_name: 'Pixel' };
      case 'save_settings': {
        const nextSettings = args?.settings as AppSettings;
        currentSnapshot = { ...currentSnapshot, settings: nextSettings };
        return currentSnapshot;
      }
      case 'save_note':
        return currentSnapshot;
      case 'start_recording':
        return {
          state: 'recording',
          elapsed_ms: 0,
          level_rms: 0,
          waveform: new Array(48).fill(0),
          device_name: opts.startFallbackReason ? 'Android Mic' : 'Android Mic + 本体音声',
          source_mode: opts.startFallbackReason ? 'mic' : ((args?.sourceMode as string) ?? 'mic'),
          is_silent_warning: false,
          error_message: null,
          recovery_hint: null,
          temp_wav_path: '/tmp/rec.wav',
          fallback_reason: opts.startFallbackReason ?? null,
          fallback_detail: opts.startFallbackDetail ?? null,
        };
      case 'switch_recording_source': {
        if (opts.switchError) {
          throw new Error(opts.switchError);
        }
        const requested = (args?.sourceMode as 'mic' | 'system' | 'both') ?? 'mic';
        const effective = opts.switchReturnMode ?? (opts.switchFallbackReason ? 'mic' : requested);
        return {
          state: 'recording',
          elapsed_ms: 500,
          level_rms: 0.1,
          waveform: new Array(48).fill(0),
          device_name: effective === 'mic' ? 'Android Mic' : 'Android Mic + 本体音声',
          source_mode: effective,
          is_silent_warning: false,
          error_message: null,
          recovery_hint: null,
          temp_wav_path: '/tmp/rec.wav',
          fallback_reason: opts.switchFallbackReason ?? null,
          fallback_detail: opts.switchFallbackDetail ?? null,
        };
      }
      default:
        return null;
    }
  });
};

beforeEach(() => {
  platformState.android = true;
  (window as unknown as { __TAURI_INTERNALS__?: Record<string, unknown> }).__TAURI_INTERNALS__ = {
    invoke: invokeMock,
    transformCallback: vi.fn(() => 1),
  };
  (
    window as unknown as {
      __TAURI_EVENT_PLUGIN_INTERNALS__?: { unregisterListener: ReturnType<typeof vi.fn> };
    }
  ).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
    unregisterListener: vi.fn(),
  };
  setMobileViewport(false);
  invokeMock.mockReset();
  setLocale('ja');
});

afterEach(() => {
  cleanup();
  delete (window as unknown as { __TAURI_INTERNALS__?: Record<string, unknown> }).__TAURI_INTERNALS__;
  delete (
    window as unknown as {
      __TAURI_EVENT_PLUGIN_INTERNALS__?: { unregisterListener: ReturnType<typeof vi.fn> };
    }
  ).__TAURI_EVENT_PLUGIN_INTERNALS__;
  setMobileViewport(false);
  setLocale('ja');
  platformState.android = true;
});

describe('#135: Android audio source selection UI and fallback notices', () => {
  it('shows all three recording source choices on Android 10+, persists selection, and sends it on start', async () => {
    setupAndroidAppInvoke({ supportsSystemAudio: true, apiLevel: 34 });

    render(<App />);
    fireEvent.click(await screen.findByRole('button', { name: '録音オプション' }));

    const micBtn = await screen.findByRole('button', { name: 'マイク' });
    const sysBtn = screen.getByRole('button', { name: '本体音声' });
    const bothBtn = screen.getByRole('button', { name: '両方' });
    expect(micBtn).not.toBeDisabled();
    expect(sysBtn).not.toBeDisabled();
    expect(bothBtn).not.toBeDisabled();

    fireEvent.click(bothBtn);
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        'save_settings',
        expect.objectContaining({
          settings: expect.objectContaining({ audio_source_mode: 'both' }),
        })
      );
    });

    fireEvent.click(screen.getByRole('button', { name: '録音' }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        'start_recording',
        expect.objectContaining({ sourceMode: 'both' })
      );
    });
  });

  it('shows recording source choices in mobile record long-press popover on Android 10+', async () => {
    setMobileViewport(true);
    setupAndroidAppInvoke({ supportsSystemAudio: true, apiLevel: 34 });

    render(<App />);
    const recordBtn = await screen.findByRole('button', { name: '録音を開始' });
    fireEvent.pointerDown(recordBtn);
    await new Promise((r) => setTimeout(r, 520));

    const sysBtn = await screen.findByRole('button', { name: '本体音声' });
    const bothBtn = screen.getByRole('button', { name: '両方' });
    expect(sysBtn).not.toBeDisabled();
    expect(bothBtn).not.toBeDisabled();

    fireEvent.click(sysBtn);
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        'save_settings',
        expect.objectContaining({
          settings: expect.objectContaining({ audio_source_mode: 'system' }),
        })
      );
    });
  });

  it('disables System and Both with explanation on Android 9 (API < 29) in both JA and EN', async () => {
    setupAndroidAppInvoke({ supportsSystemAudio: false, apiLevel: 28, uiLanguage: 'ja' });

    const { unmount } = render(<App />);
    fireEvent.click(await screen.findByRole('button', { name: '録音オプション' }));

    await waitFor(() => {
      expect(screen.getByRole('button', { name: '本体音声' })).toBeDisabled();
      expect(screen.getByRole('button', { name: '両方' })).toBeDisabled();
    });
    expect(screen.getByRole('button', { name: 'マイク' })).not.toBeDisabled();
    expect(
      screen.getByText(/Android 10（API 29）以上で利用できます/)
    ).toBeInTheDocument();
    unmount();

    // English locale check
    setupAndroidAppInvoke({ supportsSystemAudio: false, apiLevel: 28, uiLanguage: 'en' });
    render(<App />);
    fireEvent.click(await screen.findByRole('button', { name: 'Recording options' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'System audio' })).toBeDisabled();
      expect(screen.getByRole('button', { name: 'Both' })).toBeDisabled();
    });
    expect(
      screen.getByText(/require Android 10 \(API 29\) or later/)
    ).toBeInTheDocument();
  });

  it('displays localized fallback reason banner when Android system audio permission is denied', async () => {
    setupAndroidAppInvoke({
      supportsSystemAudio: true,
      apiLevel: 34,
      savedSourceMode: 'both',
      startFallbackReason: 'permission_denied',
    });

    render(<App />);
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('get_snapshot');
    });

    fireEvent.click(screen.getByRole('button', { name: '録音' }));
    await waitFor(() => {
      const statuses = screen.getAllByRole('status');
      expect(
        statuses.some((el) =>
          el.textContent?.includes(
            '本体音声の録音許可が拒否されました。マイク録音に切り替えて継続します。'
          )
        )
      ).toBe(true);
    });
  });

  it('reverts UI selection, skips persisting failed mode, and shows fallback notice when live switch falls back', async () => {
    setupAndroidAppInvoke({
      supportsSystemAudio: true,
      apiLevel: 34,
      savedSourceMode: 'mic',
      switchFallbackReason: 'capture_failed',
      switchFallbackDetail: 'projection_stopped',
    });

    render(<App />);
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('get_snapshot');
    });

    fireEvent.click(screen.getByRole('button', { name: '録音' }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('start_recording', expect.anything());
    });

    fireEvent.click(screen.getByRole('button', { name: '録音オプション' }));
    const bothBtn = await screen.findByRole('button', { name: '両方' });
    const micBtn = screen.getByRole('button', { name: 'マイク' });
    fireEvent.click(bothBtn);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('switch_recording_source', {
        sourceMode: 'both',
        deviceId: null,
      });
    });

    await waitFor(() => {
      const statuses = screen.getAllByRole('status');
      expect(
        statuses.some((el) => el.textContent?.includes('projection_stopped'))
      ).toBe(true);
    });

    expect(micBtn).toHaveClass('active');
    expect(bothBtn).not.toHaveClass('active');
    expect(invokeMock).not.toHaveBeenCalledWith(
      'save_settings',
      expect.objectContaining({
        settings: expect.objectContaining({ audio_source_mode: 'both' }),
      })
    );
  });

  it('routes SettingsView source changes through switch_recording_source while recording', async () => {
    setupAndroidAppInvoke({
      supportsSystemAudio: true,
      apiLevel: 34,
      savedSourceMode: 'mic',
      switchFallbackReason: 'permission_denied',
    });

    render(<App />);
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('get_snapshot');
    });

    fireEvent.click(screen.getByRole('button', { name: '録音' }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('start_recording', expect.anything());
    });

    fireEvent.click(screen.getByRole('button', { name: '設定' }));
    const sysBtn = await screen.findByRole('button', { name: '本体音声' });
    fireEvent.click(sysBtn);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('switch_recording_source', {
        sourceMode: 'system',
        deviceId: null,
      });
    });
    expect(invokeMock).not.toHaveBeenCalledWith(
      'save_settings',
      expect.objectContaining({
        settings: expect.objectContaining({ audio_source_mode: 'system' }),
      })
    );
    expect(screen.getByRole('button', { name: 'マイク' })).toHaveClass('active');
    expect(sysBtn).not.toHaveClass('active');
  });

  it('persists new audio source when live switch succeeds without fallback', async () => {
    setupAndroidAppInvoke({
      supportsSystemAudio: true,
      apiLevel: 34,
      savedSourceMode: 'mic',
      switchReturnMode: 'both',
    });

    render(<App />);
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('get_snapshot');
    });

    fireEvent.click(screen.getByRole('button', { name: '録音' }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('start_recording', expect.anything());
    });

    fireEvent.click(screen.getByRole('button', { name: '録音オプション' }));
    fireEvent.click(await screen.findByRole('button', { name: '両方' }));

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        'save_settings',
        expect.objectContaining({
          settings: expect.objectContaining({ audio_source_mode: 'both' }),
        })
      );
    });
  });

  it('renders persistent fallback warning notice inside NoteEditorView during recording', () => {
    setLocale('ja');
    render(
      <NoteEditorView
        note={{
          id: 'note-fb-1',
          title: 'テスト録音',
          created_at: '2026-12-14T00:00:00Z',
          updated_at: '2026-12-14T00:00:00Z',
          duration_sec: 0,
          folder_id: 'personal',
          tags: [],
          participants: [],
          manual_notes: '',
          segments: [],
          summary: '',
          decisions: [],
          action_items: [],
          follow_up_draft: '',
          asr_model_id: 'cloud-stepfun',
          asr_provider_label: 'StepFun',
          language: 'ja',
          diarization_supported: false,
          sync: { status: 'local', last_synced_at: null, error: null },
          audio_path: null,
          audio_encrypted: false,
        }}
        settings={makeSettings()}
        recipes={[]}
        transcribing={false}
        transcribeError={null}
        recordingNoteId="note-fb-1"
        recordingStatus={{
          state: 'recording',
          elapsed_ms: 2000,
          level_rms: 0.2,
          waveform: [0.1, 0.2],
          device_name: 'Android Mic',
          source_mode: 'mic',
          is_silent_warning: false,
          error_message: null,
          recovery_hint: null,
          temp_wav_path: '/tmp/rec.wav',
          fallback_reason: 'capture_failed',
          fallback_detail: 'projection_stopped',
        }}
        onUpdateNote={vi.fn()}
        onCopyText={vi.fn().mockResolvedValue(undefined)}
        onPastePrepare={vi.fn().mockResolvedValue(undefined)}
        onSummarize={vi.fn().mockResolvedValue(undefined)}
        onDraftFollowup={vi.fn().mockResolvedValue(undefined)}
        onRunRecipe={vi.fn().mockResolvedValue('')}
        onSaveRecipe={vi.fn().mockResolvedValue(undefined)}
        onChatNote={vi.fn().mockResolvedValue({ answer: '', citations: [] })}
        onShareSlack={vi.fn().mockResolvedValue(undefined)}
        onSendWebhook={vi.fn().mockResolvedValue(undefined)}
        onAddDictionaryTerm={vi.fn().mockResolvedValue(undefined)}
        onGoSettings={vi.fn()}
      />
    );

    const statuses = screen.getAllByRole('status');
    expect(
      statuses.some((el) =>
        el.textContent?.includes(
          '本体音声の取得に失敗しました（projection_stopped）。マイク録音に切り替えて継続します。'
        )
      )
    ).toBe(true);
  });

  it('renders audio source selector and system gain in SettingsView on Android and respects API < 29', () => {
    const onSaveSettings = vi.fn().mockResolvedValue(undefined);
    const { rerender } = render(
      <SettingsView
        settings={makeSettings()}
        models={[]}
        secretStatus={null}
        downloadProgress={{}}
        updateProgress={null}
        audioCaptureCapabilities={{
          supports_system_audio: true,
          android_api_level: 34,
          unsupported_reason: null,
        }}
        onSaveSettings={onSaveSettings}
        onDownloadModel={vi.fn()}
        onInstallRuntime={vi.fn()}
        onCheckUpdate={vi.fn()}
        onInstallUpdate={vi.fn()}
        onSetSecret={vi.fn()}
        onExportAll={vi.fn()}
        onPurgeAll={vi.fn()}
      />
    );

    const bothBtn = screen.getByRole('button', { name: '両方' });
    expect(bothBtn).not.toBeDisabled();
    fireEvent.click(bothBtn);
    expect(onSaveSettings).toHaveBeenCalledWith(
      expect.objectContaining({ audio_source_mode: 'both' })
    );
    expect(screen.getByText(/システム音声倍率/)).toBeInTheDocument();

    rerender(
      <SettingsView
        settings={makeSettings()}
        models={[]}
        secretStatus={null}
        downloadProgress={{}}
        updateProgress={null}
        audioCaptureCapabilities={{
          supports_system_audio: false,
          android_api_level: 28,
          unsupported_reason: 'android_api_below_29',
        }}
        onSaveSettings={onSaveSettings}
        onDownloadModel={vi.fn()}
        onInstallRuntime={vi.fn()}
        onCheckUpdate={vi.fn()}
        onInstallUpdate={vi.fn()}
        onSetSecret={vi.fn()}
        onExportAll={vi.fn()}
        onPurgeAll={vi.fn()}
      />
    );

    expect(screen.getByRole('button', { name: '本体音声' })).toBeDisabled();
    expect(screen.getByRole('button', { name: '両方' })).toBeDisabled();
    expect(
      screen.getByText(/Android 10（API 29）以上で利用できます/)
    ).toBeInTheDocument();
  });

  it('formats all fallback reasons in JA and EN and renders notice in RecordingView', () => {
    setLocale('ja');
    expect(formatSourceFallbackMessage('api_unsupported')).toContain('Android 9 以下');
    expect(formatSourceFallbackMessage('permission_denied')).toContain('拒否されました');
    expect(formatSourceFallbackMessage('capture_failed', 'audio_record_init_failed')).toContain(
      'audio_record_init_failed'
    );

    setLocale('en');
    expect(formatSourceFallbackMessage('api_unsupported')).toContain('Android 9 or earlier');
    expect(formatSourceFallbackMessage('permission_denied')).toContain('permission was denied');
    expect(formatSourceFallbackMessage('capture_failed', 'projection_stopped')).toContain(
      'projection_stopped'
    );

    render(
      <RecordingView
        status={{
          state: 'recording',
          elapsed_ms: 1000,
          level_rms: 0.1,
          waveform: new Array(48).fill(0),
          device_name: 'Android Mic',
          source_mode: 'mic',
          is_silent_warning: false,
          error_message: null,
          recovery_hint: null,
          temp_wav_path: '/tmp/rec.wav',
          fallback_reason: 'capture_failed',
          fallback_detail: 'projection_stopped',
        }}
        settings={makeSettings({ ui_language: 'en' })}
        manualNotes=""
        liveSegments={[]}
        realtimeSupported
        onChangeManualNotes={vi.fn()}
        onPause={vi.fn()}
        onResume={vi.fn()}
        onStopAndFinish={vi.fn()}
        onCopyNotice={vi.fn()}
      />
    );
    expect(screen.getByRole('status')).toHaveTextContent(
      'Failed to capture system audio (projection_stopped). Continuing with microphone recording.'
    );
  });
});
