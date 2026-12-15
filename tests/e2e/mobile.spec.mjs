// Phones: the toolbar's groups become dropdowns, and trackpad mode drives a cursor.

import { Host, expectVideo, test, expect, toolbarClick, tapSheetSwitch } from './harness.mjs';

const it = test.extend({
  host: async ({}, use) => {
    const host = await new Host().start();
    await use(host);
    await host.stop();
  },
});

const phone = { viewport: { width: 390, height: 844 }, deviceScaleFactor: 3, hasTouch: true, isMobile: true };

/** Fires touch pointer events on the screen, as a finger would. */
async function fingers(page, steps) {
  await page.evaluate(async (steps) => {
    const canvas = document.querySelector('#screens [data-stream]:not(.hidden)');
    const r = canvas.getBoundingClientRect();
    for (const s of steps) {
      if (s.wait) { await new Promise((ok) => setTimeout(ok, s.wait)); continue; }
      canvas.dispatchEvent(new PointerEvent(s.type, {
        bubbles: true, cancelable: true, pointerType: 'touch', pointerId: 10 + (s.id ?? 1), isPrimary: (s.id ?? 1) === 1,
        clientX: r.left + s.x, clientY: r.top + s.y,
      }));
    }
  }, steps);
}

it('a computer can choose the compact toolbar', async ({ page, host }) => {
  await page.goto(host.url());
  await expectVideo(page);
  await expect(page.locator('#btn-upload')).toBeVisible();
  await toolbarClick(page, 'btn-more');
  await page.locator('#more-panel [role^="menuitem"]', { hasText: 'Compact toolbar' }).click();
  await expect(page.locator('#btn-upload')).toBeHidden();
  await expect(page.locator('#tb-files .tb-trigger')).toBeVisible();
  // Kept for next time.
  await page.reload();
  await expectVideo(page);
  await expect(page.locator('#tb-files .tb-trigger')).toBeVisible();
});

it('a touch screen keeps the picture clear of the system bars', async ({ browser, host }) => {
  const page = await (await browser.newContext({ ...phone, userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1' })).newPage();
  await page.goto(host.url());
  await expectVideo(page);
  // On by default on iOS; a switch in This device turns it off.
  await expect(page.locator('html')).toHaveAttribute('data-safe-area', '');
  await toolbarClick(page, 'btn-more');
  await tapSheetSwitch(page, 'Room for system bars');
  await expect(page.locator('html')).not.toHaveAttribute('data-safe-area', '');
});

it('a tablet gets the … menu as switches in a card under the toolbar', async ({ browser, host }) => {
  const tablet = { viewport: { width: 1024, height: 1366 }, deviceScaleFactor: 2, hasTouch: true, isMobile: true };
  const page = await (await browser.newContext(tablet)).newPage();
  await page.goto(host.url());
  await expectVideo(page);
  await toolbarClick(page, 'btn-more');
  const card = page.locator('#card-content');
  await expect(card).toBeVisible();
  await expect(page.locator('#more-panel')).toBeHidden();
  // Settings for this device are here too, with their descriptions under the labels.
  await expect(card.getByRole('switch', { name: 'Room for system bars' })).toBeVisible();
  await expect(card.getByText('Pauses the picture here, for when another screen shows it')).toBeVisible();
  const box = await card.boundingBox();
  expect(box.x + box.width).toBeLessThanOrEqual(1024);
  await tapSheetSwitch(page, 'Stats');
  await expect(card).toBeHidden();
  await expect(page.locator('#hud')).toBeVisible();
  await toolbarClick(page, 'btn-more');
  await expect(card.getByRole('switch', { name: 'Stats' })).toHaveAttribute('aria-checked', 'true');
  await page.keyboard.press('Escape');
  await expect(card).toBeHidden();
});

it('a tablet gets every toolbar menu as a card, choices with a check', async ({ browser, host }) => {
  const tablet = { viewport: { width: 1024, height: 1366 }, deviceScaleFactor: 2, hasTouch: true, isMobile: true };
  const page = await (await browser.newContext(tablet)).newPage();
  await page.goto(host.url());
  await expectVideo(page);
  await toolbarClick(page, 'btn-displays');
  const card = page.locator('#card-content');
  await expect(card).toBeVisible();
  await expect(page.locator('#card-title')).toHaveText('Displays');
  await expect(card.locator('button.row[aria-current]', { hasText: 'Auto' })).toBeVisible();
  await page.screenshot({ path: 'test-results/tablet-displays.png' });
  await page.keyboard.press('Escape');
  await toolbarClick(page, 'btn-shortcuts');
  await expect(page.locator('#card-title')).toHaveText('Mac shortcuts');
  await expect(card.getByRole('switch', { name: 'Shortcut bar' })).toBeVisible();
});

it('screen edges bring the picture in from the sides, and stay', async ({ page, host }) => {
  await page.goto(host.url());
  await expectVideo(page);
  await toolbarClick(page, 'btn-more');
  await page.locator('#more-panel [role^="menuitem"]', { hasText: 'Screen edges' }).click();
  const panel = page.locator('#edges');
  await expect(panel).toBeVisible();
  await expect(page.locator('#edges-frame')).toBeVisible();
  const top = panel.getByRole('slider', { name: 'Top' });
  await top.focus();
  for (let i = 0; i < 3; i++) await page.keyboard.press('PageUp');
  await expect.poll(() => page.evaluate(() => getComputedStyle(document.getElementById('screens')).paddingTop)).toBe('30px');
  await page.keyboard.press('Escape');
  await expect(panel).toBeHidden();
  await page.reload();
  await expectVideo(page);
  await expect.poll(() => page.evaluate(() => getComputedStyle(document.getElementById('screens')).paddingTop)).toBe('30px');
  const box = await page.locator('#screens [data-stream]:not(.hidden)').first().boundingBox();
  expect(box.y).toBeGreaterThanOrEqual(30);
});

it('the toolbar groups into dropdowns on a phone', async ({ browser, host }) => {
  const page = await (await browser.newContext(phone)).newPage();
  await page.goto(host.url());
  await expectVideo(page);
  // Groups show as one button each; their buttons are in its menu.
  await expect(page.locator('#btn-upload')).toBeHidden();
  const files = page.locator('#tb-files .tb-trigger');
  await expect(files).toBeVisible();
  await files.click();
  const groupMenu = page.locator('#group-panel');
  await expect(groupMenu.getByRole('menuitem', { name: 'Send files to the computer' })).toBeVisible();
  // Another group's button switches to its menu; a button that opens a menu opens it.
  await page.locator('#tb-view .tb-trigger').click();
  await expect(groupMenu.getByRole('menuitem', { name: 'Send files to the computer' })).toHaveCount(0);
  await groupMenu.getByRole('menuitem', { name: 'More' }).click();
  // On a phone, the More menu is a sheet of switches and buttons.
  const sheet = page.locator('#sheet-content');
  await expect(sheet).toBeVisible();
  await expect(page.locator('#more-panel')).toBeHidden();
  await expect(groupMenu).toBeHidden();
  await expect(sheet.getByRole('switch', { name: 'Stats' })).toHaveAttribute('aria-checked', 'false');
  await tapSheetSwitch(page, 'Stats');
  await expect(sheet).toBeHidden();
  await expect(page.locator('#hud')).toBeVisible();
  await toolbarClick(page, 'btn-more');
  await expect(sheet.getByRole('switch', { name: 'Stats' })).toHaveAttribute('aria-checked', 'true');
  await page.keyboard.press('Escape');
  await expect(sheet).toBeHidden();
  // The toolbar fits on the screen.
  const box = await page.locator('#toolbar').boundingBox();
  expect(box.x).toBeGreaterThanOrEqual(0);
  expect(box.x + box.width).toBeLessThanOrEqual(390);
});

it('trackpad mode moves a cursor, clicks, right-clicks, drags and scrolls', async ({ browser, host }) => {
  const page = await (await browser.newContext(phone)).newPage();
  await page.goto(host.url());
  await expectVideo(page);
  // On by default on a phone, with its own cursor.
  await expect(page.locator('#btn-trackpad')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('#tp-cursor')).toBeVisible();
  await host.clearInput();

  // A drag moves the cursor relative to where it was, not to the finger.
  await fingers(page, [{ type: 'pointerdown', x: 20, y: 20 }, { type: 'pointermove', x: 30, y: 20 }, { type: 'pointermove', x: 60, y: 20 }, { type: 'pointerup', x: 60, y: 20 }]);
  const moves = (await host.input('move')).events;
  expect(moves.length).toBeGreaterThan(0);
  expect(moves.at(-1).x).toBeGreaterThan(0.5); // started at the centre, moved right
  expect((await host.input('down')).events).toEqual([]); // moving isn't clicking

  // A tap clicks where the cursor is.
  await host.clearInput();
  await fingers(page, [{ type: 'pointerdown', x: 5, y: 5 }, { type: 'pointerup', x: 5, y: 5 }]);
  await expect.poll(async () => (await host.input('down')).events.map((e) => e.button)).toEqual([0]);
  expect((await host.input('move')).events.at(-1).x).toBeGreaterThan(0.5);

  // Two-finger tap: right click.
  await host.clearInput();
  await page.waitForTimeout(350); // not a double tap
  await fingers(page, [{ type: 'pointerdown', id: 1, x: 40, y: 40 }, { type: 'pointerdown', id: 2, x: 80, y: 40 }, { type: 'pointerup', id: 2, x: 80, y: 40 }, { type: 'pointerup', id: 1, x: 40, y: 40 }]);
  await expect.poll(async () => (await host.input('down')).events.map((e) => e.button)).toEqual([2]);

  // Double-tap and hold, then move: a drag.
  await host.clearInput();
  await page.waitForTimeout(350);
  await fingers(page, [
    { type: 'pointerdown', x: 50, y: 50 }, { type: 'pointerup', x: 50, y: 50 },
    { wait: 80 },
    { type: 'pointerdown', x: 50, y: 50 }, { type: 'pointermove', x: 70, y: 60 }, { type: 'pointermove', x: 90, y: 70 }, { type: 'pointerup', x: 90, y: 70 },
  ]);
  await expect.poll(async () => (await host.input()).events.filter((e) => e.t === 'down' || e.t === 'up').map((e) => `${e.t}${e.button}`)).toEqual(['down0', 'up0', 'down0', 'up0']);

  // Two fingers moving together scroll.
  await host.clearInput();
  await page.waitForTimeout(350);
  // (Both fingers in small steps, as real ones move together; big alternating jumps would
  // read as a pinch.)
  const steps = [];
  for (let y = 100; y >= 40; y -= 4) steps.push({ type: 'pointermove', id: 1, x: 40, y }, { type: 'pointermove', id: 2, x: 90, y });
  await fingers(page, [
    { type: 'pointerdown', id: 1, x: 40, y: 100 }, { type: 'pointerdown', id: 2, x: 90, y: 100 },
    ...steps,
    { type: 'pointerup', id: 2, x: 90, y: 40 }, { type: 'pointerup', id: 1, x: 40, y: 40 },
  ]);
  await expect.poll(async () => (await host.input('scroll')).events.length).toBeGreaterThan(0);
  expect((await host.input('down')).events).toEqual([]);

  // Off: touch is direct again (a tap clicks under the finger), and the cursor goes.
  await page.locator('#tb-input .tb-trigger').click();
  await page.locator('#group-panel').getByRole('menuitemcheckbox', { name: 'Trackpad mode' }).click();
  await expect(page.locator('#tp-cursor')).toBeHidden();
});

it('keyboard and mouse mode pauses and hides the picture, and the whole screen is the trackpad', async ({ browser, host }) => {
  const page = await (await browser.newContext(phone)).newPage();
  await page.goto(host.url());
  await expectVideo(page);
  await expect(page.locator('#pad-hint')).toBeHidden();

  // From the Computer menu (the dots).
  await toolbarClick(page, 'btn-more');
  await tapSheetSwitch(page, /Trackpad and keyboard only/);
  await expect(page.locator('#pad-hint')).toBeVisible();
  await expect(page.locator('#screens')).toHaveCSS('opacity', '0');
  await expect(page.locator('#tp-cursor')).toBeHidden();
  // The host is told to stop sending video here, and to count this device as the smallest viewer.
  await expect.poll(() => host.clientLog(/^video paused/).length).toBeGreaterThan(0);

  // The screen still drives the pointer.
  await host.clearInput();
  await fingers(page, [{ type: 'pointerdown', x: 20, y: 20 }, { type: 'pointermove', x: 30, y: 20 }, { type: 'pointermove', x: 60, y: 20 }, { type: 'pointerup', x: 60, y: 20 }]);
  await expect.poll(async () => (await host.input('move')).events.length).toBeGreaterThan(0);
  await host.clearInput();
  await page.waitForTimeout(350);
  await fingers(page, [{ type: 'pointerdown', x: 5, y: 5 }, { type: 'pointerup', x: 5, y: 5 }]);
  await expect.poll(async () => (await host.input('down')).events.map((e) => e.button)).toEqual([0]);

  // Back: the picture returns and the video resumes.
  await page.locator('#pad-exit').click();
  await expect(page.locator('#pad-hint')).toBeHidden();
  await expect(page.locator('#screens')).toHaveCSS('opacity', '1');
  await expect.poll(() => host.clientLog(/^video resumed/).length).toBeGreaterThan(0);
  await expect(page.locator('#tp-cursor')).toBeVisible(); // trackpad mode was on (a phone), and still is
});

it('input in keyboard and mouse mode keeps the video paused, even on a page reported hidden', async ({ browser, host }) => {
  // A phone's user agent: hidden pauses at once there, so input has something to resume.
  const userAgent = 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1';
  const page = await (await browser.newContext({ ...phone, userAgent })).newPage();
  await page.goto(host.url());
  await expectVideo(page);
  await toolbarClick(page, 'btn-more');
  await tapSheetSwitch(page, /Trackpad and keyboard only/);
  await expect.poll(() => host.clientLog(/^video paused/).length).toBeGreaterThan(0);
  await page.evaluate(() => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
  });

  await host.clearInput();
  await fingers(page, [{ type: 'pointerdown', x: 20, y: 20 }, { type: 'pointermove', x: 30, y: 20 }, { type: 'pointermove', x: 60, y: 20 }, { type: 'pointerup', x: 60, y: 20 }]);
  await expect.poll(async () => (await host.input('move')).events.length).toBeGreaterThan(0);
  await page.waitForTimeout(1500); // client logs reach the host asynchronously
  expect(host.clientLog(/^video resumed/)).toHaveLength(0);

  // Tapping to leave is input too, so the picture comes back though it's still reported hidden.
  await page.locator('#pad-exit').click();
  await expect.poll(() => host.clientLog(/^video resumed/).length).toBeGreaterThan(0);
});

it('hiding the toolbar keeps the keyboard up, and the zoom pill clears the toolbar', async ({ browser, host }) => {
  const page = await (await browser.newContext(phone)).newPage();
  await page.goto(host.url());
  await expectVideo(page);
  await page.locator('#keys').focus();
  await page.locator('#btn-hide-toolbar').click();
  await expect(page.locator('#toolbar-show')).toBeVisible();
  expect(await page.evaluate(() => document.activeElement?.id)).toBe('keys');
  await page.locator('#toolbar-show').click();
  expect(await page.evaluate(() => document.activeElement?.id)).toBe('keys');

  await page.evaluate(() => document.getElementById('zoom-pill').classList.remove('hidden'));
  const pill = await page.locator('#zoom-pill').boundingBox();
  const bar = await page.locator('#toolbar').boundingBox();
  expect(pill.x + pill.width <= bar.x || pill.y >= bar.y + bar.height).toBe(true);
  // With the toolbar hidden, the pill moves up into its place.
  await page.locator('#btn-hide-toolbar').click();
  await expect.poll(async () => (await page.locator('#zoom-pill').boundingBox()).y).toBeLessThan(pill.y - 30);
});

// keybar.js runs on phones and tablets (by user agent).
const android = { ...phone, viewport: { width: 933, height: 704 }, deviceScaleFactor: 2.625, userAgent: 'Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Mobile Safari/537.36' };

it('the Keyboard button brings the keyboard up after a tap held it off', async ({ browser, host }) => {
  const page = await (await browser.newContext(android)).newPage();
  await page.goto(host.url());
  await expectVideo(page);
  // A tap focuses the key sink with the keyboard off, waiting to hear about a text field.
  await page.locator('#screens [data-stream]:not(.hidden)').first().tap();
  await expect.poll(() => page.evaluate(() => [document.activeElement?.id, document.getElementById('keys').inputMode].join())).toBe('keys,none');
  await toolbarClick(page, 'btn-keyboard');
  await expect.poll(() => page.evaluate(() => [document.activeElement?.id, document.getElementById('keys').inputMode].join())).toBe('keys,');
});

it('a Linux computer, which can\'t say when a field has focus, gets no automatic keyboard', async ({ browser }) => {
  const host = await new Host({ os: 'linux' }).start();
  try {
    const page = await (await browser.newContext(android)).newPage();
    await page.goto(host.url());
    await expectVideo(page);
    await page.locator('#screens [data-stream]:not(.hidden)').first().tap();
    await page.waitForTimeout(200);
    expect(await page.evaluate(() => document.activeElement?.id)).not.toBe('keys');
    await toolbarClick(page, 'btn-keyboard');
    await expect.poll(() => page.evaluate(() => [document.activeElement?.id, document.getElementById('keys').inputMode].join())).toBe('keys,');
  } finally {
    await host.stop();
  }
});

// An IME that takes a hardware key and sends it on (InputConnection.sendKeyEvent) sends it
// without a scan code, and Chrome then gives it no `code` (web_input_event_builders_android.cc).
for (const keyCode of [37, 229]) {
  it(`arrows an Android IME passes on with no code (keyCode ${keyCode}) still reach the computer`, async ({ page, host }) => {
    await page.goto(host.url());
    await expectVideo(page);
    await host.clearInput();
    await page.evaluate((keyCode) => {
      for (const type of ['keydown', 'keyup']) {
        const e = new KeyboardEvent(type, { key: 'ArrowLeft', code: '', bubbles: true, cancelable: true });
        Object.defineProperty(e, 'keyCode', { get: () => keyCode });
        document.getElementById('keys').dispatchEvent(e);
      }
    }, keyCode);
    const left = 0x7b;
    await expect.poll(async () => (await host.input('keydown')).events.map((e) => e.keycode)).toContain(left);
    await expect.poll(async () => (await host.input('keyup')).events.map((e) => e.keycode)).toContain(left);
  });
}

/** A phone whose on-screen keyboard the test opens (`keyboard(px)`) and closes (`keyboard(0)`). */
async function phoneWithKeyboard(browser, host, trackpad = false) {
  const page = await (await browser.newContext({ ...phone, userAgent: 'Mozilla/5.0 (Linux; Android 16; Pixel 9) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Mobile Safari/537.36' })).newPage();
  await page.addInitScript((trackpad) => {
    localStorage.setItem('glass.trackpad', trackpad ? '1' : '0');
    const vv = new EventTarget();
    Object.assign(vv, { width: innerWidth, height: innerHeight, offsetTop: 0, offsetLeft: 0, scale: 1 });
    Object.defineProperty(window, 'visualViewport', { value: vv });
    window.keyboard = (px) => {
      const sink = document.getElementById('keys');
      if (px) { sink.inputMode = ''; sink.focus(); } else sink.blur();
      vv.height = innerHeight - px;
      vv.dispatchEvent(new Event('resize'));
    };
  }, trackpad);
  await page.goto(host.url());
  await expectVideo(page);
  return page;
}
const pictureTop = (page) => page.evaluate(() => document.getElementById('screens').getBoundingClientRect().top);

it('the on-screen keyboard slides what was tapped into view, and back when it closes', async ({ browser, host }) => {
  const page = await phoneWithKeyboard(browser, host);
  // Low on the screen: behind a 400 px keyboard.
  await fingers(page, [{ type: 'pointerdown', x: 100, y: 600 }, { type: 'pointerup', x: 100, y: 600 }]);
  await page.evaluate(() => window.keyboard(400));
  await expect.poll(async () => 600 + (await pictureTop(page))).toBeLessThan(844 - 400 - 48);
  expect(600 + (await pictureTop(page))).toBeGreaterThan(48);
  // A tap still lands on what's under the finger.
  await page.waitForTimeout(400);
  await host.clearInput();
  await fingers(page, [{ type: 'pointerdown', x: 100, y: 600 }, { type: 'pointerup', x: 100, y: 600 }]);
  const moved = (await host.input('move')).events.at(-1);
  await page.evaluate(() => window.keyboard(0));
  await expect.poll(() => pictureTop(page)).toBe(0);
  await page.waitForTimeout(400);
  await host.clearInput();
  await fingers(page, [{ type: 'pointerdown', x: 100, y: 600 }, { type: 'pointerup', x: 100, y: 600 }]);
  const same = (await host.input('move')).events.at(-1);
  expect(moved.y).toBeCloseTo(same.y, 2);
});

it('the on-screen keyboard leaves the picture alone when what was tapped stays in view', async ({ browser, host }) => {
  const page = await phoneWithKeyboard(browser, host);
  await fingers(page, [{ type: 'pointerdown', x: 100, y: 200 }, { type: 'pointerup', x: 100, y: 200 }]);
  await page.evaluate(() => window.keyboard(400));
  await expect(page.locator('#key-bar')).toBeVisible();
  await page.waitForTimeout(400);
  expect(await pictureTop(page)).toBe(0);
});

it('trackpad mode: the keyboard keeps the cursor in view, and the view follows it', async ({ browser, host }) => {
  const page = await phoneWithKeyboard(browser, host, true);
  const cursorY = () => page.evaluate(() => document.getElementById('tp-cursor').getBoundingClientRect().top);
  expect(await cursorY()).toBeGreaterThan(400); // the middle of the screen
  await page.evaluate(() => window.keyboard(400));
  await expect.poll(cursorY).toBeLessThan(844 - 400 - 48);
  await page.waitForTimeout(400);
  // Down to the picture's bottom edge: still above the keys.
  const drag = [{ type: 'pointerdown', x: 100, y: 450 }];
  for (let i = 1; i <= 12; i++) drag.push({ wait: 16 }, { type: 'pointermove', x: 100, y: 450 + i * 25 });
  await fingers(page, [...drag, { type: 'pointerup', x: 100, y: 750 }]);
  expect(await cursorY()).toBeLessThan(844 - 400 - 48);
  await page.evaluate(() => window.keyboard(0));
  await expect.poll(() => pictureTop(page)).toBe(0);
});

it('a browser that shrinks the page for the keyboard does not squeeze the picture', async ({ browser, host }) => {
  const page = await phoneWithKeyboard(browser, host);
  const pictureHeight = () => page.evaluate(() => document.getElementById('screens').clientHeight);
  await fingers(page, [{ type: 'pointerdown', x: 100, y: 600 }, { type: 'pointerup', x: 100, y: 600 }]);
  await page.evaluate(() => { const k = document.getElementById('keys'); k.inputMode = ''; k.focus(); });
  await page.setViewportSize({ width: 390, height: 444 });
  await page.evaluate(() => window.keyboard(0.001)); // the page is all that's visible
  await expect.poll(pictureHeight).toBe(844);
  await expect.poll(async () => 600 + (await pictureTop(page))).toBeLessThan(444 - 48);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.evaluate(() => window.keyboard(0));
  await expect.poll(() => pictureTop(page)).toBe(0);
  expect(await page.evaluate(() => document.getElementById('screens').style.height)).toBe('');
});
