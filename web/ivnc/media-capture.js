// The top-level page owns all device tracks, including tracks attached to
// senders in same-origin application frames. Nothing is persisted.
const KINDS = ['audio', 'video'];
const constraints = {
	audio: { audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true } },
	video: { video: { width: { ideal: 640, max: 1920 }, height: { ideal: 480, max: 1080 }, frameRate: { ideal: 30, max: 30 } } },
};

export function mediaCaptureAvailable() {
	return typeof globalThis.navigator?.mediaDevices?.getUserMedia === 'function';
}

function discard(stream) {
	for (const track of stream?.getTracks() || []) {
		track.onended = null;
		track.enabled = false;
		track.stop();
	}
}

// Frame destruction can discard the iframe's timers and outstanding promises.
// Bound the wait in the top document as well. A missing release never permits
// automatic forwarding to the next target.
function released(promise) {
	if (!promise) return Promise.resolve(true);
	let timer;
	return Promise.race([
		promise.catch(() => false),
		new Promise(resolve => { timer = setTimeout(() => resolve(false), 5000); }),
	]).finally(() => clearTimeout(timer));
}

export function createMediaCapture({ onState = () => {}, acquire = options => navigator.mediaDevices.getUserMedia(options) } = {}) {
	let target = null, destroyed = false;
	const active = {};
	const state = { audio: 'off', video: 'off' };
	const releasing = {};
	const report = (kind, value) => {
		state[kind] = value;
		onState(kind, value);
	};

	function stop(kind, reason = 'off') {
		const op = active[kind];
		delete active[kind];
		if (!op) {
			if (state[kind] !== 'stopping') report(kind, reason);
			return;
		}
		clearTimeout(op.timer);
		discard(op.stream);
		const done = op.request ? released(op.request.stop()) : op.wait;
		releasing[kind] = done;
		report(kind, reason === 'off' && done ? 'stopping' : reason);
		done?.then(ok => {
			if (releasing[kind] !== done) return;
			delete releasing[kind];
			if (!active[kind] && state[kind] === 'stopping') report(kind, ok || !target?.transport || target.transport.closed ? 'off' : 'timeout');
		});
	}

	function attach(kind, op) {
		if (active[kind] !== op || !op.track || op.wait || op.request || !target?.transport) return;
		clearTimeout(op.timer);
		const transport = target.transport;
		if (!transport.available(kind) || op.track.readyState !== 'live') return stop(kind, 'unavailable');
		report(kind, 'sending');
		op.track.enabled = true;
		try {
			op.request = transport.request(kind, op.track, value => {
				if (active[kind] !== op) return;
				if (value === 'on' || value === 'sending') report(kind, value);
				else stop(kind, value);
			});
		} catch (_) { stop(kind, 'connection'); }
	}

	function begin(kind, stream = null, wait = releasing[kind]) {
		const op = { wait, stream };
		active[kind] = op;
		report(kind, stream ? 'switching' : 'starting');
		if (wait) wait.then(ok => {
			if (active[kind] !== op) return;
			op.wait = null;
			if (!ok) return stop(kind, 'timeout');
			attach(kind, op);
		});
		const received = result => {
			if (active[kind] !== op || destroyed) return discard(result);
			op.stream = result;
			op.track = result.getTracks().find(track => track.kind === kind);
			if (!op.track || op.track.readyState !== 'live') return stop(kind, 'device');
			op.track.onended = () => { if (active[kind] === op) stop(kind, 'ended'); };
			op.timer = setTimeout(() => { if (active[kind] === op) stop(kind, 'timeout'); }, 12000);
			attach(kind, op);
		};
		if (stream) return received(stream);
		// Invoke getUserMedia directly in the click gesture. A later click
		// invalidates this operation even if the permission dialog stays open.
		try {
			acquire(constraints[kind]).then(received).catch(error => {
				if (active[kind] !== op) return;
				stop(kind, ['NotAllowedError', 'SecurityError'].includes(error?.name) ? 'denied' : 'device');
			});
		} catch (_) { stop(kind, 'unavailable'); }
	}

	function route(next, explicit = false) {
		if (destroyed) return;
		const old = target;
		target = next;
		const same = old && next && old.key === next.key && old.remote === next.remote
			&& (!old.view || old.view === next.view);
		if (same && old.transport === next.transport) return;
		for (const kind of KINDS) {
			const op = active[kind];
			if (same && !old.transport && op?.stream && !op.request) {
				attach(kind, op);
			} else if (explicit && old && next && !old.remote && !next.remote && op?.track && state[kind] === 'on') {
				op.track.enabled = false;
				delete active[kind];
				begin(kind, op.stream, released(op.request.stop()));
			} else stop(kind);
		}
	}

	function stopAll() { for (const kind of KINDS) stop(kind); }

	return {
		route,
		toggle(kind) {
			if (destroyed || !KINDS.includes(kind)) return;
			if (active[kind]) return stop(kind);
			if (!target?.transport?.available(kind)) return report(kind, 'unavailable');
			begin(kind);
		},
		state: kind => state[kind],
		active: kind => !!active[kind],
		stopAll,
		destroy() { destroyed = true; target = null; stopAll(); },
	};
}
