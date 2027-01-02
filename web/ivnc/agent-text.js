import { getLang } from './lib/i18n.js?v=1';

const STRINGS = {
    zh: {
        pair: (name, value) => `${name}：${value}`,
        tool: 'AI 操作', settings: '设置', send: '发送', sending: '发送中…', close: '关闭',
        assistants: '连接其他 AI 助手', imEntry: '在聊天软件里使用', fromAssistant: name => '来自 ' + name, fromTelegram: '来自 Telegram', fromWechat: '来自微信',
        newTalk: '新对话', list: '对话列表', page: '在新页面打开', back: '返回',
        delete: '删除', clear: '清空', confirmClear: '确认清空', confirmDelete: name => `删除对话“${name}”及其中的所有任务？`,
        loading: '加载中…', emptyHistory: '还没有对话', listFailed: '无法加载对话列表。', deleteFailed: '删除失败', retry: '重试',
        missing: '对话不存在或已删除，已打开新对话。', stopFirst: '请先停止任务，再删除对话。',
        startIn: name => name ? `在 ${name} 中操作` : '从应用列表开始', noApplicationYet: '尚未选择应用',
        pause: '暂停', resume: '继续', stop: '停止', view: '查看', desktop: '桌面',
        running: '进行中', paused: '已暂停', done: '已完成', stopped: '已停止', question: '等你回答',
        respond: '回答', screenDone: '已在屏幕上处理好，继续', screenReply: '我已在屏幕上处理好，请继续。',
        permission: (name, label, repeat) => repeat ? `${name} 已经点过一次「${label}」，现在想再点一次。可以吗？`
            : `${name} 想点击「${label}」。可以吗？`, yes: '可以', no: '不要', recommended: '推荐',
        notify: '有事时弹出通知', sound: '有事时响提示音', noPermission: '浏览器没有允许通知，改用提示音',
        connecting: '连接中断，正在重连…', stepCount: n => `${n} 步`, stepsTitle: '步骤', yesterday: '昨天',
        tokens: (input, cached, output) => `Token：输入 ${input} · 缓存 ${cached} · 输出 ${output}`,
        timingTitle: '最后一轮计时', noSteps: '还没有已完成的步骤。',
        taskRunning: '任务正在运行', taskPaused: '任务已暂停', taskDone: '任务已完成', taskStopped: '任务已停止',
        target_remote: '远程应用不能由 AI 操作', target_cli: 'CLI 应用不能由 AI 操作', target_service: '后台服务不能由 AI 操作',
        target_miao: '内置服务不能由 AI 操作', target_not_running: '应用未运行', target_not_worker: '应用未在独立工作进程中运行',
        target_unknown: '应用已经不存在', target_unavailable: '此实例不能操作应用', target_invalid: '无法识别操作目标',
        agent_not_configured: '尚未配置模型', task_running: '已有另一个任务正在运行', task_ended: '任务已结束',
        agent_engine_invalid: '当前模型设置无法使用，请在设置里检查。',
        no_task: '当前没有任务', text_invalid: '指令需为 1–8000 个字符', invalid_message: '控制消息无效', disconnected: '连接未建立',
        image_limit: '图片太多：每条消息最多 4 张，每个任务最多 12 张', image_invalid: '无法读取这张图片', image_upload: '图片上传失败，请重试', image_missing: '图片已失效，请重新发送', conversation_unknown: '对话不存在或已删除',
        pause_takeover: '你接手了操作', pause_user: '已手动暂停', pause_question: '需要你的回答',
        pause_limit: '达到任务上限，继续会追加一份额度', pause_stuck: '操作连续没有进展', pause_error: '任务出错',
        pause_no_window: name => `${name} 已启动，但一直没有显示窗口`,
        pause_unreachable: site => `无法访问 ${site}`,
        pause_restarted: 'iVnc 重启过，点“继续”接着做',
        openSettings: '打开设置', serviceMessage: '服务原话',
        error_auth: 'Key、权限或接口地址不对，请在设置里检查，改好后点“继续”。',
        error_not_found: '接口地址或模型名不存在，请在设置里检查，改好后点“继续”。',
        error_rejected: '模型服务拒绝了请求，可能是模型不能看图或模型名不对。请在设置里点“测试模型”查看原因。',
        error_config: '接口地址或 API 格式可能不对，请在设置里检查，改好后点“继续”。',
        error_connect: '连不上模型服务。请检查网络和接口地址，然后点“继续”。',
        error_rate_limited: '请求太多或额度用完了。稍后点“继续”，或检查账户额度。',
        error_server: '模型服务暂时出错，稍后点“继续”再试。',
        error_timeout: '模型服务太久没有回复，稍后点“继续”再试。',
        error_interrupted: '模型的回复中途断开，稍后点“继续”再试。',
        error_app_closed: '应用被关闭了。点“继续”，AI 会在需要时尝试重新打开应用。',
        recent: '最近的操作', looking: '正在看画面，准备下一步', waiting: '正在等画面变化',
        slowModel: time => `模型还没有回复，已等 ${time}`,
        openSite: site => `打开 ${site}`,
        cmd_open: '打开网址',
        cmd_switch: name => `切换到 ${name}`, cmd_start: name => `启动 ${name}`, cmd_apps: '查看应用列表', cmd_ivnc: '查看 iVnc 自己的任务、记忆和聊天连接',
        cmd_readall: '读取整页文字',
        cmd_skill: name => `查看技能 “${name}”`,
        cmd_close: name => `关闭 ${name}`,
        cmd_draw: label => `标注：${label}`, draw_circle: '圆圈', draw_box: '方框', draw_arrow: '箭头', draw_clear: '清除标注',
        cmd_click: label => label ? `点击 ${label}` : '点击', cmd_move: label => label ? `移动光标到 ${label}` : '移动光标',
        cmd_drag: label => label ? `拖动 ${label}` : '拖动', cmd_scroll: '滚动',
        cmd_scroll_down: '向下滚动', cmd_scroll_up: '向上滚动', cmd_scroll_left: '向左滚动', cmd_scroll_right: '向右滚动',
        cmd_type: '输入文字', cmd_key: '按', cmd_replacetab: '新建空标签页并关闭当前页', cmd_wait: '等待', cmd_look: '查看画面', cmd_zoom: '放大查看', cmd_note: '记录',
        cmd_ask: '提问', cmd_done: '完成', cmd_round: '看了画面，没有操作',
        result_stale: '没有执行，画面刚变了', result_unknown: '结果未知', result_skipped: '已跳过', result_interrupted: '已中断',
        result_preempted: partial => partial ? '被接管（部分输入）' : '被接管', result_rejected: '没有执行',
        reject_unknown_app: '找不到这个应用', reject_close_current: '无法关闭当前应用',
        reject_busy: '应用正忙', reject_timeout: '操作超时', reject_delivery_failed: '输入未能送达', reject_focus_changed: '输入焦点已变化',
        reject_no_focus: '应用中没有输入焦点', reject_lease_ended: '控制权已结束', reject_invalid_button: '按键无效',
        reject_picture_button: '要点的按钮只在图片里，无法点击',
        time_picture: '图片', time_request: '请求', time_headers: '响应头', time_first_text: '首个文字', time_first_command: '首条命令', time_command_result: '首个结果', time_next_change: '下次变化',
    },
    en: {
        pair: (name, value) => `${name}: ${value}`,
        tool: 'AI operation', settings: 'Settings', send: 'Send', sending: 'Sending…', close: 'Close',
        assistants: 'Connect AI assistants', imEntry: 'Use in a chat app', fromAssistant: name => 'From ' + name, fromTelegram: 'From Telegram', fromWechat: 'From WeChat',
        newTalk: 'New conversation', list: 'Conversations', page: 'Open as page', back: 'Back',
        delete: 'Delete', clear: 'Clear', confirmClear: 'Confirm clear', confirmDelete: name => `Delete “${name}” and all its tasks?`,
        loading: 'Loading…', emptyHistory: 'No conversations yet', listFailed: 'Could not load conversations.', deleteFailed: 'Could not delete conversation', retry: 'Retry',
        missing: 'Conversation not found. Opened a new conversation.', stopFirst: 'Stop the task before deleting this conversation.',
        startIn: name => name ? `Working in ${name}` : 'Starting from the application list', noApplicationYet: 'No application yet',
        pause: 'Pause', resume: 'Resume', stop: 'Stop', view: 'View', desktop: 'Desktop',
        running: 'Running', paused: 'Paused', done: 'Done', stopped: 'Stopped', question: 'Waiting for you',
        respond: 'Answer', screenDone: 'Done on the screen, go on', screenReply: 'I have done it on the screen. Please go on.',
        permission: (name, label, repeat) => repeat ? `${name} already clicked “${label}” once and wants to click it again. Is that OK?`
            : `${name} wants to click “${label}”. Is that OK?`, yes: 'Yes', no: 'No', recommended: 'Recommended',
        notify: 'Show a notification when the AI needs you or is done', sound: 'Play a sound when the AI needs you or is done',
        noPermission: 'The browser did not allow notifications. Using sound instead.',
        connecting: 'Connection lost; reconnecting…', stepCount: n => `${n} ${n === 1 ? 'step' : 'steps'}`, stepsTitle: 'Steps', yesterday: 'Yesterday',
        tokens: (input, cached, output) => `Tokens: input ${input} · cached ${cached} · output ${output}`,
        timingTitle: 'Last round timing', noSteps: 'No completed steps yet.',
        taskRunning: 'Task is running', taskPaused: 'Task paused', taskDone: 'Task done', taskStopped: 'Task stopped',
        target_remote: 'Remote applications cannot be operated by AI', target_cli: 'CLI applications cannot be operated by AI', target_service: 'Services cannot be operated by AI',
        target_miao: 'The built-in service cannot be operated by AI', target_not_running: 'The application is not running', target_not_worker: 'The application is not running in its own worker',
        target_unknown: 'The application no longer exists', target_unavailable: 'Applications cannot be operated on this instance', target_invalid: 'The operation target is invalid',
        agent_not_configured: 'No model is configured', task_running: 'Another task is already running', task_ended: 'The task has ended',
        agent_engine_invalid: 'The model configuration is invalid. Check it in Settings.',
        no_task: 'There is no task', text_invalid: 'Instructions must be 1–8000 characters', invalid_message: 'Invalid control message', disconnected: 'Not connected',
        image_limit: 'Too many pictures: up to 4 per message and 12 per task', image_invalid: 'This picture could not be read', image_upload: 'The picture could not be uploaded. Please try again.', image_missing: 'The picture is no longer available. Please send it again.', conversation_unknown: 'The conversation does not exist or was deleted',
        pause_takeover: 'You took over', pause_user: 'Paused manually', pause_question: 'Your answer is needed',
        pause_limit: 'A task limit was reached; resuming adds one more allowance', pause_stuck: 'The task is making no progress', pause_error: 'Task error',
        pause_no_window: name => `${name} started but never showed a window`,
        pause_unreachable: site => `${site} cannot be reached`,
        pause_restarted: 'iVnc restarted. Select Resume to continue.',
        openSettings: 'Open settings', serviceMessage: 'Service message',
        error_auth: 'The key, its permissions or the base URL is wrong. Check them in Settings, save your changes, then select Resume.',
        error_not_found: 'The base URL or model name was not found. Check both in Settings, save your changes, then select Resume.',
        error_rejected: 'The model service rejected the request. The model may not support images or its name may be wrong. Select Test model in Settings to find out why.',
        error_config: 'The base URL or API format may be incorrect. Check both in Settings, save your changes, then select Resume.',
        error_connect: 'Could not connect to the model service. Check your network and base URL, then select Resume.',
        error_rate_limited: 'Too many requests or no quota left. Select Resume later or check your account quota.',
        error_server: 'The model service has a temporary problem. Select Resume to try again later.',
        error_timeout: 'The model took too long to reply. Select Resume to try again later.',
        error_interrupted: 'The model’s reply was cut off. Select Resume to try again later.',
        error_app_closed: 'The app was closed. Select Resume and the AI will try to reopen it if needed.',
        recent: 'Recent actions', looking: 'Looking at the screen for the next step', waiting: 'Waiting for the screen to change',
        slowModel: time => `No reply from the model yet, waited ${time}`,
        openSite: site => `Open ${site}`,
        cmd_open: 'Open address',
        cmd_switch: name => `Switch to ${name}`, cmd_start: name => `Start ${name}`, cmd_apps: 'View the application list', cmd_ivnc: "View iVnc's own tasks, memories and chats",
        cmd_readall: 'Read full page text',
        cmd_skill: name => `Read skill “${name}”`,
        cmd_close: name => `Close ${name}`,
        cmd_draw: label => `Mark: ${label}`, draw_circle: 'Circle', draw_box: 'Box', draw_arrow: 'Arrow', draw_clear: 'Clear marks',
        cmd_click: label => label ? `Click ${label}` : 'Click', cmd_move: label => label ? `Move to ${label}` : 'Move pointer',
        cmd_drag: label => label ? `Drag ${label}` : 'Drag', cmd_scroll: 'Scroll',
        cmd_scroll_down: 'Scroll down', cmd_scroll_up: 'Scroll up', cmd_scroll_left: 'Scroll left', cmd_scroll_right: 'Scroll right',
        cmd_type: 'Type text', cmd_key: 'Press', cmd_replacetab: 'Replace the tab with an empty tab', cmd_wait: 'Wait', cmd_look: 'Look at the screen', cmd_zoom: 'Zoom in', cmd_note: 'Note',
        cmd_ask: 'Ask', cmd_done: 'Done', cmd_round: 'Looked at the screen, no action',
        result_stale: 'Not done, the screen had just changed', result_unknown: 'unknown', result_skipped: 'skipped', result_interrupted: 'interrupted',
        result_preempted: partial => partial ? 'preempted after partial input' : 'preempted', result_rejected: 'Not done',
        reject_unknown_app: 'Unknown application', reject_close_current: 'Cannot close the current application',
        reject_busy: 'the application was busy', reject_timeout: 'the action timed out', reject_delivery_failed: 'input delivery failed', reject_focus_changed: 'the input focus changed',
        reject_no_focus: 'no input focus in the application', reject_lease_ended: 'control ended', reject_invalid_button: 'invalid button',
        reject_picture_button: 'The button is only part of a picture',
        time_picture: 'picture', time_request: 'request', time_headers: 'headers', time_first_text: 'first text', time_first_command: 'first command', time_command_result: 'first result', time_next_change: 'next change',
    },
};

const tr = key => STRINGS[getLang()][key];
const ended = task => task && (task.state === 'done' || task.state === 'stopped');
const live = task => task && !ended(task);
export const asking = task => task?.state === 'paused' && (task.reason === 'question' || !!task.question);
export const questionText = task => task.permission_click && task.assistant
    ? tr('permission')(task.assistant.name, task.permission_click, task.permission_repeat) : task.question;
export const choicesText = task => (task.choices || [])
    .map((choice, i) => i ? choice : `${choice} (${tr('recommended')})`).join(' / ');
export const stateText = task => tr(asking(task) ? 'question' : task.state);
const fmtNumber = value => Number.isFinite(value) ? String(value) : '—';

function durationText(seconds) {
    const total = Math.max(0, Math.round(Number(seconds) || 0));
    const minutes = Math.floor(total / 60), rest = total % 60;
    if (getLang() === 'zh') return minutes ? `${minutes} 分 ${rest} 秒` : `${rest} 秒`;
    return minutes ? `${minutes} min ${rest} s` : `${rest} s`;
}

export function createEndTimeFormatter(now = new Date()) {
    const lang = getLang();
    const today = now.toDateString();
    const yesterday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1).toDateString();
    const time = { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' };
    const monthDay = { ...time, month: 'short', day: 'numeric' };
    const clock = new Intl.DateTimeFormat(lang, time);
    const thisYear = new Intl.DateTimeFormat(lang, monthDay);
    const otherYear = new Intl.DateTimeFormat(lang, { ...monthDay, year: 'numeric' });
    const full = new Intl.DateTimeFormat(lang, { dateStyle: 'full', timeStyle: 'medium', hourCycle: 'h23' });
    return {
        today,
        format(endedAt) {
            if (!Number.isSafeInteger(endedAt)) return null;
            const date = new Date(endedAt);
            // Also reject out-of-range dates and seconds mistaken for milliseconds.
            if (!Number.isFinite(date.getTime()) || date.getFullYear() <= 1970) return null;
            const day = date.toDateString();
            const text = day === today ? clock.format(date)
                : day === yesterday ? tr('yesterday') + ' ' + clock.format(date)
                : date.getFullYear() === now.getFullYear() ? thisYear.format(date) : otherYear.format(date);
            return { text, dateTime: date.toISOString(), title: full.format(date) };
        },
    };
}

function quotedLabel(text) {
    const match = /"(.*)"\s*$/s.exec(text || '');
    return match ? match[1].replace(/\\(["\\])/g, '$1') : '';
}

function commandText(kind, text, site) {
    if (site) return tr('openSite')(site);
    const first = String(text || '').split(/\s+/, 1)[0].toLowerCase();
    const name = kind && kind !== 'command' ? kind : first;
    const label = quotedLabel(text);
    const key = `cmd_${name}`;
    const value = STRINGS[getLang()][key];
    if (name === 'draw') return value(label || tr(`draw_${text.split(/\s+/)[1]}`) || text);
    if (name === 'scroll') {
        const direction = /^scroll\s+(?:\S+\s+\S+\s+)?(down|up|left|right)\b/.exec(text)?.[1];
        return [tr(`cmd_scroll_${direction}`) || value, label].filter(Boolean).join(' ');
    }
    if (typeof value === 'function') return value(label);
    if (value) {
        if (name === 'type') {
            const count = /type\s+(\d+)\s+characters/.exec(text || '')?.[1];
            return count && getLang() === 'zh' ? `输入 ${count} 个字符` : count ? `Type ${count} characters` : value;
        }
        if (name === 'key' && text) {
            const keys = text.replace(/^key\s+/, '').split('+').map(part => part.charAt(0).toUpperCase() + part.slice(1));
            return `${value} ${keys.join('+')}`;
        }
        return value;
    }
    return text || '';
}

export const taskError = task => task?.state === 'paused' && task.reason === 'error' && task.error?.kind;
export const showSettings = task => ['auth', 'not_found', 'rejected', 'config', 'protocol', 'connect', 'rate_limited'].includes(taskError(task));

function pauseText(task) {
    const kind = taskError(task);
    if (kind) return tr(`error_${kind === 'protocol' ? 'config' : kind}`) || tr('pause_error');
    if (task.reason === 'stuck') {
        if (task.detail === 'the button is only in a picture') return tr('reject_picture_button');
        const match = /^(.+) started but never showed a window$/s.exec(task.detail);
        if (match) return tr('pause_no_window')(match[1]);
        const unreachable = /^(\S+) cannot be reached$/.exec(task.detail);
        if (unreachable) return tr('pause_unreachable')(unreachable[1]);
    }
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

function stepFailure(step) {
    const [kind, detail] = resultParts(step.result);
    if (step.kind === 'round' || kind === 'ok' || kind === 'completed') return '';
    if (kind === 'preempted') return tr('result_preempted')(!!detail?.partial);
    if (kind === 'rejected') {
        if (!detail || /^not (switched|closed|done):/.test(detail)) return tr('result_rejected');
        const reason = detail.startsWith('Unknown application') ? tr('reject_unknown_app')
            : detail.startsWith('Application is not running') ? tr('target_not_running')
            : detail.startsWith('Cannot close the current application') ? tr('reject_close_current')
            : tr(`reject_${detail}`) || (detail.startsWith('target_') && tr(detail)) || detail;
        return tr('pair')(tr('result_rejected'), reason);
    }
    return tr(`result_${kind}`) || kind;
}

const acting = activity => activity?.kind === 'command' || activity?.kind === 'app';

function recentActions({ state, steps = [], activity }) {
    const rows = [];
    const pending = state === 'running' && acting(activity) && activity.label
        && (activity.label !== steps.at(-1)?.text || activity.site !== steps.at(-1)?.site);
    if (pending) {
        rows.push({ text: commandText('', activity.label, activity.site), pending: true });
    }
    for (let i = steps.length - 1; i >= 0; i--) {
        const step = steps[i];
        if (step.kind === 'round') continue;
        const failure = stepFailure(step);
        if (step.kind === 'key' && !failure) {
            const next = steps[i + 1] || (pending && activity);
            if (next?.site && /^key (ctrl\+l|alt\+d|f6)$/i.test(step.text)) continue;
            if (steps[i - 1]?.kind === 'type' && /^key enter$/i.test(step.text)) continue;
        }
        const text = commandText(step.kind, step.text, step.site);
        const last = rows[0];
        if (last && !last.pending && last.text === text && !!last.failure === !!failure) {
            last.count++;
        } else {
            if (rows.length === 3) break;
            rows.unshift({ text, failure, count: 1 });
        }
    }
    for (const row of rows) {
        if (row.failure) row.text += ' · ' + row.failure;
    }
    return rows;
}

function createActivity(client, onTick) {
    let phase, timer;
    const elapsed = () => (phase.offline ?? performance.now()) - phase.start;
    function schedule() {
        const ms = elapsed();
        timer = setTimeout(() => {
            schedule();
            onTick();
        }, Math.ceil(ms < 10000 ? 10000 - ms : 1000 - ms % 1000));
    }
    const unstate = client.onState(({ task, connected }) => {
        if (!connected) {
            if (phase) phase.offline = performance.now();
            clearTimeout(timer);
            return;
        }
        const model = task?.state === 'running' && task.activity?.kind === 'model';
        const step = task?.steps?.at(-1)?.number ?? task?.step_count ?? 0;
        if (model && phase?.id === task.id && phase.step === step) {
            if (phase.offline == null) return;
            phase.start += performance.now() - phase.offline;
            phase.offline = null;
        } else {
            clearTimeout(timer);
            phase = model ? { id: task.id, step, start: performance.now() } : null;
        }
        if (phase) schedule();
    });
    function slowText() {
        const seconds = phase && Math.floor(elapsed() / 1000);
        return seconds >= 10 ? tr('slowModel')(durationText(seconds)) : '';
    }
    return {
        status(task, previous) {
            if (acting(task.activity)) return previous || tr('looking');
            return slowText() || tr(task.activity?.kind === 'wait' ? 'waiting' : 'looking');
        },
        capsule: task => slowText() || recentActions(task).at(-1)?.text || tr('looking'),
        destroy() {
            clearTimeout(timer);
            unstate();
        },
    };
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

export { tr, ended, live, fmtNumber, durationText, commandText, recentActions, createActivity, pauseText, errorText, stepFailure, timingText };
