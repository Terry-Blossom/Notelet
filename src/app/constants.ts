import {
  AppSettings,
  AudioCaptureCapabilities,
  DEFAULT_SUMMARY_PRESETS,
  RecordingStatus,
} from '../types';

export type NavView =
  | 'home'
  | 'chat'
  | 'notes'
  | 'upload'
  | 'dictionary'
  | 'integrations'
  | 'recording'
  | 'editor'
  | 'settings';

export const FALLBACK_SETTINGS: AppSettings = {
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
  participant_notice_text: 'この会話はメモ作成のために録音・文字起こしを行っています。',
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
};

export const DEFAULT_AUDIO_CAPTURE_CAPABILITIES: AudioCaptureCapabilities = {
  supports_system_audio: true,
  android_api_level: null,
  unsupported_reason: null,
};

export const INITIAL_RECORDING_STATUS: RecordingStatus = {
  state: 'idle',
  elapsed_ms: 0,
  level_rms: 0,
  waveform: new Array(48).fill(0),
  device_name: '',
  source_mode: 'mic',
  is_silent_warning: false,
  error_message: null,
  recovery_hint: null,
  temp_wav_path: null,
};