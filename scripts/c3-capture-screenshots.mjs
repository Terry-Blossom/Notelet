#!/usr/bin/env node
import { chromium } from 'playwright';
import { spawn } from 'node:child_process';
import { mkdir } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const __dirname = dirname(fileURLToPath(import.meta.url));
const root = join(__dirname, '..');
const outDir = '/workspace/pm/notelet/shots/C3';

async function waitForServer(url, timeoutMs = 30000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    try {
      const res = await fetch(url);
      if (res.ok) return;
    } catch {
      /* retry */
    }
    await new Promise((r) => setTimeout(r, 300));
  }
  throw new Error(`Preview server did not start: ${url}`);
}

const preview = spawn('npx', ['vite', 'preview', '--host', '127.0.0.1', '--port', '4173'], {
  cwd: root,
  stdio: 'ignore',
});

try {
  await waitForServer('http://127.0.0.1:4173/c3-shot.html');
  await mkdir(outDir, { recursive: true });

  const browser = await chromium.launch();
  const desktop = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  await desktop.goto('http://127.0.0.1:4173/c3-shot.html', { waitUntil: 'networkidle' });
  await desktop.waitForSelector('[data-testid="chat-action-proposal-card"]');
  await desktop.screenshot({ path: join(outDir, 'desktop-1280x800-chat-proposals.png'), fullPage: true });

  const mobile = await browser.newPage({
    viewport: { width: 390, height: 844 },
    isMobile: true,
    hasTouch: true,
  });
  await mobile.goto('http://127.0.0.1:4173/c3-shot.html?mobile=1', { waitUntil: 'networkidle' });
  await mobile.waitForSelector('[data-testid="chat-action-proposal-card"]');
  await mobile.screenshot({ path: join(outDir, 'mobile-390x844-chat-proposals.png'), fullPage: true });

  await browser.close();
  console.log('Screenshots saved to', outDir);
} finally {
  preview.kill('SIGTERM');
}