import { env } from "cloudflare:test";
import { afterAll, beforeEach, expect, it } from "vitest";
import fixture from "./fixtures/upload-event-full.json";
import { dayNumber } from "../src/aggregate";
import { handle, retain } from "../src/index";

const now = Date.UTC(2026, 11, 20, 12), today = dayNumber(now);
const migration = (name: string) => env.TEST_MIGRATIONS.find((m) => m.name.startsWith(name))!.queries;
const run = async (queries: string[]) => { await env.DB.batch(queries.map((q) => env.DB.prepare(q))); };
const drop = () => run(["DROP TABLE daily_slices", "DROP TABLE slice_sources"]);
const upload = (address: string) => handle(new Request("https://migration.test/v1/events", {
  method: "POST", headers: { "cf-connecting-ip": address, "content-type": "application/json" },
  body: JSON.stringify({ schema_version: 1, events: [{ ...fixture, event_id: crypto.randomUUID().replaceAll("-", "") }] }),
}), env, now);
const totals = async () => (await env.DB.prepare(`SELECT (SELECT COUNT(*) FROM slice_sources) AS tags, COUNT(*) AS slices, SUM(sessions) AS sessions,
  SUM(sources) AS sources, SUM(played_seconds) AS seconds, SUM(day * app_id % 9973) AS keys, SUM(shader_wait_us) AS last FROM daily_slices`).first())!;
const rowid = async (table: string) => !/WITHOUT ROWID/.test((await env.DB.prepare("SELECT sql FROM sqlite_master WHERE name = ?").bind(table).first<string>("sql"))!);

// The tables as 0002 made them.
beforeEach(async () => { await drop(); await run(migration("0002")); });
afterAll(async () => { await drop(); await run(migration("0002")); await run(migration("0013")); });

it("moves a filled database to tables WITHOUT ROWID with every row and value", async () => {
  expect((await upload("198.18.77.1")).status).toBe(200);
  await env.DB.batch([
    env.DB.prepare(`WITH RECURSIVE i(x) AS (SELECT 0 UNION ALL SELECT x+1 FROM i WHERE x < 9999)
      INSERT INTO daily_slices SELECT ${today} - x % 50, x * 7919 % 10000, 'kind-' || (x % 35), 'M5 Max/64', x, x % 9, 1, 2, x * 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, x FROM i`),
    env.DB.prepare(`WITH RECURSIVE i(x) AS (SELECT 0 UNION ALL SELECT x+1 FROM i WHERE x < 9999)
      INSERT INTO slice_sources SELECT ${today}, 1000 + x % 500, 'kind-' || (x % 35), 'v', printf('%016x', x * 7919) FROM i`),
  ]);
  const before = await totals(), row = "SELECT * FROM daily_slices WHERE app_id = 7919 AND kind = 'kind-1'";
  const sample = await env.DB.prepare(row).first();
  expect(sample).toMatchObject({ value: "M5 Max/64", fps_unknown: 4, first_60_up: 15, converted: 16, shader_wait_us: 1 });
  expect(await rowid("daily_slices")).toBe(true);
  await run(migration("0013"));
  expect([await rowid("daily_slices"), await rowid("slice_sources")]).toEqual([false, false]);
  expect(await totals()).toEqual(before);
  expect(await env.DB.prepare(row).first()).toEqual(sample);
  // The same sender again adds a session, not a sender.
  expect((await upload("198.18.77.1")).status).toBe(200);
  expect(await env.DB.prepare("SELECT sessions, sources FROM daily_slices WHERE app_id = 570 AND kind = 'all'").first()).toEqual({ sessions: 2, sources: 1 });
});

it("runs this Worker on the tables before the migration too", async () => {
  expect((await upload("198.18.77.2")).status).toBe(200);
  await env.DB.prepare("INSERT INTO slice_sources VALUES (?, 1, 'all', 'all', 'old')").bind(today - 1).run();
  await env.DB.prepare("INSERT INTO daily_slices (day, app_id, kind, value) VALUES (?, 1, 'all', 'all')").bind(today - 731).run();
  await retain(env, now);
  expect(await env.DB.prepare("SELECT (SELECT COUNT(*) FROM slice_sources WHERE app_id = 1) + (SELECT COUNT(*) FROM daily_slices WHERE app_id = 1) AS n").first("n")).toBe(0);
  expect(await env.DB.prepare("SELECT sessions FROM daily_slices WHERE app_id = 570 AND kind = 'all'").first("sessions")).toBe(1);
});
