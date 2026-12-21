import { t } from '../i18n';
import { Note } from '../types';

/** フォルダ／スペース名の表示用ヘルパー（既定名を現在のロケールへ翻訳する）。 */
export function formatFolderName(name?: string | null): string {
  const trimmed = name?.trim() ?? '';
  return trimmed ? t(trimmed) : t('一般');
}

export function formatMs(ms: number): string {
  const totalSec = Math.max(0, Math.floor(ms / 1000));
  const hrs = Math.floor(totalSec / 3600);
  const mins = Math.floor((totalSec % 3600) / 60);
  const secs = totalSec % 60;
  if (hrs > 0) {
    return `${String(hrs).padStart(2, '0')}:${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}`;
  }
  return `${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}`;
}

export function formatNoteTimer(ms: number): string {
  const totalSec = Math.max(0, Math.floor(ms / 1000));
  const hrs = Math.floor(totalSec / 3600);
  const mins = Math.floor((totalSec % 3600) / 60);
  const secs = totalSec % 60;
  if (hrs > 0) {
    return `${hrs}:${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}`;
  }
  return `${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}`;
}

export function formatMonthDay(iso: string): string {
  if (!iso) return t('11月20日');
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return t('11月20日');
  return t('{0}月{1}日', [d.getMonth() + 1, d.getDate()]);
}

export function formatDateTime(iso: string): string {
  if (!iso) return '';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString('ja-JP', {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
  });
}

export function formatNoteForCopy(
  note: Note,
  format: 'markdown' | 'plain' | 'slack' | 'line'
): string {
  const title = note.title.trim() || t('無題のノート');
  const dateStr = formatDateTime(note.created_at);
  const cleanMemo = note.manual_notes.replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim();

  if (format === 'slack') {
    const lines: string[] = [t('*【{0}】* ({1})', [title, dateStr])];
    if (note.participants.length > 0) {
      lines.push(`${t('参加者')}: ${note.participants.join(', ')}`);
    }
    if (note.summary.trim()) {
      lines.push(
        '',
        t('*■ {0}*', [t('要約')]),
        note.summary.trim().replace(/^#{1,3}\s+/gm, '• ')
      );
    }
    if (note.decisions.length > 0) {
      lines.push('', t('*■ {0}*', [t('決定事項')]), ...note.decisions.map((d) => `• ${d}`));
    }
    if (note.action_items.length > 0) {
      lines.push(
        '',
        t('*■ {0}*', [t('ネクストアクション')]),
        ...note.action_items.map(
          (a) => `[${a.done ? 'x' : ' '}] ${a.text}${a.assignee ? ` (@${a.assignee})` : ''}`
        )
      );
    }
    if (cleanMemo) {
      lines.push('', t('*■ {0}*', [t('メモ')]), cleanMemo);
    }
    return lines.join('\n');
  }

  if (format === 'plain' || format === 'line') {
    const lines: string[] = [t('■ {0}', [title]), `${t('日時')}: ${dateStr}`];
    if (note.participants.length > 0) {
      lines.push(`${t('参加者')}: ${note.participants.join('、')}`);
    }
    if (note.summary.trim()) {
      lines.push(
        '',
        t('【{0}】', [t('要約')]),
        note.summary.trim().replace(/^#{1,3}\s+/gm, '■ ').replace(/\*\*/g, '')
      );
    }
    if (note.decisions.length > 0) {
      lines.push('', t('【{0}】', [t('決定事項')]), ...note.decisions.map((d) => `・${d}`));
    }
    if (note.action_items.length > 0) {
      lines.push(
        '',
        t('【{0}】', [t('アクション項目')]),
        ...note.action_items.map(
          (a) =>
            `[${a.done ? t('済') : t('未')}] ${a.text}${a.assignee ? `（${a.assignee}）` : ''}`
        )
      );
    }
    if (cleanMemo) {
      lines.push('', t('【{0}】', [t('メモ')]), cleanMemo);
    }
    if (format === 'plain' && note.segments.length > 0) {
      lines.push(
        '',
        t('【{0}】', [t('文字起こし')]),
        ...note.segments.map(
          (s) => `[${formatMs(s.start_ms)}] ${s.speaker || t('発言')}: ${s.text}`
        )
      );
    }
    return lines.join('\n');
  }

  const md: string[] = [`# ${title}`, `- ${t('日時')}: ${dateStr}`];
  if (note.participants.length > 0) {
    md.push(`- ${t('参加者')}: ${note.participants.join(', ')}`);
  }
  if (note.summary.trim()) {
    md.push('', `## ${t('要約')}`, note.summary.trim());
  }
  if (note.decisions.length > 0) {
    md.push('', `## ${t('決定事項')}`, ...note.decisions.map((d) => `- ${d}`));
  }
  if (note.action_items.length > 0) {
    md.push(
      '',
      `## ${t('アクション項目')}`,
      ...note.action_items.map(
        (a) =>
          `- [${a.done ? 'x' : ' '}] ${a.text}${a.assignee ? t('（担当: {0}）', [a.assignee]) : ''}`
      )
    );
  }
  if (cleanMemo) {
    md.push('', `## ${t('手入力メモ')}`, cleanMemo);
  }
  if (note.segments.length > 0) {
    md.push(
      '',
      `## ${t('文字起こし')}`,
      ...note.segments.map(
        (s) => `- \`${formatMs(s.start_ms)}\` **${s.speaker || t('発言')}**: ${s.text}`
      )
    );
  }
  return md.join('\n');
}

export function createEmptyNote(folderId = 'personal'): Note {
  const now = new Date();
  const label = now.toLocaleString('ja-JP', {
    month: 'numeric',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  });
  return {
    id: crypto.randomUUID(),
    title: t('録音ノート {0}', [label]),
    created_at: now.toISOString(),
    updated_at: now.toISOString(),
    duration_sec: 0,
    folder_id: folderId,
    tags: [],
    participants: [],
    manual_notes: '',
    segments: [],
    summary: '',
    decisions: [],
    action_items: [],
    follow_up_draft: '',
    asr_model_id: '',
    asr_provider_label: t('未文字起こし'),
    language: 'ja',
    diarization_supported: false,
    sync: {
      status: 'local',
      last_synced_at: null,
      error: null,
      retry_count: 0,
      next_retry_at: null,
    },
    storage_mode: 'local',
    audio_path: null,
    audio_encrypted: false,
  };
}

export interface NoteSearchMatch {
  source: string;
  before: string;
  match: string;
  after: string;
}

function stripHtmlForSearch(raw: string): string {
  return raw.replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim();
}

/**
 * ノート一覧のプレビュー用に Markdown 記号や HTML タグを軽量に除去し、
 * 読みやすいプレーンテキストへ整形する。
 */
export function stripMarkdownForPreview(raw: string): string {
  if (!raw) return '';
  return raw
    .replace(/```[\s\S]*?```/g, (block) => block.replace(/```[^\n]*\n?|```/g, ' '))
    .replace(/<[^>]*>/g, ' ')
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/^\s*#{1,6}\s+/gm, '')
    .replace(/^\s*>\s?/gm, '')
    .replace(/^\s*[-*+]\s+\[[ xX]\]\s+/gm, '')
    .replace(/^\s*[-*+]\s+/gm, '')
    .replace(/^\s*\d+\.\s+/gm, '')
    .replace(/^\s*([-*_])\1{2,}\s*$/gm, ' ')
    .replace(/(\*\*|__|~~)/g, '')
    .replace(/`([^`]*)`/g, '$1')
    .replace(/(^|\s)[*_]([^*_]+)[*_](?=\s|$)/g, '$1$2')
    .replace(/\s+/g, ' ')
    .trim();
}

export function getNotePreviewText(note: Note): string {
  const candidates = [note.summary, note.segments[0]?.text ?? '', note.manual_notes];
  for (const raw of candidates) {
    const cleaned = stripMarkdownForPreview(raw);
    if (cleaned) return cleaned;
  }
  return '';
}

export type NoteDateGroupKey = 'today' | 'yesterday' | 'this_week' | 'earlier';

export function getNoteDateGroup(note: Note, now: Date = new Date()): NoteDateGroupKey {
  const created = new Date(note.created_at);
  if (Number.isNaN(created.getTime())) return 'earlier';

  const startOfToday = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const startOfCreated = new Date(
    created.getFullYear(),
    created.getMonth(),
    created.getDate()
  ).getTime();
  const diffDays = Math.floor((startOfToday - startOfCreated) / 86_400_000);

  if (diffDays <= 0) return 'today';
  if (diffDays === 1) return 'yesterday';
  if (diffDays < 7) return 'this_week';
  return 'earlier';
}

function buildSnippetAround(text: string, qLower: string): { before: string; match: string; after: string } | null {
  const clean = stripHtmlForSearch(text);
  if (!clean) return null;
  const idx = clean.toLowerCase().indexOf(qLower);
  if (idx === -1) return null;
  const start = Math.max(0, idx - 32);
  const end = Math.min(clean.length, idx + qLower.length + 48);
  const prefix = start > 0 ? '…' : '';
  const suffix = end < clean.length ? '…' : '';
  return {
    before: prefix + clean.slice(start, idx),
    match: clean.slice(idx, idx + qLower.length),
    after: clean.slice(idx + qLower.length, end) + suffix,
  };
}

export function findNoteSearchMatches(note: Note, query: string): NoteSearchMatch[] {
  const q = query.trim().toLowerCase();
  if (!q) return [];
  const results: NoteSearchMatch[] = [];

  const titleHit = buildSnippetAround(note.title || t('無題のノート'), q);
  if (titleHit) {
    results.push({ source: t('タイトル'), ...titleHit });
  }
  const summaryHit = buildSnippetAround(note.summary, q);
  if (summaryHit) {
    results.push({ source: t('要約'), ...summaryHit });
  }
  const memoHit = buildSnippetAround(note.manual_notes, q);
  if (memoHit) {
    results.push({ source: t('メモ'), ...memoHit });
  }
  for (const seg of note.segments) {
    if (results.length >= 3) break;
    const segHit = buildSnippetAround(seg.text, q);
    if (segHit) {
      results.push({
        source: t('文字起こし {0}', [formatMs(seg.start_ms)]),
        ...segHit,
      });
    }
  }
  return results;
}

export function sanitizeUserErrorText(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err ?? '');
  return raw
    .replace(/Bearer\s+[A-Za-z0-9._\-+/=]+/gi, 'Bearer [REDACTED]')
    .replace(/([?&](?:api_)?key=)[^&\s"'`]+/gi, '$1[REDACTED]')
    .replace(/\b(?:sk-|AIza)[A-Za-z0-9_\-]{10,}\b/g, '[REDACTED]')
    .trim();
}
