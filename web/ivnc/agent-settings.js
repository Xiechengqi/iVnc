import { getLang, onLangChange } from './lib/i18n.js?v=1';
import styles from './agent-settings.css?inline';

const RECOMMENDED = { api: 'responses', base_url: 'https://api.deepseek.com/v1', model: 'deepseek-flash', effort: 'none' };

const STRINGS = {
    zh: {
        tab: 'AI 操作', title: '模型', hint: '任务运行时，所操作应用的画面会持续发送给这里填写的服务。没有任务时不发送。',
        recommendation: `推荐：DeepSeek ${RECOMMENDED.model}，响应快。屏幕画面会发送给 DeepSeek。`, fillRecommended: '填入推荐设置',
        api: '接口格式', apiChat: 'OpenAI Chat Completions', apiResponses: 'OpenAI Responses',
        baseUrl: '接口地址', key: 'Key', keySaved: '已保存', keyEmpty: '没有鉴权的服务可留空', removeKey: '删除 Key',
        insecure: '当前页面不是 HTTPS，填写的 Key 会明文经过网络。',
        model: '模型', mode: '操作方式', careful: '谨慎：每次一步，做完再看', balanced: '均衡', fast: '快速：一次多步',
        more: '更多设置', proxy: '代理', effort: '思考强度', effortHint: '留空则不发送这个参数',
        coordinates: '坐标方式', normalized: '0–1000 网格', pixels: '图片像素', maxSide: '图片最长边（768–2048）',
        instructions: '每次任务都附带的说明', maxSteps: '单次任务最多步数（1–1000）', maxMinutes: '单次任务最长分钟数（1–240）',
        save: '保存', saving: '正在保存…', saved: '已保存。', startAI: '开始使用 AI', loading: '正在加载…', dirty: '有未保存的改动',
        test: '测试模型', stopTest: '停止测试', testTitle: '测试结果', testing: '正在测试…', testStopped: '测试已停止。', testBroken: '连接中断，测试没有完成。',
        network: '请求失败，请检查网络后重试。', unavailable: '控制台已禁用，不能在这里修改 AI 操作的设置。',
        test_running: '已有一个测试正在运行。', key_required: '接口地址变了，请重新填写 Key。', required: '请先填写接口地址和模型。',
        agent_base_url_invalid: '接口地址应以 http:// 或 https:// 开头，不能包含账号、参数或 #。', agent_proxy_invalid: '代理地址无效。不支持在地址里写账号和密码。',
        agent_max_side_invalid: '图片最长边应为 768–2048。', agent_max_steps_invalid: '步数应为 1–1000。', agent_max_minutes_invalid: '分钟数应为 1–240。',
        agent_instructions_invalid: '附带的说明最多 4000 个字。',
        connectOk: '能连接，模型有回复', connectBad: '没有连接成功', hint_container: '这里的 localhost 指容器自己，不是运行它的主机。',
        visionOk: '能看图', visionBad: '没有读对图片里的数字 {expected}，模型回答：{reply}', visionFail: '图片请求失败',
        coordinatesOk: '真实界面上 {total} 个按钮点中 {hits} 个', coordinatesBad: '模型没有给出点击命令，回复为“{reply}”', coordinatesFail: '点击测试失败',
        coordinatesWarning: '。这个模型经常点不中小按钮。', coordinatesChanged: '坐标方式已改为{coordinates}，保存后生效。',
        contextOk: '较长的内容没有被截断', contextBad: '较长的内容开头丢失，服务可能截断了输入。使用 Ollama 时请调大 num_ctx 或 OLLAMA_CONTEXT_LENGTH', contextFail: '长内容测试失败',
        effortOk: '可用的最低思考强度：{effort}', effortNone: '不支持设置思考强度', effortFail: '思考强度测试失败',
        speed: '首条命令 {time} 秒，最慢 {slowest} 秒', speedExtra: '，其中图片多花 {extra} 秒', speedMissing: '；{count} 次回复里没有命令', speedErrors: '；{count} 次失败', speedFail: '速度测试失败',
        suggestion: '建议将思考强度设为 {effort}。', effortBlank: '建议将思考强度留空。', useSuggestion: '填入建议值',
        auth: 'Key 无效或没有权限', not_found: '接口地址或模型名不存在', rejected: '服务拒绝了请求', rate_limited: '请求过于频繁或额度用完', server: '服务出错', timeout: '等待超时', connect: '无法连接', protocol: '回复的格式无法识别', interrupted: '回复中途断开', config: '配置无效',
    },
    en: {
        tab: 'AI operation', title: 'Model', hint: 'While a task runs, pictures of the application it operates are sent to the service entered here. Nothing is sent without a task.',
        recommendation: `We recommend ${RECOMMENDED.model} for fast replies. Screenshots are sent to DeepSeek.`, fillRecommended: 'Fill in recommended settings',
        api: 'API format', apiChat: 'OpenAI Chat Completions', apiResponses: 'OpenAI Responses',
        baseUrl: 'Base URL', key: 'Key', keySaved: 'Saved', keyEmpty: 'Leave empty if the service needs none', removeKey: 'Remove key',
        insecure: 'This page is not served over HTTPS. The key you enter crosses the network unencrypted.',
        model: 'Model', mode: 'Working style', careful: 'Careful: one step, then look', balanced: 'Balanced', fast: 'Fast: several steps at once',
        more: 'More settings', proxy: 'Proxy', effort: 'Reasoning effort', effortHint: 'Empty: the parameter is not sent',
        coordinates: 'Coordinates', normalized: '0–1000 grid', pixels: 'Picture pixels', maxSide: 'Longest picture side (768–2048)',
        instructions: 'Instructions added to every task', maxSteps: 'Steps per task (1–1000)', maxMinutes: 'Minutes per task (1–240)',
        save: 'Save', saving: 'Saving…', saved: 'Saved.', startAI: 'Start using AI', loading: 'Loading…', dirty: 'Unsaved changes',
        test: 'Test model', stopTest: 'Stop test', testTitle: 'Test result', testing: 'Testing…', testStopped: 'The test was stopped.', testBroken: 'The connection broke before the test finished.',
        network: 'Request failed. Check your connection and retry.', unavailable: 'The console is disabled, so the AI settings cannot be changed here.',
        test_running: 'Another test is already running.', key_required: 'The base URL changed. Enter the key again.', required: 'Enter the base URL and the model first.',
        agent_base_url_invalid: 'The base URL must start with http:// or https:// and must not contain credentials, a query or #.', agent_proxy_invalid: 'The proxy address is invalid. Credentials in the address are not supported.',
        agent_max_side_invalid: 'The longest picture side must be 768–2048.', agent_max_steps_invalid: 'Steps must be 1–1000.', agent_max_minutes_invalid: 'Minutes must be 1–240.',
        agent_instructions_invalid: 'The added instructions may have at most 4000 characters.',
        connectOk: 'Connected, the model replies', connectBad: 'Not connected', hint_container: 'localhost means this container, not the machine running it.',
        visionOk: 'Can read pictures', visionBad: 'Did not read the number {expected} in the picture. The model replied: {reply}', visionFail: 'The picture request failed',
        coordinatesOk: 'Hit {hits} of {total} buttons on real pages', coordinatesBad: 'The model gave no click commands. It replied “{reply}”', coordinatesFail: 'The click test failed',
        coordinatesWarning: '. This model often misses small buttons.', coordinatesChanged: 'Coordinates changed to {coordinates} and will take effect when you save.',
        contextOk: 'Longer input is kept', contextBad: 'The beginning of a longer input was lost; the service may cut its input. With Ollama, raise num_ctx or OLLAMA_CONTEXT_LENGTH', contextFail: 'The long input test failed',
        effortOk: 'Lowest accepted reasoning effort: {effort}', effortNone: 'Reasoning effort cannot be set', effortFail: 'The reasoning effort test failed',
        speed: 'First command after {time} s, slowest {slowest} s', speedExtra: ', of which the picture took {extra} s', speedMissing: '; {count} replies had no command', speedErrors: '; {count} failed', speedFail: 'The speed test failed',
        suggestion: 'Try {effort} reasoning effort.', effortBlank: 'Leave reasoning effort blank.', useSuggestion: 'Use the suggestion',
        auth: 'The key is invalid or lacks permission', not_found: 'The address or the model does not exist', rejected: 'The service refused the request', rate_limited: 'Too many requests, or no quota left', server: 'The service failed', timeout: 'Timed out', connect: 'Cannot connect', protocol: 'The reply has an unknown format', interrupted: 'The reply broke off', config: 'Invalid configuration',
    },
};
export const agentText = key => STRINGS[getLang()][key];
const text = (key, values = {}) => agentText(key).replace(/\{(\w+)\}/g, (_, name) => String(values[name] ?? ''));
const seconds = ms => (ms / 1000).toFixed(1);
const unitName = unit => agentText(unit === 'image_pixels' ? 'pixels' : 'normalized');

const FIELDS = { api: 'api', base_url: 'base-url', model: 'model', mode: 'mode', proxy: 'proxy', effort: 'effort',
    coordinates: 'coordinates', max_side: 'max-side', instructions: 'instructions', max_steps: 'max-steps', max_minutes: 'max-minutes' };
const NUMBERS = new Set(['max_side', 'max_steps', 'max_minutes']);

function origin(url) {
    try { return new URL(url).origin; } catch { return null; }
}

// One line of the server's test, in words. `detail` may carry text of the
// model or its server, so the result is only ever shown as plain text.
export function describeTestStep(event) {
    const detail = event.detail || {}, state = event.ok ? 'ok' : 'error';
    const failure = key => {
        const status = detail.status ? ` ${detail.status}` : '';
        const reason = STRINGS.en[detail.kind] ? ` (${agentText(detail.kind)}${status})` : '';
        const hint = detail.hint ? ` ${agentText('hint_container')}` : '';
        return { state: 'error', text: `${agentText(key)}${reason}${detail.message ? `: ${detail.message}` : ''}${hint}` };
    };
    switch (event.step) {
        case 'connect': return event.ok ? { state, text: agentText('connectOk') } : failure('connectBad');
        case 'effort':
            if (!event.ok) return failure('effortFail');
            return { state, text: detail.accepted ? text('effortOk', { effort: detail.accepted }) : agentText('effortNone') };
        case 'vision':
            if (event.ok) return { state, text: agentText('visionOk') };
            return detail.kind ? failure('visionFail') : { state, text: text('visionBad', detail) };
        case 'coordinates': {
            if (detail.kind) return failure('coordinatesFail');
            if (!event.ok && !event.warning) return { state, text: text('coordinatesBad', detail) };
            const best = detail.image_pixels.hits >= detail.normalized.hits ? detail.image_pixels : detail.normalized;
            const result = text('coordinatesOk', best);
            return event.warning ? { state: 'warning', text: result + agentText('coordinatesWarning') } : { state, text: result };
        }
        case 'context':
            if (event.ok) return { state, text: agentText('contextOk') };
            return detail.kind ? failure('contextFail') : { state: 'warning', text: agentText('contextBad') };
        case 'speed': {
            const errors = detail.errors?.length || 0, command = detail.picture?.first_command_ms;
            const tail = (detail.missing_commands ? text('speedMissing', { count: detail.missing_commands }) : '') + (errors ? text('speedErrors', { count: errors }) : '');
            if (!command) return { state: 'error', text: agentText('speedFail') + tail };
            const extra = detail.picture_extra_ms?.first_command;
            return { state: event.ok ? 'ok' : 'warning', text: text('speed', { time: seconds(command.median), slowest: seconds(command.slowest) })
                + (extra > 0 ? text('speedExtra', { extra: seconds(extra) }) : '') + tail };
        }
        default: return null;
    }
}

// Shared by /console and /settings.html. Mounting does not fetch or save anything.
export function createAgentSettings(element) {
    if (!document.getElementById('ivnc-agent-settings-styles')) {
        const style = document.createElement('style');
        style.id = 'ivnc-agent-settings-styles'; style.textContent = styles;
        document.head.appendChild(style);
    }
    element.classList.add('access-settings', 'agent-settings');
    const label = (id, key) => `<label for="agent-${id}" data-text="${key}"></label>`;
    const input = (id, key, attributes = '') => `<div class="agent-settings-row">${label(id, key)}<input id="agent-${id}" ${attributes} spellcheck="false" autocapitalize="none" autocomplete="off"></div>`;
    const select = (id, key, options) => `<div class="agent-settings-row">${label(id, key)}<select id="agent-${id}">${options.map(([value, name]) => `<option value="${value}" data-text="${name}"></option>`).join('')}</select></div>`;
    element.innerHTML = `<form class="access-card allow-native-input" novalidate>
        <h2 data-text="title"></h2>
        <p class="access-hint">
            <span data-text="hint"></span>
            <span class="agent-settings-recommendation">
                <span id="agent-recommendation" data-text="recommendation"></span>
                <button id="agent-recommend" type="button" data-text="fillRecommended" aria-describedby="agent-recommendation"></button>
            </span>
        </p>
        ${select('api', 'api', [['chat', 'apiChat'], ['responses', 'apiResponses']])}
        ${input('base-url', 'baseUrl', 'type="text" inputmode="url" placeholder="https://api.example.com/v1"')}
        <div class="agent-settings-row">${label('key', 'key')}<div class="agent-settings-key"><input id="agent-key" type="password" spellcheck="false" autocapitalize="none" autocomplete="new-password"><button id="agent-key-remove" type="button" data-text="removeKey"></button></div></div>
        <p id="agent-insecure" class="agent-settings-warning" data-text="insecure" ${window.isSecureContext ? 'hidden' : ''}></p>
        ${input('model', 'model', 'type="text"')}
        ${select('mode', 'mode', [['careful', 'careful'], ['balanced', 'balanced'], ['fast', 'fast']])}
        <details class="agent-settings-more"><summary data-text="more"></summary>
            ${input('proxy', 'proxy', 'type="text" inputmode="url" placeholder="http://127.0.0.1:7890"')}
            ${input('effort', 'effort', 'type="text"')}
            ${select('coordinates', 'coordinates', [['image_pixels', 'pixels'], ['normalized', 'normalized']])}
            ${input('max-side', 'maxSide', 'type="number" min="768" max="2048"')}
            ${input('max-steps', 'maxSteps', 'type="number" min="1" max="1000"')}
            ${input('max-minutes', 'maxMinutes', 'type="number" min="1" max="240"')}
            ${label('instructions', 'instructions')}
            <textarea id="agent-instructions" class="agent-settings-instructions" rows="3"></textarea>
        </details>
        <div class="access-footer"><p id="agent-settings-message" role="status" aria-live="polite"></p><div class="agent-settings-buttons"><button id="agent-test" type="button"></button><button id="agent-save" class="agent-settings-save" type="submit"></button></div></div>
        <div class="agent-settings-test" hidden><strong data-text="testTitle"></strong><ol></ol><p id="agent-test-status" role="status" aria-live="polite"></p><div class="agent-settings-buttons"><button id="agent-suggestion" type="button" data-text="useSuggestion" hidden></button></div></div>
    </form>`;
    const find = id => element.querySelector(`#agent-${id}`);
    const form = element.querySelector('form'), more = element.querySelector('details'), key = find('key'), recommend = find('recommend');
    const message = find('settings-message'), save = find('save'), testButton = find('test'), removeKey = find('key-remove');
    const startAI = document.createElement('a');
    startAI.id = 'agent-start-ai';
    startAI.href = '/ai';
    const results = element.querySelector('.agent-settings-test'), list = results.querySelector('ol'), testStatus = find('test-status'), suggestion = find('suggestion');
    const controls = Object.fromEntries(Object.entries(FIELDS).map(([field, id]) => [field, find(id)]));
    const events = new AbortController();
    let snapshot = null, loading = null, saving = false, unavailable = false;
    let status = null;                // { key, kind, detail }
    let test = null, testRequest = null;

    const value = field => {
        const raw = controls[field].value;
        if (NUMBERS.has(field)) return raw.trim() === '' ? NaN : Number(raw);
        return field === 'instructions' ? raw : raw.trim();
    };
    // What differs from the saved settings; the key only when one was typed.
    function changes() {
        const patch = {};
        for (const field of Object.keys(FIELDS)) if (!Object.is(value(field), snapshot[field])) patch[field] = value(field);
        if (key.value.trim()) patch.key = key.value.trim();
        return patch;
    }
    const isDirty = () => !!snapshot && Object.keys(changes()).length > 0;
    function invalidNumber(patch) {
        return [...NUMBERS].find(field => field in patch && !(Number.isInteger(patch[field]) && patch[field] >= 1));
    }

    function render() {
        for (const node of element.querySelectorAll('[data-text]')) node.textContent = agentText(node.dataset.text);
        const busy = !snapshot || !!loading || saving;
        for (const control of [...Object.values(controls), key, recommend]) control.disabled = busy;
        recommend.hidden = Object.entries(RECOMMENDED).every(([field, setting]) => value(field) === setting);
        key.placeholder = agentText(snapshot?.key_set ? 'keySaved' : 'keyEmpty');
        controls.effort.placeholder = agentText('effortHint');
        removeKey.hidden = !snapshot?.key_set; removeKey.disabled = busy;
        const dirty = isDirty();
        save.disabled = busy || !dirty;
        save.textContent = agentText(saving ? 'saving' : 'save');
        testButton.disabled = busy;
        testButton.textContent = agentText(testRequest ? 'stopTest' : 'test');
        const shown = status || (loading ? { key: 'loading' } : dirty ? { key: 'dirty' } : null);
        message.replaceChildren(shown ? agentText(shown.key) + (shown.detail ? ` ${shown.detail}` : '') : '');
        if (shown?.start) {
            startAI.textContent = agentText('startAI');
            message.append(' ', startAI);
        }
        message.className = shown?.kind || '';
        renderTest();
    }
    function renderTest() {
        results.hidden = !test;
        if (!test) return;
        list.replaceChildren(...test.events.map(describeTestStep).filter(Boolean).map(line => {
            const item = document.createElement('li'), mark = document.createElement('span'), words = document.createElement('span');
            item.dataset.state = line.state;
            mark.className = `agent-settings-mark ${line.state}`; mark.setAttribute('aria-hidden', 'true');
            mark.textContent = { ok: '✓', warning: '!', error: '✕' }[line.state];
            words.textContent = line.text; item.append(mark, words);
            return item;
        }));
        const effort = test.suggestedEffort;
        suggestion.hidden = !!test.state || typeof effort !== 'string' || effort === value('effort');
        const notices = [];
        if (test.changedCoordinates && test.changedCoordinates !== snapshot.coordinates) {
            notices.push(text('coordinatesChanged', { coordinates: unitName(test.changedCoordinates) }));
        }
        if (!suggestion.hidden) notices.push(effort ? text('suggestion', { effort }) : agentText('effortBlank'));
        testStatus.textContent = test.state ? agentText(test.state) : notices.join(' ');
    }

    function showError(error) {
        const known = STRINGS.en[error.code];
        status = { key: known ? error.code : 'network', kind: 'error', detail: known ? '' : error.detail };
        const field = error.code === 'key_required' ? key : controls[error.field] || (error.code === 'required' ? controls[value('base_url') ? 'model' : 'base_url'] : null);
        if (!field) return;
        if (more.contains(field)) more.open = true;
        // The controls are still disabled while the request is being finished.
        queueMicrotask(() => { render(); if (isShown()) field.focus(); });
    }
    const isShown = () => element.getClientRects().length > 0;
    async function responseError(response) {
        const body = await response.json().catch(() => null);
        return Object.assign(Error('request failed'), { code: body?.code, field: body?.params?.field, detail: typeof body?.error === 'string' ? body.error : '' });
    }
    async function request(method, body) {
        await window.__ivncAuthReady;
        const response = await fetch('/api/agent/config', { method, cache: 'no-store', signal: AbortSignal.timeout(10000),
            ...(body ? { headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) } : {}) });
        if (response.status === 404) throw Object.assign(Error('unavailable'), { code: 'unavailable' });
        if (!response.ok) throw await responseError(response);
        const data = await response.json();
        if (typeof data?.base_url !== 'string' || typeof data.key_set !== 'boolean') throw Error('unexpected reply');
        return data;
    }
    function accept(data) {
        snapshot = data;
        for (const [field, control] of Object.entries(controls)) control.value = String(snapshot[field] ?? '');
        key.value = '';
    }

    // Returns whether AI operation can be configured here. Unsaved edits survive.
    async function load() {
        if (loading) return loading;
        if (saving || isDirty()) return true;
        if (!status?.start) status = null;
        loading = request('GET').then(data => { unavailable = false; accept(data); return true; }, error => {
            unavailable = error.code === 'unavailable';
            showError(error); return !unavailable;
        }).finally(() => { loading = null; render(); });
        render();
        return loading;
    }
    // On the desktop page these settings are embedded: there the AI button opens the
    // sidebar, and a link to /ai would replace the desktop.
    async function store(patch, keepEdits) {
        saving = true; status = null; render();
        const wasConfigured = snapshot?.configured;
        try {
            const data = await request('PUT', patch);
            const becameConfigured = wasConfigured === false && data.configured;
            if (keepEdits) snapshot = { ...snapshot, key_set: data.key_set, configured: data.configured };
            else accept(data);
            status = { key: 'saved', kind: 'success', start: becameConfigured && window.top === window };
        } catch (error) { showError(error); }
        finally { saving = false; render(); }
    }
    function checked() {
        const patch = changes(), number = invalidNumber(patch);
        if (!number) return patch;
        showError({ code: `agent_${number}_invalid`, field: number }); render();
        return null;
    }

    async function runTest() {
        const patch = checked();
        if (!patch) return;
        if (!value('base_url') || !value('model')) { showError({ code: 'required' }); render(); return; }
        const controller = new AbortController(), run = { events: [], state: 'testing', coordinatesEdited: false };
        testRequest = controller; test = run; if (!status?.start) status = null; render();
        let ended = false;
        const receive = line => {
            if (ended || controller.signal.aborted || !line.trim()) return;
            const event = JSON.parse(line);
            if (event.step === 'end') {
                ended = true;
                run.suggestedEffort = event.suggested.effort;
                const scores = run.events.find(step => step.step === 'coordinates')?.detail;
                const unit = scores?.suggested, current = value('coordinates');
                if (!run.coordinatesEdited && unit && scores[unit]?.hits > scores[current]?.hits + 1) {
                    controls.coordinates.value = unit;
                    run.changedCoordinates = unit;
                    status = null;
                }
            } else run.events.push(event);
            renderTest();
        };
        try {
            await window.__ivncAuthReady;
            const response = await fetch('/api/agent/test', { method: 'POST', cache: 'no-store', signal: controller.signal,
                headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(patch) });
            if (!response.ok) { test = null; throw await responseError(response); }
            const reader = response.body.getReader(), decoder = new TextDecoder();
            let rest = '';
            for (;;) {
                const { done, value: chunk } = await reader.read();
                rest += done ? decoder.decode() : decoder.decode(chunk, { stream: true });
                const lines = rest.split('\n');
                rest = done ? '' : lines.pop();
                lines.forEach(receive);
                if (done) break;
            }
            run.state = ended ? '' : 'testBroken';
        } catch (error) {
            if (controller.signal.aborted) run.state = 'testStopped';
            else if (test === run) run.state = 'testBroken';
            else if (!test) showError(error);
        } finally {
            if (testRequest === controller) testRequest = null;
            render();
        }
    }
    const leave = () => testRequest?.abort();

    const listen = (target, type, handler) => target.addEventListener(type, handler, { signal: events.signal });
    listen(form, 'input', event => {
        if (test && event.target === controls.coordinates) {
            test.coordinatesEdited = true;
            test.changedCoordinates = null;
        }
        status = null; render();
    });
    listen(form, 'submit', event => {
        event.preventDefault();
        if (save.disabled) return;
        const patch = checked();
        if (patch) store(patch, false);
    });
    listen(recommend, 'click', () => {
        for (const [field, setting] of Object.entries(RECOMMENDED)) controls[field].value = setting;
        status = null; render();
        // A saved key can only be reused with the same origin and proxy.
        const reuseKey = snapshot.key_set && snapshot.proxy === value('proxy')
            && origin(snapshot.base_url) === origin(RECOMMENDED.base_url);
        if (reuseKey) controls.api.focus(); else key.focus();
    });
    listen(removeKey, 'click', () => { key.value = ''; store({ key: '' }, true); });
    listen(testButton, 'click', () => { if (testRequest) leave(); else runTest(); });
    listen(suggestion, 'click', () => {
        controls.effort.value = test.suggestedEffort;
        more.open = true; status = null; render();
    });
    // Sent by the desktop page when it puts the settings window away.
    listen(window, 'ivnc-console-hide', leave);
    const untranslate = onLangChange(render);
    listen(window, 'pagehide', event => {
        leave();
        if (event.persisted) return;
        events.abort(); untranslate();
    });
    render();
    return { load, leave };
}
