import React from 'react';
import { History, RotateCcw, Sparkles } from 'lucide-react';
import { Note, SummaryPreset } from '../../types';
import { StreamingMarkdownArticle } from '../StreamingMarkdownArticle';
import { t } from '../../i18n';

interface NoteSummaryPanelProps {
  note: Note;
  effectiveNote: Note;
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
}) => (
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
          {(note.summary_history?.length ?? 0) > 0 && (
            <button
              type="button"
              className="btn btn-ghost btn-sm"
              onClick={() => setHistoryOpen((open) => !open)}
            >
              <History size={13} strokeWidth={1.75} />
              {t('履歴 ({0})', [note.summary_history?.length ?? 0])}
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

      {historyOpen && (note.summary_history?.length ?? 0) > 0 && (
        <div className="note-summary-history-panel">
          <div className="note-summary-history-header">
            <strong>{t('過去の要約バージョン')}</strong>
            <button type="button" className="btn btn-ghost btn-sm" onClick={() => setHistoryOpen(false)}>
              {t('閉じる')}
            </button>
          </div>
          <div className="note-summary-history-chips">
            {note.summary_history!.map((rev) => (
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
            const rev = note.summary_history!.find((r) => r.id === compareRevisionId);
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
                      ...note,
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
        <StreamingMarkdownArticle
          key={note.id}
          content={isSummarizing ? '' : effectiveNote.summary}
          isGenerating={isSummarizing}
          animateOnChange
          placeholder={t('要約はまだ生成されていません（下のボタンまたは右上から生成できます）')}
        />
      </div>
    </section>

    {note.decisions.length > 0 && (
      <section className="note-card">
        <h2 className="note-card-title">{t('決定事項')}</h2>
        <ul className="note-decisions-list">
          {note.decisions.map((decision, index) => (
            <li key={`d-${index}`}>{decision}</li>
          ))}
        </ul>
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
