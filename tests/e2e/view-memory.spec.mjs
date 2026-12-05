// What a browser last had on a machine comes back when it returns: its display (or all
// of them), even after another device switched the host's, and its sharp text.

import { Host, expectVideo, pickMenuItem, test, expect } from './harness.mjs';

const it = test.extend({
  host: async ({}, use) => {
    const host = await new Host().start();
    await use(host);
    await host.stop();
  },
});

const remembered = (page) =>
  page.evaluate(() => {
    const key = Object.keys(localStorage).find((k) => k.startsWith('glass.view.') && !k.endsWith('elsewhere:1'));
    return key ? JSON.parse(localStorage.getItem(key)) : null;
  });

it('a returning browser gets its display back', async ({ page, host, browser }) => {
  await page.goto(host.url());
  await expectVideo(page);
  await pickMenuItem(page, 'btn-displays', 'All displays');
  await expectVideo(page, 2);
  expect((await remembered(page)).display).toBe('all');

  // Another device (its own storage) picks one display: the host shows that to everyone.
  const other = await (await browser.newContext()).newPage();
  await other.goto(host.url());
  // The host is showing both, as this browser chose.
  await expectVideo(other, 2);
  await pickMenuItem(other, 'btn-displays', 'Right display');
  await expectVideo(other, 1);
  expect((await remembered(other)).display).toMatchObject({ key: expect.any(String) });
  await other.context().close();

  // This browser comes back to all of them.
  await page.reload();
  await expectVideo(page, 2);
  await expect(page.locator('#screens canvas:not(.hidden)')).toHaveCount(2);
});

it('remembers sharp text per machine', async ({ page, host }) => {
  await page.goto(host.url());
  await expectVideo(page);
  await pickMenuItem(page, 'btn-displays', 'Sharp text');
  await expect.poll(async () => (await remembered(page))?.sharp).toBe(true);
  // Another machine this browser knows has its own say.
  await page.evaluate(() => localStorage.setItem('glass.view.elsewhere:1', JSON.stringify({ sharp: false })));
  await page.reload();
  await expectVideo(page);
  expect((await remembered(page)).sharp).toBe(true);
});
