import { describe, expect, it } from 'vitest';
import { createEmptyNote } from '../lib/format';
import { resolveOtherDeviceRecording, REMOTE_RECORDING_STALE_MS } from '../lib/remoteRecording';
import { mergePulledNotionSnapshot, notionSyncedContentChanged } from '../App';
import type { AppDataSnapshot, Note } from '../types';

const remoteRecording = {
  device_id: 'device-remote',
  device_name: 'Office PC',
  heartbeat_at: '2026-01-01T00:00:00.000Z',
};

describe('remote recording via Notion', () => {
  it('shows other-device recording from a fresh heartbeat', () => {
    const note: Note = {
      ...createEmptyNote('personal'),
      id: 'note-1',
      notion_remote_recording: remoteRecording,
    };
    const now = Date.parse('2026-01-01T00:01:00.000Z');
    expect(resolveOtherDeviceRecording(note, 'device-local', now)?.device_name).toBe('Office PC');
  });

  it('hides stale heartbeats and the local device recording', () => {
    const note: Note = {
      ...createEmptyNote('personal'),
      notion_remote_recording: remoteRecording,
    };
    const staleNow = Date.parse(remoteRecording.heartbeat_at) + REMOTE_RECORDING_STALE_MS + 1;
    expect(resolveOtherDeviceRecording(note, 'device-local', staleNow)).toBeNull();
    expect(resolveOtherDeviceRecording(note, remoteRecording.device_id)).toBeNull();
  });

  it('merges remote recording metadata without touching content sync decisions', () => {
    const base = createEmptyNote('personal');
    const prev: AppDataSnapshot = {
      notes: [{ ...base, id: 'n1', title: 'A', updated_at: '2026-01-01T00:00:00.000Z' }],
      folders: [],
      dictionary: [],
      recipes: [],
      settings: {} as AppDataSnapshot['settings'],
      audit_logs: [],
      chat_history: [],
      popup_chat_sessions: [],
    };
    const incoming: AppDataSnapshot = {
      ...prev,
      notes: [
        {
          ...prev.notes[0],
          notion_remote_recording: remoteRecording,
        },
      ],
    };
    const merged = mergePulledNotionSnapshot(prev, incoming);
    expect(merged.notes[0].notion_remote_recording).toEqual(remoteRecording);

    const withRemoteOnly: Note = {
      ...prev.notes[0],
      notion_remote_recording: remoteRecording,
      tags: ['extra'],
      updated_at: '2026-01-02T00:00:00.000Z',
    };
    expect(notionSyncedContentChanged(prev.notes[0], withRemoteOnly)).toBe(false);
  });
});