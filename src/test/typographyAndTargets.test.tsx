import { describe, expect, it, vi } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/react';
import { NoteRecordingPill } from '../components/note-editor/NoteRecordingPill';
import { NoteTranscriptPanel } from '../components/note-editor/NoteTranscriptPanel';
import { NoteSummaryPanel } from '../components/note-editor/NoteSummaryPanel';
import { HomeView } from '../components/HomeView';
import { HistoryView } from '../components/HistoryView';
import { createEmptyNote } from '../lib/format';
import { AppSettings, DEFAULT_SUMMARY_PRESETS, Folder, Note } from '../types';

type NodeFs = { readFileSync: (path: URL, encoding: 'utf8') => string };
const nodeFs = (
  globalThis as unknown as { process: { getBuiltinModule: (id: string) => NodeFs } }
).process.getBuiltinModule('node:fs');

const readSrc = (rel: string): string =>
  nodeFs.readFileSync(new URL(rel, import.meta.url), 'utf8');

const tokensCss = readSrc('../styles/tokens.css');
const baseCss = readSrc('../styles/base.css');
const mobileCss = readSrc('../styles/mobile.css');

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

function parsePx(css: string, varName: string): number {
  const m = css.match(new RegExp(`${varName}\\s*:\\s*(\\d+)px`));
  return m ? Number(m[1]) : 0;
}

describe('#109: Type scale, spacing, control target sizes & inline style migration', () => {
  it('defines type scale, spacing, and control size tokens in tokens.css', () => {
    expect(parsePx(tokensCss, '--text-xs')).toBe(12);
    expect(parsePx(tokensCss, '--text-sm')).toBe(13);
    expect(parsePx(tokensCss, '--text-base')).toBe(14);
    expect(parsePx(tokensCss, '--text-reading')).toBe(15);
    expect(parsePx(tokensCss, '--text-lg')).toBe(18);
    expect(parsePx(tokensCss, '--text-xl')).toBe(24);

    expect(tokensCss).toContain('--space-inline:');
    expect(tokensCss).toContain('--space-stack:');
    expect(tokensCss).toContain('--space-card:');
    expect(tokensCss).toContain('--space-section:');

    expect(parsePx(tokensCss, '--control-sm')).toBeGreaterThanOrEqual(32);
    expect(parsePx(tokensCss, '--control-md')).toBeGreaterThanOrEqual(36);
    expect(parsePx(tokensCss, '--control-lg')).toBeGreaterThanOrEqual(44);
    expect(parsePx(tokensCss, '--control-icon')).toBeGreaterThanOrEqual(32);

    // Touch devices scale up to >= 44px
    const coarseBlock = tokensCss.match(/@media\s*\(pointer:\s*coarse\)\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expect(parsePx(coarseBlock, '--control-sm')).toBeGreaterThanOrEqual(44);
    expect(parsePx(coarseBlock, '--control-md')).toBeGreaterThanOrEqual(44);
    expect(parsePx(coarseBlock, '--control-icon')).toBeGreaterThanOrEqual(44);
  });

  it('ensures mobile layout sets >= 44px tap target tokens and removes sub-12px nav text', () => {
    const mobileBlock = mobileCss.match(/\.app-shell\.mobile\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expect(parsePx(mobileBlock, '--control-sm')).toBeGreaterThanOrEqual(44);
    expect(parsePx(mobileBlock, '--control-md')).toBeGreaterThanOrEqual(44);
    expect(parsePx(mobileBlock, '--control-icon')).toBeGreaterThanOrEqual(44);

    expect(mobileCss).not.toMatch(/font-size:\s*(10|11)px/);
    expect(baseCss).toContain('.btn-sm');
    expect(baseCss).toContain('.btn-md');
    expect(baseCss).toContain('.btn-icon');
  });

  it('removes 22px micro-buttons and 10px-11.5px inline font sizes from migrated views', () => {
    const targetFiles = [
      '../components/note-editor/NoteRecordingPill.tsx',
      '../components/note-editor/NoteTranscriptPanel.tsx',
      '../components/note-editor/NoteSummaryPanel.tsx',
      '../components/HomeView.tsx',
      '../components/HistoryView.tsx',
    ];
    for (const rel of targetFiles) {
      const src = readSrc(rel);
      expect(src, `${rel} should not have micro button heights`).not.toMatch(/height:\s*['"]?(20|22|24|26)px/);
      expect(src, `${rel} should not have sub-12px font sizes`).not.toMatch(/fontSize:\s*['"]?(10|11(\.5)?)px/);
    }
  });

  it('renders NoteRecordingPill, NoteTranscriptPanel, and NoteSummaryPanel controls with standardized classes', () => {
    const { container: pillContainer } = render(
      <NoteRecordingPill
        phase="completed"
        hasAudioPath
        isExternalRecording={false}
        levelRms={0}
        waveform={[]}
        timerMs={12000}
        isPlaying={false}
        playbackProgress={0.5}
        playbackRate={1.0}
        onRecordButtonClick={vi.fn()}
        onTogglePlayback={vi.fn()}
        onSkipAudioBy={vi.fn()}
        onCyclePlaybackRate={vi.fn()}
      />
    );
    const backBtn = pillContainer.querySelector('button[aria-label="5秒戻る"]') as HTMLButtonElement;
    const fwdBtn = pillContainer.querySelector('button[aria-label="5秒進む"]') as HTMLButtonElement;
    const rateBtn = pillContainer.querySelector('button[aria-label="再生速度を切り替え"]') as HTMLButtonElement;
    expect(backBtn.className).toContain('btn-sm');
    expect(fwdBtn.className).toContain('btn-sm');
    expect(rateBtn.className).toContain('btn-sm');
    expect(backBtn.style.height).toBe('');
    expect(fwdBtn.style.height).toBe('');

    const { container: txContainer } = render(
      <NoteTranscriptPanel
        segments={[{ id: 's1', start_ms: 0, end_ms: 3000, text: 'テスト発話です', speaker: '' }]}
        activeSegId={null}
        isRecording={false}
        isCompleted
        editingSegId={null}
        editingSegText=""
        onStartEdit={vi.fn()}
        onChangeEditText={vi.fn()}
        onCommitEdit={vi.fn()}
        onCancelEdit={vi.fn()}
        onTogglePlayback={vi.fn()}
        onPlayFromMs={vi.fn()}
        onAddDictionaryTerm={vi.fn()}
        onNotify={vi.fn()}
        highlightSearchText={(text) => text}
      />
    );
    const editBtn = txContainer.querySelector('button[title="この発言を編集"]') as HTMLButtonElement;
    const dictBtn = txContainer.querySelector('button[title="選択テキストまたは単語を辞書に追加"]') as HTMLButtonElement;
    expect(editBtn.className).toContain('btn-icon');
    expect(dictBtn.className).toContain('btn-icon');
    expect(editBtn.style.height).toBe('');

    const note: Note = {
      ...createEmptyNote('personal'),
      id: 'n1',
      title: '定例ミーティング',
      summary: '要約本文',
      summary_history: [
        { id: 'rev1', summary: '旧要約', created_at: '2026-01-10T10:00:00.000Z', model_label: 'gpt-4o-mini' },
      ],
    };
    const { container: sumContainer } = render(
      <NoteSummaryPanel
        note={note}
        effectiveNote={note}
        summaryPresets={DEFAULT_SUMMARY_PRESETS}
        selectedTemplateId="standard"
        setSelectedTemplateId={vi.fn()}
        suggestedPresetId={null}
        historyOpen
        setHistoryOpen={vi.fn()}
        compareRevisionId={null}
        setCompareRevisionId={vi.fn()}
        isSummarizing={false}
        onRunSummarize={vi.fn()}
        llmConfigured
        onUpdateNote={vi.fn()}
        onNotify={vi.fn()}
        aiError={null}
        onGoSettings={vi.fn()}
      />
    );
    const closeBtn = Array.from(sumContainer.querySelectorAll('button')).find(
      (b) => b.textContent?.trim() === '閉じる'
    ) as HTMLButtonElement;
    expect(closeBtn).toBeDefined();
    expect(closeBtn.className).toContain('btn-sm');
    expect(closeBtn.style.height).toBe('');
  });

  it('renders HomeView and HistoryView action buttons with standardized classes', () => {
    const folders: Folder[] = [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }];
    const note: Note = {
      ...createEmptyNote('personal'),
      id: 'n1',
      title: '週次定例',
      tags: ['重要'],
    };

    render(
      <HomeView
        settings={TEST_SETTINGS}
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
    const prevMonthBtn = screen.getByRole('button', { name: '前月' });
    expect(prevMonthBtn.className).toContain('btn-icon');
    expect(prevMonthBtn.style.height).toBe('');

    render(
      <HistoryView
        notes={[note]}
        folders={folders}
        onOpenNote={vi.fn()}
        onDeleteNote={vi.fn()}
      />
    );
    const deleteBtn = screen.getByRole('button', { name: '週次定例を削除' });
    expect(deleteBtn.className).toContain('btn-icon');
    fireEvent.click(deleteBtn);
    const confirmBtn = screen.getByRole('button', { name: '削除する' });
    expect(confirmBtn.className).toContain('btn-sm');
  });
});
