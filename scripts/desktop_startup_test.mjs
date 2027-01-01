// Local page fixture for the production bundle. Run npm run build first.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';

const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { chromium, webkit } = require('playwright');
const dist = new URL('../web/ivnc/dist/', import.meta.url);

function attachMessage(message, expected) {
    const { owner, ...rest } = message;
    assert.equal(typeof owner, 'string');
    assert(owner.length >= 16);
    assert.deepEqual(rest, expected);
    return owner;
}

async function fixture(t, { nativeView = false, holdSignal = false, hasTouch = false, engine = chromium } = {}) {
    const requests = [];
    const server = createServer((req, res) => {
        const path = new URL(req.url, 'http://localhost').pathname;
        requests.push(path);
        res.setHeader('Cache-Control', 'no-store');
        if (path === '/' || path === '/app-view/token/') {
            res.setHeader('Content-Type', 'text/html');
            return res.end(readFileSync(new URL('index.html', dist)));
        }
        if (path.endsWith('.js') && !path.startsWith('/app-view/')) {
            res.setHeader('Content-Type', 'text/javascript');
            if (/-[\w-]{8}\.js$/.test(path)) res.setHeader('Cache-Control', 'private, max-age=31536000, immutable');
            return res.end(readFileSync(new URL(path.slice(1), dist)));
        }
        res.setHeader('Content-Type', 'application/json');
        if (path === '/clients') return res.end('{"webrtc_sessions":1,"ui_version":"a"}');
        if (path === '/ws-config') return res.end('{"upload_ack":1,"version":"0.0.0","ui_version":"a"}');
        if (holdSignal && path === '/ui-config') return res.end('{"features":{"agent":true}}');
        res.end(path === '/auth/session' ? '{"enabled":false}' : '{}');
    });
    // Leave the native view handshake unanswered until its frame goes away.
    if (nativeView) server.on('upgrade', (_, socket) => t.after(() => socket.destroy()));
    await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
    t.after(() => server.close());
    const browser = await engine.launch(engine === chromium ? { executablePath: process.env.CHROME_BIN } : {});
    t.after(() => browser.close());
    const mockSockets = ({ nativeView, holdSignal }) => {
        if (nativeView && window !== top) return;
        window.sockets = [];
        window.WebSocket = class extends EventTarget {
            static CONNECTING = 0;
            static OPEN = 1;
            readyState = 0;
            constructor(url) {
                super();
                this.path = new URL(url).pathname;
                sockets.push(this);
                if (holdSignal && this.path === '/webrtc/signaling/') return;
                queueMicrotask(() => {
                    const blocked = this.path === '/health' && !window.healthOnline;
                    this.readyState = blocked ? 3 : 1;
                    this.dispatchEvent(new Event(blocked ? 'error' : 'open'));
                    if (this.path === '/api/agent/ws') {
                        this.onopen();
                        if (window.holdAgentSnapshot) return;
                        this.onmessage({ data: JSON.stringify({ type: 'snapshot', configured: true,
                            task: { id: 1, state: 'running', request: 'Open a file', steps: [] } }) });
                    }
                });
            }
            send(data) {
                if (this.path === '/api/agent/ws') window.agentCommand = JSON.parse(data).type;
                if (data.startsWith('{') && JSON.parse(data).sdp?.type === 'offer') window.offer = this.path;
            }
            close() {}
        };
    };
    async function newPage() {
        const page = await browser.newPage({ serviceWorkers: 'block', hasTouch });
        await page.addInitScript(mockSockets, { nativeView, holdSignal });
        return page;
    }
    return { page: await newPage(), newPage, requests, origin: `http://127.0.0.1:${server.address().port}` };
}

async function restoreLink(page) {
    await page.evaluate(() => {
        window.healthOnline = true;
        window.dispatchEvent(new Event('online'));
    });
}

test('desktop and embedded views share modules and keep configuration and signaling scoped', async t => {
    const { page, requests, origin } = await fixture(t);
    await page.goto(origin);
    await page.waitForFunction(() => window.offer === '/webrtc/signaling/');
    const modules = () => requests.filter(path => path.endsWith('.js'));
    const initial = modules();
    assert(initial.some(path => path.startsWith('/ivnc-core-')));
    assert(initial.every(path => /-[\w-]{8}\.js$/.test(path)));
    await page.evaluate(() => {
        const frame = document.createElement('iframe');
        frame.src = '/app-view/token/?embed=1';
        document.body.appendChild(frame);
    });
    await page.waitForFunction(() => document.querySelector('iframe[src^="/app-view/"]').contentWindow.offer === '/app-view/token/webrtc');
    for (const path of ['ws-config', 'ui-config', 'api/render-status']) {
        assert(requests.includes('/' + path));
        assert(requests.includes('/app-view/token/' + path));
    }
    assert.deepEqual(modules(), initial);
    await page.goto(origin);
    await page.waitForFunction(() => window.offer);
    assert.deepEqual(modules(), initial);
    const ready = await page.evaluate(async () => {
        const ready = window.__ivncAuthReady;
        const auth = await import('/auth-client.js');
        return typeof auth.checkAuthentication === 'function' && ready === window.__ivncAuthReady;
    });
    assert(ready, 'the fixed proxy URL shares the existing auth module');
    assert.equal(requests.filter(path => path === '/auth/session').length, 3);
});

for (const base of ['/', '/app-view/token/']) {
    test(`startup requests each resource once before the desktop bundle arrives at ${base}`, async t => {
        const { page, requests, origin } = await fixture(t);
        let release;
        const gate = new Promise(resolve => { release = resolve; });
        await page.route('**/ivnc-core-*.js', async route => { await gate; await route.continue(); });
        const paths = ['/auth/session', base + 'ws-config', base + 'ui-config'];
        const received = paths.map(path => page.waitForResponse(origin + path, { timeout: 5000 }));
        await page.goto(origin + base, { waitUntil: 'commit' });
        try {
            await Promise.all(received);
            assert.equal(await page.evaluate(() => window.__ivncWebRTC), undefined);
        } finally { release(); }
        await page.waitForFunction(() => window.offer);
        for (const path of paths) assert.equal(requests.filter(p => p === path).length, 1, path);
    });
}

test('early config still honors a login challenge and tolerates a failed fetch', async t => {
    const { page, origin } = await fixture(t);
    await page.route('**/ws-config', route => route.abort());
    await page.goto(origin);
    await page.waitForFunction(() => window.offer);
    await page.route('**/ui-config', route => route.fulfill({ status: 401, headers: { 'x-ivnc-auth': 'required' } }));
    await page.route('**/auth/login?*', route => route.fulfill({ contentType: 'text/html', body: 'login' }));
    await page.goto(origin + '/app-view/token/');
    await page.waitForURL('**/auth/login?next=%2Fapp-view%2Ftoken%2F');
});

for (const result of ['open', 'error', 'timeout']) {
    test(`signaling has priority and a running task stays stoppable on ${result}`, async t => {
        const { page, origin } = await fixture(t, { holdSignal: true });
        page.setDefaultTimeout(5000);
        await page.clock.install();
        await page.goto(origin);
        await page.waitForFunction(() => window.sockets.length);
        await page.evaluate(() => document.querySelector('#terminal-btn').click());
        await page.clock.runFor(500);
        const paths = () => page.evaluate(() => sockets.map(s => s.path));
        assert.deepEqual(await paths(), ['/webrtc/signaling/']);
        if (result === 'timeout') await page.clock.runFor(3000);
        else await page.evaluate(result => {
            sockets[0].readyState = result === 'open' ? 1 : 3;
            sockets[0].dispatchEvent(new Event(result));
        }, result);
        assert.deepEqual((await paths()).slice(1).sort(), ['/api/agent/ws', '/terminal/ws']);
        await page.locator('.agent-capsule-action').filter({ hasText: /^(Stop|停止)$/ }).click();
        assert.equal(await page.evaluate(() => window.agentCommand), 'stop');
    });
}

test('startup reads the UI identity from ws-config and reloads once across alternating servers', async t => {
    const { page, origin, requests } = await fixture(t);
    let starts = 0;
    await page.route('**/ws-config', route => route.fulfill({
        json: { version: '0.0.0', ui_version: ++starts === 1 ? 'a' : 'b' },
    }));
    await page.route('**/clients', route => route.fulfill({
        json: { webrtc_sessions: starts, ui_version: starts === 1 ? 'b' : 'a' },
    }));
    await page.goto(origin);
    await page.waitForFunction(() => window.__ivncRecovery?.sessions === 2, undefined, { timeout: 5000 });
    assert(await page.evaluate(() => __ivncRecovery.check()));
    assert.equal(requests.filter(path => path === '/').length, 2);
});

test('production download notices and panel use the current view’s capability and prefix', async t => {
    const { page, origin } = await fixture(t);
    await page.setViewportSize({ width: 390, height: 810 });
    const file = { name: 'a.txt', id: 'YS50eHQ', size: 3, modified: Date.now() };
    await page.route('**/app-view/token/ws-config', route => route.fulfill({ json: { download: 1 } }));
    await page.route('**/app-view/token/api/downloads', route => route.fulfill({ json: { files: [file] } }));
    await page.goto(origin);
    await page.waitForFunction(() => window.offer);
    assert.equal(await page.locator('#download-btn').count(), 0);
    await page.goto(origin + '/app-view/token/');
    await page.waitForFunction(() => window.offer);
    await page.evaluate(file => window.__ivncWebRTC._onPeerDataChannelMessage({
        data: 'download,' + JSON.stringify({ count: 1, file }),
    }), file);
    const url = '/app-view/token/api/downloads/file?id=YS50eHQ';
    assert.equal(await page.locator('.download-action').getAttribute('href'), url);
    // The narrow toolbar keeps its room for the application tabs.
    assert.equal(await page.locator('.toolbar-more-menu #download-btn').count(), 1);
    await page.locator('.toolbar-more').click();
    await page.locator('#download-btn').click();
    assert.equal(await page.locator('.download-row').getAttribute('href'), url);
    await page.keyboard.press('Escape');
    assert(await page.locator('.toolbar-more:focus').count());
    assert.equal(await page.locator('.download-notice,.download-panel').count(), 0);
});

test('production picker and drop use the receiving view’s upload capability and report results', async t => {
    const { page, origin } = await fixture(t);
    await page.addInitScript(() => {
        localStorage.setItem('ivnc.lang', location.pathname === '/' ? 'en' : 'zh');
        window.events = [];
        addEventListener('message', event => {
            if (event.data?.type === 'fileUpload') events.push(event.data.payload);
        });
    });
    async function open(path) {
        await page.goto(origin + path);
        await page.waitForFunction(() => window.offer);
        await page.evaluate(() => {
            const rtc = window.__ivncWebRTC;
            window.sent = [];
            rtc._send_channel = { readyState: 'open', bufferedAmount: 0, send(data) {
                // Probes and input share this channel with the upload.
                if (typeof data === 'string' && !/^(upload,|FILE_UPLOAD_)/.test(data)) return;
                sent.push(typeof data === 'string' ? data : [...data]);
            } };
            window.reply = data => rtc._onPeerDataChannelMessage({
                data: 'upload,' + JSON.stringify(data), target: rtc._send_channel,
            });
        });
    }
    await open('/');
    await page.setInputFiles('#globalFileInput', [
        { name: '<i>bad', mimeType: 'text/plain', buffer: Buffer.from('a') },
        { name: 'ok', mimeType: 'text/plain', buffer: Buffer.from('b') },
    ]);
    await page.waitForFunction(() => window.sent.length === 1);
    assert.match(await page.evaluate(() => window.sent[0]), /^upload,/);
    assert.equal(await page.locator('.upload-toast-filename i').count(), 0);
    await page.evaluate(() => window.reply({ id: 1, status: 'failed', reason: 'disabled' }));
    await page.waitForFunction(() => window.sent.length === 2);
    assert.match(await page.locator('.upload-toast-error').textContent(), /disabled uploads/);
    await page.evaluate(() => window.reply({ id: 2, status: 'accepted' }));
    await page.waitForFunction(() => window.sent.length === 3);
    assert.deepEqual(await page.evaluate(() => window.sent[2]), [2, 0, 0, 0, 2, 98]);
    assert.equal(await page.locator('.upload-toast-percent').textContent(), '0%');
    await page.evaluate(() => window.reply({ id: 2, status: 'progress', written: 1 }));
    assert.equal(await page.locator('.upload-toast-percent').textContent(), '100%');
    assert.equal(await page.locator('.upload-toast.success').count(), 0);
    await page.evaluate(() => window.reply({ id: 2, status: 'done', written: 1 }));
    await page.waitForFunction(() => window.events.at(-1)?.status === 'end');
    assert.equal(await page.locator('.upload-toast.success').count(), 1);

    await open('/app-view/token/');
    await page.evaluate(() => {
        const dataTransfer = new DataTransfer();
        dataTransfer.items.add(new File(['abc'], 'old'));
        document.querySelector('#overlayInput').dispatchEvent(new DragEvent('drop', { dataTransfer }));
    });
    await page.waitForFunction(() => window.events.at(-1)?.status === 'unconfirmed');
    assert.deepEqual(await page.evaluate(() => window.sent), [
        'FILE_UPLOAD_START:old:3', [1, 97, 98, 99], 'FILE_UPLOAD_END:old',
    ]);
    assert.match(await page.locator('.upload-toast-title').textContent(), /旧版服务器无法确认/);
    assert.equal(await page.locator('.upload-toast.success').count(), 0);
});

async function terminalFixture(t, blockStorage = false) {
    const { page, origin } = await fixture(t);
    page.setDefaultTimeout(8000);
    const errors = [];
    page.on('pageerror', e => errors.push(e.message));
    t.after(() => assert.deepEqual(errors, []));
    await page.addInitScript(block => {
        localStorage.setItem('ivnc.lang', 'en');
        if (block) Object.defineProperty(window, 'sessionStorage', { get() { throw Error('denied'); } });
        const Signaling = WebSocket;
        window.terminals = [];
        window.WebSocket = class extends Signaling {
            static OPEN = 1;
            constructor(url) {
                super(url);
                if (this.path !== '/terminal/ws') return;
                this.url = url;
                this.sent = [];
                this.readyState = 1;
                terminals.push(this);
                window.ws = this;
                queueMicrotask(() => this.onopen());
            }
            send(data) {
                if (!this.sent) return super.send(data);
                this.sent.push(JSON.parse(data));
            }
            close() { this.readyState = 3; this.onclose?.(); }
            control(type, values = {}) { this.onmessage({ data: JSON.stringify({ type, ...values }) }); }
            ready(start = 0, replay = 0, modes = null, id = 'session-one') {
                this.end = start;
                this.control('ready', { id, generation: terminals.length, shell: '/bin/sh', start, replay, modes });
            }
            output(text) {
                const bytes = new TextEncoder().encode(text);
                const data = new ArrayBuffer(8 + bytes.length);
                new DataView(data).setBigUint64(0, BigInt(this.end += bytes.length));
                new Uint8Array(data, 8).set(bytes);
                this.onmessage({ data });
            }
            get inputs() { return this.sent.filter(m => m.type === 'input').map(m => m.data); }
            get ack() { return this.sent.filter(m => m.type === 'ack').at(-1)?.offset; }
        };
    }, blockStorage);
    await page.goto(origin);
    const open = async () => {
        await page.waitForSelector('#terminal-btn', { state: 'attached' });
        await page.evaluate(() => document.querySelector('#terminal-btn').click());
        await page.waitForFunction(() => window.ws?.sent?.length);
        await page.locator('.xterm-helper-textarea').focus();
    };
    await open();
    return { page, open };
}

test('terminal resumes after writes drain, reloads from zero and answers only live queries', async t => {
    const { page, open } = await terminalFixture(t);
    const owner = attachMessage(await page.evaluate(() => ws.sent[0]), { type: 'attach', id: null, offset: 0 });
    const query = '\x1b[6n\x1b[?6n\x1b[c\x1b[>c\x1b[?1$p\x1bP$qm\x1b\\\x1b]10;?\x07\x1b]4;1;?\x1b\\\x1b[?1004h';
    assert.equal(await page.evaluate(text => {
        ws.ready(0, new TextEncoder().encode(text).length);
        ws.output(text.slice(0, 2));
        return ws.ack;
    }, query), undefined);
    await page.keyboard.press('x');
    await page.evaluate(text => {
        ws.output(text.slice(2));
        ws.output('\x1b[6n');
    }, query);
    await page.waitForFunction(() => ws.ack === ws.end);
    const inputs = await page.evaluate(() => ws.inputs);
    assert.equal(inputs.length, 2);
    assert.equal(inputs[0], 'x');
    assert.match(inputs[1], /^\x1b\[\d+;\d+R$/);
    const offset = await page.evaluate(() => {
        ws.output('中');
        ws.close();
        document.dispatchEvent(new Event('visibilitychange'));
        return terminals[0].end;
    });
    await page.waitForFunction(() => terminals.length === 2 && ws.sent.length);
    assert.equal(attachMessage(await page.evaluate(() => ws.sent[0]), { type: 'attach', id: 'session-one', previous: 1, offset }), owner);
    assert.equal(await page.evaluate(() => new URL(ws.url).search), '');
    await page.evaluate(() => { ws.ready(terminals[0].end, terminals[0].end); ws.output('文'); });
    await page.waitForFunction(() => document.querySelector('.xterm-rows').textContent.includes('中文'));
    await page.reload();
    await open();
    assert.notEqual(attachMessage(await page.evaluate(() => ws.sent[0]), { type: 'attach', id: 'session-one', offset: 0 }), owner);
    await page.evaluate(() => {
        ws.ready(500, 503, '\x1b[?1049h\x1b[?1h\x1b[?25l');
        ws.output('alt');
    });
    await page.waitForFunction(() => ws.ack === 503);
    assert.equal(await page.locator('.web-terminal-status').textContent(), '/bin/sh');
    await page.keyboard.press('ArrowUp');
    assert.deepEqual(await page.evaluate(() => ws.inputs), ['\x1bOA']);
    await page.evaluate(() => ws.output('\x1b[?1049l'));
    await page.waitForFunction(() => document.querySelector('.xterm-rows').textContent.includes('output is not shown'));
});


test('the terminal keeps its panel and parsed offset but drops offline keystrokes', async t => {
    const { page } = await terminalFixture(t);
    let offline = true;
    await page.route('**/clients', route => offline ? route.abort() : route.continue());
    const owner = await page.evaluate(() => {
        ws.ready();
        ws.output('saved output');
        return ws.sent[0].owner;
    });
    await page.waitForFunction(() => ws.ack === ws.end);
    await page.evaluate(() => __ivncRecovery.check());
    await page.keyboard.press('x');
    await page.waitForFunction(() => ws.readyState === 3);
    assert.deepEqual(await page.evaluate(() => ws.inputs), []);
    assert.match(await page.locator('.xterm-rows').textContent(), /saved output/);
    offline = false;
    await restoreLink(page);
    await page.waitForFunction(() => terminals.length === 2 && ws.sent.length);
    assert.equal(attachMessage(await page.evaluate(() => ws.sent[0]), {
        type: 'attach', id: 'session-one', previous: 1, offset: 'saved output'.length,
    }), owner);
    assert.deepEqual(await page.evaluate(() => ws.inputs), []);
});

test('the desktop and terminal reserve the address while their WebSockets open', async t => {
    const { page, origin } = await fixture(t);
    await page.goto(origin);
    await openChannel(page);
    await page.evaluate(() => {
        // Hold real page handshakes at the transport boundary.
        window.handshakes = [];
        window.WebSocket = class extends EventTarget {
            static CONNECTING = 0;
            readyState = 0;
            constructor(url) {
                super();
                this.path = new URL(url).pathname;
                handshakes.push(this);
            }
            close() { this.closed = true; }
        };
        document.querySelector('#terminal-btn').click();
    });
    await page.waitForFunction(() => handshakes[0]?.path === '/terminal/ws');
    // A stalled poll exercises the WebSocket path. Fast refusals use fetch.
    await page.route('**/clients', () => {});
    await page.evaluate(() => window.dispatchEvent(new Event('offline')));
    await page.waitForFunction(() => __ivncRecovery.offline);
    const result = await page.evaluate(() => {
        const hint = () => window.dispatchEvent(new Event('online'));
        hint();
        const duringTerminal = handshakes.length;
        handshakes[0].dispatchEvent(new Event('open'));
        hint();
        const probe = handshakes.at(-1);
        __ivncWebRTC.signaling.connect();
        const closed = probe.closed;
        hint();
        return { duringTerminal, closed, paths: handshakes.map(socket => socket.path) };
    });
    assert.deepEqual(result, {
        duringTerminal: 1, closed: true, paths: ['/terminal/ws', '/health', '/webrtc/signaling/'],
    });
});

test('removing a connecting app iframe costs one handshake and leaves outage probes available', async t => {
    const { page, origin } = await fixture(t, { nativeView: true });
    await page.clock.install();
    await page.goto(origin);
    await openChannel(page);
    await page.evaluate(() => {
        window.view = document.createElement('iframe');
        view.src = '/app-view/token/?embed=1';
        document.body.appendChild(view);
    });
    await page.waitForFunction(() => view.contentWindow.__ivncWebRTC?.signaling._ws_conn?.readyState === 0);
    await page.evaluate(() => {
        window.socket = view.contentWindow.__ivncWebRTC.signaling._ws_conn;
        window.events = [];
        for (const type of ['open', 'error', 'close']) socket.addEventListener(type, () => events.push(type));
        view.remove();
        window.probes = 0;
        window.WebSocket = class extends WebSocket {
            constructor(url) {
                super(url);
                if (this.path === '/health') window.probes++;
            }
        };
    });
    await page.waitForFunction(() => socket.readyState === 3);
    await page.route('**/clients', () => {});
    await page.evaluate(() => window.dispatchEvent(new Event('offline')));
    await page.waitForFunction(() => __ivncRecovery.offline);
    await page.clock.runFor(35000);
    // One desktop success allows 20 failures, including the abandoned socket.
    assert.deepEqual(await page.evaluate(() => ({ events, probes })), { events: [], probes: 19 });
});

test('hidden terminal acknowledges bounded arrival before parsing without moving the resume offset', async t => {
    const { page } = await terminalFixture(t);
    await page.evaluate(() => ws.ready());
    const small = await page.evaluate(() => {
        Object.defineProperty(document, 'hidden', { configurable: true, value: true });
        ws.output('hidden');
        return { ack: ws.ack, end: ws.end };
    });
    assert.equal(small.ack, small.end);
    const large = await page.evaluate(() => {
        const before = ws.ack;
        ws.output('x'.repeat(8 * 1024 * 1024 + 1));
        return { before, ack: ws.ack, end: ws.end };
    });
    assert.equal(large.ack, large.before);
    assert(large.end > large.before + 8 * 1024 * 1024);
    // Parsing must never move the acknowledgement backwards or duplicate it.
    const acks = await page.evaluate(() => ws.sent.filter(m => m.type === 'ack').map(m => m.offset));
    assert.deepEqual(acks, [...acks].sort((a, b) => a - b));
    assert.equal(new Set(acks).size, acks.length);
    await page.evaluate(() => delete document.hidden);
});

test('the terminal retries when a network change cancels its check without an outage', async t => {
    const { page } = await terminalFixture(t);
    const owner = await page.evaluate(() => {
        ws.ready();
        window.changes = [];
        __ivncRecovery.onAvailability(up => changes.push(up));
        return ws.sent[0].owner;
    });
    const checks = await page.evaluate(() => {
        ws.close();
        const pending = __ivncRecovery.check(); // Join the terminal's pending /clients request.
        navigator.connection.dispatchEvent(new Event('change'));
        return Promise.all([pending, __ivncRecovery.check()]);
    });
    assert.deepEqual(checks, [false, true]);
    await page.waitForFunction(() => terminals.length === 2 && ws.sent.length, undefined, { timeout: 2000 });
    assert.deepEqual(await page.evaluate(() => changes), []);
    assert.equal(attachMessage(await page.evaluate(() => ws.sent[0]), {
        type: 'attach', id: 'session-one', previous: 1, offset: 0,
    }), owner);
});

test('same page keeps its owner across a retry after a lost ready message', async t => {
    const { page } = await terminalFixture(t);
    await page.evaluate(() => ws.ready());
    const owner = attachMessage(await page.evaluate(() => ws.sent[0]), { type: 'attach', id: null, offset: 0 });
    await page.evaluate(() => { ws.close(); window.dispatchEvent(new Event('online')); });
    await page.waitForFunction(() => terminals.length === 2 && ws.sent.length);
    const firstRetry = await page.evaluate(() => ws.sent[0]);
    assert.equal(firstRetry.previous, 1);
    assert.equal(firstRetry.owner, owner);
    // The server accepted that attach, but its ready message was lost. The
    // next automatic retry still uses the old generation and same owner.
    await page.evaluate(() => { ws.close(); window.dispatchEvent(new Event('online')); });
    await page.waitForFunction(() => terminals.length === 3 && ws.sent.length);
    const secondRetry = await page.evaluate(() => ws.sent[0]);
    assert.equal(secondRetry.previous, 1);
    assert.equal(secondRetry.owner, owner);
    await page.evaluate(() => { ws.ready(); ws.output('again'); });
    await page.waitForFunction(() => ws.ack === 5);
});

for (const [lang, prompt] of [
    ['en', 'Could not start the terminal. Click or press any key to retry.'],
    ['zh', '无法启动终端。点击或按任意键重试。'],
]) {
    test(`terminal startup details wrap inside the window and clear on retry (${lang})`, async t => {
        const { page } = await terminalFixture(t);
        const retry = page.locator('.web-terminal-retry');
        const header = page.locator('.web-terminal-status');
        const detail = `failed to spawn shell '/<b>shell</b>/${'w'.repeat(220)}': Permission denied (os error 13)`;
        await page.evaluate(detail => ws.control('error', { detail }), detail);
        await page.evaluate(lang => window.dispatchEvent(new StorageEvent('storage', {
            key: 'ivnc.lang', newValue: lang,
        })), lang);
        assert.equal(await header.textContent(), prompt);
        assert.equal(await retry.textContent(), prompt + detail);
        assert.equal(await retry.locator('b').count(), 0);
        const reason = retry.locator('small');
        assert.equal(await reason.textContent(), detail);
        for (const width of [1280, 390]) {
            await page.setViewportSize({ width, height: 800 });
            await page.waitForFunction(() => document.querySelector('.web-terminal-modal').getBoundingClientRect().right <= innerWidth);
            const layout = await reason.evaluate(el => {
                const button = el.parentElement;
                const box = el.closest('.web-terminal-modal').getBoundingClientRect();
                const range = new Range();
                range.selectNodeContents(button.firstChild);
                const promptBottom = range.getBoundingClientRect().bottom;
                range.selectNodeContents(el);
                const lines = [...range.getClientRects()];
                return {
                    smaller: parseFloat(getComputedStyle(el).fontSize) < parseFloat(getComputedStyle(button).fontSize),
                    below: lines[0].top > promptBottom,
                    wrapped: lines.at(-1).top > lines[0].top,
                    contained: lines.every(r => r.left >= box.left && r.right <= box.right
                        && r.top >= box.top && r.bottom <= box.bottom) && button.scrollWidth <= button.clientWidth,
                };
            });
            assert.deepEqual(layout, { smaller: true, below: true, wrapped: true, contained: true }, `${width}px`);
        }

        await page.keyboard.press('r');
        await page.waitForFunction(() => terminals.length === 2 && ws.sent.length);
        await page.evaluate(() => ws.control('error')); // Older server.
        assert.equal(await retry.textContent(), prompt);
        assert.equal(await header.textContent(), prompt);
        assert.equal(await reason.count(), 0);
        await retry.click();
        await page.waitForFunction(() => terminals.length === 3 && ws.sent.length);
        await page.evaluate(detail => ws.control('error', { detail }), detail);
        assert.equal(await reason.textContent(), detail);
        await retry.click();
        await page.waitForFunction(() => terminals.length === 4 && ws.sent.length);
        await page.evaluate(() => ws.ready());
        assert.equal(await header.textContent(), '/bin/sh');
        assert.equal(await retry.isHidden(), true);
        assert.equal(await retry.textContent(), '');
        assert.deepEqual(await page.evaluate(() => terminals.flatMap(s => s.inputs)), []);
    });
}

test('terminal keeps an in-memory id, drops offline typing and waits for manual takeover', async t => {
    const { page } = await terminalFixture(t, true);
    await page.evaluate(() => {
        ws.ready();
        ws.control('ping');
        ws.control('displaced');
        window.dispatchEvent(new Event('online'));
        document.dispatchEvent(new Event('visibilitychange'));
        document.querySelector('#web-terminal-minimize').click();
        document.querySelector('#terminal-btn').click();
    });
    const retry = page.locator('.web-terminal-retry');
    assert.match(await retry.textContent(), /take it back/);
    assert.equal(await page.evaluate(() => terminals.length), 1);
    assert.equal(await page.evaluate(() => ws.sent.at(-1).type), 'pong');
    await page.locator('.xterm-helper-textarea').focus();
    await page.keyboard.press('r');
    await page.waitForFunction(() => terminals.length === 2 && ws.sent.length);
    attachMessage(await page.evaluate(() => ws.sent[0]), { type: 'attach', id: 'session-one', offset: 0 });
    await page.evaluate(() => { ws.control('full'); window.dispatchEvent(new Event('online')); });
    assert.match(await retry.textContent(), /8 terminal sessions/);
    await retry.click();
    await page.waitForFunction(() => terminals.length === 3 && ws.sent.length);
    await page.evaluate(() => {
        ws.ready();
        ws.close();
        document.querySelector('.xterm-helper-textarea').dispatchEvent(new InputEvent('input', {
            inputType: 'insertText', data: 'lost', bubbles: true
        }));
        window.dispatchEvent(new Event('online'));
    });
    await page.waitForFunction(() => terminals.length === 4 && ws.sent.length);
    assert.match(await page.locator('.web-terminal-status').textContent(), /Disconnected/);
    await page.evaluate(() => {
        terminals[2].control('displaced');
        ws.ready(0, 0, null, 'new-session');
        ws.output('fresh');
    });
    await page.waitForFunction(() => ws.ack === 5);
    assert.deepEqual(await page.evaluate(() => terminals.flatMap(s => s.inputs)), []);
    await page.waitForFunction(() => document.querySelector('.xterm-rows').textContent.includes('Session ended'));
    await page.evaluate(() => ws.control('exit'));
    await page.waitForFunction(() => terminals.length === 5 && ws.sent.length);
    assert.equal(await page.evaluate(() => ws.sent[0].offset), 0);
    await page.evaluate(() => window.dispatchEvent(new Event('ivnc-auth-ended')));
    assert.equal(await page.evaluate(() => ws.readyState), 3);
});

async function shellExitFixture(t) {
    const { page } = await terminalFixture(t);
    const start = Date.now();
    await page.clock.install({ time: start });
    await page.clock.pauseAt(start + 1000);
    async function exitAfter(ms, ...frames) {
        await page.evaluate(() => ws.ready(0, 0, null, `shell-${terminals.length}`));
        // Move wall time without firing timers, as in a throttled background tab.
        if (ms) await page.clock.setSystemTime(await page.evaluate(() => Date.now()) + ms);
        await page.evaluate(frames => {
            for (const frame of frames) ws.output(frame);
            ws.control('exit');
        }, frames);
        await page.clock.runFor(500);
        return page.evaluate(() => terminals.length);
    }
    return { page, exitAfter };
}

test('three quick shell exits pause until retry and show only the last shell line in either language', async t => {
    const { page, exitAfter } = await shellExitFixture(t);
    const retry = page.locator('.web-terminal-retry');
    const header = page.locator('.web-terminal-status');
    const line = '<b>失败</b> ' + 'x'.repeat(289) + '🙂';
    assert.equal(await exitAfter(0), 2);
    assert.equal(await exitAfter(0), 3);
    assert.equal(await exitAfter(2000, 'earlier\r\n\x1b[31m', line + 'extra\x1b[0m\r\n \r\n'), 3);
    assert.equal(await retry.isVisible(), true);
    assert.equal(await retry.locator('small').textContent(), line);
    assert.equal(await retry.locator('b').count(), 0);
    for (const [lang, prompt] of [
        ['en', 'The shell exits right after starting. Click or press any key to retry.'],
        ['zh', 'Shell 启动后立即退出。点击或按任意键重试。'],
    ]) {
        await page.evaluate(lang => window.dispatchEvent(new StorageEvent('storage', {
            key: 'ivnc.lang', newValue: lang,
        })), lang);
        assert.equal(await header.textContent(), prompt);
        assert.equal(await retry.textContent(), prompt + line);
    }
    await page.evaluate(() => {
        window.dispatchEvent(new Event('online'));
        document.dispatchEvent(new Event('visibilitychange'));
    });
    await page.clock.runFor(3000);
    assert.equal(await page.evaluate(() => terminals.length), 3);

    await page.keyboard.press('r');
    await page.clock.runFor(50);
    assert.equal(await page.evaluate(() => terminals.length), 4);
    assert.equal(await page.evaluate(() => ws.sent[0].offset), 0);
    assert.equal(await retry.textContent(), '');
    assert.equal(await exitAfter(0), 5);
    assert.equal(await exitAfter(0, 'previous shell'), 6);
    assert.equal(await exitAfter(0), 6);
    assert.equal(await retry.isVisible(), true);
    assert.equal(await retry.locator('small').count(), 0);
    assert.deepEqual(await page.evaluate(() => terminals.flatMap(s => s.inputs)), []);
});

test('a shell lasting over two seconds restarts and resets the quick exit count', async t => {
    const { page, exitAfter } = await shellExitFixture(t);
    assert.equal(await exitAfter(0), 2);
    assert.equal(await exitAfter(0), 3);
    assert.equal(await exitAfter(2001), 4);
    assert.equal(await exitAfter(0), 5);
    assert.equal(await exitAfter(0), 6);
    assert.equal(await page.locator('.web-terminal-retry').isHidden(), true);
});

// Supply only the transport. Input, recovery, playback status and toolbar
// routing are the production bundle in the loaded desktop and its iframe.
async function firstPicture(frame) {
    await frame.waitForFunction(() => window.offer);
    await frame.evaluate(() => {
        const rtc = window.__ivncWebRTC;
        window.sent = [];
        window.now = 1000;
        performance.now = () => window.now;
        rtc.peerConnection.setRemoteDescription = async () => {};
        rtc.signaling._ws_conn.dispatchEvent(new MessageEvent('message', {
            data: JSON.stringify({ sdp: { type: 'answer', sdp: 'v=0\r\n' }, input_ms: 10000 }),
        }));
        const video = document.querySelector('#stream');
        Object.defineProperties(video, { videoWidth: { value: 1280 }, videoHeight: { value: 720 } });
        video.dispatchEvent(new Event('resize'));
        rtc.onplaybackstatechange({ state: 'playing', firstFrame: true });
        window.openInput = () => {
            const channel = rtc._send_channel;
            Object.defineProperty(channel, 'readyState', { value: 'open' });
            channel.send = message => sent.push(message);
            channel.dispatchEvent(new Event('open'));
            channel.dispatchEvent(new Event('open'));
            return sent.filter(m => /^(live,|kd,|ku,|m2?,|t,)/.test(m));
        };
    });
}

test('the first picture accepts one click, keys and text in order with their original age', async t => {
    const { page, origin } = await fixture(t);
    await page.goto(origin + '/app-view/token/');
    await page.waitForFunction(() => window.offer);
    await page.keyboard.press('z'); // No picture yet.
    await firstPicture(page);
    await page.mouse.move(150, 180);
    await page.mouse.move(200, 180);
    await page.evaluate(() => window.now += 100);
    await page.mouse.click(240, 200);
    await page.evaluate(() => window.now += 50);
    await page.keyboard.press('a');
    const messages = await page.evaluate(() => {
        window.now += 10;
        __ivncInput.virtualCommitText('早');
        window.now += 1200;
        return openInput();
    });
    assert.equal(messages.length, 6, messages.join(' '));
    assert.match(messages[0], /^live,10100,m,\d+,\d+,0,0$/);
    assert.equal(messages[1], messages[0].replace(/,0,0$/, ',1,0'));
    assert.equal(messages[2], messages[0]);
    assert.deepEqual(messages.slice(3), ['live,10150,kd,97', 'live,10150,ku,97', 'live,10160,t,早']);
    await page.keyboard.press('b');
    assert.deepEqual(await page.evaluate(() => sent.filter(m => m.startsWith('live,')).slice(6)),
        ['live,11360,kd,98', 'live,11360,ku,98']);
});

test('a tap before the channel opens preserves both button transitions', async t => {
    const { page, origin } = await fixture(t, { hasTouch: true });
    await page.goto(origin);
    await firstPicture(page);
    await page.touchscreen.tap(200, 180);
    await page.waitForFunction(() => !__ivncInput.buttonMask);
    const messages = await page.evaluate(() => openInput());
    assert.equal(messages.length, 2);
    assert.match(messages[0], /^live,10000,m,\d+,\d+,1,0$/);
    assert.equal(messages[1], messages[0].replace(/,1,0$/, ',0,0'));
});

test('relative moves keep the final position on each side of a button press', async t => {
    const { page, origin } = await fixture(t);
    await page.goto(origin);
    await firstPicture(page);
    const messages = await page.evaluate(() => {
        for (const event of ['m2,5,0,0,0', 'm2,2,-4,0,0', 'm2,0,0,1,0',
            'm2,1,3,1,0', 'm2,-2,3,1,0', 'm2,0,0,0,0']) {
            __ivncInput.send(event);
            window.now += 10;
        }
        return openInput();
    });
    assert.deepEqual(messages, ['live,10010,m2,7,-4,0,0', 'live,10020,m2,0,0,1,0',
        'live,10040,m2,-1,6,1,0', 'live,10050,m2,0,0,0,0']);
});

test('a tap cancelled by blur cannot release a later button on the open channel', async t => {
    const { page, origin } = await fixture(t, { hasTouch: true });
    await page.clock.install();
    await page.goto(origin);
    await firstPicture(page);
    await page.clock.pauseAt(new Date(await page.evaluate(() => Date.now() + 1000)));
    await page.touchscreen.tap(200, 180);
    assert.deepEqual(await page.evaluate(() => {
        window.dispatchEvent(new Event('blur'));
        window.dispatchEvent(new Event('focus'));
        return openInput();
    }), []);
    await page.mouse.move(220, 180);
    await page.mouse.down();
    await page.clock.runFor(100);
    assert.equal(await page.evaluate(() => __ivncInput.buttonMask), 1);
    await page.mouse.up();
});

test('the startup queue expires at 3.5 seconds and never resumes on a replacement peer', async t => {
    const { page, origin } = await fixture(t);
    await page.goto(origin);
    await firstPicture(page);
    await page.keyboard.press('a');
    await page.evaluate(() => window.now += 1);
    await page.keyboard.press('b');
    assert.deepEqual(await page.evaluate(() => { window.now += 3499; return openInput(); }),
        ['live,10001,kd,98', 'live,10001,ku,98']);
    await page.evaluate(() => { window.offer = null; __ivncWebRTC.reset(); });
    await firstPicture(page);
    await page.keyboard.press('c');
    await page.mouse.click(200, 200);
    assert.deepEqual(await page.evaluate(() => openInput()), []);
});

for (const kind of ['blur', 'hidden', 'offline', 'failure', 'channel error']) {
    test(`first-frame input and held keys/buttons are discarded on ${kind}`, async t => {
        const { page, origin } = await fixture(t);
        await page.goto(origin);
        await firstPicture(page);
        await page.keyboard.down('a');
        await page.mouse.move(180, 180);
        await page.mouse.down();
        const result = await page.evaluate(kind => {
            const held = () => [Object.keys(__ivncInput._keyDownList).length, __ivncInput.buttonMask];
            const before = held();
            if (kind === 'failure') __ivncWebRTC.onconnectionstatechange('failed');
            if (kind === 'channel error') __ivncWebRTC._send_channel.dispatchEvent(new Event('error'));
            if (kind === 'blur') window.dispatchEvent(new Event('blur'));
            if (kind === 'offline') window.dispatchEvent(new Event('offline'));
            if (kind === 'hidden') {
                Object.defineProperty(document, 'hidden', { value: true, configurable: true });
                document.dispatchEvent(new Event('visibilitychange'));
                delete document.hidden;
                document.dispatchEvent(new Event('visibilitychange'));
            }
            return { before, after: held(), sent: openInput() };
        }, kind);
        assert.deepEqual(result, { before: [1, 1], after: [0, 0], sent: [] });
    });
}

test('moving an embedded view to preview drops input and cannot queue new presses', async t => {
    const { page, origin } = await fixture(t);
    await page.goto(origin);
    await page.evaluate(() => {
        window.view = document.createElement('iframe');
        view.src = '/app-view/token/?embed=1';
        document.body.appendChild(view);
        window.present = active => view.contentWindow.postMessage({
            type: 'ivnc-view-active', active, preview: !active, visible: true,
        }, location.origin);
    });
    await page.waitForFunction(() => view.contentWindow.offer);
    const frame = page.frames().find(f => f !== page.mainFrame());
    await page.evaluate(() => present(true));
    await frame.waitForFunction(() => window.__ivncViewActive);
    await firstPicture(frame);
    assert(await frame.evaluate(() => __ivncInput.virtualKeyPress(97)));
    await page.evaluate(() => present(false));
    await frame.waitForFunction(() => !window.__ivncViewActive);
    assert.equal(await frame.evaluate(() => __ivncInput.virtualKeyPress(98)), false);
    await page.evaluate(() => present(true));
    await frame.waitForFunction(() => window.__ivncViewActive);
    assert.deepEqual(await frame.evaluate(() => openInput()), []);
});

async function openChannel(frame) {
    await frame.waitForFunction(() => window.offer);
    await frame.evaluate(() => {
        const rtc = window.__ivncWebRTC;
        window.sent = [];
        const channel = rtc._send_channel = {
            readyState: 'open', bufferedAmount: 0,
            send(message) { sent.push(message); },
            close() { this.readyState = 'closed'; },
        };
        window.receive = data => rtc._onPeerDataChannelMessage({ target: channel, data });
        rtc.ondatachannelopen();
        receive('input_capabilities,{"key_repeat":1,"input_ms":123}');
        rtc.onplaybackstatechange({ state: 'playing' });
        document.querySelector('#overlayInput').focus();
    });
}

for (const kind of ['shared', 'remote']) {
    test(`${kind} upload keeps the queue, percentage and cancel button across channel recovery`, async t => {
        const { page, origin } = await fixture(t);
        page.setDefaultTimeout(6000);
        const zh = kind === 'shared';
        await page.addInitScript(zh => localStorage.setItem('ivnc.lang', zh ? 'zh' : 'en'), zh);
        let loads = 0;
        await page.route('**/app-view/token/ws-config', route => {
            loads++;
            return route.fulfill({ json: { upload_ack: 1 } });
        });
        await page.route('**/api/apps/a/view', route => route.fulfill({ json: { url: '/app-view/token/' } }));
        await page.goto(origin + '/?app=a');
        await openChannel(page);
        await page.evaluate(kind => {
            setInterval(() => receive('probe,1'), 500);
            __ivncWebRTC.ontaskbarupdate({ windows: [], apps: [
                { id: 'a', name: kind, kind, status: kind === 'shared' ? 'running' : 'connected' },
            ] });
        }, kind);
        const view = await (await page.locator('.app-stream.active iframe').elementHandle()).contentFrame();
        await openChannel(view);
        const reply = data => view.evaluate(data => receive('upload,' + JSON.stringify(data)), data);
        const commands = () => view.evaluate(() => sent.filter(m => typeof m === 'string' && m.startsWith('upload,'))
            .map(m => JSON.parse(m.slice(7))));
        const chunk = async () => {
            await view.waitForFunction(() => sent.some(m => m instanceof Uint8Array));
            return view.evaluate(() => [...sent.find(m => m instanceof Uint8Array).slice(5)]);
        };
        const select = (...names) => page.setInputFiles('#globalFileInput',
            names.map(name => ({ name, mimeType: 'text/plain', buffer: Buffer.from('abcd') })));
        const cancel = view.getByRole('button', { name: zh ? '取消上传' : 'Cancel upload', exact: true });
        await select('first', 'next');
        await cancel.waitFor();
        await reply({ id: 1, status: 'accepted', resume: 'token', written: 0 });
        assert.deepEqual(await chunk(), [97, 98, 99, 100]);
        await reply({ id: 1, status: 'progress', written: 2 });
        await view.evaluate(() => {
            window.offer = null;
            __ivncWebRTC.recovery.retry();
        });
        await view.waitForFunction(() => window.offer);
        assert.match(await view.locator('.upload-toast-title').textContent(), zh ? /断开.*自动继续/ : /lost.*resume automatically/);
        assert.equal(await view.locator('.upload-toast-percent').textContent(), '50%');
        if (zh) await cancel.click();
        await openChannel(view);
        assert.deepEqual((await commands())[0], { action: 'start', id: 2, name: 'first', size: 4, resume: 'token' });
        if (!zh) {
            await reply({ id: 2, status: 'accepted', resume: 'token', written: 3 });
            assert.deepEqual(await chunk(), [100]);
            assert.equal(await view.locator('.upload-toast-percent').textContent(), '75%');
            await cancel.click();
        }
        assert.deepEqual((await commands())[1], { action: 'abort', id: 2 });
        assert.equal((await commands())[2].name, 'next');
        await reply({ id: 3, status: 'accepted', resume: 'next', written: 0 });
        await view.waitForFunction(() => sent.some(m => m instanceof Uint8Array && m[4] === 3));
        await reply({ id: 3, status: 'progress', written: 4 });
        await reply({ id: 3, status: 'done', written: 4 });
        await view.locator('.upload-toast.success button').click();
        assert.equal((await commands()).at(-1).action, 'end');
        await select('full');
        await cancel.waitFor();
        await reply({ id: 4, status: 'failed', reason: 'no_space' });
        assert.match(await view.locator('.upload-toast-error').textContent(), zh ? /空间不足.*1 GiB/ : /Not enough space.*1 GiB/);
        assert.equal(loads, 1);
        assert.equal(await page.locator('.upload-toast').count(), 0);
    });
}

test('loss blocks input on the old channel and announces each transition once', async t => {
    const { page, origin, requests } = await fixture(t);
    page.setDefaultTimeout(7000);
    const errors = [];
    page.on('pageerror', e => errors.push(e.message));
    let offline = true;
    await page.route('**/clients', route => offline ? route.abort() : route.continue());
    await page.goto(origin);
    await openChannel(page);
    await page.evaluate(() => {
        const live = document.querySelector('.video-container [aria-live=polite]');
        window.announcements = [];
        new MutationObserver(() => announcements.push(live.textContent)).observe(live, { childList: true });
    });
    await page.keyboard.down('a');
    const inputs = () => page.evaluate(() => sent.filter(m => m.startsWith('live,')).map(m => {
        const [, stamp, ...message] = m.split(',');
        return { stamp: Number(stamp), message: message.join(',') };
    }));
    const before = await inputs();
    assert.deepEqual(before.map(i => i.message), ['kd,97']);
    assert(before[0].stamp >= 123);
    await page.waitForFunction(() => document.querySelector('#status-display').textContent === 'Connection lost. Reconnecting…');
    assert.equal(await page.locator('#network-quality .toolbar-network-warning').textContent(), 'Offline');
    assert.equal(await page.locator('#playButton').isVisible(), false);
    await page.keyboard.up('a');
    await page.keyboard.press('b');
    await page.mouse.click(200, 200);
    assert.deepEqual(await page.evaluate(() => Object.keys(__ivncInput._keyDownList)), []);
    assert.equal(await page.evaluate(() => __ivncInput.virtualKeyPress(99)), false);
    assert.deepEqual(await inputs(), before);
    assert(await page.evaluate(() => sent.includes('kr')));
    offline = false;
    await restoreLink(page);
    await page.waitForFunction(() => document.querySelector('#status-display').textContent === 'Reconnecting…');
    await page.evaluate(() => receive('network,{"input_ms":456}'));
    await page.keyboard.press('d');
    const after = (await inputs()).slice(before.length);
    assert.deepEqual(after.map(i => i.message), ['kd,100', 'ku,100']);
    assert(after.every(i => Number.isInteger(i.stamp) && i.stamp >= 456));
    assert.equal(await page.locator('#status-display').isVisible(), false);
    assert.notEqual(await page.locator('#network-quality .toolbar-network-warning').textContent(), 'Offline');
    assert.deepEqual(await page.evaluate(() => announcements), ['Connection lost. Reconnecting…', 'Connection restored.']);
    assert.equal(requests.filter(path => path === '/').length, 1);
    await page.evaluate(() => receive('force_disconnect,one'));
    assert.match(await page.locator('#status-display').textContent(), /administrator/);
    assert.equal(await page.evaluate(() => __ivncWebRTC.peerConnection), null);
    assert.deepEqual(errors, []);
});

test('active view keeps its frame while offline and renews only on confirmed expiry', async t => {
    const { page, origin } = await fixture(t);
    page.setDefaultTimeout(7000);
    let offline = false, opens = 0, heads = 0;
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.route('**/api/apps/a/view', route => {
        opens++;
        return route.fulfill({ json: { url: '/app-view/token/' } });
    });
    await page.route('**/app-view/token/', route => {
        if (route.request().method() !== 'HEAD') return route.continue();
        heads++;
        return route.fulfill({ status: 410 });
    });
    await page.route('**/clients', route => offline ? route.abort() : route.continue());
    await page.goto(origin + '/?app=a');
    await openChannel(page);
    await page.evaluate(() => {
        setInterval(() => receive('probe,8'), 500);
        __ivncWebRTC.ontaskbarupdate({ windows: [], apps: [{ id: 'a', name: 'Shared', kind: 'shared', status: 'running' }] });
    });
    const frame = page.locator('.app-stream.active iframe');
    await frame.waitFor();
    const view = await (await frame.elementHandle()).contentFrame();
    await openChannel(view);
    offline = true;
    assert(await view.evaluate(() => __ivncRecovery === window.parent.__ivncRecovery));
    await view.waitForFunction(() => document.querySelector('#status-display').textContent === 'Connection lost. Reconnecting…');
    await page.waitForFunction(() => document.querySelector('#network-quality .toolbar-network-warning').textContent === 'Offline');
    assert.equal(await page.locator('.taskbar-app-dot.connecting').count(), 1);
    assert.equal(await page.locator('.app-stream-status').isVisible(), false);
    assert.equal(opens, 1);
    assert.equal(heads, 0);
    offline = false;
    await restoreLink(page);
    await view.waitForFunction(() => window.offer && !window.receive);
    assert.equal(heads, 1);
    assert.equal(opens, 2);
    assert.equal(await page.locator('#network-quality .toolbar-network-warning').textContent(), 'Offline');
    await view.evaluate(() => __ivncWebRTC.signaling._ws_conn.dispatchEvent(new MessageEvent('message', {
        data: JSON.stringify({ ivnc_revoked: true, reason: 'revoked' }),
    })));
    await page.locator('.taskbar-app-dot.ended').waitFor({ state: 'attached' });
    assert.match(await page.locator('.app-stream-status').textContent(), /withdrawn/);
    assert.equal(await view.locator('#status-display').isVisible(), false);
    await restoreLink(page);
    await page.waitForTimeout(1200);
    assert.equal(opens, 2);
    assert.deepEqual(errors, []);
});

test('parent resumes a pending view retry as soon as the shared check succeeds', async t => {
    const { page, origin } = await fixture(t);
    let offline = false, opens = 0;
    await page.route('**/clients', route => offline ? route.abort() : route.continue());
    await page.route('**/api/apps/a/view', route => {
        if (++opens === 1) return route.fulfill({ status: 503, json: {} });
        return route.fulfill({ json: { url: '/app-view/token/' } });
    });
    await page.goto(origin + '/?app=a');
    await openChannel(page);
    await page.evaluate(() => {
        setInterval(() => receive('probe,1'), 500);
        __ivncWebRTC.ontaskbarupdate({ windows: [], apps: [{ id: 'a', name: 'Shared', kind: 'shared', status: 'running' }] });
    });
    await page.locator('.taskbar-app-dot.ended').waitFor({ state: 'attached' });
    offline = true;
    // Cancel any /clients request that already reached the online route.
    await page.evaluate(() => window.dispatchEvent(new Event('offline')));
    await page.waitForFunction(() => __ivncRecovery.offline);
    await page.waitForTimeout(1200);
    assert.equal(opens, 1);
    offline = false;
    const retry = page.waitForRequest('**/api/apps/a/view', { timeout: 800 });
    await restoreLink(page);
    await retry;
    await page.locator('.app-stream.active iframe').waitFor();
    assert.equal(opens, 2);
});

test('a clean close during an offer retries promptly, explicit refusal needs the button', async t => {
    const { page, origin } = await fixture(t);
    await page.goto(origin);
    await page.waitForFunction(() => window.offer);
    await page.evaluate(() => {
        const rtc = window.__ivncWebRTC;
        window.offer = null;
        rtc.signaling._ws_conn.dispatchEvent(new CloseEvent('close', { code: 1001 }));
    });
    await page.waitForFunction(() => window.offer, undefined, { timeout: 2000 });
    await page.evaluate(() => {
        const socket = window.__ivncWebRTC.signaling._ws_conn;
        window.offer = null;
        socket.dispatchEvent(new MessageEvent('message', { data: 'ERROR SESSION_ERROR: IVNC_VIDEO_UNSUPPORTED' }));
        socket.dispatchEvent(new CloseEvent('close', { code: 1000 }));
    });
    await page.waitForTimeout(1200);
    assert.equal(await page.evaluate(() => window.offer), null);
    await page.locator('#playButton').click({ timeout: 2000 });
    await page.waitForFunction(() => window.offer, undefined, { timeout: 2000 });
});

test('only a confirmed authentication failure navigates to login', async t => {
    const { page, origin } = await fixture(t);
    let loggedOut = false;
    await page.route('**/clients', route => loggedOut
        ? route.fulfill({ status: 401, headers: { 'x-ivnc-auth': 'required' } }) : route.abort());
    await page.goto(origin);
    await page.waitForFunction(() => window.__ivncRecovery);
    await page.evaluate(() => __ivncRecovery.check());
    await page.evaluate(() => window.dispatchEvent(new StorageEvent('storage', { key: 'ivnc-auth:' + location.host })));
    assert.equal(page.url(), origin + '/');
    loggedOut = true;
    await restoreLink(page);
    await page.waitForURL(/\/auth\/login/, { timeout: 5000 });
});

// Feed the production player a decoded size and the same display message a
// second viewer receives. This fixture has no media server or management API.
async function showDesktop(frame, overrides = {}) {
    await frame.evaluate(overrides => {
        const video = document.getElementById('stream');
        const state = { protocol: 1, revision: 4, scale: 1.5, locked: false,
            desktop: { width: 1920, height: 1080 }, encoded: { width: 1280, height: 720 }, ...overrides };
        Object.defineProperties(video, {
            videoWidth: { configurable: true, value: state.encoded.width },
            videoHeight: { configurable: true, value: state.encoded.height },
        });
        receive('display,' + JSON.stringify(state));
        video.dispatchEvent(new Event('resize'));
    }, overrides);
}

async function mainWindows(page, visible = true) {
    await page.evaluate(visible => __ivncWebRTC.ontaskbarupdate({
        windows: visible ? [{id:0, title:'Editor', focused:true}] : [], apps:[],
    }), visible);
}

test('legacy desktop fit respects logical size and lock, applies and undoes only on click', async t => {
    const { page, origin } = await fixture(t);
    page.setDefaultTimeout(6000);
    await page.route('**/auth/session', route => route.fulfill({json:{
        enabled:true, authenticated:true, kind:'session', csrf:'fit-csrf'
    }}));
    await page.route('**/ui-config', route => route.fulfill({json:{features:{console:true}}}));
    const writes = [];
    await page.route('**/api/console/display', route => {
        assert.equal(route.request().method(), 'PUT');
        assert.equal(route.request().headers()['x-ivnc-csrf'], 'fit-csrf');
        const { width, height, scale, revision } = route.request().postDataJSON();
        writes.push(route.request().postDataJSON());
        return route.fulfill({json:{desktop:{width,height},scale,revision:revision+1}});
    });
    await page.setViewportSize({width:1024,height:740});
    await page.goto(origin);
    await openChannel(page);
    await mainWindows(page);
    const box = page.locator('.display-notice');
    await showDesktop(page);
    assert.equal(await box.count(), 0, 'exactly 0.8 logical size');
    await page.setViewportSize({width:640,height:740});
    await box.getByText('Changes the desktop for all connections.').waitFor();
    assert.deepEqual(writes, [], 'exactly half size offers advice only');
    await showDesktop(page, {locked:true});
    await page.setViewportSize({width:320,height:740});
    await showDesktop(page, {locked:true});
    assert.equal(await box.count(), 0);
    await showDesktop(page);
    await box.waitFor();
    assert.match(await box.innerText(), /The picture is small on this screen/);
    const bounds = await box.boundingBox();
    assert(bounds.x >= 0 && bounds.x + bounds.width <= 320);
    const toolbar = await page.evaluate(() => parseFloat(getComputedStyle(document.getElementById('app')).getPropertyValue('--ivnc-toolbar-height')));
    assert.deepEqual(writes, []);
    await box.getByRole('button', {name:'Fit to this screen'}).press('Enter');
    await box.getByRole('button', {name:'Undo'}).waitFor();
    assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Undo');
    const desktop = {width:400, height:Math.floor((740-toolbar) * 400 / 320 / 2) * 2};
    assert.deepEqual(writes, [{...desktop,scale:1,revision:4}]);
    await showDesktop(page, {desktop, scale:1, revision:5});
    await page.keyboard.press('Enter');
    await box.waitFor({state:'detached'});
    assert.deepEqual(writes[1], {width:1920,height:1080,scale:1.5,revision:5});
    assert.equal(await page.evaluate(() => localStorage.getItem('ivnc.display-auto-fit.v1')), null);
    await page.reload();
    await openChannel(page);
    await mainWindows(page);
    await showDesktop(page);
    await box.waitFor();
    assert.equal(writes.length, 2);
});

test('desktop fit notice waits for a window and only times out Undo while idle', async t => {
    const { page, origin } = await fixture(t);
    page.setDefaultTimeout(6000);
    await page.route('**/ui-config', route => route.fulfill({json:{features:{console:true}}}));
    await page.route('**/api/console/display', route => route.fulfill({json:{revision:5}}));
    await page.setViewportSize({width:390,height:760});
    await page.goto(origin);
    await openChannel(page);
    await mainWindows(page, false);
    await showDesktop(page);
    const box = page.locator('.display-notice');
    assert.equal(await box.count(), 0);
    assert.equal(await page.evaluate(() => localStorage.getItem('ivnc.display-fit.v2:main')), null);
    await mainWindows(page);
    await box.waitFor();
    await page.clock.install();
    await page.clock.fastForward(16_000);
    await box.getByRole('button', {name:'Fit to this screen'}).click();
    const undo = box.getByRole('button', {name:'Undo'});
    await undo.waitFor();
    await undo.hover();
    await page.clock.fastForward(16_000);
    assert(await undo.isVisible(), 'pointer over the notice keeps Undo available');
    await page.mouse.move(1, 500);
    assert(await undo.evaluate(el => el !== document.activeElement), 'a mouse click does not pin Undo');
    await undo.focus();
    await page.clock.fastForward(16_000);
    assert(await undo.isVisible(), 'keyboard focus keeps Undo available');
    await undo.blur();
    await page.clock.fastForward(14_000);
    assert(await undo.isVisible());
    await page.clock.fastForward(1_000);
    assert.equal(await box.count(), 0);
});

test('desktop fit notice targets only an active local worker, reports conflicts and never manages app views', async t => {
    const { page, origin } = await fixture(t);
    page.setDefaultTimeout(6000);
    await page.addInitScript(() => localStorage.setItem('ivnc.lang', 'zh'));
    await page.route('**/ui-config', route => route.fulfill({json:{features:{console:true}}}));
    await page.route('**/api/apps/*/view', route => route.fulfill({json:{url:'/app-view/token/'}}));
    const writes = [];
    await page.route('**/api/console/display**', route => {
        writes.push(new URL(route.request().url()).search);
        return route.fulfill({status:409,json:{error:'stale'}});
    });
    await page.setViewportSize({width:390,height:760});
    const box = page.locator('.display-notice');
    for (const kind of ['remote', 'shared']) {
        await page.goto(origin + '/?app=' + kind);
        await openChannel(page);
        await page.evaluate(kind => __ivncWebRTC.ontaskbarupdate({ windows: [], apps: [
            { id:kind, name:kind, kind, status:kind==='shared'?'running':'connected' }
        ] }), kind);
        const frame = await (await page.locator('.app-stream.active iframe').elementHandle()).contentFrame();
        await openChannel(frame);
        await showDesktop(frame, kind === 'remote' ? selectionState(baseSelection, 'other-phone') : {});
        await frame.evaluate(() => parent.postMessage({type:'ivnc-view-state',view:location.pathname,state:'connected'},location.origin));
        await page.locator('.taskbar-app-dot.connected').waitFor({state:'attached'});
        assert.equal(await page.evaluate(() => window.__ivncLocalDisplayId()), kind === 'shared' ? kind : '');
        assert.equal(await frame.locator('.display-notice').count(), 0);
        if (kind === 'remote') {
            assert.equal(await box.count(), 0);
        } else {
            assert.equal(await box.count(), 0, 'nothing to fit before the first window');
            assert.equal(await page.evaluate(() => localStorage.getItem('ivnc.display-fit.v2:app:shared')), null);
            await mainWindows(frame);
            await box.getByRole('button', {name:'适配此屏幕'}).waitFor();
            await frame.evaluate(() => parent.postMessage({type:'ivnc-view-state',view:location.pathname,state:'connected',playback:'playing'},location.origin));
            const windowNotice = state => frame.evaluate(state => parent.postMessage({type:'ivnc-view-window',view:location.pathname,state},location.origin), state);
            await windowNotice('closed');
            await page.locator('.window-notice.shown').waitFor();
            assert(await box.isHidden(), 'one notice at a time');
            await windowNotice(null);
            await box.getByRole('button', {name:'适配此屏幕'}).click();
            await box.getByText(/桌面已变更/).waitFor();
            assert.deepEqual(writes, ['?app_id=shared']);
            await box.getByRole('button', {name:'关闭'}).click();
        }
    }
    await page.goto(origin + '/app-view/token/');
    await openChannel(page);
    await mainWindows(page);
    await showDesktop(page, selectionState(baseSelection, 'other-phone'));
    assert.equal(await box.count(), 0);
    assert.equal(writes.length, 1);
});

test('desktop fit notice tolerates blocked storage and disabled management', async t => {
    const { page, origin, requests } = await fixture(t);
    page.setDefaultTimeout(6000);
    let enabled = false;
    await page.route('**/ui-config', route => route.fulfill({json:{features:{console:enabled}}}));
    for (enabled of [false, true]) {
        await page.goto(origin);
        await openChannel(page);
        await page.setViewportSize({width:390,height:760});
        await page.evaluate(() => Object.defineProperty(window,'localStorage',{get(){throw new Error('denied')}}));
        await mainWindows(page);
        await showDesktop(page, selectionState(baseSelection, enabled ? null : 'other-phone'));
        const box = page.locator('.display-notice');
        if (enabled) {
            await box.getByRole('button', {name:'Close'}).click();
            await showDesktop(page);
        }
        assert.equal(await box.count(), 0);
        assert(!requests.includes('/api/console/display'));
    }
});

const baseSelection = { width: 1920, height: 1080, scale: 1 };
function selectionState(selection = baseSelection, fit = null, revision = 1) {
    const { width, height, scale } = selection;
    return { runtime: 'one', base: baseSelection, fit, revision, scale, locked: false,
        desktop: { width, height }, encoded: { width, height } };
}

// Contexts share a compositor but have independent preferences. Explicitly
// deliver broadcasts so we can interleave focus, input and channel recovery.
async function fitClients(t, engine, { agent = false, holdSignal = false } = {}) {
    const { page: phone, newPage, origin } = await fixture(t, { engine, holdSignal });
    const computer = await newPage();
    const writes = [], errors = [];
    let state = selectionState();
    for (const page of [phone, computer]) {
        page.setDefaultTimeout(6000);
        page.on('pageerror', error => errors.push(error.message));
        await page.route('**/ui-config', route => route.fulfill({ json: { features: { console: true, agent } } }));
        await page.route('**/api/console/display**', route => {
            const request = route.request();
            if (request.method() === 'PUT') {
                const body = request.postDataJSON();
                writes.push(body);
                const revision = body.revision + 1;
                state = selectionState(body.base ? state.base : body, body.fit || null, revision);
            }
            return route.fulfill({ json: state });
        });
    }
    t.after(() => assert.deepEqual(errors, []));
    await phone.setViewportSize({ width: 390, height: 760 });
    async function open(page, initial = state) {
        await page.goto(origin);
        await openChannel(page);
        // Rapid reloads can interrupt the first /clients response in WebKit.
        await page.waitForFunction(() => window.__ivncRecovery?.sessions === 1);
        await mainWindows(page);
        await showDesktop(page, initial);
    }
    const broadcast = () => Promise.all([phone, computer].map(page => showDesktop(page, state)));
    return { phone, computer, origin, writes, open, broadcast, state: () => state };
}

const refocus = page => page.evaluate(() => window.dispatchEvent(new Event('focus')));
const nextWrite = page => page.waitForResponse(r => r.request().method() === 'PUT' && r.url().includes('/api/console/display'));
const afterLayout = page => page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));

async function openFitApps(page, origin, initial = 'a') {
    await page.route('**/api/apps/*/view', route => route.fulfill({ json: { url: '/app-view/token/' } }));
    await page.goto(origin + '/?app=' + initial);
    await openChannel(page);
    await page.evaluate(() => __ivncWebRTC.ontaskbarupdate({
        windows: [], apps: ['a', 'b'].map(id => ({ id, name: id, kind: 'shared', status: 'running' })),
    }));
}

async function connectFitApp(page, id, state = selectionState()) {
    const iframe = page.locator('.app-stream.active iframe[title="' + id + '"]');
    if (!await iframe.count()) await page.locator('[data-key="app:' + id + '"]').evaluate(el => el.click());
    const frame = await (await iframe.elementHandle()).contentFrame();
    await openChannel(frame);
    await mainWindows(frame);
    await showDesktop(frame, state);
    await frame.evaluate(() => parent.postMessage({ type: 'ivnc-view-state', view: location.pathname, state: 'connected' }, location.origin));
    await page.waitForFunction(id => window.__ivncLocalDisplayId() === id, id);
    await afterLayout(page);
    return frame;
}

for (const engine of [chromium, webkit]) {
    test(`auto-fit replaces a previous phone fit below Chrome's minimum in ${engine.name()}`, async t => {
        const { phone, open, writes } = await fitClients(t, engine);
        await phone.addInitScript(() => localStorage.setItem('ivnc.display-auto-fit.v1', '1'));
        const narrow = selectionState({ width: 390, height: 724, scale: 1 }, 'old-phone');
        await Promise.all([nextWrite(phone), open(phone, narrow)]);
        assert.equal(writes[0].width, 400, 'the old size is within 10% but too narrow for file choosers');
    });

    test(`desktop fit notice covers laptop sizes and yields to overlays in ${engine.name()}`, async t => {
        const { computer, open, writes } = await fitClients(t, engine);
        const notice = computer.locator('.display-notice');
        const sizes = [[1366, 641], [1536, 730], [1440, 789], [1512, 861], [1920, 945], [2560, 1305],
            [541, 760], [540, 760], [390, 760]];
        for (const [width, height] of sizes) {
            await computer.setViewportSize({ width, height });
            await open(computer);
            await afterLayout(computer);
            if (width >= 1920) {
                assert.equal(await notice.count(), 0, String(width));
                continue;
            }
            await notice.getByText('The picture is small on this screen').waitFor();
            const box = await notice.boundingBox();
            assert(Math.abs(box.x + box.width / 2 - width / 2) <= 1);
            if (width <= 540) assert(box.y >= 0 && box.y <= 12);
            else {
                const toolbar = await computer.locator('.taskbar').boundingBox();
                const gap = toolbar.y - box.y - box.height;
                assert(gap >= 0 && gap <= 16, `gap at ${width}: ${gap}`);
            }
            for (const cls of ['upload-toast', 'download-panel', 'toolbar-more-menu', 'toolbar-hover-preview']) {
                const overlay = await computer.evaluateHandle(cls => {
                    const el = document.createElement('div');
                    el.className = cls;
                    document.body.append(el);
                    return el;
                }, cls);
                assert(await notice.isHidden(), cls);
                await overlay.evaluate(el => el.remove());
                assert(await notice.isVisible(), cls);
            }
        }
        assert.deepEqual(writes, []);
        assert.deepEqual(await computer.evaluate(() => Object.keys(localStorage).filter(k => k.startsWith('ivnc.display-fit.'))), []);
    });

    test(`desktop fit notice yields to an application's upload and its result in ${engine.name()}`, async t => {
        const { phone, origin, writes } = await fitClients(t, engine);
        await phone.route('**/app-view/token/ws-config', route => route.fulfill({ json: { upload_ack: 1 } }));
        await openFitApps(phone, origin);
        const frame = await connectFitApp(phone, 'a');
        const notice = phone.locator('.display-notice');
        await notice.waitFor();
        await phone.setInputFiles('#globalFileInput', { name: 'empty.txt', mimeType: 'text/plain', buffer: Buffer.alloc(0) });
        await frame.locator('.upload-toast').waitFor();
        assert(await notice.isHidden());
        await frame.evaluate(() => {
            receive('upload,{"id":1,"status":"accepted","written":0}');
            receive('upload,{"id":1,"status":"done","written":0}');
        });
        const close = frame.locator('.upload-toast.success button');
        await close.waitFor();
        assert(await notice.isHidden());
        await close.click();
        await notice.waitFor();
        assert.equal(await phone.evaluate(() => localStorage.getItem('ivnc.display-fit.v2:app:a')), null);
        assert.deepEqual(writes, []);
    });

    test(`desktop fit notice shares moderate dismissal across apps but keeps strong advice in ${engine.name()}`, async t => {
        const { computer, origin, writes } = await fitClients(t, engine);
        const notice = computer.locator('.display-notice');
        const activate = id => computer.locator('[data-key="app:' + id + '"]').evaluate(el => el.click());
        await computer.setViewportSize({ width: 1366, height: 641 });
        await openFitApps(computer, origin);
        await connectFitApp(computer, 'a');
        await notice.waitFor();
        const state = selectionState(baseSelection, null, 7);
        const b = await connectFitApp(computer, 'b', { ...state, pending: baseSelection });
        assert.equal(await notice.count(), 0, 'wait for B to finish resizing');
        await showDesktop(b, state);
        await notice.waitFor();
        await activate('a');
        await notice.waitFor();
        const toast = await b.evaluateHandle(() =>
            document.body.appendChild(Object.assign(document.createElement('div'), { className: 'upload-toast' })));
        assert(await notice.isVisible(), 'an upload in the previous frame no longer hides the notice');
        await activate('b');
        assert(await notice.isHidden(), 'the notice follows uploads in B');
        await toast.evaluate(el => el.remove());
        await notice.waitFor();
        assert.deepEqual(writes, []);
        const [fit] = await Promise.all([
            nextWrite(computer), notice.getByRole('button', { name: 'Fit to this screen' }).click(),
        ]);
        assert.equal(new URL(fit.url()).search, '?app_id=b');
        assert.equal(writes[0].revision, state.revision);
        await notice.getByRole('button', { name: 'Undo' }).waitFor();
        await computer.evaluate(() => localStorage.removeItem('ivnc.display-auto-fit.v1'));
        await activate('a');
        assert.equal(await notice.count(), 0, 'Fit ends the offer on this page even after turning off auto-fit');

        await openFitApps(computer, origin);
        await connectFitApp(computer, 'a');
        await notice.waitFor();
        await connectFitApp(computer, 'b');
        await notice.getByRole('button', { name: 'Close' }).press('Escape');
        await activate('a');
        assert.equal(await notice.count(), 0, 'Escape ends the offer for all apps on this page');
        await openFitApps(computer, origin, 'b');
        await connectFitApp(computer, 'b');
        await notice.getByRole('button', { name: 'Close' }).click();
        await openFitApps(computer, origin);
        await connectFitApp(computer, 'a');
        assert.equal(await notice.count(), 0, 'closing in B also silences moderate advice in A after reload');
        await computer.setViewportSize({ width: 390, height: 760 });
        await notice.getByRole('button', { name: 'Close' }).click();
        await connectFitApp(computer, 'b');
        await notice.waitFor();
        assert.equal(await computer.evaluate(() => localStorage.getItem('ivnc.display-fit.v2:app:a')), '1');
        assert.equal(await computer.evaluate(() => localStorage.getItem('ivnc.display-fit.v2:app:b')), null);
        assert.equal(writes.length, 1, 'only Fit changes the desktop');
    });

    test(`desktop fit notice skips both ranges for an opted-out app in ${engine.name()}`, async t => {
        const { computer, origin, writes } = await fitClients(t, engine);
        await computer.setViewportSize({ width: 1366, height: 641 });
        await openFitApps(computer, origin);
        await computer.evaluate(() => {
            localStorage.setItem('ivnc.display-auto-fit.v1', '1');
            localStorage.setItem('ivnc.display-auto-fit.v1:app:a', '0');
        });
        await connectFitApp(computer, 'a');
        const notice = computer.locator('.display-notice');
        assert.equal(await notice.count(), 0, 'moderate');
        await computer.setViewportSize({ width: 390, height: 760 });
        await afterLayout(computer);
        assert.equal(await notice.count(), 0, 'strong');
        await computer.evaluate(() => localStorage.removeItem('ivnc.display-auto-fit.v1'));
        await refocus(computer);
        await notice.waitFor();
        assert.deepEqual(writes, []);
    });

    test(`desktop fit notice remembers moderate Undo only after success in ${engine.name()}`, async t => {
        const { computer, phone, open, writes, state } = await fitClients(t, engine);
        for (const page of [computer, phone]) {
            await page.setViewportSize({ width: 1366, height: 641 });
            await open(page);
            const notice = page.locator('.display-notice');
            await notice.getByRole('button', { name: 'Fit to this screen' }).click();
            const undo = notice.getByRole('button', { name: 'Undo' });
            await undo.waitFor();
            await showDesktop(page, state());
            const preferences = () => page.evaluate(() => [
                localStorage.getItem('ivnc.display-auto-fit.v1'), localStorage.getItem('ivnc.display-fit.v2:moderate'),
            ]);
            assert.deepEqual(await preferences(), ['1', null]);
            if (page === phone) {
                await page.route('**/api/console/display', route => route.fulfill({ status: 409, json: { error: 'stale' } }));
                await undo.click();
                await notice.getByText(/This desktop changed/).waitFor();
                assert.deepEqual(await preferences(), ['1', null]);
            } else {
                await undo.click();
                await notice.waitFor({ state: 'detached' });
                assert.deepEqual(await preferences(), [null, '1']);
                assert.deepEqual(writes[1], { base: true, revision: 2 });
                await open(page);
                await afterLayout(page);
                assert.equal(await notice.count(), 0, 'no repeat offer after reload');
            }
        }
    });

    test(`device fit accepted in one application fits the next and restores unwanted sizes in ${engine.name()}`, async t => {
        const { computer, origin, writes, state } = await fitClients(t, engine);
        await computer.setViewportSize({ width: 1366, height: 641 });
        await computer.addInitScript(() => localStorage.setItem('ivnc.lang', 'zh'));
        await openFitApps(computer, origin);
        await computer.evaluate(() => localStorage.setItem('ivnc.display-auto-fit.v1:main', '0'));
        const a = await connectFitApp(computer, 'a');
        const notice = computer.locator('.display-notice');
        assert.equal(await notice.locator('small').innerText(), '适用于此设备上的所有应用，可在设置中关闭。其他设备打开时会恢复各自的大小。');
        await notice.getByRole('button', { name: '适配此屏幕' }).click();
        await notice.getByRole('button', { name: '撤销' }).waitFor();
        assert.equal(await computer.evaluate(() => localStorage.getItem('ivnc.display-auto-fit.v1:main')), '0');
        assert.equal(await computer.evaluate(() => localStorage.getItem('ivnc.display-auto-fit.v1:app:a')), null);
        await showDesktop(a, state());
        const [response, b] = await Promise.all([nextWrite(computer), connectFitApp(computer, 'b')]);
        assert.equal(new URL(response.url()).search, '?app_id=b');
        assert.deepEqual(writes[1], writes[0]);
        assert.equal(await notice.count(), 0);
        const fitted = state();
        await showDesktop(b, fitted);
        await computer.evaluate(() => localStorage.setItem('ivnc.display-auto-fit.v1:app:a', '0'));
        const activate = id => computer.locator('[data-key="app:' + id + '"]').evaluate(el => el.click());
        const [restore] = await Promise.all([nextWrite(computer), activate('a')]);
        assert.equal(new URL(restore.url()).search, '?app_id=a');
        assert.deepEqual(writes[2], { base: true, revision: 2 }, 'an opt-out overrides the device preference');
        await showDesktop(a, state());
        await refocus(computer);
        await afterLayout(computer);
        assert.equal(writes.length, 3);
        await computer.evaluate(() => localStorage.removeItem('ivnc.display-auto-fit.v1'));
        const [other] = await Promise.all([nextWrite(computer), activate('b')]);
        assert.equal(new URL(other.url()).search, '?app_id=b');
        assert.deepEqual(writes[3], { base: true, revision: 2 }, 'this device no longer wants its own fit');
    });

    test(`device fit keeps both matching layouts with a docked AI panel in ${engine.name()}`, async t => {
        const { computer, open, writes, state } = await fitClients(t, engine, { agent: true });
        const notice = computer.locator('.display-notice');
        await computer.route('**/api/agent/conversations', route => route.fulfill({ json: { conversations: [] } }));
        await computer.setViewportSize({ width: 1920, height: 945 });
        await open(computer);
        const toggle = computer.locator('#agent-toggle');
        await toggle.click();
        await computer.waitForFunction(() => document.documentElement.style.getPropertyValue('--ivnc-sidebar-width') === '380px');
        assert.equal(await notice.count(), 0);
        await computer.setViewportSize({ width: 1700, height: 945 });
        await afterLayout(computer);
        assert.equal(await notice.count(), 0, 'only the docked width falls below 0.8');
        await computer.setViewportSize({ width: 1366, height: 641 });
        await notice.waitFor();
        const box = await notice.boundingBox();
        assert(Math.abs(box.x + box.width / 2 - (1366 - 380) / 2) <= 1);
        await computer.setViewportSize({ width: 1700, height: 945 });
        await notice.waitFor({ state: 'detached' });
        await toggle.click();
        await computer.evaluate(() => localStorage.setItem('ivnc.display-auto-fit.v1:main', '1'));
        await Promise.all([nextWrite(computer), refocus(computer)]);
        assert.equal(writes[0].width, 1700, 'an existing per-desktop choice works on its own');
        await showDesktop(computer, state());
        await toggle.click();
        await refocus(computer);
        await afterLayout(computer);
        assert.equal(writes.length, 1, 'opening the panel and focusing leaves the wider fit alone');
        await computer.setViewportSize({ width: 1366, height: 641 });
        await afterLayout(computer);
        await Promise.all([nextWrite(computer), refocus(computer)]);
        assert.equal(writes[1].width, 1366 - 380, 'a different screen uses the currently available area');
        await showDesktop(computer, state());
        await refocus(computer);
        await afterLayout(computer);
        assert.equal(writes.length, 2, 'the narrower fit also matches');
    });

    test(`device fit waits at most 1.5 seconds for the first agent snapshot or close in ${engine.name()}`, async t => {
        const { computer, origin, writes } = await fitClients(t, engine, { agent: true, holdSignal: true });
        await computer.addInitScript(() => { window.holdAgentSnapshot = true; });
        await computer.clock.install();
        for (const end of ['snapshot', 'close', 'timeout', 'disabled']) {
            if (end === 'disabled') await computer.route('**/ui-config', route => route.fulfill({ json: { features: { console: true } } }));
            await computer.goto(origin);
            await computer.waitForFunction(() => window.sockets.length);
            await computer.clock.pauseAt(new Date(await computer.evaluate(() => Date.now() + 250)));
            // Deliver the display before signaling releases the agent connection.
            await computer.evaluate(state => __ivncWebRTC.ondisplaystate({ protocol: 1, ...state }), selectionState(baseSelection, 'other-phone'));
            if (end === 'disabled') {
                await Promise.all([nextWrite(computer), mainWindows(computer)]);
            } else {
                await mainWindows(computer);
                await computer.clock.runFor(100);
                assert.deepEqual(writes, [], 'before the agent client exists');
                await computer.evaluate(() => {
                    sockets[0].readyState = 1;
                    sockets[0].dispatchEvent(new Event('open'));
                });
                await computer.clock.runFor(1399);
                assert.deepEqual(writes, [], 'opening the agent socket is not a snapshot');
                await Promise.all([nextWrite(computer), end === 'timeout' ? computer.clock.runFor(1) : computer.evaluate(end => {
                    const socket = sockets.find(s => s.path === '/api/agent/ws');
                    if (end === 'close') socket.onclose();
                    else socket.onmessage({ data: JSON.stringify({ type: 'snapshot', task: null }) });
                }, end)]);
            }
            assert.deepEqual(writes.splice(0), [{ base: true, revision: 1 }], end);
            await computer.clock.resume();
        }
    });

    test(`device fit clicks do not wait for the first agent snapshot in ${engine.name()}`, async t => {
        const { phone, origin, writes } = await fitClients(t, engine, { agent: true });
        await phone.addInitScript(() => { window.holdAgentSnapshot = true; });
        await phone.clock.install();
        await phone.goto(origin);
        await openChannel(phone);
        await mainWindows(phone);
        await phone.clock.pauseAt(new Date(await phone.evaluate(() => Date.now() + 250)));
        await showDesktop(phone, selectionState());
        const notice = phone.locator('.display-notice');
        await notice.getByRole('button', { name: 'Fit to this screen' }).press('Enter');
        await notice.getByRole('button', { name: 'Undo' }).press('Enter');
        await notice.waitFor({ state: 'detached' });
        assert(writes[0].fit);
        assert.deepEqual(writes[1], { base: true, revision: 2 });
    });

    test(`device fit waits for the running AI target and drops a deferred change on leaving in ${engine.name()}`, async t => {
        const { computer, origin, writes, state } = await fitClients(t, engine, { agent: true });
        await computer.addInitScript(() => { window.holdAgentSnapshot = true; });
        await computer.setViewportSize({ width: 390, height: 760 });
        await openFitApps(computer, origin);
        await computer.locator('#agent-toggle').waitFor({ state: 'attached' });
        const task = (state, app = 'a', type = 'task') => computer.evaluate(({ state, app, type }) => {
            const socket = sockets.find(s => s.path === '/api/agent/ws');
            socket.onmessage({ data: JSON.stringify({ type, target: { app },
                task: { id: 1, request: 'Open a file', state, steps: [] } }) });
        }, { state, app, type });
        const prefer = enabled => computer.evaluate(enabled => {
            const key = 'ivnc.display-auto-fit.v1:app:a';
            if (enabled) localStorage.setItem(key, '1');
            else localStorage.removeItem(key);
        }, enabled);
        await prefer(true);
        const a = await connectFitApp(computer, 'a');
        assert.deepEqual(writes, [], 'the display arrived before the snapshot');
        await task('running', 'a', 'snapshot');
        await refocus(computer);
        await afterLayout(computer);
        assert.deepEqual(writes, []);
        await Promise.all([nextWrite(computer), task('paused')]);
        assert(writes[0].fit);
        await showDesktop(a, state());
        await task('running');
        await prefer(false);
        await refocus(computer);
        await afterLayout(computer);
        assert.equal(writes.length, 1, 'restoring base also waits');
        await Promise.all([nextWrite(computer), task('done')]);
        assert.deepEqual(writes[1], { base: true, revision: 2 });
        await showDesktop(a, state());
        await task('running');
        await prefer(true);
        await refocus(computer);
        const [response, b] = await Promise.all([nextWrite(computer), connectFitApp(computer, 'b', selectionState(baseSelection, 'other-device'))]);
        assert.equal(new URL(response.url()).search, '?app_id=b', 'another app need not wait');
        await task('done');
        await afterLayout(computer);
        assert.equal(writes.length, 3, 'leaving A cancels its deferred fit');
        await task('running', 'b');
        await showDesktop(b, state());
        await computer.getByRole('button', { name: 'Fit to this screen' }).click();
        await computer.locator('.display-notice').getByRole('button', { name: 'Undo' }).waitFor();
        assert(writes[3].fit, 'explicit fit is available during a task');
    });

    test(`device fit follows arrivals without alternating across broadcasts or reconnects in ${engine.name()}`, async t => {
        const { phone, computer, open, writes, broadcast, state } = await fitClients(t, engine);
        await open(phone);
        const notice = phone.locator('.display-notice');
        assert.equal(await notice.locator('small').innerText(), 'For all apps on this device; turn it off in Settings. Other devices return to their own size.');
        await notice.getByRole('button', { name: 'Fit to this screen' }).click();
        await notice.getByRole('button', { name: 'Undo' }).waitFor();
        const { fit, width, height } = writes[0];
        assert.match(fit, /^[A-Za-z0-9_-]{8,64}$/);
        assert.equal(width, 400);
        assert.equal(height, await phone.evaluate(() => Math.floor((innerHeight -
            parseFloat(getComputedStyle(document.getElementById('app')).getPropertyValue('--ivnc-toolbar-height'))) * 400 / innerWidth / 2) * 2));
        await showDesktop(phone, state());
        await Promise.all([nextWrite(computer), open(computer)]);
        assert.deepEqual(writes[1], { base: true, revision: 2 });
        await broadcast();
        await Promise.all([nextWrite(phone), refocus(phone)]);
        assert.deepEqual(writes[2], { ...writes[0], revision: 3 });
        await broadcast();
        for (const page of [computer, phone]) {
            await openChannel(page);
            await showDesktop(page, state());
            await page.evaluate(() => document.dispatchEvent(new PointerEvent('pointermove', { bubbles: true })));
        }
        await broadcast();
        await phone.waitForTimeout(2200);
        assert.equal(writes.length, 3);
        assert.equal(await notice.count(), 0);
        await Promise.all([nextWrite(computer), computer.mouse.move(123, 150)]);
        assert.deepEqual(writes[3], { base: true, revision: 4 });
        await broadcast();
        await Promise.all([nextWrite(phone), phone.keyboard.press('a')]);
        assert.deepEqual(writes[4], { ...writes[0], revision: 5 });
        await broadcast();
        await phone.setViewportSize({ width: 390, height: 720 });
        await refocus(phone);
        await phone.setViewportSize({ width: 760, height: 390 });
        await phone.evaluate(() => visualViewport.dispatchEvent(new Event('resize')));
        await phone.keyboard.press('b');
        await phone.waitForTimeout(250);
        assert.equal(writes.length, 5, 'address bar, rotation, keyboard and own input');
        await Promise.all([nextWrite(phone), refocus(phone)]);
        assert.equal(writes[5].width, 760);
        assert.equal(writes[5].fit, fit);
        await broadcast();
        await computer.evaluate(() => {
            Object.defineProperty(document, 'hidden', { configurable: true, value: true });
            document.dispatchEvent(new Event('visibilitychange'));
        });
        await refocus(computer);
        await computer.mouse.move(133, 150);
        await computer.waitForTimeout(150);
        assert.equal(writes.length, 6);
        await Promise.all([nextWrite(computer), computer.evaluate(() => {
            delete document.hidden;
            document.dispatchEvent(new Event('visibilitychange'));
        })]);
        assert.deepEqual(writes[6], { base: true, revision: 7 });
        await Promise.all([nextWrite(phone), open(phone)]);
        assert.equal(writes[7].fit, fit, 'reload remembers the browser and its preference');
        assert.equal(await notice.count(), 0);
        const doubled = { width: writes[7].width * 2, height: writes[7].height * 2, scale: 2 };
        await showDesktop(phone, selectionState(doubled, fit, 10));
        await Promise.all([nextWrite(phone), refocus(phone)]);
        assert.equal(writes[8].scale, 1, 'equal logical dimensions with a different scale still need a fit');
    });

    test(`device fit offers legacy portrait recovery and persists only dismissal in ${engine.name()}`, async t => {
        const { computer, open, writes } = await fitClients(t, engine);
        const portrait = { width: 780, height: 1448, scale: 2 };
        const saved = { ...selectionState(portrait), base: portrait };
        const zh = engine === webkit;
        await computer.addInitScript(zh => {
            localStorage.setItem('ivnc.lang', zh ? 'zh' : 'en');
            localStorage.setItem('ivnc.display-fit.v1:main', '1');
        }, zh);
        const notice = computer.locator('.display-notice');
        await open(computer, saved);
        assert.match(await notice.innerText(), zh ? /画面与此屏幕的形状不符/ : /The picture does not match this screen/);
        const close = notice.getByRole('button', { name: zh ? '关闭' : 'Close' });
        await close.press('Escape');
        await showDesktop(computer, saved);
        assert.equal(await notice.count(), 0);
        assert.equal(await computer.evaluate(() => localStorage.getItem('ivnc.display-fit.v2:main')), null);
        await open(computer, saved);
        await close.click();
        await showDesktop(computer, saved);
        await open(computer, saved);
        assert.equal(await notice.count(), 0);
        assert.deepEqual(writes, []);
    });

    test(`device fit undo, blocked storage and runtime replacement in ${engine.name()}`, async t => {
        const { phone, open, writes, state } = await fitClients(t, engine);
        await open(phone);
        const notice = phone.locator('.display-notice');
        await notice.getByRole('button', { name: 'Fit to this screen' }).click();
        await notice.getByRole('button', { name: 'Undo' }).click();
        await notice.waitFor({ state: 'detached' });
        assert.equal(await phone.evaluate(() => localStorage.getItem('ivnc.display-auto-fit.v1')), null);
        assert.equal(await phone.evaluate(() => localStorage.getItem('ivnc.display-fit.v2:moderate')), null);
        assert.deepEqual(writes[1], { base: true, revision: 2 });
        await showDesktop(phone, state());
        await refocus(phone);
        assert.equal(await notice.count(), 0, 'one prompt per page');
        await open(phone);
        await notice.waitFor();
        assert.equal(writes.length, 2);
        await phone.evaluate(() => Object.defineProperty(window, 'localStorage', { get() { throw Error('denied'); } }));
        await notice.getByRole('button', { name: 'Fit to this screen' }).click();
        await notice.getByRole('button', { name: 'Undo' }).waitFor();
        await showDesktop(phone, state());
        await Promise.all([nextWrite(phone), showDesktop(phone, { ...selectionState(), runtime: 'two' })]);
        assert.match(writes[2].fit, /^[A-Za-z0-9_-]{8,64}$/);
        assert.equal(writes[3].fit, writes[2].fit);
        assert.equal(writes.length, 4);
    });

    test(`device fit waits for pending transactions and retries failures only once in ${engine.name()}`, async t => {
        const { computer, open } = await fitClients(t, engine);
        const foreign = selectionState({ width: 780, height: 1448, scale: 2 }, 'other-phone', 7);
        const requests = [];
        await computer.route('**/api/console/display', route => {
            const req = route.request();
            requests.push(req.method() === 'GET' ? 'GET' : req.postDataJSON());
            if (req.method() === 'GET') return route.fulfill({ json: { ...foreign, revision: 8 } });
            if (requests.length === 1) return route.fulfill({ status: 409, json: { error: 'pending' } });
            return route.abort();
        });
        await open(computer, { ...foreign, locked: true });
        await refocus(computer);
        await open(computer, { ...foreign, pending: baseSelection });
        await refocus(computer);
        assert.deepEqual(requests, []);
        const failed = () => computer.waitForEvent('requestfailed', r => r.url().endsWith('/api/console/display'));
        await Promise.all([failed(), showDesktop(computer, foreign)]);
        await showDesktop(computer, foreign);
        await computer.mouse.move(100, 150);
        await computer.waitForTimeout(200);
        const pair = [{ base: true, revision: 7 }, 'GET', { base: true, revision: 8 }];
        assert.deepEqual(requests, pair);
        await refocus(computer);
        await computer.waitForTimeout(500);
        assert.deepEqual(requests, [...pair, ...pair]);
        assert.equal(await computer.locator('.display-notice').count(), 0);
    });

    test(`device fit is scoped to the active local worker and sees trusted input inside it in ${engine.name()}`, async t => {
        const { phone, origin, writes, state } = await fitClients(t, engine);
        const scopes = [];
        phone.on('request', r => {
            if (r.method() === 'PUT') scopes.push(new URL(r.url()).searchParams.get('app_id'));
        });
        await phone.route('**/api/apps/*/view', route => route.fulfill({ json: { url: '/app-view/token/' } }));
        await phone.goto(origin + '/?app=local');
        await openChannel(phone);
        await phone.evaluate(() => __ivncWebRTC.ontaskbarupdate({
            windows: [{ id: 0, title: 'Editor', focused: true }],
            apps: [{ id: 'local', name: 'Local', kind: 'shared', status: 'running' }],
        }));
        await showDesktop(phone, selectionState());
        const frame = await (await phone.locator('.app-stream.active iframe').elementHandle()).contentFrame();
        await openChannel(frame);
        await mainWindows(frame);
        await showDesktop(frame, selectionState());
        const connected = () => frame.evaluate(() =>
            parent.postMessage({ type: 'ivnc-view-state', view: location.pathname, state: 'connected' }, location.origin));
        await connected();
        const notice = phone.locator('.display-notice');
        await notice.getByRole('button', { name: 'Fit to this screen' }).click();
        await notice.getByRole('button', { name: 'Undo' }).waitFor();
        await showDesktop(frame, state());
        await Promise.all([nextWrite(phone), phone.evaluate(() => document.querySelector('.toolbar-list [data-key^="window:"]').click())]);
        await phone.waitForFunction(() => !window.__ivncLocalDisplayId());
        assert.deepEqual(writes[1], writes[0], 'the main desktop inherits the device choice on activation');
        await showDesktop(frame, selectionState(baseSelection, null, 3));
        await Promise.all([nextWrite(phone), phone.evaluate(() => document.querySelector('[data-key="app:local"]').click())]);
        assert.deepEqual(writes[2], { ...writes[0], revision: 3 });
        await showDesktop(frame, state());
        await openChannel(frame);
        await showDesktop(frame, selectionState(baseSelection, null, 5));
        await connected();
        await phone.waitForTimeout(300);
        assert.equal(writes.length, 3, 'channel recovery is not an arrival');
        await Promise.all([nextWrite(phone), phone.mouse.move(133, 330)]);
        assert.deepEqual(writes[3], { ...writes[0], revision: 5 });
        assert.deepEqual(scopes, ['local', null, 'local', 'local']);
    });
}
