import { describe, expect, it, vi } from 'vitest';
import { render, fireEvent } from '@testing-library/react';
import { ChatView } from '../components/ChatView';
import { NoteEditorView } from '../components/NoteEditorView';
import { createEmptyNote } from '../lib/format';
import { AppSettings, ChatHistoryItem, Folder, Note } from '../types';

type NodeFs = { readFileSync: (path: URL, encoding: 'utf8') => string };
const nodeFs = (
  globalThis as unknown as { process: { getBuiltinModule: (id: string) => NodeFs } }
).process.getBuiltinModule('node:fs');

const readSrcFile = (rel: string): string =>
  nodeFs.readFileSync(new URL(rel, import.meta.url), 'utf8');

const tokensCss = readSrcFile('../styles/tokens.css');
const noteScreenCss = readSrcFile('../styles/note-screen.css');
const baseCss = readSrcFile('../styles/base.css');
const overlayCss = readSrcFile('../styles/overlay.css');
const mobileCss = readSrcFile('../styles/mobile.css');

const ALL_TS_FILES = import.meta.glob<string>(
  ['../**/*.ts', '../**/*.tsx', '!../test/**'],
  { query: '?raw', import: 'default', eager: true }
);
const ALL_SOURCE_FILES: Record<string, string> = {
  ...ALL_TS_FILES,
  '../styles/tokens.css': tokensCss,
  '../styles/note-screen.css': noteScreenCss,
  '../styles/base.css': baseCss,
  '../styles/overlay.css': overlayCss,
  '../styles/mobile.css': mobileCss,
};

type RGB = [number, number, number];

function parseColor(value: string, bg: RGB): RGB {
  const trimmed = value.trim().toLowerCase();
  if (trimmed.startsWith('#')) {
    const hex = trimmed.slice(1);
    const full = hex.length === 3 ? hex.split('').map((c) => c + c).join('') : hex;
    return [
      parseInt(full.slice(0, 2), 16),
      parseInt(full.slice(2, 4), 16),
      parseInt(full.slice(4, 6), 16),
    ];
  }
  const rgba = trimmed.match(/^rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)(?:\s*,\s*([\d.]+))?\s*\)$/);
  if (rgba) {
    const r = Number(rgba[1]);
    const g = Number(rgba[2]);
    const b = Number(rgba[3]);
    const a = rgba[4] !== undefined ? Number(rgba[4]) : 1;
    return [
      Math.round(r * a + bg[0] * (1 - a)),
      Math.round(g * a + bg[1] * (1 - a)),
      Math.round(b * a + bg[2] * (1 - a)),
    ];
  }
  throw new Error(`Unsupported color format: ${value}`);
}

function relativeLuminance([r, g, b]: RGB): number {
  const toLinear = (c: number) => {
    const s = c / 255;
    return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
  };
  return 0.2126 * toLinear(r) + 0.7152 * toLinear(g) + 0.0722 * toLinear(b);
}

function contrastRatio(fg: RGB, bg: RGB): number {
  const l1 = relativeLuminance(fg);
  const l2 = relativeLuminance(bg);
  const lighter = Math.max(l1, l2);
  const darker = Math.min(l1, l2);
  return (lighter + 0.05) / (darker + 0.05);
}

function parseBlockVars(css: string, selectorRegex: RegExp): Record<string, string> {
  const match = css.match(selectorRegex);
  if (!match) return {};
  const vars: Record<string, string> = {};
  for (const m of match[1].matchAll(/(--[a-zA-Z0-9_-]+)\s*:\s*([^;]+);/g)) {
    vars[m[1]] = m[2].trim();
  }
  return vars;
}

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
  summary_presets: [],
  preferred_mic_device_id: null,
};

describe('#107: Design token unification, WCAG AA contrast & dark-mode safety', () => {
  const lightVars = parseBlockVars(tokensCss, /:root\s*\{([\s\S]*?)\n\}/);
  const darkVars = {
    ...lightVars,
    ...parseBlockVars(tokensCss, /:root\[data-theme="dark"\]\s*\{([\s\S]*?)\n\}/),
  };

  it('defines every CSS custom property referenced across src/', () => {
    const definedVars = new Set<string>();
    for (const css of [tokensCss, noteScreenCss, baseCss, overlayCss, mobileCss]) {
      for (const m of css.matchAll(/(--[a-zA-Z0-9_-]+)\s*:/g)) {
        definedVars.add(m[1]);
      }
    }

    const undefinedRefs: string[] = [];
    for (const [file, content] of Object.entries(ALL_SOURCE_FILES)) {
      for (const m of content.matchAll(/var\(\s*(--[a-zA-Z0-9_-]+)/g)) {
        if (!definedVars.has(m[1])) {
          undefinedRefs.push(`${file}: ${m[1]}`);
        }
      }
    }

    expect(undefinedRefs).toEqual([]);
  });

  it('aliases all --ns-* tokens in note-screen.css to tokens.css and unifies focus-visible', () => {
    const nsBlock = parseBlockVars(noteScreenCss, /:root\s*\{([\s\S]*?)\n\}/);
    const nsKeys = Object.keys(nsBlock).filter((k) => k.startsWith('--ns-'));
    expect(nsKeys.length).toBeGreaterThanOrEqual(15);

    for (const key of nsKeys) {
      expect(nsBlock[key]).toMatch(/^var\(--[a-z0-9-]+\)$/);
    }

    expect(noteScreenCss).not.toContain(':root[data-theme="dark"]');
    expect(noteScreenCss).not.toMatch(/#[0-9a-fA-F]{3,8}/);
    expect(noteScreenCss).toContain('outline: 2px solid var(--accent);');
  });

  it('meets WCAG AA/AAA contrast ratios in both light and dark themes', () => {
    for (const [themeName, vars] of [
      ['light', lightVars],
      ['dark', darkVars],
    ] as const) {
      const canvas = parseColor(vars['--bg-canvas'], [255, 255, 255]);
      const subtle = parseColor(vars['--bg-subtle'], canvas);
      const muted = parseColor(vars['--bg-muted'], canvas);
      const elevated = parseColor(vars['--bg-elevated'], canvas);

      const textPrimary = parseColor(vars['--text-primary'], canvas);
      const textSecondary = parseColor(vars['--text-secondary'], canvas);
      const textMuted = parseColor(vars['--text-muted'], canvas);
      const textInverse = parseColor(vars['--text-inverse'], canvas);
      const accent = parseColor(vars['--accent'], canvas);
      const danger = parseColor(vars['--danger'], canvas);
      const success = parseColor(vars['--success'], canvas);
      const warning = parseColor(vars['--warning'], canvas);

      // Primary text: >= 7:1
      expect(contrastRatio(textPrimary, canvas), `${themeName} primary/canvas`).toBeGreaterThanOrEqual(7);
      expect(contrastRatio(textPrimary, muted), `${themeName} primary/muted`).toBeGreaterThanOrEqual(7);

      // Secondary & muted text: >= 4.5:1 across surfaces
      expect(contrastRatio(textSecondary, canvas), `${themeName} secondary/canvas`).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(textMuted, canvas), `${themeName} muted/canvas`).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(textMuted, subtle), `${themeName} muted/subtle`).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(textMuted, muted), `${themeName} muted/muted`).toBeGreaterThanOrEqual(4.5);

      // Accent & semantic text: >= 4.5:1
      expect(contrastRatio(accent, canvas), `${themeName} accent/canvas`).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(textInverse, accent), `${themeName} inverse/accent`).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(danger, canvas), `${themeName} danger/canvas`).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(success, canvas), `${themeName} success/canvas`).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(warning, canvas), `${themeName} warning/canvas`).toBeGreaterThanOrEqual(4.5);

      // Chat user bubble & search highlight: >= 4.5:1
      const chatUserBg = parseColor(vars['--chat-user-bg'], canvas);
      const chatUserText = parseColor(vars['--chat-user-text'], chatUserBg);
      expect(contrastRatio(chatUserText, chatUserBg), `${themeName} chat user bubble`).toBeGreaterThanOrEqual(4.5);

      const hlBg = parseColor(vars['--highlight-bg'], canvas);
      const hlText = parseColor(vars['--highlight-text'], hlBg);
      expect(contrastRatio(hlText, hlBg), `${themeName} search highlight`).toBeGreaterThanOrEqual(4.5);

      // Strong borders & waveform bars: >= 3:1
      const borderStrong = parseColor(vars['--border-strong'], canvas);
      expect(contrastRatio(borderStrong, canvas), `${themeName} border-strong`).toBeGreaterThanOrEqual(3);

      const waveIdle = parseColor(vars['--wave-idle'], elevated);
      expect(contrastRatio(waveIdle, elevated), `${themeName} wave-idle`).toBeGreaterThanOrEqual(3);
    }
  });

  it('removes hardcoded colors and undefined CSS variables from target components', () => {
    const targetFiles = [
      '../components/ChatView.tsx',
      '../components/NoteEditorView.tsx',
      '../components/GranolaImportCard.tsx',
      '../components/NoteWaveform.tsx',
      '../App.tsx',
    ];
    for (const key of targetFiles) {
      const src = ALL_SOURCE_FILES[key];
      expect(src, `${key} should exist`).toBeDefined();
      expect(src, `${key} should not contain hex colors`).not.toMatch(/#[0-9a-fA-F]{6}\b/);
      expect(src, `${key} should not reference undefined --bg-surface`).not.toContain('--bg-surface');
    }
  });

  it('renders ChatView user bubbles and NoteEditorView metadata icons with design tokens', () => {
    const folders: Folder[] = [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }];
    const note: Note = {
      ...createEmptyNote('personal'),
      id: 'n1',
      title: 'テスト議事録',
      created_at: '2026-01-10T10:00:00.000Z',
      updated_at: '2026-01-10T10:00:00.000Z',
    };
    const history: ChatHistoryItem[] = [
      {
        id: 'h1',
        space_id: null,
        question: '今日の決定事項は？',
        answer: 'デザインシステムを統一します。',
        citations: [],
        timestamp: '2026-01-10T10:05:00.000Z',
      },
    ];

    const { container: chatContainer } = render(
      <ChatView
        notes={[note]}
        folders={folders}
        chatHistory={history}
        settings={TEST_SETTINGS}
        onChatAcrossNotes={vi.fn()}
        onClearHistory={vi.fn()}
        onOpenNote={vi.fn()}
        onGoSettings={vi.fn()}
      />
    );
    const histBtn = chatContainer.querySelector('aside button[type="button"]:not([aria-label])') as HTMLButtonElement;
    fireEvent.click(histBtn);
    const userBubble = chatContainer.querySelector('.chat-bubble-user') as HTMLElement | null;
    expect(userBubble).not.toBeNull();
    expect(userBubble?.style.backgroundColor).toBe('');

    const { container: editorContainer } = render(
      <NoteEditorView
        note={note}
        folders={folders}
        settings={TEST_SETTINGS}
        recipes={[]}
        secretStatus={null}
        transcribing={false}
        transcribeError={null}
        onUpdateNote={vi.fn()}
        onCopyText={vi.fn()}
        onPastePrepare={vi.fn()}
        onSaveToNotion={vi.fn()}
        onSummarize={vi.fn()}
        onDraftFollowup={vi.fn()}
        onRunRecipe={vi.fn()}
        onSaveRecipe={vi.fn()}
        onChatNote={vi.fn()}
        onShareSlack={vi.fn()}
        onSendWebhook={vi.fn()}
        onAddDictionaryTerm={vi.fn()}
        onGoSettings={vi.fn()}
      />
    );
    const pillIcons = editorContainer.querySelectorAll('.note-meta-pill svg');
    expect(pillIcons.length).toBeGreaterThanOrEqual(3);
    for (const svg of Array.from(pillIcons)) {
      expect(svg.getAttribute('stroke')).not.toBe('#5F5F5F');
    }
  });
});
