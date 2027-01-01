// Pure event/transport regressions; no OS clipboard or running instance touched.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
const source = readFileSync(new URL('../web/ivnc/clipboard.js', import.meta.url), 'utf8');
const { createClipboard, pasteShortcut } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));
const tick = () => new Promise(resolve => setImmediate(resolve));

function setup(options = {}) {
    const listeners = new Map(), captureListeners = new Map(), sent = [], errors = [], writes = [], states = [], diagnostics = [];
    const overlay = { readOnly: true, value: '', closest: () => null };
    let active = true, focused = true;
    delete globalThis.ClipboardItem;
    globalThis.isSecureContext = options.secure ?? true;
    globalThis.document = { activeElement: overlay, visibilityState: 'visible',
        documentElement: { hasAttribute: () => false },
        addEventListener: (type, fn, capture) => (capture ? captureListeners : listeners).set(type, fn),
        removeEventListener: (type, fn, capture) => (capture ? captureListeners : listeners).delete(type), hasFocus: () => active && focused };
    Object.defineProperty(globalThis, 'navigator', { configurable: true, value: {
        permissions: options.permissions, clipboard: { writeText: options.write || (async text => writes.push(text)) } } });
    const rtc = { _send_channel: { readyState: 'open', bufferedAmount: 0 }, sendDataChannelMessage: message => { sent.push(message); return true; } };
    const controller = createClipboard({ webrtc: rtc, overlay, imeTarget: () => null, isActive: () => active, getTarget: () => 3,
        getPasteWindow: options.getPasteWindow,
        report: error => errors.push(error), onCopyState: state => states.push(state), diagnostic: detail => diagnostics.push(detail) });
    controller.connected();
    controller.message('clipboard_caps', { version: 1, enabled: true, max_bytes: 16 * 1024 * 1024, chunk_bytes: 12288 });
    const event = (target = overlay) => ({ target, code: 'KeyV', key: 'v', ctrlKey: true,
        preventDefault() { this.defaultPrevented = true; }, stopPropagation() {} });
    const paste = (text, target = overlay, types = ['text/plain']) => {
        const e = { ...event(target), clipboardData: { types, getData: () => text } };
        listeners.get('paste')(e); return e;
    };
    const requests = type => sent.filter(m => m.startsWith('paste,')).map(m => JSON.parse(m.slice(6))).filter(m => !type || m.type === type);
    const ack = () => controller.message('paste_ack', { id: requests('commit').at(-1).id, status: 'applied', revision: 1 });
    const assist = { closest: selector => selector.includes('.clipboard-assist') || selector.includes('.allow-native-input') ? {} : null };
    const focus = target => { document.activeElement = target; listeners.get('focusin')({target}); };
    return { controller, overlay, assist, focus, rtc, sent, errors, writes, event, paste, requests, ack, listeners, captureListeners,
        states, diagnostics, state: () => states.at(-1), setActive: value => { active = value; }, setFocused: value => { focused = value; } };
}

test('actual keyboard path sends no V before clipboard capture and queues later keyup', async () => {
    const t = setup();
    try {
        const inputSource = readFileSync(new URL('../web/ivnc/lib/input2.js', import.meta.url), 'utf8')
            .replace(/^import .*;\s*$/gm, '').replace('export class Input', 'class Input');
        let modalBlocked = false;
        const ctx = { navigator: { platform: 'Linux' }, window: {}, document: { fullscreenElement: null,
            documentElement: { hasAttribute: name => name === 'data-ivnc-modal-blocked' && modalBlocked } }, pasteShortcut, setTimeout, clearTimeout };
        vm.createContext(ctx); vm.runInContext(inputSource + '\nglobalThis.InputClass = Input;', ctx);
        const input = Object.assign(Object.create(ctx.InputClass.prototype), { _viewActive: true, textInput: { keydown: () => false, owns: () => false }, _keyDownList: { ControlLeft: 0xffe3 }, _EVENT_MARKER: 'handled', clipboard: t.controller, send: t.controller.sendInput });
        modalBlocked = true;
        const beforeBlocked = t.sent.length;
        input._handleKeyDown(t.event());
        input._handleKeyPress(t.event());
        input._handleKeyUp(t.event());
        assert.equal(t.sent.length, beforeBlocked, 'a parent-owned modal must block remote keyboard capture');
        modalBlocked = false;
        input._handleKeyDown(t.event());
        assert.equal(t.sent.some(m => m === 'kd,118'), false);
        assert.equal(t.requests('start').length, 0);
        t.controller.sendInput('ku,65507');
        t.paste('NEW_B');
        assert.equal(t.sent.includes('ku,65507'), false);
        assert.equal(Buffer.from(t.requests('chunk')[0].data, 'base64').toString(), 'NEW_B');
        t.ack(); await tick();
        assert.equal(t.sent.at(-1), 'ku,65507');
        assert.equal(t.overlay.readOnly, true);
    } finally { t.controller.destroy(); }
});

test('rapid identical pastes and A/B pastes retain distinct operations and ordering', async () => {
    const t = setup();
    try {
        for (const text of ['A', 'A', 'B']) { t.controller.beginPaste(t.event(), 'ctrl-v'); t.paste(text); }
        for (let i = 0; i < 3; i++) { assert.equal(t.requests('commit').length, i + 1); t.ack(); await tick(); }
        assert.deepEqual(t.requests('start').map(m => m.id), [1, 2, 3]);
        assert.deepEqual(t.requests('chunk').map(m => Buffer.from(m.data, 'base64').toString()), ['A', 'A', 'B']);
        assert.deepEqual(t.errors, []);
    } finally { t.controller.destroy(); }
});

test('unread paste releases keys and a click once in order and allows the next paste', async () => {
    const t = setup();
    try {
        t.controller.beginPaste(t.event(), 'ctrl-v'); t.paste('IGNORED');
        const id = t.requests('commit')[0].id, before = t.sent.length;
        const input = ['ku,65507', 'kd,97', 'ku,97', 'm2,0,0,1,0', 'm2,0,0,0,0'];
        const queued = input.map(message => t.controller.sendInput(message));
        assert.equal(t.sent.length, before);
        t.controller.message('paste_ack', { id, status: 'unread', revision: 7 });
        await tick();
        assert.deepEqual(t.sent.slice(before), input);
        assert.deepEqual(await Promise.all(queued), input.map(() => true));
        t.controller.receive('STALE', { revision: 7, origin: 'remote' });
        await tick();
        assert.deepEqual(t.writes, []);

        t.controller.beginPaste(t.event(), 'ctrl-v'); t.paste('NEXT');
        assert.deepEqual(t.requests('commit').map(m => m.id), [id, id + 1]);
        assert.equal(Buffer.from(t.requests('chunk').at(-1).data, 'base64').toString(), 'NEXT');
        t.controller.message('paste_ack', { id: id + 1, status: 'applied', revision: 8 });
        await tick();
        assert.deepEqual(t.sent.slice(before).filter(m => !m.startsWith('paste,')), input);
        assert.deepEqual(t.requests('cancel'), []);
        assert.deepEqual(t.errors, []);
    } finally { t.controller.destroy(); }
});

test('touch paste shares Ctrl+V ordering, chunking and limits and alone reports unread', async () => {
    const t = setup();
    try {
        const text = '一\n😄'.repeat(25600);
        t.controller.message('clipboard_caps', { version: 1, enabled: true, max_bytes: 204800, chunk_bytes: 4096 });
        assert(t.controller.pasteText(text));
        const [start] = t.requests('start');
        assert.deepEqual(start, { type: 'start', id: 1, target: 3, shortcut: 'ctrl-v', size: 204800 });
        const chunks = t.requests('chunk').map(c => Buffer.from(c.data, 'base64'));
        assert.equal(chunks.length, 50);
        assert.deepEqual(Buffer.concat(chunks), Buffer.from(text));
        assert.equal(t.overlay.readOnly, true);
        const key = t.controller.sendInput('kd,97');
        t.paste('native');
        assert(!t.sent.includes('kd,97'));
        assert.equal(t.requests('start').length, 1);
        t.controller.message('paste_ack', { id: start.id, status: 'unread', revision: 1 });
        assert.equal(await key, true);
        assert.equal(t.requests('start').length, 2);
        t.controller.message('paste_ack', { id: 2, status: 'unread', revision: 2 });
        await tick();
        assert.deepEqual(t.errors, ['unread']);
        assert(!t.controller.pasteText(text + '!'));
        assert.deepEqual(t.errors, ['unread', 'limit']);
        assert.equal(t.requests('start').length, 2);
        assert(t.controller.pasteText('OK'));
        t.ack(); await tick();
        assert.deepEqual(t.requests('cancel'), []);
    } finally { t.controller.destroy(); }
});

test('touch paste waits for the current remote copy and reuses it after a failed local write', async () => {
    const t = setup({ write: async () => { throw Error(); } });
    try {
        t.controller.noteCopy();
        assert(t.controller.preparePaste().remote);
        t.controller.pasteText('stale');
        assert.equal(t.requests('start').length, 0);
        t.controller.receive('remote', { origin: 'remote', revision: 1 });
        await tick();
        t.ack(); await tick();
        assert(t.controller.preparePaste().remote);
        t.controller.pasteText('');
        t.ack(); await tick();
        assert.deepEqual(t.requests('chunk').map(c => Buffer.from(c.data, 'base64').toString()), ['remote', 'remote']);
        assert.deepEqual(t.errors, []);
    } finally { t.controller.destroy(); }
});

test('touch paste follows the same window key across a reconnect, using its current numeric ID', async () => {
    let win = { id: 0, key: 'first' };
    const t = setup({ getPasteWindow: () => win });
    try {
        const target = t.controller.preparePaste();
        t.focus(t.assist);
        t.controller.suspend();
        t.focus(t.overlay);
        assert(t.controller.pasteText('ok', target));
        assert.equal(t.requests('start')[0].target, 0);
        t.ack(); await tick();
        win = { id: 0, key: 'replacement' };
        assert(!t.controller.pasteText('stale', target));
        const next = t.controller.preparePaste();
        t.setActive(false);
        assert(!t.controller.pasteText('inactive', next));
        t.setActive(true);
        t.controller.disconnected();
        assert.equal(t.controller.pasteError(next), 'disconnected');
        t.controller.connected();
        assert.equal(t.controller.pasteError(next), 'disconnected', 'wait for clipboard negotiation');
        t.controller.message('clipboard_caps', { version: 1, enabled: true, max_bytes: 1024, chunk_bytes: 1024 });
        win = { id: 4, key: 'replacement' };
        assert(t.controller.pasteText('back', next));
        t.ack(); await tick();
        win = null;
        assert(!t.controller.pasteText('gone', next));
        assert(!t.controller.preparePaste());
        assert.deepEqual(t.errors, ['window_changed', 'disconnected', 'window_changed', 'no_app']);
        assert.deepEqual(t.requests('start').map(start => start.target), [0, 4]);
    } finally { t.controller.destroy(); }
});

test('a replacement clipboard controller can resolve a stable window but cannot reuse a legacy ID', async () => {
    let win = { id: 0, key: 'same' };
    const first = setup({ getPasteWindow: () => win });
    const stable = first.controller.preparePaste();
    win = { id: 0, appId: 'browser' };
    const legacy = first.controller.preparePaste();
    first.controller.destroy();
    const t = setup({ getPasteWindow: () => win });
    try {
        assert(!t.controller.pasteText('unsafe', legacy));
        assert(!t.controller.pasteText('missing key', stable));
        win = { id: 2, key: 'same' };
        assert(t.controller.pasteText('recovered', stable));
        t.ack(); await tick();
        assert.deepEqual(first.requests('start'), []);
        assert.deepEqual(t.requests('start').map(start => start.target), [2]);
        assert.deepEqual(t.errors, ['window_changed', 'window_changed']);
    } finally { t.controller.destroy(); }
});

test('applied hints use the input state at send time and never apply to Ctrl+V', async () => {
    let textEnabled;
    const t = setup({ getPasteWindow: () => ({ id: 3, key: 'same', textEnabled }) });
    try {
        for (const enabled of [undefined, true, false]) {
            textEnabled = !enabled;
            const target = t.controller.preparePaste();
            textEnabled = enabled;
            assert(t.controller.pasteText('from tool', target));
            textEnabled = !enabled;
            t.ack(); await tick();
            assert.deepEqual(t.errors, enabled === false ? ['no_field'] : []);
        }
        textEnabled = false;
        t.controller.beginPaste(t.event(), 'ctrl-v'); t.paste('keyboard');
        t.ack(); await tick();
        assert(t.controller.pasteText('not read'));
        t.controller.message('paste_ack', { id: t.requests('commit').at(-1).id, status: 'unread' });
        await tick();
        assert.deepEqual(t.errors, ['no_field', 'unread']);
    } finally { t.controller.destroy(); }
});

test('touch paste preflight reports sync off, unsupported and disconnected before any transfer', () => {
    const t = setup();
    try {
        t.controller.message('clipboard_caps', { version: 1, enabled: false, max_bytes: 1024, chunk_bytes: 1024 });
        assert(!t.controller.pasteText('off'));
        assert.equal(t.controller.beginPaste(t.event(), 'ctrl-v'), false);
        t.controller.connected();
        assert(!t.controller.preparePaste());
        t.rtc._send_channel.readyState = 'closed';
        assert(!t.controller.preparePaste());
        assert.deepEqual(t.errors, ['sync_off', 'unsupported', 'disconnected']);
        assert.equal(t.requests('start').length, 0);
    } finally { t.controller.destroy(); }
});

test('repeats cannot fill the paste queue or displace real presses and releases', async () => {
    const t = setup();
    try {
        t.controller.beginPaste(t.event(), 'ctrl-v'); t.paste('PASTE');
        t.controller.sendInput('kd,97');
        for (let n = 0; n < 600; n++) assert.equal(t.controller.sendInput('krep,97,' + n), false);
        t.controller.sendInput('ku,97');
        t.ack(); await tick();
        assert.deepEqual(t.sent.slice(-2), ['kd,97', 'ku,97']);
        assert.deepEqual(t.errors, []);
    } finally { t.controller.destroy(); }
});

test('queued text reports actual send or cancellation without losing paste ordering', async () => {
    const t = setup();
    try {
        t.controller.beginPaste(t.event(), 'ctrl-v'); t.paste('PASTE');
        let delivered = null;
        const queued = t.controller.sendInput('ti,{"type":"commit","id":1}');
        queued.then(result => { delivered = result; });
        await tick(); assert.equal(delivered, null);
        t.ack(); await tick(); assert.equal(delivered, true);
        assert.equal(t.sent.at(-1), 'ti,{"type":"commit","id":1}');
        t.controller.beginPaste(t.event(), 'ctrl-v'); t.paste('SECOND');
        const cancelled = t.controller.sendInput('ti,{"type":"commit","id":2}');
        t.controller.cancel(); assert.equal(await cancelled, false);
        assert.equal(t.sent.includes('ti,{"type":"commit","id":2}'), false);
    } finally { t.controller.destroy(); }
});

test('scroll held behind a paste stays ordered and is discarded after its target changes', async () => {
    const t=setup();
    try {
        let current=true;
        t.controller.beginPaste(t.event(),'ctrl-v');t.paste('PASTE');
        const first=t.controller.sendInput('i,1,w2,0,120',()=>current);
        assert(!t.sent.includes('i,1,w2,0,120'));
        t.ack();await tick();assert.equal(await first,true);
        assert.equal(t.sent.at(-1),'i,1,w2,0,120');
        t.controller.beginPaste(t.event(),'ctrl-v');t.paste('SECOND');
        const stale=t.controller.sendInput('i,1,w2,0,240',()=>current);
        const key=t.controller.sendInput('ku,65507');
        current=false;t.ack();await tick();
        assert.equal(await stale,false);assert.equal(await key,true);
        assert(!t.sent.includes('i,1,w2,0,240'));
        assert.equal(t.sent.at(-1),'ku,65507');
    } finally {t.controller.destroy()}
});

test('local rename and native form inputs are left alone', () => {
    const t = setup();
    try {
        const local = { closest: () => ({}) };
        assert.equal(t.paste('LOCAL', local).defaultPrevented, undefined);
        assert.equal(t.requests('start').length, 0);
    } finally { t.controller.destroy(); }
});

test('empty text executes once; nontext data does not paste the old selection', async () => {
    const t = setup();
    try {
        t.paste(''); assert.equal(t.requests('start')[0].size, 0);
        t.ack(); await tick();
        t.paste('', t.overlay, ['image/png']);
        assert.equal(t.requests('start').length, 1);
        assert.deepEqual(t.errors, ['text_required']);
    } finally { t.controller.destroy(); }
});

test('unicode large text is split by bytes and only committed when complete', async () => {
    const t = setup();
    try {
        const text = '中文😀\n'.repeat(5000);
        t.paste(text);
        const bytes = Buffer.concat(t.requests('chunk').map(c => Buffer.from(c.data, 'base64')));
        assert.equal(bytes.toString(), text);
        assert(t.requests('chunk').length > 1);
        assert.equal(t.requests().at(-1).type, 'commit');
        t.ack(); await tick();
    } finally { t.controller.destroy(); }
});

test('disconnect cancels buffered input and late acknowledgement cannot replay it', async () => {
    const t = setup();
    try {
        t.paste('A'); t.controller.sendInput('kd,120');
        t.controller.disconnected();
        t.ack(); await tick();
        assert.equal(t.sent.includes('kd,120'), false);
        t.controller.connected();
        assert.equal(t.controller.beginPaste(t.event(), 'ctrl-v'), true);
        assert.equal(t.errors.at(-1), 'unsupported');
    } finally { t.controller.destroy(); }
});

test('browser echoes, stale revisions and inactive views never overwrite local clipboard', async () => {
    const t = setup();
    try {
        t.controller.receive('ECHO', { revision: 1, origin: 'browser' });
        t.controller.receive('OLD', { revision: 1, origin: 'remote' });
        t.controller.receive('NEW', { revision: 2, origin: 'remote' });
        await tick(); assert.deepEqual(t.writes, ['NEW']);
        t.setActive(false);
        t.controller.receive('HIDDEN', { revision: 3, origin: 'remote' });
        await tick(); assert.deepEqual(t.writes, ['NEW']);
    } finally { t.controller.destroy(); }
});

test('shortcut variants, key repeat and explicit disabled mode', () => {
    const t = setup();
    try {
        assert.equal(pasteShortcut({code:'KeyV',metaKey:true}), 'ctrl-v');
        assert.equal(pasteShortcut({code:'KeyV',ctrlKey:true,shiftKey:true}), 'ctrl-shift-v');
        assert.equal(pasteShortcut({code:'Insert',shiftKey:true}), 'shift-insert');
        assert.equal(pasteShortcut({code:'KeyV',ctrlKey:true,altKey:true}), null);
        const repeat = { ...t.event(), repeat: true };
        t.controller.beginPaste(repeat, 'ctrl-v'); assert(repeat.defaultPrevented);
        assert(t.overlay.readOnly);
        t.controller.message('clipboard_caps', {version:1,enabled:false,max_bytes:1,chunk_bytes:1});
        assert.equal(t.controller.beginPaste(t.event(), 'ctrl-v'), false);
        assert.equal(t.paste('A').defaultPrevented, undefined);
    } finally { t.controller.destroy(); }
    assert.equal(t.listeners.size, 0);
});

test('immediate remote copy then paste waits for that copy instead of stale browser text', async () => {
    const t = setup();
    try {
        t.controller.noteCopy();
        t.controller.sendInput('kd,99');
        t.controller.beginPaste(t.event(), 'ctrl-v');
        t.paste('STALE_LOCAL');
        assert.equal(t.requests('start').length, 0);
        t.controller.receive('REMOTE_NEW', {revision:1,origin:'remote'});
        await tick();
        assert.equal(Buffer.from(t.requests('chunk')[0].data,'base64').toString(), 'REMOTE_NEW');
        t.ack(); await tick();
        assert.deepEqual(t.errors, []);
    } finally { t.controller.destroy(); }
});

test('copy queued after a paste cannot consume an earlier selection notification', async () => {
    const t = setup();
    try {
        t.paste('FIRST');
        t.controller.noteCopy(); t.controller.sendInput('kd,99');
        t.controller.beginPaste(t.event(),'ctrl-v'); t.paste('STALE');
        t.controller.receive('UNRELATED', {revision:1,origin:'remote'});
        t.ack(); await tick();
        assert.equal(t.requests('commit').length, 1);
        t.controller.receive('COPIED', {revision:2,origin:'remote'});
        await tick(); t.ack(); await tick();
        assert.equal(Buffer.from(t.requests('chunk').at(-1).data,'base64').toString(), 'COPIED');
    } finally { t.controller.destroy(); }
});

test('lost acknowledgement times out without retry and cleanup tolerates a closed channel', async context => {
    context.mock.timers.enable({apis:['setTimeout']});
    const t = setup();
    try {
        t.paste('ONCE');
        context.mock.timers.tick(30001); await tick();
        assert.deepEqual(t.errors, ['timeout']);
        assert.equal(t.requests('commit').length, 1);
        assert.equal(t.requests('cancel').length, 1);
        t.rtc._send_channel.readyState = 'closed';
        t.controller.disconnected();
        assert.doesNotThrow(() => t.controller.sendInput('kr'));
    } finally { t.controller.destroy(); context.mock.timers.reset(); }
});

test('moving focus to a local editor cancels the pending remote paste', async () => {
    const t = setup();
    try {
        t.controller.beginPaste(t.event(),'ctrl-v');
        t.controller.sendInput('ku,65507');
        t.listeners.get('focusin')({target:{closest:()=>({})}});
        assert(t.overlay.readOnly);
        assert.equal(t.requests('start').length,0);
        assert.equal(t.sent.at(-1),'kr');
        assert.equal(t.paste('LOCAL',{closest:()=>({})}).defaultPrevented,undefined);
        await tick(); assert.deepEqual(t.errors,[]);
    } finally { t.controller.destroy(); }
});

test('reconnect clears clipboard chunks and ignores callbacks from old channels and peers', () => {
    const uplinkSource = readFileSync(new URL('../web/ivnc/lib/uplink.js', import.meta.url), 'utf8')
        .replace(/^export /gm, '');
    const rtcSource = readFileSync(new URL('../web/ivnc/lib/webrtc.js', import.meta.url), 'utf8')
        .replace(/^import .*;\s*$/gm, '').replace('export class WebRTCDemo', 'class WebRTCDemo');
    class Peer {
        signalingState = 'have-local-offer';
        addTransceiver() {}
        createDataChannel(label) { return { label, readyState: 'open', close() { this.readyState = 'closed'; } }; }
        close() { this.connectionState = 'closed'; }
    }
    const ctx = { RTCPeerConnection: Peer, setTimeout, clearTimeout, performance,
        createVideoPlayback: () => ({reset() {}, connection() {}}),
        base64ToString: text => Buffer.from(text, 'base64').toString() };
    vm.createContext(ctx);
    vm.runInContext(uplinkSource, ctx);
    vm.runInContext(rtcSource + '\nglobalThis.RtcClass = WebRTCDemo;', ctx);
    const calls = [];
    const rtc = new ctx.RtcClass({ connect() { calls.push('connect'); }, disconnect() { calls.push('disconnect'); } }, {}, 1);
    let opens = 0, closes = 0;
    const errors = [], messages = [], contents = [], states = [];
    rtc.ondatachannelopen = () => opens++;
    rtc.ondatachannelclose = () => closes++;
    rtc.onerror = error => errors.push(error);
    rtc.onclipboardmessage = (type, data) => messages.push([type, data.id]);
    rtc.onclipboardcontent = (text, metadata) => contents.push([text, metadata.revision]);
    rtc._handleConnectionStateChange = state => states.push(state);
    rtc.connect();
    const oldPeer = rtc.peerConnection, oldChannel = rtc._send_channel;
    oldChannel.onopen();
    rtc.createAuxDataChannel();
    const oldAux = rtc._aux_channel;
    oldChannel.onmessage({ target: oldChannel, data: 'clipboard_start,{"revision":1}' });
    oldChannel.onmessage({ target: oldChannel, data: 'clipboard_data,T0xE' });
    oldChannel.onmessage({ target: oldChannel, data: 'network,{"input_ms":50}' });
    assert.equal(rtc.inputStamp.offset, 50 - rtc.inputStamp.arrived);
    rtc.reset();
    assert.deepEqual(calls, ['connect', 'disconnect', 'connect']);
    assert.equal(rtc.inputStamp, null);
    assert.equal(closes, 1);
    assert.equal(rtc.clipboardcontent.length, 0);
    assert.equal(rtc._clipboardMetadata, null);
    const channel = rtc._send_channel;
    channel.onopen();
    oldChannel.onmessage({ target: oldChannel, data: 'network,{"input_ms":5000}' });
    assert.equal(rtc.inputStamp, null);
    channel.onmessage({ target: channel, data: 'input_capabilities,{"input_ms":1}' });
    assert.equal(rtc.inputStamp.offset, 1 - rtc.inputStamp.arrived);
    rtc.createAuxDataChannel();
    const auxiliary = rtc._aux_channel;
    oldChannel.onclose(); oldChannel.onerror(); oldChannel.onopen();
    oldAux.onclose(); oldAux.onerror(Error('late')); oldAux.onopen();
    oldPeer.onconnectionstatechange();
    oldPeer.ondatachannel({ target: oldPeer, channel: oldChannel });
    oldChannel.onmessage({ target: oldChannel, data: 'paste_ack,{"id":1,"status":"applied"}' });
    channel.onmessage({ target: channel, data: 'paste_ack,{"id":2,"status":"applied"}' });
    channel.onmessage({ target: channel, data: 'clipboard_start,{"revision":2}' });
    oldChannel.onmessage({ target: oldChannel, data: 'clipboard_data,T0xE' });
    channel.onmessage({ target: channel, data: 'clipboard_data,TkVX' });
    channel.onmessage({ target: channel, data: 'clipboard_finish' });
    assert.equal(rtc._send_channel, channel);
    assert.equal(rtc._aux_channel, auxiliary);
    assert.equal(opens, 2); assert.equal(closes, 1);
    assert.deepEqual(errors, []); assert.deepEqual(states, []);
    assert.deepEqual(messages, [['paste_ack', 2]]);
    assert.deepEqual(contents, [['NEW', 2]]);
});

test('asynchronous PNG capture keeps later input and the next paste in gesture order', async () => {
    const t = setup(); let finish;
    try {
        t.controller.message('clipboard_caps', {version:1,enabled:true,max_bytes:16777216,chunk_bytes:12288,mime_types:['text/plain','text/html','image/png']});
        const png = Uint8Array.from([137,80,78,71,13,10,26,10]);
        t.controller.beginPaste(t.event(), 'ctrl-v');
        const capture = t.listeners.get('paste')({...t.event(),clipboardData:{types:['Files'],items:[{kind:'file',type:'image/png',getAsFile:()=>({size:png.length,arrayBuffer:()=>new Promise(resolve=>{finish=resolve})})}]}});
        t.controller.sendInput('ku,65507'); t.paste('NEXT');
        assert.equal(t.requests('start').length,0);
        assert(!t.sent.includes('ku,65507'));
        finish(png.buffer); await capture; await tick();
        assert.deepEqual(t.requests('start')[0].formats,[{mime:'image/png',size:8}]);
        assert.deepEqual([...Buffer.from(t.requests('chunk')[0].data,'base64')],[...png]);
        t.ack(); await tick();
        assert.equal(t.requests('start').length,2);
        assert(t.sent.indexOf('ku,65507')<t.sent.findIndex(m=>m.startsWith('paste,')&&JSON.parse(m.slice(6)).type==='start'&&JSON.parse(m.slice(6)).id===2));
        assert.equal(Buffer.from(t.requests('chunk')[1].data,'base64').toString(),'NEXT');
        t.ack(); await tick(); assert.deepEqual(t.errors,[]);
    } finally { t.controller.destroy(); }
});

test('MIME clipboard decoding rejects duplicate formats, mismatched lengths and oversized chunk streams', () => {
    const rtcSource = readFileSync(new URL('../web/ivnc/lib/webrtc.js', import.meta.url), 'utf8')
        .replace(/^import .*;\s*$/gm, '').replace('export class WebRTCDemo', 'class WebRTCDemo');
    const ctx = {atob,Uint8Array};
    vm.createContext(ctx);vm.runInContext(rtcSource+'\nglobalThis.RtcClass=WebRTCDemo;',ctx);
    const records=[],errors=[];
    const rtc=Object.assign(Object.create(ctx.RtcClass.prototype),{clipboardcontent:[],_clipboardEncodedLength:0,
        _setDebug:m=>errors.push(m),onclipboardformats:(r,m)=>records.push({r,m})});
    const send=data=>rtc._onPeerDataChannelMessage({data});
    const start=formats=>send('clipboard_start,'+JSON.stringify({formats,revision:1,origin:'remote'}));
    start([{mime:'text/plain',size:1},{mime:'text/html',size:8}]);
    send('clipboard_data,'+btoa('A<b>A</b>'));send('clipboard_finish');
    assert.equal(records.length,1);assert.equal(new TextDecoder().decode(records[0].r[1].data),'<b>A</b>');
    for(const formats of [[{mime:'text/plain',size:1},{mime:'text/plain',size:0}],[{mime:'text/plain',size:2}],[{mime:'text/uri-list',size:1}]]){
        start(formats);send('clipboard_data,QQ==');send('clipboard_finish');
    }
    start([{mime:'text/plain',size:1}]);
    send('clipboard_data,'+'A'.repeat(Math.ceil(16777216/3)*4+4));
    assert.equal(rtc.clipboardcontent.length,0,'overflow must be discarded before joining/decoding');
    send('clipboard_finish');
    assert.equal(records.length,1);assert.equal(errors.length,4);
    start([{mime:'text/plain',size:1}]);send('clipboard_data,QQ==');send('clipboard_finish');
    assert.equal(records.length,2,'a rejected transfer must not poison the next revision');
});

const deniedWrite = async () => { throw new DOMException('Write denied', 'NotAllowedError'); };
const receiveCopy = (t, text = 'REMOTE', revision = 1) => t.controller.receive(text, {revision, origin:'remote'});

function enableLegacy(t, options = {}) {
    const legacy = { calls: [], writes: [], result: true, dispatch: true, ...options };
    navigator.userActivation = { isActive: options.activation ?? true };
    document.execCommand = command => {
        legacy.calls.push(command);
        if (legacy.error) throw legacy.error;
        if (legacy.dispatch) {
            const data = new Map();
            const event = { target: document.activeElement,
                clipboardData: legacy.noData ? null : { setData: (type, value) => {
                    if (legacy.dataError) throw legacy.dataError;
                    data.set(type, value);
                } },
                preventDefault() { this.defaultPrevented = true; },
                stopImmediatePropagation() { this.stopped = true; } };
            t.captureListeners.get('copy')?.(event);
            if (!event.stopped) t.listeners.get('copy')?.(event);
            if (legacy.result && event.defaultPrevented) legacy.writes.push(Object.fromEntries(data));
        }
        return legacy.result;
    };
    return legacy;
}

test('HTTP and missing APIs offer manual copy without trying an unavailable API', async () => {
    for (const mode of ['http', 'missing']) {
        const t = setup({secure: mode !== 'http'});
        try {
            if (mode === 'missing') delete navigator.clipboard;
            receiveCopy(t); await tick();
            assert.equal(t.state().reason, mode === 'http' ? 'copy_insecure' : 'copy_unsupported');
            assert.equal(t.state().canRetry, false);
            assert.deepEqual(t.writes, []); assert.deepEqual(t.errors, []);
            t.focus(t.assist);
            assert.equal(t.controller.copySnapshot().text, 'REMOTE');
            assert.equal(t.controller.retryCopy(), false);
        } finally { t.controller.destroy(); }
    }
});

test('HTTP legacy copy uses the latest complete plaintext without moving focus or cancelling queued input', async () => {
    const t = setup({secure:false}), legacy = enableLegacy(t);
    try {
        t.controller.noteCopy(); t.controller.beginPaste(t.event(), 'ctrl-v'); t.paste('STALE_LOCAL');
        receiveCopy(t, 'NEW_REMOTE'); await tick();
        assert.deepEqual(legacy.writes, [{'text/plain':'NEW_REMOTE'}]);
        assert.equal(document.activeElement, t.overlay);
        assert.equal(Buffer.from(t.requests('chunk')[0].data, 'base64').toString(), 'NEW_REMOTE');
        assert.equal(t.requests('cancel').length, 0);
        assert.equal(t.captureListeners.size, 0);
        assert.equal(t.state(), null); assert.deepEqual(t.writes, []);
        t.ack(); await tick(); assert.deepEqual(t.errors, []);
    } finally { t.controller.destroy(); }
});

test('legacy automatic writes require current activation; explicit retry writes synchronously', async () => {
    for (const activation of [false, undefined]) {
        const t = setup({secure:false}), legacy = enableLegacy(t, {activation:false});
        try {
            if (activation === undefined) delete navigator.userActivation;
            receiveCopy(t); await tick();
            assert.equal(t.state().reason, 'copy_gesture'); assert.equal(t.state().canRetry, true);
            assert.deepEqual(legacy.calls, []);
            t.focus(t.assist); const sent = [...t.sent];
            assert(t.controller.retryCopy());
            assert.deepEqual(legacy.writes, [{'text/plain':'REMOTE'}], 'no deferred command loses the click gesture');
            assert.deepEqual(t.sent, sent, 'retry must not resend copy/cut to the application');
            assert.equal(t.controller.retryCopy(), false);
            await tick(); assert.equal(t.state().status, 'copied');
            assert.equal(t.captureListeners.size, 0);
        } finally { t.controller.destroy(); }
    }
});

test('legacy failure or missing copy event retains a retryable manual snapshot and removes its listener', async () => {
    for (const options of [{result:false}, {dispatch:false}, {noData:true}, {dataError:new Error('Cannot supply data')}, {error:new Error('Command failed')}]) {
        const t = setup({secure:false}); enableLegacy(t, options);
        try {
            receiveCopy(t); await tick();
            assert.equal(t.state().status, 'ready');
            assert.equal(t.state().canRetry, true); assert.equal(t.state().canManual, true);
            assert.equal(t.state().reason, options.error || options.dataError ? 'copy_failed' : 'copy_blocked');
            assert.equal(t.controller.copySnapshot().text, 'REMOTE');
            assert.equal(t.captureListeners.size, 0);
            assert.deepEqual(t.errors, []);
        } finally { t.controller.destroy(); }
    }
});

test('late modern permission results preserve the HTTP click prompt without replaying writes', async () => {
    let resolvePermission, onChange;
    const t = setup({secure:false,permissions:{query:()=>new Promise(resolve=>{resolvePermission=resolve})}});
    const legacy = enableLegacy(t, {activation:false});
    try {
        receiveCopy(t); await tick(); assert.equal(t.state().reason, 'copy_gesture');
        const status = {state:'denied',addEventListener:(type,fn)=>{onChange=fn}};
        resolvePermission(status); await tick(); assert.equal(t.state().reason, 'copy_gesture');
        status.state='granted'; onChange(); await tick();
        assert.equal(t.state().reason, 'copy_gesture'); assert.equal(t.state().canRetry, true);
        assert.deepEqual(legacy.calls, []);
        t.focus(t.assist); assert(t.controller.retryCopy()); await tick();
        assert.deepEqual(legacy.writes, [{'text/plain':'REMOTE'}]);
    } finally { t.controller.destroy(); }
});

test('legacy coalesces copies, preserves empty and Unicode text, and invalidates cancelled writes', async () => {
    const t = setup({secure:false}), legacy = enableLegacy(t);
    try {
        receiveCopy(t, 'OLD', 1); receiveCopy(t, '中文😀\n', 2); await tick();
        receiveCopy(t, '', 3); await tick();
        assert.deepEqual(legacy.writes, [{'text/plain':'中文😀\n'}, {'text/plain':''}]);
        receiveCopy(t, 'CANCELLED', 4); t.controller.suspend(); await tick();
        assert.equal(legacy.calls.length, 2);
        assert.equal(t.controller.copySnapshot().text, 'CANCELLED');
        t.focus({closest:selector=>selector.includes('.allow-native-input') ? {} : null});
        receiveCopy(t, 'WHILE_EDITING', 5); await tick();
        assert.equal(legacy.calls.length, 2); assert.equal(t.state(), null);
    } finally { t.controller.destroy(); }
});

test('legacy supports a missing modern API and text fallback from MIME offers, but never pure images', async () => {
    for (const secure of [false, true]) {
        const t = setup({secure}), legacy = enableLegacy(t);
        try {
            delete navigator.clipboard;
            t.controller.receiveFormats([
                {mime:'text/plain',data:new TextEncoder().encode('PLAIN')},
                {mime:'text/html',data:new TextEncoder().encode('<b>PLAIN</b>')}
            ], {revision:1,origin:'remote'});
            await tick(); assert.deepEqual(legacy.writes, [{'text/plain':'PLAIN'}]);
            t.controller.receiveFormats([{mime:'image/png',data:new Uint8Array([137,80,78,71])}], {revision:2,origin:'remote'});
            await tick(); assert.equal(legacy.calls.length, 1);
            assert.equal(t.state().canRetry, false); assert.equal(t.state().canManual, false);
        } finally { t.controller.destroy(); }
    }
});

test('modern permission/policy failures never trigger legacy writes', async () => {
    for (const mode of ['permission', 'policy', 'http-policy', 'missing-policy', 'rejected']) {
        const status = {state:'denied'};
        const t = setup({secure:mode !== 'http-policy', permissions:mode === 'permission' ? {query:async()=>status} : undefined,
            write:mode === 'rejected' ? deniedWrite : undefined});
        const legacy = enableLegacy(t);
        try {
            if (mode.endsWith('policy')) document.featurePolicy = {features:()=>['clipboard-write'],allowsFeature:()=>false};
            if (mode === 'missing-policy') delete navigator.clipboard;
            await tick(); receiveCopy(t); await tick();
            assert.equal(t.state().reason, mode.endsWith('policy') ? 'copy_policy' : {permission:'copy_permission',rejected:'copy_blocked'}[mode]);
            assert.deepEqual(legacy.calls, []);
        } finally { t.controller.destroy(); }
    }
});

test('unsupported permission queries and ambiguous write rejection are not labelled permission denial', async () => {
    for (const query of [() => { throw Error('Unsupported permission'); }, async () => { throw Error('Unsupported permission'); }]) {
        const t = setup({permissions:{query}, write:deniedWrite});
        try {
            receiveCopy(t); await tick();
            assert.equal(t.state().reason, 'copy_blocked'); assert.equal(t.state().canRetry, true);
            assert.equal(t.diagnostics[0].error, 'NotAllowedError');
            assert.equal(JSON.stringify(t.diagnostics).includes('REMOTE'), false);
        } finally { t.controller.destroy(); }
    }
});

test('confirmed permission denial is distinguished and permission changes do not replay writes', async () => {
    const handlers = new Map();
    const status = {state:'denied', addEventListener:(n,f)=>handlers.set(n,f), removeEventListener:n=>handlers.delete(n)};
    const t = setup({permissions:{query:async () => status}});
    try {
        await tick(); receiveCopy(t); await tick();
        assert.equal(t.state().reason, 'copy_permission'); assert.deepEqual(t.writes, []);
        status.state = 'granted'; handlers.get('change')(); await tick();
        assert.equal(t.state().reason, 'copy_blocked'); assert.deepEqual(t.writes, []);
        t.focus(t.assist); assert.equal(t.controller.retryCopy(), true);
        assert.deepEqual(t.writes, ['REMOTE'], 'API is invoked inside the click call stack');
        await tick(); assert.equal(t.state().status, 'copied');
    } finally { t.controller.destroy(); }
    assert.equal(handlers.size, 0);
});

test('only a recognized forbidden policy is reported as a policy restriction', async () => {
    for (const known of [true, false]) {
        const t = setup();
        try {
            document.featurePolicy = {features:() => known ? ['clipboard-write'] : [], allowsFeature:() => false};
            receiveCopy(t); await tick();
            if (known) { assert.equal(t.state().reason, 'copy_policy'); assert.deepEqual(t.writes, []); }
            else assert.deepEqual(t.writes, ['REMOTE']);
        } finally { t.controller.destroy(); }
    }
});

test('retry uses the captured text synchronously, without resending remote copy or cut', async () => {
    const t = setup({write:deniedWrite});
    try {
        t.controller.noteCopy(); t.controller.sendInput('kd,120'); receiveCopy(t); await tick();
        t.focus(t.assist);
        const before = [...t.sent];
        navigator.clipboard.writeText = text => {t.writes.push(text); return Promise.resolve();};
        assert(t.controller.retryCopy()); assert.deepEqual(t.writes, ['REMOTE']);
        assert.deepEqual(t.sent, before);
        assert.equal(t.controller.retryCopy(), false);
        await tick(); assert.equal(t.state().status, 'copied');
        assert.equal(t.controller.copySnapshot(), null);
    } finally { t.controller.destroy(); }
});

test('failed local write still permits immediate remote copy/paste with the current text', async () => {
    const t = setup({write:deniedWrite});
    try {
        t.controller.noteCopy(); t.controller.beginPaste(t.event(), 'ctrl-v'); t.paste('OLD_LOCAL');
        receiveCopy(t, 'NEW_REMOTE'); await tick();
        assert.equal(Buffer.from(t.requests('chunk')[0].data,'base64').toString(), 'NEW_REMOTE');
        t.ack(); await tick(); assert.deepEqual(t.errors, []);
        assert.equal(t.state().reason, 'copy_blocked');
    } finally { t.controller.destroy(); }
});

test('menu copies have a same-context fallback; external copy after blur always wins', async () => {
    const t = setup({write:deniedWrite});
    try {
        receiveCopy(t, 'MENU_REMOTE'); await tick();
        t.paste('OLD_LOCAL'); await tick();
        assert.equal(Buffer.from(t.requests('chunk')[0].data,'base64').toString(), 'MENU_REMOTE');
        t.ack(); await tick();
        t.controller.suspend();
        assert.equal(t.controller.copySnapshot().text, 'MENU_REMOTE', 'manual offer can survive window blur');
        t.paste('EXTERNAL_NEW'); await tick();
        assert.equal(Buffer.from(t.requests('chunk').at(-1).data,'base64').toString(), 'EXTERNAL_NEW');
        assert.equal(t.state(), null);
        t.ack(); await tick();
    } finally { t.controller.destroy(); }
});

test('assist focus preserves the offer, other local editors clear it and cannot receive automatic writes', async () => {
    const t = setup({write:deniedWrite});
    try {
        receiveCopy(t); await tick(); t.focus(t.assist);
        receiveCopy(t, 'UNRELATED', 2); await tick();
        assert.equal(t.controller.copySnapshot().text, 'REMOTE', 'manual text stays stable');
        t.focus({closest:selector=>selector.includes('.allow-native-input') ? {} : null});
        assert.equal(t.state(), null);
        receiveCopy(t, 'WHILE_EDITING', 3); await tick();
        assert.equal(t.state(), null); assert.equal(t.diagnostics.length, 1);
    } finally { t.controller.destroy(); }
});

test('writes serialize and old completion cannot clear a newer manual offer', async () => {
    const pending = [];
    const t = setup({write:text=>new Promise((resolve,reject)=>pending.push({text,resolve,reject}))});
    try {
        receiveCopy(t, 'A', 1); await tick();
        receiveCopy(t, 'B', 2); receiveCopy(t, 'C', 3); await tick();
        assert.deepEqual(pending.map(p=>p.text), ['A']);
        pending[0].resolve(); await tick();
        assert.deepEqual(pending.map(p=>p.text), ['A','C']);
        pending[1].reject(new DOMException('Denied','NotAllowedError')); await tick();
        assert.equal(t.controller.copySnapshot().text, 'C');
        assert.equal(t.state().status, 'ready');
    } finally { t.controller.destroy(); }
});

test('view cancellation drops queued writes and ignores in-flight completion', async () => {
    let finish;
    const t = setup({write:text=>{t.writes.push(text);return new Promise(resolve=>{finish=resolve});}});
    try {
        receiveCopy(t, 'A', 1); await tick(); receiveCopy(t, 'B', 2);
        t.controller.cancel(); finish(); await tick();
        assert.deepEqual(t.writes, ['A']); assert.equal(t.state(), null);
        assert.equal(t.controller.copySnapshot(), null);
    } finally { t.controller.destroy(); }
});

test('new local paste invalidates an automatic copy that has not started', async () => {
    const t = setup();
    try {
        receiveCopy(t); t.controller.suspend(); t.paste('LOCAL_NEW'); await tick();
        assert.deepEqual(t.writes, []);
        assert.equal(Buffer.from(t.requests('chunk')[0].data,'base64').toString(), 'LOCAL_NEW');
        t.ack(); await tick();
    } finally { t.controller.destroy(); }
});

test('empty and Unicode text are preserved in the manual snapshot; oversized text is rejected', async () => {
    const t = setup({secure:false});
    try {
        receiveCopy(t, '', 1); await tick(); assert.equal(t.controller.copySnapshot().text, '');
        const large = '中文😀\n'.repeat(12000);
        receiveCopy(t, large, 2); await tick(); assert.equal(t.controller.copySnapshot().text, large);
        receiveCopy(t, 'x'.repeat(16*1024*1024+1), 3); await tick();
        assert.deepEqual(t.errors, ['limit']);
    } finally { t.controller.destroy(); }
});

test('copy timeout reports a remote failure only when a paste awaits it, not for a bare Ctrl+C interrupt', async context => {
    context.mock.timers.enable({apis:['setTimeout']});
    try {
        for (const pasteWaiting of [false, true]) {
            const t = setup();
            try {
                t.controller.noteCopy();
                if (pasteWaiting) t.paste('STALE');
                context.mock.timers.tick(30001); await tick();
                assert.deepEqual(t.errors, pasteWaiting ? ['remote_copy_timeout'] : []);
                assert.deepEqual(t.writes, []); assert.equal(t.requests('commit').length, 0);
            } finally { t.controller.destroy(); }
        }
    } finally { context.mock.timers.reset(); }
});

test('destroy ignores late permission resolution and late write rejection', async () => {
    let permissionResolve, writeReject;
    const t = setup({permissions:{query:()=>new Promise(resolve=>{permissionResolve=resolve})},
        write:()=>new Promise((_,reject)=>{writeReject=reject})});
    receiveCopy(t); await tick(); t.controller.destroy();
    const count = t.states.length;
    permissionResolve({addEventListener:()=>assert.fail('listener after destroy')});
    writeReject(new Error('Late failure')); await tick();
    assert.equal(t.states.length, count); assert.deepEqual(t.errors, []);
});

test('permission-dialog blur retains a manual offer but never resumes an automatic write', async () => {
    let rejectWrite;
    const t = setup({write:()=>new Promise((_,reject)=>{rejectWrite=reject})});
    try {
        receiveCopy(t); await tick(); t.controller.suspend();
        rejectWrite(new DOMException('Denied','NotAllowedError')); await tick();
        assert.equal(t.state().reason, 'copy_paused');
        assert.equal(t.controller.copySnapshot().text, 'REMOTE');
        assert.deepEqual(t.errors, []);
    } finally { t.controller.destroy(); }
});

test('disabling clipboard sync clears the offer and queued write', async () => {
    const t = setup();
    try {
        receiveCopy(t);
        t.controller.message('clipboard_caps',{version:1,enabled:false,max_bytes:16777216,chunk_bytes:12288});
        await tick(); assert.deepEqual(t.writes, []);
        assert.equal(t.state(), null); assert.equal(t.controller.retryCopy(), false);
        assert.equal(t.controller.beginPaste(t.event(),'ctrl-v'),false);
    } finally { t.controller.destroy(); }
});

test('an unknown clipboard API failure uses a neutral explanation', async () => {
    const t = setup({write:async()=>{throw new Error('OS failure');}});
    try {
        receiveCopy(t); await tick();
        assert.equal(t.state().reason, 'copy_failed');
        assert.equal(t.state().canRetry, true);
    } finally { t.controller.destroy(); }
});


const imageRecord = () => ({mime:'image/png', data:Uint8Array.from([137,80,78,71,13,10,26,10])});
function enableImages(t, { reject = false, supported = true } = {}) {
    globalThis.ClipboardItem = class {
        static supports(mime) { return mime !== 'image/png' || supported; }
        constructor(data) { this.data = data; }
    };
    navigator.clipboard.write = async items => {
        if (reject) throw new DOMException('Blocked', 'NotAllowedError');
        t.writes.push(Object.keys(items[0].data));
    };
}

test('PNG-only and mixed copies use one modern clipboard item and preserve MIME types', async () => {
    const t = setup(); enableImages(t);
    try {
        t.controller.receiveFormats([imageRecord()],{revision:1,origin:'remote'}); await tick();
        assert.deepEqual(t.writes,[['image/png']]); assert.equal(t.state(),null);
        t.controller.receiveFormats([imageRecord(),{mime:'text/plain',data:new TextEncoder().encode('label')}],{revision:2,origin:'remote'}); await tick();
        assert.deepEqual(t.writes.at(-1),['image/png','text/plain']);
    } finally { t.controller.destroy(); }
});

test('image write failure retains PNG for preview and retry without another remote shortcut', async () => {
    const t = setup(); enableImages(t,{reject:true});
    try {
        t.controller.receiveFormats([imageRecord()],{revision:1,origin:'remote'}); await tick();
        assert.equal(t.state().hasImage,true); assert.equal(t.state().canManual,false);
        assert.deepEqual(t.controller.imageSnapshot().data,imageRecord().data);
        enableImages(t);t.focus(t.assist);const sent=[...t.sent];
        assert.equal(t.controller.retryCopy(),true);await tick();
        assert.deepEqual(t.sent,sent);assert.equal(t.state().status,'copied');
        assert.equal(t.controller.imageSnapshot(),null);
    } finally { t.controller.destroy(); }
});

test('HTTP mixed PNG and text retains the image and reports that only text was copied', async () => {
    const t = setup({secure:false}), legacy = enableLegacy(t);
    try {
        t.controller.receiveFormats([imageRecord(),{mime:'text/plain',data:new TextEncoder().encode('label')}],{revision:1,origin:'remote'});await tick();
        assert.deepEqual(legacy.writes,[{'text/plain':'label'}]);assert.equal(t.state().reason,'copy_text_only');
        assert.equal(t.state().hasImage,true);assert.equal(t.state().textOnly,true);
        assert(t.controller.imageSnapshot());
    } finally { t.controller.destroy(); }
});

test('unsupported PNG representation offers a preview and preserves partial success', async () => {
    const t=setup();enableImages(t,{supported:false});
    try {
        t.controller.receiveFormats([imageRecord()],{revision:1,origin:'remote'});await tick();
        assert.equal(t.state().canRetry,false);assert(t.controller.imageSnapshot());assert.deepEqual(t.writes,[]);
        t.controller.receiveFormats([imageRecord(),{mime:'text/plain',data:new TextEncoder().encode('label')}],{revision:2,origin:'remote'});await tick();
        assert.equal(t.state().reason,'copy_text_only');assert.equal(t.state().textOnly,true);
    } finally { t.controller.destroy(); }
});

test('late image after window blur is retained for explicit copy and never automatically written', async () => {
    const t=setup();enableImages(t);
    try {
        t.controller.noteCopy();t.setFocused(false);t.controller.suspend();
        t.controller.message('clipboard_status',{revision:4,status:'receiving',image:true});
        t.controller.receiveFormats([imageRecord()],{revision:4,origin:'remote'});await tick();
        assert.deepEqual(t.writes,[]);assert.equal(t.state().reason,'copy_paused');
        assert.equal(t.controller.imageSnapshot(),null);
        t.setFocused(true);assert(t.controller.imageSnapshot());await tick();assert.deepEqual(t.writes,[]);
        t.focus(t.assist);assert.equal(t.controller.retryCopy(),true);await tick();assert.deepEqual(t.writes,[['image/png']]);
    } finally { t.controller.destroy(); }
});

test('menu image receiving before blur keeps only the in-progress result', async () => {
    const t=setup();enableImages(t);
    try {
        t.controller.message('clipboard_status',{revision:7,status:'receiving',image:true});
        assert.equal(t.state().status,'receiving');
        t.setFocused(false);t.controller.suspend();
        t.controller.receiveFormats([imageRecord()],{revision:7,origin:'remote'});await tick();
        assert.equal(t.state().reason,'copy_paused');assert.deepEqual(t.writes,[]);
        t.controller.receiveFormats([imageRecord()],{revision:8,origin:'remote'});await tick();
        t.setFocused(true);assert.equal(t.controller.imageSnapshot().id,t.state().id);
        assert.equal(t.state().reason,'copy_paused');
    } finally { t.controller.destroy(); }
});

test('view changes, native local copies and external paste invalidate late image intents', async () => {
    for (const action of ['view','copy','paste','disconnect']) {
        const t=setup();enableImages(t);
        try {
            t.controller.noteCopy();t.setFocused(false);t.controller.suspend();
            if(action==='view')t.controller.cancel();
            if(action==='copy')t.listeners.get('copy')({target:{closest:()=>({})}});
            if(action==='paste'){t.setFocused(true);t.paste('NEW_LOCAL');t.ack();await tick();t.setFocused(false);}
            if(action==='disconnect')t.controller.disconnected();
            t.controller.receiveFormats([imageRecord()],{revision:9,origin:'remote'});await tick();
            assert.equal(t.state(),null,action);assert.deepEqual(t.writes,[],action);
        } finally { t.controller.destroy(); }
    }
});

test('typed image transfer errors are visible without unusable retry controls', () => {
    for(const status of ['disabled','format','timeout','limit','image_limit','invalid_image','read_failed','busy']) {
        const t=setup();
        try {
            t.controller.message('clipboard_status',{revision:1,status:'receiving',image:true});
            t.controller.message('clipboard_status',{revision:1,status,image:true});
            assert.equal(t.state().reason,'copy_'+status);assert.equal(t.state().canRetry,false);assert.equal(t.state().canManual,false);
        } finally {t.controller.destroy();}
    }
});

test('disabled image sync with a text representation never reports a full copy success', async () => {
    const t=setup();
    try {
        t.controller.message('clipboard_status',{revision:2,status:'disabled',image:true});
        t.controller.receive('label',{revision:2,origin:'remote'});await tick();
        assert.deepEqual(t.writes,['label']);assert.equal(t.state().reason,'copy_disabled');
    } finally {t.controller.destroy();}
});

test('a menu image still receiving replaces old fallback and an immediate paste waits for its PNG', async () => {
    const t=setup({write:()=>Promise.reject(new DOMException('Blocked','NotAllowedError'))});enableImages(t);
    try {
        t.controller.receive('PREVIOUS_COPY',{revision:1,origin:'remote'});await tick();
        t.controller.message('clipboard_status',{revision:2,status:'receiving',image:true});
        t.controller.beginPaste(t.event(),'ctrl-v');t.paste('STALE_OS_COPY');await tick();
        assert.equal(t.requests('start').length,0);
        t.controller.receiveFormats([imageRecord()],{revision:2,origin:'remote'});await tick();
        assert.deepEqual(t.requests('start')[0].formats,[{mime:'image/png',size:imageRecord().data.length}]);
        t.ack();await tick();assert.deepEqual(t.errors,[]);
    } finally {t.controller.destroy();}
});

test('a typed image failure rejects waiting and repeated pastes without replaying old OS text', async () => {
    const t=setup();enableImages(t);
    try {
        t.controller.message('clipboard_status',{revision:1,status:'receiving',image:true});
        t.controller.beginPaste(t.event(),'ctrl-v');t.paste('STALE_OS_COPY');
        t.controller.message('clipboard_status',{revision:1,status:'invalid_image',image:true});await tick();
        assert.deepEqual(t.errors,['remote_copy_failed']);assert.equal(t.state().reason,'copy_invalid_image');
        t.controller.beginPaste(t.event(),'ctrl-v');t.paste('STALE_OS_COPY');await tick();
        assert.deepEqual(t.errors,['remote_copy_failed','remote_copy_failed']);assert.equal(t.requests('start').length,0);
    } finally {t.controller.destroy();}
});

test('a text representation after a disabled image remains usable for remote paste', async () => {
    const t=setup({write:()=>Promise.reject(new DOMException('Blocked','NotAllowedError'))});
    try {
        t.controller.message('clipboard_status',{revision:1,status:'disabled',image:true});
        t.controller.receive('CURRENT_LABEL',{revision:1,origin:'remote'});await tick();
        t.controller.beginPaste(t.event(),'ctrl-v');t.paste('STALE_OS_COPY');await tick();
        assert.equal(Buffer.from(t.requests('chunk')[0].data,'base64').toString(),'CURRENT_LABEL');
        t.ack();await tick();assert.deepEqual(t.errors,[]);
    } finally {t.controller.destroy();}
});


test('hidden document can retain its own late image while input activity remains disabled', async () => {
    const t=setup();enableImages(t);
    // Production distinguishes the active application from visible input activity.
    const listeners=new Map(),states=[];
    const originalAdd=document.addEventListener;
    document.addEventListener=(type,fn)=>{listeners.set(type,fn);};
    const c=createClipboard({webrtc:t.rtc,overlay:t.overlay,imeTarget:()=>null,
        isActive:()=>document.visibilityState!=='hidden',isViewActive:()=>true,getTarget:()=>1,report:()=>{},onCopyState:s=>states.push(s)});
    try {
        c.message('clipboard_caps',{version:1,enabled:true,max_bytes:16777216,chunk_bytes:12288,mime_types:['text/plain','image/png']});
        c.message('clipboard_status',{revision:1,status:'receiving',image:true});
        document.visibilityState='hidden';t.setFocused(false);listeners.get('visibilitychange')();
        c.receiveFormats([imageRecord()],{revision:1,origin:'remote'});await tick();
        assert.equal(states.at(-1).reason,'copy_paused');assert.deepEqual(t.writes,[]);
        document.visibilityState='visible';t.setFocused(true);assert(c.imageSnapshot());
    } finally {c.destroy();document.addEventListener=originalAdd;t.controller.destroy();}
});
