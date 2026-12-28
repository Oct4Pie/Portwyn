// "Tested by Portwyn": sessions from the project's own test Macs
// (session_summaries.source = 'team'). No floors, since the data is ours, but
// only coarse values leave: chip family and memory class, bands, shares and
// dates; never model identifiers or exact frame rates.
import { FPS_COLUMNS, FPS_LIMITS } from "./aggregate";

/** Team sessions on the newest team runtime, or from the last this-many days. */
export const TEAM_RECENT_DAYS = 60;
const MAX_ROWS = 20_000;

type Rating = "perfect" | "playable" | "issues" | "broken";

interface Row {
  app_id: number; day: number; runtime_version: string; app_version: string | null; chip: string | null; memory_gb: number | null;
  outcome: string; worked: number; requested_route: string | null; actual_route: string | null; actual_api: string | null;
  frame_p50_us: number | null; frame_total_us: number | null; one_percent_low_fps: number | null; hitch_count: number | null;
  rating: Rating | null;
}

export interface TeamResult {
  status: string;
  last_tested: string;
  /** Portwyn version of the newest session. */
  version: string | null;
  sessions: number;
  worked: number;
  frame_rate_band: string | null;
  one_percent_low_band: string | null;
  hitches_per_10_minutes: number | null;
  macs: string[];
  routes: string[];
  apis: string[];
  rating: Rating | null;
}

const bandIndex = (fps: number | null) => {
  if (fps == null || !Number.isFinite(fps)) return null;
  const index = FPS_LIMITS.findIndex((limit) => fps < limit);
  return index === -1 ? FPS_COLUMNS.length - 1 : index;
};
/** The lower median band, as the player figures use. */
function medianBand(values: (number | null)[]): string | null {
  const bands = values.map(bandIndex).filter((b): b is number => b !== null).sort((a, b) => a - b);
  return bands.length ? FPS_COLUMNS[bands[Math.ceil(bands.length / 2) - 1]].slice(4).replaceAll("_", "-") : null;
}
/** Distinct values, most common first. */
function ranked(values: (string | null)[], limit: number): string[] {
  const counts = new Map<string, number>();
  for (const v of values) if (v) counts.set(v, (counts.get(v) ?? 0) + 1);
  return [...counts].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0])).slice(0, limit).map(([v]) => v);
}

/** Per internal app_id. `status` maps the worked share and ratings to a label. */
export async function teamResults(
  db: D1Database, today: number, status: (worked: number, ratings: Partial<Record<Rating, number>>) => string,
): Promise<Map<number, TeamResult>> {
  const { results } = await db.prepare(`SELECT app_id, day, runtime_version, app_version, chip, memory_gb, outcome, worked,
      requested_route, actual_route, actual_api, frame_p50_us, frame_total_us, one_percent_low_fps, hitch_count, rating
    FROM session_summaries WHERE source = 'team' ORDER BY id DESC LIMIT ?`).bind(MAX_ROWS).all<Row>();
  const newest = results[0]?.runtime_version;
  const groups = new Map<number, Row[]>();
  for (const r of results) {
    if (r.runtime_version !== newest && r.day < today - TEAM_RECENT_DAYS) continue;
    const group = groups.get(r.app_id);
    if (group) group.push(r);
    else groups.set(r.app_id, [r]);
  }
  const out = new Map<number, TeamResult>();
  for (const [app, rows] of groups) {
    // Interrupted sessions (Portwyn or the Mac stopped) say nothing about the game.
    const judged = rows.filter((r) => r.outcome !== "interrupted");
    if (!judged.length) continue;
    const worked = Math.round((1000 * judged.reduce((n, r) => n + r.worked, 0)) / judged.length) / 1000;
    const ratings: Partial<Record<Rating, number>> = {};
    for (const r of rows) if (r.rating) ratings[r.rating] = (ratings[r.rating] ?? 0) + 1;
    const timed = rows.filter((r) => (r.frame_total_us ?? 0) > 0);
    const us = timed.reduce((n, r) => n + r.frame_total_us!, 0);
    out.set(app, {
      status: status(worked, ratings),
      last_tested: new Date(Math.max(...rows.map((r) => r.day)) * 86_400_000).toISOString().slice(0, 10),
      version: rows[0].app_version,
      sessions: rows.length,
      worked,
      frame_rate_band: medianBand(rows.map((r) => (r.frame_p50_us ? 1e6 / r.frame_p50_us : null))),
      one_percent_low_band: medianBand(rows.map((r) => r.one_percent_low_fps)),
      hitches_per_10_minutes: us > 0 ? Math.round((6e9 * timed.reduce((n, r) => n + (r.hitch_count ?? 0), 0)) / us) / 10 : null,
      macs: ranked(rows.map((r) => (r.chip ? (r.memory_gb ? `${r.chip}/${r.memory_gb}` : r.chip) : null)), 10).sort(),
      routes: ranked(rows.map((r) => r.actual_route ?? (r.requested_route === "composed" ? null : r.requested_route)), 3),
      apis: ranked(rows.map((r) => r.actual_api), 3),
      rating: (ranked(rows.map((r) => r.rating), 1)[0] as Rating | undefined) ?? null,
    });
  }
  return out;
}
