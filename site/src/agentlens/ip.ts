export interface Net {
  v: 4 | 6;
  base: bigint;
  prefix: number;
}

export function parseIp(ip: string): { v: 4 | 6; n: bigint } | null {
  if (ip.includes(":")) {
    const n = parseV6(ip);
    return n === null ? null : { v: 6, n };
  }
  const n = parseV4(ip);
  return n === null ? null : { v: 4, n };
}

function parseV4(ip: string): bigint | null {
  const parts = ip.split(".");
  if (parts.length !== 4) return null;
  let n = 0n;
  for (const p of parts) {
    if (!/^\d{1,3}$/.test(p)) return null;
    const x = Number(p);
    if (x > 255) return null;
    n = (n << 8n) | BigInt(x);
  }
  return n;
}

function parseV6(ip: string): bigint | null {
  let s = ip.split("%")[0]!; // drop zone id
  // embedded IPv4 tail (::ffff:1.2.3.4)
  const lastColon = s.lastIndexOf(":");
  const tail = s.slice(lastColon + 1);
  if (tail.includes(".")) {
    const v4 = parseV4(tail);
    if (v4 === null) return null;
    s = s.slice(0, lastColon + 1) + ((v4 >> 16n) & 0xffffn).toString(16) + ":" + (v4 & 0xffffn).toString(16);
  }
  const halves = s.split("::");
  if (halves.length > 2) return null;
  const head = halves[0] ? halves[0].split(":") : [];
  const rest = halves.length === 2 && halves[1] ? halves[1].split(":") : [];
  const missing = 8 - head.length - rest.length;
  if (halves.length === 1 ? missing !== 0 : missing < 1) return null;
  const groups = [...head, ...Array<string>(halves.length === 2 ? missing : 0).fill("0"), ...rest];
  let n = 0n;
  for (const g of groups) {
    if (!/^[0-9a-f]{1,4}$/i.test(g)) return null;
    n = (n << 16n) | BigInt(parseInt(g, 16));
  }
  return n;
}

export function parseCidr(cidr: string): Net | null {
  const [addr, len] = cidr.split("/");
  const ip = parseIp(addr ?? "");
  if (!ip) return null;
  const bits = ip.v === 4 ? 32 : 128;
  const prefix = len === undefined ? bits : Number(len);
  if (!Number.isInteger(prefix) || prefix < 0 || prefix > bits) return null;
  return { v: ip.v, base: ip.n, prefix };
}

export function inNets(ip: string, nets: readonly Net[]): boolean {
  const p = parseIp(ip);
  if (!p) return false;
  const bits = p.v === 4 ? 32 : 128;
  for (const net of nets) {
    if (net.v !== p.v) continue;
    const shift = BigInt(bits - net.prefix);
    if (p.n >> shift === net.base >> shift) return true;
  }
  return false;
}

/** Canonical "v|base/prefix" for a network: the host bits cleared, so 203.0.113.9/24 and 203.0.113.0/24 match. */
function netKey(v: 4 | 6, n: bigint, prefix: number): string {
  const bits = BigInt(v === 4 ? 32 : 128);
  const shift = bits - BigInt(prefix);
  return `${v}|${((n >> shift) << shift).toString(16)}/${prefix}`;
}

async function hashNet(host: string, key: string): Promise<string> {
  const d = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(`al-ignore|${host}|${key}`)));
  return [...d.slice(0, 12)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

/**
 * Ignored networks as the collector gets them. The collector reads them from a public endpoint, so the addresses
 * go out hashed with the site's host: whoever reads it learns prefix lengths, not the office's address at a glance.
 * (A hash of an IPv4 address can be brute-forced; this keeps lists from being read off, it is not secrecy.)
 */
export interface IgnoreList {
  /** hashed networks */
  h: string[];
  /** prefix lengths in use, per IP version */
  p4: number[];
  p6: number[];
}

export async function ignoreList(host: string, cidrs: readonly string[]): Promise<IgnoreList> {
  const nets = cidrs.map(parseCidr).filter((n): n is Net => n !== null);
  return {
    h: await Promise.all(nets.map((n) => hashNet(host, netKey(n.v, n.base, n.prefix)))),
    p4: [...new Set(nets.filter((n) => n.v === 4).map((n) => n.prefix))],
    p6: [...new Set(nets.filter((n) => n.v === 6).map((n) => n.prefix))],
  };
}

/** Is this address in one of the site's ignored networks? */
export async function isIgnored(host: string, ip: string, list: IgnoreList | null | undefined): Promise<boolean> {
  if (!list?.h.length) return false;
  const p = parseIp(ip);
  if (!p) return false;
  const set = new Set(list.h);
  for (const prefix of p.v === 4 ? list.p4 : list.p6) {
    if (set.has(await hashNet(host, netKey(p.v, p.n, prefix)))) return true;
  }
  return false;
}

export function cleanIgnoreList(x: unknown): IgnoreList | null {
  if (!x || typeof x !== "object") return null;
  const o = x as Record<string, unknown>;
  const ints = (a: unknown, max: number) => (Array.isArray(a) ? a.filter((n): n is number => Number.isInteger(n) && n >= 0 && n <= max).slice(0, 20) : []);
  const h = Array.isArray(o.h) ? o.h.filter((s): s is string => typeof s === "string" && /^[0-9a-f]{24}$/.test(s)).slice(0, 50) : [];
  return h.length ? { h, p4: ints(o.p4, 32), p6: ints(o.p6, 128) } : null;
}
