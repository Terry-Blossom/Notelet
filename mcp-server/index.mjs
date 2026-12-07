#!/usr/bin/env node
/**
 * Notelet Read-Only MCP Server (stdio JSON-RPC 2.0)
 * Zero external dependencies — runs on Node.js 18+.
 *
 * Usage:
 *   node mcp-server/index.mjs [--data-dir <dir>] [--scope <scope>]
 */

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';

/** @type {typeof import('node:sqlite').DatabaseSync | null} */
let DatabaseSync = null;
try {
  ({ DatabaseSync } = await import('node:sqlite'));
} catch {
  DatabaseSync = null;
}

function readAppVersion() {
  try {
    const pkgPath = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', 'package.json');
    const pkg = JSON.parse(fs.readFileSync(pkgPath, 'utf8'));
    if (pkg && typeof pkg.version === 'string' && pkg.version.trim()) {
      return pkg.version.trim();
    }
  } catch {
    // fallback below
  }
  return '0.34.0';
}

const APP_VERSION = readAppVersion();

function stripHtmlToPlainText(raw) {
  if (typeof raw !== 'string' || !raw) return '';
  if (!/<[a-z][\s\S]*>/i.test(raw)) return raw;
  return raw
    .replace(/<\s*br\s*\/?>/gi, '\n')
    .replace(/<\/\s*(p|div|li|h[1-6]|blockquote|tr)\s*>/gi, '\n')
    .replace(/<\s*li\b[^>]*>/gi, '- ')
    .replace(/<[^>]+>/g, '')
    .replace(/&nbsp;/gi, ' ')
    .replace(/&amp;/gi, '&')
    .replace(/&lt;/gi, '<')
    .replace(/&gt;/gi, '>')
    .replace(/&quot;/gi, '"')
    .replace(/&#39;/gi, "'")
    .replace(/\n{3,}/g, '\n\n')
    .trim();
}

function firstExisting(candidates) {
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }
  return candidates[0];
}

function parseArgs(argv) {
  let dataDir = process.env.NOTELET_DATA_DIR || '';
  let scope = process.env.NOTELET_MCP_SCOPE || 'workspace';
  for (let i = 2; i < argv.length; i += 1) {
    if (argv[i] === '--data-dir' && argv[i + 1]) {
      dataDir = argv[i + 1];
      i += 1;
    } else if (argv[i] === '--scope' && argv[i + 1]) {
      scope = argv[i + 1];
      i += 1;
    }
  }
  return { dataDir, scope };
}

function resolveDataDir(dataDir) {
  if (dataDir) return dataDir;
  const home = os.homedir();
  const platform = process.platform;
  if (platform === 'darwin') {
    return path.join(home, 'Library', 'Application Support', 'Notelet');
  }
  if (platform === 'win32') {
    const appData = process.env.LOCALAPPDATA || process.env.APPDATA || path.join(home, 'AppData', 'Local');
    return path.join(appData, 'Notelet');
  }
  const xdgData = process.env.XDG_DATA_HOME || path.join(home, '.local', 'share');
  return path.join(xdgData, 'Notelet');
}

function resolveSqliteDbPath(dataDir) {
  const explicitPath = process.env.NOTELET_DB_PATH;
  if (explicitPath) {
    return explicitPath;
  }
  const base = resolveDataDir(dataDir);
  return path.join(base, 'notelet.db');
}

function resolveDataFilePath(dataDir) {
  const explicitPath = process.env.NOTELET_DATA_PATH;
  if (explicitPath) {
    return explicitPath;
  }
  const base = resolveDataDir(dataDir);
  return firstExisting([
    path.join(base, 'notelet_data.json'),
  ]);
}

let snapshotCache = { key: null, snapshot: null };

function loadSnapshotFromSqlite(dbPath, scope) {
  if (!DatabaseSync) {
    throw new Error('node:sqlite unavailable');
  }
  let stat;
  try {
    stat = fs.statSync(dbPath);
  } catch {
    return null;
  }
  let walKey = '0:0';
  try {
    const walStat = fs.statSync(`${dbPath}-wal`);
    walKey = `${walStat.mtimeMs}:${walStat.size}`;
  } catch {
    // WAL file may not exist when checkpointed
  }
  const cacheKey = `sqlite:${dbPath}:${stat.mtimeMs}:${stat.size}:${walKey}:${scope}`;
  if (snapshotCache.key === cacheKey) {
    return snapshotCache.snapshot;
  }
  const db = new DatabaseSync(dbPath, { readOnly: true });
  try {
    let notes = [];
  const noteRows = db.prepare('SELECT json FROM notes ORDER BY updated_at DESC, id ASC').all();
    notes = noteRows
      .map((row) => {
        try {
          return JSON.parse(row.json);
        } catch {
          return null;
        }
      })
      .filter(Boolean);
    let folders = [];
    try {
      const folderRow = db.prepare("SELECT value FROM kv WHERE key = 'folders' LIMIT 1").get();
      if (folderRow?.value) {
        folders = JSON.parse(folderRow.value);
      }
    } catch {
      folders = [];
    }
    let dictionary = [];
    try {
      const dictRow = db.prepare("SELECT value FROM kv WHERE key = 'dictionary' LIMIT 1").get();
      if (dictRow?.value) {
        dictionary = JSON.parse(dictRow.value);
      }
    } catch {
      dictionary = [];
    }

    if (scope.startsWith('personal_30d')) {
      const cutoff = Date.now() - 30 * 24 * 60 * 60 * 1000;
      const sharedFolderIds = new Set(
        (Array.isArray(folders) ? folders : [])
          .filter((f) => f && f.is_shared === true)
          .map((f) => f.id)
      );
      notes = notes.filter((n) => {
        const ts = Date.parse(n.created_at || '');
        if (Number.isNaN(ts) || ts < cutoff) return false;
        if (n.folder_id && sharedFolderIds.has(n.folder_id)) return false;
        return true;
      });
    }

    const snapshot = {
      notes,
      folders: Array.isArray(folders) ? folders : [],
      dictionary: Array.isArray(dictionary) ? dictionary : [],
    };
    snapshotCache = { key: cacheKey, snapshot };
    return snapshot;
  } finally {
    db.close();
  }
}

function loadSnapshot(dataFilePath, sqliteDbPath, scope) {
  if (sqliteDbPath && fs.existsSync(sqliteDbPath) && DatabaseSync) {
    const fromDb = loadSnapshotFromSqlite(sqliteDbPath, scope);
    if (fromDb) return fromDb;
  }

  let stat;
  try {
    stat = fs.statSync(dataFilePath);
  } catch {
    return { notes: [], folders: [], dictionary: [] };
  }
  const cacheKey = `json:${dataFilePath}:${stat.mtimeMs}:${stat.size}:${scope}`;
  if (snapshotCache.key === cacheKey) {
    return snapshotCache.snapshot;
  }
  const raw = fs.readFileSync(dataFilePath, 'utf8');
  const snap = JSON.parse(raw);
  let notes = Array.isArray(snap.notes) ? snap.notes : [];

  if (scope.startsWith('personal_30d')) {
    const cutoff = Date.now() - 30 * 24 * 60 * 60 * 1000;
    const folders = Array.isArray(snap.folders) ? snap.folders : [];
    const sharedFolderIds = new Set(
      folders.filter((f) => f && f.is_shared === true).map((f) => f.id)
    );
    // 日時が欠損・不正なノートは公開しない（フェイルクローズ）。共有フォルダも除外する。
    notes = notes.filter((n) => {
      const ts = Date.parse(n.created_at || '');
      if (Number.isNaN(ts) || ts < cutoff) return false;
      if (n.folder_id && sharedFolderIds.has(n.folder_id)) return false;
      return true;
    });
  }

  const snapshot = {
    notes,
    folders: Array.isArray(snap.folders) ? snap.folders : [],
    dictionary: Array.isArray(snap.dictionary) ? snap.dictionary : [],
  };
  snapshotCache = { key: cacheKey, snapshot };
  return snapshot;
}

function formatNoteFull(note) {
  const parts = [
    `# ${note.title || '無題のノート'}`,
    `- ID: ${note.id}`,
    `- 作成日時: ${note.created_at}`,
    `- 参加者: ${(note.participants || []).join(', ') || 'なし'}`,
    `- タグ: ${(note.tags || []).join(', ') || 'なし'}`,
  ];
  if (note.summary) {
    parts.push('', '## 要約', note.summary);
  }
  if (Array.isArray(note.decisions) && note.decisions.length > 0) {
    parts.push('', '## 決定事項', ...note.decisions.map((d) => `- ${d}`));
  }
  if (Array.isArray(note.action_items) && note.action_items.length > 0) {
    parts.push(
      '',
      '## アクション項目',
      ...note.action_items.map((a) => `- [${a.done ? 'x' : ' '}] ${a.text}${a.assignee ? ` (@${a.assignee})` : ''}`)
    );
  }
  const manualNotes = stripHtmlToPlainText(note.manual_notes);
  if (manualNotes) {
    parts.push('', '## 手入力メモ', manualNotes);
  }
  if (Array.isArray(note.segments) && note.segments.length > 0) {
    parts.push(
      '',
      '## 文字起こし',
      ...note.segments.map((s) => `[${s.speaker || '話者'}] ${s.text}`)
    );
  }
  return parts.join('\n');
}

const { dataDir, scope } = parseArgs(process.argv);
const dataFilePath = resolveDataFilePath(dataDir);
const sqliteDbPath = resolveSqliteDbPath(dataDir);

const TOOLS = [
  {
    name: 'list_recent_notes',
    description: 'Notelet の最新ノート一覧を取得します。',
    inputSchema: {
      type: 'object',
      properties: {
        limit: { type: 'number', description: '取得件数（既定 20）' },
        folder_id: { type: 'string', description: 'フォルダIDで絞り込む場合に指定' },
      },
    },
  },
  {
    name: 'search_notes',
    description: 'タイトル・要約・メモ・タグ・決定事項・アクション項目・文字起こしからキーワードでノートを検索します。',
    inputSchema: {
      type: 'object',
      properties: {
        query: { type: 'string', description: '検索キーワード' },
        limit: { type: 'number', description: '最大返却件数（既定 10）' },
      },
      required: ['query'],
    },
  },
  {
    name: 'get_note',
    description: '指定した ID のノートの詳細（要約・決定事項・アクション項目・文字起こし）を取得します。',
    inputSchema: {
      type: 'object',
      properties: {
        note_id: { type: 'string', description: 'ノート ID' },
      },
      required: ['note_id'],
    },
  },
  {
    name: 'list_folders',
    description: 'ノートフォルダ一覧を取得します。',
    inputSchema: { type: 'object', properties: {} },
  },
];

function clampLimit(value, fallback) {
  const n = Number(value);
  if (!Number.isFinite(n) || n <= 0) return fallback;
  // 過大なレスポンスを防ぐため 1〜100 件に制限する。
  return Math.min(100, Math.max(1, Math.floor(n)));
}

function handleRequest(req) {
  const { id, method, params } = req;

  if (method === 'initialize') {
    return {
      jsonrpc: '2.0',
      id,
      result: {
        protocolVersion: '2024-11-05',
        capabilities: {
          tools: {},
          resources: {},
        },
        serverInfo: {
          name: 'notelet-mcp',
          version: APP_VERSION,
        },
      },
    };
  }

  if (method === 'ping') {
    return { jsonrpc: '2.0', id, result: {} };
  }

  if (method === 'tools/list') {
    return { jsonrpc: '2.0', id, result: { tools: TOOLS } };
  }

  if (method === 'tools/call') {
    const toolName = params?.name;
    const args =
      params?.arguments && typeof params.arguments === 'object' && !Array.isArray(params.arguments)
        ? params.arguments
        : {};
    const snap = loadSnapshot(dataFilePath, sqliteDbPath, scope);

    if (toolName === 'list_recent_notes') {
      const limit = clampLimit(args.limit, 20);
      let notes = snap.notes;
      if (typeof args.folder_id === 'string' && args.folder_id.length > 0 && args.folder_id.length <= 200) {
        notes = notes.filter((n) => n.folder_id === args.folder_id);
      }
      const items = notes.slice(0, limit).map((n) => ({
        id: n.id,
        title: n.title,
        created_at: n.created_at,
        folder_id: n.folder_id,
        participants: n.participants || [],
        tags: n.tags || [],
        has_summary: Boolean(n.summary),
        segment_count: Array.isArray(n.segments) ? n.segments.length : 0,
      }));
      return {
        jsonrpc: '2.0',
        id,
        result: { content: [{ type: 'text', text: JSON.stringify(items, null, 2) }] },
      };
    }

    if (toolName === 'search_notes') {
      const q = (typeof args.query === 'string' ? args.query : '').trim().slice(0, 500).toLowerCase();
      const limit = clampLimit(args.limit, 10);
      const matches = snap.notes
        .filter((n) => {
          if (!q) return true;
          const haystack = [
            n.title || '',
            n.summary || '',
            stripHtmlToPlainText(n.manual_notes || ''),
            ...(n.tags || []),
            ...(n.decisions || []),
            ...(n.action_items || []).map((a) => `${a.text || ''} ${a.assignee || ''}`),
            ...(n.participants || []),
            ...(n.segments || []).map((s) => s.text || ''),
          ]
            .join('\n')
            .toLowerCase();
          return haystack.includes(q);
        })
        .slice(0, limit)
        .map((n) => ({
          id: n.id,
          title: n.title,
          created_at: n.created_at,
          summary_preview: (n.summary || '').slice(0, 300),
        }));
      return {
        jsonrpc: '2.0',
        id,
        result: { content: [{ type: 'text', text: JSON.stringify(matches, null, 2) }] },
      };
    }

    if (toolName === 'get_note') {
      const noteId = typeof args.note_id === 'string' ? args.note_id.slice(0, 200) : '';
      const note = noteId ? snap.notes.find((n) => n.id === noteId) : undefined;
      if (!note) {
        return {
          jsonrpc: '2.0',
          id,
          result: { isError: true, content: [{ type: 'text', text: `ノートが見つかりません: ${args.note_id}` }] },
        };
      }
      return {
        jsonrpc: '2.0',
        id,
        result: { content: [{ type: 'text', text: formatNoteFull(note) }] },
      };
    }

    if (toolName === 'list_folders') {
      return {
        jsonrpc: '2.0',
        id,
        result: { content: [{ type: 'text', text: JSON.stringify(snap.folders, null, 2) }] },
      };
    }

    return {
      jsonrpc: '2.0',
      id,
      error: { code: -32601, message: `Unknown tool: ${toolName}` },
    };
  }

  if (method === 'resources/list') {
    const snap = loadSnapshot(dataFilePath, sqliteDbPath, scope);
    const resources = snap.notes.slice(0, 50).map((n) => ({
      uri: `notelet://note/${n.id}`,
      name: n.title || '無題のノート',
      mimeType: 'text/markdown',
    }));
    return { jsonrpc: '2.0', id, result: { resources } };
  }

  if (method === 'resources/read') {
    const uri = typeof params?.uri === 'string' ? params.uri : '';
    if (!uri.startsWith('notelet://note/')) {
      return {
        jsonrpc: '2.0',
        id,
        error: { code: -32002, message: `Invalid resource URI: ${uri.slice(0, 120)}` },
      };
    }
    const noteId = uri.slice('notelet://note/'.length);
    const snap = loadSnapshot(dataFilePath, sqliteDbPath, scope);
    const note = snap.notes.find((n) => n.id === noteId);
    if (!note) {
      return {
        jsonrpc: '2.0',
        id,
        error: { code: -32002, message: `Resource not found: ${uri}` },
      };
    }
    return {
      jsonrpc: '2.0',
      id,
      result: {
        contents: [{ uri, mimeType: 'text/markdown', text: formatNoteFull(note) }],
      },
    };
  }

  return {
    jsonrpc: '2.0',
    id,
    error: { code: -32601, message: `Method not found: ${method}` },
  };
}

const MAX_JSONRPC_LINE_BYTES = 1024 * 1024;
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  const trimmed = line.trim();
  if (!trimmed) return;
  if (Buffer.byteLength(trimmed, 'utf8') > MAX_JSONRPC_LINE_BYTES) {
    process.stdout.write(
      `${JSON.stringify({
        jsonrpc: '2.0',
        id: null,
        error: { code: -32600, message: 'Request payload exceeds maximum allowed size.' },
      })}\n`
    );
    return;
  }
  try {
    const req = JSON.parse(trimmed);
    if (!req || typeof req !== 'object' || Array.isArray(req)) {
      process.stdout.write(
        `${JSON.stringify({
          jsonrpc: '2.0',
          id: null,
          error: { code: -32600, message: 'Invalid Request' },
        })}\n`
      );
      return;
    }
    if (req.id === undefined || req.id === null) {
      // Notification — no response required
      return;
    }
    if (req.jsonrpc !== '2.0' || typeof req.method !== 'string') {
      process.stdout.write(
        `${JSON.stringify({
          jsonrpc: '2.0',
          id: req.id,
          error: { code: -32600, message: 'Invalid Request' },
        })}\n`
      );
      return;
    }
    const resp = handleRequest(req);
    process.stdout.write(`${JSON.stringify(resp)}\n`);
  } catch (err) {
    process.stdout.write(
      `${JSON.stringify({
        jsonrpc: '2.0',
        id: null,
        error: { code: -32700, message: `Parse error: ${err instanceof Error ? err.message : String(err)}` },
      })}\n`
    );
  }
});
