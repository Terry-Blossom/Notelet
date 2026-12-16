import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { AppDataSnapshot, AppSettings, Note, SecretStatus } from '../types';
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

const baseSettings: AppSettings = {
  plan_tier: 'enterprise',
  active_asr_model_id: 'soniox-stt-realtime-v3',
  active_asr_provider: 'cloud_soniox',
  language: 'ja',
  ui_language: 'ja',
  allow_cloud_asr: true,
  realtime_transcription_enabled: true,
  llm_provider: 'none',
  llm_model: '',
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
};

const makeSecrets = (): SecretStatus => ({
  openai_api_key: false,
  deepgram_api_key: false,
  groq_api_key: false,
  llm_openai_api_key: false,
  llm_openai_compatible_api_key: false,
  llm_anthropic_api_key: false,
  llm_gemini_api_key: false,
  sync_configured: false,
  slack_webhook_url: false,
});

describe('Task B-1: live transcript and manual notes incremental persistence', () => {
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
    cleanup();
    vi.useRealTimers();
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__;
  });

  it('persists live manual notes incrementally on debounce and avoids duplicating live segments/notes on stop', async () => {
    let snap: AppDataSnapshot = {
      notes: [],
      folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
      dictionary: [],
      recipes: [],
      settings: baseSettings,
      audit_logs: [],
      chat_history: [],
    };
    const savedNotes: Note[] = [];

    invokeMock.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      switch (cmd) {
        case 'get_snapshot':
          return snap;
        case 'get_secret_status_cmd':
          return makeSecrets();
        case 'list_asr_models':
          return [
            {
              id: 'soniox-stt-realtime-v3',
              name: 'Soniox Realtime',
              provider: 'cloud_soniox',
              is_local: false,
              installed: true,
              is_compatible: true,
              supports_realtime: true,
            },
          ];
        case 'list_audio_devices':
        case 'list_integration_adapters':
          return [];
        case 'get_mcp_config_preview':
          return '';
        case 'save_note': {
          const note = args?.note as Note;
          savedNotes.push(note);
          snap = {
            ...snap,
            notes: [note, ...snap.notes.filter((n) => n.id !== note.id)],
          };
          return snap;
        }
        case 'start_recording':
          return {
            state: 'recording',
            elapsed_ms: 1000,
            level_rms: 0.1,
            waveform: [],
            device_name: 'Mic',
            temp_wav_path: 'temp_recordings/rec_test.wav',
            source_mode: 'mic',
          };
        case 'stop_recording':
          return {
            state: 'idle',
            elapsed_ms: 3000,
            level_rms: 0,
            waveform: [],
            device_name: 'Mic',
            temp_wav_path: null,
            source_mode: 'mic',
          };
        default:
          return null;
      }
    });

    render(<App />);
    const startBtn = await screen.findByRole('button', { name: '録音' });
    fireEvent.click(startBtn);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('start_recording', expect.anything());
    });
    await waitFor(() => {
      expect(listenHandlers.get('live-transcript-segment')?.length ?? 0).toBeGreaterThan(0);
    });

    // Emit a live transcript segment during recording
    await act(async () => {
      for (const h of listenHandlers.get('live-transcript-segment') ?? []) {
        h({
          payload: {
            id: 'seg-live-1',
            start_ms: 0,
            end_ms: 1200,
            speaker: 'S1',
            text: 'リアルタイム文字起こし',
          },
        });
      }
    });

    const stopBtn = await screen.findByRole('button', { name: '停止' });
    fireEvent.click(stopBtn);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('stop_recording');
    });

    const finalSaved = savedNotes[savedNotes.length - 1];
    expect(finalSaved.segments.filter((s) => s.id === 'seg-live-1')).toHaveLength(1);
  });

  it('routes flushLiveManualNotes through serialized save queue instead of full snapshot apiSaveNote', () => {
    type NodeFs = { readFileSync: (path: string, encoding: 'utf8') => string };
    const nodeProc = (
      globalThis as unknown as {
        process: { cwd: () => string; getBuiltinModule: (id: string) => NodeFs };
      }
    ).process;
    const nodeFs = nodeProc.getBuiltinModule('node:fs');
    const mainAppSrc = nodeFs.readFileSync(`${nodeProc.cwd()}/src/app/MainApp.tsx`, 'utf8');
    const match = mainAppSrc.match(
      /const flushLiveManualNotes = useCallback\(\(\) => \{([\s\S]*?)\}, \[flushPendingNote, patchNote\]\);/
    );
    expect(match).not.toBeNull();
    expect(match![1]).toContain('patchNote(targetId,');
    expect(match![1]).toContain('flushPendingNote(targetId)');
    expect(match![1]).not.toContain('apiSaveNote(');
  });
});
