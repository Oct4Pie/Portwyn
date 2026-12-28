"""Build-only compatibility table and game pages from public aggregate data, never raw sessions."""
from ipaddress import IPv4Address
from pathlib import Path
from socket import INADDR_LOOPBACK
import hashlib
import html
import json
import math
import os
import re
import subprocess
import tempfile
import time
import tomllib

API='https://api.portwyn.app'
PREVIEW_ORIGIN=f'http://{IPv4Address(INADDR_LOOPBACK)}:'
# Result order for the table's default sort and the filter.
STATUSES=('Runs','Runs with issues','Tested by Portwyn','Checked by hand','Fails','Blocked by anti-cheat')
BANDS=('under-20','20-30','30-45','45-60','60-90','90-up')
COLUMNS=(('name','Game'),('status','Result'),('fps','Typical fps'),('low','1% low'),('hitches','Hitches per 10 min'),('macs','Macs'),('sessions','Sessions'),('last','Last tested'))
IMAGE_HOSTS=('https://shared.fastly.steamstatic.com/','https://shared.akamai.steamstatic.com/','https://cdn.akamai.steamstatic.com/','https://shared.cloudflare.steamstatic.com/','https://cdn.cloudflare.steamstatic.com/','https://cdn.fastly.steamstatic.com/')
DATA='<!-- compatibility:data -->'
# As the app warns before a listed game's first Play.
ANTI_CHEAT='Uses anti-cheat that may not work on Portwyn. The game might not start, or might get you kicked online.'
# The service caches results for up to two hours; the list and game pages say so the same way.
UPDATE='Results can take up to two hours to update.'
HAND=re.compile(r'<!-- hand-checked:start -->\n(.*?)<!-- hand-checked:end -->\n?',re.S)

# Labels and field lists shared with compat.js, so built pages and the browser show the same data the same way.
ROOT=Path(__file__).resolve().parents[2]
FIELDS=json.loads((ROOT/'docs/site/compat-fields.json').read_text())
FIELDS_MARKER='/*compat-fields*/null'
CATALOGUES=('config/graphics-catalogue-product.toml','config/graphics-catalogue.toml')

def stack_name(label):
    """A route's short name, as the app's friendly_stack_label writes it under each Settings option."""
    parts=[part.strip() for part in label.split(' / ')]
    first=parts[0]
    if first in ('Neptune','DXMT'):return 'DXMT'
    name={'Venus':'Vulkan'}.get(first,'Wine vkd3d' if first.startswith('Wine vkd3d') else first)
    driver={'LLVMpipe':'Software','Lavapipe':'Software'}.get(parts[-1],parts[-1] if parts[-1] in ('KosmicKrisp','MoltenVK','MoltenVK (fallback)','Apple OpenGL') else '')
    if any(part.endswith('Zink') for part in parts) and name!='Zink':name+=' (Zink)'
    if driver and len(parts)>1:name+=' · '+driver
    return name

def route_names(root=ROOT):
    """Every catalogue route by its short name, plus the routes only summaries report."""
    names={}
    for catalogue in CATALOGUES:
        for stack in tomllib.loads((root/catalogue).read_text())['stacks']:names.setdefault(stack['id'],stack_name(stack['label']))
    return {**names,**FIELDS['routes']}

ROUTES=route_names()
# What compat.js receives in place of its marker.
SCRIPT_FIELDS={**FIELDS,'routes':ROUTES}
LABELS=FIELDS['labels'];RATINGS=FIELDS['keyed']['ratings']['labels'];APIS=FIELDS['apis']

escape=lambda value:html.escape(str(value),quote=True)

def label(key,names=LABELS):
    text=str(key).replace('_',' ')
    return names.get(key) or text[:1].upper()+text[1:]

def nearest(value):
    """Halves round up, as JavaScript's Math.round does in compat.js."""
    return math.floor(value+0.5)

def number(value):
    """One decimal at most, as compat.js shows numbers."""
    return ('%.1f'%(nearest(value*10)/10)).rstrip('0').rstrip('.') if isinstance(value,float) else str(value)

def settings(value):
    """Only player-facing controls; never dump the settings wire representation."""
    if not isinstance(value,dict):return value
    controls=value.get('settings',value)
    output={}
    if controls.get('route'):output['Graphics']=ROUTES.get(controls['route'],controls['route'])
    if controls.get('faster_shader_preparation') is not None:output['Faster shader preparation']='On' if controls['faster_shader_preparation'] else 'Off'
    cold=controls.get('cold_draws')
    if isinstance(cold,list) and cold:
        output['Cold-scene effects']=FIELDS['cold_draws'].get(cold[0],cold[0])
    for key in FIELDS['settings']:
        if key in value:output[key]=value[key]
    return output

def tier(value):
    value=str(value)
    return value.replace('/128','/128+').replace('/',' · ')+(' GB' if '/' in value else '')

def band(value):
    return value.replace('under-','Under ').replace('-up','+').replace('-','–') if isinstance(value,str) else None

def team(value):
    """The project's own test Macs: player-facing fields only, in a fixed order."""
    if not isinstance(value,dict):return value
    output={}
    for key in FIELDS['team']:
        if value.get(key) is not None:output[key]=value[key]
    if value.get('macs'):output['macs']=', '.join(tier(m) for m in value['macs'])
    if value.get('routes'):output['routes']=', '.join(ROUTES.get(r,r) for r in value['routes'])
    if value.get('apis'):output['apis']=', '.join(APIS.get(a,a) for a in value['apis'])
    return output

def live(game):
    """The one-line summary at the top of a game page."""
    if isinstance(game.get('sessions'),int):return game['status']+' · '+str(game['sessions'])+' sessions · '+str(nearest(game['worked']*100))+'% worked'
    result=game.get('team') or {}
    return ' · '.join(str(v) for v in (game['status'],result.get('status'),result.get('last_tested')) if v)

def windows_error(code):
    """0xC0000005 (access violation) from c0000005."""
    text=str(code).lower()
    name=FIELDS['windows_errors'].get(text)
    return ('0x'+text.upper() if re.fullmatch(r'[0-9a-f]{8}',text) else str(code))+(' ('+name+')' if name else '')

def metric(value,key='',inner=False):
    """Small semantic tables, also used by the browser's safe DOM renderer. An empty cell shows a dash."""
    if value is None or value=={} or value==[]:return '–' if inner else '<p>Not enough reports</p>'
    if key=='presentation' and isinstance(value,list):
        def name(code):
            return FIELDS['presentation'].get(code,code)
        value=[dict(tier=r['tier'],frame_rate_limit=name(r['frame_rate_limit'])+(' · '+name(r['refresh']) if r.get('refresh') else ''),
                    upscaling_mode=name(r['upscaling_mode'])+(' · '+name(r['upscaling_method']) if r.get('upscaling_method') else ''),
                    frame_generation_method=name(r.get('frame_generation_method') or 'off'),
                    base_band=band(r['base_band']),displayed_band=band(r['displayed_band']),
                    sessions=r['sessions'],worked=r['worked']) for r in value]
    if isinstance(value,dict):
        # Ratings and failures name their rows by key, in a fixed order.
        keyed=FIELDS['keyed'].get(key)
        names=keyed['labels'] if keyed else LABELS
        items=sorted(value.items(),key=lambda item:list(names).index(item[0]) if item[0] in names else len(names)) if keyed else value.items()
        return '<table><tbody>'+''.join('<tr><th scope="row">'+escape(label(k,names))+'</th><td>'+metric(v,keyed['value'] if keyed else k,True)+'</td></tr>' for k,v in items)+'</tbody></table>'
    if isinstance(value,list):
        if all(isinstance(v,dict) for v in value):
            fields=list(dict.fromkeys(k for v in value for k in v))
            return '<table><thead><tr>'+''.join('<th scope="col">'+escape(label(k))+'</th>' for k in fields)+'</tr></thead><tbody>'+''.join('<tr>'+''.join('<td>'+metric(v.get(k),k,True)+'</td>' for k in fields)+'</tr>' for v in value)+'</tbody></table>'
        return '<ul>'+''.join('<li>'+metric(v,'',True)+'</li>' for v in value)+'</ul>'
    if key in FIELDS['percent'] and isinstance(value,(int,float)):return str(nearest(value*100))+'%'
    if key=='tier':value=tier(value)
    if key in ('frame_rate_band','one_percent_low_band','time_to_first_frame_band') and isinstance(value,str):
        value=band(value)+(' seconds' if key=='time_to_first_frame_band' else ' fps')
    if key=='hitches_per_10_minutes' and isinstance(value,(int,float)):return escape(number(float(value))+' per 10 min')
    if key=='rating' and isinstance(value,str):value=RATINGS.get(value,value)
    if key=='code':value=windows_error(value)
    return escape(number(value))

def download(url,maximum=4*1024**2,token=None):
    with tempfile.TemporaryDirectory(prefix='portwyn-compat-fetch-') as directory:
        target=Path(directory)/'body'
        # Only a local preview API may use plain http.
        protocol='=https,http' if url.startswith(PREVIEW_ORIGIN) else '=https'
        command=['/usr/bin/curl','--disable','--silent','--fail','--proto',protocol,'--max-redirs','0','--connect-timeout','5','--max-time','30','--max-filesize',str(maximum),'--output',str(target)]
        if token:command+=['--header','@-']
        result=subprocess.run(command+[url],input=(('Authorization: Bearer '+token+'\n') if token else '').encode(),capture_output=True)
        if result.returncode:raise ValueError('compatibility/store download failed')
        data=target.read_bytes()
        if len(data)>maximum:raise ValueError('compatibility/store response too large')
        return data

def local_api():
    """PORTWYN_COMPAT_API: a local development service (wrangler dev) for previews."""
    value=os.environ.get('PORTWYN_COMPAT_API','')
    if value and not re.fullmatch(re.escape(PREVIEW_ORIGIN)+r'[0-9]{2,5}',value):
        raise ValueError(f'PORTWYN_COMPAT_API must be {PREVIEW_ORIGIN}<port>')
    return value

def catalogue(project,preview=False):
    # Preview is explicit and is always marked; publication refuses its marker.
    token=None
    local=local_api() if preview else ''
    if preview and not local:
        token=(Path.home()/'Library/Application Support/PortwynDeveloper/telemetry-admin-token').read_text().strip()
    url=(local+'/v1/compat') if local else API+('/v1/admin/compat' if preview else '/v1/compat')
    data=json.loads(download(url,token=token))
    minimum=(data.get('minimum_sessions',0),data.get('minimum_sources',0))
    if not preview and (minimum[0]<5 or minimum[1]<3):raise ValueError('public compatibility floors missing')
    if len(data.get('games',[]))>1000:raise ValueError('compatibility catalogue too large')
    return data

def metadata(project,appid):
    """(name, capsule image URL) from the Steam store, cached for a day."""
    cache=project/'build/compat-store';cache.mkdir(parents=True,exist_ok=True)
    target=cache/(str(appid)+'.json')
    if not target.exists() or time.time()-target.stat().st_mtime>86400:
        try:
            data=download('https://store.steampowered.com/api/appdetails?appids='+str(appid)+'&filters=basic&cc=us&l=english',1024**2)
            entry=json.loads(data).get(str(appid),{})
            if entry.get('success') and isinstance(entry.get('data',{}).get('name'),str):target.write_bytes(data)
        except (ValueError,OSError):pass
    try:
        info=json.loads(target.read_bytes())[str(appid)]['data']
        return info['name'][:200],info.get('capsule_imagev5') or info.get('header_image','')
    except (ValueError,OSError,KeyError):return 'Steam game '+str(appid),''

def hand_checked(text):
    """(page without the hand-checked section, [(app id, name, how far, date)]) from the Markdown table."""
    match=HAND.search(text)
    if not match:return text,[]
    rows=[]
    for line in match[1].splitlines():
        cells=[c.strip() for c in line.strip().strip('|').split('|')]
        if len(cells)==4 and cells[1].isdigit() and re.fullmatch(r'\d{4}-\d{2}-\d{2}',cells[3]):rows.append((int(cells[1]),cells[0],cells[2],cells[3]))
    if not rows:raise ValueError('hand-checked table has no games')
    return text[:match.start()]+text[match.end():],rows

def macs(game):
    """Chip · memory classes; a bare chip only when no memory class of it cleared the floor."""
    tiers=[str(c['tier']) for c in game.get('chips',[])] if isinstance(game.get('sessions'),int) else [str(m) for m in (game.get('team') or {}).get('macs',[])]
    return [t for t in dict.fromkeys(tiers) if '/' in t or not any(o.startswith(t+'/') for o in tiers)]

def row(game,hand=None):
    """One table row's display values, as compat.js also derives them. `hand` is (how far, date)."""
    if hand:
        return dict(status='Checked by hand',result='Checked by hand',note=hand[0],fps=None,low=None,hitches=None,macs=[],sessions=None,sessions_text='–',last=hand[1],last_note='',version='',recency=hand[1])
    result=game.get('team') or {}
    if isinstance(game.get('sessions'),int):
        versions=game.get('versions') or []
        recent=[r['days'] for r in game.get('recent',[])]
        return dict(status=game['status'],result=game['status'],note='',fps=game.get('frame_rate_band'),low=game.get('one_percent_low_band'),
                    hitches=game.get('hitches_per_10_minutes'),macs=macs(game),sessions=game['sessions'],sessions_text=str(game['sessions']),
                    last=('Last '+str(min(recent))+' days') if recent else 'Last 90 days',last_note=('Portwyn '+versions[-1]['version']) if versions else '',
                    version=versions[-1]['version'] if versions else '',recency={7:'3',30:'2'}.get(min(recent) if recent else 90,'1'))
    return dict(status=game['status'],result=game['status'],note=result.get('status','') if game['status']=='Tested by Portwyn' else '',fps=result.get('frame_rate_band'),
                low=result.get('one_percent_low_band'),hitches=result.get('hitches_per_10_minutes'),macs=macs(game),sessions=None,
                sessions_text='Portwyn test Macs',last=result.get('last_tested',''),last_note=('Portwyn '+result['version']) if result.get('version') else '',
                version=result.get('version') or '',recency=result.get('last_tested',''))

def attributes(appid,name,values):
    """Filter and sort keys on a row; compat.js sets the same ones on rows it adds."""
    number=lambda v:'' if v is None else str(v)
    keys=dict(game_row=appid,name=name.lower(),status=values['status'],chips='|'.join(dict.fromkeys(m.split('/')[0] for m in values['macs'])),
              status_rank=STATUSES.index(values['status']) if values['status'] in STATUSES else 9,
              fps=number(BANDS.index(values['fps']) if values['fps'] in BANDS else None),low=number(BANDS.index(values['low']) if values['low'] in BANDS else None),
              hitches=number(values['hitches']),macs=len(values['macs']),sessions=number(values['sessions']),last=values['version']+'|'+values['recency'])
    return ''.join(' data-'+k.replace('_','-')+'="'+escape(v)+'"' for k,v in keys.items())

def cells(appid,name,image,values):
    dash='–'
    out='<td data-label="Game"><a href="/compatibility/'+str(appid)+'/">'+(image and '<img src="'+escape(image)+'" alt="" width="92" height="35" loading="lazy" />')+'<span>'+escape(name)+'</span></a></td>'
    out+='<td data-label="Result"><span class="compat-result" data-result="'+escape(values['status'])+'">'+escape(values['result'])+'</span>'+(('<small>'+escape(values['note'])+'</small>') if values['note'] else '')+'</td>'
    # Phones hide a card's empty figures.
    span=lambda label,value,note='':'<td data-label="'+label+'"'+(' data-empty' if value==dash else '')+'><span>'+escape(value)+'</span>'+(('<small>'+escape(note)+'</small>') if note else '')+'</td>'
    out+=span('Typical fps',band(values['fps']) or dash)+span('1% low',band(values['low']) or dash)
    out+=span('Hitches per 10 min',number(float(values['hitches'])) if isinstance(values['hitches'],(int,float)) else dash)
    out+=('<td data-label="Macs"><span>'+', '.join('<span class="compat-mac">'+escape(tier(m))+'</span>' for m in values['macs'])+'</span></td>' if values['macs'] else span('Macs',dash))+span('Sessions',values['sessions_text'])
    out+=span('Last tested',values['last'] or dash,values['last_note'])
    return out

def image_file(project,assets,appid,url):
    """A local copy of a Steam capsule, so the page itself makes no third-party request."""
    if not url.startswith(IMAGE_HOSTS):return ''
    icon=assets/(str(appid)+'.jpg')
    try:
        content=download(url,2*1024**2)
        if content.startswith(b'\xff\xd8'):icon.write_bytes(content);return '/compatibility/'+str(appid)+'.jpg'
    except (ValueError,OSError):pass
    return ''

def detail_page(appid,image,game,preview,api,hand=None):
    """Game page body: refreshed in the browser from /v1/compat/<id>. Empty sections stay hidden."""
    data=bool(game) and (isinstance(game.get('sessions'),int) or isinstance(game.get('team'),dict))
    summary=escape(live(game)) if data else ('Checked by hand' if hand else escape((game or {}).get('status') or 'Not enough reports'))
    out='<section data-compat data-game="'+str(appid)+'" data-preview="'+str(preview).lower()+'"'+(' data-hand="true"' if hand else '')+(' data-api="'+escape(api)+'"' if api else '')+'>'
    out+=('<img class="compat-capsule" src="'+escape(image)+'" alt="" width="184" height="69" />' if image else '')
    out+='<p data-live>'+summary+'</p>'
    # AreWeAntiCheatYet lists the game but not as denied or broken.
    out+='<p data-anticheat'+('' if (game or {}).get('anti_cheat')=='not-blocked' else ' hidden')+'>'+ANTI_CHEAT+'</p>'
    # compat.js hides the hand check once results arrive.
    if hand:out+='<p data-hand-note>Checked by hand on a Portwyn pre-release build on '+escape(hand[1])+': '+escape(hand[0])+'. Nothing was measured.</p>'
    out+='<p data-refresh'+('' if data else ' hidden')+'>'+UPDATE+'</p>'
    for title,key in [('Tested by Portwyn','team'),('Ratings','ratings'),('Mac chip and memory','chips'),('Upscaling and frame generation','presentation'),('Typical frame rate','frame_rate_band'),('1% low frame rate','one_percent_low_band'),('Hitches','hitches_per_10_minutes'),('Settings that worked','working'),('Most-used settings','popular'),('First frame','time_to_first_frame_band'),('Failures','failures'),('Windows errors','windows_errors'),('Portwyn versions','versions'),('Recent play','recent')]:
        value=(game or {}).get(key)
        shown=value not in (None,{},[])
        note='<p>Sessions on Portwyn’s own test Macs.</p>' if key=='team' else ''
        value=team(value) if key=='team' else settings(value) if key in ('working','popular') else value
        # Search indexes the built page, so empty sections stay out of it.
        out+='<div data-block="'+key+'"'+('' if shown else ' hidden data-pagefind-ignore')+'><h2>'+title+'</h2>'+note+'<div data-metric="'+key+'" class="compat-metric">'+(metric(value,key) if shown else '')+'</div></div>'
    return out+'</section>'

def script_code(project):
    """compat.js with the shared labels and field lists in place of its marker."""
    code=(project/'docs/site/compat.js').read_text()
    if code.count(FIELDS_MARKER)!=1:raise ValueError('compat.js has no fields marker')
    return code.replace(FIELDS_MARKER,json.dumps(SCRIPT_FIELDS,ensure_ascii=False,separators=(',',':')).replace('<','\\u003c')).encode()

def generate(project,book,document,preview=False,hand=()):
    """Return the table HTML and write one Starlight page per listed game."""
    games=document['games'];minimum=(document['minimum_sessions'],document['minimum_sources'])
    for game in games:
        if not isinstance(game.get('steam_app_id'),int) or not 0<game['steam_app_id']<=0xffffffff:raise ValueError('invalid game')
        # Player results need the floors; games only Portwyn's test Macs played carry a team block instead.
        if 'sessions' in game or not isinstance(game.get('team'),dict):
            if game.get('sessions',0)<minimum[0] or game.get('sources',0)<minimum[1]:raise ValueError('game below declared floors')
    assets=book/'public/compatibility';assets.mkdir(parents=True,exist_ok=True)
    pages=book/'src/content/docs/compatibility';pages.mkdir(parents=True,exist_ok=True)
    base=os.environ.get('PORTWYN_DOCS_BASE','/').rstrip('/')
    # Same-origin API in a local-API preview (a proxy serves both); none in an admin preview.
    api='.' if preview and local_api() else ('' if preview else API)
    (assets/'build.json').write_text(json.dumps(dict(preview=preview,minimum_sessions=minimum[0],minimum_sources=minimum[1],generated=document.get('generated'),games=len(games)))+'\n')
    code=script_code(project)
    (assets/'compat.js').write_bytes(code)
    # A new script reaches browsers that cached the last one.
    script='<script src="/compatibility/compat.js?v='+hashlib.sha256(code).hexdigest()[:12]+'" defer></script>'
    banner='\n> Local preview — developer sample floors. Do not publish.\n\n' if preview else ''
    if preview:(book/'public/.portwyn-compat-preview').write_text('Never publish this local preview.\n')
    listed={g['steam_app_id'] for g in games}
    entries=[]
    for game in games:
        appid=game['steam_app_id']
        name,image=(game['name'],game.get('image') or '') if game.get('name') and game['name']!='Steam game '+str(appid) else metadata(project,appid)
        entries.append((appid,name,image_file(project,assets,appid,image),game,None))
    for appid,name,how,date in hand:
        if appid not in listed:entries.append((appid,name,image_file(project,assets,appid,metadata(project,appid)[1]),None,(how,date)))
    rank={s:i for i,s in enumerate(STATUSES)}
    entries.sort(key=lambda e:(rank.get(e[3]['status'] if e[3] else 'Checked by hand',9),-(e[3] or {}).get('sessions',0),e[1].lower()))
    rows=[]
    for appid,name,image,game,how in entries:
        values=row(game,how)
        rows.append('<tr'+attributes(appid,name,values)+'>'+cells(appid,name,image,values)+'</tr>')
        description='How '+name+' runs in Portwyn on a Mac: results from players, test Macs and hand checks.'
        page='---\ntitle: '+json.dumps(name)+'\ndescription: '+json.dumps(description)+'\ntableOfContents: false\n---\n\n'+banner+detail_page(appid,image,game,preview,api,how)+'\n'+script+'\n\n[All games](/compatibility/)\n'
        (pages/(str(appid)+'.md')).write_text(prefix(page,base))
    hand_json=json.dumps([dict(steam_app_id=a,name=n,how=h,date=d) for a,n,h,d in hand]).replace('<','\\u003c')
    built=json.dumps({str(a):i for a,_,i,_,_ in entries})
    # One page for games that arrive after this build; the site Worker sends /compatibility/<id>/ there,
    # and it sends games built here back to their own page.
    # Its content depends on ?id=, so search engines and the sitemap leave it out.
    (pages/'game.md').write_text(prefix('---\ntitle: "Game"\ndescription: "How a game runs in Portwyn on a Mac."\ntableOfContents: false\npagefind: false\n'
                                 'head:\n  - tag: meta\n    attrs:\n      name: robots\n      content: noindex\n---\n\n'+banner+detail_page(0,'',None,preview,api).replace(' data-game="0"',' data-game="0" data-base="'+escape(base)+'"',1)
                                 +'<script type="application/json" data-built>'+built+'</script>\n'+script+'\n\n[All games](/compatibility/)\n',base))
    out=[]
    if preview:out.append('<aside role="note"><strong>Local preview — developer sample floors. Do not publish.</strong></aside>')
    out.append('<section data-compat data-preview="'+str(preview).lower()+'"'+(' data-api="'+escape(api)+'"' if api else '')+' data-base="'+escape(base)+'">')
    chips=sorted({str(m).split('/')[0] for e in entries if e[3] for m in macs(e[3])})
    out.append('<div class="compat-filters"><label>Search <input name="search" type="search" placeholder="Game name" /></label>'
               '<label>Result <select name="status"><option value="">All results</option>'+''.join('<option>'+s+'</option>' for s in STATUSES)+'</select></label>'
               # A Mac filter with only "All Macs" in it filters nothing, so it stays hidden.
               '<label'+('' if chips else ' hidden')+'>Mac <select name="chip"><option value="">All Macs</option>'+''.join('<option>'+escape(c)+'</option>' for c in chips)+'</select></label></div>')
    out.append('<p class="compat-count" role="status" data-count>'+str(len(entries))+(' game' if len(entries)==1 else ' games')+'</p>')
    out.append('<div class="compat-scroll"><table class="compat-table"><thead><tr>'+''.join('<th scope="col" data-sort="'+k+'"><button type="button">'+escape(label)+'</button></th>' for k,label in COLUMNS)+'</tr></thead><tbody>'+''.join(rows)+'</tbody></table></div>')
    out.append('<p data-empty hidden>No games match.</p>')
    waiting='' if games else ' Until results arrive, the table shows the games checked by hand.'
    out.append('<p class="compat-note">Player results appear once a game reaches the minimums in <a href="#what-a-result-means">What a result means</a>; test Mac results need no minimum. '+UPDATE+'<span data-until>'+waiting+'</span></p>')
    out.append('<script type="application/json" data-hand>'+hand_json+'</script><script type="application/json" data-built>'+built+'</script>')
    # Filled by compat.js from /v1/compat; each stays hidden until it has data.
    extras=[('buyer','Mac buyer view','These are tested games, not every game on Steam. A game mostly works on a Mac when at least 80% of its sessions there worked. Frame rates describe reported sessions, not a benchmark of every Mac.'),
            ('memory','Games that may need 16 GB or more','Memory pressure was reported on 8 GB Macs, with better results on Macs with at least 16 GB. This is community guidance, not a measured minimum.'),
            ('newly','Newly working','Games that worked in at least 80% of sessions on the newest Portwyn version with enough sessions, after less than 80% on the version before it.'),
            ('sessions-7','Most sessions · 7 days',''),('played-7','Most played · 7 days',''),('sessions-30','Most sessions · 30 days',''),('played-30','Most played · 30 days','')]
    # Search indexes the built page, so these empty sections stay out of it.
    out.append('<div data-pagefind-ignore>')
    for key,title,text in extras:
        out.append('<div data-extra="'+key+'" hidden><h2>'+title+'</h2>'+('<p>'+text+'</p>' if text else '')+'<div data-extra-body class="compat-metric"></div></div>')
    out.append('</div>')
    out.append('<form id="request" data-request class="compat-request"><label>Game not listed? Paste its Steam store link <input name="game" type="text" inputmode="url" autocomplete="off" placeholder="store.steampowered.com/app/…" required /></label> <button type="submit">Request</button><p class="compat-note">A request counts toward the games players most want tested. You can request each game once a day.</p><p role="status"></p></form>')
    out.append('<p class="compat-note">Anti-cheat data: <a href="https://github.com/AreWeAntiCheatYet/AreWeAntiCheatYet">AreWeAntiCheatYet</a>, <a href="https://github.com/AreWeAntiCheatYet/AreWeAntiCheatYet/blob/master/LICENSE">MIT licence</a>. Game names and images: Steam.</p>')
    out.append('</section>'+script)
    return prefix('\n'.join(out),base)

def prefix(text,base):
    """Site paths under PORTWYN_DOCS_BASE."""
    return text.replace('"/compatibility/','"'+base+'/compatibility/').replace('](/compatibility/','](' +base+'/compatibility/')

def page(project,book,text,document,preview=False):
    """The staged compatibility page with the table in place of its data marker."""
    text,hand=hand_checked(text)
    if DATA not in text or not text.startswith('---\n'):raise ValueError('compatibility page has no data marker')
    # The table needs the width the page outline would take.
    text='---\ntableOfContents: false\n'+text[4:]
    return text.replace(DATA,generate(project,book,document,preview,hand))
