/**
 * Error rows ($error from the beacon, $server_error from Workers): one shape for the stored props, and a fingerprint
 * that groups the same bug across deploys. Bundlers rename files per build (index-ggZ0M5bq.js) and messages carry
 * ids, so both are normalised before hashing; line numbers and stacks are left out of the fingerprint for the same reason.
 */

export interface ErrorProps {
  /** Error class: TypeError, ChunkLoadError, … ("Error" when unknown). */
  name: string;
  message: string;
  /** Where it was thrown: "file.js:line:col", "promise" for an unhandled rejection, or a route on the server. */
  source: string;
  /** Top stack frames, one per line, origins stripped. */
  stack?: string;
  /** Build that produced it (commit or version), when the site says. */
  release?: string;
  /** What led up to it, oldest first: [ms since page load, "click" | "nav" | "fetch" | "error", label]. Browser only. */
  bc?: [number, string, string][];
  /** The page's recording id, when the visitor was recorded: the error links to its replay. */
  rec?: string;
}

const MAX = { name: 64, message: 240, source: 160, stack: 600, release: 64 } as const;
const DETAIL_MAX = 2048;

const s = (x: unknown, max: number) => (typeof x === "string" ? x.trim().slice(0, max) : "");

/** Bounded props whose JSON always fits the detail column (the stack is trimmed first, never the JSON). */
export function errorProps(raw: unknown, fallbackRelease = ""): ErrorProps {
  const r = (raw && typeof raw === "object" ? raw : {}) as Record<string, unknown>;
  const p: ErrorProps = {
    name: s(r.name, MAX.name) || "Error",
    message: s(r.message, MAX.message) || "(no message)",
    source: s(r.source, MAX.source),
  };
  const release = s(r.release, MAX.release) || fallbackRelease.slice(0, MAX.release);
  if (release) p.release = release;
  if (typeof r.rec === "string" && /^[0-9a-f]{18}$/.test(r.rec)) p.rec = r.rec;
  if (Array.isArray(r.bc)) {
    const bc = r.bc
      .filter((c): c is unknown[] => Array.isArray(c) && c.length === 3 && ["click", "nav", "fetch", "error"].includes(String(c[1])))
      .slice(-10)
      .map((c) => [Math.max(0, Math.round(Number(c[0]) || 0)), String(c[1]), s(c[2], 60)] as [number, string, string]);
    if (bc.length) p.bc = bc;
  }
  let stack = s(r.stack, MAX.stack);
  while (stack && JSON.stringify({ ...p, stack }).length > DETAIL_MAX) stack = stack.slice(0, stack.lastIndexOf("\n") > 0 ? stack.lastIndexOf("\n") : stack.length - 100);
  if (stack) p.stack = stack;
  return p;
}

/** "Cannot read 'x' of doc_8f3a… at 1234" → "Cannot read <str> of <id> at <n>": ids, numbers and quoted values vary per occurrence. */
export function normalizeMessage(m: string): string {
  return m
    .replace(/(["'`])(?:(?!\1).){1,80}\1/g, "<str>")
    .replace(/https?:\/\/\S+/g, "<url>")
    .replace(/\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/gi, "<id>")
    .replace(/\b(?=[\w-]*\d)[\w-]{12,}\b/g, "<id>")
    .replace(/\d+(\.\d+)?/g, "<n>")
    .replace(/\s+/g, " ")
    .trim()
    .toLowerCase();
}

/**
 * "index-ggZ0M5bq.js:68:12" → "index.js": the file, without the build hash or position.
 * Anything else (a server route like "GET /api/documents/:id", "promise") is kept, with numbers normalised.
 */
export function sourceStem(source: string): string {
  if (!/\.(m?js|ts|tsx|jsx)(:\d+){0,2}$/.test(source)) return source.replace(/\d+/g, "<n>");
  const file = source.replace(/:\d+(:\d+)?$/, "").split(/[/\\]/).pop() ?? "";
  return file.replace(/[-.][\w-]{8}(?=\.m?js$)/, "");
}

/** Stable 48-bit fingerprint (fits a double exactly). 0 is never returned: it means "no fingerprint" in queries. */
export function errorFingerprint(p: Pick<ErrorProps, "name" | "message" | "source">): number {
  const key = `${p.name}|${normalizeMessage(p.message)}|${sourceStem(p.source)}`;
  let a = 2166136261;
  let b = 0x811c9dc5 ^ 0x5bd1e995;
  for (let i = 0; i < key.length; i++) {
    const c = key.charCodeAt(i);
    a = Math.imul(a ^ c, 16777619);
    b = Math.imul(b ^ c, 2246822519);
  }
  const fp = (a >>> 0) * 65536 + ((b >>> 16) & 0xffff);
  return fp === 0 ? 1 : fp;
}
