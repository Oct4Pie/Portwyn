// Community API. No caller address, cookie or user agent is stored.
import { Hono, type Context } from "hono";
import * as z from "zod/mini";
import type { App, Env } from "./index";
import { authorized, readBody } from "./index";
import { homeAddress, senderAddress, sourceTag, TESTER_HEADER, testerToken } from "./abuse";
import { dayNumber, FPS_COLUMNS, FPS_LIMITS } from "./aggregate";
import { titleRows, type Minimum } from "./titles";
import { choices } from "./recommendations";
import { steamAppId, steamPathId, storeTitles, validStoreId } from "./stores";
import { TEAM_RECENT_DAYS, type TeamResult, teamResults } from "./team";
import { type Document, publicDocument } from "./documents";
import { cleanGameName, fallbackName, LOOKUPS, steamCover, steamNames } from "./names";
import reviewed from "./hand-checked.json";

// The public hand checks have no session totals or measured performance.
const handNames = new Map(Object.entries(reviewed).map(([id, name]) => [Number(id), name]));
function displayName(id: number, name: string) {
  return name === fallbackName(id) ? handNames.get(id) ?? name : name;
}

const PRIVATE = { "cache-control": "no-store" };
const BUSY = { ...PRIVATE, "retry-after": "60" };
const PUBLIC = { "cache-control": "public, max-age=3600", "access-control-allow-origin": "*" };
const SITE = "https://portwyn.app";
const ratingSchema = z.strictObject({
  schema_version: z.literal(1), event_id: z.string().check(z.regex(/^[a-fA-F0-9]{32,64}$/)),
  rating: z.enum(["perfect", "playable", "issues", "broken"]),
});
const requestSchema = z.strictObject({ steam_app_id: z.int().check(z.refine(steamAppId)) });
const setupSchema=z.strictObject({schema_version:z.literal(1),install_id:z.string().check(z.regex(/^[0-9a-f]{32}$/)),step:z.enum(["setup-started","runtime-downloaded","linux-started","steam-signed-in","first-game-launched","first-frame-shown"]),elapsed_seconds:z.int().check(z.minimum(0),z.maximum(31*86400)),failure_kind:z.nullable(z.enum(["download","storage","network","vm","steam","launch","renderer","other"])),steam_signed_in:z.nullable(z.boolean())});
type Rating = "perfect" | "playable" | "issues" | "broken";

/** Fails wins over Issues; anti-cheat wins over sample size. No threshold tuning. */
export function compatibilityStatus(worked: number, ratings: Partial<Record<Rating, number>>, enough: boolean, blocked: boolean) {
  if (blocked) return "Blocked by anti-cheat";
  if (!enough) return "Not enough reports";
  const total = Object.values(ratings).reduce((a, b) => a + b, 0);
  const broken = total ? (ratings.broken ?? 0) / total : 0;
  const issues = total ? (ratings.issues ?? 0) / total : 0;
  if (worked < 0.4 || broken >= 0.5) return "Fails";
  if (worked >= 0.8 && broken <= 0.1 && issues < 0.3) return "Runs";
  return "Runs with issues";
}

async function writeGate(c: Context<App>, scope: string) {
  const { env } = c;
  const ip = homeAddress(c.req.header("cf-connecting-ip"));
  if (!env.UPLOAD_LIMIT || !env.GLOBAL_UPLOAD_LIMIT || !env.SOURCE_TAG_SECRET || env.SOURCE_TAG_SECRET.length < 32) return 503;
  if (!ip) return 403;
  if (env.UPLOADS_ENABLED === "false") return 503;
  const paused = await env.DB.prepare("SELECT value FROM controls WHERE name IN ('uploads', ?)").bind(scope).all<{value: string}>();
  if (paused.results.some((r) => r.value === "paused")) return 503;
  if (!(await env.UPLOAD_LIMIT.limit({ key: ip })).success || !(await env.GLOBAL_UPLOAD_LIMIT.limit({ key: "community" })).success) return 429;
  if (!(c.req.header("content-type") ?? "").startsWith("application/json")) return 415;
  return null;
}
async function body(c: Context<App>, max = 2048): Promise<unknown> {
  const bytes = await readBody(c.req.raw, max);
  if (bytes === null) return null;
  try { return JSON.parse(new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(bytes)); } catch { return null; }
}
async function readGate(c: Context<App>, prefix = "") {
  const ip = senderAddress(c.req.header("cf-connecting-ip"));
  if (!ip || !c.env.READ_LIMIT) return 503;
  return (await c.env.READ_LIMIT.limit({ key: prefix + ip })).success ? null : 429;
}
export function floors(env: Env): Minimum {
  return { sessions: Math.max(5, Number(env.PUBLIC_MINIMUM_SESSIONS) || 5), sources: Math.max(3, Number(env.PUBLIC_MINIMUM_SOURCES) || 3) };
}
/** daily_slices kinds the document reads; the rest feed the dashboard and alerts. */
const KINDS = ["all", "outcome", "version", "chip", "chip-memory", "chip-fps", "chip-memory-fps", "memory-pressure-memory", "first-frame",
  "frame-times", "presentation-base", "presentation-shown", "exception", "rating"];
/** Games per daily_slices query. D1 stops a query after 30 seconds or 50 MB of results. */
const STEP = 100;
type Slice = Record<string, string | number>;

/** One lookup per game: scanning every row for each game took half a minute at 1,000 games. */
function byApp<T extends object>(rows: T[]): (app: number) => T[] {
  const map = new Map<number, T[]>();
  for (const row of rows) {
    const { app_id } = row as { app_id: number };
    const list = map.get(app_id);
    if (list) list.push(row);
    else map.set(app_id, [row]);
  }
  return (app) => map.get(app) ?? [];
}
const share = (n: number, d: number) => d > 0 ? Math.round(1000 * n / d) / 1000 : 0;
const sumColumns = ["sessions", "sources", "worked", "interrupted", "played_seconds", "fps_unknown", "fps_under_20", "fps_20_30", "fps_30_45", "fps_45_60", "fps_60_90", "fps_90_up", "first_unknown", "first_under_10", "first_10_30", "first_30_60", "first_60_up", "converted", "fallback", "shader_wait_us"];

/** `lookups` bounds new Steam name requests; the admin view, below the public floors, makes none. */
export async function compatibility(env: Env, db: Context<App>["var"]["db"], now: number, minimum = floors(env), lookups = LOOKUPS, fetcher: typeof fetch = fetch) {
  const today = dayNumber(now);
  const list = await titleRows(db, today, minimum);
  const recs = await choices(db, now, minimum, false);
  const team = await teamResults(env.DB, today, (worked, ratings) => compatibilityStatus(worked, ratings, true, false));
  const listed = new Set(list.map((t) => t.app_id));
  const teamOnly = [...team.keys()].filter((app) => !listed.has(app));
  const names = await storeTitles(env.DB, [...listed, ...teamOnly]);
  // Bounded by the daily ingestion caps and the 90-day window. No individual events returned.
  const lows = FPS_LIMITS.map((limit, i) => `SUM(one_percent_low_fps < ${limit}${i ? ` AND one_percent_low_fps >= ${FPS_LIMITS[i - 1]}` : ""}) AS b${i}`).join(",");
  const [codes, rated, cheats, outcomes, recent, frames] = await Promise.all([
    env.DB.prepare("SELECT app_id, exception, SUM(count) AS n FROM daily_exceptions WHERE day >= ? GROUP BY app_id, exception").bind(today - 90).all<{app_id: number; exception: string; n: number}>(),
    env.DB.prepare("SELECT app_id, rating, SUM(count) AS n FROM daily_ratings WHERE day >= ? GROUP BY app_id, rating").bind(today - 90).all<{app_id: number; rating: Rating; n: number}>(),
    env.DB.prepare("SELECT app_id, status FROM anti_cheat").all<{app_id: number; status: string}>(),
    env.DB.prepare("SELECT app_id, SUM(game_crash) AS crash, SUM(hang) AS hang, SUM(launch_failure) AS launch, SUM(renderer_failure) AS renderer, SUM(sessions)-SUM(interrupted) AS judged FROM daily_stats WHERE day >= ? GROUP BY app_id").bind(today - 90).all<{app_id:number;crash:number;hang:number;launch:number;renderer:number;judged:number}>(),
    env.DB.prepare("SELECT app_id, CASE WHEN day>=? THEN 7 ELSE 30 END AS period, SUM(sessions) AS sessions,SUM(sources) AS sources,SUM(played_seconds) AS seconds FROM daily_slices WHERE kind='all' AND day>=? GROUP BY app_id,period").bind(today-6,today-29).all<{app_id:number;period:number;sessions:number;sources:number;seconds:number}>(),
    env.DB.prepare(`SELECT app_id, COUNT(*) AS n, SUM(hitch_count) AS hitches, SUM(frame_total_us) AS us, ${lows}, SUM(one_percent_low_fps >= ${FPS_LIMITS.at(-1)}) AS b${FPS_LIMITS.length} FROM session_summaries WHERE day >= ? AND frame_samples > 0 AND source = 'player' GROUP BY app_id`).bind(today - 90).all<Record<string, number>>(),
  ]);
  // Per internal app_id; anti-cheat data names Steam titles only. The app
  // warns for every listed game, blocked or not, so the catalogue lists all.
  const codesOf = byApp(codes.results), ratingsOf = byApp(rated.results), outcomesOf = byApp(outcomes.results);
  const recentOf = byApp(recent.results), framesOf = byApp(frames.results);
  const cheatOf = new Map(cheats.results.map((r) => [r.app_id, r.status]));
  const detail = ({ app_id: app, ...t }: (typeof list)[number], rows: Slice[]) => {
    const ratingSlice = rows.find((r) => r.kind === "rating");
    const ratings = ratingSlice ? Object.fromEntries(ratingsOf(app).map((r) => [r.rating, r.n])) : {};
    const anti_cheat = (app > 0 ? cheatOf.get(app) : undefined) ?? "unknown";
    const choice = recs.get(app);
    const measured = (r: Record<string, string | number>, prefix: string) => {
      const fields = sumColumns.filter((c) => c.startsWith(prefix) && !c.endsWith("unknown"));
      const total = fields.reduce((n, k) => n + Number(r[k]), 0);
      let n = 0;
      return fields.find((k) => (n += Number(r[k])) * 2 >= total && total > 0)?.slice(prefix.length).replaceAll("_", "-") ?? null;
    };
    const failure = outcomesOf(app)[0];
    // Both halves must clear the floors independently. The daily row
    // budget can run out between the two inserts. Never use title-wide
    // frame rates for a particular method.
    const displays = new Map(rows.filter(r => r.kind === "presentation-shown").map(r => [r.value, r]));
    const presentation = rows.filter(r => r.kind === "presentation-base").flatMap(r => {
      const display = displays.get(r.value);
      if (!display || r.sessions !== display.sessions || r.sources !== display.sources) return [];
      const [tier, frame_rate_limit, upscaling_mode, upscaling_method, frame_generation_method, game_integrated, refresh]
        = JSON.parse(String(r.value)) as [string, string, string, string | null, string | null, boolean, string?];
      return [{
        tier, frame_rate_limit, upscaling_mode, upscaling_method, frame_generation_method, game_integrated,
        ...(refresh && { refresh }),
        sessions: Number(r.sessions), worked: share(Number(r.worked), Number(r.sessions) - Number(r.interrupted)),
        base_band: measured(r, "fps_"), displayed_band: measured(display, "fps_"),
      }];
    }).sort((a, b) => b.sessions - a.sessions || a.tier.localeCompare(b.tier)).slice(0, 5);
    // Frame-time figures need their own sender floor ("frame-times" slice) and session count.
    const timed = rows.some((r) => r.kind === "frame-times") ? framesOf(app).find((r) => r.n >= minimum.sessions) : undefined;
    const lowBand = timed ? (() => {
      let n = 0;
      const index = FPS_COLUMNS.findIndex((_, i) => (n += Number(timed[`b${i}`] ?? 0)) * 2 >= timed.n);
      return index === -1 ? null : FPS_COLUMNS[index].slice(4).replaceAll("_", "-");
    })() : null;
    // Error codes need their own sender/session floor, like chip and version slices.
    const exceptions = codesOf(app).filter((r) => rows.some((s) => s.kind === "exception" && s.value === r.exception))
      .sort((a, b) => b.n - a.n).slice(0, 10).map((r) => ({ code: r.exception, share: share(r.n, t.sessions) }));
    const windows=[7,30].flatMap((days)=>{
      const matching=recentOf(app).filter((r)=>days===30||r.period===7);
      const sessions=matching.reduce((n,r)=>n+r.sessions,0),sources=matching.reduce((n,r)=>n+r.sources,0);
      return sessions>=minimum.sessions&&sources>=minimum.sources?[{days,sessions,hours_played:Math.round(matching.reduce((n,r)=>n+r.seconds,0)/360)/10}]:[];
    });
    const versions=rows.filter((r)=>r.kind==="version").map((r)=>({version:String(r.value),sessions:Number(r.sessions),worked:share(Number(r.worked),Number(r.sessions)-Number(r.interrupted))})).sort((a,b)=>a.version.localeCompare(b.version,undefined,{numeric:true}));
    const latest=versions.at(-1),previous=versions.at(-2);
    const newly_working=anti_cheat!=="blocked"&&latest&&previous&&latest.worked>=0.8&&previous.worked<0.8?{since_version:latest.version,previous_worked:previous.worked,worked:latest.worked}:null;
    return { ...t, status: compatibilityStatus(t.worked, ratings, true, anti_cheat === "blocked"), ratings,
      anti_cheat, working: choice?.working ?? null, popular: choice?.popular ?? null,
      chips: rows.filter((r) => r.kind === "chip" || r.kind === "chip-memory").map((r) => ({ tier: r.value, sessions: r.sessions,
        worked: share(Number(r.worked), Number(r.sessions) - Number(r.interrupted)), frame_rate_band: rows.find((m)=>m.kind===r.kind+'-fps'&&m.value===r.value)?measured(rows.find((m)=>m.kind===r.kind+'-fps'&&m.value===r.value)!, "fps_"):null })),
      frame_rate_band: timed ? measured(rows.find((r) => r.kind === "frame-times")!, "fps_") : null,
      one_percent_low_band: lowBand,
      hitches_per_10_minutes: timed && timed.us > 0 ? Math.round((6e9 * timed.hitches) / timed.us) / 10 : null,
      time_to_first_frame_band: rows.find((r) => r.kind === "first-frame") ? measured(rows.find((r) => r.kind === "first-frame")!, "first_") : null,
      failures: failure ? Object.fromEntries(([['crash','game_crash',failure.crash],['hang','hang',failure.hang],['failed-launch','launch_failure',failure.launch],['renderer','renderer_failure',failure.renderer]] as const).filter(([,kind])=>rows.some((r)=>r.kind==='outcome'&&r.value===kind)).map(([name,,count])=>[name,share(count,failure.judged)])) : {}, windows_errors: exceptions,
      versions, newly_working, recent:windows, presentation,
      hours_played: rows.find((r) => r.kind === "all") ? Math.round(Number(rows.find((r) => r.kind === "all")!.played_seconds) / 360) / 10 : null,
      team: team.get(app) ?? null,
    };
  };
  const details = new Map<number, ReturnType<typeof detail>>();
  const pressure: Slice[] = [];
  const days = JSON.stringify(Array.from({ length: 91 }, (_, i) => today - 90 + i));
  for (let i = 0; i < list.length; i += STEP) {
    const step = list.slice(i, i + STEP);
    // Days and games as lists, so the primary key finds each game's rows.
    const { results } = await env.DB.prepare(`SELECT app_id, kind, value, ${sumColumns.map((c) => `SUM(${c}) AS ${c}`).join(",")} FROM daily_slices
      WHERE day IN (SELECT value FROM json_each(?)) AND app_id IN (SELECT value FROM json_each(?)) AND kind IN (SELECT value FROM json_each(?))
      GROUP BY app_id, kind, value HAVING SUM(sessions) >= ? AND SUM(sources) >= ?`)
      .bind(days, JSON.stringify(step.map((t) => t.app_id)), JSON.stringify(KINDS), minimum.sessions, minimum.sources).all<Slice>();
    const slicesOf = byApp(results);
    for (const t of step) details.set(t.app_id, detail(t, slicesOf(t.app_id)));
    pressure.push(...results.filter((r) => r.kind === "memory-pressure-memory"));
  }
  // Games only the project's test Macs have played.
  const tested = (app: number) => {
    const anti_cheat = (app > 0 ? cheatOf.get(app) : undefined) ?? "unknown";
    return { status: anti_cheat === "blocked" ? "Blocked by anti-cheat" : "Tested by Portwyn", anti_cheat, team: team.get(app)! as TeamResult };
  };
  const steam = [...list.map((t) => t.app_id), ...teamOnly].filter((app) => app > 0);
  const titles = await steamNames(env.DB, steam, today, lookups, fetcher);
  const named = (app: number) => ({ steam_app_id: app, name: displayName(app, titles.get(app)!.name), image: titles.get(app)!.image });
  const hand_checked = [...handNames].filter(([id]) => !steam.includes(id))
    .map(([steam_app_id, name]) => ({ steam_app_id, name, status: "Checked by hand" }));
  const team_games = teamOnly.filter((app) => app > 0).map((app) => ({ ...named(app), ...tested(app) }));
  const team_store_games = teamOnly.flatMap((app) => {
    const name = names.get(app);
    return name ? [{ store: name.store, store_app_id: name.store_app_id, ...tested(app) }] : [];
  });
  const games = list.filter((t) => t.app_id > 0).map((t) => ({ ...named(t.app_id), ...details.get(t.app_id)! }));
  const store_games = list.flatMap((t) => {
    const name = names.get(t.app_id);
    return name ? [{ store: name.store, store_app_id: name.store_app_id, ...details.get(t.app_id)! }] : [];
  });
  const tiers=[...new Set([...games,...store_games].flatMap((g)=>g.chips.map((c)=>String(c.tier))))].sort();
  const buyer_view=tiers.map((tier)=>{
    const tested=[...games,...store_games].flatMap((g)=>g.chips.filter((c)=>c.tier===tier));
    const bands=tested.flatMap((c)=>c.frame_rate_band?[c.frame_rate_band]:[]).sort();
    return {tier,tested_games:tested.length,runs_share:share(tested.filter((c)=>c.worked>=0.8).length,tested.length),frame_rate_bands:Object.fromEntries([...new Set(bands)].map((band)=>[band,bands.filter((b)=>b===band).length]))};
  });
  // A memory warning needs its own floor, then joins only public games.
  const memory_pressure=pressure.filter((r)=>Number(r.app_id)>0).sort((a,b)=>Number(a.app_id)-Number(b.app_id)).map((r)=>({steam_app_id:r.app_id,tier:r.value,sessions:r.sessions}));
  const memory_guidance=games.filter((g)=>memory_pressure.some((p)=>p.steam_app_id===g.steam_app_id&&String(p.tier).endsWith('/8'))&&g.chips.some((c)=>Number(String(c.tier).split('/')[1])>=16&&c.worked>=0.8)).map((g)=>({steam_app_id:g.steam_app_id,recommended_memory_gb:16,reason:"Memory pressure on 8 GB; better results on 16 GB or more."}));
  return { generated: new Date(now).toISOString(), window_days: 90, minimum_sessions: minimum.sessions, minimum_sources: minimum.sources, team_recent_days: TEAM_RECENT_DAYS, hand_checked,
    games: [...games, ...team_games], store_games: [...store_games, ...team_store_games], buyer_view,memory_pressure,memory_guidance,anti_cheat:cheats.results,anti_cheat_source:{name:"AreWeAntiCheatYet",url:"https://github.com/AreWeAntiCheatYet/AreWeAntiCheatYet",license:"MIT",license_url:"https://github.com/AreWeAntiCheatYet/AreWeAntiCheatYet/blob/master/LICENSE"} };
}

async function steamGame(c: Context<App>, document: Document<"compat-v8">, id: number) {
  const game = document.games.find((g) => g.steam_app_id === id);
  if (game) return game;
  const cheat = await c.env.DB.prepare("SELECT status FROM anti_cheat WHERE app_id=?").bind(id).first<string>("status");
  const { name, image } = (await steamNames(c.env.DB, [id], dayNumber(c.var.now), 0)).get(id)!;
  const status = cheat === "blocked" ? "Blocked by anti-cheat" : handNames.has(id) ? "Checked by hand" : "Not enough reports";
  return { steam_app_id: id, name: displayName(id, name), image, status, anti_cheat: cheat ?? "unknown" };
}

export function communityRoutes() {
  return new Hono<App>()
    .post("/v1/admin/community/refresh",async(c)=>{
      if(!authorized(c.req.header("authorization"),c.env))return c.json({error:"not found"},404,PRIVATE);
      const rejected=await readGate(c);if(rejected)return c.json({error:"unavailable"},rejected,PRIVATE);
      try {await refreshAntiCheat(c.env,c.var.now);}
      catch(error){return c.json({error:error instanceof Error?error.message:"anti-cheat refresh failed"},503,PRIVATE);}
      return c.json({refreshed:true},200,PRIVATE);
    })
    .post("/v1/setup-events",async(c)=>{
      const rejected=await writeGate(c,"setup-events");if(rejected)return c.json({error:"unavailable"},rejected,PRIVATE);
      const parsed=setupSchema.safeParse(await body(c));if(!parsed.success)return c.json({error:"invalid setup event"},400,PRIVATE);
      const s=parsed.data,day=dayNumber(c.var.now);
      if((s.step==="steam-signed-in")!==(s.steam_signed_in!==null))return c.json({error:"unexpected sign-in field"},400,PRIVATE);
      // A sign-in after a refused one is a step of its own.
      const seen=s.steam_signed_in?`${s.step}:yes`:s.step;
      const elapsed=s.elapsed_seconds<10?"under-10s":s.elapsed_seconds<60?"10-60s":s.elapsed_seconds<300?"1-5m":s.elapsed_seconds<1800?"5-30m":"30m-up";
      const result=await c.env.DB.batch([
        c.env.DB.prepare("INSERT OR IGNORE INTO setup_seen SELECT ?,?,? WHERE (SELECT COUNT(*) FROM setup_seen WHERE day=?) < 10000").bind(s.install_id,seen,day,day),
        c.env.DB.prepare("INSERT INTO daily_setup SELECT ?,?,?,?,?,1 WHERE changes()=1 ON CONFLICT(day,step,failure,elapsed,signed_in) DO UPDATE SET count=count+1").bind(day,s.step,s.failure_kind??"none",elapsed,s.steam_signed_in===null?"unknown":String(s.steam_signed_in)),
      ]);
      return c.json({counted:result[0].meta.changes===1},200,PRIVATE);
    })
    .post("/v1/ratings", async (c) => {
      const rejected = await writeGate(c, "ratings");
      if (rejected) return c.json({ error: "unavailable" }, rejected, PRIVATE);
      const parsed = ratingSchema.safeParse(await body(c));
      if (!parsed.success) return c.json({ error: "invalid rating" }, 400, PRIVATE);
      const e = parsed.data.event_id.toLowerCase();
      const day = dayNumber(c.var.now);
      const session = await c.env.DB.prepare(`SELECT r.day, r.app_id, s.source FROM rating_sessions r
        LEFT JOIN session_summaries s ON s.id = r.session_row WHERE r.event_id = ? AND r.day >= ?`).bind(e, day - 7)
        .first<{day: number; app_id: number; source: string | null}>();
      if (!session) return c.json({ error: "session not found or expired" }, 404, PRIVATE);
      // A team session's rating stays on its row, out of player rating totals.
      const team = session.source ? session.source === "team" : await testerToken(c.req.header(TESTER_HEADER), c.env.TESTER_TOKEN_HASHES);
      if (team) {
        await c.env.DB.prepare("UPDATE session_summaries SET rating=? WHERE id=(SELECT session_row FROM rating_sessions WHERE event_id=?)").bind(parsed.data.rating,e).run();
        return c.json({ saved: true }, 200, PRIVATE);
      }
      const tag = await sourceTag(c.env.SOURCE_TAG_SECRET!, homeAddress(c.req.header("cf-connecting-ip"))!, day);
      const d = session.day, app = session.app_id;
      await c.env.DB.batch([
        c.env.DB.prepare("INSERT OR IGNORE INTO slice_sources VALUES (?, ?, 'rating', 'all', ?)").bind(day, app, tag),
        c.env.DB.prepare("INSERT INTO daily_slices (day,app_id,kind,value,sources) VALUES (?,?,'rating','all',changes()) ON CONFLICT(day,app_id,kind,value) DO UPDATE SET sources=sources+excluded.sources").bind(day, app),
        c.env.DB.prepare("UPDATE daily_slices SET sessions=sessions+1 WHERE day=? AND app_id=? AND kind='rating' AND value='all' AND NOT EXISTS (SELECT 1 FROM ratings WHERE event_id=?)").bind(day, app, e),
        c.env.DB.prepare("UPDATE daily_ratings SET count=count-1 WHERE day=? AND app_id=? AND rating=(SELECT rating FROM ratings WHERE event_id=?)").bind(d, app, e),
        c.env.DB.prepare("INSERT INTO ratings VALUES (?,?,?,?) ON CONFLICT(event_id) DO UPDATE SET rating=excluded.rating").bind(e,d,app,parsed.data.rating),
        c.env.DB.prepare("INSERT INTO daily_ratings VALUES (?,?,?,1) ON CONFLICT(day,app_id,rating) DO UPDATE SET count=count+1").bind(d,app,parsed.data.rating),
        c.env.DB.prepare("UPDATE session_summaries SET rating=? WHERE id=(SELECT session_row FROM rating_sessions WHERE event_id=?)").bind(parsed.data.rating,e),
      ]);
      return c.json({ saved: true }, 200, PRIVATE);
    })
    .options("/v1/requests", (c) => c.body(null, 204, { "access-control-allow-origin": SITE, "access-control-allow-methods": "GET, POST", "access-control-allow-headers": "content-type" }))
    .post("/v1/requests", async (c) => {
      const origin = c.req.header("origin");
      if (origin && origin !== SITE) return c.json({ error: "forbidden" }, 403, PRIVATE);
      const rejected = await writeGate(c, "requests");
      if (rejected) return c.json({ error: "unavailable" }, rejected, PRIVATE);
      const parsed = requestSchema.safeParse(await body(c));
      if (!parsed.success) return c.json({ error: "invalid request" }, 400, PRIVATE);
      const day = dayNumber(c.var.now), id = parsed.data.steam_app_id;
      const tag = await sourceTag(c.env.SOURCE_TAG_SECRET!, homeAddress(c.req.header("cf-connecting-ip"))!, day);
      const result = await c.env.DB.batch([
        c.env.DB.prepare("INSERT OR IGNORE INTO request_votes SELECT ?,?,? WHERE (SELECT COALESCE(SUM(votes),0) FROM daily_requests WHERE day=?) < 10000").bind(day,id,tag,day),
        c.env.DB.prepare("INSERT INTO daily_requests SELECT ?,?,1 WHERE changes()=1 ON CONFLICT(day,app_id) DO UPDATE SET votes=votes+1").bind(day,id),
      ]);
      return c.json({ counted: result[0].meta.changes === 1 }, 200, { ...PRIVATE, "access-control-allow-origin": SITE });
    })
    .get("/v1/requests", async (c) => {
      const rejected = await readGate(c);
      if (rejected) return c.json({ error: "unavailable" }, rejected, PRIVATE);
      const rows = await c.env.DB.prepare("SELECT app_id AS steam_app_id, SUM(votes) AS votes FROM daily_requests WHERE day >= ? GROUP BY app_id ORDER BY votes DESC, app_id LIMIT 100").bind(dayNumber(c.var.now)-90).all();
      return c.json({ games: rows.results }, 200, PUBLIC);
    })
    .get("/v1/covers/:id", async (c) => {
      // Scrolling the grid must not use up a reader's API requests.
      const rejected = await readGate(c, "cover:");
      if (rejected) return c.body(null, rejected, PRIVATE);
      const id = steamPathId(c.req.param("id"));
      if (!id) return c.body(null, 404, PRIVATE);
      const key = new Request(new URL(`/cache/cover-v1/${id}`, c.req.url));
      const cached = await caches.default.match(key);
      if (cached) return cached;
      const cover = await steamCover(c.env.DB, id);
      if (!cover) return c.body(null, 404, PRIVATE);
      const response = new Response(cover.bytes, { headers: {
        ...PUBLIC, "content-type": cover.type, "x-content-type-options": "nosniff",
      } });
      await caches.default.put(key, response.clone());
      return response;
    })
    .get("/v1/compat/:id?", async (c) => {
      const rejected = await readGate(c);
      if (rejected) return c.json({ error: "unavailable" }, rejected, PRIVATE);
      const id = c.req.param("id");
      if (id && !steamPathId(id)) return c.json({ error: "not found" }, 404, PRIVATE);
      const document = await publicDocument(c, "compat-v8");
      if (!document) return c.json({ error: "unavailable" }, 503, BUSY);
      if (!id) return c.json(document, 200, PUBLIC);
      return c.json(await steamGame(c, document, Number(id)), 200, PUBLIC);
    })
    .get("/v1/compat/:store/:id", async (c) => {
      const rejected = await readGate(c);
      if (rejected) return c.json({ error: "unavailable" }, rejected, PRIVATE);
      const store = c.req.param("store"), id = c.req.param("id");
      if (!validStoreId(store, id)) return c.json({ error: "not found" }, 404, PRIVATE);
      const document = await publicDocument(c, "compat-v8");
      if (!document) return c.json({ error: "unavailable" }, 503, BUSY);
      if (store === "steam") {
        const { steam_app_id: _, ...game } = await steamGame(c, document, Number(id));
        return c.json({ store, store_app_id: id, ...game }, 200, PUBLIC);
      }
      const game = document.store_games.find((g) => g.store === store && g.store_app_id === id);
      return c.json(game ?? { store, store_app_id: id, status: "Not enough reports", anti_cheat: "unknown" }, 200, PUBLIC);
    })
    .get("/v1/admin/compat", async (c) => {
      if (!authorized(c.req.header("authorization"), c.env)) return c.json({ error: "not found" },404,PRIVATE);
      const rejected = await readGate(c);
      if (rejected) return c.json({ error: "unavailable" },rejected,PRIVATE);
      return c.json(await compatibility(c.env,c.var.db,c.var.now,{sessions:1,sources:1},0),200,PRIVATE);
    });
}

/** MIT data, only ID, name and status reused. Replace the last good copy atomically. */
export async function refreshAntiCheat(env: Env, now: number, fetcher: typeof fetch = fetch) {
  // Workers implements manual/follow, but rejects the browser's error mode.
  // An HTTP redirect is rejected by the same !ok gate as every fetch error.
  const response = await fetcher("https://raw.githubusercontent.com/AreWeAntiCheatYet/AreWeAntiCheatYet/master/games.json", { redirect: "manual",headers:{"user-agent":"Portwyn compatibility service","accept":"application/json"}, signal: AbortSignal.timeout(30000) });
  if (!response.ok || Number(response.headers.get("content-length")) > 4*1024*1024) throw new Error("anti-cheat fetch failed");
  const bytes = await readBody(new Request("https://data.invalid", {method:"POST",body:response.body,duplex:"half"} as RequestInit),4*1024*1024);
  if (!bytes) throw new Error("anti-cheat data too large");
  const parsed = JSON.parse(new TextDecoder().decode(bytes)) as {storeIds?:{steam?:string};status?:string;name?:unknown}[];
  if (!Array.isArray(parsed) || parsed.length < 100 || parsed.length > 10000) throw new Error("invalid anti-cheat data");
  const rows = parsed.filter((r) => steamPathId(r.storeIds?.steam ?? "") !== null && ["Denied","Broken","Supported","Running","Planned"].includes(r.status ?? ""));
  if (rows.length < 50) throw new Error("invalid anti-cheat catalogue");
  const statements = [env.DB.prepare("DELETE FROM anti_cheat")];
  // D1 allows at most 100 bound parameters per statement. Small multi-row
  // inserts also keep a full catalogue refresh within the Worker's CPU budget.
  for(let offset=0;offset<rows.length;offset+=30) {
    const chunk=rows.slice(offset,offset+30);
    statements.push(env.DB.prepare("INSERT OR REPLACE INTO anti_cheat VALUES "+chunk.map(()=>"(?,?,?)").join(",")).bind(...chunk.flatMap((r)=>[Number(r.storeIds!.steam),["Denied","Broken"].includes(r.status!)?"blocked":"not-blocked",dayNumber(now)])));
    // These names arrive in the existing public download. Never send
    // a visitor's requested ID to the store. Day zero keeps the normal
    // Steam metadata refresh due when the game enters public results.
    const names = chunk.flatMap(r => {
      const name = cleanGameName(r.name);
      return name ? [[Number(r.storeIds!.steam), name]] : [];
    });
    if (names.length) {
      statements.push(env.DB.prepare(
        "INSERT INTO steam_names (app_id,name,image,checked_day) VALUES " +
        names.map(() => "(?,?,NULL,0)").join(",") +
        " ON CONFLICT(app_id) DO UPDATE SET name=excluded.name, checked_day=0 WHERE steam_names.name IS NULL OR steam_names.checked_day=0",
      ).bind(...names.flat()));
    }
  }
  await env.DB.batch(statements);
}
