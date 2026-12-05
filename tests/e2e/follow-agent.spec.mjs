// Follow the agent: the viewer zooms to where an agent acts, switches to the display it
// works on, gives way when you zoom yourself, and eases back out when it goes quiet.

import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import { join } from 'node:path';
import { BINARY, Host, expectVideo, test, expect } from './harness.mjs';

const it = test.extend({
  host: async ({}, use) => {
    const host = await new Host().start();
    await use(host);
    await host.stop();
  },
});

/** `glass mcp` against `host`, over stdio. */
async function mcp(host) {
  const child = spawn(BINARY, ['mcp', '--url', host.base, '--token-file', join(host.configDir, 'token')], {
    env: { ...process.env, GLASS_CONFIG_DIR: host.configDir },
    stdio: ['pipe', 'pipe', 'inherit'],
  });
  const waiting = new Map();
  createInterface({ input: child.stdout }).on('line', (line) => {
    const msg = JSON.parse(line);
    waiting.get(msg.id)?.(msg);
    waiting.delete(msg.id);
  });
  let next = 0;
  const rpc = (method, params = {}) =>
    new Promise((resolve) => {
      const id = ++next;
      waiting.set(id, resolve);
      child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`);
    });
  await rpc('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'test', version: '1' } });
  const tool = async (name, args = {}) => (await rpc('tools/call', { name, arguments: args })).result;
  return { tool, close: () => child.kill() };
}

const transform = (page) => page.locator('#screens').evaluate((el) => el.style.transform);

it('zooms to where the agent clicks, follows it to another display, and eases out', async ({ page, host }) => {
  test.setTimeout(60_000);
  const agent = await mcp(host);
  try {
    await page.goto(host.url());
    await expectVideo(page);
    const { displays } = await (await fetch(`${host.base}/agent/v1/displays`, { headers: { authorization: `Bearer ${host.token}` } })).json();
    const shown = await page.evaluate(() => [...document.querySelectorAll('#screens [data-stream]:not(.hidden)')].length);
    expect(shown).toBe(1);

    // A click near the bottom right: the view zooms in there.
    await agent.tool('screenshot');
    await agent.tool('click', { x: 600, y: 330 });
    await expect.poll(() => transform(page)).toMatch(/scale\(2\)/);
    const [, tx, ty] = (await transform(page)).match(/translate\((-?[\d.]+)px, (-?[\d.]+)px\)/).map(Number);
    expect(tx).toBeLessThan(0);
    expect(ty).toBeLessThan(0);
    await expect(page.locator('#zoom-pill')).toBeVisible();
    await expect(page.locator('#agent-follow')).toHaveAttribute('aria-pressed', 'true');

    // Typing has no place: the view stays.
    await agent.tool('type_text', { text: 'hi' });
    expect(await transform(page)).toMatch(/scale\(2\)/);

    // It works on the other display: that one comes into view, zoomed where it acts.
    const other = displays.find((d) => !d.main) ?? displays[1];
    await agent.tool('screenshot', { display: other.id });
    await agent.tool('click', { x: 40, y: 40, display: other.id });
    await expect.poll(() => transform(page), { timeout: 10_000 }).toMatch(/translate\(0px, 0px\) scale\(2\)/);

    // Quiet for a while: back to the whole picture.
    await expect.poll(() => transform(page), { timeout: 12_000 }).toBe('');
  } finally {
    agent.close();
  }
});

it('gives way to your own zoom, and can be turned off', async ({ page, host }) => {
  const agent = await mcp(host);
  try {
    await page.goto(host.url());
    await expectVideo(page);
    await agent.tool('screenshot');
    await agent.tool('click', { x: 600, y: 330 });
    await expect.poll(() => transform(page)).toMatch(/scale\(2\)/);

    // Reset is yours: following waits a while before zooming again.
    await page.locator('#zoom-reset').click();
    expect(await transform(page)).toBe('');
    await agent.tool('click', { x: 100, y: 100 });
    await page.waitForTimeout(600);
    expect(await transform(page)).toBe('');

    // Off, remembered by this browser.
    await page.locator('#agent-follow').click();
    await expect(page.locator('#agent-follow')).toHaveAttribute('aria-pressed', 'false');
    expect(await page.evaluate(() => localStorage.getItem('glass.followAgent'))).toBe('0');
    await page.reload();
    await expectVideo(page);
    await agent.tool('click', { x: 600, y: 330 });
    await expect(page.locator('#agent-bar')).toBeVisible();
    await page.waitForTimeout(600);
    expect(await transform(page)).toBe('');
  } finally {
    agent.close();
  }
});
