import type React from 'react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AppDataSnapshot,
  AppSettings,
  AsrModelInfo,
  AudioCaptureCapabilities,
  AudioSourceMode,
  Note,
  RecordingStatus,
  TranscriptSegment,
} from '../types';
import {
  apiCopyAndPreparePaste,
  apiGetDeviceIdentity,
  apiPauseRecording,
  apiResumeRecording,
  apiSaveNote,
  apiSaveSettings,
  apiStartRecording,
  apiStopRecording,
  apiSwitchRecordingSource,
  apiTranscribeRecording,
  apiTranscribeUploadedAudio,
  apiTranscribeUploadedUrl,
  isTauriRuntime,
} from '../lib/tauri';
import { createEmptyNote, sanitizeUserErrorText } from '../lib/format';
import { formatSourceFallbackMessage } from '../lib/audioSourceFallback';
import { getRecordingAsrBlockReason } from '../lib/recordingAsr';
import { t } from '../i18n';
import { useTauriEvent } from '../lib/tauriEvents';
import { NoteTitleFlushOptions } from '../components/note-editor/NoteTitleInput';
import { INITIAL_RECORDING_STATUS, NavView } from '../app/constants';

export interface UseRecordingLifecycleOptions {
  snapshot: AppDataSnapshot;
  snapshotRef: React.MutableRefObject<AppDataSnapshot>;
  settingsRef: React.MutableRefObject<AppSettings>;
  setSnapshot: React.Dispatch<React.SetStateAction<AppDataSnapshot>>;
  models: AsrModelInfo[];
  activeNote: Note | null;
  activeNoteId: string | null;
  activeNoteIdRef: React.MutableRefObject<string | null>;
  setActiveNoteId: React.Dispatch<React.SetStateAction<string | null>>;
  recordingSpaceId: string;
  audioCaptureCaps: AudioCaptureCapabilities;
  android: boolean;
  setView: React.Dispatch<React.SetStateAction<NavView>>;
  setSettingsOpen: React.Dispatch<React.SetStateAction<boolean>>;
  setBannerMessage: (message: string | null, tone?: 'info' | 'error') => void;
  mergePreservingBusyNotes: (
    prev: AppDataSnapshot,
    incoming: AppDataSnapshot,
    excludeFinalizingId?: string
  ) => AppDataSnapshot;
  flushPendingTitles: (noteId?: string, options?: NoteTitleFlushOptions) => Promise<void>;
  flushPendingNote: (noteId?: string) => Promise<boolean>;
  flushLiveManualNotes: () => void;
  liveManualNotesRef: React.MutableRefObject<string>;
  liveManualNotesDirtyRef: React.MutableRefObject<boolean>;
  liveManualNotesTimerRef: React.MutableRefObject<ReturnType<typeof setTimeout> | null>;
  recordingBaseManualNotesRef: React.MutableRefObject<string>;
  recordingNoteIdRef: React.MutableRefObject<string | null>;
  finalizingNoteIdsRef: React.MutableRefObject<Set<string>>;
  runAutoSummarize: (note: Note, settingsOverride?: AppSettings) => Promise<void>;
  refreshAll: () => Promise<void>;
}

export function useRecordingLifecycle({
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
}: UseRecordingLifecycleOptions) {
  const resumingPendingRef = useRef(false);
  const realtimeWasUsedRef = useRef(false);
  const recordingHadExistingContentRef = useRef(false);
  const [sourceMode, setSourceMode] = useState<AudioSourceMode>('mic');
  const [selectedDeviceId, setSelectedDeviceId] = useState('');
  const [recStatus, setRecStatus] = useState<RecordingStatus>(INITIAL_RECORDING_STATUS);
  const [liveManualNotes, setLiveManualNotes] = useState('');
  const [liveSegments, setLiveSegments] = useState<TranscriptSegment[]>([]);
  const liveSegmentsRef = useRef<TranscriptSegment[]>(liveSegments);
  liveSegmentsRef.current = liveSegments;
  const [recordingNoteId, setRecordingNoteId] = useState<string | null>(null);
  recordingNoteIdRef.current = recordingNoteId;
  liveManualNotesRef.current = liveManualNotes;
  const [localDeviceId, setLocalDeviceId] = useState<string | null>(null);
  const voiceTypingRef = useRef(false);
  const recStateRef = useRef(recStatus.state);
  recStateRef.current = recStatus.state;
  const startRecordingRef = useRef<(voiceTyping?: boolean) => Promise<void>>(async () => {});
  const stopAndFinishRef = useRef<() => Promise<void>>(async () => {});
  const [transcribing, setTranscribing] = useState(false);
  const [transcribingNoteId, setTranscribingNoteId] = useState<string | null>(null);
  const transcribingNoteIdRef = useRef<string | null>(null);
  transcribingNoteIdRef.current = transcribingNoteId;
  const [transcribeProgress, setTranscribeProgress] = useState<{
    note_id: string;
    progress: number;
    label: string;
  } | null>(null);
  const [transcribeError, setTranscribeError] = useState<string | null>(null);
  const [recordingStartError, setRecordingStartError] = useState<string | null>(null);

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
      const pending = snapshotRef.current.notes.filter(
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
  }, [finalizingNoteIdsRef, pendingTranscribeKey, refreshAll, snapshotRef]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    void apiGetDeviceIdentity()
      .then((identity) => setLocalDeviceId(identity.device_id))
      .catch(() => {});
  }, []);

  const lastFallbackNoticeRef = useRef<string | null>(null);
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
    [
      maybeShowFallbackNotice,
      mergePreservingBusyNotes,
      setBannerMessage,
      setSnapshot,
      settingsRef,
      systemAudioDisabled,
    ]
  );

  const handleSelectMicDevice = useCallback(
    (deviceId: string) => {
      setSelectedDeviceId(deviceId);
      const settings = {
        ...settingsRef.current,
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
    },
    [mergePreservingBusyNotes, setBannerMessage, setSnapshot, settingsRef]
  );

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let cancelled = false;
    let unlistenLiveSeg: (() => void) | undefined;
    let unlistenLiveErr: (() => void) | undefined;
    let unlistenTranscribeProg: (() => void) | undefined;

    void import('@tauri-apps/api/event').then(async ({ listen }) => {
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
            if (
              transcribingNoteIdRef.current &&
              ev.payload.note_id &&
              ev.payload.note_id !== transcribingNoteIdRef.current
            ) {
              return;
            }
            setTranscribeProgress(ev.payload.progress >= 100 ? null : ev.payload);
          }
        }
      );
      if (cancelled) {
        f3();
        f4();
        f5();
      } else {
        unlistenLiveSeg = f3;
        unlistenLiveErr = f4;
        unlistenTranscribeProg = f5;
      }
    });
    return () => {
      cancelled = true;
      unlistenLiveSeg?.();
      unlistenLiveErr?.();
      unlistenTranscribeProg?.();
    };
  }, [recordingNoteIdRef, setSnapshot]);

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
  }, [maybeShowFallbackNotice, recordingNoteIdRef]);

  const recordingAsrBlockReason = useMemo(
    () => getRecordingAsrBlockReason(snapshot.settings, models),
    [snapshot.settings, models]
  );
  const canStartRecording = !recordingAsrBlockReason;

  const ensureRecordingAsrReady = () => {
    if (!isTauriRuntime()) return true;
    const error = getRecordingAsrBlockReason(snapshot.settings, models);
    setRecordingStartError(error);
    if (error) setSettingsOpen(true);
    return !error;
  };

  const startRecordingInFlightRef = useRef(false);
  const startRecordingInNoteInFlightRef = useRef(false);

  const handleStartRecording = async (voiceTyping = false) => {
    if (startRecordingInFlightRef.current || startRecordingInNoteInFlightRef.current) return;
    if (!ensureRecordingAsrReady()) return;
    startRecordingInFlightRef.current = true;
    try {
      voiceTypingRef.current = voiceTyping;
      recordingHadExistingContentRef.current = false;
      setTranscribeProgress(null);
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
      setTranscribeProgress(null);
      setTranscribeError(null);
      setLiveSegments([]);
      const resolvedNote = targetNote ?? activeNote;
      const resolvedNoteId = resolvedNote?.id || activeNoteId;
      recordingHadExistingContentRef.current = Boolean(
        (resolvedNote?.segments.length ?? 0) > 0 || resolvedNote?.audio_path?.trim()
      );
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
        recordingHadExistingContentRef.current = false;
        setRecordingNoteId(null);
      }
      setBannerMessage(sanitizeUserErrorText(e), 'error');
    } finally {
      startRecordingInNoteInFlightRef.current = false;
    }
  };

  const handleStartRecordingWithTitle = async (title: string) => {
    if (!ensureRecordingAsrReady()) return;
    recordingHadExistingContentRef.current = false;
    setTranscribeProgress(null);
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
  };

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
    const hadExistingContent = recordingHadExistingContentRef.current;
    recordingHadExistingContentRef.current = false;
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
        transcribingNoteIdRef.current = targetNote.id;
        setTranscribingNoteId(targetNote.id);
        setTranscribeProgress(null);
        setTranscribing(true);
        setTranscribeError(null);
        let noteForAutoSummary: Note | null = null;
        let settingsForAutoSummary: AppSettings | undefined;
        try {
          const updatedNote = await apiTranscribeRecording(
            finalStatus.temp_wav_path,
            targetNote.id,
            hadExistingContent,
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
          transcribingNoteIdRef.current = null;
          setTranscribingNoteId(null);
          setTranscribeProgress(null);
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
    transcribingNoteIdRef.current = noteId;
    setTranscribingNoteId(noteId);
    setTranscribeProgress(null);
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
      transcribingNoteIdRef.current = null;
      setTranscribingNoteId(null);
      setTranscribeProgress(null);
      setTranscribing(false);
    }
    if (completedNote) {
      await runAutoSummarize(completedNote);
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
    transcribingNoteIdRef.current = newNote.id;
    setTranscribingNoteId(newNote.id);
    setTranscribeProgress(null);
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
      transcribingNoteIdRef.current = null;
      setTranscribingNoteId(null);
      setTranscribeProgress(null);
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
    transcribingNoteIdRef.current = newNote.id;
    setTranscribingNoteId(newNote.id);
    setTranscribeProgress(null);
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
      transcribingNoteIdRef.current = null;
      setTranscribingNoteId(null);
      setTranscribeProgress(null);
      setTranscribing(false);
    }
    if (completedNote) {
      await runAutoSummarize(completedNote, nextSnap.settings);
    }
  };

  const handleChangeLiveManualNotes = useCallback(
    (val: string) => {
      setLiveManualNotes(val);
      liveManualNotesRef.current = val;
      liveManualNotesDirtyRef.current = true;
      if (liveManualNotesTimerRef.current) clearTimeout(liveManualNotesTimerRef.current);
      liveManualNotesTimerRef.current = setTimeout(() => {
        flushLiveManualNotes();
      }, 600);
    },
    [flushLiveManualNotes, liveManualNotesDirtyRef, liveManualNotesRef, liveManualNotesTimerRef]
  );

  const pauseRecording = useCallback(async () => {
    if (isTauriRuntime()) setRecStatus(await apiPauseRecording());
  }, []);

  const resumeRecording = useCallback(async () => {
    if (isTauriRuntime()) {
      const st = await apiResumeRecording();
      setRecStatus(st);
      maybeShowFallbackNotice(st);
    }
  }, [maybeShowFallbackNotice]);

  return {
    recStatus,
    liveManualNotes,
    liveSegments,
    recordingNoteId,
    sourceMode,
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
  };
}
