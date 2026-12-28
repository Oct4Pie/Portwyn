/* Compatibility table and game pages from public aggregates. This script sets no cookies and sends no identity. */
const root=document.querySelector('[data-compat]');
if(root){
 const preview=root.dataset.preview==='true';
 // '.' is a local preview that serves the API on the page's own origin.
 const api=root.dataset.api==='.'?'':root.dataset.api;
 const STATUSES=['Runs','Runs with issues','Tested by Portwyn','Checked by hand','Fails','Blocked by anti-cheat'];
 const BANDS=['under-20','20-30','30-45','45-60','60-90','90-up'];
 const node=(tag,value,parent,cls)=>{const n=document.createElement(tag);if(value!=null)n.textContent=String(value);if(cls)n.className=cls;if(parent)parent.append(n);return n;};
 const json=selector=>{try{return JSON.parse(root.querySelector(selector)?.textContent??'null');}catch{return null;}};
 // Labels and field lists from docs/site/compat-fields.json, which the site builder also uses; it fills them in here.
 const fields=/*compat-fields*/null;
 const labels=fields.labels,ratings=fields.keyed.ratings.labels;
 const named=(map,k)=>Object.hasOwn(map,k)?map[k]:k;
 // 0xC0000005 (access violation) from c0000005, as the site builder writes it.
 const windowsError=code=>{const text=String(code).toLowerCase(),name=Object.hasOwn(fields.windows_errors,text)?' ('+fields.windows_errors[text]+')':'';return (/^[0-9a-f]{8}$/.test(text)?'0x'+text.toUpperCase():String(code))+name;};
 const label=(k,names=labels)=>{if(Object.hasOwn(names,k))return names[k];const text=String(k).replaceAll('_',' ');return text.charAt(0).toUpperCase()+text.slice(1);};
 const number=v=>typeof v==='number'?String(Math.round(v*10)/10):v;
 const tier=v=>String(v).replace('/128','/128+').replace('/',' · ')+(String(v).includes('/')?' GB':'');
 const band=v=>typeof v==='string'?v.replace('under-','Under ').replace('-up','+').replaceAll('-','–'):null;
 const image=(g,local)=>local||(api!=null&&g.image&&/^[1-9][0-9]{0,9}$/.test(String(g.steam_app_id))?api+'/v1/covers/'+g.steam_app_id:'');
 function settings(value){
  if(!value)return value;
  const controls=value.settings??value,out={};
  if(controls.route)out.Graphics=named(fields.routes,controls.route);
  if(controls.faster_shader_preparation!=null)out['Faster shader preparation']=controls.faster_shader_preparation?'On':'Off';
  if(Array.isArray(controls.cold_draws)&&controls.cold_draws.length)out['Cold-scene effects']=named(fields.cold_draws,controls.cold_draws[0]);
  for(const key of fields.settings)if(key in value)out[key]=value[key];
  return out;
 }
 // The project's own test Macs, as the site builder renders them.
 function team(value){
  if(!value)return value;
  const out={};
  for(const key of fields.team)if(value[key]!=null)out[key]=value[key];
  if(value.macs?.length)out.macs=value.macs.map(tier).join(', ');
  if(value.routes?.length)out.routes=value.routes.map(r=>named(fields.routes,r)).join(', ');
  if(value.apis?.length)out.apis=value.apis.map(a=>named(fields.apis,a)).join(', ');
  return out;
 }
 const live=g=>typeof g.sessions==='number'?g.status+' · '+g.sessions+' sessions · '+Math.round(g.worked*100)+'% worked':[g.status,g.team?.status,g.team?.last_tested].filter(Boolean).join(' · ');
 const empty=v=>v==null||(typeof v==='object'&&Object.keys(v).length===0);
 // An empty cell shows a dash.
 function metric(value,parent,key='',inner=false){
  if(empty(value)){if(inner)node('span','–',parent);else node('p','Not enough reports',parent);return;}
  if(key==='presentation'&&Array.isArray(value)){
   const name=k=>named(fields.presentation,k);
   value=value.map(r=>({
    tier:r.tier,frame_rate_limit:name(r.frame_rate_limit)+(r.refresh?' · '+name(r.refresh):''),
    upscaling_mode:name(r.upscaling_mode)+(r.upscaling_method?' · '+name(r.upscaling_method):''),
    frame_generation_method:name(r.frame_generation_method??'off'),
    base_band:band(r.base_band),displayed_band:band(r.displayed_band),sessions:r.sessions,worked:r.worked,
   }));
  }
  if(Array.isArray(value)){
   if(value.every(v=>v&&typeof v==='object')){
    const columns=[...new Set(value.flatMap(Object.keys))],table=node('table',null,parent),head=node('tr',null,node('thead',null,table)),body=node('tbody',null,table);
    for(const f of columns)node('th',label(f),head).scope='col';
    for(const item of value){const row=node('tr',null,body);for(const f of columns)metric(item[f],node('td',null,row),f,true);}
    return;
   }
   const list=node('ul',null,parent);for(const item of value)metric(item,node('li',null,list),'',true);return;
  }
  if(typeof value==='object'){
   // Ratings and failures name their rows by key, in a fixed order.
   const keyed=Object.hasOwn(fields.keyed,key)?fields.keyed[key]:null,names=keyed?keyed.labels:labels,order=Object.keys(names);
   const rank=k=>order.includes(k)?order.indexOf(k):order.length,entries=Object.entries(value);
   if(keyed)entries.sort((a,b)=>rank(a[0])-rank(b[0]));
   const body=node('tbody',null,node('table',null,parent));
   for(const [k,item] of entries){const row=node('tr',null,body);node('th',label(k,names),row).scope='row';metric(item,node('td',null,row),keyed?keyed.value:k,true);}
   return;
  }
  if(fields.percent.includes(key)&&typeof value==='number')value=Math.round(value*100)+'%';
  if(key==='tier')value=tier(value);
  if(key==='rating'&&typeof value==='string')value=named(ratings,value);
  if(key==='code')value=windowsError(value);
  if(['frame_rate_band','one_percent_low_band','time_to_first_frame_band'].includes(key)&&typeof value==='string')value=band(value)+(key==='time_to_first_frame_band'?' seconds':' fps');
  if(key==='hitches_per_10_minutes'&&typeof value==='number')value=number(value)+' per 10 min';
  node('span',number(value),parent);
 }
 const get=path=>fetch(api+path,{credentials:'omit',redirect:'error'}).then(r=>r.ok?r.json():Promise.reject());

 if(root.dataset.game){
  // A game page; the shared one reads its game from ?id=.
  const fixed=root.dataset.game!=='0',query=new URLSearchParams(location.search).get('id')??'';
  const id=fixed?root.dataset.game:/^[1-9][0-9]{0,9}$/.test(query)&&Number(query)<=4294967295?query:null;
  const title=name=>{const heading=document.querySelector('h1');if(heading)heading.textContent=name;document.title=document.title.replace(/^Game\b/,name);};
  const say=(heading,text)=>{title(heading);root.querySelector('[data-live]').textContent=text;};
  // A game built into the site has its own page.
  let built={};try{built=JSON.parse(document.querySelector('script[data-built]')?.textContent??'{}')??{};}catch{}
  const moved=!fixed&&!!id&&id in built;
  if(moved)location.replace((root.dataset.base??'')+'/compatibility/'+id+'/');
  function display(g){
   const enough=typeof g.sessions==='number',data=enough||!!g.team;
   if(!fixed){
    // The service names a game it has never looked up "Steam game <id>"; the store link then says which game it is.
    title(typeof g.name==='string'&&g.name.trim()?g.name:'Steam game '+id);
    if(!data){
     const status=g.status??'Not enough reports',line=root.querySelector('[data-live]');line.textContent=status;
     // What the status means, as Compatibility defines it, and where to read more.
     const meaning={'Not enough reports':'No player results reach the minimums and no test Mac has played it yet.','Blocked by anti-cheat':'AreWeAntiCheatYet lists its anti-cheat as denied or broken.'}[status];
     const more=node('p');if(meaning)more.append(meaning+' ');
     const read=node('a','What a result means',more);read.href=(root.dataset.base??'')+'/compatibility/#what-a-result-means';more.append(' · ');
     const store=node('a','Steam store page',more);store.href='https://store.steampowered.com/app/'+id+'/';
     // A blocked game isn't worth testing.
     if(status!=='Blocked by anti-cheat'){more.append(' · ');const ask=node('a','Request it for testing',more);ask.href=(root.dataset.base??'')+'/compatibility/#request';}
     line.after(more);
    }
    const src=image(g);
    if(src&&!root.querySelector('img')){const img=node('img');img.className='compat-capsule';img.alt='';img.width=184;img.height=69;img.referrerPolicy='no-referrer';img.crossOrigin='anonymous';img.onerror=()=>img.remove();img.src=src;root.prepend(img);}
   }
   const line=root.querySelector('[data-live]');
   // A hand check stays the summary until the service has results.
   if(data)line.textContent=live(g);else if(fixed&&(root.dataset.hand!=='true'||g.status==='Blocked by anti-cheat'))line.textContent=g.status??'Not enough reports';
   const cheat=root.querySelector('[data-anticheat]');if(cheat)cheat.hidden=g.anti_cheat!=='not-blocked';
   const refresh=root.querySelector('[data-refresh]');if(refresh)refresh.hidden=!data;
   // Results replace a hand check.
   const note=root.querySelector('[data-hand-note]');if(note)note.hidden=data;
   for(const block of root.querySelectorAll('[data-block]')){
    const key=block.dataset.block,section=block.querySelector('[data-metric]');
    const value=key==='team'?team(g.team):enough?(['working','popular'].includes(key)?settings(g[key]):g[key]):null;
    block.hidden=empty(value);section.replaceChildren();if(!block.hidden)metric(value,section,key);
   }
  }
  if(!fixed&&!id)say('Link not recognised','This link doesn’t name a Steam game.');
  else if(id&&api!=null&&!moved)get('/v1/compat/'+id).then(display).catch(()=>{if(!fixed)say('Steam game '+id,'Results for this game couldn’t be loaded. Try again later.');});
 }else{
  const base=root.dataset.base??'';
  const hand=json('[data-hand]')??[],built=json('[data-built]')??{};
  const body=root.querySelector('tbody'),count=root.querySelector('[data-count]'),none=root.querySelector('[data-empty]');
  const query=root.querySelector('[name=search]'),status=root.querySelector('[name=status]'),chip=root.querySelector('[name=chip]');
  let sort=null,descending=false;
  const link=(id,name,parent)=>{const a=node('a',name,parent);a.href=base+(id in built?'/compatibility/'+id+'/':'/compatibility/game/?id='+id);return a;};
  function macs(g){
   const tiers=(typeof g.sessions==='number'?(g.chips??[]).map(c=>String(c.tier)):(g.team?.macs??[]).map(String));
   return [...new Set(tiers)].filter(t=>t.includes('/')||!tiers.some(o=>o.startsWith(t+'/')));
  }
  function values(g,hand){
   if(hand)return {status:'Checked by hand',result:'Checked by hand',note:hand.how,fps:null,low:null,hitches:null,macs:[],sessions:null,sessionsText:'–',last:hand.date,lastNote:'',version:'',recency:hand.date};
   const t=g.team??{};
   if(typeof g.sessions==='number'){
    const days=(g.recent??[]).map(r=>r.days),recent=days.length?Math.min(...days):90,version=g.versions?.at(-1)?.version??'';
    return {status:g.status,result:g.status,note:'',fps:g.frame_rate_band,low:g.one_percent_low_band,hitches:g.hitches_per_10_minutes,macs:macs(g),sessions:g.sessions,sessionsText:String(g.sessions),last:'Last '+recent+' days',lastNote:version?'Portwyn '+version:'',version,recency:({7:'3',30:'2'})[recent]??'1'};
   }
   return {status:g.status,result:g.status,note:g.status==='Tested by Portwyn'?t.status??'':'',fps:t.frame_rate_band,low:t.one_percent_low_band,hitches:t.hitches_per_10_minutes,macs:macs(g),sessions:null,sessionsText:'Portwyn test Macs',last:t.last_tested??'',lastNote:t.version?'Portwyn '+t.version:'',version:t.version??'',recency:t.last_tested??''};
  }
  function row(id,name,src,v){
   const tr=node('tr'),key=n=>n==null?'':String(n),cell=label=>{const td=node('td',null,tr);td.dataset.label=label;return td;};
   Object.assign(tr.dataset,{gameRow:id,name:name.toLowerCase(),status:v.status,chips:[...new Set(v.macs.map(m=>m.split('/')[0]))].join('|'),
    statusRank:String(STATUSES.includes(v.status)?STATUSES.indexOf(v.status):9),fps:key(BANDS.includes(v.fps)?BANDS.indexOf(v.fps):null),
    low:key(BANDS.includes(v.low)?BANDS.indexOf(v.low):null),hitches:key(v.hitches),macs:String(v.macs.length),sessions:key(v.sessions),last:v.version+'|'+v.recency});
   const anchor=link(id,null,cell('Game'));
   if(src){const img=node('img',null,anchor);img.alt='';img.width=92;img.height=35;img.loading='lazy';if(!src.startsWith('/')){img.referrerPolicy='no-referrer';img.crossOrigin='anonymous';}img.onerror=()=>img.remove();img.src=src;}
   node('span',name,anchor);
   const result=cell('Result');node('span',v.result,result,'compat-result').dataset.result=v.status;if(v.note)node('small',v.note,result);
   // Phones hide a card's empty figures.
   const figure=(label,value)=>{const td=cell(label);if(value==='–')td.dataset.empty='';node('span',value,td);};
   figure('Typical fps',band(v.fps)??'–');figure('1% low',band(v.low)??'–');
   figure('Hitches per 10 min',typeof v.hitches==='number'?String(Math.round(v.hitches*10)/10):'–');
   if(v.macs.length){const mac=node('span',null,cell('Macs'));v.macs.forEach((m,i)=>{if(i)mac.append(', ');node('span',tier(m),mac,'compat-mac');});}else figure('Macs','–');
   figure('Sessions',v.sessionsText);
   const last=cell('Last tested');node('span',v.last||'–',last);if(v.lastNote)node('small',v.lastNote,last);
   return tr;
  }
  const rows=()=>[...body.querySelectorAll('tr[data-game-row]')];
  function order(){
   const k=sort==='status'?'statusRank':sort,numeric=!['name','last'].includes(sort);
   const compare=(a,b)=>{
    if(!sort)return Number(a.dataset.statusRank)-Number(b.dataset.statusRank)||Number(b.dataset.sessions||0)-Number(a.dataset.sessions||0)||a.dataset.name.localeCompare(b.dataset.name);
    const x=a.dataset[k],y=b.dataset[k];
    if(!x||!y)return x?-1:y?1:a.dataset.name.localeCompare(b.dataset.name);
    const d=numeric?Number(x)-Number(y):x.localeCompare(y,undefined,{numeric:true});
    return (descending?-d:d)||a.dataset.name.localeCompare(b.dataset.name);
   };
   body.append(...rows().sort(compare));
   for(const th of root.querySelectorAll('th[data-sort]'))th.setAttribute('aria-sort',th.dataset.sort===sort?(descending?'descending':'ascending'):'none');
  }
  function filter(){
   const text=query.value.trim().toLowerCase();let shown=0;
   for(const tr of rows()){tr.hidden=(text&&!tr.dataset.name.includes(text))||(status.value&&tr.dataset.status!==status.value)||(chip.value&&!tr.dataset.chips.split('|').includes(chip.value));if(!tr.hidden)shown++;}
   count.textContent=shown===rows().length?shown+(shown===1?' game':' games'):shown+' of '+rows().length+' games';
   none.hidden=shown>0;
  }
  // The sections below the table, each shown once the service has data for it.
  function extras(d){
   const games=d.games??[],names=new Map(games.map(g=>[String(g.steam_app_id),typeof g.name==='string'?g.name:'Steam game '+g.steam_app_id]));
   const fill=(key,build)=>{const box=root.querySelector('[data-extra="'+key+'"]');if(!box)return;const body=box.querySelector('[data-extra-body]');body.replaceChildren();box.hidden=!build(body);};
   const list=(ids,parent)=>{if(!ids.length)return false;const ul=node('ul',null,parent);for(const id of ids)link(id,names.get(id)??'Steam game '+id,node('li',null,ul));return true;};
   fill('buyer',body=>{
    const rows=(d.buyer_view??[]).map(b=>({tier:b.tier,tested_games:b.tested_games,runs_share:b.runs_share,frame_rate_bands:Object.entries(b.frame_rate_bands??{}).sort((x,y)=>BANDS.indexOf(x[0])-BANDS.indexOf(y[0])).map(([k,n])=>band(k)+' fps: '+n).join(', ')||'–'}));
    if(rows.length)metric(rows,body);return rows.length>0;
   });
   fill('memory',body=>list((d.memory_guidance??[]).map(m=>String(m.steam_app_id)),body));
   fill('newly',body=>{
    const newly=games.filter(g=>g.newly_working);
    for(const version of [...new Set(newly.map(g=>String(g.newly_working.since_version)))].sort((a,b)=>a.localeCompare(b,undefined,{numeric:true}))){
     node('h3','Portwyn '+version,body);list(newly.filter(g=>String(g.newly_working.since_version)===version).map(g=>String(g.steam_app_id)),body);
    }
    return newly.length>0;
   });
   for(const days of [7,30])for(const [key,field,label] of [['sessions','sessions','Sessions'],['played','hours_played','Hours played']])fill(key+'-'+days,body=>{
    const top=games.flatMap(g=>(g.recent??[]).filter(r=>r.days===days).map(r=>[String(g.steam_app_id),r[field]])).sort((a,b)=>b[1]-a[1]).slice(0,10);
    if(!top.length)return false;
    const table=node('table',null,body),head=node('tr',null,node('thead',null,table)),rows=node('tbody',null,table);
    node('th','Game',head).scope='col';node('th',label,head).scope='col';
    for(const [id,value] of top){const tr=node('tr',null,rows);link(id,names.get(id),node('td',null,tr));node('td',value,tr);}
    return true;
   });
  }
  function display(games){
   const ids=new Set(games.map(g=>String(g.steam_app_id)));
   const fresh=[...games.map(g=>row(String(g.steam_app_id),typeof g.name==='string'?g.name:'Steam game '+g.steam_app_id,image(g,built[g.steam_app_id]),values(g))),
    ...hand.filter(h=>!ids.has(String(h.steam_app_id))).map(h=>row(String(h.steam_app_id),h.name,built[h.steam_app_id]??'',values(null,h)))];
   body.replaceChildren(...fresh);
   const chips=[...new Set(fresh.flatMap(tr=>tr.dataset.chips?tr.dataset.chips.split('|'):[]))].sort(),chosen=chip.value;
   chip.replaceChildren(node('option','All Macs'),...chips.map(c=>node('option',c)));chip.firstChild.value='';chip.value=chips.includes(chosen)?chosen:'';chip.parentElement.hidden=!chips.length;
   const until=root.querySelector('[data-until]');if(until)until.hidden=games.length>0;
   order();filter();
  }
  for(const th of root.querySelectorAll('th[data-sort]'))th.querySelector('button').addEventListener('click',()=>{
   const k=th.dataset.sort;descending=sort===k?!descending:['fps','low','macs','sessions','last'].includes(k);sort=k;order();
  });
  for(const input of [query,status,chip])input.addEventListener('input',filter);
  filter();
  if(api!=null)get('/v1/compat').then(d=>{display(d.games??[]);extras(d);}).catch(()=>{});
  const form=root.querySelector('form[data-request]');
  if(form)form.addEventListener('submit',async e=>{e.preventDefault();const message=form.querySelector('[role=status]');const text=String(new FormData(form).get('game')??'').trim(),match=text.match(/^(?:https?:\/\/)?store\.steampowered\.com\/app\/([0-9]+)(?:[/?#]|$)/i)??text.match(/^([0-9]+)$/),id=match?Number(match[1]):0;if(!Number.isSafeInteger(id)||id<=0||id>4294967295){message.textContent='Paste a Steam store link, such as store.steampowered.com/app/570/.';return;}if(preview){message.textContent='Requests are disabled in this local preview ('+id+').';return;}try{const r=await fetch(api+'/v1/requests',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({steam_app_id:id}),credentials:'omit',redirect:'error'});if(!r.ok)throw Error();const d=await r.json();message.textContent=d.counted?'Request counted.':'You already requested this game today.';}catch{message.textContent='Couldn’t send the request. Try again later.';}});
 }
}
