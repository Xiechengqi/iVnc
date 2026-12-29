// Live preview popup for toolbar application tabs. Mouse hover only; the
// popup never takes focus or forwards input, and sources are read-only.
import { getLang, onLangChange } from './lib/i18n.js?v=1';
import { getHoverPreview, onHoverPreviewChange } from './hover-preview-preference.mjs';

const STRINGS = {
    zh: { loading: '正在加载预览…', minimized: '已最小化', closed: '窗口已关闭', unavailable: '暂时无法预览',
        unsupported: '此应用来源不支持实时预览' },
    en: { loading: 'Loading preview…', minimized: 'Minimized', closed: 'Window closed', unavailable: 'Preview unavailable',
        unsupported: 'This application source does not support live previews' },
};
const tr = key => STRINGS[getLang()][key];

export const HOVER_OPEN_MS = 450;
export const HOVER_CLOSE_MS = 200;
// Once a preview was just shown, moving to a neighbouring tab switches at once.
export const HOVER_SWITCH_MS = 400;
const WIDTH = 280, MAX_HEIGHT = 180, PLACEHOLDER_HEIGHT = 158;
const VIDEO_INTERVAL_MS = 66;
const WINDOW_INTERVAL_MS = 200;
const FINE_POINTER = '(hover: hover) and (pointer: fine)';

const wait = (ms, signal) => new Promise(resolve => {
    const timer = setTimeout(resolve, ms);
    signal.addEventListener('abort', () => { clearTimeout(timer); resolve(); }, { once: true });
});

// Server-rendered thumbnails of one compositor window (~5 fps; 204 when unchanged).
export function windowPreviewSource(key, fetchImpl = (...args) => fetch(...args)) {
    let since = null, size = '', shown = false;
    return {
        interval: WINDOW_INTERVAL_MS,
        async frame(signal) {
            if (window.__ivncRecovery?.offline) return { unchanged: true };
            const dpr = Math.min(2, window.devicePixelRatio || 1);
            const w = Math.round(WIDTH * dpr), h = Math.round(MAX_HEIGHT * dpr);
            if (size !== `${w}x${h}`) { size = `${w}x${h}`; since = null; }
            const query = new URLSearchParams({ w, h });
            if (since !== null) query.set('since', since);
            const response = await fetchImpl(`/api/windows/${encodeURIComponent(key)}/preview?${query}`, { cache: 'no-store', signal });
            const minimized = response.headers.get('X-Ivnc-Window-Minimized') === '1';
            const note = minimized ? tr('minimized') : '';
            if (response.status === 404) return { text: tr('closed') };
            if (response.status === 204) return { unchanged: true, note };
            if (!response.ok) return shown ? { unchanged: true } : { text: tr(response.status === 409 || response.status === 503 ? 'loading' : 'unavailable') };
            const image = await createImageBitmap(await response.blob());
            since = response.headers.get('X-Ivnc-Preview-Seq');
            shown = true;
            return { image, width: image.width, height: image.height, note, owned: true };
        },
        dispose() {},
    };
}

// A stream application's existing embedded video, opened on demand by app-streams.
export function streamPreviewSource(handle) {
    return {
        interval: VIDEO_INTERVAL_MS,
        async frame() {
            const note = handle.notice?.();
            const video = handle.video();
            if (video) return { image: video, width: video.videoWidth, height: video.videoHeight, note };
            return { text: note || handle.status() || tr('loading') };
        },
        dispose() { handle.release(); },
    };
}

export function staticPreviewSource(text) {
    return { interval: 0, async frame() { return { text: text || tr('unsupported') }; }, dispose() {} };
}

export function createHoverPreview({ host, sourceFor, onActivate, blocked = () => false, titleFor = entry => entry.title || '' }) {
    const panel = document.createElement('div');
    panel.className = 'toolbar-hover-preview';
    panel.hidden = true;
    panel.setAttribute('aria-hidden', 'true');
    const heading = document.createElement('div');
    heading.className = 'toolbar-hover-preview-title';
    const dot = document.createElement('span');
    const label = document.createElement('span');
    label.className = 'toolbar-hover-preview-label';
    heading.append(dot, label);
    const body = document.createElement('div');
    body.className = 'toolbar-hover-preview-body';
    const canvas = document.createElement('canvas');
    const status = document.createElement('span');
    status.className = 'toolbar-hover-preview-status';
    body.append(canvas, status);
    panel.append(heading, body);
    host.appendChild(panel);
    const context = canvas.getContext('2d', { alpha: false });
    const events = new AbortController();
    const listen = (target, type, handler, options = {}) => target.addEventListener(type, handler, { ...options, signal: events.signal });
    const pointer = window.matchMedia?.(FINE_POINTER);

    let target = null, openTimer = null, closeTimer = null, closedAt = -Infinity, destroyed = false;

    const allowed = () => !destroyed && getHoverPreview() && (pointer ? pointer.matches : true) && !document.hidden && !blocked();

    function describe(entry) {
        label.textContent = entry.label;
        dot.className = `taskbar-app-dot ${entry.dot || (entry.running === false ? 'ended' : 'connected')}`;
    }

    function size(width, height) {
        const ratio = width > 0 && height > 0 ? width / height : WIDTH / PLACEHOLDER_HEIGHT;
        const cssHeight = Math.max(60, Math.min(MAX_HEIGHT, Math.round(WIDTH / ratio)));
        const dpr = Math.min(2, window.devicePixelRatio || 1);
        const w = Math.round(WIDTH * dpr), h = Math.round(cssHeight * dpr);
        if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; }
        body.style.height = `${cssHeight}px`;
    }

    function place() {
        if (!target) return;
        const anchor = target.node.getBoundingClientRect(), rect = host.getBoundingClientRect();
        const width = panel.offsetWidth;
        const left = Math.max(8, Math.min(window.innerWidth - width - 8, anchor.left + anchor.width / 2 - width / 2));
        panel.style.left = `${left - rect.left}px`;
    }

    function draw(t, result) {
        if (result.unchanged) {
            if (result.note !== undefined && t.drawn) status.textContent = result.note;
            status.hidden = !status.textContent;
            return;
        }
        if (!result.image) {
            if (!t.drawn) size(0, 0);
            status.textContent = result.text || '';
            status.hidden = !status.textContent;
            body.classList.toggle('empty', !t.drawn);
            return;
        }
        const { image, width, height } = result;
        size(width, height);
        const scale = Math.min(canvas.width / width, canvas.height / height);
        const w = width * scale, h = height * scale;
        context.fillStyle = '#0b0f14';
        context.fillRect(0, 0, canvas.width, canvas.height);
        try { context.drawImage(image, (canvas.width - w) / 2, (canvas.height - h) / 2, w, h); } catch (_) {}
        if (result.owned) image.close?.();
        t.drawn = true;
        body.classList.remove('empty');
        status.textContent = result.note || '';
        status.hidden = !status.textContent;
        place();
    }

    async function run(t) {
        while (target === t) {
            let result;
            try { result = await t.source.frame(t.controller.signal); }
            catch (error) {
                if (target !== t) return;
                result = error?.name === 'AbortError' ? { unchanged: true } : t.drawn ? { unchanged: true } : { text: tr('unavailable') };
            }
            if (target !== t) { if (result?.owned) result.image.close?.(); return; }
            draw(t, result);
            if (!t.source.interval) return;
            await wait(t.source.interval, t.controller.signal);
        }
    }

    function show(node) {
        clearTimeout(openTimer); openTimer = null;
        clearTimeout(closeTimer); closeTimer = null;
        if (!node.isConnected || !allowed()) return;
        const source = sourceFor(node._entry);
        if (!source) { hide(); return; }
        stop();
        target = { node, key: node._entry.key, source, controller: new AbortController(), drawn: false };
        node.title = '';
        describe(node._entry);
        status.textContent = tr('loading'); status.hidden = false;
        body.classList.add('empty');
        size(0, 0);
        panel.hidden = false;
        place();
        run(target);
    }

    function stop() {
        if (!target) return;
        const t = target;
        target = null;
        t.controller.abort();
        try { t.source.dispose(); } catch (_) {}
        if (t.node.isConnected && t.node._entry) t.node.title = titleFor(t.node._entry);
        closedAt = performance.now();
    }

    function hide() {
        clearTimeout(openTimer); clearTimeout(closeTimer);
        openTimer = closeTimer = null;
        stop();
        panel.hidden = true;
    }

    function scheduleClose() {
        clearTimeout(closeTimer);
        closeTimer = setTimeout(hide, HOVER_CLOSE_MS);
    }

    listen(panel, 'pointerenter', () => { clearTimeout(closeTimer); closeTimer = null; });
    listen(panel, 'pointerleave', event => { if (event.pointerType === 'mouse') scheduleClose(); });
    listen(panel, 'pointerdown', event => { event.preventDefault(); event.stopPropagation(); });
    listen(panel, 'click', event => {
        event.preventDefault(); event.stopPropagation();
        const node = target?.node;
        hide();
        if (node?.isConnected) onActivate(node);
    });
    listen(document, 'pointerdown', event => { if (!panel.contains(event.target)) hide(); }, { capture: true });
    listen(document, 'keydown', event => { if (event.key === 'Escape') hide(); }, { capture: true });
    listen(document, 'visibilitychange', () => { if (document.hidden) hide(); });
    listen(window, 'blur', hide);
    listen(window, 'resize', place);
    if (pointer?.addEventListener) listen(pointer, 'change', () => { if (!pointer.matches) hide(); });
    const unpreference = onHoverPreviewChange(enabled => { if (!enabled) hide(); });
    const untranslate = onLangChange(() => { if (target) describe(target.node._entry); });

    return {
        // Called for every mouse pointerover on a tab.
        hover(node, eligible) {
            if (!allowed() || !eligible) {
                if (target || openTimer) hide();
                return;
            }
            clearTimeout(closeTimer); closeTimer = null;
            if (target?.node === node) return;
            clearTimeout(openTimer); openTimer = null;
            if (target || performance.now() - closedAt < HOVER_SWITCH_MS) show(node);
            else openTimer = setTimeout(() => show(node), HOVER_OPEN_MS);
        },
        leave() {
            clearTimeout(openTimer); openTimer = null;
            if (target) scheduleClose();
        },
        hide,
        place,
        isShowing: key => target?.key === key,
        // Entries are rebuilt on every taskbar update.
        sync(isEligible) {
            if (!target) return;
            if (!target.node.isConnected || !target.node._entry || target.node._entry.key !== target.key || !isEligible(target.node._entry)) hide();
            // A status card may become a live view once its app connects.
            else if (!target.source.interval) show(target.node);
            else { describe(target.node._entry); place(); }
        },
        destroy() {
            destroyed = true;
            hide(); events.abort(); unpreference(); untranslate(); panel.remove();
        },
    };
}
