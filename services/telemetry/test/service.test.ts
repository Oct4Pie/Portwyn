import { env } from "cloudflare:test";
import { beforeEach, describe, expect, it } from "vitest";
import fixture from "./fixtures/upload-event-full.json";
import { forgetDocuments } from "./documents";
import { handle, retain, type Env } from "../src/index";
import { leadingZeroBits, proofDigest, senderAddress, senderHome, senderNetwork, senderTags, sourceTag } from "../src/abuse";
import { bookReport, DAILY_REPORTS, NETWORK_REPORTS, SENDER_REPORTS } from "../src/quota";
import { rebuild, rebuildSql } from "../src/rebuild";

const NOW = Date.UTC(2026, 10, 1, 12);
const DAY = 86_400_000;

type Event = typeof fixture & Record<string, unknown>;

beforeEach(async () => {
  await forgetDocuments("https://telemetry.example");
  await env.DB.batch(["seen_events", "configs", "daily_stats", "daily_exceptions", "source_caps", "source_configs",
    "daily_app_sources", "daily_sources", "daily_rejects", "daily_reports", "controls", "upload_shares", "rating_sessions", "ratings", "daily_ratings", "request_votes", "daily_requests", "anti_cheat", "alerts", "slice_sources", "daily_slices", "daily_fallbacks", "session_summaries"]
    .map((table) => env.DB.prepare(`DELETE FROM ${table}`)));
  const listing = await env.RAW.list();
  if (listing.objects.length) await env.RAW.delete(listing.objects.map((o) => o.key));
});

function event(overrides: Record<string, unknown> = {}): Event {
  const id = crypto.randomUUID().replaceAll("-", "");
  return { ...structuredClone(fixture), event_id: id, ...overrides } as Event;
}

let addresses = 0;
/** A fresh sender address, so tests don't share rate limits or source caps by accident. */
function address(): string {
  addresses += 1;
  return `198.51.${addresses >> 8}.${addresses & 255}`;
}

interface PostOptions { headers?: Record<string, string>; body?: string; now?: number; ip?: string; env?: Env }

function post(events: unknown[], options: PostOptions = {}) {
  return handle(new Request("https://telemetry.example/v1/events", {
    method: "POST",
    headers: { "content-type": "application/json", "cf-connecting-ip": options.ip ?? address(), ...options.headers },
    body: options.body ?? JSON.stringify({ schema_version: 1, events }),
  }), options.env ?? env, options.now ?? NOW);
}

async function get(path: string, headers: Record<string, string> = {}) {
  const request = new Request(`https://telemetry.example${path}`, { headers: { "cf-connecting-ip": address(), ...headers } });
  const response = await handle(request, env, NOW);
  return { status: response.status, body: await response.json() as any, headers: response.headers };
}

describe("uploads", () => {
  it("accepts the app's own upload event and counts it once", async () => {
    const one = event();
    const first = await post([one, one]);
    expect(first.status).toBe(200);
    expect(await first.json()).toEqual({ accepted: 1, duplicates: 1, limited: 0 });
    const retry = await post([one]);
    expect(await retry.json()).toEqual({ accepted: 0, duplicates: 1, limited: 0 });
    const row = await env.DB.prepare("SELECT * FROM daily_stats WHERE app_id = 570").first<any>();
    expect(row).toMatchObject({ sessions: 1, worked: 1, clean_exit: 1, fps_90_up: 1, played_seconds: 1834 });
    const exception = await env.DB.prepare("SELECT * FROM daily_exceptions").first<any>();
    expect(exception).toMatchObject({ app_id: 570, exception: "c0000005", count: 1 });
  });

  it("keeps an anonymous raw copy and nothing about the caller", async () => {
    const response = await post([event()], { ip: "203.0.113.9", headers: { "user-agent": "curl/8" } });
    expect(response.status).toBe(200);
    const listing = await env.RAW.list({ prefix: "raw/2026-11-01/" });
    expect(listing.objects).toHaveLength(1);
    const text = await (await env.RAW.get(listing.objects[0].key))!.text();
    expect(text).not.toContain("203.0.113.9");
    expect(text).not.toContain("curl");
    const line = JSON.parse(text.trim());
    expect(line.event.steam_app_id).toBe(570);
    expect(line.session.app_id).toBe(570);
    const tag = await env.DB.prepare("SELECT source FROM source_caps").first<string>("source");
    expect(tag).toMatch(/^[0-9a-f]{16}$/);
    expect(text).not.toContain(tag);
  });

  it("rejects anything outside the app's schema", async () => {
    expect((await post([event({ extra: true })])).status).toBe(400);
    expect((await post([event({ steam_app_id: 480 })])).status).toBe(400);
    expect((await post([event({ outcomes: ["hang"] })])).status).toBe(400);
    for (const invalid of [
      { app_version: "0.1.0-dev.private-identifier" },
      { runtime_version: "private-identifier" },
      { requested_route: "private-identifier" },
      { actual_route: "private-identifier" },
    ]) {
      expect((await post([event(invalid)])).status).toBe(400);
    }
    const performance = { ...fixture.performance, fps_from_desktop: 1 };
    expect((await post([event({ performance })])).status).toBe(400);
    expect((await post([], {})).status).toBe(400);
    expect((await post(Array.from({ length: 33 }, () => event()))).status).toBe(400);
    expect((await post([event()], { headers: { "content-type": "text/plain" } })).status).toBe(415);
    expect(await env.DB.prepare("SELECT count FROM daily_rejects WHERE reason = 'invalid'").first("count")).toBe(10);
    const huge = "x".repeat(1024 * 1024 + 1);
    expect((await post([event({ app_version: huge })])).status).toBe(413);
    expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM daily_stats").first("n")).toBe(0);
  });

  it("counts converter fallback reasons once per counted session", async () => {
    const one = event();
    (one as any).compiler.fallback_reasons = { "sample-shading": 40, "geometry-tessellation": 2, "metal-pipeline": 0 };
    expect(await (await post([one, one])).json()).toEqual({ accepted: 1, duplicates: 1, limited: 0 });
    const rows = await env.DB.prepare("SELECT reason, stages FROM daily_fallbacks WHERE app_id = 570 ORDER BY reason").all<any>();
    expect(rows.results).toEqual([{ reason: "geometry-tessellation", stages: 2 }, { reason: "sample-shading", stages: 40 }]);
    const unknown = event();
    (unknown as any).compiler.fallback_reasons = { "made-up": 1 };
    expect((await post([unknown])).status).toBe(400);
  });

  it("accepts older apps that omit the compiler fields", async () => {
    const old = event();
    delete (old as any).compiler;
    delete (old as any).compiler_policy;
    expect((await post([old])).status).toBe(200);
    const before = event();
    for (const key of ["actual_api", "host_driver", "load"]) delete (before as any)[key];
    expect((await post([before])).status).toBe(200);
  });

  it("keeps what actually ran and coarse load bins, and rejects anything else", async () => {
    expect((await post([event()])).status).toBe(200);
    const rows = await env.DB.prepare(
      "SELECT kind, value FROM daily_slices WHERE app_id = 570 AND kind IN ('actual-route','actual-api','host-driver','game-cpu','renderer-cpu','vmm-cpu','gpu-busy','guest-memory','shown-share') ORDER BY kind",
    ).all<any>();
    expect(rows.results).toEqual([
      { kind: "actual-api", value: "vulkan" },
      { kind: "actual-route", value: "venus-kosmickrisp" },
      { kind: "game-cpu", value: "1-2" },
      { kind: "gpu-busy", value: "50-80" },
      { kind: "guest-memory", value: "70-90" },
      { kind: "host-driver", value: "kosmickrisp" },
      { kind: "renderer-cpu", value: "1-2" },
      { kind: "shown-share", value: "50-90" },
      { kind: "vmm-cpu", value: "2-4" },
    ]);
    const dashboard = await get("/v1/admin/dashboard", { authorization: `Bearer ${env.ADMIN_TOKEN}` });
    expect(dashboard.body.load).toContainEqual({ kind: "actual-route", value: "venus-kosmickrisp", sessions: 1, worked: 1, slow: 0 });
    for (const bad of [
      { actual_api: "d3d13" },
      { host_driver: "Apple M5 Max" },
      { load: { ...fixture.load, mac_gpu_busy_percent: 101 } },
      { load: { ...fixture.load, process: "Warframe.x64.exe" } },
      { load: { ...fixture.load, game_cpu_percent: -1 } },
    ]) expect((await post([event(bad)])).status).toBe(400);
  });
});

describe("public answers", () => {
  // One sender each, so only the session minimum is under test here.
  async function sessions(count: number, overrides: Record<string, unknown>) {
    for (let i = 0; i < count; i += 1) await post([event(overrides)]);
  }

  it("publishes one cached all-game document, with private below-floor developer results", async () => {
    await sessions(1, { steam_app_id: 12210, requested_route: "dxmt" });
    expect((await get("/v1/admin/recommendations")).status).toBe(404);
    const admin = await get("/v1/admin/recommendations", { authorization: `Bearer ${env.ADMIN_TOKEN}` });
    expect(admin.headers.get("cache-control")).toBe("no-store");
    expect(admin.body.games[0].working).toMatchObject({ sessions: 1, worked: 1, median: "90-up", settings: { route: "dxmt" } });
    let publicDoc = await get("/v1/recommendations");
    expect(publicDoc.status).toBe(200);
    expect(publicDoc.headers.get("cache-control")).toBe("public, max-age=3600");
    expect(publicDoc.body.games).toEqual([]);
    await sessions(4, { steam_app_id: 12210, requested_route: "dxmt" });
    // A cache hit remains unchanged even after D1 changes, including query strings.
    expect((await get("/v1/recommendations?ignored=1")).body).toEqual(publicDoc.body);
    await forgetDocuments("https://telemetry.example");
    publicDoc = await get("/v1/recommendations");
    expect(publicDoc.body.games[0].working.sessions).toBe(5);
    await sessions(7, { steam_app_id: 12210, requested_route: "dxvk-kosmickrisp", outcome: "game-crash", outcomes: ["game-crash"] });
    const uncached = await get("/v1/admin/recommendations", { authorization: `Bearer ${env.ADMIN_TOKEN}` });
    expect(uncached.body.games[0].popular.settings.route).toBe("dxvk-kosmickrisp");
    expect(uncached.body.games[0].working.settings.route).toBe("dxmt");
    await sessions(9, { steam_app_id: 12210, requested_route: "composed" });
    const choosable = await get("/v1/admin/recommendations", { authorization: `Bearer ${env.ADMIN_TOKEN}` });
    expect(choosable.body.games).toEqual(uncached.body.games);
  });

  it("keeps both public floors and limits even on recommendation cache hits", async () => {
    await post(Array.from({ length: 5 }, () => event({ steam_app_id: 730 })), { ip: address() });
    expect((await get("/v1/recommendations")).body.games).toEqual([]);
    const request = new Request("https://telemetry.example/v1/recommendations", { headers: { "cf-connecting-ip": address() } });
    expect((await handle(request, { ...env, READ_LIMIT: undefined }, NOW)).status).toBe(503);
    expect((await handle(request, { ...env, READ_LIMIT: { limit: async () => ({ success: false }) } as RateLimit }, NOW)).status).toBe(429);
  });

  it("bounds the document at the 2000 most-played qualifying games", async () => {
    const day = Math.floor(NOW / DAY);
    await env.DB.prepare("INSERT INTO configs(config_id, route, settings) VALUES ('one','dxvk-kosmickrisp',?)")
      .bind(JSON.stringify({ route: "dxvk-kosmickrisp", faster_shader_preparation: null, background_shader_mode: null, compute_at_load: null, cold_draws: null })).run();
    await env.DB.prepare(`WITH RECURSIVE ids(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM ids WHERE x<2001)
      INSERT INTO daily_stats(day,app_id,config_id,runtime_version,sessions,worked,clean_exit)
      SELECT ?,x,'one','5',x+5,x+5,x+5 FROM ids`).bind(day).run();
    await env.DB.prepare(`INSERT INTO daily_sources(day,app_id,config_id,sources)
      SELECT day,app_id,config_id,3 FROM daily_stats`).run();
    const result = await get("/v1/recommendations");
    expect(result.body.games).toHaveLength(2000);
    expect(result.body.games[0].steam_app_id).toBe(2);
    expect(result.body.games.at(-1).steam_app_id).toBe(2001);
  });

  it("shows popular and working settings only with enough sessions behind them", async () => {
    const dxvk = { steam_app_id: 12210, requested_route: "dxvk-kosmickrisp", windows_exception: null };
    const dxmt = { steam_app_id: 12210, requested_route: "dxmt", windows_exception: null };
    await sessions(4, dxmt);
    let summary = await get("/v1/titles/12210");
    expect(summary.body.configs).toEqual([]);
    expect(summary.body.popular).toBeNull();
    expect(summary.headers.get("access-control-allow-origin")).toBe("*");

    await sessions(1, dxmt);
    await sessions(4, { ...dxvk, outcome: "game-crash", outcomes: ["game-crash"] });
    await sessions(3, dxvk);
    summary = await get("/v1/titles/12210");
    expect(summary.body.sessions).toBe(12);
    expect(summary.body.popular.settings.route).toBe("dxvk-kosmickrisp");
    expect(summary.body.popular.failures["game-crash"]).toBe(0.571);
    expect(summary.body.working.settings.route).toBe("dxmt");
    expect(summary.body.working.worked).toBe(1);
    expect(summary.body.working.frame_rate.median).toBe("90-up");
  });

  it("does not count interrupted or short sessions as working", async () => {
    await sessions(5, { steam_app_id: 440, duration_seconds: 30 });
    await sessions(5, { steam_app_id: 440, outcome: "interrupted", outcomes: ["interrupted"] });
    const summary = await get("/v1/titles/440");
    expect(summary.body.popular.sessions).toBe(10);
    expect(summary.body.popular.worked).toBe(0);
    expect(summary.body.working).toBeNull();
  });

  it("keeps per-runtime detail and exception codes behind the admin token", async () => {
    await post([event({ steam_app_id: 730 })]);
    expect((await get("/v1/admin/titles/730")).status).toBe(404);
    expect((await get("/v1/admin/titles/730", { authorization: "Bearer wrong" })).status).toBe(404);
    const detail = await get("/v1/admin/titles/730", { authorization: `Bearer ${env.ADMIN_TOKEN}` });
    expect(detail.status).toBe(200);
    expect(detail.body.configs[0].runtime_version).toBe("5");
    expect(detail.body.windows_exceptions).toEqual([{ exception: "c0000005", count: 1 }]);
  });
});

describe("session summaries", () => {
  it("records estimated FSR 3 motion only with the new presentation schema", async () => {
    const presentation = {
      ...fixture.performance.presentation, frame_generation: true, frame_generation_method: "fsr3-estimated",
      generated_frames: 27000, generated_share: 0.5,
    };
    const performance = { ...fixture.performance, presentation };
    const old = { ...performance, presentation: { ...presentation, schema_version: 1 } };
    expect((await post([event({ performance: old })])).status).toBe(400);
    expect((await post([event({ performance })])).status).toBe(200);
    const row = await env.DB.prepare("SELECT frame_generation_method FROM session_summaries").first();
    expect(row?.frame_generation_method).toBe("fsr3-estimated");
  });

  it("keeps generated frames separate from game presents", async () => {
    const presentation = {
      ...fixture.performance.presentation, frame_generation: true, frame_generation_method: "portwyn",
      generated_frames: 27000, generated_share: 0.5, fallback_count: 4, displayed_fps: 59.89,
    };
    const performance = { ...fixture.performance, presentation };
    expect((await post([event({ performance })])).status).toBe(200);
    const row = await env.DB.prepare("SELECT * FROM session_summaries").first();
    expect(row).toMatchObject({
      frame_generation: 1, frame_generation_method: "portwyn", frames_shown: 54000,
      generated_frames: 27000, generated_share: 0.5, fallback_count: 4, displayed_fps: 59.89,
    });
    for (const changed of [{ generated_share: 1 }, { frame_generation: false }, { frame_generation_method: "unknown" }]) {
      const invalid = { ...performance, presentation: { ...presentation, ...changed } };
      expect((await post([event({ performance: invalid })])).status).toBe(400);
    }
  });

  it("keeps one anonymous row per counted session with per-frame costs", async () => {
    const one = event();
    expect(await (await post([one, one])).json()).toEqual({ accepted: 1, duplicates: 1, limited: 0 });
    expect(await (await post([one])).json()).toEqual({ accepted: 0, duplicates: 1, limited: 0 });
    const rows = (await env.DB.prepare("SELECT * FROM session_summaries").all<Record<string, any>>()).results;
    expect(rows).toHaveLength(1);
    const row = rows[0];
    expect(Object.keys(row)).not.toContain("event_id");
    expect(JSON.stringify(row)).not.toContain(one.event_id);
    const frames = fixture.performance.game_frame_times, load = fixture.load;
    const fps = (frames.samples * 1e6) / frames.total_us;
    expect(row).toMatchObject({
      app_id: 570, runtime_version: "5", chip: "M5 Max", memory_gb: 64, model_identifier: "Mac17,7",
      performance_cores: 6, efficiency_cores: 12, gpu_cores: 40, outcome: "clean-exit", worked: 1, played_seconds: 1834,
      actual_route: "venus-kosmickrisp", host_driver: "kosmickrisp", frame_p50_us: 11111, frame_p99_us: 25000,
      one_percent_low_fps: 41.5, point_one_percent_low_fps: 12.25, hitch_count: 14, present_errors: 0,
      first_frame_ms: 8400, gpu_busy_percent: 62, portwyn_power_mw: 21000, renderer_power_mw: 14000,
      host_memory_mb: 310 + 9800 + 2400, guest_memory_mb: 11800, guest_cpus: 4, power_source: "plugged-in",
      low_power_mode: 0, thermal_pressure: 0, frame_rate_limit: "display", background_throttle: 1, hardware_tso: 1,
      upscaling_mode: "quality", upscaling_method: "metal-fx", frame_generation: 0, frame_generation_method: null,
      game_integrated: 0, thermal_state: "nominal", base_fps: 53.98, displayed_fps: 29.44, generated_frames: 0,
      generated_share: 0, fallback_count: 0,
      shader_wait_us: 1200000, shader_waits_over_50_ms: 0, shader_waits_over_100_ms: 0, converted: 1204, fallback: 33,
      rating: null,
    });
    expect(row.home_cpu_ms_per_frame).toBeCloseTo((load.home_cpu_percent * 10) / fps, 2);
    expect(row.vmm_cpu_ms_per_frame).toBeCloseTo((load.vmm_cpu_percent * 10) / fps, 2);
    expect(row.renderer_cpu_ms_per_frame).toBeCloseTo((load.game_renderer_cpu_percent * 10) / fps, 2);
    expect(row.game_cpu_ms_per_frame).toBeCloseTo((load.game_cpu_percent * 10) / fps, 2);
    expect(row.guest_cpu_ms_per_frame).toBeCloseTo((load.guest_cpu_percent * load.guest_cpus * 10) / fps, 2);
    expect(row.mj_per_frame).toBeCloseTo(load.portwyn_power_mw / fps, 2);
    const link = await env.DB.prepare("SELECT session_row FROM rating_sessions WHERE event_id = ?").bind(one.event_id).first("session_row");
    expect(link).toBe(row.id);
  });

  it("leaves unmeasured fields empty and links store titles' rows", async () => {
    const bare = event();
    for (const key of ["load", "hardware", "session_settings", "mac_class", "conditions", "health", "compiler"]) delete (bare as any)[key];
    (bare as any).performance = { ...fixture.performance, game_frame_times: null };
    const store = { ...event(), schema_version: 2, store: "epic", store_app_id: "Sugar" } as any;
    delete store.steam_app_id;
    expect(await (await post([bare, store])).json()).toEqual({ accepted: 2, duplicates: 0, limited: 0 });
    const rows = (await env.DB.prepare("SELECT * FROM session_summaries ORDER BY id").all<Record<string, any>>()).results;
    expect(rows[0]).toMatchObject({ frame_p50_us: null, home_cpu_ms_per_frame: null, mj_per_frame: null, chip: null, hardware_tso: null });
    expect(rows[1].app_id).toBeLessThan(0);
    const links = await env.DB.prepare("SELECT session_row FROM rating_sessions ORDER BY session_row").all<any>();
    expect(links.results.map((r) => r.session_row)).toEqual(rows.map((r) => r.id));
  });

  it("keeps each fixed frame cap separate from match display and unlimited", async () => {
    const limits = ["fps-30", "fps-40", "fps-60"];
    const events = limits.map(frame_rate_limit => event({
      session_settings: { ...fixture.session_settings, schema_version: 2, frame_rate_limit },
    }));
    expect((await post(events)).status).toBe(200);
    const rows = await env.DB.prepare("SELECT frame_rate_limit FROM session_summaries ORDER BY frame_rate_limit").all();
    expect(rows.results.map(row => row.frame_rate_limit)).toEqual(limits);
  });

  it("rejects fine or unknown hardware and settings fields", async () => {
    for (const invalid of [
      { hardware: { ...fixture.hardware, model_identifier: "Mac17,7 C02XYZ" } },
      { hardware: { ...fixture.hardware, serial: "x" } },
      { hardware: { ...fixture.hardware, gpu_cores: 4096 } },
      { session_settings: { ...fixture.session_settings, frame_rate_limit: "30" } },
      { session_settings: { ...fixture.session_settings, schema_version: 2, frame_rate_limit: "fps-45" } },
      { session_settings: { ...fixture.session_settings, user: "x" } },
    ]) expect((await post([event(invalid)])).status).toBe(400);
    expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM session_summaries").first("n")).toBe(0);
  });

  it("serves per game, route and Mac medians and an attention list to admins only", async () => {
    const admin = { authorization: `Bearer ${env.ADMIN_TOKEN}` };
    const slow = { ...fixture.load, vmm_cpu_percent: 600 };
    for (let i = 0; i < 3; i++) await post([event({ load: slow })]);
    for (let i = 0; i < 3; i++) await post([event({ steam_app_id: 730 })]);
    for (let i = 0; i < 2; i++) await post([event({ steam_app_id: 440 })]);
    expect((await get("/v1/admin/perf")).status).toBe(404);
    const response = await get("/v1/admin/perf", admin);
    expect(response.status).toBe(200);
    expect(response.headers.get("cache-control")).toBe("no-store");
    const { groups, attention, days } = response.body;
    expect(days).toBe(30);
    expect(groups.map((g: any) => g.steam_app_id).sort()).toEqual([570, 730]);
    const dota = groups.find((g: any) => g.steam_app_id === 570);
    expect(dota).toMatchObject({ route: "venus-kosmickrisp", mac: "M5 Max/64", sessions: 3, worked: 1, one_percent_low_median: 41.5, crash_share: 0, hang_share: 0 });
    expect(dota.fps_median).toBeCloseTo(1e6 / 11111, 2);
    expect(dota.hitches_per_minute).toBeCloseTo((14 * 60e6) / 1834e6, 2);
    expect(dota.cpu_ms_per_frame.host).toBeGreaterThan(groups.find((g: any) => g.steam_app_id === 730).cpu_ms_per_frame.host);
    expect(attention[0]).toMatchObject({ steam_app_id: 570, title: "steam:570" });
    expect((await get("/v1/admin/perf?days=1", admin)).body.days).toBe(1);
  });
});

describe("performance ranking", () => {
  const perf = async () => (await get("/v1/admin/perf", { authorization: `Bearer ${env.ADMIN_TOKEN}` })).body;
  const load = { ...fixture.load, home_cpu_percent: 20, vmm_cpu_percent: 100, renderer_cpu_percent: 90, game_renderer_cpu_percent: 60 };
  const { samples, total_us } = fixture.performance.game_frame_times;
  const fps = (samples * 1e6) / total_us;
  const send = async (count: number, change: Record<string, unknown>) => {
    for (let i = 0; i < count; i++) expect((await post([event(change)])).status).toBe(200);
  };

  it("counts only sessions with every part in the host total", async () => {
    // One complete session and four that would look cheap.
    await send(1, { load });
    await send(1, { load: { ...load, home_cpu_percent: null } });
    await send(1, { load: { ...load, vmm_cpu_percent: null } });
    await send(2, { load: { ...load, game_renderer_cpu_percent: null } });
    // Lighter, but complete.
    await send(3, { steam_app_id: 730, load: { ...load, vmm_cpu_percent: 50 } });
    const { groups, attention } = await perf();
    const part = groups.find((g: any) => g.steam_app_id === 570), full = groups.find((g: any) => g.steam_app_id === 730);
    expect(part).toMatchObject({ sessions: 5, host_cpu_sessions: 1, route_source: "ran" });
    expect(part.cpu_ms_per_frame.host).toBeCloseTo((180 * 10) / fps, 2);
    expect(part.cpu_ms_per_frame.renderer).toBeCloseTo((60 * 10) / fps, 2);
    expect(full).toMatchObject({ sessions: 3, host_cpu_sessions: 3 });
    // One session is too few to rank a host total.
    expect(attention.map((a: any) => [a.steam_app_id, a.host_cpu_sessions, a.host_cpu_ms_per_frame]))
      .toEqual([[730, 3, full.cpu_ms_per_frame.host], [570, 1, null]]);
  });

  it("doesn't take all renderers for the game's, in new or stored rows", async () => {
    await send(3, { load: { ...load, game_renderer_cpu_percent: null } });
    const row = await env.DB.prepare("SELECT * FROM session_summaries").first<any>();
    expect(row).toMatchObject({ renderer_cpu_percent: 90, game_renderer_cpu_percent: null, renderer_cpu_ms_per_frame: null });
    expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM daily_slices WHERE kind = 'renderer-cpu'").first("n")).toBe(0);
    // As stored before this was fixed.
    await env.DB.prepare("UPDATE session_summaries SET renderer_cpu_ms_per_frame = 9").run();
    const [group] = (await perf()).groups;
    expect(group.cpu_ms_per_frame).toMatchObject({ renderer: null, host: null });
    expect(group.host_cpu_sessions).toBe(0);
  });

  it("keeps a requested route apart from one that ran, and out of the ranking", async () => {
    await send(3, { load, requested_route: "dxmt", actual_route: "dxmt" });
    await send(3, { load: { ...load, vmm_cpu_percent: 900 }, requested_route: "dxmt", actual_route: null });
    const { groups, attention } = await perf();
    expect(groups.map((g: any) => [g.route, g.route_source, g.sessions]).sort())
      .toEqual([["dxmt", "ran", 3], ["dxmt", "requested", 3]]);
    expect(attention).toHaveLength(1);
    expect(attention[0].host_cpu_ms_per_frame).toBe(groups.find((g: any) => g.route_source === "ran").cpu_ms_per_frame.host);
  });

  it("serves the dashboard page and its data", async () => {
    await send(3, { load });
    const page = await handle(new Request("https://telemetry.example/admin"), env, NOW);
    expect(page.status).toBe(200);
    expect(await page.text()).toContain("Graphics that ran and load");
    const { body } = await get("/v1/admin/dashboard", { authorization: `Bearer ${env.ADMIN_TOKEN}` });
    expect(body.games).toContainEqual(expect.objectContaining({ title: "steam:570", sessions: 3 }));
    expect(body.load).toContainEqual(expect.objectContaining({ kind: "renderer-cpu", value: "0.5-1", sessions: 3 }));
  });
});

describe("retention", () => {
  it("drops old event IDs, session rows and totals", async () => {
    const old = NOW - 800 * DAY;
    await post([event({ steam_app_id: 10 })], { now: old });
    await post([event({ steam_app_id: 20 })], { now: NOW - 100 * DAY });
    await post([event({ steam_app_id: 25 })], { now: NOW - 400 * DAY });
    await post([event({ steam_app_id: 30 })], { now: NOW });
    await retain(env, NOW);
    const apps = await env.DB.prepare("SELECT DISTINCT app_id FROM daily_stats ORDER BY app_id").all<any>();
    expect(apps.results.map((r) => r.app_id)).toEqual([20, 25, 30]);
    expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM seen_events").first("n")).toBe(1);
    const rows = await env.DB.prepare("SELECT app_id FROM session_summaries ORDER BY app_id").all<any>();
    expect(rows.results.map((r) => r.app_id)).toEqual([20, 30]);
  });

  it("expires raw objects by upload age across every page, even after a missed month", async () => {
    await env.RAW.put("raw/2010-01-01/first.ndjson", "first");
    await env.RAW.put("raw/2010-01-02/second.ndjson", "second");
    const latest = await env.RAW.put("raw/undated.ndjson", "third");
    if (!latest) throw new Error("raw test object was not written");
    const paged = {
      list: (options?: R2ListOptions) => env.RAW.list({ ...options, limit: 1 }),
      delete: env.RAW.delete.bind(env.RAW),
    } as R2Bucket;
    await retain({ ...env, RAW: paged }, latest.uploaded.getTime());
    expect((await env.RAW.list({ prefix: "raw/" })).objects).toHaveLength(3);

    await retain({ ...env, RAW: paged }, latest.uploaded.getTime() + 91 * DAY);
    expect((await env.RAW.list({ prefix: "raw/" })).objects).toHaveLength(0);
  });
});

const refuse = { limit: async () => ({ success: false }) } as unknown as RateLimit;
const n = (sql: string) => env.DB.prepare(sql).first<number>("n");

describe("abuse controls", () => {
  it("counts one IPv6 connection as one sender", () => {
    expect(senderAddress("2001:db8:0:12::1")).toBe("2001:db8:0:12::/64");
    expect(senderAddress("2001:DB8:0:0012:ffff:1:2:3")).toBe("2001:db8:0:12::/64");
    expect(senderAddress("2001:db8::5")).toBe("2001:db8:0:0::/64");
    expect(senderAddress("2001:db8:0:13::1")).not.toBe(senderAddress("2001:db8:0:12::1"));
    expect(senderAddress("::ffff:203.0.113.7")).toBe("203.0.113.7");
    expect(senderAddress("203.0.113.7")).toBe("203.0.113.7");
    expect(senderAddress(undefined)).toBeUndefined();
    const network = (address: string) => senderNetwork(senderAddress(address)!);
    expect(network("2001:db8:7:12::1")).toBe("2001:db8:7::/48");
    expect(network("2001:db8:7:ff00::1")).toBe(network("2001:db8:7:12::1"));
    expect(network("2001:db8::5")).toBe("2001:db8:0::/48");
    expect(network("203.0.113.7")).toBe("203.0.113.0/24");
    const home = (address: string) => senderHome(senderAddress(address)!);
    expect(home("2001:db8:7:12ab::1")).toBe("2001:db8:7:1200::/56");
    expect(home("2001:db8:7:12::1")).toBe("2001:db8:7:0::/56");
    expect(home("203.0.113.7")).toBe("203.0.113.7");
  });

  it("counts a home's /56 once in the player floors", async () => {
    for (const net of ["5500", "5501", "55ff", "5600"]) {
      expect((await post([event({ steam_app_id: 55 })], { ip: `2001:db8:9:${net}::1` })).status).toBe(200);
    }
    expect(await n("SELECT SUM(sources) AS n FROM daily_app_sources WHERE app_id = 55")).toBe(2);
  });

  it("limits uploads to four batches a minute per address", async () => {
    const ip = address();
    for (let i = 0; i < 4; i += 1) expect((await post([event()], { ip })).status).toBe(200);
    const limited = await post([event()], { ip });
    expect(limited.status).toBe(429);
    expect(limited.headers.get("retry-after")).toBe("60");
    expect((await post([event()])).status).toBe(200);
  });

  it("has a global limit that is counted for the daily report", async () => {
    const response = await post([event()], { env: { ...env, GLOBAL_UPLOAD_LIMIT: refuse } });
    expect(response.status).toBe(429);
    expect(await n("SELECT count AS n FROM daily_rejects WHERE reason = 'global-limit'")).toBe(1);
    expect(await n("SELECT COUNT(*) AS n FROM daily_stats")).toBe(0);
  });

  it("fails closed without its limiters, secret or sender address", async () => {
    for (const missing of ["UPLOAD_LIMIT", "GLOBAL_UPLOAD_LIMIT", "SOURCE_TAG_SECRET"]) {
      expect((await post([event()], { env: { ...env, [missing]: undefined } })).status).toBe(503);
    }
    expect((await post([event()], { env: { ...env, SOURCE_TAG_SECRET: "short" } })).status).toBe(503);
    expect((await post([event()], { headers: { "cf-connecting-ip": "" } })).status).toBe(403);
    const read = await handle(new Request("https://telemetry.example/v1/titles/570"), env, NOW);
    expect(read.status).toBe(503);
    const unbound = await handle(new Request("https://telemetry.example/v1/titles/570", { headers: { "cf-connecting-ip": address() } }),
      { ...env, READ_LIMIT: undefined }, NOW);
    expect(unbound.status).toBe(503);
    expect(await n("SELECT COUNT(*) AS n FROM daily_stats")).toBe(0);
  });

  it("limits public reads per address", async () => {
    const response = await handle(new Request("https://telemetry.example/v1/titles/570", { headers: { "cf-connecting-ip": address() } }),
      { ...env, READ_LIMIT: refuse }, NOW);
    expect(response.status).toBe(429);
  });

  it("pauses uploads with a variable, or with a D1 row and no deploy", async () => {
    expect((await post([event()], { env: { ...env, UPLOADS_ENABLED: "false" } })).status).toBe(503);
    await env.DB.prepare("INSERT INTO controls VALUES ('uploads', 'paused')").run();
    const paused = await post([event()]);
    expect(paused.status).toBe(503);
    expect(paused.headers.get("retry-after")).toBe("3600");
    await env.DB.prepare("DELETE FROM controls").run();
    expect((await post([event()])).status).toBe(200);
    expect(await n("SELECT SUM(sessions) AS n FROM daily_stats")).toBe(1);
  });

  it("caps each daily sender at ten sessions per game", async () => {
    const ip = address();
    const first = await post(Array.from({ length: 12 }, () => event({ steam_app_id: 620 })), { ip });
    expect(await first.json()).toEqual({ accepted: 10, duplicates: 0, limited: 2 });
    // Another game, another sender, or the next day are separate allowances.
    expect(await (await post([event({ steam_app_id: 400 })], { ip })).json()).toMatchObject({ accepted: 1 });
    expect(await (await post([event({ steam_app_id: 620 })])).json()).toMatchObject({ accepted: 1 });
    expect(await (await post([event({ steam_app_id: 620 })], { ip, now: NOW + DAY })).json()).toMatchObject({ accepted: 1 });
    expect(await n("SELECT SUM(sessions) AS n FROM daily_stats WHERE app_id = 620")).toBe(12);
    expect(await n("SELECT count AS n FROM daily_rejects WHERE reason = 'source-cap'")).toBe(2);
    // A capped event is final: its retry is a duplicate, not a second chance.
    const tags = await env.DB.prepare("SELECT DISTINCT source FROM source_caps WHERE app_id = 620").all<{ source: string }>();
    expect(tags.results).toHaveLength(3); // two senders today, the first again tomorrow under a new tag
    expect(tags.results.every((t) => !t.source.includes(ip))).toBe(true);
    expect(await n("SELECT COUNT(*) AS n FROM seen_events WHERE state = 'capped'")).toBe(2);
  });

  it("does not let a capped event count when retried", async () => {
    const ip = address();
    const batch = Array.from({ length: 11 }, () => event({ steam_app_id: 621 }));
    await post(batch, { ip });
    expect(await (await post([batch[10]])).json()).toEqual({ accepted: 0, duplicates: 1, limited: 0 });
    expect(await n("SELECT SUM(sessions) AS n FROM daily_stats WHERE app_id = 621")).toBe(10);
  });

  it("needs three daily sender codes behind a public answer", async () => {
    const one = { steam_app_id: 70, windows_exception: null };
    const [a, b] = [address(), address()];
    await post(Array.from({ length: 5 }, () => event(one)), { ip: a });
    await post(Array.from({ length: 5 }, () => event(one)), { ip: b });
    expect((await get("/v1/titles/70")).body.configs).toEqual([]);
    await post([event(one)]);
    const summary = await get("/v1/titles/70");
    expect(summary.body).toMatchObject({ minimum_sources: 3, sessions: 11 });
    expect(summary.body.popular.sources).toBe(3);
  });

  it("counts the same address once per day toward the public floor", async () => {
    const ip = address();
    for (const daysAgo of [2, 1, 0]) {
      await post([event(), event()], { ip, now: NOW - daysAgo * DAY });
    }
    expect((await get("/v1/titles/570")).body.popular).toMatchObject({ sessions: 6, sources: 3 });
  });

  it("bounds new rows, games and exception codes per day", async () => {
    const small = { ...env, MAX_DAILY_ROWS: "2", MAX_DAILY_TITLES: "2", MAX_DAILY_EXCEPTION_KEYS: "1" };
    const ip = address();
    expect(await (await post([event({ steam_app_id: 1, runtime_version: "1" }), event({ steam_app_id: 1, runtime_version: "2" }),
      event({ steam_app_id: 1, runtime_version: "3" })], { ip, env: small })).json())
      .toEqual({ accepted: 2, duplicates: 0, limited: 1 });
    // Existing rows still count.
    expect(await (await post([event({ steam_app_id: 1, runtime_version: "1" })], { env: small })).json())
      .toMatchObject({ accepted: 1 });
    const titles = { ...small, MAX_DAILY_ROWS: "100" };
    expect(await (await post([event({ steam_app_id: 2 }), event({ steam_app_id: 3 })], { env: titles })).json())
      .toEqual({ accepted: 1, duplicates: 0, limited: 1 });
    expect(await n("SELECT count AS n FROM daily_rejects WHERE reason = 'over-limit'")).toBe(2);
    // A new exception code past the limit is dropped; the session still counts.
    expect(await (await post([event({ steam_app_id: 2, windows_exception: "c0000409" })], { env: titles })).json())
      .toMatchObject({ accepted: 1 });
    // Game 1's fixture code is the day's one key; game 2's two codes were dropped.
    expect(await n("SELECT COUNT(*) AS n FROM daily_exceptions")).toBe(1);
    expect(await n("SELECT count AS n FROM daily_rejects WHERE reason = 'exception-keys'")).toBe(2);
  });

  it("checks a proof of work bound to the batch and the time when required", async () => {
    const strict = { ...env, REQUIRE_PROOF_OF_WORK: "true", PROOF_OF_WORK_BITS: "8" };
    const body = JSON.stringify({ schema_version: 1, events: [event()] });
    const bytes = new TextEncoder().encode(body);
    const minute = Math.floor(NOW / 60_000);
    let nonce = 0;
    while (leadingZeroBits(await proofDigest(bytes, minute, nonce.toString(16))) < 8) nonce += 1;
    const proof = `v1:${minute}:${nonce.toString(16)}`;
    expect((await post([], { body, env: strict })).status).toBe(400);
    const other = JSON.stringify({ schema_version: 1, events: [event()] });
    expect((await post([], { body: other, env: strict, headers: { "portwyn-proof": proof } })).status).toBe(400);
    expect((await post([], { body, env: strict, now: NOW + 11 * 60_000, headers: { "portwyn-proof": proof } })).status).toBe(400);
    expect(await n("SELECT count AS n FROM daily_rejects WHERE reason = 'proof'")).toBe(3);
    expect((await post([], { body, env: strict, headers: { "portwyn-proof": proof } })).status).toBe(200);
    // Off by default: today's app sends no proof.
    expect((await post([event()])).status).toBe(200);
  });
});

describe("rebuilding and reporting", () => {
  it("keeps only accepted sessions raw and rebuilds the same totals from them", async () => {
    const ip = address();
    const repeated = event({ steam_app_id: 90 });
    await post([repeated, repeated, ...Array.from({ length: 11 }, () => event({ steam_app_id: 90 }))], { ip });
    await post([repeated]);
    await post([event({ steam_app_id: 91, outcome: "hang", outcomes: ["hang"], windows_exception: "C0000005" })]);
    await post([event({ steam_app_id: 91, runtime_version: "6" })], { now: NOW + DAY });
    // A team session is raw too, but rebuilds only its summary row.
    const token = "t".repeat(40), hash = [...new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(token)))]
      .map((b) => b.toString(16).padStart(2, "0")).join("");
    await post([event({ steam_app_id: 92 })], { headers: { "x-portwyn-tester": token }, env: { ...env, TESTER_TOKEN_HASHES: hash } });
    const listing = await env.RAW.list({ prefix: "raw/" });
    expect(listing.objects).toHaveLength(4); // the retry stored nothing
    const objects = await Promise.all(listing.objects.map(async (o) => (await env.RAW.get(o.key))!.text()));
    const rebuilt = await rebuild(objects);
    expect(rebuilt.skipped).toBe(0);
    const pairs = await env.DB.prepare("SELECT * FROM daily_slices WHERE kind LIKE 'presentation-%'").all<Record<string, string | number>>();
    expect(pairs.results.length).toBeGreaterThan(0);
    for (const { day, app_id, kind, value, ...counts } of pairs.results) {
      expect(rebuilt.slices.get(`${day}|${app_id}|${kind}|${value}`)).toEqual(counts);
    }
    const stats = await env.DB.prepare("SELECT * FROM daily_stats").all<Record<string, number | string>>();
    expect(stats.results).toHaveLength(rebuilt.stats.size);
    for (const row of stats.results) {
      const { day, app_id, config_id, runtime_version, ...counts } = row;
      expect(rebuilt.stats.get(`${day}|${app_id}|${config_id}|${runtime_version}`)).toEqual(counts);
    }
    const table = async (sql: string) => (await env.DB.prepare(sql).all<Record<string, unknown>>()).results
      .map((r) => Object.values(r).join("|"));
    const entries = (m: Map<string, number>) => [...m].map(([k, v]) => `${k}|${v}`).sort();
    expect(await table("SELECT day, app_id, exception, count FROM daily_exceptions ORDER BY 1, 2, 3")).toEqual(entries(rebuilt.exceptions));
    expect(await table("SELECT day, app_id, sources FROM daily_app_sources ORDER BY 1, 2")).toEqual(entries(rebuilt.appSources));
    expect((await table("SELECT day, app_id, config_id, sources FROM daily_sources")).sort()).toEqual(entries(rebuilt.configSources));
    expect(rebuildSql(rebuilt)).toContain("INSERT INTO daily_stats");
    const summaries = (await env.DB.prepare("SELECT * FROM session_summaries").all<Record<string, unknown>>()).results
      .map(({ id: _id, rating: _rating, ...row }) => JSON.stringify(row)).sort();
    expect(summaries).toEqual(rebuilt.summaries.map(({ day, app_id, config_id, row }) => JSON.stringify({ day, app_id, config_id, ...row })).sort());
    expect(rebuildSql(rebuilt)).toContain("INSERT INTO session_summaries");
  });

  it("writes a daily anomaly summary and then forgets the day's sender tags", async () => {
    const ip = address();
    await post(Array.from({ length: 12 }, () => event({ steam_app_id: 55 })), { ip });
    await post([event({ steam_app_id: 55 })]);
    await post([event({ extra: true })]);
    await post([event({ steam_app_id: 56 })], { now: NOW + DAY });
    await retain(env, NOW + DAY);
    const report = JSON.parse((await env.DB.prepare("SELECT report FROM daily_reports").first<string>("report"))!);
    expect(report).toMatchObject({
      day: "2026-11-01",
      accepted_sessions: 11,
      sources: 2,
      sessions_per_source: { "1": 1, "2-3": 0, "4-9": 0, "10-31": 1, "32+": 0 },
      sources_at_game_cap: 1,
      concentrated_titles: [{ app_id: 55, sessions: 11, top: 10 }],
      rejects: { invalid: 1, "source-cap": 2 },
      size: { rows: 1, titles: 1, exception_keys: 1 },
    });
    expect(JSON.stringify(report)).not.toMatch(/[0-9a-f]{16}/);
    // Only today's tags remain; yesterday's public counts stay.
    expect(await n(`SELECT COUNT(*) AS n FROM source_caps WHERE day < ${Math.floor((NOW + DAY) / DAY)}`)).toBe(0);
    expect(await n("SELECT COUNT(*) AS n FROM source_caps")).toBe(1);
    expect(await n("SELECT SUM(sources) AS n FROM daily_app_sources WHERE app_id = 55")).toBe(2);
    await retain(env, NOW + DAY);
    expect(await n("SELECT COUNT(*) AS n FROM daily_reports")).toBe(1);
  });
});

describe("problem reports", () => {
  const TOKEN = { authorization: "Bearer test-admin-token-0123456789abcdef0123456789" };
  function sample(overrides: Record<string, unknown> = {}) {
    return {
      schema_version: 1, report_id: "ABCDE23456",
      summary: { identity: { steam_app_id: 570 }, outcomes: [{ class: "game-crash", elapsed_ms: 1, evidence: "x" }] },
      description: "It froze on the menu.", logs: { "log-1": "line one\nline two" }, ...overrides,
    };
  }
  function send(body: unknown, ip = address()) {
    return handle(new Request("https://telemetry.example/v1/reports", {
      method: "POST", headers: { "content-type": "application/json", "cf-connecting-ip": ip },
      body: typeof body === "string" ? body : JSON.stringify(body),
    }), env, NOW);
  }

  it("labels reports with the game's store and ID, from current and older apps", async () => {
    const reports = [
      ["BCDEF23456", { title: { store: "epic", store_app_id: "Sugar", build: "1.0" } }, { store: "epic", store_app_id: "Sugar" }],
      ["CDEFG23456", { title: { store: "steam", store_app_id: "570" } }, { steam_app_id: "570" }],
      ["DEFGH23456", { title: { store: "local", store_app_id: "x" }, steam_app_id: 480 }, {}],
    ] as const;
    for (const [id, identity, game] of reports) {
      const body = sample({ report_id: id, summary: { identity, outcomes: [{ class: "game-crash" }] } });
      expect((await send(body)).status).toBe(201);
      const object = await env.RAW.get(`reports/${id}.json`);
      expect(object!.customMetadata).toEqual({ ...game, outcome: "game-crash", screenshot: "0" });
    }
  });

  it("stores a report once, without the caller, for admins only", async () => {
    const first = await send(sample(), "203.0.113.7");
    expect(first.status).toBe(201);
    expect(await first.json()).toEqual({ id: "ABCDE23456" });
    expect((await send(sample({ description: "replaced?" }))).status).toBe(409);
    const object = await env.RAW.get("reports/ABCDE23456.json");
    const text = await object!.text();
    expect(text).toContain("It froze on the menu.");
    expect(text).not.toContain("203.0.113.7");
    expect(object!.customMetadata).toEqual({ steam_app_id: "570", outcome: "game-crash", screenshot: "0" });
    expect((await get("/v1/admin/reports")).status).toBe(404);
    expect((await get("/v1/admin/reports/ABCDE-23456")).status).toBe(404);
    const list = await get("/v1/admin/reports", TOKEN);
    expect(list.body.reports).toMatchObject([{ id: "ABCDE23456", steam_app_id: "570", outcome: "game-crash" }]);
    const one = await get("/v1/admin/reports/abcde-23456", TOKEN);
    expect(one.body.description).toBe("It froze on the menu.");
  });

  it("rejects anything outside the app's report shape", async () => {
    for (const bad of [
      sample({ report_id: "abcde23456" }), sample({ report_id: "ABCDE2345O" }), sample({ extra: 1 }),
      sample({ logs: { "../x": "y" } }), sample({ screenshot: { format: "png", base64: "not base64!" } }), "{",
    ]) {
      expect((await send(bad)).status).toBe(400);
    }
    expect((await env.RAW.list({ prefix: "reports/" })).objects).toHaveLength(0);
  });

  it("caps a day of reports per sender and in all, and counts only stored ones", async () => {
    const used = (source: string) => env.DB.prepare(`SELECT uploads FROM upload_shares WHERE kind = 'report' AND source ${source} ''`).first<number>("uploads");
    expect((await send(sample({ report_id: "AAAAA33333" }), "203.0.113.90")).status).toBe(201);
    expect((await send(sample({ report_id: "AAAAA33333" }), "203.0.113.90")).status).toBe(409);
    expect([await used("="), await used("!=")]).toEqual([1, 1]);
    await env.DB.prepare("UPDATE upload_shares SET uploads = ? WHERE source != ''").bind(SENDER_REPORTS.uploads).run();
    // The per-minute limit of the first sender is used up, so move its count to a new one.
    await env.DB.prepare("UPDATE upload_shares SET source = ? WHERE source != ''")
      .bind(await sourceTag(env.SOURCE_TAG_SECRET, "203.0.113.91", Math.floor(NOW / DAY))).run();
    expect((await send(sample({ report_id: "AAAAA33334" }), "203.0.113.91")).status).toBe(429);
    expect((await send(sample({ report_id: "AAAAA33334" }), "203.0.113.92")).status).toBe(201);
    await env.DB.prepare("UPDATE upload_shares SET bytes = ? WHERE source = ''").bind(DAILY_REPORTS.bytes).run();
    expect((await send(sample({ report_id: "AAAAA33335" }), "203.0.113.93")).status).toBe(429);
    expect((await env.RAW.list({ prefix: "reports/" })).objects).toHaveLength(2);
    const rejects = await env.DB.prepare("SELECT reason FROM daily_rejects WHERE reason LIKE 'report-%' ORDER BY reason").all<{ reason: string }>();
    expect(rejects.results.map((r) => r.reason)).toEqual(["report-daily-cap", "report-sender-cap"]);
  });

  it("leaves room for others when one IPv6 network fills its share", async () => {
    await env.DB.prepare("DELETE FROM alerts").run();
    const day = Math.floor(NOW / DAY);
    let sent = 0;
    for (let net = 0; net < 256; net++) {
      const sender = await senderTags(env.SOURCE_TAG_SECRET, senderAddress(`2001:db8:1:${(net << 8).toString(16)}::1`)!, day);
      while (await bookReport(env, NOW, day, sender, 8 * 1024 ** 2) === "booked") sent++;
    }
    expect(sent * 8 * 1024 ** 2).toBe(NETWORK_REPORTS.bytes);
    expect((await send(sample({ report_id: "AAAAA44444" }), "203.0.113.120")).status).toBe(201);
    expect((await send(sample({ report_id: "AAAAA44445" }), "2001:db8:2:1::1")).status).toBe(201);
    expect((await send(sample({ report_id: "AAAAA44446" }), "2001:db8:1:1::1")).status).toBe(429);
    const total = await env.DB.prepare("SELECT uploads FROM upload_shares WHERE kind = 'report' AND source = ''").first("uploads");
    expect(total).toBe(sent + 2);
    expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM alerts").first("n")).toBe(0);
    await env.DB.prepare("UPDATE upload_shares SET bytes = ? WHERE source = ''").bind(DAILY_REPORTS.bytes / 2).run();
    expect((await send(sample({ report_id: "AAAAA44447" }), "203.0.113.121")).status).toBe(201);
    expect(await env.DB.prepare("SELECT kind FROM alerts").first("kind")).toBe("uploads-half-used");
  });

  it("limits reports per address and deletes them after the retention period", async () => {
    const ip = address();
    expect((await send(sample({ report_id: "AAAAA22222" }), ip)).status).toBe(201);
    expect((await send(sample({ report_id: "AAAAA22223" }), ip)).status).toBe(201);
    expect((await send(sample({ report_id: "AAAAA22224" }), ip)).status).toBe(429);
    await retain(env, Date.now() + 31 * DAY);
    expect((await env.RAW.list({ prefix: "reports/" })).objects).toHaveLength(0);
  });
});
