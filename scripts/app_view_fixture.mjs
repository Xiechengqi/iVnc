// Local, temporary servers and private Wayland applications shared by the browser smoke tests.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { existsSync, closeSync, mkdirSync, mkdtempSync, openSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const { chromium } = createRequire(new URL('../web/ivnc/package.json', import.meta.url))('playwright');
const binary = path.resolve(process.env.IVNC_BIN || path.join(root, 'target/debug/ivnc'));
const work = mkdtempSync(path.join(tmpdir(), 'ivnc-grid-smoke-'));
const chrome = process.env.CHROME_BIN || '/usr/bin/google-chrome';
const firstColors = ['#bd2836', '#297d3a', '#3044b8', '#a13095'];
const secondColors = ['#204e8f', '#b7397e', '#dfa321', '#22733b'];
const apps = [], managers = [], channels = new Map(), loads = new Map(), keys = [], keyups = [];
const password = 'multi-app-view-smoke-only';
const listen = server => new Promise((resolve, reject) => server.once('error', reject).listen(0, '127.0.0.1', resolve));
const close = server => new Promise(resolve => { server.close(resolve); server.closeAllConnections(); });

async function wait(label, predicate, timeout = 25000) {
    const deadline = Date.now() + timeout;
    let last;
    while (Date.now() < deadline) {
        try { const value = await predicate(); if (value) return value; }
        catch (error) { last = error; }
        await delay(60);
    }
    throw Error(`${label}: ${last?.message || 'timed out'}`);
}

const managerAuth = new Map();
async function api(base, route, method = 'GET', body, expected = null) {
    const response = await fetch(base + route, { method, headers: { 'Content-Type': 'application/json', ...managerAuth.get(base) },
        body: body === undefined ? undefined : JSON.stringify(body), signal: AbortSignal.timeout(6000) });
    const result = await response.json();
    assert(expected === null ? response.ok : response.status === expected, JSON.stringify(result));
    return result;
}

const fixture = createServer((request, response) => {
    const url = new URL(request.url, 'http://localhost');
    const id = url.searchParams.get('id');
    if (url.pathname === '/events') {
        response.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache' });
        response.write(': ready\n\n');
        channels.set(id, response);
        response.on('close', () => { if (channels.get(id) === response) channels.delete(id); });
    } else if (url.pathname === '/keydown' || url.pathname === '/keyup') {
        (url.pathname === '/keydown' ? keys : keyups).push([id, url.searchParams.get('key')]);
        response.writeHead(204).end();
    } else if (url.pathname === '/loaded') {
        loads.set(id, Number(url.searchParams.get('visits')));
        response.writeHead(204).end();
    } else {
        const index = Number(id) % firstColors.length;
        response.writeHead(200, { 'Content-Type': 'text/html' });
        response.end(`<!doctype html><title>App ${id}</title><style>html{height:100%;background:${firstColors[index]}}</style>
          <script>
            const id = new URL(location.href).searchParams.get('id');
            const db = indexedDB.open('multi-app-view-smoke', 1);
            db.onupgradeneeded = () => db.result.createObjectStore('profile');
            db.onsuccess = () => {
              // Report only after Chromium has flushed the fixture data to disk.
              const tx = db.result.transaction('profile', 'readwrite', { durability: 'strict' });
              const store = tx.objectStore('profile');
              const previous = store.get('visits');
              previous.onsuccess = () => {
                const visits = (previous.result || 0) + 1;
                store.put(visits, 'visits');
                tx.oncomplete = () => fetch('/loaded?id=' + id + '&visits=' + visits);
              };
            };
            const events = new EventSource('/events?id=' + id);
            events.onmessage = e => { document.documentElement.style.background = e.data; };
            for (const type of ['keydown', 'keyup']) {
              window.addEventListener(type, e => fetch('/' + type + '?id=' + id + '&key=' + encodeURIComponent(e.key)));
            }
          </script>`);
    }
});

async function manager(name, executable = binary, { audio = false, uplink = '', input = '', tls = false, login = '' } = {}) {
    const reservation = createServer();
    await listen(reservation);
    const port = reservation.address().port;
    await close(reservation);
    const env = { ...process.env };
    for (const key of ['DISPLAY', 'WAYLAND_DISPLAY', 'PULSE_SERVER', 'DBUS_SESSION_BUS_ADDRESS']) delete env[key];
    for (const key of ['HOME', 'IVNC_HOME', 'XDG_RUNTIME_DIR', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME', 'TMPDIR']) {
        env[key] = path.join(work, name, key.toLowerCase());
        mkdirSync(env[key], { recursive: true, mode: 0o700 });
    }
    const config = path.join(work, name, 'ivnc.toml');
    const credentials = login ? `basic_auth_user="user"\nbasic_auth_password=${JSON.stringify(login)}\n` : '';
    const transfers = input ? `[input]\n${input}\n` : '';
    writeFileSync(config, `[http]\nhost="127.0.0.1"\nport=${port}\nbasic_auth_enabled=${!!login}\n${credentials}${transfers}[audio]\nenabled=${audio}\nsample_rate=48000\nchannels=2\nbitrate=128000\n[uplink]\n${uplink}\n[shell_profile]\napps=false\nterminal=false\n`);
    const log = openSync(path.join(work, name, 'ivnc.log'), 'a', 0o600);
    if (audio) {
        const pulse = spawn('pulseaudio', ['--daemonize=no', '--exit-idle-time=-1', '--disable-shm', '-n',
            '-L', 'module-native-protocol-unix', '-L', 'module-null-sink sink_name=desktop rate=48000 channels=2'],
            { env, detached: true, stdio: ['ignore', log, log] });
        managers.push(pulse);
        env.PULSE_SERVER = 'unix:' + path.join(env.XDG_RUNTIME_DIR, 'pulse/native');
        await wait('private desktop audio', () => existsSync(env.PULSE_SERVER.slice(5)), 5000);
    }
    const child = spawn(path.resolve(executable), ['--config', config, '--width', '1280', '--height', '720',
        '--proxy-enabled', 'false', '--proxy-autostart', 'false', ...(tls ? ['--tls'] : [])], { cwd: root, env, detached: true, stdio: ['ignore', log, log] });
    closeSync(log);
    managers.push(child);
    const base = `${tls ? 'https' : 'http'}://127.0.0.1:${port}`;
    if (login) managerAuth.set(base, { Authorization: 'Basic ' + Buffer.from('user:' + login).toString('base64') });
    await wait(name + ' server', () => api(base, '/api/apps'));
    return { base, env };
}

const quote = text => "'" + text.replaceAll("'", "'\\''") + "'";
async function desktop(base, number, { independent = true, sharing = false, media = false } = {}) {
    const command = [chrome, '--user-data-dir=' + path.join(work, 'chrome-' + number), '--ozone-platform=wayland',
        '--test-type', '--no-first-run', '--no-default-browser-check', '--disable-background-networking', '--no-proxy-server',
        `--app=http://127.0.0.1:${fixture.address().port}/?id=${number}`];
    if (media) command.push('--remote-debugging-port=0', '--use-fake-ui-for-media-stream', '--autoplay-policy=no-user-gesture-required');
    if (process.getuid() === 0) command.push('--no-sandbox', '--disable-setuid-sandbox');
    const { app } = await api(base, '/api/apps', 'POST', { name: 'Chrome ' + number, app_type: 'desktop',
        exec_command: 'exec ' + command.map(quote).join(' '), independent_runtime: independent });
    apps.push({ base, id: app.id });
    if (sharing) await api(base, `/api/apps/${app.id}/sharing`, 'PUT', { enabled: true, password });
    await api(base, `/api/apps/${app.id}/start`, 'POST');
    await wait('Chrome fixture ' + number, () => channels.get(String(number)) && loads.get(String(number)));
    return app.id;
}

async function remote(base, source, id, name) {
    const { app } = await api(base, '/api/apps', 'POST', { app_type: 'remote', name, password,
        url: `${source}/remote/v1/apps/${id}` });
    apps.push({ base, id: app.id });
    await api(base, `/api/apps/${app.id}/start`, 'POST');
    await wait(name + ' connected', async () => (await api(base, `/api/apps/${app.id}`)).remote_state === 'connected');
    return app.id;
}

export const startFixture = () => listen(fixture);
export async function cleanupFixture() {
    for (const { base, id } of apps.reverse()) await api(base, `/api/apps/${id}/stop`, 'POST').catch(() => {});
    for (const child of managers) {
        if (child.exitCode !== null || child.signalCode !== null) continue;
        const exited = new Promise(resolve => child.once('exit', resolve));
        try { process.kill(-child.pid, 'SIGTERM'); } catch (_) {}
        await Promise.race([exited, delay(5000, undefined, { ref: false })]);
        if (child.exitCode === null && child.signalCode === null) {
            try { process.kill(-child.pid, 'SIGKILL'); } catch (_) {}
            await exited;
        }
    }
    for (const stream of channels.values()) stream.end();
    await close(fixture);
    if (process.env.KEEP_TMP !== '1') rmSync(work, { recursive: true, force: true });
}

export { work, chrome, chromium, wait, api, manager, desktop, remote, password,
    channels, loads, keys, keyups, firstColors, secondColors };
