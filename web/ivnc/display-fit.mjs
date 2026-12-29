// Only an explicit management action uses this calculation. The local video
// presentation mode, negotiated encoder size and visual viewport play no part.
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
export function fitViewer() {
    let viewer = window;
    try {
        if (window.parent.document.getElementById('app')) viewer = window.parent;
    } catch (_) {}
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

export async function applyDesktop(appId, selection, revision) {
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
