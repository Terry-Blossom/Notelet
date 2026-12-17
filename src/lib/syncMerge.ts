import { ActionItem, AppDataSnapshot, Folder, Note, SummaryRevision } from '../types';

function timestampMs(value: string | null | undefined): number {
  const parsed = Date.parse(value || '');
  return Number.isFinite(parsed) ? parsed : 0;
}

function stringArrayEqual(a: string[] | undefined, b: string[] | undefined): boolean {
  const left = a ?? [];
  const right = b ?? [];
  if (left === right) return true;
  if (left.length !== right.length) return false;
  for (let i = 0; i < left.length; i++) {
    if (left[i] !== right[i]) return false;
  }
  return true;
}

function actionItemsEqual(a: ActionItem[] | undefined, b: ActionItem[] | undefined): boolean {
  const left = a ?? [];
  const right = b ?? [];
  if (left === right) return true;
  if (left.length !== right.length) return false;
  for (let i = 0; i < left.length; i++) {
    const l = left[i];
    const r = right[i];
    if (l.id !== r.id || l.text !== r.text || l.assignee !== r.assignee || l.done !== r.done) {
      return false;
    }
  }
  return true;
}

function summaryHistoryEqual(
  a: SummaryRevision[] | undefined,
  b: SummaryRevision[] | undefined
): boolean {
  const left = a ?? [];
  const right = b ?? [];
  if (left === right) return true;
  if (left.length !== right.length) return false;
  for (let i = 0; i < left.length; i++) {
    const l = left[i];
    const r = right[i];
    if (
      l.id !== r.id ||
      l.created_at !== r.created_at ||
      l.model_label !== r.model_label ||
      l.summary !== r.summary
    ) {
      return false;
    }
  }
  return true;
}

function remoteRecordingEqual(
  a: Note['remote_recording'],
  b: Note['remote_recording']
): boolean {
  const left = a ?? null;
  const right = b ?? null;
  if (left === right) return true;
  if (!left || !right) return false;
  return (
    left.device_id === right.device_id &&
    left.device_name === right.device_name &&
    left.note_id === right.note_id &&
    left.heartbeat_at === right.heartbeat_at
  );
}

function foldersEqual(a: Folder[], b: Folder[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    const left = a[i];
    const right = b[i];
    if (
      left.id !== right.id ||
      left.name !== right.name ||
      left.is_shared !== right.is_shared ||
      left.permission !== right.permission
    ) {
      return false;
    }
  }
  return true;
}

function segmentsEqual(
  a: Note['segments'] | undefined,
  b: Note['segments'] | undefined
): boolean {
  const left = a ?? [];
  const right = b ?? [];
  if (left === right) return true;
  if (left.length !== right.length) return false;
  for (let i = 0; i < left.length; i++) {
    const l = left[i];
    const r = right[i];
    if (
      l.id !== r.id ||
      l.start_ms !== r.start_ms ||
      l.end_ms !== r.end_ms ||
      l.speaker !== r.speaker ||
      l.text !== r.text
    ) {
      return false;
    }
  }
  return true;
}

export function syncedContentChanged(prev: Note, next: Note): boolean {
  return (
    prev.title !== next.title ||
    prev.created_at !== next.created_at ||
    prev.folder_id !== next.folder_id ||
    prev.summary !== next.summary ||
    prev.manual_notes !== next.manual_notes ||
    (prev.duration_sec ?? 0) !== (next.duration_sec ?? 0) ||
    (prev.language ?? '') !== (next.language ?? '') ||
    (prev.imported_notion_page_id ?? null) !== (next.imported_notion_page_id ?? null) ||
    !stringArrayEqual(prev.tags, next.tags) ||
    !stringArrayEqual(prev.participants, next.participants) ||
    !stringArrayEqual(prev.decisions, next.decisions) ||
    !actionItemsEqual(prev.action_items, next.action_items) ||
    (prev.follow_up_draft ?? '') !== (next.follow_up_draft ?? '') ||
    Boolean(prev.pinned) !== Boolean(next.pinned) ||
    !summaryHistoryEqual(prev.summary_history, next.summary_history) ||
    !segmentsEqual(prev.segments, next.segments)
  );
}

export function mergeSyncedSnapshot(
  prev: AppDataSnapshot,
  incoming: AppDataSnapshot,
  pendingNoteIds?: Set<string>
): AppDataSnapshot {
  const incomingById = new Map(incoming.notes.map((n) => [n.id, n]));
  let changed = false;
  const mapped = prev.notes.map((note) => {
    if (pendingNoteIds?.has(note.id)) return note;
    const next = incomingById.get(note.id);
    if (!next) return note;
    const localUpdatedMs = timestampMs(note.updated_at);
    const incomingUpdatedMs = timestampMs(next.updated_at);
    if (localUpdatedMs > incomingUpdatedMs) return note;
    const prevSync = note.sync ?? { status: 'local' as const, last_synced_at: null, error: null };
    const nextSync = next.sync ?? { status: 'local' as const, last_synced_at: null, error: null };
    if (
      localUpdatedMs === incomingUpdatedMs &&
      prevSync.status === 'pending' &&
      (syncedContentChanged(note, next) || nextSync.status !== 'synced')
    ) {
      return note;
    }
    const incomingSyncNewer =
      (nextSync.status === 'synced' && prevSync.status !== 'synced') ||
      timestampMs(nextSync.last_synced_at) > timestampMs(prevSync.last_synced_at) ||
      (nextSync.status === 'failed' && prevSync.status !== 'synced' && nextSync.error !== prevSync.error);
    const syncChanged =
      incomingSyncNewer &&
      (nextSync.status !== prevSync.status ||
        nextSync.last_synced_at !== prevSync.last_synced_at ||
        nextSync.error !== prevSync.error);
    const remoteRecordingChanged = !remoteRecordingEqual(
      note.remote_recording,
      next.remote_recording
    );
    if (
      incomingUpdatedMs !== localUpdatedMs ||
      syncedContentChanged(note, next) ||
      next.storage_mode !== note.storage_mode ||
      syncChanged ||
      remoteRecordingChanged
    ) {
      changed = true;
      if (note.segments.length > 0 && next.segments.length === 0 && next.storage_mode !== 'cloud_only') {
        return { ...next, segments: note.segments };
      }
      return next;
    }
    return note;
  });
  const deletedById = new Map(
    (incoming.deleted_notes ?? []).map((rec) => [rec.note_id, timestampMs(rec.deleted_at)])
  );
  const notes = mapped.filter((note) => {
    if (pendingNoteIds?.has(note.id)) return true;
    if (incomingById.has(note.id)) return true;
    const deletedMs = deletedById.get(note.id);
    if (deletedMs !== undefined) {
      const localUpdatedMs = timestampMs(note.updated_at);
      if (note.sync?.status === 'pending' && deletedMs > 0 && localUpdatedMs > deletedMs) {
        return true;
      }
      return false;
    }
    return true;
  });
  if (notes.length !== mapped.length) {
    changed = true;
  }
  const existingIds = new Set(notes.map((n) => n.id));
  for (const note of incoming.notes) {
    if (!existingIds.has(note.id)) {
      notes.unshift(note);
      changed = true;
    }
  }
  let folders = prev.folders;
  if (!foldersEqual(prev.folders, incoming.folders)) {
    folders = incoming.folders;
    changed = true;
  }

  let popupChatSessions = prev.popup_chat_sessions || [];
  const incomingSessions = incoming.popup_chat_sessions || [];
  if (incomingSessions.length > 0) {
    const mergedMap = new Map(popupChatSessions.map((s) => [s.id, s]));
    let sessionsChanged = false;
    for (const nextSess of incomingSessions) {
      const cur = mergedMap.get(nextSess.id);
      if (!cur) {
        mergedMap.set(nextSess.id, nextSess);
        sessionsChanged = true;
      } else if (
        nextSess.updatedAt > cur.updatedAt ||
        (nextSess.updatedAt === cur.updatedAt && nextSess.messages.length > cur.messages.length)
      ) {
        mergedMap.set(nextSess.id, nextSess);
        sessionsChanged = true;
      }
    }
    if (sessionsChanged) {
      popupChatSessions = Array.from(mergedMap.values())
        .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt))
        .slice(0, 100);
      changed = true;
    }
  }

  let chatHistory = prev.chat_history || [];
  const incomingHistory = incoming.chat_history || [];
  if (incomingHistory.length > 0) {
    const historyMap = new Map(chatHistory.map((h) => [h.id, h]));
    let historyChanged = false;
    for (const item of incomingHistory) {
      if (!historyMap.has(item.id)) {
        historyMap.set(item.id, item);
        historyChanged = true;
      }
    }
    if (historyChanged) {
      chatHistory = Array.from(historyMap.values())
        .sort((a, b) => b.timestamp.localeCompare(a.timestamp))
        .slice(0, 200);
      changed = true;
    }
  }

  return changed
    ? { ...prev, notes, folders, popup_chat_sessions: popupChatSessions, chat_history: chatHistory }
    : prev;
}