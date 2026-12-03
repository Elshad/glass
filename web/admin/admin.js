// The owner's console: talks to /admin/api/* (owner-only; this page's cookie or a tailnet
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
  e.append(...children.filter((c) => c !== undefined && c !== null));
  return e;
}

function row(text, tag, ...actions) {
  return el('li', {}, el('span', { class: 'grow', text }), tag ? el('span', { class: 'tag', text: tag }) : undefined, ...actions);
}

function button(label, onClick, variant) {
  const b = el('ui-button', {}, el('button', { type: 'button', 'data-variant': variant, text: label }));
  b.addEventListener('action', (e) => {
    e.detail.waitUntil(Promise.resolve().then(onClick).catch((err) => toast(err.message)));
  });
  return b;
}

function empty(list, text) {
  if (!list.children.length) list.append(el('li', { class: 'dim', text }));
}

const ago = (unix) => {
  const s = Math.max(0, Date.now() / 1000 - unix);
  return s < 3600 ? `${Math.round(s / 60)} min` : s < 86400 ? `${Math.round(s / 3600)} h` : `${Math.round(s / 86400)} d`;
};

function scopeText(s) {
  const parts = [s.view_only && 'view only', !s.files && 'no files', !s.clipboard && 'no clipboard', s.ask && 'asks first', s.passkey && 'passkey'].filter(Boolean);
  return parts.length ? parts.join(', ') : 'full control';
}

function select(label, options, value, onChange) {
  const s = el('ui-select', { 'default-value': value },
    el('ui-select-trigger', {}, el('button', { 'aria-label': label }, el('ui-select-value'))),
    el('ui-select-content', { hidden: true }, ...options.map(([v, text]) => el('ui-select-item', { value: v }, text, el('ui-select-item-indicator')))),
  );
  s.addEventListener('valuechange', (e) => onChange(e.detail.value));
  return s;
}

const ellipsis = '<svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><circle cx="5" cy="12" r="1.8"/><circle cx="12" cy="12" r="1.8"/><circle cx="19" cy="12" r="1.8"/></svg>';

function menu(label, items, onAction) {
  const trigger = el('button', { 'aria-label': label });
  trigger.innerHTML = ellipsis;
  const m = el('ui-menu', {},
    el('ui-menu-trigger', {}, trigger),
    el('ui-menu-content', { hidden: true }, ...items.map(([value, text]) => el('ui-menu-item', { value }, text))),
  );
  m.addEventListener('action', (e) => onAction(e.detail.value));
  return m;
}

let refreshes = 0;
async function refresh() {
  const mine = ++refreshes;
  let state;
  try {
    state = await api('state');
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
  $('denied').classList.add('hidden');
  $('console').classList.remove('hidden');
  $('version').textContent = `Glass ${state.version}`;

  const viewers = $('viewers');
  viewers.replaceChildren(...state.viewers.map((v) => row(v.describe, '', button('Disconnect', async () => {
    await api('disconnect', { method: 'POST', body: { id: v.id } });
    refresh();
  }, 'destructive'))));
  empty(viewers, 'Nobody is connected.');

  const pending = $('pending');
  pending.replaceChildren(...state.pending.map((p) => row(p.who, '', button('Allow', async () => {
    await api('decide', { method: 'POST', body: { id: p.id, allow: true } });
    refresh();
  }, 'solid'), button('Deny', async () => {
    await api('decide', { method: 'POST', body: { id: p.id, allow: false } });
    refresh();
  }, 'destructive'))));
  empty(pending, 'Nobody is waiting.');

  const now = Date.now() / 1000;
  const passes = $('passes');
  passes.replaceChildren(...state.passes.map((p) => row(
    `${p.device || 'A browser'} · ${scopeText(p.scope)}`,
    `${p.id} · ${ago(2 * now - p.expires)} left`,
    button('Revoke', async () => {
      await api('revoke', { method: 'POST', body: { id: p.id } });
      toast('Revoked.');
      refresh();
    }, 'destructive'),
  )));
  empty(passes, 'No devices have link access.');

  const settings = $('settings');
  settings.replaceChildren(...state.settings.map((s) => {
    const save = async (value) => {
      try {
        const r = await api('settings', { method: 'PUT', body: { key: s.key, value } });
        toast(`${r.key} = ${r.value || '(empty)'}`);
      } catch (e) {
        toast(e.message);
        refresh();
      }
    };
    let control;
    if (s.value === 'on' || s.value === 'off') {
      control = el('ui-switch', { 'aria-label': s.key, 'default-checked': s.value === 'on' }, el('ui-switch-thumb'));
      control.addEventListener('checkedchange', (e) => save(e.detail.value ? 'on' : 'off'));
    } else {
      const secret = s.key === 'oidc-client-secret';
      const input = el('input', { 'aria-label': s.key, value: secret ? '' : s.value, placeholder: secret && s.value ? '(set)' : '' });
      input.addEventListener('change', () => save(input.value));
      control = el('ui-input', {}, input);
    }
    return el('tr', { title: s.help }, el('td', { class: 'key', text: s.key }), el('td', {}, control));
  }));

  $('log').textContent = state.log.map((l) => l.describe).join('\n') || 'No connections yet.';
  loadMachines();
  loadRules();
}

// ---- Links ----

$('link-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const f = new FormData(e.target);
  try {
    const made = await api('link', {
      method: 'POST',
      body: {
        duration: f.get('duration'),
        anywhere: f.has('anywhere'),
        scope: { view_only: f.has('view_only'), files: !f.has('no_files'), clipboard: !f.has('no_clipboard'), ask: f.has('ask'), passkey: f.has('passkey') },
      },
    });
    $('qr').innerHTML = made.qr;
    $('made-url').textContent = made.url;
    $('made-summary').textContent = made.summary;
    $('made').classList.remove('hidden');
    navigator.clipboard?.writeText(made.url).catch(() => {});
  } catch (err) {
    toast(err.message);
  }
});

// ---- Address book ----

let groups = [];
async function saveGroups(next) {
  const saved = await api('groups', { method: 'PUT', body: { groups: next } });
  groups = saved.groups;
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
  const box = $('machines');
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
      if (m.online && !m.self) actions.push(el('ui-button', {}, el('a', { href: `https://${m.dns}/`, target: '_blank', rel: 'noopener', text: 'Open' })));
      if (!m.online && m.macs?.length) {
        actions.push(button('Wake', async () => {
          const r = await api('wake', { method: 'POST', body: { target: m.dns } });
          toast(`Wake-up sent (${r.sent}).`);
        }));
      }
      list.append(row(m.name, `${m.self ? 'this computer' : m.online ? 'online' : 'offline'} · ${m.os}`, ...actions));
    }
    empty(list, 'No machines in this group yet.');
    out.push(header, list);
  }
  if (!machines.length) out.push(el('p', { class: 'dim', text: 'No tailnet machines found (is Tailscale running?).' }));
  box.replaceChildren(...out);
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
async function loadRules() {
  const list = $('acl');
  try {
    rules = (await api('acl')).rules ?? [];
  } catch (e) {
    rules = null;
    list.replaceChildren(el('li', { class: 'dim', text: e.status === 404 ? 'Access rules are unavailable on this version of Glass.' : e.message }));
    $('acl-form').classList.add('hidden');
    return;
  }
  $('acl-form').classList.remove('hidden');
  list.replaceChildren(...rules.map((r, i) => row(r.match, scopeText({ files: true, clipboard: true, ...r.scope }), button('Remove', async () => {
    await saveRules(rules.filter((_, j) => j !== i));
  }, 'destructive'))));
  empty(list, 'No rules: single sign-on uses its default scope.');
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
  const f = new FormData(e.target);
  const match = f.get('match').trim();
  if (!match) return;
  await saveRules([...rules, { match, scope: { view_only: f.has('view_only'), files: !f.has('no_files'), clipboard: true, ask: f.has('ask'), passkey: false } }]);
  e.target.reset();
});

refresh().catch((e) => toast(e.message));
// Who's connected changes on its own; keep it fresh while the page is open.
// Not while typing or while a list, menu or dialog is open: a redraw would throw it away.
setInterval(() => {
  const busy = document.activeElement?.matches?.('input, [role="combobox"]')
    || document.querySelector('[data-slot$="-trigger"][data-open], [data-slot$="dialog-content"][data-open]');
  if (!document.hidden && !busy) refresh().catch(() => {});
}, 5000);
