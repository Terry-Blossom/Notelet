import React, { useCallback, useEffect, useState } from 'react';
import {
  AlertTriangle,
  Check,
  Cloud,
  Copy,
  Loader2,
  RefreshCw,
  RotateCcw,
  Save,
  Wifi,
} from 'lucide-react';
import {
  AppDataSnapshot,
  AppSettings,
  ProviderInfo,
  SyncConfig,
  SyncConflictRecord,
  SyncConflictStrategy,
  SyncDiagnostics,
  SyncHandshakeInfo,
  SyncSseState,
  SyncSseStatusEvent,
  SyncStatusEvent,
} from '../../types';
import {
  apiForceFullResync,
  apiGetSyncDiagnostics,
  apiListSyncConflicts,
  apiResolveSyncConflict,
  apiRetryFailedSync,
  apiSyncGetConfig,
  apiSyncListProviders,
  apiSyncNow,
  apiSyncSetConfig,
  apiTestSyncConnectionDetail,
  isTauriRuntime,
} from '../../lib/tauri';
import { formatDateTime, sanitizeUserErrorText } from '../../lib/format';
import { ConflictResolutionModal } from '../ConflictResolutionModal';
import { t } from '../../i18n';

const FIELD_LABEL_CANONICAL_MAP: Record<string, string> = {
  'sync.tailscale.server_url': 'セルフホストサーバー URL (Notelet-Server)',
  'sync.tailscale.serverUrl': 'セルフホストサーバー URL (Notelet-Server)',
  server_url: 'セルフホストサーバー URL (Notelet-Server)',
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

export function resolveSyncProviderLabel(provider: ProviderInfo): string {
  if (
    provider.id === 'tailscale' ||
    provider.id === 'notelet_server' ||
    provider.id === 'notelet-server' ||
    provider.name === 'Notelet-Server (Tailscale)'
  ) {
    return t('セルフホストサーバー (Notelet-Server)');
  }
  return provider.name;
}

function isSelfHostedId(providerId: string): boolean {
  const norm = providerId.trim().toLowerCase();
  return norm === 'tailscale' || norm === 'notelet_server' || norm === 'notelet-server';
}

function getSseBadgeMeta(state: SyncSseState): { label: string; chipClass: string } {
  switch (state) {
    case 'connected':
      return { label: t('リアルタイム接続中'), chipClass: 'ok' };
    case 'reconnecting':
      return { label: t('再接続中'), chipClass: 'warn' };
    case 'unsupported':
      return { label: t('v1 互換（ポーリング）'), chipClass: 'accent' };
    default:
      return { label: t('オフライン'), chipClass: '' };
  }
}

function isV2Handshake(info: SyncHandshakeInfo): boolean {
  if (typeof info.v2_supported === 'boolean') return info.v2_supported;
  return info.protocol_version >= 2;
}

export interface SyncSettingsPanelProps {
  settings: AppSettings;
  syncStatus?: SyncStatusEvent | null;
  sseStatus?: SyncSseStatusEvent | null;
  conflictCount?: number;
  onOpenConflicts?: () => void;
  onConflictsChanged?: () => Promise<void> | void;
  onBeforeSync?: () => Promise<void> | void;
  onSyncSnapshot?: (snapshot: AppDataSnapshot) => void;
  onConfigSaved?: () => Promise<void> | void;
  onNotice?: (message: string) => void;
}

export const SyncSettingsPanel: React.FC<SyncSettingsPanelProps> = ({
  settings,
  syncStatus,
  sseStatus,
  conflictCount,
  onOpenConflicts,
  onConflictsChanged,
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
  const [diagnostics, setDiagnostics] = useState<SyncDiagnostics | null>(null);
  const [handshakeInfo, setHandshakeInfo] = useState<SyncHandshakeInfo | null>(null);

  const [localConflictsOpen, setLocalConflictsOpen] = useState<boolean>(false);
  const [localConflicts, setLocalConflicts] = useState<SyncConflictRecord[]>([]);
  const [localConflictsLoading, setLocalConflictsLoading] = useState<boolean>(false);
  const [localConflictsError, setLocalConflictsError] = useState<string | null>(null);

  const [loading, setLoading] = useState<boolean>(isTauriRuntime());
  const [saving, setSaving] = useState<boolean>(false);
  const [testing, setTesting] = useState<boolean>(false);
  const [syncing, setSyncing] = useState<boolean>(false);
  const [recovering, setRecovering] = useState<'full' | 'retry' | null>(null);
  const [feedback, setFeedback] = useState<{ ok: boolean; msg: string } | null>(null);

  const applyConfig = useCallback((cfg: SyncConfig) => {
    setProvider(cfg.provider || 'none');
    setValues(cfg.values ?? {});
    setSecretsSet(cfg.secrets_set ?? {});
    setCloudOnlyMode(Boolean(cfg.cloud_only_mode));
    setLastSyncAt(cfg.last_sync_at ?? null);
    setLastError(cfg.last_error ?? null);
  }, []);

  const refreshDiagnostics = useCallback(async () => {
    if (!isTauriRuntime()) return;
    try {
      const diag = await apiGetSyncDiagnostics();
      setDiagnostics(diag);
    } catch {
      // Keep previous diagnostics snapshot on transient failure
    }
  }, []);

  useEffect(() => {
    if (!syncStatus) return;
    setLastSyncAt(syncStatus.last_sync_at ?? null);
    setLastError(syncStatus.last_error ?? null);
    void refreshDiagnostics();
  }, [refreshDiagnostics, syncStatus]);

  useEffect(() => {
    if (!sseStatus) return;
    void refreshDiagnostics();
  }, [refreshDiagnostics, sseStatus]);

  useEffect(() => {
    if (!isTauriRuntime()) {
      setLoading(false);
      return;
    }
    let active = true;
    setLoading(true);
    void Promise.allSettled([
      apiSyncListProviders(),
      apiSyncGetConfig(),
      apiGetSyncDiagnostics(),
    ])
      .then(([provRes, cfgRes, diagRes]) => {
        if (!active) return;
        if (provRes.status === 'fulfilled' && Array.isArray(provRes.value)) {
          setProviders(provRes.value);
        } else if (provRes.status === 'rejected') {
          setFeedback({ ok: false, msg: sanitizeUserErrorText(provRes.reason) });
        }
        if (cfgRes.status === 'fulfilled' && cfgRes.value) {
          applyConfig(cfgRes.value);
        } else if (cfgRes.status === 'rejected') {
          setFeedback({ ok: false, msg: sanitizeUserErrorText(cfgRes.reason) });
        }
        if (diagRes.status === 'fulfilled' && diagRes.value) {
          setDiagnostics(diagRes.value);
        }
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
  const busy = saving || testing || syncing || recovering !== null;

  const effectiveSseState: SyncSseState =
    sseStatus?.state ?? diagnostics?.sse_state ?? 'offline';
  const sseBadge = getSseBadgeMeta(effectiveSseState);
  const effectiveConflictCount = Math.max(
    diagnostics?.conflict_count ?? 0,
    conflictCount ?? 0
  );
  const displayLastSyncAt = lastSyncAt ?? diagnostics?.last_sync_at ?? null;
  const displayServerVersion =
    diagnostics?.server_version ??
    sseStatus?.server_version ??
    handshakeInfo?.server_version ??
    null;
  const displayErrorRaw = lastError ?? diagnostics?.last_error_redacted ?? null;
  const displayError = displayErrorRaw ? sanitizeUserErrorText(displayErrorRaw) : null;

  const handleProviderChange = (nextProvider: string) => {
    setProvider(nextProvider);
    setSecrets({});
    setFeedback(null);
    setHandshakeInfo(null);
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
        await refreshDiagnostics();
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
        const info = await apiTestSyncConnectionDetail();
        setHandshakeInfo(info);
        await refreshDiagnostics();
      } else {
        setHandshakeInfo(null);
      }
      setFeedback({ ok: true, msg: t('接続に成功しました') });
    } catch (err) {
      setHandshakeInfo(null);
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
        await refreshDiagnostics();
        await onConflictsChanged?.();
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

  const handleForceFullResync = async () => {
    if (isNone) return;
    setRecovering('full');
    setFeedback(null);
    try {
      if (isTauriRuntime()) {
        await onBeforeSync?.();
        const snap = await apiForceFullResync();
        if (snap) onSyncSnapshot?.(snap);
        const refreshed = await apiSyncGetConfig();
        if (refreshed) applyConfig(refreshed);
        await refreshDiagnostics();
        await onConflictsChanged?.();
      }
      const msg = t('強制フル再同期を開始・完了しました');
      setFeedback({ ok: true, msg });
      onNotice?.(msg);
    } catch (err) {
      const msg = sanitizeUserErrorText(err);
      setLastError(msg);
      setFeedback({ ok: false, msg });
    } finally {
      setRecovering(null);
    }
  };

  const handleRetryFailed = async () => {
    if (isNone) return;
    setRecovering('retry');
    setFeedback(null);
    try {
      if (isTauriRuntime()) {
        await onBeforeSync?.();
        const snap = await apiRetryFailedSync();
        if (snap) onSyncSnapshot?.(snap);
        const refreshed = await apiSyncGetConfig();
        if (refreshed) applyConfig(refreshed);
        await refreshDiagnostics();
        await onConflictsChanged?.();
      }
      const msg = t('失敗した同期の再試行を実行しました');
      setFeedback({ ok: true, msg });
      onNotice?.(msg);
    } catch (err) {
      const msg = sanitizeUserErrorText(err);
      setLastError(msg);
      setFeedback({ ok: false, msg });
    } finally {
      setRecovering(null);
    }
  };

  const handleCopyErrorLog = async () => {
    const lines = [
      `provider: ${provider}`,
      `sse_state: ${effectiveSseState}`,
      `server_version: ${displayServerVersion ?? '-'}`,
      `protocol_version: ${
        diagnostics?.protocol_version ?? handshakeInfo?.protocol_version ?? '-'
      }`,
      `last_server_seq: ${diagnostics?.last_server_seq ?? sseStatus?.latest_seq ?? 0}`,
      `outbox_pending: ${diagnostics?.outbox_pending_count ?? 0}`,
      `outbox_retry: ${diagnostics?.outbox_retry_count ?? 0}`,
      `conflicts: ${effectiveConflictCount}`,
      `last_sync_at: ${displayLastSyncAt ?? '-'}`,
      `last_error: ${sanitizeUserErrorText(diagnostics?.last_error_redacted ?? lastError ?? '-')}`,
    ];
    const text = lines.join('\n');
    try {
      if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
        const msg = t('エラーログをコピーしました');
        setFeedback({ ok: true, msg });
        onNotice?.(msg);
      } else {
        setFeedback({ ok: false, msg: t('クリップボードへのコピーに失敗しました') });
      }
    } catch {
      setFeedback({ ok: false, msg: t('クリップボードへのコピーに失敗しました') });
    }
  };

  const handleOpenConflicts = async () => {
    if (onOpenConflicts) {
      onOpenConflicts();
      return;
    }
    setLocalConflictsOpen(true);
    if (!isTauriRuntime()) return;
    setLocalConflictsLoading(true);
    setLocalConflictsError(null);
    try {
      const list = await apiListSyncConflicts();
      setLocalConflicts(list);
    } catch (err) {
      setLocalConflictsError(sanitizeUserErrorText(err));
    } finally {
      setLocalConflictsLoading(false);
    }
  };

  const handleResolveLocalConflict = async (
    conflictId: string,
    strategy: SyncConflictStrategy
  ) => {
    const snap = await apiResolveSyncConflict(conflictId, strategy);
    if (snap) onSyncSnapshot?.(snap);
    const list = await apiListSyncConflicts();
    setLocalConflicts(list);
    await refreshDiagnostics();
    await onConflictsChanged?.();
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
                style={{ width: 'min(100%, 260px)' }}
                value={provider}
                onChange={(e) => handleProviderChange(e.target.value)}
              >
                <option value="none">{t('なし（この端末のみ）')}</option>
                {selectableProviders.map((p) => (
                  <option key={p.id} value={p.id}>
                    {resolveSyncProviderLabel(p)}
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
              {isSelfHostedId(activeProviderInfo.id) && (
                <p className="text-muted" style={{ margin: 0, fontSize: '12px', lineHeight: 1.5 }}>
                  {t(
                    'Tailscale・LAN・Caddy・Nginx・Cloudflare Tunnel など経由で接続できるセルフホスト Notelet-Server の URL を入力します。'
                  )}
                </p>
              )}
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
          disabled={busy}
          onClick={() => void handleSave()}
        >
          {saving ? <Loader2 size={14} strokeWidth={1.75} className="spin" /> : <Save size={14} strokeWidth={1.75} />}
          {saving ? t('保存中...') : t('保存')}
        </button>

        <button
          type="button"
          className="btn btn-secondary"
          disabled={isNone || busy}
          onClick={() => void handleTestConnection()}
        >
          {testing ? <Loader2 size={14} strokeWidth={1.75} className="spin" /> : <Wifi size={14} strokeWidth={1.75} />}
          {testing ? t('確認中...') : t('接続テスト')}
        </button>

        <button
          type="button"
          className="btn btn-secondary"
          disabled={isNone || busy}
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

      {handshakeInfo && (
        <div
          className="surface-subtle"
          aria-label={t('接続テスト')}
          style={{
            display: 'flex',
            flexWrap: 'wrap',
            gap: '8px 16px',
            fontSize: '12.5px',
          }}
        >
          <span>
            <span className="text-muted">{t('サーバーバージョン:')} </span>
            <strong className="mono-num">{`v${handshakeInfo.server_version}`}</strong>
          </span>
          <span>
            <span className="text-muted">{t('プロトコル:')} </span>
            <span className={`status-chip ${isV2Handshake(handshakeInfo) ? 'ok' : 'accent'}`}>
              {isV2Handshake(handshakeInfo) ? 'v2' : t('v1 互換')}
            </span>
          </span>
          <span>
            <span className="text-muted">{t('認証:')} </span>
            <span>{handshakeInfo.auth_required ? t('認証あり') : t('認証不要')}</span>
          </span>
          <span>
            <span className="text-muted">{t('ノート件数:')} </span>
            <strong className="mono-num">{t('{0} 件', [handshakeInfo.entity_counts?.note ?? 0])}</strong>
          </span>
        </div>
      )}

      <section className="surface-card" style={{ display: 'flex', flexDirection: 'column', gap: '12px' }}>
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: '8px',
            flexWrap: 'wrap',
          }}
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
            <Cloud size={15} strokeWidth={1.75} />
            <strong style={{ fontSize: '13px' }}>{t('同期ステータス')}</strong>
          </div>
          <span className={`status-chip ${sseBadge.chipClass}`}>{sseBadge.label}</span>
        </div>

        <div
          style={{
            display: 'grid',
            gridTemplateColumns: 'repeat(auto-fit, minmax(170px, 1fr))',
            gap: '8px 16px',
            fontSize: '12.5px',
          }}
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: '6px', flexWrap: 'wrap' }}>
            <span className="text-muted">{t('最終同期時刻:')}</span>
            <span className="mono-num">
              {displayLastSyncAt ? formatDateTime(displayLastSyncAt) : t('未同期')}
            </span>
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: '6px', flexWrap: 'wrap' }}>
            <span className="text-muted">{t('サーバーバージョン:')}</span>
            <span className="mono-num">
              {displayServerVersion ? `v${displayServerVersion}` : '-'}
            </span>
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: '6px', flexWrap: 'wrap' }}>
            <span className="text-muted">{t('Outbox 待機:')}</span>
            <span className="mono-num">{diagnostics?.outbox_pending_count ?? 0}</span>
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: '6px', flexWrap: 'wrap' }}>
            <span className="text-muted">{t('リトライ待ち:')}</span>
            <span className="mono-num">{diagnostics?.outbox_retry_count ?? 0}</span>
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: '6px', flexWrap: 'wrap' }}>
            <span className="text-muted">{t('最新シーケンス:')}</span>
            <span className="mono-num">
              {diagnostics?.last_server_seq ?? sseStatus?.latest_seq ?? 0}
            </span>
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: '6px', flexWrap: 'wrap' }}>
            <span className="text-muted">{t('競合件数:')}</span>
            <button
              type="button"
              className={`btn btn-sm ${effectiveConflictCount > 0 ? 'btn-secondary' : 'btn-ghost'}`}
              style={
                effectiveConflictCount > 0
                  ? {
                      color: 'var(--warning)',
                      backgroundColor: 'var(--warning-bg)',
                      borderColor: 'var(--warning-border)',
                    }
                  : undefined
              }
              onClick={() => void handleOpenConflicts()}
            >
              {effectiveConflictCount > 0 && (
                <AlertTriangle size={13} strokeWidth={1.75} aria-hidden="true" />
              )}
              <span className="mono-num">{t('{0} 件の競合を解決', [effectiveConflictCount])}</span>
            </button>
          </div>
        </div>

        {displayError && (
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
            {displayError}
          </div>
        )}

        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            gap: '8px',
            flexWrap: 'wrap',
            paddingTop: '4px',
            borderTop: '1px solid var(--border-subtle)',
          }}
        >
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            disabled={isNone || busy}
            onClick={() => void handleForceFullResync()}
          >
            {recovering === 'full' ? (
              <Loader2 size={13} strokeWidth={1.75} className="spin" />
            ) : (
              <RefreshCw size={13} strokeWidth={1.75} />
            )}
            {t('強制フル再同期')}
          </button>

          <button
            type="button"
            className="btn btn-secondary btn-sm"
            disabled={isNone || busy}
            onClick={() => void handleRetryFailed()}
          >
            {recovering === 'retry' ? (
              <Loader2 size={13} strokeWidth={1.75} className="spin" />
            ) : (
              <RotateCcw size={13} strokeWidth={1.75} />
            )}
            {t('失敗を再試行')}
          </button>

          <button
            type="button"
            className="btn btn-ghost btn-sm"
            onClick={() => void handleCopyErrorLog()}
          >
            <Copy size={13} strokeWidth={1.75} />
            {t('エラーログをコピー')}
          </button>
        </div>
      </section>

      {!onOpenConflicts && (
        <ConflictResolutionModal
          open={localConflictsOpen}
          conflicts={localConflicts}
          loading={localConflictsLoading}
          error={localConflictsError}
          onClose={() => setLocalConflictsOpen(false)}
          onResolve={handleResolveLocalConflict}
        />
      )}
    </div>
  );
};
