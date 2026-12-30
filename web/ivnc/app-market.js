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
        chrome_missing: '需要安装 Chrome', web_engine_missing: '需要安装 Chrome 或 WebKitGTK',
        market_app_missing: '找不到此应用，请重新打开应用市场。', skill_io: '无法写入技能文件，请重试。',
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
        chrome_missing: 'Requires Chrome', web_engine_missing: 'Requires Chrome or WebKitGTK',
        market_app_missing: 'App not found. Reopen the market and try again.', skill_io: 'Could not write skill files. Try again.',
        market_mismatch: 'This app has changed. Reopen the market.', skill_limit: 'Each app can have up to 20 skills.',
        skill_exists: 'A file with this name already exists.', app_not_found: 'App not found.', network: 'Request failed. Please try again.',
    },
};

export async function adoptMarketSkills({ source, id }, appId, signal) {
    const response = await fetch('/api/market/adopt', {
        method: 'POST', headers: { 'Content-Type': 'application/json' }, signal,
        body: JSON.stringify({ source, id, app_id: appId }),
    });
    const data = await response.json();
    if (!response.ok || data.error) throw Object.assign(new Error(data.error), { code: data.code });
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

// Keep the same dialog session (and its original opener) for all three views.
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
        <div class="market-footer"><span></span><button id="market-custom" type="button" class="btn btn-cancel"></button></div>`;
    title.parentNode.after(root);
    const [filters, results, footer] = root.children;
    const search = root.querySelector('input'), categories = filters.lastElementChild;
    const custom = footer.lastElementChild;
    const tr = key => Object.hasOwn(strings[getLang()], key) ? strings[getLang()][key] : undefined;
    const local = text => text[getLang()];
    const attempts = new Map();
    const adopted = new Set();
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
        render();
        results.scrollTop = scroll;
        session.initialFocus = initial;
        const opener = previous === custom ? custom : previous && results.querySelector(`[data-id="${CSS.escape(previous)}"] .market-info`);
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
        previous = app.id;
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

    async function submit(app, match) {
        if (busy || (!match && app.unavailable)) return;
        busy = match || app;
        failure = null;
        session.setLocked(true);
        render();
        modal.focus({ preventScroll: true });
        let saved;
        try {
            if (match) {
                await adoptMarketSkills(app, match.id, session.abort.signal);
                adopted.add(match);
            } else {
                if (!attempts.has(app)) {
                    const body = { source: app.source, id: app.id, lang: getLang() };
                    attempts.set(app, { id: newCreationId(), body });
                }
                saved = await createDesktopRecord(attempts.get(app), '/api/market/install');
            }
        } catch (error) {
            if (error.definitive) attempts.delete(app);
            failure = { app, match, error };
        } finally {
            busy = null;
            session.setLocked(false);
        }
        if (!session.isCurrent()) return;
        if (saved) return finish(saved);
        render();
        const area = results.querySelector(match ? `.market-match[data-app-id="${CSS.escape(match.id)}"]`
            : `article[data-id="${CSS.escape(app.id)}"]`);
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

    function errorMessage() {
        const { error } = failure;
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
            const add = button('btn btn-cancel market-adopt', tr(busy === match ? 'adding' : 'adopt'), () => submit(app, match));
            add.disabled = !!busy;
            row.append(add);
        } else if (app.skills.length) row.append(element('span', 'market-added', tr('complete')));
        if (failure?.match === match) row.append(errorMessage());
        return row;
    }

    function card(app, expanded = false) {
        const item = element('article', expanded ? 'market-detail' : 'market-card');
        item.dataset.id = app.id;
        const installed = app.installed[0] || app.matching[0];
        const heading = element('div', 'market-heading');
        const info = expanded ? element('div', 'market-info')
            : button('market-info', '', () => showDetails(app));
        const text = element('span', 'market-copy');
        const name = element('span', 'market-name', local(app.name));
        text.append(name);
        if (app.skills.length) text.append(element('span', 'market-skill-badge', tr('skills')));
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
        if (expanded) {
            item.append(element('p', 'market-description', local(app.summary)));
            const meta = element('div', 'market-meta');
            const home = element('a', '', tr('homepage'));
            home.href = app.homepage;
            home.target = '_blank';
            home.rel = 'noopener noreferrer';
            const source = data.sources.find(s => s.id === app.source);
            meta.append(home, element('span', '', tr('maintainer') + ' · ' + local(source.name)));
            item.append(meta);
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
        if (failure?.app === app && !failure.match) item.append(errorMessage());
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
        title.textContent = tr('title');
        back.hidden = !detail;
        back.disabled = !!busy;
        filters.hidden = footer.hidden = !!detail;
        search.setAttribute('aria-label', tr('search'));
        search.placeholder = tr('search');
        search.disabled = custom.disabled = !!busy;
        // Skill text can be much longer than the dialog and has no links to tab to.
        results.tabIndex = detail ? 0 : -1;
        results.setAttribute('aria-label', detail ? local(detail.name) : tr('title'));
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

    async function load() {
        data = undefined;
        render();
        try {
            const response = await fetch('/api/market', { cache: 'no-store', signal: session.abort.signal });
            const result = await response.json();
            if (!response.ok || !Array.isArray(result.apps) || !Array.isArray(result.sources)) throw new Error();
            data = result;
        } catch {
            data = null;
        }
        if (session.isCurrent()) render();
    }

    const unsubscribe = onLangChange(() => {
        // Translations preserve the result order but replace the card controls.
        const actions = 'button, a';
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
