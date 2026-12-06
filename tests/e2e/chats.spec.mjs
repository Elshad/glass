// Chats with Claude Code on the host, from the viewer: a stand-in `claude` (fixtures/
// fake-claude.mjs) speaks the stream-json protocol the real one does.

import { mkdtempSync, realpathSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { Host, expectVideo, test, expect, toolbarClick } from './harness.mjs';

const FAKE = join(dirname(fileURLToPath(import.meta.url)), 'fixtures', 'fake-claude.mjs');

const it = test.extend({
  host: async ({}, use) => {
    const host = await new Host({ env: { GLASS_CLAUDE_PATH: FAKE, SHELL: '/bin/sh' } }).start();
    await use(host);
    await host.stop();
  },
});

test.describe('chats', () => {
  it('starts a chat, asks before running a command, and keeps it for the next viewer', async ({ page, host, browser }) => {
    const folder = realpathSync(mkdtempSync(join(tmpdir(), 'glass-chat-')));
    await page.goto(host.url());
    await expectVideo(page);
    await toolbarClick(page, 'btn-chats');
    const panel = page.locator('#chats');
    await expect(panel).toBeVisible();
    // The home view is just the chats; the provider and new-chat settings are a click away.
    await expect(panel.locator('.chats-provider')).toHaveCount(0);
    await panel.locator('#chats-settings').click();
    await expect(panel.locator('#chats-title')).toHaveText('Settings');
    await expect(panel.locator('.chats-provider')).toContainText('Claude Code 9.9.9');
    // Claude's mark, since Claude Code is here.
    await expect(page.locator('#btn-chats .logo-claude')).toBeVisible();
    await expect(page.locator('#btn-chats .logo-generic')).toBeHidden();
    await expect(panel.locator('.chats-provider .logo')).toBeVisible();
    await expect(panel.locator('.chats-provider')).toContainText('Claude Max · test@example.com');

    await panel.locator('#chats-cwd').fill(folder);
    await panel.locator('#chats-model').selectOption('haiku');
    await panel.locator('textarea').fill('hello there');
    await panel.locator('textarea').press('Enter');

    await expect(panel.locator('.msg.user')).toHaveText('hello there');
    // Glass's own tools came with it.
    await expect(panel.locator('.chats-note').first()).toContainText('can use this computer');
    await expect(panel.locator('.tool .name')).toHaveText('Bash');
    const ask = panel.locator('.ask');
    await expect(ask).toContainText('Allow Bash?');
    await expect(ask.locator('pre')).toContainText('echo "hello there"');
    await expect(page.locator('#btn-chats')).toHaveClass(/asking/);
    // Typing in the chat never reaches the remote desktop.
    expect((await host.input('keydown')).events).toHaveLength(0);

    await ask.getByRole('button', { name: 'Allow' }).click();
    await expect(ask).toContainText('Allowed');
    await expect(panel.locator('.msg.agent').last()).toContainText(`All done, from ${folder}`);
    await expect(panel.locator('.msg.agent strong')).toHaveText('done');
    await expect(panel.locator('.chats-note').last()).toContainText('Done · 3s');
    await expect(page.locator('#btn-chats')).not.toHaveClass(/asking/);

    // Another of the owner's viewers finds the chat on the computer, whole.
    const other = await browser.newPage();
    await other.goto(host.url());
    await expectVideo(other);
    await toolbarClick(other, 'btn-chats');
    const list = other.locator('#chats .chats-list');
    await expect(list).toContainText('hello there');
    await expect(list).toContainText('Ready');
    await list.locator('button').first().click();
    await expect(other.locator('#chats .msg.user')).toHaveText('hello there');
    await expect(other.locator('#chats .ask')).toContainText('Allowed');

    // A second turn, denied from the second viewer with a note; the first sees it too.
    await other.locator('#chats textarea').fill('again');
    await other.locator('#chats textarea').press('Enter');
    const second = other.locator('#chats .ask').nth(1);
    await second.locator('input').fill('not now');
    await second.getByRole('button', { name: 'Deny' }).click();
    await expect(other.locator('#chats .msg.agent').last()).toContainText('Okay, I won’t.');
    await expect(panel.locator('.ask').nth(1)).toContainText('Denied');
    await expect(panel.locator('.tool.failed')).toHaveCount(1);
    await other.close();

    // Closing it ends it everywhere.
    await panel.locator('#chats-back').click();
    await panel.locator('.chats-list .close').click();
    await expect(panel.locator('.chats-list')).toHaveCount(0);
  });

  it('a reload opens the chat this browser had open, with its folder remembered', async ({ page, host }) => {
    const folder = realpathSync(mkdtempSync(join(tmpdir(), 'glass-chat-')));
    await page.goto(host.url());
    await expectVideo(page);
    await toolbarClick(page, 'btn-chats');
    const panel = page.locator('#chats');
    await panel.locator('#chats-settings').click();
    await panel.locator('#chats-cwd').fill(folder);
    await panel.locator('#chats-cwd').dispatchEvent('change');
    await panel.locator('textarea').fill('remember me');
    await panel.locator('textarea').press('Enter');
    await expect(panel.locator('.ask')).toBeVisible();

    await page.reload();
    await expectVideo(page);
    await expect(panel).toBeVisible();
    await expect(panel.locator('#chats-title')).toHaveText('remember me');
    await expect(panel.locator('.ask')).toContainText('Allow Bash?');
    // Still answerable after the reload.
    await panel.locator('.ask').getByRole('button', { name: 'Allow' }).click();
    await expect(panel.locator('.chats-note').last()).toContainText('Done');

    // Back to the list: a reload then shows the list, the folder still filled in.
    await panel.locator('#chats-back').click();
    await page.reload();
    await expectVideo(page);
    await expect(panel.locator('.chats-list')).toContainText('remember me');
    await panel.locator('#chats-settings').click();
    await expect(panel.locator('#chats-cwd')).toHaveValue(folder);
    await panel.locator('#chats-back').click();

    // Hidden stays hidden.
    await panel.locator('#chats-close').click();
    await page.reload();
    await expectVideo(page);
    await expect(panel).toBeHidden();
  });

  it('shows usage and status, changes permissions mid-chat, and trims steps', async ({ page, host }) => {
    const folder = realpathSync(mkdtempSync(join(tmpdir(), 'glass-chat-')));
    await page.goto(host.url());
    await expectVideo(page);
    await toolbarClick(page, 'btn-chats');
    const panel = page.locator('#chats');
    await expect(panel.locator('#chats-steps')).toBeHidden();
    await panel.locator('#chats-settings').click();
    await expect(panel.locator('.chats-provider .limits')).toHaveText('5-hour 12% · Weekly 51% used');

    await panel.locator('#chats-cwd').fill(folder);
    await panel.locator('textarea').fill('hello');
    await panel.locator('textarea').press('Enter');
    await expect(panel.locator('#chats-status')).toHaveText('Waiting for your answer');
    await expect(page).toHaveTitle(/^\(Needs you\) /);

    // Permissions change for the running chat.
    await expect(panel.locator('#chats-chip-mode')).toHaveValue('default');
    await panel.locator('#chats-chip-mode').selectOption('auto');
    await expect(panel.locator('.chats-note').last()).toHaveText('Permissions: Auto (asks only when risky)');
    await expect(panel.locator('#chats-chip-mode')).toHaveValue('auto');

    await panel.locator('.ask').getByRole('button', { name: 'Allow' }).click();
    await expect(panel.locator('.chats-note').last()).toContainText('Done');
    await expect(panel.locator('#chats-status')).toBeHidden();
    await expect(page).not.toHaveTitle(/Needs you/);

    // Fewer steps: replies only hides the tool and the in-between reply, keeps the last.
    const steps = panel.locator('#chats-steps');
    await steps.click();
    await expect(steps).toHaveText('Errors only');
    await expect(panel.locator('.tool')).toBeHidden();
    await steps.click();
    await expect(steps).toHaveText('Replies only');
    await expect(panel.locator('.msg.agent').first()).toBeHidden();
    await expect(panel.locator('.msg.agent.final')).toBeVisible();
    // Remembered on this device.
    await page.reload();
    await expectVideo(page);
    await expect(panel.locator('#chats-steps')).toHaveText('Replies only');
  });

  it('full access, chosen while it asks, allows what it was waiting on', async ({ page, host }) => {
    const folder = realpathSync(mkdtempSync(join(tmpdir(), 'glass-chat-')));
    await page.goto(host.url());
    await expectVideo(page);
    await toolbarClick(page, 'btn-chats');
    const panel = page.locator('#chats');
    await panel.locator('#chats-settings').click();
    await panel.locator('#chats-cwd').fill(folder);
    await panel.locator('textarea').fill('go');
    await panel.locator('textarea').press('Enter');
    await expect(panel.locator('.ask')).toContainText('Allow Bash?');
    await panel.locator('#chats-chip-mode').selectOption('bypassPermissions');
    await expect(panel.locator('.ask')).toContainText('Allowed');
    await expect(panel.locator('.chats-note').last()).toContainText('Done');
    await expect(panel.locator('#chats-chip-mode')).toHaveValue('bypassPermissions');
    await expect(panel.locator('.chats-note.bad')).toHaveCount(0);
  });

  it('says when Claude Code is missing', async ({ page }) => {
    const host = await new Host({ env: { GLASS_CLAUDE_PATH: '/nonexistent/claude' } }).start();
    try {
      await page.goto(host.url());
      await expectVideo(page);
      await toolbarClick(page, 'btn-chats');
      await expect(page.locator('#chats .chats-provider')).toContainText('Claude Code isn’t installed here.');
      await expect(page.locator('#chats textarea')).toBeDisabled();
      await expect(page.locator('#btn-chats .logo-generic')).toBeVisible();
      await expect(page.locator('#btn-chats .logo-claude')).toBeHidden();
    } finally {
      await host.stop();
    }
  });
});
