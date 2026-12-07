import { describe, expect, it, vi, beforeEach } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { AppSettings, DEFAULT_SUMMARY_PRESETS } from '../types';
import { NoteTranscriptPanel } from '../components/note-editor/NoteTranscriptPanel';
import { SettingsView } from '../components/SettingsView';

vi.mock('../lib/tauri', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/tauri')>();
  return {
    ...actual,
    isTauriRuntime: () => true,
    apiListCloudAsrModels: vi.fn().mockResolvedValue(['model-a', 'model-b']),
  };
});

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
}));

import { apiListCloudAsrModels } from '../lib/tauri';

const baseSettings: AppSettings = {
  plan_tier: 'enterprise',
  active_asr_model_id: 'soniox-stt-async-v4',
  active_asr_provider: 'cloud_soniox',
  asr_custom_model: '',
  asr_models_by_provider: {},
  asr_endpoints_by_provider: {},
  language: 'ja',
  ui_language: 'ja',
  allow_cloud_asr: true,
  realtime_transcription_enabled: true,
  llm_provider: 'openai',
  llm_model: 'gpt-4o-mini',
  llm_endpoint: '',
  record_shortcut: 'CommandOrControl+Shift+R',
  voice_typing_shortcut: 'CommandOrControl+Shift+V',
  delete_audio_after_transcribe: true,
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
};

describe('ASR refactor', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    (window as any).__TAURI_INTERNALS__ = { transformCallback: vi.fn(() => 1) };
  });

  it('NoteTranscriptPanel does not render 暫定 during recording or for live- segments', () => {
    render(
      <NoteTranscriptPanel
        segments={[
          { id: 'live-1', start_ms: 0, end_ms: 1000, speaker: 'S1', text: 'ライブ発話' },
          { id: 'seg-2', start_ms: 1000, end_ms: 2000, speaker: 'S1', text: '確定発話' },
        ]}
        isRecording={true}
        isCompleted={false}
        editingSegId={null}
        editingSegText=""
        onStartEdit={vi.fn()}
        onChangeEditText={vi.fn()}
        onCommitEdit={vi.fn()}
        onCancelEdit={vi.fn()}
        onAddDictionaryTerm={vi.fn().mockResolvedValue(undefined)}
        onNotify={vi.fn()}
        highlightSearchText={(t) => t}
      />
    );

    expect(screen.queryByText('暫定')).not.toBeInTheDocument();
    expect(screen.getByText('ライブ発話')).toBeInTheDocument();
    // no interim styling
    const p = screen.getByText('ライブ発話');
    expect(p.className).not.toContain('interim');
  });

  it('SettingsView cloud ASR: no 既定モデルを使用, per-provider selection persists, auto-fetch after saving API key', async () => {
    const onSaveSettings = vi.fn().mockResolvedValue(undefined);
    const onSetSecret = vi.fn().mockResolvedValue(undefined);
    const baseProps = {
      models: [],
      secretStatus: { openai_api_key: false, soniox_api_key: true } as any,
      downloadProgress: {},
      updateProgress: null,
      onDownloadModel: vi.fn().mockResolvedValue(undefined),
      onInstallRuntime: vi.fn().mockResolvedValue(undefined),
      onCheckUpdate: vi.fn().mockResolvedValue({} as any),
      onInstallUpdate: vi.fn().mockResolvedValue(''),
      onExportAll: vi.fn().mockResolvedValue(''),
      onPurgeAll: vi.fn().mockResolvedValue(undefined),
    };

    const { rerender } = render(
      <SettingsView
        settings={baseSettings}
        onSaveSettings={onSaveSettings}
        onSetSecret={onSetSecret}
        {...baseProps}
      />
    );

    // No default-model option
    expect(screen.queryByText('既定モデルを使用')).not.toBeInTheDocument();

    // Switch to OpenAI tab and select a model
    fireEvent.click(screen.getByRole('button', { name: 'OpenAI' }));

    // fetch models
    fireEvent.click(screen.getByRole('button', { name: 'モデル一覧を取得' }));
    await waitFor(() => expect(apiListCloudAsrModels).toHaveBeenCalled());
    // select model-a
    const select = await screen.findByLabelText('使用モデル');
    fireEvent.change(select, { target: { value: 'model-a' } });

    // onSaveSettings should have been called with per-provider map
    const calls = onSaveSettings.mock.calls.map((c) => c[0] as AppSettings);
    const last = calls[calls.length - 1];
    expect(last.asr_models_by_provider?.cloud_openai).toBe('model-a');

    // Rerender with updated settings, switch to Soniox and back to OpenAI - selection should persist
    const updated = { ...baseSettings, ...last, asr_models_by_provider: { ...(last.asr_models_by_provider || {}), cloud_openai: 'model-a' } };
    rerender(
      <SettingsView
        settings={updated}
        onSaveSettings={onSaveSettings}
        onSetSecret={onSetSecret}
        {...baseProps}
        secretStatus={{ openai_api_key: true, soniox_api_key: true } as any}
      />
    );

    fireEvent.click(screen.getByRole('button', { name: 'Soniox' }));
    fireEvent.click(screen.getByRole('button', { name: 'OpenAI' }));
    const select2 = screen.getByLabelText('使用モデル') as HTMLSelectElement;
    expect(select2.value).toBe('model-a');

    // Auto-fetch after saving API key
    const input = screen.getByPlaceholderText('保存済み（更新する場合のみ入力）');
    fireEvent.change(input, { target: { value: 'sk-test' } });
    fireEvent.click(screen.getByRole('button', { name: '保存' }));
    await waitFor(() => expect(onSetSecret).toHaveBeenCalledWith('openai_api_key', 'sk-test'));
    await waitFor(() => expect(apiListCloudAsrModels).toHaveBeenCalledWith('cloud_openai'));
  });

});
