import { getLang, onLangChange } from './lib/i18n.js?v=1';
import { changeDesktop, desktopKey, wantsFit, watchDeviceFit } from './display-fit.mjs';

const copy = {
    en: {
        small: 'The picture is small on this screen', fit: 'Fit to this screen',
        mismatch: 'The picture does not match this screen',
        hint: 'For this device. Other devices return to their own size when they open it.',
        shared: 'Changes the desktop for all connections.', close: 'Close',
        applied: 'Desktop fitted to this screen', undo: 'Undo', busy: 'Applying…',
        conflict: 'This desktop changed. Check its current settings before trying again.',
        failed: 'Could not change the desktop. Check Settings and try again.',
    },
    zh: {
        small: '画面在此屏幕上显示较小', fit: '适配此屏幕',
        mismatch: '画面与此屏幕的形状不符',
        hint: '只影响此设备的使用，其他设备打开时会恢复各自的大小。',
        shared: '更改会影响此桌面的所有连接。', close: '关闭',
        applied: '桌面已适配此屏幕', undo: '撤销', busy: '正在应用…',
        conflict: '桌面已变更，请核对当前设置后重试。',
        failed: '无法更改桌面，请检查设置后重试。',
    },
};
const noticeKey = id => 'ivnc.display-fit.v2:' + desktopKey(id);
const seen = new Set();
function firstVisit(key) {
    if (seen.has(key)) return false;
    seen.add(key);
    try {
        if (localStorage.getItem(key)) return false;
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
export function createFitNotice(streams, mainWindowCount) {
    if (!isDesktopPage() || window.__IVNC_UI_CONFIG__?.features?.console !== true) return null;

    const box = document.createElement('div');
    box.className = 'display-notice allow-native-input';
    box.innerHTML = `<span role="status" aria-live="polite"></span>
        <button type="button" class="display-notice-action" aria-describedby="display-notice-hint"></button>
        <button type="button" class="display-notice-close">×</button>
        <small id="display-notice-hint"></small>`;
    const [message, action, close, hint] = box.children;
    let notice = null, dismissTimer, pointerOver = false;
    const arrivals = watchDeviceFit(update);

    function target() {
        const owner = streams.coversDesktop() ? streams.localDisplay() : { id: '', view: window };
        // Wait until the first taskbar snapshot has selected any linked app.
        if (!owner || (!owner.id && mainWindowCount() == null)) return null;
        const { id, view } = owner;
        const state = view.__ivncDisplayState;
        if (!state?.desktop || state.locked !== false || !state.scale) return null;
        const empty = id ? view.__ivncHasWindows === false : !mainWindowCount();
        return { id, view, state, video: view.document.getElementById('stream'), empty };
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
        hint.textContent = notice.state.base ? strings.hint : strings.shared;
        action.textContent = notice.undo ? strings.undo : strings.fit;
        action.hidden = hint.hidden = ['conflict', 'failed'].includes(notice.status);
        // Keep keyboard focus on the same button when its action becomes Undo.
        action.setAttribute('aria-disabled', String(notice.status === 'busy'));
        if (!box.isConnected) document.body.appendChild(box);
    }

    function update() {
        const active = target();
        const adjusting = arrivals.observe(streams.coversDesktop() ? streams.activeId() : '', active);
        if (notice && (!active || active.id !== notice.id || active.state.runtime !== notice.state.runtime)) dismiss();
        if (!active || document.hidden || notice?.status === 'busy') return;
        const { id, state, video } = active;
        if (state.pending || adjusting || (!id && active.empty)) return dismiss();
        if (notice && state.revision > notice.state.revision) dismiss();
        if (notice && !['small', 'mismatch'].includes(notice.status)) return;
        if (state.base && (state.fit || wantsFit(id))) return dismiss();
        if (!video?.videoWidth || !video.videoHeight) return;
        if (state.encoded && (video.videoWidth !== state.encoded.width || video.videoHeight !== state.encoded.height)) return;
        const { width, height } = video.getBoundingClientRect();
        const area = video.parentElement.getBoundingClientRect();
        const ratio = Math.min(width / state.desktop.width, height / state.desktop.height) * state.scale;
        const small = ratio > 0 && ratio < 0.5;
        const mismatch = state.base && width * height > 0 && width * height < area.width * area.height / 2;
        if (!small && !mismatch) return dismiss();
        if (!notice && !active.empty && firstVisit(noticeKey(id))) {
            notice = { id, state, status: small ? 'small' : 'mismatch' };
            paint();
        }
    }

    action.onclick = async () => {
        const current = notice, active = target();
        if (!current || current.status === 'busy' || !active || active.state.pending || active.id !== current.id) return;
        clearTimeout(dismissTimer);
        current.status = 'busy';
        paint();
        try {
            const result = await changeDesktop(current.id, current.state, current.undo ? 'undo' : 'fit', current.undo);
            if (notice !== current) return;
            if (!result.undo) return dismiss();
            current.undo = result.undo;
            current.state = result.state;
            current.status = 'applied';
        } catch (error) {
            if (notice !== current) return;
            current.status = error.status === 409 ? 'conflict' : 'failed';
        }
        paint();
        update();
        scheduleDismiss();
    };
    close.onclick = () => {
        try { localStorage.setItem(noticeKey(notice.id), '1'); } catch (_) {}
        dismiss();
    };
    // A click needn't leave focus on Undo after the pointer moves away.
    // Keyboard users keep focus on the same button and can undo immediately.
    action.addEventListener('mousedown', event => event.preventDefault());
    box.addEventListener('pointerenter', () => { pointerOver = true; clearTimeout(dismissTimer); });
    box.addEventListener('pointerleave', () => { pointerOver = false; scheduleDismiss(); });
    box.addEventListener('focusin', () => clearTimeout(dismissTimer));
    box.addEventListener('focusout', scheduleDismiss);
    box.addEventListener('keydown', event => { if (event.key === 'Escape') dismiss(); });
    const unsubscribe = onLangChange(paint);
    return {
        update,
        destroy() {
            arrivals.destroy();
            unsubscribe();
            dismiss();
        },
    };
}
