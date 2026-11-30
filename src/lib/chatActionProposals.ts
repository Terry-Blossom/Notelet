import { ChatActionProposal, ChatActionResult, Note } from '../types';
import { t } from '../i18n';

const DESTRUCTIVE_ACTIONS = new Set([
  'delete_note',
  'delete_folder',
  'update_summary',
  'update_manual_notes',
  'remove_tags',
]);

const ACTION_KIND_I18N: Record<string, string> = {
  rename_note: 'ノート名の変更',
  move_note_folder: 'カテゴリ移動',
  create_folder: 'カテゴリ作成',
  rename_folder: 'カテゴリ名の変更',
  delete_folder: 'カテゴリ削除',
  add_tags: 'タグ追加',
  remove_tags: 'タグ削除',
  update_summary: '要約の上書き',
  update_manual_notes: 'メモの上書き',
  rename_speaker: '話者名の変更',
  add_action_item: 'アクション項目追加',
  create_note: 'ノート作成',
  delete_note: 'ノート削除',
};

export type ProposalBatchStatus = 'pending' | 'running' | 'done' | 'cancelled' | 'stopped';

export interface ProposalBatchState {
  status: ProposalBatchStatus;
  /** proposal id → result (if executed) */
  resultsByProposalId: Record<string, ChatActionResult>;
}

export function isDestructiveChatAction(action: string): boolean {
  return DESTRUCTIVE_ACTIONS.has(action);
}

export function getDestructiveActionBadgeLabel(action: string): string | null {
  if (!isDestructiveChatAction(action)) return null;
  if (action === 'update_summary' || action === 'update_manual_notes') {
    return t('上書き');
  }
  if (action === 'remove_tags') {
    return t('タグ削除');
  }
  return t('削除');
}

export function getChatActionKindLabel(action: string): string {
  const key = ACTION_KIND_I18N[action];
  return key ? t(key) : action;
}

export function resolveProposalTargetLabel(
  proposal: ChatActionProposal,
  notes: Note[]
): string {
  if (proposal.target_id) {
    const note = notes.find((n) => n.id === proposal.target_id);
    if (note?.title?.trim()) return note.title.trim();
    return proposal.target_id;
  }
  return '—';
}

export async function applyChatProposalsSequentially(
  proposals: ChatActionProposal[],
  applyOne: (proposal: ChatActionProposal) => Promise<ChatActionResult[]>
): Promise<{ resultsByProposalId: Record<string, ChatActionResult>; stopped: boolean }> {
  const resultsByProposalId: Record<string, ChatActionResult> = {};
  for (const proposal of proposals) {
    try {
      const batch = await applyOne(proposal);
      const primary =
        batch.find((r) => r.action === proposal.action) ??
        batch[0] ??
        ({
          action: proposal.action,
          target_id: proposal.target_id,
          description: proposal.description,
          success: false,
        } satisfies ChatActionResult);
      resultsByProposalId[proposal.id] = primary;
      if (!primary.success) {
        return { resultsByProposalId, stopped: true };
      }
    } catch (e) {
      resultsByProposalId[proposal.id] = {
        action: proposal.action,
        target_id: proposal.target_id,
        description: e instanceof Error ? e.message : String(e),
        success: false,
      };
      return { resultsByProposalId, stopped: true };
    }
  }
  return { resultsByProposalId, stopped: false };
}