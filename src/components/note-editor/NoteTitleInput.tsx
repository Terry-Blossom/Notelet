import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Note } from '../../types';
import { t } from '../../i18n';

const TITLE_SAVE_DEBOUNCE_MS = 450;

export type NoteTitleEditState = {
  dirty: boolean;
  focused: boolean;
  draft: string;
};

export interface NoteTitleInputProps {
  note: Note;
  openNoteSeq?: number;
  editStateRef?: React.MutableRefObject<NoteTitleEditState>;
  onUpdateNote: (note: Note) => void;
  onFlushNote?: () => void;
}

export const NoteTitleInput: React.FC<NoteTitleInputProps> = ({
  note,
  openNoteSeq,
  editStateRef,
  onUpdateNote,
  onFlushNote,
}) => {
  const latestNoteRef = useRef(note);
  latestNoteRef.current = note;

  const [titleDraft, setTitleDraft] = useState(note.title);
  const latestDraftRef = useRef(titleDraft);
  latestDraftRef.current = titleDraft;
  const titleSnapshotRef = useRef(note.title);
  const titleInputRef = useRef<HTMLTextAreaElement>(null);
  const skipTitleBlurSaveRef = useRef(false);
  const titleDirtyRef = useRef(false);
  const titleSaveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const adjustTitleHeight = useCallback(() => {
    const el = titleInputRef.current;
    if (!el) return;
    el.style.height = 'auto';
    if (el.scrollHeight > 0) {
      el.style.height = `${el.scrollHeight}px`;
    }
  }, []);

  useEffect(() => {
    adjustTitleHeight();
    window.addEventListener('resize', adjustTitleHeight);
    return () => window.removeEventListener('resize', adjustTitleHeight);
  }, [titleDraft, note.id, adjustTitleHeight]);

  useEffect(() => {
    if (editStateRef) {
      editStateRef.current = {
        dirty: titleDirtyRef.current,
        focused: Boolean(titleInputRef.current && document.activeElement === titleInputRef.current),
        draft: titleDraft,
      };
    }
  });

  useEffect(() => {
    skipTitleBlurSaveRef.current = false;
    titleDirtyRef.current = false;
    setTitleDraft(note.title);
    titleSnapshotRef.current = note.title;
  }, [note.id, openNoteSeq]);

  useEffect(() => {
    if (titleDirtyRef.current || (titleInputRef.current && document.activeElement === titleInputRef.current)) {
      return;
    }
    setTitleDraft(note.title);
    titleSnapshotRef.current = note.title;
  }, [note.title]);

  const commitTitleDraft = useCallback(
    (draft: string, flushImmediately: boolean) => {
      const trimmed = draft.trim();
      if (trimmed === latestNoteRef.current.title) {
        if (titleSaveTimerRef.current) {
          clearTimeout(titleSaveTimerRef.current);
          titleSaveTimerRef.current = null;
        }
        return;
      }
      const save = () => {
        titleSnapshotRef.current = trimmed;
        onUpdateNote({
          ...latestNoteRef.current,
          title: trimmed,
          updated_at: new Date().toISOString(),
        });
        onFlushNote?.();
      };
      if (flushImmediately) {
        if (titleSaveTimerRef.current) {
          clearTimeout(titleSaveTimerRef.current);
          titleSaveTimerRef.current = null;
        }
        save();
        return;
      }
      if (titleSaveTimerRef.current) clearTimeout(titleSaveTimerRef.current);
      titleSaveTimerRef.current = setTimeout(() => {
        titleSaveTimerRef.current = null;
        save();
      }, TITLE_SAVE_DEBOUNCE_MS);
    },
    [onFlushNote, onUpdateNote]
  );

  const flushPendingTitleDraft = useCallback(() => {
    if (!titleDirtyRef.current && !titleSaveTimerRef.current) return;
    titleDirtyRef.current = false;
    commitTitleDraft(latestDraftRef.current, true);
  }, [commitTitleDraft]);

  const flushPendingTitleRef = useRef(flushPendingTitleDraft);
  flushPendingTitleRef.current = flushPendingTitleDraft;

  useEffect(() => {
    const onVisibilityChange = () => {
      if (document.visibilityState === 'hidden') {
        flushPendingTitleRef.current();
      }
    };
    const onBeforeUnload = () => {
      flushPendingTitleRef.current();
    };
    document.addEventListener('visibilitychange', onVisibilityChange);
    window.addEventListener('beforeunload', onBeforeUnload);
    return () => {
      document.removeEventListener('visibilitychange', onVisibilityChange);
      window.removeEventListener('beforeunload', onBeforeUnload);
      flushPendingTitleRef.current();
    };
  }, []);

  const handleTitleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === 'Enter') {
      if (e.nativeEvent.isComposing || e.keyCode === 229) {
        return;
      }
      e.preventDefault();
      titleDirtyRef.current = false;
      skipTitleBlurSaveRef.current = true;
      commitTitleDraft(titleDraft, true);
      titleInputRef.current?.blur();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      if (titleSaveTimerRef.current) {
        clearTimeout(titleSaveTimerRef.current);
        titleSaveTimerRef.current = null;
      }
      titleDirtyRef.current = false;
      skipTitleBlurSaveRef.current = true;
      setTitleDraft(titleSnapshotRef.current);
      titleInputRef.current?.blur();
    }
  };

  return (
    <textarea
      ref={titleInputRef}
      rows={1}
      aria-label={t('ノートタイトル')}
      className="note-title-input"
      value={titleDraft}
      placeholder={t('無題のノート')}
      onInput={adjustTitleHeight}
      onFocus={() => {
        titleSnapshotRef.current = titleDraft;
      }}
      onChange={(e) => {
        titleDirtyRef.current = true;
        setTitleDraft(e.target.value);
        commitTitleDraft(e.target.value, false);
      }}
      onBlur={() => {
        if (skipTitleBlurSaveRef.current) {
          skipTitleBlurSaveRef.current = false;
          return;
        }
        titleDirtyRef.current = false;
        commitTitleDraft(titleDraft, true);
      }}
      onKeyDown={handleTitleKeyDown}
    />
  );
};