function browserZone() {
    try { return Intl.DateTimeFormat().resolvedOptions().timeZone; } catch (_) { return undefined; }
}

// Control connection of the AI operation feature. One page keeps one socket
// open; the server snapshot is the authoritative state after every reconnect.
export function createAgentClient({
    url = `${location.protocol === 'https:' ? 'wss:' : 'ws:'}//${location.host}/api/agent/ws`,
    socketFactory = target => new WebSocket(target),
    initialBackoff = 800,
    maxBackoff = 8000,
} = {}) {
    let socket = null;
    let reconnectTimer = null;
    let backoff = initialBackoff;
    let destroyed = false;
    // The first socket can close before it opens or sends its snapshot.
    let finishInitialSync;
    const initialSync = new Promise(resolve => { finishInitialSync = resolve; });
    let nextId = 1;
    const pending = new Map();
    const listeners = { state: new Set(), message: new Set() };
    const state = {
        connected: false,
        configured: false,
        task: null,
        target: null,
    };

    const emitState = () => {
        const copy = { ...state };
        for (const listener of listeners.state) listener(copy);
    };
    const emitMessage = message => {
        for (const listener of listeners.message) listener(message);
    };
    const setConnected = connected => {
        if (state.connected === connected) return;
        state.connected = connected;
        emitState();
    };

    function failPending(error) {
        for (const [, request] of pending) request.reject(error);
        pending.clear();
    }

    function disconnectedError() {
        const error = new Error('AI operation connection is not open');
        error.code = 'disconnected';
        return error;
    }

    function scheduleReconnect() {
        if (destroyed || reconnectTimer !== null) return;
        const delay = backoff;
        backoff = Math.min(maxBackoff, Math.max(initialBackoff, Math.round(backoff * 1.7)));
        reconnectTimer = setTimeout(() => {
            reconnectTimer = null;
            connect();
        }, delay);
    }

    function handleMessage(event) {
        let message;
        try { message = JSON.parse(event.data); } catch (_) { return; }
        if (!message || typeof message.type !== 'string') return;
        if (message.type === 'snapshot') {
            state.configured = !!message.configured;
            state.task = message.task || null;
            state.target = message.target || null;
            emitState();
            finishInitialSync();
        } else if (message.type === 'task') {
            state.task = message.task || null;
            state.target = message.target || null;
            emitState();
        } else if (message.type === 'config') {
            state.configured = !!message.configured;
            emitState();
        } else if (message.type === 'reply') {
            const id = String(message.id);
            const request = pending.get(id);
            if (request) {
                pending.delete(id);
                if (message.ok) request.resolve(message);
                else {
                    const error = new Error(message.message || message.code || 'AI operation failed');
                    error.code = message.code || 'agent_error';
                    error.reply = message;
                    request.reject(error);
                }
            }
        }
        emitMessage(message);
    }

    function connect() {
        if (destroyed || (socket && (socket.readyState === WebSocket.OPEN || socket.readyState === WebSocket.CONNECTING))) return;
        let next;
        try { next = socketFactory(url); } catch (_) {
            scheduleReconnect();
            return;
        }
        socket = next;
        next.onopen = () => {
            if (socket !== next) return;
            backoff = initialBackoff;
            setConnected(true);
        };
        next.onmessage = event => {
            if (socket === next) handleMessage(event);
        };
        next.onclose = () => {
            if (socket !== next) return;
            socket = null;
            setConnected(false);
            finishInitialSync();
            failPending(disconnectedError());
            scheduleReconnect();
        };
        next.onerror = () => {
            // The close event carries the useful state transition in browsers.
        };
    }

    function send(type, payload = {}) {
        if (!socket || socket.readyState !== WebSocket.OPEN) return Promise.reject(disconnectedError());
        const id = `agent-${nextId++}`;
        const message = JSON.stringify({ type, id, ...payload });
        return new Promise((resolve, reject) => {
            pending.set(id, { resolve, reject });
            try {
                socket.send(message);
            } catch (error) {
                pending.delete(id);
                reject(error);
            }
        });
    }

    function destroy() {
        destroyed = true;
        if (typeof window !== 'undefined') window.removeEventListener('ivnc-auth-ended', destroy);
        clearTimeout(reconnectTimer);
        reconnectTimer = null;
        failPending(disconnectedError());
        const current = socket;
        socket = null;
        if (current) {
            current.onopen = current.onmessage = current.onclose = current.onerror = null;
            try { current.close(); } catch (_) {}
        }
        setConnected(false);
    }

    if (typeof window !== 'undefined') {
        window.addEventListener('ivnc-auth-ended', destroy, { once: true });
    }
    connect();

    return {
        initialSync,
        start: (text, target, conversation, fromList, images) => send('start', {
            text, target, conversation, from_list: fromList, utc_offset: -new Date().getTimezoneOffset(), zone: browserZone(), images,
        }),
        seen: (conversation, task) => send('seen', { conversation, task }),
        say: (text, images) => send('say', { text, zone: browserZone(), images }),
        pause: () => send('pause'),
        resume: () => send('resume'),
        stop: () => send('stop'),
        state: () => ({ ...state }),
        onState(listener) {
            listeners.state.add(listener);
            listener({ ...state });
            return () => listeners.state.delete(listener);
        },
        onMessage(listener) {
            listeners.message.add(listener);
            return () => listeners.message.delete(listener);
        },
        connect,
        destroy,
    };
}
