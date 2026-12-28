#!/usr/bin/env python3
"""Local regression: launch the real manager with an inherited controlling PTY.

Run after building: IVNC_BIN=target/debug/ivnc python3 scripts/app_session_smoke.py
Pass --web-only to exercise WebKitGTK without Chrome in PATH.
Uses an isolated HOME, runtime, profile and ports; never touches a live instance.
"""

import argparse
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import termios
import threading
import time
import urllib.request
import urllib.error
import uuid


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def wait(label, predicate, timeout=25):
    until = time.monotonic() + timeout
    last = None
    while time.monotonic() < until:
        try:
            value = predicate()
            if value:
                return value
        except (OSError, ValueError) as error:
            last = error
        time.sleep(0.05)
    raise AssertionError(f"Timed out: {label}: {last}")


def proc(pid):
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return dict(zip(("state", "ppid", "pgid", "sid", "tty", "foreground"),
                    (fields[0], *(int(value) for value in fields[1:6]))))


def alive(pid):
    try:
        return proc(pid)["state"] not in ("Z", "X")
    except FileNotFoundError:
        return False


def descendants(pid):
    parents = {}
    for entry in Path("/proc").iterdir():
        if entry.name.isdigit():
            try:
                parents[int(entry.name)] = proc(int(entry.name))["ppid"]
            except OSError:
                pass
    found, pending = set(), [pid]
    while pending:
        parent = pending.pop()
        children = {child for child, ppid in parents.items() if ppid == parent}
        pending.extend(children - found)
        found.update(children)
    return found


def check_detached(pid):
    state = proc(pid)
    assert state["sid"] == pid and state["pgid"] == pid, state
    assert state["tty"] == 0 and state["state"] != "T", state
    assert os.readlink(f"/proc/{pid}/fd/0") == "/dev/null"


def wait_window(api, app_id, previous=None):
    # Independent desktops report their first mapped window in launch-info.
    def ready():
        info = api(f"/api/apps/{app_id}/launch-info")["launch_info"]
        return info if info and info["generation"] != previous and info["window_seen"] else None

    return wait(f"window of {app_id}", ready)["generation"]


def web_apps(api, details, stop, apps):
    reports = {}

    class Page(BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            # Report after commit. A localStorage write can still be buffered
            # when the test immediately stops the browser.
            self.wfile.write(b"""<title>iVnc web app</title><script>
                const cookie = document.cookie;
                document.cookie = 'account=' + location.hash.slice(1) + '; Max-Age=3600; Path=/';
                const db = indexedDB.open('session', 1);
                db.onupgradeneeded = () => db.result.createObjectStore('account');
                db.onsuccess = () => {
                    const tx = db.result.transaction('account', 'readwrite', {durability: 'strict'});
                    const store = tx.objectStore('account');
                    const previous = store.get('id');
                    store.put(location.hash, 'id');
                    tx.oncomplete = () => fetch('/report', {method: 'POST', body: JSON.stringify({
                        url: location.href, previous: previous.result ?? null,
                        cookie, agent: navigator.userAgent, size: [innerWidth, innerHeight]
                    })});
                };
            </script>""")

        def do_POST(self):
            report = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            self.send_response(204)
            self.end_headers()
            reports[report["url"]] = report

        def log_message(self, *args):
            pass

    def launch(app_id, url, previous=None, agent=None):
        apps.add(app_id)
        api(f"/api/apps/{app_id}/start", "POST")
        wait_window(api, app_id)
        def loaded():
            if url in reports:
                return reports[url]
            error = details(app_id).get("launch_error")
            assert not error, error

        report = wait("web app loaded its start URL", loaded)
        assert report["previous"] == previous, report
        assert report["cookie"] == ("account=" + previous[1:] if previous else ""), report
        if agent:
            assert report["agent"] == agent, report
        else:
            assert "AppleWebKit/" in report["agent"] and "Chrome/" not in report["agent"], report
        assert report["size"] == [800, 600], report
        names = set()
        for pid in descendants(details(app_id)["pid"]):
            try:
                names.add(Path(os.readlink(f"/proc/{pid}/exe")).name)
            except FileNotFoundError:
                pass
        assert "WebKitWebProcess" in names and not any("chrome" in n.lower() for n in names), names

    with ThreadingHTTPServer(("127.0.0.1", 0), Page) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            base = f"http://127.0.0.1:{server.server_port}/inbox?x=1&y=2"
            first = api("/api/apps", "POST", {"app_type": "desktop", "name": "Inbox A",
                        "exec_command": base + "#A"})["app"]
            second = api("/api/apps", "POST", {"app_type": "desktop", "name": "Inbox B",
                         "desktop_preset": "web", "url": base + "#B"})["app"]
            a, b = first["id"], second["id"]
            assert details(a)["desktop_preset"] == "web"
            assert all(app["web_engine"] == "webkitgtk" and not app.get("chrome_config")
                       for app in [first, second])
            launch(a, base + "#A")
            launch(b, base + "#B")
            api(f"/api/apps/{a}", "PUT", {"web_config": {"user_agent": "iVncSession/1"}})
            api(f"/api/apps/{a}", "PUT", {"url": base + "#updated"})
            stop(a)
            launch(a, base + "#updated", previous="#A", agent="iVncSession/1")
            stop(a)
            api(f"/api/apps/{a}/clear-data", "POST", {})
            api(f"/api/apps/{a}", "PUT", {"url": base + "#reset"})
            launch(a, base + "#reset", agent="iVncSession/1")
            stop(a)
            stop(b)
            print("PASS WebKitGTK windows preserve URLs, isolate and clear persistent cookies and IndexedDB", flush=True)
            # The reserved .invalid domain can only load through the local HTTP proxy.
            proxied = "http://web-app.invalid/path#proxy"
            api(f"/api/apps/{a}", "PUT", {"url": proxied, "web_config": None,
                                               "proxy_url": f"http://127.0.0.1:{server.server_port}"})
            launch(a, proxied)
            stop(a)
            print("PASS WebKitGTK uses the configured HTTP proxy", flush=True)
        finally:
            server.shutdown()


def chrome_presets(api, details, stop, apps):
    catalog = api("/api/apps/desktop-presets")
    assert next(p for p in catalog["presets"] if p["id"] == "chrome")["installation"]["status"] == "installed"
    identity = str(uuid.uuid4())
    draft = {"creation_id": identity, "name": "Chrome preset A", "app_type": "desktop",
             "desktop_preset": "chrome", "chrome_config": {}, "proxy_url": None}
    preview = api("/api/apps/chrome-preview", "POST", draft)
    assert not Path(preview["chrome_effective"]["profile_dir"]).exists()
    assert "--remote-debugging" not in preview["exec_command"]
    ports = {free_port(), free_port()}
    while len(ports) < 2:
        ports.add(free_port())
    port_a, port_b = ports
    draft["chrome_config"] = {"debug_port": port_a}
    draft["exec_command"] = "this-client-command-must-be-ignored"
    first = api("/api/apps", "POST", draft)["app"]
    second = api("/api/apps", "POST", {"name": "Chrome preset B", "app_type": "desktop",
                 "desktop_preset": "chrome", "chrome_config": {"debug_port": port_b}})["app"]
    first_id, second_id = first["id"], second["id"]
    assert first_id == identity
    assert first["exec_command"] == api("/api/apps/chrome-preview", "POST", draft)["exec_command"]
    a = Path(first["chrome_effective"]["profile_dir"])
    b = Path(second["chrome_effective"]["profile_dir"])
    assert a != b
    api(f"/api/apps/{second_id}/sharing", "PUT", {"enabled": True, "password": "chrome-preset-local-test"})
    for app_id in [first_id, second_id]:
        apps.add(app_id)
        api(f"/api/apps/{app_id}/start", "POST")
        wait_window(api, app_id)
    for app, port in [(first, port_a), (second, port_b)]:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/json/version", timeout=5) as response:
            assert "Chrome/" in json.load(response)["Browser"]
        effective = api(f"/api/apps/{app['id']}/launch-info")["launch_info"]["effective_command"]
        assert app["chrome_effective"]["profile_dir"] in effective
    assert a.joinpath("Default").is_dir() and b.joinpath("Default").is_dir()
    print("PASS two generated Chrome instances open real windows with independent profiles and DevTools ports", flush=True)

    def conflict(body):
        try:
            api("/api/apps", "POST", {"name": "Conflicting Chrome", "app_type": "desktop", "desktop_preset": "chrome", "chrome_config": body})
            raise AssertionError("Expected a resource conflict")
        except urllib.error.HTTPError as error:
            assert error.code == 409
            assert json.load(error)["code"] in ["chrome_port_conflict", "chrome_directory_conflict"]

    conflict({"profile_dir": str(b)})
    api(f"/api/apps/{first_id}", "PUT", {"chrome_config": {"profile_dir": str(a.parent / "new-profile"), "debug_port": None}})
    conflict({"debug_port": port_a})
    stop(first_id)
    assert a.is_dir(), "editing a profile preserves old data"
    api(f"/api/apps/{first_id}", "PUT", {"chrome_config": {"profile_dir": str(a)}})
    a.joinpath("Default/Cache").mkdir(exist_ok=True)
    a.joinpath("Default/Cache/preset-cache").write_text("cache")
    a.joinpath("Default/Extensions/preset-test").mkdir(parents=True, exist_ok=True)
    a.joinpath("Default/Extensions/preset-test/keep").write_text("extension data")
    other = b / "preset-keep"
    other.write_text("other profile")
    api(f"/api/apps/{first_id}/clear-data", "POST", {"categories": ["cache"]})
    assert not a.joinpath("Default/Cache").exists()
    assert a.joinpath("Default/Extensions/preset-test/keep").is_file() and other.is_file()
    with urllib.request.urlopen(f"http://127.0.0.1:{port_b}/json/version", timeout=5) as response:
        assert "Chrome/" in json.load(response)["Browser"]
    assert details(second_id)["status"] == "running"
    print("PASS active resources survive edits; clearing A preserves extensions and leaves B running", flush=True)

    manual = "printf 'manual command'\n# preserve exact text  \n"
    api(f"/api/apps/{first_id}", "PUT", {"chrome_config": {"mode": "manual"}, "exec_command": manual, "proxy_url": "inactive value"})
    assert details(first_id)["exec_command"] == manual
    assert details(first_id)["can_clear_data"] is False
    stop(second_id)
    api(f"/api/apps/{first_id}", "DELETE")
    api(f"/api/apps/{second_id}", "DELETE")
    print("PASS manual commands retain exact text and disable inferred Chrome cleanup", flush=True)


def main():
    binary = Path(os.environ.get("IVNC_BIN", "target/debug/ivnc")).resolve()
    assert binary.is_file(), f"Build iVnc first: {binary}"
    parser = argparse.ArgumentParser()
    parser.add_argument("--web-only", action="store_true", help="Run WebKitGTK checks with a Chrome-free PATH")
    web_only = parser.parse_args().web_only
    if not web_only:
        assert shutil.which("google-chrome"), "Use --web-only to test WebKitGTK without Chrome"
    work = Path(tempfile.mkdtemp(prefix="ivnc-app-session-"))
    env = os.environ.copy()
    for key, directory in (("HOME", "home"), ("IVNC_HOME", "ivnc"),
                           ("XDG_RUNTIME_DIR", "run"), ("XDG_CONFIG_HOME", "config"),
                           ("XDG_DATA_HOME", "data"), ("XDG_CACHE_HOME", "cache")):
        path = work / directory
        path.mkdir(mode=0o700)
        env[key] = str(path)
    for key in ("WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY", "LD_PRELOAD",
                "DBUS_SESSION_BUS_ADDRESS", "PULSE_SERVER"):
        env.pop(key, None)
    if web_only:
        tools = work / "bin"
        tools.mkdir()
        for name in ("pulseaudio", "pactl", "gst-inspect-1.0", "bwrap", "xdg-dbus-proxy", "dbus-launch"):
            if path := shutil.which(name):
                (tools / name).symlink_to(path)
        env["PATH"] = str(tools)
    http_port, chrome_port = free_port(), free_port()
    while chrome_port == http_port:
        chrome_port = free_port()
    env["IVNC_CHROME_DEBUG_PORT"] = str(chrome_port)
    home = Path(env["HOME"])
    (home / ".profile").write_text("export PROFILE_FIXTURE=profile\n")
    (home / ".bashrc").write_text(
        "case $- in *i*) ;; *) return;; esac\n"
        "export PROFILE_FIXTURE=guarded-bashrc\nexport PROFILE_FIXTURE_HOME=$HOME\n")
    config = work / "config.toml"
    config.write_text("[audio]\nenabled=false\nsample_rate=48000\nchannels=2\nbitrate=128000\n"
                      f"[shell_profile]\napps={'false' if web_only else 'true'}\nterminal=true\n")
    base = f"http://127.0.0.1:{http_port}"

    def api(path, method="GET", body=None):
        request = urllib.request.Request(
            base + path, method=method,
            data=json.dumps(body).encode() if body is not None else None,
            headers={"Content-Type": "application/json", "Origin": base})
        with urllib.request.urlopen(request, timeout=12) as response:
            return json.load(response)

    def controlling_terminal():
        os.setsid()
        fcntl.ioctl(0, termios.TIOCSCTTY, 0)
        os.tcsetpgrp(0, os.getpgrp())

    master, slave = os.openpty()
    server = None
    apps = set()
    paused = set()
    successful = False
    try:
        with (work / "server.log").open("wb") as log:
            server = subprocess.Popen(
                [str(binary), "--config", str(config), "--http-port", str(http_port),
                 "--basic-auth-enabled", "false", "--proxy-enabled", "false",
                 "--proxy-autostart", "false", "--width", "800", "--height", "600"],
                cwd=work, env=env, stdin=slave, stdout=log, stderr=log,
                preexec_fn=controlling_terminal)
        os.close(slave)
        slave = None
        wait("manager", lambda: api("/api/apps"))
        manager = proc(server.pid)
        assert manager["tty"] != 0 and manager["foreground"] == server.pid, manager
        print("PASS manager owns the foreground controlling PTY", flush=True)

        def details(app_id):
            return api(f"/api/apps/{app_id}")

        def pause_resume(app_id, pid):
            paused.add(pid)
            os.killpg(pid, signal.SIGSTOP)
            wait("suspended process diagnostic", lambda:
                 (details(app_id).get("launch_error") or {}).get("code") == "app_process_stopped")
            assert details(app_id)["pid"] == pid
            os.killpg(pid, signal.SIGCONT)
            wait("suspension diagnostic clears", lambda: details(app_id).get("launch_error") is None)
            paused.discard(pid)

        def stop(app_id):
            pid = details(app_id)["pid"]
            tracked = descendants(pid) | {pid}
            api(f"/api/apps/{app_id}/stop", "POST")
            wait("process tree exits", lambda: all(not alive(child) for child in tracked), timeout=8)
            assert details(app_id)["status"] == "stopped"
            apps.discard(app_id)

        if web_only:
            statuses = {p["id"]: p["installation"]["status"] for p in api("/api/apps/desktop-presets")["presets"]
                        if p.get("installation")}
            assert statuses["chrome"] == "missing" and statuses["web"] == "installed", statuses
            print("PASS WebKitGTK available with google-chrome absent from manager and app PATH", flush=True)
            web_apps(api, details, stop, apps)
            successful = True
            return

        chrome_id = "builtin-chrome"
        apps.add(chrome_id)
        api(f"/api/apps/{chrome_id}/start", "POST")
        generation = wait_window(api, chrome_id)
        chrome = details(chrome_id)
        check_detached(chrome["pid"])
        with urllib.request.urlopen(f"http://127.0.0.1:{chrome_port}/json/version", timeout=5) as response:
            assert "Chrome/" in json.load(response)["Browser"]
        pause_resume(chrome_id, chrome["pid"])
        stop(chrome_id)
        print("PASS real Chrome opens a Wayland window, reports suspension/resume and stops its tree", flush=True)

        apps.add(chrome_id)
        api(f"/api/apps/{chrome_id}/start", "POST")
        previous_generation = wait_window(api, chrome_id, generation)
        assert details(chrome_id)["pid"] != chrome["pid"]
        stop(chrome_id)
        print("PASS Chrome restarts successfully from the same foreground manager", flush=True)
        chrome_presets(api, details, stop, apps)
        web_apps(api, details, stop, apps)

        report_path = work / "service-report.json"
        fixture = work / "service.py"
        fixture.write_text(
            "import json,os,pathlib,subprocess,signal,sys\n"
            "child=subprocess.Popen(['/bin/sleep','60'])\n"
            "def stop(*_):\n child.terminate();child.wait(timeout=3);sys.exit(0)\n"
            "signal.signal(signal.SIGTERM,stop)\n"
            "pathlib.Path(sys.argv[1]).write_text(json.dumps({"
            "'pid':os.getpid(),'child':child.pid,'home':os.environ['HOME'],"
            "'profile':os.environ.get('PROFILE_FIXTURE'),"
            "'profile_home':os.environ.get('PROFILE_FIXTURE_HOME')}))\n"
            "signal.pause()\n")
        created = api("/api/apps", "POST", {
            "name": "Controlling TTY service fixture", "app_type": "background",
            "launch_command": shlex.join(["exec", sys.executable, str(fixture), str(report_path)])})
        service_id = created["app"]["id"]
        apps.add(service_id)
        api(f"/api/apps/{service_id}/start", "POST")
        report = wait("service report", lambda: json.loads(report_path.read_text()))
        check_detached(report["pid"])
        assert report["profile"] == "guarded-bashrc", report
        assert report["profile_home"] == str(home), report
        assert report["home"] == str(Path(env["IVNC_HOME"]) / "apps" / service_id / "home"), report
        pause_resume(service_id, report["pid"])
        stop(service_id)
        print("PASS background service loads guarded rc, preserves HOME and stops its detached group", flush=True)

        api(f"/api/apps/{chrome_id}/sharing", "PUT", {"enabled": True, "password": "local-session-fixture"})
        apps.add(chrome_id)
        api(f"/api/apps/{chrome_id}/start", "POST")

        wait_window(api, chrome_id, previous_generation)
        worker = details(chrome_id)
        assert worker["status"] == "running", worker
        check_detached(worker["pid"])
        pause_resume(chrome_id, worker["pid"])
        stop(chrome_id)
        print("PASS shared Chrome opens a real window and its supervisor still owns and stops the tree", flush=True)
        successful = True
    finally:
        for pid in paused:
            try:
                os.killpg(pid, signal.SIGCONT)
            except ProcessLookupError:
                pass
        for app_id in apps:
            try:
                api(f"/api/apps/{app_id}/stop", "POST")
            except OSError:
                pass
        if server is not None and server.poll() is None:
            server.terminate()
            try:
                server.wait(timeout=8)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait(timeout=3)
        os.close(master)
        if slave is not None:
            os.close(slave)
        if successful and not os.environ.get("KEEP_TMP"):
            shutil.rmtree(work)
        else:
            print(f"Artifacts: {work}", flush=True)


if __name__ == "__main__":
    main()
