import React, { useEffect, useMemo, useState } from 'react';
import { AlertTriangle, Check, Copy, Loader2, X } from 'lucide-react';
import { SyncConflictRecord, SyncConflictStrategy } from '../types';
import { formatDateTime, sanitizeUserErrorText } from '../lib/format';
import { BACK_LAYER, useBackNavigation } from '../lib/backNavigation';
import { t } from '../i18n';

export interface ConflictResolutionModalProps {
  open: boolean;
  conflicts: SyncConflictRecord[];
  onClose: () => void;
  onResolve: (conflictId: string, strategy: SyncConflictStrategy) => Promise<void> | void;
  loading?: boolean;
  error?: string | null;
}

interface ConflictPreview {
  title: string;
  updatedAt: string;
  summary: string;
  manualNotes: string;
  segmentsCount: number;
  tags: string[];
}

function stripHtmlPreview(raw: string): string {
  const cleaned = raw.replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim();
  return cleaned.length > 600 ? `${cleaned.slice(0, 600)}…` : cleaned;
}

function truncateText(raw: string, maxLen = 600): string {
  const trimmed = raw.trim();
  return trimmed.length > maxLen ? `${trimmed.slice(0, maxLen)}…` : trimmed;
}

function parsePayloadObject(
  payload: string | Record<string, unknown> | null | undefined
): Record<string, unknown> {
  if (!payload) return {};
  if (typeof payload === 'string') {
    try {
      const parsed: unknown = JSON.parse(payload);
      return parsed && typeof parsed === 'object' && !Array.isArray(parsed)
        ? (parsed as Record<string, unknown>)
        : {};
    } catch {
      return {};
    }
  }
  return typeof payload === 'object' && !Array.isArray(payload) ? payload : {};
}

function extractConflictPreview(
  payload: string | Record<string, unknown> | null | undefined,
  fallbackUpdatedAt: string
): ConflictPreview {
  const data = parsePayloadObject(payload);
  const titleCandidate =
    typeof data.title === 'string'
      ? data.title
      : typeof data.name === 'string'
      ? data.name
      : typeof data.term === 'string'
      ? data.term
      : '';
  const updatedRaw = typeof data.updated_at === 'string' && data.updated_at ? data.updated_at : fallbackUpdatedAt;
  const summary = typeof data.summary === 'string' ? truncateText(data.summary) : '';
  const manualNotes =
    typeof data.manual_notes === 'string'
      ? stripHtmlPreview(data.manual_notes)
      : typeof data.note === 'string'
      ? stripHtmlPreview(data.note)
      : '';
  const segmentsCount = Array.isArray(data.segments) ? data.segments.length : 0;
  const tags = Array.isArray(data.tags)
    ? data.tags.filter((item): item is string => typeof item === 'string')
    : [];

  return {
    title: titleCandidate.trim() || t('無題のノート'),
    updatedAt: updatedRaw,
    summary,
    manualNotes,
    segmentsCount,
    tags,
  };
}

function formatConflictReason(reason: string): string {
  switch (reason) {
    case 'version_mismatch':
      return t('バージョン不一致');
    case 'empty_segments_overwrite':
      return t('空の文字起こしでの上書き防止');
    case 'stale_timestamp':
      return t('古い更新時刻');
    default:
      return reason;
  }
}

export const ConflictResolutionModal: React.FC<ConflictResolutionModalProps> = ({
  open,
  conflicts,
  onClose,
  onResolve,
  loading = false,
  error = null,
}) => {
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [resolvingId, setResolvingId] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  useBackNavigation(open, 'conflict-resolution', onClose, BACK_LAYER.MODAL);

  useEffect(() => {
    if (!open) {
      setActionError(null);
      return;
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [onClose, open]);

  useEffect(() => {
    if (conflicts.length === 0) {
      setSelectedId(null);
      return;
    }
    if (!selectedId || !conflicts.some((c) => c.id === selectedId)) {
      setSelectedId(conflicts[0].id);
    }
  }, [conflicts, selectedId]);

  const activeConflict = useMemo(
    () => conflicts.find((c) => c.id === selectedId) ?? conflicts[0] ?? null,
    [conflicts, selectedId]
  );

  if (!open) return null;

  const handleResolve = async (conflictId: string, strategy: SyncConflictStrategy) => {
    setResolvingId(conflictId);
    setActionError(null);
    try {
      await onResolve(conflictId, strategy);
    } catch (err) {
      setActionError(sanitizeUserErrorText(err));
    } finally {
      setResolvingId(null);
    }
  };

  const localPreview = activeConflict
    ? extractConflictPreview(activeConflict.local_payload, activeConflict.local_updated_at)
    : null;
  const remotePreview = activeConflict
    ? extractConflictPreview(activeConflict.remote_payload, activeConflict.remote_updated_at)
    : null;

  const renderPreviewCard = (
    heading: string,
    preview: ConflictPreview,
    other: ConflictPreview
  ) => {
    const titleDiff = preview.title !== other.title;
    const summaryDiff = preview.summary !== other.summary;
    const manualDiff = preview.manualNotes !== other.manualNotes;
    const segDiff = preview.segmentsCount !== other.segmentsCount;
    const tagsDiff = preview.tags.join('\0') !== other.tags.join('\0');

    const fieldStyle = (diff: boolean): React.CSSProperties => ({
      padding: '8px 10px',
      borderRadius: 'var(--radius-sm)',
      backgroundColor: diff ? 'var(--warning-bg)' : 'var(--bg-subtle)',
      borderLeft: diff ? '3px solid var(--warning)' : '3px solid transparent',
      display: 'flex',
      flexDirection: 'column',
      gap: '4px',
      minWidth: 0,
    });

    const labelStyle: React.CSSProperties = {
      display: 'flex',
      alignItems: 'center',
      justifyContent: 'space-between',
      gap: '8px',
      fontSize: '12px',
      color: 'var(--text-muted)',
      fontWeight: 600,
    };

    const valueStyle: React.CSSProperties = {
      fontSize: '13px',
      color: 'var(--text-primary)',
      whiteSpace: 'pre-wrap',
      wordBreak: 'break-word',
      lineHeight: 1.5,
      maxHeight: '140px',
      overflowY: 'auto',
    };

    return (
      <section
        className="surface-card"
        aria-label={heading}
        style={{
          display: 'flex',
          flexDirection: 'column',
          gap: '10px',
          minWidth: 0,
          padding: '14px',
        }}
      >
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: '8px' }}>
          <strong style={{ fontSize: '13px', color: 'var(--text-primary)' }}>{heading}</strong>
          <span className="mono-num text-muted" style={{ fontSize: '12px' }}>
            {preview.updatedAt ? formatDateTime(preview.updatedAt) : '-'}
          </span>
        </div>

        <div style={fieldStyle(titleDiff)}>
          <div style={labelStyle}>
            <span>{t('タイトル')}</span>
            {titleDiff && <span className="status-chip warn">{t('差分あり')}</span>}
          </div>
          <div style={{ ...valueStyle, fontWeight: 600 }}>{preview.title}</div>
        </div>

        <div style={fieldStyle(summaryDiff)}>
          <div style={labelStyle}>
            <span>{t('要約')}</span>
            {summaryDiff && <span className="status-chip warn">{t('差分あり')}</span>}
          </div>
          <div style={valueStyle}>{preview.summary || '-'}</div>
        </div>

        <div style={fieldStyle(manualDiff)}>
          <div style={labelStyle}>
            <span>{t('メモ')}</span>
            {manualDiff && <span className="status-chip warn">{t('差分あり')}</span>}
          </div>
          <div style={valueStyle}>{preview.manualNotes || '-'}</div>
        </div>

        <div
          style={{
            display: 'grid',
            gridTemplateColumns: 'repeat(auto-fit, minmax(120px, 1fr))',
            gap: '8px',
          }}
        >
          <div style={fieldStyle(segDiff)}>
            <div style={labelStyle}>
              <span>{t('文字起こし件数')}</span>
            </div>
            <div className="mono-num" style={{ fontSize: '13px', color: 'var(--text-primary)' }}>
              {preview.segmentsCount}
            </div>
          </div>

          <div style={fieldStyle(tagsDiff)}>
            <div style={labelStyle}>
              <span>{t('タグ')}</span>
            </div>
            <div style={{ display: 'flex', gap: '4px', flexWrap: 'wrap' }}>
              {preview.tags.length > 0 ? (
                preview.tags.map((tag) => (
                  <span key={tag} className="status-chip">
                    {tag}
                  </span>
                ))
              ) : (
                <span className="text-muted" style={{ fontSize: '12.5px' }}>
                  -
                </span>
              )}
            </div>
          </div>
        </div>
      </section>
    );
  };

  return (
    <div
      className="settings-modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby="conflict-resolution-modal-title"
      style={{ zIndex: 280 }}
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className="surface-card"
        style={{
          width: 'min(920px, calc(100vw - 24px))',
          maxWidth: 'calc(100vw - 24px)',
          maxHeight: 'calc(100vh - 32px)',
          padding: '20px',
          display: 'flex',
          flexDirection: 'column',
          gap: '16px',
          overflowY: 'auto',
          boxShadow: 'var(--shadow-md)',
        }}
      >
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: '12px',
          }}
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap', minWidth: 0 }}>
            <AlertTriangle size={18} strokeWidth={1.75} style={{ color: 'var(--warning)', flexShrink: 0 }} aria-hidden="true" />
            <h2
              id="conflict-resolution-modal-title"
              style={{ margin: 0, fontSize: '16px', fontWeight: 600, color: 'var(--text-primary)' }}
            >
              {t('同期競合の解決')}
            </h2>
            <span className="status-chip warn mono-num">{t('{0} 件', [conflicts.length])}</span>
          </div>
          <button
            type="button"
            className="btn btn-ghost btn-icon"
            aria-label={t('閉じる')}
            onClick={onClose}
          >
            <X size={18} strokeWidth={1.75} />
          </button>
        </div>

        {(error || actionError) && (
          <div
            role="alert"
            style={{
              padding: '10px 12px',
              borderRadius: 'var(--radius-sm)',
              backgroundColor: 'var(--danger-bg)',
              border: '1px solid var(--danger-border)',
              color: 'var(--danger)',
              fontSize: '13px',
            }}
          >
            {sanitizeUserErrorText(actionError || error)}
          </div>
        )}

        {loading && conflicts.length === 0 ? (
          <div role="status" className="text-muted" style={{ display: 'flex', alignItems: 'center', gap: '8px', padding: '16px 0' }}>
            <Loader2 size={15} strokeWidth={1.75} className="spin" />
            <span>{t('読み込み中...')}</span>
          </div>
        ) : conflicts.length === 0 ? (
          <div
            style={{
              padding: '24px 16px',
              textAlign: 'center',
              color: 'var(--text-muted)',
              fontSize: '13.5px',
            }}
          >
            {t('未解決の競合はありません')}
          </div>
        ) : (
          <>
            {conflicts.length > 1 && (
              <div
                role="tablist"
                aria-label={t('同期競合の解決')}
                style={{
                  display: 'flex',
                  gap: '8px',
                  overflowX: 'auto',
                  paddingBottom: '4px',
                }}
              >
                {conflicts.map((conflict) => {
                  const preview = extractConflictPreview(conflict.local_payload, conflict.local_updated_at);
                  const isSelected = activeConflict?.id === conflict.id;
                  return (
                    <button
                      key={conflict.id}
                      type="button"
                      role="tab"
                      aria-selected={isSelected}
                      className={`btn btn-sm ${isSelected ? 'btn-primary' : 'btn-secondary'}`}
                      style={{ flexShrink: 0, maxWidth: '240px' }}
                      onClick={() => setSelectedId(conflict.id)}
                    >
                      <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                        {preview.title}
                      </span>
                    </button>
                  );
                })}
              </div>
            )}

            {activeConflict && localPreview && remotePreview && (
              <div style={{ display: 'flex', flexDirection: 'column', gap: '14px' }}>
                <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap', fontSize: '12.5px' }}>
                  <span className="status-chip warn">{formatConflictReason(activeConflict.reason)}</span>
                  <span className="status-chip mono-num">{activeConflict.entity_type}</span>
                  <span className="text-muted mono-num">
                    {`v${activeConflict.server_version}`}
                  </span>
                </div>

                <div
                  style={{
                    display: 'grid',
                    gridTemplateColumns: 'repeat(auto-fit, minmax(240px, 1fr))',
                    gap: '12px',
                  }}
                >
                  {renderPreviewCard(t('ローカル版'), localPreview, remotePreview)}
                  {renderPreviewCard(t('サーバー版'), remotePreview, localPreview)}
                </div>

                <div
                  style={{
                    display: 'flex',
                    alignItems: 'center',
                    justifyContent: 'flex-end',
                    gap: '8px',
                    flexWrap: 'wrap',
                    paddingTop: '4px',
                    borderTop: '1px solid var(--border-subtle)',
                  }}
                >
                  <button
                    type="button"
                    className="btn btn-secondary"
                    disabled={resolvingId !== null}
                    onClick={() => void handleResolve(activeConflict.id, 'keep_local')}
                  >
                    {resolvingId === activeConflict.id ? (
                      <Loader2 size={14} strokeWidth={1.75} className="spin" />
                    ) : (
                      <Check size={14} strokeWidth={1.75} />
                    )}
                    {t('ローカルを採用')}
                  </button>

                  <button
                    type="button"
                    className="btn btn-secondary"
                    disabled={resolvingId !== null}
                    onClick={() => void handleResolve(activeConflict.id, 'use_remote')}
                  >
                    {resolvingId === activeConflict.id ? (
                      <Loader2 size={14} strokeWidth={1.75} className="spin" />
                    ) : (
                      <Check size={14} strokeWidth={1.75} />
                    )}
                    {t('サーバーを採用')}
                  </button>

                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={resolvingId !== null}
                    onClick={() => void handleResolve(activeConflict.id, 'keep_both')}
                  >
                    {resolvingId === activeConflict.id ? (
                      <Loader2 size={14} strokeWidth={1.75} className="spin" />
                    ) : (
                      <Copy size={14} strokeWidth={1.75} />
                    )}
                    {t('両方残す（コピー作成）')}
                  </button>
                </div>
              </div>
            )}
          </>
        )}
      </div>
    </div>
  );
};
