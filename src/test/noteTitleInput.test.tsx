import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/react';
import { createEmptyNote } from '../lib/format';
import { NoteTitleInput } from '../components/note-editor/NoteTitleInput';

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
});
