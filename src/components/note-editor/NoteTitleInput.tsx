import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Note } from '../../types';
import { t } from '../../i18n';

const TITLE_SAVE_DEBOUNCE_MS = 450;

export type NoteTitleEditState = {
  noteId?: string;
  dirty: boolean;
  focused: boolean;
  draft: string;
};

export interface NoteTitleInputProps {
  note: Note;
  openNoteSeq?: number;
  editStateRef?: React.MutableRefObject<NoteTitleEditState>;
  onUpdateNote: (note: Note) => void;
  onFlushNote?: (noteId?: string) => void;
  onDirtyChange?: (noteId: string, dirty: boolean) => void;
  registerFlush?: (noteId: string, flush: (() => void) | null) => void;
}

export const NoteTitleInput: React.FC<NoteTitleInputProps> = ({
  note,
  openNoteSeq,
  editStateRef,
  onUpdateNote,
  onFlushNote,
  onDirtyChange,
  registerFlush,
}) => {
  // Keep activeNoteRef pointing to the currently-active note until the [note.id, openNoteSeq]
  // cleanup flushes it, so switching notes never writes the old draft onto the new note.
  const activeNoteRef = useRef(note);
  if (activeNoteRef.current.id === note.id) {
    activeNoteRef.current = note;
  }

  const [titleDraft, setTitleDraft] = useState(note.title);
  const latestDraftRef = useRef(titleDraft);
  const titleSnapshotRef = useRef(note.title);
  const titleInputRef = useRef<HTMLTextAreaElement>(null);
  const skipTitleBlurSaveRef = useRef(false);
  const titleDirtyRef = useRef(false);
  const isComposingRef = useRef(false);
  const titleSaveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const onUpdateNoteRef = useRef(onUpdateNote);
  onUpdateNoteRef.current = onUpdateNote;
  const onFlushNoteRef = useRef(onFlushNote);
  onFlushNoteRef.current = onFlushNote;
  const onDirtyChangeRef = useRef(onDirtyChange);
  onDirtyChangeRef.current = onDirtyChange;
  const registerFlushRef = useRef(registerFlush);
  registerFlushRef.current = registerFlush;

  const isInputFocused = useCallback(
    () => Boolean(titleInputRef.current && document.activeElement === titleInputRef.current),
    []
  );

  const syncEditState = useCallback(
    (dirty: boolean, focused: boolean, draft: string, noteId = activeNoteRef.current.id) => {
      if (editStateRef) {
        editStateRef.current = { noteId, dirty, focused, draft };
      }
    },
    [editStateRef]
  );

  const setDirty = useCallback(
    (noteId: string, dirty: boolean) => {
      titleDirtyRef.current = dirty;
      onDirtyChangeRef.current?.(noteId, dirty);
    },
    []
  );

  const clearSaveTimer = useCallback(() => {
    if (titleSaveTimerRef.current) {
      clearTimeout(titleSaveTimerRef.current);
      titleSaveTimerRef.current = null;
    }
  }, []);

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
    if (activeNoteRef.current.id === note.id) {
      syncEditState(titleDirtyRef.current, isInputFocused(), latestDraftRef.current, note.id);
    }
  });

  const commitTitleDraft = useCallback(
    (draft: string, flushImmediately: boolean, targetNote: Note = activeNoteRef.current) => {
      const trimmed = draft.trim();
      const targetId = targetNote.id;
      if (trimmed === targetNote.title) {
        clearSaveTimer();
        if (titleDirtyRef.current && activeNoteRef.current.id === targetId) {
          setDirty(targetId, false);
          syncEditState(false, isInputFocused(), draft, targetId);
        } else if (activeNoteRef.current.id !== targetId) {
          onDirtyChangeRef.current?.(targetId, false);
        }
        return;
      }
      const save = (noteToSave: Note, draftToSave: string) => {
        const finalTitle = draftToSave.trim();
        if (finalTitle === noteToSave.title) {
          if (activeNoteRef.current.id === noteToSave.id) {
            setDirty(noteToSave.id, false);
            syncEditState(false, isInputFocused(), draftToSave, noteToSave.id);
          } else {
            onDirtyChangeRef.current?.(noteToSave.id, false);
          }
          return;
        }
        if (activeNoteRef.current.id === noteToSave.id) {
          titleSnapshotRef.current = finalTitle;
          setDirty(noteToSave.id, false);
          syncEditState(false, isInputFocused(), draftToSave, noteToSave.id);
        } else {
          onDirtyChangeRef.current?.(noteToSave.id, false);
        }
        onUpdateNoteRef.current({
          ...noteToSave,
          title: finalTitle,
          updated_at: new Date().toISOString(),
        });
        onFlushNoteRef.current?.(noteToSave.id);
      };
      if (flushImmediately) {
        clearSaveTimer();
        save(targetNote, draft);
        return;
      }
      clearSaveTimer();
      if (isComposingRef.current) return;
      const scheduledNoteId = targetId;
      titleSaveTimerRef.current = setTimeout(() => {
        titleSaveTimerRef.current = null;
        if (isComposingRef.current) return;
        if (activeNoteRef.current.id !== scheduledNoteId) return;
        save(activeNoteRef.current, latestDraftRef.current);
      }, TITLE_SAVE_DEBOUNCE_MS);
    },
    [clearSaveTimer, isInputFocused, setDirty, syncEditState]
  );

  const flushPendingTitleDraft = useCallback(
    (explicitTargetNote?: Note, explicitDraft?: string) => {
      const targetNote = explicitTargetNote ?? activeNoteRef.current;
      const draft = explicitDraft ?? latestDraftRef.current;
      const hadTimer = Boolean(titleSaveTimerRef.current);
      clearSaveTimer();
      if (!titleDirtyRef.current && !hadTimer) return;
      titleDirtyRef.current = false;
      onDirtyChangeRef.current?.(targetNote.id, false);
      if (activeNoteRef.current.id === targetNote.id) {
        syncEditState(false, isInputFocused(), draft, targetNote.id);
      }
      commitTitleDraft(draft, true, targetNote);
    },
    [clearSaveTimer, commitTitleDraft, isInputFocused, syncEditState]
  );

  const flushPendingTitleRef = useRef(flushPendingTitleDraft);
  flushPendingTitleRef.current = flushPendingTitleDraft;

  useEffect(() => {
    activeNoteRef.current = note;
    skipTitleBlurSaveRef.current = false;
    titleDirtyRef.current = false;
    isComposingRef.current = false;
    latestDraftRef.current = note.title;
    titleSnapshotRef.current = note.title;
    setTitleDraft(note.title);
    onDirtyChangeRef.current?.(note.id, false);
    syncEditState(false, isInputFocused(), note.title, note.id);

    const registeredId = note.id;
    const flushThisNote = () => flushPendingTitleRef.current(activeNoteRef.current, latestDraftRef.current);
    registerFlushRef.current?.(registeredId, flushThisNote);

    return () => {
      const prevNote = activeNoteRef.current;
      const prevDraft = latestDraftRef.current;
      const hadTimer = Boolean(titleSaveTimerRef.current);
      clearSaveTimer();
      if (titleDirtyRef.current || hadTimer) {
        titleDirtyRef.current = false;
        onDirtyChangeRef.current?.(prevNote.id, false);
        commitTitleDraft(prevDraft, true, prevNote);
      } else {
        onDirtyChangeRef.current?.(prevNote.id, false);
      }
      registerFlushRef.current?.(registeredId, null);
    };
  }, [note.id, openNoteSeq, clearSaveTimer, commitTitleDraft, isInputFocused, syncEditState]);

  useEffect(() => {
    if (
      activeNoteRef.current.id !== note.id ||
      titleDirtyRef.current ||
      isComposingRef.current ||
      isInputFocused()
    ) {
      return;
    }
    latestDraftRef.current = note.title;
    titleSnapshotRef.current = note.title;
    setTitleDraft(note.title);
    syncEditState(false, false, note.title, note.id);
  }, [note.id, note.title, isInputFocused, syncEditState]);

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
      if (isComposingRef.current || e.nativeEvent.isComposing || e.keyCode === 229) {
        return;
      }
      e.preventDefault();
      const liveVal = e.currentTarget.value;
      latestDraftRef.current = liveVal;
      setDirty(activeNoteRef.current.id, false);
      skipTitleBlurSaveRef.current = true;
      syncEditState(false, false, liveVal, activeNoteRef.current.id);
      commitTitleDraft(liveVal, true, activeNoteRef.current);
      titleInputRef.current?.blur();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      clearSaveTimer();
      const reverted = titleSnapshotRef.current;
      latestDraftRef.current = reverted;
      setDirty(activeNoteRef.current.id, false);
      skipTitleBlurSaveRef.current = true;
      syncEditState(false, false, reverted, activeNoteRef.current.id);
      setTitleDraft(reverted);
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
      onFocus={(e) => {
        const liveVal = e.currentTarget.value;
        latestDraftRef.current = liveVal;
        titleSnapshotRef.current = liveVal;
        syncEditState(titleDirtyRef.current, true, liveVal, activeNoteRef.current.id);
      }}
      onCompositionStart={(e) => {
        isComposingRef.current = true;
        clearSaveTimer();
        const liveVal = e.currentTarget.value;
        latestDraftRef.current = liveVal;
        syncEditState(titleDirtyRef.current, true, liveVal, activeNoteRef.current.id);
      }}
      onCompositionEnd={(e) => {
        isComposingRef.current = false;
        const liveVal = e.currentTarget.value;
        latestDraftRef.current = liveVal;
        const dirty = liveVal.trim() !== activeNoteRef.current.title;
        setDirty(activeNoteRef.current.id, dirty);
        syncEditState(dirty, isInputFocused(), liveVal, activeNoteRef.current.id);
        setTitleDraft(liveVal);
        commitTitleDraft(liveVal, false, activeNoteRef.current);
      }}
      onChange={(e) => {
        const liveVal = e.currentTarget.value;
        latestDraftRef.current = liveVal;
        setDirty(activeNoteRef.current.id, true);
        syncEditState(true, true, liveVal, activeNoteRef.current.id);
        setTitleDraft(liveVal);
        const nativeComposing = Boolean(
          (e.nativeEvent as { isComposing?: boolean } | null)?.isComposing
        );
        if (isComposingRef.current || nativeComposing) {
          clearSaveTimer();
          return;
        }
        commitTitleDraft(liveVal, false, activeNoteRef.current);
      }}
      onBlur={(e) => {
        const liveVal = e.currentTarget.value;
        latestDraftRef.current = liveVal;
        isComposingRef.current = false;
        if (skipTitleBlurSaveRef.current) {
          skipTitleBlurSaveRef.current = false;
          syncEditState(false, false, liveVal, activeNoteRef.current.id);
          return;
        }
        setDirty(activeNoteRef.current.id, false);
        syncEditState(false, false, liveVal, activeNoteRef.current.id);
        commitTitleDraft(liveVal, true, activeNoteRef.current);
      }}
      onKeyDown={handleTitleKeyDown}
    />
  );
};