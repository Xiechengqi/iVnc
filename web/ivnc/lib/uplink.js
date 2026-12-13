// A transport never outlives its original peer and ordered input channel.
function codecsFor(kind, server) {
	if (server?.v !== 1 || !Array.isArray(server[kind]?.codecs)) return [];
	const supported = server[kind].codecs;
	const codecs = globalThis.RTCRtpSender?.getCapabilities?.(kind)?.codecs || [];
	const matches = type => codecs.filter(c => c.mimeType.toLowerCase() === kind + '/' + type);
	if (kind === 'audio') return supported.includes('OPUS') ? matches('opus') : [];
	const vp8 = supported.includes('VP8') ? matches('vp8') : [];
	const h264 = supported.includes('H264') ? matches('h264').filter(c => {
		const params = new Map((c.sdpFmtpLine || '').split(';').map(p => p.trim().split('=')));
		return params.get('packetization-mode') === '1'
			&& /^42[ce]0[0-9a-f]{2}$/i.test(params.get('profile-level-id') || '');
	}) : [];
	return [...vp8, ...h264];
}

export function addUplink(peer, server) {
	const senders = {};
	if (!globalThis.RTCRtpTransceiver?.prototype.setCodecPreferences) return senders;
	for (const kind of ['audio', 'video']) {
		const codecs = codecsFor(kind, server);
		if (!codecs.length) continue;
		const transceiver = peer.addTransceiver(kind, { direction: 'sendonly' });
		transceiver.setCodecPreferences(codecs);
		senders[kind] = transceiver;
	}
	return senders;
}

export function createUplink(rtc, channel, senders) {
	const requests = new Map();
	let closed = false;
	rtc._uplinkId ??= 0;
	const available = kind => !closed && channel.readyState === 'open'
		&& ['sendonly', 'sendrecv'].includes(senders[kind]?.currentDirection);
	function request(kind, track, notify) {
		const id = ++rtc._uplinkId;
		let stopping = false, attached = false, rendered = false, granted = false, timer;
		let resolveStop, detached;
		const done = new Promise(resolve => { resolveStop = resolve; });
		const finish = (ok, reason) => {
			if (!requests.delete(id)) return;
			clearTimeout(timer);
			resolveStop(ok);
			if (!stopping) notify(reason || 'ended');
		};
		const send = action => {
			try {
				if (closed || channel.readyState !== 'open') return false;
				channel.send('uplink,' + JSON.stringify({ v: 1, action, kind, id }));
				return true;
			} catch (_) { return false; }
		};
		const timeout = () => {
			clearTimeout(timer);
			timer = setTimeout(() => notify('timeout'), 11000);
		};
		const live = () => {
			if (!stopping && attached && rendered && requests.has(id)) {
				clearTimeout(timer);
				notify('on');
			}
		};
		const message = async data => {
			if (data.kind !== kind) return;
			if (data.state === 'error' || data.state === 'released') {
				finish(true, data.reason);
			} else if (!stopping && data.state === 'granted' && !granted) {
				granted = true;
				timeout();
				attached = await rtc.setUplinkTrack(kind, track);
				if (stopping || !requests.has(id)) return;
				if (!attached) notify('sender');
				else live();
			} else if (data.state === 'live' && granted) {
				rendered = true;
				live();
			} else if (data.state === 'retrying' && !stopping) {
				rendered = false;
				timeout();
				notify('sending');
			}
		};
		requests.set(id, { message, finish });
		timeout();
		if (!available(kind) || !send('start')) queueMicrotask(() => finish(false, 'connection'));
		return {
			stop() {
				if (stopping) return detached;
				stopping = true;
				clearTimeout(timer);
				// A reusable track stays disabled until both the local sender and
				// the remote writer have relinquished the previous target.
				const local = granted ? rtc.setUplinkTrack(kind, null) : true;
				detached = Promise.all([done, local]).then(results => results.every(Boolean));
				if (requests.has(id)) {
					timer = setTimeout(() => finish(false), 4500);
					if (!send('stop')) finish(false);
				}
				return detached;
			},
		};
	}
	return {
		available, request,
		get closed() { return closed; },
		reason(kind) {
			const config = globalThis.__IVNC_UPLINK__;
			const reason = config?.[kind]?.reason;
			if (kind !== 'video' || reason !== 'device') return reason;
			return config.camera === 'isolated' && config.application == null
				? 'cameraDesktop' : 'cameraSource';
		},
		message(data) { if (data?.v === 1) requests.get(data.id)?.message(data); },
		close() {
			closed = true;
			for (const entry of requests.values()) entry.finish(false, 'connection');
		},
	};
}
