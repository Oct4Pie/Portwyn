import { createExecutionContext, createScheduledController, env, waitOnExecutionContext } from "cloudflare:test";
import { beforeEach, expect, it, vi } from "vitest";
import config from "../wrangler.jsonc?raw";
import { forgetDocuments } from "./documents";
import { detectAlerts } from "../src/alerts";
import { buildDocument, buildDocuments, documentKey, HOURLY, NAMES } from "../src/documents";
import worker, { handle, type Env } from "../src/index";

const now = Date.UTC(2026, 11, 20, 12), MINUTE = 60_000;
let senders = 0;
const get = (path: string, target: Env = env, at = now) => handle(new Request(`https://documents.test${path}`, {
  headers: { "cf-connecting-ip": `198.18.200.${++senders}` },
}), target, at);
const generated = async (target: Env = env, at = now) => (await (await get("/v1/compat", target, at)).json() as { generated: string }).generated;
const forgetEdge = () => Promise.all(NAMES.map((name) => caches.default.delete(new Request(`https://documents.test/cache/${name}/5/3`))));
const alerts = async () => (await env.DB.prepare("SELECT kind, detail FROM alerts ORDER BY id").all<{ kind: string; detail: string }>()).results;
/** Every read of the totals fails, as it does when a query runs out of time. */
const broken = { ...env, DB: new Proxy(env.DB, {
  get: (db, key) => key !== "prepare" ? Reflect.get(db, key).bind(db) : (sql: string) => {
    if (sql.includes("daily_")) throw new Error("D1_ERROR: out of time");
    return db.prepare(sql);
  },
}) } as Env;

beforeEach(async () => {
  await forgetDocuments("https://documents.test");
  await env.DB.batch(["alerts", "controls"].map((t) => env.DB.prepare(`DELETE FROM ${t}`)));
});

it("runs the hourly job on the schedule in wrangler.jsonc", async () => {
  expect(config).toContain(`"17 3 * * *", "${HOURLY}"`);
  const context = createExecutionContext();
  await worker.scheduled(createScheduledController({ cron: HOURLY }), env, context);
  await waitOnExecutionContext(context);
  for (const name of NAMES) expect(await env.RAW.head(documentKey(env, name)), name).not.toBeNull();
  // The daily job did not run: its anti-cheat download would have failed the wait.
});

it("serves the hourly copy without reading the totals, and builds only what was never built", async () => {
  expect(await generated()).toBe(new Date(now).toISOString());
  await forgetEdge();
  expect(await generated(broken, now + 90 * MINUTE)).toBe(new Date(now).toISOString());
  await buildDocuments(env, now + 60 * MINUTE);
  await forgetEdge();
  expect(await generated(broken, now + 90 * MINUTE)).toBe(new Date(now + 60 * MINUTE).toISOString());
  for (const path of ["/v1/recommendations", "/v2/recommendations", "/v1/compat/570"]) expect((await get(path, broken)).status, path).toBe(200);
});

it("keeps the last copy when a build fails, says so once a day and waits before a retry", async () => {
  await buildDocuments(env, now);
  await expect(buildDocuments(broken, now + 60 * MINUTE)).rejects.toThrow("Document build failed");
  await expect(buildDocuments(broken, now + 120 * MINUTE)).rejects.toThrow("Document build failed");
  await forgetEdge();
  expect(await generated(env, now + 121 * MINUTE)).toBe(new Date(now).toISOString());
  expect((await alerts()).map((a) => [a.kind, JSON.parse(a.detail).document])).toEqual(NAMES.map((name) => ["document-failed", name]).sort());
  // The next hour works again.
  await buildDocuments(env, now + 180 * MINUTE);
  await forgetEdge();
  expect(await generated(env, now + 181 * MINUTE)).toBe(new Date(now + 180 * MINUTE).toISOString());
});

it("answers 503 and does not repeat a failing build when there is no copy yet", async () => {
  const response = await get("/v1/compat", broken);
  expect([response.status, response.headers.get("retry-after"), response.headers.get("cache-control")]).toEqual([503, "60", "no-store"]);
  expect((await get("/v1/recommendations", broken)).status).toBe(503);
  const totals = vi.fn();
  const watched = { ...env, DB: new Proxy(env.DB, { get: (db, key) => key !== "prepare" ? Reflect.get(db, key).bind(db) : (sql: string) => {
    if (sql.includes("daily_")) totals();
    return db.prepare(sql);
  } }) } as Env;
  expect((await get("/v1/compat", watched, now + 4 * MINUTE)).status).toBe(503);
  expect(totals).not.toHaveBeenCalled();
  expect((await get("/v1/compat", watched, now + 5 * MINUTE)).status).toBe(200);
});

it("never builds one document twice at once, and takes over a build that died", async () => {
  const both = await Promise.all([buildDocument(env, "compat-v8", now), buildDocument(env, "compat-v8", now)]);
  expect(both.filter((text) => text === null)).toHaveLength(1);
  await env.DB.prepare("UPDATE controls SET value = ? WHERE name = 'build:compat-v8'").bind(String(now + 15 * MINUTE)).run();
  expect(await buildDocument(env, "compat-v8", now + 14 * MINUTE)).toBeNull();
  expect(await buildDocument(env, "compat-v8", now + 15 * MINUTE)).not.toBeNull();
});

it("warns about the database size and about copies the cron stopped renewing", async () => {
  await buildDocument(env, "compat-v8", now);
  await detectAlerts(env, Date.now());
  expect(await alerts()).toEqual([]);
  await detectAlerts(env, Date.now() + 4 * 60 * MINUTE, undefined, 1);
  expect((await alerts()).map((a) => a.kind)).toEqual(["database-size", "document-old"]);
  expect(JSON.parse((await alerts())[0].detail)).toMatchObject({ limit_gigabytes: 10 });
});
