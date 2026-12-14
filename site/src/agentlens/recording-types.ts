/** Session recording shapes shared by the dashboard API and the web app (no worker types). */
import type { Person } from "./identify.ts";

export interface RecordedPage {
  id: string;
  path: string;
  /** unix seconds */
  t: number;
  /** seconds, when the recorder said goodbye; 0 = still open or cut off */
  secs: number;
}

export interface Session {
  key: string;
  visitor: string;
  day: string;
  start: number;
  pages: RecordedPage[];
  secs: number;
  device: string;
  browser: string;
  country: string;
  channel: string;
  source: string;
  conversions: number;
  revenue: number;
  errors: number;
  rage: number;
  /** Who it was, when the site called agentlens.identify() that day. */
  user?: Person;
}
