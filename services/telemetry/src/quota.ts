// Daily upload capacity in D1: one row per home (an IPv4 address or an IPv6 /56), one per
// IPv6 /48, because one customer can own all of it, and one per kind for all senders. A
// home gets less than its /48, so neighbours in it keep room. Booked before the data is
// stored and given back if storing it fails.
import type { Sender } from "./abuse";
import { raiseAlert } from "./alerts";
import type { Env } from "./index";

type Kind = "report" | "shader";
export interface Share { uploads: number; bytes: number }

/** The row that counts all senders. */
const ALL = "";
export const DAILY_REPORTS: Share = { uploads: 2000, bytes: 1024 ** 3 };
export const NETWORK_REPORTS: Share = { uploads: 100, bytes: 128 * 1024 ** 2 };
export const SENDER_REPORTS: Share = { uploads: 20, bytes: 64 * 1024 ** 2 };
export const DAILY_SHADERS: Share = { uploads: 1000, bytes: 2 * 1024 ** 3 };
export const NETWORK_SHADERS: Share = { uploads: 125, bytes: 256 * 1024 ** 2 };
export const SENDER_SHADERS: Share = { uploads: 64, bytes: 128 * 1024 ** 2 };

/** What is booked now, or null, with nothing booked, when the upload does not fit. */
async function book(db: D1Database, kind: Kind, day: number, source: string, size: number, limit: Share): Promise<Share | null> {
  if (size > limit.bytes) return null;
  return await db.prepare(`INSERT INTO upload_shares (day, kind, source, uploads, bytes) VALUES (?, ?, ?, 1, ?)
    ON CONFLICT (day, kind, source) DO UPDATE SET uploads = uploads + 1, bytes = bytes + excluded.bytes
    WHERE uploads < ? AND bytes + excluded.bytes <= ? RETURNING uploads, bytes`)
    .bind(day, kind, source, size, limit.uploads, limit.bytes).first<Share>();
}

async function release(db: D1Database, kind: Kind, day: number, source: string, size: number): Promise<void> {
  await db.prepare("UPDATE upload_shares SET uploads = uploads - 1, bytes = bytes - ? WHERE day = ? AND kind = ? AND source = ?")
    .bind(size, day, kind, source).run();
}

/** Books every share, or none. */
async function bookAll(db: D1Database, kind: Kind, day: number, size: number, shares: [string, Share][]): Promise<boolean> {
  for (const [index, [source, limit]] of shares.entries()) {
    if (await book(db, kind, day, source, size, limit)) continue;
    for (const [booked] of shares.slice(0, index)) await release(db, kind, day, booked, size);
    return false;
  }
  return true;
}

const shares = (sender: Sender, own: Share, network: Share): [string, Share][] =>
  [[sender.home, own], ...(sender.v6 ? [[sender.network, network] as [string, Share]] : [])];

/** Once a day and kind, when half of the day's capacity is used. Never stops an upload. */
export async function noteHalf(env: Env, now: number, kind: Kind, used: Share, limit: Share): Promise<void> {
  if (used.uploads < limit.uploads / 2 && used.bytes < limit.bytes / 2) return;
  try {
    await raiseAlert(env, now, "uploads-half-used", kind, { kind, ...used, limit });
  } catch {
    console.warn(JSON.stringify({ alert: "uploads-half-used", kind, stored: false }));
  }
}

export const bookShader = (db: D1Database, day: number, sender: Sender, size: number) =>
  bookAll(db, "shader", day, size, shares(sender, SENDER_SHADERS, NETWORK_SHADERS));
export async function releaseShader(db: D1Database, day: number, sender: Sender, size: number): Promise<void> {
  for (const [source] of shares(sender, SENDER_SHADERS, NETWORK_SHADERS)) await release(db, "shader", day, source, size);
}

export async function bookReport(env: Env, now: number, day: number, sender: Sender, size: number): Promise<"booked" | "sender" | "all"> {
  const own = shares(sender, SENDER_REPORTS, NETWORK_REPORTS);
  if (!(await bookAll(env.DB, "report", day, size, own))) return "sender";
  const used = await book(env.DB, "report", day, ALL, size, DAILY_REPORTS);
  if (used) {
    await noteHalf(env, now, "report", used, DAILY_REPORTS);
    return "booked";
  }
  for (const [source] of own) await release(env.DB, "report", day, source, size);
  return "all";
}
export async function releaseReport(db: D1Database, day: number, sender: Sender, size: number): Promise<void> {
  for (const [source] of shares(sender, SENDER_REPORTS, NETWORK_REPORTS)) await release(db, "report", day, source, size);
  await release(db, "report", day, ALL, size);
}
