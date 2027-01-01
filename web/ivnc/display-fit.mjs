// Chrome suppresses file choosers below 400 × 300 logical pixels. Keep this
// workaround in one place: the desktop minimum elsewhere remains 320 × 200.
const CHROME_FILE_CHOOSER_MINIMUM = Object.freeze({ width: 400, height: 300 });

function fileChooserArea(width, height) {
    const minimum = CHROME_FILE_CHOOSER_MINIMUM;
    const grow = Math.max(1, minimum.width / width, minimum.height / height);
    return {
        width: Math.max(minimum.width, width * grow),
        height: Math.max(minimum.height, height * grow),
        grown: grow > 1,
    };
}

// xdg-output rounds to the nearest logical pixel. Smithay rounds the
// window's available size outward, so both will meet Chrome's minimum.
function fitsChooser(width, height, scale) {
    const minimum = CHROME_FILE_CHOOSER_MINIMUM;
    return Math.round(width / scale) >= minimum.width && Math.round(height / scale) >= minimum.height;
}

// The local video mode, encoder size and visual viewport play no part.
export function fitDesktop(cssWidth, cssHeight, dpr = 1) {
    const x = Math.max(1, cssWidth), y = Math.max(1, cssHeight);
    const area = fileChooserArea(x, y);
    const width = Math.max(320, area.width);
    const height = Math.max(200, area.height);
    const density = Math.max(1, Math.min(3, dpr));
    const factor = Math.min(density, Math.sqrt(2_300_000 / (width * height)), 7680 / width, 4320 / height);
    // Round inward so the encoder's even dimensions never exceed the budget.
    const minimum = CHROME_FILE_CHOOSER_MINIMUM;
    const h = Math.max(minimum.height, 2 * Math.floor(height * factor / 2));
    const w = Math.max(minimum.width, 2 * Math.floor(Math.min(width * factor, 2_300_000 / h) / 2));
    // Retain an existing fit on larger screens whenever its rounded size works.
    let units = Math.max(120, Math.round(factor * 120));
    if (area.grown || !fitsChooser(w, h, units / 120)) {
        units = Math.min(units, Math.floor(w * 120 / minimum.width), Math.floor(h * 120 / minimum.height));
    }
    return { width: w, height: h, scale: units / 120 };
}

// The settings iframe is smaller than the viewer. Use its owner's layout
// viewport, excluding the actual reserved toolbar and any docked side panel.
// Mobile keyboard insets and pinch zoom affect only the visual viewport.
function viewerWindow() {
    try {
        if (window.parent.document.getElementById('app')) return window.parent;
    } catch (_) {}
    return window;
}

function viewerArea() {
    const viewer = viewerWindow();
    const root = viewer.document.getElementById('app');
    const style = root && viewer.getComputedStyle(root);
    const reserved = name => parseFloat(style?.getPropertyValue(name)) || 0;
    return { width: viewer.innerWidth, height: viewer.innerHeight - reserved('--ivnc-toolbar-height'),
        sidebar: reserved('--ivnc-sidebar-width'), dpr: viewer.devicePixelRatio };
}

export function fitViewer({ width, height, sidebar, dpr } = viewerArea()) {
    return fitDesktop(width - sidebar, height, dpr);
}

export function desktopSelection(state) {
    return { ...state.desktop, scale: state.scale ?? 1 };
}

export function displayUrl(appId) {
    return '/api/console/display' + (appId ? '?app_id=' + encodeURIComponent(appId) : '');
}

async function putDesktop(appId, selection, revision) {
    const response = await fetch(displayUrl(appId), {
        method: 'PUT', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ ...selection, revision }),
    });
    const result = await response.json();
    if (!response.ok || result.error) {
        throw Object.assign(new Error(result.error || response.statusText), { status: response.status });
    }
    return result;
}

// Share the fallback with the viewer's Settings iframe when storage is blocked.
function pagePreferences() {
    return viewerWindow().__ivncFitPreferences ??= { fallback: new Map(), changing: new Set() };
}

function read(key) {
    const { fallback } = pagePreferences();
    if (fallback.has(key)) return fallback.get(key);
    try { return viewerWindow().localStorage.getItem(key); } catch (_) { return null; }
}

function write(key, value) {
    try {
        const storage = viewerWindow().localStorage;
        if (value) storage.setItem(key, value);
        else storage.removeItem(key);
        pagePreferences().fallback.delete(key);
    } catch (_) { pagePreferences().fallback.set(key, value); }
}

function deviceId() {
    const key = 'ivnc.display-device.v1';
    const saved = read(key);
    if (saved && /^[A-Za-z0-9_-]{8,64}$/.test(saved)) return saved;
    const id = Array.from(crypto.getRandomValues(new Uint8Array(16)), b => b.toString(16).padStart(2, '0')).join('');
    write(key, id);
    return id;
}

export const desktopKey = id => id ? 'app:' + id : 'main';
const deviceWish = 'ivnc.display-auto-fit.v1';
const wishKey = id => deviceWish + ':' + desktopKey(id);
export const fitsAll = () => read(deviceWish) === '1';
export const wantsFit = id => (read(wishKey(id)) ?? read(deviceWish)) === '1';

function clearOptOuts() {
    // Include exceptions for stopped applications and pages with blocked storage.
    const keys = new Set(pagePreferences().fallback.keys());
    try {
        for (const key of Object.keys(viewerWindow().localStorage)) keys.add(key);
    } catch (_) {}
    for (const key of keys) {
        if (key.startsWith(deviceWish + ':') && read(key) === '0') write(key, null);
    }
}

export async function toggleDeviceFit(id, previous, enabled) {
    if (!previous.base) return { state: previous };
    const restore = previous.fit && previous.fit === deviceId() && read(wishKey(id)) == null;
    let result = { state: previous };
    if (!previous.locked && !previous.pending && (enabled || restore)) {
        result = await changeDesktop(id, previous, enabled ? 'fit' : 'undo', { base: true }, { all: true });
    } else write(deviceWish, enabled ? '1' : null);
    // Only explicitly switching on in Settings resets other desktops' exceptions.
    if (enabled) clearOptOuts();
    return result;
}

// Only explicit actions change the preference. Undoing a fit must not save a
// temporary size, even if the previous selection belonged to another viewer.
export async function changeDesktop(id, previous, action, selection, { all = false } = {}) {
    const fit = action === 'fit';
    const { changing } = pagePreferences();
    changing.add(id);
    try {
        if (fit) {
            selection = fitViewer();
            if (previous.base) selection.fit = deviceId();
        }
        const state = await putDesktop(id, selection, previous.revision);
        if (previous.base) {
            const key = wishKey(id);
            if (all) write(deviceWish, fit ? '1' : null);
            if (fit) {
                if (!fitsAll()) write(key, '1');
                else if (read(key) === '0') write(key, null);
            } else if (!all) write(key, fitsAll() ? '0' : null);
        }
        let undo = null;
        if (fit && previous.base) {
            undo = previous.fit ? { ...desktopSelection(previous), fit: previous.fit } : { base: true };
        } else if (action !== 'undo' && (state.revision !== previous.revision || previous.fit)) {
            undo = previous.base || desktopSelection(previous);
        }
        return { state, undo };
    } finally {
        changing.delete(id);
    }
}

function matchesFit(state, target) {
    const near = (value, desired) => Math.abs(value - desired) <= desired * 0.1;
    return fitsChooser(state.desktop.width, state.desktop.height, state.scale)
        && near(state.scale, target.scale)
        && near(state.desktop.width / state.scale, target.width / target.scale)
        && near(state.desktop.height / state.scale, target.height / target.scale);
}

function deviceSelection(id, state) {
    if (!wantsFit(id)) return state.fit ? { base: true } : null;
    const area = viewerArea();
    const target = fitViewer(area);
    if (matchesFit(state, target) || (area.sidebar && matchesFit(state, fitViewer({ ...area, sidebar: 0 })))) return null;
    return { ...target, fit: deviceId() };
}

// An arrival can precede the first display message or a pending transaction.
// Only that arrival can spend its two attempts. Broadcasts cannot start one.
export function watchDeviceFit(update, waitForAgent) {
    let scope, last, arrival, armed = false, child, runningTarget, offAgent, agentTimer;
    function finishAgentWait() {
        if (!waitForAgent) return;
        waitForAgent = false;
        clearTimeout(agentTimer);
        if (arrival) update();
    }
    const arrive = () => {
        if (document.hidden) return;
        arrival ??= {};
        armed = false;
        update();
    };
    function activity(event) {
        if (armed && event.isTrusted) arrive();
    }
    // Remote input handlers can stop propagation at the window.
    function listen(doc, enable) {
        const view = doc?.defaultView;
        if (!view) return;
        for (const type of ['pointermove', 'pointerdown', 'keydown', 'wheel']) {
            if (enable) view.addEventListener(type, activity, true);
            else view.removeEventListener(type, activity, true);
        }
    }
    listen(document, true);
    window.addEventListener('focus', arrive);
    document.addEventListener('visibilitychange', arrive);

    async function reconcile(job, id, state) {
        if (job.busy || state.pending || job.waitingForChange === state || document.hidden) return;
        const selection = deviceSelection(id, state);
        if (!selection || pagePreferences().changing.has(id)) {
            arrival = null;
            return;
        }
        // Signaling can still be holding up the agent connection at first display.
        if (waitForAgent) {
            agentTimer ??= setTimeout(finishAgentWait, 1500);
            return;
        }
        // Keep this arrival until the AI releases the desktop or the viewer leaves it.
        if (id === runningTarget) return;
        job.busy = true;
        try {
            await putDesktop(id, selection, state.revision);
        } catch (error) {
            if (arrival !== job || document.hidden || job.retry
                || (error.status && error.status !== 409 && error.status < 500)) return;
            const response = await fetch(displayUrl(id), { cache: 'no-store' });
            if (!response.ok) return;
            const fresh = await response.json();
            if (arrival !== job || document.hidden || fresh.locked !== false || !fresh.base
                || fresh.runtime !== state.runtime) return;
            // If the GET saw a pending request, wait for its completion broadcast.
            // The broadcast may already have overtaken the GET.
            arrival = { retry: true, waitingForChange: fresh.pending ? state : null };
            return reconcile(arrival, id, fresh.pending ? last : fresh);
        } finally {
            if (arrival === job) {
                arrival = null;
                if (last !== state) update();
            }
        }
    }

    return {
        watchAgent(client) {
            offAgent?.();
            client.initialSync.then(finishAgentWait);
            offAgent = client.onState(({ task, target }) => {
                const id = task?.state === 'running' ? target?.app ?? (target?.desktop ? '' : null) : null;
                if (id === runningTarget) return;
                runningTarget = id;
                if (arrival) update();
            });
        },
        observe(id, active) {
            const state = active?.state;
            const doc = active?.id ? active.view.document : null;
            if (child !== doc) {
                listen(child, false);
                child = doc;
                listen(child, true);
            }
            // The active tab survives a missing channel, frame renewal and playback stalls.
            if (id !== scope || (state && last && state.runtime !== last.runtime)) {
                scope = id;
                last = null;
                armed = false;
                arrival = {};
            }
            if (!state) {
                if (arrival?.busy) arrival = null;
                return;
            }
            if (!state.base || state.locked || pagePreferences().changing.has(id)) {
                arrival = null;
                armed = false;
            } else if (last && (last.revision !== state.revision || last.fit !== state.fit)) {
                armed = !arrival && state.fit !== deviceId();
            }
            last = state;
            if (arrival) reconcile(arrival, id, state).catch(() => {}); // A failed refresh is silent too.
            return !!arrival;
        },
        destroy() {
            arrival = null;
            clearTimeout(agentTimer);
            offAgent?.();
            listen(child, false);
            listen(document, false);
            window.removeEventListener('focus', arrive);
            document.removeEventListener('visibilitychange', arrive);
        },
    };
}
