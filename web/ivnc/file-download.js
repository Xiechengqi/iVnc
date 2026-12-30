import { localized as tr, onLangChange } from './lib/i18n.js?v=1';
import { minimizeOtherOverlays, releaseOverlayInput } from './overlay-manager.js';
import styles from './file-download.css?inline';

const make = (tag, className, text) => {
    const node = document.createElement(tag);
    node.className = className;
    if (text != null) node.textContent = text;
    return node;
};
const svg = '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4M12 3v12m-5-5 5 5 5-5"/></svg>';
const save = () => tr('下载到本机', 'Save to this computer');
const title = () => tr('下载文件', 'Downloads');
const valid = file => typeof file?.name === 'string' && typeof file.id === 'string'
    && /^[A-Za-z0-9_-]{1,340}$/.test(file.id) && Number.isFinite(file.size) && file.size > 0;

function filename(name) {
    const safe = name.replace(/[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/g, '_');
    const node = make('span', 'download-name');
    node.title = safe;
    const dot = safe.lastIndexOf('.');
    const split = dot > 0 ? dot : safe.length;
    node.append(make('bdi', '', safe.slice(0, split)), make('bdi', 'download-extension', safe.slice(split)));
    return node;
}

function header(close) {
    const row = make('div', 'upload-toast-header');
    const button = make('button', 'upload-toast-close', '×');
    button.type = 'button';
    button.title = tr('关闭', 'Close');
    button.onclick = close;
    row.append(make('span', 'upload-toast-title', title()), button);
    return row;
}

export function createDownloads(toolbar, formatSize) {
    if (!document.getElementById('ivnc-download-styles')) {
        const style = make('style', '', styles);
        style.id = 'ivnc-download-styles';
        document.head.append(style);
    }
    const button = make('button', 'taskbar-pin');
    button.id = 'download-btn';
    button.type = 'button';
    button.innerHTML = svg;
    button.setAttribute('aria-haspopup', 'dialog');
    button.setAttribute('aria-expanded', 'false');
    let base, panel, list, request, listing, toast, timer, count = 0, single;
    const label = () => {
        button.title = title();
        button.setAttribute('aria-label', title());
    };
    label();
    // On a narrow window the tabs need the room: the button is under More tools.
    toolbar.addTool(button, { available: () => !!base });
    button.onclick = () => panel ? close(true) : open();

    function link(file) {
        const query = new URLSearchParams({ id: file.id });
        if (base === '/' && file.app) query.set('app', file.app);
        return base + 'api/downloads/file?' + query;
    }

    function dismiss() {
        clearTimeout(timer);
        toast?.remove();
        toast = single = null;
        count = 0;
    }
    function arm() {
        clearTimeout(timer);
        timer = setTimeout(() => {
            if (!toast?.matches(':hover, :focus-within')) dismiss();
        }, 8000);
    }
    function paintNotice() {
        const action = toast.querySelector('a');
        const summary = toast.querySelector('.download-summary');
        toast.querySelector('.upload-toast-close').title = tr('关闭', 'Close');
        toast.querySelector('.upload-toast-title').textContent = single ? tr('文件已就绪', 'File ready')
            : tr(count + ' 个文件已就绪', count + ' files ready');
        summary.replaceChildren();
        if (single) {
            summary.append(filename(single.name), make('span', 'download-size', formatSize(single.size)));
            action.href = link(single);
            action.download = '';
            action.textContent = save();
        } else {
            action.href = '#';
            action.removeAttribute('download');
            action.textContent = tr('打开下载列表', 'Open downloads');
        }
    }
    function ready(message) {
        if (!base || !Number.isSafeInteger(message?.count) || message.count <= 0
            || (message.count === 1 && !valid(message.file))) return;
        if (panel) { refresh(); return; }
        count += message.count;
        single = count === 1 ? message.file : null;
        if (!toast) {
            toast = make('div', 'upload-toast success download-notice allow-native-input');
            toast.setAttribute('role', 'status');
            const action = make('a', 'download-action');
            action.onclick = event => {
                if (!single) { event.preventDefault(); open(); }
                else setTimeout(dismiss, 0);
            };
            toast.append(header(dismiss), make('div', 'download-summary'), action);
            for (const type of ['pointerenter', 'focusin']) toast.addEventListener(type, () => clearTimeout(timer));
            for (const type of ['pointerleave', 'focusout']) toast.addEventListener(type, arm);
            document.body.append(toast);
        }
        paintNotice();
        arm();
    }

    function render() {
        const focused = list.contains(document.activeElement) && document.activeElement.href;
        list.replaceChildren();
        if (!listing) {
            list.textContent = listing === null ? tr('正在加载…', 'Loading…')
                : tr('无法读取文件，请重新打开列表。', 'Could not load files. Reopen the list to try again.');
            return;
        }
        const files = listing.files.slice(0, 200).filter(valid);
        if (!files.length) list.append(make('p', '', base === '/'
            ? tr('这里会显示上传目录和本机应用 Downloads 中的文件。', 'Files from the upload folder and local apps’ Downloads appear here.')
            : tr('这里会显示此应用 Downloads 中的文件。', 'Files saved in this app’s Downloads appear here.')));
        if (listing.folders) list.append(make('p', '', tr('不能下载文件夹，请先在应用内打包。', 'To download a folder, pack it into an archive in the app first.')));
        if (listing.truncated) list.append(make('p', '', tr('仅显示最新的 200 个文件。', 'Showing the newest 200 files.')));
        let restore;
        for (const file of files) {
            const row = make('a', 'download-row');
            row.href = link(file);
            row.download = '';
            const details = make('span', 'download-details');
            const time = new Date(file.modified).toLocaleString();
            const source = base === '/' ? (file.label || tr('上传目录', 'Upload folder')) : '';
            const name = filename(file.name);
            row.title = name.title;
            details.append(name, make('span', 'download-meta', [formatSize(file.size), time, source].filter(Boolean).join(' · ')));
            const icon = make('span', 'download-icon');
            icon.innerHTML = svg;
            icon.title = save();
            row.append(details, icon);
            list.append(row);
            if (row.href === focused) restore = row;
        }
        if (focused) (restore || panel.querySelector('button')).focus({ preventScroll: true });
    }
    async function refresh() {
        request?.abort();
        const current = request = new AbortController();
        try {
            const result = await fetch(base + 'api/downloads', { cache: 'no-store', signal: current.signal });
            if (!result.ok) throw Error();
            const data = await result.json();
            if (current.signal.aborted) return;
            listing = Array.isArray(data?.files) ? data : undefined;
        } catch {
            if (current.signal.aborted) return;
            listing = undefined;
        }
        render();
    }
    function close(restore) {
        if (!panel) return;
        request?.abort();
        panel.remove();
        panel = list = listing = null;
        button.setAttribute('aria-expanded', 'false');
        button.classList.remove('active');
        if (restore) [button, ...document.querySelectorAll('.toolbar-more, .toolbar-assist')]
            .find(node => node.getClientRects().length)?.focus({ preventScroll: true });
    }
    function open() {
        if (!base || panel) return;
        dismiss();
        releaseOverlayInput();
        minimizeOtherOverlays(controller);
        panel = make('section', 'download-panel allow-native-input');
        panel.setAttribute('role', 'dialog');
        panel.setAttribute('aria-label', title());
        list = make('div', 'download-list');
        panel.append(header(() => close(true)), list);
        document.body.append(panel);
        button.setAttribute('aria-expanded', 'true');
        button.classList.add('active');
        panel.querySelector('button').focus({ preventScroll: true });
        listing = null;
        render();
        refresh();
    }
    function escape(event) {
        if (event.key !== 'Escape' || event.isComposing || !panel) return;
        event.stopPropagation();
        event.preventDefault();
        close(true);
    }
    document.addEventListener('keydown', escape, true);
    const unsubscribe = onLangChange(() => {
        label();
        toolbar.refreshTools();
        if (toast) paintNotice();
        if (panel) {
            panel.setAttribute('aria-label', title());
            panel.querySelector('.upload-toast-title').textContent = title();
            panel.querySelector('button').title = tr('关闭', 'Close');
            render();
        }
    });
    const controller = {
        ready,
        route(next) {
            if (next === base) return;
            close(false);
            dismiss();
            base = next;
            toolbar.refreshTools();
        },
        contains: target => panel?.contains(target),
        isOpen: () => !!panel,
        minimize: () => close(false),
        destroy() {
            dismiss();
            close(false);
            document.removeEventListener('keydown', escape, true);
            unsubscribe();
        },
    };
    return controller;
}
