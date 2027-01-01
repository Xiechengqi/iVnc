import './auth-client.js';
import { getLang, onLangChange } from './lib/i18n.js?v=1';
import { createAgentClient } from './agent-client.js';
import { createAgentNotice } from './agent-notice.js';
import { setPageStatus } from './page-mark.js';
import { createAgentChat } from './agent-chat.js';
import { createConversationList } from './agent-list.js';
import { createAssistants } from './agent-assistants.js';
import { createIm } from './agent-im.js';
import { createSchedules } from './agent-schedules.js';
import { tr } from './agent-text.js';

const strings = {
    zh: {
        title: 'AI 对话', desktop: '打开桌面', screen: '去屏幕上处理', skip: '跳到对话',
    },
    en: {
        title: 'AI chat', desktop: 'Open desktop', screen: 'Go to the screen', skip: 'Skip to conversation',
    },
};
const t = () => strings[getLang()];
const byId = id => document.getElementById(id);
const shell = byId('ai-shell'), nav = byId('conversations'), list = byId('talks');
const main = shell.querySelector('main'), title = byId('title'), desktop = byId('desktop');
const screenLink = desktop.cloneNode();
screenLink.removeAttribute('id');
screenLink.className = 'chat-go-screen';
const open = byId('open-list'), close = byId('close-list'), create = byId('new-talk');
const mobile = matchMedia('(max-width: 760px)');
const client = createAgentClient();
const entry = byId('open-schedules');
const schedules = createSchedules({ host: byId('schedules'), entry, client, navigate, notice });
const assistants = createAssistants({ host: byId('assistants'), entry: byId('open-assistants'), client, navigate, notice });
const im = createIm({ host: byId('im'), entry: byId('open-im'), client });
const chat = createAgentChat(byId('chat'), {
    client, screenLink, onSelect: navigate, onMissing: missing,
    onSchedule: task => navigate('schedules/new', false, task),
    onTarget(target) {
        desktop.href = screenLink.href = target?.app ? '/?app=' + encodeURIComponent(target.app) : '/';
    },
});
const conversations = createConversationList({ list, title, client, chat, choose, notice, onCount: schedules.setCount });
const reminders = createAgentNotice({ client, notice, open: navigate });
desktop.before(reminders.button);
let selected = null, noticeTimer;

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
    else chat.markSeen();
}

function canLeave(id) {
    return schedules.canLeave(id) && assistants.canLeave(id) && im.canLeave(id);
}

function route(event, seed) {
    const hash = location.hash.slice(1);
    const page = /^(schedules|assistants)(?:\/[a-zA-Z0-9_-]+(?:\/edit)?)?$/.exec(hash)?.[1]
        || (hash === 'im' ? 'im' : null);
    if (!page && hash && (!/^[1-9]\d*$/.test(hash) || !Number.isSafeInteger(Number(hash)))) return missing();
    if (event && !canLeave(hash)) {
        history.pushState(null, '', '#' + selected);
        return;
    }
    selected = page ? hash : hash ? Number(hash) : null;
    drawer(false);
    conversations.select(page || selected);
    byId('chat').hidden = !!page;
    chat.select(page ? undefined : selected);
    schedules.select(page === 'schedules' ? hash : null, seed);
    assistants.select(page === 'assistants' ? hash : null, seed);
    im.select(page === 'im' ? 'im' : null);
}

function navigate(id, replace = false, seed) {
    if (!canLeave(id)) return;
    if (id !== selected) history[replace ? 'replaceState' : 'pushState'](null, '', id ? '#' + id : location.pathname);
    route(null, seed);
}

function missing() {
    history.replaceState(null, '', location.pathname);
    route();
    notice(tr('missing'));
}

function choose(id) {
    navigate(id);
    title.focus({ preventScroll: true });
}

function translate() {
    document.documentElement.lang = getLang() === 'zh' ? 'zh-CN' : 'en';
    setPageStatus(t().title + ' · iVnc');
    nav.setAttribute('aria-label', tr('list'));
    open.setAttribute('aria-label', tr('list'));
    close.textContent = tr('close');
    create.textContent = '＋ ' + tr('newTalk');
    desktop.textContent = t().desktop;
    screenLink.textContent = t().screen;
    byId('skip').textContent = t().skip;
    open.title = tr('list');
}

function fitViewport() {
    const viewport = window.visualViewport;
    shell.style.height = (viewport?.height || innerHeight) + 'px';
    shell.style.top = (viewport?.offsetTop || 0) + 'px';
}

open.onclick = () => drawer(true);
close.onclick = () => { drawer(false); open.focus(); };
create.onclick = () => choose(null);
entry.onclick = () => choose('schedules');
byId('open-assistants').onclick = () => choose('assistants');
byId('open-im').onclick = () => choose('im');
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
        clearTimeout(noticeTimer);
        untranslate();
        reminders.destroy();
        conversations.destroy();
        schedules.destroy();
        assistants.destroy();
        im.destroy();
        chat.destroy();
        client.destroy();
    }
});
const untranslate = onLangChange(translate);
fitViewport();
translate();
route();
