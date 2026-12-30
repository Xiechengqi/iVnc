import styles from './desktop-launcher.css?inline';
import { appIcon, requestApp } from './app-api.js';
import { isDesktopPage } from './display-notice.js';
import { unreadText, getLang, onLangChange, serverErrorText } from './lib/i18n.js?v=1';
import { releaseOverlayInput } from './overlay-manager.js';

const copy = {
    zh: {
        title: '打开应用', running: '正在运行', starting: '正在启动…', add: '添加应用',
        empty: '桌面上没有打开的应用。', retry: '重试', logs: '查看日志',
        loadFailed: '无法加载应用列表。', startFailed: '应用启动失败。',
    },
    en: {
        title: 'Open an app', running: 'Running', starting: 'Starting…', add: 'Add an app',
        empty: 'No app is open on the desktop.', retry: 'Try again', logs: 'View log',
        loadFailed: 'Could not load apps.', startFailed: 'Could not start the app.',
    },
};

// One list in two places: on the empty desktop, and in the popup of the
// toolbar button while an application or a window covers the desktop.
export function createDesktopLauncher(streams, settings, connected, { refocus = () => {}, onToggle = () => {} } = {}) {
    if (!isDesktopPage()) return null;
    const enabled = window.__IVNC_UI_CONFIG__?.features?.console === true;
    const host = document.getElementById('app');
    const assist = document.querySelector('.toolbar-assist');
    const toolbar = document.getElementById('taskbar');
    const style = document.createElement('style');
    style.textContent = styles;
    document.head.append(style);
    const root = document.createElement('section');
    root.className = 'desktop-launcher allow-native-input';
    root.innerHTML = `<div class="launcher-panel">
        <h2></h2><p role="status"></p><button type="button" class="launcher-retry"></button>
        <div class="launcher-list"></div><button type="button" class="launcher-add"></button>
    </div>`;
    const [title, message, retry, list, add] = root.firstChild.children;
    if (!enabled) root.firstChild.replaceChildren(message);
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'toolbar-open-app';
    button.setAttribute('aria-haspopup', 'dialog');
    button.setAttribute('aria-expanded', 'false');
    const popup = document.createElement('dialog');
    popup.className = 'launcher-popup allow-native-input';
    popup.tabIndex = -1;
    popup.id = 'desktop-launcher-popup';
    button.setAttribute('aria-controls', popup.id);
    if (enabled) document.body.append(popup);
    const rows = new Map(), starts = new Map(), errors = new Map();
    let snapshot, catalog, request, intent, showTimer, refresh = false, byKeyboard = false;
    let tabs = new Map();
    const eligible = () => snapshot?.windows?.length === 0 && connected() && !document.hidden
        && !window.__ivncAuthRedirecting && !streams.coversDesktop()
        && !['starting', 'connecting'].includes(tabs.get(streams.restoreId())?.status);
    const visible = () => popup.open || eligible();
    const firstButton = () => root.querySelector('button:not([hidden])');

    function state(app) {
        if (starts.has(app.id)) return 'starting';
        const status = tabs.get(app.id)?.status ?? app.status;
        if (status === 'running' || status === 'connected') return 'running';
        // The failure response can precede removal of the starting tab.
        if (errors.has(app.id)) return 'stopped';
        if (status === 'starting' || status === 'connecting') return 'starting';
        return 'stopped';
    }

    async function open(id, marketApp) {
        // The install response may arrive before the list or taskbar push.
        if (marketApp) {
            catalog ??= new Map();
            if (!catalog.has(id)) catalog.set(id, marketApp);
            if (request) refresh = true;
        }
        const app = catalog?.get(id);
        if (!app || (!marketApp && (!visible() || state(app) === 'starting'))) return;
        const choice = intent = new AbortController();
        // The POST can finish before the tab arrives. Keep checking the same
        // choice even after success closes the popup.
        choice.fromPopup = popup.open || (!!marketApp && !eligible());
        const wanted = () => intent === choice && (choice.fromPopup || eligible());
        const select = () => {
            if (choice.fromPopup) {
                close();
                button.blur(); // Let the newly selected frame take focus on load.
            }
            streams.selectStarted(id, wanted);
            if (choice.fromPopup) refocus();
        };
        if (state(app) === 'running' || state(app) === 'starting') return select();
        starts.set(id, choice);
        errors.delete(id);
        app.launch_error = null;
        paint();
        try {
            await requestApp('/api/apps/' + encodeURIComponent(id) + '/start', { method: 'POST' }, choice, 120000);
            if (choice.ended) return;
            // Keep this button busy if the tab announcement follows the POST.
            const current = catalog?.get(id);
            if (current && !tabs.has(id)) current.status = 'starting';
            if (wanted()) select();
        } catch (error) {
            if (starts.has(id)) errors.set(id, error.body || {});
        } finally {
            starts.delete(id);
            paint();
            if (marketApp && errors.has(id) && wanted()) {
                if (!visible()) button.click();
                rows.get(id)?.scrollIntoView({ block: 'nearest' });
            }
        }
    }

    function createRow(id) {
        const row = document.createElement('div');
        row.dataset.appId = id;
        row.innerHTML = `<button type="button" class="launcher-open">
            <span class="launcher-icon" aria-hidden="true"><svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7">
                <rect x="3" y="4" width="18" height="16" rx="3"/><path d="M3 9h18"/></svg></span>
            <span class="launcher-name"></span><span class="launcher-state" aria-live="polite"></span>
        </button>
        <div class="launcher-error" hidden><p role="alert"></p><button type="button"></button><button type="button"></button></div>`;
        const [button, failure] = row.children;
        const [icon, name, label] = button.children;
        const [detail, again, logs] = failure.children;
        button.onclick = () => open(id);
        again.onclick = () => { button.focus({ preventScroll: true }); open(id); };
        logs.onclick = () => openSettings('logs', { appId: id, appName: name.textContent }, logs);
        row.update = (app, strings) => {
            const tab = tabs.get(id);
            if (tab?.name && (tab.name_revision ?? 0) >= (app.name_revision ?? 0)) {
                app.name = tab.name;
                app.name_revision = tab.name_revision;
            }
            if (tab?.icon_version) app.icon_version = tab.icon_version;
            if (row.version !== app.icon_version) {
                row.version = app.icon_version;
                icon.querySelector('img')?.remove();
                if (row.version) icon.prepend(appIcon(id, row.version, 28));
            }
            name.textContent = app.name;
            const status = row.dataset.state = state(app);
            button.setAttribute('aria-disabled', String(status === 'starting'));
            const text = tab?.unread ? unreadText(tab.unread) : strings[status] || '';
            if (label.textContent !== text) label.textContent = text;
            const error = status === 'stopped' && (errors.get(id) || app.launch_error);
            failure.hidden = !error;
            if (error) {
                detail.textContent = serverErrorText(error) || strings.startFailed;
                again.textContent = strings.retry;
                logs.textContent = strings.logs;
            }
        };
        rows.set(id, row);
        return row;
    }

    function paint() {
        const strings = copy[getLang()];
        button.title = strings.title;
        button.setAttribute('aria-label', strings.title);
        popup.setAttribute('aria-label', strings.title);
        if (!root.isConnected) return;
        const focused = document.activeElement;
        const failed = catalog === null;
        const apps = catalog ? [...catalog.values()] : [];
        title.hidden = !apps.length && !popup.open;
        title.textContent = strings.title;
        message.hidden = !!apps.length || (popup.open && !failed);
        message.textContent = failed ? strings.loadFailed : strings.empty;
        retry.hidden = !failed;
        retry.textContent = strings.retry;
        add.hidden = !enabled || failed;
        add.textContent = strings.add;
        apps.sort((a, b) => Number(state(b) === 'running') - Number(state(a) === 'running'));
        let cursor = list.firstChild;
        for (const app of apps) {
            const row = rows.get(app.id) || createRow(app.id);
            row.update(app, strings);
            if (row !== cursor) list.insertBefore(row, cursor);
            cursor = row.nextSibling;
        }
        while (cursor) {
            rows.delete(cursor.dataset.appId);
            const next = cursor.nextSibling;
            cursor.remove();
            cursor = next;
        }
        if (root.contains(focused) && focused !== document.activeElement) focused.focus({ preventScroll: true });
        // A refresh may remove the focused row or hide Retry. Don't leave
        // focus on the document, where keystrokes go to the desktop.
        if (popup.open && (!popup.contains(focused) || focused.closest('[hidden]')
            || (byKeyboard && focused === popup && catalog !== undefined))) firstButton()?.focus();
    }

    function show() {
        const parent = popup.open ? popup : host;
        if (root.parentNode !== parent) parent.append(root);
        paint();
        layout();
    }

    async function load() {
        if (request) { refresh = true; return; }
        request = new AbortController();
        let apps;
        try {
            const result = await requestApp('/api/apps', { cache: 'no-store' }, request);
            apps = new Map();
            for (const app of result.apps) {
                const { id, name, name_revision, icon_version, launch_error } = app;
                if (id === 'builtin-miao' || !['desktop', 'web', 'remote'].includes(app.app_type)) continue;
                apps.set(id, { id, name, name_revision, icon_version, launch_error, status: app.remote_state ?? app.status });
            }
        } catch (_) {
            apps = null;
        } finally {
            request = null;
        }
        if (!visible() || showTimer) return;
        if (refresh) { refresh = false; return load(); }
        catalog = apps;
        show();
    }
    retry.onclick = () => { if (!request) load(); };
    add.onclick = () => openSettings('add', { onOpen: app => open(app.id, app) }, add);

    function openSettings(action, app, opener) {
        if (popup.open) {
            leave();
            // Focusing the iframe now would dismiss Settings as it loads.
            opener = byKeyboard ? button : refocus;
        }
        settings.openAppAction(action, app, opener);
    }

    function close() {
        if (!popup.open) return;
        popup.close();
        root.remove();
        button.setAttribute('aria-expanded', 'false');
        onToggle(false);
        update();
    }

    // Leave a start in progress, but don't bring it to the front later.
    function leave() {
        intent = null;
        close();
    }

    function dismiss() {
        leave();
        if (byKeyboard) button.focus({ preventScroll: true });
        else refocus();
    }

    button.onclick = event => {
        if (popup.open) return dismiss();
        byKeyboard = event.detail === 0;
        if (root.isConnected) return firstButton()?.focus();
        if (document.documentElement.hasAttribute('data-ivnc-modal-blocked')) return;
        clearTimeout(showTimer);
        showTimer = null;
        releaseOverlayInput();
        popup.show();
        popup.focus(); // Not whichever row happens to come first.
        button.setAttribute('aria-expanded', 'true');
        onToggle(true);
        show();
        load();
    };

    // The dialog's backdrop covers the picture. Toolbar controls above it
    // keep their own click, including the button's second press.
    const closeForControl = event => {
        if (popup.open && !popup.contains(event.target) && !button.contains(event.target)) leave();
    };
    document.addEventListener('pointerdown', closeForControl, true);

    popup.onclick = event => { if (event.target === popup) dismiss(); };
    popup.onkeydown = event => {
        if (event.key === 'Escape') {
            event.preventDefault();
            return dismiss();
        }
        const step = { ArrowDown: 1, ArrowUp: -1, Tab: event.shiftKey ? -1 : 1 }[event.key];
        if (!step) return;
        event.preventDefault();
        const buttons = [...root.querySelectorAll('button')].filter(node => node.getClientRects().length);
        if (!buttons.length) return;
        const index = buttons.indexOf(document.activeElement);
        buttons.at(index < 0 && step < 0 ? -1 : (index + step) % buttons.length)?.focus();
    };

    function update() {
        const unavailable = !snapshot || document.hidden || window.__ivncAuthRedirecting;
        if (popup.open) {
            if (unavailable) dismiss();
            return;
        }
        if (!eligible()) {
            clearTimeout(showTimer);
            showTimer = null;
            if (unavailable || !intent?.fromPopup) intent = null;
            refresh = false;
            request?.abort();
            root.remove();
            return;
        }
        if (showTimer || root.isConnected || (request && !request.signal.aborted)) return;
        // A view switch can briefly uncover the desktop. Give session restore
        // time to consume the initial snapshots before offering another app.
        showTimer = setTimeout(() => {
            showTimer = null;
            if (!eligible()) return;
            if (enabled) load();
            else show();
        }, streams.restoreId() ? 500 : 120);
    }

    function taskbar(data) {
        const previous = snapshot;
        snapshot = data;
        const oldTabs = tabs;
        tabs = new Map((data?.apps || []).filter(app => app?.id).map(app => [app.id, app]));
        // The complete lifetime of a short-lived tab can precede the POST
        // response. Don't put it back into "starting" when that reply arrives.
        for (const [id, choice] of starts) {
            if (oldTabs.has(id) && !tabs.has(id)) choice.ended = true;
        }
        for (const [id, tab] of tabs) {
            if (oldTabs.get(id)?.status !== tab.status) {
                errors.delete(id);
                const app = catalog?.get(id);
                if (app) app.launch_error = null;
            }
        }
        update();
        if (!enabled || !visible() || showTimer) return;
        // Stream pushes cover runtime changes. Only the list has stopped
        // apps, new definitions and the reason a stream disappeared.
        let reload = false;
        for (const [id, tab] of oldTabs) {
            if (tabs.has(id)) continue;
            const app = catalog?.get(id);
            if (app) app.status = 'stopped';
            if (request || (tab.kind !== 'remote' && !errors.has(id))) reload = true;
        }
        for (const id of tabs.keys()) {
            if (catalog && !catalog.has(id) && !oldTabs.has(id)) reload = true;
        }
        if (data.order_revision !== previous?.order_revision) {
            const ids = data.ordered_ids;
            const known = new Set(previous?.ordered_ids);
            if (!catalog || request || !ids || ids.some(id => !known.has(id))) reload = true;
            else catalog = new Map(ids.filter(id => catalog.has(id)).map(id => [id, catalog.get(id)]));
        }
        if (reload) load();
        paint();
    }

    // #app already excludes the toolbar and docked sidebar. Restrict the
    // panel to the visual viewport when pinched, leaving the floating tool free.
    function layout() {
        if (!root.isConnected) return;
        const area = host.getBoundingClientRect(), view = window.visualViewport;
        let left = view?.offsetLeft || 0, top = view?.offsetTop || 0;
        let right = Math.min(area.right, left + (view?.width || innerWidth));
        // offsetTop excludes the translation while the toolbar slides into view.
        const barTop = popup.open ? toolbar.offsetTop : toolbar.getBoundingClientRect().top;
        let bottom = Math.min(area.bottom, top + (view?.height || innerHeight), barTop);
        left = Math.max(area.left, left);
        top = Math.max(area.top, top);
        if (assist && !assist.hidden) {
            const circle = assist.getBoundingClientRect();
            if (circle.left - left <= 9 || right - circle.right <= 9) {
                const center = !popup.open && right - left >= 360;
                if (center || circle.left - left <= 9) left += circle.width + 8;
                if (center || right - circle.right <= 9) right -= circle.width + 8;
            } else if (circle.top - top <= 9) top = circle.bottom;
            else bottom = Math.min(bottom, circle.top);
        }
        if (popup.open) {
            const width = Math.min(392, right - left - 16);
            const anchor = button.getBoundingClientRect();
            popup.style.width = `${width}px`;
            popup.style.maxHeight = `${Math.max(0, bottom - top - 16)}px`;
            popup.style.left = `${Math.max(left + 8, Math.min(anchor.left, right - width - 8))}px`;
            popup.style.bottom = `${document.documentElement.clientHeight - bottom + 8}px`;
            return;
        }
        root.style.inset = `${top - area.top}px ${area.right - right}px ${area.bottom - bottom}px ${left - area.left}px`;
    }

    // Remote input normally captures Tab on window in the capture phase.
    function enter(event) {
        if (event.key !== 'Tab' || event.ctrlKey || event.metaKey || event.altKey || event.isComposing
            || !root.isConnected || !event.target.matches?.('body, html, #overlayInput, .ivnc-text-input')
            || document.documentElement.hasAttribute('data-ivnc-modal-blocked')) return;
        const target = event.shiftKey && !add.hidden ? add : firstButton();
        if (!target) return;
        event.preventDefault();
        event.stopImmediatePropagation();
        window.__ivncInput?.resetKeyboard();
        target.focus();
    }
    const observer = new MutationObserver(layout);
    if (assist) observer.observe(assist, { attributes: true, attributeFilter: ['style', 'hidden'] });
    const unsubscribe = onLangChange(paint);
    const availability = window.__ivncRecovery?.onAvailability(update);
    window.addEventListener('ivnc-overlay-interaction', leave);
    window.addEventListener('keydown', enter, true);
    document.addEventListener('visibilitychange', update);
    paint();
    return {
        update, taskbar, layout,
        button: enabled ? button : null,
        isOpen: () => popup.open,
        destroy() {
            popup.close();
            popup.remove();
            button.remove();
            document.removeEventListener('pointerdown', closeForControl, true);
            taskbar(null);
            for (const controller of starts.values()) controller.abort();
            starts.clear();
            observer.disconnect();
            unsubscribe();
            availability?.();
            window.removeEventListener('ivnc-overlay-interaction', leave);
            window.removeEventListener('keydown', enter, true);
            document.removeEventListener('visibilitychange', update);
            style.remove();
        },
    };
}
