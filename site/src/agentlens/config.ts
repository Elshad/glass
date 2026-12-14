/**
 * Per-site settings saved from the dashboard (Workers KV), besides metrics: funnels, chart annotations and
 * site settings. Shared by the Worker (validates what gets saved) and the dashboard app.
 */
import { EVENT_NAME } from "./metric.ts";
import { parseCidr } from "./ip.ts";

export interface FunnelStep {
  kind: "page" | "event";
  /** page: exact path, or a prefix ending in "*" ("/docs*"); event: the event name */
  match: string;
  label?: string;
}

export interface FunnelDef {
  id: string;
  name: string;
  steps: FunnelStep[];
  /**
   * visitor: steps must come from the same browser. network: from the same place (IP) on the same day, which
   * links a page view in a browser to, say, a `curl … | sh` install from a terminal.
   */
  link: "visitor" | "network";
}

export interface Annotation {
  id: string;
  /** unix seconds */
  at: number;
  label: string;
}

export interface SiteSettings {
  /** "owner/repo": its GitHub releases show as annotations on every chart */
  githubRepo?: string;
  /** Search Console property ("sc-domain:example.com") read live (and archived daily) when the dashboard has GSC_SERVICE_ACCOUNT */
  searchConsole?: string;
  /** Slack / Discord (or any) webhook for alerts and the weekly digest */
  alertWebhook?: string;
  /** send the weekly digest (Mondays) to the webhook; default on when a webhook is set */
  weeklyDigest?: boolean;
  /** IPs or CIDR ranges (office, agency, QA) left out of every report: their visits are not recorded */
  ignoreIps?: string[];
  /** events whose value is revenue (heatmap revenue, converted filter); default: every own event that carries a value */
  revenueEvents?: string[];
  /** session recordings: off unless set */
  recordings?: RecordingSettings;
  /** your own alerts: fewer than `below` of an event (or less revenue) in the last `hours` */
  alertRules?: AlertRule[];
  /** share of visitors (0-1) whose pages get the beacon; unset = all, 0 = kill switch (pages go out untouched) */
  inject?: number;
  /** secret for `?al_off=<key>`: that one page view goes out untouched, for side-by-side speed checks */
  bypassKey?: string;
}

export interface AlertRule {
  /** an event name, or "revenue" (the site's revenue events' value) */
  metric: string;
  below: number;
  hours: 6 | 24;
}

/** "purchase < 5 / 24h" or "revenue < 1000 / 24h" per line, as typed in settings; bad lines are dropped. */
export function parseAlertRules(textIn: string): AlertRule[] {
  return cleanAlertRules(
    textIn.split(/\n/).map((l) => {
      const m = /^\s*([\w$.:-]{1,64})\s*<\s*([\d.,]+)\s*(?:\/|per|in)?\s*(6|24)?\s*h?\s*$/i.exec(l);
      return m ? { metric: m[1], below: Number(m[2]!.replace(/,/g, "")), hours: m[3] === "6" ? 6 : 24 } : null;
    }),
  );
}
export const alertRuleText = (r: AlertRule) => `${r.metric} < ${r.below} / ${r.hours}h`;

export function cleanAlertRules(x: unknown): AlertRule[] {
  if (!Array.isArray(x)) return [];
  const out: AlertRule[] = [];
  for (const r of x) {
    if (!r || typeof r !== "object") continue;
    const o = r as Record<string, unknown>;
    const metric = text(o.metric, 64), below = Number(o.below);
    if (!(metric === "revenue" || EVENT_NAME.test(metric)) || !Number.isFinite(below) || below <= 0) continue;
    // Revenue is read over 24 hours only.
    out.push({ metric, below: Math.round(below * 100) / 100, hours: metric === "revenue" || o.hours !== 6 ? 24 : 6 });
  }
  return out.slice(0, 10);
}

export interface RecordingSettings {
  /** share of people recorded, 0–1 (0 = off) */
  share: number;
  /** masked (default): page text is replaced by dots unless inside [data-al-unmask]; visible: text as shown. Inputs are always masked. */
  text: "masked" | "visible";
  /** path patterns never recorded (exact, or a prefix ending in "*"), e.g. /checkout*, /account* */
  exclude: string[];
}

export const MAX_IGNORED_IPS = 50;
export const MAX_REVENUE_EVENTS = 8;

/** An A/B test: visitors exposed via agentlens.experiment(id, variant), judged on one goal. */
export interface ExperimentDef {
  /** the experiment name sent in $exposure */
  id: string;
  goal: FunnelStep;
  /** variant everything is compared with; default "control", else the first alphabetically */
  control?: string;
}
export const MAX_EXPERIMENTS = 30;

export const MAX_FUNNELS = 30;
export const MAX_STEPS = 8;
export const MAX_ANNOTATIONS = 300;

const id = (v: unknown) => (typeof v === "string" && /^[\w-]{1,40}$/.test(v) ? v : crypto.randomUUID().slice(0, 12));
const text = (v: unknown, max: number) => (typeof v === "string" ? v.trim().slice(0, max) : "");

export function cleanFunnel(input: unknown): FunnelDef | null {
  if (!input || typeof input !== "object") return null;
  const f = input as Record<string, unknown>;
  const name = text(f.name, 60);
  const steps = (Array.isArray(f.steps) ? f.steps : [])
    .map((s): FunnelStep | null => {
      if (!s || typeof s !== "object") return null;
      const st = s as Record<string, unknown>;
      const kind = st.kind === "event" ? "event" : "page";
      const match = text(st.match, 200);
      if (!match) return null;
      if (kind === "event" && !EVENT_NAME.test(match)) return null;
      if (kind === "page" && !/^\/[^\s'\\]*$/.test(match)) return null;
      const label = text(st.label, 40);
      return label ? { kind, match, label } : { kind, match };
    })
    .filter((s): s is FunnelStep => s !== null)
    .slice(0, MAX_STEPS);
  if (!name || steps.length < 2) return null;
  return { id: id(f.id), name, steps, link: f.link === "network" ? "network" : "visitor" };
}

export function cleanAnnotation(input: unknown): Annotation | null {
  if (!input || typeof input !== "object") return null;
  const a = input as Record<string, unknown>;
  const at = Number(a.at);
  const label = text(a.label, 80);
  if (!label || !Number.isFinite(at) || at < 946684800 || at > 4102444800) return null;
  return { id: id(a.id), at: Math.round(at), label };
}

export function cleanSettings(input: unknown): SiteSettings {
  const s = (input && typeof input === "object" ? input : {}) as Record<string, unknown>;
  const out: SiteSettings = {};
  const repo = text(s.githubRepo, 100);
  if (/^[\w.-]+\/[\w.-]+$/.test(repo)) out.githubRepo = repo;
  const gsc = text(s.searchConsole, 120);
  if (/^(sc-domain:[a-z0-9.-]+|https?:\/\/[^\s'"]+)$/.test(gsc)) out.searchConsole = gsc;
  const hook = text(s.alertWebhook, 300);
  if (/^https:\/\/[^\s'"<>]+$/.test(hook)) out.alertWebhook = hook;
  if (s.weeklyDigest === false) out.weeklyDigest = false;
  const ips = [...new Set((Array.isArray(s.ignoreIps) ? s.ignoreIps : []).map((x) => text(x, 50)).filter((x) => x && parseCidr(x)))].slice(0, MAX_IGNORED_IPS);
  if (ips.length) out.ignoreIps = ips;
  const rev = [...new Set((Array.isArray(s.revenueEvents) ? s.revenueEvents : []).map((x) => text(x, 64)).filter((x) => EVENT_NAME.test(x)))].slice(0, MAX_REVENUE_EVENTS);
  if (rev.length) out.revenueEvents = rev;
  const rec = cleanRecordings(s.recordings);
  if (rec) out.recordings = rec;
  const rules = cleanAlertRules(s.alertRules);
  if (rules.length) out.alertRules = rules;
  const inject = cleanShare(s.inject);
  if (inject !== undefined) out.inject = inject;
  const key = text(s.bypassKey, 64);
  if (/^[A-Za-z0-9_-]{16,64}$/.test(key)) out.bypassKey = key;
  return out;
}

/** A share in 0..1 (rounded to 0.1%); anything unusable is undefined, which means "everyone". */
export function cleanShare(x: unknown): number | undefined {
  if (x === undefined || x === null || x === "") return undefined;
  const n = Number(x);
  if (!Number.isFinite(n)) return undefined;
  const v = Math.round(Math.min(1, Math.max(0, n)) * 1000) / 1000;
  return v >= 1 ? undefined : v;
}

export function cleanRecordings(x: unknown): RecordingSettings | undefined {
  if (!x || typeof x !== "object") return undefined;
  const o = x as Record<string, unknown>;
  const share = Number(o.share);
  if (!Number.isFinite(share) || share <= 0) return undefined;
  const exclude = [...new Set((Array.isArray(o.exclude) ? o.exclude : []).map((p) => text(p, 120)).filter((p) => /^\/[^\s'"<>\\]*$/.test(p)))].slice(0, 20);
  return { share: Math.min(1, Math.max(0.001, share)), text: o.text === "visible" ? "visible" : "masked", exclude };
}

const list = <T,>(input: unknown, clean: (x: unknown) => T | null, max: number, key: (t: T) => string): T[] => {
  if (!Array.isArray(input)) return [];
  const seen = new Set<string>();
  return input
    .map(clean)
    .filter((x): x is T => x !== null && !seen.has(key(x)) && (seen.add(key(x)), true))
    .slice(0, max);
};
export function cleanExperiment(input: unknown): ExperimentDef | null {
  if (!input || typeof input !== "object") return null;
  const e = input as Record<string, unknown>;
  const id = text(e.id, 48);
  if (!id || /['\\]/.test(id)) return null;
  const f = cleanFunnel({ name: "x", steps: [e.goal, e.goal] });
  if (!f) return null;
  const control = text(e.control, 32);
  return control ? { id, goal: f.steps[0]!, control } : { id, goal: f.steps[0]! };
}
export const cleanExperiments = (input: unknown) => list(input, cleanExperiment, MAX_EXPERIMENTS, (e) => e.id);
export const cleanFunnels = (input: unknown) => list(input, cleanFunnel, MAX_FUNNELS, (f) => f.id);
export const cleanAnnotations = (input: unknown) => list(input, cleanAnnotation, MAX_ANNOTATIONS, (a) => a.id);

/** Does a page path match a funnel step's pattern? ("/docs*" matches "/docs" and "/docs/anything") */
export function pathMatches(pattern: string, path: string): boolean {
  if (pattern.endsWith("*")) return path.startsWith(pattern.slice(0, -1));
  const strip = (p: string) => (p.length > 1 ? p.replace(/\/+$/, "") : p);
  return strip(pattern) === strip(path);
}
