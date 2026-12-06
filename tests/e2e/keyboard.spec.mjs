// Keyboard remaps remembered per machine, and the shortcut bar.

import { Host, expectVideo, test, expect, toolbarClick } from './harness.mjs';

const K = { Tab: 0x30, Cmd: 0x37 };

async function checked(page, label) {
  await toolbarClick(page, 'btn-shortcuts');
  const v = await page.locator('#shortcuts-panel [role^="menuitem"]', { hasText: label }).first().getAttribute('aria-checked');
  await page.keyboard.press('Escape');
  return v;
}

async function toggle(page, label) {
  await toolbarClick(page, 'btn-shortcuts');
  await page.locator('#shortcuts-panel [role^="menuitem"]', { hasText: label }).first().click();
  await page.keyboard.press('Escape');
}

test('each machine keeps its own keyboard remaps', async ({ page }) => {
  const host = await new Host().start();
  try {
    await page.goto(host.url());
    await expectVideo(page);
    expect(await checked(page, 'Ctrl as ⌘')).toBe('true');
    // PC keyboard starts on in Linux and Windows browsers.
    const pc = (await checked(page, 'PC keyboard')) === 'true';
    await toggle(page, 'Ctrl as ⌘');
    await toggle(page, 'Swap ⌘ and ⌥');
    // Saved under this machine (host and port), alongside another machine's own profile.
    const id = `localhost:${host.wt}`;
    const saved = await page.evaluate((id) => JSON.parse(localStorage.getItem(`glass.keyboard.${id}`)), id);
    expect(saved).toEqual({ pc, ctrlAsCmd: false, swap: true });
    await page.evaluate((id) => localStorage.setItem(`glass.keyboard.${id}`, JSON.stringify({ pc: true, ctrlAsCmd: true, swap: false })), id);
    // On reconnect the machine's profile is what applies, not the last toggles.
    await page.reload();
    await expectVideo(page);
    expect(await checked(page, 'PC keyboard')).toBe('true');
    expect(await checked(page, 'Ctrl as ⌘')).toBe('true');
    expect(await checked(page, 'Swap ⌘ and ⌥')).toBe('false');
  } finally {
    await host.stop();
  }
});

test('the shortcut bar sends shortcuts with one tap', async ({ page }) => {
  const host = await new Host().start();
  try {
    await page.goto(host.url());
    await expectVideo(page);
    await expect(page.locator('#shortcut-bar')).toBeHidden();
    await toggle(page, 'Shortcut bar');
    await expect(page.locator('#shortcut-bar')).toBeVisible();
    await host.clearInput();
    await page.locator('#shortcut-bar button[title="App switcher"], #shortcut-bar button').first().click();
    await expect.poll(async () => (await host.input('keydown')).events.length).toBeGreaterThan(0);
    // Remembered across reloads.
    await page.reload();
    await expectVideo(page);
    await expect(page.locator('#shortcut-bar')).toBeVisible();
  } finally {
    await host.stop();
  }
});

test('keyboard capture, once turned on, is asked for again on the first tap after a relaunch', async ({ page }) => {
  const host = await new Host().start();
  try {
    // Fullscreen and Keyboard Lock, recorded rather than real (headless has neither UI).
    await page.addInitScript(() => {
      window.__calls = [];
      let fs = null;
      Object.defineProperty(document, 'fullscreenElement', { get: () => fs, configurable: true });
      Element.prototype.requestFullscreen = async function () {
        window.__calls.push('fullscreen');
        fs = this;
        document.dispatchEvent(new Event('fullscreenchange'));
      };
      document.exitFullscreen = async () => {
        window.__calls.push('exit');
        fs = null;
        document.dispatchEvent(new Event('fullscreenchange'));
      };
      Object.defineProperty(navigator, 'keyboard', { value: { lock: async () => window.__calls.push('lock'), unlock: () => window.__calls.push('unlock') }, configurable: true });
    });
    await page.goto(host.url());
    await expectVideo(page);
    await page.keyboard.press('Control+Shift+KeyF');
    await expect.poll(() => page.evaluate(() => window.__calls)).toEqual(['fullscreen', 'lock']);
    expect(await page.evaluate(() => localStorage.getItem('glass.keyboardCapture'))).toBe('1');

    await page.reload();
    await expectVideo(page);
    expect(await page.evaluate(() => window.__calls)).toEqual([]);
    await page.locator('#screens [data-stream]:not(.hidden)').first().click();
    await expect.poll(() => page.evaluate(() => window.__calls)).toEqual(['fullscreen', 'lock']);

    // Turned off with the shortcut: forgotten.
    await page.keyboard.press('Control+Shift+KeyF');
    await expect.poll(() => page.evaluate(() => window.__calls.at(-1))).toBe('exit');
    expect(await page.evaluate(() => localStorage.getItem('glass.keyboardCapture'))).toBe('0');
    await page.locator('#screens [data-stream]:not(.hidden)').first().click();
    await page.waitForTimeout(200);
    expect(await page.evaluate(() => window.__calls.filter((c) => c === 'fullscreen').length)).toBe(1);
  } finally {
    await host.stop();
  }
});

test('Glass shortcuts can be turned off, so the computer gets the keys', async ({ page }) => {
  const host = await new Host().start();
  try {
    await page.goto(host.url());
    await expectVideo(page);
    const keyF = 0x03;
    await host.clearInput();
    await page.keyboard.press('Control+Shift+KeyF');
    await page.waitForTimeout(300);
    expect((await host.input('keydown')).events.some((e) => e.keycode === keyF)).toBe(false);
    // Off on this device: Ctrl+Shift+F goes to the computer (Find in Files, say).
    await page.evaluate(() => localStorage.setItem('glass.viewerKeys', JSON.stringify({ fullscreen: null })));
    await page.reload();
    await expectVideo(page);
    await host.clearInput();
    await page.keyboard.press('Control+Shift+KeyF');
    await expect.poll(async () => (await host.input('keydown')).events.some((e) => e.keycode === keyF)).toBe(true);
    await expect(page.locator('#btn-fullscreen')).toHaveAttribute('title', 'Fullscreen');
  } finally {
    await host.stop();
  }
});

test('a Glass shortcut is rebound from the … menu', async ({ page }) => {
  const host = await new Host().start();
  try {
    await page.goto(host.url());
    await expectVideo(page);
    await toolbarClick(page, 'btn-more');
    await page.locator('#more-panel [role^="menuitem"]', { hasText: 'Glass shortcuts' }).click();
    await page.locator('[role^="menuitem"]', { hasText: 'Fullscreen' }).click();
    await expect(page.locator('[role^="menuitem"]', { hasText: 'Press keys' })).toBeVisible();
    await page.keyboard.press('Control+Alt+KeyG');
    await expect.poll(() => page.evaluate(() => JSON.parse(localStorage.getItem('glass.viewerKeys')))).toEqual({ fullscreen: ['ControlLeft', 'AltLeft', 'KeyG'] });
    await expect(page.locator('#btn-fullscreen')).toHaveAttribute('title', 'Fullscreen (⌃⌥G)');
  } finally {
    await host.stop();
  }
});
