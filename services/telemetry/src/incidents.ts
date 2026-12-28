// Problem events the app sends as soon as it detects a crash, hang, failure or
// graphics incompatibility. Strict mirror of IncidentEvent in
// crates/portwyn-app/src/community_events.rs: fixed codes, no text, paths, logs
// or account data. Counted per day; the sender tag only caps one sender's day.
import { type Context, Hono } from "hono";
import * as z from "zod/mini";
import type { App } from "./index";
import { authorized, limits, readBody } from "./index";
import { homeAddress, senderAddress, sourceTag } from "./abuse";
import { dayNumber } from "./aggregate";
import { appVersion, macClass, routeId, runtimeVersion } from "./validate";
import { labelRows, STORE_APP_ID, STORES, steamAppId, validStoreId } from "./stores";

export const INCIDENT_DETAILS = {
  "game-crash": ["exit-status", "windows-exception"],
  "launch-failure": ["no-first-frame", "route-rejected"],
  "hang": ["no-frames"],
  "renderer-failure": ["device-lost", "ring-error", "session-failed", "metal-error"],
  "compile-worker-crash": ["worker-failed"],
  "out-of-memory": ["guest-memory", "host-memory"],
  "vm-failure": ["unclean-poweroff"],
  "app-crash": ["portwyn", "portwyn-panic", "vmm", "renderer", "compiler", "helper"],
  "graphics-incompatibility": [
    "route-rejected", "missing-vulkan-feature", "missing-vulkan-extension", "feature-level", "shader-fallback",
  ],
} as const;
export type IncidentClass = keyof typeof INCIDENT_DETAILS;
const CLASSES = Object.keys(INCIDENT_DETAILS) as [IncidentClass, ...IncidentClass[]];
const DETAILS = [...new Set(Object.values(INCIDENT_DETAILS).flat())] as [string, ...string[]];

/** Rows one day may add, and incidents one sender may count per day. */
export const MAX_DAILY_INCIDENT_ROWS = 5000;
export const SOURCE_DAILY_INCIDENTS = 50;

const PRIVATE = { "cache-control": "no-store" };
const pattern = (re: RegExp) => z.string().check(z.regex(re));

// Schema 1 names a Steam title; schema 2 a title in any store. Null: no game.
const incidentFields = {
  incident_id: pattern(/^[0-9a-f]{32}$/),
  class: z.enum(CLASSES),
  detail: z.enum(DETAILS),
  windows_exception: z.nullable(pattern(/^[0-9a-f]{8}$/)),
  route: z.nullable(routeId),
  app_version: z.nullable(appVersion),
  runtime_version: z.nullable(runtimeVersion),
  seconds_into_session: z.nullable(z.int().check(z.minimum(0), z.maximum(31 * 86400))),
  mac_class: z.nullable(macClass),
};
type Codes = { class: IncidentClass; detail: string; windows_exception: string | null };
const detailMatches = z.refine<Codes>((e) => (INCIDENT_DETAILS[e.class] as readonly string[]).includes(e.detail), "detail does not match class");
const crashOnly = z.refine<Codes>((e) => e.windows_exception === null || e.class === "game-crash", "exception outside a game crash");
export const incident = z.discriminatedUnion("schema_version", [
  z.strictObject({
    schema_version: z.literal(1),
    steam_app_id: z.nullable(z.int().check(z.refine(steamAppId))),
    ...incidentFields,
  }).check(detailMatches, crashOnly),
  z.strictObject({
    schema_version: z.literal(2),
    store: z.nullable(z.enum(STORES)),
    store_app_id: z.nullable(z.string().check(z.maxLength(96))),
    ...incidentFields,
  }).check(detailMatches, crashOnly, z.refine((e) => e.store === null
    ? e.store_app_id === null : e.store_app_id !== null && validStoreId(e.store, e.store_app_id), "invalid store title")),
]);
export type Incident = z.input<typeof incident>;

async function gate(c: Context<App>) {
  const { env } = c;
  const ip = homeAddress(c.req.header("cf-connecting-ip"));
  if (!env.UPLOAD_LIMIT || !env.GLOBAL_UPLOAD_LIMIT || !env.SOURCE_TAG_SECRET || env.SOURCE_TAG_SECRET.length < 32) return 503;
  if (!ip) return 403;
  if (env.UPLOADS_ENABLED === "false") return 503;
  const paused = await env.DB.prepare("SELECT value FROM controls WHERE name IN ('uploads','incidents')").all<{ value: string }>();
  if (paused.results.some((r) => r.value === "paused")) return 503;
  if (!(await env.UPLOAD_LIMIT.limit({ key: ip })).success || !(await env.GLOBAL_UPLOAD_LIMIT.limit({ key: "incidents" })).success) return 429;
  if (!(c.req.header("content-type") ?? "").startsWith("application/json")) return 415;
  return null;
}

export function incidentRoutes() {
  return new Hono<App>()
    .post("/v1/incidents", async (c) => {
      const rejected = await gate(c);
      if (rejected) return c.json({ error: "unavailable" }, rejected, rejected === 429 ? { ...PRIVATE, "retry-after": "60" } : PRIVATE);
      const bytes = await readBody(c.req.raw, 4096);
      let value: unknown = null;
      try {
        value = bytes ? JSON.parse(new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(bytes)) : null;
      } catch { /* invalid below */ }
      const parsed = incident.safeParse(value);
      if (!parsed.success) return c.json({ error: "invalid incident" }, 400, PRIVATE);
      const e = parsed.data, day = dayNumber(c.var.now);
      const source = await sourceTag(c.env.SOURCE_TAG_SECRET!, homeAddress(c.req.header("cf-connecting-ip"))!, day);
      // 0 is Portwyn itself. A non-Steam title's app_id is read in SQL: its row is
      // minted in the transaction below, only once the incident is counted.
      const title = e.schema_version === 2 && e.store !== null && e.store !== "steam" ? [e.store, e.store_app_id!] : null;
      const steam = e.schema_version === 1 ? e.steam_app_id ?? 0 : e.store === "steam" ? Number(e.store_app_id) : 0;
      const [A, a] = title ? [STORE_APP_ID, title] : ["?", [steam]];
      const known = "EXISTS (SELECT 1 FROM store_titles WHERE store=? AND store_app_id=?)";
      const cap = limits(c.env).dailyStoreTitles;
      // One transaction: the ID is new, the sender is under its daily cap, the
      // day under its row cap and a new title under the title cap, or nothing
      // changes. The changes() chain needs the title upsert to always change a
      // row. A resend reports counted.
      const result = await c.env.DB.batch([
        c.env.DB.prepare(`INSERT OR IGNORE INTO incident_seen SELECT ?,? WHERE
          COALESCE((SELECT count FROM incident_sources WHERE day=? AND source=?),0) < ? AND
          (SELECT COUNT(*) FROM daily_incidents WHERE day=?) < ?
          ${title ? `AND (${known} OR (SELECT COUNT(*) FROM store_titles WHERE day=?) < ?)` : ""}`)
          .bind(e.incident_id, day, day, source, SOURCE_DAILY_INCIDENTS, day, MAX_DAILY_INCIDENT_ROWS, ...(title ? [...title, day, cap] : [])),
        c.env.DB.prepare("INSERT INTO incident_sources SELECT ?,?,1 WHERE changes()=1 ON CONFLICT(day,source) DO UPDATE SET count=count+1")
          .bind(day, source),
        ...(title ? [c.env.DB.prepare(`INSERT INTO store_titles (store, store_app_id, day) SELECT ?,?,? WHERE changes()=1
          ON CONFLICT(store, store_app_id) DO UPDATE SET day=day`).bind(...title, day)] : []),
        c.env.DB.prepare(`INSERT INTO daily_incidents SELECT ?,${A},?,?,?,?,?,1 WHERE
          (SELECT day FROM incident_seen WHERE incident_id=?)=? AND changes()=1
          ON CONFLICT(day,app_id,class,detail,route,app_version,exception) DO UPDATE SET count=count+1`)
          .bind(day, ...a, e.class, e.detail, e.route ?? "", e.app_version ?? "", e.windows_exception ?? "",
            e.incident_id, day),
      ]);
      const counted = result[0].meta.changes === 1;
      if (!counted) {
        const seen = await c.env.DB.prepare("SELECT 1 FROM incident_seen WHERE incident_id=?").bind(e.incident_id).first();
        // Meter new titles the title cap refused.
        if (!seen && title) {
          await c.env.DB.prepare(`INSERT INTO daily_rejects (day, reason, count) SELECT ?, 'incident-store-titles', 1
            WHERE NOT ${known} AND (SELECT COUNT(*) FROM store_titles WHERE day=?) >= ?
            ON CONFLICT(day, reason) DO UPDATE SET count=count+1`).bind(day, ...title, day, cap).run();
        }
        return c.json({ counted: false, duplicate: seen !== null }, 200, PRIVATE);
      }
      return c.json({ counted: true }, 200, PRIVATE);
    })
    .get("/v1/admin/incidents", async (c) => {
      if (!authorized(c.req.header("authorization"), c.env)) return c.json({ error: "not found" }, 404, PRIVATE);
      const ip = senderAddress(c.req.header("cf-connecting-ip"));
      if (!ip || !c.env.READ_LIMIT) return c.json({ error: "unavailable" }, 503, PRIVATE);
      if (!(await c.env.READ_LIMIT.limit({ key: ip })).success) return c.json({ error: "too many requests" }, 429, PRIVATE);
      const since = dayNumber(c.var.now) - 30;
      const rows = await c.env.DB.prepare(`SELECT day,app_id AS steam_app_id,class,detail,route,app_version,exception,count
        FROM daily_incidents WHERE day>=? ORDER BY day DESC,count DESC LIMIT 1000`).bind(since).all();
      const totals = await c.env.DB.prepare(`SELECT class,detail,SUM(count) AS count FROM daily_incidents
        WHERE day>=? GROUP BY class,detail ORDER BY count DESC`).bind(since).all();
      return c.json({
        window_days: 30,
        totals: totals.results,
        incidents: (await labelRows(c.env.DB, rows.results)).map((r) => ({ ...r, date: new Date(Number(r.day) * 86_400_000).toISOString().slice(0, 10) })),
      }, 200, PRIVATE);
    });
}
