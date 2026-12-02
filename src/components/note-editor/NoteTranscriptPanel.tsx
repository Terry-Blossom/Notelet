import React, { useState } from 'react';
import { BookPlus, Pencil } from 'lucide-react';
import { TranscriptSegment } from '../../types';
import { formatNoteTimer } from '../../lib/format';
import { t } from '../../i18n';

interface NoteTranscriptPanelProps {
  segments: TranscriptSegment[];
  isRecording: boolean;
  isCompleted: boolean;
  editingSegId: string | null;
  editingSegText: string;
  onStartEdit: (segId: string, text: string) => void;
  onChangeEditText: (text: string) => void;
  onCommitEdit: (segId: string) => void;
  onCancelEdit: () => void;
  onAddDictionaryTerm: (term: string) => Promise<void>;
  onNotify: (msg: string) => void;
  highlightSearchText: (text: string) => React.ReactNode;
}

const INITIAL_WINDOW = 100;
const WINDOW_STEP = 100;

export const NoteTranscriptPanel: React.FC<NoteTranscriptPanelProps> = React.memo(
  ({
    segments,
    isRecording,
    isCompleted,
    editingSegId,
    editingSegText,
    onStartEdit,
    onChangeEditText,
    onCommitEdit,
    onCancelEdit,
    onAddDictionaryTerm,
    onNotify,
    highlightSearchText,
  }) => {
    const [visibleCount, setVisibleCount] = useState(INITIAL_WINDOW);
    const startIndex = Math.max(0, segments.length - visibleCount);
    const visibleSegments = startIndex > 0 ? segments.slice(startIndex) : segments;

    return (
      <div className={`note-transcript-list ${isCompleted ? 'completed' : ''}`}>
        {startIndex > 0 && (
          <button
            type="button"
            className="note-transcript-more"
            onClick={() => setVisibleCount((count) => count + WINDOW_STEP)}
          >
            {t('以前の文字起こしを表示（残り {0} 件）', [startIndex])}
          </button>
        )}
        {visibleSegments.map((seg) => {
          const isInterimSeg = isRecording || seg.id.startsWith('live-');
          const isEditingSeg = editingSegId === seg.id;
          return (
            <article key={seg.id} className="note-turn">
              <div className="note-turn-meta">
                <span className="note-turn-time">{formatNoteTimer(seg.start_ms)}</span>
                {isInterimSeg && (
                  <span className="status-chip status-chip-muted">
                    {t('暫定')}
                  </span>
                )}
                {!isRecording && !isEditingSeg && (
                  <div className="note-turn-actions">
                    <button
                      type="button"
                      className="btn btn-ghost btn-icon"
                      aria-label={t('この発言を編集')}
                      title={t('この発言を編集')}
                      onClick={() => onStartEdit(seg.id, seg.text)}
                    >
                      <Pencil size={14} strokeWidth={1.75} />
                    </button>
                    <button
                      type="button"
                      className="btn btn-ghost btn-icon"
                      aria-label={t('選択テキストまたは単語を辞書に追加')}
                      title={t('選択テキストまたは単語を辞書に追加')}
                      onClick={async () => {
                        const sel = window.getSelection()?.toString().trim();
                        const candidate = sel || seg.text.trim().slice(0, 24);
                        if (!candidate) return;
                        await onAddDictionaryTerm(candidate);
                        onNotify(t('「{0}」を辞書に追加しました', [candidate]));
                      }}
                    >
                      <BookPlus size={14} strokeWidth={1.75} />
                    </button>
                  </div>
                )}
              </div>
              {isEditingSeg ? (
                <div className="note-turn-edit-row">
                  <input
                    type="text"
                    className="input input-sm flex-1-min"
                    value={editingSegText}
                    autoFocus
                    onChange={(e) => onChangeEditText(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') {
                        onCommitEdit(seg.id);
                      } else if (e.key === 'Escape') {
                        onCancelEdit();
                      }
                    }}
                  />
                  <button
                    type="button"
                    className="btn btn-primary btn-sm"
                    onClick={() => onCommitEdit(seg.id)}
                  >
                    {t('保存')}
                  </button>
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm"
                    onClick={onCancelEdit}
                  >
                    {t('取消')}
                  </button>
                </div>
              ) : (
                <p className={`note-turn-text ${isInterimSeg ? 'interim' : ''}`}>
                  {highlightSearchText(seg.text)}
                </p>
              )}
            </article>
          );
        })}
      </div>
    );
  }
);
