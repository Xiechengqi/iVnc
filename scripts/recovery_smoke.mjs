// Test host only. IVNC_BIN=target/release/ivnc node scripts/recovery_smoke.mjs
// OUTAGE_SECS=75 also counts how often the page asks after the first minute.
// A small TCP relay between browser and server swallows everything for a while, as a dead network does.
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { request } from 'node:http';
import { connect, createServer } from 'node:net';
import { setTimeout as delay } from 'node:timers/promises';
import { startFixture, cleanupFixture, chrome, chromium, wait, api, manager, desktop, remote, password,
    channels, keys, keyups, firstColors, secondColors } from './app_view_fixture.mjs';

const outage = +(process.env.OUTAGE_SECS || 20);
let lost = false;
const pairs = new Set(), waiting = [];
const relay = target => createServer(socket => {
    const start = () => {
        const peer = connect(target, '127.0.0.1');
        const pair = [socket, peer];
        pairs.add(pair);
        for (const [from, to] of [[socket, peer], [peer, socket]]) {
            from.pipe(to);
            from.on('error', () => {});
            from.on('close', () => { pairs.delete(pair); to.destroy(); });
        }
        if (lost) pair.forEach(s => s.pause());
    };
    if (lost) { socket.on('error', () => {}); waiting.push([socket, start]); }
    else start();
});
function cut() { lost = true; for (const [a, b] of pairs) { a.unpipe(b); b.unpipe(a); a.pause(); b.pause(); } }
function restore() {
    lost = false;
    for (const [a, b] of pairs) { a.pipe(b); b.pipe(a); }
    for (const [socket, start] of waiting.splice(0)) if (!socket.destroyed) start();
}

const login = randomBytes(18).toString('hex');
let browser, proxy, trace;
try {
    await startFixture();
    const A = await manager('A', undefined, { login });
    const B = await manager('B');
    const ids = [await desktop(A.base, 0), await desktop(A.base, 1)];
    const shared = await desktop(B.base, 2, { sharing: true });
    ids.push(await remote(A.base, B.base, shared, 'Remote Chrome'));
    proxy = relay(new URL(A.base).port);
    await new Promise(resolve => proxy.listen(0, '127.0.0.1', resolve));
    const base = 'http://127.0.0.1:' + proxy.address().port;

    browser = await chromium.launch({ executablePath: chrome, headless: true, env: A.env });
    const page = await browser.newPage({ viewport: { width: 1280, height: 760 } });
    const signIn = async () => {
        const reply = await page.request.post(base + '/auth/login', { headers: { Origin: base }, data: { username: 'user', password: login } });
        assert(reply.ok());
        return (await reply.json()).csrf;
    };
    const csrf = await signIn();
    let documents = 0, checks = [], sockets = [];
    page.on('request', r => {
        if (r.resourceType() === 'document' && r.frame() === page.mainFrame()) documents++;
        if (new URL(r.url()).pathname === '/clients') checks.push(Date.now());
    });
    page.on('websocket', s => sockets.push([Date.now(), new URL(s.url()).pathname]));
    trace = () => ({ since: Date.now(), sockets: sockets.map(([t, p]) => [t - Date.now(), p]), checks: checks.map(t => t - Date.now()) });
    await page.goto(base);
    const tab = id => page.locator(`#taskbar [data-app-id="${id}"]`);
    const frames = () => page.evaluate(() => [...document.querySelectorAll('.app-streams iframe')].map(f => {
        const w = f.contentWindow, v = w.document.querySelector('video');
        const c = w.document.createElement('canvas'); c.width = c.height = 1;
        const x = c.getContext('2d'); if (v?.videoWidth) x.drawImage(v, v.videoWidth / 2, v.videoHeight / 2, 1, 1, 0, 0, 1, 1);
        const p = [...x.getImageData(0, 0, 1, 1).data].slice(0, 3);
        const text = w.document.querySelector('.status-bar');
        return { kept: !!w.__kept, state: w.__ivncWebRTC?.peerConnection?.connectionState, pixel: p,
            text: text?.checkVisibility() ? text.textContent : '' };
    }));
    const shows = (pixel, color) => color.slice(1).match(/../g).every((part, i) => Math.abs(parseInt(part, 16) - pixel[i]) <= 20);
    for (const [n, id] of ids.entries()) {
        await tab(id).click();
        await wait('view ' + n, async () => { const all = await frames(); return all.length > n && all.every(f => f.state === 'connected'); });
        await page.locator('.app-stream.active iframe').click();
        await wait('picture ' + n, async () => shows((await frames())[n].pixel, firstColors[n]));
    }
    await page.evaluate(() => { window.__kept = true; for (const f of document.querySelectorAll('.app-streams iframe')) f.contentWindow.__kept = true; });
    await page.keyboard.press('a');
    await wait('typing works', () => keyups.some(([id, key]) => id === '2' && key === 'a'));

    // 1. No network for a while: three applications and an open panel.
    documents = 0; keys.length = keyups.length = checks.length = sockets.length = 0;
    cut();
    const gone = Date.now();
    await wait('loss is shown', async () => /lost|断开/.test((await frames())[2].text), 5000);
    const shown = Date.now() - gone;
    const badge = await page.locator('.taskbar-network, [class*="network-quality"]').first().textContent();
    assert(/Offline|离线/.test(badge), badge);
    while (Date.now() - gone < outage * 1000) { await page.keyboard.press('b'); await delay(400); }
    ['0', '1', '2'].forEach((id, n) => channels.get(id).write(`data: ${secondColors[n]}\n\n`));
    const attempts = checks.length + sockets.length;
    const late = [...checks, ...sockets.map(s => s[0])].filter(at => at - gone > 64000).length;
    assert(late <= Math.max(0, outage - 64) / 5 * 2 + 2, `${late} attempts after the first minute`);
    const last = Date.now() - 200;
    restore();
    const back = Date.now();
    await wait('three pictures return', async () => {
        const all = await frames();
        return all.length === 3 && all.every(f => f.state === 'connected') && !all[2].text && shows(all[2].pixel, secondColors[2]);
    }, 15000);
    const recovered = Date.now() - back;
    await page.locator('.app-stream.active iframe').click();
    await page.keyboard.press('c');
    await wait('typing works again', () => keyups.some(([id, key]) => id === '2' && key === 'c'));
    for (const n of [0, 1]) { await tab(ids[n]).click(); await wait('fresh picture ' + n, async () => { const f = (await frames())[n]; return !f.text && shows(f.pixel, secondColors[n]); }, 4000); }
    await delay(1500);
    assert.equal(keys.filter(([, key]) => key === 'b').length, 0, 'keys from the outage arrived: ' + JSON.stringify(keys));
    assert.equal(documents, 0);
    assert(await page.evaluate(() => window.__kept) && (await frames()).every(f => f.kept), 'page or view was reloaded');
    const again = sockets.filter(([at, p]) => at > last && p.endsWith('/webrtc')).length;
    assert(again <= 6, 'connections after the return: ' + JSON.stringify(sockets));
    console.log(`PASS ${outage} s without network: shown after ${shown} ms, ${attempts} attempts (${late} after 64 s), 3 views back after ${recovered} ms, nothing typed late, no reload`);

    // 2. Access is withdrawn meanwhile.
    await tab(ids[2]).click();
    cut();
    await delay(6000);
    await api(B.base, `/api/apps/${shared}/sharing`, 'PUT', { enabled: false });
    sockets.length = 0;
    restore();
    await wait('withdrawn access is shown', async () => (await tab(ids[2]).locator('..').evaluate(e => e.innerHTML + e.title)).match(/ended|revoked|结束|撤|收回|auth/i), 15000);
    await delay(6000);
    const tries = sockets.filter(([, p]) => p.includes('/app-view/')).length;
    assert(tries <= 6, 'retries for a withdrawn application: ' + JSON.stringify(sockets));
    assert((await frames()).slice(0, 2).every(f => f.state === 'connected'));
    console.log(`PASS withdrawn sharing ends the view, ${tries} connections in 6 s, the other views returned`);

    // 3. Signed out meanwhile.
    cut();
    await delay(6000);
    // The cookie's name depends on the Host, so speak for the relay's address.
    const cookie = (await page.context().cookies(base)).map(c => c.name + '=' + c.value).join('; ');
    const status = await new Promise((resolve, reject) => request(A.base + '/auth/logout', { method: 'POST', headers: {
        Host: new URL(base).host, Origin: base, 'x-ivnc-csrf': csrf, Cookie: cookie } }, r => { r.resume(); resolve(r.statusCode); }).on('error', reject).end());
    assert.equal(status, 200);
    documents = 0;
    restore();
    await wait('login page', () => /\/auth\/login/.test(page.url()), 10000);
    await delay(2000);
    assert(/\/auth\/login/.test(page.url()) && documents <= 2);
    console.log('PASS signed out during the loss: login page after the return');
} catch (error) {
    for (const p of browser?.contexts()[0]?.pages() || []) {
        console.log('STATE', p.url(), JSON.stringify(await p.evaluate(() => ({ badge: document.querySelector('.taskbar-network')?.textContent, offline: window.__ivncRecovery?.offline,
            views: [...document.querySelectorAll('.app-streams iframe')].map(f => { const w = f.contentWindow, v = w.document.querySelector('video'), t = w.document.querySelector('.status-bar');
                return { parent: f.parentElement.className, title: f.title, kept: !!w.__kept, pc: w.__ivncWebRTC?.peerConnection?.connectionState, size: v?.videoWidth, time: v?.currentTime, text: t?.textContent, seen: t?.checkVisibility(), body: v ? '' : w.document.body.innerText.slice(0, 200) }; }) }))));
    }
    console.log('SOCKETS', JSON.stringify(trace?.()));
    throw error;
} finally {
    restore();
    await browser?.close();
    proxy?.close();
    await cleanupFixture();
}
