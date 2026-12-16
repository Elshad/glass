// Toolbar, panels, toasts and the token prompt. DOM writes only; no layout reads.

import { CUSTOM_KEY, comboFromEvent, parseCustom, serializeCustom } from './shortcuts.js';
import { VIEWER_ACTIONS } from './viewer-keys.js';
import { droppedFiles } from './device.js';
import './vendor/ui-sdk/web/menu.js';
import './vendor/ui-sdk/web/toggle.js';
import './vendor/ui-sdk/web/toolbar.js';
import './vendor/ui-sdk/web/overlays.js';
import './vendor/ui-sdk/web/drawer.js';
import './vendor/ui-sdk/web/popover.js';
import './vendor/ui-sdk/web/switch.js';
import './vendor/ui-sdk/web/field.js';
import { toast as toaster } from './vendor/ui-sdk/web/toast.js';
import { confirm } from './vendor/ui-sdk/web/alert-dialog.js';

const $ = (id) => document.getElementById(id);
// localStorage can throw (private browsing, storage blocked).
const storageGet = (key) => {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
};
const storageSet = (key, value) => {
  try {
    localStorage.setItem(key, value);
  } catch {}
};

const span = (className, text) => Object.assign(document.createElement('span'), { className, textContent: text });
// `kbd`: the meta is a keyboard shortcut, left out on touch screens.
const BLANK_ICON = 'data:image/gif;base64,R0lGODlhAQABAAAAACH5BAEKAAEALAAAAAABAAEAAAICTAEAOw==';

// An app's icon before an item's text (decorative: the label names the app).
function withIcon(el, src) {
  if (!src) return el;
  const img = Object.assign(document.createElement('img'), { className: 'app-icon', src, alt: '', width: 20, height: 20, decoding: 'async' });
  el.prepend(img);
  return el;
}

function itemText(el, label, meta, { kbd = false } = {}) {
  const text = span('text', '');
  text.append(span('label', label));
  if (meta) text.append(span(kbd ? 'meta kbd' : 'meta', meta));
  el.append(text);
  el.setAttribute('label', label);
  return el;
}
const closeMenuOf = (el) => el.closest('ui-menu')?.api.close();

/** The row for what's on screen now: highlighted, and said by screen readers. */
function markCurrent(el, on) {
  el.classList.toggle('current', on);
  if (on) el.setAttribute('aria-current', 'true');
  else el.removeAttribute('aria-current');
}

export function menuItem(label, meta, onSelect, { disabled = false, close = true, danger = false } = {}) {
  const el = itemText(document.createElement('ui-menu-item'), label, meta);
  if (disabled) el.setAttribute('disabled', '');
  if (danger) el.classList.add('danger');
  el.sheet = { select: onSelect, disabled };
  if (!close) el.setAttribute('close-on-select', 'false');
  el.addEventListener('select', (e) => onSelect?.(e));
  return el;
}

// The app owns the state: `onToggle(on)` asks for it, `.checked` shows it.
export function checkItem(label, meta, checked, onToggle, { close = false, kbd = false } = {}) {
  const el = itemText(document.createElement('ui-menu-checkbox-item'), label, meta, { kbd });
  el.sheet = { toggle: onToggle, close, kbd };
  el.setAttribute('value', label);
  el.checked = checked;
  el.addEventListener('checkedchange', (e) => {
    e.preventDefault();
    if (close) closeMenuOf(el);
    onToggle(e.detail.value, el);
  });
  return el;
}

export function radioGroup(name, value, entries, onChoose, heading) {
  const group = document.createElement('ui-menu-radio-group');
  group.setAttribute('name', name);
  if (heading) group.append(menuHeading(heading));
  for (const entry of entries) {
    const el = withIcon(itemText(document.createElement('ui-menu-radio-item'), entry.label, entry.meta), entry.icon);
    el.setAttribute('value', String(entry.value));
    el.setAttribute('close-on-select', '');
    if (entry.title) el.title = entry.title;
    if (entry.disabled) el.setAttribute('disabled', '');
    group.append(el);
  }
  group.value = value == null ? null : String(value);
  group.sheet = { entries, onChoose, value, heading };
  group.addEventListener('valuechange', (e) => {
    e.preventDefault();
    closeMenuOf(group);
    const entry = entries.find((x) => String(x.value) === e.detail.value);
    if (entry) onChoose(entry.value, false);
  });
  return group;
}

export const menuNote = (text) => Object.assign(document.createElement('p'), { className: 'note', textContent: text });
export const menuHeading = (text) => Object.assign(document.createElement('ui-menu-group-label'), { textContent: text });
export const menuSeparator = () => document.createElement('ui-menu-separator');

// Replacing the highlighted item of an open menu would drop focus out of it.
function fillMenu(panel, items) {
  const had = panel.contains(document.activeElement) && document.activeElement !== panel;
  panel.replaceChildren(...items);
  if (had) panel.focus({ preventScroll: true });
  panel.dispatchEvent(new Event('filled'));
}

// A phone or tablet gets these menus as switches and buttons, made from the menu's items.
const SHEET_MENUS = ['machines', 'displays', 'shortcuts', 'ports', 'more', 'device'];
const phone = () => matchMedia('(pointer: coarse) and (max-width: 700px)').matches;
const tablet = () => matchMedia('(pointer: coarse) and (min-width: 701px)').matches;

const CHECK = '<svg class="check" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5 12.5 10 17 19 7"/></svg>';

function sheetRows(panel, done) {
  const out = [];
  let group = null;
  const row = (el) => {
    if (!group) out.push((group = Object.assign(document.createElement('div'), { className: 'group' })));
    group.append(el);
  };
  const heading = (text) => {
    group = null;
    out.push(Object.assign(document.createElement('h3'), { className: 'heading', textContent: text }));
  };
  const button = (label, meta, { danger = false, disabled = false, checked = false } = {}) => {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = danger ? 'row danger' : 'row';
    b.innerHTML = '<span class="text"><span class="label"></span></span>';
    b.querySelector('.label').textContent = label;
    if (meta) b.querySelector('.text').append(span('meta', meta));
    b.disabled = disabled;
    if (checked) {
      b.setAttribute('aria-current', 'true');
      b.insertAdjacentHTML('beforeend', CHECK);
    }
    return b;
  };
  for (const item of panel.children) {
    const tag = item.localName;
    const label = item.getAttribute('label') ?? '';
    // A switch already says on or off.
    const meta = item.querySelector('.meta:not(.kbd)')?.textContent.replace(/^(on|off)$/, '');
    if (tag === 'ui-menu-separator') {
      group = null;
    } else if (tag === 'ui-menu-group-label') {
      heading(item.textContent);
    } else if (item.classList.contains('note')) {
      group = null;
      out.push(Object.assign(document.createElement('p'), { className: 'note', textContent: item.textContent }));
    } else if (tag === 'ui-menu-checkbox-item' && item.sheet) {
      const field = document.createElement('ui-field');
      field.className = 'row';
      field.innerHTML = '<div class="text"><ui-field-label></ui-field-label></div><ui-switch><ui-switch-thumb></ui-switch-thumb></ui-switch>';
      field.querySelector('ui-field-label').textContent = label;
      if (meta) field.querySelector('.text').append(Object.assign(document.createElement('ui-field-description'), { textContent: meta }));
      const sw = field.querySelector('ui-switch');
      customElements.whenDefined('ui-switch').then(() => (sw.checked = item.checked));
      sw.addEventListener('checkedchange', (e) => {
        e.preventDefault();
        item.sheet.toggle(e.detail.value, item);
        // The app shows its answer on the item (now, or when the menu is filled again).
        queueMicrotask(() => (sw.checked = item.checked));
        if (item.sheet.close) done();
      });
      row(field);
    } else if (tag === 'ui-menu-item' && item.sheet) {
      const b = withIcon(button(label, meta, { danger: item.classList.contains('danger'), disabled: item.sheet.disabled, checked: item.classList.contains('current') }), item.querySelector('.app-icon')?.src);
      b.addEventListener('click', (e) => {
        done();
        item.sheet.select?.(e);
      });
      row(b);
    } else if (tag === 'ui-menu-radio-group' && item.sheet) {
      const { entries, onChoose, value, heading: title } = item.sheet;
      if (title) heading(title);
      else group = null;
      for (const entry of entries) {
        const b = withIcon(button(entry.label, entry.meta, { disabled: entry.disabled, checked: value != null && String(entry.value) === String(value) }), entry.icon);
        b.addEventListener('click', () => {
          done();
          onChoose(entry.value, false);
        });
        row(b);
      }
      group = null;
    } else if (tag === 'ui-menu-sub') {
      // An app's windows: a group of their own, under the app's name.
      const apps = item.classList.contains('app-windows');
      heading(item.querySelector('ui-menu-sub-trigger')?.getAttribute('label') ?? '');
      const content = item.querySelector('ui-menu-sub-content');
      for (const sub of content?.children ?? []) {
        if (sub.localName !== 'ui-menu-item' || !sub.sheet) continue;
        const b = button(sub.getAttribute('label') ?? '', sub.querySelector('.meta')?.textContent, { danger: !apps, checked: sub.classList.contains('current') });
        if (apps) withIcon(b, item.querySelector('ui-menu-sub-trigger .app-icon')?.src);
        b.addEventListener('click', (e) => {
          done();
          sub.sheet.select?.(e);
        });
        row(b);
      }
      group = null;
    }
  }
  return out;
}

export function setPressed(button, on) {
  const toggle = button.closest('ui-toggle');
  if (toggle) toggle.pressed = on;
}
// A ui-toggle the app controls: a press asks, the app answers with `setPressed`.
export function onPress(button, fn) {
  button.closest('ui-toggle').addEventListener('pressedchange', (e) => {
    e.preventDefault();
    // After the toggle has settled on its refusal, so the app's answer sticks.
    queueMicrotask(() => fn(e.detail.value, e));
  });
}


export function createUI({ onOpenMachines, onSelectMachine, onWakeMachine = () => {}, onSelectDisplay, onSharp, onListWindows, onSelectWindow, onShortcut, shortcuts, swapCmdOption, onSwapCmdOption, ctrlAsCmd, onCtrlAsCmd, pcKeyboard, onPcKeyboard, onKeyboard, onUploadFiles, onRequestFiles, onAudio, onMic, onTalk = () => {}, onCamera = () => {}, onFullscreen, onToggleStats, onPrivacy, onRestart, onSas, onToken, onTerminal = () => {}, onOpenDevice = () => {}, onOpenMore = () => {}, onTrackpad = () => {}, onPad = () => {}, autoKeyboard = null, viewerKeys = null, onExtend = () => {}, resolution = 'auto', onResolution, lowData = false, onLowData, fitSizes = () => [], deviceName = () => 'device' }) {
  const toolbar = $('toolbar');
  const keys = $('keys');
  const menus = Object.fromEntries(['machines', 'displays', 'shortcuts', 'more', 'ports', 'device'].map((name) => [
    name,
    { button: $(`btn-${name}`), menu: $(`${name}-menu`), panel: $(`${name}-panel`) },
  ]));
  const groupMenu = $('group-menu');
  const allMenus = () => [groupMenu, ...Object.values(menus).map((m) => m.menu)];
  const fileInput = $('file-input');
  const auth = $('auth');

  // Settings menus as rows of switches and buttons: a sheet from the bottom on a phone, a
  // card under the toolbar on a tablet.
  const surfaces = {
    sheet: { root: $('sheet'), content: $('sheet-content'), title: $('sheet-title'), body: $('sheet-body') },
    card: { root: $('card'), content: $('card-content'), title: $('card-title'), body: $('card-body') },
  };
  let surface = null;
  let sheetFor = null;
  let sheetTyping = false;
  const closeSheet = () => {
    for (const s of Object.values(surfaces)) if (s.root.open) s.root.api.close();
  };
  function renderSheet() {
    const { panel } = menus[sheetFor];
    const at = document.activeElement?.closest?.('.rows .row')?.textContent;
    surface.title.textContent = panel.dataset.sheetTitle ?? panel.getAttribute('aria-label');
    surface.body.replaceChildren(...sheetRows(panel, closeSheet));
    const again = at && [...surface.body.querySelectorAll('.row')].find((r) => r.textContent === at);
    (again?.querySelector('ui-switch') ?? again)?.focus({ preventScroll: true });
  }
  for (const s of Object.values(surfaces)) {
    s.content.finalFocus = () => (sheetTyping ? keys : menus[sheetFor]?.button ?? 'trigger');
  }
  for (const name of SHEET_MENUS) {
    const { menu, panel } = menus[name];
    menu.addEventListener('openchange', (e) => {
      const kind = phone() ? 'sheet' : tablet() ? 'card' : null;
      if (!e.detail.value || !kind) return;
      e.preventDefault();
      queueMicrotask(() => menu.open && menu.api.close());
      sheetTyping = document.activeElement === keys || typingAt.get(groupMenu) === true;
      sheetFor = name;
      surface = surfaces[kind];
      renderSheet();
      // The card isn't modal: opened inside the trigger's tap, that tap would count as outside it.
      if (kind === 'card') setTimeout(() => surface.root.api.open());
      else surface.root.api.open();
    });
    panel.addEventListener('filled', () => surface?.root.open && sheetFor === name && renderSheet());
  }

  // Keys pressed in a menu, popover or dialog are for it, not the remote keyboard.
  // So are Enter, Space and the arrows on a toolbar button reached with the keyboard (one
  // focused by a click keeps sending them to the remote, as before).
  const POPUPS = '[data-slot$="menu-content"], [data-slot="drawer-content"], [data-slot="popover-content"], [data-slot="dialog-content"], [data-slot="alert-dialog-content"], [data-slot="toast-region"]';
  const TOOLBAR_KEYS = new Set(['Enter', ' ', 'ArrowDown', 'ArrowUp']);
  for (const type of ['keydown', 'keyup', 'keypress']) {
    document.addEventListener(type, (e) => {
      if (!(e.target instanceof Element)) return;
      if (e.target.closest(POPUPS)) e.stopPropagation();
      else if (TOOLBAR_KEYS.has(e.key) && e.target.closest('#toolbar') && e.target.matches(':focus-visible')) e.stopPropagation();
    });
  }
  // Opened while typing on the on-screen keyboard: closing goes back to typing, inside the
  // tap that closed it, so iOS brings the keyboard back.
  // A menu opened from a toolbar group's menu inherits whether that one was.
  const typingAt = new Map();
  for (const menu of allMenus()) {
    const content = menu.querySelector('ui-menu-content');
    menu.addEventListener('openchange', (e) => {
      if (!e.detail.value) return;
      const fromGroup = menu !== groupMenu && $('group-panel').contains(document.activeElement);
      typingAt.set(menu, document.activeElement === keys || (fromGroup && typingAt.get(groupMenu)));
    });
    content.finalFocus = () => (typingAt.get(menu) ? keys : 'trigger');
  }

  // Hidden only when asked (its last button); a small tab at the top brings it back.
  const TOOLBAR_HIDDEN_KEY = 'glass.toolbarHidden';
  const toolbarShow = $('toolbar-show');
  // Tapping the toolbar (or its tab) mustn't take focus from the field the on-screen
  // keyboard types into: iOS would put the keyboard away (hiding the toolbar did).
  for (const el of [toolbar, $('toolbar-show')]) {
    el.addEventListener('mousedown', (e) => {
      if (document.activeElement === keys && !e.target.closest('input, textarea')) e.preventDefault();
    });
  }
  function setToolbarHidden(hide) {
    const typing = document.activeElement === keys;
    toolbar.classList.toggle('tucked', hide);
    toolbar.inert = hide;
    toolbarShow.classList.toggle('hidden', !hide);
    if (hide) closeMenus();
    // Keep typing: still in the tap, so focusing again keeps the keyboard up.
    if (typing && document.activeElement !== keys) keys.focus({ preventScroll: true });
    storageSet(TOOLBAR_HIDDEN_KEY, hide ? '1' : '0');
  }
  // In the title bar (an installed desktop app) there's nothing to tuck away.
  const inTitleBar = matchMedia('(display-mode: window-controls-overlay)').matches;
  if (storageGet(TOOLBAR_HIDDEN_KEY) === '1' && !inTitleBar) {
    toolbar.classList.add('tucked');
    toolbar.inert = true;
    toolbarShow.classList.remove('hidden');
  }
  toolbarShow.addEventListener('click', (e) => {
    e.preventDefault();
    setToolbarHidden(false);
  });
  // Touch or mouse, for sizing things for a fingertip (CSS keys off data-input).
  const root = document.documentElement;
  root.dataset.input = matchMedia('(hover: none)').matches ? 'touch' : 'mouse';
  addEventListener('pointerdown', (e) => {
    const input = e.pointerType === 'touch' ? 'touch' : 'mouse';
    if (root.dataset.input !== input) root.dataset.input = input;
  }, { capture: true, passive: true });

  // Compact toolbar: each group one button with a menu (CSS keys off data-toolbar). Always on
  // a phone, where the full one doesn't fit; a choice on a tablet or computer (off unless asked).
  const COMPACT_KEY = 'glass.toolbarCompact';
  const narrow = matchMedia('(max-width: 640px), (max-height: 500px) and (hover: none)');
  let compactPref = storageGet(COMPACT_KEY) === '1';
  function applyCompact() {
    const mode = narrow.matches || compactPref ? 'compact' : 'full';
    if (root.dataset.toolbar === mode) return;
    if (root.dataset.toolbar) closeMenus();
    root.dataset.toolbar = mode;
  }
  applyCompact();
  narrow.addEventListener?.('change', applyCompact);

  const on = (id, fn) => $(id).addEventListener('click', (e) => { e.preventDefault(); fn(e); });

  menus.machines.menu.addEventListener('openchange', (e) => e.detail.value && onOpenMachines());
  // Windows come and go, so ask for a fresh list each time the menu opens.
  menus.displays.menu.addEventListener('openchange', (e) => e.detail.value && windowsAvailable && onListWindows?.());
  menus.device.menu.addEventListener('openchange', (e) => e.detail.value && onOpenDevice());
  menus.more.menu.addEventListener('openchange', (e) => e.detail.value && onOpenMore());
  on('btn-keyboard', onKeyboard);
  on('btn-upload', () => fileInput.click());
  on('btn-download', onRequestFiles);
  on('btn-audio', onAudio);
  onPress($('btn-mic'), () => onMic?.());
  onPress($('btn-talk'), () => onTalk());
  onPress($('btn-camera'), () => onCamera());
  $('camera-close').addEventListener('click', () => onCamera());
  on('btn-fullscreen', onFullscreen);
  onPress($('btn-terminal'), () => onTerminal());
  on('btn-hide-toolbar', () => setToolbarHidden(true));
  onPress($('btn-trackpad'), () => onTrackpad());

  // Compact toolbar: each group is one button with a menu of its buttons (data-toolbar decides when).
  // A group knows how many of its buttons show, so one with a single button shows it directly.
  const groups = [...toolbar.querySelectorAll('.tb-group')];
  const shownButtons = (g) => [...g.querySelectorAll('.tb-items button:not(.hidden)')];
  function countGroups() {
    for (const g of groups) {
      const n = String(shownButtons(g).length);
      if (g.dataset.n !== n) g.dataset.n = n;
    }
  }
  countGroups();
  new MutationObserver(countGroups).observe(toolbar, { subtree: true, childList: true, attributes: true, attributeFilter: ['class'] });
  // The group's menu mirrors its buttons: a toggle is a setting, a button that opens a menu
  // or panel opens it (once this menu has closed), anything else is pressed.
  function groupItems(g) {
    return shownButtons(g).map((b) => {
      // Their titles without the shortcut ("Fullscreen (Ctrl+…)").
      const label = (b.title || '').replace(/\s*\(.*\)$/, '');
      const icon = b.querySelector('svg')?.cloneNode(true);
      let item;
      const toggle = b.closest('ui-toggle');
      const opens = b.closest('ui-menu-trigger, ui-popover-trigger, ui-dialog-trigger')?.getAttribute('for');
      if (toggle) {
        item = checkItem(label, '', toggle.pressed, () => b.click(), { close: true });
      } else if (opens) {
        item = menuItem(label, '', () => {
          groupMenu.addEventListener('openchangecomplete', () => $(opens)?.api.open(), { once: true });
        });
      } else {
        item = menuItem(label, '', () => b.click());
      }
      if (icon) {
        icon.setAttribute('aria-hidden', 'true');
        item.prepend(icon);
      }
      return item;
    });
  }
  groupMenu.addEventListener('openchange', (e) => {
    if (!e.detail.value) return;
    const g = $(groupMenu.api.getPayload?.() ?? e.detail.payload);
    if (g) fillMenu($('group-panel'), groupItems(g));
  });
  groupMenu.addEventListener('payloadchange', (e) => {
    const g = $(e.detail.value);
    if (g) fillMenu($('group-panel'), groupItems(g));
  });

  fileInput.addEventListener('change', () => {
    if (fileInput.files.length) onUploadFiles([...fileInput.files]);
    fileInput.value = '';
  });

  // Drag-and-drop files from the client device onto the remote screen.
  addEventListener('dragover', (e) => e.preventDefault());
  // Folders too: their files keep their paths inside the folder.
  addEventListener('drop', async (e) => {
    e.preventDefault();
    const files = await droppedFiles(e.dataTransfer).catch(() => [...(e.dataTransfer?.files ?? [])]);
    if (files.length) onUploadFiles(files);
  });

  function closeMenu(name) {
    const { menu } = menus[name];
    if (menu.open) menu.api.close();
  }
  function closeMenus() {
    closeSheet();
    for (const menu of allMenus()) if (menu.open) menu.api.close();
  }

  function toggleItem(label, meta, initial, onChange) {
    return checkItem(label, meta, initial, (on, item) => {
      item.checked = on;
      onChange(on);
    });
  }
  const pcItem = toggleItem('PC keyboard', 'Ctrl → ⌘, Super → ⌃', pcKeyboard, onPcKeyboard);
  const ctrlItem = toggleItem('Ctrl as ⌘', '⌃⇥ ⌃Space ⌃H ⌃⇧3–5', ctrlAsCmd, onCtrlAsCmd);
  const swapItem = toggleItem('Swap ⌘ and ⌥', 'see note', swapCmdOption, onSwapCmdOption);
  swapItem.title = 'Pair with iPad Settings › General › Keyboard › Hardware Keyboard › Modifier Keys: Command → Option, Option → Command. Lets ⌘Tab, ⌘Space and ⌘H reach the Mac.';
  const note = menuNote('iPadOS keeps ⌘Tab, ⌘Space, ⌘H and ⌘⇧3–5. “Ctrl as ⌘” sends those combos when you press Ctrl instead. Alternatively swap Command and Option in iPad Settings › Keyboard › Hardware Keyboard › Modifier Keys and turn on “Swap ⌘ and ⌥”.');

  const shortcutItem = (sc) => menuItem(sc.label, sc.keysLabel, () => onShortcut(sc));
  // Your own shortcuts: recorded from the next combo pressed, kept in localStorage.
  let custom = parseCustom(storageGet(CUSTOM_KEY));
  let recording = false;
  function saveCustom() {
    storageSet(CUSTOM_KEY, serializeCustom(custom));
    renderShortcuts();
  }
  function removeMenu() {
    const sub = document.createElement('ui-menu-sub');
    const trigger = itemText(document.createElement('ui-menu-sub-trigger'), 'Remove a shortcut', '›');
    const content = document.createElement('ui-menu-sub-content');
    content.className = 'panel glass';
    content.append(...custom.map((sc, i) => menuItem(sc.label, sc.keysLabel, () => {
      custom = custom.filter((_, j) => j !== i);
      saveCustom();
    })));
    sub.append(trigger, content);
    return sub;
  }
  function addShortcut() {
    if (recording) return;
    recording = true;
    renderShortcuts();
    // Capture phase on window: runs before the input handler, so the combo isn't sent.
    const onKey = (e) => {
      e.preventDefault();
      e.stopImmediatePropagation();
      if (e.code === 'Escape' && !e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey) return finish(null);
      const combo = comboFromEvent(e);
      if (combo) finish(combo);
    };
    const swallowUp = (e) => e.stopImmediatePropagation();
    function finish(combo) {
      removeEventListener('keydown', onKey, true);
      setTimeout(() => removeEventListener('keyup', swallowUp, true), 300);
      recording = false;
      if (combo) {
        const label = (prompt('Name this shortcut', combo.keysLabel) ?? '').trim();
        if (label) custom = [...custom, ...parseCustom(serializeCustom([{ label, codes: combo.codes }]))];
      }
      saveCustom();
    }
    addEventListener('keydown', onKey, true);
    addEventListener('keyup', swallowUp, true);
  }
  // A bar of shortcut buttons along the bottom, for touch screens without a keyboard.
  const BAR_KEY = 'glass.shortcutBar';
  let barOn = storageGet(BAR_KEY) === '1';
  const bar = document.createElement('ui-toolbar');
  bar.id = 'shortcut-bar';
  bar.className = 'glass hidden';
  bar.setAttribute('aria-label', 'Shortcut bar');
  document.body.append(bar);
  const barItem = toggleItem('Shortcut bar', 'buttons along the bottom', barOn, (on) => {
    barOn = on;
    storageSet(BAR_KEY, on ? '1' : '0');
    renderBar();
  });
  function renderBar() {
    bar.classList.toggle('hidden', !barOn || $('btn-shortcuts').classList.contains('hidden'));
    bar.replaceChildren(...[...shortcuts, ...custom].map((sc) => {
      const wrap = document.createElement('ui-toolbar-button');
      const b = document.createElement('button');
      b.type = 'button';
      b.textContent = sc.keysLabel;
      b.title = sc.label;
      b.setAttribute('aria-label', sc.label);
      b.addEventListener('pointerdown', (e) => e.preventDefault()); // keep keyboard focus
      b.addEventListener('click', (e) => { e.preventDefault(); onShortcut(sc); });
      wrap.append(b);
      return wrap;
    }));
  }
  function renderShortcuts() {
    renderBar();
    const add = menuItem(recording ? 'Press a shortcut…' : 'Add shortcut…', recording ? 'Esc to cancel' : '', addShortcut, { close: false });
    fillMenu(menus.shortcuts.panel, [
      pcItem,
      ctrlItem,
      swapItem,
      note,
      barItem,
      menuSeparator(),
      ...shortcuts.map(shortcutItem),
      ...custom.map(shortcutItem),
      add,
      ...(custom.length ? [removeMenu()] : []),
    ]);
  }
  renderShortcuts();

  /** `current` is the id ("host" or "host:port") of the machine this session is on. */
  function renderMachines(machines, current, groups = []) {
    if (!machines) {
      fillMenu(menus.machines.panel, [menuItem('Looking for machines…', '', null, { disabled: true })]);
      return;
    }
    // An offline machine whose network address Glass has seen can be woken up (Wake-on-LAN).
    const wakeable = (m) => !m.online && m.macs?.length > 0;
    const status = (m) => (m.id === current ? 'connected' : wakeable(m) ? 'offline · wake' : !m.online ? 'offline' : !m.glass ? 'Glass not running' : m.os);
    const choose = (id) => {
      const m = machines.find((x) => x.id === id);
      if (!m) return;
      if (wakeable(m)) onWakeMachine(m);
      else if (m.id !== current) onSelectMachine(m);
    };
    const entry = (m) => ({ value: m.id, label: m.name, meta: status(m), disabled: m.id !== current && !wakeable(m) && (!m.online || !m.glass) });
    if (!machines.length) {
      fillMenu(menus.machines.panel, [menuItem('No machines found', 'listed with Tailscale', null, { disabled: true })]);
      return;
    }
    // Groups from the console's address book, as headings; the rest after them.
    const groupOf = (m) => groups.find((g) => g.machines.includes(m.dns?.toLowerCase()))?.name;
    if (groups.length && machines.some(groupOf)) {
      const out = [];
      [...groups.map((g) => g.name), undefined].forEach((g, i) => {
        const members = machines.filter((m) => groupOf(m) === g);
        if (members.length) out.push(radioGroup(`machines-${i}`, members.some((m) => m.id === current) ? current : null, members.map(entry), choose, g ?? 'Other'));
      });
      fillMenu(menus.machines.panel, out);
      return;
    }
    fillMenu(menus.machines.panel, [radioGroup('machines', current, machines.map(entry), choose)]);
  }

  /** `streamed` lists the display ids currently shown, in stream order. */
  function renderDisplays(displays, streamed) {
    const all = streamed.length > 1;
    const names = positionNames(displays);
    const ordered = [...displays].sort((a, b) => a.x - b.x || a.y - b.y);
    const shown = ordered.map((d) => ({ value: d.id, label: names.get(d.id), meta: `${d.width}×${d.height}${d.main ? ' · main' : ''}` }));
    if (displays.length > 1) shown.push({ value: 'all', label: 'All displays', meta: `${displays.length} side by side` });
    const current = all ? 'all' : displays.some((d) => d.id === streamed[0]) ? streamed[0] : null;
    const items = [radioGroup('display', current, shown, (id) => {
      if (id === 'all' ? !all : all || streamed[0] !== id) onSelectDisplay(id);
    })];
    // This screen as one more display of the Mac's, beside its main one.
    if (extendAvailable) {
      items.push(
        menuSeparator(),
        checkItem('Use as a second display', extended ? 'on' : 'extends the desktop', extended, (on) => onExtend(on), { close: true }),
      );
    }
    // Resolution: sized to this screen (sharper and faster), or the Mac's full size.
    const native = displays.find((d) => d.id === streamed[0]) ?? displays[0];
    const pickResolution = (mode) => { if (mode !== resolutionMode) onResolution?.(mode); };
    items.push(
      menuSeparator(),
      radioGroup('resolution', ['auto', 'native'].includes(resolutionMode) ? resolutionMode : null, [
        { value: 'auto', label: 'Auto', meta: 'sized to this screen' },
        { value: 'native', label: hostOs === 'macos' ? 'This Mac' : 'Full size', meta: native ? `${native.width}×${native.height}` : 'full resolution' },
      ], pickResolution),
      checkItem('Low data', 'smaller picture, for slow networks', lowDataOn, (on) => onLowData?.(on), { close: true }),
    );
    // Sharp text: full size, fewer but finer frames (and 4:2:2 colour where it can).
    if (sharpAvailable) {
      items.push(
        menuSeparator(),
        checkItem('Sharp text', sharpMode === 'off' ? 'for reading' : sharpMode === '4:2:2' ? 'on · 4:2:2' : 'on', sharpOn, (on) => onSharp?.(on), { close: true }),
      );
    }
    // Fit this device: the Mac's desktop in this screen's shape, no black bars.
    const fits = canFit ? fitSizes() : [];
    if (fits.length) {
      const modes = fits.map(([w, h]) => ({ value: `fit:${w}x${h}`, label: `${w}×${h}` }));
      items.push(
        menuSeparator(),
        radioGroup('fit', modes.some((m) => m.value === resolutionMode) ? resolutionMode : null, modes, pickResolution,
          `Fit this ${deviceName()} · changes the Mac's display shape while you're connected`),
      );
    }
    // Apps: stream one window on its own.
    if (windowsAvailable) {
      items.push(menuSeparator());
      if (!windowList?.length) {
        items.push(menuHeading('Apps · show one window on its own'), menuItem(windowList ? 'No windows' : 'Looking for windows…', '', null, { disabled: true }));
      } else {
        const current = streamed.length === 1 && windowList.some((w) => w.id === streamed[0]) ? streamed[0] : null;
        const pick = (id) => { if (streamed[0] !== id) onSelectWindow?.(id); };
        const clip = (s, n = 32) => (s.length > n ? `${s.slice(0, n - 1)}…` : s);
        // One row per app, in the order of its frontmost window; an app with several
        // windows opens to them.
        const apps = new Map();
        for (const w of windowList) {
          const key = w.bundle || w.app;
          if (!apps.has(key)) apps.set(key, []);
          apps.get(key).push(w);
        }
        // A blank where an app has no icon, so the names line up.
        const iconOf = (w) => windowIcons[w.bundle] ?? (Object.keys(windowIcons).length ? BLANK_ICON : undefined);
        const windowItem = (w, label, meta, icon = iconOf(w)) => {
          const el = withIcon(menuItem(label, clip(meta), () => pick(w.id)), icon);
          el.title = `${w.app} — ${w.title}`;
          markCurrent(el, w.id === current);
          return el;
        };
        items.push(menuHeading('Apps · show one window on its own'));
        for (const wins of apps.values()) {
          const [first] = wins;
          if (wins.length === 1) {
            items.push(windowItem(first, first.app, first.title && first.title !== first.app ? first.title : `${first.width}×${first.height}`));
            continue;
          }
          const sub = document.createElement('ui-menu-sub');
          sub.classList.add('app-windows');
          const trigger = withIcon(itemText(document.createElement('ui-menu-sub-trigger'), first.app, `${wins.length} windows ›`), iconOf(first));
          markCurrent(trigger, wins.some((w) => w.id === current));
          const content = document.createElement('ui-menu-sub-content');
          content.className = 'panel glass app-windows-list';
          // The app's icon is on the row that opened this; here the windows' titles.
          content.append(...wins.map((w) => windowItem(w, w.title || first.app, `${w.width}×${w.height}`, null)));
          sub.append(trigger, content);
          items.push(sub);
        }
      }
    }
    lastDisplays = [displays, streamed];
    fillMenu(menus.displays.panel, items);
  }
  let resolutionMode = resolution;
  let lastDisplays;

  // The … menu: stats for everyone; for the owner, the privacy screen, restarts and the
  // console.
  let statsOn = false;
  let isOwner = false;
  let privacyAvailable = false;
  let privacyOn = false;
  let hostOs;
  let canInput = true;
  let deviceSettings = [];
  // Glass's own shortcuts (viewer-keys.js): pick one, press a new combo, or turn it off.
  let rebinding = null; // the action waiting for its new combo
  let stopRebinding = () => {};
  // Closing the menu cancels it, so a later key isn't taken.
  menus.more.menu.addEventListener('openchange', (e) => { if (!e.detail.value) stopRebinding(); });
  function rebind(id, item) {
    if (rebinding) return;
    rebinding = id;
    const meta = item.querySelector('.meta');
    if (meta) meta.textContent = 'Press keys… (⌫ off, Esc cancel)';
    const onKey = (e) => {
      e.preventDefault();
      e.stopImmediatePropagation();
      const plain = !e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey;
      if (e.code === 'Escape' && plain) return finish();
      if ((e.code === 'Backspace' || e.code === 'Delete') && plain) return finish(null);
      const combo = comboFromEvent(e);
      if (!combo) return;
      if (!viewerKeys.bind(id, combo.codes)) {
        toast({ text: 'Use Ctrl, Alt or ⌘ in a Glass shortcut, so it doesn’t take a key you type with.', kind: 'error' });
        return;
      }
      finish();
    };
    const swallowUp = (e) => e.stopImmediatePropagation();
    stopRebinding = () => finish();
    function finish(codes) {
      if (rebinding !== id) return;
      stopRebinding = () => {};
      removeEventListener('keydown', onKey, true);
      setTimeout(() => removeEventListener('keyup', swallowUp, true), 300);
      if (codes === null) viewerKeys.bind(id, null);
      rebinding = null;
      refreshViewerKeys();
    }
    addEventListener('keydown', onKey, true);
    addEventListener('keyup', swallowUp, true);
  }
  function refreshViewerKeys() {
    const fs = viewerKeys?.label('fullscreen');
    $('btn-fullscreen').title = fs ? `Fullscreen (${fs})` : 'Fullscreen';
    renderMore();
  }
  function glassKeysMenu() {
    const sub = document.createElement('ui-menu-sub');
    const trigger = itemText(document.createElement('ui-menu-sub-trigger'), 'Glass shortcuts', '›');
    const content = document.createElement('ui-menu-sub-content');
    content.className = 'panel glass';
    content.append(
      ...VIEWER_ACTIONS.map(({ id, label }) => {
        const item = menuItem(label, viewerKeys.label(id) || 'Off', () => rebind(id, item), { close: false });
        return item;
      }),
      menuNote('Pick one, then press its new keys. Glass keeps these, so the computer never gets them.'),
    );
    if (viewerKeys.customized) content.append(menuItem('Reset to defaults', '', () => { viewerKeys.reset(); refreshViewerKeys(); }, { close: false }));
    sub.append(trigger, content);
    return sub;
  }
  queueMicrotask(refreshViewerKeys);
  function renderMore() {
    const items = [checkItem('Stats', viewerKeys?.label('stats') ?? '', statsOn, () => onToggleStats?.(), { close: true, kbd: true })];
    // Ctrl+Alt+Del: any input-capable viewer of a Windows host (needs the secure-desktop service).
    if (hostOs === 'windows' && canInput) {
      items.push(menuItem('Send Ctrl+Alt+Del', 'secure attention', () => onSas?.()));
    }
    // Another screen shows the computer (a car, a TV); this one is its trackpad and keyboard.
    if (padAvailable) {
      items.push(checkItem('Trackpad and keyboard only', 'Pauses the picture here, for when another screen shows it', padActive, (on) => onPad(on), { close: true }));
    }
    if (autoKeyboard?.available() && canInput) {
      items.push(checkItem('Keyboard for text fields', 'Opens when a field on the computer gets focus', autoKeyboard.on(), (on, el) => {
        autoKeyboard.set(on);
        el.checked = on;
      }));
    }
    const thisDevice = [...deviceSettings, ...(viewerKeys ? [glassKeysMenu()] : [])];
    if (thisDevice.length) items.push(menuSeparator(), menuHeading('This device'), ...thisDevice);
    if (!isOwner) {
      fillMenu(menus.more.panel, items);
      return;
    }
    items.push(menuSeparator(), menuHeading('Computer'));
    if (privacyAvailable) {
      items.push(checkItem('Privacy screen', "Blanks its screen and ignores its keyboard and mouse while you're connected", privacyOn, (on) => onPrivacy?.(on), { close: true }));
    }
    if (consoleUrl) {
      items.push(menuItem('Console', 'Links, people and settings', () => open(consoleUrl, '_blank', 'noopener')));
    }
    const restart = (label, meta, glass, question) =>
      menuItem(label, meta, async () => {
        if (await confirm({ title: question, confirmLabel: 'Restart', cancelLabel: 'Cancel' })) onRestart?.(glass);
      }, { danger: !glass });
    items.push(
      menuSeparator(),
      restart('Restart Glass', 'Reconnects in seconds', true, "Restart Glass on this computer? You'll reconnect in a few seconds."),
      restart('Restart computer', 'Reconnects after someone logs in', false, "Restart this computer? Open apps are asked to quit. Glass reconnects once it's back and someone is logged in."),
    );
    fillMenu(menus.more.panel, items);
  }
  let padAvailable = false; // a touch screen: it can be just a trackpad and keyboard
  let padActive = false;
  let consoleUrl; // the owner's console (/admin/), from the Computer menu
  let extendAvailable = false; // owner, and the host can add a display
  let extended = false; // this device is a second display now
  let canFit = true;
  let lowDataOn = lowData;
  let sharpAvailable = false;
  let sharpOn = false;
  let sharpMode = 'off';
  let windowsAvailable = false;
  let windowList = null;
  let windowIcons = {}; // bundle id → icon, kept across lists (the host sends each once per list)

  /** Names displays by where they sit in the macOS arrangement: Left / Right, Top / Bottom. */

  const ICONS = {
    link: '<path d="M10 13a5 5 0 0 0 7.5.5l3-3a5 5 0 0 0-7-7l-1.7 1.7"/><path d="M14 11a5 5 0 0 0-7.5-.5l-3 3a5 5 0 0 0 7 7l1.7-1.7"/>',
    info: '<path d="M12 16v-4M12 8h.01"/><circle cx="12" cy="12" r="9"/>',
    error: '<path d="M12 8v4M12 16h.01"/><path d="M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z"/>',
    file: '<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"/><path d="M14 3v5h5"/>',
    update: '<path d="M21 12a9 9 0 1 1-3-6.7L21 8"/><path d="M21 3v5h-5"/>',
    chat: '<path d="M21 12a8 8 0 0 1-11.6 7.1L4 20.5l1.4-4.6A8 8 0 1 1 21 12z"/>',
  };
  const svg = (paths, cls) =>
    `<svg class="${cls}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${paths}</svg>`;

  $('toasts').renderToast = (item, el) => {
    const { icon, progress } = item.data ?? {};
    const slot = el.querySelector('.icon-slot');
    const name = icon ?? (item.type === 'error' ? 'error' : 'info');
    if (slot.dataset.icon !== name) {
      slot.dataset.icon = name;
      slot.innerHTML = svg(ICONS[name], 'icon');
    }
    const bar = el.querySelector('progress');
    bar.hidden = progress === undefined;
    // null: indeterminate (no total known).
    if (progress == null) bar.removeAttribute('value');
    else bar.value = progress;
  };

  function toast({ text, kind, icon, action, timeout = 4000, progress }) {
    const data = { icon, progress };
    const id = toaster({
      title: text,
      type: kind === 'error' ? 'error' : 'default',
      duration: timeout || Infinity,
      data,
      action: action && { label: action.label, onAction: () => { action.run(); } },
    });
    let timer;
    return {
      update({ text: t, progress: p }) {
        if (p != null) data.progress = p;
        toaster.update(id, { ...(t !== undefined && { title: t }), data: { ...data } });
      },
      dismiss(after = 0) {
        clearTimeout(timer);
        timer = setTimeout(() => toaster.dismiss(id), after);
      },
    };
  }

  auth.querySelector('form').addEventListener('submit', (e) => {
    e.preventDefault();
    const token = new FormData(e.target).get('token').trim();
    if (!token) return;
    auth.classList.add('hidden');
    onToken(token);
  });

  return {
    renderMachines,
    renderDisplays,
    toast,
    /** `rejected`: a token was tried and refused, so say so. */
    showAuth({ rejected = false } = {}) {
      auth.classList.remove('hidden');
      $('auth-error').classList.toggle('hidden', !rejected);
      const input = auth.querySelector('input');
      input.setAttribute('aria-invalid', String(rejected));
      if (rejected) input.select();
      input.focus();
    },
    /** Signed in after all, or on the way to another machine. */
    hideAuth() {
      auth.classList.add('hidden');
    },
    /**
     * An app link: the app fills the screen, so the toolbar starts tucked away (without
     * remembering that for this computer's other links), and what's about displays,
     * machines or the rest of the computer goes.
     */
    setAppMode() {
      document.body.classList.add('app-mode');
      toolbar.classList.add('tucked');
      toolbar.inert = true;
      toolbarShow.classList.remove('hidden');
      closeMenus();
    },
    /** Guests (signed in with a magic link) can't switch machines. */
    setGuest(guest) {
      $('btn-machines').classList.toggle('hidden', guest);
      if (guest) closeMenu('machines');
    },
    /** What this session may do: a link can be view only, or without files. */
    setPerms({ input = true, files = true } = {}) {
      canInput = input;
      $('btn-upload').classList.toggle('hidden', !files);
      $('btn-download').classList.toggle('hidden', !files);
      $('btn-keyboard').classList.toggle('hidden', !input);
      if (!input) $('btn-shortcuts').classList.add('hidden');
      renderBar();
      renderMore();
    },
    /** "Use as a second display": offered (`available`) and on (`on`). */
    setExtend({ available = extendAvailable, on = extended } = {}) {
      extendAvailable = available;
      extended = on;
      if (lastDisplays) renderDisplays(...lastDisplays);
    },
    /** Only the owner can reshape the host's display (guests get an error). */
    setCanFit(on) {
      canFit = on;
      if (lastDisplays) renderDisplays(...lastDisplays);
    },
    /** Low data: a smaller picture than this screen's pixels. */
    setLowData(on) {
      lowDataOn = on;
      if (lastDisplays) renderDisplays(...lastDisplays);
    },
    /** Sharp text: `available` (may this viewer turn it on), `on` (its choice), `mode` (the host's). */
    setSharp({ available = sharpAvailable, on = sharpOn, mode = sharpMode } = {}) {
      sharpAvailable = available;
      sharpOn = on;
      sharpMode = mode;
      if (lastDisplays) renderDisplays(...lastDisplays);
    },
    /** The host can stream single windows (an Apps section in the displays menu). */
    setWindowsAvailable(on) {
      windowsAvailable = on;
      if (lastDisplays) renderDisplays(...lastDisplays);
    },
    renderWindows(list, icons) {
      windowList = list;
      if (icons) windowIcons = { ...windowIcons, ...icons };
      if (lastDisplays) renderDisplays(...lastDisplays);
    },
    setResolution(mode) {
      resolutionMode = mode;
      if (lastDisplays) renderDisplays(...lastDisplays);
    },
    /** The … menu: owner items only for the owner; the privacy item only where the host supports it. */
    setComputerControls({ isOwner: owner, privacy, console: url }) {
      privacyAvailable = privacy;
      isOwner = owner;
      consoleUrl = owner ? url : undefined;
      renderMore();
    },
    setPrivacyOn(on) {
      privacyOn = on;
      renderMore();
    },
    setStatsPressed(on) {
      statsOn = on;
      renderMore();
    },
    /** The ⌘ menu (Mac shortcuts and key remaps) only applies to Mac hosts. */
    setHostOs(os) {
      hostOs = os;
      $('btn-shortcuts').classList.toggle('hidden', os !== 'macos');
      renderBar();
      renderMore();
    },
    /** Shows this machine's keyboard remaps in the menu. */
    setKeyboardProfile({ pc, ctrlAsCmd, swap }) {
      pcItem.checked = pc;
      ctrlItem.checked = ctrlAsCmd;
      swapItem.checked = swap;
    },
    /** Ports the host forwards (owner, tailnet): each opens in a new tab at `urlFor(port)`. */
    setPorts(ports, urlFor) {
      $('btn-ports').classList.toggle('hidden', !ports.length);
      if (!ports.length) closeMenu('ports');
      fillMenu(menus.ports.panel, ports.map((port) => menuItem(`localhost:${port}`, 'Open', () => window.open(urlFor(port), '_blank', 'noopener'))));
    },
    setAudioAvailable(available) {
      $('btn-audio').classList.toggle('hidden', !available);
    },
    setAudioOn(on) {
      $('audio-waves').style.opacity = on ? '1' : '0.25';
    },
    setMicAvailable(available) {
      $('btn-mic').classList.toggle('hidden', !available);
    },
    setMicOn(on) {
      setPressed($('btn-mic'), on);
    },
    /** Talking with the person at the computer (owners, on hosts that can). */
    setTalkAvailable(available) {
      $('btn-talk').classList.toggle('hidden', !available);
    },
    setTalkOn(on) {
      setPressed($('btn-talk'), on);
      $('btn-talk').title = on ? 'Hang up' : 'Talk with the person at the computer';
    },
    /** Seeing the computer's camera (owners, on hosts that can). */
    setCameraAvailable(available) {
      $('btn-camera').classList.toggle('hidden', !available);
    },
    setCameraOn(on) {
      setPressed($('btn-camera'), on);
      $('btn-camera').title = on ? "Stop seeing the camera" : "See the computer's camera";
      $('camera').classList.toggle('hidden', !on);
      if (!on) $('camera-img').removeAttribute('src');
    },
    /** A picture from the computer's camera (base64 JPEG). */
    cameraPicture(jpeg) {
      $('camera-img').src = `data:image/jpeg;base64,${jpeg}`;
    },
    /** Trackpad mode: offered on touch screens, and whether it's on. */
    setPad({ available, on }) {
      padAvailable = available;
      padActive = on;
      renderMore();
    },
    setTrackpad({ available, on }) {
      if (available !== undefined) $('btn-trackpad').classList.toggle('hidden', !available);
      if (on !== undefined) setPressed($('btn-trackpad'), on);
    },
    closeMenus,
    openMenu(name) {
      setToolbarHidden(false);
      closeMenus();
      menus[name].menu.api.open();
    },
    /** The compact toolbar: `forced` on a phone (no choice to offer), else `on` as chosen. */
    compactToolbar: {
      get on() { return compactPref; },
      get forced() { return narrow.matches; },
      set(on) {
        compactPref = on;
        storageSet(COMPACT_KEY, on ? '1' : '0');
        applyCompact();
      },
    },
    /** `notify` fills the notifications menu; `settings` go in the … menu under This device. */
    setDeviceItems(notify, settings) {
      fillMenu(menus.device.panel, notify);
      deviceSettings = settings;
      renderMore();
    },
    /** A dot on the device button: something there wants a look (notifications are off). */
    setDeviceHint(on) {
      $('btn-device').classList.toggle('hint', on);
    },
  };
}

/** Names for displays by where they sit: "Left display", "Right display"… */
export function positionNames(displays) {
  const horizontal =
    Math.max(...displays.map((d) => d.x)) - Math.min(...displays.map((d) => d.x)) >=
    Math.max(...displays.map((d) => d.y)) - Math.min(...displays.map((d) => d.y));
  const key = horizontal ? 'x' : 'y';
  const ordered = [...displays].sort((a, b) => a[key] - b[key]);
  const words = horizontal ? ['Left', 'Middle', 'Right'] : ['Top', 'Middle', 'Bottom'];
  const names = new Map();
  ordered.forEach((d, i) => {
    let name;
    if (displays.length === 1) name = d.builtin ? 'Built-in display' : 'Display';
    else if (displays.length === 2) name = `${words[i === 0 ? 0 : 2]} display`;
    else if (displays.length === 3) name = `${words[i]} display`;
    else name = `Display ${i + 1}`;
    names.set(d.id, name);
  });
  return names;
}
