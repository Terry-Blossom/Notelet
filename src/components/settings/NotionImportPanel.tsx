import React, { useState } from 'react';
import { Check, Download, Loader2, Search } from 'lucide-react';
import { NotionImportResult, NotionTarget } from '../../types';
import { apiNotionImportRun, apiNotionImportSearch, isTauriRuntime } from '../../lib/tauri';
import { sanitizeUserErrorText } from '../../lib/format';
import { t } from '../../i18n';

export interface NotionImportPanelProps {
  onAfterImport?: () => Promise<void> | void;
  onNotice?: (message: string) => void;
}

export const NotionImportPanel: React.FC<NotionImportPanelProps> = ({
  onAfterImport,
  onNotice,
}) => {
  const [token, setToken] = useState('');
  const [query, setQuery] = useState('');
  const [targets, setTargets] = useState<NotionTarget[]>([]);
  const [searched, setSearched] = useState(false);
  const [selectedTarget, setSelectedTarget] = useState<NotionTarget | null>(null);
  const [searching, setSearching] = useState(false);
  const [importing, setImporting] = useState(false);
  const [result, setResult] = useState<NotionImportResult | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  const handleSearch = async () => {
    setSearching(true);
    setErrorMessage(null);
    setResult(null);
    try {
      const res = isTauriRuntime() ? await apiNotionImportSearch(token.trim(), query.trim()) : [];
      setTargets(Array.isArray(res) ? res : []);
      setSearched(true);
      setSelectedTarget((prev) =>
        prev && res.some((item) => item.id === prev.id) ? prev : null
      );
    } catch (err) {
      setErrorMessage(sanitizeUserErrorText(err));
    } finally {
      setSearching(false);
    }
  };

  const handleImport = async () => {
    if (!selectedTarget) return;
    setImporting(true);
    setErrorMessage(null);
    setResult(null);
    try {
      const res = isTauriRuntime()
        ? await apiNotionImportRun(token.trim(), selectedTarget.id, selectedTarget.kind)
        : { imported: 0, updated: 0, skipped: 0, failed: 0, errors: [] };
      setResult(res);
      await onAfterImport?.();
      onNotice?.(
        t('Notion から {0} 件のノートを取り込みました', [res.imported])
      );
    } catch (err) {
      setErrorMessage(sanitizeUserErrorText(err));
    } finally {
      setImporting(false);
    }
  };

  return (
    <section className="surface-card" style={{ display: 'flex', flexDirection: 'column', gap: '16px' }}>
      <div>
        <h3 className="section-title" style={{ margin: 0 }}>{t('Notion から取り込む')}</h3>
        <p className="text-muted" style={{ margin: '4px 0 0', fontSize: '12.5px' }}>
          {t('既存の Notion データベースまたはページからノートを取り込みます。読み取り専用のため、Notion には書き込みません。')}
        </p>
      </div>

      <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
        <label htmlFor="notion-import-token" className="text-muted" style={{ fontSize: '12.5px' }}>
          {t('Notion トークン')}
        </label>
        <input
          id="notion-import-token"
          type="password"
          className="input"
          autoComplete="off"
          placeholder={t('内部インテグレーショントークン（空欄なら保存済みトークンを使用）')}
          value={token}
          onChange={(e) => setToken(e.target.value)}
        />
      </div>

      <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
        <div style={{ position: 'relative', flex: '1 1 200px', minWidth: 0 }}>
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
            aria-hidden="true"
          />
          <input
            type="text"
            className="input"
            aria-label={t('Notion 検索キーワード')}
            style={{ paddingLeft: '36px' }}
            placeholder={t('データベース名またはページ名で検索（空欄で一覧取得）')}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault();
                void handleSearch();
              }
            }}
          />
        </div>
        <button
          type="button"
          className="btn btn-secondary"
          disabled={searching || importing}
          onClick={() => void handleSearch()}
        >
          {searching ? <Loader2 size={14} strokeWidth={1.75} className="spin" /> : <Search size={14} strokeWidth={1.75} />}
          {searching ? t('検索中...') : t('検索')}
        </button>
      </div>

      {searched && targets.length === 0 && !searching && (
        <div className="surface-subtle text-muted" style={{ fontSize: '12.5px' }}>
          {t('取り込み対象のデータベースまたはページが見つかりませんでした。')}
        </div>
      )}

      {targets.length > 0 && (
        <div className="flat-list" role="listbox" aria-label={t('取り込み対象一覧')}>
          {targets.map((target) => {
            const isSelected = selectedTarget?.id === target.id;
            const kindLabel = target.kind === 'database' ? t('データベース') : t('ページ');
            return (
              <button
                key={target.id}
                type="button"
                role="option"
                aria-selected={isSelected}
                className="flat-row"
                style={{
                  backgroundColor: isSelected ? 'var(--accent-tint)' : 'transparent',
                }}
                onClick={() => setSelectedTarget(target)}
              >
                <span style={{ fontWeight: isSelected ? 600 : 400 }}>
                  {t('{0}（{1}）', [target.title, kindLabel])}
                </span>
                <span className="text-muted mono-num">
                  {isSelected ? t('選択中') : target.id.slice(0, 8)}
                </span>
              </button>
            );
          })}
        </div>
      )}

      <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
        <button
          type="button"
          className="btn btn-primary"
          disabled={!selectedTarget || importing || searching}
          onClick={() => void handleImport()}
        >
          {importing ? <Loader2 size={14} strokeWidth={1.75} className="spin" /> : <Download size={14} strokeWidth={1.75} />}
          {importing ? t('取り込み中...') : t('取り込みを実行')}
        </button>
      </div>

      {result && (
        <div
          role="status"
          className="surface-subtle"
          style={{ display: 'flex', flexDirection: 'column', gap: '8px', fontSize: '12.5px' }}
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: '6px', fontWeight: 600 }}>
            <Check size={14} strokeWidth={2} color="var(--success)" />
            <span>
              {t('取り込み完了: 新規 {0} 件 / 更新 {1} 件 / スキップ {2} 件 / 失敗 {3} 件', [
                result.imported,
                result.updated,
                result.skipped,
                result.failed,
              ])}
            </span>
          </div>
          {result.errors.length > 0 && (
            <ul style={{ margin: 0, paddingLeft: '18px', color: 'var(--danger)' }}>
              {result.errors.map((err, idx) => (
                <li key={idx}>{sanitizeUserErrorText(err)}</li>
              ))}
            </ul>
          )}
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
    </section>
  );
};
