// All messages for one file use the same reliable ordered channel as input.
// Browser bufferedAmount does not include bytes already queued inside SCTP.
const KiB = 1024;
const INITIAL = 24 * KiB;
const STALL_MS = 30_000;

class Transfer {
	constructor(channel, acknowledged, id, file, name, notify) {
		this.channel = channel;
		this.acknowledged = acknowledged;
		this.id = id;
		this.file = file;
		this.name = name;
		this.notify = (status, fields) => notify({ status, fileName: name, fileSize: file.size, ...fields });
		this.sent = this.written = 0;
		this.limit = this.roundEnd = INITIAL;
		this.inflight = [];
		this.minDelay = Infinity;
	}

	start() {
		return new Promise(resolve => {
			this.resolve = resolve;
			this.notify('start');
			this.armTimer();
			this.started = performance.now();
			if (this.acknowledged) {
				this.send(this.command('start', { name: this.name, size: this.file.size }));
			} else if (!this.file.size) {
				this.finish('legacy_empty');
			} else if (this.file.size > 512 * 1024 * KiB) {
				this.finish('too_large');
			} else if (this.name.includes(':')) {
				this.finish('invalid_name');
			} else if (this.send(`FILE_UPLOAD_START:${this.name}:${this.file.size}`)) {
				this.pump();
			}
		});
	}

	command(action, fields) {
		return 'upload,' + JSON.stringify({ action, id: this.id, ...fields });
	}

	armTimer() {
		clearTimeout(this.timer);
		this.timer = setTimeout(() => this.finish('stalled', true), STALL_MS);
	}

	send(message) {
		if (this.channel?.readyState !== 'open') {
			this.finish('disconnected');
			return false;
		}
		try {
			if (this.channel.send(message) !== false) return true;
		} catch (_) {}
		this.finish('send_failed', true);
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
		if (reason) this.notify('error', { reason });
		else this.notify(this.acknowledged ? 'end' : 'unconfirmed');
		this.resolve();
	}

	message(msg) {
		if (!this.acknowledged || this.finished || msg?.id !== this.id) return;
		if (msg.status === 'failed') {
			this.finish(msg.reason || 'invalid_request');
		} else if (msg.status === 'accepted' && !this.accepted) {
			this.accepted = true;
			this.baseline = performance.now() - this.started;
			this.armTimer();
			this.pump();
		} else if (msg.status === 'progress' && this.accepted) {
			const n = msg.written;
			if (!Number.isSafeInteger(n) || n <= this.written || n > this.sent) return;
			this.armTimer();
			this.adjustWindow(n);
			this.written = n;
			this.notify('progress', { written: n, progress: Math.floor(n * 100 / this.file.size) });
			this.pump();
		} else if (msg.status === 'done' && this.ending && msg.written === this.file.size) {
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

	async pump() {
		if (this.reading || this.ending || this.finished) return;
		while (this.sent < this.file.size) {
			const chunk = this.limit >= 128 * KiB ? 32 * KiB : 8 * KiB;
			const length = Math.min(chunk, this.file.size - this.sent);
			if (this.acknowledged) {
				if (this.sent + length - this.written > this.limit) return;
			} else if (this.channel.bufferedAmount + length > 64 * KiB) {
				this.retry = setTimeout(() => this.pump(), 10);
				return;
			}

			// Amortize disk reads independently of the much smaller wire chunks.
			if (!this.buffer?.length) {
				this.reading = true;
				try {
					const slice = this.file.slice(this.sent, this.sent + 256 * KiB);
					this.buffer = new Uint8Array(await slice.arrayBuffer());
				} catch (_) {
					return this.finish('read_failed', true);
				}
				this.reading = false;
				if (this.finished) return;
				if (!this.buffer.length) return this.finish('read_failed', true);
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
			if (this.written !== this.file.size) return;
			this.ending = true;
			this.send(this.command('end'));
		} else if (this.send(`FILE_UPLOAD_END:${this.name}`)) {
			this.finish();
		}
	}
}

// Picker files, forwarded files and dropped directory entries share one queue.
export function createFileUploads({ channel, acknowledged, notify }) {
	let current, nextId = 0, generation = 0;
	let queue = Promise.resolve();

	async function visit(entry, parent, connection, batch) {
		const name = parent + entry.name;
		if (generation !== batch || connection?.readyState !== 'open') {
			notify({ status: 'error', fileName: name, reason: 'disconnected' });
			return;
		}
		try {
			if (entry.isDirectory) {
				const reader = entry.createReader();
				for (;;) {
					const children = await new Promise((resolve, reject) => reader.readEntries(resolve, reject));
					if (!children.length) return;
					for (const child of children) await visit(child, name + '/', connection, batch);
				}
			}
			const file = entry.isFile ? await new Promise((resolve, reject) => entry.file(resolve, reject)) : entry;
			if (generation !== batch) return notify({ status: 'error', fileName: name, reason: 'disconnected' });
			nextId = (nextId + 1) >>> 0 || 1;
			current = new Transfer(connection, acknowledged, nextId, file, name, notify);
			await current.start();
			current = null;
		} catch (_) {
			notify({ status: 'error', fileName: name, reason: 'read_failed' });
		}
	}

	return {
		upload(entries) {
			const connection = channel(), batch = generation;
			queue = queue.then(async () => {
				for (const entry of entries) await visit(entry, '', connection, batch);
			});
			return queue;
		},
		message(msg) { current?.message(msg); },
		disconnect() {
			generation++;
			current?.finish('disconnected', true);
		},
	};
}
