import React, { useDeferredValue, useMemo } from 'react';
import { FileText, Search } from 'lucide-react';
import { Folder, Note } from '../types';
import { findNoteSearchMatches } from '../lib/format';
import { t } from '../i18n';

export interface CommandSearchModalProps {
  open: boolean;
  query: string;
  notes: Note[];
  folders: Folder[];
  onQueryChange: (query: string) => void;
  onSelectNote: (noteId: string, query: string) => void;
  onClose: () => void;
}

export const CommandSearchModal: React.FC<CommandSearchModalProps> = ({
  open,
  query,
  notes,
  folders,
  onQueryChange,
  onSelectNote,
  onClose,
}) => {
  const deferredQuery = useDeferredValue(query);
  const folderNameById = useMemo(() => {
    const map = new Map<string, string>();
    for (const f of folders) map.set(f.id, f.name);
    return map;
  }, [folders]);
  const personalSpaceLabel = t('個人');
  const results = useMemo(() => {
    if (!open) return [];
    const trimmed = deferredQuery.trim();
    const q = trimmed.toLowerCase();
    return notes
      .filter((n) => {
        if (!q) return true;
        return [n.title, n.summary, n.manual_notes, ...n.segments.map((s) => s.text)]
          .join(' ')
          .toLowerCase()
          .includes(q);
      })
      .slice(0, 12)
      .map((n) => ({
        note: n,
        spaceName: folderNameById.get(n.folder_id) ?? personalSpaceLabel,
        matches: trimmed ? findNoteSearchMatches(n, deferredQuery) : [],
      }));
  }, [open, deferredQuery, notes, folderNameById, personalSpaceLabel]);

  if (!open) return null;

  return (
    <div
      className="settings-modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label={t('クイック検索')}
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="cmd-search-panel">
        <div style={{ display: 'flex', alignItems: 'center', gap: '8px', padding: '12px 16px', borderBottom: '1px solid var(--border-subtle)' }}>
          <Search size={16} strokeWidth={1.5} style={{ color: 'var(--text-muted)' }} />
          <input
            type="text"
            className="input"
            style={{ border: 'none', height: '32px', padding: 0 }}
            placeholder={t('ノート名、本文、文字起こしを検索...')}
            value={query}
            onChange={(e) => onQueryChange(e.target.value)}
            autoFocus
          />
          <button
            type="button"
            className="btn btn-ghost"
            style={{ height: '28px', padding: '0 8px', fontSize: '12px' }}
            onClick={onClose}
          >
            {t('閉じる')}
          </button>
        </div>
        <div style={{ overflowY: 'auto', padding: '8px', display: 'flex', flexDirection: 'column', gap: '4px', maxHeight: '360px' }}>
          {results.map(({ note: n, spaceName: sp, matches }) => {
            return (
              <button
                key={n.id}
                type="button"
                className="flat-row"
                style={{ borderBottom: 'none', padding: '8px 12px', alignItems: 'flex-start' }}
                onClick={() => onSelectNote(n.id, query.trim())}
              >
                <div style={{ display: 'flex', flexDirection: 'column', gap: '4px', minWidth: 0, flex: 1 }}>
                  <div style={{ display: 'flex', alignItems: 'center', gap: '8px', minWidth: 0 }}>
                    <FileText size={14} strokeWidth={1.5} style={{ flexShrink: 0 }} />
                    <span style={{ fontWeight: 500 }}>{n.title.trim() || t('無題のノート')}</span>
                  </div>
                  {matches.length > 0 && (
                    <div style={{ display: 'flex', flexDirection: 'column', gap: '4px', paddingLeft: '20px' }}>
                      {matches.map((m, idx) => (
                        <div
                          key={idx}
                          style={{
                            display: 'flex',
                            alignItems: 'baseline',
                            gap: '8px',
                            fontSize: '12px',
                            color: 'var(--text-secondary)',
                            lineHeight: '1.5',
                          }}
                        >
                          <span className="status-chip shrink-0">
                            {m.source}
                          </span>
                          <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                            {m.before}
                            <mark className="search-highlight">
                              {m.match}
                            </mark>
                            {m.after}
                          </span>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
                <span className="status-chip" style={{ flexShrink: 0 }}>{sp}</span>
              </button>
            );
          })}
        </div>
      </div>
    </div>
  );
};
