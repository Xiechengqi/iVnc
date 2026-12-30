import { getLang, onLangChange } from './lib/i18n.js?v=1';
import { adoptMarketSkills, marketChangedMessage } from './app-market.js';

const strings = {
    zh: {
        title: 'AI 技能', help: 'AI 操作这个应用时会自动按这些技能做事。使用标准 SKILL.md 格式。',
        market: n => `应用市场为这个应用准备了 ${n} 个技能。`, adopt: '添加',
        community: (name, n) => `社区来源“${name}”为这个应用准备了 ${n} 个技能。`,
        market_mismatch: '应用已更改，请重新打开编辑窗口。', market_app_missing: '应用市场中找不到此应用。',
        add: '添加技能', edit: '编辑', remove: '删除', cancel: '取消', save: '保存技能', import: '从文件读取',
        scripts: '包含脚本，iVnc 不会运行这些脚本。', skipped: '已跳过', discard: '放弃修改',
        unsaved: '技能内容还没保存，要放弃修改吗？', deleting: name => `删除技能 “${name}” 和它的所有文件吗？`,
        template: '---\nname: my-skill\ndescription: 写下这个技能的用途和使用场景。\n---\n\n1. 先查看当前页面。\n2. 搜索后核对结果。\n',
        skill_yaml: '请在两行 --- 之间填写有效的 YAML，不要使用锚点或别名。',
        skill_name: '名称限 1–64 个小写英文字母或数字，单词之间可以用单个连字符连接。',
        skill_description: '请填写 1–1024 个字符的 description。', skill_compatibility: 'compatibility 最多 500 个字符。',
        skill_body: '请在 YAML 下方填写技能正文。', skill_size: '文件不能超过 64 KB。', skill_utf8: '请选择 UTF-8 编码的 .md 文件。',
        skill_exists: '已有同名技能，请换个名称。', skill_limit: '一个应用最多可以添加 20 个技能。',
        skill_name_mismatch: '名称不符合规范或与目录不同，已按目录名加载。',
        skill_desktop_only: '只有桌面应用可以使用技能。', skill_missing: '找不到技能文件。', app_not_found: '找不到应用。',
        skill_file: '请使用普通文件，不能使用链接。', skill_io: '无法访问技能文件，请重试。', network: '请求失败，请检查网络后重试。',
    },
    en: {
        title: 'AI skills', help: 'The AI automatically follows these skills when it operates this app. Use the standard SKILL.md format.',
        market: n => `The app market has ${n} ${n === 1 ? 'skill' : 'skills'} for this app.`, adopt: 'Add',
        community: (name, n) => `Community source “${name}” has ${n} ${n === 1 ? 'skill' : 'skills'} for this app.`,
        market_mismatch: 'This app has changed. Reopen the editor.', market_app_missing: 'App not found in the market.',
        add: 'Add skill', edit: 'Edit', remove: 'Delete', cancel: 'Cancel', save: 'Save skill', import: 'Read from file',
        scripts: 'Contains scripts, iVnc does not run them.', skipped: 'Skipped', discard: 'Discard changes',
        unsaved: 'Discard unsaved changes to this skill?', deleting: name => `Delete skill “${name}” and all its files?`,
        template: '---\nname: my-skill\ndescription: Describe what the skill does and when to use it.\n---\n\n1. Check the current page.\n2. Search and verify the results.\n',
        skill_yaml: 'Enter valid YAML between two --- lines. Anchors and aliases are not supported.',
        skill_name: 'Use 1–64 lowercase English letters or digits. Separate words with single hyphens.',
        skill_description: 'Enter a description of 1–1024 characters.', skill_compatibility: 'Compatibility can have up to 500 characters.',
        skill_body: 'Write the instructions below the YAML.', skill_size: 'The file must be 64 KB or smaller.', skill_utf8: 'Select a UTF-8 .md file.',
        skill_exists: 'A skill with this name already exists. Choose another name.', skill_limit: 'Each app can have up to 20 skills.',
        skill_name_mismatch: 'Invalid or mismatched name. Loaded using the directory name.',
        skill_desktop_only: 'Only desktop apps support skills.', skill_missing: 'Skill file not found.', app_not_found: 'App not found.',
        skill_file: 'Use a regular file without links.', skill_io: 'Cannot access the skill files. Please try again.', network: 'Request failed. Check your connection and retry.',
    },
};

export function createAppSkills(dialogs) {
    const section = document.getElementById('app-skills');
    const more = document.getElementById('app-more');
    const el = id => document.getElementById('skill-' + id);
    const text = el('text'), file = el('file');
    const tr = key => strings[getLang()][key] || strings[getLang()].network;
    let session, appId, url, market, entries = [], draft, confirmation, error;

    // Replace the disclosures only when the offer changes, so switching
    // languages or editing a personal skill keeps the current review open.
    function setMarket(offer) {
        market = offer;
        const preview = el('market-preview');
        preview.replaceChildren();
        for (const skill of offer?.skills || []) {
            const details = document.createElement('details');
            const name = document.createElement('summary');
            const description = document.createElement('p');
            const body = document.createElement('pre');
            name.textContent = skill.name;
            description.textContent = skill.description;
            body.textContent = skill.body;
            details.append(name, description, body);
            preview.append(details);
        }
    }

    function render() {
        for (const key of ['title', 'help', 'add', 'import', 'cancel', 'save']) el(key).textContent = tr(key);
        el('market').hidden = !market?.missing;
        el('market-hint').textContent = !market?.missing ? '' : market.source_name
            ? tr('community')(market.source_name[getLang()], market.missing)
            : tr('market')(market.missing);
        el('adopt').textContent = tr('adopt');
        el('editor').hidden = !draft;
        el('list').hidden = el('add').hidden = !!draft;
        el('list').replaceChildren();
        for (const entry of entries) {
            const row = document.createElement('div');
            row.className = 'skill-item';
            const summary = document.createElement('div');
            summary.className = 'skill-summary';
            const line = (tag, value, cls = '') => {
                const node = document.createElement(tag);
                node.className = cls;
                node.textContent = value;
                summary.append(node);
            };
            line('strong', entry.name);
            line('div', entry.description);
            if (entry.has_scripts) line('div', tr('scripts'), 'help-text');
            if (entry.warning) line('div', tr(entry.warning), 'help-text');
            if (entry.problem) line('div', tr('skipped') + ' · ' + tr(entry.problem), 'field-hint skill-problem');
            const actions = document.createElement('div');
            actions.className = 'skill-actions';
            for (const key of ['edit', 'remove']) {
                const button = document.createElement('button');
                button.type = 'button';
                button.className = 'btn btn-cancel btn-sm' + (key === 'remove' ? ' danger' : '');
                button.textContent = tr(key);
                button.onclick = () => key === 'edit' ? edit(entry) : ask('delete', entry.name);
                actions.append(button);
            }
            row.append(summary, actions);
            el('list').append(row);
        }
        el('confirm').hidden = !confirmation;
        if (confirmation) {
            const deleting = confirmation.action === 'delete';
            el('question').textContent = deleting ? tr('deleting')(confirmation.name) : tr('unsaved');
            el('keep').textContent = tr('cancel');
            el('accept').textContent = tr(deleting ? 'remove' : 'discard');
        }
        el('error').textContent = error === 'market_changed' ? marketChangedMessage() : error ? tr(error) : '';
        text.setAttribute('aria-invalid', String(!!(error && draft)));
    }

    function reset() {
        session = appId = draft = confirmation = error = null;
        setMarket(null);
        entries = [];
        text.value = file.value = '';
        section.disabled = false;
        section.hidden = true;
        render();
    }

    function ask(action, name) {
        confirmation = { action, name };
        more.open = true;
        render();
        el('keep').focus();
        el('confirm').scrollIntoView({ block: 'nearest' });
    }

    function setText(raw) {
        // A textarea normalizes CRLF. Preserve the exact file on an unmodified save.
        text.value = raw;
        draft.raw = raw;
        draft.display = text.value;
    }

    function edit(entry) {
        confirmation = error = null;
        draft = { name: entry?.name };
        setText(entry?.raw ?? tr('template'));
        draft.initial = text.value;
        render();
        text.focus({ preventScroll: true });
        text.setSelectionRange(0, 0);
        el('editor').scrollIntoView({ block: 'center' });
    }

    function cancel(close) {
        draft = confirmation = error = null;
        text.value = '';
        render();
        if (close) dialogs.close();
        else el('add').focus();
    }

    function guard(close) {
        if (draft && text.value !== draft.initial) {
            ask(close ? 'close' : 'cancel');
            return false;
        }
        return true;
    }

    async function request(path, options = {}) {
        const response = await fetch(path, { cache: 'no-store', signal: session.abort.signal, ...options });
        const data = await response.json();
        if (!response.ok || data.error) throw data;
        return data;
    }

    async function refresh(current) {
        try {
            const data = await request(url);
            if (!current.isCurrent()) return;
            entries = data.skills || [];
            setMarket(data.market);
            if (entries.length || market?.missing) more.open = true;
        } catch (e) {
            if (!current.isCurrent()) return;
            error = e.code || 'network';
        }
        section.disabled = false;
        render();
    }

    async function write(operation, keepDraft = false) {
        const current = session;
        confirmation = error = null;
        section.disabled = true;
        current.setLocked(true);
        render();
        try {
            await operation();
            if (!current.isCurrent()) return;
            if (!keepDraft) {
                draft = null;
                text.value = '';
            }
            setMarket(null);
            await refresh(current);
        } catch (e) {
            if (!current.isCurrent()) return;
            error = e.code || 'network';
            if (error === 'market_changed') {
                setMarket(null);
                await refresh(current);
            }
        } finally {
            if (current.isCurrent()) {
                current.setLocked(false);
                section.disabled = false;
                render();
                if (error) el('error').scrollIntoView({ block: 'nearest' });
                else (draft ? text : el('add')).focus({ preventScroll: true });
            }
        }
    }

    function writeSkill(name, options) {
        return write(() => request(url + '/' + encodeURIComponent(name), options));
    }

    el('adopt').onclick = () => write(() => adoptMarketSkills(market, appId, session.abort.signal), true);
    el('add').onclick = () => edit();
    el('cancel').onclick = () => { if (guard(false)) cancel(false); };
    el('keep').onclick = () => {
        confirmation = null;
        render();
        (draft ? text : el('add')).focus();
    };
    el('accept').onclick = () => {
        if (confirmation.action === 'delete') writeSkill(confirmation.name, { method: 'DELETE' });
        else cancel(confirmation.action === 'close');
    };
    el('save').onclick = () => {
        const body = text.value === draft.display ? draft.raw : text.value;
        const headers = { 'Content-Type': 'text/plain; charset=utf-8' };
        if (!draft.name) headers['If-None-Match'] = '*';
        // On Add the server determines the final directory from the YAML name.
        writeSkill(draft.name || 'my-skill', { method: 'PUT', headers, body });
    };
    text.oninput = () => {
        if (error || confirmation) {
            error = confirmation = null;
            render();
        }
    };
    el('import').onclick = () => file.click();
    file.onchange = async () => {
        const selected = file.files[0], current = draft;
        file.value = '';
        if (!selected || !current) return;
        error = confirmation = null;
        if (selected.size > 65536) error = 'skill_size';
        else if (!/\.md$/i.test(selected.name)) error = 'skill_utf8';
        else {
            try {
                const raw = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(await selected.arrayBuffer());
                if (draft !== current) return;
                setText(raw);
            } catch {
                if (draft !== current) return;
                error = 'skill_utf8';
            }
        }
        render();
        text.focus();
    };
    onLangChange(render);
    return {
        reset,
        load(id, current) {
            session = current;
            appId = id;
            session.beforeClose = () => guard(true);
            url = '/api/apps/' + encodeURIComponent(id) + '/skills';
            section.hidden = false;
            section.disabled = true;
            refresh(current);
        },
    };
}
