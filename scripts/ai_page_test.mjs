// Production chat page against an in-memory agent, with a shared history and control socket.
import test from 'node:test';
import assert from 'node:assert/strict';
import { memoryEntries, checkMemoryLines, checkUndo, memoryOffer, checkOffer, saveOffer } from './agent_memory_cases.mjs';
import { errorCases, checkErrorCard } from './agent_error_cases.mjs';
import { createRequire } from 'node:module';
import { mkdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
const root = fileURLToPath(new URL('../web/ivnc/', import.meta.url));
const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { build, createServer } = require('vite'), engines = require('playwright'), { WebSocketServer } = require('ws');
const shots = path.resolve(root, '../../target/ui/ai-page');
const desktop = { width: 1280, height: 800 }, phone = { width: 390, height: 844 };
const first = '查一下明天上海到北京最早的高铁，告诉我车次和价格';
const second = '把刚才那趟填到报销单里';
const question = '报销单要选成本中心，有“市场部”和“产品部”，选哪一个？';
const summary = '已经填好并提交。G102，06:26 出发，¥553，成本中心为产品部。';
const looking = '正在看画面，准备下一步';
const steps = [
    { number: 1, kind: 'switch', text: 'switch "报销单"', result: 'ok' },
    { number: 2, kind: 'click', text: 'click 330 110 "车次"', result: 'ok' },
    { number: 3, kind: 'type', text: 'type 4 characters', result: 'ok' },
    { number: 4, kind: 'click', text: 'click 330 190 "出发时间"', result: 'ok' },
    { number: 5, kind: 'type', text: 'type 5 characters', result: 'ok' },
    { number: 6, kind: 'click', text: 'click 330 270 "金额"', result: 'ok' },
];
const time = id => 1798250400000 + id * 300000;
function task(id, request, extra = {}) {
    return {
        id, conversation: id, request, state: 'done', summary: '完成了。', corrections: [], revision: 1,
        steps, elapsed_running: 38, started_at: time(id), ended_at: time(id) + 38000, target: { app: 'browser', name: '浏览器' },
        usage: { input: 300, cached_input: 8, output: 42 }, last_round: { picture_ready: 1, first_text: 1.4 },
        ...extra,
    };
}
function running(id, request, extra = {}) {
    return task(id, request, { state: 'running', summary: null, ended_at: null, elapsed_running: 21,
        target: { app: 'form', name: '报销单' }, activity: { kind: 'command', label: 'type 3 characters' }, ...extra });
}

const fixture = `<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
<style>#toolbar{position:fixed;inset:auto 0 0;z-index:5;height:38px}</style>
<div id="host"></div><div id="toolbar"></div>
<script type="module">
import { createAgentChat } from '/agent-chat.js';
import { createAgentClient } from '/agent-client.js';
import { createAgentPanel } from '/agent-panel.js';
import { createAppStreams } from '/app-streams.js';
const host=document.querySelector('#host'), toolbar=document.querySelector('#toolbar');
const streams=window.streams=createAppStreams({viewport:host,onChange:()=>{},onEdgeHover:()=>{}});
streams.update([{id:'form',name:'Form',kind:'shared',status:'running'},{id:'old',name:'Old',kind:'shared',status:'stopped'}]);
const client=window.client=createAgentClient();
const panel=createAgentPanel({host:toolbar,client,getTarget:()=>({key:'desktop',name:'Desktop',target:{desktop:true}})});
toolbar.append(panel.button);
window.mount=()=>createAgentChat(host,{client,onSelect:()=>{},onMissing:()=>{}});
window.chat=window.mount();
chat.select(null);
</script>`;

function agent(jpeg) {
    const sockets = new Set(), messages = [], deleted = [], uploads = [];
    let tasks = [
        task(1, '标出所有逾期的账单'), task(2, '整理下载文件夹里的发票'),
        task(3, first, { summary: '最早的是 G102，06:26 从上海虹桥出发，二等座 ¥553，目前有票。' }),
    ];
    let current = null, configured = true, fail = false, blocked = false, pictures = 0, lists = 0, held = null, failUpload = false;
    function send(socket, message) { socket.send(JSON.stringify(message)); }
    function broadcast(message) { for (const socket of sockets) send(socket, message); }
    function state(type = 'task') {
        if (!current) return { type, configured, task: null, target: null };
        const { target, ...view } = current;
        return { type, configured, task: view, target };
    }
    function update(changes) {
        Object.assign(current, changes);
        current.revision++;
        broadcast(state());
    }
    function connect(socket) {
        if (blocked) return socket.close();
        sockets.add(socket);
        socket.on('close', () => sockets.delete(socket));
        socket.on('error', () => {});
        socket.on('message', raw => {
            const msg = JSON.parse(raw);
            messages.push(msg);
            const reply = extra => send(socket, { type: 'reply', id: msg.id, ok: true, ...extra });
            if (fail) {
                const code = fail;
                fail = false;
                return reply({ ok: false, code });
            }
            if (msg.type === 'start') {
                const id = tasks.at(-1).id + 1;
                current = running(id, msg.text, { conversation: msg.conversation ?? id });
                if (msg.images) current.images = msg.images.map((_, i) => ({ number: 101 + i, at: 0, width: 800, height: 450 }));
                tasks.push(current);
                if (!msg.conversation) broadcast(state());
                reply({ conversation: current.conversation });
                if (msg.conversation) broadcast(state());
            } else {
                reply();
                if (msg.type === 'say') {
                    const answered = current.question ? [...current.answered || [], [current.question, current.corrections.length]] : current.answered;
                    update({ state: 'running', reason: null, question: null, choices: undefined, answered,
                        images: [...current.images || [], ...(msg.images || []).map((_, i) => ({ number: 111 + i, at: current.corrections.length + 1, width: 800, height: 450 }))],
                        corrections: [...current.corrections, msg.text] });
                }
                if (msg.type === 'pause') update({ state: 'paused', reason: 'user' });
                if (msg.type === 'resume') update({ state: 'running', reason: null });
                // Tidying tests deliver the terminal update separately from the acknowledgement.
                if (msg.type === 'stop' && !current.tidying) update({ state: 'stopped', reason: null, question: null, ended_at: time(current.id) + 1000 });
            }
        });
        if (held) held.push(socket);
        else send(socket, state('snapshot'));
    }
    function api(req, res) {
        const json = data => { res.setHeader('content-type', 'application/json'); res.end(JSON.stringify(data)); };
        if (req.url === '/auth/session') return json({ enabled: true, authenticated: true, kind: 'session', csrf: 'test-token' });
        if (req.url === '/api/agent/config') return json({ base_url: '', configured, key_set: false });
        if (req.url === '/api/agent/images') {
            assert.equal(req.method, 'POST');
            assert.equal(req.headers['x-ivnc-csrf'], 'test-token');
            const parts = [];
            req.on('data', part => parts.push(part));
            req.on('end', () => {
                if (failUpload) { failUpload = false; res.statusCode = 400; return json({ code: 'image_invalid' }); }
                uploads.push(Buffer.concat(parts));
                json({ id: 'up-' + uploads.length });
            });
            return;
        }
        if (/^\/api\/agent\/picture\/4\/1[01]\d$/.test(req.url)) {
            res.setHeader('content-type', 'image/jpeg');
            return res.end(jpeg);
        }
        if (req.url === '/api/agent/picture/4/4') { res.statusCode = 404; return res.end(); }
        if (req.url === '/api/agent/picture' || /^\/api\/agent\/picture\/4\/[1-3]$/.test(req.url)) {
            pictures++;
            res.setHeader('content-type', 'image/jpeg');
            res.setHeader('cache-control', 'no-store');
            return res.end(jpeg);
        }
        if (req.url === '/api/agent/conversations') {
            lists++;
            const rows = new Map();
            for (const task of tasks) {
                const row = rows.get(task.conversation);
                rows.set(task.conversation, { id: task.conversation, title: row?.title ?? task.request,
                    time: task.ended_at || task.started_at, state: task.state, task_count: (row?.task_count ?? 0) + 1 });
            }
            return json({ conversations: [...rows.values()].sort((a, b) => b.time - a.time) });
        }
        const match = /^\/api\/agent\/conversations\/(\d+)$/.exec(req.url);
        if (match) {
            const id = Number(match[1]), found = tasks.filter(task => task.conversation === id);
            if (!found.length) { res.statusCode = 404; return json({ code: 'conversation_unknown' }); }
            if (req.method === 'DELETE') {
                assert.equal(req.headers['x-ivnc-csrf'], 'test-token');
                if (found.some(task => !task.ended_at)) { res.statusCode = 409; return json({ code: 'conversation_running' }); }
                deleted.push(id);
                tasks = tasks.filter(task => task.conversation !== id);
                if (current?.conversation === id) { current = null; broadcast(state()); }
                broadcast({ type: 'history' });
                return json({ ok: true });
            }
            return json({ id, tasks: found });
        }
        if (req.url === '/api/apps/form/view') return json({ url: '/app-view/form/' });
        if (req.url.startsWith('/api/agent/')) throw Error(req.url);
        return json({});
    }
    return {
        api, connect, messages, deleted, uploads, update,
        failUpload() { failUpload = true; },
        count: () => pictures,
        lists: () => lists,
        config(value) { configured = value; broadcast({ type: 'config', configured }); },
        hold() { held = []; },
        release() {
            const waiting = held || [];
            held = null;
            for (const socket of waiting) if (socket.readyState === 1) send(socket, state('snapshot'));
        },
        fail(code = 'task_ended') { fail = code; },
        disconnect() { blocked = true; for (const socket of sockets) socket.close(); },
        reconnect() { blocked = false; },
        history(records) { tasks = records; },
        many() { tasks = Array.from({ length: 200 }, (_, i) => task(i + 1, '对话 ' + (i + 1))); },
    };
}

async function samplePicture(browser) {
    const page = await browser.newPage();
    const data = await page.evaluate(() => {
        const canvas = document.createElement('canvas');
        canvas.width = 800;
        canvas.height = 450;
        const c = canvas.getContext('2d');
        c.fillStyle = '#f4f7f9'; c.fillRect(0, 0, 800, 450);
        c.fillStyle = '#36566d'; c.fillRect(0, 0, 800, 50);
        c.fillStyle = '#fff'; c.font = '24px sans-serif'; c.fillText('差旅报销单', 25, 34);
        for (const [i, [name, value]] of [['车次', 'G102'], ['出发时间', '06:26'], ['金额', '']].entries()) {
            const y = 85 + i * 80;
            c.fillStyle = '#fff'; c.fillRect(230, y, 400, 50);
            c.strokeStyle = i === 2 ? '#0984e3' : '#a9bbc7'; c.lineWidth = 3; c.strokeRect(230, y, 400, 50);
            c.fillStyle = '#2d3436'; c.fillText(name, 80, y + 34); c.fillText(value, 245, y + 34);
        }
        c.fillStyle = '#0984e3'; c.fillRect(230, 340, 130, 50);
        c.fillStyle = '#fff'; c.fillText('提交', 268, 374);
        return canvas.toDataURL('image/jpeg');
    });
    await page.close();
    return Buffer.from(data.split(',')[1], 'base64');
}

const visible = (page, selector) => page.locator(selector).waitFor();
const hasText = (page, selector, text) => page.waitForFunction(([selector, text]) =>
    [...document.querySelectorAll(selector)].some(node => node.textContent.includes(text)), [selector, text]);
const picture = page => page.waitForFunction(() => document.querySelector('.chat-shot img')?.naturalWidth > 0);
const ready = page => visible(page, '.chat-input');
async function menu(page) {
    if (await page.locator('#open-list').isVisible()) await page.locator('#open-list').click();
    await visible(page, '#conversations');
}
async function choose(page, index) {
    await menu(page);
    await page.locator('#talks li button:first-child').nth(index).click();
}
async function fit(page) {
    const errors = await page.evaluate(() => {
        const problems = [];
        for (const element of document.querySelectorAll('html, body, main, .chat-scroll, .chat-flow, .chat-task, .chat-card, .chat-info, .chat-recent, .chat-shot, .chat-caption, #talks')) {
            if (element.scrollWidth > element.clientWidth + 1) problems.push(element.className || element.tagName);
        }
        for (const element of document.querySelectorAll('button, summary, #desktop, .chat-settings')) {
            const r = element.getBoundingClientRect();
            if (r.width && r.height && (r.height < 44 || r.width < 44)) problems.push(element.outerHTML.slice(0, 70));
        }
        return problems;
    });
    assert.deepEqual(errors, []);
}

async function lightAppearance(page, api, base) {
    const colors = selector => page.locator(selector).evaluate(root => {
        const read = element => {
            const { backgroundColor, color, borderColor } = getComputedStyle(element);
            return { backgroundColor, color, borderColor };
        };
        return {
            surface: read(root), header: read(root.querySelector('header')),
            chat: read(root.querySelector('.agent-chat')), composer: read(root.querySelector('.chat-box')),
        };
    });
    async function appearance(colorScheme) {
        await page.emulateMedia({ colorScheme });
        await page.goto(base + '/ai');
        await ready(page);
        const chat = await colors('.ai-page');
        await page.goto(base + '/');
        await page.locator('#agent-toggle').click();
        await visible(page, '.agent-sidebar .chat-input');
        return { page: chat, sidebar: await colors('.agent-sidebar') };
    }
    const light = await appearance('light');
    assert.deepEqual(await appearance('dark'), light);
    for (const surface of Object.values(light)) assert.equal(surface.chat.backgroundColor, 'rgb(255, 255, 255)');
}

async function conversation(page, api, base, label) {
    const input = page.locator('.chat-input');
    const shot = async name => {
        await fit(page);
        if (page.context().browser().browserType().name() === 'chromium') {
            await page.screenshot({ path: path.join(shots, label + '-' + name + '.png'), animations: 'disabled', scale: 'css' });
        }
    };
    await page.goto(base + '/ai');
    await visible(page, '.chat-examples');
    await hasText(page, '#talks', first);
    assert.equal(await page.locator('.chat-examples button').count(), 3);
    assert.equal(await page.locator('video, iframe').count(), 0);
    assert.equal(await page.getByRole('heading', { level: 1 }).count(), 1);
    await shot('empty');
    await choose(page, 0);
    await hasText(page, '.chat-answer', 'G102');
    await input.fill(second);
    await input.press('Enter');
    await visible(page, '[data-state=running]');
    assert.deepEqual(api.messages[0], { id: 'agent-1', type: 'start', conversation: 3, text: second, utc_offset: 480, zone: 'Asia/Shanghai' });
    api.update({ picture: 1 });
    await picture(page);
    assert.equal(await page.locator('#desktop').getAttribute('href'), '/?app=form');
    assert.equal(await page.locator('details[open]').count(), 0);
    await shot('running');
    const live = await page.locator('[aria-live=polite]').textContent();
    api.update({ activity: { kind: 'model' }, steps: [...steps, { number: 7, kind: 'type', text: 'type 3 characters', result: 'stale' }] });
    await hasText(page, '.chat-recent li', '输入 3 个字符 · 没有执行，画面刚变了');
    await hasText(page, '.chat-activity', looking);
    assert.equal(await page.locator('[aria-live=polite]').textContent(), live);
    assert.equal(api.count(), 1);
    await page.locator('.chat-shot').click();
    await visible(page, 'dialog[open]');
    await page.keyboard.press('Escape');
    await page.locator('dialog').waitFor({ state: 'hidden' });
    assert.equal(api.count(), 1);
    await page.locator('.chat-pause:visible').click();
    await hasText(page, '.chat-activity', '已手动暂停');
    await page.locator('.chat-pause:visible').click();
    await hasText(page, '.chat-activity', looking);
    api.update({ state: 'paused', reason: 'stuck', activity: null });
    await hasText(page, '.chat-activity', '操作连续没有进展');
    await shot('stuck');
    api.update({ reason: 'question', state: 'paused', question });
    await hasText(page, '.chat-question', question);
    assert.equal(await page.locator('.chat-recent, .chat-activity:visible').count(), 0);
    assert.match(await input.getAttribute('placeholder'), /回答/);
    await shot('question');
    await input.fill('产品部');
    await input.press('Enter');
    await hasText(page, '.chat-additions', '产品部');
    assert.equal(api.messages.at(-1).type, 'say');
    api.update({ state: 'done', summary, ended_at: time(4) + 31000, elapsed_running: 31 });
    await hasText(page, '.chat-answer', summary);
    assert.equal(await page.locator('.chat-recent, .chat-activity:visible').count(), 0);
    await visible(page, '.chat-caption');
    assert.equal(await page.locator('.chat-caption').textContent(), '给出答案时的画面');
    await shot('ended');
    assert.equal(api.count(), 1);
    await page.locator('.chat-details summary').last().click();
    await hasText(page, '.chat-details[open]', 'Token');
    await hasText(page, '.chat-details[open]', '计时');
    await page.locator('.chat-steps summary').last().click();
    await hasText(page, '.chat-steps[open]', '切换到 报销单');
    await page.locator('.chat-again').last().click();
    assert.equal(await input.inputValue(), second);
    assert.equal(api.messages.length, 4);
    await page.reload();
    await hasText(page, '.chat-answer', summary);
    await picture(page);
    assert.equal(await input.inputValue(), '');
    assert.equal(await page.locator('.chat-task').count(), 2);
    assert.equal(await page.locator('.chat-shot').count(), 1);
    await fit(page);
}

test('AI conversation page', async t => {
    process.chdir(root);
    mkdirSync(shots, { recursive: true });
    const { output } = await build({ logLevel: 'error' });
    const assets = new Set(output.map(asset => '/' + asset.fileName));
    const work = mkdtempSync(path.join(tmpdir(), 'ivnc-ai-'));
    let api;
    const sockets = new WebSocketServer({ noServer: true });
    const server = await createServer({
        configFile: false, root, cacheDir: work, logLevel: 'error', optimizeDeps: { noDiscovery: true, include: [] },
        server: { host: '127.0.0.1', port: 0, hmr: false },
        plugins: [{ name: 'ai-page-fixture', configureServer(server) {
            server.middlewares.use((req, res, next) => {
                const pathname = new URL(req.url, 'http://localhost').pathname;
                if (pathname.startsWith('/api/') || pathname === '/auth/session') return api.api(req, res);
                if (pathname === '/' || pathname.startsWith('/app-view/')) {
                    res.setHeader('content-type', 'text/html; charset=utf-8');
                    return res.end(pathname === '/' ? fixture : '<!doctype html>');
                }
                const file = ({ '/ai': '/ai.html', '/console': '/console.html', '/auth/login': '/login.html' })[pathname] || pathname;
                if (!assets.has(file)) return next();
                const mime = { '.html': 'text/html', '.css': 'text/css', '.js': 'text/javascript' }[path.extname(file)];
                res.setHeader('content-type', (mime || 'application/octet-stream') + '; charset=utf-8');
                res.end(readFileSync(path.join(root, 'dist', file)));
            });
        } }],
    });
    try {
        await server.listen();
        const base = 'http://127.0.0.1:' + server.httpServer.address().port;
        server.httpServer.on('upgrade', (request, socket, head) => {
            if (request.url === '/api/agent/ws') sockets.handleUpgrade(request, socket, head, ws => api.connect(ws));
        });
        for (const name of (process.env.BROWSERS || 'chromium,webkit').split(',')) await t.test(name, async t => {
            const browser = await engines[name].launch({ headless: true, ...(name === 'chromium' && process.env.CHROME_BIN ? { executablePath: process.env.CHROME_BIN } : {}) });
            try {
                const jpeg = await samplePicture(browser);
                async function run(label, viewport, scenario, locale = 'zh-CN', timezoneId = 'Asia/Shanghai') {
                    await t.test(label, async () => {
                        api = agent(jpeg);
                        const context = await browser.newContext({ viewport, hasTouch: viewport.width <= 390, isMobile: viewport.width <= 390,
                            locale, reducedMotion: 'reduce', timezoneId });
                        const errors = [], requests = new Set();
                        context.on('page', page => {
                            page.setDefaultTimeout(5000);
                            page.on('pageerror', error => errors.push(error.message));
                            page.on('websocket', socket => { if (new URL(page.url()).pathname === '/ai' && !socket.url().endsWith('/api/agent/ws')) errors.push(socket.url()); });
                        });
                        context.on('request', request => requests.add(new URL(request.url()).pathname));
                        await context.addInitScript(() => {
                            window.RTCPeerConnection = class { constructor() { throw Error('Unexpected video connection'); } };
                        });
                        const page = await context.newPage();
                        try {
                            await scenario(page, api, base, label);
                            if (scenario === conversation) {
                                const files = [...requests].filter(url => /\.(js|css)$/.test(url)).sort();
                                const sizes = { 'ai.html': readFileSync('dist/ai.html').length };
                                for (const file of files) {
                                    assert(assets.has(file));
                                    const bytes = readFileSync(path.join(root, 'dist', file));
                                    assert.doesNotMatch(bytes.toString(), /RTCPeerConnection|RTCSessionDescription|\/webrtc|ivnc-core/);
                                    sizes[file] = bytes.length;
                                }
                                if (label === 'desktop') t.diagnostic(JSON.stringify(sizes));
                                assert(![...requests].some(url => /video|webrtc|signaling|ws-config/.test(url)));
                            }
                            assert.deepEqual(errors, []);
                        } catch (error) {
                            if (errors.length) t.diagnostic(errors.join('\n'));
                            throw error;
                        } finally { await context.close(); }
                    });
                }
                await run('chat page and sidebar stay light under either color preference', desktop, lightAppearance);
                await run('answer parser, literal text and size limits', desktop, answerParser);
                await run('illustrated list at 390 px', phone, illustratedAnswer);
                await run('illustrated list on desktop', desktop, illustratedAnswer);
                await run('answer times across calendar and daylight saving boundaries', desktop, answerCalendar, 'en-US', 'America/New_York');
                await run('answer times at midnight and on wake', phone, answerMidnight);
                for (const locale of ['zh-CN', 'en-US']) {
                    await run(`assistant click permission at 320 px ${locale}`, { width: 320, height: 640 }, clickPermission, locale);
                    await run(`application memories at 320 px ${locale}`, { width: 320, height: 640 }, memories, locale);
                    await run(`application list examples and one-tap starts ${locale}`, { width: 320, height: 568 }, pageExamples, locale);
                    await run(`answer times only for finished tasks with valid timestamps ${locale}`, phone, answerStates, locale);
                }
                for (const [device, viewport] of Object.entries({ desktop, phone })) {
                    await run(device, viewport, conversation);
                    await run(device + ' pictures in a message', viewport, sendPictures);
                    await run(device + ' recent actions and fixed controls', viewport, recentActions);
                    await run(device + ' activity and model wait time', viewport, activity);
                    await run(device + ' messages, unsafe text, long answer and IME', viewport, textAndInput);
                    await run(device + ' 200 conversations, two pages, drafts and recovery', viewport, historyAndConnections);
                    await run(device + ' picture rate and keyboard', viewport, pictureAndViewport);
                    await run(device + ' login, settings, panel, reuse and desktop links', viewport, entryPoints, 'en-US');
                }
                for (const width of [320, 390, 1280]) {
                    const viewport = { width, height: width === 1280 ? 800 : 568 };
                    for (const locale of ['zh-CN', 'en-US']) {
                        await run(`first-${width}-${locale}`, viewport, firstScreen, locale);
                    }
                }
                await run('answer or confirm an action in Chinese', phone, questionReplies);
                await run('answer or confirm an action in English', desktop, questionReplies, 'en-US');
                await run('a question with choices in Chinese', phone, questionChoices);
                await run('a question with choices in English', desktop, questionChoices, 'en-US');
                for (const width of [320, 390]) for (const locale of ['zh-CN', 'en-US']) {
                    await run(`question link ${width} ${locale}`, { width, height: 844 }, questionLink, locale);
                }
                await run('model errors in Chinese', phone, modelErrors);
                await run('model errors in English', desktop, modelErrors, 'en-US');
                await run('follow-ups while tidying, stop races and drafts', phone, tidyingFollowUp);
                for (const viewport of [desktop, phone, { width: 320, height: 640 }]) {
                    await run(`answer times ${viewport.width}`, viewport, answerTimes);
                    for (const locale of ['zh-CN', 'en-US']) {
                        await run(['table', viewport.width, locale].join('-'), viewport, answerTable, locale);
                        await run(`tidying ${viewport.width} ${locale}`, viewport, tidying, locale);
                        await run(`answer picture ${viewport.width} ${locale}`, viewport, answerPicture, locale);
                        await run(`pages viewed ${viewport.width} ${locale}`, viewport, webPages, locale);
                    }
                }
            } finally { await browser.close(); }
        });
    } finally {
        await server.close();
        sockets.close();
        rmSync(work, { recursive: true, force: true });
    }
});

async function answerCalendar(page, api, base) {
    await page.goto(base + '/app-view/test');
    // In New York the spring Sunday lasts 23 hours and the autumn Sunday lasts 25.
    const cases = [
        ['2026-12-28T00:01-05:00', '2026-12-28T00:00-05:00', '00:00', '00:00'],
        ['2026-12-28T00:01-05:00', '2026-12-27T23:59-05:00', '昨天 23:59', 'Yesterday 23:59'],
        ['2026-12-28T00:01-05:00', '2026-12-26T14:32-05:00', '12月26日 14:32', 'Dec 26, 14:32'],
        ['2026-12-28T00:01-05:00', '2025-12-26T14:32-05:00', '2025年12月26日 14:32', 'Dec 26, 2025, 14:32'],
        ['2027-01-01T00:01-05:00', '2026-12-31T23:59-05:00', '昨天 23:59', 'Yesterday 23:59'],
        ['2026-03-09T00:01-04:00', '2026-03-07T23:59-05:00', '3月7日 23:59', 'Mar 7, 23:59'],
        ['2026-11-01T23:59-05:00', '2026-11-01T00:01-04:00', '00:01', '00:01'],
        ['2026-11-02T00:01-05:00', '2026-11-01T00:01-04:00', '昨天 00:01', 'Yesterday 00:01'],
    ];
    for (const [index, lang] of ['zh', 'en'].entries()) {
        const results = await page.evaluate(async ({ cases, lang }) => {
            const { createEndTimeFormatter } = await import('/agent-text.js');
            const { setLang } = await import('/lib/i18n.js?v=1');
            setLang(lang);
            return cases.map(([now, end]) => createEndTimeFormatter(new Date(now)).format(Date.parse(end)).text);
        }, { cases, lang });
        assert.deepEqual(results, cases.map(row => row[index + 2]));
    }
}

async function answerTimes(page, api, base) {
    await page.clock.setFixedTime(new Date('2026-12-28T16:00:00+08:00'));
    await page.addInitScript(() => {
        Object.defineProperty(navigator, 'clipboard', { value: { writeText: text => { window.copied = text; } } });
    });
    const dates = ['2025-12-26T09:05:00+08:00', '2026-12-27T23:59:00+08:00', '2026-12-28T14:32:17+08:00'];
    const name = 'Chrome'.repeat(40);
    api.history(dates.map((date, i) => task(i + 1, first, {
        conversation: 1, started_at: Date.parse(date) - 97000, ended_at: Date.parse(date),
        state: i === 1 ? 'stopped' : 'done', summary, step_count: 36, elapsed_running: 97, target: { app: 'browser', name },
    })));
    const stamps = page.locator('.chat-time time');
    async function check(en) {
        await stamps.nth(2).waitFor();
        const labels = en ? ['Dec 26, 2025, 09:05', 'Yesterday 23:59', '14:32'] : ['2025年12月26日 09:05', '昨天 23:59', '14:32'];
        assert.deepEqual(await stamps.allTextContents(), labels);
        assert.deepEqual(await stamps.evaluateAll(nodes => nodes.map(el => el.dateTime)), dates.map(d => new Date(d).toISOString()));
        assert.match(await stamps.last().getAttribute('title'), en ? /Monday, December 28, 2026.*14:32:17/ : /2026年12月28日星期一.*14:32:17/);
        const suffix = (en ? ' · 36 steps · 1 min 37 s · ' : ' · 36 步 · 1 分 37 秒 · ') + name;
        assert.deepEqual(await page.locator('.chat-time').allTextContents(), labels.map(label => label + suffix));
        assert(await stamps.evaluateAll(nodes => nodes.every(el => {
            const line = el.parentElement.getBoundingClientRect(), range = document.createRange();
            range.selectNodeContents(el);
            const text = range.getBoundingClientRect();
            return text.width > 0 && text.left >= line.left - 1 && text.right <= line.right + 1 && range.getClientRects().length === 1;
        })));
        await fit(page);
        assert.equal(await page.locator('#talks small').textContent(), en ? 'Done · Dec 28, 14:32' : '已完成 · 12月28日 14:32');
        assert.equal(await page.locator('.chat-live').textContent(), (en ? 'Done · ' : '已完成 · ') + summary);
        await page.locator('.chat-copy').last().click();
        assert.equal(await page.evaluate(() => window.copied), summary);
    }
    await page.goto(base + '/ai#1');
    await check(false);
    await page.reload();
    await check(false);
    await page.evaluate(() => window.dispatchEvent(new StorageEvent('storage', { key: 'ivnc.lang', newValue: 'en' })));
    await check(true);
}

async function answerMidnight(page, api, base) {
    await page.clock.install({ time: new Date('2026-12-28T23:58:00+08:00') });
    await page.clock.pauseAt(new Date('2026-12-28T23:59:58+08:00'));
    api.history([
        task(1, first, { ended_at: Date.parse('2026-12-26T10:00:00+08:00') }),
        task(2, second, { conversation: 1, ended_at: Date.parse('2026-12-28T14:32:00+08:00'), summary }),
    ]);
    await page.goto(base + '/ai#1');
    const stamps = page.locator('.chat-time time');
    await stamps.nth(1).waitFor();
    assert.deepEqual(await stamps.allTextContents(), ['12月26日 10:00', '14:32']);
    await page.evaluate(() => {
        window.changed = [];
        new MutationObserver(records => changed.push(...records.map(r => r.target.nodeName)))
            .observe(document.querySelector('.chat-flow'), { subtree: true, attributes: true, childList: true, characterData: true });
    });
    await page.clock.fastForward(3000);
    assert.deepEqual(await stamps.allTextContents(), ['12月26日 10:00', '昨天 14:32']);
    assert.deepEqual(await page.evaluate(() => changed.splice(0)), ['TIME']);
    const wake = () => page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await wake();
    await page.clock.fastForward(5000);
    assert.deepEqual(await page.evaluate(() => changed.splice(0)), []);
    await page.clock.setSystemTime(new Date('2027-01-01T08:00:00+08:00'));
    await wake();
    assert.deepEqual(await stamps.allTextContents(), ['2026年12月26日 10:00', '2026年12月28日 14:32']);
    assert.equal(await page.locator('.chat-live').textContent(), '已完成 · ' + summary);
}

async function answerStates(page, api, base) {
    await page.clock.setFixedTime(new Date('2026-12-28T16:00:00+08:00'));
    const invalid = [Number.MAX_SAFE_INTEGER, 'bad', 1798250400, -1, 0, null, undefined];
    api.history(invalid.map((ended_at, i) => task(i + 1, first, { conversation: 1, ended_at })));
    await page.goto(base + '/ai#1');
    await page.locator('.chat-time').nth(invalid.length - 1).waitFor();
    const en = await page.evaluate(() => document.documentElement.lang === 'en');
    const plain = en ? '6 steps · 38 s · 浏览器' : '6 步 · 38 秒 · 浏览器';
    assert.deepEqual(await page.locator('.chat-time').allTextContents(), invalid.map(() => plain));
    assert.equal(await page.locator('time').count(), 0);
    const input = page.locator('.chat-input');
    await input.fill(second);
    await input.press('Enter');
    await visible(page, '[data-state=running]');
    const ended_at = Date.parse('2026-12-28T14:32:00+08:00');
    api.update({ elapsed_running: 35, ended_at });
    await hasText(page, '.chat-task:last-child .chat-time', en ? '35 s elapsed' : '已用 35 秒');
    assert.equal(await page.locator('time').count(), 0);
    for (const [update, selector] of [
        [{ state: 'paused', reason: 'user' }, '[data-state=paused]'],
        [{ reason: 'question', question }, '.chat-question'],
        [{ state: 'running', reason: null, question: null, tidying: true, summary }, '.chat-task.chat-tidying'],
    ]) {
        api.update(update);
        await visible(page, selector);
        assert.equal(await page.locator('time').count(), 0);
    }
    api.update({ ...finish, ended_at });
    await visible(page, '.chat-task:last-child time');
    assert.equal(await page.locator('time').textContent(), '14:32');
}

async function answerParser(page, api, base) {
    await page.goto(base + '/app-view/test');
    await page.evaluate(async () => {
        const { parseAnswer, renderAnswer, answerCopy, answerLine } = await import('/agent-answer.js');
        window.format = text => {
            const blocks = parseAnswer(text), body = document.createElement('div');
            renderAnswer(body, blocks);
            document.body.replaceChildren(body);
            return { copy: answerCopy(blocks), spoken: answerLine(blocks), capsule: answerLine(blocks, '  ') };
        };
    });
    const format = text => page.evaluate(text => format(text), text);
    assert.deepEqual(await page.evaluate(async () => {
        const { parseAnswer, answerCopy, answerLine } = await import('/agent-answer.js');
        const blocks = parseAnswer('🚆AB', [[2, 1], [2, 2], [3, 1]]);
        return [answerLine(blocks), answerCopy(blocks, n => '图' + n)];
    }), ['🚆AB', '🚆\n图1\n图2\nA\n图1\nB']);
    assert.deepEqual(await page.evaluate(async () => {
        const { parseAnswer, renderAnswer, answerCopy, answerLine } = await import('/agent-answer.js');
        const links = { 1: 'https://rail.example/path?x=2', 2: 'javascript:alert(1)', 3: 'https://name:secret@example.org' };
        const blocks = parseAnswer('**[详情](link 1)** (link 1) [测试](link 2) [隐私](link 3) [未知](link 4)');
        const body = document.createElement('div');
        renderAnswer(body, blocks, undefined, links);
        return [body.textContent, [...body.querySelectorAll('a')].map(a => [a.href, a.target, a.rel]),
            answerCopy(blocks, undefined, links), answerLine(blocks)];
    }), ['详情 (rail.example) (rail.example) 测试 隐私 未知',
        Array(2).fill(['https://rail.example/path?x=2', '_blank', 'noopener noreferrer']),
        '详情 https://rail.example/path?x=2 https://rail.example/path?x=2 测试 隐私 未知', '详情  测试 隐私 未知']);
    const intro = '豆瓣电影 Top250 前 10 名：', last = '数据来自豆瓣电影 Top250 页面。';
    const table = '| 排名 | 片名 | 上映年份 | 评分 |\n| --- | --- | --- | --- |\n| 1 | 肖申克的救赎 | 1994 | 9.7 |';
    const values = ['排名', '片名', '上映年份', '评分', '1', '肖申克的救赎', '1994', '9.7'];
    const tsv = '排名\t片名\t上映年份\t评分\n1\t肖申克的救赎\t1994\t9.7';
    assert.deepEqual(await format(intro + '\n\n' + table + '\n\n' + last), {
        copy: intro + '\n\n' + tsv + '\n\n' + last,
        spoken: intro + ' ' + values.join(', ') + ' ' + last,
        capsule: intro + ' ' + values.join('  ') + ' ' + last,
    });
    assert.deepEqual(await page.locator('th,td').allTextContents(), values);
    const uneven = 'A|B|**C**\n:--|---|--:\n1|a\\|b\n2|a\tb|c|d|**e**';
    const expected = 'A\tB\tC\n1\ta|b\t\n2\ta b\tc d e';
    assert.equal((await format(intro + '\n' + uneven + '\n' + last)).copy, intro + '\n' + expected + '\n' + last);
    assert.deepEqual(await page.locator('td').allTextContents(), ['1', 'a|b', '', '2', 'a\tb', 'c d e']);
    assert.deepEqual(await page.locator('table strong').allTextContents(), ['C', 'e']);
    assert.equal((await format(table + '\n' + uneven)).copy, tsv + '\n' + expected);
    assert.equal(await page.locator('table').count(), 2);

    const lists = '# One\n## Two\n### 三\n- **first**\n  * next\n• third\n\n07. A\n  - child\n3) B\n9、末尾\n**open\nunclosed**';
    assert.equal((await format(lists)).copy, 'One\nTwo\n三\n- first\n  - next\n- third\n\n07. A\n  - child\n3) B\n9、末尾\n**open\nunclosed**');
    assert.deepEqual(await page.locator('strong').allTextContents(), ['One', 'Two', '三', 'first']);
    assert.deepEqual(await page.locator('ol > li').allTextContents(), ['07. Achild', '3) B', '9、末尾']);
    assert.deepEqual(await page.locator('li > ul > li').allTextContents(), ['next', 'child']);

    const requests = [];
    page.on('request', request => requests.push(request.url()));
    const unsafe = '<img src=x onerror=window.injected=1> <script>window.injected=2</script> javascript:alert(3) [x](javascript:alert(4))';
    const columns = n => 'A|'.repeat(n) + '\n' + '---|'.repeat(n);
    const rows = n => 'A|B\n---|---' + '\na|b'.repeat(n);
    for (const literal of [unsafe, '  A | B\n\n2027. One\r\n#### Four\r*literal* _a_ \x60code\x60 ![alt](picture) **',
        'A | B\n--- | --- | ---', '1. only\ntext\n2) only', columns(21), rows(501)]) {
        assert.equal((await format(literal)).copy, literal);
        assert.equal(await page.locator('body > div').textContent(), literal);
        assert.equal(await page.locator('body > div *').count(), 0);
    }
    await format('A|B\n---|---\n' + unsafe + '|**https://example.org/a**\n- [text](http://example.org/b) ' + unsafe);
    assert.equal(await page.locator('td').first().textContent(), unsafe);
    assert.equal(await page.locator('li').textContent(), '[text](http://example.org/b) ' + unsafe);
    assert.deepEqual(await page.locator('td a, li a').evaluateAll(links => links.map(a => [a.textContent, a.href, a.target, a.rel])),
        ['https://example.org/a', 'http://example.org/b'].map(url => [url, url, '_blank', 'noopener noreferrer']));
    assert.equal(await page.locator('img,script,[onerror]').count(), 0);
    assert(!await page.evaluate(() => window.injected));
    assert.deepEqual(requests, []);
    await format(columns(20) + '\n\n' + rows(499));
    assert.equal(await page.locator('table').first().locator('th').count(), 20);
    assert.equal(await page.locator('table').last().locator('tr').count(), 500);
    const times = await page.evaluate(() => ['|', '**', '- '].map(unit => {
        const text = unit.repeat(16384 / unit.length);
        const start = performance.now();
        format(text);
        return performance.now() - start;
    }));
    assert(times.every(ms => ms < 50), JSON.stringify(times));
}

async function answerTable(page, api, base, label) {
    async function checkCopy(button, expected) {
        for (const useClipboard of [true, false]) {
            await page.evaluate(useClipboard => {
                window.copied = null;
                const writeText = text => { window.copied = text; };
                Object.defineProperty(navigator, 'clipboard', { configurable: true, value: useClipboard ? { writeText } : undefined });
                document.execCommand = command => {
                    const el = document.activeElement;
                    if (useClipboard || command !== 'copy' || el.tagName !== 'TEXTAREA') return false;
                    writeText(el.value.slice(el.selectionStart, el.selectionEnd));
                    return true;
                };
            }, useClipboard);
            await button.click();
            assert.equal(await page.evaluate(() => window.copied), expected);
        }
    }
    await page.goto(base + '/ai');
    const en = label.includes('en-US'), input = page.locator('.chat-input');
    const title = en ? 'Douban Top 250 movies · Top 10' : '豆瓣电影 Top250 前 10 名：';
    const source = en ? 'Source: Douban Top 250.' : '数据来自豆瓣电影 Top250 页面。';
    const header = en ? ['Rank', 'Title', 'Year', 'Rating'] : ['排名', '片名', '上映年份', '评分'];
    const films = [
        ['肖申克的救赎', 'The Shawshank Redemption', 1994, 9.7], ['霸王别姬', 'Farewell My Concubine', 1993, 9.6],
        ['泰坦尼克号', 'Titanic', 1997, 9.5], ['阿甘正传', 'Forrest Gump', 1994, 9.5],
        ['千与千寻', 'Spirited Away', 2001, 9.4], ['美丽人生', 'Life Is Beautiful', 1997, 9.5],
        ['这个杀手不太冷', 'Léon: The Professional', 1994, 9.4], ['星际穿越', 'Interstellar', 2014, 9.4],
        ['盗梦空间', 'Inception', 2010, 9.4], ['楚门的世界', 'The Truman Show', 1998, 9.4],
    ];
    const data = films.map(([zh, english, year, score], i) => [i + 1, en ? english : zh, year, score]);
    const row = cells => '| ' + cells.join(' | ') + ' |';
    const summary = ['## ' + title, '', row(header), row(header.map(() => '---')), ...data.map(row), '', source].join('\n');
    const copy = [title, '', ...[header, ...data].map(r => r.join('\t')), '', source].join('\n');
    const spoken = [title, [header, ...data].flat().join(', '), source].join(' ');
    const question = '**A** | B\n--- | ---\n- item';
    await input.fill(en ? 'Show the top 10 in a table' : '把前十名整理成表格');
    await input.press('Enter');
    await page.waitForURL('**/ai#4');
    api.update({ state: 'paused', reason: 'question', question, corrections: [question] });
    await hasText(page, '.chat-question .chat-text', question);
    assert.equal(await page.locator('.chat-additions .chat-said').textContent(), question);
    assert.equal(await page.locator('.chat-question .chat-text *, .chat-said *').count(), 0);
    api.update({ state: 'running', reason: null, question: null, corrections: [], tidying: true, summary, pages: ['Douban'],
        target: { app: 'browser', name: en ? 'Browser' : '浏览器' } });
    await visible(page, '.chat-table');
    await fit(page);
    const box = page.locator('.chat-table');
    assert.equal(await box.locator('tbody tr').count(), 10);
    assert.deepEqual(await box.locator('th,td').allTextContents(), [header, ...data].flat().map(String));
    assert((await page.locator('.chat-live').textContent()).endsWith(' · ' + spoken));
    const wide = await box.evaluate(el => el.scrollWidth > el.clientWidth);
    if (page.viewportSize().width !== 390) assert.equal(wide, page.viewportSize().width === 320);
    api.update({ picture: 4 });
    await visible(page, '.chat-caption');
    assert.equal(await page.locator('.chat-answer + .chat-pages + .chat-card .chat-shot').count(), 1);
    if (wide) {
        await page.getByRole('region', { name: en ? 'Table, scrolls sideways' : '表格，可左右滚动' }).waitFor();
        await page.locator('.chat-scroll').focus();
        await page.keyboard.press('Tab');
        assert(await box.evaluate(el => document.activeElement === el && el.classList.contains('chat-right')));
        await page.keyboard.press('ArrowRight');
        await page.waitForFunction(() => document.querySelector('.chat-table.chat-left')?.scrollLeft > 0);
    } else {
        assert.equal(await box.getAttribute('tabindex'), null);
        assert.equal(await box.getAttribute('aria-label'), null);
    }
    await checkCopy(page.locator('.chat-copy'), copy);
    const position = () => box.evaluate(async el => {
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        return el.getBoundingClientRect().top;
    });
    await box.evaluate(el => {
        window.selectedCell = el.querySelectorAll('td')[1].firstChild;
        getSelection().setBaseAndExtent(selectedCell, 0, selectedCell, 2);
    });
    const top = await position();
    api.update(finish);
    await visible(page, '.chat-task[data-state=done]');
    assert(Math.abs(await position() - top) <= 8);
    assert(await box.evaluate(el => el.querySelectorAll('td')[1].firstChild === selectedCell && getSelection().toString() === selectedCell.data.slice(0, 2)));
    assert.equal(api.count(), 1);
    await page.evaluate(() => getSelection().removeAllRanges());
    await input.fill('Continue');
    await input.press('Enter');
    await visible(page, '[data-state=running]');
    const plain = '  A | B\n\n2027. **unpaired* \t\n';
    api.update({ ...finish, summary: plain });
    await hasText(page, '.chat-text', plain);
    assert(await page.locator('.chat-text').last().evaluate(el => el.childNodes.length === 1 && el.firstChild.nodeType === 3));
    await checkCopy(page.locator('.chat-copy').last(), plain);
    await page.reload();
    await visible(page, '.chat-table');
    assert.equal(await box.locator('tbody tr').count(), 10);
    await page.locator('.chat-text').first().evaluate(el => {
        el.scrollIntoView({ block: 'start' });
        el.closest('.chat-scroll').scrollTop -= 10;
    });
    const browser = page.context().browser().browserType().name();
    await page.screenshot({ path: path.join(shots, label + '-' + browser + '.png'), scale: 'css' });
    await checkCopy(page.locator('.chat-copy').first(), copy);
    if (page.viewportSize().width === 1280) {
        await page.setViewportSize({ width: 320, height: 640 });
        await visible(page, '.chat-table[tabindex="0"][aria-label]');
        await page.setViewportSize(desktop);
        await visible(page, '.chat-table:not([tabindex]):not([aria-label])');
    }
    await fit(page);
}

async function webPages(page, api, base) {
    await page.addInitScript(() => {
        Object.defineProperty(navigator, 'clipboard', { value: { writeText: text => { window.copied = text; } } });
    });
    await page.goto(base + '/ai');
    await ready(page);
    const en = await page.evaluate(() => document.documentElement.lang === 'en');
    const input = page.locator('.chat-input'), heading = page.locator('.chat-state');
    const shot = async state => {
        await fit(page);
        if (page.viewportSize().width === 390 && page.context().browser().browserType().name() === 'chromium') {
            await page.mouse.move(0, 0);
            await page.screenshot({ path: path.join(shots, `pages-390-${state}-${en ? 'en' : 'zh'}.png`), scale: 'css' });
        }
    };
    await input.fill(en ? 'Which city is warmest today?' : '上海、北京和杭州，今天哪里最暖和？');
    await input.press('Enter');
    await page.waitForURL('**/ai#4');
    const actions = ['key ctrl+t', 'key ctrl+l', 'type 19 characters', 'key enter', 'scroll 40 100 down 1']
        .map((text, i) => ({ number: i + 1, kind: text.split(' ')[0], text, result: 'ok', site: i === 2 ? 'weather.com.cn' : undefined }));
    api.update({ steps: actions, activity: { kind: 'model' }, target: { app: 'browser', name: 'Chrome' } });
    const prefix = en ? 'Working in Chrome' : '正在操作 Chrome';
    await hasText(page, '.chat-state', prefix);
    assert.equal(await heading.textContent(), prefix);
    assert.equal(await heading.evaluate(el => getComputedStyle(el).whiteSpace), 'normal');
    const position = () => page.locator('.chat-actions button:visible').evaluateAll(buttons =>
        buttons.map(b => [b.getBoundingClientRect().x, b.getBoundingClientRect().y]));
    const baseline = await position();
    const hostile = '\u202e<img src=x onerror="window.injected=1"> https://bad.example/';
    const long = (en ? 'Hangzhou weather · ' : '') +
        '杭州天气预报 · 今日最高气温、最低气温及降水概率查询 · 未来七天逐小时天气预报、空气质量指数及出行建议 · 中国天气网';
    api.update({ page: hostile });
    await hasText(page, '.chat-state bdi', hostile);
    assert.equal(await heading.locator('img,a').count(), 0);
    api.update({ page: long });
    await hasText(page, '.chat-state bdi', long);
    assert.equal(await heading.getAttribute('title'), prefix + ' · ' + long);
    assert(await heading.evaluate(el => el.scrollWidth > el.clientWidth && el.clientHeight <= parseFloat(getComputedStyle(el).lineHeight) + 1
        && getComputedStyle(el).textOverflow === 'ellipsis'));
    assert.deepEqual(await position(), baseline);
    const rows = page.locator('.chat-recent li');
    assert.deepEqual(await rows.evaluateAll(items => items.map(item => item.title)), en
        ? ['Press Ctrl+T', 'Open weather.com.cn', 'Scroll down'] : ['按 Ctrl+T', '打开 weather.com.cn', '向下滚动']);
    await shot('running');

    const original = await heading.evaluateHandle(el => [el, el.firstChild, el.querySelector('bdi')]);
    api.update({ activity: { kind: 'wait' } });
    await hasText(page, '.chat-activity', en ? 'Waiting for the screen to change' : '正在等画面变化');
    assert(await heading.evaluate((el, [h, label, title]) =>
        el === h && el.firstChild === label && el.querySelector('bdi') === title, original));
    if (page.viewportSize().width === 320) {
        const reason = en ? 'The application stopped responding. Check the window and resume when it is ready.'
            : '应用暂时没有响应。请检查当前窗口，等应用恢复正常后再点继续。';
        api.update({ state: 'paused', reason: 'error', detail: reason, page: undefined });
        await hasText(page, '.chat-activity', reason);
        assert.equal(await heading.evaluate(el => getComputedStyle(el).whiteSpace), 'normal');
        assert(await page.locator('.chat-activity').evaluate(el =>
            el.clientHeight > parseFloat(getComputedStyle(el).lineHeight) * 1.5
            && el.scrollHeight <= el.clientHeight + 1 && el.scrollWidth <= el.clientWidth + 1));
        await fit(page);
        api.update({ state: 'running', reason: null, detail: null, page: long });
        await hasText(page, '.chat-state bdi', long);
    }

    const summary = en ? 'Hangzhou is warmest at 24°C, followed by Shanghai at 21°C and Beijing at 18°C.'
        : '杭州最暖和，最高气温 24°C。上海 21°C，北京 18°C。';
    const titles = en ? ['Weather', 'Forecast', 'Today', 'China Weather', 'Shanghai weather', 'Beijing weather', long]
        : ['天气', '天气预报', '今日气温', '中国天气网', '上海天气', '北京天气', long];
    api.update({ tidying: true, summary, page: undefined });
    await hasText(page, '.chat-text', summary);
    assert.equal(await page.locator('.chat-pages').count(), 0);
    const items = page.locator('.chat-pages li');
    for (const pages of [[hostile], titles.slice(0, 4), titles]) {
        api.update({ pages });
        await hasText(page, '.chat-pages li', pages.at(-1));
        assert.equal(await page.locator('.chat-pages strong').textContent(),
            (en ? 'Pages viewed' : '看过的网页') + (pages.length > 4 ? (en ? ' · 3 more' : ' · 另有 3 个') : ''));
        assert.deepEqual(await items.allTextContents(), pages.slice(-4));
        assert(await items.evaluateAll(rows => rows.every(r => r.title === r.textContent && r.dir === 'auto'
            && getComputedStyle(r).textOverflow === 'ellipsis' && !r.closest('[aria-live]'))));
        assert.equal(await page.locator('.chat-pages img,.chat-pages a').count(), 0);
        assert(!await page.evaluate(() => window.injected));
        await fit(page);
    }
    assert(await items.last().evaluate(el => el.scrollWidth > el.clientWidth));
    assert.equal(await page.locator('.chat-live').textContent(), (en ? 'Tidying up' : '正在收尾') + ' · ' + summary);
    const before = await items.last().boundingBox();
    const last = await items.last().elementHandle();
    api.update(finish);
    await visible(page, '[data-state=done]');
    assert(await last.evaluate(el => el.isConnected));
    assert(Math.abs(before.y - (await items.last().boundingBox()).y) <= 8);
    await shot('answer');
    await page.locator('.chat-copy').click();
    assert.equal(await page.evaluate(() => window.copied), summary);

    await input.fill('Continue');
    await input.press('Enter');
    await visible(page, '[data-state=running]');
    api.update({ state: 'stopped', pages: titles, summary: null });
    await visible(page, '[data-state=stopped]');
    await page.reload();
    await visible(page, '[data-state=done] .chat-pages');
    assert.deepEqual(await items.allTextContents(), titles.slice(-4));
    assert.equal(await page.locator('[data-state=stopped] .chat-pages').count(), 0);
}

async function modelErrors(page, api, base) {
    await page.goto(base + '/ai');
    await ready(page);
    const en = await page.evaluate(() => document.documentElement.lang === 'en');
    await page.locator('.chat-examples button').first().click();
    await visible(page, '[data-state=running]');
    const errors = errorCases(en);
    for (const entry of errors) {
        api.update({ ...entry.view, picture: 1 });
        await picture(page);
        await checkErrorCard(page, entry);
        await fit(page);
        if (entry.kind === 'auth' || entry.kind === 'timeout') {
            if (page.context().browser().browserType().name() === 'chromium') {
                await page.screenshot({ path: path.join(shots, 'card-' + entry.kind + (en ? '-en' : '-zh') + '.png'), scale: 'css' });
            }
        }
        if (entry.settings) {
            const link = page.locator('.chat-actions a.chat-open-settings');
            assert.equal(await link.getAttribute('href'), '/console#agent');
            assert.equal(await link.getAttribute('target'), '_blank');
            assert.match(await link.getAttribute('rel'), /noopener/);
            if (entry.kind === 'auth') {
                const [settings] = await Promise.all([page.waitForEvent('popup'), link.click()]);
                await settings.waitForURL('**/console#agent');
                await visible(settings, '#section-agent.active');
                await settings.close();
            }
        }
    }
    assert.equal(api.messages.length, 1);
    await page.setViewportSize({ width: 320, height: 640 });
    api.update(errors[0].view);
    await checkErrorCard(page, errors[0]);
    await fit(page);
    api.config(false);
    api.fail('agent_not_configured');
    await page.locator('.chat-actions .chat-pause').click();
    await hasText(page, '.chat-compose .chat-error', en ? 'No model is configured' : '尚未配置模型');
    await visible(page, '[data-state=paused]');
    api.config(true);
    await page.locator('.chat-actions .chat-pause').click();
    await visible(page, '[data-state=running]');
    assert(await page.locator('.chat-open-settings:visible, .chat-service-message:visible, .chat-error:visible').count() === 0);
}

async function questionLink(page, api, base) {
    await page.goto(base + '/ai');
    await ready(page);
    const en = await page.evaluate(() => document.documentElement.lang === 'en');
    const input = page.locator('.chat-input'), link = page.locator('.chat-question > a');
    await input.fill(en ? 'Fill out my travel expense report.' : '帮我填写差旅报销单');
    await input.press('Enter');
    await visible(page, '[data-state=running]');
    assert.equal(await link.count(), 0);
    api.update({ state: 'paused', reason: 'question', picture: 1,
        question: en ? 'Please sign in on the screen. Let me know when you are ready.' : '请在屏幕上登录报销系统，登录后告诉我。' });
    await picture(page);
    for (const [target, href] of [[{ app: 'form' }, '/?app=form'], [{ desktop: true }, '/'], [{ app: 'a/b &c' }, '/?app=a%2Fb%20%26c']]) {
        api.update({ target });
        await page.waitForFunction(href => document.querySelector('#desktop').getAttribute('href') === href, href);
        assert.equal(await link.textContent(), en ? 'Go to the screen' : '去屏幕上处理');
        const attributes = el => [el.getAttribute('href'), el.target, el.rel];
        assert.deepEqual(await link.evaluate(attributes), await page.locator('#desktop').evaluate(attributes));
        assert.deepEqual(await link.evaluate(attributes), [href, '_blank', 'noopener noreferrer']);
        const box = await link.boundingBox(), text = await page.locator('.chat-question .chat-text').boundingBox();
        assert(box.height >= 44 && box.y >= text.y + text.height && box.x >= 0 && box.x + box.width <= page.viewportSize().width);
        await fit(page);
        if (target.app === 'form') {
            if (!en && page.context().browser().browserType().name() === 'chromium') {
                await page.screenshot({ path: path.join(shots, 'question-' + page.viewportSize().width + '.png'), scale: 'css' });
            }
            const [screen] = await Promise.all([page.context().waitForEvent('page'), link.tap()]);
            await screen.waitForURL(base + href);
            await screen.waitForFunction(() => window.streams?.activeId() === 'form');
            await screen.close();
        }
    }
    await page.locator('.chat-screen-done').click();
    await visible(page, '[data-state=running]');
    assert.equal(await page.locator('.chat-answer a').count(), 0);
}

async function clickPermission(page, api, base) {
    await page.goto(base + '/ai');
    await ready(page);
    const en = await page.evaluate(() => document.documentElement.lang === 'en');
    const [yes, no] = en ? ['Yes', 'No'] : ['可以', '不要'];
    const question = 'Claude wants to click “Place order”. Is that OK?';
    const prompt = en ? question : 'Claude 想点击「Place order」。可以吗？';
    const again = 'Claude already clicked “Place order” once and wants to click it again. Is that OK?';
    const repeatPrompt = en ? again : 'Claude 已经点过一次「Place order」，现在想再点一次。可以吗？';
    await page.locator('.chat-examples button').first().click();
    await visible(page, '[data-state=running]');
    const input = page.locator('.chat-input'), choices = page.locator('.chat-question button');
    await input.fill('Wait for me');
    const paused = { state: 'paused', reason: 'question', question, assistant: { id: 'a', name: 'Claude' } };
    api.update(paused);
    await hasText(page, '.chat-question', question);
    assert.equal(await choices.count(), 0);
    for (const reply of [yes, no, 'Wait for me']) {
        api.update({ ...paused, question: reply === no ? again : question,
            permission_click: 'Place order', permission_repeat: reply === no });
        await choices.first().waitFor();
        assert.equal(await page.locator('.chat-question .chat-text').textContent(), reply === no ? repeatPrompt : prompt);
        assert.deepEqual(await choices.allTextContents(), [yes, no]);
        assert(await page.locator('.chat-screen-done').isHidden());
        assert.equal(await input.inputValue(), 'Wait for me');
        await fit(page);
        const count = api.messages.length;
        if (reply === yes) await choices.first().press('Enter');
        else if (reply === no) {
            await choices.first().press('Tab');
            assert(await choices.last().evaluate(el => el === document.activeElement));
            await page.keyboard.press('Space');
        } else await input.press('Enter');
        await visible(page, '[data-state=running]');
        assert.deepEqual(api.messages.slice(count).map(m => [m.type, m.text]), [['say', reply]]);
        assert.equal(await choices.count(), 0);
    }
}

async function questionReplies(page, api, base) {
    await page.goto(base + '/ai');
    await ready(page);
    const en = await page.evaluate(() => document.documentElement.lang === 'en');
    const input = page.locator('.chat-input'), confirm = page.locator('.chat-screen-done');
    const answer = en ? 'Answer' : '回答', stop = en ? 'Stop' : '停止';
    const label = en ? 'Done on the screen, go on' : '已在屏幕上处理好，继续';
    const reply = en ? 'I have done it on the screen. Please go on.' : '我已在屏幕上处理好，请继续。';
    await page.locator('.chat-examples button').first().click();
    await visible(page, '[data-state=running]');
    for (const reason of ['user', 'stuck']) {
        api.update({ state: 'paused', reason });
        await hasText(page, '.chat-activity', en ? (reason === 'user' ? 'manually' : 'progress') : (reason === 'user' ? '手动' : '进展'));
        assert(await confirm.isHidden());
        assert.equal(await page.locator('.chat-actions .chat-pause').textContent(), en ? 'Resume' : '继续');
    }
    api.update({ detail: 'Mail started but never showed a window' });
    await hasText(page, '.chat-activity', en ? 'Mail started but never showed a window' : 'Mail 已启动，但一直没有显示窗口');
    api.update({ detail: 'wikipedia.org cannot be reached' });
    await hasText(page, '.chat-activity', en ? 'wikipedia.org cannot be reached' : '无法访问 wikipedia.org');
    for (const question of ['要订哪一天的票？', '请在屏幕上登录小红书，登录后告诉我。']) {
        await input.fill('明天');
        api.update({ state: 'paused', reason: 'question', question });
        await hasText(page, '.chat-question', question);
        assert(await input.evaluate(el => document.activeElement === el));
        assert.deepEqual(await page.locator('.chat-actions button:visible').allTextContents(), [answer, label, stop]);
        assert.deepEqual(await page.locator('.chat-shortcuts button').allTextContents(), [answer, stop]);
        assert(await page.locator('.chat-respond').evaluate(el =>
            Number(getComputedStyle(el).fontWeight) > Number(getComputedStyle(el.nextElementSibling).fontWeight)
            && getComputedStyle(el).backgroundColor !== getComputedStyle(el.nextElementSibling).backgroundColor));
        await page.locator('.chat-respond').click();
        assert(await input.evaluate(el => document.activeElement === el));
        await fit(page);
        const count = api.messages.length;
        assert(await confirm.evaluate(el => { el.click(); el.click(); return el.disabled; }));
        await visible(page, '[data-state=running]');
        assert.deepEqual(api.messages.slice(count).map(m => [m.type, m.text]), [['say', reply]]);
        assert.equal(await page.locator('.chat-additions .chat-said').last().textContent(), reply);
        assert.equal(await input.inputValue(), '明天');
    }
    api.update({ state: 'paused', reason: 'question', question: '要订哪一天的票？' });
    await visible(page, '.chat-question');
    await input.press('Enter');
    await hasText(page, '.chat-additions', '明天');
    assert.equal(api.messages.at(-1).text, '明天');
    api.update({ state: 'paused', reason: 'question', question: '<b>选哪一天？</b>' });
    await hasText(page, '.chat-question', '<b>选哪一天？</b>');
    assert.equal(await page.locator('.chat-question b').count(), 0);
    api.disconnect();
    await visible(page, '.chat-notice');
    assert(await confirm.isDisabled());
}

async function questionChoices(page, api, base) {
    await page.goto(base + '/ai');
    await ready(page);
    const en = await page.evaluate(() => document.documentElement.lang === 'en');
    const input = page.locator('.chat-input'), card = page.locator('.chat-question');
    const mark = en ? 'Recommended' : '推荐', texts = page.locator('.chat-additions > *');
    await input.fill('发报告');
    await input.press('Enter');
    await visible(page, '[data-state=running]');
    const question = '要发哪份报告？', long = '五月的那份，包括上周补充的附件和所有人的意见，发给整个团队 <b>x</b>';
    const choices = [long, '六月的那份', '两份都发', '都不发'];
    const paused = { state: 'paused', reason: 'question', question, choices };
    api.update(paused);
    const group = page.getByRole('group', { name: question }), buttons = group.getByRole('button');
    await group.waitFor();
    assert.deepEqual(await buttons.allTextContents(), [long + ' ' + mark, ...choices.slice(1)]);
    assert.equal(await card.locator('b').count(), 0);
    assert(await page.locator('.chat-screen-done').isHidden());
    assert.match(await page.locator('.chat-live').textContent(), new RegExp(`发哪份报告.*\\(${mark}\\) / 六月的那份`));
    const boxes = await buttons.evaluateAll(all => all.map(el => el.getBoundingClientRect().toJSON()));
    assert(boxes.every((box, i) => !i || box.top >= boxes[i - 1].bottom));
    await fit(page);
    if (page.context().browser().browserType().name() === 'chromium') {
        await page.screenshot({ path: path.join(shots, `choices-${en ? 'en' : 'zh'}.png`), scale: 'css' });
    }
    await buttons.first().focus();
    await page.keyboard.press('Tab');
    const count = api.messages.length;
    await page.keyboard.press('Enter');
    await visible(page, '[data-state=running]');
    assert.deepEqual(api.messages.slice(count).map(m => [m.type, m.text]), [['say', '六月的那份']]);
    assert.equal(await card.count(), 0);
    if (en) await page.waitForFunction(() => document.activeElement.matches('.chat-input'));
    assert.deepEqual(await texts.allTextContents(), [question, '六月的那份']);

    // The next question can have the same words. An own answer still works.
    api.update({ ...paused, choices: ['甲', '乙'] });
    await group.waitFor();
    assert.deepEqual(await buttons.allTextContents(), ['甲 ' + mark, '乙']);
    await input.fill('丙');
    await input.press('Enter');
    await visible(page, '[data-state=running]');
    api.update({ corrections: ['六月的那份', '丙', '快一点'] });
    await hasText(page, '.chat-additions', '快一点');
    const conversation = [question, '六月的那份', question, '丙', '快一点'];
    assert.deepEqual(await texts.allTextContents(), conversation);
    const before = api.messages.length;
    // One press is one answer, and the buttons of a question without an answer come back.
    api.update({ ...paused, choices: ['甲', '乙'], question: '发给谁？' });
    await hasText(page, '.chat-question', '发给谁？');
    api.fail('invalid_text');
    const last = page.locator('.chat-choices button').last();
    await last.click();
    await page.waitForFunction(() => document.querySelector('.chat-error').textContent);
    assert(await last.isEnabled());
    if (en) assert(await last.evaluate(el => el === document.activeElement));
    assert(await last.evaluate(el => { el.click(); el.click(); return el.disabled; }));
    await visible(page, '[data-state=running]');
    assert.deepEqual(api.messages.slice(before).map(m => m.text), ['乙', '乙']);
    await Promise.all([page.waitForResponse(response => response.url().endsWith('/api/agent/conversations')),
        Promise.resolve(api.update({ state: 'done', summary: '发好了。', ended_at: time(4) + 31000 }))]);
    await page.reload();
    await hasText(page, '.chat-answer', '发好了');
    assert.deepEqual(await texts.allTextContents(), [...conversation, '发给谁？', '乙']);
    await fit(page);
}

async function recentActions(page, api, base) {
    await page.goto(base + '/ai');
    await ready(page);
    await page.locator('.chat-examples button').first().click();
    await visible(page, '[data-state=running]');
    const list = page.getByRole('list', { name: '最近的操作' });
    const rows = list.getByRole('listitem');
    const titles = () => rows.evaluateAll(items => items.map(item => item.title));
    const positions = () => page.locator('.chat-actions button:visible').evaluateAll(buttons => buttons.map(b => b.getBoundingClientRect().y));
    const live = await page.locator('.chat-live').textContent();
    assert(!await list.evaluate(el => el.closest('[aria-live], [role=status]')));
    let baseline;
    for (const count of [0, 1, 2, 3, 10]) {
        const actions = Array.from({ length: count }, (_, i) => ({ ...steps[1], number: i + 1, text: `click 40 80 "项目${i}"` }));
        api.update({ steps: actions, activity: { kind: 'model' } });
        await hasText(page, '.chat-time', count + ' 步');
        assert.deepEqual(await titles(), actions.slice(-3).map(step => '点击 项目' + (step.number - 1)));
        baseline ??= await positions();
        assert.equal(baseline.length, 2);
        assert.deepEqual(await positions(), baseline);
    }
    const long = 'X'.repeat(300);
    api.update({ activity: { kind: 'command', label: `click 5 7 "${long}"` } });
    await hasText(page, '.chat-recent li', long);
    assert.equal(await rows.last().getAttribute('title'), '点击 ' + long);
    assert(await rows.last().evaluate(el => el.scrollWidth > el.clientWidth && getComputedStyle(el).textOverflow === 'ellipsis'));
    assert.deepEqual(await positions(), baseline);
    await fit(page);

    const round = { number: 5, kind: 'round', text: 'round without an input command', result: 'completed' };
    const repeats = [2, 3, 4].map(number => ({ ...steps[1], number }));
    const finished = [steps[0], ...repeats, round, { ...steps[1], number: 6, result: 'stale' }];
    const hostile = '<img src="x" onerror="alert(1)"> <b>提交</b>';
    const label = `click 5 7 "${hostile}"`;
    api.update({ steps: finished, activity: { kind: 'command', label } });
    await hasText(page, '.chat-recent li', hostile);
    const expected = ['点击 车次 ×3', '点击 车次 · 没有执行，画面刚变了', '点击 ' + hostile];
    assert.deepEqual(await titles(), expected);
    assert.equal(await list.locator('img, b').count(), 0);
    assert.deepEqual(await list.locator('[aria-hidden=true]').allTextContents(), ['✓', '✕', '…']);
    assert(await list.evaluate(el => getComputedStyle(el.lastChild).color === getComputedStyle(el).color
        && getComputedStyle(el.firstChild).color !== getComputedStyle(el).color));
    api.update({ steps: [...finished, { ...steps[1], number: 7, text: label }] });
    await hasText(page, '.chat-time', '7 步');
    assert.deepEqual(await titles(), expected);
    assert.deepEqual(await list.locator('[aria-hidden=true]').allTextContents(), ['✓', '✕', '✓']);
    assert.equal(await page.locator('.chat-live').textContent(), live);
    api.update({ state: 'paused', reason: 'user' });
    await hasText(page, '.chat-activity', '已手动暂停');
    assert.deepEqual(await titles(), expected);
    assert.deepEqual(await positions(), baseline);
    api.update({ state: 'stopped' });
    await visible(page, '[data-state=stopped]');
    assert.equal(await list.count(), 0);
}

async function activity(page, api, base) {
    await page.clock.install({ time: new Date('2026-12-27T00:00:00Z') });
    await page.clock.pauseAt(new Date('2026-12-27T00:01:00Z'));
    await page.goto(base + '/ai');
    await ready(page);
    await page.locator('.chat-examples button').first().click();
    await visible(page, '[data-state=running]');
    const status = page.locator('.chat-activity');
    const live = await page.locator('.chat-live').textContent();
    let elapsed = 22;
    const update = async (kind, label, expected = looking) => {
        api.update({ activity: { kind, label }, elapsed_running: ++elapsed });
        await hasText(page, '.chat-time', `已用 ${elapsed} 秒`);
        assert.equal(await status.textContent(), expected);
    };
    for (const kind of ['acquire', 'fetch', 'model', 'command', 'settle']) {
        await update(kind, kind === 'command' ? 'key ctrl+w' : null);
        if (kind === 'model') await page.clock.fastForward(8000);
    }
    await update('wait', null, '正在等画面变化');
    await update('app', 'switch "邮件"', '正在等画面变化');
    await hasText(page, '.chat-recent li:last-child', '切换到 邮件');
    await update('model');
    await page.clock.fastForward(5000);
    await update('model');
    await page.clock.fastForward(4999);
    assert.equal(await status.textContent(), looking);
    await page.clock.fastForward(1);
    assert.equal(await status.textContent(), '模型还没有回复，已等 10 秒');
    await page.clock.fastForward(1000);
    assert.equal(await status.textContent(), '模型还没有回复，已等 11 秒');
    api.update({ steps: [...steps.slice(1), { ...steps[0], number: 7 }] });
    await hasText(page, '.chat-time', '7 步');
    assert.equal(await status.textContent(), looking);
    await page.clock.fastForward(6000);
    api.disconnect();
    await visible(page, '.chat-notice');
    api.reconnect();
    await page.clock.fastForward(30000);
    await page.locator('.chat-notice').waitFor({ state: 'hidden' });
    await page.clock.fastForward(3999);
    assert.equal(await status.textContent(), looking);
    await page.clock.fastForward(1);
    assert.equal(await status.textContent(), '模型还没有回复，已等 10 秒');
    assert.equal(await page.locator('.chat-live').textContent(), live);
    api.update({ state: 'paused', reason: 'stuck' });
    await hasText(page, '.chat-activity', '操作连续没有进展');
    await page.clock.fastForward(12000);
    assert.equal(await status.textContent(), '操作连续没有进展');
    api.update({ state: 'running', reason: null });
    await hasText(page, '.chat-activity', looking);
    await page.clock.fastForward(9999);
    assert.equal(await status.textContent(), looking);
}

async function memories(page, api, base) {
    await page.addInitScript(() => Object.defineProperty(navigator, 'clipboard', { value: { writeText: text => { window.copied = text; } } }));
    await page.goto(base + '/ai');
    await visible(page, '.chat-examples');
    const en = await page.evaluate(() => document.documentElement.lang === 'en');
    await page.locator('.chat-input').fill(first);
    await page.locator('.chat-input').press('Enter');
    await page.waitForURL('**/ai#4');
    const entries = memoryEntries(), offer = memoryOffer();
    api.update({ memories: entries.slice(0, 1), memory_offer: offer });
    await visible(page, '.chat-memory');
    await page.evaluate(() => {
        const line = document.querySelector('.chat-memory');
        window.repeats = 0;
        new MutationObserver(() => window.repeats++).observe(line, { childList: true, subtree: true, characterData: true });
    });
    api.update({ memories: entries });
    await checkMemoryLines(page, en);
    assert.equal(await page.locator('.chat-save').count(), 0);
    assert(await page.evaluate(() => document.querySelector('.chat-memory').getBoundingClientRect().top >= document.querySelector('.chat-meta').getBoundingClientRect().bottom));
    await fit(page);
    api.update({ tidying: true, summary });
    await checkOffer(page, offer, en);
    await page.evaluate(() => {
        new MutationObserver(() => window.repeats++).observe(document.querySelector('.chat-memories'),
            { childList: true, subtree: true, characterData: true });
    });
    api.update({ ...finish, summary });
    await visible(page, '[data-state=done] .chat-answer');
    await checkOffer(page, offer, en);
    assert(await page.evaluate(() => document.querySelector('.chat-memory').getBoundingClientRect().top >= document.querySelector('.chat-answer').getBoundingClientRect().bottom));
    assert.equal(await page.evaluate(() => window.repeats), 0);
    await page.locator('.chat-copy').click();
    assert.equal(await page.evaluate(() => window.copied), summary);
    await checkUndo(page, 4, entries, en);
    await page.reload();
    await hasText(page, '.chat-memory', en ? 'Undone: 土豆姐' : '已撤销：土豆姐');
    assert.equal(await page.locator('.chat-undo').count(), 1);
    await checkOffer(page, offer, en);
    await saveOffer(page, 4, offer, entries, en);
    api.update({});
    await page.reload();
    const saved = page.locator('.chat-memory', { hasText: en ? 'Remembered: 何同学' : '已记住：何同学' });
    await saved.locator('.chat-undo').waitFor();
    assert.equal(await page.locator('.chat-save').count(), 0);
    await page.route('**/api/agent/tasks/4/memories/accepted/undo', route => {
        entries.at(-1).undone = true;
        return route.fulfill({ json: { ok: true } });
    });
    await saved.locator('.chat-undo').click();
    await page.locator('.chat-memory', { hasText: en ? 'Undone: 何同学' : '已撤销：何同学' }).waitFor();
}

async function textAndInput(page, api, base) {
    await page.addInitScript(() => {
        Object.defineProperty(navigator, 'clipboard', { value: { writeText: async text => { window.copied = text; } } });
    });
    await page.goto(base + '/ai');
    const input = page.locator('.chat-input');
    await ready(page);
    const hostile = '<img src=x onerror=alert(1)> & <script>bad()</script>';
    await input.fill(hostile);
    await input.press('Shift+Enter');
    await input.pressSequentially('next');
    const request = hostile + '\nnext';
    assert.equal(await input.inputValue(), request);
    await input.dispatchEvent('compositionstart');
    await input.evaluate(el => el.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', isComposing: true })));
    await input.dispatchEvent('compositionend');
    assert.equal(api.messages.length, 0);
    api.fail();
    await input.press('Enter');
    await visible(page, '.chat-error');
    assert.equal(await input.inputValue(), request);
    await input.press('Enter');
    await page.waitForURL('**/ai#4');
    await hasText(page, '.chat-said', request);
    assert.equal('target' in api.messages.at(-1), false);
    assert.equal('conversation' in api.messages.at(-1), false);
    const correction = '补充 ' + hostile;
    await input.fill(correction);
    api.fail();
    await input.press('Enter');
    await visible(page, '.chat-error');
    assert.equal(await input.inputValue(), correction);
    await input.press('Enter');
    await hasText(page, '.chat-additions', correction);
    assert.equal(api.messages.at(-1).type, 'say');
    api.update({ state: 'paused', reason: 'error', detail: hostile, target: { app: 'editor/1', name: hostile },
        steps: [{ number: 1, kind: 'click', text: 'click 1 2 "' + hostile + '"', result: { rejected: hostile } }] });
    await hasText(page, '.chat-activity', hostile);
    assert.equal(await page.locator('#desktop').getAttribute('href'), '/?app=editor%2F1');
    await page.locator('.chat-steps summary').click();
    await hasText(page, '.chat-steps', hostile);
    await page.locator('.chat-steps summary').click();
    const long = hostile + '\nhttp://example.org/x?q=1&x=2 https://example.org/。javascript:alert(2) file:///etc/a\n'
        + '第二行文字。\n'.repeat(190) + 'a'.repeat(1800) + '最后一行';
    api.update({ state: 'done', summary: long, reason: null, ended_at: time(4) + 50000 });
    await hasText(page, '.chat-answer', '最后一行');
    assert.equal(await page.locator('.chat-text').textContent(), long);
    assert.equal(await page.locator('main img[src=x], nav img, main script, nav script').count(), 0);
    const links = await page.locator('.chat-answer a').evaluateAll(links => links.map(a => [a.href, a.target, a.rel]));
    assert.deepEqual(links, ['http://example.org/x?q=1&x=2', 'https://example.org/'].map(href => [href, '_blank', 'noopener noreferrer']));
    assert.equal(await page.locator('.chat-text').evaluate(el => getComputedStyle(el).whiteSpace), 'pre-wrap');
    await page.locator('.chat-copy').click();
    assert.equal(await page.evaluate(() => window.copied), long);
    await fit(page);
}

async function historyAndConnections(page, api, base) {
    api.many();
    await page.goto(base + '/ai#9999');
    await hasText(page, '#notice', '不存在');
    assert.equal(page.url(), base + '/ai');
    await ready(page);
    await menu(page);
    await visible(page, '#talks li:nth-child(200)');
    assert.equal(await page.locator('#talks li b').first().textContent(), '对话 200');
    assert.equal(await page.locator('#talks li b').last().textContent(), '对话 1');
    assert.match(await page.locator('#talks li small').last().textContent(), /已完成.*\d+:\d+/);
    await fit(page);
    if (await page.locator('#close-list').isVisible()) {
        assert.equal(await page.evaluate(() => document.activeElement.id), 'close-list');
        await page.keyboard.press('Escape');
        assert.equal(await page.evaluate(() => document.activeElement.id), 'open-list');
        await menu(page);
    }
    await page.locator('#talks li b').last().click();
    await page.waitForURL('**/ai#1');
    const input = page.locator('.chat-input');
    await input.fill('第一份草稿');
    await choose(page, 0);
    await input.fill('第二份草稿');
    await page.goBack();
    await page.waitForURL('**/ai#1');
    assert.equal(await input.inputValue(), '第一份草稿');
    await page.goForward();
    assert.equal(await input.inputValue(), '第二份草稿');
    await page.reload();
    await ready(page);
    assert.equal(await input.inputValue(), '');
    await input.fill('接着做');
    await input.press('Enter');
    await visible(page, '[data-state=running]');
    const peer = await page.context().newPage();
    await peer.goto(base + '/ai#1');
    await hasText(peer, '.chat-blocked', '另一个对话');
    assert(!await peer.locator('.chat-input').isVisible());
    await peer.locator('.chat-view').click();
    await peer.waitForURL('**/ai#200');
    await hasText(peer, '.chat-said', '接着做');
    await peer.locator('.chat-pause:visible').click();
    await hasText(page, '.chat-activity', '手动暂停');
    await input.fill('断线前的草稿');
    api.disconnect();
    await visible(page, '.chat-notice');
    assert.equal(await input.inputValue(), '断线前的草稿');
    assert(await page.locator('.chat-send').isDisabled());
    assert(await page.locator('.chat-task[data-state=paused]').isVisible());
    api.update({ state: 'done', reason: null, summary, ended_at: time(201) + 35000 });
    api.reconnect();
    for (const p of [page, peer]) {
        await hasText(p, '.chat-answer', summary);
        await p.locator('.chat-notice').waitFor({ state: 'hidden' });
    }
    assert.equal(await input.inputValue(), '断线前的草稿');
    await menu(page);
    await page.locator('#new-talk').click();
    const example = page.locator('.chat-examples button').first();
    const text = await example.textContent();
    await example.click();
    await page.waitForURL('**/ai#202');
    assert.equal(api.messages.at(-1).text, text);
    await visible(peer, '.chat-blocked');
    await peer.locator('.chat-blocked .chat-stop').click();
    await visible(page, '[data-state=stopped]');
    await ready(peer);
    await menu(page);
    await hasText(page, '#talks li:first-child', text);
    const del = page.locator('#talks .ai-delete').nth(1);
    page.once('dialog', dialog => dialog.dismiss());
    await del.click();
    assert.deepEqual(api.deleted, []);
    page.once('dialog', dialog => dialog.accept());
    await del.click();
    await hasText(peer, '#notice', '已删除');
    assert.deepEqual(api.deleted, [200]);
    assert.equal(peer.url(), base + '/ai');
    assert.equal(await peer.locator('.chat-task').count(), 0);
    await fit(page);
}

const finish = { state: 'done', reason: null, tidying: undefined, ended_at: time(4) + 39000 };

async function tidying(page, api, base) {
    await page.clock.install();
    await page.addInitScript(() => {
        Object.defineProperty(navigator, 'clipboard', { value: { writeText: async text => { window.copied = text; } } });
    });
    await page.goto(base + '/ai');
    const en = await page.evaluate(() => document.documentElement.lang === 'en');
    const input = page.locator('.chat-input'), answer = page.locator('.chat-answer');
    const heading = en ? 'Tidying up' : '正在收尾', end = en ? 'Done' : '已完成';
    const initial = en ? 'Train G102 departs at 06:26.' : 'G102 次列车 06:26 出发。';
    const changed = initial + (en ? ' Second class costs ¥553.' : '二等座票价为 553 元。');
    await input.fill(en ? 'Check the departure time and fare.' : '帮我核对一下报销单上的发车时间和票价');
    await input.press('Enter');
    await page.waitForURL('**/ai#4');
    await hasText(page, '#talks li:first-child small', en ? 'Running' : '进行中');
    const lists = api.lists();
    await page.locator('.chat-live').evaluate(el => {
        window.spoken = [];
        new MutationObserver(() => spoken.push(el.textContent)).observe(el, { childList: true });
    });
    api.update({ tidying: true, picture: 4, summary: initial, activity: { kind: 'model' } });
    await hasText(page, '.chat-state', heading);
    await visible(page, '.chat-caption');
    assert.equal(await page.locator('.chat-caption').innerText(), en ? 'Screen when the answer was given' : '给出答案时的画面');
    assert.equal(await answer.innerText(), initial);
    assert.equal(await input.getAttribute('placeholder'), en ? 'Continue the conversation…' : '接着说…');
    assert.equal(await page.locator('.chat-recent, .chat-activity:visible').count(), 0);
    assert.deepEqual(await page.locator('.chat-actions button:visible').allTextContents(),
        en ? ['Pause', 'Stop', 'Copy'] : ['暂停', '停止', '复制']);
    assert.equal(api.lists(), lists);
    const pause = page.locator('.chat-actions .chat-pause');
    await pause.click();
    await hasText(page, '.chat-state', en ? 'Paused' : '已暂停');
    assert.equal(await answer.innerText(), initial);
    assert.equal(await input.getAttribute('placeholder'), en ? 'Continue the conversation…' : '接着说…');
    await pause.click();
    await hasText(page, '.chat-state', heading);
    await hasText(page, '#talks li:first-child small', en ? 'Running' : '进行中');
    api.update({ summary: changed });
    await hasText(page, '.chat-text', changed);
    await page.locator('.chat-copy').click();
    assert.equal(await page.evaluate(() => window.copied), changed);
    await page.clock.fastForward(11000);
    assert(await page.locator('.chat-activity').isHidden());
    const shot = async name => {
        await fit(page);
        if (page.viewportSize().width === 390 && page.context().browser().browserType().name() === 'chromium') {
            await page.mouse.move(0, 0);
            await page.screenshot({ path: path.join(shots, 'tidying-' + (en ? 'en-' : 'zh-') + name + '.png'), scale: 'css' });
        }
    };
    await shot('running');
    await page.locator('.chat-text').evaluate(el => {
        window.selectedNode = el.firstChild;
        getSelection().setBaseAndExtent(selectedNode, 0, selectedNode, 4);
    });
    api.update({ elapsed_running: 38 });
    await hasText(page, '.chat-time', '38');
    const beforeEnd = api.lists();
    api.update(finish);
    await hasText(page, '.chat-state', end);
    await hasText(page, '#talks li:first-child small', end);
    api.update({ last_round: {} });
    await page.locator('.chat-details').waitFor({ state: 'attached' });
    assert.equal(api.lists(), beforeEnd + 1);
    assert.equal(api.count(), 1);
    assert(await page.locator('.chat-text').evaluate(el => el.firstChild === selectedNode && getSelection().toString() === selectedNode.data.slice(0, 4)));
    assert.deepEqual(await page.evaluate(() => spoken.map(t => t.split(' · ').at(-1))), [initial, changed]);
    await page.evaluate(() => getSelection().removeAllRanges());
    await shot('done');

    // Read the same long answer at the bottom and partway up on a reloaded page.
    await input.fill(en ? 'Show all the details' : '列出明细');
    await input.press('Enter');
    await visible(page, '[data-state=running]');
    api.update({ tidying: true, summary: (changed + '\n').repeat(60), picture: 8 });
    const peer = await page.context().newPage();
    await peer.goto(page.url());
    await hasText(peer, '.chat-state', heading);
    await peer.reload();
    for (const p of [page, peer]) {
        await hasText(p, '.chat-state', heading);
        await visible(p, '.chat-caption');
        await fit(p);
    }
    const top = p => p.locator('.chat-answer').last().evaluate(async el => {
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        return el.getBoundingClientRect().top;
    });
    await peer.locator('.chat-scroll').evaluate(el => { el.scrollTop = el.querySelector('.chat-task:last-child .chat-answer').offsetTop - 80; });
    await visible(peer, '.chat-shortcuts');
    await page.locator('.chat-scroll').evaluate(el => { el.scrollTop = el.scrollHeight; });
    const bottom = await top(page), up = await top(peer);
    assert(bottom < 0 && up > bottom + 100);
    api.update(finish);
    for (const [p, y] of [[page, bottom], [peer, up]]) {
        await p.locator('.chat-task:last-child[data-state=done]').waitFor();
        const after = await top(p);
        assert(Math.abs(y - after) <= 8, 'answer moved from ' + y + ' to ' + after);
    }
    await peer.close();
}

async function tidyingFollowUp(page, api, base) {
    await page.clock.install();
    await page.goto(base + '/ai');
    const input = page.locator('.chat-input');
    await input.fill(first);
    await input.press('Enter');
    await page.waitForURL('**/ai#4');
    for (const mode of ['normal', 'race', 'failure', 'timeout']) {
        const paused = mode === 'race';
        api.update({ tidying: true, summary, state: paused ? 'paused' : 'running', reason: paused ? 'user' : null });
        await visible(page, '.chat-task.chat-tidying');
        const draft = second + ' ' + mode;
        await input.fill(draft);
        api.messages.length = 0;
        if (paused) api.fail('task_ended');
        await input.press('Enter');
        await input.press('Enter');
        await page.waitForTimeout(100);
        assert.deepEqual(api.messages.map(m => m.type), ['stop']);
        if (mode === 'timeout') {
            await page.clock.fastForward(10001);
            await hasText(page, '.chat-error', '已有另一个任务正在运行');
            assert.equal(await input.inputValue(), draft);
            api.update(finish);
            await page.locator('.chat-task.chat-tidying').waitFor({ state: 'detached' });
            assert.equal(api.messages.length, 1);
            break;
        }
        if (mode === 'failure') api.fail('agent_engine_invalid');
        api.update(finish);
        if (mode === 'failure') {
            await hasText(page, '.chat-error', '当前模型设置无法使用');
            assert.equal(await input.inputValue(), draft);
            await input.press('Enter');
        }
        await hasText(page, '.chat-task[data-state=running] .chat-said', draft);
        assert.deepEqual(api.messages.map(m => m.type), mode === 'failure' ? ['stop', 'start', 'start'] : ['stop', 'start']);
        assert.equal(api.messages.at(-1).conversation, 4);
        assert(!('target' in api.messages.at(-1)));
        assert.equal(await input.inputValue(), '');
    }
}

async function illustratedAnswer(page, api, base) {
    const foreign = [];
    page.on('request', r => { if (r.resourceType() === 'image' && new URL(r.url()).origin !== base) foreign.push(r.url()); });
    await page.addInitScript(() => Object.defineProperty(navigator, 'clipboard', { value: { writeText: s => { window.copied = s; } } }));
    await page.goto(base + '/ai');
    await ready(page);
    await page.locator('.chat-input').fill('查一下车次，附图');
    await page.keyboard.press('Enter');
    await visible(page, '[data-state=running]');
    const line = '1. **上海 🚆** ', next = '\n2. 北京 ', hostile = '\n![alt](https://leak.invalid/x) <img src=https://leak.invalid/y>';
    const pictures = [1, 2, 3, 4, 5].map(number => ({ number, caption: '列车 ' + number, width: 800, height: 450,
        page: '行程', src: 'https://leak.invalid/photo' }));
    Object.assign(pictures[4], { width: 120, height: 60 });
    await page.route('**/api/agent/picture/4/5', route => route.fulfill({ contentType: 'image/svg+xml',
        body: '<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60"/>' }));
    const url = 'https://rail.example/trips?a=1&b=2';
    const answer = { summary: line + next + hostile, pictures, pages: ['行程', '未知'],
        placements: [[line.length, 1], [line.length, 2], [line.length, 3], [line.length + next.length, 4], [line.length + next.length, 5]] };
    let release;
    const delayed = new Promise(resolve => { release = resolve; });
    await page.route('**/api/agent/picture/4/1', async route => { await delayed; await route.continue(); }, { times: 1 });
    api.update({ tidying: true, ...answer });
    const grid = page.locator('.chat-tidying ol > li:first-child > .chat-pictures');
    await grid.waitFor();
    const images = grid.locator('img');
    const reserved = await images.first().boundingBox();
    release();
    await page.waitForFunction(() => document.querySelectorAll('.chat-enlarge img').length === 4 && document.querySelector('.chat-enlarge img')?.naturalWidth);
    assert.deepEqual(await images.evaluateAll(nodes => nodes.map(i => [i.alt, i.loading, i.width/i.height > 1.7, i.getAttribute('src')])),
        [1, 2, 3].map(n => ['列车 ' + n, 'lazy', true, '/api/agent/picture/4/' + n]));
    assert.equal(await page.locator('.chat-answer li:last-child figure').first().textContent(), '列车 4');
    const boxes = await images.evaluateAll(nodes => nodes.map(i => i.getBoundingClientRect().toJSON()));
    assert(reserved.height > 0 && Math.abs(reserved.height - boxes[0].height) < 1);
    const text = await page.locator('.chat-answer strong').boundingBox();
    assert(boxes[0].y > text.y && boxes[0].x < boxes[1].x && boxes[0].y === boxes[1].y);
    assert.equal(boxes[0].y < boxes[2].y, page.viewportSize().width === 390);
    // Never larger than the picture's own pixels, or two screen pixels for each in the dialog.
    const small = page.locator('.chat-answer li:last-child .chat-enlarge img');
    await small.scrollIntoViewIfNeeded();
    await page.waitForFunction(() => document.querySelector('.chat-answer li:last-child .chat-enlarge img').naturalWidth === 120);
    assert.equal((await small.boundingBox()).width, 120);
    await page.evaluate(() => Object.defineProperty(window, 'devicePixelRatio', { value: 8, configurable: true }));
    for (const [img, width] of [[small, 120], [images.first(), Math.max(200, boxes[0].width)]]) {
        await img.click();
        await page.waitForFunction(() => document.querySelector('.chat-zoom img')?.naturalWidth);
        assert(Math.abs((await page.locator('.chat-zoom img').boundingBox()).width - width) < 1);
        await page.keyboard.press('Escape');
    }
    await page.evaluate(() => Object.defineProperty(window, 'devicePixelRatio', { value: 1, configurable: true }));
    await grid.locator('button').first().click();
    const zoom = page.getByRole('dialog', { name: '列车 1' });
    await zoom.waitFor();
    api.update({ links: { pictures: { 1: url, 2: 'javascript:alert(1)' }, pages: { 行程: url, 未知: 'file:///etc/hosts' } } });
    await page.locator('.chat-pages a').waitFor();
    assert(await zoom.isVisible());
    await page.keyboard.press('Escape');
    await zoom.waitFor({ state: 'hidden' });
    assert.deepEqual(await page.locator('.chat-source').evaluateAll(nodes => nodes.map(a => [a.href, a.target, a.rel, a.innerText.includes('rail.example')])),
        Array(2).fill([url, '_blank', 'noopener noreferrer', true]));
    await fit(page);
    await page.locator('.chat-copy').click();
    const copied = await page.evaluate(() => window.copied);
    assert(copied.includes('上海 🚆') && copied.includes('列车 1 ' + url) && copied.includes('列车 4'));
    assert.doesNotMatch(copied + await page.locator('.chat-live').textContent(), /\[picture |\0|javascript:/);
    api.update(finish);
    await visible(page, '[data-state=done] li:first-child > .chat-pictures');
    await page.reload();
    await visible(page, '[data-state=done] li:first-child > .chat-pictures');
    if (page.context().browser().browserType().name() === 'chromium') {
        await page.screenshot({ path: path.join(shots, 'illustrated-' + page.viewportSize().width + '.png'), scale: 'css' });
    }
    assert.deepEqual(foreign, []);
}

async function answerPicture(page, api, base) {
    const url = '**/api/agent/picture';
    const thumbnail = page.locator('.chat-shot'), caption = page.locator('.chat-caption');
    const zoom = page.locator('.chat-zoom');
    await page.addInitScript(() => {
        Object.defineProperty(navigator, 'clipboard', { value: { writeText: async text => { window.copied = text; } } });
    });
    await page.goto(base + '/ai');
    await ready(page);
    const en = await page.evaluate(() => document.documentElement.lang === 'en');
    const label = en ? 'Screen when the answer was given' : '给出答案时的画面';
    const enlarge = page.getByRole('button', {
        name: en ? 'Screen when the answer was given, enlarge picture' : '给出答案时的画面，放大画面', exact: true,
    });
    const request = en ? 'Check the train number and departure time.' : '帮我核对一下报销单上的车次和出发时间';
    const answer = en ? 'Train G102 departs at 06:26.' : '报销单上的车次是 G102，出发时间为 06:26。';
    await page.locator('.chat-input').fill(request);
    await page.keyboard.press('Enter');
    await visible(page, '[data-state=running]');
    await page.route(url, route => route.fulfill({ contentType: 'image/svg+xml',
        body: '<svg xmlns="http://www.w3.org/2000/svg" width="360" height="200"/>' }), { times: 1 });
    api.update({ picture: 9 });
    await thumbnail.waitFor();
    assert.equal(await thumbnail.locator('img').evaluate(img => img.naturalWidth), 360);
    assert(await caption.isHidden());
    await page.getByRole('button', { name: en ? 'Enlarge picture' : '放大画面', exact: true }).click();
    await zoom.waitFor();

    // Keep the answer response pending while the cleanup screen is still in the browser.
    let release;
    const delayed = new Promise(resolve => { release = resolve; });
    await page.route(url, async route => { await delayed; await route.continue(); }, { times: 1 });
    const pending = page.waitForRequest(url);
    api.update({ state: 'done', summary: answer, picture: 4, ended_at: time(4) + 38000 });
    await hasText(page, '.chat-answer', answer);
    try {
        assert(await thumbnail.isHidden() && await zoom.isHidden());
        await pending;
        assert(await caption.isHidden() && await thumbnail.isHidden());
        assert.equal(await page.locator('.chat-shot img[src], .chat-zoom img[src]').count(), 0);
    } finally { release(); }
    await caption.waitFor();
    assert.equal(api.count(), 1);
    assert.equal(await caption.innerText(), label);
    assert.equal(await thumbnail.locator('img').getAttribute('alt'), label);
    assert.equal(await thumbnail.locator('img').evaluate(img => img.naturalWidth), 800);
    const text = await page.locator('.chat-answer').boundingBox();
    assert(text.y + text.height <= (await thumbnail.boundingBox()).y);
    await fit(page);
    const width = page.viewportSize().width;
    if (!en && width !== 320 && page.context().browser().browserType().name() === 'chromium') {
        await page.screenshot({ path: path.join(shots, 'answer-' + width + '.png'), scale: 'css' });
    }
    for (const action of ['click', 'Enter']) {
        if (action === 'click') await enlarge.click();
        else await enlarge.press(action);
        await page.getByRole('dialog', { name: label, exact: true }).waitFor();
        assert.equal(await zoom.locator('img').getAttribute('alt'), label);
        await page.keyboard.press('Escape');
        await zoom.waitFor({ state: 'hidden' });
        assert(await thumbnail.evaluate(el => el === document.activeElement));
    }
    await page.locator('.chat-copy').click();
    assert.equal(await page.evaluate(() => window.copied), answer);
    await page.locator('.chat-again').click();
    assert.equal(await page.locator('.chat-input').inputValue(), request);
    await thumbnail.press('Space');
    await zoom.waitFor();
    api.update({ picture: undefined });
    await thumbnail.waitFor({ state: 'detached' });
    assert(await zoom.isHidden() && await caption.isHidden());
    assert.equal(await page.locator('.chat-answer').innerText(), answer);
    assert.equal(api.count(), 1);
}

async function pictureAndViewport(page, api, base) {
    await page.clock.install({ time: new Date('2026-12-27T00:00:00Z') });
    await page.clock.pauseAt(new Date('2026-12-27T00:01:00Z'));
    await page.goto(base + '/ai');
    await ready(page);
    await page.locator('.chat-examples button').nth(1).click();
    await visible(page, '[data-state=running]');
    api.update({ picture: 7, activity: { kind: 'fetch' } });
    await hasText(page, '.chat-recent li:last-child', '点击 金额');
    await hasText(page, '.chat-activity', looking);
    await page.clock.runFor(5);
    await picture(page);
    assert.equal(api.count(), 1);
    api.update({ picture: 8 });
    api.update({ picture: 9, activity: { kind: 'wait' } });
    await hasText(page, '.chat-activity', '正在等画面变化');
    await page.clock.fastForward(950);
    assert.equal(api.count(), 1);
    const next = page.waitForResponse('**/api/agent/picture');
    await page.clock.fastForward(100);
    await next;
    assert.equal(api.count(), 2);
    api.update({ picture: 9, activity: { kind: 'model' } });
    await hasText(page, '.chat-activity', looking);
    await page.clock.fastForward(3000);
    assert.equal(api.count(), 2);
    assert.equal(await page.locator('.chat-state').evaluate(el => getComputedStyle(el, '::before').animationName), 'none');
    const pause = await page.locator('.chat-task .chat-pause').boundingBox();
    const shot = await page.locator('.chat-shot').boundingBox();
    if (page.viewportSize().width === 390) assert(pause.y + pause.height <= shot.y);
    await page.locator('.chat-input').focus();
    await page.evaluate(() => {
        Object.defineProperties(visualViewport, { height: { value: 320 }, offsetTop: { value: 48 } });
        visualViewport.dispatchEvent(new Event('resize'));
    });
    await page.clock.runFor(100);
    const input = await page.locator('.chat-input').boundingBox();
    assert(input.y >= 48 && input.y + input.height <= 368);
    api.update({ steps: Array.from({ length: 50 }, (_, i) => ({ ...steps[1], number: i + 1 })) });
    await hasText(page, '.chat-time', '50 步');
    await page.locator('.chat-steps summary').evaluate(el => el.click());
    await visible(page, '.chat-steps li:nth-child(50)');
    await page.locator('.chat-scroll').evaluate(el => { el.scrollTop = el.scrollHeight; });
    await page.clock.runFor(100);
    await visible(page, '.chat-shortcuts');
    const lastScreen = await page.locator('.chat-shot img').getAttribute('src');
    api.update({ summary, pictures: [{ number: 1, caption: '列车', width: 800, height: 450 }], placements: [[summary.length, 1]] });
    await page.locator('.chat-shortcuts .chat-stop').evaluate(el => el.click());
    await visible(page, '[data-state=stopped] .chat-shot img');
    assert.equal(await page.locator('.chat-shot img').getAttribute('src'), lastScreen);
    assert.equal(await page.locator('.chat-pictures').count(), 0);
    assert(await page.locator('.chat-caption').isHidden());
    await page.locator('.chat-input').fill('再来一次');
    await page.locator('.chat-input').press('Enter');
    await visible(page, '[data-state=running]');
    assert.equal(await page.locator('.chat-shot').count(), 0);
    await fit(page);
}

async function pageExamples(page, api, base) {
    const texts = {
        zh: ['查一下北京明天的天气', '把豆瓣电影 Top250 的前 10 名整理成表格', '查一下故宫有多少年历史'],
        en: ["Look up tomorrow's weather in London", 'Put the first 10 films of the IMDb Top 250 in a table', 'Find the latest VS Code release on GitHub'],
    };
    api.config(false);
    await page.goto(base + '/ai');
    const lang = await page.evaluate(() => navigator.language.split('-')[0]);
    const buttons = page.locator('.chat-examples > button');
    for (const configured of [false, true]) {
        if (configured) api.config(true);
        const rows = configured ? buttons : page.locator('.chat-example');
        await rows.first().waitFor();
        assert.deepEqual(await rows.allTextContents(), texts[lang]);
        await fit(page);
        assert(await rows.evaluateAll(items => {
            const scroll = document.querySelector('.chat-scroll').getBoundingClientRect();
            const heading = document.querySelector('.chat-examples h2').getBoundingClientRect();
            return heading.height > 0 && heading.top >= Math.max(0, scroll.top)
                && items[0].getBoundingClientRect().bottom <= Math.min(innerHeight, scroll.bottom)
                && items.every(el => el.offsetHeight >= 44 && el.scrollWidth <= el.clientWidth + 1 && el.scrollHeight <= el.clientHeight + 1);
        }));
        if (lang === 'en') assert((await rows.nth(1).boundingBox()).height > 44);
        for (const next of [lang === 'zh' ? 'en' : 'zh', lang]) {
            await page.evaluate(newValue => window.dispatchEvent(new StorageEvent('storage', { key: 'ivnc.lang', newValue })), next);
            assert.deepEqual(await rows.allTextContents(), texts[next]);
        }
        if (!configured) {
            await rows.nth(1).tap();
            assert.deepEqual(api.messages, []);
        }
    }
    for (const [i, text] of texts[lang].entries()) {
        if (i) {
            api.update(finish);
            await visible(page, '[data-state=done]');
            await menu(page);
            await page.locator('#new-talk').click();
        }
        await buttons.nth(i).tap();
        await visible(page, '[data-state=running]');
        assert.equal(api.messages.length, i + 1);
        assert.deepEqual(api.messages[i], { id: 'agent-' + (i + 1), type: 'start', text, utc_offset: 480, zone: 'Asia/Shanghai' });
    }
}

async function firstScreen(page, api, base, label) {
    api.config(false);
    api.hold();
    const socket = page.waitForEvent('websocket');
    await page.goto(base + '/ai');
    await socket;
    await page.waitForTimeout(50);
    assert.equal(await page.locator('.chat-examples').count(), 0);
    assert.equal(await page.locator('.chat-settings').count(), 0);
    await page.evaluate(() => { window.firstScreenMarker = true; });
    api.release();
    await visible(page, '.chat-examples[data-mode=setup] .chat-settings');
    const en = await page.evaluate(() => document.documentElement.lang === 'en');
    const input = page.locator('.chat-input'), action = page.locator('.chat-setup .chat-settings');
    assert.equal(await page.locator('.chat-examples h2').textContent(), en ? 'What should I do on the desktop?' : '要我在桌面上做什么？');
    assert.equal(await page.locator('.chat-setup p').textContent(), en ? 'One step left: set up an AI model' : '还差一步：配置 AI 模型');
    assert.equal(await action.textContent(), en ? 'Set up model' : '配置模型');
    assert.equal(await page.locator('.chat-examples > button').count(), 0);
    assert.equal(await page.locator('.chat-example').count(), 3);
    assert.equal(await page.locator('.chat-examples').evaluate(el => el.childElementCount), 5);
    assert.equal(await action.evaluate(el => el.tagName), 'A');
    assert.equal(await action.getAttribute('href'), '/console#agent');
    assert.equal(await action.getAttribute('target'), '_blank');
    assert.match(await action.getAttribute('rel'), /noopener/);
    const style = await action.evaluate(el => ({ backgroundColor: getComputedStyle(el).backgroundColor }));
    assert.notEqual(style.backgroundColor, 'rgba(0, 0, 0, 0)');
    assert.notEqual(style.backgroundColor, 'transparent');
    const actionBox = await action.boundingBox();
    assert(actionBox.height >= 44);
    assert(actionBox.y >= 0 && actionBox.y + actionBox.height <= page.viewportSize().height);
    await fit(page);
    if (page.context().browser().browserType().name() === 'chromium') {
        await page.screenshot({ path: path.join(shots, label + '.png'), animations: 'disabled', scale: 'css' });
    }

    const measure = () => page.evaluate(() => {
        const examples = document.querySelector('.chat-examples');
        const setup = document.querySelector('.chat-setup');
        return {
            heading: examples.querySelector('h2').getBoundingClientRect().y,
            setup: setup?.getBoundingClientRect().height || 0,
            gap: parseFloat(getComputedStyle(examples).rowGap) || 0,
            rows: [...examples.querySelectorAll('.chat-example, .chat-examples > button')].map(row => {
                const box = row.getBoundingClientRect();
                return { y: box.y, height: box.height };
            }),
        };
    });
    const before = await measure();
    await page.locator('#desktop').evaluate(el => el.focus());
    api.config(true);
    await page.locator('.chat-examples[data-mode=configured] > button').first().waitFor();
    const after = await measure();
    assert(Math.abs(before.heading - after.heading) <= 8);
    assert.equal(before.rows.length, after.rows.length);
    const removed = before.setup + before.gap;
    for (const [index, row] of before.rows.entries()) {
        assert(Math.abs(row.y - removed - after.rows[index].y) <= 8, JSON.stringify({ before, after, index }));
        assert(Math.abs(row.height - after.rows[index].height) <= 1, JSON.stringify({ before, after, index }));
    }
    assert.equal(await page.evaluate(() => document.activeElement.id), 'desktop');

    const draft = en ? 'Keep this draft' : '保留这份草稿';
    await input.fill(draft);
    api.config(false);
    await visible(page, '.chat-examples[data-mode=setup] .chat-settings');
    assert(await input.isHidden());
    assert.equal(await input.inputValue(), draft);
    await page.evaluate(() => document.activeElement?.blur());
    api.config(true);
    await page.locator('.chat-examples[data-mode=configured] > button').first().waitFor();
    assert(await input.isVisible());
    assert.equal(await input.inputValue(), draft);
    assert.equal(await input.evaluate(el => el === document.activeElement), page.viewportSize().width === 1280);

    api.config(false);
    await visible(page, '.chat-examples[data-mode=setup] .chat-settings');
    await choose(page, 0);
    await hasText(page, '.chat-said', first);
    assert.equal(await page.locator('.chat-setup').count(), 0);
    await visible(page, '.chat-setup-composer .chat-settings');
    assert(await input.isHidden());
    assert((await page.locator('.chat-setup-composer .chat-settings').boundingBox()).height >= 44);
    await fit(page);
    api.config(true);
    await visible(page, '.chat-input');
    await hasText(page, '.chat-said', first);
    api.config(false);
    await visible(page, '.chat-setup-composer .chat-settings');
    await hasText(page, '.chat-said', first);
    assert(await page.evaluate(() => window.firstScreenMarker));
}

async function sendPictures(page, api, base, label) {
    const input = page.locator('.chat-input'), thumbs = page.locator('.chat-chosen-image');
    const shot = name => page.context().browser().browserType().name() === 'chromium'
        && page.screenshot({ path: path.join(shots, label + '-' + name + '.png'), animations: 'disabled', scale: 'css' });
    const make = (width, height, type = 'image/png') => page.evaluate(async ([width, height, type]) => {
        const canvas = document.createElement('canvas');
        canvas.width = width;
        canvas.height = height;
        const c = canvas.getContext('2d');
        c.fillStyle = '#36566d';
        c.fillRect(0, 0, width, height / 2);
        return canvas.toDataURL(type).split(',')[1];
    }, [width, height, type]);
    const file = async (name, ...size) => ({ name, mimeType: 'image/png', buffer: Buffer.from(await make(...size), 'base64') });
    // Chromium and WebKit both build the event from a real DataTransfer.
    const give = (kind, files, text) => page.evaluate(([kind, files, text]) => {
        const data = new DataTransfer();
        for (const { name, body } of files) {
            data.items.add(new File([Uint8Array.from(atob(body), c => c.charCodeAt(0))], name, { type: 'image/png' }));
        }
        if (text) data.setData('text/plain', text);
        const event = kind === 'paste' ? new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true })
            : new DragEvent(kind, { dataTransfer: data, bubbles: true, cancelable: true });
        document.querySelector(kind === 'paste' ? '.chat-input' : '.chat-scroll').dispatchEvent(event);
        return event.defaultPrevented;
    }, [kind, files, text]);
    await page.goto(base + '/ai');
    await ready(page);
    const attach = page.getByRole('button', { name: '添加图片' });
    const chooser = page.waitForEvent('filechooser');
    await attach.click();
    await (await chooser).setFiles([await file('big.png', 3000, 1500), await file('small.png', 120, 90)]);
    await thumbs.nth(1).waitFor();
    await fit(page);
    await shot('chosen');
    await input.press('Enter');
    await hasText(page, '.chat-error', '请写一句');
    assert.equal(api.uploads.length, 0);

    const body = await make(200, 100);
    assert(await give('paste', [{ name: 'a.png', body }]));
    await thumbs.nth(2).waitFor();
    // Copied cells carry their text and a picture of it: the text wins.
    assert(!await give('paste', [{ name: 'a.png', body }], 'cells'));
    assert(await give('dragover', [{ name: 'b.png', body }]));
    assert(await give('drop', [{ name: 'b.png', body }, { name: 'c.png', body }]));
    await hasText(page, '.chat-error', '最多 4 张');
    assert.equal(await thumbs.count(), 4);
    await page.getByRole('button', { name: '移除图片' }).nth(3).click();
    await page.getByRole('button', { name: '移除图片' }).nth(2).click();
    assert.equal(await thumbs.count(), 2);

    // The draft keeps its pictures, and another conversation does not get them.
    await choose(page, 0);
    await hasText(page, '.chat-answer', 'G102');
    assert.equal(await thumbs.count(), 0);
    await page.goBack();
    await thumbs.nth(1).waitFor();
    await input.fill('这是什么？');
    api.failUpload();
    await input.press('Enter');
    await hasText(page, '.chat-error', '无法读取');
    assert.equal(await input.inputValue(), '这是什么？');
    assert.equal(await thumbs.count(), 2);
    const before = api.uploads.length;
    await input.press('Enter');
    await page.waitForURL('**/ai#4');
    const sent = api.messages.at(-1);
    assert.equal(sent.type, 'start');
    assert.equal(sent.images.length, 2);
    assert.equal(api.uploads.length, before + 2);
    const sizes = await page.evaluate(async files => Promise.all(files.map(async file => {
        const bytes = Uint8Array.from(atob(file), c => c.charCodeAt(0));
        const image = await createImageBitmap(new Blob([bytes], { type: 'image/jpeg' }));
        const canvas = document.createElement('canvas');
        canvas.width = image.width;
        canvas.height = image.height;
        const c = canvas.getContext('2d');
        c.drawImage(image, 0, 0);
        return [image.width, image.height, c.getImageData(5, image.height - 5, 1, 1).data[0]];
    })), api.uploads.slice(before).map(file => file.toString('base64')));
    assert.deepEqual(sizes.map(([w, h]) => w + 'x' + h).sort(), ['120x90', '1600x800']);
    // Transparent areas become white, not black.
    for (const [, , red] of sizes) assert(red > 245, String(red));
    for (const file of api.uploads.slice(before)) assert.equal(file.readUInt16BE(0), 0xffd8);
    assert.equal(await thumbs.count(), 0);
    await page.waitForFunction(() => [...document.querySelectorAll('.chat-said .chat-images img')].filter(i => i.naturalWidth).length === 2);
    await fit(page);
    await shot('sent');
    await page.locator('.chat-said .chat-enlarge').first().click();
    await visible(page, 'dialog[open] img[alt=你发的图片]');
    await page.keyboard.press('Escape');

    api.update({ state: 'paused', reason: 'question', question });
    await hasText(page, '.chat-question', question);
    assert(await give('paste', [{ name: 'a.png', body }]));
    await thumbs.first().waitFor();
    await input.fill('看这张');
    await input.press('Enter');
    await visible(page, '.chat-additions .chat-said img');
    assert.equal(api.messages.at(-1).type, 'say');
    assert.equal(api.messages.at(-1).images.length, 1);
    assert.equal(await page.locator('.chat-additions .chat-images img').count(), 1);
    // A plain message carries no picture field.
    await input.fill('好的');
    await input.press('Enter');
    await page.waitForFunction(() => document.querySelectorAll('.chat-additions > .chat-said').length === 2);
    assert(!('images' in api.messages.at(-1)));
    await page.goto(base + '/');
    await page.locator('#agent-toggle').click();
    await visible(page, '.agent-sidebar .chat-attach');
    assert(await page.evaluate(body => {
        const data = new DataTransfer();
        data.items.add(new File([Uint8Array.from(atob(body), c => c.charCodeAt(0))], 'a.png', { type: 'image/png' }));
        const event = new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true });
        document.querySelector('.agent-sidebar .chat-input').dispatchEvent(event);
        return event.defaultPrevented;
    }, body));
    await visible(page, '.agent-sidebar .chat-chosen-image');
    await shot('sidebar');
}

async function entryPoints(page, api, base) {
    api.config(false);
    await page.goto(base + '/auth/login?next=%2Fai#3');
    await page.waitForURL('**/ai#3');
    await visible(page, '.chat-settings');
    assert(!await page.locator('.chat-input').isVisible());
    assert.equal(await page.locator('.chat-settings').getAttribute('href'), '/console#agent');
    await page.goto(base + '/console#agent');
    await visible(page, '#section-agent.active');
    const popup = page.context().waitForEvent('page');
    await page.locator('#nav-ai').click();
    const chat = await popup;
    await chat.waitForURL('**/ai');
    await visible(chat, '.chat-settings');
    await chat.keyboard.press('Tab');
    assert.equal(await chat.evaluate(() => document.activeElement.id), 'skip');
    assert.notEqual(await chat.locator('#skip').evaluate(el => getComputedStyle(el).outlineStyle), 'none');
    await chat.keyboard.press('Enter');
    assert.equal(await chat.evaluate(() => document.activeElement.id), 'title');
    await chat.locator('#title').evaluate(el => el.blur());
    api.config(true);
    await ready(chat);
    assert.equal(await chat.locator('h1').textContent(), 'New conversation');
    assert.equal(await chat.locator('.chat-input').evaluate(el => el === document.activeElement), chat.viewportSize().width === 1280);
    await chat.locator('.chat-examples button').last().click();
    await chat.waitForURL('**/ai#4');
    await chat.close();
    for (const id of ['old', 'unknown', 'form']) {
        await page.goto(base + '/?app=' + id);
        await page.waitForFunction(() => window.client?.state().task);
        assert.equal(await page.evaluate(() => streams.activeId()), id === 'form' ? 'form' : null);
    }
    await page.evaluate(() => {
        chat.destroy();
        window.chat = mount();
        chat.select(4);
    });
    await visible(page, '#host .chat-task[data-state=running]');
    await page.evaluate(() => chat.destroy());
    assert.equal(await page.locator('#host .agent-chat').count(), 0);
    await page.locator('#agent-toggle').click();
    const [linked] = await Promise.all([
        page.context().waitForEvent('page', { timeout: 5000 }),
        page.getByRole('button', { name: 'Open as page' }).click(),
    ]);
    await linked.waitForURL('**/ai#4');
    await visible(linked, '.chat-task[data-state=running]');
    await fit(linked);
}
