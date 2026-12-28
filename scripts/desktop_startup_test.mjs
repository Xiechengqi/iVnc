// Local page fixture for the production bundle. Run npm run build first.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';

const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { chromium } = require('playwright');
const dist = new URL('../web/ivnc/dist/', import.meta.url);

async function fixture(t) {
    const core = [], requests = [];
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
            res.setHeader('Cache-Control', 'private, no-cache');
            res.setHeader('ETag', '"fixture"');
            if (req.headers['if-none-match'] === '"fixture"') res.statusCode = 304;
            if (path === '/ivnc-core.js') core.push(res.statusCode);
            return res.end(res.statusCode === 304 ? undefined : readFileSync(new URL(path.slice(1), dist)));
        }
        res.setHeader('Content-Type', 'application/json');
        if (path === '/ws-config') return res.end('{"upload_ack":1}');
        res.end(path === '/auth/session' ? '{"enabled":false}' : '{}');
    });
    await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
    t.after(() => server.close());
    const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN });
    t.after(() => browser.close());
    const page = await browser.newPage({ serviceWorkers: 'block' });
    await page.addInitScript(() => {
        window.WebSocket = class extends EventTarget {
            constructor(url) {
                super();
                this.path = new URL(url).pathname;
                queueMicrotask(() => this.dispatchEvent(new Event('open')));
            }
            send(data) {
                if (data.startsWith('{') && JSON.parse(data).sdp?.type === 'offer') window.offer = this.path;
            }
            close() {}
        };
    });
    return { page, core, requests, origin: `http://127.0.0.1:${server.address().port}` };
}

test('desktop and embedded views share modules and keep configuration and signaling scoped', async t => {
    const { page, core, requests, origin } = await fixture(t);
    await page.goto(origin);
    await page.waitForFunction(() => window.offer === '/webrtc/signaling/');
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
    assert(!requests.some(path => path.startsWith('/app-view/') && path.endsWith('.js')));
    assert.deepEqual(core, [200, 304]);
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
