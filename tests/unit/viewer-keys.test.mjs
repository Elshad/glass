import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createViewerKeys, valid } from '../../web/viewer-keys.js';

const store = (initial = null) => {
  let v = initial;
  return { get: () => v, set: (x) => { v = x; }, peek: () => v };
};
const ev = (code, mods = {}) => ({ code, key: code, ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, ...mods });

test('defaults: Ctrl+Shift+F is fullscreen, Ctrl+Shift+H stats, nothing else', () => {
  const keys = createViewerKeys(store());
  assert.equal(keys.match(ev('KeyF', { ctrlKey: true, shiftKey: true })), 'fullscreen');
  assert.equal(keys.match(ev('KeyH', { ctrlKey: true, shiftKey: true })), 'stats');
  assert.equal(keys.match(ev('KeyF', { ctrlKey: true })), undefined);
  assert.equal(keys.match(ev('KeyF', { ctrlKey: true, shiftKey: true, altKey: true })), undefined);
  assert.equal(keys.label('fullscreen'), '⌃⇧F');
  // Pressing the combo: Shift going down (with Ctrl held) is not it yet.
  assert.equal(keys.match(ev('ShiftLeft', { ctrlKey: true, shiftKey: true })), undefined);
});

test('rebinding moves the action, off frees the combo, and both persist', () => {
  const s = store();
  const keys = createViewerKeys(s);
  assert.ok(keys.bind('fullscreen', ['ControlLeft', 'AltLeft', 'KeyF']));
  assert.ok(keys.bind('stats', null));
  assert.equal(keys.match(ev('KeyF', { ctrlKey: true, shiftKey: true })), undefined);
  assert.equal(keys.match(ev('KeyF', { ctrlKey: true, altKey: true })), 'fullscreen');
  assert.equal(keys.match(ev('KeyH', { ctrlKey: true, shiftKey: true })), undefined);
  assert.equal(keys.label('stats'), '');
  const again = createViewerKeys(store(s.peek()));
  assert.equal(again.match(ev('KeyF', { ctrlKey: true, altKey: true })), 'fullscreen');
  again.reset();
  assert.equal(again.match(ev('KeyF', { ctrlKey: true, shiftKey: true })), 'fullscreen');
});

test('one combo, one action; a combo needs Ctrl, Alt or ⌘', () => {
  const keys = createViewerKeys(store());
  keys.bind('stats', ['ControlLeft', 'ShiftLeft', 'KeyF']);
  assert.equal(keys.match(ev('KeyF', { ctrlKey: true, shiftKey: true })), 'stats');
  assert.equal(keys.label('fullscreen'), '');
  assert.equal(valid(['ShiftLeft', 'KeyF']), false);
  assert.equal(valid(['KeyF']), false);
  assert.equal(keys.bind('stats', ['KeyF']), false);
});

test('bad saved data falls back to defaults', () => {
  const keys = createViewerKeys(store('{"fullscreen":["Nope"],"stats":5'));
  assert.equal(keys.label('fullscreen'), '⌃⇧F');
});
