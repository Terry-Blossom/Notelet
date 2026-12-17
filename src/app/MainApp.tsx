import React, { useCallback, useDeferredValue, useEffect, useMemo, useRef, useState } from 'react';
import { MobileRecordQuickPopover } from '../components/MobileRecordQuickPopover';
import { getRecordingAsrBlockReason } from '../lib/recordingAsr';
import {
  ChevronDown,
  Home,
  Menu,
  MessageSquare,
  FileText,
  Upload,
  BookOpen,
  Link2,
  Mic,
  Settings,
  Plus,
  Search,
  Square,
  X,
} from 'lucide-react';
import {
  AppDataSnapshot,
  AppSettings,
  AsrModelInfo,
  AudioCaptureCapabilities,
  AudioDeviceInfo,
  AudioSourceMode,
  ChatAnswer,
  DictionaryEntry,
  IntegrationAdapterInfo,
  Note,
  PresenceUpdatedEvent,
  RecordingStatus,
  SecretStatus,
  SyncConflictRecord,
  SyncConflictStrategy,
  SyncSseStatusEvent,
  SyncStatusEvent,
  TranscriptSegment,
} from '../types';
import {
  apiChatNotes,
  apiApplyChatActionProposals,
  apiCancelChat,
  apiCopyAndPreparePaste,
  apiDeleteDictionaryEntry,
  apiDeleteNote,
  apiDownloadAsrModel,
  apiInstallAsrRuntime,
  apiCheckAppUpdate,
  apiInstallAppUpdate,
  apiDraftFollowup,
  apiExportAllData,
  apiGetMcpConfigPreview,
  apiGetSecretStatus,
  apiGetSnapshot,
  apiListAsrModels,
  apiListAudioDevices,
  apiGetAudioCaptureCapabilities,
  apiListIntegrationAdapters,
  apiListSyncConflicts,
  apiPauseRecording,
  apiPurgeAllData,
  apiResolveSyncConflict,
  apiRestartSyncSse,
  apiResumeRecording,
  apiRestoreBackupSnapshot,
  apiRunRecipe,
  apiSaveRecipe,
  apiSaveFolder,
  apiDeleteFolder,
  apiClearChatHistory,
  apiDeleteChatHistoryItems,
  apiSaveDictionaryEntry,
  apiSaveNote,
  apiSaveSettings,
  apiSendWebhook,
  apiSetSecret,
  apiShareToSlack,
  apiGetDeviceIdentity,
  apiStartRecording,
  apiSwitchRecordingSource,
  apiStopRecording,
  apiSummarizeNote,
  apiSyncNow,
  apiTranscribeRecording,
  apiTranscribeUploadedAudio,
  apiTranscribeUploadedUrl,
  apiGetUpcomingCalendarEvents,
  apiSavePopupChatSessions,
  isTauriRuntime,
} from '../lib/tauri';
import {
  createEmptyNote,
  findNoteSearchMatches,
  sanitizeUserErrorText,
} from '../lib/format';
import { isAndroidRuntime, useMobileLayout } from '../lib/platform';
import { formatSourceFallbackMessage } from '../lib/audioSourceFallback';
import { setLocale, t } from '../i18n';
import { useTauriEvent } from '../lib/tauriEvents';
import { exportNotesAsObsidianZipBytes, mergeNoteletBackupJson } from '../lib/noteExportImport';
import {
  exportBinaryFile,
  exportTextFile,
  formatExportSavedMessage,
} from '../lib/exportFile';
import { BACK_LAYER, useBackNavigation } from '../lib/backNavigation';
import { HomeView } from '../components/HomeView';
import { ConfirmDialogHost } from '../components/ConfirmDialog';
import { ErrorBoundary } from '../components/ErrorBoundary';
import { SyncBadge } from '../components/SyncBadge';
import { ConflictResolutionModal } from '../components/ConflictResolutionModal';
import { mergeSyncedSnapshot } from '../lib/syncMerge';

function isSelfHostedSyncProvider(provider: string | null | undefined): boolean {
  const norm = (provider ?? '').trim().toLowerCase();
  return norm === 'tailscale' || norm === 'notelet_server' || norm === 'notelet-server';
}

const RecordingView = React.lazy(() =>
  import('../components/RecordingView').then((m) => ({ default: m.RecordingView }))
);
const NoteEditorView = React.lazy(() =>
  import('../components/NoteEditorView').then((m) => ({ default: m.NoteEditorView }))
);
const ChatView = React.lazy(() => import('../components/ChatView').then((m) => ({ default: m.ChatView })));
const UploadView = React.lazy(() => import('../components/UploadView').then((m) => ({ default: m.UploadView })));
const DictionaryView = React.lazy(() =>
  import('../components/DictionaryView').then((m) => ({ default: m.DictionaryView }))
);
const IntegrationsView = React.lazy(() =>
  import('../components/IntegrationsView').then((m) => ({ default: m.IntegrationsView }))
);
const SettingsView = React.lazy(() =>
  import('../components/SettingsView').then((m) => ({ default: m.SettingsView }))
);
import { useNoteSaveQueue } from '../hooks/useNoteSaveQueue';
import { NoteTitleFlushOptions } from '../components/note-editor/NoteTitleInput';
import {
  DEFAULT_AUDIO_CAPTURE_CAPABILITIES,
  FALLBACK_SETTINGS,
  INITIAL_RECORDING_STATUS,
  NavView,
} from './constants';

export const MainApp: React.FC = () => {
  const mobile = useMobileLayout();
  const android = isAndroidRuntime();
  const [initialLoaded, setInitialLoaded] = useState(!isTauriRuntime());
  const [view, setView] = useState<NavView>('home');
  const [noteDrawerOpen, setNoteDrawerOpen] = useState(false);
  const [chatHistoryDrawerOpen, setChatHistoryDrawerOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [recordingStartError, setRecordingStartError] = useState<string | null>(null);
  const [commandSearchOpen, setCommandSearchOpen] = useState(false);
  const [commandQuery, setCommandQuery] = useState('');
  const deferredCommandQuery = useDeferredValue(commandQuery);
  const [sidebarCollapsed, setSidebarCollapsed] = useState(() =>
    typeof window !== 'undefined' ? window.innerWidth < 900 : false
  );
  useEffect(() => {
    const onResize = () => setSidebarCollapsed(window.innerWidth < 900);
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);
  const [moreSheetOpen, setMoreSheetOpen] = useState(false);
  const [recordQuickOpen, setRecordQuickOpen] = useState(false);
  const recordLongPressTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const recordLongPressTriggeredRef = useRef(false);
  const [recordingSpaceId, setRecordingSpaceId] = useState('personal');
  const [snapshot, setSnapshot] = useState<AppDataSnapshot>({
    notes: [],
    folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
    dictionary: [],
    recipes: [],
    settings: FALLBACK_SETTINGS,
    audit_logs: [],
    chat_history: [],
  });

  const resumingPendingRef = React.useRef(false);
  const finalizingNoteIdsRef = React.useRef<Set<string>>(new Set());
  const realtimeWasUsedRef = React.useRef(false);
  const pendingTranscribeKey = useMemo(
    () =>
      snapshot.notes
        .map((n) => `${n.id}:${n.transcribe_pending ? 1 : 0}:${n.audio_path?.trim() ? 1 : 0}`)
        .join(','),
    [snapshot.notes]
  );
  useEffect(() => {
    if (!isTauriRuntime()) return;
    const resumePending = async () => {
      if (resumingPendingRef.current) return;
      if (typeof navigator !== 'undefined' && navigator.onLine === false) return;
      const pending = snapshot.notes.filter(
        (n) => n.transcribe_pending && Boolean(n.audio_path?.trim())
      );
      if (pending.length === 0) return;
      resumingPendingRef.current = true;
      try {
        for (const n of pending) {
          finalizingNoteIdsRef.current.add(n.id);
          try {
            await apiTranscribeRecording('', n.id);
            await refreshAll();
          } catch (err) {
            console.warn('resumePending failed:', n.id, sanitizeUserErrorText(err));
            // Retry on next online event or app startup
          } finally {
            finalizingNoteIdsRef.current.delete(n.id);
          }
        }
      } finally {
        resumingPendingRef.current = false;
      }
    };
    void resumePending();
    window.addEventListener('online', resumePending);
    return () => window.removeEventListener('online', resumePending);
  }, [pendingTranscribeKey]);
  const [models, setModels] = useState<AsrModelInfo[]>([]);
  const [devices, setDevices] = useState<AudioDeviceInfo[]>([]);
  const [audioCaptureCaps, setAudioCaptureCaps] = useState<AudioCaptureCapabilities>(
    DEFAULT_AUDIO_CAPTURE_CAPABILITIES
  );
  const [adapters, setAdapters] = useState<IntegrationAdapterInfo[]>([]);
  const [secretStatus, setSecretStatus] = useState<SecretStatus | null>(null);
  const [mcpPreview, setMcpPreview] = useState('');
  const [sourceMode, setSourceMode] = useState<AudioSourceMode>('mic');
  const [selectedDeviceId, setSelectedDeviceId] = useState('');
  const [recordOptionsOpen, setRecordOptionsOpen] = useState(false);

  const systemAudioDisabled = android && !audioCaptureCaps.supports_system_audio;
  const effectiveSourceMode: AudioSourceMode = systemAudioDisabled ? 'mic' : sourceMode;

  useEffect(() => {
    const saved = snapshot.settings.audio_source_mode;
    if (saved === 'mic' || saved === 'system' || saved === 'both') {
      setSourceMode(saved);
    }
  }, [snapshot.settings.audio_source_mode]);

  useEffect(() => {
    if (effectiveSourceMode !== 'system') {
      setSelectedDeviceId(snapshot.settings.preferred_mic_device_id ?? '');
    }
  }, [snapshot.settings.preferred_mic_device_id, effectiveSourceMode]);

  useEffect(() => {
    if (!recordOptionsOpen) return;
    const close = () => setRecordOptionsOpen(false);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setRecordOptionsOpen(false);
    };
    window.addEventListener('click', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('click', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [recordOptionsOpen]);

  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const noteReturnViewRef = useRef<NavView>('home');
  if (view !== 'editor' && view !== 'notes' && view !== 'recording') {
    noteReturnViewRef.current = view;
  }
  const isNoteDetailView = view === 'editor' || view === 'notes';

  useBackNavigation(
    isNoteDetailView,
    'note-detail',
    () => {
      flushPendingTitles(activeNoteIdRef.current ?? undefined);
      void flushPendingNote(activeNoteIdRef.current ?? undefined);
      setView(noteReturnViewRef.current);
    },
    BACK_LAYER.VIEW
  );
  useBackNavigation(
    mobile && moreSheetOpen,
    'more-sheet',
    () => setMoreSheetOpen(false),
    BACK_LAYER.DRAWER
  );
  useBackNavigation(
    mobile && chatHistoryDrawerOpen,
    'chat-history-drawer',
    () => setChatHistoryDrawerOpen(false),
    BACK_LAYER.DRAWER
  );
  useBackNavigation(
    recordOptionsOpen,
    'record-options',
    () => setRecordOptionsOpen(false),
    BACK_LAYER.DRAWER
  );
  useBackNavigation(
    settingsOpen,
    'settings',
    () => setSettingsOpen(false),
    BACK_LAYER.MODAL
  );
  useBackNavigation(
    commandSearchOpen,
    'command-search',
    () => setCommandSearchOpen(false),
    BACK_LAYER.MODAL
  );
  useBackNavigation(
    shortcutsOpen,
    'shortcuts',
    () => setShortcutsOpen(false),
    BACK_LAYER.MODAL
  );
  const [uploadQueueStatus, setUploadQueueStatus] = useState<{
    current: number;
    total: number;
    fileName: string;
  } | null>(null);
  const [pendingSeekMs, setPendingSeekMs] = useState<number | null>(null);
  const [meetingReminder, setMeetingReminder] = useState<{
    id: string;
    title: string;
    start_time: string;
  } | null>(null);

  useEffect(() => {
    const theme = snapshot.settings.theme ?? 'light';
    const apply = () => {
      if (theme === 'dark') {
        document.documentElement.setAttribute('data-theme', 'dark');
      } else if (theme === 'system') {
        const prefersDark =
          typeof window !== 'undefined' &&
          typeof window.matchMedia === 'function' &&
          window.matchMedia('(prefers-color-scheme: dark)').matches;
        document.documentElement.setAttribute('data-theme', prefersDark ? 'dark' : 'light');
      } else {
        document.documentElement.setAttribute('data-theme', 'light');
      }
    };
    apply();
    if (theme === 'system' && typeof window !== 'undefined' && typeof window.matchMedia === 'function') {
      const mq = window.matchMedia('(prefers-color-scheme: dark)');
      mq.addEventListener?.('change', apply);
      return () => mq.removeEventListener?.('change', apply);
    }
  }, [snapshot.settings.theme]);

  useEffect(() => {
    const onGlobalKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setCommandQuery('');
        setCommandSearchOpen((v) => !v);
      } else if ((e.ctrlKey || e.metaKey) && e.key === '/') {
        e.preventDefault();
        setShortcutsOpen((v) => !v);
      } else if (
        e.key === '?' &&
        !['INPUT', 'TEXTAREA', 'SELECT'].includes((e.target as HTMLElement)?.tagName) &&
        !(e.target as HTMLElement)?.isContentEditable
      ) {
        e.preventDefault();
        setShortcutsOpen((v) => !v);
      } else if (e.key === 'Escape') {
        setCommandSearchOpen(false);
        setShortcutsOpen(false);
      }
    };
    window.addEventListener('keydown', onGlobalKey);
    return () => window.removeEventListener('keydown', onGlobalKey);
  }, []);
  const [recStatus, setRecStatus] = useState<RecordingStatus>(INITIAL_RECORDING_STATUS);
  const [liveManualNotes, setLiveManualNotes] = useState('');
  const [liveSegments, setLiveSegments] = useState<TranscriptSegment[]>([]);
  const liveSegmentsRef = useRef<TranscriptSegment[]>(liveSegments);
  liveSegmentsRef.current = liveSegments;
  const [activeNoteId, setActiveNoteId] = useState<string | null>(null);
  const activeNoteIdRef = useRef<string | null>(activeNoteId);
  activeNoteIdRef.current = activeNoteId;
  const [openNoteSeq, setOpenNoteSeq] = useState(0);
  const [pendingSearchQuery, setPendingSearchQuery] = useState<string>('');
  const [recordingNoteId, setRecordingNoteId] = useState<string | null>(null);
  const recordingNoteIdRef = useRef<string | null>(null);
  recordingNoteIdRef.current = recordingNoteId;
  const recordingBaseManualNotesRef = useRef<string>('');
  const liveManualNotesRef = useRef(liveManualNotes);
  liveManualNotesRef.current = liveManualNotes;
  const liveManualNotesDirtyRef = useRef(false);
  const liveManualNotesTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const [localDeviceId, setLocalDeviceId] = useState<string | null>(null);
  const voiceTypingRef = useRef(false);
  const recStateRef = useRef(recStatus.state);
  recStateRef.current = recStatus.state;
  const startRecordingRef = useRef<(voiceTyping?: boolean) => Promise<void>>(async () => {});
  const stopAndFinishRef = useRef<() => Promise<void>>(async () => {});
  const [transcribing, setTranscribing] = useState(false);
  const [transcribeProgress, setTranscribeProgress] = useState<{
    note_id: string;
    progress: number;
    label: string;
  } | null>(null);
  const [transcribeError, setTranscribeError] = useState<string | null>(null);
  const [downloadProgress, setDownloadProgress] = useState<Record<string, number>>({});
  const [updateProgress, setUpdateProgress] = useState<number | null>(null);
  const [banner, setBanner] = useState<{ message: string; tone: 'info' | 'error' } | null>(null);
  const setBannerMessage = useCallback(
    (message: string | null, tone: 'info' | 'error' = 'info') => {
      setBanner(message ? { message, tone } : null);
    },
    []
  );
  const [autoSummarizingByNote, setAutoSummarizingByNote] = useState<Record<string, boolean>>({});
  const [summaryErrorByNote, setSummaryErrorByNote] = useState<Record<string, string | null>>({});
  const summarizingInFlightRef = React.useRef<Set<string>>(new Set());
  const settingsRef = React.useRef(snapshot.settings);
  settingsRef.current = snapshot.settings;
  const lastFallbackNoticeRef = React.useRef<string | null>(null);
  const maybeShowFallbackNotice = useCallback(
    (status: RecordingStatus | null | undefined) => {
      if (!status?.fallback_reason) return;
      const key = `${status.fallback_reason}:${status.fallback_detail ?? ''}`;
      if (lastFallbackNoticeRef.current === key) return;
      lastFallbackNoticeRef.current = key;
      const msg = formatSourceFallbackMessage(status.fallback_reason, status.fallback_detail);
      if (msg) setBannerMessage(msg, 'info');
    },
    [setBannerMessage]
  );
  const sourceModeRef = useRef<AudioSourceMode>(sourceMode);
  sourceModeRef.current = sourceMode;
  const selectedDeviceIdRef = useRef(selectedDeviceId);
  selectedDeviceIdRef.current = selectedDeviceId;
  const handleSelectSourceMode = useCallback(
    async (nextMode: AudioSourceMode) => {
      if (nextMode !== 'mic' && systemAudioDisabled) return;
      const prevMode = sourceModeRef.current;
      const clearMicDevice =
        prevMode !== nextMode && (prevMode === 'system' || nextMode === 'system');
      if (
        isTauriRuntime() &&
        (recStateRef.current === 'recording' || recStateRef.current === 'paused')
      ) {
        const nextDid = clearMicDevice ? null : selectedDeviceIdRef.current || null;
        lastFallbackNoticeRef.current = null;
        try {
          const st = await apiSwitchRecordingSource(nextMode, nextDid);
          if (!st) return;
          setRecStatus(st);
          const appliedMode: AudioSourceMode = st.source_mode;
          setSourceMode(appliedMode);
          if (prevMode !== appliedMode && (prevMode === 'system' || appliedMode === 'system')) {
            setSelectedDeviceId('');
          }
          if (st.fallback_reason) {
            maybeShowFallbackNotice(st);
          }
          if (appliedMode === nextMode) {
            const nextSettings: AppSettings = {
              ...settingsRef.current,
              audio_source_mode: appliedMode,
            };
            settingsRef.current = nextSettings;
            setSnapshot((prev) => ({ ...prev, settings: nextSettings }));
            try {
              const nextSnap = await apiSaveSettings(nextSettings);
              if (nextSnap?.settings) {
                setSnapshot((prev) => mergePreservingBusyNotes(prev, nextSnap));
              }
            } catch (error) {
              setBannerMessage(String(error));
            }
          }
        } catch (error) {
          setBannerMessage(sanitizeUserErrorText(error), 'error');
        }
        return;
      }

      setSourceMode(nextMode);
      if (clearMicDevice) {
        setSelectedDeviceId('');
      }
      const nextSettings: AppSettings = {
        ...settingsRef.current,
        audio_source_mode: nextMode,
      };
      settingsRef.current = nextSettings;
      setSnapshot((prev) => ({ ...prev, settings: nextSettings }));
      if (isTauriRuntime()) {
        try {
          const nextSnap = await apiSaveSettings(nextSettings);
          if (nextSnap?.settings) {
            setSnapshot((prev) => mergePreservingBusyNotes(prev, nextSnap));
          }
        } catch (error) {
          setBannerMessage(String(error));
        }
      }
    },
    [maybeShowFallbackNotice, setBannerMessage, systemAudioDisabled]
  );
  const [globalDragOver, setGlobalDragOver] = useState(false);
  const [syncStatus, setSyncStatus] = useState<SyncStatusEvent | null>(null);
  const [sseStatus, setSseStatus] = useState<SyncSseStatusEvent | null>(null);
  const [conflicts, setConflicts] = useState<SyncConflictRecord[]>([]);
  const conflictsRef = useRef<SyncConflictRecord[]>(conflicts);
  conflictsRef.current = conflicts;
  const [conflictsLoading, setConflictsLoading] = useState(false);
  const [conflictsError, setConflictsError] = useState<string | null>(null);
  const [conflictModalOpen, setConflictModalOpen] = useState(false);
  const [syncingNow, setSyncingNow] = useState(false);
  const popupSaveSeqRef = React.useRef(0);
  const snapshotRef = useRef(snapshot);
  snapshotRef.current = snapshot;
  const bannerForQueue = useCallback(
    (message: string, tone: 'info' | 'error' = 'error') => setBannerMessage(message, tone),
    [setBannerMessage]
  );
  const {
    getBusyNoteIds,
    listPendingNoteIds,
    hasPendingNoteWork,
    cancelPendingNoteSave,
    flushPendingNote,
    queueNoteUpdate,
    patchNote,
  } = useNoteSaveQueue(
    () => snapshotRef.current,
    setSnapshot,
    setActiveNoteId,
    bannerForQueue
  );
  const handleUpdateNote = queueNoteUpdate;
  const titleDirtyNoteIdsRef = useRef<Set<string>>(new Set());
  const titleFlushersRef = useRef<
    Map<string, (options?: NoteTitleFlushOptions) => Promise<void> | void>
  >(new Map());
  const handleTitleDirtyChange = useCallback((noteId: string, dirty: boolean) => {
    if (dirty) {
      titleDirtyNoteIdsRef.current.add(noteId);
    } else {
      titleDirtyNoteIdsRef.current.delete(noteId);
    }
  }, []);
  const registerTitleFlush = useCallback(
    (
      noteId: string,
      flush: ((options?: NoteTitleFlushOptions) => Promise<void> | void) | null
    ) => {
      if (flush) {
        titleFlushersRef.current.set(noteId, flush);
      } else {
        titleFlushersRef.current.delete(noteId);
      }
    },
    []
  );
  const flushPendingTitles = useCallback(
    (noteId?: string, options?: NoteTitleFlushOptions): Promise<void> => {
      const tasks: Promise<void>[] = [];
      const runOne = (
        fn?: (opts?: NoteTitleFlushOptions) => Promise<void> | void
      ) => {
        if (!fn) return;
        const res = fn(options);
        if (res && typeof (res as Promise<unknown>).then === 'function') {
          tasks.push(res as Promise<void>);
        }
      };
      if (noteId) {
        runOne(titleFlushersRef.current.get(noteId));
      } else {
        for (const flush of Array.from(titleFlushersRef.current.values())) {
          runOne(flush);
        }
      }
      return tasks.length > 0 ? Promise.all(tasks).then(() => {}) : Promise.resolve();
    },
    []
  );
  const navigateToView = useCallback(
    (nextView: NavView) => {
      flushPendingTitles(activeNoteIdRef.current ?? undefined);
      void flushPendingNote(activeNoteIdRef.current ?? undefined);
      setView(nextView);
    },
    [flushPendingNote, flushPendingTitles]
  );
  const getProtectedBusyIds = useCallback(() => {
    const ids = getBusyNoteIds();
    for (const id of finalizingNoteIdsRef.current) ids.add(id);
    for (const id of titleDirtyNoteIdsRef.current) ids.add(id);
    return ids;
  }, [getBusyNoteIds]);
  const getProtectedBusyIdsRef = useRef(getProtectedBusyIds);
  getProtectedBusyIdsRef.current = getProtectedBusyIds;
  const getOtherBusyIds = useCallback(
    (excludeFinalizingId?: string) => {
      const ids = getBusyNoteIds();
      for (const id of finalizingNoteIdsRef.current) {
        if (id !== excludeFinalizingId) ids.add(id);
      }
      for (const id of titleDirtyNoteIdsRef.current) ids.add(id);
      return ids;
    },
    [getBusyNoteIds]
  );
  const mergePreservingBusyNotes = useCallback(
    (
      prev: AppDataSnapshot,
      incoming: AppDataSnapshot,
      excludeFinalizingId?: string
    ): AppDataSnapshot => {
      const busyIds = excludeFinalizingId
        ? getOtherBusyIds(excludeFinalizingId)
        : getProtectedBusyIdsRef.current();
      if (busyIds.size === 0) return incoming;
      const merged = mergeSyncedSnapshot(prev, incoming, busyIds);
      return {
        ...incoming,
        notes: merged.notes,
        folders: merged.folders,
        popup_chat_sessions: merged.popup_chat_sessions,
        chat_history: merged.chat_history,
      };
    },
    [getOtherBusyIds]
  );

  const flushBeforeSync = useCallback(
    async (options?: { skipIfFocused?: boolean }) => {
      await flushPendingTitles(undefined, {
        skipIfComposing: true,
        skipIfFocused: options?.skipIfFocused,
      });
      flushLiveManualNotesRef.current();
      await flushPendingNote();
    },
    [flushPendingNote, flushPendingTitles]
  );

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
  }, [flushBeforeSync, getProtectedBusyIds, setBannerMessage]);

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
  }, [flushBeforeSync, getProtectedBusyIds, hasPendingNoteWork]);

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
    [getProtectedBusyIds, refreshConflicts, setBannerMessage]
  );

  const syncProvider = snapshot.settings.sync_provider;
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

  const runAutoSummarize = useCallback(
    async (note: Note, settingsOverride?: AppSettings) => {
      if (!isTauriRuntime()) return;
      const hasTranscript = note.segments.some((s) => s.text.trim().length > 0);
      const hasManualNotes = note.manual_notes.trim().length > 0;
      if (!hasTranscript && !hasManualNotes) return;
      if (summarizingInFlightRef.current.has(note.id)) return;

      const currentSettings = settingsOverride ?? settingsRef.current;
      const provider = (currentSettings.llm_provider || '').trim();
      if (!provider || provider === 'none') {
        const reason = t(
          '自動要約を実行できませんでした: LLMが未設定です。設定画面の「エージェント (LLM)」でプロバイダーを設定してください。'
        );
        setSummaryErrorByNote((prev) => ({ ...prev, [note.id]: reason }));
        setBannerMessage(reason, 'error');
        return;
      }

      summarizingInFlightRef.current.add(note.id);
      setAutoSummarizingByNote((prev) => ({ ...prev, [note.id]: true }));
      setSummaryErrorByNote((prev) => ({ ...prev, [note.id]: null }));
      try {
        const templateId = currentSettings.active_template_id?.trim() || undefined;
        const updated = await apiSummarizeNote(note.id, templateId);
        if (updated && updated.id) {
          setSnapshot((prev) => ({
            ...prev,
            notes: prev.notes.map((n) => (n.id === updated.id ? updated : n)),
          }));
          setBanner((prev) => (prev?.tone === 'error' ? null : prev));
        }
      } catch (err) {
        const detail = sanitizeUserErrorText(err);
        const reason = t('要約の自動生成に失敗しました: {0}', [detail]);
        setSummaryErrorByNote((prev) => ({ ...prev, [note.id]: reason }));
        setBannerMessage(reason, 'error');
      } finally {
        summarizingInFlightRef.current.delete(note.id);
        setAutoSummarizingByNote((prev) => ({ ...prev, [note.id]: false }));
      }
    },
    [setBannerMessage]
  );

  const remindedEventIdsRef = React.useRef<Set<string>>(new Set());
  useEffect(() => {
    if (!isTauriRuntime() || !snapshot.settings.calendar_reminder_enabled) return;
    const checkEvents = async () => {
      try {
        const events = await apiGetUpcomingCalendarEvents();
        const nowMs = Date.now();
        for (const ev of events) {
          if (remindedEventIdsRef.current.has(ev.id)) continue;
          const startMs = Date.parse(ev.start_time);
          if (!Number.isFinite(startMs)) continue;
          const diffMin = (startMs - nowMs) / 60000;
          if (diffMin >= -2 && diffMin <= 10) {
            remindedEventIdsRef.current.add(ev.id);
            setMeetingReminder({ id: ev.id, title: ev.title, start_time: ev.start_time });
            break;
          }
        }
      } catch {
        // ignore transient calendar errors
      }
    };
    void checkEvents();
    const timer = window.setInterval(() => void checkEvents(), 60000);
    return () => window.clearInterval(timer);
  }, [snapshot.settings.calendar_reminder_enabled]);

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
  }, [runRealtimeSync]);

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
  }, [refreshConflicts]);

  const refreshAll = useCallback(async () => {
    if (!isTauriRuntime()) {
      setInitialLoaded(true);
      return;
    }
    try {
      const [snapRes, mdlRes, devsRes, capsRes, secRes, adpRes, mcpRes, conflictsRes] =
        await Promise.allSettled([
          apiGetSnapshot(),
          apiListAsrModels(),
          apiListAudioDevices(),
          apiGetAudioCaptureCapabilities(),
          apiGetSecretStatus(),
          apiListIntegrationAdapters(),
          apiGetMcpConfigPreview(),
          apiListSyncConflicts(),
        ]);
      if (snapRes.status === 'fulfilled' && snapRes.value) {
        const incoming = snapRes.value;
        setSnapshot((prev) => {
          const merged = mergeSyncedSnapshot(prev, incoming, getProtectedBusyIdsRef.current());
          return {
            ...incoming,
            notes: merged.notes,
            folders: merged.folders,
            popup_chat_sessions: merged.popup_chat_sessions,
            chat_history: merged.chat_history,
          };
        });
      }
      if (mdlRes.status === 'fulfilled' && Array.isArray(mdlRes.value)) setModels(mdlRes.value);
      if (devsRes.status === 'fulfilled' && Array.isArray(devsRes.value)) setDevices(devsRes.value);
      if (
        capsRes.status === 'fulfilled' &&
        capsRes.value &&
        typeof capsRes.value.supports_system_audio === 'boolean'
      ) {
        setAudioCaptureCaps(capsRes.value);
      }
      if (secRes.status === 'fulfilled') setSecretStatus(secRes.value ?? null);
      if (adpRes.status === 'fulfilled' && Array.isArray(adpRes.value)) setAdapters(adpRes.value);
      if (mcpRes.status === 'fulfilled' && typeof mcpRes.value === 'string') setMcpPreview(mcpRes.value);
      if (conflictsRes.status === 'fulfilled' && Array.isArray(conflictsRes.value)) {
        setConflicts(conflictsRes.value);
      }
    } finally {
      setInitialLoaded(true);
    }
  }, []);

  const liveChatContextRef = useRef({
    active: false,
    noteId: null as string | null,
    segments: [] as TranscriptSegment[],
  });
  liveChatContextRef.current = {
    active: recStatus.state === 'recording' || recStatus.state === 'paused',
    noteId: recordingNoteId,
    segments: liveSegments,
  };

  const handleChatNotes = useCallback(
    async (ids: string[], q: string, spaceId?: string | null): Promise<ChatAnswer> => {
      let res: ChatAnswer;
      try {
        const { active, noteId, segments } = liveChatContextRef.current;
        const activeLiveNoteId =
          active && noteId && segments.length > 0 ? noteId : null;
        res = await apiChatNotes(
          ids,
          q,
          spaceId,
          activeLiveNoteId,
          activeLiveNoteId ? segments : undefined
        );
      } catch (err) {
        const sanitized = sanitizeUserErrorText(err);
        throw new Error(sanitized || t('チャットの応答取得に失敗しました。'));
      }
      if (!res || (!res.answer?.trim() && !(res.actions?.length) && !(res.proposed_actions?.length))) {
        throw new Error(t('AIから空の応答が返されました。モデル設定を確認して再試行してください。'));
      }
      if (isTauriRuntime()) {
        try {
          const snap = await apiGetSnapshot();
          if (snap) {
            setSnapshot((prev) => {
              const merged = mergeSyncedSnapshot(prev, snap, getProtectedBusyIdsRef.current());
              // chat_notes_cmd は popup_chat_sessions を更新しないため、
              // NoteChatPopup 側の未永続化セッションを古いスナップショットで上書きしない。
              const popup_chat_sessions =
                prev.popup_chat_sessions && prev.popup_chat_sessions.length > 0
                  ? prev.popup_chat_sessions
                  : merged.popup_chat_sessions;
              if (popup_chat_sessions === merged.popup_chat_sessions) {
                return merged;
              }
              return { ...merged, popup_chat_sessions };
            });
            return res;
          }
        } catch {
          // スナップショット再取得が失敗してもチャット応答の表示は継続する。
        }
      }
      setSnapshot((prev) => ({
        ...prev,
        chat_history: [
          {
            id: crypto.randomUUID(),
            timestamp: new Date().toISOString(),
            space_id: spaceId ?? null,
            question: q,
            answer: res.answer,
            thinking: res.thinking ?? null,
            citations: res.citations,
            actions: res.actions,
          },
          ...(prev.chat_history || []),
        ],
      }));
      return res;
    },
    []
  );

  useEffect(() => {
    void refreshAll();
  }, [refreshAll]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let cancelled = false;
    let unlistenDl: (() => void) | undefined;
    let unlistenUpd: (() => void) | undefined;
    let unlistenLiveSeg: (() => void) | undefined;
    let unlistenLiveErr: (() => void) | undefined;
    let unlistenTranscribeProg: (() => void) | undefined;

    void import('@tauri-apps/api/event').then(async ({ listen }) => {
      const f1 = await listen<{ model_id: string; progress: number }>('asr-download-progress', (ev) => {
        setDownloadProgress((prev) => ({ ...prev, [ev.payload.model_id]: ev.payload.progress }));
        if (ev.payload.progress >= 100) {
          void refreshAll();
        }
      });
      const f2 = await listen<{ progress: number }>('app-update-progress', (ev) => {
        setUpdateProgress(ev.payload.progress);
      });
      const f3 = await listen<TranscriptSegment>('live-transcript-segment', (ev) => {
        if (ev.payload && ev.payload.text) {
          realtimeWasUsedRef.current = true;
          setLiveSegments((prev) =>
            prev.some((s) => s.id === ev.payload.id) ? prev : [...prev, ev.payload]
          );
          const targetId = recordingNoteIdRef.current;
          if (targetId) {
            setSnapshot((prev) => ({
              ...prev,
              notes: prev.notes.map((n) =>
                n.id === targetId && !n.segments.some((s) => s.id === ev.payload.id)
                  ? { ...n, segments: [...n.segments, ev.payload] }
                  : n
              ),
            }));
          }
        }
      });
      const f4 = await listen<string>('live-transcript-error', (ev) => {
        if (typeof ev.payload === 'string' && ev.payload.trim()) {
          setTranscribeError(ev.payload);
        }
      });
      const f5 = await listen<{ note_id: string; progress: number; label: string }>(
        'asr-transcribe-progress',
        (ev) => {
          if (ev.payload) {
            setTranscribeProgress(ev.payload.progress >= 100 ? null : ev.payload);
          }
        }
      );
      if (cancelled) {
        f1();
        f2();
        f3();
        f4();
        f5();
      } else {
        unlistenDl = f1;
        unlistenUpd = f2;
        unlistenLiveSeg = f3;
        unlistenLiveErr = f4;
        unlistenTranscribeProg = f5;
      }
    });
    return () => {
      cancelled = true;
      unlistenDl?.();
      unlistenUpd?.();
      unlistenLiveSeg?.();
      unlistenLiveErr?.();
      unlistenTranscribeProg?.();
    };
  }, [refreshAll]);

  useTauriEvent<{ role?: string }>('global-shortcut-triggered', (payload) => {
    const role = payload?.role === 'voice_typing' ? 'voice_typing' : 'record';
    if (recStateRef.current === 'recording' || recStateRef.current === 'paused') {
      if (role === 'voice_typing' && !voiceTypingRef.current) return;
      void stopAndFinishRef.current();
    } else {
      void startRecordingRef.current(role === 'voice_typing');
    }
  }, []);

  useTauriEvent('overlay-stop-recording', () => {
    void stopAndFinishRef.current();
  }, []);

  useTauriEvent('overlay-start-recording', () => {
    void startRecordingRef.current();
  }, []);

  useTauriEvent<RecordingStatus>('recording-status', (status) => {
    if (status && status.state) {
      if (typeof document !== 'undefined' && document.hidden && status.state === 'recording') {
        return;
      }
      setRecStatus(status);
      if (status.state === 'idle' || status.state === 'error') {
        recordingNoteIdRef.current = null;
        setRecordingNoteId(null);
      }
      maybeShowFallbackNotice(status);
    }
  }, [maybeShowFallbackNotice]);

  const uiLanguage = snapshot.settings.ui_language === 'en' ? 'en' : 'ja';
  setLocale(uiLanguage);
  const folderNameById = useMemo(() => {
    const map = new Map<string, string>();
    for (const f of snapshot.folders) map.set(f.id, f.name);
    return map;
  }, [snapshot.folders]);
  const personalSpaceLabel = t('個人');
  const commandSearchResults = useMemo(() => {
    if (!commandSearchOpen) return [];
    const trimmed = deferredCommandQuery.trim();
    const q = trimmed.toLowerCase();
    return snapshot.notes
      .filter((n) => {
        if (!q) return true;
        return [n.title, n.summary, n.manual_notes, ...n.segments.map((s) => s.text)]
          .join(' ')
          .toLowerCase()
          .includes(q);
      })
      .slice(0, 12)
      .map((n) => ({
        note: n,
        spaceName: folderNameById.get(n.folder_id) ?? personalSpaceLabel,
        matches: trimmed ? findNoteSearchMatches(n, deferredCommandQuery) : [],
      }));
  }, [commandSearchOpen, deferredCommandQuery, snapshot.notes, folderNameById, personalSpaceLabel]);
  useEffect(() => {
    if (typeof document !== 'undefined') {
      document.documentElement.lang = uiLanguage;
    }
  }, [uiLanguage]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    void apiGetDeviceIdentity()
      .then((identity) => setLocalDeviceId(identity.device_id))
      .catch(() => {});
  }, []);

  const recordingAsrBlockReason = useMemo(
    () => getRecordingAsrBlockReason(snapshot.settings, models),
    [snapshot.settings, models],
  );
  const canStartRecording = !recordingAsrBlockReason;

  const clearRecordLongPress = () => {
    if (recordLongPressTimerRef.current) {
      clearTimeout(recordLongPressTimerRef.current);
      recordLongPressTimerRef.current = null;
    }
  };

  const ensureRecordingAsrReady = () => {
    if (!isTauriRuntime()) return true;
    const error = getRecordingAsrBlockReason(snapshot.settings, models);
    setRecordingStartError(error);
    if (error) setSettingsOpen(true);
    return !error;
  };

  const startRecordingInFlightRef = useRef(false);
  const startRecordingInNoteInFlightRef = useRef(false);
  const createManualNoteInFlightRef = useRef(false);

  const handleStartRecording = async (voiceTyping = false) => {
    if (startRecordingInFlightRef.current || startRecordingInNoteInFlightRef.current) return;
    if (!ensureRecordingAsrReady()) return;
    startRecordingInFlightRef.current = true;
    try {
      voiceTypingRef.current = voiceTyping;
      setTranscribeError(null);
      setLiveManualNotes('');
      setLiveSegments([]);
      recordingBaseManualNotesRef.current = '';
      if (!isTauriRuntime()) {
        const note = createEmptyNote(recordingSpaceId);
        note.title = '';
        setSnapshot((prev) => ({ ...prev, notes: [note, ...prev.notes] }));
        setRecordingNoteId(note.id);
        setActiveNoteId(note.id);
        if (!voiceTyping) setView('editor');
        return;
      }
      const note = createEmptyNote(recordingSpaceId);
      note.title = '';
      const nextSnap = await apiSaveNote(note);
      setSnapshot((prev) => mergePreservingBusyNotes(prev, nextSnap));
      setRecordingNoteId(note.id);
      if (!voiceTyping) {
        setActiveNoteId(note.id);
        setView('editor');
      }
      lastFallbackNoticeRef.current = null;
      const st = await apiStartRecording(effectiveSourceMode, selectedDeviceId || null, note.id);
      setRecStatus(st);
      maybeShowFallbackNotice(st);
    } catch (e) {
      voiceTypingRef.current = false;
      if (recStateRef.current !== 'recording' && recStateRef.current !== 'paused') {
        recordingNoteIdRef.current = null;
        setRecordingNoteId(null);
      }
      setBannerMessage(String(e));
    } finally {
      startRecordingInFlightRef.current = false;
    }
  };

  const handleStartRecordingInNote = async (targetNote?: Note) => {
    if (startRecordingInNoteInFlightRef.current || startRecordingInFlightRef.current) return;
    if (!ensureRecordingAsrReady()) return;
    startRecordingInNoteInFlightRef.current = true;
    try {
      voiceTypingRef.current = false;
      realtimeWasUsedRef.current = false;
      setTranscribeError(null);
      setLiveSegments([]);
      const resolvedNote = targetNote ?? activeNote;
      const resolvedNoteId = resolvedNote?.id || activeNoteId;
      recordingBaseManualNotesRef.current = resolvedNote?.manual_notes ?? '';
      setRecordingNoteId(resolvedNoteId);
      if (!isTauriRuntime()) return;
      lastFallbackNoticeRef.current = null;
      const st = await apiStartRecording(
        effectiveSourceMode,
        selectedDeviceId || null,
        resolvedNoteId
      );
      setRecStatus(st);
      maybeShowFallbackNotice(st);
    } catch (e) {
      if (recStateRef.current !== 'recording' && recStateRef.current !== 'paused') {
        recordingNoteIdRef.current = null;
        setRecordingNoteId(null);
      }
      setBannerMessage(sanitizeUserErrorText(e), 'error');
    } finally {
      startRecordingInNoteInFlightRef.current = false;
    }
  };

  const flushLiveManualNotes = useCallback(() => {
    if (liveManualNotesTimerRef.current) {
      clearTimeout(liveManualNotesTimerRef.current);
      liveManualNotesTimerRef.current = null;
    }
    if (!liveManualNotesDirtyRef.current) return;
    liveManualNotesDirtyRef.current = false;
    const targetId = recordingNoteIdRef.current;
    if (!targetId) return;
    const target = snapshotRef.current.notes.find((n) => n.id === targetId);
    if (!target) return;
    const nextManual = [recordingBaseManualNotesRef.current, liveManualNotesRef.current]
      .filter(Boolean)
      .join('\n');
    if (nextManual === target.manual_notes) return;
    patchNote(targetId, {
      manual_notes: nextManual,
      updated_at: new Date().toISOString(),
    });
    void flushPendingNote(targetId);
  }, [flushPendingNote, patchNote]);
  const flushLiveManualNotesRef = useRef(flushLiveManualNotes);
  flushLiveManualNotesRef.current = flushLiveManualNotes;

  const handleStopAndFinish = async () => {
    flushPendingTitles();
    flushLiveManualNotes();
    const preStopRecordingNoteId = recordingNoteIdRef.current;
    await flushPendingNote();
    lastFallbackNoticeRef.current = null;
    const isVoiceTyping = voiceTypingRef.current;
    let finalStatus: RecordingStatus;
    try {
      finalStatus = isTauriRuntime() ? await apiStopRecording() : recStatus;
    } catch (err) {
      voiceTypingRef.current = false;
      setBannerMessage(sanitizeUserErrorText(err), 'error');
      return;
    }
    setRecStatus(INITIAL_RECORDING_STATUS);
    const latestSnap = snapshotRef.current;
    const latestRecNoteId = preStopRecordingNoteId || recordingNoteIdRef.current;
    const latestActiveNoteId = activeNoteIdRef.current;
    const targetId = latestRecNoteId || latestActiveNoteId || activeNote?.id || null;
    recordingNoteIdRef.current = null;
    setRecordingNoteId(null);
    const existing = targetId ? latestSnap.notes.find((n) => n.id === targetId) : undefined;
    const nowStr = new Date().toLocaleTimeString('ja-JP', { hour: '2-digit', minute: '2-digit' });
    const capturedLiveSegments = [...liveSegmentsRef.current];
    const realtimeUsed = realtimeWasUsedRef.current || capturedLiveSegments.length > 0;
    const hasTempWav = Boolean(finalStatus.temp_wav_path);
    const latestLiveManual = liveManualNotesRef.current;
    const mergedSegments = existing
      ? (() => {
          if (capturedLiveSegments.length === 0) return existing.segments;
          const existingIds = new Set(existing.segments.map((s) => s.id));
          const additions = capturedLiveSegments.filter((s) => !existingIds.has(s.id));
          return additions.length > 0 ? [...existing.segments, ...additions] : existing.segments;
        })()
      : capturedLiveSegments;
    const mergedManualNotes = existing
      ? latestLiveManual
        ? [recordingBaseManualNotesRef.current, latestLiveManual].filter(Boolean).join('\n')
        : existing.manual_notes
      : latestLiveManual;
    const targetNote: Note = existing
      ? {
          ...existing,
          title: existing.title.trim() ? existing.title : t('録音ノート {0}', [nowStr]),
          duration_sec: existing.duration_sec + Math.round(finalStatus.elapsed_ms / 1000),
          manual_notes: mergedManualNotes,
          segments: mergedSegments,
          // Keep temp_wav_path untouched until apiTranscribeRecording completes & retains it
          audio_path: hasTempWav ? existing.audio_path || null : existing.audio_path || null,
          updated_at: new Date().toISOString(),
        }
      : {
          ...createEmptyNote(recordingSpaceId),
          duration_sec: Math.round(finalStatus.elapsed_ms / 1000),
          manual_notes: latestLiveManual,
          segments: capturedLiveSegments,
          audio_path: null,
          language: latestSnap.settings.language,
        };

    if (isTauriRuntime()) {
      finalizingNoteIdsRef.current.add(targetNote.id);
      let nextSnap: AppDataSnapshot;
      try {
        nextSnap = await apiSaveNote(targetNote);
        setSnapshot((prev) => mergePreservingBusyNotes(prev, nextSnap, targetNote.id));
        if (!isVoiceTyping) {
          setActiveNoteId(targetNote.id);
          setView('editor');
        }
      } catch (err) {
        finalizingNoteIdsRef.current.delete(targetNote.id);
        voiceTypingRef.current = false;
        setBannerMessage(sanitizeUserErrorText(err), 'error');
        return;
      }

      if (finalStatus.temp_wav_path) {
        setTranscribing(true);
        setTranscribeError(null);
        let noteForAutoSummary: Note | null = null;
        let settingsForAutoSummary: AppSettings | undefined;
        try {
          const updatedNote = await apiTranscribeRecording(
            finalStatus.temp_wav_path,
            targetNote.id,
            Boolean(existing),
            capturedLiveSegments,
            realtimeUsed
          );
          const baseSegments = existing?.segments ?? [];
          const nextSegs =
            updatedNote.segments.length > 0
              ? updatedNote.segments
              : capturedLiveSegments.length > 0
                ? [...baseSegments, ...capturedLiveSegments]
                : baseSegments;
          const finalNote =
            updatedNote.segments.length > 0 ? updatedNote : { ...updatedNote, segments: nextSegs };
          const savedSnap = await apiSaveNote(finalNote);
          setSnapshot((prev) => mergePreservingBusyNotes(prev, savedSnap, targetNote.id));
          setLiveSegments([]);
          realtimeWasUsedRef.current = false;
          if (isVoiceTyping) {
            const text = finalNote.segments
              .map((seg) => seg.text.trim())
              .filter(Boolean)
              .join('\n');
            if (text) {
              const hint = await apiCopyAndPreparePaste(text);
              setBannerMessage(hint);
            } else {
              setBannerMessage(t('発話が検出されませんでした。'));
            }
            voiceTypingRef.current = false;
          } else {
            noteForAutoSummary = finalNote;
            settingsForAutoSummary = savedSnap.settings;
          }
        } catch (err) {
          voiceTypingRef.current = false;
          setTranscribeError(sanitizeUserErrorText(err));
          // Keep captured live segments visible; do not wipe them on error.
          setSnapshot((prev) => ({
            ...prev,
            notes: prev.notes.map((n) =>
              n.id === targetNote.id
                ? {
                    ...n,
                    segments:
                      n.segments.length > 0
                        ? n.segments
                        : capturedLiveSegments.length > 0
                          ? [...(existing?.segments ?? []), ...capturedLiveSegments]
                          : n.segments,
                    transcribe_pending: true,
                  }
                : n
            ),
          }));
        } finally {
          finalizingNoteIdsRef.current.delete(targetNote.id);
          setTranscribing(false);
        }
        if (noteForAutoSummary) {
          await runAutoSummarize(noteForAutoSummary, settingsForAutoSummary);
        }
      } else {
        finalizingNoteIdsRef.current.delete(targetNote.id);
        setLiveSegments([]);
        realtimeWasUsedRef.current = false;
        voiceTypingRef.current = false;
        if (!isVoiceTyping) {
          await runAutoSummarize(targetNote, nextSnap.settings);
        }
      }
    } else {
      setSnapshot((prev) => ({
        ...prev,
        notes: existing
          ? prev.notes.map((n) => (n.id === targetNote.id ? targetNote : n))
          : [targetNote, ...prev.notes],
      }));
      if (!isVoiceTyping) {
        setActiveNoteId(targetNote.id);
        setView('editor');
      }
      setLiveSegments([]);
      realtimeWasUsedRef.current = false;
      voiceTypingRef.current = false;
    }
  };

  startRecordingRef.current = handleStartRecording;
  stopAndFinishRef.current = handleStopAndFinish;

  const handleRetranscribeNote = async (noteId: string) => {
    if (!isTauriRuntime()) return;
    setTranscribing(true);
    setTranscribeError(null);
    finalizingNoteIdsRef.current.add(noteId);
    let completedNote: Note | null = null;
    try {
      const updatedNote = await apiTranscribeRecording('', noteId);
      setSnapshot((prev) => ({
        ...prev,
        notes: prev.notes.map((n) => (n.id === updatedNote.id ? updatedNote : n)),
      }));
      completedNote = updatedNote;
    } catch (err) {
      setTranscribeError(String(err));
    } finally {
      finalizingNoteIdsRef.current.delete(noteId);
      setTranscribing(false);
    }
    if (completedNote) {
      await runAutoSummarize(completedNote);
    }
  };

  const handleImportNotes = async (notesToImport: Note[]) => {
    if (notesToImport.length === 0) return;
    if (isTauriRuntime()) {
      let latest = snapshot;
      for (const note of notesToImport) {
        latest = await apiSaveNote(note);
      }
      setSnapshot((prev) => mergePreservingBusyNotes(prev, latest));
    } else {
      setSnapshot((prev) => ({
        ...prev,
        notes: [...notesToImport, ...prev.notes],
      }));
    }
  };

  const handleUploadAndTranscribe = async (file: File) => {
    const newNote = createEmptyNote();
    newNote.title = file.name.replace(/\.[^/.]+$/, '') || t('アップロード録音');
    newNote.language = snapshot.settings.language;
    setTranscribeError(null);

    if (!isTauriRuntime()) {
      setSnapshot((prev) => ({ ...prev, notes: [newNote, ...prev.notes] }));
      setActiveNoteId(newNote.id);
      setView('editor');
      return;
    }

    const nextSnap = await apiSaveNote(newNote);
    setSnapshot((prev) => mergePreservingBusyNotes(prev, nextSnap));
    setActiveNoteId(newNote.id);
    setTranscribing(true);
    let completedNote: Note | null = null;
    try {
      const buffer = await file.arrayBuffer();
      const bytes = Array.from(new Uint8Array(buffer));
      const updated = await apiTranscribeUploadedAudio(file.name, bytes, newNote.id);
      setSnapshot((prev) => ({
        ...prev,
        notes: prev.notes.map((n) => (n.id === updated.id ? updated : n)),
      }));
      setView('editor');
      completedNote = updated;
    } catch (err) {
      setTranscribeError(String(err));
    } finally {
      setTranscribing(false);
    }
    if (completedNote) {
      await runAutoSummarize(completedNote, nextSnap.settings);
    }
  };

  const handleUploadUrlAndTranscribe = async (url: string) => {
    const newNote = createEmptyNote(recordingSpaceId);
    newNote.title = url.split('/').pop()?.split('?')[0] || t('動画リンク録音');
    newNote.language = snapshot.settings.language;
    setTranscribeError(null);

    if (!isTauriRuntime()) {
      setSnapshot((prev) => ({ ...prev, notes: [newNote, ...prev.notes] }));
      setActiveNoteId(newNote.id);
      setView('editor');
      return;
    }

    const nextSnap = await apiSaveNote(newNote);
    setSnapshot((prev) => mergePreservingBusyNotes(prev, nextSnap));
    setActiveNoteId(newNote.id);
    setTranscribing(true);
    let completedNote: Note | null = null;
    try {
      const updated = await apiTranscribeUploadedUrl(url, newNote.id);
      setSnapshot((prev) => ({
        ...prev,
        notes: prev.notes.map((n) => (n.id === updated.id ? updated : n)),
      }));
      setView('editor');
      completedNote = updated;
    } catch (err) {
      setTranscribeError(String(err));
    } finally {
      setTranscribing(false);
    }
    if (completedNote) {
      await runAutoSummarize(completedNote, nextSnap.settings);
    }
  };

  useEffect(() => {
    const flush = () => {
      flushPendingTitles();
      flushLiveManualNotes();
      void flushPendingNote();
    };
    const syncVisibilityClass = () => {
      if (typeof document !== 'undefined') {
        document.documentElement.classList.toggle('app-hidden', document.visibilityState === 'hidden');
      }
    };
    syncVisibilityClass();
    const resumeSync = () => {
      if (!isTauriRuntime()) return;
      const provider = settingsRef.current.sync_provider;
      if (!provider || provider === 'none') return;
      if (isSelfHostedSyncProvider(provider)) {
        void apiRestartSyncSse().catch(() => {});
      }
      void runRealtimeSync();
    };
    const onVisibility = () => {
      syncVisibilityClass();
      if (document.visibilityState === 'hidden') {
        flush();
      } else {
        resumeSync();
      }
    };
    window.addEventListener('beforeunload', flush);
    window.addEventListener('pagehide', flush);
    window.addEventListener('focus', resumeSync);
    window.addEventListener('online', resumeSync);
    document.addEventListener('visibilitychange', onVisibility);
    return () => {
      window.removeEventListener('beforeunload', flush);
      window.removeEventListener('pagehide', flush);
      window.removeEventListener('focus', resumeSync);
      window.removeEventListener('online', resumeSync);
      document.removeEventListener('visibilitychange', onVisibility);
      if (typeof document !== 'undefined') {
        document.documentElement.classList.remove('app-hidden');
      }
      flush();
    };
  }, [flushLiveManualNotes, flushPendingNote, flushPendingTitles, runRealtimeSync]);

  const handleCreateManualNote = async (folderId?: string) => {
    if (createManualNoteInFlightRef.current) return;
    createManualNoteInFlightRef.current = true;
    try {
      flushPendingTitles(activeNoteIdRef.current ?? undefined);
      void flushPendingNote(activeNoteIdRef.current ?? undefined);
      const note = createEmptyNote(folderId || recordingSpaceId || 'personal');
      note.title = '';
      if (isTauriRuntime()) {
        const next = await apiSaveNote(note);
        setSnapshot((prev) => mergePreservingBusyNotes(prev, next));
      } else {
        setSnapshot((prev) => ({ ...prev, notes: [note, ...prev.notes] }));
      }
      setActiveNoteId(note.id);
      setView('editor');
    } finally {
      createManualNoteInFlightRef.current = false;
    }
  };

  const activeNote =
    snapshot.notes.find((n) => n.id === activeNoteId) || snapshot.notes[0] || null;
  const isRecordingActive = recStatus.state === 'recording' || recStatus.state === 'paused';

  // ノートを切り替えたり画面を離れたら、縦画面のノート一覧ドロワーは閉じる。
  useEffect(() => {
    setNoteDrawerOpen(false);
  }, [activeNoteId, view]);

  useEffect(() => {
    setChatHistoryDrawerOpen(false);
  }, [view]);

  const navItems: { id: NavView; label: string; icon: React.ComponentType<{ size?: number; strokeWidth?: number }> }[] = [
    { id: 'home', label: t('ホーム'), icon: Home },
    { id: 'chat', label: t('チャット'), icon: MessageSquare },
    { id: 'notes', label: t('ノート'), icon: FileText },
    { id: 'upload', label: t('アップロード'), icon: Upload },
    { id: 'dictionary', label: t('辞書'), icon: BookOpen },
    { id: 'integrations', label: t('連携'), icon: Link2 },
  ];

  const topbarTitle =
    view === 'editor'
      ? t('ノート')
      : view === 'recording'
        ? t('録音')
        : navItems.find((n) => n.id === view)?.label ?? t('ホーム');
  const showNoteListTrigger = mobile && isNoteDetailView && Boolean(activeNote);
  const showChatHistoryTrigger = mobile && view === 'chat';
  const showListDrawerTrigger = showNoteListTrigger || showChatHistoryTrigger;
  const listDrawerOpen = showChatHistoryTrigger ? chatHistoryDrawerOpen : noteDrawerOpen;

  const handleSaveFolder = async (folder: { id: string; name: string; is_shared: boolean; permission: 'owner' | 'editor' | 'viewer' }) => {
    if (isTauriRuntime()) {
      const next = await apiSaveFolder(folder);
      setSnapshot((prev) => mergePreservingBusyNotes(prev, next));
    } else {
      setSnapshot((prev) => ({
        ...prev,
        folders: prev.folders.some((f) => f.id === folder.id)
          ? prev.folders.map((f) => (f.id === folder.id ? folder : f))
          : [...prev.folders, folder],
      }));
    }
  };

  const handleDeleteFolder = async (folderId: string) => {
    flushPendingTitles();
    await flushPendingNote();
    if (isTauriRuntime()) {
      const next = await apiDeleteFolder(folderId);
      setSnapshot((prev) => mergePreservingBusyNotes(prev, next));
    } else {
      setSnapshot((prev) => ({
        ...prev,
        folders: prev.folders.filter((f) => f.id !== folderId),
      }));
    }
    if (recordingSpaceId === folderId) {
      setRecordingSpaceId('personal');
    }
  };

  const settingsModal = settingsOpen ? (
    <div
      className="settings-modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label={t('設定')}
      onClick={(e) => {
        if (e.target === e.currentTarget) setSettingsOpen(false);
      }}
    >
      <div className="settings-modal-panel">
        {mobile ? (
          <div className="settings-mobile-header">
            <h2 className="settings-mobile-header-title">{t('設定')}</h2>
            <button
              type="button"
              aria-label={t('設定を閉じる')}
              className="btn btn-ghost btn-icon settings-mobile-close-btn"
              onClick={() => setSettingsOpen(false)}
            >
              <X size={18} strokeWidth={1.75} />
            </button>
          </div>
        ) : (
          <button
            type="button"
            aria-label={t('設定を閉じる')}
            className="btn btn-ghost settings-close-btn"
            onClick={() => setSettingsOpen(false)}
          >
            <X size={18} strokeWidth={1.75} />
          </button>
        )}
        {recordingStartError && (
          <div role="alert" className="settings-error" style={{ margin: '16px 24px 0' }}>
            {recordingStartError}
          </div>
        )}
        <React.Suspense fallback={null}>
        <SettingsView
          settings={snapshot.settings}
          models={models}
          secretStatus={secretStatus}
          downloadProgress={downloadProgress}
          updateProgress={updateProgress}
          audioCaptureCapabilities={audioCaptureCaps}
          effectiveSourceMode={effectiveSourceMode}
          onSelectSourceMode={handleSelectSourceMode}
          onSaveSettings={async (next) => {
            if (isTauriRuntime()) {
              const saved = await apiSaveSettings(next);
              setSnapshot((prev) => mergePreservingBusyNotes(prev, saved));
              await refreshAll();
            } else {
              setSnapshot((prev) => ({ ...prev, settings: next }));
            }
          }}
          onDownloadModel={async (modelId) => {
            try {
              await apiDownloadAsrModel(modelId);
              await refreshAll();
            } catch (e) {
              setBannerMessage(String(e));
            }
          }}
          onInstallRuntime={async (kind) => {
            try {
              await apiInstallAsrRuntime(kind);
              await refreshAll();
              setBannerMessage(t('{0} をインストールしました', [kind === 'whisper' ? 'whisper.cpp' : 'sherpa-onnx-offline']));
            } catch (e) {
              setBannerMessage(String(e));
            }
          }}
          onCheckUpdate={apiCheckAppUpdate}
          onInstallUpdate={apiInstallAppUpdate}
          onSetSecret={async (key, val) => {
            await apiSetSecret(key, val);
            await refreshAll();
          }}
          onExportAll={async () => {
            await flushPendingNote();
            const json = isTauriRuntime()
              ? await apiExportAllData()
              : JSON.stringify(snapshot, null, 2);
            const outcome = await exportTextFile(
              'notelet-export.json',
              json,
              'application/json'
            );
            const msg = formatExportSavedMessage(outcome);
            setBannerMessage(msg);
            return msg;
          }}
          onPurgeAll={async () => {
            titleDirtyNoteIdsRef.current.clear();
            for (const noteId of listPendingNoteIds()) {
              cancelPendingNoteSave(noteId);
            }
            if (isTauriRuntime()) {
              setSnapshot(await apiPurgeAllData());
            } else {
              setSnapshot((prev) => ({ ...prev, notes: [], audit_logs: [] }));
            }
          }}
          folders={snapshot.folders}
          notes={snapshot.notes}
          onImportNotes={handleImportNotes}
          onRestoreBackup={async (jsonText: string) => {
            await flushPendingNote();
            const merged = mergeNoteletBackupJson(jsonText, snapshot);
            if (isTauriRuntime()) {
              setSnapshot(await apiRestoreBackupSnapshot(merged.snapshot));
            } else {
              setSnapshot(merged.snapshot);
            }
          }}
          onExportObsidianZip={async () => {
            const bytes = exportNotesAsObsidianZipBytes(snapshot.notes, snapshot.folders);
            const outcome = await exportBinaryFile(
              'notelet-obsidian-markdown.zip',
              bytes,
              'application/zip'
            );
            const msg = formatExportSavedMessage(outcome);
            setBannerMessage(msg);
            return msg;
          }}
          syncStatus={syncStatus}
          sseStatus={sseStatus}
          conflictCount={conflicts.length}
          onOpenConflicts={() => void openConflictModal()}
          onConflictsChanged={refreshConflicts}
          onBeforeSync={() => flushBeforeSync()}
          onSyncSnapshot={(nextSnap) =>
            setSnapshot((prev) => mergeSyncedSnapshot(prev, nextSnap, getProtectedBusyIds()))
          }
          onRefreshAll={refreshAll}
        />
        </React.Suspense>
      </div>
    </div>
  ) : null;

  if (isTauriRuntime() && !initialLoaded) {
    return (
      <div
        className={`app-shell ${mobile ? 'mobile' : ''}`}
        style={{
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'center',
          minHeight: '100vh',
          padding: '24px',
        }}
      >
        <div role="status" className="text-muted" style={{ fontSize: '14px' }}>
          {t('読み込み中...')}
        </div>
      </div>
    );
  }

  return (
    <div
      className={`app-shell ${mobile ? 'mobile' : ''}`}
      onDragOver={(e) => {
        if (e.dataTransfer.types.includes('Files')) {
          e.preventDefault();
          setGlobalDragOver(true);
        }
      }}
      onDragLeave={(e) => {
        if (e.currentTarget === e.target) {
          setGlobalDragOver(false);
        }
      }}
      onDrop={async (e) => {
        setGlobalDragOver(false);
        const files = Array.from(e.dataTransfer.files ?? []);
        if (files.length === 0) return;
        e.preventDefault();
        for (let i = 0; i < files.length; i += 1) {
          setUploadQueueStatus({
            current: i + 1,
            total: files.length,
            fileName: files[i].name,
          });
          await handleUploadAndTranscribe(files[i]);
        }
        setUploadQueueStatus(null);
      }}
    >
      {globalDragOver && (
        <div className="global-drag-overlay">
          <Upload size={32} strokeWidth={1.75} />
          <strong style={{ fontSize: '16px' }}>
            {t('音声・動画ファイルをドロップして新規ノートを作成＆文字起こし')}
          </strong>
          <span className="global-drag-overlay-sub">
            {t('対応形式: WAV / MP3 / M4A / MP4 / MOV / WebM / OGG / FLAC')}
          </span>
        </div>
      )}
      {!mobile && (
      <aside className={`sidebar ${sidebarCollapsed ? 'collapsed' : ''}`}>
        <nav className="nav-list" aria-label={t('メインメニュー')} style={{ marginTop: '8px' }}>
          {navItems.map((item) => {
            const Icon = item.icon;
            const isActive =
              view === item.id ||
              (item.id === 'notes' && view === 'editor') ||
              (item.id === 'home' && view === 'recording');
            return (
              <button
                key={item.id}
                type="button"
                className={`nav-item ${isActive ? 'active' : ''}`}
                onClick={() => navigateToView(item.id)}
              >
                <Icon size={16} strokeWidth={1.5} />
                {!sidebarCollapsed && <span>{item.label}</span>}
              </button>
            );
          })}
        </nav>

        <div className="sidebar-footer">
          {recordOptionsOpen && !sidebarCollapsed && (
            <div
              className="record-options-popover"
              role="dialog"
              aria-label={t('録音設定')}
              onClick={(e) => e.stopPropagation()}
            >
              <div style={{ display: 'flex', flexDirection: 'column', gap: '4px' }}>
                <span className="popover-field-label">
                  {t('録音ソース')}
                </span>
                <div style={{ display: 'flex', gap: '4px' }}>
                  {(
                    [
                      { id: 'mic', label: t('マイク') },
                      { id: 'system', label: t('本体音声') },
                      { id: 'both', label: t('両方') },
                    ] as const
                  ).map((opt) => (
                    <button
                      key={opt.id}
                      type="button"
                      className={`tab-btn ${effectiveSourceMode === opt.id ? 'active' : ''}`}
                      style={{ flex: 1, height: '28px', padding: '0 8px', fontSize: '12px' }}
                      disabled={opt.id !== 'mic' && systemAudioDisabled}
                      onClick={() => handleSelectSourceMode(opt.id)}
                    >
                      {opt.label}
                    </button>
                  ))}
                </div>
                {systemAudioDisabled && (
                  <p className="text-muted" style={{ margin: '2px 0 0', fontSize: '11px', lineHeight: 1.4 }}>
                    {t('本体の音・両方の録音は Android 10（API 29）以上で利用できます。現在はマイク録音のみ使用できます。')}
                  </p>
                )}
              </div>

              {effectiveSourceMode !== 'system' && (
                <div style={{ display: 'flex', flexDirection: 'column', gap: '4px' }}>
                  <span className="popover-field-label">
                    {t('マイク')}
                  </span>
                  <select
                    aria-label={t('使用するマイク')}
                    className="input"
                    style={{ minHeight: '32px', fontSize: '12px', padding: '4px 8px' }}
                    value={selectedDeviceId}
                    onChange={(e) => {
                      const deviceId = e.target.value;
                      setSelectedDeviceId(deviceId);
                      const settings = {
                        ...snapshot.settings,
                        preferred_mic_device_id: deviceId || null,
                      };
                      if (isTauriRuntime()) {
                        void apiSaveSettings(settings)
                          .then((nextSnap) =>
                            setSnapshot((prev) => mergePreservingBusyNotes(prev, nextSnap))
                          )
                          .catch((error) => setBannerMessage(String(error)));
                      } else {
                        setSnapshot((prev) => ({ ...prev, settings }));
                      }
                    }}
                  >
                    <option value="">{t('既定のマイク (自動)')}</option>
                    {devices
                      .filter((d) => d.kind === 'input')
                      .map((d) => (
                        <option key={d.id} value={d.id}>
                          {d.name}
                        </option>
                      ))}
                  </select>
                </div>
              )}

              {effectiveSourceMode === 'system' && devices.some((d) => d.kind === 'loopback') && (
                <div style={{ display: 'flex', flexDirection: 'column', gap: '4px' }}>
                  <span className="popover-field-label">
                    {t('システム音声')}
                  </span>
                  <select
                    aria-label={t('使用するシステム音声入力')}
                    className="input"
                    style={{ minHeight: '32px', fontSize: '12px', padding: '4px 8px' }}
                    value={selectedDeviceId}
                    onChange={(e) => setSelectedDeviceId(e.target.value)}
                  >
                    <option value="">{t('既定のシステム音声入力 (自動)')}</option>
                    {devices
                      .filter((d) => d.kind === 'loopback')
                      .map((d) => (
                        <option key={d.id} value={d.id}>
                          {d.name}
                        </option>
                      ))}
                  </select>
                </div>
              )}

              <div style={{ display: 'flex', flexDirection: 'column', gap: '4px' }}>
                <span className="popover-field-label">
                  {t('保存先スペース')}
                </span>
                <select
                  aria-label={t('録音先のスペース')}
                  className="input"
                  style={{ minHeight: '32px', fontSize: '12px', padding: '4px 8px' }}
                  value={recordingSpaceId}
                  onChange={(e) => setRecordingSpaceId(e.target.value)}
                >
                  {snapshot.folders.map((f) => (
                    <option key={f.id} value={f.id}>
                      {f.name}
                    </option>
                  ))}
                </select>
              </div>
            </div>
          )}

          <button
            type="button"
            aria-label={t('設定')}
            title={t('設定')}
            className={`btn-icon-circle ${settingsOpen ? 'active' : ''}`}
            onClick={() => setSettingsOpen(true)}
          >
            <Settings size={18} strokeWidth={1.5} />
          </button>

          {!sidebarCollapsed && (
            <div className={`record-split-group ${isRecordingActive ? 'recording' : ''}`}>
              <button
                type="button"
                className="record-split-btn"
                disabled={!isRecordingActive && !canStartRecording}
                onClick={() => {
                  setRecordOptionsOpen(false);
                  if (isRecordingActive) {
                    void handleStopAndFinish();
                  } else {
                    void handleStartRecording();
                  }
                }}
              >
                {isRecordingActive ? <Square size={14} strokeWidth={1.5} /> : <Mic size={14} strokeWidth={1.5} />}
                <span>{isRecordingActive ? t('停止') : t('録音')}</span>
              </button>
              <button
                type="button"
                className="record-split-chevron"
                aria-label={t('録音オプション')}
                aria-expanded={recordOptionsOpen}
                onClick={(e) => {
                  e.stopPropagation();
                  setRecordOptionsOpen((o) => !o);
                }}
              >
                <ChevronDown size={14} strokeWidth={2} />
              </button>
            </div>
          )}
        </div>
      </aside>
      )}

      <main className="main-area">
        <div className="main-canvas">
          <header className="topbar">
            <div className="topbar-left">
              {showListDrawerTrigger ? (
                <button
                  type="button"
                  className="topbar-title topbar-title-button"
                  aria-label={showChatHistoryTrigger ? t('会話履歴を開く') : t('ノート一覧を開く')}
                  aria-expanded={listDrawerOpen}
                  aria-controls={showChatHistoryTrigger ? 'chat-history-rail' : 'note-list-drawer'}
                  onClick={() =>
                    showChatHistoryTrigger
                      ? setChatHistoryDrawerOpen(true)
                      : setNoteDrawerOpen(true)
                  }
                >
                  <span className="topbar-title-text">{topbarTitle}</span>
                  <ChevronDown
                    size={14}
                    strokeWidth={2}
                    aria-hidden="true"
                    className="topbar-title-chevron"
                  />
                </button>
              ) : (
                <h1 className="topbar-title">{topbarTitle}</h1>
              )}

              {(() => {
                const syncEnabled = Boolean(
                  snapshot.settings.sync_provider && snapshot.settings.sync_provider !== 'none'
                );
                const onSyncClick = syncEnabled ? () => void triggerSyncNow() : undefined;
                const onConflictClick = () => void openConflictModal();
                if ((view === 'notes' || view === 'editor') && activeNote) {
                  return (
                    <SyncBadge
                      sync={activeNote.sync}
                      storageMode={activeNote.storage_mode}
                      onClick={
                        activeNote.sync?.status === 'conflict' ? onConflictClick : onSyncClick
                      }
                      disabled={syncingNow}
                    />
                  );
                }
                if (syncEnabled) {
                  const conflictNote = snapshot.notes.find((n) => n.sync?.status === 'conflict');
                  if (conflicts.length > 0 || conflictNote) {
                    return (
                      <SyncBadge
                        sync={{
                          status: 'conflict',
                          last_synced_at: conflictNote?.sync?.last_synced_at ?? null,
                          error: conflictNote?.sync?.error ?? null,
                        }}
                        storageMode={snapshot.settings.cloud_only_mode ? 'cloud_only' : 'local'}
                        onClick={onConflictClick}
                        disabled={syncingNow}
                      />
                    );
                  }
                  const failedNote = snapshot.notes.find((n) => n.sync?.status === 'failed');
                  if (failedNote) {
                    return (
                      <SyncBadge
                        sync={{
                          status: 'failed',
                          last_synced_at: failedNote.sync?.last_synced_at ?? null,
                          error: failedNote.sync?.error ?? null,
                        }}
                        storageMode={snapshot.settings.cloud_only_mode ? 'cloud_only' : 'local'}
                        onClick={onSyncClick}
                        disabled={syncingNow}
                      />
                    );
                  }
                  if (snapshot.notes.some((n) => n.sync?.status === 'pending')) {
                    return (
                      <SyncBadge
                        sync={{ status: 'pending', last_synced_at: null, error: null }}
                        storageMode={snapshot.settings.cloud_only_mode ? 'cloud_only' : 'local'}
                        onClick={onSyncClick}
                        disabled={syncingNow}
                      />
                    );
                  }
                }
                return null;
              })()}
            </div>

            <button
              type="button"
              className="topbar-search"
              aria-label={t('ノートや会話を検索')}
              onClick={() => {
                setCommandQuery('');
                setCommandSearchOpen(true);
              }}
            >
              <Search size={14} strokeWidth={1.5} className="shrink-0" />
              <span>{t('ノートや会話を検索...')}</span>
            </button>

            <div className="topbar-right">
              <div id="topbar-share-slot" className="topbar-share-slot" />
              {!mobile && (
                <button
                  type="button"
                  className="btn btn-ghost btn-icon"
                  title={t('キーボードショートカット (?)')}
                  onClick={() => setShortcutsOpen(true)}
                >
                  ?
                </button>
              )}
              <button
                type="button"
                className="btn btn-secondary btn-sm topbar-new-note-btn"
                aria-label={t('新規ノート')}
                onClick={() => handleCreateManualNote(recordingSpaceId)}
              >
                <Plus size={14} strokeWidth={1.5} />
                {!mobile && <span className="topbar-new-note-label">{t('新規ノート')}</span>}
              </button>
            </div>
          </header>

          <div className="main-scroll">
        {uploadQueueStatus && (
          <div
            role="status"
            style={{
              padding: '12px 24px',
              backgroundColor: 'var(--accent-tint)',
              borderBottom: '1px solid var(--accent-border)',
              display: 'flex',
              justifyContent: 'space-between',
              alignItems: 'center',
              fontSize: '12.5px',
            }}
          >
            <span>
              {t('インポート文字起こし中 ({0}/{1}):', [uploadQueueStatus.current, uploadQueueStatus.total])}{' '}
              <strong>{uploadQueueStatus.fileName}</strong>
            </span>
          </div>
        )}
        {meetingReminder && (
          <div
            style={{
              padding: '12px 24px',
              backgroundColor: 'var(--warning-bg)',
              borderBottom: '1px solid var(--border-subtle)',
              display: 'flex',
              justifyContent: 'space-between',
              alignItems: 'center',
              gap: '12px',
            }}
          >
            <span>
              {t('まもなく予定が開始されます:')} <strong>{meetingReminder.title}</strong>
            </span>
            <div style={{ display: 'flex', gap: '8px' }}>
              <button
                type="button"
                className="btn btn-primary"
                style={{ height: '28px', fontSize: '12px' }}
                onClick={async () => {
                  const title = meetingReminder.title;
                  setMeetingReminder(null);
                  if (!ensureRecordingAsrReady()) return;
                  const note = createEmptyNote(recordingSpaceId || 'personal');
                  note.title = title;
                  if (isTauriRuntime()) {
                    try {
                      const nextSnap = await apiSaveNote(note);
                      setSnapshot((prev) => mergePreservingBusyNotes(prev, nextSnap));
                    } catch (e) {
                      setBannerMessage(sanitizeUserErrorText(e), 'error');
                      return;
                    }
                  } else {
                    setSnapshot((prev) => ({ ...prev, notes: [note, ...prev.notes] }));
                  }
                  setActiveNoteId(note.id);
                  setView('editor');
                  setLiveManualNotes('');
                  await handleStartRecordingInNote(note);
                }}
              >
                {t('録音を開始')}
              </button>
              <button type="button" className="btn btn-ghost" onClick={() => setMeetingReminder(null)}>
                {t('閉じる')}
              </button>
            </div>
          </div>
        )}
        {banner && (
          <div
            role={banner.tone === 'error' ? 'alert' : 'status'}
            style={{
              padding: '12px 24px',
              backgroundColor: banner.tone === 'error' ? 'var(--danger-bg)' : 'var(--accent-tint)',
              color: banner.tone === 'error' ? 'var(--danger)' : undefined,
              borderBottom:
                banner.tone === 'error'
                  ? '1px solid var(--danger)'
                  : '1px solid var(--accent-border)',
              display: 'flex',
              justifyContent: 'space-between',
              alignItems: 'center',
              gap: '12px',
            }}
          >
            <span>{banner.message}</span>
            <button
              type="button"
              className="btn btn-ghost"
              onClick={() => setBanner(null)}
            >
              {t('閉じる')}
            </button>
          </div>
        )}

        {view === 'home' && (
          <HomeView
            settings={snapshot.settings}
            notes={snapshot.notes}
            folders={snapshot.folders}
            localDeviceId={localDeviceId}
            recordingNoteId={isRecordingActive ? recordingNoteId : null}
            onOpenNote={(id, query) => {
              flushPendingTitles(activeNoteIdRef.current ?? undefined);
              void flushPendingNote(activeNoteIdRef.current ?? undefined);
              setPendingSearchQuery(query || '');
              setActiveNoteId(id);
              setOpenNoteSeq((v) => v + 1);
              setView('editor');
            }}
            onDeleteNote={async (id) => {
              titleDirtyNoteIdsRef.current.delete(id);
              cancelPendingNoteSave(id);
              if (isTauriRuntime()) {
                setSnapshot(await apiDeleteNote(id));
              } else {
                setSnapshot((prev) => ({ ...prev, notes: prev.notes.filter((n) => n.id !== id) }));
              }
            }}
            onCreateManualNote={handleCreateManualNote}
            onUploadFile={handleUploadAndTranscribe}
            onSaveFolder={handleSaveFolder}
            onDeleteFolder={handleDeleteFolder}
            onSaveNote={async (note) => {
              const hasLocal = snapshotRef.current.notes.some((n) => n.id === note.id);
              if (hasLocal) {
                patchNote(note.id, {
                  action_items: note.action_items,
                  updated_at: new Date().toISOString(),
                });
              } else {
                queueNoteUpdate(note);
              }
              await flushPendingNote(note.id);
            }}
            onChatSpace={handleChatNotes}
            onGoSettings={() => setSettingsOpen(true)}
          />
        )}

        <React.Suspense fallback={null}>
        {view === 'chat' && (
          <ChatView
            notes={snapshot.notes}
            folders={snapshot.folders}
            chatHistory={snapshot.chat_history || []}
            settings={snapshot.settings}
            onChatAcrossNotes={handleChatNotes}
            onCancelChat={async () => {
              if (isTauriRuntime()) {
                await apiCancelChat();
              }
            }}
            onApplyChatActions={async (proposals) => {
              if (!isTauriRuntime()) return [];
              const res = await apiApplyChatActionProposals(proposals);
              setSnapshot(res.snapshot);
              return res.results;
            }}
            onClearHistory={async () => {
              if (isTauriRuntime()) {
                setSnapshot(await apiClearChatHistory());
              } else {
                setSnapshot((prev) => ({ ...prev, chat_history: [] }));
              }
            }}
            onDeleteHistoryItems={async (ids) => {
              if (isTauriRuntime()) {
                setSnapshot(await apiDeleteChatHistoryItems(ids));
              } else {
                setSnapshot((prev) => ({
                  ...prev,
                  chat_history: (prev.chat_history || []).filter((h) => !ids.includes(h.id)),
                }));
              }
            }}
            onOpenNote={(id, timestamp, excerpt) => {
              let ms: number | null = null;
              if (timestamp) {
                const parts = timestamp.split(':').map((p) => Number(p));
                if (parts.length === 2 && parts.every((n) => Number.isFinite(n))) {
                  ms = (parts[0] * 60 + parts[1]) * 1000;
                } else if (parts.length === 3 && parts.every((n) => Number.isFinite(n))) {
                  ms = (parts[0] * 3600 + parts[1] * 60 + parts[2]) * 1000;
                }
              }
              setPendingSeekMs(ms);
              setPendingSearchQuery(excerpt ? excerpt.slice(0, 24) : '');
              flushPendingTitles(activeNoteIdRef.current ?? undefined);
              void flushPendingNote(activeNoteIdRef.current ?? undefined);
              setActiveNoteId(id);
              setOpenNoteSeq((v) => v + 1);
              setView('editor');
            }}
            onGoSettings={() => setSettingsOpen(true)}
            historyDrawerOpen={mobile && chatHistoryDrawerOpen}
            onHistoryDrawerOpenChange={setChatHistoryDrawerOpen}
          />
        )}

        {view === 'upload' && (
          <UploadView
            settings={snapshot.settings}
            models={models}
            busy={transcribing}
            error={transcribeError}
            onUploadAndTranscribe={handleUploadAndTranscribe}
            onUploadUrlAndTranscribe={handleUploadUrlAndTranscribe}
            onGoSettings={() => setSettingsOpen(true)}
            folders={snapshot.folders}
            existingNotes={snapshot.notes}
            onImportNotes={handleImportNotes}
          />
        )}

        {view === 'dictionary' && (
          <DictionaryView
            dictionary={snapshot.dictionary}
            onSaveEntry={async (entry: DictionaryEntry) => {
              if (isTauriRuntime()) {
                const next = await apiSaveDictionaryEntry(entry);
                setSnapshot((prev) => mergePreservingBusyNotes(prev, next));
              } else {
                setSnapshot((prev) => ({ ...prev, dictionary: [...prev.dictionary, entry] }));
              }
            }}
            onDeleteEntry={async (id: string) => {
              if (isTauriRuntime()) {
                const next = await apiDeleteDictionaryEntry(id);
                setSnapshot((prev) => mergePreservingBusyNotes(prev, next));
              } else {
                setSnapshot((prev) => ({ ...prev, dictionary: prev.dictionary.filter((d) => d.id !== id) }));
              }
            }}
          />
        )}

        {view === 'integrations' && (
          <IntegrationsView
            settings={snapshot.settings}
            adapters={adapters}
            secretStatus={secretStatus}
            mcpPreview={mcpPreview}
            folders={snapshot.folders}
            onSaveSettings={async (next) => {
              if (isTauriRuntime()) {
                const saved = await apiSaveSettings(next);
                setSnapshot((prev) => mergePreservingBusyNotes(prev, saved));
                await refreshAll();
              } else {
                setSnapshot((prev) => ({ ...prev, settings: next }));
              }
            }}
            onSetSecret={async (key, val) => {
              await apiSetSecret(key, val);
              await refreshAll();
            }}
          />
        )}

        {view === 'recording' && (
          <RecordingView
            status={recStatus}
            settings={snapshot.settings}
            manualNotes={liveManualNotes}
            liveSegments={liveSegments}
            realtimeSupported={Boolean(
              models.find((m) => m.id === snapshot.settings.active_asr_model_id)?.supports_realtime
            )}
            onChangeManualNotes={(val) => {
              setLiveManualNotes(val);
              liveManualNotesRef.current = val;
              liveManualNotesDirtyRef.current = true;
              if (liveManualNotesTimerRef.current) clearTimeout(liveManualNotesTimerRef.current);
              liveManualNotesTimerRef.current = setTimeout(() => {
                flushLiveManualNotes();
              }, 600);
            }}
            onPause={async () => {
              if (isTauriRuntime()) setRecStatus(await apiPauseRecording());
            }}
            onResume={async () => {
              if (isTauriRuntime()) {
                const st = await apiResumeRecording();
                setRecStatus(st);
                maybeShowFallbackNotice(st);
              }
            }}
            onStopAndFinish={handleStopAndFinish}
            onCopyNotice={async (text) => {
              if (isTauriRuntime()) {
                await apiCopyAndPreparePaste(text);
              } else {
                await navigator.clipboard.writeText(text);
              }
            }}
          />
        )}

        {(view === 'editor' || view === 'notes') && !activeNote && (
          <div className="page-container" style={{ display: 'flex', flexDirection: 'column', alignItems: 'center', justifyContent: 'center', height: '100%', gap: '16px', textAlign: 'center' }}>
            <FileText size={32} strokeWidth={1.5} style={{ color: 'var(--text-muted)' }} />
            <div style={{ display: 'flex', flexDirection: 'column', gap: '4px' }}>
              <strong style={{ fontSize: '16px' }}>{t('ノートがありません')}</strong>
              <span className="text-muted" style={{ fontSize: '13px' }}>
                {t('新しいノートを作成するか、録音を開始してください。')}
              </span>
            </div>
            <div style={{ display: 'flex', gap: '8px' }}>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => handleCreateManualNote(recordingSpaceId)}
              >
                <Plus size={14} strokeWidth={1.5} />
                {t('新規ノートを作成')}
              </button>
              <button
                type="button"
                className="btn btn-secondary"
                disabled={!canStartRecording}
                title={recordingAsrBlockReason || undefined}
                onClick={() => void handleStartRecording()}
              >
                <Mic size={14} strokeWidth={1.5} />
                {t('録音を開始')}
              </button>
            </div>
          </div>
        )}

        {(view === 'editor' || view === 'notes') && activeNote && (
          <ErrorBoundary fallbackTitle={t('ノート画面の表示中にエラーが発生しました')}>
          <NoteEditorView
            note={activeNote}
            drawerOpen={noteDrawerOpen}
            onDrawerOpenChange={setNoteDrawerOpen}
            allNotes={snapshot.notes}
            folders={snapshot.folders}
            recordingNoteId={isRecordingActive ? recordingNoteId : null}
            localDeviceId={localDeviceId}
            settings={snapshot.settings}
            recordingAsrBlocked={Boolean(recordingAsrBlockReason)}
            recordingAsrBlockReason={recordingAsrBlockReason}
            recipes={snapshot.recipes}
            secretStatus={secretStatus}
            chatHistory={snapshot.chat_history || []}
            popupChatSessions={snapshot.popup_chat_sessions || []}
            onSavePopupChatSessions={async (sessions) => {
              if (isTauriRuntime()) {
                const seq = ++popupSaveSeqRef.current;
                const next = await apiSavePopupChatSessions(sessions);
                if (next && seq === popupSaveSeqRef.current) {
                  setSnapshot((prev) => mergePreservingBusyNotes(prev, next));
                }
              } else {
                setSnapshot((prev) => ({ ...prev, popup_chat_sessions: sessions }));
              }
            }}
            onCloudNoteLoaded={async () => {
              if (!isTauriRuntime()) return;
              const latest = await apiGetSnapshot();
              if (latest?.popup_chat_sessions) {
                setSnapshot((prev) => mergeSyncedSnapshot(prev, latest, getProtectedBusyIds()));
              }
            }}
            initialSearchQuery={pendingSearchQuery || undefined}
            openNoteSeq={openNoteSeq}
            pendingSeekMs={pendingSeekMs}
            transcribing={transcribing && (!recordingNoteId || activeNote.id === recordingNoteId)}
            transcribeProgress={transcribeProgress}
            transcribeError={transcribeError}
            externalSummarizing={Boolean(autoSummarizingByNote[activeNote.id])}
            externalSummaryError={summaryErrorByNote[activeNote.id] ?? null}
            onClearSummaryError={(noteId) =>
              setSummaryErrorByNote((prev) => ({ ...prev, [noteId]: null }))
            }
            recordingStatus={
              isRecordingActive && (!recordingNoteId || activeNote.id === recordingNoteId)
                ? recStatus
                : INITIAL_RECORDING_STATUS
            }
            liveSegments={
              isRecordingActive && (!recordingNoteId || activeNote.id === recordingNoteId)
                ? liveSegments
                : []
            }
            onStartRecording={handleStartRecordingInNote}
            onStopRecording={handleStopAndFinish}
            onRetranscribeNote={handleRetranscribeNote}
            onUpdateNote={handleUpdateNote}
            onPatchNote={patchNote}
            onFlushNote={(noteId) => flushPendingNote(noteId)}
            onTitleDirtyChange={handleTitleDirtyChange}
            registerTitleFlush={registerTitleFlush}
            onSelectNote={(id) => {
              flushPendingTitles(activeNoteIdRef.current ?? undefined);
              void flushPendingNote(activeNoteIdRef.current ?? undefined);
              setPendingSearchQuery('');
              setActiveNoteId(id);
            }}
            onCreateNoteInFolder={(folderId) => handleCreateManualNote(folderId)}
            onSaveFolder={handleSaveFolder}
            onDeleteFolder={handleDeleteFolder}
            onDeleteNote={async (id) => {
              titleDirtyNoteIdsRef.current.delete(id);
              cancelPendingNoteSave(id);
              if (isTauriRuntime()) {
                setSnapshot(await apiDeleteNote(id));
              } else {
                setSnapshot((prev) => ({ ...prev, notes: prev.notes.filter((n) => n.id !== id) }));
              }
            }}
            onCopyText={async (text) => {
              if (isTauriRuntime()) {
                await apiCopyAndPreparePaste(text);
              } else {
                await navigator.clipboard.writeText(text);
              }
            }}
            onCancelChat={async () => {
              if (isTauriRuntime()) {
                await apiCancelChat();
              }
            }}
            onApplyChatActions={async (proposals) => {
              if (!isTauriRuntime()) return [];
              const res = await apiApplyChatActionProposals(proposals);
              setSnapshot(res.snapshot);
              return res.results;
            }}
            onPastePrepare={async (text) => {
              if (isTauriRuntime()) {
                const hint = await apiCopyAndPreparePaste(text);
                setBannerMessage(hint);
              } else {
                await navigator.clipboard.writeText(text);
                setBannerMessage(t('クリップボードにコピーしました。貼り付け先で Ctrl+V / Cmd+V を押してください。'));
              }
            }}
            onSummarize={async (noteId, templateId) => {
              setSummaryErrorByNote((prev) => ({ ...prev, [noteId]: null }));
              try {
                const { active, noteId: recNoteId, segments } = liveChatContextRef.current;
                const activeLiveSegments =
                  active && (!recNoteId || recNoteId === noteId) && segments.length > 0
                    ? segments
                    : undefined;
                const updated = await apiSummarizeNote(noteId, templateId, activeLiveSegments);
                if (updated && updated.id) {
                  setSnapshot((prev) => ({
                    ...prev,
                    notes: prev.notes.map((n) => (n.id === updated.id ? updated : n)),
                  }));
                  setBanner((prev) => (prev?.tone === 'error' ? null : prev));
                }
              } catch (err) {
                throw new Error(sanitizeUserErrorText(err));
              }
            }}
            onUploadFile={handleUploadAndTranscribe}
            onDraftFollowup={async (noteId) => {
              const updated = await apiDraftFollowup(noteId);
              setSnapshot((prev) => ({
                ...prev,
                notes: prev.notes.map((n) => (n.id === updated.id ? updated : n)),
              }));
            }}
            onRunRecipe={apiRunRecipe}
            onSaveRecipe={async (recipe) => {
              if (isTauriRuntime()) {
                const next = await apiSaveRecipe(recipe);
                setSnapshot((prev) => mergePreservingBusyNotes(prev, next));
              } else {
                setSnapshot((prev) => ({ ...prev, recipes: [...prev.recipes, recipe] }));
              }
            }}
            onChatNote={handleChatNotes}
            onShareSlack={apiShareToSlack}
            onSendWebhook={apiSendWebhook}
            onAddDictionaryTerm={async (term) => {
              const entry: DictionaryEntry = {
                id: crypto.randomUUID(),
                term,
                reading: '',
                note: '',
                scope: 'personal',
              };
              if (isTauriRuntime()) {
                const next = await apiSaveDictionaryEntry(entry);
                setSnapshot((prev) => mergePreservingBusyNotes(prev, next));
              } else {
                setSnapshot((prev) => ({ ...prev, dictionary: [...prev.dictionary, entry] }));
              }
            }}
            onGoSettings={() => setSettingsOpen(true)}
            onGoHome={() => navigateToView('home')}
          />
          </ErrorBoundary>
        )}
        </React.Suspense>

          </div>
        </div>
      </main>
      {mobile && (
        <nav className="mobile-tabbar" aria-label={t('メインメニュー')}>
          <button
            type="button"
            className={`mobile-tab ${view === 'home' || view === 'recording' ? 'active' : ''}`}
            onClick={() => navigateToView('home')}
          >
            <Home size={20} strokeWidth={1.5} />
            <span>{t('ホーム')}</span>
          </button>
          <button
            type="button"
            className={`mobile-tab ${view === 'notes' || view === 'editor' ? 'active' : ''}`}
            onClick={() => navigateToView('notes')}
          >
            <FileText size={20} strokeWidth={1.5} />
            <span>{t('ノート')}</span>
          </button>
          <div className="mobile-record-anchor">
            <MobileRecordQuickPopover
              open={recordQuickOpen}
              onClose={() => setRecordQuickOpen(false)}
              settings={snapshot.settings}
              models={models}
              folders={snapshot.folders}
              recordingSpaceId={recordingSpaceId}
              sourceMode={effectiveSourceMode}
              systemAudioDisabled={systemAudioDisabled}
              onSelectModel={async (modelId, provider) => {
                const nextSettings = {
                  ...snapshot.settings,
                  active_asr_model_id: modelId,
                  active_asr_provider: provider,
                };
                if (isTauriRuntime()) {
                  const saved = await apiSaveSettings(nextSettings);
                  setSnapshot((prev) => mergePreservingBusyNotes(prev, saved));
                } else {
                  setSnapshot((prev) => ({ ...prev, settings: nextSettings }));
                }
              }}
              onSelectSpace={(folderId) => setRecordingSpaceId(folderId)}
              onSelectSource={(mode) => void handleSelectSourceMode(mode)}
              onOpenSettings={() => {
                setRecordQuickOpen(false);
                setSettingsOpen(true);
              }}
            />
            <button
              type="button"
              className={`mobile-record ${isRecordingActive ? 'recording' : ''}`}
              aria-label={isRecordingActive ? t('録音を停止') : t('録音を開始')}
              aria-haspopup="dialog"
              aria-expanded={recordQuickOpen}
              disabled={!isRecordingActive && !canStartRecording}
              title={!isRecordingActive && recordingAsrBlockReason ? recordingAsrBlockReason : t('長押しで録音オプション')}
              onPointerDown={() => {
                recordLongPressTriggeredRef.current = false;
                clearRecordLongPress();
                recordLongPressTimerRef.current = setTimeout(() => {
                  recordLongPressTriggeredRef.current = true;
                  setRecordQuickOpen(true);
                  setMoreSheetOpen(false);
                }, 480);
              }}
              onPointerUp={clearRecordLongPress}
              onPointerCancel={clearRecordLongPress}
              onPointerLeave={clearRecordLongPress}
              onClick={() => {
                if (recordLongPressTriggeredRef.current) {
                  recordLongPressTriggeredRef.current = false;
                  return;
                }
                setRecordQuickOpen(false);
                setMoreSheetOpen(false);
                if (isRecordingActive) {
                  void handleStopAndFinish();
                } else if (canStartRecording) {
                  void handleStartRecording();
                }
              }}
            >
              {isRecordingActive ? <Square size={20} strokeWidth={1.5} /> : <Mic size={20} strokeWidth={1.5} />}
            </button>
          </div>
          <button
            type="button"
            className={`mobile-tab ${view === 'chat' ? 'active' : ''}`}
            onClick={() => navigateToView('chat')}
          >
            <MessageSquare size={20} strokeWidth={1.5} />
            <span>{t('チャット')}</span>
          </button>
          <button
            type="button"
            className={`mobile-tab ${moreSheetOpen ? 'active' : ''}`}
            aria-expanded={moreSheetOpen}
            onClick={() => setMoreSheetOpen((o) => !o)}
          >
            <Menu size={20} strokeWidth={1.5} />
            <span>{t('その他')}</span>
          </button>
        </nav>
      )}
      {mobile && moreSheetOpen && (
        <div className="mobile-more-backdrop" onClick={() => setMoreSheetOpen(false)}>
          <div
            className="mobile-more-sheet"
            role="dialog"
            aria-label={t('その他のメニュー')}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="mobile-more-grid">
              {(
                [
                  { id: 'upload', label: t('アップロード'), icon: Upload },
                  { id: 'dictionary', label: t('辞書'), icon: BookOpen },
                  { id: 'integrations', label: t('連携'), icon: Link2 },
                ] as const
              ).map((item) => {
                const Icon = item.icon;
                return (
                  <button
                    key={item.id}
                    type="button"
                    className={`mobile-more-item ${view === item.id ? 'active' : ''}`}
                    onClick={() => {
                      navigateToView(item.id);
                      setMoreSheetOpen(false);
                    }}
                  >
                    <Icon size={20} strokeWidth={1.5} />
                    <span>{item.label}</span>
                  </button>
                );
              })}
              <button
                type="button"
                className="mobile-more-item"
                onClick={() => {
                  setSettingsOpen(true);
                  setMoreSheetOpen(false);
                }}
              >
                <Settings size={20} strokeWidth={1.5} />
                <span>{t('設定')}</span>
              </button>
            </div>
          </div>
        </div>
      )}
      {settingsModal}
      {commandSearchOpen && (
        <div
          className="settings-modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-label={t('クイック検索')}
          onClick={(e) => {
            if (e.target === e.currentTarget) setCommandSearchOpen(false);
          }}
        >
          <div className="cmd-search-panel">
            <div style={{ display: 'flex', alignItems: 'center', gap: '8px', padding: '12px 16px', borderBottom: '1px solid var(--border-subtle)' }}>
              <Search size={16} strokeWidth={1.5} style={{ color: 'var(--text-muted)' }} />
              <input
                type="text"
                className="input"
                style={{ border: 'none', height: '32px', padding: 0 }}
                placeholder={t('ノート名、本文、文字起こしを検索...')}
                value={commandQuery}
                onChange={(e) => setCommandQuery(e.target.value)}
                autoFocus
              />
              <button
                type="button"
                className="btn btn-ghost"
                style={{ height: '28px', padding: '0 8px', fontSize: '12px' }}
                onClick={() => setCommandSearchOpen(false)}
              >
                {t('閉じる')}
              </button>
            </div>
            <div style={{ overflowY: 'auto', padding: '8px', display: 'flex', flexDirection: 'column', gap: '4px', maxHeight: '360px' }}>
              {commandSearchResults.map(({ note: n, spaceName: sp, matches }) => {
                  return (
                    <button
                      key={n.id}
                      type="button"
                      className="flat-row"
                      style={{ borderBottom: 'none', padding: '8px 12px', alignItems: 'flex-start' }}
                      onClick={() => {
                        flushPendingTitles(activeNoteIdRef.current ?? undefined);
                        void flushPendingNote(activeNoteIdRef.current ?? undefined);
                        setPendingSearchQuery(commandQuery.trim());
                        setActiveNoteId(n.id);
                        setOpenNoteSeq((v) => v + 1);
                        setView('notes');
                        setCommandSearchOpen(false);
                      }}
                    >
                      <div style={{ display: 'flex', flexDirection: 'column', gap: '4px', minWidth: 0, flex: 1 }}>
                        <div style={{ display: 'flex', alignItems: 'center', gap: '8px', minWidth: 0 }}>
                          <FileText size={14} strokeWidth={1.5} style={{ flexShrink: 0 }} />
                          <span style={{ fontWeight: 500 }}>{n.title.trim() || t('無題のノート')}</span>
                        </div>
                        {matches.length > 0 && (
                          <div style={{ display: 'flex', flexDirection: 'column', gap: '4px', paddingLeft: '20px' }}>
                            {matches.map((m, idx) => (
                              <div
                                key={idx}
                                style={{
                                  display: 'flex',
                                  alignItems: 'baseline',
                                  gap: '8px',
                                  fontSize: '12px',
                                  color: 'var(--text-secondary)',
                                  lineHeight: '1.5',
                                }}
                              >
                                <span className="status-chip shrink-0">
                                  {m.source}
                                </span>
                                <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                                  {m.before}
                                  <mark className="search-highlight">
                                    {m.match}
                                  </mark>
                                  {m.after}
                                </span>
                              </div>
                            ))}
                          </div>
                        )}
                      </div>
                      <span className="status-chip" style={{ flexShrink: 0 }}>{sp}</span>
                    </button>
                  );
                })}
            </div>
          </div>
        </div>
      )}
      {shortcutsOpen && (
        <div
          className="modal-backdrop"
          style={{ alignItems: 'center', paddingTop: 0 }}
          onClick={() => setShortcutsOpen(false)}
        >
          <div
            className="command-palette"
            role="dialog"
            aria-label={t('キーボードショートカット一覧')}
            style={{ maxWidth: '480px', padding: '20px' }}
            onClick={(e) => e.stopPropagation()}
          >
            <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: '12px' }}>
              <strong style={{ fontSize: '15px' }}>{t('キーボードショートカット')}</strong>
              <button type="button" className="btn btn-ghost" onClick={() => setShortcutsOpen(false)}>
                {t('閉じる')}
              </button>
            </div>
            <div style={{ display: 'flex', flexDirection: 'column', fontSize: '13px', gap: '8px' }}>
              {[
                [t('グローバル録音 開始/停止'), snapshot.settings.record_shortcut || 'Ctrl+Shift+R'],
                [t('音声入力（Voice Typing）'), snapshot.settings.voice_typing_shortcut || 'Ctrl+Shift+V'],
                [t('ノート・会話の全体検索'), 'Ctrl / Cmd + K'],
                [t('再生 / 一時停止（文字起こし）'), 'Space'],
                [t('5秒戻る / 5秒進む'), '← / →'],
                [t('ノート内検索（次へ / 前へ）'), 'Enter / Shift + Enter'],
                [t('ショートカット一覧を表示'), t('? または Ctrl + /')],
              ].map(([label, key]) => (
                <div
                  key={label}
                  style={{
                    display: 'flex',
                    justifyContent: 'space-between',
                    alignItems: 'center',
                    padding: '8px 0',
                    borderBottom: '1px solid var(--border-subtle)',
                  }}
                >
                  <span>{label}</span>
                  <span className="status-chip mono-num">{key}</span>
                </div>
              ))}
            </div>
          </div>
        </div>
      )}
      <ConflictResolutionModal
        open={conflictModalOpen}
        conflicts={conflicts}
        loading={conflictsLoading}
        error={conflictsError}
        onClose={() => setConflictModalOpen(false)}
        onResolve={handleResolveConflict}
      />
      <ConfirmDialogHost />
    </div>
  );
};
