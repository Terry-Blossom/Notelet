import React, { useMemo, useState } from 'react';
import { FileText, Loader2, Search, Trash2 } from 'lucide-react';
import { Folder, Note } from '../types';
import { formatDateTime, formatMs } from '../lib/format';
import { NotionSyncBadge } from './NotionSyncBadge';
import { t } from '../i18n';

interface HistoryViewProps {
  notes: Note[];
  folders: Folder[];
  recordingNoteId?: string | null;
  onOpenNote: (noteId: string) => void;
  onCreateManualNote?: (folderId?: string) => void;
  onSaveFolder?: (folder: Folder) => Promise<void>;
  onDeleteFolder?: (folderId: string) => Promise<void>;
  onDeleteNote: (noteId: string) => Promise<void>;
}

export const HistoryView: React.FC<HistoryViewProps> = ({
  notes,
  folders,
  recordingNoteId = null,
  onOpenNote,
  onDeleteNote,
}) => {
  const [query, setQuery] = useState('');
  const [selectedFolderId, setSelectedFolderId] = useState<string>('all');
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

  const filteredNotes = useMemo(() => {
    const q = query.trim().toLowerCase();
    return notes.filter((n) => {
      if (selectedFolderId !== 'all' && n.folder_id !== selectedFolderId) return false;
      if (q) {
        const hay = [
          n.title,
          n.summary,
          n.manual_notes,
          ...n.tags,
          ...n.segments.map((s) => s.text),
        ]
          .join(' ')
          .toLowerCase();
        if (!hay.includes(q)) return false;
      }
      return true;
    });
  }, [notes, query, selectedFolderId]);

  return (
    <div className="page-container">
      <div className="history-header">
        <div className="row-center row-wrap">
          <button
            type="button"
            className={`chip-filter ${selectedFolderId === 'all' ? 'active' : ''}`}
            onClick={() => setSelectedFolderId('all')}
          >
            {t('すべて ({0})', [notes.length])}
          </button>
          {folders.map((folder) => {
            const count = notes.filter((n) => n.folder_id === folder.id).length;
            return (
              <button
                key={folder.id}
                type="button"
                className={`chip-filter ${selectedFolderId === folder.id ? 'active' : ''}`}
                onClick={() => setSelectedFolderId(folder.id)}
              >
                {folder.name} ({count})
              </button>
            );
          })}
        </div>

        <div className="history-search-wrap">
          <Search size={15} strokeWidth={1.5} className="search-input-icon" />
          <input
            aria-label={t('ノートを検索')}
            className="input search-input-pill"
            placeholder={t('キーワード、決定事項、文字起こしを検索')}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </div>
      </div>

      {filteredNotes.length === 0 ? (
        <div className="history-empty-state">
          <FileText size={24} strokeWidth={1.5} className="history-empty-icon" />
          <p className="text-secondary" style={{ margin: 0 }}>
            {t('条件に一致するノートはありません')}
          </p>
        </div>
      ) : (
        <div className="flat-list">
          {filteredNotes.map((note) => {
            const folderName = folders.find((f) => f.id === note.folder_id)?.name ?? t('個人');
            const displayTitle = note.title.trim() || t('無題のノート');
            const isNoteRec = recordingNoteId === note.id;
            return (
              <div key={note.id} className="flat-row">
                <button
                  type="button"
                  onClick={() => onOpenNote(note.id)}
                  className="history-row-main"
                >
                  <div className="row-center row-wrap">
                    <FileText size={14} strokeWidth={1.5} className="text-secondary" />
                    <strong className="home-note-title">
                      {displayTitle}
                    </strong>
                    <span className="status-chip">{folderName}</span>
                    {isNoteRec && (
                      <span className="status-chip danger">
                        <Loader2 size={12} strokeWidth={2} className="spin" />
                        {t('録音中')}
                      </span>
                    )}
                  </div>
                  <p className="text-secondary history-row-excerpt">
                    {note.summary || note.segments[0]?.text || note.manual_notes || t('文字起こしなし')}
                  </p>
                  <span className="text-muted mono-num">
                    {t('{0} ・ {1} ・ {2} セグメント', [
                      formatDateTime(note.created_at),
                      formatMs(note.duration_sec * 1000),
                      note.segments.length,
                    ])}
                  </span>
                </button>

                <div className="history-row-actions">
                  {confirmDeleteId === note.id ? (
                    <>
                      <button
                        type="button"
                        className="btn btn-danger btn-sm"
                        onClick={async () => {
                          await onDeleteNote(note.id);
                          setConfirmDeleteId(null);
                        }}
                      >
                        {t('削除する')}
                      </button>
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm"
                        onClick={() => setConfirmDeleteId(null)}
                      >
                        {t('キャンセル')}
                      </button>
                    </>
                  ) : (
                    <button
                      type="button"
                      aria-label={t('{0}を削除', [displayTitle])}
                      className="btn btn-ghost btn-icon"
                      onClick={() => setConfirmDeleteId(note.id)}
                    >
                      <Trash2 size={14} strokeWidth={1.5} />
                    </button>
                  )}
                  <NotionSyncBadge status={note.notion_sync.status} />
                </div>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
};
