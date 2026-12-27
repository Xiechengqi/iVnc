// Input panel and task capsule of AI operation. All remote/model text is
// assigned with textContent; markup below is fixed UI chrome only.
import agentStyles from './agent.css?inline';
import { createAgentHistory } from './agent-history.js';
import { getLang, onLangChange } from './lib/i18n.js?v=1';

const STRINGS = {
    zh: {
        pair: (name, value) => `${name}：${value}`,
        tool: 'AI 操作', settings: '设置', send: '发送', sending: '发送中…', close: '关闭',
        history: '历史', taskDetails: '任务详情', back: '返回', delete: '删除', clear: '清空', confirmClear: '确认清空',
        done: '完成', stopped: '已停止', loading: '加载中…', emptyHistory: '还没有任务记录',
        loadFailed: '无法加载任务记录', deleteFailed: '删除失败', retry: '重试',
        pause: '暂停', resume: '继续', stop: '停止', view: '查看', desktop: '桌面',
        operate: name => `操作：${name}`, noApplicationYet: '尚未选择应用', addInstruction: '补充指令：', answer: '回答：',
        inputPlaceholder: '输入要 AI 完成的操作…', sayPlaceholder: '输入补充指令或更正…', answerPlaceholder: '输入回答，发送后任务继续…',
        connecting: '连接中断，正在重连…', connected: '已连接', stepCount: n => `${n} 步`, stepsTitle: '步骤',
        tokens: (input, cached, output) => `Token：输入 ${input} · 缓存 ${cached} · 输出 ${output}`,
        timingTitle: '最后一轮计时', noSteps: '还没有已完成的步骤。', requestTitle: '原始指令',
        taskRunning: '任务正在运行', taskPaused: '任务已暂停', taskDone: '任务已完成', taskStopped: '任务已停止',
        taskEndedKeep: '任务已结束，刚才的文字保留在输入框中。', elapsed: value => `用时 ${value}`,
        target_none: '当前没有正在运行的应用', target_choose: '请先打开一个应用标签',
        target_remote: '远程应用不能由 AI 操作', target_cli: 'CLI 应用不能由 AI 操作', target_service: '后台服务不能由 AI 操作',
        target_miao: '内置服务不能由 AI 操作', target_not_running: '应用未运行', target_not_worker: '应用未在独立工作进程中运行',
        target_unknown: '应用已经不存在', target_unavailable: '此实例不能操作应用', target_invalid: '无法识别操作目标',
        agent_not_configured: '尚未配置模型', task_running: '已有另一个任务正在运行', task_ended: '任务已结束',
        no_task: '当前没有任务', text_invalid: '指令需为 1–8000 个字符', invalid_message: '控制消息无效', disconnected: '连接未建立', conversation_unknown: '对话不存在或已删除',
        pause_takeover: '你接手了操作', pause_user: '已手动暂停', pause_question: '需要你的回答',
        pause_limit: '达到任务上限，继续会追加一份额度', pause_stuck: '操作连续没有进展', pause_error: '任务出错',
        pause_restarted: 'iVnc 重启过，点“继续”接着做',
        act_acquire: '正在取得控制权', act_fetch: '正在读取画面', act_model: '正在等待模型', act_wait: '正在等待', act_settle: '正在等待画面稳定',
        act_switch: name => `正在切换到 ${name}`, act_start: name => `正在启动 ${name}`, act_apps: () => '正在查看应用列表',
        cmd_switch: name => `切换到 ${name}`, cmd_start: name => `启动 ${name}`, cmd_apps: '查看应用列表',
        act_close: name => `正在关闭 ${name}`, cmd_close: name => `关闭 ${name}`,
        cmd_draw: label => `标注：${label}`, draw_circle: '圆圈', draw_box: '方框', draw_arrow: '箭头', draw_clear: '清除标注',
        cmd_click: label => label ? `点击 ${label}` : '点击', cmd_move: label => label ? `移动光标到 ${label}` : '移动光标',
        cmd_drag: label => label ? `拖动 ${label}` : '拖动', cmd_scroll: label => label ? `滚动 ${label}` : '滚动',
        cmd_type: '输入文字', cmd_key: '按键', cmd_wait: '等待', cmd_look: '查看画面', cmd_zoom: '放大查看', cmd_note: '记录',
        cmd_ask: '提问', cmd_done: '完成', cmd_round: '模型未给出有效命令',
        result_ok: '完成', result_stale: '画面已变化', result_unknown: '结果未知', result_skipped: '已跳过', result_interrupted: '已中断',
        result_completed: '完成', result_preempted: partial => partial ? '被接管（部分输入）' : '被接管', result_rejected: '被拒绝',
        reject_busy: '应用正忙', reject_timeout: '操作超时', reject_delivery_failed: '输入未能送达', reject_focus_changed: '输入焦点已变化',
        reject_no_focus: '应用中没有输入焦点', reject_lease_ended: '控制权已结束', reject_invalid_button: '按键无效',
        time_picture: '图片', time_request: '请求', time_headers: '响应头', time_first_text: '首个文字', time_first_command: '首条命令', time_command_result: '首个结果', time_next_change: '下次变化',
    },
    en: {
        pair: (name, value) => `${name}: ${value}`,
        tool: 'AI operation', settings: 'Settings', send: 'Send', sending: 'Sending…', close: 'Close',
        history: 'History', taskDetails: 'Task details', back: 'Back', delete: 'Delete', clear: 'Clear', confirmClear: 'Confirm clear',
        done: 'Done', stopped: 'Stopped', loading: 'Loading…', emptyHistory: 'No task history yet',
        loadFailed: 'Could not load task history', deleteFailed: 'Could not delete task history', retry: 'Retry',
        pause: 'Pause', resume: 'Resume', stop: 'Stop', view: 'View', desktop: 'Desktop',
        operate: name => `Operate: ${name}`, noApplicationYet: 'No application yet', addInstruction: 'Add instructions:', answer: 'Answer:',
        inputPlaceholder: 'Describe what AI should do…', sayPlaceholder: 'Add instructions or a correction…', answerPlaceholder: 'Enter an answer; sending continues the task…',
        connecting: 'Connection lost; reconnecting…', connected: 'Connected', stepCount: n => `${n} ${n === 1 ? 'step' : 'steps'}`, stepsTitle: 'Steps',
        tokens: (input, cached, output) => `Tokens: input ${input} · cached ${cached} · output ${output}`,
        timingTitle: 'Last round timing', noSteps: 'No completed steps yet.', requestTitle: 'Original instruction',
        taskRunning: 'Task is running', taskPaused: 'Task paused', taskDone: 'Task done', taskStopped: 'Task stopped',
        taskEndedKeep: 'The task ended before the message arrived; the text was kept in the input box.', elapsed: value => `Took ${value}`,
        target_none: 'No application is running here', target_choose: 'Open one application tab first',
        target_remote: 'Remote applications cannot be operated by AI', target_cli: 'CLI applications cannot be operated by AI', target_service: 'Services cannot be operated by AI',
        target_miao: 'The built-in service cannot be operated by AI', target_not_running: 'The application is not running', target_not_worker: 'The application is not running in its own worker',
        target_unknown: 'The application no longer exists', target_unavailable: 'Applications cannot be operated on this instance', target_invalid: 'The operation target is invalid',
        agent_not_configured: 'No model is configured', task_running: 'Another task is already running', task_ended: 'The task has ended',
        no_task: 'There is no task', text_invalid: 'Instructions must be 1–8000 characters', invalid_message: 'Invalid control message', disconnected: 'Not connected', conversation_unknown: 'The conversation does not exist or was deleted',
        pause_takeover: 'You took over', pause_user: 'Paused manually', pause_question: 'Your answer is needed',
        pause_limit: 'A task limit was reached; resuming adds one more allowance', pause_stuck: 'The task is making no progress', pause_error: 'Task error',
        pause_restarted: 'iVnc restarted. Select Resume to continue.',
        act_acquire: 'Taking control', act_fetch: 'Reading the screen', act_model: 'Waiting for the model', act_wait: 'Waiting', act_settle: 'Waiting for the screen to settle',
        act_switch: name => `Switching to ${name}`, act_start: name => `Starting ${name}`, act_apps: () => 'Viewing the application list',
        cmd_switch: name => `Switch to ${name}`, cmd_start: name => `Start ${name}`, cmd_apps: 'View the application list',
        act_close: name => `Closing ${name}`, cmd_close: name => `Close ${name}`,
        cmd_draw: label => `Mark: ${label}`, draw_circle: 'Circle', draw_box: 'Box', draw_arrow: 'Arrow', draw_clear: 'Clear marks',
        cmd_click: label => label ? `Click ${label}` : 'Click', cmd_move: label => label ? `Move to ${label}` : 'Move pointer',
        cmd_drag: label => label ? `Drag ${label}` : 'Drag', cmd_scroll: label => label ? `Scroll ${label}` : 'Scroll',
        cmd_type: 'Type text', cmd_key: 'Press keys', cmd_wait: 'Wait', cmd_look: 'Look at the screen', cmd_zoom: 'Zoom in', cmd_note: 'Note',
        cmd_ask: 'Ask', cmd_done: 'Done', cmd_round: 'The model produced no valid command',
        result_ok: 'ok', result_stale: 'screen changed', result_unknown: 'unknown', result_skipped: 'skipped', result_interrupted: 'interrupted',
        result_completed: 'completed', result_preempted: partial => partial ? 'preempted after partial input' : 'preempted', result_rejected: 'rejected',
        reject_busy: 'the application was busy', reject_timeout: 'the action timed out', reject_delivery_failed: 'input delivery failed', reject_focus_changed: 'the input focus changed',
        reject_no_focus: 'no input focus in the application', reject_lease_ended: 'control ended', reject_invalid_button: 'invalid button',
        time_picture: 'picture', time_request: 'request', time_headers: 'headers', time_first_text: 'first text', time_first_command: 'first command', time_command_result: 'first result', time_next_change: 'next change',
    },
};

const tr = key => STRINGS[getLang()][key];
const ended = task => task && (task.state === 'done' || task.state === 'stopped');
const live = task => task && !ended(task);
const fmtNumber = value => Number.isFinite(value) ? String(value) : '—';

function durationText(seconds) {
    const total = Math.max(0, Math.round(Number(seconds) || 0));
    const minutes = Math.floor(total / 60), rest = total % 60;
    if (getLang() === 'zh') return minutes ? `${minutes} 分 ${rest} 秒` : `${rest} 秒`;
    return minutes ? `${minutes} min ${rest} s` : `${rest} s`;
}

function quotedLabel(text) {
    const match = /"((?:\\.|[^"])*)"\s*$/.exec(text || '');
    return match ? match[1].replace(/\\(["\\])/g, '$1') : '';
}

function commandText(kind, text) {
    const first = String(text || '').split(/\s+/, 1)[0].toLowerCase();
    const name = kind && kind !== 'command' ? kind : first;
    const label = quotedLabel(text);
    const key = `cmd_${name}`;
    const value = STRINGS[getLang()][key];
    if (name === 'draw') return value(label || tr(`draw_${text.split(/\s+/)[1]}`) || text);
    if (typeof value === 'function') return value(label);
    if (value) {
        if (name === 'type') {
            const count = /type\s+(\d+)\s+characters/.exec(text || '')?.[1];
            return count && getLang() === 'zh' ? `输入 ${count} 个字符` : count ? `Type ${count} characters` : value;
        }
        if (name === 'key' && text) return `${value} ${text.replace(/^key\s+/, '')}`;
        return value;
    }
    return text || '';
}

function activityText(activity) {
    if (!activity) return tr('taskRunning');
    if (activity.kind === 'command') return commandText('', activity.label || '');
    if (activity.kind === 'app') {
        const label = activity.label || '';
        const command = label.split(/\s+/, 1)[0];
        const describe = tr(`act_${command}`);
        if (typeof describe === 'function') return describe(quotedLabel(label));
    }
    const text = tr(`act_${activity.kind}`);
    return typeof text === 'string' ? text : tr('taskRunning');
}

function pauseText(task) {
    const text = tr(`pause_${task.reason}`) || tr('taskPaused');
    return task.reason === 'error' && task.detail ? tr('pair')(text, task.detail) : text;
}

function errorText(error) {
    const code = error?.code || '';
    const translated = code && STRINGS[getLang()][code];
    if (typeof translated === 'string') return translated;
    return error?.message || translated || code || tr('invalid_message');
}

function resultParts(result) {
    if (typeof result === 'string') return [result, null];
    if (result && typeof result === 'object') {
        const [key, value] = Object.entries(result)[0] || ['unknown', null];
        return [key, value];
    }
    return ['unknown', null];
}

function resultText(result) {
    const [kind, detail] = resultParts(result);
    if (kind === 'preempted') return tr('result_preempted')(!!detail?.partial);
    if (kind === 'rejected') {
        const translated = tr(`reject_${detail}`) || (detail?.startsWith('target_') && tr(detail));
        return detail ? tr('pair')(tr('result_rejected'), translated || detail) : tr('result_rejected');
    }
    return tr(`result_${kind}`) || kind;
}

function resultBad(result) {
    const [kind] = resultParts(result);
    return !['ok', 'completed'].includes(kind);
}

function timingText(timing) {
    if (!timing) return '';
    const fields = [
        ['picture_ready', 'time_picture'], ['request_sent', 'time_request'], ['response_headers', 'time_headers'],
        ['first_text', 'time_first_text'], ['first_command_complete', 'time_first_command'],
        ['first_command_result', 'time_command_result'], ['next_change', 'time_next_change'],
    ];
    const present = fields.filter(([field]) => Number.isFinite(timing[field]));
    if (!present.length) return '';
    const base = timing[present[0][0]];
    return present.map(([field, key]) => `${tr(key)} ${(timing[field] - base).toFixed(1)} s`).join(' · ');
}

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
    root.setAttribute('aria-label', STRINGS[getLang()].tool);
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
    const historyButton = document.createElement('button');
    historyButton.type = 'button';
    historyButton.className = 'agent-small-button agent-history-link';
    const settingsButton = document.createElement('button');
    settingsButton.type = 'button';
    settingsButton.className = 'agent-settings-link';
    titleRow.append(title, historyButton, settingsButton);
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
