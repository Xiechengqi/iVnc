// Consume queries in the parser, never mute onData while the user can type.
// The final replay write callback runs before xterm parses the next (live) frame.
function guardReplay(term, replaying) {
    const parser = term.parser;
    for (const id of [
        { final: 'n' }, { prefix: '?', final: 'n' },
        { final: 'c' }, { prefix: '>', final: 'c' },
        { intermediates: '$', final: 'p' }, { prefix: '?', intermediates: '$', final: 'p' },
    ]) parser.registerCsiHandler(id, replaying);
    parser.registerCsiHandler({ final: 't' }, ([n]) => replaying() && [14, 16, 18].includes(n));
    parser.registerDcsHandler({ intermediates: '$', final: 'q' }, replaying);
    for (const color of [4, 10, 11, 12]) {
        parser.registerOscHandler(color, data => replaying() && data.split(';').includes('?'));
    }
    // Enabling focus reports also emits one synchronous report in xterm.
    let focusReports = 0;
    parser.registerCsiHandler({ prefix: '?', final: 'h' }, params => {
        if (replaying()) focusReports += params.filter(n => n === 1004).length;
        return false;
    });
    return data => {
        if (!focusReports || (data !== '\x1b[I' && data !== '\x1b[O')) return false;
        focusReports--;
        return true;
    };
}

function lastShellLine(buffer, marker) {
    // A marker scrolled out of history has line -1. Join soft-wrapped rows.
    const start = Math.max(0, marker.line);
    let text = '';
    for (let y = buffer.baseY + buffer.cursorY; y >= start; y--) {
        const row = buffer.getLine(y);
        text = row.translateToString(true) + text;
        if (row.isWrapped && y > start) continue;
        if (text.trim()) return Array.from(text.trim()).slice(0, 300).join('');
        text = '';
    }
    return '';
}

export function createTerminalSession({ term, tt, setStatus, retryButton, firstSignal }) {
    const recovery = window.__ivncRecovery;
    const key = 'ivnc.terminal.session';
    const owner = globalThis.crypto?.randomUUID?.() || `terminal-${Date.now()}-${Math.random().toString(36).slice(2)}`;
    const hiddenAckLimit = 8 * 1024 * 1024;
    const quickExitLimit = 3;
    let id = null, previous;
    try { id = sessionStorage.getItem(key); } catch {}
    // Only the renderer that still has the text can resume at a nonzero offset.
    let offset = 0, acked = 0, unparsed = 0, replay = 0, replaying = false;
    let socket = null, ready = false, destroyed = false, restarting = false;
    let readyAt, outputStart, quickExits = 0;
    let timer, offlineTimer, attempt = 0, lastSeen = 0, lastSize = '', shell = '';
    let status = 'terminalConnecting', paused = false, detail = '';

    function render() {
        setStatus(status ? tt(status) : shell, !ready && status !== 'terminalConnecting');
        retryButton.hidden = !paused;
        retryButton.textContent = paused ? tt(status) : '';
        if (paused && detail) {
            const reason = document.createElement('small');
            reason.textContent = detail;
            retryButton.append(reason);
        }
    }

    function send(message) {
        if (ready && socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify(message));
    }

    function resize() {
        const { cols, rows } = term;
        const size = cols + ':' + rows;
        if (!ready || size === lastSize) return;
        send({ type: 'resize', cols, rows });
        lastSize = size;
    }

    function close() {
        clearTimeout(timer);
        const old = socket;
        socket = null;
        ready = false;
        old?.close();
    }

    function canConnect() {
        return !destroyed && !paused && !window.__ivncAuthRedirecting && !document.hidden && !recovery.offline;
    }

    async function disconnected(ws) {
        if (socket !== ws) return;
        close();
        status = 'terminalDisconnected';
        render();
        if (!canConnect()) return;
        // A network change can cancel this check without taking the page offline.
        await recovery.check();
        if (socket || !canConnect()) return;
        const delays = [300, 800, 1500, 3000, 5000, 8000];
        timer = setTimeout(connect, delays[Math.min(attempt++, delays.length - 1)]);
    }

    function attached(message) {
        const expired = id && id !== message.id && !restarting;
        const newShell = readyAt == null || restarting || expired;
        if (newShell) readyAt = lastSeen;
        if (expired) quickExits = 0;
        id = message.id;
        previous = message.generation;
        try { sessionStorage.setItem(key, id); } catch {}
        ready = true;
        restarting = false;
        attempt = 0;
        shell = message.shell;
        lastSize = '';
        offset = acked = message.start;
        replay = message.replay;
        replaying = offset < replay;
        const gap = message.modes != null;
        status = '';
        render();
        if (gap || expired) {
            // Cancel any partial sequence before resetting the previous parser and modes.
            const notice = tt(gap ? 'terminalTruncated' : 'terminalExpired');
            const prefix = '\x18\x1bc\x1b[?25;12h[' + notice + ']\r\n' + (message.modes || '');
            replaying = true;
            term.write(new TextEncoder().encode(prefix), () => { replaying = offset < replay; });
        }
        if (newShell || gap) {
            outputStart?.dispose();
            // Mark the start after any page notices, before the first PTY write.
            if (quickExits === quickExitLimit - 1) term.write('', () => { outputStart = term.registerMarker(); });
        }
        resize();
    }

    function exited() {
        // Compare message times directly. Background tabs can delay timers.
        quickExits = ready && lastSeen - readyAt <= 2000 ? quickExits + 1 : 0;
        close();
        restarting = true;
        if (quickExits < quickExitLimit) {
            term.write('\r\n[' + tt('terminalExited') + ']\r\n');
            status = 'terminalConnecting';
            render();
            timer = setTimeout(connect, 250);
            return;
        }
        paused = true;
        status = 'terminalQuickExit';
        render();
        // The exit frame can arrive before xterm has parsed the final output.
        term.write('\r\n', () => {
            if (destroyed || !paused || !outputStart) return;
            detail = lastShellLine(term.buffer.active, outputStart);
            if (detail) render();
        });
    }

    function receive(ws, data) {
        lastSeen = Date.now();
        if (data instanceof ArrayBuffer) {
            const end = Number(new DataView(data).getBigUint64(0));
            const bytes = new Uint8Array(data, 8);
            unparsed += bytes.length;
            // Hidden xterm timers can be a second apart. Let the server keep
            // reading while the page backlog is bounded, but keep `offset` at
            // the parsed position for any later resume.
            if (document.hidden && unparsed < hiddenAckLimit && end > acked) {
                acked = end;
                send({ type: 'ack', offset: end });
            }
            term.write(bytes, () => {
                unparsed = Math.max(0, unparsed - bytes.length);
                offset = end;
                if (end >= replay) replaying = false;
                if (end > acked) {
                    acked = end;
                    if (ws === socket) send({ type: 'ack', offset: end });
                }
            });
            return;
        }
        const message = JSON.parse(data);
        switch (message.type) {
            case 'ready':
                attached(message);
                break;
            case 'ping':
                send({ type: 'pong' });
                break;
            case 'exit':
                exited();
                break;
            case 'displaced':
            case 'full':
            case 'error':
                close();
                paused = true;
                status = { displaced: 'terminalDisplaced', full: 'terminalFull', error: 'terminalError' }[message.type];
                detail = message.type === 'error' && typeof message.detail === 'string' ? message.detail : '';
                render();
                break;
        }
    }

    function connect() {
        if (!canConnect()) return;
        if (firstSignal) {
            firstSignal.then(() => { firstSignal = null; connect(); });
            return;
        }
        if (socket && Date.now() - lastSeen < (ready ? 40000 : 10000)) return;
        close();
        lastSeen = Date.now();
        const protocol = location.protocol === 'https:' ? 'wss:' : 'ws:';
        const ws = socket = recovery.openSocket(protocol + '//' + location.host + '/terminal/ws');
        timer = setTimeout(() => {
            if (ws.readyState === WebSocket.CONNECTING) disconnected(ws);
        }, previous == null ? 10000 : recovery.socketTimeout(attempt));
        ws.binaryType = 'arraybuffer';
        status = attempt || id ? 'terminalDisconnected' : 'terminalConnecting';
        render();
        // Drain already accepted writes even if the old socket closed before their callbacks.
        ws.onopen = () => term.write('', () => {
            if (socket !== ws || ws.readyState !== WebSocket.OPEN) return;
            ws.send(JSON.stringify({ type: 'attach', id, previous, owner, offset: restarting ? 0 : offset }));
        });
        ws.onmessage = event => { if (socket === ws) receive(ws, event.data); };
        ws.onclose = () => disconnected(ws);
    }

    function retry() {
        if (!paused) return;
        paused = false;
        quickExits = 0;
        detail = '';
        previous = undefined;
        connect();
        term.focus();
    }

    function keydown(event) {
        if (!paused || event.target.closest('.web-terminal-actions')) return;
        event.stopPropagation();
        event.preventDefault();
        retry();
    }

    const ignoreFocus = guardReplay(term, () => replaying);
    term.onData(data => {
        if (!recovery.offline && !ignoreFocus(data)) send({ type: 'input', data });
    });
    term.onBinary(data => {
        if (!recovery.offline && ready && socket?.readyState === WebSocket.OPEN) {
            socket.send(Uint8Array.from(data, c => c.charCodeAt(0)));
        }
    });

    const visible = () => { if (!document.hidden) connect(); };
    const unsubscribe = recovery.onAvailability(up => {
        clearTimeout(offlineTimer);
        if (up) connect();
        // Keep a live terminal across a single slow desktop poll.
        else offlineTimer = setTimeout(() => { if (socket) disconnected(socket); }, 1800);
    });
    const watchdog = setInterval(() => {
        if (socket && Date.now() - lastSeen >= (ready ? 40000 : 10000)) disconnected(socket);
    }, 5000);
    retryButton.addEventListener('click', retry);
    const modal = retryButton.parentElement;
    modal.addEventListener('keydown', keydown, true);
    window.addEventListener('online', connect);
    document.addEventListener('visibilitychange', visible);

    function destroy() {
        destroyed = true;
        close();
        clearInterval(watchdog);
        clearTimeout(offlineTimer);
        retryButton.removeEventListener('click', retry);
        modal.removeEventListener('keydown', keydown, true);
        window.removeEventListener('online', connect);
        unsubscribe();
        document.removeEventListener('visibilitychange', visible);
    }

    function preparePaste() {
        const sessionId = id;
        function pasteError() {
            if (destroyed || restarting || id !== sessionId) return 'window_changed';
            if (!ready || recovery.offline || document.hidden || socket?.readyState !== WebSocket.OPEN) return 'disconnected';
            return null;
        }
        return pasteError() ? null : { pasteError, pasteText: text => term.paste(text) };
    }

    return { connect, resize, render, destroy, ready: () => ready, preparePaste };
}
