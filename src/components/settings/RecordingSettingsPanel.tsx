import React, { useEffect, useRef, useState } from 'react';
import { Mic, RefreshCw, Square } from 'lucide-react';
import { AppSettings, AudioDeviceInfo, AudioSourceMode } from '../../types';
import {
  apiListAudioDevices,
  apiStartMicTest,
  apiStopMicTest,
  isTauriRuntime,
} from '../../lib/tauri';
import { useTauriEvent } from '../../lib/tauriEvents';
import { t } from '../../i18n';

export interface RecordingSettingsPanelProps {
  settings: AppSettings;
  mobile: boolean;
  android: boolean;
  systemAudioDisabled: boolean;
  activeSourceMode: AudioSourceMode;
  onSelectSourceMode?: (mode: AudioSourceMode) => Promise<void> | void;
  onUpdate: (patch: Partial<AppSettings>) => void;
  flash: (msg: string) => void;
}

export const RecordingSettingsPanel: React.FC<RecordingSettingsPanelProps> = ({
  settings,
  mobile,
  android,
  systemAudioDisabled,
  activeSourceMode,
  onSelectSourceMode,
  onUpdate,
  flash,
}) => {
  const [micTestResult, setMicTestResult] = useState<{
    active: boolean;
    rms: number;
    peak?: number;
    elapsed_ms: number;
    device_name: string;
  } | null>(null);
  const [testingMic, setTestingMic] = useState(false);
  const micTestSessionRef = useRef(0);
  const [audioDevices, setAudioDevices] = useState<AudioDeviceInfo[]>([]);
  const [refreshingAudioDevices, setRefreshingAudioDevices] = useState(false);

  useEffect(() => {
    if (isTauriRuntime()) {
      void apiListAudioDevices()
        .then(setAudioDevices)
        .catch(() => {
          // ignore
        });
    }
  }, []);

  // マイクテストはバックエンドが継続的にレベルを配信する。終了イベントで自動的に停止する。
  useTauriEvent<{
    session: number;
    active: boolean;
    device_name: string;
    rms: number;
    peak?: number;
    elapsed_ms: number;
    error?: string | null;
  }>('mic-test-level', (payload) => {
    // 停止直後の古いセッションのイベントは無視する。
    if (payload.session !== micTestSessionRef.current) return;
    if (payload.error) {
      setTestingMic(false);
      flash(t('マイクテスト失敗: {0}', [payload.error]));
      return;
    }
    setMicTestResult({
      active: payload.active,
      rms: payload.rms,
      peak: payload.peak,
      elapsed_ms: payload.elapsed_ms,
      device_name: payload.device_name,
    });
    setTestingMic(payload.active);
  }, []);

  useEffect(() => {
    return () => {
      micTestSessionRef.current = 0;
      if (isTauriRuntime()) void apiStopMicTest().catch(() => {});
    };
  }, []);

  const refreshAudioDevices = async () => {
    setRefreshingAudioDevices(true);
    try {
      setAudioDevices(await apiListAudioDevices());
    } catch (e) {
      flash(t('マイク入力元の更新に失敗しました: {0}', [e instanceof Error ? e.message : String(e)]));
    } finally {
      setRefreshingAudioDevices(false);
    }
  };

  return (
    <section className="settings-section">
      <h3 className="settings-section-heading">{t('基本設定')}</h3>
      <div className="settings-group-card">
        <div className="settings-row">
          <div className="settings-row-label">
            <span className="settings-row-title">{t('認識言語（全モデル共通）')}</span>
          </div>
          <div className="settings-row-control">
            <select
              className="select"
              style={{ width: 'min(100%, 180px)' }}
              value={settings.language}
              onChange={(e) => onUpdate({ language: e.target.value })}
            >
              <option value="ja">{t('日本語 (ja)')}</option>
              <option value="en">{t('英語 (en)')}</option>
              <option value="auto">{t('自動判定')}</option>
            </select>
          </div>
        </div>

        <div className="settings-row settings-row-inline">
          <label htmlFor="pref-realtime-transcription" className="settings-row-label" style={{ cursor: 'pointer' }}>
            <span className="settings-row-title">
              {t('リアルタイム文字起こしを有効にする')}
            </span>
            <span className="text-muted">
              {t('ON: 録音中に 1 セッション WebSocket でリアルタイム文字起こし（完了後の二重送信なし）。OFF: 非リアルタイム（録音停止後にまとめて文字起こし）。')}
            </span>
          </label>
          <div className="settings-row-control">
            <input
              id="pref-realtime-transcription"
              type="checkbox"
              checked={settings.realtime_transcription_enabled !== false}
              onChange={(e) => onUpdate({ realtime_transcription_enabled: e.target.checked })}
            />
          </div>
        </div>

        <div className="settings-row">
          <div className="settings-row-label">
            <span className="settings-row-title">{t('録音ソース')}</span>
            <span className="text-muted">
              {systemAudioDisabled
                ? t('本体の音・両方の録音は Android 10（API 29）以上で利用できます。現在はマイク録音のみ使用できます。')
                : android
                  ? t('マイク・本体の音・両方から録音ソースを選べます（Android 10 以上では録音開始時に許可ダイアログが表示されます）')
                  : t('マイク・本体の音・両方から録音ソースを選べます')}
            </span>
          </div>
          <div className="settings-row-control" style={{ gap: '4px' }}>
            {(
              [
                { id: 'mic', label: t('マイク') },
                { id: 'system', label: t('本体音声') },
                { id: 'both', label: t('両方') },
              ] as const
            ).map((opt) => (
              <button
                key={opt.id}
                type="button"
                className={`tab-btn ${activeSourceMode === opt.id ? 'active' : ''}`}
                style={{ height: '32px', padding: '0 12px', fontSize: '12px' }}
                disabled={opt.id !== 'mic' && systemAudioDisabled}
                onClick={() => {
                  if (onSelectSourceMode) {
                    void onSelectSourceMode(opt.id);
                  } else {
                    onUpdate({ audio_source_mode: opt.id });
                  }
                }}
              >
                {opt.label}
              </button>
            ))}
          </div>
        </div>

        <div className="settings-row">
          <div className="settings-row-label">
            <span className="settings-row-title">{t('マイク入力元')}</span>
            <span className="text-muted">
              {t('録音前にマイクの反応と、マイク／PC音声（両方録音時）の音量倍率を確認・調整できます')}
            </span>
          </div>
          <div className="settings-row-control" style={{ flex: '1 1 240px', justifyContent: 'flex-end', minWidth: 0 }}>
            <select
              aria-label={t('マイク入力元')}
              className="select"
              style={{ flex: '1 1 160px', minWidth: 0, maxWidth: mobile ? '100%' : '280px' }}
              value={settings.preferred_mic_device_id ?? ''}
              onChange={(e) => onUpdate({ preferred_mic_device_id: e.target.value || null })}
            >
              <option value="">{t('既定のマイク (自動)')}</option>
              {audioDevices
                .filter((device) => device.kind === 'input')
                .map((device) => (
                  <option key={device.id} value={device.id}>
                    {device.name}
                  </option>
                ))}
            </select>
            {isTauriRuntime() && (
              <>
                <button
                  type="button"
                  className="btn btn-secondary btn-icon"
                  aria-label={t('マイク入力元を再読み込み')}
                  title={t('マイク入力元を再読み込み')}
                  disabled={refreshingAudioDevices}
                  onClick={() => void refreshAudioDevices()}
                >
                  <RefreshCw size={14} className={refreshingAudioDevices ? 'spin' : undefined} />
                </button>
                <button
                  type="button"
                  className={`btn btn-sm ${testingMic ? 'btn-primary' : 'btn-secondary'}`}
                  onClick={async () => {
                    if (testingMic) {
                      micTestSessionRef.current = 0;
                      await apiStopMicTest().catch(() => {});
                      setTestingMic(false);
                      return;
                    }
                    setMicTestResult(null);
                    setTestingMic(true);
                    try {
                      const session = await apiStartMicTest(settings.preferred_mic_device_id ?? null);
                      micTestSessionRef.current = session;
                    } catch (e) {
                      setTestingMic(false);
                      flash(t('マイクテスト失敗: {0}', [e instanceof Error ? e.message : String(e)]));
                    }
                  }}
                >
                  {testingMic ? (
                    <>
                      <Square size={12} strokeWidth={2} />
                      {t('テストを停止')}
                    </>
                  ) : (
                    <>
                      <Mic size={12} strokeWidth={2} />
                      {t('マイクをテスト')}
                    </>
                  )}
                </button>
              </>
            )}
          </div>
        </div>

        {micTestResult && (
          <div className="mic-level-row" role="status" aria-label={t('マイク入力レベル')}>
            <span className="text-muted shrink-0">{micTestResult.device_name}</span>
            <div
              className="mic-level-meter"
              role="meter"
              aria-label={t('マイク入力レベル')}
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={Math.min(
                100,
                Math.round(Math.max(micTestResult.rms * 350, (micTestResult.peak ?? 0) * 120))
              )}
            >
              <div
                className={`mic-level-fill ${micTestResult.rms < 0.002 ? 'low' : 'ok'}`}
                style={{
                  width: `${Math.min(100, Math.round(Math.max(micTestResult.rms * 350, (micTestResult.peak ?? 0) * 120)))}%`,
                }}
              />
              <span
                className="mic-level-threshold"
                title={t('検出ライン')}
                aria-hidden="true"
              />
            </div>
            {testingMic ? (
              <span className={`status-chip shrink-0 ${micTestResult.rms < 0.002 ? 'warn' : 'ok'}`}>
                {t('テスト中 {0}s', [(micTestResult.elapsed_ms / 1000).toFixed(1)])}
              </span>
            ) : (
              <span className={`status-chip shrink-0 ${micTestResult.rms < 0.002 ? 'warn' : 'ok'}`}>
                {micTestResult.rms < 0.002 ? t('入力なし/極小') : t('正常に検出')}
              </span>
            )}
          </div>
        )}
      </div>
    </section>
  );
};
