import { createRoot } from 'react-dom/client';
import '../styles/tokens.css';
import '../styles/base.css';
import '../styles/note-screen.css';
import { ChatActionProposalCard } from '../components/ChatActionProposalCard';
import { createEmptyNote } from '../lib/format';
import { ChatActionProposal } from '../types';

const note = createEmptyNote();
note.id = 'shot-note-1';
note.title = '週次定例メモ';

const proposals: ChatActionProposal[] = [
  {
    id: 'proposal-shot-1',
    action: 'rename_note',
    target_id: note.id,
    description: 'ノート「週次定例メモ」のタイトルを「11月定例」に変更',
    spec: { type: 'rename_note', note_id: note.id, title: '11月定例' },
  },
  {
    id: 'proposal-shot-2',
    action: 'delete_note',
    target_id: 'shot-note-2',
    description: 'ノート「古い草案」を削除',
    spec: { type: 'delete_note', note_id: 'shot-note-2' },
  },
  {
    id: 'proposal-shot-3',
    action: 'update_summary',
    target_id: note.id,
    description: 'ノート「週次定例メモ」の要約を上書き',
    spec: { type: 'update_summary', note_id: note.id },
  },
];

function C3ShotApp({ mobile }: { mobile?: boolean }) {
  return (
    <div
      className={mobile ? 'app-shell mobile' : 'app-shell'}
      style={{ minHeight: '100vh', background: 'var(--bg-base)', color: 'var(--text-primary)' }}
    >
      <div
        className="chat-main-pane"
        style={{
          maxWidth: mobile ? '100%' : 900,
          margin: '0 auto',
          padding: mobile ? 16 : 32,
          display: 'flex',
          flexDirection: 'column',
          gap: 16,
        }}
      >
        <h1 style={{ fontSize: 18, fontWeight: 600, margin: 0 }}>横断AIチャット</h1>
        <div className="chat-bubble-user">定例ノートを整理して古い草案を消して</div>
        <div className="chat-bubble-assistant">
          <p style={{ margin: '0 0 12px', lineHeight: 1.55 }}>
            タイトル変更・要約の更新・古い草案の削除を提案します。内容を確認してから一括実行できます。
          </p>
          <ChatActionProposalCard
            batchId="shot-batch"
            proposals={proposals}
            notes={[note, { ...createEmptyNote(), id: 'shot-note-2', title: '古い草案' }]}
            batchState={{ status: 'pending', resultsByProposalId: {} }}
            onBatchStateChange={() => {}}
            onApplyOne={async () => []}
          />
        </div>
      </div>
    </div>
  );
}

const params = new URLSearchParams(window.location.search);
const mobile = params.get('mobile') === '1';
createRoot(document.getElementById('root')!).render(<C3ShotApp mobile={mobile} />);