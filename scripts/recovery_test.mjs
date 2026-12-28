import test from 'node:test';
import assert from 'node:assert/strict';
import { createRecovery } from '../web/ivnc/recovery.mjs';

function fixture({ child = false, random = () => 0.5 } = {}) {
    let time = 10000, serial = 0;
    const tasks = new Map(), requests = [], heads = [], availability = [];
    const host = new EventTarget();
    const schedule = (fn, delay, repeat) => {
        tasks.set(++serial, { fn, at: time + delay, repeat: repeat && delay });
        return serial;
    };
    const response = (status, data) => ({ status, ok: status === 200, json: async () => data });
    Object.assign(host, {
        document: Object.assign(new EventTarget(), { hidden: false }),
        navigator: { connection: new EventTarget() },
        location: { reload() { host.loads++; } }, top: child ? {} : host,
        setInterval: (fn, delay) => schedule(fn, delay, true),
        setTimeout: (fn, delay) => schedule(fn, delay, false),
        clearInterval: id => tasks.delete(id), clearTimeout: id => tasks.delete(id),
        loads: 0, version: '1', route: 'ok', token: 200,
        async fetch(path, { cache, signal, method }) {
            assert.equal(cache, 'no-store');
            if (method === 'HEAD') {
                heads.push({ path, time, signal });
                return response(host.token);
            }
            assert.equal(path, '/clients');
            requests.push({ time, signal });
            switch (host.route) {
                case 'hang': return new Promise((_, reject) => signal.addEventListener('abort', reject));
                case 'refused': throw Error('connection refused');
                case 'proxy': return response(200, {});
                case 'login':
                    host.__ivncAuthRedirecting = true; // the auth-client fetch wrapper
                    host.dispatchEvent(new Event('ivnc-auth-ended'));
                    return response(401);
                default: return response(200, { webrtc_sessions: 7, version: host.version });
            }
        },
    });
    const recovery = createRecovery(host, '1', () => time, random);
    host.addEventListener('ivnc-auth-ended', recovery.destroy);
    recovery.onAvailability(up => availability.push(up));
    function add(view = null) {
        const log = { ping: 0, abort: 0, expired: 0, changed: [], replaced: [] };
        const peer = recovery.addPeer({
            view, changed: status => log.changed.push(status),
            replace: () => log.replaced.push(time),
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
        host, recovery, requests, heads, availability, add, advance, now: () => time,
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

for (const seconds of [5, 20, 60]) test('black hole for ' + seconds + 's shares one bounded poll and waits for a usable path', async () => {
    const f = fixture();
    f.host.route = 'hang';
    const peers = Array.from({ length: 7 }, (_, i) => f.add(i ? '/app-view/' + i + '/' : null));
    for (const peer of peers) peer.alive();
    await f.advance(3000);
    for (const peer of peers) assert.deepEqual(peer.log.changed, ['offline']);
    await f.advance(seconds * 1000 - 3000);
    assert(f.requests.length <= seconds);
    assert(f.requests.slice(0,-1).every(r => r.signal.aborted));
    assert.equal(f.heads.length, 0);
    for (const peer of peers) assert.deepEqual(peer.log.replaced, []);
    const back = f.now();
    f.host.route = 'ok';
    await f.advance(2400);
    assert.equal(f.heads.length, 6);
    for (const peer of peers) {
        assert.equal(peer.log.replaced.length, 1);
        assert(peer.log.replaced[0] - back < 2200);
        peer.alive();
        assert.deepEqual(peer.log.changed, ['offline', 'reconnecting', null]);
    }
    assert.deepEqual(f.availability, [false, true]);
    assert.equal(f.host.loads, 0);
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
    const late = f.requests.filter(r => r.time > 75000);
    assert(late.length > 1200 && late.length < 1440);
    assert(late.slice(1).every((r,i) => r.time - late[i].time >= 5000));
    assert.deepEqual(p.log.changed, ['offline']);
    assert.deepEqual(p.log.replaced, []);
    f.host.route = 'ok';
    f.host.dispatchEvent(new Event('online'));
    await f.advance(1000);
    assert.equal(p.log.replaced.length, 1);
});

test('version and login require an authenticated response, only the top page reloads once', async () => {
    for (const child of [true, false]) {
        const f = fixture({ child });
        f.add().alive(); f.host.version = '2'; f.host.route = 'proxy';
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
    await f.advance(2500);
    assert.equal(p.log.abort, 1);
    assert.equal(p.log.replaced.length, 1);
    p.negotiating();
    await f.advance(4500);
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
