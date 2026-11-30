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

export function useMobileLayout(): boolean {
  const [mobile, setMobile] = useState(
    () => typeof window !== 'undefined' && window.matchMedia(MOBILE_LAYOUT_QUERY).matches
  );

  useEffect(() => {
    const mql = window.matchMedia(MOBILE_LAYOUT_QUERY);
    const onChange = (e: MediaQueryListEvent) => setMobile(e.matches);
    setMobile(mql.matches);
    mql.addEventListener('change', onChange);
    return () => mql.removeEventListener('change', onChange);
  }, []);

  return mobile;
}
