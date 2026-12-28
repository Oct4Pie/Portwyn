#!/usr/bin/env python3
"""Qualify an already-running diagnostic Steam client, without login or restart.

Requires guest-loopback CEF debugging and LD_DEBUG=libs,versions at launch.
Only the public Dota 2 store target is navigated, then restored. The same
original fixture page runs after a real local diagnostic-button gesture.
Ordinary Steam launches aren't changed or given a debugging listener.
"""
import argparse
import functools
import hashlib
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import sys
import threading
import time
import urllib.request
from urllib.parse import urlsplit
sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
try:
    from tools.media.media_progress import progress
except ImportError:  # flat beside them in the guest's /opt/portwyn/media
    from media_progress import progress

PUBLIC_TARGET = 'https://store.steampowered.com/app/570/'
AV1_CONTROL_SHA256 = '90acbc914242a221a6312071fc536875b35507913d999f33b19ff67fdbb083f3'
# Guest loopback only; never a network host.
LOOPBACK, LOOPBACK_NAME = '127.0.0.1', 'localhost'


def local_debugger_url(url, port):
    parsed = urlsplit(url)
    if (parsed.scheme != 'ws' or parsed.hostname not in ('127.0.0.1', 'localhost', '::1')
            or parsed.port != port or parsed.username or parsed.password or parsed.query or parsed.fragment
            or not parsed.path.startswith('/devtools/page/')):
        raise ValueError('Steam CDP must be a guest-loopback page target')
    return url


def av1_control(path):
    """Serve the same synthetic 180-frame input used with VideoToolbox."""
    with path.open('rb') as f:
        data = f.read(8 * 1024**2 + 1)
    if hashlib.sha256(data).hexdigest() != AV1_CONTROL_SHA256:
        raise ValueError('expected the pinned 1080p60 AV1 fixture')
    return data


def av1_control_observed(data, report):
    """Require full playback accounting. A platform decoder alone can't prove hardware use."""
    if data.get('diagnosticOnly') != 'av1-control' or len(data.get('rows', [])) != 1:
        return False
    row = data['rows'][0]
    dropped = row.get('droppedVideoFrames')
    return (row.get('passed') and row.get('ended') and row.get('changed')
            and row.get('file') == 'motion.mp4' and row.get('width') == 1920 and row.get('height') == 1080
            and row.get('totalVideoFrames') == 180 and type(dropped) is int and 0 <= dropped < 180
            and report['files'].get('motion.mp4', {}).get('status') == 'observed')


class VideoDecoders:
    """Collect player properties for the local file fixtures only.

    CEF batches properties separately from events. Match by player ID, never
    by the order players start or finish. Discard URLs and unrelated values.
    """
    def __init__(self, page, cases):
        self.page = page
        self.files = {page.rsplit('/', 1)[0] + '/' + row['file']: row['file']
                      for row in cases if row.get('video')}
        self.players = {}

    def observe(self, response):
        method = response.get('method')
        if method not in ('Media.playerEventsAdded', 'Media.playerPropertiesChanged'):
            return
        params = response['params']
        player = self.players.setdefault(params['playerId'], {})
        for event in params.get('events', []):
            try:
                entry = json.loads(event['value'])
            except (TypeError, ValueError):
                continue
            if isinstance(entry, dict) and entry.get('event') == 'kLoad':
                player.setdefault('files', set()).add(self.files.get(entry.get('url')))
        for prop in params.get('properties', []):
            key, value = prop['name'], prop['value']
            if key == 'kFrameUrl':
                player.setdefault('local', set()).add(value == self.page)
            elif key == 'kVideoDecoderName':
                name = value if re.fullmatch(r'[A-Za-z0-9_]{1,64}Decoder', value) else None
                player.setdefault('names', set()).add(name)
            elif key == 'kIsPlatformVideoDecoder':
                flag = {'true': True, 'false': False}.get(value)
                player.setdefault('platform', set()).add(flag)

    def report(self, rows):
        result = {}
        for row in rows:
            name = row['file']
            if name not in self.files.values():
                continue
            matches = [p for p in self.players.values() if name in p.get('files', ())]
            if not row.get('passed') or not row.get('ended') or not row.get('changed'):
                result[name] = {'status': 'playback-failed'}
            elif not matches:
                result[name] = {'status': 'unobserved'}
            elif (len(matches) != 1 or matches[0]['files'] != {name}
                  or matches[0].get('local') != {True}):
                result[name] = {'status': 'unattributed'}
            else:
                p = matches[0]
                names = p.get('names', set())
                flags = p.get('platform', set())
                if len(names) > 1 or len(flags) > 1:
                    result[name] = {'status': 'changed'}
                elif not names or None in names or not flags or None in flags:
                    result[name] = {'status': 'incomplete'}
                else:
                    result[name] = dict(status='observed', decoder=next(iter(names)),
                                        platform=next(iter(flags)))
        return result


class ChromiumProtocol:
    """The existing acceptance adapter, using a pinned local Python module."""
    def __init__(self, url, port):
        sys.path.insert(0, str(Path(__file__).resolve().parent / 'vendor'))
        import websocket
        self.socket = websocket.create_connection(local_debugger_url(url, port),
            origin=f'http://{LOOPBACK_NAME}:{port}', timeout=45,
            http_no_proxy=['127.0.0.1', 'localhost', '::1'])
        self.sequence = 0
        self.media = None

    def command(self, method, params=None):
        self.sequence += 1
        self.socket.send(json.dumps(dict(id=self.sequence, method=method, params=params or {})))
        while True:
            response = json.loads(self.socket.recv())
            if self.media:
                self.media.observe(response)
            if response.get('id') == self.sequence:
                if 'error' in response:
                    if method == 'Media.enable' and response['error'].get('code') == -32601:
                        self.media = None
                        return
                    raise RuntimeError(response['error'])
                return response.get('result', {})

    def evaluate(self, expression):
        result = self.command('Runtime.evaluate', dict(expression=expression, returnByValue=True))
        if result.get('exceptionDetails'):
            raise RuntimeError(result['exceptionDetails'])
        return result['result'].get('value')


def loader_proof(steam, proc=Path('/proc')):
    """Read actual loader initializations from the diagnostic client's env."""
    prefixes = set()
    expected_executable = (steam / 'steamrtarm64/steam').resolve()
    for process in proc.glob('[0-9]*'):
        try:
            if (process / 'comm').read_text().strip() != 'steam':
                continue
            executable = (process / 'exe').resolve(strict=True)
            if executable != expected_executable:
                continue
            env = dict(part.split(b'=', 1) for part in (process / 'environ').read_bytes().split(b'\0') if b'=' in part)
            if b'libs' not in env.get(b'LD_DEBUG', b'').split(b',') or not env.get(b'LD_DEBUG_OUTPUT'):
                continue
            prefix = Path(os.fsdecode(env[b'LD_DEBUG_OUTPUT']))
            if not prefix.is_absolute() or prefix.parent.is_symlink():
                raise ValueError('unsafe diagnostic loader trace directory')
            prefixes.add(prefix)
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
    if not prefixes:
        raise RuntimeError('Start the owned diagnostic Steam client with LD_DEBUG=libs,versions and LD_DEBUG_OUTPUT')
    loaded, total = set(), 0
    for prefix in prefixes:
        for trace in prefix.parent.glob(prefix.name + '.*'):
            if trace.is_symlink() or not trace.is_file():
                raise ValueError('unsafe diagnostic loader trace')
            total += trace.stat().st_size
            if total > 64 * 1024**2:
                raise ValueError('diagnostic Steam loader traces exceed the 64 MiB bound')
            for line in trace.read_text(errors='replace').splitlines():
                match = re.search(r'calling init:\s*(/\S+)', line)
                if match and Path(match[1]).name.startswith(('libcef.', 'libavcodec.', 'libavformat.', 'libavutil.', 'libpulse.')):
                    loaded.add(Path(match[1]))
    expected_cef = (steam / 'steamrtarm64/libcef.so').resolve()
    if expected_cef not in {path.resolve() for path in loaded}:
        raise RuntimeError('the real client has no loader initialization for its CEF library')
    proof = []
    for path in sorted(loaded):
        with path.open('rb') as library:
            digest = hashlib.file_digest(library, 'sha256').hexdigest()
        proof.append(dict(path=str(path), sha256=digest, bytes=path.stat().st_size,
                          proof='LD_DEBUG calling init'))
    return proof


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--fixtures', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--steam', type=Path, required=True)
    parser.add_argument('--port', type=int, default=8080)
    parser.add_argument('--av1-control', type=Path,
                        help='only measure the pinned synthetic 1080p60 motion.mp4')
    args = parser.parse_args()
    if not 1 <= args.port <= 65535:
        raise ValueError('invalid Steam CDP port')
    motion = av1_control(args.av1_control) if args.av1_control else None
    args.output.mkdir(parents=True, exist_ok=True)
    if (args.output / 'results.json').exists():
        raise ValueError('a stale real-client matrix cannot qualify a new run')
    targets = json.load(urllib.request.urlopen(f'http://{LOOPBACK}:{args.port}/json', timeout=10))
    selected = [target for target in targets if target.get('type') == 'page' and target.get('url', '').startswith(PUBLIC_TARGET)]
    if len(selected) != 1:
        raise RuntimeError('Open the public Dota 2 store page in the owned diagnostic Steam client')
    original = selected[0]['url']
    page = ChromiumProtocol(selected[0]['webSocketDebuggerUrl'], args.port)
    complete = threading.Event()

    class Handler(SimpleHTTPRequestHandler):
        def log_message(self, *unused):
            pass

        def do_GET(self):
            path = urlsplit(self.path).path
            if path == '/probe.html':
                data = Path(__file__).with_name('media_browser_probe.html').read_bytes()
                mime = 'text/html; charset=utf-8'
            elif motion and path == '/motion.mp4':
                data, mime = motion, 'video/mp4'
            else:
                return super().do_GET()
            self.send_response(200)
            self.send_header('Content-Type', mime)
            self.send_header('Content-Length', str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_POST(self):
            if self.path not in ('/progress', '/result'):
                self.send_error(404)
                return
            size = int(self.headers.get('Content-Length', '0'))
            if not 0 < size < 2 * 1024**2:
                self.send_error(413)
                return
            data = json.loads(self.rfile.read(size))
            (args.output / ('results.json' if self.path == '/result' else 'progress.json')).write_text(json.dumps(data, indent=2) + '\n')
            if self.path == '/progress':
                progress(data.get('stage', 'unknown'))
            self.send_response(204)
            self.end_headers()
            if self.path == '/result':
                complete.set()

    server = ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Handler, directory=str(args.fixtures)))
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        url = f'http://{LOOPBACK}:{server.server_port}/probe.html?defer=1'
        if motion:
            url += '&only=av1-control'
        page.command('Page.navigate', dict(url=url))
        for unused in range(50):
            time.sleep(.1)
            try:
                box = page.evaluate("(()=>{const b=document.querySelector('#start-media-check');if(!b)return null;b.scrollIntoView({block:'center'});const r=b.getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2,url:location.href}})()")
                if box and box['url'] == url:
                    break
            except RuntimeError:
                pass
        else:
            raise RuntimeError('the real Steam client did not open the local fixture page')
        cases = ([dict(file='motion.mp4', video='av1')] if motion else
                 json.loads((args.fixtures / 'manifest.json').read_text())['cases'])
        page.media = VideoDecoders(url, cases)
        page.command('Media.enable')
        for event in ('mouseMoved', 'mousePressed', 'mouseReleased'):
            page.command('Input.dispatchMouseEvent', dict(type=event, x=box['x'], y=box['y'], button='left', clickCount=1))
        deadline = time.monotonic() + 300
        while not complete.wait(2):
            if time.monotonic() >= deadline:
                raise RuntimeError('the real Steam client did not return its complete media matrix')
            if page.media:
                # Drain queued events during the long matrix, on the socket's owning thread.
                page.evaluate('0')
        if page.media:
            page.command('Media.disable')
        data = json.loads((args.output / 'results.json').read_text())
        if 'Valve Steam Client' not in data.get('userAgent', ''):
            raise RuntimeError('the result is not from the real Steam application')
        proof = loader_proof(args.steam.resolve())
        report = dict(supported=page.media is not None,
                      files=page.media.report(data['rows']) if page.media else {})
        if motion:
            report['fixture_sha256'] = AV1_CONTROL_SHA256
        (args.output / 'video-decoders.json').write_text(json.dumps(report, indent=2) + '\n')
        (args.output / 'actual-loader-initializations.json').write_text(json.dumps(proof, indent=2) + '\n')
        if motion and not av1_control_observed(data, report):
            raise RuntimeError('AV1 control could not verify frame counts and decoder selection')
    finally:
        try:
            page.command('Page.navigate', dict(url=original))
        finally:
            page.socket.close()
            server.shutdown()
            server.server_close()
            thread.join(timeout=5)


if __name__ == '__main__':
    main()
