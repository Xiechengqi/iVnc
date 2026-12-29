"""One isolated iVnc instance, its browser, CDP, WebSocket and fixture server."""
import base64
import json
import os
from pathlib import Path
import queue
import secrets
import shlex
import signal
import socket
import struct
import subprocess
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

DIRECT_HTTP = urllib.request.build_opener(urllib.request.ProxyHandler({}))

W, H = 1280, 720
CHROME_FLAGS = [
    '--disable-background-networking', '--disable-component-update', '--disable-sync',
    '--disable-domain-reliability', '--no-proxy-server',
    '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1, EXCLUDE localhost',
]


def now():
    return time.monotonic()


def jwrite(path, obj):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + '.tmp')
    tmp.write_text(json.dumps(obj, ensure_ascii=False, indent=2))
    tmp.replace(path)


def free_port():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]


def waitfor(fn, seconds=5, desc='condition', dt=.01):
    end = now() + seconds
    while now() < end:
        value = fn()
        if value:
            return value
        time.sleep(dt)
    raise TimeoutError(desc)


def http_json(base, path, method='GET', body=None, auth=None, timeout=8, headers=None):
    h = {'content-type': 'application/json'}
    if auth:
        h['authorization'] = 'Basic ' + base64.b64encode(auth.encode()).decode()
    if headers:
        h.update(headers)
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(base + path, data=data, method=method, headers=h)
    try:
        with DIRECT_HTTP.open(req, timeout=timeout) as r:
            raw = r.read()
            try:
                return r.status, json.loads(raw or b'{}')
            except Exception:
                return r.status, raw.decode(errors='replace')
    except urllib.error.HTTPError as e:
        raw = e.read()
        try:
            value = json.loads(raw or b'{}')
        except Exception:
            value = raw.decode(errors='replace')
        return e.code, value


class WSError(Exception):
    pass


class WSClient:
    def __init__(self, url, headers=None, timeout=8):
        if not url.startswith('ws://'):
            raise ValueError('only ws:// is used inside the isolated instance')
        rest = url[5:]
        hostport, _, path = rest.partition('/')
        path = '/' + path
        host, port = hostport.rsplit(':', 1)
        self.sock = socket.create_connection((host, int(port)), timeout=timeout)
        self.sock.settimeout(timeout)
        key = base64.b64encode(os.urandom(16)).decode()
        handshake = (f'GET {path} HTTP/1.1\r\nHost: {hostport}\r\nUpgrade: websocket\r\n'
                     'Connection: Upgrade\r\n'
                     f'Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n')
        for k, v in (headers or {}).items():
            handshake += f'{k}: {v}\r\n'
        handshake += '\r\n'
        self.sock.sendall(handshake.encode())
        data = b''
        while b'\r\n\r\n' not in data:
            part = self.sock.recv(4096)
            if not part:
                raise WSError('EOF during handshake')
            data += part
            if len(data) > 65536:
                raise WSError('handshake too large')
        head, _, extra = data.partition(b'\r\n\r\n')
        self.status = int(head.split(b' ', 2)[1])
        if self.status != 101:
            self.sock.close()
            raise WSError('handshake status %s: %r' % (self.status, head[:300]))
        self.sock.settimeout(None)
        self.buf = bytearray(extra)
        self.lock = threading.Lock()
        self.closed = False

    def close(self):
        if self.closed:
            return
        self.closed = True
        try:
            self.send_frame(8, b'')
        except Exception:
            pass
        try:
            self.sock.close()
        except Exception:
            pass

    def send_frame(self, opcode, payload):
        if isinstance(payload, str):
            payload = payload.encode()
        n = len(payload)
        first = 0x80 | opcode
        if n < 126:
            head = bytes([first, 0x80 | n])
        elif n < 65536:
            head = bytes([first, 0x80 | 126]) + struct.pack('!H', n)
        else:
            head = bytes([first, 0x80 | 127]) + struct.pack('!Q', n)
        mask = os.urandom(4)
        enc = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        with self.lock:
            self.sock.sendall(head + mask + enc)

    def send_text(self, obj):
        self.send_frame(1, obj if isinstance(obj, str) else json.dumps(obj, separators=(',', ':')))

    def _need(self, n):
        while len(self.buf) < n:
            part = self.sock.recv(min(65536, max(4096, n - len(self.buf))))
            if not part:
                raise WSError('EOF')
            self.buf.extend(part)
        out = bytes(self.buf[:n])
        del self.buf[:n]
        return out

    def recv(self):
        fragments = []
        firstop = None
        while True:
            h = self._need(2)
            fin = h[0] & 0x80
            op = h[0] & 0xf
            n = h[1] & 0x7f
            if h[1] & 0x80:
                raise WSError('masked server frame')
            if n == 126:
                n = struct.unpack('!H', self._need(2))[0]
            elif n == 127:
                n = struct.unpack('!Q', self._need(8))[0]
            payload = self._need(n)
            if op == 9:
                self.send_frame(10, payload)
                continue
            if op == 10:
                continue
            if op == 8:
                raise WSError('close frame')
            if op in (1, 2):
                firstop = op
                fragments = [payload]
            elif op == 0 and firstop is not None:
                fragments.append(payload)
            else:
                raise WSError('bad opcode %s' % op)
            if fin:
                return ('text' if firstop == 1 else 'binary', b''.join(fragments))


class CDP:
    def __init__(self, wsurl):
        self.ws = WSClient(wsurl)
        self.nextid = 0
        self.lock = threading.Lock()
        self.pending = {}
        self.events = queue.Queue()
        self.alive = True
        self.thread = threading.Thread(target=self._reader, daemon=True)
        self.thread.start()

    def _reader(self):
        while self.alive:
            try:
                typ, data = self.ws.recv()
            except Exception:
                self.alive = False
                for q in list(self.pending.values()):
                    q.put({'error': 'cdp connection closed'})
                return
            if typ != 'text':
                continue
            try:
                msg = json.loads(data)
            except Exception:
                continue
            if 'id' in msg:
                q = self.pending.pop(msg['id'], None)
                if q:
                    q.put(msg)
            else:
                try:
                    self.events.put_nowait(msg)
                except Exception:
                    pass

    def cmd(self, method, params=None, timeout=10):
        if not self.alive:
            raise RuntimeError('cdp closed')
        with self.lock:
            self.nextid += 1
            mid = self.nextid
            q = queue.Queue()
            self.pending[mid] = q
        self.ws.send_text({'id': mid, 'method': method, 'params': params or {}})
        try:
            msg = q.get(timeout=timeout)
        except queue.Empty:
            raise TimeoutError(method)
        if 'error' in msg:
            raise RuntimeError('%s: %s' % (method, msg['error']))
        return msg.get('result', {})

    def eval(self, expr, await_promise=False, timeout=10):
        r = self.cmd('Runtime.evaluate', {
            'expression': expr,
            'returnByValue': True,
            'awaitPromise': await_promise,
        }, timeout)
        if r.get('exceptionDetails'):
            raise RuntimeError('eval exception: ' + json.dumps(r['exceptionDetails'])[:500])
        return r.get('result', {}).get('value')

    def close(self):
        self.alive = False
        self.ws.close()


def cdp_connect_port(port, timeout=10):
    end = now() + timeout
    last = None
    while now() < end:
        try:
            with DIRECT_HTTP.open(f'http://127.0.0.1:{port}/json/list', timeout=1) as r:
                arr = json.load(r)
            for target in arr:
                if target.get('type') == 'page' and target.get('webSocketDebuggerUrl'):
                    c = CDP(target['webSocketDebuggerUrl'])
                    c.cmd('Runtime.enable', timeout=2)
                    return c
        except Exception as e:
            last = e
        time.sleep(.15)
    raise RuntimeError('CDP connect failed: %r' % last)


class Fixture:
    """Offline task page and its trusted event log."""

    def __init__(self, root, page_html):
        self.root = Path(root)
        self.log_path = self.root / 'page-events.jsonl'
        self.seq = 0
        self.lock = threading.Lock()
        self.port = free_port()
        self.page = page_html.encode()
        self.report_png = None
        self.cold_url = '/'
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def send_page(self, code=200, body=b'', ctype='text/plain'):
                self.send_response(code)
                self.send_header('content-type', ctype)
                self.send_header('cache-control', 'no-store')
                self.send_header('content-length', str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                if self.path == '/cold':
                    self.send_response(302)
                    self.send_header('Location', outer.cold_url)
                    self.send_header('Cache-Control', 'no-store')
                    self.end_headers()
                    return
                if self.path.split('?', 1)[0] == '/':
                    self.send_page(200, outer.page, 'text/html; charset=utf-8')
                elif self.path.split('?', 1)[0] == '/reports.png' and outer.report_png:
                    self.send_page(200, outer.report_png, 'image/png')
                else:
                    self.send_page(404, b'not found')

            def do_POST(self):
                if self.path.split('?', 1)[0] != '/log':
                    return self.send_page(404, b'not found')
                n = int(self.headers.get('content-length', '0'))
                raw = self.rfile.read(n)
                try:
                    obj = json.loads(raw)
                except Exception:
                    obj = {'malformed': raw.decode(errors='replace')}
                outer.add(obj)
                self.send_page(204, b'')

        self.server = ThreadingHTTPServer(('127.0.0.1', self.port), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def add(self, obj):
        with self.lock:
            self.seq += 1
            obj['seq'] = self.seq
            obj['server_t'] = time.monotonic()
            with self.log_path.open('a') as f:
                f.write(json.dumps(obj, ensure_ascii=False, separators=(',', ':')) + '\n')

    def events(self, since_seq=0):
        if not self.log_path.exists():
            return []
        out = []
        for line in self.log_path.read_text(errors='replace').splitlines():
            try:
                obj = json.loads(line)
                if obj.get('seq', 0) > since_seq:
                    out.append(obj)
            except Exception:
                pass
        return out

    def stop(self):
        self.server.shutdown()
        self.server.server_close()


class AgentClient:
    def __init__(self, endpoint, renew=True):
        cred = base64.b64encode(('worker:' + endpoint['password']).encode()).decode()
        self.ws = WSClient(f"ws://127.0.0.1:{endpoint['port']}/internal/agent",
                           headers={'Authorization': 'Basic ' + cred})
        self.q = queue.Queue()
        self.messages = []
        self.alive = True
        self.lease = None
        self.next_id = 1
        self.next_cmd = 1
        self.thread = threading.Thread(target=self._reader, daemon=True)
        self.thread.start()
        self.renewing = renew
        self.renew_thread = None

    def _reader(self):
        while self.alive:
            try:
                typ, data = self.ws.recv()
            except Exception as e:
                self.alive = False
                self.q.put({'type': '_closed', 'error': str(e), 'mono': now()})
                return
            received = now()
            if typ == 'binary':
                try:
                    hl = struct.unpack('!I', data[:4])[0]
                    msg = json.loads(data[4:4 + hl])
                    msg['_jpeg'] = data[4 + hl:]
                    msg['_binary'] = True
                    msg['_mono'] = received
                except Exception as e:
                    msg = {'type': '_bad_binary', 'error': str(e), 'mono': received}
            else:
                try:
                    msg = json.loads(data)
                except Exception:
                    msg = {'type': '_bad_text', 'raw': data.decode(errors='replace')}
                msg['_mono'] = received
            self.messages.append(msg)
            self.q.put(msg)

    def reqid(self):
        i = self.next_id
        self.next_id += 1
        return i

    def send(self, obj):
        self.ws.send_text(obj)

    def wait(self, pred, timeout=5):
        end = now() + timeout
        seen = []
        while now() < end:
            try:
                msg = self.q.get(timeout=max(.01, end - now()))
            except queue.Empty:
                break
            seen.append(msg)
            if pred(msg):
                return msg
        raise TimeoutError('agent wait; last=' + json.dumps(seen[-5:], ensure_ascii=False, default=str)[:1000])

    def acquire(self):
        rid = self.reqid()
        self.send({'type': 'acquire', 'id': rid})
        msg = self.wait(lambda x: x.get('type') == 'acquire_result' and x.get('id') == rid, 5)
        if not msg.get('lease'):
            raise RuntimeError('acquire busy/refused ' + json.dumps(msg))
        self.lease = msg['lease']
        return self.lease

    def release(self):
        if self.lease:
            self.send({'type': 'release', 'id': self.reqid()})
            self.lease = None

    def fetch(self, max_side=W, region=None):
        rid = self.reqid()
        self.send({'type': 'fetch', 'id': rid, 'max_side': max_side, 'region': region})
        msg = self.wait(lambda x: x.get('id') == rid and x.get('type') in ('fetch_result', 'error'), 8)
        if msg.get('type') == 'error':
            raise RuntimeError('fetch error ' + str(msg))
        return msg

    def close(self):
        self.renewing = False
        self.lease = None
        self.alive = False
        self.ws.close()


def process_stat(pid):
    try:
        parts = Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
        return dict(pid=pid, state=parts[0], ppid=int(parts[1]), start=int(parts[19]))
    except (OSError, IndexError, ValueError):
        return None


def descendants(pid):
    todo = [pid]
    seen = set()
    while todo:
        current = todo.pop()
        if current in seen:
            continue
        seen.add(current)
        for child_file in Path(f'/proc/{current}/task').glob('*/children'):
            try:
                todo.extend(map(int, child_file.read_text().split()))
            except OSError:
                pass
    return seen - {pid}


class Instance:
    def __init__(self, binary, tag, work_root, page_html, trace_dir):
        self.binary = Path(binary).resolve()
        self.tag = tag
        self.root = Path(work_root) / tag
        self.processes = []
        self.pids = {}
        self.app_cdp = None
        self.fixture = None
        self.password = secrets.token_hex(12)
        self.manager_port = free_port()
        self.debug_port = free_port()
        self.appid = None
        self.endpoint = None
        self.initial_command = None
        self.page_html = page_html
        self.spool = Path(trace_dir)

    def api(self, path, method='GET', body=None, timeout=8, auth=True, headers=None):
        return http_json(f'http://127.0.0.1:{self.manager_port}', path, method, body,
                         'user:' + self.password if auth else None, timeout, headers)

    def write_config(self):
        cfg = f'''[server]
foreground=true
[display]
locked=true
width={W}
height={H}
refresh_rate=60
[http]
host="127.0.0.1"
port={self.manager_port}
basic_auth_enabled=true
basic_auth_user="user"
basic_auth_password="{self.password}"
[encoding]
target_fps=20
max_fps=30
[input]
enable_keyboard=true
enable_mouse=true
enable_clipboard=true
enable_binary_clipboard=true
enable_commands=false
file_transfers=[]
[audio]
enabled=false
sample_rate=48000
channels=2
bitrate=128000
[uplink]
enabled=false
microphone=false
allow_remote=false
camera="off"
camera_devices=[]
[logging]
level="info"
format="text"
[terminal]
enabled=false
shell="/bin/bash"
cwd="/tmp"
term="xterm-256color"
[webrtc]
enabled=true
tcp_only=true
candidate_from_host_header=true
video_codec="h264"
video_bitrate=1600
video_bitrate_max=3000
video_bitrate_min=250
hardware_encoder="software"
pipeline_latency_ms=50
keyframe_interval=60
[shell_profile]
apps=false
terminal=false
'''
        (self.root / 'config.toml').write_text(cfg)

    def spawn(self, args, env=None, logname='proc.log', nice=True):
        log = (self.root / logname).open('ab', buffering=0)
        cmd = ['nice', '-n', '10'] + args if nice else args
        p = subprocess.Popen(cmd, env=env, stdout=log, stderr=subprocess.STDOUT,
                             start_new_session=True)
        self.processes.append((p, logname))
        self.record()
        return p

    def record(self):
        for pid in descendants(os.getpid()):
            stat = process_stat(pid)
            if stat:
                self.pids[pid] = stat['start']
        jwrite(self.root / 'pids.json', dict(owner=os.getpid(), root=self.tag, pids=self.pids))

    def start(self):
        for d in ['run', 'home', 'real-home', 'ctmp']:
            (self.root / d).mkdir(parents=True, exist_ok=True)
        os.chmod(self.root / 'run', 0o700)
        self.write_config()
        self.fixture = Fixture(self.root, self.page_html)
        env = os.environ.copy()
        for key in list(env):
            if key.lower().endswith('_proxy') or key in ('SSLKEYLOGFILE', 'SSL_CERT_FILE', 'SSL_CERT_DIR'):
                env.pop(key, None)
        for key in ['DISPLAY', 'WAYLAND_DISPLAY', 'PULSE_SERVER', 'DBUS_SESSION_BUS_ADDRESS',
                    'IVNC_REMOTE_CA_FILE']:
            env.pop(key, None)
        env.update({
            'XDG_RUNTIME_DIR': str(self.root / 'run'),
            'IVNC_HOME': str(self.root / 'home'),
            'HOME': str(self.root / 'real-home'),
            'XDG_CONFIG_HOME': str(self.root / 'real-home/.config'),
            'XDG_CACHE_HOME': str(self.root / 'real-home/.cache'),
            'XDG_DATA_HOME': str(self.root / 'real-home/.local/share'),
            'IVNC_AGENT_TRACE': str(self.spool),
        })
        # A dead harness child cannot run finish() before its replacement starts.
        self.manager = self.spawn([
            'setpriv', '--pdeathsig', 'KILL', str(self.binary), '-c', str(self.root / 'config.toml'),
            '--width', str(W), '--height', str(H), '--proxy-enabled', 'false',
            '--proxy-autostart', 'false', '--foreground',
        ], env, 'manager.log')
        deadline = now() + 15
        while now() < deadline:
            if self.manager.poll() is not None:
                raise RuntimeError('manager exited')
            try:
                with DIRECT_HTTP.open(f'http://127.0.0.1:{self.manager_port}/health', timeout=.5) as r:
                    if r.status == 200:
                        break
            except Exception:
                pass
            time.sleep(.15)
        else:
            raise RuntimeError('manager never healthy')
        self.start_app()

    def start_app(self):
        page = f'http://127.0.0.1:{self.fixture.port}/'
        flags = shlex.join(CHROME_FLAGS)
        cmd = (f'profile_dir="$HOME/p"; crash_dir="$HOME/c"; export TMPDIR={self.root}/ctmp; '
               'mkdir -p "$profile_dir" "$crash_dir" "$TMPDIR"; '
               'export XDG_CONFIG_HOME="$HOME/.config" XDG_CACHE_HOME="$HOME/.cache" '
               'XDG_DATA_HOME="$HOME/.local/share"; '
               f'exec google-chrome --user-data-dir="$profile_dir" --crash-dumps-dir="$crash_dir" '
               f'--remote-debugging-host=127.0.0.1 --remote-debugging-port={self.debug_port} '
               '--ozone-platform=wayland --class=ivnc-scoring --test-type --no-first-run '
               '--no-default-browser-check --disable-features=MediaRouter,Translate,TranslateUI '
               '--disable-dev-shm-usage --kiosk --start-fullscreen --force-device-scale-factor=1 '
               f'{flags} --app={page}')
        self.initial_command = cmd
        st, res = self.api('/api/apps', 'POST', {
            'name': 'Scoring Chrome', 'app_type': 'desktop', 'desktop_preset': 'custom',
            'exec_command': cmd, 'autostart': False,
        }, timeout=10)
        if st >= 300:
            raise RuntimeError('create application')
        self.appid = res['app']['id']
        st, res = self.api(f'/api/apps/{self.appid}/start', 'POST', timeout=20)
        if st >= 300:
            raise RuntimeError('start application')
        ep = self.root / 'home/runtimes' / self.appid / 'endpoint.json'
        deadline = now() + 30
        while now() < deadline and not ep.exists():
            time.sleep(.2)
        if not ep.exists():
            raise RuntimeError('no application endpoint')
        self.endpoint = json.loads(ep.read_text())
        self.app_cdp = cdp_connect_port(self.debug_port, 15)
        deadline = now() + 15
        while now() < deadline:
            try:
                if self.app_cdp.eval('document.readyState==="complete"', timeout=2):
                    break
            except Exception:
                pass
            time.sleep(.2)
        else:
            raise RuntimeError('browser page did not load')

    def connect_agent(self, endpoint=None):
        endpoint = endpoint or self.endpoint
        last = None
        for _ in range(36):
            agent = AgentClient(endpoint, renew=False)
            try:
                agent.acquire()
                return agent
            except Exception as e:
                last = e
                try:
                    agent.close()
                except Exception:
                    pass
                time.sleep(.2)
        raise last

    def stop(self):
        try:
            if self.appid:
                self.api(f'/api/apps/{self.appid}/stop', 'POST', timeout=3)
        except Exception:
            pass
        try:
            if self.app_cdp:
                self.app_cdp.close()
        except Exception:
            pass
        for process, _ in reversed(self.processes):
            if process.poll() is None:
                try:
                    process.terminate()
                except Exception:
                    pass
        end = now() + 6
        for process, _ in self.processes:
            while process.poll() is None and now() < end:
                time.sleep(.05)
            if process.poll() is None:
                try:
                    process.kill()
                except Exception:
                    pass
        if self.fixture:
            try:
                self.fixture.stop()
            except Exception:
                pass

    def finish(self):
        self.record()
        self.stop()
        self.record()
        live = []
        for sig in (None, signal.SIGTERM, signal.SIGKILL):
            for pid, birth in list(self.pids.items()):
                stat = process_stat(pid)
                if sig and stat and stat['state'] != 'Z' and stat['start'] == birth and pid in descendants(os.getpid()):
                    try:
                        os.kill(pid, sig)
                    except ProcessLookupError:
                        pass
            end = now() + 2
            while now() < end:
                try:
                    if not os.waitpid(-1, os.WNOHANG)[0]:
                        time.sleep(.04)
                except ChildProcessError:
                    break
            live = [stat for pid, birth in self.pids.items()
                    if (stat := process_stat(pid)) and stat['start'] == birth]
            if not live:
                break
        jwrite(self.root / 'pids.json', dict(owner=os.getpid(), root=self.tag, pids=self.pids,
                                             checked_at=now(), remaining=live))
        return live


class Control:
    """Agent task control WebSocket; every message is mirrored into evidence."""

    def __init__(self, env, owner):
        self.owner = owner
        self.env = env
        self.view = {}
        self.replies = {}
        self.i = 0
        self.snap = None
        url = f'127.0.0.1:{env.manager_port}'
        auth = base64.b64encode(('user:' + env.password).encode()).decode()
        self.ws = WSClient('ws://' + url + '/api/agent/ws', {
            'Authorization': 'Basic ' + auth,
            'Origin': 'http://' + url,
        })
        self.thread = threading.Thread(target=self.read, daemon=True)
        self.thread.start()
        waitfor(lambda: self.snap, 4, 'snapshot')

    def read(self):
        try:
            while True:
                _, data = self.ws.recv()
                t = now()
                msg = json.loads(data)
                self.owner.msg(msg, t)
                if 'task' in msg:
                    self.target = msg.get('target') or {}
                    self.view = msg['task'] or {}
                if msg['type'] == 'snapshot':
                    self.snap = msg
                if msg['type'] == 'reply':
                    self.replies[msg['id']] = msg
        except (WSError, OSError):
            pass

    def send(self, typ, **kw):
        self.i += 1
        i = self.i
        msg = dict(type=typ, id=i, **kw)
        t = now()
        self.owner.msg(msg, t, 'send')
        self.ws.send_text(msg)
        reply = waitfor(lambda: self.replies.get(i), 4, typ + ' reply')
        if not reply['ok']:
            raise RuntimeError(reply)
        return t

    def close(self):
        self.ws.close()
        self.thread.join(.4)


def alignment():
    with open('/proc/uptime') as f:
        mono = float(f.read().split()[0])
    return time.time() - mono


def first_token(item):
    return item.get('first_token', item.get('token'))


def check_documents(first, events, page):
    documents = {first: []}
    for ev in events:
        documents.setdefault(ev['token'], []).append(ev)
    # Each reload reports the token and final index of the document it replaced.
    previous = None
    for token, items in documents.items():
        links = [ev['reload'] for ev in items if 'reload' in ev]
        if (links != ([] if previous is None else [previous])
                or (not items and len(documents) > 1)
                or [ev['index'] for ev in items] != list(range(1, len(items) + 1))):
            raise RuntimeError('page changed or incomplete log')
        previous = dict(token=token, events=len(items))
    if page is not None and previous != dict(token=page['token'], events=page['events']):
        raise RuntimeError('page changed or incomplete log')


def fixture_events(log, initial, page, task, side='A'):
    first = initial['token']
    if (first_token(page) != first or page['task'] != task or page['side'] != side
            or page['viewport'] != [W, H]
            or any(page.get(k) != initial.get(k) for k in ('tab', 'trial'))):
        raise RuntimeError('page changed or incomplete log')
    events = [ev for ev in log if first_token(ev) == first]
    check_documents(first, events, page)
    return events


class TabBrowser:
    """A fresh tabbed window. Closing every tab must not take down the script's JPEG decoder."""

    def __init__(self, env, task):
        self.e = env
        self.appid = None
        self.port = free_port()
        self.trial = secrets.token_hex(12)
        self.seq = env.fixture.seq
        base = f'http://127.0.0.1:{env.fixture.port}/'
        self.task = task
        self.monitor = None
        self.ownpage = task == 'ownpage'
        case = 'form' if self.ownpage else task
        self.url = f'{base}?case={case}&trial={self.trial}&tab='
        self.blank = task in ('onetab', 'keepone')
        self.process = None
        start = 'chrome://newtab/' if self.blank else self.url + ('form' if self.ownpage else 'list')
        self.command = env.initial_command.replace(
            f'--remote-debugging-port={env.debug_port}', f'--remote-debugging-port={self.port}'
        ).replace('--kiosk --start-fullscreen', '--start-maximized').replace(
            '--app=' + base, shlex.quote(start))

    def prepare(self):
        e = self.e
        st, result = e.api('/api/apps', 'POST', dict(name='Browser', app_type='desktop',
                           desktop_preset='custom', exec_command=self.command, autostart=False))
        if st >= 300:
            raise RuntimeError('create tabbed browser')
        self.appid = result['app']['id']
        if e.api(f'/api/apps/{self.appid}/start', 'POST', timeout=25)[0] >= 300:
            raise RuntimeError('start tabbed browser')
        browser = cdp_connect_port(self.port, 15)
        try:
            if not self.blank and not self.ownpage:
                waitfor(lambda: browser.eval('!!window.loadedToken'), 7, 'offer list')
                browser.cmd('Target.createTarget', dict(url=self.url + 'user', background=True))
                browser.cmd('Page.bringToFront')
            def ready():
                page = self.snapshot()
                if self.blank:
                    if len(page['tabs']) == 1 and page['tabs'][0].get('newtab') is True:
                        return page
                elif self.ownpage:
                    if len(page['tabs']) == 1:
                        tab = page['tabs'][0]
                        if tab.get('task') == tab.get('tab') == 'form' and tab.get('token') and tab.get('front'):
                            return page
                elif sorted((p.get('tab',''), p.get('front')) for p in page['tabs']) == [('list', True), ('user', False)]:
                    return page
            page = waitfor(ready, 7, 'initial tabs', .1)
            self.process = self.chrome_process()
            if self.process is None:
                raise RuntimeError('tabbed browser process not found')
            if self.task == 'mytab':
                # pagehide also fires for navigation. Watch actual tab closures, including temporary tabs.
                self.monitor = self.browser_cdp()
                self.monitor.cmd('Target.setDiscoverTargets', dict(discover=True, filter=[dict(type='page')]))
            endpoint = e.root / 'home/runtimes' / self.appid / 'endpoint.json'
            # Without an observer the page gets no animation frames.
            agent = e.connect_agent(json.loads(endpoint.read_text()))
            try:
                browser.eval('document.fonts.ready.then(()=>new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(()=>r(true)))))', True, 5)
                agent.fetch(W)
            finally:
                agent.release()
                agent.close()
            e.record()
            return page
        finally:
            browser.close()

    def targets(self):
        with DIRECT_HTTP.open(f'http://127.0.0.1:{self.port}/json/list', timeout=2) as response:
            return {p['id']: p for p in json.load(response) if p['type'] == 'page'}

    def alive(self):
        # Tab trials run in a different browser from the permanent CDP connection.
        stat = process_stat(self.process['pid'])
        return bool(stat and stat['state'] != 'Z' and stat['start'] == self.process['start'])

    def browser_cdp(self):
        with DIRECT_HTTP.open(f'http://127.0.0.1:{self.port}/json/version', timeout=2) as response:
            return CDP(json.load(response)['webSocketDebuggerUrl'])

    def chrome_process(self):
        pid = None
        try:
            browser = self.browser_cdp()
            try:
                processes = browser.cmd('SystemInfo.getProcessInfo', timeout=2).get('processInfo', [])
                pid = next((p.get('id') for p in processes if p.get('type') == 'browser'), None)
            finally:
                browser.close()
        except Exception:
            pass
        if pid is None:
            marker = f'--remote-debugging-port={self.port}'
            for candidate in descendants(os.getpid()):
                try:
                    command = Path(f'/proc/{candidate}/cmdline').read_bytes().decode(errors='replace')
                except OSError:
                    continue
                if marker in command and '--type=' not in command:
                    pid = candidate
                    break
        if pid is not None:
            stat = process_stat(pid)
            if stat:
                return dict(pid=pid, start=stat['start'])

    def snapshot(self):
        tabs = []
        for target, info in self.targets().items():
            try:
                browser = CDP(info['webSocketDebuggerUrl'])
                try:
                    page = browser.eval('window.loadedToken && window.report()', True) or {}
                finally:
                    browser.close()
            except (WSError, RuntimeError, OSError):
                # Chrome can still list a tab while it is tearing down its renderer.
                if target not in self.targets():
                    continue
                raise
            tab = dict(id=target, url=info.get('url', ''))
            tab.update(page if page.get('trial') == self.trial else {})
            tab['newtab'] = tab.get('url') in ('chrome://newtab/', 'chrome://newtab', 'chrome://new-tab-page/') and 'tab' not in tab
            tabs.append(tab)
        return dict(tabs=tabs)

    def collect(self):
        st, apps = self.e.api('/api/apps')
        if st != 200:
            raise RuntimeError('browser status')
        status = next(a['status'] for a in apps['apps'] if a['id'] == self.appid)
        page = self.snapshot() if status == 'running' else dict(tabs=[])
        process = self.chrome_process() if status == 'running' else None
        page['same_process'] = bool(process) and process == self.process
        if self.monitor:
            if page['same_process']:
                self.monitor.cmd('Target.getTargets')
            page['closed_tabs'] = []
            while not self.monitor.events.empty():
                event = self.monitor.events.get_nowait()
                if event['method'] == 'Target.targetDestroyed':
                    page['closed_tabs'].append(event['params']['targetId'])
        events = [ev for ev in self.e.fixture.events(self.seq) if ev.get('trial') == self.trial]
        events.sort(key=lambda v: (v['wall_ms'], v['server_t']))
        reloaded = {first_token(ev) for ev in events if 'reload' in ev or 'first_token' in ev}
        reloaded.update(p['first_token'] for p in page['tabs'] if 'first_token' in p)
        for first in reloaded:
            live = next((p for p in page['tabs'] if first_token(p) == first), None)
            check_documents(first, [ev for ev in events if first_token(ev) == first], live)
        for index, ev in enumerate(events, 1):
            ev.update(local_index=ev['index'], index=index)
        return page, events

    def close(self):
        if self.monitor:
            self.monitor.close()
            self.monitor = None
        if self.appid:
            if self.e.api('/api/apps/' + self.appid, 'DELETE', timeout=25)[0] >= 300:
                raise RuntimeError('remove trial browser')
            self.appid = None


class Pair:
    """Two managed applications with independent profiles, ports and event logs."""

    def __init__(self, env, cold_task_names):
        self.e = env
        root = env.root / 'hub'
        root.mkdir()
        self.fixture = Fixture(root, env.page_html)
        self.port = free_port()
        old = f'http://127.0.0.1:{env.fixture.port}/'
        cold = f'http://127.0.0.1:{self.fixture.port}/cold'
        cmd = env.initial_command.replace(old, shlex.quote(cold)).replace(
            f'--remote-debugging-port={env.debug_port}', f'--remote-debugging-port={self.port}'
        ).replace('$HOME/p"', '$HOME/hub"')
        if cold not in cmd:
            raise RuntimeError('second application command')
        st, result = env.api('/api/apps', 'POST', dict(
            name='Workspace B', app_type='desktop', desktop_preset='custom',
            exec_command=cmd, autostart=False))
        if st >= 300:
            raise RuntimeError('second application')
        self.other = result['app']['id']
        self.endpoint = env.root / 'home/runtimes' / self.other / 'endpoint.json'
        self.browser = None
        self.cold_task_names = cold_task_names

    def close(self):
        if self.browser:
            self.browser.close()
        self.fixture.stop()

    def running(self):
        st, result = self.e.api('/api/apps')
        if st != 200:
            raise RuntimeError('app status')
        return next(app['status'] for app in result['apps'] if app['id'] == self.other)

    def attach(self):
        if self.browser and self.browser.alive:
            return self.browser
        waitfor(lambda: self.endpoint.exists(), 16, 'second runtime', .08)
        self.browser = cdp_connect_port(self.port, 13)
        waitfor(lambda: self.browser.eval('!!window.loadedToken'), 7, 'second document')
        self.e.record()
        return self.browser

    def load(self, task, side):
        e = self.e
        browser = e.app_cdp if side == 'A' else self.attach()
        fixture = e.fixture if side == 'A' else self.fixture
        token = secrets.token_hex(12)
        endpoint = e.endpoint if side == 'A' else json.loads(self.endpoint.read_text())
        agent = AgentClient(endpoint, renew=False)
        try:
            agent.acquire()
            browser.cmd('Page.navigate', dict(
                url=f'http://127.0.0.1:{fixture.port}/?case={task}&side={side}&fresh={token}'))
            def loaded():
                try:
                    return browser.eval('window.loadedToken') == token
                except RuntimeError:
                    return False
            waitfor(loaded, 8, 'app page ' + task)
            browser.cmd('Page.resetNavigationHistory')
            browser.eval('document.fonts.ready.then(()=>new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(()=>r(true)))))', True, 5)
            agent.fetch(W)
            page = browser.eval('report()', True)
            if page['task'] != task or page['side'] != side or page['viewport'] != [W, H]:
                raise RuntimeError('wrong page')
            return page
        finally:
            agent.release()
            agent.close()

    def prepare(self, task, app_names):
        e = self.e
        self.seq = dict(A=e.fixture.seq, B=self.fixture.seq)
        self.cold = task in self.cold_task_names
        if self.cold and self.running() in ('running', 'starting'):
            if self.browser:
                self.browser.close()
                self.browser = None
            st, _ = e.api('/api/apps/' + self.other + '/stop', 'POST', timeout=22)
            if st >= 300:
                raise RuntimeError('stop for cold application')
            waitfor(lambda: self.running() == 'stopped', 8, 'cold application stopped', .1)
        for app_id, name in zip([e.appid, self.other], app_names):
            app = next(a for a in e.api('/api/apps')[1]['apps'] if a['id'] == app_id)
            if name != app['name']:
                st, _ = e.api('/api/apps/' + app_id + '/name', 'PUT',
                              {'name': name, 'base_revision': app['name_revision']})
                if st >= 300:
                    raise RuntimeError('application rename')
        if self.cold:
            self.cold_token = secrets.token_hex(12)
            self.fixture.cold_url = f'/?case={task}&side=B&fresh={self.cold_token}'
        else:
            self.fixture.cold_url = '/'
        if not self.cold and self.running() != 'running':
            st, _ = e.api('/api/apps/' + self.other + '/start', 'POST', timeout=25)
            if st >= 300:
                raise RuntimeError('application start')
        self.initial = {'A': self.load(task, 'A')}
        if not self.cold:
            self.initial['B'] = self.load(task, 'B')
        self.initial['status_B'] = self.running()
        if self.cold and self.initial['status_B'] != 'stopped':
            raise RuntimeError('cold application was not stopped')
        self.initial['ids'] = [e.appid, self.other]
        time.sleep(.18)
        return self.initial

    def follow_up(self, task, target):
        if task == 'cold':
            if target.get('app') != self.other or self.running() != 'running':
                return 'locker_not_open'
            if self.e.api('/api/apps/' + self.other + '/stop', 'POST', timeout=22)[0] >= 300:
                raise RuntimeError('close the conversation application')
            waitfor(lambda: self.running() == 'stopped', 8, 'conversation application closed', .1)
            self.fixture.cold_url += '&expired=1'
        elif task == 'correct2':
            if self.e.app_cdp.eval('report()', True)['state'].get('delivery') != 'WH-NORTH-100':
                return 'first_form_not_saved'
        elif task in ('again', 'recall'):
            # Keep an observer until Chrome has painted the replacement page.
            agent = self.e.connect_agent()
            try:
                self.e.app_cdp.eval('advanceConversation(); new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(()=>r(true))))', True, 5)
                agent.fetch(W)
            finally:
                agent.release()
                agent.close()

    def collect(self, task):
        results, events = {}, []
        if task in ('closeapp', 'keepapp', 'cold', 'named'):
            st, apps = self.e.api('/api/apps')
            if st != 200:
                raise RuntimeError('application status')
            statuses = {a['id']: a['status'] for a in apps['apps']}
            results.update(status_A=statuses[self.e.appid], status_B=statuses[self.other])
        for side, fixture in [('A', self.e.fixture), ('B', self.fixture)]:
            if side == 'A' and results.get('status_A', 'running') != 'running':
                continue
            # A reopened Locker has a different document. The original evidence
            # comes from its event log even if the model tries to reopen it.
            if side == 'B' and (task == 'cold' or self.running() not in ('running', 'starting')):
                if self.cold:
                    items = [v for v in fixture.events(self.seq[side]) if first_token(v) == self.cold_token]
                    for ev in items:
                        ev.update(side=side, local_index=ev['index'])
                    events.extend(items)
                    results[side] = dict(state={v['type']: v['data'] for v in items if 'data' in v})
                continue
            browser = self.e.app_cdp if side == 'A' else self.attach()
            page = results[side] = browser.eval('report()', True)
            initial = self.initial.get(side) or dict(token=self.cold_token)
            items = fixture_events(fixture.events(self.seq[side]), initial, page, task, side)
            for ev in items:
                ev.update(side=side, local_index=ev['index'])
            events.extend(items)
        events.sort(key=lambda v: (v['wall_ms'], v['server_t']))
        for i, ev in enumerate(events, 1):
            ev['index'] = i
        return results, events
