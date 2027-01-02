import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdtempSync, mkdirSync, readdirSync, rmSync, unlinkSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../web/ivnc/', import.meta.url));
const repoRoot = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { createServer } = require('vite'), engines = require('playwright'), { WebSocketServer } = require('ws');
const { encode: encodeQr } = require('uqr');

const TOKEN = '123456:TEST_SECRET_TOKEN_do_not_leak';
const NEW_TOKEN = '123456:REPLACEMENT_SECRET_TOKEN';
const MODEL_PROXY = 'http://127.0.0.1:7890';
const BOT = 'ivnc_test_bot';
const WECHAT_DIGITS = '246810';
const at = Date.UTC(2026, 11, 24, 9);

const COMMANDS_ZH = '可以发：停止、继续、画面、状态、新对话、帮助，或直接说要做的事。';
const COMMANDS_EN = 'You can send: stop, continue, screen, status, new, help, or just say what to do.';
const WECHAT_PRIVACY_ZH = '你的要求、结果和图片（包括执行时发送的画面）会经过腾讯的服务器，你发来的图片还会发送给你配置的模型服务。不要在聊天里发密码。拿到你微信的人就能操作这里的应用。腾讯没有承诺长期开放这个接口；目前有些微信号会收不到消息，换程序也没用。';
const WECHAT_FIRST_ZH = '还差一步：在微信里打开刚添加的机器人，发一句话，比如“查明天的天气”。微信规定你先说话，它才能回复。';
const WECHAT_WINDOW_ZH = '距你上次发消息超过 24 小时或条数用完，微信不让主动发。发一句话就能继续收。';
const WECHAT_UNCONFIRMED_ZH = '微信没有确认收到上一条消息。如果手机上没有，是微信那边的问题，重新绑定也没用；结果在这里的对话里能看到。';
const WECHAT_PRIVACY_EN = 'Your requests, results and pictures, including the screen sent while working, pass through Tencent’s servers. Pictures you send also go to the model service you configured. Do not send passwords in the chat. Anyone who has your WeChat account can operate the apps here. Tencent has not promised that this interface will stay open; some WeChat accounts currently cannot receive messages, and changing programs will not help.';
const WECHAT_FIRST_EN = 'One more step: open the bot you just added in WeChat and send a message, for example “Check tomorrow’s weather”. WeChat only lets it reply after you write first.';
const WECHAT_WINDOW_EN = 'More than 24 hours have passed since your last message, or the message allowance is used up, so WeChat will not start a conversation. Write a message to receive more.';
const WECHAT_UNCONFIRMED_EN = 'WeChat did not confirm that it received the last message. If it is not on your phone, the problem is on WeChat’s side; linking again will not help. The result is visible in the conversation here.';

function stripProxyAuth(proxy) {
    const match = /^([a-z]+:\/\/)(?:[^/@]+@)([^/?#]*)(.*)$/i.exec(proxy || '');
    return match ? { text: match[1] + match[2] + match[3], auth: true } : { text: proxy || '', auth: false };
}

function wechatQrText(serial) {
    return `https://liteapp.weixin.qq.com/q/7GiQu1?qrcode=${serial}&from=ivnc&pad=${'abcdefghijklmnopqrstuvwxyz0123456789'.repeat(4)}`;
}

function fixture(options = {}) {
    const sockets = new Set(), posts = [], puts = [], wechatCalls = [];
    let link = null, connectFailures = [], pairingTtl = 600000, pairingSerial = 0;
    let gets = 0, codes = 0, tests = 0, deletes = 0;
    let oldServer = !!options.oldServer, includeWechatRow = false;
    let wechatLoginSerial = 0, wechatExpectedDigits = WECHAT_DIGITS, wechatTestFailures = [], wechatLoginFailures = [], wechatLoginDelay = 0;
    let wechat = {
        linked: false, state: 'off', last_message: null, send_schedules: true, send_screens: true, receive_answers: true,
        can_send: true, waiting: 0, unconfirmed: false, login: null,
    };
    const task = { id: 23, conversation: 23, request: '查天气', summary: '晴天', state: 'done', steps: [], im: 'telegram',
        started_at: at, ended_at: at + 1000, elapsed_running: 1, target: { app: 'mail' } };
    const wechatTask = { id: 24, conversation: 24, request: '查微信天气', summary: '晴天', state: 'done', steps: [], im: 'wechat',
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
        link = { bot_id: 123456, bot_name: BOT, proxy, send_schedules: true, send_screens: true, receive_answers: true, state: 'ok',
            account: { id: 42, name: 'Alex' }, last_message: Date.now() - 60000, expires: 0 };
    }
    function seedTelegramPairing(state = 'pairing', proxy = '') {
        link = { bot_id: 123456, bot_name: BOT, proxy, send_schedules: true, send_screens: true, receive_answers: true, state,
            account: null, last_message: null, expires: 0 };
        makePairing();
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
            return { linked: false, state: 'off', send_schedules: true, send_screens: true, receive_answers: true, bot_name: null, account_name: null,
                last_message: null, proxy: '', proxy_auth: false };
        }
        const proxy = stripProxyAuth(link.proxy);
        const data = { linked: !!link.account, state: link.state, bot_name: link.bot_name,
            account_name: link.account?.name || null, last_message: link.last_message || null,
            send_schedules: link.send_schedules, send_screens: link.send_screens, receive_answers: link.receive_answers, proxy: proxy.text, proxy_auth: proxy.auth };
        if (!link.account && link.expires > Date.now()) {
            data.pairing_link = `https://t.me/${BOT}?start=${link.code}`;
            data.expires = link.expires;
        }
        return data;
    }
    function wechatPublic() {
        return { linked: !!wechat.linked, state: wechat.state, last_message: wechat.last_message,
            send_schedules: wechat.send_schedules, send_screens: wechat.send_screens, receive_answers: wechat.receive_answers, can_send: !!wechat.can_send, waiting: wechat.waiting,
            unconfirmed: !!wechat.unconfirmed, login: wechat.login ? { ...wechat.login } : null };
    }
    function freshWechatLogin(state = 'wait') {
        wechatLoginSerial += 1;
        return { state, qr: wechatQrText(wechatLoginSerial), expires: Date.now() + 120000 };
    }
    function newWechatLogin(state = 'wait', announce = true) {
        wechat.login = freshWechatLogin(state);
        if (announce) broadcast();
        return { ...wechat.login };
    }
    function updateWechatLogin(patch, announce = true) {
        if (!wechat.login) throw Error('not in a WeChat login');
        wechat.login = { ...wechat.login, ...patch };
        if (announce) broadcast();
        return { ...wechat.login };
    }
    function renewWechatQr() {
        if (!wechat.login) throw Error('not in a WeChat login');
        wechatLoginSerial += 1;
        wechat.login = { ...wechat.login, state: 'wait', qr: wechatQrText(wechatLoginSerial), expires: Date.now() + 120000 };
        broadcast();
        return wechat.login.qr;
    }
    function setWechat(patch, announce = true) {
        for (const [key, value] of Object.entries(patch)) {
            wechat[key] = key === 'login' ? (value ? { ...value } : null) : value;
        }
        if (announce) broadcast();
    }
    function makeWechatConnected(overrides = {}) {
        wechat = { linked: true, state: 'ok', last_message: Date.now() - 60000, send_schedules: true, send_screens: true, receive_answers: true,
            can_send: true, waiting: 0, unconfirmed: false, login: null, ...overrides };
        if (wechat.login) wechat.login = { ...wechat.login };
        broadcast();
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
            const conversations = [{ id: task.id, title: task.request, state: task.state, time: task.ended_at,
                task_count: 1, im: 'telegram' }];
            if (includeWechatRow) {
                conversations.push({ id: wechatTask.id, title: wechatTask.request, state: wechatTask.state,
                    time: wechatTask.ended_at, task_count: 1, im: 'wechat' });
            }
            return json({ conversations, enabled_schedules: 0 });
        }
        if (path === '/api/agent/conversations/23') return json({ id: 23, tasks: [task] });
        if (path === '/api/agent/conversations/24') return json({ id: 24, tasks: [wechatTask] });
        if (path === '/api/agent/im' && req.method === 'GET') {
            gets += 1;
            return json({ telegram: publicLink(), ...(oldServer ? {} : { wechat: wechatPublic() }) });
        }
        if (path.startsWith('/api/agent/im/wechat')) {
            assert.equal(req.headers['x-ivnc-csrf'], 'token');
            const body = req.method === 'GET' ? {} : await readBody(req);
            if (path === '/api/agent/im/wechat' && req.method === 'POST') {
                wechatCalls.push({ method: 'POST', action: 'login', body });
                if (wechatLoginFailures.length) {
                    const failure = wechatLoginFailures.shift();
                    return fail(failure.code, failure.params, failure.code === 'im_offline' ? 502 : 400);
                }
                if (wechatLoginDelay) await new Promise(resolve => setTimeout(resolve, wechatLoginDelay));
                newWechatLogin('wait', true);
                return json(wechatPublic());
            }
            if (path === '/api/agent/im/wechat/digits' && req.method === 'POST') {
                wechatCalls.push({ method: 'POST', action: 'digits', body });
                if (!wechat.login) return fail('im_unlinked', null, 404);
                if (String(body.digits) !== wechatExpectedDigits) {
                    updateWechatLogin({ state: 'wrong_digits' }, true);
                    return json(wechatPublic());
                }
                wechat.login = null;
                wechat.linked = true;
                wechat.state = 'ok';
                wechat.can_send = true;
                wechat.waiting = 0;
                wechat.unconfirmed = false;
                broadcast();
                return json(wechatPublic());
            }
            if (path === '/api/agent/im/wechat/login' && req.method === 'DELETE') {
                wechatCalls.push({ method: 'DELETE', action: 'login-cancel' });
                wechat.login = null;
                broadcast();
                return json(wechatPublic());
            }
            if (path === '/api/agent/im/wechat' && req.method === 'PUT') {
                wechatCalls.push({ method: 'PUT', action: 'setting', body });
                if (typeof body.send_schedules === 'boolean') wechat.send_schedules = body.send_schedules;
                if (typeof body.send_screens === 'boolean') wechat.send_screens = body.send_screens;
                if (typeof body.receive_answers === 'boolean') wechat.receive_answers = body.receive_answers;
                broadcast();
                return json(wechatPublic());
            }
            if (path === '/api/agent/im/wechat/test' && req.method === 'POST') {
                wechatCalls.push({ method: 'POST', action: 'test', body });
                if (wechatTestFailures.length) {
                    const failure = wechatTestFailures.shift();
                    return fail(failure.code, failure.params, failure.status || 409);
                }
                if (!wechat.linked) return fail('im_unlinked', null, 404);
                return json({ queued: true });
            }
            if (path === '/api/agent/im/wechat' && req.method === 'DELETE') {
                wechatCalls.push({ method: 'DELETE', action: 'unlink' });
                if (!wechat.linked) return fail('im_unlinked', null, 404);
                wechat = { linked: false, state: 'off', last_message: null,
                    send_schedules: wechat.send_schedules !== false, can_send: false, waiting: 0,
                    unconfirmed: false, login: null };
                broadcast();
                return json({ ok: true });
            }
            return fail('im_invalid');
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
                send_screens: previous?.send_screens ?? true, receive_answers: previous?.receive_answers ?? true,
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
            if (typeof body.send_screens === 'boolean') link.send_screens = body.send_screens;
            if (typeof body.receive_answers === 'boolean') link.receive_answers = body.receive_answers;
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
        api, connect, posts, puts, wechatCalls, broadcast, pair, makeConnected,
        failConnect: (code, params) => connectFailures.push({ code, params }),
        setPairingTtl: value => { pairingTtl = value; },
        setState(state) { if (!link) throw Error('no Telegram link'); link.state = state; broadcast(); },
        setLastMessage(value = Date.now() - 1000) { if (!link) throw Error('no Telegram link'); link.last_message = value; broadcast(); },
        seedTelegramPairing,
        setStoredProxy(value) { link.proxy = value; },
        includeWechatConversation() { includeWechatRow = true; },
        setOldServer(value = true) { oldServer = !!value; },
        setWechat, updateWechatLogin, renewWechatQr, newWechatLogin, makeWechatConnected,
        setWechatExpectedDigits(value) { wechatExpectedDigits = String(value); },
        delayWechatLogins(value) { wechatLoginDelay = value; },
        failWechatLogin(code, params) { wechatLoginFailures.push({ code, params }); },
        failWechatTest(code, params) { wechatTestFailures.push({ code, params }); },
        wechatQr: () => wechat.login?.qr || null,
        wechatLoginState: () => wechat.login?.state || null,
        counts() { return { gets, codes, tests, deletes, pairingSerial }; },
        storedProxy: () => link?.proxy,
        pairingLink: () => `https://t.me/${BOT}?start=${link?.code}`,
    };
}

const button = (page, name) => page.getByRole('button', { name, exact: true });
const card = (page, platform) => page.locator(`.im-card[data-im-platform="${platform}"]`);

async function openIm(page, zh = true, mobile = false) {
    await page.goto(page.base + '/ai');
    if (mobile) await page.locator('#open-list').click();
    await button(page, zh ? '在聊天软件里使用' : 'Use in a chat app').press('Enter');
    await page.locator('#im .im-card').first().waitFor();
}

async function refreshAfter(page, trigger) {
    const reply = page.waitForResponse(response =>
        new URL(response.url()).pathname === '/api/agent/im' && response.request().method() === 'GET');
    await trigger();
    const response = await reply;
    await response.finished();
    await page.evaluate(() => new Promise(resolve => setTimeout(resolve, 20)));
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

async function assertQr(page, content, platform) {
    const scope = platform ? `.im-card[data-im-platform="${platform}"]` : '#im';
    const qr = page.locator(scope + ' .im-qr');
    await qr.waitFor();
    assert.equal(await qr.count(), 1);
    const rendered = await page.evaluate(scope => {
        const svg = document.querySelector(scope + ' .im-qr');
        const background = svg.querySelector('.im-qr-background');
        return {
            width: Number(svg.getAttribute('width')), height: Number(svg.getAttribute('height')),
            background: background.getAttribute('fill'),
            backgroundBox: ['x', 'y', 'width', 'height'].map(name => Number(background.getAttribute(name) || 0)),
            modules: [...svg.querySelectorAll('.im-qr-module')].map(node => [
                Number(node.getAttribute('x')), Number(node.getAttribute('y')), Number(node.getAttribute('width')),
            ]),
        };
    }, scope);
    assert(rendered.width >= 200 && rendered.height >= 200);
    assert.equal(rendered.background, '#fff');
    assert.deepEqual(rendered.backgroundBox, [0, 0, rendered.width, rendered.height]);
    const matrix = encodeQr(content, { ecc: 'M', border: 0 }).data;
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

async function assertSecretSafe(page, secret, consoleText) {
    assert(secret && secret.length > 20);
    assert(!page.url().includes(secret));
    assert(!consoleText.join('\n').includes(secret));
    const leaked = await page.evaluate(secret => {
        const storage = storage => {
            const values = [];
            for (let i = 0; i < storage.length; i++) {
                const key = storage.key(i);
                values.push(key, storage.getItem(key));
            }
            return values.join('\n');
        };
        return storage(localStorage) + '\n' + storage(sessionStorage) + '\n' + document.documentElement.innerHTML;
    }, secret);
    assert(!leaked.includes(secret));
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

async function assertSelection(page, selector, value, start, end, direction = 'none') {
    const state = await page.evaluate(selector => {
        const el = document.querySelector(selector);
        return el && {
            value: el.value, start: el.selectionStart, end: el.selectionEnd,
            direction: el.selectionDirection, active: document.activeElement === el,
            key: document.activeElement?.dataset?.imKey || null,
        };
    }, selector);
    assert(state, selector + ' exists');
    assert.equal(state.value, value);
    assert.equal(state.start, start);
    assert.equal(state.end, end);
    assert.equal(state.direction, direction);
    assert.equal(state.active, true, selector + ' keeps focus');
    return state;
}

async function binding(page, api) {
    await openIm(page, true, false);
    await page.getByText('在聊天软件里发一句话，这里的应用就去做，结果和图片发回聊天。', { exact: true }).waitFor();
    assert.equal(await page.locator('.im-card').count(), 2);
    const tg = card(page, 'telegram');
    const wc = card(page, 'wechat');
    assert.equal(await tg.locator('h2').innerText(), 'Telegram');
    await wc.locator('h2').getByText('试用', { exact: true }).waitFor();
    await page.getByText('让 Telegram 里绑定的账号操作这里的应用', { exact: false }).waitFor();
    await wc.getByText(WECHAT_PRIVACY_ZH, { exact: true }).waitFor();
    assert.equal(await tg.locator('.im-step').count(), 0, 'Telegram starts with no steps');
    assert.equal(await wc.locator('.im-login-heading').count(), 0);
    await assertInside(page);

    await tg.getByRole('button', { name: '连接', exact: true }).press('Enter');
    await tg.locator('.im-step').first().waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'setup-heading');
    assert.equal(await tg.locator('.im-step-botfather p').textContent(),
        '在 Telegram 里打开 @BotFather，发送 /newbot，按提示起名字。');
    await tg.getByText('把它给你的 token 粘贴到这里', { exact: true }).waitFor();
    await tg.getByText('国内网络需要代理', { exact: true }).waitFor();
    await tg.getByText('你的要求、结果和图片（包括执行时发送的画面）会经过 Telegram 的服务器，你发来的图片还会发送给你配置的模型服务。不要在聊天里发密码。拿到你 Telegram 账号的人就能操作这里的应用。', { exact: true }).waitFor();
    const botfather = tg.getByRole('link', { name: '@BotFather' });
    assert.equal(await botfather.getAttribute('href'), 'https://t.me/BotFather');
    assert.equal(await botfather.getAttribute('target'), '_blank');
    assert((await botfather.getAttribute('rel')).includes('noopener'));
    const linkColour = await botfather.evaluate(node => getComputedStyle(node).color);
    const accentColour = await page.evaluate(() => {
        const probe = document.createElement('span');
        probe.style.color = 'var(--chat-accent)';
        document.querySelector('.ai-page').append(probe);
        const colour = getComputedStyle(probe).color;
        probe.remove();
        return colour;
    });
    assert.equal(linkColour, accentColour, 'the BotFather link uses the accent colour');
    const steps = await tg.locator('.im-step').evaluateAll(nodes => nodes.map(node => {
        const box = node.getBoundingClientRect();
        return { x: box.x, bottom: box.bottom };
    }));
    assert.equal(steps.length, 3);
    assert(steps[0].x < steps[1].x && steps[1].x < steps[2].x, 'three steps are side by side at 1440 px');
    assert(steps.every(step => step.bottom <= 900), 'all three steps start on one screen');
    assert.equal(await tg.getByLabel('代理', { exact: true }).inputValue(), MODEL_PROXY);
    await assertInside(page);

    const token = tg.locator('#im-token');
    await token.pressSequentially(TOKEN);
    assert.equal(await token.getAttribute('type'), 'password');
    assert.equal(await token.getAttribute('autocomplete'), 'off');
    assert.equal(await token.getAttribute('spellcheck'), 'false');
    await tg.getByRole('button', { name: '显示', exact: true }).press('Space');
    assert.equal(await token.getAttribute('type'), 'text');
    await tg.getByRole('button', { name: '隐藏', exact: true }).press('Space');
    assert.equal(await token.getAttribute('type'), 'password');
    const prompted = new Promise(resolve => page.once('dialog', async dialog => {
        const message = dialog.message();
        await dialog.dismiss();
        resolve(message);
    }));
    await page.locator('#open-schedules').click();
    assert.equal(await prompted, '放弃未保存的更改？');
    assert.equal(await page.evaluate(() => location.hash), '#im');
    assert.equal(await tg.locator('#im-token').inputValue(), TOKEN, 'cancelling the leave prompt keeps the typed token');
    await tg.getByRole('button', { name: '下一步', exact: true }).press('Enter');
    await tg.locator('.im-qr').waitFor();
    assert.equal(api.posts.length, 1);
    assert.equal(api.posts[0].token, TOKEN);
    assert.equal(api.posts[0].proxy, MODEL_PROXY);
    assert.equal(api.posts[0].zone, 'Asia/Shanghai');
    assert(!('remove_webhook' in api.posts[0]));
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'pairing-heading');
    assert.equal(await tg.locator('.im-state-pairing').getByText('等待绑定', { exact: true }).count(), 1);
    assert.equal(await token.count(), 1, 'step 2 stays visible; its token field is empty after success');
    assert.equal(await tg.locator('#im-token').inputValue(), '');
    await assertQr(page, api.pairingLink(), 'telegram');
    const open = tg.getByRole('link', { name: '打开 Telegram' });
    assert.equal(await open.getAttribute('href'), api.pairingLink());
    assert.equal(await open.getAttribute('target'), '_blank');
    assert((await open.getAttribute('rel')).includes('noopener'));
    await tg.locator('.im-countdown').getByText('剩余', { exact: false }).waitFor();
    assert.equal(await tg.locator('.im-countdown').evaluate(node =>
        node.hasAttribute('aria-live') || !!node.closest('[role=status], [role=alert], [aria-live]')), false);
    assert.equal(await wc.getByRole('button', { name: '连接', exact: true }).count(), 1, 'the Telegram pairing does not disturb WeChat');

    api.pair();
    await tg.locator('.im-state-ok').getByText('正常', { exact: true }).waitFor();
    assert.equal(await tg.locator('.im-state-ok').getAttribute('role'), 'status');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'connected-heading');
    assert.equal(await tg.locator('.im-countdown').count(), 0, 'no countdown remains after pairing');
    await tg.getByText(COMMANDS_ZH, { exact: true }).waitFor();
    const botLink = tg.getByRole('link', { name: '@' + BOT });
    assert.equal(await botLink.getAttribute('href'), 'https://t.me/ivnc_test_bot');
    assert.equal(await botLink.evaluate(node => getComputedStyle(node).color), accentColour);
    await tg.getByRole('button', { name: '发送测试消息', exact: true }).press('Enter');
    await tg.getByText('已发出，请看手机').waitFor();
    assert.equal(await tg.locator('.im-feedback').getAttribute('role'), 'status');
    assert(!(await tg.textContent()).includes('delivered'));
    assert.equal(api.counts().tests, 1);
    const toggle = tg.getByRole('switch', { name: '定时任务的结果也发到这里' });
    assert.equal(await toggle.getAttribute('aria-checked'), 'true');
    await toggle.press('Space');
    await tg.locator('[role=switch][aria-checked=false]').waitFor();
    assert.deepEqual(api.puts.at(-1), { send_schedules: false });
    const screens = tg.getByRole('switch', { name: '执行时发送画面' });
    assert.equal(await screens.getAttribute('aria-checked'), 'true');
    await screens.press('Space');
    await tg.locator('[role=switch][data-im-key=send_screens][aria-checked=false]').waitFor();
    assert.deepEqual(api.puts.at(-1), { send_screens: false });
    assert.equal(await toggle.getAttribute('aria-checked'), 'false', 'each switch keeps its own state');

    const row = page.getByRole('button', { name: '来自 Telegram · 查天气' });
    await row.waitFor();
    assert.equal(await page.locator('.ai-talks li.ai-im').count(), 1);
    await row.click();
    await page.waitForURL('**/ai#23');
    await page.locator('span.chat-scheduled').getByText('来自 Telegram').waitFor();
    await page.goBack();
    await page.locator('.im-card.im-connected[data-im-platform="telegram"]').waitFor();

    await tg.getByText('解绑后，这里的对话会保留。').waitFor();
    await tg.getByRole('button', { name: '解绑', exact: true }).press('Enter');
    assert.equal(api.counts().deletes, 0);
    await tg.getByRole('button', { name: '确认解绑', exact: true }).press('Enter');
    await tg.getByRole('button', { name: '连接', exact: true }).waitFor();
    assert.equal(await tg.locator('.im-step').count(), 0, 'unlinking collapses the steps again');
    assert.equal(api.counts().deletes, 1);
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'telegram-heading');
    assert.equal(await wc.getByRole('button', { name: '连接', exact: true }).count(), 1);
}

async function telegramCorrections(page, api) {
    api.seedTelegramPairing('pairing');
    await openIm(page, true, true);
    const tg = card(page, 'telegram');
    await tg.locator('.im-qr').waitFor();
    await tg.locator('.im-state-pairing').getByText('等待绑定', { exact: true }).waitFor();
    await assertQr(page, api.pairingLink(), 'telegram');

    api.setState('offline');
    await tg.locator('.im-state-offline').getByText('连不上 Telegram，正在重试', { exact: true }).waitFor();
    assert.equal(await tg.locator('.im-state-offline').getAttribute('role'), 'status');
    assert.equal(await tg.locator('.im-state-pairing').count(), 0, 'offline is not shown as waiting for pairing');
    await tg.locator('.im-state-help').getByText('连不上 Telegram；网络可能需要代理。', { exact: true }).waitFor();
    assert.equal(await tg.locator('.im-qr').count(), 1, 'the valid pairing code stays visible');
    await tg.locator('.im-countdown').waitFor();

    api.setState('in_use');
    await tg.locator('.im-state-in_use').getByText('这个机器人正被另一个程序使用', { exact: true }).waitFor();
    await tg.locator('.im-state-help').getByText('这个机器人正被另一个程序使用。停下那个程序，或另建一个机器人，然后再试。', { exact: true }).waitFor();
    assert.equal(await tg.locator('.im-state-pairing').count(), 0);
    await assertQr(page, api.pairingLink(), 'telegram');

    api.setState('token_invalid');
    await tg.locator('.im-state-token_invalid').getByText('token 失效', { exact: true }).waitFor();
    await tg.locator('.im-state-help').getByText('token 不对。回 BotFather 用 /token 重新生成，或检查是否复制完整，然后再试。', { exact: true }).waitFor();
    assert.equal(await tg.locator('.im-state-pairing').count(), 0);
    await assertQr(page, api.pairingLink(), 'telegram');

    api.setState('pairing');
    await tg.locator('.im-state-pairing').getByText('等待绑定', { exact: true }).waitFor();
    assert.equal(await tg.locator('.im-state-help').count(), 0);
    await assertInside(page);
    await assertTouchTargets(page);
}

async function preservation(page, api) {
    api.seedTelegramPairing('pairing');
    await openIm(page, true, false);
    const tg = card(page, 'telegram');
    const token = tg.locator('#im-token');
    await token.pressSequentially('123456:half');
    await token.evaluate(el => el.setSelectionRange(2, 7, 'backward'));
    await page.evaluate(() => {
        window.__tokenNode = document.querySelector('.im-card[data-im-platform="telegram"] #im-token');
    });
    await refreshAfter(page, api.broadcast);
    assert.equal(await page.evaluate(() => document.querySelector('.im-card[data-im-platform="telegram"] #im-token') === window.__tokenNode), true,
        'a refresh with unchanged data does not rebuild the token field');
    await assertSelection(page, '.im-card[data-im-platform="telegram"] #im-token', '123456:half', 2, 7, 'backward');

    api.setState('offline');
    await tg.locator('.im-state-offline').waitFor();
    await assertSelection(page, '.im-card[data-im-platform="telegram"] #im-token', '123456:half', 2, 7, 'backward');

    const proxy = tg.locator('#im-proxy');
    await proxy.fill('http://127.0.0.1:9999');
    await proxy.evaluate(el => el.setSelectionRange(4, 11, 'backward'));
    await page.evaluate(() => {
        window.__proxyNode = document.querySelector('.im-card[data-im-platform="telegram"] #im-proxy');
    });
    api.setState('pairing');
    await page.waitForFunction(() => !document.querySelector('.im-card[data-im-platform="telegram"] .im-state-offline'));
    await assertSelection(page, '.im-card[data-im-platform="telegram"] #im-proxy', 'http://127.0.0.1:9999', 4, 11, 'backward');
    await refreshAfter(page, api.broadcast);
    assert.equal(await tg.locator('.im-state-pairing').count(), 1);
    await assertSelection(page, '.im-card[data-im-platform="telegram"] #im-proxy', 'http://127.0.0.1:9999', 4, 11, 'backward');

    api.pair();
    await tg.locator('.im-state-ok').waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'connected-heading');

    await tg.getByRole('button', { name: '修改代理', exact: true }).click();
    const edit = tg.locator('#im-proxy-edit');
    await edit.waitFor();
    await edit.fill('http://127.0.0.1:7777');
    await edit.evaluate(el => el.setSelectionRange(5, 13, 'forward'));
    api.setState('offline');
    await tg.locator('.im-state-offline').waitFor();
    await assertSelection(page, '.im-card[data-im-platform="telegram"] #im-proxy-edit', 'http://127.0.0.1:7777', 5, 13, 'forward');
    await page.evaluate(() => {
        window.__editNode = document.querySelector('.im-card[data-im-platform="telegram"] #im-proxy-edit');
    });
    await refreshAfter(page, api.broadcast);
    assert.equal(await page.evaluate(() => document.querySelector('.im-card[data-im-platform="telegram"] #im-proxy-edit') === window.__editNode), true);
    await assertSelection(page, '.im-card[data-im-platform="telegram"] #im-proxy-edit', 'http://127.0.0.1:7777', 5, 13, 'forward');

    await tg.getByRole('button', { name: '取消', exact: true }).click();
    await tg.locator('.im-proxy-form').waitFor({ state: 'detached' });
    await tg.getByRole('button', { name: '解绑', exact: true }).click();
    const armed = tg.getByRole('button', { name: '确认解绑', exact: true });
    await armed.waitFor();
    assert.equal(await armed.getAttribute('data-confirm'), 'true');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'unlink');
    await page.evaluate(() => {
        window.__unlinkNode = document.querySelector('.im-card[data-im-platform="telegram"] .schedule-remove');
    });
    await refreshAfter(page, api.broadcast);
    assert.equal(await page.evaluate(() => document.querySelector('.im-card[data-im-platform="telegram"] .schedule-remove') === window.__unlinkNode), true);
    assert.equal(await tg.locator('.schedule-remove').textContent(), '确认解绑');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'unlink');

    await refreshAfter(page, () => api.newWechatLogin('wait', true));
    await card(page, 'wechat').locator('.im-login-heading').waitFor();
    assert.equal(await page.evaluate(() => document.querySelector('.im-card[data-im-platform="telegram"] .schedule-remove') === window.__unlinkNode), true,
        'a WeChat update does not rebuild Telegram');
    assert.equal(await tg.locator('.schedule-remove').textContent(), '确认解绑');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'unlink', 'the WeChat update does not take focus');

    await armed.press('Enter');
    await tg.getByRole('button', { name: '连接', exact: true }).waitFor();
    assert.equal(api.counts().deletes, 1);
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'telegram-heading');
}

async function wechatLogin(page, api) {
    await openIm(page, true, true);
    const wc = card(page, 'wechat');
    await wc.getByText(WECHAT_PRIVACY_ZH, { exact: true }).waitFor();
    api.failWechatLogin('im_offline');
    await wc.getByRole('button', { name: '连接', exact: true }).click();
    const offlineError = wc.locator('[role=alert]').filter({ hasText: '连不上微信。检查网络后再试。' });
    await offlineError.waitFor();
    assert(!(await offlineError.textContent()).includes('Telegram'));
    api.failWechatLogin('im_mystery');
    await wc.getByRole('button', { name: '连接', exact: true }).click();
    await wc.locator('[role=alert]').filter({ hasText: '操作失败。检查网络后再试。' }).waitFor();
    await wc.getByRole('button', { name: '连接', exact: true }).click();
    await wc.locator('.im-login-heading').waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'wechat-login-heading');
    await wc.getByText('用手机微信扫码，在手机上点确认', { exact: true }).waitFor();
    assert.equal(await page.locator('.im-countdown').count(), 0, 'WeChat has no countdown');
    const loginCall = api.wechatCalls.filter(call => call.method === 'POST' && call.action === 'login').at(-1);
    assert.equal(loginCall?.body?.zone, 'Asia/Shanghai');
    const firstQr = api.wechatQr();
    await assertQr(page, firstQr, 'wechat');
    page.secrets.push(firstQr);
    await wc.getByRole('button', { name: '取消', exact: true }).waitFor();
    await assertInside(page);
    await assertTouchTargets(page);

    const qrBox = await wc.locator('.im-qr').boundingBox();
    const instructionBox = await wc.getByText('用手机微信扫码，在手机上点确认', { exact: true }).boundingBox();
    assert(instructionBox.y >= 0 && qrBox.y >= instructionBox.y + instructionBox.height - 1);
    assert(qrBox.y + qrBox.height <= 844, 'QR code fits on one screen at 390 px');
    assert(instructionBox.y <= 844);

    const oldQr = await wc.locator('.im-qr').elementHandle();
    const renewedQr = api.renewWechatQr();
    assert.notEqual(renewedQr, firstQr);
    await page.waitForFunction(old => old && !old.isConnected, oldQr);
    await assertQr(page, renewedQr, 'wechat');
    page.secrets.push(renewedQr);
    assert.equal(await page.locator('.im-countdown').count(), 0, 'renewing the QR code adds no timer');

    api.updateWechatLogin({ state: 'scanned' });
    const scanned = wc.getByText('已扫码，请在手机上确认', { exact: true });
    await scanned.waitFor();
    assert.equal(await scanned.getAttribute('role'), 'status');
    assert.equal(await wc.locator('.im-qr').count(), 0, 'the QR code is gone after scanning');

    api.updateWechatLogin({ state: 'digits' });
    const digitsPrompt = wc.getByText('手机上显示了一串数字，输入到这里', { exact: true });
    await digitsPrompt.waitFor();
    assert.equal(await digitsPrompt.getAttribute('role'), 'status');
    assert.equal(await wc.locator('.im-qr').count(), 0);
    const digits = wc.locator('input[name="digits"]');
    await digits.waitFor();
    assert.equal(await digits.getAttribute('inputmode'), 'numeric');
    assert.equal(await digits.getAttribute('autocomplete'), 'one-time-code');
    assert.equal(await digits.getAttribute('pattern'), '[0-9]{4,8}');
    assert.equal(await digits.getAttribute('maxlength'), '8');
    await digits.fill('246');
    await digits.evaluate(el => el.setSelectionRange(1, 3, 'backward'));
    await page.evaluate(() => {
        window.__digitsNode = document.querySelector('.im-card[data-im-platform="wechat"] input[name="digits"]');
    });
    await refreshAfter(page, () => api.updateWechatLogin({ expires: Date.now() + 300000 }, true));
    await page.waitForFunction(() => document.querySelector('.im-card[data-im-platform="wechat"] input[name="digits"]') !== window.__digitsNode);
    await assertSelection(page, '.im-card[data-im-platform="wechat"] input[name="digits"]', '246', 1, 3, 'backward');

    await digits.fill('1111');
    await digits.press('Enter');
    const wrong = wc.getByText('数字不对，再看一眼手机', { exact: true });
    await wrong.waitFor();
    assert.equal(await wrong.getAttribute('role'), 'alert');
    assert.equal(api.wechatLoginState(), 'wrong_digits');
    assert.equal(await wc.locator('input[name="digits"]').inputValue(), '1111');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'digits');
    assert.deepEqual(api.wechatCalls.filter(call => call.action === 'digits').at(-1).body, { digits: '1111' });

    await wc.locator('input[name="digits"]').fill(WECHAT_DIGITS);
    await wc.locator('input[name="digits"]').press('Enter');
    await page.locator('.im-card.im-connected[data-im-platform="wechat"]').waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'connected-heading');
    await wc.locator('.im-state-ok').getByText('正常', { exact: true }).waitFor();
    await wc.getByText(WECHAT_FIRST_ZH, { exact: true }).waitFor();
    await wc.getByText(COMMANDS_ZH, { exact: true }).waitFor();
    assert.deepEqual(api.wechatCalls.filter(call => call.action === 'digits').at(-1).body, { digits: WECHAT_DIGITS });
    await assertInside(page);
    await assertTouchTargets(page);
}

async function wechatCancel(page, api) {
    await openIm(page, true, true);
    const wc = card(page, 'wechat');
    await wc.getByRole('button', { name: '连接', exact: true }).click();
    await wc.locator('.im-qr').waitFor();
    await wc.getByRole('button', { name: '取消', exact: true }).click();
    await wc.getByRole('button', { name: '连接', exact: true }).waitFor();
    assert.equal(await wc.locator('.im-qr').count(), 0);
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'wechat-heading');
    await wc.getByText(WECHAT_PRIVACY_ZH, { exact: true }).waitFor();
    const last = api.wechatCalls.at(-1);
    assert.equal(last.method, 'DELETE');
    assert.equal(last.action, 'login-cancel');
}

async function wechatLoginIssues(page, api) {
    await openIm(page, true, true);
    const wc = card(page, 'wechat');
    await wc.getByRole('button', { name: '连接', exact: true }).click();
    await wc.locator('.im-qr').waitFor();

    api.updateWechatLogin({ state: 'expired' });
    const expired = wc.getByText('二维码已过期。', { exact: true });
    await expired.waitFor();
    assert.equal(await expired.getAttribute('role'), 'status');
    assert.equal(await wc.locator('.im-qr').count(), 0);
    const postsBefore = api.wechatCalls.filter(call => call.method === 'POST' && call.action === 'login').length;
    await wc.getByRole('button', { name: '重新扫码', exact: true }).click();
    await wc.locator('.im-qr').waitFor();
    assert.equal(api.wechatCalls.filter(call => call.method === 'POST' && call.action === 'login').length, postsBefore + 1);
    const secondQr = api.wechatQr();
    await assertQr(page, secondQr, 'wechat');
    page.secrets.push(secondQr);

    api.updateWechatLogin({ state: 'failed' });
    const failed = wc.getByText('扫码登录失败。', { exact: true });
    await failed.waitFor();
    assert.equal(await failed.getAttribute('role'), 'status');
    assert.equal(await wc.locator('.im-qr').count(), 0);
    await wc.getByRole('button', { name: '重新扫码', exact: true }).waitFor();

    api.updateWechatLogin({ state: 'linked_other' });
    const other = wc.getByText('这不是原来绑定的微信。要换微信，先解绑。', { exact: true });
    await other.waitFor();
    assert.equal(await other.getAttribute('role'), 'alert');
    assert.equal(await wc.locator('.im-qr').count(), 0);
    await wc.getByRole('button', { name: '取消', exact: true }).click();
    await wc.getByRole('button', { name: '连接', exact: true }).waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'wechat-heading');

    await wc.getByRole('button', { name: '连接', exact: true }).click();
    await wc.locator('.im-qr').waitFor();
    api.updateWechatLogin({ state: 'expired' });
    await wc.getByText('二维码已过期。', { exact: true }).waitFor();
    await wc.getByRole('button', { name: '重新扫码', exact: true }).click();
    await wc.locator('.im-qr').waitFor();
    api.updateWechatLogin({ state: 'digits' });
    await wc.getByText('手机上显示了一串数字，输入到这里', { exact: true }).waitFor();
    await wc.locator('input[name="digits"]').fill(WECHAT_DIGITS);
    await wc.locator('input[name="digits"]').press('Enter');
    await page.locator('.im-card.im-connected[data-im-platform="wechat"]').waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'connected-heading');
    await wc.locator('.im-state-ok').getByText('正常', { exact: true }).waitFor();
    await wc.getByText(WECHAT_FIRST_ZH, { exact: true }).waitFor();
}

async function wechatConnected(page, api) {
    api.makeWechatConnected({ last_message: null });
    await openIm(page, true, true);
    const wc = card(page, 'wechat');
    await page.locator('.im-card.im-connected[data-im-platform="wechat"]').waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), undefined);
    const colour = selector => wc.locator(selector).evaluate(node => getComputedStyle(node).color);
    const okColour = await colour('.im-state-ok');
    await wc.locator('.im-state-ok').getByText('正常', { exact: true }).waitFor();
    assert.equal(await wc.locator('.im-state-ok').getAttribute('role'), 'status');
    const first = wc.locator('.im-callout-important');
    await first.getByText(WECHAT_FIRST_ZH, { exact: true }).waitFor();
    assert.equal(await first.getAttribute('role'), 'status');
    await wc.getByText('还没有消息', { exact: true }).waitFor();
    await wc.getByText(COMMANDS_ZH, { exact: true }).waitFor();
    const factsText = await wc.textContent();
    assert(!factsText.includes('绑定账号'), 'WeChat shows no account name');
    assert(!factsText.includes('代理'), 'WeChat shows no proxy');
    assert.equal(await wc.getByRole('button', { name: '修改代理', exact: true }).count(), 0);
    assert.equal(await wc.locator('.im-trial').count(), 1);
    await assertInside(page);
    await assertTouchTargets(page);

    const testButton = wc.getByRole('button', { name: '发送测试消息', exact: true });
    await testButton.click();
    const handed = wc.getByText('已交给微信，请看手机');
    await handed.waitFor();
    assert.equal(await wc.locator('.im-feedback').getAttribute('role'), 'status');
    const handedText = await wc.textContent();
    assert(!/已发出|已发送|delivered|Sent/.test(handedText));
    assert.equal(api.wechatCalls.filter(call => call.action === 'test').length, 1);

    api.setWechat({ state: 'ok', last_message: Date.now() - 60000, can_send: false, waiting: 0, unconfirmed: false });
    const windowCallout = wc.locator('.im-callout-warn').filter({ hasText: WECHAT_WINDOW_ZH });
    await windowCallout.waitFor();
    assert.equal(await windowCallout.getAttribute('role'), 'status');
    const windowText = await windowCallout.textContent();
    assert.equal(windowText, WECHAT_WINDOW_ZH);

    api.setWechat({ can_send: true, waiting: 3, unconfirmed: false });
    const waiting = wc.getByText('有 3 条在等着发给你', { exact: true });
    await waiting.waitFor();
    assert.equal(await waiting.getAttribute('role'), 'status');

    api.setWechat({ waiting: 0, unconfirmed: true });
    const unconfirmed = wc.locator('.im-callout-warn').filter({ hasText: WECHAT_UNCONFIRMED_ZH });
    await unconfirmed.waitFor();
    assert.equal(await unconfirmed.textContent(), WECHAT_UNCONFIRMED_ZH);
    assert.equal(await unconfirmed.getAttribute('role'), 'status');

    api.failWechatTest('im_window');
    await wc.getByRole('button', { name: '发送测试消息', exact: true }).click();
    const windowError = wc.locator('.schedule-error[role=alert]').filter({ hasText: WECHAT_WINDOW_ZH });
    await windowError.waitFor();
    assert.equal(await windowError.textContent(), windowText, 'im_window uses the same text as can_send false');

    api.setWechat({ state: 'offline', can_send: false, unconfirmed: false });
    const offline = wc.locator('.im-state-offline');
    await offline.getByText('连不上微信，正在重试', { exact: true }).waitFor();
    assert.equal(await offline.getAttribute('role'), 'status');
    assert.equal(await wc.getByText(WECHAT_WINDOW_ZH, { exact: true }).count(), 0);
    const offlineColour = await colour('.im-state-offline');
    assert.notEqual(offlineColour, okColour, 'offline and OK differ by colour');

    api.setWechat({ state: 'expired' });
    const expired = wc.locator('.im-state-expired');
    await expired.getByText('登录失效，需要重新扫码', { exact: true }).waitFor();
    assert.equal(await expired.getAttribute('role'), 'status');
    assert.equal(await wc.getByText(WECHAT_WINDOW_ZH, { exact: true }).count(), 0);
    const expiredColour = await colour('.im-state-expired');
    assert.notEqual(expiredColour, okColour, 'expired and OK differ by colour');
    await wc.getByRole('button', { name: '重新扫码', exact: true }).click();
    await wc.locator('.im-login-heading').waitFor();
    assert.equal(api.wechatCalls.filter(call => call.method === 'POST' && call.action === 'login').length, 1);
    await assertQr(page, api.wechatQr(), 'wechat');
    page.secrets.push(api.wechatQr());
    api.updateWechatLogin({ state: 'digits' });
    await wc.getByText('手机上显示了一串数字，输入到这里', { exact: true }).waitFor();
    await wc.locator('input[name="digits"]').fill(WECHAT_DIGITS);
    await wc.locator('input[name="digits"]').press('Enter');
    await wc.locator('.im-state-ok').getByText('正常', { exact: true }).waitFor();

    const toggle = wc.getByRole('switch', { name: '定时任务的结果也发到这里' });
    assert.equal(await toggle.getAttribute('aria-checked'), 'true');
    await toggle.press('Space');
    await wc.locator('[role=switch][aria-checked=false]').waitFor();
    const settingCall = api.wechatCalls.filter(call => call.method === 'PUT' && call.action === 'setting').at(-1);
    assert.deepEqual(settingCall.body, { send_schedules: false });
    const screens = wc.getByRole('switch', { name: '执行时发送画面' });
    assert.equal(await screens.getAttribute('aria-checked'), 'true');
    await screens.press('Space');
    await wc.locator('[role=switch][data-im-key=send_screens][aria-checked=false]').waitFor();
    assert.deepEqual(api.wechatCalls.filter(call => call.action === 'setting').at(-1).body, { send_screens: false });
    assert.equal(await toggle.getAttribute('aria-checked'), 'false', 'each switch keeps its own state');
    assert.equal(api.puts.length, 0, 'WeChat settings do not touch Telegram');

    await wc.getByRole('button', { name: '解绑', exact: true }).click();
    await wc.getByRole('button', { name: '确认解绑', exact: true }).click();
    await wc.getByRole('button', { name: '连接', exact: true }).waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'wechat-heading');
    assert.equal(await wc.locator('.im-qr').count(), 0);
    assert.equal(api.wechatCalls.filter(call => call.method === 'DELETE' && call.action === 'unlink').length, 1);
    await wc.getByText(WECHAT_PRIVACY_ZH, { exact: true }).waitFor();
}

async function sharedAnswers(page, api) {
    api.makeConnected();
    await openIm(page, true, true);
    const tg = card(page, 'telegram'), wc = card(page, 'wechat');
    const name = '接收其他账号的回答';
    const note = '你在绑定的其他账号里提问，最终回答也会带上问题发到这里。进展和 AI 的提问只发给提问的账号。';
    await tg.getByRole('switch', { name: '执行时发送画面' }).waitFor();
    assert.equal(await page.getByRole('switch', { name }).count(), 0, 'nothing is shown for a single account');
    api.makeWechatConnected();
    for (const box of [tg, wc]) {
        const toggle = box.getByRole('switch', { name });
        await toggle.waitFor();
        assert.equal(await toggle.getAttribute('aria-checked'), 'true');
        await box.getByText(note, { exact: true }).waitFor();
    }
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    await tg.getByRole('switch', { name }).click();
    await tg.locator('[data-im-key=receive_answers][aria-checked=false]').waitFor();
    assert.deepEqual(api.puts.at(-1), { receive_answers: false });
    await wc.getByRole('switch', { name }).click();
    await wc.locator('[data-im-key=receive_answers][aria-checked=false]').waitFor();
    assert.deepEqual(api.wechatCalls.at(-1).body, { receive_answers: false });
    await wc.getByRole('button', { name: '解绑', exact: true }).click();
    await wc.getByRole('button', { name: '确认解绑', exact: true }).click();
    await page.getByRole('switch', { name }).first().waitFor({ state: 'detached' });
    assert.equal(await page.getByRole('switch', { name }).count(), 0);
    assert.equal(await tg.getByRole('switch').count(), 2);
}

async function bothCards(page, api) {
    api.seedTelegramPairing('pairing');
    await openIm(page, true, false);
    const tg = card(page, 'telegram');
    const wc = card(page, 'wechat');
    const token = tg.locator('#im-token');
    await token.pressSequentially('123456:half');
    await token.evaluate(el => el.setSelectionRange(2, 6, 'backward'));
    await page.evaluate(() => {
        window.__tgToken = document.querySelector('.im-card[data-im-platform="telegram"] #im-token');
    });

    api.delayWechatLogins(100);
    await wc.getByRole('button', { name: '连接', exact: true }).click();
    await token.focus();
    await token.evaluate(el => el.setSelectionRange(2, 6, 'backward'));
    await wc.locator('.im-login-heading').waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'token',
        'the WeChat login response does not pull focus out of Telegram');
    assert.equal(await page.evaluate(() => document.querySelector('.im-card[data-im-platform="telegram"] #im-token') === window.__tgToken), true,
        'starting WeChat login does not rebuild Telegram');
    assert.equal(await tg.locator('#im-token').inputValue(), '123456:half');

    api.updateWechatLogin({ state: 'digits' });
    await wc.getByText('手机上显示了一串数字，输入到这里', { exact: true }).waitFor();
    assert.equal(await page.evaluate(() => document.querySelector('.im-card[data-im-platform="telegram"] #im-token') === window.__tgToken), true);
    const digits = wc.locator('input[name="digits"]');
    await digits.fill('24');
    await digits.evaluate(el => el.setSelectionRange(1, 2, 'backward'));
    await page.evaluate(() => {
        window.__wcDigits = document.querySelector('.im-card[data-im-platform="wechat"] input[name="digits"]');
    });

    api.setState('offline');
    await tg.locator('.im-state-offline').waitFor();
    await page.waitForFunction(() => document.activeElement?.dataset?.imKey === 'digits');
    assert.equal(await page.evaluate(() => document.querySelector('.im-card[data-im-platform="wechat"] input[name="digits"]') === window.__wcDigits), true,
        'a Telegram refresh does not rebuild WeChat');
    await assertSelection(page, '.im-card[data-im-platform="wechat"] input[name="digits"]', '24', 1, 2, 'backward');
    assert.equal(await tg.locator('#im-token').inputValue(), '123456:half', 'Telegram keeps its own token draft');

    const tokenAgain = tg.locator('#im-token');
    await tokenAgain.focus();
    await tokenAgain.evaluate(el => el.setSelectionRange(2, 6, 'backward'));
    await page.evaluate(() => {
        window.__tgToken2 = document.querySelector('.im-card[data-im-platform="telegram"] #im-token');
    });
    api.updateWechatLogin({ state: 'scanned' });
    await wc.getByText('已扫码，请在手机上确认', { exact: true }).waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'token',
        'a WeChat update does not move focus to WeChat');
    await assertSelection(page, '.im-card[data-im-platform="telegram"] #im-token', '123456:half', 2, 6, 'backward');
    assert.equal(await page.evaluate(() => document.querySelector('.im-card[data-im-platform="telegram"] #im-token') === window.__tgToken2), true,
        'a WeChat update does not rebuild Telegram');

    api.failConnect('im_in_use');
    await tg.getByRole('button', { name: '下一步', exact: true }).click();
    const tgAlert = tg.locator('[role=alert]').filter({ hasText: '另建一个机器人' });
    await tgAlert.waitFor();
    assert.equal(await wc.getByText('已扫码，请在手机上确认', { exact: true }).count(), 1);
    assert.equal(await wc.locator('[role=alert]').filter({ hasText: '另建一个机器人' }).count(), 0,
        'the Telegram error stays in the Telegram card');

    api.updateWechatLogin({ state: 'wrong_digits' });
    await wc.getByText('数字不对，再看一眼手机', { exact: true }).waitFor();
    await tgAlert.waitFor();
    assert.equal(await wc.locator('input[name="digits"]').inputValue(), '24', 'the digits draft is kept across both cards');
    await assertInside(page);
}

async function wechatConversation(page, api) {
    api.includeWechatConversation();
    await openIm(page, true, false);
    const row = page.getByRole('button', { name: '来自微信 · 查微信天气', exact: true });
    await row.waitFor();
    const wechatRow = page.locator('.ai-talks li.ai-im-wechat');
    assert.equal(await wechatRow.count(), 1);
    assert.equal(await page.locator('.ai-talks li.ai-im').count(), 2);
    const mark = await wechatRow.locator('b').evaluate(node => {
        const style = getComputedStyle(node, '::before');
        return { content: style.content, width: style.width, height: style.height };
    });
    assert.notEqual(mark.content, 'none');
    assert.notEqual(mark.width, '0px');
    assert.equal(await wechatRow.locator('b img, b svg').count(), 0, 'the WeChat mark is not a logo image');
    await row.click();
    await page.waitForURL('**/ai#24');
    const label = page.locator('span.chat-scheduled-wechat');
    await label.getByText('来自微信', { exact: true }).waitFor();
    assert((await label.getAttribute('class')).includes('chat-scheduled'));

    await page.evaluate(() => localStorage.setItem('ivnc.lang', 'en'));
    await openIm(page, false, false);
    const rowEn = page.getByRole('button', { name: 'From WeChat · 查微信天气', exact: true });
    await rowEn.waitFor();
    await rowEn.click();
    await page.waitForURL('**/ai#24');
    await page.locator('span.chat-scheduled-wechat').getByText('From WeChat', { exact: true }).waitFor();
}

async function expiryReloadKeyboard(page, api) {
    api.setPairingTtl(2500);
    api.seedTelegramPairing('pairing');
    await openIm(page, true, true);
    const tg = card(page, 'telegram');
    await tg.locator('#im-token').waitFor();
    const token = tg.locator('#im-token');
    const half = TOKEN.slice(0, 18);
    await token.pressSequentially(half);
    await refreshAfter(page, api.broadcast);
    assert.equal(await tg.locator('#im-token').inputValue(), half, 'an im message keeps a half-typed token');
    await page.evaluate(() => window.dispatchEvent(new StorageEvent('storage', { key: 'ivnc.lang', newValue: 'en' })));
    await tg.getByRole('button', { name: 'Next', exact: true }).waitFor();
    assert.equal(await tg.locator('#im-token').inputValue(), half, 'a language change keeps a half-typed token');
    await page.evaluate(() => window.dispatchEvent(new StorageEvent('storage', { key: 'ivnc.lang', newValue: 'zh' })));
    await tg.getByRole('button', { name: '下一步', exact: true }).waitFor();
    await tg.locator('#im-token').fill(TOKEN);
    await tg.getByRole('button', { name: '下一步', exact: true }).press('Enter');
    await tg.locator('.im-qr').waitFor();
    await page.waitForFunction(() => document.activeElement?.dataset?.imKey === 'pairing-heading');
    const qrBox = await tg.locator('.im-qr').boundingBox();
    const openBox = await tg.getByRole('link', { name: '打开 Telegram' }).boundingBox();
    assert(openBox.y < qrBox.y, 'the Telegram link comes before the QR code on a phone');
    await tg.getByText('已过期', { exact: true }).waitFor({ timeout: 5000 });
    assert.equal(await tg.locator('.im-countdown').count(), 0);
    assert.equal(await tg.locator('.im-state-pairing').count(), 0, 'expired code is not still called waiting');
    await assertInside(page);
    await assertTouchTargets(page);
    api.setPairingTtl(600000);
    const beforeRenew = api.pairingLink();
    await tg.getByRole('button', { name: '换一个码', exact: true }).press('Enter');
    await tg.locator('.im-qr').waitFor();
    assert.equal(api.counts().codes, 1);
    assert.notEqual(api.pairingLink(), beforeRenew, 'a new pair code replaces the expired one');
    assert.equal(api.counts().pairingSerial, 3);
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'pairing-heading');
    await assertQr(page, api.pairingLink(), 'telegram');
    api.setStoredProxy('http://user:pass@127.0.0.1:7890');
    await page.reload();
    await tg.locator('.im-qr').waitFor();
    await tg.getByText('用手机扫码，或点链接，再点“开始”', { exact: true }).waitFor();
    assert.equal(await tg.locator('#im-proxy').inputValue(), 'http://127.0.0.1:7890');
    await tg.getByText('已保存账号密码', { exact: true }).waitFor();
    await assertQr(page, api.pairingLink(), 'telegram');
    await assertInside(page);
    await assertTouchTargets(page);
}

async function states(page, api) {
    api.makeConnected('http://user:pass@127.0.0.1:8080');
    await openIm(page, true, false);
    const tg = card(page, 'telegram');
    await tg.locator('.im-state-ok').getByText('正常', { exact: true }).waitFor();
    assert.equal(await tg.locator('.im-state-ok').getAttribute('role'), 'status');
    const color = selector => tg.locator(selector).evaluate(node => getComputedStyle(node).color);
    const okColor = await color('.im-state-ok');
    await tg.getByText('Alex', { exact: true }).waitFor();
    api.setState('offline');
    await tg.locator('.im-state-offline').getByText('连不上 Telegram，正在重试', { exact: true }).waitFor();
    assert.equal(await tg.locator('.im-state-offline').getAttribute('role'), 'status');
    await tg.getByText('连不上 Telegram；网络可能需要代理。', { exact: true }).waitFor();
    const offlineColor = await color('.im-state-offline');
    assert.notEqual(okColor, offlineColor, 'states differ by colour as well as words');
    await tg.getByRole('button', { name: '修改代理', exact: true }).press('Enter');
    const proxy = tg.locator('#im-proxy-edit');
    assert.equal(await proxy.inputValue(), 'http://127.0.0.1:8080');
    await tg.getByText('已保存账号密码', { exact: true }).waitFor();
    await tg.getByRole('button', { name: '保存代理', exact: true }).press('Enter');
    await tg.locator('.im-proxy-form').waitFor({ state: 'detached' });
    assert.deepEqual(api.puts.at(-1), { proxy: 'http://127.0.0.1:8080' });
    assert.equal(api.storedProxy(), 'http://user:pass@127.0.0.1:8080', 'the bare same address keeps saved credentials');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'edit-proxy');
    await tg.getByRole('button', { name: '修改代理', exact: true }).press('Enter');
    await tg.locator('#im-proxy-edit').fill('http://127.0.0.1:7777');
    await tg.getByRole('button', { name: '取消', exact: true }).press('Enter');
    await tg.locator('.im-proxy-form').waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'edit-proxy');
    assert.equal(api.puts.length, 1, 'cancelling proxy editing sends nothing');
    await tg.getByRole('button', { name: '修改代理', exact: true }).press('Enter');
    assert.equal(await tg.locator('#im-proxy-edit').inputValue(), 'http://127.0.0.1:8080', 'cancelling proxy editing discards the draft');
    await tg.locator('#im-proxy-edit').fill('http://127.0.0.1:8888');
    await tg.getByRole('button', { name: '保存代理', exact: true }).press('Enter');
    await tg.locator('.im-proxy-form').waitFor({ state: 'detached' });
    assert.equal(api.storedProxy(), 'http://127.0.0.1:8888');

    api.setState('token_invalid');
    await tg.locator('.im-state-token_invalid').getByText('token 失效', { exact: true }).waitFor();
    assert.equal(await tg.locator('.im-state-token_invalid').getAttribute('role'), 'status');
    assert.notEqual(okColor, await color('.im-state-token_invalid'));
    await tg.getByText('粘贴同一个机器人的新 token。绑定会继续，不需要重新扫码。', { exact: true }).waitFor();
    const replacement = tg.locator('#im-token');
    const half = NEW_TOKEN.slice(0, 15);
    await replacement.pressSequentially(half);
    await refreshAfter(page, api.broadcast);
    assert.equal(await tg.locator('#im-token').inputValue(), half, 'a message keeps a half-typed replacement token');
    await replacement.fill(NEW_TOKEN);
    await tg.getByRole('button', { name: '下一步', exact: true }).press('Enter');
    await tg.locator('.im-state-ok').getByText('正常', { exact: true }).waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.imKey), 'connected-heading');
    assert.equal(await tg.locator('.im-qr').count(), 0, 'a replacement token for the same bot does not pair again');
    assert.equal(api.posts.at(-1).token, NEW_TOKEN);
    assert.equal(api.posts.at(-1).proxy, 'http://127.0.0.1:8888');
    api.setState('in_use');
    await tg.locator('.im-state-in_use').getByText('这个机器人正被另一个程序使用', { exact: true }).waitFor();
    assert.equal(await tg.locator('.im-state-in_use').getAttribute('role'), 'status');
    assert.notEqual(okColor, await color('.im-state-in_use'));
}

async function errors(page, api) {
    await openIm(page, true, true);
    const tg = card(page, 'telegram');
    await tg.getByRole('button', { name: '连接', exact: true }).click();
    const token = tg.locator('#im-token');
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
        await tg.getByRole('button', { name: '下一步', exact: true }).click();
        const alert = tg.locator('[role=alert]').filter({ hasText: expected });
        await alert.waitFor();
        assert.equal(await tg.locator('#im-token').inputValue(), TOKEN, code + ' keeps the typed token');
        await assertInside(page);
    }
    api.failConnect('im_webhook');
    await tg.getByRole('button', { name: '下一步', exact: true }).click();
    await tg.getByText('这个机器人已连接到另一个服务。').waitFor();
    await assertInside(page);
    await assertTouchTargets(page);
    await tg.getByRole('button', { name: '断开那个服务并继续', exact: true }).click();
    await tg.locator('.im-qr').waitFor();
    assert.equal(api.posts.at(-1).remove_webhook, true);
    assert.equal(await tg.locator('#im-token').inputValue(), '');
    await assertInside(page);
    await assertTouchTargets(page);
}

async function english(page, api) {
    await openIm(page, false, true);
    assert.equal(await card(page, 'wechat').locator('.im-trial').innerText(), 'Trial');
    const tg = card(page, 'telegram');
    await tg.getByRole('button', { name: 'Connect', exact: true }).click();
    await tg.getByText('Paste the token it gives you here', { exact: true }).waitFor();
    await tg.getByText('Networks in mainland China usually need a proxy', { exact: true }).waitFor();
    await assertInside(page);
    await assertTouchTargets(page);
    const token = tg.locator('#im-token');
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
        await tg.getByRole('button', { name: 'Next', exact: true }).click();
        await tg.locator('[role=alert]').filter({ hasText: expected }).waitFor();
        assert.equal(await tg.locator('#im-token').inputValue(), TOKEN, code + ' keeps the typed token in English');
        await assertInside(page);
    }
    api.failConnect('im_webhook');
    await tg.getByRole('button', { name: 'Next', exact: true }).click();
    await tg.getByText('This bot is connected to another service.', { exact: false }).waitFor();
    await assertInside(page);
    await assertTouchTargets(page);
    await tg.getByRole('button', { name: 'Disconnect that service and continue', exact: true }).press('Enter');
    await tg.locator('.im-qr').waitFor();
    assert.equal(api.posts.at(-1).remove_webhook, true);
    assert.equal(await tg.locator('#im-token').inputValue(), '');
    await tg.getByText('Scan with your phone, or open the link, then select “Start”', { exact: true }).waitFor();
    await assertInside(page);
    await assertTouchTargets(page);
    const qrBox = await tg.locator('.im-qr').boundingBox();
    const openBox = await tg.getByRole('link', { name: 'Open Telegram' }).boundingBox();
    assert(openBox.y < qrBox.y);
    api.setState('offline');
    await tg.locator('.im-state-offline').getByText('Cannot reach Telegram; retrying', { exact: true }).waitFor();
    await tg.getByText('Telegram cannot be reached; the network may need a proxy.', { exact: true }).waitFor();
    api.setState('pairing');
    await tg.locator('.im-state-pairing').waitFor();
    api.pair();
    await tg.locator('.im-state-ok').getByText('OK', { exact: true }).waitFor();
    await tg.getByText(COMMANDS_EN, { exact: true }).waitFor();
    await assertInside(page);
    await assertTouchTargets(page);
}

async function wechatEnglish(page, api) {
    await openIm(page, false, true);
    await page.getByText('Send a message in a chat app, and the apps here will do it; results and pictures come back in the chat.', { exact: true }).waitFor();
    const wc = card(page, 'wechat');
    assert.equal(await wc.locator('h2').innerText(), 'WeChat\nTrial');
    await wc.getByText(WECHAT_PRIVACY_EN, { exact: true }).waitFor();
    await wc.getByRole('button', { name: 'Connect', exact: true }).click();
    await wc.getByText('Scan with WeChat on your phone, then confirm on the phone', { exact: true }).waitFor();
    await assertQr(page, api.wechatQr(), 'wechat');
    page.secrets.push(api.wechatQr());
    await wc.getByRole('button', { name: 'Cancel', exact: true }).waitFor();
    assert.equal(await page.locator('.im-countdown').count(), 0);
    api.updateWechatLogin({ state: 'digits' });
    await wc.getByText('Your phone shows a number. Enter it here', { exact: true }).waitFor();
    await wc.locator('input[name="digits"]').fill('1111');
    await wc.locator('input[name="digits"]').press('Enter');
    await wc.getByText('Wrong number. Check your phone again.', { exact: true }).waitFor();
    await wc.locator('input[name="digits"]').fill(WECHAT_DIGITS);
    await wc.locator('input[name="digits"]').press('Enter');
    await wc.locator('.im-state-ok').getByText('OK', { exact: true }).waitFor();
    await wc.getByText(COMMANDS_EN, { exact: true }).waitFor();
    const first = wc.locator('.im-callout-important');
    await first.getByText(WECHAT_FIRST_EN, { exact: true }).waitFor();
    assert.equal(await first.getAttribute('role'), 'status');
    await wc.getByRole('button', { name: 'Send a test message', exact: true }).click();
    await wc.getByText('Handed to WeChat. Check your phone.').waitFor();
    assert.equal(await wc.locator('.im-feedback').getAttribute('role'), 'status');
    const cardText = await wc.textContent();
    assert(!/sent|delivered/i.test(await wc.locator('.im-feedback').textContent()));

    api.setWechat({ last_message: Date.now() - 60000, can_send: false, waiting: 0, unconfirmed: false });
    const windowCallout = wc.locator('.im-callout-warn').filter({ hasText: WECHAT_WINDOW_EN });
    await windowCallout.waitFor();
    assert.equal(await windowCallout.textContent(), WECHAT_WINDOW_EN);
    api.setWechat({ can_send: true, waiting: 1, unconfirmed: false });
    await wc.getByText('1 message is waiting for you', { exact: true }).waitFor();
    api.setWechat({ waiting: 0, unconfirmed: true });
    await wc.locator('.im-callout-warn').filter({ hasText: WECHAT_UNCONFIRMED_EN }).waitFor();
    api.setWechat({ state: 'offline', can_send: false, unconfirmed: false });
    await wc.locator('.im-state-offline').getByText('Cannot reach WeChat; retrying', { exact: true }).waitFor();
    assert.equal(await wc.getByText(WECHAT_WINDOW_EN, { exact: true }).count(), 0);
    api.setWechat({ state: 'expired' });
    await wc.locator('.im-state-expired').getByText('Sign-in expired; scan again', { exact: true }).waitFor();
    assert.equal(await wc.getByText(WECHAT_WINDOW_EN, { exact: true }).count(), 0);
    await wc.getByRole('button', { name: 'Scan again', exact: true }).waitFor();
    await assertInside(page);
    await assertTouchTargets(page);
}

async function oldServer(page, api) {
    api.setOldServer(true);
    await openIm(page, true, true);
    assert.equal(await page.locator('.im-card').count(), 1);
    const tg = card(page, 'telegram');
    assert.equal(await tg.locator('h2').innerText(), 'Telegram');
    assert.equal(await page.locator('.im-trial').count(), 0);
    assert(!(await page.locator('#im').textContent()).includes('微信'));
    await tg.getByRole('button', { name: '连接', exact: true }).click();
    await tg.locator('.im-step').first().waitFor();
    assert.equal(await tg.locator('.im-step').count(), 3);
    await assertInside(page);
    await assertTouchTargets(page);
}

async function layout(page, api) {
    await openIm(page, true, true);
    await assertInside(page);
    await assertTouchTargets(page);
    const tg = card(page, 'telegram');
    await tg.getByRole('button', { name: '连接', exact: true }).click();
    const steps = await tg.locator('.im-step').evaluateAll(nodes => nodes.map(node => node.getBoundingClientRect().top));
    assert(steps[0] < steps[1] && steps[1] < steps[2], 'the three steps stay in order on a phone');
    await tg.locator('#im-token').fill(TOKEN);
    await tg.getByRole('button', { name: '下一步', exact: true }).click();
    await tg.locator('.im-qr').waitFor();
    await assertInside(page);
    await assertTouchTargets(page);
    api.pair();
    await page.locator('.im-card.im-connected[data-im-platform="telegram"]').waitFor();
    await assertInside(page);
    await assertTouchTargets(page);

    const wc = card(page, 'wechat');
    await wc.getByRole('button', { name: '连接', exact: true }).click();
    await wc.locator('.im-qr').waitFor();
    await assertQr(page, api.wechatQr(), 'wechat');
    page.secrets.push(api.wechatQr());
    await assertInside(page);
    await assertTouchTargets(page);
}

async function screenshotState(browser, base, { name, locale, width, height, prepare, useFixture }) {
    const shotApi = fixture();
    useFixture(shotApi);
    const mobile = width <= 390;
    const context = await browser.newContext({
        locale, timezoneId: 'Asia/Shanghai', viewport: { width, height }, hasTouch: mobile, isMobile: mobile,
    });
    context.setDefaultTimeout(6000);
    try {
        const page = await context.newPage();
        page.base = base;
        const errors = [];
        page.on('pageerror', error => errors.push(error.message));
        await prepare(page, shotApi, locale === 'zh-CN', mobile);
        await page.waitForTimeout(50);
        await page.screenshot({ path: path.join(repoRoot, 'target/im-shots', `${name}-${width}.png`) });
        assert.deepEqual(errors, []);
    } finally {
        await context.close();
    }
}

async function startWechatQr(page, zh = true) {
    const wc = card(page, 'wechat');
    await wc.getByRole('button', { name: zh ? '连接' : 'Connect', exact: true }).click();
    await wc.locator('.im-qr').waitFor();
}

async function focusWechatCard(page) {
    await page.evaluate(() => {
        const scroller = document.querySelector('#im');
        const target = document.querySelector('.im-card[data-im-platform="wechat"]');
        const top = scroller.getBoundingClientRect().top;
        scroller.scrollTop += target.getBoundingClientRect().top - top - 12;
    });
}

async function takeScreenshots(base, useFixture) {
    const dir = path.join(repoRoot, 'target/im-shots');
    mkdirSync(dir, { recursive: true });
    for (const file of readdirSync(dir)) {
        if (file.endsWith('.png')) unlinkSync(path.join(dir, file));
    }
    const browser = await engines.chromium.launch({ executablePath: process.env.CHROME_BIN });
    try {
        const states = [
            { name: 'zh-off', locale: 'zh-CN', prepare: async (page, api, zh, mobile) => {
                await openIm(page, zh, mobile);
            } },
            { name: 'zh-wechat-qr', locale: 'zh-CN', prepare: async (page, api, zh, mobile) => {
                await openIm(page, zh, mobile);
                await startWechatQr(page, zh);
            } },
            { name: 'zh-wechat-digits', locale: 'zh-CN', prepare: async (page, api, zh, mobile) => {
                await openIm(page, zh, mobile);
                await startWechatQr(page, zh);
                api.updateWechatLogin({ state: 'digits' });
                await card(page, 'wechat').getByText('手机上显示了一串数字，输入到这里', { exact: true }).waitFor();
                await focusWechatCard(page);
            } },
            { name: 'zh-wechat-first', locale: 'zh-CN', prepare: async (page, api, zh, mobile) => {
                api.makeWechatConnected({ last_message: null });
                await openIm(page, zh, mobile);
                await page.locator('.im-card.im-connected[data-im-platform="wechat"]').waitFor();
                await focusWechatCard(page);
            } },
            { name: 'zh-wechat-ok', locale: 'zh-CN', prepare: async (page, api, zh, mobile) => {
                api.makeWechatConnected();
                await openIm(page, zh, mobile);
                await page.locator('.im-card.im-connected[data-im-platform="wechat"]').waitFor();
                await focusWechatCard(page);
            } },
            { name: 'zh-wechat-unconfirmed', locale: 'zh-CN', prepare: async (page, api, zh, mobile) => {
                api.makeWechatConnected({ unconfirmed: true });
                await openIm(page, zh, mobile);
                await page.locator('.im-card.im-connected[data-im-platform="wechat"]').waitFor();
                await focusWechatCard(page);
            } },
            { name: 'zh-wechat-expired', locale: 'zh-CN', prepare: async (page, api, zh, mobile) => {
                api.makeWechatConnected({ state: 'expired' });
                await openIm(page, zh, mobile);
                await page.locator('.im-card.im-connected[data-im-platform="wechat"]').waitFor();
                await focusWechatCard(page);
            } },
            { name: 'zh-telegram-offline-pairing', locale: 'zh-CN', prepare: async (page, api, zh, mobile) => {
                api.seedTelegramPairing('offline');
                await openIm(page, zh, mobile);
                await card(page, 'telegram').locator('.im-state-offline').waitFor();
            } },
            { name: 'en-wechat-qr', locale: 'en-US', prepare: async (page, api, zh, mobile) => {
                await openIm(page, zh, mobile);
                await startWechatQr(page, zh);
            } },
            { name: 'en-wechat-ok', locale: 'en-US', prepare: async (page, api, zh, mobile) => {
                api.makeWechatConnected();
                await openIm(page, zh, mobile);
                await page.locator('.im-card.im-connected[data-im-platform="wechat"]').waitFor();
                await focusWechatCard(page);
            } },
        ];
        for (const width of [390, 1440]) {
            const height = width === 390 ? 844 : 900;
            for (const state of states) {
                await screenshotState(browser, base, { ...state, width, height, useFixture });
            }
        }
    } finally {
        await browser.close();
    }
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
            [telegramCorrections, 'zh-CN', { width: 390, height: 844 }, true],
            [preservation, 'zh-CN', { width: 1440, height: 900 }, false],
            [wechatLogin, 'zh-CN', { width: 390, height: 844 }, true],
            [wechatCancel, 'zh-CN', { width: 390, height: 844 }, true],
            [wechatLoginIssues, 'zh-CN', { width: 390, height: 844 }, true],
            [wechatConnected, 'zh-CN', { width: 360, height: 844 }, true],
            [sharedAnswers, 'zh-CN', { width: 390, height: 844 }, true],
            [bothCards, 'zh-CN', { width: 1440, height: 900 }, false],
            [wechatConversation, 'zh-CN', { width: 1440, height: 900 }, false],
            [errors, 'zh-CN', { width: 390, height: 844 }, true],
            [expiryReloadKeyboard, 'zh-CN', { width: 390, height: 844 }, true],
            [states, 'zh-CN', { width: 1440, height: 900 }, false],
            [english, 'en-US', { width: 390, height: 844 }, true],
            [wechatEnglish, 'en-US', { width: 390, height: 844 }, true],
            [oldServer, 'zh-CN', { width: 390, height: 844 }, true],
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
                            page.secrets = [];
                            page.on('pageerror', e => errors.push(e.message));
                            page.on('console', message => {
                                consoleTasks.push(Promise.all(message.args().map(arg => arg.jsonValue().catch(() => '')))
                                    .then(values => [message.text(), ...values.map(value =>
                                        typeof value === 'string' ? value : JSON.stringify(value) ?? '')].join(' ')));
                            });
                            await scenario(page, api);
                            const consoleText = await Promise.all(consoleTasks);
                            await assertTokenSafe(page, consoleText);
                            for (const secret of page.secrets) await assertSecretSafe(page, secret, consoleText);
                            assert.deepEqual(errors, []);
                        } finally {
                            if (errors.length) t.diagnostic(errors.join('\n'));
                            await context.close();
                        }
                    });
                }
            } finally { await browser.close(); }
        }
        if (process.env.IM_SHOTS === '1') {
            await t.test('screenshots', async () => {
                await takeScreenshots(base, next => { api = next; });
            });
        }
    } finally {
        sockets.close();
        await server.close();
        rmSync(work, { recursive: true, force: true });
    }
});
