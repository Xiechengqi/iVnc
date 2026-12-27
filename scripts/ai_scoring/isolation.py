"""Network isolation and the fixed tunnel to the configured model service."""
import contextlib
import ipaddress
import json
import os
from pathlib import Path
import re
import select
import socket
import socketserver
import stat
import subprocess
import sys
import threading
from urllib.parse import urlsplit

LOCAL = '127.0.0.1'
UNSHARE = ['unshare', '--user', '--map-current-user', '--net', '--keep-caps', 'sh', '-ec']
ISOLATE = '''
    test "$(id -u)" -ne 0
    ip link set lo up
    exec setpriv --no-new-privs --ambient-caps=-all --inh-caps=-all "$@"
'''


def read_service(path):
    """Literal NAME=value lines in a user-owned 0600 file; no shell expansion."""
    required = {'API', 'BASE_URL', 'KEY', 'MODEL'}
    allowed = required | {'EFFORT'}
    result = {}
    with os.fdopen(os.open(path, os.O_NOFOLLOW | os.O_RDONLY), encoding='utf8') as f:
        st = os.fstat(f.fileno())
        if (not stat.S_ISREG(st.st_mode) or st.st_uid != os.getuid()
                or stat.S_IMODE(st.st_mode) != 0o600 or st.st_size > 16384):
            raise ValueError('service file must be a regular file owned by this user, mode 0600')
        for line in f:
            if not line.strip() or line.lstrip().startswith('#'):
                continue
            name, eq, value = line.strip().partition('=')
            if not eq or name not in allowed or name in result:
                raise ValueError('invalid, unknown or duplicate service setting')
            result[name] = value.strip()
    if not required <= result.keys() or set(result) - allowed:
        raise ValueError('API, BASE_URL, KEY and MODEL are required; only EFFORT is optional')
    if result['API'] not in ('chat', 'responses'):
        raise ValueError('API must be chat or responses')
    if (not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._/:+-]*', result['MODEL'])
            or not re.fullmatch(r'[!-~]+', result['KEY'])):
        raise ValueError('missing or invalid MODEL or KEY')
    target(result['BASE_URL'])
    return {k.lower(): v for k, v in result.items()}


def target(url):
    u = urlsplit(url)
    if (u.scheme not in ('http', 'https') or not u.hostname or u.username is not None
            or u.password is not None or u.port == 0 or any(c in url for c in '?\\#')
            or re.search(r'[\s\x00-\x1f]', url)):
        raise ValueError('expected HTTP or HTTPS with no credentials, query or fragment')
    host = u.hostname.encode('idna').decode('ascii')
    if ':' in host:
        host = str(ipaddress.IPv6Address(host))
    elif not re.fullmatch('[A-Za-z0-9.-]+', host):
        raise ValueError('invalid host')
    return host, u.port or (443 if u.scheme == 'https' else 80)


def tunnel(a, b):
    peers = {a: b, b: a}
    for s in peers:
        s.settimeout(315)
    while peers:
        ready, _, _ = select.select(list(peers), [], [], 315)
        if not ready:
            return
        for s in ready:
            data = s.recv(65536)
            if data:
                peers[s].sendall(data)
            else:
                with contextlib.suppress(OSError):
                    peers.pop(s).shutdown(socket.SHUT_WR)


def forward(fd, address):
    with socket.socket(fileno=fd) as unix:
        try:
            with socket.create_connection(address, timeout=10) as upstream:
                unix.sendall(b'1')
                tunnel(unix, upstream)
        except OSError:
            pass


class Relay:
    """Receives one end of a tunnel from one namespace and dials the fixed target."""

    def __init__(self, control, address):
        self.control = control
        self.address = address
        self.active = 0
        self.streams = 0
        self.closed = False
        self.thread = threading.Thread(target=self.run, daemon=True)
        self.thread.start()

    def run(self):
        try:
            while True:
                tag, received, _, _ = socket.recv_fds(self.control, 1, 1, socket.MSG_CMSG_CLOEXEC)
                if not tag:
                    return
                if tag != b'T' or len(received) != 1:
                    for fd in received:
                        os.close(fd)
                    continue
                self.streams += 1
                t = threading.Thread(target=self.one, args=(received[0],), daemon=True)
                t.start()
        except OSError:
            return

    def one(self, fd):
        self.active += 1
        try:
            forward(fd, self.address)
        finally:
            self.active -= 1

    def close(self):
        self.closed = True
        try:
            self.control.close()
        except Exception:
            pass
        self.thread.join(1)


def isolated_command(args):
    return UNSHARE + [ISOLATE, 'instance'] + args


def manager_socket(manager, conn):
    if manager.poll() is not None:
        return False
    local, peer = conn.getsockname(), conn.getpeername()
    if local[0] != LOCAL or peer[0] != LOCAL:
        return False
    pair = [f'0100007F:{p[1]:04X}' for p in (peer, local)]
    try:
        table = Path('/proc/self/net/tcp').read_text().splitlines()[1:]
    except OSError:
        return False
    inode = next((v[9] for line in table if (v := line.split())[1:3] == pair and v[3] == '01'), None)
    if not inode or inode == '0':
        return False
    for fd in Path(f'/proc/{manager.pid}/fd').iterdir():
        with contextlib.suppress(OSError):
            if os.readlink(fd) == f'socket:[{inode}]':
                return manager.poll() is None
    return False


def origin_form(target):
    parsed = urlsplit(target.decode('ascii'))
    path = parsed.path or '/'
    if parsed.query:
        path += '?' + parsed.query
    return path.encode('ascii')


def absolute_destination(method, target, scheme, host, port):
    """Validate absolute-form plain-HTTP proxying to the one fixed service."""
    if method not in (b'GET', b'POST') or scheme != 'http':
        return False
    try:
        parsed = urlsplit(target.decode('ascii'))
        actual_port = parsed.port or 80
        return (parsed.scheme == 'http' and parsed.hostname and
                parsed.hostname.rstrip('.').lower() == host.rstrip('.').lower() and
                actual_port == port and parsed.username is None and parsed.password is None)
    except (UnicodeDecodeError, ValueError):
        return False


class ProxyHandler(socketserver.BaseRequestHandler):
    def handle(self):
        proxy, client = self.server, self.request
        client.settimeout(12)
        try:
            with client.makefile('rb', buffering=0) as reader:
                first = reader.readline(4097)
                header = first.rstrip(b'\r\n').split()
                lines = []
                for _ in range(32):
                    line = reader.readline(4097)
                    if not line:
                        return
                    lines.append(line)
                    if line == b'\r\n':
                        break
                else:
                    return
                connect = len(header) == 3 and header[0] == b'CONNECT' and header[2] == b'HTTP/1.1'
                if connect:
                    allowed = header[1].lower() == proxy.authority
                elif len(header) == 3:
                    allowed = absolute_destination(header[0], header[1], proxy.scheme,
                                                   proxy.target_host, proxy.target_port)
                else:
                    allowed = False
                if not allowed:
                    proxy.metrics['destination_denied'] += 1
                    client.sendall(b'HTTP/1.1 403 Forbidden\r\n\r\n')
                    return
            if not manager_socket(proxy.manager, client):
                proxy.metrics['owner_denied'] += 1
                client.sendall(b'HTTP/1.1 403 Forbidden\r\n\r\n')
                return
            with contextlib.ExitStack() as stack:
                local, remote = socket.socketpair()
                stack.enter_context(local)
                with remote:
                    socket.send_fds(proxy.control, [b'T'], [remote.fileno()])
                local.settimeout(12)
                if local.recv(1) != b'1':
                    client.sendall(b'HTTP/1.1 502 Bad Gateway\r\n\r\n')
                    return
                proxy.metrics['accepted'] += 1
                if connect:
                    client.sendall(b'HTTP/1.1 200 Connection established\r\n\r\n')
                else:
                    # Plain-HTTP proxying rewrites absolute-form into origin-form;
                    # the byte stream after the headers is forwarded unchanged.
                    try:
                        method, target, version = first.rstrip(b'\r\n').split()
                        first_out = method + b' ' + origin_form(target) + b' ' + version + b'\r\n'
                    except (ValueError, UnicodeDecodeError):
                        return
                    local.sendall(first_out + b''.join(lines))
                tunnel(client, local)
        except OSError:
            pass


class Proxy(socketserver.ThreadingTCPServer):
    daemon_threads = True

    def __init__(self, manager, control, url):
        super().__init__((LOCAL, 0), ProxyHandler)
        self.manager = manager
        self.control = control
        host, port = target(url)
        self.scheme = urlsplit(url).scheme
        self.target_host = host
        self.target_port = port
        self.authority = (f'[{host}]:{port}' if ':' in host else f'{host}:{port}').lower().encode()
        self.url = f'http://{LOCAL}:{self.server_address[1]}'
        self.metrics = dict(accepted=0, manager_pid=manager.pid, owner_denied=0, destination_denied=0)
        self.thread = threading.Thread(target=self.serve_forever, args=(.05,), daemon=True)
        self.thread.start()

    def test_denials(self):
        for dest in (b'wrong.invalid:443', self.authority):
            with socket.create_connection(self.server_address, 2) as s:
                s.sendall(b'CONNECT ' + dest + b' HTTP/1.1\r\n\r\n')
                if not s.recv(4096).startswith(b'HTTP/1.1 403'):
                    raise RuntimeError('tunnel self-test failed')
        if (self.metrics['accepted'], self.metrics['owner_denied'], self.metrics['destination_denied']) != (0, 1, 1):
            raise RuntimeError('tunnel did not reject foreign callers')

    def close(self):
        self.shutdown()
        self.server_close()
        self.thread.join()


def network_guard():
    """Fail unless this process is an ordinary user in an empty network namespace."""
    info = dict(uid=os.getuid(), interfaces=socket.if_nameindex(),
                namespace=os.readlink('/proc/self/ns/net'),
                effective_caps=next(line.split()[-1] for line in Path('/proc/self/status').read_text().splitlines()
                                    if line.startswith('CapEff:')),
                routes=subprocess.check_output(['ip', 'route', 'show'], text=True).splitlines(),
                ipv6_routes=subprocess.check_output(['ip', '-6', 'route', 'show'], text=True).splitlines())
    if (info['uid'] == 0 or [item[1] for item in info['interfaces']] != ['lo']
            or info['routes'] or info['ipv6_routes'] or int(info['effective_caps'], 16)):
        raise RuntimeError('network isolation failed')
    return info


def receive_control(fd):
    control = socket.socket(fileno=fd)
    os.set_inheritable(fd, False)
    return control
