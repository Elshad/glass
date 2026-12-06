// What this browser last had on each computer: which display (or all of them), sharp
// text, picture size and Claude's chat setup. Kept per machine, so an iPad that reads
// documents on the office Mac and plays games on the Linux box gets each one back as it
// left it. Only this browser's storage, never sent anywhere.

const PREFIX = 'glass.view.';

/** A display that may come back under another number (a reconnected monitor). */
export function displayKey(d) {
  if (d.builtin) return 'builtin';
  if (d.main) return 'main';
  return `${Math.round(d.x)},${Math.round(d.y)},${d.width}x${d.height}`;
}

/** The display a remembered choice means now: 'all', a display's id, or undefined. */
export function findDisplay(saved, displays) {
  if (!saved || !displays.length) return undefined;
  if (saved === 'all') return displays.length > 1 ? 'all' : undefined;
  const byId = displays.find((d) => d.id === saved.id && (!saved.key || displayKey(d) === saved.key));
  return (byId ?? displays.find((d) => saved.key && displayKey(d) === saved.key))?.id;
}

export function createViewMemory(storage) {
  const read = (machine) => {
    try {
      const v = JSON.parse(storage((s) => s.getItem(PREFIX + machine)) ?? 'null');
      return v && typeof v === 'object' ? v : {};
    } catch {
      return {};
    }
  };
  return {
    get: read,
    /** Merges `patch` into what's kept for `machine` (`undefined` values remove a field). */
    set(machine, patch) {
      const v = { ...read(machine), ...patch };
      for (const k of Object.keys(v)) if (v[k] === undefined) delete v[k];
      storage((s) => s.setItem(PREFIX + machine, JSON.stringify(v)));
    },
  };
}
