import React from 'react';
import { Mic } from 'lucide-react';
import { NoteWaveform } from '../NoteWaveform';
import { formatNoteTimer } from '../../lib/format';
import { NotePhase } from '../NoteEditorView';
import { t } from '../../i18n';

interface NoteRecordingPillProps {
  phase: NotePhase;
  hasAudioPath: boolean;
  isExternalRecording: boolean;
  isMobile?: boolean;
  levelRms: number;
  waveform: number[];
  timerMs: number;
  onRecordButtonClick: () => void;
}

export const NoteRecordingPill: React.FC<NoteRecordingPillProps> = React.memo(
  ({
    phase,
    hasAudioPath,
    isExternalRecording,
    isMobile = false,
    levelRms,
    waveform,
    timerMs,
    onRecordButtonClick,
  }) => {
    if (phase === 'idle' || phase === 'recording') {
      if (isMobile) {
        return null;
      }
      return (
        <div className="note-rec-pill">
          <button
            type="button"
            className={`note-rec-btn ${phase === 'recording' ? 'recording' : ''}`}
            aria-pressed={phase === 'recording'}
            aria-label={phase === 'recording' ? t('録音を停止') : t('録音を開始')}
            onClick={onRecordButtonClick}
          >
            {phase === 'recording' ? (
              <span className="note-rec-btn-square" />
            ) : (
              <span className="note-rec-btn-dot" />
            )}
          </button>

          <NoteWaveform
            mode={phase === 'recording' ? 'recording' : 'idle'}
            levelRms={isExternalRecording ? levelRms : 0}
            waveform={waveform}
          />

          <span
            className={`note-timer ${phase === 'idle' ? 'muted' : ''}`}
            aria-hidden="true"
          >
            {formatNoteTimer(timerMs)}
          </span>
        </div>
      );
    }

    if (phase === 'processing') {
      return (
        <div className="note-rec-pill">
          <NoteWaveform mode="processing" />
          <span className="note-status-label">{t('文字起こし中…')}</span>
        </div>
      );
    }

    if (phase === 'completed' && hasAudioPath) {
      if (isMobile) {
        return null;
      }
      return (
        <div className="note-rec-pill">
          <button
            type="button"
            className="note-rerecord-btn"
            aria-label={t('再録音')}
            onClick={onRecordButtonClick}
          >
            <Mic size={12} strokeWidth={1.75} />
          </button>
        </div>
      );
    }

    if (isMobile) {
      return null;
    }

    return (
      <div className="note-rec-pill">
        <button
          type="button"
          className="note-rec-btn"
          aria-label={t('録音を開始')}
          onClick={onRecordButtonClick}
        >
          <span className="note-rec-btn-dot" />
        </button>
        <NoteWaveform mode="idle" levelRms={0} waveform={[]} />
        <span className="note-timer muted" aria-hidden="true">
          {formatNoteTimer(0)}
        </span>
      </div>
    );
  }
);
