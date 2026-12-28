// Production keyboard handlers in real engines, with a local control channel.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const engines = createRequire(new URL('../web/ivnc/package.json', import.meta.url))('playwright');
const root = new URL('../web/ivnc/', import.meta.url);
const core = readFileSync(new URL('ivnc-wr-core.js', root), 'utf8');
const start = core.indexOf('input.setInputCapabilities(null);');
const end = core.indexOf('loadLastSessionSettings();', start);
assert(start >= 0 && end > start);
const open = core.slice(start, end);
const fixture = `<!doctype html><video id="stream"></video><input id="overlayInput" readonly>
<div class="web-terminal-modal"><textarea id="terminal"></textarea></div>
<script type="module">
import { Input } from '/lib/input2.js';
import { WebRTCDemo } from '/lib/webrtc.js';
const sent = [], overlay = document.getElementById('overlayInput');
const webrtc = Object.create(WebRTCDemo.prototype);
const input = new Input(overlay, message => webrtc.sendDataChannelMessage(message));
const clipboardController = null;
webrtc.oninputcapabilities = data => input.setInputCapabilities(data);
function connect() {
    webrtc._send_channel = { readyState: 'open', send(message) { sent.push(message); } };
    ${open}
    overlay.focus();
}
function capabilities(key_repeat, target = webrtc._send_channel) {
    webrtc._onPeerDataChannelMessage({ target, data: JSON.stringify({
        type: 'input_capabilities', data: {scroll_pixels: 1, key_repeat}
    }) });
}
function key(code, key, repeat = false, options = {}, target = overlay) {
    return target.dispatchEvent(new KeyboardEvent('keydown', {
        bubbles: true, cancelable: true, code, key, repeat, ...options
    }));
}
function up(code, key) {
    overlay.dispatchEvent(new KeyboardEvent('keyup', {bubbles: true, cancelable: true, code, key}));
}
connect();
window.fixture = { sent, input, webrtc, connect, capabilities, key, up };
</script>`;

const messages = page => page.evaluate(() => fixture.sent.filter(m => /^(kd|ku|krep|t),/.test(m)));
const stripTimes = list => list.map(m => m.replace(/^(krep,\d+),\d+$/, '$1'));

for (const name of (process.env.BROWSERS || 'chromium,webkit').split(',')) {
    await test(name + ' keyboard repeat', async t => {
        const browser = await engines[name].launch({ headless: true,
            ...(name === 'chromium' ? { executablePath: process.env.CHROME_BIN } : {}) });
        t.after(() => browser.close());
        const page = await browser.newPage(), errors = [];
        page.on('pageerror', e => errors.push(e.message));
        await page.route('http://localhost/**', route => {
            const path = new URL(route.request().url()).pathname;
            if (path === '/') return route.fulfill({ contentType: 'text/html', body: fixture });
            if (!/\.m?js$/.test(path)) return route.fulfill({ status: 204 });
            return route.fulfill({ contentType: 'text/javascript', path: fileURLToPath(new URL(path.slice(1), root)) });
        });
        await page.goto('http://localhost/');
        assert.deepEqual(errors, []);
        assert(await page.evaluate(() => !!window.fixture));
        t.beforeEach(() => page.evaluate(() => { fixture.sent.length = 0; fixture.capabilities(1); }));
        await t.test('only the current peer can opt in, old servers get a single down/up', async () => {
            const hello = await page.evaluate(() => {
                const { input, webrtc, connect, capabilities, key, up, sent } = fixture;
                const previous = webrtc._send_channel;
                input.detach(); connect();
                capabilities(1, previous);
                for (const version of [undefined, 0, '1', 2, 1]) {
                    if (version !== undefined) capabilities(version);
                    key('KeyA', 'a'); key('KeyA', 'a', true); up('KeyA', 'a');
                }
                return sent.slice(sent.indexOf('_display,1') + 1, sent.indexOf('_input,1'));
            });
            assert.equal(hello.length, 1);
            assert.match(hello[0], /^_key_repeat,1,\d+$/);
            assert.deepEqual(stripTimes(await messages(page)), [
                ...Array(4).fill(['kd,97','ku,97']).flat(), 'kd,97','krep,97','ku,97'
            ]);
        });
        await t.test('repeats use the original symbol and preserve other held keys', async () => {
            await page.evaluate(() => {
                const { key, up } = fixture;
                key('KeyA','a'); key('KeyA','a');
                key('ShiftLeft','Shift',false,{shiftKey:true});
                key('ShiftLeft','Shift',true,{shiftKey:true});
                key('KeyA','A',true,{shiftKey:true});
                key('ArrowLeft','ArrowLeft',false,{shiftKey:true});
                key('ArrowLeft','ArrowLeft',true,{shiftKey:true});
                up('ArrowLeft','ArrowLeft'); up('ShiftLeft','Shift'); up('KeyA','a');
                key('KeyA','a',true);
            });
            const got = await messages(page);
            assert.deepEqual(stripTimes(got), ['kd,97','kd,65505','krep,97','kd,65361','krep,65361','ku,65361','ku,65505','ku,97']);
            assert(Number(got[4].split(',')[2]) >= Number(got[2].split(',')[2]));
        });
        await t.test('numpad repeats use translated keysyms and lock keys never repeat', async () => {
            await page.evaluate(() => {
                const { key, up } = fixture;
                key('NumpadEnter','Enter',false,{ location:3 });
                key('NumpadEnter','Enter',true,{ location:3 });
                up('NumpadEnter','Enter');
                key('ScrollLock','ScrollLock'); key('ScrollLock','ScrollLock',true); up('ScrollLock','ScrollLock');
            });
            assert.deepEqual(stripTimes(await messages(page)), ['kd,65293','krep,65293','ku,65293','kd,65300','ku,65300']);
        });
        await t.test('blur, hidden page and view changes release once and cannot resurrect a hold', async () => {
            await page.evaluate(() => {
                const { key, up, input } = fixture;
                const hidden = value => {
                    Object.defineProperty(document,'hidden',{ configurable:true, value });
                    document.dispatchEvent(new Event('visibilitychange'));
                };
                for (const reset of [() => window.dispatchEvent(new Event('blur')),
                    () => { hidden(true); hidden(false); },
                    () => { input.setViewActive(false); input.setViewActive(true); }]) {
                    key('Backspace','Backspace'); reset();
                    key('Backspace','Backspace',true); up('Backspace','Backspace');
                }
            });
            assert.deepEqual(await messages(page), Array(3).fill(['kd,65288','ku,65288']).flat());
        });
        await t.test('composition, clipboard, virtual keys and IME editing keep their existing paths', async () => {
            await page.evaluate(() => {
                const { key, up, input } = fixture;
                key('KeyA','a'); key('KeyA','a',true,{isComposing:true}); up('KeyA','a');
                for (const letter of ['c','x','v']) {
                    const code = 'Key' + letter.toUpperCase();
                    key(code,letter,false,{ctrlKey:true}); key(code,letter,true,{ctrlKey:true}); up(code,letter);
                }
                input.virtualKeyPress(65288,'Backspace');
                input.virtualKeyPress(65288,'Backspace');
                input.setImeMode(true);
                key('Backspace','Backspace',false,{},input._imeTextarea);
                key('Backspace','Backspace',true,{},input._imeTextarea);
                input.setImeMode(false);
            });
            assert.deepEqual(await messages(page), ['kd,97','ku,97','kd,99','ku,99','kd,120','ku,120','kd,118','ku,118',
                ...Array(4).fill(['kd,65288','ku,65288']).flat()]);
        });
        await t.test('terminal keydown and repeat stay local', async () => {
            await page.locator('#terminal').focus();
            await page.keyboard.down('a'); await page.keyboard.down('a'); await page.keyboard.up('a');
            assert.equal(await page.locator('#terminal').inputValue(), 'aa');
            assert.deepEqual(await messages(page), []);
        });
        if (name === 'chromium') await t.test('DevTools taps and autoRepeat use distinct wire messages', async () => {
            await page.locator('#overlayInput').focus();
            const session = await page.context().newCDPSession(page);
            const key = (type, autoRepeat = false) => session.send('Input.dispatchKeyEvent', {
                type, code:'KeyA', key:'a', windowsVirtualKeyCode:65, autoRepeat
            });
            await key('rawKeyDown'); await key('keyUp');
            await key('rawKeyDown'); await key('rawKeyDown',true); await key('keyUp');
            await session.detach();
            assert.deepEqual(stripTimes(await messages(page)), ['kd,97','ku,97','kd,97','krep,97','ku,97']);
        });
        assert.deepEqual(errors, []);
    });
}
