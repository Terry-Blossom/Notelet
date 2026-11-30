import React, { useState } from 'react';
import { Check, ExternalLink, Key, Loader2, Search } from 'lucide-react';
import { AppSettings, NotionTarget, SecretStatus } from '../types';
import { t } from '../i18n';

export interface NotionSetupSectionProps {
  settings: AppSettings;
  secretStatus: SecretStatus | null;
  onSaveSettings: (next: AppSettings) => Promise<void>;
  onSetSecret: (key: string, value: string) => Promise<void>;
  onNotionSearchTargets: (query: string) => Promise<NotionTarget[]>;
  onNotionOAuthUrl: (clientId: string, redirectUri: string) => Promise<string>;
  onNotionExchangeCode: (
    clientId: string,
    clientSecret: string,
    code: string,
    redirectUri: string
  ) => Promise<string>;
  onNotionPullNotes?: () => Promise<void>;
  showPullButton?: boolean;
  onNotice?: (message: string) => void;
}

export const NotionSetupSection: React.FC<NotionSetupSectionProps> = ({
  settings,
  secretStatus,
  onSaveSettings,
  onSetSecret,
  onNotionSearchTargets,
  onNotionOAuthUrl,
  onNotionExchangeCode,
  onNotionPullNotes,
  showPullButton = true,
  onNotice,
}) => {
  const [tokenInput, setTokenInput] = useState('');
  const [notionClientId, setNotionClientId] = useState('');
  const [notionClientSecret, setNotionClientSecret] = useState('');
  const [notionRedirectUri, setNotionRedirectUri] = useState('http://localhost:1420/oauth/notion');
  const [notionAuthUrl, setNotionAuthUrl] = useState('');
  const [notionCode, setNotionCode] = useState('');
  const [notionQuery, setNotionQuery] = useState('');
  const [notionTargets, setNotionTargets] = useState<NotionTarget[]>([]);
  const [notionFetching, setNotionFetching] = useState(false);
  const [notionPulling, setNotionPulling] = useState(false);
  const [savingToken, setSavingToken] = useState(false);
  const [localToast, setLocalToast] = useState<string | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  const flash = (msg: string) => {
    setErrorMessage(null);
    if (onNotice) {
      onNotice(msg);
      return;
    }
    setLocalToast(msg);
    setTimeout(() => setLocalToast(null), 3500);
  };

  const update = async (patch: Partial<AppSettings>) => {
    setErrorMessage(null);
    try {
      await onSaveSettings({ ...settings, ...patch });
    } catch (err) {
      setErrorMessage(err instanceof Error ? err.message : String(err));
    }
  };

  const saveToken = async () => {
    const val = tokenInput.trim();
    if (!val) {
      flash(t('設定を保存しました'));
      return;
    }
    setSavingToken(true);
    setErrorMessage(null);
    try {
      await onSetSecret('notion_access_token', val);
      setTokenInput('');
      flash(t('トークンを暗号化して保存しました'));
    } catch (err) {
      setErrorMessage(err instanceof Error ? err.message : String(err));
    } finally {
      setSavingToken(false);
    }
  };

  const hasToken = Boolean(secretStatus?.notion_access_token);

  return (
    <section className="surface-card" style={{ display: 'flex', flexDirection: 'column', gap: '16px' }}>
      {localToast && (
        <div className="status-chip ok" style={{ alignSelf: 'flex-start' }}>
          <Check size={14} strokeWidth={1.5} />
          {localToast}
        </div>
      )}
      {errorMessage && (
        <div
          role="alert"
          style={{
            padding: '10px 12px',
            borderRadius: '8px',
            backgroundColor: 'var(--danger-bg)',
            color: 'var(--danger)',
            fontSize: '12.5px',
          }}
        >
          {errorMessage}
        </div>
      )}

      <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '12px', flexWrap: 'wrap' }}>
        <div>
          <h2 className="section-title">{t('Notion 同期')}</h2>
          <p className="text-muted" style={{ margin: '4px 0 0' }}>
            {t('文字起こし・要約・メモ・チャット履歴を Notion データベースまたはページへ同期します。')}
          </p>
        </div>
        <span className={`status-chip ${hasToken ? 'ok' : 'warn'}`}>
          {hasToken ? t('トークン保存済み') : t('トークン未設定')}
        </span>
      </div>

      <div className="integration-secret-row" style={{ display: 'flex', gap: '8px', alignItems: 'center' }}>
        <input
          type="password"
          className="input"
          aria-label={t('Notion Integration Token')}
          placeholder={
            hasToken
              ? t('Notion Integration Token（保存済み・更新する場合のみ入力）')
              : 'Notion Integration Token (secret_... / ntn_...)'
          }
          value={tokenInput}
          onChange={(e) => setTokenInput(e.target.value)}
          onBlur={() => {
            if (tokenInput.trim()) {
              void saveToken();
            }
          }}
        />
        <button
          type="button"
          className="btn btn-primary"
          disabled={savingToken}
          onClick={() => void saveToken()}
        >
          <Key size={14} strokeWidth={1.5} />
          {t('保存')}
        </button>
      </div>

      <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
          <label className="text-muted">{t('同期先データベース / ページ')}</label>
          {settings.notion_target_name && (
            <span className="status-chip accent">
              {t('現在: {0} ({1})', [settings.notion_target_name, settings.notion_target_type])}
            </span>
          )}
        </div>
        <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
          <div style={{ position: 'relative', flex: 1, minWidth: '200px' }}>
            <Search
              size={15}
              strokeWidth={1.5}
              style={{
                position: 'absolute',
                left: '12px',
                top: '50%',
                transform: 'translateY(-50%)',
                color: 'var(--text-muted)',
              }}
            />
            <input
              type="text"
              className="input"
              style={{ paddingLeft: '36px' }}
              placeholder={t('データベース名またはページ名で検索（空欄で一覧取得）')}
              value={notionQuery}
              onChange={(e) => setNotionQuery(e.target.value)}
            />
          </div>
          <button
            type="button"
            className="btn btn-secondary"
            disabled={notionFetching}
            onClick={async () => {
              setNotionFetching(true);
              setErrorMessage(null);
              try {
                const res = await onNotionSearchTargets(notionQuery);
                setNotionTargets(res);
              } catch (err) {
                setErrorMessage(err instanceof Error ? err.message : String(err));
              } finally {
                setNotionFetching(false);
              }
            }}
          >
            {notionFetching && <Loader2 size={15} strokeWidth={1.5} className="spin" />}
            {notionFetching ? t('取得中') : t('同期先を検索')}
          </button>
          {showPullButton && onNotionPullNotes && (
            <button
              type="button"
              className="btn btn-primary"
              disabled={notionPulling || !settings.notion_target_id}
              onClick={async () => {
                setNotionPulling(true);
                setErrorMessage(null);
                try {
                  await onNotionPullNotes();
                } catch (err) {
                  setErrorMessage(err instanceof Error ? err.message : String(err));
                } finally {
                  setNotionPulling(false);
                }
              }}
            >
              {notionPulling && <Loader2 size={15} strokeWidth={1.5} className="spin" />}
              {notionPulling ? t('同期中...') : t('Notionから今すぐ同期')}
            </button>
          )}
        </div>
      </div>

      {notionFetching && (
        <div className="surface-subtle" style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
          <Loader2 size={16} strokeWidth={1.5} className="spin" />
          <span>{t('Notion から同期先候補を取得中...')}</span>
        </div>
      )}

      {notionTargets.length > 0 && (
        <div className="flat-list">
          {notionTargets.map((target) => {
            const isSelected = settings.notion_target_id === target.id;
            return (
              <button
                key={target.id}
                type="button"
                className="flat-row"
                style={{
                  backgroundColor: isSelected ? 'var(--accent-tint)' : 'transparent',
                }}
                onClick={async () => {
                  await update({
                    notion_target_id: target.id,
                    notion_target_type: target.object_type,
                    notion_target_name: target.title,
                  });
                  flash(t('保存先を「{0}」に設定しました', [target.title]));
                }}
              >
                <span style={{ fontWeight: isSelected ? 600 : 400 }}>
                  {t('{0}（{1}）', [target.title, target.object_type])}
                </span>
                <span className="text-muted mono-num">{isSelected ? t('選択中') : target.id.slice(0, 8)}</span>
              </button>
            );
          })}
        </div>
      )}

      <details style={{ fontSize: '12px' }}>
        <summary style={{ cursor: 'pointer', color: 'var(--text-secondary)', fontWeight: 500 }}>
          {t('プロパティ名のマッピング設定・OAuth 2.0 接続')}
        </summary>
        <div style={{ display: 'flex', flexDirection: 'column', gap: '16px', marginTop: '12px' }}>
          <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(160px, 1fr))', gap: '8px' }}>
            <div>
              <label className="text-muted">{t('タイトルプロパティ')}</label>
              <input
                className="input"
                value={settings.notion_mapping.title_prop}
                onChange={(e) =>
                  void update({ notion_mapping: { ...settings.notion_mapping, title_prop: e.target.value } })
                }
              />
            </div>
            <div>
              <label className="text-muted">{t('要約プロパティ')}</label>
              <input
                className="input"
                value={settings.notion_mapping.summary_prop}
                onChange={(e) =>
                  void update({ notion_mapping: { ...settings.notion_mapping, summary_prop: e.target.value } })
                }
              />
            </div>
            <div>
              <label className="text-muted">{t('日時プロパティ')}</label>
              <input
                className="input"
                value={settings.notion_mapping.date_prop}
                onChange={(e) =>
                  void update({ notion_mapping: { ...settings.notion_mapping, date_prop: e.target.value } })
                }
              />
            </div>
          </div>

          <div style={{ display: 'flex', flexDirection: 'column', gap: '8px', paddingTop: '12px', borderTop: '1px solid var(--border-subtle)' }}>
            <div className="text-muted">{t('OAuth 2.0 で接続する場合')}</div>
            <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(140px, 1fr))', gap: '8px' }}>
              <input className="input" placeholder="Client ID" value={notionClientId} onChange={(e) => setNotionClientId(e.target.value)} />
              <input className="input" type="password" placeholder="Client Secret" value={notionClientSecret} onChange={(e) => setNotionClientSecret(e.target.value)} />
              <input className="input" placeholder="Redirect URI" value={notionRedirectUri} onChange={(e) => setNotionRedirectUri(e.target.value)} />
            </div>
            <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
              <button
                type="button"
                className="btn btn-secondary"
                onClick={async () => {
                  setErrorMessage(null);
                  try {
                    const url = await onNotionOAuthUrl(notionClientId, notionRedirectUri);
                    setNotionAuthUrl(url);
                  } catch (err) {
                    setErrorMessage(err instanceof Error ? err.message : String(err));
                  }
                }}
              >
                {t('認可URLを生成')}
              </button>
              {notionAuthUrl && (
                <a href={notionAuthUrl} target="_blank" rel="noreferrer" className="btn btn-ghost">
                  <ExternalLink size={14} strokeWidth={1.5} />
                  {t('ブラウザで開く')}
                </a>
              )}
              <input className="input" placeholder={t('取得した認可 code')} value={notionCode} onChange={(e) => setNotionCode(e.target.value)} />
              <button
                type="button"
                className="btn btn-primary"
                onClick={async () => {
                  setErrorMessage(null);
                  try {
                    const ws = await onNotionExchangeCode(notionClientId, notionClientSecret, notionCode, notionRedirectUri);
                    flash(t('{0} に接続しました', [ws]));
                  } catch (err) {
                    setErrorMessage(err instanceof Error ? err.message : String(err));
                  }
                }}
              >
                {t('交換')}
              </button>
            </div>
          </div>
        </div>
      </details>
    </section>
  );
};
