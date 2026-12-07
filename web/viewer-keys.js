// Glass's own shortcuts (fullscreen, stats): handled here instead of sent to the computer.
// Each can be rebound or turned off on this device, since any combo may be one an app there
// needs (Ctrl+Shift+F is Find in Files in most editors). Kept as KeyboardEvent.code names.

import { labelFor } from './shortcuts.js';
import { MAC_KEYCODES, physicalCode } from './keymap.js';

const KEY = 'glass.viewerKeys';

export const VIEWER_ACTIONS = [
  { id: 'fullscreen', label: 'Fullscreen', codes: ['ControlLeft', 'ShiftLeft', 'KeyF'] },
  { id: 'stats', label: 'Stats', codes: ['ControlLeft', 'ShiftLeft', 'KeyH'] },
];

const FLAGS = { ControlLeft: 'ctrlKey', AltLeft: 'altKey', ShiftLeft: 'shiftKey', MetaLeft: 'metaKey' };
const MODIFIERS = Object.keys(FLAGS);

/** Saved bindings: { id: codes[] | null (off) }, anything malformed dropped. */
function parse(text) {
  let saved;
  try {
    saved = JSON.parse(text ?? '{}');
  } catch {
    return {};
  }
  if (!saved || typeof saved !== 'object') return {};
  const out = {};
  for (const { id } of VIEWER_ACTIONS) {
    const v = saved[id];
    if (v === null) out[id] = null;
    else if (valid(v)) out[id] = v;
  }
  return out;
}

/** A combo can stand for a Glass shortcut: a key and at least one of Ctrl, Alt or ⌘. */
export function valid(codes) {
  if (!Array.isArray(codes) || !codes.every((c) => typeof c === 'string' && MAC_KEYCODES[c] !== undefined)) return false;
  const keys = codes.filter((c) => !MODIFIERS.includes(c));
  return keys.length === 1 && codes.some((c) => c !== 'ShiftLeft' && MODIFIERS.includes(c));
}

/**
 * @param get () => string | null, the saved bindings
 * @param set (string) => void
 */
export function createViewerKeys({ get, set }) {
  let saved = parse(get());
  const codesOf = (id) => (id in saved ? saved[id] : VIEWER_ACTIONS.find((a) => a.id === id).codes);
  const save = () => set(JSON.stringify(saved));
  return {
    /** The action this keydown is bound to, or undefined. */
    match(e) {
      const key = physicalCode(e);
      for (const { id } of VIEWER_ACTIONS) {
        const codes = codesOf(id);
        // The key itself, not a modifier of the combo going down on its way to it.
        if (!codes || MODIFIERS.includes(key) || !codes.includes(key)) continue;
        if (MODIFIERS.every((m) => e[FLAGS[m]] === codes.includes(m))) return id;
      }
      return undefined;
    },
    /** "⌃⇧F", or '' when off. */
    label(id) {
      const codes = codesOf(id);
      return codes ? labelFor(codes) : '';
    },
    /** codes: the new combo, or null to turn it off. */
    bind(id, codes) {
      if (codes !== null && !valid(codes)) return false;
      // One combo, one action: whatever had it gives it up.
      if (codes) {
        const same = (c) => c && c.length === codes.length && c.every((x) => codes.includes(x));
        for (const a of VIEWER_ACTIONS) if (a.id !== id && same(codesOf(a.id))) saved[a.id] = null;
      }
      saved[id] = codes;
      save();
      return true;
    },
    reset() {
      saved = {};
      save();
    },
    get customized() { return Object.keys(saved).length > 0; },
  };
}
