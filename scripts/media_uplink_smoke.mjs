// End-to-end media uplink smoke: browser fake microphone/camera → WebRTC
// uplink → server decode pipelines → virtual PulseAudio mic / v4l2loopback.
// Build web/ivnc and ivnc first. IVNC_BIN=target/debug/ivnc node scripts/media_uplink_smoke.mjs
import assert from 'node:assert/strict';
import { spawn, execFileSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, openSync, closeSync, writeFileSync, readFileSync, existsSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import net from 'node:net';
import { createRequire } from 'node:module';
import { setTimeout as delay } from 'node:timers/promises';
const { WebSocket } = createRequire(new URL('../web/ivnc/package.json', import.meta.url))('ws');
const root = path.resolve(new URL('..', import.meta.url).pathname);
const work = mkdtempSync(path.join(tmpdir(), 'ivnc-uplink-'));
const binary = path.resolve(process.env.IVNC_BIN || path.join(root, 'target/debug/ivnc'));
async function freePort() {
    const server = net.createServer();
    await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
    const port = server.address().port;
    await new Promise(resolve => server.close(resolve)); return port;
}
const port = await freePort(), debugPort = await freePort(), base = `http://127.0.0.1:${port}`;
const pulseDir = path.join(work, 'pulse');
mkdirSync(pulseDir, { mode: 0o700 });
const pulseSock = path.join(pulseDir, 'pulse.sock');
writeFileSync(path.join(pulseDir, 'pulse.pa'),
    `load-module module-native-protocol-unix socket=${pulseSock} auth-anonymous=1\n` +
    'load-module module-null-sink sink_name=app rate=48000 channels=2\n' +
    'set-default-sink app\nset-default-source app.monitor\n');
const env = { ...process.env, IVNC_HOME: path.join(work, 'ivnc'), XDG_CONFIG_HOME: path.join(work, 'config'),
    XDG_CACHE_HOME: path.join(work, 'cache'), XDG_DATA_HOME: path.join(work, 'data'), XDG_RUNTIME_DIR: path.join(work, 'run'),
    HOME: work, PULSE_SERVER: `unix:${pulseSock}` };
for (const name of ['IVNC_HOME','XDG_CONFIG_HOME','XDG_CACHE_HOME','XDG_DATA_HOME','XDG_RUNTIME_DIR']) mkdirSync(env[name], {mode:0o700});
const config = path.join(work, 'ivnc.toml');
writeFileSync(config, `[http]\nhost="127.0.0.1"\n[uplink]\ncamera="trusted_shared"\n[audio]\nenabled = false\nsample_rate = 48000\nchannels = 2\nbitrate = 128000\n`);
const children = [], pending = new Map();
let socket, seq = 0, passed = 0;
const pass = name => { passed++; console.log(`PASS ${name}`); };
function launch(command, args, name, extra = {}) {
    const fd = openSync(path.join(work, name + '.log'), 'a', 0o600);
    const child = spawn(command, args, {stdio:['ignore',fd,fd], ...extra});
    closeSync(fd); children.push(child); return child;
}
async function waitFor(name, fn, timeout = 20000) {
    const end = Date.now() + timeout; let error;
    while (Date.now() < end) {
        try { const value = await fn(); if (value) return value; } catch (e) { error = e; }
        await delay(100);
    }
    throw Error(`Timeout: ${name}${error ? ': ' + error.message : ''}`);
}
const call = (method, params = {}) => new Promise((resolve,reject) => {
    const id = ++seq, timer = setTimeout(() => {pending.delete(id);reject(Error(`CDP timeout: ${method}`));},20000);
    pending.set(id, {resolve,reject,timer}); socket.send(JSON.stringify({id,method,params}));
});
async function evaluate(expression) {
    const r = await call('Runtime.evaluate', {expression,awaitPromise:true,returnByValue:true,userGesture:true});
    if (r.exceptionDetails) throw Error(JSON.stringify(r.exceptionDetails)); return r.result.value;
}
const pulse = (...args) => execFileSync('pactl', args, { env, encoding: 'utf8', timeout: 3000 }).trim();
const serverLog = () => readFileSync(path.join(work, 'server.log'), 'utf8');

function readVideoFrame(device, bytes = 200000) {
    // Raw bytes out of the loopback device while a writer streams into it.
    try {
        const out = execFileSync('dd', [`if=${device}`, `bs=${bytes}`, 'count=1', 'iflag=nonblock'], { timeout: 3000, stdio: ['ignore', 'pipe', 'ignore'] });
        return out;
    } catch (error) {
        return error.stdout?.length ? error.stdout : null;
    }
}

async function main() {
    launch('pulseaudio', ['-n','-F',path.join(pulseDir,'pulse.pa'),'--daemonize=no','--use-pid-file=no','--exit-idle-time=-1','--disallow-exit','--disable-shm','--log-target=stderr'], 'pulse', { env });
    await waitFor('pulse socket', () => existsSync(pulseSock), 5000);
    launch(binary, ['--config',config,'--http-port',String(port),'--basic-auth-enabled','false','--proxy-enabled','false','--proxy-autostart','false','--width','800','--height','600'], 'server', { env, cwd: root });
    await waitFor('http', async () => (await fetch(base + '/health')).ok, 30000);

    launch(process.env.CHROME_BIN || 'google-chrome', [
        '--headless=new','--no-sandbox','--disable-gpu','--disable-dev-shm-usage','--no-first-run','--no-default-browser-check',
        '--disable-background-networking','--mute-audio',
        '--use-fake-device-for-media-stream','--use-fake-ui-for-media-stream',
        `--remote-debugging-port=${debugPort}`,'--user-data-dir='+path.join(work,'chrome'), base + '/',
    ], 'chrome', { env: { ...process.env, HOME: work } });
    const target = await waitFor('cdp target', async () => {
        const list = await (await fetch(`http://127.0.0.1:${debugPort}/json/list`)).json();
        return list.find(t => t.url.startsWith(base));
    }, 30000);
    socket = new WebSocket(target.webSocketDebuggerUrl, { maxPayload: 64 * 1024 * 1024 });
    socket.on('message', data => {
        const message = JSON.parse(data);
        if (message.id && pending.has(message.id)) {
            const { resolve, reject, timer } = pending.get(message.id);
            clearTimeout(timer); pending.delete(message.id);
            message.error ? reject(Error(message.error.message)) : resolve(message.result);
        }
    });
    await new Promise(resolve => socket.on('open', resolve));

    await waitFor('desktop datachannel', () => evaluate(`window.__ivncWebRTC?._send_channel?.readyState==='open'`), 60000);

    // The offer carries four media sections: downstream screen+audio plus
    // sendonly microphone/camera uplink transceivers.
    const sections = await evaluate(`(() => {
        const sdp = window.__ivncWebRTC.peerConnection.localDescription.sdp;
        return sdp.split(/(?=^m=)/m).filter(s => /^m=(audio|video)/.test(s)).map(s => ({
            kind: /^m=audio/.test(s) ? 'audio' : 'video',
            sendonly: /^a=sendonly$/m.test(s), recvonly: /^a=recvonly$/m.test(s),
        }));
    })()`);
    assert.equal(sections.length, 4, JSON.stringify(sections));
    assert.equal(sections.filter(s => s.recvonly).length, 2, JSON.stringify(sections));
    assert.equal(sections.filter(s => s.sendonly).length, 2, JSON.stringify(sections));
    pass('offer carries downstream plus sendonly microphone/camera sections');

    const uplinkVideo = await evaluate(`(() => {
        const sdp = window.__ivncWebRTC.peerConnection.localDescription.sdp;
        const section = sdp.split(/(?=^m=)/m).find(s => /^m=video/.test(s) && /^a=sendonly$/m.test(s));
        return { vp8: /rtpmap:\\d+ VP8\\/90000/i.test(section), h264: /rtpmap:\\d+ H264\\/90000/i.test(section) };
    })()`);
    assert(uplinkVideo.vp8, JSON.stringify(uplinkVideo));
    pass('camera uplink section negotiates VP8');

    // Capture buttons exist and start inactive.
    assert(await evaluate(`!!document.querySelector('#mic-toggle')&&!!document.querySelector('#camera-toggle')`));
    pass('microphone and camera toolbar buttons exist');

    // Microphone: toggle on, capture state reaches on, server decodes and
    // injects into the virtual microphone sink.
    await evaluate(`document.querySelector('#mic-toggle').click()`);
    await waitFor('mic capture on', () => evaluate(`window.__ivncMediaCapture.state('audio')==='on'`), 10000);
    pass('microphone capture starts in the browser');
    await waitFor('mic pipeline', () => serverLog().includes('uplink microphone pipeline started'), 10000);
    assert.equal(pulse('get-default-source'), 'ivnc_input');
    pass('desktop creates a regular microphone and sets the default when only monitors exist');

    // Camera: same flow into the v4l2loopback device.
    await evaluate(`document.querySelector('#camera-toggle').click()`);
    await waitFor('camera capture on', () => evaluate(`window.__ivncMediaCapture.state('video')==='on'`), 10000);
    pass('camera capture starts in the browser');
    await waitFor('camera pipeline', () => serverLog().includes('uplink camera pipeline started'), 10000);
    pass('server camera decode pipeline starts');

    // The loopback device must carry live frames: two reads differ and are
    // not all zero. Chrome's fake camera animates, so content changes.
    const device = process.env.IVNC_CAMERA_DEVICE || '/dev/video10';
    await delay(1500);
    const first = readVideoFrame(device);
    await delay(700);
    const second = readVideoFrame(device);
    assert(first && first.length > 1000, `loopback frame missing (${first?.length})`);
    assert(second && second.length > 1000, `loopback frame missing (${second?.length})`);
    assert(first.some(b => b !== 0), 'loopback frame is all zero');
    assert(!first.equals(second), 'loopback frames never change');
    pass('v4l2loopback camera device carries live uplink frames');

    // Toggling off releases the browser devices.
    await evaluate(`document.querySelector('#mic-toggle').click()`);
    await evaluate(`document.querySelector('#camera-toggle').click()`);
    await waitFor('capture off', () => evaluate(`window.__ivncMediaCapture.state('audio')==='off'&&window.__ivncMediaCapture.state('video')==='off'`), 10000);
    pass('capture toggles off and releases devices');

    assert.equal(pulse('get-default-source'), 'app.monitor');
    assert(!pulse('list','short','sources').includes('ivnc_input'));
    assert(!pulse('list','short','sinks').includes('ivnc_mic'));
    pass('desktop restores the previous default and unloads only owned modules');

    const lingering = await evaluate(`(async () => {
        const media = navigator.mediaDevices;
        const acquire = media.getUserMedia.bind(media);
        const tracks = [], pending = [];
        const click = () => document.querySelector('#mic-toggle').click();
        try {
            media.getUserMedia = options => {
                const request = acquire(options).then(async stream => {
                    tracks.push(...stream.getTracks());
                    await new Promise(resolve => setTimeout(resolve, 30));
                    return stream;
                });
                pending.push(request);
                return request;
            };
            for (let i = 0; i < 100; i++) {
                click(); click();
                if (i % 10 === 9) await Promise.all(pending);
            }
            await Promise.all(pending);
            return { total: tracks.length, live: tracks.filter(t => t.readyState === 'live').length,
                attached: window.__ivncWebRTC.peerConnection.getSenders().filter(s => s.track).length };
        } finally { media.getUserMedia = acquire; }
    })()`);
    assert.deepEqual(lingering, { total: 100, live: 0, attached: 0 });
    pass('100 delayed browser captures leave no live tracks or attached senders');

    const real = pulse('load-module', 'module-remap-source', 'master=app.monitor', 'source_name=existing_input');
    pulse('set-default-source', 'existing_input');
    await evaluate("document.querySelector('#mic-toggle').click()");
    await waitFor('reopened microphone', () => evaluate("window.__ivncMediaCapture.state('audio')==='on'"));
    assert.equal(pulse('get-default-source'), 'existing_input');
    await evaluate("document.querySelector('#mic-toggle').click()");
    await waitFor('released microphone', () => evaluate("window.__ivncMediaCapture.state('audio')==='off'"));
    assert.equal(pulse('get-default-source'), 'existing_input');
    pulse('unload-module', real);
    pass('a preexisting input remains the default during and after capture');

    const toggleMic = () => evaluate("document.querySelector('#mic-toggle').click()");
    const micState = state => waitFor('mic ' + state, () =>
        evaluate(`window.__ivncMediaCapture.state('audio')==='${state}'`), 10000);
    const unrelated = pulse('load-module', 'module-remap-source', 'master=app.monitor', 'source_name=ivnc_input');
    await toggleMic();
    await micState('device');
    assert(pulse('list', 'short', 'sources').includes('ivnc_input'));
    assert(!pulse('list', 'short', 'sinks').includes('ivnc_mic'));
    pulse('unload-module', unrelated);
    pass('a conflicting input name fails closed without removing the existing input');

    await toggleMic();
    await micState('on');
    await delay(700);
    const sinkIndex = pulse('list', 'short', 'sinks').split('\n').map(s => s.split('\t')).find(s => s[1] === 'ivnc_mic')[0];
    const stream = pulse('list', 'short', 'sink-inputs').split('\n').map(s => s.split('\t')).find(s => s[1] === sinkIndex);
    assert(stream);
    pulse('move-sink-input', stream[0], 'app');
    await micState('device');
    assert.equal(pulse('list', 'short', 'sink-inputs'), '');
    await toggleMic();
    await micState('on');
    await toggleMic();
    await micState('off');
    pass('unexpected PulseAudio rerouting stops capture and allows a fresh request');
    console.log(`OK ${passed} checks passed`);
}

try {
    await main();
} catch (error) {
    console.error('Media uplink logs', work, error);
    process.exitCode = 1;
} finally {
    socket?.close();
    for (const child of children.reverse()) {
        if (child.exitCode !== null || child.signalCode !== null) continue;
        const exited = new Promise(resolve => child.once('exit', resolve));
        child.kill();
        await Promise.race([exited, delay(3000, undefined, { ref: false })]);
        if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
    }
    if (!process.exitCode && process.env.KEEP_TMP !== '1') rmSync(work, { recursive: true, force: true });
}
