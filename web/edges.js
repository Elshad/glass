// Screen edges: shrink the picture a little from each side, as a TV's picture size does, for
// a screen whose edges are hidden or hard to reach. On top of any room kept for system bars.
// Kept per device; #screens' padding reads the --edge-* variables.

import './vendor/ui-sdk/web/slider.js';
import './vendor/ui-sdk/web/button.js';

const KEY = 'glass.edges';
const MAX = 120;
const SIDES = [
  { key: 'top', label: 'Top' },
  { key: 'bottom', label: 'Bottom' },
  { key: 'sides', label: 'Left and right' },
];
const NONE = { top: 0, bottom: 0, sides: 0 };

function load() {
  try {
    const v = JSON.parse(localStorage.getItem(KEY));
    return Object.fromEntries(SIDES.map(({ key }) => [key, Math.min(MAX, Math.max(0, Number(v?.[key]) || 0))]));
  } catch {
    return { ...NONE };
  }
}

export function createEdges() {
  let edges = load();
  const root = document.documentElement;
  function apply() {
    root.style.setProperty('--edge-top', `${edges.top}px`);
    root.style.setProperty('--edge-bottom', `${edges.bottom}px`);
    root.style.setProperty('--edge-sides', `${edges.sides}px`);
  }
  function save() {
    try { localStorage.setItem(KEY, JSON.stringify(edges)); } catch {}
  }
  apply();

  const frame = document.createElement('div');
  frame.id = 'edges-frame';
  frame.className = 'hidden';
  frame.setAttribute('aria-hidden', 'true');
  frame.innerHTML = '<i></i><i></i><i></i><i></i>';

  const panel = document.createElement('section');
  panel.id = 'edges';
  panel.className = 'glass hidden';
  panel.setAttribute('aria-label', 'Screen edges');
  panel.innerHTML = `
    <header><h2>Screen edges</h2><p>Bring the picture in until its corners show.</p></header>
    ${SIDES.map(({ key, label }) => `
      <ui-slider data-edge="${key}" default-value="0" min="0" max="${MAX}" step="2" large-step="10">
        <div class="row"><span aria-hidden="true">${label}</span><ui-slider-value></ui-slider-value></div>
        <ui-slider-control><ui-slider-track><ui-slider-indicator></ui-slider-indicator><ui-slider-thumb aria-label="${label}"></ui-slider-thumb></ui-slider-track></ui-slider-control>
      </ui-slider>`).join('')}
    <footer>
      <ui-button><button type="button" class="reset">Reset</button></ui-button>
      <ui-button><button type="button" class="done">Done</button></ui-button>
    </footer>`;
  const sliders = new Map();
  for (const { key } of SIDES) {
    const slider = panel.querySelector(`[data-edge="${key}"]`);
    sliders.set(key, slider);
    slider.addEventListener('valuechange', (e) => {
      edges = { ...edges, [key]: e.detail.value };
      apply();
    });
    slider.addEventListener('valuecommit', save);
  }
  const show = () => customElements.whenDefined('ui-slider').then(() => {
    for (const [key, slider] of sliders) slider.value = edges[key];
  });
  panel.querySelector('.reset').addEventListener('click', () => {
    edges = { ...NONE };
    apply();
    save();
    show();
  });
  panel.querySelector('.done').addEventListener('click', () => close());
  // Keys here adjust the sliders, not the remote keyboard.
  for (const type of ['keydown', 'keyup', 'keypress']) {
    panel.addEventListener(type, (e) => {
      e.stopPropagation();
      if (type === 'keydown' && e.key === 'Escape') close();
    });
  }
  document.body.append(frame, panel);

  function open() {
    show();
    frame.classList.remove('hidden');
    panel.classList.remove('hidden');
    requestAnimationFrame(() => panel.querySelector('ui-slider-thumb input')?.focus({ preventScroll: true }));
  }
  function close() {
    frame.classList.add('hidden');
    panel.classList.add('hidden');
  }

  return {
    open,
    close,
    /** For the menu: what's set, or that nothing is. */
    summary() {
      const set = SIDES.filter(({ key }) => edges[key]);
      return set.length ? set.map(({ key, label }) => `${label.split(' ')[0].toLowerCase()} ${edges[key]}`).join(' · ') : 'the picture fills the screen';
    },
  };
}
