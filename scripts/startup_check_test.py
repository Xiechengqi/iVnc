#!/usr/bin/env python3
"""Local parser, loader and process checks. No iVnc server or Docker required."""
import fcntl
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess as sp
import sys
import tempfile
import time


def handoff(binary, version, terminate):
    # A full stdout pipe holds the real CLI in write(2), after relocation.
    out, writer = os.pipe()
    padding = b'x' * fcntl.fcntl(writer, fcntl.F_GETPIPE_SZ)
    assert os.write(writer, padding) == len(padding)
    stdin, sender = os.pipe()
    os.write(sender, b'input')
    os.close(sender)
    args = ['iVnc with spaces', '--version']
    env = dict(os.environ, IVNC_STARTUP_TEST='a b=c', LC_ALL='C')
    with sp.Popen(args, executable=binary, env=env, stdin=stdin,
                  stdout=writer, stderr=sp.PIPE) as child:
        os.close(writer)
        proc = Path(f'/proc/{child.pid}')
        try:
            deadline = time.monotonic() + 5
            while child.poll() is None:
                if ('libgstvideo-' in (proc / 'maps').read_text()
                        and 'State:\tS' in (proc / 'status').read_text()):
                    break
                assert time.monotonic() < deadline, 'CLI never reached stdout'
                time.sleep(0.005)
            assert child.poll() is None, child.stderr.read()
            assert (proc / 'exe').resolve() == binary
            assert (proc / 'cmdline').read_bytes().split(b'\0') == [*(a.encode() for a in args), b'']
            assert (proc / 'environ').read_bytes() == b''.join(
                os.fsencode(f'{k}={v}') + b'\0' for k, v in env.items())
            assert os.path.samefile(proc / 'fd/0', f'/proc/self/fd/{stdin}')
            if terminate:
                child.terminate()
                assert child.wait(3) == -signal.SIGTERM
            assert os.read(out, len(padding)) == padding
            if not terminate:
                assert child.wait(3) == 0 and os.read(out, 1024) == version
            assert not child.stderr.read()
            assert os.read(stdin, 10) == b'input'
        finally:
            if child.poll() is None:
                child.kill()
            os.close(out)
            os.close(stdin)


def missing_libraries(binary, tmp):
    # Change two same-length DT_NEEDED strings in a private copy.
    data = binary.read_bytes()
    patched = tmp / 'missing libraries'
    names = [b'libgstvideo-1.0.so.0', b'libpixman-1.so.0']
    for name in names:
        assert name in data
        data = data.replace(name, b'zzz' + name[3:])
    patched.write_bytes(data)
    patched.chmod(0o700)
    for flag, upgrade in [('--version', False), ('--help', False), ('--self-test', False),
                          ('--version', True)]:
        env = dict(os.environ, LC_ALL='zh_CN.UTF-8', IVNC_UPGRADE_CHECK=str(int(upgrade)))
        result = sp.run([patched, flag], env=env,
                        capture_output=True, timeout=5)
        assert result.returncode == 1 and not result.stdout, result
        assert all(b'zzz' + n[3:] in result.stderr for n in names), result.stderr
        assert b'\x1b' not in result.stderr and '缺少' in result.stderr.decode()
        if flag == '--self-test' or upgrade:
            assert len(result.stderr.splitlines()) == 1
        else:
            assert '当前系统' in result.stderr.decode()
    # Private modes skip the probe, including the worker's optional prefix.
    for mode in ['app-worker', 'app-supervisor', 'web-app', 'app-reaper', 'check-webkit']:
        args = ['--verbose'] if mode == 'app-worker' else []
        result = sp.run([patched, *args, '--' + mode], capture_output=True, timeout=5)
        assert result.returncode == 127 and b'zzz' in result.stderr, result
    # Make just those libraries available through the loader's search path.
    listing = sp.check_output(['ldd', binary])
    for name in names:
        path = re.search(re.escape(name) + rb' => (.+) \(0x', listing).group(1)
        (tmp / os.fsdecode(b'zzz' + name[3:])).symlink_to(os.fsdecode(path))
    env = dict(os.environ, LD_LIBRARY_PATH=f"{tmp}:{os.getenv('LD_LIBRARY_PATH', '')}")
    result = sp.run([patched, '--version'], env=env, capture_output=True, timeout=5, check=True)
    assert result.stdout.startswith(b'ivnc ') and not result.stderr


def missing_plugins(binary, tmp):
    # Empty registry for each configured codec. Width zero also guarantees
    # that config validation stops startup before the compositor or network.
    config = tmp / 'test.toml'
    env = dict(os.environ, GST_PLUGIN_SYSTEM_PATH_1_0='', GST_PLUGIN_PATH_1_0='', LC_ALL='C')

    def diagnose(codec):
        config.write_text(f'[webrtc]\nenabled=true\ntcp_only=true\nvideo_codec="{codec}"\n')
        result = sp.run([binary, '--self-test', '-c', config, '--width', '0'],
                        env=env, capture_output=True, text=True, timeout=5)
        assert result.returncode == 1 and not result.stdout, result
        return result.stderr.splitlines()[-1]

    for codec, label in [('h264', 'H.264'), ('vp8', 'VP8'), ('vp9', 'VP9'), ('av1', 'AV1')]:
        last = diagnose(codec)
        assert f'{label} encoder' in last and f'rtp{codec}pay' in last, last
        assert 'ximagesrc' not in last and 'x264enc' not in last
    # Only expose OpenH264. Both the legacy baseline label and the modern
    # constrained-baseline label must pass the encoder check.
    if not shutil.which('gst-inspect-1.0'):
        return
    info = sp.run(['gst-inspect-1.0', 'openh264enc'], env=dict(os.environ, LC_ALL='C'),
                  capture_output=True, text=True, timeout=10)
    if info.returncode:
        return
    plugin = Path(re.search(r'Filename\s+(.+)', info.stdout).group(1))
    plugins = tmp / 'plugins'
    plugins.mkdir()
    (plugins / plugin.name).symlink_to(plugin)
    env['GST_PLUGIN_SYSTEM_PATH_1_0'] = str(plugins)
    last = diagnose('h264')
    assert 'rtph264pay' in last and 'encoder' not in last, last

    # Reproduce Rocky 9 on a newer host by narrowing only a private copy's
    # caps. Confirm the factory still loads, so absence cannot pass this test.
    def restrict_profile(original, dest, factory):
        if not original.is_file():
            return False
        # Replace just the H.264 caps profile list with a single value.
        # Keep the file layout and the encoder's runtime strings intact.
        narrowed, count = re.subn(
            rb'(video/x-h264[^\0]*?profile\s*=\s*\(string\)\s*)'
            rb'(\{[^\0}]*constrained-baseline[^\0}]*\})',
            lambda m: m[1] + b'baseline'.ljust(len(m[2])), original.read_bytes())
        if not count:
            return False
        (dest / original.name).write_bytes(narrowed)
        env['GST_PLUGIN_SYSTEM_PATH_1_0'] = str(dest)
        inspect = sp.check_output(['gst-inspect-1.0', factory], text=True, timeout=10,
                                  env=dict(env, GST_REGISTRY_1_0=str(tmp / factory)))
        assert re.search(r'profile:\s+baseline\s*$', inspect, re.MULTILINE), inspect
        return True

    restricted = tmp / 'restricted'
    restricted.mkdir()
    if restrict_profile(plugin, restricted, 'openh264enc'):
        last = diagnose('h264')
        assert 'rtph264pay' in last and 'encoder' not in last, last

    # The same profile restriction must reject x264. Adding OpenH264 back
    # should allow it to serve as the fallback for the preferred encoder.
    strict = tmp / 'x264'
    strict.mkdir()
    if restrict_profile(plugin.with_name('libgstx264.so'), strict, 'x264enc'):
        last = diagnose('h264')
        assert 'No usable GStreamer H.264 encoder' in last, last
        assert 'Element linking failed' not in last and 'Fatal error' not in last, last
        (strict / plugin.name).symlink_to(plugin)
        last = diagnose('h264')
        assert 'rtph264pay' in last and 'encoder' not in last, last


def main():
    binary = Path(sys.argv[1]).resolve(strict=True)
    here = Path(__file__).resolve().parent
    with tempfile.TemporaryDirectory() as directory:
        tmp = Path(directory)
        sp.run(['cc', '-std=gnu11', '-Wall', '-Wextra', '-Werror', '-O2',
                here / 'startup_check_test.c', here.parent / 'src/startup/probe.c',
                '-o', tmp / 'test'], check=True)
        sp.run([tmp / 'test'], check=True)
        missing_libraries(binary, tmp)
        missing_plugins(binary, tmp)
    version = sp.check_output([binary, '--version'], timeout=5)
    assert version.startswith(b'ivnc ')
    assert sp.check_output(['/lib64/ld-linux-x86-64.so.2', binary, '--version'], timeout=5) == version
    for terminate in (False, True):
        handoff(binary, version, terminate)
    assert sp.run([binary, '--invalid-option'], capture_output=True, timeout=5).returncode == 2
    for _ in range(200):
        result = sp.run([binary, '--version'], capture_output=True, timeout=5, check=True)
        assert result.stdout == version and not result.stderr, result
    print(f'{binary}: diagnostics, handoff, signals and 200 starts OK')


if __name__ == '__main__':
    main()
