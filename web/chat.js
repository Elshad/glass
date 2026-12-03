// Chat between viewers and the person at the computer: a toolbar button with an unread
// dot and a small popover. Messages from others also pop up as toasts while it's closed.

import './vendor/ui-sdk/web/popover.js';
import './vendor/ui-sdk/web/input.js';
import './vendor/ui-sdk/web/button.js';

const MAX_MESSAGES = 200;

export function createChat({ onSend, toast }) {
  const trigger = document.createElement('ui-popover-trigger');
  trigger.setAttribute('for', 'chat-popover');
  trigger.innerHTML = '<button id="btn-chat" type="button" title="Chat"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a8 8 0 0 1-11.6 7.1L4 20.5l1.4-4.6A8 8 0 1 1 21 12z"/></svg><span class="dot hidden"></span></button>';
  const button = trigger.firstElementChild;
  // With drawing and recording: things for everyone connected.
  document.querySelector('#tb-together .tb-items').prepend(trigger);

  const popover = document.createElement('ui-popover');
  popover.id = 'chat-popover';
  popover.innerHTML = `
    <ui-popover-content id="chat-panel" class="panel glass" aria-label="Chat" anchor="#toolbar" side="bottom" align="end" side-offset="8" collision-padding="10" initial-focus="input" hidden>
      <p class="note">Messages go to the person at this computer and anyone else viewing.</p>
      <ol class="chat-log"></ol>
      <form class="chat-form">
        <ui-input><input name="text" autocomplete="off" placeholder="Message" aria-label="Message" maxlength="2000"></ui-input>
        <ui-button><button type="submit">Send</button></ui-button>
      </form>
    </ui-popover-content>`;
  document.body.append(popover);
  const panel = popover.querySelector('#chat-panel');
  const list = panel.querySelector('.chat-log');
  const empty = panel.querySelector('.note');
  const form = panel.querySelector('form');
  const field = form.querySelector('input');

  const dot = button.querySelector('.dot');
  const isOpen = () => popover.open;
  popover.addEventListener('openchange', (e) => {
    if (!e.detail.value) return;
    dot.classList.add('hidden');
    requestAnimationFrame(() => list.lastElementChild?.scrollIntoView({ block: 'end' }));
  });
  form.addEventListener('submit', (e) => {
    e.preventDefault();
    const text = field.value.trim();
    if (!text) return;
    onSend(text);
    add({ from: 'You', text, mine: true });
    field.value = '';
  });

  function add({ from, text, mine = false }) {
    empty.classList.add('hidden');
    const item = document.createElement('li');
    item.className = mine ? 'mine' : '';
    const who = document.createElement('b');
    who.textContent = from;
    const body = document.createElement('span');
    body.textContent = text;
    item.append(who, body);
    list.append(item);
    while (list.children.length > MAX_MESSAGES) list.firstElementChild.remove();
    if (isOpen()) item.scrollIntoView({ block: 'end' });
  }

  return {
    /** A message from the host or another viewer. */
    receive({ from, text }) {
      add({ from, text });
      if (!isOpen()) {
        dot.classList.remove('hidden');
        toast({ text: `${from}: ${text}`, icon: 'chat', timeout: 6000, action: { label: 'Reply', run: () => popover.api.open() } });
      }
    },
    setAvailable(on) {
      button.classList.toggle('hidden', !on);
      if (!on && isOpen()) popover.api.close();
    },
    open() {
      popover.api.open();
    },
  };
}
