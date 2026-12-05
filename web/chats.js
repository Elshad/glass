// Chats with Claude Code on the host (owner only): the computer's own `claude`, signed in
// with its own account, run headless there. A chat belongs to the computer, so it goes
// on when this viewer leaves, and its questions (may it run this? edit that?) come here
// as cards. Messages travel over the control stream ({t: 'chats', op}).

import { onPress, setPressed } from './ui.js';

const $ = (id) => document.getElementById(id);

const MODES = [
  ['default', 'Ask before acting'],
  ['acceptEdits', 'Accept edits, ask for the rest'],
  ['plan', 'Plan only'],
  ['bypassPermissions', 'Full access (never asks)'],
];
const STATE_LABEL = { working: 'Working', asking: 'Needs you', idle: 'Ready', ended: 'Ended' };

function el(tag, className, text) {
  const e = document.createElement(tag);
  if (className) e.className = className;
  if (text != null) e.textContent = text;
  return e;
}
function button(text, className = '') {
  const b = el('button', className, text);
  b.type = 'button';
  return b;
}

const escapeHtml = (s) => s.replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);

/** Just enough Markdown for an agent's replies: code blocks, inline code, bold, headings. */
export function markdown(text) {
  const out = [];
  const parts = text.split(/^```[^\n]*\n([\s\S]*?)^```[ \t]*$/m);
  parts.forEach((part, i) => {
    if (i % 2) {
      out.push(`<pre><code>${escapeHtml(part.replace(/\n$/, ''))}</code></pre>`);
      return;
    }
    const html = escapeHtml(part)
      .replace(/`([^`\n]+)`/g, '<code>$1</code>')
      .replace(/\*\*([^*\n]+)\*\*/g, '<strong>$1</strong>')
      .replace(/^#{1,6} +(.+)$/gm, '<strong>$1</strong>')
      .replace(/^\n+|\n+$/g, '');
    if (html) out.push(`<p>${html}</p>`);
  });
  return out.join('');
}

function duration(ms) {
  if (ms == null) return '';
  const s = Math.round(ms / 1000);
  return s < 60 ? `${s}s` : `${Math.floor(s / 60)}m ${s % 60}s`;
}

/**
 * `prefs` keeps this browser's choices for the machine it's on (`get()`, `set(patch)`):
 * folder, permissions and model, and the panel and chat it had open.
 */
export function createChats({ control, toast = () => {}, openTerminal = () => {}, prefs = { get: () => ({}), set() {} } }) {
  const panel = $('chats');
  const body = $('chats-body');
  const title = $('chats-title');
  const back = $('chats-back');
  const stop = $('chats-stop');
  const form = $('chats-compose');
  const input = form.querySelector('textarea');
  const send = form.querySelector('button[type="submit"]');
  const toolbarButton = $('btn-chats');

  let available = false;
  let providers;
  let checking = false;
  let chats = [];
  let current; // the open chat's id
  let lastN = 0; // the last kept event shown
  let waiting; // events that came while its history was on its way
  let live; // the reply being written, as it streams
  let req = 0;
  let startReq; // the start we asked for, to open when it's started
  let reopen; // the chat this browser had open here, to open again once the list comes
  const tools = new Map(); // tool id -> its row
  const asks = new Map(); // request id -> its card

  const send$ = (msg) => control({ t: 'chats', ...msg });
  const claude = () => providers?.find((p) => p.id === 'claude');
  const chat = (id) => chats.find((c) => c.id === id);

  function setBadge() {
    const asking = chats.some((c) => c.state === 'asking');
    toolbarButton.classList.toggle('asking', asking);
  }

  function scrollDown(force) {
    const near = body.scrollHeight - body.scrollTop - body.clientHeight < 120;
    if (force || near) body.scrollTop = body.scrollHeight;
  }

  // ---- The list and a new chat ----

  function renderHome() {
    current = undefined;
    tools.clear();
    asks.clear();
    live = undefined;
    back.classList.add('hidden');
    stop.classList.add('hidden');
    title.textContent = 'Claude';
    input.placeholder = 'What should Claude do?';
    body.replaceChildren();
    body.classList.remove('log');

    const p = claude();
    const status = el('div', 'chats-provider');
    if (!p) {
      status.textContent = checking ? 'Checking Claude Code on this computer…' : '';
    } else if (!p.installed) {
      status.append(el('strong', '', 'Claude Code isn’t installed here.'), el('span', '', 'Install it on this computer, sign in, then check again.'));
    } else if (!p.signedIn) {
      const t = button('Open Terminal');
      t.addEventListener('click', () => openTerminal());
      status.append(el('strong', '', 'Claude Code can’t be used here yet.'), el('span', '', p.error ?? 'Run claude auth login in the Terminal, then check again.'), t);
    } else {
      status.classList.add('ok');
      const who = [p.plan, p.account].filter(Boolean).join(' · ');
      status.append(el('strong', '', `Claude Code ${p.version ?? ''}`.trim()), el('span', '', who ? `Uses this computer’s subscription: ${who}` : 'Signed in on this computer'));
    }
    if (p) {
      const again = button(checking ? 'Checking…' : 'Check again', 'link');
      again.disabled = checking;
      again.addEventListener('click', () => checkProviders(true));
      status.append(again);
    }
    body.append(status);

    const ready = Boolean(p?.installed && p?.signedIn);
    const opts = el('div', 'chats-options');
    const folder = el('label', 'chats-field');
    folder.append(el('span', '', 'Folder'));
    const cwd = el('input');
    cwd.id = 'chats-cwd';
    cwd.autocomplete = 'off';
    cwd.spellcheck = false;
    cwd.placeholder = '~ (home)';
    cwd.value = prefs.get().cwd ?? '';
    cwd.addEventListener('change', () => prefs.set({ cwd: cwd.value.trim() }));
    folder.append(cwd);
    const mode = el('label', 'chats-field');
    mode.append(el('span', '', 'Permissions'));
    const modeSelect = el('select');
    modeSelect.id = 'chats-mode';
    for (const [value, label] of MODES) modeSelect.append(new Option(label, value));
    modeSelect.value = prefs.get().mode ?? 'default';
    modeSelect.addEventListener('change', () => prefs.set({ mode: modeSelect.value }));
    mode.append(modeSelect);
    opts.append(folder, mode);
    if (p?.models?.length) {
      const model = el('label', 'chats-field');
      model.append(el('span', '', 'Model'));
      const modelSelect = el('select');
      modelSelect.id = 'chats-model';
      for (const m of p.models) modelSelect.append(new Option(m.name, m.value));
      const saved = prefs.get().model;
      if (saved && p.models.some((m) => m.value === saved)) modelSelect.value = saved;
      modelSelect.addEventListener('change', () => prefs.set({ model: modelSelect.value }));
      model.append(modelSelect);
      opts.append(model);
    }
    body.append(opts);
    input.disabled = send.disabled = !ready;

    if (chats.length) {
      body.append(el('h3', '', 'Chats on this computer'));
      const list = el('ol', 'chats-list');
      for (const c of chats) {
        const li = el('li');
        const open = button('');
        open.dataset.id = c.id;
        open.append(el('span', `state ${c.state}`, STATE_LABEL[c.state] ?? c.state), el('span', 'title', c.title), el('span', 'where', c.cwd));
        open.addEventListener('click', () => openChat(c.id));
        const close = button('×', 'close');
        close.title = 'Close this chat (ends Claude in it)';
        close.setAttribute('aria-label', `Close ${c.title}`);
        close.addEventListener('click', () => send$({ op: 'close', id: c.id }));
        li.append(open, close);
        list.append(li);
      }
      body.append(list);
    }
  }

  function checkProviders(refresh = false) {
    if (checking) return;
    checking = true;
    send$({ op: 'providers', refresh });
    if (!current) renderHome();
  }

  // ---- One chat ----

  function openChat(id) {
    current = id;
    prefs.set({ chat: { id, title: chat(id)?.title } });
    lastN = 0;
    waiting = [];
    tools.clear();
    asks.clear();
    live = undefined;
    const c = chat(id);
    title.textContent = c?.title ?? 'Chat';
    back.classList.remove('hidden');
    input.placeholder = 'Reply to Claude';
    input.disabled = send.disabled = false;
    body.replaceChildren(el('p', 'chats-note', 'Loading…'));
    body.classList.add('log');
    updateStop();
    send$({ op: 'history', id });
  }

  function updateStop() {
    const c = current && chat(current);
    stop.classList.toggle('hidden', !(c && (c.state === 'working' || c.state === 'asking')));
  }

  function render(e) {
    switch (e.kind) {
      case 'user': {
        const m = el('div', 'msg user');
        m.textContent = e.text;
        body.append(m);
        break;
      }
      case 'delta': {
        if (!live) {
          live = el('div', 'msg agent streaming');
          body.append(live);
        }
        live.textContent += e.text;
        break;
      }
      case 'text': {
        const m = live ?? el('div', 'msg agent');
        live = undefined;
        m.classList.remove('streaming');
        m.innerHTML = markdown(e.text);
        if (!m.isConnected) body.append(m);
        break;
      }
      case 'tool': {
        live?.remove();
        live = undefined;
        const row = el('details', 'tool');
        const summary = el('summary');
        summary.append(el('span', 'name', e.name), el('span', 'what', e.summary ?? ''));
        row.append(summary);
        if (e.tool) tools.set(e.tool, row);
        body.append(row);
        break;
      }
      case 'toolResult': {
        const row = tools.get(e.tool);
        if (!row) break;
        row.classList.add(e.error ? 'failed' : 'done');
        const pre = el('pre', '', e.text || '(no output)');
        row.append(pre);
        break;
      }
      case 'ask':
        body.append(askCard(e));
        break;
      case 'answered': {
        const card = asks.get(e.request);
        if (!card) break;
        card.classList.add('resolved');
        card.querySelector('.actions')?.replaceChildren(el('span', 'verdict', e.cancelled ? 'Withdrawn' : e.allow ? 'Allowed' : 'Denied'));
        break;
      }
      case 'result': {
        live = undefined;
        const bits = [e.ok ? 'Done' : `Stopped: ${e.error ?? 'error'}`, duration(e.ms)];
        body.append(el('p', `chats-note ${e.ok ? '' : 'bad'}`, bits.filter(Boolean).join(' · ')));
        break;
      }
      case 'init': {
        const mode = MODES.find(([v]) => v === e.mode)?.[1];
        body.append(el('p', 'chats-note', ['Claude Code', e.model, e.cwd, mode].filter(Boolean).join(' · ')));
        break;
      }
      case 'note':
        body.append(el('p', 'chats-note', e.text));
        break;
      case 'error':
        live = undefined;
        body.append(el('p', 'chats-note bad', e.text));
        break;
    }
  }

  function askCard(e) {
    const card = el('div', 'ask');
    asks.set(e.request, card);
    card.append(el('strong', '', e.name === 'AskUserQuestion' ? 'Claude has a question' : `Allow ${e.name}?`));
    if (e.title && e.name !== 'AskUserQuestion') card.append(el('p', '', e.title));
    const id = current;
    const answer = (allow, extra = {}) => send$({ op: 'answer', id, request: e.request, allow, ...extra });
    const actions = el('div', 'actions');

    if (e.name === 'AskUserQuestion' && Array.isArray(e.input?.questions)) {
      const picks = {};
      for (const q of e.input.questions) {
        const group = el('fieldset');
        group.append(el('legend', '', q.question));
        for (const o of q.options ?? []) {
          const b = button(o.label, 'choice');
          if (o.description) b.title = o.description;
          b.addEventListener('click', () => {
            picks[q.question] = o.label;
            for (const other of group.querySelectorAll('.choice')) other.setAttribute('aria-pressed', String(other === b));
          });
          group.append(b);
        }
        card.append(group);
      }
      const ok = button('Answer', 'primary');
      ok.addEventListener('click', () => answer(true, { answers: picks }));
      const skip = button('Skip');
      skip.addEventListener('click', () => answer(false));
      actions.append(ok, skip);
    } else {
      const detail = describe(e);
      if (detail) card.append(detail);
      const allow = button('Allow', 'primary');
      allow.addEventListener('click', () => answer(true));
      const deny = button('Deny');
      const note = el('input');
      note.placeholder = 'Or say what to do instead';
      note.addEventListener('keydown', (k) => {
        if (k.key === 'Enter') answer(false, { note: note.value });
      });
      deny.addEventListener('click', () => answer(false, { note: note.value }));
      actions.append(allow, deny, note);
    }
    card.append(actions);
    return card;
  }

  /** What it wants to do, in full: the command, or the edit. */
  function describe(e) {
    const i = e.input ?? {};
    if (e.name === 'Bash' && i.command) return el('pre', '', i.command);
    if ((e.name === 'Edit' || e.name === 'MultiEdit') && i.file_path) {
      const box = el('div', 'edit');
      box.append(el('code', '', e.summary));
      const edits = i.edits ?? [i];
      for (const ed of edits.slice(0, 5)) {
        if (ed.old_string) box.append(el('pre', 'old', ed.old_string));
        if (ed.new_string != null) box.append(el('pre', 'new', ed.new_string));
      }
      return box;
    }
    if (e.name === 'Write' && i.file_path) {
      const box = el('div', 'edit');
      box.append(el('code', '', e.summary), el('pre', 'new', i.content ?? ''));
      return box;
    }
    if (e.name === 'ExitPlanMode' && i.plan) {
      const p = el('div', 'msg agent');
      p.innerHTML = markdown(i.plan);
      return p;
    }
    return e.summary ? el('code', '', e.summary) : null;
  }

  function onEvent(id, e) {
    if (id !== current) return;
    if (waiting) {
      waiting.push(e);
      return;
    }
    if (e.n != null) {
      if (e.n <= lastN) return;
      lastN = e.n;
    }
    render(e);
    scrollDown(e.kind === 'user');
  }

  function onHistory(id, events) {
    if (id !== current) return;
    body.replaceChildren();
    tools.clear();
    asks.clear();
    live = undefined;
    lastN = 0;
    for (const e of events) {
      render(e);
      lastN = e.n ?? lastN;
    }
    // Answered questions already say so; open ones keep their buttons.
    const later = waiting ?? [];
    waiting = undefined;
    for (const e of later) onEvent(id, e);
    if (!events.length && !later.length) body.append(el('p', 'chats-note', 'Nothing here yet.'));
    scrollDown(true);
  }

  // ---- Composer ----

  form.addEventListener('submit', (e) => {
    e.preventDefault();
    const text = input.value.trim();
    if (!text) return;
    if (current) {
      send$({ op: 'send', id: current, text });
    } else {
      startReq = ++req;
      send$({
        op: 'start',
        provider: 'claude',
        cwd: $('chats-cwd')?.value.trim() ?? '',
        mode: $('chats-mode')?.value,
        model: $('chats-model')?.value,
        text,
        req: startReq,
      });
    }
    input.value = '';
    input.style.height = '';
  });
  input.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      form.requestSubmit();
    }
  });
  input.addEventListener('input', () => {
    input.style.height = '';
    input.style.height = `${Math.min(input.scrollHeight, 160)}px`;
  });

  back.addEventListener('click', () => {
    prefs.set({ chat: undefined });
    renderHome();
  });
  stop.addEventListener('click', () => current && send$({ op: 'interrupt', id: current }));
  $('chats-close').addEventListener('click', () => close());

  // Typing here is for Claude, not the remote desktop.
  panel.addEventListener('keydown', (e) => e.stopPropagation());
  panel.addEventListener('keyup', (e) => e.stopPropagation());

  /** `focus`: not when it reopens by itself (on a tablet that would raise the keyboard). */
  function open(focus = true) {
    panel.classList.remove('hidden');
    setPressed(toolbarButton, true);
    prefs.set({ open: true });
    if (!current) {
      if (!providers) checkProviders();
      else renderHome();
    }
    if (focus) input.focus({ preventScroll: true });
  }
  function close() {
    if (!panel.classList.contains('hidden')) prefs.set({ open: false });
    panel.classList.add('hidden');
    setPressed(toolbarButton, false);
  }
  onPress(toolbarButton, () => (panel.classList.contains('hidden') ? open() : close()));

  return {
    setAvailable(on) {
      available = on;
      toolbarButton.classList.toggle('hidden', !on);
      if (!on) {
        panel.classList.add('hidden');
        setPressed(toolbarButton, false);
      }
    },
    /**
     * A new session, maybe on another machine: start over as this browser left that one
     * (the panel open or not, and which chat). The host sends the list next.
     */
    reset() {
      current = undefined;
      chats = [];
      providers = undefined;
      checking = false;
      if (!available) return;
      const saved = prefs.get();
      reopen = saved.chat;
      if (saved.open) open(false);
      else panel.classList.add('hidden');
    },
    onMessage(msg) {
      switch (msg.op) {
        case 'providers':
          providers = msg.providers;
          checking = false;
          if (!current && !panel.classList.contains('hidden')) renderHome();
          break;
        case 'list':
          chats = msg.chats;
          setBadge();
          if (reopen) {
            // The same chat: numbers start over when Glass restarts.
            const again = chat(reopen.id);
            const id = again && (!reopen.title || again.title === reopen.title) ? again.id : undefined;
            reopen = undefined;
            if (id != null) {
              openChat(id);
              break;
            }
            prefs.set({ chat: undefined });
          }
          updateStop();
          if (current && !chat(current)) renderHome();
          else if (current) title.textContent = chat(current).title;
          else if (!panel.classList.contains('hidden')) renderHome();
          break;
        case 'started':
          if (msg.req != null && msg.req === startReq) {
            startReq = undefined;
            openChat(msg.id);
          }
          break;
        case 'event':
          onEvent(msg.id, msg.event);
          if (msg.event.kind === 'ask' && (msg.id !== current || panel.classList.contains('hidden'))) {
            toast({ text: `Claude is asking: ${chat(msg.id)?.title ?? 'a chat'}` });
          }
          break;
        case 'history':
          onHistory(msg.id, msg.events);
          break;
        case 'resync':
          if (current) openChat(current);
          send$({ op: 'list' });
          break;
      }
    },
  };
}
