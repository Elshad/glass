// Phones and tablets: a row of the keys their on-screen keyboards lack (Esc, Tab, arrows),
// riding on top of the keyboard while it's up; and the keyboard brought up by itself when
// the computer says a text field has the focus (`textFocus`, see the host's text_focus.rs).
//
// Phones show a keyboard only for a field focused in a tap (iOS) or soon after one
// (Android), and the computer's answer comes later. So a tap on the screen focuses the
// hidden field with `inputmode="none"` (focused, no keyboard), and the answer only turns
// the keyboard on: `inputmode` back to text. Where that doesn't bring it up, a button does.

import './vendor/ui-sdk/web/toolbar.js';
import './vendor/ui-sdk/web/button.js';

const AUTO_KEY = 'glass.autoKeyboard';
const REPEAT_DELAY_MS = 400;
const REPEAT_EVERY_MS = 60;
// The visible area shrinks at least this much when an on-screen keyboard is up.
const KEYBOARD_MIN_PX = 120;
const BAR_GAP_PX = 6; // under the row of keys (its margin)

/**
 * @param onKeyboard  told what the on-screen keyboard leaves visible ({ top, bottom }, page
 *                    pixels) while it's up, and undefined once it's gone
 */
export function createKeyBar({ keySink, screens, sendCombo, K, storage, watch, onKeyboard = () => {} }) {
  const vv = window.visualViewport;
  let auto = storage((s) => s.getItem(AUTO_KEY)) !== '0';
  let canInput = false;
  let hostTells = true; // the computer can say when a text field has the focus (not Linux)
  let opened = false; // this brought the keyboard up (so it puts it away too)
  let baseline = vv?.height ?? innerHeight; // the visible height with no keyboard
  let pageHeight = innerHeight; // and the page's own

  const focused = () => document.activeElement === keySink;
  const armed = () => auto && canInput && hostTells;
  const quiet = () => keySink.inputMode === 'none'; // focused for later, no keyboard
  const keyboardUp = () => focused() && !quiet() && !!vv && vv.height < baseline - KEYBOARD_MIN_PX;

  // Its buttons act on pointerdown and never take focus, so the keyboard stays up.
  const bar = document.createElement('ui-toolbar');
  bar.id = 'key-bar';
  bar.className = 'glass hidden';
  bar.setAttribute('aria-label', 'Keys');
  const item = (b) => {
    const wrap = document.createElement('ui-toolbar-button');
    wrap.append(b);
    bar.append(wrap);
  };
  const keys = [
    ['Escape', '⎋', [K.Escape], false],
    ['Tab', '⇥', [K.Tab], false],
    ['Left', '←', [K.ArrowLeft], true],
    ['Up', '↑', [K.ArrowUp], true],
    ['Down', '↓', [K.ArrowDown], true],
    ['Right', '→', [K.ArrowRight], true],
  ];
  for (const [label, text, codes, repeats] of keys) {
    const b = document.createElement('button');
    b.type = 'button';
    b.textContent = text;
    b.title = label;
    b.setAttribute('aria-label', label);
    let timer;
    const stop = () => clearTimeout(timer);
    b.addEventListener('pointerdown', (e) => {
      e.preventDefault(); // keep the keyboard up
      stop();
      sendCombo(codes);
      if (!repeats) return;
      const again = () => { sendCombo(codes); timer = setTimeout(again, REPEAT_EVERY_MS); };
      timer = setTimeout(again, REPEAT_DELAY_MS);
    });
    for (const ev of ['pointerup', 'pointercancel', 'pointerleave']) b.addEventListener(ev, stop);
    b.addEventListener('contextmenu', (e) => e.preventDefault());
    item(b);
  }
  const hide = document.createElement('button');
  hide.type = 'button';
  hide.className = 'hide';
  hide.title = 'Hide keyboard';
  hide.setAttribute('aria-label', 'Hide keyboard');
  hide.innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m6 9 6 6 6-6"/></svg>';
  hide.addEventListener('pointerdown', (e) => e.preventDefault());
  hide.addEventListener('click', () => {
    keySink.inputMode = 'none';
    keySink.blur();
  });
  item(hide);

  // iOS brings the keyboard up only inside a tap: when focusing from a message didn't, this
  // button does it in one tap.
  const chip = document.createElement('button');
  chip.id = 'key-chip';
  chip.type = 'button';
  chip.className = 'glass hidden';
  chip.innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="6" width="20" height="12" rx="2"/><path d="M6 10h.01M10 10h.01M14 10h.01M18 10h.01M7 14h10"/></svg><span>Keyboard</span>';
  let chipTimer;
  const hideChip = () => { clearTimeout(chipTimer); chip.classList.add('hidden'); };
  const showChip = () => {
    chip.classList.remove('hidden');
    clearTimeout(chipTimer);
    chipTimer = setTimeout(hideChip, 6000);
  };
  chip.addEventListener('pointerdown', (e) => e.preventDefault());
  const chipWrap = document.createElement('ui-button');
  chipWrap.append(chip);
  chip.addEventListener('click', () => {
    hideChip();
    // Blur before inputmode: blurring sets it back to "none".
    keySink.blur();
    keySink.inputMode = '';
    keySink.focus({ preventScroll: true });
    opened = true;
  });
  document.body.append(bar, chipWrap);

  let frame = 0;
  function place() {
    frame = 0;
    if (vv && (!focused() || quiet())) baseline = vv.height;
    const up = keyboardUp();
    // Some browsers shrink the page for the keyboard: the picture keeps its size, and slides.
    if (!up) pageHeight = innerHeight;
    screens.style.height = up && innerHeight < pageHeight ? `${pageHeight}px` : '';
    bar.classList.toggle('hidden', !up);
    if (up) {
      hideChip();
      // Above the keyboard: the layout viewport's bottom is behind it.
      bar.style.bottom = `${Math.max(0, innerHeight - vv.height - vv.offsetTop)}px`;
      onKeyboard({ top: vv.offsetTop, bottom: vv.offsetTop + vv.height - bar.offsetHeight - BAR_GAP_PX });
    } else {
      onKeyboard(undefined);
    }
  }
  const schedule = () => { if (!frame) frame = requestAnimationFrame(place); };
  vv?.addEventListener('resize', schedule);
  vv?.addEventListener('scroll', schedule);
  addEventListener('orientationchange', () => { baseline = 0; setTimeout(() => { if (!focused()) baseline = vv?.height ?? innerHeight; schedule(); }, 400); });
  keySink.addEventListener('focus', schedule);
  keySink.addEventListener('blur', () => {
    opened = false;
    // Switching back to this app focuses it again: with the keyboard off, unless asked for.
    keySink.inputMode = armed() ? 'none' : '';
    schedule();
  });
  // A tap on the screen: be focused, keyboard off, ready for the answer about it. (Inside
  // the tap, where iOS lets a field take the focus.)
  const arm = () => {
    if (!armed() || focused()) return;
    keySink.inputMode = 'none';
    keySink.focus({ preventScroll: true });
  };
  screens.addEventListener('touchend', () => arm(), { capture: true, passive: true });
  // The mouse events iOS sends after a tap would move the focus to the (focusable) screen.
  screens.addEventListener('mousedown', (e) => {
    if (armed() && focused()) e.preventDefault();
  }, { capture: true });
  screens.addEventListener('click', () => arm(), { capture: true });

  const sendWatch = () => watch(armed());

  return {
    /** Connected: whether this viewer can type at all. */
    connected(input) {
      canInput = input;
      sendWatch();
    },
    /** Whether the computer can say when a text field has the focus (Linux can't). */
    setHostTells(tells) {
      hostTells = tells;
      sendWatch();
      if (!tells) {
        hideChip();
        if (focused() && quiet()) keySink.blur();
      }
    },
    get available() { return hostTells; },
    get auto() { return auto; },
    setAuto(on) {
      auto = on;
      storage((s) => s.setItem(AUTO_KEY, on ? '1' : '0'));
      sendWatch();
      if (!on) {
        hideChip();
        if (focused() && quiet()) keySink.blur();
      }
    },
    /** The computer says a text field has the keyboard (or no longer does). */
    textFocus(on) {
      if (!armed()) return;
      if (on) {
        if (keyboardUp()) return;
        keySink.inputMode = '';
        if (!focused()) keySink.focus({ preventScroll: true });
        opened = true;
        setTimeout(() => { if (!keyboardUp()) showChip(); }, 600);
      } else {
        hideChip();
        // Keyboard off, still focused: the next field can bring it back without a tap.
        if (opened && focused()) keySink.inputMode = 'none';
        opened = false;
      }
    },
  };
}
