import React, { useEffect, useRef, useState } from 'react';
import {
  Check,
  Cloud,
  Download,
  HardDrive,
  Keyboard,
  Mic,
  RefreshCw,
  Sparkles,
} from 'lucide-react';
import {
  AppDataSnapshot,
  AppSettings,
  AsrModelInfo,
  AudioCaptureCapabilities,
  AudioSourceMode,
  Folder,
  Note,
  SecretStatus,
  SyncSseStatusEvent,
  SyncStatusEvent,
  UpdateCheckResult,
} from '../types';
import { AsrSettingsPanel } from './settings/AsrSettingsPanel';
import { GeneralSettingsPanel } from './settings/GeneralSettingsPanel';
import { ImportSettingsPanel } from './settings/ImportSettingsPanel';
import { LlmSettingsPanel } from './settings/LlmSettingsPanel';
import { StorageSettingsPanel } from './settings/StorageSettingsPanel';
import { SyncSettingsPanel } from './settings/SyncSettingsPanel';
import { UpdateSettingsPanel } from './settings/UpdateSettingsPanel';
import { isTauriRuntime } from '../lib/tauri';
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
  const [secretInputs, setSecretInputs] = useState<Record<string, string>>({});
  const [statusMessage, setStatusMessage] = useState<string | null>(null);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [installingUpdate, setInstallingUpdate] = useState(false);
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResult | null>(null);
  const [updateError, setUpdateError] = useState<string | null>(null);
  const [appVersion, setAppVersion] = useState<string>(
    typeof __APP_VERSION__ !== 'undefined' ? __APP_VERSION__ : ''
  );

  useEffect(() => {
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
  }, [tab]);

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
          <AsrSettingsPanel
            settings={settings}
            models={models}
            secretStatus={secretStatus}
            secretInputs={secretInputs}
            setSecretInputs={setSecretInputs}
            downloadProgress={downloadProgress}
            mobile={mobile}
            android={android}
            systemAudioDisabled={systemAudioDisabled}
            activeSourceMode={activeSourceMode}
            onSelectSourceMode={onSelectSourceMode}
            onDownloadModel={onDownloadModel}
            onInstallRuntime={onInstallRuntime}
            onUpdate={update}
            onSaveKey={saveKey}
            flash={flash}
          />
        )}

        {/* 2. LLM Settings — Categorized by Provider */}
        {tab === 'llm' && (
          <LlmSettingsPanel
            settings={settings}
            secretStatus={secretStatus}
            secretInputs={secretInputs}
            setSecretInputs={setSecretInputs}
            onUpdate={update}
            onSaveKey={saveKey}
            flash={flash}
          />
        )}

        {/* 3. Shortcuts & Preferences */}
        {tab === 'shortcuts' && (
          <GeneralSettingsPanel
            settings={settings}
            android={android}
            onUpdate={update}
          />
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
          <StorageSettingsPanel
            settings={settings}
            android={android}
            onUpdate={update}
            onExportAll={onExportAll}
            onExportObsidianZip={onExportObsidianZip}
            onRestoreBackup={onRestoreBackup}
            onPurgeAll={onPurgeAll}
            flash={flash}
          />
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
