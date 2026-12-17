import React from 'react';
import { t } from '../i18n';

export interface ShortcutsModalProps {
  open: boolean;
  recordShortcut?: string;
  voiceTypingShortcut?: string;
  onClose: () => void;
}

export const ShortcutsModal: React.FC<ShortcutsModalProps> = ({
  open,
  recordShortcut,
  voiceTypingShortcut,
  onClose,
}) => {
  if (!open) return null;

  return (
    <div
      className="modal-backdrop"
      style={{ alignItems: 'center', paddingTop: 0 }}
      onClick={onClose}
    >
      <div
        className="command-palette"
        role="dialog"
        aria-label={t('キーボードショートカット一覧')}
        style={{ maxWidth: '480px', padding: '20px' }}
        onClick={(e) => e.stopPropagation()}
      >
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: '12px' }}>
          <strong style={{ fontSize: '15px' }}>{t('キーボードショートカット')}</strong>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t('閉じる')}
          </button>
        </div>
        <div style={{ display: 'flex', flexDirection: 'column', fontSize: '13px', gap: '8px' }}>
          {[
            [t('グローバル録音 開始/停止'), recordShortcut || 'Ctrl+Shift+R'],
            [t('音声入力（Voice Typing）'), voiceTypingShortcut || 'Ctrl+Shift+V'],
            [t('ノート・会話の全体検索'), 'Ctrl / Cmd + K'],
            [t('再生 / 一時停止（文字起こし）'), 'Space'],
            [t('5秒戻る / 5秒進む'), '← / →'],
            [t('ノート内検索（次へ / 前へ）'), 'Enter / Shift + Enter'],
            [t('ショートカット一覧を表示'), t('? または Ctrl + /')],
          ].map(([label, key]) => (
            <div
              key={label}
              style={{
                display: 'flex',
                justifyContent: 'space-between',
                alignItems: 'center',
                padding: '8px 0',
                borderBottom: '1px solid var(--border-subtle)',
              }}
            >
              <span>{label}</span>
              <span className="status-chip mono-num">{key}</span>
            </div>
          ))}
        </div>
      </div>
    </div>
  );
};
