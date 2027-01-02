import chatStyles from './agent-chat.css?inline';
import { getLang, onLangChange } from './lib/i18n.js?v=1';
import { dateText, ruleText, scheduleLabel } from './agent-schedule-text.js';
import { appendLinks, sourceUrl, parseAnswer, renderAnswer, answerCopy, answerLine } from './agent-answer.js';
import { IMAGE_LIMIT, imageFiles, readImage, uploadImage } from './agent-images.js';
import {
    tr, live, ended, asking, questionText, choicesText, stateText, durationText, createEndTimeFormatter, createActivity, pauseText, errorText, commandText,
    recentActions, stepFailure, timingText, fmtNumber, taskError, showSettings,
} from './agent-text.js';

const strings = {
    zh: {
        messages: '对话消息', message: '消息', prompt: '要我在桌面上做什么？', input: '要我做什么？',
        follow: '接着说…', add: '补充或更正，下一步生效', answer: '输入回答，任务会继续',
        other: '另一个对话的任务还没结束。', retry: '再做一次', schedule: '定时再做',
        setup: '还差一步：配置 AI 模型', setupAction: '配置模型',
        examples: {
            screen: ['看看有哪些应用可以使用', '总结当前打开的页面', '找出画面中的日期和金额'],
            list: ['查一下北京明天的天气', '把豆瓣电影 Top250 的前 10 名整理成表格', '查一下故宫有多少年历史'],
        },
        copy: '复制', copied: '已复制', copyFailed: '复制失败，请选中文字复制。',
        table: '表格，可左右滚动',
        otherQuestion: '另一个对话在等你回答。',
        working: name => name ? `正在操作 ${name}` : '正在操作', tidying: '正在收尾', ask: '需要你回答',
        source: '来源：', pages: '看过的网页', morePages: n => `另有 ${n} 个`,
        details: '详情', picture: '放大画面', screen: '模型上次看到的画面', user: '你',
        answerScreen: '给出答案时的画面', enlargeAnswer: label => label + '，放大画面',
        failed: '无法加载对话。', elapsed: time => '已用 ' + time,
        saved: m => m.name ? `已记住：${m.name} = ${m.value}（${m.app_name}）` : `已记下你的习惯：“${m.value}”`,
        updated: m => `已更新：${m.name} = ${m.value}（${m.app_name}），原来是 ${m.previous}`,
        unsaved: m => `没能记住“${m.name || m.value}”：${m.error === 'memory_limit' ? '这个应用已有 50 条记忆'
            : m.error === 'habit_limit' ? '这个应用已有 20 条习惯' : '保存失败'}`,
        created: (what, next) => `已建定时任务：${what}（下次：${next}）`, unscheduled: what => '已撤销定时任务：' + what,
        view: '查看', scheduleChanged: '定时任务已修改、已运行或已删除，无法撤销。请到定时任务列表查看。',
        memories: '应用记忆', undo: '撤销', undone: name => '已撤销：' + name,
        changed: '这条记忆已被修改或删除，无法撤销。', undoFailed: '撤销失败，请重试。',
        offer: m => `要记住吗？${m.name} = ${m.value}（${m.app_name}）`,
        remember: '记住', verify: 'AI 在屏幕上看到的，请核对',
        appGone: '应用已删除，无法记住。', memoryFull: '这个应用已有 50 条记忆，请先删除一条。',
        offerGone: '这条建议已失效。', saveFailed: '保存失败，请重试。',
        attach: '添加图片', attached: '要发送的图片', detach: '移除图片', sentImage: '你发的图片', imageText: '请写一句要对图片做什么。',
    },
    en: {
        messages: 'Messages', message: 'Message', prompt: 'What should I do on the desktop?', input: 'What should I do?',
        follow: 'Continue the conversation…', add: 'Add or correct something…', answer: 'Answer to continue the task',
        other: 'A task in another conversation is still active.', retry: 'Do it again', schedule: 'Schedule this',
        setup: 'One step left: set up an AI model', setupAction: 'Set up model',
        examples: {
            screen: ['Show me which applications are available', 'Summarize the open page', 'Find dates and amounts on the screen'],
            list: ["Look up tomorrow's weather in London", 'Put the first 10 films of the IMDb Top 250 in a table', 'Find the latest VS Code release on GitHub'],
        },
        copy: 'Copy', copied: 'Copied', copyFailed: 'Could not copy. Select the text to copy it.',
        table: 'Table, scrolls sideways',
        otherQuestion: 'Another conversation is waiting for your answer.',
        working: name => name ? `Working in ${name}` : 'Working', tidying: 'Tidying up', ask: 'Your answer is needed',
        source: 'Source: ', pages: 'Pages viewed', morePages: n => `${n} more`,
        details: 'Details', picture: 'Enlarge picture', screen: 'Last picture seen by the model', user: 'You',
        answerScreen: 'Screen when the answer was given', enlargeAnswer: label => label + ', enlarge picture',
        failed: 'Could not load conversation.', elapsed: time => time + ' elapsed',
        saved: m => m.name ? `Remembered: ${m.name} = ${m.value} (${m.app_name})` : `Noted your habit: “${m.value}”`,
        updated: m => `Updated: ${m.name} = ${m.value} (${m.app_name}), previously ${m.previous}`,
        unsaved: m => `Couldn’t remember “${m.name || m.value}”: ${m.error === 'memory_limit' ? 'this app already has 50 memories'
            : m.error === 'habit_limit' ? 'this app already has 20 habits' : 'save failed'}`,
        created: (what, next) => `Scheduled: ${what} (next run: ${next})`, unscheduled: what => 'Schedule undone: ' + what,
        view: 'View', scheduleChanged: 'This schedule was edited, has run or was deleted. Check the scheduled tasks list.',
        memories: 'Application memories', undo: 'Undo', undone: name => 'Undone: ' + name,
        changed: 'This memory was edited or deleted and can’t be undone.', undoFailed: 'Undo failed. Please try again.',
        offer: m => `Remember this? ${m.name} = ${m.value} (${m.app_name})`,
        remember: 'Remember', verify: 'The AI saw this on screen. Please check it.',
        appGone: 'This app was deleted.', memoryFull: 'This app already has 50 memories. Delete one first.',
        offerGone: 'This suggestion is no longer available.', saveFailed: 'Save failed. Please try again.',
        attach: 'Add pictures', attached: 'Pictures to send', detach: 'Remove picture', sentImage: 'Picture you sent', imageText: 'Say what to do with the picture.',
    },
};
const t = () => strings[getLang()];
const hasResult = task => task?.tidying || ended(task);
const illustrated = task => task?.state !== 'stopped' && (task?.tidying || task?.state === 'done') && task.placements?.length;
const answerText = task => hasResult(task) ? task.summary : null;
const hasAnswer = task => answerText(task) || illustrated(task);

function node(tag, className, text) {
    const element = document.createElement(tag);
    element.className = className;
    if (text) element.textContent = text;
    return element;
}

function button(className, label, action) {
    const element = node('button', className, label);
    element.type = 'button';
    element.onclick = action;
    return element;
}

function message(className, text) {
    const body = node('div', className);
    appendLinks(body, text);
    return body;
}

function watchTable(box) {
    function edges() {
        box.classList.toggle('chat-left', box.scrollLeft > 0);
        box.classList.toggle('chat-right', box.scrollLeft + box.clientWidth < box.scrollWidth - .5);
    }
    box.onscroll = edges;
    const observer = new ResizeObserver(() => {
        if (box.scrollWidth > box.clientWidth) {
            box.tabIndex = 0;
            box.setAttribute('role', 'region');
            box.setAttribute('aria-label', t().table);
        } else {
            box.removeAttribute('tabindex');
            box.removeAttribute('role');
            box.removeAttribute('aria-label');
        }
        edges();
    });
    observer.observe(box);
    observer.observe(box.firstElementChild);
}

function renderSteps(list, task) {
    list.replaceChildren();
    if (!task.steps?.length) return list.append(tr('noSteps'));
    for (const step of task.steps) {
        const row = node('li', '', commandText(step.kind, step.text, step.site));
        row.value = step.number;
        const failure = stepFailure(step);
        if (failure) row.append(node('span', 'chat-bad', ' · ' + failure));
        list.append(row);
    }
}

function sourceLink(title, address) {
    const url = sourceUrl(address);
    if (!url) return document.createTextNode(title);
    const link = node('a', 'chat-source');
    link.href = url.href;
    link.target = '_blank';
    link.rel = 'noopener noreferrer';
    link.append(node('bdi', '', title), node('bdi', '', url.hostname));
    return link;
}

function renderPages(section, { pages, links }) {
    const heading = node('strong', '', t().pages);
    if (pages.length > 4) heading.append(node('span', '', ' · ' + t().morePages(pages.length - 4)));
    const list = node('ul', '');
    for (const title of pages.slice(-4)) {
        const item = node('li', '');
        item.append(sourceLink(title, links?.pages?.[title]));
        item.dir = 'auto';
        item.title = title;
        list.append(item);
    }
    section.replaceChildren(heading, list);
}

function renderRecent(list, task) {
    list.replaceChildren(...recentActions(task).map(({ text, pending, failure, count }) => {
        const row = node('li', '');
        const mark = node('span', pending ? 'chat-pending' : failure ? 'chat-bad' : 'chat-ok', pending ? '…' : failure ? '✕' : '✓');
        mark.setAttribute('aria-hidden', 'true');
        row.title = count > 1 ? `${text} ×${count}` : text;
        row.append(mark, row.title);
        return row;
    }));
}

function metrics(task) {
    const { input, cached_input, output } = task.usage || {};
    const tokens = [input, cached_input, output].some(Number.isFinite)
        ? tr('tokens')(fmtNumber(input), fmtNumber(cached_input), fmtNumber(output)) : '';
    const timing = timingText(task.last_round);
    return [tokens, timing && tr('pair')(tr('timingTitle'), timing)].filter(Boolean).join('\n');
}

function createPicture(root) {
    const dialog = node('dialog', 'chat-zoom');
    const full = node('img', ''), thumbnail = node('img', '');
    const close = button('chat-close', '×', () => dialog.close());
    const shot = button('chat-shot', '', () => {
        shot.focus({ preventScroll: true });
        dialog.showModal();
    });
    const caption = node('span', 'chat-caption');
    shot.append(thumbnail, caption);
    shot.hidden = true;
    dialog.append(close, full);
    dialog.onclick = event => { if (event.target === dialog) dialog.close(); };
    root.append(dialog);
    let id, wanted, loaded, timer, url, request, enlarged;
    dialog.onclose = () => {
        if (!enlarged) return;
        dialog.replaceChildren(close, full);
        dialog.setAttribute('aria-label', full.alt);
        enlarged = null;
    };
    let last = -Infinity;

    function clear() {
        clearTimeout(timer);
        timer = null;
        request?.controller.abort();
        request = null;
        if (!enlarged) dialog.close();
        shot.hidden = true;
        shot.remove();
        thumbnail.removeAttribute('src');
        full.removeAttribute('src');
        if (url) URL.revokeObjectURL(url);
        url = loaded = wanted = null;
    }

    function schedule() {
        if (timer || request || !shot.isConnected || !wanted || loaded === wanted) return;
        timer = setTimeout(load, Math.ceil(Math.max(0, last + 1000 - performance.now())));
    }

    async function load() {
        timer = null;
        if (!shot.isConnected || loaded === wanted) return;
        last = performance.now();
        const number = wanted;
        const controller = new AbortController();
        const { signal } = controller;
        request = { number, controller };
        try {
            const response = await fetch('/api/agent/picture', { cache: 'no-store', signal });
            if (!response.ok) return;
            const blob = await response.blob();
            if (signal.aborted) return;
            if (url) URL.revokeObjectURL(url);
            url = URL.createObjectURL(blob);
            thumbnail.src = full.src = url;
            await Promise.all([thumbnail.decode(), full.decode()]);
            if (signal.aborted) return;
            loaded = number;
            shot.hidden = false;
        } catch {
            // A lost connection will be reconciled by the next snapshot.
        } finally {
            if (!signal.aborted) {
                request = null;
                if (wanted !== number) schedule();
            }
        }
    }

    return {
        enlarge(trigger, img) {
            trigger.focus({ preventScroll: true });
            enlarged = trigger;
            const detail = node('img', '');
            detail.alt = img.alt;
            detail.src = img.src;
            // At most two screen pixels for one of the picture, but no smaller than in the chat.
            const width = Math.max(img.clientWidth, 2 * img.naturalWidth / devicePixelRatio);
            detail.style.maxWidth = `min(98vw, ${width}px)`;
            dialog.replaceChildren(close, detail);
            dialog.setAttribute('aria-label', img.alt);
            close.setAttribute('aria-label', tr('close'));
            close.title = tr('close');
            dialog.showModal();
        },
        show(task, card) {
            if (enlarged && !enlarged.getClientRects().length) dialog.close();
            const answer = task?.tidying || task?.state === 'done';
            // The answer can precede both the displayed and the in-flight cleanup picture.
            const stale = answer && [loaded, request?.number].some(n => n && n !== task.picture);
            if (task?.id !== id || !task?.picture || stale) {
                clear();
                id = task?.id;
            }
            if (!card || !task?.picture) {
                if (!enlarged) dialog.close();
                shot.remove();
                return;
            }
            const label = answer ? t().answerScreen : t().screen;
            caption.hidden = !answer;
            caption.textContent = answer ? label : '';
            shot.setAttribute('aria-label', answer ? t().enlargeAnswer(label) : t().picture);
            if (!enlarged) dialog.setAttribute('aria-label', label);
            close.setAttribute('aria-label', tr('close'));
            close.title = tr('close');
            thumbnail.alt = full.alt = label;
            if (shot.parentElement !== card) card.append(shot);
            wanted = task.picture;
            schedule();
        },
        destroy() { dialog.close(); clear(); },
    };
}

function renderPictures(parent, numbers, card, picture) {
    const { id, pictures } = card.task;
    if (!Number.isSafeInteger(id) || id < 1) return;
    const grid = node('div', 'chat-pictures');
    for (const n of numbers) {
        const info = pictures?.find(p => p.number === n);
        if (!info || !Number.isInteger(n) || n < 1 || n > 12) continue;
        const figure = node('figure', '');
        const img = node('img', '');
        img.alt = info.caption;
        img.loading = 'lazy';
        img.width = info.width;
        img.height = info.height;
        const enlarge = button('chat-enlarge', '', () => picture.enlarge(enlarge, img));
        enlarge.setAttribute('aria-label', t().enlargeAnswer(info.caption));
        enlarge.append(img);
        enlarge.style.setProperty('--own-width', info.width + 'px');
        const caption = node('figcaption', '', info.caption);
        figure.append(enlarge, caption);
        if (info.page) {
            const source = node('div', 'chat-origin');
            card.sources.push(() => source.replaceChildren(t().source, sourceLink(info.page, card.task.links?.pictures?.[n])));
            figure.append(source);
        }
        img.onerror = () => figure.replaceChildren(caption);
        img.src = `/api/agent/picture/${id}/${n}`;
        grid.append(figure);
    }
    if (grid.childElementCount) parent.append(grid);
}

// The user's own pictures: `at` is 0 for the request and n for the nth correction.
function said(task, text, at, picture) {
    const body = message('chat-said', text);
    const images = (task.images || []).filter(image => image.at === at && !image.earlier);
    if (images.length) {
        const row = node('div', 'chat-images');
        for (const { number, width, height } of images) {
            const img = node('img', '');
            img.alt = t().sentImage;
            img.width = width;
            img.height = height;
            const enlarge = button('chat-enlarge', '', () => picture.enlarge(enlarge, img));
            enlarge.setAttribute('aria-label', t().enlargeAnswer(t().sentImage));
            enlarge.append(img);
            img.onerror = () => enlarge.remove();
            img.src = `/api/agent/picture/${task.id}/${number}`;
            row.append(enlarge);
        }
        body.prepend(row);
    }
    return body;
}

export function createAgentChat(host, { client, onSelect, onMissing, onSchedule, onTarget = () => {}, desktop, screenLink } = {}) {
    // The desktop loads its entry module directly, without a stylesheet link.
    if (!document.getElementById('ivnc-chat-styles')) {
        const style = document.createElement('style');
        style.id = 'ivnc-chat-styles';
        style.textContent = chatStyles;
        document.head.append(style);
    }
    const root = node('div', 'agent-chat allow-native-input');
    const scroll = node('div', 'chat-scroll'), flow = node('div', 'chat-flow');
    scroll.setAttribute('role', 'region');
    scroll.tabIndex = 0;
    scroll.append(flow);
    const form = node('form', 'chat-compose');
    const status = node('div', 'chat-notice'), error = node('div', 'chat-error');
    status.setAttribute('role', 'status');
    error.setAttribute('role', 'alert');
    const liveRegion = node('div', 'chat-live');
    liveRegion.setAttribute('aria-live', 'polite');
    liveRegion.setAttribute('aria-atomic', 'true');
    const settings = desktop ? button('chat-settings', '', desktop.openSettings) : node('a', 'chat-settings');
    if (!desktop) {
        settings.href = '/console#agent';
        settings.target = '_blank';
        settings.rel = 'noopener noreferrer';
    }
    const setupComposer = node('div', 'chat-setup-composer');
    setupComposer.hidden = true;
    const box = node('div', 'chat-box'), input = node('textarea', 'chat-input');
    input.autocomplete = 'off';
    input.rows = 1;
    const send = node('button', 'chat-send');
    send.type = 'submit';
    const chosen = node('div', 'chat-images chat-chosen');
    chosen.setAttribute('role', 'group');
    chosen.hidden = true;
    const files = node('input', '');
    files.type = 'file';
    files.accept = 'image/*';
    files.multiple = true;
    files.hidden = true;
    const attach = button('chat-attach', '', () => files.click());
    attach.innerHTML = '<svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="4" width="18" height="16" rx="2.5"/><circle cx="8.5" cy="9.5" r="1.7"/><path d="M4 18l5.5-5.5 3.5 3.5 2.5-2.5L21 19"/></svg>';
    box.append(chosen, files, attach, input, send);
    const blocked = node('div', 'chat-blocked');
    const other = node('span', '');
    const view = button('chat-view', '', () => onSelect(current.conversation));
    const halt = button('chat-stop', '', () => control('stop'));
    blocked.append(other, view, halt);
    form.append(error, blocked, setupComposer, box);
    const targetLine = node('div', 'chat-target');
    const showApp = button('chat-show-app', '', () => desktop.activateTarget(current.target));
    if (desktop) form.insertBefore(targetLine, box);
    const shortcuts = node('div', 'chat-shortcuts');
    shortcuts.hidden = true;
    root.append(status, shortcuts, scroll, form, liveRegion);
    host.append(root);
    const picture = createPicture(root);
    const progress = desktop?.progress || createActivity(client, refreshActivity);
    const drafts = new Map(), cards = new Map(), images = new Map();
    const entryActions = new Map();
    let selected, tasks = [], current, received, connected = false, configured = false;
    let sending = false, answered = false, composing = false, destroyed = false, ready = false;
    let loading, copyTimer, copied, announced = '', examples, sticky = true;
    const own = () => live(current) && current.conversation === selected;
    const busy = () => live(current) && current.conversation !== selected;

    function resize() {
        input.style.height = 'auto';
        input.style.height = input.scrollHeight + 'px';
    }

    function fill(text) {
        input.value = text;
        resize();
        input.focus();
    }

    function renderImages() {
        const list = images.get(selected) || [];
        chosen.hidden = !list.length;
        chosen.replaceChildren(...list.map(image => {
            const item = node('div', 'chat-chosen-image');
            const img = node('img', '');
            img.alt = t().sentImage;
            img.src = image.url;
            const enlarge = button('chat-enlarge', '', () => picture.enlarge(enlarge, img));
            enlarge.setAttribute('aria-label', t().enlargeAnswer(t().attached));
            enlarge.append(img);
            const remove = button('chat-detach', '×', () => {
                dropImages(selected, [image]);
                input.focus();
            });
            remove.title = t().detach;
            remove.setAttribute('aria-label', t().detach);
            item.append(enlarge, remove);
            return item;
        }));
    }

    function dropImages(id, gone) {
        const left = (images.get(id) || []).filter(image => !gone.includes(image));
        if (left.length) images.set(id, left);
        else images.delete(id);
        for (const { url } of gone) URL.revokeObjectURL(url);
        if (id === selected) renderImages();
    }

    async function addImages(added) {
        const id = selected;
        error.textContent = '';
        for (const file of added) {
            try {
                const image = (images.get(id) || []).length < IMAGE_LIMIT && await readImage(file);
                if (destroyed) return;
                const list = images.get(id) || [];
                if (!image || list.length >= IMAGE_LIMIT) throw { code: 'image_limit' };
                images.set(id, [...list, image]);
            } catch (e) {
                if (selected === id) error.textContent = errorText(e);
            }
            if (selected === id) renderImages();
        }
        if (selected === id && !destroyed) input.focus();
    }

    async function control(action) {
        error.textContent = '';
        const id = current?.id;
        try {
            await client[action]();
            if (action === 'resume') desktop?.instructed(id);
        }
        catch (e) { error.textContent = errorText(e); }
    }

    function pauseOrResume() {
        if (asking(current)) input.focus();
        else control(current.state === 'paused' ? 'resume' : 'pause');
    }

    function updateSettingsAction(pause, task) {
        let action = pause.parentElement.querySelector('.chat-open-settings');
        if (!showSettings(task)) return action?.remove();
        if (!action) {
            action = desktop ? button('', '', desktop.openSettings) : settings.cloneNode();
            action.className = 'chat-open-settings';
            action.hidden = false;
            pause.after(action);
        }
        action.textContent = tr('openSettings');
    }

    const quickPause = button('chat-pause', '', pauseOrResume);
    const quickStop = button('chat-stop', '', () => control('stop'));
    shortcuts.append(quickPause, quickStop);
    let observed;
    const controls = new IntersectionObserver(entries => {
        for (const entry of entries) {
            if (entry.target === observed) shortcuts.hidden = entry.intersectionRatio >= .95;
        }
    }, { root: scroll, threshold: .95 });

    function watchControls(card) {
        shortcuts.classList.toggle('chat-tidying', !!card?.task.tidying);
        if (observed !== card?.actions) {
            controls.disconnect();
            shortcuts.hidden = true;
            observed = card?.actions;
            if (observed) controls.observe(observed);
        }
        updateSettingsAction(quickPause, card?.task);
        if (card) {
            quickPause.textContent = card.pause.textContent;
            quickStop.textContent = tr('stop');
            quickPause.disabled = quickStop.disabled = !connected;
        }
    }

    function quickReply(key) {
        if (key === 'screenReply' ? current?.permission_click : !current?.permission_click) return;
        return submit(tr(key));
    }

    async function choose(choice) {
        const pressed = document.activeElement;
        await submit(choice);
        // Keep the place of keyboard users when the pressed button goes away.
        if (destroyed || ![pressed, document.body].includes(document.activeElement)) return;
        if (pressed.isConnected && !pressed.disabled) return pressed.focus();
        pressed.blur();
        focusNewInput();
    }

    // A stop reply only acknowledges the command. The task update confirms
    // that the answer is in the conversation and another start can succeed.
    async function finishTidying(id) {
        let timer, unsubscribe;
        try {
            await new Promise((resolve, reject) => {
                timer = setTimeout(() => reject({ code: 'task_running' }), 10000);
                unsubscribe = client.onState(({ task, connected }) => {
                    if (!connected) reject({ code: 'disconnected' });
                    else if (task?.id !== id || ended(task)) resolve();
                });
                client.stop().catch(e => {
                    if (e.code !== 'task_ended') reject(e);
                });
            });
        } finally {
            clearTimeout(timer);
            unsubscribe();
        }
    }

    async function submit(quick) {
        if (!connected || sending || !configured || destroyed) return;
        if (quick ? !asking(current) || answered : busy() || composing) return;
        const draft = quick ? null : input.value;
        const text = quick || draft.trim();
        const sent = quick ? [] : images.get(selected) || [];
        if (!text) {
            if (sent.length) error.textContent = t().imageText;
            return;
        }
        const id = quick ? current.conversation : selected;
        const follow = own() && current.tidying;
        const adding = !!quick || (own() && !follow);
        sending = true;
        error.textContent = '';
        renderInput();
        try {
            const ids = sent.length ? await Promise.all(sent.map(uploadImage)) : undefined;
            if (destroyed) return;
            if (follow) {
                await finishTidying(current.id);
                if (destroyed) return;
            }
            const info = adding ? null : desktop?.getTarget();
            const task = current, taskId = task?.id;
            const fromList = info && id && !info.target ? true : undefined;
            const reply = adding ? await client.say(text, ids) : await client.start(text, info?.target, id ?? undefined, fromList, ids);
            if (destroyed) return;
            dropImages(id, sent);
            // The reply can precede the update that removes the question.
            if (task === current && asking(task)) answered = true;
            if (adding) desktop?.instructed(taskId);
            else desktop?.started(taskId, text, info);
            if (selected !== id) {
                if (drafts.get(id) === draft) drafts.delete(id);
                return;
            }
            if (input.value === draft) input.value = '';
            sticky = true;
            if (!adding && !id) onSelect(reply.conversation);
            resize();
            if (!adding) desktop?.fold();
        } catch (e) {
            if (destroyed) return;
            if (quick && selected === undefined) desktop?.answerFailed(e);
            else if (selected === id) error.textContent = errorText(e);
        } finally {
            sending = false;
            if (!destroyed) renderInput();
        }
    }

    form.onsubmit = event => { event.preventDefault(); submit(); };
    input.addEventListener('compositionstart', () => { composing = true; });
    input.addEventListener('compositionend', () => { composing = false; });
    input.onkeydown = event => {
        if (event.key === 'Enter' && !event.shiftKey && !composing && !event.isComposing && event.keyCode !== 229) {
            event.preventDefault();
            if (!event.repeat) submit();
        }
    };
    input.oninput = resize;
    files.onchange = () => {
        addImages([...files.files]);
        files.value = '';
    };
    input.onpaste = event => {
        const pasted = imageFiles(event.clipboardData);
        // Copied table cells and formatted text bring a picture of themselves.
        if (!pasted.length || event.clipboardData.types.includes('text/plain')) return;
        event.preventDefault();
        addImages(pasted);
    };
    root.ondragover = event => {
        if (!event.dataTransfer?.types.includes('Files')) return;
        event.preventDefault();
        event.dataTransfer.dropEffect = box.hidden ? 'none' : 'copy';
    };
    root.ondrop = event => {
        if (!event.dataTransfer?.types.includes('Files')) return;
        event.preventDefault();
        const dropped = imageFiles(event.dataTransfer);
        if (!box.hidden && dropped.length) addImages(dropped);
    };

    function renderInput() {
        const wasHidden = box.hidden;
        box.hidden = !configured || busy();
        const adding = own() && !current.tidying;
        targetLine.hidden = box.hidden || adding;
        if (wasHidden && !box.hidden) resize();
        const composeSetup = ready && !configured && selected != null && !busy();
        setupComposer.hidden = !composeSetup;
        if (composeSetup && settings.parentElement !== setupComposer) setupComposer.append(settings);
        blocked.hidden = !busy();
        other.textContent = asking(current) ? t().otherQuestion : t().other;
        halt.disabled = send.disabled = !connected || sending;
        const disabled = send.disabled || !configured || answered;
        const card = cards.get(current?.id);
        if (card) {
            card.screen.disabled = disabled || !own();
            for (const choice of card.choices || []) choice.disabled = card.screen.disabled;
        }
        if (screenLink) {
            if (!card || !own() || !asking(current) || answered) screenLink.remove();
            else if (screenLink.parentElement !== card.answer) card.answer.append(screenLink);
        }
        desktop?.setScreenDisabled(disabled);
        input.placeholder = adding ? (asking(current) ? t().answer : t().add) : selected ? t().follow : t().input;
        send.textContent = tr(sending ? 'sending' : 'send');
        if (examples) {
            examples.group.hidden = busy();
            for (const item of examples.group.querySelectorAll('button')) item.disabled = send.disabled;
        }
    }

    async function copy(text, button) {
        try {
            if (navigator.clipboard?.writeText) await navigator.clipboard.writeText(text);
            else {
                const source = node('textarea', 'chat-live');
                source.value = text;
                root.append(source);
                source.select();
                const ok = document.execCommand('copy');
                source.remove();
                if (!ok) throw Error();
                button.focus();
            }
            if (destroyed) return;
            if (copied) copied.textContent = t().copy;
            copied = button;
            button.textContent = t().copied;
            clearTimeout(copyTimer);
            copyTimer = setTimeout(() => { button.textContent = t().copy; }, 1800);
        } catch {
            error.textContent = t().copyFailed;
        }
    }

    async function changeEntry(task, entry, key, action, collection) {
        if (entryActions.get(key)?.pending) return;
        entryActions.set(key, { pending: true });
        cards.get(task)?.updateEntries();
        try {
            const path = `/api/agent/tasks/${task}/${collection}/${encodeURIComponent(entry)}/${action}`;
            const response = await fetch(path, { method: 'POST', signal: AbortSignal.timeout(10000) });
            const { code, memory } = await response.json();
            if (response.ok) {
                entryActions.set(key, action === 'save' ? { memory } : { undone: true });
            } else if (collection === 'schedules') {
                const changed = ['schedule_changed', 'schedule_unknown', 'task_not_found'].includes(code);
                entryActions.set(key, { error: changed ? 'scheduleChanged' : 'undoFailed' });
            } else if (action === 'save') {
                const error = code === 'app_not_found' ? 'appGone' : code === 'memory_limit' ? 'memoryFull'
                    : code === 'memory_missing' || code === 'task_not_found' ? 'offerGone' : 'saveFailed';
                entryActions.set(key, { error });
            } else {
                entryActions.set(key, { error: code === 'memory_changed' || code === 'memory_missing' ? 'changed' : 'undoFailed' });
            }
        } catch {
            entryActions.set(key, { error: action === 'save' ? 'saveFailed' : 'undoFailed' });
        }
        cards.get(task)?.updateEntries();
    }

    function scheduleLink(id, text, className) {
        const link = node('a', className, text);
        link.href = '/ai#schedules/' + encodeURIComponent(id);
        if (desktop) {
            link.target = '_blank';
            link.rel = 'noopener noreferrer';
        }
        return link;
    }

    function makeCard(task) {
        const article = node('article', 'chat-task');
        const request = said(task, task.request, 0, picture);
        request.setAttribute('aria-label', t().user);
        const additions = node('div', 'chat-additions');
        const answer = node('div', 'chat-answer');
        const memories = node('div', 'chat-memories');
        memories.setAttribute('role', 'log');
        memories.setAttribute('aria-label', t().memories);
        const rows = new Map();
        const pages = node('div', 'chat-pages');
        const body = node('section', 'chat-card');
        const info = node('div', 'chat-info'), heading = node('h2', 'chat-state');
        const recent = node('ol', 'chat-recent');
        recent.setAttribute('role', 'list');
        recent.setAttribute('aria-label', tr('recent'));
        const activity = node('div', 'chat-activity'), time = node('div', 'chat-time');
        const stamp = document.createElement('time'), elapsed = node('span', '');
        time.append(elapsed);
        const detail = node('div', 'chat-service-message');
        const actions = node('div', 'chat-actions');
        const pause = button('chat-pause', '', pauseOrResume);
        const screen = button('chat-screen-done', tr('screenDone'), () => quickReply('screenReply'));
        screen.onmousedown = event => { if (document.activeElement === input) event.preventDefault(); };
        const stop = button('chat-stop', tr('stop'), () => control('stop'));
        const again = button('chat-again', t().retry, () => fill(task.request));
        const schedule = onSchedule && !task.schedule && button('chat-schedule', t().schedule, () => onSchedule(card.task));
        if (task.schedule) {
            info.append(scheduleLink(task.schedule.id, scheduleLabel() + ' · ' + ruleText(task.schedule.rule), 'chat-scheduled'));
        }
        if (task.assistant) info.append(node('span', 'chat-scheduled', tr('fromAssistant')(task.assistant.name)));
        if (task.im === 'telegram') info.append(node('span', 'chat-scheduled', tr('fromTelegram')));
        if (task.im === 'wechat') info.append(node('span', 'chat-scheduled chat-scheduled-wechat', tr('fromWechat')));
        const copyAnswer = button('chat-copy', t().copy, () => copy(answerCopy(card.blocks, n => {
            const info = card.task.pictures?.find(p => p.number === n);
            const address = sourceUrl(card.task.links?.pictures?.[n]);
            return info ? [info.caption, address?.href].filter(Boolean).join(' ') : '';
        }, card.task.links?.numbered), copyAnswer));
        // Copy stays in place when the buttons before it change at the end.
        actions.append(pause, screen, stop, again, copyAnswer);
        if (schedule) again.after(schedule);
        info.append(heading, activity, detail, time, actions);
        body.append(info);
        const meta = node('div', 'chat-meta');
        const steps = node('details', 'chat-steps'), list = node('ol', '');
        steps.append(node('summary', '', tr('stepsTitle')), list);
        const details = node('details', 'chat-details'), stats = node('div', '');
        details.append(node('summary', '', t().details), stats);
        meta.append(steps, details);
        article.append(request, additions, answer, body, meta, memories);
        flow.append(article);
        const card = { article, answer, body, activity, stamp, elapsed, actions, pause, screen, stop, task: null };
        card.updateEntries = () => {
            const { id, memories: entries = [], memory_offer: offer, schedules = [] } = card.task;
            const names = [entries.length || offer ? t().memories : '', schedules.length ? scheduleLabel() : ''].filter(Boolean);
            const name = names.join(' · ') || t().memories;
            if (memories.getAttribute('aria-label') !== name) memories.setAttribute('aria-label', name);
            const keys = new Set();
            const display = (m, key, scheduled = false) => {
                keys.add(key);
                const status = entryActions.get(key);
                const pendingOffer = m === offer;
                const undone = m.undone || status?.undone;
                const what = scheduled && ruleText(m.rule) + ' · ' + m.text;
                const text = scheduled ? (undone ? t().unscheduled(what) : t().created(what, dateText(m.next_run, m.zone)))
                    : pendingOffer ? t().offer(m) : undone ? t().undone(m.name || m.value)
                    : m.error ? t().unsaved(m) : m.previous ? t().updated(m) : t().saved(m);
                if (!rows.has(key)) {
                    const row = node('div', 'chat-memory'), label = node('span', '', text), error = node('span', 'chat-bad');
                    const action = pendingOffer ? 'save' : 'undo';
                    const control = button('chat-' + action, pendingOffer ? t().remember : t().undo,
                        () => changeEntry(id, m.id, key, action, scheduled ? 'schedules' : 'memories'));
                    const link = scheduled && scheduleLink(m.id, t().view, 'chat-view-schedule');
                    if (scheduled) row.classList.add('chat-created');
                    row.append(label);
                    if (!m.error && !undone) row.append(control);
                    if (link && !undone) row.append(link);
                    if (pendingOffer) row.append(node('small', '', t().verify));
                    row.append(error);
                    rows.set(key, { row, label, control, link, error });
                }
                const { row, label, control, link, error } = rows.get(key);
                if (label.textContent !== text) label.textContent = text;
                if (undone) {
                    control.remove();
                    if (link) link.remove();
                }
                control.disabled = status?.pending || ['changed', 'scheduleChanged'].includes(status?.error);
                const reason = !undone && status?.error ? t()[status.error] : '';
                if (error.textContent !== reason) error.textContent = reason;
                if (!row.parentNode) memories.append(row);
            };
            const saved = m => display(m, JSON.stringify(m.id ? [id, m.id, m.updated] : [id, m.app, m.name, m.value, m.error]));
            schedules.forEach(s => display(s, JSON.stringify([id, 'schedule', s.id]), true));
            entries.forEach(saved);
            if (offer && !offer.accepted && card.task.state !== 'stopped' && hasAnswer(card.task)) {
                const key = JSON.stringify([id, offer.id]);
                const accepted = entryActions.get(key)?.memory;
                if (accepted) saved(accepted);
                else display(offer, key);
            }
            for (const [key, { row }] of rows) {
                if (keys.has(key)) continue;
                row.remove();
                rows.delete(key);
            }
        };
        steps.ontoggle = () => { if (steps.open) renderSteps(list, card.task); };
        card.update = next => {
            const previous = card.task;
            card.task = next;
            if (next.schedules || previous?.schedules || next.memories || previous?.memories
                || next.memory_offer || previous?.memory_offer) card.updateEntries();
            const done = ended(next), question = asking(next);
            article.dataset.state = next.state;
            article.classList.toggle('chat-result', !!hasResult(next));
            article.classList.toggle('chat-tidying', !!next.tidying);
            if (next.corrections?.length !== previous?.corrections?.length) {
                const questions = new Map((next.answered || []).map(([text, at]) => [at, text]));
                additions.replaceChildren(...(next.corrections || []).flatMap((text, i) => [
                    ...(questions.has(i) ? [message('chat-asked', questions.get(i))] : []), said(next, text, i + 1, picture)]));
            }
            const media = illustrated(next) ? JSON.stringify([next.pictures, next.placements]) : undefined;
            const changed = answerText(previous) !== answerText(next) || card.media !== media
                || JSON.stringify(previous?.links?.numbered) !== JSON.stringify(next.links?.numbered)
                || asking(previous) !== question || (question && (previous.question !== next.question
                    || previous.permission_click !== next.permission_click
                    || JSON.stringify(previous.choices) !== JSON.stringify(next.choices)));
            const linked = JSON.stringify(previous?.links) !== JSON.stringify(next.links);
            if (changed) {
                card.media = media;
                card.sources = [];
                answer.replaceChildren();
                card.choices = null;
                if (question) {
                    answer.append(node('strong', '', t().ask));
                    if (next.permission_click) {
                        const choices = node('div', 'chat-actions');
                        card.choices = ['yes', 'no'].map(key => button('', tr(key), () => quickReply(key)));
                        choices.append(...card.choices);
                        answer.append(node('div', 'chat-text', questionText(next)), choices);
                    } else answer.append(message('chat-text', next.question || ''));
                    if (!next.permission_click && next.choices?.length) {
                        const choices = node('div', 'chat-choices');
                        choices.setAttribute('role', 'group');
                        choices.setAttribute('aria-label', next.question);
                        card.choices = next.choices.map(choice => button('', choice, () => choose(choice)));
                        card.choices[0].append(' ', node('small', '', tr('recommended')));
                        choices.append(...card.choices);
                        answer.append(choices);
                    }
                } else if (hasAnswer(next)) {
                    card.blocks = parseAnswer(next.summary, media ? next.placements : []);
                    const text = node('div', 'chat-text');
                    renderAnswer(text, card.blocks, (parent, numbers) => renderPictures(parent, numbers, card, picture), next.links?.numbered);
                    answer.append(text);
                    for (const box of text.querySelectorAll('.chat-table')) watchTable(box);
                }
                answer.classList.toggle('chat-question', !!question);
            }
            if (changed || linked) card.sources?.forEach(update => update());
            if (hasAnswer(next) && (next.tidying || next.state === 'done') && next.pages?.length) {
                if (!pages.parentElement || linked || JSON.stringify(previous.pages) !== JSON.stringify(next.pages)) {
                    renderPages(pages, next);
                    body.before(pages);
                }
            } else pages.remove();
            const name = next.target?.name || (next.target?.desktop && desktop?.taskName());
            const label = next.state !== 'running' ? stateText(next)
                : next.tidying ? t().tidying : t().working(name);
            const page = next.state === 'running' && !next.tidying ? next.page || '' : '';
            if (heading.firstChild?.nodeValue !== label || (heading.firstElementChild?.textContent || '') !== page) {
                heading.textContent = label;
                if (page) heading.append(' · ', node('bdi', '', page));
                heading.title = heading.textContent;
            }
            if (hasResult(next) || question) {
                recent.remove();
                activity.textContent = '';
            } else {
                if (!recent.parentElement) activity.before(recent);
                renderRecent(recent, next);
                activity.textContent = next.state === 'paused' ? pauseText(next)
                    : progress.status(next, previous?.state === 'running' && activity.textContent);
            }
            const kind = taskError(next);
            article.classList.toggle('chat-has-error', !!kind);
            detail.textContent = kind && kind !== 'app_closed' && next.detail
                ? tr('pair')(tr('serviceMessage'), next.detail) : '';
            updateSettingsAction(pause, next);
            pause.hidden = stop.hidden = done;
            pause.textContent = question ? tr('respond') : tr(next.state === 'paused' ? 'resume' : 'pause');
            pause.classList.toggle('chat-respond', question);
            screen.hidden = !question || !!next.permission_click || !!next.choices?.length;
            screen.disabled = true;
            pause.disabled = stop.disabled = !connected;
            copyAnswer.hidden = !hasAnswer(next);
            again.hidden = !done;
            if (next.schedules?.length) schedule?.remove();
            // A scheduled task starts from the text alone.
            else if (schedule) schedule.hidden = next.state !== 'done' || !!next.images?.length;
            const count = next.step_count ?? next.steps?.at(-1)?.number ?? 0;
            card.count = tr('stepCount')(count);
            stats.textContent = metrics(next);
            details.hidden = !stats.textContent;
            if (steps.open && previous?.steps?.at(-1)?.number !== next.steps?.at(-1)?.number) renderSteps(list, next);
            updateTime(card);
        };
        return card;
    }

    function refreshActivity() {
        const card = cards.get(current?.id);
        if (card && !current.tidying) card.activity.textContent = progress.status(current);
    }

    function updateTime(card) {
        const { task, stamp, elapsed, count } = card;
        const end = ended(task) && endTimes.format(task.ended_at);
        if (end) {
            if (stamp.dateTime !== end.dateTime) stamp.dateTime = end.dateTime;
            if (stamp.title !== end.title) stamp.title = end.title;
            if (stamp.textContent !== end.text) stamp.textContent = end.text;
            if (!stamp.parentNode) elapsed.before(stamp);
        } else if (stamp.parentNode) stamp.remove();
        const delta = connected && task === current && task.state === 'running' ? (performance.now() - received) / 1000 : 0;
        const duration = durationText((task.elapsed_running || 0) + delta);
        const parts = [count, hasResult(task) ? duration : t().elapsed(duration), hasResult(task) && task.target?.name];
        const text = (end ? ' · ' : '') + parts.filter(Boolean).join(' · ');
        if (elapsed.textContent !== text) elapsed.textContent = text;
    }

    function announce(task) {
        if (!task) return;
        const key = hasAnswer(task) ? JSON.stringify([task.id, task.summary])
            : [task.id, task.state, task.reason, taskError(task), task.corrections?.length || 0, task.question, task.summary].join('/');
        if (announced === key) return;
        const text = asking(task) ? [questionText(task), choicesText(task)].filter(Boolean).join(' ') : hasAnswer(task) ? answerLine(cards.get(task.id)?.blocks || parseAnswer(task.summary))
            : hasResult(task) ? ''
            : task.state === 'paused' ? pauseText(task) : task.corrections?.at(-1) || task.request;
        liveRegion.textContent = [task.tidying ? t().tidying : stateText(task), text].filter(Boolean).join(' · ');
        announced = key;
    }

    function sendExample(event) {
        fill(event.currentTarget.textContent);
        submit();
    }

    function renderExamples(target) {
        const texts = target ? t().examples.screen : t().examples.list;
        if (examples?.configured !== configured) {
            examples?.group.remove();
            const group = node('div', 'chat-examples');
            group.dataset.mode = configured ? 'configured' : 'setup';
            group.append(node('h2', '', t().prompt));
            if (!configured) {
                const setup = node('div', 'chat-setup');
                setup.append(node('p', '', t().setup), settings);
                group.append(setup);
            }
            const items = texts.map(() => configured ? button('', '', sendExample) : node('div', 'chat-example'));
            group.append(...items);
            flow.append(group);
            examples = { group, items, configured };
        }
        if (examples.texts === texts) return;
        examples.items.forEach((item, i) => { item.textContent = texts[i]; });
        examples.texts = texts;
    }

    let newest, seen;
    function markSeen() {
        if (!newest?.schedule || !ended(newest) || seen === newest.id || !connected
            || document.hidden || !host.getClientRects().length || host.closest('[inert]')) return;
        const id = seen = newest.id;
        client.seen(newest.conversation, id).catch(() => {
            if (seen === id) seen = null;
        });
    }

    function render() {
        if (destroyed) return;
        const visible = current && current.conversation === selected;
        const thread = tasks.filter(task => task.id !== current?.id);
        if (visible) thread.push(current);
        const ids = new Set(thread.map(task => task.id));
        for (const [id, card] of cards) {
            if (!ids.has(id)) {
                card.article.remove();
                cards.delete(id);
            }
        }
        for (const [index, task] of thread.entries()) {
            let card = cards.get(task.id);
            if (!card) {
                card = makeCard(task);
                cards.set(task.id, card);
            }
            if (flow.children[index] !== card.article) flow.insertBefore(card.article, flow.children[index]);
            if (card.task !== task) card.update(task);
            if (live(task)) card.pause.disabled = card.stop.disabled = !connected || !visible;
        }
        refreshTarget();
        watchControls(own() ? cards.get(current.id) : null);
        const last = newest = thread.at(-1);
        markSeen();
        onTarget(last?.target);
        renderInput();
        announce(busy() ? current : last);
        followLatest();
    }

    function refreshTarget() {
        const info = desktop?.getTarget();
        if (!selected && ready) renderExamples(info?.target);
        const card = current && current.conversation === selected && cards.get(current.id);
        if (!desktop) return picture.show(current, card?.body);
        const start = tr('startIn')(info.target && info.name);
        if (targetLine.textContent !== start) targetLine.textContent = start;
        const visible = card && !host.hidden;
        const elsewhere = visible && desktop.canView(current.target, info);
        if (elsewhere) {
            showApp.textContent = tr('view');
            if (showApp.parentElement !== card.actions) card.actions.append(showApp);
        } else showApp.remove();
        picture.show(visible && (current.tidying || current.state === 'done' || elsewhere) ? current : null, card?.body);
    }

    async function load() {
        if (!selected) return;
        loading?.abort();
        const { signal } = loading = new AbortController();
        try {
            const response = await fetch('/api/agent/conversations/' + selected, { cache: 'no-store', signal });
            if (signal.aborted) return;
            if (response.status === 404) return onMissing();
            if (!response.ok) throw Error();
            const data = await response.json();
            if (signal.aborted) return;
            tasks = data.tasks;
            render();
        } catch {
            if (!signal.aborted) {
                error.replaceChildren(t().failed, button('', tr('retry'), () => { error.textContent = ''; load(); }));
            }
        }
    }

    function reset() {
        cards.clear();
        flow.replaceChildren();
        examples = null;
        announced = '';
        sticky = true;
        render();
    }

    function select(id, keepDraft = false) {
        if (selected === id) return;
        if (selected !== undefined) {
            if (input.value) drafts.set(selected, input.value);
            else drafts.delete(selected);
        }
        loading?.abort();
        const before = selected;
        selected = id;
        tasks = [];
        error.textContent = '';
        if (!keepDraft) input.value = drafts.get(id) || '';
        else if (images.has(before)) {
            images.set(id, images.get(before));
            images.delete(before);
        }
        renderImages();
        reset();
        resize();
        load();
    }

    let endTimes;
    function translate() {
        endTimes = createEndTimeFormatter();
        scroll.setAttribute('aria-label', t().messages);
        input.setAttribute('aria-label', t().message);
        attach.title = t().attach;
        attach.setAttribute('aria-label', t().attach);
        chosen.setAttribute('aria-label', t().attached);
        renderImages();
        view.textContent = tr('view');
        halt.textContent = tr('stop');
        settings.textContent = t().setupAction;
        status.textContent = connected ? '' : tr('connecting');
        reset();
    }

    scroll.onscroll = () => { sticky = scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight < 32; };
    function followLatest() {
        // Tabbing into a table can put its header just inside the 32px sticky threshold.
        if (sticky && !document.activeElement?.closest('.chat-table')) scroll.scrollTop = examples ? 0 : scroll.scrollHeight;
    }
    const observer = new ResizeObserver(followLatest);
    observer.observe(flow);
    observer.observe(scroll);
    function refreshEndTimes() {
        endTimes = createEndTimeFormatter();
        for (const card of cards.values()) if (ended(card.task)) updateTime(card);
    }
    document.addEventListener('visibilitychange', refreshEndTimes);
    document.addEventListener('visibilitychange', markSeen);
    const clock = setInterval(() => {
        if (new Date().toDateString() !== endTimes.today) refreshEndTimes();
        const card = cards.get(current?.id);
        if (card && current.state === 'running' && connected) updateTime(card);
    }, 1000);

    const untranslate = onLangChange(translate);
    const unstate = client.onState(state => {
        if (!state.connected) {
            connected = false;
            status.textContent = tr('connecting');
            render();
        }
    });
    function focusNewInput() {
        if (box.hidden || document.visibilityState !== 'visible' || !root.getClientRects().length) return;
        if (!matchMedia('(hover: hover) and (pointer: fine)').matches) return;
        const active = document.activeElement;
        if (active && ![document.body, document.documentElement, input, settings].includes(active)) return;
        input.focus({ preventScroll: true });
    }

    function receive(message) {
        if (message.type === 'history') return load();
        if (!['snapshot', 'task', 'config'].includes(message.type)) return;
        const state = client.state();
        const becameConfigured = ready && !configured && state.configured;
        if (message.type === 'snapshot') ready = connected = true;
        const previous = current;
        configured = state.configured;
        status.textContent = connected ? '' : tr('connecting');
        if (message.type !== 'config') {
            current = state.task && { ...state.task, target: state.target };
            if (!asking(current) || current.id !== previous?.id || current.question !== previous?.question
                || current.corrections?.length !== previous?.corrections?.length) answered = false;
            received = performance.now();
        }
        if (previous && previous.id !== current?.id && previous.conversation === selected) {
            tasks = tasks.filter(task => task.id !== previous.id);
            if (ended(previous)) tasks.push(previous);
            load();
        } else if (message.type === 'snapshot' && previous !== undefined) load();
        render();
        if (becameConfigured && !selected) focusNewInput();
    }
    const unmessage = client.onMessage(receive);
    if (client.state().connected) receive({ type: 'snapshot' });
    translate();
    return {
        select, refreshTarget, refreshActivity, quickReply, markSeen,
        showError(e) { error.textContent = errorText(e); },
        focus() {
            (box.hidden ? busy() ? view : settings : input).focus({ preventScroll: true });
            const question = own() && asking(current) && flow.querySelector('.chat-question');
            if (question && question.getBoundingClientRect().top < scroll.getBoundingClientRect().top) {
                sticky = false;
                question.scrollIntoView({ block: 'start' });
            }
        },
        forget(id) {
            drafts.delete(id);
            dropImages(id, images.get(id) || []);
        },
        destroy() {
            destroyed = true;
            untranslate();
            unstate();
            unmessage();
            loading?.abort();
            document.removeEventListener('visibilitychange', refreshEndTimes);
            document.removeEventListener('visibilitychange', markSeen);
            clearInterval(clock);
            clearTimeout(copyTimer);
            observer.disconnect();
            controls.disconnect();
            picture.destroy();
            for (const list of images.values()) for (const { url } of list) URL.revokeObjectURL(url);
            if (!desktop?.progress) progress.destroy();
            root.remove();
        },
    };
}
