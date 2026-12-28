
import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import importlib.machinery
import importlib.util
import contextlib
import io
import os
import re
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[3]
loader = importlib.machinery.SourceFileLoader('audio_session_fixture', str(ROOT / 'guest/runtime/portwyn-audio-session'))
spec = importlib.util.spec_from_loader(loader.name, loader)
audio = importlib.util.module_from_spec(spec)
loader.exec_module(audio)


class AudioSessionTests(unittest.TestCase):
    def test_supervisor_restarts_with_backoff_and_stops_on_term(self):
        with tempfile.TemporaryDirectory() as temporary:
            clock = [0.0]
            handlers = {}
            attempts = []

            def run(_runtime, stopping):
                self.assertFalse(stopping())
                attempts.append(clock[0])
                if len(attempts) == 5:
                    handlers[audio.signal.SIGTERM](None, None)
                    return
                raise RuntimeError('pipewire:exit=-9')

            with (patch.object(audio.signal, 'signal', side_effect=lambda sig, fn: handlers.update({sig: fn})),
                  patch.object(audio, 'run_audio_stack', side_effect=run),
                  patch.object(audio.time, 'monotonic', side_effect=lambda: clock[0]),
                  patch.object(audio.time, 'sleep', side_effect=lambda seconds: clock.__setitem__(0, clock[0] + seconds)),
                  contextlib.redirect_stderr(io.StringIO()) as output):
                audio.serve(Path(temporary))
            self.assertEqual(len(attempts), 5)
            self.assertEqual(output.getvalue().count('PORTWYN_AUDIO_SERVER_DEGRADED:'), 4)
            for actual, expected in zip(attempts, (0, 1, 3, 7, 15)):
                self.assertAlmostEqual(actual, expected, delta=0.8)

    def test_the_runtime_folder_is_the_players_own_and_private(self):
        with tempfile.TemporaryDirectory() as temporary:
            runtime = Path(temporary) / 'runtime'
            with patch.dict(os.environ, XDG_RUNTIME_DIR=str(runtime)):
                self.assertEqual(audio.check_runtime(), runtime)
                runtime.chmod(0o755)
                audio.check_runtime()
                self.assertEqual(runtime.stat().st_mode & 0o777, 0o700)
                with patch.object(audio.os, 'getuid', return_value=os.getuid() + 1), \
                        self.assertRaisesRegex(ValueError, 'runtime-directory-owner'):
                    audio.check_runtime()
            link = Path(temporary) / 'link'
            link.symlink_to(runtime)
            with patch.dict(os.environ, XDG_RUNTIME_DIR=str(link)), self.assertRaises(ValueError):
                audio.check_runtime()

    def test_only_the_labwc_clients_wait_for_the_shared_session(self):
        source = (ROOT / 'guest/runtime/audio-session').read_text()
        autostart = (ROOT / 'guest/runtime/labwc-autostart').read_text()
        wait = autostart.index('wait_for_audio_session')
        self.assertLess(wait, autostart.index('/usr/local/bin/'))
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / 'audio').write_text('#!/bin/sh\ntest "$1" != --check-runtime || exit 0\necho x >> "$0.starts"\n'
                                        'sleep 0.3\ntest -z "$FAIL" || exit 1\n: > "$XDG_RUNTIME_DIR/portwyn-audio.ready"\nsleep 1\n')
            (root / 'audio').chmod(0o755)
            helper = root / 'audio-session'
            helper.write_text(source.replace('/usr/local/bin/portwyn-audio-session', str(root / 'audio')))
            script = (f'. {helper}\ntest ! -e "$XDG_RUNTIME_DIR/portwyn-audio.ready" || exit 3\n'
                      f'PORTWYN_AUDIO_SESSION_PID=$audio_session_pid sh -euc \''
                      f'. {helper}; wait_for_audio_session "$PORTWYN_AUDIO_SESSION_PID"\'\n'
                      'wait_for_audio_session ""\ntest -e "$XDG_RUNTIME_DIR/portwyn-audio.ready"')
            for fail in ('', '1'):
                (root / 'audio.starts').unlink(missing_ok=True)
                result = subprocess.run(['sh', '-c', script], capture_output=True, text=True, timeout=20,
                                        env=dict(PATH=os.environ['PATH'], XDG_RUNTIME_DIR=temporary, FAIL=fail))
                self.assertEqual(result.returncode, 1 if fail else 0, result.stderr)
                self.assertEqual('PORTWYN_AUDIO_SERVER_FAILED' in result.stderr, bool(fail))
                self.assertEqual((root / 'audio.starts').read_text(), 'x\n')

    def setUp(self):
        self.environment = patch.object(audio, 'pipewire_environment', return_value=({}, 'portwyn-output'))
        self.environment.start()
        self.addCleanup(self.environment.stop)
        self.core_wait = patch.object(audio, 'wait_pipewire_core')
        self.core_wait.start()
        self.addCleanup(self.core_wait.stop)

    def test_peers_wait_for_a_live_native_core(self):
        self.core_wait.stop()
        child = Mock()
        child.poll.return_value = None
        with (patch.object(audio, 'query', side_effect=['', 'core']) as query,
              patch.object(audio.time, 'sleep') as sleep):
            audio.wait_pipewire_core(child, lambda: False)
        self.assertEqual(query.call_count, 2)
        query.assert_called_with('/usr/bin/pw-cli', 'info', '0')
        sleep.assert_called_once()
        child.poll.return_value = 1
        child.returncode = 1
        with self.assertRaisesRegex(RuntimeError, 'pipewire:exit=1'):
            audio.wait_pipewire_core(child, lambda: False)

    def test_audio_off_uses_explicit_silent_config_and_keeps_installed_files(self):
        self.environment.stop()
        with tempfile.TemporaryDirectory() as temporary:
            runtime = Path(temporary)
            base = runtime / 'vendor.conf'
            base.write_text('context.properties = { core.daemon = true }\n')
            sink = ROOT / 'guest/runtime/pipewire-portwyn.conf'
            original = sink.read_bytes()
            device = runtime / 'pcm'
            env, name = audio.pipewire_environment(runtime, device=device, base_config=base, sink_config=sink)
            self.assertEqual(name, 'portwyn-silent')
            config_dir = Path(env['PIPEWIRE_CONFIG_DIR'])
            self.assertEqual((config_dir / 'pipewire.conf').read_text(), base.read_text())
            config = (config_dir / 'pipewire.conf.d/90-portwyn.conf').read_text()
            self.assertIn('support.null-audio-sink', config)
            self.assertIn('node.name = portwyn-silent', config)
            self.assertNotIn('api.alsa.pcm.sink', config)
            self.assertEqual(sink.read_bytes(), original)
            device.touch()
            with patch.dict(os.environ, {}, clear=True):
                env, name = audio.pipewire_environment(runtime, device=device)
            self.assertEqual((env, name), ({}, 'portwyn-output'))

    def test_the_default_recording_device_is_silence_not_the_game(self):
        self.environment.stop()
        installed = (ROOT / 'guest/runtime/pipewire-portwyn.conf').read_text()
        with tempfile.TemporaryDirectory() as temporary:
            runtime = Path(temporary)
            (runtime / 'vendor.conf').write_text('')
            audio.pipewire_environment(
                runtime, device=runtime / 'pcm', base_config=runtime / 'vendor.conf',
                sink_config=ROOT / 'guest/runtime/pipewire-portwyn.conf')
            silent = (runtime / 'portwyn-pipewire-silent/pipewire.conf.d/90-portwyn.conf').read_text()
        for config in (installed, silent):
            nodes = [dict(re.findall(r'^ +([a-z.-]+) = (\S+|".*")$', node, re.M))
                     for node in config.split('factory = adapter')[1:]]
            sources = [node for node in nodes if node['media.class'].startswith('Audio/Source')]
            self.assertEqual([node['factory.name'] for node in sources], ['support.null-audio-sink'])
            # WirePlumber falls back to a sink's monitor, priority 1000 or so.
            self.assertGreater(int(sources[0]['priority.session']), 1500)
            self.assertEqual(sum(node['media.class'] == 'Audio/Sink' for node in nodes), 1)

    def test_runtime_directory_is_private_and_symlink_is_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            runtime = Path(temporary) / 'run'
            with patch.dict(os.environ, XDG_RUNTIME_DIR=str(runtime)):
                self.assertEqual(audio.check_runtime(), runtime)
                self.assertEqual(runtime.stat().st_mode & 0o777, 0o700)
            link = Path(temporary) / 'link'
            link.symlink_to(runtime)
            with patch.dict(os.environ, XDG_RUNTIME_DIR=str(link)), self.assertRaises(ValueError):
                audio.check_runtime()

    def test_prime_targets_the_selected_sink_with_silence(self):
        with patch.object(audio.subprocess, 'run', return_value=Mock(returncode=0)) as run:
            self.assertTrue(audio.prime_mixer('portwyn-silent'))
            self.assertIn('--device=portwyn-silent', run.call_args.args[0])
            self.assertEqual(run.call_args.kwargs['input'], bytes(16384))
            run.return_value.returncode = 1
            self.assertFalse(audio.prime_mixer('portwyn-output'))
            for error in (OSError(), subprocess.TimeoutExpired('paplay', 2)):
                run.side_effect = error
                self.assertFalse(audio.prime_mixer('portwyn-output'))

    def test_failed_prime_retries_before_ready_without_restarting_peers(self):
        with tempfile.TemporaryDirectory() as temporary:
            runtime = Path(temporary)
            ready = runtime / 'portwyn-audio.ready'
            clock = [0.0]
            attempts = []
            child = Mock()
            child.poll.return_value = None

            def prime(sink):
                self.assertEqual(sink, 'portwyn-output')
                self.assertFalse(ready.exists())
                attempts.append(clock[0])
                return len(attempts) == 2

            with (patch.dict(os.environ, XDG_CACHE_HOME=temporary),
                  patch.object(audio.subprocess, 'Popen', return_value=child) as spawn,
                  patch.object(audio, 'prime_mixer', side_effect=prime),
                  patch.object(audio, 'query', side_effect=lambda *args: 'portwyn-output' if 'pactl' in args[0] else 'node.name = "portwyn-output"'),
                  patch.object(audio.time, 'monotonic', side_effect=lambda: clock[0]),
                  patch.object(audio.time, 'sleep', side_effect=lambda seconds: clock.__setitem__(0, clock[0] + seconds)),
                  contextlib.redirect_stdout(io.StringIO()) as output):
                audio.run_audio_stack(runtime, lambda: clock[0] > 6)
            self.assertEqual(spawn.call_count, 3)
            self.assertEqual(len(attempts), 2)
            self.assertGreaterEqual(attempts[1] - attempts[0], 2)
            self.assertEqual(output.getvalue().count('PORTWYN_AUDIO_SERVER_READY:'), 1)

    def test_each_daemon_restarts_without_stopping_healthy_peers(self):
        for failed, name in enumerate(('pipewire', 'wireplumber', 'pipewire-pulse')):
            self.check_peer_restart(failed, name)

    def check_peer_restart(self, failed, name):
        with self.subTest(name=name), tempfile.TemporaryDirectory() as temporary:
            runtime = Path(temporary)
            ready = runtime / 'portwyn-audio.ready'
            clock = [0.0]
            children = [Mock(), Mock(), Mock(), Mock()]
            for child in children:
                child.poll.return_value = None
            children[failed].poll.side_effect = [None, 7]
            children[failed].returncode = 7
            calls = []

            def spawn(args, **kwargs):
                if len(calls) == 3:
                    self.assertFalse(ready.exists())
                    for index, peer in enumerate(children[:3]):
                        if index != failed:
                            peer.terminate.assert_not_called()
                calls.append(args)
                return children[len(calls) - 1]

            with (patch.dict(os.environ, XDG_CACHE_HOME=temporary),
                  patch.object(audio.subprocess, 'Popen', side_effect=spawn),
                  patch.object(audio, 'prime_mixer', return_value=True) as prime,
                  patch.object(audio, 'query', side_effect=lambda *args: 'portwyn-output' if 'pactl' in args[0] else 'node.name = "portwyn-output"'),
                  patch.object(audio.time, 'monotonic', side_effect=lambda: clock[0]),
                  patch.object(audio.time, 'sleep', side_effect=lambda seconds: clock.__setitem__(0, clock[0] + seconds)),
                  contextlib.redirect_stdout(io.StringIO()) as output):
                audio.run_audio_stack(runtime, lambda: clock[0] > 5 or (len(calls) == 4 and ready.exists()))
            self.assertEqual(prime.call_count, 2 if name == 'pipewire' else 1)
            self.assertEqual(output.getvalue().count('PORTWYN_AUDIO_SERVER_READY:'), 2)
            self.assertEqual(calls[-1], [f'/usr/bin/{name}'])
            self.assertIn(f'{name}:exit=7:retry=1', output.getvalue())
            self.assertFalse(ready.exists())
            children[failed].terminate.assert_not_called()
            children[failed].wait.assert_called_once()

    def test_dummy_sink_never_announces_ready(self):
        with tempfile.TemporaryDirectory() as temporary:
            runtime = Path(temporary)
            child = Mock()
            child.poll.return_value = None
            clock = [0.0]
            with (patch.dict(os.environ, XDG_CACHE_HOME=temporary),
                  patch.object(audio.signal, 'signal'),
                  patch.object(audio.subprocess, 'Popen', return_value=child),
                  patch.object(audio, 'query', return_value='auto_null'),
                  patch.object(audio.time, 'monotonic', side_effect=lambda: clock[0]),
                  patch.object(audio.time, 'sleep', side_effect=lambda seconds: clock.__setitem__(0, clock[0] + seconds)),
                  contextlib.redirect_stdout(io.StringIO()) as output):
                audio.run_audio_stack(runtime, lambda: clock[0] >= 12)
            self.assertFalse((runtime / 'portwyn-audio.ready').exists())
            self.assertIn('sink-or-pulse-unavailable', output.getvalue())
