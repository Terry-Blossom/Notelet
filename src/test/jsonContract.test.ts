import { describe, expect, it } from 'vitest';
import { AppSettings } from '../types';
import libRs from '../../src-tauri/src/lib.rs?raw';

const baseSettings = {
  plan_tier: 'enterprise',
  active_asr_model_id: '',
  active_asr_provider: 'local_whisper',
  language: 'ja',
  ui_language: 'ja',
  allow_cloud_asr: false,
  llm_provider: 'none',
  llm_model: '',
  llm_endpoint: '',
  record_shortcut: '',
  voice_typing_shortcut: '',
  delete_audio_after_transcribe: false,
  encrypt_retained_audio: false,
  retention_days: 0,
  participant_notice_enabled: false,
  participant_notice_text: '',
  admin_enforced_notice: false,
  opt_out_model_training: false,
  org_opt_out_model_training: false,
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
  asr_custom_endpoint: '',
} satisfies AppSettings;

describe('TS/Rust settings JSON contract', () => {
  it('includes asr_custom_endpoint in the frontend settings shape', () => {
    expect(Object.keys(baseSettings)).toContain('asr_custom_endpoint');
  });

  it('keeps Rust app_settings contract list aligned with frontend field', () => {
    expect(libRs).toContain('"asr_custom_endpoint"');
  });
});