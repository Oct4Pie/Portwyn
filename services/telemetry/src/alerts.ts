import type { Env } from "./index";
import { dayNumber } from "./aggregate";
import { oldDocuments } from "./documents";
import { storeTitles, titleLabel } from "./stores";

/** D1 stops at 10 GB, which cannot be raised; uploads then fail. */
export const DATABASE_WARNING_BYTES=7e9;

/** Idempotent finished-day comparisons. No sender tags or session IDs. */
export async function detectAlerts(env:Env,now:number,fetcher:typeof fetch=fetch,databaseWarning=DATABASE_WARNING_BYTES) {
  const day=dayNumber(now)-1;
  const [today,baseline,errors,versions,rejects,reports,incidents]=await Promise.all([
    env.DB.prepare("SELECT app_id,SUM(sessions)-SUM(interrupted) AS n,SUM(worked) AS worked FROM daily_stats WHERE day=? GROUP BY app_id").bind(day).all<{app_id:number;n:number;worked:number}>(),
    env.DB.prepare("SELECT app_id,SUM(sessions)-SUM(interrupted) AS n,SUM(worked) AS worked FROM daily_stats WHERE day>=? AND day<? GROUP BY app_id").bind(day-14,day).all<{app_id:number;n:number;worked:number}>(),
    env.DB.prepare("SELECT app_id,exception,SUM(count) AS n FROM daily_exceptions WHERE day=? GROUP BY app_id,exception HAVING NOT EXISTS (SELECT 1 FROM daily_exceptions p WHERE p.app_id=daily_exceptions.app_id AND p.exception=daily_exceptions.exception AND p.day>=? AND p.day<?)").bind(day,day-14,day).all<{app_id:number;exception:string;n:number}>(),
    env.DB.prepare("SELECT value AS version,SUM(sessions)-SUM(interrupted) AS n,SUM(worked) AS worked,MIN(day) AS first_day FROM daily_slices WHERE kind='version' AND day>=? AND day<=? GROUP BY value ORDER BY first_day DESC,version DESC LIMIT 2").bind(day-90,day).all<{version:string;n:number;worked:number}>(),
    env.DB.prepare("SELECT reason,SUM(CASE WHEN day=? THEN count ELSE 0 END) AS today,SUM(CASE WHEN day<? THEN count ELSE 0 END) AS previous FROM daily_rejects WHERE day>=? AND day<=? GROUP BY reason").bind(day,day,day-14,day).all<{reason:string;today:number;previous:number}>(),
    env.RAW.list({prefix:"reports/",limit:1000}),
    // A problem kind new for a game (or for Portwyn itself, app 0) that reached five in a day.
    env.DB.prepare("SELECT app_id,class,detail,SUM(count) AS n FROM daily_incidents WHERE day=? GROUP BY app_id,class,detail HAVING SUM(count)>=5 AND NOT EXISTS (SELECT 1 FROM daily_incidents p WHERE p.app_id=daily_incidents.app_id AND p.class=daily_incidents.class AND p.detail=daily_incidents.detail AND p.day>=? AND p.day<?)").bind(day,day-14,day).all<{app_id:number;class:string;detail:string;n:number}>(),
  ]);
  const found:{kind:string;key:string;detail:unknown}[]=[];
  // Non-Steam titles carry a readable title instead of a Steam ID.
  const names=await storeTitles(env.DB,[...today.results,...errors.results,...incidents.results].map((r)=>r.app_id));
  const game=(app:number)=>app<0?{steam_app_id:null,title:titleLabel(app,names)}:{steam_app_id:app||null};
  for(const r of today.results) {
    const previous=baseline.results.find((p)=>p.app_id===r.app_id);
    if(previous && r.n>=10 && previous.n>=10 && previous.worked/previous.n-r.worked/r.n>=.2-1e-9)
      found.push({kind:"worked-drop",key:String(r.app_id),detail:{...game(r.app_id),sessions:r.n,worked:r.worked/r.n,previous_worked:previous.worked/previous.n}});
  }
  for(const r of errors.results) {
    const sessions=today.results.find((t)=>t.app_id===r.app_id)?.n??0;
    if(sessions && r.n/sessions>=.05)found.push({kind:"new-windows-error",key:`${r.app_id}:${r.exception}`,detail:{...game(r.app_id),code:r.exception,share:r.n/sessions,sessions}});
  }
  const [current,previous]=versions.results;
  if(current && previous && current.n>=10 && previous.n>=10 && current.worked/current.n<previous.worked/previous.n)
    found.push({kind:"version-regression",key:current.version,detail:{version:current.version,worked:current.worked/current.n,previous_version:previous.version,previous_worked:previous.worked/previous.n}});
  for(const r of rejects.results)if(r.today>=10 && r.today>=Math.max(10,3*r.previous/14))found.push({kind:"reject-spike",key:r.reason,detail:{reason:r.reason,count:r.today,previous_daily:r.previous/14}});
  for(const r of incidents.results)found.push({kind:"new-incident",key:`${r.app_id}:${r.class}:${r.detail}`,detail:{...game(r.app_id),class:r.class,detail:r.detail,count:r.n}});
  const newReports=reports.objects.filter((r)=>dayNumber(r.uploaded.getTime())===day);
  if(newReports.length)found.push({kind:"new-reports",key:"reports",detail:{count:newReports.length,reader:"/admin"}});
  const {meta}=await env.DB.prepare("SELECT 1").run();
  if(meta.size_after>=databaseWarning)found.push({kind:"database-size",key:"database",detail:{gigabytes:Math.round(meta.size_after/1e8)/10,limit_gigabytes:10}});
  for(const name of await oldDocuments(env,now))found.push({kind:"document-old",key:name,detail:{document:name}});
  for(const alert of found)await store(env,day,alert.kind,alert.key,alert.detail);
  await deliver(env,fetcher);
}

/** Adds an alert during the day: on the dashboard, in the log, and to the webhook if one is set. */
export async function raiseAlert(env:Env,now:number,kind:string,key:string,detail:unknown,fetcher:typeof fetch=fetch) {
  if(!(await store(env,dayNumber(now),kind,key,detail)))return;
  console.warn(JSON.stringify({alert:kind,detail}));
  await deliver(env,fetcher);
}

/** True if this alert is new. */
async function store(env:Env,day:number,kind:string,key:string,detail:unknown) {
  const result=await env.DB.prepare("INSERT OR IGNORE INTO alerts (id,day,kind,detail,delivered) VALUES (?,?,?,?,0)").bind(`${day}:${kind}:${key}`,day,kind,JSON.stringify(detail)).run();
  return result.meta.changes>0;
}

async function deliver(env:Env,fetcher:typeof fetch) {
  if(!env.ALERT_WEBHOOK_URL)return;
  const url=new URL(env.ALERT_WEBHOOK_URL);
  if(url.protocol!=="https:" || url.username || url.password)throw new Error("invalid alert webhook");
  const pending=await env.DB.prepare("SELECT id,kind,detail FROM alerts WHERE delivered=0 ORDER BY day,id LIMIT 50").all<{id:string;kind:string;detail:string}>();
  for(const alert of pending.results) {
    const message=`Portwyn: ${alert.kind}\n${alert.detail}`.slice(0,1900);
    const response=await fetcher(url,{method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify({text:message,content:message}),redirect:"manual",signal:AbortSignal.timeout(10000)});
    if(response.ok)await env.DB.prepare("UPDATE alerts SET delivered=1 WHERE id=?").bind(alert.id).run();
  }
}
