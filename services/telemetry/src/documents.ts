// The public documents, built once an hour by the cron and read from R2 in every
// location. A failed build leaves the last copy in place.
import type { Context } from "hono";
import { raiseAlert } from "./alerts";
import { compatibility, floors } from "./community";
import { type Database, database } from "./db";
import type { App, Env } from "./index";
import { recommendations, storeRecommendations } from "./recommendations";
import type { Minimum } from "./titles";

/** In wrangler.jsonc too. */
export const HOURLY = "47 * * * *";
export const PREFIX = "documents/";
/** A cron run is stopped after 15 minutes, so a claim older than that has no build behind it. */
const CLAIM_MS = 15 * 60_000;
/** Time before a request may try again after a failed build. */
const RETRY_MS = 5 * 60_000;
/** The app takes 4 MiB and otherwise keeps its last copy. */
const LARGE = 3_500_000;
const EDGE = "public, max-age=600";

type Build = (env: Env, db: Database, now: number, minimum: Minimum) => Promise<object>;
/** Raise the version when a document's shape changes: the old copy is then not served. */
const BUILDS = {
  "compat-v8": (env, db, now, minimum) => compatibility(env, db, now, minimum),
  "recommendations-v1": (_env, db, now, minimum) => recommendations(db, now, minimum),
  "recommendations-v2": (_env, db, now, minimum) => storeRecommendations(db, now, minimum),
} satisfies Record<string, Build>;
export type Name = keyof typeof BUILDS;
export type Document<N extends Name> = Awaited<ReturnType<(typeof BUILDS)[N]>>;
export const NAMES = Object.keys(BUILDS) as Name[];

/** The floors are in the path, so a copy made under lower ones is never served. */
function path(env: Env, name: Name) {
  const { sessions, sources } = floors(env);
  return `${name}/${sessions}/${sources}`;
}
export const documentKey = (env: Env, name: Name) => `${PREFIX}${path(env, name)}.json`;

/** The new copy, or null if another build of this document is running or has just failed. */
export async function buildDocument(env: Env, name: Name, now: number): Promise<string | null> {
  const claim = `build:${name}`, until = String(now + CLAIM_MS);
  const claimed = await env.DB.prepare(`INSERT INTO controls (name, value) VALUES (?, ?)
    ON CONFLICT (name) DO UPDATE SET value = excluded.value WHERE CAST(controls.value AS INTEGER) <= ?`).bind(claim, until, now).run();
  if (claimed.meta.changes !== 1) return null;
  const release = (at: number) => env.DB.prepare("UPDATE controls SET value = ? WHERE name = ? AND value = ?").bind(String(at), claim, until).run();
  const warn = (kind: string, detail: object) => raiseAlert(env, now, kind, name, { document: name, ...detail }).catch(() => {});
  try {
    const text = JSON.stringify(await BUILDS[name](env, database(env.DB), now, floors(env)));
    await env.RAW.put(documentKey(env, name), text, { httpMetadata: { contentType: "application/json" } });
    await release(0);
    if (text.length > LARGE) await warn("document-large", { characters: text.length });
    return text;
  } catch (error) {
    // If the database is what failed, the claim runs out by itself.
    await release(now + RETRY_MS).catch(() => {});
    await warn("document-failed", { error: String(error).slice(0, 200) });
    throw error;
  }
}

/** Hourly cron. One at a time, so only one document is in memory. */
export async function buildDocuments(env: Env, now: number): Promise<void> {
  const errors: unknown[] = [];
  for (const name of NAMES) {
    try {
      await buildDocument(env, name, now);
    } catch (error) {
      errors.push(error);
    }
  }
  if (errors.length) throw new AggregateError(errors, "Document build failed");
}

/** Documents whose copy is over three hours old: the cron isn't running, or was stopped mid-build. */
export async function oldDocuments(env: Env, now: number) {
  const copies = await Promise.all(NAMES.map(async (name) => ({ name, copy: await env.RAW.head(documentKey(env, name)) })));
  return copies.filter(({ copy }) => copy && now - copy.uploaded.getTime() > 3 * 3_600_000).map(({ name }) => name);
}

/** Edge copy, then R2. Only a document that was never built is built by a request. */
export async function publicDocument<N extends Name>(c: Context<App>, name: N): Promise<Document<N> | null> {
  // Ignores the query string and headers: everyone gets one document.
  const key = new Request(new URL(`/cache/${path(c.env, name)}`, c.req.url));
  const cached = await caches.default.match(key);
  if (cached) return await cached.json() as Document<N>;
  const stored = await c.env.RAW.get(documentKey(c.env, name));
  const text = stored ? await stored.text() : await buildDocument(c.env, name, c.var.now).catch(() => null);
  if (text === null) return null;
  await caches.default.put(key, new Response(text, { headers: { "content-type": "application/json", "cache-control": EDGE } }));
  return JSON.parse(text) as Document<N>;
}
