// All messages for one file use the same reliable ordered channel as input.
// Browser bufferedAmount does not include bytes already queued inside SCTP.
const KiB = 1024;
const INITIAL = 24 * KiB;
const STALL_MS = 30_000;
const RESUME_MS = 10 * 60_000;

class Transfer {
	constructor(file, name, acknowledged, notify, disconnect) {
		this.acknowledged = acknowledged;
		this.file = file;
		this.size = file.size;
		this.modified = file.lastModified;
		this.name = name;
		this.notify = (status, fields) => notify({ status, fileName: name, fileSize: this.size, ...fields });
		this.disconnect = disconnect;
		this.done = new Promise(resolve => { this.resolve = resolve; });
		this.shown = 0;
		this.notify('start');
	}

	// Before the first accepted reply there are no bytes to lose. A peer that
	// replies without a token only supports the original one-shot protocol.
	get resumable() {
		return this.acknowledged && this.token !== null;
	}

	start(channel, id) {
		this.channel = channel;
		this.id = id;
		this.accepted = false;
		this.sent = this.written = 0;
		this.armTimer();
		this.started = performance.now();
		if (this.acknowledged) {
			this.send(this.command('start', { name: this.name, size: this.size, resume: this.token || true }));
		} else if (!this.size) {
			this.finish('legacy_empty');
		} else if (this.size > 512 * 1024 * KiB) {
			this.finish('too_large');
		} else if (this.name.includes(':')) {
			this.finish('invalid_name');
		} else if (this.send(`FILE_UPLOAD_START:${this.name}:${this.size}`)) {
			this.limit = INITIAL;
			this.pump();
		}
	}

	pause() {
		clearTimeout(this.timer);
		this.channel = this.buffer = null;
		this.reading = false;
		this.notify('paused', { progress: this.percent() });
	}

	command(action, fields) {
		return 'upload,' + JSON.stringify({ action, id: this.id, ...fields });
	}

	armTimer() {
		clearTimeout(this.timer);
		this.timer = setTimeout(() => {
			if (this.token || this.channel?.readyState !== 'open') this.disconnect(true);
			else this.finish('stalled', true);
		}, STALL_MS);
	}

	send(message) {
		if (this.channel?.readyState === 'open') {
			try {
				if (this.channel.send(message) !== false) return true;
			} catch (_) {}
		}
		if (this.channel?.readyState !== 'open') this.disconnect();
		else this.finish('send_failed', true);
		return false;
	}

	finish(reason, abort = false) {
		if (this.finished) return;
		this.finished = true;
		clearTimeout(this.timer);
		clearTimeout(this.retry);
		if (abort && this.channel?.readyState === 'open') {
			try {
				this.channel.send(this.acknowledged ? this.command('abort') : `FILE_UPLOAD_ERROR:${this.name}`);
			} catch (_) {} // The server also cleans up on disconnect or inactivity.
		}
		if (reason === 'cancelled') this.notify('cancelled');
		else if (reason) this.notify('error', { reason });
		else this.notify(this.acknowledged ? 'end' : 'unconfirmed');
		this.resolve();
	}

	percent() {
		return this.size ? Math.floor(this.shown * 100 / this.size) : 0;
	}

	progress(n) {
		this.written = n;
		// A restarted server needs the prefix again. Keep the visible high
		// water mark separate from the actual acknowledgement window.
		if (n <= this.shown) return;
		this.shown = n;
		this.notify('progress', { written: n, progress: this.percent() });
	}

	message(msg) {
		if (!this.acknowledged || !this.channel || this.finished || msg?.id !== this.id) return;
		if (msg.status === 'failed') {
			if (msg.reason === 'stalled' && this.token) this.disconnect(true);
			else this.finish(msg.reason || 'invalid_request');
		} else if (msg.status === 'accepted' && !this.accepted) {
			this.token = typeof msg.resume === 'string' && msg.resume ? msg.resume : null;
			const n = this.token ? msg.written : 0;
			if (!Number.isSafeInteger(n) || n < 0 || n > this.size) return this.finish('invalid_request', true);
			this.ending = false;
			this.accepted = true;
			this.sent = n;
			this.limit = INITIAL;
			this.roundEnd = n + INITIAL;
			this.inflight = [];
			this.minDelay = Infinity;
			this.baseline = performance.now() - this.started;
			this.armTimer();
			this.progress(n);
			this.pump();
		} else if (msg.status === 'progress' && this.accepted) {
			const n = msg.written;
			if (!Number.isSafeInteger(n) || n <= this.written || n > this.sent) return;
			this.armTimer();
			this.adjustWindow(n);
			this.progress(n);
			this.pump();
		} else if (msg.status === 'done' && this.ending && msg.written === this.size) {
			this.finish();
		}
	}

	adjustWindow(written) {
		let latest;
		while (this.inflight.length && this.inflight[0].end <= written) latest = this.inflight.shift();
		if (!latest) return;
		// The least delayed chunk in a window distinguishes a standing queue
		// from a burst that drained while waiting for a long round trip.
		const delay = performance.now() - latest.at;
		this.baseline = Math.min(this.baseline, delay);
		this.minDelay = Math.min(this.minDelay, delay);
		if (written < this.roundEnd) return;
		const extra = this.minDelay - this.baseline;
		if (extra < 50) {
			const increase = extra < 15 ? this.limit : 8 * KiB;
			this.limit = Math.min(1024 * KiB, this.limit + increase);
		} else if (extra > 105) {
			this.limit = Math.max(16 * KiB, Math.floor(this.limit * 0.75 / (8 * KiB)) * 8 * KiB);
		}
		this.roundEnd = written + this.limit;
		this.minDelay = Infinity;
	}

	async pump(id = this.id) {
		if (this.reading || this.ending || this.finished) return;
		if (this.file.size !== this.size || this.file.lastModified !== this.modified) return this.finish('read_failed', true);
		while (this.sent < this.size) {
			const chunk = this.limit >= 128 * KiB ? 32 * KiB : 8 * KiB;
			const length = Math.min(chunk, this.size - this.sent);
			if (this.acknowledged) {
				if (this.sent + length - this.written > this.limit) return;
			} else if (this.channel.bufferedAmount + length > 64 * KiB) {
				this.retry = setTimeout(() => this.pump(), 10);
				return;
			}

			// Amortize disk reads independently of the much smaller wire chunks.
			if (!this.buffer?.length) {
				this.reading = true;
				const end = Math.min(this.size, this.sent + 256 * KiB);
				try {
					const data = await this.file.slice(this.sent, end).arrayBuffer();
					// A prior attempt's read may finish after a new channel opens.
					if (!this.channel || this.finished || id !== this.id) return;
					if (data.byteLength !== end - this.sent || this.file.size !== this.size
						|| this.file.lastModified !== this.modified) return this.finish('read_failed', true);
					this.buffer = new Uint8Array(data);
				} catch (_) {
					if (this.channel && id === this.id) this.finish('read_failed', true);
					return;
				}
				this.reading = false;
				continue;
			}
			const bytes = this.buffer.subarray(0, length);
			const header = this.acknowledged ? 5 : 1;
			const packet = new Uint8Array(header + bytes.length);
			packet[0] = this.acknowledged ? 2 : 1;
			if (this.acknowledged) new DataView(packet.buffer).setUint32(1, this.id);
			packet.set(bytes, header);
			if (!this.send(packet)) return;
			this.buffer = this.buffer.subarray(bytes.length);
			this.sent += bytes.length;
			if (this.acknowledged) this.inflight.push({ end: this.sent, at: performance.now() });
			else this.armTimer();
		}
		if (this.acknowledged) {
			if (this.written !== this.size) return;
			this.ending = true;
			this.send(this.command('end'));
		} else if (this.send(`FILE_UPLOAD_END:${this.name}`)) {
			this.finish();
		}
	}
}

// Picker files, forwarded files and dropped directory entries share one queue.
export function createFileUploads({ channel, acknowledged, notify, stalled }) {
	let current, timeout, cancellation, closed = false;
	let nextId = 0, generation = 0, pending = 0;
	let queue = Promise.resolve();
	const id = () => nextId = (nextId + 1) >>> 0 || 1;

	function stop() {
		clearTimeout(timeout);
		timeout = null;
		generation++;
		cancellation = null;
		current?.finish('disconnected', true);
	}

	function disconnect(stall = false) {
		if (closed || timeout || !pending) return;
		if (!acknowledged || (current && !current.resumable)) return stop();
		timeout = setTimeout(stop, RESUME_MS);
		if (current && !current.finished) current.pause();
		if (stall) stalled?.();
	}

	function reconnect() {
		const connection = channel();
		if (closed || connection?.readyState !== 'open') return;
		if (!timeout && current?.channel && current.channel !== connection) disconnect();
		if (!timeout) return;
		// A cancelled file must never be pumped again. Claim and abort it on
		// the ordered channel before sending the next start, even if idle.
		if (cancellation) {
			const request = id();
			try {
				connection.send('upload,' + JSON.stringify({ action: 'start', id: request, ...cancellation }));
				connection.send('upload,' + JSON.stringify({ action: 'abort', id: request }));
				cancellation = null;
			} catch (_) {
				stalled?.();
				return;
			}
		}
		clearTimeout(timeout);
		timeout = null;
		if (current && !current.finished) {
			current.notify('resumed', { progress: current.percent() });
			current.start(connection, id());
		}
	}

	async function visit(entry, parent, batch) {
		const name = parent + entry.name;
		const error = reason => { if (!closed) notify({ status: 'error', fileName: name, reason }); };
		if (closed || generation !== batch) return error('disconnected');
		try {
			if (entry.isDirectory) {
				const reader = entry.createReader();
				for (;;) {
					const children = await new Promise((resolve, reject) => reader.readEntries(resolve, reject));
					if (!children.length) return;
					for (const child of children) await visit(child, name + '/', batch);
				}
			}
			const file = entry.isFile ? await new Promise((resolve, reject) => entry.file(resolve, reject)) : entry;
			if (closed || generation !== batch) return error('disconnected');
			current = new Transfer(file, name, acknowledged, notify, disconnect);
			if (timeout) current.pause();
			else current.start(channel(), id());
			await current.done;
			current = null;
		} catch (_) {
			error('read_failed');
		}
	}

	return {
		upload(entries) {
			const batch = generation;
			pending++;
			queue = queue.then(async () => {
				for (const entry of entries) await visit(entry, '', batch);
				pending--;
			});
			return queue;
		},
		message(msg) { current?.message(msg); },
		// A brief silence can recover on the same channel. Leave old peers alone.
		suspend() { if (current?.resumable) disconnect(); },
		disconnect,
		reconnect,
		cancel() {
			if (!current || current.finished) return;
			if (timeout && current.token) {
				cancellation = { resume: current.token, name: current.name, size: current.size };
			}
			current.finish('cancelled', true);
		},
		destroy() {
			closed = true;
			stop();
		},
	};
}
