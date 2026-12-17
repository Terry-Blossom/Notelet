import React, { useEffect, useState } from 'react';
import { Check, Cloud, Download, Key, Loader2, RefreshCw } from 'lucide-react';
import {
  AppSettings,
  AsrModelInfo,
  AudioSourceMode,
  GpuCapabilities,
  SecretStatus,
} from '../../types';
import {
  apiDetectGpuCapabilities,
  apiListCloudAsrModels,
  apiTestCloudAsrConnection,
  isTauriRuntime,
} from '../../lib/tauri';
import { t } from '../../i18n';
import { RecordingSettingsPanel } from './RecordingSettingsPanel';

type AsrCategory = 'whisper' | 'parakeet' | 'qwen' | 'cloud';

const OpenAILogo: React.FC = () => (
  <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
    <path d="M22.28 9.82a5.98 5.98 0 0 0-.52-4.91 6.05 6.05 0 0 0-6.51-2.9A6.07 6.07 0 0 0 4.98 4.18a5.98 5.98 0 0 0-4 2.9 6.05 6.05 0 0 0 .74 7.1 5.98 5.98 0 0 0 .51 4.91 6.05 6.05 0 0 0 6.51 2.9A5.98 5.98 0 0 0 13.26 24a6.06 6.06 0 0 0 5.77-4.21 5.99 5.99 0 0 0 4-2.9 6.06 6.06 0 0 0-.75-7.07ZM13.26 22.43a4.48 4.48 0 0 1-2.88-1.04l.14-.08 4.78-2.76a.8.8 0 0 0 .39-.68v-6.74l2.02 1.17a.07.07 0 0 1 .04.05v5.58a4.5 4.5 0 0 1-4.49 4.5Zm-9.66-4.13a4.47 4.47 0 0 1-.54-3.01l.14.08 4.78 2.76a.77.77 0 0 0 .78 0l5.84-3.37v2.33a.08.08 0 0 1-.03.06L9.74 19.95a4.5 4.5 0 0 1-6.14-1.65ZM2.34 7.9A4.49 4.49 0 0 1 4.68 5.93V11.6a.77.77 0 0 0 .39.67l5.81 3.35-2.02 1.17a.08.08 0 0 1-.07 0L3.98 14a4.5 4.5 0 0 1-1.64-6.1Zm16.6 3.86L13.1 8.36l2.02-1.16a.08.08 0 0 1 .07 0l4.83 2.79a4.49 4.49 0 0 1-.68 8.1v-5.68a.79.79 0 0 0-.4-.65Zm2.01-3.02-.14-.09-4.77-2.78a.78.78 0 0 0-.79 0L9.41 9.23V6.9a.07.07 0 0 1 .03-.06l4.83-2.79a4.5 4.5 0 0 1 6.68 4.69ZM8.31 13.5l-2.02-1.16a.08.08 0 0 1-.04-.06V6.7a4.5 4.5 0 0 1 7.38-3.45l-.14.08-4.78 2.76a.8.8 0 0 0-.4.68v6.73Zm1.1-2.37 2.6-1.5 2.6 1.5v3l-2.6 1.5-2.6-1.5v-3Z" />
  </svg>
);

const NvidiaLogo: React.FC = () => (
  <svg width="15" height="14" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
    <path d="M8.95 8.72V6.9c.14-.01.29-.02.43-.02 3.98-.13 6.59 3.42 6.59 3.42s-2.82 3.92-5.84 3.92c-.43 0-.82-.07-1.18-.2v-5.3c1.55.19 1.86.88 2.79 2.43l2.07-1.74s-1.51-1.98-4.05-1.98c-.28 0-.55.02-.81.04v1.25zm0-4.43v1.69l.43-.03c5.54-.19 9.16 4.55 9.16 4.55s-4.15 5.05-8.48 5.05c-.38 0-.75-.04-1.11-.1v1.04c.3.04.61.06.93.06 4.03 0 6.95-2.06 9.77-4.49.47.37 2.38 1.29 2.77 1.69-2.68 2.24-8.92 4.05-12.46 4.05-.34 0-.67-.02-1-.06v2.11H24V4.29H8.95zm0 11.15v-1.23c-2.61-.46-3.33-3.17-3.33-3.17s1.25-1.39 3.33-1.61V8.05c-.12.01-.24.02-.36.04-2.55.31-4.38 2.58-4.38 2.58s1.17 3.94 4.74 4.77zM2.32 10.71s2.15-3.17 6.63-3.51V5.8C3.92 6.2 0 10.46 0 10.46s2.35 6.8 8.95 7.42v-1.46C4.07 15.81 2.32 10.71 2.32 10.71z" />
  </svg>
);

const QwenLogo: React.FC = () => (
  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <polygon points="12 2 20.66 7 20.66 17 12 22 3.34 17 3.34 7 12 2" />
    <circle cx="12" cy="12" r="3.5" />
    <line x1="14.5" y1="14.5" x2="18" y2="18" />
  </svg>
);

export interface AsrSettingsPanelProps {
  settings: AppSettings;
  models: AsrModelInfo[];
  secretStatus: SecretStatus | null;
  secretInputs: Record<string, string>;
  setSecretInputs: React.Dispatch<React.SetStateAction<Record<string, string>>>;
  downloadProgress: Record<string, number>;
  mobile: boolean;
  android: boolean;
  systemAudioDisabled: boolean;
  activeSourceMode: AudioSourceMode;
  onSelectSourceMode?: (mode: AudioSourceMode) => Promise<void> | void;
  onDownloadModel: (modelId: string) => Promise<void>;
  onInstallRuntime: (kind: 'whisper' | 'parakeet') => Promise<void>;
  onUpdate: (patch: Partial<AppSettings>) => void;
  onSaveKey: (keyName: string) => Promise<void>;
  flash: (msg: string) => void;
}

export const AsrSettingsPanel: React.FC<AsrSettingsPanelProps> = ({
  settings,
  models,
  secretStatus,
  secretInputs,
  setSecretInputs,
  downloadProgress,
  mobile,
  android,
  systemAudioDisabled,
  activeSourceMode,
  onSelectSourceMode,
  onDownloadModel,
  onInstallRuntime,
  onUpdate,
  onSaveKey,
  flash,
}) => {
  const [asrCategory, setAsrCategory] = useState<AsrCategory>(() => {
    if (android) return 'cloud';
    if (settings.active_asr_provider === 'local_parakeet') return 'parakeet';
    if (settings.active_asr_provider === 'local_qwen') return 'qwen';
    if (settings.active_asr_provider.startsWith('cloud_') || settings.active_asr_provider === 'notelet_server') return 'cloud';
    return 'whisper';
  });
  const [gpuCaps, setGpuCaps] = useState<GpuCapabilities | null>(null);
  const [testingProvider, setTestingProvider] = useState<string | null>(null);
  const [testFeedback, setTestFeedback] = useState<Record<string, { ok: boolean; msg: string }>>({});
  const [selectedCloudProvider, setSelectedCloudProvider] = useState<string>(() =>
    settings.active_asr_provider &&
    (settings.active_asr_provider.startsWith('cloud_') || settings.active_asr_provider === 'notelet_server')
      ? settings.active_asr_provider
      : 'cloud_openai'
  );
  const [remoteAsrModelsByProvider, setRemoteAsrModelsByProvider] = useState<Record<string, string[]>>({});
  const [loadingModelsProvider, setLoadingModelsProvider] = useState<string | null>(null);

  useEffect(() => {
    if (!android && isTauriRuntime()) {
      void apiDetectGpuCapabilities()
        .then((caps) => setGpuCaps(caps))
        .catch(() => {
          // ignore
        });
    }
  }, [android]);

  const realtimeModels = models.filter((m) => m.supports_realtime);
  const whisperModels = realtimeModels.filter((m) => m.provider === 'local_whisper');
  const parakeetModels = realtimeModels.filter((m) => m.provider === 'local_parakeet');
  const qwenModels = realtimeModels.filter((m) => m.provider === 'local_qwen');
  const cloudModels = realtimeModels.filter((m) => !m.is_local);

  const providerKeyFor = (providerId: string) => providerId;
  const getProviderModel = (providerId: string) =>
    (settings.asr_models_by_provider || {})[providerKeyFor(providerId)] || (settings.active_asr_provider === providerId ? (settings.asr_custom_model || '') : '');
  const getProviderEndpoint = (providerId: string) =>
    (settings.asr_endpoints_by_provider || {})[providerKeyFor(providerId)] || (settings.active_asr_provider === providerId ? (settings.asr_custom_endpoint || '') : '');

  const setProviderModel = (providerId: string, model: string) => {
    const nextMap = { ...(settings.asr_models_by_provider || {}), [providerKeyFor(providerId)]: model };
    const patch: Partial<AppSettings> = { asr_models_by_provider: nextMap };
    if (settings.active_asr_provider === providerId || selectedCloudProvider === providerId) {
      patch.asr_custom_model = model;
    }
    onUpdate(patch);
  };

  const setProviderEndpoint = (providerId: string, endpoint: string) => {
    const nextMap = { ...(settings.asr_endpoints_by_provider || {}), [providerKeyFor(providerId)]: endpoint };
    const patch: Partial<AppSettings> = { asr_endpoints_by_provider: nextMap };
    if (settings.active_asr_provider === providerId || selectedCloudProvider === providerId) {
      patch.asr_custom_endpoint = endpoint;
    }
    onUpdate(patch);
  };

  const fetchCloudModelsForProvider = async (providerId: string, opts?: { silent?: boolean; autoSelect?: boolean }) => {
    if (!isTauriRuntime()) return [] as string[];
    setLoadingModelsProvider(providerId);
    try {
      const list = await apiListCloudAsrModels(providerId);
      setRemoteAsrModelsByProvider((prev) => ({ ...prev, [providerId]: list }));
      if (opts?.autoSelect && list.length > 0) {
        const current = getProviderModel(providerId);
        if (!current || !list.includes(current)) {
          setProviderModel(providerId, list[0]);
        }
      }
      if (!opts?.silent) {
        flash(t('{0} 件のモデルを取得しました', [list.length]));
      }
      return list;
    } catch (e) {
      if (!opts?.silent) {
        flash(e instanceof Error ? e.message : String(e));
      }
      return [] as string[];
    } finally {
      setLoadingModelsProvider((prev) => (prev === providerId ? null : prev));
    }
  };

  const saveAsrKeyAndRefresh = async (keyName: string, providerId: string) => {
    const hadValue = Boolean((secretInputs[keyName] || '').trim());
    await onSaveKey(keyName);
    // After save, auto-fetch models for this provider (if key was saved/exists)
    if (hadValue || (secretStatus && (secretStatus as any)[keyName])) {
      void fetchCloudModelsForProvider(providerId, { silent: false, autoSelect: true });
    }
  };

  const renderModelRow = (m: AsrModelInfo) => {
    const selected = settings.active_asr_model_id === m.id;
    const progress = downloadProgress[m.id];
    const cloudKeyMeta =
      m.provider === 'cloud_openai'
        ? { key: 'openai_api_key', label: 'OpenAI API Key', saved: secretStatus?.openai_api_key }
        : m.provider === 'cloud_deepgram'
        ? { key: 'deepgram_api_key', label: 'Deepgram API Key', saved: secretStatus?.deepgram_api_key }
        : m.provider === 'cloud_groq'
        ? { key: 'groq_api_key', label: 'Groq API Key', saved: secretStatus?.groq_api_key }
        : m.provider === 'cloud_stepfun'
        ? { key: 'stepfun_api_key', label: 'StepFun API Key', saved: secretStatus?.stepfun_api_key }
        : m.provider === 'cloud_google'
        ? { key: 'google_stt_api_key', label: 'Google Cloud OAuth2 Token (ya29...)', saved: secretStatus?.google_stt_api_key }
        : m.provider === 'cloud_google_ai_studio'
        ? { key: 'google_ai_studio_api_key', label: 'Google AI Studio (Gemini) API Key (AIza...)', saved: secretStatus?.google_ai_studio_api_key }
        : m.provider === 'cloud_soniox'
        ? { key: 'soniox_api_key', label: 'Soniox API Key', saved: secretStatus?.soniox_api_key }
        : null;

    return (
      <div
        key={m.id}
        className={`model-card-row ${selected ? 'selected' : ''}`}
        style={{ flexDirection: 'column', alignItems: 'stretch', gap: '12px' }}
      >
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '16px', flexWrap: 'wrap' }}>
          <div style={{ display: 'flex', flexDirection: 'column', gap: '4px', minWidth: 0 }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
              <span
                style={{
                  width: '8px',
                  height: '8px',
                  borderRadius: '50%',
                  backgroundColor: selected
                    ? 'var(--accent)'
                    : m.installed
                    ? 'var(--success)'
                    : 'var(--border-strong)',
                }}
              />
              <strong style={{ fontWeight: 600 }}>{m.name.replace(/\s*\([^)]*\)\s*/g, ' ').trim()}</strong>
              {selected && <span className="status-chip ok">{t('使用中')}</span>}
            </div>
            {m.is_local && (
              <span className="text-muted" style={{ fontSize: '11px' }}>
                {t('モデル容量 {0}MB', [m.size_mb])}
              </span>
            )}
          </div>

          <div style={{ display: 'flex', flexDirection: 'column', alignItems: 'flex-end', gap: '8px', flexShrink: 0 }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
              {m.is_local && !m.installed && (
                <button
                  type="button"
                  className="btn btn-secondary btn-sm"
                  disabled={progress !== undefined && progress < 100}
                  onClick={() => onDownloadModel(m.id)}
                >
                  <Download size={14} strokeWidth={1.5} />
                  {progress !== undefined && progress < 100
                    ? `${progress}%`
                    : t('ダウンロード')}
                </button>
              )}

              <button
                type="button"
                className={`btn btn-sm ${selected ? 'btn-primary' : 'btn-secondary'}`}
                disabled={
                  !m.is_compatible ||
                  (m.is_local && !m.installed) ||
                  (!m.is_local && !settings.allow_cloud_asr)
                }
                onClick={() =>
                  onUpdate({
                    active_asr_model_id: m.id,
                    active_asr_provider: m.provider,
                  })
                }
              >
                {selected ? t('使用中') : t('選択する')}
              </button>
            </div>
            {m.is_local && (
              <div style={{ display: 'flex', alignItems: 'center', gap: '4px', flexWrap: 'wrap', justifyContent: 'flex-end' }}>
                <span className="status-chip mono-num">
                  {t('モデル容量 {0}MB', [m.size_mb])}
                </span>
                <span className="status-chip mono-num">
                  {t('メモリ目安 {0}MB', [m.memory_mb])}
                </span>
              </div>
            )}
          </div>
        </div>

        {cloudKeyMeta && (
          <div
            style={{
              display: 'flex',
              alignItems: 'center',
              flexWrap: 'wrap',
              gap: '8px',
              paddingTop: '8px',
              borderTop: '1px solid var(--border-subtle)',
            }}
          >
            <span className={`status-chip ${cloudKeyMeta.saved ? 'ok' : 'warn'}`} style={{ flexShrink: 0 }}>
              {cloudKeyMeta.saved ? t('キー保存済み') : t('キー未設定')}
            </span>
            <input
              type="password"
              className="input input-sm"
              style={{ flex: '1 1 180px', minWidth: 0 }}
              placeholder={
                cloudKeyMeta.saved
                  ? t('{0}（更新する場合のみ入力）', [cloudKeyMeta.label])
                  : t('{0} を入力', [cloudKeyMeta.label])
              }
              value={secretInputs[cloudKeyMeta.key] || ''}
              onChange={(e) =>
                setSecretInputs((p) => ({ ...p, [cloudKeyMeta.key]: e.target.value }))
              }
              onKeyDown={(e) => {
                if (e.key === 'Enter' && (secretInputs[cloudKeyMeta.key] || '').trim()) {
                  e.preventDefault();
                  void onSaveKey(cloudKeyMeta.key);
                }
              }}
              onBlur={() => {
                if ((secretInputs[cloudKeyMeta.key] || '').trim()) {
                  void onSaveKey(cloudKeyMeta.key);
                }
              }}
            />
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              onClick={() => onSaveKey(cloudKeyMeta.key)}
            >
              <Key size={13} strokeWidth={1.5} />
              {t('保存')}
            </button>
            {cloudKeyMeta.saved && isTauriRuntime() && (
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                disabled={testingProvider === m.provider}
                onClick={async () => {
                  setTestingProvider(m.provider);
                  try {
                    const msg = await apiTestCloudAsrConnection(m.provider);
                    setTestFeedback((p) => ({ ...p, [m.id]: { ok: true, msg } }));
                  } catch (e) {
                    setTestFeedback((p) => ({
                      ...p,
                      [m.id]: { ok: false, msg: e instanceof Error ? e.message : String(e) },
                    }));
                  } finally {
                    setTestingProvider(null);
                  }
                }}
              >
                {testingProvider === m.provider ? t('確認中...') : t('接続テスト')}
              </button>
            )}
          </div>
        )}
        {cloudKeyMeta && testFeedback[m.id] && (
          <div
            className={`status-chip ${testFeedback[m.id].ok ? 'ok' : 'danger'}`}
            style={{ alignSelf: 'flex-start', height: 'auto', padding: '4px 12px', whiteSpace: 'normal' }}
          >
            {testFeedback[m.id].msg}
          </div>
        )}
      </div>
    );
  };

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: '16px' }}>
      <div>
        <h2 className="section-title">{t('音声認識 (ASR) モデル')}</h2>
        <p className="text-muted" style={{ margin: '4px 0 0' }}>
          {t('エンジン別にカテゴリ分けされています。用途に合わせて選択してください。')}
        </p>
      </div>

      {!settings.active_asr_model_id && (
        <div role="status" className="surface-subtle">
          {t('ASRモデルが未選択です。利用するモデルを選択してください。')}
        </div>
      )}

      {/* Basic ASR Settings */}
      <RecordingSettingsPanel
        settings={settings}
        mobile={mobile}
        android={android}
        systemAudioDisabled={systemAudioDisabled}
        activeSourceMode={activeSourceMode}
        onSelectSourceMode={onSelectSourceMode}
        onUpdate={onUpdate}
        flash={flash}
      />

      {/* Model Selection Section */}
      <section className="settings-section">
        <h3 className="settings-section-heading">{t('モデル選択')}</h3>
        {/* Category Tabs */}
        <div className="category-tabs" role="tablist" aria-label={t('音声認識エンジンカテゴリ')}>
          {!android && (
            <>
              <button
                type="button"
                className={`category-tab ${asrCategory === 'whisper' ? 'active' : ''}`}
                onClick={() => setAsrCategory('whisper')}
              >
                <OpenAILogo />
                Whisper ({whisperModels.length})
              </button>
              <button
                type="button"
                className={`category-tab ${asrCategory === 'parakeet' ? 'active' : ''}`}
                onClick={() => setAsrCategory('parakeet')}
              >
                <NvidiaLogo />
                Parakeet ({parakeetModels.length})
              </button>
              <button
                type="button"
                className={`category-tab ${asrCategory === 'qwen' ? 'active' : ''}`}
                onClick={() => setAsrCategory('qwen')}
              >
                <QwenLogo />
                Qwen ({qwenModels.length})
              </button>
            </>
          )}
          <button
            type="button"
            className={`category-tab ${asrCategory === 'cloud' ? 'active' : ''}`}
            onClick={() => setAsrCategory('cloud')}
          >
            <Cloud size={14} strokeWidth={1.5} />
            {t('クラウド API ({0})', [cloudModels.length])}
          </button>
        </div>

        {/* Category 1: Local Whisper */}
        {asrCategory === 'whisper' && (
          <div className="stack-md">
            <div className="surface-subtle row-between row-wrap">
              <div className="row-center">
                <strong className="settings-row-title">{t('whisper.cpp 実行エンジン')}</strong>
                <span className={`status-chip ${settings.whisper_cli_path ? 'ok' : ''}`}>
                  {settings.whisper_cli_path ? t('導入済み') : t('未導入')}
                </span>
              </div>
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                disabled={downloadProgress['runtime:whisper'] !== undefined}
                onClick={() => onInstallRuntime('whisper')}
              >
                {settings.whisper_cli_path ? (
                  <RefreshCw size={13} strokeWidth={1.5} />
                ) : (
                  <Download size={13} strokeWidth={1.5} />
                )}
                {downloadProgress['runtime:whisper'] !== undefined
                  ? t('導入中 ({0}%)', [downloadProgress['runtime:whisper']])
                  : settings.whisper_cli_path
                  ? t('GPU/OpenBLAS版へ更新・再導入')
                  : t('ワンクリック導入')}
              </button>
            </div>

            <div className="stack-sm">
              {whisperModels.map(renderModelRow)}
            </div>
          </div>
        )}

        {/* Category 2: Local Parakeet */}
        {asrCategory === 'parakeet' && (
          <div className="stack-md">
            <div className="surface-subtle row-between row-wrap">
              <div className="row-center">
                <strong className="settings-row-title">{t('sherpa-onnx 実行エンジン')}</strong>
                <span className={`status-chip ${settings.parakeet_cli_path ? 'ok' : ''}`}>
                  {settings.parakeet_cli_path ? t('導入済み') : t('未導入')}
                </span>
              </div>
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                disabled={Boolean(settings.parakeet_cli_path) || downloadProgress['runtime:parakeet'] !== undefined}
                onClick={() => onInstallRuntime('parakeet')}
              >
                {settings.parakeet_cli_path ? (
                  <Check size={13} strokeWidth={1.5} />
                ) : (
                  <Download size={13} strokeWidth={1.5} />
                )}
                {settings.parakeet_cli_path
                  ? t('導入済み')
                  : downloadProgress['runtime:parakeet'] !== undefined
                  ? t('導入中 ({0}%)', [downloadProgress['runtime:parakeet']])
                  : t('ワンクリック導入')}
              </button>
            </div>

            <div className="stack-sm">
              {parakeetModels.map(renderModelRow)}
            </div>
          </div>
        )}

        {/* Category 3: Local Qwen */}
        {asrCategory === 'qwen' && (
          <div className="stack-md">
            <div className="surface-subtle row-between row-wrap">
              <div>
                <strong className="settings-row-title">{t('実行エンジン（sherpa-onnx-offline）')}</strong>
                <div className="text-muted">
                  {settings.parakeet_cli_path
                    ? t('設定済み: {0}', [settings.parakeet_cli_path])
                    : t('Qwen3-ASR は Parakeet と共通の sherpa-onnx-offline 実行エンジンが必要です')}
                </div>
              </div>
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                disabled={Boolean(settings.parakeet_cli_path) || downloadProgress['runtime:parakeet'] !== undefined}
                onClick={() => onInstallRuntime('parakeet')}
              >
                {settings.parakeet_cli_path ? (
                  <Check size={13} strokeWidth={1.5} />
                ) : downloadProgress['runtime:parakeet'] !== undefined ? (
                  <Loader2 size={13} strokeWidth={1.5} className="spin" />
                ) : (
                  <Download size={13} strokeWidth={1.5} />
                )}
                {settings.parakeet_cli_path
                  ? t('導入済み')
                  : downloadProgress['runtime:parakeet'] !== undefined
                  ? t('導入中 ({0}%)', [downloadProgress['runtime:parakeet']])
                  : t('ワンクリック導入')}
              </button>
            </div>

            <div className="stack-sm">
              {qwenModels.map(renderModelRow)}
            </div>
          </div>
        )}

        {/* Category 4: Cloud ASR */}
        {asrCategory === 'cloud' && (
          <div className="stack-md">
            {!settings.allow_cloud_asr && (
              <div
                className="surface-subtle"
                style={{
                  borderLeft: '3px solid var(--accent)',
                  fontSize: '12px',
                  lineHeight: 1.5,
                }}
              >
                <strong>{t('クラウド音声認識の使い方（3ステップ）')}</strong>
                <div className="text-muted" style={{ marginTop: '2px' }}>
                  {t('① 下のスイッチを ON（または下のAPIキーを保存すると自動ON） → ② 使いたいサービスのAPIキーを保存 → ③「選択する」をクリック')}
                </div>
              </div>
            )}
            <label className="surface-subtle row-between" style={{ cursor: 'pointer' }}>
              <div className="settings-row-label">
                <strong className="settings-row-title">{t('クラウド音声認識を有効にする')}</strong>
                <span className="text-muted">{t('有効時のみ、選択したクラウドAPIへ音声を送信します（録音中は約3秒ごとにリアルタイム文字起こし、停止時に全体で最終確定します）')}</span>
              </div>
              <input
                type="checkbox"
                checked={settings.allow_cloud_asr}
                onChange={(e) => onUpdate({ allow_cloud_asr: e.target.checked })}
              />
            </label>

            <div className="stack-xs">
              <span className="text-muted" style={{ fontSize: '12px', fontWeight: 600 }}>
                {t('接続先プロバイダー')}
              </span>
              <div style={{ display: 'flex', flexWrap: 'wrap', gap: '6px' }}>
                {[
                  { id: 'cloud_openai', label: 'OpenAI' },
                  { id: 'cloud_google_ai_studio', label: 'Google AI Studio (Gemini)' },
                  { id: 'cloud_google', label: 'Google Cloud STT' },
                  { id: 'cloud_groq', label: 'Groq' },
                  { id: 'cloud_deepgram', label: 'Deepgram' },
                  { id: 'cloud_stepfun', label: 'StepFun' },
                  { id: 'cloud_soniox', label: 'Soniox' },
                  { id: 'notelet_server', label: 'Notelet-Server' },
                ].map((p) => (
                  <button
                    key={p.id}
                    type="button"
                    className={`chip-filter ${selectedCloudProvider === p.id ? 'active' : ''}`}
                    onClick={() => {
                      setSelectedCloudProvider(p.id);
                      const primary = cloudModels.find((m) => m.provider === p.id);
                      if (primary) {
                        const perModel =
                          (settings.asr_models_by_provider || {})[p.id] ||
                          (settings.active_asr_provider === p.id ? settings.asr_custom_model || '' : '');
                        const perEndpoint =
                          (settings.asr_endpoints_by_provider || {})[p.id] ??
                          (settings.active_asr_provider === p.id ? settings.asr_custom_endpoint ?? '' : '');
                        onUpdate({
                          active_asr_provider: primary.provider,
                          active_asr_model_id: primary.id,
                          asr_custom_model: perModel,
                          asr_custom_endpoint: perEndpoint,
                        });
                      }
                    }}
                  >
                    {p.label}
                  </button>
                ))}
              </div>
            </div>

            {(() => {
              const primaryModel = cloudModels.find((m) => m.provider === selectedCloudProvider);
              const isProviderActive = primaryModel && settings.active_asr_provider === selectedCloudProvider;
              const providerNameMap: Record<string, string> = {
                cloud_openai: 'OpenAI',
                cloud_deepgram: 'Deepgram',
                cloud_groq: 'Groq',
                cloud_stepfun: 'StepFun',
                cloud_google: 'Google Cloud STT',
                cloud_google_ai_studio: 'Google AI Studio (Gemini)',
                cloud_soniox: 'Soniox',
                notelet_server: 'Notelet-Server',
              };
              const providerName = providerNameMap[selectedCloudProvider] || selectedCloudProvider;
              const keyInfo =
                selectedCloudProvider === 'cloud_openai'
                  ? { key: 'openai_api_key', label: 'OpenAI API Key', saved: secretStatus?.openai_api_key }
                  : selectedCloudProvider === 'cloud_deepgram'
                  ? { key: 'deepgram_api_key', label: 'Deepgram API Key', saved: secretStatus?.deepgram_api_key }
                  : selectedCloudProvider === 'cloud_groq'
                  ? { key: 'groq_api_key', label: 'Groq API Key', saved: secretStatus?.groq_api_key }
                  : selectedCloudProvider === 'cloud_stepfun'
                  ? { key: 'stepfun_api_key', label: 'StepFun API Key', saved: secretStatus?.stepfun_api_key }
                  : selectedCloudProvider === 'cloud_google'
                  ? { key: 'google_stt_api_key', label: 'Google Cloud OAuth2 Token (ya29...)', saved: secretStatus?.google_stt_api_key }
                  : selectedCloudProvider === 'cloud_google_ai_studio'
                  ? { key: 'google_ai_studio_api_key', label: 'Google AI Studio API Key (AIza...)', saved: secretStatus?.google_ai_studio_api_key }
                  : selectedCloudProvider === 'cloud_soniox'
                  ? { key: 'soniox_api_key', label: 'Soniox API Key', saved: secretStatus?.soniox_api_key }
                  : null;
              const selectedModel = getProviderModel(selectedCloudProvider);
              const providerEndpoint = getProviderEndpoint(selectedCloudProvider);
              const modelsForProvider = remoteAsrModelsByProvider[selectedCloudProvider] || [];
              const isLoadingModels = loadingModelsProvider === selectedCloudProvider;
              const canUseProvider = Boolean(primaryModel) && (selectedCloudProvider === 'notelet_server' ? Boolean(selectedModel) : Boolean(keyInfo?.saved || (secretInputs[keyInfo?.key || ''] || '').trim()) && Boolean(selectedModel));
              return (
                <div className="surface-card stack-sm">
                  <div className="row-between">
                    <strong>{providerName}</strong>
                    {isProviderActive ? (
                      <span className="status-chip ok">{t('使用中')}</span>
                    ) : (
                      primaryModel && (
                        <button
                          type="button"
                          className="btn btn-primary btn-sm"
                          disabled={!canUseProvider}
                          onClick={() => {
                            onUpdate({
                              active_asr_provider: primaryModel.provider,
                              active_asr_model_id: primaryModel.id,
                              asr_custom_model: selectedModel,
                              asr_custom_endpoint: providerEndpoint,
                            });
                          }}
                        >
                          {t('この接続先を使用')}
                        </button>
                      )
                    )}
                  </div>
                  <div className="text-muted" style={{ fontSize: '12px' }}>
                    {t('① APIキー/接続先を登録 → ② モデル一覧を取得 → ③ モデルを1つ選択')}
                  </div>

                  {selectedCloudProvider === 'notelet_server' ? (
                    <div className="stack-sm">
                      <div className="text-muted" style={{ fontSize: '12px' }}>
                        {t('「設定 ＞ 同期 ＞ セルフホストサーバー (Notelet-Server)」に登録したサーバーURLとトークンを使用します。')}
                      </div>
                      <div className="stack-xs">
                        <label className="text-muted" style={{ fontSize: '12px', fontWeight: 600 }}>
                          {t('接続先URL（任意・上書き）')}
                        </label>
                        <input
                          type="url"
                          className="input"
                          value={providerEndpoint}
                          onChange={(e) => setProviderEndpoint(selectedCloudProvider, e.target.value)}
                          placeholder="http://100.x.y.z:8787"
                        />
                      </div>
                    </div>
                  ) : (
                    <>
                      {keyInfo && (
                        <div className="stack-xs">
                          <div className="row-between">
                            <label className="text-muted" style={{ fontSize: '12px', fontWeight: 600 }}>
                              {t('1. {0}', [keyInfo.label])}
                            </label>
                            <span className={`status-chip ${keyInfo.saved ? 'ok' : 'warn'}`}>
                              {keyInfo.saved ? t('保存済み') : t('未設定')}
                            </span>
                          </div>
                          <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
                            <input
                              type="password"
                              className="input"
                              style={{ flex: '1 1 200px', minWidth: 0 }}
                              placeholder={keyInfo.saved ? t('保存済み（更新する場合のみ入力）') : t('APIキーを入力')}
                              value={secretInputs[keyInfo.key] || ''}
                              onChange={(e) =>
                                setSecretInputs((p) => ({ ...p, [keyInfo.key]: e.target.value }))
                              }
                              onBlur={() => {
                                if ((secretInputs[keyInfo.key] || '').trim()) {
                                  void saveAsrKeyAndRefresh(keyInfo.key, selectedCloudProvider);
                                }
                              }}
                            />
                            <button
                              type="button"
                              className="btn btn-primary btn-sm"
                              onClick={() => void saveAsrKeyAndRefresh(keyInfo.key, selectedCloudProvider)}
                            >
                              <Key size={14} strokeWidth={1.5} />
                              {t('保存')}
                            </button>
                          </div>
                        </div>
                      )}

                      <div className="stack-xs">
                        <label className="text-muted" style={{ fontSize: '12px', fontWeight: 600 }}>
                          {t('接続先URL（任意）')}
                        </label>
                        <input
                          type="url"
                          className="input"
                          value={providerEndpoint}
                          onChange={(e) => setProviderEndpoint(selectedCloudProvider, e.target.value)}
                          placeholder="https://api.example.com"
                        />
                      </div>
                    </>
                  )}

                  <div className="stack-xs">
                    <div className="row-between" style={{ gap: '8px', flexWrap: 'wrap' }}>
                      <label className="text-muted" style={{ fontSize: '12px', fontWeight: 600 }}>
                        {t('2. 利用可能なモデル')}
                      </label>
                      <button
                        type="button"
                        className="btn btn-secondary btn-sm"
                        disabled={isLoadingModels}
                        onClick={() => void fetchCloudModelsForProvider(selectedCloudProvider, { autoSelect: true })}
                      >
                        {isLoadingModels ? t('取得中...') : t('モデル一覧を取得')}
                      </button>
                    </div>
                    {modelsForProvider.length === 0 && !isLoadingModels && (
                      <div className="text-muted" style={{ fontSize: '12px' }}>
                        {t('APIキー保存後に自動取得されます。必要なら手動で取得してください。')}
                      </div>
                    )}
                  </div>

                  <div className="stack-xs">
                    <label className="text-muted" htmlFor="asr-model-select" style={{ fontSize: '12px', fontWeight: 600 }}>
                      {t('3. 使用モデル（1つ選択）')}
                    </label>
                    <select
                      id="asr-model-select"
                      className="input"
                      aria-label={t('使用モデル')}
                      value={selectedModel}
                      onChange={(e) => setProviderModel(selectedCloudProvider, e.target.value)}
                    >
                      <option value="">{t('モデルを選択してください')}</option>
                      {modelsForProvider.map((id) => (
                        <option key={id} value={id}>{id}</option>
                      ))}
                      {selectedModel && !modelsForProvider.includes(selectedModel) && (
                        <option value={selectedModel}>{selectedModel}</option>
                      )}
                    </select>
                  </div>
                </div>
              );
            })()}
          </div>
        )}
      </section>

      {/* Advanced ASR Settings (Collapsible) */}
      <details className="settings-advanced">
        <summary className="settings-advanced-summary">
          {t('高度な音声・認識設定（音量倍率・GPU・話者分離・手動パス）')}
        </summary>
        <div className="settings-advanced-body">
          <div style={{ display: 'grid', gridTemplateColumns: mobile || systemAudioDisabled ? '1fr' : '1fr 1fr', gap: '12px', fontSize: '12px' }}>
            <label className="stack-xs">
              <span className="settings-row-title">{t('マイク音量倍率: {0}x', [(settings.mic_gain ?? 1.0).toFixed(1)])}</span>
              <input
                type="range"
                min="0.2"
                max="2.5"
                step="0.1"
                value={settings.mic_gain ?? 1.0}
                onChange={(e) => onUpdate({ mic_gain: Number(e.target.value) })}
              />
            </label>
            {!systemAudioDisabled && (
              <label className="stack-xs">
                <span className="settings-row-title">{t('システム音声倍率: {0}x', [(settings.system_gain ?? 1.0).toFixed(1)])}</span>
                <input
                  type="range"
                  min="0.2"
                  max="2.5"
                  step="0.1"
                  value={settings.system_gain ?? 1.0}
                  onChange={(e) => onUpdate({ system_gain: Number(e.target.value) })}
                />
              </label>
            )}
          </div>

          <div className="settings-row">
            <label htmlFor="enable-local-diarization" className="settings-row-label" style={{ cursor: 'pointer' }}>
              <span className="settings-row-title">
                {t('ローカル文字起こしで簡易話者分離を行う（無音の間隔と疑問文から話者A/Bを推定）')}
              </span>
            </label>
            <div className="settings-row-control">
              <input
                id="enable-local-diarization"
                type="checkbox"
                checked={Boolean(settings.enable_local_diarization)}
                onChange={(e) => onUpdate({ enable_local_diarization: e.target.checked })}
              />
            </div>
          </div>

          {!android && (
            <>
              <div className="settings-row">
                <label htmlFor="enable-gpu-asr" className="settings-row-label" style={{ cursor: 'pointer' }}>
                  <span className="settings-row-title">
                    {t('GPU アクセラレータを有効にする（CUDA / Metal・エラー時は自動でCPUへフォールバック）')}
                  </span>
                </label>
                <div className="settings-row-control">
                  {gpuCaps && (
                    <span className={`status-chip ${gpuCaps.has_cuda || gpuCaps.has_metal ? 'ok' : ''}`}>
                      {t('検出: {0}', [gpuCaps.gpu_name])}
                    </span>
                  )}
                  <input
                    id="enable-gpu-asr"
                    type="checkbox"
                    checked={settings.enable_gpu_asr ?? true}
                    onChange={(e) => onUpdate({ enable_gpu_asr: e.target.checked })}
                  />
                </div>
              </div>

              <div className="settings-row">
                <div className="settings-row-label">
                  <span className="settings-row-title">{t('whisper.cpp 実行エンジン')} — {t('実行バイナリのパスを手動で指定する')}</span>
                </div>
                <div className="settings-row-control" style={{ flex: '1 1 220px' }}>
                  <input
                    type="text"
                    className="input mono-num"
                    placeholder={t('例: {0}', ['C:\\tools\\whisper-cli.exe'])}
                    value={settings.whisper_cli_path}
                    onChange={(e) => onUpdate({ whisper_cli_path: e.target.value })}
                  />
                </div>
              </div>

              <div className="settings-row">
                <div className="settings-row-label">
                  <span className="settings-row-title">{t('sherpa-onnx 実行エンジン')} — {t('実行バイナリのパスを手動で指定する')}</span>
                </div>
                <div className="settings-row-control" style={{ flex: '1 1 220px' }}>
                  <input
                    type="text"
                    className="input mono-num"
                    placeholder={t('例: {0}', ['C:\\tools\\sherpa-onnx-offline.exe'])}
                    value={settings.parakeet_cli_path}
                    onChange={(e) => onUpdate({ parakeet_cli_path: e.target.value })}
                  />
                </div>
              </div>
            </>
          )}
        </div>
      </details>
    </div>
  );
};
