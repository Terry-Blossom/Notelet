import React, { useCallback, useEffect, useState } from 'react';
import { Check, Cloud, Loader2, RefreshCw, Save, Wifi } from 'lucide-react';
import {
  AppDataSnapshot,
  AppSettings,
  ProviderInfo,
  SyncConfig,
  SyncStatusEvent,
} from '../../types';
import {
  apiSyncGetConfig,
  apiSyncListProviders,
  apiSyncNow,
  apiSyncSetConfig,
  apiSyncTestConnection,
  isTauriRuntime,
} from '../../lib/tauri';
import { formatDateTime, sanitizeUserErrorText } from '../../lib/format';
import { t } from '../../i18n';

const FIELD_LABEL_CANONICAL_MAP: Record<string, string> = {
  'sync.tailscale.server_url': 'Notelet-Server URL (Tailscale)',
  'sync.tailscale.serverUrl': 'Notelet-Server URL (Tailscale)',
  server_url: 'Notelet-Server URL (Tailscale)',
  'sync.tailscale.auth_token': '認証トークン（任意）',
  'sync.tailscale.authToken': '認証トークン（任意）',
  auth_token: '認証トークン（任意）',
  'sync.d1.account_id': 'アカウント ID',
  'sync.d1.accountId': 'アカウント ID',
  'd1.account_id': 'アカウント ID',
  account_id: 'アカウント ID',
  accountId: 'アカウント ID',
  'Account ID': 'アカウント ID',
  'sync.d1.database_id': 'データベース ID',
  'sync.d1.databaseId': 'データベース ID',
  'd1.database_id': 'データベース ID',
  database_id: 'データベース ID',
  databaseId: 'データベース ID',
  'Database ID': 'データベース ID',
  'sync.d1.api_token': 'API トークン',
  'sync.d1.apiToken': 'API トークン',
  'd1.api_token': 'API トークン',
  api_token: 'API トークン',
  apiToken: 'API トークン',
  'API Token': 'API トークン',
};

export function resolveSyncFieldLabel(labelKey: string): string {
  const canonical = FIELD_LABEL_CANONICAL_MAP[labelKey];
  return t(canonical ?? labelKey);
}

export interface SyncSettingsPanelProps {
  settings: AppSettings;
  syncStatus?: SyncStatusEvent | null;
  onBeforeSync?: () => Promise<void> | void;
  onSyncSnapshot?: (snapshot: AppDataSnapshot) => void;
  onConfigSaved?: () => Promise<void> | void;
  onNotice?: (message: string) => void;
}

export const SyncSettingsPanel: React.FC<SyncSettingsPanelProps> = ({
  settings,
  syncStatus,
  onBeforeSync,
  onSyncSnapshot,
  onConfigSaved,
  onNotice,
}) => {
  const [providers, setProviders] = useState<ProviderInfo[]>([]);
  const [provider, setProvider] = useState<string>(settings.sync_provider || 'none');
  const [values, setValues] = useState<Record<string, string>>(settings.sync_values ?? {});
  const [secrets, setSecrets] = useState<Record<string, string>>({});
  const [secretsSet, setSecretsSet] = useState<Record<string, boolean>>({});
  const [cloudOnlyMode, setCloudOnlyMode] = useState<boolean>(Boolean(settings.cloud_only_mode));
  const [lastSyncAt, setLastSyncAt] = useState<string | null>(syncStatus?.last_sync_at ?? null);
  const [lastError, setLastError] = useState<string | null>(syncStatus?.last_error ?? null);

  const [loading, setLoading] = useState<boolean>(isTauriRuntime());
  const [saving, setSaving] = useState<boolean>(false);
  const [testing, setTesting] = useState<boolean>(false);
  const [syncing, setSyncing] = useState<boolean>(false);
  const [feedback, setFeedback] = useState<{ ok: boolean; msg: string } | null>(null);

  const applyConfig = useCallback((cfg: SyncConfig) => {
    setProvider(cfg.provider || 'none');
    setValues(cfg.values ?? {});
    setSecretsSet(cfg.secrets_set ?? {});
    setCloudOnlyMode(Boolean(cfg.cloud_only_mode));
    setLastSyncAt(cfg.last_sync_at ?? null);
    setLastError(cfg.last_error ?? null);
  }, []);

  useEffect(() => {
    if (!syncStatus) return;
    setLastSyncAt(syncStatus.last_sync_at ?? null);
    setLastError(syncStatus.last_error ?? null);
  }, [syncStatus]);

  useEffect(() => {
    if (!isTauriRuntime()) {
      setLoading(false);
      return;
    }
    let active = true;
    setLoading(true);
    void Promise.all([apiSyncListProviders(), apiSyncGetConfig()])
      .then(([provList, cfg]) => {
        if (!active) return;
        if (Array.isArray(provList)) setProviders(provList);
        if (cfg) applyConfig(cfg);
      })
      .catch((err) => {
        if (!active) return;
        setFeedback({ ok: false, msg: sanitizeUserErrorText(err) });
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [applyConfig]);

  const selectableProviders = providers.filter((p) => p.id !== 'none');
  const activeProviderInfo = selectableProviders.find((p) => p.id === provider) ?? null;
  const isNone = provider === 'none';

  const handleProviderChange = (nextProvider: string) => {
    setProvider(nextProvider);
    setSecrets({});
    setFeedback(null);
    if (nextProvider === 'none') {
      setCloudOnlyMode(false);
    }
  };

  const handleSave = async () => {
    setSaving(true);
    setFeedback(null);
    try {
      const nextValues: Record<string, string> = {};
      const nextSecrets: Record<string, string> = {};
      if (activeProviderInfo) {
        for (const field of activeProviderInfo.fields) {
          if (field.kind === 'secret') {
            // 空文字を送ることで既存保存済みの秘密値を保持する
            nextSecrets[field.key] = (secrets[field.key] ?? '').trim();
          } else {
            nextValues[field.key] = (values[field.key] ?? '').trim();
          }
        }
      }
      const nextCloudOnly = isNone ? false : cloudOnlyMode;
      if (isTauriRuntime()) {
        await apiSyncSetConfig({
          provider,
          values: nextValues,
          secrets: nextSecrets,
          cloudOnlyMode: nextCloudOnly,
        });
        const refreshed = await apiSyncGetConfig();
        if (refreshed) applyConfig(refreshed);
        setSecrets({});
        await onConfigSaved?.();
      }
      const msg = t('同期設定を保存しました');
      setFeedback({ ok: true, msg });
      onNotice?.(msg);
    } catch (err) {
      setFeedback({ ok: false, msg: sanitizeUserErrorText(err) });
    } finally {
      setSaving(false);
    }
  };

  const handleTestConnection = async () => {
    if (isNone) return;
    setTesting(true);
    setFeedback(null);
    try {
      if (isTauriRuntime()) {
        await apiSyncTestConnection();
      }
      setFeedback({ ok: true, msg: t('接続に成功しました') });
    } catch (err) {
      setFeedback({ ok: false, msg: sanitizeUserErrorText(err) });
    } finally {
      setTesting(false);
    }
  };

  const handleSyncNow = async () => {
    if (isNone) return;
    setSyncing(true);
    setFeedback(null);
    try {
      if (isTauriRuntime()) {
        await onBeforeSync?.();
        const snap = await apiSyncNow();
        if (snap) onSyncSnapshot?.(snap);
        const refreshed = await apiSyncGetConfig();
        if (refreshed) applyConfig(refreshed);
      }
      const msg = t('同期が完了しました');
      setFeedback({ ok: true, msg });
      onNotice?.(msg);
    } catch (err) {
      const msg = sanitizeUserErrorText(err);
      setLastError(msg);
      setFeedback({ ok: false, msg });
    } finally {
      setSyncing(false);
    }
  };

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: '20px' }}>
      <div>
        <h2 className="section-title">{t('同期')}</h2>
        <p className="text-muted" style={{ margin: '4px 0 0' }}>
          {t('ローカルの SQLite に保存しつつ、選択したクラウド DB で端末間同期を行います。')}
        </p>
      </div>

      {loading && (
        <div className="surface-subtle" role="status" style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
          <Loader2 size={15} strokeWidth={1.75} className="spin" />
          <span>{t('読み込み中...')}</span>
        </div>
      )}

      <section className="settings-section">
        <h3 className="settings-section-heading">{t('クラウド同期設定')}</h3>
        <div className="settings-group-card">
          <div className="settings-row">
            <label htmlFor="sync-provider-select" className="settings-row-label">
              <span className="settings-row-title">{t('同期プロバイダ')}</span>
              <span className="text-muted">
                {t('同期なし（この端末のみ）でもすべての機能を利用できます。')}
              </span>
            </label>
            <div className="settings-row-control">
              <select
                id="sync-provider-select"
                aria-label={t('同期プロバイダ')}
                className="select"
                style={{ width: 'min(100%, 240px)' }}
                value={provider}
                onChange={(e) => handleProviderChange(e.target.value)}
              >
                <option value="none">{t('なし（この端末のみ）')}</option>
                {selectableProviders.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name}
                  </option>
                ))}
              </select>
            </div>
          </div>

          {activeProviderInfo && activeProviderInfo.fields.length > 0 && (
            <div
              style={{
                display: 'flex',
                flexDirection: 'column',
                gap: '12px',
                padding: '12px 16px',
                borderTop: '1px solid var(--border-subtle)',
              }}
            >
              {activeProviderInfo.fields.map((field) => {
                const inputId = `sync-field-${field.key}`;
                const label = resolveSyncFieldLabel(field.label_key);
                const isSecret = field.kind === 'secret';
                const isSecretSaved = Boolean(secretsSet[field.key]);
                return (
                  <div
                    key={field.key}
                    style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}
                  >
                    <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
                      <label htmlFor={inputId} className="settings-row-title" style={{ fontSize: '13px' }}>
                        {label}
                        {field.required && <span style={{ color: 'var(--danger)', marginLeft: '4px' }}>*</span>}
                      </label>
                      {isSecret && isSecretSaved && (
                        <span className="status-chip ok">{t('設定済み')}</span>
                      )}
                    </div>
                    <input
                      id={inputId}
                      type={isSecret ? 'password' : 'text'}
                      className="input"
                      autoComplete="off"
                      value={isSecret ? (secrets[field.key] ?? '') : (values[field.key] ?? '')}
                      placeholder={
                        isSecret && isSecretSaved
                          ? t('設定済み（変更する場合のみ入力）')
                          : ''
                      }
                      onChange={(e) => {
                        const val = e.target.value;
                        if (isSecret) {
                          setSecrets((prev) => ({ ...prev, [field.key]: val }));
                        } else {
                          setValues((prev) => ({ ...prev, [field.key]: val }));
                        }
                      }}
                    />
                  </div>
                );
              })}
            </div>
          )}

          <div className="settings-row" style={{ borderTop: '1px solid var(--border-subtle)' }}>
            <label
              htmlFor="sync-cloud-only-mode"
              className="settings-row-label"
              style={{ cursor: isNone ? 'not-allowed' : 'pointer', opacity: isNone ? 0.6 : 1 }}
            >
              <span className="settings-row-title">{t('クラウドのみモード')}</span>
              <span className="text-muted">
                {t('同期済みのノートの本文をローカルに保持せず、閲覧時にクラウドから読み込みます。')}
              </span>
            </label>
            <div className="settings-row-control">
              <input
                id="sync-cloud-only-mode"
                type="checkbox"
                disabled={isNone}
                checked={!isNone && cloudOnlyMode}
                onChange={(e) => setCloudOnlyMode(e.target.checked)}
              />
            </div>
          </div>
        </div>
      </section>

      <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
        <button
          type="button"
          className="btn btn-primary"
          disabled={saving || testing || syncing}
          onClick={() => void handleSave()}
        >
          {saving ? <Loader2 size={14} strokeWidth={1.75} className="spin" /> : <Save size={14} strokeWidth={1.75} />}
          {saving ? t('保存中...') : t('保存')}
        </button>

        <button
          type="button"
          className="btn btn-secondary"
          disabled={isNone || saving || testing || syncing}
          onClick={() => void handleTestConnection()}
        >
          {testing ? <Loader2 size={14} strokeWidth={1.75} className="spin" /> : <Wifi size={14} strokeWidth={1.75} />}
          {testing ? t('確認中...') : t('接続テスト')}
        </button>

        <button
          type="button"
          className="btn btn-secondary"
          disabled={isNone || saving || testing || syncing}
          onClick={() => void handleSyncNow()}
        >
          {syncing ? <Loader2 size={14} strokeWidth={1.75} className="spin" /> : <RefreshCw size={14} strokeWidth={1.75} />}
          {syncing ? t('同期中...') : t('今すぐ同期')}
        </button>
      </div>

      {feedback && (
        <div
          role={feedback.ok ? 'status' : 'alert'}
          className={`status-chip ${feedback.ok ? 'ok' : 'danger'}`}
          style={{ alignSelf: 'flex-start', height: 'auto', padding: '6px 12px', whiteSpace: 'normal' }}
        >
          {feedback.ok && <Check size={14} strokeWidth={1.75} />}
          <span>{feedback.msg}</span>
        </div>
      )}

      <section className="surface-card" style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
          <Cloud size={15} strokeWidth={1.75} />
          <strong style={{ fontSize: '13px' }}>{t('同期ステータス')}</strong>
        </div>
        <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap', fontSize: '12.5px' }}>
          <span className="text-muted">{t('最終同期時刻:')}</span>
          <span className="mono-num">
            {lastSyncAt ? formatDateTime(lastSyncAt) : t('未同期')}
          </span>
        </div>
        {lastError && (
          <div
            role="alert"
            style={{
              padding: '8px 12px',
              borderRadius: '8px',
              backgroundColor: 'var(--danger-bg)',
              color: 'var(--danger)',
              fontSize: '12.5px',
            }}
          >
            {sanitizeUserErrorText(lastError)}
          </div>
        )}
      </section>
    </div>
  );
};
