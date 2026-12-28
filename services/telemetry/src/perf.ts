// Private performance view of session_summaries: per game × route × Mac class,
// players and the project's test Macs (`source`) apart.
import { Hono } from "hono";
import { senderAddress } from "./abuse";
import type { App } from "./index";
import { authorized } from "./index";
import { dayNumber } from "./aggregate";
import { labelRows } from "./stores";

const PRIVATE = { "cache-control": "no-store" };
const MAX_ROWS = 100_000;
const MIN_SESSIONS = 3;
const CPU = ["home", "vmm", "renderer", "game", "guest"] as const;

interface Row {
  app_id: number; route: string; route_ran: number; mac: string; source: string; outcome: string; worked: number;
  frame_p50_us: number | null; frame_total_us: number | null; one_percent_low_fps: number | null; hitch_count: number | null;
  home_cpu_ms_per_frame: number | null; vmm_cpu_ms_per_frame: number | null; renderer_cpu_ms_per_frame: number | null;
  game_cpu_ms_per_frame: number | null; guest_cpu_ms_per_frame: number | null;
  mj_per_frame: number | null; shader_wait_us: number | null; shader_waits_over_100_ms: number | null; fallback: number | null;
}

const round = (v: number) => Math.round(v * 1000) / 1000;

/** Linear-interpolated quantile of the known values, or null. */
export function quantile(values: (number | null)[], q: number): number | null {
  const v = values.filter((x): x is number => x != null && Number.isFinite(x)).sort((a, b) => a - b);
  if (!v.length) return null;
  const at = (v.length - 1) * q, low = Math.floor(at);
  return round(v[low] + (v[Math.ceil(at)] - v[low]) * (at - low));
}

export async function perf(db: D1Database, now: number, days: number) {
  const since = dayNumber(now) - days + 1;
  const { results } = await db.prepare(`SELECT app_id, COALESCE(actual_route, requested_route, 'unknown') AS route,
      actual_route IS NOT NULL AS route_ran,
      COALESCE(chip || '/' || memory_gb, chip, 'unknown') AS mac, source, outcome, worked, frame_p50_us, frame_total_us,
      one_percent_low_fps, hitch_count, home_cpu_ms_per_frame, vmm_cpu_ms_per_frame,
      CASE WHEN game_renderer_cpu_percent IS NOT NULL THEN renderer_cpu_ms_per_frame END AS renderer_cpu_ms_per_frame,
      game_cpu_ms_per_frame, guest_cpu_ms_per_frame, mj_per_frame, shader_wait_us, shader_waits_over_100_ms, fallback
    FROM session_summaries WHERE day >= ? ORDER BY id DESC LIMIT ?`).bind(since, MAX_ROWS + 1).all<Row>();
  const truncated = results.length > MAX_ROWS;
  const groups = new Map<string, Row[]>();
  for (const r of results.slice(0, MAX_ROWS)) {
    const key = `${r.app_id}|${r.route}|${r.route_ran}|${r.mac}|${r.source}`;
    const group = groups.get(key);
    if (group) group.push(r);
    else groups.set(key, [r]);
  }
  const rows = [...groups.values()].filter((g) => g.length >= MIN_SESSIONS).map((g) => {
    const { app_id, route, mac, source } = g[0];
    const judged = g.filter((r) => r.outcome !== "interrupted").length;
    const timed = g.filter((r) => (r.frame_total_us ?? 0) > 0);
    const minutes = timed.reduce((n, r) => n + r.frame_total_us!, 0) / 60e6;
    const cpu = Object.fromEntries(CPU.map((k) => [k, quantile(g.map((r) => r[`${k}_cpu_ms_per_frame`]), 0.5)]));
    // Host total: Home, the VMM (which runs the guest's vCPUs) and the game's renderer.
    // A session without all three would look cheap, so it doesn't count.
    const totals = g.map((r) => {
      const parts = [r.home_cpu_ms_per_frame, r.vmm_cpu_ms_per_frame, r.renderer_cpu_ms_per_frame];
      return parts.every((p) => p != null) ? parts.reduce<number>((n, p) => n + p!, 0) : null;
    });
    const host = quantile(totals, 0.5);
    const fps = g.map((r) => (r.frame_p50_us ? 1e6 / r.frame_p50_us : null));
    const share = (outcome: string) => round(g.filter((r) => r.outcome === outcome).length / g.length);
    return {
      steam_app_id: app_id, route, route_source: g[0].route_ran ? "ran" : "requested", mac, source, sessions: g.length,
      worked: judged ? round(g.reduce((n, r) => n + r.worked, 0) / judged) : null,
      fps_median: quantile(fps, 0.5), fps_p90: quantile(fps, 0.9),
      one_percent_low_median: quantile(g.map((r) => r.one_percent_low_fps), 0.5),
      hitches_per_minute: minutes > 0 ? round(timed.reduce((n, r) => n + (r.hitch_count ?? 0), 0) / minutes) : null,
      cpu_ms_per_frame: { ...cpu, host }, host_cpu_sessions: totals.filter((v) => v != null).length,
      mj_per_frame: quantile(g.map((r) => r.mj_per_frame), 0.5),
      shader_wait_ms: quantile(g.map((r) => (r.shader_wait_us == null ? null : r.shader_wait_us / 1000)), 0.5),
      shader_waits_over_100_ms: g.reduce((n, r) => n + (r.shader_waits_over_100_ms ?? 0), 0),
      fallback_median: quantile(g.map((r) => r.fallback), 0.5),
      crash_share: share("game-crash"), hang_share: share("hang"),
    };
  });
  // Rank by host CPU per frame and by hitch rate; the sum of both ranks orders the list.
  // Ties share a rank: the number of groups strictly worse. Only groups whose route is
  // known to have run count, and a host total needs the minimum of complete sessions.
  const ranked = rows.filter((r) => r.route_source === "ran");
  const hostTotal = (r: (typeof rows)[number]) => (r.host_cpu_sessions >= MIN_SESSIONS ? r.cpu_ms_per_frame.host : null);
  const rank = (value: (r: (typeof rows)[number]) => number | null) => {
    const first = new Map<number, number>();
    ranked.map(value).filter((v): v is number => v != null).sort((a, b) => b - a)
      .forEach((v, i) => { if (!first.has(v)) first.set(v, i); });
    return (r: (typeof rows)[number]) => first.get(value(r) ?? NaN) ?? ranked.length;
  };
  const byCpu = rank(hostTotal), byHitch = rank((r) => r.hitches_per_minute);
  const attention = ranked.filter((r) => hostTotal(r) != null || r.hitches_per_minute != null)
    .map((r) => ({ r, score: byCpu(r) + byHitch(r) }))
    .sort((a, b) => a.score - b.score).slice(0, 25)
    .map(({ r }) => ({ steam_app_id: r.steam_app_id, route: r.route, mac: r.mac, source: r.source, sessions: r.sessions,
      host_cpu_ms_per_frame: hostTotal(r), host_cpu_sessions: r.host_cpu_sessions, hitches_per_minute: r.hitches_per_minute }));
  const [labelled, attentionLabelled] = await Promise.all([labelRows(db, rows), labelRows(db, attention)]);
  return { days, minimum_sessions: MIN_SESSIONS, truncated, groups: labelled, attention: attentionLabelled };
}

export function perfRoutes() {
  return new Hono<App>().get("/v1/admin/perf", async (c) => {
    if (!authorized(c.req.header("authorization"), c.env)) return c.json({ error: "not found" }, 404, PRIVATE);
    const ip = senderAddress(c.req.header("cf-connecting-ip"));
    if (!ip || !c.env.READ_LIMIT) return c.json({ error: "unavailable" }, 503, PRIVATE);
    if (!(await c.env.READ_LIMIT.limit({ key: ip })).success) return c.json({ error: "too many requests" }, 429, PRIVATE);
    const requested = Number(c.req.query("days") ?? 30);
    const days = Number.isInteger(requested) ? Math.min(365, Math.max(1, requested)) : 30;
    return c.json(await perf(c.env.DB, c.var.now, days), 200, PRIVATE);
  });
}
