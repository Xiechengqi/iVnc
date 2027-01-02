import agentStyles from './agent.css?inline';
import { createAgentChat } from './agent-chat.js';
import { parseAnswer, answerLine } from './agent-answer.js';
import { createAgentNotice } from './agent-notice.js';
import { createConversationList } from './agent-list.js';
import { onLangChange } from './lib/i18n.js?v=1';
import { tr, ended, live, asking, questionText, choicesText, createActivity, pauseText, errorText, taskError, showSettings } from './agent-text.js';
import { releaseOverlayInput } from './overlay-manager.js';

// Task ids persist across restarts, so a dismissed result stays closed on reload.
const CLOSED_KEY = 'ivnc_agent_closed_result';
const resultKey = task => String(task.id);
function readClosed() {
    try { return localStorage.getItem(CLOSED_KEY); } catch (_) { return null; }
}

function targetKey(target) {
    if (!target) return '';
    return target.app ? `app:${target.app}` : target.desktop ? 'desktop' : '';
}

export function currentAgentTarget(streams, windows = []) {
    if (!streams || streams.isPreviewing()) return {};
    const id = streams.activeId();
    if (id) {
        const tab = streams.tabs().find(item => item.appId === id);
        if (tab?.kind !== 'shared' || !tab.running || !tab.available) return {};
        return { key: `app:${id}`, name: tab.appName || tab.label, target: { app: id } };
    }
    const focused = windows.find(item => item.focused) || windows[0];
    if (!focused || focused.app_type === 'cli' || focused.app_type === 'remote') return {};
    const name = focused.managed_app_name || focused.title || focused.display_name || focused.app_id || tr('desktop');
    return { key: 'desktop', name, target: { desktop: true } };
}

export function createAgentPanel({
    host,
    client,
    getTarget,
    focusApplication = () => {},
    activateTarget = () => {},
    followTarget = () => {},
    openSettings = () => {},
    onInteraction = () => {},
}) {
    if (!document.getElementById('ivnc-agent-styles')) {
        const style = document.createElement('style');
        style.id = 'ivnc-agent-styles';
        style.textContent = agentStyles;
        document.head.appendChild(style);
    }

    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'taskbar-pin';
    button.id = 'agent-toggle';
    button.innerHTML = '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 3l1.7 4.3L18 9l-4.3 1.7L12 15l-1.7-4.3L6 9l4.3-1.7Z"/><path d="M18.5 14l.9 2.1 2.1.9-2.1.9-.9 2.1-.9-2.1-2.1-.9 2.1-.9Z"/><path d="M5 15l.8 1.7 1.7.8-1.7.8L5 20l-.8-1.7-1.7-.8 1.7-.8Z"/></svg>';

    const root = document.createElement('section');
    root.className = 'agent-panel allow-native-input';
    root.hidden = true;
    root.setAttribute('aria-label', tr('tool'));
    host.appendChild(root);

    const capsule = document.createElement('div');
    capsule.className = 'agent-capsule';
    const capsuleMain = document.createElement('button');
    capsuleMain.type = 'button';
    capsuleMain.className = 'agent-capsule-main';
    const dot = document.createElement('span');
    dot.className = 'agent-state-dot';
    const capName = document.createElement('span');
    capName.className = 'agent-capsule-name';
    const capActivity = document.createElement('span');
    capActivity.className = 'agent-capsule-activity';
    const capCount = document.createElement('span');
    capCount.className = 'agent-capsule-count';
    capsuleMain.append(dot, capName, capActivity, capCount);
    const answerButton = document.createElement('button');
    const screenButton = document.createElement('button');
    const yesButton = document.createElement('button');
    const noButton = document.createElement('button');
    const viewButton = document.createElement('button');
    const pauseButton = document.createElement('button');
    const settingsButton = document.createElement('button');
    const stopButton = document.createElement('button');
    const closeButton = document.createElement('button');
    const actions = [yesButton, noButton, answerButton, screenButton, viewButton, pauseButton, settingsButton, stopButton, closeButton];
    for (const control of actions) {
        control.type = 'button';
        control.className = 'agent-capsule-action';
    }
    answerButton.classList.add('agent-respond');
    screenButton.classList.add('agent-screen-done');
    settingsButton.classList.add('agent-open-settings');
    closeButton.classList.add('agent-close');
    capsule.append(capsuleMain, ...actions);

    const liveRegion = document.createElement('div');
    liveRegion.className = 'agent-live';
    liveRegion.setAttribute('aria-live', 'polite');
    root.append(capsule, liveRegion);

    const sidebar = document.createElement('aside');
    sidebar.id = 'agent-sidebar';
    sidebar.className = 'agent-sidebar allow-native-input';
    sidebar.hidden = true;
    sidebar.tabIndex = -1;
    const header = document.createElement('header');
    const title = document.createElement('h2');
    header.append(title);
    function icon(name, path, action) {
        const control = document.createElement('button');
        control.type = 'button';
        control.dataset.label = name;
        control.className = 'agent-' + name;
        control.innerHTML = `<svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="${path}"/></svg>`;
        control.onclick = action;
        header.append(control);
        return control;
    }
    icon('newTalk', 'M12 4v16M4 12h16', () => choose(null));
    const listButton = icon('list', 'M4 6h.1M4 12h.1M4 18h.1M9 6h11M9 12h11M9 18h11', () => showList(nav.hidden));
    icon('page', 'M14 4h6v6M20 4 10 14M10 5H5a1 1 0 0 0-1 1v13a1 1 0 0 0 1 1h13a1 1 0 0 0 1-1v-5', () => {
        window.open('/ai' + (selected ? '#' + selected : ''), '_blank', 'noopener,noreferrer');
    });
    const notice = document.createElement('div');
    notice.className = 'chat-error';
    notice.setAttribute('role', 'alert');
    const reminders = createAgentNotice({ client, notice: message => { notice.textContent = message; } });
    header.append(reminders.button);
    icon('settings', 'M4 6h8m4 0h4M4 12h3m4 0h9M4 18h9m4 0h3M12 4v4M7 10v4m6 2v4', openSettings);
    icon('close', 'M5 5l14 14M5 19 19 5', () => setExpanded(false, true));
    const body = document.createElement('div');
    body.className = 'agent-conversation';
    const nav = document.createElement('nav');
    nav.hidden = true;
    nav.innerHTML = '<div><button class="agent-back"></button><button class="agent-clear" hidden></button></div><div role="status"></div><ul></ul>';
    const back = nav.querySelector('.agent-back');
    const clear = nav.querySelector('.agent-clear');
    const list = nav.querySelector('ul');
    back.onclick = () => showList(false);
    sidebar.append(header, notice, body, nav);
    document.body.append(sidebar);
    button.setAttribute('aria-controls', sidebar.id);
    capsuleMain.setAttribute('aria-controls', sidebar.id);

    let chat, conversations, selected;
    let expanded = false;
    let destroyed = false;
    let configured = false;
    let connected = false;
    let task = null;
    let answer;
    let target = null;
    let instructedId = null;
    let started = null;
    let dismissed = false;
    let heldKey = '';
    let announced = '';
    const rememberedNames = new Map();
    const progress = createActivity(client, () => {
        if (expanded) chat?.refreshActivity();
        else refreshCapsuleText();
    });

    const targetInfo = () => getTarget?.() || {};

    function rememberTarget(key, name) {
        if (key && name) rememberedNames.set(key, name);
    }

    function taskKey() {
        return targetKey(target);
    }

    function taskName() {
        const key = taskKey();
        if (target?.app) return target.name || rememberedNames.get(key) || target.app;
        if (target?.none) return tr('noApplicationYet');
        return rememberedNames.get(key) || tr('desktop');
    }

    function taskMatchesView(info) {
        const key = taskKey();
        return !!key && info.key === key;
    }

    function instructed(id) {
        if (task?.id === id) instructedId = id;
    }

    function mountChat() {
        chat = createAgentChat(body, {
            client,
            onSelect: choose,
            onMissing() {
                choose(null, true);
                notice.textContent = tr('missing');
            },
            desktop: {
                getTarget: targetInfo, activateTarget, instructed, taskName, progress, openSettings,
                setScreenDisabled(disabled) { yesButton.disabled = noButton.disabled = screenButton.disabled = disabled; },
                answerFailed(error) {
                    setExpanded(true);
                    notice.textContent = errorText(error);
                },
                canView: (target, info) => !!targetKey(target) && targetKey(target) !== info.key,
                started(id, text, info) {
                    rememberTarget(info.key, info.name);
                    // The reply and the first task update can arrive in either order.
                    if (task?.id === id) started = { text, key: info.key };
                    else if (task?.request === text) instructedId = task.id;
                },
                fold() {
                    if (sidebar.hasAttribute('data-sheet')) setExpanded(false, true);
                },
            },
        });
        conversations = createConversationList({
            list, title, client, chat, choose, clear, status: nav.querySelector('[role=status]'),
            notice: message => { notice.textContent = message; },
            active: () => expanded,
        });
    }

    function showList(show) {
        nav.hidden = !show;
        body.hidden = show;
        listButton.setAttribute('aria-pressed', String(show));
        notice.textContent = '';
        chat.refreshTarget();
        if (show) {
            conversations.refresh();
            back.focus({ preventScroll: true });
        } else {
            chat.markSeen();
            listButton.focus({ preventScroll: true });
        }
    }

    function choose(id, keepDraft = false) {
        const focus = sidebar.contains(document.activeElement) || document.activeElement === document.body;
        selected = id;
        if (!nav.hidden) showList(false);
        notice.textContent = '';
        conversations.select(id);
        chat.select(id, keepDraft);
        if (focus) chat.focus();
    }

    function setExpanded(value, focus = false) {
        if (destroyed) return;
        const changed = expanded !== value;
        expanded = value;
        sidebar.hidden = !value;
        button.setAttribute('aria-expanded', String(value));
        button.classList.toggle('active', value);
        if (changed) onInteraction(value);
        if (value && changed) {
            releaseOverlayInput();
            if (!chat) mountChat();
            else conversations.refresh();
            choose(!dismissed && task?.conversation || null);
            if (focus) chat.focus();
        } else if (!value && changed) {
            if (!nav.hidden) showList(false);
            chat.select(undefined);
        }
        render();
        if (!value && focus) {
            button.focus({ preventScroll: true });
            if (!heldKey) focusApplication();
        }
    }

    async function control(action) {
        const id = task?.id;
        try {
            await client[action]();
            if (action === 'resume') instructed(id);
        } catch (error) {
            if (error?.code === 'task_ended') return;
            setExpanded(true);
            chat?.showError(error);
        }
    }

    function stateText() {
        if (!task) return '';
        if (asking(task)) return questionText(task) || tr('pause_question');
        if (task.tidying) return answer?.capsule || '';
        if (!connected) return tr('connecting');
        if (task.state === 'running') return progress.capsule(task);
        if (task.state === 'paused') return pauseText(task);
        return answer?.capsule || tr(task.state === 'done' ? 'taskDone' : 'taskStopped');
    }

    function refreshCapsuleText() {
        capActivity.style.whiteSpaceCollapse = answer?.table ? 'preserve' : '';
        capActivity.textContent = stateText();
        capsuleMain.setAttribute('aria-label', `${capName.textContent} · ${answer?.spoken || capActivity.textContent}`);
    }

    function measureQuestion() {
        const hidden = !asking(task) || !task.question?.trim() || !capActivity.clientWidth
            || capActivity.scrollHeight > capActivity.clientHeight || capActivity.scrollWidth > capActivity.clientWidth;
        screenButton.hidden = hidden || !!task.permission_click || !!task.choices?.length;
        yesButton.hidden = noButton.hidden = hidden || !task.permission_click;
    }
    const questionSize = new ResizeObserver(measureQuestion);
    questionSize.observe(capActivity);

    function renderCapsule(info) {
        const show = !expanded && !!task && !dismissed;
        capsule.hidden = !show;
        if (!show) return;
        const question = asking(task);
        capsule.classList.toggle('asking', question);
        capsule.classList.toggle('permission', question && !!task.permission_click);
        capsule.classList.toggle('has-error', !!taskError(task));
        capName.textContent = taskName();
        refreshCapsuleText();
        capsuleMain.title = question ? capActivity.textContent : '';
        const count = task.steps?.at(-1)?.number || task.steps?.length || 0;
        capCount.textContent = tr('stepCount')(count);
        capsuleMain.setAttribute('aria-expanded', String(expanded));
        answerButton.hidden = !question;
        if (!chat) yesButton.disabled = noButton.disabled = screenButton.disabled = !connected || !configured;
        answerButton.textContent = tr('respond');
        yesButton.textContent = tr('yes');
        noButton.textContent = tr('no');
        screenButton.textContent = question ? tr('screenDone') : '';
        viewButton.hidden = !taskKey() || taskMatchesView(info);
        pauseButton.hidden = question || !live(task);
        settingsButton.hidden = !showSettings(task);
        settingsButton.textContent = tr('openSettings');
        stopButton.hidden = !live(task);
        closeButton.hidden = !ended(task);
        pauseButton.textContent = question ? '' : tr(task.state === 'paused' ? 'resume' : 'pause');
        stopButton.textContent = tr('stop');
        closeButton.textContent = '×';
        closeButton.title = tr('close');
        closeButton.setAttribute('aria-label', tr('close'));
        viewButton.textContent = tr('view');
        measureQuestion();
    }

    function render() {
        if (destroyed) return;
        root.hidden = expanded || !task || dismissed;
        root.dataset.state = task?.state || 'idle';
        renderCapsule(targetInfo());
        if (expanded) chat?.refreshTarget();
    }

    function announce() {
        if (!task) return;
        const fingerprint = answer ? JSON.stringify([task.id, task.summary])
            : [task.id, task.state, task.reason, taskError(task), task.question].join('/');
        if (fingerprint === announced) return;
        announced = fingerprint;
        const state = answer ? answer.spoken : task.state === 'running' ? tr('taskRunning')
            : asking(task) ? [stateText(), choicesText(task)].filter(Boolean).join(' ')
            : task.state === 'paused' ? tr('pair')(tr('taskPaused'), pauseText(task))
            : task.state === 'done' ? tr('taskDone') : tr('taskStopped');
        liveRegion.textContent = `${taskName()} · ${state}`;
    }

    function acceptState(value) {
        const previousId = task?.id;
        let previousKey = taskKey();
        configured = !!value.configured;
        connected = !!value.connected;
        task = value.task || null;
        const summary = (task?.tidying || ended(task)) && !asking(task) && task.summary;
        if (!summary) answer = null;
        else if (summary !== answer?.text) {
            const blocks = parseAnswer(summary);
            answer = { text: summary, table: blocks.some(block => block.rows), capsule: answerLine(blocks, '  '), spoken: answerLine(blocks) };
        }
        target = value.target || null;
        if (task?.id !== previousId) {
            instructedId = null;
            if (started && task?.request === started.text) {
                instructedId = task.id;
                previousKey = started.key;
            }
            started = null;
            if (!task) {
                announced = liveRegion.textContent = '';
            }
            dismissed = ended(task) && readClosed() === resultKey(task);
            const key = taskKey();
            if (!rememberedNames.has(key)) {
                const info = targetInfo();
                if (info.key === key && info.name) rememberTarget(key, info.name);
            }
        }
        if (task?.id !== previousId || taskKey() !== previousKey || ended(task)) {
            const stillViewing = () => targetInfo().key === previousKey;
            const follow = live(task) && task.id === instructedId && target?.app && taskKey() !== previousKey
                && previousKey && !document.hidden && stillViewing();
            followTarget(follow ? target.app : null, stillViewing);
        }
        render();
        announce();
    }

    button.addEventListener('click', event => {
        event.stopPropagation();
        if (!configured) {
            openSettings();
            return;
        }
        setExpanded(!expanded, true);
    });
    capsuleMain.addEventListener('click', event => {
        event.stopPropagation();
        setExpanded(!expanded, true);
    });
    answerButton.onclick = event => {
        event.stopPropagation();
        setExpanded(true, true);
    };
    for (const [button, key] of [[screenButton, 'screenReply'], [yesButton, 'yes'], [noButton, 'no']]) {
        button.onclick = event => {
            event.stopPropagation();
            measureQuestion();
            if (button.hidden) return;
            if (!chat) mountChat();
            chat.quickReply(key);
        };
    }
    viewButton.addEventListener('click', event => {
        event.stopPropagation();
        activateTarget(target);
    });
    pauseButton.addEventListener('click', event => {
        event.stopPropagation();
        control(task?.state === 'paused' ? 'resume' : 'pause');
    });
    settingsButton.onclick = event => {
        event.stopPropagation();
        openSettings();
    };
    stopButton.addEventListener('click', event => {
        event.stopPropagation();
        control('stop');
    });
    closeButton.addEventListener('click', event => {
        event.stopPropagation();
        dismissed = true;
        try { localStorage.setItem(CLOSED_KEY, resultKey(task)); } catch (_) { /* only this page forgets it */ }
        setExpanded(false, true);
        render();
    });
    // Wait for keyup before returning focus to a frame, including when a
    // narrow sheet folds while Enter is still held down.
    function trackKey(event) {
        if (event.repeat && event.key === heldKey) {
            event.preventDefault();
            event.stopImmediatePropagation();
            return;
        }
        if (event.isComposing || event.keyCode === 229) return;
        const inside = sidebar.contains(event.target);
        if (!inside && event.target !== button && !root.contains(event.target)) return;
        if (inside && event.key === 'Escape' && !sidebar.querySelector('dialog[open]')) {
            event.preventDefault();
            event.stopImmediatePropagation();
            heldKey = event.key;
            if (!nav.hidden) showList(false);
            else setExpanded(false, true);
            return;
        }
        if (inside && event.key === 'Tab' && !sidebar.querySelector('dialog[open]')) {
            const controls = [...sidebar.querySelectorAll('button:enabled, a, textarea, summary, [tabindex="0"]')]
                .filter(node => node.getClientRects().length);
            const index = controls.indexOf(event.target);
            event.preventDefault();
            controls[(index + (event.shiftKey ? -1 : 1) + controls.length) % controls.length]?.focus();
        }
        if (event.key === 'Enter' || (event.key === ' ' && event.target.tagName === 'BUTTON')) heldKey = event.key;
    }
    function releaseKey(event) {
        if (event.key !== heldKey) return;
        heldKey = '';
        if (event.key === 'Escape' || (!expanded && (document.activeElement === button || document.activeElement === document.body))) {
            event.preventDefault();
            event.stopImmediatePropagation();
            if (!expanded) focusApplication();
        }
    }
    function clearKey() { heldKey = ''; }
    window.addEventListener('keydown', trackKey, true);
    window.addEventListener('keyup', releaseKey, true);
    window.addEventListener('blur', clearKey);
    for (const type of ['pointerdown', 'click', 'contextmenu', 'wheel', 'paste', 'touchstart', 'touchmove', 'touchend', 'dragover', 'drop']) {
        sidebar.addEventListener(type, event => event.stopPropagation());
    }
    sidebar.ondragstart = event => event.preventDefault();
    sidebar.onfocusout = event => {
        if (!event.relatedTarget) requestAnimationFrame(() => {
            if (expanded && document.activeElement === document.body) sidebar.focus({ preventScroll: true });
        });
    };

    const offState = client.onState(acceptState);
    function translate() {
        button.title = button.dataset.toolLabel = tr('tool');
        button.setAttribute('aria-label', tr('tool'));
        root.setAttribute('aria-label', tr('tool'));
        sidebar.setAttribute('aria-label', tr('tool'));
        nav.setAttribute('aria-label', tr('list'));
        back.textContent = tr('back');
        for (const control of header.querySelectorAll('button[data-label]')) {
            control.title = tr(control.dataset.label);
            control.setAttribute('aria-label', control.title);
        }
        render();
        announced = '';
        announce();
    }
    const untranslate = onLangChange(translate);
    translate();

    return {
        button, sidebar,
        refreshTarget: render,
        destroy() {
            if (destroyed) return;
            destroyed = true;
            window.removeEventListener('keydown', trackKey, true);
            window.removeEventListener('keyup', releaseKey, true);
            window.removeEventListener('blur', clearKey);
            conversations?.destroy();
            chat?.destroy();
            questionSize.disconnect();
            reminders.destroy();
            progress.destroy();
            offState();
            untranslate();
            client.destroy();
            sidebar.remove();
            root.remove();
            button.remove();
        },
    };
}
