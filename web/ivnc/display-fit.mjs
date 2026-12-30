// The local video mode, encoder size and visual viewport play no part.
export function fitDesktop(cssWidth, cssHeight, dpr = 1) {
    const width = Math.max(320, cssWidth);
    const height = Math.max(200, cssHeight);
    const density = Math.max(1, Math.min(3, dpr));
    const factor = Math.min(density, Math.sqrt(2_300_000 / (width * height)), 7680 / width, 4320 / height);
    // Round inward so the encoder's even dimensions never exceed the budget.
    const w = Math.max(320, 2 * Math.floor(width * factor / 2));
    const h = Math.max(200, 2 * Math.floor(height * factor / 2));
    // At the minimum logical size, rounding scale up can invalidate the pair.
    const units = Math.min(Math.round(factor * 120), Math.floor(w * 120 / 320), Math.floor(h * 120 / 200));
    return { width: w, height: h, scale: Math.max(1, units / 120) };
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

export function fitViewer() {
    const viewer = viewerWindow();
    const root = viewer.document.getElementById('app');
    const style = root && viewer.getComputedStyle(root);
    const reserved = name => parseFloat(style?.getPropertyValue(name)) || 0;
    return fitDesktop(viewer.innerWidth - reserved('--ivnc-sidebar-width'),
        viewer.innerHeight - reserved('--ivnc-toolbar-height'), viewer.devicePixelRatio);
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
const wishKey = id => 'ivnc.display-auto-fit.v1:' + desktopKey(id);
export const wantsFit = id => read(wishKey(id)) === '1';

// Only explicit actions change the preference. Undoing a fit must not save a
// temporary size, even if the previous selection belonged to another viewer.
export async function changeDesktop(id, previous, action, selection) {
    const fit = action === 'fit';
    const { changing } = pagePreferences();
    changing.add(id);
    try {
        if (fit) {
            selection = fitViewer();
            if (previous.base) selection.fit = deviceId();
        }
        const state = await putDesktop(id, selection, previous.revision);
        if (previous.base) write(wishKey(id), fit ? '1' : null);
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

function deviceSelection(id, state) {
    if (!wantsFit(id)) return state.fit && state.fit !== deviceId() ? { base: true } : null;
    const target = fitViewer();
    const near = (value, desired) => Math.abs(value - desired) <= desired * 0.1;
    if (near(state.scale, target.scale)
        && near(state.desktop.width / state.scale, target.width / target.scale)
        && near(state.desktop.height / state.scale, target.height / target.scale)) return null;
    return { ...target, fit: deviceId() };
}

// An arrival can precede the first display message or a pending transaction.
// Only that arrival can spend its two attempts. Broadcasts cannot start one.
export function watchDeviceFit(update) {
    let scope, last, arrival, armed = false, child;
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
            listen(child, false);
            listen(document, false);
            window.removeEventListener('focus', arrive);
            document.removeEventListener('visibilitychange', arrive);
        },
    };
}
