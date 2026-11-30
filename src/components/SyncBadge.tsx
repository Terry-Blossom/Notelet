import React from 'react';
import { Cloud, CloudOff, HardDrive, Loader2 } from 'lucide-react';
import { Note, SyncState } from '../types';
import { t } from '../i18n';

interface SyncBadgeProps {
  sync?: SyncState | null;
  storageMode?: Note['storage_mode'];
}

export const SyncBadge: React.FC<SyncBadgeProps> = ({ sync, storageMode }) => {
  const status = sync?.status ?? 'local';
  const isCloudOnly = storageMode === 'cloud_only';

  if (status === 'failed') {
    const label = t('同期失敗');
    const title = sync?.error ? t('同期失敗: {0}', [sync.error]) : label;
    return (
      <span
        title={title}
        aria-label={label}
        style={{
          display: 'inline-flex',
          alignItems: 'center',
          gap: '4px',
          fontSize: '12px',
          fontWeight: 600,
          color: 'var(--danger)',
          flexShrink: 0,
        }}
      >
        <CloudOff size={14} strokeWidth={1.75} aria-hidden="true" />
        <span>{label}</span>
      </span>
    );
  }

  if (status === 'pending') {
    const label = t('同期待ち');
    return (
      <span
        title={label}
        aria-label={label}
        style={{
          display: 'inline-flex',
          alignItems: 'center',
          gap: '4px',
          fontSize: '12px',
          fontWeight: 600,
          color: 'var(--text-secondary)',
          flexShrink: 0,
        }}
      >
        <Loader2 size={14} strokeWidth={1.75} className="spin" aria-hidden="true" />
        <span>{label}</span>
      </span>
    );
  }

  if (isCloudOnly) {
    const label = t('クラウドのみ');
    const title = status === 'synced' ? t('クラウドのみ（同期済み）') : label;
    return (
      <span
        className="status-chip"
        title={title}
        aria-label={label}
        style={{
          display: 'inline-flex',
          alignItems: 'center',
          gap: '4px',
          flexShrink: 0,
        }}
      >
        <Cloud size={13} strokeWidth={1.75} aria-hidden="true" />
        <span>{label}</span>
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
