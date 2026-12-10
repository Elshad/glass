// Low data: the viewer asks for a smaller picture than its screen's pixels, for slow or
// capped networks, and gives way to sharp text (which asks for full size).

import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { Host, pickMenuItem, test, expect } from './harness.mjs';

const it = test.extend({
  host: async ({}, use) => {
    const host = await new Host().start();
    await use(host);
    await host.stop();
  },
});

/** The widths the host last chose to encode at ("[None]" is native). */
function widths(host) {
  const log = readFileSync(join(host.dir, 'logs', 'host.log'), 'utf8');
  return [...log.matchAll(/encoding widths (\[[^\]]*\])/g)].at(-1)?.[1];
}

/** Each viewer's first viewport, as the host logged it. */
function firstViewports(host) {
  const log = readFileSync(join(host.dir, 'logs', 'host.log'), 'utf8');
  return [...log.matchAll(/first viewport (\[.*\])$/gm)].map((m) => m[1]);
}

it('asks for a smaller picture, remembers it, and gives way to sharp text', async ({ browser, host }) => {
  // A 2× window: auto asks for 600 px of the 640 px test display (native); low data asks for
  // 60% of the device pixels, 360 px, so the host steps down to 426.
  const context = await browser.newContext({ viewport: { width: 300, height: 240 }, deviceScaleFactor: 2 });
  const page = await context.newPage();
  await page.goto(host.url());
  await expect.poll(() => widths(host), { timeout: 15_000 }).toBe('[None]');

  await pickMenuItem(page, 'btn-displays', 'Low data');
  await expect.poll(() => widths(host), { timeout: 15_000 }).toBe('[Some(426)]');
  expect(await page.evaluate(() => localStorage.getItem('glass.lowData'))).toBe('1');

  // This device's setting: a reload asks for it again.
  await page.reload();
  await expect.poll(() => firstViewports(host), { timeout: 15_000 }).toEqual(['[Some([600, 480])]', '[Some([360, 288])]']);
  await expect.poll(() => widths(host), { timeout: 15_000 }).toBe('[Some(426)]');

  await pickMenuItem(page, 'btn-displays', 'Sharp text');
  await expect.poll(() => page.evaluate(() => localStorage.getItem('glass.lowData'))).toBe('0');
  expect(await page.evaluate(() => localStorage.getItem('glass.sharp'))).toBe('1');
  await context.close();
});
