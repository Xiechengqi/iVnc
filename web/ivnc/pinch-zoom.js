import { localized, onLangChange } from './lib/i18n.js?v=1';

// Only the magnification and the picture fractions at the centre survive a gesture.
export function createPinchZoom({ root, container, overlay, cancelTouch, layout }) {
    const zoom = { x: .5, y: .5, display, destroy };
    let scale = 1, active = true, kind, start;
    const events = new AbortController();
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'allow-native-input';
    button.style.cssText = `position:absolute; z-index:5; top:max(10px,env(safe-area-inset-top));
        right:max(10px,env(safe-area-inset-right)); min-width:44px; min-height:44px; padding:0 14px;
        border:1px solid #ffffff55; border-radius:10px; background:#172332e6; color:white;
        font:600 15px system-ui,sans-serif; cursor:pointer; touch-action:manipulation`;
    function translate() {
        button.textContent = localized('还原', 'Reset');
        button.setAttribute('aria-label', localized('还原画面大小', 'Reset picture size'));
    }
    translate();
    const unsubscribe = onLangChange(translate);
    button.addEventListener('click', event => {
        event.stopPropagation();
        reset();
    }, { signal: events.signal });

    // An inert preview uses the full picture without changing its saved zoom.
    function display(isActive) {
        active = isActive;
        if (!active) start = kind = null;
        if (!active || scale === 1) button.remove();
        else if (!button.parentNode) root.append(button);
        return active ? scale : 1;
    }

    function reset() {
        scale = 1;
        zoom.x = zoom.y = .5;
        layout();
    }

    function move(x, y, distance) {
        const area = container.getBoundingClientRect();
        if (!area.width || !area.height) return;
        scale = Math.max(1, Math.min(4, start.scale * distance / start.distance));
        // Keep the original picture point under the moving midpoint, even
        // when several small moves were held back before deciding to zoom.
        const ratio = scale / start.scale;
        const center = (offset, point, span, size) => {
            const edge = Math.min(.5, span / (2 * size * ratio));
            const fraction = (offset + (span / 2 - point) / ratio) / size;
            return Math.max(edge, Math.min(1 - edge, fraction));
        };
        zoom.x = center(start.x - start.box.left, x - area.left, area.width, start.box.width);
        zoom.y = center(start.y - start.box.top, y - area.top, area.height, start.box.height);
        layout();
    }

    function touch(event) {
        if (!active) return;
        const { type } = event;
        // touches spans the whole document. targetTouches misses the black bars.
        const touches = Array.from(event.touches).filter(t => container.contains(t.target));
        const pair = touches.length === 2;
        if (!pair) start = null;
        if (pair && kind !== 'scroll') {
            const [a, b] = touches;
            const x = (a.clientX + b.clientX) / 2, y = (a.clientY + b.clientY) / 2;
            const distance = Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY);
            if (!start) {
                const box = overlay.getBoundingClientRect();
                if (!box.width || !box.height) return;
                start = { x, y, distance: Math.max(1, distance), box, scale };
            }
            if (!kind) {
                const drift = Math.hypot(x - start.x, y - start.y);
                const spread = Math.abs(distance - start.distance);
                if (scale > 1 || (spread >= 12 && spread > drift)) {
                    kind = 'zoom';
                    cancelTouch?.();
                } else if (drift >= 10) kind = 'scroll';
            }
            if (kind === 'zoom' && type === 'touchmove') move(x, y, distance);
        }
        if (kind === 'zoom' || (!kind && pair && type === 'touchmove')) {
            event.stopPropagation();
            event.preventDefault();
        }
        if (!touches.length) {
            if (kind === 'zoom' && scale < 1.05) reset();
            kind = null;
        }
    }
    for (const type of ['touchstart', 'touchmove', 'touchend', 'touchcancel']) {
        container.addEventListener(type, touch, { capture: true, passive: false, signal: events.signal });
    }
    function destroy() {
        events.abort();
        unsubscribe();
        button.remove();
    }
    return zoom;
}
