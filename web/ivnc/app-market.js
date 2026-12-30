import styles from './app-market.css?inline';
import { getLang, onLangChange } from './lib/i18n.js?v=1';

const strings = {
    zh: {
        title: '添加应用', search: '搜索应用', categories: '应用分类',
        all: '全部', searchCategory: '搜索', social: '社交', video: '视频', work: '工作', life: '生活',
        skills: 'AI 技能', add: '添加', adding: '正在添加…', added: '已添加', open: '打开', back: '返回',
        adopt: '补上 AI 技能', adopted: '已补上', complete: '技能已齐全', count: n => `${n} 个技能`,
        another: '再添加一个', independent: '数据和登录状态各自独立，可用于第二个账号。',
        homepage: '主页', maintainer: '维护方', instructions: 'AI 操作这个应用时会遵照以下说明，添加后可以修改',
        loading: '正在加载应用…', failed: '无法加载应用市场。', retry: '重试', empty: '没有匹配的应用',
        missing: '没有找到？自己添加网址或程序', custom: '高级：自定义添加',
        sources: '来源', builtin: '内置', refresh: '更新', refreshing: '正在更新…', remove: '移除', cancel: '取消',
        removeNote: '移除这个来源？已安装的应用、数据和技能都会保留。', confirmRemove: '确认移除',
        addSource: '添加来源', address: '来源地址', check: '检查', checking: '正在检查…', confirmAdd: '添加这个来源',
        examples: '支持 GitHub、GitLab 仓库地址或 .tar.gz、.tgz 压缩包直链。',
        trust: '社区来源由第三方维护，其中的 AI 技能会影响 AI 如何操作应用。请只添加你信任的来源。',
        appCount: n => n + ' 个应用', skipped: n => '已跳过 ' + n + ' 个无效应用', lastCheck: '上次检查',
        updates: '技能有更新', installedText: '已安装的内容', newText: '新内容', absent: '尚未安装', retired: '此技能将被移除',
        updateSkills: '更新技能', updated: '技能已更新', web: '网页应用',
        market_url: '请输入不含账号和密码的 HTTPS 仓库或压缩包地址。', market_unreachable: '无法连接到来源，请检查地址或稍后重试。',
        market_gitee: 'Gitee 只允许登录后下载压缩包。请改用 GitHub、GitLab 或可直接下载的 .tar.gz 地址。',
        market_not_archive: '这个地址返回的是网页，不是压缩包。',
        market_missing_json: '来源中找不到 market.json，请检查仓库或压缩包的目录结构。', market_invalid: '来源格式有误，请联系维护方。',
        market_too_large: '来源过大。压缩包最多 10 MiB，解压后最多 40 MiB，最多 5000 项。',
        market_id_taken: '来源 ID 已被占用，请检查是否已经添加。', market_id_changed: '来源 ID 已更改，已保留上次的内容。',
        market_storage: '无法保存来源，请检查存储空间和权限。', market_source_missing: '找不到这个来源。',
        market_source_limit: '最多可以添加 20 个来源。', market_preview_expired: '预览已失效，请重新检查来源。',
        chrome_missing: '需要安装 Chrome', web_engine_missing: '需要安装 Chrome 或 WebKitGTK',
        market_app_missing: '找不到此应用，请重新打开应用市场。', skill_io: '无法写入技能文件，请重试。',
        market_changed: '这个应用刚刚有更新，请重新查看后再继续。',
        market_mismatch: '应用已更改，请重新打开应用市场。', skill_limit: '一个应用最多可以添加 20 个技能。',
        skill_exists: '已有同名文件，无法添加技能。', app_not_found: '找不到应用。', network: '请求失败，请重试。',
    },
    en: {
        title: 'Add an app', search: 'Search apps', categories: 'Categories',
        all: 'All', searchCategory: 'Search', social: 'Social', video: 'Video', work: 'Work', life: 'Life',
        skills: 'AI skills', add: 'Add', adding: 'Adding…', added: 'Added', open: 'Open', back: 'Back',
        adopt: 'Add AI skills', adopted: 'AI skills added', complete: 'All skills present', count: n => n === 1 ? '1 skill' : `${n} skills`,
        another: 'Add another', independent: 'Each copy has its own data and sign-in, so you can use a second account.',
        homepage: 'Homepage', maintainer: 'Maintained by', instructions: 'AI follows these instructions when using this app. You can edit them after adding it.',
        loading: 'Loading apps…', failed: 'Could not load the app market.', retry: 'Retry', empty: 'No matching apps',
        missing: 'Can’t find it? Add a URL or program yourself.', custom: 'Advanced: Custom app',
        sources: 'Sources', builtin: 'Built in', refresh: 'Refresh', refreshing: 'Refreshing…', remove: 'Remove', cancel: 'Cancel',
        removeNote: 'Remove this source? Installed apps, their data and skills will stay.', confirmRemove: 'Confirm removal',
        addSource: 'Add a source', address: 'Source address', check: 'Check', checking: 'Checking…', confirmAdd: 'Add this source',
        examples: 'Use a GitHub or GitLab repository, or a direct link to a .tar.gz or .tgz archive.',
        trust: 'Third parties maintain community sources. Their AI skills affect how AI operates apps. Only add sources you trust.',
        appCount: n => n === 1 ? '1 app' : n + ' apps', skipped: n => n === 1 ? 'Skipped 1 invalid app' : 'Skipped ' + n + ' invalid apps', lastCheck: 'Last checked',
        updates: 'Skill updates available', installedText: 'Installed text', newText: 'New text', absent: 'Not installed yet', retired: 'This skill will be removed',
        updateSkills: 'Update skills', updated: 'Skills updated', web: 'Web app',
        market_url: 'Enter an HTTPS repository or archive address without a username or password.', market_unreachable: 'Could not reach the source. Check the address or try again later.',
        market_gitee: 'Gitee only lets signed-in people download archives. Use GitHub, GitLab or a direct .tar.gz address.',
        market_not_archive: 'This address returned a web page, not an archive.',
        market_missing_json: 'No market.json found. Check the repository or archive layout.', market_invalid: 'Invalid source format. Contact the maintainer.',
        market_too_large: 'Source too large. The limits are 10 MiB compressed, 40 MiB unpacked and 5,000 entries.',
        market_id_taken: 'This source ID is already in use.', market_id_changed: 'The source ID changed. The previous copy was kept.',
        market_storage: 'Could not save the source. Check disk space and permissions.', market_source_missing: 'Source not found.',
        market_source_limit: 'You can add up to 20 sources.', market_preview_expired: 'Preview expired. Check the source again.',
        chrome_missing: 'Requires Chrome', web_engine_missing: 'Requires Chrome or WebKitGTK',
        market_app_missing: 'App not found. Reopen the market and try again.', skill_io: 'Could not write skill files. Try again.',
        market_changed: 'This app was just updated. Review it again before you continue.',
        market_mismatch: 'This app has changed. Reopen the market.', skill_limit: 'Each app can have up to 20 skills.',
        skill_exists: 'A file with this name already exists.', app_not_found: 'App not found.', network: 'Request failed. Please try again.',
    },
};

async function request(path, body, signal, method = 'POST') {
    const response = await fetch('/api/market/' + path, {
        method, headers: { 'Content-Type': 'application/json' }, signal, body: JSON.stringify(body),
    });
    const data = await response.json();
    if (!response.ok || data.error) throw Object.assign(new Error(data.error), { code: data.code });
    return data;
}

export function marketChangedMessage() {
    return strings[getLang()].market_changed;
}

// The built-in catalogue omits digest, so JSON.stringify leaves it out.
function packageRef({ source, id, digest }) {
    return { source, id, digest };
}

export function adoptMarketSkills(app, appId, signal) {
    return request('adopt', { ...packageRef(app), app_id: appId }, signal);
}

function element(tag, className, text) {
    const node = document.createElement(tag);
    node.className = className;
    if (text != null) node.textContent = text;
    return node;
}

function button(className, text, click) {
    const node = element('button', className, text);
    node.type = 'button';
    node.onclick = click;
    return node;
}

// Keep the same dialog session (and its original opener) across views.
export function openAppMarket({ dialogs, session, onOpen, onInstalled, showCustom, leaveCustom, newCreationId, createDesktopRecord }) {
    const style = document.createElement('style');
    style.textContent = styles;
    document.head.append(style);
    const modal = session.element.querySelector('.app-modal');
    const title = modal.querySelector('h2');
    const back = button('market-back', '', goBack);
    title.before(back);
    const root = element('div', 'app-market');
    root.id = 'app-market';
    root.innerHTML = `
        <div class="market-filters">
            <label class="market-search">
                <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
                    <circle cx="10" cy="10" r="7"/><path d="m15 15 6 6"/>
                </svg>
                <input type="search" id="market-search" autocomplete="off" spellcheck="false">
            </label>
            <div class="market-categories" role="group"></div>
        </div>
        <div class="market-results" role="region"></div>
        <div class="market-footer"><span></span><div class="market-actions">
            <button id="market-sources" type="button" class="btn btn-cancel"></button>
            <button id="market-custom" type="button" class="btn btn-cancel"></button>
        </div></div>`;
    title.parentNode.after(root);
    const [filters, results, footer] = root.children;
    const search = root.querySelector('input'), categories = filters.lastElementChild;
    const [sources, custom] = footer.lastElementChild.children;
    const signal = session.abort.signal;
    const key = app => app.source + '/' + app.id;
    const selector = app => 'article[data-source="' + CSS.escape(app.source) + '"][data-id="' + CSS.escape(app.id) + '"]';
    const tr = key => Object.hasOwn(strings[getLang()], key) ? strings[getLang()][key] : undefined;
    const local = text => text[getLang()];
    const attempts = new Map();
    const adopted = new Set(), updated = new Set();
    let managing = false, address = '', preview, removing, sourceError;
    let data, category = 'all', detail, previous, scroll = 0, busy, failure;
    // The desktop delivers its action while the console frame still has zero width.
    const view = window.frameElement?.ownerDocument.defaultView || window;
    const touch = view.navigator.maxTouchPoints > 0 || view.matchMedia('(pointer: coarse), (max-width: 600px)').matches;
    const initial = touch ? modal : search;

    function showList() {
        session.kind = 'market';
        modal.classList.add('is-market');
        root.hidden = false;
        detail = null;
        managing = false;
        removing = null;
        render();
        results.scrollTop = scroll;
        session.initialFocus = initial;
        const opener = previous === custom || previous === sources ? previous
            : previous && results.querySelector(selector(previous) + ' .market-info');
        if (opener) opener.focus({ preventScroll: true });
        else dialogs.focus();
    }

    function goBack() {
        if (busy || session.saving || session.creationAttempt) return;
        if (root.hidden) leaveCustom();
        showList();
    }

    custom.onclick = () => {
        if (busy) return;
        previous = custom;
        scroll = results.scrollTop;
        back.hidden = false;
        root.hidden = true;
        modal.classList.remove('is-market');
        session.kind = 'custom';
        showCustom();
    };

    function showDetails(app) {
        if (busy) return;
        previous = app;
        scroll = results.scrollTop;
        detail = app;
        render();
        results.scrollTop = 0;
        session.initialFocus = back;
        dialogs.focus();
    }

    function finish(app) {
        dialogs.close();
        if (onOpen) onOpen(app);
        else onInstalled(app);
    }

    async function reviewAgain(app, error) {
        attempts.delete(key(app));
        if (!detail) scroll = results.scrollTop;
        previous = app;
        detail = app;
        try {
            const next = await fetchCatalog();
            const replacement = next.apps.find(item => key(item) === key(app));
            if (replacement) {
                data = next;
                detail = replacement;
            }
        } catch {
            // The previous digest remains protected if the reload fails.
        }
        failure = { app: detail, error };
    }

    async function submit(app, { match, copy } = {}) {
        if (busy || (!match && !copy && app.unavailable)) return;
        busy = match || copy || app;
        failure = null;
        session.setLocked(true);
        render();
        modal.focus({ preventScroll: true });
        let saved;
        try {
            if (copy) {
                await request('update', { ...packageRef(app), app_id: copy.id }, signal);
                copy.updates = [];
                updated.add(copy.id);
            } else if (match) {
                await adoptMarketSkills(app, match.id, signal);
                adopted.add(match);
            } else {
                if (!attempts.has(key(app))) {
                    const body = { ...packageRef(app), lang: getLang() };
                    attempts.set(key(app), { id: newCreationId(), body });
                }
                saved = await createDesktopRecord(attempts.get(key(app)), '/api/market/install');
            }
        } catch (error) {
            if (error.code === 'market_changed') await reviewAgain(app, error);
            else {
                if (error.definitive) attempts.delete(key(app));
                failure = { app, match, copy, error };
            }
        } finally {
            busy = null;
            session.setLocked(false);
        }
        if (!session.isCurrent()) return;
        if (saved) return finish(saved);
        render();
        if (failure?.error.code === 'market_changed') {
            results.scrollTop = 0;
            session.initialFocus = back;
            results.querySelector('[role="alert"]')?.focus({ preventScroll: true });
            return;
        }
        if (copy) {
            const area = results.querySelector('.market-updates[data-app-id="' + CSS.escape(copy.id) + '"]');
            (area?.querySelector('button') || area)?.focus();
            return;
        }
        const area = results.querySelector(match ? `.market-match[data-app-id="${CSS.escape(match.id)}"]`
            : selector(app));
        area?.querySelector(failure ? '.market-error' : '[role="status"]')?.scrollIntoView({ block: 'nearest' });
        area?.querySelector(match ? '.market-adopt, [role="status"]' : '.market-install')?.focus({ preventScroll: true });
    }

    function tile(app) {
        const node = element('span', 'market-tile');
        node.setAttribute('aria-hidden', 'true');
        if (app.icon) {
            const icon = new Image();
            icon.alt = '';
            icon.src = 'data:image/png;base64,' + app.icon;
            node.append(icon);
        } else {
            node.style.backgroundColor = app.color;
            node.textContent = Array.from(local(app.name))[0];
        }
        return node;
    }

    function errorMessage(error = failure.error) {
        const message = element('p', 'market-error', tr(error.code) || error.message || tr('network'));
        message.setAttribute('role', 'alert');
        return message;
    }

    function matchRow(app, match) {
        const row = element('div', 'market-match');
        row.dataset.appId = match.id;
        const showName = detail || app.matching.length > 1 || match.name !== local(app.name);
        row.append(element('span', 'market-match-name', showName ? match.name : tr('count')(match.missing_skills)));
        if (adopted.has(match)) {
            const status = element('span', 'market-added', tr('adopted'));
            status.tabIndex = -1;
            status.setAttribute('role', 'status');
            row.append(status);
        } else if (match.missing_skills) {
            const add = button('btn btn-cancel market-adopt', tr(busy === match ? 'adding' : 'adopt'), () => submit(app, { match }));
            add.disabled = !!busy;
            row.append(add);
        } else if (app.skills.length) row.append(element('span', 'market-added', tr('complete')));
        if (failure?.match === match) row.append(errorMessage());
        return row;
    }

    sources.onclick = () => {
        if (busy || !data) return;
        previous = sources;
        scroll = results.scrollTop;
        managing = true;
        render();
        results.scrollTop = 0;
        session.initialFocus = back;
        dialogs.focus();
    };

    async function sourceAction(action, source) {
        if (busy) return;
        busy = { action, id: source?.id };
        sourceError = null;
        if (action === 'check') preview = null;
        session.setLocked(action === 'add' || action === 'remove');
        render();
        modal.focus({ preventScroll: true });
        try {
            if (action === 'check') {
                preview = await request('sources/preview', { url: address.trim() }, signal);
            } else {
                if (action === 'add') {
                    await request('sources', { token: preview.token }, signal);
                    preview = null;
                    address = '';
                } else if (action === 'remove') {
                    await request('sources/' + encodeURIComponent(source.id), undefined, signal, 'DELETE');
                    removing = null;
                } else {
                    await request('sources/refresh', { id: source.id }, signal);
                }
                data = await fetchCatalog();
            }
        } catch (error) {
            if (action === 'add') preview = null;
            sourceError = { error, id: source?.id };
        } finally {
            busy = null;
            session.setLocked(false);
        }
        if (!session.isCurrent()) return;
        render();
        const target = sourceError ? '.market-sources [role="alert"]' : action === 'check' ? '.market-preview'
            : source ? '.market-source[data-source="' + CSS.escape(source.id) + '"]' : '.market-source:last-child';
        const node = results.querySelector(target) || back;
        node.focus({ preventScroll: true });
        node.scrollIntoView({ block: 'nearest' });
    }

    function sourceRow(source) {
        const row = element('section', 'market-source');
        row.tabIndex = -1;
        row.dataset.source = source.id;
        const count = data.apps.filter(app => app.source === source.id).length;
        const summary = element('div', 'market-source-summary');
        const info = element('div', 'market-source-info');
        info.append(element('h3', '', local(source.name)), element('span', '', tr('appCount')(count)));
        if (source.url) info.append(element('p', 'market-url', source.url));
        summary.append(info);
        row.append(summary);
        if (source.builtin || source.id === 'official') {
            summary.append(element('span', 'market-added', tr('builtin')));
            return row;
        }
        const actions = element('div', 'market-actions');
        const refreshing = busy?.action === 'refresh' && busy.id === source.id;
        actions.append(button('btn btn-cancel market-refresh', tr(refreshing ? 'refreshing' : 'refresh'), () => sourceAction('refresh', source)),
            button('btn btn-cancel market-remove', tr('remove'), () => {
                removing = source.id;
                sourceError = null;
                render();
                results.querySelector('.market-cancel-remove').focus();
            }));
        if (removing !== source.id) summary.append(actions);
        if (sourceError?.id === source.id) row.append(errorMessage(sourceError.error));
        else if (source.error) row.append(element('p', 'market-error', tr(source.error_code) || source.error));
        else if (source.checked_at) {
            const date = new Date(typeof source.checked_at === 'number' ? source.checked_at * 1000 : source.checked_at);
            row.append(element('p', 'market-checked', tr('lastCheck') + ' · ' + date.toLocaleString(getLang())));
        }
        if (removing === source.id) {
            const confirm = element('div', 'market-confirm');
            const controls = element('div', 'market-actions');
            controls.append(button('btn btn-cancel market-cancel-remove', tr('cancel'), () => {
                removing = null;
                render();
                results.querySelector('[data-source="' + CSS.escape(source.id) + '"] .market-remove').focus();
            }), button('btn btn-stop market-confirm-remove', tr('confirmRemove'), () => sourceAction('remove', source)));
            confirm.append(element('p', '', tr('removeNote')), controls);
            row.append(confirm);
        }
        return row;
    }

    function sourcePreview() {
        const block = element('section', 'market-preview');
        block.tabIndex = -1;
        block.append(element('h3', '', local(preview.source.name) + ' · ' + preview.source.id),
            element('p', 'market-checked', tr('appCount')(preview.apps.length) + ' · ' + tr('skipped')(preview.skipped)));
        for (const app of preview.apps) {
            const entry = element('div', 'market-preview-app');
            entry.append(element('h4', '', local(app.name) + ' · ' + (app.kind === 'chrome' ? 'Chrome' : tr('web'))),
                element('p', '', local(app.summary)));
            if (app.url) entry.append(element('p', 'market-url', app.url));
            if (app.skills.length) entry.append(element('p', '', tr('skills') + ' · ' + app.skills.join(', ')));
            block.append(entry);
        }
        block.append(element('p', 'market-trust', tr('trust')),
            button('btn btn-save market-confirm-add', tr(busy?.action === 'add' ? 'adding' : 'confirmAdd'), () => sourceAction('add')));
        return block;
    }

    function renderSources() {
        const panel = element('div', 'market-sources');
        const list = element('div', 'market-source-list');
        for (const source of data.sources) list.append(sourceRow(source));
        const form = element('section', 'market-add-source');
        const field = element('div', 'market-source-field');
        const input = element('input', '');
        input.type = 'url';
        input.autocomplete = 'off';
        input.spellcheck = false;
        input.value = address;
        input.placeholder = 'https://github.com/owner/repo';
        input.setAttribute('aria-label', tr('address'));
        const check = button('btn btn-save market-check', tr(busy?.action === 'check' ? 'checking' : 'check'), () => sourceAction('check'));
        check.disabled = !address.trim();
        input.oninput = () => {
            address = input.value;
            preview = null;
            if (!sourceError?.id) sourceError = null;
            form.querySelector('.market-preview, .market-error')?.remove();
            check.disabled = !address.trim();
        };
        input.onkeydown = event => {
            if (event.key === 'Enter' && !event.isComposing) {
                event.preventDefault();
                check.click();
            }
        };
        field.append(input, check);
        form.append(element('h3', '', tr('addSource')), field, element('p', 'market-examples', tr('examples')),
            element('code', '', 'https://github.com/owner/repo/tree/main'),
            element('code', '', 'https://example.org/market.tar.gz'));
        if (sourceError && !sourceError.id) form.append(errorMessage(sourceError.error));
        if (preview) form.append(sourcePreview());
        panel.append(list, form);
        for (const alert of panel.querySelectorAll('[role="alert"]')) alert.tabIndex = -1;
        if (busy) for (const control of panel.querySelectorAll('input, button')) control.disabled = true;
        results.append(panel);
    }

    function updateRow(app, copy) {
        const row = element('section', 'market-updates');
        row.dataset.appId = copy.id;
        const done = !copy.updates?.length && updated.has(copy.id);
        row.append(element('h3', '', copy.name + ' · ' + tr(done ? 'updated' : 'updates')));
        if (done) {
            row.setAttribute('role', 'status');
            row.tabIndex = -1;
            return row;
        }
        for (const change of copy.changes) {
            const section = element('div', 'market-skill');
            section.append(element('h4', '', change.name),
                element('p', '', tr('installedText')), element('pre', '', change.installed ?? tr('absent')),
                element('p', '', tr('newText')), element('pre', '', change.new ?? tr('retired')));
            row.append(section);
        }
        const apply = button('btn btn-save market-update', tr(busy === copy ? 'refreshing' : 'updateSkills'),
            () => submit(app, { copy }));
        apply.disabled = !!busy;
        row.append(apply);
        if (failure?.copy === copy) row.append(errorMessage());
        return row;
    }

    function card(app, expanded = false) {
        const item = element('article', expanded ? 'market-detail' : 'market-card');
        item.dataset.id = app.id;
        item.dataset.source = app.source;
        const source = data.sources.find(s => s.id === app.source);
        const installed = app.installed[0] || app.matching[0];
        const heading = element('div', 'market-heading');
        const info = expanded ? element('div', 'market-info')
            : button('market-info', '', () => showDetails(app));
        const text = element('span', 'market-copy');
        const name = element('span', 'market-name', local(app.name));
        text.append(name);
        if (app.skills.length) text.append(element('span', 'market-skill-badge', tr('skills')));
        if (app.installed.some(a => a.updates?.length)) text.append(element('span', 'market-update-badge', tr('updates')));
        if (!expanded && data.sources.length > 1 && !source.builtin && source.id !== 'official') {
            text.append(element('span', 'market-source-name', local(source.name)));
        }
        if (!expanded) text.append(element('span', 'market-summary', local(app.summary)));
        info.append(tile(app), text);
        heading.append(info);
        if (!expanded) info.disabled = !!busy;
        if (installed) {
            heading.append(element('span', 'market-added', tr('added')));
            if (onOpen) {
                const open = button('btn btn-cancel market-open', tr('open'), () =>
                    finish({ id: installed.id, name: installed.name }));
                open.disabled = !!busy || !!app.unavailable;
                heading.append(open);
            }
        }
        item.append(heading);
        const changed = failure?.app === app && failure.error.code === 'market_changed';
        if (expanded && changed) {
            const notice = errorMessage();
            notice.tabIndex = -1;
            item.append(notice);
        }
        if (expanded) {
            item.append(element('p', 'market-description', local(app.summary)));
            const meta = element('div', 'market-meta');
            const home = element('a', '', tr('homepage'));
            home.href = app.homepage;
            home.target = '_blank';
            home.rel = 'noopener noreferrer';
            meta.append(home, element('span', '', tr('maintainer') + ' · ' + local(source.name)));
            item.append(meta);
            for (const copy of app.installed) {
                if (copy.updates?.length || updated.has(copy.id)) item.append(updateRow(app, copy));
            }
            for (const match of app.matching) item.append(matchRow(app, match));
        } else {
            const match = app.matching.find(m => adopted.has(m)) ||
                (!app.installed.length && app.matching.find(m => m.missing_skills));
            if (match) item.append(matchRow(app, match));
        }
        if (!installed || expanded) {
            const label = busy === app ? 'adding' : installed ? 'another' : 'add';
            const add = button('btn btn-save market-install', tr(label), () => submit(app));
            add.disabled = !!busy || !!app.unavailable;
            if (installed) {
                const extra = element('div', 'market-another');
                extra.append(element('span', '', tr('independent')), add);
                item.append(extra);
            } else heading.append(add);
        }
        if (app.unavailable) item.append(element('p', 'market-reason', tr(app.unavailable) || tr('web_engine_missing')));
        if (!changed && failure?.app === app && !failure.match && !failure.copy) item.append(errorMessage());
        if (expanded && app.skills.length) {
            item.append(element('h3', '', tr('skills')), element('p', 'market-description', tr('instructions')));
            for (const skill of app.skills) {
                const section = element('section', 'market-skill');
                section.append(element('h4', '', skill.name), element('p', '', skill.description),
                    element('pre', '', skill.body));
                item.append(section);
            }
        }
        return item;
    }

    function renderResults() {
        results.replaceChildren();
        if (managing) {
            renderSources();
            return;
        }
        if (detail) {
            results.append(card(detail, true));
            return;
        }
        const query = search.value.trim().toLowerCase();
        const apps = data?.apps.filter(app => (category === 'all' || app.category === category)
            && [app.id, app.name.zh, app.name.en, app.summary.zh, app.summary.en].some(value => value.toLowerCase().includes(query)));
        if (!apps?.length) {
            const status = element('div', 'market-status', tr(data === null ? 'failed' : data ? 'empty' : 'loading'));
            status.setAttribute('role', 'status');
            if (data === null) status.append(button('btn btn-cancel market-retry', tr('retry'), load));
            results.append(status);
            return;
        }
        const grid = element('div', 'market-grid');
        for (const app of apps) grid.append(card(app));
        results.append(grid);
    }

    function render() {
        back.textContent = tr('back');
        if (root.hidden) return;
        title.textContent = tr(managing ? 'sources' : 'title');
        back.hidden = !detail && !managing;
        back.disabled = !!busy;
        filters.hidden = footer.hidden = !!detail || managing;
        sources.textContent = tr('sources');
        sources.disabled = !data || !!busy;
        search.setAttribute('aria-label', tr('search'));
        search.placeholder = tr('search');
        search.disabled = custom.disabled = !!busy;
        // Skill text can be much longer than the dialog and has no links to tab to.
        results.tabIndex = detail || managing ? 0 : -1;
        results.setAttribute('aria-label', detail ? local(detail.name) : title.textContent);
        results.setAttribute('aria-busy', String(!!busy || data === undefined));
        categories.setAttribute('aria-label', tr('categories'));
        for (const btn of categories.children) {
            const id = btn.dataset.category;
            btn.textContent = tr(id === 'search' ? 'searchCategory' : id);
            btn.setAttribute('aria-pressed', String(category === id));
            btn.disabled = !!busy;
        }
        footer.firstChild.textContent = tr('missing');
        custom.textContent = tr('custom');
        renderResults();
    }

    for (const id of ['all', 'search', 'social', 'video', 'work', 'life']) {
        const btn = button('market-category', '', () => {
            category = id;
            render();
            results.scrollTop = 0;
        });
        btn.dataset.category = id;
        categories.append(btn);
    }
    search.oninput = () => { renderResults(); results.scrollTop = 0; };

    async function fetchCatalog() {
        const response = await fetch('/api/market', { cache: 'no-store', signal });
        const result = await response.json();
        if (!response.ok || !Array.isArray(result.apps) || !Array.isArray(result.sources)) throw new Error(tr('failed'));
        return result;
    }

    async function refreshDue(current) {
        try {
            const { checked } = await request('sources/refresh', {}, signal);
            if (!checked || current !== data) return;
            const next = await fetchCatalog();
            if (!session.isCurrent() || current !== data || busy) return;
            const focused = results.querySelector('input:focus');
            data = next;
            if (detail) {
                // Keep the reviewed text and digest together while the user reads.
                // A click on a superseded package will prompt a fresh review.
                const latest = data.apps.find(app => key(app) === key(detail));
                if (!latest || latest.digest === detail.digest) detail = latest;
            }
            render();
            if (focused) results.querySelector('input')?.focus({ preventScroll: true });
        } catch {
            // Keep the local catalogue usable. A failed check is recorded per source.
        }
    }

    async function load() {
        data = undefined;
        render();
        try {
            data = await fetchCatalog();
        } catch {
            data = null;
        }
        if (!session.isCurrent()) return;
        render();
        if (data) refreshDue(data);
    }

    const unsubscribe = onLangChange(() => {
        // Translations preserve the result order but replace the card controls.
        const actions = 'button, a, input';
        const index = [...results.querySelectorAll(actions)].indexOf(document.activeElement);
        render();
        if (index >= 0) results.querySelectorAll(actions)[index]?.focus();
    });
    session.abort.signal.addEventListener('abort', () => {
        unsubscribe();
        style.remove();
        modal.classList.remove('is-market');
        back.remove();
        root.remove();
    });
    showList();
    load();
}
