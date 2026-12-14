import { classifyRequest } from "./classify.ts";
import { signToken, visitorId } from "./crypto.ts";
import { aiSource, hostOf } from "./referrer.ts";
import type { Verdict } from "./taxonomy.ts";
import { packClient, parseClient } from "./ua.ts";
import { BEACON_JS, EARLY_JS } from "./beacon.ts";
import { handleBeacon } from "./beacon-handler.ts";
import { verifyIdentity } from "./identity.ts";
import { geoOf, logErr, projectOf, write, type AgentLensEnv, type ObserveOptions } from "./shared.ts";
import { assign, visitContext } from "./variants.ts";
import { pickSurvey } from "./surveys.ts";
import { applyVariant, configFor, configNow, warmConfig, type SiteConfig } from "./edge.ts";
import { isIgnored } from "./ip.ts";
import { SURVEY_JS, SURVEY_SCRIPT, surveyTag } from "./survey.ts";
import { handleRecording, recorded, recorderScript, recorderTag, REC_SCRIPT, REC_UPLOAD } from "./recording.ts";

export type { AgentLensEnv, ObserveOptions };

type Next = (req: Request) => Promise<Response>;

const ASSET = /\.(?:js|mjs|css|png|jpe?g|gif|webp|avif|svg|ico|woff2?|ttf|otf|map|mp4|webm|mp3|wav)$/i;
const BEACON_PATH = "/_al/s.js";
const EVENT_PATH = "/_al/e";
const TOKEN_PATH = "/_al/t";
/** Pages never rewritten: Shopify checkout and its pixel sandbox (the custom pixel in scripts/shopify-pixel.js covers checkout). */
export const NO_INJECT = /^\/(checkouts?(\/|$)|wpm[@/]|web-pixels)/;

/** Wrap any fetch handler: classify, pass through, inject beacon, record off the hot path. */
export async function observe(req: Request, env: AgentLensEnv, ctx: ExecutionContext, next: Next, opts: ObserveOptions = {}): Promise<Response> {
  // No secret = no salt for visitor hashes or token signing: stay out of the way entirely.
  if (!env.AL_SECRET) return next(req);
  const url = new URL(req.url);
  if (url.pathname === BEACON_PATH) return beaconScript();
  if (url.pathname === SURVEY_SCRIPT) return script(SURVEY_JS);
  if (url.pathname === EVENT_PATH) return handleBeacon(req, env, ctx, opts);
  if (url.pathname === TOKEN_PATH) return freshToken(req, env.AL_SECRET, url.hostname);
  if (url.pathname === REC_SCRIPT) return recorderScript(env, ctx);
  if (url.pathname === REC_UPLOAD) return handleRecording(req, env, ctx, opts);

  const started = Date.now();
  let verdict: Verdict | null = null;
  try {
    verdict = classifyRequest({
      ua: req.headers.get("user-agent") ?? "",
      headers: req.headers,
      asn: req.cf?.asn as number | undefined,
      cfBot: req.cf?.botManagement as { score?: number; verifiedBot?: boolean } | undefined,
    });
  } catch (err) {
    console.error(JSON.stringify({ msg: "classify_failed", err: String(err) }));
  }

  // On a fresh Worker instance the site's config loads alongside the origin request, never after it.
  const host = projectOf(url.hostname);
  const warm = warmConfig(env, host, ctx).catch(() => configFor(env, host, ctx));
  const res = await next(req);
  if (!verdict) return res; // analytics must never break the site
  // `?al_off=<key>`: an operator's side-by-side speed check. That page view goes out untouched and isn't recorded.
  const off = url.searchParams.get("al_off");
  if (off && (await bypassed(off, await warm))) return res;

  const ms = Date.now() - started;
  const ctype = res.headers.get("content-type") ?? "";
  const isHtml = ctype.includes("text/html");
  const skip = verdict.cls === "human" && ASSET.test(url.pathname) && env.LOG_ASSETS !== "true";
  const v = verdict;
  // Ignored networks (the site's own office, QA): the page works as usual, nothing is recorded.
  const ignore = configFor(env, projectOf(url.hostname), ctx).ignore;
  if (!skip) {
    ctx.waitUntil(
      (async () => {
        if (await isIgnored(projectOf(url.hostname), req.headers.get("cf-connecting-ip") ?? "", ignore)) return;
        await recordEdge(req, env, opts, v, res, ms, isHtml, ctype);
      })().catch(logErr("record_edge_failed")),
    );
  }

  if (!isHtml || res.status !== 200 || env.INJECT === "false" || req.method !== "GET" || NO_INJECT.test(url.pathname)) return res;
  try {
    const { tests, surveys, rec, inject } = await configNow(env, host, ctx, warm);
    const person = verdict.cls === "human" || verdict.cls === "agentic_browser";
    let vid = "";
    const who = async () => (vid ||= await visitorId(env.AL_SECRET ?? "", host, req.headers.get("cf-connecting-ip") ?? "", req.headers.get("user-agent") ?? ""));
    // Beacon share below 100% (a gradual rollout, or 0 = kill switch): the rest get the origin's page untouched.
    if (inject < 1 && (inject <= 0 || share(await who()) >= inject)) return res;
    const token = await signToken(env.AL_SECRET, projectOf(url.hostname), verdict.cls);
    // Inline: no extra request (free-tier friendly, no render-blocking fetch) and nothing for ad-block lists to match.
    // Body now differs per response: drop the origin ETag so browsers don't revalidate into an expired token.
    const out = new Response(res.body, res);
    out.headers.delete("etag");
    const rw = new HTMLRewriter();
    // Edge tests: people take part in running tests; everyone, crawlers included, gets a promoted winner.
    let exposure = "", ask = "";
    let record = "";
    if (tests.length || surveys.length || (rec && env.RECORDINGS)) {
      const visitor = person ? await who() : "";
      // Surveys: only people are asked, and only the share the survey names.
      const survey = person ? pickSurvey(surveys, url.pathname, visitor) : null;
      if (survey) {
        ask = surveyTag(survey);
        out.headers.set("cache-control", PRIVATE);
      }
      // Recordings: people only (never agents or bots), the sampled share, never excluded paths.
      if (rec && env.RECORDINGS && verdict.cls === "human" && recorded(rec, url.pathname, visitor)) {
        record = recorderTag(rec);
        out.headers.set("cache-control", PRIVATE);
      }
      const a = assign(tests, url.pathname, visitor, person, visitContext(url.searchParams));
      if (a) {
        applyVariant(rw, a.variant);
        if (a.exposed) {
          exposure = ` data-x="${a.test}:${a.variant.id}"`;
          // This copy is one visitor's: a shared cache must not hand it to the next.
          out.headers.set("cache-control", PRIVATE);
        }
      }
    }
    const tag = `<script data-t="${token}"${releaseAttr(opts.release)}${exposure}>${BEACON_JS}</script>${ask}${record}`;
    // A few bytes in <head> keep early errors; the beacon itself goes at the end of <body>, parsed after first paint.
    let placed = false;
    return rw
      .on("head", { element: (el) => { el.append(`<script>${EARLY_JS}</script>`, { html: true }); } })
      .on("body", { element: (el) => { placed = true; el.append(tag, { html: true }); } })
      .onDocument({ end: (end) => { if (!placed) end.append(tag, { html: true }); } })
      .transform(out);
  } catch (err) {
    console.error(JSON.stringify({ msg: "inject_failed", err: String(err) }));
    return res;
  }
}

/**
 * Per-visitor pages must not reach a shared cache, but `no-store` would also keep them out of the browser's
 * back/forward cache (an instant "back" for the visitor). `private, max-age=0` does the first without the second.
 */
export const PRIVATE = "private, max-age=0";

/** Where a visitor falls in 0..1, from their daily id: the same answer on every page that day. */
export const share = (visitor: string) => parseInt(visitor.slice(0, 8), 16) / 0x100000000;

async function bypassed(key: string, cfg: SiteConfig): Promise<boolean> {
  if (!cfg.bypass || !/^[A-Za-z0-9_-]{16,64}$/.test(key)) return false;
  const d = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(key));
  return Array.from(new Uint8Array(d), (b) => b.toString(16).padStart(2, "0")).join("") === cfg.bypass;
}

/** ` data-r="<release>"` for the beacon tag: attribute-safe characters only. */
export function releaseAttr(release?: string): string {
  const r = (release ?? "").replace(/[^\w.-]/g, "").slice(0, 64);
  return r ? ` data-r="${r}"` : "";
}

const beaconScript = () => script(BEACON_JS);

function script(js: string): Response {
  return new Response(js, {
    headers: {
      "content-type": "text/javascript; charset=utf-8",
      "cache-control": "public, max-age=3600, stale-while-revalidate=86400",
    },
  });
}

/**
 * A new page token for a page whose own has aged out: a shell cached by a service worker, or a tab open for days.
 * Classified like the page request would be, so it carries the same edge verdict.
 */
async function freshToken(req: Request, secret: string, hostname: string): Promise<Response> {
  if (req.method !== "GET") return new Response(null, { status: 405 });
  const v = classifyRequest({
    ua: req.headers.get("user-agent") ?? "",
    headers: req.headers,
    asn: req.cf?.asn as number | undefined,
    cfBot: req.cf?.botManagement as { score?: number; verifiedBot?: boolean } | undefined,
  });
  return new Response(await signToken(secret, projectOf(hostname), v.cls), {
    // Readable cross-origin: Shopify custom pixels run in a sandboxed (origin "null") frame on the store's domain.
    // Anyone can already GET this; a token only lets a client send the same rows the page could.
    headers: { "content-type": "text/plain; charset=utf-8", "cache-control": "no-store", "access-control-allow-origin": "*" },
  });
}

async function recordEdge(req: Request, env: AgentLensEnv, opts: ObserveOptions, v0: Verdict, res: Response, ms: number, isHtml: boolean, ctype: string) {
  const url = new URL(req.url);
  const ip = req.headers.get("cf-connecting-ip") ?? "";
  const ua = req.headers.get("user-agent") ?? "";
  const v = await verifyIdentity(req, v0, ip);
  const host = projectOf(url.hostname);
  const refHost = hostOf(req.headers.get("referer"));
  const external = refHost !== "" && projectOf(refHost) !== host;
  const utm = url.searchParams.get("utm_source") ?? "";
  const cf = req.cf ?? {};
  const human = v.cls === "human" || v.cls === "agentic_browser";
  write(env, {
    index: host,
    source: "edge",
    kind: "request",
    cls: v.cls,
    edge_cls: v.cls,
    agent: v.agent,
    operator: v.operator,
    verification: v.verification,
    client: packClient(parseClient(ua, 0, !human)),
    path: opts.redactPath ? opts.redactPath(url.pathname) : url.pathname,
    utm_medium: url.searchParams.get("utm_medium") ?? "",
    referrer_host: external ? refHost : "",
    ai_source: aiSource(external ? refHost : "", utm),
    utm_source: utm,
    ...geoOf(cf),
    asn_org: String(cf.asOrganization ?? ""),
    ua,
    signals: v.signals.join(","),
    visitor: await visitorId(env.AL_SECRET ?? "", host, ip, ua),
    detail: ctype.split(";")[0] ?? "",
    status: res.status,
    duration_ms: ms,
    confidence: v.confidence,
    asn: Number(cf.asn ?? 0),
    is_html: isHtml ? 1 : 0,
    cf_bot_score: Number((cf.botManagement as { score?: number } | undefined)?.score ?? -1),
    bytes: Number(res.headers.get("content-length") ?? -1),
    is_entry: isHtml && (external || !refHost) ? 1 : 0,
  });
}
