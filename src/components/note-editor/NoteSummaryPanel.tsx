import React from 'react';
import { History, RotateCcw, Sparkles } from 'lucide-react';
import { Note, SummaryPreset } from '../../types';
import { StreamingMarkdownArticle } from '../StreamingMarkdownArticle';
import { t } from '../../i18n';

export type CloudContentStatus = 'ready' | 'loading' | 'error' | 'unavailable';

interface NoteSummaryPanelProps {
  note: Note;
  effectiveNote: Note;
  cloudContentStatus?: CloudContentStatus;
  cloudContentError?: string | null;
  summaryPresets: SummaryPreset[];
  selectedTemplateId: string;
  setSelectedTemplateId: (templateId: string) => void;
  suggestedPresetId: string | null;
  historyOpen: boolean;
  setHistoryOpen: React.Dispatch<React.SetStateAction<boolean>>;
  compareRevisionId: string | null;
  setCompareRevisionId: React.Dispatch<React.SetStateAction<string | null>>;
  isSummarizing: boolean;
  onRunSummarize: () => void;
  llmConfigured: boolean;
  onUpdateNote: (note: Note) => void;
  onRestoreSummary?: (summary: string) => void;
  onNotify: (message: string) => void;
  aiError: string | null;
  onGoSettings: () => void;
}

export const NoteSummaryPanel: React.FC<NoteSummaryPanelProps> = ({
  note,
  effectiveNote,
  cloudContentStatus = 'ready',
  cloudContentError = null,
  summaryPresets,
  selectedTemplateId,
  setSelectedTemplateId,
  suggestedPresetId,
  historyOpen,
  setHistoryOpen,
  compareRevisionId,
  setCompareRevisionId,
  isSummarizing,
  onRunSummarize,
  llmConfigured,
  onUpdateNote,
  onRestoreSummary,
  onNotify,
  aiError,
  onGoSettings,
}) => {
  const isCloudOnlyUnhydrated = cloudContentStatus !== 'ready';
  const summaryHistory = effectiveNote.summary_history ?? [];
  const decisions = effectiveNote.decisions ?? [];
  const actionItems = effectiveNote.action_items ?? [];
  const followUpDraft = effectiveNote.follow_up_draft ?? '';

  return (
    <div className="note-notes-tab">
      <section className="note-card">
        <div className="note-summary-header">
          <h2 className="note-card-title">{t('要約')}</h2>
          <div className="note-summary-controls">
            {suggestedPresetId && suggestedPresetId !== selectedTemplateId && (
              <button
                type="button"
                className="chip-filter btn-sm accent-outline"
                onClick={() => setSelectedTemplateId(suggestedPresetId)}
              >
                {t('推奨: {0} を適用', [
                  summaryPresets.find((p) => p.id === suggestedPresetId)?.name ?? '',
                ])}
              </button>
            )}
            <select
              aria-label={t('要約テンプレート')}
              className="input select-sm note-summary-select"
              value={selectedTemplateId}
              onChange={(e) => setSelectedTemplateId(e.target.value)}
            >
              {summaryPresets.map((preset) => (
                <option key={preset.id} value={preset.id}>
                  {t(preset.name)}
                </option>
              ))}
            </select>
            {!isCloudOnlyUnhydrated && summaryHistory.length > 0 && (
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                onClick={() => setHistoryOpen((open) => !open)}
              >
                <History size={13} strokeWidth={1.75} />
                {t('履歴 ({0})', [summaryHistory.length])}
              </button>
            )}
            {llmConfigured && (
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                disabled={isSummarizing}
                onClick={onRunSummarize}
              >
                <Sparkles size={13} strokeWidth={1.75} />
                {isSummarizing ? t('生成中') : t('要約を生成')}
              </button>
            )}
          </div>
        </div>

        {!isCloudOnlyUnhydrated && historyOpen && summaryHistory.length > 0 && (
          <div className="note-summary-history-panel">
            <div className="note-summary-history-header">
              <strong>{t('過去の要約バージョン')}</strong>
              <button type="button" className="btn btn-ghost btn-sm" onClick={() => setHistoryOpen(false)}>
                {t('閉じる')}
              </button>
            </div>
            <div className="note-summary-history-chips">
              {summaryHistory.map((rev) => (
                <button
                  key={rev.id}
                  type="button"
                  className={`chip-filter btn-sm ${compareRevisionId === rev.id ? 'active' : ''}`}
                  onClick={() => setCompareRevisionId(rev.id === compareRevisionId ? null : rev.id)}
                >
                  {rev.created_at.slice(0, 16).replace('T', ' ')} ({rev.model_label || t('要約')})
                </button>
              ))}
            </div>
            {compareRevisionId && (() => {
              const rev = summaryHistory.find((r) => r.id === compareRevisionId);
              if (!rev) return null;
              return (
                <div className="note-summary-history-diff">
                  <div className="note-summary-history-preview">
                    {rev.summary}
                  </div>
                  <button
                    type="button"
                    className="btn btn-secondary btn-sm align-self-start"
                    onClick={() => {
                      if (onRestoreSummary) {
                        onRestoreSummary(rev.summary);
                        return;
                      }
                      onUpdateNote({
                        ...effectiveNote,
                        summary: rev.summary,
                        updated_at: new Date().toISOString(),
                      });
                      setHistoryOpen(false);
                      onNotify(t('過去の要約を復元しました'));
                    }}
                  >
                    <RotateCcw size={12} />
                    {t('このバージョンを復元')}
                  </button>
                </div>
              );
            })()}
          </div>
        )}

        <div aria-label={t('要約内容')} className="note-summary-body">
          {isCloudOnlyUnhydrated ? (
            <p
              role={cloudContentStatus === 'error' ? 'alert' : 'status'}
              className={
                cloudContentStatus === 'error'
                  ? 'note-summary-error note-summary-status'
                  : 'text-muted note-summary-status'
              }
            >
              {cloudContentStatus === 'loading'
                ? t('クラウドから要約・履歴を読み込み中...')
                : cloudContentStatus === 'error'
                  ? cloudContentError
                    ? t('読み込み失敗: {0}', [cloudContentError])
                    : t('クラウド上の本文を読み込めませんでした。')
                  : t('クラウド上の本文を読み込めていないため、要約・履歴は表示できません。')}
            </p>
          ) : (
            <StreamingMarkdownArticle
              key={note.id}
              content={isSummarizing ? '' : effectiveNote.summary}
              isGenerating={isSummarizing}
              animateOnChange
              placeholder={t('要約はまだ生成されていません（下のボタンまたは右上から生成できます）')}
            />
          )}
        </div>
      </section>

      {!isCloudOnlyUnhydrated && decisions.length > 0 && (
        <section className="note-card">
          <h2 className="note-card-title">{t('決定事項')}</h2>
          <ul className="note-decisions-list">
            {decisions.map((decision, index) => (
              <li key={`d-${index}`}>{decision}</li>
            ))}
          </ul>
        </section>
      )}

      {!isCloudOnlyUnhydrated && actionItems.length > 0 && (
        <section className="note-card">
          <h2 className="note-card-title">{t('アクション項目')}</h2>
          <ul className="note-decisions-list">
            {actionItems.map((item, index) => (
              <li key={item.id || `a-${index}`}>
                <span>{item.done ? `[${t('済')}] ` : `[${t('未')}] `}</span>
                <span>{item.text}</span>
                {item.assignee && <span>{t('（担当: {0}）', [item.assignee])}</span>}
              </li>
            ))}
          </ul>
        </section>
      )}

      {!isCloudOnlyUnhydrated && followUpDraft.trim().length > 0 && (
        <section className="note-card">
          <h2 className="note-card-title">{t('フォローアップ下書き')}</h2>
          <p className="note-summary-followup">{followUpDraft}</p>
        </section>
      )}

      {!llmConfigured && (
        <section className="note-card">
          <div className="note-summary-unconfigured-title">{t('LLMが未設定です')}</div>
          <p className="note-summary-unconfigured-desc">
            {t('AI要約や質問応答を使うには設定画面でプロバイダを設定してください。')}
          </p>
          <button
            type="button"
            className="note-inline-link align-self-start"
            onClick={onGoSettings}
          >
            {t('AI設定を開く')}
          </button>
        </section>
      )}

      {aiError && <div role="alert" className="note-summary-error">{aiError}</div>}
    </div>
  );
};
