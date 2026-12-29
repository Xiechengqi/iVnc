// Build web/ivnc first. Exercise the production pages with a local, controlled
// data channel and API. Neither the iVnc server nor an app process is started.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const engines = createRequire(new URL('../web/ivnc/package.json', import.meta.url))('playwright');
const dist = new URL('../web/ivnc/dist/', import.meta.url);
const target = new URL('../target/', import.meta.url);
const origin = 'http://127.0.0.1:8089';
const chrome = { id: 'builtin-chrome', name: 'Chrome', app_type: 'desktop', status: 'stopped' };
const remote = { id: 'remote', name: 'Editor', app_type: 'remote', remote_state: 'connected' };
const web = { id: 'web', name: 'Docs', app_type: 'desktop', desktop_preset: 'web', icon_version: 'v1' };
const tab = (app, status = app.remote_state || 'running') => ({
    id: app.id, name: app.name, kind: app.app_type === 'remote' ? 'remote' : 'shared', status,
});
const windowList = [{ id: 0, window_key: 'win', title: 'Window', focused: true }];
const launcher = page => page.locator('.desktop-launcher');
const entry = (page, id = chrome.id) => launcher(page).locator(`[data-app-id="${id}"] .launcher-open`);
const active = (page, id) => page.locator(`.app-stream.active iframe[src^="/app-view/${id}/"]`);
const push = (page, apps = [], windows = [], order_revision = 1) =>
    page.evaluate(data => receive('taskbar,' + JSON.stringify(data)), { windows, apps, order_revision });
const flashCount = page => page.evaluate(() => window.launcherShows);
const play = (page, state = 'playing') => page.evaluate(state => __ivncWebRTC.onplaybackstatechange({ state }), state);
const language = (page, lang) => page.evaluate(newValue =>
    window.dispatchEvent(new StorageEvent('storage', { key: 'ivnc.lang', newValue })), lang);

async function connect(page) {
    await page.waitForFunction(() => window.__ivncWebRTC?.ondatachannelopen, null, { polling: 50 });
    await page.evaluate(() => {
        const rtc = window.__ivncWebRTC;
        // This fixture has no negotiated media receivers or ICE transport.
        rtc.peerConnection.getReceivers = () => [];
        window.sent = [];
        const channel = rtc._send_channel = {
            readyState: 'open', bufferedAmount: 0,
            send(data) {
                sent.push(data);
                if (data === '_input,1') queueMicrotask(() => rtc.recovery.alive());
            },
            close() { this.readyState = 'closed'; },
        };
        window.receive = data => rtc._onPeerDataChannelMessage({ target: channel, data });
        rtc.recovery.start();
        rtc.ondatachannelopen();
        // The empty 16:9 desktop in the reference screenshots.
        const video = document.getElementById('stream');
        Object.defineProperties(video, {
            videoWidth: { configurable: true, value: 1280 },
            videoHeight: { configurable: true, value: 720 },
        });
        video.style.backgroundColor = '#191a18';
        video.dispatchEvent(new Event('resize'));
        document.getElementById('overlayInput').focus();
    });
}

async function device(t, browser, phone, { apps = [chrome], path = '/', enabled = true, lang = 'en' } = {}) {
    const page = await browser.newPage({
        serviceWorkers: 'block', hasTouch: phone, isMobile: phone, deviceScaleFactor: phone ? 2 : 1,
        viewport: phone ? { width: 390, height: 844 } : { width: 1280, height: 800 },
    });
    page.setDefaultTimeout(5000);
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    t.after(async () => { await page.close(); assert.deepEqual(errors, []); });
    const api = { apps, lists: 0, starts: [], views: [], icons: [], logs: [], csrf: [] };
    await page.route('**/*', async route => {
        const path = new URL(route.request().url()).pathname;
        const file = name => route.fulfill({ path: fileURLToPath(new URL(name, dist)) });
        if (path === '/' || path.startsWith('/app-view/') && path.endsWith('/')) return file('index.html');
        if (path === '/console') return file('console.html');
        if (/\.(js|css|html|svg|png|json)$/.test(path)) return file(path.slice(1));
        const respond = (json, status = 200) => route.fulfill({ json, status });
        if (path.endsWith('/ui-config')) return respond({ features: { console: enabled } });
        if (path === '/auth/session') return respond({ enabled: true, authenticated: true, kind: 'session', csrf: 'local' });
        if (path === '/clients') return respond({ webrtc_sessions: 1 });
        if (path === '/api/apps') {
            api.lists++;
            if (api.list) return api.list(route);
            return respond({ apps: api.apps, order_revision: 1 });
        }
        const [, id, action] = path.match(/^\/api\/apps\/([^/]+)\/(start|view|logs|icon)$/) || [];
        if (action === 'start') {
            api.starts.push(id);
            api.csrf.push([route.request().method(), route.request().headers()['x-ivnc-csrf']]);
            return api.start ? api.start(route) : respond({ ok: true });
        }
        if (action === 'view') { api.views.push(id); return respond({ url: '/app-view/' + id + '/' }); }
        if (action === 'logs') { api.logs.push(id); return respond({ logs: 'Launcher test log' }); }
        if (action === 'icon') { api.icons.push(route.request().url()); return respond({}, 404); }
        return respond({});
    });
    await page.addInitScript(({ lang, phone }) => {
        // Playwright's Linux WebKit reports a coarse pointer but zero touch points.
        if (phone && !navigator.maxTouchPoints) Object.defineProperty(navigator, 'maxTouchPoints', { value: 5 });
        localStorage.setItem('ivnc.lang', lang);
        window.WebSocket = class extends EventTarget {
            static CONNECTING = 0;
            readyState = 0;
            close() {}
        };
        window.launcherShows = 0;
        new MutationObserver(records => {
            for (const record of records) for (const node of record.addedNodes) {
                if (node.classList?.contains('desktop-launcher')) window.launcherShows++;
            }
        }).observe(document, { childList: true, subtree: true });
    }, { lang, phone });
    await page.goto(origin + path);
    await connect(page);
    return { page, api };
}

async function fresh(t, browser, phone, screenshot) {
    const [{ page, api }, other] = await Promise.all([
        device(t, browser, phone, { lang: phone ? 'en' : 'zh', apps: [
            { id: 'builtin-miao', name: 'Miao', app_type: 'background' }, chrome,
        ] }),
        device(t, browser, phone),
    ]);
    await play(page);
    await push(other.page);
    await page.waitForTimeout(180);
    assert.equal(api.lists + other.api.lists, 0, 'wait for both playback and the first taskbar');
    await other.page.evaluate(() => __ivncWebRTC.onconnectionstatechange('connecting'));
    await play(other.page);
    await other.page.waitForTimeout(180);
    assert.equal(other.api.lists, 0);
    await Promise.all([push(page), other.page.evaluate(() => __ivncWebRTC.onconnectionstatechange('connected'))]);
    await Promise.all([page, other.page].map(p => entry(p).waitFor({ timeout: 1000 })));
    assert.equal(await launcher(page).locator('h2').innerText(), phone ? 'Open an app' : '打开应用');
    assert.equal(await launcher(page).getByRole('button').count(), 2);
    assert.equal(await page.evaluate(() => document.activeElement.id), 'overlayInput');
    assert.deepEqual(api.starts.concat(api.views), []);
    if (screenshot) {
        mkdirSync(target, { recursive: true });
        const name = phone ? 'launcher-en-phone.png' : 'launcher-zh-desktop.png';
        await page.screenshot({ path: fileURLToPath(new URL(name, target)) });
    }

    const started = new Promise(resolve => { api.start = resolve; });
    if (phone) await entry(page).tap();
    else await entry(page).click();
    const route = await started;
    await entry(page).evaluate(node => node.click());
    assert.match(await entry(page).innerText(), /正在启动…|Starting…/);
    assert.equal(await launcher(page).locator('.launcher-add').isEnabled(), true);
    const both = apps => Promise.all([page, other.page].map(p => push(p, apps)));
    await both([tab(chrome, 'starting')]);
    assert.match(await entry(other.page).innerText(), /Starting…/);
    await entry(other.page).evaluate(node => node.click());
    assert.deepEqual(other.api.starts, []);
    await route.fulfill({ json: { ok: true } });
    await both([tab(chrome)]);
    await active(page, chrome.id).waitFor();
    assert.equal(await launcher(page).count(), 0);
    assert.deepEqual(api.starts, [chrome.id]);
    assert.deepEqual(api.csrf, [['POST', 'local']]);
    assert.match(await entry(other.page).innerText(), /Running/);
    assert.deepEqual(other.api.views, []);
    assert.equal(other.api.lists, 1, 'stream state pushes need no new list');
    await other.page.keyboard.press('Tab');
    assert(await entry(other.page).evaluate(el => el === document.activeElement));
    await other.page.keyboard.press('Enter');
    await active(other.page, chrome.id).waitFor();
    assert.deepEqual(other.api.starts, []);
}

for (const engine of ['chromium', 'webkit']) {
    for (const phone of [false, true]) test(`${engine} / ${phone ? 'phone' : 'desktop'}`, { timeout: 90000 }, async t => {
        const browser = await engines[engine].launch(engine === 'chromium' ? { executablePath: process.env.CHROME_BIN } : {});
        t.after(() => browser.close());
        for (const lang of ['zh', 'en']) await t.test('A1 A4 A6 – add an installed app and open it / ' + lang,
            t => addProgram(t, browser, phone, lang));
        await t.test('E1 E2 E6 – first launch, two devices and keyboard activation', t =>
            fresh(t, browser, phone, engine === 'chromium'));
        await t.test('E2 E3 E9 – switching, restore, multi view, close, reconnect and end', t => transitions(t, browser, phone));
        await t.test('E4 – list retry, localized start failure, Settings log and retry', t => failures(t, browser, phone));
        await t.test('F2 – a running app disappears, crashes, then closes normally', t => crash(t, browser, phone));
        await t.test('E5 – reach all apps and Add above the toolbar at 100% and 200%', t => many(t, browser, phone));
        await t.test('E7 – restricted desktop, app, embed and preview', t => permissions(t, browser, phone));
        await t.test('E8 E9 – remote input, superseded start and hidden requests', t => inputAndRequests(t, browser, phone));
        await t.test('E9 – late lists, empty catalog, Add and order updates', t => catalog(t, browser, phone));
    });
}

async function addProgram(t, browser, phone, lang) {
    const { page, api } = await device(t, browser, phone, { lang, apps: [] });
    if (!phone) await page.setViewportSize({ width: 1280, height: 720 });
    const programs = Array.from({ length: 60 }, (_, i) => ({
        name: (lang === 'zh' ? '程序' : 'Program ') + i, command: `/opt/program-${i} --flag 'two words'`,
    }));
    const chosen = programs.at(-1), requests = [];
    await page.route('**/api/apps/installed*', route => {
        requests.push(new URL(route.request().url()).search);
        return route.fulfill({ json: { apps: programs } });
    });
    await page.route('**/api/apps', route => {
        if (route.request().method() !== 'POST') return route.fallback();
        const body = route.request().postDataJSON();
        const app = { ...body, id: body.creation_id, status: 'stopped', name_revision: 0 };
        api.apps.push(app);
        return route.fulfill({ status: 201, json: { ok: true, app } });
    });
    await play(page); await push(page);
    const click = node => phone ? node.tap() : node.click();
    const add = launcher(page).locator('.launcher-add');
    await click(add);
    const form = page.frameLocator('#settings-frame');
    const picker = form.locator('#f-desktop-preset + button');
    await picker.waitFor();
    assert(await picker.evaluate(el => el === document.activeElement));
    assert.equal(await form.locator('#app-more-label').innerText(), lang === 'zh' ? '更多设置' : 'More settings');
    assert(await form.locator('.app-modal').evaluate(el => el.scrollHeight <= el.clientHeight + 1 && el.scrollWidth <= el.clientWidth + 1));
    await click(picker);
    const list = form.locator('#f-desktop-preset-listbox');
    const last = list.getByRole('option', { name: chosen.name, exact: true });
    await last.waitFor();
    assert(await list.evaluate(el => el.scrollHeight > el.clientHeight && el.getBoundingClientRect().top >= 0
        && el.getBoundingClientRect().bottom <= innerHeight && el.children.length === 63));
    if (!phone) {
        await list.hover();
        await page.mouse.wheel(0, 2800);
        await page.waitForFunction(() => document.querySelector('#settings-frame').contentDocument
            .querySelector('#f-desktop-preset-listbox').scrollTop > 0);
    }
    await click(last);
    assert.equal(await form.locator('#f-name').inputValue(), chosen.name);
    assert.equal(await form.locator('#f-exec').inputValue(), chosen.command);
    await click(form.locator('#modal-save'));
    await page.locator('#settings-frame').waitFor({ state: 'hidden' });
    assert.deepEqual(requests, ['?lang=' + lang]);
    assert.deepEqual(api.starts, []);
    const [app] = api.apps;
    assert.equal(app.desktop_preset, 'custom');
    assert.equal(app.exec_command, chosen.command);
    await push(page, [], [], 2);
    await entry(page, app.id).waitFor();
    assert.equal(await launcher(page).locator('.launcher-name').innerText(), chosen.name);
    const start = page.waitForRequest('**/api/apps/' + app.id + '/start');
    await click(entry(page, app.id)); await start;
    await push(page, [tab(app)], [], 2);
    await active(page, app.id).waitFor();
    assert.deepEqual(api.starts, [app.id]);
}

async function crash(t, browser, phone) {
    const { page, api } = await device(t, browser, phone);
    await play(page);
    await push(page, [tab(chrome)]);
    await launcher(page).getByText('Running').waitFor();
    const launch_error = { code: 'desktop_exit', params: { exit_code: 4, detail: 'database is locked' } };
    api.apps = [{ ...chrome, status: 'crashed', launch_error }];
    await push(page);
    const alert = launcher(page).getByRole('alert');
    await alert.getByText('The app exited with code 4: database is locked').waitFor();
    await language(page, 'zh');
    assert.equal(await alert.textContent(), '应用已退出（退出码 4）：database is locked');
    assert.equal(api.lists, 2);
    await push(page, [tab(chrome, 'starting')]);
    await push(page, [tab(chrome)]);
    assert.equal(await alert.count(), 0);
    api.apps = [chrome];
    const response = page.waitForResponse(origin + '/api/apps');
    await push(page);
    await response;
    await launcher(page).locator('[role="alert"]').waitFor({ state: 'hidden' });
    assert.deepEqual(api.starts, []);

    // The stream can disappear even before a successful POST reaches us.
    const pending = new Promise(resolve => { api.start = resolve; });
    await entry(page).click();
    const route = await pending;
    await push(page, [tab(chrome)]);
    api.apps = [{ ...chrome, status: 'crashed', launch_error }];
    await push(page);
    await route.fulfill({ json: { ok: true } });
    await alert.waitFor();
    assert.match(await alert.textContent(), /database is locked/);
    assert.deepEqual(api.views, []);
}

async function transitions(t, browser, phone) {
    const { page, api } = await device(t, browser, phone, { apps: [chrome, remote, web,
        { id: 'a', app_type: 'cli' }, { id: 'b', app_type: 'background' }, { id: 'builtin-miao', app_type: 'desktop' },
    ] });
    const tabs = [tab(remote), tab(web)];
    await play(page);
    await push(page, tabs);
    const box = launcher(page);
    await box.waitFor();
    assert.deepEqual(await box.locator('[data-app-id]').evaluateAll(nodes => nodes.map(n => n.dataset.appId)), ['remote', 'web', chrome.id]);
    assert.match(await entry(page, remote.id).innerText(), /Running/);
    await page.waitForFunction(() => !document.querySelector('.launcher-icon img'));
    assert(api.icons.some(url => url.endsWith('/api/apps/web/icon?v=v1')));
    assert(await box.locator('[data-app-id="web"] svg').isVisible());
    await page.evaluate(() => localStorage.setItem('ivnc.multiAppView', JSON.stringify([
        { id: 'web', name: 'Docs' }, { id: 'remote', name: 'Editor' },
    ])));
    await entry(page, remote.id).click();
    await active(page, remote.id).waitFor();
    assert.equal(await box.count(), 0);
    assert.deepEqual(api.starts, []);
    await page.locator('.taskbar-item[data-app-id="web"]').click();
    await active(page, web.id).waitFor();
    assert.equal(await flashCount(page), 1);
    await page.reload();
    await connect(page);
    await play(page);
    await push(page, [tab(web, 'starting')]);
    await page.waitForTimeout(600);
    await push(page, tabs);
    await active(page, web.id).waitFor();
    assert.equal(await flashCount(page), 0, 'reload restores the selected app without a flash');
    await page.locator('.toolbar-multi-app').click();
    await page.locator('.app-streams[data-preview-count="2"] .multi-app-heading').waitFor();
    await push(page, []);
    await page.waitForTimeout(200);
    assert.equal(await flashCount(page), 0);
    assert.equal(api.lists, 1, 'reload and multi view must not request the catalog');
    await page.locator('.toolbar-multi-app').click();
    await box.waitFor();
    await push(page, [], windowList);
    assert.equal(await box.count(), 0);
    await push(page);
    await box.waitFor();
    await push(page, [tab(chrome)]);
    await entry(page).click();
    await active(page, chrome.id).waitFor();
    await push(page);
    await box.waitFor();
    const before = api.lists;
    const shown = await flashCount(page);
    await page.evaluate(() => __ivncWebRTC.recovery.retry());
    assert.equal(await box.count(), 0);
    await page.evaluate(() => __ivncWebRTC.ondatachannelclose());
    await connect(page);
    await play(page);
    await page.waitForTimeout(250);
    assert.equal(await flashCount(page), shown);
    assert.equal(api.lists, before);
    await push(page, [], windowList);
    await page.waitForTimeout(180);
    assert.equal(api.lists, before);
    await push(page);
    await box.waitFor();
    await page.evaluate(() => receive('force_disconnect,{}'));
    await push(page);
    await page.waitForTimeout(180);
    assert.equal(await box.count(), 0);
    assert.equal(api.lists, before + 1);
}

async function failures(t, browser, phone) {
    const { page, api } = await device(t, browser, phone);
    api.list = route => route.fulfill({ status: 503, json: { error: 'unavailable' } });
    await play(page);
    await push(page);
    const box = launcher(page);
    await box.getByText('Could not load apps.').waitFor();
    api.list = null;
    await box.getByRole('button', { name: 'Try again' }).click();
    const failed = new Promise(resolve => { api.start = resolve; });
    await entry(page).click();
    const route = await failed;
    await push(page, [tab(chrome, 'starting')]);
    await route.fulfill({ status: 500, json: {
        code: 'app_start_failed', error: 'start error', params: { detail: 'test <detail>' },
    } });
    await box.getByText('Failed to start (test <detail>)').waitFor();
    await push(page);
    await language(page, 'zh');
    await box.getByText('启动失败（test <detail>）').waitFor();
    await box.getByRole('button', { name: '查看日志' }).click();
    const settings = page.frameLocator('#settings-frame');
    await settings.locator('#log-content').getByText('Launcher test log').waitFor();
    assert.deepEqual(api.logs, [chrome.id]);
    await settings.locator('#log-close-btn').click();
    await language(page, 'en');
    api.start = null;
    await box.getByRole('button', { name: 'Try again' }).click();
    await box.getByText('Starting…').waitFor();
    await page.waitForTimeout(100);
    await entry(page).evaluate(node => node.click());
    assert.deepEqual(api.starts, [chrome.id, chrome.id]);
    await push(page, [tab(chrome)]);
    await active(page, chrome.id).waitFor();
    assert.equal(api.lists, 2);
}

async function permissions(t, browser, phone) {
    const { page, api } = await device(t, browser, phone, { enabled: false });
    await play(page);
    await push(page);
    await launcher(page).waitFor();
    assert.equal((await launcher(page).innerText()).trim(), 'No app is open on the desktop.');
    await language(page, 'zh');
    assert.equal((await launcher(page).innerText()).trim(), '桌面上没有打开的应用。');
    assert.equal(await launcher(page).getByRole('button').count(), 0);
    assert.equal(api.lists, 0);
    const scope = await device(t, browser, phone, { path: '/app-view/view/' });
    await Promise.all(['/app-view/child/?embed=1', '/app-view/preview/?embed=1&preview=1', '/'].map(async path => {
        await scope.page.evaluate(path => {
            const frame = document.createElement('iframe');
            frame.style.position = 'fixed'; frame.style.inset = '0';
            frame.src = path;
            document.body.append(frame);
        }, path);
        const frame = await (await scope.page.locator(`iframe[src="${path}"]`).elementHandle()).contentFrame();
        await connect(frame);
    }));
    await Promise.all(scope.page.frames().map(async frame => {
        await push(frame);
        await play(frame);
    }));
    await scope.page.waitForTimeout(250);
    assert.equal(scope.api.lists, 0);
    for (const frame of scope.page.frames()) assert.equal(await launcher(frame).count(), 0);
}

async function inputAndRequests(t, browser, phone) {
    const { page, api } = await device(t, browser, phone, { apps: [chrome, remote] });
    await play(page);
    await push(page, [], windowList);
    const input = async () => {
        await page.evaluate(() => { sent.length = 0; });
        const { x, y, width, height } = await page.locator('#overlayInput').boundingBox();
        await page.mouse.click(x + width * .15, y + height / 2);
        await page.keyboard.press('Tab');
        await page.keyboard.press('a');
        return page.evaluate(() => sent.filter(s => /^(kd|ku|m),/.test(s)));
    };
    const before = await input();
    assert(before.some(s => /^m,\d+,\d+,1,0$/.test(s)), JSON.stringify(before));
    assert.deepEqual(before.filter(s => s.startsWith('k')), ['kd,65289', 'ku,65289', 'kd,97', 'ku,97']);
    assert.equal(api.lists, 0);
    await push(page, [tab(remote)]);
    await launcher(page).waitFor();
    // Blank desktop space stays transparent to pointer input even while the
    // launcher is present. Tab from there enters the local buttons.
    const video = await page.locator('#overlayInput').boundingBox();
    await page.evaluate(() => { sent.length = 0; });
    await page.mouse.click(video.x + video.width * .08, video.y + video.height / 2);
    assert(await page.evaluate(() => sent.some(s => /^m,\d+,\d+,1,0$/.test(s))));
    await page.keyboard.press('Tab');
    await page.keyboard.press('Tab');
    assert(await entry(page).evaluate(el => document.activeElement === el));
    assert.deepEqual(await page.evaluate(() => sent.filter(s => /^k[du],/.test(s))), []);
    const delayed = new Promise(resolve => { api.start = resolve; });
    await page.keyboard.press('Enter');
    const route = await delayed;
    await entry(page, remote.id).click();
    await active(page, remote.id).waitFor();
    await route.fulfill({ json: { ok: true } });
    await push(page, [tab(remote), tab(chrome)]);
    await page.waitForTimeout(200);
    assert(await active(page, remote.id).isVisible());
    assert.deepEqual(api.views, [remote.id]);
    await push(page, [], windowList);
    await page.waitForTimeout(200);
    assert.deepEqual(await input(), before);
    const hide = value => page.evaluate(value => {
        Object.defineProperty(document, 'hidden', { configurable: true, value });
        document.dispatchEvent(new Event('visibilitychange'));
    }, value);
    await hide(true);
    for (let i = 2; i < 7; i++) await push(page, [], [], i);
    await page.waitForTimeout(350);
    assert.equal(api.lists, 1);
    await hide(false);
    await launcher(page).waitFor();
    assert.equal(api.lists, 2);
    await page.evaluate(() => window.dispatchEvent(new Event('ivnc-auth-ended')));
    await page.waitForTimeout(200);
    assert.equal(await launcher(page).count(), 0);
    assert.equal(api.lists, 2);
}

async function many(t, browser, phone) {
    const apps = Array.from({ length: 30 }, (_, i) => ({ ...chrome, id: 'a' + i, name: 'App ' + (i + 1) }));
    const { page, api } = await device(t, browser, phone, { apps });
    await play(page);
    await push(page, [tab(apps[0]), tab(apps[1], 'starting')]);
    await launcher(page).waitFor();
    if (phone) {
        await page.locator('.toolbar-assist').tap();
        await page.locator('.toolbar-assist[aria-expanded="true"]').waitFor();
        await page.locator('.toolbar-assist').tap();
        if (browser.browserType().name() === 'chromium') {
            const cdp = await page.context().newCDPSession(page);
            const row = await entry(page, 'a5').boundingBox();
            const swipe = (type, dy) => cdp.send('Input.dispatchTouchEvent', {
                type, touchPoints: type === 'touchEnd' ? [] : [{ x: row.x + row.width / 2, y: row.y + 20 - dy }],
            });
            await swipe('touchStart', 0);
            for (let dy = 20; dy <= 160; dy += 20) await swipe('touchMove', dy);
            await swipe('touchEnd');
            await page.waitForFunction(() => document.querySelector('.launcher-panel').scrollTop > 0);
            await cdp.detach();
        }
    } else {
        await entry(page, 'a0').hover();
        await page.mouse.wheel(0, 300);
        await page.waitForFunction(() => document.querySelector('.launcher-panel').scrollTop > 0);
    }
    for (const scale of [1, 2]) {
        if (phone) await page.evaluate(value => {
            document.querySelector('meta[name="viewport"]').content = 'initial-scale=' + value;
        }, scale);
        const sizes = phone ? [[390, 844], [844, 390]] : [[1280 / scale, 800 / scale]];
        for (const [width, height] of sizes) {
            await page.setViewportSize({ width, height });
            if (phone) await page.waitForFunction(scale => Math.abs(visualViewport.scale - scale) < .01, scale);
            const result = await page.evaluate(async () => {
                for (let i = 0; i < 4; i++) await new Promise(requestAnimationFrame);
                const panel = document.querySelector('.launcher-panel');
                const panelBox = panel.getBoundingClientRect();
                const bar = document.querySelector('#taskbar').getBoundingClientRect();
                const circle = document.querySelector('.toolbar-assist').getBoundingClientRect();
                const buttons = [...panel.querySelectorAll('.launcher-open, .launcher-add')];
                for (const button of buttons) {
                    button.scrollIntoView({ block: 'center' });
                    const rect = button.getBoundingClientRect();
                    const { x, y, width, height, right, bottom } = rect;
                    const hit = document.elementFromPoint(x + width / 2, y + height / 2);
                    if (width < 44 || height < 44 || x < 0 || right > visualViewport.width + 1 ||
                        y < panelBox.y - 1 || bottom > Math.min(panelBox.bottom, bar.top, visualViewport.height) + 1 ||
                        (x < circle.right && right > circle.left && y < circle.bottom && bottom > circle.top) ||
                        !button.contains(hit)) return { button: button.innerText, rect, bar, circle, panelBox, hit: hit?.className };
                }
                return [buttons.length, panel.scrollTop > 0, window.scrollY, panel.scrollWidth - panel.clientWidth];
            });
            assert.deepEqual(result, [31, true, 0, 0], `${width}x${height} at ${scale}x: ${JSON.stringify(result)}`);
        }
    }
    assert.equal(api.lists, 1);
    assert.deepEqual(api.starts, []);
}

async function catalog(t, browser, phone) {
    const { page, api } = await device(t, browser, phone, { path: '/index.html', apps: [] });
    const first = new Promise(resolve => { api.list = resolve; });
    await play(page);
    await push(page);
    const held = await first;
    for (let revision = 2; revision <= 5; revision++) await push(page, [], [], revision);
    assert.equal(api.lists, 1, 'at most one list request in flight');
    api.list = null;
    await held.fulfill({ json: { apps: [chrome], order_revision: 1 } });
    const box = launcher(page);
    await box.getByText('No app is open on the desktop.').waitFor();
    assert.equal(await box.getByRole('button').count(), 1);
    assert.equal(await flashCount(page), 1, 'late response was discarded');
    assert.equal(api.lists, 2);
    await box.getByRole('button', { name: 'Add an app' }).click();
    await page.frameLocator('#settings-frame').locator('#modal #f-name').waitFor();
    await page.frameLocator('#settings-frame').locator('#modal-cancel').click();
    await page.locator('#settings-frame').waitFor({ state: 'hidden' });

    const changed = (ids, order_revision) => page.evaluate(data => receive('taskbar,' + JSON.stringify(data)), {
        ordered_ids: ids, apps: [], windows: [], order_revision,
    });
    api.apps = [chrome, web];
    await changed([chrome.id, web.id], 6);
    await entry(page).waitFor();
    const count = api.lists;
    await changed([web.id, chrome.id], 7);
    await changed([web.id, chrome.id], 7);
    assert.deepEqual(await box.locator('.launcher-name').allTextContents(), ['Docs', 'Chrome']);
    assert.equal(api.lists, count, 'a pure reordering does not need another list');
    const late = new Promise(resolve => { api.list = resolve; });
    await changed([web.id, chrome.id, 'new'], 8);
    const lateRoute = await late;
    await push(page, [], windowList, 9);
    await lateRoute.fulfill({ json: { apps: [remote] } });
    await page.waitForTimeout(200);
    assert.equal(await box.count(), 0);
    assert.equal(api.lists, count + 1, 'a late answer does not trigger a hidden refresh');
}
