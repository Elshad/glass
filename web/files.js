// The file browser (owner only): the computer's folders in a sheet over the screen.
// Browse, preview, download (or drag a file out; folders come as a zip), upload into the
// folder you're in, make folders, rename and move to the Trash. Long folders are
// virtualized: only the rows in view exist, positioned from a fixed row height, so
// scrolling never reads layout.

import { droppedFiles } from './device.js';
import { confirm } from './vendor/ui-sdk/web/alert-dialog.js';
import { onPress, setPressed } from './ui.js';
import './vendor/ui-sdk/web/dialog.js';
import './vendor/ui-sdk/web/input.js';
import './vendor/ui-sdk/web/button.js';

const VIEW_KEY = 'glass.filesView'; // 'list' or 'grid'
const ROW = 48; // list row height (px)
const TILE_W = 116; // grid tile width and height (px)
const TILE_H = 128;
const OVERSCAN = 6; // rows rendered beyond the visible ones
const MAX_THUMB_REQUESTS = 4; // previews asked for at once

const QUICK = [
  ['Home', ''],
  ['Desktop', 'Desktop'],
  ['Documents', 'Documents'],
  ['Downloads', 'Downloads'],
];

const ICONS = {
  folder: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>',
  file: '<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"/><path d="M14 3v5h5"/>',
  image: '<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="9" cy="10" r="1.6"/><path d="m21 16-5-5-9 9"/>',
  pdf: '<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"/><path d="M14 3v5h5M8.5 15h7M8.5 12h4"/>',
  video: '<rect x="3" y="5" width="13" height="14" rx="2"/><path d="m16 10 5-3v10l-5-3"/>',
  audio: '<path d="M9 18V6l11-2v12"/><circle cx="6" cy="18" r="3"/><circle cx="17" cy="16" r="3"/>',
  text: '<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"/><path d="M14 3v5h5M8.5 13h7M8.5 16.5h7M8.5 9.5h2"/>',
  archive: '<rect x="3" y="4" width="18" height="5" rx="1"/><path d="M5 9v10a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V9M10 13h4"/>',
  app: '<rect x="4" y="4" width="16" height="16" rx="4"/><path d="M9 15.5 12 8l3 7.5M10 13h4"/>',
};
const svg = (paths, cls = 'icon') =>
  `<svg class="${cls}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${paths}</svg>`;
const iconFor = (e) => svg(e.dir ? ICONS.folder : ICONS[e.kind] ?? ICONS.file, `icon kind-${e.dir ? 'folder' : e.kind || 'file'}`);
const PREVIEWABLE = new Set(['image', 'pdf', 'video']);

function storage(fn) {
  try { return fn(localStorage); } catch { return undefined; }
}

function formatSize(n) {
  if (n < 1024) return `${n} B`;
  if (n < 1024 ** 2) return `${Math.round(n / 1024)} KB`;
  if (n < 1024 ** 3) return `${(n / 1024 ** 2).toFixed(1)} MB`;
  return `${(n / 1024 ** 3).toFixed(2)} GB`;
}
const dateFormat = new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric', year: 'numeric' });
const timeFormat = new Intl.DateTimeFormat(undefined, { hour: 'numeric', minute: '2-digit' });
function formatDate(unix) {
  if (!unix) return '';
  const d = new Date(unix * 1000);
  return d.toDateString() === new Date().toDateString() ? `Today ${timeFormat.format(d)}` : dateFormat.format(d);
}
const join = (dir, name) => (dir ? `${dir}/${name}` : name);

/**
 * Previews asked of the host, a few at a time. `get`: a data URL, null (it has none) or
 * undefined (not known yet). Answers don't outlive the session they were asked in.
 */
export function thumbRequests(send) {
  const known = new Map();
  const queue = [];
  let inFlight = 0;
  function pump() {
    while (inFlight < MAX_THUMB_REQUESTS && queue.length) {
      const p = queue.shift();
      known.set(p, undefined);
      inFlight++;
      send(p);
    }
  }
  return {
    get: (p) => known.get(p),
    ask(p) {
      if (known.has(p) || queue.includes(p)) return;
      queue.push(p);
      pump();
    },
    answered(p, data) {
      inFlight = Math.max(0, inFlight - 1);
      known.set(p, data ?? null);
      pump();
    },
    reset() {
      known.clear();
      queue.length = 0;
      inFlight = 0;
    },
  };
}

/**
 * Folder listings asked of the host. They can answer out of order, so the one asked for last
 * is the one that counts, by its id. A listing with no id (a change in the folder prompted it,
 * or the host is too old to echo one) goes by its path: one that comes back under another
 * name (the host tidies paths) is still taken once nothing else is on its way.
 */
export function folderRequests() {
  let asked = 0; // answers still to come
  let wanted = '';
  let answered = true;
  let lastReq = 0;
  return {
    get loading() { return asked > 0; },
    /** Going to `path`: the request's id. */
    go(path) {
      wanted = path;
      answered = false;
      asked++;
      return ++lastReq;
    },
    /** A change in the folder, which the host answers by listing it again. */
    changed() {
      asked++;
    },
    /** A listing came: whether to show it. */
    reply(path, req) {
      asked = Math.max(0, asked - 1);
      if (req !== undefined ? req !== lastReq : path !== wanted && (answered || asked)) return false;
      wanted = path;
      answered = true;
      return true;
    },
    /** It couldn't go there: `path` is the folder shown, whose listings count again. */
    stay(path) {
      wanted = path;
      answered = true;
    },
    reset(path = wanted) {
      asked = 0;
      wanted = path;
      answered = true;
    },
  };
}

export function createFiles({ control, toast, upload, download, rawUrl, log }) {
  const button = document.getElementById('btn-files');
  let trashName = 'Trash';
  const dialog = document.createElement('ui-dialog');
  dialog.id = 'files-dialog';
  dialog.setAttribute('modal', 'false');
  dialog.setAttribute('close-on-outside-press', '');
  const sheet = document.createElement('ui-dialog-content');
  sheet.id = 'files';
  sheet.className = 'glass';
  sheet.hidden = true;
  sheet.setAttribute('aria-label', 'Files');
  sheet.setAttribute('initial-focus', '.scroll');
  sheet.innerHTML = `
    <header>
      <nav class="crumbs" aria-label="Folder"></nav>
      <ui-button><button type="button" class="act mkdir" title="New folder" aria-label="New folder">${svg('<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM12 10.5v5M9.5 13h5"/>')}</button></ui-button>
      <ui-toggle><button type="button" class="act view" title="Grid view" aria-label="Grid view">${svg('<rect x="4" y="4" width="7" height="7" rx="1.5"/><rect x="13" y="4" width="7" height="7" rx="1.5"/><rect x="4" y="13" width="7" height="7" rx="1.5"/><rect x="13" y="13" width="7" height="7" rx="1.5"/>')}</button></ui-toggle>
      <ui-dialog-close><button type="button" class="close" title="Close" aria-label="Close">${svg('<path d="M6 6l12 12M18 6 6 18"/>')}</button></ui-dialog-close>
    </header>
    <div class="bar">
      <div class="quick" role="group" aria-label="Places"></div>
      <label class="search">${svg('<circle cx="11" cy="11" r="6.5"/><path d="m20 20-4.2-4.2"/>')}<ui-input><input type="search" placeholder="Filter" aria-label="Filter this folder" autocomplete="off" spellcheck="false"></ui-input></label>
      <ui-button><button type="button" class="act upload" title="Upload here">${svg('<path d="M12 16V4M7 9l5-5 5 5M4 16v3a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-3"/>')}<span>Upload</span></button></ui-button>
    </div>
    <div class="scroll" tabindex="0" role="listbox" aria-label="Files"><div class="spacer"></div><p class="empty hidden"></p></div>
    <form class="prompt hidden"><label for="files-name"></label><ui-input><input id="files-name" autocomplete="off" spellcheck="false" required></ui-input><ui-button><button type="submit">OK</button></ui-button><ui-button><button type="button" class="cancel">Cancel</button></ui-button></form>
    <footer>
      <span class="status"></span>
      <span class="actions">
        <ui-button><button type="button" class="act rename" disabled>Rename</button></ui-button>
        <ui-button><button type="button" class="act trash" disabled>Move to Trash</button></ui-button>
        <ui-button><button type="button" class="act zip hidden" title="Download this folder as a zip">Download</button></ui-button>
        <ui-button><button type="button" class="act open primary" disabled>Download</button></ui-button>
      </span>
    </footer>
    <div class="drop hidden">${svg('<path d="M12 16V4M7 9l5-5 5 5M4 16v3a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-3"/>')}<span></span></div>
    <input type="file" multiple class="hidden picker">`;
  dialog.append(sheet);
  document.body.append(dialog);
  const $ = (sel) => sheet.querySelector(sel);
  const crumbs = $('.crumbs');
  const quick = $('.quick');
  const search = $('.search input');
  const scroll = $('.scroll');
  const spacer = $('.spacer');
  const empty = $('.empty');
  const prompt = $('.prompt');
  const promptLabel = prompt.querySelector('label');
  const promptInput = prompt.querySelector('input');
  const status = $('.status');
  const openButton = $('.open');
  const zipButton = $('.zip');
  const renameButton = $('.rename');
  const trashButton = $('.trash');
  const viewButton = $('.view');
  const drop = $('.drop');
  const picker = $('.picker');

  let available = false;
  let path = ''; // the folder shown, relative to home
  let entries = [];
  let shown = []; // entries after the filter
  let selected = -1; // index into `shown`
  let ticket = '';
  let hostShown; // whose folders these are
  const folders = folderRequests();
  let view = storage((s) => s.getItem(VIEW_KEY)) === 'grid' ? 'grid' : 'list';
  let size = [0, 0]; // the scroll box, from ResizeObserver
  let promptAction;
  const thumbs = thumbRequests((path) => control({ t: 'filesThumb', path }));
  const rows = new Map(); // index -> element (rendered rows only)

  for (const [label, p] of QUICK) {
    const b = document.createElement('button');
    b.type = 'button';
    b.textContent = label;
    b.dataset.path = p;
    b.addEventListener('click', () => go(p));
    quick.append(b);
  }

  // ---- Open, close, navigate ----

  const isOpen = () => dialog.open;
  dialog.addEventListener('openchange', (e) => {
    if (e.detail.value) go(path);
    else closePrompt();
  });

  function go(p) {
    const req = folders.go(p);
    status.textContent = 'Loading…';
    control({ t: 'filesList', path: p, req });
  }

  function renderCrumbs() {
    const parts = path ? path.split('/') : [];
    const items = [['Home', '']].concat(parts.map((name, i) => [name, parts.slice(0, i + 1).join('/')]));
    crumbs.replaceChildren(...items.flatMap(([name, p], i) => {
      const b = document.createElement('button');
      b.type = 'button';
      b.textContent = name;
      if (i === items.length - 1) b.setAttribute('aria-current', 'page');
      b.addEventListener('click', () => go(p));
      return i ? [Object.assign(document.createElement('span'), { className: 'sep', textContent: '›' }), b] : [b];
    }));
    for (const b of quick.children) b.classList.toggle('on', b.dataset.path === path);
  }

  // ---- The list: virtualized ----

  const perRow = () => (view === 'grid' ? Math.max(1, Math.floor(size[0] / TILE_W)) : 1);
  const rowHeight = () => (view === 'grid' ? TILE_H : ROW);

  function applyFilter() {
    const q = search.value.trim().toLowerCase();
    shown = q ? entries.filter((e) => e.name.toLowerCase().includes(q)) : entries;
    selected = shown.length ? Math.min(Math.max(selected, 0), shown.length - 1) : -1;
    for (const el of rows.values()) el.remove();
    rows.clear();
    spacer.style.height = `${Math.ceil(shown.length / perRow()) * rowHeight()}px`;
    empty.classList.toggle('hidden', shown.length > 0 || folders.loading);
    empty.textContent = q ? `Nothing here matches “${search.value.trim()}”.` : 'This folder is empty. Drop files here to upload them.';
    render();
    updateFooter();
  }

  let frame;
  function render() {
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(draw);
  }
  function draw() {
    const cols = perRow();
    const h = rowHeight();
    const top = scroll.scrollTop;
    const first = Math.max(0, Math.floor(top / h) - OVERSCAN) * cols;
    const last = Math.min(shown.length, (Math.ceil((top + size[1]) / h) + OVERSCAN) * cols);
    for (const [i, el] of rows) {
      if (i < first || i >= last) {
        el.remove();
        rows.delete(i);
      }
    }
    for (let i = first; i < last; i++) {
      let el = rows.get(i);
      if (!el) {
        el = row(shown[i], i);
        rows.set(i, el);
        spacer.append(el);
      }
      const x = view === 'grid' ? (i % cols) * TILE_W : 0;
      const y = Math.floor(i / cols) * h;
      el.style.transform = `translate(${x}px, ${y}px)`;
      el.classList.toggle('selected', i === selected);
      el.setAttribute('aria-selected', String(i === selected));
    }
  }

  function row(e, i) {
    const el = document.createElement('div');
    el.className = 'item';
    el.setAttribute('role', 'option');
    el.dataset.i = String(i);
    const full = join(path, e.name);
    const thumb = thumbs.get(full);
    const pic = thumb ? `<img class="thumb" src="${thumb}" alt="" draggable="false">` : iconFor(e);
    const meta = e.dir ? 'Folder' : [formatSize(e.size), formatDate(e.modified)].filter(Boolean).join(' · ');
    el.innerHTML = `<span class="pic">${pic}</span><span class="name"></span><span class="meta"></span>`;
    el.querySelector('.name').textContent = e.name;
    el.querySelector('.meta').textContent = meta;
    el.title = e.name;
    if (!e.dir && thumb === undefined && PREVIEWABLE.has(e.kind)) thumbs.ask(full);
    // Drag a file (or a folder, as a zip) out onto this device's desktop (Chromium, from
    // the computer's own page).
    const url = rawUrl(ticket, full);
    if (url) {
      el.draggable = true;
      el.addEventListener('dragstart', (ev) => {
        ev.dataTransfer.setData('DownloadURL', e.dir ? `application/zip:${e.name}.zip:${url}` : `application/octet-stream:${e.name}:${url}`);
        ev.dataTransfer.effectAllowed = 'copy';
      });
    }
    return el;
  }

  // Clicks: select (or open on touch / double-click).
  spacer.addEventListener('click', (ev) => {
    const el = ev.target.closest('.item');
    if (!el) return;
    const i = Number(el.dataset.i);
    const touch = matchMedia('(hover: none)').matches;
    if (touch && shown[i]?.dir) return open(i);
    select(i);
  });
  spacer.addEventListener('dblclick', (ev) => {
    const el = ev.target.closest('.item');
    if (el) open(Number(el.dataset.i));
  });
  scroll.addEventListener('scroll', render, { passive: true });
  new ResizeObserver(([entry]) => {
    const was = perRow();
    size = [entry.contentRect.width, entry.contentRect.height];
    if (perRow() !== was) applyFilter();
    else render();
  }).observe(scroll);

  function select(i) {
    selected = i;
    render();
    updateFooter();
  }

  function open(i) {
    const e = shown[i];
    if (!e) return;
    const full = join(path, e.name);
    if (e.dir) {
      search.value = '';
      go(full);
      return;
    }
    fetchFile(e, full);
  }

  // Folders (and Mac apps, which are folders) come zipped by the host.
  function fetchFile(e, full) {
    const url = rawUrl(ticket, full);
    if (url) download(url, e.dir ? `${e.name}.zip` : e.kind === 'app' ? '' : e.name);
    else {
      control({ t: 'filesFetch', path: full });
      toast({ text: `Getting ${e.name}${e.dir ? ' as a zip' : ''}…`, icon: 'file', timeout: 2500 });
    }
    log('info', 'file browser: download', { size: e.size, folder: e.dir });
  }

  function updateFooter() {
    const e = shown[selected];
    openButton.disabled = renameButton.disabled = trashButton.disabled = !e;
    openButton.textContent = e?.dir ? 'Open' : 'Download';
    zipButton.classList.toggle('hidden', !e?.dir);
    const count = `${shown.length} item${shown.length === 1 ? '' : 's'}`;
    status.textContent = folders.loading ? 'Loading…' : e ? `${e.name}${e.dir ? '' : ` · ${formatSize(e.size)}`}` : count;
  }

  openButton.addEventListener('click', () => open(selected));
  zipButton.addEventListener('click', () => {
    const e = shown[selected];
    if (e?.dir) fetchFile(e, join(path, e.name));
  });
  renameButton.addEventListener('click', () => {
    const e = shown[selected];
    if (!e) return;
    askName('Rename to', e.name, (name) => {
      if (name === e.name) return;
      folders.changed();
      control({ t: 'filesRename', path: join(path, e.name), name });
    });
  });
  trashButton.addEventListener('click', async () => {
    const e = shown[selected];
    if (!e || !(await confirm({ title: `Move “${e.name}” to the ${trashName}?`, confirmLabel: `Move to ${trashName}`, cancelLabel: 'Cancel' }))) return;
    folders.changed();
    control({ t: 'filesTrash', path: join(path, e.name) });
  });
  $('.mkdir').addEventListener('click', () => askName('New folder', 'untitled folder', (name) => {
    folders.changed();
    control({ t: 'filesMkdir', path, name });
  }));
  onPress(viewButton, () => {
    view = view === 'grid' ? 'list' : 'grid';
    storage((s) => s.setItem(VIEW_KEY, view));
    setView();
    applyFilter();
  });
  function setView() {
    sheet.dataset.view = view;
    setPressed(viewButton, view === 'grid');
  }
  setView();

  // ---- Naming (rename, new folder) ----

  function askName(label, value, done) {
    promptLabel.textContent = label;
    promptInput.value = value;
    promptAction = done;
    prompt.classList.remove('hidden');
    promptInput.focus();
    // Select the name without its extension, like Finder.
    const dot = value.lastIndexOf('.');
    promptInput.setSelectionRange(0, dot > 0 ? dot : value.length);
  }
  function closePrompt() {
    prompt.classList.add('hidden');
    promptAction = undefined;
  }
  prompt.addEventListener('submit', (e) => {
    e.preventDefault();
    const name = promptInput.value.trim();
    const action = promptAction;
    closePrompt();
    if (name && action) action(name);
    scroll.focus({ preventScroll: true });
  });
  prompt.querySelector('.cancel').addEventListener('click', () => {
    closePrompt();
    scroll.focus({ preventScroll: true });
  });

  // ---- Uploading into this folder ----

  $('.upload').addEventListener('click', () => picker.click());
  picker.addEventListener('change', () => {
    if (picker.files.length) send([...picker.files]);
    picker.value = '';
  });
  function send(files) {
    upload(files, path);
    toast({ text: `Uploading ${files.length === 1 ? files[0].name : `${files.length} files`} to ${path || 'Home'}`, icon: 'file', timeout: 2500 });
  }
  let dragDepth = 0;
  sheet.addEventListener('dragenter', (e) => {
    if (![...(e.dataTransfer?.types ?? [])].includes('Files')) return;
    dragDepth++;
    drop.querySelector('span').textContent = `Drop to upload to ${path ? path.split('/').pop() : 'Home'}`;
    drop.classList.remove('hidden');
  });
  sheet.addEventListener('dragleave', () => {
    if (--dragDepth <= 0) {
      dragDepth = 0;
      drop.classList.add('hidden');
    }
  });
  sheet.addEventListener('dragover', (e) => {
    e.preventDefault();
    e.stopPropagation();
  });
  sheet.addEventListener('drop', async (e) => {
    e.preventDefault();
    e.stopPropagation(); // not also to Downloads (the page-wide drop)
    dragDepth = 0;
    drop.classList.add('hidden');
    const files = await droppedFiles(e.dataTransfer).catch(() => [...(e.dataTransfer?.files ?? [])]);
    if (files.length) send(files);
  });

  // ---- Keyboard: arrows, Enter, Backspace (up), Delete (Trash), F2 (rename) ----

  function up() {
    if (!path) return;
    go(path.includes('/') ? path.slice(0, path.lastIndexOf('/')) : '');
  }
  // Escape closes the name prompt, then clears the filter, before it closes the sheet. In the
  // capture phase, so the dialog doesn't hear the ones that don't close it.
  sheet.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape') return;
    if (e.target === promptInput) closePrompt();
    else if (search.value) {
      search.value = '';
      applyFilter();
    } else return;
    e.preventDefault();
    e.stopPropagation();
    scroll.focus({ preventScroll: true });
  }, true);
  sheet.addEventListener('keydown', (e) => {
    const inPrompt = e.target === promptInput;
    const inSearch = e.target === search;
    if (inPrompt) return;
    const cols = perRow();
    const move = (d) => {
      e.preventDefault();
      if (!shown.length) return;
      const i = Math.min(shown.length - 1, Math.max(0, (selected < 0 ? 0 : selected + d)));
      select(i);
      // Keep it in view, from the known geometry (no layout reads).
      const y = Math.floor(i / cols) * rowHeight();
      if (y < scroll.scrollTop) scroll.scrollTop = y;
      else if (y + rowHeight() > scroll.scrollTop + size[1]) scroll.scrollTop = y + rowHeight() - size[1];
    };
    if (e.key === 'ArrowDown') return move(cols);
    if (e.key === 'ArrowUp') return move(-cols);
    if (view === 'grid' && e.key === 'ArrowRight' && !inSearch) return move(1);
    if (view === 'grid' && e.key === 'ArrowLeft' && !inSearch) return move(-1);
    if (e.key === 'Enter' && selected >= 0) {
      e.preventDefault();
      return open(selected);
    }
    if (inSearch) return;
    if ((e.key === 'Backspace' && !e.metaKey) || (e.key === 'ArrowUp' && e.metaKey)) {
      e.preventDefault();
      return up();
    }
    if ((e.key === 'Delete' || (e.key === 'Backspace' && e.metaKey)) && selected >= 0) {
      e.preventDefault();
      return trashButton.click();
    }
    if (e.key === 'F2' && selected >= 0) {
      e.preventDefault();
      return renameButton.click();
    }
    // Typing a name filters (Cmd/Ctrl+F too).
    if ((e.key === 'f' && (e.metaKey || e.ctrlKey)) || (e.key.length === 1 && !e.metaKey && !e.ctrlKey && !e.altKey)) {
      if (e.key === 'f' && (e.metaKey || e.ctrlKey)) e.preventDefault();
      search.focus();
    }
  });
  search.addEventListener('input', applyFilter);

  // ---- From the host ----

  let refreshTimer;
  return {
    /** Windows calls it the Recycle Bin. */
    setHostOs(os) {
      trashName = os === 'windows' ? 'Recycle Bin' : 'Trash';
      sheet.querySelector('.act.trash').textContent = `Move to ${trashName}`;
    },
    /**
     * A new session (from welcome): what was on its way went with the last one, and another
     * computer's folders and previews aren't this one's.
     */
    reset(host) {
      thumbs.reset();
      folders.reset();
      if (host !== hostShown) {
        hostShown = host;
        path = '';
        entries = [];
        selected = -1;
        ticket = '';
        search.value = '';
        folders.reset('');
        renderCrumbs();
        applyFilter();
      } else {
        updateFooter();
      }
      if (isOpen()) go(path);
    },
    /** Owners with files allowed get the button. */
    setAvailable(on) {
      available = on;
      button.classList.toggle('hidden', !on);
      if (!on && isOpen()) dialog.api.close();
    },
    open() {
      if (available && !isOpen()) dialog.api.open();
    },
    onMessage(msg) {
      if (msg.t === 'filesThumb') {
        thumbs.answered(msg.path, msg.data);
        if (msg.data) {
          for (const [i, el] of rows) {
            const e = shown[i];
            if (e && join(path, e.name) === msg.path) el.querySelector('.pic').innerHTML = `<img class="thumb" src="${msg.data}" alt="" draggable="false">`;
          }
        }
        return;
      }
      // A folder listing.
      if (!folders.reply(msg.path, msg.req)) {
        updateFooter();
        return;
      }
      if (msg.error) {
        toast({ text: msg.error, kind: 'error' });
        if (msg.path !== path) folders.stay(path);
        updateFooter();
        if (msg.path !== path) return;
      }
      const changed = msg.path !== path;
      const keep = !changed && shown[selected]?.name;
      path = msg.path;
      entries = msg.entries;
      ticket = msg.ticket || ticket;
      if (changed) {
        selected = -1;
        scroll.scrollTop = 0;
      }
      if (msg.truncated) toast({ text: `Showing the first ${entries.length} items in this folder.` });
      renderCrumbs();
      applyFilter();
      if (keep) {
        const i = shown.findIndex((e) => e.name === keep);
        if (i >= 0) select(i);
      }
    },
    /** A file landed on the computer: show it if it's here. */
    onFileSaved() {
      if (!isOpen()) return;
      clearTimeout(refreshTimer);
      refreshTimer = setTimeout(() => go(path), 300);
    },
  };
}
