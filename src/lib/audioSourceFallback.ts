import { t } from '../i18n';

/**
 * バックエンドから返された録音ソースのフォールバック理由コードを
 * 現在の UI 言語（日本語 / 英語）のユーザー向けメッセージへ変換する。
 */
export function formatSourceFallbackMessage(
  reason: string | null | undefined,
  detail?: string | null
): string | null {
  if (!reason) return null;
  switch (reason) {
    case 'api_unsupported':
      return t('Android 9 以下のため本体音声を録音できません。マイク録音に切り替えて継続します。');
    case 'permission_denied':
      return t('本体音声の録音許可が拒否されました。マイク録音に切り替えて継続します。');
    case 'capture_failed': {
      const trimmed = detail?.trim();
      return trimmed
        ? t('本体音声の取得に失敗しました（{0}）。マイク録音に切り替えて継続します。', [trimmed])
        : t('本体音声の取得に失敗しました。マイク録音に切り替えて継続します。');
    }
    default:
      return t('本体音声の録音を開始できなかったため、マイク録音に切り替えて継続します。');
  }
}
