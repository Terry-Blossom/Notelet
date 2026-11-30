import { afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/react';
import { NoteEditorView } from '../components/NoteEditorView';
import { createEmptyNote } from '../lib/format';
import { setLocale } from '../i18n';
import { AppSettings, DEFAULT_SUMMARY_PRESETS, Folder, Note } from '../types';

type NodeFs = { readFileSync: (path: URL, encoding: 'utf8') => string };
const nodeFs = (
  globalThis as unknown as { process: { getBuiltinModule: (id: string) => NodeFs } }
).process.getBuiltinModule('node:fs');

const readSrc = (rel: string): string =>
  nodeFs.readFileSync(new URL(rel, import.meta.url), 'utf8');

const tokensCss = readSrc('../styles/tokens.css');
const baseCss = readSrc('../styles/base.css');
const noteScreenCss = readSrc('../styles/note-screen.css');

const TEST_SETTINGS: AppSettings = {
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

afterEach(() => {
  setLocale('ja');
});

function renderEditor(noteOverrides: Partial<Note> = {}, locale: 'ja' | 'en' = 'ja') {
  setLocale(locale);
  const folders: Folder[] = [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }];
  const note: Note = {
    ...createEmptyNote('personal'),
    id: 'n-read-1',
    title: '週次プロダクト定例',
    participants: ['佐藤', '鈴木'],
    segments: [
      {
        id: 's1',
        start_ms: 0,
        end_ms: 4000,
        text: 'NoteletArchitecture の設計レビューを始めます。NoteletArchitecture は重要です。',
        speaker: '',
      },
      {
        id: 's2',
        start_ms: 4000,
        end_ms: 8000,
        text: '次のスプリントで可読性を改善します。',
        speaker: '',
      },
    ],
    ...noteOverrides,
  };

  return render(
    <NoteEditorView
      note={note}
      folders={folders}
      settings={{ ...TEST_SETTINGS, ui_language: locale }}
      recipes={[]}
      secretStatus={null}
      transcribing={false}
      transcribeError={null}
      onUpdateNote={vi.fn()}
      onCopyText={vi.fn().mockResolvedValue(undefined)}
      onPastePrepare={vi.fn().mockResolvedValue(undefined)}
      onSaveToNotion={vi.fn().mockResolvedValue(undefined)}
      onSummarize={vi.fn().mockResolvedValue(undefined)}
      onDraftFollowup={vi.fn().mockResolvedValue('')}
      onRunRecipe={vi.fn().mockResolvedValue('')}
      onSaveRecipe={vi.fn().mockResolvedValue(undefined)}
      onChatNote={vi.fn().mockResolvedValue({ answer: '', citations: [] })}
      onShareSlack={vi.fn().mockResolvedValue(undefined)}
      onSendWebhook={vi.fn().mockResolvedValue(undefined)}
      onAddDictionaryTerm={vi.fn().mockResolvedValue(undefined)}
      onGoSettings={vi.fn()}
    />
  );
}

describe('#108: NoteEditor readability, progressive disclosure & zero layout shift', () => {
  it('unifies reading line width to 680-720px and aligns sidebar width across main and editor views', () => {
    const readingMatch = tokensCss.match(/--reading-max-width:\s*(\d+)px/);
    expect(readingMatch).not.toBeNull();
    const readingWidth = Number(readingMatch?.[1]);
    expect(readingWidth).toBeGreaterThanOrEqual(680);
    expect(readingWidth).toBeLessThanOrEqual(720);

    expect(noteScreenCss).not.toContain('max-width: 840px');
    expect(noteScreenCss).toMatch(/\.note-transcript-list\s*\{[\s\S]*max-width:\s*var\(--reading-max-width\)/);
    expect(noteScreenCss).toMatch(/\.note-notes-tab\s*\{[\s\S]*max-width:\s*var\(--reading-max-width\)/);
    expect(noteScreenCss).toMatch(/\.note-main\s*\{[\s\S]*padding:\s*clamp\(/);

    expect(tokensCss).toContain('--sidebar-width:');
    expect(baseCss).toMatch(/\.sidebar\s*\{[\s\S]*width:\s*var\(--sidebar-width\)/);
    expect(noteScreenCss).toMatch(/\.note-sidebar\s*\{[\s\S]*width:\s*var\(--sidebar-width\)/);
  });

  it('prevents layout shift on playing transcript turn and floating toast notifications', () => {
    const baseTurnBlock = noteScreenCss.match(/\.note-turn\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expect(baseTurnBlock).toMatch(/padding:\s*8px 12px/);
    expect(baseTurnBlock).toMatch(/margin-inline:\s*-12px/);
    expect(baseTurnBlock).toMatch(/border-left:\s*3px solid transparent/);

    const playingBlock = noteScreenCss.match(/\.note-turn\.playing\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expect(playingBlock).not.toContain('padding');
    expect(playingBlock).not.toContain('margin');
    expect(playingBlock).toContain('border-left-color');

    const toastBlock = noteScreenCss.match(/\.note-toast\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expect(toastBlock).toMatch(/position:\s*fixed/);

    // Hover/focus reveal for transcript actions
    const actionsBlock = noteScreenCss.match(/\.note-turn-actions\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expect(actionsBlock).toMatch(/opacity:\s*0/);
    expect(noteScreenCss).toContain('.note-turn:hover .note-turn-actions');
    expect(noteScreenCss).toContain('.note-turn:focus-within .note-turn-actions');
  });

  it('collapses secondary metadata (participants, calendar, ASR model) behind Details toggle in ja and en', () => {
    const { unmount } = renderEditor({}, 'ja');
    expect(screen.queryByText('予定紐付け')).not.toBeInTheDocument();
    expect(screen.queryByText(/佐藤/)).not.toBeInTheDocument();

    const detailsBtn = screen.getByRole('button', { name: '詳細' });
    expect(detailsBtn).toHaveAttribute('aria-expanded', 'false');
    fireEvent.click(detailsBtn);
    expect(detailsBtn).toHaveAttribute('aria-expanded', 'true');
    expect(screen.getByText('予定紐付け')).toBeInTheDocument();
    expect(screen.getByText(/佐藤/)).toBeInTheDocument();
    expect(screen.getByText('whisper-small')).toBeInTheDocument();
    unmount();

    renderEditor({}, 'en');
    const enDetailsBtn = screen.getByRole('button', { name: 'Details' });
    fireEvent.click(enDetailsBtn);
    expect(screen.getByText('Link event')).toBeInTheDocument();
    expect(screen.getByText(/Participants:/)).toBeInTheDocument();
  });

  it('consolidates transcript exports into a dropdown and allows collapsing/dismissing dictionary suggestions', () => {
    renderEditor({}, 'ja');

    // Individual export format buttons are hidden until dropdown is opened
    expect(screen.queryByRole('menuitem', { name: /SRT/ })).not.toBeInTheDocument();
    const exportBtn = screen.getByRole('button', { name: '文字起こしをエクスポート' });
    fireEvent.click(exportBtn);
    expect(screen.getByRole('menuitem', { name: /SRT/ })).toBeInTheDocument();
    expect(screen.getByRole('menuitem', { name: /WebVTT/ })).toBeInTheDocument();
    expect(screen.getByRole('menuitem', { name: /\.txt/ })).toBeInTheDocument();
    expect(screen.getByRole('menuitem', { name: /\.md/ })).toBeInTheDocument();

    // Dictionary candidates start collapsed and can be expanded or dismissed
    const dictToggle = screen.getByRole('button', { name: /辞書候補 \(/ });
    expect(dictToggle).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByText('+ NoteletArchitecture')).not.toBeInTheDocument();
    fireEvent.click(dictToggle);
    expect(screen.getByText('+ NoteletArchitecture')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: '辞書候補を閉じる' }));
    expect(screen.queryByRole('button', { name: /辞書候補 \(/ })).not.toBeInTheDocument();
  });

  it('renders toast notification as a fixed floating overlay when sharing/copying', async () => {
    const { container } = renderEditor({}, 'ja');
    fireEvent.click(screen.getByRole('button', { name: '共有' }));
    fireEvent.click(screen.getByRole('button', { name: 'Markdown形式でコピー' }));
    const toastEl = await screen.findByText('Markdown形式でコピーしました');
    expect(toastEl.closest('.note-toast')).not.toBeNull();
    expect(container.querySelector('.note-toast')).toHaveAttribute('role', 'status');
  });
});
