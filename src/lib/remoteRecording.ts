import type { Note, NotionRemoteRecordingInfo } from '../types';

export const REMOTE_RECORDING_STALE_MS = 3 * 60 * 1000;

export function resolveOtherDeviceRecording(
  note: Note,
  localDeviceId: string | null | undefined,
  nowMs = Date.now()
): NotionRemoteRecordingInfo | null {
  const raw = note.notion_remote_recording;
  if (!raw || !localDeviceId) return null;
  if (raw.device_id === localDeviceId) return null;
  const heartbeatMs = Date.parse(raw.heartbeat_at);
  if (!Number.isFinite(heartbeatMs)) return null;
  const ageMs = nowMs - heartbeatMs;
  if (ageMs < 0 || ageMs > REMOTE_RECORDING_STALE_MS) return null;
  return raw;
}