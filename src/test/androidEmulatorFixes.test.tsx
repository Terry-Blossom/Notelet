import { afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/react';
import { AppSettings, DEFAULT_SUMMARY_PRESETS, Folder, Note } from '../types';
import { setLocale, t } from '../i18n';
import { createEmptyNote, formatFolderName } from '../lib/format';
import { SettingsView } from '../components/SettingsView';
import { HomeView } from '../components/HomeView';
import { HistoryView } from '../components/HistoryView';
import { ChatView } from '../components/ChatView';
import { NoteEditorView } from '../components/NoteEditorView';

type NodeFs = { readFileSync: (path: URL, encoding: 'utf8') => string };
const nodeFs = (
  globalThis as unknown as { process: { getBuiltinModule: (id: string) => NodeFs } }
).process.getBuiltinModule('node:fs');

const readSrc = (rel: string): string =>
  nodeFs.readFileSync(new URL(rel, import.meta.url), 'utf8');

const baseCss = readSrc('../styles/base.css');
const mobileCss = readSrc('../styles/mobile.css');

const rule = (css: string, selector: string): string => {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const match = css.match(new RegExp(`(?:^|\\n)\\s*${escaped}\\s*\\{([^}]*)\\}`));
  expect(match, `${selector} rule should exist`).not.toBeNull();
  return match?.[1] ?? '';
};

const baseSettings: AppSettings = {
  plan_tier: 'enterprise',
  active_asr_model_id: 'soniox-stt-async-v4',
  active_asr_provider: 'cloud_soniox',
  language: 'ja',
  ui_language: 'en',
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

afterEach(() => {
  setLocale('ja');
});

describe('Android emulator fixes (safe-area, rotation, checkbox row, i18n, folder names)', () => {
  it('defines --android-safe-bottom and applies it across Android/mobile bottom surfaces', () => {
    const androidRoot = rule(mobileCss, 'html.android-runtime');
    expect(androidRoot).toMatch(
      /--android-safe-bottom:\s*max\(env\(safe-area-inset-bottom, 0px\), 24px\)/
    );

    const safeVar = /var\(--android-safe-bottom, env\(safe-area-inset-bottom, 0px\)\)/;
    expect(rule(mobileCss, 'html.android-runtime .sidebar')).toMatch(safeVar);
    expect(rule(mobileCss, 'html.android-runtime .main-area')).toMatch(safeVar);
    expect(rule(mobileCss, '.app-shell.mobile')).toMatch(/--mobile-tabbar-height:\s*calc\(56px \+ var\(--android-safe-bottom, env\(safe-area-inset-bottom, 0px\)\)\)/);
    expect(rule(mobileCss, '.mobile-tabbar')).toMatch(safeVar);
    expect(rule(mobileCss, '.mobile-more-sheet')).toMatch(safeVar);
    expect(rule(mobileCss, '.app-shell.mobile .settings-body')).toMatch(safeVar);
    expect(rule(mobileCss, '.app-shell.mobile .note-chat-fab')).toMatch(safeVar);
    expect(rule(mobileCss, '.app-shell.mobile .note-toast')).toMatch(safeVar);
    expect(rule(mobileCss, '.app-shell.mobile .note-composer-box')).toMatch(safeVar);
    expect(rule(mobileCss, '.app-shell.mobile .modal-panel')).toMatch(safeVar);
    expect(mobileCss).toMatch(
      /\.app-shell\.mobile\s+\.note-popover\.compact\s*\{[\s\S]*?var\(--android-safe-bottom, env\(safe-area-inset-bottom, 0px\)\)/
    );
  });

  it('sets explicit full width and box-sizing on settings modal backdrop/panel for rotation stability', () => {
    const desktopBackdrop = rule(baseCss, '.settings-modal-backdrop');
    expect(desktopBackdrop).toMatch(/width:\s*100%/);
    expect(desktopBackdrop).toMatch(/height:\s*100%/);
    expect(desktopBackdrop).toMatch(/box-sizing:\s*border-box/);

    const desktopPanel = rule(baseCss, '.settings-modal-panel');
    expect(desktopPanel).toMatch(/width:\s*100%/);
    expect(desktopPanel).toMatch(/box-sizing:\s*border-box/);

    const mobilePanel = rule(mobileCss, '.app-shell.mobile .settings-modal-panel');
    expect(mobilePanel).toMatch(/width:\s*100%/);
    expect(mobilePanel).toMatch(/box-sizing:\s*border-box/);
  });

  it('keeps the realtime transcription checkbox row aligned inline on mobile portrait', () => {
    const inlineRow = rule(mobileCss, '.app-shell.mobile .settings-row-inline');
    expect(inlineRow).toMatch(/flex-direction:\s*row/);
    expect(inlineRow).toMatch(/align-items:\s*center/);
    expect(inlineRow).toMatch(/justify-content:\s*space-between/);
    expect(inlineRow).toMatch(/flex-wrap:\s*nowrap/);

    const inlineControl = rule(mobileCss, '.app-shell.mobile .settings-row-inline .settings-row-control');
    expect(inlineControl).toMatch(/width:\s*auto/);
    expect(inlineControl).toMatch(/justify-content:\s*flex-end/);
  });

  it('translates the realtime transcription toggle label and description in English mode', () => {
    setLocale('en');
    render(
      <SettingsView
        settings={baseSettings}
        models={[]}
        secretStatus={null}
        downloadProgress={{}}
        updateProgress={null}
        onSaveSettings={vi.fn().mockResolvedValue(undefined)}
        onDownloadModel={vi.fn()}
        onInstallRuntime={vi.fn()}
        onCheckUpdate={vi.fn()}
        onInstallUpdate={vi.fn()}
        onSetSecret={vi.fn()}
        onExportAll={vi.fn()}
        onPurgeAll={vi.fn()}
      />
    );

    const checkbox = screen.getByLabelText(/Enable live transcription/) as HTMLInputElement;
    expect(checkbox).toBeInTheDocument();
    expect(checkbox.closest('.settings-row')).toHaveClass('settings-row-inline');
    expect(
      screen.getByText(
        'ON: Transcribe live over a single WebSocket session while recording (no duplicate upload when done). OFF: Transcribe once after recording stops.'
      )
    ).toBeInTheDocument();
    expect(t('リアルタイム文字起こしを有効にする')).toBe('Enable live transcription');
  });

  it('displays default folder names consistently in English across Home, History, Chat, and NoteEditor', () => {
    setLocale('en');
    const folders: Folder[] = [
      { id: 'personal', name: '一般', is_shared: false, permission: 'owner' },
      { id: 'meeting', name: '会議', is_shared: false, permission: 'owner' },
    ];
    const note: Note = {
      ...createEmptyNote('personal'),
      id: 'n-en-1',
      title: 'English Default Space Note',
      folder_id: 'personal',
    };

    expect(formatFolderName('一般')).toBe('General');
    expect(formatFolderName('会議')).toBe('Meeting');
    expect(formatFolderName('')).toBe('General');

    const { unmount: unmountHome } = render(
      <HomeView
        settings={baseSettings}
        notes={[note]}
        folders={folders}
        onOpenNote={vi.fn()}
        onCreateManualNote={vi.fn()}
        onSaveFolder={vi.fn()}
        onDeleteFolder={vi.fn()}
        onChatSpace={vi.fn()}
        onGoSettings={vi.fn()}
      />
    );
    expect(screen.getByRole('button', { name: 'General (1)' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Meeting (0)' })).toBeInTheDocument();
    unmountHome();

    const { unmount: unmountHistory } = render(
      <HistoryView
        notes={[note]}
        folders={folders}
        onOpenNote={vi.fn()}
        onDeleteNote={vi.fn()}
      />
    );
    expect(screen.getByRole('button', { name: 'General (1)' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Meeting (0)' })).toBeInTheDocument();
    expect(screen.getByText('General')).toBeInTheDocument();
    unmountHistory();

    const { unmount: unmountChat } = render(
      <ChatView
        notes={[note]}
        folders={folders}
        chatHistory={[]}
        settings={baseSettings}
        onChatAcrossNotes={vi.fn().mockResolvedValue({ answer: '', citations: [] })}
        onClearHistory={vi.fn().mockResolvedValue(undefined)}
        onOpenNote={vi.fn()}
        onGoSettings={vi.fn()}
      />
    );
    expect(screen.getByRole('button', { name: 'General (1)' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Meeting (0)' })).toBeInTheDocument();
    unmountChat();

    render(
      <NoteEditorView
        note={note}
        folders={folders}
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
      />
    );
    const folderPill = screen.getByRole('button', { name: 'General' });
    expect(folderPill).toBeInTheDocument();
    fireEvent.click(folderPill);
    expect(screen.getByRole('button', { name: 'Meeting' })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Personal' })).not.toBeInTheDocument();
  });
});
