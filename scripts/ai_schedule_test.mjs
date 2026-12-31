import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../web/ivnc/', import.meta.url));
const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { createServer } = require('vite'), engines = require('playwright'), { WebSocketServer } = require('ws');
const day = { kind: 'daily', time: '08:00', weekdays: [1, 2, 3, 4, 5, 6, 7] };
const at = Date.UTC(2028, 0, 3, 0);
const makeTask = (id, extra) => ({
    id, conversation: id, request: 'Read my inbox', summary: 'One new email', state: 'done', steps: [],
    started_at: at, ended_at: at + 30000, elapsed_running: 30, target: { app: 'browser' }, ...extra,
});

function fixture() {
    const sockets = new Set(), writes = [], schedules = [], seen = [];
    const tasks = [makeTask(1, { start_app: 'mail' })];
    let failure;
    function broadcast() {
        for (const ws of sockets) ws.send(JSON.stringify({ type: 'schedules' }));
    }
    function connect(ws) {
        sockets.add(ws);
        ws.on('close', () => sockets.delete(ws));
        ws.on('error', () => {});
        ws.on('message', raw => {
            const request = JSON.parse(raw);
            if (request.type === 'seen') {
                seen.push(request.task);
                broadcast();
            }
            ws.send(JSON.stringify({ type: 'reply', id: request.id, ok: true }));
        });
        ws.send(JSON.stringify({ type: 'snapshot', task: null, configured: true }));
    }
    async function api(req, res) {
        const json = (body, code = 200) => {
            res.writeHead(code, { 'content-type': 'application/json', 'cache-control': 'no-store' });
            res.end(JSON.stringify(body));
        };
        const url = new URL(req.url, 'http://localhost');
        if (url.pathname === '/auth/session') return json({ enabled: true, authenticated: true, kind: 'session', csrf: 'token' });
        const [, , , route, id, run] = url.pathname.split('/');
        if (route === 'conversations') {
            if (id) return json({ tasks: tasks.filter(t => t.conversation === +id) });
            return json({
                enabled_schedules: schedules.filter(s => s.enabled).length,
                conversations: tasks.map(task => ({
                    id: task.id, time: task.ended_at, state: task.state, title: task.request, task_count: 1,
                    schedule: task.schedule?.id, unread: !!task.schedule && !seen.includes(task.id),
                })),
            });
        }
        if (route !== 'schedules') return json({}, 404);
        if (req.method === 'GET') {
            if (url.searchParams.has('rule')) return json({ next_run: at });
            return json({ schedules, apps: [{ id: 'mail', name: 'Mail' }] });
        }
        assert.equal(req.headers['x-ivnc-csrf'], 'token');
        let raw = '';
        for await (const chunk of req) raw += chunk;
        const body = raw && JSON.parse(raw);
        writes.push({ method: req.method, id, run, body });
        if (failure) {
            const code = failure;
            failure = null;
            return json({ code }, 409);
        }
        const schedule = schedules.find(s => s.id === id);
        if (run) return json({ conversation: schedule.conversation });
        if (req.method === 'DELETE') schedules.splice(schedules.indexOf(schedule), 1);
        else if (req.method === 'PUT') Object.assign(schedule, body);
        else schedules.push({ ...body, id: String(schedules.length + 1), enabled: true, next_run: at });
        broadcast();
        json({ ok: true });
    }
    function answer() {
        const s = schedules[0];
        Object.assign(s, { zone: 'America/New_York', conversation: 2, last_run: { status: 'done', at } });
        tasks.push(makeTask(2, { schedule: { id: s.id, rule: s.rule } }));
        broadcast();
    }
    return { connect, api, schedules, writes, seen, answer, broadcast, fail: code => { failure = code; } };
}

const visible = (page, selector) => page.locator(selector).first().waitFor({ state: 'visible' });
const fit = async page => assert(await page.evaluate(() => [...document.querySelectorAll('main, #schedules, .schedule-row, #schedules form')]
    .every(el => el.scrollWidth <= el.clientWidth + 1)));
const field = (page, name) => page.locator(`#schedules [name="${name}"]`);
const button = (page, name) => page.getByRole('button', { name, exact: true });

async function rules(page, api, base) {
    await page.goto(base + '/ai#1');
    await visible(page, '.chat-schedule');
    await page.locator('.chat-schedule').press('Enter');
    await visible(page, '#schedules form');
    assert.equal(await field(page, 'text').inputValue(), 'Read my inbox');
    assert.equal(await field(page, 'app').inputValue(), 'mail');
    await page.getByText(/下次运行 · .*08:00/).waitFor();
    assert.equal(await page.locator('.schedule-zone').count(), 0);
    const save = button(page, '保存');
    api.fail('schedule_limit');
    await save.click();
    await page.getByText(/最多可以创建 20/).waitFor();
    assert.equal(await field(page, 'text').inputValue(), 'Read my inbox');
    await save.click();
    await visible(page, '.schedule-row');
    assert.deepEqual(api.writes.at(-1).body, { text: 'Read my inbox', rule: day, zone: 'Asia/Shanghai', app: 'mail' });
    await page.getByText('每天 08:00', { exact: true }).waitFor();
    await page.locator('#open-schedules span').getByText('1').waitFor();
    await page.goBack();
    await page.waitForURL('**/ai#1');
    await page.locator('#open-schedules').press('Enter');
    await page.waitForURL('**/ai#schedules');
    for (const [kind, rule, label] of [
        ['once', { kind: 'once', date: '2028-01-03', time: '20:00' }, '1月3日 20:00，仅一次'],
        ['work', { kind: 'daily', time: '09:30', weekdays: [1, 2, 3, 4, 5] }, '工作日 09:30'],
        ['weekly', { kind: 'daily', time: '12:15', weekdays: [2, 6] }, '周二、周六 12:15'],
        ['hourly', { kind: 'hourly', hours: 2, minute: 12, window: [22, 6] }, '每 2 小时'],
    ]) {
        await button(page, '编辑').click();
        await field(page, 'kind').selectOption(kind);
        if (kind === 'once') await field(page, 'date').fill(rule.date);
        if (kind === 'weekly') {
            for (const box of await field(page, 'weekday').all()) await box.uncheck();
            await save.click();
            await page.locator('.schedule-error').getByText(/至少选一天/).waitFor();
            for (const d of rule.weekdays) await field(page, 'weekday').nth(d - 1).check();
        }
        if (kind === 'hourly') {
            await field(page, 'minute').fill('12');
            await field(page, 'limit').check();
            await field(page, 'start').selectOption('22');
            await field(page, 'end').selectOption('6');
        } else await field(page, 'time').fill(rule.time);
        await fit(page);
        await save.click();
        await page.locator('.schedule-when').getByText(label).waitFor();
        assert.deepEqual(api.writes.at(-1).body.rule, rule);
    }
    await page.getByRole('switch').press('Space');
    await visible(page, '[role=switch][aria-checked=false]');
    assert.deepEqual(api.writes.at(-1).body, { enabled: false });
    await page.locator('#open-schedules span').getByText('0').waitFor();
    api.fail('task_running');
    await button(page, '现在运行').click();
    await page.getByText('已有另一个任务正在运行').waitFor();
    api.answer();
    await page.getByText(/America\/New_York/).waitFor();
    await visible(page, '.ai-unread');
    const peer = await page.context().newPage();
    await peer.goto(base + '/ai');
    await visible(peer, '.ai-unread');
    await peer.locator('.ai-unread b').click();
    await visible(peer, '.chat-scheduled');
    assert.equal(await peer.locator('.chat-schedule').count(), 0);
    await page.locator('.ai-unread').waitFor({ state: 'detached' });
    assert.deepEqual(api.seen, [2]);
    await peer.locator('.chat-scheduled').click();
    await visible(peer, '.schedule-highlight');
    await peer.close();
    await page.bringToFront();
    await page.locator('.schedule-summary').click();
    await page.waitForURL('**/ai#2');
    await page.goBack();
    await button(page, '现在运行').click();
    await page.waitForURL('**/ai#2');
    await page.goBack();
    await button(page, '删除').click();
    assert.equal(api.schedules.length, 1);
    await button(page, '确认删除').click();
    await page.getByText('还没有定时任务').waitFor();
}

async function onceDate(page, api, base) {
    await page.clock.setFixedTime(new Date('2027-12-31T12:59:00Z'));
    api.schedules.push({ id: '1', text: 'Inbox', zone: 'America/New_York', rule: day, enabled: true, next_run: at });
    await page.goto(base + '/ai#schedules/new');
    await field(page, 'kind').selectOption('once');
    assert.equal(await field(page, 'date').inputValue(), '2028-01-01');
    await button(page, 'Cancel').click();
    await button(page, 'Edit').click();
    await field(page, 'kind').selectOption('once');
    assert.equal(await field(page, 'date').inputValue(), '2027-12-31');
    await field(page, 'date').fill('2028-01-03');
    await button(page, 'Save').click();
    await button(page, 'Edit').click();
    assert.equal(await field(page, 'date').inputValue(), '2028-01-03');
}

async function phone(page, api, base) {
    const checkLeft = async name => assert(await field(page, name).first().evaluate(input => {
        const box = input.getBoundingClientRect();
        return box.width > 0 && Math.abs(box.left - input.form.getBoundingClientRect().left) < 1;
    }), name);
    await page.goto(base + '/ai');
    await page.locator('#open-list').click();
    await page.locator('#open-schedules').click();
    await page.getByText('No scheduled tasks yet').waitFor();
    await button(page, '＋ New scheduled task').click();
    await visible(page, '#schedules form');
    assert.equal(await field(page, 'app').inputValue(), '');
    await field(page, 'text').fill('Read my email ' + 'a'.repeat(450));
    await field(page, 'kind').selectOption('hourly');
    await checkLeft('limit');
    await field(page, 'hours').fill('3');
    await page.getByText(/Next run ·/).waitFor();
    await fit(page);
    page.once('dialog', dialog => dialog.dismiss());
    await page.goBack();
    await page.waitForURL('**/ai#schedules/new');
    assert.equal(await field(page, 'hours').inputValue(), '3');
    await button(page, 'Save').click();
    await page.getByText('Every 3 hours').waitFor();
    await fit(page);
    assert.equal(api.schedules[0].rule.window, null);
    for (const [last, expected] of [
        [{ status: 'missed_offline' }, 'Missed because iVnc was offline'],
        [{ status: 'attention', detail: 'Which folder?' }, 'Needs your attention · Which folder?'],
    ]) {
        api.schedules[0].last_run = last;
        api.broadcast();
        await page.getByText(expected).waitFor();
    }
    await button(page, 'Edit').click();
    await field(page, 'kind').selectOption('weekly');
    await checkLeft('weekday');
    await fit(page);
    await button(page, 'Cancel').click();
    await visible(page, '.schedule-row');
}

test('Scheduled AI tasks', async t => {
    const work = mkdtempSync(path.join(tmpdir(), 'ivnc-schedules-'));
    const sockets = new WebSocketServer({ noServer: true });
    let api;
    const server = await createServer({
        configFile: false, root, cacheDir: work, logLevel: 'error', optimizeDeps: { noDiscovery: true },
        server: { host: '127.0.0.1', port: 0, hmr: false },
        plugins: [{ name: 'schedule-fixture', configureServer(server) {
            server.middlewares.use((req, res, next) => {
                if (req.url.startsWith('/api/') || req.url === '/auth/session') return api.api(req, res);
                if (req.url === '/ai') req.url = '/ai.html';
                next();
            });
        } }],
    });
    try {
        server.httpServer.on('upgrade', (req, socket, head) => {
            if (req.url === '/api/agent/ws') sockets.handleUpgrade(req, socket, head, ws => api.connect(ws));
        });
        await server.listen();
        const base = 'http://127.0.0.1:' + server.httpServer.address().port;
        for (const name of (process.env.BROWSERS || 'chromium,webkit').split(',')) {
            const browser = await engines[name].launch({ executablePath: name === 'chromium' ? process.env.CHROME_BIN : undefined });
            try {
                for (const [scenario, locale, width] of [[rules, 'zh-CN', 1120], [onceDate, 'en-US', 1120], [phone, 'en-US', 360]]) {
                    await t.test(name + ' ' + scenario.name, async () => {
                        api = fixture();
                        const context = await browser.newContext({ locale, timezoneId: 'Asia/Shanghai', viewport: { width, height: 760 },
                            hasTouch: width < 400, isMobile: width < 400 });
                        context.setDefaultTimeout(4000);
                        const errors = [];
                        context.on('page', page => page.on('pageerror', e => errors.push(e.message)));
                        try {
                            await scenario(await context.newPage(), api, base);
                            assert.deepEqual(errors, []);
                        } finally {
                            if (errors.length) t.diagnostic(errors.join('\n'));
                            await context.close();
                        }
                    });
                }
            } finally { await browser.close(); }
        }
    } finally {
        sockets.close();
        await server.close();
        rmSync(work, { recursive: true, force: true });
    }
});
