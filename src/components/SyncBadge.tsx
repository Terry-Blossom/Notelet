import React from 'react';
import { AlertTriangle, Cloud, CloudOff, HardDrive, Loader2 } from 'lucide-react';
import { Note, SyncState } from '../types';
import { t } from '../i18n';

interface SyncBadgeProps {
  sync?: SyncState | null;
  storageMode?: Note['storage_mode'];
  onClick?: () => void;
  disabled?: boolean;
}

export const SyncBadge: React.FC<SyncBadgeProps> = ({ sync, storageMode, onClick, disabled }) => {
  const status = sync?.status ?? 'local';
  const isCloudOnly = storageMode === 'cloud_only';

  if (status === 'conflict') {
    const label = t('競合');
    const title = sync?.error
      ? t('同期競合: {0}', [sync.error])
      : t('同期競合があります（クリックして解決）');
    const style: React.CSSProperties = {
      display: 'inline-flex',
      alignItems: 'center',
      gap: '4px',
      fontSize: '12px',
      fontWeight: 600,
      color: 'var(--warning)',
      backgroundColor: 'var(--warning-bg)',
      border: '1px solid var(--warning-border)',
      borderRadius: 'var(--radius-pill)',
      padding: '2px 8px',
      lineHeight: 1.4,
      flexShrink: 0,
      cursor: onClick ? 'pointer' : undefined,
    };
    if (onClick) {
      return (
        <button
          type="button"
          title={title}
          aria-label={label}
          disabled={disabled}
          onClick={onClick}
          style={style}
        >
          <AlertTriangle size={13} strokeWidth={1.75} aria-hidden="true" />
          <span>{label}</span>
        </button>
      );
    }
    return (
      <span title={title} aria-label={label} style={style}>
        <AlertTriangle size={13} strokeWidth={1.75} aria-hidden="true" />
        <span>{label}</span>
      </span>
    );
  }

  if (status === 'failed') {
    const label = t('同期失敗');
    const title = sync?.error ? t('同期失敗: {0}', [sync.error]) : label;
    return (
      <span
        title={title}
        aria-label={label}
        onClick={onClick}
        style={{
          display: 'inline-flex',
          alignItems: 'center',
          gap: '4px',
          fontSize: '12px',
          fontWeight: 600,
          color: 'var(--danger)',
          flexShrink: 0,
          cursor: onClick ? 'pointer' : undefined,
        }}
      >
        <CloudOff size={14} strokeWidth={1.75} aria-hidden="true" />
        <span>{label}</span>
      </span>
    );
  }

  if (status === 'pending') {
    const label = t('同期待ち');
    if (onClick) {
      return (
        <button
          type="button"
          title={t('未同期・再試行待ちのノートを今すぐ同期')}
          aria-label={label}
          disabled={disabled}
          onClick={onClick}
          style={{
            display: 'inline-flex',
            alignItems: 'center',
            justifyContent: 'center',
            width: '24px',
            height: '24px',
            padding: 0,
            border: 'none',
            background: 'transparent',
            color: 'var(--text-secondary)',
            cursor: 'pointer',
            flexShrink: 0,
          }}
        >
          <Loader2 size={15} strokeWidth={1.75} className="spin" aria-hidden="true" />
        </button>
      );
    }
    return (
      <span
        title={label}
        aria-label={label}
        style={{
          display: 'inline-flex',
          alignItems: 'center',
          justifyContent: 'center',
          width: '24px',
          height: '24px',
          color: 'var(--text-secondary)',
          flexShrink: 0,
        }}
      >
        <Loader2 size={15} strokeWidth={1.75} className="spin" aria-hidden="true" />
      </span>
    );
  }

  if (isCloudOnly) {
    const label = t('クラウドのみ');
    const title = status === 'synced' ? t('クラウドのみ（同期済み）') : label;
    return (
      <span
        title={title}
        aria-label={label}
        style={{
          display: 'inline-flex',
          alignItems: 'center',
          justifyContent: 'center',
          width: '24px',
          height: '24px',
          color: 'var(--text-primary)',
          flexShrink: 0,
        }}
      >
        <Cloud size={15} strokeWidth={1.75} aria-hidden="true" />
      </span>
    );
  }

  if (status === 'synced') {
    const label = t('同期済み');
    return (
      <span
        title={label}
        aria-label={label}
        style={{
          display: 'inline-flex',
          alignItems: 'center',
          justifyContent: 'center',
          width: '24px',
          height: '24px',
          color: 'var(--text-primary)',
          flexShrink: 0,
        }}
      >
        <Cloud size={15} strokeWidth={1.75} aria-hidden="true" />
      </span>
    );
  }

  const localLabel = t('ローカル保存');
  return (
    <span
      title={localLabel}
      aria-label={localLabel}
      style={{
        display: 'inline-flex',
        alignItems: 'center',
        justifyContent: 'center',
        width: '24px',
        height: '24px',
        color: 'var(--text-muted)',
        flexShrink: 0,
      }}
    >
      <HardDrive size={14} strokeWidth={1.75} aria-hidden="true" />
    </span>
  );
};
