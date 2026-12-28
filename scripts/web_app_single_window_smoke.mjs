// Local only. Navigate the real WebKitGTK desktop through its WebRTC stream.
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { api, chromium, cleanupFixture, manager, startFixture, wait } from './app_view_fixture.mjs';

const cases = [
    'blank',
    'new',
    'named',
    'base',
    'dynamic',
    'shadow',
    'script',
    'delayed',
    'assign',
    'no-referrer',
    'post',
    'formtarget',
    'submit',
    'ctrl',
    'middle',
    'spa',
    'close',
    'blocked',
    'cancelled',
    'detached',
];
const visits = [],
    events = [];
const seen = (name) => events.filter((e) => e === name).length;
const color = (n) => (n % 2 ? '#ce2427' : '#269139');

function action(kind, next) {
    const button = (js) => `<button onclick="${js}">Continue</button>`;
    const link = (attrs) => `<a href="${next}" ${attrs}><span>Continue</span></a>`;
    switch (kind) {
        case 'new':
            return link('target="_new"');
        case 'named':
            return link('target="report"');
        case 'base':
            return '<base target="_blank">' + link('');
        case 'dynamic':
            return `<a target="_blank" onclick="this.href='${next}'">Continue</a>`;
        case 'detached':
            return button(`const a=document.createElement('a');a.target='_blank';a.href='${next}';a.click()`);
        case 'shadow':
            return `<div id="host"></div><script>
            document.querySelector('#host').attachShadow({mode:'open'}).innerHTML =
                '<a style="position:fixed;inset:0" href="${next}" target="_blank"><span style="display:block;height:100%">Continue</span></a>';
            </script>`;
        case 'script':
            return button(`window.open('${next}','_blank')`);
        case 'delayed':
            return button(`const p=window.open(); setTimeout(()=>p.location.href='${next}',80)`);
        case 'assign':
            return button(`const p=window.open('about:blank'); setTimeout(()=>p.location='${next}',80)`);
        case 'no-referrer':
            return button(`window.open('${next}','_blank','noopener,noreferrer')`);
        case 'post':
        case 'formtarget':
        case 'submit':
            return `<form method="post" action="${next}" ${kind === 'formtarget' ? '' : 'target="_blank"'}>
                <input type="hidden" name="proof" value="single submission">
                <button ${kind === 'formtarget' ? 'formtarget="_blank"' : ''}
                    ${kind === 'submit' ? 'type="button" onclick="this.form.submit()"' : ''}>Continue</button></form>`;
        case 'ctrl':
        case 'middle':
            return link('');
        case 'spa':
            return `<a href="/unexpected" target="_blank" onclick="
                event.preventDefault();
                history.pushState({}, '', '#detail');
                this.href='${next}';this.onclick=null;
                setTimeout(()=>{if (this.target==='_blank') fetch('/event/spa')},30)">Continue</a>`;
        case 'cancelled':
            return button(
                `const p=window.open();p.close();p.location.href='/unexpected';window.open('${next}')`
            );
        case 'close':
            return '<script>window.close()</script>' + link('target="_blank"');
        case 'blocked':
            return '<script>window.open("/unexpected")</script>' + link('target="_blank"');
        case 'blank':
            return link('target="_blank" rel="noopener"');
        case 'frame':
            return `<iframe style="position:fixed;inset:0;width:100%;height:100%;border:0" srcdoc="<a
                href='${next}' target='_blank' style='display:block;position:fixed;inset:0'>Open link</a>"></iframe>`;
        default:
            return 'Finished';
    }
}

const site = createServer(async (req, res) => {
    if (req.url.startsWith('/event/')) {
        events.push(req.url.slice('/event/'.length));
        return res.writeHead(204).end();
    }
    if (req.url === '/favicon.ico') return res.writeHead(404).end();
    const n = Number(req.url.slice(1));
    const visit = { path: req.url, method: req.method, referrer: req.headers.referer, body: '' };
    visits.push(visit);
    for await (const part of req) visit.body += part;
    res.writeHead(200, { 'Content-Type': 'text/html', 'Cache-Control': 'no-store' });
    res.end(`<!doctype html><title>Page ${n}</title>
        <style>html, button { background:${color(n)} } a, button {display:grid; place-items:center;
            position:fixed;inset:0;width:100%;height:100%;font-size:30px;color:white}</style>
        <script>
        if (location.pathname === '/0') window.name = 'single-window';
        if (window.name !== 'single-window') fetch('/event/new-context');
        addEventListener('resize',()=>{if(innerHeight < 700)fetch('/event/prompt/${n}')});
        addEventListener('pagehide',()=>navigator.sendBeacon('/event/left/${n}'));
        addEventListener('pageshow',()=>fetch('/event/shown/${n}/'+innerWidth+'x'+innerHeight+'/'+!!opener));
        addEventListener('keydown',e=>fetch('/event/key/${n}/'+e.key));
        </script><body>${action(n === cases.length ? 'frame' : cases[n], '/' + (n + 1))}</body>`);
});

let browser, base, path;
try {
    await startFixture();
    await new Promise((resolve) => site.listen(0, '127.0.0.1', resolve));
    const instance = await manager('SingleWindow');
    base = instance.base;
    const { app } = await api(base, '/api/apps', 'POST', {
        app_type: 'desktop',
        name: 'Single window',
        url: 'http://127.0.0.1:' + site.address().port + '/0',
    });
    path = '/api/apps/' + app.id;
    await api(base, path + '/start', 'POST');
    const generation = async () => (await api(base, path + '/launch-info')).launch_info.generation;
    const initial = await generation();
    browser = await chromium.launch({
        headless: true,
        env: instance.env,
        executablePath: process.env.CHROME_BIN,
    });
    const desktop = await browser.newPage({ viewport: { width: 1280, height: 850 } });
    desktop.setDefaultTimeout(7000);
    await desktop.goto(base);
    await desktop.locator('#taskbar [data-app-id="' + app.id + '"]').click();
    const frame = desktop.frameLocator('.app-stream.active iframe');
    const video = frame.locator('video');
    const screen = frame.locator('#overlayInput');
    await wait('video', () => video.evaluate((v) => v.videoWidth && v.readyState >= 2));
    const connection = await video.evaluateHandle(() => window.__ivncWebRTC.peerConnection);
    const check = (name, condition) => wait(name, condition, 6500);
    async function shown(n, count = 1) {
        await check('page ' + n, () => seen('shown/' + n + '/1280x720/false') === count);
        // Check four areas of the video. A tiny dialog can have a live WebView
        // and keyboard focus, but the stream still shows the previous page.
        await check('visible page ' + n, () =>
            video.evaluate((v, red) => {
                const c = document.createElement('canvas');
                c.width = c.height = 8;
                const ctx = c.getContext('2d');
                ctx.drawImage(v, 0, 0, 8, 8);
                return [
                    [1, 1],
                    [1, 6],
                    [6, 1],
                    [6, 6],
                ].every(([x, y]) => {
                    const [r, g] = ctx.getImageData(x, y, 1, 1).data;
                    return red ? r - g > 80 : g - r > 50;
                });
            }, n % 2)
        );
    }
    await shown(0);
    for (const [i, kind] of cases.entries()) {
        const options =
            kind === 'ctrl' ? { modifiers: ['Control'] } : kind === 'middle' ? { button: 'middle' } : {};
        await screen.click(options);
        if (kind === 'spa') {
            await check('client-side route and restored target', () => seen('spa'));
            assert.equal(visits.length, i + 1);
            assert(!seen('left/' + i));
            await screen.click();
        }
        await shown(i + 1);
        await check('previous page left ' + i, () => seen('left/' + i) === 1);
        assert.equal(visits.length, i + 2);
        const visit = visits.at(-1);
        assert.equal(visit.path, '/' + (i + 1));
        const post = ['post', 'formtarget', 'submit'].includes(kind);
        assert.equal(visit.method, post ? 'POST' : 'GET');
        assert.equal(visit.body, post ? 'proof=single+submission' : '');
        if (kind === 'no-referrer') assert(!visit.referrer);
    }
    const last = cases.length;
    await desktop.keyboard.press('k');
    await check('keyboard goes to target', () => seen('key/' + last + '/k'));
    await desktop.keyboard.press('Alt+ArrowLeft');
    await shown(last - 1, 2);
    await desktop.keyboard.press('Alt+ArrowRight');
    await shown(last, 2);
    await desktop.keyboard.press('F5');
    await shown(last, 3);
    // Subframes don't get the top-document script. A real native decision
    // must not replace the top document until the viewer confirms the link.
    await screen.click();
    await check('native confirmation', () => seen('prompt/' + last));
    await desktop.keyboard.press('F5');
    await desktop.waitForTimeout(250);
    assert(!visits.some((v) => v.path === '/' + (last + 1)));
    await screen.click({ position: { x: 1145, y: 24 } });
    await shown(last + 1);
    assert.equal(visits.filter((v) => v.path === '/' + (last + 1)).length, 1);
    assert.equal(seen('new-context'), 0);
    assert.equal(await generation(), initial);
    assert(await connection.evaluate((conn) => !!conn && conn === window.__ivncWebRTC.peerConnection));
    assert(!visits.some(({ path }) => path === '/unexpected'));
    console.log(
        'PASS',
        cases.length,
        'in-place navigations, original POST bodies, focus, video, history, iframe confirmation and WebRTC continuity'
    );
} catch (error) {
    console.error(visits.slice(-4), events.slice(-10));
    if (path)
        console.error(
            (await api(base, path + '/logs')).logs
                .split('\n')
                .filter((l) => !l.includes('INFO'))
                .slice(-8)
        );
    throw error;
} finally {
    if (path) await api(base, path + '/stop', 'POST').catch(() => {});
    await browser?.close();
    site.close();
    site.closeAllConnections();
    await cleanupFixture();
}
