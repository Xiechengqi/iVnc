// Local browser tests. Use the real pages and client, with deterministic focus and agent events.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';

const root = fileURLToPath(new URL('../web/ivnc/', import.meta.url));
const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { createServer } = require('vite'), engines = require('playwright');
const shots = path.resolve(root, '../../target/ui/agent-notice');
const desktop = `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
<title>iVnc Remote Desktop</title><link rel="icon" href="/icons/icon.svg">
<style>#bar{position:fixed;inset:auto 0 0;height:36px} body{background:#25323d}</style>
<div id="bar"></div><iframe src="about:blank"></iframe>
<script type="module">
import { startDesktop } from '/ivnc-core.js';
import { createAgentPanel } from '/agent-panel.js';
import { createAgentClient } from '/agent-client.js';
const bar = document.getElementById('bar');
const panel = window.panel = createAgentPanel({host:bar,client:createAgentClient()});
bar.append(panel.button);
window.__ivncRecovery = {};
window.updateStatus = () => startDesktop();
</script>`;

function install({ hidden = true, focus = false, permission = 'granted', decision = 'granted',
    insecure, untouched, noStorage, throws, noCanvas, initial = null }) {
    if (insecure) Object.defineProperty(window, 'isSecureContext', { value: false });
    // Playwright's evaluate() counts as a click.
    if (untouched) Object.defineProperty(navigator, 'userActivation', { value: { hasBeenActive: false } });
    if (noStorage) Object.defineProperty(window, 'localStorage', { get() { throw Error('Blocked'); } });
    if (noCanvas) HTMLCanvasElement.prototype.getContext = () => null;
    Object.defineProperty(document, 'hidden', { get: () => hidden });
    document.hasFocus = () => focus;
    window.watch = (hide, focused, event) => {
        hidden = hide;
        focus = focused;
        if (!event) return;
        const target = ['blur', 'focus'].includes(event) ? window : document;
        target.dispatchEvent(new Event(event));
    };
    const calls = window.calls = { notes: [], sounds: [], permissions: 0, focus: 0, connects: 0, audioClosed: 0 };
    window.focus = () => { calls.focus++; };
    window.Notification = class {
        static permission = permission;
        static async requestPermission() { calls.permissions++; return this.permission = decision; }
        constructor(title, options) {
            if (throws) throw new TypeError('Unsupported');
            this.data = { title, ...options, closed: false };
            calls.notes.push(this.data);
            window.lastNotification = this;
        }
        close() { this.data.closed = true; }
    };
    window.AudioContext = class {
        currentTime = 0;
        state = 'suspended';
        async resume() { this.state = 'running'; }
        async suspend() { this.state = 'suspended'; calls.suspended = (calls.suspended || 0) + 1; }
        createGain() {
            return { connect() {}, gain: { setValueAtTime() {}, linearRampToValueAtTime() {} } };
        }
        createOscillator() {
            return {
                frequency: {}, connect() {}, start(at) { this.at = at; },
                stop(end) {
                    calls.sounds.push([this.frequency.value, this.at, end]);
                    setTimeout(() => this.onended?.());
                },
            };
        }
        close() { calls.audioClosed++; }
    };
    const NativeSocket = window.WebSocket;
    window.WebSocket = class {
        static OPEN = 1;
        static CONNECTING = 0;
        readyState = 0;
        constructor(url, protocols) {
            if (!url.endsWith('/api/agent/ws')) return new NativeSocket(url, protocols);
            calls.connects++;
            window.socket = this;
            queueMicrotask(() => {
                this.readyState = 1;
                this.onopen();
                this.push(initial, 'snapshot');
            });
        }
        push(task, type = 'task') {
            initial = task;
            this.onmessage({ data: JSON.stringify({ type, task, configured: true, target: { desktop: true } }) });
        }
        close() { this.readyState = 3; this.onclose?.(); }
    };
}

const run = { id: 5, conversation: 7, request: '查车次', state: 'running', steps: [] };
const ask = { ...run, state: 'paused', reason: 'question', question: '要订哪一天的票？' };
const help = { ...run, state: 'paused', reason: 'limit' };
const done = { ...run, state: 'done', summary: '结果' };
const aiTitle = 'AI 对话 · iVnc', desktopTitle = 'iVnc Remote Desktop';
const waiting = '● 等你回答 - ', paused = '● 已暂停 - ', finished = '✓ 已完成 - ';
const push = (page, ...tasks) => page.evaluate(tasks => tasks.forEach(task => socket.push(task)), tasks);
const watch = (page, hidden, focus, event = 'visibilitychange') => page.evaluate(args => window.watch(...args), [hidden, focus, event]);
const calls = page => page.evaluate(() => window.calls);
const icon = page => page.locator('link[rel=icon]').getAttribute('href');
const bell = page => page.locator('header .agent-bell');
const title = (page, text) => page.waitForFunction(text => document.title === text, text);
const pressed = (page, value) => page.locator(`.agent-bell[aria-pressed="${value}"]`).waitFor({ state: 'attached' });

async function markedIcon(page, done = false) {
    await page.waitForFunction(() => document.querySelector('link[rel=icon]').href.startsWith('data:image/png'));
    const color = await page.evaluate(async () => {
        const image = new Image();
        image.src = document.querySelector('link[rel=icon]').href;
        await image.decode();
        const ctx = document.createElement('canvas').getContext('2d');
        ctx.drawImage(image, 0, 0);
        return Array.from(ctx.getImageData(47, 47, 1, 1).data);
    });
    assert.deepEqual(color, done ? [34, 197, 94, 255] : [251, 191, 36, 255]);
}

async function shot(page, name) {
    if (page.context().browser().browserType().name() !== 'chromium') return;
    await page.mouse.move(30, 300);
    await page.locator('header').screenshot({ path: path.join(shots, name + '.png') });
}

async function scenarios(t, browser, base) {
    async function check(name, testCase, mobile = false) {
        await t.test(name, async () => {
            const context = await browser.newContext({ locale: 'zh-CN', hasTouch: mobile, isMobile: mobile,
                viewport: mobile ? { width: 390, height: 600 } : { width: 1280, height: 800 } });
            const errors = [];
            async function load(route = '/ai', options = {}) {
                const page = await context.newPage();
                page.on('pageerror', e => errors.push(e.message));
                page.setDefaultTimeout(5000);
                await page.addInitScript(install, options);
                await page.goto(base + route);
                await bell(page).waitFor({ state: 'attached' });
                return page;
            }
            try {
                await testCase(load);
                assert.deepEqual(errors, []);
            } finally { await context.close(); }
        });
    }

    await check('page titles and typed hosts stay out of reminders and browser storage', async load => {
        const page = await load('/ai');
        await bell(page).click();
        const pageTitle = 'Private page title', site = 'private.example';
        const metadata = { pages: [pageTitle], steps: [{ number: 1, kind: 'type', text: 'type 15 characters', site, result: 'ok' }] };
        await push(page, { ...run, ...metadata, page: pageTitle }, { ...run, ...metadata, tidying: true, summary: done.summary });
        assert.equal(await page.title(), aiTitle);
        await push(page, { ...done, ...metadata });
        await title(page, finished + aiTitle);
        await page.waitForFunction(() => calls.notes.length === 1);
        const notifications = await calls(page);
        assert.equal(notifications.notes[0].body, run.request);
        const stored = await page.evaluate(() => JSON.stringify(localStorage));
        assert(!stored.includes(pageTitle) && !stored.includes(site));
    });

    await check('a watched page stays quiet for questions, automatic pauses and completion', async load => {
        const page = await load('/ai', { hidden: false, focus: true });
        const normal = await icon(page);
        assert(normal);
        await bell(page).click();
        for (const task of [ask, help, done]) {
            await push(page, run, task);
            assert.equal(await page.title(), aiTitle);
            assert.equal(await icon(page), normal);
        }
        await watch(page, true, false);
        await delay(1350);
        assert.equal(await page.title(), aiTitle);
        assert.deepEqual((await calls(page)).notes, []);
        assert.deepEqual((await calls(page)).sounds, []);
    });

    await check('desktop unread total and an outstanding question clear independently', async load => {
        const page = await load('/');
        const unread = count => page.evaluate(async count => (await import('/page-mark.js')).setPageUnread(count), count);
        await unread(3);
        await push(page, run, ask);
        await title(page, '(3) ' + waiting + desktopTitle);
        await markedIcon(page);
        const before = await icon(page);
        await unread(0);
        await title(page, waiting + desktopTitle);
        assert.equal(await icon(page), before);
        await unread(5);
        await push(page, run);
        await title(page, '(5) ' + desktopTitle);
        assert.notEqual(await icon(page), before);
        await unread(0);
        await title(page, desktopTitle);
    });

    await check('desktop status refresh preserves the mark and restores the latest icon and CPU', async load => {
        const page = await load('/');
        await push(page, run, ask);
        await title(page, waiting + desktopTitle);
        await markedIcon(page);
        const before = await icon(page);
        await watch(page, false, false);
        await page.evaluate(() => updateStatus());
        await title(page, waiting + 'iVNC - 37% cpu');
        await page.waitForFunction(old => document.querySelector('link[rel=icon]').href !== old, before);
        await markedIcon(page);
        const marked = await icon(page);
        await watch(page, true, false);
        await push(page, run);
        const normal = await icon(page);
        assert.notEqual(normal, marked);
        assert(normal.startsWith('data:image/png'));
        for (const task of [{ ...help, reason: 'user' }, { ...help, reason: 'takeover' }, { ...run, state: 'stopped' }]) {
            await push(page, task);
            assert.equal(await page.title(), 'iVNC - 37% cpu');
            assert.equal(await icon(page), normal);
        }
        await push(page, ask, { ...run, id: 6 });
        assert.equal(await page.title(), 'iVNC - 37% cpu');
        assert.equal((await calls(page)).permissions, 0);
    });

    await check('focus, iframe focus and leaving again mark only outstanding pauses', async load => {
        const page = await load('/', { hidden: false });
        const normal = await icon(page);
        await push(page, run, ask);
        await title(page, waiting + desktopTitle);
        await watch(page, false, true, 'focus');
        await title(page, desktopTitle);
        assert.equal(await icon(page), normal);
        await page.evaluate(() => {
            watch(false, false, 'blur');
            document.querySelector('iframe').contentWindow.focus();
            watch(false, true);
        });
        await delay(60);
        assert.equal(await page.title(), desktopTitle);
        for (const event of ['focusin', 'pointerdown', null]) {
            await watch(page, false, false, 'blur');
            await title(page, waiting + desktopTitle);
            await watch(page, false, true, event);
            await title(page, desktopTitle);
        }
        await watch(page, true, false);
        for (const reason of ['limit', 'stuck', 'error', 'restarted']) {
            await push(page, { ...help, reason });
            assert.equal(await page.title(), paused + desktopTitle);
        }
        await watch(page, false, true);
        await watch(page, false, false, 'blur');
        await title(page, paused + desktopTitle);
        await push(page, run, done);
        await title(page, finished + desktopTitle);
        await markedIcon(page, true);
        await watch(page, false, true, 'focus');
        await title(page, desktopTitle);
        await watch(page, true, false);
        assert.equal(await page.title(), desktopTitle);
    });

    for (const sound of [false, true]) await check(`tidying waits for the real end before the ${sound ? 'sound' : 'notification'} and title mark`, async load => {
        const page = await load('/ai', { insecure: sound });
        const normal = await icon(page);
        await bell(page).click();
        const tidy = { ...run, tidying: true, summary: '第一版' };
        await push(page, run, tidy, { ...tidy, state: 'paused', reason: 'user' }, { ...tidy, summary: done.summary });
        await delay(1400);
        assert.equal(await page.title(), aiTitle);
        assert.equal(await icon(page), normal);
        assert.equal((await calls(page)).sounds.length, sound ? 2 : 0); // Preview only.
        assert.deepEqual((await calls(page)).notes, []);
        await push(page, done, { ...done, revision: 9 });
        await title(page, finished + aiTitle);
        await markedIcon(page, true);
        await delay(1400);
        const result = await calls(page);
        assert.equal(result.sounds.length, sound ? 4 : 0);
        assert.deepEqual(result.notes.map(n => n.title), sound ? [] : ['AI 已完成']);
    });

    await check('initial snapshots, immediately reconnecting on unlock and finishing offline', async load => {
        const page = await load('/ai', { initial: done });
        assert.equal(await page.title(), aiTitle);
        await bell(page).click();
        const other = await load('/', { initial: ask });
        const third = await load('/ai', { initial: help });
        await title(other, waiting + desktopTitle);
        await title(third, paused + aiTitle);
        await delay(1400);
        for (const p of [page, other, third]) assert.deepEqual((await calls(p)).notes, []);
        await page.evaluate(task => {
            socket.push(task);
            socket.close();
            watch(false, false, 'visibilitychange');
        }, run);
        assert.equal((await calls(page)).connects, 2);
        await page.evaluate(task => socket.push(task, 'snapshot'), done);
        await title(page, finished + aiTitle);
    });

    await check('an outstanding question survives reloading after it was seen', async load => {
        const page = await load('/ai', { initial: ask });
        await title(page, waiting + aiTitle);
        await watch(page, false, true);
        await title(page, aiTitle);
        await watch(page, true, false);
        await page.reload();
        await title(page, waiting + aiTitle);
        await push(page, run);
        assert.equal(await page.title(), aiTitle);
    });

    await check('one reminder across /ai and desktop in ten races, watched peers clear both pages', async load => {
        const ai = await load(), panel = await load('/');
        await panel.locator('#agent-toggle').click();
        await pressed(ai, false);
        await pressed(panel, false);
        assert.equal((await calls(ai)).permissions, 0);
        for (const [page, name] of [[ai, 'ai'], [panel, 'sidebar']]) {
            assert.equal(await bell(page).getAttribute('title'), '有事时弹出通知');
            assert.equal(await bell(page).getAttribute('aria-label'), '有事时弹出通知');
            await shot(page, name + '-off');
        }
        await bell(ai).click();
        assert.equal((await calls(ai)).permissions, 1);
        await pressed(panel, true);
        assert.equal((await calls(panel)).permissions, 0);
        await shot(ai, 'ai-on');
        await shot(panel, 'sidebar-on');
        await ai.reload();
        await pressed(ai, true);
        assert.equal((await calls(ai)).permissions, 0);
        const pages = [ai, panel];
        const allNotes = async () => (await Promise.all(pages.map(calls))).flatMap(c => c.notes);
        for (let i = 0; i < 10; i++) {
            const question = '还要继续吗？' + Math.floor(i / 3);
            const task = { ...ask, question, step_count: Math.floor(i / 2), corrections: i % 2 ? ['今天'] : [] };
            await Promise.all(pages.map(p => push(p, run, task)));
            await Promise.all([title(ai, waiting + aiTitle), title(panel, waiting + desktopTitle)]);
            await delay(1450);
            const notes = await allNotes();
            assert.equal(notes.length, i + 1);
            assert.deepEqual(notes.filter(n => !n.closed).map(n => n.body), [question]);
        }
        await watch(panel, false, true);
        await title(ai, aiTitle);
        await title(panel, desktopTitle);
        await Promise.all(pages.map(p => push(p, run, help)));
        await title(ai, aiTitle);
        await watch(ai, false, true);
        await watch(panel, true, false);
        assert.equal(await panel.title(), desktopTitle);
        await delay(1400);
        assert.equal((await allNotes()).length, 10);
        assert((await allNotes()).every(n => n.closed));
        await watch(ai, true, false);
        await push(ai, run, ask);
        await ai.waitForFunction(() => calls.notes.at(-1)?.body === '要订哪一天的票？');
        await push(panel, run, ask);
        await delay(1400);
        assert.equal((await allNotes()).length, 11);
        await Promise.all(pages.map(p => push(p, run)));
        assert((await allNotes()).every(n => n.closed));
        await bell(panel).click();
        await pressed(ai, false);
        assert.equal((await calls(panel)).permissions, 0);
    });

    for (const [name, options, requests] of [
        ['refused', { decision: 'denied' }, 1], ['dismissed', { decision: 'default' }, 1],
        ['already denied', { permission: 'denied' }, 0], ['insecure', { insecure: true }, 0],
    ]) {
        await check(name + ' permission uses a short preview and a sound reminder', async load => {
            const page = await load('/ai', { permission: 'default', ...options });
            await pressed(page, false);
            await push(page, run, ask);
            assert.equal((await calls(page)).permissions, 0);
            assert.deepEqual((await calls(page)).sounds, []);
            await bell(page).click();
            await pressed(page, true);
            assert.equal((await calls(page)).permissions, requests);
            if (requests) assert.equal(await page.locator('#notice').textContent(), '浏览器没有允许通知，改用提示音');
            assert.equal(await bell(page).getAttribute('aria-label'), '有事时响提示音');
            const preview = (await calls(page)).sounds;
            assert.equal(preview.length, 2);
            assert(preview[1][2] < .5 && preview[1][0] !== preview[0][0]);
            await page.waitForFunction(() => calls.suspended === 1);
            await push(page, run, help);
            await page.waitForFunction(() => calls.sounds.length === 4);
            await bell(page).click();
            await pressed(page, false);
            assert.equal((await calls(page)).audioClosed, 1);
            assert.deepEqual((await calls(page)).notes, []);
        });
    }

    await check('the sound comes from a page that is allowed to play it', async load => {
        const page = await load('/ai', { insecure: true });
        await bell(page).click();
        const quiet = await load('/ai', { insecure: true, untouched: true });
        for (let i = 1; i <= 4; i++) {
            const task = { ...ask, step_count: i };
            await push(page, run, task);
            await push(quiet, run, task);
            await delay(1450);
            assert.equal((await calls(page)).sounds.length, 2 + 2 * i);
        }
        await title(quiet, waiting + aiTitle);
        assert.deepEqual((await calls(quiet)).sounds, []);
    });

    await check('a phone hides both bells, while still marking its tab', async load => {
        for (const route of ['/', '/ai']) {
            const page = await load(route);
            if (route === '/') await page.locator('#agent-toggle').click();
            assert(await bell(page).isHidden());
            await push(page, run, ask);
            assert((await page.title()).startsWith(waiting));
            assert.equal((await calls(page)).permissions, 0);
        }
    }, true);

    await check('a failed constructor falls back to sound, destroyed with the panel', async load => {
        const page = await load('/', { throws: true, permission: 'default' });
        await page.locator('#agent-toggle').click();
        await bell(page).click();
        await push(page, run, ask);
        await page.waitForFunction(() => calls.sounds.length === 2);
        assert.equal(await bell(page).getAttribute('title'), '有事时响提示音');
        await page.evaluate(() => panel.destroy());
        assert.equal((await calls(page)).audioClosed, 1);
        assert.equal(await page.title(), desktopTitle);
    });

    await check('questions and automatic pauses remind when unfocused, done only when hidden', async load => {
        const page = await load('/ai', { hidden: false, permission: 'default' });
        await bell(page).click();
        const hostile = '<img src=x onerror=alert(1)> https://example.org/ ' + '日期'.repeat(100);
        await push(page, run, { ...ask, question: hostile });
        const next = n => page.waitForFunction(n => calls.notes.length === n, n);
        await next(1);
        const first = (await calls(page)).notes[0];
        assert.equal(first.title, 'AI 等你回答');
        assert.equal(first.body, hostile.slice(0, 139) + '…');
        assert(first.tag);
        assert.equal(await page.locator('.chat-blocked span').textContent(), '另一个对话在等你回答。');
        await page.evaluate(() => lastNotification.onclick());
        await page.waitForURL('**/ai#7');
        assert.equal((await calls(page)).focus, 1);
        assert((await calls(page)).notes[0].closed);
        assert.equal(await page.locator('.chat-question .chat-text').textContent(), hostile);
        assert.equal(await page.locator('.chat-question img').count(), 0);
        assert.equal(await page.locator('.chat-question .chat-text a').getAttribute('href'), 'https://example.org/');
        assert(!await page.evaluate(() => JSON.stringify({ ...localStorage }).includes('onerror')));
        await push(page, run, { ...help, reason: 'error', detail: '服务超时' });
        await next(2);
        assert.deepEqual((await calls(page)).notes[1], { title: 'AI 已暂停', body: '任务出错：服务超时', tag: first.tag, closed: false });
        await push(page, run);
        assert((await calls(page)).notes[1].closed);
        await push(page, done);
        await title(page, finished + aiTitle);
        await delay(1400);
        assert.equal((await calls(page)).notes.length, 2);
        await watch(page, true, false);
        await push(page, run, { ...done, request: hostile, step_count: 8 });
        await next(3);
        assert.deepEqual((await calls(page)).notes[2], { title: 'AI 已完成', body: first.body, tag: first.tag, closed: false });
        await push(page, { ...run, id: 8 });
        assert((await calls(page)).notes[2].closed);
    });

    await check('storage blocked and drawing unavailable still leave a working title and bell', async load => {
        const page = await load('/ai', { noStorage: true, noCanvas: true });
        const normal = await icon(page);
        await bell(page).click();
        await push(page, run, ask);
        await title(page, waiting + aiTitle);
        await page.waitForFunction(() => calls.notes.length === 1);
        assert.equal(await icon(page), normal);
        await push(page, run);
        assert.equal(await page.title(), aiTitle);
        assert((await calls(page)).notes[0].closed);
    });

    await check('language changes preserve marks and teardown restores both pages', async load => {
        const ai = await load(), panel = await load('/');
        const normal = await icon(ai);
        await bell(ai).click();
        await pressed(panel, true);
        await push(ai, run, ask);
        await push(panel, run, done);
        await markedIcon(ai);
        await markedIcon(panel, true);
        await ai.evaluate(async () => (await import('/lib/i18n.js?v=1')).setLang('en'));
        await title(ai, '● Waiting for you - AI chat · iVnc');
        await title(panel, '✓ Done - ' + desktopTitle);
        assert.equal(await bell(ai).getAttribute('aria-label'), 'Show a notification when the AI needs you or is done');
        assert.equal(await ai.locator('.chat-blocked span').textContent(), 'Another conversation is waiting for your answer.');
        await panel.evaluate(() => panel.destroy());
        assert.equal(await panel.title(), desktopTitle);
        assert.equal(await icon(panel), '/icons/icon.svg');
        await push(ai, run, help);
        await title(ai, '● Paused - AI chat · iVnc');
        await ai.waitForFunction(() => calls.notes.length === 1);
        assert.equal((await calls(ai)).notes[0].title, 'AI Paused');
        await ai.evaluate(() => window.dispatchEvent(new Event('pagehide')));
        assert.equal(await ai.title(), 'AI chat · iVnc');
        assert.equal(await icon(ai), normal);
        assert((await calls(ai)).notes[0].closed);
        assert.deepEqual((await calls(panel)).notes, []);
    });
}

test('AI tab marks and reminders', async t => {
    const cacheDir = mkdtempSync(path.join(tmpdir(), 'ivnc-agent-notice-'));
    mkdirSync(shots, { recursive: true });
    const server = await createServer({
        configFile: false, root, cacheDir, logLevel: 'error', optimizeDeps: { noDiscovery: true, include: [] },
        server: { host: '127.0.0.1', port: 0, hmr: false },
        plugins: [{
            name: 'notice-fixture',
            // Keep the desktop status renderer, omitting the video connection.
            load(id) { if (id.split('?')[0].endsWith('/ivnc-wr-core.js')) return 'export default () => ({ initialize() {} })'; },
            configureServer(server) {
                server.middlewares.use((req, res, next) => {
                    const json = value => {
                        res.setHeader('content-type', 'application/json');
                        res.end(JSON.stringify(value));
                    };
                    if (req.url === '/') {
                        res.setHeader('content-type', 'text/html; charset=utf-8');
                        return res.end(desktop);
                    }
                    if (req.url === '/ai') req.url = '/ai.html';
                    if (req.url === '/auth/session') return json({ enabled: false });
                    if (req.url === '/api/agent/conversations') return json({ conversations: [] });
                    if (req.url === '/api/agent/conversations/7') return json({ tasks: [] });
                    if (req.url.startsWith('/api/render-status')) return json({ render_state: 'active', ivnc_cpu_percent: 37 });
                    next();
                });
            },
        }],
    });
    try {
        await server.listen();
        const base = 'http://127.0.0.1:' + server.httpServer.address().port;
        for (const name of (process.env.BROWSERS || 'chromium,webkit').split(',')) await t.test(name, async t => {
            const executablePath = name === 'chromium' ? process.env.CHROME_BIN : undefined;
            const browser = await engines[name].launch({ executablePath });
            try { await scenarios(t, browser, base); }
            finally { await browser.close(); }
        });
    } finally {
        await server.close();
        rmSync(cacheDir, { recursive: true, force: true });
    }
});
