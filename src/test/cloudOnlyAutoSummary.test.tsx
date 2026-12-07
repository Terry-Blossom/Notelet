import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { AppDataSnapshot, AppSettings, AsrModelInfo, Note } from '../types';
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
import { SettingsView } from '../components/SettingsView';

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
  sync_provider: 'd1',
  sync_values: {},
  cloud_only_mode: true,
  whisper_cli_path: '',
  parakeet_cli_path: '',
  slack_webhook_configured: false,
  generic_webhook_url: '',
  mcp_enabled: false,
  mcp_scope: 'workspace',
  active_template_id: 'standard',
};

const cloudOnlyModels: AsrModelInfo[] = [
  {
    id: 'openai-whisper-1',
    name: 'OpenAI Whisper API',
    provider: 'cloud_openai',
    is_local: false,
    languages: ['ja', 'en'],
    environment: 'Cloud',
    memory_mb: 0,
    license: 'API',
    size_mb: 0,
    download_url: '',
    filename: '',
    supports_realtime: true,
    supports_diarization: false,
    is_compatible: true,
    compatibility_reason: null,
    installed: false,
    data_handling: 'cloud',
  },
];

function setupTauriMocks(options: {
  settings?: Partial<AppSettings>;
  summarizeHandler: (note: Note, templateId: string | null) => Promise<Note>;
}) {
  const settings: AppSettings = { ...cloudOnlySettings, ...(options.settings ?? {}) };
  let snapshot: AppDataSnapshot = {
    notes: [],
    folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
    dictionary: [],
    recipes: [],
    settings,
    audit_logs: [],
    chat_history: [],
  };

  invokeMock.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
    switch (cmd) {
      case 'get_snapshot':
        return snapshot;
      case 'list_asr_models':
        return cloudOnlyModels;
      case 'list_audio_devices':
        return [{ id: 'mic-1', name: 'Built-in Mic', kind: 'input', is_default: true }];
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
          sync_configured: true,
          slack_webhook_url: false,
          github_update_token: false,
        };
      case 'list_integration_adapters':
        return [];
      case 'get_mcp_config_preview':
        return '';
      case 'get_device_identity':
        return { device_id: 'dev-1', device_name: 'Test Device' };
      case 'save_note': {
        const incoming = args?.note as Note;
        const exists = snapshot.notes.some((n) => n.id === incoming.id);
        snapshot = {
          ...snapshot,
          notes: exists
            ? snapshot.notes.map((n) => (n.id === incoming.id ? incoming : n))
            : [incoming, ...snapshot.notes],
        };
        return snapshot;
      }
      case 'start_recording':
        return {
          state: 'recording',
          elapsed_ms: 1000,
          level_rms: 0.2,
          waveform: new Array(48).fill(0.1),
          device_name: 'Built-in Mic',
          source_mode: 'mic',
          is_silent_warning: false,
          error_message: null,
          recovery_hint: null,
          temp_wav_path: null,
        };
      case 'stop_recording':
        return {
          state: 'idle',
          elapsed_ms: 4000,
          level_rms: 0,
          waveform: new Array(48).fill(0),
          device_name: 'Built-in Mic',
          source_mode: 'mic',
          is_silent_warning: false,
          error_message: null,
          recovery_hint: null,
          temp_wav_path: '/tmp/notelet_cloud_rec.wav',
        };
      case 'transcribe_recording': {
        const noteId = String(args?.noteId ?? '');
        const existing = snapshot.notes.find((n) => n.id === noteId) ?? createEmptyNote('personal');
        const transcribed: Note = {
          ...existing,
          id: noteId,
          asr_model_id: 'openai-whisper-1',
          asr_provider_label: 'OpenAI Whisper API',
          segments: [
            {
              id: 'seg-cloud-1',
              start_ms: 0,
              end_ms: 3500,
              speaker: '話者1',
              text: 'クラウド音声認識でのテスト発話です。来週火曜日にレビューを行います。',
            },
          ],
          updated_at: new Date().toISOString(),
        };
        snapshot = {
          ...snapshot,
          notes: snapshot.notes.map((n) => (n.id === noteId ? transcribed : n)),
        };
        return transcribed;
      }
      case 'transcribe_uploaded_audio': {
        const noteId = String(args?.noteId ?? '');
        const existing = snapshot.notes.find((n) => n.id === noteId) ?? createEmptyNote('personal');
        const transcribed: Note = {
          ...existing,
          id: noteId,
          asr_model_id: 'openai-whisper-1',
          asr_provider_label: 'OpenAI Whisper API',
          segments: [
            {
              id: 'seg-upload-1',
              start_ms: 0,
              end_ms: 4000,
              speaker: '話者1',
              text: 'アップロード音声のクラウド文字起こし結果です。',
            },
          ],
          updated_at: new Date().toISOString(),
        };
        snapshot = {
          ...snapshot,
          notes: snapshot.notes.map((n) => (n.id === noteId ? transcribed : n)),
        };
        return transcribed;
      }
      case 'summarize_note_cmd': {
        const noteId = String(args?.noteId ?? '');
        const templateId = (args?.templateId as string | null) ?? null;
        const target = snapshot.notes.find((n) => n.id === noteId);
        if (!target) throw new Error('ノートが見つかりません');
        const summarized = await options.summarizeHandler(target, templateId);
        snapshot = {
          ...snapshot,
          notes: snapshot.notes.map((n) => (n.id === noteId ? summarized : n)),
        };
        return summarized;
      }
      default:
        return null;
    }
  });
}

describe('Cloud-only auto summarization (#133)', () => {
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

  it('auto-generates and saves summary after recording transcription completes in cloud-only mode', async () => {
    setupTauriMocks({
      summarizeHandler: async (note) => ({
        ...note,
        summary: '## 概要\nクラウドオンリー設定で自動生成された要約です。',
        decisions: ['来週火曜日にレビュー実施'],
        updated_at: new Date().toISOString(),
      }),
    });

    render(<App />);

    const recordBtn = await screen.findByRole('button', { name: '録音' });
    fireEvent.click(recordBtn);

    const stopBtn = await screen.findByRole('button', { name: '停止' });
    fireEvent.click(stopBtn);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        'summarize_note_cmd',
        expect.objectContaining({
          noteId: expect.any(String),
          templateId: 'standard',
        })
      );
    });

    const summaryTab = await screen.findByRole('tab', { name: '要約' });
    fireEvent.click(summaryTab);

    expect(
      await screen.findByText(/クラウドオンリー設定で自動生成された要約です。/)
    ).toBeInTheDocument();
    expect(screen.getByText('来週火曜日にレビュー実施')).toBeInTheDocument();
  });

  it('auto-generates summary after uploaded audio transcription completes in cloud-only mode', async () => {
    setupTauriMocks({
      summarizeHandler: async (note) => ({
        ...note,
        summary: '## 概要\nアップロード音声の自動要約が完了しました。',
        updated_at: new Date().toISOString(),
      }),
    });

    render(<App />);

    const uploadNav = await screen.findByRole('button', { name: 'アップロード' });
    fireEvent.click(uploadNav);

    const fileInput = await waitFor(() => {
      const el = document.querySelector('input[type="file"]') as HTMLInputElement | null;
      expect(el).toBeTruthy();
      return el!;
    });
    const fakeFile = new File([new Uint8Array([82, 73, 70, 70])], 'cloud-meeting.wav', {
      type: 'audio/wav',
    });
    if (typeof fakeFile.arrayBuffer !== 'function') {
      Object.defineProperty(fakeFile, 'arrayBuffer', {
        value: async () => new Uint8Array([82, 73, 70, 70]).buffer,
      });
    }
    fireEvent.change(fileInput, { target: { files: [fakeFile] } });

    const startUploadBtn = await screen.findByRole('button', { name: '文字起こしを開始' });
    fireEvent.click(startUploadBtn);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        'summarize_note_cmd',
        expect.objectContaining({
          noteId: expect.any(String),
          templateId: 'standard',
        })
      );
    });

    const summaryTab = await screen.findByRole('tab', { name: '要約' });
    fireEvent.click(summaryTab);
    expect(
      await screen.findByText(/アップロード音声の自動要約が完了しました。/)
    ).toBeInTheDocument();
  });

  it('surfaces sanitized API failure reason in banner and summary panel without swallowing errors', async () => {
    setupTauriMocks({
      summarizeHandler: async () => {
        throw new Error('OpenAI API エラー (401 Unauthorized): invalid Bearer sk-testsecret1234567890');
      },
    });

    render(<App />);

    fireEvent.click(await screen.findByRole('button', { name: '録音' }));
    fireEvent.click(await screen.findByRole('button', { name: '停止' }));

    const alertBanner = await screen.findByRole('alert');
    expect(alertBanner).toHaveTextContent('要約の自動生成に失敗しました:');
    expect(alertBanner).toHaveTextContent('401 Unauthorized');
    expect(alertBanner.textContent).not.toContain('sk-testsecret1234567890');
    expect(alertBanner).toHaveTextContent('[REDACTED]');

    fireEvent.click(screen.getByRole('tab', { name: '要約' }));
    const alerts = await screen.findAllByRole('alert');
    expect(alerts.some((el) => el.classList.contains('note-summary-error'))).toBe(true);
    const summaryErr = alerts.find((el) => el.classList.contains('note-summary-error'));
    expect(summaryErr).toHaveTextContent('要約の自動生成に失敗しました:');
    expect(summaryErr?.textContent).not.toContain('sk-testsecret1234567890');
  });

  it('notifies the user clearly when LLM provider is not configured after cloud transcription', async () => {
    setupTauriMocks({
      settings: { llm_provider: 'none' },
      summarizeHandler: async (note) => note,
    });

    render(<App />);

    fireEvent.click(await screen.findByRole('button', { name: '録音' }));
    fireEvent.click(await screen.findByRole('button', { name: '停止' }));

    const alertBanner = await screen.findByRole('alert');
    expect(alertBanner).toHaveTextContent('自動要約を実行できませんでした: LLMが未設定です');
    expect(invokeMock).not.toHaveBeenCalledWith('summarize_note_cmd', expect.anything());

    fireEvent.click(screen.getByRole('tab', { name: '要約' }));
    expect(screen.getByText('LLMが未設定です')).toBeInTheDocument();
    const summaryAlerts = screen.getAllByRole('alert');
    expect(
      summaryAlerts.some(
        (el) =>
          el.classList.contains('note-summary-error') &&
          el.textContent?.includes('LLMが未設定です')
      )
    ).toBe(true);
  });

  it('updates default LLM model when switching cloud LLM providers in SettingsView', () => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    const onSaveSettings = vi.fn().mockResolvedValue(undefined);
    render(
      <SettingsView
        settings={{ ...cloudOnlySettings, llm_provider: 'none', llm_model: 'gpt-4o-mini' }}
        models={cloudOnlyModels}
        secretStatus={null}
        downloadProgress={{}}
        updateProgress={null}
        onSaveSettings={onSaveSettings}
        onDownloadModel={vi.fn().mockResolvedValue(undefined)}
        onInstallRuntime={vi.fn().mockResolvedValue(undefined)}
        onCheckUpdate={vi.fn()}
        onInstallUpdate={vi.fn()}
        onSetSecret={vi.fn().mockResolvedValue(undefined)}
        onExportAll={vi.fn().mockResolvedValue(undefined)}
        onPurgeAll={vi.fn().mockResolvedValue(undefined)}
      />
    );

    fireEvent.click(screen.getByRole('button', { name: 'エージェント (LLM)' }));
    fireEvent.click(screen.getByRole('button', { name: 'Google Gemini' }));
    expect(onSaveSettings).toHaveBeenCalledWith(
      expect.objectContaining({
        llm_provider: 'gemini',
        llm_model: 'gemini-3.8-flash',
      })
    );

    fireEvent.click(screen.getByRole('button', { name: 'Anthropic' }));
    expect(onSaveSettings).toHaveBeenCalledWith(
      expect.objectContaining({
        llm_provider: 'anthropic',
        llm_model: 'claude-sonnet-5-5',
      })
    );
  });

  it('allows selecting Soniox and selecting a per-provider Cloud ASR model in SettingsView', () => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    const onSaveSettings = vi.fn().mockResolvedValue(undefined);
    const sonioxModel = {
      ...cloudOnlyModels[0],
      id: 'soniox-stt-async-v4',
      name: 'Soniox Async v4',
      provider: 'cloud_soniox' as const,
      is_local: false,
      installed: true,
    };
    render(
      <SettingsView
        settings={{
          ...cloudOnlySettings,
          active_asr_provider: 'local_whisper',
          active_asr_model_id: 'whisper-tiny',
          allow_cloud_asr: true,
          asr_models_by_provider: { cloud_soniox: 'stt-async-v4' },
          asr_endpoints_by_provider: {},
        }}
        models={[...cloudOnlyModels, sonioxModel]}
        secretStatus={{ soniox_api_key: true } as any}
        downloadProgress={{}}
        updateProgress={null}
        onSaveSettings={onSaveSettings}
        onDownloadModel={vi.fn().mockResolvedValue(undefined)}
        onInstallRuntime={vi.fn().mockResolvedValue(undefined)}
        onCheckUpdate={vi.fn()}
        onInstallUpdate={vi.fn()}
        onSetSecret={vi.fn().mockResolvedValue(undefined)}
        onExportAll={vi.fn().mockResolvedValue(undefined)}
        onPurgeAll={vi.fn().mockResolvedValue(undefined)}
      />
    );

    fireEvent.click(screen.getByRole('button', { name: /クラウド API/ }));
    fireEvent.click(screen.getByRole('button', { name: 'Soniox' }));
    expect(onSaveSettings).toHaveBeenCalledWith(
      expect.objectContaining({
        active_asr_provider: 'cloud_soniox',
        active_asr_model_id: 'soniox-stt-async-v4',
      })
    );

    expect(screen.queryByText('既定モデルを使用')).not.toBeInTheDocument();
    const select = screen.getByLabelText('使用モデル') as HTMLSelectElement;
    expect(select.value).toBe('stt-async-v4');
    fireEvent.change(select, { target: { value: 'stt-async-v4' } });
    expect(onSaveSettings).toHaveBeenCalled();
  });
});
