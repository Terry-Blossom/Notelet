import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, render, screen, waitFor } from '@testing-library/react';
import type { RecordingStatus } from '../types';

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

vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({
    startDragging: vi.fn(),
    hide: vi.fn(),
  }),
}));

import { App } from '../App';
import { setLocale, t } from '../i18n';

type NodeFs = { readFileSync: (path: URL, encoding: 'utf8') => string };
const nodeFs = (
  globalThis as unknown as { process: { getBuiltinModule: (id: string) => NodeFs } }
).process.getBuiltinModule('node:fs');

const readSrc = (rel: string): string =>
  nodeFs.readFileSync(new URL(rel, import.meta.url), 'utf8');

const overlayCss = readSrc('../styles/overlay.css');
const appSource = readSrc('../App.tsx');

const recordingStatus = (overrides: Partial<RecordingStatus> = {}): RecordingStatus => ({
  state: 'recording',
  elapsed_ms: 65_000,
  level_rms: 0.2,
  waveform: [0.1, 0.2, 0.35, 0.15, 0.5, 0.25, 0.1, 0.3, 0.2],
  device_name: 'Built-in Mic',
  source_mode: 'mic',
  is_silent_warning: false,
  error_message: null,
  recovery_hint: null,
  temp_wav_path: null,
  ...overrides,
});

const mountOverlay = async (
  status: RecordingStatus,
  config: Partial<{
    supports_transparency: boolean;
    theme: 'light' | 'dark' | 'system';
    locale: 'en' | 'ja';
  }> = {}
) => {
  invokeMock.mockImplementation(async (cmd: string) => {
    if (cmd === 'get_recording_overlay_config') {
      return {
        default_width: 240,
        default_height: 52,
        min_width: 220,
        max_width: 260,
        min_height: 52,
        max_height: 52,
        edge_margin: 16,
        supports_transparency: true,
        theme: 'light',
        locale: 'ja',
        ...config,
      };
    }
    if (cmd === 'get_recording_status') return status;
    return null;
  });
  return render(<App />);
};

beforeEach(() => {
  invokeMock.mockReset();
  listenHandlers.clear();
  localStorage.clear();
  setLocale('ja');
  window.location.hash = 'recording-overlay';
  (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
    invoke: invokeMock,
    transformCallback: vi.fn(),
    unregisterCallback: vi.fn(),
  };
  (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
    unregisterListener: vi.fn(),
  };
});

afterEach(() => {
  setLocale('ja');
  window.location.hash = '';
  document.documentElement.removeAttribute('data-theme');
  document.documentElement.classList.remove('overlay-opaque');
});

describe('#119: quiet recording overlay', () => {
  it('renders a compact bar with tooltip and accessible recording status', async () => {
    const { container } = await mountOverlay(recordingStatus());

    const bar = await waitFor(() => {
      const el = container.querySelector('.recording-overlay-bar');
      expect(el).not.toBeNull();
      return el as HTMLElement;
    });

    expect(bar).toHaveAttribute('title', 'Notelet が録音中 — クリックで操作');
    expect(bar).not.toHaveClass('is-paused');
    expect(bar).not.toHaveClass('is-silent');
    expect(container.querySelector('.recording-overlay-shell')).not.toBeNull();
    expect(container.querySelector('.recording-overlay-dot')).toBeNull();
    expect(container.querySelector('.recording-overlay-grip')).toBeNull();
    expect(screen.getByRole('status')).toHaveTextContent('録音中');
    expect(screen.getByRole('button', { name: '一時停止' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: '録音を停止' })).toBeInTheDocument();
    expect(screen.getByText('01:05')).toBeInTheDocument();
  });

  it('applies the configured theme and opaque fallback to the overlay window', async () => {
    await mountOverlay(recordingStatus(), { theme: 'dark', supports_transparency: false });

    await waitFor(() => {
      expect(document.documentElement).toHaveAttribute('data-theme', 'dark');
    });
    expect(document.documentElement).toHaveClass('overlay-opaque');
  });

  it('uses the configured UI language for overlay labels', async () => {
    await mountOverlay(recordingStatus(), { locale: 'en' });

    await waitFor(() => {
      expect(screen.getByRole('status')).toHaveTextContent('Recording');
    });
    expect(
      screen.getByTitle('Notelet is recording — click to control')
    ).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Pause' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Stop recording' })).toBeInTheDocument();
  });

  it('shows paused state without relying on color', async () => {
    const { container } = await mountOverlay(
      recordingStatus({ state: 'paused', is_silent_warning: true })
    );

    const bar = await waitFor(() => {
      const el = container.querySelector('.recording-overlay-bar');
      expect(el).not.toBeNull();
      return el as HTMLElement;
    });

    expect(bar).toHaveClass('is-paused');
    expect(bar).toHaveAttribute('title', 'Notelet は一時停止中 — クリックで操作');
    expect(screen.getByRole('status')).toHaveTextContent('一時停止中');
    expect(screen.getByRole('button', { name: '再開' })).toBeInTheDocument();
    const icon = bar.querySelector('.recording-overlay-state-icon svg');
    expect(icon?.getAttribute('class')).toContain('lucide-pause');
    expect(bar.querySelectorAll('.recording-overlay-wave-bar')).toHaveLength(0);
  });

  it('shows a silence warning with an icon in addition to text', async () => {
    const { container } = await mountOverlay(recordingStatus({ is_silent_warning: true }));

    const bar = await waitFor(() => {
      const el = container.querySelector('.recording-overlay-bar');
      expect(el).not.toBeNull();
      return el as HTMLElement;
    });

    expect(bar).toHaveClass('is-silent');
    expect(screen.getByRole('status')).toHaveTextContent('無音を検出');
    const icon = bar.querySelector('.recording-overlay-state-icon svg');
    expect(icon?.getAttribute('class')).toContain('lucide-mic-off');
  });

  it('keeps live transcript inside one line without resizing the bar', async () => {
    const { container } = await mountOverlay(recordingStatus());

    await waitFor(() => {
      expect(listenHandlers.get('live-transcript-segment')?.length).toBeGreaterThan(0);
    });
    const handler = listenHandlers.get('live-transcript-segment')?.[0];
    expect(handler).toBeDefined();
    act(() => {
      handler?.({ payload: { text: 'これは長いライブ文字起こしのテストです' } });
    });

    const live = container.querySelector('.recording-overlay-live');
    expect(live).toHaveTextContent('これは長いライブ文字起こしのテストです');
    expect(container.querySelector('.recording-overlay-timer')).toHaveTextContent('01:05');
  });
});

describe('#118/#119: overlay layout CSS', () => {
  it('uses the window size instead of viewport units and keeps the live text shrinkable', () => {
    expect(overlayCss).not.toMatch(/\b100v(w|h)\b/);
    expect(overlayCss).toContain('html.overlay-window #root');
    expect(overlayCss).toMatch(/\.recording-overlay-shell\s*\{[^}]*width:\s*100%;[^}]*height:\s*100%;/);
    expect(overlayCss).toMatch(/\.recording-overlay-bar\s*\{[^}]*height:\s*100%;/);
    expect(overlayCss).toMatch(/\.recording-overlay-live\s*\{[^}]*flex:\s*1 1 0;/);
    expect(overlayCss).toMatch(/\.recording-overlay-live\s*\{[^}]*min-width:\s*0;/);
    expect(overlayCss).toMatch(/\.recording-overlay-live\s*\{[^}]*white-space:\s*nowrap;/);
    expect(overlayCss).toMatch(/\.recording-overlay-live\s*\{[^}]*text-overflow:\s*ellipsis;/);
  });

  it('uses quiet theme tokens, hover controls, reduced motion and an opaque fallback', () => {
    expect(overlayCss).toMatch(/\.recording-overlay-bar\s*\{[^}]*border-radius:\s*var\(--radius-md\);/);
    expect(overlayCss).toMatch(/\.recording-overlay-bar\s*\{[^}]*background-color:\s*var\(--recording-overlay-bg\);/);
    expect(overlayCss).toContain('backdrop-filter: blur(20px) saturate(140%)');
    expect(overlayCss).toMatch(/\.recording-overlay-actions\s*\{[^}]*opacity:\s*0;/);
    expect(overlayCss).toContain('.recording-overlay-bar:hover .recording-overlay-actions');
    expect(overlayCss).toContain('.recording-overlay-bar:focus-within .recording-overlay-actions');
    expect(overlayCss).toContain('@media (prefers-reduced-motion: reduce)');
    expect(overlayCss).toContain('html.overlay-window.overlay-opaque');
    expect(overlayCss).toMatch(
      /html\.overlay-window\.overlay-opaque \.recording-overlay-bar\s*\{[^}]*background-color:\s*var\(--recording-overlay-bg-solid\);/
    );

    const component = appSource.slice(
      appSource.indexOf('const RecordingOverlay'),
      appSource.indexOf('const MeetingNotifyOverlay')
    );
    expect(component).not.toContain('recording-overlay-pill');
    expect(component).not.toContain('GripVertical');
    expect(component).not.toMatch(/\b100v(w|h)\b/);
  });

  it('provides both Japanese and English labels for the new overlay states', () => {
    setLocale('en');
    expect(t('無音を検出')).toBe('Silence detected');
    expect(t('Notelet が録音中 — クリックで操作')).toBe('Notelet is recording — click to control');
    expect(t('Notelet は一時停止中 — クリックで操作')).toBe('Notelet is paused — click to control');
  });
});
