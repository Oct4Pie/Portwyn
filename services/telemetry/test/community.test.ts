import { env } from "cloudflare:test";
import { beforeEach, expect, it } from "vitest";
import { handle, retain } from "../src/index";
import { compatibilityStatus, refreshAntiCheat } from "../src/community";
import { detectAlerts } from "../src/alerts";
import fixture from "./fixtures/upload-event-full.json";
import { forgetDocuments } from "./documents";
const now = Date.UTC(2026,10,3,12), day = Math.floor(now/86400000);
let counter = 0;
const ip = () => `198.18.${++counter >> 8}.${counter & 255}`;
async function request(path: string, value?: unknown, address = ip(), at = now) {
  return handle(new Request(`https://community.test${path}`, {method:value ? "POST":"GET",headers:{"cf-connecting-ip":address,"content-type":"application/json"},body:value ? JSON.stringify(value):undefined}),env,at);
}
beforeEach(async () => {
  await env.DB.batch(["daily_ratings","ratings","rating_sessions","request_votes","daily_requests","slice_sources","daily_slices","anti_cheat","setup_seen","daily_setup","alerts","daily_stats","daily_app_sources","daily_exceptions","daily_rejects","seen_events","source_caps","source_configs","daily_sources","configs","session_summaries"].map((t)=>env.DB.prepare(`DELETE FROM ${t}`)));
  await forgetDocuments("https://community.test");
});
it("uses the documented status thresholds and anti-cheat priority",()=>{
  expect(compatibilityStatus(1,{},false,false)).toBe("Not enough reports");
  expect(compatibilityStatus(1,{},false,true)).toBe("Blocked by anti-cheat");
  expect(compatibilityStatus(.8,{broken:1,perfect:9},true,false)).toBe("Runs");
  expect(compatibilityStatus(.4,{},true,false)).toBe("Runs with issues");
  expect(compatibilityStatus(.399,{},true,false)).toBe("Fails");
  expect(compatibilityStatus(1,{broken:5,perfect:5},true,false)).toBe("Fails");
});
it("joins ratings only to accepted sessions, replaces once, rejects expired and strict bodies",async()=>{
  const id = crypto.randomUUID().replaceAll("-","");
  const rating = {schema_version:1,event_id:id,rating:"perfect"};
  expect((await request("/v1/ratings",rating)).status).toBe(404);
  expect((await request("/v1/events",{schema_version:1,events:[{...fixture,event_id:id}]})).status).toBe(200);
  expect((await request("/v1/ratings",rating)).status).toBe(200);
  expect((await request("/v1/ratings",{...rating,rating:"broken"})).status).toBe(200);
  expect((await request("/v1/ratings",{...rating,rating:"broken"})).status).toBe(200);
  const rows = await env.DB.prepare("SELECT rating,count FROM daily_ratings ORDER BY rating").all();
  expect(rows.results).toEqual([{rating:"broken",count:1},{rating:"perfect",count:0}]);
  expect(await env.DB.prepare("SELECT rating FROM session_summaries").first("rating")).toBe("broken");
  expect((await request("/v1/ratings",{...rating,extra:1})).status).toBe(400);
  expect((await request("/v1/ratings",rating,ip(),now+8*86400000)).status).toBe(404);
  await retain(env,now+8*86400000);
  expect(await env.DB.prepare("SELECT count(*) AS n FROM ratings").first("n")).toBe(0);
  expect(await env.DB.prepare("SELECT SUM(count) AS n FROM daily_ratings").first("n")).toBe(1);
  // The session row keeps its rating after the event join expires.
  expect(await env.DB.prepare("SELECT rating FROM session_summaries").first("rating")).toBe("broken");
});
it("publishes 1% low bands and hitch rates only past both floors",async()=>{
  const send=async(app:number,timed:boolean,address=ip())=>expect((await request("/v1/events",{schema_version:1,events:[{...fixture,steam_app_id:app,event_id:crypto.randomUUID().replaceAll("-",""),performance:{...fixture.performance,game_frame_times:timed?fixture.performance.game_frame_times:null}}]},address)).status).toBe(200);
  // 570: five sessions, four timed. 730: five timed sessions from two senders.
  await send(570,false);for(let i=0;i<4;i++)await send(570,true);
  const a=ip(),b=ip();for(let i=0;i<5;i++)await send(730,true,i<3?a:b);await send(730,false);
  let data=await (await request("/v1/compat")).json() as any;
  const find=(id:number)=>data.games.find((g:any)=>g.steam_app_id===id);
  expect(find(570)).toMatchObject({sessions:5,one_percent_low_band:null,hitches_per_10_minutes:null});
  expect(find(730)).toMatchObject({sessions:6,one_percent_low_band:null,hitches_per_10_minutes:null});
  await send(570,true);
  await forgetDocuments("https://community.test");
  data=await (await request("/v1/compat")).json();
  expect(find(570).one_percent_low_band).toBe("30-45");
  expect(find(570).hitches_per_10_minutes).toBe(Math.round(6e9*14/1834e6)/10);
});
it("counts one request per sender, game and day and enforces daily global cap",async()=>{
  const address = ip();
  expect(await (await request("/v1/requests",{steam_app_id:570},address)).json()).toEqual({counted:true});
  expect(await (await request("/v1/requests",{steam_app_id:570},address)).json()).toEqual({counted:false});
  expect(await (await request("/v1/requests",{steam_app_id:570},address,now+86400000)).json()).toEqual({counted:true});
  expect(await (await request("/v1/requests",{steam_app_id:570},"2001:db8:9:5500::1")).json()).toEqual({counted:true});
  expect(await (await request("/v1/requests",{steam_app_id:570},"2001:db8:9:55ff::1")).json()).toEqual({counted:false});
  await env.DB.prepare("UPDATE daily_requests SET votes=10000 WHERE day=?").bind(day).run();
  expect(await (await request("/v1/requests",{steam_app_id:730})).json()).toEqual({counted:false});
  expect((await request("/v1/requests",{steam_app_id:480})).status).toBe(400);
  expect((await request("/v1/requests")).status).toBe(200);
});
it("rejects foreign origins and fails closed without rate bindings",async()=>{
  expect((await handle(new Request("https://community.test/v1/requests",{method:"POST",headers:{origin:"https://bad.test"},body:"{}"}),env,now)).status).toBe(403);
  expect((await handle(new Request("https://community.test/v1/compat"),{...env,READ_LIMIT:undefined},now)).status).toBe(503);
});
it("refreshes anti-cheat atomically, keeps old data after malformed downloads",async()=>{
  expect((await request('/v1/admin/community/refresh',{})).status).toBe(404);
  const data = Array.from({length:110},(_,i)=>({storeIds:{steam:String(7000+i)},status:i===0?"Denied":"Supported",name:`Demo\u0000 ${i}`}));
  await env.DB.prepare("INSERT OR REPLACE INTO steam_names VALUES (7001,'Store name',NULL,?)").bind(day).run();
  await refreshAntiCheat(env,now, (async(_url:unknown,init:RequestInit)=>{expect(init.redirect).toBe('manual');return Response.json(data);}) as typeof fetch);
  expect(await env.DB.prepare("SELECT status FROM anti_cheat WHERE app_id=7000").first("status")).toBe("blocked");
  const game = await (await request("/v1/compat/7000")).json();
  expect(game).toMatchObject({status:"Blocked by anti-cheat",name:"Demo 0"});
  expect(await (await request("/v1/compat/7001")).json()).toMatchObject({name:"Store name",status:"Not enough reports"});
  const listed = (await (await request("/v1/compat")).json() as any).anti_cheat;
  expect(listed).toHaveLength(110);
  expect(listed).toContainEqual({app_id:7001,status:"not-blocked"});
  await expect(refreshAntiCheat(env,now,(async()=>Response.json([])) as typeof fetch)).rejects.toThrow();
  expect(await env.DB.prepare("SELECT count(*) AS n FROM anti_cheat").first("n")).toBe(110);
});
it("compares explicit Off runs without treating an unknown mode as Off", async () => {
  for (const mode of ["off", null]) {
    for (let i = 0; i < 5; i++) {
      const presentation = {
        ...fixture.performance.presentation, base_fps: 47.76, displayed_fps: 47.77,
        upscaling_mode: mode, upscaling_method: null,
      };
      const event = {
        ...fixture, event_id: crypto.randomUUID().replaceAll("-", ""),
        performance: { ...fixture.performance, presentation },
      };
      expect((await request("/v1/events", { schema_version: 1, events: [event] })).status).toBe(200);
    }
  }
  const result = await (await request("/v1/compat/570")).json() as any;
  expect(result.presentation).toEqual([{
    tier: "M5 Max", frame_rate_limit: "display", refresh: "up-to60", upscaling_mode: "off", upscaling_method: null,
    frame_generation_method: null, game_integrated: false, base_band: "45-60", displayed_band: "45-60",
    sessions: 5, worked: 1,
  }]);
});
it.each(["display", "fps-60"])("keeps 30 to 60 and 40 to 120 separate with frame generation under %s, including the public floors", async (limit) => {
  async function play(refresh: string, base: number, shown: number) {
    const generated = base === 30 ? 27000 : 36000;
    const presentation = {
      ...fixture.performance.presentation, base_fps: base, displayed_fps: shown,
      frame_generation: true, frame_generation_method: "portwyn",
      generated_share: generated / fixture.performance.frames_shown, generated_frames: generated,
    };
    const event = {
      ...fixture, event_id: crypto.randomUUID().replaceAll("-", ""),
      conditions: { ...fixture.conditions, refresh },
      session_settings: { ...fixture.session_settings, schema_version: 2, frame_rate_limit: limit },
      performance: { ...fixture.performance, presentation },
    };
    expect((await request("/v1/events", { schema_version: 1, events: [event] })).status).toBe(200);
  }
  for (let i = 0; i < 4; i++) {
    await play("up-to60", 30, 59.9);
    await play("up-to120", 40, 119.9);
  }
  const rows = async () => {
    await forgetDocuments("https://community.test");
    return ((await (await request("/v1/compat/570")).json()) as any).presentation;
  };
  expect(await rows()).toEqual([]);
  await play("up-to60", 30, 59.9);
  expect(await rows()).toMatchObject([{ refresh: "up-to60", displayed_band: "45-60", sessions: 5 }]);
  await play("up-to120", 40, 119.9);
  expect(await rows()).toEqual(expect.arrayContaining([
    expect.objectContaining({ refresh: "up-to60", displayed_band: "45-60", sessions: 5 }),
    expect.objectContaining({ refresh: "up-to120", displayed_band: "90-up", sessions: 5 }),
  ]));
});
it("keeps game and display rates separate and applies both floors to each method and cap", async () => {
  const submit = async (method: string, cap: string, count = 1) => {
    const presentation = {
      ...fixture.performance.presentation, base_fps: 30, displayed_fps: 59.9,
      frame_generation: true, frame_generation_method: method, generated_share: 0.5, generated_frames: 27000,
    };
    const event = {
      ...fixture, event_id: crypto.randomUUID().replaceAll("-", ""),
      performance: { ...fixture.performance, presentation },
      session_settings: { ...fixture.session_settings, schema_version: 2, frame_rate_limit: cap },
    };
    const events = Array.from({length: count}, () => ({ ...event, event_id: crypto.randomUUID().replaceAll("-", "") }));
    expect((await request("/v1/events", { schema_version: 1, events })).status).toBe(200);
  };
  await submit("fsr3-estimated", "fps-30", 5);
  for (let i = 0; i < 5; i++) {
    await submit("portwyn", "fps-30");
    if (i < 4) await submit("portwyn", "display");
  }
  const result = await (await request("/v1/compat/570")).json() as any;
  expect(result.presentation).toEqual([{
    tier: "M5 Max", frame_rate_limit: "fps-30", upscaling_mode: "quality", upscaling_method: "metal-fx",
    frame_generation_method: "portwyn", game_integrated: false, base_band: "30-45", displayed_band: "45-60",
    sessions: 5, worked: 1,
  }]);
});
it("accepts coarse hardware, rejects fine identifiers, and folds below-floor chip results into all Macs",async()=>{
  const events=Array.from({length:5},()=>({...fixture,event_id:crypto.randomUUID().replaceAll("-","")}));
  for(let i=0;i<events.length;i++)expect((await request("/v1/events",{schema_version:1,events:[events[i]]},ip())).status).toBe(200);
  let result=await (await request("/v1/compat/570")).json() as any;
  expect(result.sessions).toBe(5);expect(result.chips).toContainEqual(expect.objectContaining({tier:"M5 Max",sessions:5}));
  const catalogue=await (await request("/v1/compat")).json() as any;
  expect(catalogue.buyer_view).toContainEqual(expect.objectContaining({tier:"M5 Max",tested_games:1}));
  expect(result.recent).toContainEqual(expect.objectContaining({days:7,sessions:5}));
  expect(result.newly_working).toBeNull();
  const old={...events[0],event_id:"ab".repeat(16)} as any;
  for(const k of ["mac_class","health","conditions","route_mismatch","setting_changes"])delete old[k];
  expect((await request("/v1/events",{schema_version:1,events:[old]})).status).toBe(200);
  for(const mac_class of [{...fixture.mac_class,memory_gb:63},{...fixture.mac_class,chip:"Apple M5 Max serial"},{...fixture.mac_class,model_identifier:"Mac16,9"}]){
    expect((await request("/v1/events",{schema_version:1,events:[{...old,mac_class}]})).status).toBe(400);
  }
  expect((await request("/v1/events",{schema_version:1,events:[{...old,event_id:"cd".repeat(16),mac_class:{...fixture.mac_class,chip:"M1"}}]})).status).toBe(200);
  await forgetDocuments("https://community.test");
  result=await (await request("/v1/compat/570")).json();expect(result.sessions).toBe(7);expect(result.chips.some((c:any)=>c.tier==="M1")).toBe(false);
});
it("never lets unrelated games' sender tags clear another game's public floor",async()=>{
  const same=ip();
  expect((await request("/v1/events",{schema_version:1,events:Array.from({length:5},()=>({...fixture,event_id:crypto.randomUUID().replaceAll("-","")}))},same)).status).toBe(200);
  for(let i=0;i<4;i++)expect((await request("/v1/events",{schema_version:1,events:[{...fixture,event_id:crypto.randomUUID().replaceAll("-",""),steam_app_id:730}]},ip())).status).toBe(200);
  const data=await (await request("/v1/compat")).json() as any;
  expect(data.games).toEqual([]);
});
it("withholds chip frame rates and first-frame bands when only their parent clears floors",async()=>{
  for(let i=0;i<5;i++){
    const event={...fixture,event_id:crypto.randomUUID().replaceAll('-',''),performance:{...fixture.performance,game_frame_times:i<2?fixture.performance.game_frame_times:null,time_to_first_frame_ms:i<2?8400:null}};
    expect((await request('/v1/events',{schema_version:1,events:[event]},ip())).status).toBe(200);
  }
  const game=await (await request('/v1/compat/570')).json() as any;
  expect(game.sessions).toBe(5);
  expect(game.chips.find((c:any)=>c.tier==='M5 Max').frame_rate_band).toBeNull();
  expect(game.time_to_first_frame_band).toBeNull();
});
it("counts setup steps once, validates their field list and retains only aggregates after 30 days",async()=>{
 const setup={schema_version:1,install_id:"12".repeat(16),step:"setup-started",elapsed_seconds:0,failure_kind:null,steam_signed_in:null};
 expect(await (await request("/v1/setup-events",setup)).json()).toEqual({counted:true});
 expect(await (await request("/v1/setup-events",setup)).json()).toEqual({counted:false});
 expect((await request("/v1/setup-events",{...setup,account:"test"})).status).toBe(400);
 expect((await request("/v1/setup-events",{...setup,steam_signed_in:true})).status).toBe(400);
 expect((await request("/v1/setup-events",{...setup,step:"steam-signed-in",steam_signed_in:false})).status).toBe(200);
 for(const counted of [true,false])
  expect(await (await request("/v1/setup-events",{...setup,step:"steam-signed-in",steam_signed_in:true})).json()).toEqual({counted});
 expect(await env.DB.prepare("SELECT count FROM daily_setup WHERE signed_in='true'").first("count")).toBe(1);
 await retain(env,now+31*86400000);
 expect(await env.DB.prepare("SELECT count(*) AS n FROM setup_seen").first("n")).toBe(0);
 expect(await env.DB.prepare("SELECT SUM(count) AS n FROM daily_setup").first("n")).toBe(3);
});
it("detects daily regressions and new errors once, and only delivers when a webhook is set",async()=>{
 await env.DB.batch([
  env.DB.prepare("INSERT INTO daily_stats(day,app_id,config_id,runtime_version,sessions,worked) VALUES (?,570,'x','r',20,20)").bind(day-2),
  env.DB.prepare("INSERT INTO daily_stats(day,app_id,config_id,runtime_version,sessions,worked) VALUES (?,570,'x','r',10,5)").bind(day-1),
  env.DB.prepare("INSERT INTO daily_exceptions VALUES (?,570,'c0000005',1)").bind(day-1),
  env.DB.prepare("INSERT INTO daily_rejects VALUES (?,'report-invalid',25)").bind(day-1),
 ]);
 let calls=0;const fake=(async(_url:unknown,init:RequestInit)=>{calls++;expect(JSON.parse(init.body as string)).toHaveProperty("text");expect(JSON.parse(init.body as string)).toHaveProperty("content");return new Response("ok");}) as typeof fetch;
 await detectAlerts(env,now,fake);await detectAlerts(env,now,fake);
 expect(calls).toBe(0);expect(await env.DB.prepare("SELECT count(*) AS n FROM alerts").first("n")).toBe(3);
 await detectAlerts({...env,ALERT_WEBHOOK_URL:"https://hooks.slack.com/services/test"},now,fake);expect(calls).toBe(3);
 await detectAlerts({...env,ALERT_WEBHOOK_URL:"https://hooks.slack.com/services/test"},now,fake);expect(calls).toBe(3);
});
it("keeps dashboard data private and token storage local to the browser session",async()=>{
 const page=await request("/admin");expect(page.status).toBe(200);expect(await page.text()).toContain("sessionStorage");expect(page.headers.get("content-security-policy")).toContain("frame-ancestors 'none'");
 expect((await request("/v1/admin/dashboard")).status).toBe(404);
 const response=await handle(new Request("https://community.test/v1/admin/dashboard",{headers:{"cf-connecting-ip":ip(),authorization:`Bearer ${env.ADMIN_TOKEN}`}}),env,now);
 expect(response.status).toBe(200);expect(response.headers.get("cache-control")).toBe("no-store");expect(await response.json()).toHaveProperty("setup");
});
