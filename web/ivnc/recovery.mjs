// The desktop and its same-origin views share the existing /clients poll.
// A successful HTTP request says nothing about a particular ICE-TCP stream.
// On a still desktop the last 1 Hz report can predate a stall by a second.
const SILENCE_MS = 2950;
const MAX_CONNECT_MS = 10000;
const FAST_REFUSAL_MS = 250;
const MIN_PROBE_MS = 1100;
const HEALTHY_INTERVAL = 9000;
const FAILURE_WINDOW = 200000;

export function createRecovery(host, uiVersion, now = Date.now, random = Math.random) {
    const peers = new Set(), listeners = new Set(), opening = new Set();
    const { document } = host;
    let timer, lastTick = now(), pending, next = 0, offlineSince = null, stopped = false;
    const interval = 110 + Math.floor(random() * 30);
    let sessions = null, connected = false, latency = 0;
    let lastSample, probeLatency = 0;
    let probe, probeStarted, viaProbe = false, httpFailures = 0, nextHttp = 0;
    const misses = [], successes = [];
    let nextHealthy = now() + HEALTHY_INTERVAL, nextOverride = 0, fetchFirst = false;
    const visible = () => !stopped && !document.hidden && !host.__ivncAuthRedirecting;

    // A warm HTTP request can cost only one RTT. A new socket may need
    // TCP, TLS and an upgrade. Leave room for retransmission after a miss.
    function budget(base, failures) {
        if (!connected) return MAX_CONNECT_MS;
        return Math.min(MAX_CONNECT_MS, base * 2 ** Math.min(failures, 4));
    }
    const requestTimeout = failures => budget(Math.max(1100, latency * 2.5), failures);
    const socketTimeout = (failures = 0) => budget(Math.max(2100, latency * 5), failures);
    const cadence = () => 900 + random() * 100;

    // Chrome delays every new socket in the renderer after too many failed
    // handshakes. Count cancellations too, and age successes out first.
    function allowance(time) {
        while (misses[0] <= time - FAILURE_WINDOW) misses.shift();
        while (successes[0] <= time - 90000) successes.shift();
        return 10 * (successes.length + 1) - misses.length;
    }

    function handshake(ok, started = now()) {
        const time = now();
        allowance(time);
        (ok ? successes : misses).push(time);
        nextHealthy = Math.max(started + HEALTHY_INTERVAL, time + 1000);
    }

    function closeProbe(ok = false) {
        const socket = probe;
        if (!socket) return;
        probe = null;
        handshake(ok, probeStarted);
        socket.close();
    }

    // Browsers serialize WebSocket handshakes to the same address. Signaling
    // (including every iframe) and the terminal always get the address first.
    function openSocket(url, Socket = host.WebSocket) {
        closeProbe();
        const socket = new Socket(url);
        opening.add(socket);
        const done = event => { if (opening.delete(socket)) handshake(event.type === 'open'); };
        for (const event of ['open', 'error', 'close']) socket.addEventListener(event, done, { once: true });
        return socket;
    }

    function hasOpeningSocket() {
        // Removing an iframe can close its socket without delivering any event.
        for (const socket of opening) {
            if (socket.readyState === host.WebSocket.CONNECTING) continue;
            opening.delete(socket);
            handshake(false);
        }
        return opening.size > 0;
    }

    function cancel() {
        pending?.abort();
        pending = null;
        viaProbe = false;
        nextHttp = 0;
        closeProbe();
        for (const peer of peers) peer.cancelReplacement();
    }

    function availability(up) {
        if (up === (offlineSince === null)) return;
        offlineSince = up ? null : now();
        for (const listener of listeners) listener(up);
    }

    function reachable(started, quick = false) {
        const recovered = offlineSince !== null;
        if (recovered) closeProbe();
        fetchFirst = false;
        // A single slow check can extend connection deadlines without
        // slowing every probe on an otherwise fast path.
        const sample = now() - started;
        probeLatency = Math.min(lastSample ?? sample, sample);
        lastSample = sample;
        latency = Math.max(sample, latency * 0.75);
        viaProbe = quick;
        availability(true);
        next = Math.max((recovered ? now() : started) + cadence(), now() + interval * 2);
        for (const peer of peers) peer.checked(started, recovered);
    }

    // A failed ARP lookup can end both connects well before their deadlines.
    function retryCheck(started, http) {
        const time = now();
        if (!visible() || offlineSince === null || time - offlineSince >= 60000) return;
        if (http) nextHttp = started + MIN_PROBE_MS;
        else next = started + MIN_PROBE_MS;
        search(time);
    }

    function healthCheck(started, healthy = false) {
        closeProbe();
        let socket;
        try {
            const protocol = host.location.protocol === 'https:' ? 'wss:' : 'ws:';
            probe = socket = new host.WebSocket(protocol + '//' + host.location.host + '/health');
        } catch { handshake(false); return; }
        probeStarted = started;
        const failed = () => {
            if (probe !== socket) return;
            closeProbe();
            if (healthy) return;
            if (now() - started < FAST_REFUSAL_MS) fetchFirst = true;
            else retryCheck(started, false);
        };
        socket.addEventListener('error', failed);
        socket.addEventListener('close', failed);
        socket.addEventListener('open', () => {
            if (probe !== socket || !visible()) return;
            closeProbe(true);
            if (healthy) return;
            reachable(started, true);
            // Reuse the patient request for login and version, even if it is
            // still queued behind an old HTTP connect job.
            clients(true);
        });
    }

    function search(time, immediate = false) {
        const elapsed = time - offlineSince;
        const longOutage = elapsed >= 60000;
        const patientDue = !pending && time >= nextHttp;
        if (!longOutage && patientDue && !fetchFirst) clients(true);
        if (!immediate && time < next) return;

        const busy = hasOpeningSocket();
        // Replacing a pending probe will cost one more failure.
        const left = allowance(time) - (probe ? 1 : 0);
        const override = immediate && time >= nextOverride;
        const canProbe = !busy && (left > 0 || override);
        // Keep an HTTP slot even if a proxy rejects every upgrade.
        const fallback = longOutage && patientDue && (!canProbe || (!immediate && !probe));
        if ((fetchFirst && !pending) || fallback) {
            // If this fetch stalls, let it continue in the patient lane
            // and give WebSocket a turn as soon as the refusal window ends.
            fetchFirst = false;
            next = time + (longOutage ? 5000 + random() * 300 : FAST_REFUSAL_MS);
            clients(true);
            return;
        }
        if (!canProbe) return; // Let the last attempt keep retransmitting.
        if (left <= 0) nextOverride = time + FAILURE_WINDOW;
        // At 60 s only 30 s of pre-loss successes remain. After 20 s let
        // TCP send a second SYN at 1 s if we can't afford 55 short probes.
        const conserve = elapsed >= 20000 && successes.filter(t => t > offlineSince - 30000).length < 5;
        const quickGap = Math.max(conserve ? 2100 : MIN_PROBE_MS, probeLatency * 4);
        next = time + (longOutage ? 5000 + random() * 300 : Math.min(5000, quickGap));
        healthCheck(time);
    }

    async function check() {
        if (!visible()) return false;
        if (offlineSince !== null) {
            search(now(), true);
            return false;
        }
        // An old socket can close during grace. Its retry must still use the
        // successful upgrade, even if the patient fetch is about to time out.
        if (viaProbe && (pending || now() < next)) {
            for (const peer of peers) peer.checked(now(), false);
            return true;
        }
        viaProbe = false;
        return clients(false);
    }

    function shouldReloadUi(reported) {
        if (host !== host.top || typeof reported !== 'string' || !reported) return false;
        uiVersion ||= reported;
        if (reported === uiVersion) return false;

        // A proxy can alternate between A and B even across a reload. Remember
        // the unordered pair for this tab before navigating in either direction.
        const key = 'ivnc.ui.reload.' + [uiVersion, reported].sort().join('.');
        try {
            if (host.sessionStorage.getItem(key)) return false;
            host.sessionStorage.setItem(key, '1');
            return true;
        } catch {
            // Without a persistent guard another reload could loop forever.
            return false;
        }
    }

    async function clients(patient) {
        if (pending) return pending.result;
        const started = now();
        const request = pending = new AbortController();
        if (patient) nextHttp = started + MAX_CONNECT_MS;
        const timeout = host.setTimeout(() => request.abort(), patient ? MAX_CONNECT_MS : requestTimeout(httpFailures));
        request.result = (async () => {
            let data;
            try {
                const response = await host.fetch('/clients', { cache: 'no-store', signal: request.signal });
                if (response.ok) data = await response.json();
            } catch { /* A failed poll starts shared recovery. */ }
            finally { host.clearTimeout(timeout); }
            if (pending !== request || !visible()) return false;
            pending = null;
            const up = !request.signal.aborted && Number.isInteger(data?.webrtc_sessions);
            if (up) {
                httpFailures = 0;
                sessions = data.webrtc_sessions;
                if (shouldReloadUi(data.ui_version)) {
                    destroy();
                    host.location.reload();
                    return false;
                }
                // A late answer after a quick win includes the outage itself.
                // Keep it out of the latency estimate and the recovery grace.
                if (patient && offlineSince === null) viaProbe = false;
                else reachable(started);
            } else {
                if (!patient) {
                    httpFailures++;
                    closeProbe();
                    availability(false);
                    for (const peer of peers) peer.cancelReplacement();
                    nextHttp = next = started + cadence();
                }
                if (offlineSince !== null && now() - started < FAST_REFUSAL_MS) {
                    fetchFirst = true;
                    if (patient && now() - offlineSince < 60000) next = started + cadence();
                } else if (patient) retryCheck(started, true);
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
            if (view && !viaProbe) {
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
            get phase() { return phase; },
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
                } else if (phase === 'open' && (recovered ? now() : started) - received >= 1100) {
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
                if (replaceAt !== null && time >= replaceAt && (viaProbe || (!pending && time < next))) reconnect();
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
        if (probe && time - probeStarted >= (offlineSince === null ? MAX_CONNECT_MS : 20000)) closeProbe();
        let poll = false, active = false, negotiating = false;
        for (const peer of peers) {
            if (peer.tick(time)) poll = true;
            if (peer.phase === 'open') active = true;
            if (peer.phase === 'connecting') negotiating = true;
        }
        if (offlineSince !== null) search(time);
        else {
            if (poll && time >= next && !pending) check();
            if (active && !negotiating && !hasOpeningSocket() && time >= nextHealthy
                && host.navigator.onLine !== false && !probe && allowance(time) > 0) {
                healthCheck(time, true);
            }
        }
    }
    function hint() {
        if (!visible()) return;
        // A late network-change event must not cancel a successful upgrade's
        // grace period in favor of another request on the stalled HTTP pool.
        if (offlineSince === null && !viaProbe) cancel();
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
        addPeer, check, destroy, socketTimeout, openSocket,
        get offline() { return offlineSince !== null; },
        get sessions() { return sessions; },
        onAvailability(listener) { listeners.add(listener); return () => listeners.delete(listener); },
    };
}
