import { describe, it, expect } from 'vitest';

type NodeFs = { readFileSync: (path: URL, encoding: 'utf8') => string };
const nodeFs = (
  globalThis as unknown as { process: { getBuiltinModule: (id: string) => NodeFs } }
).process.getBuiltinModule('node:fs');

const readSrc = (rel: string): string =>
  nodeFs.readFileSync(new URL(rel, import.meta.url), 'utf8');

const baseCss = readSrc('../styles/base.css');
const mobileCss = readSrc('../styles/mobile.css');

const rule = (css: string, selector: string): string => {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const match = css.match(new RegExp(`(?:^|\\n)\\s*${escaped}\\s*\\{([^}]*)\\}`));
  expect(match, `${selector} rule should exist`).not.toBeNull();
  return match?.[1] ?? '';
};

describe('#126: keep sidebar record/settings buttons visible in short landscape', () => {
  it('sizes the app shell with dvh (after the vh fallback) so Android system bars do not clip it', () => {
    const shell = rule(baseCss, '.app-shell');
    const vh = shell.indexOf('height: 100vh');
    const dvh = shell.indexOf('height: 100dvh');
    expect(vh).toBeGreaterThanOrEqual(0);
    expect(dvh).toBeGreaterThan(vh);
  });

  it('lets only the sidebar nav scroll and keeps the footer pinned', () => {
    const sidebar = rule(baseCss, '.sidebar');
    expect(sidebar).toMatch(/min-height:\s*0/);
    expect(sidebar).toMatch(/overflow:\s*hidden/);

    const nav = rule(baseCss, '.nav-list');
    expect(nav).toMatch(/flex:\s*1 1 auto/);
    expect(nav).toMatch(/min-height:\s*0/);
    expect(nav).toMatch(/overflow-y:\s*auto/);

    const footer = rule(baseCss, '.sidebar-footer');
    expect(footer).toMatch(/flex-shrink:\s*0/);

    const navItem = rule(baseCss, '.nav-item');
    expect(navItem).toMatch(/flex-shrink:\s*0/);
  });

  it('reserves bottom/left safe area on the Android sidebar even when env() reports 0', () => {
    const androidRoot = rule(mobileCss, 'html.android-runtime');
    expect(androidRoot).toMatch(
      /--android-safe-bottom:\s*max\(env\(safe-area-inset-bottom, 0px\), 24px\)/
    );

    const androidSidebar = rule(mobileCss, 'html.android-runtime .sidebar');
    expect(androidSidebar).toMatch(
      /padding-bottom:\s*calc\([^;]*var\(--android-safe-bottom, env\(safe-area-inset-bottom, 0px\)\)/
    );

    const expandedSidebar = rule(mobileCss, 'html.android-runtime .sidebar:not(.collapsed)');
    expect(expandedSidebar).toMatch(
      /padding-left:\s*calc\([^;]*env\(safe-area-inset-left, 0px\)/
    );
  });
});
