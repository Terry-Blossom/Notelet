import React from 'react';
import { AppSettings } from '../../types';
import { t } from '../../i18n';

export interface GeneralSettingsPanelProps {
  settings: AppSettings;
  android: boolean;
  onUpdate: (patch: Partial<AppSettings>) => void;
}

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
