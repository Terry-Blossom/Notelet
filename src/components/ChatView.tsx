import React, { useMemo, useState } from 'react';
import {
  AlertCircle,
  ArrowUp,
  Check,
  CheckSquare,
  Copy,
  FileText,
  Loader2,
  Plus,
  Search,
  Square,
  Trash2,
} from 'lucide-react';
import { AppSettings, ChatActionProposal, ChatActionResult, ChatAnswer, ChatCitation, ChatHistoryItem, Folder, Note } from '../types';
import { formatDateTime, formatFolderName, sanitizeUserErrorText } from '../lib/format';
import { StreamingMarkdownArticle } from './StreamingMarkdownArticle';
import { ChatActionProposalCard } from './ChatActionProposalCard';
import { confirmActionDialog, confirmDeleteDialog } from './ConfirmDialog';
import { useTauriEvent } from '../lib/tauriEvents';
import { ProposalBatchState } from '../lib/chatActionProposals';
import { t } from '../i18n';

interface ChatViewProps {
  notes: Note[];
  folders: Folder[];
  chatHistory: ChatHistoryItem[];
  settings: AppSettings;
  onChatAcrossNotes: (noteIds: string[], question: string, spaceId?: string | null) => Promise<ChatAnswer>;
  onCancelChat?: () => Promise<void>;
  onApplyChatActions?: (proposals: ChatActionProposal[]) => Promise<ChatActionResult[]>;
  onClearHistory: () => Promise<void>;
  onDeleteHistoryItems?: (itemIds: string[]) => Promise<void>;
  onOpenNote: (noteId: string, timestamp?: string, excerpt?: string) => void;
  onGoSettings: () => void;
  historyDrawerOpen?: boolean;
  onHistoryDrawerOpenChange?: (open: boolean) => void;
}

interface ActiveTurn {
  id: string;
  question: string;
  answer?: ChatAnswer;
  pending?: boolean;
}

export const ChatView: React.FC<ChatViewProps> = ({
  notes,
  folders,
  chatHistory,
  settings,
  onChatAcrossNotes,
  onCancelChat,
  onApplyChatActions,
  onClearHistory,
  onDeleteHistoryItems,
  onOpenNote,
  onGoSettings,
  historyDrawerOpen = false,
  onHistoryDrawerOpenChange,
}) => {
  const [selectedSpaceId, setSelectedSpaceId] = useState<string>('all');
  const [question, setQuestion] = useState('');
  const [turns, setTurns] = useState<ActiveTurn[]>([]);
  const [selectedHistoryId, setSelectedHistoryId] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [historyQuery, setHistoryQuery] = useState('');
  const [selectMode, setSelectMode] = useState(false);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const chatReqSeqRef = React.useRef(0);

  const copyChatText = async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKey(key);
      setTimeout(() => setCopiedKey((prev) => (prev === key ? null : prev)), 1500);
    } catch {
      // ignore clipboard errors
    }
  };
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [streamingText, setStreamingText] = useState('');
  const [proposalBatches, setProposalBatches] = useState<Record<string, ProposalBatchState>>({});

  useTauriEvent<string>('chat-stream-chunk', (payload) => {
    if (typeof payload === 'string') {
      setStreamingText(payload);
    }
  });

  const normalizedProvider = (settings.llm_provider ?? '').trim();
  const llmConfigured = normalizedProvider !== '' && normalizedProvider !== 'none';

  const noteCountByFolder = useMemo(() => {
    const counts = new Map<string, number>();
    for (const n of notes) {
      if (n.folder_id) {
        counts.set(n.folder_id, (counts.get(n.folder_id) ?? 0) + 1);
      }
    }
    return counts;
  }, [notes]);

  const filteredHistory = useMemo(() => {
    const q = historyQuery.trim().toLowerCase();
    return chatHistory.filter((item) => {
      if (selectedSpaceId !== 'all' && item.space_id !== selectedSpaceId) return false;
      if (!q) return true;
      return (
        item.question.toLowerCase().includes(q) ||
        item.answer.toLowerCase().includes(q)
      );
    });
  }, [chatHistory, historyQuery, selectedSpaceId]);

  const activeHistoryItem = useMemo(
    () => chatHistory.find((h) => h.id === selectedHistoryId) ?? null,
    [chatHistory, selectedHistoryId]
  );

  const handleCitationNavigate = async (c: ChatCitation) => {
    const ok = await confirmActionDialog(
      t('「{0}」に移動しますか？', [c.note_title]),
      c.excerpt
        ? t('該当箇所 [{0}]: {1}', [c.timestamp, c.excerpt])
        : t('該当箇所: {0}', [c.timestamp]),
      t('ノートを開く')
    );
    if (ok) {
      onOpenNote(c.note_id, c.timestamp, c.excerpt);
    }
  };

  const handleCancelAsk = async () => {
    chatReqSeqRef.current += 1;
    setBusy(false);
    setStreamingText('');
    setTurns((prev) => prev.filter((turn) => !turn.pending));
    if (onCancelChat) {
      await onCancelChat();
    }
  };

  const handleAsk = async () => {
    const q = question.trim();
    if (!q || busy) return;
    const reqSeq = ++chatReqSeqRef.current;
    setBusy(true);
    setStreamingText('');
    setError(null);
    const pendingId = `pending-${Date.now()}`;
    const carriedTurns: ActiveTurn[] =
      selectedHistoryId && activeHistoryItem
        ? [
            {
              id: activeHistoryItem.id,
              question: activeHistoryItem.question,
              answer: {
                answer: activeHistoryItem.answer,
                citations: activeHistoryItem.citations,
                actions: activeHistoryItem.actions,
                thinking: activeHistoryItem.thinking,
              },
            },
          ]
        : turns;
    if (selectedHistoryId) {
      setSelectedHistoryId(null);
    }
    setTurns([...carriedTurns, { id: pendingId, question: q, pending: true }]);
    setQuestion('');
    try {
      const spaceId = selectedSpaceId === 'all' ? null : selectedSpaceId;
      const targetIds = notes
        .filter((n) => !spaceId || n.folder_id === spaceId)
        .map((n) => n.id);
      const res = await onChatAcrossNotes(targetIds, q, spaceId);
      if (chatReqSeqRef.current !== reqSeq) return;
      if (
        !res ||
        (!res.answer?.trim() && !(res.actions?.length) && !(res.proposed_actions?.length))
      ) {
        throw new Error(t('AIから空の応答が返されました。モデル設定を確認して再試行してください。'));
      }
      setTurns((prev) =>
        prev.map((turn) => (turn.id === pendingId ? { ...turn, answer: res, pending: false } : turn))
      );
    } catch (err) {
      if (chatReqSeqRef.current !== reqSeq) return;
      setTurns((prev) => prev.filter((turn) => turn.id !== pendingId));
      setQuestion((prev) => (prev.trim() ? prev : q));
      const detail = sanitizeUserErrorText(err);
      setError(detail || t('チャットの応答取得に失敗しました。'));
    } finally {
      if (chatReqSeqRef.current === reqSeq) {
        setBusy(false);
        setStreamingText('');
      }
    }
  };

  const activeSpaceName =
    selectedSpaceId === 'all'
      ? t('すべてのスペース')
      : formatFolderName(folders.find((f) => f.id === selectedSpaceId)?.name ?? 'スペース');

  const allSelected =
    filteredHistory.length > 0 && filteredHistory.every((h) => selectedIds.includes(h.id));

  const renderActions = (actions?: ChatActionResult[]) => {
    if (!actions || actions.length === 0) return null;
    return (
      <div className="chat-actions-bar">
        {actions.map((a, idx) => (
          <span key={idx} className="chat-action-chip">
            <Check size={12} strokeWidth={2} color="var(--accent)" />
            <span>{a.description}</span>
          </span>
        ))}
      </div>
    );
  };

  const defaultBatchState = (): ProposalBatchState => ({
    status: 'pending',
    resultsByProposalId: {},
  });

  const renderProposals = (batchId: string, proposals?: ChatActionProposal[]) => {
    if (!proposals || proposals.length === 0 || !onApplyChatActions) return null;
    const batchState = proposalBatches[batchId] ?? defaultBatchState();
    return (
      <ChatActionProposalCard
        batchId={batchId}
        proposals={proposals}
        notes={notes}
        batchState={batchState}
        onBatchStateChange={(id, state) =>
          setProposalBatches((prev) => ({ ...prev, [id]: state }))
        }
        onApplyOne={async (proposal) => {
          setError(null);
          try {
            return await onApplyChatActions([proposal]);
          } catch (e) {
            setError(sanitizeUserErrorText(e) || t('チャットの応答取得に失敗しました。'));
            throw e;
          }
        }}
      />
    );
  };

  const renderCitations = (citations: ChatCitation[]) => {
    if (!citations || citations.length === 0) return null;
    return (
      <div className="chat-citation-section">
        <span className="chat-citation-heading">
          {t('引用元のノート・該当箇所')}
        </span>
        <div className="stack-sm">
          {citations.map((c, idx) => (
            <button
              key={`${c.note_id}-${idx}`}
              type="button"
              className="chat-citation-card"
              onClick={() => void handleCitationNavigate(c)}
            >
              <div className="row-center row-wrap">
                <span className="inline-citation-badge" style={{ marginLeft: 0, verticalAlign: 'middle' }}>
                  {idx + 1}
                </span>
                <FileText size={13} strokeWidth={1.75} className="text-secondary" />
                <strong className="chat-citation-title">
                  {c.note_title}
                </strong>
                {c.timestamp && (
                  <span className="status-chip mono-num">
                    {c.timestamp}
                  </span>
                )}
              </div>
              {c.excerpt && (
                <div className="chat-citation-excerpt">
                  「{c.excerpt}」
                </div>
              )}
            </button>
          ))}
        </div>
      </div>
    );
  };

  return (
    <div className="chat-split">
      <div
        className={`chat-history-backdrop ${historyDrawerOpen ? 'open' : ''}`}
        onClick={() => onHistoryDrawerOpenChange?.(false)}
        aria-hidden="true"
      />
      {/* Left Rail: Searchable Conversation History */}
      <aside id="chat-history-rail" className={`chat-history-rail ${historyDrawerOpen ? 'drawer-open' : ''}`}>
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '8px' }}>
          <strong style={{ fontSize: '14px', fontWeight: 600 }}>{t('会話履歴 ({0})', [filteredHistory.length])}</strong>
          <button
            type="button"
            aria-label={t('チャット履歴を選択')}
            title={selectMode ? t('選択を終了') : t('複数選択して削除')}
            aria-pressed={selectMode}
            className={`btn btn-ghost btn-icon ${selectMode ? 'active' : ''}`}
            onClick={() => {
              setSelectMode((v) => !v);
              setSelectedIds([]);
            }}
          >
            <CheckSquare size={15} strokeWidth={1.75} />
          </button>
        </div>

        {selectMode && (
          <div className="surface-subtle chat-select-bar">
            <button
              type="button"
              className="btn btn-ghost btn-sm"
              onClick={() => {
                if (allSelected) {
                  setSelectedIds([]);
                } else {
                  setSelectedIds(filteredHistory.map((h) => h.id));
                }
              }}
            >
              {allSelected ? t('すべて解除') : t('すべて選択')}
            </button>
            <button
              type="button"
              className="btn btn-danger btn-sm"
              disabled={selectedIds.length === 0}
              onClick={async () => {
                if (selectedIds.length === 0) return;
                const ok = await confirmDeleteDialog(
                  t('{0} 件のチャット履歴を削除しますか？', [selectedIds.length]),
                  t('選択した会話履歴を削除します。この操作は取り消せません。')
                );
                if (!ok) return;
                if (onDeleteHistoryItems) {
                  await onDeleteHistoryItems(selectedIds);
                } else if (selectedIds.length === chatHistory.length) {
                  await onClearHistory();
                }
                if (selectedHistoryId && selectedIds.includes(selectedHistoryId)) {
                  setSelectedHistoryId(null);
                }
                setSelectedIds([]);
                setSelectMode(false);
              }}
            >
              <Trash2 size={12} strokeWidth={1.5} />
              {t('削除 ({0})', [selectedIds.length])}
            </button>
          </div>
        )}

        <div style={{ position: 'relative' }}>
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
            aria-label={t('会話履歴を検索')}
            className="input"
            style={{ height: '32px', paddingLeft: '32px', fontSize: '12px', backgroundColor: 'var(--bg-canvas)' }}
            placeholder={t('履歴を検索...')}
            value={historyQuery}
            onChange={(e) => setHistoryQuery(e.target.value)}
          />
        </div>

        {filteredHistory.length === 0 && !busy ? (
          <div className="text-muted" style={{ paddingTop: '8px', fontSize: '13px' }}>
            {t('履歴はありません')}
          </div>
        ) : (
          <div style={{ display: 'flex', flexDirection: 'column', gap: '4px' }}>
            {turns
              .filter((turn) => turn.pending)
              .map((turn) => (
                <div
                  key={turn.id}
                  style={{
                    display: 'flex',
                    alignItems: 'center',
                    gap: '8px',
                    padding: '8px',
                    borderRadius: '6px',
                    backgroundColor: 'var(--bg-subtle)',
                  }}
                >
                  <Loader2 size={14} strokeWidth={1.75} className="spin" style={{ color: 'var(--accent)', flexShrink: 0 }} />
                  <div style={{ minWidth: 0 }}>
                    <div style={{ fontSize: '13px', fontWeight: 500, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                      {turn.question}
                    </div>
                    <div className="text-muted">{t('思考中...')}</div>
                  </div>
                </div>
              ))}
            {filteredHistory.map((item) => {
              const isSelected = selectedHistoryId === item.id;
              const isChecked = selectedIds.includes(item.id);
              return (
                <div
                  key={item.id}
                  style={{
                    display: 'flex',
                    alignItems: 'center',
                    gap: '8px',
                    padding: '8px',
                    borderRadius: '6px',
                    backgroundColor: isSelected ? 'var(--accent-tint)' : 'transparent',
                  }}
                >
                  {selectMode && (
                    <input
                      type="checkbox"
                      aria-label={t('{0}を選択', [item.question])}
                      checked={isChecked}
                      onChange={(e) => {
                        if (e.target.checked) {
                          setSelectedIds((prev) => [...prev, item.id]);
                        } else {
                          setSelectedIds((prev) => prev.filter((id) => id !== item.id));
                        }
                      }}
                      style={{ width: '16px', height: '16px', flexShrink: 0, cursor: 'pointer' }}
                    />
                  )}
                  <button
                    type="button"
                    onClick={() => {
                      if (selectMode) {
                        setSelectedIds((prev) =>
                          prev.includes(item.id)
                            ? prev.filter((id) => id !== item.id)
                            : [...prev, item.id]
                        );
                      } else {
                        setSelectedHistoryId(item.id);
                        onHistoryDrawerOpenChange?.(false);
                      }
                    }}
                    style={{
                      flex: 1,
                      minWidth: 0,
                      overflow: 'hidden',
                      textAlign: 'left',
                      display: 'flex',
                      flexDirection: 'column',
                      gap: '4px',
                    }}
                  >
                    <span
                      title={item.question}
                      style={{
                        display: 'block',
                        width: '100%',
                        fontSize: '13px',
                        fontWeight: isSelected ? 600 : 500,
                        color: isSelected ? 'var(--accent)' : 'var(--text-primary)',
                        overflow: 'hidden',
                        textOverflow: 'ellipsis',
                        whiteSpace: 'nowrap',
                      }}
                    >
                      {item.question}
                    </span>
                    <span className="text-muted mono-num">
                      {formatDateTime(item.timestamp)}
                    </span>
                  </button>
                </div>
              );
            })}
          </div>
        )}
      </aside>

      {/* Main Chat Pane */}
      <div className="chat-main-pane" style={{ overflow: 'hidden' }}>
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '8px', flexWrap: 'wrap', flexShrink: 0 }}>
          <div style={{ display: 'flex', flexWrap: 'wrap', gap: '8px', alignItems: 'center' }}>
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
          </div>

          <button
            type="button"
            className="btn btn-secondary"
            aria-label={t('新しいチャットを作成')}
            title={t('新しいチャットを作成')}
            style={{ height: '32px', padding: '0 12px' }}
            onClick={() => {
              setSelectedHistoryId(null);
              setTurns([]);
              setQuestion('');
              setError(null);
            }}
          >
            <Plus size={15} strokeWidth={1.75} />
            <span>{t('新規チャット')}</span>
          </button>
        </div>

        {!llmConfigured && (
          <div
            style={{
              padding: '12px 16px',
              borderRadius: '8px',
              border: '1px solid var(--border-subtle)',
              backgroundColor: 'var(--bg-subtle)',
              display: 'flex',
              justifyContent: 'space-between',
              alignItems: 'center',
              gap: '12px',
              flexShrink: 0,
            }}
          >
            <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
              <AlertCircle size={16} strokeWidth={1.5} style={{ color: 'var(--warning)' }} />
              <span>{t('AIプロバイダが未設定のため、ローカル検索ベースで回答します。')}</span>
            </div>
            <button type="button" className="btn btn-secondary btn-sm" onClick={onGoSettings}>
              {t('設定へ')}
            </button>
          </div>
        )}

        {error && (
          <div
            role="alert"
            style={{
              padding: '10px 14px',
              borderRadius: '8px',
              border: '1px solid var(--danger)',
              backgroundColor: 'var(--danger-bg)',
              color: 'var(--danger)',
              fontSize: '13px',
              display: 'flex',
              justifyContent: 'space-between',
              alignItems: 'center',
              gap: '12px',
              flexShrink: 0,
            }}
          >
            <div style={{ display: 'flex', alignItems: 'center', gap: '8px', minWidth: 0 }}>
              <AlertCircle size={16} strokeWidth={1.75} style={{ flexShrink: 0 }} />
              <span style={{ wordBreak: 'break-word' }}>{error}</span>
            </div>
            <button type="button" className="btn btn-secondary btn-sm" onClick={onGoSettings}>
              {t('設定へ')}
            </button>
          </div>
        )}

        <div style={{ flex: 1, minHeight: 0, overflowY: 'auto', display: 'flex', flexDirection: 'column', gap: '16px' }}>
          {activeHistoryItem ? (
            <div style={{ display: 'flex', flexDirection: 'column', gap: '12px' }}>
              <div style={{ alignSelf: 'flex-end', maxWidth: '82%', display: 'flex', flexDirection: 'column', alignItems: 'flex-end', gap: '4px' }}>
                <div className="chat-bubble-user">
                  {activeHistoryItem.question}
                </div>
                <button
                  type="button"
                  className="btn btn-ghost"
                  style={{ height: '22px', padding: '0 6px', fontSize: '11px', color: 'var(--text-muted)' }}
                  onClick={() => void copyChatText(`h-q-${activeHistoryItem.id}`, activeHistoryItem.question)}
                >
                  {copiedKey === `h-q-${activeHistoryItem.id}` ? <Check size={11} /> : <Copy size={11} />}
                  <span style={{ marginLeft: '4px' }}>{t('コピー')}</span>
                </button>
              </div>
              <div className="chat-bubble-assistant">
                <StreamingMarkdownArticle
                  content={activeHistoryItem.answer}
                  isGenerating={false}
                  animateOnChange={false}
                  citations={activeHistoryItem.citations}
                  thinking={activeHistoryItem.thinking}
                  onCitationClick={(c) => void handleCitationNavigate(c)}
                />
                {renderActions(activeHistoryItem.actions)}
                {renderCitations(activeHistoryItem.citations)}
                <div style={{ display: 'flex', justifyContent: 'flex-end' }}>
                  <button
                    type="button"
                    className="btn btn-ghost"
                    style={{ height: '22px', padding: '0 6px', fontSize: '11px', color: 'var(--text-muted)' }}
                    onClick={() => void copyChatText(`h-a-${activeHistoryItem.id}`, activeHistoryItem.answer)}
                  >
                    {copiedKey === `h-a-${activeHistoryItem.id}` ? <Check size={11} /> : <Copy size={11} />}
                    <span style={{ marginLeft: '4px' }}>{t('コピー')}</span>
                  </button>
                </div>
              </div>
            </div>
          ) : turns.length > 0 ? (
            <div style={{ display: 'flex', flexDirection: 'column', gap: '16px' }}>
              {turns.map((turn) => (
                <div key={turn.id} style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
                  <div style={{ alignSelf: 'flex-end', maxWidth: '82%', display: 'flex', flexDirection: 'column', alignItems: 'flex-end', gap: '4px' }}>
                    <div className="chat-bubble-user">
                      {turn.question}
                    </div>
                    <button
                      type="button"
                      className="btn btn-ghost"
                      style={{ height: '22px', padding: '0 6px', fontSize: '11px', color: 'var(--text-muted)' }}
                      onClick={() => void copyChatText(`t-q-${turn.id}`, turn.question)}
                    >
                      {copiedKey === `t-q-${turn.id}` ? <Check size={11} /> : <Copy size={11} />}
                      <span style={{ marginLeft: '4px' }}>{t('コピー')}</span>
                    </button>
                  </div>
                  <div className="chat-bubble-assistant">
                    {turn.pending ? (
                      <StreamingMarkdownArticle
                        content={streamingText}
                        isGenerating={!streamingText}
                        animateOnChange={false}
                      />
                    ) : turn.answer ? (
                      <>
                        <StreamingMarkdownArticle
                          content={turn.answer.answer}
                          isGenerating={false}
                          animateOnChange
                          citations={turn.answer.citations}
                          thinking={turn.answer.thinking}
                          onCitationClick={(c) => void handleCitationNavigate(c)}
                        />
                        {renderActions(turn.answer.actions)}
                        {renderProposals(turn.id, turn.answer.proposed_actions)}
                        {renderCitations(turn.answer.citations)}
                        <div style={{ display: 'flex', justifyContent: 'flex-end' }}>
                          <button
                            type="button"
                            className="btn btn-ghost"
                            style={{ height: '22px', padding: '0 6px', fontSize: '11px', color: 'var(--text-muted)' }}
                            onClick={() => void copyChatText(`t-a-${turn.id}`, turn.answer!.answer)}
                          >
                            {copiedKey === `t-a-${turn.id}` ? <Check size={11} /> : <Copy size={11} />}
                            <span style={{ marginLeft: '4px' }}>{t('コピー')}</span>
                          </button>
                        </div>
                      </>
                    ) : null}
                  </div>
                </div>
              ))}
            </div>
          ) : (
            <div style={{ padding: '24px 0', color: 'var(--text-muted)' }}>
              {t('下の入力欄から「{0}」について何でも質問するか、左側の履歴から過去の会話を引き継げます。', [activeSpaceName])}
            </div>
          )}
        </div>

        {/* Bottom Composer Box (matching NoteEditorView's "ノートについて何でも質問") */}
        <div className="note-composer-wrap" style={{ flexShrink: 0 }}>
          <div className="note-composer-box">
            <textarea
              aria-label={t('全ノートへの質問')}
              className="note-composer-input"
              rows={1}
              placeholder={t('{0}について何でも質問', [activeSpaceName])}
              value={question}
              onChange={(e) => setQuestion(e.target.value)}
              disabled={busy}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && !e.shiftKey) {
                  e.preventDefault();
                  void handleAsk();
                }
              }}
            />
            {busy ? (
              <button
                type="button"
                className="note-send-btn"
                aria-label={t('送信を中止')}
                title={t('処理を中止')}
                onClick={() => void handleCancelAsk()}
              >
                <Square size={14} fill="currentColor" aria-hidden="true" />
              </button>
            ) : (
              <button
                type="button"
                className="note-send-btn"
                aria-label={t('質問を送信')}
                disabled={!question.trim()}
                onClick={() => void handleAsk()}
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
