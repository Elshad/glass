// Game controllers and the viewer's microphone, against a `glass --test` host.

import { Host, expectVideo, test, expect } from './harness.mjs';

const it = test.extend({
  host: async ({}, use) => {
    const host = await new Host().start();
    await use(host);
    await host.stop();
  },
});

test.use({
  permissions: ['microphone'],
  launchOptions: {
    args: ['--autoplay-policy=no-user-gesture-required', '--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream'],
  },
});

/** A scriptable controller behind navigator.getGamepads(). */
function fakeGamepad() {
  const pad = {
    id: 'Xbox Wireless Controller (STANDARD GAMEPAD)',
    index: 0,
    mapping: 'standard',
    connected: true,
    buttons: Array.from({ length: 17 }, () => ({ pressed: false, value: 0 })),
    axes: [0, 0, 0, 0],
  };
  let pads = [];
  navigator.getGamepads = () => pads;
  document.hasFocus = () => true;
  window.__pad = {
    connect() {
      pads = [pad];
      const e = new Event('gamepadconnected');
      Object.defineProperty(e, 'gamepad', { value: pad });
      dispatchEvent(e);
    },
    press(i, value = 1) {
      pad.buttons[i] = { pressed: value > 0.5, value };
    },
    tilt(i, v) {
      pad.axes[i] = v;
    },
  };
}

const has = (events, kind, index, value) =>
  events.some((e) => e.kind === kind && e.index === index && Math.abs(e.value - value) < 1e-3);

test.describe('controllers', () => {
  it('sends button and stick changes to the host', async ({ page, host }) => {
    await page.addInitScript(fakeGamepad);
    await page.goto(host.url());
    await expectVideo(page);
    await page.evaluate(() => window.__pad.connect());
    await expect(page.locator('.toast', { hasText: 'Controller connected' })).toBeVisible();
    await page.evaluate(() => {
      window.__pad.press(0);
      window.__pad.press(7, 0.5);
      window.__pad.tilt(1, -1);
    });
    await expect
      .poll(async () => {
        const { events } = await host.input('gamepad');
        return has(events, 2, 0, 1) && has(events, 0, 0, 1) && has(events, 0, 7, 0.5) && has(events, 1, 1, -1);
      })
      .toBe(true);
    // Unchanged state sends nothing more.
    const before = (await host.input('gamepad')).events.length;
    await page.waitForTimeout(300);
    expect((await host.input('gamepad')).events.length).toBe(before);
  });

  it('are left out of view-only links', async ({ page, host }) => {
    // `glass link` needs the host's status file, written within a second of starting.
    let url;
    await expect
      .poll(() => {
        try {
          url = JSON.parse(host.cli('link', '--tailnet', '--json', '--view-only')).url;
          return true;
        } catch {
          return false;
        }
      })
      .toBe(true);
    await page.addInitScript(fakeGamepad);
    await page.goto(`${host.base}/${url.slice(url.indexOf('#'))}`);
    await expectVideo(page);
    await page.evaluate(() => {
      window.__pad.connect();
      window.__pad.press(0);
    });
    await page.waitForTimeout(500);
    expect((await host.input('gamepad')).events).toEqual([]);
    await expect(page.locator('#btn-mic')).toBeHidden();
  });
});

test.describe('microphone', () => {
  it('streams the viewer microphone to the host while on', async ({ page, host }) => {
    await page.goto(host.url());
    await expectVideo(page);
    const mic = page.locator('#btn-mic');
    await expect(mic).toBeVisible();
    await mic.click();
    await expect(mic).toHaveAttribute('aria-pressed', 'true');
    const records = async () => (await host.get('/test/records?kind=mic')).records;
    // 5 ms packets: plenty within a couple of seconds.
    await expect.poll(async () => (await records()).length, { timeout: 10_000 }).toBeGreaterThan(50);
    expect((await records()).every((n) => n === 16 + 240 * 2)).toBe(true);
    await mic.click();
    await expect(mic).toHaveAttribute('aria-pressed', 'false');
    await page.waitForTimeout(300);
    const stopped = (await records()).length;
    await page.waitForTimeout(500);
    expect((await records()).length).toBe(stopped);
  });
});

test.describe('talking with the person at the computer', () => {
  it('starts a call (sound and mic on) and hangs up', async ({ page, host }) => {
    await page.goto(host.url());
    await expectVideo(page);
    const talk = page.locator('#btn-talk');
    await expect(talk).toBeVisible();
    await talk.click();
    await expect(talk).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('#btn-mic')).toHaveAttribute('aria-pressed', 'true');
    const records = async (kind) => (await host.get(`/test/records?kind=${kind}`)).records;
    await expect.poll(() => records('voice')).toEqual([true]);
    // The voice arrives as the mic's packets.
    await expect.poll(async () => (await records('mic')).length, { timeout: 10_000 }).toBeGreaterThan(50);
    await talk.click();
    await expect(talk).toHaveAttribute('aria-pressed', 'false');
    await expect(page.locator('#btn-mic')).toHaveAttribute('aria-pressed', 'false');
    await expect.poll(() => records('voice')).toEqual([true, false]);
  });

  it("isn't offered to guests", async ({ browser, host }) => {
    const made = JSON.parse(host.cli('link', '--tailnet', '--json', '--for', '1h'));
    const page = await (await browser.newContext()).newPage();
    await page.goto(`${host.base}/#l=${made.url.match(/#l=([0-9a-f]{32})$/)[1]}`);
    await expectVideo(page);
    await expect(page.locator('#btn-mic')).toBeVisible();
    await expect(page.locator('#btn-talk')).toBeHidden();
  });
});

test.describe("seeing the computer's camera", () => {
  it('shows its pictures in a small window, and stops', async ({ page, host }) => {
    await page.goto(host.url());
    await expectVideo(page);
    const camera = page.locator('#btn-camera');
    await expect(camera).toBeVisible();
    await camera.click();
    await expect(camera).toHaveAttribute('aria-pressed', 'true');
    const records = async () => (await host.get('/test/records?kind=camera')).records;
    await expect.poll(records).toEqual([true]);
    const img = page.locator('#camera-img');
    await expect(img).toBeVisible();
    await expect.poll(() => img.evaluate((el) => el.naturalWidth)).toBeGreaterThan(0);
    // The person at the computer is told.
    await expect
      .poll(async () => (await host.get('/test/records?kind=notification')).records.some((n) => n.body.endsWith('is seeing your camera.')))
      .toBe(true);
    await page.locator('#camera-close').click();
    await expect(camera).toHaveAttribute('aria-pressed', 'false');
    await expect(page.locator('#camera')).toBeHidden();
    await expect.poll(records).toEqual([true, false]);
  });

  it("isn't offered to guests", async ({ browser, host }) => {
    const made = JSON.parse(host.cli('link', '--tailnet', '--json', '--for', '1h'));
    const page = await (await browser.newContext()).newPage();
    await page.goto(`${host.base}/#l=${made.url.match(/#l=([0-9a-f]{32})$/)[1]}`);
    await expectVideo(page);
    await expect(page.locator('#btn-camera')).toBeHidden();
  });
});
