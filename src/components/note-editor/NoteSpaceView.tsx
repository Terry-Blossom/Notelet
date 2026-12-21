import React, { useDeferredValue, useEffect, useMemo, useState } from 'react';
import {
  ArrowUp,
  FileText,
  Folder as FolderIcon,
  GitMerge,
  Loader2,
  Pencil,
  Plus,
  Search,
  Square,
  Trash2,
} from 'lucide-react';
import { ChatAnswer, Folder, Note, PopupChatMessage } from '../../types';
import { findNoteSearchMatches, formatDateTime, formatFolderName, sanitizeUserErrorText } from '../../lib/format';
import { SyncBadge } from '../SyncBadge';
import { confirmDeleteDialog } from '../ConfirmDialog';
import { t } from '../../i18n';

interface NoteSpaceViewProps {
  targetFolder: Folder;
  folders: Folder[];
  notesList: Note[];
  folderNotesRaw: Note[];
  activeNoteId: string;
  recordingNoteId: string | null;
  isRecording: boolean;
  onSetViewingFolderId: (folderId: string | null) => void;
  onSelectNote?: (noteId: string) => void;
  onCreateNoteInFolder?: (folderId: string) => void;
  onSaveFolder?: (folder: Folder) => Promise<void>;
  onDeleteFolder?: (folderId: string) => Promise<void>;
  onUpdateNote: (note: Note) => void;
  onDeleteNote?: (noteId: string) => Promise<void>;
  onOpenNoteContextMenu: (menu: { noteId: string; x: number; y: number }) => void;
  onNotify: (msg: string) => void;
  spaceChatQuestion: string;
  onChangeSpaceChatQuestion: (val: string) => void;
  spaceChatBusy: boolean;
  onSetSpaceChatBusy: (busy: boolean) => void;
  onSetSpaceChatError: (err: string | null) => void;
  chatReqSeqRef: React.MutableRefObject<number>;
  composerUnifiedRef: React.RefObject<HTMLDivElement | null>;
  chatPopupOpen: boolean;
  onOpenChatPopup: () => void;
  onCloseChatHistory: () => void;
  appendToSession: (scopeKey: string, userText: string, assistantText?: string) => string;
  appendAssistantMessage: (
    sid: string,
    scopeKey: string,
    titleText: string,
    assistantMsg: PopupChatMessage
  ) => void;
  setStreamingChatText: (text: string) => void;
  onChatNote: (noteIds: string[], question: string, spaceId?: string | null) => Promise<ChatAnswer>;
  onCancelChat?: () => Promise<void>;
  renderChatPopup: (scopeKey: string, busy: boolean, isSpacePage?: boolean) => React.ReactNode;
}

export const NoteSpaceView: React.FC<NoteSpaceViewProps> = ({
  targetFolder,
  folders,
  notesList,
  folderNotesRaw,
  activeNoteId,
  recordingNoteId,
  isRecording,
  onSetViewingFolderId,
  onSelectNote,
  onCreateNoteInFolder,
  onSaveFolder,
  onDeleteFolder,
  onUpdateNote,
  onDeleteNote,
  onOpenNoteContextMenu,
  onNotify,
  spaceChatQuestion,
  onChangeSpaceChatQuestion,
  spaceChatBusy,
  onSetSpaceChatBusy,
  onSetSpaceChatError,
  chatReqSeqRef,
  composerUnifiedRef,
  chatPopupOpen,
  onOpenChatPopup,
  onCloseChatHistory,
  appendToSession,
  appendAssistantMessage,
  setStreamingChatText,
  onChatNote,
  onCancelChat,
  renderChatPopup,
}) => {
  const [editingSpaceName, setEditingSpaceName] = useState(false);
  const [spaceNameDraft, setSpaceNameDraft] = useState('');
  const [spaceSearchQuery, setSpaceSearchQuery] = useState('');
  const deferredSpaceSearchQuery = useDeferredValue(spaceSearchQuery);
  const [spaceSortOrder, setSpaceSortOrder] = useState<'newest' | 'oldest' | 'title'>('newest');
  const [spaceSelectMode, setSpaceSelectMode] = useState(false);
  const [selectedNoteIds, setSelectedNoteIds] = useState<string[]>([]);
  const [bulkMoveTargetId, setBulkMoveTargetId] = useState('');
  const [mergeOpen, setMergeOpen] = useState(false);
  const [mergeTargetId, setMergeTargetId] = useState('');

  useEffect(() => {
    setSpaceSelectMode(false);
    setSelectedNoteIds([]);
    setSpaceSearchQuery('');
    setMergeOpen(false);
  }, [targetFolder.id]);

  const untitledNoteLabel = t('無題のノート');
  const folderNotes = useMemo(() => {
    const q = deferredSpaceSearchQuery.trim().toLowerCase();
    return folderNotesRaw
      .filter((fn) => {
        if (!q) return true;
        const hay = [
          fn.title,
          fn.summary,
          fn.manual_notes,
          ...fn.segments.map((s) => s.text),
        ]
          .join(' ')
          .toLowerCase();
        return hay.includes(q);
      })
      .sort((a, b) => {
        if (spaceSortOrder === 'oldest') {
          return a.created_at.localeCompare(b.created_at);
        }
        if (spaceSortOrder === 'title') {
          return (a.title.trim() || untitledNoteLabel).localeCompare(
            b.title.trim() || untitledNoteLabel,
            'ja'
          );
        }
        return b.created_at.localeCompare(a.created_at);
      });
  }, [folderNotesRaw, deferredSpaceSearchQuery, spaceSortOrder, untitledNoteLabel]);

  const spaceSearchMatchesById = useMemo(() => {
    const map = new Map<string, ReturnType<typeof findNoteSearchMatches>>();
    if (!deferredSpaceSearchQuery.trim()) return map;
    for (const fn of folderNotes) {
      map.set(fn.id, findNoteSearchMatches(fn, deferredSpaceSearchQuery));
    }
    return map;
  }, [folderNotes, deferredSpaceSearchQuery]);

  const otherFolders = folders.filter((f) => f.id !== targetFolder.id);
  const effectiveMoveTargetId =
    bulkMoveTargetId && otherFolders.some((f) => f.id === bulkMoveTargetId)
      ? bulkMoveTargetId
      : otherFolders[0]?.id || '';
  const effectiveMergeTargetId =
    mergeTargetId && otherFolders.some((f) => f.id === mergeTargetId)
      ? mergeTargetId
      : otherFolders[0]?.id || '';
  const allSelected =
    folderNotes.length > 0 && folderNotes.every((fn) => selectedNoteIds.includes(fn.id));

  const handleSpaceAsk = async () => {
    const prompt = spaceChatQuestion.trim();
    const scopeKey = `space:${targetFolder.id}`;
    if (!prompt || spaceChatBusy) return;
    const reqSeq = ++chatReqSeqRef.current;
    onOpenChatPopup();
    onCloseChatHistory();
    const sid = appendToSession(scopeKey, prompt);
    onChangeSpaceChatQuestion('');
    setStreamingChatText('');
    onSetSpaceChatBusy(true);
    onSetSpaceChatError(null);
    try {
      const targetIds = folderNotesRaw.map((n) => n.id);
      const res = await onChatNote(targetIds, prompt, targetFolder.id);
      if (chatReqSeqRef.current !== reqSeq) return;
      if (
        !res ||
        (!res.answer?.trim() && !(res.actions?.length) && !(res.proposed_actions?.length))
      ) {
        throw new Error(t('AIから空の応答が返されました。モデル設定を確認して再試行してください。'));
      }
      const now = new Date().toISOString();
      appendAssistantMessage(sid, scopeKey, prompt, {
        role: 'assistant',
        text: res.answer,
        citations: res.citations,
        actions: res.actions,
        proposed_actions: res.proposed_actions,
        thinking: res.thinking,
        createdAt: now,
      });
    } catch (err) {
      if (chatReqSeqRef.current !== reqSeq) return;
      const detail = sanitizeUserErrorText(err);
      onSetSpaceChatError(detail || t('チャットの応答取得に失敗しました。'));
    } finally {
      if (chatReqSeqRef.current === reqSeq) {
        onSetSpaceChatBusy(false);
        setStreamingChatText('');
      }
    }
  };

  return (
    <div style={{ display: 'flex', flexDirection: 'column', flex: 1, minHeight: 0 }}>
      <div className="note-space-container">
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '12px', flexWrap: 'wrap' }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
            <FolderIcon size={20} strokeWidth={1.75} />
            {editingSpaceName && onSaveFolder ? (
              <form
                onSubmit={async (e) => {
                  e.preventDefault();
                  if (!spaceNameDraft.trim()) return;
                  await onSaveFolder({ ...targetFolder, name: spaceNameDraft.trim() });
                  setEditingSpaceName(false);
                  onNotify(t('スペース名を変更しました'));
                }}
                style={{ display: 'flex', alignItems: 'center', gap: '8px' }}
              >
                <input
                  type="text"
                  className="input"
                  style={{ height: '32px', width: 'min(200px, 100%)' }}
                  value={spaceNameDraft}
                  onChange={(e) => setSpaceNameDraft(e.target.value)}
                  autoFocus
                />
                <button type="submit" className="btn btn-primary" style={{ height: '32px' }}>
                  {t('保存')}
                </button>
                <button
                  type="button"
                  className="btn btn-ghost"
                  style={{ height: '32px' }}
                  onClick={() => setEditingSpaceName(false)}
                >
                  {t('キャンセル')}
                </button>
              </form>
            ) : (
              <>
                <h2 className="page-title">{formatFolderName(targetFolder.name)}</h2>
                {onSaveFolder && (
                  <button
                    type="button"
                    aria-label={t('スペース名を変更')}
                    title={t('スペース名を変更')}
                    className="btn btn-ghost note-space-edit-btn"
                    onClick={() => {
                      setSpaceNameDraft(targetFolder.name);
                      setEditingSpaceName(true);
                    }}
                  >
                    <Pencil size={14} strokeWidth={1.5} />
                  </button>
                )}
              </>
            )}
            <span className="status-chip">{t('{0} 件のノート', [folderNotesRaw.length])}</span>
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
            {otherFolders.length > 0 && onDeleteFolder && (
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => setMergeOpen((v) => !v)}
              >
                <GitMerge size={14} strokeWidth={1.75} />
                {t('スペースを結合')}
              </button>
            )}
            {onCreateNoteInFolder && (
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => {
                  onSetViewingFolderId(null);
                  onCreateNoteInFolder(targetFolder.id);
                }}
              >
                <Plus size={14} strokeWidth={1.75} />
                {t('新規ノート')}
              </button>
            )}
            {onDeleteFolder && targetFolder.id !== 'personal' && (
              <button
                type="button"
                className="btn btn-ghost"
                onClick={async () => {
                  const ok = await confirmDeleteDialog(
                    t('スペース「{0}」を削除しますか？', [formatFolderName(targetFolder.name)]),
                    t('スペース内のノートは「一般」スペースへ移動されます。')
                  );
                  if (!ok) return;
                  await onDeleteFolder(targetFolder.id);
                  onSetViewingFolderId(null);
                }}
              >
                <Trash2 size={14} strokeWidth={1.75} />
                {t('スペースを削除')}
              </button>
            )}
          </div>
        </div>

        {mergeOpen && otherFolders.length > 0 && onDeleteFolder && (
          <div
            className="surface-subtle"
            style={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: '12px',
              flexWrap: 'wrap',
            }}
          >
            <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
              <span style={{ fontSize: '13px', fontWeight: 500 }}>
                {targetFolder.id === 'personal'
                  ? t('このスペースに取り込むスペース:')
                  : t('結合先のスペース:')}
              </span>
              <select
                aria-label={t('結合先スペース')}
                className="input"
                style={{ width: '180px', minHeight: '32px', padding: '4px 10px' }}
                value={effectiveMergeTargetId}
                onChange={(e) => setMergeTargetId(e.target.value)}
              >
                {otherFolders.map((f) => (
                  <option key={f.id} value={f.id}>
                    {formatFolderName(f.name)}
                  </option>
                ))}
              </select>
            </div>
            <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
              <button
                type="button"
                className="btn btn-primary"
                style={{ height: '32px' }}
                onClick={async () => {
                  if (!effectiveMergeTargetId) return;
                  const keepId =
                    targetFolder.id === 'personal' ? targetFolder.id : effectiveMergeTargetId;
                  const dropId =
                    targetFolder.id === 'personal' ? effectiveMergeTargetId : targetFolder.id;
                  const movingNotes = notesList.filter((n) => n.folder_id === dropId);
                  for (const mn of movingNotes) {
                    await onUpdateNote({
                      ...mn,
                      folder_id: keepId,
                      updated_at: new Date().toISOString(),
                    });
                  }
                  await onDeleteFolder(dropId);
                  setMergeOpen(false);
                  onSetViewingFolderId(keepId);
                  onNotify(t('スペースを結合しました'));
                }}
              >
                {t('結合を実行')}
              </button>
              <button
                type="button"
                className="btn btn-ghost"
                style={{ height: '32px' }}
                onClick={() => setMergeOpen(false)}
              >
                {t('キャンセル')}
              </button>
            </div>
          </div>
        )}

        {/* Search, Sort & Bulk Select Toolbar */}
        <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
          <div style={{ position: 'relative', flex: 1, minWidth: '180px' }}>
            <Search
              size={14}
              strokeWidth={1.5}
              style={{
                position: 'absolute',
                left: '12px',
                top: '50%',
                transform: 'translateY(-50%)',
                color: 'var(--text-muted)',
              }}
            />
            <input
              type="text"
              className="input"
              style={{ height: '36px', paddingLeft: '36px' }}
              placeholder={t('このスペース内を検索...')}
              value={spaceSearchQuery}
              onChange={(e) => setSpaceSearchQuery(e.target.value)}
            />
          </div>
          <select
            aria-label={t('並び替え')}
            className="input"
            style={{ width: '132px', minHeight: '36px' }}
            value={spaceSortOrder}
            onChange={(e) =>
              setSpaceSortOrder(e.target.value as 'newest' | 'oldest' | 'title')
            }
          >
            <option value="newest">{t('新しい順')}</option>
            <option value="oldest">{t('古い順')}</option>
            <option value="title">{t('タイトル順')}</option>
          </select>
          <button
            type="button"
            className={`btn ${spaceSelectMode ? 'btn-primary' : 'btn-secondary'}`}
            style={{ height: '36px' }}
            onClick={() => {
              setSpaceSelectMode((v) => !v);
              setSelectedNoteIds([]);
            }}
          >
            {spaceSelectMode ? t('選択終了') : t('複数選択')}
          </button>
        </div>

        {spaceSelectMode && (
          <div
            className="surface-subtle"
            style={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: '12px',
              flexWrap: 'wrap',
            }}
          >
            <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
              <button
                type="button"
                className="btn btn-ghost"
                style={{ height: '32px' }}
                onClick={() => {
                  if (allSelected) {
                    setSelectedNoteIds([]);
                  } else {
                    setSelectedNoteIds(folderNotes.map((fn) => fn.id));
                  }
                }}
              >
                {allSelected ? t('すべて解除') : t('すべて選択')}
              </button>
              <span className="text-muted" style={{ fontSize: '12px' }}>
                {t('{0} 件選択中', [selectedNoteIds.length])}
              </span>
            </div>
            <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
              {otherFolders.length > 0 && (
                <>
                  <select
                    aria-label={t('一括移動先のスペース')}
                    className="input"
                    style={{ width: '150px', minHeight: '32px', padding: '4px 10px' }}
                    value={effectiveMoveTargetId}
                    onChange={(e) => setBulkMoveTargetId(e.target.value)}
                  >
                    {otherFolders.map((f) => (
                      <option key={f.id} value={f.id}>
                        {formatFolderName(f.name)}
                      </option>
                    ))}
                  </select>
                  <button
                    type="button"
                    className="btn btn-secondary"
                    style={{ height: '32px' }}
                    disabled={selectedNoteIds.length === 0 || !effectiveMoveTargetId}
                    onClick={async () => {
                      const targets = notesList.filter((n) => selectedNoteIds.includes(n.id));
                      for (const targetNote of targets) {
                        await onUpdateNote({
                          ...targetNote,
                          folder_id: effectiveMoveTargetId,
                          updated_at: new Date().toISOString(),
                        });
                      }
                      setSelectedNoteIds([]);
                      setSpaceSelectMode(false);
                      onNotify(t('{0} 件を移動しました', [targets.length]));
                    }}
                  >
                    {t('スペース移動')}
                  </button>
                </>
              )}
              {onDeleteNote && (
                <button
                  type="button"
                  className="btn btn-danger"
                  style={{ height: '32px' }}
                  disabled={selectedNoteIds.length === 0}
                  onClick={async () => {
                    const ids = [...selectedNoteIds];
                    const ok = await confirmDeleteDialog(
                      t('{0} 件のノートを削除しますか？', [ids.length]),
                      t('選択したノートをすべて削除します。この操作は取り消せません。')
                    );
                    if (!ok) return;
                    for (const id of ids) {
                      await onDeleteNote(id);
                    }
                    setSelectedNoteIds([]);
                    setSpaceSelectMode(false);
                    onNotify(t('{0} 件を削除しました', [ids.length]));
                  }}
                >
                  <Trash2 size={14} strokeWidth={1.5} />
                  {t('一括削除')}
                </button>
              )}
            </div>
          </div>
        )}

        {folderNotes.length === 0 ? (
          <div style={{ padding: '24px 0', borderTop: '1px solid var(--border-subtle)' }}>
            <p className="text-secondary" style={{ margin: '0px' }}>
              {spaceSearchQuery.trim()
                ? t('検索条件に一致するノートがありません。')
                : t('このスペースにはまだノートがありません。')}
            </p>
          </div>
        ) : (
          <div className="flat-list">
            {folderNotes.map((fn) => {
              const isFnRecording =
                recordingNoteId === fn.id || (fn.id === activeNoteId && isRecording);
              const fnTitle = fn.title.trim() || t('無題のノート');
              const isChecked = selectedNoteIds.includes(fn.id);
              return (
                <div
                  key={fn.id}
                  className="flat-row"
                  onContextMenu={(e) => {
                    e.preventDefault();
                    onOpenNoteContextMenu({ noteId: fn.id, x: e.clientX, y: e.clientY });
                  }}
                >
                  {spaceSelectMode && (
                    <input
                      type="checkbox"
                      aria-label={t('{0}を選択', [fnTitle])}
                      checked={isChecked}
                      onChange={(e) => {
                        if (e.target.checked) {
                          setSelectedNoteIds((prev) => [...prev, fn.id]);
                        } else {
                          setSelectedNoteIds((prev) => prev.filter((id) => id !== fn.id));
                        }
                      }}
                      style={{ width: '16px', height: '16px', flexShrink: 0, cursor: 'pointer' }}
                    />
                  )}
                  <button
                    type="button"
                    style={{
                      flex: 1,
                      minWidth: 0,
                      textAlign: 'left',
                      display: 'flex',
                      flexDirection: 'column',
                      gap: '4px',
                    }}
                    onClick={() => {
                      if (spaceSelectMode) {
                        setSelectedNoteIds((prev) =>
                          prev.includes(fn.id)
                            ? prev.filter((id) => id !== fn.id)
                            : [...prev, fn.id]
                        );
                      } else {
                        onSetViewingFolderId(null);
                        onSelectNote?.(fn.id);
                      }
                    }}
                  >
                    <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
                      <FileText size={15} strokeWidth={1.75} />
                      <strong style={{ fontWeight: 600 }}>{fnTitle}</strong>
                      {isFnRecording && (
                        <span className="status-chip danger" style={{ gap: '4px' }}>
                          <Loader2 size={12} strokeWidth={2} className="spin" />
                          {t('録音中')}
                        </span>
                      )}
                    </div>
                    <span className="text-muted mono-num">
                      {formatDateTime(fn.created_at)} ・ {t('{0} セグメント', [fn.segments.length])}
                    </span>
                    {deferredSpaceSearchQuery.trim() && (() => {
                      const matches = spaceSearchMatchesById.get(fn.id) ?? [];
                      if (matches.length === 0) return null;
                      return (
                        <div style={{ display: 'flex', flexDirection: 'column', gap: '4px', marginTop: '4px' }}>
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
                      );
                    })()}
                  </button>
                  <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexShrink: 0 }}>
                    <SyncBadge sync={fn.sync} storageMode={fn.storage_mode} />
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* Space Bottom Question Bar (matching Note page composer design) */}
      <div className="note-composer-wrap">
        <div ref={composerUnifiedRef} className="note-composer-unified">
          {renderChatPopup(`space:${targetFolder.id}`, spaceChatBusy, true)}
          <div className={`note-composer-box ${chatPopupOpen ? 'popup-open' : ''}`}>
            <textarea
              aria-label={t('{0}について何でも質問', [formatFolderName(targetFolder.name)])}
              className="note-composer-input"
              rows={1}
              placeholder={t('{0}について何でも質問', [formatFolderName(targetFolder.name)])}
              value={spaceChatQuestion}
              onClick={onOpenChatPopup}
              onFocus={onOpenChatPopup}
              onChange={(e) => onChangeSpaceChatQuestion(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && !e.shiftKey) {
                  e.preventDefault();
                  void handleSpaceAsk();
                }
              }}
            />
            {spaceChatBusy ? (
              <button
                type="button"
                className="note-send-btn"
                aria-label={t('送信を中止')}
                title={t('処理を中止')}
                onClick={async () => {
                  chatReqSeqRef.current += 1;
                  onSetSpaceChatBusy(false);
                  setStreamingChatText('');
                  if (onCancelChat) await onCancelChat();
                }}
              >
                <Square size={14} fill="currentColor" aria-hidden="true" />
              </button>
            ) : (
              <button
                type="button"
                className="note-send-btn"
                aria-label={t('質問を送信')}
                disabled={!spaceChatQuestion.trim()}
                onClick={() => void handleSpaceAsk()}
              >
                <ArrowUp size={18} strokeWidth={2} aria-hidden="true" />
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
};
