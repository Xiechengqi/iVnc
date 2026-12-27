import './auth-client.js';
import { getLang, onLangChange } from './lib/i18n.js?v=1';
import { createAgentClient } from './agent-client.js';
import { createAgentChat, stateText } from './agent-chat.js';
import { tr } from './agent-text.js';

const strings = {
    zh: {
        title: 'AI 对话', newTalk: '新对话', list: '对话列表', desktop: '打开桌面',
        remove: name => `删除对话“${name}”及其中的所有任务？`,
        missing: '对话不存在或已删除，已打开新对话。', failed: '无法加载对话列表。',
        running: '请先停止任务，再删除对话。', skip: '跳到对话',
    },
    en: {
        title: 'AI chat', newTalk: 'New conversation', list: 'Conversations', desktop: 'Open desktop',
        remove: name => `Delete “${name}” and all its tasks?`,
        missing: 'Conversation not found. Opened a new conversation.', failed: 'Could not load conversations.',
        running: 'Stop the task before deleting this conversation.', skip: 'Skip to conversation',
    },
};
const t = () => strings[getLang()];
const byId = id => document.getElementById(id);
const shell = byId('ai-shell'), nav = byId('conversations'), list = byId('talks');
const main = shell.querySelector('main'), title = byId('title'), desktop = byId('desktop');
const open = byId('open-list'), close = byId('close-list'), create = byId('new-talk');
const mobile = matchMedia('(max-width: 760px)');
const client = createAgentClient();
const chat = createAgentChat(byId('chat'), {
    client, onSelect: navigate, onMissing: missing,
    onTarget(target) {
        desktop.href = target?.app ? '/?app=' + encodeURIComponent(target.app) : '/';
    },
});
let selected = null, rows = [], request, noticeTimer;
const items = new Map();

function notice(message) {
    clearTimeout(noticeTimer);
    byId('notice').textContent = message;
    noticeTimer = setTimeout(() => { byId('notice').textContent = ''; }, 4500);
}

function drawer(show) {
    shell.classList.toggle('show-list', show);
    main.inert = show;
    open.setAttribute('aria-expanded', String(show));
    if (show) close.focus();
}

function renderTitle() {
    title.textContent = rows.find(row => row.id === selected)?.title || t().newTalk;
    for (const [id, item] of items) {
        if (id === selected) item.button.setAttribute('aria-current', 'true');
        else item.button.removeAttribute('aria-current');
    }
}

function route() {
    const hash = location.hash.slice(1);
    if (hash && (!/^[1-9]\d*$/.test(hash) || !Number.isSafeInteger(Number(hash)))) return missing();
    selected = hash ? Number(hash) : null;
    drawer(false);
    renderTitle();
    chat.select(selected);
}

function navigate(id) {
    if (id !== selected) history.pushState(null, '', id ? '#' + id : location.pathname);
    route();
}

function missing() {
    history.replaceState(null, '', location.pathname);
    route();
    notice(t().missing);
}

function choose(id) {
    navigate(id);
    title.focus({ preventScroll: true });
}

async function remove(row) {
    if (!window.confirm(t().remove(row.title))) return;
    try {
        const response = await fetch('/api/agent/conversations/' + row.id, { method: 'DELETE' });
        if (response.status === 409) return notice(t().running);
        if (!response.ok && response.status !== 404) throw Error();
        if (row.id === selected) choose(null);
        chat.forget(row.id);
        refresh();
    } catch {
        notice(tr('deleteFailed'));
    }
}

function makeItem() {
    const li = document.createElement('li');
    const button = document.createElement('button'), name = document.createElement('b');
    const meta = document.createElement('small'), del = document.createElement('button');
    button.append(name, meta);
    del.className = 'ai-delete';
    del.innerHTML = '<svg width="16" height="16" aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 6h16M9 6V3h6v3M6 6l1 15h10l1-15M10 10v7m4-7v7"/></svg>';
    li.append(button, del);
    return { li, button, name, meta, del };
}

function renderList() {
    const dates = new Intl.DateTimeFormat(getLang(), { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false });
    const current = client.state().task;
    const remaining = new Set(items.keys());
    for (const [index, row] of rows.entries()) {
        const item = items.get(row.id) || makeItem();
        const { li, button, name, meta, del } = item;
        items.set(row.id, item);
        remaining.delete(row.id);
        name.textContent = row.title;
        const task = current?.conversation === row.id ? current : row;
        meta.textContent = [stateText(task), dates.format(row.time)].join(' · ');
        button.onclick = () => choose(row.id);
        del.setAttribute('aria-label', tr('delete') + ' ' + row.title);
        del.onclick = () => remove(row);
        if (list.children[index] !== li) list.insertBefore(li, list.children[index] || null);
    }
    for (const id of remaining) {
        items.get(id).li.remove();
        items.delete(id);
        chat.forget(id);
    }
    renderTitle();
}

async function refresh() {
    request?.abort();
    const { signal } = request = new AbortController();
    try {
        const response = await fetch('/api/agent/conversations', { cache: 'no-store', signal });
        if (!response.ok) throw Error();
        const data = await response.json();
        if (signal.aborted) return;
        rows = data.conversations;
        renderList();
    } catch {
        if (!signal.aborted) notice(t().failed);
    }
}

function translate() {
    document.documentElement.lang = getLang() === 'zh' ? 'zh-CN' : 'en';
    document.title = t().title + ' · iVnc';
    nav.setAttribute('aria-label', t().list);
    open.setAttribute('aria-label', t().list);
    close.textContent = tr('close');
    create.textContent = '＋ ' + t().newTalk;
    desktop.textContent = t().desktop;
    byId('skip').textContent = t().skip;
    renderList();
}

function fitViewport() {
    const viewport = window.visualViewport;
    shell.style.height = (viewport?.height || innerHeight) + 'px';
    shell.style.top = (viewport?.offsetTop || 0) + 'px';
}

let lastState;
client.onMessage(message => {
    if (message.type === 'history') return refresh();
    if (!['snapshot', 'task'].includes(message.type)) return;
    const task = message.task;
    const key = [task?.id, task?.state, task?.reason].join('/');
    if (message.type === 'snapshot' || key !== lastState) refresh();
    lastState = key;
});
open.onclick = () => drawer(true);
close.onclick = () => { drawer(false); open.focus(); };
create.onclick = () => choose(null);
byId('skip').onclick = () => title.focus();
nav.onkeydown = event => {
    if (event.key === 'Escape' && main.inert) close.click();
};
mobile.addEventListener('change', () => drawer(false));
window.addEventListener('hashchange', route);
window.addEventListener('popstate', route);
window.visualViewport?.addEventListener('resize', fitViewport);
window.visualViewport?.addEventListener('scroll', fitViewport);
window.addEventListener('resize', fitViewport);
window.addEventListener('pagehide', event => {
    if (!event.persisted) {
        request?.abort();
        chat.destroy();
        client.destroy();
    }
});
onLangChange(translate);
fitViewport();
translate();
route();
