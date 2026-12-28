// Local only. Playwright drives the iVnc client, WebKitGTK renders the app.
import {
    work,
    remote,
    password,
    startFixture,
    cleanupFixture,
    manager,
    wait,
    api,
    chromium,
} from './app_view_fixture.mjs';
import { createServer } from 'node:http';
import assert from 'node:assert/strict';
import { createServer as httpsServer } from 'node:https';
import { readFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';

const hits = [];
const seen = (name) => hits.filter((x) => x === name).length;
let online = false,
    handshakes = 0;
execFileSync(
    'openssl',
    [
        'req',
        '-x509',
        '-newkey',
        'rsa:2048',
        '-nodes',
        '-days',
        '1',
        '-subj',
        '/CN=localhost',
        '-keyout',
        work + '/key',
        '-out',
        work + '/cert',
    ],
    { stdio: 'ignore' }
);
const tls = httpsServer({ key: readFileSync(work + '/key'), cert: readFileSync(work + '/cert') }, (req, res) => {
    hits.push('unexpected TLS request');
    res.end();
});
tls.on('connection', () => handshakes++);
const site = createServer((r, response) => {
    hits.push(r.url);
    if (!online || r.url === '/submit') return response.destroy();
    if (r.url === '/slow') {
        setTimeout(() => response.destroy(), 300);
        return;
    }
    if (r.url === '/error') {
        response.writeHead(500, { 'Content-Type': 'text/html' });
        response.end('<script>fetch("/server-error-seen")</script>');
        return;
    }
    response.writeHead(200, { 'Content-Type': 'text/html', 'Cache-Control': 'no-store' });
    if (r.url === '/login')
        return response.end(`<!doctype html><title>Sign In</title>
        <script>if (!opener) location.replace('/callback')</script>`);
    response.end(`<!doctype html><title>Web App</title><style>html{background:#269139}</style>
        <script>
        addEventListener('pageshow',()=>fetch('/show'+location.pathname));
        addEventListener('keydown',e=>{
            fetch('/key/'+e.key);
            if(e.key==='b')location.href='/b';
            if(e.key==='q') {
                location.href='/slow';
                setTimeout(()=>location.replace('/replacement'),100);
            }
            if(e.key==='p') {
                const form=document.createElement('form');
                form.method='POST';form.action='/submit';document.body.append(form);form.submit();
            }
            if(e.key==='s')location.href='https://127.0.0.1:${tls.address().port}/test?private=example';
            if(e.key==='e')location.href='/error';
        });
        addEventListener('click',()=>window.open('/login','login'));
        </script>`);
});
let browser, instance, path, otherPath;
try {
    await startFixture();
    await new Promise((resolve) => tls.listen(0, '127.0.0.1', resolve));
    await new Promise((resolve) => site.listen(0, '127.0.0.1', resolve));
    instance = await manager('WebKit');
    const { base, env } = instance;
    const url = 'http://127.0.0.1:' + site.address().port + '/a';
    const { app } = await api(base, '/api/apps', 'POST', { app_type: 'desktop', name: 'Web', url });
    path = '/api/apps/' + app.id;
    await api(base, path + '/start', 'POST');
    const launch = async () => (await api(base, path + '/launch-info')).launch_info;
    await wait('first navigation', () => seen('/a'));
    const generation = (await launch()).generation;
    online = true;
    const other = await api(base, '/api/apps', 'POST', {
        name: 'Neighbor',
        app_type: 'desktop',
        url: new URL('/neighbor', url).href,
    });
    otherPath = '/api/apps/' + other.app.id;
    await api(base, otherPath + '/start', 'POST');
    await wait('independent neighbor', () => seen('/show/neighbor'));
    browser = await chromium.launch({ headless: true, env, executablePath: process.env.CHROME_BIN });
    const desktop = await browser.newPage({ viewport: { width: 1280, height: 850 } });
    desktop.setDefaultTimeout(7000);
    await desktop.goto(base);
    await desktop.locator('#taskbar [data-app-id="' + app.id + '"]').click();
    const frame = desktop.frameLocator('.app-stream.active iframe');
    await wait('video', () => frame.locator('video').evaluate((v) => v.videoWidth && v.readyState >= 2));
    const connection = await frame.locator('video').evaluateHandle(() => window.__ivncWebRTC.peerConnection);
    const press = (key) => desktop.keyboard.press(key);
    const check = (label, predicate) => wait(label, predicate, 6500);
    const tool = async (action) => {
        await desktop.mouse.move(500, 849);
        await desktop.locator('#web-' + action).click();
    };
    await desktop.waitForTimeout(400);
    await press('F5');
    await check('retry', () => seen('/show/a'));
    assert.equal((await launch()).generation, generation);
    await frame.locator('#overlayInput').click();
    await check('in-place login callback', () => seen('/show/callback'));
    assert.equal(seen('/login'), 1);
    assert.equal(seen('/callback'), 1);
    await press('b');
    await check('navigate', () => seen('/show/b'));
    await press('Alt+ArrowLeft');
    await check('back', () => seen('/show/callback') === 2);
    await tool('forward');
    await check('forward', () => seen('/show/b') === 2);
    await tool('reload');
    await check('reload', () => seen('/show/b') === 3);
    await frame.locator('video').evaluate(() => window.focus());
    await press('Control+r');
    await check('Ctrl+R', () => seen('/show/b') === 4);
    assert.equal(await connection.evaluate((x) => !!x && x === window.__ivncWebRTC.peerConnection), true);
    assert.equal((await launch()).generation, generation);
    assert.equal(seen('/show/neighbor'), 1);
    console.log('PASS retry, redirect login, keyboard and toolbar navigation on the same WebRTC connection');

    // A superseded request must not replace the new page with a failure prompt.
    await press('q');
    await check('abandoned request', () => seen('/slow'));
    await check('replacement page', () => seen('/show/replacement'));
    await press('F5');
    await check('replacement refresh', () => seen('/show/replacement') === 2);
    assert.equal(seen('/slow'), 1);
    await press('p');
    await check('submit', () => seen('/submit'));
    await desktop.waitForTimeout(500);
    const count = seen('/show/a');
    await press('F5');
    await check('safe start page', () => seen('/show/a') > count);
    assert.equal(seen('/submit'), 1);
    await press('s');
    await check('TLS attempt', () => handshakes > 0);
    await desktop.waitForTimeout(550);
    const failed = handshakes;
    await press('F5');
    await check('TLS retry', () => handshakes > failed);
    await desktop.waitForTimeout(500);
    assert(!seen('unexpected TLS request'));
    assert(!(await api(base, path + '/logs')).logs.includes('private=example'));
    await press('e');
    await check('site error page', () => seen('/server-error-seen'));
    console.log('PASS no POST replay, no TLS exception, native HTTP error response preserved');
    const state = await api(base, path);
    const procs = execFileSync('ps', ['-o', 'pid,comm', '--sid', String(state.pid)], { encoding: 'utf8' });
    const pid = procs.match(/^\s*(\d+)\s+WebKitWeb/m)?.[1];
    assert(pid);
    const before = seen('/show/a');
    process.kill(Number(pid), 'SIGKILL');
    await wait('renderer recovery', async () => {
        const report = await launch();
        return report.window_seen && report.generation !== generation && seen('/show/a') > before;
    });
    console.log('PASS isolated renderer crash recovered through watchdog');

    await desktop.mouse.move(500, 849);
    await desktop.locator('#taskbar [data-app-id="' + other.app.id + '"]').click();
    await wait('neighbor video', () => frame.locator('video').evaluate((v) => v.videoWidth && v.readyState >= 2));
    const beforeSwitch = seen('/show/a');
    await tool('reload');
    await check('reload selected neighbor', () => seen('/show/neighbor') === 2);
    assert.equal(seen('/show/a'), beforeSwitch);
    console.log('PASS a rapid redirect and switching the active web app only affect the intended page');
    await api(base, path + '/sharing', 'PUT', { enabled: true, password });
    const entry = await manager('Entry');
    const mapped = await remote(entry.base, base, app.id, 'Remote Web');
    const phone = await browser.newPage({ hasTouch: true, isMobile: true, viewport: { width: 390, height: 820 } });
    phone.setDefaultTimeout(7000);
    await phone.goto(entry.base);
    await phone.locator('#taskbar [data-app-id="' + mapped + '"]').tap();
    const touchView = phone.frameLocator('.app-stream.active iframe');
    await wait('remote video', () => touchView.locator('video').evaluate((v) => v.videoWidth && v.readyState >= 2));
    await phone.locator('#web-reload').waitFor({ state: 'attached' });
    const beforeTap = seen('/show/a');
    await phone.locator('button.toolbar-assist').tap();
    if (!(await phone.locator('#web-reload').isVisible())) await phone.locator('.toolbar-assist-pager').tap();
    await phone.locator('#web-reload').tap();
    await check('remote toolbar', () => seen('/show/a') === beforeTap + 1);
    const signedIn = seen('/show/callback');
    await touchView.locator('#overlayInput').tap();
    await check('remote touch follows new window link', () => seen('/show/callback') === signedIn + 1);
    assert.equal(await phone.locator('#taskbar [data-app-id="' + mapped + '"] img').count(), 0);
    await api(base, path + '/sharing', 'PUT', { enabled: false });
    await phone.locator('#web-reload').waitFor({ state: 'detached' });
    await phone.close();
    console.log('PASS touch navigation on an authorized remote view and cleanup on revocation');
} catch (error) {
    console.error(hits);
    if (path)
        console.error(
            (await api(instance.base, path + '/logs')).logs
                .split('\n')
                .filter((l) => !l.includes('INFO'))
                .slice(-20)
        );
    throw error;
} finally {
    if (otherPath) await api(instance.base, otherPath + '/stop', 'POST').catch(() => {});
    if (path) await api(instance.base, path + '/stop', 'POST').catch(() => {});
    await browser?.close();
    tls.close();
    tls.closeAllConnections();
    site.close();
    site.closeAllConnections();
    await cleanupFixture();
}
