import { describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import { createEmptyNote } from '../lib/format';
import { resolveOtherDeviceRecording, REMOTE_RECORDING_STALE_MS } from '../lib/remoteRecording';
import { mergeSyncedSnapshot, syncedContentChanged } from '../App';
import { HomeView } from '../components/HomeView';
import type { AppDataSnapshot, AppSettings, Note } from '../types';

const remoteRecording = {
  device_id: 'device-remote',
  device_name: 'Office PC',
  note_id: 'note-1',
  heartbeat_at: '2026-01-01T00:00:00.000Z',
};

describe('remote recording via cloud sync presence', () => {
  it('shows other-device recording from a fresh heartbeat', () => {
    const note: Note = {
      ...createEmptyNote('personal'),
      id: 'note-1',
      remote_recording: remoteRecording,
    };
    const now = Date.parse('2026-01-01T00:01:00.000Z');
    expect(resolveOtherDeviceRecording(note, 'device-local', now)?.device_name).toBe('Office PC');
  });

  it('hides stale heartbeats and the local device recording', () => {
    const note: Note = {
      ...createEmptyNote('personal'),
      id: 'note-1',
      remote_recording: remoteRecording,
    };
    const staleNow = Date.parse(remoteRecording.heartbeat_at) + REMOTE_RECORDING_STALE_MS + 1;
    expect(resolveOtherDeviceRecording(note, 'device-local', staleNow)).toBeNull();
    expect(resolveOtherDeviceRecording(note, remoteRecording.device_id)).toBeNull();
  });

  it('merges remote_recording metadata without triggering content sync decisions', () => {
    const base = createEmptyNote('personal');
    const prev: AppDataSnapshot = {
      notes: [{ ...base, id: 'n1', title: 'A', updated_at: '2026-01-01T00:00:00.000Z' }],
      folders: [],
      dictionary: [],
      recipes: [],
      settings: {} as AppSettings,
      audit_logs: [],
      chat_history: [],
      popup_chat_sessions: [],
    };
    const incoming: AppDataSnapshot = {
      ...prev,
      notes: [
        {
          ...prev.notes[0],
          remote_recording: remoteRecording,
        },
      ],
    };
    const merged = mergeSyncedSnapshot(prev, incoming);
    expect(merged.notes[0].remote_recording).toEqual(remoteRecording);

    const withRemoteOnly: Note = {
      ...prev.notes[0],
      remote_recording: remoteRecording,
      updated_at: '2026-01-02T00:00:00.000Z',
    };
    expect(syncedContentChanged(prev.notes[0], withRemoteOnly)).toBe(false);
    expect(
      syncedContentChanged(prev.notes[0], { ...withRemoteOnly, tags: ['extra'] })
    ).toBe(true);
  });

  it('renders other-device recording chip in HomeView for a fresh remote heartbeat', () => {
    const freshNote: Note = {
      ...createEmptyNote('personal'),
      id: 'note-live-remote',
      title: '他端末で録音中の会議',
      remote_recording: {
        device_id: 'device-remote',
        device_name: 'Office PC',
        note_id: 'note-live-remote',
        heartbeat_at: new Date().toISOString(),
      },
    };
    render(
      <HomeView
        settings={{ active_asr_model_id: '', llm_provider: 'none' } as AppSettings}
        notes={[freshNote]}
        folders={[{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }]}
        localDeviceId="device-local"
        onOpenNote={vi.fn()}
        onCreateManualNote={vi.fn()}
        onSaveFolder={vi.fn()}
        onDeleteFolder={vi.fn()}
        onChatSpace={vi.fn()}
        onGoSettings={vi.fn()}
      />
    );
    expect(screen.getByText('他のデバイスで録音中（Office PC）')).toBeInTheDocument();
  });
});
