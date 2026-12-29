import test from 'node:test';
import { createHash } from 'node:crypto';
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
    const t = { channel, events, timers, sent, schedule, advance, now: () => now };
    return Object.assign(t, create({ channel: () => t.channel, acknowledged, notify: event => events.push(event) }));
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
    assert.deepEqual(t.sent.map(command), [{ id: 1, action: 'start', name: f.name, size: f.size, resume: true }]);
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

test('disconnect from a server without resume cancels pending reads and queued files even when the channel reopens', async () => {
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

// Deliver a window at a time, cutting it between two chunks before sending
// the cumulative ACK. The receiver knows more than the last reported count.
for (const [scenario, cuts] of [
    ['3 s', [3000]], ['20 s', [20000]], ['60 s', [60000]], ['address change', [0]],
    ['three cuts', [3000, 20000, 60000]], ['restart', [20000]],
]) {
    test(`resume two queued files after ${scenario}`, async () => {
        const t = setup();
        const files = [25 * MiB, 3 * MiB].map((size, index) => {
            const data = Buffer.alloc(size);
            for (let i = 0; i < size; i++) data[i] = i % 251;
            return { name: 'file' + index, size, data, slice: (a, b) => ({
                arrayBuffer: async () => data.buffer.slice(a, b),
            }) };
        });
        const hash = bytes => createHash('sha256').update(bytes).digest('hex');
        const done = t.upload(files);
        let file = 0, id, token, written = 0, cut = 0, remaining, received = [], wire = 0;
        let window = 0, resumed = false;
        for (let round = 0; file < files.length && round < 1000; round++) {
            await tick();
            const batch = t.sent.splice(0);
            assert.ok(batch.length, 'upload stopped');
            const f = files[file];
            if (typeof batch[0] === 'string') {
                assert.equal(batch.length, 1);
                const cmd = command(batch[0]);
                if (cmd.action === 'start') {
                    assert.equal(cmd.name, f.name);
                    assert.equal(cmd.size, f.size);
                    assert.equal(cmd.resume, token || true);
                    if (token) {
                        assert.notEqual(id, cmd.id);
                        if (scenario === 'restart') {
                            written = 0;
                            received = [];
                            token = null;
                        }
                        remaining = f.size - written;
                        wire = 0;
                        resumed = true;
                    }
                    token ||= 'token-' + cmd.id;
                    id = cmd.id;
                    t.message({ id, status: 'accepted', written, resume: token });
                } else {
                    assert.deepEqual(cmd, { id, action: 'end' });
                    assert.equal(written, f.size);
                    assert.equal(hash(Buffer.concat(received)), hash(f.data));
                    if (remaining != null) assert.equal(wire, remaining, 'only missing bytes on the new link');
                    t.message({ id, status: 'done', written });
                    file++;
                    written = wire = 0;
                    received = [];
                    token = remaining = null;
                }
                continue;
            }
            window = batch.reduce((n, p) => n + p.length - 5, 0);
            if (resumed) assert.equal(window, 24 * KiB);
            resumed = false;
            wire += window;
            let lost = false;
            for (const packet of batch) {
                assert.equal(Buffer.from(packet).readUInt32BE(1), id);
                received.push(Buffer.from(packet.subarray(5)));
                written += packet.length - 5;
                if (cut >= cuts.length || written < (8 + 4 * cut) * MiB) continue;
                if (remaining != null) assert.ok(wire <= remaining + window);
                const old = t.channel;
                if (scenario !== 'address change') old.readyState = 'closed';
                t.disconnect();
                old.send = () => assert.fail('sent on abandoned channel');
                await t.advance(cuts[cut++]);
                assert.equal(t.events.at(-1).status, 'paused');
                assert.equal(t.sent.length, 0);
                t.channel = { readyState: 'open', send: data => t.sent.push(data) };
                t.reconnect();
                t.message({ id, status: 'failed', reason: 'stalled' });
                lost = true;
                break;
            }
            if (!lost) t.message({ id, status: 'progress', written });
        }
        assert.equal(file, 2);
        await done;
        assert.equal(cut, cuts.length);
        assert.equal(t.events.filter(e => e.status === 'end').length, 2);
        assert.ok(!t.events.some(e => e.status === 'error'));
        for (const f of files) {
            const progress = t.events.filter(e => e.fileName === f.name && e.status === 'progress').map(e => e.progress);
            assert.deepEqual(progress, [...progress].sort((a, b) => a - b));
            assert.equal(progress.at(-1), 100);
        }
        assert.equal(t.timers.size, 0);
    });
}

test('a lost start reply, an interrupted read and a lost done survive rapid channel changes', async () => {
    const t = setup();
    let reject;
    const f = file('a', 1);
    const slice = f.slice;
    f.slice = () => ({ arrayBuffer: () => new Promise((_, fail) => { reject = fail; }) });
    const done = t.upload([f]);
    await tick();
    const reconnect = () => { t.disconnect(); t.reconnect(); };
    reconnect();
    assert.equal(command(t.sent.at(-1)).resume, true);
    t.message({ id: 2, status: 'accepted', resume: 'token', written: 0 });
    f.slice = slice;
    reconnect();
    reconnect();
    t.message({ id: 4, status: 'accepted', resume: 'token', written: 0 });
    reject(Error('obsolete read'));
    await tick();
    t.message({ id: 4, status: 'progress', written: 1 });
    assert.equal(command(t.sent.at(-1)).action, 'end');
    reconnect();
    reconnect();
    assert.equal(command(t.sent.at(-1)).resume, 'token');
    t.message({ id: 6, status: 'done', written: 1 });
    await done;
    assert.equal(t.sent.filter(p => typeof p !== 'string').length, 1);
    assert.equal(t.events.at(-1).status, 'end');
    assert.ok(!t.events.some(e => e.status === 'error'));
    assert.equal(t.timers.size, 0);
});

test('a stalled resumable transfer pauses, duplicate disconnects do not extend ten minutes', async () => {
    const t = setup();
    const done = t.upload([file('a', 4), file('b', 1)]);
    await tick();
    t.message({ id: 1, status: 'accepted', resume: 'token', written: 0 });
    await t.advance(30_000);
    assert.equal(t.events.at(-1).status, 'paused');
    await t.advance(599_999);
    t.disconnect();
    assert.equal(t.events.at(-1).status, 'paused');
    await t.advance(1);
    await done;
    t.reconnect();
    assert.deepEqual(t.events.slice(-2).map(e => [e.fileName, e.reason]), [['a', 'disconnected'], ['b', 'disconnected']]);
    assert.equal(t.timers.size, 0);
});

for (const change of ['lastModified', 'size', 'vanished']) {
    test(`a file changed during the outage aborts on resume (${change})`, async () => {
        const t = setup(), f = file('changed', MiB);
        f.lastModified = 42;
        const done = t.upload([f]);
        await tick();
        t.message({ id: 1, status: 'accepted', resume: 'token', written: 0 });
        await tick();
        t.disconnect();
        if (change === 'vanished') f.slice = () => { throw Error('gone'); };
        else f[change]++;
        t.reconnect();
        t.message({ id: 2, status: 'accepted', resume: 'token', written: 123 });
        await done;
        assert.equal(t.events.at(-1).reason, 'read_failed');
        assert.deepEqual(command(t.sent.at(-1)), { id: 2, action: 'abort' });
        assert.equal(t.timers.size, 0);
    });
}

for (const paused of [false, true]) {
    test(`cancel a ${paused ? 'paused' : 'running'} file and complete the next one`, async () => {
        const t = setup();
        const done = t.upload([file('a', MiB), file('b', 1)]);
        await tick();
        t.message({ id: 1, status: 'accepted', resume: 'token', written: 0 });
        await tick();
        if (paused) t.disconnect();
        t.sent.length = 0;
        t.cancel();
        await tick();
        if (paused) {
            assert.equal(t.sent.length, 0);
            t.reconnect();
            assert.equal(command(t.sent.shift()).resume, 'token');
        }
        const id = paused ? 3 : 2;
        assert.deepEqual(command(t.sent.shift()), { id: id - 1, action: 'abort' });
        assert.equal(command(t.sent.shift()).name, 'b');
        t.message({ id, status: 'accepted', resume: 'next', written: 0 });
        await tick();
        assert.deepEqual([...t.sent.shift()], [2, 0, 0, 0, id, 0]);
        t.message({ id, status: 'progress', written: 1 });
        t.message({ id, status: 'done', written: 1 });
        await done;
        assert.equal(t.events.at(-1).status, 'end');
        assert.equal(t.events.filter(e => e.status === 'cancelled').length, 1);
        assert.equal(t.timers.size, 0);
    });
}

test('viewer teardown never resumes the current or queued file', async () => {
    const t = setup();
    const done = t.upload([file('a', 1), file('b', 1)]);
    await tick();
    t.disconnect();
    t.destroy();
    t.reconnect();
    await done;
    assert.equal(t.sent.length, 1);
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
            t.message({ id: 1, status, written: count, resume: 'window-test' });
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
