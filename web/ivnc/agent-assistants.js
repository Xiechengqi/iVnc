import { getLang, onLangChange } from './lib/i18n.js?v=1';
import { writeLocalClipboardText } from './clipboard.js';
import { element, button, confirmButton, toggleButton, dropdown, input, label, request as send } from './agent-management.js';
import { dateText } from './agent-schedule-text.js';
import { tr } from './agent-text.js';

const strings = {
    zh: {
        empty: '让 Claude Code、Codex 等助手把事情交给 iVnc 做，做完把结果告诉它们。',
        create: '新建助手', edit: '编辑', editTitle: '编辑助手', name: '名称', apps: '允许使用的应用',
        hint: '助手可以用你在这些应用里登录的账号。不要勾选银行和支付应用。',
        browserHint: '勾选浏览器，等于允许它打开任何网站。',
        none: '未选择应用', enabled: '启用', last: '上次使用', never: '还没有使用过',
        save: '保存', cancel: '取消', discard: '放弃未保存的更改？', confirm: '确认删除',
        renew: '换新密钥', confirmRenew: '确认换新密钥', once: '密钥只显示这一次',
        address: '地址', key: '密钥', client: '要连接的助手', other: '其他',
        copy: '复制', copied: '已复制', copyFailed: '复制失败，请手动复制。', finish: '完成',
        insecure: '现在的地址是 http，密钥会明文传输。只在自己的局域网里用，或先配置 https。',
        recent: '最近调用', conversation: '查看对话', ok: '成功', failed: '操作失败，请重试。',
        list_apps: '查看可用应用', start_task: '发起任务', get_task: '查看任务进展', cancel_task: '停止任务',
        get_picture: '获取回答配图', app_not_allowed: '未获准使用这个应用', app_unavailable: '应用不可用',
        busy: '已有任务在运行', not_ready: '尚未配置模型', text_invalid: '任务要求或请求编号无效',
        task_unknown: '找不到任务', picture_unknown: '找不到配图', tool_unknown: '不支持这个操作',
        assistant_name: '请填写 1–40 个字符的名称。', assistant_duplicate: '这个名称已经用过了。',
        assistant_limit: '最多可以连接 20 个助手。', assistant_unknown: '这个助手已删除。',
    },
    en: {
        empty: 'Let Claude Code, Codex and other assistants hand tasks to iVnc and get the results back.',
        create: 'New assistant', edit: 'Edit', editTitle: 'Edit assistant', name: 'Name', apps: 'Allowed apps',
        hint: 'The assistant can use accounts signed in to these apps. Leave banking and payment apps unchecked.',
        browserHint: 'Allowing a browser allows every website.',
        none: 'No apps selected', enabled: 'Enable', last: 'Last used', never: 'Never used',
        save: 'Save', cancel: 'Cancel', discard: 'Discard unsaved changes?', confirm: 'Confirm delete',
        renew: 'New key', confirmRenew: 'Confirm new key', once: 'This key is shown only once',
        address: 'Address', key: 'Key', client: 'Assistant to connect', other: 'Other',
        copy: 'Copy', copied: 'Copied', copyFailed: 'Copy failed. Select the text to copy it manually.', finish: 'Done',
        insecure: 'This address uses HTTP. Your key will travel in plain text. Use it only on your own local network or set up HTTPS first.',
        recent: 'Recent calls', conversation: 'View conversation', ok: 'Success', failed: 'Request failed. Try again.',
        list_apps: 'List available apps', start_task: 'Start a task', get_task: 'Check progress', cancel_task: 'Stop a task',
        get_picture: 'Get an answer picture', app_not_allowed: 'App access denied', app_unavailable: 'App unavailable',
        busy: 'Another task is active', not_ready: 'No model configured', text_invalid: 'Invalid task or request ID',
        task_unknown: 'Task not found', picture_unknown: 'Picture not found', tool_unknown: 'Unsupported action',
        assistant_name: 'Use 1–40 characters for the name.', assistant_duplicate: 'This name is already in use.',
        assistant_limit: 'You can connect up to 20 assistants.', assistant_unknown: 'This assistant has been deleted.',
    },
};
const t = () => strings[getLang()];
const request = (...args) => send('/api/agent/assistants', ...args);
const message = e => t()[e.code] || t().failed;
const url = location.origin + '/mcp';
const insecure = location.protocol === 'http:' && !['localhost', '127.0.0.1', '[::1]'].includes(location.hostname);

function setupText(key) {
    const headers = { Authorization: 'Bearer ' + key };
    return [
        ['Claude Code', '', `claude mcp add --transport http ivnc ${url} --header "Authorization: Bearer ${key}"`],
        ['Codex', '~/.codex/config.toml', `[mcp_servers.ivnc]\nurl = "${url}"\nhttp_headers = { Authorization = "Bearer ${key}" }`],
        ['Cursor', '~/.cursor/mcp.json', JSON.stringify({ mcpServers: { ivnc: { url, headers } } })],
        ['VS Code', '.vscode/mcp.json', JSON.stringify({ servers: { ivnc: { type: 'http', url, headers } } })],
        ['Gemini CLI', '~/.gemini/settings.json', JSON.stringify({ mcpServers: { ivnc: { httpUrl: url, headers } } })],
        [t().other, '', `${url}\nAuthorization: Bearer ${key}`],
    ];
}

function keyPanel({ assistant, key }, finish, notice) {
    const panel = element('section', '', 'assistant-key');
    const title = element('h2', assistant.name + ' · ' + t().once);
    title.tabIndex = -1;
    const choices = setupText(key);
    const chosen = choices.find(([name]) => name.toLowerCase() === assistant.name.toLowerCase()) || choices[0];
    const client = dropdown('client', choices.map(([name]) => [name, name]), chosen[0]);
    const file = element('code');
    const text = element('pre', '', 'assistant-config');
    client.onchange = () => {
        const [, path, value] = choices[client.selectedIndex];
        file.hidden = !path;
        file.textContent = path;
        text.textContent = value;
    };
    client.onchange();
    const actions = element('div', '', 'schedule-actions');
    actions.append(button(t().copy, async () => {
        try {
            await writeLocalClipboardText(text.textContent);
            notice(t().copied);
        } catch {
            notice(t().copyFailed);
        }
    }, 'schedule-primary'), button(t().finish, finish));
    panel.append(title, element('p', t().address), element('pre', url), element('p', t().key), element('pre', key),
        label(t().client, client), file, text, actions);
    return panel;
}

function callRow(call, assistants) {
    const item = element('article', '', 'assistant-call schedule-summary');
    const name = call.name || assistants.find(a => a.id === call.assistant_id)?.name || t().assistant_unknown;
    const what = Object.hasOwn(t(), call.tool) ? t()[call.tool] : t().tool_unknown;
    const result = Object.hasOwn(t(), call.result) ? t()[call.result] : t().failed;
    item.append(element('span', dateText(call.time) + ' · ' + name),
        element('strong', [what, call.app, result].filter(Boolean).join(' · ')));
    if (call.text) item.append(element('span', call.text, 'schedule-result'));
    if (call.task_id && call.result === 'ok') {
        const link = element('a', t().conversation);
        link.href = '#' + call.task_id;
        item.append(link);
    }
    return item;
}

export function createAssistants({ host, entry, client, navigate, notice }) {
    const main = element('div', '', 'schedule-main');
    const content = element('div');
    host.append(main);
    let path, loading, form, data, dirty = false, key;

    function forgetKey() {
        key = null;
        main.querySelector('.assistant-key')?.remove();
    }

    function showKey(result) {
        forgetKey();
        key = result;
        const panel = keyPanel(result, () => {
            forgetKey();
            content.querySelector('button')?.focus();
        }, notice);
        content.before(panel);
        panel.querySelector('h2').focus();
        host.scrollTop = 0;
    }

    function edit(assistant, apps) {
        const { id } = assistant;
        form = element('form');
        const name = input('text', 'name', assistant.name || '');
        name.autocomplete = 'off';
        const choices = element('div', '', 'schedule-days');
        const checks = apps.map(app => {
            const check = input('checkbox', 'apps', assistant.apps?.includes(app.id) || false);
            check.value = app.id;
            choices.append(label(app.name, check));
            return check;
        });
        const error = element('div', '', 'schedule-error');
        error.setAttribute('role', 'alert');
        const actions = element('div', '', 'schedule-actions');
        const save = element('button', t().save, 'schedule-primary');
        save.type = 'submit';
        actions.append(save, button(t().cancel, () => {
            dirty = false;
            navigate('assistants', true);
        }));
        form.append(element('h2', id ? t().editTitle : t().create), label(t().name, name),
            element('strong', t().apps), element('p', t().hint, 'schedule-zone'));
        if (apps.some(app => app.browser)) form.append(element('p', t().browserHint, 'schedule-zone'));
        form.append(choices, error, actions);
        content.replaceChildren(form);
        form.oninput = () => {
            dirty = true;
            error.textContent = '';
        };
        form.onsubmit = async event => {
            event.preventDefault();
            if (save.disabled) return;
            const value = name.value.trim();
            if (!value || [...value].length > 40) {
                name.focus();
                error.textContent = t().assistant_name;
                return;
            }
            save.disabled = true;
            try {
                const apps = checks.filter(c => c.checked).map(c => c.value);
                const result = await request(id ? '/' + id : '', id ? 'PUT' : 'POST', { name: value, apps });
                if (!save.isConnected) return;
                dirty = false;
                navigate('assistants', true, result);
            } catch (e) {
                save.disabled = false;
                error.textContent = message(e);
            }
        };
        name.focus();
    }

    function row(assistant, apps) {
        const { id, enabled, name, last_used } = assistant;
        const item = element('article', '', 'schedule-row');
        item.dataset.id = id;
        const summary = element('div', '', 'schedule-summary');
        const names = apps.filter(app => assistant.apps.includes(app.id)).map(a => a.name);
        summary.append(element('strong', name), element('span', names.join(' · ') || t().none, 'schedule-when'),
            element('span', last_used ? t().last + ' · ' + dateText(last_used) : t().never));
        const toggle = toggleButton(enabled, t().enabled + ' ' + name,
            control => change(control, '', 'PUT', { enabled: !enabled }));
        const actions = element('div', '', 'schedule-actions');
        actions.append(button(t().edit, () => navigate('assistants/' + id + '/edit')),
            confirmButton(t().renew, t().confirmRenew, control => change(control, '/key', 'POST')),
            confirmButton(tr('delete'), t().confirm, control => change(control, '', 'DELETE'), 'schedule-remove'));
        item.append(summary, toggle, actions);
        return item;

        async function change(control, suffix, method, body) {
            if (control.disabled) return;
            control.disabled = true;
            const page = path;
            try {
                const result = await request('/' + id + suffix, method, body);
                if (path !== page || form) return;
                if (result.key) showKey(result);
                if (method === 'DELETE' && key?.assistant.id === id) forgetKey();
                refresh();
            } catch (e) {
                control.disabled = false;
                notice(message(e));
            }
        }
    }

    function render() {
        const [, id, action] = path.split('/');
        const { assistants, apps, calls } = data;
        if (id === 'new') return edit({}, apps);
        const selected = assistants.find(a => a.id === id);
        if (action && selected) return edit(selected, apps);
        if (id && !selected) notice(t().assistant_unknown);
        const active = document.activeElement;
        const previous = active?.closest('.schedule-row');
        const index = previous && [...previous.querySelectorAll('button')].indexOf(active);
        const create = button('＋ ' + t().create, () => navigate('assistants/new'), 'schedule-primary');
        content.replaceChildren(create);
        if (!assistants.length) content.append(element('p', t().empty, 'schedule-empty'));
        for (const assistant of assistants) {
            const item = row(assistant, apps);
            content.append(item);
            if (assistant.id === previous?.dataset.id) item.querySelectorAll('button')[index]?.focus({ preventScroll: true });
        }
        if (previous && document.activeElement === document.body) create.focus({ preventScroll: true });
        if (calls.length) content.append(element('h2', t().recent), ...calls.map(call => callRow(call, assistants)));
    }

    async function refresh() {
        if (!path || form) return;
        loading?.abort();
        const { signal } = loading = new AbortController();
        try {
            const result = await request('', 'GET', null, signal);
            if (signal.aborted) return;
            data = result;
            render();
        } catch (e) {
            if (!signal.aborted) content.replaceChildren(message(e), button(tr('retry'), refresh));
        }
    }

    function select(next, result) {
        if (next === path) return;
        loading?.abort();
        forgetKey();
        path = next;
        form = data = null;
        dirty = false;
        entry.setAttribute('aria-current', path ? 'page' : 'false');
        host.hidden = !path;
        if (!path) return content.replaceChildren();
        content.textContent = tr('loading');
        main.replaceChildren(content);
        if (insecure) main.prepend(element('p', t().insecure, 'schedule-error'));
        if (result?.key) showKey(result);
        host.scrollTop = 0;
        refresh();
    }

    function protect(event) {
        if (dirty) {
            event.preventDefault();
            event.returnValue = '';
        }
    }
    window.addEventListener('beforeunload', protect);
    window.addEventListener('pagehide', forgetKey);
    const unmessage = client.onMessage(m => {
        if (m.type === 'assistants' || m.type === 'snapshot') refresh();
    });
    entry.textContent = tr('assistants');
    const untranslate = onLangChange(() => {
        entry.textContent = tr('assistants');
        if (path && data && !dirty) render();
        if (key) showKey(key);
    });
    return {
        select,
        canLeave: next => path === next || !dirty || window.confirm(t().discard),
        destroy() {
            loading?.abort();
            forgetKey();
            unmessage();
            untranslate();
            window.removeEventListener('beforeunload', protect);
            window.removeEventListener('pagehide', forgetKey);
        },
    };
}
