// Local deterministic tests. No camera, browser or server is required.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { setImmediate as tick } from 'node:timers/promises';

async function client(file) {
    const src = readFileSync(new URL('../web/ivnc/' + file, import.meta.url));
    return import('data:text/javascript;base64,' + src.toString('base64'));
}
const { createMediaCapture } = await client('media-capture.js');
const { createUplink, addUplink } = await client('lib/uplink.js');

function stream(kind = 'audio') {
    const track = { kind, enabled: true, readyState: 'live', stop() { this.readyState = 'ended'; } };
    return { track, getTracks: () => [track] };
}
function target(key, bind = async () => true) {
    const sent = [];
    const channel = { readyState: 'open', send: text => sent.push(JSON.parse(text.slice('uplink,'.length))) };
    const sender = { currentDirection: 'sendonly' };
    const transport = createUplink({ setUplinkTrack: bind }, channel, { audio: sender, video: sender });
    function reply(state, reason = '', index = 0) {
        transport.message({ ...sent[index], state, reason });
    }
    return { key, transport, sent, reply, sender };
}

test('missing, unknown and partial capabilities do not add unsupported m-lines', () => {
    const vp8 = { mimeType: 'video/VP8' };
    const h264 = { mimeType: 'video/H264', sdpFmtpLine: 'packetization-mode=1;profile-level-id=42e01f' };
    const opus = { mimeType: 'audio/opus' };
    globalThis.RTCRtpSender = { getCapabilities: () => ({ codecs: [h264, opus, { ...h264, sdpFmtpLine: 'packetization-mode=0' }, vp8] }) };
    globalThis.RTCRtpTransceiver = { prototype: { setCodecPreferences() {} } };
    const peer = { addTransceiver(kind, opts) {
        assert.equal(opts.direction, 'sendonly');
        return { setCodecPreferences(codecs) { this.codecs = codecs; } };
    } };
    const audio = { codecs: ['OPUS'] };
    for (const config of [undefined, { v: 2, audio }, { v: 1, video: { codecs: ['AV1'] } }]) {
        assert.deepEqual(addUplink(peer, config), {});
    }
    const one = addUplink(peer, { v: 1, audio });
    assert.deepEqual(one.audio.codecs, [opus]);
    assert(!one.video);
    assert.deepEqual(addUplink(peer, { v: 1, video: { codecs: ['H264','VP8'] } }).video.codecs, [vp8, h264]);
    assert.deepEqual(addUplink(peer, { v: 1, video: { codecs: ['H264'] } }).video.codecs, [h264]);
    delete globalThis.RTCRtpSender;
    delete globalThis.RTCRtpTransceiver;
});

test('camera diagnostics distinguish isolated desktop, missing worker devices and source policy', () => {
    const { transport } = target('desktop');
    const config = { camera: 'isolated', application: null, video: { reason: 'device' }, audio: { reason: 'device' } };
    globalThis.__IVNC_UPLINK__ = config;
    try {
        assert.equal(transport.reason('video'), 'cameraDesktop');
        assert.equal(transport.reason('audio'), 'device');
        config.application = 'Hermes';
        assert.equal(transport.reason('video'), 'cameraSource');
        config.video.reason = 'policy';
        assert.equal(transport.reason('video'), 'policy');
    } finally { delete globalThis.__IVNC_UPLINK__; }
});

test('100 quick open/close cycles retire every delayed track, including after destroy', async () => {
    const pending = [], tracks = [], a = target('a');
    const capture = createMediaCapture({ acquire: () => new Promise(resolve => pending.push(resolve)) });
    capture.route(a);
    for (let i = 0; i < 100; ++i) {
        capture.toggle('audio');
        capture.toggle('audio');
    }
    assert.equal(pending.length, 100);
    capture.destroy();
    for (const resolve of pending.reverse()) {
        const result = stream();
        tracks.push(result.track);
        resolve(result);
    }
    await tick();
    assert(tracks.every(t => !t.enabled && t.readyState === 'ended'));
    assert.equal(a.sent.length, 0);
    assert.equal(capture.state('audio'), 'off');
});

test('clicks during permission and denied, ended or unavailable devices never attach to another target', async () => {
    let pending;
    const capture = createMediaCapture({ acquire: () => new Promise((resolve, reject) => { pending = { resolve, reject }; }) });
    const a = target('a'), b = target('b'), first = stream(), second = stream();
    capture.route(a);
    capture.toggle('audio');
    capture.route(b, true);
    pending.resolve(first);
    await tick();
    assert.equal(first.track.readyState, 'ended');
    capture.toggle('audio');
    pending.reject({ name: 'NotAllowedError' });
    await tick();
    assert.equal(capture.state('audio'), 'denied');
    capture.toggle('audio');
    pending.resolve(second);
    await tick();
    second.track.onended();
    assert.equal(capture.state('audio'), 'ended');
    b.reply('released');
    assert.deepEqual(b.sent.map(s => s.action), ['start','stop']);
    b.sender.currentDirection = 'inactive';
    capture.toggle('video');
    assert.equal(capture.state('video'), 'unavailable');
    assert.equal(a.sent.length, 0);
});

test('replaceTrack and first write must both succeed, busy is independent, stale replies are ignored', async () => {
    let bind;
    const a = target('a', (_, track) => track ? new Promise(resolve => { bind = resolve; }) : true);
    const mic = stream(), camera = stream('video');
    const capture = createMediaCapture({ acquire: async options => options.audio ? mic : camera });
    capture.route(a);
    capture.toggle('audio');
    capture.toggle('video');
    await tick();
    a.reply('granted');
    a.reply('live');
    a.reply('error', 'busy', 1);
    assert.equal(capture.state('audio'), 'sending');
    assert.equal(capture.state('video'), 'busy');
    assert.equal(camera.track.readyState, 'ended');
    bind(false);
    await tick();
    assert.equal(capture.state('audio'), 'sender');
    assert.equal(mic.track.readyState, 'ended');
    a.reply('released');
    a.reply('live');
    assert.equal(capture.state('audio'), 'sender');
});

test('local handoff needs release and successful detach, then preview, remote and automatic switches stop', async () => {
    for (const mode of ['preview','remote','automatic','reconnect','revoke','detach-failed']) {
        let detach;
        const a = target('a', (_, track) => track ? true : new Promise(resolve => { detach = resolve; }));
        const b = target('b'), mic = stream();
        const capture = createMediaCapture({ acquire: async () => mic });
        capture.route(a);
        capture.toggle('audio');
        await tick();
        a.reply('granted');
        a.reply('live');
        await tick();
        assert.equal(capture.state('audio'), 'on');
        capture.route({ key: 'b' }, true);
        capture.route(b);
        assert(!mic.track.enabled);
        a.reply('released');
        await tick();
        assert.equal(b.sent.length, 0);
        detach(mode !== 'detach-failed');
        await tick();
        if (mode !== 'detach-failed') {
            assert.equal(b.sent.length, 1);
            b.reply('granted');
            b.reply('live');
            await tick();
            assert.equal(capture.state('audio'), 'on');
            if (mode === 'revoke') b.transport.close();
            else capture.route(mode === 'preview' ? null : { ...target(mode === 'reconnect' ? 'b' : 'c'), remote: mode === 'remote' }, mode === 'remote');
            b.reply('released');
            await tick();
        }
        assert(!capture.active('audio'));
        assert.equal(mic.track.readyState, 'ended');
        capture.destroy();
    }
});
