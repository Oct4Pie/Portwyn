import { env } from "cloudflare:test";
import { beforeEach, expect, it } from "vitest";
import fixture from "./fixtures/upload-event-full.json";
import { DAILY_SLICE_ROWS, dayNumber } from "../src/aggregate";
import { compatibility } from "../src/community";
import { database } from "../src/db";
import { handle, retain, type Env } from "../src/index";

const now = Date.UTC(2026, 11, 20, 12), today = dayNumber(now);
let senders = 0;
const ip = () => `198.19.${++senders >> 8}.${senders & 255}`;

/** The real database, plus what D1 and the Worker had to do. */
function counted() {
  const cost = { read: 0, changed: 0, results: 0, looked: 0 };
  const note = (r: D1Result) => {
    cost.read += r.meta.rows_read;
    cost.changed = Math.max(cost.changed, r.meta.changes);
    cost.results = Math.max(cost.results, r.results?.length ?? 0);
    return r;
  };
  const real = new WeakMap<object, D1PreparedStatement>();
  const wrap = (statement: D1PreparedStatement): D1PreparedStatement => {
    const wrapped = {
      bind: (...values: unknown[]) => wrap(statement.bind(...values)),
      first: (column?: string) => column ? statement.first(column) : statement.first(),
      raw: (options: never) => statement.raw(options),
      run: async () => note(await statement.run()),
      all: async () => {
        const result = note(await statement.all<Record<string, unknown>>());
        for (const row of result.results as Record<string, unknown>[]) {
          const app = row.app_id;
          Object.defineProperty(row, "app_id", { enumerable: true, get: () => (cost.looked += 1, app) });
        }
        return result;
      },
    } as unknown as D1PreparedStatement;
    real.set(wrapped, statement);
    return wrapped;
  };
  const DB = {
    prepare: (sql: string) => wrap(env.DB.prepare(sql)),
    batch: async (list: D1PreparedStatement[]) => (await env.DB.batch(list.map((s) => real.get(s) ?? s))).map(note),
  } as unknown as D1Database;
  return { cost, env: { ...env, DB } as Env };
}
/** Runs `sql` for i in 0..n-1. */
const fill = (n: number, sql: string) =>
  env.DB.prepare(`WITH RECURSIVE i(x) AS (SELECT 0 UNION ALL SELECT x+1 FROM i WHERE x < ${n - 1}) ${sql} FROM i`).run();
const n = (sql: string) => env.DB.prepare(sql).first<number>("n");
const upload = (target: Env, apps: number[]) => handle(new Request("https://scale.test/v1/events", {
  method: "POST", headers: { "cf-connecting-ip": ip(), "content-type": "application/json" },
  body: JSON.stringify({ schema_version: 1, events: apps.map((app) => ({ ...fixture, steam_app_id: app, event_id: crypto.randomUUID().replaceAll("-", "") })) }),
}), target, now);

beforeEach(async () => {
  await env.DB.batch(["seen_events", "configs", "daily_stats", "daily_exceptions", "source_caps", "source_configs", "daily_app_sources",
    "daily_sources", "slice_sources", "daily_slices", "rating_sessions", "session_summaries"].map((t) => env.DB.prepare(`DELETE FROM ${t}`)));
});

it("counts the day's detail rows once per upload, and adds none past the limit", async () => {
  await upload(env, [570]);
  const kinds = await n("SELECT COUNT(*) AS n FROM daily_slices");
  await fill(DAILY_SLICE_ROWS - kinds! - 1, `INSERT INTO daily_slices (day, app_id, kind, value, sessions) SELECT ${today}, 100000 + x, 'all', 'all', 1`);
  // One row left: the whole upload still fits.
  await upload(env, [571]);
  expect(await n("SELECT COUNT(*) AS n FROM daily_slices WHERE app_id = 571")).toBe(kinds);
  const full = await n("SELECT COUNT(*) AS n FROM daily_slices");
  const { cost, env: target } = counted();
  expect(await (await upload(target, [570, ...Array.from({ length: 31 }, (_, i) => 2000 + i)])).json()).toMatchObject({ accepted: 32 });
  expect(await n("SELECT COUNT(*) AS n FROM daily_slices")).toBe(full);
  expect(await n("SELECT sessions AS n FROM daily_slices WHERE app_id = 570 AND kind = 'all'")).toBe(2);
  expect(await n("SELECT COUNT(*) AS n FROM daily_stats")).toBe(33);
  expect(cost.read).toBeLessThan(20_000);
});

it("reads the compatibility rows in steps and looks each one up once", async () => {
  const games = 250, kinds = ["all", "version", "outcome", "frame-times", "chip", "chip-fps", "chip-memory", "exception", "game-cpu", "refresh"];
  await env.DB.prepare(`INSERT INTO configs VALUES ('c', 'dxvk-kosmickrisp', '{"route":"dxvk-kosmickrisp"}')`).run();
  await fill(games, `INSERT INTO daily_stats (day, app_id, config_id, runtime_version, sessions, worked, clean_exit) SELECT ${today - 1}, 1000 + x, 'c', '5', 9, 9, 9`);
  await fill(games, `INSERT INTO daily_app_sources SELECT ${today - 1}, 1000 + x, 9`);
  await fill(games * 40, `INSERT INTO daily_slices (day, app_id, kind, value, sessions, sources, worked, played_seconds, fps_60_90)
    SELECT ${today - 1}, 1000 + x / 40, CASE x % 10 ${kinds.map((kind, i) => `WHEN ${i} THEN '${kind}'`).join(" ")} END, 'v' || (x % 40), 9, 9, 9, 3600, 9`);
  const { cost, env: target } = counted();
  const document = await compatibility(target, database(env.DB), now, { sessions: 5, sources: 3 }, 0);
  expect(document.games).toHaveLength(games);
  expect(document.games.every((g) => "versions" in g && g.versions.length === 4 && g.chips.length === 8)).toBe(true);
  // 100 games, 32 rows each; the last two kinds are not public.
  expect(cost.results).toBeLessThanOrEqual(3200);
  expect(cost.looked).toBeLessThan(10 * games * 40);
});

it("deletes old detail rows and sender tags in steps", async () => {
  await fill(70_000, `INSERT INTO slice_sources SELECT ${today - 1}, 1000 + x % 500, 'kind-' || (x % 35), 'v', printf('%016x', x)`);
  await fill(50_000, `INSERT INTO daily_slices (day, app_id, kind, value) SELECT ${today - 731} - x % 2, x, 'all', 'all'`);
  await env.DB.batch([today, today - 730].flatMap((day) => [
    env.DB.prepare("INSERT INTO slice_sources VALUES (?, 1, 'all', 'all', 'kept')").bind(day),
    env.DB.prepare("INSERT INTO daily_slices (day, app_id, kind, value) VALUES (?, 1, 'all', 'all')").bind(day),
  ]));
  const { cost, env: target } = counted();
  await retain(target, now);
  expect(cost.changed).toBeLessThanOrEqual(20_000);
  expect((await env.DB.prepare("SELECT day FROM slice_sources").all()).results).toEqual([{ day: today }]);
  expect((await env.DB.prepare("SELECT day FROM daily_slices ORDER BY day").all()).results).toEqual([{ day: today - 730 }, { day: today }]);
});

it("stops listing dated files at the first page with nothing expired", async () => {
  const listed: string[] = [];
  const page = { objects: [{ key: "raw/2026-12-19/a.ndjson", uploaded: new Date(now - 86_400_000) }], truncated: true, cursor: "next" };
  const RAW = {
    list: async ({ prefix }: R2ListOptions) => {
      listed.push(prefix!);
      if (listed.length > 20) throw new Error("listed everything");
      return prefix === "reports/" && listed.filter((p) => p === prefix).length > 2 ? { objects: [], truncated: false } : page;
    },
    delete: async () => { throw new Error("nothing is old"); },
  } as unknown as R2Bucket;
  await retain({ ...env, RAW }, now);
  expect(listed.sort()).toEqual(["raw/", "reports/", "reports/", "reports/", "shader-uploads/"]);
});
