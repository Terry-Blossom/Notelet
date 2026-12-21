import React, { useCallback, useEffect, useRef, useState } from 'react';
import { MobileRecordQuickPopover } from '../components/MobileRecordQuickPopover';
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
  ChatAnswer,
  DictionaryEntry,
  IntegrationAdapterInfo,
  Note,
  SecretStatus,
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
  apiPurgeAllData,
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
  apiSummarizeNote,
  apiGetUpcomingCalendarEvents,
  apiSavePopupChatSessions,
  isTauriRuntime,
} from '../lib/tauri';
import { createEmptyNote, sanitizeUserErrorText } from '../lib/format';
import { isAndroidRuntime, useMobileLayout } from '../lib/platform';
import { setLocale, t } from '../i18n';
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
import { useSyncController } from '../hooks/useSyncController';
import { useRecordingLifecycle } from '../hooks/useRecordingLifecycle';
import { NoteTitleFlushOptions } from '../components/note-editor/NoteTitleInput';
import { CommandSearchModal } from './CommandSearchModal';
import { ShortcutsModal } from './ShortcutsModal';
import { RecordOptionsPopover } from './RecordOptionsPopover';
import { MobileMoreSheet } from './MobileMoreSheet';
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
  const [commandSearchOpen, setCommandSearchOpen] = useState(false);
  const [commandQuery, setCommandQuery] = useState('');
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

  const finalizingNoteIdsRef = React.useRef<Set<string>>(new Set());
  const [models, setModels] = useState<AsrModelInfo[]>([]);
  const [devices, setDevices] = useState<AudioDeviceInfo[]>([]);
  const [audioCaptureCaps, setAudioCaptureCaps] = useState<AudioCaptureCapabilities>(
    DEFAULT_AUDIO_CAPTURE_CAPABILITIES
  );
  const [adapters, setAdapters] = useState<IntegrationAdapterInfo[]>([]);
  const [secretStatus, setSecretStatus] = useState<SecretStatus | null>(null);
  const [mcpPreview, setMcpPreview] = useState('');
  const [recordOptionsOpen, setRecordOptionsOpen] = useState(false);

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
  const [activeNoteId, setActiveNoteId] = useState<string | null>(null);
  const activeNoteIdRef = useRef<string | null>(activeNoteId);
  activeNoteIdRef.current = activeNoteId;
  const [openNoteSeq, setOpenNoteSeq] = useState(0);
  const [pendingSearchQuery, setPendingSearchQuery] = useState<string>('');
  const recordingNoteIdRef = useRef<string | null>(null);
  const recordingBaseManualNotesRef = useRef<string>('');
  const liveManualNotesRef = useRef('');
  const liveManualNotesDirtyRef = useRef(false);
  const liveManualNotesTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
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
  const [globalDragOver, setGlobalDragOver] = useState(false);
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

  const {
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
    refreshConflicts,
    openConflictModal,
    handleResolveConflict,
    resumeSync,
  } = useSyncController({
    snapshotRef,
    setSnapshot,
    settingsRef,
    syncProvider: snapshot.settings.sync_provider,
    flushBeforeSync,
    getProtectedBusyIds,
    getProtectedBusyIdsRef,
    titleDirtyNoteIdsRef,
    liveManualNotesDirtyRef,
    hasPendingNoteWork,
    setBannerMessage,
  });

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
  }, [setConflicts]);

  const activeNote =
    snapshot.notes.find((n) => n.id === activeNoteId) || snapshot.notes[0] || null;

  const {
    recStatus,
    liveManualNotes,
    liveSegments,
    recordingNoteId,
    selectedDeviceId,
    setSelectedDeviceId,
    systemAudioDisabled,
    effectiveSourceMode,
    localDeviceId,
    transcribing,
    transcribingNoteId,
    transcribeProgress,
    transcribeError,
    recordingStartError,
    recordingAsrBlockReason,
    canStartRecording,
    handleSelectSourceMode,
    handleSelectMicDevice,
    handleStartRecording,
    handleStartRecordingInNote,
    handleStartRecordingWithTitle,
    handleStopAndFinish,
    handleRetranscribeNote,
    handleUploadAndTranscribe,
    handleUploadUrlAndTranscribe,
    handleChangeLiveManualNotes,
    pauseRecording,
    resumeRecording,
  } = useRecordingLifecycle({
    snapshot,
    snapshotRef,
    settingsRef,
    setSnapshot,
    models,
    activeNote,
    activeNoteId,
    activeNoteIdRef,
    setActiveNoteId,
    recordingSpaceId,
    audioCaptureCaps,
    android,
    setView,
    setSettingsOpen,
    setBannerMessage,
    mergePreservingBusyNotes,
    flushPendingTitles,
    flushPendingNote,
    flushLiveManualNotes,
    liveManualNotesRef,
    liveManualNotesDirtyRef,
    liveManualNotesTimerRef,
    recordingBaseManualNotesRef,
    recordingNoteIdRef,
    finalizingNoteIdsRef,
    runAutoSummarize,
    refreshAll,
  });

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
      if (cancelled) {
        f1();
        f2();
      } else {
        unlistenDl = f1;
        unlistenUpd = f2;
      }
    });
    return () => {
      cancelled = true;
      unlistenDl?.();
      unlistenUpd?.();
    };
  }, [refreshAll]);

  const uiLanguage = snapshot.settings.ui_language === 'en' ? 'en' : 'ja';
  setLocale(uiLanguage);
  useEffect(() => {
    if (typeof document !== 'undefined') {
      document.documentElement.lang = uiLanguage;
    }
  }, [uiLanguage]);

  const clearRecordLongPress = () => {
    if (recordLongPressTimerRef.current) {
      clearTimeout(recordLongPressTimerRef.current);
      recordLongPressTimerRef.current = null;
    }
  };

  const createManualNoteInFlightRef = useRef(false);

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
  }, [flushLiveManualNotes, flushPendingNote, flushPendingTitles, resumeSync]);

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
            <RecordOptionsPopover
              effectiveSourceMode={effectiveSourceMode}
              systemAudioDisabled={systemAudioDisabled}
              selectedDeviceId={selectedDeviceId}
              devices={devices}
              folders={snapshot.folders}
              recordingSpaceId={recordingSpaceId}
              onSelectSourceMode={handleSelectSourceMode}
              onSelectMicDevice={handleSelectMicDevice}
              onSelectSystemDevice={setSelectedDeviceId}
              onSelectSpace={setRecordingSpaceId}
            />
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
                onClick={() => {
                  const title = meetingReminder.title;
                  setMeetingReminder(null);
                  void handleStartRecordingWithTitle(title);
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
            onChangeManualNotes={handleChangeLiveManualNotes}
            onPause={pauseRecording}
            onResume={resumeRecording}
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
            transcribing={
              transcribing && Boolean(transcribingNoteId) && activeNote.id === transcribingNoteId
            }
            transcribeProgress={
              transcribeProgress?.note_id === activeNote.id ? transcribeProgress : null
            }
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
      <MobileMoreSheet
        open={mobile && moreSheetOpen}
        view={view}
        onNavigate={navigateToView}
        onOpenSettings={() => setSettingsOpen(true)}
        onClose={() => setMoreSheetOpen(false)}
      />
      {settingsModal}
      <CommandSearchModal
        open={commandSearchOpen}
        query={commandQuery}
        notes={snapshot.notes}
        folders={snapshot.folders}
        onQueryChange={setCommandQuery}
        onSelectNote={(noteId, query) => {
          flushPendingTitles(activeNoteIdRef.current ?? undefined);
          void flushPendingNote(activeNoteIdRef.current ?? undefined);
          setPendingSearchQuery(query);
          setActiveNoteId(noteId);
          setOpenNoteSeq((v) => v + 1);
          setView('notes');
          setCommandSearchOpen(false);
        }}
        onClose={() => setCommandSearchOpen(false)}
      />
      <ShortcutsModal
        open={shortcutsOpen}
        recordShortcut={snapshot.settings.record_shortcut}
        voiceTypingShortcut={snapshot.settings.voice_typing_shortcut}
        onClose={() => setShortcutsOpen(false)}
      />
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
