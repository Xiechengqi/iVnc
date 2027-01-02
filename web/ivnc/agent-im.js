import { encode } from 'uqr';
import { getLang, onLangChange } from './lib/i18n.js?v=1';
import { element, button, confirmButton, toggleButton, input } from './agent-management.js';
import { dateText } from './agent-schedule-text.js';
import { tr } from './agent-text.js';

const strings = {
    zh: {
        intro: '在聊天软件里发一句话，这里的应用就去做，结果和图片发回聊天。',
        telegram: 'Telegram', wechat: '微信', trial: '试用', connect: '连接', cancel: '取消',
        telegramIntro: '让 Telegram 里绑定的账号操作这里的应用：开始、追问、停止任务，并收到结果和图片。',
        wechatIntro: '用手机微信扫码登录，之后在微信里发消息就能操作这里的应用。',
        step1: '建机器人', step2: '粘贴 token', step3: '扫码绑定',
        step1Before: '在 Telegram 里打开 ', step1After: '，发送 /newbot，按提示起名字。',
        step2Text: '把它给你的 token 粘贴到这里', token: 'token', proxy: '代理', proxyHint: '国内网络需要代理',
        next: '下一步', show: '显示', hide: '隐藏', tokenRequired: '请粘贴 token。',
        privacy: '你的要求、结果和图片（包括执行时发送的画面）会经过 Telegram 的服务器，你发来的图片还会发送给你配置的模型服务。不要在聊天里发密码。拿到你 Telegram 账号的人就能操作这里的应用。',
        wechatPrivacy: '你的要求、结果和图片（包括执行时发送的画面）会经过腾讯的服务器，你发来的图片还会发送给你配置的模型服务。不要在聊天里发密码。拿到你微信的人就能操作这里的应用。腾讯没有承诺长期开放这个接口；目前有些微信号会收不到消息，换程序也没用。',
        pairText: '用手机扫码，或点链接，再点“开始”', openTelegram: '打开 Telegram', qr: 'Telegram 绑定二维码',
        left: time => '剩余 ' + time, expired: '已过期', renew: '换一个码', connectFirst: '先在第 2 步粘贴 token。',
        bot: '机器人', account: '绑定账号', state: '状态', lastMessage: '上次收到消息', never: '还没有消息',
        state_ok: '正常', state_offline: '连不上 Telegram，正在重试', state_token_invalid: 'token 失效',
        state_in_use: '这个机器人正被另一个程序使用', state_pairing: '等待绑定', state_off: '未连接',
        wechatState_ok: '正常', wechatState_off: '未连接', wechatState_offline: '连不上微信，正在重试',
        wechatState_expired: '登录失效，需要重新扫码',
        test: '发送测试消息', sent: '已发出，请看手机', wechatHanded: '已交给微信，请看手机',
        sendSchedules: '定时任务的结果也发到这里',
        sendScreens: '执行时发送画面',
        receiveAnswers: '接收其他账号的回答',
        receiveAnswersNote: '你在绑定的其他账号里提问，最终回答也会带上问题发到这里。进展和 AI 的提问只发给提问的账号。',
        editProxy: '修改代理', saveProxy: '保存代理', unlink: '解绑', confirmUnlink: '确认解绑',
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
        loginHeading: '连接微信', scanQr: '用手机微信扫码，在手机上点确认',
        loginQr: '微信登录二维码', scanned: '已扫码，请在手机上确认',
        digitsPrompt: '手机上显示了一串数字，输入到这里', digitsLabel: '数字', digitsWrong: '数字不对，再看一眼手机',
        digitsInvalid: '请输入 4–8 位数字。', submitDigits: '发送',
        loginExpired: '二维码已过期。', loginFailed: '扫码登录失败。', rescan: '重新扫码',
        linkedOther: '这不是原来绑定的微信。要换微信，先解绑。',
        wechatFirst: '还差一步：在微信里打开刚添加的机器人，发一句话，比如“查明天的天气”。微信规定你先说话，它才能回复。',
        wechatWindow: '距你上次发消息超过 24 小时或条数用完，微信不让主动发。发一句话就能继续收。',
        wechatWaiting: n => `有 ${n} 条在等着发给你`,
        wechatUnconfirmed: '微信没有确认收到上一条消息。如果手机上没有，是微信那边的问题，重新绑定也没用；结果在这里的对话里能看到。',
        wechatFailed: '操作失败。检查网络后再试。', im_wechat_offline: '连不上微信。检查网络后再试。',
    },
    en: {
        intro: 'Send a message in a chat app, and the apps here will do it; results and pictures come back in the chat.',
        telegram: 'Telegram', wechat: 'WeChat', trial: 'Trial', connect: 'Connect', cancel: 'Cancel',
        telegramIntro: 'Let the linked Telegram account operate the apps here: start, continue and stop tasks, and receive results and pictures.',
        wechatIntro: 'Scan with WeChat to sign in; then send messages in WeChat to operate the apps here.',
        step1: 'Create the bot', step2: 'Paste the token', step3: 'Scan to pair',
        step1Before: 'Open ', step1After: ' in Telegram, send /newbot, and follow the name prompts.',
        step2Text: 'Paste the token it gives you here', token: 'token', proxy: 'Proxy', proxyHint: 'Networks in mainland China usually need a proxy',
        next: 'Next', show: 'Show', hide: 'Hide', tokenRequired: 'Paste the token first.',
        privacy: 'Your requests, results and pictures, including the screen sent while working, pass through Telegram’s servers. Pictures you send also go to the model service you configured. Do not send passwords in the chat. Anyone who has your Telegram account can operate the apps here.',
        wechatPrivacy: 'Your requests, results and pictures, including the screen sent while working, pass through Tencent’s servers. Pictures you send also go to the model service you configured. Do not send passwords in the chat. Anyone who has your WeChat account can operate the apps here. Tencent has not promised that this interface will stay open; some WeChat accounts currently cannot receive messages, and changing programs will not help.',
        pairText: 'Scan with your phone, or open the link, then select “Start”', openTelegram: 'Open Telegram', qr: 'Telegram pairing QR code',
        left: time => time + ' left', expired: 'Expired', renew: 'Get a new code', connectFirst: 'Paste the token in step 2 first.',
        bot: 'Bot', account: 'Linked account', state: 'State', lastMessage: 'Last message received', never: 'No messages yet',
        state_ok: 'OK', state_offline: 'Cannot reach Telegram; retrying', state_token_invalid: 'token expired',
        state_in_use: 'This bot is being used by another program', state_pairing: 'Waiting for pairing', state_off: 'Not connected',
        wechatState_ok: 'OK', wechatState_off: 'Not connected', wechatState_offline: 'Cannot reach WeChat; retrying',
        wechatState_expired: 'Sign-in expired; scan again',
        test: 'Send a test message', sent: 'Sent. Check your phone', wechatHanded: 'Handed to WeChat. Check your phone.',
        sendSchedules: 'Also send scheduled task results here',
        sendScreens: 'Send the screen while working',
        receiveAnswers: 'Receive answers to other accounts',
        receiveAnswersNote: 'When you ask from another linked account, the final answer also comes here, with the question. Progress and questions from the AI go only to the account that asked.',
        editProxy: 'Change proxy', saveProxy: 'Save proxy', unlink: 'Unlink', confirmUnlink: 'Confirm unlink',
        unlinkKeep: 'The conversations here stay after unlinking.', savedAuth: 'Account and password saved',
        offlineProxy: 'Telegram cannot be reached; the network may need a proxy.',
        tokenAgain: 'Paste a new token for the same bot. The link continues without pairing again.',
        commands: 'You can send: stop, continue, screen, status, new, help, or just say what to do.',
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
        loginHeading: 'Connect WeChat', scanQr: 'Scan with WeChat on your phone, then confirm on the phone',
        loginQr: 'WeChat login QR code', scanned: 'Scanned. Confirm on your phone',
        digitsPrompt: 'Your phone shows a number. Enter it here', digitsLabel: 'Number', digitsWrong: 'Wrong number. Check your phone again.',
        digitsInvalid: 'Enter the 4–8 digits shown on your phone.', submitDigits: 'Send',
        loginExpired: 'The QR code expired.', loginFailed: 'Sign-in failed.', rescan: 'Scan again',
        linkedOther: 'This is not the WeChat account that was linked. To switch WeChat accounts, unlink first.',
        wechatFirst: 'One more step: open the bot you just added in WeChat and send a message, for example “Check tomorrow’s weather”. WeChat only lets it reply after you write first.',
        wechatWindow: 'More than 24 hours have passed since your last message, or the message allowance is used up, so WeChat will not start a conversation. Write a message to receive more.',
        wechatWaiting: n => `${n} ${n === 1 ? 'message is' : 'messages are'} waiting for you`,
        wechatUnconfirmed: 'WeChat did not confirm that it received the last message. If it is not on your phone, the problem is on WeChat’s side; linking again will not help. The result is visible in the conversation here.',
        wechatFailed: 'The request failed. Check the network, then try again.', im_wechat_offline: 'Cannot reach WeChat. Check the network, then try again.',
    },
};
const t = () => strings[getLang()];
const emptyLink = () => ({
    linked: false, state: 'off', send_schedules: true, send_screens: true, receive_answers: true, bot_name: null, account_name: null,
    last_message: null, proxy: '', proxy_auth: false,
});
const emptyWechat = () => ({
    linked: false, state: 'off', last_message: null, send_schedules: true, send_screens: true, receive_answers: true,
    can_send: false, waiting: 0, unconfirmed: false, login: null,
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

function errorText(error, platform) {
    if (error?.code === 'im_rate_limited') return t().im_rate_limited(Number(error.params?.retry_after) || 1);
    if (error?.code === 'im_window') return t().wechatWindow;
    if (platform === 'wechat') {
        if (error?.code === 'im_offline') return t().im_wechat_offline;
        return t()[error?.code] || t().wechatFailed;
    }
    return t()[error?.code] || t().failed;
}

function fillError(box, error, action, platform) {
    box.replaceChildren();
    if (!error) return;
    box.append(element('span', errorText(error, platform)));
    if (action) box.append(' ', action);
}

function timeLeft(ms) {
    const total = Math.max(1, Math.ceil(ms / 1000));
    const minutes = Math.floor(total / 60), seconds = total % 60;
    if (getLang() === 'zh') return minutes ? `${minutes} 分 ${seconds} 秒` : `${seconds} 秒`;
    return minutes ? `${minutes} min ${seconds} s` : `${seconds} s`;
}

function qrCode(content, label) {
    const matrix = encode(content, { ecc: 'M', border: 0 }).data;
    const quiet = 4;
    const module = Math.ceil(210 / (matrix.length + quiet * 2));
    const size = (matrix.length + quiet * 2) * module;
    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('width', size);
    svg.setAttribute('height', size);
    svg.setAttribute('viewBox', `0 0 ${size} ${size}`);
    svg.setAttribute('role', 'img');
    svg.setAttribute('aria-label', label);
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

function sameValue(a, b) {
    if (a === b) return true;
    if (!a || !b || typeof a !== 'object' || typeof b !== 'object') return false;
    if (Array.isArray(a) !== Array.isArray(b)) return false;
    const ak = Object.keys(a), bk = Object.keys(b);
    if (ak.length !== bk.length) return false;
    return ak.every(key => Object.prototype.hasOwnProperty.call(b, key) && sameValue(a[key], b[key]));
}

function findKey(root, key) {
    if (!key) return null;
    for (const node of root.querySelectorAll('[data-im-key]')) {
        if (node.dataset.imKey === key) return node;
    }
    return null;
}

function captureFocus(root) {
    const active = document.activeElement;
    if (!active || !root.contains(active) || !active.dataset?.imKey) return null;
    let selection = null;
    if (typeof active.selectionStart === 'number') {
        try { selection = [active.selectionStart, active.selectionEnd, active.selectionDirection || 'none']; } catch {}
    }
    return { key: active.dataset.imKey, selection };
}

function restoreFocus(root, state) {
    const target = findKey(root, state?.key);
    if (!target) return false;
    target.focus({ preventScroll: true });
    if (state.selection && typeof target.setSelectionRange === 'function') {
        const max = typeof target.value === 'string' ? target.value.length : 0;
        const start = Math.max(0, Math.min(state.selection[0], max));
        const end = Math.max(start, Math.min(state.selection[1], max));
        try { target.setSelectionRange(start, end, state.selection[2]); } catch {}
    }
    return true;
}

export function createIm({ host, entry, client }) {
    const main = element('div', '', 'schedule-main im-main');
    host.append(main);
    let path, loading, data = null, settingsProxy = '', settingsRequest, generation = 0;
    let introNode = null, cardsNode = null, wechatPresent = false;

    function stopCountdown(card) {
        clearInterval(card.timer);
        card.timer = null;
    }

    function proxyBaseline(card) {
        const value = card.data || {};
        return value.bot_name || value.linked ? value.proxy || '' : settingsProxy || value.proxy || '';
    }

    function dirty() {
        const telegram = cards.telegram;
        if (!telegram) return false;
        return !!telegram.tokenDraft || (telegram.proxyDraft !== null && telegram.proxyDraft.trim() !== proxyBaseline(telegram).trim());
    }

    function normalize(card, raw) {
        const others = !!card.data?.others;
        if (card.platform === 'telegram') return { ...emptyLink(), others, ...(raw || {}) };
        return { ...emptyWechat(), others, ...(raw || {}) };
    }

    function normalizeRaw(card, raw, patch = {}) {
        if (raw && typeof raw === 'object' && typeof raw.linked === 'boolean') return normalize(card, raw);
        return normalize(card, {
            ...(card.data || {}),
            ...(raw && typeof raw === 'object' ? raw : {}),
            ...patch,
        });
    }

    function stateText(card, state) {
        if (card.platform === 'wechat') {
            return t()['wechatState_' + state] || t().state_off;
        }
        return t()['state_' + state] || t().state_off;
    }

    function stateBadge(card, state) {
        const badge = element('span', stateText(card, state), 'im-state im-state-' + state);
        badge.setAttribute('role', 'status');
        return badge;
    }

    function fact(name, value) {
        const row = element('div', '', 'im-fact');
        row.append(element('dt', name), element('dd'));
        row.lastElementChild.append(value);
        return row;
    }

    function commandsLine() {
        return element('p', t().commands, 'im-commands');
    }

    function callout(text, className) {
        const node = element('p', text, 'im-callout ' + className);
        node.setAttribute('role', 'status');
        return node;
    }

    function telegramPairActive(card) {
        const value = card.data;
        return !!(value?.pairing_link && value.expires > Date.now());
    }

    function cardView(card) {
        const value = card.data;
        if (card.platform === 'telegram') {
            if (value?.linked) return 'connected';
            if (value?.bot_name || card.opened) return 'setup';
            return 'collapsed';
        }
        if (value?.login) return 'login';
        if (value?.linked) return 'connected';
        return 'collapsed';
    }

    function shouldTakeFocus(card) {
        const active = document.activeElement;
        if (!active || active === document.body || active === document.documentElement) return true;
        if (card.root.contains(active)) return true;
        if (main.contains(active)) return false;
        return true;
    }

    function step(number, title, className) {
        const item = element('li', '', 'im-step ' + className);
        const heading = element('h3');
        heading.append(element('span', String(number), 'im-step-number'), document.createTextNode(title));
        item.append(heading);
        return { item, heading };
    }

    function secretField(card) {
        const wrap = element('div', '', 'im-field');
        const name = element('label', t().token);
        name.htmlFor = 'im-token';
        const line = element('div', '', 'im-secret');
        const token = input('password', 'token', card.tokenDraft);
        token.id = 'im-token';
        token.autocomplete = 'off';
        token.spellcheck = false;
        token.autocapitalize = 'none';
        token.dataset.imKey = 'token';
        if (card.tokenVisible) token.type = 'text';
        const eye = button(t().show, () => {
            card.tokenVisible = token.type === 'password';
            token.type = card.tokenVisible ? 'text' : 'password';
            eye.textContent = t()[card.tokenVisible ? 'hide' : 'show'];
            eye.setAttribute('aria-label', eye.textContent);
            token.focus();
        }, 'im-eye');
        eye.dataset.imKey = 'show-token';
        eye.setAttribute('aria-label', eye.textContent);
        line.append(token, eye);
        wrap.append(name, line);
        return { wrap, token, eye };
    }

    function connectForm(card, replacement = false) {
        const form = element('form', '', 'im-token-form');
        form.noValidate = true;
        const { wrap, token } = secretField(card);
        form.append(wrap);
        let proxy = null;
        if (!replacement) {
            proxy = input('text', 'proxy', card.proxyDraft ?? proxyBaseline(card));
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
            if (card.data?.proxy_auth) line.append(element('span', t().savedAuth, 'im-auth-note'));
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
            fillError(error, card.connectError, card.connectError?.code === 'im_webhook' && button(t().disconnectWebhook, () => {
                card.removeWebhook = true;
                submit();
            }));
        }

        token.addEventListener('input', () => {
            card.tokenDraft = token.value;
            card.connectError = null;
            card.removeWebhook = false;
            error.replaceChildren();
        });
        proxy?.addEventListener('input', () => {
            card.proxyDraft = proxy.value;
            card.connectError = null;
            card.removeWebhook = false;
            error.replaceChildren();
        });
        form.onsubmit = event => {
            event.preventDefault();
            submit();
        };
        showConnectError();
        return form;

        async function submit() {
            if (card.submitting) return;
            const session = generation;
            card.tokenDraft = token.value;
            if (proxy) card.proxyDraft = proxy.value;
            const value = token.value.trim();
            if (!value) {
                card.connectError = { code: 'tokenRequired' };
                showConnectError();
                token.focus();
                return;
            }
            card.connectError = null;
            card.submitting = true;
            save.disabled = true;
            try {
                const body = { token: value, proxy: (proxy ? proxy.value : proxyBaseline(card)).trim(), zone: browserZone() };
                if (card.removeWebhook) body.remove_webhook = true;
                const result = await api('/api/agent/im/telegram', 'POST', body);
                if (session !== generation || !main.isConnected) return;
                card.removeWebhook = false;
                card.tokenDraft = '';
                card.tokenVisible = false;
                card.proxyDraft = null;
                card.connectError = null;
                card.submitting = false;
                card.data = normalize(card, result);
                card.opened = true;
                card.render({ focus: result.linked ? 'connected-heading' : 'pairing-heading' });
            } catch (e) {
                if (session !== generation || !main.isConnected) return;
                card.submitting = false;
                card.connectError = e;
                if (e.code !== 'im_webhook') card.removeWebhook = false;
                card.render();
            } finally {
                if (session === generation) card.submitting = false;
            }
        }
    }

    function startCountdown(card, node, expires) {
        stopCountdown(card);
        const update = (first = false) => {
            if ((!first && !node.isConnected) || !path || card.platform !== 'telegram') return stopCountdown(card);
            const ms = expires - Date.now();
            if (ms <= 0) {
                stopCountdown(card);
                if (!first) card.render();
                return;
            }
            node.textContent = t().left(timeLeft(ms));
        };
        update(true);
        card.timer = setInterval(update, 250);
    }

    function appendStateHelp(item, state) {
        if (state === 'offline') item.append(element('p', t().offlineProxy, 'im-note im-state-help'));
        else if (state === 'in_use') item.append(element('p', t().im_in_use, 'im-note im-state-help'));
        else if (state === 'token_invalid') item.append(element('p', t().im_token_invalid, 'im-note im-state-help'));
    }

    function pairingStep(card, pending) {
        const { item, heading } = step(3, t().step3, 'im-step-pair');
        heading.tabIndex = -1;
        heading.dataset.imKey = 'pairing-heading';
        const value = card.data;
        if (!value?.bot_name) {
            item.append(element('p', t().connectFirst, 'im-note'));
            return { item, heading };
        }
        const active = telegramPairActive(card);
        if (active) {
            const raw = value.state && value.state !== 'off' ? value.state : 'pairing';
            item.append(stateBadge(card, raw));
            appendStateHelp(item, raw);
        } else if (value.state && value.state !== 'pairing') {
            item.append(stateBadge(card, value.state));
            appendStateHelp(item, value.state);
        }
        if (!active) {
            const expired = element('p', t().expired, 'im-expired');
            expired.setAttribute('role', 'status');
            item.append(expired);
            const renew = button(t().renew, async control => {
                if (control.disabled) return;
                const session = generation;
                control.disabled = true;
                card.pairingError = null;
                try {
                    const result = await api('/api/agent/im/telegram/code', 'POST', {});
                    if (session !== generation || !main.isConnected) return;
                    card.data = normalize(card, result);
                    card.render({ focus: 'pairing-heading' });
                } catch (e) {
                    if (session !== generation || !main.isConnected) return;
                    control.disabled = false;
                    card.pairingError = e;
                    card.render();
                }
            });
            renew.dataset.imKey = 'renew';
            const error = element('div', '', 'schedule-error');
            error.setAttribute('role', 'alert');
            fillError(error, card.pairingError);
            const actions = element('div', '', 'schedule-actions');
            actions.append(renew);
            item.append(error, actions);
            return { item, heading };
        }
        item.append(element('p', t().pairText));
        const pair = element('div', '', 'im-pairing');
        pair.append(qrCode(value.pairing_link, t().qr));
        const open = element('a', t().openTelegram, 'im-link-button im-open-telegram');
        open.href = value.pairing_link;
        open.target = '_blank';
        open.rel = 'noopener noreferrer';
        open.dataset.imKey = 'open-telegram';
        const remaining = element('span', '', 'im-countdown');
        pair.append(open, remaining);
        item.append(pair);
        pending.countdown = { node: remaining, expires: value.expires };
        return { item, heading };
    }

    function telegramCollapsed(card) {
        const intro = element('p', t().telegramIntro, 'im-card-intro');
        const actions = element('div', '', 'schedule-actions');
        const connect = button(t().connect, () => {
            card.opened = true;
            card.render({ focus: 'setup-heading' });
        }, 'schedule-primary');
        connect.dataset.imKey = 'connect';
        actions.append(connect);
        return [intro, actions];
    }

    function telegramSetup(card, pending) {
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
        second.item.append(element('p', t().step2Text), connectForm(card, false));
        const third = pairingStep(card, pending);
        steps.append(first.item, second.item, third.item);
        return [steps];
    }

    function proxyForm(card) {
        const form = element('form', '', 'im-proxy-form');
        form.noValidate = true;
        const field = element('div', '', 'im-field');
        const name = element('label', t().proxy);
        name.htmlFor = 'im-proxy-edit';
        const line = element('div', '', 'im-proxy-line');
        const proxy = input('text', 'proxy', card.proxyDraft ?? proxyValueForConnected(card));
        proxy.id = 'im-proxy-edit';
        proxy.autocomplete = 'off';
        proxy.spellcheck = false;
        proxy.inputMode = 'url';
        proxy.dataset.imKey = 'proxy-edit';
        line.append(proxy);
        if (card.data.proxy_auth) line.append(element('span', t().savedAuth, 'im-auth-note'));
        field.append(name, line);
        const error = element('div', '', 'schedule-error');
        error.setAttribute('role', 'alert');
        fillError(error, card.proxyError);
        const actions = element('div', '', 'schedule-actions');
        const save = element('button', t().saveProxy, 'schedule-primary');
        save.type = 'submit';
        save.dataset.imKey = 'save-proxy';
        const cancel = button(t().cancel, () => {
            card.proxyDraft = null;
            card.proxyError = null;
            card.editingProxy = false;
            card.render({ focus: 'edit-proxy' });
        });
        cancel.dataset.imKey = 'cancel-proxy';
        actions.append(save, cancel);
        form.append(field, element('p', t().proxyHint, 'im-note'), error, actions);
        proxy.addEventListener('input', () => {
            card.proxyDraft = proxy.value;
            card.proxyError = null;
            error.replaceChildren();
        });
        form.onsubmit = async event => {
            event.preventDefault();
            if (save.disabled) return;
            const session = generation;
            card.proxyDraft = proxy.value;
            save.disabled = true;
            card.proxyError = null;
            try {
                const result = await api('/api/agent/im/telegram', 'PUT', { proxy: proxy.value.trim() });
                if (session !== generation || !main.isConnected) return;
                card.data = normalize(card, result);
                card.proxyDraft = null;
                card.editingProxy = false;
                card.render({ focus: 'edit-proxy' });
            } catch (e) {
                if (session !== generation || !main.isConnected) return;
                card.proxyError = e;
                card.render();
            }
        };
        return form;
    }

    function proxyValueForConnected(card) {
        return card.data?.proxy || '';
    }

    function sharedToggle(card, setting, label) {
        const row = element('div', '', 'im-toggle-row');
        const sending = card.data[setting] !== false;
        const toggle = toggleButton(sending, label, async control => {
            if (control.disabled) return;
            const session = generation;
            control.disabled = true;
            card.actionError = null;
            try {
                const result = await api('/api/agent/im/' + card.platform, 'PUT', { [setting]: !sending });
                if (session !== generation || !main.isConnected) return;
                card.data = normalizeRaw(card, result, { [setting]: !sending });
                card.render();
            } catch (e) {
                if (session !== generation || !main.isConnected) return;
                control.disabled = false;
                card.actionError = e;
                card.render();
            }
        });
        toggle.dataset.imKey = setting;
        row.append(element('span', label), toggle);
        return row;
    }

    function sharedActions(card) {
        const actions = element('div', '', 'schedule-actions im-actions');
        if (card.platform === 'wechat' && card.data.state === 'expired') {
            const rescan = button(t().rescan, control => startWechatLogin(card, control));
            rescan.dataset.imKey = 'rescan-connected';
            actions.append(rescan);
        }
        const test = button(t().test, async control => {
            if (control.disabled) return;
            const session = generation;
            control.disabled = true;
            card.actionError = null;
            card.feedbackKey = null;
            try {
                const result = await api('/api/agent/im/' + card.platform + '/test', 'POST', {});
                if (session !== generation || !main.isConnected) return;
                if (card.platform === 'wechat') card.feedbackKey = 'wechatHanded';
                else card.feedbackKey = result?.queued ? 'sent' : null;
                card.render();
            } catch (e) {
                if (session !== generation || !main.isConnected) return;
                control.disabled = false;
                card.actionError = e;
                card.render();
            }
        });
        test.dataset.imKey = 'test';
        actions.append(test);
        if (card.platform === 'telegram') {
            const edit = button(t().editProxy, () => {
                card.editingProxy = true;
                card.proxyError = null;
                card.render({ focus: 'proxy-edit' });
            });
            edit.dataset.imKey = 'edit-proxy';
            actions.append(edit);
            if (card.data.state === 'offline') actions.append(element('span', t().offlineProxy, 'im-offline-hint'));
        }
        return actions;
    }

    function sharedUnlink(card) {
        const box = element('div', '', 'im-unlink');
        const note = element('span', t().unlinkKeep, 'im-unlink-note');
        const unlink = confirmButton(t().unlink, t().confirmUnlink, async control => {
            if (control.disabled) return;
            const session = generation;
            control.disabled = true;
            card.actionError = null;
            try {
                await api('/api/agent/im/' + card.platform, 'DELETE');
                if (session !== generation || !main.isConnected) return;
                clearCardState(card);
                card.data = normalize(card, null);
                card.opened = false;
                card.render({ focus: card.platform === 'wechat' ? 'wechat-heading' : 'telegram-heading' });
            } catch (e) {
                if (session !== generation || !main.isConnected) return;
                control.disabled = false;
                card.actionError = e;
                card.render();
            }
        }, 'schedule-remove');
        unlink.dataset.imKey = 'unlink';
        box.append(note, unlink);
        return box;
    }

    function connectedContent(card) {
        const value = card.data;
        const nodes = [];
        const facts = element('dl', '', 'im-facts');
        if (card.platform === 'telegram') {
            const bot = element('a', value.bot_name ? '@' + value.bot_name : 'Telegram');
            if (value.bot_name) {
                bot.href = 'https://t.me/' + encodeURIComponent(value.bot_name);
                bot.target = '_blank';
                bot.rel = 'noopener noreferrer';
            }
            facts.append(fact(t().bot, bot), fact(t().account, value.account_name || '—'),
                fact(t().state, stateBadge(card, value.state)),
                fact(t().lastMessage, value.last_message ? dateText(value.last_message) : t().never));
        } else {
            facts.append(fact(t().state, stateBadge(card, value.state)),
                fact(t().lastMessage, value.last_message ? dateText(value.last_message) : t().never));
        }
        nodes.push(facts);
        if (card.platform === 'wechat') {
            if (!value.last_message) nodes.push(callout(t().wechatFirst, 'im-callout-important'));
            if (value.state === 'ok' && !value.can_send && value.last_message) nodes.push(callout(t().wechatWindow, 'im-callout-warn'));
            if (value.waiting > 0) nodes.push(callout(t().wechatWaiting(value.waiting), ''));
            if (value.unconfirmed) nodes.push(callout(t().wechatUnconfirmed, 'im-callout-warn'));
        }
        if (card.platform === 'telegram' && value.state === 'token_invalid') nodes.push(connectForm(card, true));
        nodes.push(commandsLine());
        nodes.push(sharedToggle(card, 'send_schedules', t().sendSchedules), sharedToggle(card, 'send_screens', t().sendScreens));
        if (value.others) {
            nodes.push(sharedToggle(card, 'receive_answers', t().receiveAnswers),
                element('p', t().receiveAnswersNote, 'im-note'));
        }
        const feedback = element('div', card.feedbackKey ? t()[card.feedbackKey] : '', 'im-feedback');
        feedback.setAttribute('role', 'status');
        const error = element('div', '', 'schedule-error');
        error.setAttribute('role', 'alert');
        if (card.platform === 'wechat') {
            const failure = card.actionError || card.connectError;
            if (value.state === 'ok' || failure?.code !== 'im_window') fillError(error, failure, null, 'wechat');
        } else fillError(error, card.actionError);
        nodes.push(feedback, error, sharedActions(card));
        if (card.platform === 'telegram' && card.editingProxy) nodes.push(proxyForm(card));
        nodes.push(sharedUnlink(card));
        return nodes;
    }

    function wechatErrorBox(card) {
        const box = element('div', '', 'schedule-error');
        box.setAttribute('role', 'alert');
        fillError(box, card.connectError || card.actionError, null, 'wechat');
        return box;
    }

    async function startWechatLogin(card, control) {
        if (card.submitting) return;
        const session = generation;
        card.submitting = true;
        if (control) control.disabled = true;
        card.connectError = null;
        card.actionError = null;
        card.digitsError = null;
        card.digitsDraft = '';
        card.feedbackKey = null;
        try {
            const result = await api('/api/agent/im/wechat', 'POST', { zone: browserZone() });
            if (session !== generation || !main.isConnected) return;
            card.submitting = false;
            card.data = normalizeRaw(card, result);
            const view = cardView(card);
            card.render({ focus: view === 'connected' ? 'connected-heading' : view === 'login' ? 'wechat-login-heading' : 'wechat-heading' });
        } catch (e) {
            if (session !== generation || !main.isConnected) return;
            card.submitting = false;
            card.connectError = e;
            card.render();
        }
    }

    function wechatCollapsed(card) {
        const intro = element('p', t().wechatIntro, 'im-card-intro');
        const privacy = element('p', t().wechatPrivacy, 'im-privacy');
        const actions = element('div', '', 'schedule-actions');
        const connect = button(t().connect, control => startWechatLogin(card, control), 'schedule-primary');
        connect.dataset.imKey = 'connect';
        actions.append(connect);
        return [intro, privacy, wechatErrorBox(card), actions];
    }

    function wechatCancelButton(card) {
        const cancel = button(t().cancel, async control => {
            if (control.disabled || card.submitting) return;
            const session = generation;
            card.submitting = true;
            control.disabled = true;
            card.actionError = null;
            card.connectError = null;
            try {
                const result = await api('/api/agent/im/wechat/login', 'DELETE');
                if (session !== generation || !main.isConnected) return;
                card.submitting = false;
                card.data = normalizeRaw(card, result, { login: null });
                clearCardDigits(card);
                const view = cardView(card);
                card.render({ focus: view === 'connected' ? 'connected-heading' : 'wechat-heading' });
            } catch (e) {
                if (session !== generation || !main.isConnected) return;
                card.submitting = false;
                control.disabled = false;
                card.actionError = e;
                card.render();
            } finally {
                if (session === generation) card.submitting = false;
            }
        });
        cancel.dataset.imKey = 'cancel-login';
        return cancel;
    }

    function digitsField(card) {
        const wrap = element('div', '', 'im-digits');
        const prompt = element('p', t().digitsPrompt, 'im-digits-prompt');
        prompt.setAttribute('role', 'status');
        const fieldId = 'im-wechat-digits';
        prompt.id = 'im-wechat-digits-prompt';
        const field = input('text', 'digits', card.digitsDraft);
        field.id = fieldId;
        field.inputMode = 'numeric';
        field.autocomplete = 'one-time-code';
        field.pattern = '[0-9]{4,8}';
        field.minLength = 4;
        field.maxLength = 8;
        field.setAttribute('aria-label', t().digitsLabel);
        field.setAttribute('aria-describedby', prompt.id);
        field.dataset.imKey = 'digits';
        const wrong = element('p', card.data.login?.state === 'wrong_digits' ? t().digitsWrong : '', 'im-digits-wrong');
        wrong.setAttribute('role', 'alert');
        const error = element('div', '', 'schedule-error');
        error.setAttribute('role', 'alert');
        field.addEventListener('input', () => {
            const digits = field.value.replace(/\D/g, '').slice(0, 8);
            if (field.value !== digits) field.value = digits;
            card.digitsDraft = digits;
            card.digitsError = null;
            error.replaceChildren();
            if (wrong.textContent) wrong.textContent = '';
        });
        fillError(error, card.digitsError, null, 'wechat');
        const form = element('form', '', 'im-digits-form');
        form.noValidate = true;
        const send = element('button', t().submitDigits, 'schedule-primary');
        send.type = 'submit';
        send.dataset.imKey = 'send-digits';
        const actions = element('div', '', 'schedule-actions');
        actions.append(send);
        form.append(prompt, field, wrong, error, actions);
        form.onsubmit = async event => {
            event.preventDefault();
            if (card.submitting) return;
            const digits = field.value.trim();
            card.digitsDraft = digits;
            if (!/^\d{4,8}$/.test(digits)) {
                card.digitsError = { code: 'digitsInvalid' };
                card.render();
                return;
            }
            const session = generation;
            card.submitting = true;
            send.disabled = true;
            card.digitsError = null;
            card.actionError = null;
            card.connectError = null;
            try {
                const result = await api('/api/agent/im/wechat/digits', 'POST', { digits });
                if (session !== generation || !main.isConnected) return;
                card.submitting = false;
                card.data = normalizeRaw(card, result);
                const view = cardView(card);
                if (view === 'connected') card.render({ focus: 'connected-heading' });
                else if (view === 'login' && ['digits', 'wrong_digits'].includes(card.data.login?.state)) card.render();
                else card.render({ focus: view === 'login' ? 'wechat-login-heading' : 'wechat-heading' });
            } catch (e) {
                if (session !== generation || !main.isConnected) return;
                card.submitting = false;
                send.disabled = false;
                card.digitsError = e;
                card.render();
            } finally {
                if (session === generation) card.submitting = false;
            }
        };
        wrap.append(form);
        return wrap;
    }

    function wechatLogin(card) {
        const login = card.data.login;
        const nodes = [];
        const heading = element('h3', t().loginHeading, 'im-login-heading');
        heading.tabIndex = -1;
        heading.dataset.imKey = 'wechat-login-heading';
        nodes.push(heading, wechatErrorBox(card), element('div', '', 'im-login-body'));
        const body = nodes.at(-1);
        if (login.state === 'wait') {
            body.append(element('p', t().scanQr));
            const qrWrap = element('div', '', 'im-login-qr');
            qrWrap.append(qrCode(login.qr, t().loginQr));
            body.append(qrWrap);
            const actions = element('div', '', 'schedule-actions');
            actions.append(wechatCancelButton(card));
            body.append(actions);
        } else if (login.state === 'scanned') {
            const scanned = element('p', t().scanned, 'im-login-state');
            scanned.setAttribute('role', 'status');
            body.append(scanned);
            const actions = element('div', '', 'schedule-actions');
            actions.append(wechatCancelButton(card));
            body.append(actions);
        } else if (login.state === 'digits' || login.state === 'wrong_digits') {
            body.append(digitsField(card));
            const actions = element('div', '', 'schedule-actions');
            actions.append(wechatCancelButton(card));
            body.append(actions);
        } else if (login.state === 'expired' || login.state === 'failed') {
            const message = element('p', login.state === 'expired' ? t().loginExpired : t().loginFailed, 'im-login-state');
            message.setAttribute('role', 'status');
            body.append(message);
            const actions = element('div', '', 'schedule-actions');
            const rescan = button(t().rescan, control => startWechatLogin(card, control));
            rescan.dataset.imKey = 'rescan';
            actions.append(rescan, wechatCancelButton(card));
            body.append(actions);
        } else if (login.state === 'linked_other') {
            const message = element('p', t().linkedOther, 'im-login-state im-login-other');
            message.setAttribute('role', 'alert');
            body.append(message);
            const actions = element('div', '', 'schedule-actions');
            actions.append(wechatCancelButton(card));
            body.append(actions);
        } else {
            const message = element('p', t().loginFailed, 'im-login-state');
            message.setAttribute('role', 'status');
            body.append(message);
            const actions = element('div', '', 'schedule-actions');
            const rescan = button(t().rescan, control => startWechatLogin(card, control));
            rescan.dataset.imKey = 'rescan';
            actions.append(rescan, wechatCancelButton(card));
            body.append(actions);
        }
        return nodes;
    }

    function clearCardDigits(card) {
        card.digitsDraft = '';
        card.digitsError = null;
    }

    function clearCardState(card) {
        card.tokenDraft = '';
        card.tokenVisible = false;
        card.proxyDraft = null;
        card.connectError = card.pairingError = card.proxyError = card.actionError = null;
        card.feedbackKey = null;
        card.editingProxy = false;
        card.removeWebhook = false;
        card.submitting = false;
        clearCardDigits(card);
    }

    function makeCard(platform) {
        const card = {
            platform, root: element('section', '', 'im-card'),
            data: null, mounted: false, opened: false,
            tokenDraft: '', proxyDraft: null, tokenVisible: false, digitsDraft: '',
            connectError: null, pairingError: null, proxyError: null, actionError: null, digitsError: null,
            feedbackKey: null, editingProxy: false, submitting: false, removeWebhook: false, timer: null,
        };
        card.root.dataset.imPlatform = platform;
        card.view = () => cardView(card);
        card.apply = (next, options = {}) => {
            const had = !!card.data;
            const before = had ? card.view() : null;
            if (!options.force && had && sameValue(card.data, next)) return false;
            card.data = next;
            const after = card.view();
            let focus = options.focus;
            if (!focus && had && before !== 'connected' && after === 'connected' && shouldTakeFocus(card)) focus = 'connected-heading';
            if (!focus && had && card.platform === 'wechat' && before !== 'login' && after === 'login' && shouldTakeFocus(card)) focus = 'wechat-login-heading';
            card.render({ focus });
            return true;
        };
        card.render = (options = {}) => {
            stopCountdown(card);
            const captured = captureFocus(card.root);
            const heading = element('h2');
            heading.append(document.createTextNode(card.platform === 'wechat' ? t().wechat : t().telegram));
            if (card.platform === 'wechat') heading.append(element('span', t().trial, 'im-trial'));
            heading.tabIndex = -1;
            const view = card.view();
            heading.dataset.imKey = view === 'connected' ? 'connected-heading'
                : card.platform === 'wechat' ? 'wechat-heading' : 'telegram-heading';
            if (view === 'connected') card.root.classList.add('im-connected');
            else card.root.classList.remove('im-connected');
            const pending = {};
            let content;
            if (card.platform === 'telegram') {
                content = view === 'connected' ? connectedContent(card)
                    : view === 'setup' ? telegramSetup(card, pending) : telegramCollapsed(card);
            } else {
                content = view === 'connected' ? connectedContent(card)
                    : view === 'login' ? wechatLogin(card) : wechatCollapsed(card);
            }
            card.root.replaceChildren(heading, ...content);
            if (pending.countdown) startCountdown(card, pending.countdown.node, pending.countdown.expires);
            const requested = options.focus && shouldTakeFocus(card) ? findKey(card.root, options.focus) : null;
            if (requested) {
                requested.focus({ preventScroll: true });
            } else if (captured && !restoreFocus(card.root, captured) && shouldTakeFocus(card)) {
                heading.focus({ preventScroll: true });
            }
        };
        return card;
    }

    const cards = { telegram: makeCard('telegram'), wechat: makeCard('wechat') };

    function buildShell() {
        introNode = element('p', t().intro, 'im-intro');
        cardsNode = element('div', '', 'im-cards');
        cardsNode.append(cards.telegram.root);
        cards.telegram.mounted = true;
        wechatPresent = false;
        main.replaceChildren(introNode, cardsNode);
        main.classList.remove('im-main-setup');
    }

    function setWechatPresent(present) {
        if (present === wechatPresent && cards.wechat.mounted === present) return;
        wechatPresent = present;
        if (present) {
            if (cards.wechat.root.parentNode !== cardsNode) cardsNode.append(cards.wechat.root);
            cards.wechat.mounted = true;
        } else {
            cards.wechat.root.remove();
            cards.wechat.mounted = false;
        }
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
            const fresh = !cardsNode || !main.contains(cardsNode);
            if (fresh) {
                buildShell();
                cards.telegram.data = null;
                cards.wechat.data = null;
            }
            const wechat = result.wechat;
            const others = !!(result.telegram?.linked && wechat?.linked);
            cards.telegram.apply({ ...normalize(cards.telegram, result.telegram), others }, { force: fresh });
            const hasWechat = !!wechat;
            setWechatPresent(hasWechat);
            if (hasWechat) cards.wechat.apply({ ...normalize(cards.wechat, wechat), others }, { force: fresh });
        } catch (e) {
            if (signal.aborted || session !== generation) return;
            stopCountdown(cards.telegram);
            cardsNode = null;
            introNode = null;
            cards.telegram.mounted = false;
            cards.wechat.mounted = false;
            const alert = element('div', '', 'schedule-error');
            alert.setAttribute('role', 'alert');
            alert.append(element('span', errorText(e)));
            const actions = element('div', '', 'schedule-actions');
            actions.append(button(tr('retry'), refresh));
            main.replaceChildren(alert, actions);
        }
    }

    function clearAllDrafts() {
        clearCardState(cards.telegram);
        clearCardState(cards.wechat);
        cards.telegram.opened = false;
        cards.wechat.opened = false;
    }

    function select(next) {
        if (next === path) return;
        generation += 1;
        loading?.abort();
        stopCountdown(cards.telegram);
        stopCountdown(cards.wechat);
        if (!next) {
            clearAllDrafts();
            cards.telegram.data = null;
            cards.wechat.data = null;
        }
        path = next;
        data = next ? data : null;
        entry.setAttribute('aria-current', path ? 'page' : 'false');
        host.hidden = !path;
        if (!path) {
            cardsNode = null;
            introNode = null;
            cards.telegram.mounted = false;
            cards.wechat.mounted = false;
            wechatPresent = false;
            return main.replaceChildren();
        }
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
        if (!path || !cardsNode) return;
        if (introNode) introNode.textContent = t().intro;
        if (cardsNode) {
            if (cards.telegram.mounted) cards.telegram.render();
            if (cards.wechat.mounted) cards.wechat.render();
        }
    });
    return {
        select,
        canLeave: next => path === next || !dirty() || window.confirm(t().discard),
        destroy() {
            generation += 1;
            loading?.abort();
            stopCountdown(cards.telegram);
            stopCountdown(cards.wechat);
            unmessage();
            untranslate();
            window.removeEventListener('beforeunload', protect);
        },
    };
}
