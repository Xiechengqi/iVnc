import { getLang, onLangChange } from './lib/i18n.js?v=1';
import { asking, live, tr } from './agent-text.js';
import { dateText, days, dayNames, localDay, nextDay, pad, ruleText, scheduleLabel } from './agent-schedule-text.js';

const strings = {
    zh: {
        create: '新建定时任务', edit: '编辑', editTitle: '编辑定时任务', run: '现在运行', confirm: '确认删除',
        empty: '还没有定时任务', example: '例如，每天早上 8 点，看看土豆姐昨天发了什么。',
        enabled: '启用', next: '下次运行', waiting: '等待上一个任务结束',
        blocked: name => `等待「${name}」结束`, question: name => `「${name}」在等你回答`,
        never: '还没有运行过', off: '已关闭', none: '没有下次运行', attention: '需要你处理',
        missed_offline: '错过了：iVnc 当时没有运行', missed_busy: '错过了：上一个任务还没有结束',
        failures: '已关闭：连续 3 次没有完成', app_deleted: '已关闭：应用已删除',
        what: '做什么', when: '什么时候', app: '从哪个应用开始', automatic: '让 AI 选',
        once: '仅一次', daily: '每天', work: '工作日', weekly: '每周几天', hourly: '每隔几小时',
        date: '日期', time: '时间', hours: '间隔（小时）', minute: '每到第几分', limit: '限定时段',
        start: '从', end: '到（不含）', save: '保存', cancel: '取消', discard: '放弃未保存的更改？',
        schedule_text: '请填写 1–2000 个字符。', schedule_zone: '无法识别这个时区。',
        schedule_past: '请选择将来的时间。', schedule_rule: '请检查日期、时间和重复设置。',
        schedule_limit: '最多可以创建 20 个定时任务。', schedule_app: '请选择可用的本地桌面应用。',
        schedule_unknown: '这个定时任务已经删除。', schedule_changed: '定时任务已变更，请重新打开。',
        failed: '操作失败，请重试。', chooseDay: '请至少选一天。', missing: '应用已删除',
    },
    en: {
        create: 'New scheduled task', edit: 'Edit', editTitle: 'Edit scheduled task', run: 'Run now', confirm: 'Confirm delete',
        empty: 'No scheduled tasks yet', example: 'For example, every day at 8 AM, check what Mia posted yesterday.',
        enabled: 'Enable', next: 'Next run', waiting: 'Waiting for the previous task to finish',
        blocked: name => `Waiting for “${name}” to finish`, question: name => `“${name}” is waiting for your answer`,
        never: 'No runs yet', off: 'Off', none: 'No further runs', attention: 'Needs your attention',
        missed_offline: 'Missed because iVnc was offline', missed_busy: 'Missed because another task was still active',
        failures: 'Off after 3 unfinished runs in a row', app_deleted: 'Off because the app was deleted',
        what: 'What to do', when: 'When', app: 'Start in', automatic: 'Let AI choose',
        once: 'Once', daily: 'Every day', work: 'Weekdays', weekly: 'Selected days', hourly: 'Every few hours',
        date: 'Date', time: 'Time', hours: 'Interval (hours)', minute: 'Minute of the hour', limit: 'Limit hours',
        start: 'From', end: 'Until (exclusive)', save: 'Save', cancel: 'Cancel', discard: 'Discard unsaved changes?',
        schedule_text: 'Enter 1–2000 characters.', schedule_zone: 'Unknown time zone.',
        schedule_past: 'Choose a future time.', schedule_rule: 'Check the date, time and repeat options.',
        schedule_limit: 'You can have up to 20 scheduled tasks.', schedule_app: 'Choose an available local desktop app.',
        schedule_unknown: 'This schedule has been deleted.', schedule_changed: 'The schedule changed. Open it again.',
        failed: 'Could not complete the request. Try again.', chooseDay: 'Select at least one day.', missing: 'App deleted',
    },
};
const t = () => strings[getLang()];
const browserZone = () => Intl.DateTimeFormat().resolvedOptions().timeZone;
const message = e => t()[e.code] || tr(e.code) || t().failed;
const endpoint = '/api/agent/schedules';

function element(tag, text, className) {
    const node = document.createElement(tag);
    if (text) node.textContent = text;
    if (className) node.className = className;
    return node;
}

function button(text, click, className) {
    const node = element('button', text, className);
    node.type = 'button';
    node.onclick = click;
    return node;
}

function defaultDate(time, timeZone) {
    const now = Date.now(), today = localDay(now, timeZone);
    const clock = new Intl.DateTimeFormat('en-GB', { timeZone, hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
    return clock.format(now) < time ? today : nextDay(today);
}

function resultText(s) {
    const last = s.last_run;
    if (!last) return t().never;
    if (last.status === 'attention') {
        return [t().attention, last.detail || tr('pause_' + last.reason)].filter(Boolean).join(' · ');
    }
    if (last.status === 'no_model') return t().attention + ' · ' + tr('agent_not_configured');
    if (last.status.startsWith('missed')) return t()[last.status];
    return tr(last.status) + ' ' + dateText(last.at, s.zone);
}

async function request(path = '', method = 'GET', data, signal) {
    const response = await fetch(endpoint + path, {
        method, signal, cache: 'no-store',
        ...(data && { headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(data) }),
    });
    const value = await response.json();
    if (!response.ok) throw Object.assign(Error(), { code: value.code });
    return value;
}

function label(text, control) {
    const node = element('label');
    node.append(element('span', text), control);
    return node;
}

function input(type, name, value, min, max) {
    const control = element('input');
    control.type = type;
    control.name = name;
    if (type === 'checkbox') control.checked = value;
    else control.value = value;
    if (min != null) control.min = min;
    if (max != null) control.max = max;
    return control;
}

function dropdown(name, options, value) {
    const control = element('select');
    control.name = name;
    for (const [key, text] of options) control.add(new Option(text, key));
    control.value = value;
    return control;
}

function ruleKind(rule) {
    if (rule.kind !== 'daily') return rule.kind;
    const week = rule.weekdays.join('');
    return week === '1234567' ? 'daily' : week === '12345' ? 'work' : 'weekly';
}

export function createSchedules({ host, entry, client, navigate, notice }) {
    let path, count = 0, loading, preview, dirty = false, form, seed, data;
    const main = element('div', '', 'schedule-main');
    host.append(main);

    function setCount(value) {
        count = value;
        entry.replaceChildren(scheduleLabel(), element('span', String(count)));
    }

    function edit(s, apps) {
        const { id, zone = browserZone() } = s;
        const rule = s.rule || { kind: 'daily', weekdays: days, time: '08:00' };
        form = element('form');
        form.noValidate = true;
        const text = element('textarea');
        text.name = 'text';
        text.rows = 4;
        text.value = s.text || '';
        const kind = dropdown('kind', ['once', 'daily', 'work', 'weekly', 'hourly'].map(k => [k, t()[k]]), ruleKind(rule));
        const time = input('time', 'time', rule.time || '08:00');
        const date = input('date', 'date', rule.date || defaultDate(time.value, zone));
        const weekly = element('div', '', 'schedule-days');
        const selected = {
            weekly: rule.kind === 'daily' ? rule.weekdays : [1],
            hourly: rule.kind === 'hourly' && rule.weekdays || days,
        };
        const checks = days.map(day => {
            const control = input('checkbox', 'weekday', false);
            control.value = day;
            weekly.append(label(dayNames()[day - 1], control));
            return control;
        });
        const hours = input('number', 'hours', rule.hours || 2, 1, 24);
        const minute = input('number', 'minute', rule.minute || 0, 0, 59);
        const limit = input('checkbox', 'limit', !!rule.window);
        const options = Array.from({ length: 25 }, (_, h) => [h, pad(h) + ':00']);
        const start = dropdown('start', options.slice(0, 24), rule.window?.[0] ?? 8);
        const end = dropdown('end', options, rule.window?.[1] ?? 20);
        const hourFields = element('div', '', 'schedule-fields');
        hourFields.append(label(t().hours, hours), label(t().minute, minute));
        const range = element('div', '', 'schedule-fields');
        range.append(label(t().start, start), label(t().end, end));
        const clock = element('div', '', 'schedule-fields');
        clock.append(label(t().date, date), label(t().time, time));
        const choices = [['', t().automatic], ...apps.map(a => [a.id, a.name])];
        if (s.app && !apps.some(a => a.id === s.app)) choices.push([s.app, t().missing]);
        const app = dropdown('app', choices, s.app || '');
        const next = element('p', '', 'schedule-next');
        next.setAttribute('role', 'status');
        const error = element('div', '', 'schedule-error');
        error.setAttribute('role', 'alert');
        const actions = element('div', '', 'schedule-actions');
        const save = element('button', t().save, 'schedule-primary');
        save.type = 'submit';
        actions.append(save, button(t().cancel, () => {
            dirty = false;
            navigate('schedules', true);
        }));
        form.append(element('h2', id ? t().editTitle : t().create), label(t().what, text), label(t().when, kind),
            weekly, clock, hourFields, label(t().limit, limit), range, next, label(t().app, app), error, actions);
        if (zone !== browserZone()) next.before(element('span', zone, 'schedule-zone'));
        main.replaceChildren(form);

        function readRule() {
            switch (kind.value) {
                case 'once': return { kind: 'once', date: date.value, time: time.value };
                case 'hourly': return {
                    kind: 'hourly', hours: hours.valueAsNumber, minute: minute.valueAsNumber,
                    weekdays: selected.hourly,
                    window: limit.checked ? [+start.value, +end.value] : null,
                };
                default: return {
                    kind: 'daily', time: time.value,
                    weekdays: kind.value === 'daily' ? days : kind.value === 'work' ? days.slice(0, 5) : selected.weekly,
                };
            }
        }

        async function update() {
            weekly.hidden = kind.value !== 'weekly' && kind.value !== 'hourly';
            if (!weekly.hidden) {
                for (const check of checks) check.checked = selected[kind.value].includes(+check.value);
            }
            clock.hidden = kind.value === 'hourly';
            date.parentElement.hidden = kind.value !== 'once';
            limit.parentElement.hidden = hourFields.hidden = !clock.hidden;
            range.hidden = !clock.hidden || !limit.checked;
            const rule = readRule();
            preview?.abort();
            if (rule.weekdays?.length === 0) {
                next.textContent = t().chooseDay;
                return;
            }
            const { signal } = preview = new AbortController();
            next.textContent = tr('loading');
            try {
                const query = new URLSearchParams({ zone, rule: JSON.stringify(rule) });
                const { next_run } = await request('?' + query, 'GET', null, signal);
                if (!signal.aborted) next.textContent = t().next + ' · ' + dateText(next_run, zone);
            } catch (e) {
                if (!signal.aborted) next.textContent = message(e);
            }
        }

        form.oninput = event => {
            dirty = true;
            error.textContent = '';
            if (event.target.name === 'weekday') selected[kind.value] = checks.filter(c => c.checked).map(c => +c.value);
            if (event.target !== text && event.target !== app) update();
        };
        form.onsubmit = async event => {
            event.preventDefault();
            if (save.disabled) return;
            const rule = readRule();
            if (!text.value.trim() || [...text.value].length > 2000) {
                text.focus();
                error.textContent = t().schedule_text;
                return;
            }
            if (rule.weekdays?.length === 0) {
                error.textContent = t().chooseDay;
                return;
            }
            save.disabled = true;
            try {
                await request(id ? '/' + id : '', id ? 'PUT' : 'POST', { text: text.value, app: app.value || null, zone, rule });
                if (!save.isConnected) return;
                dirty = false;
                navigate('schedules', true);
            } catch (e) {
                error.textContent = message(e);
                save.disabled = false;
            }
        };
        update();
        text.focus();
    }

    function waiting(link, task) {
        const request = live(task) && task.request?.trim().replace(/\s+/g, ' ');
        let text = t().waiting;
        if (request && task.conversation) {
            const chars = [...request];
            const name = chars.length > 36 ? chars.slice(0, 36).join('') + '…' : request;
            text = asking(task) ? t().question(name) : t().blocked(name);
            link.href = '#' + task.conversation;
        } else link.removeAttribute('href');
        if (link.textContent !== text) link.textContent = text;
    }

    function row(s, selected) {
        const item = element('article', '', 'schedule-row');
        item.dataset.id = s.id;
        const target = s.conversation ? element('a') : element('div');
        if (s.conversation) target.href = '#' + s.conversation;
        target.className = 'schedule-summary';
        target.append(element('strong', s.text), element('span', ruleText(s.rule) +
            (s.zone === browserZone() ? '' : ' · ' + s.zone), 'schedule-when'));
        const result = element('span', resultText(s), 'schedule-result');
        if (s.waiting) {
            const summary = element('div', '', 'schedule-summary');
            const link = element('a', '', 'schedule-waiting');
            waiting(link, client.state().task);
            summary.append(target, link, result);
            item.append(summary);
        } else {
            const next = s.next_run ? t().next + ' · ' + dateText(s.next_run, s.zone)
                : s.disabled_reason ? t()[s.disabled_reason] : s.rule.kind === 'once' && s.last_due ? t().none : t().off;
            target.append(element('span', next), result);
            item.append(target);
        }
        const toggle = button('', () => change(toggle, '', 'PUT', { enabled: !s.enabled }), 'schedule-toggle');
        toggle.setAttribute('role', 'switch');
        toggle.setAttribute('aria-checked', String(s.enabled));
        toggle.setAttribute('aria-label', t().enabled + ' ' + s.text);
        const actions = element('div', '', 'schedule-actions');
        const run = button(t().run, () => change(run, '/run', 'POST'));
        const remove = button(tr('delete'), () => {
            if (remove.dataset.confirm) return change(remove, '', 'DELETE');
            remove.dataset.confirm = 'true';
            remove.textContent = t().confirm;
            remove.focus();
        }, 'schedule-remove');
        remove.onblur = () => {
            delete remove.dataset.confirm;
            remove.textContent = tr('delete');
        };
        actions.append(button(t().edit, () => navigate('schedules/' + s.id + '/edit')), run, remove);
        item.append(toggle, actions);
        if (selected) {
            item.tabIndex = -1;
            item.classList.add('schedule-highlight');
        }
        return item;

        async function change(control, suffix, method, body) {
            if (control.disabled) return;
            control.disabled = true;
            try {
                const result = await request('/' + s.id + suffix, method, body);
                if (suffix && result.conversation && path && !form) navigate(result.conversation);
                else if (path && !form) refresh();
            } catch (e) {
                notice(message(e));
                control.disabled = false;
            }
        }
    }

    function render(focus) {
        const [, id, action] = path.split('/');
        const { schedules, apps = [] } = data;
        if (id === 'new') return edit(seed || {}, apps);
        const selected = schedules.find(s => s.id === id);
        if (action && selected) return edit(selected, apps);
        if (id && !selected) notice(t().schedule_unknown);
        const active = document.activeElement;
        const oldRow = active?.closest('.schedule-row');
        const index = oldRow && [...oldRow.querySelectorAll('button')].indexOf(active);
        const create = button('＋ ' + t().create, () => navigate('schedules/new'), 'schedule-primary');
        main.replaceChildren(create);
        if (!schedules.length) {
            const empty = element('div', '', 'schedule-empty');
            empty.append(element('h2', t().empty), element('p', t().example));
            main.append(empty);
        }
        for (const s of schedules) {
            const item = row(s, s === selected);
            main.append(item);
            if (focus && s === selected) item.focus();
            else if (s.id === oldRow?.dataset.id) item.querySelectorAll('button')[index]?.focus({ preventScroll: true });
        }
        if (oldRow && document.activeElement === document.body) create.focus({ preventScroll: true });
    }

    async function refresh(focus = false) {
        if (!path || form) return;
        loading?.abort();
        const { signal } = loading = new AbortController();
        try {
            const result = await request('', 'GET', null, signal);
            if (signal.aborted) return;
            data = result;
            setCount(data.schedules.filter(s => s.enabled).length);
            render(focus);
        } catch (e) {
            if (!signal.aborted) main.replaceChildren(message(e), button(tr('retry'), () => refresh(true)));
        }
    }

    function select(next, task) {
        if (next === path) return;
        loading?.abort();
        preview?.abort();
        path = next;
        form = data = null;
        dirty = false;
        seed = task && { text: task.request, app: task.start_app };
        host.hidden = !path;
        entry.setAttribute('aria-current', path ? 'page' : 'false');
        if (!path) return main.replaceChildren();
        main.textContent = tr('loading');
        host.scrollTop = 0;
        refresh(true);
    }

    function protect(event) {
        if (dirty) {
            event.preventDefault();
            event.returnValue = '';
        }
    }
    window.addEventListener('beforeunload', protect);
    const unmessage = client.onMessage(m => {
        if (['schedules', 'snapshot'].includes(m.type)) refresh();
        if (m.type === 'task' && path && !form) {
            for (const link of main.querySelectorAll('.schedule-waiting')) waiting(link, m.task);
        }
    });
    const untranslate = onLangChange(() => {
        setCount(count);
        if (path && data && !dirty) render(false);
    });
    setCount(0);
    return {
        select, setCount,
        canLeave: next => path === next || !dirty || window.confirm(t().discard),
        destroy() {
            loading?.abort();
            preview?.abort();
            unmessage();
            untranslate();
            window.removeEventListener('beforeunload', protect);
        },
    };
}
