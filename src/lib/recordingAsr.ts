import type { AppSettings, AsrModelInfo } from '../types';
import { t } from '../i18n';
import { isTauriRuntime } from './tauri';

/** Returns a user-facing block reason, or null when recording may start. */
export function getRecordingAsrBlockReason(
  settings: AppSettings,
  models: AsrModelInfo[],
): string | null {
  if (!isTauriRuntime()) return null;

  const modelId = settings.active_asr_model_id.trim();
  const model = models.find((item) => item.id === modelId);
  if (!modelId) {
    return t('ASRモデルが選択されていません。設定画面でモデルを選択してください。');
  }
  if (!model) {
    return t('選択中のASRモデルを確認できません。設定画面でモデルを選択してください。');
  }
  if (model.is_local && !model.is_compatible) {
    return model.compatibility_reason || t('ASRランタイムが利用できません。設定画面を確認してください。');
  }
  if (model.is_local && !model.installed) {
    return t('選択中のASRモデルが未導入です。設定画面からモデルをダウンロードしてください。');
  }
  if (!model.is_local && !model.is_compatible) {
    return model.compatibility_reason || t('クラウドASRのAPIキーが未設定です。設定画面を確認してください。');
  }
  if (!model.is_local && model.provider !== 'notelet_server' && !settings.allow_cloud_asr) {
    return t('クラウドASRが許可されていません。設定画面で利用を許可してください。');
  }
  return null;
}