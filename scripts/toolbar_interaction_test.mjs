// Native input in Chromium and WebKit, using the production toolbar modules.
// npm --prefix web/ivnc exec -- playwright install chromium webkit
// npm --prefix web/ivnc run test:toolbar
// CHROME_BIN can select an installed Chromium; BROWSERS can limit the engines.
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
const styles = source.slice(source.indexOf('\t.taskbar {'), source.indexOf('\t.web-terminal-modal {'))
    + source.slice(source.indexOf('\t#mic-toggle:disabled'), source.indexOf('\t#mic-toggle.capture-error'));
const fixture = `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
<style>${styles} #desktop {position:fixed;inset:0 0 36px;background:#123}</style>
<div id="desktop"></div><div id="taskbar" class="taskbar pinned"></div>
<script type="module">
import { createToolbar } from '/toolbar.js';
import { createAppStreams } from '/app-streams.js';
import { createGestureNavigation } from '/gesture-navigation.mjs';
import { setLang } from '/lib/i18n.js?v=1';
setLang('zh');
const edge = new URLSearchParams(location.search).get('tools');
if (edge) {
    localStorage.setItem('ivnc.toolbar-assist.v1', JSON.stringify({edge, along: .72}));
    Object.defineProperty(navigator, 'maxTouchPoints', { value: 5 });
    Object.defineProperty(navigator, 'platform', { value: 'Win32' });
    window.touchPointer = Object.assign(new EventTarget(), { matches: true });
    const native = matchMedia.bind(window);
    window.matchMedia = query => query === '(hover: none) and (pointer: coarse)' ? touchPointer : native(query);
}
const data = { order_revision:1, ordered_ids:['alpha','beta','shared','remote'], windows:[
    {id:1, window_key:'00000000-0000-4000-8000-000000000001', managed_app_id:'alpha', managed_app_name:'应用 Alpha', name_revision:0, can_rename:true, title:'Alpha', app_id:'test', focused:true},
    {id:2, window_key:'00000000-0000-4000-8000-000000000002', managed_app_id:'beta', managed_app_name:'应用 Beta', name_revision:0, can_rename:true, title:'Beta', app_id:'test', focused:false},
    {id:3, window_key:'00000000-0000-4000-8000-000000000003', title:'Unmanaged', app_id:'test', focused:false}
] };
const calls = [], pointerIds = [];
let streams;
const toolbar = createToolbar({element:document.querySelector('#taskbar'),
    canReorder:new URLSearchParams(location.search).get('reorder') !== '0', canRename:true,
    onAppAction:(action, entry) => window.fixture?.actions.push({action, id:entry.appId, name:entry.appName || entry.label}),
    activateWindow:(id,key) => {
        calls.push({id,key});
        if (window.fixture?.rejectFocus) return false;
        streams.activate(null);
        if (window.fixture?.deferFocus) return true;
        data.windows.forEach(w => w.focused = w.window_key === key); render();
        return true;
    }
});
function render() { toolbar.update(data, streams.tabs(), streams.coversDesktop()); }
streams = createAppStreams({viewport:document.querySelector('#desktop'),onChange:render,onEdgeHover:()=>{}});
if (new URLSearchParams(location.search).has('multi')) toolbar.addAppControl(streams.multiAppButton);
streams.update([
    {id:'shared',name:'共享应用',name_revision:0,can_rename:true,kind:'shared',status:'running'},
    {id:'remote',name:'远程应用',name_revision:0,can_rename:true,kind:'remote',status:'connected'}
]);
render();
const navigation = createGestureNavigation({navigate:direction=>toolbar.navigate(direction),
    now:()=>window.fixture.clock, canNavigate:direction=>toolbar.canNavigate(direction),
    canHandle:source=>!document.hidden && !toolbar.interacting() && (source===window ? !streams.activeId() : streams.isActiveFrame(source))});
document.addEventListener('visibilitychange',()=>{if(document.hidden)navigation.reset()});
const extra = document.createElement('div'); extra.className='taskbar-pin fixture-tool'; extra.title='Other tool';
if (!edge) toolbar.addTool(extra);
function wheel(event,source) {
    window.fixture.wheelCount++;
    window.fixture.lastWheel=[event.deltaX,event.deltaY];
    if(!window.fixture.calibrating && navigation.wheel(event,source)) {event.preventDefault(); event.stopPropagation();}
    else window.fixture.scrolls.push([event.deltaX,event.deltaY]);
}
document.querySelector('#desktop').addEventListener('wheel',e=>wheel(e,window),{passive:false});
document.addEventListener('pointerdown', e => pointerIds.push(e.pointerId), true);
window.fixture = {data,calls,actions:[],toolbar,streams,render,pointerIds,navigation,wheel,setLang,clock:0,wheelCount:0,scrolls:[]};
</script>`;
const embedded = `<!doctype html><style>#app{position:fixed;inset:0}</style><div id="app" tabindex="0">Embedded application</div><script>
document.querySelector('#app').addEventListener('wheel',e=>parent.fixture.wheel(e,window),{passive:false});
addEventListener('message', e => {
    if(e.origin !== location.origin || e.source !== parent) return;
    if(e.data.type === 'ivnc-view-active') {
        document.documentElement.dataset.active = String(e.data.active);
        document.documentElement.dataset.visible = String(e.data.visible);
        document.documentElement.dataset.preview = String(e.data.preview);
        if(e.data.active) document.querySelector('#app').focus();
    }
});
parent.postMessage({type:'ivnc-view-ready'}, location.origin);
parent.postMessage({type:'ivnc-view-state',state:'connected'}, location.origin);
</script>`;

const row = (page, id = 'beta') => page.locator(`.toolbar-list [data-app-id="${id}"]`);
const point = async (locator, edge = false) => {
    await locator.scrollIntoViewIfNeeded();
    const rect = await locator.boundingBox();
    assert(rect, 'tab is visible');
    return { x: rect.x + (edge ? 3 : Math.min(20, rect.width / 2)), y: rect.y + rect.height / 2 };
};
const click = async (page, id = 'beta') => {
    const p = await point(row(page, id).locator('.toolbar-label'));
    await page.mouse.click(p.x, p.y);
};
const press = async (page, id = 'beta') => {
    const p = await point(row(page, id).locator('.toolbar-label'));
    await page.mouse.move(p.x, p.y); await page.mouse.down(); return p;
};
const calls = page => page.evaluate(() => fixture.calls.map(c => c.id));
const ids = page => page.locator('.toolbar-list .taskbar-item').evaluateAll(nodes => nodes.map(n => n.dataset.appId));
const saved = page => page.waitForFunction(() => document.querySelector('.toolbar-list').getAttribute('aria-busy') === 'false');
const drag = async (page, padding = false) => {
    const tab = row(page, 'alpha');
    const start = await point(padding ? tab : tab.locator('.toolbar-label'), padding);
    const end = await row(page, 'beta').boundingBox();
    await page.mouse.move(start.x, start.y); await page.mouse.down();
    await page.mouse.move(start.x + 8, start.y);
    await page.mouse.move(end.x + end.width - 2, start.y);
    return start;
};
const nativeWheel = async (page, time, dx, dy = 0) => {
    // At DPR 2 the engines translate injected wheel units differently. Measure
    // the actual DOM units once, outside gesture recognition, before replaying a
    // trace. The tested input remains native mouse.wheel in both engines.
    if (!await page.evaluate(()=>fixture.wheelScale)) {
        const initial=await page.evaluate(()=>{fixture.calibrating=true;return {count:fixture.wheelCount}});
        await page.mouse.move(200,200); await page.mouse.wheel(16,0);
        await page.waitForFunction(count=>fixture.wheelCount>count,initial.count);
        await page.evaluate(()=>{fixture.wheelScale=16/fixture.lastWheel[0];fixture.calibrating=false;fixture.scrolls=[];});
    }
    const count = await page.evaluate(time => {fixture.clock=time; return fixture.wheelCount;},time);
    const scale=await page.evaluate(()=>fixture.wheelScale);
    await page.mouse.move(200,200); await page.mouse.wheel(dx*scale,dy*scale);
    await page.waitForFunction(count=>fixture.wheelCount>count,count);
};
const localNavigation = page => page.evaluate(() => {
    fixture.deferFocus=true;
    fixture.data.windows[2].managed_app_id='gamma';
    fixture.data.ordered_ids.splice(2,0,'gamma'); fixture.data.order_revision++;
    fixture.render();
});

// The order here is the expected touch order. Register in desktop order to
// exercise both presentations of the same elements, including detached tools.
const touchTools = [
    ['keyboard-toggle', '键盘', 'Keyboard', '显示键盘', 'Show keyboard'],
    ['paste-btn', '粘贴', 'Paste'],
    ['agent-toggle', 'AI 操作', 'AI operation'],
    ['upload-btn', '上传文件', 'Upload', '上传文件到桌面', 'Upload file to desktop'],
    ['download-btn', '下载文件', 'Downloads'],
    ['terminal-btn', '终端', 'Terminal'],
    ['console-btn', '设置', 'Settings'],
    ['toolbar-display-mode', '适应窗口', 'Fit window', '当前：适应窗口；点击切换为铺满窗口', 'Current: Fit window; switch to Fill window'],
    ['pin-toggle', '固定工具栏', 'Pin bar', '取消固定', 'Unpin taskbar'],
    ['mic-toggle', '麦克风', 'Microphone', '开启麦克风 · 主桌面 · 找不到可用设备', 'Share microphone · Desktop · No device available'],
    ['camera-toggle', '摄像头', 'Camera', '开启摄像头 · 主桌面 · 手动切换本机视图时共享会跟随', 'Share camera · Desktop · Sharing follows manual switches between local views'],
    ['proxy-btn', '代理', 'Proxy'],
    ['web-back', '后退', 'Back', '网页后退', 'Back in web app'],
    ['web-forward', '前进', 'Forward', '网页前进', 'Forward in web app'],
    ['web-reload', '刷新', 'Reload', '刷新网页', 'Reload web page'],
];

async function touchPanel(page, motion = 'reduce') {
    await page.emulateMedia({ reducedMotion: motion });
    await page.setViewportSize({ width: 390, height: 844 });
    await page.evaluate(async tools => {
        const { getLang, onLangChange } = await import('/lib/i18n.js?v=1');
        fixture.omit = [];
        fixture.toolsUsed = [];
        document.querySelector('#desktop').onclick = () => fixture.toolsUsed.push('desktop');
        for (const id of ['agent-toggle', 'pin-toggle', 'toolbar-display-mode', 'keyboard-toggle', 'paste-btn',
            'web-back', 'web-forward', 'web-reload', 'upload-btn', 'download-btn', 'mic-toggle',
            'camera-toggle', 'proxy-btn', 'terminal-btn', 'console-btn']) {
            const tool = tools.find(t => t[0] === id);
            const button = ['keyboard-toggle', 'paste-btn', 'agent-toggle', 'download-btn', 'toolbar-display-mode', 'mic-toggle', 'camera-toggle'].includes(id);
            const node = document.createElement(button ? 'button' : 'div');
            node.className = 'taskbar-pin';
            if (id === 'toolbar-display-mode') node.classList.add(id);
            else node.id = id;
            node.innerHTML = '<svg width="14" height="14" viewBox="0 0 24 24"><circle cx="12" cy="12" r="4"/></svg>';
            const translate = () => {
                const index = getLang() === 'zh' ? 1 : 2;
                node.title = tool[index + 2] || tool[index];
                node.setAttribute('aria-label', node.title);
                if (id === 'toolbar-display-mode' || id === 'agent-toggle') node.dataset.toolLabel = tool[index];
            };
            translate();
            onLangChange(translate);
            if (id === 'mic-toggle') node.disabled = true;
            if (id === 'pin-toggle') {
                node.classList.add('active');
                node.setAttribute('aria-pressed', 'true');
            }
            node.onclick = event => {
                event.stopPropagation();
                fixture.toolsUsed.push([id, document.querySelector('.toolbar-more-menu').hidden]);
            };
            const place = id === 'paste-btn' ? 'touch' : ['agent-toggle', 'keyboard-toggle', 'upload-btn', 'console-btn'].includes(id) ? 'bar'
                : id.startsWith('web-') ? 'navigation' : ['download-btn', 'terminal-btn'].includes(id) ? 'wide' : 'more';
            fixture.toolbar.addTool(node, { place, toggle: id === 'pin-toggle', available: () => !fixture.omit.includes(id) });
        }
    }, touchTools);
    const assist = page.locator('.toolbar-assist'), menu = page.locator('.toolbar-assist-menu');
    await assist.waitFor();
    return { assist, menu };
}

async function checkTouchGrid(page, lang, edge, keyboardTop = Infinity) {
    const { width, height } = page.viewportSize();
    const context = `${width}×${height} ${edge} ${lang}`;
    const result = await page.evaluate(() => {
        const panel = document.querySelector('.toolbar-assist-menu');
        const button = document.querySelector('.toolbar-assist');
        const frame = panel.getBoundingClientRect();
        const bar = document.querySelector('#taskbar').getBoundingClientRect();
        const contains = (a, b) => a.left <= b.left && a.top <= b.top && a.right >= b.right && a.bottom >= b.bottom;
        panel.scrollTop = 0;
        const nodes = [...panel.querySelectorAll('.taskbar-pin')];
        const boxes = nodes.map(n => n.getBoundingClientRect());
        const tiles = nodes.map((node, i) => {
            node.scrollIntoView({ block: 'nearest' });
            const box = node.getBoundingClientRect();
            const icon = node.querySelector('svg').getBoundingClientRect();
            const name = node.querySelector('.toolbar-tool-label');
            const label = name.getBoundingClientRect();
            const range = document.createRange();
            range.selectNodeContents(name);
            const lines = [...range.getClientRects()];
            const hit = document.elementFromPoint(label.x + label.width / 2, label.y + label.height / 2);
            const style = getComputedStyle(name);
            return {
                id: node.id || node.classList[1], label: name.textContent, short: node.dataset.toolLabel,
                title: node.title, aria: node.getAttribute('aria-label'), box: boxes[i].toJSON(),
                reachable: contains(frame, box),
                readable: contains(box, label) && lines.length > 0 && lines.every(line => contains(box, line))
                    && label.height <= 30 && name.scrollWidth <= name.clientWidth && name.scrollHeight <= name.clientHeight
                    && icon.bottom <= label.top && icon.width === 22 && icon.height === 22
                    && style.fontSize === '12px' && style.lineHeight === '15px',
                // A disabled tile deliberately passes its hit to the panel.
                hit: node.disabled ? hit === panel : node.contains(hit),
            };
        });
        return {
            tiles, frame: frame.toJSON(), barTop: bar.top, button: button.getBoundingClientRect().toJSON(),
            overflow: panel.scrollWidth > panel.clientWidth,
            corner: !!document.elementFromPoint(1, 1)?.closest('.taskbar-pin, .toolbar-assist-menu'),
        };
    });
    const { frame, barTop, tiles, button } = result;
    const bottom = Math.min(height, barTop, keyboardTop);
    assert.equal(button[edge], { left: 8, top: 8, right: width - 8, bottom: Math.min(height, keyboardTop) - 8 }[edge], context);
    assert(frame.left >= 8 && frame.top >= 8 && frame.right <= width - 8 && frame.bottom <= bottom - 8, context);
    assert(!result.overflow && !result.corner, context);
    if (width - button.right - 16 >= frame.width && button.left < width / 2) assert(frame.left >= button.right, context);
    else if (button.left - 16 >= frame.width) assert(frame.right <= button.left, context);
    else if (button.top - 16 >= frame.height) assert(frame.bottom <= button.top, context);
    else if (bottom - button.bottom - 16 >= frame.height) assert(frame.top >= button.bottom, context);
    const index = lang === 'zh' ? 1 : 2;
    assert.deepEqual(tiles.map(tile => tile.id), touchTools.map(tool => tool[0]), context);
    for (const [i, tile] of tiles.entries()) {
        const { id, box } = tile, tool = touchTools[i], message = context + ' ' + id;
        assert.equal(tile.label, tool[index], message);
        assert.equal(tile.short, tile.label, message);
        assert.equal(tile.title, tool[index + 2] || tool[index], message);
        assert.equal(tile.aria, tile.title, message);
        assert(tile.reachable && tile.readable && tile.hit, message + ' ' + JSON.stringify(tile));
        assert(box.width >= 64 && box.height >= 64, message);
        assert.equal(box.width, Math.min(80, (width - 32) / 4), message);
        assert.equal(box.left, tiles[i % 4].box.left, message);
        assert.equal(box.top, tiles[i - i % 4].box.top, message);
        for (const { box: other } of tiles.slice(0, i)) {
            assert(box.left >= other.right || box.right <= other.left || box.top >= other.bottom || box.bottom <= other.top, message);
        }
    }
}

function setKeyboard(page, top, gap = 0, left = 0, right = 0) {
    return page.evaluate(({ top, gap, left, right }) => {
        const keyboard = fixture.keyboard ||= document.body.appendChild(document.createElement('div'));
        const room = innerWidth - left - right < 600 ? 76 : 44;
        keyboard.style.cssText = `position:fixed;inset:${top}px ${right}px ${gap + room}px ${left}px;z-index:1500`;
        keyboard.innerHTML = `<div class="ivnc-vkbd-inputbar" style="visibility:hidden;position:absolute;inset:100% 0 auto;height:${room}px"></div>`;
        fixture.toolbar.virtualOverlay(keyboard);
    }, { top, gap, left, right });
}

const cases = [
    ['public IP on plain HTTP uses the local copy helper and explicit external link', async page => {
        const local = new URL(page.url()).origin;
        // Loopback is a secure context even on HTTP. Serve the same local files
        // at a reserved HTTP origin to exercise the real copy-event fallback.
        await page.route('http://toolbar.test/**', async route => {
            const response = await route.fetch({ url: route.request().url().replace('http://toolbar.test', local) });
            await route.fulfill({ response });
        });
        await page.goto('http://toolbar.test/__toolbar-test');
        await page.waitForFunction(() => !!window.fixture);
        assert.equal(await page.evaluate(() => isSecureContext), false);
        const status = page.locator('#network-quality'), panel = page.locator('.toolbar-info');
        await status.click();
        assert(await panel.locator('.toolbar-ip').isHidden());
        await page.evaluate(() => {
            fixture.toolbar.updateIPv4Display('183.193.180.6');
            window.addEventListener('copy', event => {
                const data = event.clipboardData, write = data.setData.bind(data);
                data.setData = (format, value) => { window.copied = [format, value]; write(format, value); };
            }, true);
        });
        await panel.locator('.ipv4-display').click();
        assert.equal(page.context().pages().length, 1);
        await panel.getByRole('button', { name: '复制' }).click();
        assert.deepEqual(await page.evaluate(() => window.copied), ['text/plain', '183.193.180.6']);
        assert.equal(await panel.getByRole('button').innerText(), '已复制');
        const link = panel.getByRole('link', { name: '测试连通性' });
        assert.equal(await link.getAttribute('href'), 'https://ping.pe/183.193.180.6');
        assert.match(await link.getAttribute('title'), /ping\.pe/);
        assert.equal(await link.getAttribute('target'), '_blank');
        assert.equal(await link.getAttribute('rel'), 'noopener noreferrer');
        assert.equal(await panel.getByRole('link', { name: '查看' }).getAttribute('href'), '/connect');
        await page.evaluate(() => fixture.toolbar.updateIPv4Display('--'));
        assert(await panel.locator('.toolbar-ip').isHidden());
        assert.doesNotMatch(await status.getAttribute('aria-label'), /183\.193/);
    }],
    ['dragging, menus, the launcher popup and the terminal block hover, hovering pen works', async page => {
        const status = page.locator('#network-quality'), panel = page.locator('.toolbar-info');
        const hover = () => status.dispatchEvent('pointermove', { pointerType: 'pen', buttons: 0 });
        await page.mouse.move(60, 60);
        await page.mouse.down();
        await status.hover();
        await page.waitForTimeout(200);
        assert(await panel.isHidden());
        await page.mouse.up();
        await row(page, 'beta').click({ button: 'right' });
        await hover(); await page.waitForTimeout(180);
        assert(await panel.isHidden());
        await page.keyboard.press('Escape');
        for (const html of ['<dialog class="launcher-popup" open></dialog>', '<section class="web-terminal-modal"></section>']) {
            await page.evaluate(html => document.body.insertAdjacentHTML('beforeend', html), html);
            await hover(); await page.waitForTimeout(180);
            assert(await panel.isHidden());
            await page.locator('.launcher-popup, .web-terminal-modal').evaluate(n => n.remove());
        }
        await hover();
        await panel.waitFor({ timeout: 350 });
        await page.mouse.click(100, 80);
        assert(await panel.isHidden());
    }],
    ['tool icons match the keyboard button and use the brighter active color', async page => {
        await page.evaluate(() => {
            document.body.style.color = '#fff';
            for (const [id, label] of [['pin','固定'],['upload','上传'],['proxy','代理'],['terminal','终端'],['settings','设置']]) {
                const node = document.createElement('div');
                node.className = 'taskbar-pin'; node.id = id; node.title = label; node.textContent = label;
                fixture.toolbar.addTool(node);
            }
            const keyboard = document.createElement('button');
            keyboard.id = 'keyboard-toggle'; keyboard.className = 'taskbar-pin'; keyboard.textContent = '中';
            fixture.toolbar.addTool(keyboard);
        });
        const color = node => page.locator(node).evaluate(element => getComputedStyle(element).color);
        const keyboard = await color('#keyboard-toggle');
        assert.equal(keyboard, 'rgb(255, 255, 255)');
        for (const id of ['pin','upload','proxy','terminal','settings']) assert.equal(await color('#' + id), keyboard);
        await page.locator('#pin').evaluate(node => node.classList.add('active'));
        assert.equal(await color('#pin'), 'rgb(138, 187, 255)');
        await page.locator('#upload').evaluate(node => node.classList.add('disabled'));
        assert.equal(await page.locator('#upload').evaluate(node => getComputedStyle(node).opacity), '0.4');
    }],
    ['swipe navigation remains available without a toolbar toggle after reloading old preferences', async page => {
        await page.evaluate(()=>localStorage.setItem('test.gesture_navigation','false'));
        await page.reload(); await page.waitForFunction(()=>!!window.fixture);
        assert.equal(await page.locator('.toolbar-gesture-action').count(),0);
        await nativeWheel(page,0,120); assert.deepEqual(await calls(page),[2]);
        await page.evaluate(()=>fixture.setLang('en'));
        assert.equal(await page.getByRole('button',{name:'Swipe to switch apps',exact:true}).count(),0);
    }],
    ['compact pointer tools have no swipe toggle in either toolbar or overflow menu', async page => {
        await page.setViewportSize({width:430,height:800});
        await page.locator('.toolbar-more').click();
        assert(await page.locator('.toolbar-more-menu .fixture-tool').isVisible());
        assert.equal(await page.locator('.toolbar-gesture-action').count(),0);
        assert(await page.getByRole('button', {name:'工具', exact:true}).isHidden());
    }],
    ['a coarse touch screen keeps the draggable white ring and leaves network status and tabs in the bar', async page => {
        const { assist, menu } = await touchPanel(page, 'no-preference');
        await page.setViewportSize({ width: 800, height: 700 });
        await page.evaluate(() => fixture.toolbar.updateNetwork('good', null, 1));
        assert.equal(await page.locator('.toolbar-assist svg').count(), 0);
        assert.equal(await page.locator('#taskbar .toolbar-tools > .taskbar-pin').count(), 0);
        assert.equal(await page.locator('#taskbar #network-quality').count(), 1);
        assert(await page.locator('#taskbar .toolbar-list .taskbar-item').count() > 0);
        const before = await assist.boundingBox();
        const mic = menu.locator('#mic-toggle');
        await mic.evaluate(node => {
            node.disabled = false;
            node.classList.add('active');
            node.setAttribute('aria-pressed', 'true');
        });
        await assist.click();
        const pin = menu.locator('#pin-toggle');
        await pin.waitFor();
        assert.equal(before.width, 48);
        assert.equal(before.height, 48);
        assert.equal(await pin.evaluate(node => getComputedStyle(node).color), 'rgb(138, 187, 255)');
        assert.equal(await mic.evaluate(node => getComputedStyle(node).backgroundColor), 'rgb(94, 32, 32)');
        assert.equal(await pin.locator('.toolbar-tool-label').innerText(), '固定工具栏');
        assert.equal(await pin.evaluate(node => getComputedStyle(node.parentElement).display), 'grid');
        const network = await page.locator('#network-quality').boundingBox();
        const pinBox = await pin.boundingBox();
        assert(pinBox.y + pinBox.height <= network.y);
        await pin.click();
        await menu.waitFor({ state: 'hidden' });
        const glyph = await assist.evaluate(node => node.innerHTML);
        await pin.evaluate(node => node.classList.remove('active'));
        assert.equal(await assist.evaluate(node => node.innerHTML), glyph);
        const opened = await assist.boundingBox();
        const start = { x: opened.x + opened.width / 2, y: opened.y + opened.height / 2 };
        await assist.click();
        await page.mouse.move(start.x, start.y);
        await page.mouse.down();
        for (const step of [30, 80, 140, 200]) await page.mouse.move(start.x + step, start.y);
        await page.mouse.up();
        const after = await assist.boundingBox();
        assert(after.x > before.x + 40);
        await menu.waitFor({ state: 'hidden', timeout: 1000 });
        const stored = await page.evaluate(() => JSON.parse(localStorage.getItem('ivnc.toolbar-assist.v1')));
        assert.equal(stored.edge, 'bottom');
    }, '?tools=left', true],
    ...['left', 'right', 'top', 'bottom'].map(edge => [`touch panel at the ${edge} edge keeps all 15 labels readable across rotations and languages`, async page => {
        const { assist, menu } = await touchPanel(page);
        assert.equal(await assist.getAttribute('aria-controls'), await menu.getAttribute('id'));
        assert.equal(await assist.getAttribute('aria-expanded'), 'false');
        await assist.tap();
        assert.equal(await assist.getAttribute('aria-expanded'), 'true');
        assert.equal(await menu.evaluate(node => node.getAnimations().length), 0);
        for (const [width, height] of [[320, 568], [390, 844], [844, 390], [820, 1180], [1180, 820]]) {
            await page.setViewportSize({ width, height });
            await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
            for (const lang of ['zh', 'en']) {
                await page.evaluate(lang => fixture.setLang(lang), lang);
                assert.equal(await assist.getAttribute('aria-label'), lang === 'zh' ? '工具' : 'Tools');
                await checkTouchGrid(page, lang, edge);
            }
        }
    }, '?tools=' + edge, true]),
    ['minimum-width labels and a short visual viewport keep the whole grid reachable', async page => {
        const { assist, menu } = await touchPanel(page);
        await page.setViewportSize({ width: 288, height: 568 });
        await page.evaluate(() => fixture.setLang('en'));
        await assist.tap();
        await checkTouchGrid(page, 'en', 'right');
        await page.setViewportSize({ width: 568, height: 280 });
        await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
        await checkTouchGrid(page, 'en', 'right');
        await page.evaluate(() => {
            Object.defineProperties(visualViewport, {
                offsetLeft: { value: 30 }, offsetTop: { value: 20 }, width: { value: 320 }, height: { value: 220 },
            });
            visualViewport.dispatchEvent(new Event('scroll'));
        });
        const box = await menu.boundingBox();
        assert(box.x >= 38 && box.x + box.width <= 342 && box.y >= 28 && box.y + box.height <= 188);
    }, '?tools=right', true],
    ['disabled tools explain themselves, blank space absorbs taps and Settings takes two taps', async page => {
        const { assist, menu } = await touchPanel(page);
        const reason = menu.getByRole('status', { includeHidden: true });
        const tapTile = async id => {
            const box = await page.locator('#' + id).boundingBox();
            await page.touchscreen.tap(box.x + 6, box.y + 6);
        };
        await assist.tap();
        assert(await reason.isHidden());
        const box = await menu.boundingBox();
        await page.touchscreen.tap(box.x + box.width - 24, box.y + box.height - 24);
        assert(await menu.isVisible());
        await tapTile('mic-toggle');
        assert(await reason.isVisible());
        assert.equal(await reason.innerText(), await page.locator('#mic-toggle').getAttribute('title'));
        await page.locator('#upload-btn').evaluate(node => node.classList.add('disabled'));
        await tapTile('upload-btn');
        assert.equal(await reason.innerText(), '上传文件到桌面 · 暂时不可用');
        await page.evaluate(() => fixture.setLang('en'));
        assert.equal(await reason.innerText(), 'Upload file to desktop · Not available right now');
        assert.deepEqual(await page.evaluate(() => fixture.toolsUsed), []);
        await assist.tap();
        assert.equal(await reason.textContent(), '');
        for (const id of ['console-btn', 'terminal-btn', 'pin-toggle']) {
            await assist.tap();
            assert(await reason.isHidden());
            await tapTile(id);
            assert(await menu.isHidden());
            assert.deepEqual(await page.evaluate(() => fixture.toolsUsed.pop()), [id, true]);
        }
    }, '?tools=left', true],
    ['the built-in keyboard temporarily limits the button and scrollable panel, even when resized or moved', async page => {
        const { assist, menu } = await touchPanel(page);
        const stored = () => page.evaluate(() => localStorage.getItem('ivnc.toolbar-assist.v1'));
        const original = await assist.boundingBox(), position = await stored();
        const above = async (node, limit) => {
            const rect = await node.boundingBox();
            assert(rect.y >= 8 && rect.y + rect.height <= limit - 8);
            const level = await node.evaluate(el => Number(getComputedStyle(el).zIndex));
            assert(level > 1500 && level < 1800);
        };
        await setKeyboard(page, 510);
        await above(assist, 510);
        await assist.tap();
        await above(menu, 510);
        await setKeyboard(page, 160);
        await above(assist, 160);
        await above(menu, 160);
        assert(await menu.evaluate(n => n.scrollHeight > n.clientHeight && getComputedStyle(n).overscrollBehaviorY === 'contain'));
        await checkTouchGrid(page, 'zh', 'bottom', 160);
        // Only the reserved, still hidden candidate layer overlaps the bottom button.
        await setKeyboard(page, 320, 24);
        await above(assist, 320);
        await setKeyboard(page, 320, 100);
        assert.deepEqual(await assist.boundingBox(), original);
        await page.setViewportSize({ width: 844, height: 390 });
        await setKeyboard(page, 142);
        await above(assist, 142);
        await above(menu, 142);
        await page.locator('#web-reload').tap();
        assert.deepEqual(await page.evaluate(() => fixture.toolsUsed), [['web-reload', true]]);
        await page.setViewportSize({ width: 390, height: 844 });
        await assist.tap();
        assert(await menu.isVisible());
        await setKeyboard(page, 480);
        await above(menu, 480);
        await page.evaluate(() => { fixture.keyboard.remove(); fixture.toolbar.virtualOverlay(null); });
        assert.deepEqual(await assist.boundingBox(), original);
        assert.equal(await stored(), position);
        await checkTouchGrid(page, 'zh', 'bottom');
    }, '?tools=bottom', true],
    ['the round button avoids a floating keyboard only while its saved position is covered', async page => {
        const { assist, menu } = await touchPanel(page);
        const original = await assist.boundingBox();
        for (const dy of [0, 1, 2, 3]) {
            await setKeyboard(page, 320 - dy, 100 + dy);
            const box = await assist.boundingBox();
            assert(box.y >= 8 && box.y + box.height <= 320 - dy - 8);
        }
        await setKeyboard(page, 320, 100, 80);
        assert.deepEqual(await assist.boundingBox(), original);
        await setKeyboard(page, 20, 100);
        const below = await assist.boundingBox();
        assert(below.y >= 844 - 100 && below.y + below.height <= 844);
        await setKeyboard(page, 20, 0, 0, 80);
        const beside = await assist.boundingBox();
        assert(beside.x >= 390 - 80 && beside.x + beside.width <= 390);
        await assist.tap();
        await checkTouchGrid(page, 'zh', 'right');
        await setKeyboard(page, 0);
        assert.deepEqual(await assist.boundingBox(), original);
        assert(await menu.isVisible());
        await assist.tap();
        await setKeyboard(page, 510);
        const start = await assist.boundingBox();
        await page.mouse.move(start.x + 24, start.y + 24);
        await page.mouse.down();
        await page.mouse.move(32, 180);
        const dropped = await assist.boundingBox();
        await page.mouse.up();
        assert.deepEqual(await assist.boundingBox(), dropped);
    }, '?tools=left', true],
    ['tools are packed without holes, then return to the original mouse fold without touch sizing', async page => {
        const { assist, menu } = await touchPanel(page);
        const names = selector => page.locator(selector + ' > .taskbar-pin').evaluateAll(nodes => nodes.map(n => n.id || n.classList[1]));
        await assist.tap();
        const full = await menu.boundingBox();
        await page.evaluate(() => {
            fixture.omit = ['download-btn', 'web-back', 'web-forward', 'web-reload'];
            const extra = document.createElement('button');
            extra.className = 'taskbar-pin'; extra.id = 'unknown'; extra.title = 'New';
            fixture.toolbar.addTool(extra, { index: 0, available: () => fixture.omit.length > 0 });
        });
        const fewer = await menu.boundingBox();
        assert(fewer.height < full.height && fewer.y > full.y);
        assert.deepEqual(await names('.toolbar-assist-menu'), [
            'keyboard-toggle', 'paste-btn', 'agent-toggle', 'upload-btn', 'terminal-btn', 'console-btn', 'toolbar-display-mode',
            'pin-toggle', 'mic-toggle', 'camera-toggle', 'proxy-btn', 'unknown',
        ]);
        await page.evaluate(() => { fixture.omit = []; fixture.toolbar.refreshTools(); });
        assert.deepEqual(await menu.boundingBox(), full);
        await page.evaluate(() => { touchPointer.matches = false; touchPointer.dispatchEvent(new Event('change')); });
        assert(await assist.isHidden());
        assert.equal(await assist.getAttribute('aria-expanded'), 'false');
        const fold = page.locator('.toolbar-status .toolbar-more-menu');
        assert(await fold.isHidden());
        await page.locator('.toolbar-more').click();
        assert.deepEqual(await names('.toolbar-tools'), ['agent-toggle', 'keyboard-toggle', 'upload-btn', 'console-btn']);
        assert.deepEqual(await names('.toolbar-more-menu'), ['pin-toggle', 'toolbar-display-mode', 'web-back', 'web-forward', 'web-reload',
            'download-btn', 'mic-toggle', 'camera-toggle', 'proxy-btn', 'terminal-btn']);
        assert(await fold.evaluate(n => ['left', 'top', 'height', 'width', 'maxHeight', 'maxWidth', 'transformOrigin'].every(k => !n.style[k])));
        assert(await fold.locator('.taskbar-pin').evaluateAll(nodes => nodes.every(n => n.offsetWidth === 40 && n.offsetHeight === 40)));
        assert.equal(await fold.locator('.toolbar-tool-label:visible').count(), 0);
        await page.locator('#pin-toggle').click();
        assert(await fold.isVisible());
        await page.keyboard.press('Escape');
        await page.setViewportSize({ width: 1180, height: 820 });
        await page.locator('.toolbar-tools #web-reload').waitFor();
        assert.deepEqual(await names('.toolbar-tools'), ['agent-toggle', 'keyboard-toggle', 'upload-btn', 'download-btn', 'terminal-btn',
            'console-btn', 'web-back', 'web-forward', 'web-reload']);
    }, '?tools=left', true],
    ['round button, outside, Escape, keyboard, hidden page and rapid toggles close the touch panel', async page => {
        const { assist, menu } = await touchPanel(page, 'no-preference');
        const closed = async () => {
            await menu.waitFor({ state: 'hidden', timeout: 1000 });
            assert.equal(await assist.getAttribute('aria-expanded'), 'false');
        };
        await assist.tap();
        await assist.tap();
        await closed();
        await assist.tap();
        await page.touchscreen.tap(10, 20);
        await closed();
        await assist.press('Enter');
        await page.keyboard.press('Escape');
        await closed();
        assert(await assist.evaluate(n => n === document.activeElement));
        await assist.press('Space');
        await page.locator('#pin-toggle').press('Enter');
        await closed();
        assert(await assist.evaluate(n => n === document.activeElement));
        await assist.tap();
        await page.evaluate(() => {
            Object.defineProperty(document, 'hidden', { value: true, configurable: true });
            document.dispatchEvent(new Event('visibilitychange'));
            delete document.hidden;
        });
        await closed();
        await assist.tap();
        await assist.evaluate(node => {
            node.click();
            node.getBoundingClientRect();
            node.click();
        });
        await page.waitForFunction(() => {
            const menu = document.querySelector('.toolbar-assist-menu');
            return !menu.hidden && getComputedStyle(menu).opacity === '1' && getComputedStyle(menu).transform === 'none';
        }, null, { timeout: 1000 });
        assert.equal(await assist.getAttribute('aria-expanded'), 'true');
    }, '?tools=right', true],
    ['an iPad-sized desktop Safari shows the fixed circle in portrait and landscape', async page => {
        await page.addInitScript(() => {
            Object.defineProperty(navigator, 'platform', { get: () => 'MacIntel', configurable: true });
            Object.defineProperty(navigator, 'maxTouchPoints', { get: () => 5, configurable: true });
        });
        await page.reload();
        for (const size of [{ width: 1024, height: 768 }, { width: 1366, height: 1024 }]) {
            await page.setViewportSize(size);
            await page.waitForFunction(() => !!window.fixture);
            await page.getByRole('button', { name: '工具', exact: true }).waitFor();
            assert.equal(await page.locator('#taskbar .toolbar-tools > .taskbar-pin').count(), 0);
        }
    }, '', true],
    ['a fine-pointer touch laptop keeps the tools in the toolbar', async page => {
        await page.addInitScript(() => {
            Object.defineProperty(navigator, 'platform', { get: () => 'Win32', configurable: true });
            Object.defineProperty(navigator, 'maxTouchPoints', { get: () => 10, configurable: true });
            const native = window.matchMedia.bind(window);
            window.matchMedia = (text) => text === '(hover: none) and (pointer: coarse)'
                ? { matches: false, media: text, addEventListener() {}, removeEventListener() {}, dispatchEvent() { return false; } }
                : native(text);
        });
        await page.reload();
        await page.setViewportSize({ width: 1280, height: 800 });
        await page.waitForFunction(() => !!window.fixture);
        assert(await page.getByRole('button', { name: '工具', exact: true }).isHidden());
        assert(await page.locator('#taskbar .toolbar-tools .fixture-tool').isVisible());
    }, '', true],
    ['direction queries use the pending navigation target without activating any app', async page => {
        await localNavigation(page);
        await page.evaluate(()=>{fixture.streams.update([]);fixture.render()});
        assert.equal(await page.evaluate(()=>fixture.toolbar.canNavigate(-1)),false);
        assert.equal(await page.evaluate(()=>fixture.toolbar.canNavigate(1)),true);
        assert.deepEqual(await calls(page),[]);
        await page.evaluate(()=>{fixture.toolbar.navigate(1);fixture.toolbar.navigate(1)});
        assert.equal(await page.evaluate(()=>fixture.toolbar.canNavigate(1)),false);
        assert.equal(await page.evaluate(()=>fixture.toolbar.canNavigate(-1)),true);
        assert.deepEqual(await calls(page),[2,3]);
    }],
    ['native outward swipes at an edge and a single app scroll from their first sample', async page => {
        await nativeWheel(page,0,-120);
        assert.deepEqual(await calls(page),[]);
        assert.deepEqual(await page.evaluate(()=>fixture.scrolls),[[-120,0]]);
        await page.evaluate(()=>{fixture.streams.update([]);fixture.data.windows=fixture.data.windows.slice(0,1);fixture.render()});
        await nativeWheel(page,400,120);
        assert.deepEqual(await page.evaluate(()=>fixture.scrolls),[[-120,0],[120,0]]);
    }],
    ['rapid navigation advances from pending intent across delayed and intermediate focus updates', async page => {
        await localNavigation(page);
        await page.evaluate(()=>{fixture.toolbar.navigate(1);fixture.toolbar.navigate(1);});
        assert.deepEqual(await calls(page),[2,3]);
        assert.equal(await row(page,'gamma').getAttribute('aria-busy'),'true');
        assert(await row(page,'alpha').evaluate(n=>n.classList.contains('focused')));
        await page.evaluate(()=>{
            fixture.data.windows.forEach(w=>w.focused=w.id===2);fixture.render();
            fixture.toolbar.navigate(-1);
            fixture.data.windows.forEach(w=>w.focused=w.id===3);fixture.render();
            fixture.data.windows.forEach(w=>w.focused=w.id===2);fixture.render();
        });
        assert.deepEqual(await calls(page),[2,3,2]);
        assert.equal(await row(page,'beta').getAttribute('aria-busy'),'false');
        assert(await row(page,'beta').evaluate(n=>n.classList.contains('focused')));
    }],
    ['a direct tab click supersedes pending swipes even when its old focus is still active', async page => {
        await localNavigation(page);
        await page.evaluate(()=>{fixture.toolbar.navigate(1);fixture.toolbar.navigate(1);});
        await click(page,'alpha');
        await page.evaluate(()=>{
            fixture.render();
            fixture.data.windows.forEach(w=>w.focused=w.id===2);fixture.render();
            fixture.toolbar.navigate(1);
        });
        assert.deepEqual(await calls(page),[2,3,1,2]);
    }],
    ['pending navigation follows reordered keys and clears when its target disappears', async page => {
        await localNavigation(page);
        await page.evaluate(()=>{
            fixture.toolbar.navigate(1);
            fixture.data.ordered_ids=['beta','alpha','gamma','shared','remote'];fixture.data.order_revision++;fixture.render();
            fixture.toolbar.navigate(1);
            fixture.data.windows=fixture.data.windows.filter(w=>w.id!==1);fixture.render();
        });
        assert.deepEqual(await calls(page),[2,1]);
        assert.equal(await page.locator('.switch-pending').count(),0);
    }],
    ['failed, timed out and explicitly reset navigation return to confirmed focus', async page => {
        await localNavigation(page);
        await page.evaluate(()=>{fixture.rejectFocus=true;fixture.toolbar.navigate(1);fixture.rejectFocus=false;fixture.toolbar.navigate(1);});
        assert.deepEqual(await calls(page),[2,2]);
        await page.waitForFunction(()=>!document.querySelector('.switch-pending'));
        await page.evaluate(()=>{fixture.toolbar.navigate(1);fixture.toolbar.resetNavigation();fixture.toolbar.navigate(1);});
        assert.deepEqual(await calls(page),[2,2,2,2]);
    }],
    ['navigation skips invalid windows, stops at the ends and resets when the page hides', async page => {
        await localNavigation(page);
        await page.evaluate(()=>{
            fixture.streams.update([]);
            fixture.data.windows[1].window_key='';fixture.render();
            fixture.toolbar.navigate(1);
            if(fixture.toolbar.navigate(1)!==null) throw Error('navigation wrapped at the last app');
            Object.defineProperty(document,'hidden',{configurable:true,value:true});
            document.dispatchEvent(new Event('visibilitychange'));delete document.hidden;
            fixture.toolbar.navigate(1);
        });
        assert.deepEqual(await calls(page),[3,3]);
    }],
    ['native wheel bursts switch desktop/shared/remote views within 160 ms and keep existing iframes', async page => {
        await nativeWheel(page,0,120);
        for(const [t,dx] of [[16,50],[32,20],[48,5],[64,1],[160,55],[176,55]]) await nativeWheel(page,t,dx);
        await page.waitForFunction(()=>fixture.streams.activeId()==='shared' && document.querySelector('.app-stream.active iframe')?.contentDocument?.documentElement?.dataset.active==='true');
        await page.evaluate(()=>window.originalShared=document.querySelector('.app-stream.active iframe'));
        for(const [t,dx] of [[192,30],[208,6],[224,1],[320,55],[336,55]]) await nativeWheel(page,t,dx);
        await page.waitForFunction(()=>fixture.streams.activeId()==='remote' && document.querySelector('.app-stream.active iframe')?.contentDocument?.documentElement?.dataset.active==='true');
        await page.evaluate(()=>window.originalRemote=document.querySelector('.app-stream.active iframe'));
        for(const [t,dx] of [[480,-55],[496,-55],[640,-55],[656,-55]]) await nativeWheel(page,t,dx);
        assert.deepEqual(await calls(page),[2,2]);
        assert.equal(await page.evaluate(()=>fixture.streams.activeId()),null);
        assert(await page.evaluate(()=>originalShared.isConnected && originalRemote.isConnected));
        assert.deepEqual(await page.evaluate(()=>fixture.scrolls),[]);
    }, '', true],
    ['native vertical scrolling and modified horizontal scrolling do not switch apps', async page => {
        await nativeWheel(page,0,0,80);
        await page.keyboard.down('Shift');
        await nativeWheel(page,400,120);
        await page.keyboard.up('Shift');
        assert.deepEqual(await calls(page),[]);
        assert.deepEqual(await page.evaluate(()=>fixture.scrolls),[[0,80],[120,0]]);
    }],
    ['native title, padding and unmanaged tab clicks', async page => {
        await click(page);
        const edge = await point(row(page, 'alpha'), true); await page.mouse.click(edge.x, edge.y);
        const unmanaged = page.locator('.toolbar-list [data-key$="000003"] .toolbar-label');
        const p = await point(unmanaged); await page.mouse.click(p.x, p.y);
        assert.deepEqual(await calls(page), [2,1,3]);
    }],
    ['text nodes survive same-state refresh and rename during a press', async page => {
        // Exercise text hit testing too, independently of decorative pointer-events.
        await row(page).locator('.toolbar-label').evaluate(n => n.style.pointerEvents = 'auto');
        await page.evaluate(() => {
            window.savedRow = document.querySelector('[data-app-id="beta"]');
            window.savedText = savedRow.querySelector('.toolbar-label').firstChild;
        });
        await press(page);
        await page.evaluate(() => {
            fixture.render();
            const app = fixture.data.windows[1]; app.managed_app_name = '新应用名称'; app.name_revision++;
            fixture.render();
        });
        assert.equal(await row(page).locator('.toolbar-label').textContent(), '应用 Beta');
        await page.mouse.up();
        assert.deepEqual(await calls(page), [2]);
        assert.equal(await row(page).locator('.toolbar-label').textContent(), '新应用名称');
        assert(await page.evaluate(() => savedRow === document.querySelector('[data-app-id="beta"]') && savedText === savedRow.querySelector('.toolbar-label').firstChild));
    }],
    ['non-sortable tabs remain clickable during background refresh', async page => {
        await press(page);
        await page.evaluate(() => { fixture.data.windows[1].managed_app_name = '更新名称'; fixture.data.windows[1].name_revision++; fixture.render(); });
        await page.mouse.up();
        assert.deepEqual(await calls(page), [2]);
        assert.equal(await row(page).locator('.toolbar-label').textContent(), '更新名称');
    }, '?reorder=0'],
    ['background reordering waits for the click and activates the original key', async page => {
        const before = await ids(page); await press(page);
        await page.evaluate(() => { fixture.data.ordered_ids.reverse(); fixture.data.order_revision++; fixture.render(); });
        assert.deepEqual(await ids(page), before);
        await page.mouse.up();
        assert.deepEqual(await calls(page), [2]);
        assert.deepEqual((await ids(page)).slice(0,4), ['remote','shared','beta','alpha']);
    }],
    ['a removed and reinserted tab cannot complete a stale click', async page => {
        await press(page);
        await page.evaluate(() => {
            const removed = fixture.data.windows.splice(1,1)[0]; fixture.render();
            fixture.data.windows.push(removed); fixture.render();
        });
        await page.mouse.up();
        assert.deepEqual(await calls(page), []);
        await click(page); assert.deepEqual(await calls(page), [2]);
    }],
    ['sub-threshold pointer movement remains one ordinary click', async page => {
        const p = await press(page); await page.mouse.move(p.x + 3, p.y + 1); await page.mouse.up();
        assert.deepEqual(await calls(page), [2]);
        assert.equal(await page.locator('.toolbar-drag-ghost').count(), 0);
    }],
    ['vertical pointer movement inside a tab does not start sorting', async (page, api) => {
        const p = await press(page); await page.mouse.move(p.x + 1, p.y - 8);
        assert.equal(await page.locator('.toolbar-drag-ghost').count(), 0);
        await page.mouse.up();
        assert.deepEqual(await calls(page), [2]); assert.equal(api.orders.length, 0);
    }],
    ['row drag persists once and the immediate next click is accepted', async (page, api) => {
        await drag(page);
        assert.deepEqual((await ids(page)).slice(0,2), ['beta','alpha']);
        assert.equal(api.orders.length, 0);
        await page.mouse.up(); await saved(page);
        assert.equal(api.orders.length, 1); assert.deepEqual(api.orders[0].ordered_ids.slice(0,2), ['beta','alpha']);
        assert.deepEqual(await calls(page), []);
        await click(page); assert.deepEqual(await calls(page), [2]);
    }],
    ['tabs have no handle and dragging their padding also sorts', async (page, api) => {
        assert.equal(await page.locator('.taskbar-item button').count(), 0);
        assert.equal(await row(page).evaluate(n => getComputedStyle(n).cursor), 'grab');
        await drag(page, true); await page.mouse.up();
        await saved(page);
        assert.equal(api.orders.length, 1); assert.deepEqual(await calls(page), []);
        const p = await point(row(page), true); await page.mouse.click(p.x,p.y);
        assert.deepEqual(await calls(page), [2]);
    }],
    ['trailing tab padding can drag left with a preview before release', async (page, api) => {
        const a = await row(page,'alpha').boundingBox(), b = await row(page).boundingBox();
        const y = b.y + b.height / 2;
        await page.mouse.move(b.x + b.width - 3,y); await page.mouse.down();
        await page.mouse.move(b.x + b.width - 11,y); await page.mouse.move(a.x + 3,y);
        assert.deepEqual((await ids(page)).slice(0,2), ['beta','alpha']);
        assert.equal(api.orders.length, 0);
        await page.mouse.up(); await saved(page);
        assert.equal(api.orders.length, 1); assert.deepEqual(await calls(page), []);
    }],
    ['left and right arrows reorder the focused tab and preserve focus', async (page, api) => {
        await row(page).focus(); await page.keyboard.press('ArrowLeft'); await saved(page);
        assert.deepEqual((await ids(page)).slice(0,2), ['beta','alpha']);
        assert(await row(page).evaluate(n => document.activeElement === n));
        await page.keyboard.press('ArrowRight'); await saved(page);
        assert.deepEqual((await ids(page)).slice(0,2), ['alpha','beta']);
        assert(await row(page).evaluate(n => document.activeElement === n));
        assert.equal(api.orders.length, 2); assert.deepEqual(await calls(page), []);
    }],
    ['read-only tabs reject mouse and keyboard sorting while clicks still work', async (page, api) => {
        await drag(page); await page.mouse.up();
        assert.equal(api.orders.length, 0);
        assert.deepEqual((await ids(page)).slice(0,2), ['alpha','beta']);
        await row(page).focus(); await page.keyboard.press('ArrowLeft');
        assert.equal(api.orders.length, 0);
        await click(page); assert.deepEqual(await calls(page), [2]);
    }, '?reorder=0'],
    ['Escape cancels a drag without swallowing the next click', async (page, api) => {
        await drag(page); await page.keyboard.press('Escape'); await page.mouse.up();
        assert.equal(api.orders.length, 0); assert.deepEqual(await calls(page), []);
        assert.equal(await page.locator('.toolbar-drag-ghost').count(), 0);
        await click(page); assert.deepEqual(await calls(page), [2]);
    }],
    ['losing pointer capture cancels sorting and releases the toolbar', async (page, api) => {
        const start = await drag(page);
        await page.evaluate(() => {
            const viewport = document.querySelector('.toolbar-viewport');
            viewport.releasePointerCapture(fixture.pointerIds.at(-1));
        });
        await page.mouse.move(start.x + 10,start.y);
        await page.waitForFunction(() => !fixture.toolbar.interacting());
        await page.mouse.up();
        assert.equal(api.orders.length, 0); assert.deepEqual(await calls(page), []);
        assert.equal(await page.locator('.toolbar-drag-ghost').count(), 0);
        await click(page); assert.deepEqual(await calls(page), [2]);
    }],
    ['releasing outside the toolbar cancels sorting and activation', async (page, api) => {
        await press(page); await page.mouse.move(20,20); await page.mouse.up();
        assert.equal(api.orders.length, 0); assert.deepEqual(await calls(page), []);
        assert.equal(await page.locator('.toolbar-drag-ghost').count(), 0);
        await click(page); assert.deepEqual(await calls(page), [2]);
    }],
    ['pointer cancellation is scoped to the active pointer', async page => {
        await press(page);
        await page.evaluate(() => document.dispatchEvent(new PointerEvent('pointercancel', {pointerId:999,bubbles:true})));
        assert(await page.evaluate(() => fixture.toolbar.interacting()));
        await page.evaluate(() => document.dispatchEvent(new PointerEvent('pointercancel', {pointerId:fixture.pointerIds.at(-1),bubbles:true})));
        assert.equal(await page.evaluate(() => fixture.toolbar.interacting()), false);
        await page.mouse.up(); assert.deepEqual(await calls(page), []);
        await click(page); assert.deepEqual(await calls(page), [2]);
    }],
    ['Enter, Space, the right-click action menu and F2 retain their local behavior', async page => {
        await row(page).focus(); await page.keyboard.press('Enter'); await page.keyboard.press('Space');
        assert.deepEqual(await calls(page), [2,2]);
        const p = await point(row(page).locator('.toolbar-label'));
        await page.mouse.click(p.x,p.y,{button:'right'});
        const menu = page.locator('.toolbar-app-menu');
        assert.equal(await menu.isVisible(), true);
        assert.deepEqual(await menu.locator('button:visible').allTextContents(), ['停止', '重启', '日志', '编辑', '重命名']);
        await menu.locator('[data-action="rename"]').click();
        assert.equal(await page.locator('.toolbar-rename').isVisible(), true);
        await page.keyboard.press('Escape'); await row(page).focus(); await page.keyboard.press('F2');
        assert.equal(await page.locator('.toolbar-rename').isVisible(), true);
        assert.deepEqual(await calls(page), [2,2]);
        await page.keyboard.press('Escape'); await click(page); assert.deepEqual(await calls(page), [2,2,2]);
    }],
    ['the action menu follows running state and opens logs or edit without switching apps', async (page, api) => {
        const menu = page.locator('.toolbar-app-menu');
        const open = async () => {
            const p = await point(row(page, 'shared').locator('.toolbar-label'));
            await page.mouse.click(p.x, p.y, {button:'right'});
            await menu.waitFor({state:'visible'});
        };
        await open();
        assert.deepEqual(await menu.locator('button:visible').allTextContents(), ['停止', '重启', '日志', '编辑', '重命名']);
        await menu.locator('[data-action="logs"]').click();
        assert.deepEqual(await page.evaluate(() => fixture.actions), [{action:'logs', id:'shared', name:'共享应用'}]);
        assert.equal(await menu.isVisible(), false);
        await page.evaluate(() => {
            fixture.actions = [];
            fixture.streams.update([
                {id:'shared',name:'共享应用',name_revision:0,can_rename:true,kind:'shared',status:'stopped'},
                {id:'remote',name:'远程应用',name_revision:0,can_rename:true,kind:'remote',status:'connected'}
            ]);
            fixture.render();
        });
        await open();
        assert.deepEqual(await menu.locator('button:visible').allTextContents(), ['重启', '日志', '编辑', '重命名']);
        const remote = await point(row(page, 'remote').locator('.toolbar-label'));
        await page.mouse.click(remote.x, remote.y, {button:'right'});
        assert.deepEqual(await menu.locator('button:visible').allTextContents(), ['停止', '重新连接', '编辑', '重命名']);
        await page.keyboard.press('Escape');
        await open();
        await menu.locator('[data-action="edit"]').click();
        assert.deepEqual(await page.evaluate(() => fixture.actions), [{action:'edit', id:'shared', name:'共享应用'}]);
        await row(page, 'beta').click({button:'right'});
        await menu.locator('[data-action="stop"]').click();
        await page.waitForFunction(() => document.querySelector('.toolbar-app-menu').hidden);
        await page.waitForFunction(() => document.querySelector('.toolbar-notice').textContent.includes('已停止'));
        assert.deepEqual(api.actions, [{action:'stop', id:'beta'}]);
        assert.deepEqual(await calls(page), []);
    }],
    ['outside clicks over an application iframe dismiss once without forwarding input', async page => {
        await click(page, 'shared');
        const frame = page.frameLocator('.app-stream.active iframe');
        const surface = frame.locator('#app');
        await surface.evaluate(el => {
            el.dataset.events = '';
            for (const type of ['pointerdown','pointerup','click']) el.addEventListener(type, () => { el.dataset.events += type + ' '; });
        });
        const p = await point(surface);
        await row(page).click({button:'right'});
        await page.mouse.click(p.x,p.y);
        assert(await page.locator('.toolbar-app-menu').isHidden());
        assert.equal(await surface.getAttribute('data-events'), '');
        await page.mouse.click(p.x,p.y);
        assert.equal(await surface.getAttribute('data-events'), 'pointerdown pointerup click ');
        await row(page).click({button:'right'});
        await click(page,'alpha');
        assert(await page.locator('.toolbar-app-menu').isHidden());
        assert.deepEqual(await calls(page), [1]);
    }],
    ['a pending app restart stays bound to its target across menu changes', async page => {
        let complete, posts = 0;
        await page.clock.install();
        await page.route('**/api/apps/beta/restart', route => {
            posts++;
            return new Promise(resolve => { complete = async () => { await route.fulfill({json:{ok:true}}); resolve(); }; });
        });
        const menu = page.locator('.toolbar-app-menu');
        await row(page).click({button:'right'});
        await menu.locator('[data-action="restart"]').click();
        await page.clock.fastForward(11000);
        await row(page).click({button:'right'});
        assert(await menu.locator('[data-action="restart"]').isDisabled());
        await row(page,'alpha').click({button:'right'});
        assert(await menu.locator('[data-action="restart"]').isEnabled());
        await complete();
        await page.locator('.toolbar-notice').filter({hasText:'已重启'}).waitFor();
        assert.match(await page.locator('.toolbar-notice').textContent(), /Beta/);
        assert.equal(posts,1);
        assert.deepEqual(await calls(page),[]);
        assert(await menu.isVisible());
    }],
    ['a lost restart response reads the target status without retrying the operation', async page => {
        const requested = [];
        await page.route('**/api/apps/beta/restart', route => {
            requested.push(route.request().method());
            return route.abort('failed');
        });
        await page.route('**/api/apps/beta', route => {
            requested.push(route.request().method());
            return route.fulfill({json:{status:'running'}});
        });
        await row(page).click({button:'right'});
        await page.locator('.toolbar-app-menu [data-action="restart"]').click();
        await page.locator('.toolbar-notice').filter({hasText:/Beta.*未收到操作结果.*运行中/}).waitFor();
        assert.deepEqual(requested, ['POST', 'GET']);
        assert.deepEqual(await calls(page), []);
    }],
    ['restart restores a selected stream across missing snapshots and respects a newer tab choice', async page => {
        const snapshot = present => page.evaluate(includeShared => {
            const remote = {id:'remote', name:'Remote', can_rename:true, kind:'remote', status:'connected'};
            const shared = {id:'shared', name:'Shared', can_rename:true, kind:'shared', status:'running'};
            fixture.streams.update(includeShared ? [shared, remote] : [remote]);
            fixture.render();
        }, present);
        const restart = async () => {
            await row(page, 'shared').click({button:'right'});
            await page.locator('.toolbar-app-menu [data-action="restart"]').click();
        };
        for (const switchAway of [false, true]) {
            await click(page, 'shared');
            await page.locator('.app-stream.active iframe').waitFor();
            let hold;
            const pending = new Promise(resolve => { hold = resolve; });
            await page.route('**/api/apps/shared/restart', hold, {times:1});
            await restart();
            const route = await pending;
            await snapshot(false);
            await route.fulfill({json:{ok:true}});
            await page.locator('.toolbar-notice').filter({hasText:'已重启'}).waitFor();
            if (switchAway) await click(page, 'alpha');
            await snapshot(true);
            assert.equal(await page.evaluate(() => fixture.streams.activeId()), switchAway ? null : 'shared');
        }
        // The server can also coalesce the snapshots so the tab never disappears.
        await click(page, 'shared');
        await page.locator('.app-stream.active iframe').waitFor();
        await page.evaluate(() => { window.oldView = document.querySelector('.app-stream.active iframe'); });
        await restart();
        await page.waitForFunction(() => !oldView.isConnected && !!document.querySelector('.app-stream.active iframe'));
        assert.equal(await page.evaluate(() => fixture.streams.activeId()), 'shared');
    }],
    ['touch tap activates once without initiating sorting', async (page, api) => {
        const p = await point(row(page).locator('.toolbar-label')); await page.touchscreen.tap(p.x,p.y);
        assert.deepEqual(await calls(page), [2]); assert.equal(api.orders.length, 0);
    }, '', true],
    ['shared, remote and local tabs switch focus while retaining their iframes', async page => {
        await click(page, 'shared');
        // Navigation can expose a Document before its root element is parsed.
        await page.waitForFunction(() => document.querySelector('.app-stream.active iframe')?.contentDocument?.documentElement?.dataset.active === 'true');
        await page.evaluate(() => window.sharedFrame = document.querySelector('.app-stream.active iframe'));
        await click(page, 'remote');
        await page.waitForFunction(() => fixture.streams.activeId() === 'remote' && document.querySelector('.app-stream.active iframe')?.contentDocument?.documentElement?.dataset.active === 'true');
        await page.evaluate(() => window.remoteFrame = document.querySelector('.app-stream.active iframe'));
        await press(page, 'shared');
        await page.evaluate(() => { fixture.data.ordered_ids.reverse(); fixture.data.order_revision++; fixture.render(); });
        await page.mouse.up();
        await page.waitForFunction(() => fixture.streams.activeId() === 'shared' && document.activeElement === sharedFrame);
        assert(await page.evaluate(() => document.querySelector('.app-stream.active iframe') === sharedFrame && remoteFrame.isConnected));
        await click(page);
        await page.waitForFunction(() => fixture.streams.activeId() === null && !document.querySelector('.app-stream.active'));
        assert.deepEqual(await calls(page), [2]);
        assert(await row(page).evaluate(n => n.classList.contains('focused')));
        assert(await page.evaluate(() => sharedFrame.isConnected && remoteFrame.isConnected));
    }],
    ['a selected stream is restored after refresh until the user chooses the desktop', async page => {
        const key = 'ivnc.app-stream.active.v1:/__toolbar-test';
        await click(page, 'shared');
        await page.waitForFunction(() => fixture.streams.activeId() === 'shared'
            && document.querySelector('.app-stream.active iframe')?.contentDocument?.documentElement?.dataset.active === 'true');
        assert.equal(await page.evaluate(key => sessionStorage.getItem(key), key), '{"id":"shared"}');
        await page.reload();
        await page.waitForFunction(() => !!window.fixture);
        await page.waitForFunction(() => fixture.streams.activeId() === 'shared'
            && document.querySelector('.app-stream.active iframe')?.contentDocument?.documentElement?.dataset.active === 'true');
        assert.equal(await page.evaluate(() => document.querySelector('.app-stream.active iframe')?.title), '共享应用');
        await click(page);
        await page.waitForFunction(() => fixture.streams.activeId() === null);
        assert.equal(await page.evaluate(key => sessionStorage.getItem(key), key), null);
        await page.reload();
        await page.waitForFunction(() => !!window.fixture);
        await page.waitForTimeout(150);
        assert.equal(await page.evaluate(() => fixture.streams.activeId()), null);
        assert.equal(await page.locator('.app-stream.active').count(), 0);
        await page.evaluate(key => sessionStorage.setItem(key, '{"id":"missing"}'), key);
        await page.reload();
        await page.waitForFunction(() => !!window.fixture);
        await page.waitForTimeout(150);
        assert.equal(await page.evaluate(() => fixture.streams.activeId()), null);
    }],
    ['a non-sortable press released inside an iframe cannot hold the toolbar', async page => {
        await click(page,'shared');
        await page.waitForFunction(() => document.querySelector('.app-stream.active iframe')?.contentDocument?.documentElement?.dataset.active === 'true');
        await press(page);
        await page.mouse.move(200,200); await page.mouse.up();
        assert.equal(await page.evaluate(() => fixture.toolbar.interacting()), false);
        assert.deepEqual(await calls(page), []);
        await click(page); assert.deepEqual(await calls(page), [2]);
    }, '?reorder=0'],
    ['blur and destruction release pending input and deferred rendering', async page => {
        await press(page);
        await page.evaluate(() => { fixture.data.ordered_ids.reverse(); fixture.data.order_revision++; fixture.render(); window.dispatchEvent(new Event('blur')); });
        assert.equal(await page.evaluate(() => fixture.toolbar.interacting()), false);
        await page.mouse.up(); assert.deepEqual(await calls(page), []);
        await press(page);
        await page.evaluate(() => { fixture.render(); fixture.toolbar.destroy(); });
        await page.mouse.up();
        assert.equal(await page.locator('#taskbar').count(), 0);
        assert.deepEqual(await calls(page), []);
    }],
    ['a missing native click cannot leave deferred rendering stuck', async page => {
        await page.evaluate(() => document.addEventListener('click', e => e.stopImmediatePropagation(), {capture:true,once:true}));
        await press(page);
        await page.evaluate(() => { fixture.data.ordered_ids.reverse(); fixture.data.order_revision++; fixture.render(); });
        await page.mouse.up();
        await page.waitForFunction(() => !fixture.toolbar.interacting());
        assert.deepEqual((await ids(page)).slice(0,4), ['remote','shared','beta','alpha']);
        assert.deepEqual(await calls(page), []);
        await click(page); assert.deepEqual(await calls(page), [2]);
    }],
    ['multi-app editor, inactive previews and responsive geometry', async page => {
        await page.evaluate(() => {
            window.gridApps = ['first', 'second', 'third', 'fourth', 'replacement'].map(id => ({
                id, name: id, kind: 'shared', status: 'running',
            }));
            gridApps.push({ id: 'legacy', name: 'legacy', kind: 'remote', status: 'connected' });
            fixture.streams.update(gridApps); fixture.render();
        });
        await page.getByRole('button', { name: '多应用视图', exact: true }).click();
        const editor = page.locator('.multi-app-dialog');
        const choice = editor.locator('select');
        assert.equal(await editor.locator('option[value=legacy]').count(), 0);
        await choice.nth(0).selectOption('first');
        await choice.nth(1).selectOption('second');
        await editor.getByRole('button', { name: '添加位置' }).click();
        await choice.nth(2).selectOption('third');
        await editor.getByRole('button', { name: '打开合看' }).click();
        const tile = index => page.locator(`.app-stream.preview[data-slot="${index}"]`);
        await page.waitForFunction(() => document.querySelectorAll('.app-stream.preview iframe').length === 3
            && [...document.querySelectorAll('.app-stream.preview iframe')].every(frame =>
                frame.inert && frame.contentDocument?.documentElement?.dataset.visible === 'true'
                && frame.contentDocument.documentElement.dataset.active === 'false'));
        const box = await Promise.all([0, 1, 2].map(i => tile(i).boundingBox()));
        assert.equal(box[0].y, box[1].y);
        assert(Math.abs(box[2].x - (box[0].x + box[1].x) / 2) < 1);
        await page.getByRole('button', { name: '编辑组合' }).click();
        await editor.getByRole('button', { name: '添加位置' }).click();
        await choice.nth(3).selectOption('fourth');
        assert(await editor.getByRole('button', { name: '添加位置' }).isDisabled());
        await choice.nth(0).selectOption('replacement');
        await editor.getByRole('button', { name: '上移' }).nth(3).click();
        await editor.getByRole('button', { name: '打开合看' }).click();
        assert.deepEqual(await Promise.all([0, 1, 2, 3].map(i => tile(i).locator('button').textContent())),
            ['replacement', 'second', 'fourth', 'third']);
        await page.setViewportSize({ width: 390, height: 700 });
        await page.waitForFunction(() => document.querySelector('.app-streams').classList.contains('preview-narrow'));
        const narrow = await Promise.all([0, 1, 2, 3].map(i => tile(i).boundingBox()));
        assert(narrow[0].width > narrow[1].width && narrow[0].y < narrow[3].y);
        const toolbar = await page.locator('#taskbar').boundingBox();
        assert(narrow.every(rect => rect.y + rect.height <= toolbar.y + 1));
        await page.evaluate(() => {
            const strip = document.querySelector('.toolbar-app-strip');
            const list = strip.querySelector('.toolbar-list');
            strip.style.width = `${list.scrollWidth + 42}px`;
        });
        await page.waitForFunction(() => document.querySelector('.toolbar-scroll:last-child').hidden);
        await page.evaluate(() => {
            const strip = document.querySelector('.toolbar-app-strip');
            strip.style.width = `${strip.offsetWidth - 32}px`;
        });
        // The control consumes space even when the tabs almost fit without it.
        await page.waitForFunction(() => !document.querySelector('.toolbar-scroll:last-child').hidden);
        await page.evaluate(() => document.querySelector('.toolbar-app-strip').style.removeProperty('width'));
        await tile(1).locator('iframe').evaluate(frame => { window.liveFrame = frame; });
        await tile(1).getByRole('button').click();
        await page.waitForFunction(() => liveFrame === document.querySelector('.app-stream.active iframe')
            && liveFrame.contentDocument?.documentElement?.dataset.active === 'true');
        await page.getByRole('button', { name: '多应用视图', exact: true }).click();
        await page.evaluate(() => { fixture.streams.update(gridApps.filter(app => app.id !== 'first' && app.id !== 'third')); fixture.render(); });
        assert.equal(await tile(3).locator('iframe').count(), 0);
        assert.equal(await tile(3).locator('.app-stream-status').textContent(), '应用未运行或不可用');
    }, '?multi=1'],
];

await test('toolbar native browser input', async t => {
    const work = mkdtempSync(path.join(tmpdir(), 'ivnc-toolbar-input-'));
    const server = await createServer({configFile:false,root,cacheDir:path.join(work,'vite'),logLevel:'error',
        optimizeDeps:{noDiscovery:true,include:[]},server:{host:'127.0.0.1',port:0,hmr:false},
        plugins:[{name:'toolbar-fixture',configureServer(s) {
            s.middlewares.use((req,res,next) => {
                const url = new URL(req.url,'http://localhost');
                const body = url.pathname === '/__toolbar-test' ? fixture : url.pathname.startsWith('/app-view/') ? embedded : null;
                if (body === null) return next();
                res.setHeader('Content-Type','text/html; charset=utf-8'); res.end(body);
            });
        }}]});
    try {
        await server.listen(); const base = `http://127.0.0.1:${server.httpServer.address().port}`;
        for (const name of (process.env.BROWSERS || 'chromium,webkit').split(',')) await t.test(name, async t => {
            assert(['chromium','webkit'].includes(name), `unknown browser: ${name}`);
            const browser = await engines[name].launch({headless:true,
                ...(name === 'chromium' && process.env.CHROME_BIN ? {executablePath:process.env.CHROME_BIN} : {})});
            try {
                for (const [title,run,query='', touch=false] of cases) await t.test(title, async () => {
                    const context = await browser.newContext({viewport:{width:1280,height:800},deviceScaleFactor:2,hasTouch:touch});
                    const page = await context.newPage(), errors = [], api = {orders:[], actions:[]};
                    page.on('pageerror', error => errors.push(error.message));
                    await page.route('**/api/**', async route => {
                        const request = route.request(), pathname = new URL(request.url()).pathname;
                        let body = {};
                        if (pathname === '/api/apps/order' && request.method() === 'PUT') {
                            const input = request.postDataJSON(); api.orders.push(input);
                            body = {ordered_ids:input.ordered_ids,order_revision:input.base_revision+1};
                        } else if (pathname.endsWith('/stop') || pathname.endsWith('/restart')) {
                            api.actions.push({action:pathname.split('/').at(-1), id:pathname.split('/')[3]});
                            body = {ok:true};
                        } else if (pathname.endsWith('/view')) body = {url:`/app-view/${pathname.split('/')[3]}/`};
                        await route.fulfill({json:body});
                    });
                    try {
                        await page.goto(`${base}/__toolbar-test${query}`);
                        await page.waitForFunction(() => !!window.fixture);
                        await run(page,api);
                        assert.deepEqual(errors, []);
                    } finally { await context.close(); }
                });
            } finally { await browser.close(); }
        });
    } finally { await server.close(); rmSync(work,{recursive:true,force:true}); }
});
