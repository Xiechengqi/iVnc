import { getLang } from './lib/i18n.js?v=1';

const strings = {
    en: {
        waiting: 'Waiting for the application window…',
        missing: 'The application is running but has not opened a window.',
        hint: 'It may still be loading, or it may be a server or command-line tool that runs without a window.',
        closed: "The application's window is closed, but it is still running.",
        preview: 'No window open', previewClosed: 'Window closed',
        logs: 'View log', restart: 'Restart', stop: 'Stop',
    },
    zh: {
        waiting: '正在等待应用窗口…',
        missing: '应用正在运行，但没有打开窗口。',
        hint: '应用可能仍在加载，也可能是没有窗口的程序，如服务器或命令行工具。',
        closed: '应用的窗口已关闭，程序仍在运行。',
        preview: '暂无窗口', previewClosed: '窗口已关闭',
        logs: '查看日志', restart: '重启', stop: '停止',
    },
};

// The parent's CSS cannot see popups inside application frames. Watch
// just the two places a view puts them, and only while a notice is due.
export function watchViewPopups(doc, observer) {
    if (!doc?.body) return false;
    const clipboard = doc.querySelector('.clipboard-assist');
    observer.observe(doc.body, { childList: true });
    if (clipboard) observer.observe(clipboard, { attributeFilter: ['hidden'] });
    return !!((clipboard && !clipboard.hidden) || doc.querySelector('.upload-toast'));
}

// Only the application view receives its compositor's taskbar. Silence before
// the first snapshot (or after losing the channel) says nothing about windows.
export function watchWindows(playing, changed) {
    let since = null, seen, timer, state, lang;
    const popups = window.__IVNC_EMBED__ && new MutationObserver(update);

    function update() {
        if (timer != null) clearTimeout(timer);
        timer = null;
        if (popups) popups.disconnect();
        let next = null;
        if (since !== null && playing()) {
            const elapsed = performance.now() - since;
            if (elapsed < 1500) timer = setTimeout(update, Math.ceil(1500 - elapsed));
            else if (seen) next = 'closed';
            else if (seen === false && elapsed >= 15000) next = 'missing';
            else {
                // A legacy worker cannot tell a new viewer what happened earlier.
                next = 'waiting';
                if (seen === false) timer = setTimeout(update, Math.ceil(15000 - elapsed));
            }
            if (next && popups && watchViewPopups(document, popups)) next = null;
        }
        if (next !== state || (next && lang !== getLang())) {
            state = next;
            lang = getLang();
            changed(state);
        }
    }

    function taskbar(data) {
        if (!Array.isArray(data?.windows)) {
            since = null;
            seen = undefined;
        } else if (data.windows.length) { // Includes minimized windows.
            since = null;
            seen = true;
        } else {
            if (typeof data.window_seen === 'boolean' && data.window_seen !== seen) {
                seen = data.window_seen;
                since = null;
            }
            since ??= performance.now();
        }
        update();
    }

    const unsubscribe = window.__ivncRecovery?.onAvailability(update);
    update(); // Clear the parent's last notice on a reload of the same view.
    return { update, taskbar, destroy() { unsubscribe?.(); taskbar(null); } };
}

export function windowPreviewText(state) {
    const text = strings[getLang()];
    return state ? text[state === 'closed' ? 'previewClosed' : 'preview'] : '';
}

// Management stays with the desktop that owns the tab. A view supplies only
// its display state, never an application id or an action.
export function createWindowNotice(host, act) {
    const box = document.createElement('div');
    box.className = 'window-notice allow-native-input';
    const status = document.createElement('div');
    status.setAttribute('role', 'status');
    status.setAttribute('aria-atomic', 'true');
    box.append(status);
    host.append(box);
    let actions;
    function paint(state, compact = false, manage = false) {
        const text = strings[getLang()];
        const message = compact ? windowPreviewText(state) : text[state] || '';
        const hint = !compact && state === 'missing' ? text.hint : '';
        if (status.textContent !== (hint ? message + '\n' + hint : message)) {
            if (hint) {
                const small = document.createElement('small');
                small.textContent = hint;
                status.replaceChildren(message + '\n', small);
            } else status.textContent = message;
            box.classList.toggle('shown', !!message);
        }

        if (!manage || compact || !['closed', 'missing'].includes(state)) {
            actions?.remove();
            actions = null;
            return;
        }
        if (!actions) {
            actions = document.createElement('div');
            for (const action of ['logs', 'restart', 'stop']) {
                const button = document.createElement('button');
                button.type = 'button';
                button.dataset.action = action;
                button.onclick = () => act(action, button);
                actions.append(button);
            }
            box.append(actions);
        }
        for (const button of actions.children) {
            const label = text[button.dataset.action];
            if (button.textContent !== label) button.textContent = label;
        }
    }

    return { paint, box };
}
