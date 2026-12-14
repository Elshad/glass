// The owner's page: talks to /admin/api/* (owner-only; this page's cookie or a tailnet
// device proves it). ui-sdk web components (vendor/ui-sdk), no build step.

import { toast as showToast } from '../vendor/ui-sdk/web/toast.js';
import { createConfirm } from '../vendor/ui-sdk/web/alert-dialog.js';

const $ = (id) => document.getElementById(id);

async function api(path, { method = 'GET', body } = {}) {
  const r = await fetch(`/admin/api/${path}`, {
    method,
    headers: body ? { 'content-type': 'application/json' } : {},
    body: body ? JSON.stringify(body) : undefined,
    credentials: 'same-origin',
  });
  const data = await r.json().catch(() => ({}));
  if (!r.ok) throw Object.assign(new Error(data.error ?? `HTTP ${r.status}`), { status: r.status });
  return data;
}

const toast = (text) => showToast(text, { duration: 3500 });

function el(tag, attrs = {}, ...children) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === 'text') e.textContent = v;
    else if (v === true) e.setAttribute(k, '');
    else if (v !== false && v != null) e.setAttribute(k, v);
  }
  e.append(...children.filter((c) => c !== undefined && c !== null && c !== false));
  return e;
}

function row(text, tag, ...actions) {
  return el('li', {}, el('span', { class: 'grow' }, text, tag ? el('span', { class: 'tag', text: tag }) : undefined), ...actions);
}

function button(label, onClick, variant, name) {
  const b = el('ui-button', {}, el('button', { type: 'button', 'data-variant': variant, 'aria-label': name, text: label }));
  b.addEventListener('action', (e) => {
    e.detail.waitUntil(Promise.resolve().then(onClick).catch((err) => toast(err.message)));
  });
  return b;
}

function empty(list, text) {
  if (!list.children.length) list.append(el('li', { class: 'dim', text }));
}

const left = (unix) => {
  const s = Math.max(0, unix - Date.now() / 1000);
  return s < 3600 ? `${Math.max(1, Math.round(s / 60))} min` : s < 86400 ? `${Math.round(s / 3600)} h` : `${Math.round(s / 86400)} days`;
};

function scopeText(s) {
  const parts = [
    s.view_only ? 'Only watch' : 'Can use it',
    !s.files && 'no files',
    !s.clipboard && 'no clipboard',
    s.ask && 'asks you first',
    s.passkey && 'needs a passkey',
  ].filter(Boolean);
  return parts.join(', ');
}

function select(label, options, value, onChange) {
  const s = el('ui-select', { 'default-value': value },
    el('ui-select-trigger', {}, el('button', { type: 'button', 'aria-label': label }, el('ui-select-value'))),
    el('ui-select-content', { hidden: true }, ...options.map(([v, text]) => el('ui-select-item', { value: v }, text, el('ui-select-item-indicator')))),
  );
  s.addEventListener('valuechange', (e) => onChange(e.detail.value));
  return s;
}

const ellipsis = '<svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><circle cx="5" cy="12" r="1.8"/><circle cx="12" cy="12" r="1.8"/><circle cx="19" cy="12" r="1.8"/></svg>';

function menu(label, items, onAction) {
  const trigger = el('button', { type: 'button', 'aria-label': label });
  trigger.innerHTML = ellipsis;
  const m = el('ui-menu', {},
    el('ui-menu-trigger', {}, trigger),
    el('ui-menu-content', { hidden: true }, ...items.map(([value, text]) => el('ui-menu-item', { value }, text))),
  );
  m.addEventListener('action', (e) => onAction(e.detail.value));
  return m;
}

// A setting's row: its name and a line about it, then its control, joined by ui-field.
function field(label, description, control) {
  return el('ui-field', { class: 'setting' },
    el('div', { class: 'stack' }, el('ui-field-label', { text: label }), description ? el('ui-field-description', { text: description }) : undefined),
    control,
  );
}

function switchField(label, description, on, onChange) {
  const s = el('ui-switch', { 'default-checked': on }, el('ui-switch-thumb'));
  s.addEventListener('checkedchange', (e) => onChange(e.detail.value));
  return field(label, description, s);
}

// Draws a block again only when what it shows changed, so focus and open panels survive a refresh.
const drawn = new Map();
function draw(key, data, render) {
  const sig = JSON.stringify(data);
  if (drawn.get(key) === sig) return;
  drawn.set(key, sig);
  render();
}

// ---- Settings ----

const SECRET = new Set(['oidc-client-secret', 'ldap-bind-password', 'scim-token']);
const SSO = (k) => /^(oidc|ldap|posture|scim)-/.test(k);
const BASIC = {
  privacy: ['Privacy screen', "Blank this screen and block its keyboard and mouse while someone's connected."],
  'lid-awake': ['Stay awake with the lid closed', 'While on power, so you can still use it from a viewer.'],
  'keep-screens-on': ['Keep screens on', "Even when nobody's connected. Off: the screens sleep as usual, and stay on only while someone's viewing."],
  name: ['Name in the viewer', "Instead of this computer's name."],
};
const ADVANCED = {
  remote: ['Reach from anywhere', 'Links work from any network, end-to-end encrypted. Off: only this network and Tailscale.'],
  nearby: ['Show up on this network', 'Glass on other computers here lists this one. They still need your OK.'],
  'tailnet-members': ['Let everyone on my Tailscale network in', 'As guests, without a link. Off: only your own devices.'],
  'account-open': ['My passkey opens this computer', 'From the Glass app on your other devices.'],
  hevc: ['Sharper video (HEVC)', 'When every device watching supports it.'],
  record: ['Record every session', 'Saved as videos in the recordings folder.'],
  'recordings-dir': ['Recordings folder', ''],
  agents: ['AI agents may ask to connect', 'From your other devices. You still say yes to each.'],
  'agent-shell': ['My agents may run commands', 'Not just use the screen.'],
  'forward-ports': ['Web apps on this computer', 'Ports your devices may open through Glass, like 3000.'],
  relay: ['Your own relay', 'A server you run, instead of glassdesk.dev, for reaching from anywhere.'],
  'allowed-hosts': ['Other names for this computer', 'When you put it behind your own proxy.'],
  'allowed-origins': ['Other sites that may embed it', ''],
  bind: ['Listen on', '0.0.0.0: everywhere. tailscale: only your Tailscale network. Applies on restart.'],
};
const ACCENTS = [['', 'Blue'], ['#a78bfa', 'Purple'], ['#f472b6', 'Pink'], ['#fb923c', 'Orange'], ['#facc15', 'Yellow'], ['#4ade80', 'Green']];

const fromHelp = (help, key) => {
  const t = (help || key).replace(/^on\/off:\s*/, '');
  return t.charAt(0).toUpperCase() + t.slice(1);
};

async function save(key, value) {
  try {
    await api('settings', { method: 'PUT', body: { key, value } });
    toast('Saved.');
  } catch (e) {
    toast(e.message);
    drawn.clear();
    refresh();
  }
}

function settingControl(s, label, description) {
  if (s.value === 'on' || s.value === 'off') {
    return switchField(label, description, s.value === 'on', (on) => save(s.key, on ? 'on' : 'off'));
  }
  const secret = SECRET.has(s.key);
  const input = el('input', { value: secret ? '' : s.value, type: secret ? 'password' : 'text', placeholder: secret && s.value ? '(set)' : '', autocomplete: 'off' });
  input.addEventListener('change', () => {
    save(s.key, input.value.trim());
    if (secret) input.value = '';
  });
  return field(label, description, el('ui-input', {}, input));
}

function drawSettings(state) {
  const by = Object.fromEntries(state.settings.map((s) => [s.key, s]));
  const value = (k) => by[k]?.value;

  draw('settings', [value('ask-guests'), value('ask-everyone'), value('privacy'), value('lid-awake'), value('keep-screens-on'), value('name'), value('accent')], () => {
    const ask = value('ask-everyone') === 'on' ? 'everyone' : value('ask-guests') === 'on' ? 'guests' : 'never';
    const seg = el('ui-segmented-control', { 'default-value': ask },
      el('ui-segmented-control-indicator'),
      el('ui-segmented-control-item', { value: 'never', text: 'Never' }),
      el('ui-segmented-control-item', { value: 'guests', text: 'Guests' }),
      el('ui-segmented-control-item', { value: 'everyone', text: 'Everyone' }),
    );
    seg.addEventListener('valuechange', async (e) => {
      const v = e.detail.value;
      try {
        await api('settings', { method: 'PUT', body: { key: 'ask-everyone', value: v === 'everyone' ? 'on' : 'off' } });
        await api('settings', { method: 'PUT', body: { key: 'ask-guests', value: v === 'never' ? 'off' : 'on' } });
        toast('Saved.');
      } catch (err) {
        toast(err.message);
      }
    });
    const rows = [field('Ask before connecting', 'Guests are people with a link. Everyone includes your own devices.', seg)];
    for (const k of ['privacy', 'lid-awake', 'keep-screens-on', 'name']) if (by[k]) rows.push(settingControl(by[k], ...BASIC[k]));
    if (by.accent) {
      const options = [...ACCENTS];
      const cur = (value('accent') || '').toLowerCase();
      if (cur && !options.some(([v]) => v === cur)) options.push([cur, `Custom (${cur})`]);
      rows.push(field('Colour', 'The highlight in the viewer.', select('Colour', options, cur, (v) => save('accent', v))));
    }
    $('settings').replaceChildren(...rows);
  });

  const handled = new Set(['ask-guests', 'ask-everyone', 'accent', ...Object.keys(BASIC)]);
  const advanced = state.settings.filter((s) => !handled.has(s.key) && !SSO(s.key)
    && (s.key !== 'tailnet-members' || state.on_tailnet || s.value === 'on'));
  draw('advanced', [state.remote, advanced], () => {
    const rows = [switchField(...ADVANCED.remote, state.remote, (on) => save('remote', on ? 'on' : 'off'))];
    const known = advanced.filter((s) => ADVANCED[s.key]).sort((a, b) => Object.keys(ADVANCED).indexOf(a.key) - Object.keys(ADVANCED).indexOf(b.key));
    const other = advanced.filter((s) => !ADVANCED[s.key]);
    for (const s of known) rows.push(settingControl(s, ...ADVANCED[s.key]));
    for (const s of other) rows.push(settingControl(s, fromHelp(s.help, s.key), ''));
    $('advanced').replaceChildren(...rows);
  });

  const sso = state.settings.filter((s) => SSO(s.key));
  draw('sso', sso, () => {
    $('sso').replaceChildren(...sso.map((s) => settingControl(s, fromHelp(s.help, s.key), s.key)));
  });
}

// ---- Refresh ----

let refreshes = 0;
let state = null;
async function refresh() {
  const mine = ++refreshes;
  let next;
  try {
    next = await api('state');
    // One asked for since has newer news (it can answer first): only that one draws.
    if (mine !== refreshes) return;
  } catch (e) {
    if (e.status === 403) {
      $('denied').classList.remove('hidden');
      $('console').classList.add('hidden');
      return;
    }
    throw e;
  }
  state = next;
  $('denied').classList.add('hidden');
  $('console').classList.remove('hidden');
  $('title').textContent = state.name ? `Glass on ${state.name}` : 'Glass';
  $('version').textContent = `Version ${state.version}`;

  draw('viewers', state.viewers, () => {
    const viewers = $('viewers');
    viewers.replaceChildren(...state.viewers.map((v) => row(v.describe, '', button('Disconnect', async () => {
      await api('disconnect', { method: 'POST', body: { id: v.id } });
      refresh();
    }, 'destructive', `Disconnect ${v.describe}`))));
    empty(viewers, 'Nobody is connected.');
  });

  draw('pending', state.pending, () => {
    $('waiting').classList.toggle('hidden', !state.pending.length);
    $('pending').replaceChildren(...state.pending.map((p) => row(p.who, '', button('Allow', async () => {
      await api('decide', { method: 'POST', body: { id: p.id, allow: true } });
      refresh();
    }, 'solid', `Allow ${p.who}`), button('View only', async () => {
      await api('decide', { method: 'POST', body: { id: p.id, allow: true, view_only: true } });
      refresh();
    }, 'outline', `Let ${p.who} watch only`), button('Deny', async () => {
      await api('decide', { method: 'POST', body: { id: p.id, allow: false } });
      refresh();
    }, 'destructive', `Deny ${p.who}`))));
  });

  draw('passes', state.passes, () => {
    const names = state.passes.map((p) => p.device || 'A browser');
    const passes = $('passes');
    passes.replaceChildren(...state.passes.map((p, i) => {
      const name = names[i];
      const unique = names.filter((n) => n === name).length === 1 ? name : `${name} (${p.id})`;
      return row(unique, `${scopeText(p.scope)} · ${left(p.expires)} left`, button('Revoke', async () => {
        await api('revoke', { method: 'POST', body: { id: p.id } });
        toast('Revoked.');
        refresh();
      }, 'destructive', `Revoke ${unique}`));
    }));
    empty(passes, 'Nobody has a link right now.');
    $('cut-off').replaceChildren(...(state.passes.length ? [button('Cut off everyone', cutOffEveryone, 'destructive')] : []));
  });

  draw('link-options', state.on_tailnet, drawLinkOptions);
  drawSettings(state);
  draw('log', state.log.map((l) => l.describe), () => {
    $('log').textContent = state.log.map((l) => l.describe).join('\n') || 'No connections yet.';
  });
  loadMachines();
  loadRules();
}

// ---- Invite ----

const link = { control: 'use', duration: '24h', files: true, clipboard: true, ask: false, passkey: false, tailnetOnly: false };
$('link-control').addEventListener('valuechange', (e) => { link.control = e.detail.value; });
$('link-duration').addEventListener('valuechange', (e) => { link.duration = e.detail.value; });

function drawLinkOptions() {
  const opt = (key, label, description) => switchField(label, description, link[key], (on) => { link[key] = on; });
  $('link-options').replaceChildren(
    opt('files', 'Files', 'They can send files to this computer and take them off it.'),
    opt('clipboard', 'Clipboard', 'Copy and paste between their device and this one.'),
    opt('ask', 'Ask me each time', 'They wait until you say yes.'),
    opt('passkey', 'Require a passkey', 'Their device proves it is theirs with Face ID, Touch ID or a security key.'),
    ...(state?.on_tailnet ? [opt('tailnetOnly', 'Only on my Tailscale network', 'Off: the link works from any network.')] : []),
  );
}

$('link-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  try {
    const made = await api('link', {
      method: 'POST',
      body: {
        duration: link.duration,
        anywhere: !(state?.on_tailnet && link.tailnetOnly),
        scope: { view_only: link.control === 'watch', files: link.files, clipboard: link.clipboard, ask: link.ask, passkey: link.passkey },
      },
    });
    $('qr').innerHTML = made.qr;
    $('made-url').textContent = made.url;
    $('made-summary').textContent = made.summary;
    $('made-copy').replaceChildren(button('Copy link', async () => {
      await navigator.clipboard.writeText(made.url);
      toast('Link copied.');
    }, 'solid'));
    $('made').classList.remove('hidden');
    refresh();
  } catch (err) {
    toast(err.message);
  }
});

const confirmCutOff = createConfirm();
$('cut-off-all').controller = confirmCutOff.controller;

async function cutOffEveryone() {
  if (!(await confirmCutOff())) return;
  const r = await api('revoke', { method: 'POST', body: {} });
  toast(r.revoked === 1 ? 'Cut off 1 device.' : `Cut off ${r.revoked} devices.`);
  refresh();
}

// ---- Your computers ----

let groups = [];
async function saveGroups(next) {
  const saved = await api('groups', { method: 'PUT', body: { groups: next } });
  groups = saved.groups;
  drawn.delete('machines');
  await loadMachines();
}

const renameDialog = $('rename');
const renameInput = $('rename-form').elements.name;

async function renameGroup(name) {
  renameInput.value = name;
  const { returnValue } = await renameDialog.api.open();
  const to = renameInput.value.trim();
  if (returnValue === 'rename' && to && to !== name) {
    await saveGroups(groups.map((x) => (x.name === name ? { ...x, name: to } : x)));
    [...$('machines').querySelectorAll('[data-slot="menu-trigger"]')].find((b) => b.getAttribute('aria-label') === `Group ${to}`)?.focus();
  }
}

const confirmDelete = createConfirm();
$('delete-group').controller = confirmDelete.controller;
$('delete-group').addEventListener('payloadchange', (e) => {
  $('delete-group').querySelector('ui-alert-dialog-title').textContent = `Delete “${e.detail.value?.name}”?`;
});

async function deleteGroup(name) {
  if (await confirmDelete({ name })) await saveGroups(groups.filter((x) => x.name !== name));
}

async function loadMachines() {
  const { machines, groups: g } = await api('machines');
  groups = g;
  $('book').classList.toggle('hidden', !machines.length && !groups.length);
  draw('machines', [machines, groups], () => {
    const sections = [...groups.map((x) => x.name), null];
    const out = [];
    for (const name of sections) {
      const members = machines.filter((m) => (m.group ?? null) === name);
      if (name === null && !members.length) continue;
      const header = el('div', { class: 'group-head' }, el('h3', { text: name ?? 'Not in a group' }));
      if (name !== null) {
        header.append(menu(`Group ${name}`, [['rename', 'Rename…'], ['delete', 'Delete']], (action) => {
          (action === 'rename' ? renameGroup(name) : deleteGroup(name)).catch((e) => toast(e.message));
        }));
      }
      const list = el('ul', { class: 'rows' });
      for (const m of members) {
        const options = [['', 'No group'], ...groups.map((x) => [x.name, x.name])];
        const actions = [select(`Group for ${m.name}`, options, m.group ?? '', (value) => {
          const dns = m.dns.toLowerCase();
          saveGroups(groups.map((x) => ({
            ...x,
            machines: x.name === value ? [...x.machines.filter((d) => d !== dns), dns] : x.machines.filter((d) => d !== dns),
          }))).catch((e) => toast(e.message));
        })];
        if (m.online && !m.self) actions.push(el('ui-button', {}, el('a', { href: `https://${m.dns}/`, target: '_blank', rel: 'noopener', 'aria-label': `Open ${m.name}`, text: 'Open' })));
        if (!m.online && m.macs?.length) {
          actions.push(button('Wake', async () => {
            const r = await api('wake', { method: 'POST', body: { target: m.dns } });
            toast(`Wake-up sent (${r.sent}).`);
          }, undefined, `Wake ${m.name}`));
        }
        list.append(row(m.name, `${m.self ? 'This computer' : m.online ? 'Online' : 'Offline'} · ${m.os}`, ...actions));
      }
      empty(list, 'No computers in this group yet.');
      out.push(header, list);
    }
    $('machines').replaceChildren(...out);
  });
}

$('group-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const name = new FormData(e.target).get('name').trim();
  if (!name) return;
  try {
    await saveGroups([...groups, { name, machines: [] }]);
    e.target.reset();
  } catch (err) {
    toast(err.message);
  }
});

// ---- Access rules (acl.rs) ----

let rules = null;
let level = 'use';
$('acl-level').addEventListener('valuechange', (e) => { level = e.detail.value; });

async function loadRules() {
  const list = $('acl');
  try {
    rules = (await api('acl')).rules ?? [];
  } catch (e) {
    rules = null;
    drawn.delete('acl');
    list.replaceChildren(el('li', { class: 'dim', text: e.status === 404 ? 'Access rules are unavailable on this version of Glass.' : e.message }));
    $('acl-form').classList.add('hidden');
    return;
  }
  $('acl-form').classList.remove('hidden');
  draw('acl', rules, () => {
    list.replaceChildren(...rules.map((r, i) => row(r.match, scopeText({ files: true, clipboard: true, ...r.scope }), button('Remove', async () => {
      await saveRules(rules.filter((_, j) => j !== i));
    }, 'destructive', `Remove rule for ${r.match}`))));
    empty(list, 'No rules: single sign-on uses its default scope.');
  });
}

async function saveRules(next) {
  $('acl-error').classList.add('hidden');
  try {
    await api('acl', { method: 'PUT', body: { rules: next } });
  } catch (e) {
    $('acl-error').textContent = e.message;
    $('acl-error').classList.remove('hidden');
  }
  loadRules();
}

$('acl-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  if (!rules) return;
  const match = new FormData(e.target).get('match').trim();
  if (!match) return;
  await saveRules([...rules, { match, scope: { view_only: level === 'watch', files: true, clipboard: true, ask: level === 'ask', passkey: false } }]);
  e.target.reset();
});

refresh().catch((e) => toast(e.message));
// Who's connected changes on its own; keep it fresh while the page is open.
// Not while typing or while a list, menu or dialog is open: a redraw would throw it away.
setInterval(() => {
  const busy = document.activeElement?.matches?.('input, [role="combobox"]')
    || document.querySelector('[data-slot$="-trigger"][data-open]:not([data-slot="collapsible-trigger"]), [data-slot$="dialog-content"][data-open]');
  if (!document.hidden && !busy) refresh().catch(() => {});
}, 5000);
