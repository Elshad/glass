/**
 * agentlens.identify(id, traits): a site says who a signed-in visitor is. Stored as a `$identify` event on the
 * day's visitor, so recordings, errors and timelines can show the person. Nothing is stored on the device; the site
 * calls it on each page while the person is signed in.
 */

export interface Person {
  id: string;
  email?: string;
  name?: string;
  /** Other traits the site sent (plan, company…), strings only. */
  traits?: Record<string, string>;
}

const s = (x: unknown, max: number) => (typeof x === "string" || typeof x === "number" || typeof x === "boolean" ? String(x).trim().slice(0, max) : "");

/** Bounded props for a `$identify` row: id, email, name and up to 8 more short traits (fits the detail column). */
export function identifyProps(raw: unknown): Person | null {
  const r = (raw && typeof raw === "object" ? raw : {}) as Record<string, unknown>;
  const id = s(r.id, 64);
  if (!id) return null;
  const p: Person = { id };
  const email = s(r.email, 120);
  if (email) p.email = email;
  const name = s(r.name, 80);
  if (name) p.name = name;
  const traits: Record<string, string> = {};
  for (const [k, v] of Object.entries(r)) {
    if (k === "id" || k === "email" || k === "name" || Object.keys(traits).length >= 8 || !/^[\w.-]{1,32}$/.test(k)) continue;
    const x = s(v, 80);
    if (x) traits[k] = x;
  }
  if (Object.keys(traits).length) p.traits = traits;
  return p;
}

/** The newest `$identify` per visitor, from rows of { v, d } (detail JSON). */
export function peopleOf(rows: Record<string, unknown>[]): Map<string, Person> {
  const out = new Map<string, Person>();
  for (const r of rows) {
    try {
      const p = identifyProps(JSON.parse(String(r.d ?? "")));
      if (p && r.v) out.set(String(r.v), p);
    } catch { /* skip */ }
  }
  return out;
}

/** How a person is shown: email, else name, else id. */
export const personLabel = (p: Person) => p.email || p.name || p.id;
