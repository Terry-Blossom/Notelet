import React, { useMemo } from 'react';
import { X } from 'lucide-react';
import type { AppSettings, AsrModelInfo, AudioSourceMode, Folder } from '../types';
import { t } from '../i18n';

export interface MobileRecordQuickPopoverProps {
  open: boolean;
  onClose: () => void;
  settings: AppSettings;
  models: AsrModelInfo[];
  folders: Folder[];
  recordingSpaceId: string;
  sourceMode: AudioSourceMode;
  systemAudioDisabled: boolean;
  onSelectModel: (modelId: string, provider: AsrModelInfo['provider']) => void;
  onSelectSpace: (folderId: string) => void;
  onSelectSource: (mode: AudioSourceMode) => void;
  onOpenSettings?: () => void;
}

export const MobileRecordQuickPopover: React.FC<MobileRecordQuickPopoverProps> = ({
  open,
  onClose,
  settings,
  models,
  folders,
  recordingSpaceId,
  sourceMode,
  systemAudioDisabled,
  onSelectModel,
  onSelectSpace,
  onSelectSource,
  onOpenSettings,
}) => {
  const selectableModels = useMemo(
    () =>
      models.filter((m) => {
        if (m.is_local) return m.installed && m.is_compatible;
        return m.is_compatible && settings.allow_cloud_asr;
      }),
    [models, settings.allow_cloud_asr],
  );

  if (!open) return null;

  return (
    <div
      className="mobile-record-bubble"
      role="dialog"
      aria-label={t('録音オプション')}
      onClick={(e) => e.stopPropagation()}
    >
      <div className="mobile-record-bubble-body">
        <div className="mobile-record-bubble-head">
          <span className="mobile-record-bubble-title">{t('録音オプション')}</span>
          <button type="button" className="btn btn-ghost btn-icon" aria-label={t('閉じる')} onClick={onClose}>
            <X size={16} strokeWidth={1.5} />
          </button>
        </div>

        <label className="mobile-record-bubble-label">{t('ASRモデル')}</label>
        <select
          className="input"
          aria-label={t('ASRモデル')}
          value={settings.active_asr_model_id}
          onChange={(e) => {
            const m = models.find((item) => item.id === e.target.value);
            if (m) onSelectModel(m.id, m.provider);
          }}
        >
          <option value="">{t('モデル未選択')}</option>
          {selectableModels.map((m) => (
            <option key={m.id} value={m.id}>
              {m.name}
            </option>
          ))}
        </select>
        {selectableModels.length === 0 && (
          <p className="text-muted mobile-record-bubble-hint">
            {t('利用可能なASRモデルがありません。')}
            {onOpenSettings && (
              <button type="button" className="btn btn-ghost btn-sm" onClick={onOpenSettings}>
                {t('設定を開く')}
              </button>
            )}
          </p>
        )}

        <label className="mobile-record-bubble-label">{t('保存先スペース')}</label>
        <select
          className="input"
          aria-label={t('録音先のスペース')}
          value={recordingSpaceId}
          onChange={(e) => onSelectSpace(e.target.value)}
        >
          {folders.map((f) => (
            <option key={f.id} value={f.id}>
              {f.name}
            </option>
          ))}
        </select>

        <label className="mobile-record-bubble-label">{t('録音ソース')}</label>
        <div className="mobile-record-bubble-sources">
          {(
            [
              { id: 'mic' as const, label: t('マイク') },
              { id: 'system' as const, label: t('本体音声') },
              { id: 'both' as const, label: t('両方') },
            ] as const
          ).map((opt) => (
            <button
              key={opt.id}
              type="button"
              className={`tab-btn ${sourceMode === opt.id ? 'active' : ''}`}
              disabled={opt.id !== 'mic' && systemAudioDisabled}
              onClick={() => onSelectSource(opt.id)}
            >
              {opt.label}
            </button>
          ))}
        </div>
      </div>
      <div className="mobile-record-bubble-tail" aria-hidden="true" />
    </div>
  );
};