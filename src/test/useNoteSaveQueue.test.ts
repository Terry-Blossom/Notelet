import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, renderHook } from '@testing-library/react';
import { useRef, useState } from 'react';
import { AppDataSnapshot, AppSettings, Note } from '../types';
import { createEmptyNote } from '../lib/format';

const { invokeMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
}));

vi.mock('@tauri-apps/api/core', () => ({
  invoke: invokeMock,
  transformCallback: vi.fn(() => 1),
}));

import { useNoteSaveQueue } from '../hooks/useNoteSaveQueue';

function makeSnapshot(notes: Note[]): AppDataSnapshot {
  return {
    notes,
    folders: [{ id: 'personal', name: '一般', is_shared: false, permission: 'owner' }],
    dictionary: [],
    recipes: [],
    settings: {
      sync_provider: 'd1',
    } as AppSettings,
    audit_logs: [],
    chat_history: [],
  };
}

function setupHook(initialNotes: Note[]) {
  const banner = vi.fn();
  const hook = renderHook(() => {
    const [snapshot, setSnapshot] = useState<AppDataSnapshot>(() => makeSnapshot(initialNotes));
    const snapshotRef = useRef(snapshot);
    snapshotRef.current = snapshot;
    const [, setActiveNoteId] = useState<string | null>(initialNotes[0]?.id ?? null);
    const queue = useNoteSaveQueue(
      () => snapshotRef.current,
      (updater) => {
        setSnapshot((prev) => {
          const next = typeof updater === 'function' ? updater(prev) : updater;
          snapshotRef.current = next;
          return next;
        });
      },
      setActiveNoteId,
      banner
    );
    return { snapshot, queue };
  });
  return { ...hook, banner };
}

describe('useNoteSaveQueue serialization, retry, and patch merging', () => {
  beforeEach(() => {
    invokeMock.mockReset();
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      invoke: invokeMock,
      transformCallback: vi.fn(() => 1),
      unregisterCallback: vi.fn(),
    };
  });

  afterEach(() => {
    vi.useRealTimers();
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it('serializes saves per noteId so out-of-order resolutions cannot overwrite final ABC', async () => {
    const note = { ...createEmptyNote('personal'), id: 'n-serial', title: '' };
    const savedOrder: string[] = [];
    let inFlight = 0;
    let maxConcurrent = 0;
    const resolvers: Array<() => void> = [];

    invokeMock.mockImplementation((cmd: string, args: { note: Note }) => {
      expect(cmd).toBe('save_note_fast');
      inFlight += 1;
      maxConcurrent = Math.max(maxConcurrent, inFlight);
      const sentNote = args.note;
      return new Promise<Note>((resolve) => {
        resolvers.push(() => {
          inFlight -= 1;
          savedOrder.push(sentNote.title);
          resolve(sentNote);
        });
      });
    });

    const { result } = setupHook([note]);

    act(() => {
      result.current.queue.queueNoteUpdate({ ...note, title: 'A' });
    });
    let flush1!: Promise<boolean>;
    act(() => {
      flush1 = result.current.queue.flushPendingNote('n-serial');
    });

    // While "A" save is still in-flight, queue "AB" then "ABC" and trigger another flush
    act(() => {
      result.current.queue.queueNoteUpdate({ ...note, title: 'AB' });
      result.current.queue.queueNoteUpdate({ ...note, title: 'ABC' });
    });
    let flush2!: Promise<boolean>;
    act(() => {
      flush2 = result.current.queue.flushPendingNote('n-serial');
    });

    // Only one IPC save may be in-flight at a time for this noteId
    expect(maxConcurrent).toBe(1);
    expect(invokeMock).toHaveBeenCalledTimes(1);

    await act(async () => {
      resolvers[0]();
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(invokeMock).toHaveBeenCalledTimes(2);
    expect(maxConcurrent).toBe(1);

    await act(async () => {
      resolvers[1]();
      const [ok1, ok2] = await Promise.all([flush1, flush2]);
      expect(ok1).toBe(true);
      expect(ok2).toBe(true);
    });

    expect(savedOrder).toEqual(['A', 'ABC']);
    expect(result.current.snapshot.notes[0].title).toBe('ABC');
  });

  it('schedules a retry with backoff on save failure instead of stranding the note', async () => {
    vi.useFakeTimers();
    const note = { ...createEmptyNote('personal'), id: 'n-retry', title: '旧' };
    let attempts = 0;

    invokeMock.mockImplementation(async (_cmd: string, args: { note: Note }) => {
      attempts += 1;
      if (attempts === 1) {
        throw new Error('sqlite busy');
      }
      return args.note;
    });

    const { result, banner } = setupHook([note]);

    act(() => {
      result.current.queue.queueNoteUpdate({ ...note, title: '保存リトライ対象' });
    });

    let firstOk = true;
    await act(async () => {
      firstOk = await result.current.queue.flushPendingNote('n-retry');
    });
    expect(firstOk).toBe(false);

    expect(attempts).toBe(1);
    expect(banner).toHaveBeenCalledWith('Error: sqlite busy');
    expect(result.current.queue.listPendingNoteIds()).toContain('n-retry');

    await act(async () => {
      vi.advanceTimersByTime(2000);
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(attempts).toBe(2);
    expect(result.current.queue.listPendingNoteIds()).toEqual([]);
    expect(result.current.snapshot.notes[0].title).toBe('保存リトライ対象');
  });

  it('merges concurrent field patches via patchNote without clobbering', async () => {
    const note = { ...createEmptyNote('personal'), id: 'n-patch', title: '元', manual_notes: '' };
    invokeMock.mockImplementation(async (_cmd: string, args: { note: Note }) => args.note);

    const { result } = setupHook([note]);

    act(() => {
      result.current.queue.patchNote('n-patch', { title: '新タイトル' });
      result.current.queue.patchNote('n-patch', { manual_notes: '<p>メモ</p>' });
    });

    await act(async () => {
      await result.current.queue.flushPendingNote('n-patch');
    });

    expect(invokeMock).toHaveBeenCalledTimes(1);
    const saved = invokeMock.mock.calls[0][1].note as Note;
    expect(saved.title).toBe('新タイトル');
    expect(saved.manual_notes).toBe('<p>メモ</p>');
  });
});
