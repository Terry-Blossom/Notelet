import React, { useEffect, useState } from 'react';
import { FolderOpen, HardDrive } from 'lucide-react';
import { AppSettings, StorageStats } from '../../types';
import { ApiUsagePanel } from './ApiUsagePanel';
import {
  apiCompressRetainedAudio,
  apiGetStorageStats,
  apiOpenStorageFolder,
  isTauriRuntime,
} from '../../lib/tauri';
import { t } from '../../i18n';

export interface StorageSettingsPanelProps {
  settings: AppSettings;
  android: boolean;
  onUpdate: (patch: Partial<AppSettings>) => void;
  onExportAll: () => Promise<string | void>;
  onExportObsidianZip?: () => Promise<string | void> | string | void;
  onRestoreBackup?: (jsonText: string) => Promise<void>;
  onPurgeAll: () => Promise<void>;
  flash: (msg: string) => void;
}

const formatBytes = (bytes: number) => {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
};

export const StorageSettingsPanel: React.FC<StorageSettingsPanelProps> = ({
  settings,
  android,
  onUpdate,
  onExportAll,
  onExportObsidianZip,
  onRestoreBackup,
  onPurgeAll,
  flash,
}) => {
  const [storageStats, setStorageStats] = useState<StorageStats | null>(null);
  const [compressingAudio, setCompressingAudio] = useState(false);
  const [confirmPurge, setConfirmPurge] = useState(false);

  useEffect(() => {
    if (isTauriRuntime()) {
      void apiGetStorageStats()
        .then((st) => setStorageStats(st))
        .catch(() => {
          // ignore
        });
    }
  }, []);

  return (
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
                  onChange={(e) => onUpdate({ encrypt_retained_audio: e.target.checked })}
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
                  onChange={(e) => onUpdate({ delete_audio_after_transcribe: e.target.checked })}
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
  );
};
