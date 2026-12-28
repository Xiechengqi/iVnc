import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import { setImmediate as tick } from 'node:timers/promises';

const source = readFileSync(new URL('../web/ivnc/file-upload.mjs', import.meta.url), 'utf8');
const rtcSource = readFileSync(new URL('../web/ivnc/lib/webrtc.js', import.meta.url), 'utf8')
    .replace(/^import .*;\s*$/gm, '').replace('export class WebRTCDemo', 'class WebRTCDemo');
const KiB = 1024, MiB = 1024 * KiB;

function file(name, size) {
    return { name, size, slice: (start, end) => ({
        arrayBuffer: async () => new ArrayBuffer(Math.min(end, size) - start),
    }) };
}

function setup(acknowledged = true) {
    const events = [], sent = [], timers = new Map();
    let now = 0;
    function schedule(fn, ms) {
        const id = Symbol();
        timers.set(id, { fn, at: now + ms });
        return id;
    }
    async function advance(ms) {
        const end = now + ms;
        for (;;) {
            await tick();
            let next;
            for (const [id, { fn, at }] of timers) {
                if (at <= end && (!next || at < next.at)) next = { id, fn, at };
            }
            if (!next) break;
            now = next.at;
            timers.delete(next.id);
            next.fn();
        }
        now = end;
    }
    const create = vm.runInNewContext(source.replace('export function', 'function') + '\ncreateFileUploads', {
        performance: { now: () => now }, setTimeout: schedule, clearTimeout: id => timers.delete(id),
    });
    const channel = { readyState: 'open', bufferedAmount: 0, send: data => sent.push(data) };
    const uploads = create({ channel: () => channel, acknowledged, notify: event => events.push(event) });
    return { ...uploads, channel, events, timers, sent, schedule, advance, now: () => now };
}

function command(text) {
    assert.match(text, /^upload,/);
    return JSON.parse(text.slice(7));
}

test('the control channel reports actual writes and only done completes the file', async () => {
    const t = setup();
    const prototype = vm.runInNewContext(rtcSource + '\nWebRTCDemo.prototype');
    const rtc = Object.assign(Object.create(prototype), { _send_channel: t.channel, onuploadmessage: t.message });
    function receive(fields, target = t.channel) {
        rtc._onPeerDataChannelMessage({ target, data: 'upload,' + JSON.stringify({ id: 1, ...fields }) });
    }
    const data = Buffer.alloc(40 * KiB + 5);
    for (let i = 0; i < data.length; i++) data[i] = i % 251;
    const f = new Blob([data]);
    f.name = '中:a,1';
    const done = t.upload([f]);
    await tick();
    assert.deepEqual(t.sent.map(command), [{ id: 1, action: 'start', name: f.name, size: f.size }]);
    receive({ status: 'accepted' }, {});
    receive({ id: 2, status: 'accepted' });
    assert.equal(t.sent.length, 1);
    receive({ status: 'accepted' });
    await tick();
    const chunks = () => t.sent.filter(x => typeof x !== 'string');
    const payload = () => Buffer.concat(chunks().map(x => Buffer.from(x.subarray(5))));
    assert.equal(payload().length, 24 * KiB);
    receive({ status: 'progress', written: f.size });
    receive({ status: 'done', written: f.size });
    assert.deepEqual(t.events.map(x => x.status), ['start']);
    receive({ status: 'progress', written: 8 * KiB });
    assert.equal(t.events.at(-1).written, 8 * KiB);
    assert.equal(t.events.at(-1).progress, 19);
    assert.equal(payload().length, 32 * KiB);
    receive({ status: 'progress', written: 32 * KiB });
    assert.deepEqual(payload(), data);
    for (const chunk of chunks()) assert.deepEqual([...chunk.slice(0, 5)], [2, 0, 0, 0, 1]);
    receive({ status: 'progress', written: f.size });
    assert.equal(t.events.at(-1).progress, 100);
    assert.deepEqual(command(t.sent.at(-1)), { id: 1, action: 'end' });
    receive({ status: 'done', written: f.size - 1 });
    assert.equal(t.events.at(-1).status, 'progress');
    receive({ status: 'done', written: f.size });
    await done;
    assert.equal(t.events.at(-1).status, 'end');
    assert.equal(t.timers.size, 0);
});

test('an empty file and the next dropped directory entry survive a rejected file', async () => {
    const t = setup();
    const batches = [
        [file('bad', 999 * MiB), { isFile: true, name: 'empty', file: resolve => resolve(file('empty', 0)) }],
        [file('last', 1)], [],
    ];
    const done = t.upload([{ name: 'dir', isDirectory: true, createReader: () => ({
        readEntries: resolve => resolve(batches.shift()),
    }) }]);
    await tick();
    assert.equal(command(t.sent[0]).name, 'dir/bad');
    t.message({ id: 1, status: 'failed', reason: 'too_large' });
    await tick();
    assert.equal(t.events[1].reason, 'too_large');
    assert.equal(command(t.sent[1]).name, 'dir/empty');
    t.message({ id: 1, status: 'failed', reason: 'disabled' });
    t.message({ id: 2, status: 'accepted' });
    assert.deepEqual(command(t.sent[2]), { action: 'end', id: 2 });
    t.message({ id: 2, status: 'done', written: 0 });
    await tick();
    assert.equal(command(t.sent[3]).name, 'dir/last');
    t.message({ id: 3, status: 'accepted' });
    await tick();
    t.message({ id: 3, status: 'failed', reason: 'write_failed' });
    await done;
    assert.deepEqual(t.events.map(x => x.status), ['start', 'error', 'start', 'end', 'start', 'error']);
    assert.equal(t.events.at(-1).reason, 'write_failed');
    assert.equal(t.timers.size, 0);
});

test('a delayed window shrinks and a later prompt one grows again', async () => {
    const t = setup();
    const done = t.upload([file('a', MiB)]);
    await t.advance(60);
    t.message({ id: 1, status: 'accepted' });
    const sent = () => t.sent.slice(1).reduce((n, chunk) => n + chunk.length - 5, 0);
    await t.advance(250);
    assert.equal(sent(), 24 * KiB);
    t.message({ id: 1, status: 'progress', written: sent() });
    assert.equal(sent(), (24 + 16) * KiB);
    await t.advance(65);
    t.message({ id: 1, status: 'progress', written: sent() });
    assert.equal(sent(), (24 + 16 + 32) * KiB);
    t.disconnect();
    await done;
    assert.equal(t.timers.size, 0);
});

test('a silent server times out without guessing that it is a legacy peer', async () => {
    const t = setup();
    const done = t.upload([file('a', 1)]);
    await t.advance(30_000);
    await done;
    assert.deepEqual(t.sent.map(text => command(text).action), ['start', 'abort']);
    assert.equal(t.events.at(-1).reason, 'stalled');
    assert.equal(t.timers.size, 0);
});

test('only a fresh acknowledgement renews the 30 second timer, including while waiting for done', async () => {
    const t = setup();
    const done = t.upload([file('a', 1)]);
    await t.advance(29_000);
    t.message({ id: 1, status: 'accepted' });
    await t.advance(29_000);
    t.message({ id: 1, status: 'progress', written: 1 });
    await t.advance(29_999);
    t.message({ id: 1, status: 'progress', written: 1 });
    t.message({ id: 1, status: 'accepted' });
    assert.equal(t.events.at(-1).status, 'progress');
    await t.advance(1);
    await done;
    assert.equal(t.events.at(-1).reason, 'stalled');
    assert.equal(command(t.sent.at(-1)).action, 'abort');
    assert.equal(t.timers.size, 0);
});

test('disconnect cancels pending reads and queued files even when the channel reopens', async () => {
    const t = setup();
    let release;
    const f = file('read', 1);
    f.slice = () => ({ arrayBuffer: () => new Promise(resolve => { release = resolve; }) });
    const done = t.upload([f, file('later', 3)]);
    await tick();
    t.message({ id: 1, status: 'accepted' });
    t.channel.readyState = 'closed';
    t.disconnect();
    t.channel.readyState = 'open';
    release(new ArrayBuffer(1));
    await done;
    assert.equal(t.sent.length, 1);
    assert.deepEqual(t.events.slice(1).map(x => x.reason), ['disconnected', 'disconnected']);
    assert.equal(t.timers.size, 0);
});

test('local send and read failures abort once without hanging or retrying a stale slice', async () => {
    for (const reason of ['read_failed', 'send_failed']) {
        const t = setup();
        const f = file('bad', 32 * KiB);
        if (reason === 'read_failed') f.slice = () => { throw Error('read'); };
        t.channel.send = data => {
            if (typeof data !== 'string') throw Error('full');
            t.sent.push(command(data).action);
        };
        const done = t.upload([f]);
        await tick();
        t.message({ id: 1, status: 'accepted' });
        await done;
        assert.deepEqual(t.sent, ['start', 'abort']);
        assert.equal(t.events.at(-1).reason, reason);
        assert.equal(t.timers.size, 0);
    }
});

test('legacy capability uses the old protocol immediately and never claims a confirmed save', async () => {
    const t = setup(false);
    const done = t.upload([file('empty', 0), file('old', 3)]);
    await done;
    assert.equal(t.events[1].reason, 'legacy_empty');
    assert.equal(t.sent[0], 'FILE_UPLOAD_START:old:3');
    assert.deepEqual([...t.sent[1]], [1, 0, 0, 0]);
    assert.equal(t.sent[2], 'FILE_UPLOAD_END:old');
    assert.deepEqual(t.events.map(x => x.status), ['start', 'error', 'start', 'unconfirmed']);
    assert.equal(t.timers.size, 0);
});

// FIFO serialization with an allowance for framing and other uplink traffic.
// A key arriving mid-burst waits for the already queued bytes to drain.
for (const [rtt, kbps, size] of [[60, 2000, 12 * MiB], [200, 2000, 12 * MiB], [2, 1_000_000, 100 * MiB]]) {
    test(`written-byte window on ${kbps} kbit/s with ${rtt} ms RTT`, async context => {
        const t = setup();
        let pending = false, tail = 0, nextAck = 0, sent = 0, written = 0, confirmed = 0, flight = 0;
        const waits = [];
        let nextKey = 0;
        const reply = (status, count) => {
            confirmed = count;
            t.message({ id: 1, status, written: count });
        };
        t.channel.send = data => {
            if (typeof data === 'string') {
                const { action } = command(data);
                if (action === 'start') t.schedule(() => reply('accepted', 0), rtt);
                else if (action === 'end') t.schedule(() => reply('done', written), rtt);
                return;
            }
            while (nextKey <= t.now()) {
                waits.push(Math.max(0, tail - nextKey));
                nextKey += 17;
            }
            sent += data.byteLength - 5;
            flight = Math.max(flight, sent - confirmed);
            const end = sent;
            tail = Math.max(tail, t.now()) + data.byteLength * 8 / (0.87 * kbps);
            t.schedule(() => {
                written = end;
                if (pending) return;
                pending = true;
                t.schedule(() => {
                    pending = false;
                    const count = written;
                    nextAck = t.now() + 5;
                    t.schedule(() => reply('progress', count), rtt / 2);
                }, Math.max(0, nextAck - t.now()));
            }, tail - t.now() + rtt / 2);
        };
        const done = t.upload([file('moving', size)]);
        await t.advance(100_000);
        await done;
        const rate = size * 8 / (tail + 2 * rtt);
        const p95 = waits.sort((a, b) => a - b)[Math.floor(waits.length * 0.95)];
        context.diagnostic(`${Math.round(rate)} kbit/s, ${Math.round(p95)} ms p95 queue, peak ${flight / KiB} KiB outstanding`);
        assert.equal(t.events.at(-1).status, 'end');
        assert.equal(written, size);
        assert.ok(rate >= 0.8 * kbps);
        assert.ok(p95 <= 150);
        assert.ok(flight <= MiB);
        if (rtt === 2) assert.ok(flight >= 512 * KiB);
        if (rtt === 60) assert.ok(flight <= 40 * KiB);
    });
}
