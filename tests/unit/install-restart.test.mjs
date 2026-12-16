// install.sh restarting the Mac service after an update, with launchctl and the download faked.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const INSTALL = fileURLToPath(new URL('../../site/public/install.sh', import.meta.url));
const skip = process.platform === 'win32';

// State files: loaded, pid. MODE: ok | refused (needs registering again) | broken | crash.
const LAUNCHCTL = `#!/bin/sh
cd "$FAKE"
echo "$1" >> calls
case "$1" in
  print)
    [ -f loaded ] || exit 113
    if [ -s pid ]; then
      printf 'job = {\\n\\tstate = running\\n\\tpid = %s\\n\\t\\tstate = active\\n}\\n' "$(cat pid)"
      [ "$MODE" = crash ] && [ "$(cat pid)" != 100 ] && echo $(($(cat pid) + 1)) > pid
    else
      printf 'job = {\\n\\tstate = spawn scheduled\\n\\t\\tstate = active\\n}\\n'
    fi ;;
  kickstart)
    [ -f loaded ] || exit 113
    case "$MODE" in
      ok|crash) echo 200 > pid ;;
      refused) [ -f fresh ] && echo 300 > pid || : > pid ;;
      broken) : > pid ;;
    esac ;;
  bootout) rm -f loaded; : > pid ;;
  bootstrap)
    # Still letting go of the old one the first time.
    [ -f busy ] || { touch busy; exit 5; }
    touch loaded fresh ;;
esac
exit 0
`;

function update(mode, { loaded = true } = {}) {
  const dir = mkdtempSync(join(tmpdir(), 'glass-install-'));
  try {
    const sh = (path, body) => { writeFileSync(path, body); chmodSync(path, 0o755); };
    const glass = (v) => `#!/bin/sh\n[ "$1" = --version ] && echo "glass ${v}"\nexit 0\n`;
    const [home, bin, fake, rel] = ['home', 'bin', 'fake', 'site/releases'].map((d) => join(dir, d));
    for (const d of [join(home, '.glass/bin'), join(home, 'Library/LaunchAgents'), bin, fake, rel, join(dir, 'glass/bin')]) mkdirSync(d, { recursive: true });
    sh(join(home, '.glass/bin/glass'), glass('1.0.0'));
    sh(join(dir, 'glass/bin/glass'), glass('1.1.0'));
    writeFileSync(join(home, 'Library/LaunchAgents/dev.glassdesk.host.plist'), '');
    const tar = join(rel, 'glass-latest-darwin-universal.tar.gz');
    execFileSync('tar', ['-czf', tar, '-C', dir, 'glass']);
    writeFileSync(`${tar}.sha256`, `${createHash('sha256').update(readFileSync(tar)).digest('hex')}  x\n`);
    sh(join(bin, 'launchctl'), LAUNCHCTL);
    sh(join(bin, 'uname'), '#!/bin/sh\n[ "$1" = -m ] && echo arm64 || echo Darwin\n');
    sh(join(bin, 'sw_vers'), '#!/bin/sh\necho 15.0\n');
    sh(join(bin, 'sleep'), '#!/bin/sh\n');
    if (loaded) { writeFileSync(join(fake, 'loaded'), ''); writeFileSync(join(fake, 'pid'), '100\n'); }
    const r = spawnSync('sh', [INSTALL], {
      encoding: 'utf8',
      env: { HOME: home, SHELL: '/bin/zsh', PATH: `${bin}:${process.env.PATH}`, GLASS_BASE: pathToFileURL(join(dir, 'site')).href.replace(/\/$/, ''), FAKE: fake, MODE: mode },
    });
    return { code: r.status, out: r.stdout + r.stderr, calls: readFileSync(join(fake, 'calls'), 'utf8').split('\n') };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test('an update restarts the service and leaves its registration alone', { skip }, () => {
  const { code, out, calls } = update('ok');
  assert.equal(code, 0, out);
  assert.match(out, /Updated Glass 1\.0\.0 → 1\.1\.0[\s\S]*Restarted the Glass service[\s\S]*up to date and running/);
  assert.ok(!calls.includes('bootout'));
});

test('a service macOS refuses to start is registered again', { skip }, () => {
  const { code, out, calls } = update('refused');
  assert.equal(code, 0, out);
  assert.ok(calls.includes('bootout') && calls.includes('bootstrap'));
  assert.match(out, /registering it again[\s\S]*Restarted the Glass service[\s\S]*up to date and running/);
});

for (const mode of ['broken', 'crash']) {
  test(`an update never says a service that won't stay up is running (${mode})`, { skip }, () => {
    const { code, out } = update(mode);
    assert.equal(code, 1, out);
    assert.match(out, /1\.1\.0 is installed, but its service isn't running/);
    assert.doesNotMatch(out, /Restarted|up to date and running/);
  });
}

test('a service that was turned off is left off, and the update says so', { skip }, () => {
  const { code, out, calls } = update('ok', { loaded: false });
  assert.equal(code, 1, out);
  assert.ok(!calls.includes('bootstrap') && !calls.includes('kickstart'));
  assert.match(out, /isn't running/);
});
