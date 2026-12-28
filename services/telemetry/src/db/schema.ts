// The D1 schema. Change it here, then `npm run db:generate` writes the next
// migration into migrations/; `npm run deploy` applies pending migrations
// before it deploys.
//
// Anonymous totals and per-session measurements (session_summaries). No row
// holds an address, user agent, account or installation identifier, and the
// only event ID is a short-lived one used to drop retries and join ratings. Source tags are keyed, daily-rotating HMACs of
// the sender address (src/abuse.ts), kept only until the daily cron has
// written that day's report.
// Field names are the column names, so rows read the same through Drizzle and
// through the raw SQL in src/aggregate.ts.
import { index, integer, primaryKey, real, sqliteTable, text, uniqueIndex } from "drizzle-orm/sqlite-core";

/**
 * Tables stored WITHOUT ROWID. Drizzle cannot declare it, so the baseline
 * migration (0013 for the slice tables) adds it by hand, and a migration that
 * rebuilds one of these tables must too (test/schema.test.ts checks).
 */
export const WITHOUT_ROWID = [
  "seen_events", "configs", "daily_stats", "daily_exceptions", "source_caps", "source_configs",
  "daily_app_sources", "daily_sources", "daily_rejects", "controls", "slice_sources", "daily_slices",
] as const;

/** Upload outcome per event ID, for retries (kept 14 days) and rebuild provenance. */
export const seenEvents = sqliteTable("seen_events", {
  event_id: text().primaryKey(),
  day: integer().notNull(),
  // 'accepted', 'capped' (sender's daily limit for that game) or 'over-limit'
  // (daily size limits). 'pending' and 'counted' exist only inside one upload.
  state: text({ enum: ["accepted", "capped", "over-limit", "pending", "counted"] })
    .notNull().default("accepted"),
}, (t) => [index("seen_events_day").on(t.day)]);

/** One row per distinct settings combination a player can choose. */
export const configs = sqliteTable("configs", {
  config_id: text().primaryKey(),
  route: text(),
  settings: text().notNull(),
});

const count = () => integer().notNull().default(0);

/** Daily totals per game, settings combination and runtime: kept two years. */
export const dailyStats = sqliteTable("daily_stats", {
  day: integer().notNull(),
  app_id: integer().notNull(),
  config_id: text().notNull(),
  runtime_version: text().notNull(),
  sessions: count(),
  worked: count(),
  clean_exit: count(),
  game_crash: count(),
  launch_failure: count(),
  hang: count(),
  renderer_failure: count(),
  other_failure: count(),
  interrupted: count(),
  played_seconds: count(),
  fps_unknown: count(),
  fps_under_20: count(),
  fps_20_30: count(),
  fps_30_45: count(),
  fps_45_60: count(),
  fps_60_90: count(),
  fps_90_up: count(),
}, (t) => [
  primaryKey({ columns: [t.day, t.app_id, t.config_id, t.runtime_version] }),
  index("daily_stats_app").on(t.app_id, t.day),
]);

/** Windows exception codes per game, for developers only: kept two years. */
export const dailyExceptions = sqliteTable("daily_exceptions", {
  day: integer().notNull(),
  app_id: integer().notNull(),
  exception: text().notNull(),
  count: count(),
}, (t) => [primaryKey({ columns: [t.day, t.app_id, t.exception] })]);

/** Sessions counted per source tag, game and day: the atomic per-sender cap. */
export const sourceCaps = sqliteTable("source_caps", {
  day: integer().notNull(),
  source: text().notNull(),
  app_id: integer().notNull(),
  sessions: integer().notNull(),
}, (t) => [primaryKey({ columns: [t.day, t.source, t.app_id] })]);

/** Which source tags contributed to a settings combination on a day. */
export const sourceConfigs = sqliteTable("source_configs", {
  day: integer().notNull(),
  source: text().notNull(),
  app_id: integer().notNull(),
  config_id: text().notNull(),
}, (t) => [primaryKey({ columns: [t.day, t.source, t.app_id, t.config_id] })]);

/**
 * Distinct daily sources per game and per game × settings: no tags, kept
 * with the totals. Summed over days they count sender-days, not people.
 */
export const dailyAppSources = sqliteTable("daily_app_sources", {
  day: integer().notNull(),
  app_id: integer().notNull(),
  sources: count(),
}, (t) => [
  primaryKey({ columns: [t.day, t.app_id] }),
  index("daily_app_sources_app").on(t.app_id, t.day),
]);

export const dailySources = sqliteTable("daily_sources", {
  day: integer().notNull(),
  app_id: integer().notNull(),
  config_id: text().notNull(),
  sources: count(),
}, (t) => [
  primaryKey({ columns: [t.day, t.app_id, t.config_id] }),
  index("daily_sources_app").on(t.app_id, t.config_id, t.day),
]);

/** Rejected uploads and sessions per day and reason. No request details. */
export const dailyRejects = sqliteTable("daily_rejects", {
  day: integer().notNull(),
  reason: text().notNull(),
  count: count(),
}, (t) => [primaryKey({ columns: [t.day, t.reason] })]);

/** The cron's daily anomaly summary (JSON), kept with the totals. */
export const dailyReports = sqliteTable("daily_reports", {
  day: integer().primaryKey(),
  report: text().notNull(),
});

/**
 * Emergency switch that needs no deploy:
 *   wrangler d1 execute portwyn-telemetry --remote \
 *     --command "INSERT OR REPLACE INTO controls VALUES ('uploads', 'paused')"
 * `build:<document>` rows hold the time until which that document is being built (src/documents.ts).
 */
export const controls = sqliteTable("controls", {
  name: text().primaryKey(),
  value: text().notNull(),
});

/** Short-lived join for a player's separate rating. Never exposed publicly. */
export const ratingSessions = sqliteTable("rating_sessions", {
  event_id: text().primaryKey(), day: integer().notNull(), app_id: integer().notNull(),
  /** session_summaries.id, so a rating reaches that row. */
  session_row: integer(),
});
export const ratings = sqliteTable("ratings", {
  event_id: text().primaryKey(), day: integer().notNull(), app_id: integer().notNull(),
  rating: text().notNull(),
});
/** Aggregate ratings outlive the event join; updates subtract the previous choice. */
export const dailyRatings = sqliteTable("daily_ratings", {
  day: integer().notNull(), app_id: integer().notNull(), rating: text().notNull(), count: count(),
}, (t) => [primaryKey({ columns: [t.day, t.app_id, t.rating] })]);
export const requestVotes = sqliteTable("request_votes", {
  day: integer().notNull(), app_id: integer().notNull(), source: text().notNull(),
}, (t) => [primaryKey({ columns: [t.day, t.app_id, t.source] })]);
export const dailyRequests = sqliteTable("daily_requests", {
  day: integer().notNull(), app_id: integer().notNull(), votes: count(),
}, (t) => [primaryKey({ columns: [t.day, t.app_id] })]);
export const antiCheat = sqliteTable("anti_cheat", {
  app_id: integer().primaryKey(), status: text().notNull(), checked_day: integer().notNull(),
});
export const alerts = sqliteTable("alerts", {
  id: text().primaryKey(), day: integer().notNull(), kind: text().notNull(), detail: text().notNull(),
  delivered: count(),
});
/** Fixed, coarse dimensions only. Tags are swept after the finished day. */
export const sliceSources = sqliteTable("slice_sources", {
  day: integer().notNull(), app_id: integer().notNull(), kind: text().notNull(), value: text().notNull(), source: text().notNull(),
}, (t) => [primaryKey({ columns: [t.day, t.app_id, t.kind, t.value, t.source] })]);
export const dailySlices = sqliteTable("daily_slices", {
  day: integer().notNull(), app_id: integer().notNull(), kind: text().notNull(), value: text().notNull(),
  sessions: count(), sources: count(), worked: count(), interrupted: count(), played_seconds: count(),
  fps_unknown: count(), fps_under_20: count(), fps_20_30: count(), fps_30_45: count(), fps_45_60: count(), fps_60_90: count(), fps_90_up: count(),
  first_unknown: count(), first_under_10: count(), first_10_30: count(), first_30_60: count(), first_60_up: count(),
  converted: count(), fallback: count(), shader_wait_us: count(),
}, (t) => [primaryKey({ columns: [t.day, t.app_id, t.kind, t.value] })]);
/** Shader stages that fell back from the converter to MSL, by reason category. */
export const dailyFallbacks = sqliteTable("daily_fallbacks", {
  day: integer().notNull(), app_id: integer().notNull(), reason: text().notNull(), stages: count(),
}, (t) => [primaryKey({ columns: [t.day, t.app_id, t.reason] })]);
/** Monthly random onboarding IDs, unrelated to session IDs; deleted after 30 days. */
export const setupSeen = sqliteTable("setup_seen", {
  install_id:text().notNull(),step:text().notNull(),day:integer().notNull(),
},(t)=>[primaryKey({columns:[t.install_id,t.step]})]);
export const dailySetup = sqliteTable("daily_setup", {
  day:integer().notNull(),step:text().notNull(),failure:text().notNull(),elapsed:text().notNull(),signed_in:text().notNull(),count:count(),
},(t)=>[primaryKey({columns:[t.day,t.step,t.failure,t.elapsed,t.signed_in]})]);

/** Quarantine capacity reserved before streaming; no address or recording ID. */
export const dailyShaderUploads=sqliteTable("daily_shader_uploads",{
  day:integer().primaryKey(),uploads:count(),bytes:count(),
});

/** Uploads booked today per sender tag, and in the row without a tag for all senders (src/quota.ts). */
export const uploadShares = sqliteTable("upload_shares", {
  day: integer().notNull(),
  kind: text().notNull(),
  source: text().notNull(),
  uploads: count(),
  bytes: count(),
}, (t) => [primaryKey({ columns: [t.day, t.kind, t.source] })]);

/**
 * Problem events the app sends when a crash, hang, failure or graphics
 * incompatibility is detected. Fixed codes only: no text, paths or logs.
 * `incident_seen` drops resent IDs (14 days); `incident_sources` caps one
 * sender's day and is swept with the day.
 */
export const incidentSeen=sqliteTable("incident_seen",{
  incident_id:text().primaryKey(),day:integer().notNull(),
},(t)=>[index("incident_seen_day").on(t.day)]);
export const incidentSources=sqliteTable("incident_sources",{
  day:integer().notNull(),source:text().notNull(),count:count(),
},(t)=>[primaryKey({columns:[t.day,t.source]})]);
export const dailyIncidents=sqliteTable("daily_incidents",{
  day:integer().notNull(),app_id:integer().notNull(),class:text().notNull(),detail:text().notNull(),
  route:text().notNull(),app_version:text().notNull(),exception:text().notNull(),count:count(),
},(t)=>[primaryKey({columns:[t.day,t.app_id,t.class,t.detail,t.route,t.app_version,t.exception]})]);

/**
 * Non-Steam titles (Epic, GOG, Amazon). Totals store one under app_id = -id;
 * Steam titles keep their Steam app ID and have no row. `day` is when the
 * title was first counted, for the daily cap on new titles.
 */
export const storeTitles=sqliteTable("store_titles",{
  id:integer().primaryKey({autoIncrement:true}),store:text().notNull(),store_app_id:text().notNull(),day:integer().notNull(),
},(t)=>[uniqueIndex("store_titles_key").on(t.store,t.store_app_id),index("store_titles_day").on(t.day)]);

/**
 * One row per accepted session, kept a year for performance work. No event
 * ID or sender tag: a rating finds its row through rating_sessions while
 * that join lives (7 days). Null means not measured. CPU is percent of one
 * core averaged over sampled_seconds; *_ms_per_frame and mj_per_frame divide
 * that rate by the mean game frame rate (frame_samples / frame_total_us).
 * `source` is 'team' for the project's own test Macs (a valid tester token);
 * those rows feed only the "Tested by Portwyn" results, never player totals.
 */
export const sessionSummaries = sqliteTable("session_summaries", {
  id: integer().primaryKey({ autoIncrement: true }),
  day: integer().notNull(),
  app_id: integer().notNull(),
  config_id: text().notNull(),
  runtime_version: text().notNull(),
  app_version: text(),
  chip: text(), memory_gb: integer(), macos_major: integer(),
  model_identifier: text(), performance_cores: integer(), efficiency_cores: integer(), gpu_cores: integer(),
  outcome: text().notNull(),
  worked: integer().notNull(),
  played_seconds: integer().notNull(),
  windows_exception: text(),
  requested_route: text(), actual_route: text(), actual_api: text(), host_driver: text(), frame_source: text(),
  frame_samples: integer(), frame_total_us: integer(),
  frame_p50_us: integer(), frame_p95_us: integer(), frame_p99_us: integer(), frame_max_us: integer(),
  one_percent_low_fps: real(), point_one_percent_low_fps: real(), hitch_count: integer(),
  frames_presented: integer(), frames_shown: integer(), present_errors: integer(), first_frame_ms: integer(),
  sampled_seconds: integer(),
  home_cpu_percent: integer(), vmm_cpu_percent: integer(), renderer_cpu_percent: integer(),
  game_renderer_cpu_percent: integer(), game_cpu_percent: integer(), guest_cpu_percent: integer(), guest_cpus: integer(),
  home_cpu_ms_per_frame: real(), vmm_cpu_ms_per_frame: real(), renderer_cpu_ms_per_frame: real(),
  game_cpu_ms_per_frame: real(), guest_cpu_ms_per_frame: real(),
  gpu_busy_percent: integer(), gpu_busy_max_percent: integer(),
  portwyn_power_mw: integer(), renderer_power_mw: integer(), mj_per_frame: real(),
  host_memory_mb: integer(), game_memory_mb: integer(), guest_memory_mb: integer(), guest_memory_total_mb: integer(),
  power_source: text(), low_power_mode: integer(), thermal_pressure: integer(),
  resolution: text(), refresh: text(), window: text(),
  frame_rate_limit: text(), background_throttle: integer(), hardware_tso: integer(),
  vm_start_ms: integer(), memory_pressure_events: integer(), out_of_memory_events: integer(),
  shader_wait_us: integer(), shader_waits_over_50_ms: integer(), shader_waits_over_100_ms: integer(),
  converted: integer(), fallback: integer(),
  rating: text(),
  source: text().notNull().default("player"),
  upscaling_mode: text(), upscaling_method: text(), frame_generation: integer(), frame_generation_method: text(),
  game_integrated: integer(), thermal_state: text(), base_fps: real(), displayed_fps: real(),
  generated_frames: integer(), generated_share: real(), fallback_count: integer(),
}, (t) => [index("session_summaries_day").on(t.day), index("session_summaries_app").on(t.app_id, t.day),
  index("session_summaries_source").on(t.source, t.day)]);

/**
 * Store names and capsule images of public Steam games, from Steam's
 * appdetails (src/names.ts). `name` is null when Steam has no entry.
 */
export const steamNames = sqliteTable("steam_names", {
  app_id: integer().primaryKey(), name: text(), image: text(), checked_day: integer().notNull(),
});
