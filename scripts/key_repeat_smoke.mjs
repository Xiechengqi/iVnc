// Test host only. Requires Chrome with wl_keyboard v10, WebKitGTK and GTK 3 headers.
// Set LEGACY_IVNC_BIN for both directions of a real cross-version remote connection.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { api, chrome, chromium, cleanupFixture, manager, password, remote, startFixture, wait, work } from './app_view_fixture.mjs';

const snapshots = new Map();
const site = createServer(async (req, res) => {
    if (req.method === 'POST') {
        let body = '';
        for await (const chunk of req) body += chunk;
        const state = JSON.parse(body);
        if (state.events.length >= (snapshots.get(req.url)?.events.length || 0)) snapshots.set(req.url, state);
        return res.writeHead(204).end();
    }
    res.writeHead(200, { 'Content-Type':'text/html', 'Cache-Control':'no-store' });
    res.end(`<!doctype html><style>textarea{position:fixed;inset:0;width:100%;height:100%}</style>
        <textarea autofocus></textarea><script>
        const editor = document.querySelector('textarea'), events = [];
        editor.value = 'The quick brown fox jumps over the lazy dog.\\n'.repeat(500);
        function report() {
            fetch(location.pathname, { method:'POST', body:JSON.stringify({events,length:editor.value.length}) });
        }
        let timer;
        for (const type of ['keydown','keyup']) addEventListener(type, e => {
            events.push([type,e.code,e.shiftKey,e.repeat,Date.now()]);
            clearTimeout(timer); timer = setTimeout(report, type === 'keyup' ? 0 : 80);
        });
        report();
        </script>`);
});

let viewer;
const apps = [];
async function editor(base, name, engine, share = false) {
    const path = '/' + name, state = work + '/gtk.json';
    const options = engine === 'gtk'
        ? { exec_command: "'" + work + "/gtk-editor'", env_vars: { KEY_REPEAT_STATE:state } }
        : { desktop_preset:'web', web_engine:engine, url:'http://127.0.0.1:' + site.address().port + path };
    const { app } = await api(base, '/api/apps', 'POST', { app_type:'desktop', name, autostart:false, ...options });
    const route = '/api/apps/' + app.id;
    apps.push({ base, route });
    if (share) await api(base, route + '/sharing', 'PUT', { enabled:true, password });
    await api(base, route + '/start', 'POST');
    const read = engine === 'gtk' ? () => JSON.parse(readFileSync(state, 'utf8')) : () => snapshots.get(path);
    await wait(name + ' editor', read);
    return { base, id:app.id, name, engine, read };
}

async function open(app, { legacyPage = false, negotiated = true } = {}) {
    const page = await viewer.newPage({ viewport:{ width:1280, height:840 } });
    await page.addInitScript(legacyPage => {
        window.localDown = [];
        window.keyMessages = [];
        addEventListener('keydown', e => localDown.push([e.code, e.repeat]), true);
        const send = RTCDataChannel.prototype.send;
        RTCDataChannel.prototype.send = function(data) {
            if (typeof data === 'string') {
                if (legacyPage && data.startsWith('_key_repeat,')) return;
                const plain = data.replace(/^live,\d+,/, '');
                if (/^(kd|ku|krep),/.test(plain)) keyMessages.push(plain);
                if (legacyPage) data = plain;
            }
            return send.call(this, data);
        };
    }, legacyPage);
    await page.goto(app.base);
    await page.locator('#taskbar [data-app-id="' + app.id + '"]').click();
    const view = page.frameLocator('.app-stream.active iframe');
    const overlay = view.locator('#overlayInput');
    await wait(app.name + ' active video', () => overlay.evaluate((_, negotiated) =>
        window.__ivncViewActive && window.__ivncInput?.inputAttached &&
        !!window.__ivncInput.keyRepeat === negotiated && document.querySelector('video').videoWidth > 0, negotiated));
    await overlay.click();
    await delay(250);
    return { page, overlay, ...app };
}

async function received(target, before, code) {
    await wait(target.name + ' ' + code + ' release', () => target.read().events.slice(before.events.length)
        .some(([type, key]) => type === 'keyup' && key === code), 5000);
    await delay(180);
    const after = target.read();
    return { events:after.events.slice(before.events.length), edit:after.length - before.length };
}

async function hold(target, key, code, shift = false, duration = 650) {
    const { page, overlay, name, engine } = target;
    const before = target.read();
    await overlay.evaluate(() => { localDown.length = 0; });
    if (shift) await page.keyboard.down('Shift');
    // Playwright produces real browser autoRepeat on subsequent downs.
    const start = performance.now();
    await page.keyboard.down(key);
    await delay(350);
    while (performance.now() - start < duration) {
        await page.keyboard.down(key);
        await delay(40);
    }
    const release = Date.now();
    await page.keyboard.up(key);
    if (shift) await page.keyboard.up('Shift');
    const local = await overlay.evaluate((_, code) => localDown.filter(([key]) => key === code), code);
    assert(local.length > 2 && !local[0][1] && local.slice(1).every(e => e[1]), JSON.stringify(local));
    const { events, edit } = await received(target, before, shift ? 'ShiftLeft' : code);
    const presses = events.filter(e => e[0] === 'keydown' && e[1] === code);
    const diagnostic = JSON.stringify({ name, code, local, events, edit });
    assert(Math.abs(presses.length - local.length) <= 1, diagnostic);
    assert(presses.every(e => e[2] === shift), diagnostic);
    if (engine === 'chrome') assert(!presses[0][3] && presses.slice(1).every(e => e[3]), diagnostic);
    const expected = [...presses.map(() => ['keydown',code]), ['keyup',code]];
    if (shift) { expected.unshift(['keydown','ShiftLeft']); expected.push(['keyup','ShiftLeft']); }
    assert.deepEqual(events.map(e => e.slice(0,2)), expected, diagnostic);
    const latency = events.find(e => e[0] === 'keyup' && e[1] === code)[4] - release;
    assert(latency <= 100, diagnostic);
    if (code === 'KeyA' || code === 'Backspace') assert.equal(edit, presses.length * (code === 'KeyA' ? 1 : -1), diagnostic);
    console.log(`PASS ${name} ${shift ? 'Shift+' : ''}${key} sent ${local.length}, received ${presses.length}, release ${latency} ms`);
}

async function compatibility(app, legacyPage) {
    const target = await open(app, { legacyPage, negotiated:false });
    for (const held of [false, true]) {
        const before = app.read();
        await target.overlay.evaluate(() => { keyMessages.length = 0; });
        await target.page.keyboard.down('a');
        if (held) {
            await delay(350);
            for (let i = 0; i < 8; i++) { await target.page.keyboard.down('a'); await delay(40); }
        }
        await target.page.keyboard.up('a');
        const { events, edit } = await received(target, before, 'KeyA');
        assert.deepEqual(await target.overlay.evaluate(() => keyMessages), ['kd,97', 'ku,97']);
        assert(held ? edit > 2 : edit === 1, JSON.stringify(events));
        assert.equal(events.filter(e => e[0] === 'keyup').length, 1);
    }
    await target.page.close();
    console.log('PASS legacy tap and hold ' + app.name);
}

async function modifier(target) {
    const before = target.read();
    await target.page.keyboard.down('Shift');
    await delay(450);
    await target.page.keyboard.down('Shift');
    await target.page.keyboard.up('Shift');
    const { events, edit } = await received(target, before, 'ShiftLeft');
    assert.deepEqual(events.map(e => e.slice(0,2)), [['keydown','ShiftLeft'],['keyup','ShiftLeft']]);
    assert.equal(edit, 0);
    console.log('PASS ' + target.name + ' held Shift');
}

async function taps(target) {
    let before = target.read();
    // Withhold the real up without generating any browser repeats.
    await target.page.keyboard.down('a');
    await delay(5000);
    await target.page.keyboard.up('a');
    const delayed = await received(target, before, 'KeyA');
    assert.equal(delayed.edit, 1);
    assert.deepEqual(delayed.events.map(e => e[0]), ['keydown','keyup']);
    before = target.read();
    const letters = [...'abcdefghijklmnopqrstuvwx'];
    for (const key of letters) await target.page.keyboard.press(key);
    const batch = await received(target, before, 'KeyX');
    assert.deepEqual(batch.events.map(e => e.slice(0,2)), letters.flatMap(key =>
        ['keydown','keyup'].map(type => [type,'Key' + key.toUpperCase()])));
    assert.equal(batch.edit, 24);
    console.log('PASS one tap with the release delayed 5 s and 24 ordered taps');
}

async function stalledRepeats(target) {
    const { page, overlay } = target;
    const before = target.read();
    await overlay.evaluate(() => {
        const rtc = window.__ivncWebRTC, send = rtc.sendDataChannelMessage.bind(rtc), pending = [];
        rtc.sendDataChannelMessage = data => {
            if (typeof data !== 'string' || !data.startsWith('krep,')) return send(data);
            pending.push(data); return true;
        };
        window.resumeRepeats = () => {
            rtc.sendDataChannelMessage = send;
            for (const message of pending) send(message);
            return pending.length;
        };
    });
    await page.keyboard.down('a');
    for (let n = 0; n < 125; n++) { await delay(40); await page.keyboard.down('a'); }
    assert.equal(await overlay.evaluate(() => resumeRepeats()), 125);
    await delay(180);
    const live = Date.now();
    for (let n = 0; n < 12; n++) { await delay(40); await page.keyboard.down('a'); }
    await page.keyboard.up('a');
    const { events, edit } = await received(target, before, 'KeyA');
    const replay = events.filter(e => e[0] === 'keydown' && e[4] < live).length - 1;
    assert(replay >= 0 && replay <= 10, 'backlog ' + replay);
    assert.equal(events.filter(e => e[0] === 'keyup').length, 1);
    assert.equal(edit, 1 + replay + 12);
    console.log('PASS 125 queued repeats, ' + replay + ' delivered on recovery, then all 12 live repeats');
}

try {
    await startFixture();
    await new Promise(resolve => site.listen(0, '127.0.0.1', resolve));
    const flags = execFileSync('pkg-config', ['--cflags','--libs','gtk+-3.0'], { encoding:'utf8' }).trim().split(/\s+/);
    execFileSync('cc', [fileURLToPath(new URL('fixtures/key-repeat-gtk.c', import.meta.url)), ...flags, '-o', work + '/gtk-editor']);
    const { base } = await manager('repeat');
    viewer = await chromium.launch({ headless:true, executablePath:chrome });
    const current = await editor(base, 'KeysChrome', 'chrome', !!process.env.LEGACY_IVNC_BIN);
    for (const engine of ['chrome','webkitgtk','gtk']) {
        const target = await open(engine === 'chrome' ? current : await editor(base, engine, engine));
        if (engine === 'chrome') {
            await taps(target);
            await stalledRepeats(target);
        }
        await hold(target, 'a', 'KeyA', false, 3000);
        for (const key of ['Backspace','ArrowLeft','ArrowRight','ArrowUp','ArrowDown','PageDown']) {
            await hold(target, key, key);
        }
        await hold(target, 'ArrowLeft', 'ArrowLeft', true);
        await hold(target, 'w', 'KeyW', true);
        await modifier(target);
        await target.page.close();
    }
    if (process.env.LEGACY_IVNC_BIN) {
        const old = await manager('old', process.env.LEGACY_IVNC_BIN);
        const legacy = await editor(old.base, 'LegacyChrome', 'chrome', true);
        const oldToNew = await remote(old.base, base, current.id, 'OldToNew');
        const newToOld = await remote(base, old.base, legacy.id, 'NewToOld');
        await compatibility({ ...current, name:'old page to new server', base:old.base, id:oldToNew }, false);
        await compatibility({ ...legacy, name:'new page to old server', base, id:newToOld }, false);
    } else {
        await compatibility({ ...current, name:'old page protocol to new server' }, true);
        console.log('Set LEGACY_IVNC_BIN to check both old/new remote directions.');
    }
} finally {
    await viewer?.close();
    for (const { base, route } of apps.reverse()) await api(base, route + '/stop', 'POST').catch(() => {});
    site.close();
    await cleanupFixture();
    if (process.env.KEEP_TMP === '1') console.log('Logs: ' + work);
}
