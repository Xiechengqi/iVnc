// Local production UI → WebRTC → private PulseAudio and an isolated loopback.
// Only the viewer uses fake devices. Readers select the fixture devices by name.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { startFixture, cleanupFixture, work, chrome, chromium, wait, api, manager,
    desktop, remote, keys } from './app_view_fixture.mjs';

function tone() {
    const file = path.join(work, '440hz.wav');
    const wav = Buffer.alloc(44 + 48000 * 4);
    wav.write('RIFF');
    wav.writeUInt32LE(wav.length - 8, 4);
    wav.write('WAVEfmt ', 8);
    wav.writeUInt32LE(16, 16);
    wav.writeUInt16LE(1, 20);
    wav.writeUInt16LE(1, 22);
    wav.writeUInt32LE(48000, 24);
    wav.writeUInt32LE(96000, 28);
    wav.writeUInt16LE(2, 32);
    wav.writeUInt16LE(16, 34);
    wav.write('data', 36);
    wav.writeUInt32LE(wav.length - 44, 40);
    for (let i = 44; i < wav.length; i += 2) wav.writeInt16LE(13000 * Math.sin((i - 44) * Math.PI * 440 / 48000), i);
    writeFileSync(file, wav);
    return file;
}

async function application(index) {
    const port = readFileSync(path.join(work, 'chrome-' + index, 'DevToolsActivePort'), 'utf8').split('\n')[0];
    const browser = await chromium.connectOverCDP('http://127.0.0.1:' + port);
    return browser.contexts()[0].pages().find(p => p.url().includes('?id=' + index));
}

async function readDevice(page, kind) {
    return page.evaluate(async kind => {
        const devices = await navigator.mediaDevices.enumerateDevices();
        const expected = kind === 'audio' ? 'iVnc_Microphone' : 'iVnc Camera';
        const device = devices.find(d => d.kind === kind + 'input' && d.label.includes(expected));
        if (!device) return false;
        const stream = await navigator.mediaDevices.getUserMedia({ [kind]: {
            deviceId: { exact: device.deviceId }, echoCancellation: false, noiseSuppression: false, autoGainControl: false,
        } });
        if (kind === 'audio') {
            const context = new AudioContext();
            await context.resume();
            const analyser = window.analyser = context.createAnalyser();
            analyser.fftSize = 4096;
            analyser.smoothingTimeConstant = 0;
            context.createMediaStreamSource(stream).connect(analyser);
        } else {
            const video = window.camera = document.createElement('video');
            video.muted = true;
            video.srcObject = stream;
            document.body.append(video);
            await video.play();
        }
        return true;
    }, kind);
}

async function sample(page) {
    return page.evaluate(async () => {
        const a = window.analyser, v = window.camera, frames = new Set();
        let signal = 0, tone = 0, brightness = 0;
        const data = new Float32Array(a.frequencyBinCount);
        const canvas = document.createElement('canvas');
        canvas.width = 32; canvas.height = 24;
        const ctx = canvas.getContext('2d');
        for (let i = 0; i < 25; i++) {
            a.getFloatFrequencyData(data);
            const max = Math.max(...data);
            if (max > -50) {
                signal++;
                if (Math.abs(data.indexOf(max) * a.context.sampleRate / a.fftSize - 440) < 16) tone++;
            }
            if (v?.videoWidth) {
                ctx.drawImage(v, 0, 0, 32, 24);
                brightness = ctx.getImageData(0, 0, 32, 24).data.reduce((x, y) => x + y, 0) - 255 * 32 * 24;
                frames.add(brightness);
            }
            await new Promise(resolve => setTimeout(resolve, 40));
        }
        return { tone, signal, distinct: frames.size, brightness };
    });
}

function serverEnv(manager, id) {
    const file = path.join(manager.env.IVNC_HOME, 'runtimes', id, 'endpoint.json');
    const generation = JSON.parse(readFileSync(file)).generation;
    return { ...manager.env, PULSE_SERVER: 'unix:/tmp/ivnc-' + generation.slice(0, 16) + '/pulse.sock' };
}
async function silentReturn(env) {
    const reader = spawn('parec', ['-d', 'app.monitor', '--raw', '--format=s16le', '--rate=48000',
        '--channels=1', '--latency-msec=40'], { env });
    const timer = setTimeout(() => reader.kill(), 5000);
    let length = 0, silent = true;
    try {
        for await (const buffer of reader.stdout) {
            silent &&= buffer.every(byte => byte === 0);
            length += buffer.length;
            if (length > 48000) break;
        }
        assert(length >= 48000 && silent, 'microphone leaked into application playback');
    } finally { clearTimeout(timer); reader.kill(); }
}

async function activate(page, id) {
    await page.locator('#taskbar [data-app-id="' + id + '"]').click();
    await page.waitForFunction(() => document.querySelector('.app-stream.active iframe')?.contentWindow
        .__ivncWebRTC?._send_channel?.readyState === 'open');
}
const toggle = (page, kind) => page.locator(kind === 'audio' ? '#mic-toggle' : '#camera-toggle').evaluate(btn => btn.click());
async function state(page, audio, video) {
    await wait('media states', async () => {
        const current = await page.evaluate(() => ['audio','video'].map(k => window.__ivncMediaCapture.state(k)));
        if (current[0] === audio && (video === undefined || video === current[1])) return true;
        throw Error('expected ' + [audio, video] + ', got ' + current);
    }, 16000);
}
function workerProcess(manager, id) {
    const endpoint = path.join(manager.env.IVNC_HOME, 'runtimes', id, 'endpoint.json');
    const supervisor = JSON.parse(readFileSync(endpoint)).supervisor;
    const tasks = '/proc/' + supervisor + '/task';
    const worker = readdirSync(tasks).flatMap(t => readFileSync(path.join(tasks, t, 'children'), 'utf8').split(' '))
        .find(pid => pid && readFileSync('/proc/' + pid + '/cmdline', 'utf8').split('\0').includes('--app-worker'));
    assert(worker, 'missing worker PID');
    return '/proc/' + worker;
}

function visibleNodes(proc, devices) {
    const mask = statSync('/dev/null').rdev;
    return devices.filter(device => {
        const actual = statSync(proc + '/root' + device).rdev;
        if (actual === mask) return false;
        assert.equal(actual, statSync(device).rdev, 'unexpected device exposed in worker');
        return true;
    });
}

async function closeReader(app) {
    await app.evaluate(() => {
        for (const track of window.camera.srcObject.getTracks()) track.stop();
        window.camera.srcObject = null;
        window.camera.remove();
        delete window.camera;
    });
}

// Optional endurance run against the same worker, devices and input path.
async function soak(page, front, proc, seconds) {
    if (!seconds) return;
    const report = () => {
        const status = readFileSync(proc + '/status', 'utf8');
        return { rssKiB: Number(status.match(/VmRSS:\s+(\d+)/)[1]), threads: Number(status.match(/Threads:\s+(\d+)/)[1]),
            fds: readdirSync(proc + '/fd').length };
    };
    const baseline = report(), started = Date.now();
    let samples = 0, maxInputMs = 0;
    await page.frameLocator('.app-stream.active iframe').locator('#overlayInput').click();
    while (Date.now() - started < seconds * 1000) {
        await delay(Math.min(4000, seconds * 1000 - (Date.now() - started)));
        const input = await sample(front);
        assert(input.tone >= 15 && input.distinct >= 4, JSON.stringify(input));
        const offset = keys.length, sent = Date.now();
        await page.keyboard.press('x');
        await wait('keyboard during capture', () => keys.slice(offset).some(([app, key]) => app === '0' && key === 'x'), 3000);
        maxInputMs = Math.max(maxInputMs, Date.now() - sent);
        samples++;
    }
    console.log('PASS continuous capture', { seconds, samples, maxInputMs, baseline, end: report() });
}
let browser;
async function viewer(server, rejectFirstAnswer = false) {
    const page = await browser.newPage({ viewport: { width: 1400, height: 900 } });
    if (rejectFirstAnswer) await page.addInitScript(() => {
        const apply = RTCPeerConnection.prototype.setRemoteDescription;
        window.attempts = [];
        RTCPeerConnection.prototype.setRemoteDescription = function (answer) {
            window.attempts.push(this.getTransceivers().length);
            if (window.attempts.length === 1) return Promise.reject(Error('simulated optional m-line failure'));
            return apply.call(this, answer);
        };
    });
    if (process.env.UPLINK_H264) await page.addInitScript(() => {
        const get = RTCRtpSender.getCapabilities.bind(RTCRtpSender);
        RTCRtpSender.getCapabilities = kind => {
            const caps = get(kind);
            if (kind === 'video') caps.codecs = caps.codecs.filter(c => c.mimeType === 'video/H264');
            return caps;
        };
    });
    await page.goto(server.base);
    await page.waitForFunction(() => window.__ivncWebRTC?._send_channel?.readyState === 'open');
    return page;
}

try {
    await startFixture();
    const configured = process.env.IVNC_CAMERA_DEVICES || process.env.IVNC_CAMERA_DEVICE || '/dev/video10';
    const devices = [...new Set(configured.split(',').map(path => path.trim()).filter(Boolean))];
    assert(devices.length, 'specify at least one test camera');
    const single = devices.length === 1;
    process.env.IVNC_CAMERA_DEVICES = devices.join(',');
    const A = await manager('A'), B = await manager('B', undefined, { audio: true, uplink: 'allow_remote=false\ncamera="off"' });
    const first = await desktop(A.base, 0, { media: true, sharing: true });
    const second = await desktop(A.base, 1, { media: true });
    const third = await desktop(B.base, 2, { media: true, sharing: true });
    const env = serverEnv(A, first);
    const frontProc = workerProcess(A, first), backProc = workerProcess(A, second);
    const masked = () => !visibleNodes(frontProc, devices).length && !visibleNodes(backProc, devices).length;
    assert(masked(), 'idle applications must not have a camera');
    assert.equal(execFileSync('pactl', ['get-default-source'], { env, encoding: 'utf8' }).trim(), 'ivnc_input');
    const [front, back, playback] = await Promise.all([0, 1, 2].map(application));
    for (const app of [front, back, playback]) assert(await readDevice(app, 'audio'));
    browser = await chromium.launch({ executablePath: chrome, headless: true, args: [
        '--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream', '--use-file-for-fake-audio-capture=' + tone(), '--mute-audio',
    ], env: { ...A.env, DBUS_SESSION_BUS_ADDRESS: process.env.DBUS_SESSION_BUS_ADDRESS } });
    const page = await viewer(A);
    assert(await page.locator('#camera-toggle').isDisabled(), 'desktop must not see isolated pool');
    assert.match(await page.locator('#camera-toggle').getAttribute('title'), /隔离模式|isolated camera/);
    await activate(page, second);
    assert(await page.locator('#camera-toggle').isEnabled(), 'the last app launched can request the first node');
    await toggle(page, 'video');
    await state(page, 'off', 'on');
    assert.deepEqual(visibleNodes(backProc, devices), [devices[0]]);
    assert.deepEqual(visibleNodes(frontProc, devices), []);
    await toggle(page, 'video');
    await state(page, 'off', 'off');
    await wait('an unused node is returned after stop', masked);
    console.log('PASS last app launched can take and release the first camera on demand');
    await activate(page, first);
    assert(await page.locator('#camera-toggle').isEnabled(), 'need a free iVnc Camera node and private mount namespaces');
    await toggle(page, 'audio');
    await toggle(page, 'video');
    await state(page, 'on', 'on');
    const cameraCodec = await page.frameLocator('.app-stream.active iframe').locator('#app').evaluate(async () => {
        const stats = await window.__ivncWebRTC.peerConnection.getStats();
        const video = [...stats.values()].find(s => s.type === 'outbound-rtp' && s.kind === 'video' && s.bytesSent > 0);
        return stats.get(video?.codecId)?.mimeType;
    });
    assert.equal(cameraCodec, process.env.UPLINK_H264 ? 'video/H264' : 'video/VP8');
    console.log('PASS active sender uses', cameraCodec);
    assert(await readDevice(front, 'video'));
    assert.equal(await readDevice(back, 'video'), false);
    const [input, background] = await Promise.all([sample(front), sample(back), silentReturn(env)]);
    assert(input.tone >= 15 && input.distinct >= 4, JSON.stringify(input));
    assert.equal(background.signal, 0);
    console.log('PASS target Chrome sees 440 Hz and moving frames, playback and background are silent, camera isolated');
    await soak(page, front, frontProc, Number(process.env.UPLINK_SOAK_SECONDS));
    const other = await viewer(A);
    await activate(other, first);
    await toggle(other, 'audio');
    await toggle(other, 'video');
    await state(other, 'busy', 'busy');
    await state(page, 'on', 'on');
    console.log('PASS concurrent writer rejected without disturbing either active channel');

    await activate(other, second);
    await toggle(other, 'video');
    await state(other, 'off', single ? 'busy' : 'on');
    await state(page, 'on', 'on');
    assert.deepEqual(visibleNodes(frontProc, devices), [devices[0]]);
    assert.deepEqual(visibleNodes(backProc, devices), single ? [] : [devices[1]]);
    assert((await sample(front)).distinct >= 4, 'first reader must keep receiving frames');
    await other.close();
    await wait('second viewer releases on disconnect', () => !visibleNodes(backProc, devices).length);
    console.log('PASS concurrent applications use distinct cameras or report busy when the pool is full');

    await activate(page, second);
    await state(page, 'on', single ? 'busy' : 'on');
    assert.deepEqual(visibleNodes(frontProc, devices), [devices[0]]);
    assert.deepEqual(visibleNodes(backProc, devices), single ? [] : [devices[1]]);
    await delay(600);
    const [stopped, moved] = await Promise.all([sample(front), sample(back)]);
    assert.equal(stopped.signal, 0);
    assert(stopped.brightness < 5000 && stopped.distinct === 1, JSON.stringify(stopped));
    assert(moved.tone >= 15, JSON.stringify(moved));
    await closeReader(front);
    await wait('held camera released after last reader closed', () => !visibleNodes(frontProc, devices).length);
    if (single) {
        await toggle(page, 'video');
        await state(page, 'on', 'on');
        assert.deepEqual(visibleNodes(backProc, devices), [devices[0]]);
    }
    assert(await readDevice(back, 'video'));
    assert((await sample(back)).distinct >= 4, 'second reader gets fresh frames');
    await closeReader(back);
    await delay(500);
    console.log('PASS old reader retains only black, another app can acquire safely without restarting');
    await activate(page, first);
    await state(page, 'on', 'on');
    await page.locator('.toolbar-multi-app').click();
    const dialog = page.locator('.multi-app-dialog');
    await dialog.locator('select').nth(0).selectOption(first);
    await dialog.locator('select').nth(1).selectOption(second);
    await dialog.locator('button[type=submit]').click();
    await state(page, 'off', 'off');
    await wait('preview releases both camera nodes', masked);
    assert(await page.evaluate(() => [window, ...Array.from(document.querySelectorAll('.app-stream iframe'), f => f.contentWindow)]
        .every(w => !w.__ivncWebRTC?.peerConnection?.getSenders().some(s => s.track))));
    console.log('PASS explicit A → B → A, a held reader sees black and silence, preview stops all senders');

    const bPage = await viewer(B);
    await activate(bPage, third);
    await toggle(bPage, 'audio');
    await state(bPage, 'on');
    await delay(700);
    assert((await sample(playback)).tone >= 15);
    await silentReturn(serverEnv(B, third));
    const shared = await remote(B.base, A.base, first, 'Remote input');
    await activate(bPage, shared);
    await state(bPage, 'off', 'off');
    await toggle(bPage, 'audio');
    await toggle(bPage, 'video');
    await state(bPage, 'on', 'on');
    await api(A.base, '/api/apps/' + first + '/sharing', 'PUT', { enabled: false });
    await state(bPage, 'off', 'off');
    await wait('revocation releases the camera', masked);
    assert.equal(await bPage.locator('#mic-toggle').getAttribute('aria-pressed'), 'false');
    console.log('PASS playback enabled and disabled, remote target requires a new click, revocation clears both channels');

    const blocked = await remote(A.base, B.base, third, 'Remote read-only media');
    await activate(page, blocked);
    const frame = page.frameLocator('.app-stream.active iframe');
    assert.equal(await frame.locator('#app').evaluate(() => window.__ivncWebRTC.peerConnection.getTransceivers().length), 2);
    const denial = await frame.locator('#app').evaluate(() => new Promise((resolve, reject) => {
        const channel = window.__ivncWebRTC._send_channel;
        const timer = setTimeout(() => reject(Error('missing policy denial')), 4000);
        channel.addEventListener('message', function receive({ data }) {
            if (typeof data !== 'string' || !data.startsWith('{')) return;
            const msg = JSON.parse(data);
            if (msg.type !== 'uplink' || msg.data.id !== 101) return;
            clearTimeout(timer);
            channel.removeEventListener('message', receive);
            resolve(msg.data);
        });
        channel.send('uplink,' + JSON.stringify({ v: 1, action: 'start', kind: 'audio', id: 101 }));
    }));
    assert.equal(denial.state, 'error');
    assert.equal(denial.reason, 'policy');
    await frame.locator('#overlayInput').click();
    await page.keyboard.press('z');
    await wait('remote input', () => keys.some(([id, key]) => id === '2' && key === 'z'));
    console.log('PASS source policy excludes uplink and retains remote control');

    const fallback = await viewer(B, true);
    assert.deepEqual(await fallback.evaluate(() => window.attempts), [3, 2]);
    assert(await fallback.locator('#mic-toggle').isDisabled());
    await fallback.close();
    console.log('PASS rejected optional negotiation reconnects once with only downstream media');
} catch (error) {
    console.error('Media worker logs', work);
    process.env.KEEP_TMP = '1';
    throw error;
} finally {
    await browser?.close();
    await cleanupFixture();
}
