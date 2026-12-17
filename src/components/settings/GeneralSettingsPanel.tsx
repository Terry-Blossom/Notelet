import React, { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { AppSettings } from '../../types';
import { t } from '../../i18n';
import { isTauriRuntime } from '../../lib/tauri';

export interface GeneralSettingsPanelProps {
  settings: AppSettings;
  android: boolean;
  onUpdate: (patch: Partial<AppSettings>) => void;
}

/** Rust `IslandOverlayState`（`island_overlay_control` の戻り値）と同じ形。 */
interface IslandOverlayState {
  supported: boolean;
  enabled: boolean;
  permission_granted: boolean;
}

type IslandOverlayAction = 'get' | 'set' | 'request_permission';

/**
 * 設定「録音中のライブアラート」。
 * 設定の正本は Android 側 SharedPreferences のため、AppSettings には保存しない。
 */
const IslandLiveAlertSection: React.FC = () => {
  const [state, setState] = useState<IslandOverlayState | null>(null);
  const [busy, setBusy] = useState(false);

  const call = useCallback(
    async (action: IslandOverlayAction, enabled?: boolean): Promise<IslandOverlayState | null> => {
      if (!isTauriRuntime()) return null;
      setBusy(true);
      try {
        const next = await invoke<IslandOverlayState>('island_overlay_control', {
          action,
          enabled: enabled ?? null,
        });
        setState(next);
        return next;
      } catch {
        return null;
      } finally {
        setBusy(false);
      }
    },
    []
  );

  useEffect(() => {
    void call('get');
  }, [call]);

  const supported = Boolean(state?.supported);
  const enabled = Boolean(state?.enabled);
  const permissionGranted = Boolean(state?.permission_granted);

  return (
    <section className="settings-section">
      <div>
        <h3 className="settings-section-heading">{t('録音中のライブアラート')}</h3>
        <p className="text-muted" style={{ margin: '4px 0 0' }}>
          {t('録音中に他アプリの上部へ波形と経過時間を常時表示します（既定 OFF）。')}
        </p>
      </div>
      <div className="settings-group-card">
        <div className="settings-row">
          <label
            htmlFor="pref-live-alert"
            className="settings-row-label"
            style={{ cursor: 'pointer' }}
          >
            <span className="settings-row-title">{t('録音中のライブアラート')}</span>
            <span className="text-muted">
              {t('表示をタップすると展開し、一時停止・再開・停止を操作できます。')}
            </span>
          </label>
          <div className="settings-row-control">
            <input
              id="pref-live-alert"
              type="checkbox"
              checked={enabled}
              disabled={!supported || busy}
              onChange={(e) => {
                void call('set', e.target.checked);
              }}
            />
          </div>
        </div>
        {!supported && state !== null && (
          <div className="settings-row">
            <div className="settings-row-label">
              <span className="text-muted">
                {t('この端末の Android バージョンではフローティング表示に対応していません。')}
              </span>
            </div>
          </div>
        )}
        {enabled && !permissionGranted && (
          <div className="settings-row">
            <div className="settings-row-label">
              <span className="settings-row-title">{t('オーバーレイ権限が必要です')}</span>
              <span className="text-muted">
                {t('「他のアプリの上に重ねて表示」を許可するとアイランドが表示されます。')}
              </span>
            </div>
            <div className="settings-row-control">
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                disabled={busy}
                onClick={() => {
                  void call('request_permission');
                }}
              >
                {t('権限を許可する')}
              </button>
            </div>
          </div>
        )}
      </div>
    </section>
  );
};

export const GeneralSettingsPanel: React.FC<GeneralSettingsPanelProps> = ({
  settings,
  android,
  onUpdate,
}) => {
  return (
    <div className="stack-xl">
      <section className="settings-section">
        <h2 className="section-title">{t('外観・言語')}</h2>
        <div className="settings-group-card">
          <div className="settings-row">
            <div className="settings-row-label">
              <span className="settings-row-title">{t('カラーテーマ')}</span>
            </div>
            <div className="settings-row-control">
              <select
                aria-label={t('カラーテーマ')}
                className="select"
                style={{ width: 'min(100%, 180px)' }}
                value={settings.theme ?? 'light'}
                onChange={(e) => onUpdate({ theme: e.target.value as 'light' | 'dark' | 'system' })}
              >
                <option value="light">{t('ライト')}</option>
                <option value="dark">{t('ダーク')}</option>
                <option value="system">{t('OS設定に合わせる')}</option>
              </select>
            </div>
          </div>
          <div className="settings-row">
            <div className="settings-row-label">
              <span className="settings-row-title">{t('表示言語')}</span>
            </div>
            <div className="settings-row-control">
              <select
                aria-label={t('表示言語')}
                className="select"
                style={{ width: 'min(100%, 180px)' }}
                value={settings.ui_language ?? 'en'}
                onChange={(e) => onUpdate({ ui_language: e.target.value as 'en' | 'ja' })}
              >
                <option value="en">English</option>
                <option value="ja">{t('日本語')}</option>
              </select>
            </div>
          </div>
        </div>
      </section>

      {android && <IslandLiveAlertSection />}

      {android && (
        <section className="settings-section">
          <div>
            <h3 className="settings-section-heading">{t('録音中の通知')}</h3>
            <p className="text-muted" style={{ margin: '4px 0 0' }}>
              {t('録音中は文字起こしを通知バーに常時表示します。')}
            </p>
          </div>
          <div className="settings-group-card">
            <div className="settings-row">
              <label htmlFor="pref-lockscreen-transcript" className="settings-row-label" style={{ cursor: 'pointer' }}>
                <span className="settings-row-title">
                  {t('ロック画面に文字起こし内容を表示')}
                </span>
                <span className="text-muted">
                  {t('OFF のときはロック画面に「録音中」だけを表示します（既定 OFF）。')}
                </span>
              </label>
              <div className="settings-row-control">
                <input
                  id="pref-lockscreen-transcript"
                  type="checkbox"
                  checked={Boolean(settings.show_transcript_on_lock_screen)}
                  onChange={(e) => onUpdate({ show_transcript_on_lock_screen: e.target.checked })}
                />
              </div>
            </div>
          </div>
        </section>
      )}

      {!android && (
        <section className="settings-section">
          <div>
            <h3 className="settings-section-heading">{t('ショートカットキー')}</h3>
            <p className="text-muted" style={{ margin: '4px 0 0' }}>
              {t('どのアプリを開いていても録音や音声入力を呼び出せます。')}
            </p>
          </div>
          <div className="settings-group-card">
            <div className="settings-row">
              <label htmlFor="shortcut-record" className="settings-row-label">
                <span className="settings-row-title">{t('録音開始 / 停止')}</span>
              </label>
              <div className="settings-row-control" style={{ flex: '1 1 200px', maxWidth: '280px' }}>
                <input
                  id="shortcut-record"
                  type="text"
                  className="input mono-num"
                  value={settings.record_shortcut}
                  onChange={(e) => onUpdate({ record_shortcut: e.target.value })}
                />
              </div>
            </div>
            <div className="settings-row">
              <label htmlFor="shortcut-voice-typing" className="settings-row-label">
                <span className="settings-row-title">{t('音声入力 (Voice Typing)')}</span>
              </label>
              <div className="settings-row-control" style={{ flex: '1 1 200px', maxWidth: '280px' }}>
                <input
                  id="shortcut-voice-typing"
                  type="text"
                  className="input mono-num"
                  value={settings.voice_typing_shortcut}
                  onChange={(e) => onUpdate({ voice_typing_shortcut: e.target.value })}
                />
              </div>
            </div>
          </div>
        </section>
      )}

      <details className="settings-advanced">
        <summary className="settings-advanced-summary">
          {t('高度な再生・通知設定（リマインダー・無音スキップ）')}
        </summary>
        <div className="settings-advanced-body">
          <div className="settings-row">
            <label htmlFor="pref-cal-reminder" className="settings-row-label" style={{ cursor: 'pointer' }}>
              <span className="settings-row-title">
                {t('カレンダー予定の開始前に録音リマインダーを表示する')}
              </span>
            </label>
            <div className="settings-row-control">
              <input
                id="pref-cal-reminder"
                type="checkbox"
                checked={Boolean(settings.calendar_reminder_enabled)}
                onChange={(e) => onUpdate({ calendar_reminder_enabled: e.target.checked })}
              />
            </div>
          </div>
          <div className="settings-row">
            <label htmlFor="pref-silence-skip" className="settings-row-label" style={{ cursor: 'pointer' }}>
              <span className="settings-row-title">
                {t('無音スキップ機能を有効にする（クラウド送信時の無音トリミング・再生時早送り）')}
              </span>
            </label>
            <div className="settings-row-control">
              <input
                id="pref-silence-skip"
                type="checkbox"
                checked={Boolean(settings.silence_skip_enabled)}
                onChange={(e) => onUpdate({ silence_skip_enabled: e.target.checked })}
              />
            </div>
          </div>
        </div>
      </details>
    </div>
  );
};
