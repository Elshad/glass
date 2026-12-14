// `glass tunnel`: a port here reaching one on the host, through the session.

import { spawn } from 'node:child_process';
import { mkdtempSync } from 'node:fs';
import { createConnection, createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { BINARY, Host, freePort, test, expect } from './harness.mjs';

const it = test.extend({
  host: async ({}, use) => {
    const host = await new Host().start();
    await use(host);
    await host.stop();
  },
});

/** Starts `glass tunnel` (as another computer: its own config) and waits for its address. */
async function tunnel(host, ...args) {
  const proc = spawn(BINARY, ['tunnel', host.base, ...args, '--token', host.token], {
    env: { ...process.env, GLASS_CONFIG_DIR: mkdtempSync(join(tmpdir(), 'glass-tunnel-')) },
  });
  let out = '';
  let err = '';
  proc.stdout.on('data', (d) => (out += d));
  proc.stderr.on('data', (d) => (err += d));
  const exited = new Promise((r) => proc.once('exit', r));
  await expect.poll(() => out || (proc.exitCode !== null ? `exited: ${err}` : ''), { timeout: 15_000 }).toMatch(/→|exited/);
  const local = out.match(/^127\.0\.0\.1:(\d+)/)?.[1];
  return { proc, out, err: () => err, local: Number(local), stop: async () => (proc.kill(), await exited) };
}

/** Sends `text` to localhost:`port` and returns everything that comes back. */
function roundTrip(port, text) {
  return new Promise((resolve, reject) => {
    let got = '';
    const s = createConnection({ port, host: '127.0.0.1' }, () => s.end(text));
    s.on('data', (d) => (got += d));
    s.on('end', () => resolve(got));
    s.on('error', reject);
  });
}

it('carries a TCP connection to a port on the host', async ({ host }) => {
  // A service on the host: answers in capitals, then closes.
  const service = createServer((s) => {
    let got = '';
    s.on('data', (d) => (got += d));
    s.on('end', () => s.end(got.toUpperCase()));
  });
  const port = await freePort('tcp');
  await new Promise((r) => service.listen(port, '127.0.0.1', r));
  const t = await tunnel(host, String(port));
  expect(t.out).toContain(`→ localhost:${port}`);
  expect(await roundTrip(t.local, 'hello through glass')).toBe('HELLO THROUGH GLASS');
  // Several at once, each its own connection.
  const many = await Promise.all([1, 2, 3].map((n) => roundTrip(t.local, `n${n}`.repeat(20000))));
  expect(many).toEqual([1, 2, 3].map((n) => `N${n}`.repeat(20000)));
  await t.stop();
  service.close();
});

it('says when nothing is listening there', async ({ host }) => {
  const port = await freePort('tcp');
  const t = await tunnel(host, String(port));
  expect(await roundTrip(t.local, 'anyone?').catch(() => '')).toBe('');
  await expect.poll(t.err).toContain(`Can't reach 127.0.0.1:${port}`);
  await t.stop();
});
