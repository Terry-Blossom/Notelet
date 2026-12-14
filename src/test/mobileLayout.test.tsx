import { describe, it, expect, vi, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { App } from '../App';
import { NoteEditorView } from '../components/NoteEditorView';
import { HomeView } from '../components/HomeView';
import { IntegrationsView } from '../components/IntegrationsView';
import { createEmptyNote } from '../lib/format';
import {
  BREAKPOINT_DESKTOP,
  BREAKPOINT_MOBILE,
  BREAKPOINT_NARROW,
  COARSE_POINTER_QUERY,
  MOBILE_LAYOUT_QUERY,
  MOBILE_NARROW_QUERY,
  detectMobileLayout,
} from '../lib/platform';
import { setLocale } from '../i18n';
import { AppSettings, DEFAULT_SUMMARY_PRESETS, Folder, Note } from '../types';

type NodeFs = { readFileSync: (path: URL, encoding: 'utf8') => string };
const nodeFs = (
  globalThis as unknown as { process: { getBuiltinModule: (id: string) => NodeFs } }
).process.getBuiltinModule('node:fs');

const readSrc = (rel: string): string =>
  nodeFs.readFileSync(new URL(rel, import.meta.url), 'utf8');

const mobileCss = readSrc('../styles/mobile.css');
const noteScreenCss = readSrc('../styles/note-screen.css');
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

const setMobileViewport = (mobile: boolean) => {
  Object.defineProperty(window, 'matchMedia', {
    writable: true,
    configurable: true,
    value: (query: string) => ({
      matches: mobile && query === MOBILE_LAYOUT_QUERY,
      media: query,
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }),
  });
};

afterEach(() => {
  setMobileViewport(false);
  setLocale('ja');
});

describe('mobile portrait layout', () => {
  it('shows bottom tab bar instead of sidebar in portrait', () => {
    setMobileViewport(true);
    render(<App />);
    expect(screen.getByRole('button', { name: 'その他' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: '録音を開始' })).toBeInTheDocument();
    // サイドバー専用のナビは非表示
    expect(screen.queryByRole('button', { name: 'アップロード' })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: '辞書' })).not.toBeInTheDocument();
  });

  it('opens upload/dictionary/integrations/settings from the more sheet', () => {
    setMobileViewport(true);
    render(<App />);
    fireEvent.click(screen.getByRole('button', { name: 'その他' }));
    expect(screen.getByRole('dialog', { name: 'その他のメニュー' })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'アップロード' }));
    expect(screen.queryByRole('dialog', { name: 'その他のメニュー' })).not.toBeInTheDocument();
  });

  it('opens the settings screen in a stacked portrait layout', async () => {
    setMobileViewport(true);
    render(<App />);
    fireEvent.click(screen.getByRole('button', { name: 'その他' }));
    fireEvent.click(screen.getByRole('button', { name: '設定' }));
    expect(await screen.findByRole('dialog', { name: '設定' })).toBeInTheDocument();
    // モバイルではタブ列と本文を縦積みにする（row のままだと本文が押し出される）
    await waitFor(() => {
      expect(document.querySelector('.settings-layout')).not.toBeNull();
    });
  });

  it('keeps the desktop sidebar in landscape', () => {
    setMobileViewport(false);
    render(<App />);
    expect(screen.getByRole('button', { name: 'アップロード' })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'その他' })).not.toBeInTheDocument();
  });

  it('applies mobile shell class and renders chat and settings in portrait', async () => {
    setMobileViewport(true);
    const { container } = render(<App />);
    expect(container.querySelector('.app-shell.mobile')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'チャット' }));
    await waitFor(() => {
      expect(container.querySelector('.chat-split')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'その他' }));
    fireEvent.click(screen.getByRole('button', { name: '設定' }));
    await waitFor(() => {
      expect(container.querySelector('.settings-modal-panel')).toBeInTheDocument();
    });
  });
});

describe('#111: responsive breakpoints & .note-tablist selector alignment', () => {
  it('targets .note-tablist (not .note-tabs) with horizontal scroll and has no !important in mobile.css', () => {
    expect(mobileCss).not.toContain('.note-tabs');
    expect(mobileCss).toContain('.app-shell.mobile .note-tablist');
    expect(mobileCss).toMatch(/\.app-shell\.mobile\s+\.note-tablist\s*\{[\s\S]*overflow-x:\s*auto/);
    expect(mobileCss).not.toContain('!important');
  });

  it('unifies responsive breakpoints to 640px / 900px / 1200px across base.css and note-screen.css', () => {
    expect(BREAKPOINT_MOBILE).toBe(640);
    expect(BREAKPOINT_NARROW).toBe(900);
    expect(BREAKPOINT_DESKTOP).toBe(1200);
    expect(MOBILE_LAYOUT_QUERY).toBe('(orientation: portrait) and (max-width: 900px)');

    // Legacy misaligned breakpoints removed
    expect(noteScreenCss).not.toContain('max-width: 1023px');
    expect(noteScreenCss).not.toContain('max-width: 767px');

    // Unified breakpoints present
    expect(noteScreenCss).toContain('@media (max-width: 1199px)');
    expect(noteScreenCss).toContain('@media (max-width: 900px)');
    expect(noteScreenCss).toContain('@media (max-width: 639px)');
    expect(baseCss).toContain('@media (max-width: 1199px)');
    expect(baseCss).toContain('@media (max-width: 900px)');
    expect(baseCss).toContain('@media (max-width: 639px)');
  });

  it('renders NoteEditorView .note-tablist and popovers cleanly in both ja and en locales without inline width overrides', () => {
    const folders: Folder[] = [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }];
    const note: Note = {
      ...createEmptyNote('personal'),
      id: 'n-resp-1',
      title: 'Quarterly Planning Review',
    };

    for (const locale of ['ja', 'en'] as const) {
      setLocale(locale);
      setMobileViewport(true);
      const { container, unmount } = render(
        <div className="app-shell mobile">
          <NoteEditorView
            note={note}
            folders={folders}
            settings={{ ...TEST_SETTINGS, ui_language: locale }}
            recipes={[]}
            secretStatus={null}
            transcribing={false}
            transcribeError={null}
            onUpdateNote={vi.fn()}
            onCopyText={vi.fn()}
            onPastePrepare={vi.fn()}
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
        </div>
      );

      const tablist = container.querySelector('.note-tablist');
      expect(tablist).not.toBeNull();
      expect(tablist?.querySelectorAll('.note-tab').length).toBe(3);

      // Open folder popover and verify no inline minWidth/width overrides mobile CSS
      const folderBtn = container.querySelector('.note-meta-pill-wrap button') as HTMLButtonElement;
      fireEvent.click(folderBtn);
      const popover = container.querySelector('.note-popover') as HTMLElement | null;
      expect(popover).not.toBeNull();
      expect(popover?.style.minWidth).toBe('');
      expect(popover?.style.width).toBe('');

      unmount();
    }
  });
});

describe('#113: keep mobile portrait layout when soft keyboard shrinks viewport', () => {
  const originalInnerWidth = window.innerWidth;
  const originalInnerHeight = window.innerHeight;
  const originalVisualViewport = window.visualViewport;
  const originalScreen = window.screen;

  const mockViewport = (opts: {
    width: number;
    height: number;
    coarse?: boolean;
    screenWidth?: number;
    screenHeight?: number;
    orientationType?: string;
    visualViewport?: { width: number; height: number } | null;
  }) => {
    Object.defineProperty(window, 'innerWidth', { writable: true, configurable: true, value: opts.width });
    Object.defineProperty(window, 'innerHeight', { writable: true, configurable: true, value: opts.height });
    Object.defineProperty(window, 'visualViewport', {
      writable: true,
      configurable: true,
      value: opts.visualViewport
        ? {
            width: opts.visualViewport.width,
            height: opts.visualViewport.height,
            addEventListener: vi.fn(),
            removeEventListener: vi.fn(),
          }
        : undefined,
    });
    Object.defineProperty(window, 'screen', {
      writable: true,
      configurable: true,
      value: {
        width: opts.screenWidth ?? opts.width,
        height: opts.screenHeight ?? opts.height,
        orientation: opts.orientationType
          ? {
              type: opts.orientationType,
              addEventListener: vi.fn(),
              removeEventListener: vi.fn(),
            }
          : undefined,
      },
    });
    Object.defineProperty(window, 'matchMedia', {
      writable: true,
      configurable: true,
      value: (query: string) => {
        let matches = false;
        if (query === MOBILE_LAYOUT_QUERY) {
          matches = opts.height >= opts.width && opts.width <= BREAKPOINT_NARROW;
        } else if (query === MOBILE_NARROW_QUERY) {
          matches = opts.width < BREAKPOINT_MOBILE;
        } else if (query === `(max-width: ${BREAKPOINT_NARROW}px)`) {
          matches = opts.width <= BREAKPOINT_NARROW;
        } else if (query === COARSE_POINTER_QUERY) {
          matches = Boolean(opts.coarse);
        }
        return {
          matches,
          media: query,
          onchange: null,
          addListener: vi.fn(),
          removeListener: vi.fn(),
          addEventListener: vi.fn(),
          removeEventListener: vi.fn(),
          dispatchEvent: vi.fn(),
        };
      },
    });
  };

  afterEach(() => {
    Object.defineProperty(window, 'innerWidth', { writable: true, configurable: true, value: originalInnerWidth });
    Object.defineProperty(window, 'innerHeight', { writable: true, configurable: true, value: originalInnerHeight });
    Object.defineProperty(window, 'visualViewport', { writable: true, configurable: true, value: originalVisualViewport });
    Object.defineProperty(window, 'screen', { writable: true, configurable: true, value: originalScreen });
  });

  it('keeps mobile layout at 360x340 when soft keyboard shrinks height below width', () => {
    mockViewport({ width: 360, height: 340, coarse: true, screenWidth: 360, screenHeight: 800, orientationType: 'portrait-primary' });
    expect(detectMobileLayout(true)).toBe(true);
    const { container } = render(<App />);
    expect(container.querySelector('.app-shell.mobile')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'その他' })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'アップロード' })).not.toBeInTheDocument();
  });

  it('keeps mobile layout on coarse-pointer portrait tablets (720x480) when keyboard opens via orientation or visualViewport', () => {
    mockViewport({ width: 720, height: 480, coarse: true, screenWidth: 720, screenHeight: 1024, orientationType: 'portrait-primary' });
    expect(detectMobileLayout(false)).toBe(true);

    // Without screen.orientation or screen portrait dims, visualViewport shrink preserves prior portrait state
    mockViewport({
      width: 720,
      height: 800,
      coarse: true,
      screenWidth: 0,
      screenHeight: 0,
      visualViewport: { width: 720, height: 420 },
    });
    expect(detectMobileLayout(true)).toBe(true);
  });

  it('switches to desktop layout on landscape phones (844x390) and standard desktop windows (1280x800)', () => {
    mockViewport({ width: 844, height: 390, coarse: true, screenWidth: 844, screenHeight: 390, orientationType: 'landscape-primary' });
    expect(detectMobileLayout(true)).toBe(false);

    mockViewport({ width: 1280, height: 800, coarse: false, screenWidth: 1920, screenHeight: 1080, orientationType: 'landscape-primary' });
    expect(detectMobileLayout(false)).toBe(false);
  });

  it('sets android:windowSoftInputMode="adjustResize" in AndroidManifest.xml', () => {
    const manifest = readSrc('../../src-tauri/gen/android/app/src/main/AndroidManifest.xml');
    expect(manifest).toContain('android:windowSoftInputMode="adjustResize"');
  });
});

describe('#112: settings portrait stacked layout, narrow wrapping & safe-area', () => {
  it('stacks settings layout vertically, wraps controls, and applies safe-area insets in CSS', () => {
    expect(mobileCss).toMatch(/\.app-shell\.mobile\s+\.settings-layout\s*\{[\s\S]*flex-direction:\s*column/);
    expect(mobileCss).toMatch(/\.app-shell\.mobile\s+\.settings-sidebar-group\s*\{[\s\S]*flex-direction:\s*row/);
    expect(baseCss).toMatch(/\.settings-row-control\s*\{[\s\S]*flex-wrap:\s*wrap/);
    expect(baseCss).toMatch(/\.settings-close-btn\s*\{[\s\S]*env\(safe-area-inset-top/);
  });

  it('renders settings sidebar groups with class .settings-sidebar-group and responsive selects on mobile', async () => {
    setMobileViewport(true);
    render(<App />);
    fireEvent.click(screen.getByRole('button', { name: 'その他' }));
    fireEvent.click(screen.getByRole('button', { name: '設定' }));

    await waitFor(() => {
      expect(document.querySelectorAll('.settings-sidebar-group').length).toBeGreaterThanOrEqual(3);
    });
    expect(document.querySelector('.settings-body')).not.toBeNull();
    const micSelect = screen.getByLabelText('マイク入力元') as HTMLSelectElement;
    expect(micSelect.style.maxWidth).toBe('100%');
  });
});

describe('#123: separate mobile settings header and close button from tab bar', () => {
  it('renders dedicated mobile header with title and close button outside .settings-sidebar, and closes on click', async () => {
    setMobileViewport(true);
    render(<App />);
    fireEvent.click(screen.getByRole('button', { name: 'その他' }));
    fireEvent.click(screen.getByRole('button', { name: '設定' }));

    const closeBtn = await screen.findByRole('button', { name: '設定を閉じる' });
    const header = document.querySelector('.settings-mobile-header');
    const sidebar = document.querySelector('.settings-sidebar');

    expect(header).not.toBeNull();
    expect(sidebar).not.toBeNull();
    expect(header?.contains(closeBtn)).toBe(true);
    expect(sidebar?.contains(closeBtn)).toBe(false);
    expect(document.querySelector('.settings-close-btn')).toBeNull();
    expect(mobileCss).toMatch(/\.app-shell\.mobile\s+\.settings-mobile-header\s*\{[\s\S]*env\(safe-area-inset-top/);

    fireEvent.click(closeBtn);
    expect(screen.queryByRole('dialog', { name: '設定' })).not.toBeInTheDocument();
  });

  it('keeps desktop floating close button without mobile header in landscape', () => {
    setMobileViewport(false);
    render(<App />);
    fireEvent.click(screen.getByRole('button', { name: '設定' }));

    expect(document.querySelector('.settings-mobile-header')).toBeNull();
    expect(document.querySelector('.settings-close-btn')).not.toBeNull();
  });
});

describe('#114: note detail portrait reading area, dvh & drawer safe-area', () => {
  it('removes dead bottom padding from .app-shell.mobile .note-main and uses 100dvh on .app-shell', () => {
    const mobileNoteMain = mobileCss.match(/\.app-shell\.mobile\s+\.note-main\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expect(mobileNoteMain).not.toContain('64px');
    expect(mobileNoteMain).not.toContain('--sp-8');

    const appShellBlock = baseCss.match(/\.app-shell\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expect(appShellBlock).toContain('height: 100dvh');
  });

  it('keeps meta pills wrapped and always visible on mobile and applies safe-area insets to .note-sidebar drawer', () => {
    const metaPillsBlock = mobileCss.match(/\.app-shell\.mobile\s+\.note-meta-pills\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expect(metaPillsBlock).toContain('flex-wrap: wrap');
    expect(metaPillsBlock).toContain('display: flex');

    expect(noteScreenCss).toMatch(/\.note-sidebar\s*\{[\s\S]*env\(safe-area-inset-top[\s\S]*env\(safe-area-inset-bottom/);
    expect(mobileCss).toMatch(/\.app-shell\.mobile\s+\.note-sidebar\s*\{[\s\S]*env\(safe-area-inset-top[\s\S]*env\(safe-area-inset-bottom/);
  });
});

describe('#121: dismiss note popovers via backdrop, Escape, outside click, and close button', () => {
  const renderMobileNoteEditor = () => {
    setMobileViewport(true);
    const folders: Folder[] = [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }];
    const note: Note = {
      ...createEmptyNote('personal'),
      id: 'n-pop-1',
      title: '共有テスト',
      segments: [{ id: 's1', start_ms: 0, end_ms: 2000, text: 'テスト発言', speaker: '' }],
    };
    return render(
      <div className="app-shell mobile">
        <NoteEditorView
          note={note}
          folders={folders}
          settings={TEST_SETTINGS}
          recipes={[]}
          secretStatus={null}
          transcribing={false}
          transcribeError={null}
          onUpdateNote={vi.fn()}
          onCopyText={vi.fn().mockResolvedValue(undefined)}
          onPastePrepare={vi.fn().mockResolvedValue(undefined)}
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
      </div>
    );
  };

  it('closes share popover by backdrop click, Escape key, outside pointer, and header close button', () => {
    const { container } = renderMobileNoteEditor();
    const shareBtn = screen.getByRole('button', { name: '共有' });

    // 1. Backdrop click closes share popover
    fireEvent.click(shareBtn);
    expect(screen.getByRole('dialog', { name: '共有オプション' })).toBeInTheDocument();
    const backdrop = container.querySelector('.note-popover-backdrop') as HTMLElement;
    expect(backdrop).not.toBeNull();
    fireEvent.click(backdrop);
    expect(screen.queryByRole('dialog', { name: '共有オプション' })).not.toBeInTheDocument();

    // 2. Escape key closes share popover
    fireEvent.click(shareBtn);
    expect(screen.getByRole('dialog', { name: '共有オプション' })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: '共有オプション' })).not.toBeInTheDocument();

    // 3. Header close button closes share popover
    fireEvent.click(shareBtn);
    const dialog = screen.getByRole('dialog', { name: '共有オプション' });
    const closeBtn = dialog.querySelector('.note-popover-header button[aria-label="閉じる"]') as HTMLButtonElement;
    expect(closeBtn).not.toBeNull();
    fireEvent.click(closeBtn);
    expect(screen.queryByRole('dialog', { name: '共有オプション' })).not.toBeInTheDocument();

    // 4. Outside mousedown closes folder popover
    const folderBtn = container.querySelector('.note-meta-pill-wrap button') as HTMLButtonElement;
    fireEvent.click(folderBtn);
    expect(screen.getByRole('menu', { name: 'フォルダ選択' })).toBeInTheDocument();
    fireEvent.mouseDown(document.body);
    expect(screen.queryByRole('menu', { name: 'フォルダ選択' })).not.toBeInTheDocument();
  });

  it('closes the export popover with Escape and renders mobile backdrop CSS', () => {
    renderMobileNoteEditor();
    fireEvent.click(screen.getByRole('button', { name: '文字起こしをエクスポート' }));
    expect(screen.getByRole('menu', { name: '文字起こしをエクスポート' })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(screen.queryByRole('menu', { name: '文字起こしをエクスポート' })).not.toBeInTheDocument();

    expect(mobileCss).toMatch(/\.app-shell\.mobile\s+\.note-popover-backdrop\s*\{[\s\S]*position:\s*fixed/);
  });
});

describe('#115: narrow portrait home search and integration secret rows', () => {
  const folders: Folder[] = [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }];

  it('gives the home search field a full row instead of squeezing it next to buttons', () => {
    setMobileViewport(true);
    const { container } = render(
      <div className="app-shell mobile">
        <HomeView
          settings={TEST_SETTINGS}
          notes={[createEmptyNote('personal')]}
          folders={folders}
          onOpenNote={vi.fn()}
          onCreateManualNote={vi.fn()}
          onSaveFolder={vi.fn().mockResolvedValue(undefined)}
          onDeleteFolder={vi.fn().mockResolvedValue(undefined)}
          onChatSpace={vi.fn().mockResolvedValue({ answer: '', citations: [] })}
          onGoSettings={vi.fn()}
        />
      </div>
    );

    const row = container.querySelector('.home-search-row');
    expect(row).not.toBeNull();
    expect(row?.querySelector('.search-input-wrap')).not.toBeNull();
    expect(mobileCss).toMatch(/\.app-shell\.mobile\s+\.home-search-row\s*\{[\s\S]*flex-wrap:\s*wrap/);
    expect(mobileCss).toMatch(
      /\.app-shell\.mobile\s+\.home-search-row\s+\.search-input-wrap\s*\{[\s\S]*min-width:\s*min\(100%,\s*220px\)/
    );
  });

  it('wraps integration credential rows on mobile', () => {
    setMobileViewport(true);
    const { container } = render(
      <div className="app-shell mobile">
        <IntegrationsView
          settings={TEST_SETTINGS}
          adapters={[]}
          secretStatus={null}
          mcpPreview=""
          folders={folders}
          onSaveSettings={vi.fn().mockResolvedValue(undefined)}
          onSetSecret={vi.fn().mockResolvedValue(undefined)}
        />
      </div>
    );

    expect(container.querySelectorAll('.integration-secret-row').length).toBeGreaterThanOrEqual(2);
    expect(mobileCss).toMatch(/\.app-shell\.mobile\s+\.integration-secret-row\s*\{[\s\S]*flex-wrap:\s*wrap/);
    expect(mobileCss).toMatch(
      /\.app-shell\.mobile\s+\.integration-secret-row\s+\.input\s*\{[\s\S]*flex:\s*1 1 220px/
    );
  });
});

describe('#116: touch targets and non-hover note actions', () => {
  const folders: Folder[] = [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }];

  it('opens the note context menu from the mobile "..." button and opens the note', () => {
    setMobileViewport(true);
    const note: Note = { ...createEmptyNote('personal'), id: 'n-more-1', title: 'タッチ操作テスト' };
    const onOpenNote = vi.fn();
    const { container } = render(
      <div className="app-shell mobile">
        <HomeView
          settings={TEST_SETTINGS}
          notes={[note]}
          folders={folders}
          onOpenNote={onOpenNote}
          onCreateManualNote={vi.fn()}
          onSaveFolder={vi.fn().mockResolvedValue(undefined)}
          onDeleteFolder={vi.fn().mockResolvedValue(undefined)}
          onChatSpace={vi.fn().mockResolvedValue({ answer: '', citations: [] })}
          onGoSettings={vi.fn()}
        />
      </div>
    );

    const moreBtn = screen.getByRole('button', { name: 'ノートの操作' });
    expect(container.querySelector('.flat-row .note-row-more')).not.toBeNull();
    fireEvent.click(moreBtn);
    expect(screen.getByRole('menu')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('menuitem', { name: '開く' }));
    expect(onOpenNote).toHaveBeenCalledWith('n-more-1');
    expect(screen.queryByRole('menu')).not.toBeInTheDocument();
  });

  it('expands small in-pill and dictionary controls to touch-sized hit areas on mobile only', () => {
    expect(mobileCss).toMatch(
      /\.app-shell\.mobile\s+\.note-tag-remove,\s*\.app-shell\.mobile\s+\.note-category-dismiss\s*\{[\s\S]*min-width:\s*40px[\s\S]*min-height:\s*40px/
    );
    expect(mobileCss).toMatch(
      /\.app-shell\.mobile\s+\.btn\.note-space-edit-btn,\s*\.app-shell\.mobile\s+\.btn\.dictionary-delete-btn\s*\{[\s\S]*min-width:\s*44px[\s\S]*min-height:\s*44px/
    );
    expect(mobileCss).toMatch(/\.app-shell\.mobile\s+\.flat-row\s+\.note-row-more\s*\{[\s\S]*display:\s*inline-flex/);
    expect(mobileCss).toMatch(/\.app-shell\.mobile\s+\.context-menu-item\s*\{[\s\S]*min-height:\s*44px/);
    expect(mobileCss).toMatch(/\.app-shell\.mobile\s+\.calendar-day\s*\{[\s\S]*height:\s*44px/);
    expect(baseCss).toMatch(/\.flat-row\s+\.note-row-more\s*\{[\s\S]*display:\s*none/);
  });
});

describe('#114 follow-up: portrait note header collapse and reading space', () => {
  const folders: Folder[] = [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }];

  const renderMobileNoteEditor = () => {
    setMobileViewport(true);
    const note: Note = {
      ...createEmptyNote('personal'),
      id: 'n-read-114b',
      title: '縦画面のノート',
      participants: ['佐藤'],
      tags: ['企画'],
      segments: [
        { id: 's1', start_ms: 0, end_ms: 4000, text: '本文の表示領域を広くします。', speaker: '' },
        { id: 's2', start_ms: 4000, end_ms: 8000, text: '二件目の文字起こしです。', speaker: '' },
      ],
    };
    return render(
      <div className="app-shell mobile">
        <NoteEditorView
          note={note}
          folders={folders}
          settings={TEST_SETTINGS}
          recipes={[]}
          secretStatus={null}
          transcribing={false}
          transcribeError={null}
          onUpdateNote={vi.fn()}
          onCopyText={vi.fn().mockResolvedValue(undefined)}
          onPastePrepare={vi.fn().mockResolvedValue(undefined)}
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
      </div>
    );
  };

  it('always shows date and space pills without the "…" toggle button', () => {
    const { container } = renderMobileNoteEditor();
    expect(screen.queryByRole('button', { name: 'ノートの詳細と共有' })).not.toBeInTheDocument();
    expect(container.querySelector('.note-meta-pills')).toBeInTheDocument();
  });

  it('does not render an independent drawer trigger in portrait', () => {
    const { container } = renderMobileNoteEditor();
    expect(container.querySelector('.note-drawer-btn')).toBeNull();
    expect(container.querySelector('.note-mobile-bar')).toBeNull();
    expect(screen.queryByRole('button', { name: 'サイドバーを開く' })).not.toBeInTheDocument();
  });

  it('centers note tabs, keeps meta pills visible, and adds gap above bottom tabbar', () => {
    const mobileMainBlock =
      mobileCss.match(/\.app-shell\.mobile\s+\.note-main\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expect(mobileMainBlock).toMatch(/padding:\s*var\(--sp-1\) var\(--sp-3\) 0/);
    expect(mobileCss).toMatch(
      /\.app-shell\.mobile\s+\.note-mobile-bar\s*\{[\s\S]*display:\s*none/
    );
    expect(mobileCss).not.toContain('.note-main.note-space-mode .note-mobile-bar');

    // タブ切り替えは中央揃え
    expect(mobileCss).toMatch(
      /\.app-shell\.mobile\s+\.note-tablist\s*\{[\s\S]*justify-content:\s*center/
    );

    // 本文領域は残り高さいっぱい
    expect(noteScreenCss).toMatch(
      /\.note-body-area\s*\{[\s\S]*flex:\s*1;[\s\S]*min-height:\s*0;[\s\S]*display:\s*flex/
    );
    expect(mobileCss).toMatch(
      /\.app-shell\.mobile\s+\.note-body-area\s*\{[\s\S]*flex:\s*1 1 auto;[\s\S]*min-height:\s*0;/
    );
    expect(mobileCss).toMatch(
      /\.app-shell\.mobile\s+\.note-body-scroll\s*\{[\s\S]*min-height:\s*0;[\s\S]*overflow-y:\s*auto;/
    );

    // チャットバーと下部タブバーの間に少し隙間を空ける
    expect(mobileCss).toMatch(
      /\.app-shell\.mobile\s+\.note-composer-wrap\s*\{[\s\S]*margin-bottom:\s*8px/
    );
  });
});

describe('#129: portrait note list trigger integrated into the topbar title', () => {
  const openNoteScreen = () => {
    const result = render(<App />);
    fireEvent.click(screen.getByRole('button', { name: '新規ノート' }));
    return result;
  };

  it('opens the note list drawer from the title button and hides the hamburger', async () => {
    setMobileViewport(true);
    const { container } = openNoteScreen();

    const trigger = screen.getByRole('button', { name: 'ノート一覧を開く' });
    expect(trigger.tagName).toBe('BUTTON');
    expect(trigger).toHaveAttribute('aria-expanded', 'false');
    expect(trigger).toHaveAttribute('aria-controls', 'note-list-drawer');
    expect(trigger.querySelector('.topbar-title-chevron')).not.toBeNull();

    const buttonCss =
      mobileCss.match(/\.app-shell\.mobile\s+\.topbar-title-button\s*\{([\s\S]*?)\n\}/)?.[1] ??
      '';
    expect(buttonCss).toMatch(/min-width:\s*44px/);
    expect(buttonCss).toMatch(/min-height:\s*44px/);

    // 縦画面では独立した三本線ボタンを出さない。
    expect(container.querySelector('.note-drawer-btn')).toBeNull();
    expect(container.querySelector('.note-mobile-bar')).toBeNull();
    expect(screen.queryByRole('button', { name: 'サイドバーを開く' })).not.toBeInTheDocument();

    const sidebar = await waitFor(() => {
      const el = container.querySelector('#note-list-drawer') as HTMLElement | null;
      expect(el).not.toBeNull();
      return el!;
    });
    expect(sidebar).not.toHaveClass('drawer-open');

    fireEvent.click(trigger);
    expect(sidebar).toHaveClass('drawer-open');
    expect(trigger).toHaveAttribute('aria-expanded', 'true');
    expect(screen.queryByRole('button', { name: 'サイドバーを閉じる' })).not.toBeInTheDocument();
  });

  it('keeps the plain heading and the existing narrow-landscape trigger outside portrait', async () => {
    const { container } = openNoteScreen();

    expect(screen.queryByRole('button', { name: 'ノート一覧を開く' })).not.toBeInTheDocument();
    expect(screen.getByRole('heading', { name: 'ノート' })).toBeInTheDocument();
    expect(container.querySelector('.app-shell')).not.toHaveClass('mobile');
    await waitFor(() => {
      expect(container.querySelector('.note-mobile-bar')).not.toBeNull();
    });
    expect(screen.getByRole('button', { name: 'サイドバーを開く' })).toBeInTheDocument();
  });
});

describe('#138: portrait chat history opens from the topbar heading', () => {
  it('opens the chat history drawer from the title and closes it from the backdrop', async () => {
    setMobileViewport(true);
    const { container } = render(<App />);

    fireEvent.click(screen.getByRole('button', { name: 'チャット' }));
    const trigger = screen.getByRole('button', { name: '会話履歴を開く' });
    expect(trigger).toHaveAttribute('aria-controls', 'chat-history-rail');
    expect(trigger).toHaveAttribute('aria-expanded', 'false');

    const rail = await waitFor(() => {
      const el = container.querySelector('#chat-history-rail') as HTMLElement | null;
      expect(el).not.toBeNull();
      return el!;
    });
    expect(rail).not.toHaveClass('drawer-open');

    fireEvent.click(trigger);
    expect(rail).toHaveClass('drawer-open');
    expect(trigger).toHaveAttribute('aria-expanded', 'true');

    const backdrop = container.querySelector('.chat-history-backdrop') as HTMLElement;
    fireEvent.click(backdrop);
    expect(rail).not.toHaveClass('drawer-open');
    expect(trigger).toHaveAttribute('aria-expanded', 'false');
  });
});

describe('mobile portrait minimal recording pill with volume bars and resume button', () => {
  it('hides toolbar record button, shows minimal recording pill with volume bars while recording, and shows resume button when stopped', () => {
    setMobileViewport(true);
    const folders: Folder[] = [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }];
    const note: Note = {
      ...createEmptyNote('personal'),
      id: 'n-mob-rec',
      title: 'モバイル録音ノート',
      segments: [{ id: 's1', speaker: 'You', start_ms: 0, end_ms: 1000, text: '既存文字起こし' }],
    };

    const { container, rerender } = render(
      <NoteEditorView
        note={note}
        folders={folders}
        settings={{
          plan_tier: 'enterprise',
          asr_mode: 'cloud',
          active_asr_provider: 'cloud_stepfun',
          active_asr_model_id: 'stepfun-stepaudio-3-asr-max',
          allow_cloud_asr: true,
          llm_provider: 'none',
          llm_model: '',
          language: 'ja',
          auto_summary: false,
          auto_live_assist: false,
          save_audio_locally: true,
          encrypt_retained_audio: false,
          delete_audio_after_transcribe: false,
          enable_local_diarization: false,
          silence_skip_enabled: false,
          preferred_audio_device_id: null,
          audio_source_mode: 'mic',
          system_audio_gain: 1.0,
          live_transcript_enabled: true,
          live_assist_interval_sec: 30,
          default_summary_template_id: 'meeting',
          sync_provider: 'none',
          cloud_only_mode: false,
          sync_endpoint: '',
          notion_database_id: '',
          slack_webhook_url: '',
          webhook_url: '',
          shortcut_record: '',
          shortcut_voice_typing: '',
          android_recording_notification_transcript: false,
          device_id: 'dev-1',
        } as any}
        recipes={[]}
        secretStatus={null}
        transcribing={false}
        transcribeError={null}
        recordingStatus={{
          state: 'recording',
          elapsed_ms: 12_000,
          level_rms: 0.35,
          waveform: [0.2, 0.4, 0.5, 0.3],
          device_name: 'Mic',
          source_mode: 'mic',
          is_silent_warning: false,
          error_message: null,
          recovery_hint: null,
          temp_wav_path: null,
        }}
        onUpdateNote={vi.fn()}
        onCopyText={vi.fn()}
        onPastePrepare={vi.fn()}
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

    expect(screen.queryByRole('button', { name: '録音を開始' })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: '録音を停止' })).not.toBeInTheDocument();
    const pill = container.querySelector('.note-meta-recording-pill');
    expect(pill).toBeInTheDocument();
    expect(pill?.querySelector('.note-meta-recording-dot')).toBeInTheDocument();
    expect(pill?.querySelectorAll('.note-meta-recording-bar').length).toBe(4);
    expect(pill).toHaveTextContent('00:12');

    rerender(
      <NoteEditorView
        note={note}
        folders={folders}
        settings={{
          plan_tier: 'enterprise',
          asr_mode: 'cloud',
          active_asr_provider: 'cloud_stepfun',
          active_asr_model_id: 'stepfun-stepaudio-3-asr-max',
          allow_cloud_asr: true,
          llm_provider: 'none',
          llm_model: '',
          language: 'ja',
          auto_summary: false,
          auto_live_assist: false,
          save_audio_locally: true,
          encrypt_retained_audio: false,
          delete_audio_after_transcribe: false,
          enable_local_diarization: false,
          silence_skip_enabled: false,
          preferred_audio_device_id: null,
          audio_source_mode: 'mic',
          system_audio_gain: 1.0,
          live_transcript_enabled: true,
          live_assist_interval_sec: 30,
          default_summary_template_id: 'meeting',
          sync_provider: 'none',
          cloud_only_mode: false,
          sync_endpoint: '',
          notion_database_id: '',
          slack_webhook_url: '',
          webhook_url: '',
          shortcut_record: '',
          shortcut_voice_typing: '',
          android_recording_notification_transcript: false,
          device_id: 'dev-1',
        } as any}
        recipes={[]}
        secretStatus={null}
        transcribing={false}
        transcribeError={null}
        onUpdateNote={vi.fn()}
        onCopyText={vi.fn()}
        onPastePrepare={vi.fn()}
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

    expect(container.querySelector('.note-meta-recording-pill')).not.toBeInTheDocument();
    expect(screen.getByRole('button', { name: '録音を再開' })).toBeInTheDocument();

    // Idle note (no segments/audio) shows start recording button in the same portrait top-right slot
    const slot = document.createElement('div');
    slot.id = 'topbar-share-slot';
    document.body.appendChild(slot);
    try {
      rerender(
        <NoteEditorView
          note={{ ...note, segments: [], audio_path: null, duration_sec: 0 }}
          folders={folders}
          settings={{
            plan_tier: 'enterprise',
            active_asr_provider: 'cloud_stepfun',
            active_asr_model_id: 'stepfun-stepaudio-3-asr-max',
            allow_cloud_asr: true,
            llm_provider: 'none',
            llm_model: '',
            language: 'ja',
          } as any}
          recipes={[]}
          secretStatus={null}
          transcribing={false}
          transcribeError={null}
          onUpdateNote={vi.fn()}
          onCopyText={vi.fn()}
          onPastePrepare={vi.fn()}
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
      expect(screen.getByRole('button', { name: '録音を開始' })).toBeInTheDocument();
      expect(slot.querySelector('button[aria-label="共有"]')).not.toBeNull();
    } finally {
      slot.remove();
    }
  });
});

describe('portrait topbar search button stays compact icon-sized', () => {
  const expectCompactIconRule = (block: string) => {
    expect(block).toMatch(/flex:\s*0 0 var\(--control-icon\)/);
    expect(block).toMatch(/width:\s*var\(--control-icon\)/);
    expect(block).toMatch(/min-width:\s*var\(--control-icon\)/);
    expect(block).toMatch(/max-width:\s*var\(--control-icon\)/);
    expect(block).toMatch(/height:\s*var\(--control-icon\)/);
    expect(block).toMatch(/min-height:\s*var\(--control-icon\)/);
  };

  it('resets flex-grow, flex-basis, min-width, max-width, and min-height on .topbar-search in mobile and <=639px rules', () => {
    const mobileSearchBlock =
      mobileCss.match(/\.app-shell\.mobile\s+\.topbar-search\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expectCompactIconRule(mobileSearchBlock);

    const media639Block =
      baseCss.match(/@media\s*\(max-width:\s*639px\)\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    const narrowSearchBlock =
      media639Block.match(/\.topbar-search\s*\{([\s\S]*?)\n\s*\}/)?.[1] ?? '';
    expectCompactIconRule(narrowSearchBlock);

    expect(mobileCss).toMatch(/\.app-shell\.mobile\s+\.topbar-search\s+span\s*\{[\s\S]*display:\s*none/);
    expect(media639Block).toMatch(/\.topbar-search\s+span\s*\{[\s\S]*display:\s*none/);
  });

  it('keeps desktop and narrow-landscape search bar sizing intact', () => {
    const baseSearchBlock = baseCss.match(/\n\.topbar-search\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expect(baseSearchBlock).toMatch(/flex:\s*0 1 340px/);
    expect(baseSearchBlock).toMatch(/max-width:\s*340px/);

    const media900Block =
      baseCss.match(/@media\s*\(max-width:\s*900px\)\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    const narrowLandscapeSearch =
      media900Block.match(/\.topbar-search\s*\{([\s\S]*?)\n\s*\}/)?.[1] ?? '';
    expect(narrowLandscapeSearch).toMatch(/flex:\s*1 1 180px/);
    expect(narrowLandscapeSearch).toMatch(/min-width:\s*96px/);
  });

  it('renders the topbar search button inside .app-shell.mobile .topbar', () => {
    setMobileViewport(true);
    const { container } = render(<App />);
    const searchBtn = screen.getByRole('button', { name: 'ノートや会話を検索' });
    expect(container.querySelector('.app-shell.mobile .topbar')?.contains(searchBtn)).toBe(true);
    expect(searchBtn).toHaveClass('topbar-search');
  });
});

describe('Android WebView lightweight modal backdrop and bubble shadow', () => {
  it('disables backdrop-filter on html.android-runtime .settings-modal-backdrop while keeping desktop blur', () => {
    const desktopBackdrop =
      baseCss.match(/\.settings-modal-backdrop\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expect(desktopBackdrop).toMatch(/backdrop-filter:\s*blur\(10px\)/);

    const androidBackdrop =
      mobileCss.match(/html\.android-runtime\s+\.settings-modal-backdrop\s*\{([\s\S]*?)\n\}/)?.[1] ??
      '';
    expect(androidBackdrop).toMatch(/backdrop-filter:\s*none/);
    expect(androidBackdrop).toMatch(/-webkit-backdrop-filter:\s*none/);
    expect(androidBackdrop).toMatch(/background-color:\s*rgba\(/);
  });

  it('uses box-shadow on .mobile-record-bubble-body instead of drop-shadow filter on .mobile-record-bubble', () => {
    const bubble = mobileCss.match(/\.mobile-record-bubble\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expect(bubble).not.toMatch(/filter:\s*drop-shadow/);

    const bubbleBody =
      mobileCss.match(/\.mobile-record-bubble-body\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expect(bubbleBody).toMatch(/box-shadow:\s*var\(--shadow-md\)/);
  });
});
