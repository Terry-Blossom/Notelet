import { afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/react';
import { HomeView } from '../components/HomeView';
import { HistoryView } from '../components/HistoryView';
import { SettingsView } from '../components/SettingsView';
import {
  createEmptyNote,
  getNoteDateGroup,
  getNotePreviewText,
  stripMarkdownForPreview,
} from '../lib/format';
import { setLocale } from '../i18n';
import { AppSettings, DEFAULT_SUMMARY_PRESETS, Folder, Note } from '../types';

type NodeFs = { readFileSync: (path: URL, encoding: 'utf8') => string };
const nodeFs = (
  globalThis as unknown as { process: { getBuiltinModule: (id: string) => NodeFs } }
).process.getBuiltinModule('node:fs');

const readSrc = (rel: string): string =>
  nodeFs.readFileSync(new URL(rel, import.meta.url), 'utf8');

const baseCss = readSrc('../styles/base.css');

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

describe('#110: Note list scannability & settings hierarchy', () => {
  it('strips raw Markdown syntax cleanly for note list previews', () => {
    const md = [
      '## 概要',
      '- **重要決定**: `v0.20` の[リリース計画](https://example.com)を確定',
      '> 次回までに *UI改善* を完了する',
    ].join('\n');

    const cleaned = stripMarkdownForPreview(md);
    expect(cleaned).not.toContain('##');
    expect(cleaned).not.toContain('**');
    expect(cleaned).not.toContain('`');
    expect(cleaned).not.toContain('https://example.com');
    expect(cleaned).toContain('概要');
    expect(cleaned).toContain('重要決定');
    expect(cleaned).toContain('リリース計画');
    expect(cleaned).toContain('UI改善');
  });

  it('renders clean 2-line previews without raw Markdown symbols in both HomeView and HistoryView', () => {
    const folders: Folder[] = [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }];
    const now = new Date();
    const yesterday = new Date(now.getTime() - 86_400_000);
    const oldDate = new Date(now.getTime() - 20 * 86_400_000);

    const notes: Note[] = [
      {
        ...createEmptyNote('personal'),
        id: 'n-pin',
        title: 'ピン留め議事録',
        pinned: true,
        summary: '## 概要\n**重要ポイント**を整理しました。',
        created_at: oldDate.toISOString(),
        notion_sync: {
          page_id: 'p1',
          page_url: 'https://notion.so/p1',
          database_id: 'db1',
          last_synced_at: now.toISOString(),
          status: 'synced',
          last_error: null,
        },
      },
      {
        ...createEmptyNote('personal'),
        id: 'n-today',
        title: '本日の定例',
        summary: '### 結論\n- **デザイン統一** を進める',
        created_at: now.toISOString(),
      },
      {
        ...createEmptyNote('personal'),
        id: 'n-yest',
        title: '昨日の打ち合わせ',
        summary: '`API` 仕様を共有しました',
        created_at: yesterday.toISOString(),
      },
    ];

    expect(getNoteDateGroup(notes[0], now)).toBe('pinned');
    expect(getNoteDateGroup(notes[1], now)).toBe('today');
    expect(getNoteDateGroup(notes[2], now)).toBe('yesterday');
    expect(getNotePreviewText(notes[0])).toBe('概要 重要ポイントを整理しました。');

    const { container: homeContainer, unmount } = render(
      <HomeView
        settings={TEST_SETTINGS}
        notes={notes}
        folders={folders}
        onOpenNote={vi.fn()}
        onCreateManualNote={vi.fn()}
        onSaveFolder={vi.fn()}
        onDeleteFolder={vi.fn()}
        onChatSpace={vi.fn()}
        onGoSettings={vi.fn()}
      />
    );

    // Date groups rendered in HomeView
    expect(screen.getByRole('group', { name: 'ピン留め' })).toBeInTheDocument();
    expect(screen.getByRole('group', { name: '今日' })).toBeInTheDocument();
    expect(screen.getByRole('group', { name: '昨日' })).toBeInTheDocument();

    // No raw markdown symbols in excerpts & no nested buttons
    const homeExcerpts = Array.from(homeContainer.querySelectorAll('.note-list-excerpt'));
    expect(homeExcerpts.length).toBe(3);
    for (const el of homeExcerpts) {
      expect(el.textContent).not.toMatch(/##|\*\*|`/);
    }
    expect(homeContainer.querySelectorAll('button button').length).toBe(0);
    unmount();

    const { container: histContainer } = render(
      <HistoryView
        notes={notes}
        folders={folders}
        onOpenNote={vi.fn()}
        onDeleteNote={vi.fn()}
      />
    );
    const histExcerpts = Array.from(histContainer.querySelectorAll('.history-row-excerpt'));
    expect(histExcerpts.length).toBe(3);
    for (const el of histExcerpts) {
      expect(el.textContent).not.toMatch(/##|\*\*|`/);
    }
    expect(histContainer.querySelectorAll('.note-list-title').length).toBe(3);
    expect(histContainer.querySelectorAll('.note-list-meta').length).toBe(3);

    // Verify 2-line clamp & upgraded typography in base.css
    const titleBlock = baseCss.match(/\.note-list-title\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expect(titleBlock).toContain('font-weight: 600');
    expect(titleBlock).toContain('var(--text-reading)');

    const excerptBlock = baseCss.match(/\.note-list-excerpt\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expect(excerptBlock).toContain('-webkit-line-clamp: 2');
  });

  it('separates basic and collapsible advanced settings across SettingsView tabs and upgrades mic level meter', () => {
    const { container } = render(
      <SettingsView
        settings={TEST_SETTINGS}
        models={[]}
        secretStatus={null}
        downloadProgress={{}}
        updateProgress={null}
        onSaveSettings={vi.fn()}
        onDownloadModel={vi.fn()}
        onInstallRuntime={vi.fn()}
        onCheckUpdate={vi.fn()}
        onInstallUpdate={vi.fn()}
        onSetSecret={vi.fn()}
        onExportAll={vi.fn()}
        onPurgeAll={vi.fn()}
      />
    );

    // ASR tab: Basic settings visible, Advanced settings inside collapsed <details>
    expect(screen.getByText('基本設定')).toBeInTheDocument();
    const asrAdvanced = container.querySelector('details.settings-advanced') as HTMLDetailsElement | null;
    expect(asrAdvanced).not.toBeNull();
    expect(asrAdvanced?.open).toBe(false);
    expect(asrAdvanced?.textContent).toContain('高度な音声・認識設定');

    // LLM tab: Provider setup top, custom prompt / presets inside collapsed <details>
    fireEvent.click(screen.getByRole('button', { name: 'エージェント (LLM)' }));
    const llmAdvanced = container.querySelector('details.settings-advanced') as HTMLDetailsElement | null;
    expect(llmAdvanced).not.toBeNull();
    expect(llmAdvanced?.open).toBe(false);
    expect(llmAdvanced?.textContent).toContain('高度な AI カスタマイズ');

    // Shortcuts & general tab: Appearance & language top, reminders/silence skip inside collapsed <details>
    fireEvent.click(screen.getByRole('button', { name: 'ショートカット・再生' }));
    const prefAdvanced = container.querySelector('details.settings-advanced') as HTMLDetailsElement | null;
    expect(prefAdvanced).not.toBeNull();
    expect(prefAdvanced?.open).toBe(false);
    expect(prefAdvanced?.textContent).toContain('高度な再生・通知設定');

    // Storage tab: Storage usage & Notion viewer top, encryption/backup/reset inside collapsed <details>
    fireEvent.click(screen.getByRole('button', { name: 'ストレージ' }));
    const storageAdvanced = container.querySelector('details.settings-advanced') as HTMLDetailsElement | null;
    expect(storageAdvanced).not.toBeNull();
    expect(storageAdvanced?.open).toBe(false);
    expect(storageAdvanced?.textContent).toContain('高度なデータ管理');

    // Mic meter height >= 10px with threshold indicator in base.css
    const meterBlock = baseCss.match(/\.mic-level-meter\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    const meterHeight = Number(meterBlock.match(/height:\s*(\d+)px/)?.[1] ?? 0);
    expect(meterHeight).toBeGreaterThanOrEqual(10);
    expect(baseCss).toContain('.mic-level-threshold');
  });

  it('renders HomeView date group headings in English when locale is en', () => {
    setLocale('en');
    const folders: Folder[] = [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }];
    const now = new Date();
    const notes: Note[] = [
      {
        ...createEmptyNote('personal'),
        id: 'n-en-1',
        title: 'Morning Standup',
        summary: '## Notes\n**All green**',
        created_at: now.toISOString(),
      },
    ];

    render(
      <HomeView
        settings={{ ...TEST_SETTINGS, ui_language: 'en' }}
        notes={notes}
        folders={folders}
        onOpenNote={vi.fn()}
        onCreateManualNote={vi.fn()}
        onSaveFolder={vi.fn()}
        onDeleteFolder={vi.fn()}
        onChatSpace={vi.fn()}
        onGoSettings={vi.fn()}
      />
    );

    expect(screen.getByRole('group', { name: 'Today' })).toBeInTheDocument();
    expect(screen.getByText('Notes All green')).toBeInTheDocument();
  });
});
