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
const at = Date.UTC(2026, 0, 4, 9);
const key = 'ivnc_mcp_' + 'a'.repeat(43);
const next = 'ivnc_mcp_' + 'b'.repeat(43);

function fixture() {
    const sockets = new Set(), assistants = [], calls = [];
    const apps = [{ id: 'mail', name: 'Mail' }, { id: 'pay', name: 'Payments' }];
    const task = { id: 23, conversation: 23, request: 'Read my inbox', summary: 'One email', state: 'done', steps: [],
        assistant: { id: 'a', name: 'Claude' }, started_at: at, ended_at: at + 1000, elapsed_running: 1, target: { app: 'mail' } };
    const broadcast = () => {
        for (const ws of sockets) ws.send(JSON.stringify({ type: 'assistants' }));
    };
    function connect(ws) {
        sockets.add(ws);
        ws.on('close', () => sockets.delete(ws));
        ws.on('error', () => {});
        ws.send(JSON.stringify({ type: 'snapshot', task: null, configured: true }));
    }
    function log() {
        assistants[0].last_used = at;
        calls.push({ time: at, assistant_id: 'a', name: 'Claude', tool: 'start_task',
            task_id: task.id, app: 'Mail', text: task.request, result: 'ok' },
        { time: at, assistant_id: 'a', name: 'Claude', tool: 'start_task', app: 'Payments', result: 'app_not_allowed' });
        broadcast();
    }
    async function api(req, res) {
        const json = (body, code = 200) => {
            res.writeHead(code, { 'content-type': 'application/json', 'cache-control': 'no-store' });
            res.end(JSON.stringify(body));
        };
        if (req.url === '/auth/session') return json({ enabled: true, authenticated: true, kind: 'session', csrf: 'token' });
        const [, , , route, id, action] = req.url.split('/');
        if (route === 'conversations') {
            if (id) return json({ tasks: [task] });
            return json({ conversations: [{ id: task.id, title: task.request, state: task.state,
                time: task.ended_at, task_count: 1, assistant: task.assistant }] });
        }
        if (route !== 'assistants') return json({}, 404);
        if (req.method === 'GET') return json({ assistants, calls, apps });
        assert.equal(req.headers['x-ivnc-csrf'], 'token');
        let raw = '';
        for await (const chunk of req) raw += chunk;
        const body = raw && JSON.parse(raw);
        let assistant = assistants.find(a => a.id === id);
        if (req.method === 'DELETE') assistants.splice(assistants.indexOf(assistant), 1);
        else if (req.method === 'PUT') Object.assign(assistant, body);
        else if (!action) {
            assistant = { ...body, id: 'a', enabled: true };
            assistants.push(assistant);
        } else assert.equal(action, 'key');
        broadcast();
        json({ assistant, key: req.method === 'POST' ? action ? next : key : undefined });
    }
    return { api, connect, assistants, apps, log };
}

const button = (page, name) => page.getByRole('button', { name, exact: true });
const fit = async page => assert(await page.evaluate(() =>
    [...document.querySelectorAll('main, #assistants, .schedule-row, .assistant-key, #assistants form, .assistant-call')]
        .every(el => el.scrollWidth <= el.clientWidth + 1)));

async function manage(page, api, base) {
    await page.addInitScript(() => {
        Object.defineProperty(navigator, 'clipboard', { value: undefined });
        const setData = DataTransfer.prototype.setData;
        DataTransfer.prototype.setData = function (format, value) {
            if (format === 'text/plain') window.copied = value;
            return setData.call(this, format, value);
        };
    });
    await page.goto(base + '/ai');
    await button(page, '连接其他 AI 助手').press('Enter');
    await page.getByText('让 Claude Code、Codex 等助手把事情交给 iVnc 做，做完把结果告诉它们。').waitFor();
    await button(page, '＋ 新建助手').press('Enter');
    const name = page.getByRole('textbox', { name: '名称' });
    await name.fill('  Claude  ');
    await page.getByText('助手可以用你在这些应用里登录的账号。不要勾选银行和支付应用。').waitFor();
    assert.equal(await page.locator('#assistants input:checked').count(), 0);
    page.once('dialog', dialog => dialog.dismiss());
    await page.goBack();
    await page.waitForURL('**/ai#assistants/new');
    await button(page, '保存').click();
    await page.getByText(/密钥只显示这一次/).waitFor();
    assert.equal(api.assistants[0].name, 'Claude');
    assert.deepEqual(api.assistants[0].apps, []);
    const url = base + '/mcp';
    await page.getByText(key, { exact: true }).waitFor();
    await page.getByText(url, { exact: true }).waitFor();
    for (const [client, file, value] of [
        ['Claude Code', '', `claude mcp add --transport http ivnc ${url} --header "Authorization: Bearer ${key}"`],
        ['Codex', '~/.codex/config.toml', `[mcp_servers.ivnc]\nurl = "${url}"\nhttp_headers = { Authorization = "Bearer ${key}" }`],
        ['Cursor', '~/.cursor/mcp.json', `{"mcpServers":{"ivnc":{"url":"${url}","headers":{"Authorization":"Bearer ${key}"}}}}`],
        ['VS Code', '.vscode/mcp.json', `{"servers":{"ivnc":{"type":"http","url":"${url}","headers":{"Authorization":"Bearer ${key}"}}}}`],
        ['Gemini CLI', '~/.gemini/settings.json', `{"mcpServers":{"ivnc":{"httpUrl":"${url}","headers":{"Authorization":"Bearer ${key}"}}}}`],
        ['其他', '', `${url}\nAuthorization: Bearer ${key}`],
    ]) {
        await page.getByRole('combobox').selectOption(client);
        if (file) await page.getByText(file, { exact: true }).waitFor();
        assert.equal(await page.locator('.assistant-config').textContent(), value);
        await button(page, '复制').press('Enter');
        assert.equal(await page.evaluate(() => window.copied), value);
    }
    await page.locator('#open-schedules').click();
    await page.waitForURL('**/ai#schedules');
    assert(!(await page.locator('body').textContent()).includes(key));
    await page.goBack();
    await button(page, '编辑').click();
    await name.fill('Codex');
    await page.getByLabel('Mail', { exact: true }).check();
    await button(page, '保存').click();
    await page.locator('.schedule-when').getByText('Mail').waitFor();
    assert.deepEqual(api.assistants[0].apps, ['mail']);
    await page.getByRole('switch').press('Space');
    await page.locator('[role=switch][aria-checked=false]').waitFor();
    assert.equal(api.assistants[0].enabled, false);
    await button(page, '换新密钥').click();
    assert.equal(await page.locator('.assistant-key').count(), 0);
    await button(page, '确认换新密钥').click();
    await page.getByText(next, { exact: true }).waitFor();
    api.log();
    await page.getByText('最近调用').waitFor();
    await page.getByText(/上次使用/).waitFor();
    const log = await page.locator('.assistant-call').allTextContents();
    assert(log[0].includes('Claude') && log[0].includes('Read my inbox') && log[0].includes('成功'));
    assert(log[1].includes('未获准使用这个应用'));
    assert(!log.join('').includes('start_task') && !log.join('').includes('app_not_allowed'));
    await page.getByText('查看对话').click();
    await page.waitForURL('**/ai#23');
    await page.locator('span.chat-scheduled').getByText('来自 Claude').waitFor();
    await page.getByRole('button', { name: '来自 Claude · Read my inbox' }).waitFor();
    await page.goBack();
    await button(page, '删除').click();
    assert.equal(api.assistants.length, 1);
    assert(!(await page.locator('body').textContent()).includes(next));
    await button(page, '确认删除').click();
    await page.locator('.schedule-empty').waitFor();
    assert.equal(api.assistants.length, 0);
}

async function phone(page, api, base) {
    await page.goto(base + '/ai');
    await page.locator('#open-list').click();
    await button(page, 'Connect AI assistants').click();
    await button(page, '＋ New assistant').click();
    await page.getByLabel('Name', { exact: true }).fill('A'.repeat(40));
    await page.getByLabel('Mail', { exact: true }).check();
    await fit(page);
    await button(page, 'Save').click();
    await page.getByText(/This key is shown only once/).waitFor();
    await page.getByRole('combobox').selectOption('VS Code');
    await fit(page);
    await button(page, 'Done').click();
    api.log();
    await page.getByText('Recent calls').waitFor();
    await fit(page);
    await page.reload();
    await button(page, 'Edit').waitFor();
    assert(!(await page.locator('body').textContent()).includes(key));
}

async function browserHint(page, api, base, locale) {
    await page.goto(base + '/ai#assistants/new');
    await page.getByLabel('Mail', { exact: true }).waitFor();
    const hint = page.getByText(locale === 'en-US' ? 'Allowing a browser allows every website.'
        : '勾选浏览器，等于允许它打开任何网站。', { exact: true });
    assert.equal(await hint.count(), 0);
    api.apps.push({ id: 'work', name: 'Work', browser: true });
    await page.reload();
    await hint.waitFor();
    assert.equal(await page.locator('#assistants input:checked').count(), 0);
    await fit(page);
}

test('Connect AI assistants', async t => {
    const work = mkdtempSync(path.join(tmpdir(), 'ivnc-assistants-'));
    const sockets = new WebSocketServer({ noServer: true });
    let api;
    const server = await createServer({
        configFile: false, root, cacheDir: work, logLevel: 'error', optimizeDeps: { noDiscovery: true },
        server: { host: '127.0.0.1', port: 0, hmr: false },
        plugins: [{ name: 'assistant-fixture', configureServer(server) {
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
                for (const [scenario, locale, width] of [[manage, 'zh-CN', 1120], [phone, 'en-US', 320],
                    [browserHint, 'zh-CN', 320], [browserHint, 'en-US', 320]]) {
                    await t.test(name + ' ' + scenario.name + ' ' + locale, async () => {
                        api = fixture();
                        const context = await browser.newContext({ locale, timezoneId: 'Asia/Shanghai', viewport: { width, height: 760 },
                            colorScheme: width < 400 ? 'dark' : 'light', hasTouch: width < 400, isMobile: width < 400 });
                        context.setDefaultTimeout(4000);
                        const errors = [];
                        context.on('page', page => page.on('pageerror', e => errors.push(e.message)));
                        try {
                            await scenario(await context.newPage(), api, base, locale);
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
