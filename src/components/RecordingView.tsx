import React from 'react';
import { Pause, Play, Square, AlertTriangle, Copy, Check } from 'lucide-react';
import { AppSettings, RecordingStatus, TranscriptSegment } from '../types';
import { formatMs } from '../lib/format';
import { formatSourceFallbackMessage } from '../lib/audioSourceFallback';
import { WaveformMeter } from './WaveformMeter';
import { t } from '../i18n';

interface RecordingViewProps {
  status: RecordingStatus;
  settings: AppSettings;
  manualNotes: string;
  liveSegments: TranscriptSegment[];
  realtimeSupported: boolean;
  onChangeManualNotes: (val: string) => void;
  onPause: () => void;
  onResume: () => void;
  onStopAndFinish: () => void;
  onCopyNotice: (text: string) => void;
}

export const RecordingView: React.FC<RecordingViewProps> = ({
  status,
  settings,
  manualNotes,
  liveSegments,
  realtimeSupported,
  onChangeManualNotes,
  onPause,
  onResume,
  onStopAndFinish,
  onCopyNotice,
}) => {
  const [noticeCopied, setNoticeCopied] = React.useState(false);
  const isPaused = status.state === 'paused';
  const isError = status.state === 'error';

  const handleCopyNotice = () => {
    onCopyNotice(settings.participant_notice_text);
    setNoticeCopied(true);
    setTimeout(() => setNoticeCopied(false), 1800);
  };

  return (
    <div className="page-container">
      <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '16px', flexWrap: 'wrap' }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: '12px' }}>
          <span className={`status-chip ${isError ? 'danger' : isPaused ? 'warn' : 'danger'}`}>
            <span className="status-dot" />
            {isError ? t('録音エラー（途中データを保護）') : isPaused ? t('一時停止中') : t('録音中')}
          </span>
          <span className="mono-num" style={{ fontSize: '24px', fontWeight: 600 }}>
            {formatMs(status.elapsed_ms)}
          </span>
        </div>

        <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
          {!isError && (
            isPaused ? (
              <button type="button" className="btn btn-secondary" onClick={onResume}>
                <Play size={16} strokeWidth={1.5} />
                {t('再開')}
              </button>
            ) : (
              <button type="button" className="btn btn-secondary" onClick={onPause}>
                <Pause size={16} strokeWidth={1.5} />
                {t('一時停止')}
              </button>
            )
          )}
          <button type="button" className="btn btn-danger" onClick={onStopAndFinish}>
            <Square size={16} strokeWidth={1.5} />
            {isError ? t('途中までの録音を確認') : t('録音を停止して文字起こし')}
          </button>
        </div>
      </div>

      {/* Device & Waveform */}
      <section className="surface-card" style={{ display: 'flex', flexDirection: 'column', gap: '16px' }}>
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', flexWrap: 'wrap', gap: '8px' }}>
          <div style={{ fontSize: '14px', color: 'var(--text-secondary)' }}>
            {t('入力デバイス: ')}<strong style={{ color: 'var(--text-primary)' }}>{status.device_name || t('既定デバイス')}</strong>
          </div>
          <div className="text-muted">
            {t('ローカルWAVへ逐次保存中')}
          </div>
        </div>

        <WaveformMeter
          waveform={status.waveform}
          levelRms={status.level_rms}
          paused={isPaused || isError}
        />

        {!isError && status.fallback_reason && (
          <div
            role="status"
            className="surface-subtle"
            style={{
              display: 'flex',
              alignItems: 'center',
              gap: '12px',
              backgroundColor: 'var(--warning-bg)',
              color: 'var(--warning)',
              borderColor: 'var(--warning-border)',
            }}
          >
            <AlertTriangle size={16} strokeWidth={1.5} />
            <span style={{ fontSize: '14px' }}>
              {formatSourceFallbackMessage(status.fallback_reason, status.fallback_detail)}
            </span>
          </div>
        )}

        {status.is_silent_warning && !isPaused && !isError && (
          <div
            className="surface-subtle"
            style={{
              display: 'flex',
              alignItems: 'center',
              gap: '12px',
              backgroundColor: 'var(--warning-bg)',
              color: 'var(--warning)',
              borderColor: 'var(--warning-border)',
            }}
          >
            <AlertTriangle size={16} strokeWidth={1.5} />
            <span style={{ fontSize: '14px' }}>
              {t('音声入力が検出されていません（無音状態）。マイクのミュートや入力デバイスの選択を確認してください。')}
            </span>
          </div>
        )}

        {isError && status.error_message && (
          <div
            className="surface-subtle"
            style={{
              display: 'flex',
              flexDirection: 'column',
              gap: '8px',
              backgroundColor: 'var(--danger-bg)',
              color: 'var(--danger)',
              borderColor: 'var(--danger-border)',
            }}
          >
            <div style={{ fontWeight: 600, fontSize: '14px' }}>{status.error_message}</div>
            {status.recovery_hint && (
              <div style={{ fontSize: '14px', color: 'var(--text-primary)' }}>{status.recovery_hint}</div>
            )}
          </div>
        )}
      </section>

      {/* Participant Notice */}
      {(settings.participant_notice_enabled || settings.admin_enforced_notice) && (
        <section className="surface-subtle" style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '12px', flexWrap: 'wrap' }}>
          <div style={{ fontSize: '14px' }}>
            <div style={{ fontWeight: 600, marginBottom: '4px' }}>
              {t('参加者への案内文')}{settings.admin_enforced_notice ? t('（管理者設定）') : ''}
            </div>
            <div className="text-secondary">{settings.participant_notice_text}</div>
          </div>
          <button type="button" className="btn btn-secondary" onClick={handleCopyNotice}>
            {noticeCopied ? <Check size={16} strokeWidth={1.5} /> : <Copy size={16} strokeWidth={1.5} />}
            {noticeCopied ? t('コピー済み') : t('案内文をコピー')}
          </button>
        </section>
      )}

      {/* Live Transcript */}
      <section className="surface-card" style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
          <h2 className="section-title">{t('リアルタイム文字起こし')}</h2>
          <span className={`status-chip ${realtimeSupported ? 'ok' : ''}`}>
            {realtimeSupported ? t('リアルタイム対応') : t('録音後に文字起こし')}
          </span>
        </div>
        {liveSegments.length === 0 ? (
          !realtimeSupported ? (
            <p className="text-muted" style={{ margin: 0 }}>
              {t('選択中のモデルは録音停止後に文字起こしを実行します')}
            </p>
          ) : null
        ) : (
          <div style={{ display: 'flex', flexDirection: 'column', gap: '8px', maxHeight: '220px', overflowY: 'auto' }}>
            {liveSegments.map((seg) => (
              <div key={seg.id} style={{ display: 'flex', gap: '12px', alignItems: 'baseline' }}>
                <span className="mono-num text-muted" style={{ flexShrink: 0 }}>
                  {formatMs(seg.start_ms)}
                </span>
                <span>{seg.text}</span>
              </div>
            ))}
          </div>
        )}
      </section>

      {/* Manual Notes while Recording */}
      <section className="surface-card" style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
        <label htmlFor="live-manual-notes" className="section-title">
          {t('録音中の手入力メモ')}
        </label>
        <p className="text-muted" style={{ margin: 0 }}>
          {t('話しながら気になった点やキーワードを残すと、文字起こしと合わせて整理できます')}
        </p>
        <textarea
          id="live-manual-notes"
          className="textarea"
          style={{ minHeight: '200px' }}
          placeholder={t('議題、決定したこと、確認したい項目を入力')}
          value={manualNotes}
          onChange={(e) => onChangeManualNotes(e.target.value)}
        />
      </section>
    </div>
  );
};
