import { useEffect, useRef } from 'react';

export const BACK_LAYER = {
  VIEW: 10,
  PANEL: 20,
  DRAWER: 30,
  MODAL: 40,
  DIALOG: 50,
} as const;

interface BackEntry {
  id: string;
  priority: number;
  order: number;
  onBack: () => void;
}

const BACK_STATE_FLAG = '__noteletBack';

interface NoteletBackState {
  [BACK_STATE_FLAG]: true;
  depth: number;
  id: string;
}

function getStateDepth(state: unknown): number | null {
  if (
    state &&
    typeof state === 'object' &&
    (state as Record<string, unknown>)[BACK_STATE_FLAG] === true &&
    typeof (state as Record<string, unknown>).depth === 'number'
  ) {
    return (state as NoteletBackState).depth;
  }
  return null;
}

function makeState(depth: number, id: string): NoteletBackState {
  return { [BACK_STATE_FLAG]: true, depth, id };
}

let stack: BackEntry[] = [];
let nextOrder = 1;
let pushedDepth = 0;
let pendingGoBackDelta = 0;
let flushScheduled = false;
let expectedProgrammaticPopDepths: number[] = [];
let listenerAttached = false;

function hasWindowHistory(): boolean {
  return typeof window !== 'undefined' && typeof window.history !== 'undefined';
}

function pickTopIndex(): number {
  if (stack.length === 0) return -1;
  let bestIdx = 0;
  for (let i = 1; i < stack.length; i += 1) {
    const cur = stack[i];
    const best = stack[bestIdx];
    if (cur.priority > best.priority || (cur.priority === best.priority && cur.order > best.order)) {
      bestIdx = i;
    }
  }
  return bestIdx;
}

function handlePopState(event: PopStateEvent): void {
  const eventDepth = getStateDepth(event.state) ?? 0;

  if (expectedProgrammaticPopDepths.length > 0 && expectedProgrammaticPopDepths[0] === eventDepth) {
    expectedProgrammaticPopDepths.shift();
    return;
  }

  if (stack.length === 0) {
    pushedDepth = 0;
    return;
  }

  const topIdx = pickTopIndex();
  const [entry] = stack.splice(topIdx, 1);
  pushedDepth = Math.max(0, pushedDepth - 1);
  entry.onBack();
}

function ensureListener(): void {
  if (listenerAttached || typeof window === 'undefined') return;
  window.addEventListener('popstate', handlePopState);
  listenerAttached = true;
}

function scheduleFlush(): void {
  if (flushScheduled) return;
  flushScheduled = true;
  queueMicrotask(() => {
    flushScheduled = false;
    if (pendingGoBackDelta <= 0) return;
    const delta = pendingGoBackDelta;
    pendingGoBackDelta = 0;
    const actualDelta = Math.min(delta, pushedDepth);
    if (actualDelta <= 0) return;
    pushedDepth -= actualDelta;
    if (hasWindowHistory()) {
      expectedProgrammaticPopDepths.push(pushedDepth);
      try {
        window.history.go(-actualDelta);
      } catch {
        expectedProgrammaticPopDepths.pop();
      }
    }
  });
}

export function pushBackEntry(id: string, onBack: () => void, priority: number = BACK_LAYER.MODAL): void {
  ensureListener();
  const existing = stack.find((item) => item.id === id);
  if (existing) {
    existing.onBack = onBack;
    existing.priority = priority;
    return;
  }

  stack.push({
    id,
    priority,
    order: nextOrder++,
    onBack,
  });

  if (pendingGoBackDelta > 0) {
    pendingGoBackDelta -= 1;
    if (hasWindowHistory()) {
      try {
        window.history.replaceState(makeState(pushedDepth, id), '');
      } catch {
        // ignore history errors in restricted environments
      }
    }
    return;
  }

  pushedDepth += 1;
  if (hasWindowHistory()) {
    try {
      window.history.pushState(makeState(pushedDepth, id), '');
    } catch {
      // ignore history errors in restricted environments
    }
  }
}

export function removeBackEntry(id: string): void {
  const idx = stack.findIndex((item) => item.id === id);
  if (idx === -1) return;
  stack.splice(idx, 1);
  pendingGoBackDelta += 1;
  scheduleFlush();
}

export function getBackStackDepth(): number {
  return stack.length;
}

export function resetBackNavigationForTest(): void {
  stack = [];
  nextOrder = 1;
  pushedDepth = 0;
  pendingGoBackDelta = 0;
  flushScheduled = false;
  expectedProgrammaticPopDepths = [];
}

/**
 * オーバーレイ（モーダル・シート・ドロワー・ノート詳細等）が開いている間だけ
 * history に積み、Android の戻る操作（popstate）で一段ずつ閉じる。
 */
export function useBackNavigation(
  active: boolean,
  id: string,
  onBack: () => void,
  priority: number = BACK_LAYER.MODAL
): void {
  const onBackRef = useRef(onBack);
  onBackRef.current = onBack;

  useEffect(() => {
    if (!active) return;
    pushBackEntry(id, () => onBackRef.current(), priority);
    return () => {
      removeBackEntry(id);
    };
  }, [active, id, priority]);
}
