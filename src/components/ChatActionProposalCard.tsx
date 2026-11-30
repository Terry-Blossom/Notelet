import React, { useState } from 'react';
import { AlertCircle, AlertTriangle, Check, Loader2, Trash2, XCircle } from 'lucide-react';
import { ChatActionProposal, ChatActionResult, Note } from '../types';
import {
  ProposalBatchState,
  applyChatProposalsSequentially,
  getChatActionKindLabel,
  getDestructiveActionBadgeLabel,
  isDestructiveChatAction,
  resolveProposalTargetLabel,
} from '../lib/chatActionProposals';
import { t } from '../i18n';

interface ChatActionProposalCardProps {
  batchId: string;
  proposals: ChatActionProposal[];
  notes: Note[];
  batchState: ProposalBatchState;
  onBatchStateChange: (batchId: string, state: ProposalBatchState) => void;
  onApplyOne: (proposal: ChatActionProposal) => Promise<ChatActionResult[]>;
}

export const ChatActionProposalCard: React.FC<ChatActionProposalCardProps> = ({
  batchId,
  proposals,
  notes,
  batchState,
  onBatchStateChange,
  onApplyOne,
}) => {
  const [running, setRunning] = useState(false);
  const { status, resultsByProposalId } = batchState;
  const settled = status !== 'pending' && status !== 'running';
  const showActions = status === 'pending' && !running;

  const handleRunAll = async () => {
    if (!showActions) return;
    setRunning(true);
    onBatchStateChange(batchId, { status: 'running', resultsByProposalId: {} });
    const { resultsByProposalId: next, stopped } = await applyChatProposalsSequentially(
      proposals,
      onApplyOne
    );
    onBatchStateChange(batchId, {
      status: stopped ? 'stopped' : 'done',
      resultsByProposalId: next,
    });
    setRunning(false);
  };

  const handleCancel = () => {
    if (!showActions) return;
    onBatchStateChange(batchId, { status: 'cancelled', resultsByProposalId: {} });
  };

  return (
    <div className="chat-proposals" data-testid="chat-action-proposal-card">
      <div className="chat-proposals-title">
        <AlertCircle size={13} strokeWidth={2} />
        {settled && status === 'cancelled'
          ? t('キャンセルしました')
          : t('次の操作を実行しますか？')}
      </div>
      <ul className="chat-proposal-list">
        {proposals.map((proposal) => {
          const destructive = isDestructiveChatAction(proposal.action);
          const destructiveLabel = getDestructiveActionBadgeLabel(proposal.action);
          const result = resultsByProposalId[proposal.id];
          const kind = getChatActionKindLabel(proposal.action);
          const target = resolveProposalTargetLabel(proposal, notes);
          return (
            <li
              key={proposal.id}
              className={`chat-proposal-line${destructive ? ' chat-proposal-line--destructive' : ''}${
                result ? (result.success ? ' chat-proposal-line--ok' : ' chat-proposal-line--fail') : ''
              }`}
              data-testid={`chat-proposal-line-${proposal.id}`}
            >
              {destructiveLabel && (
                <span className="chat-proposal-destructive-badge" title={destructiveLabel}>
                  <Trash2 size={12} strokeWidth={2} aria-hidden />
                  <span>{destructiveLabel}</span>
                </span>
              )}
              <span className="chat-proposal-kind">{kind}</span>
              <span className="chat-proposal-sep" aria-hidden>
                ·
              </span>
              <span className="chat-proposal-target">{target}</span>
              <span className="chat-proposal-sep" aria-hidden>
                ·
              </span>
              <span className="chat-proposal-desc">{proposal.description}</span>
              {result && (
                <span className="chat-proposal-outcome">
                  {result.success ? (
                    <Check size={12} strokeWidth={2} color="var(--accent)" aria-hidden />
                  ) : (
                    <XCircle size={12} strokeWidth={2} color="var(--danger)" aria-hidden />
                  )}
                  <span>{result.description}</span>
                </span>
              )}
              {destructive && !result && status === 'pending' && (
                <AlertTriangle
                  size={12}
                  strokeWidth={2}
                  className="chat-proposal-destructive-icon"
                  aria-label={t('破壊的操作')}
                />
              )}
            </li>
          );
        })}
      </ul>
      {showActions && (
        <div className="chat-proposal-footer">
          <button
            type="button"
            className="btn btn-primary btn-sm"
            disabled={running}
            onClick={() => void handleRunAll()}
          >
            {running ? <Loader2 size={12} className="spin" /> : null}
            {t('すべて実行')}
          </button>
          <button
            type="button"
            className="btn btn-ghost btn-sm"
            disabled={running}
            onClick={handleCancel}
          >
            {t('キャンセル')}
          </button>
        </div>
      )}
      {status === 'running' && (
        <div className="chat-proposal-status">
          <Loader2 size={12} className="spin" />
          {t('実行中...')}
        </div>
      )}
    </div>
  );
};