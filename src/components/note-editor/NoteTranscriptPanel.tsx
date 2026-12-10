import React, { useState } from 'react';
import { BookPlus } from 'lucide-react';
import { TranscriptSegment } from '../../types';
import { formatNoteTimer } from '../../lib/format';
import { t } from '../../i18n';

interface NoteTranscriptPanelProps {
  segments: TranscriptSegment[];
  isRecording: boolean;
  isCompleted: boolean;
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
        {visibleSegments.map((seg) => (
          <article key={seg.id} className="note-turn">
            <div className="note-turn-meta">
              <span className="note-turn-time">{formatNoteTimer(seg.start_ms)}</span>
              {!isRecording && (
                <div className="note-turn-actions">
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
            <p className="note-turn-text">
              {highlightSearchText(seg.text)}
            </p>
          </article>
        ))}
      </div>
    );
  }
);
