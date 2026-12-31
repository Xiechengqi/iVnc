import { getLang, onLangChange } from './lib/i18n.js?v=1';

const strings = {
    zh: {
        title: 'AI 记忆', help: '告诉 AI 你的叫法，比如“土豆姐”是谁。只有操作这个应用时，AI 才会看到内容；在其他应用里只看到名称。',
        privacy: '会随任务发给你设置的模型服务，请不要写密码或验证码。',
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
        title: 'AI memory', help: 'Tell the AI what you call someone or something. It sees the meaning only while operating this app. In other apps it sees just the name.',
        privacy: 'Memories are sent with tasks to your model provider. Leave out passwords and verification codes.',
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

    function render() {
        for (const key of ['title', 'help', 'privacy', 'name-label', 'value-label', 'add', 'save', 'cancel']) {
            el(key).textContent = tr(key);
        }
        el('editor').hidden = !draft;
        el('list').hidden = el('add').hidden = !!draft;
        el('list').replaceChildren();
        for (const entry of entries) {
            const row = document.createElement('div');
            row.className = 'skill-item';
            const summary = document.createElement('div');
            summary.className = 'skill-summary';
            const title = document.createElement('strong'), meaning = document.createElement('div');
            title.textContent = entry.name;
            meaning.textContent = entry.value;
            summary.append(title, meaning);
            const actions = document.createElement('div');
            actions.className = 'skill-actions';
            for (const key of ['edit', 'remove']) {
                const button = document.createElement('button');
                button.type = 'button';
                button.className = 'btn btn-cancel btn-sm' + (key === 'remove' ? ' danger' : '');
                button.textContent = tr(key);
                button.onclick = () => key === 'edit' ? edit(entry) : ask({ entry });
                actions.append(button);
            }
            row.append(summary, actions);
            el('list').append(row);
        }
        el('confirm').hidden = !confirmation;
        el('question').textContent = !confirmation ? '' : confirmation.entry ? tr('deleting')(confirmation.entry.name) : tr('unsaved');
        el('keep').textContent = tr('cancel');
        el('accept').textContent = tr(confirmation?.entry ? 'remove' : 'discard');
        el('error').textContent = error ? tr(error) : '';
        name.setAttribute('aria-invalid', String(error === 'memory_name' || error === 'memory_exists'));
        value.setAttribute('aria-invalid', String(error === 'memory_value'));
    }

    function edit(entry = { name: '', value: '' }) {
        draft = entry;
        name.value = entry.name;
        value.value = entry.value;
        confirmation = error = null;
        render();
        name.focus({ preventScroll: true });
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
                body: JSON.stringify({ name: name.value, value: value.value }),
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
                (draft ? error === 'memory_value' ? value : name : el('add')).focus({ preventScroll: true });
                if (error) el('error').scrollIntoView({ block: 'nearest' });
            }
        }
    }

    el('add').onclick = () => edit();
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
        clearEditor();
        el('add').focus();
    };
    el('keep').onclick = () => {
        confirmation = null;
        render();
        (draft ? name : el('add')).focus();
    };
    el('accept').onclick = () => {
        const { entry, close } = confirmation;
        if (entry) return write(entry, true);
        clearEditor();
        if (close) dialogs.close();
        else el('add').focus();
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
