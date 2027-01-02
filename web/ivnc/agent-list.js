import { getLang, onLangChange } from './lib/i18n.js?v=1';
import { tr, stateText } from './agent-text.js';
import { scheduleLabel } from './agent-schedule-text.js';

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

export function createConversationList({ list, title, client, chat, choose, notice, clear, status, onCount, active = () => true }) {
    const items = new Map();
    list.classList.add('ai-talks');
    let selected, rows = [], request, lastState, confirmation, destroyed = false;

    function select(id) {
        items.get(selected)?.button.removeAttribute('aria-current');
        selected = id;
        const item = items.get(id);
        item?.button.setAttribute('aria-current', 'true');
        const task = client.state().task;
        title.textContent = id === 'schedules' ? scheduleLabel() : id === 'assistants' ? tr('assistants')
            : id === 'im' ? tr('imEntry')
            : item?.name.textContent || (id && task?.conversation === id && task.request) || tr('newTalk');
        title.title = title.textContent;
    }

    function disarm() {
        clearTimeout(confirmation);
        confirmation = null;
        if (clear) clear.textContent = tr('clear');
    }

    async function remove(row) {
        if (row && !window.confirm(tr('confirmDelete')(row.title))) return;
        const focus = row && items.get(row.id)?.del;
        const index = rows.indexOf(row);
        try {
            const path = row ? '/api/agent/conversations/' + row.id : '/api/agent/tasks';
            const response = await fetch(path, { method: 'DELETE' });
            if (destroyed) return;
            if (response.status === 409) return notice(tr('stopFirst'));
            if (!response.ok && response.status !== 404) throw Error();
            if (row?.id === selected) choose(null);
            if (row) chat.forget(row.id);
            await refresh();
            if (focus && !focus.isConnected && document.activeElement === document.body) {
                list.children[Math.min(index, rows.length - 1)]?.firstElementChild.focus();
            }
        } catch {
            if (!destroyed) notice(tr('deleteFailed'));
        }
    }

    if (clear) {
        clear.onblur = disarm;
        clear.onpointerleave = event => { if (event.pointerType !== 'touch') disarm(); };
        clear.onclick = () => {
            if (confirmation) {
                disarm();
                return remove(null);
            }
            clear.focus({ preventScroll: true });
            clear.textContent = tr('confirmClear');
            confirmation = setTimeout(disarm, 4000);
        };
    }

    function renderList() {
        disarm();
        if (clear) clear.hidden = !rows.length;
        if (status) status.textContent = rows.length ? '' : tr('emptyHistory');
        const dates = new Intl.DateTimeFormat(getLang(), { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false });
        const current = client.state().task;
        const remaining = new Set(items.keys());
        for (const [index, row] of rows.entries()) {
            const item = items.get(row.id) || makeItem();
            const { li, button, name, meta, del } = item;
            items.set(row.id, item);
            remaining.delete(row.id);
            name.textContent = row.title;
            li.classList.toggle('ai-scheduled', !!row.schedule);
            li.classList.toggle('ai-assistant', !!row.assistant);
            li.classList.toggle('ai-im', row.im === 'telegram' || row.im === 'wechat');
            li.classList.toggle('ai-im-wechat', row.im === 'wechat');
            li.classList.toggle('ai-unread', !!row.unread);
            if (row.schedule) {
                const unread = getLang() === 'zh' ? '未读' : 'Unread';
                button.setAttribute('aria-label', [row.unread && unread, scheduleLabel(), row.title].filter(Boolean).join(' · '));
            } else if (row.assistant) {
                button.setAttribute('aria-label', tr('fromAssistant')(row.assistant.name) + ' · ' + row.title);
            } else if (row.im === 'telegram') {
                button.setAttribute('aria-label', tr('fromTelegram') + ' · ' + row.title);
            } else if (row.im === 'wechat') {
                button.setAttribute('aria-label', tr('fromWechat') + ' · ' + row.title);
            } else button.removeAttribute('aria-label');
            const task = current?.conversation === row.id ? current : row;
            meta.textContent = [stateText(task), dates.format(row.time)].join(' · ');
            button.onclick = () => choose(row.id);
            del.title = tr('delete') + ' ' + row.title;
            del.setAttribute('aria-label', del.title);
            del.onclick = () => remove(row);
            if (list.children[index] !== li) list.insertBefore(li, list.children[index] || null);
        }
        for (const id of remaining) {
            items.get(id).li.remove();
            items.delete(id);
            chat.forget(id);
        }
        select(selected);
    }

    async function refresh() {
        request?.abort();
        const { signal } = request = new AbortController();
        if (status && !rows.length) status.textContent = tr('loading');
        try {
            const response = await fetch('/api/agent/conversations', { cache: 'no-store', signal });
            if (!response.ok) throw Error();
            const data = await response.json();
            if (signal.aborted) return;
            rows = data.conversations;
            onCount?.(data.enabled_schedules || 0);
            renderList();
        } catch {
            if (signal.aborted) return;
            if (!status) return notice(tr('listFailed'));
            const retry = document.createElement('button');
            retry.textContent = tr('retry');
            retry.onclick = refresh;
            status.replaceChildren(tr('listFailed'), retry);
        }
    }

    const unmessage = client.onMessage(message => {
        if (!active()) return;
        if (message.type === 'history' || message.type === 'schedules') return refresh();
        if (!['snapshot', 'task'].includes(message.type)) return;
        const task = message.task;
        const key = [task?.id, task?.state, task?.reason].join('/');
        if (message.type === 'snapshot' || key !== lastState) refresh();
        lastState = key;
    });
    const untranslate = onLangChange(renderList);
    if (client.state().connected) refresh();
    return {
        select, refresh,
        destroy() {
            destroyed = true;
            disarm();
            request?.abort();
            unmessage();
            untranslate();
        },
    };
}
