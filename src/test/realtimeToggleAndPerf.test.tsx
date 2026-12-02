import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/react';
import { AppSettings, DEFAULT_SUMMARY_PRESETS, Note } from '../types';
import { NoteEditorView } from '../components/NoteEditorView';
import { NoteTranscriptPanel } from '../components/note-editor/NoteTranscriptPanel';
import { SettingsView } from '../components/SettingsView';

const baseSettings: AppSettings = {
  plan_tier: 'enterprise',
  active_asr_model_id: 'soniox-stt-async-v4',
  active_asr_provider: 'cloud_soniox',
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

const baseNote: Note = {
  id: 'note-rt-1',
  title: '会議テスト',
  created_at: '2026-12-01T10:00:00Z',
  updated_at: '2026-12-01T10:00:00Z',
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
  asr_model_id: 'soniox-stt-async-v4',
  asr_provider_label: 'Soniox',
  language: 'ja',
  diarization_supported: true,
  sync: { status: 'local', last_synced_at: null, error: null },
  audio_path: null,
  audio_encrypted: false,
  storage_mode: 'local',
};

describe('Realtime / Non-realtime toggle and UI performance optimizations', () => {
  it('toggles realtime vs non-realtime transcription from NoteEditorView switch', () => {
    const onToggle = vi.fn();
    const { rerender } = render(
      <NoteEditorView
        note={baseNote}
        settings={baseSettings}
        recipes={[]}
        transcribing={false}
        transcribeError={null}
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
        onToggleRealtimeTranscription={onToggle}
      />
    );

    const toggle = screen.getByRole('switch', { name: 'リアルタイム文字起こし切替' });
    expect(toggle.getAttribute('aria-checked')).toBe('true');
    expect(toggle.textContent).toContain('リアルタイム');

    fireEvent.click(toggle);
    expect(onToggle).toHaveBeenCalledWith(false);

    rerender(
      <NoteEditorView
        note={baseNote}
        settings={{ ...baseSettings, realtime_transcription_enabled: false }}
        recipes={[]}
        transcribing={false}
        transcribeError={null}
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
        onToggleRealtimeTranscription={onToggle}
      />
    );

    const toggleOff = screen.getByRole('switch', { name: 'リアルタイム文字起こし切替' });
    expect(toggleOff.getAttribute('aria-checked')).toBe('false');
    expect(toggleOff.textContent).toContain('録音後文字起こし');
  });

  it('renders recording bars using GPU transform scaleY instead of height reflow', () => {
    const { container } = render(
      <NoteEditorView
        note={baseNote}
        settings={baseSettings}
        recipes={[]}
        transcribing={false}
        transcribeError={null}
        recordingNoteId={baseNote.id}
        recordingStatus={{
          state: 'recording',
          source_mode: 'mic',
          elapsed_ms: 5000,
          level_rms: 0.4,
          waveform: [0.2, 0.4, 0.6, 0.3],
          device_name: 'Default Mic',
          is_silent_warning: false,
          error_message: null,
          recovery_hint: null,
          temp_wav_path: null,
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

    const bars = container.querySelectorAll<HTMLElement>('.note-meta-recording-bar');
    expect(bars.length).toBe(4);
    bars.forEach((bar) => {
      expect(bar.style.transform).toMatch(/^scaleY\(/);
      expect(bar.style.height).toBe('');
    });
  });

  it('toggles realtime_transcription_enabled in SettingsView ASR tab', () => {
    const onSaveSettings = vi.fn().mockResolvedValue(undefined);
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

    fireEvent.click(screen.getByRole('button', { name: /音声認識/ }));
    const checkbox = screen.getByLabelText(/リアルタイム文字起こしを有効にする/) as HTMLInputElement;
    expect(checkbox.checked).toBe(true);
    fireEvent.click(checkbox);
    expect(onSaveSettings).toHaveBeenCalledWith(
      expect.objectContaining({ realtime_transcription_enabled: false })
    );
  });

  it('windows long transcripts in NoteTranscriptPanel to 100 initial items', () => {
    const segments = Array.from({ length: 150 }, (_, idx) => ({
      id: `seg-${idx}`,
      start_ms: idx * 1000,
      end_ms: (idx + 1) * 1000,
      speaker: 'Speaker 1',
      text: `発言 ${idx}`,
    }));

    const { container } = render(
      <NoteTranscriptPanel
        segments={segments}
        isRecording={false}
        isCompleted={true}
        editingSegId={null}
        editingSegText=""
        onStartEdit={vi.fn()}
        onChangeEditText={vi.fn()}
        onCommitEdit={vi.fn()}
        onCancelEdit={vi.fn()}
        onAddDictionaryTerm={vi.fn().mockResolvedValue(undefined)}
        onNotify={vi.fn()}
        highlightSearchText={(text) => text}
      />
    );

    expect(container.querySelectorAll('.note-turn').length).toBe(100);
    const moreBtn = screen.getByRole('button', { name: /以前の文字起こしを表示（残り 50 件）/ });
    fireEvent.click(moreBtn);
    expect(container.querySelectorAll('.note-turn').length).toBe(150);
  });
});
