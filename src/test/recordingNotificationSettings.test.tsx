import { afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/react';
import { AppSettings, DEFAULT_SUMMARY_PRESETS } from '../types';
import { setLocale } from '../i18n';

const platformState = vi.hoisted(() => ({ android: true }));

vi.mock('../lib/platform', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/platform')>();
  return {
    ...actual,
    isAndroidRuntime: () => platformState.android,
  };
});

import { SettingsView } from '../components/SettingsView';

const baseSettings: AppSettings = {
  plan_tier: 'enterprise',
  active_asr_model_id: 'whisper-small',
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
  participant_notice_text: '',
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
  notion_viewer_mode: false,
  enable_gpu_asr: true,
  summary_presets: DEFAULT_SUMMARY_PRESETS,
  preferred_mic_device_id: null,
};

const renderSettings = (onSaveSettings = vi.fn().mockResolvedValue(undefined)) => {
  render(
    <SettingsView
      settings={baseSettings}
      models={[]}
      secretStatus={null}
      downloadProgress={{}}
      updateProgress={null}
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
  return onSaveSettings;
};

afterEach(() => {
  setLocale('ja');
  platformState.android = true;
});

describe('Android recording notification settings', () => {
  it('shows the lock-screen transcript toggle on Android and saves it', () => {
    const onSaveSettings = renderSettings();
    fireEvent.click(screen.getByRole('button', { name: '外観・通知' }));

    const toggle = screen.getByRole('checkbox', { name: /ロック画面に文字起こし内容を表示/ });
    expect(toggle).not.toBeChecked();
    fireEvent.click(toggle);
    expect(onSaveSettings).toHaveBeenCalledWith(
      expect.objectContaining({ show_transcript_on_lock_screen: true })
    );
  });

  it('translates the toggle into English', () => {
    setLocale('en');
    renderSettings();
    fireEvent.click(screen.getByRole('button', { name: 'Appearance & notifications' }));
    expect(
      screen.getByRole('checkbox', { name: /Show transcript on lock screen/ })
    ).toBeInTheDocument();
  });

  it('does not show the Android-only toggle on desktop', () => {
    platformState.android = false;
    renderSettings();
    fireEvent.click(screen.getByRole('button', { name: 'ショートカット・再生' }));
    expect(
      screen.queryByRole('checkbox', { name: /ロック画面に文字起こし内容を表示/ })
    ).not.toBeInTheDocument();
  });
});
