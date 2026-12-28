// The desktop and its same-origin views share the existing /clients poll.
// A successful HTTP request says nothing about a particular ICE-TCP stream.
// On a still desktop the last 1 Hz report can predate a stall by a second.
const SILENCE_MS = 2950;
const REQUEST_MS = 1100;

export function createRecovery(host, version, now = Date.now, random = Math.random) {
    const peers = new Set(), listeners = new Set();
    const { document } = host;
    let timer, lastTick = now(), pending, next = 0, offlineSince = null, stopped = false;
    const interval = 110 + Math.floor(random() * 30);
    let sessions = null;
    const visible = () => !stopped && !document.hidden && !host.__ivncAuthRedirecting;

    function cancel() {
        pending?.abort();
        pending = null;
        for (const peer of peers) peer.cancelReplacement();
    }

    function availability(up) {
        if (up === (offlineSince === null)) return;
        offlineSince = up ? null : now();
        for (const listener of listeners) listener(up);
    }

    async function check() {
        if (!visible()) return false;
        if (pending) return pending.result;
        const started = now();
        const request = pending = new AbortController();
        const timeout = host.setTimeout(() => request.abort(), REQUEST_MS);
        request.result = (async () => {
            let data;
            try {
                const response = await host.fetch('/clients', { cache: 'no-store', signal: request.signal });
                if (response.ok) data = await response.json();
            } catch { /* The next poll uses a fresh connection. */ }
            finally { host.clearTimeout(timeout); }
            if (pending !== request || !visible()) return false;
            pending = null;
            const up = !request.signal.aborted && Number.isInteger(data?.webrtc_sessions);
            const recovered = up && offlineSince !== null;
            if (up) {
                sessions = data.webrtc_sessions;
                if (data.version && version && data.version !== version && host === host.top) {
                    destroy();
                    host.location.reload();
                    return false;
                }
                version ||= data.version;
            }
            availability(up);
            const slow = !up && now() - offlineSince >= 60000;
            next = started + (slow ? 5000 + random() * 300 : 900 + random() * 100);
            if (up) next = Math.max(next, now() + interval * 2);
            for (const peer of peers) peer.checked(up, started, recovered);
            return up;
        })();
        return request.result;
    }

    function addPeer({ ping, replace, abort, changed, view, expired }) {
        let phase = 'connecting', deadline, opened = false, failures = 0, retryAt = 0;
        let received = now(), asked = 0, replaceAt = null, status = null, checking;
        function report(value) {
            if (status === value) return;
            status = value;
            changed(value);
        }
        function cancelReplacement() {
            replaceAt = null;
            checking?.abort();
            checking = null;
        }
        function start() {
            cancelReplacement();
            phase = 'connecting';
            deadline = now() + 2100;
        }
        function alive() {
            if (phase === 'stopped' || phase === 'retry') return;
            if (phase !== 'open' || status || replaceAt || checking) cancelReplacement();
            phase = 'open';
            opened = true;
            failures = 0;
            received = now();
            report(null);
        }
        function failed() {
            if (phase === 'failed' || phase === 'stopped' || phase === 'retry') return;
            cancelReplacement();
            phase = 'failed';
            // The port may be open while a gateway refuses an upgrade (e.g.
            // HTTP 429, whose status the WebSocket API does not expose).
            retryAt = failures ? now() + Math.min(30000, 1000 * 2 ** (failures - 1)) : 0;
            failures++;
            if (offlineSince === null && failures === 1) check();
        }
        function stop() {
            phase = 'stopped';
            cancelReplacement();
            report(null);
        }
        async function reconnect() {
            replaceAt = null;
            if (view) {
                const request = checking = new AbortController();
                const timeout = host.setTimeout(() => request.abort(), REQUEST_MS);
                let response;
                try {
                    response = await host.fetch(view, { method: 'HEAD', cache: 'no-store', signal: request.signal });
                } catch { /* Keep the view until its server confirms expiry. */ }
                finally { host.clearTimeout(timeout); }
                if (request !== checking || !visible()) return;
                checking = null;
                if (request.signal.aborted) return;
                if (response?.status === 410 || response?.status === 409) {
                    phase = 'stopped';
                    expired();
                    return;
                }
                if (!response?.ok) {
                    if ([401, 403, 429].includes(response?.status)) {
                        phase = 'stopped';
                        expired('refused');
                    }
                    return;
                }
            }
            start();
            replace();
        }
        const peer = {
            start, alive, failed, stop, cancelReplacement,
            // A full SCTP queue can delay ordered replies while RTP keeps
            // flowing. Count only growth sampled entirely after the last reply.
            traffic(since) {
                if (phase === 'open' && since >= received) alive();
            },
            // Bound both opening the socket and waiting for SDP/ICE/SCTP.
            negotiating() { if (phase === 'connecting') deadline = now() + 5000; },
            socketClosed() {
                // A proxy can close idle signaling without affecting the desktop.
                // A view, however, leases its media relay through that socket.
                if (phase !== 'open' || view) failed();
                else if (offlineSince === null) check();
            },
            retry() {
                failures = 0;
                phase = 'retry';
                report(offlineSince === null ? 'reconnecting' : 'offline');
                hint();
            },
            checked(up, started, recovered) {
                if (!up) { cancelReplacement(); return; }
                if (recovered) { retryAt = 0; failures = 0; }
                if (replaceAt !== null || checking) return;
                if (phase === 'retry' || (phase === 'failed' && started >= retryAt)) {
                    replaceAt = now() + random() * 180;
                } else if (phase === 'open' && started - received >= 1100) {
                    replaceAt = Math.max(received + SILENCE_MS, now() + 600) + random() * 120;
                }
            },
            wake() {
                if (phase === 'open') {
                    if (!status) received = now();
                    ping();
                    asked = now();
                } else if (phase === 'connecting') deadline = now() + 2100;
            },
            tick(time) {
                if (phase === 'stopped') return false;
                if (phase === 'connecting' && time >= deadline) {
                    abort();
                    failed();
                }
                if (phase === 'open' && time - received >= 900 && time - asked >= 900 && !status) {
                    asked = time;
                    ping();
                }
                const starting = !opened && !failures && phase === 'connecting' && offlineSince === null;
                if (status || (!starting && time - received >= SILENCE_MS)) {
                    report(offlineSince === null ? 'reconnecting' : 'offline');
                }
                // A newer check may have stalled since grace began.
                if (replaceAt !== null && time >= replaceAt && !pending && time < next) reconnect();
                return phase !== 'failed' || time >= retryAt;
            },
            destroy() {
                peers.delete(peer);
                phase = 'stopped';
                cancelReplacement();
            },
        };
        start();
        peers.add(peer);
        return peer;
    }

    function wake() {
        if (!visible()) return;
        lastTick = now();
        cancel();
        for (const peer of peers) peer.wake();
        check();
    }
    function tick() {
        if (!visible()) return;
        const time = now();
        if (time - lastTick > 2000 || time < lastTick) { wake(); return; }
        lastTick = time;
        let poll = offlineSince !== null;
        for (const peer of peers) if (peer.tick(time)) poll = true;
        if (poll && time >= next && !pending) check();
    }
    function hint() {
        if (!visible()) return;
        cancel();
        check();
    }
    function visibility() {
        host.clearInterval(timer);
        cancel();
        if (visible()) {
            timer = host.setInterval(tick, interval);
            wake();
        }
    }
    function destroy() {
        stopped = true;
        cancel();
        host.clearInterval(timer);
        for (const peer of peers) peer.destroy();
        listeners.clear();
        document.removeEventListener('visibilitychange', visibility);
        host.removeEventListener('online', hint);
        host.removeEventListener('offline', hint);
        host.navigator.connection?.removeEventListener('change', hint);
    }
    if (visible()) timer = host.setInterval(tick, interval);
    document.addEventListener('visibilitychange', visibility);
    host.addEventListener('online', hint);
    host.addEventListener('offline', hint);
    host.navigator.connection?.addEventListener('change', hint);
    return {
        addPeer, check, destroy,
        get offline() { return offlineSince !== null; },
        get sessions() { return sessions; },
        onAvailability(listener) { listeners.add(listener); return () => listeners.delete(listener); },
    };
}
