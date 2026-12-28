import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
import html
import json
import re
import shutil
import subprocess
import tempfile
import unittest
from unittest import mock
from tools.release import compat_site

ROOT=Path(__file__).resolve().parents[3]
# Runs the browser renderer's game page on a minimal DOM and prints each section's text, or null when hidden.
BROWSER=r'''
const vm=require('vm');
class El{
 constructor(tag,data={}){this.tag=tag;this.dataset={...data};this.children=[];this.hidden=false;this.parent=null;}
 set textContent(v){this.children=[String(v)];}
 get textContent(){return this.children.map(c=>typeof c==='string'?c:c.textContent).join('');}
 adopt(n){if(typeof n!=='string')n.parent=this;return n;}
 append(...n){this.children.push(...n.map(c=>this.adopt(c)));}
 prepend(...n){this.children.unshift(...n.map(c=>this.adopt(c)));}
 after(n){const list=this.parent.children;list.splice(list.indexOf(this)+1,0,this.parent.adopt(n));}
 replaceChildren(...n){this.children=[];this.append(...n);}
 matches(selector){
  const m=selector.match(/^([a-z0-9]*)(?:\[data-([a-z-]+)(?:="([^"]*)")?\])?$/);
  const key=m[2]&&m[2].replace(/-([a-z])/g,(_,c)=>c.toUpperCase());
  return (!m[1]||m[1]===this.tag)&&(!key||(key in this.dataset&&(m[3]===undefined||this.dataset[key]===m[3])));
 }
 querySelectorAll(selector){const out=[];for(const c of this.children)if(typeof c!=='string'){if(c.matches(selector))out.push(c);out.push(...c.querySelectorAll(selector));}return out;}
 querySelector(selector){return this.querySelectorAll(selector)[0]??null;}
}
const [code,game,keys,hand,dynamic]=JSON.parse(require('fs').readFileSync(0,'utf8'));
const root=new El('section',{compat:'',game:dynamic?'0':String(game.steam_app_id),preview:'false',api:'https://api.invalid',...(hand?{hand:'true'}:{})});
root.append(new El('p',{live:''}),new El('p',{anticheat:''}));
if(hand)root.append(new El('p',{handNote:''}));
root.append(new El('p',{refresh:''}));
for(const key of keys){const block=new El('div',{block:key});block.append(new El('div',{metric:key}));root.append(block);}
const page=new El('main');page.append(root);
const document={title:'Game',querySelector:s=>s==='[data-compat]'?root:null,createElement:tag=>new El(tag)};
const fetch=async()=>({ok:true,json:async()=>game});
vm.runInNewContext(code,{document,fetch,location:{search:dynamic?'?id='+game.steam_app_id:'',replace(){}},URLSearchParams,console});
setTimeout(()=>{
 const note=root.querySelector('p[data-hand-note]');
 const out={live:root.querySelector('p[data-live]').textContent,anticheat:!root.querySelector('p[data-anticheat]').hidden,hand_note:note?!note.hidden:null};
 out.cover=root.querySelector('img')?.src;
 for(const block of root.querySelectorAll('div[data-block]'))out[block.dataset.block]=block.hidden?null:block.textContent;
 process.stdout.write(JSON.stringify(out));
},50);
'''

HAND=[(440,'Team Fortress 2','Main menu','2026-10-27'),(570,'Dota 2','Match played','2026-10-29')]

def build(doc,hand=(),preview=False,name=('Game','')):
    directory=tempfile.TemporaryDirectory()
    book=Path(directory.name)
    with mock.patch.object(compat_site,'metadata',return_value=name),mock.patch.object(compat_site,'image_file',return_value=''):
        rendered=compat_site.generate(ROOT,book,doc,preview,hand)
    return directory,book,rendered

class CompatibilitySite(unittest.TestCase):
    def test_only_floored_aggregate_pages_and_marked_preview(self):
        game=dict(steam_app_id=570,sessions=5,sources=3,status='Runs',worked=1,chips=[],ratings={},versions=[],recent=[])
        doc=dict(minimum_sessions=5,minimum_sources=3,games=[game],buyer_view=[])
        directory,book,rendered=build(doc,name=('<Safe game>',''))
        with directory:
            self.assertIn('data-game-row="570"',rendered)
            self.assertIn('&lt;Safe game&gt;',rendered)
            self.assertIn('data-api="https://api.portwyn.app"',rendered)
            self.assertRegex(rendered,r'compat\.js\?v=[0-9a-f]{12}" defer')
            detail=(book/'src/content/docs/compatibility/570.md').read_text()
            self.assertIn('data-metric="ratings"',detail)
            # The list and each game page give the same caching delay.
            self.assertIn(compat_site.UPDATE,detail)
            self.assertIn(compat_site.UPDATE,rendered)
            self.assertIn('Most sessions · 7 days',rendered)
            self.assertNotIn('Trending',rendered)
            self.assertTrue((book/'src/content/docs/compatibility/game.md').exists())
            self.assertFalse((book/'public/.portwyn-compat-preview').exists())
            with mock.patch.object(compat_site,'metadata',return_value=('Game','')):
                compat_site.generate(ROOT,book,doc,preview=True)
                self.assertTrue((book/'public/.portwyn-compat-preview').exists())
                with self.assertRaises(ValueError):compat_site.generate(ROOT,book,{**doc,'games':[{**game,'sources':2}]})
    def test_table_values_cannot_inject_markup(self):
        output=compat_site.metric([{'game':'<script>bad</script>','worked':1}])
        self.assertNotIn('<script>',output)
        self.assertIn('<th scope="col">',output)
    def test_player_controls_and_percentages(self):
        output=compat_site.metric(compat_site.settings(dict(settings=dict(route='composed',faster_shader_preparation=True,cold_draws=['bounded',2,True,False],compute_at_load=True),worked=.8,sessions=5)))
        self.assertIn('Per-program graphics',output)
        self.assertIn('Wait briefly, then skip',output)
        self.assertIn('80%',output)
        self.assertNotIn('compute_at_load',output)
    def test_team_only_games_and_player_smoothness(self):
        result=dict(status='Runs',last_tested='2026-12-16',version='0.1.0',sessions=4,worked=1,frame_rate_band='60-90',one_percent_low_band='30-45',hitches_per_10_minutes=4.6,macs=['M2/8','M5 Max/64'],routes=['venus-kosmickrisp'],apis=['vulkan'],rating='playable')
        player=dict(steam_app_id=570,name='Dota 2',image=None,sessions=5,sources=3,status='Runs',worked=1,chips=[dict(tier='M5 Max',sessions=5),dict(tier='M5 Max/64',sessions=5)],
                    frame_rate_band='90-up',one_percent_low_band='45-60',hitches_per_10_minutes=1.2,versions=[dict(version='0.1.0',sessions=5,worked=1)],recent=[dict(days=7,sessions=5,hours_played=1)],team=result)
        tested=dict(steam_app_id=730,status='Tested by Portwyn',anti_cheat='unknown',team=result)
        doc=dict(minimum_sessions=5,minimum_sources=3,games=[player,tested],buyer_view=[])
        directory,book,rendered=build(doc)
        with directory:
            self.assertIn('data-game-row="730"',rendered)
            # The API's name wins over the builder's own lookup.
            self.assertIn('<span>Dota 2</span>',rendered)
            self.assertIn('<option>M2</option>',rendered)
            self.assertIn('<option>M5 Max</option>',rendered)
            for text in ('90+','45–60','1.2','M5 Max · 64 GB','Last 7 days','Portwyn 0.1.0','Portwyn test Macs','2026-12-16','60–90','4.6'):
                self.assertIn(text,rendered)
            # A bare chip is folded into its memory class.
            self.assertNotIn('M5 Max,',rendered)
            row=rendered[rendered.index('data-game-row="570"'):rendered.index('data-game-row="730"')]
            for attribute in ('data-status="Runs"','data-fps="5"','data-low="3"','data-sessions="5"','data-chips="M5 Max"','data-last="0.1.0|3"'):
                self.assertIn(attribute,row)
            team_page=(book/'src/content/docs/compatibility/730.md').read_text()
            for text in ('<h2>Tested by Portwyn</h2>','Last tested','M5 Max · 64 GB','Vulkan · KosmicKrisp','60–90 fps','30–45 fps','4.6 per 10 min','Playable'):
                self.assertIn(text,team_page)
            # Hidden sections stay out of search; each game page has its own description.
            self.assertIn('data-block="ratings" hidden data-pagefind-ignore',team_page)
            self.assertNotIn('data-block="team" hidden',team_page)
            self.assertIn('description: "How Dota 2 runs in Portwyn',(book/'src/content/docs/compatibility/570.md').read_text())
            self.assertIn('<label>Mac <select',rendered)
            player_page=(book/'src/content/docs/compatibility/570.md').read_text()
            self.assertIn('45–60 fps',player_page)
            self.assertIn('1.2 per 10 min',player_page)
            # Player figures keep their floors; a game needs one or the other.
            with mock.patch.object(compat_site,'metadata',return_value=('Game','')),mock.patch.object(compat_site,'image_file',return_value=''):
                with self.assertRaises(ValueError):compat_site.generate(ROOT,book,{**doc,'games':[{**player,'sources':2}]})
                with self.assertRaises(ValueError):compat_site.generate(ROOT,book,{**doc,'games':[{**tested,'team':None}]})
    def test_service_hand_checks_match_the_reviewed_table(self):
        _,rows=compat_site.hand_checked((ROOT/'docs/COMPATIBILITY.md').read_text())
        self.assertEqual(json.loads((ROOT/'services/telemetry/src/hand-checked.json').read_text()),
                         {str(app):name for app,name,_,_ in rows})

    def test_hand_checked_rows_until_telemetry_replaces_them(self):
        text='Intro\n\n<!-- compatibility:data -->\n\n<!-- hand-checked:start -->\n## Checked by hand\n\n| Game | Steam app ID | How far it got | Checked |\n| --- | --- | --- | --- |\n| Team Fortress 2 | 440 | Main menu | 2026-10-27 |\n| Dota 2 | 570 | Match played | 2026-10-29 |\n<!-- hand-checked:end -->\n\nMore\n'
        page,hand=compat_site.hand_checked(text)
        self.assertEqual(hand,HAND)
        self.assertNotIn('Checked by hand',page)
        self.assertIn('More',page)
        with self.assertRaises(ValueError):compat_site.hand_checked('<!-- hand-checked:start -->\n| a | 1 | b | soon |\n<!-- hand-checked:end -->\n')
        empty=dict(minimum_sessions=5,minimum_sources=3,games=[],buyer_view=[])
        directory,book,rendered=build(empty,HAND)
        with directory:
            self.assertEqual(rendered.count('>Checked by hand</span><small>'),2)
            self.assertIn('<small>Match played</small>',rendered)
            self.assertIn('<span>2026-10-27</span>',rendered)
            self.assertIn('Until results arrive, the table shows the games checked by hand.',rendered)
            self.assertIn('data-sessions=""',rendered)
            self.assertIn('on 2026-10-27: Main menu. Nothing was measured.',(book/'src/content/docs/compatibility/440.md').read_text())
            # Extra sections are empty, hidden placeholders that compat.js fills.
            self.assertIn('<div data-extra="buyer" hidden><h2>Mac buyer view</h2>',rendered)
            self.assertIn('Paste its Steam store link',rendered)
            # No Mac results yet: the Mac filter would only offer All Macs.
            self.assertIn('<label hidden>Mac <select',rendered)
            shared=(book/'src/content/docs/compatibility/game.md').read_text()
            self.assertIn('content: noindex',shared)
        directory,book,rendered=build({**empty,'buyer_view':[dict(tier='M2',tested_games=1,runs_share=1,frame_rate_bands={'60-90':1})]},HAND)
        with directory:
            self.assertNotIn('60–90',rendered)
            self.assertEqual(rendered.count('data-extra-body class="compat-metric"></div>'),7)
        tested=dict(steam_app_id=570,name='Dota 2',status='Tested by Portwyn',anti_cheat='unknown',team=dict(status='Runs',last_tested='2026-12-16',macs=['M2/8']))
        directory,book,rendered=build({**empty,'games':[tested]},HAND)
        with directory:
            self.assertEqual(rendered.count('>Checked by hand</span><small>'),1)
            self.assertEqual(rendered.count('data-game-row="570"'),1)
            self.assertNotIn('Until results arrive',rendered)
    def test_page_drops_the_outline_and_needs_its_marker(self):
        doc=dict(minimum_sessions=5,minimum_sources=3,games=[],buyer_view=[])
        text='---\ntitle: "Compatibility"\n---\n\n<!-- compatibility:data -->\n'
        with tempfile.TemporaryDirectory() as t,mock.patch.object(compat_site,'metadata',return_value=('Game','')):
            output=compat_site.page(ROOT,Path(t),text,doc)
            self.assertTrue(output.startswith('---\ntableOfContents: false\ntitle:'))
            self.assertIn('class="compat-table"',output)
            with self.assertRaises(ValueError):compat_site.page(ROOT,Path(t),'---\ntitle: x\n---\n',doc)
    def test_ratings_and_failures_are_labelled(self):
        ratings=compat_site.metric({'broken':1,'perfect':3,'issues':2},'ratings')
        self.assertLess(ratings.index('Works well'),ratings.index('Has issues'))
        self.assertLess(ratings.index('Has issues'),ratings.index('Doesn’t run'))
        self.assertNotIn('perfect',ratings)
        failures=compat_site.metric({'renderer':0.05,'crash':0.125,'failed-launch':0.2,'hang':0},'failures')
        for text in ('<th scope="row">Crash</th><td>13%</td>','<th scope="row">Hang</th><td>0%</td>','<th scope="row">Couldn’t start</th><td>20%</td>','<th scope="row">Graphics stopped</th><td>5%</td>'):
            self.assertIn(text,failures)
    def test_browser_script_gets_the_shared_fields(self):
        source=(ROOT/'docs/site/compat.js').read_text()
        self.assertEqual(source.count(compat_site.FIELDS_MARKER),1)
        # No label of its own: every label comes from the shared file.
        for label in ('Daily senders','Works well','Graphics stopped','Per-program graphics','Wait briefly'):
            self.assertNotIn(label,source)
        self.assertNotIn('DXVK ·',source)
        built=compat_site.script_code(ROOT).decode()
        self.assertNotIn(compat_site.FIELDS_MARKER,built)
        self.assertIn(json.dumps(compat_site.SCRIPT_FIELDS,ensure_ascii=False,separators=(',',':')),built)
    def test_every_route_and_api_has_a_name(self):
        import tomllib
        ids={stack['id'] for catalogue in compat_site.CATALOGUES for stack in tomllib.loads((ROOT/catalogue).read_text())['stacks']}
        schema=(ROOT/'services/telemetry/src/validate.ts').read_text()
        enum=lambda name:set(re.findall(r'"([^"]+)"',re.search(name+r'[^\[]*\[([^\]]*)\]',schema)[1]))
        reported=enum(r'export const routeId = z\.enum\(')
        self.assertTrue(ids and reported)
        self.assertEqual(sorted((ids|reported)-set(compat_site.ROUTES)),[],'name these routes in compat-fields.json or the catalogue')
        self.assertEqual(sorted(enum('export const APIS =')-set(compat_site.APIS)),[])
        # The same short names as under each option in Settings.
        for label,name in (('DXVK / Venus / KosmicKrisp','DXVK · KosmicKrisp'),('Venus / MoltenVK (fallback)','Vulkan · MoltenVK (fallback)'),('Neptune / DXMT','DXMT'),
                           ('WineD3D / pinned Zink / KosmicKrisp','WineD3D (Zink) · KosmicKrisp'),('Wine vkd3d FL 11_x / Venus / MoltenVK','Wine vkd3d · MoltenVK'),
                           ('WineD3D / LLVMpipe','WineD3D · Software'),('WineD3D / VirGL / Apple OpenGL','WineD3D · Apple OpenGL')):
            self.assertEqual(compat_site.stack_name(label),name)
        self.assertEqual(compat_site.team(dict(routes=['wined3d-zink-kosmickrisp'],apis=['d3d11','vulkan'])),dict(routes='WineD3D (Zink) · KosmicKrisp',apis='Direct3D 11, Vulkan'))
    def test_empty_cells_and_windows_errors(self):
        output=compat_site.metric([dict(tier='M3 Max',frame_rate_band=None),dict(tier='M2/8',frame_rate_band='30-45')])
        self.assertIn('<td>–</td>',output)
        self.assertNotIn('Not enough reports',output)
        self.assertEqual(compat_site.metric(None),'<p>Not enough reports</p>')
        errors=compat_site.metric([dict(code='c0000005',share=0.1),dict(code='deadbeef',share=0.05)])
        self.assertIn('0xC0000005 (access violation)',errors)
        self.assertIn('<td>0xDEADBEEF</td>',errors)
    @unittest.skipUnless(shutil.which('node'),'needs Node.js')
    def test_built_page_and_browser_render_the_same(self):
        team=dict(status='Runs',last_tested='2026-12-16',version='0.1.0',worked=0.75,frame_rate_band='60-90',one_percent_low_band='30-45',hitches_per_10_minutes=4.25,macs=['M2/8','M3 Max'],routes=['dxvk-moltenvk','wined3d-zink-kosmickrisp'],apis=['d3d11','opengl'],rating='issues')
        choice=dict(settings=dict(route='composed',faster_shader_preparation=False,cold_draws=['skip-until-ready',1]),sessions=6,sources=3,worked=0.833)
        game=dict(steam_app_id=570,name='Dota 2',sessions=12,sources=4,status='Runs with issues',worked=0.667,anti_cheat='not-blocked',
                  image='https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/capsule_184x69.jpg',
                  presentation=[dict(tier='M2',frame_rate_limit=limit,refresh=refresh,upscaling_mode='balanced',upscaling_method='metal-fx',frame_generation_method='portwyn',game_integrated=False,base_band='30-45',displayed_band=band,sessions=7,worked=0.857)
                                for limit,refresh,band in (('fps-30',None,'45-60'),('display','up-to60','45-60'),('display','up-to120','90-up'))],
                  ratings={'broken':1,'perfect':5,'playable':2},failures={'renderer':0.083,'crash':0.25,'hang':0.0,'failed-launch':0.042},
                  chips=[dict(tier='M2/8',sessions=6,worked=0.5,frame_rate_band='30-45'),dict(tier='M3 Max',sessions=6,worked=0.833,frame_rate_band=None)],
                  frame_rate_band='45-60',one_percent_low_band='20-30',hitches_per_10_minutes=2.5,time_to_first_frame_band='10-30',working=choice,popular=choice,
                  windows_errors=[dict(code='c0000005',share=0.083),dict(code='deadbeef',share=0.042)],versions=[dict(version='0.1.0',sessions=12,worked=0.667)],recent=[dict(days=30,sessions=12,hours_played=3.7)],team=team)
        doc=dict(minimum_sessions=5,minimum_sources=3,games=[game],buyer_view=[])
        # A hand-checked game whose results arrived after the build.
        directory,book,rendered=build(dict(doc,games=[]),HAND)
        with directory:
            built=(book/'src/content/docs/compatibility/570.md').read_text()
        self.assertIn('<p data-hand-note>Checked by hand',built)
        keys=re.findall(r'<div data-block="([^"]+)"',built)
        result=subprocess.run(['node','-e',BROWSER],input=json.dumps([compat_site.script_code(ROOT).decode(),game,keys,True]),capture_output=True,text=True,timeout=30)
        self.assertEqual(result.returncode,0,result.stderr)
        self.assertIs(json.loads(result.stdout)['hand_note'],False)
        result=subprocess.run(['node','-e',BROWSER],input=json.dumps([compat_site.script_code(ROOT).decode(),dict(steam_app_id=570,status='Not enough reports',anti_cheat='unknown'),keys,True]),capture_output=True,text=True,timeout=30)
        self.assertIs(json.loads(result.stdout)['hand_note'],True)
        directory,book,rendered=build(doc)
        with directory:
            built=(book/'src/content/docs/compatibility/570.md').read_text()
        keys=re.findall(r'<div data-block="([^"]+)"',built)
        text=lambda fragment:html.unescape(re.sub(r'<[^>]+>','',fragment))
        expected={key:text(re.search(r'<div data-metric="'+key+r'" class="compat-metric">(.*?)</div></div>',built)[1]) for key in keys}
        self.assertIn('Match display · Up to 60 Hz',expected['presentation'])
        self.assertIn('Match display · 61–120 Hz',expected['presentation'])
        result=subprocess.run(['node','-e',BROWSER],input=json.dumps([compat_site.script_code(ROOT).decode(),game,keys,False]),capture_output=True,text=True,timeout=30)
        self.assertEqual(result.returncode,0,result.stderr)
        browser=json.loads(result.stdout)
        self.assertNotIn('cover',browser)
        dynamic=subprocess.run(['node','-e',BROWSER],input=json.dumps([compat_site.script_code(ROOT).decode(),game,keys,False,True]),capture_output=True,text=True,timeout=30)
        self.assertEqual(dynamic.returncode,0,dynamic.stderr)
        self.assertEqual(json.loads(dynamic.stdout)['cover'],'https://api.invalid/v1/covers/570')
        self.assertEqual(browser['live'],text(re.search(r'<p data-live>(.*?)</p>',built)[1]))
        self.assertTrue(browser['anticheat'])
        for key in keys:
            # The browser shows a section heading too; compare the section's figures only.
            shown=browser[key]
            if not expected[key]:self.assertIsNone(shown,key);continue
            self.assertIsNotNone(shown,key)
            self.assertTrue(shown.endswith(expected[key]),key+': '+shown+' != '+expected[key])
        for figure in ('Works well5','Crash25%','Graphics stopped8%','Couldn’t start4%','Daily senders3','Has issues','DXVK · MoltenVK, WineD3D (Zink) · KosmicKrisp','Direct3D 11, OpenGL','0xC0000005 (access violation)8%','0xDEADBEEF4%','M3 Max6','83%–'):
            self.assertIn(figure,''.join(expected.values()))
    def test_local_preview_api_is_loopback_only(self):
        from ipaddress import ip_address
        from urllib.parse import urlsplit
        local=compat_site.PREVIEW_ORIGIN+'8787'
        self.assertTrue(ip_address(urlsplit(local).hostname).is_loopback)
        self.assertEqual(urlsplit(local).scheme,'http')
        for value,ok in ((local,True),('http://example.com:8787',False),(local.replace('http:', 'https:'),False),(local+'/path',False)):
            with mock.patch.dict('os.environ',{'PORTWYN_COMPAT_API':value}):
                if ok:self.assertEqual(compat_site.local_api(),value)
                else:self.assertRaises(ValueError,compat_site.local_api)

if __name__=='__main__':
    unittest.main()
