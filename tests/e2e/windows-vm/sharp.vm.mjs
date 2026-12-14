// Sharp text on a real Windows computer: with it on, the encoder sends fewer, finer frames
// (rate::paced), and a still screen goes out losslessly (4:4:4) over the video. See README.md.

import { test, expect } from '@playwright/test';
import { hudText, toolbarClick } from '../harness.mjs';
import { hostLog, startHost, tunnel } from './vm.mjs';

test.describe.configure({ mode: 'serial' });

const PORT = Number(process.env.GLASS_VM_PORT ?? 18093);
let token;
let closeTunnel;
let page;

const paced = () => [...hostLog().matchAll(/encoding at up to (\d+) fps( \(sharp text)?/g)].map((m) => ({ fps: Number(m[1]), sharp: Boolean(m[2]) }));

test.beforeAll(async ({ browser }) => {
  token = startHost(process.env.GLASS_VM_BIN);
  closeTunnel = await tunnel(PORT);
  page = await (await browser.newContext()).newPage();
  await page.goto(`http://localhost:${PORT}/#t=${token}`);
  await expect.poll(() => page.locator('#screens canvas').first().evaluate((c) => c.width).catch(() => 0), { timeout: 30_000 }).toBeGreaterThan(0);
  await page.keyboard.press('Control+Shift+H'); // stats, for the HUD
});

test.afterAll(async () => {
  await page?.context().close();
  closeTunnel?.();
});

test('Sharp text: fewer frames, and a still screen in full colour', async () => {
  await expect.poll(() => paced().length, { timeout: 15_000 }).toBeGreaterThan(0);
  const before = paced().at(-1);
  expect(before.sharp).toBe(false);
  await toolbarClick(page, 'btn-displays');
  await page.getByRole('menuitemradio', { name: /^Sharp text/ }).click();
  await expect.poll(() => hostLog(), { timeout: 15_000 }).toMatch(/sharp text on/);
  await expect.poll(() => paced().at(-1)?.sharp, { timeout: 15_000 }).toBe(true);
  expect(paced().at(-1).fps).toBeLessThan(before.fps);
  // The desktop is still: the lossless picture replaces the video's.
  await expect.poll(async () => (await hudText(page)).split('\n')[0], { timeout: 20_000 }).toContain('4:4:4');
});
