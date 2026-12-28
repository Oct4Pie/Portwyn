import { env } from "cloudflare:test";
import { beforeEach, describe, expect, it } from "vitest";
import steamFixture from "./fixtures/upload-event-full.json";
import storeFixture from "./fixtures/upload-event-store.json";
import incidentFixture from "./fixtures/incident-store.json";
import cases from "../../../config/title-key-cases.json";
import { forgetDocuments } from "./documents";
import { handle, retain } from "../src/index";
import { detectAlerts } from "../src/alerts";
import { rebuild, rebuildSql } from "../src/rebuild";
import { STORES, validStoreId } from "../src/stores";
import { SOURCE_DAILY_INCIDENTS } from "../src/incidents";
import { sourceTag } from "../src/abuse";

const NOW = Date.UTC(2026, 11, 10, 12), DAY = 86_400_000, day = Math.floor(NOW / DAY);
const TOKEN = { authorization: "Bearer test-admin-token-0123456789abcdef0123456789" };
let counter = 0;
const ip = () => `198.20.${++counter >> 8}.${counter & 255}`;
const id = () => crypto.randomUUID().replaceAll("-", "");
const steam = (o: Record<string, unknown> = {}) => ({ ...structuredClone(steamFixture), event_id: id(), ...o });
const store = (o: Record<string, unknown> = {}) => ({ ...structuredClone(storeFixture), event_id: id(), ...o });
const n = (sql: string) => env.DB.prepare(sql).first<number>("n");

function post(events: unknown[], options: { ip?: string; env?: typeof env; now?: number } = {}) {
  return handle(new Request("https://stores.test/v1/events", {
    method: "POST", headers: { "content-type": "application/json", "cf-connecting-ip": options.ip ?? ip() },
    body: JSON.stringify({ schema_version: 1, events }),
  }), options.env ?? env, options.now ?? NOW);
}
function incident(value: unknown, e = env, address = ip()) {
  return handle(new Request("https://stores.test/v1/incidents", {
    method: "POST", headers: { "content-type": "application/json", "cf-connecting-ip": address }, body: JSON.stringify(value),
  }), e, NOW);
}
async function get(path: string, headers: Record<string, string> = {}) {
  const response = await handle(new Request(`https://stores.test${path}`, { headers: { "cf-connecting-ip": ip(), ...headers } }), env, NOW);
  return { status: response.status, body: await response.json() as any };
}

beforeEach(async () => {
  await forgetDocuments("https://stores.test");
  await env.DB.batch(["seen_events", "configs", "daily_stats", "daily_exceptions", "source_caps", "source_configs",
    "daily_app_sources", "daily_sources", "daily_rejects", "slice_sources", "daily_slices", "daily_fallbacks",
    "rating_sessions", "anti_cheat", "alerts", "store_titles", "incident_seen", "incident_sources", "daily_incidents", "controls"]
    .map((t) => env.DB.prepare(`DELETE FROM ${t}`)));
  const listing = await env.RAW.list();
  if (listing.objects.length) await env.RAW.delete(listing.objects.map((o) => o.key));
});

describe("store title IDs", () => {
  it("match the shared cross-language cases", () => {
    for (const [name, c] of Object.entries(cases.stores)) {
      const accepted = (STORES as readonly string[]).includes(name);
      expect(accepted, name).toBe(name !== "local");
      for (const value of c.valid_ids) expect(validStoreId(name, value), `${name} ${value}`).toBe(accepted);
      for (const value of [...c.invalid_ids, ...c.private_ids]) expect(validStoreId(name, value), `${name} ${value}`).toBe(false);
    }
    expect(validStoreId("constructor", "1")).toBe(false);
    expect(validStoreId("steam", "480")).toBe(false);
  });

  it("are checked per store on upload", async () => {
    for (const [s, ok, bad] of [
      ["steam", "570", ["480", "0570", "4294967296", "x"]],
      ["epic", "Sugar", ["../x", "a..b", ".x", "a".repeat(65), "a/b"]],
      ["gog", "1207658924", ["0123", "1".repeat(21), "12a"]],
      ["amazon", "amzn1.adg.product.5b3c9b4e-0000-4000-8000-000000000000", ["a..b", "-x", "a".repeat(97)]],
    ] as const) {
      expect((await post([store({ store: s, store_app_id: ok })])).status, `${s} ${ok}`).toBe(200);
      for (const value of bad) expect((await post([store({ store: s, store_app_id: value })])).status, `${s} ${value}`).toBe(400);
    }
    for (const bad of [
      { store: "local", store_app_id: "a".repeat(64) },
      { store_app_id: 570 },
      { steam_app_id: 570 },
      { schema_version: 3 },
    ]) expect((await post([store(bad)])).status).toBe(400);
    // Schema 1 keeps the numeric Steam ID only.
    expect((await post([steam({ store: "epic", store_app_id: "Sugar" })])).status).toBe(400);
    const { store: _s, store_app_id: _i, ...missing } = store();
    expect((await post([missing])).status).toBe(400);
  });
});

describe("uploads from any store", () => {
  it("mixes schema 1 and 2 in one batch and counts schema 2 Steam with schema 1", async () => {
    const response = await post([steam(), store({ store: "steam", store_app_id: "570" }), store()]);
    expect(await response.json()).toEqual({ accepted: 3, duplicates: 0, limited: 0 });
    expect(await n("SELECT SUM(sessions) AS n FROM daily_stats WHERE app_id = 570")).toBe(2);
    const title = await env.DB.prepare("SELECT id, store, store_app_id, day FROM store_titles").all<any>();
    expect(title.results).toEqual([{ id: expect.any(Number), store: "epic", store_app_id: "Sugar", day }]);
    const epic = -title.results[0].id;
    expect(await n(`SELECT SUM(sessions) AS n FROM daily_stats WHERE app_id = ${epic}`)).toBe(1);
    expect(await n(`SELECT COUNT(*) AS n FROM daily_slices WHERE app_id = ${epic} AND kind = 'all'`)).toBe(1);
    // The same title from another sender reuses its row.
    await post([store()]);
    expect(await n("SELECT COUNT(*) AS n FROM store_titles")).toBe(1);
    expect(await n(`SELECT SUM(sessions) AS n FROM daily_stats WHERE app_id = ${epic}`)).toBe(2);
  });

  it("bounds new store titles per day and keeps counting known ones", async () => {
    const small = { ...env, MAX_DAILY_STORE_TITLES: "1" };
    expect(await (await post([store(), store({ store: "gog", store_app_id: "1207658924" })], { env: small })).json())
      .toEqual({ accepted: 1, duplicates: 0, limited: 1 });
    expect(await n("SELECT count AS n FROM daily_rejects WHERE reason = 'store-titles'")).toBe(1);
    expect(await (await post([store(), steam()], { env: small })).json()).toEqual({ accepted: 2, duplicates: 0, limited: 0 });
    expect(await (await post([store({ store: "amazon", store_app_id: "x1" })], { env: small })).json())
      .toEqual({ accepted: 0, duplicates: 0, limited: 1 });
    expect(await n("SELECT COUNT(*) AS n FROM store_titles")).toBe(1);
    // A new day has room again.
    expect(await (await post([store({ store: "amazon", store_app_id: "x1" })], { env: small, now: NOW + DAY })).json())
      .toMatchObject({ accepted: 1 });
  });

  it("spends the new-title allowance only on accepted sessions", async () => {
    const small = { ...env, MAX_DAILY_STORE_TITLES: "1" };
    const titles = () => n("SELECT COUNT(*) AS n FROM store_titles");
    // Over the day's row limit: limited, no title row.
    await post([steam()], { env: small });
    expect(await (await post([store({ store: "gog", store_app_id: "1207658924" })], { env: { ...small, MAX_DAILY_ROWS: "1" } })).json())
      .toEqual({ accepted: 0, duplicates: 0, limited: 1 });
    // A resent event ID under a new title: duplicate, no title row.
    const sent = steam();
    await post([sent], { env: small });
    expect(await (await post([store({ event_id: sent.event_id, store: "amazon", store_app_id: "x1" })], { env: small })).json())
      .toEqual({ accepted: 0, duplicates: 1, limited: 0 });
    // The one new title fits; a sender over its cap for it is limited and mints nothing.
    const address = ip();
    await post(Array.from({ length: 10 }, () => store()), { env: small, ip: address });
    expect(await titles()).toBe(1);
    expect(await (await post([store()], { env: small, ip: address })).json()).toEqual({ accepted: 0, duplicates: 0, limited: 1 });
    expect(await (await post([store({ store: "amazon", store_app_id: "x1" })], { env: small })).json())
      .toEqual({ accepted: 0, duplicates: 0, limited: 1 });
    expect(await titles()).toBe(1);
    expect(await n("SELECT count AS n FROM daily_rejects WHERE reason = 'store-titles'")).toBe(1);
    // The refused event is forgotten and counts once there is room.
    const refused = store({ store: "amazon", store_app_id: "x1" });
    await post([refused], { env: small });
    expect(await (await post([refused], { env: small, now: NOW + DAY })).json()).toMatchObject({ accepted: 1 });
  });

  it("mints a new title once for repeated sessions in one batch", async () => {
    const small = { ...env, MAX_DAILY_STORE_TITLES: "1" };
    const sent = store();
    expect(await (await post([sent, store(), sent, store({ store: "gog", store_app_id: "1207658924" })], { env: small })).json())
      .toEqual({ accepted: 2, duplicates: 1, limited: 1 });
    expect(await n("SELECT COUNT(*) AS n FROM store_titles")).toBe(1);
    const epic = -(await n("SELECT id AS n FROM store_titles"))!;
    expect(await n(`SELECT SUM(sessions) AS n FROM daily_stats WHERE app_id = ${epic}`)).toBe(2);
    expect(await n(`SELECT sessions AS n FROM source_caps WHERE app_id = ${epic}`)).toBe(2);
  });

  it("rebuilds store titles and their totals from raw copies", async () => {
    await post([store(), steam()]);
    await post([store({ store: "gog", store_app_id: "1207658924" })]);
    const listing = await env.RAW.list({ prefix: "raw/" });
    const objects = await Promise.all(listing.objects.map(async (o) => (await env.RAW.get(o.key))!.text()));
    const rebuilt = await rebuild(objects);
    const titles = await env.DB.prepare("SELECT id, store, store_app_id, day FROM store_titles ORDER BY id").all<any>();
    expect([...rebuilt.storeTitles].map(([app, t]) => ({ id: -app, ...t })).sort((a, b) => a.id - b.id)).toEqual(titles.results);
    const stats = await env.DB.prepare("SELECT * FROM daily_stats").all<Record<string, number | string>>();
    expect(stats.results).toHaveLength(rebuilt.stats.size);
    for (const { day: d, app_id, config_id, runtime_version, ...counts } of stats.results) {
      expect(rebuilt.stats.get(`${d}|${app_id}|${config_id}|${runtime_version}`)).toEqual(counts);
    }
    expect(rebuildSql(rebuilt)).toContain("INSERT OR IGNORE INTO store_titles (id, store, store_app_id, day) VALUES");
  });

  it("drops store titles that no totals refer to", async () => {
    await post([store()]);
    await env.DB.prepare("INSERT INTO store_titles (store, store_app_id, day) VALUES ('gog', '1', ?)").bind(day).run();
    await retain(env, NOW + 2 * DAY);
    const left = await env.DB.prepare("SELECT store_app_id FROM store_titles").all<any>();
    expect(left.results).toEqual([{ store_app_id: "Sugar" }]);
  });
});

describe("public answers for store titles", () => {
  async function sessions(count: number, make: () => unknown) {
    for (let i = 0; i < count; i += 1) await post([make()]);
  }

  it("lists store titles in store_games over the same floor, keeping games Steam-only", async () => {
    await sessions(4, () => store());
    await sessions(5, () => steam());
    let doc = await get("/v1/compat");
    expect(doc.body.games.map((g: any) => g.steam_app_id)).toEqual([570]);
    expect(doc.body.store_games).toEqual([]);
    expect((await get("/v1/compat/epic/Sugar")).body).toEqual({ store: "epic", store_app_id: "Sugar", status: "Not enough reports", anti_cheat: "unknown" });
    await forgetDocuments("https://stores.test");
    await sessions(1, () => store());
    doc = await get("/v1/compat");
    expect(doc.body.games.map((g: any) => g.steam_app_id)).toEqual([570]);
    expect(doc.body.store_games).toHaveLength(1);
    const game = doc.body.store_games[0];
    expect(game).toMatchObject({ store: "epic", store_app_id: "Sugar", sessions: 5, sources: 5, worked: 1, status: "Runs", anti_cheat: "unknown" });
    expect(game).not.toHaveProperty("steam_app_id");
    expect(Object.keys(game).slice(2)).toEqual(Object.keys(doc.body.games[0]).slice(3));
    expect(game.working.settings.route).toBe("venus-kosmickrisp");
    expect((await get("/v1/compat/epic/Sugar")).body).toEqual(game);
    const viaStore = (await get("/v1/compat/steam/570")).body;
    expect(viaStore).toMatchObject({ store: "steam", store_app_id: "570", sessions: 5 });
    expect(viaStore).not.toHaveProperty("steam_app_id");
    for (const path of ["/v1/compat/local/abc", "/v1/compat/epic/a..b", "/v1/compat/steam/480", "/v1/compat/gog/0123"]) {
      expect((await get(path)).status, path).toBe(404);
    }
  });

  it("serves every store in /v2/recommendations and only Steam in /v1", async () => {
    await sessions(5, () => store());
    await sessions(5, () => store({ store: "steam", store_app_id: "570" }));
    const v1 = await get("/v1/recommendations");
    expect(v1.body.games.map((g: any) => Object.keys(g))).toEqual([["steam_app_id", "working", "popular"]]);
    expect(v1.body.games[0].steam_app_id).toBe(570);
    const v2 = await get("/v2/recommendations");
    expect(v2.status).toBe(200);
    expect(Object.keys(v2.body)).toEqual(["generated", "window_days", "games"]);
    expect(v2.body.games).toEqual(expect.arrayContaining([
      { store: "epic", store_app_id: "Sugar", working: expect.objectContaining({ sessions: 5 }), popular: expect.objectContaining({ sessions: 5 }) },
      { store: "steam", store_app_id: "570", working: expect.objectContaining({ sessions: 5 }), popular: expect.objectContaining({ sessions: 5 }) },
    ]));
    expect(v2.body.games).toHaveLength(2);
    // Cached separately from v1.
    await sessions(5, () => store({ store: "gog", store_app_id: "1207658924" }));
    expect((await get("/v2/recommendations")).body).toEqual(v2.body);
  });

  it("names store titles in the dashboard and alerts", async () => {
    await post([store({ outcome: "game-crash", outcomes: ["game-crash"] })]);
    const dashboard = await get("/v1/admin/dashboard", TOKEN);
    expect(dashboard.body.games).toContainEqual(expect.objectContaining({ title: "epic:Sugar", store: "epic", store_app_id: "Sugar" }));
    expect(dashboard.body.crashes).toEqual([expect.objectContaining({ title: "epic:Sugar", steam_app_id: null, crashes: 1 })]);
    expect(dashboard.body.errors).toEqual([expect.objectContaining({ title: "epic:Sugar", steam_app_id: null, exception: "c0000005" })]);
    const epic = -(await n("SELECT id AS n FROM store_titles"))!;
    await env.DB.prepare("INSERT INTO daily_incidents VALUES (?,?,?,?,?,?,?,?)").bind(day - 1, epic, "hang", "no-frames", "dxmt", "0.1.0", "", 5).run();
    await detectAlerts(env, NOW);
    const alert = await env.DB.prepare("SELECT detail FROM alerts WHERE kind = 'new-incident'").first<string>("detail");
    expect(JSON.parse(alert!)).toEqual({ steam_app_id: null, title: "epic:Sugar", class: "hang", detail: "no-frames", count: 5 });
  });
});

describe("store incidents", () => {
  it("counts schema 2 incidents under the store title, or without a game", async () => {
    expect(await (await incident({ ...incidentFixture, incident_id: id() })).json()).toEqual({ counted: true });
    expect(await (await incident({ ...incidentFixture, incident_id: id(), store: "steam", store_app_id: "230410" })).json()).toEqual({ counted: true });
    expect(await (await incident({ ...incidentFixture, incident_id: id(), class: "app-crash", detail: "vmm", store: null, store_app_id: null })).json()).toEqual({ counted: true });
    const gog = await env.DB.prepare("SELECT id FROM store_titles WHERE store = 'gog' AND store_app_id = '1207658924'").first<number>("id");
    const rows = await env.DB.prepare("SELECT app_id, class FROM daily_incidents ORDER BY app_id").all<any>();
    expect(rows.results).toEqual([{ app_id: -gog!, class: "hang" }, { app_id: 0, class: "app-crash" }, { app_id: 230410, class: "hang" }]);
    const listed = await get("/v1/admin/incidents", TOKEN);
    expect(listed.body.incidents.map((r: any) => [r.title, r.steam_app_id])).toEqual(expect.arrayContaining([
      ["gog:1207658924", null], [null, null], ["steam:230410", 230410],
    ]));
  });

  it("rejects bad store fields and respects the daily title cap", async () => {
    for (const bad of [
      { store: "gog", store_app_id: null },
      { store: null, store_app_id: "1" },
      { store: "local", store_app_id: "a".repeat(64) },
      { store: "gog", store_app_id: "0123" },
      { store: "epic", store_app_id: "../x" },
      { store: "steam", store_app_id: "480" },
      { steam_app_id: 230410 },
      { schema_version: 1 },
    ]) expect((await incident({ ...incidentFixture, incident_id: id(), ...bad })).status, JSON.stringify(bad)).toBe(400);
    await env.DB.prepare("INSERT INTO store_titles (store, store_app_id, day) VALUES ('amazon', 'x', ?)").bind(day).run();
    const full = { ...env, MAX_DAILY_STORE_TITLES: "1" };
    expect(await (await incident({ ...incidentFixture, incident_id: id() }, full)).json()).toEqual({ counted: false, duplicate: false });
    expect(await n("SELECT COUNT(*) AS n FROM daily_incidents")).toBe(0);
  });

  it("spends the new-title allowance only on counted incidents", async () => {
    const small = { ...env, MAX_DAILY_STORE_TITLES: "1" };
    const titles = () => n("SELECT COUNT(*) AS n FROM store_titles");
    // A sender over its daily cap.
    const address = ip();
    await env.DB.prepare("INSERT INTO incident_sources VALUES (?,?,?)")
      .bind(day, await sourceTag(env.SOURCE_TAG_SECRET!, address, day), SOURCE_DAILY_INCIDENTS).run();
    expect(await (await incident({ ...incidentFixture, incident_id: id(), store_app_id: "1" }, small, address)).json())
      .toEqual({ counted: false, duplicate: false });
    // A resent incident ID under a new title.
    const sent = id();
    await incident({ ...incidentFixture, incident_id: sent, class: "app-crash", detail: "vmm", store: null, store_app_id: null }, small);
    expect(await (await incident({ ...incidentFixture, incident_id: sent, store_app_id: "2" }, small)).json())
      .toEqual({ counted: false, duplicate: true });
    expect(await titles()).toBe(0);
    expect(await n("SELECT COUNT(*) AS n FROM daily_rejects")).toBe(0);
    // A genuine new title still fits, and its next incident counts under it.
    expect(await (await incident({ ...incidentFixture, incident_id: id() }, small)).json()).toEqual({ counted: true });
    expect(await (await incident({ ...incidentFixture, incident_id: id() }, small)).json()).toEqual({ counted: true });
    const gog = await env.DB.prepare("SELECT id, day FROM store_titles").all<any>();
    expect(gog.results).toEqual([{ id: expect.any(Number), day }]);
    expect(await n(`SELECT count AS n FROM daily_incidents WHERE app_id = ${-gog.results[0].id}`)).toBe(2);
    // The next new title is refused and metered.
    expect(await (await incident({ ...incidentFixture, incident_id: id(), store_app_id: "3" }, small)).json())
      .toEqual({ counted: false, duplicate: false });
    expect(await titles()).toBe(1);
    expect(await n("SELECT count AS n FROM daily_rejects WHERE reason = 'incident-store-titles'")).toBe(1);
  });
});
