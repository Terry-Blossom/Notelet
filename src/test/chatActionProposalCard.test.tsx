import React, { useState } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/react';
import { ProposalBatchState } from '../lib/chatActionProposals';
import { ChatActionProposalCard } from '../components/ChatActionProposalCard';
import { createEmptyNote } from '../lib/format';
import { ChatActionProposal } from '../types';

function makeProposal(
  id: string,
  action: string,
  description: string,
  targetId?: string
): ChatActionProposal {
  return {
    id,
    action,
    target_id: targetId,
    description,
    spec: { type: action, note_id: targetId },
  };
}

function StatefulProposalCard(
  props: Omit<
    React.ComponentProps<typeof ChatActionProposalCard>,
    'batchState' | 'onBatchStateChange'
  >
) {
  const [batchState, setBatchState] = useState<ProposalBatchState>({
    status: 'pending',
    resultsByProposalId: {},
  });
  return (
    <ChatActionProposalCard
      {...props}
      batchState={batchState}
      onBatchStateChange={(_, state) => setBatchState(state)}
    />
  );
}

describe('ChatActionProposalCard bulk approval', () => {
  const note = createEmptyNote();
  note.id = 'note-a';
  note.title = '重要ノート';

  it('lists proposed actions with kind, target, and description', () => {
    const proposals = [
      makeProposal('p1', 'rename_note', 'ノート「重要ノート」のタイトルを「新題」に変更', 'note-a'),
    ];
    render(
      <ChatActionProposalCard
        batchId="batch-1"
        proposals={proposals}
        notes={[note]}
        batchState={{ status: 'pending', resultsByProposalId: {} }}
        onBatchStateChange={vi.fn()}
        onApplyOne={vi.fn()}
      />
    );
    expect(screen.getByText('次の操作を実行しますか？')).toBeInTheDocument();
    expect(screen.getByText('ノート名の変更')).toBeInTheDocument();
    expect(screen.getByText('重要ノート')).toBeInTheDocument();
    expect(
      screen.getByText('ノート「重要ノート」のタイトルを「新題」に変更')
    ).toBeInTheDocument();
  });

  it('runs all proposals sequentially via onApplyOne', async () => {
    const p1 = makeProposal('p1', 'rename_note', 'rename one', 'note-a');
    const p2 = makeProposal('p2', 'add_tags', 'add tags', 'note-a');
    const callOrder: string[] = [];
    const onApplyOne = vi.fn(async (p: ChatActionProposal) => {
      callOrder.push(p.id);
      return [
        {
          action: p.action,
          target_id: p.target_id,
          description: `done ${p.id}`,
          success: true,
        },
      ];
    });
    render(
      <StatefulProposalCard
        batchId="batch-2"
        proposals={[p1, p2]}
        notes={[note]}
        onApplyOne={onApplyOne}
      />
    );

    fireEvent.click(screen.getByRole('button', { name: 'すべて実行' }));
    await vi.waitFor(() => expect(onApplyOne).toHaveBeenCalledTimes(2));
    expect(callOrder).toEqual(['p1', 'p2']);
    expect(onApplyOne.mock.calls[0][0]).toEqual(p1);
    expect(onApplyOne.mock.calls[1][0]).toEqual(p2);
  });

  it('does not call onApplyOne when cancelled', () => {
    const onApplyOne = vi.fn();
    const onBatchStateChange = vi.fn();
    render(
      <ChatActionProposalCard
        batchId="batch-3"
        proposals={[makeProposal('p1', 'delete_note', 'delete', 'note-a')]}
        notes={[note]}
        batchState={{ status: 'pending', resultsByProposalId: {} }}
        onBatchStateChange={onBatchStateChange}
        onApplyOne={onApplyOne}
      />
    );
    fireEvent.click(screen.getByRole('button', { name: 'キャンセル' }));
    expect(onApplyOne).not.toHaveBeenCalled();
    expect(onBatchStateChange).toHaveBeenCalledWith('batch-3', {
      status: 'cancelled',
      resultsByProposalId: {},
    });
  });

  it('shows destructive badge for delete actions', () => {
    render(
      <ChatActionProposalCard
        batchId="batch-4"
        proposals={[makeProposal('p1', 'delete_note', 'ノート「重要ノート」を削除', 'note-a')]}
        notes={[note]}
        batchState={{ status: 'pending', resultsByProposalId: {} }}
        onBatchStateChange={vi.fn()}
        onApplyOne={vi.fn()}
      />
    );
    expect(screen.getByText('削除')).toBeInTheDocument();
    expect(screen.getByTestId('chat-proposal-line-p1')).toHaveClass('chat-proposal-line--destructive');
  });

  it('stops after first failure', async () => {
    const p1 = makeProposal('p1', 'rename_note', 'ok', 'note-a');
    const p2 = makeProposal('p2', 'rename_note', 'fail', 'note-a');
    const onApplyOne = vi
      .fn()
      .mockResolvedValueOnce([
        { action: 'rename_note', description: 'ok done', success: true },
      ])
      .mockResolvedValueOnce([
        { action: 'rename_note', description: 'failed', success: false },
      ]);

    const p3 = makeProposal('p3', 'rename_note', 'never', 'note-a');
    render(
      <StatefulProposalCard
        batchId="batch-5"
        proposals={[p1, p2, p3]}
        notes={[note]}
        onApplyOne={onApplyOne}
      />
    );

    fireEvent.click(screen.getByRole('button', { name: 'すべて実行' }));
    await vi.waitFor(() => expect(onApplyOne).toHaveBeenCalledTimes(2));
    expect(onApplyOne).toHaveBeenCalledTimes(2);
    expect(await screen.findByText('failed')).toBeInTheDocument();
    expect(screen.getByTestId('chat-proposal-line-p1')).toHaveClass('chat-proposal-line--ok');
    expect(screen.getByTestId('chat-proposal-line-p2')).toHaveClass('chat-proposal-line--fail');
  });

  it('shows cancelled message and hides action buttons', () => {
    render(
      <ChatActionProposalCard
        batchId="batch-cancelled"
        proposals={[makeProposal('p1', 'delete_note', 'delete', 'note-a')]}
        notes={[note]}
        batchState={{ status: 'cancelled', resultsByProposalId: {} }}
        onBatchStateChange={vi.fn()}
        onApplyOne={vi.fn()}
      />
    );
    expect(screen.getByText('キャンセルしました')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'すべて実行' })).not.toBeInTheDocument();
  });
});