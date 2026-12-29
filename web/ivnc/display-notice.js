import { getLang, onLangChange } from './lib/i18n.js?v=1';
import { applyDesktop, desktopSelection, fitViewer } from './display-fit.mjs';

const copy = {
    en: {
        small: 'The picture is small on this screen', fit: 'Fit to this screen',
        shared: 'Changes the desktop for all connections.', close: 'Close',
        applied: 'Desktop fitted to this screen', undo: 'Undo', busy: 'Applying…',
        conflict: 'This desktop changed. Check its current settings before trying again.',
        failed: 'Could not change the desktop. Check Settings and try again.',
    },
    zh: {
        small: '画面在此屏幕上显示较小', fit: '适配此屏幕',
        shared: '更改会影响此桌面的所有连接。', close: '关闭',
        applied: '桌面已适配此屏幕', undo: '撤销', busy: '正在应用…',
        conflict: '桌面已变更，请核对当前设置后重试。',
        failed: '无法更改桌面，请检查设置后重试。',
    },
};
const seen = new Set();
function firstVisit(key) {
    if (seen.has(key)) return false;
    seen.add(key);
    try {
        if (localStorage.getItem(key)) return false;
        localStorage.setItem(key, '1');
    } catch (_) {} // Once per page when storage is unavailable.
    return true;
}

export function isDesktopPage() {
    const params = new URLSearchParams(location.search);
    return window === window.top && !window.__IVNC_APP_VIEW__ && !window.__IVNC_EMBED__
        && ['/', '/index.html'].includes(location.pathname)
        && params.get('embed') !== '1' && params.get('preview') !== '1';
}

// Only the managing page chooses the scope. Child pages can signal a layout
// change, but never supply an application id, a revision or an action.
export function createFitNotice(streams, mainHasWindows) {
    if (!isDesktopPage() || window.__IVNC_UI_CONFIG__?.features?.console !== true) return null;

    const box = document.createElement('div');
    box.className = 'display-notice allow-native-input';
    box.innerHTML = `<span role="status" aria-live="polite"></span>
        <button type="button" class="display-notice-action" aria-describedby="display-notice-hint"></button>
        <button type="button" class="display-notice-close">×</button>
        <small id="display-notice-hint"></small>`;
    const [message, action, close, hint] = box.children;
    let notice = null, dismissTimer, pointerOver = false;

    function target() {
        const owner = streams.coversDesktop() ? streams.localDisplay() : { id: '', view: window };
        if (!owner || (!owner.id && !mainHasWindows())) return null;
        const { id, view } = owner;
        const state = view.__ivncDisplayState;
        if (!state?.desktop || state.locked !== false || !state.scale) return null;
        // Undefined in the view of an older version, which cannot tell.
        return { id, state, video: view.document.getElementById('stream'), empty: !!id && view.__ivncHasWindows === false };
    }

    function dismiss() {
        clearTimeout(dismissTimer);
        pointerOver = false;
        notice = null;
        box.remove();
    }

    function scheduleDismiss() {
        clearTimeout(dismissTimer);
        if (notice?.status !== 'applied' || pointerOver || box.contains(document.activeElement)) return;
        dismissTimer = setTimeout(dismiss, 15_000);
    }

    function paint() {
        if (!notice) return;
        const strings = copy[getLang()];
        message.textContent = strings[notice.status];
        close.setAttribute('aria-label', strings.close);
        hint.textContent = strings.shared;
        action.textContent = notice.previous ? strings.undo : strings.fit;
        action.hidden = hint.hidden = ['conflict', 'failed'].includes(notice.status);
        // Keep keyboard focus on the same button when its action becomes Undo.
        action.setAttribute('aria-disabled', String(notice.status === 'busy'));
        if (!box.isConnected) document.body.appendChild(box);
    }

    function update() {
        const active = target();
        if (!active || active.id !== notice?.id) dismiss();
        if (!active || document.hidden) return;
        const { id, state, video } = active;
        if (notice?.status === 'busy') return;
        if (state.pending) return dismiss();
        if (notice && state.revision > notice.revision && ['small', 'applied'].includes(notice.status)) dismiss();
        if (notice && notice.status !== 'small') return;
        if (!video?.videoWidth || !video.videoHeight) return;
        const { width, height } = video.getBoundingClientRect();
        const ratio = Math.min(width / state.desktop.width, height / state.desktop.height) * state.scale;
        if (!(ratio > 0 && ratio < 0.5)) return dismiss();
        if (!notice && !active.empty && firstVisit('ivnc.display-fit.v1:' + (id ? 'app:' + id : 'main'))) {
            notice = { id, status: 'small', revision: state.revision };
            paint();
        }
    }

    action.onclick = async () => {
        const current = notice, active = target();
        if (!current || current.status === 'busy' || !active || active.state.pending || active.id !== current.id) return;
        const undo = current.previous;
        const previous = desktopSelection(active.state);
        clearTimeout(dismissTimer);
        current.status = 'busy';
        paint();
        try {
            const result = await applyDesktop(current.id, undo || fitViewer(), current.revision);
            if (notice !== current) return;
            if (undo || result.revision === current.revision) return dismiss();
            current.previous = previous;
            current.revision = result.revision;
            current.status = 'applied';
        } catch (error) {
            if (notice !== current) return;
            current.status = error.status === 409 ? 'conflict' : 'failed';
        }
        paint();
        update();
        scheduleDismiss();
    };
    close.onclick = dismiss;
    // A click needn't leave focus on Undo after the pointer moves away.
    // Keyboard users keep focus on the same button and can undo immediately.
    action.addEventListener('mousedown', event => event.preventDefault());
    box.addEventListener('pointerenter', () => { pointerOver = true; clearTimeout(dismissTimer); });
    box.addEventListener('pointerleave', () => { pointerOver = false; scheduleDismiss(); });
    box.addEventListener('focusin', () => clearTimeout(dismissTimer));
    box.addEventListener('focusout', scheduleDismiss);
    box.addEventListener('keydown', event => { if (event.key === 'Escape') dismiss(); });
    const unsubscribe = onLangChange(paint);
    document.addEventListener('visibilitychange', update);
    return {
        update,
        destroy() {
            document.removeEventListener('visibilitychange', update);
            unsubscribe();
            dismiss();
        },
    };
}
