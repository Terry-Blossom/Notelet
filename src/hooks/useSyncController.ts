import type React from 'react';
import { useCallback, useEffect, useRef, useState } from 'react';
import {
  AppDataSnapshot,
  AppSettings,
  PresenceUpdatedEvent,
  SyncConflictRecord,
  SyncConflictStrategy,
  SyncSseStatusEvent,
  SyncStatusEvent,
} from '../types';
import {
  apiGetSnapshot,
  apiListSyncConflicts,
  apiResolveSyncConflict,
  apiRestartSyncSse,
  apiSyncNow,
  isTauriRuntime,
} from '../lib/tauri';
import { sanitizeUserErrorText } from '../lib/format';
import { t } from '../i18n';
import { useTauriEvent } from '../lib/tauriEvents';
import { mergeSyncedSnapshot } from '../lib/syncMerge';

export function isSelfHostedSyncProvider(provider: string | null | undefined): boolean {
  const norm = (provider ?? '').trim().toLowerCase();
  return norm === 'tailscale' || norm === 'notelet_server' || norm === 'notelet-server';
}

export interface UseSyncControllerOptions {
  snapshotRef: React.MutableRefObject<AppDataSnapshot>;
  setSnapshot: React.Dispatch<React.SetStateAction<AppDataSnapshot>>;
  settingsRef: React.MutableRefObject<AppSettings>;
  syncProvider: string | null | undefined;
  flushBeforeSync: (options?: { skipIfFocused?: boolean }) => Promise<void>;
  getProtectedBusyIds: () => Set<string>;
  getProtectedBusyIdsRef: React.MutableRefObject<() => Set<string>>;
  titleDirtyNoteIdsRef: React.MutableRefObject<Set<string>>;
  liveManualNotesDirtyRef: React.MutableRefObject<boolean>;
  hasPendingNoteWork: () => boolean;
  setBannerMessage: (message: string | null, tone?: 'info' | 'error') => void;
}

export function useSyncController({
  snapshotRef,
  setSnapshot,
  settingsRef,
  syncProvider,
  flushBeforeSync,
  getProtectedBusyIds,
  getProtectedBusyIdsRef,
  titleDirtyNoteIdsRef,
  liveManualNotesDirtyRef,
  hasPendingNoteWork,
  setBannerMessage,
}: UseSyncControllerOptions) {
  const [syncStatus, setSyncStatus] = useState<SyncStatusEvent | null>(null);
  const [sseStatus, setSseStatus] = useState<SyncSseStatusEvent | null>(null);
  const [conflicts, setConflicts] = useState<SyncConflictRecord[]>([]);
  const conflictsRef = useRef<SyncConflictRecord[]>(conflicts);
  conflictsRef.current = conflicts;
  const [conflictsLoading, setConflictsLoading] = useState(false);
  const [conflictsError, setConflictsError] = useState<string | null>(null);
  const [conflictModalOpen, setConflictModalOpen] = useState(false);
  const [syncingNow, setSyncingNow] = useState(false);

  const triggerSyncNow = useCallback(async () => {
    if (!isTauriRuntime()) return;
    setSyncingNow(true);
    try {
      await flushBeforeSync();
      const snap = await apiSyncNow();
      if (snap) {
        setSnapshot((prev) => mergeSyncedSnapshot(prev, snap, getProtectedBusyIds()));
      }
    } catch (err) {
      setBannerMessage(sanitizeUserErrorText(err), 'error');
    } finally {
      setSyncingNow(false);
    }
  }, [flushBeforeSync, getProtectedBusyIds, setBannerMessage, setSnapshot]);

  const realtimeSyncInFlightRef = useRef(false);
  const runRealtimeSync = useCallback(async () => {
    if (!isTauriRuntime()) return;
    if (typeof document !== 'undefined' && document.visibilityState === 'hidden') return;
    if (realtimeSyncInFlightRef.current) return;
    realtimeSyncInFlightRef.current = true;
    try {
      const hasDirtyTitle = titleDirtyNoteIdsRef.current.size > 0;
      const hasLiveManual = liveManualNotesDirtyRef.current;
      if (hasDirtyTitle || hasLiveManual || hasPendingNoteWork()) {
        await flushBeforeSync({ skipIfFocused: true });
      }
      const snap = await apiSyncNow();
      if (snap) {
        setSnapshot((prev) => mergeSyncedSnapshot(prev, snap, getProtectedBusyIds()));
      }
    } catch {
      // ignore transient realtime sync errors
    } finally {
      realtimeSyncInFlightRef.current = false;
    }
  }, [
    flushBeforeSync,
    getProtectedBusyIds,
    hasPendingNoteWork,
    liveManualNotesDirtyRef,
    setSnapshot,
    titleDirtyNoteIdsRef,
  ]);

  const refreshConflicts = useCallback(async () => {
    if (!isTauriRuntime()) return;
    try {
      const list = await apiListSyncConflicts();
      setConflicts(list);
      setConflictsError(null);
    } catch {
      // ignore background conflict refresh errors
    }
  }, []);

  const openConflictModal = useCallback(async () => {
    setConflictModalOpen(true);
    if (!isTauriRuntime()) return;
    setConflictsLoading(true);
    setConflictsError(null);
    try {
      const list = await apiListSyncConflicts();
      setConflicts(list);
    } catch (err) {
      setConflictsError(sanitizeUserErrorText(err));
    } finally {
      setConflictsLoading(false);
    }
  }, []);

  const handleResolveConflict = useCallback(
    async (conflictId: string, strategy: SyncConflictStrategy) => {
      const snap = await apiResolveSyncConflict(conflictId, strategy);
      if (snap) {
        setSnapshot((prev) => mergeSyncedSnapshot(prev, snap, getProtectedBusyIds()));
      } else {
        const refreshed = await apiGetSnapshot();
        if (refreshed) {
          setSnapshot((prev) => mergeSyncedSnapshot(prev, refreshed, getProtectedBusyIds()));
        }
      }
      await refreshConflicts();
      setBannerMessage(t('競合を解決しました'), 'info');
    },
    [getProtectedBusyIds, refreshConflicts, setBannerMessage, setSnapshot]
  );

  const resumeSync = useCallback(() => {
    if (!isTauriRuntime()) return;
    const provider = settingsRef.current.sync_provider;
    if (!provider || provider === 'none') return;
    if (isSelfHostedSyncProvider(provider)) {
      void apiRestartSyncSse().catch(() => {});
    }
    void runRealtimeSync();
  }, [runRealtimeSync, settingsRef]);

  const effectiveSseState = isSelfHostedSyncProvider(syncProvider)
    ? (sseStatus?.state ?? null)
    : null;

  useEffect(() => {
    if (!isTauriRuntime()) return;
    if (!syncProvider || syncProvider === 'none') return;
    if (effectiveSseState === 'connected') return;
    const timer = window.setInterval(() => void runRealtimeSync(), 15000);
    return () => window.clearInterval(timer);
  }, [effectiveSseState, runRealtimeSync, syncProvider]);

  useTauriEvent<SyncStatusEvent>('sync-status', (payload) => {
    if (payload && typeof payload === 'object') {
      setSyncStatus({
        last_sync_at: payload.last_sync_at ?? null,
        last_error: payload.last_error ?? null,
      });
      void refreshConflicts();
    }
  }, [refreshConflicts]);

  useTauriEvent<SyncSseStatusEvent>('sync-sse-status', (payload) => {
    if (payload && typeof payload === 'object' && typeof payload.state === 'string') {
      setSseStatus(payload);
    }
  }, []);

  useTauriEvent<PresenceUpdatedEvent>('presence-updated', (payload) => {
    if (!payload || typeof payload !== 'object') return;
    if (typeof payload.note_id !== 'string' || typeof payload.device_id !== 'string') return;
    const existsLocally = snapshotRef.current.notes.some((n) => n.id === payload.note_id);
    if (!existsLocally) {
      void runRealtimeSync();
      return;
    }
    setSnapshot((prev) => {
      const idx = prev.notes.findIndex((n) => n.id === payload.note_id);
      if (idx === -1) return prev;
      const note = prev.notes[idx];
      const nextRemote =
        payload.action === 'delete'
          ? note.remote_recording?.device_id === payload.device_id
            ? null
            : (note.remote_recording ?? null)
          : {
              device_id: payload.device_id,
              device_name: payload.device_name || payload.device_id,
              note_id: payload.note_id,
              heartbeat_at: payload.heartbeat_at || new Date().toISOString(),
            };
      if (
        (note.remote_recording ?? null)?.device_id === nextRemote?.device_id &&
        (note.remote_recording ?? null)?.heartbeat_at === nextRemote?.heartbeat_at &&
        (note.remote_recording ?? null)?.device_name === nextRemote?.device_name
      ) {
        return prev;
      }
      const nextNotes = prev.notes.slice();
      nextNotes[idx] = { ...note, remote_recording: nextRemote };
      return { ...prev, notes: nextNotes };
    });
  }, [runRealtimeSync, setSnapshot, snapshotRef]);

  useTauriEvent<AppDataSnapshot>('snapshot-updated', (payload) => {
    if (payload && Array.isArray(payload.notes)) {
      setSnapshot((prev) =>
        mergeSyncedSnapshot(prev, payload, getProtectedBusyIdsRef.current())
      );
      if (
        payload.notes.some((n) => n.sync?.status === 'conflict') ||
        conflictsRef.current.length > 0
      ) {
        void refreshConflicts();
      }
    }
  }, [getProtectedBusyIdsRef, refreshConflicts, setSnapshot]);

  return {
    syncStatus,
    sseStatus,
    conflicts,
    setConflicts,
    conflictsLoading,
    conflictsError,
    conflictModalOpen,
    setConflictModalOpen,
    syncingNow,
    triggerSyncNow,
    runRealtimeSync,
    refreshConflicts,
    openConflictModal,
    handleResolveConflict,
    resumeSync,
  };
}
