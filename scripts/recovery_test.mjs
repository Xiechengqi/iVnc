import test from 'node:test';
import assert from 'node:assert/strict';
import { createRecovery } from '../web/ivnc/recovery.mjs';

function fixture({ child = false, random = () => 0.5, initialUi = '1', storage = new Map() } = {}) {
    let time = 10000, serial = 0;
    const tasks = new Map(), requests = [], probes = [], heads = [], availability = [], connecting = [];
    const sockets = [];
    const count = (event, window) => sockets.filter(socket => socket[event] > time - window).length;
    const host = new EventTarget();
    const schedule = (fn, delay, repeat) => {
        tasks.set(++serial, { fn, at: time + delay, repeat: repeat && delay });
        return serial;
    };
    const response = (status, data) => ({ status, ok: status === 200, json: async () => data });
    const wait = (delay, signal) => new Promise((resolve, reject) => {
        const timer = schedule(resolve, delay);
        signal.addEventListener('abort', () => { tasks.delete(timer); reject(); });
    });
    Object.assign(host, {
        document: Object.assign(new EventTarget(), { hidden: false }),
        navigator: { connection: new EventTarget() },
        location: { protocol: 'https:', host: 'local.test:8008', reload() { host.loads++; } }, top: child ? {} : host,
        sessionStorage: {
            getItem: key => storage.get(key) ?? null,
            setItem: (key, value) => storage.set(key, value),
        },
        setInterval: (fn, delay) => schedule(fn, delay, true),
        setTimeout: (fn, delay) => schedule(fn, delay, false),
        clearInterval: id => tasks.delete(id), clearTimeout: id => tasks.delete(id),
        loads: 0, uiVersion: '1', route: 'ok', token: 200, httpDelay: 0, probeDelay: 0,
        WebSocket: class extends EventTarget {
            static CONNECTING = 0;
            readyState = 0;
            constructor(url) {
                super();
                this.url = url;
                this.created = time;
                // Use Chrome's shorter retention for successes and longer one
                // for failures. The scheduler must allow another 10 s of margin.
                this.failures = count('failed', 200000);
                this.successes = count('opened', 90000);
                this.queued = connecting.length;
                const exponent = this.queued + 1 + this.failures / (count('opened', 100000) + 1);
                this.delay = Math.floor((1000 + 4000 * random()) * 2 ** Math.min(exponent, 16) / 65536);
                this.syns = [];
                sockets.push(this);
                this.probe = new URL(url).pathname === '/health';
                if (this.probe) probes.push(this);
                // All sockets in this fixture go to one address. Only the
                // first CONNECTING socket gets to send a SYN (RFC 6455 §4.1).
                if (connecting.push(this) === 1) this.start();
            }
            start() {
                const wait = this.created + this.delay - time;
                if (wait > 0) this.task = schedule(() => this.syn(), wait);
                else this.syn();
            }
            syn() {
                this.time ??= time;
                this.syns.push(time);
                const route = this.probe ? host.probeRoute ?? host.route : host.route;
                if (route === 'hang') {
                    this.task = schedule(() => this.syn(), 1000 * 2 ** (this.syns.length - 1));
                    return;
                }
                this.task = schedule(() => {
                    this.release();
                    if (route === 'refused' || route === 'proxy') {
                        this.dispatchEvent(new Event('error'));
                        this.close();
                    } else {
                        this.readyState = 1;
                        this.opened = time;
                        this.dispatchEvent(new Event('open'));
                    }
                }, host.probeDelay);
            }
            release() {
                const index = connecting.indexOf(this);
                if (index >= 0) connecting.splice(index, 1);
                if (index === 0) connecting[0]?.start();
            }
            close() {
                if (this.closed) return;
                this.readyState = 3;
                this.closed = time;
                if (!this.opened) this.failed = time;
                tasks.delete(this.task);
                this.release();
                this.dispatchEvent(new Event('close'));
            }
        },
        async fetch(path, { cache, signal, method }) {
            assert.equal(cache, 'no-store');
            if (method === 'HEAD') {
                heads.push({ path, time, signal });
                if (host.headDelay) await wait(host.headDelay, signal);
                return response(host.token);
            }
            assert.equal(path, '/clients');
            const request = { time, signal };
            requests.push(request);
            signal.addEventListener('abort', () => { request.aborted = time; });
            if (host.route === 'hang') await new Promise((resolve, reject) => {
                request.resume = resolve;
                signal.addEventListener('abort', reject);
            });
            switch (host.route) {
                case 'refused':
                    if (host.httpDelay) await wait(host.httpDelay, signal);
                    throw Error('connection refused');
                case 'proxy': return response(200, {});
                case 'login':
                    host.__ivncAuthRedirecting = true; // the auth-client fetch wrapper
                    host.dispatchEvent(new Event('ivnc-auth-ended'));
                    return response(401);
                default:
                    if (host.httpDelay) await wait(host.httpDelay, signal);
                    return response(200, { webrtc_sessions: 7, ui_version: host.uiVersion, version: host.version });
            }
        },
    });
    const recovery = createRecovery(host, initialUi, () => time, random);
    host.addEventListener('ivnc-auth-ended', recovery.destroy);
    recovery.onAvailability(up => availability.push(up));
    function add(view = null, onReplace) {
        const log = { ping: 0, abort: 0, expired: 0, changed: [], replaced: [] };
        const peer = recovery.addPeer({
            view, changed: status => log.changed.push(status),
            replace: () => { log.replaced.push(time); onReplace?.(); },
            expired: reason => { log.expired++; log.reason = reason; },
            abort: () => log.abort++, ping: () => { log.ping++; if (host.reply) peer.alive(); },
        });
        return Object.assign(peer, { log });
    }
    async function advance(ms) {
        const until = time + ms;
        for (;;) {
            // Drain fetch, json and any completion callbacks between timer tasks.
            for (let i = 0; i < 5; i++) await Promise.resolve();
            const [id, task] = [...tasks.entries()].sort((a,b) => a[1].at - b[1].at)[0] || [];
            if (!task || task.at > until) break;
            time = Math.max(time, task.at);
            if (task.repeat) task.at = time + task.repeat;
            else tasks.delete(id);
            task.fn();
        }
        time = until;
    }
    return {
        host, recovery, requests, probes, heads, availability, add, advance, count, now: () => time,
        async healthy(ms = 300000) {
            host.reply = true;
            await advance(ms);
            host.reply = false;
        },
        sleep: ms => { time += ms; },
        hide(hidden) {
            host.document.hidden = hidden;
            host.document.dispatchEvent(new Event('visibilitychange'));
        },
    };
}

test('a short stall, static screen, muted preview and busy channel do not reset', async () => {
    const f = fixture();
    const peer = f.add(); peer.alive();
    await f.advance(980);
    f.host.route = 'hang';
    await f.advance(1500);
    f.host.route = 'ok'; peer.alive();
    f.host.reply = true;
    await f.advance(300000);
    assert(peer.log.ping > 100);
    f.host.reply = false;
    for (let i = 0; i < 90; i++) { await f.advance(2000); peer.alive(); }
    assert.deepEqual(peer.log.changed, []);
    assert.deepEqual(peer.log.replaced, []);
    assert.equal(f.recovery.sessions, 7);
});

test('slow initial negotiation and active RTP while control replies queue stay quiet', async () => {
    const f = fixture();
    const p = f.add();
    p.negotiating();
    await f.advance(4500);
    p.alive();
    for (let i = 0; i < 180; i++) {
        const start = f.now();
        await f.advance(1000);
        p.traffic(start);
    }
    assert.deepEqual(p.log.changed, []);
    assert.deepEqual(p.log.replaced, []);
});

test('a far link has full startup deadlines and later adapts to measured RTT', async () => {
    const f = fixture();
    f.host.httpDelay = 3200; // Four round trips on a new TLS connection.
    const p = f.add();
    await f.advance(9500);
    p.negotiating();
    await f.advance(19000);
    p.negotiating();
    await f.advance(19000);
    p.alive();
    assert.equal(p.log.abort, 0);
    assert.deepEqual(p.log.changed, []);
    assert.deepEqual(f.availability, []);
    assert.equal(f.recovery.sessions, 7);

    f.host.reply = true;
    f.host.httpDelay = 800;
    await f.advance(20000);
    assert.equal(f.recovery.socketTimeout(), 4000);
    p.start();
    await f.advance(3500);
    p.negotiating();
    await f.advance(7500);
    p.alive();
    assert.equal(p.log.abort, 0);
    assert.deepEqual(f.availability, []);
    f.host.httpDelay = 30;
    await f.advance(10000);
    assert.equal(f.recovery.socketTimeout(), 2100);
});

test('repeated misses grow the connection and negotiation budgets until the peer opens', async () => {
    const f = fixture();
    const p = f.add(); p.alive();
    p.start();
    await f.advance(2500);
    assert.equal(p.log.abort, 1);
    assert.equal(p.log.replaced.length, 1);
    await f.advance(3500); // Too slow for the original socket deadline.
    assert.equal(p.log.abort, 1);
    p.negotiating();
    await f.advance(7000);
    assert.equal(p.log.abort, 1);
    await f.advance(3000);
    assert.equal(p.log.abort, 2);
    assert.equal(p.log.replaced.length, 2);
    await f.advance(6500);
    assert.equal(p.log.abort, 2);
    p.alive();
    p.start();
    await f.advance(2500);
    assert.equal(p.log.abort, 3);
});

test('a slow authenticated check and view validation both get longer after a timeout', async () => {
    const f = fixture();
    f.host.reply = true;
    const p = f.add('/app-view/a/'); p.alive();
    f.host.httpDelay = 1800;
    await f.advance(3500);
    assert.equal(f.requests[0].signal.aborted, true);
    assert.equal(f.probes.length, 1);
    assert.equal(f.recovery.sessions, 7);
    assert.deepEqual(p.log.changed, []);
    f.host.httpDelay = 30;
    await f.advance(10000);
    f.host.headDelay = 3000;
    p.socketClosed();
    await f.advance(7500);
    assert(f.heads[0].signal.aborted);
    assert.equal(f.heads.length, 2);
    assert.equal(p.log.replaced.length, 1);
});

test('a fresh upgrade revives all peers while HTTP is still stuck in SYN back-off', async () => {
    const f = fixture();
    f.host.location.protocol = 'http:';
    const peers = [f.add(), f.add('/app-view/a/'), f.add('/app-view/b/')];
    for (const p of peers) p.alive();
    await f.healthy();
    f.host.route = 'hang';
    await f.advance(17000);
    const before = f.probes.length;
    const patient = f.requests.at(-1);
    const back = f.now();
    f.host.probeRoute = 'ok';
    f.host.probeDelay = 60;
    await f.advance(2000);
    assert(f.probes.length <= before + 1);
    assert(f.probes.at(-1).opened >= back);
    assert.equal(f.probes.at(-1).url, 'ws://local.test:8008/health');
    assert(f.probes.every(p => p.closed));
    assert.equal(f.requests.at(-1), patient);
    assert(!patient.signal.aborted);
    assert.equal(f.heads.length, 0);
    for (const p of peers) {
        assert.equal(p.log.replaced.length, 1);
        assert(p.log.replaced[0] - back < 2000);
        assert.equal(p.log.expired, 0);
        p.alive();
    }
    f.host.route = 'ok';
    f.host.uiVersion = '2';
    patient.resume();
    await f.advance(0);
    assert.equal(f.host.loads, 1);
});

test('a patient HTTP answer wins on a newly slow path, and hiding cancels both checks', async () => {
    const f = fixture();
    const p = f.add(); p.alive();
    await f.healthy();
    f.host.route = 'hang';
    await f.advance(5000);
    const old = f.probes.slice();
    f.hide(true);
    assert(old.every(p => p.closed));
    assert(f.requests.at(-1).signal.aborted);
    const count = f.requests.length;
    f.host.dispatchEvent(new Event('online'));
    await f.advance(5000);
    assert.equal(f.requests.length, count);
    assert.equal(f.probes.length, old.length);
    old.at(-1).dispatchEvent(new Event('open'));
    assert(f.recovery.offline);
    f.host.route = 'ok';
    f.host.httpDelay = f.host.probeDelay = 8500;
    f.hide(false);
    assert.equal(f.probes.at(-1).time, f.now());
    const patient = f.requests.at(-1);
    assert.equal(patient.time, f.now());
    await f.advance(8500);
    assert(f.probes.length >= old.length + 8);
    assert(!patient.signal.aborted);
    assert.equal(f.requests.length, count + 1);
    assert.equal(f.recovery.sessions, 7);
    assert.equal(f.recovery.offline, false);
    assert(f.probes.every(p => p.closed));
    assert.equal(f.recovery.socketTimeout(), 10000);
    await f.advance(900);
    assert.equal(p.log.replaced.length, 1);
});

for (const delay of [450, 2820]) test('both checks retry promptly after a ' + delay + 'ms network failure', async () => {
    const f = fixture();
    const p = f.add();
    f.host.httpDelay = 1300; // A five-second socket slot on this path.
    await f.advance(1600);
    p.alive();
    await f.healthy(240000);
    const start = f.now();
    f.host.route = 'refused';
    f.host.httpDelay = f.host.probeDelay = delay;
    await f.advance(90000);
    // The first failed poll starts both checks. ARP may fail both together.
    const [, patient, retry] = f.requests.filter(r => r.time > start);
    const [probe, replacement] = f.probes.filter(p => p.created >= patient.time);
    assert.equal(probe.created, patient.time);
    assert.equal(probe.failed - probe.created, delay);
    for (const time of [replacement.created, retry.time]) {
        if (delay >= 1100) assert.equal(time, probe.failed);
        else assert(time - probe.created >= 1100 && time - probe.created < 1250);
    }
    withinBudget(f.probes);
    const late = [...f.requests.map(r => r.time), ...f.probes.map(p => p.created)]
        .filter(t => t >= patient.time + 60000).sort((a, b) => a - b);
    assert(late.length >= 2);
    assert(late.slice(1).every((t, i) => t - late[i] >= 5000));
});

test('one slow poll leaves the quick gap sized for the established path', async () => {
    const f = fixture();
    f.add().alive();
    f.host.httpDelay = 600;
    await f.healthy(3000);
    f.host.httpDelay = 1400;
    await f.healthy(1750);
    assert.equal(f.recovery.socketTimeout(), 7000);
    f.host.route = 'hang';
    await f.advance(10000);
    const gap = f.probes[1].created - f.probes[0].created;
    assert(gap >= 2400 && gap < 2550, 'quick gap was ' + gap + ' ms');
});

test('quick handshakes use the last good latency and never grow with misses', async () => {
    const f = fixture();
    const p = f.add(); p.alive();
    f.host.reply = true;
    f.host.httpDelay = 800;
    await f.advance(3500);
    f.host.route = 'hang';
    await f.advance(16000);
    assert(f.probes.length >= 4);
    for (const probe of f.probes.slice(0, -1)) {
        const duration = probe.closed - probe.time;
        assert(duration >= 3 * 800 && duration <= 5 * 800);
    }
    f.host.probeRoute = 'ok';
    f.host.probeDelay = 2500;
    await f.advance(6500);
    assert(!f.recovery.offline);
    assert.deepEqual(p.log.replaced, []);
});

test('signaling and terminal handshakes preempt probes and block new ones until both finish', async () => {
    const f = fixture();
    f.host.route = 'hang';
    f.add().alive();
    await f.advance(3000);
    const count = f.probes.length;
    const signal = f.recovery.openSocket('wss://local.test:8008/webrtc/signaling/');
    const terminal = f.recovery.openSocket('wss://local.test:8008/terminal/ws');
    assert.equal(f.probes.at(-1).closed, f.now());
    assert.equal(signal.time, signal.created);
    assert.equal(terminal.time, undefined);
    await f.advance(2500);
    f.host.dispatchEvent(new Event('online'));
    assert.equal(f.probes.length, count);
    f.host.route = 'ok';
    f.host.probeDelay = 2000;
    signal.close();
    assert.equal(terminal.time, f.now());
    f.host.navigator.connection.dispatchEvent(new Event('change'));
    await f.advance(1900);
    assert.equal(f.probes.length, count);
    await f.advance(400);
    assert.equal(f.probes.length, count + 1);
    assert.equal(f.probes.at(-1).time, f.probes.at(-1).created);
    f.recovery.destroy();
    assert(f.probes.at(-1).closed);
    assert(f.requests.at(-1).signal.aborted);
});

test('a late network hint does not put a successful upgrade back behind HTTP', async () => {
    const f = fixture();
    f.host.route = 'hang';
    const p = f.add(); p.alive();
    await f.advance(5000);
    f.host.probeRoute = 'ok';
    f.host.dispatchEvent(new Event('online'));
    await f.advance(200);
    f.host.navigator.connection.dispatchEvent(new Event('change'));
    await f.advance(800);
    assert.equal(p.log.replaced.length, 1);
    assert.equal(f.requests.length, 2);
    assert(!f.requests[1].signal.aborted);
});

test('a peer that closes during grace still reconnects ahead of the patient request', async () => {
    const f = fixture();
    f.host.route = 'hang';
    const p = f.add('/app-view/a/'); p.alive();
    await f.advance(5000);
    f.host.probeRoute = 'ok';
    f.host.dispatchEvent(new Event('online'));
    await f.advance(200);
    p.socketClosed();
    await f.advance(800);
    assert.equal(p.log.replaced.length, 1);
    assert.equal(f.heads.length, 0);
    assert(!f.requests.at(-1).signal.aborted);
});

test('a new failed check during grace keeps the original peer', async () => {
    const f = fixture();
    f.host.route = 'refused';
    const p = f.add(); p.alive();
    await f.advance(4000);
    f.host.route = 'ok';
    await f.recovery.check();
    await f.advance(200);
    f.host.route = 'hang';
    const check = f.recovery.check();
    await f.advance(2000);
    assert.equal(await check, false);
    assert.deepEqual(p.log.replaced, []);
    f.host.route = 'ok';
    f.host.dispatchEvent(new Event('online'));
    await f.advance(450);
    p.alive();
    await f.advance(1000);
    assert.deepEqual(p.log.replaced, []);
});

function withinBudget(probes) {
    for (const p of probes) {
        assert.equal(p.queued, 0, 'a probe queued behind another socket');
        assert((p.failures + 1) / (p.successes + 1) <= 10, 'probe exceeded the rolling budget');
    }
}

test('healthy checks are shared, quiet on failure and suspended while hidden, offline or negotiating', async () => {
    const f = fixture();
    f.host.reply = true;
    const p = f.add(); p.alive();
    const view = f.add('/app-view/1/');
    view.negotiating();
    await f.advance(15000);
    assert.equal(f.probes.length, 0);
    view.alive();
    await f.advance(90000);
    assert(f.probes.length >= 8 && f.probes.length <= 10);
    assert(f.probes.every(probe => probe.opened && probe.closed === probe.opened));
    f.host.probeRoute = 'refused';
    await f.advance(10000);
    assert(f.probes.at(-1).failed);
    assert.deepEqual(f.availability, []);
    assert.deepEqual(p.log.replaced, []);
    assert.deepEqual(view.log.replaced, []);
    const count = f.probes.length;
    f.host.navigator.onLine = false;
    await f.advance(20000);
    assert.equal(f.probes.length, count);
    f.host.navigator.onLine = true;
    f.host.probeRoute = 'hang';
    await f.advance(500);
    assert.equal(f.probes.length, count + 1);
    f.hide(true);
    assert(f.probes.at(-1).closed);
    const polls = f.requests.length;
    await f.advance(360000);
    assert.equal(f.probes.length, count + 1);
    assert.equal(f.requests.length, polls);
});

test('a real handshake blocks a due healthy check and preempts one already in flight', async () => {
    const f = fixture();
    f.add().alive();
    f.host.reply = true;
    await f.advance(8000);
    f.host.probeDelay = 3000;
    const signal = f.recovery.openSocket('wss://local.test:8008/webrtc/signaling/');
    await f.advance(3500);
    assert(signal.opened);
    assert.equal(f.probes.length, 0);
    await f.advance(9000);
    assert.equal(f.probes.length, 1);
    assert(!f.probes[0].closed);
    const terminal = f.recovery.openSocket('wss://local.test:8008/terminal/ws');
    assert.equal(f.probes[0].closed, f.now());
    assert.equal(terminal.queued, 0);
    assert.deepEqual(f.availability, []);
});

test('a late close after a silent frame removal cannot spend the handshake budget twice', async () => {
    const f = fixture();
    f.add().alive();
    const view = f.recovery.openSocket('wss://local.test:8008/app-view/a/webrtc',
        class extends EventTarget { readyState = 0; });
    view.readyState = 3;
    await f.healthy(10000);
    assert.equal(f.probes.length, 1);
    assert(f.probes[0].opened);
    view.dispatchEvent(new Event('close'));
    f.host.route = 'hang';
    await f.advance(30000);
    assert.equal(f.probes.length - 1, 19);
});

test('a real open, an error followed by close and a cancellation each count once', async () => {
    const f = fixture();
    f.add().alive();
    const url = 'wss://local.test:8008/terminal/ws';
    const terminal = f.recovery.openSocket(url);
    await f.advance(0);
    terminal.close();
    f.host.route = 'refused';
    f.recovery.openSocket(url);
    await f.advance(0);
    f.host.route = 'hang';
    f.recovery.openSocket(url).close();
    await f.advance(30000);
    assert.equal(f.probes.length, 18);
    withinBudget(f.probes);
});

test('repeated hints get a single extra attempt without holding back real connections', async () => {
    const f = fixture();
    const p = f.add(); p.alive();
    f.host.route = 'hang';
    await f.advance(15000);
    assert.equal(f.probes.length, 10);
    withinBudget(f.probes);
    f.host.dispatchEvent(new Event('online'));
    f.host.navigator.connection.dispatchEvent(new Event('change'));
    p.retry();
    assert.equal(f.probes.length, 11);
    assert.equal(f.probes.at(-1).failures, 10);
    f.host.route = 'ok';
    const signal = f.recovery.openSocket('wss://local.test:8008/webrtc/signaling/');
    await f.advance(500);
    assert(signal.opened);
    assert.equal(signal.queued, 0);
});

for (const seconds of [5, 20, 60]) test('an aged page recovers promptly from a ' + seconds + 's black hole', async () => {
    const f = fixture();
    let signal;
    const desktop = f.add(null, () => { signal = f.recovery.openSocket('wss://local.test:8008/webrtc/signaling/'); });
    const peers = [desktop, ...Array.from({ length: 6 }, (_, i) => f.add('/app-view/' + i + '/'))];
    for (const peer of peers) peer.alive();
    await f.healthy();
    assert(f.count('opened', 90000) >= 8);
    const start = f.now();
    f.host.route = 'hang';
    await f.advance(3000);
    for (const peer of peers) assert.deepEqual(peer.log.changed, ['offline']);
    await f.advance(seconds * 1000 - 3000);
    const requests = f.requests.filter(r => r.time > start);
    const probes = f.probes.filter(p => p.created > start);
    assert(requests[0].signal.aborted);
    assert.equal(requests.length, 1 + Math.ceil(seconds / 10));
    for (const [i, request] of requests.slice(1, -1).entries()) {
        assert.equal(request.aborted - request.time, 10000);
        assert(requests[i + 2].time >= request.aborted);
    }
    assert(!requests.at(-1).signal.aborted);
    assert(probes.length > 1);
    assert(probes.every(p => p.url === 'wss://local.test:8008/health'));
    const syns = probes.flatMap(p => p.syns);
    assert(syns.slice(1).every((time, i) => time - syns[i] <= 1250));
    assert.equal(probes.filter(p => !p.closed).length, 1);
    assert.equal(f.heads.length, 0);
    for (const peer of peers) assert.deepEqual(peer.log.replaced, []);
    const back = f.now();
    f.host.route = 'ok';
    f.host.probeDelay = 60;
    await f.advance(2200);
    withinBudget(f.probes);
    assert(f.probes.every(p => p.closed));
    assert(f.probes.at(-1).opened - back <= 1350);
    assert.equal(f.heads.length, 0);
    for (const peer of peers) {
        assert.equal(peer.log.replaced.length, 1);
        assert(peer.log.replaced[0] - back < 2200);
        peer.alive();
        assert.deepEqual(peer.log.changed, ['offline', 'reconnecting', null]);
    }
    assert.deepEqual(f.availability, [false, true]);
    assert.equal(f.host.loads, 0);
    assert(signal.opened - signal.created <= 200);
    assert(signal.opened - back <= 2500);
});

test('a new path replaces a silent peer, but a reply during grace keeps the original', async () => {
    const f = fixture();
    const a = f.add(), b = f.add();
    a.alive(); b.alive();
    await f.advance(1500);
    f.host.navigator.connection.dispatchEvent(new Event('change'));
    assert.equal(f.requests.at(-1).time, f.now());
    await f.advance(750);
    b.alive();
    await f.advance(1000);
    assert.equal(a.log.replaced.length, 1);
    assert.deepEqual(a.log.changed, ['reconnecting']);
    assert.deepEqual(b.log.replaced, []);
    assert.deepEqual(b.log.changed, []);
    a.alive();
    assert.deepEqual(a.log.changed, ['reconnecting', null]);
    f.host.route = 'refused';
    await f.advance(4000);
    f.host.route = 'ok'; f.host.dispatchEvent(new Event('online'));
    await f.advance(500); a.alive(); b.alive();
    await f.advance(1000);
    assert.equal(a.log.replaced.length, 1);
    assert.deepEqual(b.log.replaced, []);
});

test('hidden timers and wake gaps do not count as silence, visibility probes at once', async () => {
    const f = fixture();
    const p = f.add(); p.alive();
    f.host.route = 'hang';
    await f.advance(500);
    f.hide(true);
    assert(f.requests[0].signal.aborted);
    f.host.dispatchEvent(new Event('online'));
    await f.advance(360000);
    assert.equal(f.requests.length, 1);
    f.host.route = 'ok'; f.host.reply = true;
    f.hide(false);
    assert.equal(f.requests.at(-1).time, f.now());
    await f.advance(2000);
    f.sleep(90000);
    await f.advance(0);
    assert.equal(f.requests.at(-1).time, f.now());
    await f.advance(5000);
    assert.deepEqual(p.log.replaced, []);
    assert.deepEqual(p.log.changed, []);
    f.recovery.destroy();
    const count = f.requests.length;
    f.host.dispatchEvent(new Event('online'));
    await f.advance(5000);
    assert.equal(f.requests.length, count);
});

test('after the first minute a long outage costs at most one request per five seconds', async () => {
    const f = fixture();
    const p = f.add(); p.alive();
    f.host.route = 'refused';
    await f.advance(2 * 3600000);
    const late = [...f.requests, ...f.probes].filter(r => r.time > 75000).sort((a,b) => a.time - b.time);
    assert(late.length > 1200 && late.length < 1440);
    assert(late.slice(1).every((r,i) => r.time - late[i].time >= 5000));
    assert.deepEqual(p.log.changed, ['offline']);
    assert.deepEqual(p.log.replaced, []);
    f.host.route = 'ok';
    f.host.dispatchEvent(new Event('online'));
    await f.advance(1000);
    assert.equal(p.log.replaced.length, 1);
});

for (const warm of [false, true]) test('ten minutes of loss stay within budget ' + (warm ? 'after five healthy minutes' : 'without earned successes'), async () => {
    const f = fixture();
    f.add().alive();
    if (warm) await f.healthy();
    f.host.route = 'hang';
    const start = f.now();
    await f.advance(600000);
    withinBudget(f.probes);
    const outage = f.probes.filter(p => p.created > start);
    if (!warm) assert.equal(outage.filter(p => p.created - start < 200000).length, 10);
    assert(outage.some(p => p.syns.length === 5 && p.closed - p.created >= 20000));
    assert(outage.some(p => p.created - start > 400000));
    const late = [...outage.map(p => p.created), ...f.requests.map(r => r.time)]
        .filter(t => t - start >= 65000).sort((a,b) => a - b);
    assert(late.length > 45);
    assert(late.slice(1).every((t,i) => t - late[i] >= 5000));
    assert(outage.filter(p => p.created - start >= 65000 && p.closed)
        .every(p => p.closed - p.created >= 5000 && p.closed - p.created <= 20200));
});

for (const delay of [0, 120]) test('60s of ' + (delay ? 'server refusals' : 'interface loss') + ' after five healthy minutes use fetch alone', async () => {
    const f = fixture();
    let signal;
    const p = f.add(null, () => { signal = f.recovery.openSocket('wss://local.test:8008/webrtc/signaling/'); });
    p.alive();
    await f.healthy();
    const count = f.probes.length, initial = f.requests.length;
    f.host.navigator.onLine = delay > 0;
    f.host.httpDelay = delay;
    f.host.route = 'refused';
    await f.advance(60000);
    assert.equal(f.probes.length, count);
    assert(f.requests.length - initial >= 50);
    const back = f.now();
    f.host.navigator.onLine = true;
    f.host.httpDelay = 30;
    f.host.probeDelay = 60;
    f.host.route = 'ok';
    await f.advance(1500);
    assert.deepEqual(f.availability, [false, true]);
    assert.equal(f.host.loads, 0);
    await f.advance(600);
    assert.equal(p.log.replaced.length, 1);
    assert(signal.opened - signal.created <= 200);
    assert(signal.opened - back <= 3000);
});

test('the first stalled fetch after fast refusals stays patient and starts socket checks promptly', async () => {
    const f = fixture();
    f.add().alive();
    f.host.route = 'refused';
    await f.advance(5000);
    assert.equal(f.probes.length, 0);
    f.host.route = 'hang';
    await f.advance(1500);
    const patient = f.requests.at(-1);
    const delay = f.probes[0].created - patient.time;
    assert(delay >= 250 && delay < 400);
    f.host.probeRoute = 'refused';
    await f.advance(2000);
    assert(f.probes.at(-1).failed);
    assert.equal(f.requests.at(-1), patient);
    assert(!patient.signal.aborted);
    f.host.route = 'ok';
    patient.resume();
    await f.advance(0);
    assert.deepEqual(f.availability, [false, true]);
});

test('backend changes and a missing UI identity preserve the page and its original comparison', async () => {
    const f = fixture();
    f.host.version = 'different-backend';
    for (const value of ['1', undefined, null, '', '1']) {
        f.host.uiVersion = value;
        assert(await f.recovery.check());
    }
    assert.equal(f.host.loads, 0);
    assert.equal(f.recovery.sessions, 7);
    f.host.uiVersion = '2';
    await f.recovery.check();
    assert.equal(f.host.loads, 1);
});

test('without startup config the first known UI identity becomes the baseline', async () => {
    const f = fixture({ initialUi: null });
    f.host.uiVersion = undefined;
    f.host.version = '0.0.0';
    assert(await f.recovery.check());
    f.host.uiVersion = 'a';
    assert(await f.recovery.check());
    assert.equal(f.host.loads, 0);
    f.host.uiVersion = 'b';
    await f.recovery.check();
    assert.equal(f.host.loads, 1);
});

test('alternating servers get one reload per UI pair across page loads in a tab', async () => {
    const storage = new Map();
    const first = fixture({ initialUi: 'a', storage });
    first.host.uiVersion = 'b';
    await first.recovery.check();
    assert.equal(first.host.loads, 1);
    // The reload can land on either server. Even matching replies between
    // mismatches must leave the guard in place.
    for (const initialUi of ['b', 'a']) {
        const f = fixture({ initialUi, storage });
        for (const value of ['a', 'b', 'a', 'b']) {
            f.host.uiVersion = value;
            assert(await f.recovery.check());
        }
        assert.equal(f.host.loads, 0);
    }
    const upgrade = fixture({ initialUi: 'b', storage });
    upgrade.host.uiVersion = 'c';
    await upgrade.recovery.check();
    assert.equal(upgrade.host.loads, 1);
});

test('blocked tab storage cannot cause a reload loop or interrupt recovery', async () => {
    const f = fixture();
    f.host.sessionStorage.setItem = () => { throw Error('quota'); };
    f.host.uiVersion = '2';
    assert(await f.recovery.check());
    Object.defineProperty(f.host, 'sessionStorage', { get() { throw Error('denied'); } });
    assert(await f.recovery.check());
    assert.equal(f.host.loads, 0);
    assert.equal(f.recovery.sessions, 7);
});

test('UI changes and login require an authenticated response, only the top page reloads once', async () => {
    for (const child of [true, false]) {
        const f = fixture({ child });
        f.add().alive(); f.host.uiVersion = '2'; f.host.route = 'proxy';
        await f.advance(4000);
        assert.equal(f.host.loads, 0);
        f.host.route = 'ok';
        await f.advance(5000);
        f.host.dispatchEvent(new Event('online'));
        await f.advance(500);
        assert.equal(f.host.loads, child ? 0 : 1);
    }
    const f = fixture();
    const p = f.add(); p.alive(); f.host.route = 'hang';
    await f.advance(5000); f.host.route = 'login';
    f.requests.at(-1).resume();
    await f.advance(5000);
    assert(f.host.__ivncAuthRedirecting);
    assert.equal(f.host.loads, 0);
    assert.deepEqual(p.log.replaced, []);
});

test('views renew once on confirmed expiry or worker change, never on a proxy failure', async () => {
    for (const code of [410, 409, 502, 403, 429]) {
        const f = fixture();
        f.host.token = code;
        const p = f.add('/app-view/one/'); p.alive(); p.socketClosed();
        await f.advance(600);
        assert.equal(f.heads.length, 1);
        assert.equal(p.log.expired, code === 502 ? 0 : 1);
        assert.equal(p.log.reason, [403, 429].includes(code) ? 'refused' : undefined);
        await f.advance(3500);
        assert.equal(p.log.expired, code === 502 ? 0 : 1);
        assert.deepEqual(p.log.replaced, []);
    }
});

test('open and negotiation deadlines, proxy close, retry, refusal and disposal', async () => {
    const f = fixture();
    const p = f.add();
    await f.advance(10500);
    assert.equal(p.log.abort, 1);
    assert.equal(p.log.replaced.length, 1);
    p.negotiating();
    await f.advance(19500);
    assert.equal(p.log.abort, 1);
    await f.advance(1000);
    assert.equal(p.log.abort, 2);
    p.alive(); p.socketClosed(); f.host.reply = true;
    const attempts = p.log.replaced.length;
    await f.advance(4000);
    assert.equal(p.log.replaced.length, attempts);
    p.stop(); p.failed();
    await f.advance(30000);
    assert.equal(p.log.replaced.length, attempts);
    p.retry();
    assert.equal(f.requests.at(-1).time, f.now());
    await f.advance(500);
    assert.equal(p.log.replaced.length, attempts + 1);
    p.destroy();
    await f.advance(5000);
    assert.equal(p.log.replaced.length, attempts + 1);
});

test('repeated opaque upgrade refusals back off even while HTTP works', async () => {
    const f = fixture();
    const p = f.add();
    p.failed();
    for (let i = 0; i < 240; i++) { await f.advance(250); p.failed(); }
    assert(p.log.replaced.length <= 7);
    assert.equal(f.host.loads, 0);
});
