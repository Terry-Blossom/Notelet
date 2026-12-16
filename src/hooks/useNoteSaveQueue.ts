import { useCallback, useEffect, useRef } from 'react';
import { AppDataSnapshot, Note } from '../types';
import { apiSaveNoteFast, isTauriRuntime } from '../lib/tauri';
import { syncedContentChanged } from '../lib/syncMerge';

const NOTE_SAVE_DEBOUNCE_MS = 800;
const NOTE_SAVE_RETRY_BASE_MS = 2000;
const NOTE_SAVE_RETRY_MAX_MS = 30000;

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
  const noteInFlightNoteRef = useRef<Record<string, Note>>({});
  const noteSaveChainsRef = useRef<Record<string, Promise<boolean> | undefined>>({});
  const noteRetryCountRef = useRef<Record<string, number>>({});
  const latestQueuedRef = useRef<Record<string, { note: Note; baseSnapNote: Note | undefined }>>({});
  const unmountedRef = useRef(false);

  const getBusyNoteIds = useCallback(() => {
    const ids = new Set<string>([
      ...Object.keys(notePendingRef.current),
      ...Object.keys(noteSaveChainsRef.current),
    ]);
    for (const [id, count] of Object.entries(noteInFlightRef.current)) {
      if (count > 0) ids.add(id);
    }
    return ids;
  }, []);

  const clearNoteTimer = useCallback((noteId: string) => {
    const timer = noteSaveTimersRef.current[noteId];
    if (timer) {
      clearTimeout(timer);
      delete noteSaveTimersRef.current[noteId];
    }
  }, []);

  const cancelPendingNoteSave = useCallback(
    (noteId: string) => {
      noteSaveSeqRef.current[noteId] = (noteSaveSeqRef.current[noteId] ?? 0) + 1;
      delete notePendingRef.current[noteId];
      delete noteInFlightNoteRef.current[noteId];
      delete latestQueuedRef.current[noteId];
      delete noteRetryCountRef.current[noteId];
      clearNoteTimer(noteId);
    },
    [clearNoteTimer]
  );

  const drainNote = useCallback(
    (id: string): Promise<boolean> => {
      const prevChain = noteSaveChainsRef.current[id];
      const run = async (): Promise<boolean> => {
        let ok = true;
        while (true) {
          const pending = notePendingRef.current[id];
          if (!pending) break;
          delete notePendingRef.current[id];
          clearNoteTimer(id);
          const seq = noteSaveSeqRef.current[id] ?? 0;
          noteInFlightRef.current[id] = (noteInFlightRef.current[id] ?? 0) + 1;
          noteInFlightNoteRef.current[id] = pending;
          try {
            const saved = await apiSaveNoteFast(pending);
            delete noteRetryCountRef.current[id];
            if ((noteSaveSeqRef.current[id] ?? 0) === seq) {
              delete noteInFlightNoteRef.current[id];
              delete latestQueuedRef.current[id];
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
            ok = false;
            if (!notePendingRef.current[id]) {
              notePendingRef.current[id] = pending;
            }
            if (noteInFlightNoteRef.current[id] === pending) {
              delete noteInFlightNoteRef.current[id];
            }
            setBannerMessage(String(e));
            if (!unmountedRef.current && !noteSaveTimersRef.current[id]) {
              const attempt = (noteRetryCountRef.current[id] ?? 0) + 1;
              noteRetryCountRef.current[id] = attempt;
              const delayMs = Math.min(
                NOTE_SAVE_RETRY_BASE_MS * 2 ** Math.min(attempt - 1, 4),
                NOTE_SAVE_RETRY_MAX_MS
              );
              noteSaveTimersRef.current[id] = setTimeout(() => {
                delete noteSaveTimersRef.current[id];
                void drainNote(id);
              }, delayMs);
            }
            break;
          } finally {
            const nextCount = (noteInFlightRef.current[id] ?? 1) - 1;
            if (nextCount <= 0) {
              delete noteInFlightRef.current[id];
            } else {
              noteInFlightRef.current[id] = nextCount;
            }
          }
        }
        return ok && !notePendingRef.current[id];
      };

      const chained = prevChain ? prevChain.catch(() => false).then(run) : run();
      noteSaveChainsRef.current[id] = chained;
      void chained.finally(() => {
        if (noteSaveChainsRef.current[id] === chained) {
          delete noteSaveChainsRef.current[id];
        }
      });
      return chained;
    },
    [clearNoteTimer, setBannerMessage, setSnapshot]
  );

  const flushPendingNote = useCallback(
    async (noteId?: string): Promise<boolean> => {
      if (!isTauriRuntime()) return true;
      if (noteId) {
        const activeChain = noteSaveChainsRef.current[noteId];
        if (notePendingRef.current[noteId]) {
          return drainNote(noteId);
        }
        if (activeChain) {
          return activeChain;
        }
        return true;
      }
      const idSet = new Set<string>([
        ...Object.keys(notePendingRef.current),
        ...Object.keys(noteSaveChainsRef.current),
      ]);
      if (idSet.size === 0) return true;
      const tasks: Promise<boolean>[] = [];
      for (const id of idSet) {
        const activeChain = noteSaveChainsRef.current[id];
        if (notePendingRef.current[id]) {
          tasks.push(drainNote(id));
        } else if (activeChain) {
          tasks.push(activeChain);
        }
      }
      const results = await Promise.all(tasks);
      return results.every(Boolean);
    },
    [drainNote]
  );

  const flushPendingNoteRef = useRef(flushPendingNote);
  flushPendingNoteRef.current = flushPendingNote;
  const clearNoteTimerRef = useRef(clearNoteTimer);
  clearNoteTimerRef.current = clearNoteTimer;

  useEffect(() => {
    unmountedRef.current = false;
    const flush = () => void flushPendingNoteRef.current();
    window.addEventListener('beforeunload', flush);
    window.addEventListener('pagehide', flush);
    return () => {
      unmountedRef.current = true;
      window.removeEventListener('beforeunload', flush);
      window.removeEventListener('pagehide', flush);
      for (const id of Object.keys(noteSaveTimersRef.current)) {
        clearNoteTimerRef.current(id);
      }
      void flushPendingNoteRef.current();
    };
  }, []);

  const queueNoteUpdate = useCallback(
    (updated: Note) => {
      const snapshot = getSnapshot();
      noteSaveSeqRef.current[updated.id] = (noteSaveSeqRef.current[updated.id] ?? 0) + 1;
      const snapPrevious = snapshot.notes.find((n) => n.id === updated.id);
      const previous =
        notePendingRef.current[updated.id] ??
        noteInFlightNoteRef.current[updated.id] ??
        snapPrevious;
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
      latestQueuedRef.current[normalized.id] = { note: normalized, baseSnapNote: snapPrevious };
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
        delete noteRetryCountRef.current[normalized.id];
        clearNoteTimer(normalized.id);
        noteSaveTimersRef.current[normalized.id] = setTimeout(() => {
          delete noteSaveTimersRef.current[normalized.id];
          void flushPendingNote(normalized.id);
        }, NOTE_SAVE_DEBOUNCE_MS);
      }
    },
    [clearNoteTimer, flushPendingNote, getSnapshot, setActiveNoteId, setSnapshot]
  );

  const patchNote = useCallback(
    (noteId: string, patch: Partial<Note>) => {
      const snapNote = getSnapshot().notes.find((n) => n.id === noteId);
      const queued = latestQueuedRef.current[noteId];
      const base =
        notePendingRef.current[noteId] ??
        noteInFlightNoteRef.current[noteId] ??
        (queued && queued.baseSnapNote === snapNote ? queued.note : undefined) ??
        snapNote;
      if (!base) return;
      queueNoteUpdate({
        ...base,
        ...patch,
        id: base.id,
        updated_at: patch.updated_at ?? new Date().toISOString(),
      });
    },
    [getSnapshot, queueNoteUpdate]
  );

  const listPendingNoteIds = useCallback(
    () => Object.keys(notePendingRef.current),
    []
  );

  const hasPendingNoteWork = useCallback(
    () =>
      Object.keys(notePendingRef.current).length > 0 ||
      Object.keys(noteSaveChainsRef.current).length > 0,
    []
  );

  return {
    getBusyNoteIds,
    listPendingNoteIds,
    hasPendingNoteWork,
    cancelPendingNoteSave,
    flushPendingNote,
    queueNoteUpdate,
    patchNote,
  };
}