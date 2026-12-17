import React, { useEffect, useRef, useState } from 'react';
import {
  Check,
  Cloud,
  Download,
  FolderOpen,
  HardDrive,
  Key,
  Keyboard,
  Loader2,
  Mic,
  Plus,
  RefreshCw,
  Sparkles,
  Square,
  Trash2,
} from 'lucide-react';
import {
  AppDataSnapshot,
  AppSettings,
  AsrModelInfo,
  AudioCaptureCapabilities,
  AudioDeviceInfo,
  AudioSourceMode,
  DEFAULT_SUMMARY_PRESETS,
  Folder,
  GpuCapabilities,
  Note,
  SecretStatus,
  StorageStats,
  SummaryPreset,
  SyncSseStatusEvent,
  SyncStatusEvent,
  UpdateCheckResult,
} from '../types';
import { UpdateSettingsPanel } from './settings/UpdateSettingsPanel';
import { SyncSettingsPanel } from './settings/SyncSettingsPanel';
import { ApiUsagePanel } from './settings/ApiUsagePanel';
import { ImportSettingsPanel } from './settings/ImportSettingsPanel';
import {
  apiCompressRetainedAudio,
  apiDetectGpuCapabilities,
  apiGetStorageStats,
  apiListAudioDevices,
  apiOpenStorageFolder,
  apiStartMicTest,
  apiStopMicTest,
  apiTestCloudAsrConnection,
  apiListCloudAsrModels,
  apiListLlmModels,
  apiTestLlmConnection,
  isTauriRuntime,
} from '../lib/tauri';
import { useTauriEvent } from '../lib/tauriEvents';
import { sanitizeUserErrorText } from '../lib/format';
import { isAndroidRuntime, useMobileLayout } from '../lib/platform';
import { t } from '../i18n';

declare const __APP_VERSION__: string | undefined;

interface SettingsViewProps {
  settings: AppSettings;
  models: AsrModelInfo[];
  secretStatus: SecretStatus | null;
  downloadProgress: Record<string, number>;
  updateProgress: number | null;
  onSaveSettings: (next: AppSettings) => Promise<void>;
  onDownloadModel: (modelId: string) => Promise<void>;
  onInstallRuntime: (kind: 'whisper' | 'parakeet') => Promise<void>;
  onCheckUpdate: () => Promise<UpdateCheckResult>;
  onInstallUpdate: () => Promise<string>;
  onSetSecret: (key: string, value: string) => Promise<void>;
  onExportAll: () => Promise<string | void>;
  onPurgeAll: () => Promise<void>;
  folders?: Folder[];
  notes?: Note[];
  onImportNotes?: (notes: Note[]) => Promise<void>;
  onRestoreBackup?: (jsonText: string) => Promise<void>;
  onExportObsidianZip?: () => Promise<string | void> | string | void;
  audioCaptureCapabilities?: AudioCaptureCapabilities;
  effectiveSourceMode?: AudioSourceMode;
  onSelectSourceMode?: (mode: AudioSourceMode) => Promise<void> | void;
  syncStatus?: SyncStatusEvent | null;
  sseStatus?: SyncSseStatusEvent | null;
  conflictCount?: number;
  onOpenConflicts?: () => void;
  onConflictsChanged?: () => Promise<void> | void;
  onBeforeSync?: () => Promise<void> | void;
  onSyncSnapshot?: (snapshot: AppDataSnapshot) => void;
  onRefreshAll?: () => Promise<void> | void;
}

type SettingsTab = 'asr' | 'llm' | 'shortcuts' | 'sync' | 'storage' | 'import' | 'update';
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

export const SettingsView: React.FC<SettingsViewProps> = ({
  settings,
  models,
  secretStatus,
  downloadProgress,
  updateProgress,
  onSaveSettings,
  onDownloadModel,
  onInstallRuntime,
  onCheckUpdate,
  onInstallUpdate,
  onSetSecret,
  onExportAll,
  onPurgeAll,
  folders = [],
  notes = [],
  onImportNotes,
  onRestoreBackup,
  onExportObsidianZip,
  audioCaptureCapabilities,
  effectiveSourceMode,
  onSelectSourceMode,
  syncStatus,
  sseStatus,
  conflictCount,
  onOpenConflicts,
  onConflictsChanged,
  onBeforeSync,
  onSyncSnapshot,
  onRefreshAll,
}) => {
  const mobile = useMobileLayout();
  const android = isAndroidRuntime();
  const systemAudioDisabled = android && audioCaptureCapabilities?.supports_system_audio === false;
  const activeSourceMode: AudioSourceMode = systemAudioDisabled
    ? 'mic'
    : (effectiveSourceMode ?? settings.audio_source_mode ?? 'mic');
  const [tab, setTab] = useState<SettingsTab>('asr');
  const [asrCategory, setAsrCategory] = useState<AsrCategory>(() => {
    if (isAndroidRuntime()) return 'cloud';
    if (settings.active_asr_provider === 'local_parakeet') return 'parakeet';
    if (settings.active_asr_provider === 'local_qwen') return 'qwen';
    if (settings.active_asr_provider.startsWith('cloud_') || settings.active_asr_provider === 'notelet_server') return 'cloud';
    return 'whisper';
  });
  const [secretInputs, setSecretInputs] = useState<Record<string, string>>({});
  const [statusMessage, setStatusMessage] = useState<string | null>(null);
  const [confirmPurge, setConfirmPurge] = useState(false);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [installingUpdate, setInstallingUpdate] = useState(false);
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResult | null>(null);
  const [updateError, setUpdateError] = useState<string | null>(null);
  const [storageStats, setStorageStats] = useState<StorageStats | null>(null);
  const [compressingAudio, setCompressingAudio] = useState(false);
  const [gpuCaps, setGpuCaps] = useState<GpuCapabilities | null>(null);
  const [testingProvider, setTestingProvider] = useState<string | null>(null);
  const [testFeedback, setTestFeedback] = useState<Record<string, { ok: boolean; msg: string }>>({});
  const [micTestResult, setMicTestResult] = useState<{
    active: boolean;
    rms: number;
    peak?: number;
    elapsed_ms: number;
    device_name: string;
  } | null>(null);
  const [testingMic, setTestingMic] = useState(false);
  const micTestSessionRef = useRef(0);
  const [audioDevices, setAudioDevices] = useState<AudioDeviceInfo[]>([]);
  const [refreshingAudioDevices, setRefreshingAudioDevices] = useState(false);
  const [appVersion, setAppVersion] = useState<string>(
    typeof __APP_VERSION__ !== 'undefined' ? __APP_VERSION__ : ''
  );

  useEffect(() => {
    if (tab === 'asr' && isTauriRuntime()) {
      if (!android) {
        void apiDetectGpuCapabilities()
          .then((caps) => setGpuCaps(caps))
          .catch(() => {
            // ignore
          });
      }
      void apiListAudioDevices()
        .then(setAudioDevices)
        .catch(() => {
          // ignore
        });
    }
    if (tab === 'update' && isTauriRuntime()) {
      void import('@tauri-apps/api/app')
        .then(({ getVersion }) => getVersion())
        .then((v) => setAppVersion(v))
        .catch(() => {
          // ignore
        });
      if (!updateInfo && !checkingUpdate) {
        setCheckingUpdate(true);
        setUpdateError(null);
        void onCheckUpdate()
          .then((res) => setUpdateInfo(res))
          .catch((e) => setUpdateError(e instanceof Error ? e.message : String(e)))
          .finally(() => setCheckingUpdate(false));
      }
    }
    if (tab === 'storage' && isTauriRuntime()) {
      void apiGetStorageStats()
        .then((st) => setStorageStats(st))
        .catch(() => {
          // ignore
        });
    }
  }, [tab]);

  const formatBytes = (bytes: number) => {
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  };

  const flashTimerRef = React.useRef<number | null>(null);
  React.useEffect(() => {
    return () => {
      if (flashTimerRef.current !== null) {
        window.clearTimeout(flashTimerRef.current);
      }
    };
  }, []);

  const flash = (msg: string) => {
    setStatusMessage(msg);
    if (flashTimerRef.current !== null) {
      window.clearTimeout(flashTimerRef.current);
    }
    flashTimerRef.current = window.setTimeout(() => {
      setStatusMessage(null);
      flashTimerRef.current = null;
    }, 3200);
  };

  // マイクテストはバックエンドが継続的にレベルを配信する。終了イベントで自動的に停止する。
  useTauriEvent<{
    session: number;
    active: boolean;
    device_name: string;
    rms: number;
    peak?: number;
    elapsed_ms: number;
    error?: string | null;
  }>('mic-test-level', (payload) => {
    // 停止直後の古いセッションのイベントは無視する。
    if (payload.session !== micTestSessionRef.current) return;
    if (payload.error) {
      setTestingMic(false);
      flash(t('マイクテスト失敗: {0}', [payload.error]));
      return;
    }
    setMicTestResult({
      active: payload.active,
      rms: payload.rms,
      peak: payload.peak,
      elapsed_ms: payload.elapsed_ms,
      device_name: payload.device_name,
    });
    setTestingMic(payload.active);
  }, []);

  useEffect(() => {
    return () => {
      if (isTauriRuntime()) void apiStopMicTest().catch(() => {});
    };
  }, []);

  // 設定の別タブへ移動したらマイクテストを止める（録音デバイスを解放する）。
  useEffect(() => {
    if (tab !== 'asr' && testingMic) {
      micTestSessionRef.current = 0;
      void apiStopMicTest().catch(() => {});
      setTestingMic(false);
    }
  }, [tab]);

  const refreshAudioDevices = async () => {
    setRefreshingAudioDevices(true);
    try {
      setAudioDevices(await apiListAudioDevices());
    } catch (e) {
      flash(t('マイク入力元の更新に失敗しました: {0}', [e instanceof Error ? e.message : String(e)]));
    } finally {
      setRefreshingAudioDevices(false);
    }
  };

  const update = (patch: Partial<AppSettings>) => {
    void onSaveSettings({ ...settings, ...patch });
  };

  const savingKeysRef = useRef<Record<string, boolean>>({});

  const saveKey = async (keyName: string) => {
    if (savingKeysRef.current[keyName]) {
      return;
    }
    const val = (secretInputs[keyName] || '').trim();
    if (!val) {
      flash(t('設定を保存しました'));
      return;
    }
    savingKeysRef.current[keyName] = true;
    setSecretInputs((prev) => ({ ...prev, [keyName]: '' }));
    try {
      await onSetSecret(keyName, val);
      const isCloudAsrKey =
        keyName === 'openai_api_key' ||
        keyName === 'deepgram_api_key' ||
        keyName === 'groq_api_key' ||
        keyName === 'stepfun_api_key' ||
        keyName === 'google_stt_api_key' ||
        keyName === 'google_ai_studio_api_key' ||
        keyName === 'soniox_api_key';
      if (isCloudAsrKey && !settings.allow_cloud_asr) {
        await onSaveSettings({ ...settings, allow_cloud_asr: true });
        flash(t('APIキーを保存し、クラウド音声認識を有効化しました'));
      } else {
        flash(t('APIキーを暗号化して保存しました'));
      }
    } catch (e) {
      setSecretInputs((prev) => ({ ...prev, [keyName]: val }));
      flash(t('APIキーの保存に失敗しました: {0}', [e instanceof Error ? e.message : String(e)]));
    } finally {
      savingKeysRef.current[keyName] = false;
    }
  };

  const realtimeModels = models.filter((m) => m.supports_realtime);
  const whisperModels = realtimeModels.filter((m) => m.provider === 'local_whisper');
  const parakeetModels = realtimeModels.filter((m) => m.provider === 'local_parakeet');
  const qwenModels = realtimeModels.filter((m) => m.provider === 'local_qwen');
  const cloudModels = realtimeModels.filter((m) => !m.is_local);
  const [selectedCloudProvider, setSelectedCloudProvider] = useState<string>(() =>
    settings.active_asr_provider &&
    (settings.active_asr_provider.startsWith('cloud_') || settings.active_asr_provider === 'notelet_server')
      ? settings.active_asr_provider
      : 'cloud_openai'
  );
  const [remoteAsrModelsByProvider, setRemoteAsrModelsByProvider] = useState<Record<string, string[]>>({});
  const [loadingModelsProvider, setLoadingModelsProvider] = useState<string | null>(null);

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
    update(patch);
  };

  const setProviderEndpoint = (providerId: string, endpoint: string) => {
    const nextMap = { ...(settings.asr_endpoints_by_provider || {}), [providerKeyFor(providerId)]: endpoint };
    const patch: Partial<AppSettings> = { asr_endpoints_by_provider: nextMap };
    if (settings.active_asr_provider === providerId || selectedCloudProvider === providerId) {
      patch.asr_custom_endpoint = endpoint;
    }
    update(patch);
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
    await saveKey(keyName);
    // After save, auto-fetch models for this provider (if key was saved/exists)
    if (hadValue || (secretStatus && (secretStatus as any)[keyName])) {
      void fetchCloudModelsForProvider(providerId, { silent: false, autoSelect: true });
    }
  };
  const [remoteLlmModels, setRemoteLlmModels] = useState<string[]>([]);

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
                  update({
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
                  void saveKey(cloudKeyMeta.key);
                }
              }}
              onBlur={() => {
                if ((secretInputs[cloudKeyMeta.key] || '').trim()) {
                  void saveKey(cloudKeyMeta.key);
                }
              }}
            />
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              onClick={() => saveKey(cloudKeyMeta.key)}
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

  const navGroups: {
    heading: string;
    items: {
      id: SettingsTab;
      label: string;
      icon: React.ComponentType<{ size?: number; strokeWidth?: number }>;
    }[];
  }[] = [
    {
      heading: t('AIモデル'),
      items: [
        { id: 'asr', label: t('音声認識 (ASR)'), icon: Mic },
        { id: 'llm', label: t('エージェント (LLM)'), icon: Sparkles },
      ],
    },
    {
      heading: t('データ管理'),
      items: [
        { id: 'sync', label: t('同期'), icon: Cloud },
        { id: 'storage', label: t('ストレージ'), icon: HardDrive },
        { id: 'import', label: t('インポート'), icon: Download },
      ],
    },
    {
      heading: t('一般'),
      items: [
        { id: 'shortcuts', label: android ? t('外観・通知') : t('ショートカット・再生'), icon: Keyboard },
        { id: 'update', label: t('アップデート'), icon: RefreshCw },
      ],
    },
  ];

  const activeLlmSecretMeta =
    settings.llm_provider === 'openai'
      ? {
          key: 'llm_openai_api_key',
          label: 'OpenAI API Key',
          saved: secretStatus?.llm_openai_api_key || secretStatus?.openai_api_key,
        }
      : settings.llm_provider === 'openai_compatible'
      ? {
          key: 'llm_openai_compatible_api_key',
          label: t('OpenAI互換 API Key'),
          saved:
            secretStatus?.llm_openai_compatible_api_key ||
            secretStatus?.llm_openai_api_key ||
            secretStatus?.openai_api_key,
        }
      : settings.llm_provider === 'anthropic'
      ? { key: 'llm_anthropic_api_key', label: 'Anthropic API Key', saved: secretStatus?.llm_anthropic_api_key }
      : settings.llm_provider === 'gemini'
      ? { key: 'llm_gemini_api_key', label: 'Gemini API Key', saved: secretStatus?.llm_gemini_api_key }
      : null;

  return (
    <div className="settings-layout">
      {/* Left Sidebar Navigation */}
      <aside className="settings-sidebar" aria-label={t('設定メニュー')}>
        {navGroups.map((group) => (
          <div key={group.heading} className="settings-sidebar-group">
            <div className="settings-sidebar-title">{group.heading}</div>
            {group.items.map((item) => {
              const Icon = item.icon;
              const isActive = tab === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  className={`nav-item ${isActive ? 'active' : ''}`}
                  onClick={() => setTab(item.id)}
                >
                  <Icon size={15} strokeWidth={1.5} />
                  <span>{item.label}</span>
                </button>
              );
            })}
          </div>
        ))}
      </aside>

      {/* Right Content Body */}
      <div className="settings-body" style={{ scrollbarGutter: 'stable' }}>
        {statusMessage && (
          <div className="status-chip ok" style={{ alignSelf: 'flex-start' }}>
            <Check size={14} strokeWidth={1.5} />
            {statusMessage}
          </div>
        )}

        {/* 1. ASR Settings — Categorized */}
        {tab === 'asr' && (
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
            <section className="settings-section">
              <h3 className="settings-section-heading">{t('基本設定')}</h3>
              <div className="settings-group-card">
                <div className="settings-row">
                  <div className="settings-row-label">
                    <span className="settings-row-title">{t('認識言語（全モデル共通）')}</span>
                  </div>
                  <div className="settings-row-control">
                    <select
                      className="select"
                      style={{ width: 'min(100%, 180px)' }}
                      value={settings.language}
                      onChange={(e) => update({ language: e.target.value })}
                    >
                      <option value="ja">{t('日本語 (ja)')}</option>
                      <option value="en">{t('英語 (en)')}</option>
                      <option value="auto">{t('自動判定')}</option>
                    </select>
                  </div>
                </div>

                <div className="settings-row">
                  <label htmlFor="pref-realtime-transcription" className="settings-row-label" style={{ cursor: 'pointer' }}>
                    <span className="settings-row-title">
                      {t('リアルタイム文字起こしを有効にする')}
                    </span>
                    <span className="text-muted">
                      {t('ON: 録音中に 1 セッション WebSocket でリアルタイム文字起こし（完了後の二重送信なし）。OFF: 非リアルタイム（録音停止後にまとめて文字起こし）。')}
                    </span>
                  </label>
                  <div className="settings-row-control">
                    <input
                      id="pref-realtime-transcription"
                      type="checkbox"
                      checked={settings.realtime_transcription_enabled !== false}
                      onChange={(e) => update({ realtime_transcription_enabled: e.target.checked })}
                    />
                  </div>
                </div>

                <div className="settings-row">
                  <div className="settings-row-label">
                    <span className="settings-row-title">{t('録音ソース')}</span>
                    <span className="text-muted">
                      {systemAudioDisabled
                        ? t('本体の音・両方の録音は Android 10（API 29）以上で利用できます。現在はマイク録音のみ使用できます。')
                        : android
                          ? t('マイク・本体の音・両方から録音ソースを選べます（Android 10 以上では録音開始時に許可ダイアログが表示されます）')
                          : t('マイク・本体の音・両方から録音ソースを選べます')}
                    </span>
                  </div>
                  <div className="settings-row-control" style={{ gap: '4px' }}>
                    {(
                      [
                        { id: 'mic', label: t('マイク') },
                        { id: 'system', label: t('本体音声') },
                        { id: 'both', label: t('両方') },
                      ] as const
                    ).map((opt) => (
                      <button
                        key={opt.id}
                        type="button"
                        className={`tab-btn ${activeSourceMode === opt.id ? 'active' : ''}`}
                        style={{ height: '32px', padding: '0 12px', fontSize: '12px' }}
                        disabled={opt.id !== 'mic' && systemAudioDisabled}
                        onClick={() => {
                          if (onSelectSourceMode) {
                            void onSelectSourceMode(opt.id);
                          } else {
                            update({ audio_source_mode: opt.id });
                          }
                        }}
                      >
                        {opt.label}
                      </button>
                    ))}
                  </div>
                </div>

                <div className="settings-row">
                  <div className="settings-row-label">
                    <span className="settings-row-title">{t('マイク入力元')}</span>
                    <span className="text-muted">
                      {t('録音前にマイクの反応と、マイク／PC音声（両方録音時）の音量倍率を確認・調整できます')}
                    </span>
                  </div>
                  <div className="settings-row-control" style={{ flex: '1 1 240px', justifyContent: 'flex-end', minWidth: 0 }}>
                    <select
                      aria-label={t('マイク入力元')}
                      className="select"
                      style={{ flex: '1 1 160px', minWidth: 0, maxWidth: mobile ? '100%' : '280px' }}
                      value={settings.preferred_mic_device_id ?? ''}
                      onChange={(e) => update({ preferred_mic_device_id: e.target.value || null })}
                    >
                      <option value="">{t('既定のマイク (自動)')}</option>
                      {audioDevices
                        .filter((device) => device.kind === 'input')
                        .map((device) => (
                          <option key={device.id} value={device.id}>
                            {device.name}
                          </option>
                        ))}
                    </select>
                    {isTauriRuntime() && (
                      <>
                        <button
                          type="button"
                          className="btn btn-secondary btn-icon"
                          aria-label={t('マイク入力元を再読み込み')}
                          title={t('マイク入力元を再読み込み')}
                          disabled={refreshingAudioDevices}
                          onClick={() => void refreshAudioDevices()}
                        >
                          <RefreshCw size={14} className={refreshingAudioDevices ? 'spin' : undefined} />
                        </button>
                        <button
                          type="button"
                          className={`btn btn-sm ${testingMic ? 'btn-primary' : 'btn-secondary'}`}
                          onClick={async () => {
                            if (testingMic) {
                              micTestSessionRef.current = 0;
                              await apiStopMicTest().catch(() => {});
                              setTestingMic(false);
                              return;
                            }
                            setMicTestResult(null);
                            setTestingMic(true);
                            try {
                              const session = await apiStartMicTest(settings.preferred_mic_device_id ?? null);
                              micTestSessionRef.current = session;
                            } catch (e) {
                              setTestingMic(false);
                              flash(t('マイクテスト失敗: {0}', [e instanceof Error ? e.message : String(e)]));
                            }
                          }}
                        >
                          {testingMic ? (
                            <>
                              <Square size={12} strokeWidth={2} />
                              {t('テストを停止')}
                            </>
                          ) : (
                            <>
                              <Mic size={12} strokeWidth={2} />
                              {t('マイクをテスト')}
                            </>
                          )}
                        </button>
                      </>
                    )}
                  </div>
                </div>

                {micTestResult && (
                  <div className="mic-level-row" role="status" aria-label={t('マイク入力レベル')}>
                    <span className="text-muted shrink-0">{micTestResult.device_name}</span>
                    <div
                      className="mic-level-meter"
                      role="meter"
                      aria-label={t('マイク入力レベル')}
                      aria-valuemin={0}
                      aria-valuemax={100}
                      aria-valuenow={Math.min(
                        100,
                        Math.round(Math.max(micTestResult.rms * 350, (micTestResult.peak ?? 0) * 120))
                      )}
                    >
                      <div
                        className={`mic-level-fill ${micTestResult.rms < 0.002 ? 'low' : 'ok'}`}
                        style={{
                          width: `${Math.min(100, Math.round(Math.max(micTestResult.rms * 350, (micTestResult.peak ?? 0) * 120)))}%`,
                        }}
                      />
                      <span
                        className="mic-level-threshold"
                        title={t('検出ライン')}
                        aria-hidden="true"
                      />
                    </div>
                    {testingMic ? (
                      <span className={`status-chip shrink-0 ${micTestResult.rms < 0.002 ? 'warn' : 'ok'}`}>
                        {t('テスト中 {0}s', [(micTestResult.elapsed_ms / 1000).toFixed(1)])}
                      </span>
                    ) : (
                      <span className={`status-chip shrink-0 ${micTestResult.rms < 0.002 ? 'warn' : 'ok'}`}>
                        {micTestResult.rms < 0.002 ? t('入力なし/極小') : t('正常に検出')}
                      </span>
                    )}
                  </div>
                )}
              </div>
            </section>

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
                      onChange={(e) => update({ allow_cloud_asr: e.target.checked })}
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
                              update({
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
                                  update({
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
                      onChange={(e) => update({ mic_gain: Number(e.target.value) })}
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
                        onChange={(e) => update({ system_gain: Number(e.target.value) })}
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
                      onChange={(e) => update({ enable_local_diarization: e.target.checked })}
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
                          onChange={(e) => update({ enable_gpu_asr: e.target.checked })}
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
                          onChange={(e) => update({ whisper_cli_path: e.target.value })}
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
                          onChange={(e) => update({ parakeet_cli_path: e.target.value })}
                        />
                      </div>
                    </div>
                  </>
                )}
              </div>
            </details>
          </div>
        )}

        {/* 2. LLM Settings — Categorized by Provider */}
        {tab === 'llm' && (
          <div style={{ display: 'flex', flexDirection: 'column', gap: '20px' }}>
            <div>
              <h2 className="section-title">{t('エージェント (LLM) 設定')}</h2>
              <p className="text-muted" style={{ margin: '4px 0 0' }}>
                {t('要約・チャット検索・ノート操作エージェントで使用するプロバイダーを選択してください（音声ファイルは送信されません）。')}
              </p>
            </div>

            <div className="category-tabs" role="tablist" aria-label={t('LLMプロバイダー選択')}>
              {(
                [
                  { id: 'openai_compatible', label: t('OpenAI互換 (OpenRouter等)') },
                  { id: 'openai', label: 'OpenAI' },
                  { id: 'gemini', label: 'Google Gemini' },
                  { id: 'anthropic', label: 'Anthropic' },
                  { id: 'ollama', label: t('ローカル Ollama') },
                  { id: 'none', label: t('オフ') },
                ] as const
              ).map((p) => (
                <button
                  key={p.id}
                  type="button"
                  className={`category-tab ${settings.llm_provider === p.id ? 'active' : ''}`}
                  onClick={() => {
                    const patch: Partial<AppSettings> = { llm_provider: p.id };
                    const curModel = (settings.llm_model || '').trim();
                    const defaultModelsByProvider: Record<string, string> = {
                      openai: 'gpt-6.2-sol',
                      openai_compatible: 'openai/gpt-6.2-sol',
                      gemini: 'gemini-3.8-flash',
                      anthropic: 'claude-sonnet-5-5',
                      ollama: 'qwen3:8b',
                    };
                    const knownDefaults = new Set([
                      'gpt-6.2-sol',
                      'gpt-6.2-astra',
                      'gpt-5.4',
                      'gpt-4o-mini',
                      'gpt-4o',
                      'openai/gpt-6.2-sol',
                      'openai/gpt-4o-mini',
                      'gemini-3.8-flash',
                      'gemini-3.5-flash-lite',
                      'gemini-2.5-flash',
                      'gemini-2.5-pro',
                      'claude-sonnet-5-5',
                      'claude-haiku-5-5',
                      'claude-opus-5-5',
                      'claude-3-5-sonnet-latest',
                      'claude-3-5-haiku-latest',
                      'qwen3:8b',
                      'gemma3:4b',
                      'llama3.3',
                      'qwen2.5:7b',
                      'llama3.2',
                    ]);
                    if (p.id === 'ollama') {
                      if (
                        !settings.llm_endpoint ||
                        settings.llm_endpoint.includes('openrouter.ai') ||
                        settings.llm_endpoint.includes('groq.com')
                      ) {
                        patch.llm_endpoint = 'http://localhost:11434';
                      }
                      if (!curModel || knownDefaults.has(curModel) || curModel.includes('/')) {
                        patch.llm_model = defaultModelsByProvider.ollama;
                      }
                    } else if (p.id === 'openai_compatible') {
                      if (!settings.llm_endpoint || settings.llm_endpoint === 'http://localhost:11434') {
                        patch.llm_endpoint = 'https://openrouter.ai/api/v1';
                      }
                      if (!curModel || knownDefaults.has(curModel)) {
                        patch.llm_model = defaultModelsByProvider.openai_compatible;
                      }
                    } else if (p.id in defaultModelsByProvider) {
                      if (!curModel || knownDefaults.has(curModel) || curModel.includes('/') || curModel.includes(':')) {
                        patch.llm_model = defaultModelsByProvider[p.id];
                      }
                    }
                    update(patch);
                  }}
                >
                  {p.label}
                </button>
              ))}
            </div>

            {settings.llm_provider === 'none' ? (
              <div className="surface-subtle">
                <p className="text-secondary" style={{ margin: '0px' }}>
                  {t('AI機能はオフになっています。チャット画面ではノート内のキーワード検索結果が表示されます。')}
                </p>
              </div>
            ) : (
              <div className="surface-card" style={{ display: 'flex', flexDirection: 'column', gap: '16px' }}>
                {settings.llm_provider === 'openai_compatible' && (
                  <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
                    <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', flexWrap: 'wrap', gap: '8px' }}>
                      <label className="text-muted">{t('ベース URL')}</label>
                      <div style={{ display: 'flex', gap: '4px', flexWrap: 'wrap' }}>
                        <button
                          type="button"
                          className="chip-filter"
                          onClick={() => update({ llm_endpoint: 'https://openrouter.ai/api/v1' })}
                        >
                          OpenRouter
                        </button>
                        <button
                          type="button"
                          className="chip-filter"
                          onClick={() => update({ llm_endpoint: 'https://api.groq.com/openai/v1' })}
                        >
                          Groq
                        </button>
                        <button
                          type="button"
                          className="chip-filter"
                          onClick={() => update({ llm_endpoint: 'http://localhost:1234/v1' })}
                        >
                          {t('LM Studio (ローカル)')}
                        </button>
                      </div>
                    </div>
                    <input
                      type="url"
                      className="input"
                      placeholder="https://openrouter.ai/api/v1"
                      value={settings.llm_endpoint}
                      onChange={(e) => update({ llm_endpoint: e.target.value })}
                    />
                  </div>
                )}

                {settings.llm_provider === 'ollama' && (
                  <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
                    <label className="text-muted">{t('Ollama エンドポイント URL')}</label>
                    <input
                      type="url"
                      className="input"
                      placeholder="http://localhost:11434"
                      value={settings.llm_endpoint}
                      onChange={(e) => update({ llm_endpoint: e.target.value })}
                    />
                  </div>
                )}

                {(settings.llm_provider === 'openai' ||
                  settings.llm_provider === 'gemini' ||
                  settings.llm_provider === 'anthropic') && (
                  <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
                    <label className="text-muted">{t('カスタム API エンドポイント（LLM・任意）')}</label>
                    <input
                      type="url"
                      className="input"
                      value={settings.llm_endpoint}
                      onChange={(e) => update({ llm_endpoint: e.target.value })}
                      placeholder={
                        settings.llm_provider === 'openai'
                          ? 'https://api.openai.com/v1'
                          : settings.llm_provider === 'gemini'
                            ? 'https://generativelanguage.googleapis.com/v1beta'
                            : 'https://api.anthropic.com/v1'
                      }
                    />
                  </div>
                )}

                <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
                  <label className="text-muted">{t('使用モデル（接続先ごとに1つ）')}</label>
                  <input
                    type="text"
                    className="input"
                    value={settings.llm_model}
                    onChange={(e) => update({ llm_model: e.target.value })}
                    placeholder={
                      settings.llm_provider === 'openai_compatible'
                        ? t('例: openai/gpt-6.2-sol / google/gemini-3.8-flash')
                        : t('任意のモデルIDを直接入力可能')
                    }
                  />
                </div>

                {activeLlmSecretMeta && (
                  <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
                    <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
                      <label className="text-muted">{activeLlmSecretMeta.label}</label>
                      <span className={`status-chip ${activeLlmSecretMeta.saved ? 'ok' : 'warn'}`}>
                        {activeLlmSecretMeta.saved ? t('保存済み') : t('未設定')}
                      </span>
                    </div>
                    <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
                      <input
                        type="password"
                        className="input"
                        style={{ flex: '1 1 200px', minWidth: 0 }}
                        placeholder={
                          activeLlmSecretMeta.saved
                            ? t('保存済み（更新する場合のみ新しいキーを入力）')
                            : t('APIキーを入力（入力後に保存を押してください）')
                        }
                        value={secretInputs[activeLlmSecretMeta.key] || ''}
                        onChange={(e) =>
                          setSecretInputs((p) => ({
                            ...p,
                            [activeLlmSecretMeta.key]: e.target.value,
                          }))
                        }
                        onBlur={() => {
                          if ((secretInputs[activeLlmSecretMeta.key] || '').trim()) {
                            void saveKey(activeLlmSecretMeta.key);
                          }
                        }}
                      />
                      <button
                        type="button"
                        className="btn btn-primary"
                        onClick={() => saveKey(activeLlmSecretMeta.key)}
                      >
                        <Key size={14} strokeWidth={1.5} />
                        {t('保存')}
                      </button>
                      {isTauriRuntime() && (
                        <button
                          type="button"
                          className="btn btn-secondary"
                          disabled={testingProvider === 'llm'}
                          onClick={async () => {
                            setTestingProvider('llm');
                            try {
                              const msg = await apiTestLlmConnection();
                              setTestFeedback((p) => ({ ...p, llm: { ok: true, msg } }));
                            } catch (e) {
                              setTestFeedback((p) => ({
                                ...p,
                                llm: { ok: false, msg: sanitizeUserErrorText(e) },
                              }));
                            } finally {
                              setTestingProvider(null);
                            }
                          }}
                        >
                          {testingProvider === 'llm' ? t('確認中...') : t('接続テスト')}
                        </button>
                      )}
                      {isTauriRuntime() && (
                        <button
                          type="button"
                          className="btn btn-secondary"
                          onClick={async () => {
                            try {
                              const list = await apiListLlmModels();
                              setRemoteLlmModels(list);
                              flash(t('{0} 件の LLM モデルを取得しました', [list.length]));
                            } catch (e) {
                              flash(sanitizeUserErrorText(e));
                            }
                          }}
                        >
                          {t('接続先からモデル一覧を取得')}
                        </button>
                      )}
                    </div>
                    {remoteLlmModels.length > 0 && (
                      <select
                        className="input"
                        aria-label={t('取得した LLM モデル')}
                        value={settings.llm_model}
                        onChange={(e) => update({ llm_model: e.target.value })}
                      >
                        {remoteLlmModels.map((id) => (
                          <option key={id} value={id}>
                            {id}
                          </option>
                        ))}
                      </select>
                    )}
                    {testFeedback['llm'] && (
                      <div
                        className={`status-chip ${testFeedback['llm'].ok ? 'ok' : 'danger'}`}
                        style={{ alignSelf: 'flex-start', height: 'auto', padding: '4px 12px', whiteSpace: 'normal' }}
                      >
                        {testFeedback['llm'].msg}
                      </div>
                    )}
                  </div>
                )}

              </div>
            )}

            <details className="settings-advanced">
              <summary className="settings-advanced-summary">
                {t('高度な AI カスタマイズ（カスタムプロンプト・要約プリセット）')}
              </summary>
              <div className="settings-advanced-body">
                <div className="settings-group-card">
                  <label className="settings-row-title">
                    {t('独自ルール・カスタムプロンプト（事前設定可）')}
                  </label>
                  <p className="text-muted" style={{ margin: 0 }}>
                    {t('AIプロバイダー設定前でも事前にルールを保存できます。要約・チャット実行時に毎回適用されます。')}
                  </p>
                  <textarea
                    aria-label={t('独自ルール・カスタムプロンプト')}
                    className="textarea"
                    rows={3}
                    placeholder={t('例: 回答は常に結論から箇条書きで記述してください。専門用語には簡単な補足を添えてください。')}
                    value={settings.llm_custom_prompt || ''}
                    onChange={(e) => update({ llm_custom_prompt: e.target.value })}
                  />
                </div>

                {(() => {
                  const presets: SummaryPreset[] =
                    settings.summary_presets && settings.summary_presets.length > 0
                      ? settings.summary_presets
                      : DEFAULT_SUMMARY_PRESETS;
                  const updatePresets = (nextPresets: SummaryPreset[], nextActiveId?: string) => {
                    update({
                      summary_presets: nextPresets,
                      ...(nextActiveId ? { active_template_id: nextActiveId } : {}),
                    });
                  };
                  return (
                    <div className="settings-group-card">
                      <div className="row-between row-wrap">
                        <div>
                          <strong className="settings-row-title">{t('要約プリセットの作成・編集')}</strong>
                          <p className="text-muted" style={{ margin: '2px 0 0' }}>
                            {t('ノートの要約生成時に選べるプリセットを自由に作成・編集できます。')}
                          </p>
                        </div>
                        <div className="row-center">
                          <button
                            type="button"
                            className="btn btn-secondary btn-sm"
                            onClick={() => {
                              const newPreset: SummaryPreset = {
                                id: `custom-${Date.now()}`,
                                name: t('新しいプリセット'),
                                prompt: t('summaryフィールドには「## 概要」「## 重要ポイント」「## ネクストアクション」の見出しを使って整理してください。'),
                              };
                              updatePresets([...presets, newPreset]);
                            }}
                          >
                            <Plus size={13} strokeWidth={1.75} />
                            {t('プリセットを追加')}
                          </button>
                          <button
                            type="button"
                            className="btn btn-ghost btn-sm"
                            onClick={() => updatePresets(DEFAULT_SUMMARY_PRESETS, 'standard')}
                          >
                            {t('デフォルトに戻す')}
                          </button>
                        </div>
                      </div>

                      <div className="stack-sm">
                        {presets.map((preset) => {
                          const isDefault = (settings.active_template_id || 'standard') === preset.id;
                          return (
                            <div
                              key={preset.id}
                              className="surface-subtle stack-sm"
                            >
                              <div className="row-center row-wrap">
                                <input
                                  type="text"
                                  aria-label={t('プリセット名 ({0})', [preset.name])}
                                  className="input input-sm flex-1-min"
                                  style={{ minWidth: '160px' }}
                                  value={preset.name}
                                  placeholder={t('プリセット名')}
                                  onChange={(e) => {
                                    const next = presets.map((p) =>
                                      p.id === preset.id ? { ...p, name: e.target.value } : p
                                    );
                                    updatePresets(next);
                                  }}
                                />
                                <button
                                  type="button"
                                  className={`chip-filter btn-sm ${isDefault ? 'active' : ''}`}
                                  onClick={() => update({ active_template_id: preset.id })}
                                >
                                  {isDefault ? t('既定のプリセット') : t('既定にする')}
                                </button>
                                {presets.length > 1 && (
                                  <button
                                    type="button"
                                    className="btn btn-ghost btn-icon"
                                    aria-label={t('{0}を削除', [preset.name])}
                                    style={{ color: 'var(--danger)' }}
                                    onClick={() => {
                                      const next = presets.filter((p) => p.id !== preset.id);
                                      const nextActive = isDefault ? next[0]?.id : undefined;
                                      updatePresets(next, nextActive);
                                    }}
                                  >
                                    <Trash2 size={13} strokeWidth={1.75} />
                                  </button>
                                )}
                              </div>
                              <textarea
                                aria-label={t('プリセット指示 ({0})', [preset.name])}
                                className="textarea"
                                rows={2}
                                value={preset.prompt}
                                placeholder={t('要約の構成やフォーマットの指示を入力...')}
                                onChange={(e) => {
                                  const next = presets.map((p) =>
                                    p.id === preset.id ? { ...p, prompt: e.target.value } : p
                                  );
                                  updatePresets(next);
                                }}
                              />
                            </div>
                          );
                        })}
                      </div>
                    </div>
                  );
                })()}
              </div>
            </details>
          </div>
        )}

        {/* 3. Shortcuts & Preferences */}
        {tab === 'shortcuts' && (
          <div className="stack-xl">
            <section className="settings-section">
              <h2 className="section-title">{t('外観・言語')}</h2>
              <div className="settings-group-card">
                <div className="settings-row">
                  <div className="settings-row-label">
                    <span className="settings-row-title">{t('カラーテーマ')}</span>
                  </div>
                  <div className="settings-row-control">
                    <select
                      aria-label={t('カラーテーマ')}
                      className="select"
                      style={{ width: 'min(100%, 180px)' }}
                      value={settings.theme ?? 'light'}
                      onChange={(e) => update({ theme: e.target.value as 'light' | 'dark' | 'system' })}
                    >
                      <option value="light">{t('ライト')}</option>
                      <option value="dark">{t('ダーク')}</option>
                      <option value="system">{t('OS設定に合わせる')}</option>
                    </select>
                  </div>
                </div>
                <div className="settings-row">
                  <div className="settings-row-label">
                    <span className="settings-row-title">{t('表示言語')}</span>
                  </div>
                  <div className="settings-row-control">
                    <select
                      aria-label={t('表示言語')}
                      className="select"
                      style={{ width: 'min(100%, 180px)' }}
                      value={settings.ui_language ?? 'en'}
                      onChange={(e) => update({ ui_language: e.target.value as 'en' | 'ja' })}
                    >
                      <option value="en">English</option>
                      <option value="ja">{t('日本語')}</option>
                    </select>
                  </div>
                </div>
              </div>
            </section>

            {android && (
              <section className="settings-section">
                <div>
                  <h3 className="settings-section-heading">{t('録音中の通知')}</h3>
                  <p className="text-muted" style={{ margin: '4px 0 0' }}>
                    {t('録音中は文字起こしを通知バーに常時表示します。')}
                  </p>
                </div>
                <div className="settings-group-card">
                  <div className="settings-row">
                    <label htmlFor="pref-lockscreen-transcript" className="settings-row-label" style={{ cursor: 'pointer' }}>
                      <span className="settings-row-title">
                        {t('ロック画面に文字起こし内容を表示')}
                      </span>
                      <span className="text-muted">
                        {t('OFF のときはロック画面に「録音中」だけを表示します（既定 OFF）。')}
                      </span>
                    </label>
                    <div className="settings-row-control">
                      <input
                        id="pref-lockscreen-transcript"
                        type="checkbox"
                        checked={Boolean(settings.show_transcript_on_lock_screen)}
                        onChange={(e) => update({ show_transcript_on_lock_screen: e.target.checked })}
                      />
                    </div>
                  </div>
                </div>
              </section>
            )}

            {!android && (
              <section className="settings-section">
                <div>
                  <h3 className="settings-section-heading">{t('ショートカットキー')}</h3>
                  <p className="text-muted" style={{ margin: '4px 0 0' }}>
                    {t('どのアプリを開いていても録音や音声入力を呼び出せます。')}
                  </p>
                </div>
                <div className="settings-group-card">
                  <div className="settings-row">
                    <label htmlFor="shortcut-record" className="settings-row-label">
                      <span className="settings-row-title">{t('録音開始 / 停止')}</span>
                    </label>
                    <div className="settings-row-control" style={{ flex: '1 1 200px', maxWidth: '280px' }}>
                      <input
                        id="shortcut-record"
                        type="text"
                        className="input mono-num"
                        value={settings.record_shortcut}
                        onChange={(e) => update({ record_shortcut: e.target.value })}
                      />
                    </div>
                  </div>
                  <div className="settings-row">
                    <label htmlFor="shortcut-voice-typing" className="settings-row-label">
                      <span className="settings-row-title">{t('音声入力 (Voice Typing)')}</span>
                    </label>
                    <div className="settings-row-control" style={{ flex: '1 1 200px', maxWidth: '280px' }}>
                      <input
                        id="shortcut-voice-typing"
                        type="text"
                        className="input mono-num"
                        value={settings.voice_typing_shortcut}
                        onChange={(e) => update({ voice_typing_shortcut: e.target.value })}
                      />
                    </div>
                  </div>
                </div>
              </section>
            )}

            <details className="settings-advanced">
              <summary className="settings-advanced-summary">
                {t('高度な再生・通知設定（リマインダー・無音スキップ）')}
              </summary>
              <div className="settings-advanced-body">
                <div className="settings-row">
                  <label htmlFor="pref-cal-reminder" className="settings-row-label" style={{ cursor: 'pointer' }}>
                    <span className="settings-row-title">
                      {t('カレンダー予定の開始前に録音リマインダーを表示する')}
                    </span>
                  </label>
                  <div className="settings-row-control">
                    <input
                      id="pref-cal-reminder"
                      type="checkbox"
                      checked={Boolean(settings.calendar_reminder_enabled)}
                      onChange={(e) => update({ calendar_reminder_enabled: e.target.checked })}
                    />
                  </div>
                </div>
                <div className="settings-row">
                  <label htmlFor="pref-silence-skip" className="settings-row-label" style={{ cursor: 'pointer' }}>
                    <span className="settings-row-title">
                      {t('無音スキップ機能を有効にする（クラウド送信時の無音トリミング・再生時早送り）')}
                    </span>
                  </label>
                  <div className="settings-row-control">
                    <input
                      id="pref-silence-skip"
                      type="checkbox"
                      checked={Boolean(settings.silence_skip_enabled)}
                      onChange={(e) => update({ silence_skip_enabled: e.target.checked })}
                    />
                  </div>
                </div>
              </div>
            </details>
          </div>
        )}

        {/* 4. Data Management: Sync */}
        {tab === 'sync' && (
          <SyncSettingsPanel
            settings={settings}
            syncStatus={syncStatus}
            sseStatus={sseStatus}
            conflictCount={conflictCount}
            onOpenConflicts={onOpenConflicts}
            onConflictsChanged={onConflictsChanged}
            onBeforeSync={onBeforeSync}
            onSyncSnapshot={onSyncSnapshot}
            onConfigSaved={onRefreshAll}
            onNotice={flash}
          />
        )}

        {/* 5. Data Management: Storage */}
        {tab === 'storage' && (
          <div style={{ display: 'flex', flexDirection: 'column', gap: '20px' }}>
            <ApiUsagePanel />
            <div>
              <h2 className="section-title">{t('ストレージ管理')}</h2>
              <p className="text-muted" style={{ margin: '4px 0 0' }}>
                {t('録音ファイルの容量管理・軽量化やデータの暗号化・バックアップを管理します。')}
              </p>
            </div>

            <div className="surface-card" style={{ display: 'flex', flexDirection: 'column', gap: '12px' }}>
              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: '12px', flexWrap: 'wrap' }}>
                <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
                  <HardDrive size={15} strokeWidth={1.5} />
                  <strong style={{ fontSize: '13px' }}>{t('ストレージ使用状況')}</strong>
                </div>
                <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
                  {!android && (
                    <button
                      type="button"
                      className="btn btn-secondary btn-sm"
                      onClick={async () => {
                        if (isTauriRuntime()) {
                          await apiOpenStorageFolder();
                        }
                      }}
                    >
                      <FolderOpen size={13} strokeWidth={1.5} />
                      {t('保存フォルダを開く')}
                    </button>
                  )}
                  <button
                    type="button"
                    className="btn btn-secondary btn-sm"
                    disabled={compressingAudio}
                    onClick={async () => {
                      if (!isTauriRuntime()) {
                        flash(t('録音音声を軽量化しました'));
                        return;
                      }
                      setCompressingAudio(true);
                      try {
                        const res = await apiCompressRetainedAudio();
                        setStorageStats(res.stats);
                        flash(
                          res.compressed_count > 0
                            ? t('{0} 件の録音を軽量化しました（-{1}）', [
                                res.compressed_count,
                                formatBytes(res.saved_bytes),
                              ])
                            : t('すべての録音ファイルは既に最適化されています')
                        );
                      } finally {
                        setCompressingAudio(false);
                      }
                    }}
                  >
                    {compressingAudio ? t('軽量化中...') : t('録音音声を軽量化（容量圧縮）')}
                  </button>
                </div>
              </div>
              <div style={{ display: 'flex', gap: '12px', flexWrap: 'wrap' }}>
                <span className="status-chip mono-num">
                  {t('録音音声: {0} ({1}件)', [
                    storageStats ? formatBytes(storageStats.audio_bytes) : '0 B',
                    storageStats?.audio_count ?? 0,
                  ])}
                </span>
                <span className="status-chip mono-num">
                  {t('ローカルモデル: {0}', [storageStats ? formatBytes(storageStats.models_bytes) : '0 B'])}
                </span>
              </div>
            </div>

            <details className="settings-advanced">
              <summary className="settings-advanced-summary">
                {t('高度なデータ管理（暗号化・バックアップ・初期化）')}
              </summary>
              <div className="settings-advanced-body">
                <div className="settings-group-card">
                  <div className="settings-row">
                    <label htmlFor="storage-encrypt" className="settings-row-label" style={{ cursor: 'pointer' }}>
                      <span className="settings-row-title">{t('保持する音声ファイルを AES-256-GCM で暗号化する')}</span>
                    </label>
                    <div className="settings-row-control">
                      <input
                        id="storage-encrypt"
                        type="checkbox"
                        checked={settings.encrypt_retained_audio}
                        onChange={(e) => update({ encrypt_retained_audio: e.target.checked })}
                      />
                    </div>
                  </div>
                  <div className="settings-row">
                    <label htmlFor="storage-delete-after" className="settings-row-label" style={{ cursor: 'pointer' }}>
                      <span className="settings-row-title">{t('文字起こし完了後に保持音声を削除する（テキストのみ保存）')}</span>
                    </label>
                    <div className="settings-row-control">
                      <input
                        id="storage-delete-after"
                        type="checkbox"
                        checked={settings.delete_audio_after_transcribe}
                        onChange={(e) => update({ delete_audio_after_transcribe: e.target.checked })}
                      />
                    </div>
                  </div>
                </div>

                <div className="settings-group-card">
                  <div className="row-center row-wrap">
                    <button
                      type="button"
                      className="btn btn-secondary btn-sm"
                      onClick={async () => {
                        try {
                          const msg = await onExportAll();
                          if (typeof msg === 'string' && msg) flash(msg);
                        } catch (err) {
                          flash(
                            t('エクスポートに失敗しました: {0}', [
                              err instanceof Error ? err.message : String(err),
                            ])
                          );
                        }
                      }}
                    >
                      {t('全データをJSONエクスポート')}
                    </button>

                    {onExportObsidianZip && (
                      <button
                        type="button"
                        className="btn btn-secondary btn-sm"
                        onClick={async () => {
                          try {
                            const msg = await onExportObsidianZip();
                            if (typeof msg === 'string' && msg) flash(msg);
                          } catch (err) {
                            flash(
                              t('エクスポートに失敗しました: {0}', [
                                err instanceof Error ? err.message : String(err),
                              ])
                            );
                          }
                        }}
                      >
                        {t('Markdown / Obsidian 一括エクスポート (ZIP)')}
                      </button>
                    )}

                    {onRestoreBackup && (
                      <label className="btn btn-secondary btn-sm" style={{ cursor: 'pointer' }}>
                        {t('JSON バックアップから復元')}
                        <input
                          type="file"
                          accept=".json,application/json"
                          className="hidden-input"
                          onChange={async (e) => {
                            const file = e.target.files?.[0];
                            e.target.value = '';
                            if (!file) return;
                            try {
                              const text = await file.text();
                              await onRestoreBackup(text);
                              flash(t('JSON バックアップを復元・マージしました'));
                            } catch (err) {
                              flash(err instanceof Error ? err.message : String(err));
                            }
                          }}
                        />
                      </label>
                    )}

                    {!confirmPurge ? (
                      <button type="button" className="btn btn-danger btn-sm" onClick={() => setConfirmPurge(true)}>
                        {t('全ノートを初期化')}
                      </button>
                    ) : (
                      <div className="row-center">
                        <button
                          type="button"
                          className="btn btn-danger btn-sm"
                          onClick={async () => {
                            await onPurgeAll();
                            setConfirmPurge(false);
                            flash(t('全ノートを消去しました'));
                          }}
                        >
                          {t('消去を確定')}
                        </button>
                        <button type="button" className="btn btn-secondary btn-sm" onClick={() => setConfirmPurge(false)}>
                          {t('キャンセル')}
                        </button>
                      </div>
                    )}
                  </div>
                </div>
              </div>
            </details>
          </div>
        )}

        {/* 6. Data Management: Import */}
        {tab === 'import' && onImportNotes && (
          <ImportSettingsPanel folders={folders} notes={notes} onImportNotes={onImportNotes} />
        )}

        {/* 6. App Update */}
        {tab === 'update' && (
          <UpdateSettingsPanel
            updateProgress={updateProgress}
            onCheckUpdate={onCheckUpdate}
            onInstallUpdate={onInstallUpdate}
            updateInfo={updateInfo}
            checkingUpdate={checkingUpdate}
            installingUpdate={installingUpdate}
            updateError={updateError}
            appVersion={appVersion}
            setCheckingUpdate={setCheckingUpdate}
            setInstallingUpdate={setInstallingUpdate}
            setUpdateInfo={setUpdateInfo}
            setUpdateError={setUpdateError}
            flash={flash}
          />
        )}
      </div>
    </div>
  );
};
