// Toolbar hover previews in Chromium/WebKit with the production toolbar,
// app-stream and preview modules. Local only; see docs/CI.md.
// npm --prefix web/ivnc run test:hover-preview
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { createServer } = require('vite');
const engines = require('playwright');
const root = fileURLToPath(new URL('../web/ivnc/', import.meta.url));
const source = readFileSync(path.join(root, 'ivnc-wr-core.js'), 'utf8');
const styles = source.slice(source.indexOf('\t.taskbar {'), source.indexOf('\t.web-terminal-modal {'));
const KEY = n => `00000000-0000-4000-8000-00000000000${n}`;
// 16×9 solid red PNG.
const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAABAAAAAJCAIAAAC0SDtlAAAAFElEQVR4nGO4o6FBEmIY1TAoNAAAyNiowW7zdhgAAAAASUVORK5CYII=', 'base64');

const fixture = `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
<style>${styles} #desktop {position:fixed;inset:0 0 36px;background:#123}</style>
<div id="desktop"></div><div id="taskbar" class="taskbar pinned"></div>
<script type="module">
import { createToolbar } from '/toolbar.js';
import { createAppStreams } from '/app-streams.js';
import { windowPreviewSource, streamPreviewSource, staticPreviewSource } from '/hover-preview.js';
import { setHoverPreview } from '/hover-preview-preference.mjs';
import { setLang } from '/lib/i18n.js?v=1';
setLang('zh');
const data = { order_revision:1, ordered_ids:['alpha','beta','gamma','shared','remote'], windows:[
    {id:1, window_key:'${KEY(1)}', managed_app_id:'alpha', managed_app_name:'Alpha', name_revision:0, title:'Alpha', app_id:'test', focused:true},
    {id:2, window_key:'${KEY(2)}', managed_app_id:'beta', managed_app_name:'Beta', name_revision:0, title:'Beta', app_id:'test', focused:false},
    {id:3, window_key:'${KEY(3)}', managed_app_id:'gamma', managed_app_name:'Gamma', name_revision:0, title:'Gamma', app_id:'test', focused:false}
] };
const calls = [];
let streams;
const toolbar = createToolbar({element:document.querySelector('#taskbar'), canReorder:true,
    activateWindow:(id,key) => { calls.push(id); streams.activate(null); data.windows.forEach(w => w.focused = w.window_key === key); render(); return true; },
    previewSource: entry => {
        if (entry.kind === 'desktop') return entry.windowKey ? windowPreviewSource(entry.windowKey) : null;
        const handle = streams.peek(entry.appId);
        return handle ? streamPreviewSource(handle) : staticPreviewSource(entry.available === false ? entry.statusText : null);
    }});
function render() { toolbar.update(data, streams.tabs(), streams.coversDesktop()); }
streams = createAppStreams({viewport:document.querySelector('#desktop'),onChange:render,onEdgeHover:()=>{}});
streams.update([
    {id:'shared',name:'Shared',name_revision:0,kind:'shared',status:'running'},
    {id:'remote',name:'Remote',name_revision:0,kind:'remote',status:'connected'}
]);
render();
window.fixture = {data,calls,toolbar,streams,render,setHoverPreview};
</script>`;
// The embedded client plays a live canvas stream in #stream, like the real view.
const embedded = `<!doctype html><style>#app{position:fixed;inset:0}</style><div id="app">Embedded</div>
<video id="stream" muted playsinline autoplay></video><canvas id="src" width="64" height="36"></canvas><script>
const c = document.querySelector('#src'), g = c.getContext('2d');
setInterval(() => { g.fillStyle = '#20c040'; g.fillRect(0, 0, 64, 36); }, 30);
// WebKit's canvas capture stalls while its frame is hidden; a WebRTC track does not.
const video = document.querySelector('#stream');
addEventListener('message', e => {
    if(e.origin !== location.origin || e.source !== parent || e.data.type !== 'ivnc-view-active') return;
    document.documentElement.dataset.active = String(e.data.active);
    document.documentElement.dataset.visible = String(e.data.visible);
    document.documentElement.dataset.preview = String(e.data.preview);
    // Like webrtc.playback.setActive(visible) in the real client.
    if (e.data.visible) { video.srcObject ||= c.captureStream(15); video.play().catch(() => {}); } else video.pause();
});
parent.postMessage({type:'ivnc-view-ready'}, location.origin);
parent.postMessage({type:'ivnc-view-state',state:'connected'}, location.origin);
</script>`;

const row = (page, id) => page.locator(`.toolbar-list [data-app-id="${id}"]`);
const popup = page => page.locator('.toolbar-hover-preview');
const hover = async (page, id) => {
    const box = await row(page, id).boundingBox();
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2, { steps: 2 });
};
const away = page => page.mouse.move(400, 200, { steps: 2 });
const shown = page => page.waitForFunction(() => !document.querySelector('.toolbar-hover-preview').hidden);
const gone = page => page.waitForFunction(() => document.querySelector('.toolbar-hover-preview').hidden);
// Centre pixel of the preview canvas.
const pixel = page => popup(page).locator('canvas').evaluate(canvas => [...canvas.getContext('2d').getImageData(canvas.width / 2, canvas.height / 2, 1, 1).data]);

const cases = [
    ['status and tab previews hand off without overlap or stealing focus', async page => {
        const button = page.locator('#network-quality'), info = page.locator('.toolbar-info');
        await page.evaluate(() => {
            window.overlap = false;
            new MutationObserver(() => {
                if (document.querySelectorAll('.toolbar-hover-preview:not([hidden]), .toolbar-info:not([hidden])').length > 1) window.overlap = true;
            }).observe(document.querySelector('#taskbar'), { attributes: true, subtree: true, attributeFilter: ['hidden'] });
        });
        await button.hover();
        await info.waitFor();
        await hover(page, 'remote');
        await info.hover();
        await page.waitForTimeout(500);
        assert(await info.isVisible() && await popup(page).isHidden(), 'crossing a tab on the way to the panel keeps it open');
        await hover(page, 'beta'); await shown(page);
        await button.hover();
        await info.waitFor({ timeout: 500 });
        assert(await popup(page).isHidden());
        await hover(page, 'gamma'); await shown(page);
        assert(await info.isHidden());
        await button.click();
        await hover(page, 'beta');
        await page.waitForTimeout(550);
        assert(await info.isVisible() && await popup(page).isHidden());
        await page.keyboard.press('Escape');
        assert.equal(await page.evaluate(() => window.overlap), false);
    }],
    ['an inactive desktop window shows a live server thumbnail after the hover delay', async (page, api) => {
        await page.evaluate(() => {
            window.__hoverTimes = {};
            document.querySelector('.toolbar-list').addEventListener('pointerover', () => { __hoverTimes.over ??= performance.now(); });
            const panel = document.querySelector('.toolbar-hover-preview');
            new MutationObserver(() => { if (!panel.hidden) __hoverTimes.shown ??= performance.now(); }).observe(panel, { attributes: true });
        });
        await hover(page, 'beta');
        await shown(page);
        const times = await page.evaluate(() => __hoverTimes);
        assert(times.shown - times.over >= 400, `opens after the hover delay: ${JSON.stringify(times)}`);
        assert.equal(await popup(page).locator('.toolbar-hover-preview-label').textContent(), 'Beta');
        await page.waitForFunction(() => !document.querySelector('.toolbar-hover-preview-body').classList.contains('empty'));
        const [r, g, b] = await pixel(page);
        assert(r > 180 && g < 90 && b < 90, `drew the thumbnail: ${[r, g, b]}`);
        assert.equal(await row(page, 'beta').getAttribute('title'), '');
        await page.waitForFunction(() => window.__previewRequests >= 2);
        const first = new URL(api.previews[0]), later = new URL(api.previews.at(-1));
        assert.equal(first.pathname, `/api/windows/${KEY(2)}/preview`);
        assert(Number(first.searchParams.get('w')) <= 640 && Number(first.searchParams.get('h')) <= 400);
        assert.equal(first.searchParams.has('since'), false);
        assert.equal(later.searchParams.get('since'), '7');
        await away(page);
        await gone(page);
        assert.match(await row(page, 'beta').getAttribute('title'), /Beta/);
        const count = api.previews.length;
        await page.waitForTimeout(500);
        assert(api.previews.length <= count + 1, 'polling stops after closing');
    }],
    ['the active tab never shows a preview and adjacent tabs switch without a new delay', async (page, api) => {
        await hover(page, 'alpha');
        await page.waitForTimeout(700);
        assert(await popup(page).isHidden());
        await hover(page, 'beta'); await shown(page);
        await hover(page, 'gamma');
        await page.waitForFunction(() => document.querySelector('.toolbar-hover-preview-label').textContent === 'Gamma', null, { timeout: 250 });
        await page.waitForFunction(key => window.__previewKeys.includes(key), KEY(3));
        await hover(page, 'alpha');
        await gone(page);
    }],
    ['pressing a tab closes the preview and still activates normally; clicking the preview activates its tab', async page => {
        await hover(page, 'beta'); await shown(page);
        await row(page, 'beta').click();
        await gone(page);
        assert.deepEqual(await page.evaluate(() => fixture.calls), [2]);
        await hover(page, 'gamma'); await shown(page);
        const box = await popup(page).boundingBox();
        await page.mouse.move(box.x + box.width / 2, box.y + box.height - 4, { steps: 6 });
        await page.waitForTimeout(300);
        assert(await popup(page).isVisible(), 'moving onto the preview keeps it open');
        await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
        await gone(page);
        assert.deepEqual(await page.evaluate(() => fixture.calls), [2, 3]);
    }],
    ['Escape, a context menu and dragging close the preview', async page => {
        await hover(page, 'beta'); await shown(page);
        await page.keyboard.press('Escape'); await gone(page);
        await away(page); await hover(page, 'beta'); await shown(page);
        await page.mouse.down({ button: 'right' }); await page.mouse.up({ button: 'right' }); await gone(page);
        await page.keyboard.press('Escape');
        await away(page); await hover(page, 'gamma'); await shown(page);
        const box = await row(page, 'gamma').boundingBox();
        await page.mouse.down();
        await page.mouse.move(box.x - 60, box.y + box.height / 2, { steps: 6 });
        assert(await popup(page).isHidden());
        await page.mouse.up();
    }],
    ['a shared app opens a muted, non-interactive view that keeps playing while hovered', async (page, api) => {
        await hover(page, 'shared'); await shown(page);
        assert.deepEqual(api.views, ['shared']);
        const frame = page.locator('.app-stream.peek iframe');
        await frame.waitFor({ state: 'attached' });
        const doc = page.frameLocator('.app-stream.peek iframe').locator('html');
        await page.waitForFunction(() => document.querySelector('.app-stream.peek iframe')?.contentDocument?.documentElement?.dataset.visible === 'true', null, { timeout: 5000 });
        assert.equal(await doc.getAttribute('data-active'), 'false');
        assert.equal(await doc.getAttribute('data-preview'), 'true');
        assert.equal(await frame.evaluate(f => f.inert && f.tabIndex === -1), true);
        assert.match(await frame.getAttribute('src'), /preview=1/);
        await page.waitForFunction(() => !document.querySelector('.toolbar-hover-preview-body').classList.contains('empty'), null, { timeout: 5000 })
            .catch(async error => { throw new Error(`video not drawn: ${await page.evaluate(() => { const v = document.querySelector('.app-stream iframe').contentDocument.getElementById('stream'); const f = document.querySelector('.app-stream iframe'), w = f.parentElement, cs = e => { const c = getComputedStyle(e); return [c.visibility, c.opacity, c.display, JSON.stringify(e.getBoundingClientRect())]; }; return JSON.stringify({ wrap: w.className, ws: cs(w), fs: cs(f), ls: cs(w.parentElement), rs: v.readyState, w: v.videoWidth, paused: v.paused, status: document.querySelector('.toolbar-hover-preview-status').textContent }); })}`); });
        const [r, g] = await pixel(page);
        assert(g > 150 && r < 100, `drew the app video: ${[r, g]}`);
        await away(page); await gone(page);
        await page.waitForFunction(() => !document.querySelector('.app-stream.peek'));
        assert.equal(await page.evaluate(() => document.querySelector('.app-stream iframe').contentDocument.documentElement.dataset.visible), 'false');
        assert.equal(await page.locator('.app-stream iframe').count(), 1, 'the view is kept for the delayed release');
        await hover(page, 'shared'); await shown(page);
        assert.deepEqual(api.views, ['shared'], 'hovering again reuses the view');
    }],
    ['a single-view remote app shows a status card without opening a connection', async (page, api) => {
        await hover(page, 'remote'); await shown(page);
        assert.match(await popup(page).locator('.toolbar-hover-preview-status').textContent(), /不支持实时预览/);
        await page.waitForTimeout(200);
        assert.deepEqual(api.views, []);
    }],
    ['a closed window reports its state, and removal from the taskbar closes the preview', async (page, api) => {
        api.missing = true;
        await hover(page, 'beta'); await shown(page);
        await popup(page).locator('.toolbar-hover-preview-status').filter({ hasText: '窗口已关闭' }).waitFor();
        // The next tab slides under the resting mouse and soon opens its own preview.
        assert(await page.evaluate(() => {
            fixture.data.windows.splice(1, 1); fixture.render();
            return document.querySelector('.toolbar-hover-preview').hidden;
        }));
    }],
    ['the switch is on by default and turning it off stops hover previews immediately', async page => {
        assert.equal(await page.evaluate(() => localStorage.getItem('ivnc.toolbar-hover-preview.v1')), null);
        await hover(page, 'beta'); await shown(page);
        await page.evaluate(() => fixture.setHoverPreview(false));
        await gone(page);
        await away(page); await hover(page, 'gamma');
        await page.waitForTimeout(700);
        assert(await popup(page).isHidden());
        assert.equal(await page.evaluate(() => localStorage.getItem('ivnc.toolbar-hover-preview.v1')), 'false');
    }],
    ['coarse pointers never auto-open previews', async page => {
        await page.addInitScript(() => {
            const native = window.matchMedia.bind(window);
            window.matchMedia = text => text === '(hover: hover) and (pointer: fine)'
                ? { matches: false, media: text, addEventListener() {}, removeEventListener() {} } : native(text);
        });
        await page.reload(); await page.waitForFunction(() => !!window.fixture);
        await hover(page, 'beta');
        await page.waitForTimeout(700);
        assert(await popup(page).isHidden());
    }],
    ['the preview stays inside a narrow viewport', async page => {
        await page.setViewportSize({ width: 360, height: 640 });
        await page.locator('.toolbar-viewport').evaluate(v => { v.scrollLeft = v.scrollWidth; });
        await page.waitForTimeout(50);
        await hover(page, 'remote'); await shown(page);
        const box = await popup(page).boundingBox();
        assert(box.x >= 7 && box.x + box.width <= 353, JSON.stringify(box));
        const bar = await page.locator('#taskbar').boundingBox();
        assert(box.y + box.height <= bar.y, 'sits above the toolbar');
    }],
];

await test('toolbar hover preview', async t => {
    const work = mkdtempSync(path.join(tmpdir(), 'ivnc-hover-preview-'));
    const server = await createServer({configFile:false,root,cacheDir:path.join(work,'vite'),logLevel:'error',
        optimizeDeps:{noDiscovery:true,include:[]},server:{host:'127.0.0.1',port:0,hmr:false},
        plugins:[{name:'hover-fixture',configureServer(s) {
            s.middlewares.use((req,res,next) => {
                const url = new URL(req.url,'http://localhost');
                const body = url.pathname === '/__hover-test' ? fixture : url.pathname.startsWith('/app-view/') ? embedded : null;
                if (body === null) return next();
                res.setHeader('Content-Type','text/html; charset=utf-8'); res.end(body);
            });
        }}]});
    try {
        await server.listen(); const base = `http://127.0.0.1:${server.httpServer.address().port}`;
        for (const name of (process.env.BROWSERS || 'chromium,webkit').split(',')) await t.test(name, async t => {
            const browser = await engines[name].launch({headless:true,
                ...(name === 'chromium' && process.env.CHROME_BIN ? {executablePath:process.env.CHROME_BIN} : {})});
            try {
                for (const [title, run] of cases.filter(([title]) => !process.env.CASE || title.includes(process.env.CASE))) await t.test(title, async () => {
                    const context = await browser.newContext({viewport:{width:1280,height:800},deviceScaleFactor:2});
                    const page = await context.newPage(), errors = [], api = {previews:[], views:[], missing:false};
                    page.on('pageerror', error => errors.push(error.message));
                    await page.route('**/api/**', async route => {
                        const request = route.request(), url = new URL(request.url());
                        if (url.pathname.startsWith('/api/windows/')) {
                            api.previews.push(url.href);
                            await page.evaluate(([n, key]) => { window.__previewRequests = n; (window.__previewKeys ||= []).push(key); },
                                [api.previews.length, url.pathname.split('/')[3]]).catch(() => {});
                            if (api.missing) return route.fulfill({status:404, body:''});
                            if (url.searchParams.get('since') === '7') return route.fulfill({status:204, headers:{'X-Ivnc-Preview-Seq':'7','X-Ivnc-Window-Minimized':'0'}, body:''});
                            return route.fulfill({status:200, contentType:'image/png', headers:{'X-Ivnc-Preview-Seq':'7','X-Ivnc-Window-Minimized':'0','Cache-Control':'no-store'}, body:PNG});
                        }
                        if (url.pathname.endsWith('/view')) { api.views.push(url.pathname.split('/')[3]); return route.fulfill({json:{url:`/app-view/${url.pathname.split('/')[3]}/`}}); }
                        if (url.pathname.endsWith('/close')) return route.fulfill({json:{}});
                        return route.fulfill({json:{}});
                    });
                    try {
                        await page.goto(`${base}/__hover-test`);
                        await page.waitForFunction(() => !!window.fixture);
                        await run(page, api);
                        assert.deepEqual(errors, []);
                    } finally { await context.close(); }
                });
            } finally { await browser.close(); }
        });
    } finally { await server.close(); rmSync(work,{recursive:true,force:true}); }
});
