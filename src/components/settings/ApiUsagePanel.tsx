import React, { useEffect, useState } from 'react';
import type { ApiUsageTotals } from '../../types';
import { apiGetApiUsageTotals, isTauriRuntime } from '../../lib/tauri';
import { t } from '../../i18n';

const emptyTotals: ApiUsageTotals = {
  asr_requests: 0,
  llm_requests: 0,
  asr_estimated_usd: 0,
  llm_estimated_usd: 0,
  daily: [],
};

export const ApiUsagePanel: React.FC = () => {
  const [totals, setTotals] = useState<ApiUsageTotals>(emptyTotals);

  useEffect(() => {
    if (!isTauriRuntime()) return;
  let cancelled = false;
    void apiGetApiUsageTotals()
      .then((res) => {
        if (!cancelled) setTotals(res);
      })
      .catch(() => {
        if (!cancelled) setTotals(emptyTotals);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const daily = totals.daily ?? [];
  const maxDaily = Math.max(0.001, ...daily.map((d) => d.asr_usd + d.llm_usd));
  const totalUsd = totals.asr_estimated_usd + totals.llm_estimated_usd;

  return (
    <section className="surface-card api-usage-panel" style={{ display: 'flex', flexDirection: 'column', gap: '12px' }}>
      <div>
        <h3 className="section-title" style={{ margin: 0 }}>
          {t('クラウド API 利用概算')}
        </h3>
        <p className="text-muted" style={{ margin: '4px 0 0', fontSize: '12px' }}>
          {t('記録されたリクエストから概算コストを表示します（ベンダー請求とは一致しません）。')}
        </p>
      </div>
      <div className="api-usage-summary">
        <div>
          <span className="text-muted">{t('累計（推定）')}</span>
          <strong className="mono-num" style={{ display: 'block', fontSize: '22px' }}>
            ${totalUsd.toFixed(2)}
          </strong>
        </div>
        <div>
          <span className="text-muted">{t('ASR')}</span>
          <strong className="mono-num">{totals.asr_requests.toLocaleString()}</strong>
          <span className="text-muted"> · ${totals.asr_estimated_usd.toFixed(2)}</span>
        </div>
        <div>
          <span className="text-muted">{t('LLM')}</span>
          <strong className="mono-num">{totals.llm_requests.toLocaleString()}</strong>
          <span className="text-muted"> · ${totals.llm_estimated_usd.toFixed(2)}</span>
        </div>
      </div>
      {daily.length > 0 && (
        <div className="api-usage-chart" role="img" aria-label={t('直近の利用推移')}>
          {daily.slice(-14).map((d) => {
            const sum = d.asr_usd + d.llm_usd;
            const h = Math.max(4, Math.round((sum / maxDaily) * 72));
            return (
              <div key={d.day} className="api-usage-bar" title={`${d.day}: $${sum.toFixed(3)}`}>
                <div
                  style={{
                    height: `${h}px`,
                    width: '100%',
                    borderRadius: '3px 3px 0 0',
                    backgroundColor: 'var(--accent)',
                  }}
                />
                <span className="mono-num api-usage-bar-label">{d.day.slice(5)}</span>
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
};