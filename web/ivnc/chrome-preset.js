import { webSettings } from './web-settings.js';
import { enhanceSelect } from './select-control.js';
import { getLang, serverErrorText } from './lib/i18n.js?v=1';

const STRINGS = {
    zh: {
        program: '应用', custom: '自定义命令', manual: '手动修改启动命令',
        web: '网页应用', url: '网址', browserSettings: '浏览器设置',
        urlHelp: '启动时在独立窗口打开此网址。每个应用单独保存登录状态。',
        engine: '网页引擎', engineHelp: '默认使用 WebKitGTK，无需安装 Chrome。两种引擎的登录数据独立保存。',
        commandOrUrl: '启动命令或网址', commandExample: 'amp-desktop 或 https://example.com',
        commandHelp: '输入程序名或路径，iVnc 会自动适配可识别的 Electron 应用。粘贴 HTTP 或 HTTPS 网址可切换到网页应用。',
        command: '启动命令', chromeHelp: '根据下方配置生成启动命令，也可以改为手动填写。',
        profile: '用户数据目录', crash: '崩溃日志目录', port: '远程调试端口',
        automatic: '留空自动配置', noPort: '留空关闭远程调试',
        manualHint: '手动模式下，以下配置不参与启动。',
        restore: '切回配置生成将替换当前手动命令，是否继续？',
        portInvalid: '请输入 1–65535 的整数，或留空关闭远程调试。',
        pathInvalid: '请输入不含 .. 的绝对目录路径，或留空自动配置。',
        status: { checking: '检测中…', installed: '已安装', missing: '未安装', not_executable: '不可执行', unknown: '检测失败' },
        previewFailed: '无法预览启动命令，请检查配置。',
    },
    en: {
        program: 'Application', custom: 'Custom command', manual: 'Edit launch command manually',
        web: 'Web app', url: 'URL', browserSettings: 'Browser settings',
        urlHelp: 'Open this URL in a standalone window. Each app keeps its own sign-in data.',
        engine: 'Web engine', engineHelp: 'WebKitGTK is the default and works without Chrome. Each engine keeps separate sign-in data.',
        commandOrUrl: 'Launch command or URL', commandExample: 'amp-desktop or https://example.com',
        commandHelp: 'Enter a program name or path. Recognized Electron apps adapt automatically. Paste an HTTP or HTTPS URL to switch to a web app.',
        command: 'Launch Command', chromeHelp: 'Use the command generated from the settings below or edit it manually.',
        profile: 'Profile directory', crash: 'Crash directory', port: 'Remote debugging port',
        automatic: 'Leave empty to configure automatically', noPort: 'Leave empty to disable remote debugging',
        manualHint: 'These settings are inactive in manual command mode.',
        restore: 'Switching to configuration mode replaces the manual command. Continue?',
        portInvalid: 'Enter an integer from 1 to 65535, or leave empty to disable remote debugging.',
        pathInvalid: "Enter an absolute directory without '..', or leave empty for automatic configuration.",
        status: { checking: 'Checking…', installed: 'Installed', missing: 'Not installed', not_executable: 'Not executable', unknown: 'Check failed' },
        previewFailed: 'Cannot preview the launch command. Check the configuration.',
    },
};

function validWebUrl(value) {
    const authority = /^https?:\/\/([^/?#]+)/i.exec(value)?.[1];
    if (!authority || authority.includes('@') || /[\s\\\p{Cc}]/u.test(value)) return false;
    try { return !!new URL(value).hostname; } catch { return false; }
}

// All state belongs to one app dialog. Polls and previews are canceled on close;
// sequence numbers reject responses to older field values in the same dialog.
export function createChromePreset(context, fieldError) {
    const el = id => document.getElementById(id);
    const preset = el('f-desktop-preset'), manual = el('f-chrome-manual'), exec = el('f-exec');
    const name = el('f-name'), presetCount = preset.length;
    const programs = new Map();
    let suggestedName = '';
    const control = enhanceSelect(preset, el('label-desktop-preset'));
    const web = webSettings(fieldError);
    const engine = el('f-web-engine');
    const engineControl = enhanceSelect(engine, el('label-web-engine'));
    const strings = () => STRINGS[getLang()] || STRINGS.en;
    let chromeStatus = 'checking', webkitStatus = 'checking', timer, debounce, request, inventoryRequest, generation = 0;
    let customCommand = '', webUrl = '', generatedCommand = '', manualCommand = '', lastPort = null;
    let activeSession = null, previewPending = false;

    const isWeb = () => preset.value === 'web';
    const isBrowser = () => preset.value === 'chrome' || isWeb();
    const isWebKit = () => isWeb() && engine.value === 'webkitgtk';
    // A web app also has a generated command, but the editable input must
    // always show its URL. Only the regular Chrome form previews the command.
    const needsPreview = () => preset.value === 'chrome' && !manual.checked;
    const generated = () => isWeb() || needsPreview();
    const visible = () => context().session?.isCurrent() && el('f-app-type').value === 'desktop';
    const current = (session, seq) => visible() && context().session === session && seq === generation;
    const identity = () => {
        const { session, id, env } = context();
        return { ...(id ? { id } : { creation_id: session.draftId }), env_vars: env };
    };

    // Discovery belongs to the dialog, independent of browser polling and
    // previews. A slow response only appends choices, never changes the draft.
    async function loadPrograms(session) {
        session.programsRequested = true;
        try {
            const response = await fetch(`/api/apps/installed?lang=${getLang()}`, {
                signal: session.abort.signal, cache: 'no-store',
            });
            if (!response.ok) return;
            const { apps } = await response.json();
            if (!session.isCurrent() || !Array.isArray(apps)) return;
            const options = document.createDocumentFragment();
            for (const app of apps) {
                if (typeof app?.name !== 'string' || !app.name || typeof app.command !== 'string' || !app.command) continue;
                const key = 'installed-' + programs.size;
                programs.set(key, app);
                options.append(new Option(app.name, key));
            }
            preset.append(options);
        } catch { /* The three built-in choices always work offline. */ }
    }

    function suggestName() {
        if (context().id || (name.value.trim() && name.value !== suggestedName)) return;
        const url = exec.value.trim();
        suggestedName = !visible() ? '' : isWeb() && validWebUrl(url)
            ? new URL(url).hostname : programs.get(preset.value)?.name || '';
        name.value = suggestedName;
        if (suggestedName) {
            name.classList.remove('invalid');
            el('err-f-name').textContent = '';
        }
    }
    name.addEventListener('input', () => { suggestedName = ''; });

    async function post(path, body, signal) {
        const response = await fetch(`/api/apps/${path}`, { method: 'POST',
            headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body), signal });
        const data = await response.json();
        if (!response.ok || data.error) throw new Error(serverErrorText(data) || response.statusText);
        return data;
    }

    function renderStatus() {
        const text = strings();
        const label = (name, status) => name + ' · ' + (text.status[status] || text.status.unknown);
        const chrome = label('Chrome', chromeStatus), webkit = label('WebKitGTK', webkitStatus);
        const update = (select, value, title) => {
            const option = select.querySelector('[value="' + value + '"]');
            if (option.textContent !== title) option.textContent = title;
        };
        update(preset, 'chrome', chrome);
        update(preset, 'web', text.web + ' · ' + (engine.value === 'chrome' ? chrome : webkit));
        update(engine, 'webkitgtk', webkit);
        update(engine, 'chrome', chrome);
        const warning = el('web-engine-warning');
        warning.hidden = !isWebKit() || webkitStatus !== 'missing';
        warning.textContent = warning.hidden ? '' : serverErrorText({ code: 'webkitgtk_unavailable' });
    }

    async function inventory() {
        const session = context().session;
        if (!visible() || inventoryRequest) return;
        const controller = new AbortController(); inventoryRequest = controller;
        try {
            const data = await post('desktop-presets', identity(), controller.signal);
            if (session !== context().session || !visible() || inventoryRequest !== controller) return;
            const status = id => data.presets?.find(p => p.id === id)?.installation?.status || 'unknown';
            chromeStatus = status('chrome');
            webkitStatus = status('web');
            renderStatus();
        } catch (error) {
            if (error.name !== 'AbortError' && session === context().session && visible()) { chromeStatus = webkitStatus = 'unknown'; renderStatus(); }
        } finally {
            if (inventoryRequest === controller) {
                inventoryRequest = null;
                if (session === context().session && visible()) timer = setTimeout(inventory, 5000);
            }
        }
    }

    function read() {
        if (!isBrowser()) return { desktop_preset: 'custom', exec_command: exec.value.trim() };
        const body = { desktop_preset: preset.value, proxy_url: el('f-proxy-url').value.trim() || null };
        if (isWeb()) {
            body.url = exec.value.trim();
            body.web_engine = engine.value;
            if (isWebKit()) return { ...body, ...web.read(body.url) };
        } else if (manual.checked) body.exec_command = exec.value;
        const rawPort = el('f-chrome-port').value.trim();
        const port = rawPort === '' ? null : /^\d+$/.test(rawPort) && Number(rawPort) <= 65535 ? Number(rawPort) : rawPort;
        body.chrome_config = {
            mode: generated() ? 'generated' : 'manual',
            profile_dir: el('f-chrome-profile').value.trim() || null,
            crash_dir: el('f-chrome-crash').value.trim() || null,
            debug_port: !generated() && typeof port === 'string' ? lastPort : port,
        };
        return body;
    }

    function validation(show = true) {
        if (show && !isWebKit() && !web.confirmSwitch()) return false;
        if (!generated()) return true;
        if (isWeb() && !validWebUrl(exec.value.trim())) {
            if (show) fieldError('f-exec', serverErrorText({ code: 'desktop_url_invalid' }));
            return false;
        }
        if (isWebKit()) return web.validate(exec.value.trim());
        const port = el('f-chrome-port').value.trim();
        if (port && (!/^\d+$/.test(port) || Number(port) < 1 || Number(port) > 65535)) {
            if (show) fieldError('f-chrome-port', strings().portInvalid);
            return false;
        }
        for (const id of ['f-chrome-profile', 'f-chrome-crash']) {
            const path = el(id).value.trim();
            if (path && (!path.startsWith('/') || path.split('/').includes('..') || /[\r\n\0]/.test(path))) {
                if (show) fieldError(id, strings().pathInvalid);
                return false;
            }
        }
        return true;
    }

    function effective(data) {
        el('chrome-profile-effective').textContent = data?.profile_dir || '';
        el('chrome-crash-effective').textContent = data?.crash_dir || '';
    }

    function pending(value) {
        previewPending = value;
        const { session, builtin } = context();
        manual.disabled = builtin || !!session?.saving || !!session?.restarting || value;
    }

    async function preview() {
        clearTimeout(debounce); request?.abort();
        const session = context().session, seq = ++generation;
        if (!visible() || !needsPreview() || !validation(false)) { pending(false); return; }
        pending(true);
        const controller = new AbortController(); request = controller;
        try {
            const data = await post('chrome-preview', { ...identity(), ...read() }, controller.signal);
            if (!current(session, seq) || !needsPreview()) return;
            if (typeof data.exec_command !== 'string' || !data.chrome_config) throw new Error(strings().previewFailed);
            generatedCommand = data.exec_command;
            exec.value = generatedCommand;
            lastPort = data.chrome_config.debug_port;
            effective(data.chrome_effective);
            el('chrome-preview-error').textContent = '';
        } catch (error) {
            if (error.name !== 'AbortError' && current(session, seq) && needsPreview()) {
                el('chrome-preview-error').textContent = error.message || strings().previewFailed;
            }
        } finally { if (request === controller) request = null; if (current(session, seq)) pending(false); }
    }

    function schedule() {
        if (isWeb()) effective(null);
        ++generation; request?.abort(); clearTimeout(debounce);
        pending(visible() && needsPreview() && validation(false));
        if (previewPending) debounce = setTimeout(preview, 180);
    }

    function stop() {
        clearTimeout(timer); clearTimeout(debounce); ++generation;
        request?.abort(); inventoryRequest?.abort(); request = inventoryRequest = null;
        pending(false);
    }

    function renderInput() {
        const text = strings();
        const [label, help, placeholder, rows] = {
            custom: [text.commandOrUrl, text.commandHelp, text.commandExample, 3],
            chrome: [text.command, text.chromeHelp, 'google-chrome', 5],
            web: [text.url, text.urlHelp, 'https://example.com', 2],
        }[isBrowser() ? preset.value : 'custom'];
        el('label-exec').textContent = label;
        el('label-exec-help').textContent = help;
        exec.placeholder = placeholder;
        exec.inputMode = isWeb() ? 'url' : 'text';
        exec.rows = rows;
    }

    function sync() {
        const { session, id, builtin } = context();
        const browser = isBrowser(), busy = !!session?.saving || !!session?.restarting;
        const settings = el('chrome-settings');
        settings.hidden = !browser;
        if (!isWeb()) settings.open = browser;
        settings.classList.toggle('launch-advanced', isWeb());
        el('web-settings-label').hidden = !isWeb();
        el('web-engine-line').hidden = !isWeb();
        engine.disabled = !isWeb() || busy || builtin;
        el('chrome-only').hidden = isWebKit();
        el('webkit-settings').hidden = !isWebKit();
        el('chrome-manual-control').hidden = preset.value !== 'chrome';
        el('chrome-manual-hint').hidden = generated();
        el('chrome-config').disabled = !generated() || busy || builtin;
        el('proxy-url-line').hidden = !browser;
        el('desktop-launch-advanced').hidden = browser;
        exec.readOnly = builtin || needsPreview();
        renderInput();
        preset.disabled = builtin || busy || id === 'builtin-chrome';
        manual.disabled = builtin || busy || previewPending;
        renderStatus(); control.sync(); engineControl.sync();
        if (visible() && !session.programsRequested && !preset.disabled) loadPrograms(session);
        if (!visible()) { stop(); activeSession = null; }
        else if (activeSession !== session) {
            activeSession = session; inventory();
            if (needsPreview()) schedule();
        }
    }

    function reset() {
        web.load();
        stop(); activeSession = null;
        preset.length = presetCount;
        programs.clear(); suggestedName = '';
        preset.value = 'custom'; engine.value = 'webkitgtk'; manual.checked = false;
        customCommand = webUrl = generatedCommand = manualCommand = ''; lastPort = null;
        el('chrome-settings').open = false;
        ['f-chrome-profile', 'f-chrome-crash', 'f-chrome-port'].forEach(id => { el(id).value = ''; });
        effective(null); el('chrome-preview-error').textContent = '';
        chromeStatus = webkitStatus = 'checking'; translate(); control.close(); engineControl.close();
    }

    function load(app) {
        web.load(app);
        const config = app.chrome_config;
        preset.value = app.desktop_preset === 'web' ? 'web'
            : app.desktop_preset === 'chrome' || config || app.proxy_configurable ? 'chrome' : 'custom';
        engine.value = isWeb() ? app.web_engine || (config ? 'chrome' : 'webkitgtk') : 'webkitgtk';
        manual.checked = config?.mode === 'manual';
        el('f-chrome-profile').value = config?.profile_dir || '';
        el('f-chrome-crash').value = config?.crash_dir || '';
        el('f-chrome-port').value = config?.debug_port ?? '';
        lastPort = config?.debug_port ?? null;
        el('f-proxy-url').value = app.proxy_url || '';
        if (isWeb()) webUrl = app.url || '';
        else if (!isBrowser()) customCommand = app.exec_command || '';
        else if (manual.checked) manualCommand = app.exec_command || '';
        else generatedCommand = app.exec_command || '';
        restoreInput();
        effective(app.chrome_effective); sync();
    }

    function translate() {
        web.translate();
        const text = strings();
        for (const [id, key] of Object.entries({ 'label-desktop-preset': 'program', 'label-chrome-manual': 'manual',
            'label-chrome-profile': 'profile', 'label-chrome-crash': 'crash', 'label-chrome-port': 'port', 'chrome-manual-hint': 'manualHint' })) el(id).textContent = text[key];
        ['f-chrome-profile', 'f-chrome-crash'].forEach(id => { el(id).placeholder = text.automatic; });
        el('f-chrome-port').placeholder = text.noPort;
        el('web-settings-label').textContent = text.browserSettings;
        el('label-web-engine').textContent = text.engine;
        el('web-engine-help').textContent = text.engineHelp;
        preset.querySelector('[value="custom"]').textContent = text.custom;
        renderInput(); renderStatus(); control.sync(); engineControl.sync();
    }

    function restoreInput() {
        if (isWeb()) exec.value = webUrl;
        else if (isBrowser()) exec.value = manual.checked ? manualCommand : generatedCommand;
        else exec.value = programs.get(preset.value)?.command ?? customCommand;
    }

    function changePreset() {
        stop(); activeSession = null;
        restoreInput();
        suggestName();
        el('chrome-settings').open = false;
        el('chrome-preview-error').textContent = '';
        el('err-f-exec').textContent = '';
        exec.classList.remove('invalid');
        effective(null);
        sync();
        el('f-desktop-compat').disabled = isBrowser();
        el('f-desktop-sandbox').disabled = isBrowser() || el('f-desktop-compat').value === 'raw';
    }
    preset.addEventListener('change', changePreset);
    engine.addEventListener('change', sync);
    el('f-app-type').addEventListener('change', suggestName);
    exec.addEventListener('input', () => {
        if (isWeb()) { webUrl = exec.value; suggestName(); }
        else if (isBrowser()) manualCommand = exec.value;
        else if (/^(?:[a-z][a-z0-9+.-]*:\/\/|(?:https?|file|javascript|data|blob|about|mailto):)/i.test(exec.value.trim())) {
            webUrl = exec.value;
            preset.value = 'web';
            changePreset();
        } else if (programs.has(preset.value)) {
            // Keep the program selected and its edits separate from Custom.
            programs.get(preset.value).command = exec.value;
        } else customCommand = exec.value;
    });
    manual.addEventListener('change', () => {
        if (!manual.checked && exec.value !== generatedCommand && !confirm(strings().restore)) { manual.checked = true; return; }
        if (manual.checked) { manualCommand = exec.value; stop(); activeSession = null; }
        else { manualCommand = exec.value; exec.value = generatedCommand; }
        el('chrome-preview-error').textContent = ''; sync(); if (needsPreview()) schedule();
    });
    ['f-chrome-profile', 'f-chrome-crash', 'f-chrome-port', 'f-proxy-url'].forEach(id => el(id).addEventListener('input', schedule));
    el('f-env').addEventListener('input', () => { clearTimeout(timer); inventoryRequest?.abort(); inventoryRequest = null; inventory(); });
    reset();
    return { isBrowser, generated, read, validate: validation, sync, reset, load, translate, close: () => { stop(); activeSession = null; control.close(); engineControl.close(); } };
}
