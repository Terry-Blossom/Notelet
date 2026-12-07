import React, { useState } from 'react';
import { Check } from 'lucide-react';
import {
  AppSettings,
  Folder,
  IntegrationAdapterInfo,
  SecretStatus,
} from '../types';
import { isAndroidRuntime } from '../lib/platform';
import { t } from '../i18n';

interface IntegrationsViewProps {
  settings: AppSettings;
  adapters: IntegrationAdapterInfo[];
  secretStatus: SecretStatus | null;
  mcpPreview: string;
  folders?: Folder[];
  onSaveSettings: (next: AppSettings) => Promise<void>;
  onSetSecret: (key: string, value: string) => Promise<void>;
}

export const IntegrationsView: React.FC<IntegrationsViewProps> = ({
  settings,
  adapters,
  secretStatus,
  mcpPreview,
  folders = [],
  onSaveSettings,
  onSetSecret,
}) => {
  const [secretInputs, setSecretInputs] = useState<Record<string, string>>({});
  const [toast, setToast] = useState<string | null>(null);
  const activeAdapters = adapters.filter((a) => a.status !== 'unimplemented');
  const plannedAdapters = adapters.filter((a) => a.status === 'unimplemented');

  const flash = (msg: string) => {
    setToast(msg);
    setTimeout(() => setToast(null), 3500);
  };

  const update = (patch: Partial<AppSettings>) => {
    void onSaveSettings({ ...settings, ...patch });
  };

  const saveKey = async (keyName: string) => {
    const val = (secretInputs[keyName] || '').trim();
    if (!val) {
      flash(t('設定を保存しました'));
      return;
    }
    await onSetSecret(keyName, val);
    setSecretInputs((p) => ({ ...p, [keyName]: '' }));
    flash(t('トークンを暗号化して保存しました'));
  };

  return (
    <div className="page-container">
      {toast && (
        <div className="status-chip ok" style={{ alignSelf: 'flex-start' }}>
          <Check size={14} strokeWidth={1.5} />
          {toast}
        </div>
      )}

      {/* Webhook & MCP */}
      <section className="surface-card" style={{ display: 'flex', flexDirection: 'column', gap: '12px' }}>
        <h2 className="section-title">{t('Webhook / MCP 連携')}</h2>
        <div className="integration-secret-row" style={{ display: 'flex', gap: '8px' }}>
          <input
            type="password"
            className="input"
            placeholder={
              secretStatus?.slack_webhook_url
                ? t('Slack Incoming Webhook URL（保存済み）')
                : 'Slack Incoming Webhook URL'
            }
            value={secretInputs['slack_webhook_url'] || ''}
            onChange={(e) => setSecretInputs((p) => ({ ...p, slack_webhook_url: e.target.value }))}
          />
          <button type="button" className="btn btn-secondary" onClick={() => saveKey('slack_webhook_url')}>
            {t('保存')}
          </button>
        </div>
        {folders.length > 0 && (
          <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
            <span className="text-muted" style={{ fontSize: '12px' }}>
              {t('要約完了時に Slack へ自動共有するスペース（選択したスペースのノートのみ自動送信）')}
            </span>
            <div style={{ display: 'flex', flexWrap: 'wrap', gap: '8px' }}>
              {folders.map((folder) => {
                const selected = (settings.auto_share_slack_folder_ids ?? []).includes(folder.id);
                return (
                  <label
                    key={folder.id}
                    style={{
                      display: 'inline-flex',
                      alignItems: 'center',
                      gap: '8px',
                      fontSize: '12px',
                      cursor: 'pointer',
                    }}
                  >
                    <input
                      type="checkbox"
                      checked={selected}
                      onChange={(e) => {
                        const prev = settings.auto_share_slack_folder_ids ?? [];
                        const next = e.target.checked
                          ? Array.from(new Set([...prev, folder.id]))
                          : prev.filter((id) => id !== folder.id);
                        update({ auto_share_slack_folder_ids: next });
                      }}
                    />
                    <span>{folder.name}</span>
                  </label>
                );
              })}
            </div>
          </div>
        )}
        <input
          type="url"
          className="input"
          placeholder={t('汎用 Webhook URL（任意）')}
          value={settings.generic_webhook_url}
          onChange={(e) => update({ generic_webhook_url: e.target.value })}
        />
        {mcpPreview && !isAndroidRuntime() && (
          <details style={{ fontSize: '12px' }}>
            <summary style={{ cursor: 'pointer', color: 'var(--text-secondary)' }}>
              {t('MCP サーバー設定（Claude Desktop / Cursor 用）を表示')}
            </summary>
            <pre className="surface-subtle mono-num" style={{ margin: '8px 0 0', fontSize: '12px', overflowX: 'auto' }}>
              {mcpPreview}
            </pre>
          </details>
        )}
      </section>

      {/* Calendar ICS */}
      <section className="surface-card" style={{ display: 'flex', flexDirection: 'column', gap: '12px' }}>
        <h2 className="section-title">{t('カレンダー連携 (ICS URL)')}</h2>
        <p className="text-muted" style={{ margin: 0 }}>
          {t('Google Calendar や Outlook の非公開 ICS URL を登録すると、ホーム画面の予定リストに会議予定と参加者が自動反映されます。')}
        </p>
        <input
          type="url"
          className="input"
          placeholder="https://calendar.google.com/calendar/ical/.../basic.ics"
          value={settings.calendar_ics_url ?? ''}
          onChange={(e) => update({ calendar_ics_url: e.target.value })}
        />
      </section>

      {/* Issue Tracker: GitHub / Linear / Jira */}
      <section className="surface-card" style={{ display: 'flex', flexDirection: 'column', gap: '12px' }}>
        <div>
          <h2 className="section-title">{t('Issue / タスク起票連携 (GitHub / Linear / Jira)')}</h2>
          <p className="text-muted" style={{ margin: '4px 0 0' }}>
            {t('ノート内のアクション項目からワンクリックで Issue を作成できます。')}
          </p>
        </div>

        <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
          <label className="text-muted">GitHub Issues</label>
          <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
            <input
              className="input"
              style={{ flex: '1 1 180px' }}
              placeholder={t('owner/repo (例: Terry-Blossom/Notelet)')}
              value={settings.github_repo ?? ''}
              onChange={(e) => update({ github_repo: e.target.value })}
            />
            <input
              type="password"
              className="input"
              style={{ flex: '1 1 200px' }}
              placeholder={secretStatus?.github_issue_token ? t('GitHub PAT（保存済み）') : 'GitHub Personal Access Token'}
              value={secretInputs['github_issue_token'] || ''}
              onChange={(e) => setSecretInputs((p) => ({ ...p, github_issue_token: e.target.value }))}
            />
            <button type="button" className="btn btn-secondary" onClick={() => saveKey('github_issue_token')}>
              {t('保存')}
            </button>
          </div>
        </div>

        <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
          <label className="text-muted">Linear</label>
          <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
            <input
              className="input"
              style={{ flex: '1 1 180px' }}
              placeholder="Linear Team ID"
              value={settings.linear_team_id ?? ''}
              onChange={(e) => update({ linear_team_id: e.target.value })}
            />
            <input
              type="password"
              className="input"
              style={{ flex: '1 1 200px' }}
              placeholder={secretStatus?.linear_api_key ? t('Linear API Key（保存済み）') : 'Linear API Key (lin_api_...)'}
              value={secretInputs['linear_api_key'] || ''}
              onChange={(e) => setSecretInputs((p) => ({ ...p, linear_api_key: e.target.value }))}
            />
            <button type="button" className="btn btn-secondary" onClick={() => saveKey('linear_api_key')}>
              {t('保存')}
            </button>
          </div>
        </div>

        <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
          <label className="text-muted">Jira</label>
          <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
            <input
              className="input"
              style={{ flex: '1 1 200px' }}
              placeholder="https://your-domain.atlassian.net"
              value={settings.jira_base_url ?? ''}
              onChange={(e) => update({ jira_base_url: e.target.value })}
            />
            <input
              className="input"
              style={{ flex: '1 1 160px' }}
              placeholder="Jira Email"
              value={settings.jira_email ?? ''}
              onChange={(e) => update({ jira_email: e.target.value })}
            />
            <input
              className="input"
              style={{ flex: '0 1 110px' }}
              placeholder="Project Key"
              value={settings.jira_project_key ?? ''}
              onChange={(e) => update({ jira_project_key: e.target.value })}
            />
            <input
              type="password"
              className="input"
              style={{ flex: '1 1 180px' }}
              placeholder={secretStatus?.jira_api_token ? t('Jira API Token（保存済み）') : 'Jira API Token'}
              value={secretInputs['jira_api_token'] || ''}
              onChange={(e) => setSecretInputs((p) => ({ ...p, jira_api_token: e.target.value }))}
            />
            <button type="button" className="btn btn-secondary" onClick={() => saveKey('jira_api_token')}>
              {t('保存')}
            </button>
          </div>
        </div>
      </section>

      {/* Granola API */}
      <section className="surface-card" style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
        <h2 className="section-title">{t('Granola API キー（インポート用）')}</h2>
        <div className="integration-secret-row" style={{ display: 'flex', gap: '8px', alignItems: 'center' }}>
          <input
            type="password"
            className="input"
            placeholder={secretStatus?.granola_api_key ? t('Granola API Key（保存済み）') : 'Granola API Key'}
            value={secretInputs['granola_api_key'] || ''}
            onChange={(e) => setSecretInputs((p) => ({ ...p, granola_api_key: e.target.value }))}
          />
          <button type="button" className="btn btn-secondary" onClick={() => saveKey('granola_api_key')}>
            {t('保存')}
          </button>
        </div>
      </section>

      {/* Adapter status */}
      <section className="surface-card" style={{ display: 'flex', flexDirection: 'column', gap: '12px' }}>
        <h2 className="section-title">{t('連携アダプター')}</h2>
        <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
          {activeAdapters.map((adapter) => (
            <div
              key={adapter.id}
              className="surface-subtle"
              style={{ display: 'flex', flexDirection: 'column', gap: '4px', padding: '10px 12px' }}
            >
              <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
                <strong style={{ fontSize: '13px' }}>{adapter.name}</strong>
                <span className="status-chip ok" style={{ fontSize: '11px' }}>
                  {adapter.status === 'implemented' ? t('利用可能') : t('設定待ち')}
                </span>
                <span className="text-muted" style={{ fontSize: '11px' }}>{adapter.category}</span>
              </div>
              <p className="text-muted" style={{ margin: 0, fontSize: '12px' }}>{adapter.description}</p>
            </div>
          ))}
        </div>

        {plannedAdapters.length > 0 && (
          <details className="surface-subtle" style={{ padding: '10px 12px' }}>
            <summary style={{ cursor: 'pointer', color: 'var(--text-secondary)', fontSize: '13px', fontWeight: 600 }}>
              {t('今後の予定（未実装）')}
            </summary>
            <p className="text-muted" style={{ margin: '8px 0', fontSize: '12px' }}>
              {t('以下は将来の連携候補です。現時点では有効なアダプターとしては動作しません。')}
            </p>
            <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
              {plannedAdapters.map((adapter) => (
                <div
                  key={adapter.id}
                  style={{ display: 'flex', flexDirection: 'column', gap: '4px', opacity: 0.85 }}
                >
                  <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
                    <strong style={{ fontSize: '13px' }}>{adapter.name}</strong>
                    <span className="status-chip" style={{ fontSize: '11px' }}>{t('未実装')}</span>
                    <span className="text-muted" style={{ fontSize: '11px' }}>{adapter.category}</span>
                  </div>
                  <p className="text-muted" style={{ margin: 0, fontSize: '12px' }}>{adapter.description}</p>
                </div>
              ))}
            </div>
          </details>
        )}
      </section>
    </div>
  );
};
