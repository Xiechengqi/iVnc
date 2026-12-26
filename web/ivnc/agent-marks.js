import { normalizedPicturePoint } from './lib/picture-geometry.js';

const LIFETIME = 8000;
const READING_TIME = 30000;
const MAX_MARKS = 12;
const reading = task => task?.state === 'done' || (task?.state === 'paused' && task.reason === 'question');

// Only the parent owns the clock. Frames can load or become visible partway through a mark.
export function createMarkControl({ client, overlay, streams }) {
    let task = client.state().task;
    let taskId, target, timer, readingUntil = 0, serial = 0;
    let marks = [];

    function sync() {
        if (!target) return;
        clearTimeout(timer);
        const now = Date.now();
        marks = marks.filter(mark => mark.expires > now);
        const api = streams();
        if (target.desktop) overlay?.marks(api?.coversDesktop() ? [] : marks);
        else api?.agentMarks(target.app, marks);
        if (!marks.length) {
            target = null;
            return;
        }
        timer = setTimeout(sync, Math.min(...marks.map(mark => mark.expires)) - now);
    }

    function clear() {
        marks = [];
        sync();
    }

    function update(message) {
        const now = Date.now();
        if (message.type === 'task' || message.type === 'snapshot') {
            const next = message.task;
            const extend = reading(next) && (!reading(task) || task.id !== next.id);
            task = next;
            if (extend) readingUntil = now + READING_TIME;
            if (!task || task.id !== taskId || (task.state !== 'running' && !reading(task))) {
                clear();
            } else if (extend) {
                for (const mark of marks) if (mark.expires > now) mark.expires = readingUntil;
                sync();
            }
            return;
        }
        if (message.type !== 'annotate') return;
        const next = message.target;
        if (next?.desktop !== true && typeof next?.app !== 'string') return;
        // An event can precede the first rate-limited view of a new task.
        const id = message.task_id ?? task?.id;
        if (id < task?.id) return;
        if (message.kind === 'clear') {
            if (taskId === id && target?.app === next.app) clear();
            return;
        }
        if (task?.id === id && task && task.state !== 'running' && !reading(task)) return;
        if (id !== taskId || target?.app !== next.app) clear();
        taskId = id;
        target = next;
        const expires = task?.id === id && reading(task) ? readingUntil : now + LIFETIME;
        marks.push({ ...message, serial: ++serial, expires });
        marks = marks.slice(-MAX_MARKS);
        sync();
    }

    document.addEventListener('visibilitychange', sync);
    return {
        update, sync,
        dismiss(app, through) {
            if (!target || target.app !== app) return;
            marks = marks.filter(mark => mark.serial > through);
            sync();
        },
        destroy() {
            document.removeEventListener('visibilitychange', sync);
            clear();
        },
    };
}

const CSS = `
.agent-marks {
    position: absolute; z-index: 4; pointer-events: none; overflow: hidden;
    user-select: none; -webkit-user-select: none; color: #2055dc;
}
.agent-marks svg { position: absolute; inset: 0; width: 100%; height: 100%; }
.agent-marks g { fill: none; stroke-linecap: round; stroke-linejoin: round; }
.agent-marks g > :first-child { stroke: white; stroke-width: 6; }
.agent-marks g > :last-child { stroke: currentColor; stroke-width: 3; }
.agent-marks g[data-kind="text"] > :last-child { fill: currentColor; }
.agent-mark-label {
    position: absolute; box-sizing: border-box; width: max-content; padding: 5px 10px;
    overflow-wrap: anywhere; overflow: hidden; white-space: normal; text-align: start;
    font: 600 14px/19px system-ui, sans-serif; color: white; background: #2055dc;
    border: 1.5px solid white; border-radius: 9px; box-shadow: 0 2px 5px #0b19364d;
}
@media (prefers-reduced-motion: no-preference) {
    .agent-marks g, .agent-mark-label { animation: agent-mark-in 140ms ease-out; }
}
@keyframes agent-mark-in { from { opacity: 0; } to { opacity: 1; } }
`;

function shapeGeometry(mark, geometry, origin) {
    const point = (x, y) => {
        const p = normalizedPicturePoint(geometry, x, y);
        return [p.x - origin.x, p.y - origin.y];
    };
    if (mark.kind === 'circle' || mark.kind === 'text') {
        const [cx, cy] = point(mark.x, mark.y);
        const r = mark.kind === 'text' ? 3 : mark.r * geometry.contentW;
        return { attrs: { cx, cy, r }, bounds: [cx - r, cy - r, cx + r, cy + r] };
    }
    const [x1, y1] = point(mark.x1, mark.y1), [x2, y2] = point(mark.x2, mark.y2);
    const bounds = [Math.min(x1, x2), Math.min(y1, y2), Math.max(x1, x2), Math.max(y1, y2)];
    if (mark.kind === 'box') {
        const attrs = { x: bounds[0], y: bounds[1], width: bounds[2] - bounds[0], height: bounds[3] - bounds[1], rx: 4 };
        return { attrs, bounds };
    }
    const length = Math.hypot(x2 - x1, y2 - y1);
    const scale = Math.min(.6, 14 / length);
    const dx = (x2 - x1) * scale, dy = (y2 - y1) * scale;
    const d = `M ${x1} ${y1} L ${x2} ${y2} M ${x2 - dx - dy / 2} ${y2 - dy + dx / 2} L ${x2} ${y2} L ${x2 - dx + dy / 2} ${y2 - dy - dx / 2}`;
    return { attrs: { d }, bounds, tail: [x1, y1] };
}

function visiblePicture(root) {
    const box = root.getBoundingClientRect();
    const win = root.ownerDocument.defaultView;
    const frame = win.frameElement?.getBoundingClientRect();
    const page = frame ? win.parent : win;
    const visual = page.visualViewport;
    const left = (visual?.offsetLeft || 0) - box.left - (frame?.left || 0);
    const top = (visual?.offsetTop || 0) - box.top - (frame?.top || 0);
    const keyboard = page.document.querySelector('.ivnc-virtual-keyboard:not([hidden]):not(.free)');
    const bottom = keyboard ? keyboard.getBoundingClientRect().top - box.top - (frame?.top || 0) : Infinity;
    return [Math.max(0, left) + 5, Math.max(0, top) + 5,
        Math.min(box.width, left + (visual?.width || page.innerWidth)) - 5,
        Math.min(box.height, top + (visual?.height || page.innerHeight), bottom) - 5];
}

function overlaps(a, b) {
    return a[0] < b[2] + 4 && a[2] + 4 > b[0] && a[1] < b[3] + 4 && a[3] + 4 > b[1];
}

function positionLabel({ label, bounds, tail }, visible, shapes, placed) {
    const [left, top, right, bottom] = visible;
    const { width, height } = label.getBoundingClientRect();
    const [x1, y1, x2, y2] = bounds;
    const [x, y] = tail || [(x1 + x2) / 2, (y1 + y2) / 2];
    const candidates = [
        [x - width / 2, y2 + 9], [x - width / 2, y1 - 9 - height],
        [x2 + 9, y - height / 2], [x1 - 9 - width, y - height / 2],
    ];
    for (const other of placed) {
        candidates.push([other[0], other[3] + 6], [other[0], other[1] - 6 - height]);
    }
    let best, score = Infinity;
    for (const [cx, cy] of candidates) {
        const l = Math.max(left, Math.min(cx, right - width));
        const t = Math.max(top, Math.min(cy, bottom - height));
        const rect = [l, t, l + width, t + height];
        const cost = placed.filter(r => overlaps(rect, r)).length * 100000
            + (overlaps(rect, bounds) ? 50000 : 0)
            + shapes.filter(r => overlaps(rect, r)).length * 5000
            + Math.round(Math.hypot(l + width / 2 - x, t + height / 2 - y));
        if (cost < score) { best = rect; score = cost; }
    }
    label.style.left = best[0] + 'px';
    label.style.top = best[1] + 'px';
    placed.push(best);
}

export function createMarkLayer(host, inputElement, onDismiss) {
    const doc = host.ownerDocument;
    const svg = name => doc.createElementNS('http://www.w3.org/2000/svg', name);
    if (!doc.getElementById('ivnc-agent-mark-styles')) {
        const style = doc.createElement('style');
        style.id = 'ivnc-agent-mark-styles';
        style.textContent = CSS;
        doc.head.appendChild(style);
    }
    const root = doc.createElement('div');
    root.className = 'agent-marks';
    root.setAttribute('aria-hidden', 'true');
    root.inert = true;
    const canvas = svg('svg');
    canvas.setAttribute('focusable', 'false');
    root.append(canvas);
    host.append(root);
    const items = new Map();

    function update(marks) {
        for (const [id, item] of items) {
            if (marks.some(mark => mark.serial === id)) continue;
            item.group.remove();
            item.label?.remove();
            items.delete(id);
        }
        for (const mark of marks) {
            if (items.has(mark.serial)) continue;
            const group = svg('g');
            group.dataset.kind = mark.kind;
            const tag = mark.kind === 'box' ? 'rect' : mark.kind === 'arrow' ? 'path' : 'circle';
            group.append(svg(tag), svg(tag));
            canvas.append(group);
            let label;
            if (mark.label) {
                label = doc.createElement('div');
                label.className = 'agent-mark-label';
                label.dir = 'auto';
                label.textContent = mark.label;
                root.append(label);
            }
            items.set(mark.serial, { mark, group, label });
        }
    }

    function layout(geometry) {
        root.hidden = !geometry;
        if (!geometry) return;
        const origin = normalizedPicturePoint(geometry, 0, 0);
        const hostBox = host.getBoundingClientRect();
        Object.assign(root.style, {
            left: origin.x - hostBox.left + 'px', top: origin.y - hostBox.top + 'px',
            width: geometry.contentW + 'px', height: geometry.contentH + 'px',
        });
        const visible = visiblePicture(root), shapes = [], labels = [];
        const width = visible[2] - visible[0], height = visible[3] - visible[1];
        for (const { mark, group, label } of items.values()) {
            const { attrs, bounds, tail } = shapeGeometry(mark, geometry, origin);
            for (const node of group.children) {
                for (const [key, value] of Object.entries(attrs)) node.setAttribute(key, value);
            }
            shapes.push(bounds);
            if (!label) continue;
            label.hidden = width < 24 || height < 24;
            label.style.maxWidth = Math.min(240, width) + 'px';
            label.style.maxHeight = height + 'px';
            if (!label.hidden) labels.push({ label, bounds, tail });
        }
        const placed = [];
        for (const item of labels) positionLabel(item, visible, shapes, placed);
    }

    function dismiss() {
        const through = Array.from(items.keys()).at(-1);
        if (through == null) return;
        update([]);
        onDismiss(through);
    }
    const events = ['pointerdown', 'mousedown', 'wheel'];
    for (const name of events) inputElement.addEventListener(name, dismiss, { capture: true, passive: true });
    return {
        update, layout, dismiss,
        destroy() {
            for (const name of events) inputElement.removeEventListener(name, dismiss, true);
            root.remove();
        },
    };
}
