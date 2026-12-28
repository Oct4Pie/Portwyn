import { env } from "cloudflare:test";
import { beforeEach, expect, it } from "vitest";
import { handle, retain } from "../src/index";
import { MAX_SHADER_UPLOAD } from "../src/shaders";
import { bookShader, DAILY_SHADERS, NETWORK_SHADERS, SENDER_SHADERS } from "../src/quota";
import { senderAddress, senderTags } from "../src/abuse";
let ip=0;
const now=Date.now();
function request(path:string,init:RequestInit={}){
  return handle(new Request(`https://shader.test${path}`,{...init,headers:{"cf-connecting-ip":`192.0.2.${++ip}`,...init.headers}}),env,now);
}
beforeEach(async()=>{
 await env.DB.prepare('DELETE FROM daily_shader_uploads').run();
 await env.DB.prepare('DELETE FROM upload_shares').run();
 const list=await env.RAW.list(); if(list.objects.length)await env.RAW.delete(list.objects.map((o)=>o.key));
});
it("streams immutable objects including ranges and keeps quarantine private",async()=>{
 const hash="a".repeat(64);
 await env.RAW.put(`shader-packages/packages/${hash}`,"0123456789abcdef");
 let r=await request(`/v1/shaders/packages/${hash}`);expect(r.status).toBe(200);expect(await r.text()).toBe("0123456789abcdef");
 expect(r.headers.get("cache-control")).toContain("immutable");
 r=await request(`/v1/shaders/packages/${hash}`,{headers:{range:"bytes=2-5"}});expect(r.status).toBe(206);expect(await r.text()).toBe("2345");expect(r.headers.get("content-range")).toBe("bytes 2-5/16");
 expect((await request(`/v1/shaders/packages/${hash}`,{headers:{range:"bytes=0-1,4-5"}})).status).toBe(416);
 expect((await request("/v1/shaders/packages/bad")).status).toBe(404);
 expect((await request("/v1/shaders/index")).status).toBe(404);
 await env.RAW.put("shader-packages/index.json","signed-index");
 expect(await (await request("/v1/shaders/index")).text()).toBe("signed-index");
 const upload=await request("/v1/shaders/uploads",{method:"POST",headers:{"content-type":"application/octet-stream","content-length":"16"},body:"0123456789abcdef"});
 expect(upload.status).toBe(201);const {id}=await upload.json() as {id:string};
 expect((await request(`/v1/shaders/uploads/${id}`)).status).toBe(404);
 expect((await request("/v1/admin/shaders/uploads")).status).toBe(404);
 expect((await request("/v1/admin/shaders/uploads",{headers:{authorization:`Bearer ${env.ADMIN_TOKEN}`}})).status).toBe(200);
 await retain(env,now+31*86400000);
 expect((await env.RAW.list({prefix:"shader-uploads/"})).objects).toHaveLength(0);
 expect(await env.RAW.get(`shader-packages/packages/${hash}`)).not.toBeNull();
});
it("rejects oversized, wrong-type and paused recording uploads",async()=>{
 expect((await request("/v1/shaders/uploads",{method:"POST",headers:{"content-type":"application/octet-stream","content-length":String(MAX_SHADER_UPLOAD+1)},body:"x"})).status).toBe(413);
 expect((await request("/v1/shaders/uploads",{method:"POST",body:"x"})).status).toBe(415);
 const response=await handle(new Request("https://shader.test/v1/shaders/uploads",{method:"POST",headers:{"cf-connecting-ip":"192.0.2.255"}}),{...env,UPLOADS_ENABLED:"false"},now);
 expect(response.status).toBe(503);
 expect((await env.RAW.list({prefix:"shader-uploads/"})).objects).toHaveLength(0);
});
it('caps daily bytes and object count before any R2 stream is stored',async()=>{
 const day=Math.floor(now/86400000);
 await env.DB.prepare('INSERT INTO daily_shader_uploads VALUES (?,1,?)').bind(day,DAILY_SHADERS.bytes-15).run();
 const upload=()=>request('/v1/shaders/uploads',{method:'POST',headers:{'content-type':'application/octet-stream','content-length':'16'},body:'0123456789abcdef'});
 expect((await upload()).status).toBe(429);
 expect((await env.RAW.list({prefix:'shader-uploads/'})).objects).toHaveLength(0);
 await env.DB.prepare('UPDATE daily_shader_uploads SET uploads=?,bytes=0').bind(DAILY_SHADERS.uploads).run();
 expect((await upload()).status).toBe(429);
 await env.DB.prepare('UPDATE daily_shader_uploads SET uploads=0,bytes=0').run();
 expect((await upload()).status).toBe(201);
 expect(await env.DB.prepare('SELECT bytes FROM daily_shader_uploads').first('bytes')).toBe(16);
 await retain(env,now+31*86400000);
 expect(await env.DB.prepare('SELECT COUNT(*) FROM daily_shader_uploads').first('COUNT(*)')).toBe(0);
});
it("gives capacity back when an upload fails",async()=>{
 const send=(length:string)=>request("/v1/shaders/uploads",{method:"POST",headers:{"content-type":"application/octet-stream","content-length":length},body:"0123456789abcdef"});
 expect((await send("20")).status).toBe(400);
 for(const table of ["daily_shader_uploads","upload_shares"])
  expect(await env.DB.prepare(`SELECT uploads,bytes FROM ${table}`).first()).toEqual({uploads:0,bytes:0});
 expect((await env.RAW.list({prefix:"shader-uploads/"})).objects).toHaveLength(0);
});
it("keeps one sender to its share of the day",async()=>{
 const send=(address:string)=>handle(new Request("https://shader.test/v1/shaders/uploads",{method:"POST",headers:{"cf-connecting-ip":address,"content-type":"application/octet-stream","content-length":"16"},body:"0123456789abcdef"}),env,now);
 expect((await send("198.51.100.41")).status).toBe(201);
 await env.DB.prepare("UPDATE upload_shares SET bytes=?").bind(SENDER_SHADERS.bytes-15).run();
 expect((await send("198.51.100.41")).status).toBe(429);
 expect(await env.DB.prepare("SELECT uploads FROM daily_shader_uploads").first("uploads")).toBe(1);
 expect((await send("198.51.100.42")).status).toBe(201);
 expect(JSON.stringify(await env.DB.prepare("SELECT * FROM upload_shares").all())).not.toContain("198.51.100");
 await retain(env,now+86400000);
 expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM upload_shares").first("n")).toBe(0);
});
it("counts an IPv6 /48 as one, and warns once at half of the day",async()=>{
 await env.DB.prepare("DELETE FROM alerts").run();
 const send=(address:string,length="16")=>handle(new Request("https://shader.test/v1/shaders/uploads",{method:"POST",headers:{"cf-connecting-ip":address,"content-type":"application/octet-stream","content-length":length},body:"0123456789abcdef"}),env,now);
 const rows=()=>env.DB.prepare("SELECT uploads FROM upload_shares ORDER BY uploads").all<{uploads:number}>().then((r)=>r.results.map((x)=>x.uploads));
 expect((await send("2001:db8:7:100::1")).status).toBe(201);
 expect((await send("2001:db8:7:200::1")).status).toBe(201);
 expect(await rows()).toEqual([1,1,2]);
 expect((await send("2001:db8:7:201::1","20")).status).toBe(400);
 expect(await rows()).toEqual([1,1,2]);
 await env.DB.prepare("UPDATE upload_shares SET bytes=? WHERE uploads=2").bind(NETWORK_SHADERS.bytes-15).run();
 expect((await send("2001:db8:7:300::1")).status).toBe(429);
 expect(await rows()).toEqual([0,1,1,2]);
 expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM alerts").first("n")).toBe(0);
 await env.DB.prepare("UPDATE daily_shader_uploads SET uploads=?").bind(DAILY_SHADERS.uploads/2-1).run();
 expect((await send("2001:db8:8:1::1")).status).toBe(201);
 expect((await send("2001:db8:9:1::1")).status).toBe(201);
 const alerts=await env.DB.prepare("SELECT kind,detail FROM alerts").all<{kind:string;detail:string}>();
 expect(alerts.results.map((a)=>[a.kind,JSON.parse(a.detail).kind,JSON.parse(a.detail).uploads])).toEqual([["uploads-half-used","shader",DAILY_SHADERS.uploads/2]]);
 const {uploads}=await (await request("/v1/admin/shaders/uploads",{headers:{authorization:`Bearer ${env.ADMIN_TOKEN}`}})).json() as {uploads:{source:string;network:string}[]};
 expect(new Set(uploads.map((u)=>u.source)).size).toBe(4);
 expect(new Set(uploads.map((u)=>u.network)).size).toBe(3);
});
it("leaves room for the neighbours of one home in a /48",async()=>{
 const day=Math.floor(now/86400000);
 const sender=(address:string)=>senderTags(env.SOURCE_TAG_SECRET,senderAddress(address)!,day);
 let sent=0;
 for(let net=0;net<256;net++)while(await bookShader(env.DB,day,await sender(`2001:db8:7:${(0x100+net).toString(16)}::1`),16*1024**2))sent++;
 expect(sent*16*1024**2).toBe(SENDER_SHADERS.bytes);
 expect(SENDER_SHADERS.bytes).toBeLessThan(NETWORK_SHADERS.bytes);
 expect(SENDER_SHADERS.uploads).toBeLessThan(NETWORK_SHADERS.uploads);
 expect(await bookShader(env.DB,day,await sender("2001:db8:7:200::1"),16*1024**2)).toBe(true);
});
it("serves package pieces and the piece index, and tags uploads with an anonymous daily source",async()=>{
 const hash="b".repeat(64);
 await env.RAW.put(`shader-packages/objects/${hash}`,"piece-bytes");
 let r=await request(`/v1/shaders/objects/${hash}`);expect(r.status).toBe(200);expect(await r.text()).toBe("piece-bytes");
 r=await request(`/v1/shaders/objects/${hash}`,{headers:{range:"bytes=6-"}});expect(r.status).toBe(206);expect(await r.text()).toBe("bytes");
 expect((await request(`/v1/shaders/objects/${"c".repeat(64)}`)).status).toBe(404);
 expect((await request("/v1/shaders/index2")).status).toBe(404);
 await env.RAW.put("shader-packages/index2.json","signed-index-2");
 expect(await (await request("/v1/shaders/index2")).text()).toBe("signed-index-2");
 const send=(address:string)=>handle(new Request("https://shader.test/v1/shaders/uploads",{method:"POST",headers:{"cf-connecting-ip":address,"content-type":"application/octet-stream","content-length":"16"},body:"0123456789abcdef"}),env,now);
 expect((await send("198.51.100.1")).status).toBe(201);
 expect((await send("198.51.100.1")).status).toBe(201);
 expect((await send("198.51.100.2")).status).toBe(201);
 const listing=await (await request("/v1/admin/shaders/uploads",{headers:{authorization:`Bearer ${env.ADMIN_TOKEN}`}})).json() as {uploads:{source:string|null}[]};
 const sources=listing.uploads.map((u)=>u.source);
 expect(sources).toHaveLength(3);
 expect(sources.every((s)=>typeof s==="string"&&/^[0-9a-f]{16}$/.test(s))).toBe(true);
 expect(new Set(sources).size).toBe(2);
 expect(JSON.stringify(listing)).not.toContain("198.51.100");
});
it("records the sender's shader runtime identity and refuses malformed tags",async()=>{
 const runtime="7".repeat(64);
 const send=(headers:Record<string,string>)=>request("/v1/shaders/uploads",{method:"POST",headers:{"content-type":"application/octet-stream","content-length":"16",...headers},body:"0123456789abcdef"});
 expect((await send({"x-portwyn-shader-runtime":runtime})).status).toBe(201);
 expect((await send({})).status).toBe(201);
 expect((await send({"x-portwyn-shader-runtime":"not-a-hash"})).status).toBe(400);
 const listing=await (await request("/v1/admin/shaders/uploads",{headers:{authorization:`Bearer ${env.ADMIN_TOKEN}`}})).json() as {uploads:{shader_runtime:string|null}[]};
 expect(listing.uploads.map((u)=>u.shader_runtime).sort()).toEqual([runtime,null].sort());
});
