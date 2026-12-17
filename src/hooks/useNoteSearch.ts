import {
  createElement,
  ReactNode,
  useCallback,
  useDeferredValue,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { Note } from '../types';
import { findNoteSearchMatches } from '../lib/format';

interface UseNoteSearchOptions {
  note: Note;
  initialSearchQuery?: string | null;
  openNoteSeq?: number;
}

export function useNoteSearch({
  note,
  initialSearchQuery = null,
  openNoteSeq = 0,
}: UseNoteSearchOptions) {
  const [inNoteSearchOpen, setInNoteSearchOpen] = useState(Boolean(initialSearchQuery));
  const [inNoteSearchQuery, setInNoteSearchQuery] = useState(initialSearchQuery ?? '');
  const deferredInNoteSearchQuery = useDeferredValue(inNoteSearchQuery);
  const [searchMatchIdx, setSearchMatchIdx] = useState(0);
  const inNoteSearchInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (initialSearchQuery && initialSearchQuery.trim()) {
      setInNoteSearchOpen(true);
      setInNoteSearchQuery(initialSearchQuery.trim());
    }
  }, [initialSearchQuery, note.id, openNoteSeq]);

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

  const searchMatches = useMemo(() => {
    if (!deferredInNoteSearchQuery.trim()) return [];
    return findNoteSearchMatches(note, deferredInNoteSearchQuery);
  }, [note, deferredInNoteSearchQuery]);

  const jumpToSearchMatch = (delta: 1 | -1) => {
    if (searchMatches.length === 0) return;
    const nextIdx = (searchMatchIdx + delta + searchMatches.length) % searchMatches.length;
    setSearchMatchIdx(nextIdx);
    setTimeout(() => {
      const marks = document.querySelectorAll(
        '.note-editor-root mark, .note-transcript-list mark, .note-card mark'
      );
      const targetMark = marks[nextIdx] as HTMLElement | undefined;
      targetMark?.scrollIntoView({ behavior: 'smooth', block: 'center' });
    }, 30);
  };

  const highlightSearchText = useCallback(
    (text: string): ReactNode => {
      const q = deferredInNoteSearchQuery.trim();
      if (!q) return text;
      const escaped = q.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
      const regex = new RegExp(`(${escaped})`, 'gi');
      const parts = text.split(regex);
      if (parts.length <= 1) return text;
      return parts.map((part, i) =>
        part.toLowerCase() === q.toLowerCase()
          ? createElement('mark', { key: i, className: 'search-highlight-inline' }, part)
          : part
      );
    },
    [deferredInNoteSearchQuery]
  );

  return {
    inNoteSearchOpen,
    setInNoteSearchOpen,
    inNoteSearchQuery,
    setInNoteSearchQuery,
    searchMatchIdx,
    setSearchMatchIdx,
    inNoteSearchInputRef,
    searchMatches,
    jumpToSearchMatch,
    highlightSearchText,
  };
}
