// A shell on the host (owner only), in a panel over the remote screen. xterm.js loads the
// first time it's opened. Bytes travel base64 over the control stream ({t: 'term', op}).

import { onPress, setPressed } from './ui.js';

const $ = (id) => document.getElementById(id);

function toBase64(bytes) {
  let s = '';
  for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(s);
}

function fromBase64(text) {
  const s = atob(text);
  const out = new Uint8Array(s.length);
  for (let i = 0; i < s.length; i++) out[i] = s.charCodeAt(i);
  return out;
}

const HEIGHT_KEY = 'glass.terminalHeight';
const FULL_KEY = 'glass.terminalFull';
const MIN_HEIGHT = 160;

function stored(key) {
  try { return localStorage.getItem(key); } catch { return null; }
}
function store(key, value) {
  try { localStorage.setItem(key, value); } catch {}
}

export function createTerminal({ control, log = () => {}, toast = () => {} }) {
  const panel = $('terminal');
  const mount = $('terminal-screen');
  const button = $('btn-terminal');
  const encoder = new TextEncoder();
  let term;
  let fit;
  let loading;
  let running = false;
  let available = false;
  // Which shell is ours: an old one's output or exit can still be on its way when a new one opens.
  let shell = 0;
  let connected = true; // what's sent reaches the host

  async function load() {
    if (term) return;
    loading ??= (async () => {
      const css = document.createElement('link');
      css.rel = 'stylesheet';
      css.href = 'vendor/xterm.css';
      document.head.append(css);
      const [{ Terminal }, { FitAddon }] = await Promise.all([import('./vendor/xterm.mjs'), import('./vendor/addon-fit.mjs')]);
      term = new Terminal({
        cursorBlink: true,
        fontFamily: 'ui-monospace, "SF Mono", Menlo, Consolas, monospace',
        fontSize: 13,
        theme: { background: '#0b0c0e', foreground: '#f2f3f5', cursor: '#5cb2ff', selectionBackground: 'rgb(92 178 255 / 0.35)' },
      });
      fit = new FitAddon();
      term.loadAddon(fit);
      term.open(mount);
      term.onData((data) => {
        if (!running) {
          // After the shell exits, any key starts a new one.
          start();
          return;
        }
        control({ t: 'term', op: 'input', data: toBase64(encoder.encode(data)) });
      });
      term.onResize(({ cols, rows }) => running && control({ t: 'term', op: 'resize', cols, rows }));
      new ResizeObserver(() => !panel.classList.contains('hidden') && fit.fit()).observe(mount);
    })().catch((e) => {
      // Try again next time it's opened.
      loading = undefined;
      throw e;
    });
    await loading;
  }

  function start() {
    // Nothing would hear it: a shell opens on a key press once the session is back.
    if (!connected) {
      term.write('\r\n\x1b[2m[not connected]\x1b[0m\r\n');
      return;
    }
    running = true;
    shell++;
    control({ t: 'term', op: 'open', cols: term.cols, rows: term.rows, shell });
    log('info', 'terminal opened', { cols: term.cols, rows: term.rows });
  }

  async function open() {
    panel.classList.remove('hidden');
    setPressed(button, true);
    try {
      await load();
    } catch (e) {
      close();
      log('error', `terminal didn't load: ${e.message ?? e}`);
      toast({ text: "The terminal didn't load. Try again.", kind: 'error' });
      return;
    }
    // Closed while it loaded.
    if (panel.classList.contains('hidden')) return;
    fit.fit();
    if (!running) start();
    term.focus();
  }

  function close() {
    panel.classList.add('hidden');
    setPressed(button, false);
    term?.blur();
  }

  $('terminal-close').addEventListener('click', (e) => {
    e.preventDefault();
    close();
  });
  $('terminal-end').addEventListener('click', (e) => {
    e.preventDefault();
    if (running) control({ t: 'term', op: 'close' });
    running = false;
    term?.reset();
    close();
  });
  // Size: drag the top edge; full screen from the header button (or a double-click on it).
  const fullButton = $('terminal-full');
  const maxHeight = () => innerHeight - 20;
  function setHeight(px) {
    panel.style.setProperty('--term-height', `${Math.round(Math.max(MIN_HEIGHT, Math.min(px, maxHeight())))}px`);
  }
  function setFull(on) {
    panel.classList.toggle('full', on);
    setPressed(fullButton, on);
    fullButton.textContent = on ? 'Exit full screen' : 'Full screen';
    store(FULL_KEY, on ? '1' : '0');
  }
  const savedHeight = Number(stored(HEIGHT_KEY));
  if (savedHeight) setHeight(savedHeight);
  setFull(stored(FULL_KEY) === '1');
  onPress(fullButton, (on) => {
    setFull(on);
    term?.focus();
  });
  panel.querySelector('header').addEventListener('dblclick', (e) => {
    if (e.target.closest('button')) return;
    setFull(!panel.classList.contains('full'));
  });
  const grip = $('terminal-grip');
  grip.addEventListener('pointerdown', (e) => {
    e.preventDefault();
    grip.setPointerCapture(e.pointerId);
    panel.classList.add('resizing');
    // The panel is anchored at the bottom, so its height is the distance to the pointer.
    const bottom = panel.getBoundingClientRect().bottom;
    let frame = 0;
    let y = e.clientY;
    const move = (ev) => {
      y = ev.clientY;
      frame ||= requestAnimationFrame(() => {
        frame = 0;
        setHeight(bottom - y);
      });
    };
    const end = () => {
      cancelAnimationFrame(frame);
      setHeight(bottom - y);
      panel.classList.remove('resizing');
      store(HEIGHT_KEY, String(Math.round(panel.getBoundingClientRect().height)));
      grip.removeEventListener('pointermove', move);
      grip.removeEventListener('pointerup', end);
      grip.removeEventListener('pointercancel', end);
    };
    grip.addEventListener('pointermove', move);
    grip.addEventListener('pointerup', end);
    grip.addEventListener('pointercancel', end);
  });
  // Keyboard resizing for the separator.
  grip.tabIndex = 0;
  grip.addEventListener('keydown', (e) => {
    const step = e.shiftKey ? 80 : 20;
    const h = panel.getBoundingClientRect().height;
    if (e.key === 'ArrowUp') setHeight(h + step);
    else if (e.key === 'ArrowDown') setHeight(h - step);
    else return;
    e.preventDefault();
    store(HEIGHT_KEY, String(Math.round(panel.getBoundingClientRect().height)));
  });

  // Escape belongs to the shell (vim and friends); the close button ends the panel.
  panel.addEventListener('keydown', (e) => e.stopPropagation());
  panel.addEventListener('keyup', (e) => e.stopPropagation());

  return {
    toggle() {
      if (!available) return;
      if (panel.classList.contains('hidden')) open();
      else close();
    },
    /** Shown to the owner when the host has a terminal. */
    setAvailable(on) {
      available = on;
      button.classList.toggle('hidden', !on);
      if (!on) close();
    },
    /** A reconnect means a new session on the host: its old shell is gone. */
    reset() {
      if (running) term?.write('\r\n\x1b[2m[disconnected]\x1b[0m\r\n');
      running = false;
      connected = true;
    },
    /** The session is gone: `reset` says when there's a new one. */
    setConnected(on) {
      connected = on;
    },
    onMessage(msg) {
      if (!term) return;
      // (A host from before shells had numbers doesn't say.)
      if (msg.shell !== undefined && msg.shell !== shell) return;
      if (msg.op === 'output') term.write(fromBase64(msg.data));
      else if (msg.op === 'exit') {
        running = false;
        term.write(`\r\n\x1b[2m[exited${msg.code != null ? ` with ${msg.code}` : ''}; press a key for a new shell]\x1b[0m\r\n`);
      }
    },
  };
}
