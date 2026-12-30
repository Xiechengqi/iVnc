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
        window.originalLabel = rtc._send_channel?.label;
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

async function device(t, browser, phone, { apps = [chrome], path = '/', enabled = true, lang = 'en', clock = false, allTools = false } = {}) {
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
        if (path.endsWith('/ui-config')) return respond({ features: { console: enabled, agent: allTools } });
        if (allTools && path.endsWith('/ws-config')) return respond({ download: 1, web_navigation: 1 });
        if (allTools && path === '/api/ipv4') return respond({ ipv4: '183.193.180.6' });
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
            constructor(url) {
                super();
                if (new URL(url).pathname === '/api/agent/ws') window.agentSocket = this;
            }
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
    if (clock) {
        await page.clock.install({ time: Date.now() - 5000 });
        await page.clock.pauseAt(new Date());
    }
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
        await t.test('P1 P3–P7 – open another application from the toolbar', t => another(t, browser, phone));
        await t.test('P2 – the popup fits, scrolls and stays above the toolbar', t => anotherLayout(t, browser, phone));
        await t.test('P4 – the popup owns input and supersedes pending selections', t => anotherInput(t, browser, phone));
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

const plus = page => page.locator('.toolbar-open-app');
const popup = page => page.locator('.launcher-popup');
const focusInside = page => page.evaluate(() => document.activeElement.closest('.launcher-popup, .app-stream, .toolbar-open-app')?.className);

async function another(t, browser, phone) {
    const { page, api } = await device(t, browser, phone, { apps: [chrome, web, remote] });
    const press = target => phone ? target.tap() : target.click();
    const outside = () => phone ? page.touchscreen.tap(380, 20) : page.mouse.click(1200, 20);
    await play(page);
    await push(page, [tab(web), tab(remote)]);
    // On the empty desktop the list is there already.
    await launcher(page).waitFor();
    await press(plus(page));
    assert(await popup(page).isHidden());
    assert.equal(await page.evaluate(() => document.activeElement.className), 'launcher-open');
    assert.equal(await launcher(page).count(), 1);
    await press(entry(page, web.id));
    await active(page, web.id).waitFor();
    await launcher(page).waitFor({ state: 'detached' });
    const before = api.lists;
    await page.waitForTimeout(150);
    assert.equal(api.lists, before, 'nothing is loaded in advance');

    // Leaving without a choice changes nothing. The first click outside only closes.
    for (const leave of [() => page.keyboard.press('Escape'), outside, () => press(plus(page))]) {
        await press(plus(page));
        await popup(page).waitFor();
        assert.equal(await plus(page).getAttribute('aria-expanded'), 'true');
        await entry(page).waitFor();
        await page.evaluate(() => { window.sent.length = 0; });
        await leave();
        await popup(page).waitFor({ state: 'hidden' });
        assert.equal(await plus(page).getAttribute('aria-expanded'), 'false');
        assert(await active(page, web.id).isVisible());
        assert.match(await focusInside(page), /app-stream/, 'back to the application');
        assert.deepEqual((await page.evaluate(() => sent)).filter(x => /^(kd|ku|m)/.test(x)), []);
    }
    assert.deepEqual(api.starts, []);

    // Toolbar controls stay usable: choosing a tab selects it, and Settings opens.
    await press(plus(page));
    await popup(page).waitFor();
    const other = page.locator('.taskbar-item[data-app-id="remote"]');
    if (!phone) {
        await other.hover();
        await page.waitForTimeout(550);
        assert(await page.locator('.toolbar-hover-preview').isHidden());
    }
    await press(other);
    await popup(page).waitFor({ state: 'hidden' });
    await active(page, remote.id).waitFor();
    await press(plus(page));
    await popup(page).waitFor();
    if (phone) {
        await page.locator('.toolbar-assist').tap();
        await popup(page).waitFor({ state: 'hidden' });
        if (await page.locator('#console-btn[hidden]').count()) await page.locator('.toolbar-assist-pager[data-page="more"]').tap();
        await page.locator('#console-btn:not([hidden])').tap();
    } else {
        await press(page.locator('#console-btn'));
        await popup(page).waitFor({ state: 'hidden' });
    }
    await page.locator('.web-console-modal:not(.minimized)').waitFor();
    await page.locator('#web-console-minimize').click();
    await page.locator('.web-console-modal.minimized').waitFor({ state: 'attached' });
    await press(page.locator('.taskbar-item[data-app-id="web"]'));
    await active(page, web.id).waitFor();

    // A failure stays in the popup, with the reason, and the picture behind it.
    api.start = route => route.fulfill({ status: 500, json: { code: 'app_start_failed', error: 'x', params: { detail: 'no display' } } });
    await press(plus(page));
    await press(entry(page));
    await popup(page).getByText('Failed to start (no display)').waitFor();
    assert(await active(page, web.id).isVisible());
    await language(page, 'zh');
    await popup(page).getByText('启动失败（no display）').waitFor();
    assert.equal(await plus(page).getAttribute('aria-label'), '打开应用');
    await press(popup(page).getByRole('button', { name: '查看日志' }));
    await popup(page).waitFor({ state: 'hidden' });
    const settings = page.frameLocator('#settings-frame');
    await settings.locator('#log-content').getByText('Launcher test log').waitFor();
    await settings.locator('#log-close-btn').click();
    assert.match(await focusInside(page), /app-stream/);
    await language(page, 'en');

    // Start: the popup waits for the answer, the application then comes to the front.
    let answer = new Promise(resolve => { api.start = resolve; });
    await press(plus(page));
    await press(popup(page).getByRole('button', { name: 'Try again' }));
    await popup(page).getByText('Starting…').waitFor();
    await push(page, [tab(web), tab(remote), tab(chrome, 'starting')]);
    await (await answer).fulfill({ json: { ok: true } });
    await popup(page).waitFor({ state: 'hidden' });
    await push(page, [tab(web), tab(remote), tab(chrome)]);
    await active(page, chrome.id).waitFor();
    assert.equal(api.starts.length, 2);

    // Switching to a running one starts nothing; also from the multi-app view.
    await press(plus(page));
    await press(entry(page, remote.id));
    await active(page, remote.id).waitFor();
    await popup(page).waitFor({ state: 'hidden' });
    await page.evaluate(members => localStorage.setItem('ivnc.multiAppView', JSON.stringify(members)), [web, chrome]);
    await page.evaluate(() => sessionStorage.clear()); // No automatic restore of the remote tab.
    await page.reload();
    await connect(page);
    await play(page);
    await push(page, [tab(web), tab(chrome)]);
    await page.locator('.toolbar-multi-app').click();
    await page.locator('.app-streams[data-preview-count]').waitFor({ state: 'attached' });
    api.start = null;
    await press(plus(page));
    await press(entry(page, remote.id)); // Not announced yet, so it is "connected" by the list only.
    await popup(page).waitFor({ state: 'hidden' });
    await push(page, [tab(web), tab(chrome), tab(remote)]);
    await active(page, remote.id).waitFor();
    assert.equal(await page.locator('.app-streams[data-preview-count]').count(), 0);

    // Dismissed while starting: the application does not come to the front later.
    await push(page, [tab(web), tab(remote)]);
    answer = new Promise(resolve => { api.start = resolve; });
    await press(plus(page));
    await press(entry(page));
    const late = await answer;
    await page.keyboard.press('Escape');
    await popup(page).waitFor({ state: 'hidden' });
    await late.fulfill({ json: { ok: true } });
    await push(page, [tab(web), tab(remote), tab(chrome)]);
    await page.waitForTimeout(150);
    assert(await active(page, remote.id).isVisible());

    // Keyboard only: first row, arrows, and back to the button.
    await plus(page).focus();
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => document.activeElement.classList.contains('launcher-open'));
    const row = () => page.evaluate(() => document.activeElement.closest('[data-app-id]')?.dataset.appId ?? document.activeElement.className);
    const first = await row();
    await page.keyboard.press('Shift+Tab');
    assert.equal(await row(), 'launcher-add');
    await page.keyboard.press('Tab');
    assert.equal(await row(), first);
    await page.keyboard.press('ArrowDown');
    assert.notEqual(await row(), first);
    await page.keyboard.press('ArrowUp');
    assert.equal(await row(), first);
    await page.keyboard.press('ArrowUp');
    assert.equal(await row(), 'launcher-add');
    await page.keyboard.press('Escape');
    assert.equal(await focusInside(page), 'toolbar-open-app');

    // Add opens the present dialog. Closing it returns to the application.
    await press(plus(page));
    await press(popup(page).getByRole('button', { name: 'Add an app' }));
    await settings.locator('#modal-title').waitFor();
    assert(await popup(page).isHidden());
    await settings.locator('#modal-cancel').click();
    await page.locator('#settings-frame').waitFor({ state: 'hidden' });
    assert.match(await focusInside(page), /app-stream/);
    await plus(page).focus();
    await page.keyboard.press('Enter');
    await page.keyboard.press('Shift+Tab');
    await page.keyboard.press('Enter');
    await settings.locator('#modal-title').waitFor();
    await page.keyboard.press('Escape');
    await page.locator('#settings-frame').waitFor({ state: 'hidden' });
    assert.equal(await focusInside(page), 'toolbar-open-app');

    // A window on the main desktop is covered as well.
    await push(page, [tab(web)], windowList);
    assert.equal(await page.locator('.app-stream.active').count(), 0);
    await press(plus(page));
    await press(entry(page, web.id));
    await active(page, web.id).waitFor();

    // A lost channel closes the popup and discards the stale snapshot.
    await press(plus(page));
    await popup(page).waitFor();
    await page.evaluate(() => __ivncWebRTC.ondatachannelclose());
    await popup(page).waitFor({ state: 'hidden' });
    assert.equal(await plus(page).getAttribute('aria-expanded'), 'false');
}

async function anotherInput(t, browser, phone) {
    const { page, api } = await device(t, browser, phone, { apps: [chrome, web] });
    const press = node => phone ? node.tap() : node.click();
    await play(page);
    await push(page, [], windowList);
    await press(plus(page));
    await entry(page).waitFor();
    const { x, y, width, height } = await page.locator('#overlayInput').boundingBox();
    const outside = () => phone ? page.touchscreen.tap(x + width / 2, y + height / 3)
        : page.mouse.click(x + width / 2, y + height / 3);
    await page.evaluate(() => { sent.length = 0; });
    await page.keyboard.press('a');
    await outside();
    await popup(page).waitFor({ state: 'hidden' });
    assert.deepEqual(await page.evaluate(() => sent.filter(s => /^(kd|ku|m|t),/.test(s))), []);
    await outside();
    await page.waitForFunction(() => sent.some(s => /^m,\d+,\d+,1,0$/.test(s)));

    // A refresh removes the focused row. Typing and Escape still belong here.
    api.list = route => route.fulfill({ status: 503, json: { error: 'unavailable' } });
    await plus(page).focus();
    await page.keyboard.press('Enter');
    await popup(page).getByText('Could not load apps.').waitFor();
    await page.keyboard.press('a');
    api.list = route => route.fulfill({ json: { apps: [] } });
    await page.keyboard.press('Enter');
    await popup(page).locator('.launcher-add').waitFor();
    assert(!/No app is open/.test(await popup(page).innerText()));
    await page.keyboard.press('Escape');
    assert.equal(await focusInside(page), 'toolbar-open-app');
    assert.deepEqual(await page.evaluate(() => sent.filter(s => /^k[du],/.test(s))), []);
    api.list = null;

    // The first POST succeeded, but its tab arrives during the second start.
    await press(plus(page));
    await press(entry(page));
    await popup(page).waitFor({ state: 'hidden' });
    const starting = new Promise(resolve => { api.start = resolve; });
    await press(plus(page));
    await press(entry(page, web.id));
    const second = await starting;
    await push(page, [tab(chrome)], windowList);
    assert.equal(await page.locator('.app-stream.active').count(), 0);
    await second.fulfill({ json: { ok: true } });
    await popup(page).waitFor({ state: 'hidden' });
    await push(page, [tab(chrome), tab(web)], windowList);
    await active(page, web.id).waitFor();

    // A late ready message must not transfer keyboard input into the iframe.
    await plus(page).focus();
    await page.keyboard.press('Space');
    await entry(page).waitFor();
    const ready = () => active(page, web.id).evaluate(frame => window.dispatchEvent(new MessageEvent('message', {
        origin: location.origin, source: frame.contentWindow, data: { type: 'ivnc-view-ready' },
    })));
    await ready();
    assert.match(await focusInside(page), /launcher-popup/);
    await page.keyboard.press('Escape');
    await ready();
    assert.equal(await focusInside(page), 'toolbar-open-app');
}

async function anotherLayout(t, browser, phone) {
    const apps = [web, ...Array.from({ length: 16 }, (_, i) => ({ ...chrome, id: 'a' + i, name: i === 7 ? 'A very long application name that needs several lines '.repeat(2) : 'App ' + i }))];
    const { page } = await device(t, browser, phone, { apps });
    await play(page);
    await push(page, [tab(web)]);
    await entry(page, web.id).click();
    await active(page, web.id).waitFor();
    for (const [width, height] of phone ? [[390, 844], [844, 390], [320, 568]] : [[1280, 800], [640, 400]]) {
        await page.setViewportSize({ width, height });
        await page.waitForTimeout(100);
        const bounds = await plus(page).boundingBox();
        const tiles = await page.locator('.toolbar-multi-app').boundingBox();
        assert(bounds.width >= (phone ? 36 : 28) && bounds.x >= tiles.x + tiles.width && bounds.x + bounds.width <= width
            && bounds.height === tiles.height, JSON.stringify(bounds));
        if (phone) await plus(page).tap();
        else await plus(page).click();
        await entry(page, 'a15').waitFor();
        const result = await page.evaluate(() => {
            const panel = document.querySelector('.launcher-panel'), box = panel.getBoundingClientRect();
            const bar = document.querySelector('#taskbar').getBoundingClientRect();
            const circle = document.querySelector('.toolbar-assist').getBoundingClientRect();
            const inside = box.x >= 0 && box.right <= innerWidth && box.y >= 0 && box.bottom <= bar.top;
            const reached = [...panel.querySelectorAll('.launcher-open, .launcher-add')].every(node => {
                node.scrollIntoView({ block: 'center' });
                const { x, y, width, height, right, bottom } = node.getBoundingClientRect();
                const covered = x < circle.right && right > circle.left && y < circle.bottom && bottom > circle.top;
                return height >= 44 && !covered && node.contains(document.elementFromPoint(x + width / 2, y + height / 2));
            });
            return [inside, reached, panel.scrollTop > 0, window.scrollY, panel.scrollWidth - panel.clientWidth];
        });
        assert.deepEqual(result, [true, true, true, 0, 0], `${width}x${height}`);
        await page.keyboard.press('Escape');
        await popup(page).waitFor({ state: 'hidden' });
    }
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
    assert.equal(await plus(page).count(), 0);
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
    for (const frame of scope.page.frames()) {
        assert.equal(await launcher(frame).count(), 0);
        assert.equal(await plus(frame).count(), 0);
    }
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

for (const engine of ['chromium', 'webkit']) test(engine + ' / toolbar tray', async t => {
    const browser = await engines[engine].launch(engine === 'chromium' ? { executablePath: process.env.CHROME_BIN } : {});
    t.after(() => browser.close());
    const setup = async (t, phone = false) => {
        const { page } = await device(t, browser, phone, { allTools: true, clock: true, lang: 'zh' });
        await play(page);
        await push(page, [tab(chrome), tab(web)], windowList);
        await page.evaluate(() => setInterval(() => receive('probe,1'), 500));
        await page.clock.runFor(3100);
        await page.locator('#agent-toggle').waitFor({ state: 'attached' });
        return page;
    };

    await t.test('B1 B5 all tools enabled, three tabs and AI in every state', async t => {
        const page = await setup(t);
        await page.clock.resume();
        const tools = page.locator('.toolbar-tools > .taskbar-pin');
        const more = page.locator('.toolbar-more');
        const wide = ['agent-toggle', 'keyboard-toggle', 'upload-btn', 'download-btn', 'terminal-btn', 'console-btn'];
        for (const width of [1280, 1440, 1920, 320, 390, 700, 701]) {
            await page.setViewportSize({ width, height: 800 });
            await page.waitForFunction(width => document.querySelector('#taskbar').clientWidth === width
                && document.querySelector('.toolbar-tools').childElementCount === (width > 700 ? 6 : 4), width);
            assert.deepEqual(await tools.evaluateAll(nodes => nodes.map(n => n.id)),
                width > 700 ? wide : ['agent-toggle', 'keyboard-toggle', 'upload-btn', 'console-btn']);
            assert.equal(await page.locator('.toolbar-status > button:visible').count(), 2);
            assert(await page.locator('.toolbar-status > .toolbar-more ~ #network-quality').isVisible());
            assert.equal(await page.locator('#taskbar').getByText('⋯').count(), 0);
            assert.equal((await more.boundingBox()).height, 28);
            assert.equal((await page.locator('#network-quality').boundingBox()).height, 28);
            const viewport = await page.locator('.toolbar-viewport').boundingBox();
            assert(viewport.width >= 90, JSON.stringify(viewport));
            if (width === 1280) assert(viewport.width >= 628 + 200, JSON.stringify(viewport));
            for (const state of ['idle', 'running', 'paused', 'done']) {
                await page.evaluate(state => agentSocket.onmessage({ data: JSON.stringify({
                    type: 'snapshot', configured: true, task: state === 'idle' ? null : {
                        id: 1, state, request: 'Open file', steps: [], reason: 'question', question: 'Continue?',
                    },
                }) }), state);
                assert(await page.locator('.toolbar-tools > #agent-toggle').isVisible());
                if (state !== 'idle') assert(await page.locator(`.agent-panel[data-state="${state}"] .agent-state-dot`).isVisible());
            }
        }
        await more.click();
        const tiles = await page.locator('.toolbar-more-menu .taskbar-pin').evaluateAll(nodes => nodes.map(n => {
            const r = n.getBoundingClientRect();
            return [n.id || n.classList[1], r.width, r.height, r.top];
        }));
        assert.deepEqual(tiles.map(t => t[0]), ['pin-toggle', 'toolbar-display-mode', 'mic-toggle', 'camera-toggle', 'proxy-btn']);
        assert(tiles.every(([, w, h]) => w === 40 && h === 40));
        assert(tiles[0][3] === tiles[3][3] && tiles[4][3] > tiles[0][3]);
        await page.locator('#proxy-btn').click();
        assert(await page.locator('.toolbar-more-menu').isHidden());
    });

    await t.test('B1 hover opens both flyouts above the empty desktop app list', async t => {
        const { page } = await device(t, browser, false, { apps: [chrome, web] });
        // Both flyouts overlap the second app at this size.
        await page.setViewportSize({ width: 390, height: 300 });
        await play(page);
        await push(page);
        const app = await entry(page, web.id).boundingBox();
        assert.equal(await page.locator('.toolbar-more').getAttribute('aria-label'), 'More tools');
        for (const [trigger, panel] of [['.toolbar-more', '.toolbar-more-menu'], ['#network-quality', '.toolbar-info']]) {
            const button = page.locator(trigger), flyout = page.locator(panel);
            await button.hover();
            await flyout.waitFor();
            assert.equal(await button.getAttribute('title'), null);
            assert(await flyout.evaluate((node, { x, y, width, height }) =>
                node.contains(document.elementFromPoint(x + width / 2, y + height / 2)), app), panel);
            await page.mouse.move(5, 5);
            await flyout.waitFor({ state: 'hidden' });
        }
    });

    await t.test('B1 B6 hovering keeps remote keys down, pinning, auto-hide and keyboard navigation', async t => {
        const page = await setup(t);
        await page.clock.resume();
        const more = page.locator('.toolbar-more'), menu = page.locator('.toolbar-more-menu');
        const status = page.locator('#network-quality'), info = page.locator('.toolbar-info');
        const pin = page.locator('#pin-toggle'), mode = page.locator('.toolbar-display-mode');
        const focused = node => node.evaluate(n => n === document.activeElement);
        const keys = () => page.evaluate(() => sent.filter(m => /^(kd,|ku,|kr$)/.test(m)));
        await page.mouse.move(100, 100);
        await page.evaluate(() => { document.querySelector('#overlayInput').focus(); sent.length = 0; });
        await page.keyboard.down('a');
        await more.hover();
        await menu.waitFor({ timeout: 300 });
        assert.deepEqual(await keys(), ['kd,97']);
        assert(await focused(page.locator('#overlayInput')));
        await page.keyboard.up('a');
        await page.keyboard.press('b');
        assert.deepEqual(await keys(), ['kd,97', 'ku,97', 'kd,98', 'ku,98']);
        const rect = await more.boundingBox();
        await page.mouse.move(rect.x + 14, rect.y - 3);
        await page.waitForTimeout(380);
        assert(await menu.isVisible(), 'the gap is part of the trigger');
        await pin.hover();
        await page.waitForTimeout(380);
        assert(await menu.isVisible());
        await status.hover();
        await info.waitFor({ timeout: 110 });
        assert(await menu.isHidden());
        await page.mouse.move(300, 300);
        await page.waitForTimeout(150);
        assert(await info.isVisible());
        await info.waitFor({ state: 'hidden', timeout: 350 });

        await more.hover();
        await menu.waitFor();
        await more.click();
        await pin.click();
        assert.equal(await pin.getAttribute('aria-pressed'), 'false');
        await page.mouse.move(300, 300);
        await page.waitForTimeout(850);
        assert(await page.locator('#taskbar.visible').count());
        assert(await menu.isVisible());
        await more.click();
        assert(await menu.isHidden());
        await page.mouse.move(300, 300);
        await page.locator('#taskbar.visible').waitFor({ state: 'detached' });
        await page.waitForTimeout(200);
        await page.mouse.move(rect.x + 14, 795);
        await page.waitForTimeout(400);
        // Chromium can defer :hover until the next pointer movement.
        assert(await more.evaluate((n, x) => n.contains(document.elementFromPoint(x, 795)), rect.x + 14));
        assert(await menu.isHidden(), 'a stationary pointer does not open a sliding bar');
        await more.focus();
        await page.evaluate(() => sent.length = 0);
        await page.keyboard.press('Enter');
        assert(await focused(pin));
        await page.keyboard.press('ArrowDown');
        assert(await focused(page.locator('#proxy-btn')));
        await page.keyboard.press('ArrowUp');
        assert(await focused(pin));
        await page.keyboard.press('Space');
        assert.equal(await pin.getAttribute('aria-pressed'), 'true');
        await page.keyboard.press('ArrowRight');
        assert(await focused(mode));
        await page.keyboard.press('Enter');
        assert.equal(await mode.getAttribute('aria-pressed'), 'true');
        await page.keyboard.press('Shift+Tab');
        assert(await focused(pin));
        await page.keyboard.press('Escape');
        assert(await focused(more) && await menu.isHidden());
        await page.keyboard.press('Tab');
        assert(await focused(status));
        await page.keyboard.press('Space');
        assert(await focused(info.getByRole('button')));
        await page.keyboard.press('Tab');
        assert(await focused(info.locator('a').first()));
        await page.keyboard.press('ArrowDown');
        assert(await focused(info.locator('a').last()));
        await page.keyboard.press('Escape');
        assert(await focused(status) && await info.isHidden());
        // Focus changes cancel pending clipboard transfers with kr. No
        // keyboard navigation event should be forwarded to the application.
        assert.deepEqual((await keys()).filter(m => m !== 'kr'), []);
    });

    await t.test('B2 B3 B7 live metrics, debounce, recovery and session changes', async t => {
        const page = await setup(t);
        const button = page.locator('#network-quality'), info = page.locator('.toolbar-info');
        await page.evaluate(async () => {
            await __ivncRecovery.check();
            window.rtt = 45;
            let packets = 0;
            __ivncWebRTC.getConnectionStats = async () => ({
                general: { currentRoundTripTime: rtt / 1000, packetsReceived: ++packets, packetsLost: 0, connectionType: 'direct' },
                video: { bytesReceived: packets * 125000, framesPerSecond: 30, jitterBufferEmittedCount: packets, jitterBufferDelay: packets * .005 },
                audio: {},
            });
            receive('network,{"delay_ms":42,"reduced":true}');
            __ivncWebRTC.onconnectionstatechange('connected');
        });
        await button.click();
        assert.equal(await info.locator('.ipv4-display').innerText(), '183.193.180.6');
        const width = (await info.boundingBox()).width;
        const shapes = new Set(), colors = new Set();
        const check = async (level, text = '') => {
            assert(await page.locator('#network-quality.' + level).count(), await button.getAttribute('aria-label'));
            assert.equal((await button.innerText()).trim(), text);
            shapes.add(await button.locator('path').last().getAttribute('d'));
            colors.add(await button.evaluate(n => getComputedStyle(n).color));
            assert.equal((await info.boundingBox()).width, width);
        };
        await check('unknown');
        await page.clock.runFor(4000);
        await check('good');
        assert.deepEqual(await info.locator('dd').allTextContents(), ['45ms', '0.0%', '30', '1.00Mbps', '5ms', 'direct', '42ms']);
        await language(page, 'en');
        assert.match(await button.getAttribute('aria-label'), /Network: Good.*RTT: 45ms.*Picture delay: 42ms.*quality reduced.*Public IP: 183.193.180.6.*Connections: 1/s);
        assert.equal(await button.getAttribute('title'), null);
        await page.evaluate(() => receive('ipv4,203.0.113.10'));
        assert.equal(await info.locator('.ipv4-display').innerText(), '203.0.113.10');
        assert.equal(await info.getByRole('link', { name: 'Test reachability' }).getAttribute('href'), 'https://ping.pe/203.0.113.10');
        assert.match(await button.getAttribute('aria-label'), /Public IP: 203\.0\.113\.10/);
        await page.evaluate(() => window.rtt = 149);
        await page.clock.runFor(2000);
        await check('fair');
        await language(page, 'zh');
        await page.evaluate(() => window.rtt = 1234);
        await page.clock.runFor(1000);
        await check('fair');
        assert.equal(await info.locator('dd').first().innerText(), '1234ms');
        await page.clock.runFor(1000);
        await check('poor', '网络：差');
        await page.evaluate(() => window.rtt = 60);
        await page.clock.runFor(2000);
        await check('poor', '网络：差');
        await page.clock.runFor(1000);
        await check('good');
        for (const count of [2, 1]) {
            await page.route('**/clients', route => route.fulfill({ json: { webrtc_sessions: count } }));
            await page.evaluate(() => __ivncRecovery.check());
            await page.clock.runFor(1000);
            await check('good', count === 2 ? '2' : '');
            assert.equal(await button.locator('#conn-indicator').isVisible(), count > 1);
            assert.match(await info.innerText(), new RegExp('连接数: ' + count));
        }
        await play(page, 'connection-error');
        await check('offline', '已断开');
        assert.equal(shapes.size, 5);
        assert.equal(colors.size, 5);
        await play(page);
        await page.evaluate(() => __ivncWebRTC.onconnectionstatechange('connected'));
        await check('unknown');
    });

    await t.test('B1 B3 the active embedded web view supplies navigation and its network level', async t => {
        const page = await setup(t);
        await page.clock.resume();
        await page.locator('.taskbar-item[data-app-id="web"]').click();
        const frame = await (await active(page, web.id).elementHandle()).contentFrame();
        await connect(frame);
        await play(frame);
        await page.locator('.toolbar-tools > #web-reload').waitFor();
        assert.deepEqual(await page.locator('.toolbar-tools > *').evaluateAll(nodes => nodes.slice(-4).map(n => n.id)),
            ['console-btn', 'web-back', 'web-forward', 'web-reload']);
        await page.locator('#network-quality').click();
        await frame.locator('#overlayInput').click();
        await page.locator('.toolbar-info').waitFor({ state: 'hidden' });
        await play(frame, 'connection-error');
        await page.locator('#network-quality.offline').waitFor();
        assert.equal(await frame.evaluate(() => __ivncWebRTC.networkQuality.level), 'offline');
        assert.equal(await page.locator('#web-back').count(), 0);
        await page.locator('.taskbar-item[data-key^="window:"]').click();
        await page.locator('#network-quality.offline').waitFor({ state: 'detached' });
    });

    await t.test('B4 starting, active and stopped devices use the original button, errors mark More', async t => {
        const page = await setup(t);
        await page.evaluate(() => {
            Object.defineProperty(navigator, 'mediaDevices', { configurable: true, value: {
                getUserMedia: ({ audio }) => new Promise(resolve => {
                    const track = { kind: audio ? 'audio' : 'video', readyState: 'live', stop() { this.readyState = 'ended'; } };
                    window.grant = () => resolve({ getTracks: () => [track] });
                }),
            } });
            __ivncWebRTC.uplink = {
                available: () => true,
                request(kind, track, report) {
                    window.writing = report;
                    return { stop: async () => track.readyState === 'ended' };
                },
            };
            __ivncWebRTC.onuplinkchange();
        });
        const more = page.locator('.toolbar-more');
        const dot = () => more.evaluate(n => getComputedStyle(n, '::after').content !== 'none');
        await more.click();
        assert(!await dot());
        for (const id of ['mic-toggle', 'camera-toggle']) {
            const tile = page.locator('.toolbar-more-menu #' + id);
            const live = page.locator('.toolbar-status > #' + id);
            await tile.click();
            assert.equal(await live.getAttribute('data-state'), 'starting');
            await page.evaluate(() => grant());
            assert.equal(await live.getAttribute('data-state'), 'sending');
            await page.evaluate(() => writing('on'));
            assert.equal(await live.getAttribute('aria-pressed'), 'true');
            assert(await live.evaluate(n => n.nextElementSibling.matches('.toolbar-more')));
            await live.click();
            assert.equal(await tile.getAttribute('data-state'), 'off');
            await more.click();
        }
        await page.locator('#mic-toggle').click();
        await page.evaluate(() => grant());
        await page.evaluate(() => writing('denied'));
        assert(await dot());
        await page.evaluate(() => __ivncMediaCapture.stopAll());
        assert(!await dot());
    });

    await t.test('B5 touch opens only once and preserves the round tool in both orientations and on tablets', async t => {
        const page = await setup(t, true);
        for (const [width, height] of [[390, 844], [844, 390], [1024, 768]]) {
            await page.setViewportSize({ width, height });
            await page.clock.runFor(100);
            assert(await page.locator('.toolbar-assist').isVisible());
            assert(await page.locator('.toolbar-more').isHidden());
            assert.equal(await page.locator('.toolbar-assist-menu #agent-toggle').count(), 1);
            const button = page.locator('.toolbar-status > #network-quality');
            assert.equal((await button.boundingBox()).height, 44);
            await button.tap();
            await page.clock.runFor(450);
            const rect = await page.locator('.toolbar-info').boundingBox();
            assert(rect && rect.y >= 0 && rect.x >= 0 && rect.x + rect.width <= width && rect.y + rect.height <= height - 44);
            await button.tap();
            assert(await page.locator('.toolbar-info').isHidden());
        }
    });
});

// Application views receive their own taskbar, separate from the desktop's tabs.
const windows = (view, list, seen) => view.evaluate(data =>
    receive('taskbar,' + JSON.stringify(data)), { windows: list, window_seen: seen });
const waiting = 'Waiting for the application window…';
const missing = 'The application is running but has not opened a window.';
const closedWindow = "The application's window is closed, but it is still running.";

for (const engine of ['chromium', 'webkit']) test(engine + ' / application windows', async t => {
    const browser = await engines[engine].launch(engine === 'chromium' ? { executablePath: process.env.CHROME_BIN } : {});
    t.after(() => browser.close());
    await t.test('N1–N3 N7 thresholds, fast starts, splash gaps, minimize and reopen', async t => {
        const { page, api } = await device(t, browser, false, { path: '/app-view/test/', clock: true });
        const advance = ms => page.clock.fastForward(ms);
        const status = page.locator('.window-notice [role=status]');
        await play(page);
        await advance(16000);
        assert.equal(await status.textContent(), '', 'no snapshot yet');
        await page.evaluate(() => {
            window.changes = [];
            const node = document.querySelector('.window-notice [role=status]');
            new MutationObserver(() => changes.push(node.textContent)).observe(node, { childList: true });
        });
        for (const app_id of ['google-chrome', 'org.gtk.Demo', 'ivnc-web']) {
            for (let i = 0; i < 10; i++) {
                await windows(page, [], false);
                await advance(1499);
                await windows(page, [{ id: i, app_id }], true);
                await advance(16000);
            }
        }
        assert.deepEqual(await page.evaluate(() => changes), [], 'no flash on 30 fast starts');
        // Measure only timers scheduled by the taskbar handler, excluding
        // existing activity reports, recovery and the fixture's fake clock.
        assert.deepEqual(await page.evaluate(() => {
            const original = { setTimeout, clearTimeout, setInterval };
            const pending = new Map();
            window.setTimeout = (fn, ms) => {
                const id = original.setTimeout(fn, ms);
                pending.set(id, ms);
                return id;
            };
            window.clearTimeout = id => { pending.delete(id); original.clearTimeout(id); };
            window.setInterval = window.setTimeout;
            try {
                receive('taskbar,{"windows":[],"window_seen":true}');
                const timers = [...pending.values()];
                receive('taskbar,{"windows":[{"id":1,"minimized":true}]}');
                receive('taskbar,{"windows":[{"id":1}]}');
                return [timers, [...pending.values()]];
            } finally { Object.assign(window, original); }
        }), [[1500], []], 'no idle window timer');
        await windows(page, [], false);
        await advance(1499);
        assert.equal(await status.textContent(), '');
        await advance(1);
        assert.equal(await status.textContent(), waiting);
        await advance(6500);
        await windows(page, windowList, true);
        assert.equal(await status.textContent(), '', 'late window at 8 s');
        await windows(page, [], true);
        await advance(1000);
        await windows(page, [{ id: 2, minimized: true }], true);
        await advance(18000);
        assert.deepEqual(await page.evaluate(() => changes), [waiting, '']);
        await windows(page, [], true);
        await advance(1499);
        assert.equal(await status.textContent(), '');
        await advance(1);
        assert.equal(await status.textContent(), closedWindow);
        await windows(page, windowList, true);
        assert.equal(await status.textContent(), '');
        await windows(page, [], false);
        await advance(1500);
        await windows(page, [], false);
        await advance(13499);
        assert.equal(await status.textContent(), waiting);
        await advance(1);
        assert.match(await status.textContent(), /^The application is running but has not opened a window\.\n.*server.*command-line/);
        await windows(page, [], false);
        assert.equal(await page.evaluate(() => changes.length), 6, 'one live change per transition');
        await language(page, 'zh');
        assert.match(await status.textContent(), /^应用正在运行，但没有打开窗口。/);
        assert.deepEqual(api.logs.concat(api.starts), []);
    });
    await t.test('N4 a fresh viewer, reload, reconnect, old runtime and competing notices', async t => {
        const { page } = await device(t, browser, false, { path: '/app-view/second/', clock: true });
        const status = page.locator('.window-notice [role=status]');
        for (const seen of [true, false]) {
            await windows(page, [], seen);
            await page.clock.fastForward(16000);
            assert.equal(await status.textContent(), '', 'no video yet');
            await play(page);
            assert((await status.textContent()).startsWith(seen ? closedWindow : missing));
            await page.reload();
            await connect(page);
        }
        await play(page);
        await windows(page, [], true);
        await page.clock.fastForward(1500);
        for (const fault of ['blocked', 'decode-error', 'playback-error', 'no-data', 'connection-error', 'unsupported']) {
            await play(page, fault);
            assert.equal(await status.textContent(), '');
            assert(await page.locator('#status-display').isVisible());
            await play(page);
            assert.equal(await status.textContent(), closedWindow);
        }
        await page.evaluate(() => __ivncWebRTC.onconnectionstatechange('disconnected'));
        assert.equal(await status.textContent(), '');
        await page.evaluate(() => __ivncWebRTC.ondatachannelclose());
        await connect(page);
        await page.evaluate(() => __ivncWebRTC.onconnectionstatechange('connected'));
        await page.clock.fastForward(16000);
        assert.equal(await status.textContent(), '', 'await the new channel snapshot');
        await windows(page, []);
        await page.clock.fastForward(16000);
        assert.equal(await status.textContent(), waiting, 'legacy snapshot cannot establish past windows');
        await windows(page, windowList);
        await windows(page, []);
        await page.clock.fastForward(1500);
        assert.equal(await status.textContent(), closedWindow);
        await page.evaluate(() => window.dispatchEvent(new CustomEvent('ivnc-view-ended', { detail: 'administrator' })));
        await page.clock.fastForward(16000);
        assert.equal(await status.textContent(), '');
    });
    await t.test('N4 N6 reloading an embedded view drops its history, popups and restrictions take priority', async t => {
        const { page } = await device(t, browser, false, { path: '/?app=web', clock: true, enabled: false, lang: 'zh' });
        await play(page);
        await push(page, [tab(web)]);
        const frame = await (await active(page, web.id).elementHandle()).contentFrame();
        await connect(frame);
        await play(frame);
        await windows(frame, [], true);
        await page.clock.fastForward(1500);
        const notice = page.locator('.app-stream.active .window-notice');
        await notice.getByText('应用的窗口已关闭，程序仍在运行。').waitFor();
        assert.equal(await notice.locator('button').count(), 0);
        const clipboard = frame.locator('.clipboard-assist');
        await clipboard.evaluate(el => el.hidden = false);
        await notice.waitFor({ state: 'hidden' });
        await clipboard.evaluate(el => el.hidden = true);
        await notice.waitFor();
        await Promise.all([page.waitForEvent('framenavigated', f => f === frame), frame.evaluate(() => location.reload())]);
        await connect(frame);
        await play(frame);
        await windows(frame, windowList, true);
        await frame.evaluate(() => parent.postMessage({ type: 'ivnc-view-window', view: '/app-view/old/', state: 'closed' }, location.origin));
        await page.clock.fastForward(16000);
        assert(await notice.isHidden());
        await windows(frame, [], false);
        await page.clock.fastForward(1500);
        await notice.getByText('正在等待应用窗口…').waitFor();
        await frame.evaluate(() => window.dispatchEvent(new CustomEvent('ivnc-view-ended', { detail: 'revoked' })));
        await notice.waitFor({ state: 'hidden' });
    });
    await t.test('N6 remote, hover and small grid views never offer management actions', async t => {
        const { page, api } = await device(t, browser, false, { clock: true });
        await page.evaluate(members => localStorage.setItem('ivnc.multiAppView', JSON.stringify(members)), [remote, web]);
        await page.reload();
        await connect(page);
        await play(page);
        await push(page, [{ ...tab(remote), preview_supported: true }, tab(web)]);
        const open = async (app, seen) => {
            await page.locator(`.taskbar-item[data-app-id="${app.id}"]`).click();
            const frame = await (await active(page, app.id).elementHandle()).contentFrame();
            await connect(frame);
            await play(frame);
            await windows(frame, [], seen);
            await page.clock.fastForward(15000);
        };
        await open(remote, false);
        const notice = page.locator('.app-stream.active .window-notice');
        await notice.getByText(missing, { exact: false }).waitFor();
        assert.equal(await notice.locator('button').count(), 0);
        await open(web, true);
        await notice.getByText(closedWindow).waitFor();
        await page.locator('.taskbar-item[data-app-id="remote"]').hover();
        await page.clock.fastForward(500);
        const popup = page.locator('.toolbar-hover-preview');
        await popup.getByText('No window open').waitFor();
        assert(await notice.isHidden());
        assert.equal(await popup.locator('button').count(), 0);
        await page.locator('.toolbar-multi-app').click();
        await page.setViewportSize({ width: 370, height: 520 });
        await page.evaluate(() => window.dispatchEvent(new Event('resize')));
        await page.clock.runFor(300);
        const tiles = page.locator('.app-stream.preview .window-notice');
        assert.deepEqual(await tiles.allTextContents(), ['No window open', 'Window closed']);
        assert.equal(await tiles.locator('button').count(), 0);
        assert(await tiles.evaluateAll(nodes => nodes.every(node => node.clientHeight > 0
            && node.clientWidth >= node.scrollWidth && node.clientHeight <= node.parentElement.clientHeight - 28)));
        assert.deepEqual(api.logs.concat(api.starts), []);
    });
    for (const input of ['mouse', 'keyboard', 'touch']) await t.test('N1 N5 application actions by ' + input, async t => {
        const phone = input === 'touch';
        const { page } = await device(t, browser, phone, { path: '/?app=server', clock: true });
        const app = { id: 'server', name: 'Server' };
        const requests = [];
        await page.route('**/api/apps/server/{logs,stop,restart}', route => {
            const request = route.request();
            requests.push([request.method(), new URL(request.url()).pathname.split('/').pop()]);
            return route.fulfill({ json: { ok: true, logs: 'Listening on http://127.0.0.1:7860' } });
        });
        await play(page);
        await push(page, [tab(app)]);
        const view = async () => {
            const frame = await (await active(page, app.id).elementHandle()).contentFrame();
            await connect(frame);
            await play(frame);
            return frame;
        };
        const frame = await view();
        await windows(frame, [], false);
        const notice = page.locator('.app-stream.active .window-notice');
        await page.clock.fastForward(1500);
        await notice.getByText(waiting).waitFor();
        assert.equal(await notice.locator('button').count(), 0);
        await page.clock.fastForward(13500);
        await notice.getByText(missing, { exact: false }).waitFor();
        assert.deepEqual(requests, []);
        assert.deepEqual(await notice.locator('button').allTextContents(), ['View log', 'Restart', 'Stop']);
        assert(await page.locator('[data-app-id="server"] .taskbar-app-dot.connected').isVisible());
        assert.match(await page.locator('.taskbar-item[data-app-id="server"]').getAttribute('aria-label'), /running/);
        assert(await active(page, app.id).evaluate(node => document.activeElement === node));
        if (input === 'mouse') {
            const line = await notice.locator('[role=status]').boundingBox();
            await frame.evaluate(() => {
                window.wheeled = false;
                document.querySelector('#overlayInput').addEventListener('wheel', () => window.wheeled = true);
            });
            await page.mouse.move(line.x + line.width / 2, line.y + 5);
            await page.mouse.wheel(0, 75);
            await frame.waitForFunction(() => window.wheeled);
            await page.keyboard.press('a');
            assert(await frame.evaluate(() => sent.includes('kd,97')));
            await page.keyboard.press('Tab');
            await windows(frame, windowList, true);
            await notice.waitFor({ state: 'hidden', timeout: 300 });
            await page.keyboard.press('Tab');
            assert(await frame.evaluate(() => sent.includes('kd,65289')), 'Tab returns to the window');
            await windows(frame, [], true);
            await page.clock.fastForward(1500);
            await notice.getByText(closedWindow).waitFor();
        }
        const enter = async name => {
            const button = notice.getByRole('button', { name, exact: true });
            if (phone) return button.tap();
            if (input === 'mouse') return button.click();
            for (let i = 0; i < 3 && !(await button.evaluate(el => document.activeElement === el)); i++) {
                await page.keyboard.press('Tab');
            }
            assert(await button.evaluate(el => document.activeElement === el), name);
            await page.keyboard.press('Enter');
        };
        if (phone) {
            const line = await notice.locator('[role=status]').boundingBox();
            await frame.evaluate(() => document.querySelector('#overlayInput').addEventListener('touchstart', () => window.touched = true));
            await page.touchscreen.tap(line.x + line.width / 2, line.y + 5);
            assert(await frame.evaluate(() => window.touched));
            for (const [width, height] of [[320, 640], [640, 320]]) {
                await page.setViewportSize({ width, height });
                await page.evaluate(() => window.dispatchEvent(new Event('resize')));
                await page.clock.runFor(100);
                const rect = await notice.boundingBox();
                assert(rect.x >= 0 && rect.y >= 0 && rect.x + rect.width <= width && rect.y + rect.height <= height, JSON.stringify(rect));
            }
        }
        await enter('View log');
        const settings = page.frameLocator('#settings-frame');
        await settings.locator('#log-content').getByText('Listening on http://127.0.0.1:7860').waitFor();
        assert(await notice.isHidden());
        await settings.locator('#log-close-btn').click();
        await notice.waitFor();
        await Promise.all([page.waitForEvent('framedetached', f => f === frame), enter('Restart')]);
        const next = await view();
        await windows(next, [], true);
        await page.clock.fastForward(1500);
        assert(await page.locator('.toolbar-notice').isVisible());
        assert(await notice.isHidden());
        await page.clock.fastForward(3501);
        await notice.getByText(closedWindow).waitFor();
        await Promise.all([page.waitForResponse('**/api/apps/server/stop'), enter('Stop')]);
        assert.deepEqual(requests, [['GET', 'logs'], ['POST', 'restart'], ['POST', 'stop']]);
        await push(page);
        assert.equal(await notice.count(), 0);
    });
});

const notification = (page, id, count = 1, title = 'Message') => page.evaluate(data =>
    receive('notification,' + JSON.stringify(data)), {
    app: chrome.id, key: 'launch', count, closed: [],
    latest: { id, title, body: '<img src=x onerror=alert(1)>' + '长'.repeat(460) },
});
const responses = page => page.evaluate(() => sent.filter(m => m.startsWith('notification,'))
    .map(m => JSON.parse(m.slice('notification,'.length))));
const hidePage = (page, hidden) => page.evaluate(value => {
    Object.defineProperty(document, 'hidden', { configurable: true, value });
    document.dispatchEvent(new Event('visibilitychange'));
}, hidden);

for (const engine of ['chromium', 'webkit']) test(engine + ' / desktop notifications', async t => {
    const browser = await engines[engine].launch(engine === 'chromium' ? { executablePath: process.env.CHROME_BIN } : {});
    t.after(() => browser.close());
    const unread = n => ({ ...tab(chrome), unread: n });
    const other = { ...tab(web), unread: 2 };
    const selector = '.taskbar-item[data-app-id="builtin-chrome"]';

    await t.test('unopened tab, escaped content, replacement, click and no replay', async t => {
        const { page, api } = await device(t, browser, false);
        assert.equal(await page.evaluate(() => originalLabel), 'desktop');
        await play(page);
        await push(page, [tab(chrome), other], windowList);
        const width = async () => (await page.locator(selector).boundingBox()).width;
        const original = await width();
        const notice = page.locator('.app-notice');
        await page.locator('#overlayInput').focus();
        await push(page, [unread(10), other], windowList);
        await notification(page, 1, 10);
        await notification(page, 1, 0, '<b>new</b>');
        await notice.waitFor();
        assert.equal(await width(), original);
        assert.equal(await page.locator(selector + ' .toolbar-unread').innerText(), '9+');
        assert.match(await page.locator(selector).getAttribute('aria-label'), /10 unread/);
        assert.match(await page.title(), /^\(12\) /);
        assert.equal(await notice.locator('b,img').count(), 0);
        assert.match(await notice.innerText(), /9 more/);
        assert.equal(await notice.locator('strong').textContent(), '<b>new</b>');
        assert.equal(await page.evaluate(() => document.activeElement.id), 'overlayInput');
        assert.deepEqual(api.views, []);
        for (const button of ['.toolbar-more', '#network-quality']) {
            await page.locator(button).click();
            assert(await notice.isHidden());
            assert.equal(await page.locator(selector + ' .toolbar-unread').innerText(), '9+');
            await page.keyboard.press('Escape');
            await notice.waitFor();
        }
        await notice.locator('.app-notice-open').click();
        await active(page, chrome.id).waitFor();
        const sent = await responses(page);
        assert.deepEqual(sent.find(m => m.action), { app: chrome.id, id: 1, key: 'launch', action: 'open' });
        assert.deepEqual(sent.at(-1), { visible: [chrome.id] });
        await push(page, [tab(chrome), other], windowList);
        assert.match(await page.title(), /^\(2\) /);
        assert.equal(await notice.count(), 0);
        await page.reload();
        await connect(page);
        await push(page, [tab(chrome), other], windowList);
        assert.match(await page.title(), /^\(2\) /);
        assert.equal(await notice.count(), 0);
    });

    await t.test('front, hidden, visible, hover, dialogs, keyboard and dismiss', async t => {
        const { page } = await device(t, browser, false, { path: '/?app=builtin-chrome', clock: true });
        await play(page);
        await push(page, [tab(chrome)]);
        const notice = page.locator('.app-notice');
        const frame = await (await active(page, chrome.id).elementHandle()).contentFrame();
        await connect(frame);
        assert.equal(await frame.evaluate(() => originalLabel), 'input');
        assert.deepEqual(await responses(frame), []);
        await play(frame);
        await windows(frame, windowList, true);
        await notification(page, 1);
        await notice.waitFor();
        assert.doesNotMatch(await page.title(), /^\(/);
        assert.equal(await page.locator(selector + ' .toolbar-unread').innerText(), '');
        await page.keyboard.press('a');
        assert(await frame.evaluate(() => sent.includes('kd,97')));
        await page.keyboard.press('Tab');
        assert(await notice.locator('.app-notice-open').evaluate(el => document.activeElement === el));
        await page.keyboard.press('Escape');
        assert.equal((await responses(page)).at(-1).action, 'dismiss');
        assert(await active(page, chrome.id).evaluate(el => document.activeElement === el));
        await notification(page, 1);
        await frame.locator('.clipboard-assist').evaluate(el => el.hidden = false);
        await notice.waitFor({ state: 'hidden' });
        await page.clock.fastForward(7000);
        await frame.locator('.clipboard-assist').evaluate(el => el.hidden = true);
        await notice.waitFor();
        await notice.hover();
        await page.clock.fastForward(7000);
        assert(await notice.isVisible());
        await notice.getByRole('button', { name: 'Dismiss notification' }).click();
        assert.equal((await responses(page)).at(-1).action, 'dismiss');
        await hidePage(page, true);
        assert.deepEqual((await responses(page)).at(-1), { visible: [] });
        await push(page, [unread(2)]);
        await notification(page, 2);
        await notification(page, 3, 1, 'Newest');
        await page.clock.fastForward(8000);
        assert.match(await page.title(), /^\(2\) /);
        assert.equal(await notice.count(), 0);
        await page.evaluate(() => document.body.appendChild(document.createElement('dialog')).showModal());
        await hidePage(page, false);
        assert.deepEqual((await responses(page)).at(-1), { visible: [chrome.id] });
        await push(page, [tab(chrome)]);
        await page.clock.fastForward(7000);
        assert(await notice.isHidden());
        await page.evaluate(() => document.querySelector('dialog[open]').close());
        await notice.waitFor();
        await language(page, 'zh');
        assert.match(await notice.innerText(), /另有 1 条/);
        assert.equal(await notice.locator('strong').textContent(), 'Newest');
        await notice.locator('.app-notice-open').focus();
        await page.keyboard.press('Enter');
        assert.equal((await responses(page)).at(-1).id, 3);
        await page.mouse.move(5, 300);
        await notification(page, 4);
        await page.clock.runFor(6100);
        assert(await notice.isHidden());
        assert.equal((await responses(page)).at(-1).action, 'expire');
    });

    await t.test('burst leaves input in the other app, menus show its unread total', async t => {
        const { page } = await device(t, browser, false, { path: '/?app=web', apps: [web, chrome] });
        await play(page);
        await push(page, [tab(web), tab(chrome)]);
        const frame = await (await active(page, web.id).elementHandle()).contentFrame();
        await connect(frame);
        await play(frame);
        await windows(frame, windowList, true);
        // A burst comes over the wire in batches, each carrying one text.
        for (let i = 1; i <= 40; i++) {
            await push(page, [tab(web), unread(i * 250)]);
            await notification(page, i * 250, 250, 'Newest ' + i);
            if (i % 10 === 0) await page.keyboard.press('a');
        }
        const notice = page.locator('.app-notice');
        assert.equal(await notice.count(), 1);
        assert.match(await notice.innerText(), /9999 more/);
        assert.equal(await notice.locator('strong').innerText(), 'Newest 40');
        assert.equal(await frame.evaluate(() => sent.filter(m => m === 'kd,97').length), 4);
        assert.deepEqual(await responses(frame), []);
        await page.locator(selector).click({ button: 'right' });
        await page.locator('.toolbar-app-menu').getByText('10000 unread').waitFor();
        assert(await notice.isHidden());
        await page.keyboard.press('Escape');
        await plus(page).click();
        await entry(page).getByText('10000 unread').waitFor();
        assert(await notice.isHidden());
        await page.keyboard.press('Escape');
        await notice.waitFor();
    });

    await t.test('phone touch, overflow, floating shortcut, portrait and landscape', async t => {
        const { page } = await device(t, browser, true);
        await play(page);
        const many = Array.from({ length: 10 }, (_, i) => ({ ...tab(web), id: 'app' + i }));
        await push(page, [...many, unread(3)], windowList);
        await notification(page, 5, 3);
        const notice = page.locator('.app-notice');
        await notice.waitFor();
        assert.equal(await page.locator('.toolbar-scroll').last().getAttribute('data-unread'), '3');
        const tool = page.locator('.toolbar-assist');
        await tool.waitFor();
        for (const [width, height] of [[390, 844], [844, 390]]) {
            await page.setViewportSize({ width, height });
            await page.waitForTimeout(150);
            const rect = await notice.boundingBox();
            assert(rect.x >= 0 && rect.y >= 0 && rect.x + rect.width <= width && rect.y + rect.height < height - 36);
            const c = await tool.boundingBox();
            assert(rect.y + rect.height < c.y || c.y + c.height < rect.y || rect.x + rect.width < c.x || c.x + c.width < rect.x);
            assert((await notice.locator('.app-notice-body').boundingBox()).height <= 41);
        }
        await notice.locator('.app-notice-open').tap();
        await active(page, chrome.id).waitFor();
        assert.equal((await responses(page)).find(m => m.action).action, 'open');
    });

    await t.test('multi-app tiles are visible, close and termination withdraw notices', async t => {
        const { page } = await device(t, browser, false);
        await page.evaluate(members => localStorage.setItem('ivnc.multiAppView', JSON.stringify(members)),
            [chrome, web].map(({ id, name }) => ({ id, name })));
        await page.reload();
        await connect(page);
        await play(page);
        await push(page, [tab(chrome), tab(web)], windowList);
        await page.locator('.toolbar-multi-app').click();
        assert.deepEqual((await responses(page)).at(-1), { visible: [chrome.id, web.id] });
        await notification(page, 6);
        const notice = page.locator('.app-notice');
        await notice.waitFor();
        assert.doesNotMatch(await page.title(), /^\(/);
        await page.evaluate(() => receive('notification,{"app":"builtin-chrome","key":"launch","closed":[6]}'));
        assert.equal(await notice.count(), 0);
        await notification(page, 7);
        await push(page, [tab(web)], windowList);
        assert.equal(await notice.count(), 0);
        assert.deepEqual((await responses(page)).at(-1), { visible: [web.id] });
    });

    await t.test('standalone application, preview and embed never opt in', async t => {
        for (const path of ['/app-view/test/', '/?preview=1', '/?embed=1']) {
            const { page } = await device(t, browser, false, { path });
            assert.equal(await page.evaluate(() => originalLabel), 'input');
            await notification(page, 1);
            assert.deepEqual(await responses(page), []);
            assert.equal(await page.locator('.app-notice').count(), 0);
        }
    });
});
