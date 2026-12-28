import { env } from "cloudflare:test";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { handle } from "../src/index";
import { MISSING_DAYS, NAME_DAYS, steamImage, steamNames } from "../src/names";
import fixture from "./fixtures/upload-event-full.json";
import { forgetDocuments } from "./documents";

const now = Date.UTC(2026, 11, 17, 12), today = Math.floor(now / 86_400_000);
const CAPSULE = "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/capsule_184x69.jpg?t=1";
let counter = 0;
const ip = () => `198.21.${++counter >> 8}.${counter & 255}`;

/** A fake appdetails endpoint; `entries` maps app IDs to their data, or null for "no entry". */
function steam(entries: Record<number, Record<string, unknown> | null>) {
  const asked: number[] = [];
  const fetcher = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = new URL(String(input));
    expect(url.hostname).toBe("store.steampowered.com");
    expect(init?.redirect).toBe("manual");
    const app = Number(url.searchParams.get("appids"));
    asked.push(app);
    if (!(app in entries)) return new Response("busy", { status: 429 });
    const data = entries[app];
    return Response.json({ [app]: data ? { success: true, data } : { success: false } });
  }) as typeof fetch;
  return { fetcher, asked };
}
const rows = async () => (await env.DB.prepare("SELECT * FROM steam_names ORDER BY app_id").all()).results;

beforeEach(async () => {
  await env.DB.batch(["steam_names", "daily_stats", "daily_app_sources", "daily_slices", "slice_sources", "seen_events", "source_caps",
    "source_configs", "daily_sources", "configs", "session_summaries", "anti_cheat"].map((t) => env.DB.prepare(`DELETE FROM ${t}`)));
  await forgetDocuments("https://names.test");
});
afterEach(() => vi.unstubAllGlobals());

it("accepts only https images on Steam's CDN hosts", () => {
  expect(steamImage(CAPSULE)).toBe(CAPSULE);
  for (const bad of ["http://shared.akamai.steamstatic.com/a.jpg", "https://example.com/a.jpg", "https://shared.akamai.steamstatic.com.evil.test/a.jpg",
    "https://user@shared.akamai.steamstatic.com/a.jpg", "https://shared.akamai.steamstatic.com/a.svg", "javascript:alert(1)", 5, null]) {
    expect(steamImage(bad), String(bad)).toBeNull();
  }
});

it("serves only cached catalogue URLs without visitor headers or upstream cookies", async () => {
  const key = new Request("https://names.test/cache/cover-v1/570");
  await caches.default.delete(key);
  const cover = () => handle(new Request("https://names.test/v1/covers/570?source=https://example.com/x.jpg", {
    headers: { "cf-connecting-ip": ip(), cookie: "example=1", "user-agent": "Test browser" },
  }), env, now);
  const get = vi.fn();
  vi.stubGlobal("fetch", get);
  expect((await cover()).status).toBe(404);
  expect(get).not.toHaveBeenCalled();
  await env.DB.prepare("INSERT INTO steam_names VALUES (570,'Dota 2',?,?)").bind(CAPSULE, today).run();
  get.mockResolvedValueOnce(Response.redirect("https://example.com/x.jpg"))
    .mockResolvedValueOnce(new Response("<html>", { headers: { "content-type": "image/jpeg" } }))
    .mockResolvedValueOnce(new Response(new Uint8Array(1024 * 1024 + 1).fill(255)))
    .mockResolvedValueOnce(new Response(new Uint8Array([255, 216, 255, 217]), { headers: { "set-cookie": "external=1" } }));
  for (let i = 0; i < 3; i++) expect((await cover()).status).toBe(404);
  for (let i = 0; i < 2; i++) {
    const response = await cover();
    expect(response.status).toBe(200);
    expect(response.headers.get("content-type")).toBe("image/jpeg");
    expect(response.headers.get("set-cookie")).toBeNull();
    expect(response.headers.get("x-content-type-options")).toBe("nosniff");
  }
  expect(get).toHaveBeenCalledTimes(4);
  for (const [url, init] of get.mock.calls) {
    expect(url).toBe(CAPSULE);
    expect(init.redirect).toBe("manual");
    expect(init.headers).toEqual({ "cf-connecting-ip": "0.0.0.0" });
  }
  await caches.default.delete(key);
});

it("looks up missing names once, caches them and falls back without one", async () => {
  const first = steam({ 570: { name: "Dota\u0000 2 ", capsule_imagev5: CAPSULE }, 999: null });
  const names = await steamNames(env.DB, [570, 999, 440, 570, -3], today, 10, first.fetcher);
  expect(first.asked.sort()).toEqual([440, 570, 999]);
  expect(names.get(570)).toEqual({ name: "Dota 2", image: CAPSULE });
  expect(names.get(999)).toEqual({ name: "Steam game 999", image: null });
  // Steam was busy for 440: nothing stored, so a later build asks again.
  expect(names.get(440)).toEqual({ name: "Steam game 440", image: null });
  expect(names.has(-3)).toBe(false);
  expect(await rows()).toEqual([
    { app_id: 570, name: "Dota 2", image: CAPSULE, checked_day: today },
    { app_id: 999, name: null, image: null, checked_day: today },
  ]);
  const again = steam({});
  await steamNames(env.DB, [570, 999], today + MISSING_DAYS - 1, 10, again.fetcher);
  expect(again.asked).toEqual([]);
  await steamNames(env.DB, [570, 999], today + MISSING_DAYS, 10, again.fetcher);
  expect(again.asked).toEqual([999]);
});

it("refreshes stale names, keeps them when Steam fails or drops the game, and bounds lookups", async () => {
  await steamNames(env.DB, [570], today, 10, steam({ 570: { name: "Dota 2", capsule_imagev5: CAPSULE } }).fetcher);
  const later = today + NAME_DAYS;
  expect((await steamNames(env.DB, [570], later, 10, steam({}).fetcher)).get(570)!.name).toBe("Dota 2");
  expect((await steamNames(env.DB, [570], later, 10, steam({ 570: null }).fetcher)).get(570)).toEqual({ name: "Dota 2", image: CAPSULE });
  expect(await rows()).toEqual([{ app_id: 570, name: "Dota 2", image: CAPSULE, checked_day: later }]);
  // Off-CDN images are dropped; missing entries are asked before stale ones.
  const many = steam(Object.fromEntries([1, 2, 3, 4].map((app) => [app, { name: `Game ${app}`, capsule_imagev5: "https://example.com/x.jpg" }])));
  const names = await steamNames(env.DB, [570, 1, 2, 3, 4], later + NAME_DAYS, 2, many.fetcher);
  expect(many.asked.sort()).toEqual([1, 2]);
  expect(names.get(1)).toEqual({ name: "Game 1", image: null });
  expect(names.get(3)!.name).toBe("Steam game 3");
  expect((await steamNames(env.DB, [5], today, 0, many.fetcher)).get(5)!.name).toBe("Steam game 5");
});

it("names public Steam games in /v1/compat with their image and typical frame rate", async () => {
  const fake = steam({ 570: { name: "Dota 2", capsule_imagev5: CAPSULE } });
  vi.stubGlobal("fetch", fake.fetcher);
  const send = () => handle(new Request("https://names.test/v1/events", {
    method: "POST", headers: { "cf-connecting-ip": ip(), "content-type": "application/json" },
    body: JSON.stringify({ schema_version: 1, events: [{ ...fixture, event_id: crypto.randomUUID().replaceAll("-", "") }] }),
  }), env, now);
  const get = (path: string, headers: Record<string, string> = {}) =>
    handle(new Request(`https://names.test${path}`, { headers: { "cf-connecting-ip": ip(), ...headers } }), env, now);
  // Below the floors nothing is public, so Steam is not asked.
  for (let i = 0; i < 4; i++) expect((await send()).status).toBe(200);
  const admin = await (await get("/v1/admin/compat", { authorization: `Bearer ${env.ADMIN_TOKEN}` })).json() as any;
  expect(admin.games[0]).toMatchObject({ steam_app_id: 570, name: "Dota 2", image: null });
  expect(fake.asked).toEqual([]);
  expect((await send()).status).toBe(200);
  const response = await get("/v1/compat");
  expect(response.headers.get("access-control-allow-origin")).toBe("*");
  const data = await response.json() as any;
  expect(data.games).toHaveLength(1);
  expect(data.games[0]).toMatchObject({ steam_app_id: 570, name: "Dota 2", image: CAPSULE, status: "Runs", sessions: 5, frame_rate_band: "90-up" });
  expect(Object.keys(data.games[0]).slice(0, 3)).toEqual(["steam_app_id", "name", "image"]);
  expect(fake.asked).toEqual([570]);
  expect(await (await get("/v1/compat/570")).json()).toMatchObject({ name: "Dota 2" });
  expect(data.hand_checked).toContainEqual({ steam_app_id: 440, name: "Team Fortress 2", status: "Checked by hand" });
  expect(data.hand_checked.some((g: any) => g.steam_app_id === 570)).toBe(false);
  expect(await (await get("/v1/compat/440")).json()).toEqual({ steam_app_id: 440, name: "Team Fortress 2", image: null, status: "Checked by hand", anti_cheat: "unknown" });
  expect(fake.asked).toEqual([570]);
});
