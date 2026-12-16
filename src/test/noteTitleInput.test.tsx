import { afterEach, describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen } from '@testing-library/react';
import { createEmptyNote } from '../lib/format';
import { NoteTitleInput } from '../components/note-editor/NoteTitleInput';

afterEach(() => {
  vi.useRealTimers();
});

describe('NoteTitleInput draft flush on unmount and page hide', () => {
  it('flushes pending debounced title draft on unmount', () => {
    const note = { ...createEmptyNote('personal'), id: 'note-title-1', title: '旧タイトル' };
    const onUpdateNote = vi.fn();
    const onFlushNote = vi.fn();

    const { unmount } = render(
      <NoteTitleInput note={note} onUpdateNote={onUpdateNote} onFlushNote={onFlushNote} />
    );

    const input = screen.getByLabelText('ノートタイトル');
    fireEvent.change(input, { target: { value: '未保存の新タイトル' } });
    expect(onUpdateNote).not.toHaveBeenCalled();

    unmount();

    expect(onUpdateNote).toHaveBeenCalledTimes(1);
    expect(onUpdateNote.mock.calls[0][0].title).toBe('未保存の新タイトル');
    expect(onFlushNote).toHaveBeenCalledTimes(1);
  });

  it('flushes pending debounced title draft on visibilitychange hidden and beforeunload', () => {
    const note = { ...createEmptyNote('personal'), id: 'note-title-2', title: '元のタイトル' };
    const onUpdateNote = vi.fn();
    const onFlushNote = vi.fn();

    render(
      <NoteTitleInput note={note} onUpdateNote={onUpdateNote} onFlushNote={onFlushNote} />
    );

    const input = screen.getByLabelText('ノートタイトル');
    fireEvent.change(input, { target: { value: 'バックグラウンド前ドラフト' } });

    Object.defineProperty(document, 'visibilityState', {
      configurable: true,
      value: 'hidden',
    });
    document.dispatchEvent(new Event('visibilitychange'));

    expect(onUpdateNote).toHaveBeenCalledTimes(1);
    expect(onUpdateNote.mock.calls[0][0].title).toBe('バックグラウンド前ドラフト');
    expect(onFlushNote).toHaveBeenCalledTimes(1);

    fireEvent.change(input, { target: { value: '終了前ドラフト' } });
    window.dispatchEvent(new Event('beforeunload'));

    expect(onUpdateNote).toHaveBeenCalledTimes(2);
    expect(onUpdateNote.mock.calls[1][0].title).toBe('終了前ドラフト');
    expect(onFlushNote).toHaveBeenCalledTimes(2);

    Object.defineProperty(document, 'visibilityState', {
      configurable: true,
      value: 'visible',
    });
  });

  it('flushes Note A draft with Note A id when switching note prop to Note B before 450ms', () => {
    vi.useFakeTimers();
    const noteA = { ...createEmptyNote('personal'), id: 'note-a', title: 'タイトルA' };
    const noteB = { ...createEmptyNote('personal'), id: 'note-b', title: 'タイトルB' };
    const onUpdateNote = vi.fn();
    const onFlushNote = vi.fn();
    const onDirtyChange = vi.fn();

    const { rerender } = render(
      <NoteTitleInput
        note={noteA}
        onUpdateNote={onUpdateNote}
        onFlushNote={onFlushNote}
        onDirtyChange={onDirtyChange}
      />
    );

    const input = screen.getByLabelText('ノートタイトル');
    fireEvent.change(input, { target: { value: '更新後A' } });
    expect(onDirtyChange).toHaveBeenCalledWith('note-a', true);
    expect(onUpdateNote).not.toHaveBeenCalled();

    rerender(
      <NoteTitleInput
        note={noteB}
        onUpdateNote={onUpdateNote}
        onFlushNote={onFlushNote}
        onDirtyChange={onDirtyChange}
      />
    );

    expect(onUpdateNote).toHaveBeenCalledTimes(1);
    expect(onUpdateNote.mock.calls[0][0].id).toBe('note-a');
    expect(onUpdateNote.mock.calls[0][0].title).toBe('更新後A');
    expect(onFlushNote).toHaveBeenCalledWith('note-a');
    expect(screen.getByLabelText('ノートタイトル')).toHaveValue('タイトルB');

    act(() => {
      vi.advanceTimersByTime(500);
    });
    expect(onUpdateNote).toHaveBeenCalledTimes(1);
  });

  it('commits latest value on rapid change + blur and rapid change + Enter', () => {
    const note = { ...createEmptyNote('personal'), id: 'note-rapid', title: '初期値' };
    const onUpdateNote = vi.fn();
    const onFlushNote = vi.fn();

    render(
      <NoteTitleInput note={note} onUpdateNote={onUpdateNote} onFlushNote={onFlushNote} />
    );

    const input = screen.getByLabelText('ノートタイトル');
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: '即blurタイトル' } });
    fireEvent.blur(input);

    expect(onUpdateNote).toHaveBeenCalledTimes(1);
    expect(onUpdateNote.mock.calls[0][0].title).toBe('即blurタイトル');

    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: '即Enterタイトル' } });
    fireEvent.keyDown(input, { key: 'Enter' });

    expect(onUpdateNote).toHaveBeenCalledTimes(2);
    expect(onUpdateNote.mock.calls[1][0].title).toBe('即Enterタイトル');
  });

  it('ignores Enter and debounce timer during IME composition, then commits on compositionend + blur', () => {
    vi.useFakeTimers();
    const note = { ...createEmptyNote('personal'), id: 'note-ime', title: '前' };
    const onUpdateNote = vi.fn();
    const onFlushNote = vi.fn();

    render(
      <NoteTitleInput note={note} onUpdateNote={onUpdateNote} onFlushNote={onFlushNote} />
    );

    const input = screen.getByLabelText('ノートタイトル');
    input.focus();
    fireEvent.compositionStart(input);
    fireEvent.change(input, { target: { value: 'へんかんちゅう' } });
    fireEvent.keyDown(input, { key: 'Enter' });

    act(() => {
      vi.advanceTimersByTime(600);
    });
    expect(onUpdateNote).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(input);

    fireEvent.change(input, { target: { value: '変換完了' } });
    fireEvent.compositionEnd(input, { target: { value: '変換完了' } });
    fireEvent.blur(input);

    expect(onUpdateNote).toHaveBeenCalledTimes(1);
    expect(onUpdateNote.mock.calls[0][0].title).toBe('変換完了');
    expect(onFlushNote).toHaveBeenCalledWith('note-ime');
  });

  it('registers flush callback with parent and flushes dirty draft on demand', () => {
    const note = { ...createEmptyNote('personal'), id: 'note-reg', title: '元' };
    const onUpdateNote = vi.fn();
    const flushMap = new Map<string, () => void>();
    const registerFlush = (noteId: string, fn: (() => void) | null) => {
      if (fn) flushMap.set(noteId, fn);
      else flushMap.delete(noteId);
    };

    render(
      <NoteTitleInput
        note={note}
        onUpdateNote={onUpdateNote}
        registerFlush={registerFlush}
      />
    );

    const input = screen.getByLabelText('ノートタイトル');
    fireEvent.change(input, { target: { value: '手動フラッシュ' } });
    expect(onUpdateNote).not.toHaveBeenCalled();

    act(() => {
      flushMap.get('note-reg')?.();
    });

    expect(onUpdateNote).toHaveBeenCalledTimes(1);
    expect(onUpdateNote.mock.calls[0][0].title).toBe('手動フラッシュ');
  });

  it('keeps dirty while async onFlushNote is pending, clears on success, and stays dirty on failure or further edits', async () => {
    const note = { ...createEmptyNote('personal'), id: 'note-async-1', title: '初期' };
    const onUpdateNote = vi.fn();
    const onDirtyChange = vi.fn();
    let resolveFlush!: (val: boolean | void) => void;
    let rejectFlush!: (err: Error) => void;
    let mode: 'resolve-true' | 'resolve-false' | 'reject' = 'resolve-true';
    const onFlushNote = vi.fn(
      () =>
        new Promise<boolean | void>((resolve, reject) => {
          resolveFlush = resolve;
          rejectFlush = reject;
          void mode;
        })
    );

    const { rerender, unmount } = render(
      <NoteTitleInput
        note={note}
        onUpdateNote={onUpdateNote}
        onFlushNote={onFlushNote}
        onDirtyChange={onDirtyChange}
      />
    );

    const input = screen.getByLabelText('ノートタイトル');
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: '保存待ちタイトル' } });
    fireEvent.blur(input);

    expect(onUpdateNote).toHaveBeenCalledTimes(1);
    expect(onFlushNote).toHaveBeenCalledTimes(1);
    // Must stay dirty while async flush is still pending (never cleared synchronously).
    expect(onDirtyChange).toHaveBeenLastCalledWith('note-async-1', true);

    // Simulate parent updating note.title optimistically while flush is still in flight.
    rerender(
      <NoteTitleInput
        note={{ ...note, title: '保存待ちタイトル' }}
        onUpdateNote={onUpdateNote}
        onFlushNote={onFlushNote}
        onDirtyChange={onDirtyChange}
      />
    );
    expect(onDirtyChange).toHaveBeenLastCalledWith('note-async-1', true);

    // Resolving false keeps dirty=true
    mode = 'resolve-false';
    await act(async () => {
      resolveFlush(false);
      await Promise.resolve();
    });
    expect(onDirtyChange).toHaveBeenLastCalledWith('note-async-1', true);

    // Retry and edit again while flush is awaiting -> stays dirty even after flush resolves true
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: '編集中1' } });
    fireEvent.blur(input);
    expect(onFlushNote).toHaveBeenCalledTimes(2);
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: '編集中2' } });
    await act(async () => {
      resolveFlush(true);
      await Promise.resolve();
    });
    expect(onDirtyChange).toHaveBeenLastCalledWith('note-async-1', true);

    // Rejecting keeps dirty=true
    mode = 'reject';
    fireEvent.blur(input);
    expect(onFlushNote).toHaveBeenCalledTimes(3);
    await act(async () => {
      rejectFlush(new Error('disk full'));
      await Promise.resolve();
    });
    expect(onDirtyChange).toHaveBeenLastCalledWith('note-async-1', true);

    // Succeeding when draft unchanged clears dirty=false
    mode = 'resolve-true';
    fireEvent.blur(input);
    expect(onFlushNote).toHaveBeenCalledTimes(4);
    await act(async () => {
      resolveFlush(true);
      await Promise.resolve();
    });
    expect(onDirtyChange).toHaveBeenLastCalledWith('note-async-1', false);

    // Unmount while an async flush is in flight does not fire duplicate onFlushNote
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: 'アンマウント中' } });
    fireEvent.blur(input);
    expect(onFlushNote).toHaveBeenCalledTimes(5);
    unmount();
    expect(onFlushNote).toHaveBeenCalledTimes(5);
    await act(async () => {
      resolveFlush(true);
      await Promise.resolve();
    });
  });
});
