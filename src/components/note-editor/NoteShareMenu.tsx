import React from 'react';
import { createPortal } from 'react-dom';
import { ClipboardPaste, Copy, GitMerge, Link2, Send, Upload, X } from 'lucide-react';
import { AppSettings, Note } from '../../types';
import { formatNoteForCopy } from '../../lib/format';
import { apiCreateIssueFromAction, isTauriRuntime } from '../../lib/tauri';
import { t } from '../../i18n';

interface NoteShareMenuProps {
  noteId: string;
  effectiveNote: Note;
  settings: AppSettings;
  shareWrapRef: React.RefObject<HTMLDivElement | null>;
  shareOpen: boolean;
  onToggleShare: () => void;
  onCloseShare: () => void;
  onCopyText: (text: string, label: string) => Promise<void>;
  onPastePrepare: (text: string) => Promise<void>;
  onShareSlack: (noteId: string) => Promise<void>;
  onSendWebhook: (noteId: string) => Promise<void>;
  onNotify: (msg: string) => void;
}

export const NoteShareMenu: React.FC<NoteShareMenuProps> = ({
  noteId,
  effectiveNote,
  settings,
  shareWrapRef,
  shareOpen,
  onToggleShare,
  onCloseShare,
  onCopyText,
  onPastePrepare,
  onShareSlack,
  onSendWebhook,
  onNotify,
}) => {
  const handleCopyMarkdown = async () => {
    try {
      const text = formatNoteForCopy(effectiveNote, settings.copy_format || 'markdown');
      await onCopyText(text, t('ノート'));
      onNotify(t('Markdown形式でコピーしました'));
      onCloseShare();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : String(err));
    }
  };

  const handleCopyFormat = async (fmt: 'markdown' | 'slack' | 'line', label: string) => {
    try {
      const text = formatNoteForCopy(effectiveNote, fmt);
      await onCopyText(text, label);
      onNotify(t('{0}をコピーしました', [label]));
      onCloseShare();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : String(err));
    }
  };

  const shareControl = (
    <div ref={shareWrapRef} className="note-share-wrap">
      <div className="note-share-pill">
        <button
          type="button"
          className="note-share-action"
          aria-expanded={shareOpen}
          aria-label={t('共有')}
          title={t('共有')}
          onClick={onToggleShare}
        >
          <Upload size={15} strokeWidth={1.75} aria-hidden="true" />
        </button>
      </div>

      {shareOpen && (
        <div className="note-popover right" role="dialog" aria-label={t('共有オプション')}>
          <div className="note-popover-header">
            <span className="note-popover-title">{t('共有オプション')}</span>
            <button
              type="button"
              className="btn btn-ghost btn-icon"
              aria-label={t('閉じる')}
              onClick={onCloseShare}
            >
              <X size={16} strokeWidth={1.75} />
            </button>
          </div>
          <button
            type="button"
            className="note-sidebar-item"
            onClick={handleCopyMarkdown}
          >
            <Copy size={15} strokeWidth={1.75} />
            <span>{t('Markdown形式でコピー')}</span>
          </button>
          <button
            type="button"
            className="note-sidebar-item"
            onClick={() => void handleCopyFormat('slack', t('Slack共有フォーマット'))}
          >
            <Copy size={15} strokeWidth={1.75} />
            <span>{t('Slack投稿形式でコピー')}</span>
          </button>
          <button
            type="button"
            className="note-sidebar-item"
            onClick={() => void handleCopyFormat('line', t('LINE・メール用テキスト'))}
          >
            <Copy size={15} strokeWidth={1.75} />
            <span>{t('LINE・メール用でコピー')}</span>
          </button>
          <button
            type="button"
            className="note-sidebar-item"
            onClick={async () => {
              try {
                await onPastePrepare(formatNoteForCopy(effectiveNote, settings.copy_format || 'markdown'));
                onCloseShare();
              } catch (err) {
                onNotify(err instanceof Error ? err.message : String(err));
              }
            }}
          >
            <ClipboardPaste size={15} strokeWidth={1.75} />
            <span>{t('貼り付け準備')}</span>
          </button>
          <button
            type="button"
            className="note-sidebar-item"
            onClick={async () => {
              try {
                await onShareSlack(noteId);
                onNotify(t('Slack に送信しました'));
                onCloseShare();
              } catch (err) {
                onNotify(err instanceof Error ? err.message : String(err));
              }
            }}
          >
            <Send size={15} strokeWidth={1.75} />
            <span>{t('Slack に共有')}</span>
          </button>
          <button
            type="button"
            className="note-sidebar-item"
            onClick={async () => {
              try {
                await onSendWebhook(noteId);
                onNotify(t('Webhook を送信しました'));
                onCloseShare();
              } catch (err) {
                onNotify(err instanceof Error ? err.message : String(err));
              }
            }}
          >
            <Link2 size={15} strokeWidth={1.75} />
            <span>{t('Webhook 送信')}</span>
          </button>
          {isTauriRuntime() && (
            <>
              {(['github', 'linear', 'jira'] as const)
                .filter((p) => {
                  if (p === 'github') return Boolean(settings.github_repo?.trim());
                  if (p === 'linear') return Boolean(settings.linear_team_id?.trim());
                  return Boolean(settings.jira_project_key?.trim());
                })
                .map((provider) => (
                  <button
                    key={provider}
                    type="button"
                    className="note-sidebar-item"
                    onClick={async () => {
                      try {
                        const firstAction = effectiveNote.action_items[0]?.text;
                        const issueTitle = firstAction
                          ? `[${effectiveNote.title || t('会議')}] ${firstAction}`
                          : effectiveNote.title || t('無題のノート');
                        const issueBody = [
                          effectiveNote.summary ? `## ${t('要約')}\n${effectiveNote.summary}` : '',
                          effectiveNote.action_items.length > 0
                            ? `## ${t('アクション項目')}\n${effectiveNote.action_items.map((a) => `- [${a.done ? 'x' : ' '}] ${a.text}`).join('\n')}`
                            : '',
                        ]
                          .filter(Boolean)
                          .join('\n\n');
                        const res = await apiCreateIssueFromAction(provider, issueTitle, issueBody);
                        onNotify(t('{0} Issue {1} を起票しました', [res.provider.toUpperCase(), res.key]));
                        onCloseShare();
                      } catch (e) {
                        onNotify(e instanceof Error ? e.message : String(e));
                      }
                    }}
                  >
                    <GitMerge size={15} strokeWidth={1.75} />
                    <span>
                      {provider === 'github'
                        ? t('GitHub Issue 起票')
                        : provider === 'linear'
                          ? t('Linear Issue 起票')
                          : t('Jira Task 起票')}
                    </span>
                  </button>
                ))}
            </>
          )}
        </div>
      )}
    </div>
  );

  const topbarShareSlot =
    typeof document !== 'undefined' ? document.getElementById('topbar-share-slot') : null;
  return topbarShareSlot ? createPortal(shareControl, topbarShareSlot) : shareControl;
};
