/**
 * A user-defined metric: which events count, how to measure them, and how to slice them.
 * Shared by the dashboard Worker (validates what gets saved) and the dashboard app (computes and draws it).
 */
export interface MetricDef {
  id: string;
  name: string;
  /** event names to include (OR) */
  events: string[];
  /** count = every event, unique = distinct visitors, sum = sum of the event value */
  measure: "count" | "unique" | "sum";
  /** all = anyone/anything (scripts, agents, apps), people = humans in a browser only */
  audience: "all" | "people";
  /** only events whose property (or built-in dimension) equals this value */
  filter?: { key: string; value: string };
  /** split the metric by these properties or built-in dimensions (shown as tabs), e.g. ["version", "from", "$who"] */
  breakdowns?: string[];
  chart: "line" | "bar";
}

export const EVENT_NAME = /^\$?[\w.:\-/ ]{1,64}$/; // "$error", "$outbound"… are automatic events
const KEY = /^\$?[\w.:-]{1,64}$/; // "$country" etc. are built-in dimensions; anything else is an event property
const MEASURES = ["count", "unique", "sum"] as const;
const AUDIENCES = ["all", "people"] as const;
const CHARTS = ["line", "bar"] as const;
export const MAX_METRICS = 40;
export const MAX_BREAKDOWNS = 5;

const oneOf = <T extends string>(v: unknown, ok: readonly T[], d: T): T => (ok.includes(v as T) ? (v as T) : d);

/** Returns a clean definition, or null if it can't be used. Never trusts the client. */
export function cleanMetric(input: unknown): MetricDef | null {
  if (!input || typeof input !== "object") return null;
  const m = input as Record<string, unknown>;
  const name = typeof m.name === "string" ? m.name.trim().slice(0, 60) : "";
  const events = Array.isArray(m.events) ? [...new Set(m.events.filter((e): e is string => typeof e === "string" && EVENT_NAME.test(e)))].slice(0, 12) : [];
  if (!name || !events.length) return null;
  const id = typeof m.id === "string" && /^[\w-]{1,40}$/.test(m.id) ? m.id : crypto.randomUUID().slice(0, 12);
  const out: MetricDef = {
    id,
    name,
    events,
    measure: oneOf(m.measure, MEASURES, "count"),
    audience: oneOf(m.audience, AUDIENCES, "all"),
    chart: oneOf(m.chart, CHARTS, "line"),
  };
  const f = m.filter as Record<string, unknown> | undefined;
  if (f && typeof f.key === "string" && KEY.test(f.key) && typeof f.value === "string" && f.value.length <= 200) out.filter = { key: f.key, value: f.value };
  // `breakdown` (one key) is the older form; it becomes the first of `breakdowns`.
  const keys = [...(Array.isArray(m.breakdowns) ? m.breakdowns : []), ...(typeof m.breakdown === "string" ? [m.breakdown] : [])];
  const breakdowns = [...new Set(keys.filter((k): k is string => typeof k === "string" && KEY.test(k)))].slice(0, MAX_BREAKDOWNS);
  if (breakdowns.length) out.breakdowns = breakdowns;
  return out;
}

export function cleanMetrics(input: unknown): MetricDef[] {
  if (!Array.isArray(input)) return [];
  const seen = new Set<string>();
  return input
    .map(cleanMetric)
    .filter((m): m is MetricDef => m !== null && !seen.has(m.id) && (seen.add(m.id), true))
    .slice(0, MAX_METRICS);
}
