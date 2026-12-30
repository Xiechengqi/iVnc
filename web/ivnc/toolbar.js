// Owns toolbar DOM, display order and gestures. Stream views remain owned by
// app-streams.js; moving tabs never moves or recreates an application's iframe.
import toolbarStyles from './toolbar.css?inline';
import { unreadText, appText, getLang, onLangChange, remoteStateText } from './lib/i18n.js?v=1';
import { appIcon, requestApp } from './app-api.js';
import { createOrderNotifications } from './app-order.js';
import { releaseOverlayInput } from './overlay-manager.js';
import { createToolbarStatus } from './toolbar-status.js';
import { createHoverPreview } from './hover-preview.js';

const STRINGS = {
    zh: { apps: '应用', previous: '向左滚动应用', next: '向右滚动应用', more: '更多工具',
        morePage: '更多', backPage: '返回', assist: '辅助功能',
        move: '按住标签左右拖动排序，或使用左右方向键移动', saved: '应用顺序已保存', failed: '无法保存应用顺序',
        rename: '修改应用名', save: '保存', cancel: '取消', pending: '保存中…', nameFailed: '无法保存应用名',
        latest: '当前名称：', changed: '应用名已发生变化。请核对当前名称，再次保存以使用你的输入。',
        invalid: '名称不能为空、不能包含换行或控制字符，且不能超过 256 个 UTF-8 字节。',
        menu: '应用操作', stop: '停止', restart: '重启', logs: '日志', edit: '编辑', renameAction: '重命名',
        reconnect: '重新连接', reconnecting: '正在重新连接…', reconnected: '已重新发起连接',
        restarting: '正在重启…', stopping: '正在停止…', unconfirmed: '未收到操作结果', currentState: '当前状态',
        stopped: '应用已停止', restarted: '应用已重启', actionFailed: '操作失败：', manageUnavailable: '无法打开应用弹窗，请重试。' },
    en: { apps: 'Applications', previous: 'Scroll apps left', next: 'Scroll apps right', more: 'More tools',
        morePage: 'More', backPage: 'Back', assist: 'Accessibility shortcut',
        move: 'Hold and drag the tab left or right to reorder, or use left/right arrow keys', saved: 'Application order saved', failed: 'Could not save application order',
        rename: 'Rename application', save: 'Save', cancel: 'Cancel', pending: 'Saving…', nameFailed: 'Could not save application name',
        latest: 'Current name: ', changed: 'The application name changed. Review the current name, then save again to use your draft.',
        invalid: 'Enter a name without line breaks or control characters, up to 256 UTF-8 bytes.',
        menu: 'Application actions', stop: 'Stop', restart: 'Restart', logs: 'Logs', edit: 'Edit', renameAction: 'Rename',
        reconnect: 'Reconnect', reconnecting: 'Reconnecting…', reconnected: 'Reconnection requested',
        restarting: 'Restarting…', stopping: 'Stopping…', unconfirmed: 'Operation result unconfirmed', currentState: 'Current status',
        stopped: 'Application stopped', restarted: 'Application restarted', actionFailed: 'Action failed: ', manageUnavailable: 'Could not open the application dialog. Please try again.' }
};

export function createToolbar({ element, canReorder = false, canRename = false, activateWindow, onInteraction = () => {}, onAppAction = null, previewSource = null }) {
    // The desktop entry is loaded as a module at runtime by index.html; Vite
    // cannot attach its extracted styles to that dynamically created script.
    if (!document.getElementById('ivnc-toolbar-styles')) {
        const style = document.createElement('style');
        style.id = 'ivnc-toolbar-styles';
        style.textContent = toolbarStyles;
        document.head.appendChild(style);
    }
    const tr = (key) => STRINGS[getLang()][key];
    const events = new AbortController();
    const listen = (target, type, handler, options = {}) => target.addEventListener(type, handler, { ...options, signal: events.signal });
    const make = (tag, cls, parent) => {
        const node = document.createElement(tag);
        node.className = cls;
        parent?.appendChild(node);
        return node;
    };
    element.classList.add('ivnc-toolbar');
    const tools = make('div', 'toolbar-tools', element);
    const assist = make('button', 'toolbar-assist', document.body);
    assist.type = 'button'; assist.hidden = true;
    assist.setAttribute('aria-expanded', 'false');
    assist.innerHTML = '<span class="toolbar-assist-ring" aria-hidden="true"></span>';
    const appStrip = make('div', 'toolbar-app-strip', element);
    const apps = make('div', 'toolbar-apps', appStrip);
    const status = make('div', 'toolbar-status', element);
    const previous = make('button', 'toolbar-scroll', apps);
    previous.type = 'button'; previous.textContent = '‹';
    const viewport = make('div', 'toolbar-viewport', apps);
    viewport.tabIndex = -1;
    const list = make('div', 'toolbar-list', viewport);
    const next = make('button', 'toolbar-scroll', apps);
    next.type = 'button'; next.textContent = '›';
    const more = make('button', 'taskbar-pin toolbar-more', status);
    more.type = 'button'; more.hidden = true;
    more.innerHTML = '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m5 15 7-7 7 7"/></svg>';
    const menu = make('div', 'toolbar-more-menu', status);
    menu.hidden = true;
    const assistPager = make('button', 'toolbar-assist-pager', menu);
    assistPager.type = 'button'; assistPager.hidden = true;
    const network = createToolbarStatus(status);
    const { info } = network;
    let flyout = null, hoverTimer, leaveTimer;
    const notice = make('div', 'toolbar-notice', element);
    notice.hidden = true; notice.setAttribute('role', 'status');
    const renamePanel = make('form', 'toolbar-rename allow-native-input', element);
    renamePanel.hidden = true;
    renamePanel.setAttribute('role', 'dialog'); renamePanel.setAttribute('aria-modal', 'false');
    const renameLabel = make('label', 'toolbar-rename-label', renamePanel);
    const renameCaption = make('span', '', renameLabel);
    const renameInput = make('input', 'toolbar-rename-input', renameLabel);
    renameInput.type = 'text'; renameInput.autocomplete = 'off'; renameInput.spellcheck = false;
    const renameLatest = make('div', 'toolbar-rename-latest', renamePanel);
    const renameError = make('div', 'toolbar-rename-error', renamePanel);
    renameError.setAttribute('role', 'alert');
    const renameActions = make('div', 'toolbar-rename-actions', renamePanel);
    const renameCancel = make('button', 'toolbar-rename-cancel', renameActions); renameCancel.type = 'button';
    const renameSave = make('button', 'toolbar-rename-save', renameActions); renameSave.type = 'button';
    const appMenuPanel = make('div', 'toolbar-app-menu', element);
    const appMenuShield = make('div', 'toolbar-app-menu-shield allow-native-input', document.body);
    appMenuShield.hidden = true;
    appMenuPanel.hidden = true;
    appMenuPanel.setAttribute('role', 'menu');
    const menuUnread = make('span', 'toolbar-menu-unread', appMenuPanel);
    const appMenuActions = ['stop', 'restart', 'logs', 'edit', 'rename'];
    const appMenuButtons = new Map(appMenuActions.map(action => {
        const button = make('button', 'toolbar-app-menu-item', appMenuPanel);
        button.type = 'button'; button.dataset.action = action; button.setAttribute('role', 'menuitem');
        return [action, button];
    }));
    const names = new Map(), requests = new Set(), nameRefreshes = new Set();
    const notifications = createOrderNotifications(undefined, async (id, revision) => {
        if (destroyed || revision <= (names.get(id)?.name_revision ?? -1) || nameRefreshes.has(id) || !entries.some(e => e.appId === id)) return;
        nameRefreshes.add(id);
        try {
            const app = await request(`/api/apps/${encodeURIComponent(id)}`);
            if (!destroyed && entries.some(e => e.appId === id)) { acceptName(app); paint(); }
        } catch (_) {} finally { nameRefreshes.delete(id); }
    });
    const toolEntries = [], nodes = new Map();
    let entries = [], confirmed = { ordered_ids: [], order_revision: -1 }, pendingIds = null;
    let drag = null, saving = false, destroyed = false, ghost = null, frame = 0, noticeTimer;
    let lastActive = null, editor = null, renameBusy = false, appMenu = null;
    let noticeHoldsToolbar = false;
    const pendingAppActions = new Set();
    let press = null, pressTimer, paintPending = false, suppressedPointer = null;
    let navigation = null, navigationTimer;
    const ASSIST_KEY = 'ivnc.toolbar-assist.v1';
    const ASSIST_SIZE = 48, ASSIST_RADIUS = 104, ASSIST_PAGE = 8;
    const assistQuery = window.matchMedia('(hover: none) and (pointer: coarse)');
    let assistPoint = loadAssistPoint();
    let assistDrag = null, assistIgnoreClick = false, assistPage = 0, assistHideTimer, assistOpen = 0;

    function loadAssistPoint() {
        try {
            const stored = JSON.parse(localStorage.getItem(ASSIST_KEY) || 'null');
            if (stored && ['left', 'right', 'top', 'bottom'].includes(stored.edge) && typeof stored.along === 'number') {
                return { edge: stored.edge, along: Math.min(1, Math.max(0, stored.along)) };
            }
        } catch (_) {}
        return { edge: 'left', along: 0.72 };
    }
    function assistActive() {
        if (element.clientWidth <= 0) return false;
        const points = navigator.maxTouchPoints || 0;
        if (points < 1) return false;
        // iPadOS desktop Safari keeps a fine pointer. A fine-pointer laptop does not.
        if (navigator.platform === 'MacIntel' && points > 1) return true;
        return assistQuery.matches;
    }
    function assistFrame() {
        const visual = window.visualViewport;
        const left = visual?.offsetLeft || 0, top = visual?.offsetTop || 0;
        return { left, top, right: left + (visual?.width || window.innerWidth), bottom: top + (visual?.height || window.innerHeight) };
    }
    function placeAssist() {
        const size = ASSIST_SIZE, margin = 8, frame = assistFrame();
        const spanX = Math.max(0, frame.right - frame.left - size - margin * 2);
        const spanY = Math.max(0, frame.bottom - frame.top - size - margin * 2);
        const alongX = frame.left + margin + assistPoint.along * spanX;
        const alongY = frame.top + margin + assistPoint.along * spanY;
        const x = assistPoint.edge === 'right' ? frame.left + margin + spanX : assistPoint.edge === 'left' ? frame.left + margin : alongX;
        const y = assistPoint.edge === 'bottom' ? frame.top + margin + spanY : assistPoint.edge === 'top' ? frame.top + margin : alongY;
        assist.style.left = `${x}px`;
        assist.style.top = `${y}px`;
    }
    function assistReducedMotion() {
        return window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    }

    function resetNavigation(hideNotice = true, repaint = true) {
        const changed = !!navigation;
        clearTimeout(navigationTimer);
        navigation = null;
        if (hideNotice && !noticeHoldsToolbar) clearNotice();
        if (changed && repaint && !destroyed) paint();
    }

    function activateEntry(entry) {
        if (entry.active && !navigation) return entry.activate() !== false;
        // Set intent before activation: stream selection can synchronously
        // re-enter update(), whereas desktop focus arrives over the network.
        clearTimeout(navigationTimer);
        const state = { key: entry.key, appId: entry.appId,
            base: entries.find(e => e.active)?.key, wasActive: !!entry.active, sawChange: false };
        navigation = state;
        navigationTimer = setTimeout(() => resetNavigation(), 2000);
        const previousEntries = entries;
        try {
            if (entry.activate() === false) { if (navigation === state) resetNavigation(); return false; }
        } catch (error) {
            if (navigation === state) resetNavigation();
            throw error;
        }
        if (entries === previousEntries) paint();
        reveal(nodes.get(entry.key));
        return true;
    }

    function finishPress(repaint = true) {
        clearTimeout(pressTimer);
        press = null;
        if (repaint && paintPending && !destroyed) paint();
    }

    function cancelInteraction() {
        if (press) suppressedPointer = press.pointerId;
        cancelDrag();
        finishPress();
    }

    function activateNode(node) {
        if (destroyed || (press?.cancelled && press.key === node._entry.key)) return;
        const entry = entries.find(e => e.key === node._entry.key && e.appId === node._entry.appId);
        if (entry) activateEntry(entry);
    }

    function acceptName(app) {
        if (!app || typeof app.id !== 'string' || typeof app.name !== 'string' || !Number.isSafeInteger(app.name_revision) || app.name_revision < 0) return;
        const previous = names.get(app.id);
        if (previous && app.name_revision <= previous.name_revision) return;
        names.set(app.id, { name: app.name, name_revision: app.name_revision });
        if (previous) notifications.publishName(app.id, app.name_revision);
    }

    function describe(entry) {
        const app = names.get(entry.appId);
        if (!app) return;
        const manyWindows = entry.windowTitle !== undefined && entries.filter(e => e.windowTitle !== undefined && e.appId === entry.appId).length > 1;
        entry.label = app.name;
        if (manyWindows && entry.windowTitle && entry.windowTitle !== app.name) entry.label += ` · ${entry.windowTitle}`;
        entry.title = [app.name, entry.windowTitle || entry.statusText].filter(Boolean).join(' · ');
        if (entry.windowClass) entry.title += ` (${entry.windowClass})`;
    }

    function placePanel(panel, key) {
        const anchor = nodes.get(key)?.getBoundingClientRect();
        if (!anchor) return;
        const rect = element.getBoundingClientRect();
        const left = Math.max(8, Math.min(window.innerWidth - panel.offsetWidth - 8, anchor.left));
        panel.style.left = `${left - rect.left}px`;
    }

    function positionEditor() {
        if (editor) placePanel(renamePanel, editor.key);
    }

    function paintEditor() {
        if (!editor) return;
        const app = names.get(editor.id);
        renameLatest.textContent = app ? `${tr('latest')}${app.name}` : '';
        renameSave.disabled = renameBusy;
        // Disabling the focused input would move focus to the desktop and
        // leak the matching keyup (or a retry's Enter) into remote input.
        renameInput.readOnly = editor.saving;
        renamePanel.setAttribute('aria-busy', String(editor.saving));
        renameSave.textContent = tr(editor.saving ? 'pending' : 'save');
        positionEditor();
    }

    function closeEditor(restoreFocus = false) {
        if (!editor) return;
        const state = editor; editor = null;
        state.controller?.abort(); renamePanel.hidden = true;
        if (restoreFocus) nodes.get(state.key)?.focus({ preventScroll: true });
        onInteraction(false);
    }

    function openEditor(node) {
        const entry = node._entry, app = names.get(entry.appId);
        if (!canRename || !entry.canRename || !app || destroyed) return;
        closeEditor(); closeAppMenu(false); cancelDrag(); closePanels();
        editor = { id: entry.appId, key: entry.key, revision: app.name_revision, saving: false };
        renameInput.value = app.name; renameError.textContent = '';
        renamePanel.hidden = false; paintEditor(); onInteraction(true);
        renameInput.focus({ preventScroll: true }); renameInput.select();
    }

    function closeAppMenu(restoreFocus = false) {
        if (!appMenu) return;
        const state = appMenu; appMenu = null;
        appMenuPanel.hidden = true;
        appMenuShield.hidden = true;
        element.classList.remove('app-menu-open');
        if (restoreFocus) nodes.get(state.key)?.focus({ preventScroll: true });
        if (!editor) onInteraction(false);
    }

    function menuActions(entry) {
        const actions = [];
        if (entry.kind !== 'cli') {
            if (entry.running) actions.push('stop');
            actions.push('restart');
            if (entry.kind !== 'remote') actions.push('logs');
        }
        actions.push('edit', 'rename');
        return actions;
    }

    function paintAppMenu() {
        if (!appMenu) return;
        const entry = entries.find(e => e.key === appMenu.key && e.appId === appMenu.id);
        if (!entry?.canManage) { closeAppMenu(); return; }
        appMenu.entry = entry;
        menuUnread.hidden = !entry.unread;
        menuUnread.textContent = entry.unread ? unreadText(entry.unread) : '';
        const actionBusy = pendingAppActions.has(entry.appId);
        const available = new Set(menuActions(entry));
        for (const [action, button] of appMenuButtons) {
            button.hidden = !available.has(action);
            button.disabled = (actionBusy && (action === 'stop' || action === 'restart')) || (action === 'rename' && (!canRename || !entry.canRename));
            const key = action === 'restart' && entry.kind === 'remote' ? 'reconnect' : action;
            button.textContent = tr(key === 'rename' ? 'renameAction' : key);
        }
        appMenuPanel.setAttribute('aria-busy', String(actionBusy));
        placePanel(appMenuPanel, entry.key);
    }

    function openAppMenu(node) {
        const entry = node?._entry;
        if (!canRename || !entry?.canManage || !entry.appId || destroyed) return false;
        closeEditor(); closeAppMenu(false); cancelDrag(); closePanels();
        appMenu = { id: entry.appId, key: entry.key, entry };
        appMenuPanel.hidden = appMenuShield.hidden = false;
        element.classList.add('app-menu-open');
        releaseOverlayInput();
        paintAppMenu(); onInteraction(true);
        appMenuPanel.querySelector('button:not([hidden]):enabled')?.focus({ preventScroll: true });
        return true;
    }

    async function runAppAction(action, state = appMenu, opener = null) {
        if (!state || destroyed) return;
        const { entry } = state;
        if (!menuActions(entry).includes(action) || (state === appMenu && appMenuButtons.get(action)?.disabled)) return;
        if (action === 'rename') {
            const node = nodes.get(state.key);
            closeAppMenu(false);
            if (node) openEditor(node);
            return;
        }
        if (action === 'edit' || action === 'logs') {
            closeAppMenu(true);
            const unavailable = () => notify(tr('manageUnavailable'), true);
            if (onAppAction) onAppAction(action, entry, opener || nodes.get(state.key), unavailable);
            else unavailable();
            return;
        }
        if (pendingAppActions.has(state.id)) return;
        pendingAppActions.add(state.id);
        closeAppMenu(true);
        const finishRestart = action === 'restart' && entry.beginRestart?.();
        let reconnectView = false;
        const url = `/api/apps/${encodeURIComponent(state.id)}`;
        const remote = entry.kind === 'remote';
        const report = message => {
            if (destroyed) return;
            notify(`${entry.appName || entry.label} · ${message}`, true);
        };
        report(tr(action === 'stop' ? 'stopping' : remote ? 'reconnecting' : 'restarting'));
        try {
            await request(`${url}/${action}`, { method: 'POST' }, new AbortController(), 120000);
            reconnectView = true;
            report(tr(action === 'stop' ? 'stopped' : remote ? 'reconnected' : 'restarted'));
        } catch (error) {
            if (destroyed) return;
            if (error.status) report(tr('actionFailed') + error.message);
            else {
                // A lost response can follow a successful restart. Only read back state.
                let details = tr('unconfirmed');
                try {
                    const app = await request(url);
                    const status = remote ? remoteStateText(app.remote_state) : appText(app.status);
                    reconnectView = remote ? ['connected', 'connecting'].includes(app.remote_state) : ['running', 'starting'].includes(app.status);
                    if (status) details += ` · ${tr('currentState')} ${status}`;
                } catch (_) {}
                report(details);
            }
        } finally {
            pendingAppActions.delete(state.id);
            if (!destroyed) {
                if (finishRestart) finishRestart(reconnectView);
                paintAppMenu();
            }
        }
    }

    async function saveName() {
        if (!editor || renameBusy || destroyed) return;
        const state = editor, raw = renameInput.value, name = raw.trim();
        if (!name || /[\p{Cc}\u2028\u2029]/u.test(raw) || new TextEncoder().encode(name).length > 256) {
            renameError.textContent = tr('invalid'); return;
        }
        renameBusy = state.saving = true; renameError.textContent = '';
        renameInput.focus({ preventScroll: true }); paintEditor();
        state.controller = new AbortController();
        const url = `/api/apps/${encodeURIComponent(state.id)}`;
        const success = app => {
            acceptName(app);
            closeEditor(true); paint();
        };
        try {
            const app = await request(`${url}/name`, { method: 'PUT', headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({ name, base_revision: state.revision }) }, state.controller);
            if (!destroyed && editor === state) success(app);
        } catch (error) {
            if (destroyed || editor !== state) return;
            if (error.status === 404) { closeEditor(); return; }
            let current;
            if (error.body?.code === 'app_name_conflict') {
                current = { id: state.id, name: error.body.params.name, name_revision: error.body.params.name_revision };
            } else if (!error.status) {
                // A lost response can follow a committed transaction. Resolve
                // it from the API before allowing an explicit retry.
                state.controller = new AbortController();
                try { current = await request(url, {}, state.controller); }
                catch (readError) { if (readError.status === 404 && editor === state) closeEditor(); }
                if (destroyed || editor !== state) return;
                if (current?.name === name && current.name_revision >= state.revision) { success(current); return; }
            }
            if (current) { acceptName(current); state.revision = names.get(state.id).name_revision; paint(); }
            renameError.textContent = error.body?.code === 'app_name_conflict' ? tr('changed') : `${tr('nameFailed')}: ${error.message}`;
        } finally {
            renameBusy = false; state.saving = false;
            if (!destroyed) paintEditor();
        }
    }

    // Only explicit button clicks and non-composing Enter save. Native form
    // submission during IME confirmation must never submit the draft.
    listen(renamePanel, 'submit', event => event.preventDefault());
    listen(renameSave, 'click', saveName);
    listen(renameInput, 'keydown', event => {
        if (event.isComposing || event.keyCode === 229) return;
        if (event.key === 'Enter') { event.preventDefault(); event.stopPropagation(); saveName(); }
    });
    listen(renameCancel, 'click', () => closeEditor(true));
    listen(appMenuPanel, 'click', event => {
        const action = event.target.closest('[data-action]')?.dataset.action;
        if (!action) return;
        event.preventDefault(); event.stopPropagation();
        runAppAction(action);
    });
    listen(appMenuPanel, 'keydown', event => {
        if (event.isComposing || event.keyCode === 229) return;
        const items = [...appMenuButtons.values()].filter(button => !button.hidden && !button.disabled);
        const index = items.indexOf(document.activeElement);
        if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
            event.preventDefault(); event.stopPropagation();
            const next = items[(index + (event.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length];
            next?.focus({ preventScroll: true });
        } else if (event.key === 'Home' || event.key === 'End') {
            event.preventDefault(); event.stopPropagation();
            items[event.key === 'Home' ? 0 : items.length - 1]?.focus({ preventScroll: true });
        } else if ((event.key === 'Enter' || event.key === ' ') && index >= 0) {
            event.preventDefault(); event.stopPropagation();
            runAppAction(items[index].dataset.action);
        }
    });
    listen(list, 'contextmenu', event => {
        const node = event.target.closest('.taskbar-item');
        if (!canRename || !node?._entry.canManage) return;
        event.preventDefault(); event.stopPropagation(); openAppMenu(node);
    });
    listen(list, 'keydown', event => {
        const node = event.target.closest('.taskbar-item');
        if (!node) return;
        if (event.key === 'F2' && canRename && node._entry.canRename) {
            event.preventDefault(); event.stopPropagation(); openEditor(node);
            return;
        }
        if (event.shiftKey && event.key === 'F10' && canRename && node._entry.canManage) {
            event.preventDefault(); event.stopPropagation(); openAppMenu(node);
        }
    });

    function clearNotice() {
        clearTimeout(noticeTimer);
        notice.hidden = true;
        if (noticeHoldsToolbar) { noticeHoldsToolbar = false; onInteraction(false); }
    }

    function notify(message, visible = false) {
        if (destroyed) return;
        clearNotice();
        notice.textContent = message;
        notice.hidden = !visible;
        if (visible) {
            noticeHoldsToolbar = true;
            onInteraction(true);
            noticeTimer = setTimeout(clearNotice, 5000);
        }
    }

    function acceptOrder(data) {
        if (!Array.isArray(data.ordered_ids) || !Number.isSafeInteger(data.order_revision) || data.order_revision < confirmed.order_revision) return;
        const changed = data.order_revision !== confirmed.order_revision;
        confirmed = { ordered_ids: data.ordered_ids.slice(), order_revision: data.order_revision };
        if (changed) notifications.publish(confirmed.order_revision);
    }

    function orderedEntries(ids = pendingIds || confirmed.ordered_ids) {
        const ranks = new Map(ids.map((id, i) => [id, i]));
        return entries.slice().sort((a, b) => (ranks.get(a.appId) ?? Infinity) - (ranks.get(b.appId) ?? Infinity));
    }

    // Keep non-visible apps in exactly the same slots as the backend merge.
    function merge(ids) {
        const selected = new Set(ids);
        let index = 0;
        return confirmed.ordered_ids.map(id => selected.has(id) ? ids[index++] : id);
    }

    const visibleIds = () => [...new Set(orderedEntries().map(e => e.appId).filter(id => confirmed.ordered_ids.includes(id)))];

    function paint() {
        // WebKit cancels a native click if its hit-tested node is removed
        // between press and release. Keep both the row and its position until
        // that click is dispatched, including for non-sortable and touch tabs.
        if (press) { paintPending = true; return; }
        paintPending = false;
        list.setAttribute('aria-busy', String(saving));
        viewport.classList.toggle('sorting', !!drag?.started);
        const sorted = orderedEntries();
        const live = new Set(sorted.map(e => e.key));
        for (const [key, node] of nodes) {
            if (!live.has(key)) { node.remove(); nodes.delete(key); }
        }
        const left = viewport.scrollLeft;
        let cursor = list.firstElementChild;
        let firstDragged = true;
        for (const entry of sorted) {
            describe(entry);
            let node = nodes.get(entry.key);
            if (!node) {
                node = make('div', 'taskbar-item');
                node.tabIndex = 0; node.setAttribute('role', 'button');
                const dot = make('span', 'taskbar-app-dot', node);
                const label = make('span', 'toolbar-label', node);
                const text = document.createTextNode('');
                label.appendChild(text);
                const badge = make('span', 'toolbar-unread', node);
                badge.setAttribute('aria-hidden', 'true');
                node._parts = { dot, label, text, badge };
                node.onclick = (event) => {
                    event.stopPropagation();
                    try {
                        // State may have changed while the DOM was held still.
                        activateNode(node);
                    } finally { finishPress(); }
                };
                node.onkeydown = (event) => {
                    if (event.target !== node) return;
                    if (['Enter', ' '].includes(event.key)) {
                        event.preventDefault(); event.stopPropagation(); activateNode(node);
                        return;
                    }
                    if (!canReorder || !confirmed.ordered_ids.includes(node._entry.appId) || !['ArrowLeft', 'ArrowRight'].includes(event.key)) return;
                    event.preventDefault(); event.stopPropagation();
                    if (saving || press || drag) return;
                    const ids = visibleIds(), from = ids.indexOf(node._entry.appId);
                    const to = from + (event.key === 'ArrowLeft' ? -1 : 1);
                    if (from < 0 || to < 0 || to >= ids.length) return;
                    [ids[from], ids[to]] = [ids[to], ids[from]];
                    persist(ids, confirmed.order_revision);
                    // Moving the focused row can blur it in WebKit. Keep the
                    // keyboard on this application for consecutive moves.
                    node.focus({ preventScroll: true }); reveal(node);
                };
                nodes.set(entry.key, node);
            }
            node._entry = entry;
            node.dataset.key = entry.key;
            node.dataset.appId = entry.appId || '';
            node.classList.toggle('focused', !!entry.active);
            node.classList.toggle('switch-pending', navigation?.key === entry.key && !entry.active);
            node.setAttribute('aria-busy', String(navigation?.key === entry.key && !entry.active));
            node.classList.toggle('taskbar-app', !!entry.dot);
            const dragged = !!drag?.started && drag.id === entry.appId;
            node.classList.toggle('dragging', dragged);
            node.classList.toggle('drop-target', dragged && firstDragged);
            if (dragged) firstDragged = false;
            const sortable = canReorder && confirmed.ordered_ids.includes(entry.appId);
            node.classList.toggle('sortable', sortable && !saving);
            node.title = hoverPreview?.isShowing(entry.key) ? '' : tabTitle(entry);
            const badge = node._parts.badge;
            badge.hidden = entry.kind !== 'shared';
            badge.textContent = shortCount(entry.unread);
            node.setAttribute('aria-label', accessibleTitle(entry));
            node.setAttribute('aria-pressed', String(!!entry.active));
            const shortcuts = ['Enter', 'Space'];
            if (sortable) shortcuts.push('ArrowLeft', 'ArrowRight');
            if (canRename && entry.canRename) shortcuts.push('F2');
            if (entry.canManage) shortcuts.push('Shift+F10');
            node.setAttribute('aria-keyshortcuts', shortcuts.join(' '));
            if (sortable) node.setAttribute('aria-description', tr('move'));
            else node.removeAttribute('aria-description');
            if (node._parts.text.data !== entry.label) node._parts.text.data = entry.label;
            if (node._parts.iconVersion !== entry.iconVersion) {
                node._parts.icon?.remove();
                node._parts.iconVersion = entry.iconVersion;
                if (entry.iconVersion) {
                    const img = appIcon(entry.appId, entry.iconVersion, 16);
                    node.insertBefore(img, node._parts.label);
                    node._parts.icon = img;
                }
            }
            node._parts.dot.hidden = !entry.dot;
            node._parts.dot.className = `taskbar-app-dot ${entry.dot || ''}`;
            if (node !== cursor) list.insertBefore(node, cursor);
            cursor = node.nextElementSibling;
        }
        viewport.scrollLeft = left;
        updateOverflow();
        paintEditor();
        paintAppMenu();
        const active = sorted.find(e => e.active)?.key || null;
        if (active !== lastActive && !drag && !saving) {
            lastActive = active;
            reveal(nodes.get(active));
        }
    }

    function reveal(node) {
        if (!node) return;
        const a = viewport.getBoundingClientRect(), b = node.getBoundingClientRect();
        if (b.left < a.left) viewport.scrollLeft -= a.left - b.left;
        else if (b.right > a.right) viewport.scrollLeft += b.right - a.right;
    }

    function shortCount(count) {
        return count > 9 ? '9+' : count ? String(count) : '';
    }

    function updateOverflow() {
        // Measure without arrows first, so arrow visibility has no feedback loop.
        const overflow = list.scrollWidth > apps.clientWidth + 1;
        previous.hidden = next.hidden = !overflow;
        previous.disabled = viewport.scrollLeft < 1;
        next.disabled = viewport.scrollLeft >= viewport.scrollWidth - viewport.clientWidth - 1;
        let left = 0, right = 0;
        const bounds = viewport.getBoundingClientRect();
        for (const node of nodes.values()) {
            if (!node._entry.unread) continue;
            const rect = node._parts.badge.getBoundingClientRect();
            if (rect.left < bounds.left) left += node._entry.unread;
            else if (rect.right > bounds.right) right += node._entry.unread;
        }
        for (const [button, count] of [[previous, left], [next, right]]) {
            button.dataset.unread = shortCount(count);
            button.setAttribute('aria-label', count ? `${button.title} · ${unreadText(count)}` : button.title);
        }
    }

    function layout() {
        const floating = assistActive();
        if (floating !== menu.classList.contains('toolbar-assist-menu')) {
            closeFlyout();
            if (!menu.hidden) finishCloseMenu();
            menu.classList.toggle('toolbar-assist-menu', floating);
            element.classList.toggle('toolbar-assistive', floating);
            if (floating) document.body.append(menu);
            else {
                status.insertBefore(menu, network.button);
                menu.style.left = menu.style.top = menu.style.width = menu.style.height = '';
                assistPager.hidden = true;
            }
        }
        const compact = element.clientWidth <= 700;
        const cursors = new Map([[tools, null], [menu, assistPager], [status, more]]);
        // Preserve registration order in the round menu. Web navigation comes
        // after settings on the wide bar, even when it appears mid-session.
        const ordered = floating || compact ? toolEntries : [
            ...toolEntries.filter(tool => tool.place !== 'navigation'),
            ...toolEntries.filter(tool => tool.place === 'navigation'),
        ];
        for (let index = ordered.length - 1; index >= 0; index--) {
            const { node, label, place, available, inUse } = ordered[index];
            if (available && !available()) { node.remove(); continue; }
            let parent = tools;
            if (floating) parent = menu;
            else if (inUse?.()) parent = status;
            else if (place === 'more' || (compact && place !== 'bar')) parent = menu;
            const cursor = cursors.get(parent);
            if (node.parentNode !== parent || node.nextElementSibling !== cursor) {
                const focused = node === document.activeElement;
                parent.insertBefore(node, cursor);
                if (focused) (parent === menu && menu.hidden ? more : node).focus({ preventScroll: true });
            }
            cursors.set(parent, node);
            label.textContent = node.dataset.toolLabel || node.title;
            label.hidden = !floating;
            if (!floating) { node.hidden = false; node.style.left = node.style.top = ''; }
        }
        more.hidden = floating || cursors.get(menu) === assistPager;
        if (!more.hidden) menu.style.setProperty('--columns', Math.min(4, menu.childElementCount - 1));
        assist.hidden = !floating;
        if (more.hidden && flyout?.button === more) closeFlyout();
        placeAssist();
        placeAssistMenu();
        updateOverflow();
        positionEditor();
        if (appMenu) placePanel(appMenuPanel, appMenu.key);
    }

    function assistArc(count, button, frame) {
        const inward = { left: 0, right: Math.PI, top: Math.PI / 2, bottom: -Math.PI / 2 }[assistPoint.edge];
        const center = { x: button.left + button.width / 2, y: button.top + button.height / 2 };
        const item = 56, margin = 8;
        const bar = element.getBoundingClientRect();
        const fits = (start) => {
            const step = count < 2 ? 0 : Math.PI / (count - 1);
            return Array.from({ length: count }, (_, index) => {
                const angle = start + (index - (count - 1) / 2) * step;
                return { x: center.x + Math.cos(angle) * ASSIST_RADIUS, y: center.y + Math.sin(angle) * ASSIST_RADIUS };
            }).every(point => point.x - item / 2 >= frame.left + margin && point.x + item / 2 <= frame.right - margin
                && point.y - item / 2 >= frame.top + margin && point.y + item / 2 <= frame.bottom - margin
                && (point.y + item / 2 <= bar.top || point.y - item / 2 >= bar.bottom));
        };
        const turns = [0, -Math.PI / 4, Math.PI / 4, -Math.PI / 2, Math.PI / 2, Math.PI];
        const start = turns.find(turn => fits(inward + turn)) ?? 0;
        const step = count < 2 ? 0 : Math.PI / (count - 1);
        return { center, start, step };
    }

    function placeAssistMenu() {
        if (!assistActive()) return;
        const toolsOnMenu = toolEntries.filter(tool => tool.node.parentNode === menu);
        const pages = Math.max(1, Math.ceil(toolsOnMenu.length / (ASSIST_PAGE - 1)));
        assistPage = Math.min(assistPage, pages - 1);
        const paged = toolsOnMenu.length > ASSIST_PAGE;
        const visible = paged ? toolsOnMenu.slice(assistPage * (ASSIST_PAGE - 1), (assistPage + 1) * (ASSIST_PAGE - 1)) : toolsOnMenu;
        for (const tool of toolsOnMenu) tool.node.hidden = paged && !visible.includes(tool);
        assistPager.hidden = !paged;
        if (paged) {
            const last = assistPage >= pages - 1;
            assistPager.dataset.page = last ? 'back' : 'more';
            assistPager.textContent = tr(last ? 'backPage' : 'morePage');
            assistPager.setAttribute('aria-label', assistPager.textContent);
        }
        if (menu.hidden || menu.classList.contains('closing')) return;
        const shown = [...visible.map(tool => tool.node), ...(paged ? [assistPager] : [])];
        const button = assist.getBoundingClientRect();
        const arc = assistArc(Math.max(1, shown.length), button, assistFrame());
        menu.style.left = '0px';
        menu.style.top = '0px';
        menu.style.width = '0px';
        menu.style.height = '0px';
        shown.forEach((node, index) => {
            const angle = arc.start + (index - (shown.length - 1) / 2) * arc.step;
            node.style.left = `${arc.center.x + Math.cos(angle) * ASSIST_RADIUS}px`;
            node.style.top = `${arc.center.y + Math.sin(angle) * ASSIST_RADIUS}px`;
        });
    }

    function snapAssist(x, y) {
        const size = ASSIST_SIZE, margin = 8;
        const frame = assistFrame();
        const cx = x + size / 2, cy = y + size / 2;
        const edges = [['left', cx - frame.left], ['right', frame.right - cx], ['top', cy - frame.top], ['bottom', frame.bottom - cy]];
        const edge = edges.reduce((best, item) => item[1] < best[1] ? item : best)[0];
        const vertical = edge === 'left' || edge === 'right';
        const span = Math.max(1, (vertical ? frame.bottom - frame.top : frame.right - frame.left) - size - margin * 2);
        const origin = vertical ? frame.top : frame.left;
        assistPoint = { edge, along: Math.min(1, Math.max(0, ((vertical ? y : x) - origin - margin) / span)) };
        try { localStorage.setItem(ASSIST_KEY, JSON.stringify(assistPoint)); } catch (_) {}
        placeAssist();
        placeAssistMenu();
    }

    function finishCloseMenu() {
        assistOpen++;
        menu.hidden = true;
        menu.classList.remove('opening', 'closing');
        assist.setAttribute('aria-expanded', 'false');
        assistPage = 0;
        onInteraction(false);
    }

    function closeAssist() {
        if (assist.hidden || menu.hidden || menu.classList.contains('closing')) return;
        clearTimeout(assistHideTimer);
        assistOpen++;
        if (!assistActive() || assistReducedMotion()) { finishCloseMenu(); return; }
        const generation = assistOpen;
        const box = assist.getBoundingClientRect();
        const cx = box.left + box.width / 2, cy = box.top + box.height / 2;
        for (const node of menu.querySelectorAll('.taskbar-pin:not([hidden]), .toolbar-assist-pager:not([hidden])')) {
            node.style.transition = 'none';
            node.style.left = `${cx}px`;
            node.style.top = `${cy}px`;
        }
        requestAnimationFrame(() => {
            if (generation !== assistOpen || menu.hidden) return;
            for (const node of menu.querySelectorAll('.taskbar-pin, .toolbar-assist-pager')) node.style.transition = '';
            menu.classList.add('closing');
            assistHideTimer = setTimeout(() => { if (generation === assistOpen) finishCloseMenu(); }, 220);
        });
        assist.setAttribute('aria-expanded', 'false');
    }

    function closePanels() {
        closeFlyout();
        closeAssist();
    }

    async function request(url, options = {}, controller = new AbortController(), timeout = 10000) {
        requests.add(controller);
        try {
            return await requestApp(url, options, controller, timeout);
        } finally {
            requests.delete(controller);
        }
    }

    async function persist(ids, revision) {
        if (saving || destroyed) return;
        saving = true;
        pendingIds = merge(ids);
        paint();
        try {
            const body = await request('/api/apps/order', {
                method: 'PUT', headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({ ordered_ids: ids, base_revision: revision })
            });
            if (destroyed) return;
            acceptOrder(body);
            notify(tr('saved'));
        } catch (error) {
            if (destroyed) return;
            // A timeout may happen after the transaction committed. Re-read the
            // authoritative order instead of blindly restoring stale positions.
            try { acceptOrder(await request('/api/apps/order')); } catch (_) {}
            notify(`${tr('failed')}: ${error.message}`, true);
        } finally {
            saving = false; pendingIds = null;
            if (!destroyed) paint();
        }
    }

    function cancelDrag() {
        if (!drag) return;
        const started = drag.started;
        const pointerId = drag.pointerId;
        drag = null; pendingIds = null;
        if (viewport.hasPointerCapture(pointerId)) viewport.releasePointerCapture(pointerId);
        cancelAnimationFrame(frame); frame = 0;
        ghost?.remove(); ghost = null;
        if (started) {
            suppressedPointer = pointerId;
            onInteraction(false);
            if (!destroyed) paint();
        }
    }

    function previewAt(x) {
        if (!drag?.started) return;
        const ids = visibleIds().filter(id => id !== drag.id);
        let insertion = ids.length;
        for (let i = 0; i < ids.length; i++) {
            const group = [...list.children].filter(n => n.dataset.appId === ids[i]);
            const first = group[0]?.getBoundingClientRect(), last = group.at(-1)?.getBoundingClientRect();
            if (first && x < (first.left + last.right) / 2) { insertion = i; break; }
        }
        ids.splice(insertion, 0, drag.id);
        if (ids.join('\0') !== drag.ids.join('\0')) {
            drag.ids = ids; pendingIds = merge(ids); paint();
        }
        ghost.style.left = `${Math.min(window.innerWidth - 80, Math.max(0, x + 10))}px`;
        ghost.style.top = `${Math.max(0, drag.y - 40)}px`;
    }

    function autoScroll() {
        if (!drag?.started) return;
        const rect = viewport.getBoundingClientRect(), edge = Math.min(36, rect.width / 3);
        let speed = 0;
        if (drag.x < rect.left + edge) speed = -12 * Math.min(1, (rect.left + edge - drag.x) / edge);
        else if (drag.x > rect.right - edge) speed = 12 * Math.min(1, (drag.x - rect.right + edge) / edge);
        const before = viewport.scrollLeft;
        viewport.scrollLeft += speed;
        if (viewport.scrollLeft !== before) previewAt(drag.x);
        frame = requestAnimationFrame(autoScroll);
    }

    // Hover previews: mouse only. Inactive tabs show a live view after a delay.
    const accessibleTitle = entry => entry.unread ? `${entry.title} · ${unreadText(entry.unread)}` : entry.title;
    const tabTitle = entry => accessibleTitle(entry) + (canReorder && confirmed.ordered_ids.includes(entry.appId) ? `\n${tr('move')}` : '');
    const previewable = entry => !!entry && !entry.active && !!previewSource;
    const hoverPreview = previewSource ? createHoverPreview({
        host: element,
        sourceFor: entry => {
            if (!previewable(entry)) return null;
            // A diagonal path to the tray may briefly cross a tab. Hand off
            // only when its preview is actually about to open.
            if (flyout) closeFlyout();
            return previewSource(entry);
        },
        onActivate: node => { if (!press && !drag) activateNode(node); },
        blocked: () => !!editor || !!appMenu || !!press || !!drag || flyout?.pinned || assistActive()
            || appStrip.querySelector('[aria-expanded="true"]'),
        titleFor: tabTitle,
    }) : null;
    if (hoverPreview) {
        listen(list, 'pointerover', event => {
            if (event.pointerType !== 'mouse') return;
            const node = event.target.closest('.taskbar-item');
            if (node?._entry) hoverPreview.hover(node, previewable(node._entry));
        });
        listen(list, 'pointerout', event => {
            if (event.pointerType !== 'mouse' || !event.target.closest('.taskbar-item')) return;
            const next = event.relatedTarget?.closest?.('.taskbar-item');
            if (!next || !list.contains(next)) hoverPreview.leave();
        });
        listen(viewport, 'scroll', () => hoverPreview.hide(), { passive: true });
    }

    listen(document, 'pointerdown', (event) => {
        if (event.isPrimary === false || event.button !== 0) return;
        cancelInteraction();
        // A new press always starts a new click, even immediately after a drag.
        suppressedPointer = null;
    }, { capture: true });
    listen(document, 'click', (event) => {
        if (suppressedPointer === null || event.detail === 0) return;
        if (event.pointerId !== undefined && event.pointerId !== suppressedPointer) return;
        suppressedPointer = null;
        event.preventDefault(); event.stopImmediatePropagation();
        finishPress();
    }, { capture: true });
    listen(document, 'click', () => finishPress());
    listen(list, 'pointerdown', (event) => {
        const node = event.target.closest('.taskbar-item');
        if (event.isPrimary === false || event.button !== 0 || !node) return;
        press = { key: node._entry.key, appId: node._entry.appId, pointerId: event.pointerId, cancelled: false, released: false };
        if (!canReorder || saving || drag || !confirmed.ordered_ids.includes(node._entry.appId)) return;
        // Fingers keep native horizontal scrolling. Mouse/trackpad presses
        // and pen input can start sorting from anywhere on the tab.
        if (event.pointerType === 'touch') return;
        drag = { id: node._entry.appId, pointerId: event.pointerId, x: event.clientX, y: event.clientY,
            startX: event.clientX, startY: event.clientY, started: false, ids: visibleIds(), revision: confirmed.order_revision };
    });
    listen(document, 'pointermove', (event) => {
        if (!drag || drag.pointerId !== event.pointerId) return;
        drag.x = event.clientX; drag.y = event.clientY;
        if (!drag.started) {
            const dx = Math.abs(drag.x - drag.startX), dy = Math.abs(drag.y - drag.startY);
            if (dx < 5 || dx <= dy) return;
        }
        event.preventDefault();
        if (!drag.started) {
            drag.started = true;
            finishPress(false);
            viewport.focus({ preventScroll: true });
            viewport.setPointerCapture(event.pointerId);
            ghost = make('div', 'toolbar-drag-ghost', document.body);
            ghost.textContent = entries.find(e => e.appId === drag.id)?.label || drag.id;
            onInteraction(true); paint(); autoScroll();
        }
        previewAt(drag.x);
    }, { passive: false });
    listen(document, 'pointerup', (event) => {
        if (drag && event.pointerId === drag.pointerId) {
            const state = drag, rect = apps.getBoundingClientRect();
            const inside = event.clientX >= rect.left && event.clientX <= rect.right && event.clientY >= rect.top - 20 && event.clientY <= rect.bottom + 20;
            const changed = state.ids.join('\0') !== visibleIdsFromConfirmed().join('\0');
            cancelDrag();
            if (state.started && inside && changed) persist(state.ids, state.revision);
        }
        if (!press || event.pointerId !== press.pointerId) return;
        press.released = true;
        if (press.cancelled || event.target.closest('.taskbar-item')?.dataset.key !== press.key) {
            suppressedPointer = press.pointerId;
            finishPress();
        } else {
            // Native click normally finishes synchronously after pointerup.
            // Also allow delayed touch clicks, with a fallback if none arrives.
            pressTimer = setTimeout(finishPress, 500);
        }
    });
    const visibleIdsFromConfirmed = () => [...new Set(orderedEntries(confirmed.ordered_ids).map(e => e.appId).filter(id => confirmed.ordered_ids.includes(id)))];
    listen(document, 'pointercancel', (event) => {
        if (event.pointerId === press?.pointerId || event.pointerId === drag?.pointerId) cancelInteraction();
    });
    listen(element, 'pointerleave', (event) => {
        // A release inside an iframe never reaches this document. A pending
        // click that leaves the toolbar must not hold subsequent updates.
        // Touch also leaves after pointerup, before its compatibility click.
        if (event.pointerId === press?.pointerId && !press.released) cancelInteraction();
    });
    // Pen input can start with implicit capture on the tab; its transfer to
    // the viewport must not be mistaken for the drag losing capture.
    listen(viewport, 'lostpointercapture', (event) => {
        if (event.target === viewport && drag?.started) cancelDrag();
    });
    listen(window, 'blur', () => { closeFlyout(); closeAppMenu(); cancelAssistDrag({ pointerId: assistDrag?.pointerId }); cancelInteraction(); });
    listen(assistQuery, 'change', layout);
    if (window.visualViewport) {
        listen(window.visualViewport, 'resize', () => { placeAssist(); placeAssistMenu(); });
        listen(window.visualViewport, 'scroll', () => { placeAssist(); placeAssistMenu(); });
    }
    listen(document, 'visibilitychange', () => { if (document.hidden) { closeAppMenu(); cancelAssistDrag({ pointerId: assistDrag?.pointerId }); cancelInteraction(); closePanels(); resetNavigation(); } });
    listen(document, 'keydown', (event) => {
        if (event.key !== 'Escape') return;
        if (event.isComposing || event.keyCode === 229) return;
        if (editor) { event.preventDefault(); event.stopPropagation(); closeEditor(true); }
        else if (appMenu) { event.preventDefault(); event.stopPropagation(); closeAppMenu(true); }
        if (drag?.started) { event.preventDefault(); event.stopPropagation(); }
        cancelInteraction(); closeAssist();
    }, { capture: true });
    listen(list, 'dragstart', event => event.preventDefault());
    listen(viewport, 'wheel', (event) => {
        if (event.ctrlKey || Math.abs(event.deltaX) >= Math.abs(event.deltaY) || viewport.scrollWidth <= viewport.clientWidth) return;
        event.preventDefault(); event.stopPropagation();
        viewport.scrollLeft += event.deltaY * (event.deltaMode === 1 ? 24 : event.deltaMode === 2 ? viewport.clientWidth : 1);
    }, { passive: false });
    listen(viewport, 'scroll', () => { updateOverflow(); positionEditor(); if (appMenu) placePanel(appMenuPanel, appMenu.key); }, { passive: true });
    listen(previous, 'click', () => viewport.scrollBy({ left: -Math.max(100, viewport.clientWidth * .7), behavior: 'smooth' }));
    listen(next, 'click', () => viewport.scrollBy({ left: Math.max(100, viewport.clientWidth * .7), behavior: 'smooth' }));
    function revealAssist(generation) {
        if (generation !== assistOpen || menu.hidden || menu.classList.contains('closing')) return;
        menu.classList.remove('opening');
        placeAssistMenu();
    }

    function toggleAssist(open = menu.hidden) {
        clearTimeout(assistHideTimer);
        menu.classList.remove('closing');
        if (open) {
            const generation = ++assistOpen;
            menu.hidden = false;
            assist.setAttribute('aria-expanded', 'true');
            placeAssistMenu();
            if (!assistReducedMotion()) {
                const box = assist.getBoundingClientRect();
                const cx = box.left + box.width / 2, cy = box.top + box.height / 2;
                menu.classList.add('opening');
                for (const node of menu.querySelectorAll('.taskbar-pin:not([hidden]), .toolbar-assist-pager:not([hidden])')) {
                    node.style.transition = 'none';
                    node.style.left = `${cx}px`;
                    node.style.top = `${cy}px`;
                }
                requestAnimationFrame(() => {
                    if (generation !== assistOpen) return;
                    for (const node of menu.querySelectorAll('.taskbar-pin, .toolbar-assist-pager')) node.style.transition = '';
                    requestAnimationFrame(() => revealAssist(generation));
                });
            }
            onInteraction(true);
            return;
        }
        closeAssist();
    }
    listen(assist, 'pointerdown', (event) => {
        if (event.button !== 0 || !assistActive()) return;
        assistIgnoreClick = false;
        assistDrag = { pointerId: event.pointerId, x: event.clientX, y: event.clientY,
            left: assist.getBoundingClientRect().left, top: assist.getBoundingClientRect().top, moved: false };
        assist.setPointerCapture(event.pointerId);
    });
    listen(document, 'pointermove', (event) => {
        if (!assistDrag || assistDrag.pointerId !== event.pointerId) return;
        const dx = event.clientX - assistDrag.x, dy = event.clientY - assistDrag.y;
        if (!assistDrag.moved && Math.hypot(dx, dy) < 8) return;
        if (!assistDrag.moved) closeAssist();
        assistDrag.moved = true;
        event.preventDefault();
        const size = ASSIST_SIZE, margin = 8, frame = assistFrame();
        assist.style.left = `${Math.min(frame.right - size - margin, Math.max(frame.left + margin, assistDrag.left + dx))}px`;
        assist.style.top = `${Math.min(frame.bottom - size - margin, Math.max(frame.top + margin, assistDrag.top + dy))}px`;
    }, { passive: false });
    listen(document, 'pointerup', (event) => {
        if (!assistDrag || assistDrag.pointerId !== event.pointerId) return;
        const moved = assistDrag.moved;
        const box = assist.getBoundingClientRect();
        assistDrag = null;
        if (moved) { assistIgnoreClick = true; snapAssist(box.left, box.top); }
    });
    const cancelAssistDrag = (event) => {
        if (!assistDrag || (event.pointerId !== undefined && event.pointerId !== assistDrag.pointerId)) return;
        const moved = assistDrag.moved;
        assistDrag = null;
        if (moved) snapAssist(assist.getBoundingClientRect().left, assist.getBoundingClientRect().top);
        else placeAssist();
    };
    listen(assist, 'pointercancel', cancelAssistDrag);
    listen(assist, 'lostpointercapture', cancelAssistDrag);
    listen(assist, 'click', (event) => {
        if (!assistActive()) return;
        if (assistIgnoreClick) { assistIgnoreClick = false; event.preventDefault(); event.stopPropagation(); return; }
        event.stopPropagation();
        closeFlyout(); toggleAssist();
    });
    listen(assistPager, 'click', (event) => {
        event.preventDefault();
        event.stopPropagation();
        const toolsOnMenu = toolEntries.filter(tool => tool.node.parentNode === menu);
        const pages = Math.max(1, Math.ceil(toolsOnMenu.length / (ASSIST_PAGE - 1)));
        assistPage = assistPage >= pages - 1 ? 0 : assistPage + 1;
        placeAssistMenu();
    });

    // Tool handlers stop propagation. Close before opening another window,
    // but leave switches visible so their new state can be inspected.
    listen(menu, 'click', event => {
        const node = event.target.closest('.taskbar-pin');
        if (!node) return;
        if (!assist.hidden) closeAssist();
        else if (!toolEntries.find(tool => tool.node === node)?.toggle) closeFlyout();
    }, { capture: true });
    // Keep the shield through release so an iframe never receives half a click.
    listen(appMenuShield, 'pointerdown', event => {
        event.preventDefault(); event.stopPropagation();
        appMenuShield.setPointerCapture(event.pointerId);
    });
    listen(appMenuShield, 'click', event => {
        event.preventDefault(); event.stopPropagation(); closeAppMenu(true);
    });
    listen(appMenuShield, 'contextmenu', event => event.preventDefault());
    listen(appMenuShield, 'pointerup', event => {
        if (event.button !== 0) { event.preventDefault(); closeAppMenu(true); }
    });
    listen(document, 'pointerdown', event => {
        if (appMenu && event.target !== appMenuShield && !appMenuPanel.contains(event.target)) closeAppMenu();
    }, { capture: true });
    listen(document, 'pointerdown', (event) => {
        if (!renamePanel.contains(event.target)) closeEditor();
        if (!assist.contains(event.target) && !menu.contains(event.target)) closeAssist();
    });
    // The two right-hand popups share a single hover delay and a single owner.
    // A pointerenter alone can be caused by the auto-hidden bar sliding up.
    function closeFlyout(restore = false) {
        clearTimeout(hoverTimer); hoverTimer = 0;
        clearTimeout(leaveTimer);
        if (!flyout) return;
        const { button, panel } = flyout;
        flyout = null;
        panel.hidden = true;
        button.setAttribute('aria-expanded', 'false');
        if (restore) button.focus({ preventScroll: true });
        onInteraction(false);
    }

    function hoverBlocked() {
        return document.hidden || press || drag || editor || appMenu || (!assist.hidden && !menu.hidden)
            || appStrip.querySelector('[aria-expanded="true"]')
            || document.querySelector(`dialog[open], [data-ivnc-modal-blocked],
                .web-terminal-modal:not(.minimized), .pwd-overlay, .update-overlay, .force-update-modal,
                [role="dialog"]:not([hidden]), [role="menu"]:not([hidden])`);
    }

    function flyoutItems(panel) {
        return [...panel.querySelectorAll('button, [role="button"], a[href]')]
            .filter(node => !node.disabled && !node.classList.contains('disabled') && node.getClientRects().length);
    }

    function setupFlyout(button, panel) {
        panel.id = panel.className;
        panel.setAttribute('role', 'group');
        button.setAttribute('aria-expanded', 'false');
        button.setAttribute('aria-controls', panel.id);

        function show(pinned) {
            if (flyout?.button !== button) closeFlyout();
            clearTimeout(leaveTimer);
            if (!assist.hidden && !menu.hidden) finishCloseMenu();
            hoverPreview?.hide();
            flyout = { button, panel, pinned };
            panel.hidden = false;
            button.setAttribute('aria-expanded', 'true');
            onInteraction(true);
        }
        listen(button, 'pointermove', event => {
            if (event.buttons || !['mouse', 'pen'].includes(event.pointerType) || flyout?.pinned
                || hoverTimer || flyout?.button === button || hoverBlocked()) return;
            if (flyout) return show(false);
            hoverTimer = setTimeout(() => {
                hoverTimer = 0;
                if (!button.hidden && !hoverBlocked()) show(false);
            }, 120);
        });
        for (const target of [button, panel]) {
            listen(target, 'pointerenter', () => {
                if (flyout?.button === button) clearTimeout(leaveTimer);
            });
            listen(target, 'pointerleave', () => {
                clearTimeout(hoverTimer); hoverTimer = 0;
                if (flyout?.button !== button || flyout.pinned) return;
                clearTimeout(leaveTimer);
                leaveTimer = setTimeout(closeFlyout, 300);
            });
        }
        listen(button, 'click', event => {
            if (flyout?.button === button && flyout.pinned) return closeFlyout();
            show(true);
            if (event.detail === 0) flyoutItems(panel)[0]?.focus({ preventScroll: true });
        });
        listen(panel, 'keydown', event => {
            if (flyout?.panel !== panel || event.isComposing) return;
            const step = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: -1, ArrowDown: 1, Tab: event.shiftKey ? -1 : 1 }[event.key];
            if (!step) return;
            let items = flyoutItems(panel);
            if (panel === menu && (event.key === 'ArrowUp' || event.key === 'ArrowDown')) {
                // Disabled tools still occupy their grid cells.
                const column = items.filter(node => node.offsetLeft === document.activeElement.offsetLeft);
                if (column.length > 1) items = column;
            }
            const index = items.indexOf(document.activeElement);
            if (index < 0 || (event.key === 'Tab' && !items[index + step])) return;
            event.preventDefault();
            items[(index + step + items.length) % items.length].focus();
        });
    }

    function dismissOutside(event) {
        clearTimeout(hoverTimer); hoverTimer = 0;
        if (flyout && !flyout.button.contains(event.target) && !flyout.panel.contains(event.target)) closeFlyout();
    }
    listen(document, 'pointerdown', dismissOutside, { capture: true });
    listen(document, 'click', dismissOutside, { capture: true });
    listen(window, 'ivnc-overlay-interaction', () => { closeFlyout(); hoverPreview?.hide(); });
    listen(window, 'keydown', event => {
        if (event.key !== 'Escape' || event.isComposing || event.keyCode === 229) return;
        if (flyout) { event.preventDefault(); event.stopImmediatePropagation(); }
        closeFlyout(flyout?.pinned || flyout?.panel.contains(document.activeElement));
    }, { capture: true });
    setupFlyout(more, menu);
    setupFlyout(network.button, info);
    let resizeFrame = 0;
    const resize = new ResizeObserver(() => {
        if (resizeFrame) return;
        // Updating overflow arrows resizes the observed viewport.
        resizeFrame = requestAnimationFrame(() => { resizeFrame = 0; layout(); });
    });
    resize.observe(element); resize.observe(viewport); resize.observe(list); resize.observe(status);
    const translate = () => {
        previous.title = tr('previous'); next.title = tr('next'); assist.title = tr('assist');
        [previous, next, assist].forEach(n => n.setAttribute('aria-label', n.title));
        apps.setAttribute('aria-label', tr('apps'));
        more.setAttribute('aria-label', tr('more'));
        menu.setAttribute('aria-label', tr('more'));
        network.translate();
        renameCaption.textContent = tr('rename'); renamePanel.setAttribute('aria-label', tr('rename'));
        renameInput.setAttribute('aria-label', tr('rename')); renameCancel.textContent = tr('cancel');
        appMenuPanel.setAttribute('aria-label', tr('menu'));
        paintAppMenu();
        layout(); paint();
    };
    const untranslate = onLangChange(translate);
    translate();
    function addTool(node, { place = 'wide', available, index = toolEntries.length, toggle = false, inUse } = {}) {
        const label = make('span', 'toolbar-tool-label', node);
        toolEntries.splice(index, 0, { node, label, place, available, toggle, inUse });
        node.setAttribute('role', 'button'); node.tabIndex = 0;
        listen(node, 'keydown', event => {
            if (['Enter', ' '].includes(event.key) && !node.classList.contains('disabled')) {
                event.preventDefault(); event.stopPropagation();
                if (!event.repeat) node.click();
            }
        });
        layout();
    }
    // Query and activation share ordering, pending intent and eligibility.
    // A gesture can yield at an edge without sending a focus request.
    function navigationTarget(direction) {
        if (destroyed || saving || press || drag?.started || editor || appMenu || !menu.hidden || !info.hidden || ![-1, 1].includes(direction)) return null;
        const sorted = orderedEntries();
        const focused = sorted.findIndex(entry => navigation ? entry.key === navigation.key : entry.active);
        const current = focused < 0 ? (direction > 0 ? -1 : sorted.length) : focused;
        for (let index = current + direction; index >= 0 && index < sorted.length; index += direction) {
            const entry = sorted[index];
            if (entry.available !== false && entry.stable !== false) return entry;
        }
        return null;
    }
    return {
        updateNetwork: network.updateNetwork, updateIPv4Display: network.updateIPv4Display,
        addTool, refreshTools: layout,
        addAppControl(node) { appStrip.prepend(node); layout(); },
        windowAction(id, action, opener) {
            const entry = entries.find(e => e.appId === id && e.active && e.kind === 'shared');
            if (!canRename || !entry?.canManage || !entry.available || !['logs', 'restart', 'stop'].includes(action)) return;
            return runAppAction(action, { id, key: entry.key, entry }, opener);
        },
        canNavigate: direction => !!navigationTarget(direction),
        navigate(direction) {
            const entry = navigationTarget(direction);
            if (!entry || !activateEntry(entry)) return null;
            clearNotice();
            notice.textContent = entry.label;
            notice.hidden = false;
            noticeTimer = setTimeout(() => { notice.hidden = true; }, 1300);
            return entry.key;
        },
        resetNavigation,
        update(data, streams = [], streamActive = false) {
            acceptOrder(data);
            for (const w of data.windows || []) acceptName({ id: w.managed_app_id, name: w.managed_app_name, name_revision: w.name_revision });
            for (const s of streams) acceptName({ id: s.appId, name: s.appName, name_revision: s.nameRevision });
            entries = (data.windows || []).map(w => ({
                key: `window:${w.window_key || w.id}`, appId: w.managed_app_id,
                canRename: w.can_rename === true,
                canManage: !!w.managed_app_id && w.can_rename === true,
                kind: 'desktop', running: true,
                windowTitle: w.title || '', windowClass: w.app_id, windowKey: w.window_key || null,
                label: w.title || w.display_name || w.app_id || `Window ${w.id}`,
                title: `${w.title || w.display_name || w.app_id || ''} (${w.app_id || ''})`,
                active: w.focused && !streamActive,
                stable: typeof w.window_key === 'string' && w.window_key.length > 0,
                activate: () => activateWindow(w.id, w.window_key)
            })).concat(streams);
            if (navigation) {
                const target = entries.find(e => e.key === navigation.key && e.appId === navigation.appId);
                if (entries.find(e => e.active)?.key !== navigation.base) navigation.sawChange = true;
                if (!target || target.available === false || target.stable === false) resetNavigation(true, false);
                else if (target.active && (!navigation.wasActive || navigation.sawChange)) resetNavigation(false, false);
            }
            if (editor && !entries.some(e => e.key === editor.key && e.appId === editor.id && e.canRename)) closeEditor();
            if (appMenu && !entries.some(e => e.key === appMenu.key && e.appId === appMenu.id && e.canManage)) closeAppMenu();
            for (const id of names.keys()) if (!entries.some(e => e.appId === id)) names.delete(id);
            if (press && !entries.some(e => e.key === press.key && e.appId === press.appId)) press.cancelled = true;
            if (drag && (drag.revision !== confirmed.order_revision || drag.ids.length !== visibleIdsFromConfirmed().length || !drag.ids.every(id => entries.some(e => e.appId === id)))) cancelDrag();
            paint();
            hoverPreview?.sync(previewable);
        },
        interacting: () => !!editor || !!appMenu || !!press || !!drag?.started || !!assistDrag?.moved || !menu.hidden || !info.hidden,
        holdingNotice: () => noticeHoldsToolbar,
        destroy() {
            destroyed = true;
            clearTimeout(navigationTimer);
            cancelAnimationFrame(resizeFrame);
            clearTimeout(hoverTimer); clearTimeout(leaveTimer);
            network.destroy(); hoverPreview?.destroy();
            closeEditor(); closeAppMenu(); cancelInteraction(); requests.forEach(controller => controller.abort()); events.abort(); resize.disconnect();
            appMenuShield.remove();
            clearTimeout(noticeTimer); untranslate(); notifications.destroy();
            clearTimeout(assistHideTimer); assist.remove(); menu.remove(); element.remove(); nodes.clear();
        }
    };
}
