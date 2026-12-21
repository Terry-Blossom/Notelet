import React, { useDeferredValue, useMemo, useState } from 'react';
import {
  CheckSquare,
  ChevronLeft,
  ChevronRight,
  Cpu,
  FileText,
  MoreHorizontal,
  Plus,
  Search,
  Settings,
  Trash2,
  Upload,
} from 'lucide-react';
import { AppSettings, ChatAnswer, Folder, Note } from '../types';
import { t } from '../i18n';
import {
  findNoteSearchMatches,
  formatDateTime,
  formatFolderName,
  formatMs,
  getNoteDateGroup,
  getNotePreviewText,
  NoteDateGroupKey,
} from '../lib/format';
import { SyncBadge } from './SyncBadge';
import { confirmDeleteDialog } from './ConfirmDialog';
import { resolveOtherDeviceRecording } from '../lib/remoteRecording';

interface HomeViewProps {
  settings: AppSettings;
  notes: Note[];
  folders: Folder[];
  onOpenNote: (noteId: string, searchQuery?: string) => void;
  onDeleteNote?: (noteId: string) => Promise<void> | void;
  onSaveNote?: (note: Note) => Promise<void>;
  onCreateManualNote: (folderId?: string) => void;
  onUploadFile?: (file: File) => Promise<void>;
  onSaveFolder: (folder: Folder) => Promise<void>;
  onDeleteFolder: (folderId: string) => Promise<void>;
  onChatSpace: (noteIds: string[], question: string, spaceId?: string | null) => Promise<ChatAnswer>;
  onGoSettings: () => void;
  localDeviceId?: string | null;
  recordingNoteId?: string | null;
}

export const HomeView: React.FC<HomeViewProps> = ({
  settings,
  notes,
  folders,
  onOpenNote,
  onDeleteNote,
  onSaveNote,
  onCreateManualNote,
  onUploadFile,
  onGoSettings,
  localDeviceId = null,
  recordingNoteId = null,
}) => {
  const fileInputRef = React.useRef<HTMLInputElement>(null);
  const now = new Date();
  const [calYear, setCalYear] = useState(now.getFullYear());
  const [calMonth, setCalMonth] = useState(now.getMonth());
  const [selectedDateKey, setSelectedDateKey] = useState<string>('');
  const [selectedSpaceId, setSelectedSpaceId] = useState<string>('all');
  const [searchQuery, setSearchQuery] = useState('');
  const deferredSearchQuery = useDeferredValue(searchQuery);
  const [contextMenu, setContextMenu] = useState<{ noteId: string; x: number; y: number } | null>(null);

  React.useEffect(() => {
    if (!contextMenu) return;
    const close = () => setContextMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setContextMenu(null);
    };
    window.addEventListener('click', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('click', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [contextMenu]);

  const noteDates = useMemo(() => {
    const map = new Set<string>();
    for (const n of notes) {
      if (n.created_at) map.add(n.created_at.slice(0, 10));
    }
    return map;
  }, [notes]);

  const calendarCells = useMemo(() => {
    const firstDay = new Date(calYear, calMonth, 1).getDay();
    const daysInMonth = new Date(calYear, calMonth + 1, 0).getDate();
    const cells: (number | null)[] = [];
    for (let i = 0; i < firstDay; i++) cells.push(null);
    for (let d = 1; d <= daysInMonth; d++) cells.push(d);
    return cells;
  }, [calYear, calMonth]);

  // 全文検索用の小文字化テキストをノート単位で一度だけ構築し、入力毎の再結合を避ける。
  const searchIndex = useMemo(() => {
    const map = new Map<string, string>();
    for (const n of notes) {
      map.set(
        n.id,
        [n.title, n.summary, n.manual_notes, ...n.segments.map((s) => s.text)]
          .join(' ')
          .toLowerCase()
      );
    }
    return map;
  }, [notes]);

  const filteredNotes = useMemo(() => {
    const q = deferredSearchQuery.trim().toLowerCase();
    return notes.filter((n) => {
      if (selectedSpaceId !== 'all' && n.folder_id !== selectedSpaceId) return false;
      if (q) {
        if (!(searchIndex.get(n.id) ?? '').includes(q)) return false;
      } else if (selectedDateKey) {
        if (!n.created_at.startsWith(selectedDateKey)) return false;
      }
      return true;
    });
  }, [notes, searchIndex, selectedSpaceId, deferredSearchQuery, selectedDateKey]);

  const openActionItems = useMemo(() => {
    const items: Array<{ note: Note; index: number; text: string; assignee?: string | null }> = [];
    for (const note of notes) {
      if (selectedSpaceId !== 'all' && note.folder_id !== selectedSpaceId) continue;
      (note.action_items ?? []).forEach((item, idx) => {
        if (!item.done && item.text.trim()) {
          items.push({ note, index: idx, text: item.text, assignee: item.assignee });
        }
      });
    }
    return items.slice(0, 12);
  }, [notes, selectedSpaceId]);

  const shiftMonth = (delta: number) => {
    const d = new Date(calYear, calMonth + delta, 1);
    setCalYear(d.getFullYear());
    setCalMonth(d.getMonth());
  };

  const folderNameById = useMemo(() => {
    const map = new Map<string, string>();
    for (const f of folders) map.set(f.id, f.name);
    return map;
  }, [folders]);

  const noteCountByFolder = useMemo(() => {
    const map = new Map<string, number>();
    for (const n of notes) {
      map.set(n.folder_id, (map.get(n.folder_id) ?? 0) + 1);
    }
    return map;
  }, [notes]);

  const notePreviewById = useMemo(() => {
    const map = new Map<string, string>();
    for (const n of notes) map.set(n.id, getNotePreviewText(n));
    return map;
  }, [notes]);

  const activeSpaceName =
    selectedSpaceId === 'all'
      ? t('すべてのスペース')
      : formatFolderName(folderNameById.get(selectedSpaceId) ?? 'スペース');

  const groupedNotes = useMemo(() => {
    const order: NoteDateGroupKey[] = ['today', 'yesterday', 'this_week', 'earlier'];
    const labels: Record<NoteDateGroupKey, string> = {
      today: t('今日'),
      yesterday: t('昨日'),
      this_week: t('今週'),
      earlier: t('それ以前'),
    };
    const buckets = new Map<NoteDateGroupKey, Note[]>();
    const refNow = new Date();
    for (const note of filteredNotes) {
      const key = getNoteDateGroup(note, refNow);
      const list = buckets.get(key) ?? [];
      list.push(note);
      buckets.set(key, list);
    }
    return order
      .filter((key) => (buckets.get(key)?.length ?? 0) > 0)
      .map((key) => ({ key, label: labels[key], items: buckets.get(key)! }));
  }, [filteredNotes]);

  const showDateGroups = !searchQuery.trim() && !selectedDateKey;

  const openContextMenuAt = (noteId: string, x: number, y: number) => {
    const menuWidth = 180;
    const menuHeight = 104;
    const margin = 8;
    const maxX = Math.max(margin, window.innerWidth - menuWidth - margin);
    const maxY = Math.max(margin, window.innerHeight - menuHeight - margin);
    setContextMenu({
      noteId,
      x: Math.min(Math.max(margin, x), maxX),
      y: Math.min(Math.max(margin, y), maxY),
    });
  };

  const renderNoteRow = (note: Note) => {
    const spaceName = formatFolderName(folderNameById.get(note.folder_id) ?? '一般');
    const otherRecording = resolveOtherDeviceRecording(note, localDeviceId);
    const isLocalRecording = recordingNoteId === note.id;
    const matches = deferredSearchQuery.trim() ? findNoteSearchMatches(note, deferredSearchQuery) : [];
    const previewText = matches.length === 0 ? (notePreviewById.get(note.id) ?? '') : '';
    return (
      <div
        key={note.id}
        className="flat-row"
        onContextMenu={(e) => {
          e.preventDefault();
          openContextMenuAt(note.id, e.clientX, e.clientY);
        }}
      >
        <button
          type="button"
          className="history-row-main"
          onClick={() => onOpenNote(note.id, searchQuery.trim() || undefined)}
        >
          <div className="row-center row-wrap">
            <strong className="home-note-title note-list-title">
              {note.title.trim() || t('無題のノート')}
            </strong>
            {otherRecording && !isLocalRecording && (
              <span className="status-chip warn">
                {t('他のデバイスで録音中（{0}）', [otherRecording.device_name])}
              </span>
            )}
          </div>
          {previewText && (
            <p className="note-list-excerpt">
              {previewText}
            </p>
          )}
          <div className="note-list-meta">
            <span className="mono-num">{formatDateTime(note.created_at)}</span>
            <span className="note-list-meta-sep" aria-hidden="true">·</span>
            <span className="mono-num">{formatMs(note.duration_sec * 1000)}</span>
            <span className="status-chip">{spaceName}</span>
          </div>
          {matches.length > 0 && (
            <div className="stack-xs">
              {matches.map((m, idx) => (
                <div key={idx} className="home-match-row">
                  <span className="status-chip shrink-0">
                    {m.source}
                  </span>
                  <span className="truncate">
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
        </button>
        <div className="home-note-actions shrink-0">
          <SyncBadge sync={note.sync} storageMode={note.storage_mode} />
          <button
            type="button"
            className="btn btn-ghost btn-icon note-row-more"
            aria-label={t('ノートの操作')}
            aria-haspopup="menu"
            aria-expanded={contextMenu?.noteId === note.id}
            onClick={(e) => {
              e.stopPropagation();
              const rect = e.currentTarget.getBoundingClientRect();
              openContextMenuAt(note.id, rect.right - 8, rect.bottom + 4);
            }}
          >
            <MoreHorizontal size={16} strokeWidth={1.75} aria-hidden="true" />
          </button>
        </div>
      </div>
    );
  };

  return (
    <div className="page-container">
      <div className="home-grid">
        {/* Main Column: Search + Space Chips + Notes + Quick AI Chat */}
        <div className="home-main-col">
          <div className="stack-md">
            <div className="row-center home-search-row">
              <div className="search-input-wrap">
                <Search size={15} strokeWidth={1.5} className="search-input-icon" />
                <input
                  className="input search-input-pill"
                  placeholder={t('ノートを検索（タイトル・要約・メモ・文字起こし）')}
                  value={searchQuery}
                  onChange={(e) => setSearchQuery(e.target.value)}
                />
              </div>
              {onUploadFile && (
                <>
                  <input
                    ref={fileInputRef}
                    type="file"
                    accept="audio/*,video/*,.wav,.mp3,.m4a,.mp4,.mov,.webm,.ogg,.flac"
                    className="hidden-input"
                    onChange={(e) => {
                      const f = e.target.files?.[0];
                      if (f) {
                        void onUploadFile(f);
                        e.target.value = '';
                      }
                    }}
                  />
                  <button
                    type="button"
                    className="btn btn-secondary"
                    onClick={() => fileInputRef.current?.click()}
                  >
                    <Upload size={14} strokeWidth={1.5} />
                    {t('音声インポート')}
                  </button>
                </>
              )}
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => onCreateManualNote(selectedSpaceId === 'all' ? 'personal' : selectedSpaceId)}
              >
                <Plus size={14} strokeWidth={1.5} />
                {t('メモを作成')}
              </button>
            </div>

            <div className="row-center row-wrap">
              <button
                type="button"
                className={`chip-filter ${selectedSpaceId === 'all' ? 'active' : ''}`}
                onClick={() => setSelectedSpaceId('all')}
              >
                {t('すべて ({0})', [notes.length])}
              </button>
              {folders.map((f) => {
                const count = noteCountByFolder.get(f.id) ?? 0;
                return (
                  <button
                    key={f.id}
                    type="button"
                    className={`chip-filter ${selectedSpaceId === f.id ? 'active' : ''}`}
                    onClick={() => setSelectedSpaceId(f.id)}
                  >
                    {formatFolderName(f.name)} ({count})
                  </button>
                );
              })}
              {selectedDateKey && !searchQuery.trim() && (
                <button
                  type="button"
                  className="chip-filter home-date-clear-btn"
                  onClick={() => setSelectedDateKey('')}
                >
                  {selectedDateKey} ×
                </button>
              )}
            </div>
          </div>

          <section className="stack-sm">
            <div className="row-between">
              <h2 className="section-title">
                {searchQuery.trim()
                  ? t('検索結果 ({0})', [filteredNotes.length])
                  : selectedDateKey
                  ? t('{0} のノート ({1})', [selectedDateKey, filteredNotes.length])
                  : t('最近のノート ({0})', [filteredNotes.length])}
              </h2>
              <span className="text-muted">{activeSpaceName}</span>
            </div>

            {filteredNotes.length === 0 ? (
              <div className="home-empty-state">
                <p className="text-muted" style={{ margin: 0 }}>
                  {t('該当するノートはありません。')}
                </p>
              </div>
            ) : showDateGroups ? (
              <div className="stack-md">
                {groupedNotes.map((group) => (
                  <div key={group.key} className="note-date-group" role="group" aria-label={group.label}>
                    <div className="note-date-group-heading">
                      <span>{group.label}</span>
                      <span className="mono-num">{group.items.length}</span>
                    </div>
                    <div className="flat-list">
                      {group.items.map(renderNoteRow)}
                    </div>
                  </div>
                ))}
              </div>
            ) : (
              <div className="flat-list">
                {filteredNotes.map(renderNoteRow)}
              </div>
            )}
          </section>

          {openActionItems.length > 0 && (
            <section className="surface-card home-card-compact">
              <div className="row-between">
                <h2 className="section-title row-center">
                  <CheckSquare size={15} strokeWidth={1.75} color="var(--accent)" />
                  {t('未完了アクションアイテム ({0})', [openActionItems.length])}
                </h2>
              </div>
              <div className="stack-sm">
                {openActionItems.map(({ note, index, text, assignee }) => (
                  <div key={`${note.id}-${index}`} className="home-action-row">
                    <label className={`home-action-label ${onSaveNote ? 'interactive' : ''}`}>
                      <input
                        type="checkbox"
                        checked={false}
                        disabled={!onSaveNote}
                        onChange={() => {
                          if (!onSaveNote) return;
                          const nextItems = (note.action_items ?? []).map((it, i) =>
                            i === index ? { ...it, done: true } : it
                          );
                          void onSaveNote({ ...note, action_items: nextItems });
                        }}
                      />
                      <span className="truncate">
                        {text}
                      </span>
                      {assignee && (
                        <span className="text-muted shrink-0">
                          {assignee}
                        </span>
                      )}
                    </label>
                    <button
                      type="button"
                      className="btn btn-ghost btn-sm shrink-0"
                      onClick={() => onOpenNote(note.id)}
                    >
                      {note.title.trim() || t('無題')}
                    </button>
                  </div>
                ))}
              </div>
            </section>
          )}
        </div>

        {/* Right Rail: Calendar + Engine Summary */}
        <aside className="home-rail">
          <section className="surface-card home-card">
            <div className="row-between">
              <strong className="mono-num">
                {t('{0}年 {1}月', [calYear, calMonth + 1])}
              </strong>
              <div className="row-center">
                <button
                  type="button"
                  aria-label={t('前月')}
                  className="btn btn-ghost btn-icon"
                  onClick={() => shiftMonth(-1)}
                >
                  <ChevronLeft size={14} strokeWidth={1.5} />
                </button>
                <button
                  type="button"
                  aria-label={t('翌月')}
                  className="btn btn-ghost btn-icon"
                  onClick={() => shiftMonth(1)}
                >
                  <ChevronRight size={14} strokeWidth={1.5} />
                </button>
              </div>
            </div>

            <div className="calendar-grid">
              {['日', '月', '火', '水', '木', '金', '土'].map((w) => (
                <div key={w} className="home-cal-weekday">
                  {t(w)}
                </div>
              ))}
              {calendarCells.map((day, idx) => {
                if (day === null) return <div key={`empty-${idx}`} />;
                const key = `${calYear}-${String(calMonth + 1).padStart(2, '0')}-${String(day).padStart(2, '0')}`;
                const isSelected = selectedDateKey === key;
                const hasNote = noteDates.has(key);
                return (
                  <button
                    key={key}
                    type="button"
                    className={`calendar-day ${isSelected ? 'selected' : ''}`}
                    onClick={() => setSelectedDateKey((prev) => (prev === key ? '' : key))}
                  >
                    <span className="mono-num">{day}</span>
                    {hasNote && <span className="calendar-day-dot" />}
                  </button>
                );
              })}
            </div>

            {selectedDateKey && (
              <button
                type="button"
                className="btn btn-ghost btn-sm align-self-start"
                onClick={() => setSelectedDateKey('')}
              >
                {t('すべての日付を表示')}
              </button>
            )}
          </section>

          <section className="surface-card home-card">
            <div className="row-between">
              <div className="row-center">
                <Cpu size={14} strokeWidth={1.5} />
                <strong className="home-engine-title">{t('エンジン')}</strong>
              </div>
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                onClick={onGoSettings}
              >
                <Settings size={12} strokeWidth={1.5} />
                {t('変更')}
              </button>
            </div>
            <div className="home-engine-list">
              <div className="row-between">
                <span className="text-muted shrink-0">ASR</span>
                <span
                  className="mono-num home-engine-value"
                  title={settings.active_asr_model_id || t('モデル未選択')}
                >
                  {settings.active_asr_model_id || t('モデル未選択')}
                </span>
              </div>
              <div className="row-between">
                <span className="text-muted shrink-0">LLM</span>
                {(() => {
                  const rawLlm =
                    settings.llm_provider === 'none'
                      ? t('未設定')
                      : settings.llm_model || settings.llm_provider;
                  const shortLlm = rawLlm.includes('/') ? rawLlm.split('/').pop() || rawLlm : rawLlm;
                  return (
                    <span
                      className="mono-num home-engine-value"
                      title={rawLlm}
                    >
                      {shortLlm}
                    </span>
                  );
                })()}
              </div>
            </div>
          </section>
        </aside>
      </div>

      {contextMenu && (
        <div
          className="context-menu"
          role="menu"
          style={{ left: `${contextMenu.x}px`, top: `${contextMenu.y}px` }}
          onClick={(e) => e.stopPropagation()}
        >
          <button
            type="button"
            className="context-menu-item"
            role="menuitem"
            onClick={() => {
              const id = contextMenu.noteId;
              setContextMenu(null);
              onOpenNote(id);
            }}
          >
            <FileText size={14} strokeWidth={1.5} />
            <span>{t('開く')}</span>
          </button>
          {onDeleteNote && (
            <button
              type="button"
              className="context-menu-item danger"
              role="menuitem"
              onClick={async () => {
                const id = contextMenu.noteId;
                setContextMenu(null);
                const ok = await confirmDeleteDialog(
                  t('このノートを削除しますか？'),
                  t('削除したノートは元に戻せません。')
                );
                if (!ok) return;
                await onDeleteNote(id);
              }}
            >
              <Trash2 size={14} strokeWidth={1.5} />
              <span>{t('削除')}</span>
            </button>
          )}
        </div>
      )}
    </div>
  );
};
