// Production toolbar, download UI and embedded stream routing. No iVnc server.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { readFileSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';

const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { createServer } = require('vite'), engines = require('playwright');
const root = fileURLToPath(new URL('../web/ivnc/', import.meta.url));
const source = readFileSync(path.join(root, 'ivnc-wr-core.js'), 'utf8');
const styles = source.slice(source.indexOf('\t.taskbar {'), source.indexOf('\t.web-terminal-modal {'));
const fixture = `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
<style>${styles} #desktop {position:fixed;inset:0 0 36px;background:#123}</style>
<button id="desktop">Application</button><div id="taskbar" class="taskbar pinned"></div>
<script type="module">
import { createToolbar } from '/toolbar.js';
import { createAppStreams } from '/app-streams.js';
import { createDownloads } from '/file-download.js';
import { installOverlayGuard } from '/overlay-manager.js';
import { setLang } from '/lib/i18n.js?v=1';
setLang('en');
const toolbar = createToolbar({element: document.querySelector('#taskbar')});
const ui = createDownloads(toolbar, n => n + ' B');
window.__ivncOverlayControllers = [ui];
installOverlayGuard(() => {});
const desktop = document.querySelector('#desktop');
const streams = createAppStreams({viewport: desktop, onEdgeHover() {}, onDownload:ui.ready,
    onChange() { ui.route(streams.coversDesktop() ? streams.downloadBase() : '/'); }});
streams.update(['current','old'].map(id => ({kind:'remote', status:'connected', name:id, id})));
ui.route('/');
desktop.onclick = () => window.clicked = true;
desktop.focus();
window.fixture = {ui, streams, setLang};
</script>`;
const view = `<!doctype html><div id="app"></div><script>
window.__IVNC_DOWNLOAD__ = location.pathname.includes('/current/');
window.ready = data => parent.postMessage({type:'ivnc-download',view:location.pathname,data},location.origin);
parent.postMessage({type:'ivnc-view-ready',view:location.pathname},location.origin);
</script>`;
const file = { name: '<img src=x onerror=alert(1)>' + '中文'.repeat(30) + '.pdf', size: 55, id: 'YQ', modified: Date.now(), app:'app', label: '<b>Editor</b>' };
const ready = page => page.evaluate(file => fixture.ui.ready({count:1, file}),file);

const cases = [
    ['single notice keeps focus, escapes markup and starts a native download', async page => {
        await ready(page);
        const toast = page.locator('.download-notice');
        assert.equal(await page.evaluate(() => document.activeElement.id), 'desktop');
        assert.equal(await toast.locator('img').count(), 0);
        assert.equal(await toast.locator('.download-name').getAttribute('title'),file.name);
        assert.match(await toast.textContent(),/55 B/);
        await page.mouse.click(10, 200);
        assert.equal(await page.evaluate(() => window.clicked),true);
        const download = page.waitForEvent('download');
        await toast.getByText('Save to this computer').click();
        const result = await download;
        assert.equal(result.suggestedFilename(),'test.pdf');
        assert.equal(readFileSync(await result.path(),'utf8'),'file contents');
        await toast.waitFor({state:'hidden'});
    }],
    ['notice timeout pauses for hover and keyboard focus', async page => {
        await page.clock.install();
        await ready(page);
        const toast = page.locator('.download-notice');
        await toast.hover();
        await page.clock.fastForward(9000);
        assert(await toast.isVisible());
        await toast.locator('a').focus();
        await page.mouse.move(5, 300);
        await page.clock.fastForward(9000);
        assert(await toast.isVisible());
        await page.locator('#desktop').focus();
        await page.clock.fastForward(9000);
        await toast.waitFor({state:'hidden'});
    }],
    ['grouping, panel refresh, keyboard, language and phone layout', async page => {
        await page.setViewportSize({width:390,height:780});
        await page.evaluate(() => fixture.setLang('zh'));
        const button = page.locator('#download-btn');
        assert.equal(await button.getAttribute('title'),'下载文件');
        await ready(page);
        await page.evaluate(() => fixture.ui.ready({count:2}));
        assert.equal(await page.locator('.download-notice').count(),1);
        await page.getByText('3 个文件已就绪').waitFor();
        await page.getByText('打开下载列表').click();
        await page.getByText(/这里会显示上传目录/).waitFor();
        await page.evaluate(() => fixture.setLang('en'));
        await page.keyboard.press('Escape');
        assert.equal(await page.evaluate(() => document.activeElement.className),'toolbar-more');
        assert.equal(await button.getAttribute('title'),'Downloads');
        await page.keyboard.press('Enter');
        await button.click();
        await page.getByText(/Files from the upload folder/).waitFor();
        await page.route('**/api/downloads', route => route.fulfill({json:{files:[file],folders:true,truncated:true}}));
        await ready(page);
        const panel = page.locator('.download-panel');
        await panel.locator('.download-row').waitFor();
        assert.match(await panel.textContent(),/newest 200/);
        assert.match(await panel.textContent(),/archive/);
        assert.equal(await panel.locator('img,b').count(),0);
        assert.match(await panel.textContent(),/<b>Editor<\/b>/);
        const ext = await panel.locator('.download-extension').boundingBox();
        const rect = await panel.boundingBox();
        assert(rect.x >= 0 && rect.x + rect.width <= 390 && ext.width > 12 && ext.x + ext.width < 390);
        await page.keyboard.press('Tab');
        assert.match(await page.evaluate(() => document.activeElement.href),/\/api\/downloads\/file\?id=YQ&app=app$/);
        await page.keyboard.press('Escape');
        await panel.waitFor({state:'hidden'});
    }],
    ['embedded action is scoped, old and inactive sources cannot offer files', async page => {
        await page.evaluate(() => fixture.streams.activate('current'));
        const frame = page.frameLocator('.app-stream.active iframe');
        await frame.locator('#app').waitFor({state:'attached'});
        await frame.locator('#app').evaluate((_,file) => window.ready({count:1,file}),file);
        const action = page.locator('.download-action');
        assert.equal(await action.getAttribute('href'),'/app-view/current/api/downloads/file?id=YQ');
        await page.locator('#download-btn').click();
        await page.getByText(/Files saved in this app/).waitFor();
        await page.evaluate(() => fixture.streams.activate('old'));
        await page.locator('iframe[title=old]').waitFor({state:'attached'});
        assert.equal(await page.locator('#download-btn,.download-panel').count(),0);
        await page.evaluate(file => document.querySelector('iframe[title=current]').contentWindow.ready({count:1,file}),file);
        await page.evaluate(() => fixture.streams.activate(null));
        await page.locator('#download-btn').waitFor();
        assert.equal(await action.count(),0);
    }],
];

await test('file downloads', async t => {
    const work = mkdtempSync(path.join(tmpdir(),'ivnc-download-test-'));
    const server = await createServer({configFile:false, root, cacheDir:path.join(work,'vite'),logLevel:'error',
        optimizeDeps:{noDiscovery:true,include:[]}, server:{host:'127.0.0.1',port:0,hmr:false},
        plugins:[{name:'download-fixture',configureServer(s) {
            s.middlewares.use((req,res,next) => {
                const url = req.url.split('?')[0];
                if (url === '/__test' || url.startsWith('/app-view/') && url.endsWith('/')) {
                    res.setHeader('Content-Type','text/html; charset=utf-8');
                    return res.end(url === '/__test' ? fixture : view);
                }
                if (url.endsWith('/api/downloads/file')) {
                    res.writeHead(200,{'Content-Disposition':'attachment; filename="test.pdf"','Content-Type':'application/octet-stream'});
                    return res.end('file contents');
                }
                if (url.endsWith('/api/downloads')) return res.end('{"files":[]}');
                const match = url.match(/^\/api\/apps\/(current|old)\/view$/);
                if (match) return res.end(JSON.stringify({url:'/app-view/' + match[1] + '/'}));
                next();
            });
        }}]});
    try {
        await server.listen();
        for (const name of (process.env.BROWSERS || 'chromium,webkit').split(',')) await t.test(name, async t => {
            const browser = await engines[name].launch({executablePath:name === 'chromium' ? process.env.CHROME_BIN : undefined});
            try {
                for (const [title, run] of cases) await t.test(title, async () => {
                    const page = await browser.newPage();
                    const errors = [];
                    page.on('pageerror', err => errors.push(err.message));
                    page.setDefaultTimeout(6000);
                    try {
                        await page.goto('http://127.0.0.1:' + server.httpServer.address().port + '/__test');
                        await page.waitForFunction(() => !!window.fixture);
                        await run(page);
                        assert.deepEqual(errors,[]);
                    } catch (error) {error.message += '\nBrowser errors: ' + JSON.stringify(errors); throw error;}
                    finally {await page.close();}
                });
            } finally {await browser.close();}
        });
    } finally {await server.close();rmSync(work,{recursive:true,force:true});}
});
