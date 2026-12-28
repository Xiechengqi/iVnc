// Local page fixture for the production bundle. Run npm run build first.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';

const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { chromium } = require('playwright');
const dist = new URL('../web/ivnc/dist/', import.meta.url);

test('desktop and embedded views share modules and keep configuration and signaling scoped', async t => {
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
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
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
