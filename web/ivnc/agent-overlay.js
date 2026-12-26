// DOM cursor of AI operation. It is deliberately not part of the video or the
// input surface: remote screenshots, hit testing and cursor styles stay unchanged.
import { normalizedPicturePoint, pictureGeometry } from './lib/picture-geometry.js';
import { createMarkControl, createMarkLayer } from './agent-marks.js';

const HIDE_AFTER_MS = 3000;
const CURSOR_CSS = `
.agent-cursor {
    position: absolute;
    left: 0;
    top: 0;
    z-index: 4;
    width: 0;
    height: 0;
    pointer-events: none;
    transition: transform 120ms linear;
    will-change: transform;
}
.agent-cursor[hidden] { display: none !important; }
.agent-cursor-dot {
    position: absolute;
    left: -9px;
    top: -9px;
    box-sizing: border-box;
    width: 18px;
    height: 18px;
    border: 2px solid rgba(255, 255, 255, .95);
    border-radius: 50% 50% 50% 4px;
    background: linear-gradient(135deg, #8b5cf6, #06b6d4);
    box-shadow: 0 0 0 1px rgba(15, 23, 42, .7), 0 0 10px rgba(34, 211, 238, .8);
    transform: rotate(-45deg);
}
.agent-cursor-dot::after {
    content: '';
    position: absolute;
    left: 5px;
    top: 5px;
    width: 4px;
    height: 4px;
    border-radius: 50%;
    background: white;
}
.agent-cursor-ring {
    position: absolute;
    left: -15px;
    top: -15px;
    box-sizing: border-box;
    width: 30px;
    height: 30px;
    border: 2px solid #67e8f9;
    border-radius: 50%;
    opacity: 0;
    transform: scale(.45);
}
.agent-cursor-ring.click { animation: agent-cursor-click 480ms ease-out; }
@keyframes agent-cursor-click {
    0% { opacity: .95; transform: scale(.45); }
    70% { opacity: .45; }
    100% { opacity: 0; transform: scale(1.25); }
}
@media (prefers-reduced-motion: reduce) {
    .agent-cursor { transition: none; }
    .agent-cursor-ring.click { animation: none; }
}
`;

export function createAgentCursorOverlay({ video, inputElement, container, displayState = () => null, hideAfter = HIDE_AFTER_MS, onDismiss = () => {} } = {}) {
    const doc = video?.ownerDocument || inputElement?.ownerDocument || container?.ownerDocument || document;
    const win = doc.defaultView || window;
    if (!doc.getElementById('ivnc-agent-cursor-styles')) {
        const style = doc.createElement('style');
        style.id = 'ivnc-agent-cursor-styles';
        style.textContent = CURSOR_CSS;
        doc.head.appendChild(style);
    }

    const root = doc.createElement('div');
    root.className = 'agent-cursor';
    root.hidden = true;
    root.setAttribute('aria-hidden', 'true');
    const ring = doc.createElement('div');
    ring.className = 'agent-cursor-ring';
    const dot = doc.createElement('div');
    dot.className = 'agent-cursor-dot';
    root.append(ring, dot);
    const host = container || inputElement?.parentElement || doc.body;
    host.appendChild(root);

    let point = null;
    let hideTimer = null;
    let disposed = false;
    let markLayer = null;

    function conceal() {
        point = null;
        root.hidden = true;
        ring.classList.remove('click');
        clearTimeout(hideTimer);
        hideTimer = null;
    }

    function position() {
        if ((!point && !markLayer) || disposed) return;
        const geometry = pictureGeometry(video, inputElement, displayState());
        markLayer?.layout(geometry);
        if (!point) return;
        const client = normalizedPicturePoint(geometry, point.x, point.y);
        if (!client) {
            root.hidden = true;
            return;
        }
        const hostRect = host.getBoundingClientRect();
        root.hidden = false;
        root.style.transform = `translate3d(${client.x - hostRect.left}px, ${client.y - hostRect.top}px, 0)`;
    }

    function cursor(update = {}) {
        if (disposed) return;
        const x = Number(update.x);
        const y = Number(update.y);
        if (!Number.isFinite(x) || !Number.isFinite(y)) return;
        point = { x, y };
        ring.classList.remove('click');
        if (update.kind === 'click') {
            void ring.offsetWidth;
            ring.classList.add('click');
        }
        position();
        clearTimeout(hideTimer);
        hideTimer = win.setTimeout(conceal, hideAfter);
    }

    const reposition = () => position();
    win.addEventListener('resize', reposition);
    host.addEventListener('transitionend', reposition);
    video?.addEventListener('resize', reposition);
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(reposition);
    if (video) observer?.observe(video);
    if (inputElement) observer?.observe(inputElement);

    return {
        cursor,
        marks(list) {
            if (disposed) return;
            if (!list.length) {
                markLayer?.destroy();
                markLayer = null;
                return;
            }
            markLayer ||= createMarkLayer(host, inputElement, onDismiss);
            markLayer.update(list);
            position();
        },
        input(message) {
            // IME commits and virtual keys need not fire a keydown.
            if (markLayer && /^(kd|t|ti),/.test(message)) markLayer.dismiss();
        },
        hide: conceal,
        layout: position,
        destroy() {
            if (disposed) return;
            disposed = true;
            conceal();
            markLayer?.destroy();
            win.removeEventListener('resize', reposition);
            host.removeEventListener('transitionend', reposition);
            video?.removeEventListener('resize', reposition);
            observer?.disconnect();
            root.remove();
        },
    };
}

const targetKey = target => target?.desktop === true ? 'desktop' : typeof target?.app === 'string' ? `app:${target.app}` : '';

export function createAgentCursorControl({ client, overlay, streams = () => null } = {}) {
    let cursorTarget = null;
    const streamApi = () => typeof streams === 'function' ? streams() : streams;
    const marks = createMarkControl({ client, overlay, streams: streamApi });
    const hideTarget = target => {
        if (!target) return true;
        if (target.desktop === true) {
            overlay?.hide();
            return true;
        }
        if (typeof target.app !== 'string') return true;
        return streamApi()?.agentCursor?.(target.app, { hidden: true }) !== false;
    };

    const offMessage = client.onMessage(message => {
        marks.update(message);
        if (message.type !== 'cursor') return;
        const target = message.target;
        // Cursor events can precede the rate-limited task view for a switch.
        if (cursorTarget && targetKey(cursorTarget) !== targetKey(target)) hideTarget(cursorTarget);
        if (target?.desktop === true) {
            cursorTarget = target;
            overlay?.cursor(message);
        } else if (typeof target?.app === 'string') {
            cursorTarget = target;
            streamApi()?.agentCursor?.(target.app, { x: message.x, y: message.y, kind: message.kind });
        }
    });
    const reconcile = () => {
        const state = client.state();
        const runningTarget = state?.task?.state === 'running' ? state.target : null;
        if (runningTarget?.desktop !== true) overlay?.hide();
        if (cursorTarget && targetKey(cursorTarget) !== targetKey(runningTarget) && hideTarget(cursorTarget)) {
            cursorTarget = null;
        }
    };
    const offState = client.onState(reconcile);

    return {
        sync() {
            reconcile();
            marks.sync();
        },
        dismissMarks: marks.dismiss,
        destroy() {
            offMessage();
            offState();
            marks.destroy();
            hideTarget(cursorTarget);
            cursorTarget = null;
        },
    };
}
