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
const { encode: encodeQr } = require('uqr');

const TOKEN = '123456:TEST_SECRET_TOKEN_do_not_leak';
const NEW_TOKEN = '123456:REPLACEMENT_SECRET_TOKEN';
const MODEL_PROXY = 'http://127.0.0.1:7890';
const BOT = 'ivnc_test_bot';
const at = Date.UTC(2026, 11, 24, 9);

function stripProxyAuth(proxy) {
    const match = /^([a-z]+:\/\/)(?:[^/@]+@)([^/?#]*)(.*)$/i.exec(proxy || '');
    return match ? { text: match[1] + match[2] + match[3], auth: true } : { text: proxy || '', auth: false };
}

function fixture() {
    const sockets = new Set(), posts = [], puts = [];
    let link = null, connectFailures = [], pairingTtl = 600000, pairingSerial = 0;
    let gets = 0, codes = 0, tests = 0, deletes = 0;
    const task = { id: 23, conversation: 23, request: '查天气', summary: '晴天', state: 'done', steps: [], im: 'telegram',
        started_at: at, ended_at: at + 1000, elapsed_running: 1, target: { app: 'mail' } };
    const broadcast = () => {
        for (const ws of sockets) ws.send(JSON.stringify({ type: 'im' }));
    };
    function connect(ws) {
        sockets.add(ws);
        ws.on('close', () => sockets.delete(ws));
        ws.on('error', () => {});
        ws.send(JSON.stringify({ type: 'snapshot', task: null, configured: true }));
    }
    function makePairing() {
        pairingSerial += 1;
        link.code = `pair_${pairingSerial}_ABC-def`;
        link.expires = Date.now() + pairingTtl;
    }
    function makeConnected(proxy = '') {
        link = { bot_id: 123456, bot_name: BOT, proxy, send_schedules: true, state: 'ok',
            account: { id: 42, name: 'Alex' }, last_message: Date.now() - 60000, expires: 0 };
    }
    function pair() {
        if (!link) throw Error('not waiting for pairing');
        link.account = { id: 42, name: 'Alex' };
        link.state = 'ok';
        link.last_message = Date.now() - 1000;
        link.expires = 0;
        broadcast();
    }
    function publicLink() {
        if (!link) {
            return { linked: false, state: 'off', send_schedules: true, bot_name: null, account_name: null,
                last_message: null, proxy: '', proxy_auth: false };
        }
        const proxy = stripProxyAuth(link.proxy);
        const data = { linked: !!link.account, state: link.state, bot_name: link.bot_name,
            account_name: link.account?.name || null, last_message: link.last_message || null,
            send_schedules: link.send_schedules, proxy: proxy.text, proxy_auth: proxy.auth };
        if (!link.account && link.expires > Date.now()) {
            data.pairing_link = `https://t.me/${BOT}?start=${link.code}`;
            data.expires = link.expires;
        }
        return data;
    }
    async function readBody(req) {
        let raw = '';
        for await (const chunk of req) raw += chunk;
        return raw ? JSON.parse(raw) : {};
    }
    async function api(req, res) {
        const json = (body, code = 200) => {
            res.writeHead(code, { 'content-type': 'application/json', 'cache-control': 'no-store' });
            res.end(JSON.stringify(body));
        };
        const fail = (code, params, status = 400) => json({ error: code, code, ...(params && { params }) }, status);
        const path = new URL(req.url, 'http://fixture.test').pathname;
        if (path === '/auth/session') return json({ enabled: true, authenticated: true, kind: 'session', csrf: 'token' });
        if (path === '/api/agent/config') return json({ api: 'responses', base_url: 'https://model.test/v1', key_set: true,
            model: 'model', mode: 'balanced', proxy: MODEL_PROXY, effort: '', coordinates: 'normalized', max_side: 1024,
            max_steps: 100, max_minutes: 30, instructions: '', configured: true });
        if (path === '/api/agent/conversations') {
            return json({ conversations: [{ id: task.id, title: task.request, state: task.state, time: task.ended_at,
                task_count: 1, im: 'telegram' }], enabled_schedules: 0 });
        }
        if (path === '/api/agent/conversations/23') return json({ id: 23, tasks: [task] });
        if (path === '/api/agent/im' && req.method === 'GET') {
            gets += 1;
            return json({ telegram: publicLink() });
        }
        if (!path.startsWith('/api/agent/im/telegram')) return json({}, 404);
        assert.equal(req.headers['x-ivnc-csrf'], 'token');
        if (path === '/api/agent/im/telegram' && req.method === 'POST') {
            const body = await readBody(req);
            posts.push(body);
            if (connectFailures.length) {
                const failure = connectFailures.shift();
                const status = failure.code === 'im_rate_limited' ? 429
                    : ['im_linked', 'im_webhook', 'im_in_use'].includes(failure.code) ? 409
                    : failure.code === 'im_offline' ? 502
                    : failure.code === 'im_io' ? 500 : 400;
                return fail(failure.code, failure.params, status);
            }
            const botId = Number(String(body.token).split(':', 1)[0]);
            const replacement = !!link?.account && botId === link.bot_id;
            if (link?.account && !replacement) return fail('im_linked', null, 409);
            const previous = link;
            link = { bot_id: botId, bot_name: BOT, proxy: body.proxy || '', send_schedules: previous?.send_schedules ?? true,
                state: replacement ? 'ok' : 'pairing', account: replacement ? previous.account : null,
                last_message: replacement ? previous.last_message : null, expires: 0 };
            if (!replacement) makePairing();
            broadcast();
            return json(publicLink());
        }
        if (!link) return fail('im_unlinked', null, 404);
        if (path === '/api/agent/im/telegram' && req.method === 'PUT') {
            const body = await readBody(req);
            puts.push(body);
            if (typeof body.send_schedules === 'boolean') link.send_schedules = body.send_schedules;
            if (typeof body.proxy === 'string') {
                const current = stripProxyAuth(link.proxy);
                link.proxy = current.auth && current.text === body.proxy ? link.proxy : body.proxy;
            }
            broadcast();
            return json(publicLink());
        }
        if (path === '/api/agent/im/telegram' && req.method === 'DELETE') {
            deletes += 1;
            link = null;
            broadcast();
            return json({ ok: true });
        }
        if (path === '/api/agent/im/telegram/code' && req.method === 'POST') {
            codes += 1;
            makePairing();
            broadcast();
            return json(publicLink());
        }
        if (path === '/api/agent/im/telegram/test' && req.method === 'POST') {
            tests += 1;
            if (!link.account) return fail('im_unlinked', null, 404);
            return json({ queued: true });
        }
        return fail('im_invalid');
    }
    return {
        api, connect, posts, puts, broadcast, pair, makeConnected,
        failConnect: (code, params) => connectFailures.push({ code, params }),
        setPairingTtl: value => { pairingTtl = value; },
        setState(state) { link.state = state; broadcast(); },
        setStoredProxy(value) { link.proxy = value; },
        counts() { return { gets, codes, tests, deletes, pairingSerial }; },
        storedProxy: () => link?.proxy,
        pairingLink: () => `https://t.me/${BOT}?start=${link?.code}`,
    };
}

const button = (page, name) => page.getByRole('button', { name, exact: true });

async function openIm(page, zh = true, mobile = false) {
    await page.goto(page.base + '/ai');
    if (mobile) await page.locator('#open-list').click();
    await button(page, zh ? '在聊天软件里使用' : 'Use in a chat app').press('Enter');
    await page.locator('#im .im-card').waitFor();
}

async function assertInside(page) {
    const bad = await page.evaluate(() => {
        const result = [];
        for (const el of document.querySelectorAll('#im, #im *')) {
            const box = el.getBoundingClientRect();
            if (!box.width || !box.height) continue;
            if (box.left < -1 || box.right > innerWidth + 1) {
                result.push([el.tagName, el.className.baseVal || el.className, Math.round(box.left), Math.round(box.right), innerWidth].join(' '));
            }
        }
        const width = Math.max(document.documentElement.scrollWidth, document.body.scrollWidth);
        if (width > innerWidth + 1) result.push(`document ${width} > ${innerWidth}`);
        return result;
    });
    assert.deepEqual(bad, []);
}

async function assertQr(page, link) {
    const qr = page.locator('.im-qr');
    await qr.waitFor();
    const rendered = await page.evaluate(() => {
        const svg = document.querySelector('.im-qr'), background = document.querySelector('.im-qr-background');
        return {
            width: Number(svg.getAttribute('width')), height: Number(svg.getAttribute('height')),
            background: background.getAttribute('fill'),
            backgroundBox: ['x', 'y', 'width', 'height'].map(name => Number(background.getAttribute(name) || 0)),
            modules: [...document.querySelectorAll('.im-qr-module')].map(node => [
                Number(node.getAttribute('x')), Number(node.getAttribute('y')), Number(node.getAttribute('width')),
            ]),
        };
    });
    assert(rendered.width >= 200 && rendered.height >= 200);
    assert.equal(rendered.background, '#fff');
    assert.deepEqual(rendered.backgroundBox, [0, 0, rendered.width, rendered.height]);
    const matrix = encodeQr(link, { ecc: 'M', border: 0 }).data;
    const quiet = 4, module = Math.ceil(210 / (matrix.length + quiet * 2));
    const expected = [];
    for (const [y, row] of matrix.entries()) {
        for (const [x, black] of row.entries()) if (black) expected.push([(x + quiet) * module, (y + quiet) * module, module]);
    }
    const sort = rows => rows.map(row => row.join(',')).sort();
    assert.deepEqual(sort(rendered.modules), sort(expected));
    const margin = quiet * module;
    assert(rendered.modules.every(([x, y, size]) =>
        x >= margin && y >= margin && x + size <= rendered.width - margin && y + size <= rendered.height - margin),
        'the QR quiet zone is white on all four sides');
}

async function assertTokenSafe(page, consoleText) {
    for (const token of [TOKEN, NEW_TOKEN]) {
        assert(!page.url().includes(token));
        assert(!consoleText.join('\n').includes(token));
        const leaked = await page.evaluate(secret => {
            const storage = storage => {
                const values = [];
                for (let i = 0; i < storage.length; i++) {
                    const key = storage.key(i);
                    values.push(key, storage.getItem(key));
                }
                return values.join('\n');
            };
            return storage(localStorage) + '\n' + storage(sessionStorage) + '\n' + document.body.innerHTML;
        }, token);
        assert(!leaked.includes(token));
    }
}

async function assertTouchTargets(page) {
    const small = await page.evaluate(() => [...document.querySelectorAll('#im button, #im input, #im a')]
        .filter(el => el.getClientRects().length)
        .filter(el => el.getBoundingClientRect().height < 43.5)
        .map(el => `${el.tagName}:${el.textContent || el.name}:${Math.round(el.getBoundingClientRect().height)}`));
    assert.deepEqual(small, []);
}

async function binding(page, api) {
    await openIm(page, true, false);
    await page.getByText('让 Telegram 里绑定的账号操作这里的应用', { exact: false }).waitFor();
    assert.equal(await page.locator('.im-step-botfather p').textContent(),
        '在 Telegram 里打开 @BotFather，发送 /newbot，按提示起名字。');
    await page.getByText('把它给你的 token 粘贴到这里', { exact: true }).waitFor();
    await page.getByText('国内网络需要代理', { exact: true }).waitFor();
    await page.getByText('你的要求、结果和图片会经过 Telegram 的服务器。不要在聊天里发密码。拿到你 Telegram 账号的人就能操作这里的应用。', { exact: true }).waitFor();
    const botfather = page.getByRole('link', { name: '@BotFather' });
    assert.equal(await botfather.getAttribute('href'), 'https://t.me/BotFather');
    assert.equal(await botfather.getAttribute('target'), '_blank');
    assert((await botfather.getAttribute('rel')).includes('noopener'));
    const steps = await page.locator('.im-step').evaluateAll(nodes => nodes.map(node => {
        const box = node.getBoundingClientRect();
        return { x: box.x, bottom: box.bottom };
    }));
    assert.equal(steps.length, 3);
    assert(steps[0].x < steps[1].x && steps[1].x < steps[2].x, 'three steps are side by side at 1440 px');
    assert(steps.every(step => step.bottom <= 900), 'all three steps start on one screen');
    assert.equal(await page.getByLabel('代理', { exact: true }).inputValue(), MODEL_PROXY);
    await assertInside(page);

    const token = page.locator('#im-token');
    await token.pressSequentially(TOKEN);
    assert.equal(await token.getAttribute('type'), 'password');
    assert.equal(await token.getAttribute('autocomplete'), 'off');
    assert.equal(await token.getAttribute('spellcheck'), 'false');
    await button(page, '显示').press('Space');
    assert.equal(await token.getAttribute('type'), 'text');
    await button(page, '隐藏').press('Space');
    assert.equal(await token.getAttribute('type'), 'password');
    const prompted = new Promise(resolve => page.once('dialog', async dialog => {
        const message = dialog.message();
        await dialog.dismiss();
        resolve(message);
    }));
    await page.locator('#open-schedules').click();
    assert.equal(await prompted, '放弃未保存的更改？');
    assert.equal(await page.evaluate(() => location.hash), '#im');
    assert.equal(await page.locator('#im-token').inputValue(), TOKEN, 'cancelling the leave prompt keeps the typed token');
    await button(page, '下一步').press('Enter');
    await page.locator('.im-qr').waitFor();
    assert.equal(api.posts.length, 1);
    assert.equal(api.posts[0].token, TOKEN);
    assert.equal(api.posts[0].proxy, MODEL_PROXY);
    assert.equal(api.posts[0].zone, 'Asia/Shanghai');
    assert(!('remove_webhook' in api.posts[0]));
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'pairing-heading');
    assert.equal(await page.locator('.im-state-pairing').getByText('等待绑定', { exact: true }).count(), 1);
    assert.equal(await token.count(), 1, 'step 2 stays visible; its token field is empty after success');
    assert.equal(await page.locator('#im-token').inputValue(), '');
    await assertQr(page, api.pairingLink());
    const open = page.getByRole('link', { name: '打开 Telegram' });
    assert.equal(await open.getAttribute('href'), api.pairingLink());
    assert.equal(await open.getAttribute('target'), '_blank');
    assert((await open.getAttribute('rel')).includes('noopener'));
    await page.locator('.im-countdown').getByText('剩余', { exact: false }).waitFor();
    assert.equal(await page.locator('.im-countdown').evaluate(node =>
        node.hasAttribute('aria-live') || !!node.closest('[role=status], [role=alert], [aria-live]')), false);

    api.pair();
    await page.locator('.im-state-ok').getByText('正常', { exact: true }).waitFor();
    assert.equal(await page.locator('.im-state-ok').getAttribute('role'), 'status');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'connected-heading');
    assert.equal(await page.locator('.im-countdown').count(), 0, 'no countdown remains after pairing');
    await page.getByText('可以发：停止、继续、画面、状态、新对话、帮助，或直接说要做的事。', { exact: true }).waitFor();
    assert.equal(await page.getByRole('link', { name: '@' + 'ivnc_test_bot' }).getAttribute('href'), 'https://t.me/ivnc_test_bot');
    await button(page, '发送测试消息').press('Enter');
    await page.getByText('已发出，请看手机').waitFor();
    assert.equal(await page.locator('.im-feedback').getAttribute('role'), 'status');
    assert(!(await page.locator('#im').textContent()).includes('delivered'));
    assert.equal(api.counts().tests, 1);
    const toggle = page.getByRole('switch', { name: '定时任务的结果也发到这里' });
    assert.equal(await toggle.getAttribute('aria-checked'), 'true');
    await toggle.press('Space');
    await page.locator('[role=switch][aria-checked=false]').waitFor();
    assert.deepEqual(api.puts.at(-1), { send_schedules: false });

    const row = page.getByRole('button', { name: '来自 Telegram · 查天气' });
    await row.waitFor();
    assert.equal(await page.locator('.ai-talks li.ai-im').count(), 1);
    await row.click();
    await page.waitForURL('**/ai#23');
    await page.locator('span.chat-scheduled').getByText('来自 Telegram').waitFor();
    await page.goBack();
    await page.locator('.im-connected').waitFor();

    await page.getByText('解绑后，这里的对话会保留。').waitFor();
    await button(page, '解绑').press('Enter');
    assert.equal(api.counts().deletes, 0);
    await button(page, '确认解绑').press('Enter');
    await page.getByText('把它给你的 token 粘贴到这里').waitFor();
    assert.equal(api.counts().deletes, 1);
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'setup-heading');
}

async function errors(page, api) {
    await openIm(page, true, true);
    const token = page.locator('#im-token');
    await token.fill(TOKEN);
    const cases = [
        ['im_token_invalid', null, 'token 不对。回 BotFather'],
        ['im_in_use', null, '停下那个程序，或另建一个机器人'],
        ['im_offline', null, '检查网络；国内网络通常要在“代理”里填写可用代理'],
        ['im_proxy', null, '只支持 http:// 或 https:// 代理'],
        ['im_linked', null, '先解绑，或粘贴同一个机器人的新 token'],
        ['im_rate_limited', { retry_after: 17 }, 'Telegram 要求等 17 秒。稍后再试。'],
        ['im_zone', null, '检查系统时区后再试'],
        ['im_io', null, '检查磁盘和权限后再试'],
        ['im_rejected', null, '检查 token、代理和网络后再试'],
        ['im_mystery', null, '检查 token、代理和网络后再试'],
    ];
    await assertInside(page);
    for (const [code, params, expected] of cases) {
        api.failConnect(code, params);
        await button(page, '下一步').click();
        const alert = page.locator('#im [role=alert]').filter({ hasText: expected });
        await alert.waitFor();
        assert.equal(await page.locator('#im-token').inputValue(), TOKEN, code + ' keeps the typed token');
        await assertInside(page);
    }
    api.failConnect('im_webhook');
    await button(page, '下一步').click();
    await page.getByText('这个机器人已连接到另一个服务。').waitFor();
    await assertInside(page);
    await assertTouchTargets(page);
    await button(page, '断开那个服务并继续').click();
    await page.locator('.im-qr').waitFor();
    assert.equal(api.posts.at(-1).remove_webhook, true);
    assert.equal(await page.locator('#im-token').inputValue(), '');
    await assertInside(page);
    await assertTouchTargets(page);
}

async function expiryReloadKeyboard(page, api) {
    api.setPairingTtl(1100);
    await openIm(page, true, true);
    const token = page.locator('#im-token');
    const half = TOKEN.slice(0, 18);
    await token.pressSequentially(half);
    const response = page.waitForResponse('**/api/agent/im');
    api.broadcast();
    await response;
    assert.equal(await page.locator('#im-token').inputValue(), half, 'an im message keeps a half-typed token');
    await page.evaluate(() => window.dispatchEvent(new StorageEvent('storage', { key: 'ivnc.lang', newValue: 'en' })));
    await button(page, 'Next').waitFor();
    assert.equal(await page.locator('#im-token').inputValue(), half, 'a language change keeps a half-typed token');
    await page.evaluate(() => window.dispatchEvent(new StorageEvent('storage', { key: 'ivnc.lang', newValue: 'zh' })));
    await button(page, '下一步').waitFor();
    await page.locator('#im-token').fill(TOKEN);
    await button(page, '下一步').press('Enter');
    await page.locator('.im-qr').waitFor();
    const qrBox = await page.locator('.im-qr').boundingBox();
    const openBox = await page.getByRole('link', { name: '打开 Telegram' }).boundingBox();
    assert(openBox.y < qrBox.y, 'the Telegram link comes before the QR code on a phone');
    await page.getByText('已过期', { exact: true }).waitFor({ timeout: 5000 });
    assert.equal(await page.locator('.im-countdown').count(), 0);
    assert.equal(await page.locator('.im-state-pairing').count(), 0, 'expired code is not still called waiting');
    await assertInside(page);
    await assertTouchTargets(page);
    api.setPairingTtl(600000);
    await button(page, '换一个码').press('Enter');
    await page.locator('.im-qr').waitFor();
    assert.equal(api.counts().codes, 1);
    assert(api.pairingLink().includes('pair_2'));
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'pairing-heading');
    await assertQr(page, api.pairingLink());
    api.setStoredProxy('http://user:pass@127.0.0.1:7890');
    await page.reload();
    await page.locator('.im-qr').waitFor();
    await page.getByText('用手机扫码，或点链接，再点“开始”', { exact: true }).waitFor();
    assert.equal(await page.locator('#im-proxy').inputValue(), 'http://127.0.0.1:7890');
    await page.getByText('已保存账号密码', { exact: true }).waitFor();
    await assertQr(page, api.pairingLink());
    await assertInside(page);
    await assertTouchTargets(page);
}

async function states(page, api) {
    api.makeConnected('http://user:pass@127.0.0.1:8080');
    await openIm(page, true, false);
    await page.locator('.im-state-ok').getByText('正常', { exact: true }).waitFor();
    assert.equal(await page.locator('.im-state-ok').getAttribute('role'), 'status');
    const color = selector => page.locator(selector).evaluate(node => getComputedStyle(node).color);
    const okColor = await color('.im-state-ok');
    await page.getByText('Alex', { exact: true }).waitFor();
    api.setState('offline');
    await page.locator('.im-state-offline').getByText('连不上 Telegram，正在重试', { exact: true }).waitFor();
    assert.equal(await page.locator('.im-state-offline').getAttribute('role'), 'status');
    await page.getByText('连不上 Telegram；网络可能需要代理。', { exact: true }).waitFor();
    const offlineColor = await color('.im-state-offline');
    assert.notEqual(okColor, offlineColor, 'states differ by colour as well as words');
    await button(page, '修改代理').press('Enter');
    const proxy = page.locator('#im-proxy-edit');
    assert.equal(await proxy.inputValue(), 'http://127.0.0.1:8080');
    await page.getByText('已保存账号密码', { exact: true }).waitFor();
    await button(page, '保存代理').press('Enter');
    await page.locator('.im-proxy-form').waitFor({ state: 'detached' });
    assert.deepEqual(api.puts.at(-1), { proxy: 'http://127.0.0.1:8080' });
    assert.equal(api.storedProxy(), 'http://user:pass@127.0.0.1:8080', 'the bare same address keeps saved credentials');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'edit-proxy');
    await button(page, '修改代理').press('Enter');
    await page.locator('#im-proxy-edit').fill('http://127.0.0.1:7777');
    await button(page, '取消').press('Enter');
    await page.locator('.im-proxy-form').waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'edit-proxy');
    assert.equal(api.puts.length, 1, 'cancelling proxy editing sends nothing');
    await button(page, '修改代理').press('Enter');
    assert.equal(await page.locator('#im-proxy-edit').inputValue(), 'http://127.0.0.1:8080', 'cancelling proxy editing discards the draft');
    await page.locator('#im-proxy-edit').fill('http://127.0.0.1:8888');
    await button(page, '保存代理').press('Enter');
    await page.locator('.im-proxy-form').waitFor({ state: 'detached' });
    assert.equal(api.storedProxy(), 'http://127.0.0.1:8888');

    api.setState('token_invalid');
    await page.locator('.im-state-token_invalid').getByText('token 失效', { exact: true }).waitFor();
    assert.equal(await page.locator('.im-state-token_invalid').getAttribute('role'), 'status');
    assert.notEqual(okColor, await color('.im-state-token_invalid'));
    await page.getByText('粘贴同一个机器人的新 token。绑定会继续，不需要重新扫码。', { exact: true }).waitFor();
    const replacement = page.locator('#im-token');
    const half = NEW_TOKEN.slice(0, 15);
    await replacement.pressSequentially(half);
    const response = page.waitForResponse('**/api/agent/im');
    api.broadcast();
    await response;
    assert.equal(await page.locator('#im-token').inputValue(), half, 'a message keeps a half-typed replacement token');
    await replacement.fill(NEW_TOKEN);
    await button(page, '下一步').press('Enter');
    await page.locator('.im-state-ok').getByText('正常', { exact: true }).waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'connected-heading');
    assert.equal(await page.locator('.im-qr').count(), 0, 'a replacement token for the same bot does not pair again');
    assert.equal(api.posts.at(-1).token, NEW_TOKEN);
    assert.equal(api.posts.at(-1).proxy, 'http://127.0.0.1:8888');
    api.setState('in_use');
    await page.locator('.im-state-in_use').getByText('这个机器人正被另一个程序使用', { exact: true }).waitFor();
    assert.equal(await page.locator('.im-state-in_use').getAttribute('role'), 'status');
    assert.notEqual(okColor, await color('.im-state-in_use'));
}

async function english(page, api) {
    await openIm(page, false, true);
    await page.getByText('Paste the token it gives you here', { exact: true }).waitFor();
    await page.getByText('Networks in mainland China usually need a proxy', { exact: true }).waitFor();
    await assertInside(page);
    await assertTouchTargets(page);
    const token = page.locator('#im-token');
    await token.pressSequentially(TOKEN);
    const cases = [
        ['im_token_invalid', null, 'The token is wrong.'],
        ['im_in_use', null, 'Another program is using this bot.'],
        ['im_offline', null, 'Cannot reach Telegram.'],
        ['im_proxy', null, 'Only http:// and https:// proxies are supported.'],
        ['im_linked', null, 'A Telegram chat is already linked here.'],
        ['im_rate_limited', { retry_after: 9 }, 'Telegram asked us to wait 9 seconds.'],
        ['im_zone', null, 'time zone reported by the browser'],
        ['im_io', null, 'Could not save the chat settings'],
        ['im_unknown', null, 'The request failed.'],
    ];
    for (const [code, params, expected] of cases) {
        api.failConnect(code, params);
        await button(page, 'Next').click();
        await page.locator('#im [role=alert]').filter({ hasText: expected }).waitFor();
        assert.equal(await page.locator('#im-token').inputValue(), TOKEN, code + ' keeps the typed token in English');
        await assertInside(page);
    }
    api.failConnect('im_webhook');
    await button(page, 'Next').click();
    await page.getByText('This bot is connected to another service.', { exact: false }).waitFor();
    await assertInside(page);
    await assertTouchTargets(page);
    await button(page, 'Disconnect that service and continue').press('Enter');
    await page.locator('.im-qr').waitFor();
    assert.equal(api.posts.at(-1).remove_webhook, true);
    assert.equal(await page.locator('#im-token').inputValue(), '');
    await page.getByText('Scan with your phone, or open the link, then select “Start”', { exact: true }).waitFor();
    await assertInside(page);
    await assertTouchTargets(page);
    const qrBox = await page.locator('.im-qr').boundingBox();
    const openBox = await page.getByRole('link', { name: 'Open Telegram' }).boundingBox();
    assert(openBox.y < qrBox.y);
    api.pair();
    await page.locator('.im-state-ok').getByText('OK', { exact: true }).waitFor();
    await page.getByText('You can send: stop, continue, screen, status, new chat, help, or just say what to do.', { exact: true }).waitFor();
    await assertInside(page);
    await assertTouchTargets(page);
}

async function layout(page, api) {
    await openIm(page, true, true);
    await assertInside(page);
    await assertTouchTargets(page);
    const steps = await page.locator('.im-step').evaluateAll(nodes => nodes.map(node => node.getBoundingClientRect().top));
    assert(steps[0] < steps[1] && steps[1] < steps[2], 'the three steps stay in order on a phone');
    await page.locator('#im-token').fill(TOKEN);
    await button(page, '下一步').click();
    await page.locator('.im-qr').waitFor();
    await assertInside(page);
    await assertTouchTargets(page);
    api.pair();
    await page.locator('.im-connected').waitFor();
    await assertInside(page);
    await assertTouchTargets(page);
}

test('Use in a chat app', async t => {
    const work = mkdtempSync(path.join(tmpdir(), 'ivnc-im-'));
    const sockets = new WebSocketServer({ noServer: true });
    let api;
    const server = await createServer({
        configFile: false, root, cacheDir: work, logLevel: 'error', optimizeDeps: { noDiscovery: true },
        server: { host: '127.0.0.1', port: 0, hmr: false },
        plugins: [{ name: 'im-fixture', configureServer(server) {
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
        const scenarios = [
            [binding, 'zh-CN', { width: 1440, height: 900 }, false],
            [errors, 'zh-CN', { width: 390, height: 844 }, true],
            [expiryReloadKeyboard, 'zh-CN', { width: 390, height: 844 }, true],
            [states, 'zh-CN', { width: 1440, height: 900 }, false],
            [english, 'en-US', { width: 390, height: 844 }, true],
            [layout, 'zh-CN', { width: 360, height: 844 }, true],
        ];
        for (const name of (process.env.BROWSERS || 'chromium,webkit').split(',')) {
            const browser = await engines[name].launch({ executablePath: name === 'chromium' ? process.env.CHROME_BIN : undefined });
            try {
                for (const [scenario, locale, viewport, mobile] of scenarios) {
                    await t.test(`${name} ${scenario.name} ${locale}`, async () => {
                        api = fixture();
                        const context = await browser.newContext({ locale, timezoneId: 'Asia/Shanghai', viewport,
                            hasTouch: mobile, isMobile: mobile });
                        context.setDefaultTimeout(5000);
                        const errors = [], consoleTasks = [];
                        try {
                            const page = await context.newPage();
                            page.base = base;
                            page.on('pageerror', e => errors.push(e.message));
                            page.on('console', message => {
                                consoleTasks.push(Promise.all(message.args().map(arg => arg.jsonValue().catch(() => '')))
                                    .then(values => [message.text(), ...values.map(value =>
                                        typeof value === 'string' ? value : JSON.stringify(value) ?? '')].join(' ')));
                            });
                            await scenario(page, api);
                            await assertTokenSafe(page, await Promise.all(consoleTasks));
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
