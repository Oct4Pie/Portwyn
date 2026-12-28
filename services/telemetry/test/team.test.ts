import { env } from "cloudflare:test";
import { beforeEach, expect, it } from "vitest";
import { handle, type Env } from "../src/index";
import { testerToken } from "../src/abuse";
import fixture from "./fixtures/upload-event-full.json";
import { forgetDocuments } from "./documents";

const now = Date.UTC(2026, 11, 16, 12);
const TOKEN = "Abc-_0123456789abcdefghijklmnopqrstuvwxyz";
const hex = async (text: string) => [...new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text)))]
  .map((b) => b.toString(16).padStart(2, "0")).join("");
let teamEnv: Env;
let counter = 0;
const ip = () => `198.19.${++counter >> 8}.${counter & 255}`;
const id = () => crypto.randomUUID().replaceAll("-", "");

async function call(path: string, value?: unknown, headers: Record<string, string> = {}, address = ip()) {
  return handle(new Request(`https://team.test${path}`, {
    method: value ? "POST" : "GET",
    headers: { "cf-connecting-ip": address, "content-type": "application/json", ...headers },
    body: value ? JSON.stringify(value) : undefined,
  }), teamEnv, now);
}
const upload = (event: Record<string, unknown>, headers: Record<string, string> = {}, address = ip()) =>
  call("/v1/events", { schema_version: 1, events: [{ ...fixture, event_id: id(), ...event }] }, headers, address);
const team = { "x-portwyn-tester": TOKEN };
const compat = async () => {
  await forgetDocuments("https://team.test");
  return await (await call("/v1/compat")).json() as any;
};

beforeEach(async () => {
  teamEnv = { ...env, TESTER_TOKEN_HASHES: `${"0".repeat(64)}, ${await hex(TOKEN)}` };
  await env.DB.batch(["daily_ratings", "ratings", "rating_sessions", "slice_sources", "daily_slices", "anti_cheat", "daily_stats",
    "daily_app_sources", "daily_exceptions", "daily_fallbacks", "seen_events", "source_caps", "source_configs", "daily_sources", "configs",
    "session_summaries"].map((t) => env.DB.prepare(`DELETE FROM ${t}`)));
});

it("checks tester tokens against the configured hashes", async () => {
  expect(await testerToken(TOKEN, teamEnv.TESTER_TOKEN_HASHES)).toBe(true);
  expect(await testerToken(TOKEN + "x", teamEnv.TESTER_TOKEN_HASHES)).toBe(false);
  expect(await testerToken("short", teamEnv.TESTER_TOKEN_HASHES)).toBe(false);
  expect(await testerToken(TOKEN, undefined)).toBe(false);
  expect(await testerToken(TOKEN, (await hex(TOKEN)).toUpperCase())).toBe(false);
});

it("labels a valid tester header as team, keeps it out of player totals and ignores a wrong one", async () => {
  const address = ip();
  expect(await (await upload({}, team, address)).json()).toEqual({ accepted: 1, duplicates: 0, limited: 0 });
  const count = async (table: string) => env.DB.prepare(`SELECT count(*) AS n FROM ${table}`).first<number>("n");
  for (const table of ["daily_stats", "daily_slices", "daily_app_sources", "daily_sources", "daily_exceptions", "daily_fallbacks", "configs"]) {
    expect(await count(table), table).toBe(0);
  }
  expect(await env.DB.prepare("SELECT source FROM session_summaries").first("source")).toBe("team");
  // The sender cap still counts it.
  expect(await env.DB.prepare("SELECT sessions FROM source_caps").first("sessions")).toBe(1);
  const raw = await env.RAW.list({ prefix: "raw/2026-12-16/" });
  const lines = await Promise.all(raw.objects.map(async (o) => JSON.parse((await (await env.RAW.get(o.key))!.text()).trim())));
  expect(lines.filter((l) => l.source === "team")).toHaveLength(1);
  expect(JSON.stringify(lines)).not.toContain(TOKEN);

  expect((await upload({}, { "x-portwyn-tester": "x".repeat(40) })).status).toBe(200);
  expect((await upload({}, { "x-portwyn-tester": "not a token" })).status).toBe(200);
  expect((await upload({})).status).toBe(200);
  expect(await env.DB.prepare("SELECT SUM(sessions) AS n FROM daily_stats").first("n")).toBe(3);
  expect((await env.DB.prepare("SELECT source, count(*) AS n FROM session_summaries GROUP BY source ORDER BY source").all()).results)
    .toEqual([{ source: "player", n: 3 }, { source: "team", n: 1 }]);
});

it("keeps team ratings on their row, out of player rating totals", async () => {
  const event = id();
  await call("/v1/events", { schema_version: 1, events: [{ ...fixture, event_id: event }] }, team);
  expect((await call("/v1/ratings", { schema_version: 1, event_id: event, rating: "playable" })).status).toBe(200);
  expect(await env.DB.prepare("SELECT rating FROM session_summaries").first("rating")).toBe("playable");
  expect(await env.DB.prepare("SELECT count(*) AS n FROM daily_ratings").first("n")).toBe(0);
  expect(await env.DB.prepare("SELECT count(*) AS n FROM daily_slices").first("n")).toBe(0);
});

it("lists team-only games as Tested by Portwyn, with bands and coarse Macs only", async () => {
  // Many team sessions from one address never clear the player floors.
  for (let i = 0; i < 5; i++) await upload({ steam_app_id: 730 }, team);
  await upload({ steam_app_id: 440, outcome: "game-crash", outcomes: ["game-crash"] }, team);
  const data = await compat();
  expect((await (await call("/v1/titles/730")).json() as any).configs).toEqual([]);
  const game = data.games.find((g: any) => g.steam_app_id === 730);
  expect(game).toEqual({
    steam_app_id: 730, name: "Steam game 730", image: null, status: "Tested by Portwyn", anti_cheat: "unknown",
    team: {
      status: "Runs", last_tested: "2026-12-16", version: "0.9.0-beta.1", sessions: 5, worked: 1, frame_rate_band: "90-up", one_percent_low_band: "30-45",
      hitches_per_10_minutes: Math.round(6e9 * 14 / 1834e6) / 10, macs: ["M5 Max/64"], routes: ["venus-kosmickrisp"], apis: ["vulkan"], rating: null,
    },
  });
  expect(data.games.find((g: any) => g.steam_app_id === 440).team.status).toBe("Fails");
  expect(data.buyer_view).toEqual([]);
  expect(JSON.stringify(data)).not.toContain("Mac17");
  expect(await (await call("/v1/compat/730")).json()).toMatchObject({ status: "Tested by Portwyn" });
});

it("adds the team block to games with player results and keeps player status and figures", async () => {
  for (let i = 0; i < 5; i++) await upload({});
  await upload({ outcome: "game-crash", outcomes: ["game-crash"], runtime_version: "6" }, team);
  const game = (await compat()).games.find((g: any) => g.steam_app_id === 570);
  expect(game).toMatchObject({ status: "Runs", sessions: 5, worked: 1, team: { status: "Fails", sessions: 1, worked: 0 } });
  expect(game.hitches_per_10_minutes).toBe(Math.round(6e9 * 14 / 1834e6) / 10);
});

it("shows only team sessions on the newest team runtime or from the last 60 days", async () => {
  await env.DB.prepare(`INSERT INTO session_summaries (day, app_id, config_id, runtime_version, outcome, worked, played_seconds, source)
    VALUES (?, 620, 'x', '4', 'clean-exit', 1, 600, 'team')`).bind(Math.floor(now / 86_400_000) - 90).run();
  await upload({ steam_app_id: 730, runtime_version: "6" }, team);
  let data = await compat();
  expect(data.games.map((g: any) => g.steam_app_id)).toEqual([730]);
  await env.DB.prepare("UPDATE session_summaries SET runtime_version = '6' WHERE app_id = 620").run();
  data = await compat();
  expect(data.games.map((g: any) => g.steam_app_id).sort()).toEqual([620, 730]);
});
