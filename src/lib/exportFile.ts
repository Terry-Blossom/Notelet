import { t } from '../i18n';
import { apiSaveExportFile, isTauriRuntime } from './tauri';

export interface ExportSavedOutcome {
  method: 'native' | 'browser';
  fileName: string;
  path?: string;
  displayLocation?: string;
  shared?: boolean;
}

export async function exportBinaryFile(
  fileName: string,
  bytes: Uint8Array,
  mimeType: string
): Promise<ExportSavedOutcome> {
  if (isTauriRuntime()) {
    const res = await apiSaveExportFile(fileName, Array.from(bytes), mimeType);
    return {
      method: 'native',
      fileName,
      path: res.path,
      displayLocation: res.display_location || res.path,
      shared: res.shared,
    };
  }

  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  const blob = new Blob([copy], { type: mimeType });
  const url = URL.createObjectURL(blob);
  try {
    const a = document.createElement('a');
    a.href = url;
    a.download = fileName;
    a.click();
  } finally {
    URL.revokeObjectURL(url);
  }
  return {
    method: 'browser',
    fileName,
  };
}

export async function exportTextFile(
  fileName: string,
  content: string,
  mimeType: string
): Promise<ExportSavedOutcome> {
  const bytes = new TextEncoder().encode(content);
  return exportBinaryFile(fileName, bytes, mimeType);
}

export function formatExportSavedMessage(outcome: ExportSavedOutcome): string {
  if (outcome.method === 'native') {
    const location = outcome.displayLocation || outcome.path || outcome.fileName;
    if (outcome.shared) {
      return t('{0} を保存し、共有シートを開きました（保存先: {1}）', [
        outcome.fileName,
        location,
      ]);
    }
    return t('{0} を保存しました（保存先: {1}）', [outcome.fileName, location]);
  }
  return t('{0} をエクスポートしました', [outcome.fileName]);
}
