/** @vitest-environment node */
import { afterEach, describe, expect, it } from 'vitest';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { DatabaseSync } from 'node:sqlite';

const SERVER_PATH = path.resolve(process.cwd(), 'mcp-server/index.mjs');

function makeTempDir() {
  return fs.mkdtempSync(path.join(os.tmpdir(), 'notelet-mcp-test-'));
}

function startServer(args) {
  const proc = spawn(process.execPath, [SERVER_PATH, ...args], {
    stdio: ['pipe', 'pipe', 'pipe'],
    env: { ...process.env },
  });

  const rl = createInterface({ input: proc.stdout, crlfDelay: Infinity });
  const queue = [];
  const waiters = [];

  rl.on('line', (line) => {
    const trimmed = line.trim();
    if (!trimmed) return;
    const msg = JSON.parse(trimmed);
    const waiter = waiters.shift();
    if (waiter) waiter(msg);
    else queue.push(msg);
  });

  const nextMessage = () =>
    new Promise((resolve, reject) => {
      const queued = queue.shift();
      if (queued) {
        resolve(queued);
        return;
      }
      let settled = false;
      const cleanup = () => {
        clearTimeout(timer);
        proc.off('error', onError);
        proc.off('exit', onExit);
      };
      const finish = (fn, value) => {
        if (settled) return;
        settled = true;
        const idx = waiters.indexOf(onMsg);
        if (idx >= 0) waiters.splice(idx, 1);
        cleanup();
        fn(value);
      };
      const onMsg = (msg) => finish(resolve, msg);
      const onError = (err) => finish(reject, err);
      const onExit = (code) => finish(reject, new Error(`MCP server exited before response (code=${code})`));
      const timer = setTimeout(() => finish(reject, new Error('Timed out waiting for MCP response')), 5000);
      waiters.push(onMsg);
      proc.once('error', onError);
      proc.once('exit', onExit);
    });

  const send = async (msg) => {
    proc.stdin.write(`${JSON.stringify(msg)}\n`);
    return nextMessage();
  };

  const notify = (msg) => {
    proc.stdin.write(`${JSON.stringify(msg)}\n`);
  };

  const close = async () => {
    rl.close();
    if (!proc.killed) {
      proc.kill();
    }
    if (proc.exitCode === null && proc.signalCode === null) {
      await once(proc, 'exit').catch(() => undefined);
    }
  };

  return { proc, send, notify, close };
}

function sampleNotes() {
  const now = Date.now();
  return [
    {
      id: 'note-recent',
      title: '最近のミーティング',
      created_at: new Date(now - 2 * 24 * 60 * 60 * 1000).toISOString(),
      updated_at: new Date(now - 2 * 24 * 60 * 60 * 1000).toISOString(),
      folder_id: 'personal',
      participants: ['Alice', 'Bob'],
      tags: ['weekly'],
      summary: '今週の進捗を確認した。',
      decisions: ['来週リリースする'],
      action_items: [{ text: '資料を更新', done: false, assignee: 'Alice' }],
      manual_notes: '<p>手動メモ</p>',
      segments: [{ speaker: 'Alice', text: '進捗は順調です' }],
    },
    {
      id: 'note-old',
      title: '古いノート',
      created_at: new Date(now - 40 * 24 * 60 * 60 * 1000).toISOString(),
      updated_at: new Date(now - 40 * 24 * 60 * 60 * 1000).toISOString(),
      folder_id: 'personal',
      participants: [],
      tags: ['old'],
      summary: '古い内容',
      decisions: [],
      action_items: [],
      manual_notes: '',
      segments: [],
    },
    {
      id: 'note-shared',
      title: '共有フォルダのノート',
      created_at: new Date(now - 1 * 24 * 60 * 60 * 1000).toISOString(),
      updated_at: new Date(now - 1 * 24 * 60 * 60 * 1000).toISOString(),
      folder_id: 'shared-folder',
      participants: [],
      tags: ['shared'],
      summary: '共有メモ',
      decisions: [],
      action_items: [],
      manual_notes: '',
      segments: [],
    },
  ];
}

function sampleFolders() {
  return [
    { id: 'personal', name: '一般', is_shared: false, permission: 'owner' },
    { id: 'shared-folder', name: '共有', is_shared: true, permission: 'viewer' },
  ];
}

function writeJsonData(dir) {
  const payload = {
    notes: sampleNotes(),
    folders: sampleFolders(),
    dictionary: [{ word: 'Notelet', reading: 'のーとれっと' }],
  };
  fs.writeFileSync(path.join(dir, 'notelet_data.json'), JSON.stringify(payload), 'utf8');
}

function writeSqliteData(dir) {
  const dbPath = path.join(dir, 'notelet.db');
  const db = new DatabaseSync(dbPath);
  try {
    db.exec('PRAGMA journal_mode = WAL;');
    db.exec('CREATE TABLE notes (id TEXT PRIMARY KEY, json TEXT NOT NULL, updated_at TEXT);');
    db.exec('CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);');
    const insert = db.prepare('INSERT INTO notes (id, json, updated_at) VALUES (?, ?, ?)');
    for (const note of sampleNotes()) {
      insert.run(note.id, JSON.stringify(note), note.updated_at);
    }
    const insertKv = db.prepare('INSERT INTO kv (key, value) VALUES (?, ?)');
    insertKv.run('folders', JSON.stringify(sampleFolders()));
    insertKv.run('dictionary', JSON.stringify([{ word: 'Notelet' }]));
  } finally {
    db.close();
  }
  return dbPath;
}

async function runCommonAssertions(server, opts) {
  const init = await server.send({
    jsonrpc: '2.0',
    id: 1,
    method: 'initialize',
    params: { protocolVersion: '2024-11-05', capabilities: {}, clientInfo: { name: 'test', version: '1' } },
  });
  expect(init.error).toBeUndefined();
  expect(init.result.protocolVersion).toBe('2024-11-05');
  expect(init.result.serverInfo.name).toBe('notelet-mcp');
  expect(typeof init.result.serverInfo.version).toBe('string');

  const tools = await server.send({ jsonrpc: '2.0', id: 2, method: 'tools/list', params: {} });
  expect(tools.error).toBeUndefined();
  const toolNames = tools.result.tools.map((t) => t.name).sort();
  expect(toolNames).toEqual(['get_note', 'list_folders', 'list_recent_notes', 'search_notes']);

  const resources = await server.send({ jsonrpc: '2.0', id: 3, method: 'resources/list', params: {} });
  expect(resources.error).toBeUndefined();
  const resourceUris = resources.result.resources.map((r) => r.uri);
  expect(resourceUris).toContain('notelet://note/note-recent');
  if (opts.expectPersonal30d) {
    expect(resourceUris).not.toContain('notelet://note/note-old');
    expect(resourceUris).not.toContain('notelet://note/note-shared');
  }

  const search = await server.send({
    jsonrpc: '2.0',
    id: 4,
    method: 'tools/call',
    params: { name: 'search_notes', arguments: { query: '進捗' } },
  });
  expect(search.error).toBeUndefined();
  const searchItems = JSON.parse(search.result.content[0].text);
  expect(searchItems.some((n) => n.id === 'note-recent')).toBe(true);
  if (opts.expectPersonal30d) {
    expect(searchItems.some((n) => n.id === 'note-old')).toBe(false);
    expect(searchItems.some((n) => n.id === 'note-shared')).toBe(false);
  }

  const get = await server.send({
    jsonrpc: '2.0',
    id: 5,
    method: 'tools/call',
    params: { name: 'get_note', arguments: { note_id: 'note-recent' } },
  });
  expect(get.error).toBeUndefined();
  expect(get.result.isError).toBeFalsy();
  expect(get.result.content[0].text).toContain('# 最近のミーティング');
  expect(get.result.content[0].text).toContain('進捗は順調です');

  const read = await server.send({
    jsonrpc: '2.0',
    id: 6,
    method: 'resources/read',
    params: { uri: 'notelet://note/note-recent' },
  });
  expect(read.error).toBeUndefined();
  expect(read.result.contents[0].uri).toBe('notelet://note/note-recent');
  expect(read.result.contents[0].mimeType).toBe('text/markdown');
  expect(read.result.contents[0].text).toContain('最近のミーティング');

  const unknownMethod = await server.send({ jsonrpc: '2.0', id: 7, method: 'nope/method', params: {} });
  expect(unknownMethod.result).toBeUndefined();
  expect(unknownMethod.error.code).toBe(-32601);

  const unknownTool = await server.send({
    jsonrpc: '2.0',
    id: 8,
    method: 'tools/call',
    params: { name: 'does_not_exist', arguments: {} },
  });
  expect(unknownTool.error.code).toBe(-32601);

  const missingNote = await server.send({
    jsonrpc: '2.0',
    id: 9,
    method: 'tools/call',
    params: { name: 'get_note', arguments: { note_id: 'missing' } },
  });
  expect(missingNote.error).toBeUndefined();
  expect(missingNote.result.isError).toBe(true);
  expect(missingNote.result.content[0].text).toContain('missing');

  const missingResource = await server.send({
    jsonrpc: '2.0',
    id: 10,
    method: 'resources/read',
    params: { uri: 'notelet://note/missing' },
  });
  expect(missingResource.result).toBeUndefined();
  expect(missingResource.error.code).toBe(-32002);

  const badUri = await server.send({
    jsonrpc: '2.0',
    id: 11,
    method: 'resources/read',
    params: { uri: 'https://example.com/nope' },
  });
  expect(badUri.error.code).toBe(-32002);

  if (opts.expectPersonal30d) {
    const oldById = await server.send({
      jsonrpc: '2.0',
      id: 12,
      method: 'tools/call',
      params: { name: 'get_note', arguments: { note_id: 'note-old' } },
    });
    expect(oldById.result.isError).toBe(true);

    const sharedById = await server.send({
      jsonrpc: '2.0',
      id: 13,
      method: 'tools/call',
      params: { name: 'get_note', arguments: { note_id: 'note-shared' } },
    });
    expect(sharedById.result.isError).toBe(true);

    const list = await server.send({
      jsonrpc: '2.0',
      id: 14,
      method: 'tools/call',
      params: { name: 'list_recent_notes', arguments: { limit: 20 } },
    });
    const listed = JSON.parse(list.result.content[0].text);
    const ids = listed.map((n) => n.id);
    expect(ids).toContain('note-recent');
    expect(ids).not.toContain('note-old');
    expect(ids).not.toContain('note-shared');
  }
}

describe('mcp-server/index.mjs (JSON-RPC over stdio)', () => {
  const tempDirs = [];
  const servers = [];

  afterEach(async () => {
    await Promise.all(servers.splice(0).map((s) => s.close()));
    for (const dir of tempDirs.splice(0)) {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('serves JSON data and enforces personal_30d scope filtering', async () => {
    const dir = makeTempDir();
    tempDirs.push(dir);
    writeJsonData(dir);

    const server = startServer(['--data-dir', dir, '--scope', 'personal_30d']);
    servers.push(server);

    await runCommonAssertions(server, { expectPersonal30d: true });
  });

  it('serves SQLite (WAL) data and enforces personal_30d scope filtering', async () => {
    const dir = makeTempDir();
    tempDirs.push(dir);
    const dbPath = writeSqliteData(dir);

    // WAL mode was enabled at creation; the journal_mode persists in the DB header.
    const db = new DatabaseSync(dbPath, { readOnly: true });
    try {
      const mode = db.prepare('PRAGMA journal_mode;').get();
      expect(String(mode?.journal_mode ?? '').toLowerCase()).toBe('wal');
    } finally {
      db.close();
    }

    const server = startServer(['--data-dir', dir, '--scope', 'personal_30d']);
    servers.push(server);

    await runCommonAssertions(server, { expectPersonal30d: true });
  });

  it('returns full data when scope is workspace (no personal_30d filter)', async () => {
    const dir = makeTempDir();
    tempDirs.push(dir);
    writeJsonData(dir);

    const server = startServer(['--data-dir', dir, '--scope', 'workspace']);
    servers.push(server);

    const init = await server.send({
      jsonrpc: '2.0',
      id: 1,
      method: 'initialize',
      params: { protocolVersion: '2024-11-05', capabilities: {}, clientInfo: { name: 'test', version: '1' } },
    });
    expect(init.result.serverInfo.name).toBe('notelet-mcp');

    const list = await server.send({
      jsonrpc: '2.0',
      id: 2,
      method: 'tools/call',
      params: { name: 'list_recent_notes', arguments: { limit: 20 } },
    });
    const ids = JSON.parse(list.result.content[0].text).map((n) => n.id);
    expect(ids).toContain('note-recent');
    expect(ids).toContain('note-old');
    expect(ids).toContain('note-shared');
  });

  it('serves workspace scope on SQLite with accurate scope metadata and truncation flags', async () => {
    const dir = makeTempDir();
    tempDirs.push(dir);
    writeSqliteData(dir);

    const server = startServer(['--data-dir', dir, '--scope', 'workspace']);
    servers.push(server);

    const fullList = await server.send({
      jsonrpc: '2.0',
      id: 1,
      method: 'tools/call',
      params: { name: 'list_recent_notes', arguments: { limit: 20 } },
    });
    expect(fullList.error).toBeUndefined();
    const fullItems = JSON.parse(fullList.result.content[0].text);
    const fullMeta = JSON.parse(fullList.result.content[1].text);
    expect(fullItems.map((n) => n.id)).toEqual(['note-shared', 'note-recent', 'note-old']);
    expect(fullItems.every((n) => n.storage_mode === 'local')).toBe(true);
    expect(fullMeta).toEqual({
      scope: 'workspace',
      total_in_scope: 3,
      excluded_by_scope: 0,
      truncated: false,
      limit: 20,
    });
    expect(fullList.result._meta).toEqual(fullMeta);

    const limitedList = await server.send({
      jsonrpc: '2.0',
      id: 2,
      method: 'tools/call',
      params: { name: 'list_recent_notes', arguments: { limit: 2 } },
    });
    const limitedItems = JSON.parse(limitedList.result.content[0].text);
    const limitedMeta = JSON.parse(limitedList.result.content[1].text);
    expect(limitedItems).toHaveLength(2);
    expect(limitedMeta).toEqual({
      scope: 'workspace',
      total_in_scope: 3,
      excluded_by_scope: 0,
      truncated: true,
      limit: 2,
    });
    expect(limitedList.result._meta).toEqual(limitedMeta);
  });

  it('reports excluded_by_scope > 0 and scope personal_30d in metadata', async () => {
    const dir = makeTempDir();
    tempDirs.push(dir);
    writeSqliteData(dir);

    const server = startServer(['--data-dir', dir, '--scope', 'personal_30d']);
    servers.push(server);

    const list = await server.send({
      jsonrpc: '2.0',
      id: 1,
      method: 'tools/call',
      params: { name: 'list_recent_notes', arguments: { limit: 20 } },
    });
    const items = JSON.parse(list.result.content[0].text);
    const meta = JSON.parse(list.result.content[1].text);
    expect(items.map((n) => n.id)).toEqual(['note-recent']);
    expect(meta).toEqual({
      scope: 'personal_30d',
      total_in_scope: 1,
      excluded_by_scope: 2,
      truncated: false,
      limit: 20,
    });
    expect(list.result._meta).toEqual(meta);

    const search = await server.send({
      jsonrpc: '2.0',
      id: 2,
      method: 'tools/call',
      params: { name: 'search_notes', arguments: { query: '進捗', limit: 10 } },
    });
    const searchMeta = JSON.parse(search.result.content[1].text);
    expect(searchMeta).toEqual({
      scope: 'personal_30d',
      total_in_scope: 1,
      total_matches: 1,
      excluded_by_scope: 2,
      truncated: false,
      limit: 10,
    });
    expect(search.result._meta).toEqual(searchMeta);
  });

  it('surfaces cloud_only storage_mode and emits warning when local body is empty, guarding null entries', async () => {
    const dir = makeTempDir();
    tempDirs.push(dir);
    const dbPath = path.join(dir, 'notelet.db');
    const now = new Date().toISOString();
    const db = new DatabaseSync(dbPath);
    try {
      db.exec('PRAGMA journal_mode = WAL;');
      db.exec('CREATE TABLE notes (id TEXT PRIMARY KEY, json TEXT NOT NULL, updated_at TEXT);');
      db.exec('CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);');
      const cloudNote = {
        id: 'note-cloud',
        title: 'クラウド専用ノート',
        created_at: now,
        updated_at: now,
        folder_id: 'personal',
        storage_mode: 'cloud_only',
        participants: [],
        tags: ['cloud'],
        summary: '',
        decisions: [],
        action_items: [null],
        manual_notes: '',
        segments: [null],
      };
      db.prepare('INSERT INTO notes (id, json, updated_at) VALUES (?, ?, ?)').run(
        cloudNote.id,
        JSON.stringify(cloudNote),
        cloudNote.updated_at
      );
      db.prepare('INSERT INTO kv (key, value) VALUES (?, ?)').run('folders', JSON.stringify(sampleFolders()));
    } finally {
      db.close();
    }

    const server = startServer(['--data-dir', dir, '--scope', 'workspace']);
    servers.push(server);

    const list = await server.send({
      jsonrpc: '2.0',
      id: 1,
      method: 'tools/call',
      params: { name: 'list_recent_notes', arguments: { limit: 20 } },
    });
    const listItems = JSON.parse(list.result.content[0].text);
    expect(listItems[0].id).toBe('note-cloud');
    expect(listItems[0].storage_mode).toBe('cloud_only');

    const search = await server.send({
      jsonrpc: '2.0',
      id: 2,
      method: 'tools/call',
      params: { name: 'search_notes', arguments: { query: 'クラウド専用', limit: 10 } },
    });
    expect(search.error).toBeUndefined();
    const searchItems = JSON.parse(search.result.content[0].text);
    expect(searchItems[0].id).toBe('note-cloud');
    expect(searchItems[0].storage_mode).toBe('cloud_only');

    const get = await server.send({
      jsonrpc: '2.0',
      id: 3,
      method: 'tools/call',
      params: { name: 'get_note', arguments: { note_id: 'note-cloud' } },
    });
    expect(get.error).toBeUndefined();
    expect(get.result.isError).toBeFalsy();
    const text = get.result.content[0].text;
    expect(text).toContain('cloud_only');
    expect(text).toContain('ローカルに保存されていません');

    const read = await server.send({
      jsonrpc: '2.0',
      id: 4,
      method: 'resources/read',
      params: { uri: 'notelet://note/note-cloud' },
    });
    expect(read.error).toBeUndefined();
    expect(read.result.contents[0].text).toContain('ローカルに保存されていません');
  });

  it('invalidates SQLite cache after a live -wal write and returns -32603 on runtime errors vs -32700 on parse errors', async () => {
    const dir = makeTempDir();
    tempDirs.push(dir);
    const dbPath = writeSqliteData(dir);

    const server = startServer(['--data-dir', dir, '--scope', 'workspace']);
    servers.push(server);

    const initial = await server.send({
      jsonrpc: '2.0',
      id: 1,
      method: 'tools/call',
      params: { name: 'list_recent_notes', arguments: { limit: 20 } },
    });
    const initialIds = JSON.parse(initial.result.content[0].text).map((n) => n.id);
    expect(initialIds).not.toContain('note-live-wal');

    // Keep writer connection open so the committed row stays in -wal without checkpointing on close.
    const writer = new DatabaseSync(dbPath);
    try {
      writer.exec('PRAGMA wal_autocheckpoint = 0;');
      const liveTs = new Date().toISOString();
      const liveNote = {
        id: 'note-live-wal',
        title: 'WALライブ更新ノート',
        created_at: liveTs,
        updated_at: liveTs,
        folder_id: 'personal',
        storage_mode: 'local',
        participants: [],
        tags: [],
        summary: 'ライブ更新',
        decisions: [],
        action_items: [],
        manual_notes: '',
        segments: [],
      };
      writer
        .prepare('INSERT INTO notes (id, json, updated_at) VALUES (?, ?, ?)')
        .run(liveNote.id, JSON.stringify(liveNote), liveNote.updated_at);
      expect(fs.existsSync(`${dbPath}-wal`)).toBe(true);

      const updated = await server.send({
        jsonrpc: '2.0',
        id: 2,
        method: 'tools/call',
        params: { name: 'list_recent_notes', arguments: { limit: 20 } },
      });
      const updatedIds = JSON.parse(updated.result.content[0].text).map((n) => n.id);
      expect(updatedIds[0]).toBe('note-live-wal');
    } finally {
      writer.close();
    }

    // Verify invalid JSON returns -32700 with id: null
    server.proc.stdin.write('{not valid json\n');
    const parseErr = await server.send({ jsonrpc: '2.0', id: 99, method: 'ping', params: {} });
    // First line returned is the parse error for the malformed line.
    expect(parseErr.error.code).toBe(-32700);
    expect(parseErr.id).toBeNull();
  });

  it('orders notes by created_at DESC, updated_at DESC, id ASC matching Rust storage and returns -32603 on DB error', async () => {
    const dir = makeTempDir();
    tempDirs.push(dir);
    const dbPath = path.join(dir, 'notelet.db');
    const db = new DatabaseSync(dbPath);
    try {
      db.exec('PRAGMA journal_mode = WAL;');
      db.exec('CREATE TABLE notes (id TEXT PRIMARY KEY, json TEXT NOT NULL, updated_at TEXT);');
      db.exec('CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);');
      const rows = [
        { id: 'note-b', title: 'B', created_at: '2026-12-01T10:00:00Z', updated_at: '2026-12-01T12:00:00Z' },
        { id: 'note-a', title: 'A', created_at: '2026-12-01T10:00:00Z', updated_at: '2026-12-01T12:00:00Z' },
        { id: 'note-older-created-newer-updated', title: 'OldC', created_at: '2026-11-30T10:00:00Z', updated_at: '2026-12-05T12:00:00Z' },
        { id: 'note-same-created-older-updated', title: 'OldU', created_at: '2026-12-01T10:00:00Z', updated_at: '2026-12-01T11:00:00Z' },
      ];
      const ins = db.prepare('INSERT INTO notes (id, json, updated_at) VALUES (?, ?, ?)');
      for (const r of rows) {
        ins.run(r.id, JSON.stringify({ ...r, folder_id: 'personal', participants: [], tags: [], summary: '', decisions: [], action_items: [], manual_notes: '', segments: [] }), r.updated_at);
      }
      db.prepare('INSERT INTO kv (key, value) VALUES (?, ?)').run('folders', JSON.stringify(sampleFolders()));
    } finally {
      db.close();
    }

    const server = startServer(['--data-dir', dir, '--scope', 'workspace']);
    servers.push(server);

    const list = await server.send({
      jsonrpc: '2.0',
      id: 1,
      method: 'tools/call',
      params: { name: 'list_recent_notes', arguments: { limit: 20 } },
    });
    expect(JSON.parse(list.result.content[0].text).map((n) => n.id)).toEqual([
      'note-a',
      'note-b',
      'note-same-created-older-updated',
      'note-older-created-newer-updated',
    ]);

    // Trigger a runtime DB error by replacing notelet.db with a corrupt file in a fresh server.
    const corruptDir = makeTempDir();
    tempDirs.push(corruptDir);
    fs.writeFileSync(path.join(corruptDir, 'notelet.db'), 'not a sqlite database', 'utf8');
    const corruptServer = startServer(['--data-dir', corruptDir, '--scope', 'workspace']);
    servers.push(corruptServer);

    const errResp = await corruptServer.send({
      jsonrpc: '2.0',
      id: 77,
      method: 'tools/call',
      params: { name: 'list_recent_notes', arguments: { limit: 20 } },
    });
    expect(errResp.result).toBeUndefined();
    expect(errResp.id).toBe(77);
    expect(errResp.error.code).toBe(-32603);
    expect(errResp.error.message).toContain('Internal error');
  });
});
