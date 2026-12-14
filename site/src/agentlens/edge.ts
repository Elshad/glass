/**
 * Edge tests and surveys on the hot path: what a site runs (read from the dashboard, cached in memory) and how a
 * variant is applied to a page. Page HTML never waits on the network and nothing throws into the request: with no
 * config yet, or a bad selector, the page goes out untouched.
 */
import { BLOCKED_TAGS, cleanEdgeTests, type EdgeTest, type VariantDef } from "./variants.ts";
import { cleanSurveys, type Survey } from "./surveys.ts";
import { cleanIgnoreList, type IgnoreList } from "./ip.ts";
import { cleanRecordings, cleanShare, type RecordingSettings } from "./config.ts";
import { logErr, type AgentLensEnv } from "./shared.ts";

const TTL_MS = 60_000;
/** How long a colo keeps a site's config in the Cache API: a fresh Worker instance reads it there in about a millisecond. */
const COLO_TTL_S = 600;
export interface SiteConfig {
  tests: EdgeTest[];
  surveys: Survey[];
  /** networks whose visits are not recorded (hashed) */
  ignore: IgnoreList | null;
  /** session recordings, when the site turned them on */
  rec: RecordingSettings | null;
  /** share of visitors whose pages get the beacon (1 = all, 0 = kill switch) */
  inject: number;
  /** SHA-256 (hex) of the site's `?al_off=` key, if it set one */
  bypass: string | null;
}
const cache = new Map<string, { at: number } & SiteConfig>();
const NONE: SiteConfig = { tests: [], surveys: [], ignore: null, rec: null, inject: 1, bypass: null };

const loading = new Map<string, Promise<void>>();
const coloKey = (host: string) => new Request(`https://agentlens-config.internal/${encodeURIComponent(host)}`);
const colo = (): Cache | null => (typeof caches !== "undefined" && (caches as unknown as { default?: Cache }).default) || null;

/** Start one refresh per host at a time; a failure keeps what was there and waits a TTL before trying again. */
function load(env: AgentLensEnv, host: string, ctx: ExecutionContext): Promise<void> {
  let p = loading.get(host);
  if (!p) {
    p = (async () => {
      // A new instance first looks in this colo's cache, then asks the dashboard.
      if (!cache.has(host)) {
        const hit = await colo()?.match(coloKey(host)).catch(() => undefined);
        if (hit) {
          const at = Number(hit.headers.get("x-al-at")) || 0;
          setConfig(host, (await hit.json().catch(() => ({}))) as RawConfig, at);
          if (Date.now() - at < TTL_MS) return;
        }
      }
      await refresh(env.AL_DASHBOARD!, host, fetch, ctx);
    })()
      .catch((err) => {
        const c = cache.get(host);
        if (c) c.at = Date.now();
        logErr("variants_refresh_failed")(err);
      })
      .finally(() => loading.delete(host));
    loading.set(host, p);
    ctx.waitUntil(p);
  }
  return p;
}

/** Tests and surveys for a host, from memory. A stale or missing entry is refreshed in the background for later requests. */
export function configFor(env: AgentLensEnv, host: string, ctx: ExecutionContext, now = Date.now()): SiteConfig {
  if (!env.AL_DASHBOARD) return NONE;
  const c = cache.get(host);
  if (!c || now - c.at > TTL_MS) void load(env, host, ctx);
  return c ?? NONE;
}

/**
 * configFor, but a Worker instance that has nothing for the host yet waits for it (up to `waitMs`) instead of
 * answering with nothing. Only for requests nobody is waiting on to render a page (recording uploads): page HTML
 * never waits, it uses warmConfig + configNow.
 */
export async function configLoaded(env: AgentLensEnv, host: string, ctx: ExecutionContext, waitMs = 1500): Promise<SiteConfig> {
  if (env.AL_DASHBOARD && !cache.has(host)) await Promise.race([load(env, host, ctx), new Promise((r) => setTimeout(r, waitMs))]);
  return configFor(env, host, ctx);
}

/**
 * Start loading a host's config before the origin is asked for the page, so on a fresh instance the load runs
 * alongside the origin request instead of after it. Resolves to the config once loaded (or NONE on failure).
 */
export function warmConfig(env: AgentLensEnv, host: string, ctx: ExecutionContext): Promise<SiteConfig> {
  if (!env.AL_DASHBOARD) return Promise.resolve(NONE);
  if (cache.has(host)) return Promise.resolve(configFor(env, host, ctx));
  return load(env, host, ctx).then(() => configFor(env, host, ctx));
}

/** The warmed config if it has already arrived, otherwise what memory holds right now. Never waits. */
export async function configNow(env: AgentLensEnv, host: string, ctx: ExecutionContext, warm: Promise<SiteConfig>): Promise<SiteConfig> {
  const now = configFor(env, host, ctx);
  // Both settled: race takes the first listed. `warm` still pending: the already-resolved fallback wins.
  return Promise.race([warm, Promise.resolve(now)]);
}

export const testsFor = (env: AgentLensEnv, host: string, ctx: ExecutionContext, now = Date.now()): EdgeTest[] => configFor(env, host, ctx, now).tests;

interface RawConfig { tests?: unknown; surveys?: unknown; ignore?: unknown; rec?: unknown; inject?: unknown; bypass?: unknown }

function setConfig(host: string, body: RawConfig, at = Date.now()): void {
  const inject = cleanShare(body.inject);
  cache.set(host, {
    at,
    tests: cleanEdgeTests(body.tests),
    surveys: cleanSurveys(body.surveys),
    ignore: cleanIgnoreList(body.ignore),
    rec: cleanRecordings(body.rec) ?? null,
    inject: inject === undefined ? 1 : inject,
    bypass: typeof body.bypass === "string" && /^[0-9a-f]{64}$/.test(body.bypass) ? body.bypass : null,
  });
}

export async function refresh(dashboard: string, host: string, f: typeof fetch = fetch, ctx?: ExecutionContext): Promise<void> {
  const u = new URL("/api/public/variants", dashboard);
  u.searchParams.set("host", host);
  const res = await f(u, { signal: AbortSignal.timeout(3000) });
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  const text = await res.text();
  const at = Date.now();
  setConfig(host, JSON.parse(text) as RawConfig, at);
  const c = colo();
  if (c) {
    const put = c.put(coloKey(host), new Response(text, { headers: { "content-type": "application/json", "cache-control": `public, max-age=${COLO_TTL_S}`, "x-al-at": String(at) } })).catch(() => {});
    if (ctx) ctx.waitUntil(put);
  }
}

/** For tests. */
export const resetVariantCache = () => { cache.clear(); loading.clear(); };

/** Register a variant's changes on a rewriter. Text is escaped by HTMLRewriter; blocked elements are skipped. */
export function applyVariant(rw: HTMLRewriter, variant: VariantDef): HTMLRewriter {
  for (const op of variant.ops) {
    try {
      rw.on(op.selector, {
        element(el) {
          if (BLOCKED_TAGS.has(el.tagName.toLowerCase())) return;
          if (op.action === "text") el.setInnerContent(op.value);
          else if (op.attr) el.setAttribute(op.attr, op.value);
        },
      });
    } catch (err) {
      // A selector HTMLRewriter can't parse: skip this change, keep the page.
      console.error(JSON.stringify({ msg: "variant_selector_rejected", selector: op.selector, err: String(err) }));
    }
  }
  return rw;
}
