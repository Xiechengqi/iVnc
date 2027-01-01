import { getLang, onLangChange } from './lib/i18n.js?v=1';
import { changeDesktop, desktopKey, fitsAll, wantsFit, watchDeviceFit } from './display-fit.mjs';

const copy = {
    en: {
        small: 'The picture is small on this screen', fit: 'Fit to this screen',
        mismatch: 'The picture does not match this screen',
        hint: 'For all apps on this device; turn it off in Settings. Other devices return to their own size.',
        shared: 'Changes the desktop for all connections.', close: 'Close',
        applied: 'Desktop fitted to this screen', undo: 'Undo', busy: 'Applying…',
        conflict: 'This desktop changed. Check its current settings before trying again.',
        failed: 'Could not change the desktop. Check Settings and try again.',
    },
    zh: {
        small: '画面在此屏幕上显示较小', fit: '适配此屏幕',
        mismatch: '画面与此屏幕的形状不符',
        hint: '适用于此设备上的所有应用，可在设置中关闭。其他设备打开时会恢复各自的大小。',
        shared: '更改会影响此桌面的所有连接。', close: '关闭',
        applied: '桌面已适配此屏幕', undo: '撤销', busy: '正在应用…',
        conflict: '桌面已变更，请核对当前设置后重试。',
        failed: '无法更改桌面，请检查设置后重试。',
    },
};
const noticeKey = id => 'ivnc.display-fit.v2:' + desktopKey(id);
const moderateKey = 'ivnc.display-fit.v2:moderate';
const seen = new Set();
function firstVisit(key) {
    if (seen.has(key)) return false;
    // Device-wide advice follows the active desktop until the user answers.
    if (key !== moderateKey) seen.add(key);
    try {
        if (localStorage.getItem(key)) return false;
    } catch (_) {} // Once per page when storage is unavailable.
    return true;
}

function remember(key) {
    seen.add(key);
    try { localStorage.setItem(key, '1'); } catch (_) {}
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
    const features = window.__IVNC_UI_CONFIG__?.features;
    if (!isDesktopPage() || features?.console !== true) return null;

    const box = document.createElement('div');
    box.className = 'display-notice allow-native-input';
    box.innerHTML = `<span role="status" aria-live="polite"></span>
        <button type="button" class="display-notice-action" aria-describedby="display-notice-hint"></button>
        <button type="button" class="display-notice-close">×</button>
        <small id="display-notice-hint"></small>`;
    const [message, action, close, hint] = box.children;
    let notice = null, dismissTimer, pointerOver = false;
    const arrivals = watchDeviceFit(update, features.agent === true);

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

    function releaseTarget() {
        notice?.uploads?.disconnect();
        box.hidden = false;
        notice = null;
    }

    function dismiss() {
        clearTimeout(dismissTimer);
        pointerOver = false;
        releaseTarget();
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
        if (!box.isConnected) document.getElementById('app').appendChild(box);
    }

    function update() {
        const active = target();
        const adjusting = arrivals.observe(streams.coversDesktop() ? streams.activeId() : '', active);
        if (notice && (!active || active.id !== notice.id || active.state.runtime !== notice.state.runtime)) {
            // Keep unanswered device advice mounted if the next desktop also qualifies.
            if (notice.key === moderateKey && notice.status === 'small') releaseTarget();
            else dismiss();
        }
        if (active && !document.hidden && notice?.status !== 'busy') updateOffer(active, adjusting);
        if (!notice && box.isConnected) dismiss();
    }

    function updateOffer(active, adjusting) {
        const { id, state, video } = active;
        if (state.pending || adjusting || (!id && active.empty)) return dismiss();
        if (notice && state.revision > notice.state.revision) dismiss();
        if (notice && !['small', 'mismatch'].includes(notice.status)) return;
        if (active.empty && notice?.key === moderateKey) return dismiss();
        // With device fit on, even an opted-out desktop already has an answer.
        if (state.base && (state.fit || fitsAll() || wantsFit(id))) return dismiss();
        if (!video?.videoWidth || !video.videoHeight) return;
        if (state.encoded && (video.videoWidth !== state.encoded.width || video.videoHeight !== state.encoded.height)) return;
        const { width, height } = video.getBoundingClientRect();
        const area = video.parentElement.getBoundingClientRect();
        const logicalRatio = (w, h) => Math.min(w / state.desktop.width, h / state.desktop.height) * state.scale;
        const ratio = logicalRatio(width, height);
        const small = ratio > 0 && ratio < 0.5;
        const mismatch = state.base && width * height > 0 && width * height < area.width * area.height / 2;
        // The managing window includes the width temporarily taken by the sidebar,
        // even when the video itself is in a narrower application frame.
        const moderate = !mismatch && ratio >= 0.5 && ratio < 0.8 && logicalRatio(window.innerWidth, area.height) < 0.8;
        if (!small && !mismatch && !moderate) return dismiss();
        const key = moderate ? moderateKey : noticeKey(id);
        if (notice && notice.key !== key) dismiss();
        if (!notice && !active.empty && firstVisit(key)) {
            notice = { id, key, state, status: small || moderate ? 'small' : 'mismatch' };
            // Application uploads render inside the local frame, beyond the parent's :has().
            if (id) {
                const body = active.view.document.body;
                const sync = () => { box.hidden = !!body.querySelector('.upload-toast'); };
                notice.uploads = new MutationObserver(sync);
                notice.uploads.observe(body, { childList: true });
                sync();
            }
            paint();
        }
    }

    action.onclick = async () => {
        const current = notice, active = target();
        if (!current || current.status === 'busy' || !active || active.state.pending || active.id !== current.id) return;
        seen.add(current.key);
        clearTimeout(dismissTimer);
        current.status = 'busy';
        paint();
        try {
            const result = await changeDesktop(current.id, current.state, current.undo ? 'undo' : 'fit', current.undo, { all: true });
            if (current.undo && current.key === moderateKey) remember(moderateKey);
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
        remember(notice.key);
        dismiss();
    };
    // A click needn't leave focus on Undo after the pointer moves away.
    // Keyboard users keep focus on the same button and can undo immediately.
    action.addEventListener('mousedown', event => event.preventDefault());
    box.addEventListener('pointerenter', () => { pointerOver = true; clearTimeout(dismissTimer); });
    box.addEventListener('pointerleave', () => { pointerOver = false; scheduleDismiss(); });
    box.addEventListener('focusin', () => clearTimeout(dismissTimer));
    box.addEventListener('focusout', scheduleDismiss);
    box.addEventListener('keydown', event => {
        if (event.key === 'Escape') {
            seen.add(notice.key);
            dismiss();
        }
    });
    const unsubscribe = onLangChange(paint);
    return {
        update,
        watchAgent: arrivals.watchAgent,
        destroy() {
            arrivals.destroy();
            unsubscribe();
            dismiss();
        },
    };
}
