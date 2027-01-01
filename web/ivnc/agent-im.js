import { encode } from 'uqr';
import { getLang, onLangChange } from './lib/i18n.js?v=1';
import { element, button, confirmButton, toggleButton, input } from './agent-management.js';
import { dateText } from './agent-schedule-text.js';
import { tr } from './agent-text.js';

const strings = {
    zh: {
        intro: '让 Telegram 里绑定的账号操作这里的应用：开始、追问、停止任务，并收到结果和图片。',
        step1: '建机器人', step2: '粘贴 token', step3: '扫码绑定',
        step1Before: '在 Telegram 里打开 ', step1After: '，发送 /newbot，按提示起名字。',
        step2Text: '把它给你的 token 粘贴到这里', token: 'token', proxy: '代理', proxyHint: '国内网络需要代理',
        next: '下一步', show: '显示', hide: '隐藏', tokenRequired: '请粘贴 token。',
        privacy: '你的要求、结果和图片会经过 Telegram 的服务器。不要在聊天里发密码。拿到你 Telegram 账号的人就能操作这里的应用。',
        pairText: '用手机扫码，或点链接，再点“开始”', openTelegram: '打开 Telegram', qr: 'Telegram 绑定二维码',
        left: time => '剩余 ' + time, expired: '已过期', renew: '换一个码', connectFirst: '先在第 2 步粘贴 token。',
        bot: '机器人', account: '绑定账号', state: '状态', lastMessage: '上次收到消息', never: '还没有消息',
        state_ok: '正常', state_offline: '连不上 Telegram，正在重试', state_token_invalid: 'token 失效',
        state_in_use: '这个机器人正被另一个程序使用', state_pairing: '等待绑定', state_off: '未连接',
        test: '发送测试消息', sent: '已发出，请看手机', sendSchedules: '定时任务的结果也发到这里',
        editProxy: '修改代理', saveProxy: '保存代理', cancel: '取消', unlink: '解绑', confirmUnlink: '确认解绑',
        unlinkKeep: '解绑后，这里的对话会保留。', savedAuth: '已保存账号密码',
        offlineProxy: '连不上 Telegram；网络可能需要代理。',
        tokenAgain: '粘贴同一个机器人的新 token。绑定会继续，不需要重新扫码。',
        commands: '可以发：停止、继续、画面、状态、新对话、帮助，或直接说要做的事。',
        discard: '放弃未保存的更改？', failed: '操作失败。检查 token、代理和网络后再试。',
        im_token_invalid: 'token 不对。回 BotFather 用 /token 重新生成，或检查是否复制完整，然后再试。',
        im_in_use: '这个机器人正被另一个程序使用。停下那个程序，或另建一个机器人，然后再试。',
        im_offline: '连不上 Telegram。检查网络；国内网络通常要在“代理”里填写可用代理，然后再试。',
        im_proxy: '代理地址无效或不能用。只支持 http:// 或 https:// 代理；检查地址后再试。',
        im_webhook: '这个机器人已连接到另一个服务。点“断开那个服务并继续”会断开那个服务；不想断开就回去检查。',
        disconnectWebhook: '断开那个服务并继续',
        im_linked: '这里已经绑定了 Telegram。先解绑，或粘贴同一个机器人的新 token。',
        im_rate_limited: seconds => `Telegram 要求等 ${seconds} 秒。稍后再试。`,
        im_zone: '浏览器报告的时区无法识别。检查系统时区后再试。',
        im_io: '本机保存聊天设置失败。检查磁盘和权限后再试。',
    },
    en: {
        intro: 'Let the linked Telegram account operate the apps here: start, continue and stop tasks, and receive results and pictures.',
        step1: 'Create the bot', step2: 'Paste the token', step3: 'Scan to pair',
        step1Before: 'Open ', step1After: ' in Telegram, send /newbot, and follow the name prompts.',
        step2Text: 'Paste the token it gives you here', token: 'token', proxy: 'Proxy', proxyHint: 'Networks in mainland China usually need a proxy',
        next: 'Next', show: 'Show', hide: 'Hide', tokenRequired: 'Paste the token first.',
        privacy: 'Your requests, results and pictures pass through Telegram’s servers. Do not send passwords in the chat. Anyone who has your Telegram account can operate the apps here.',
        pairText: 'Scan with your phone, or open the link, then select “Start”', openTelegram: 'Open Telegram', qr: 'Telegram pairing QR code',
        left: time => time + ' left', expired: 'Expired', renew: 'Get a new code', connectFirst: 'Paste the token in step 2 first.',
        bot: 'Bot', account: 'Linked account', state: 'State', lastMessage: 'Last message received', never: 'No messages yet',
        state_ok: 'OK', state_offline: 'Cannot reach Telegram; retrying', state_token_invalid: 'token expired',
        state_in_use: 'This bot is being used by another program', state_pairing: 'Waiting for pairing', state_off: 'Not connected',
        test: 'Send a test message', sent: 'Sent. Check your phone', sendSchedules: 'Also send scheduled task results here',
        editProxy: 'Change proxy', saveProxy: 'Save proxy', cancel: 'Cancel', unlink: 'Unlink', confirmUnlink: 'Confirm unlink',
        unlinkKeep: 'The conversations here stay after unlinking.', savedAuth: 'Account and password saved',
        offlineProxy: 'Telegram cannot be reached; the network may need a proxy.',
        tokenAgain: 'Paste a new token for the same bot. The link continues without pairing again.',
        commands: 'You can send: stop, continue, screen, status, new chat, help, or just say what to do.',
        discard: 'Discard unsaved changes?', failed: 'The request failed. Check the token, proxy and network, then try again.',
        im_token_invalid: 'The token is wrong. Use /token in BotFather to make a new one, or check that you copied all of it, then try again.',
        im_in_use: 'Another program is using this bot. Stop that program or create another bot, then try again.',
        im_offline: 'Cannot reach Telegram. Check the network; networks in mainland China usually need a working proxy in “Proxy”, then try again.',
        im_proxy: 'The proxy address is invalid or unusable. Only http:// and https:// proxies are supported. Check the address and try again.',
        im_webhook: 'This bot is connected to another service. “Disconnect that service and continue” disconnects it; go back if you do not want that.',
        disconnectWebhook: 'Disconnect that service and continue',
        im_linked: 'A Telegram chat is already linked here. Unlink it first, or paste a new token for the same bot.',
        im_rate_limited: seconds => `Telegram asked us to wait ${seconds} seconds. Try again later.`,
        im_zone: 'The time zone reported by the browser was not recognized. Check the system time zone and try again.',
        im_io: 'Could not save the chat settings on this machine. Check the disk and permissions, then try again.',
    },
};
const t = () => strings[getLang()];
const emptyLink = () => ({
    linked: false, state: 'off', send_schedules: true, bot_name: null, account_name: null,
    last_message: null, proxy: '', proxy_auth: false,
});
const browserZone = () => Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';

async function api(path, method = 'GET', data, signal) {
    const response = await fetch(path, {
        method, signal, cache: 'no-store',
        ...(data && { headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(data) }),
    });
    const value = await response.json().catch(() => ({}));
    if (!response.ok) throw Object.assign(Error(), { code: value.code || 'failed', params: value.params });
    return value;
}

function errorText(error) {
    if (error?.code === 'im_rate_limited') return t().im_rate_limited(Number(error.params?.retry_after) || 1);
    return t()[error?.code] || t().failed;
}

function fillError(box, error, action) {
    box.replaceChildren();
    if (!error) return;
    box.append(element('span', errorText(error)));
    if (action) box.append(' ', action);
}

function timeLeft(ms) {
    const total = Math.max(1, Math.ceil(ms / 1000));
    const minutes = Math.floor(total / 60), seconds = total % 60;
    if (getLang() === 'zh') return minutes ? `${minutes} 分 ${seconds} 秒` : `${seconds} 秒`;
    return minutes ? `${minutes} min ${seconds} s` : `${seconds} s`;
}

function qrCode(link) {
    const matrix = encode(link, { ecc: 'M', border: 0 }).data;
    const quiet = 4;
    const module = Math.ceil(210 / (matrix.length + quiet * 2));
    const size = (matrix.length + quiet * 2) * module;
    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('width', size);
    svg.setAttribute('height', size);
    svg.setAttribute('viewBox', `0 0 ${size} ${size}`);
    svg.setAttribute('role', 'img');
    svg.setAttribute('aria-label', t().qr);
    svg.classList.add('im-qr');
    const rect = (x, y, width, height, fill, cls) => {
        const node = document.createElementNS('http://www.w3.org/2000/svg', 'rect');
        node.setAttribute('x', x);
        node.setAttribute('y', y);
        node.setAttribute('width', width);
        node.setAttribute('height', height);
        node.setAttribute('fill', fill);
        if (cls) node.setAttribute('class', cls);
        svg.append(node);
        return node;
    };
    rect(0, 0, size, size, '#fff', 'im-qr-background');
    for (const [y, row] of matrix.entries()) {
        for (const [x, black] of row.entries()) {
            if (black) rect((x + quiet) * module, (y + quiet) * module, module, module, '#111', 'im-qr-module');
        }
    }
    return svg;
}

export function createIm({ host, entry, client }) {
    const main = element('div', '', 'schedule-main im-main');
    host.append(main);
    let path, loading, data, settingsProxy = '', settingsRequest, countdown;
    let tokenDraft = '', proxyDraft = null, tokenVisible = false;
    let connectError, pairingError, proxyError, actionError, feedbackKey, editingProxy = false, submitting = false, removeWebhook = false;
    let generation = 0;

    function proxyBaseline() {
        return data?.bot_name || data?.linked ? data.proxy || '' : settingsProxy || data?.proxy || '';
    }
    const proxyValue = () => proxyDraft ?? proxyBaseline();
    const dirty = () => !!tokenDraft || (proxyDraft !== null && proxyDraft.trim() !== proxyBaseline().trim());

    function stopCountdown() {
        clearInterval(countdown);
        countdown = null;
    }

    function stage(value = data) {
        if (!value || (!value.bot_name && !value.linked)) return 'setup';
        if (value.linked) return 'connected';
        return value.pairing_link && value.expires > Date.now() ? 'pairing' : 'expired';
    }

    function focusKey() {
        const active = document.activeElement;
        return main.contains(active) ? active.dataset?.imKey : null;
    }

    function restoreFocus(key) {
        if (!key) return;
        for (const node of main.querySelectorAll('[data-im-key]')) {
            if (node.dataset.imKey === key) return node.focus({ preventScroll: true });
        }
    }

    function secretField() {
        const wrap = element('div', '', 'im-field');
        const name = element('label', t().token);
        name.htmlFor = 'im-token';
        const line = element('div', '', 'im-secret');
        const token = input('password', 'token', tokenDraft);
        token.id = 'im-token';
        token.autocomplete = 'off';
        token.spellcheck = false;
        token.autocapitalize = 'none';
        token.dataset.imKey = 'token';
        if (tokenVisible) token.type = 'text';
        const eye = button(t().show, () => {
            tokenVisible = token.type === 'password';
            token.type = tokenVisible ? 'text' : 'password';
            eye.textContent = t()[tokenVisible ? 'hide' : 'show'];
            eye.setAttribute('aria-label', eye.textContent);
            token.focus();
        }, 'im-eye');
        eye.dataset.imKey = 'show-token';
        eye.setAttribute('aria-label', eye.textContent);
        line.append(token, eye);
        wrap.append(name, line);
        return { wrap, token, eye };
    }

    function connectForm(replacement = false) {
        const form = element('form', '', 'im-token-form');
        form.noValidate = true;
        const { wrap, token } = secretField();
        form.append(wrap);
        let proxy = null;
        if (!replacement) {
            proxy = input('text', 'proxy', proxyValue());
            proxy.id = 'im-proxy';
            proxy.autocomplete = 'off';
            proxy.spellcheck = false;
            proxy.inputMode = 'url';
            proxy.dataset.imKey = 'proxy';
            const field = element('div', '', 'im-field');
            const name = element('label', t().proxy);
            name.htmlFor = proxy.id;
            const line = element('div', '', 'im-proxy-line');
            line.append(proxy);
            if (data?.proxy_auth) line.append(element('span', t().savedAuth, 'im-auth-note'));
            field.append(name, line);
            form.append(field, element('p', t().proxyHint, 'im-note'));
        }
        if (replacement) form.append(element('p', t().tokenAgain, 'im-note'));
        const error = element('div', '', 'schedule-error');
        error.setAttribute('role', 'alert');
        const note = replacement ? null : element('p', t().privacy, 'im-privacy');
        const actions = element('div', '', 'schedule-actions');
        const save = element('button', t().next, 'schedule-primary');
        save.type = 'submit';
        save.dataset.imKey = 'connect';
        actions.append(save);
        form.append(error);
        if (note) form.append(note);
        form.append(actions);

        function showConnectError() {
            fillError(error, connectError, connectError?.code === 'im_webhook' && button(t().disconnectWebhook, () => {
                removeWebhook = true;
                submit();
            }));
        }

        token.addEventListener('input', () => {
            tokenDraft = token.value;
            connectError = null;
            removeWebhook = false;
            error.replaceChildren();
        });
        proxy?.addEventListener('input', () => {
            proxyDraft = proxy.value;
            connectError = null;
            removeWebhook = false;
            error.replaceChildren();
        });
        form.onsubmit = event => {
            event.preventDefault();
            submit();
        };
        showConnectError();
        return form;

        async function submit() {
            if (submitting) return;
            const session = generation;
            tokenDraft = token.value;
            if (proxy) proxyDraft = proxy.value;
            const value = token.value.trim();
            if (!value) {
                connectError = { code: 'tokenRequired' };
                showConnectError();
                token.focus();
                return;
            }
            connectError = null;
            submitting = true;
            save.disabled = true;
            try {
                const body = { token: value, proxy: (proxy ? proxy.value : proxyBaseline()).trim(), zone: browserZone() };
                if (removeWebhook) body.remove_webhook = true;
                const result = await api('/api/agent/im/telegram', 'POST', body);
                if (session !== generation || !main.isConnected) return;
                removeWebhook = false;
                tokenDraft = '';
                tokenVisible = false;
                proxyDraft = null;
                connectError = null;
                data = result;
                render({ focus: result.linked ? 'connected' : 'pairing' });
            } catch (e) {
                if (session !== generation || !main.isConnected) return;
                connectError = e;
                if (e.code !== 'im_webhook') removeWebhook = false;
                render();
            } finally {
                if (session === generation) submitting = false;
            }
        }
    }

    function step(number, title, className) {
        const item = element('li', '', 'im-step ' + className);
        const heading = element('h3');
        heading.append(element('span', String(number), 'im-step-number'), document.createTextNode(title));
        item.append(heading);
        return { item, heading };
    }

    function stateBadge(state) {
        const badge = element('span', t()['state_' + state] || t().state_off, 'im-state im-state-' + state);
        badge.setAttribute('role', 'status');
        return badge;
    }

    function pairingStep() {
        const { item, heading } = step(3, t().step3, 'im-step-pair');
        heading.tabIndex = -1;
        heading.dataset.imKey = 'pairing-heading';
        const now = Date.now();
        const active = data?.pairing_link && data.expires > now;
        if (!data?.bot_name) {
            item.append(element('p', t().connectFirst, 'im-note'));
            return { item, heading };
        }
        if (active) item.append(stateBadge('pairing'));
        else if (data.state && data.state !== 'pairing') item.append(stateBadge(data.state));
        if (!active) {
            const expired = element('p', t().expired, 'im-expired');
            expired.setAttribute('role', 'status');
            item.append(expired);
            const renew = button(t().renew, async control => {
                if (control.disabled) return;
                const session = generation;
                control.disabled = true;
                pairingError = null;
                try {
                    data = await api('/api/agent/im/telegram/code', 'POST', {});
                    if (session !== generation || !main.isConnected) return;
                    render({ focus: 'pairing' });
                } catch (e) {
                    if (session !== generation || !main.isConnected) return;
                    control.disabled = false;
                    pairingError = e;
                    render();
                }
            });
            renew.dataset.imKey = 'renew';
            const error = element('div', '', 'schedule-error');
            error.setAttribute('role', 'alert');
            fillError(error, pairingError);
            const actions = element('div', '', 'schedule-actions');
            actions.append(renew);
            item.append(error, actions);
            return { item, heading };
        }
        item.append(element('p', t().pairText));
        const pair = element('div', '', 'im-pairing');
        pair.append(qrCode(data.pairing_link));
        const open = element('a', t().openTelegram, 'im-link-button im-open-telegram');
        open.href = data.pairing_link;
        open.target = '_blank';
        open.rel = 'noopener noreferrer';
        open.dataset.imKey = 'open-telegram';
        const remaining = element('span', '', 'im-countdown');
        pair.append(open, remaining);
        item.append(pair);
        startCountdown(remaining, data.expires);
        return { item, heading };
    }

    function startCountdown(node, expires) {
        stopCountdown();
        const update = (first = false) => {
            if ((!first && !node.isConnected) || !path) return stopCountdown();
            const ms = expires - Date.now();
            if (ms <= 0) {
                stopCountdown();
                render();
                return;
            }
            node.textContent = t().left(timeLeft(ms));
        };
        update(true);
        countdown = setInterval(update, 250);
    }

    function renderSetup() {
        main.classList.add('im-main-setup');
        const intro = element('p', t().intro, 'im-intro');
        const card = element('section', '', 'im-card');
        card.append(element('h2', 'Telegram'));
        const steps = element('ol', '', 'im-steps');
        const first = step(1, t().step1, 'im-step-botfather');
        first.heading.tabIndex = -1;
        first.heading.dataset.imKey = 'setup-heading';
        const text = element('p');
        const botfather = element('a', '@BotFather');
        botfather.href = 'https://t.me/BotFather';
        botfather.target = '_blank';
        botfather.rel = 'noopener noreferrer';
        text.append(t().step1Before, botfather, t().step1After);
        first.item.append(text);
        const second = step(2, t().step2, 'im-step-token');
        second.item.append(element('p', t().step2Text), connectForm(false));
        const third = pairingStep();
        steps.append(first.item, second.item, third.item);
        card.append(steps);
        main.replaceChildren(intro, card);
        return third.heading;
    }

    function fact(name, value) {
        const row = element('div', '', 'im-fact');
        row.append(element('dt', name), element('dd'));
        row.lastElementChild.append(value);
        return row;
    }

    function proxyForm() {
        const form = element('form', '', 'im-proxy-form');
        form.noValidate = true;
        const field = element('div', '', 'im-field');
        const name = element('label', t().proxy);
        name.htmlFor = 'im-proxy-edit';
        const line = element('div', '', 'im-proxy-line');
        const proxy = input('text', 'proxy', proxyValue());
        proxy.id = 'im-proxy-edit';
        proxy.autocomplete = 'off';
        proxy.spellcheck = false;
        proxy.inputMode = 'url';
        proxy.dataset.imKey = 'proxy-edit';
        line.append(proxy);
        if (data.proxy_auth) line.append(element('span', t().savedAuth, 'im-auth-note'));
        field.append(name, line);
        const error = element('div', '', 'schedule-error');
        error.setAttribute('role', 'alert');
        fillError(error, proxyError);
        const actions = element('div', '', 'schedule-actions');
        const save = element('button', t().saveProxy, 'schedule-primary');
        save.type = 'submit';
        save.dataset.imKey = 'save-proxy';
        const cancel = button(t().cancel, () => {
            proxyDraft = null;
            proxyError = null;
            editingProxy = false;
            render({ focus: 'edit-proxy' });
        });
        cancel.dataset.imKey = 'cancel-proxy';
        actions.append(save, cancel);
        form.append(field, element('p', t().proxyHint, 'im-note'), error, actions);
        proxy.addEventListener('input', () => {
            proxyDraft = proxy.value;
            proxyError = null;
            error.replaceChildren();
        });
        form.onsubmit = async event => {
            event.preventDefault();
            if (save.disabled) return;
            const session = generation;
            proxyDraft = proxy.value;
            save.disabled = true;
            proxyError = null;
            try {
                data = await api('/api/agent/im/telegram', 'PUT', { proxy: proxy.value.trim() });
                if (session !== generation || !main.isConnected) return;
                proxyDraft = null;
                editingProxy = false;
                render({ focus: 'edit-proxy' });
            } catch (e) {
                if (session !== generation || !main.isConnected) return;
                proxyError = e;
                render();
            }
        };
        return form;
    }

    function renderConnected() {
        main.classList.remove('im-main-setup');
        const card = element('section', '', 'im-card im-connected');
        const title = element('h2', 'Telegram');
        title.tabIndex = -1;
        title.dataset.imKey = 'connected-heading';
        card.append(title);
        const facts = element('dl', '', 'im-facts');
        const bot = element('a', data.bot_name ? '@' + data.bot_name : 'Telegram');
        if (data.bot_name) {
            bot.href = 'https://t.me/' + encodeURIComponent(data.bot_name);
            bot.target = '_blank';
            bot.rel = 'noopener noreferrer';
        }
        facts.append(fact(t().bot, bot), fact(t().account, data.account_name || '—'),
            fact(t().state, stateBadge(data.state)), fact(t().lastMessage, data.last_message ? dateText(data.last_message) : t().never));
        card.append(facts, element('p', t().commands, 'im-commands'));
        if (data.state === 'token_invalid') card.append(connectForm(true));

        const toggleRow = element('div', '', 'im-toggle-row');
        const sending = data.send_schedules !== false;
        const toggle = toggleButton(sending, t().sendSchedules, async control => {
            if (control.disabled) return;
            const session = generation;
            control.disabled = true;
            actionError = null;
            try {
                data = await api('/api/agent/im/telegram', 'PUT', { send_schedules: !sending });
                if (session !== generation || !main.isConnected) return;
                render();
            } catch (e) {
                if (session !== generation || !main.isConnected) return;
                actionError = e;
                render();
            }
        });
        toggle.dataset.imKey = 'send-schedules';
        toggleRow.append(element('span', t().sendSchedules), toggle);

        const feedback = element('div', feedbackKey ? t()[feedbackKey] : '', 'im-feedback');
        feedback.setAttribute('role', 'status');
        const error = element('div', '', 'schedule-error');
        error.setAttribute('role', 'alert');
        fillError(error, actionError);
        const actions = element('div', '', 'schedule-actions im-actions');
        const test = button(t().test, async control => {
            if (control.disabled) return;
            const session = generation;
            control.disabled = true;
            actionError = null;
            feedbackKey = null;
            try {
                const result = await api('/api/agent/im/telegram/test', 'POST', {});
                if (session !== generation || !main.isConnected) return;
                feedbackKey = result.queued ? 'sent' : null;
                render();
            } catch (e) {
                if (session !== generation || !main.isConnected) return;
                actionError = e;
                render();
            }
        });
        test.dataset.imKey = 'test';
        const edit = button(t().editProxy, () => {
            editingProxy = true;
            proxyError = null;
            render({ focus: 'proxy' });
        });
        edit.dataset.imKey = 'edit-proxy';
        actions.append(test, edit);
        if (data.state === 'offline') actions.append(element('span', t().offlineProxy, 'im-offline-hint'));
        card.append(toggleRow, feedback, error, actions);
        if (editingProxy) card.append(proxyForm());
        const unlinkBox = element('div', '', 'im-unlink');
        const note = element('span', t().unlinkKeep, 'im-unlink-note');
        const unlink = confirmButton(t().unlink, t().confirmUnlink, async control => {
            if (control.disabled) return;
            const session = generation;
            control.disabled = true;
            actionError = null;
            try {
                await api('/api/agent/im/telegram', 'DELETE');
                if (session !== generation || !main.isConnected) return;
                clearDrafts();
                data = emptyLink();
                render({ focus: 'setup' });
            } catch (e) {
                if (session !== generation || !main.isConnected) return;
                actionError = e;
                render();
            }
        }, 'schedule-remove');
        unlink.dataset.imKey = 'unlink';
        unlinkBox.append(note, unlink);
        card.append(unlinkBox);
        main.replaceChildren(card);
        return title;
    }

    function render(options = {}) {
        stopCountdown();
        if (!path) return;
        const key = focusKey();
        const pairingHeading = stage() === 'connected' ? renderConnected() : renderSetup();
        if (options.focus === 'pairing') pairingHeading.focus();
        else if (options.focus === 'connected') main.querySelector('[data-im-key=connected-heading]')?.focus();
        else if (options.focus === 'proxy') main.querySelector('[data-im-key=proxy-edit]')?.focus();
        else if (options.focus === 'edit-proxy') main.querySelector('[data-im-key=edit-proxy]')?.focus();
        else if (options.focus === 'setup') main.querySelector('[data-im-key=setup-heading]')?.focus();
        else restoreFocus(key);
    }

    async function refresh() {
        if (!path) return;
        const session = generation;
        loading?.abort();
        const { signal } = loading = new AbortController();
        try {
            settingsRequest ||= api('/api/agent/config').then(value => {
                settingsProxy = typeof value.proxy === 'string' ? value.proxy : '';
            }).catch(() => {});
            const [result] = await Promise.all([api('/api/agent/im', 'GET', null, signal), settingsRequest]);
            if (signal.aborted || session !== generation) return;
            const had = !!data, before = stage();
            data = result.telegram || emptyLink();
            const after = stage();
            render(had && before !== 'connected' && after === 'connected' ? { focus: 'connected' } : {});
        } catch (e) {
            if (signal.aborted || session !== generation) return;
            stopCountdown();
            const alert = element('div', '', 'schedule-error');
            alert.setAttribute('role', 'alert');
            alert.append(element('span', errorText(e)));
            const actions = element('div', '', 'schedule-actions');
            actions.append(button(tr('retry'), refresh));
            main.replaceChildren(alert, actions);
        }
    }

    function clearDrafts() {
        tokenDraft = '';
        tokenVisible = false;
        proxyDraft = null;
        connectError = pairingError = proxyError = actionError = null;
        feedbackKey = null;
        editingProxy = false;
        removeWebhook = false;
        submitting = false;
    }

    function select(next) {
        if (next === path) return;
        generation += 1;
        loading?.abort();
        stopCountdown();
        if (!next) clearDrafts();
        path = next;
        data = next ? data : null;
        entry.setAttribute('aria-current', path ? 'page' : 'false');
        host.hidden = !path;
        if (!path) return main.replaceChildren();
        main.classList.remove('im-main-setup');
        main.textContent = tr('loading');
        host.scrollTop = 0;
        refresh();
    }

    function protect(event) {
        if (dirty()) {
            event.preventDefault();
            event.returnValue = '';
        }
    }
    window.addEventListener('beforeunload', protect);
    const unmessage = client.onMessage(m => {
        if (m.type === 'im' || m.type === 'snapshot') refresh();
    });
    entry.textContent = tr('imEntry');
    const untranslate = onLangChange(() => {
        entry.textContent = tr('imEntry');
        if (path && data) render();
    });
    return {
        select,
        canLeave: next => path === next || !dirty() || window.confirm(t().discard),
        destroy() {
            generation += 1;
            loading?.abort();
            stopCountdown();
            unmessage();
            untranslate();
            window.removeEventListener('beforeunload', protect);
        },
    };
}
