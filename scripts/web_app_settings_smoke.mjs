// Local WebKitGTK engine and controlled, loopback-only sites.
import {
    startFixture,
    cleanupFixture,
    manager,
    wait,
    api,
    chromium,
    remote,
    password,
} from './app_view_fixture.mjs';
import { createServer } from 'node:http';
import { existsSync, readFileSync, writeFileSync, mkdirSync, renameSync } from 'node:fs';
import { join } from 'node:path';
import assert from 'node:assert/strict';

const events = [];
let browser, host, path;
const start = (server) =>
    new Promise((resolve) =>
        server.listen(0, '127.0.0.1', () => resolve('http://127.0.0.1:' + server.address().port))
    );
const outside = createServer((req, res) => {
    events.push('outside:' + req.url);
    res.setHeader('Content-Type', 'text/html');
    res.end(`<!doctype html><body><script>
        addEventListener('load', () => setTimeout(() => {
            fetch('/effects/' + (document.body.dataset.test || 'none') + '/' + getComputedStyle(document.body).color);
        }, 150));
    </script>`);
});
const other = await start(outside);
const server = createServer((req, res) => {
    events.push(req.url);
    if (req.url === '/redirect') {
        res.writeHead(302, { Location: other + '/redirected' });
        res.end();
        return;
    }
    if (req.url === '/report') return res.end();
    if (req.url === '/allowed') {
        res.setHeader('Content-Type', 'text/html');
        return res.end(`<script>addEventListener('load', () => location.assign('${other}/login'))</script>`);
    }
    if (req.url === '/download') {
        res.writeHead(200, {
            'Content-Type': 'application/octet-stream',
            'Content-Disposition': 'attachment; filename="test.txt"',
        });
        res.write('ivnc '); // Chunked response without Content-Length.
        return res.end('test');
    }
    if (req.url === '/a') events.push('agent:' + req.headers['user-agent']);
    res.setHeader('Content-Type', 'text/html');
    res.end(
        `<!doctype html><title>Demo</title><style>html{background:#185134}</style>
        <script>
            if (location.pathname === '/a') {
                fetch('http://ads.doubleclick.net/ivnc-ad').catch(()=>{});
                fetch('http://control.invalid/ivnc-control').catch(()=>{});
            }
            addEventListener('load',()=>setTimeout(()=>{
                const state = [location.pathname,navigator.userAgent,document.body.dataset.test,getComputedStyle(document.body).color].join(':');
                fetch('/report?'+encodeURIComponent(state));
            },150));
            addEventListener('keydown',e=>{
                fetch('/key/'+e.key);
                if(e.key==='r'){
                    location.assign('/redirect');
                    setTimeout(()=>fetch('/redirect-cancelled'), 300);
                }
                if(e.key==='x')location.assign('${other}/blocked');
                if(e.key==='w')window.open('${other}/popup');
                if(e.key==='i'){
                    const embedded=document.createElement('iframe');
                    embedded.src='${other}/frame';
                    document.body.append(embedded);
                }
                if(e.key==='d' || e.key==='f'){
                    const link=document.createElement('a');
                    link.href='/download';link.target='_blank';
                    if(e.key==='d')link.download='test.txt';
                    document.body.append(link);link.click();link.remove();
                }
                if(['m','v','t'].includes(e.key))navigator.mediaDevices.getUserMedia({audio:e.key!=='v',video:e.key!=='m'}).then(
                    stream=>{stream.getTracks().forEach(t=>t.stop());fetch('/media/'+e.key+'/active')},
                    error=>fetch('/media/'+e.key+'/'+error.name));
            });
            addEventListener('pageshow',()=>fetch('/shown'+location.pathname));
            addEventListener('resize',()=>{if (location.pathname==='/a') fetch('/height/'+innerHeight)});
            addEventListener('click',(e)=>{if (e.isTrusted) window.open('/detail','_blank')});
        </script><body><iframe src="/frame"></iframe></body>`.replace(
            req.url === '/a' ? '__none__' : '<iframe src="/frame"></iframe>',
            ''
        )
    );
});
const site = await start(server);
// Resolve even ad hostnames within this fixture. Nothing leaves loopback.
const proxy = createServer((req, res) => {
    const target = new URL(req.url);
    if (target.origin === site || target.origin === other) {
        req.url = target.pathname + target.search;
        return (target.origin === site ? server : outside).emit('request', req, res);
    }
    events.push('proxy:' + target.hostname);
    res.writeHead(200, { 'Content-Type': 'text/plain', 'Access-Control-Allow-Origin': '*' });
    res.end('fixture');
});
const proxyUrl = await start(proxy);
const check = (label, predicate) => wait(label, predicate, 7000);
try {
    await startFixture();
    host = await manager('WebSettings');
    const { base, env } = host;
    const web_config = {
        user_agent: 'iVncSmoke/1',
        navigation_origins: [],
        block_ads: true,
        css: 'body {color: rgb(3, 4, 5) !important}',
        js: 'document.body.dataset.test="hit";',
    };
    const { app } = await api(base, '/api/apps', 'POST', {
        name: 'Web',
        app_type: 'desktop',
        url: site + '/a',
        proxy_url: proxyUrl,
        web_config,
        confirm_web_origin: site,
    });
    path = '/api/apps/' + app.id;
    browser = await chromium.launch({ headless: true, env, executablePath: process.env.CHROME_BIN });
    const editor = await browser.newPage({ locale: 'zh-CN', viewport: { width: 1000, height: 1380 } });
    editor.setDefaultTimeout(6000);
    await editor.goto(base + '/console.html');
    await editor.locator('#nav-apps').click();
    const record = editor.locator('tr[data-app-id="' + app.id + '"]');
    await record.locator('.btn-edit').click();
    await editor.locator('#web-settings-label').click();
    assert.equal(await editor.locator('#f-web-agent').inputValue(), web_config.user_agent);
    const png = await editor.evaluate(() => {
        const canvas = document.createElement('canvas');
        canvas.width = canvas.height = 128;
        const c = canvas.getContext('2d');
        c.fillStyle = '#3564ae';
        c.fillRect(0, 0, 128, 128);
        c.fillStyle = '#fff';
        c.font = 'bold 78px sans-serif';
        c.fillText('W', 21, 91);
        return canvas.toDataURL().split(',')[1];
    });
    await editor
        .locator('#f-web-icon')
        .setInputFiles({ name: 'app.png', mimeType: 'image/png', buffer: Buffer.from(png, 'base64') });
    await editor.locator('#web-icon-preview').waitFor();
    if (process.env.IVNC_FORM_SCREENSHOT)
        await editor.locator('#modal .app-modal').screenshot({ path: process.env.IVNC_FORM_SCREENSHOT });
    await editor.setViewportSize({ width: 390, height: 820 });
    assert(await editor.locator('#webkit-settings').evaluate((n) => n.scrollWidth <= n.clientWidth + 1));
    await editor.locator('#modal-save').click();
    await editor.locator('#modal.show').waitFor({ state: 'hidden' });
    await check('application list icon', () => record.locator('img').evaluate((img) => img.naturalWidth === 96));
    const item = await api(base, path);
    const list = (await api(base, '/api/apps')).apps.find((a) => a.id === app.id);
    assert(item.icon_version && item.icon_version === list.icon_version && !list.web_config);
    const entry = join(env.IVNC_HOME, 'applications', 'ivnc-' + app.id + '.desktop');
    assert(readFileSync(entry, 'utf8').includes('web-icon.png'));
    assert(!readFileSync(join(env.IVNC_HOME, 'apps', app.id, 'launch-web.sh'), 'utf8').includes(web_config.js));
    await editor.close();
    const dir = join(env.IVNC_HOME, 'apps', app.id, 'home');
    const downloads = join(dir, 'Downloads');
    mkdirSync(downloads, { recursive: true });
    writeFileSync(join(downloads, 'test.txt'), 'original');
    const cold = Date.now();
    await api(base, path + '/start', 'POST');
    const reported = (name) => events.map(decodeURIComponent).find((v) => v.startsWith('/report?/' + name + ':'));
    await check('customized page', () => reported('a') && reported('frame'));
    console.log('PASS cold start with filter compilation in', Date.now() - cold, 'ms');
    assert.equal(reported('a'), '/report?/a:iVncSmoke/1:hit:rgb(3, 4, 5)');
    assert(!reported('frame').includes('hit'));
    assert(events.includes('agent:iVncSmoke/1'));
    assert(existsSync(join(dir, '.cache', 'ivnc-web-filters', 'last-good')));
    await check('control request', () => events.includes('proxy:control.invalid'));
    assert(!events.includes('proxy:ads.doubleclick.net'));
    const desktop = await browser.newPage({ viewport: { width: 1280, height: 850 } });
    await desktop.goto(base);
    await desktop.locator('#taskbar [data-app-id="' + app.id + '"]').click();
    await check('toolbar icon', () =>
        desktop.locator('#taskbar [data-app-id="' + app.id + '"] img').evaluate((img) => img.naturalWidth === 96)
    );
    console.log('PASS mobile editor, normalized icon, app list, toolbar and desktop entry');
    const frame = desktop.frameLocator('.app-stream.active iframe');
    const screen = frame.locator('#overlayInput');
    await wait('video', () => frame.locator('video').evaluate((v) => v.videoWidth && v.readyState >= 2));
    await screen.click();
    await check('same-origin page', () => reported('detail'));
    assert.equal(reported('detail'), '/report?/detail:iVncSmoke/1:hit:rgb(3, 4, 5)');
    await desktop.keyboard.press('Alt+ArrowLeft');
    await check('back to first page', () => events.filter((v) => v === '/shown/a').length === 2);
    for (const key of ['i', 'x', 'r']) {
        await frame.locator('video').evaluate(() => window.focus());
        await desktop.keyboard.press(key);
        await check(key, () => events.includes('/key/' + key));
    }
    await check('old document stays active after blocked redirect', () => events.includes('/redirect-cancelled'));
    assert(events.includes('/redirect'));
    assert(!events.some((e) => e.startsWith('outside:')));
    console.log('PASS UA, CSS, JS, in-place navigation and isolated frame, ad filter cache and navigation limits');
    for (const key of ['m', 'v', 't']) {
        await desktop.keyboard.press(key);
        await check('media permission', () => events.some((e) => e.startsWith('/media/' + key + '/')));
    }
    assert(!events.some((e) => e.endsWith('/active')));
    assert(events.includes('/media/m/NotAllowedError') || events.includes('/media/m/OverconstrainedError'));
    const uplink = await frame.locator('video').evaluate(() => window.__IVNC_UPLINK__);
    assert.equal(uplink.audio.reason, 'webOrigin');
    assert.equal(uplink.video.reason, 'webOrigin');
    console.log('PASS WebKitGTK rejects unattributable media requests without opening a client device');
    // An explicit download keeps the current document and its blocked
    // navigation banner. Dismiss it before using the download bar.
    const restored = events.filter((e) => e === '/height/720').length;
    await screen.click({ position: { x: 1238, y: 24 } });
    await check('dismiss blocked navigation', () => events.filter((e) => e === '/height/720').length > restored);
    await desktop.keyboard.press('d');
    await check('download', () => events.includes('/download'));
    await desktop.waitForTimeout(650);
    if (process.env.IVNC_SCREENSHOT) await desktop.screenshot({ path: process.env.IVNC_SCREENSHOT });
    await screen.click({ position: { x: 1145, y: 24 } });
    await check('save', () => existsSync(join(downloads, 'test (1).txt')));
    assert.equal(readFileSync(join(downloads, 'test (1).txt'), 'utf8'), 'ivnc test');
    assert.equal(readFileSync(join(downloads, 'test.txt'), 'utf8'), 'original');
    await desktop.waitForTimeout(400);
    await screen.click({ position: { x: 1228, y: 24 } });
    await frame.locator('video').evaluate(() => window.focus());
    await desktop.keyboard.press('f');
    await check('second download', () => events.filter((x) => x === '/download').length === 2);
    await desktop.waitForTimeout(400);
    await screen.click({ position: { x: 1228, y: 24 } });
    await desktop.waitForTimeout(400);
    assert(!existsSync(join(downloads, 'test (2).txt')));
    console.log('PASS new-tab download, cancellation, collision and file contents');
    await api(base, path + '/sharing', 'PUT', { enabled: true, password });
    const client = await manager('DownloadClient');
    const mapped = await remote(client.base, base, app.id, 'Remote download');
    const viewer = await browser.newPage({ viewport: { width: 1280, height: 850 } });
    await viewer.goto(client.base);
    const tab = viewer.locator('#taskbar [data-app-id="' + mapped + '"]');
    await tab.click();
    const remoteView = viewer.frameLocator('.app-stream.active iframe');
    await wait('remote video', () =>
        remoteView.locator('video').evaluate((v) => v.videoWidth && v.readyState >= 2)
    );
    assert.equal(await tab.locator('img').count(), 0);
    assert(!(await api(client.base, '/api/apps/' + mapped)).web_config);
    await viewer.keyboard.press('d');
    await check('remote download', () => events.filter((x) => x === '/download').length === 3);
    await viewer.waitForTimeout(650);
    await remoteView.locator('#overlayInput').click({ position: { x: 1145, y: 24 } });
    await check('saved at source', () => existsSync(join(downloads, 'test (2).txt')));
    assert(!existsSync(join(client.env.IVNC_HOME, 'apps', mapped, 'home', 'Downloads', 'test (2).txt')));
    await viewer.close();
    await api(base, path + '/sharing', 'PUT', { enabled: false });
    console.log('PASS remote download saved only at source, no remote configuration or icon');
    await desktop.bringToFront();
    await frame.locator('video').evaluate(() => window.focus());
    await desktop.keyboard.press('w');
    await check('popup attempt', () => events.includes('/key/w'));
    await desktop.waitForTimeout(450);
    assert(!events.some((e) => e.startsWith('outside:')));
    const started = Date.now();
    await api(base, path, 'PUT', { url: site + '/allowed', web_config: { navigation_origins: [other] } });
    await api(base, path + '/restart', 'POST');
    await check('allowed login', () => events.some((e) => e.startsWith('outside:/effects/')));
    assert(events.includes('outside:/login'));
    assert(events.includes('outside:/effects/none/rgb(0,%200,%200)'));
    assert(!existsSync(join(dir, '..', 'web-runtime.json')));
    console.log(
        'PASS cross-origin popup and iframe denied, authorized login without CSS or JS, warm restart in',
        Date.now() - started,
        'ms'
    );
    // Exercise the freedesktop launcher on a second, isolated desktop. Stop
    // the managed process first so WebKit never has two live owners of HOME.
    await api(base, path + '/stop', 'POST');
    await api(base, path, 'PUT', { url: site + '/a' });
    const launcher = join(dir, '..', 'launch-web.sh');
    const { app: helper } = await api(base, '/api/apps', 'POST', {
        name: 'Launcher test',
        app_type: 'desktop',
        exec_command: "exec /bin/bash '" + launcher.replaceAll("'", "'\\''") + "'",
    });
    const helperPath = '/api/apps/' + helper.id;
    const initialReports = events.filter((e) => e === '/a').length;
    await api(base, helperPath + '/start', 'POST');
    try {
        await check('desktop entry', () => events.filter((e) => e === '/a').length > initialReports);
        await check(
            'standalone settings',
            () =>
                events.map(decodeURIComponent).filter((e) => e === '/report?/a:iVncSmoke/1:hit:rgb(3, 4, 5)')
                    .length >= 2
        );
    } finally {
        await api(base, helperPath + '/stop', 'POST');
        await api(base, helperPath, 'DELETE');
    }
    console.log('PASS independent desktop launcher uses the same site settings');

    // Simulate a previous valid rule cache and an unwritable new cache entry.
    // WebKitGTK stores compiled lists by identifier. All files are in this fixture.
    const cache = join(dir, '.cache', 'ivnc-web-filters');
    const last = join(cache, 'last-good');
    const hash = readFileSync(last, 'utf8');
    assert.match(hash, /^[0-9a-f]{64}$/);
    const previous = '1'.repeat(64);
    const currentFile = join(cache, 'ContentRuleList-' + hash);
    renameSync(currentFile, join(cache, 'ContentRuleList-' + previous));
    writeFileSync(last, previous);
    mkdirSync(currentFile);
    const controls = events.filter((e) => e === 'proxy:control.invalid').length;
    const fallback = Date.now();
    await api(base, path + '/start', 'POST');
    await check('old rules loaded', () => events.filter((e) => e === 'proxy:control.invalid').length > controls);
    await check('rule warning', async () =>
        (await api(base, path + '/logs')).logs.includes('filter could not be updated')
    );
    assert(!events.includes('proxy:ads.doubleclick.net'));
    assert.equal(readFileSync(last, 'utf8'), previous);
    console.log('PASS failed filter update retains previous rules in', Date.now() - fallback, 'ms');
    await api(base, path, 'PUT', {
        url: site + '/a',
        web_config: { block_ads: false, js: null, css: null, user_agent: null },
    });
    await api(base, path + '/restart', 'POST');
    await check('filter disabled', () => events.includes('proxy:ads.doubleclick.net'));
    await check('restored', () => events.some((e) => decodeURIComponent(e).startsWith('/report?/a:Mozilla/')));
    console.log('PASS restored User-Agent and unblocked local rule fixture after restart');
    const launch = await api(base, path + '/launch-info');
    assert(!JSON.stringify(launch).includes(web_config.js));
    await api(base, path + '/stop', 'POST');
    await api(base, path + '/clear-data', 'POST', {});
    assert(!existsSync(join(downloads, 'test.txt')));
    assert.equal((await api(base, path)).icon_version, item.icon_version);
    await api(base, path, 'PUT', { web_config: { icon: null } });
    assert(!(await api(base, path)).icon_version);
    assert(!readFileSync(entry, 'utf8').includes('web-icon.png'));
    assert.equal((await fetch(base + path + '/icon')).status, 404);
    await api(base, path, 'DELETE');
    assert(!existsSync(entry));
    assert(!existsSync(join(env.IVNC_HOME, 'apps', app.id)));
    path = null;
    console.log('PASS clear data retains settings, remove icon clears file and endpoint, delete retires launcher');
} catch (error) {
    console.error(events);
    if (path)
        console.error(
            (await api(host.base, path + '/logs')).logs
                .split('\n')
                .filter((line) => !line.includes('INFO'))
                .slice(-22)
        );
    throw error;
} finally {
    if (path) await api(host.base, path + '/stop', 'POST').catch(() => {});
    await browser?.close();
    for (const s of [server, outside, proxy]) {
        s.close();
        s.closeAllConnections();
    }
    await cleanupFixture();
}
