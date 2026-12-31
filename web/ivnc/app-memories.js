import { getLang, onLangChange } from './lib/i18n.js?v=1';

const strings = {
    zh: {
        title: 'AI 记忆', help: 'AI 会记住你在这个应用里的叫法和习惯。在其他应用里，AI 只能看到叫法，看不到它指的内容或你的习惯。',
        privacy: '会随任务发给你设置的模型服务，请不要写密码或验证码。',
        names: '叫法', habits: '习惯', 'add-habit': '添加习惯', 'habit-label': '习惯',
        'habit-help': '你在对话里说过的习惯，AI 会自己记下，也可以在这里添加。只在操作这个应用时使用。',
        'habit-example': '例如：搜视频我只看最近一年的',
        habit_value: '请填写 4–200 个字符的习惯。', habit_exists: '这个应用已经记下了这条习惯。',
        habit_limit: '一个应用最多可以添加 20 条习惯。',
        'name-label': '你的叫法', 'value-label': '指的是',
        add: '添加记忆', edit: '编辑', remove: '删除', save: '保存', cancel: '取消', discard: '放弃修改',
        unsaved: '记忆还没保存，要放弃修改吗？', deleting: name => `删除记忆“${name}”吗？`,
        memory_name: '请填写 1–40 个字符的叫法。', memory_value: '请填写 1–200 个字符的内容。',
        memory_characters: '请去掉控制字符和双向文本格式字符。', memory_invalid: '请填写你的叫法和它指的内容。',
        memory_exists: '这个应用已有同名记忆，请换个叫法。', memory_limit: '一个应用最多可以添加 50 条记忆。',
        memory_missing: '找不到这条记忆，请重新打开编辑窗口。', memory_desktop_only: '只有桌面应用可以使用记忆。',
        app_not_found: '找不到应用。', memory_io: '无法访问应用记忆，请重试。',
        internal: '无法访问应用，请重试。', network: '请求失败，请检查网络后重试。',
    },
    en: {
        title: 'AI memory', help: 'The AI remembers your names and habits for this app. In other apps it sees only the names, without their meanings or your habits.',
        privacy: 'Memories are sent with tasks to your model provider. Leave out passwords and verification codes.',
        names: 'Names', habits: 'Habits', 'add-habit': 'Add habit', 'habit-label': 'Habit',
        'habit-help': 'Habits you mention in chat are noted here automatically. You can also add them yourself. They are used only in this app.',
        'habit-example': 'For example: I only watch videos from the last year',
        habit_value: 'Enter a habit of 4–200 characters.', habit_exists: 'This app already has this habit.',
        habit_limit: 'Each app can have up to 20 habits.',
        'name-label': 'What you call it', 'value-label': 'What it means',
        add: 'Add memory', edit: 'Edit', remove: 'Delete', save: 'Save', cancel: 'Cancel', discard: 'Discard changes',
        unsaved: 'Discard unsaved changes to this memory?', deleting: name => `Delete the memory “${name}”?`,
        memory_name: 'Enter a name of 1–40 characters.', memory_value: 'Enter a meaning of 1–200 characters.',
        memory_characters: 'Remove control and bidirectional formatting characters.', memory_invalid: 'Enter a name and its meaning.',
        memory_exists: 'This app already has a memory with that name. Choose another name.', memory_limit: 'Each app can have up to 50 memories.',
        memory_missing: 'Memory not found. Reopen the editor.', memory_desktop_only: 'Only desktop apps support memory.',
        app_not_found: 'App not found.', memory_io: 'Cannot access app memory. Please try again.',
        internal: 'Cannot access the app. Please try again.', network: 'Request failed. Check your connection and retry.',
    },
};

export function createAppMemories(dialogs) {
    const section = document.getElementById('app-memories');
    const more = document.getElementById('app-more');
    const el = id => document.getElementById('memory-' + id);
    const name = el('name'), value = el('value');
    const tr = key => strings[getLang()][key] || strings[getLang()].network;
    let session, url, entries = [], draft, confirmation, error;
    const addButton = habit => el(habit ? 'add-habit' : 'add');
    const firstField = () => draft.habit || error === 'memory_value' ? value : name;

    function render() {
        for (const key of ['title', 'help', 'privacy', 'names', 'habits', 'habit-help', 'name-label', 'add', 'add-habit', 'save', 'cancel']) {
            el(key).textContent = tr(key);
        }
        const habit = !!draft?.habit;
        name.parentElement.hidden = name.disabled = habit;
        el('value-label').textContent = tr(habit ? 'habit-label' : 'value-label');
        value.placeholder = habit ? tr('habit-example') : '@poteto';
        el('editor').hidden = !draft;
        el('groups').hidden = !!draft;
        el('list').replaceChildren();
        el('habit-list').replaceChildren();
        for (const [index, entry] of entries.entries()) {
            const row = document.createElement('div');
            row.className = 'skill-item';
            const summary = document.createElement('div');
            summary.className = 'skill-summary';
            summary.id = 'memory-summary-' + index;
            if (entry.name) {
                const title = document.createElement('strong');
                title.textContent = entry.name;
                summary.append(title);
            }
            const meaning = document.createElement('div');
            meaning.textContent = entry.value;
            summary.append(meaning);
            const actions = document.createElement('div');
            actions.className = 'skill-actions';
            for (const key of ['edit', 'remove']) {
                const button = document.createElement('button');
                button.type = 'button';
                button.className = 'btn btn-cancel btn-sm' + (key === 'remove' ? ' danger' : '');
                button.textContent = tr(key);
                button.setAttribute('aria-describedby', summary.id);
                button.onclick = () => key === 'edit' ? edit(entry) : ask({ entry });
                actions.append(button);
            }
            row.append(summary, actions);
            el(entry.name ? 'list' : 'habit-list').append(row);
        }
        el('confirm').hidden = !confirmation;
        const deleting = confirmation?.entry;
        el('question').textContent = !confirmation ? '' : deleting ? tr('deleting')(deleting.name || deleting.value) : tr('unsaved');
        el('keep').textContent = tr('cancel');
        el('accept').textContent = tr(confirmation?.entry ? 'remove' : 'discard');
        const message = habit && ['memory_value', 'memory_exists'].includes(error) ? error.replace('memory_', 'habit_') : error;
        el('error').textContent = message ? tr(message) : '';
        name.setAttribute('aria-invalid', String(error === 'memory_name' || (!habit && error === 'memory_exists')));
        value.setAttribute('aria-invalid', String(error === 'memory_value' || (habit && ['memory_exists', 'memory_characters'].includes(error))));
    }

    function edit(entry, habit = !entry.name) {
        draft = { ...entry, name: entry.name || '', habit };
        name.value = draft.name;
        value.value = entry.value;
        confirmation = error = null;
        render();
        firstField().focus({ preventScroll: true });
        el('editor').scrollIntoView({ block: 'center' });
    }

    function ask(question) {
        confirmation = question;
        more.open = true;
        render();
        el('keep').focus();
        el('confirm').scrollIntoView({ block: 'nearest' });
    }

    function guard(close) {
        if (draft && (name.value !== draft.name || value.value !== draft.value)) {
            ask({ close });
            return false;
        }
        return true;
    }

    function clearEditor() {
        draft = confirmation = error = null;
        name.value = value.value = '';
        render();
    }

    async function request(path, options = {}) {
        const response = await fetch(path, { cache: 'no-store', signal: session.abort.signal, ...options });
        const data = await response.json();
        if (!response.ok || data.error) throw data;
        return data;
    }

    async function write(entry, remove) {
        const current = session;
        if (current.locked) return;
        const fields = document.getElementById('app-fields'), save = document.getElementById('modal-save');
        const disabled = save.disabled;
        current.setLocked(true);
        fields.disabled = save.disabled = true;
        confirmation = error = null;
        render();
        try {
            const path = entry.id ? url + '/' + encodeURIComponent(entry.id) : url;
            const saved = await request(path, remove ? { method: 'DELETE' } : {
                method: entry.id ? 'PUT' : 'POST',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({ name: entry.habit ? undefined : name.value, value: value.value }),
            });
            if (!current.isCurrent()) return;
            entries = entries.filter(item => item.id !== entry.id);
            if (!remove) entries.unshift(saved);
            clearEditor();
        } catch (e) {
            if (!current.isCurrent()) return;
            error = e.code || 'network';
            render();
        } finally {
            if (current.isCurrent()) {
                current.setLocked(false);
                fields.disabled = false;
                save.disabled = disabled;
                (draft ? firstField() : addButton(remove ? !entry.name : entry.habit)).focus({ preventScroll: true });
                if (error) el('error').scrollIntoView({ block: 'nearest' });
            }
        }
    }

    el('add').onclick = () => edit({ value: '' }, false);
    el('add-habit').onclick = () => edit({ value: '' }, true);
    el('editor').onsubmit = event => {
        event.preventDefault();
        if (draft) write(draft, false);
    };
    el('editor').oninput = () => {
        if (error || confirmation) {
            error = confirmation = null;
            render();
        }
    };
    el('cancel').onclick = () => {
        if (!guard(false)) return;
        const button = addButton(draft.habit);
        clearEditor();
        button.focus();
    };
    el('keep').onclick = () => {
        const focus = draft ? firstField() : addButton(!confirmation.entry.name);
        confirmation = null;
        render();
        focus.focus();
    };
    el('accept').onclick = () => {
        const { entry, close } = confirmation;
        if (entry) return write(entry, true);
        const button = addButton(draft.habit);
        clearEditor();
        if (close) dialogs.close();
        else button.focus();
    };
    onLangChange(render);
    return {
        reset() {
            session = null;
            section.hidden = true;
            entries = [];
            clearEditor();
        },
        beforeClose: () => guard(true),
        async load(id, current) {
            session = current;
            url = '/api/apps/' + encodeURIComponent(id) + '/memories';
            try {
                const data = await request(url);
                if (!current.isCurrent()) return;
                entries = data.memories || [];
                if (entries.length) more.open = true;
            } catch (e) {
                if (!current.isCurrent()) return;
                error = e.code || 'network';
            }
            render();
            section.hidden = false;
        },
    };
}
