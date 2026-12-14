/**
 * Session recordings on the collector: who is recorded, the recorder script (first-party, proxied from the
 * dashboard's build), and the upload endpoint that stores chunks in R2.
 *
 * A recording is one page view: rec/<host>/<day>/<visitor>/<id>/<seq>.json.gz (rrweb events). Pages of one visit
 * share the day's visitor id, so the dashboard plays them in order as one session. The first chunk also writes a
 * `$recording` event and the last a `$recording_end` (value = seconds), so recordings can be listed and joined to
 * revenue, errors and sources from Analytics Engine.
 */
import { pathMatches, type RecordingSettings } from "./config.ts";
import { verifyToken, visitorId } from "./crypto.ts";
import { isIgnored } from "./ip.ts";
import { packClient, parseClient } from "./ua.ts";
import { unit } from "./variants.ts";
import { configLoaded } from "./edge.ts";
import { geoOf, logErr, projectOf, write, type AgentLensEnv, type ObserveOptions } from "./shared.ts";

export const REC_SCRIPT = "/_al/r.js";
export const REC_UPLOAD = "/_al/rec";
const MAX_CHUNK = 2 * 1024 * 1024;
const MAX_SEQ = 2000;

/** Is this visitor recorded on this path? Sampled by the day's visitor id, so a visit is recorded whole or not at all. */
export function recorded(rec: RecordingSettings | null | undefined, path: string, visitor: string): boolean {
  if (!rec || !(rec.share > 0) || !visitor) return false;
  // An excluded path covers its sub-pages too: /checkout also leaves out /checkout/pay.
  if (rec.exclude.some((p) => pathMatches(p, path) || path.startsWith(p.endsWith("/") ? p : `${p}/`))) return false;
  return unit(`${visitor}|rec`) < rec.share;
}

/** The tag added after the beacon for a recorded visitor. */
/**
 * A tiny loader, not the recorder: nothing is fetched or run until the visitor first interacts (pointer, key, scroll,
 * touch), and then only when the browser is idle. A page load nobody touches (and every lab speed test) costs nothing
 * beyond these few bytes, and the recorder's first snapshot never lands in the page's load.
 */
export const recorderTag = (rec: RecordingSettings) =>
  `<script>(function(){var d=0,E=["pointerdown","keydown","scroll","touchstart","pointermove"];function go(){if(d)return;d=1;E.forEach(function(e){removeEventListener(e,go,true)});(window.requestIdleCallback||function(f){setTimeout(f,1)})(function(){var s=document.createElement("script");s.src="${REC_SCRIPT}";s.async=true;${rec.text === "visible" ? 's.dataset.text="visible";' : ""}document.head.appendChild(s)},{timeout:2000})}E.forEach(function(e){addEventListener(e,go,{capture:true,passive:true})})})()</script>`;

/** The recorder, from the dashboard's build, cached at the edge for 10 minutes (a dashboard deploy reaches sites that fast). */
export async function recorderScript(env: AgentLensEnv, ctx: ExecutionContext): Promise<Response> {
  if (!env.AL_DASHBOARD) return new Response("", { status: 404 });
  const key = new Request("https://agentlens.cache/rec.js?v=2");
  let res = await caches.default.match(key);
  if (!res) {
    const up = await fetch(new URL("/rec.js", env.AL_DASHBOARD), { signal: AbortSignal.timeout(4000) }).catch(() => null);
    // The dashboard answers unknown paths with its app page: only real JavaScript is served.
    if (!up?.ok || !up.headers.get("content-type")?.includes("javascript")) return new Response("", { status: 502 });
    res = new Response(await up.text(), { headers: { "content-type": "text/javascript; charset=utf-8", "cache-control": "public, max-age=600" } });
    ctx.waitUntil(caches.default.put(key, res.clone()));
  }
  return new Response(res.body, { headers: { "content-type": "text/javascript; charset=utf-8", "cache-control": "public, max-age=600, stale-while-revalidate=86400" } });
}

interface Chunk {
  t?: unknown;
  id?: unknown;
  s?: unknown;
  p?: unknown;
  f?: unknown;
  d?: unknown;
  e?: unknown;
}

/** POST /_al/rec: one chunk of rrweb events from a recorded page. */
export async function handleRecording(req: Request, env: AgentLensEnv, ctx: ExecutionContext, opts: ObserveOptions): Promise<Response> {
  if (req.method !== "POST") return new Response(null, { status: 405 });
  if (!env.RECORDINGS || !env.AL_SECRET) return new Response(null, { status: 204 });
  if (Number(req.headers.get("content-length") ?? 0) > MAX_CHUNK) return new Response(null, { status: 413 });
  const raw = await req.text();
  if (raw.length > MAX_CHUNK) return new Response(null, { status: 413 });
  let b: Chunk;
  try { b = JSON.parse(raw) as Chunk; } catch { return new Response(null, { status: 400 }); }
  const host = projectOf(new URL(req.url).hostname);
  const edgeCls = typeof b.t === "string" ? await verifyToken(env.AL_SECRET, host, b.t) : null;
  if (!edgeCls) return new Response(null, { status: 403 });
  const id = typeof b.id === "string" && /^[0-9a-f]{18}$/.test(b.id) ? b.id : "";
  const seq = Number(b.s);
  if (!id || !Number.isInteger(seq) || seq < 0 || seq > MAX_SEQ || !Array.isArray(b.e)) return new Response(null, { status: 400 });
  const path = opts.redactPath ? opts.redactPath(String(b.p ?? "").slice(0, 512)) : String(b.p ?? "").slice(0, 512);
  const ip = req.headers.get("cf-connecting-ip") ?? "", ua = req.headers.get("user-agent") ?? "";
  const visitor = await visitorId(env.AL_SECRET, host, ip, ua);
  const cfg = await configLoaded(env, host, ctx, 3000);
  // Only what the site asked for: recordings on, this visitor sampled, the path not excluded, not an ignored IP.
  if (!recorded(cfg.rec, path, visitor) || (await isIgnored(host, ip, cfg.ignore))) return new Response(null, { status: 204 });
  const day = new Date().toISOString().slice(0, 10);
  const key = `rec/${host}/${day}/${visitor}/${id}/${String(seq).padStart(5, "0")}.json.gz`;
  const gz = await new Response(new Blob([JSON.stringify(b.e)]).stream().pipeThrough(new CompressionStream("gzip"))).arrayBuffer();
  ctx.waitUntil(
    (async () => {
      await env.RECORDINGS!.put(key, gz, { httpMetadata: { contentType: "application/json", contentEncoding: "gzip" } });
      // `$recording` on the first chunk; `$recording_end` (seconds so far) on the last, and every 12th chunk
      // (~1 min) in case the page never sends its last one. The dashboard keeps the largest.
      const names = [seq === 0 && "$recording", (b.f === 1 || (seq > 0 && seq % 12 === 0)) && "$recording_end"].filter(Boolean) as string[];
      const cf = req.cf ?? {};
      for (const event_name of names) {
        write(env, {
          index: host, source: "beacon", kind: "event", cls: edgeCls, edge_cls: edgeCls, verification: "none",
          client: packClient(parseClient(ua, 0, false)), path, ...geoOf(cf), ua, visitor, event_name,
          detail: JSON.stringify({ id }), value: event_name === "$recording_end" ? Math.max(0, Math.min(36000, Math.round(Number(b.d) / 1000) || 0)) : 0,
          cf_bot_score: -1, bytes: -1,
        });
      }
    })().catch(logErr("record_recording_failed")),
  );
  return new Response(null, { status: 204 });
}
