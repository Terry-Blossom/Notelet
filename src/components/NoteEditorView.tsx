import React, { useCallback, useDeferredValue, useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  AudioLines,
  Calendar,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ClipboardPaste,
  Copy,
  Download,
  FileText,
  Folder as FolderIcon,
  GitMerge,
  Link2,
  List,
  Loader2,
  Menu,
  Mic,
  Pencil,
  Plus,
  Search,
  Send,
  Sparkles,
  Square,
  Trash2,
  Upload,
  X,
} from 'lucide-react';
import {
  AppSettings,
  ChatActionProposal,
  ChatActionResult,
  ChatAnswer,
  ChatCitation,
  ChatHistoryItem,
  DEFAULT_SUMMARY_PRESETS,
  Folder,
  Note,
  PopupChatSession,
  Recipe,
  RecordingStatus,
  SecretStatus,
  TranscriptSegment,
} from '../types';
import {
  findNoteSearchMatches,
  formatDateTime,
  formatNoteForCopy,
  formatNoteTimer,
  sanitizeUserErrorText,
} from '../lib/format';
import { sanitizeMemoHtml } from '../lib/sanitizeHtml';
import { exportTextFile, formatExportSavedMessage } from '../lib/exportFile';
import { BACK_LAYER, useBackNavigation } from '../lib/backNavigation';
import { useMobileLayout } from '../lib/platform';
import { t } from '../i18n';
import { useTauriEvent } from '../lib/tauriEvents';
import { NoteChatPopup } from './note-editor/NoteChatPopup';
import { NoteMemoPanel } from './note-editor/NoteMemoPanel';
import { resolveOtherDeviceRecording } from '../lib/remoteRecording';
import { formatSourceFallbackMessage } from '../lib/audioSourceFallback';
import { CloudContentStatus, NoteSummaryPanel } from './note-editor/NoteSummaryPanel';
import { NoteTranscriptPanel } from './note-editor/NoteTranscriptPanel';
import { NoteTitleInput, NoteTitleEditState, NoteTitleFlushOptions } from './note-editor/NoteTitleInput';
import { SyncBadge } from './SyncBadge';
import { confirmActionDialog, confirmDeleteDialog } from './ConfirmDialog';
import {
  apiCreateIssueFromAction,
  apiFetchCloudNoteContent,
  isTauriRuntime,
} from '../lib/tauri';

const CHAT_SESSIONS_KEY = 'notelet_chat_sessions_v1';

function loadChatSessions(): PopupChatSession[] {
  try {
    const raw = localStorage.getItem(CHAT_SESSIONS_KEY);
    return raw ? (JSON.parse(raw) as PopupChatSession[]) : [];
  } catch {
    return [];
  }
}

export type NotePhase = 'idle' | 'recording' | 'processing' | 'completed';

interface NoteEditorViewProps {
  note: Note;
  allNotes?: Note[];
  folders?: Folder[];
  chatHistory?: ChatHistoryItem[];
  popupChatSessions?: PopupChatSession[];
  onSavePopupChatSessions?: (sessions: PopupChatSession[]) => Promise<void> | void;
  onCloudNoteLoaded?: (note: Note) => Promise<void> | void;
  initialSearchQuery?: string | null;
  openNoteSeq?: number;
  pendingSeekMs?: number | null;
  recordingNoteId?: string | null;
  localDeviceId?: string | null;
  settings: AppSettings;
  recipes: Recipe[];
  secretStatus?: SecretStatus | null;
  transcribing: boolean;
  transcribeProgress?: { note_id: string; progress: number; label: string } | null;
  transcribeError: string | null;
  externalSummarizing?: boolean;
  externalSummaryError?: string | null;
  onClearSummaryError?: (noteId: string) => void;
  recordingStatus?: RecordingStatus;
  liveSegments?: TranscriptSegment[];
  onStartRecording?: () => Promise<void> | void;
  onStopRecording?: () => Promise<void> | void;
  onRetranscribeNote?: (noteId: string) => Promise<void> | void;
  onUpdateNote: (note: Note) => void;
  onPatchNote?: (noteId: string, patch: Partial<Note>) => void;
  onFlushNote?: (noteId?: string) => Promise<boolean | void> | boolean | void;
  onTitleDirtyChange?: (noteId: string, dirty: boolean) => void;
  registerTitleFlush?: (
    noteId: string,
    flush: ((options?: NoteTitleFlushOptions) => Promise<void> | void) | null
  ) => void;
  onSelectNote?: (noteId: string) => void;
  onCreateNoteInFolder?: (folderId: string) => void;
  onSaveFolder?: (folder: Folder) => Promise<void>;
  onDeleteFolder?: (folderId: string) => Promise<void>;
  onDeleteNote?: (noteId: string) => Promise<void>;
  onCopyText: (text: string, label: string) => Promise<void>;
  onPastePrepare: (text: string) => Promise<void>;
  onSummarize: (noteId: string, templateId?: string) => Promise<void>;
  onDraftFollowup: (noteId: string) => Promise<void>;
  onRunRecipe: (noteId: string, prompt: string) => Promise<string>;
  onSaveRecipe: (recipe: Recipe) => Promise<void>;
  onChatNote: (noteIds: string[], question: string, spaceId?: string | null) => Promise<ChatAnswer>;
  onCancelChat?: () => Promise<void>;
  onApplyChatActions?: (proposals: ChatActionProposal[]) => Promise<ChatActionResult[]>;
  onShareSlack: (noteId: string) => Promise<void>;
  onSendWebhook: (noteId: string) => Promise<void>;
  onAddDictionaryTerm: (term: string) => Promise<void>;
  onUploadFile?: (file: File) => Promise<void>;
  onGoSettings: () => void;
  onGoHome?: () => void;
  drawerOpen?: boolean;
  onDrawerOpenChange?: (open: boolean) => void;
  recordingAsrBlocked?: boolean;
  recordingAsrBlockReason?: string | null;
}

export const NoteEditorView: React.FC<NoteEditorViewProps> = ({
  note,
  allNotes,
  folders = [{ id: 'personal', name: t('一般'), is_shared: false, permission: 'owner' }],
  chatHistory = [],
  popupChatSessions,
  onSavePopupChatSessions,
  onCloudNoteLoaded,
  initialSearchQuery = null,
  openNoteSeq = 0,
  pendingSeekMs = null,
  recordingNoteId = null,
  localDeviceId = null,
  settings,
  transcribing,
  transcribeProgress = null,
  transcribeError,
  externalSummarizing = false,
  externalSummaryError = null,
  onClearSummaryError,
  recordingStatus,
  liveSegments: externalLiveSegments = [],
  onStartRecording,
  onStopRecording,
  onRetranscribeNote,
  onUpdateNote,
  onPatchNote,
  onFlushNote,
  onTitleDirtyChange,
  registerTitleFlush,
  onSelectNote,
  onCreateNoteInFolder,
  onSaveFolder,
  onDeleteFolder,
  onDeleteNote,
  onCopyText,
  onPastePrepare,
  onSummarize,
  onChatNote,
  onCancelChat,
  onApplyChatActions,
  onShareSlack,
  onSendWebhook,
  onAddDictionaryTerm,
  onGoSettings,
  drawerOpen: controlledDrawerOpen,
  onDrawerOpenChange,
  recordingAsrBlocked = false,
  recordingAsrBlockReason = null,
}) => {
  // Sidebar & responsive drawer
  const mobileLayout = useMobileLayout();
  const chatReqSeqRef = useRef(0);
  const [drawerOpenState, setDrawerOpenState] = useState(false);
  const drawerOpen = controlledDrawerOpen ?? drawerOpenState;
  const setDrawerOpen = useCallback(
    (open: boolean) => {
      setDrawerOpenState(open);
      onDrawerOpenChange?.(open);
    },
    [onDrawerOpenChange]
  );
  const [newSpaceName, setNewSpaceName] = useState('');
  const [dropdownNewSpaceName, setDropdownNewSpaceName] = useState('');
  const [chatScope, setChatScope] = useState<'note' | 'space' | 'all'>('note');
  const [inNoteSearchOpen, setInNoteSearchOpen] = useState(Boolean(initialSearchQuery));
  const [inNoteSearchQuery, setInNoteSearchQuery] = useState(initialSearchQuery ?? '');
  const deferredInNoteSearchQuery = useDeferredValue(inNoteSearchQuery);
  const chatMessagesScrollRef = useRef<HTMLDivElement | null>(null);
  const [viewingFolderId, setViewingFolderId] = useState<string | null>(null);
  const [expandedFolders, setExpandedFolders] = useState<Record<string, boolean>>({});
  const [editingSpaceName, setEditingSpaceName] = useState(false);
  const [spaceNameDraft, setSpaceNameDraft] = useState('');
  const [spaceChatQuestion, setSpaceChatQuestion] = useState('');
  const [spaceChatBusy, setSpaceChatBusy] = useState(false);
  const [spaceChatError, setSpaceChatError] = useState<string | null>(null);
  const [spaceSearchQuery, setSpaceSearchQuery] = useState('');
  const deferredSpaceSearchQuery = useDeferredValue(spaceSearchQuery);
  const [spaceSortOrder, setSpaceSortOrder] = useState<'newest' | 'oldest' | 'title'>('newest');
  const [spaceSelectMode, setSpaceSelectMode] = useState(false);
  const [selectedNoteIds, setSelectedNoteIds] = useState<string[]>([]);
  const [bulkMoveTargetId, setBulkMoveTargetId] = useState('');
  const [mergeOpen, setMergeOpen] = useState(false);
  const [mergeTargetId, setMergeTargetId] = useState('');
  const [noteContextMenu, setNoteContextMenu] = useState<{ noteId: string; x: number; y: number } | null>(null);
  const [exportMenuOpen, setExportMenuOpen] = useState(false);

  useEffect(() => {
    if (!noteContextMenu) return;
    const close = () => setNoteContextMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setNoteContextMenu(null);
    };
    window.addEventListener('click', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('click', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [noteContextMenu]);

  useEffect(() => {
    setSpaceSelectMode(false);
    setSelectedNoteIds([]);
    setSpaceSearchQuery('');
    setMergeOpen(false);
  }, [viewingFolderId]);

  const notesList = useMemo(
    () => (allNotes && allNotes.length > 0 ? allNotes : [note]),
    [allNotes, note]
  );

  const latestNoteRef = useRef(note);
  latestNoteRef.current = note;
  const allNotesRef = useRef(notesList);
  allNotesRef.current = notesList;
  const onCloudNoteLoadedRef = useRef(onCloudNoteLoaded);
  onCloudNoteLoadedRef.current = onCloudNoteLoaded;

  const patchNote = useCallback(
    (noteId: string, patch: Partial<Note>) => {
      if (onPatchNote) {
        onPatchNote(noteId, patch);
        return;
      }
      const base =
        latestNoteRef.current.id === noteId
          ? latestNoteRef.current
          : allNotesRef.current.find((n) => n.id === noteId);
      if (!base) return;
      onUpdateNote({
        ...base,
        ...patch,
        id: base.id,
        updated_at: patch.updated_at ?? new Date().toISOString(),
      });
    },
    [onPatchNote, onUpdateNote]
  );
  const patchNoteRef = useRef(patchNote);
  patchNoteRef.current = patchNote;

  const handleTitleUpdate = useCallback(
    (updated: Note) => {
      patchNote(updated.id, {
        title: updated.title,
        updated_at: updated.updated_at,
      });
    },
    [patchNote]
  );

  const titleEditStateRef = useRef<NoteTitleEditState>({
    noteId: note.id,
    dirty: false,
    focused: false,
    draft: note.title,
  });

  useEffect(() => {
    setViewingFolderId(null);
    setExportMenuOpen(false);
  }, [note.id, openNoteSeq]);

  // Tabs: 3 stages (文字起こし / 要約 / メモ)
  const [activeTab, setActiveTab] = useState<'transcript' | 'summary' | 'memo'>('transcript');
  const [hasUnreadTranscript, setHasUnreadTranscript] = useState(false);
  const transcriptTabRef = useRef<HTMLButtonElement>(null);
  const summaryTabRef = useRef<HTMLButtonElement>(null);
  const memoTabRef = useRef<HTMLButtonElement>(null);
  const memoEditorRef = useRef<HTMLDivElement>(null);

  // Popovers & dialogs
  const [folderMenuOpen, setFolderMenuOpen] = useState(false);
  const [mobileToolsOpen, setMobileToolsOpen] = useState(false);
  const [shareOpen, setShareOpen] = useState(false);
  const folderMenuWrapRef = useRef<HTMLDivElement>(null);
  const shareWrapRef = useRef<HTMLDivElement>(null);
  const exportWrapRef = useRef<HTMLDivElement>(null);
  const [toast, setToast] = useState<string | null>(null);
  // Recording / processing / playback state
  const [localRecording, setLocalRecording] = useState(false);
  const [localProcessing, setLocalProcessing] = useState(false);
  const [localElapsedMs, setLocalElapsedMs] = useState(0);
  const [localRms, setLocalRms] = useState(0);
  const [localFallbackSegments, setLocalFallbackSegments] = useState<TranscriptSegment[]>([]);
  const [searchMatchIdx, setSearchMatchIdx] = useState(0);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [compareRevisionId, setCompareRevisionId] = useState<string | null>(null);
  const summaryPresets = useMemo(
    () =>
      settings.summary_presets && settings.summary_presets.length > 0
        ? settings.summary_presets
        : DEFAULT_SUMMARY_PRESETS,
    [settings.summary_presets]
  );
  const [selectedTemplateId, setSelectedTemplateId] = useState<string>(
    settings.active_template_id || summaryPresets[0]?.id || 'standard'
  );
  useEffect(() => {
    if (!summaryPresets.some((p) => p.id === selectedTemplateId)) {
      setSelectedTemplateId(summaryPresets[0]?.id || 'standard');
    }
  }, [summaryPresets, selectedTemplateId]);
  const anyPopoverOpen = shareOpen || folderMenuOpen || exportMenuOpen;
  const closeAllPopovers = () => {
    setShareOpen(false);
    setFolderMenuOpen(false);
    setExportMenuOpen(false);
  };

  useEffect(() => {
    if (!anyPopoverOpen) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        closeAllPopovers();
      }
    };
    const onOutsidePointer = (e: MouseEvent | TouchEvent) => {
      const target = e.target as Node | null;
      if (!target) return;
      if (
        folderMenuWrapRef.current?.contains(target) ||
        shareWrapRef.current?.contains(target) ||
        exportWrapRef.current?.contains(target)
      ) {
        return;
      }
      closeAllPopovers();
    };
    window.addEventListener('keydown', onKeyDown);
    document.addEventListener('mousedown', onOutsidePointer);
    document.addEventListener('touchstart', onOutsidePointer, { passive: true });
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      document.removeEventListener('mousedown', onOutsidePointer);
      document.removeEventListener('touchstart', onOutsidePointer);
    };
  }, [anyPopoverOpen]);

  // ノートを切り替えたらモバイルの詳細メニューは閉じる。
  useEffect(() => {
    setMobileToolsOpen(false);
  }, [note.id]);

  // モバイルの詳細メニューは、ポップオーバーが開いていないときだけ Escape で閉じる。
  useEffect(() => {
    if (!mobileToolsOpen || anyPopoverOpen) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setMobileToolsOpen(false);
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [mobileToolsOpen, anyPopoverOpen]);
  const [streamingChatText, setStreamingChatText] = useState<string>('');
  const [viewerNote, setViewerNote] = useState<Note | null>(null);
  const viewerNoteRef = useRef<Note | null>(null);
  viewerNoteRef.current = viewerNote;
  const cloudLoadReqSeqRef = useRef(0);
  const prevHydratedNoteIdRef = useRef<string | null>(null);
  const lastCloudPatchedAtRef = useRef<{ noteId: string; updatedAt: string } | null>(null);
  const [viewerLoading, setViewerLoading] = useState<boolean>(false);
  const [viewerError, setViewerError] = useState<string | null>(null);
  const dateInputRef = useRef<HTMLInputElement>(null);
  const inNoteSearchInputRef = useRef<HTMLInputElement>(null);

  const loadCloudNoteContent = useCallback(async (targetNoteId: string) => {
    const current = latestNoteRef.current;
    if (!isTauriRuntime() || current.id !== targetNoteId || current.storage_mode !== 'cloud_only') {
      return;
    }
    const reqSeq = ++cloudLoadReqSeqRef.current;
    setViewerLoading(true);
    setViewerError(null);
    try {
      const fetched = await apiFetchCloudNoteContent(targetNoteId);
      if (cloudLoadReqSeqRef.current !== reqSeq || latestNoteRef.current.id !== targetNoteId) {
        return;
      }
      const latestLocal = latestNoteRef.current;
      const localUpdatedMs = Date.parse(latestLocal.updated_at || '');
      const fetchedUpdatedMs = Date.parse(fetched.updated_at || '');
      const localIsNewer =
        Number.isFinite(localUpdatedMs) &&
        Number.isFinite(fetchedUpdatedMs) &&
        localUpdatedMs > fetchedUpdatedMs;
      const titleState = titleEditStateRef.current;
      const titleDirtyOrFocused =
        (titleState.noteId === undefined || titleState.noteId === targetNoteId) &&
        (titleState.dirty || titleState.focused);
      const localIsPending = latestLocal.sync?.status === 'pending';
      const protectLocalTitle = localIsPending || localIsNewer || titleDirtyOrFocused;
      const canApplyFetchedTitle =
        Boolean(fetched.title) &&
        !protectLocalTitle &&
        fetched.title !== titleState.draft &&
        fetched.title !== latestLocal.title;

      const nextViewer = protectLocalTitle ? { ...fetched, title: latestLocal.title } : fetched;
      viewerNoteRef.current = nextViewer;
      setViewerNote(nextViewer);
      if (canApplyFetchedTitle) {
        const patchedAt = new Date().toISOString();
        lastCloudPatchedAtRef.current = { noteId: targetNoteId, updatedAt: patchedAt };
        patchNoteRef.current(targetNoteId, { title: fetched.title, updated_at: patchedAt });
      }
      const loadedCb = onCloudNoteLoadedRef.current;
      if (loadedCb && cloudLoadReqSeqRef.current === reqSeq && latestNoteRef.current.id === targetNoteId) {
        await loadedCb(fetched);
      }
    } catch (err) {
      if (cloudLoadReqSeqRef.current !== reqSeq || latestNoteRef.current.id !== targetNoteId) {
        return;
      }
      setViewerError(sanitizeUserErrorText(err));
    } finally {
      if (cloudLoadReqSeqRef.current === reqSeq && latestNoteRef.current.id === targetNoteId) {
        setViewerLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    const switchedNote = prevHydratedNoteIdRef.current !== note.id;
    prevHydratedNoteIdRef.current = note.id;
    if (switchedNote) {
      viewerNoteRef.current = null;
      setViewerNote(null);
      setViewerError(null);
      setViewerLoading(false);
    } else if (note.storage_mode !== 'cloud_only') {
      setViewerError(null);
      setViewerLoading(false);
    }
    if (note.storage_mode === 'cloud_only' && isTauriRuntime()) {
      const patched = lastCloudPatchedAtRef.current;
      const isOwnTitlePatch =
        !switchedNote &&
        patched?.noteId === note.id &&
        patched.updatedAt === note.updated_at &&
        viewerNoteRef.current?.id === note.id;
      if (!isOwnTitlePatch) {
        void loadCloudNoteContent(note.id);
      }
    }
    return () => {
      cloudLoadReqSeqRef.current += 1;
    };
  }, [note.id, note.storage_mode, note.updated_at, loadCloudNoteContent]);

  useEffect(() => {
    if (initialSearchQuery && initialSearchQuery.trim()) {
      setInNoteSearchOpen(true);
      setInNoteSearchQuery(initialSearchQuery.trim());
    }
  }, [initialSearchQuery, note.id, openNoteSeq]);

  useEffect(() => {
    if (pendingSeekMs !== null && pendingSeekMs !== undefined) {
      setActiveTab('transcript');
    }
  }, [pendingSeekMs, note.id]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        setInNoteSearchOpen(true);
        setTimeout(() => inNoteSearchInputRef.current?.focus(), 0);
      } else if (e.key === 'Escape' && inNoteSearchOpen) {
        setInNoteSearchOpen(false);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [inNoteSearchOpen]);

  useTauriEvent<string>('chat-stream-chunk', (payload) => {
    if (typeof payload === 'string') {
      setStreamingChatText(payload);
    }
  });

  // Persistent popup chat sessions (synced with AppDataSnapshot + one-time localStorage migration)
  const [chatSessions, setChatSessions] = useState<PopupChatSession[]>(() =>
    popupChatSessions && popupChatSessions.length > 0 ? popupChatSessions : loadChatSessions()
  );
  const chatSessionsRef = useRef(chatSessions);
  chatSessionsRef.current = chatSessions;
  const migratedPopupRef = useRef(false);
  useEffect(() => {
    if (popupChatSessions && popupChatSessions.length > 0) {
      setChatSessions((prev) => {
        if (prev.length === 0) return popupChatSessions;
        const byId = new Map<string, PopupChatSession>();
        for (const s of popupChatSessions) {
          byId.set(s.id, s);
        }
        for (const s of prev) {
          const inc = byId.get(s.id);
          if (
            !inc ||
            s.messages.length > inc.messages.length ||
            (s.messages.length === inc.messages.length && s.updatedAt > inc.updatedAt)
          ) {
            byId.set(s.id, s);
          }
        }
        return Array.from(byId.values()).sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
      });
      migratedPopupRef.current = true;
      try {
        localStorage.removeItem(CHAT_SESSIONS_KEY);
      } catch {
        // ignore storage errors
      }
    } else if (!migratedPopupRef.current && popupChatSessions && popupChatSessions.length === 0) {
      const legacy = loadChatSessions();
      if (legacy.length > 0 && onSavePopupChatSessions) {
        migratedPopupRef.current = true;
        try {
          void Promise.resolve(onSavePopupChatSessions(legacy.slice(0, 100))).then(() => {
            localStorage.removeItem(CHAT_SESSIONS_KEY);
          }).catch(() => {
            migratedPopupRef.current = false;
          });
        } catch {
          migratedPopupRef.current = false;
        }
      } else if (legacy.length === 0) {
        migratedPopupRef.current = true;
        try {
          localStorage.removeItem(CHAT_SESSIONS_KEY);
        } catch {
          // ignore storage errors
        }
      }
    }
  }, [popupChatSessions, onSavePopupChatSessions]);
  const [lastSessionByScope, setLastSessionByScope] = useState<Record<string, string>>({});
  const [chatPopupOpen, setChatPopupOpen] = useState<boolean>(false);

  useBackNavigation(
    inNoteSearchOpen,
    'note-in-search',
    () => setInNoteSearchOpen(false),
    BACK_LAYER.PANEL
  );
  useBackNavigation(
    historyOpen,
    'note-history',
    () => setHistoryOpen(false),
    BACK_LAYER.PANEL
  );
  useBackNavigation(
    chatPopupOpen,
    'note-chat-popup',
    () => setChatPopupOpen(false),
    BACK_LAYER.PANEL
  );
  useBackNavigation(
    drawerOpen,
    'note-drawer',
    () => setDrawerOpen(false),
    BACK_LAYER.DRAWER
  );
  useBackNavigation(
    shareOpen,
    'note-share-menu',
    () => setShareOpen(false),
    BACK_LAYER.DRAWER
  );
  useBackNavigation(
    exportMenuOpen,
    'note-export-menu',
    () => setExportMenuOpen(false),
    BACK_LAYER.DRAWER
  );
  const [chatHistoryOpen, setChatHistoryOpen] = useState(false);
  const composerUnifiedRef = useRef<HTMLDivElement | null>(null);

  const currentScopeKey = viewingFolderId ? `space:${viewingFolderId}` : `note:${note.id}`;

  const persistPopupSessions = (next: PopupChatSession[]) => {
    if (onSavePopupChatSessions) {
      void onSavePopupChatSessions(next.slice(0, 100));
    }
  };

  // バックエンド永続化済み popup_chat_sessions から scope ごとの最新セッションを導出する（localStorage は使わない）
  useEffect(() => {
    setLastSessionByScope((prev) => {
      const selected = prev[currentScopeKey];
      if (selected) {
        const exists = chatSessions.some((s) => s.id === selected && s.scopeKey === currentScopeKey);
        if (exists) return prev;
      }
      const latest = chatSessions
        .filter((s) => s.scopeKey === currentScopeKey)
        .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt))[0];
      if (!latest) {
        if (!(currentScopeKey in prev)) return prev;
        const next = { ...prev };
        delete next[currentScopeKey];
        return next;
      }
      if (prev[currentScopeKey] === latest.id) return prev;
      return { ...prev, [currentScopeKey]: latest.id };
    });
  }, [chatSessions, currentScopeKey]);

  // Close popup when switching notes/spaces (tapping the textbox reopens the last session)
  useEffect(() => {
    setChatHistoryOpen(false);
    setChatPopupOpen(false);
  }, [currentScopeKey]);

  // Close popup when clicking outside the unified popup + composer container
  useEffect(() => {
    if (!chatPopupOpen) return;
    const onDown = (e: MouseEvent) => {
      if (composerUnifiedRef.current && !composerUnifiedRef.current.contains(e.target as Node)) {
        setChatPopupOpen(false);
        setChatHistoryOpen(false);
      }
    };
    document.addEventListener('mousedown', onDown);
    return () => document.removeEventListener('mousedown', onDown);
  }, [chatPopupOpen]);

  // Sync rich memo HTML when note or activeTab switches
  useEffect(() => {
    if (activeTab === 'memo' && memoEditorRef.current) {
      const sourceMemo =
        note.storage_mode === 'cloud_only' && viewerNote && viewerNote.id === note.id
          ? viewerNote.manual_notes
          : note.manual_notes;
      const targetHtml = sanitizeMemoHtml(sourceMemo || '');
      if (
        document.activeElement !== memoEditorRef.current &&
        memoEditorRef.current.innerHTML !== targetHtml
      ) {
        memoEditorRef.current.innerHTML = targetHtml;
      }
    }
  }, [note.id, activeTab, note.manual_notes, note.storage_mode, viewerNote]);

  const saveMemoHtml = (html: string) => {
    const clean = sanitizeMemoHtml(html);
    const current = latestNoteRef.current;
    const hydrated =
      current.storage_mode === 'cloud_only' &&
      viewerNoteRef.current &&
      viewerNoteRef.current.id === current.id
        ? viewerNoteRef.current
        : null;
    if (current.storage_mode === 'cloud_only' && !hydrated) {
      notify(t('クラウドから本文を読み込み中のため、メモの保存を保留しました'));
      return;
    }
    const baseManual = hydrated ? hydrated.manual_notes : current.manual_notes;
    if (clean === baseManual && clean === current.manual_notes) return;
    const nowIso = new Date().toISOString();
    if (current.storage_mode === 'cloud_only' && hydrated) {
      const nextViewer: Note = { ...hydrated, manual_notes: clean, updated_at: nowIso };
      viewerNoteRef.current = nextViewer;
      setViewerNote(nextViewer);
      const preservedCloudPatch: Partial<Note> = {
        segments: hydrated.segments,
        summary: hydrated.summary,
        decisions: hydrated.decisions,
        action_items: hydrated.action_items,
        follow_up_draft: hydrated.follow_up_draft,
        summary_history: hydrated.summary_history,
        manual_notes: clean,
        updated_at: nowIso,
      };
      patchNote(current.id, preservedCloudPatch);
      return;
    }
    patchNote(current.id, {
      manual_notes: clean,
      updated_at: nowIso,
    });
  };

  const applyMemoCommand = (command: string, value?: string) => {
    document.execCommand(command, false, value);
    if (memoEditorRef.current) {
      saveMemoHtml(memoEditorRef.current.innerHTML);
    }
  };

  // Per-note AI / Q&A state so summarizing Note A never blocks Note B
  const [summarizingByNote, setSummarizingByNote] = useState<Record<string, boolean>>({});
  const [askingByNote, setAskingByNote] = useState<Record<string, boolean>>({});
  const [aiErrorByNote, setAiErrorByNote] = useState<Record<string, string | null>>({});
  const [chatErrorByNote, setChatErrorByNote] = useState<Record<string, string | null>>({});
  const [dismissedSuggestByNote, setDismissedSuggestByNote] = useState<Record<string, boolean>>({});
  const [question, setQuestion] = useState('');

  const isSummarizingThisNote = Boolean(summarizingByNote[note.id]) || Boolean(externalSummarizing);
  const isAskingThisNote = Boolean(askingByNote[note.id]);
  const aiError = aiErrorByNote[note.id] ?? externalSummaryError ?? null;
  const noteChatError = chatErrorByNote[note.id] ?? null;

  const handleRunSummarize = async () => {
    const targetNoteId = note.id;
    if (summarizingByNote[targetNoteId] || externalSummarizing) return;
    setActiveTab('summary');
    setSummarizingByNote((prev) => ({ ...prev, [targetNoteId]: true }));
    setAiErrorByNote((prev) => ({ ...prev, [targetNoteId]: null }));
    onClearSummaryError?.(targetNoteId);
    try {
      await onSummarize(targetNoteId, selectedTemplateId);
    } catch (err) {
      setAiErrorByNote((prev) => ({ ...prev, [targetNoteId]: String(err) }));
    } finally {
      setSummarizingByNote((prev) => ({ ...prev, [targetNoteId]: false }));
    }
  };

  // Scroll tracking
  const scrollRef = useRef<HTMLDivElement>(null);
  const [isAtBottom, setIsAtBottom] = useState(true);
  const [liveAnnouncement, setLiveAnnouncement] = useState('');

  const toastTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(() => {
    return () => {
      if (toastTimerRef.current) clearTimeout(toastTimerRef.current);
    };
  }, []);

  const notify = useCallback((msg: string) => {
    setToast(msg);
    if (toastTimerRef.current) clearTimeout(toastTimerRef.current);
    toastTimerRef.current = setTimeout(() => {
      setToast(null);
      toastTimerRef.current = null;
    }, 2600);
  }, []);

  const handleRestoreSummary = useCallback(
    (summaryText: string) => {
      const current = latestNoteRef.current;
      const hydrated =
        current.storage_mode === 'cloud_only' &&
        viewerNoteRef.current &&
        viewerNoteRef.current.id === current.id
          ? viewerNoteRef.current
          : null;
      if (current.storage_mode === 'cloud_only' && !hydrated) {
        notify(t('クラウドから本文を読み込み中のため、要約の復元を保留しました'));
        return;
      }
      const nowIso = new Date().toISOString();
      if (current.storage_mode === 'cloud_only' && hydrated) {
        const nextViewer: Note = { ...hydrated, summary: summaryText, updated_at: nowIso };
        viewerNoteRef.current = nextViewer;
        setViewerNote(nextViewer);
        patchNote(current.id, {
          segments: hydrated.segments,
          summary: summaryText,
          decisions: hydrated.decisions,
          action_items: hydrated.action_items,
          follow_up_draft: hydrated.follow_up_draft,
          summary_history: hydrated.summary_history,
          manual_notes: hydrated.manual_notes,
          updated_at: nowIso,
        });
        setHistoryOpen(false);
        notify(t('過去の要約を復元しました'));
        return;
      }
      patchNote(current.id, {
        summary: summaryText,
        updated_at: nowIso,
      });
      setHistoryOpen(false);
      notify(t('過去の要約を復元しました'));
    },
    [notify, patchNote]
  );

  // Determine effective recording state (external Tauri or local fallback)
  const isExternalRecording =
    recordingStatus?.state === 'recording' || recordingStatus?.state === 'paused';
  const isRecording = isExternalRecording || localRecording;
  const otherDeviceRecording = resolveOtherDeviceRecording(note, localDeviceId);
  const showOtherDeviceBanner =
    Boolean(otherDeviceRecording) && recordingNoteId !== note.id && !isRecording;
  const isProcessing = transcribing || localProcessing;

  const prevExtRecRef = useRef(isExternalRecording);
  useEffect(() => {
    if (isExternalRecording) {
      setLocalRecording(false);
    } else if (prevExtRecRef.current && !isExternalRecording) {
      setLocalRecording(false);
      setLocalRms(0);
    }
    prevExtRecRef.current = isExternalRecording;
  }, [isExternalRecording]);

  const hydratedCloudNote =
    note.storage_mode === 'cloud_only' && viewerNote && viewerNote.id === note.id
      ? viewerNote
      : null;
  const effectiveNote = hydratedCloudNote ?? note;
  const isCloudOnlyUnhydrated = note.storage_mode === 'cloud_only' && !hydratedCloudNote;
  const cloudContentStatus: CloudContentStatus = !isCloudOnlyUnhydrated
    ? 'ready'
    : viewerLoading
      ? 'loading'
      : viewerError
        ? 'error'
        : 'unavailable';

  const displayedSegments = useMemo(() => {
    if (isRecording) {
      const merged = [...effectiveNote.segments, ...externalLiveSegments, ...localFallbackSegments];
      if (merged.length > 0) return merged;
    }
    return effectiveNote.segments;
  }, [isRecording, externalLiveSegments, localFallbackSegments, effectiveNote.segments]);

  const totalDurationMs = useMemo(() => {
    if (effectiveNote.duration_sec > 0) return effectiveNote.duration_sec * 1000;
    const lastSeg = effectiveNote.segments[effectiveNote.segments.length - 1];
    return lastSeg ? lastSeg.end_ms : 0;
  }, [effectiveNote.duration_sec, effectiveNote.segments]);

  const phase: NotePhase = useMemo(() => {
    if (isRecording) return 'recording';
    if (isProcessing) return 'processing';
    if (effectiveNote.segments.length > 0 || effectiveNote.duration_sec > 0) return 'completed';
    return 'idle';
  }, [isRecording, isProcessing, effectiveNote.segments.length, effectiveNote.duration_sec]);

  // Announce phase transitions politely
  const prevPhaseRef = useRef<NotePhase>(phase);
  useEffect(() => {
    if (prevPhaseRef.current === phase) return;
    prevPhaseRef.current = phase;
    if (phase === 'recording') {
      setLiveAnnouncement(t('録音を開始しました'));
    } else if (phase === 'processing') {
      setLiveAnnouncement(t('文字起こし中です'));
    } else if (phase === 'completed') {
      setLiveAnnouncement(t('文字起こしが完了しました'));
    }
  }, [phase]);

  // Local timer when recording without Tauri runtime (stays flat/silent when no real audio input)
  useEffect(() => {
    if (!localRecording) return;
    const startAt = Date.now();
    const id = setInterval(() => {
      const elapsed = Date.now() - startAt;
      setLocalElapsedMs(elapsed);
      setLocalRms(0);
    }, 1000);
    return () => clearInterval(id);
  }, [localRecording]);

  const formatSrtTime = (ms: number, sep: ',' | '.' = ',') => {
    const totalMs = Math.max(0, Math.floor(ms));
    const h = Math.floor(totalMs / 3600000);
    const m = Math.floor((totalMs % 3600000) / 60000);
    const s = Math.floor((totalMs % 60000) / 1000);
    const rem = totalMs % 1000;
    return `${String(h).padStart(2, '0')}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}${sep}${String(rem).padStart(3, '0')}`;
  };

  const exportTranscriptAs = async (format: 'srt' | 'vtt' | 'txt' | 'md') => {
    const segs = displayedSegments;
    if (segs.length === 0) {
      notify(t('エクスポートする文字起こしがありません'));
      return;
    }
    const baseName = (effectiveNote.title.trim() || 'transcript').replace(/[\\/:*?"<>|]/g, '_');
    let content = '';
    if (format === 'srt') {
      content = segs
        .map((s, idx) => `${idx + 1}\n${formatSrtTime(s.start_ms, ',')} --> ${formatSrtTime(Math.max(s.end_ms, s.start_ms + 1000), ',')}\n${s.text.trim()}\n`)
        .join('\n');
    } else if (format === 'vtt') {
      content =
        'WEBVTT\n\n' +
        segs
          .map((s) => `${formatSrtTime(s.start_ms, '.')} --> ${formatSrtTime(Math.max(s.end_ms, s.start_ms + 1000), '.')}\n${s.text.trim()}\n`)
          .join('\n');
    } else if (format === 'md') {
      content = `# ${effectiveNote.title.trim() || t('無題のノート')}\n\n${effectiveNote.summary ? `## ${t('要約')}\n\n${effectiveNote.summary}\n\n` : ''}## ${t('文字起こし')}\n\n${segs
        .map((s) => `- **[${formatNoteTimer(s.start_ms)}]** ${s.text.trim()}`)
        .join('\n')}\n`;
    } else {
      content = segs.map((s) => `[${formatNoteTimer(s.start_ms)}] ${s.text.trim()}`).join('\n');
    }
    try {
      const outcome = await exportTextFile(
        `${baseName}.${format}`,
        content,
        format === 'md' ? 'text/markdown;charset=utf-8' : 'text/plain;charset=utf-8'
      );
      if (outcome.method === 'native') {
        notify(formatExportSavedMessage(outcome));
      } else {
        notify(t('{0} でエクスポートしました', [format.toUpperCase()]));
      }
    } catch (err) {
      notify(
        t('エクスポートに失敗しました: {0}', [
          err instanceof Error ? err.message : String(err),
        ])
      );
    }
  };

  const suggestedPresetId = useMemo(() => {
    const hay = `${effectiveNote.title} ${displayedSegments.slice(0, 8).map((s) => s.text).join(' ')}`.toLowerCase();
    if (/1on1|1対1|面談|フィードバック/.test(hay)) {
      return summaryPresets.find((p) => /1on1|面談/i.test(p.id + p.name))?.id ?? null;
    }
    if (/商談|顧客|提案|見積|営業/.test(hay)) {
      return summaryPresets.find((p) => /sales|商談|営業/i.test(p.id + p.name))?.id ?? null;
    }
    if (/定例|週次|朝会|進捗/.test(hay)) {
      return summaryPresets.find((p) => /weekly|定例|標準/i.test(p.id + p.name))?.id ?? null;
    }
    return null;
  }, [effectiveNote.title, displayedSegments, summaryPresets]);

  const searchMatches = useMemo(() => {
    if (!deferredInNoteSearchQuery.trim()) return [];
    return findNoteSearchMatches(effectiveNote, deferredInNoteSearchQuery);
  }, [effectiveNote, deferredInNoteSearchQuery]);

  const jumpToSearchMatch = (delta: 1 | -1) => {
    if (searchMatches.length === 0) return;
    const nextIdx = (searchMatchIdx + delta + searchMatches.length) % searchMatches.length;
    setSearchMatchIdx(nextIdx);
    setTimeout(() => {
      const marks = document.querySelectorAll('.note-editor-root mark, .note-transcript-list mark, .note-card mark');
      const targetMark = marks[nextIdx] as HTMLElement | undefined;
      targetMark?.scrollIntoView({ behavior: 'smooth', block: 'center' });
    }, 30);
  };

  // Auto-scroll & unread dot when segments grow during recording
  const prevSegCountRef = useRef(displayedSegments.length);
  useEffect(() => {
    const count = displayedSegments.length;
    if (count > prevSegCountRef.current) {
      if (activeTab !== 'transcript' && phase === 'recording') {
        setHasUnreadTranscript(true);
      }
      if (isAtBottom && scrollRef.current) {
        const el = scrollRef.current;
        const reduced =
          typeof window !== 'undefined' &&
          typeof window.matchMedia === 'function' &&
          window.matchMedia('(prefers-reduced-motion: reduce)').matches;
        if (typeof el.scrollTo === 'function') {
          el.scrollTo({
            top: el.scrollHeight,
            behavior: reduced ? 'auto' : 'smooth',
          });
        } else {
          el.scrollTop = el.scrollHeight;
        }
      }
    }
    prevSegCountRef.current = count;
  }, [displayedSegments.length, activeTab, phase, isAtBottom]);

  const highlightSearchText = React.useCallback((text: string) => {
    const q = deferredInNoteSearchQuery.trim();
    if (!q) return text;
    const escaped = q.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    const regex = new RegExp(`(${escaped})`, 'gi');
    const parts = text.split(regex);
    if (parts.length <= 1) return text;
    return parts.map((part, i) =>
      part.toLowerCase() === q.toLowerCase() ? (
        <mark key={i} className="search-highlight-inline">
          {part}
        </mark>
      ) : (
        part
      )
    );
  }, [deferredInNoteSearchQuery]);

  const handleScroll = () => {
    const el = scrollRef.current;
    if (!el) return;
    const nearBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 32;
    setIsAtBottom(nearBottom);
  };

  const scrollToLatest = () => {
    const el = scrollRef.current;
    if (!el) return;
    const reduced =
      typeof window !== 'undefined' &&
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    if (typeof el.scrollTo === 'function') {
      el.scrollTo({ top: el.scrollHeight, behavior: reduced ? 'auto' : 'smooth' });
    } else {
      el.scrollTop = el.scrollHeight;
    }
    setIsAtBottom(true);
  };

  const beginRecording = async () => {
    setLocalFallbackSegments([]);
    setLocalElapsedMs(0);
    setIsAtBottom(true);

    const isTauriEnv = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
    if (onStartRecording && isTauriEnv) {
      await onStartRecording();
    } else if (onStartRecording) {
      await onStartRecording();
      if (!recordingStatus || recordingStatus.state === 'idle') {
        setLocalRecording(true);
      }
    } else {
      setLocalRecording(true);
    }
  };

  const stopRecording = async () => {
    setLocalRecording(false);
    setLocalRms(0);
    if (isExternalRecording && onStopRecording) {
      await onStopRecording();
      return;
    }

    const elapsedSec = Math.max(1, Math.round(localElapsedMs / 1000));
    setLocalProcessing(true);

    setTimeout(() => {
      const current = latestNoteRef.current;
      const baseOffsetMs =
        current.segments.length > 0
          ? current.segments[current.segments.length - 1].end_ms + 1000
          : 0;
      const appended: TranscriptSegment[] =
        localFallbackSegments.length > 0
          ? localFallbackSegments
          : [
              {
                id: crypto.randomUUID(),
                start_ms: baseOffsetMs,
                end_ms: baseOffsetMs + Math.max(2000, elapsedSec * 1000),
                speaker: t('あなた'),
                text: t('本日の議題と次のアクションを確認しましょう。'),
              },
            ];

      patchNote(current.id, {
        duration_sec: current.duration_sec + elapsedSec,
        segments: [...current.segments, ...appended],
        updated_at: new Date().toISOString(),
      });
      setLocalFallbackSegments([]);
      setLocalProcessing(false);
    }, 600);
  };

  const handleRecordButtonClick = () => {
    if (phase === 'recording') {
      void stopRecording();
    } else if ((phase === 'completed' || phase === 'idle') && !recordingAsrBlocked) {
      void beginRecording();
    }
  };

  const handleTabKeyDown = (e: React.KeyboardEvent, current: 'transcript' | 'summary' | 'memo') => {
    const order: ('transcript' | 'summary' | 'memo')[] = ['transcript', 'summary', 'memo'];
    const idx = order.indexOf(current);
    let next: 'transcript' | 'summary' | 'memo' | null = null;
    if (e.key === 'ArrowRight') next = order[(idx + 1) % order.length];
    else if (e.key === 'ArrowLeft') next = order[(idx + order.length - 1) % order.length];
    else if (e.key === 'Home') next = 'transcript';
    else if (e.key === 'End') next = 'memo';

    if (next) {
      e.preventDefault();
      setActiveTab(next);
      if (next === 'transcript') {
        setHasUnreadTranscript(false);
        transcriptTabRef.current?.focus();
      } else if (next === 'summary') {
        summaryTabRef.current?.focus();
      } else {
        memoTabRef.current?.focus();
      }
    }
  };

  const appendToSession = (scopeKey: string, userText: string, assistantText?: string) => {
    const now = new Date().toISOString();
    const existingId = lastSessionByScope[scopeKey];
    const existing = chatSessionsRef.current.find((s) => s.id === existingId);
    if (existing) {
      const next = chatSessionsRef.current.map((s) => {
        if (s.id !== existing.id) return s;
        const nextMsgs = [...s.messages];
        if (userText) {
          nextMsgs.push({ role: 'user', text: userText, createdAt: now });
        }
        if (assistantText !== undefined) {
          nextMsgs.push({ role: 'assistant', text: assistantText, createdAt: now });
        }
        return { ...s, updatedAt: now, messages: nextMsgs };
      });
      chatSessionsRef.current = next;
      setChatSessions(next);
      persistPopupSessions(next);
      return existing.id;
    } else {
      const newId = crypto.randomUUID();
      const newSession: PopupChatSession = {
        id: newId,
        scopeKey,
        title: userText.slice(0, 28) || t('新しいチャット'),
        updatedAt: now,
        messages: userText ? [{ role: 'user', text: userText, createdAt: now }] : [],
      };
      const next = [newSession, ...chatSessionsRef.current];
      chatSessionsRef.current = next;
      setChatSessions(next);
      persistPopupSessions(next);
      setLastSessionByScope((prev) => ({ ...prev, [scopeKey]: newId }));
      return newId;
    }
  };

  const handleCitationNavigate = async (c: ChatCitation) => {
    const ok = await confirmActionDialog(
      t('「{0}」に移動しますか？', [c.note_title]),
      c.excerpt
        ? t('該当箇所 [{0}]: {1}', [c.timestamp, c.excerpt])
        : t('該当箇所: {0}', [c.timestamp]),
      t('ノートを開く')
    );
    if (ok) {
      setViewingFolderId(null);
      onSelectNote?.(c.note_id);
    }
  };

  const handleAskQuestion = async () => {
    const q = question.trim();
    const targetNoteId = note.id;
    const scopeKey = `note:${targetNoteId}`;
    if (!q || askingByNote[targetNoteId]) return;
    const reqSeq = ++chatReqSeqRef.current;
    setChatPopupOpen(true);
    setChatHistoryOpen(false);
    const sid = appendToSession(scopeKey, q);
    setQuestion('');
    setStreamingChatText('');
    setAskingByNote((prev) => ({ ...prev, [targetNoteId]: true }));
    setChatErrorByNote((prev) => ({ ...prev, [targetNoteId]: null }));
    try {
      const ids = chatScope === 'note' ? [targetNoteId] : [];
      const res = await (onChatNote as (noteIds: string[], question: string, spaceId?: string | null) => Promise<ChatAnswer>)(
        ids,
        q,
        chatScope === 'space' ? note.folder_id : null
      );
      if (chatReqSeqRef.current !== reqSeq) return;
      if (
        !res ||
        (!res.answer?.trim() && !(res.actions?.length) && !(res.proposed_actions?.length))
      ) {
        throw new Error(t('AIから空の応答が返されました。モデル設定を確認して再試行してください。'));
      }
      const now = new Date().toISOString();
      const assistantMsg = {
        role: 'assistant' as const,
        text: res.answer,
        citations: res.citations,
        actions: res.actions,
        proposed_actions: res.proposed_actions,
        thinking: res.thinking,
        createdAt: now,
      };
      const prevSessions = chatSessionsRef.current;
      const hasTarget = prevSessions.some((s) => s.id === sid);
      const next: PopupChatSession[] = hasTarget
        ? prevSessions.map((s) =>
            s.id === sid
              ? {
                  ...s,
                  updatedAt: now,
                  messages: [...s.messages, assistantMsg],
                }
              : s
          )
        : [
            {
              id: sid,
              scopeKey,
              title: q.slice(0, 28) || t('新しいチャット'),
              updatedAt: now,
              messages: [{ role: 'user', text: q, createdAt: now }, assistantMsg],
            },
            ...prevSessions,
          ];
      chatSessionsRef.current = next;
      setChatSessions(next);
      persistPopupSessions(next);
    } catch (err) {
      if (chatReqSeqRef.current !== reqSeq) return;
      const detail = sanitizeUserErrorText(err);
      setChatErrorByNote((prev) => ({
        ...prev,
        [targetNoteId]: detail || t('チャットの応答取得に失敗しました。'),
      }));
    } finally {
      if (chatReqSeqRef.current === reqSeq) {
        setAskingByNote((prev) => ({ ...prev, [targetNoteId]: false }));
        setStreamingChatText('');
      }
    }
  };

  const renderChatPopup = (scopeKey: string, busy: boolean, isSpacePage = false) => (
    <NoteChatPopup
      open={chatPopupOpen}
      scopeKey={scopeKey}
      busy={busy}
      isSpacePage={isSpacePage}
      chatScope={chatScope}
      onChangeChatScope={setChatScope}
      chatHistoryOpen={chatHistoryOpen}
      onToggleHistory={() => setChatHistoryOpen((v) => !v)}
      onClose={() => {
        setChatPopupOpen(false);
        setChatHistoryOpen(false);
      }}
      chatSessions={chatSessions}
      chatHistory={chatHistory}
      lastSessionByScope={lastSessionByScope}
      onSelectSession={(key, sid) => {
        setLastSessionByScope((prev) => ({ ...prev, [key]: sid }));
        setChatHistoryOpen(false);
      }}
      onNewChat={(key) => {
        setLastSessionByScope((prev) => {
          const next = { ...prev };
          delete next[key];
          return next;
        });
        setChatHistoryOpen(false);
        if (isSpacePage) {
          setSpaceChatError(null);
        } else {
          setChatErrorByNote((prev) => ({ ...prev, [note.id]: null }));
        }
      }}
      streamingChatText={streamingChatText}
      errorText={isSpacePage ? spaceChatError : noteChatError}
      scrollRef={chatMessagesScrollRef}
      onCitationClick={(c) => void handleCitationNavigate(c)}
      notes={allNotes ?? [note]}
      onApplyChatActions={onApplyChatActions}
    />
  );

  const handleQuestionKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      void handleAskQuestion();
    }
  };

  const handleCopyMarkdown = async () => {
    try {
      const text = formatNoteForCopy(effectiveNote, settings.copy_format || 'markdown');
      await onCopyText(text, t('ノート'));
      notify(t('Markdown形式でコピーしました'));
      setShareOpen(false);
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err));
    }
  };

  const handleCopyFormat = async (fmt: 'markdown' | 'slack' | 'line', label: string) => {
    try {
      const text = formatNoteForCopy(effectiveNote, fmt);
      await onCopyText(text, label);
      notify(t('{0}をコピーしました', [label]));
      setShareOpen(false);
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err));
    }
  };

  const activeFolder =
    folders.find((f) => f.id === note.folder_id) ||
    folders[0] || { id: 'personal', name: t('個人'), is_shared: false, permission: 'owner' as const };
  const folderDisplayName =
    activeFolder.id === 'personal' ? t('個人') : activeFolder.name;

  // Smart Category Suggestion ("もしかして：授業" etc.)
  const suggestedCategory = useMemo((): { id: string | null; name: string } | null => {
    if (dismissedSuggestByNote[effectiveNote.id]) return null;
    const textHaystack = [
      effectiveNote.title,
      effectiveNote.summary,
      effectiveNote.manual_notes.replace(/<[^>]*>/g, ' '),
      ...effectiveNote.segments.map((s) => s.text),
    ]
      .join(' ')
      .toLowerCase();
    if (textHaystack.trim().length < 3) return null;

    const domainKeywords: Record<string, string[]> = {
      授業: ['授業', '講義', '教授', '先生', '単位', '課題', 'レポート', 'シラバス', '試験', 'テスト', '学期', '科目', '宿題', 'ゼミ'],
      講義: ['講義', '授業', '教授', '単位', 'シラバス', 'レポート', '試験'],
      会議: ['会議', '定例', '議題', '進捗', 'クライアント', '納期', '仕様', 'リリース', 'ミーティング', '打ち合わせ', 'タスク'],
      研究: ['研究', '論文', '実験', 'データ', '仮説', '学会', '考察'],
      面接: ['面接', '採用', '志望動機', '自己pr', '選考', 'キャリア'],
    };

    let bestFolder: Folder | null = null;
    let bestScore = 0;

    for (const f of folders) {
      if (f.id === note.folder_id || f.id === 'personal') continue;
      const fNameLower = f.name.toLowerCase();
      let score = 0;
      if (fNameLower.length >= 2 && textHaystack.includes(fNameLower)) {
        score += 3;
      }
      for (const [domain, kwList] of Object.entries(domainKeywords)) {
        if (f.name.includes(domain)) {
          for (const kw of kwList) {
            if (textHaystack.includes(kw)) score += 2;
          }
        }
      }
      if (score > bestScore) {
        bestScore = score;
        bestFolder = f;
      }
    }

    if (bestFolder && bestScore >= 2) {
      return { id: bestFolder.id, name: bestFolder.name };
    }

    // Also suggest creating/moving to "授業" or "会議" if note is still in 'personal' and clearly matches
    if (note.folder_id === 'personal') {
      const lectureHits = domainKeywords['授業'].filter((kw) => textHaystack.includes(kw)).length;
      if (lectureHits >= 1) {
        const existing = folders.find((f) => f.name.includes('授業') || f.name.includes('講義'));
        return existing ? { id: existing.id, name: existing.name } : { id: null, name: '授業' };
      }
      const meetingHits = domainKeywords['会議'].filter((kw) => textHaystack.includes(kw)).length;
      if (meetingHits >= 2) {
        const existing = folders.find((f) => f.name.includes('会議'));
        if (existing && existing.id !== note.folder_id) {
          return { id: existing.id, name: existing.name };
        }
      }
    }
    return null;
  }, [
    effectiveNote.id,
    note.folder_id,
    effectiveNote.title,
    effectiveNote.summary,
    effectiveNote.manual_notes,
    effectiveNote.segments,
    folders,
    dismissedSuggestByNote,
  ]);

  const handleApplySuggestedCategory = async () => {
    if (!suggestedCategory) return;
    const targetNoteId = latestNoteRef.current.id;
    setDismissedSuggestByNote((prev) => ({ ...prev, [targetNoteId]: true }));
    if (suggestedCategory.id) {
      patchNote(targetNoteId, {
        folder_id: suggestedCategory.id,
        updated_at: new Date().toISOString(),
      });
      notify(t('「{0}」に移動しました', [suggestedCategory.name]));
    } else if (onSaveFolder) {
      const created: Folder = {
        id: crypto.randomUUID(),
        name: suggestedCategory.name,
        is_shared: false,
        permission: 'owner',
      };
      await onSaveFolder(created);
      patchNote(targetNoteId, {
        folder_id: created.id,
        updated_at: new Date().toISOString(),
      });
      notify(t('「{0}」を作成して移動しました', [created.name]));
    }
  };

  const sidebarFolders = useMemo(
    () =>
      folders.length > 0
        ? folders
        : [{ id: 'personal', name: t('一般'), is_shared: false, permission: 'owner' as const }],
    [folders]
  );

  const fallbackFolderId = useMemo(
    () => sidebarFolders.find((f) => f.id === 'personal')?.id ?? sidebarFolders[0].id,
    [sidebarFolders]
  );

  const notesByFolder = useMemo(() => {
    const validIds = new Set(sidebarFolders.map((f) => f.id));
    const map = new Map<string, Note[]>();
    for (const n of notesList) {
      const targetFolderId = validIds.has(n.folder_id) ? n.folder_id : fallbackFolderId;
      const list = map.get(targetFolderId);
      if (list) {
        list.push(n);
      } else {
        map.set(targetFolderId, [n]);
      }
    }
    return map;
  }, [notesList, sidebarFolders, fallbackFolderId]);

  const targetSpaceFolder = useMemo(
    () => (viewingFolderId ? folders.find((f) => f.id === viewingFolderId) || activeFolder : null),
    [viewingFolderId, folders, activeFolder]
  );

  const targetFolderNotesRaw = useMemo(
    () => (targetSpaceFolder ? notesByFolder.get(targetSpaceFolder.id) ?? [] : []),
    [targetSpaceFolder, notesByFolder]
  );

  const untitledNoteLabel = t('無題のノート');
  const filteredSpaceNotes = useMemo(() => {
    if (!viewingFolderId) return [];
    const q = deferredSpaceSearchQuery.trim().toLowerCase();
    return targetFolderNotesRaw
      .filter((fn) => {
        if (!q) return true;
        const hay = [
          fn.title,
          fn.summary,
          fn.manual_notes,
          ...fn.segments.map((s) => s.text),
        ]
          .join(' ')
          .toLowerCase();
        return hay.includes(q);
      })
      .sort((a, b) => {
        if (spaceSortOrder === 'oldest') {
          return a.created_at.localeCompare(b.created_at);
        }
        if (spaceSortOrder === 'title') {
          return (a.title.trim() || untitledNoteLabel).localeCompare(
            b.title.trim() || untitledNoteLabel,
            'ja'
          );
        }
        return b.created_at.localeCompare(a.created_at);
      });
  }, [viewingFolderId, targetFolderNotesRaw, deferredSpaceSearchQuery, spaceSortOrder, untitledNoteLabel]);

  const spaceSearchMatchesById = useMemo(() => {
    const map = new Map<string, ReturnType<typeof findNoteSearchMatches>>();
    if (!viewingFolderId || !deferredSpaceSearchQuery.trim()) return map;
    for (const fn of filteredSpaceNotes) {
      map.set(fn.id, findNoteSearchMatches(fn, deferredSpaceSearchQuery));
    }
    return map;
  }, [viewingFolderId, filteredSpaceNotes, deferredSpaceSearchQuery]);

  const normalizedLlmProvider = (settings.llm_provider ?? '').trim();
  const llmConfigured = normalizedLlmProvider !== '' && normalizedLlmProvider !== 'none';
  const timerMs = isExternalRecording
    ? recordingStatus?.elapsed_ms ?? 0
    : localRecording
      ? localElapsedMs
      : phase === 'completed'
        ? totalDurationMs
        : 0;

  return (
    <div className="note-shell">
      {/* Mobile drawer backdrop */}
      <div
        className={`note-sidebar-backdrop ${drawerOpen ? 'open' : ''}`}
        onClick={() => setDrawerOpen(false)}
        aria-hidden="true"
      />

      {/* Sidebar (272px): Parent Folder (Space) -> Child File (Note) Tree */}
      <aside
        id="note-list-drawer"
        className={`note-sidebar ${drawerOpen ? 'drawer-open' : ''}`}
        aria-label={t('スペース')}
      >
        <div className="note-sidebar-heading">
          <FolderIcon size={16} strokeWidth={1.75} aria-hidden="true" />
          <span className="note-sidebar-heading-text">{t('スペースとノート')}</span>
        </div>

        <nav className="note-sidebar-list" aria-label={t('スペース一覧')}>
          {sidebarFolders.map((f) => {
            const childNotes = notesByFolder.get(f.id) ?? [];
            const isExpanded = expandedFolders[f.id] ?? true;
            const isFolderActive = viewingFolderId === f.id;
            return (
              <div key={f.id} style={{ display: 'flex', flexDirection: 'column', gap: '4px' }}>
                <div
                  className={`note-sidebar-item ${isFolderActive ? 'selected' : ''}`}
                  style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', paddingRight: '8px' }}
                >
                  <button
                    type="button"
                    onClick={() => {
                      setExpandedFolders((prev) => ({
                        ...prev,
                        [f.id]: viewingFolderId === f.id ? !(prev[f.id] ?? true) : true,
                      }));
                      setViewingFolderId(f.id);
                      setDrawerOpen(false);
                    }}
                    style={{
                      display: 'flex',
                      alignItems: 'center',
                      gap: '8px',
                      flex: 1,
                      minWidth: 0,
                      textAlign: 'left',
                      fontWeight: 600,
                    }}
                    title={t('{0}（スペースを開く）', [f.name])}
                  >
                    <ChevronDown
                      size={14}
                      strokeWidth={1.75}
                      style={{
                        transform: isExpanded ? 'rotate(0deg)' : 'rotate(-90deg)',
                        transition: 'transform 150ms ease',
                        flexShrink: 0,
                      }}
                    />
                    <FolderIcon size={16} strokeWidth={1.75} aria-hidden="true" style={{ flexShrink: 0 }} />
                    <span className="note-sidebar-item-label">{t(f.name)}</span>
                    <span className="text-muted mono-num" style={{ marginLeft: 'auto' }}>
                      {childNotes.length}
                    </span>
                  </button>
                  {onCreateNoteInFolder && (
                    <button
                      type="button"
                      aria-label={t('{0}に新規ノートを作成', [f.name])}
                      title={t('{0}に新規ノートを作成', [f.name])}
                      className="btn btn-ghost btn-icon shrink-0"
                      onClick={() => {
                        setViewingFolderId(null);
                        onCreateNoteInFolder(f.id);
                        setDrawerOpen(false);
                      }}
                    >
                      <Plus size={14} strokeWidth={1.75} />
                    </button>
                  )}
                </div>

                {isExpanded && (
                  <div style={{ display: 'flex', flexDirection: 'column', gap: '4px', paddingLeft: '20px' }}>
                    {childNotes.length === 0 ? (
                      <div style={{ padding: '4px 8px', fontSize: '12px', color: 'var(--text-muted)' }}>
                        {t('ノートなし')}
                      </div>
                    ) : (
                      childNotes.map((cn) => {
                        const isCurrentNote = !viewingFolderId && cn.id === note.id;
                        const isChildRecording =
                          recordingNoteId === cn.id || (cn.id === note.id && isRecording);
                        return (
                          <button
                            key={cn.id}
                            type="button"
                            className={`note-sidebar-item ${isCurrentNote ? 'selected' : ''}`}
                            style={{ height: '32px', padding: '0 8px' }}
                            onClick={() => {
                              setViewingFolderId(null);
                              onSelectNote?.(cn.id);
                              setDrawerOpen(false);
                            }}
                            onContextMenu={(e) => {
                              e.preventDefault();
                              setNoteContextMenu({ noteId: cn.id, x: e.clientX, y: e.clientY });
                            }}
                            title={cn.title.trim() || t('無題のノート')}
                          >
                            <FileText size={14} strokeWidth={1.75} style={{ flexShrink: 0 }} />
                            <span className="note-sidebar-item-label" style={{ fontSize: '12px' }}>
                              {cn.title.trim() || t('無題のノート')}
                            </span>
                            {isChildRecording && (
                              <span
                                title={t('録音中')}
                                aria-label={t('録音中')}
                                style={{
                                  display: 'inline-flex',
                                  alignItems: 'center',
                                  marginLeft: 'auto',
                                  flexShrink: 0,
                                  color: 'var(--danger)',
                                }}
                              >
                                <Loader2 size={14} strokeWidth={2} className="spin" />
                              </span>
                            )}
                          </button>
                        );
                      })
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </nav>

        {onSaveFolder && (
          <form
            onSubmit={async (e) => {
              e.preventDefault();
              if (!newSpaceName.trim()) return;
              const newFolder: Folder = {
                id: crypto.randomUUID(),
                name: newSpaceName.trim(),
                is_shared: false,
                permission: 'owner',
              };
              await onSaveFolder(newFolder);
              setExpandedFolders((prev) => ({ ...prev, [newFolder.id]: true }));
              setViewingFolderId(newFolder.id);
              setNewSpaceName('');
              setDrawerOpen(false);
            }}
            style={{ display: 'flex', gap: '8px', padding: '8px 4px' }}
          >
            <input
              type="text"
              className="input"
              style={{ height: '32px' }}
              placeholder={t('スペースを追加')}
              value={newSpaceName}
              onChange={(e) => setNewSpaceName(e.target.value)}
            />
            <button type="submit" className="btn btn-secondary" style={{ height: '32px', padding: '0 8px' }} disabled={!newSpaceName.trim()}>
              <Plus size={14} strokeWidth={1.75} />
            </button>
          </form>
        )}
      </aside>

      {/* Main Content */}
      <div className={`note-main ${mobileToolsOpen ? 'mobile-tools-open' : ''} ${viewingFolderId ? 'note-space-mode' : ''}`}>
        {/* Drawer trigger for narrow landscape / split-screen (portrait uses the topbar title). */}
        {!mobileLayout && (
          <div className="note-mobile-bar">
            <button
              type="button"
              className="note-meta-pill"
              aria-label={t('サイドバーを開く')}
              onClick={() => setDrawerOpen(true)}
            >
              <Menu size={16} strokeWidth={1.75} />
            </button>
          </div>
        )}

        {/* Polite status announcer */}
        <div className="sr-only" aria-live="polite">
          {liveAnnouncement}
        </div>

        {viewingFolderId ? (
          (() => {
            const targetFolder = targetSpaceFolder || activeFolder;
            const folderNotesRaw = targetFolderNotesRaw;
            const folderNotes = filteredSpaceNotes;
            const otherFolders = folders.filter((f) => f.id !== targetFolder.id);
            const effectiveMoveTargetId =
              bulkMoveTargetId && otherFolders.some((f) => f.id === bulkMoveTargetId)
                ? bulkMoveTargetId
                : otherFolders[0]?.id || '';
            const effectiveMergeTargetId =
              mergeTargetId && otherFolders.some((f) => f.id === mergeTargetId)
                ? mergeTargetId
                : otherFolders[0]?.id || '';
            const allSelected =
              folderNotes.length > 0 && folderNotes.every((fn) => selectedNoteIds.includes(fn.id));

            const handleSpaceAsk = async () => {
              const prompt = spaceChatQuestion.trim();
              const scopeKey = `space:${targetFolder.id}`;
              if (!prompt || spaceChatBusy) return;
              const reqSeq = ++chatReqSeqRef.current;
              setChatPopupOpen(true);
              setChatHistoryOpen(false);
              const sid = appendToSession(scopeKey, prompt);
              setSpaceChatQuestion('');
              setStreamingChatText('');
              setSpaceChatBusy(true);
              setSpaceChatError(null);
              try {
                const targetIds = folderNotesRaw.map((n) => n.id);
                const res = await (
                  onChatNote as (
                    noteIds: string[],
                    question: string,
                    spaceId?: string | null
                  ) => Promise<ChatAnswer>
                )(targetIds, prompt, targetFolder.id);
                if (chatReqSeqRef.current !== reqSeq) return;
                if (
                  !res ||
                  (!res.answer?.trim() && !(res.actions?.length) && !(res.proposed_actions?.length))
                ) {
                  throw new Error(t('AIから空の応答が返されました。モデル設定を確認して再試行してください。'));
                }
                const now = new Date().toISOString();
                const assistantMsg = {
                  role: 'assistant' as const,
                  text: res.answer,
                  citations: res.citations,
                  actions: res.actions,
                  proposed_actions: res.proposed_actions,
                  thinking: res.thinking,
                  createdAt: now,
                };
                const prevSessions = chatSessionsRef.current;
                const hasTarget = prevSessions.some((s) => s.id === sid);
                const next: PopupChatSession[] = hasTarget
                  ? prevSessions.map((s) =>
                      s.id === sid
                        ? {
                            ...s,
                            updatedAt: now,
                            messages: [...s.messages, assistantMsg],
                          }
                        : s
                    )
                  : [
                      {
                        id: sid,
                        scopeKey,
                        title: prompt.slice(0, 28) || t('新しいチャット'),
                        updatedAt: now,
                        messages: [{ role: 'user', text: prompt, createdAt: now }, assistantMsg],
                      },
                      ...prevSessions,
                    ];
                chatSessionsRef.current = next;
                setChatSessions(next);
                persistPopupSessions(next);
              } catch (err) {
                if (chatReqSeqRef.current !== reqSeq) return;
                const detail = sanitizeUserErrorText(err);
                setSpaceChatError(detail || t('チャットの応答取得に失敗しました。'));
              } finally {
                if (chatReqSeqRef.current === reqSeq) {
                  setSpaceChatBusy(false);
                  setStreamingChatText('');
                }
              }
            };

            return (
              <div style={{ display: 'flex', flexDirection: 'column', flex: 1, minHeight: 0 }}>
                <div className="note-space-container">
                  <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '12px', flexWrap: 'wrap' }}>
                    <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
                      <FolderIcon size={20} strokeWidth={1.75} />
                      {editingSpaceName && onSaveFolder ? (
                        <form
                          onSubmit={async (e) => {
                            e.preventDefault();
                            if (!spaceNameDraft.trim()) return;
                            await onSaveFolder({ ...targetFolder, name: spaceNameDraft.trim() });
                            setEditingSpaceName(false);
                            notify(t('スペース名を変更しました'));
                          }}
                          style={{ display: 'flex', alignItems: 'center', gap: '8px' }}
                        >
                          <input
                            type="text"
                            className="input"
                            style={{ height: '32px', width: 'min(200px, 100%)' }}
                            value={spaceNameDraft}
                            onChange={(e) => setSpaceNameDraft(e.target.value)}
                            autoFocus
                          />
                          <button type="submit" className="btn btn-primary" style={{ height: '32px' }}>
                            {t('保存')}
                          </button>
                          <button
                            type="button"
                            className="btn btn-ghost"
                            style={{ height: '32px' }}
                            onClick={() => setEditingSpaceName(false)}
                          >
                            {t('キャンセル')}
                          </button>
                        </form>
                      ) : (
                        <>
                          <h2 className="page-title">{targetFolder.name}</h2>
                          {onSaveFolder && (
                            <button
                              type="button"
                              aria-label={t('スペース名を変更')}
                              title={t('スペース名を変更')}
                              className="btn btn-ghost note-space-edit-btn"
                              onClick={() => {
                                setSpaceNameDraft(targetFolder.name);
                                setEditingSpaceName(true);
                              }}
                            >
                              <Pencil size={14} strokeWidth={1.5} />
                            </button>
                          )}
                        </>
                      )}
                      <span className="status-chip">{t('{0} 件のノート', [folderNotesRaw.length])}</span>
                    </div>
                    <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
                      {otherFolders.length > 0 && onDeleteFolder && (
                        <button
                          type="button"
                          className="btn btn-secondary"
                          onClick={() => setMergeOpen((v) => !v)}
                        >
                          <GitMerge size={14} strokeWidth={1.75} />
                          {t('スペースを結合')}
                        </button>
                      )}
                      {onCreateNoteInFolder && (
                        <button
                          type="button"
                          className="btn btn-primary"
                          onClick={() => {
                            setViewingFolderId(null);
                            onCreateNoteInFolder(targetFolder.id);
                          }}
                        >
                          <Plus size={14} strokeWidth={1.75} />
                          {t('新規ノート')}
                        </button>
                      )}
                      {onDeleteFolder && targetFolder.id !== 'personal' && (
                        <button
                          type="button"
                          className="btn btn-ghost"
                          onClick={async () => {
                            const ok = await confirmDeleteDialog(
                              t('スペース「{0}」を削除しますか？', [targetFolder.name]),
                              t('スペース内のノートは「一般」スペースへ移動されます。')
                            );
                            if (!ok) return;
                            await onDeleteFolder(targetFolder.id);
                            setViewingFolderId(null);
                          }}
                        >
                          <Trash2 size={14} strokeWidth={1.75} />
                          {t('スペースを削除')}
                        </button>
                      )}
                    </div>
                  </div>

                  {mergeOpen && otherFolders.length > 0 && onDeleteFolder && (
                    <div
                      className="surface-subtle"
                      style={{
                        display: 'flex',
                        alignItems: 'center',
                        justifyContent: 'space-between',
                        gap: '12px',
                        flexWrap: 'wrap',
                      }}
                    >
                      <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
                        <span style={{ fontSize: '13px', fontWeight: 500 }}>
                          {targetFolder.id === 'personal'
                            ? t('このスペースに取り込むスペース:')
                            : t('結合先のスペース:')}
                        </span>
                        <select
                          aria-label={t('結合先スペース')}
                          className="input"
                          style={{ width: '180px', minHeight: '32px', padding: '4px 10px' }}
                          value={effectiveMergeTargetId}
                          onChange={(e) => setMergeTargetId(e.target.value)}
                        >
                          {otherFolders.map((f) => (
                            <option key={f.id} value={f.id}>
                              {t(f.name)}
                            </option>
                          ))}
                        </select>
                      </div>
                      <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
                        <button
                          type="button"
                          className="btn btn-primary"
                          style={{ height: '32px' }}
                          onClick={async () => {
                            if (!effectiveMergeTargetId) return;
                            const keepId =
                              targetFolder.id === 'personal' ? targetFolder.id : effectiveMergeTargetId;
                            const dropId =
                              targetFolder.id === 'personal' ? effectiveMergeTargetId : targetFolder.id;
                            const movingNotes = notesList.filter((n) => n.folder_id === dropId);
                            for (const mn of movingNotes) {
                              await onUpdateNote({
                                ...mn,
                                folder_id: keepId,
                                updated_at: new Date().toISOString(),
                              });
                            }
                            await onDeleteFolder(dropId);
                            setMergeOpen(false);
                            setViewingFolderId(keepId);
                            notify(t('スペースを結合しました'));
                          }}
                        >
                          {t('結合を実行')}
                        </button>
                        <button
                          type="button"
                          className="btn btn-ghost"
                          style={{ height: '32px' }}
                          onClick={() => setMergeOpen(false)}
                        >
                          {t('キャンセル')}
                        </button>
                      </div>
                    </div>
                  )}

                  {/* Search, Sort & Bulk Select Toolbar */}
                  <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
                    <div style={{ position: 'relative', flex: 1, minWidth: '180px' }}>
                      <Search
                        size={14}
                        strokeWidth={1.5}
                        style={{
                          position: 'absolute',
                          left: '12px',
                          top: '50%',
                          transform: 'translateY(-50%)',
                          color: 'var(--text-muted)',
                        }}
                      />
                      <input
                        type="text"
                        className="input"
                        style={{ height: '36px', paddingLeft: '36px' }}
                        placeholder={t('このスペース内を検索...')}
                        value={spaceSearchQuery}
                        onChange={(e) => setSpaceSearchQuery(e.target.value)}
                      />
                    </div>
                    <select
                      aria-label={t('並び替え')}
                      className="input"
                      style={{ width: '132px', minHeight: '36px' }}
                      value={spaceSortOrder}
                      onChange={(e) =>
                        setSpaceSortOrder(e.target.value as 'newest' | 'oldest' | 'title')
                      }
                    >
                      <option value="newest">{t('新しい順')}</option>
                      <option value="oldest">{t('古い順')}</option>
                      <option value="title">{t('タイトル順')}</option>
                    </select>
                    <button
                      type="button"
                      className={`btn ${spaceSelectMode ? 'btn-primary' : 'btn-secondary'}`}
                      style={{ height: '36px' }}
                      onClick={() => {
                        setSpaceSelectMode((v) => !v);
                        setSelectedNoteIds([]);
                      }}
                    >
                      {spaceSelectMode ? t('選択終了') : t('複数選択')}
                    </button>
                  </div>

                  {spaceSelectMode && (
                    <div
                      className="surface-subtle"
                      style={{
                        display: 'flex',
                        alignItems: 'center',
                        justifyContent: 'space-between',
                        gap: '12px',
                        flexWrap: 'wrap',
                      }}
                    >
                      <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
                        <button
                          type="button"
                          className="btn btn-ghost"
                          style={{ height: '32px' }}
                          onClick={() => {
                            if (allSelected) {
                              setSelectedNoteIds([]);
                            } else {
                              setSelectedNoteIds(folderNotes.map((fn) => fn.id));
                            }
                          }}
                        >
                          {allSelected ? t('すべて解除') : t('すべて選択')}
                        </button>
                        <span className="text-muted" style={{ fontSize: '12px' }}>
                          {t('{0} 件選択中', [selectedNoteIds.length])}
                        </span>
                      </div>
                      <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
                        {otherFolders.length > 0 && (
                          <>
                            <select
                              aria-label={t('一括移動先のスペース')}
                              className="input"
                              style={{ width: '150px', minHeight: '32px', padding: '4px 10px' }}
                              value={effectiveMoveTargetId}
                              onChange={(e) => setBulkMoveTargetId(e.target.value)}
                            >
                              {otherFolders.map((f) => (
                                <option key={f.id} value={f.id}>
                                  {t(f.name)}
                                </option>
                              ))}
                            </select>
                            <button
                              type="button"
                              className="btn btn-secondary"
                              style={{ height: '32px' }}
                              disabled={selectedNoteIds.length === 0 || !effectiveMoveTargetId}
                              onClick={async () => {
                                const targets = notesList.filter((n) => selectedNoteIds.includes(n.id));
                                for (const t of targets) {
                                  await onUpdateNote({
                                    ...t,
                                    folder_id: effectiveMoveTargetId,
                                    updated_at: new Date().toISOString(),
                                  });
                                }
                                setSelectedNoteIds([]);
                                setSpaceSelectMode(false);
                                notify(t('{0} 件を移動しました', [targets.length]));
                              }}
                            >
                              {t('スペース移動')}
                            </button>
                          </>
                        )}
                        {onDeleteNote && (
                          <button
                            type="button"
                            className="btn btn-danger"
                            style={{ height: '32px' }}
                            disabled={selectedNoteIds.length === 0}
                            onClick={async () => {
                              const ids = [...selectedNoteIds];
                              const ok = await confirmDeleteDialog(
                                t('{0} 件のノートを削除しますか？', [ids.length]),
                                t('選択したノートをすべて削除します。この操作は取り消せません。')
                              );
                              if (!ok) return;
                              for (const id of ids) {
                                await onDeleteNote(id);
                              }
                              setSelectedNoteIds([]);
                              setSpaceSelectMode(false);
                              notify(t('{0} 件を削除しました', [ids.length]));
                            }}
                          >
                            <Trash2 size={14} strokeWidth={1.5} />
                            {t('一括削除')}
                          </button>
                        )}
                      </div>
                    </div>
                  )}

                  {folderNotes.length === 0 ? (
                    <div style={{ padding: '24px 0', borderTop: '1px solid var(--border-subtle)' }}>
                      <p className="text-secondary" style={{ margin: '0px' }}>
                        {spaceSearchQuery.trim()
                          ? t('検索条件に一致するノートがありません。')
                          : t('このスペースにはまだノートがありません。')}
                      </p>
                    </div>
                  ) : (
                    <div className="flat-list">
                      {folderNotes.map((fn) => {
                        const isFnRecording =
                          recordingNoteId === fn.id || (fn.id === note.id && isRecording);
                        const fnTitle = fn.title.trim() || t('無題のノート');
                        const isChecked = selectedNoteIds.includes(fn.id);
                        return (
                          <div
                            key={fn.id}
                            className="flat-row"
                            onContextMenu={(e) => {
                              e.preventDefault();
                              setNoteContextMenu({ noteId: fn.id, x: e.clientX, y: e.clientY });
                            }}
                          >
                            {spaceSelectMode && (
                              <input
                                type="checkbox"
                                aria-label={t('{0}を選択', [fnTitle])}
                                checked={isChecked}
                                onChange={(e) => {
                                  if (e.target.checked) {
                                    setSelectedNoteIds((prev) => [...prev, fn.id]);
                                  } else {
                                    setSelectedNoteIds((prev) => prev.filter((id) => id !== fn.id));
                                  }
                                }}
                                style={{ width: '16px', height: '16px', flexShrink: 0, cursor: 'pointer' }}
                              />
                            )}
                            <button
                              type="button"
                              style={{
                                flex: 1,
                                minWidth: 0,
                                textAlign: 'left',
                                display: 'flex',
                                flexDirection: 'column',
                                gap: '4px',
                              }}
                              onClick={() => {
                                if (spaceSelectMode) {
                                  setSelectedNoteIds((prev) =>
                                    prev.includes(fn.id)
                                      ? prev.filter((id) => id !== fn.id)
                                      : [...prev, fn.id]
                                  );
                                } else {
                                  setViewingFolderId(null);
                                  onSelectNote?.(fn.id);
                                }
                              }}
                            >
                              <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
                                <FileText size={15} strokeWidth={1.75} />
                                <strong style={{ fontWeight: 600 }}>{fnTitle}</strong>
                                {isFnRecording && (
                                  <span className="status-chip danger" style={{ gap: '4px' }}>
                                    <Loader2 size={12} strokeWidth={2} className="spin" />
                                    {t('録音中')}
                                  </span>
                                )}
                              </div>
                              <span className="text-muted mono-num">
                                {formatDateTime(fn.created_at)} ・ {t('{0} セグメント', [fn.segments.length])}
                              </span>
                              {deferredSpaceSearchQuery.trim() && (() => {
                                const matches = spaceSearchMatchesById.get(fn.id) ?? [];
                                if (matches.length === 0) return null;
                                return (
                                  <div style={{ display: 'flex', flexDirection: 'column', gap: '4px', marginTop: '4px' }}>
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
                                );
                              })()}
                            </button>
                            <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexShrink: 0 }}>
                              <SyncBadge sync={fn.sync} storageMode={fn.storage_mode} />
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  )}
                </div>

                {/* Space Bottom Question Bar (matching Note page composer design) */}
                <div className="note-composer-wrap">
                  <div ref={composerUnifiedRef} className="note-composer-unified">
                    {renderChatPopup(`space:${targetFolder.id}`, spaceChatBusy, true)}
                    <div className={`note-composer-box ${chatPopupOpen ? 'popup-open' : ''}`}>
                      <textarea
                        aria-label={t('{0}について何でも質問', [targetFolder.name])}
                        className="note-composer-input"
                        rows={1}
                        placeholder={t('{0}について何でも質問', [targetFolder.name])}
                        value={spaceChatQuestion}
                        onClick={() => setChatPopupOpen(true)}
                        onFocus={() => setChatPopupOpen(true)}
                        onChange={(e) => setSpaceChatQuestion(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === 'Enter' && !e.shiftKey) {
                            e.preventDefault();
                            void handleSpaceAsk();
                          }
                        }}
                      />
                      {spaceChatBusy ? (
                        <button
                          type="button"
                          className="note-send-btn"
                          aria-label={t('送信を中止')}
                          title={t('処理を中止')}
                          onClick={async () => {
                            chatReqSeqRef.current += 1;
                            setSpaceChatBusy(false);
                            setStreamingChatText('');
                            if (onCancelChat) await onCancelChat();
                          }}
                        >
                          <Square size={14} fill="currentColor" aria-hidden="true" />
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="note-send-btn"
                          aria-label={t('質問を送信')}
                          disabled={!spaceChatQuestion.trim()}
                          onClick={() => void handleSpaceAsk()}
                        >
                          <ArrowUp size={18} strokeWidth={2} aria-hidden="true" />
                        </button>
                      )}
                    </div>
                  </div>
                </div>
              </div>
            );
          })()
        ) : (
          <>
        {showOtherDeviceBanner && otherDeviceRecording && (
          <div className="remote-recording-banner" role="status">
            {t('他のデバイスで録音中（{0}）', [otherDeviceRecording.device_name])}
          </div>
        )}
        {/* Header */}
        <header className="note-header">
          <NoteTitleInput
            key={note.id}
            note={note}
            openNoteSeq={openNoteSeq}
            editStateRef={titleEditStateRef}
            onUpdateNote={handleTitleUpdate}
            onFlushNote={onFlushNote}
            onDirtyChange={onTitleDirtyChange}
            registerFlush={registerTitleFlush}
          />

          {/* Metadata Pills */}
          <div className="note-meta-pills">
            <label
              className="note-meta-pill"
              style={{ cursor: 'pointer', position: 'relative' }}
              title={t('日付を変更')}
              onClick={() => {
                (dateInputRef.current as (HTMLInputElement & { showPicker?: () => void }) | null)?.showPicker?.();
              }}
            >
              <Calendar size={15} strokeWidth={1.75} style={{ color: 'var(--text-secondary)' }} aria-hidden="true" />
              <span>{note.created_at ? note.created_at.slice(0, 10).replace(/-/g, '/') : t('日付を選択')}</span>
              <input
                ref={dateInputRef}
                type="date"
                className="note-date-input"
                aria-label={t('ノートの日付')}
                style={{
                  position: 'absolute',
                  opacity: 0,
                  width: '1px',
                  height: '1px',
                  pointerEvents: 'none',
                }}
                value={note.created_at ? note.created_at.slice(0, 10) : ''}
                onChange={(e) => {
                  if (!e.target.value) return;
                  const current = latestNoteRef.current;
                  const timePart = current.created_at.slice(10) || 'T00:00:00.000Z';
                  patchNote(current.id, {
                    created_at: `${e.target.value}${timePart}`,
                    updated_at: new Date().toISOString(),
                  });
                }}
              />
            </label>

            <div ref={folderMenuWrapRef} className="note-meta-pill-wrap">
              <button
                type="button"
                className="note-meta-pill"
                aria-expanded={folderMenuOpen}
                onClick={() => {
                  const next = !folderMenuOpen;
                  closeAllPopovers();
                  setFolderMenuOpen(next);
                }}
              >
                <FolderIcon size={15} strokeWidth={1.75} style={{ color: 'var(--text-secondary)' }} aria-hidden="true" />
                <span>{folderDisplayName}</span>
              </button>

              {folderMenuOpen && folders.length > 0 && (
                <div className="note-popover compact" role="menu" aria-label={t('フォルダ選択')}>
                  <div className="note-popover-header">
                    <span className="note-popover-title">{t('フォルダ選択')}</span>
                    <button
                      type="button"
                      className="btn btn-ghost btn-icon"
                      aria-label={t('閉じる')}
                      onClick={() => setFolderMenuOpen(false)}
                    >
                      <X size={16} strokeWidth={1.75} />
                    </button>
                  </div>
                  {folders.map((f) => (
                    <button
                      key={f.id}
                      type="button"
                      className={`note-sidebar-item ${f.id === note.folder_id ? 'selected' : ''}`}
                      onClick={() => {
                        patchNote(latestNoteRef.current.id, {
                          folder_id: f.id,
                          updated_at: new Date().toISOString(),
                        });
                        setFolderMenuOpen(false);
                      }}
                    >
                      <FolderIcon size={15} strokeWidth={1.75} />
                      <span>{f.id === 'personal' ? t('個人') : t(f.name)}</span>
                    </button>
                  ))}
                  {onSaveFolder && (
                    <div
                      style={{
                        display: 'flex',
                        gap: '4px',
                        padding: '8px 8px 4px',
                        marginTop: '4px',
                        borderTop: '1px solid var(--ns-border-sidebar)',
                      }}
                    >
                      <input
                        type="text"
                        className="input"
                        style={{ height: '28px', fontSize: '12px', flex: 1, minWidth: 0 }}
                        placeholder={t('新しいスペース名')}
                        value={dropdownNewSpaceName}
                        onChange={(e) => setDropdownNewSpaceName(e.target.value)}
                        onKeyDown={async (e) => {
                          if (e.key === 'Enter' && dropdownNewSpaceName.trim()) {
                            e.preventDefault();
                            const targetNoteId = latestNoteRef.current.id;
                            const created: Folder = {
                              id: crypto.randomUUID(),
                              name: dropdownNewSpaceName.trim(),
                              is_shared: false,
                              permission: 'owner',
                            };
                            await onSaveFolder(created);
                            patchNote(targetNoteId, {
                              folder_id: created.id,
                              updated_at: new Date().toISOString(),
                            });
                            setDropdownNewSpaceName('');
                            setFolderMenuOpen(false);
                            notify(t('スペース「{0}」を作成しました', [created.name]));
                          }
                        }}
                      />
                      <button
                        type="button"
                        className="btn btn-secondary"
                        style={{ height: '28px', padding: '0 8px', fontSize: '12px' }}
                        disabled={!dropdownNewSpaceName.trim()}
                        onClick={async () => {
                          if (!dropdownNewSpaceName.trim()) return;
                          const targetNoteId = latestNoteRef.current.id;
                          const created: Folder = {
                            id: crypto.randomUUID(),
                            name: dropdownNewSpaceName.trim(),
                            is_shared: false,
                            permission: 'owner',
                          };
                          await onSaveFolder(created);
                          patchNote(targetNoteId, {
                            folder_id: created.id,
                            updated_at: new Date().toISOString(),
                          });
                          setDropdownNewSpaceName('');
                          setFolderMenuOpen(false);
                          notify(t('スペース「{0}」を作成しました', [created.name]));
                        }}
                      >
                        <Plus size={12} strokeWidth={2} />
                      </button>
                    </div>
                  )}
                </div>
              )}
            </div>


            {suggestedCategory && (
              <div className="category-suggest-pill" role="status">
                <button
                  type="button"
                  onClick={handleApplySuggestedCategory}
                  style={{
                    display: 'inline-flex',
                    alignItems: 'center',
                    gap: '4px',
                    fontWeight: 600,
                    color: 'var(--text-primary)',
                  }}
                >
                  <Sparkles size={13} strokeWidth={1.75} />
                  <span>{t('もしかして：{0}', [suggestedCategory.name])}</span>
                </button>
                <button
                  type="button"
                  aria-label={t('カテゴリ提案を閉じる')}
                  className="note-category-dismiss"
                  onClick={() =>
                    setDismissedSuggestByNote((prev) => ({ ...prev, [note.id]: true }))
                  }
                >
                  <X size={12} />
                </button>
              </div>
            )}

            {phase === 'recording' && (() => {
              const wf = recordingStatus?.waveform ?? [];
              const rms = isExternalRecording ? recordingStatus?.level_rms ?? 0 : localRms;
              const barScales = [0.65, 1.0, 0.85, 0.55].map((scale, idx) => {
                const sample = wf.length > 0 ? wf[(wf.length - 4 + idx + wf.length) % wf.length] ?? rms : rms;
                const normalized = Math.min(1, Math.max(0.15, sample * 2.8 * scale));
                return Number((0.22 + normalized * 0.78).toFixed(2));
              });
              return (
                <div
                  className="note-meta-recording-pill"
                  role="status"
                  aria-label={t('録音中')}
                  title={t('タップして録音を停止')}
                  onClick={handleRecordButtonClick}
                  style={{ cursor: 'pointer' }}
                >
                  <span className="note-meta-recording-dot" aria-hidden="true" />
                  <span className="note-meta-recording-bars" aria-hidden="true">
                    {barScales.map((sy, i) => (
                      <span
                        key={i}
                        className="note-meta-recording-bar"
                        style={{ transform: `scaleY(${sy})` }}
                      />
                    ))}
                  </span>
                  <span className="note-meta-recording-time mono-num">
                    {formatNoteTimer(timerMs)}
                  </span>
                </div>
              );
            })()}

            {phase !== 'recording' && phase !== 'processing' && (() => {
              const isResume =
                phase === 'completed' ||
                effectiveNote.segments.length > 0 ||
                Boolean(effectiveNote.audio_path);
              return (
                <div className="note-meta-record-controls">
                  <button
                    type="button"
                    className={`note-meta-resume-btn ${isResume ? '' : 'note-meta-start-btn'}`.trim()}
                    aria-label={isResume ? t('録音を再開') : t('録音を開始')}
                    disabled={recordingAsrBlocked}
                    title={recordingAsrBlockReason || undefined}
                    onClick={handleRecordButtonClick}
                  >
                    {isResume ? (
                      <Mic size={13} strokeWidth={2} aria-hidden="true" />
                    ) : (
                      <span className="note-meta-start-dot" aria-hidden="true" />
                    )}
                    <span>{isResume ? t('録音再開') : t('録音開始')}</span>
                  </button>
                </div>
              );
            })()}
          </div>


          {inNoteSearchOpen && (
            <div
              role="search"
              aria-label={t('ページ内検索')}
              style={{
                marginTop: '10px',
                display: 'flex',
                alignItems: 'center',
                gap: '8px',
                padding: '8px 12px',
                borderRadius: '10px',
                backgroundColor: 'var(--bg-subtle)',
                border: '1px solid var(--border-subtle)',
                maxWidth: '420px',
              }}
            >
              <Search size={14} strokeWidth={1.75} color="var(--text-muted)" />
              <input
                ref={inNoteSearchInputRef}
                type="text"
                className="input note-inline-search-input"
                style={{ fontSize: '13px', flex: 1, backgroundColor: 'var(--bg-canvas)' }}
                placeholder={t('このノート内を検索 (Ctrl+F)...')}
                value={inNoteSearchQuery}
                onChange={(e) => {
                  setInNoteSearchQuery(e.target.value);
                  setSearchMatchIdx(0);
                }}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault();
                    jumpToSearchMatch(e.shiftKey ? -1 : 1);
                  }
                }}
              />
              {inNoteSearchQuery.trim() && (
                <>
                  <span className="text-muted mono-num shrink-0">
                    {searchMatches.length > 0
                      ? t('{0}/{1}件', [
                          (searchMatchIdx % searchMatches.length) + 1,
                          searchMatches.length,
                        ])
                      : t('0件')}
                  </span>
                  <button
                    type="button"
                    aria-label={t('前の一致へ')}
                    className="btn btn-ghost btn-icon"
                    disabled={searchMatches.length === 0}
                    onClick={() => jumpToSearchMatch(-1)}
                  >
                    <ChevronLeft size={14} />
                  </button>
                  <button
                    type="button"
                    aria-label={t('次の一致へ')}
                    className="btn btn-ghost btn-icon"
                    disabled={searchMatches.length === 0}
                    onClick={() => jumpToSearchMatch(1)}
                  >
                    <ChevronRight size={14} />
                  </button>
                </>
              )}
              <button
                type="button"
                aria-label={t('ページ内検索を閉じる')}
                className="btn btn-ghost btn-icon"
                onClick={() => {
                  setInNoteSearchOpen(false);
                  setInNoteSearchQuery('');
                }}
              >
                <X size={14} />
              </button>
            </div>
          )}
        </header>

        {/* Toolbar */}
        <div className="note-toolbar">
          <div className="note-tablist" role="tablist" aria-label={t('ノート表示切り替え')}>
            <button
              ref={transcriptTabRef}
              type="button"
              role="tab"
              aria-selected={activeTab === 'transcript'}
              className={`note-tab ${activeTab === 'transcript' ? 'active' : ''}`}
              onClick={() => {
                setActiveTab('transcript');
                setHasUnreadTranscript(false);
              }}
              onKeyDown={(e) => handleTabKeyDown(e, 'transcript')}
            >
              <AudioLines size={15} strokeWidth={1.75} aria-hidden="true" />
              <span>{t('文字起こし')}</span>
              {hasUnreadTranscript && (
                <span className="note-tab-unread-dot" aria-label={t('未読の文字起こし')} />
              )}
            </button>

            <button
              ref={summaryTabRef}
              type="button"
              role="tab"
              aria-selected={activeTab === 'summary'}
              className={`note-tab ${activeTab === 'summary' ? 'active' : ''}`}
              onClick={() => setActiveTab('summary')}
              onKeyDown={(e) => handleTabKeyDown(e, 'summary')}
            >
              <Sparkles size={15} strokeWidth={1.75} aria-hidden="true" />
              <span>{t('要約')}</span>
            </button>

            <button
              ref={memoTabRef}
              type="button"
              role="tab"
              aria-selected={activeTab === 'memo'}
              className={`note-tab ${activeTab === 'memo' ? 'active' : ''}`}
              onClick={() => setActiveTab('memo')}
              onKeyDown={(e) => handleTabKeyDown(e, 'memo')}
            >
              <List size={15} strokeWidth={1.75} aria-hidden="true" />
              <span>{t('メモ')}</span>
            </button>
          </div>

          <div className="note-toolbar-right">
            {/* Share Pill (portaled next to topbar search button when available) */}
            {(() => {
              const shareControl = (
                <div ref={shareWrapRef} className="note-share-wrap">
                  <div className="note-share-pill">
                    <button
                      type="button"
                      className="note-share-action"
                      aria-expanded={shareOpen}
                      aria-label={t('共有')}
                      title={t('共有')}
                      onClick={() => {
                        const next = !shareOpen;
                        closeAllPopovers();
                        setShareOpen(next);
                      }}
                    >
                      <Upload size={15} strokeWidth={1.75} aria-hidden="true" />
                    </button>
                  </div>

              {shareOpen && (
                <div className="note-popover right" role="dialog" aria-label={t('共有オプション')}>
                  <div className="note-popover-header">
                    <span className="note-popover-title">{t('共有オプション')}</span>
                    <button
                      type="button"
                      className="btn btn-ghost btn-icon"
                      aria-label={t('閉じる')}
                      onClick={() => setShareOpen(false)}
                    >
                      <X size={16} strokeWidth={1.75} />
                    </button>
                  </div>
                  <button
                    type="button"
                    className="note-sidebar-item"
                    onClick={handleCopyMarkdown}
                  >
                    <Copy size={15} strokeWidth={1.75} />
                    <span>{t('Markdown形式でコピー')}</span>
                  </button>
                  <button
                    type="button"
                    className="note-sidebar-item"
                    onClick={() => void handleCopyFormat('slack', t('Slack共有フォーマット'))}
                  >
                    <Copy size={15} strokeWidth={1.75} />
                    <span>{t('Slack投稿形式でコピー')}</span>
                  </button>
                  <button
                    type="button"
                    className="note-sidebar-item"
                    onClick={() => void handleCopyFormat('line', t('LINE・メール用テキスト'))}
                  >
                    <Copy size={15} strokeWidth={1.75} />
                    <span>{t('LINE・メール用でコピー')}</span>
                  </button>
                  <button
                    type="button"
                    className="note-sidebar-item"
                    onClick={async () => {
                      try {
                        await onPastePrepare(formatNoteForCopy(effectiveNote, settings.copy_format || 'markdown'));
                        setShareOpen(false);
                      } catch (err) {
                        notify(err instanceof Error ? err.message : String(err));
                      }
                    }}
                  >
                    <ClipboardPaste size={15} strokeWidth={1.75} />
                    <span>{t('貼り付け準備')}</span>
                  </button>
                  <button
                    type="button"
                    className="note-sidebar-item"
                    onClick={async () => {
                      try {
                        await onShareSlack(note.id);
                        notify(t('Slack に送信しました'));
                        setShareOpen(false);
                      } catch (err) {
                        notify(err instanceof Error ? err.message : String(err));
                      }
                    }}
                  >
                    <Send size={15} strokeWidth={1.75} />
                    <span>{t('Slack に共有')}</span>
                  </button>
                  <button
                    type="button"
                    className="note-sidebar-item"
                    onClick={async () => {
                      try {
                        await onSendWebhook(note.id);
                        notify(t('Webhook を送信しました'));
                        setShareOpen(false);
                      } catch (err) {
                        notify(err instanceof Error ? err.message : String(err));
                      }
                    }}
                  >
                    <Link2 size={15} strokeWidth={1.75} />
                    <span>{t('Webhook 送信')}</span>
                  </button>
                  {isTauriRuntime() && (
                    <>
                      {(['github', 'linear', 'jira'] as const)
                        .filter((p) => {
                          if (p === 'github') return Boolean(settings.github_repo?.trim());
                          if (p === 'linear') return Boolean(settings.linear_team_id?.trim());
                          return Boolean(settings.jira_project_key?.trim());
                        })
                        .map((provider) => (
                          <button
                            key={provider}
                            type="button"
                            className="note-sidebar-item"
                            onClick={async () => {
                              try {
                                const firstAction = effectiveNote.action_items[0]?.text;
                                const issueTitle = firstAction
                                  ? `[${effectiveNote.title || t('会議')}] ${firstAction}`
                                  : effectiveNote.title || t('無題のノート');
                                const issueBody = [
                                  effectiveNote.summary ? `## ${t('要約')}\n${effectiveNote.summary}` : '',
                                  effectiveNote.action_items.length > 0
                                    ? `## ${t('アクション項目')}\n${effectiveNote.action_items.map((a) => `- [${a.done ? 'x' : ' '}] ${a.text}`).join('\n')}`
                                    : '',
                                ]
                                  .filter(Boolean)
                                  .join('\n\n');
                                const res = await apiCreateIssueFromAction(provider, issueTitle, issueBody);
                                notify(t('{0} Issue {1} を起票しました', [res.provider.toUpperCase(), res.key]));
                                setShareOpen(false);
                              } catch (e) {
                                notify(e instanceof Error ? e.message : String(e));
                              }
                            }}
                          >
                            <GitMerge size={15} strokeWidth={1.75} />
                            <span>
                              {provider === 'github'
                                ? t('GitHub Issue 起票')
                                : provider === 'linear'
                                  ? t('Linear Issue 起票')
                                  : t('Jira Task 起票')}
                            </span>
                          </button>
                        ))}
                    </>
                  )}
                </div>
              )}
                </div>
              );
              const topbarShareSlot =
                typeof document !== 'undefined' ? document.getElementById('topbar-share-slot') : null;
              return topbarShareSlot ? createPortal(shareControl, topbarShareSlot) : shareControl;
            })()}

            {/* モバイル: 詳細・共有メニュー（スペース一覧は左上の見出しから開く） */}
          </div>
        </div>

        {/* Status Toast / Errors / Fallback / Silent Mic Warning */}
        {isRecording && recordingStatus?.state !== 'error' && recordingStatus?.fallback_reason && (
          <div
            role="status"
            style={{
              marginTop: '8px',
              display: 'inline-flex',
              alignItems: 'center',
              gap: '8px',
              padding: '4px 12px',
              borderRadius: '999px',
              backgroundColor: 'var(--warning-bg)',
              color: 'var(--warning)',
              border: '1px solid var(--warning-border)',
              fontSize: '12px',
              fontWeight: 500,
              alignSelf: 'flex-start',
            }}
          >
            <AlertTriangle size={14} strokeWidth={1.75} aria-hidden="true" />
            <span>
              {formatSourceFallbackMessage(
                recordingStatus.fallback_reason,
                recordingStatus.fallback_detail
              )}
            </span>
          </div>
        )}

        {isRecording && recordingStatus?.is_silent_warning && (
          <div
            role="status"
            style={{
              marginTop: '8px',
              display: 'inline-flex',
              alignItems: 'center',
              gap: '8px',
              padding: '4px 12px',
              borderRadius: '999px',
              backgroundColor: 'var(--warning-bg)',
              color: 'var(--warning)',
              fontSize: '12px',
              fontWeight: 500,
              alignSelf: 'flex-start',
            }}
          >
            {t('音声が入力されていません（マイクまたは録音ソースを確認してください）')}
          </div>
        )}

        {toast && (
          <div className="note-toast" role="status" aria-live="polite">
            <Check size={14} strokeWidth={2} aria-hidden="true" />
            <span>{toast}</span>
          </div>
        )}

        {note.storage_mode === 'cloud_only' && (viewerLoading || viewerError) && (
          <div
            role={viewerError ? 'alert' : 'status'}
            style={{
              marginTop: '12px',
              display: 'flex',
              alignItems: 'center',
              gap: '8px',
              padding: '8px 12px',
              borderRadius: '10px',
              backgroundColor: viewerError ? 'var(--danger-bg)' : 'var(--ns-surface-pill)',
              border: '1px solid var(--ns-border-pill)',
              fontSize: '12.5px',
              color: viewerError ? 'var(--danger)' : 'var(--ns-text-secondary)',
            }}
          >
            {viewerLoading && <span>{t('クラウドから読み込み中...')}</span>}
            {viewerError && <span>{t('読み込み失敗: {0}', [viewerError])}</span>}
          </div>
        )}

        {isProcessing && (
          <div
            role="status"
            style={{
              marginTop: '12px',
              padding: '12px 16px',
              borderRadius: '10px',
              backgroundColor: 'var(--bg-subtle)',
              border: '1px solid var(--border-subtle)',
              display: 'flex',
              flexDirection: 'column',
              gap: '8px',
            }}
          >
            <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', fontSize: '12.5px' }}>
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: '8px', fontWeight: 500 }}>
                <Loader2 size={14} strokeWidth={2} className="spin" />
                {transcribeProgress && transcribeProgress.note_id === note.id
                  ? transcribeProgress.label
                  : t('文字起こし処理中...')}
              </span>
              {transcribeProgress && transcribeProgress.note_id === note.id && (
                <span className="mono-num text-muted">{transcribeProgress.progress}%</span>
              )}
            </div>
            <div
              style={{
                width: '100%',
                height: '4px',
                borderRadius: '999px',
                backgroundColor: 'var(--border-subtle)',
                overflow: 'hidden',
              }}
            >
              <div
                style={{
                  width:
                    transcribeProgress && transcribeProgress.note_id === note.id
                      ? `${Math.max(8, transcribeProgress.progress)}%`
                      : '45%',
                  height: '100%',
                  backgroundColor: 'var(--accent)',
                  transition: 'width 0.25s ease',
                }}
              />
            </div>
          </div>
        )}

        {transcribeError && (
          <div
            style={{
              marginTop: '10px',
              fontSize: '13.5px',
              color: 'var(--danger)',
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: '12px',
              flexWrap: 'wrap',
            }}
          >
            <span>{transcribeError}</span>
            <div style={{ display: 'inline-flex', alignItems: 'center', gap: '8px' }}>
              {effectiveNote.audio_path && onRetranscribeNote && !isRecording && !isProcessing && (
                <button
                  type="button"
                  className="btn btn-secondary"
                  style={{ height: '28px', fontSize: '12px' }}
                  onClick={() => void onRetranscribeNote(note.id)}
                >
                  {t('再文字起こし')}
                </button>
              )}
              <button
                type="button"
                className="btn btn-ghost"
                style={{ height: '28px', fontSize: '12px' }}
                onClick={onGoSettings}
              >
                {t('設定を開く')}
              </button>
            </div>
          </div>
        )}

        {/* Body (Scrollable, flex: 1, min-height: 0) */}
        <div className="note-body-area">
          <div
            ref={scrollRef}
            className="note-body-scroll"
            onScroll={handleScroll}
          >
            {activeTab === 'transcript' && (
              <div aria-live="polite" aria-relevant="additions" style={{ display: 'flex', flexDirection: 'column', gap: '12px' }}>
                {displayedSegments.length > 0 && (
                  <div className="note-transcript-toolbar">
                    <div ref={exportWrapRef} className="note-export-wrap">
                          <button
                            type="button"
                            className="btn btn-ghost btn-sm"
                            aria-expanded={exportMenuOpen}
                            aria-haspopup="menu"
                            aria-label={t('文字起こしをエクスポート')}
                            onClick={() => {
                              const next = !exportMenuOpen;
                              closeAllPopovers();
                              setExportMenuOpen(next);
                            }}
                          >
                            <Download size={13} strokeWidth={1.75} aria-hidden="true" />
                            <span>{t('エクスポート')}</span>
                            <ChevronDown size={12} strokeWidth={1.75} aria-hidden="true" />
                          </button>
                          {exportMenuOpen && (
                            <div
                              className="note-popover right compact"
                              role="menu"
                              aria-label={t('文字起こしをエクスポート')}
                            >
                              <div className="note-popover-header">
                                <span className="note-popover-title">{t('文字起こしをエクスポート')}</span>
                                <button
                                  type="button"
                                  className="btn btn-ghost btn-icon"
                                  aria-label={t('閉じる')}
                                  onClick={() => setExportMenuOpen(false)}
                                >
                                  <X size={16} strokeWidth={1.75} />
                                </button>
                              </div>
                              {(
                                [
                                  { fmt: 'srt', label: t('SRT 字幕 (.srt)') },
                                  { fmt: 'vtt', label: t('WebVTT 字幕 (.vtt)') },
                                  { fmt: 'txt', label: t('テキスト (.txt)') },
                                  { fmt: 'md', label: t('Markdown (.md)') },
                                ] as const
                              ).map(({ fmt, label }) => (
                                <button
                                  key={fmt}
                                  type="button"
                                  role="menuitem"
                                  className="note-sidebar-item"
                                  onClick={() => {
                                    exportTranscriptAs(fmt);
                                    setExportMenuOpen(false);
                                  }}
                                >
                                  <Download size={14} strokeWidth={1.75} aria-hidden="true" />
                                  <span>{label}</span>
                                </button>
                              ))}
                            </div>
                          )}
                        </div>
                  </div>
                )}

                {displayedSegments.length === 0 ? (
                  <div className="note-empty-state" style={{ display: 'flex', flexDirection: 'column', alignItems: 'center', gap: '12px' }}>
                    <span>{isProcessing ? t('文字起こし処理中...') : t('まだ文字起こしがありません')}</span>
                    {!isRecording && !isProcessing && effectiveNote.audio_path && onRetranscribeNote && (
                      <button
                        type="button"
                        className="btn btn-secondary"
                        style={{ height: '32px', fontSize: '13px' }}
                        onClick={() => void onRetranscribeNote(note.id)}
                      >
                        {t('録音音声から文字起こしを実行')}
                      </button>
                    )}
                  </div>
                ) : (
                  <NoteTranscriptPanel
                    segments={displayedSegments}
                    isRecording={isRecording}
                    isCompleted={phase === 'completed'}
                    onAddDictionaryTerm={onAddDictionaryTerm}
                    onNotify={notify}
                    highlightSearchText={highlightSearchText}
                  />
                )}
              </div>
            )}

            {activeTab === 'summary' && (
              <NoteSummaryPanel
                note={note}
                effectiveNote={effectiveNote}
                cloudContentStatus={cloudContentStatus}
                cloudContentError={viewerError}
                summaryPresets={summaryPresets}
                selectedTemplateId={selectedTemplateId}
                setSelectedTemplateId={setSelectedTemplateId}
                suggestedPresetId={suggestedPresetId}
                historyOpen={historyOpen}
                setHistoryOpen={setHistoryOpen}
                compareRevisionId={compareRevisionId}
                setCompareRevisionId={setCompareRevisionId}
                isSummarizing={isSummarizingThisNote}
                onRunSummarize={handleRunSummarize}
                llmConfigured={llmConfigured}
                onUpdateNote={onUpdateNote}
                onRestoreSummary={handleRestoreSummary}
                onNotify={notify}
                aiError={aiError}
                onGoSettings={onGoSettings}
              />
            )}

            {activeTab === 'memo' && (
              <NoteMemoPanel
                memoEditorRef={memoEditorRef}
                applyMemoCommand={applyMemoCommand}
                saveMemoHtml={saveMemoHtml}
                onFlush={onFlushNote}
              />
            )}
          </div>

          {activeTab === 'transcript' && isRecording && !isAtBottom && displayedSegments.length > 0 && (
            <button
              type="button"
              className="note-jump-latest"
              onClick={scrollToLatest}
            >
              <ArrowDown size={13} strokeWidth={1.75} aria-hidden="true" />
              <span>{t('最新↓')}</span>
            </button>
          )}
        </div>

        {/* Bottom Question Input + Generate Summary Button (popup when transcript exists & summary empty) */}
        <div className="note-composer-wrap">
          {(() => {
            const hasTranscript =
              effectiveNote.segments.some((s) => s.text.trim().length > 0) ||
              externalLiveSegments.some((s) => s.text.trim().length > 0);
            const showSummarizeBtn = !effectiveNote.summary.trim() && hasTranscript;
            if (!showSummarizeBtn || chatPopupOpen) return null;
            return (
              <div className="note-summary-prompt-bar has-action">
                {showSummarizeBtn && (
                  <div className="note-summary-popup-row" style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
                    <select
                      aria-label={t('要約テンプレート選択')}
                      className="input"
                      style={{ width: '148px', minHeight: '32px', fontSize: '12px', padding: '4px 8px' }}
                      value={selectedTemplateId}
                      onChange={(e) => setSelectedTemplateId(e.target.value)}
                    >
                      {summaryPresets.map((preset) => (
                        <option key={preset.id} value={preset.id}>
                          {preset.name}
                        </option>
                      ))}
                    </select>
                    <button
                      type="button"
                      className="btn btn-secondary"
                      disabled={!llmConfigured || isSummarizingThisNote}
                      onClick={handleRunSummarize}
                    >
                      <Sparkles size={14} strokeWidth={1.75} />
                      {isSummarizingThisNote ? t('要約を生成中...') : t('要約を生成')}
                    </button>
                  </div>
                )}
              </div>
            );
          })()}
          <div ref={composerUnifiedRef} className="note-composer-unified">
            {renderChatPopup(`note:${note.id}`, isAskingThisNote, false)}
            <div className={`note-composer-box ${chatPopupOpen ? 'popup-open' : ''}`}>
              <textarea
                aria-label={t('ノートについて何でも質問')}
                className="note-composer-input"
                rows={1}
                placeholder={t('ノートについて何でも質問')}
                value={question}
                onClick={() => setChatPopupOpen(true)}
                onFocus={() => setChatPopupOpen(true)}
                onChange={(e) => setQuestion(e.target.value)}
                onKeyDown={handleQuestionKeyDown}
              />
              {isAskingThisNote ? (
                <button
                  type="button"
                  className="note-send-btn"
                  aria-label={t('送信を中止')}
                  title={t('処理を中止')}
                  onClick={async () => {
                    chatReqSeqRef.current += 1;
                    setAskingByNote((prev) => ({ ...prev, [note.id]: false }));
                    setStreamingChatText('');
                    if (onCancelChat) await onCancelChat();
                  }}
                >
                  <Square size={14} fill="currentColor" aria-hidden="true" />
                </button>
              ) : (
                <button
                  type="button"
                  className="note-send-btn"
                  aria-label={t('質問を送信')}
                  disabled={!question.trim()}
                  onClick={handleAskQuestion}
                >
                  <ArrowUp size={18} strokeWidth={2} aria-hidden="true" />
                </button>
              )}
            </div>
          </div>
        </div>
        </>
        )}
      </div>

      {/* Mobile Popover Backdrop */}
      {anyPopoverOpen && (
        <div
          className="note-popover-backdrop"
          aria-hidden="true"
          onClick={closeAllPopovers}
        />
      )}

      {noteContextMenu && (
        <div
          className="context-menu"
          role="menu"
          style={{ left: `${noteContextMenu.x}px`, top: `${noteContextMenu.y}px` }}
          onClick={(e) => e.stopPropagation()}
        >
          <button
            type="button"
            className="context-menu-item"
            role="menuitem"
            onClick={() => {
              const id = noteContextMenu.noteId;
              setNoteContextMenu(null);
              setViewingFolderId(null);
              onSelectNote?.(id);
            }}
          >
            <FileText size={14} strokeWidth={1.5} />
            <span>{t('開く')}</span>
          </button>
          {onDeleteNote && (
            <button
              type="button"
              className="context-menu-item danger"
              role="menuitem"
              onClick={async () => {
                const id = noteContextMenu.noteId;
                setNoteContextMenu(null);
                const ok = await confirmDeleteDialog(
                  t('このノートを削除しますか？'),
                  t('削除したノートは元に戻せません。')
                );
                if (!ok) return;
                await onDeleteNote(id);
              }}
            >
              <Trash2 size={14} strokeWidth={1.5} />
              <span>{t('削除')}</span>
            </button>
          )}
        </div>
      )}
    </div>
  );
};
