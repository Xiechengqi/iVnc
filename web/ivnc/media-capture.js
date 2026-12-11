/*
 * Client microphone/camera capture for media uplink.
 *
 * One controller exists per client document (the desktop page and every
 * embedded application view). The parent toolbar decides which document may
 * capture; this module owns getUserMedia, attaches tracks to the WebRTC
 * uplink transceivers, releases devices promptly when capture stops, and
 * reports state changes so the toolbar can render honest indicators.
 *
 * States: 'off' | 'starting' | 'on' | 'denied' | 'error' | 'unavailable'
 */

const CAMERA_CONSTRAINTS = {
	width: { ideal: 640 },
	height: { ideal: 480 },
	frameRate: { ideal: 30, max: 30 },
};

const MIC_CONSTRAINTS = {
	echoCancellation: true,
	noiseSuppression: true,
	autoGainControl: true,
};

export function mediaCaptureAvailable() {
	return typeof navigator !== 'undefined'
		&& !!navigator.mediaDevices
		&& typeof navigator.mediaDevices.getUserMedia === 'function';
}

export function createMediaCapture({ getWebRTC, onState = () => {} }) {
	const state = { audio: 'off', video: 'off' };
	const wanted = { audio: false, video: false };
	const streams = { audio: null, video: null };
	// Serialize transitions: a stop must never race ahead of a pending start.
	const queues = { audio: Promise.resolve(), video: Promise.resolve() };
	let destroyed = false;

	function report(kind) {
		onState(kind, state[kind]);
	}

	function setState(kind, next) {
		if (state[kind] === next) return;
		state[kind] = next;
		report(kind);
	}

	function stopStream(kind) {
		const stream = streams[kind];
		streams[kind] = null;
		if (stream) for (const track of stream.getTracks()) {
			track.onended = null;
			try { track.stop(); } catch (_) {}
		}
	}

	async function detach(kind) {
		const webrtc = getWebRTC();
		if (webrtc) await webrtc.setUplinkTrack(kind, null);
	}

	function attachTrack(kind, stream) {
		const webrtc = getWebRTC();
		if (!webrtc) return false;
		const track = kind === 'audio' ? stream.getAudioTracks()[0] : stream.getVideoTracks()[0];
		if (!track) return false;
		track.onended = () => {
			// The device was unplugged or another tab claimed it (Safari).
			if (streams[kind] === stream) {
				streams[kind] = null;
				setState(kind, 'off');
			}
		};
		// replaceTrack is async but never rejects for a valid local track.
		webrtc.setUplinkTrack(kind, track);
		return true;
	}

	async function start(kind) {
		if (!mediaCaptureAvailable()) {
			setState(kind, 'unavailable');
			return;
		}
		setState(kind, 'starting');
		let stream;
		try {
			stream = await navigator.mediaDevices.getUserMedia(
				kind === 'audio' ? { audio: MIC_CONSTRAINTS } : { video: CAMERA_CONSTRAINTS });
		} catch (error) {
			if (destroyed || !wanted[kind]) { setState(kind, 'off'); return; }
			const denied = error && (error.name === 'NotAllowedError' || error.name === 'SecurityError');
			setState(kind, denied ? 'denied' : 'error');
			return;
		}
		if (destroyed || !wanted[kind]) {
			for (const track of stream.getTracks()) track.stop();
			setState(kind, 'off');
			return;
		}
		streams[kind] = stream;
		if (!attachTrack(kind, stream)) {
			stopStream(kind);
			setState(kind, 'error');
			return;
		}
		setState(kind, 'on');
	}

	async function stop(kind) {
		await detach(kind);
		stopStream(kind);
		setState(kind, 'off');
	}

	function enqueue(kind, task) {
		queues[kind] = queues[kind].catch(() => {}).then(task);
		return queues[kind];
	}

	return {
		// Desired capture state as decided by the parent toolbar. Both flags
		// are applied independently; when false the device is fully released.
		setWanted(next) {
			for (const kind of ['audio', 'video']) {
				if (typeof next[kind] !== 'boolean' || next[kind] === wanted[kind]) continue;
				wanted[kind] = next[kind];
				enqueue(kind, () => (wanted[kind] ? start(kind) : stop(kind)));
			}
		},
		// Re-attach live tracks after the WebRTC connection was replaced.
		reattach() {
			for (const kind of ['audio', 'video']) {
				if (streams[kind] && wanted[kind]) attachTrack(kind, streams[kind]);
			}
		},
		state(kind) {
			return state[kind];
		},
		destroy() {
			destroyed = true;
			for (const kind of ['audio', 'video']) {
				wanted[kind] = false;
				enqueue(kind, () => stop(kind));
			}
		},
	};
}
