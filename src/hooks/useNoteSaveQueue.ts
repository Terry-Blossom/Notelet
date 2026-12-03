import { useCallback, useEffect, useRef } from 'react';
import { AppDataSnapshot, Note } from '../types';
import { apiSaveNoteFast, isTauriRuntime } from '../lib/tauri';
import { syncedContentChanged } from '../lib/syncMerge';

const NOTE_SAVE_DEBOUNCE_MS = 800;

type SetSnapshot = React.Dispatch<React.SetStateAction<AppDataSnapshot>>;
type SetActiveNoteId = React.Dispatch<React.SetStateAction<string | null>>;

export function useNoteSaveQueue(
  getSnapshot: () => AppDataSnapshot,
  setSnapshot: SetSnapshot,
  setActiveNoteId: SetActiveNoteId,
  setBannerMessage: (msg: string, tone?: 'error' | 'info') => void
) {
  const noteSaveSeqRef = useRef<Record<string, number>>({});
  const noteSaveTimersRef = useRef<Record<string, ReturnType<typeof setTimeout>>>({});
  const notePendingRef = useRef<Record<string, Note>>({});
  const noteInFlightRef = useRef<Record<string, number>>({});

  const getBusyNoteIds = useCallback(() => {
    const ids = new Set<string>(Object.keys(notePendingRef.current));
    for (const [id, count] of Object.entries(noteInFlightRef.current)) {
      if (count > 0) ids.add(id);
    }
    return ids;
  }, []);

  const cancelPendingNoteSave = useCallback((noteId: string) => {
    delete notePendingRef.current[noteId];
    const timer = noteSaveTimersRef.current[noteId];
    if (timer) {
      clearTimeout(timer);
      delete noteSaveTimersRef.current[noteId];
    }
  }, []);

  const flushPendingNote = useCallback(
    async (noteId?: string) => {
      if (!isTauriRuntime()) return;
      const ids = noteId ? [noteId] : Object.keys(notePendingRef.current);
      for (const id of ids) {
        const pending = notePendingRef.current[id];
        if (!pending) continue;
        delete notePendingRef.current[id];
        const timer = noteSaveTimersRef.current[id];
        if (timer) {
          clearTimeout(timer);
          delete noteSaveTimersRef.current[id];
        }
        const seq = noteSaveSeqRef.current[id] ?? 0;
        noteInFlightRef.current[id] = (noteInFlightRef.current[id] ?? 0) + 1;
        try {
          const saved = await apiSaveNoteFast(pending);
          if ((noteSaveSeqRef.current[id] ?? 0) === seq) {
            setSnapshot((prev) => ({
              ...prev,
              notes: prev.notes.map((n) => {
                if (n.id !== saved.id) return n;
                if (
                  n.segments.length > saved.segments.length &&
                  saved.segments.length === 0 &&
                  saved.storage_mode !== 'cloud_only'
                ) {
                  return { ...saved, segments: n.segments };
                }
                return saved;
              }),
            }));
          }
        } catch (e) {
          if (!notePendingRef.current[id]) {
            notePendingRef.current[id] = pending;
          }
          setBannerMessage(String(e));
        } finally {
          const nextCount = (noteInFlightRef.current[id] ?? 1) - 1;
          if (nextCount <= 0) {
            delete noteInFlightRef.current[id];
          } else {
            noteInFlightRef.current[id] = nextCount;
          }
        }
      }
    },
    [setBannerMessage, setSnapshot]
  );

  useEffect(() => {
    const flush = () => void flushPendingNote();
    window.addEventListener('beforeunload', flush);
    window.addEventListener('pagehide', flush);
    return () => {
      window.removeEventListener('beforeunload', flush);
      window.removeEventListener('pagehide', flush);
      void flushPendingNote();
    };
  }, [flushPendingNote]);

  const queueNoteUpdate = useCallback(
    (updated: Note) => {
      const snapshot = getSnapshot();
      noteSaveSeqRef.current[updated.id] = (noteSaveSeqRef.current[updated.id] ?? 0) + 1;
      const previous = snapshot.notes.find((n) => n.id === updated.id);
      const mergedUpdated: Note =
        previous &&
        previous.segments.length > 0 &&
        updated.segments.length === 0 &&
        updated.storage_mode !== 'cloud_only'
          ? {
              ...updated,
              segments: previous.segments,
              summary: updated.summary.trim() ? updated.summary : previous.summary,
              audio_path: updated.audio_path ?? previous.audio_path,
            }
          : updated;
      const contentChanged = previous ? syncedContentChanged(previous, mergedUpdated) : false;
      const syncEnabled = Boolean(
        snapshot.settings.sync_provider && snapshot.settings.sync_provider !== 'none'
      );
      let sync = mergedUpdated.sync;
      if (contentChanged && syncEnabled) {
        sync = {
          ...sync,
          status: 'pending',
          error: null,
          retry_count: 0,
          next_retry_at: null,
        };
      }
      const normalized: Note =
        contentChanged && syncEnabled ? { ...mergedUpdated, sync } : mergedUpdated;
      setSnapshot((prev) => ({
        ...prev,
        notes: prev.notes.some((n) => n.id === normalized.id)
          ? prev.notes.map((n) => {
              if (n.id !== normalized.id) return n;
              if (
                n.segments.length > normalized.segments.length &&
                normalized.segments.length === 0 &&
                normalized.storage_mode !== 'cloud_only'
              ) {
                return { ...normalized, segments: n.segments };
              }
              return normalized;
            })
          : [normalized, ...prev.notes],
      }));
      setActiveNoteId((prevId) => prevId || normalized.id);
      if (isTauriRuntime()) {
        notePendingRef.current[normalized.id] = normalized;
        const existing = noteSaveTimersRef.current[normalized.id];
        if (existing) clearTimeout(existing);
        noteSaveTimersRef.current[normalized.id] = setTimeout(() => {
          void flushPendingNote(normalized.id);
        }, NOTE_SAVE_DEBOUNCE_MS);
      }
    },
    [flushPendingNote, getSnapshot, setActiveNoteId, setSnapshot]
  );

  const listPendingNoteIds = useCallback(
    () => Object.keys(notePendingRef.current),
    []
  );

  return {
    getBusyNoteIds,
    listPendingNoteIds,
    cancelPendingNoteSave,
    flushPendingNote,
    queueNoteUpdate,
  };
}