import React, { useMemo, useState } from 'react';
import { ArrowDown, Check, Copy, FileText, History, Plus, X } from 'lucide-react';
import { ChatActionProposal, ChatActionResult, ChatCitation, ChatHistoryItem, Note, PopupChatSession } from '../../types';
import { formatDateTime } from '../../lib/format';
import { StreamingMarkdownArticle } from '../StreamingMarkdownArticle';
import { ChatActionProposalCard } from '../ChatActionProposalCard';
import { ProposalBatchState } from '../../lib/chatActionProposals';
import { t } from '../../i18n';

interface NoteChatPopupProps {
  open: boolean;
  scopeKey: string;
  busy: boolean;
  isSpacePage: boolean;
  chatScope: 'note' | 'space' | 'all';
  onChangeChatScope: (scope: 'note' | 'space' | 'all') => void;
  chatHistoryOpen: boolean;
  onToggleHistory: () => void;
  onClose: () => void;
  chatSessions: PopupChatSession[];
  chatHistory: ChatHistoryItem[];
  lastSessionByScope: Record<string, string>;
  onSelectSession: (scopeKey: string, sessionId: string) => void;
  onNewChat: (scopeKey: string) => void;
  streamingChatText: string;
  errorText: string | null;
  scrollRef: React.RefObject<HTMLDivElement | null>;
  onCitationClick: (citation: ChatCitation) => void;
  notes?: Note[];
  onApplyChatActions?: (proposals: ChatActionProposal[]) => Promise<ChatActionResult[]>;
}

export const NoteChatPopup: React.FC<NoteChatPopupProps> = ({
  open,
  scopeKey,
  busy,
  isSpacePage,
  chatScope,
  onChangeChatScope,
  chatHistoryOpen,
  onToggleHistory,
  onClose,
  chatSessions,
  chatHistory,
  lastSessionByScope,
  onSelectSession,
  onNewChat,
  streamingChatText,
  errorText,
  scrollRef,
  onCitationClick,
  notes = [],
  onApplyChatActions,
}) => {
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [proposalBatches, setProposalBatches] = useState<Record<string, ProposalBatchState>>({});

  const allSortedSessions = useMemo(() => {
    if (!open) return [];
    const sessionEntries = chatSessions.map((s) => ({
      session: s,
      firstUserText: s.messages[0]?.text,
      ts: Date.parse(s.updatedAt),
    }));
    const sharedSessions: PopupChatSession[] = chatHistory
      .filter((h) => {
        const historyTs = Date.parse(h.timestamp);
        return !sessionEntries.some(
          (s) => s.firstUserText === h.question && Math.abs(s.ts - historyTs) < 60_000
        );
      })
      .map((h) => ({
        id: `shared:${h.id}`,
        scopeKey: h.space_id ? `space:${h.space_id}` : 'all',
        title: h.question.slice(0, 32),
        updatedAt: h.timestamp,
        messages: [
          { role: 'user', text: h.question, createdAt: h.timestamp },
          {
            role: 'assistant',
            text: h.answer,
            citations: h.citations,
            actions: h.actions,
            thinking: h.thinking,
            createdAt: h.timestamp,
          },
        ],
      }));
    const combined = [
      ...sessionEntries.map((e) => ({ session: e.session, ts: e.ts })),
      ...sharedSessions.map((s) => ({ session: s, ts: Date.parse(s.updatedAt) })),
    ];
    combined.sort((a, b) => {
      if (Number.isFinite(a.ts) && Number.isFinite(b.ts) && b.ts !== a.ts) {
        return b.ts - a.ts;
      }
      return b.session.updatedAt.localeCompare(a.session.updatedAt);
    });
    return combined.map((c) => c.session);
  }, [open, chatSessions, chatHistory]);

  if (!open) return null;

  const copyText = async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKey(key);
      setTimeout(() => setCopiedKey((p) => (p === key ? null : p)), 1500);
    } catch {
      // ignore clipboard errors
    }
  };

  const session = allSortedSessions.find((s) => s.id === lastSessionByScope[scopeKey]) ?? null;

  return (
    <div className="note-chat-popup" role="dialog" aria-label={t('チャット')}>
      <div className="note-chat-popup-header">
        <div className="flex-1-min" style={{ minWidth: 0 }}>
          {!isSpacePage ? (
            <div className="note-chat-scope-group" role="group" aria-label={t('検索範囲')}>
              <button
                type="button"
                aria-pressed={chatScope === 'note'}
                className={`note-chat-scope-btn ${chatScope === 'note' ? 'active' : ''}`}
                onClick={() => onChangeChatScope('note')}
              >
                {t('このノート')}
              </button>
              <button
                type="button"
                aria-pressed={chatScope === 'space'}
                className={`note-chat-scope-btn ${chatScope === 'space' ? 'active' : ''}`}
                onClick={() => onChangeChatScope('space')}
              >
                {t('スペース全体')}
              </button>
              <button
                type="button"
                aria-pressed={chatScope === 'all'}
                className={`note-chat-scope-btn ${chatScope === 'all' ? 'active' : ''}`}
                onClick={() => onChangeChatScope('all')}
              >
                {t('アプリ全体')}
              </button>
            </div>
          ) : (
            <span className="status-chip">
              {t('スペース全体')}
            </span>
          )}
        </div>
        <div className="row-center shrink-0">
          <button
            type="button"
            aria-label={t('新しいチャット')}
            title={t('新しいチャット')}
            className="btn btn-ghost btn-icon"
            onClick={() => onNewChat(scopeKey)}
          >
            <Plus size={14} strokeWidth={1.75} />
          </button>
          <button
            type="button"
            aria-label={t('チャット履歴')}
            title={t('チャット履歴')}
            aria-pressed={chatHistoryOpen}
            className={`btn btn-ghost btn-icon ${chatHistoryOpen ? 'active' : ''}`}
            onClick={onToggleHistory}
          >
            <History size={14} strokeWidth={1.75} />
          </button>
          <button
            type="button"
            aria-label={t('チャットを閉じる')}
            title={t('閉じる')}
            className="btn btn-ghost btn-icon"
            onClick={onClose}
          >
            <X size={14} strokeWidth={1.75} />
          </button>
        </div>
      </div>

      <div ref={scrollRef} className="note-chat-popup-body" style={{ position: 'relative' }}>
        {chatHistoryOpen ? (
          allSortedSessions.length === 0 ? (
            <div className="text-muted" style={{ fontSize: '13px' }}>
              {t('チャット履歴はまだありません。')}
            </div>
          ) : (
            <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
              {allSortedSessions.map((s) => (
                <button
                  key={s.id}
                  type="button"
                  className="flat-row"
                  style={{
                    padding: '8px 12px',
                    borderRadius: '8px',
                    backgroundColor: s.id === session?.id ? 'var(--bg-subtle)' : 'transparent',
                    textAlign: 'left',
                  }}
                  onClick={() => onSelectSession(scopeKey, s.id)}
                >
                  <div style={{ display: 'flex', flexDirection: 'column', gap: '4px', minWidth: 0 }}>
                    <strong
                      style={{
                        fontSize: '13px',
                        fontWeight: 500,
                        overflow: 'hidden',
                        textOverflow: 'ellipsis',
                        whiteSpace: 'nowrap',
                      }}
                    >
                      {s.title}
                    </strong>
                    <span className="text-muted mono-num">
                      {formatDateTime(s.updatedAt)} ・ {t('{0} 件のメッセージ', [s.messages.length])}
                    </span>
                  </div>
                </button>
              ))}
            </div>
          )
        ) : !session || session.messages.length === 0 ? (
          busy ? (
            <StreamingMarkdownArticle
              content={streamingChatText}
              isGenerating={!streamingChatText}
              animateOnChange={false}
            />
          ) : (
            <div className="text-muted" style={{ fontSize: '13px' }}>
              {t('下の入力欄から何でも質問できます。過去のチャットは右上の履歴ボタンから呼び出せます。')}
            </div>
          )
        ) : (
          <>
            {session.messages.map((m, idx) => (
              <div
                key={idx}
                style={{
                  alignSelf: m.role === 'user' ? 'flex-end' : 'stretch',
                  maxWidth: m.role === 'user' ? '85%' : '100%',
                  padding: m.role === 'user' ? '8px 12px' : '4px 0',
                  borderRadius: m.role === 'user' ? '12px' : '0',
                  backgroundColor: m.role === 'user' ? 'var(--ns-surface-pill)' : 'transparent',
                  fontSize: '13px',
                  display: 'flex',
                  flexDirection: 'column',
                  gap: '8px',
                }}
              >
                {m.role === 'user' ? (
                  <div style={{ display: 'flex', flexDirection: 'column', gap: '4px' }}>
                    <span>{m.text}</span>
                    <button
                      type="button"
                      className="btn btn-ghost"
                      style={{ alignSelf: 'flex-end', height: '20px', padding: '0 6px', fontSize: '11px', color: 'var(--ns-text-muted)' }}
                      onClick={() => void copyText(`u-${idx}`, m.text)}
                    >
                      {copiedKey === `u-${idx}` ? <Check size={11} /> : <Copy size={11} />}
                      <span style={{ marginLeft: '4px' }}>{t('コピー')}</span>
                    </button>
                  </div>
                ) : (
                  <>
                    <StreamingMarkdownArticle
                      content={m.text}
                      isGenerating={false}
                      citations={m.citations}
                      thinking={m.thinking}
                      onCitationClick={onCitationClick}
                    />
                    {m.actions && m.actions.length > 0 && (
                      <div className="chat-actions-bar">
                        {m.actions.map((a, aIdx) => (
                          <span key={aIdx} className="chat-action-chip">
                            <Check size={12} strokeWidth={2} color="var(--accent)" />
                            <span>{a.description}</span>
                          </span>
                        ))}
                      </div>
                    )}
                    {m.proposed_actions && m.proposed_actions.length > 0 && onApplyChatActions && (
                      <ChatActionProposalCard
                        batchId={`${session.id}-${idx}`}
                        proposals={m.proposed_actions}
                        notes={notes}
                        batchState={
                          proposalBatches[`${session.id}-${idx}`] ?? {
                            status: 'pending',
                            resultsByProposalId: {},
                          }
                        }
                        onBatchStateChange={(id, state) =>
                          setProposalBatches((prev) => ({ ...prev, [id]: state }))
                        }
                        onApplyOne={async (proposal) => onApplyChatActions([proposal])}
                      />
                    )}
                    <div style={{ display: 'flex', justifyContent: 'flex-end' }}>
                      <button
                        type="button"
                        className="btn btn-ghost"
                        style={{ height: '20px', padding: '0 6px', fontSize: '11px', color: 'var(--ns-text-muted)' }}
                        onClick={() => void copyText(`a-${idx}`, m.text)}
                      >
                        {copiedKey === `a-${idx}` ? <Check size={11} /> : <Copy size={11} />}
                        <span style={{ marginLeft: '4px' }}>{t('コピー')}</span>
                      </button>
                    </div>
                    {m.citations && m.citations.length > 0 && (
                      <div
                        style={{
                          display: 'flex',
                          flexDirection: 'column',
                          gap: '4px',
                          paddingTop: '8px',
                          borderTop: '1px solid var(--ns-border-sidebar)',
                        }}
                      >
                        <span className="chat-citation-heading">
                          {t('引用元のノート・該当箇所')}
                        </span>
                        {m.citations.map((c, cIdx) => (
                          <button
                            key={`${c.note_id}-${cIdx}`}
                            type="button"
                            onClick={() => onCitationClick(c)}
                            style={{
                              display: 'flex',
                              flexDirection: 'column',
                              gap: '4px',
                              padding: '8px',
                              borderRadius: '8px',
                              backgroundColor: 'var(--ns-bg-sidebar)',
                              border: '1px solid var(--ns-border-sidebar)',
                              textAlign: 'left',
                            }}
                          >
                            <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
                              <span
                                className="inline-citation-badge"
                                style={{ marginLeft: 0, verticalAlign: 'middle' }}
                              >
                                {cIdx + 1}
                              </span>
                              <FileText size={12} strokeWidth={1.75} />
                              <strong style={{ fontSize: '12px', fontWeight: 600 }}>{c.note_title}</strong>
                              {c.timestamp && (
                                <span className="status-chip mono-num">
                                  {c.timestamp}
                                </span>
                              )}
                            </div>
                            {c.excerpt && (
                              <div
                                style={{
                                  fontSize: '12px',
                                  color: 'var(--ns-text-secondary)',
                                  lineHeight: '1.5',
                                }}
                              >
                                「{c.excerpt}」
                              </div>
                            )}
                          </button>
                        ))}
                      </div>
                    )}
                  </>
                )}
              </div>
            ))}
            {busy && (
              <StreamingMarkdownArticle
                content={streamingChatText}
                isGenerating={!streamingChatText}
                animateOnChange={false}
              />
            )}
            <button
              type="button"
              className="note-jump-latest"
              style={{ alignSelf: 'flex-end', position: 'sticky', bottom: '4px', marginTop: '4px' }}
              onClick={() => {
                if (scrollRef.current) {
                  scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
                }
              }}
            >
              <ArrowDown size={13} strokeWidth={1.75} aria-hidden="true" />
              <span>{t('最新↓')}</span>
            </button>
          </>
        )}
        {errorText && (
          <div
            role="alert"
            style={{
              padding: '8px 12px',
              borderRadius: '8px',
              backgroundColor: 'var(--danger-bg)',
              color: 'var(--danger)',
              fontSize: '12px',
            }}
          >
            {errorText}
          </div>
        )}
      </div>
    </div>
  );
};
