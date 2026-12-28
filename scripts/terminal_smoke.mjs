// Production bundle + real Chromium + isolated PTY. Build web/ivnc and ivnc first.
// IVNC_BIN=target/debug/ivnc node scripts/terminal_smoke.mjs
// KEEP_TMP=1 preserves logs on success; failures also retain a diagnostic screenshot.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtempSync, mkdirSync, openSync, closeSync, writeFileSync, rmSync } from 'node:fs';
import { networkInterfaces, tmpdir } from 'node:os';
import path from 'node:path';
import net from 'node:net';
import { createRequire } from 'node:module';
import { setTimeout as delay } from 'node:timers/promises';
const { WebSocket } = createRequire(new URL('../web/ivnc/package.json', import.meta.url))('ws');
const root = path.resolve(new URL('..', import.meta.url).pathname);
const work = mkdtempSync(path.join(tmpdir(), 'ivnc-terminal-'));
const binary = path.resolve(process.env.IVNC_BIN || path.join(root, 'target/debug/ivnc'));
async function freePort() {
    const server = net.createServer();
    await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
    const port = server.address().port;
    await new Promise(resolve => server.close(resolve)); return port;
}
const port = await freePort(), debugPort = await freePort(), miaoPort = await freePort(), base = `http://127.0.0.1:${port}`;
const env = { ...process.env, IVNC_HOME: path.join(work, 'ivnc'),
    XDG_CONFIG_HOME: path.join(work, 'config'), XDG_CACHE_HOME: path.join(work, 'cache'),
    XDG_DATA_HOME: path.join(work, 'data'), XDG_RUNTIME_DIR: path.join(work, 'run'), IVNC_MIAO_PORT: String(miaoPort) };
for (const key of ['IVNC_HOME', 'XDG_CONFIG_HOME', 'XDG_CACHE_HOME', 'XDG_DATA_HOME', 'XDG_RUNTIME_DIR']) mkdirSync(env[key], {mode:0o700});
// Early output catches the old 300ms automatic clear. Avoid user shell startup/history files.
const shell = path.join(work, 'test-shell');
writeFileSync(shell, '#!/bin/sh\nprintf "IVNC_START_A\\nIVNC_START_B\\n"\nexport HISTFILE=/dev/null INPUTRC=/dev/null LC_ALL=C.UTF-8\nPS1="ivnc-test# " exec /bin/bash --noprofile --norc -i\n', {mode:0o700});
const config = path.join(work, 'ivnc.toml');
writeFileSync(config, `[terminal]\nshell = ${JSON.stringify(shell)}\ncwd = ${JSON.stringify(work)}\n[audio]\nenabled = false\nsample_rate = 48000\nchannels = 2\nbitrate = 128000\n`);
const children = [];
let socket, call, evaluate, passed = 0;
function launch(command, args, name, extra = {}) {
    const fd = openSync(path.join(work, name + '.log'), 'a', 0o600);
    const child = spawn(command, args, {stdio:['ignore', fd, fd], ...extra});
    closeSync(fd); children.push(child); return child;
}
async function waitFor(name, fn, timeout = 30000) {
    const end = Date.now() + timeout; let error;
    while (Date.now() < end) {
        try { const value = await fn(); if (value) return value; } catch (e) { error = e; }
        await delay(50);
    }
    throw Error(`Timeout: ${name}${error ? ': ' + error.message : ''}`);
}
const pass = name => { ++passed; console.log(`PASS ${name}`); };
const backgroundStorageKey = 'ivnc.terminal.background';
const backgroundMode = () => evaluate(`document.querySelector('[data-terminal-background]')?.dataset.terminalBackground`);
async function assertBackgroundIcon(translucent) {
    const icon = await evaluate(`(() => {
        const button=document.getElementById('web-terminal-background'),svg=button.querySelector('svg');
        return {text:button.textContent.trim(),hidden:svg?.getAttribute('aria-hidden'),
            solid:getComputedStyle(button.querySelector('.web-terminal-background-solid')).display,
            width:button.offsetWidth,height:button.offsetHeight};
    })()`);
    assert.equal(icon.text, ''); assert.equal(icon.hidden, 'true');
    assert.equal(icon.solid === 'none', translucent);
    assert.equal(icon.width, 24); assert.equal(icon.height, 24);
}
const rowsExpression = `[...document.querySelectorAll('.xterm-rows > div')].map(n=>n.textContent.trimEnd())`;
const rows = () => evaluate(rowsExpression);
const expectLine = text => waitFor(`rendered line ${text}`, async () => (await rows()).includes(text));
const diagnostics = `(() => {
    const rect=n=>{const r=n.getBoundingClientRect();return {left:r.left,top:r.top,right:r.right,bottom:r.bottom,width:r.width,height:r.height}};
    const screen=document.querySelector('.xterm-screen'),body=document.getElementById('web-terminal-body');
    return {rows:${rowsExpression},styles:document.querySelectorAll('#ivnc-terminal-styles').length,
        screen:screen&&rect(screen),body:body&&rect(body),
        measures:[...document.querySelectorAll('.xterm-char-measure-element')].map(n=>{
            const s=getComputedStyle(n);return {text:n.textContent,visibility:s.visibility,position:s.position,display:s.display,width:n.offsetWidth};
        }),resizes:window.__terminalSent?.filter(m=>m.type==='resize'),remoteInput:window.__remoteInput,
        sockets:window.__terminalSockets?.map(s=>s.readyState),sameTerminal:window.__savedTerminal===document.querySelector('.xterm'),
        input:window.__terminalSent?.filter(m=>m.type==='input').slice(-12),active:document.activeElement?.outerHTML,
        output:window.__terminalOutput?.slice(-5),
        background:document.querySelector('[data-terminal-background]')?.dataset.terminalBackground,
        backgroundButton:document.getElementById('web-terminal-background')?.outerHTML,
        composition:document.querySelector('.composition-view')?.outerHTML,
        status:document.querySelector('.web-terminal-status')?.textContent};
})()`;
async function assertLayout() {
    return waitFor('terminal fits with hidden but measurable helpers', async () => {
        const d = await evaluate(diagnostics), last = d.resizes?.at(-1);
        assert.equal(d.styles, 1);
        assert(d.measures.length >= 4);
        for (const m of d.measures) {
            assert.equal(m.visibility, 'hidden'); assert.equal(m.position, 'absolute');
            assert.notEqual(m.display, 'none'); if (m.text) assert(m.width > 0);
        }
        assert(last?.cols >= 20 && last?.rows >= 5);
        assert.equal(d.rows.length, last.rows);
        assert(d.screen.width > 0 && d.screen.height > 0);
        assert(d.screen.left >= d.body.left - 1 && d.screen.right <= d.body.right + 1, JSON.stringify(d));
        assert(d.screen.top >= d.body.top - 1 && d.screen.bottom <= d.body.bottom + 1, JSON.stringify(d));
        assert(await evaluate(`(() => {
            const title=document.querySelector('[data-terminal-background] .web-terminal-title').getBoundingClientRect();
            const actions=document.querySelector('[data-terminal-background] .web-terminal-actions').getBoundingClientRect();
            const header=document.querySelector('[data-terminal-background] .web-terminal-header').getBoundingClientRect();
            return title.right<=actions.left+1 && actions.right<=header.right && actions.left>=header.left;
        })()`));
        return d;
    });
}
async function key(key, code, keyCode, modifiers = 0, text) {
    await call('Input.dispatchKeyEvent', {type:'keyDown', key, code, windowsVirtualKeyCode:keyCode, modifiers, ...(text ? {text} : {})});
    await call('Input.dispatchKeyEvent', {type:'keyUp', key, code, windowsVirtualKeyCode:keyCode, modifiers});
}
const enter = () => key('Enter', 'Enter', 13, 0, '\r');
const focus = () => evaluate(`document.querySelector('.xterm-helper-textarea').focus()`);
async function clickBackground() {
    const point=await evaluate(`(() => {const r=document.getElementById('web-terminal-background').getBoundingClientRect();
        return {x:r.left+r.width/2,y:r.top+r.height/2};})()`);
    for (const type of ['mousePressed','mouseReleased']) await call('Input.dispatchMouseEvent', {
        type,...point,button:'left',buttons:type==='mousePressed'?1:0,clickCount:1
    });
}
async function backgroundPixels(color, filename) {
    // Put a known backdrop below the modal, above the live video. Sampling the
    // padding and an empty terminal cell detects opaque or stacked inner layers.
    const points=await evaluate(`(() => {
        let backdrop=document.getElementById('test-terminal-backdrop');
        if (!backdrop) {backdrop=document.createElement('div');backdrop.id='test-terminal-backdrop';
            backdrop.style.cssText='position:fixed;inset:0;z-index:1799;pointer-events:none';document.body.appendChild(backdrop);}
        backdrop.style.background=${JSON.stringify(color)};
        const body=document.getElementById('web-terminal-body').getBoundingClientRect();
        const screen=document.querySelector('.xterm-screen').getBoundingClientRect();
        return [[body.left+3,body.top+3],[screen.right-40,screen.bottom-8]];
    })()`);
    const screenshot=await call('Page.captureScreenshot',{format:'png'});
    if (filename) writeFileSync(path.join(work,filename),Buffer.from(screenshot.data,'base64'));
    return evaluate(`(async () => {
        const img=new Image();img.src='data:image/png;base64,'+${JSON.stringify(screenshot.data)};await img.decode();
        const canvas=document.createElement('canvas');canvas.width=img.naturalWidth;canvas.height=img.naturalHeight;
        const ctx=canvas.getContext('2d');ctx.drawImage(img,0,0);const scale=img.naturalWidth/innerWidth;
        return ${JSON.stringify(points)}.map(([x,y])=>[...ctx.getImageData(Math.floor(x*scale),Math.floor(y*scale),1,1).data]);
    })()`);
}
function assertPixels(pixels, expected) {
    for (const pixel of pixels) for (let i=0;i<4;i++) assert(Math.abs(pixel[i]-expected[i])<=2, `${pixel} != ${expected}`);
}
async function reloadTerminal() {
    await evaluate('window.__terminalReloading=true'); await call('Page.reload');
    await waitFor('new page',()=>evaluate(`!window.__terminalReloading && !!document.getElementById('terminal-btn')`));
    await evaluate(`document.getElementById('terminal-btn').click()`);
    await waitFor('replayed through last offset',()=>evaluate(`__terminalSockets[0]?.ack >= __terminalSockets[0]?.replay`));
    await expectLine('ivnc-test#'); await assertLayout();
}
async function command(text) {
    await focus(); await call('Input.insertText', {text}); await enter();
}
async function shortcut(letter, shift = false) {
    const modifiers = 2 | (shift ? 8 : 0);
    await key(shift ? letter.toUpperCase() : letter, 'Key' + letter.toUpperCase(), letter.toUpperCase().charCodeAt(0), modifiers);
}
async function selectTerminalRows(first, last = first, clickCount = 1) {
    const [start, end] = await evaluate(`[${JSON.stringify(first)},${JSON.stringify(last)}].map(text => {
        const row = [...document.querySelectorAll('.xterm-rows > div')].find(n => n.textContent.trimEnd() === text);
        const r = row.getBoundingClientRect();
        return {left:r.left+1, right:r.right-2, y:r.top+r.height/2};
    })`);
    const mouse = (type, x, y, buttons) => call('Input.dispatchMouseEvent', {type, x, y, button:'left', buttons, clickCount});
    await mouse('mousePressed', start.left, start.y, 1);
    if (clickCount === 1) await mouse('mouseMoved', end.right, end.y, 1);
    await mouse('mouseReleased', clickCount === 1 ? end.right : start.left, end.y, 0);
}
async function pasteIntoLocalField() {
    await evaluate(`(() => {
        const field = document.createElement('textarea');
        field.id = 'local-paste-check'; field.className = 'allow-native-input';
        document.body.appendChild(field); field.focus();
    })()`);
    try {
        await shortcut('v');
        return await evaluate("document.getElementById('local-paste-check').value");
    } finally {
        await evaluate("document.getElementById('local-paste-check').remove()");
        await focus();
    }
}
async function wheel(deltaY) {
    const p = await evaluate(`(() => {const r=document.querySelector('.xterm-screen').getBoundingClientRect();return {x:r.left+r.width/2,y:r.top+r.height/2}})()`);
    await call('Input.dispatchMouseEvent', {type:'mouseWheel', ...p, deltaX:0, deltaY});
}
async function scrollTo(text, deltaY) {
    // xterm normalizes a wheel event to a few lines, even for a large delta.
    for (let i=0;i<80;i++) {
        if ((await rows()).includes(text)) return;
        await wheel(deltaY); await delay(30);
    }
    await expectLine(text);
}
try {
    launch(binary, ['--config',config,'--http-port',String(port),'--basic-auth-enabled','false','--proxy-enabled','true',
        '--proxy-autostart','false','--width','800','--height','600'], 'server', {env,cwd:root});
    await waitFor('server', async () => (await fetch(base + '/ui-config')).ok);
    launch(process.env.CHROME_BIN || 'google-chrome', ['--headless=new','--no-sandbox','--disable-gpu','--disable-dev-shm-usage',
        '--no-first-run','--no-default-browser-check','--disable-background-networking','--autoplay-policy=no-user-gesture-required',
        '--no-proxy-server','--host-resolver-rules=MAP ivnc-terminal.test 127.0.0.1',
        `--user-data-dir=${path.join(work,'browser')}`,`--remote-debugging-port=${debugPort}`,'--window-size=1280,800','about:blank'], 'browser');
    const page = await waitFor('CDP target', async () => (await (await fetch(`http://127.0.0.1:${debugPort}/json/list`)).json()).find(t => t.type === 'page'));
    socket = new WebSocket(page.webSocketDebuggerUrl);
    await new Promise((resolve,reject) => {socket.once('open',resolve);socket.once('error',reject);});
    const pending = new Map(); let sequence = 0;
    socket.on('message', raw => {
        const msg=JSON.parse(raw), p=pending.get(msg.id); if (!p) return;
        pending.delete(msg.id); clearTimeout(p.timer);
        if (msg.error) p.reject(Error(msg.error.message)); else p.resolve(msg.result);
    });
    socket.on('close', () => {for (const p of pending.values()) {clearTimeout(p.timer);p.reject(Error('CDP closed'));} pending.clear();});
    call = (method,params={}) => new Promise((resolve,reject) => {
        const timeout = method === 'Page.navigate' ? 60000 : 20000;
        const id=++sequence, timer=setTimeout(()=>{pending.delete(id);reject(Error(`CDP timeout: ${method}`));},timeout);
        pending.set(id,{resolve,reject,timer}); socket.send(JSON.stringify({id,method,params}));
    });
    evaluate = async expression => {
        const r=await call('Runtime.evaluate',{expression,returnByValue:true,awaitPromise:true,userGesture:false});
        if (r.exceptionDetails) throw Error(JSON.stringify(r.exceptionDetails)); return r.result.value;
    };
    await call('Page.enable');
    const captureTerminal = `(() => {
        if (window.__terminalSockets) return;
        window.__terminalSockets=[];window.__terminalSent=[];window.__terminalOutput=[];
        const OriginalWebSocket=window.WebSocket;
        window.__duplicateTerminal=()=>{
            const peer=window.__peer=new OriginalWebSocket(__terminalSockets.at(-1).url);
            peer.binaryType='arraybuffer';
            peer.onopen=()=>peer.send(JSON.stringify({type:'attach',id:__terminalSockets.at(-1).session,offset:0,owner:'terminal-smoke-peer'}));
            peer.onmessage=({data})=>{
                if(typeof data!=='string') return;
                const m=JSON.parse(data);
                if(m.type==='ready')peer.attached=m.id===__terminalSockets.at(-1).session;
                if(m.type==='displaced')peer.displaced=true;
            };
        };
        window.WebSocket=class extends OriginalWebSocket {
            constructor(...args) {
                super(...args);
                if (String(args[0]).endsWith('/terminal/ws')) {
                    window.__terminalSockets.push(this);
                    const send=this.send.bind(this), decoder=new TextDecoder();
                    this.send=data=>{
                        if(typeof data==='string'){
                            const msg=JSON.parse(data);
                            if(msg.type==='ack'){
                                if(this.hold){this.held=msg.offset;return;}
                                this.ack=msg.offset;
                            }
                            if(msg.type!=='attach')window.__terminalSent.push(msg);
                        }
                        return send(data);
                    };
                    this.addEventListener('message',({data})=>{
                        if(typeof data==='string'){
                            const m=JSON.parse(data);
                            if(m.type==='ready'){
                                this.session=m.id;this.replay=m.replay;this.start=this.end=this.ack=m.start;
                            }
                            return;
                        }
                        const end=Number(new DataView(data).getBigUint64(0));
                        if(this.end+data.byteLength-8!==end)this.badOffset=true;
                        this.end=end;
                        window.__terminalOutput.push(decoder.decode(new Uint8Array(data,8),{stream:true}));
                    });
                }
            }
        };
    })()`;
    await call('Page.addScriptToEvaluateOnNewDocument',{source:captureTerminal});
    const lanAddress = Object.values(networkInterfaces()).flat().find(address => address.family === 'IPv4' && !address.internal);
    // A loopback-only machine still gets an insecure origin through the test hostname.
    const httpOrigin = `http://${lanAddress?.address || 'ivnc-terminal.test'}:${port}`;
    await call('Page.navigate', {url:httpOrigin});
    await waitFor('ordinary HTTP desktop', () => evaluate(`location.origin === ${JSON.stringify(httpOrigin)} && !!document.getElementById('terminal-btn')`));
    assert.deepEqual(await evaluate('[isSecureContext, typeof navigator.clipboard]'), [false, 'undefined']);
    await evaluate("document.getElementById('terminal-btn').click()");
    await expectLine('IVNC_START_B');
    await evaluate("window.__copies = 0; window.addEventListener('copy', () => ++window.__copies, true)");
    await selectTerminalRows('IVNC_START_A', 'IVNC_START_B');
    assert.equal(await evaluate("document.activeElement.classList.contains('xterm-helper-textarea')"), true);
    assert.equal(await pasteIntoLocalField(), 'IVNC_START_A\nIVNC_START_B');
    const highlight = "document.querySelector('.xterm-selection').childElementCount";
    await waitFor('HTTP copy clears the highlight', () => evaluate(highlight + ' === 0'));
    pass('ordinary HTTP copies a multiline selection into a local field without clipboard permissions');

    await selectTerminalRows('IVNC_START_B', 'IVNC_START_B', 2);
    assert.equal(await pasteIntoLocalField(), 'IVNC_START_B');
    await waitFor('double-click clears the highlight', () => evaluate(highlight + ' === 0'));
    await selectTerminalRows('IVNC_START_B', 'IVNC_START_B', 2);
    await waitFor('selecting the same word twice clears the highlight again', () => evaluate(highlight + ' === 0'));
    assert.equal(await evaluate('window.__copies'), 3, 'each released selection must copy exactly once');
    assert.deepEqual(await evaluate("window.__terminalSent.filter(m => m.type === 'input')"), []);
    pass('reselecting the same terminal word copies again without sending PTY input');

    await evaluate("window.__originalExec = document.execCommand; document.execCommand = () => false");
    await selectTerminalRows('IVNC_START_A', 'IVNC_START_A', 3);
    await waitFor('blocked HTTP copy keeps the selection', () => evaluate(`document.querySelector('.web-terminal-status').classList.contains('error') && ${highlight} > 0`));
    assert.equal(await pasteIntoLocalField(), 'IVNC_START_B');
    await evaluate('document.execCommand = window.__originalExec');
    await shortcut('c', true);
    assert.equal(await pasteIntoLocalField(), 'IVNC_START_A');
    assert.deepEqual(await evaluate("window.__terminalSent.filter(m => m.type === 'input')"), []);
    pass('a refused HTTP copy keeps the clipboard and selection; Ctrl+Shift+C retries the selected line');

    await call('Browser.grantPermissions',{origin:base,permissions:['clipboardReadWrite','clipboardSanitizedWrite']});
    await call('Page.navigate', {url:base});
    await waitFor('desktop',()=>evaluate(`!!document.getElementById('terminal-btn') && window.__ivncWebRTC?._send_channel?.readyState==='open'`),60000);
    await evaluate(`(() => {window.__remoteInput=[];const rtc=window.__ivncWebRTC,send=rtc.sendDataChannelMessage.bind(rtc);
        rtc.sendDataChannelMessage=m=>{if(/^(kd|ku|u),/.test(m))window.__remoteInput.push(m);return send(m)};document.getElementById('terminal-btn').click();})()`);
    await expectLine('IVNC_START_B');
    await assertLayout();
    assert(!(await rows()).some(line => /^(.)\1{15,}$/.test(line)));
    pass('first open loads complete styles and keeps measurement characters out of the terminal');
    await delay(650);
    await expectLine('IVNC_START_A'); await expectLine('IVNC_START_B');
    pass('real PTY output arriving at startup survives beyond the former clear timer');

    assert.equal(await backgroundMode(),'translucent');
    assert.equal(await evaluate(`document.getElementById('web-terminal-background').getAttribute('aria-pressed')`),'true');
    await assertBackgroundIcon(true);
    assertPixels(await backgroundPixels('#ff0000'),[43,5,6,255]);
    assertPixels(await backgroundPixels('#00ff00','translucent.png'),[4,43,6,255]);
    pass('first open defaults to 85% background opacity in both padding and terminal cells');

    const beforeAppearance=await rows();
    const beforeInput=await evaluate(`window.__terminalSent.filter(m=>m.type==='input').length`);
    await evaluate(`window.__appearanceTerminal=document.querySelector('.xterm');window.__appearanceIcon=document.querySelector('#web-terminal-background svg')`);
    await clickBackground();
    assert.equal(await backgroundMode(),'opaque');
    assert.equal(await evaluate(`localStorage.getItem(${JSON.stringify(backgroundStorageKey)})`),'opaque');
    assert.equal(await evaluate(`document.getElementById('web-terminal-background').getAttribute('aria-pressed')`),'false');
    await assertBackgroundIcon(false);
    assert(await evaluate(`__appearanceIcon===document.querySelector('#web-terminal-background svg')`));
    assert(await evaluate(`document.activeElement===document.querySelector('.xterm-helper-textarea')`));
    assertPixels(await backgroundPixels('#ff0000'),[5,6,7,255]);
    assertPixels(await backgroundPixels('#00ff00','opaque.png'),[5,6,7,255]);
    await evaluate(`document.getElementById('test-terminal-backdrop').remove()`);
    pass('mouse toggle makes the complete body opaque, saves the choice and restores typing focus');

    await evaluate(`document.getElementById('web-terminal-background').focus()`);
    await enter();
    assert.equal(await backgroundMode(),'translucent');
    assert.equal(await evaluate('document.activeElement.id'),'web-terminal-background');
    await key(' ','Space',32,0,' ');
    assert.equal(await backgroundMode(),'opaque');
    assert.equal(await evaluate('document.activeElement.id'),'web-terminal-background');
    await key('x','KeyX',88,0,'x'); await shortcut('v',true);
    assert.equal(await evaluate(`window.__terminalSent.filter(m=>m.type==='input').length`),beforeInput);
    assert(await evaluate(`window.__appearanceTerminal===document.querySelector('.xterm') && window.__terminalSockets.length===1`));
    assert.deepEqual(await rows(),beforeAppearance);
    pass('Enter and Space toggle without typing into the shell, recreating the terminal or clearing output');

    const hashes = '#'.repeat(32);
    await command(`printf '%s\\n' '${hashes}'`); await expectLine(hashes);
    assert((await evaluate('window.__terminalOutput.join("")')).includes(hashes));
    pass('a command deliberately printing repeated characters is displayed intact');
    await command("printf '\\033[1mBOLD\\033[0m \\033[3mITALIC\\033[0m 中文\\n'");
    await expectLine('BOLD ITALIC 中文');
    await assertLayout();
    pass('bold, italic and Unicode output do not expose font measurement nodes');

    await command("printf '\\033[41mANSI_BG\\033[0m\\n'"); await expectLine('ANSI_BG');
    assert(await evaluate(`[...document.querySelectorAll('.xterm-rows span')].some(n=>n.textContent==='ANSI_BG' && getComputedStyle(n).backgroundColor==='rgb(239, 68, 68)')`));
    pass('explicit ANSI background colors stay opaque and retain their terminal palette');

    await evaluate(`window.__savedTerminal=document.querySelector('.xterm');window.__savedSocket=window.__terminalSockets[0]`);
    for (let i=0;i<5;i++) {
        await evaluate(`document.getElementById('web-terminal-minimize').click()`);
        await evaluate(`document.getElementById('terminal-btn').click()`);
    }
    await assertLayout(); await expectLine('IVNC_START_A');
    assert(await evaluate(`window.__savedTerminal===document.querySelector('.xterm') && window.__terminalSockets.length===1 && window.__savedSocket.readyState===1`));
    assert.equal(await backgroundMode(),'opaque');
    pass('reopening preserves the terminal, PTY connection, history and a single stylesheet');

    for (const [width,height,dpr] of [[375,600,2],[640,480,1],[1001,701,2],[1280,800,1]]) {
        await call('Emulation.setDeviceMetricsOverride',{width,height,deviceScaleFactor:dpr,mobile:false});
        await delay(250); await assertLayout();
    }
    const display=await (await fetch(base+'/api/console/display')).json();
    const normalScale=await evaluate(`getComputedStyle(document.documentElement).getPropertyValue('--ivnc-modal-scale')`);
    const changeDisplay=async (width,height,revision)=>{
        const response=await fetch(base+'/api/console/display',{method:'PUT',headers:{'Content-Type':'application/json'},body:JSON.stringify({width,height,revision})});
        const state=await response.json();assert(response.ok,JSON.stringify(state));return state;
    };
    const scaledDisplay=await changeDisplay(1920,1080,display.revision);
    await evaluate(`window.postMessage({type:'setDisplayMode',value:'fit'},location.origin)`);
    await waitFor('resized desktop frame',()=>evaluate(`document.querySelector('#stream').videoWidth===1920`));
    assert.equal(await evaluate(`Number(getComputedStyle(document.documentElement).getPropertyValue('--ivnc-modal-scale'))`),1);
    await assertLayout();
    await changeDisplay(display.desktop.width,display.desktop.height,scaledDisplay.revision);
    await waitFor('normal modal scale',()=>evaluate(`getComputedStyle(document.documentElement).getPropertyValue('--ivnc-modal-scale')===${JSON.stringify(normalScale)}`));
    await assertLayout();
    pass('narrow/HiDPI viewports and remote desktop resizing keep terminal CSS pixels independent of video scaling');

    await clickBackground(); assert.equal(await backgroundMode(),'translucent');
    await command('read -r answer; printf "IME:%s\\n" "$answer"');
    await call('Input.imeSetComposition',{text:'中文输入',selectionStart:4,selectionEnd:4});
    await waitFor('visible composition',()=>evaluate(`getComputedStyle(document.querySelector('.composition-view')).display==='block' && document.querySelector('.composition-view').textContent==='中文输入'`));
    await call('Input.insertText',{text:'中文输入'});
    await waitFor('IME commit delivered',()=>evaluate(`window.__terminalSent.some(m=>m.type==='input' && m.data==='中文输入')`));
    await enter();
    await expectLine('IME:中文输入');
    assert.equal(await evaluate(`getComputedStyle(document.querySelector('.composition-view')).display`),'none');
    pass('IME preedit is visible while composing and Chinese input commits once');

    for (const shift of [false,true]) {
        const value=shift?'SHIFT_PASTE_中文':'NATIVE_PASTE_中文';
        await command('read -r answer; printf "PASTE:%s\\n" "$answer"');
        await evaluate(`navigator.clipboard.writeText(${JSON.stringify(value)})`);
        // Ctrl+V is the terminal's literal-next key on Linux. Shift+Insert
        // invokes the browser's native paste path without changing that binding.
        if (shift) await shortcut('v',true);
        else await key('Insert','Insert',45,8);
        await waitFor('paste delivered',()=>evaluate(`window.__terminalSent.some(m=>m.type==='input' && m.data.includes(${JSON.stringify(value)}))`));
        await enter(); await expectLine('PASTE:'+value);
    }
    pass('native Shift+Insert paste and Ctrl+Shift+V each reach the shell once');

    const copyText='COPY_FROM_TERMINAL';
    await command(`printf '${copyText}\\n'`); await expectLine(copyText);
    await evaluate("navigator.clipboard.writeText('before-copy')");
    await call('Browser.resetPermissions');
    await selectTerminalRows(copyText);
    await waitFor('automatic copy with default permissions', () => evaluate("['Copied','已复制'].includes(document.querySelector('.web-terminal-status').textContent)"));
    await waitFor('successful copy clears the selection', () => evaluate(highlight + ' === 0'));
    assert.equal(await pasteIntoLocalField(), copyText);
    assert.deepEqual(await evaluate('window.__remoteInput'), []);

    const shortcutText='COPY_BY_SHORTCUT';
    await command(`printf '${shortcutText}\\n'`); await expectLine(shortcutText);
    await call('Browser.grantPermissions', {origin:base, permissions:[]});
    await selectTerminalRows(shortcutText);
    await waitFor('denied secure write keeps the selection', () => evaluate(`document.querySelector('.web-terminal-status').classList.contains('error') && ${highlight} > 0`));
    assert.equal(await pasteIntoLocalField(), copyText);
    // Ctrl+Insert invokes Chromium's native Copy command on Linux.
    await key('Insert', 'Insert', 45, 2);
    assert.equal(await pasteIntoLocalField(), shortcutText);
    await call('Browser.grantPermissions', {origin:base, permissions:['clipboardReadWrite','clipboardSanitizedWrite']});
    await evaluate("navigator.clipboard.writeText('before-shortcut')");
    await shortcut('c', true);
    await waitFor('secure copy shortcut retries the selection', async () => await evaluate('navigator.clipboard.readText()') === shortcutText);
    assert.deepEqual(await evaluate('window.__remoteInput'), []);
    pass('secure selection copies automatically; a denied write preserves native Copy and shortcut retry');

    await command('for i in {1..40}; do printf "TOUCH_%03d\\n" "$i"; done');
    await expectLine('TOUCH_040');
    await evaluate(`navigator.clipboard.writeText('before-touch')`);
    const touchSwipe = await evaluate(`(() => {
        const screen=document.querySelector('.xterm-screen').getBoundingClientRect();
        return {x:screen.left+screen.width/2,top:screen.top+24,bottom:screen.bottom-24};
    })()`);
    const touch = (type, y) => evaluate(`(() => {
        const screen=document.querySelector('.xterm-screen');
        screen.dispatchEvent(new PointerEvent(${JSON.stringify(type)},{
            bubbles:true,cancelable:true,pointerId:7,pointerType:'touch',isPrimary:true,
            button:${type === 'pointerup' ? -1 : 0},buttons:${type === 'pointerup' ? 0 : 1},
            clientX:${touchSwipe.x},clientY:${y}
        }));
        return document.querySelector('.xterm-selection')?.childElementCount||0;
    })()`);
    // At the live prompt, moving a finger down reveals earlier history.
    await touch('pointerdown', touchSwipe.top);
    for (let y = touchSwipe.top + 12; y <= touchSwipe.bottom; y += 12) await touch('pointermove', y);
    const touchSelection = await touch('pointerup', touchSwipe.bottom);
    await waitFor('touch swipe scrolls history', async () => !(await rows()).includes('TOUCH_040'));
    assert.equal(touchSelection, 0);
    assert.equal(await evaluate(`document.querySelector('.xterm-selection')?.childElementCount||0`), 0);
    assert((await rows()).some(line => /^TOUCH_\d+$/.test(line)));
    assert.equal(await evaluate('navigator.clipboard.readText()'), 'before-touch');
    assert.deepEqual(await evaluate('window.__remoteInput'), []);
    await scrollTo('TOUCH_040', 120);
    pass('a touch swipe scrolls terminal history without selecting or copying');

    await command('for i in {1..100}; do printf "HISTORY_%03d\\n" "$i"; done');
    await expectLine('HISTORY_100'); await scrollTo('IVNC_START_A',-120);
    const scrolled=await rows();
    await clickBackground(); await clickBackground();
    assert.deepEqual(await rows(),scrolled);
    await evaluate(`document.getElementById('web-terminal-minimize').click();document.getElementById('terminal-btn').click()`);
    await delay(200); assert.deepEqual(await rows(),scrolled);
    // The last output can be visible while the prompt is still one line below
    // the viewport. Reach the real bottom before checking reconnect output.
    await scrollTo('ivnc-test#',120); await expectLine('HISTORY_100'); await assertLayout();
    pass('scrollback and its position survive appearance toggles and reopening, and the last line remains reachable');

    await command('printf "SHELL_%s\\n" "$$"; for i in {1..12}; do printf "REPLAY_%02d\\n" "$i"; sleep 0.1; done');
    await expectLine('REPLAY_01');
    const pid=(await rows()).find(line=>/^SHELL_\d+$/.test(line)).slice(6);
    await evaluate('window.__savedSocket.close()');
    await waitFor('replacement connection',()=>evaluate('__terminalSockets.length===2 && !!__terminalSockets[1].session'));
    await expectLine('REPLAY_12'); await expectLine('HISTORY_100'); await assertLayout();
    assert(await evaluate(`__terminalSockets[1].start===__savedSocket.end && __terminalSockets.every(s=>!s.badOffset) && __terminalSockets[1].session===__savedSocket.session`));
    const checkReplay=async()=>{
        const output=await evaluate('__terminalOutput.join("")');
        assert.equal(output.match(/IVNC_START_B/g)?.length,1);
        assert.deepEqual(output.match(/REPLAY_\d+/g),Array.from({length:12},(_,i)=>'REPLAY_'+String(i+1).padStart(2,'0')));
    };
    await checkReplay();
    await command('printf "RESUMED_%s\\n" "$$"');await expectLine('RESUMED_'+pid);
    assert(await evaluate(`window.__savedTerminal===document.querySelector('.xterm')`));
    assert.equal(await backgroundMode(),'translucent');
    pass('reconnection keeps the PID and renders the running loop exactly once');
    await command("printf '\\033[6n'; IFS= read -rs -d R -t 5 reply && printf '\\nQUERY_HANDLED\\n'");
    await expectLine('QUERY_HANDLED');
    assert(await evaluate(String.raw`__terminalSent.some(m=>m.type==='input' && /^\x1b\[\d+;\d+R$/.test(m.data))`));

    // Force xterm's supported DOM-measurement fallback, which adds a W x 32 probe.
    await clickBackground(); assert.equal(await backgroundMode(),'opaque');
    await call('Page.addScriptToEvaluateOnNewDocument',{source:'window.OffscreenCanvas=undefined;'});
    await reloadTerminal();
    await checkReplay();
    assert.deepEqual(await evaluate(`__terminalSent.filter(m=>m.type==='input')`),[]);
    await command('printf "RELOADED_%s\\n" "$$"');await expectLine('RELOADED_'+pid);
    pass('reload restores retained output and the same shell without answering a replayed DSR');
    const fallback=await assertLayout();
    assert(fallback.measures.some(m=>m.text==='W'.repeat(32)));
    assert(!(await rows()).includes('W'.repeat(32)));
    pass('reload and DOM measurement fallback keep the W probe hidden and measurable');
    assert.equal(await backgroundMode(),'opaque');
    pass('a full page reload restores the saved opaque preference');

    // A real second document exercises native storage events, including clear().
    await evaluate(`window.__backgroundPeer=document.createElement('iframe');__backgroundPeer.hidden=true;document.body.appendChild(__backgroundPeer);
        __backgroundPeer.contentWindow.localStorage.setItem(${JSON.stringify(backgroundStorageKey)},'translucent')`);
    await waitFor('peer appearance change',async()=>await backgroundMode()==='translucent');
    for (const [lang,title,label,restore] of [
        ['zh','半透明 · 切换为不透明背景','半透明背景','还原窗口位置和大小'],
        ['en','Translucent · Switch to opaque background','Translucent background','Restore window position and size']
    ]) {
        await evaluate(`__backgroundPeer.contentWindow.localStorage.setItem('ivnc.lang',${JSON.stringify(lang)})`);
        await waitFor('localized appearance button',()=>evaluate(`document.getElementById('web-terminal-background').title===${JSON.stringify(title)}`));
        assert.equal(await evaluate(`document.getElementById('web-terminal-background').title`),title);
        assert.equal(await evaluate(`document.getElementById('web-terminal-background').getAttribute('aria-label')`),label);
        assert.equal(await evaluate(`document.getElementById('web-terminal-restore').title`),restore);
        assert.equal(await evaluate(`document.getElementById('web-terminal-restore').getAttribute('aria-label')`),restore);
        await assertBackgroundIcon(true);
        await assertLayout();
    }
    await evaluate(`__backgroundPeer.contentWindow.sessionStorage.setItem(${JSON.stringify(backgroundStorageKey)},'opaque')`);
    await delay(80); assert.equal(await backgroundMode(),'translucent');
    await evaluate(`__backgroundPeer.contentWindow.localStorage.setItem(${JSON.stringify(backgroundStorageKey)},'opaque')`);
    await waitFor('peer opaque change',async()=>await backgroundMode()==='opaque');
    await evaluate('__backgroundPeer.contentWindow.localStorage.clear()');
    await waitFor('cleared preference default',async()=>await backgroundMode()==='translucent');
    pass('same-origin preference and language changes update live; clearing preferences restores the default');

    for (const button of ['console-btn','proxy-btn']) {
        await evaluate(`document.getElementById(${JSON.stringify(button)}).click()`);
        assert(await evaluate(`(() => {const n=[...document.querySelectorAll('.web-console-modal')].find(n=>!n.classList.contains('minimized'));
            return n && !n.hasAttribute('data-terminal-background') && !n.querySelector('.web-terminal-background') && getComputedStyle(n).backgroundColor==='rgb(16, 18, 20)';})()`));
    }
    await evaluate(`document.getElementById('terminal-btn').click()`);
    pass('console and proxy windows keep their opaque styling and existing controls');

    await evaluate(`localStorage.setItem(${JSON.stringify(backgroundStorageKey)},'invalid-value')`);
    await reloadTerminal(); assert.equal(await backgroundMode(),'translucent');
    pass('an invalid saved preference safely falls back to translucent on startup');

    await evaluate(`localStorage.setItem(${JSON.stringify(backgroundStorageKey)},'translucent')`);
    const blockedStorage=await call('Page.addScriptToEvaluateOnNewDocument',{source:`(() => {
        for (const name of ['getItem','setItem']) {const original=Storage.prototype[name];
            Storage.prototype[name]=function(key,...args) {if(key===${JSON.stringify(backgroundStorageKey)}) throw new DOMException('Storage blocked','SecurityError');
                return original.call(this,key,...args);};}
    })()`});
    await reloadTerminal(); assert.equal(await backgroundMode(),'translucent');
    await clickBackground(); assert.equal(await backgroundMode(),'opaque');
    await evaluate(`document.getElementById('web-terminal-minimize').click();document.getElementById('terminal-btn').click()`);
    await assertLayout(); assert.equal(await backgroundMode(),'opaque');
    await call('Page.removeScriptToEvaluateOnNewDocument',{identifier:blockedStorage.identifier});
    await reloadTerminal(); assert.equal(await backgroundMode(),'translucent');
    pass('blocked storage defaults safely and keeps unsaved toggles in memory for reopening');
    await evaluate('__duplicateTerminal()');
    await waitFor('takeover notice',()=>evaluate(`__peer.attached && !document.querySelector('.web-terminal-retry').hidden`));
    await evaluate("window.dispatchEvent(new Event('online'));document.dispatchEvent(new Event('visibilitychange'))");
    await delay(1000);
    assert.equal(await evaluate('__terminalSockets.length'),1);
    await evaluate("document.querySelector('.web-terminal-retry').click()");
    await waitFor('manual takeover',()=>evaluate(`__peer.displaced && __terminalSockets.length===2 && !!__terminalSockets[1].session`));
    await command('printf "TAKEN_%s\\n" "$$"');await expectLine('TAKEN_'+pid);
    pass('a duplicated tab takes over once and the displaced page only reattaches on request');

    await waitFor('last prompt parsed',()=>evaluate(`__terminalSockets.at(-1).end===__terminalSockets.at(-1).ack`));
    await evaluate('window.__flow=__terminalSockets.at(-1);__flow.hold=true');
    await command('yes');
    await waitFor('full output window',()=>evaluate('__flow.held-__flow.ack===112*1024'));
    await shortcut('c');
    await waitFor('interrupt while paused',()=>evaluate(String.raw`__terminalSent.some(m=>m.type==='input'&&m.data==='\x03')`));
    assert(await evaluate('__flow.end-__flow.ack===112*1024'));
    await evaluate(`__flow.hold=false;__flow.send(JSON.stringify({type:'ack',offset:__flow.held}))`);
    await expectLine('ivnc-test#');
    await command('echo AFTER""_INTERRUPT');await expectLine('AFTER_INTERRUPT');
    pass('with acknowledgements held, output stops at the window and Ctrl+C reaches the foreground job');
    console.log(`Terminal smoke: ${passed} passed`);
} catch (error) {
    console.error(error); console.error(`Artifacts: ${work}`); process.exitCode=1;
    if (evaluate) {
        try {
            writeFileSync(path.join(work,'diagnostics.json'),JSON.stringify(await evaluate(diagnostics),null,2));
            const screenshot=await call('Page.captureScreenshot');
            writeFileSync(path.join(work,'failure.png'),Buffer.from(screenshot.data,'base64'));
        } catch (_) {}
    }
} finally {
    socket?.close();
    for (const child of children.reverse()) {
        if (child.exitCode!==null || child.signalCode) continue;
        child.kill('SIGTERM');
        for (let i=0;i<50 && child.exitCode===null && !child.signalCode;i++) await delay(100);
        if (child.exitCode===null && !child.signalCode) child.kill('SIGKILL');
    }
    if (!process.env.KEEP_TMP && !process.exitCode) rmSync(work,{recursive:true,force:true});
    else if (!process.exitCode) console.log(`Artifacts: ${work}`);
}
