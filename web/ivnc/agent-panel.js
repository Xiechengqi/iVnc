// Input panel and task capsule of AI operation. All remote/model text is
// assigned with textContent; markup below is fixed UI chrome only.
import agentStyles from './agent.css?inline';
import { createAgentHistory } from './agent-history.js';
import { getLang, onLangChange } from './lib/i18n.js?v=1';
import { tr, ended, live, fmtNumber, durationText, commandText, activityText, pauseText, errorText, resultText, resultBad, timingText } from './agent-text.js';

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
    const viewButton = document.createElement('button');
    const pauseButton = document.createElement('button');
    const stopButton = document.createElement('button');
    const closeButton = document.createElement('button');
    for (const control of [viewButton, pauseButton, stopButton, closeButton]) {
        control.type = 'button';
        control.className = 'agent-capsule-action';
    }
    closeButton.classList.add('agent-close');
    capsule.append(capsuleMain, viewButton, pauseButton, stopButton, closeButton);

    const body = document.createElement('div');
    body.className = 'agent-body';
    const titleRow = document.createElement('div');
    titleRow.className = 'agent-title-row';
    const title = document.createElement('div');
    title.className = 'agent-title';
    const pageButton = document.createElement('button');
    pageButton.type = 'button';
    pageButton.className = 'agent-small-button agent-page-link';
    pageButton.onclick = () => {
        const hash = !dismissed && task?.conversation ? `#${task.conversation}` : '';
        window.open('/ai' + hash, '_blank', 'noopener,noreferrer');
    };
    const historyButton = document.createElement('button');
    historyButton.type = 'button';
    historyButton.className = 'agent-small-button agent-history-link';
    const settingsButton = document.createElement('button');
    settingsButton.type = 'button';
    settingsButton.className = 'agent-settings-link';
    titleRow.append(title, pageButton, historyButton, settingsButton);
    const problem = document.createElement('div');
    problem.className = 'agent-problem';
    const question = document.createElement('div');
    question.className = 'agent-question';
    const form = document.createElement('form');
    form.className = 'agent-form';
    const input = document.createElement('textarea');
    input.className = 'agent-input';
    input.rows = 2;
    input.maxLength = 8000;
    input.autocomplete = 'off';
    input.spellcheck = false;
    const composeRow = document.createElement('div');
    composeRow.className = 'agent-compose-row';
    const connection = document.createElement('span');
    connection.className = 'agent-connection';
    const sendButton = document.createElement('button');
    sendButton.type = 'submit';
    sendButton.className = 'agent-send';
    composeRow.append(connection, sendButton);
    form.append(input, composeRow);
    const error = document.createElement('div');
    error.className = 'agent-error';
    error.setAttribute('role', 'alert');
    const details = document.createElement('div');
    details.className = 'agent-details';
    const result = document.createElement('div');
    result.className = 'agent-result';
    const usage = document.createElement('div');
    usage.className = 'agent-meta';
    const timing = document.createElement('div');
    timing.className = 'agent-meta';
    const request = document.createElement('div');
    request.className = 'agent-result';
    const stepsTitle = document.createElement('div');
    stepsTitle.className = 'agent-meta';
    const steps = document.createElement('ol');
    steps.className = 'agent-steps';
    details.append(result, usage, timing, request, stepsTitle, steps);
    const liveRegion = document.createElement('div');
    liveRegion.className = 'agent-live';
    liveRegion.setAttribute('aria-live', 'polite');
    const compose = document.createElement('div');
    compose.append(titleRow, problem, question, form, error);
    const history = createAgentHistory({
        tr, ended, renderDetails,
        onExit() {
            render();
            historyButton.focus({ preventScroll: true });
        },
    });
    body.append(compose, history.element, details);
    // Outside the body: it has to speak while only the capsule is shown.
    root.append(capsule, body, liveRegion);

    let expanded = false;
    let destroyed = false;
    let configured = false;
    let connected = false;
    let task = null;
    let target = null;
    let instructedId = null;
    let started = null;
    let dismissed = false;
    let sending = false;
    let heldKey = '';
    let sendError = '';
    let announced = '';
    let renderedStepsKey = '';
    const rememberedNames = new Map();

    function targetInfo() {
        try { return getTarget?.() || { reason: 'target_none' }; }
        catch (_) { return { reason: 'target_invalid' }; }
    }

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

    function validTarget(info) {
        return !!(info && info.target && info.key && !info.reason);
    }

    function setExpanded(value, focus = false) {
        if (destroyed) return;
        const changed = expanded !== value;
        const restore = !value && (focus || (changed && root.contains(document.activeElement)));
        if (!value) {
            sendError = '';
            if (history.active()) history.close();
        }
        expanded = value;
        if (changed) onInteraction(value);
        render();
        if (value && focus && !input.readOnly) input.focus({ preventScroll: true });
        else if (restore) {
            button.focus({ preventScroll: true });
            if (!heldKey) focusApplication();
        }
    }

    async function control(action) {
        sendError = '';
        const id = task?.id;
        try {
            await client[action]();
            if (action === 'resume' && task?.id === id) instructedId = id;
        } catch (errorValue) {
            // Task ended meanwhile: the capsule already shows its result.
            if (errorValue?.code === 'task_ended') return;
            sendError = errorText(errorValue);
            setExpanded(true);
        }
    }

    async function submit(viaButton = false) {
        if (sending) return;
        const text = input.value;
        if (!text.trim()) return;
        sendError = '';
        const continuing = live(task);
        const id = task?.id;
        let key = '';
        let name = '';
        if (!continuing) {
            const info = targetInfo();
            if (!validTarget(info)) {
                sendError = tr(info.reason || 'target_invalid');
                render();
                return;
            }
            key = info.key;
            name = info.name;
        }
        sending = true;
        render();
        try {
            if (continuing) {
                await client.say(text);
                if (task?.id === id) instructedId = id;
            } else {
                const conversation = ended(task) && !dismissed ? task.conversation : undefined;
                await client.start(text, targetInfo().target, conversation);
                // The reply has no task id and can arrive on either side of the first view.
                if (task?.id === id) started = { text, key };
                else if (task?.request === text) instructedId = task.id;
            }
            input.value = '';
            rememberTarget(key, name);
            // Disabling the submit button can leave focus on the body.
            setExpanded(false, viaButton && expanded && document.activeElement === document.body);
        } catch (errorValue) {
            sendError = errorValue?.code === 'task_ended' ? tr('taskEndedKeep') : errorText(errorValue);
        } finally {
            sending = false;
            render();
        }
    }

    function stateText() {
        if (!task) return '';
        if (!connected) return tr('connecting');
        if (task.state === 'running') return activityText(task.activity);
        if (task.state === 'paused') return pauseText(task);
        return task.summary || tr(task.state === 'done' ? 'taskDone' : 'taskStopped');
    }

    function renderCapsule(info) {
        const show = !!task && !dismissed;
        capsule.hidden = !show;
        if (!show) return;
        capName.textContent = taskName();
        capActivity.textContent = stateText();
        const count = task.steps?.at(-1)?.number || task.steps?.length || 0;
        capCount.textContent = tr('stepCount')(count);
        capsuleMain.setAttribute('aria-expanded', String(expanded));
        capsuleMain.setAttribute('aria-label', `${taskName()} · ${stateText()}`);
        viewButton.hidden = !taskKey() || taskMatchesView(info);
        pauseButton.hidden = !(task.state === 'running' || task.state === 'paused');
        stopButton.hidden = !live(task);
        closeButton.hidden = !ended(task);
        pauseButton.textContent = tr(task.state === 'paused' ? 'resume' : 'pause');
        stopButton.textContent = tr('stop');
        closeButton.textContent = '×';
        closeButton.title = tr('close');
        closeButton.setAttribute('aria-label', tr('close'));
        viewButton.textContent = tr('view');
    }

    function renderDetails(task) {
        details.hidden = !task;
        if (!task) return;
        if (history.active()) {
            details.tabIndex = 0;
            details.scrollTop = 0;
        } else details.removeAttribute('tabindex');
        let outcome = '';
        if (task.state === 'paused') outcome = pauseText(task);
        else if (ended(task)) outcome = `${task.summary || tr(task.state === 'done' ? 'taskDone' : 'taskStopped')} · ${tr('elapsed')(durationText(task.elapsed_running))}`;
        else outcome = activityText(task.activity);
        result.textContent = outcome;
        const tokenInput = task.usage?.input, cached = task.usage?.cached_input, output = task.usage?.output;
        const hasUsage = [tokenInput, cached, output].some(Number.isFinite);
        usage.hidden = !hasUsage;
        usage.textContent = hasUsage ? tr('tokens')(fmtNumber(tokenInput), fmtNumber(cached), fmtNumber(output)) : '';
        const timingValue = timingText(task.last_round);
        timing.hidden = !timingValue;
        timing.textContent = timingValue ? tr('pair')(tr('timingTitle'), timingValue) : '';
        request.hidden = !task.request;
        request.textContent = task.request ? tr('pair')(tr('requestTitle'), task.request) : '';
        stepsTitle.textContent = tr('stepsTitle');
        const list = Array.isArray(task.steps) ? task.steps : [];
        // Views arrive several times a second; only new steps may move the list.
        const key = `${task.id}:${list.at(-1)?.number || 0}:${list.length}:${getLang()}`;
        if (renderedStepsKey === key) return;
        renderedStepsKey = key;
        steps.textContent = '';
        if (!list.length) {
            const row = document.createElement('li');
            row.className = 'agent-step';
            const text = document.createElement('span');
            text.className = 'agent-step-text';
            text.textContent = tr('noSteps');
            row.append(text);
            steps.appendChild(row);
            return;
        }
        for (const step of [...list].reverse()) {
            const row = document.createElement('li');
            row.className = 'agent-step';
            const number = document.createElement('span');
            number.className = 'agent-step-number';
            number.textContent = `#${step.number}`;
            const text = document.createElement('span');
            text.className = 'agent-step-text';
            text.textContent = commandText(step.kind, step.text);
            const outcomeNode = document.createElement('span');
            outcomeNode.className = `agent-step-result${resultBad(step.result) ? ' bad' : ''}`;
            outcomeNode.textContent = resultText(step.result);
            row.append(number, text, outcomeNode);
            steps.appendChild(row);
        }
    }

    function render() {
        if (destroyed) return;
        const info = targetInfo();
        const hasTask = !!task && !dismissed;
        root.hidden = !expanded && !hasTask;
        root.dataset.state = task?.state || 'idle';
        body.hidden = !expanded;
        renderCapsule(info);
        if (!expanded) return;
        compose.hidden = history.active();
        body.classList.toggle('show-history', history.active());
        if (history.active()) return;

        const continuing = live(task);
        const questioning = task?.state === 'paused' && (task.reason === 'question' || !!task.question);
        title.textContent = continuing ? tr(questioning ? 'answer' : 'addInstruction') : tr('operate')(info.name || tr('desktop'));
        pageButton.textContent = getLang() === 'zh' ? '在新页面打开' : 'Open as page';
        historyButton.textContent = tr('history');
        settingsButton.textContent = tr('settings');
        problem.hidden = continuing || validTarget(info);
        problem.textContent = problem.hidden ? '' : tr(info.reason || 'target_invalid');
        question.hidden = !questioning;
        question.textContent = questioning ? task.question || '' : '';
        input.placeholder = tr(questioning ? 'answerPlaceholder' : continuing ? 'sayPlaceholder' : 'inputPlaceholder');
        input.setAttribute('aria-label', title.textContent);
        connection.textContent = connected ? '' : tr('connecting');
        sendButton.textContent = tr(sending ? 'sending' : 'send');
        sendButton.disabled = sending || !connected || (!continuing && !validTarget(info));
        error.hidden = !sendError;
        error.textContent = sendError;
        renderDetails(dismissed ? null : task);
    }

    function announce() {
        if (!task) return;
        const fingerprint = `${task.id}:${task.state}:${task.reason || ''}`;
        if (fingerprint === announced) return;
        announced = fingerprint;
        const state = task.state === 'running' ? tr('taskRunning')
            : task.state === 'paused' ? tr('pair')(tr('taskPaused'), pauseText(task))
            : task.state === 'done' ? tr('taskDone') : tr('taskStopped');
        liveRegion.textContent = `${taskName()} · ${state}`;
    }

    function acceptState(value) {
        const previousId = task?.id;
        const wasEnded = ended(task);
        let previousKey = taskKey();
        configured = !!value.configured;
        connected = !!value.connected;
        task = value.task || null;
        target = value.target || null;
        if (task?.id !== previousId) {
            instructedId = null;
            if (started && task?.request === started.text) {
                instructedId = task.id;
                previousKey = started.key;
            }
            started = null;
            if (!task) {
                sendError = announced = liveRegion.textContent = '';
            }
            dismissed = ended(task) && readClosed() === resultKey(task);
            renderedStepsKey = '';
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
        if (ended(task) && (!wasEnded || task.id !== previousId)) history.refresh();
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
    viewButton.addEventListener('click', event => {
        event.stopPropagation();
        activateTarget(target);
    });
    pauseButton.addEventListener('click', event => {
        event.stopPropagation();
        control(task?.state === 'paused' ? 'resume' : 'pause');
    });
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
    settingsButton.addEventListener('click', event => {
        event.stopPropagation();
        openSettings();
    });
    historyButton.addEventListener('click', () => {
        history.open();
        render();
    });
    form.addEventListener('submit', event => {
        event.preventDefault();
        submit(true);
    });
    // Keep the closing key in the toolbar through keyup, even if the reply arrives first.
    function trackKey(event) {
        if (event.repeat && event.key === heldKey) {
            event.preventDefault();
            event.stopImmediatePropagation();
            return;
        }
        if (event.isComposing || event.keyCode === 229) return;
        if (!expanded && event.target !== closeButton) return;
        if (expanded && root.contains(event.target) && event.key === 'Escape') {
            event.preventDefault();
            event.stopImmediatePropagation();
            heldKey = event.key;
            if (history.active()) history.back();
            else setExpanded(false);
            return;
        }
        if (history.active() && root.contains(event.target) && event.key === 'Tab') {
            event.preventDefault();
            const controls = [...root.querySelectorAll('button:enabled, [tabindex="0"]')].filter(node => node.getClientRects().length);
            const index = controls.indexOf(event.target);
            controls[(index + (event.shiftKey ? -1 : 1) + controls.length) % controls.length]?.focus();
            return;
        }
        if (event.target === input) {
            if (event.key === 'Enter' && !event.shiftKey) heldKey = event.key;
        } else if ((event.target === button || root.contains(event.target))
            && (event.key === 'Enter' || event.key === ' ')) heldKey = event.key;
    }
    function releaseKey(event) {
        if (event.key !== heldKey) return;
        heldKey = '';
        if (event.key === 'Escape') {
            event.preventDefault();
            event.stopImmediatePropagation();
        }
        if (!expanded && (document.activeElement === button || document.activeElement === document.body
            || body.contains(document.activeElement))) {
            event.preventDefault();
            event.stopImmediatePropagation();
            focusApplication();
        }
    }
    function clearKey() { heldKey = ''; }
    window.addEventListener('keydown', trackKey, true);
    window.addEventListener('keyup', releaseKey, true);
    window.addEventListener('blur', clearKey);
    input.addEventListener('keydown', event => {
        if (event.key === 'Enter' && !event.shiftKey && !event.isComposing && event.keyCode !== 229) {
            event.preventDefault();
            submit();
        }
    });
    root.addEventListener('pointerdown', event => event.stopPropagation());
    root.addEventListener('click', event => event.stopPropagation());
    root.addEventListener('contextmenu', event => event.stopPropagation());
    root.addEventListener('wheel', event => event.stopPropagation(), { passive: true });

    const offState = client.onState(acceptState);
    const untranslate = onLangChange(() => {
        renderedStepsKey = '';
        button.title = tr('tool');
        button.dataset.toolLabel = tr('tool');
        button.setAttribute('aria-label', tr('tool'));
        root.setAttribute('aria-label', tr('tool'));
        history.translate();
        render();
    });
    button.title = tr('tool');
    button.dataset.toolLabel = tr('tool');
    button.setAttribute('aria-label', tr('tool'));
    render();

    return {
        button,
        refreshTarget: render,
        interacting: () => expanded,
        destroy() {
            if (destroyed) return;
            destroyed = true;
            window.removeEventListener('keydown', trackKey, true);
            window.removeEventListener('keyup', releaseKey, true);
            window.removeEventListener('blur', clearKey);
            history.close();
            offState();
            untranslate();
            client.destroy();
            root.remove();
            button.remove();
        },
    };
}
