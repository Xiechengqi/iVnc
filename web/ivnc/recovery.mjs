// The desktop and its same-origin views share the existing /clients poll.
// A successful HTTP request says nothing about a particular ICE-TCP stream.
// On a still desktop the last 1 Hz report can predate a stall by a second.
const SILENCE_MS = 2950;
const MAX_CONNECT_MS = 10000;
const MAX_PROBES = 4;

export function createRecovery(host, version, now = Date.now, random = Math.random) {
    const peers = new Set(), listeners = new Set(), probes = new Set();
    const { document } = host;
    let timer, lastTick = now(), pending, next = 0, offlineSince = null, stopped = false;
    const interval = 110 + Math.floor(random() * 30);
    let sessions = null, connected = false, latency = 0;
    let probeFailures = 0, httpFailures = 0, lastHttp = 0;
    const visible = () => !stopped && !document.hidden && !host.__ivncAuthRedirecting;

    // A warm HTTP request can cost only one RTT. A new socket may need
    // TCP, TLS and an upgrade. Leave room for retransmission after a miss.
    function budget(base, failures) {
        if (!connected) return MAX_CONNECT_MS;
        return Math.min(MAX_CONNECT_MS, base * 2 ** Math.min(failures, 4));
    }
    const requestTimeout = failures => budget(Math.max(1100, latency * 2.5), failures);
    const socketTimeout = (failures = 0) => budget(Math.max(2100, latency * 5), failures);
    const cadence = () => offlineSince !== null && now() - offlineSince >= 60000
        ? 5000 + random() * 300 : 900 + random() * 100;

    function closeProbes() {
        for (const probe of probes) probe.close();
    }

    function cancel() {
        pending?.abort();
        pending = null;
        closeProbes();
        for (const peer of peers) peer.cancelReplacement();
    }

    function availability(up) {
        if (up === (offlineSince === null)) return;
        offlineSince = up ? null : now();
        for (const listener of listeners) listener(up);
    }

    function reachable(started) {
        const recovered = offlineSince !== null;
        closeProbes();
        latency = Math.max(now() - started, latency * 0.75);
        probeFailures = 0;
        availability(true);
        next = Math.max((recovered ? now() : started) + cadence(), now() + interval * 2);
        for (const peer of peers) peer.checked(started, recovered);
    }

    // Aborting fetch can leave Chrome's TCP connect job in the HTTP pool.
    // A closing WebSocket actually frees its attempt. Keep the oldest until
    // its deadline (long RTT), rotating the others for a fresh SYN each second.
    function probe() {
        const started = now();
        next = started + cadence();
        if (probes.size >= MAX_PROBES) [...probes][1].close();
        let socket;
        try {
            const protocol = host.location.protocol === 'https:' ? 'wss:' : 'ws:';
            socket = new host.WebSocket(protocol + '//' + host.location.host + '/health');
        } catch { probeFailures++; return; }
        const attempt = {
            close() {
                if (!probes.delete(attempt)) return;
                host.clearTimeout(timeout);
                socket.close();
            },
        };
        probes.add(attempt);
        const failed = () => {
            if (!probes.has(attempt)) return;
            probeFailures++;
            attempt.close();
        };
        const timeout = host.setTimeout(failed, socketTimeout(probeFailures));
        socket.addEventListener('error', failed);
        socket.addEventListener('close', failed);
        socket.addEventListener('open', () => {
            if (!probes.has(attempt) || !visible()) return;
            reachable(started);
            // Version and login still need an authenticated reply. The HTTP
            // pool may be stuck even after the upgrade has succeeded.
            clients(true);
        });
    }

    async function check() {
        if (!visible()) return false;
        if (offlineSince !== null) {
            probe();
            return false;
        }
        return clients(false);
    }

    async function clients(background) {
        if (pending) return pending.result;
        const started = lastHttp = now();
        const request = pending = new AbortController();
        request.background = background;
        const timeout = host.setTimeout(() => request.abort(), requestTimeout(httpFailures));
        request.result = (async () => {
            let data;
            try {
                const response = await host.fetch('/clients', { cache: 'no-store', signal: request.signal });
                if (response.ok) data = await response.json();
            } catch { /* A failed poll switches the page to WebSocket probes. */ }
            finally { host.clearTimeout(timeout); }
            if (pending !== request || !visible()) return false;
            pending = null;
            const up = !request.signal.aborted && Number.isInteger(data?.webrtc_sessions);
            if (up) {
                httpFailures = 0;
                sessions = data.webrtc_sessions;
                if (data.version && version && data.version !== version && host === host.top) {
                    destroy();
                    host.location.reload();
                    return false;
                }
                version ||= data.version;
                reachable(started);
            } else {
                httpFailures++;
                if (!background) {
                    availability(false);
                    for (const peer of peers) peer.cancelReplacement();
                    next = started + cadence();
                }
            }
            return up;
        })();
        return request.result;
    }

    function addPeer({ ping, replace, abort, changed, view, expired }) {
        let phase = 'connecting', stepStart, deadline, negotiating;
        let opened = false, failures = 0, retryAt = 0;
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
        function stepDeadline() {
            const limit = opened ? socketTimeout(failures) : MAX_CONNECT_MS;
            return stepStart + (negotiating ? Math.max(5000, 2 * limit) : limit);
        }
        function beginStep(negotiation) {
            negotiating = negotiation;
            stepStart = now();
            deadline = stepDeadline();
        }
        function start() {
            cancelReplacement();
            phase = 'connecting';
            beginStep(false);
        }
        function alive() {
            if (phase === 'stopped' || phase === 'retry') return;
            if (phase !== 'open' || status || replaceAt || checking) cancelReplacement();
            phase = 'open';
            opened = connected = true;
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
            // If HTTP is still blocked after a successful upgrade, try the
            // current token directly. Only a confirmed 409/410 can renew it.
            if (view && !pending?.background) {
                const request = checking = new AbortController();
                const timeout = host.setTimeout(() => request.abort(), requestTimeout(failures));
                let response;
                try {
                    response = await host.fetch(view, { method: 'HEAD', cache: 'no-store', signal: request.signal });
                } catch { /* Keep the view until its server confirms expiry. */ }
                finally { host.clearTimeout(timeout); }
                if (request !== checking || !visible()) return;
                checking = null;
                if (request.signal.aborted) { failures++; return; }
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
            negotiating() { if (phase === 'connecting') beginStep(true); },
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
            checked(started, recovered) {
                if (recovered) retryAt = 0;
                if (phase === 'connecting') {
                    deadline = Math.max(deadline, stepDeadline());
                    return;
                }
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
                } else if (phase === 'connecting') beginStep(negotiating);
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
                const starting = !opened && phase === 'connecting' && offlineSince === null;
                if (status || (!starting && time - received >= SILENCE_MS)) {
                    report(offlineSince === null ? 'reconnecting' : 'offline');
                }
                // A newer check may have stalled since grace began.
                if (replaceAt !== null && time >= replaceAt && (pending?.background || (!pending && time < next))) reconnect();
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
        if (poll && time >= next && !pending) {
            // A proxy may refuse upgrades. Occasionally use an empty slot
            // for HTTP, without filling the pool with stalled connect jobs.
            if (offlineSince !== null && !probes.size && time - lastHttp >= 15000) clients(false);
            else check();
        }
    }
    function hint() {
        if (!visible()) return;
        // A late network-change event must not cancel a successful upgrade's
        // grace period in favor of another request on the stalled HTTP pool.
        if (pending?.background) { probe(); return; }
        if (!probes.size) cancel();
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
        addPeer, check, destroy, socketTimeout,
        get offline() { return offlineSince !== null; },
        get sessions() { return sessions; },
        onAvailability(listener) { listeners.add(listener); return () => listeners.delete(listener); },
    };
}
