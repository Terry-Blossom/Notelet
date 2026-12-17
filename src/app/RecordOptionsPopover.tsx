import React from 'react';
import { AudioDeviceInfo, AudioSourceMode, Folder } from '../types';
import { t } from '../i18n';

export interface RecordOptionsPopoverProps {
  effectiveSourceMode: AudioSourceMode;
  systemAudioDisabled: boolean;
  selectedDeviceId: string;
  devices: AudioDeviceInfo[];
  folders: Folder[];
  recordingSpaceId: string;
  onSelectSourceMode: (mode: AudioSourceMode) => void;
  onSelectMicDevice: (deviceId: string) => void;
  onSelectSystemDevice: (deviceId: string) => void;
  onSelectSpace: (spaceId: string) => void;
}

export const RecordOptionsPopover: React.FC<RecordOptionsPopoverProps> = ({
  effectiveSourceMode,
  systemAudioDisabled,
  selectedDeviceId,
  devices,
  folders,
  recordingSpaceId,
  onSelectSourceMode,
  onSelectMicDevice,
  onSelectSystemDevice,
  onSelectSpace,
}) => {
  return (
    <div
      className="record-options-popover"
      role="dialog"
      aria-label={t('録音設定')}
      onClick={(e) => e.stopPropagation()}
    >
      <div style={{ display: 'flex', flexDirection: 'column', gap: '4px' }}>
        <span className="popover-field-label">
          {t('録音ソース')}
        </span>
        <div style={{ display: 'flex', gap: '4px' }}>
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
              className={`tab-btn ${effectiveSourceMode === opt.id ? 'active' : ''}`}
              style={{ flex: 1, height: '28px', padding: '0 8px', fontSize: '12px' }}
              disabled={opt.id !== 'mic' && systemAudioDisabled}
              onClick={() => onSelectSourceMode(opt.id)}
            >
              {opt.label}
            </button>
          ))}
        </div>
        {systemAudioDisabled && (
          <p className="text-muted" style={{ margin: '2px 0 0', fontSize: '11px', lineHeight: 1.4 }}>
            {t('本体の音・両方の録音は Android 10（API 29）以上で利用できます。現在はマイク録音のみ使用できます。')}
          </p>
        )}
      </div>

      {effectiveSourceMode !== 'system' && (
        <div style={{ display: 'flex', flexDirection: 'column', gap: '4px' }}>
          <span className="popover-field-label">
            {t('マイク')}
          </span>
          <select
            aria-label={t('使用するマイク')}
            className="input"
            style={{ minHeight: '32px', fontSize: '12px', padding: '4px 8px' }}
            value={selectedDeviceId}
            onChange={(e) => onSelectMicDevice(e.target.value)}
          >
            <option value="">{t('既定のマイク (自動)')}</option>
            {devices
              .filter((d) => d.kind === 'input')
              .map((d) => (
                <option key={d.id} value={d.id}>
                  {d.name}
                </option>
              ))}
          </select>
        </div>
      )}

      {effectiveSourceMode === 'system' && devices.some((d) => d.kind === 'loopback') && (
        <div style={{ display: 'flex', flexDirection: 'column', gap: '4px' }}>
          <span className="popover-field-label">
            {t('システム音声')}
          </span>
          <select
            aria-label={t('使用するシステム音声入力')}
            className="input"
            style={{ minHeight: '32px', fontSize: '12px', padding: '4px 8px' }}
            value={selectedDeviceId}
            onChange={(e) => onSelectSystemDevice(e.target.value)}
          >
            <option value="">{t('既定のシステム音声入力 (自動)')}</option>
            {devices
              .filter((d) => d.kind === 'loopback')
              .map((d) => (
                <option key={d.id} value={d.id}>
                  {d.name}
                </option>
              ))}
          </select>
        </div>
      )}

      <div style={{ display: 'flex', flexDirection: 'column', gap: '4px' }}>
        <span className="popover-field-label">
          {t('保存先スペース')}
        </span>
        <select
          aria-label={t('録音先のスペース')}
          className="input"
          style={{ minHeight: '32px', fontSize: '12px', padding: '4px 8px' }}
          value={recordingSpaceId}
          onChange={(e) => onSelectSpace(e.target.value)}
        >
          {folders.map((f) => (
            <option key={f.id} value={f.id}>
              {f.name}
            </option>
          ))}
        </select>
      </div>
    </div>
  );
};
