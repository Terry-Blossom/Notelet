import React, { useEffect, useState } from 'react';
import { Mic, MicOff, Pause, Play, Square, Video, X } from 'lucide-react';
import { RecordingOverlayConfig, RecordingStatus, TranscriptSegment } from './types';
import {
  apiGetRecordingOverlayConfig,
  apiGetRecordingStatus,
  apiPauseRecording,
  apiResumeRecording,
  isTauriRuntime,
} from './lib/tauri';
import { formatMs } from './lib/format';
import { isAndroidRuntime } from './lib/platform';
import { setLocale, t } from './i18n';
import { INITIAL_RECORDING_STATUS } from './app/constants';
import { MainApp } from './app/MainApp';
import { mergeSyncedSnapshot, syncedContentChanged } from './lib/syncMerge';

export { mergeSyncedSnapshot, syncedContentChanged };
export { sanitizeUserErrorText } from './lib/format';

declare global {
  interface Window {
    __NOTELET_WINDOW_MODE__?: string;
    __NOTELET_MEETING_TITLE__?: string;
  }
}

const getWindowMode = (): string | null => {
  if (typeof window === 'undefined') return null;
  if (isAndroidRuntime()) return null;
  const hash = window.location.hash.replace(/^#/, '');
  if (hash === 'recording-overlay' || hash === 'meeting-notify') return hash;
  return (
    window.__NOTELET_WINDOW_MODE__ ||
    new URLSearchParams(window.location.search).get('overlay')
  );
};

if (typeof document !== 'undefined') {
  const initialMode = getWindowMode();
  if (initialMode === 'recording-overlay' || initialMode === 'recording' || initialMode === 'meeting-notify') {
    document.documentElement.classList.add('overlay-window');
  }
  if (isAndroidRuntime()) {
    document.documentElement.classList.add('android-runtime');
  }
}

const useTransparentWindowBackground = () => {
  useEffect(() => {
    document.documentElement.classList.add('overlay-window');
    const prevHtmlBg = document.documentElement.style.background;
    const prevBodyBg = document.body.style.background;
    document.documentElement.style.background = 'transparent';
    document.body.style.background = 'transparent';
    return () => {
      document.documentElement.classList.remove('overlay-window');
      document.documentElement.style.background = prevHtmlBg;
      document.body.style.background = prevBodyBg;
    };
  }, []);
};

const startWindowDragIfNotInteractive = (e: React.MouseEvent) => {
  if (e.button !== 0) return;
  const target = e.target as HTMLElement | null;
  if (target?.closest('button, a, input, select, textarea')) return;
  if (isTauriRuntime()) {
    void import('@tauri-apps/api/window').then(({ getCurrentWindow }) =>
      getCurrentWindow().startDragging()
    );
  }
};

const RecordingOverlay: React.FC = () => {
  useTransparentWindowBackground();
  const [status, setStatus] = useState<RecordingStatus>(INITIAL_RECORDING_STATUS);
  const [liveText, setLiveText] = useState<string>('');
  const [config, setConfig] = useState<RecordingOverlayConfig | null>(null);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let active = true;
    let removeThemeListener: (() => void) | undefined;
    void apiGetRecordingOverlayConfig()
      .then((cfg) => {
        if (!active) return;
        const media =
          typeof window !== 'undefined' && typeof window.matchMedia === 'function'
            ? window.matchMedia('(prefers-color-scheme: dark)')
            : null;
        const applyTheme = () => {
          const dark = cfg.theme === 'dark' || (cfg.theme === 'system' && Boolean(media?.matches));
          document.documentElement.setAttribute('data-theme', dark ? 'dark' : 'light');
        };
        applyTheme();
        if (cfg.theme === 'system' && media) {
          media.addEventListener?.('change', applyTheme);
          removeThemeListener = () => media.removeEventListener?.('change', applyTheme);
        }
        document.documentElement.classList.toggle('overlay-opaque', !cfg.supports_transparency);
        setConfig(cfg);
      })
      .catch(() => {
        // ignore
      });
    return () => {
      active = false;
      removeThemeListener?.();
      document.documentElement.classList.remove('overlay-opaque');
    };
  }, []);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let active = true;
    const poll = async () => {
      try {
        const st = await apiGetRecordingStatus();
        if (active) setStatus(st);
      } catch {
        // ignore transient polling error
      }
    };
    void poll();
    let unlistenSeg: (() => void) | null = null;
    let unlistenStatus: (() => void) | null = null;
    void (async () => {
      try {
        const { listen } = await import('@tauri-apps/api/event');
        const fn1 = await listen<TranscriptSegment>('live-transcript-segment', (ev) => {
          if (active && ev.payload?.text?.trim()) {
            setLiveText(ev.payload.text.trim());
          }
        });
        const fn2 = await listen<RecordingStatus>('recording-status', (ev) => {
          if (active && ev.payload) {
            setStatus(ev.payload);
          }
        });
        if (active) {
          unlistenSeg = fn1;
          unlistenStatus = fn2;
        } else {
          fn1();
          fn2();
        }
      } catch {
        // ignore
      }
    })();
    return () => {
      active = false;
      if (unlistenSeg) unlistenSeg();
      if (unlistenStatus) unlistenStatus();
    };
  }, []);

  const locale = config?.locale === 'en' ? 'en' : 'ja';
  setLocale(locale);
  const isPaused = status.state === 'paused';
  const isSilent = !isPaused && status.is_silent_warning;
  const stateLabel = isPaused ? t('一時停止中') : isSilent ? t('無音を検出') : t('録音中');
  const tooltip = isPaused
    ? t('Notelet は一時停止中 — クリックで操作')
    : t('Notelet が録音中 — クリックで操作');
  const bars = (status.waveform.length > 0 ? status.waveform.slice(-9) : new Array(9).fill(0.15));
  const barClass = `recording-overlay-bar${isPaused ? ' is-paused' : ''}${
    isSilent ? ' is-silent' : ''
  }`;

  return (
    <div
      data-tauri-drag-region
      onMouseDown={startWindowDragIfNotInteractive}
      className="recording-overlay-shell"
    >
      <div
        data-tauri-drag-region
        className={barClass}
        title={tooltip}
      >
        <div data-tauri-drag-region aria-hidden="true" className="recording-overlay-main">
          <div data-tauri-drag-region className="recording-overlay-wave">
            {isPaused ? (
              <span className="recording-overlay-state-icon">
                <Pause size={12} strokeWidth={2} />
              </span>
            ) : isSilent ? (
              <span className="recording-overlay-state-icon">
                <MicOff size={12} strokeWidth={2} />
              </span>
            ) : (
              bars.map((v, idx) => {
                const val = Number.isFinite(v) ? v : 0;
                const height =
                  val >= 0.04
                    ? Math.max(4, Math.min(14, Math.round(3 + val * 11)))
                    : 3;
                return (
                  <span
                    key={idx}
                    className="recording-overlay-wave-bar"
                    style={{ height: `${height}px` }}
                  />
                );
              })
            )}
          </div>
          <span data-tauri-drag-region className="recording-overlay-timer">
            {formatMs(status.elapsed_ms)}
          </span>
          <span data-tauri-drag-region title={liveText || undefined} className="recording-overlay-live">
            {liveText}
          </span>
        </div>

        <div className="recording-overlay-actions">
          <button
            type="button"
            aria-label={isPaused ? t('再開') : t('一時停止')}
            title={isPaused ? t('再開') : t('一時停止')}
            className="recording-overlay-btn"
            onClick={async () => {
              if (!isTauriRuntime()) return;
              const st = isPaused ? await apiResumeRecording() : await apiPauseRecording();
              setStatus(st);
            }}
          >
            {isPaused ? <Play size={12} strokeWidth={2} /> : <Pause size={12} strokeWidth={2} />}
          </button>
          <button
            type="button"
            aria-label={t('録音を停止')}
            title={t('録音を停止')}
            className="recording-overlay-btn"
            onClick={async () => {
              if (isTauriRuntime()) {
                const { emit } = await import('@tauri-apps/api/event');
                await emit('overlay-stop-recording');
              }
            }}
          >
            <Square size={10} strokeWidth={2.2} fill="currentColor" />
          </button>
        </div>

        <span className="sr-only" role="status" aria-live="polite" aria-atomic="true">
          {stateLabel}
        </span>
      </div>
    </div>
  );
};

const MeetingNotifyOverlay: React.FC = () => {
  useTransparentWindowBackground();
  const [meetingTitle, setMeetingTitle] = useState(
    (typeof window !== 'undefined' && window.__NOTELET_MEETING_TITLE__) || t('オンライン会議')
  );

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let unlisten: (() => void) | undefined;
    void import('@tauri-apps/api/event').then(async ({ listen }) => {
      unlisten = await listen<string>('meeting-detected', (ev) => {
        if (ev.payload) setMeetingTitle(ev.payload);
      });
    });
    return () => {
      unlisten?.();
    };
  }, []);

  const closeSelf = async () => {
    if (isTauriRuntime()) {
      const { getCurrentWindow } = await import('@tauri-apps/api/window');
      await getCurrentWindow().hide();
    }
  };

  return (
    <div
      data-tauri-drag-region
      onMouseDown={startWindowDragIfNotInteractive}
      className="meeting-notify-overlay"
    >
      <div data-tauri-drag-region style={{ display: 'flex', alignItems: 'center', gap: '12px', minWidth: 0 }}>
        <div className="meeting-notify-icon">
          <Video size={16} strokeWidth={1.75} />
        </div>
        <div data-tauri-drag-region style={{ display: 'flex', flexDirection: 'column', gap: '2px', minWidth: 0 }}>
          <span className="meeting-notify-title">
            {t('{0} を検出', [meetingTitle])}
          </span>
          <span className="meeting-notify-sub">
            {t('Notelet で録音・文字起こし')}
          </span>
        </div>
      </div>

      <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexShrink: 0 }}>
        <button
          type="button"
          className="meeting-notify-cta"
          onClick={async () => {
            if (isTauriRuntime()) {
              const { emit } = await import('@tauri-apps/api/event');
              await emit('overlay-start-recording');
              await closeSelf();
            }
          }}
        >
          <Mic size={12} strokeWidth={2} />
          <span>{t('録音開始')}</span>
        </button>
        <button
          type="button"
          aria-label={t('閉じる')}
          className="meeting-notify-close"
          onClick={() => void closeSelf()}
        >
          <X size={14} strokeWidth={1.75} />
        </button>
      </div>
    </div>
  );
};

export const App: React.FC = () => {
  const mode = getWindowMode();
  if (mode === 'recording-overlay' || mode === 'recording') {
    return <RecordingOverlay />;
  }
  if (mode === 'meeting-notify') {
    return <MeetingNotifyOverlay />;
  }
  return <MainApp />;
};

export default App;