import { Note, TranscriptSegment } from '../types';
import { formatNoteTimer } from './format';
import { t } from '../i18n';

export type TranscriptExportFormat = 'srt' | 'vtt' | 'txt' | 'md';

export function formatSrtTime(ms: number, sep: ',' | '.' = ','): string {
  const totalMs = Math.max(0, Math.floor(ms));
  const h = Math.floor(totalMs / 3600000);
  const m = Math.floor((totalMs % 3600000) / 60000);
  const s = Math.floor((totalMs % 60000) / 1000);
  const rem = totalMs % 1000;
  return `${String(h).padStart(2, '0')}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}${sep}${String(rem).padStart(3, '0')}`;
}

export function buildTranscriptExportContent(
  note: Note,
  segments: TranscriptSegment[],
  format: TranscriptExportFormat
): string {
  if (format === 'srt') {
    return segments
      .map(
        (s, idx) =>
          `${idx + 1}\n${formatSrtTime(s.start_ms, ',')} --> ${formatSrtTime(Math.max(s.end_ms, s.start_ms + 1000), ',')}\n${s.text.trim()}\n`
      )
      .join('\n');
  }
  if (format === 'vtt') {
    return (
      'WEBVTT\n\n' +
      segments
        .map(
          (s) =>
            `${formatSrtTime(s.start_ms, '.')} --> ${formatSrtTime(Math.max(s.end_ms, s.start_ms + 1000), '.')}\n${s.text.trim()}\n`
        )
        .join('\n')
    );
  }
  if (format === 'md') {
    return `# ${note.title.trim() || t('無題のノート')}\n\n${note.summary ? `## ${t('要約')}\n\n${note.summary}\n\n` : ''}## ${t('文字起こし')}\n\n${segments
      .map((s) => `- **[${formatNoteTimer(s.start_ms)}]** ${s.text.trim()}`)
      .join('\n')}\n`;
  }
  return segments.map((s) => `[${formatNoteTimer(s.start_ms)}] ${s.text.trim()}`).join('\n');
}
