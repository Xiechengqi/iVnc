import { getLang } from './lib/i18n.js?v=1';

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

export { tr, ended, live, fmtNumber, durationText, commandText, activityText, pauseText, errorText, resultText, resultBad, timingText };
