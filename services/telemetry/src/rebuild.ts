// Rebuilds daily totals from raw R2 objects (raw_version 2). Each raw line is
// one accepted session in its validated form plus the upload's decisions, so
// a rebuild needs no source tags and repeats no cap or limit logic.
import { configId, fallbackReasons, FPS_COLUMNS, outcomeColumn, fpsColumn, sliceFps, firstFrameColumn, sessionSlices, summaryRow, type Outcome, settings, worked } from "./aggregate";
import type { StoreTitle } from "./stores";
import type { Session } from "./validate";

export const RAW_VERSION = 2;

/** One NDJSON line of a raw object. `event` is the summary exactly as uploaded. */
export interface RawLine {
  raw_version: typeof RAW_VERSION;
  day: number;
  outcome: Omit<Outcome, "state">;
  session: Session;
  event: unknown;
  /** Present for the project's own test Macs: summary row only, no totals. */
  source?: "team";
}

type Counts = Record<string, number>;
const STAT_COLUMNS = ["sessions", "worked", "clean_exit", "game_crash", "launch_failure", "hang",
  "renderer_failure", "other_failure", "interrupted", "played_seconds", "fps_unknown", ...FPS_COLUMNS];

export interface Rebuilt {
  configs: Map<string, { route: string | null; settings: string }>;
  /** Key: day|app_id|config_id|runtime_version. */
  stats: Map<string, Counts>;
  /** Key: day|app_id|exception. */
  exceptions: Map<string, number>;
  /** Key: day|app_id. */
  appSources: Map<string, number>;
  /** Key: day|app_id|config_id. */
  configSources: Map<string, number>;
  slices: Map<string, Counts>;
  /** Key: day|app_id|reason. */
  fallbacks: Map<string, number>;
  /** session_summaries rows, without ratings. Raw copies cover only their retention window. */
  summaries: { day: number; app_id: number; config_id: string; row: ReturnType<typeof summaryRow> }[];
  /** Non-Steam titles by (negative) app_id, with the first day seen. */
  storeTitles: Map<number, StoreTitle & { day: number }>;
  /** Lines skipped: other raw versions, or event IDs already seen. */
  skipped: number;
}

function add(map: Map<string, number>, key: string, by = 1) {
  map.set(key, (map.get(key) ?? 0) + by);
}

/** Pass raw objects' text in key order (`raw/<date>/…`). */
export async function rebuild(objects: string[]): Promise<Rebuilt> {
  const out: Rebuilt = { configs: new Map(), stats: new Map(), exceptions: new Map(), appSources: new Map(), configSources: new Map(), slices:new Map(), fallbacks: new Map(), summaries: [], storeTitles: new Map(), skipped: 0 };
  const seen = new Set<string>();
  for (const text of objects) {
    for (const line of text.split("\n")) {
      if (!line.trim()) continue;
      const raw = JSON.parse(line) as RawLine;
      if (raw.raw_version !== RAW_VERSION || seen.has(raw.session.event_id)) {
        out.skipped += 1;
        continue;
      }
      seen.add(raw.session.event_id);
      const s = raw.session;
      if (s.store_title && s.app_id < 0 && !out.storeTitles.has(s.app_id)) out.storeTitles.set(s.app_id, { ...s.store_title, day: raw.day });
      const text = settings(s);
      const id = await configId(text);
      if (raw.source === "team") {
        out.summaries.push({ day: raw.day, app_id: s.app_id, config_id: id, row: summaryRow(s, "team") });
        continue;
      }
      out.configs.set(id, { route: s.requested_route, settings: text });
      const key = `${raw.day}|${s.app_id}|${id}|${s.runtime_version ?? ""}`;
      const row = out.stats.get(key) ?? Object.fromEntries(STAT_COLUMNS.map((c) => [c, 0]));
      row.sessions += 1;
      row.worked += worked(s) ? 1 : 0;
      row[outcomeColumn(s)] += 1;
      row.played_seconds += s.duration_seconds;
      row[fpsColumn(s.frame_p50_us)] += 1;
      out.stats.set(key, row);
      if (raw.outcome.exception_recorded && s.windows_exception) add(out.exceptions, `${raw.day}|${s.app_id}|${s.windows_exception}`);
      if (raw.outcome.new_title_source) add(out.appSources, `${raw.day}|${s.app_id}`);
      if (raw.outcome.new_config_source) add(out.configSources, `${raw.day}|${s.app_id}|${id}`);
      for(const [kind,value] of sessionSlices(s)) {
        // Older raw events have no slice provenance; don't guess sender counts.
        if(!raw.outcome.new_slice_sources || !Object.hasOwn(raw.outcome.new_slice_sources, `${kind}|${value}`))continue;
        const key=`${raw.day}|${s.app_id}|${kind}|${value}`;
        const row=out.slices.get(key)??Object.fromEntries(["sessions","sources","worked","interrupted","played_seconds","fps_unknown",...FPS_COLUMNS,"first_unknown","first_under_10","first_10_30","first_30_60","first_60_up","converted","fallback","shader_wait_us"].map((c)=>[c,0]));
        row.sessions++;row.sources+=raw.outcome.new_slice_sources[`${kind}|${value}`]?1:0;row.worked+=worked(s)?1:0;row.interrupted+=s.outcome==="interrupted"?1:0;row.played_seconds+=s.duration_seconds;
        row[sliceFps(s,kind)]++;row[firstFrameColumn(s.first_frame_ms)]++;row.converted+=s.converted??0;row.fallback+=s.fallback??0;row.shader_wait_us+=s.health?.shader_wait_us??0;
        out.slices.set(key,row);
      }
      for (const [reason, stages] of fallbackReasons(s)) add(out.fallbacks, `${raw.day}|${s.app_id}|${reason}`, stages);
      out.summaries.push({ day: raw.day, app_id: s.app_id, config_id: id, row: summaryRow(s) });
    }
  }
  return out;
}

const quote = (v: string | number | null) => (v === null ? "NULL" : typeof v === "number" ? String(v) : `'${v.replaceAll("'", "''")}'`);

/** SQL that loads a rebuild into an empty scratch database with the same migrations. */
export function rebuildSql(r: Rebuilt): string {
  const lines: string[] = [];
  for (const [app, t] of r.storeTitles) lines.push(`INSERT OR IGNORE INTO store_titles (id, store, store_app_id, day) VALUES (${-app}, ${quote(t.store)}, ${quote(t.store_app_id)}, ${t.day});`);
  for (const [id, c] of r.configs) lines.push(`INSERT INTO configs VALUES (${quote(id)}, ${quote(c.route)}, ${quote(c.settings)});`);
  for (const [key, row] of r.stats) {
    const [day, app, config, runtime] = key.split("|");
    lines.push(`INSERT INTO daily_stats (day, app_id, config_id, runtime_version, ${STAT_COLUMNS.join(", ")}) VALUES (${day}, ${app}, ${quote(config)}, ${quote(runtime)}, ${STAT_COLUMNS.map((c) => row[c]).join(", ")});`);
  }
  for (const [key, n] of r.exceptions) {
    const [day, app, code] = key.split("|");
    lines.push(`INSERT INTO daily_exceptions VALUES (${day}, ${app}, ${quote(code)}, ${n});`);
  }
  for (const [key, n] of r.appSources) {
    const [day, app] = key.split("|");
    lines.push(`INSERT INTO daily_app_sources VALUES (${day}, ${app}, ${n});`);
  }
  for (const [key, n] of r.configSources) {
    const [day, app, config] = key.split("|");
    lines.push(`INSERT INTO daily_sources VALUES (${day}, ${app}, ${quote(config)}, ${n});`);
  }
  for(const [key,row] of r.slices) {
    const [day,app,kind,value]=key.split("|");const columns=Object.keys(row);
    lines.push(`INSERT INTO daily_slices (day,app_id,kind,value,${columns.join(",")}) VALUES (${day},${app},${quote(kind)},${quote(value)},${columns.map((c)=>row[c]).join(",")});`);
  }
  for (const [key, n] of r.fallbacks) {
    const [day, app, reason] = key.split("|");
    lines.push(`INSERT INTO daily_fallbacks VALUES (${day}, ${app}, ${quote(reason)}, ${n});`);
  }
  for (const { day, app_id, config_id, row } of r.summaries) {
    lines.push(`INSERT INTO session_summaries (day, app_id, config_id, ${Object.keys(row).join(", ")}) VALUES (${day}, ${app_id}, ${quote(config_id)}, ${Object.values(row).map(quote).join(", ")});`);
  }
  return lines.join("\n") + "\n";
}
