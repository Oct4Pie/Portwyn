"""CPU-only boundaries for the prepared-shader guest and curator inputs."""
import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from pathlib import Path
import datetime
import hashlib
import json
import runpy
import struct
import tempfile
import time
import unittest
from unittest import mock
from tools.graphics import shader_packages
from tools.graphics import shader_prepare

ROOT=Path(__file__).resolve().parents[3]
GUEST=runpy.run_path(str(ROOT/'guest/runtime/portwyn-prepared-shaders'))

class PreparedShaders(unittest.TestCase):
    def test_zero_exit_with_skipped_pipelines_cannot_be_ready(self):
        import types
        checker=GUEST['replay_complete']
        helper=runpy.run_path(str(ROOT/'guest/runtime/portwyn-shader-cache'))
        with tempfile.TemporaryDirectory() as t:
            root=Path(t);recording=root/'recording.foz';log=root/'replay.log'
            data=bytearray(b'\x81FOSSILIZEDB\0\0\0\x06')
            for tag in (0,6,7):
                data.extend(f'{tag:024x}{1:016x}'.encode()+struct.pack('<4I',2,1,0,2)+b'{}')
            recording.write_bytes(data)
            native='Fossilize INFO:   graphics pipelines: 1\nFossilize INFO:   compute pipelines: 1\n'
            with mock.patch.dict(checker.__globals__,runpy=types.SimpleNamespace(run_path=lambda _:helper)):
                log.write_text(native);self.assertTrue(checker(log,recording))
                log.write_text(native.replace('graphics pipelines: 1','graphics pipelines: 0'))
                self.assertFalse(checker(log,recording))
                log.write_text(native+'Fossilize ERROR: shader rejected\n')
                self.assertFalse(checker(log,recording))

    def test_one_damaged_recording_does_not_stop_the_others(self):
        with tempfile.TemporaryDirectory() as t:
            root=Path(t);folders=root/'.cache'/'portwyn/shaders/v1/steam-570/kosmickrisp/recordings'
            for index in range(3):
                folder=folders/f's1-device-{index}';folder.mkdir(parents=True)
                (folder/'profile.json').write_text(json.dumps(dict(session='s1',application=dict(engine='DXVK'))))
                (folder/'complete.json').write_text('{"closed":true}');(folder/'recording.foz').write_bytes(b'data')
            (folders/'s1-device-0/profile.json').write_text('');(folders/'s1-device-1/recording.foz').write_bytes(b'')
            epoch='1'*64
            (root/'preferences.json').write_text(json.dumps(dict(share_default=True,share_decided=True,share_generation=epoch)))
            export=GUEST['export_shares']
            with mock.patch.dict(export.__globals__,ROOT=root,INPUT=root,active_game=lambda:False,
                                 route_matches=lambda *_:True,print=mock.Mock(),_CACHE=dict(records={},observing_epoch=epoch,observe_after_ns=0)) as patched, \
                    mock.patch.object(Path,'home',return_value=root):
                for _ in range(2):export(dict(schema_version=2,titles={'steam-570':'1'}),{'s1':('570','1')})
                self.assertEqual(patched['print'].call_count,2)
            self.assertEqual(len(list((root/'uploads').glob('*.upload'))),1)
            self.assertEqual([p.name for p in (root/'exported').iterdir()],['s1-device-2.json'])

    def test_consent_change_suppresses_old_launches_and_mid_export_revocation(self):
        import os
        with tempfile.TemporaryDirectory() as t:
            root=Path(t);policy=root/'preferences.json';old='1'*64;new='2'*64
            def set_policy(epoch,enabled):
                tmp=root/'policy.new';tmp.write_text(json.dumps(dict(share_generation=epoch,share_default=enabled,share_decided=True)));tmp.replace(policy)
            set_policy(old,True)
            launch=root/'.cache'/'portwyn/shader-captures/v1/capture-1/launch.json'
            launch.parent.mkdir(parents=True)
            def launch_session(name):
                launch.write_text(json.dumps(dict(app_id='570',session=name)))
                os.utime(launch,ns=(time.time_ns(),time.time_ns()))
            launch_session('before')
            current=dict(schema_version=2,titles={'steam-570':'1'});observed={}
            export=GUEST['export_shares']
            with mock.patch.dict(export.__globals__,ROOT=root,INPUT=root,_CACHE=dict(records={}),active_game=lambda:True),mock.patch.object(Path,'home',return_value=root):
                export(current,observed);self.assertFalse(observed)
                launch_session('allowed');export(current,observed);self.assertIn('allowed',observed)
                set_policy('3'*64,False);export(current,observed);self.assertFalse(observed)
                set_policy(new,True);export(current,observed);self.assertFalse(observed)
                launch_session('new');export(current,observed);self.assertEqual(set(observed),{'new'})
                folder=root/'new-device-1';folder.mkdir()
                (folder/'profile.json').write_text(json.dumps(dict(session='new',application=dict(engine='DXVK'))))
                (folder/'complete.json').write_text('{"closed":true}');(folder/'recording.foz').write_bytes(b'data')
                uploads=root/'uploads';uploads.mkdir()
                # Write completed after Settings revoked. No sendable share or marker.
                set_policy('4'*64,False)
                with mock.patch.dict(export.__globals__,route_matches=lambda *_:True):
                    GUEST['export_recording'](folder,'new','570','steam-570','1',uploads,new)
                self.assertFalse(list(uploads.iterdir()));self.assertFalse((root/'exported').exists())
                self.assertTrue((folder/'recording.foz').exists())

    def test_login_uses_current_response_not_cached_identity(self):
        with tempfile.TemporaryDirectory() as t:
            path=Path(t)/'connection.log'
            stamp=datetime.datetime(2026,11,3,12).timestamp()
            path.write_text("[2026-11-02 12:00:00] RecvMsgClientLogOnResponse() : 'OK'\n[2026-11-03 12:00:00] remembered account\n")
            self.assertIsNone(GUEST['steam_signed_in'](path,stamp-1))
            with path.open('a') as f:f.write("[2026-11-03 12:00:00] RecvMsgClientLogOnResponse() : 'OK'\n")
            self.assertIs(GUEST['steam_signed_in'](path,stamp-1),True)
            with path.open('a') as f:f.write("[2026-11-03 12:00:01] RecvMsgClientLogOnResponse() : 'Invalid Password'\n")
            self.assertIs(GUEST['steam_signed_in'](path,stamp-1),False)

    def test_saved_route_error_cannot_fall_back_to_global(self):
        with tempfile.TemporaryDirectory() as t:
            path=Path(t)/'routes.json'
            profiles={"PORTWYN_API_D3D12_PROFILE":"vkd3d-proton-kosmickrisp"}
            path.write_text(json.dumps(dict(profiles=profiles,titles={})))
            with mock.patch.dict(GUEST['route_matches'].__globals__,SETTINGS=path):
                self.assertTrue(GUEST['route_matches'](570,'vkd3d-proton-kosmickrisp'))
                path.write_text(json.dumps(dict(profiles=profiles,titles={'570':{'error':'unavailable'}})))
                self.assertFalse(GUEST['route_matches'](570,'vkd3d-proton-kosmickrisp'))

    def fresh_cache(self):
        return mock.patch.dict(GUEST['builds'].__globals__,_CACHE=dict(discovery=None,libraries=None,manifests={},records={},sessions=None,signed=None,published={}))

    def test_unchanged_manifests_are_not_reread_and_discovery_loads_once(self):
        import types
        real=runpy.run_path(str(ROOT/'guest/runtime/portwyn-app-discovery'))
        loads=[];scans=[];reads=[]
        def steam_directories(home):
            scans.append(home);return real['steam_directories'](home)
        def run_path(path):
            loads.append(path);return dict(real,steam_directories=steam_directories)
        original=Path.read_text
        def read_text(path,*args,**kwargs):
            reads.append(path.name);return original(path,*args,**kwargs)
        def manifest(app,build):
            return f'"AppState"\n{{\n\t"appid"\t\t"{app}"\n\t"StateFlags"\t\t"4"\n\t"buildid"\t\t"{build}"\n}}\n'
        with tempfile.TemporaryDirectory() as t, self.fresh_cache():
            home=Path(t);apps=home/'.local/share/Steam/steamapps';apps.mkdir(parents=True)
            (apps/'libraryfolders.vdf').write_text(f'"libraryfolders"\n{{\n\t"0"\n\t{{\n\t\t"path"\t\t"{apps.parent}"\n\t}}\n}}\n')
            (apps/'appmanifest_570.acf').write_text(manifest(570,1))
            (apps/'appmanifest_480.acf').write_text(manifest(480,7))
            with mock.patch.dict(GUEST['builds'].__globals__,runpy=types.SimpleNamespace(run_path=run_path)), \
                    mock.patch.object(Path,'home',return_value=home), mock.patch.object(Path,'read_text',read_text):
                builds=GUEST['builds']
                self.assertEqual(builds(),dict(schema_version=1,games={'570':'1'}))
                self.assertEqual(sorted(reads),['appmanifest_480.acf','appmanifest_570.acf'])
                reads.clear()
                # Second tick, nothing changed: no manifest or discovery work.
                self.assertEqual(builds(),dict(schema_version=1,games={'570':'1'}))
                self.assertEqual(reads,[]);self.assertEqual(len(scans),1)
                # A changed manifest (different size) and a new one are picked up alone.
                (apps/'appmanifest_570.acf').write_text(manifest(570,12))
                (apps/'appmanifest_10.acf').write_text(manifest(10,3))
                self.assertEqual(builds(),dict(schema_version=1,games={'570':'12','10':'3'}))
                self.assertEqual(sorted(reads),['appmanifest_10.acf','appmanifest_570.acf'])
                reads.clear()
                # A removed manifest leaves the result and the cache.
                (apps/'appmanifest_10.acf').unlink()
                self.assertEqual(builds(),dict(schema_version=1,games={'570':'12'}))
                self.assertEqual(reads,[])
                self.assertNotIn(str(apps/'appmanifest_10.acf'),GUEST['builds'].__globals__['_CACHE']['manifests'])
                # libraryfolders.vdf changes re-run discovery; the module itself loads once.
                (apps/'libraryfolders.vdf').write_text((apps/'libraryfolders.vdf').read_text()+'\n')
                builds()
                self.assertEqual(len(scans),2);self.assertEqual(len(loads),1)

    def test_only_steam_recordings_are_exported_for_sharing(self):
        allowed=GUEST['share_allowed']
        on=dict(share_decided=True,share_default=True,sharing={'epic-Sugar':True,'gog-5':True})
        self.assertTrue(allowed(on,'570'))
        for app in ('480','4294967296','epic-Sugar','gog-5','amazon-x','exe-'+'a'*64):self.assertFalse(allowed(on,app),app)
        self.assertFalse(allowed(dict(share_default=True,sharing={'570':False}),'570'))
        self.assertTrue(allowed(dict(share_decided=True,share_default=False,sharing={'570':True}),'570'))
        self.assertFalse(allowed(dict(share_default=True,sharing={'570':True}),'570'))
        self.assertFalse(allowed({},'570'))

    def test_store_titles_publish_builds_and_match_jobs_by_title_id(self):
        keys=runpy.run_path(str(ROOT/'guest/runtime/portwyn-title-key'))
        heroic=dict(installed_games=lambda home,valid:[
            dict(store='epic',app='Sugar',installed=True,build='1.0.3+CL-12'),
            dict(store='gog',app='5',installed=True,build='bad build'),
            dict(store='amazon',app='x',installed=False,build='1')])
        with tempfile.TemporaryDirectory() as t, self.fresh_cache():
            g=GUEST['builds'].__globals__
            g['_CACHE']['keys']=(keys,[heroic])
            with mock.patch.dict(g,steam_libraries=lambda home:[]):
                current=GUEST['builds']()
            self.assertEqual(current,dict(schema_version=2,titles={'epic-Sugar':'1.0.3+CL-12'}))
            self.assertEqual(GUEST['title_builds'](dict(schema_version=1,games={'570':'9'})),{'steam-570':'9'})
            routes=Path(t)/'routes.json'
            routes.write_text(json.dumps(dict(profiles={},titles={'epic-Sugar':{'profiles':{'PORTWYN_API_D3D12_PROFILE':'vkd3d-proton-kosmickrisp'}}})))
            jobs=Path(t)/'jobs';jobs.mkdir()
            def job(**fields):
                value=dict(package='a'*64,build_id='1.0.3+CL-12',route='vkd3d-proton-kosmickrisp',profile='b'*64,**fields)
                (jobs/('a'*64+'.json')).write_text(json.dumps(value))
                g['_CACHE']['records'].clear()
                return GUEST['job'](jobs/('a'*64+'.json'),current)
            with mock.patch.dict(g,SETTINGS=routes,INPUT=Path(t)/'none'):
                # Reaching the recording means identity, build and route matched.
                with self.assertRaises(OSError):job(schema_version=2,title_id='epic-Sugar')
                with self.assertRaises(LookupError):job(schema_version=2,title_id='epic-Other')
                for bad in (dict(schema_version=2,title_id='exe-'+'c'*64),dict(schema_version=1,title_id='epic-Sugar'),
                            dict(schema_version=2,steam_app_id=570),dict(schema_version=2,title_id='steam-480')):
                    with self.assertRaises(ValueError):job(**bad)

    def test_unchanged_session_records_are_not_reread(self):
        import os,time
        reads=[]
        real=GUEST['read']
        def read(path,maximum=65536):
            reads.append(path.name);return real(path,maximum)
        def record(path,**fields):
            temporary=path.with_name('.'+path.name+'.tmp')
            temporary.write_text(json.dumps(dict(schema_version=1,**fields)));os.replace(temporary,path)
        with tempfile.TemporaryDirectory() as t, self.fresh_cache():
            sessions=Path(t)/'sessions';sessions.mkdir()
            now=time.time()
            record(sessions/('a'*32+'.json'),started_unix_seconds=now,status='clean_exit')
            record(sessions/('b'*32+'.json'),started_unix_seconds=1,game_exited=False)
            (sessions/('a'*32+'.1.0.present.json')).write_text('{"schema_version":1}')
            with mock.patch.dict(GUEST['active_game'].__globals__,SESSIONS=sessions,read=read):
                active=GUEST['active_game']
                self.assertFalse(active())
                self.assertEqual(sorted(reads),['a'*32+'.json','b'*32+'.json'])
                reads.clear()
                self.assertFalse(active());self.assertEqual(reads,[])
                # A new current-boot record is the only file read.
                record(sessions/('c'*32+'.json'),started_unix_seconds=now,game_exited=False)
                self.assertTrue(active());self.assertEqual(reads,['c'*32+'.json'])
                reads.clear()
                self.assertTrue(active());self.assertEqual(reads,[])
                # Present snapshots churn during play but are never parsed.
                (sessions/('c'*32+'.2.0.present.json')).write_text('{"schema_version":1}')
                self.assertTrue(active());self.assertEqual(reads,[])
                # The writer's atomic replace marks the exit.
                record(sessions/('c'*32+'.json'),started_unix_seconds=now,game_exited=True)
                self.assertFalse(active());self.assertEqual(reads,['c'*32+'.json'])
                reads.clear()
                # In-place edits do not move the directory; the periodic recheck still finds them.
                path=sessions/('a'*32+'.json')
                path.write_text(json.dumps(dict(schema_version=1,started_unix_seconds=now))+' ')
                self.assertFalse(active());self.assertEqual(reads,[])
                with mock.patch.dict(GUEST['active_game'].__globals__,RECHECK_SECONDS=0):
                    self.assertTrue(active());self.assertEqual(reads,['a'*32+'.json'])
                # Malformed records are inactive, never fatal to the service.
                record(sessions/('d'*32+'.json'));(sessions/('d'*32+'.json')).write_text('[1]')
                path.unlink()
                self.assertFalse(active())
            with mock.patch.dict(GUEST['active_game'].__globals__,SESSIONS=Path(t)/'missing'):
                self.assertFalse(GUEST['active_game']())

    def test_handoffs_and_inputs_are_reused_until_they_change(self):
        writes=[];real=GUEST['write']
        def write(path,value):
            writes.append(path.name);real(path,value)
        with tempfile.TemporaryDirectory() as t, self.fresh_cache():
            root=Path(t)
            with mock.patch.dict(GUEST['publish'].__globals__,ROOT=root,write=write):
                publish=GUEST['publish']
                publish('builds.json',dict(games={}));publish('builds.json',dict(games={}))
                self.assertEqual(writes,['builds.json'])
                publish('builds.json',dict(games={'570':'1'}))
                self.assertEqual(json.loads((root/'builds.json').read_text()),dict(games={'570':'1'}))
                with mock.patch.dict(GUEST['publish'].__globals__,RECHECK_SECONDS=0):
                    publish('builds.json',dict(games={'570':'1'}))
                self.assertEqual(writes,['builds.json']*3)
            preferences=root/'preferences.json';preferences.write_text('{"download":true}')
            calls=[];real_read=GUEST['read']
            def read(path,maximum=65536):
                calls.append(path.name);return real_read(path,maximum)
            with mock.patch.dict(GUEST['enabled'].__globals__,INPUT=root,read=read):
                self.assertTrue(GUEST['enabled']());self.assertTrue(GUEST['enabled']())
                self.assertEqual(calls,['preferences.json'])
                preferences.write_text('{"download":false}')
                self.assertFalse(GUEST['enabled']());self.assertEqual(len(calls),2)
            log=root/'connection.log'
            log.write_text("[2026-11-03 12:00:00] RecvMsgClientLogOnResponse() : 'OK'\n")
            with mock.patch.dict(GUEST['steam_signed_in_cached'].__globals__,steam_signed_in=mock.Mock(wraps=GUEST['steam_signed_in'])) as names:
                cached=GUEST['steam_signed_in_cached']
                self.assertIs(cached(log,0),True);self.assertIs(cached(log,0),True)
                self.assertEqual(names['steam_signed_in'].call_count,1)
                with log.open('a') as f:f.write("[2026-11-03 12:00:01] RecvMsgClientLogOnResponse() : 'Invalid Password'\n")
                self.assertIs(cached(log,0),False);self.assertEqual(names['steam_signed_in'].call_count,2)

    def test_poll_interval_backs_off_unless_a_replay_could_need_stopping(self):
        step=GUEST['next_interval']
        interval=2;seen=[]
        for _ in range(5):interval=step(interval,False,False);seen.append(interval)
        self.assertEqual(seen,[4,8,15,15,15])
        self.assertEqual(step(15,True,False),2)
        self.assertEqual(step(15,False,True),2)

    def drive(self,root,ticks,**fakes):
        """Runs the worker's own loop; ticks[i] is what happens before check i+1."""
        import os,subprocess,types
        started=[];step=iter(ticks)
        class Done(Exception):pass
        def popen(command,**options):
            process=subprocess.Popen(['sleep','60'],start_new_session=True);started.append((command,options['env'],process))
            return process
        def sleep(_):
            action=next(step,None)
            if action is None:raise Done
            action(started)
        clock=types.SimpleNamespace(time=time.time,monotonic=time.monotonic,sleep=sleep)
        g=GUEST['serve'].__globals__
        process=types.SimpleNamespace(**{k:getattr(subprocess,k) for k in ('DEVNULL','STDOUT','TimeoutExpired','SubprocessError')},Popen=popen)
        defaults=dict(ROOT=root/'out',INPUT=root/'in',SETTINGS=root/'routes.json',SESSIONS=root/'sessions',TOOL=ROOT/'guest/runtime',
                      oom_count=lambda:0,builds=lambda:dict(schema_version=1,games={'570':'1','440':'1','10':'1'}),
                      export_shares=lambda *_:None,time=clock,subprocess=process)
        try:
            with self.fresh_cache(),mock.patch.dict(g,defaults|fakes),mock.patch.object(Path,'home',return_value=root):
                with self.assertRaises(Done):GUEST['serve']()
        finally:
            for _,_,child in started:
                if child.poll() is None:os.killpg(child.pid,9)
                child.wait()
        return started

    def test_a_game_ends_the_replay_and_the_job_runs_again_after_it(self):
        game=[False];seen=[]
        value=dict(package='a'*64,title_id='steam-570',build_id='1',route='dxvk-kosmickrisp')
        with tempfile.TemporaryDirectory() as t:
            root=Path(t);(root/'in/jobs').mkdir(parents=True);(root/('in/jobs/'+'a'*64+'.json')).write_text('{}')
            tools=dict(clear_device_capture=lambda env:None,exact_replayer=lambda env:'exact')
            def play(started):game[0]=True;seen.append(started[-1][2].poll())
            def during(started):seen.append(started[-1][2].poll())
            def leave(started):game[0]=False;during(started)
            started=self.drive(root,[play,during,leave,during],active_game=lambda:game[0],enabled=lambda:True,
                               route_matches=lambda *_:True,job=lambda path,current:(value,root,tools))
            self.assertEqual(seen,[None,-15,-15,None])
            self.assertEqual(len(started),2)
            self.assertFalse((root/'out/results').exists())

    def own_games(self,root,**idle):
        import os
        store=root/'.cache'/'portwyn/shaders/v1';(store/'routes').mkdir(parents=True)
        now=time.time()
        # 480 isn't installed and 10 has no recordings.
        for title,age in (('steam-570',900),('steam-440',300),('steam-480',200),('steam-10',250)):
            if title!='steam-10':(store/title/'kosmickrisp/recordings').mkdir(parents=True)
            receipt=store/'routes'/(title+'.json');receipt.write_text('{"lane":"kosmickrisp"}');os.utime(receipt,(now-age,now-age))
        os.utime(store/'routes',(now-200,now-200))
        (root/'in').mkdir();self.word(root,**idle)
        (root/'routes.json').write_text(json.dumps(dict(titles={},compilation_defaults=dict(faster_shader_preparation=True))))
        return store

    def word(self,root,**idle):
        import os
        path=root/'in/idle.json';temporary=path.with_suffix('.new')
        temporary.write_text(json.dumps(dict(dict(schema_version=1,checked=int(time.time()),allowed=True,driver='d'*64,shaders={}),**idle)))
        os.replace(temporary,path)

    def test_own_recordings_are_prepared_once_per_driver_newest_game_first(self):
        import os
        def end(started):os.killpg(started[-1][2].pid,9);started[-1][2].wait()
        with tempfile.TemporaryDirectory() as t:
            root=Path(t);store=self.own_games(root)
            started=self.drive(root,[end,lambda _:None,end]+[lambda _:None]*3,active_game=lambda:False)
            self.assertEqual([c[-2:] for c,_,_ in started],[['prepare','440'],['prepare','570']])
            self.assertIn(started[0][1]['PORTWYN_PREPARED_SHADER_THREADS'],'1234')
            marker=json.loads((store/'steam-440/kosmickrisp/prepared.json').read_text())
            self.assertEqual(marker,dict(schema_version=1,driver='d'*64,complete=False))
            self.assertEqual(self.drive(root,[lambda _:None]*3,active_game=lambda:False),[])
            # A launch replayed new recordings: that game once more.
            (store/'steam-570/kosmickrisp/replayed.json').write_text('{}')
            started=self.drive(root,[end]+[lambda _:None]*3,active_game=lambda:False)
            self.assertEqual([c[-1] for c,_,_ in started],['570'])
            # Its next launch had nothing to replay, but the play left a recording.
            (store/'steam-570/kosmickrisp/recordings/capture-new').mkdir()
            started=self.drive(root,[end]+[lambda _:None]*3,active_game=lambda:False)
            self.assertEqual([c[-1] for c,_,_ in started],['570'])
            # An update brings another compiler: both again.
            self.word(root,driver='e'*64)
            started=self.drive(root,[end,lambda _:None,end,lambda _:None],active_game=lambda:False)
            self.assertEqual([c[-1] for c,_,_ in started],['440','570'])

    def test_own_recordings_wait_for_power_and_stop_for_a_launch(self):
        import os
        for idle in (dict(allowed=False),dict(checked=int(time.time())-400),dict(driver='x'),dict(schema_version=2)):
            with self.subTest(idle=idle),tempfile.TemporaryDirectory() as t:
                self.own_games(Path(t),**idle)
                self.assertEqual(self.drive(Path(t),[lambda _:None]*3,active_game=lambda:False),[])
        for stop in ('battery','launch','setting'):
            with self.subTest(stop=stop),tempfile.TemporaryDirectory() as t:
                root=Path(t);store=self.own_games(root)
                def change(started):
                    self.assertIsNone(started[-1][2].poll())
                    if stop=='battery':self.word(root,allowed=False)
                    elif stop=='setting':(root/'routes.json').write_text('{"titles":{},"compilation_defaults":{}}')
                    # proton-run writes this before it prepares shaders itself; no session record yet.
                    else:(store/'routes/steam-10.json.tmp').write_text('');os.replace(store/'routes/steam-10.json.tmp',store/'routes/steam-10.json')
                started=self.drive(root,[change]+[lambda _:None]*3,active_game=lambda:False)
                self.assertEqual(len(started),1);self.assertEqual(started[0][2].returncode,-15)
                self.assertFalse((store/'steam-440/kosmickrisp/prepared.json').exists())

    def test_running_vm_blocks_before_source_is_inspected(self):
        with mock.patch.object(shader_prepare,'vms',return_value='123 unowned VM'):
            with self.assertRaisesRegex(ValueError,'VM is running'):
                shader_prepare.preflight(Path('/does-not-exist'),Path('/also-does-not-exist'))

    def test_quarantine_is_scanned_bound_and_never_published(self):
        with tempfile.TemporaryDirectory() as t:
            root=Path(t);source=root/'input.upload'
            profile=dict(origin='portwyn-vkCreateDevice-capture-v2',synthetic=False,application={'name':'fixture.exe'})
            bodies=[json.dumps(profile).encode(),json.dumps(dict(origin='portwyn-fossilize-device-capture-v1',closed=True)).encode()]
            payload=b'{}'
            bodies.append(b'\x81FOSSILIZEDB\0\0\0\x06'+b'0'*40+struct.pack('<4I',len(payload),1,0,len(payload))+payload)
            files=[dict(path=n,size=len(b),sha256=hashlib.sha256(b).hexdigest()) for n,b in zip(('profile.json','complete.json','recording.foz'),bodies)]
            metadata=dict(schema_version=1,steam_app_id=570,build_id='123',route='dxvk-kosmickrisp',profile_sha256=files[0]['sha256'],files=files)
            def write():
                header=json.dumps(metadata).encode();source.write_bytes(b'PWYSUPL1'+struct.pack('<I',len(header))+header+b''.join(bodies))
            write();target=root/'imported'
            shader_packages.import_upload(source,target)
            self.assertTrue(json.loads((target/'quarantine.json').read_bytes())['needs_guest_rebuild'])
            metadata['files'][2]['path']='../../bad';write()
            with self.assertRaises(ValueError):shader_packages.import_upload(source,root/'bad')
            self.assertFalse((root/'bad').exists())

if __name__=='__main__':unittest.main()
