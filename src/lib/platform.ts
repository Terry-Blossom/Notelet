import { useEffect, useState } from 'react';
import { isTauriRuntime } from './tauri';

/** Tauri の Android ランタイムかどうか（WebView の UA で判定）。 */
export function isAndroidRuntime(): boolean {
  return isTauriRuntime() && /Android/i.test(navigator.userAgent);
}

/** 統一レスポンシブ基準（モバイル縦: <640px / 狭幅・分割画面: <=900px / 標準デスクトップ: >=1200px） */
export const BREAKPOINT_MOBILE = 640;
export const BREAKPOINT_NARROW = 900;
export const BREAKPOINT_DESKTOP = 1200;

/** 縦画面かつ狭い幅のときモバイルレイアウト。横画面は従来のデスクトップUI。 */
export const MOBILE_LAYOUT_QUERY = `(orientation: portrait) and (max-width: ${BREAKPOINT_NARROW}px)`;
/** 狭幅（スマートフォン縦幅相当）ではソフトキーボードで高さが縮んでもモバイルレイアウトを維持する。 */
export const MOBILE_NARROW_QUERY = `(max-width: ${BREAKPOINT_MOBILE - 1}px)`;
export const COARSE_POINTER_QUERY = '(pointer: coarse)';

export function detectMobileLayout(prevMobile = false): boolean {
  if (typeof window === 'undefined') return false;

  const match = (query: string): boolean =>
    typeof window.matchMedia === 'function' ? window.matchMedia(query).matches : false;

  if (match(MOBILE_LAYOUT_QUERY)) return true;

  const viewportWidth = window.visualViewport?.width || window.innerWidth || 0;
  const viewportHeight = window.visualViewport?.height || window.innerHeight || 0;

  if (match(MOBILE_NARROW_QUERY) || (viewportWidth > 0 && viewportWidth < BREAKPOINT_MOBILE)) {
    return true;
  }

  const withinNarrow =
    match(`(max-width: ${BREAKPOINT_NARROW}px)`) ||
    (viewportWidth > 0 && viewportWidth <= BREAKPOINT_NARROW);
  const isTouchOrAndroid = isAndroidRuntime() || match(COARSE_POINTER_QUERY);

  if (withinNarrow && isTouchOrAndroid) {
    const orientationType = window.screen?.orientation?.type;
    if (typeof orientationType === 'string' && orientationType.length > 0) {
      if (orientationType.startsWith('portrait')) return true;
      if (orientationType.startsWith('landscape')) return false;
    }

    const screenW = window.screen?.width ?? 0;
    const screenH = window.screen?.height ?? 0;
    if (screenW > 0 && screenH > 0 && screenH >= screenW) {
      return true;
    }

    if (
      prevMobile &&
      window.visualViewport &&
      window.innerHeight > 0 &&
      viewportHeight > 0 &&
      viewportHeight < window.innerHeight * 0.85
    ) {
      return true;
    }
  }

  return false;
}

export function useMobileLayout(): boolean {
  const [mobile, setMobile] = useState(() => detectMobileLayout(false));

  useEffect(() => {
    const update = () => {
      setMobile((prev) => detectMobileLayout(prev));
    };

    update();

    const queries = [
      MOBILE_LAYOUT_QUERY,
      MOBILE_NARROW_QUERY,
      `(max-width: ${BREAKPOINT_NARROW}px)`,
      COARSE_POINTER_QUERY,
    ];
    const mqls =
      typeof window.matchMedia === 'function'
        ? queries.map((q) => window.matchMedia(q))
        : [];

    for (const mql of mqls) {
      mql.addEventListener?.('change', update);
    }
    window.addEventListener('resize', update);
    window.addEventListener('orientationchange', update);
    const orientation = window.screen?.orientation;
    orientation?.addEventListener?.('change', update);
    const vv = window.visualViewport;
    vv?.addEventListener?.('resize', update);

    return () => {
      for (const mql of mqls) {
        mql.removeEventListener?.('change', update);
      }
      window.removeEventListener('resize', update);
      window.removeEventListener('orientationchange', update);
      orientation?.removeEventListener?.('change', update);
      vv?.removeEventListener?.('resize', update);
    };
  }, []);

  return mobile;
}
