import { STORE_APP_ID } from "./stores";
import type { Session } from "./validate";

export const FPS_COLUMNS = ["fps_under_20", "fps_20_30", "fps_30_45", "fps_45_60", "fps_60_90", "fps_90_up"] as const;
export const FPS_LIMITS = [20, 30, 45, 60, 90];
/** A session "worked" when it ended normally after at least two minutes of play. */
export const WORKED_SECONDS = 120;

export function dayNumber(ms: number): number {
  return Math.floor(ms / 86_400_000);
}

export function fpsColumn(p50Us: number | null): string {
  if (p50Us === null) return "fps_unknown";
  return rateColumn(1_000_000 / p50Us);
}

function rateColumn(fps: number) {
  const index = FPS_LIMITS.findIndex((limit) => fps < limit);
  return FPS_COLUMNS[index === -1 ? FPS_COLUMNS.length - 1 : index];
}

/** Keep the game's cadence and the display's cadence in separate histograms. */
export function sliceFps(session: Session, kind: string): string {
  if (kind !== "presentation-base" && kind !== "presentation-shown") return fpsColumn(session.frame_p50_us);
  const rate = kind === "presentation-base" ? session.presentation?.base_fps : session.presentation?.displayed_fps;
  return rate == null ? "fps_unknown" : rateColumn(rate);
}

export function outcomeColumn(session: Session): string {
  switch (session.outcome) {
    case "clean-exit": return "clean_exit";
    case "game-crash": return "game_crash";
    case "launch-failure": return "launch_failure";
    case "hang": return "hang";
    case "renderer-failure": return "renderer_failure";
    case "interrupted": return "interrupted";
    default: return "other_failure";
  }
}

export function worked(session: Session): boolean {
  return session.outcome === "clean-exit" && session.outcomes.length === 1
    && session.duration_seconds >= WORKED_SECONDS;
}

/** The choices a player can make for one game, in a stable order. */
export function settings(session: Session): string {
  const p = session.policy;
  return JSON.stringify({
    route: session.requested_route,
    faster_shader_preparation: p?.faster_shader_preparation ?? null,
    background_shader_mode: p?.background_shader_mode ?? null,
    compute_at_load: p?.compute_at_load ?? null,
    cold_draws: p?.cold_draws
      ? [p.cold_draws.mode, p.cold_draws.wait_ms, p.cold_draws.repeated_targets_only, p.cold_draws.skip_occlusion]
      : null,
  });
}

export async function configId(text: string): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return [...new Uint8Array(digest).slice(0, 8)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

/** Daily limits applied inside the upload transaction. */
export interface Limits {
  /** Sessions one source tag may add per game per UTC day. */
  sourceSessions: number;
  /** New game × settings × runtime rows per day (bounds titles and settings). */
  dailyRows: number;
  /** Different games per day. */
  dailyTitles: number;
  /** Different (game, exception code) keys per day. */
  dailyExceptionKeys: number;
  /** New non-Steam titles (store_titles rows) per day. */
  dailyStoreTitles: number;
  /** False once the day's daily_slices rows are used up; read once per upload. */
  newSlices: boolean;
}

/** New daily_slices rows per day. */
export const DAILY_SLICE_ROWS = 60_000;

/** Per-session result, read from the statement changes of one upload batch. */
export interface Outcome {
  /** "unresolved": a new store title the day's cap refused; the event is forgotten. */
  state: "accepted" | "duplicate" | "capped" | "over-limit" | "unresolved";
  exception_recorded: boolean;
  new_title_source: boolean;
  new_config_source: boolean;
  new_slice_sources?: Record<string, boolean>;
}

/** Fixed dimensions; no paths, account identifiers or typed player values. */
export function sessionSlices(session: Session): [string,string][] {
  const slices:[string,string][]=[["all","all"]];
  slices.push(["outcome",outcomeColumn(session)]);
  if(session.app_version)slices.push(["version",session.app_version]);
  if(session.mac_class) {
    slices.push(["chip",session.mac_class.chip],["chip-memory",`${session.mac_class.chip}/${session.mac_class.memory_gb}`]);
    if(session.frame_p50_us!==null)slices.push(["chip-fps",session.mac_class.chip],["chip-memory-fps",`${session.mac_class.chip}/${session.mac_class.memory_gb}`]);
    if((session.health?.memory_pressure_events??0)>0)slices.push(["memory-pressure-memory",`${session.mac_class.chip}/${session.mac_class.memory_gb}`]);
  }
  if(session.first_frame_ms!==null)slices.push(["first-frame","all"]);
  // Sender floor for public frame-time figures from session_summaries.
  if(session.frame_p50_us!==null)slices.push(["frame-times","all"]);
  const p = session.presentation;
  const cap = session.session_settings?.frame_rate_limit;
  // Only compare measured pairs. A requested effect that never ran is
  // neither an observation of that method nor a deliberate Off baseline.
  if (p && session.mac_class && cap && p.upscaling_mode && p.base_fps != null && p.displayed_fps != null
      && (p.upscaling_mode !== "off") === (p.upscaling_method != null)
      && p.frame_generation === (p.frame_generation_method != null)) {
    // Match display, and 60 fps or no limit with frame generation, can mean
    // 30 → 60 or 40 → 120. Give each refresh class its own rates and thresholds.
    const byRefresh = cap === "display" || (p.frame_generation && (cap === "fps-60" || cap === "unlimited"));
    const refresh = byRefresh && session.conditions?.refresh;
    const key = JSON.stringify([session.mac_class.chip, cap, p.upscaling_mode,
      p.upscaling_method, p.frame_generation_method, p.game_integrated, ...(refresh ? [refresh] : [])]);
    slices.push(["presentation-base", key], ["presentation-shown", key]);
  }
  if(session.windows_exception)slices.push(["exception",session.windows_exception]);
  for(const [name,count] of Object.entries(session.setting_changes??{}))if(count>0)slices.push(["setting-change",name]);
  const h=session.health,c=session.conditions;
  if(h?.vm_start_ms!=null)slices.push(["vm-start",h.vm_start_ms<10000?"under-10s":h.vm_start_ms<30000?"10-30s":h.vm_start_ms<60000?"30-60s":"60s-up"]);
  for(const [kind,value] of Object.entries({
    resolution:c?.resolution,refresh:c?.refresh,window:c?.window,power:c?.power,
    "low-power":c?.low_power_mode,"thermal-pressure":c?.thermal_pressure,
    "vm-failed":h?.vm_failed,"portwyn-failed":h?.portwyn_failed,"force-stopped":h?.force_stopped,
    "memory-pressure":h?.memory_pressure_events==null?null:h.memory_pressure_events>0,
    "out-of-memory":h?.out_of_memory_events==null?null:h.out_of_memory_events>0,
    "route-mismatch":session.route_mismatch,
  }))if(value!=null)slices.push([kind,String(value)]);
  slices.push(...loadSlices(session));
  return slices;
}

/** Coarse bins for what ran and how loaded the Mac and the guest were. */
export function loadSlices(session: Session): [string, string][] {
  const slices: [string, string][] = [];
  if (session.actual_route) slices.push(["actual-route", session.actual_route]);
  if (session.actual_api) slices.push(["actual-api", session.actual_api]);
  if (session.host_driver) slices.push(["host-driver", session.host_driver]);
  const bin = (value: number | null | undefined, limits: number[], labels: string[]) => {
    if (value == null) return null;
    const index = limits.findIndex((limit) => value < limit);
    return labels[index === -1 ? labels.length - 1 : index];
  };
  const cores = [50, 100, 200, 400], coreLabels = ["under-0.5", "0.5-1", "1-2", "2-4", "4-up"];
  const l = session.load;
  const memory = l?.guest_memory_mb != null && l.guest_memory_total_mb ? (100 * l.guest_memory_mb) / l.guest_memory_total_mb : null;
  const real = session.frames_shown == null ? null : Math.max(0, session.frames_shown - (session.presentation?.generated_frames ?? 0));
  const shown = real != null && session.frames_presented ? (100 * real) / session.frames_presented : null;
  for (const [kind, value] of [
    ["game-cpu", bin(l?.game_cpu_percent, cores, coreLabels)],
    ["renderer-cpu", bin(l?.game_renderer_cpu_percent, cores, coreLabels)],
    ["vmm-cpu", bin(l?.vmm_cpu_percent, cores, coreLabels)],
    ["gpu-busy", bin(l?.mac_gpu_busy_percent, [50, 80, 95], ["under-50", "50-80", "80-95", "95-up"])],
    ["guest-memory", bin(memory, [70, 90], ["under-70", "70-90", "90-up"])],
    ["shown-share", bin(shown, [50, 90], ["under-50", "50-90", "90-up"])],
  ] as const) if (value) slices.push([kind, value]);
  return slices;
}

export function firstFrameColumn(ms:number|null):string {
  return ms===null?"first_unknown":ms<10000?"first_under_10":ms<30000?"first_10_30":ms<60000?"first_30_60":"first_60_up";
}

/** Index of each meaningful statement in a session's group. A store title
 * inserts its mint and refusal (2, 3) after overLimit, shifting the rest. */
const STEP = { seen: 0, overLimit: 1, cap: 2, exception: 6, appSource: 6, configSource: 8 } as const;
const UNRESOLVED = 3;

/** Reasons with a nonzero count, in a fixed order. */
export function fallbackReasons(session: Session): [string, number][] {
  return Object.entries(session.fallback_reasons ?? {}).filter((e): e is [string, number] => (e[1] ?? 0) > 0).sort(([a], [b]) => a.localeCompare(b));
}

/** Rows kept per day in session_summaries; later sessions still count in the totals. */
export const DAILY_SESSION_ROWS = 50_000;

const perFrame = (value: number | null | undefined, fps: number | null) =>
  value == null || fps === null ? null : Math.round((1000 * value) / fps) / 1000;
const flag = (value: boolean | null | undefined) => (value == null ? null : value ? 1 : 0);

/** Where a session came from: players, or the project's own test Macs. */
export type SessionSource = "player" | "team";

/** session_summaries columns other than id, day, app_id, config_id and rating. */
export function summaryRow(session: Session, source: SessionSource = "player"): Record<string, string | number | null> {
  const f = session.frames ?? null, l = session.load ?? null, m = session.mac_class ?? null;
  const presentation = session.presentation;
  const h = session.health ?? null, c = session.conditions ?? null, hw = session.hardware ?? null, ss = session.session_settings ?? null;
  const fps = f && f.total_us > 0 ? (f.samples * 1_000_000) / f.total_us : null;
  // Percent of one core: percent / 100 cores × 1000 ms/s ÷ frames/s.
  const cpu = (percent: number | null | undefined) => perFrame(percent == null ? null : percent * 10, fps);
  const host = [l?.home_memory_mb, l?.vmm_memory_mb, l?.renderer_memory_mb].filter((v): v is number => v != null);
  return {
    runtime_version: session.runtime_version ?? "",
    app_version: session.app_version,
    chip: m?.chip ?? null, memory_gb: m?.memory_gb ?? null, macos_major: m?.macos_major ?? null,
    model_identifier: hw?.model_identifier ?? null, performance_cores: hw?.performance_cores ?? null,
    efficiency_cores: hw?.efficiency_cores ?? null, gpu_cores: hw?.gpu_cores ?? null,
    outcome: session.outcome,
    worked: worked(session) ? 1 : 0,
    played_seconds: session.duration_seconds,
    windows_exception: session.windows_exception,
    requested_route: session.requested_route, actual_route: session.actual_route,
    actual_api: session.actual_api ?? null, host_driver: session.host_driver ?? null, frame_source: session.frame_source,
    frame_samples: f?.samples ?? null, frame_total_us: f?.total_us ?? null,
    frame_p50_us: f?.p50_us ?? null, frame_p95_us: f?.p95_us ?? null, frame_p99_us: f?.p99_us ?? null, frame_max_us: f?.maximum_us ?? null,
    one_percent_low_fps: f?.one_percent_low_fps ?? null, point_one_percent_low_fps: f?.point_one_percent_low_fps ?? null,
    hitch_count: f?.hitch_count ?? null,
    frames_presented: session.frames_presented ?? null, frames_shown: session.frames_shown ?? null,
    present_errors: session.present_errors ?? null, first_frame_ms: session.first_frame_ms,
    sampled_seconds: l?.sampled_seconds ?? null,
    home_cpu_percent: l?.home_cpu_percent ?? null, vmm_cpu_percent: l?.vmm_cpu_percent ?? null,
    renderer_cpu_percent: l?.renderer_cpu_percent ?? null, game_renderer_cpu_percent: l?.game_renderer_cpu_percent ?? null,
    game_cpu_percent: l?.game_cpu_percent ?? null, guest_cpu_percent: l?.guest_cpu_percent ?? null, guest_cpus: l?.guest_cpus ?? null,
    home_cpu_ms_per_frame: cpu(l?.home_cpu_percent), vmm_cpu_ms_per_frame: cpu(l?.vmm_cpu_percent),
    // The game's own renderer only: all renderers include the desktop's.
    renderer_cpu_ms_per_frame: cpu(l?.game_renderer_cpu_percent),
    game_cpu_ms_per_frame: cpu(l?.game_cpu_percent),
    // guest_cpu_percent is a share of all guest CPUs.
    guest_cpu_ms_per_frame: cpu(l?.guest_cpu_percent != null && l.guest_cpus != null ? l.guest_cpu_percent * l.guest_cpus : null),
    gpu_busy_percent: l?.mac_gpu_busy_percent ?? null, gpu_busy_max_percent: l?.mac_gpu_busy_max_percent ?? null,
    portwyn_power_mw: l?.portwyn_power_mw ?? null, renderer_power_mw: l?.game_renderer_power_mw ?? null,
    mj_per_frame: perFrame(l?.portwyn_power_mw, fps),
    host_memory_mb: host.length ? host.reduce((a, b) => a + b, 0) : null,
    game_memory_mb: l?.game_memory_mb ?? null, guest_memory_mb: l?.guest_memory_mb ?? null, guest_memory_total_mb: l?.guest_memory_total_mb ?? null,
    power_source: c?.power ?? null, low_power_mode: flag(c?.low_power_mode), thermal_pressure: flag(c?.thermal_pressure),
    resolution: c?.resolution ?? null, refresh: c?.refresh ?? null, window: c?.window ?? null,
    frame_rate_limit: ss?.frame_rate_limit ?? null, background_throttle: flag(ss?.background_throttle), hardware_tso: flag(ss?.hardware_tso),
    vm_start_ms: h?.vm_start_ms ?? null, memory_pressure_events: h?.memory_pressure_events ?? null, out_of_memory_events: h?.out_of_memory_events ?? null,
    shader_wait_us: h?.shader_wait_us ?? null,
    shader_waits_over_50_ms: session.shader_waits_over_50_ms ?? null, shader_waits_over_100_ms: session.shader_waits_over_100_ms ?? null,
    converted: session.converted ?? null, fallback: session.fallback ?? null,
    source,
    upscaling_mode: presentation?.upscaling_mode ?? null, upscaling_method: presentation?.upscaling_method ?? null,
    frame_generation: flag(presentation?.frame_generation), frame_generation_method: presentation?.frame_generation_method ?? null,
    game_integrated: flag(presentation?.game_integrated), thermal_state: presentation?.thermal_state ?? null,
    base_fps: presentation?.base_fps ?? null, displayed_fps: presentation?.displayed_fps ?? null,
    generated_frames: presentation?.generated_frames ?? null, generated_share: presentation?.generated_share ?? null,
    fallback_count: presentation?.fallback_count ?? null,
  };
}

export function statementCount(session: Session): number {
  return (session.windows_exception ? 13 : 12) + 2*sessionSlices(session).length + fallbackReasons(session).length
    + (session.store_title ? 3 : 0);
}

/**
 * One atomic group per session (D1 runs a batch as one transaction). The event
 * ID row's `state` carries the decision through the group: 'pending' when new,
 * then 'over-limit', 'capped' or 'counted', and 'accepted' at the end, so a
 * retry or an in-batch duplicate never counts again. Only a counted session
 * touches configs, totals, exception codes or source counts. A new store
 * title's row is minted only for a new event under the day's limits, so a
 * duplicate or limited session never spends the new-title allowance.
 * A team session passes the same seen, limit and cap steps but adds only its
 * session_summaries row (and rating join): player totals and floors never
 * include it.
 */
export async function sessionStatements(
  db: D1Database, session: Session, day: number, source: string, limits: Limits, team = false,
): Promise<D1PreparedStatement[]> {
  const text = settings(session);
  const id = await configId(text);
  const outcome = outcomeColumn(session);
  const fps = fpsColumn(session.frame_p50_us);
  const title = session.store_title;
  const A = title ? STORE_APP_ID : "?";
  const a = title ? [title.store, title.store_app_id] : [session.app_id];
  const runtime = session.runtime_version ?? "";
  const event = session.event_id;
  const counted = "EXISTS (SELECT 1 FROM seen_events WHERE event_id = ? AND state = 'counted')";
  // Same bindings, so statement indexes and outcomes stay as for players.
  const totals = team ? `${counted} AND 0` : counted;
  const statements = [
    db.prepare("INSERT OR IGNORE INTO seen_events (event_id, day, state) VALUES (?, ?, 'pending')").bind(event, day),
    // A new row (game × settings × runtime) or a new game must fit the day's limits.
    db.prepare(
      `UPDATE seen_events SET state = 'over-limit' WHERE event_id = ? AND state = 'pending'
       AND NOT EXISTS (SELECT 1 FROM daily_stats WHERE day = ? AND app_id = ${A} AND config_id = ? AND runtime_version = ?)
       AND ((SELECT COUNT(*) FROM daily_stats WHERE day = ?) >= ?
         OR (NOT EXISTS (SELECT 1 FROM daily_app_sources WHERE day = ? AND app_id = ${A})
             AND (SELECT COUNT(*) FROM daily_app_sources WHERE day = ?) >= ?))`,
    ).bind(event, day, ...a, id, runtime, day, limits.dailyRows, day, ...a, day, limits.dailyTitles),
    ...(title ? [
      db.prepare(
        `INSERT OR IGNORE INTO store_titles (store, store_app_id, day) SELECT ?, ?, ?
         WHERE EXISTS (SELECT 1 FROM seen_events WHERE event_id = ? AND state = 'pending')
           AND (SELECT COUNT(*) FROM store_titles WHERE day = ?) < ?`,
      ).bind(title.store, title.store_app_id, day, event, day, limits.dailyStoreTitles),
      // Refused by the cap: forget the event so a resend can count another day.
      db.prepare(
        `DELETE FROM seen_events WHERE event_id = ? AND state = 'pending'
         AND NOT EXISTS (SELECT 1 FROM store_titles WHERE store = ? AND store_app_id = ?)`,
      ).bind(event, title.store, title.store_app_id),
    ] : []),
    // The sender's daily allowance for this game; changes() is 0 once spent.
    db.prepare(
      `INSERT INTO source_caps (day, source, app_id, sessions)
       SELECT ?, ?, ${A}, 1 WHERE EXISTS (SELECT 1 FROM seen_events WHERE event_id = ? AND state = 'pending')
       ON CONFLICT (day, source, app_id) DO UPDATE SET sessions = sessions + 1 WHERE sessions < ?`,
    ).bind(day, source, ...a, event, limits.sourceSessions),
    db.prepare(
      `UPDATE seen_events SET state = CASE WHEN changes() = 1 THEN 'counted' ELSE 'capped' END
       WHERE event_id = ? AND state = 'pending'`,
    ).bind(event),
    db.prepare(`INSERT OR IGNORE INTO configs (config_id, route, settings) SELECT ?, ?, ? WHERE ${totals}`)
      .bind(id, session.requested_route, text, event),
    db.prepare(
      `INSERT INTO daily_stats (day, app_id, config_id, runtime_version, sessions, worked, ${outcome}, played_seconds, ${fps})
       SELECT ?, ${A}, ?, ?, 1, ?, 1, ?, 1 WHERE ${totals}
       ON CONFLICT (day, app_id, config_id, runtime_version) DO UPDATE SET
         sessions = sessions + 1, worked = worked + excluded.worked,
         ${outcome} = ${outcome} + 1, played_seconds = played_seconds + excluded.played_seconds,
         ${fps} = ${fps} + 1`,
    ).bind(day, ...a, id, runtime, worked(session) ? 1 : 0, session.duration_seconds, event),
  ];
  if (session.windows_exception) {
    // A counted session whose code would exceed the day's key limit is kept without it.
    statements.push(db.prepare(
      `INSERT INTO daily_exceptions (day, app_id, exception, count)
       SELECT ?, ${A}, ?, 1 WHERE ${totals}
         AND (EXISTS (SELECT 1 FROM daily_exceptions WHERE day = ? AND app_id = ${A} AND exception = ?)
              OR (SELECT COUNT(*) FROM daily_exceptions WHERE day = ?) < ?)
       ON CONFLICT (day, app_id, exception) DO UPDATE SET count = count + 1`,
    ).bind(day, ...a, session.windows_exception, event, day, ...a, session.windows_exception, day, limits.dailyExceptionKeys));
  }
  statements.push(
    // The first counted session from this source for this game today.
    db.prepare(
      `INSERT INTO daily_app_sources (day, app_id, sources)
       SELECT ?, ${A}, 1 WHERE ${totals}
         AND (SELECT sessions FROM source_caps WHERE day = ? AND source = ? AND app_id = ${A}) = 1
       ON CONFLICT (day, app_id) DO UPDATE SET sources = sources + 1`,
    ).bind(day, ...a, event, day, source, ...a),
    db.prepare(`INSERT OR IGNORE INTO source_configs (day, source, app_id, config_id) SELECT ?, ?, ${A}, ? WHERE ${totals}`)
      .bind(day, source, ...a, id, event),
    db.prepare(
      `INSERT INTO daily_sources (day, app_id, config_id, sources) SELECT ?, ${A}, ?, 1 WHERE changes() = 1
       ON CONFLICT (day, app_id, config_id) DO UPDATE SET sources = sources + 1`,
    ).bind(day, ...a, id),
  );
  for(const [kind,value] of sessionSlices(session)) {
    const fps = sliceFps(session, kind);
    const first=firstFrameColumn(session.first_frame_ms);
    // Cap novel dimensions as well as the original settings rows. Missing
    // slices fold into their parent; they never stop a valid summary counting.
    const room=`(? OR EXISTS (SELECT 1 FROM daily_slices WHERE day=? AND app_id=${A} AND kind=? AND value=?))`;
    statements.push(
      db.prepare(`INSERT OR IGNORE INTO slice_sources (day,app_id,kind,value,source) SELECT ?,${A},?,?,? WHERE ${totals} AND ${room}`).bind(day,...a,kind,value,source,event,limits.newSlices?1:0,day,...a,kind,value),
      db.prepare(`INSERT INTO daily_slices (day,app_id,kind,value,sessions,sources,worked,interrupted,played_seconds,${fps},${first},converted,fallback,shader_wait_us)
        SELECT ?,${A},?,?,1,changes(),?,?,?,1,1,?,?,? WHERE ${totals} AND ${room}
        ON CONFLICT(day,app_id,kind,value) DO UPDATE SET sessions=sessions+1,sources=sources+excluded.sources,worked=worked+excluded.worked,
        interrupted=interrupted+excluded.interrupted,played_seconds=played_seconds+excluded.played_seconds,${fps}=${fps}+1,${first}=${first}+1,
        converted=converted+excluded.converted,fallback=fallback+excluded.fallback,shader_wait_us=shader_wait_us+excluded.shader_wait_us`)
        .bind(day,...a,kind,value,worked(session)?1:0,session.outcome==="interrupted"?1:0,session.duration_seconds,session.converted??0,session.fallback??0,session.health?.shader_wait_us??0,event,limits.newSlices?1:0,day,...a,kind,value),
    );
  }
  for (const [reason, stages] of fallbackReasons(session)) {
    statements.push(db.prepare(
      `INSERT INTO daily_fallbacks (day, app_id, reason, stages) SELECT ?, ${A}, ?, ? WHERE ${totals}
       ON CONFLICT (day, app_id, reason) DO UPDATE SET stages = stages + excluded.stages`,
    ).bind(day, ...a, reason, stages, event));
  }
  const row = summaryRow(session, team ? "team" : "player"), columns = Object.keys(row);
  statements.push(
    db.prepare(`INSERT INTO session_summaries (day,app_id,config_id,${columns.join(",")})
      SELECT ?,${A},?,${columns.map(() => "?").join(",")} WHERE ${counted}
        AND (SELECT COUNT(*) FROM session_summaries WHERE day = ?) < ${DAILY_SESSION_ROWS}`)
      .bind(day, ...a, id, ...Object.values(row), event, day),
    // Must follow the insert above: changes() and last_insert_rowid() are its.
    db.prepare(`INSERT OR IGNORE INTO rating_sessions (event_id,day,app_id,session_row)
      SELECT ?,?,${A},CASE WHEN changes() = 1 THEN last_insert_rowid() END WHERE ${counted}`).bind(event,day,...a,event),
    db.prepare("UPDATE seen_events SET state = 'accepted' WHERE event_id = ? AND state = 'counted'").bind(event),
  );
  if (title) statements.push(db.prepare(`SELECT ${STORE_APP_ID} AS app_id`).bind(title.store, title.store_app_id));
  return statements;
}

/** A store session's app_id after its group ran, or null if it has no row. */
export function storeAppId(session: Session, results: D1Result[], offset: number): number | null {
  if (!session.store_title) return session.app_id;
  const row = results[offset + statementCount(session) - 1].results[0] as { app_id: number | null } | undefined;
  return row?.app_id ?? null;
}

/** Reads one session's outcome from its group's results. */
export function sessionOutcome(session: Session, results: D1Result[], offset: number): Outcome {
  const pre = session.store_title ? 2 : 0;
  const at = (index: number) => results[offset + index].meta.changes === 1;
  const changed = (step: number) => at(step + pre);
  const shift = session.windows_exception ? 1 : 0;
  const state = !at(STEP.seen) ? "duplicate"
    : at(STEP.overLimit) ? "over-limit"
    : pre && at(UNRESOLVED) ? "unresolved"
    : changed(STEP.cap) ? "accepted" : "capped";
  return {
    state,
    exception_recorded: state === "accepted" && shift === 1 && changed(STEP.exception),
    new_title_source: state === "accepted" && changed(STEP.appSource + shift),
    new_config_source: state === "accepted" && changed(STEP.configSource + shift),
    new_slice_sources: Object.fromEntries(sessionSlices(session).map(([kind,value],index)=>[`${kind}|${value}`,state==="accepted"&&changed(9+shift+index*2)])),
  };
}
