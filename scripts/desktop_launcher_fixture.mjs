// Production desktop pages with a local data channel and mocked API.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
export const engines = createRequire(new URL('../web/ivnc/package.json', import.meta.url))('playwright');
const dist = new URL('../web/ivnc/dist/', import.meta.url);
export const origin = 'http://127.0.0.1:8089';
export const chrome = { id: 'builtin-chrome', name: 'Chrome', app_type: 'desktop', status: 'stopped' };
export const tab = (app, status = app.remote_state || 'running') => ({
    id: app.id, name: app.name, kind: app.app_type === 'remote' ? 'remote' : 'shared', status,
});
export const launcher = page => page.locator('.desktop-launcher');
export const entry = (page, id = chrome.id) => launcher(page).locator(`[data-app-id="${id}"] .launcher-open`);
export const active = (page, id) => page.locator(`.app-stream.active iframe[src^="/app-view/${id}/"]`);
export const push = (page, apps = [], windows = [], order_revision = 1) =>
    page.evaluate(data => receive('taskbar,' + JSON.stringify(data)), { windows, apps, order_revision });
export const play = (page, state = 'playing') => page.evaluate(state => __ivncWebRTC.onplaybackstatechange({ state }), state);
export const language = (page, lang) => page.evaluate(newValue =>
    window.dispatchEvent(new StorageEvent('storage', { key: 'ivnc.lang', newValue })), lang);

export async function connect(page) {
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

export async function device(t, browser, phone, { apps = [chrome], path = '/', enabled = true, lang = 'en', clock = false, allTools = false } = {}) {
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
        if (path === '/api/market') return respond({ sources: [], apps: [] });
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
