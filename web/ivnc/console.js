import { getLang, onLangChange, APP_STRINGS, remoteStateText, serverErrorText } from './lib/i18n.js?v=1';
import { notifyAppStarted } from './app-streams.js';
import { createOrderNotifications } from './app-order.js';
import { createConsoleDialogs } from './console-dialogs.js';
import { changeDesktop, desktopSelection, displayUrl, fitsAll, toggleDeviceFit } from './display-fit.mjs';
import { enhanceSelect } from './select-control.js';
import { createChromePreset } from './chrome-preset.js';
import { createSettingsActions } from './settings-actions.js';
import { createAdvancedSettings } from './advanced-settings.js';
import { openAppMarket } from './app-market.js';
import { createAppSkills } from './app-skills.js';
import { createAppMemories } from './app-memories.js';
import { createAgentSettings } from './agent-settings.js';

const API = '/api/apps';
let launchContext = null, launchInfo = null;
const CONSOLE_API = '/api/console';
const CAP_API = '/api/capabilities';
let editId = null;
let editBuiltin = false;
let chromePreset = null;
let editApp = null;        // record of the app being edited
let sharingState = null;   // persisted sharing settings, or the initial disabled draft
let appSignature = '';     // launch settings as last saved; a change on a running app needs a restart
let modalSaved = false;    // the open dialog has saved at least once
const dialogs = createConsoleDialogs();
const appSkills = createAppSkills(dialogs);
const appMemories = createAppMemories(dialogs);
createSettingsActions(document.getElementById('settings-actions'), dialogs, API);
const advancedSettings = createAdvancedSettings(document.getElementById('advanced-settings'));
const agentSettings = createAgentSettings(document.getElementById('agent-settings'));
const pendingAppWrites = new Map();
let appDialog = null, appTypeControl = null, launchModeControl = null, sandboxControl = null;
let lastDataHash = '';
let expandedAppId = null;
let appsLoadGeneration = 0;
let latestOrderRevision = -1;
const latestNames = new Map();
const orderNotifications = createOrderNotifications((revision) => {
    if (revision <= latestOrderRevision) return;
    lastDataHash = '';
    if (activeSection === 'apps') load();
}, (id, revision) => {
    if (revision <= (latestNames.get(id)?.name_revision ?? -1)) return;
    lastDataHash = '';
    if (activeSection === 'apps') load();
});
window.addEventListener('pagehide', () => orderNotifications.destroy(), { once: true });
let currentLang = getLang();
let activeSection = 'overview';
let displaySnapshot = null, displayScopeControl = null, displayLoading = 0;
let displayScopeChoice = null; // An explicit main desktop choice is the empty string.
let displayPollTimer = null, displayScaleControl = null, displayUndo = null;
const displayAutoFit = document.getElementById('display-auto-fit');
const scaleLabel = scale => Number((scale * 100).toFixed(2)) + '%';
let overviewCache = null;
let lastOverviewAt = 0;

const I18N = {
    en: {
        displayTitle: 'Desktop resolution', displayHint: 'Fit to this screen applies to the selected desktop on this device. Apply and Restore default save the base for everyone.',
        displayScale: 'Interface scale', displayFit: 'Fit to this screen', displayReset: 'Restore default', displayUndo: 'Undo',
        displayAutoFit: 'Fit all apps on this device automatically',
        displayFitActive: 'Device fit', displayBase: 'Base', displayChanged: 'Desktop updated',
        displayLegacy: 'Changes affect every connection and are saved on the server.',
        displayConflict: 'Another viewer changed this desktop. Review the current settings and try again.',
        displayInvalid: 'Use even dimensions and at least 320 × 200 logical pixels at the selected scale.',
        displayScope: 'Desktop', displayMain: 'Main desktop', displayWidth: 'Width', displayHeight: 'Height', displayApply: 'Apply to selected desktop',
        displayLocked: 'Locked by server configuration', displayBusy: 'Applying…', displaySaved: 'Desktop resolution applied and saved',
        displayDimensions: (s) => `Desktop ${s.desktop.width}×${s.desktop.height} @ ${scaleLabel(s.scale ?? 1)} · Video ${s.encoded.width}×${s.encoded.height}`,

        pageTitle: 'Settings',
        subtitle: 'Manage apps and runtime settings',
        navOverview: 'Overview',
        navApps: 'Apps',
        navSettings: 'Connection',
        navAgent: 'AI operation',
        navAi: 'AI chat',
        sectionAgentDesc: 'Let a model operate an application by looking at its picture.',
        navAdvanced: 'Advanced',
        sectionAdvancedDesc: 'Manage passwordless sign-in by client IP.',
        sectionOverviewDesc: 'Current iVnc status and quick checks.',
        sectionAppsDesc: 'Manage desktop, background, CLI and remote applications.',
        sectionSettingsDesc: 'Common runtime controls for stream quality.',
        saveApply: 'Save & Apply',
        requestKeyframe: 'Request Keyframe',
        paramTargetFps: 'Target FPS',
        paramTargetFpsHelp: 'Target video frame rate. Higher values are smoother but increase encoding and network load.',
        paramVideoBitrate: 'Video bitrate',
        paramVideoBitrateHelp: 'Video encoding bitrate. Higher values improve clarity but use more bandwidth.',
        paramAudioBitrate: 'Audio bitrate',
        paramAudioBitrateHelp: 'Audio encoding bitrate. 128000 is a common default.',
        paramBinaryClipboard: 'Sync images and rich text',
        paramBinaryClipboardHelp: 'Sync images and HTML alongside text. HTTPS supports direct image copying; HTTP offers an image preview for manual copying.',
        paramKeyframe: 'Keyframe',
        paramKeyframeHelp: 'Request the next video keyframe immediately, useful after visual artifacts or reconnects.',
        paramAgentProvider: 'Default provider',
        paramAgentProviderHelp: 'VLM provider used by new Agent runs by default.',
        paramAgentMaxSteps: 'Max steps',
        paramAgentMaxStepsHelp: 'Maximum decision steps for one task. The run stops when this limit is reached.',
        paramAgentMaxWall: 'Max wall time',
        paramAgentMaxWallHelp: 'Maximum wall-clock seconds for one task. The run stops after this duration.',
        paramAgentScreenshotBytes: 'Screenshot max size',
        paramAgentScreenshotBytesHelp: 'Maximum encoded size for each screenshot sent to the model.',
        paramAgentRecordTrajectory: 'Record trajectory',
        paramAgentRecordTrajectoryHelp: 'Save Agent observations, actions, and results for debugging and review.',
        paramAgentDryRun: 'Dry run',
        paramAgentDryRunHelp: 'Generate plans and actions without controlling the desktop. Useful for Provider debugging.',
        paramProviderEndpoint: 'Endpoint',
        paramProviderEndpointHelp: 'Provider API base URL. Leave empty to use the built-in default.',
        paramProviderName: 'Name',
        paramProviderType: 'Provider type',
        paramProviderModel: 'Model',
        paramProviderModelHelp: 'Model name to call. It must be supported by the selected Provider.',
        paramProviderApiFormat: 'API format',
        paramProviderApiFormatHelp: 'OpenAI wire API used by this Provider. Responses calls /responses; Chat Completions calls /chat/completions.',
        paramProviderApiKey: 'API Key',
        paramProviderApiKeyHelp: 'Provider credential. When set, the value is masked; click "Replace" to enter a new key, or "Clear" to remove the saved key.',
        paramProviderCoordSpace: 'Coordinate space',
        paramProviderCoordSpaceHelp: 'Coordinate space returned by the Provider. Default uses the Provider built-in convention.',
        toggleEnabled: 'Enabled',
        defaultOption: 'Default',
        settingsSaved: 'Settings applied',
        addApp: '+ Add App',
        thName: 'Name',
        thType: 'Type',
        thConfig: 'Config',
        thStatus: 'Status',
        thData: 'Data',
        thActions: 'Actions',
        capTools: 'tools',
        capDescribeOk: 'describe ok',
        capDescribeFailed: 'describe failed',
        empty: 'No apps yet. Click "Add App" to create one.',
        desktop: 'Desktop',
        background: 'Background',
        cli: 'CLI',
        start: 'Start',
        stop: 'Stop',
        restart: 'Restart',
        visit: 'Visit',
        edit: 'Edit',
        log: 'Logs',
        clear: 'Clear',
        delete: 'Delete',
        more: 'More',
        less: 'Less',
        appAction: (action, name) => `${action}: ${name}`,
        addModal: 'Add App',
        editModal: 'Edit App',
        addSave: 'Add',
        editSave: 'Save',
        name: 'Name',
        namePlaceholder: 'App display name',
        appType: 'App Type',
        moreSettings: 'More settings',
        autostart: 'Autostart',
        miaoService: 'Built-in proxy service',
        configureProxy: 'Configure proxy',
        disabledByAdmin: 'Disabled by administrator',
        launchCommand: 'Launch Command',
        launchCwd: 'Working Directory',
        launchCwdDefault: '(Optional, default: current directory)',
        launchTimeout: 'Wait Timeout (seconds)',
        launchTimeoutDefault: '(Optional, default: 30)',
        accessUrl: 'Access Address',
        accessUrlDefault: '(Optional, default: none)',
        launchEnv: 'Environment Variables',
        env: 'Environment Variables',
        envDefault: '(Optional, default: none)',
        launchCommandHelp: 'Command to run when the app starts',
        proxyUrl: 'Proxy URL',
        proxyUrlHelp: 'Proxy for this app, e.g. socks5://127.0.0.1:1080. Leave empty for default settings. Restart the app to apply changes.',
        proxyUrlPlaceholder: 'e.g. socks5://127.0.0.1:1080',
        proxyUrlInvalid: 'Enter a valid proxy URL (socks5://, socks5h://, socks4://, http:// or https://) or leave it empty.',
        nameInputPlaceholder: 'App display name',
        backgroundCommandPlaceholder: 'Enter launch command, e.g. python3 app.py --host 0.0.0.0 --port 7860',
        launchAdvanced: 'Advanced launch settings',
        independentRuntimeHelp: 'Desktop apps always use their own view, so each browser can stay on a different app. Restart an app that is still on the main desktop.',
        launchCompatibility: 'Launch compatibility',
        launchAuto: 'Detect automatically (recommended)',
        launchElectron: 'Treat as Electron',
        launchRaw: 'Run as entered',
        launchSandbox: 'Electron sandbox',
        sandboxAuto: 'Automatic (root compatibility)',
        sandboxPreserve: 'Preserve sandbox',
        sandboxDisabled: 'Disable for this app',
        sandboxHelp: 'Automatic mode disables the sandbox only for Electron running as root. Non-root launches retain the app’s sandbox policy.',
        launchIdentity: (i) => `Runs as ${i.user} (UID ${i.uid}).`,
        launchContextUnavailable: 'Runtime identity unavailable.',
        launchDetails: 'Last launch details',
        launchNoDetails: 'No launch details available. Details appear after the app is started.',
        launchDetailsUnavailable: 'Could not load launch details.',
        launchOriginal: 'Saved command',
        launchEffective: 'Executed command',
        launchAdded: 'Added arguments',
        launchProgram: 'Program',
        launchReason: 'Compatibility',
        launchReasons: {
            electron: 'Electron detected',
            electron_forced: 'Electron selected',
            electron_retry: 'Electron detected from startup failure; retried once',
            raw: 'Run as entered',
            opaque_command: 'Shell command or program could not be inspected; unchanged',
            node_mode: 'Electron Node mode; unchanged',
            unrecognized: 'Electron not confirmed; unchanged',
        },
        desktopWindowReady: 'Window available',
        desktopWaitingWindow: 'Process running · waiting for window',
        processStopped: 'Process suspended',
        cwdPlaceholder: 'Enter working directory, e.g. /workspace/app',
        timeoutPlaceholder: 'Enter timeout, e.g. 30',
        accessUrlPlaceholder: 'Enter access address, e.g. http://127.0.0.1:7860',
        launchEnvPlaceholder: 'Enter environment variables, one per line, format: KEY=value\nKEY1=value1\nKEY2=value2',
        envPlaceholder: 'Enter environment variables, one per line, format: KEY=value',
        cancel: 'Cancel',
        close: 'Close',
        logsTitle: 'App Logs',
        runtimeLog: 'iVnc runtime log',
        noOutput: 'The app produced no output on this start.',
        logLoading: 'Loading...',
        savePending: 'Saving...',
        fetchFailed: 'Failed to load: ',
        missingName: 'Please enter an app name',
        missingExec: 'Please enter a launch command',
        missingLaunchCommand: 'Please enter a launch command',
        invalidUrl: 'Please enter a valid access address',
        updated: 'Updated',
        added: 'Added',
        actionFailed: 'Operation failed: ',
        actionFailedShort: 'Operation failed',
        started: 'Started',
        stoppedToast: 'Stopped',
        restarted: 'Restarted',
        confirmDelete: (name) => `Delete app "${name}"?`,
        deleted: 'Deleted',
        deleteFailed: 'Delete failed',
        confirmClear: (name) => `Clear cached data for "${name}"?\nThis removes cookies, local storage, and cache.`,
        cleared: 'Cleared',
        clearedFreed: (size) => `Cleared, freed ${size}`,
        clearFailed: 'Clear failed',
        clearTitle: (name) => `Clear data: ${name}`,
        clearDesc: 'Choose what to clear; unchecked data is kept.',
        clearCatCache: 'Cached data',
        clearCatCacheDesc: 'Pages, images, scripts and GPU caches; sign-ins are kept.',
        clearCatCookies: 'Cookies & site identifiers',
        clearCatCookiesDesc: 'Signs you out of websites. Extension logins and local storage are kept.',
        clearCatHistory: 'Browsing history',
        clearCatHistoryDesc: 'History, downloads and site icons.',
        clearCatPasswords: 'Passwords & autofill',
        clearCatPasswordsDesc: 'Saved passwords, forms and payment info.',
        clearCatBookmarks: 'Bookmarks',
        clearCatBookmarksDesc: 'Bookmark bar and other bookmarks.',
        clearCatExtensions: 'Extensions & their data',
        clearCatExtensionsDesc: 'Kept by default; when checked, installed extensions are removed.',
        clearCatSiteStorage: 'Site local storage',
        clearCatSiteStorageDesc: 'Off by default: clears localStorage/sessionStorage. This also deletes extension localStorage and cannot be undone.',
        clearConfirm: 'Clear selected',
        clearReset: 'Full reset',
        clearResetArmed: 'Click again to confirm reset',
        logsFor: (name) => `Logs: ${name}`,
        logLoadFailed: 'Load failed: ',
        backgroundOption: 'Background App',
        desktopOption: 'Desktop App',
        cliOption: 'CLI App',
        cliBinary: 'Binary Path',
        cliEnv: 'Execution Environment Variables',
        cliEnvDefault: '(Optional, added when this CLI is invoked; one KEY=value per line)',
        cliBinaryPlaceholder: '/usr/local/bin/my-cli',
        cliEnvPlaceholder: 'NO_COLOR=1\nMY_CLI_PROFILE=default',
        missingCliBinary: 'Please enter a binary path',
        accessUrlCopied: 'Access link copied',
        accessUrlCopyFailed: 'Failed to copy access link',

        // overview groups
        settingsStreamTitle: 'Stream Parameters',
        settingsActionsTitle: 'Instant Actions',
        settingsActionsHint: 'Applied immediately, no save required',
        settingsHint: 'Changes apply instantly and persist as next-startup defaults.',
        suffixFps: 'fps',
        suffixKbps: 'kbps',
        suffixBps: 'bps',
        suffixSteps: 'steps',
        suffixSeconds: 's',
        suffixBytes: 'bytes',
        dirtyIndicator: '● Unsaved changes',
        metaLastRefresh: 'Last refresh',
        metaJustNow: 'just now',
        metaAutoRefresh: 'Auto-refresh 5s',
        // overview tiles
        tileVersion: 'Version',
        tileDisplay: 'Display',
        tileSessions: 'Sessions',
        tileFpsTarget: (fps) => `target ${fps} FPS`,
        sessionsHelpNone: 'no viewer connected',
        sessionsHelpOne: '1 viewer',
        sessionsHelpMany: (n) => `${n} viewers`,
        // quick actions
        quickApps: 'Apps',
        quickAppsDesc: 'Add or manage desktop & background apps',
        quickSettings: 'Connection',
        quickSettingsDesc: 'Tune FPS, bitrate, clipboard',
        // provider list
        // runs
    },
    zh: {
        displayTitle: '桌面分辨率', displayHint: '“适配此屏幕”只为此设备上的所选桌面开启适配。应用或恢复默认会保存所有设备的基础设置。',
        displayScale: '界面缩放', displayFit: '适配此屏幕', displayReset: '恢复默认', displayUndo: '撤销',
        displayAutoFit: '在此设备上自动适配所有应用',
        displayFitActive: '设备适配中', displayBase: '基础设置', displayChanged: '桌面已更新',
        displayLegacy: '更改会影响所有连接，并保存在服务器上。',
        displayConflict: '其他连接正在修改或已修改此桌面。请核对当前设置后重试。',
        displayInvalid: '请使用偶数宽高，并确保缩放后的逻辑尺寸至少为 320 × 200。',
        displayScope: '桌面', displayMain: '主桌面', displayWidth: '宽度', displayHeight: '高度', displayApply: '应用到所选桌面',
        displayLocked: '服务器配置已锁定', displayBusy: '正在应用…', displaySaved: '桌面分辨率已应用并保存',
        displayDimensions: (s) => `桌面 ${s.desktop.width}×${s.desktop.height} @ ${scaleLabel(s.scale ?? 1)} · 视频 ${s.encoded.width}×${s.encoded.height}`,

        pageTitle: '设置',
        subtitle: '管理应用与运行参数',
        navOverview: '概览',
        navApps: '应用',
        navSettings: '连接质量',
        navAgent: 'AI 操作',
        navAi: 'AI 对话',
        sectionAgentDesc: '让模型看着画面操作应用。',
        navAdvanced: '高级',
        sectionAdvancedDesc: '按客户端来源 IP 配置免密登录。',
        sectionOverviewDesc: '当前 iVnc 运行状态和快捷入口。',
        sectionAppsDesc: '管理桌面、后台、CLI 和远程应用。',
        sectionSettingsDesc: '调整常用的实时串流质量参数。',
        saveApply: '保存并应用',
        requestKeyframe: '请求关键帧',
        paramTargetFps: 'Target FPS',
        paramTargetFpsHelp: '目标画面帧率，越高越流畅但会增加编码和网络压力。',
        paramVideoBitrate: '视频码率',
        paramVideoBitrateHelp: '视频码率，越高越清晰但占用更多带宽。',
        paramAudioBitrate: '音频码率',
        paramAudioBitrateHelp: '音频编码码率，常用值为 128000。',
        paramBinaryClipboard: '同步图片和富文本',
        paramBinaryClipboardHelp: '在纯文本之外同步图片和 HTML。HTTPS 支持直接复制图片，HTTP 可在图片预览中手动复制。',
        paramKeyframe: '关键帧',
        paramKeyframeHelp: '立即请求下一帧关键帧，画面花屏或恢复连接后可手动触发。',
        paramAgentProvider: '默认 Provider',
        paramAgentProviderHelp: '新建 Agent run 默认使用的 VLM Provider。',
        paramAgentMaxSteps: '最大步数',
        paramAgentMaxStepsHelp: '单次任务允许的最大决策步数，达到后自动停止。',
        paramAgentMaxWall: '最大时长',
        paramAgentMaxWallHelp: '单次任务的最长运行秒数，超过后自动结束。',
        paramAgentScreenshotBytes: '单张截图大小',
        paramAgentScreenshotBytesHelp: '发送给模型的单张截图最大字节数，用于控制请求体大小。',
        paramAgentRecordTrajectory: '记录轨迹',
        paramAgentRecordTrajectoryHelp: '保存 Agent 的观察、动作和结果，便于复盘问题。',
        paramAgentDryRun: '模拟模式',
        paramAgentDryRunHelp: '只生成计划和动作，不真正控制桌面，适合调试 Provider。',
        paramProviderEndpoint: 'Endpoint',
        paramProviderEndpointHelp: 'Provider 的 API 基础地址，留空使用内置默认值。',
        paramProviderName: '名称',
        paramProviderType: 'Provider 类型',
        paramProviderModel: 'Model',
        paramProviderModelHelp: '调用的模型名称，需与所选 Provider 支持的模型一致。',
        paramProviderApiFormat: 'API 格式',
        paramProviderApiFormatHelp: 'Provider 使用的 OpenAI 接口协议。Responses 请求 /responses；Chat Completions 请求 /chat/completions。',
        paramProviderApiKey: 'API Key',
        paramProviderApiKeyHelp: 'Provider 凭据。已配置时显示遮罩；点击"替换"输入新值，或"清除"删除已保存的密钥。',
        paramProviderCoordSpace: '坐标空间',
        paramProviderCoordSpaceHelp: 'Provider 返回坐标的空间类型，默认使用该 Provider 的内置约定。',
        toggleEnabled: '启用',
        defaultOption: '默认',
        settingsSaved: '设置已应用',
        addApp: '+ 添加应用',
        thName: '名称',
        thType: '类型',
        thConfig: '配置',
        thStatus: '状态',
        thData: '数据',
        thActions: '操作',
        capTools: '工具',
        capDescribeOk: 'describe 正常',
        capDescribeFailed: 'describe 失败',
        empty: '暂无应用，点击"添加应用"创建。',
        desktop: '桌面',
        background: '后台',
        cli: 'CLI',
        start: '启动',
        stop: '停止',
        restart: '重启',
        visit: '访问',
        edit: '编辑',
        log: '日志',
        clear: '清理',
        delete: '删除',
        more: '更多',
        less: '收起',
        appAction: (action, name) => `${action}：${name}`,
        addModal: '添加应用',
        editModal: '编辑应用',
        addSave: '添加',
        editSave: '保存',
        name: '名称',
        namePlaceholder: '应用显示名称',
        appType: '应用类型',
        moreSettings: '更多设置',
        autostart: '开机启动',
        miaoService: '内置代理服务',
        configureProxy: '配置代理',
        disabledByAdmin: '管理员已禁用',
        launchCommand: '启动命令',
        launchCwd: '工作目录',
        launchCwdDefault: '（可选，默认值：当前目录）',
        launchTimeout: '等待超时（秒）',
        launchTimeoutDefault: '（可选，默认值：30）',
        accessUrl: '访问地址',
        accessUrlDefault: '（可选，默认值：无）',
        launchEnv: '环境变量',
        env: '环境变量',
        envDefault: '（可选，默认值：无）',
        launchCommandHelp: '应用启动时要执行的命令',
        proxyUrl: '代理地址',
        proxyUrlHelp: '此应用使用的代理地址，例如 socks5://127.0.0.1:1080。留空沿用默认设置，修改后需重启应用。',
        proxyUrlPlaceholder: '例如：socks5://127.0.0.1:1080',
        proxyUrlInvalid: '请输入有效的代理地址（socks5://、socks5h://、socks4://、http:// 或 https://），或留空。',
        nameInputPlaceholder: '应用显示名称',
        backgroundCommandPlaceholder: '请输入启动命令，例如： python3 app.py --host 0.0.0.0 --port 7860',
        launchAdvanced: '高级启动设置',
        independentRuntimeHelp: '桌面应用始终使用独立画面，不同浏览器可以各自停留在不同应用。已在主桌面运行的应用需重启一次。',
        launchCompatibility: '启动兼容',
        launchAuto: '自动识别（推荐）',
        launchElectron: '指定为 Electron',
        launchRaw: '原样执行',
        launchSandbox: 'Electron 沙箱',
        sandboxAuto: '自动（root 兼容）',
        sandboxPreserve: '保留沙箱',
        sandboxDisabled: '对此应用禁用',
        sandboxHelp: '自动模式仅在 root 运行 Electron 时禁用该应用的沙箱；普通用户保留应用原有沙箱策略。',
        launchIdentity: (i) => `运行用户：${i.user}（UID ${i.uid}）。`,
        launchContextUnavailable: '暂时无法获取运行用户。',
        launchDetails: '上次启动详情',
        launchNoDetails: '暂无启动详情，启动应用后可查看。',
        launchDetailsUnavailable: '无法获取启动详情。',
        launchOriginal: '保存的命令',
        launchEffective: '执行的命令',
        launchAdded: '补充参数',
        launchProgram: '程序',
        launchReason: '兼容处理',
        launchReasons: {
            electron: '已识别 Electron',
            electron_forced: '已指定 Electron',
            electron_retry: '根据启动错误识别 Electron，已修正并重试一次',
            raw: '原样执行',
            opaque_command: '无法解析命令或检查程序，原样执行',
            node_mode: 'Electron Node 模式，原样执行',
            unrecognized: '未确认是 Electron，原样执行',
        },
        desktopWindowReady: '窗口已出现',
        desktopWaitingWindow: '进程运行中 · 等待窗口',
        processStopped: '进程已暂停',
        cwdPlaceholder: '请输入工作目录，例如： /workspace/app',
        timeoutPlaceholder: '请输入超时时间，例如： 30',
        accessUrlPlaceholder: '请输入访问地址，例如： http://127.0.0.1:7860',
        launchEnvPlaceholder: '请输入环境变量，每行一个，格式：KEY=value\nKEY1=value1\nKEY2=value2',
        envPlaceholder: '请输入环境变量，每行一个，格式：KEY=value',
        cancel: '取消',
        close: '关闭',
        logsTitle: '应用日志',
        runtimeLog: 'iVnc 运行日志',
        noOutput: '应用本次启动没有输出。',
        logLoading: '加载中...',
        savePending: '保存中...',
        fetchFailed: '获取失败: ',
        missingName: '请输入应用名称',
        missingExec: '请输入启动命令',
        missingLaunchCommand: '请输入启动命令',
        invalidUrl: '请输入有效的访问地址',
        updated: '已更新',
        added: '已添加',
        actionFailed: '操作失败: ',
        actionFailedShort: '操作失败',
        started: '已启动',
        stoppedToast: '已停止',
        restarted: '已重启',
        confirmDelete: (name) => `确认删除应用 "${name}"？`,
        deleted: '已删除',
        deleteFailed: '删除失败',
        confirmClear: (name) => `确认清理 "${name}" 的缓存数据？\n将清除所有Cookie、LocalStorage和缓存。`,
        cleared: '已清理',
        clearedFreed: (size) => `已清理，释放 ${size}`,
        clearFailed: '清理失败',
        clearTitle: (name) => `清理数据：${name}`,
        clearDesc: '勾选要清理的数据类型；未勾选的类型会保留。',
        clearCatCache: '缓存数据',
        clearCatCacheDesc: '网页、图片、脚本与 GPU 缓存，不影响登录状态。',
        clearCatCookies: 'Cookie 与网站标识',
        clearCatCookiesDesc: '退出已登录的网站；扩展的本地存储与登录状态保留。',
        clearCatHistory: '浏览历史',
        clearCatHistoryDesc: '历史记录、下载记录与网站图标。',
        clearCatPasswords: '密码与自动填充',
        clearCatPasswordsDesc: '已保存的密码、表单与银行卡信息。',
        clearCatBookmarks: '书签',
        clearCatBookmarksDesc: '书签栏与其他书签。',
        clearCatExtensions: '扩展插件及其数据',
        clearCatExtensionsDesc: '默认保留；勾选后已安装的扩展将被移除。',
        clearCatSiteStorage: '网站本地存储',
        clearCatSiteStorageDesc: '默认不勾选：清理 localStorage/sessionStorage。会同时删除扩展的 localStorage，无法恢复。',
        clearConfirm: '清理所选',
        clearReset: '完全重置',
        clearResetArmed: '再次点击确认重置',
        logsFor: (name) => `日志: ${name}`,
        logLoadFailed: '加载失败: ',
        backgroundOption: '后台应用',
        desktopOption: '桌面应用',
        cliOption: 'CLI 应用',
        cliBinary: 'Binary Path',
        cliEnv: '执行环境变量',
        cliEnvDefault: '（可选，调用该 CLI 时附加，每行 KEY=value）',
        cliBinaryPlaceholder: '/usr/local/bin/my-cli',
        cliEnvPlaceholder: 'NO_COLOR=1\nMY_CLI_PROFILE=default',
        missingCliBinary: '请输入 binary 路径',
        accessUrlCopied: '访问链接已复制',
        accessUrlCopyFailed: '复制访问链接失败',

        // overview groups
        settingsStreamTitle: '串流参数',
        settingsActionsTitle: '即时操作',
        settingsActionsHint: '立即生效，无需保存',
        settingsHint: '改动会立即应用并保存为下次启动的默认值。',
        suffixFps: 'fps',
        suffixKbps: 'kbps',
        suffixBps: 'bps',
        suffixSteps: '步',
        suffixSeconds: '秒',
        suffixBytes: '字节',
        dirtyIndicator: '● 未保存改动',
        metaLastRefresh: '最后刷新',
        metaJustNow: '刚刚',
        metaAutoRefresh: '自动刷新 5s',
        // overview tiles
        tileVersion: '版本',
        tileDisplay: '画面',
        tileSessions: '连接',
        tileFpsTarget: (fps) => `目标 ${fps} FPS`,
        sessionsHelpNone: '当前无观看者',
        sessionsHelpOne: '1 位观看者',
        sessionsHelpMany: (n) => `${n} 位观看者`,
        // quick actions
        quickApps: '应用',
        quickAppsDesc: '添加或管理桌面应用与后台应用',
        quickSettings: '连接质量',
        quickSettingsDesc: '调整 FPS、码率与剪贴板',
        // provider list
        // runs
    }
};

// Status, sharing and remote-app strings live in lib/i18n.js so the desktop
// toolbar can share them.
for (const lang of Object.keys(I18N)) Object.assign(I18N[lang], APP_STRINGS[lang]);

function t(key) {
    return I18N[currentLang][key];
}

function esc(s) {
    return String(s ?? '')
        .replace(/&/g, '&amp;')
        .replace(/</g, '&lt;')
        .replace(/>/g, '&gt;')
        .replace(/"/g, '&quot;');
}

function getHash(data) {
    return JSON.stringify(data.apps.map(a => ({
        id: a.id,
        status: a.status,
        size: a.data_size_human,
        url: a.url,
        exec: a.exec_command,
        launch: a.launch_command,
        autostart: a.autostart,
        ready: a.ready,
        windowReady: a.window_ready,
        launchError: a.launch_error,
        enabled: a.enabled,
        error: a.error,
        cli: a.cli_binary_path,
        install: a.install_status,
        name: a.name,
        name_revision: a.name_revision,
        icon_version: a.icon_version,
        sharing: a.sharing,
        started: a.started,
        remote: [a.remote_state, a.remote_detail, a.remote_detail_code, a.remote_detail_params, a.remote_plaintext]
    })).concat((data.capabilities?.apps || []).map(a => ({
        capId: a.id,
        tools: a.tool_count,
        diagnostics: a.diagnostics?.length || 0
    }))));
}

function setTextById(id, value) {
    const el = document.getElementById(id);
    if (el) el.textContent = value;
}

function setText(id, key) {
    setTextById(id, t(key));
}

function setPlaceholderById(id, value) {
    const el = document.getElementById(id);
    if (el) el.placeholder = value;
}

function applyTranslations() {
    document.documentElement.lang = currentLang === 'en' ? 'en' : 'zh-CN';
    document.title = t('pageTitle');
    setText('page-title', 'pageTitle');
    setText('console-subtitle', 'subtitle');
    setText('nav-overview', 'navOverview');
    setText('nav-apps', 'navApps');
    setText('nav-settings', 'navSettings');
    setText('nav-agent', 'navAgent');
    setText('nav-ai', 'navAi');
    setText('nav-advanced', 'navAdvanced');
    setText('overview-meta-auto', 'metaAutoRefresh');

    for (const [id,key] of [['display-title','displayTitle'],['display-hint','displayHint'],['display-scope-label','displayScope'],['display-width-label','displayWidth'],['display-height-label','displayHeight'],['display-scale-label','displayScale'],
        ['display-auto-fit-label','displayAutoFit'],['display-reset','displayReset'],['display-fit','displayFit'],['display-undo','displayUndo'],['display-apply','displayApply']]) setText(id,key);
    const mainOption = document.querySelector('#display-scope option[value=""]');
    if (mainOption) mainOption.textContent = t('displayMain');
    displayScopeControl?.sync();
    if (displaySnapshot) paintDisplayState(false);
    setText('settings-stream-title', 'settingsStreamTitle');
    setText('settings-actions-title', 'settingsActionsTitle');
    setText('settings-actions-hint', 'settingsActionsHint');
    setText('settings-hint', 'settingsHint');
    setText('settings-save', 'saveApply');
    setText('settings-dirty', 'dirtyIndicator');
    setText('request-keyframe', 'requestKeyframe');




    [
        ['label-target-fps', 'paramTargetFps'],
        ['help-target-fps', 'paramTargetFpsHelp'],
        ['label-video-bitrate', 'paramVideoBitrate'],
        ['help-video-bitrate', 'paramVideoBitrateHelp'],
        ['label-audio-bitrate', 'paramAudioBitrate'],
        ['help-audio-bitrate', 'paramAudioBitrateHelp'],
        ['label-binary-clipboard', 'paramBinaryClipboard'],
        ['help-binary-clipboard', 'paramBinaryClipboardHelp'],
        ['label-keyframe', 'paramKeyframe'],
        ['help-keyframe', 'paramKeyframeHelp'],
        ['label-agent-provider', 'paramAgentProvider'],
        ['help-agent-provider', 'paramAgentProviderHelp'],
        ['label-agent-max-steps', 'paramAgentMaxSteps'],
        ['help-agent-max-steps', 'paramAgentMaxStepsHelp'],
        ['label-agent-max-wall', 'paramAgentMaxWall'],
        ['help-agent-max-wall', 'paramAgentMaxWallHelp'],
        ['label-agent-screenshot-bytes', 'paramAgentScreenshotBytes'],
        ['help-agent-screenshot-bytes', 'paramAgentScreenshotBytesHelp'],
        ['label-agent-record-trajectory', 'paramAgentRecordTrajectory'],
        ['help-agent-record-trajectory', 'paramAgentRecordTrajectoryHelp'],
        ['label-agent-dry-run', 'paramAgentDryRun'],
        ['help-agent-dry-run', 'paramAgentDryRunHelp'],
        ['label-provider-endpoint', 'paramProviderEndpoint'],
        ['help-provider-endpoint', 'paramProviderEndpointHelp'],
        ['label-provider-display-name', 'paramProviderName'],
        ['label-provider-type', 'paramProviderType'],
        ['label-provider-model', 'paramProviderModel'],
        ['help-provider-model', 'paramProviderModelHelp'],
        ['label-provider-api-format', 'paramProviderApiFormat'],
        ['help-provider-api-format', 'paramProviderApiFormatHelp'],
        ['label-provider-api-key', 'paramProviderApiKey'],
        ['help-provider-api-key', 'paramProviderApiKeyHelp'],
        ['label-provider-coord-space', 'paramProviderCoordSpace'],
        ['help-provider-coord-space', 'paramProviderCoordSpaceHelp'],
        ['toggle-binary-clipboard', 'toggleEnabled'],
        ['toggle-agent-record-trajectory', 'toggleEnabled'],
        ['toggle-agent-dry-run', 'toggleEnabled'],
        ['suffix-target-fps', 'suffixFps'],
        ['suffix-video-bitrate', 'suffixKbps'],
        ['suffix-audio-bitrate', 'suffixBps'],
        ['suffix-agent-max-steps', 'suffixSteps'],
        ['suffix-agent-max-wall', 'suffixSeconds'],
        ['suffix-agent-screenshot-bytes', 'suffixBytes'],
    ].forEach(([id, key]) => setText(id, key));

    const coordDefault = document.querySelector('#provider-coord-space option[value=""]');
    if (coordDefault) coordDefault.textContent = t('defaultOption');

    setText('add-app-btn', 'addApp');
    setText('th-name', 'thName');
    setText('th-type', 'thType');
    setText('th-config', 'thConfig');
    setText('th-status', 'thStatus');
    setText('th-data', 'thData');
    setText('th-actions', 'thActions');
    setText('label-name', 'name');
    setPlaceholderById('f-name', t('namePlaceholder'));
    setText('label-app-type', 'appType');
    const bgOpt = document.querySelector('#f-app-type option[value="background"]');
    const dtOpt = document.querySelector('#f-app-type option[value="desktop"]');
    const cliOpt = document.querySelector('#f-app-type option[value="cli"]');
    const remoteOpt = document.querySelector('#f-app-type option[value="remote"]');
    if (bgOpt) bgOpt.textContent = t('backgroundOption');
    if (dtOpt) dtOpt.textContent = t('desktopOption');
    if (cliOpt) cliOpt.textContent = t('cliOption');
    if (remoteOpt) remoteOpt.textContent = t('remoteOption');
    setText('label-autostart', 'autostart');
    setText('label-launch-command', 'launchCommand');
    setText('label-launch-command-help', 'launchCommandHelp');
    setText('label-launch-cwd', 'launchCwd');
    setText('label-launch-cwd-default', 'launchCwdDefault');
    setText('label-launch-timeout', 'launchTimeout');
    setText('label-launch-timeout-default', 'launchTimeoutDefault');
    setText('label-access-url', 'accessUrl');
    setText('label-access-url-default', 'accessUrlDefault');
    setText('label-launch-env', 'launchEnv');
    setText('label-launch-env-default', 'envDefault');
    setText('label-proxy-url', 'proxyUrl');
    setText('label-proxy-url-help', 'proxyUrlHelp');
    setPlaceholderById('f-proxy-url', t('proxyUrlPlaceholder'));
    setText('label-env', 'env');
    setText('label-env-default', 'envDefault');
    setText('label-cli-binary', 'cliBinary');
    setText('label-cli-env', 'cliEnv');
    setText('label-cli-env-default', 'cliEnvDefault');
    [
        ['app-more-label', 'moreSettings'],
        ['sharing-title', 'sectionSharing'],
        ['label-share-enabled', 'shareEnabled'],
        ['help-share-enabled', 'shareEnabledHelp'],
        ['label-share-password', 'sharePassword'],
        ['help-share-password', 'sharePasswordHelp'],
        ['label-share-url', 'shareUrl'],
        ['help-share-url', 'shareUrlHelp'],
        ['share-password-generate', 'generate'],
        ['share-url-copy', 'copy'],
        ['restart-now', 'restartNow'],
        ['label-remote-url', 'remoteUrl'],
        ['label-remote-password', 'remotePassword'],
        ['remote-plaintext-hint', 'remotePlaintextHint'],
        ['remote-test', 'remoteTest'],
        ['remote-help', 'remoteHelp'],
    ].forEach(([id, key]) => setText(id, key));
    setPlaceholderById('f-remote-url', t('remoteUrlPlaceholder'));
    ['f-remote-password', 'f-share-password'].forEach(syncPasswordToggle);
    syncShareUrl();
    const notice = document.getElementById('restart-notice');
    if (notice?.dataset.key) setText('restart-notice-text', notice.dataset.key);
    setText('modal-cancel', editBuiltin || modalSaved ? 'close' : 'cancel');
    setText('log-close-btn', 'close');
    setText('runtime-log-title', 'runtimeLog');
    [
        ['desktop-launch-advanced-label', 'launchAdvanced'],
        ['help-independent-runtime', 'independentRuntimeHelp'],
        ['label-desktop-compat', 'launchCompatibility'],
        ['label-desktop-sandbox', 'launchSandbox'],
        ['desktop-sandbox-help', 'sandboxHelp'],
        ['desktop-launch-details-label', 'launchDetails'],
    ].forEach(([id, key]) => setText(id, key));
    [
        ['f-desktop-compat', ['launchAuto', 'launchElectron', 'launchRaw']],
        ['f-desktop-sandbox', ['sandboxAuto', 'sandboxPreserve', 'sandboxDisabled']],
    ].forEach(([id, keys]) => {
        [...document.getElementById(id).options].forEach((option, i) => option.textContent = t(keys[i]));
    });
    launchModeControl?.sync(); sandboxControl?.sync(); chromePreset?.translate(); renderLaunchInfo();
    renderLaunchContext();
    document.getElementById('modal-close')?.setAttribute('aria-label', t('close'));
    setPlaceholderById('f-name', t('nameInputPlaceholder'));
    setPlaceholderById('f-launch-command', t('backgroundCommandPlaceholder'));
    setPlaceholderById('f-launch-cwd', t('cwdPlaceholder'));
    setPlaceholderById('f-launch-timeout', t('timeoutPlaceholder'));
    setPlaceholderById('f-url', t('accessUrlPlaceholder'));
    setPlaceholderById('f-launch-env', t('launchEnvPlaceholder'));
    setPlaceholderById('f-env', t('envPlaceholder'));
    setPlaceholderById('f-cli-binary', t('cliBinaryPlaceholder'));
    setPlaceholderById('f-cli-env', t('cliEnvPlaceholder'));
    updateTypePlaceholders();

    if (!editId && appDialog?.kind !== 'edit') {
        setText('modal-title', 'addModal');
        setText('modal-save', appDialog?.creationAttempt ? 'retryCreate' : 'addSave');
    } else {
        setText('modal-title', 'editModal');
        setText('modal-save', 'editSave');
    }
    if (appDialog?.saving) setText('modal-save', 'savePending');
    if (appDialog?.restarting) setText('restart-now', 'restarting');

    const logTitle = document.getElementById('log-title');
    if (logTitle && !logTitle.dataset.appName) {
        logTitle.textContent = t('logsTitle');
    }
    updateSectionHeader();
    if (activeSection === 'overview') {
        updateOverviewMeta();
        renderQuickActions();
    }
}

function updateSectionHeader() {
    const titleMap = {
        overview: 'navOverview',
        apps: 'navApps',
        settings: 'navSettings',
        agent: 'navAgent',
        advanced: 'navAdvanced'
    };
    const descMap = {
        overview: 'sectionOverviewDesc',
        apps: 'sectionAppsDesc',
        settings: 'sectionSettingsDesc',
        agent: 'sectionAgentDesc',
        advanced: 'sectionAdvancedDesc'
    };
    setTextById('section-title', t(titleMap[activeSection]));
    setTextById('section-description', t(descMap[activeSection]));
}

function switchSection(section) {
    if (section !== 'settings') clearTimeout(displayPollTimer);
    if (section !== 'agent') agentSettings.leave();
    activeSection = section;
    document.body.dataset.section = section;
    document.querySelectorAll('.nav-item').forEach(btn => {
        btn.classList.toggle('active', btn.dataset.section === section);
        if (btn.dataset.section === section) btn.setAttribute('aria-current', 'page');
        else btn.removeAttribute('aria-current');
    });
    document.querySelectorAll('.section').forEach(el => {
        el.classList.toggle('active', el.id === `section-${section}`);
    });
    updateSectionHeader();
    loadSection(section);
}

async function loadSection(section = activeSection) {
    if (window.frameElement?.hasAttribute('data-app-dialog')) return;
    if (section === 'overview') await loadOverview();
    if (section === 'apps') await load();
    if (section === 'settings') await loadSettings();
    if (section === 'agent') await agentSettings.load();
    if (section === 'advanced') await advancedSettings.load();
}

// Dot colour for each remote_state of a remote app.
const REMOTE_STATUS_CLASS = {
    disconnected: 'disconnected',
    connecting: 'connecting',
    starting: 'connecting',
    connected: 'connected',
    stopped: 'stopped',
    not_ready: 'warning',
    auth_required: 'error',
    incompatible: 'error',
    unreachable: 'error'
};

function isActive(a) {
    return a.app_type === 'remote' ? !!a.started : a.status === 'running' || a.status === 'starting';
}

function appStatus(a) {
    if (a.app_type === 'remote') {
        const state = a.remote_state || (a.started ? 'connecting' : 'disconnected');
        const detail = serverErrorText({ error: a.remote_detail, code: a.remote_detail_code, params: a.remote_detail_params });
        return { text: remoteStateText(state), cls: REMOTE_STATUS_CLASS[state] || 'error', detail };
    }
    if (a.app_type === 'cli') {
        const key = a.install_status || 'missing';
        return { text: t(key) || key, cls: a.installed ? 'running' : 'stopped', detail: a.install_error || '' };
    }
    if (a.launch_error?.code === 'app_process_stopped') {
        return { text: t('processStopped'), cls: 'warning', detail: serverErrorText(a.launch_error) };
    }
    let text = a.enabled === false ? t('disabledByAdmin') : (t(a.status) || a.status);
    if (a.app_type === 'desktop' && a.status === 'running' && typeof a.window_ready === 'boolean') {
        text = t(a.window_ready ? 'desktopWindowReady' : 'desktopWaitingWindow');
    }
    return { text, cls: a.status, detail: serverErrorText(a.launch_error) || a.error || '' };
}

// restart_required compares the running app's runtime with its saved settings.
function sharingBadge(a) {
    const sharing = a.app_type === 'desktop' ? a.sharing : null;
    if (!sharing) return '';
    if (sharing.enabled && !sharing.restart_required) return `<span class="badge-ok">${esc(t('badgeShared'))}</span>`;
    if (sharing.enabled) return `<span class="badge-warn">${esc(t('badgeSharedRestart'))}</span>`;
    if (sharing.restart_required) return `<span class="badge-warn" title="${esc(t('badgeRestartStopTitle'))}">${esc(t('badgeRestart'))}</span>`;
    return '';
}

function appActionLabel(action, name) {
    return t('appAction')(action, name);
}

function createAppButton(key, cls, a, onClick) {
    const text = t(key);
    const btn = createBtn(text, cls, onClick, appActionLabel(text, a.name));
    btn.dataset.appAction = key;
    return btn;
}

function syncAppCards() {
    document.querySelectorAll('#app-list tr[data-app-id]').forEach(row => {
        const open = row.dataset.appId === expandedAppId;
        row.classList.toggle('app-open', open);
        const btn = row.querySelector('.btn-more');
        if (!btn) return;
        const text = t(open ? 'less' : 'more');
        btn.textContent = text;
        btn.setAttribute('aria-expanded', open ? 'true' : 'false');
        btn.setAttribute('aria-label', appActionLabel(text, btn.dataset.appName || ''));
    });
}

function captureAppListFocus() {
    const active = document.activeElement;
    if (!active?.matches?.('button')) return null;
    const row = active.closest('#app-list tr[data-app-id]');
    if (!row) return null;
    return { appId: row.dataset.appId, action: active.dataset.appAction || '' };
}

function canRestoreFocusTo(btn) {
    if (!btn || btn.disabled) return false;
    const style = getComputedStyle(btn);
    return style.display !== 'none' && style.visibility !== 'hidden' && btn.getClientRects().length > 0;
}

function restoreAppListFocus(tb, saved) {
    if (!saved) return;
    const row = [...tb.querySelectorAll('tr[data-app-id]')].find(r => r.dataset.appId === saved.appId);
    if (!row) return;
    const buttons = [...row.querySelectorAll('button')];
    const usable = action => {
        const btn = buttons.find(b => b.dataset.appAction === action);
        return canRestoreFocusTo(btn) ? btn : null;
    };
    let target = usable(saved.action);
    if (!target && (saved.action === 'start' || saved.action === 'stop')) {
        target = usable(saved.action === 'start' ? 'stop' : 'start');
    }
    if (!target) {
        const more = row.querySelector('.btn-more');
        target = canRestoreFocusTo(more) ? more : null;
    }
    target?.focus({ preventScroll: true });
}

async function load() {
    const generation = ++appsLoadGeneration;
    try {
        const [appsResp, capResp] = await Promise.all([
            fetch(API),
            fetch(CAP_API).catch(() => null)
        ]);
        const d = await appsResp.json();
        const caps = capResp && capResp.ok ? await capResp.json() : null;
        if (generation !== appsLoadGeneration || (d.order_revision ?? -1) < latestOrderRevision) return;
        latestOrderRevision = d.order_revision ?? latestOrderRevision;
        for (const app of d.apps || []) {
            const previous = latestNames.get(app.id);
            if (previous && previous.name_revision > app.name_revision) {
                app.name = previous.name; app.name_revision = previous.name_revision;
            } else latestNames.set(app.id, { name: app.name, name_revision: app.name_revision });
            if (app.id === editId && editApp && app.name_revision > editApp.name_revision) {
                const input = document.getElementById('f-name');
                // Keep a dirty draft and its baseline so a concurrent rename
                // produces a conflict instead of an unnoticed overwrite.
                if (input.value.trim() === editApp.name) {
                    input.value = app.name;
                    editApp = { ...editApp, name: app.name, name_revision: app.name_revision };
                }
            }
        }
        d.capabilities = caps;
        const capByApp = new Map((caps?.apps || []).map(app => [app.id, app]));

        const currentHash = getHash(d);
        if (currentHash === lastDataHash) return;
        lastDataHash = currentHash;

        const tb = document.getElementById('app-list');
        if (!d.apps || !d.apps.length) {
            tb.innerHTML = `<tr role="row"><td role="cell" colspan="6" class="empty">${esc(t('empty'))}</td></tr>`;
            return;
        }

        const fragment = document.createDocumentFragment();
        d.apps.forEach((a, appIndex) => {
            const tr = document.createElement('tr');
            tr.dataset.appId = a.id;
            tr.id = `app-row-${appIndex}`;
            tr.setAttribute('role', 'row');
            const cap = capByApp.get(a.id);
            const isRemote = a.app_type === 'remote';
            const type = isRemote ? t('remote') : a.app_type === 'desktop' ? t('desktop') : (a.app_type === 'cli' ? t('cli') : t('background'));
            const capLines = cap ? capabilitySummaryLines(cap) : [];
            const configStr = isRemote ? (a.url || '') : a.builtin ? t('miaoService') : a.app_type === 'desktop'
                ? (a.desktop_preset === 'web' ? a.url : a.exec_command) || ''
                : a.app_type === 'cli'
                    ? [a.cli_binary_path || '', ...capLines].filter(Boolean).join('\n')
                    : [a.url ? `${t('visit')}: ${a.url}` : '', a.launch_command ? `cmd: ${a.launch_command}` : ''].filter(Boolean).join('\n');
            const configShort = configStr.length > 30 ? configStr.slice(0, 30) + '...' : configStr;
            const plaintext = isRemote && a.remote_plaintext ? `<span class="badge-warn">${esc(t('badgePlaintext'))}</span>` : '';
            const plaintextCard = isRemote && a.remote_plaintext ? `<span class="badge-warn card-plaintext">${esc(t('badgePlaintext'))}</span>` : '';
            const status = appStatus(a);
            const dataText = a.app_type === 'cli' ? '-' : a.data_size_human;
            const launchErrorText = a.launch_error ? serverErrorText(a.launch_error) : '';
            const statusDetail = status.detail && status.detail !== launchErrorText && status.detail !== status.text ? status.detail : '';
            const showDataDetail = !isRemote && a.app_type !== 'cli' && !!dataText;

            tr.innerHTML = `
                <td class="cell-name" role="cell"><strong>${esc(a.name)}</strong></td>
                <td class="cell-type" role="cell"><span class="badge">${esc(type)}</span></td>
                <td class="cell-config${configStr ? ' card-detail' : ''}" role="cell" title="${esc(configStr)}">${plaintext ? `<div class="config-cell"><span class="config-short">${esc(configShort)}</span>${plaintext}</div>` : `<span class="config-short">${esc(configShort)}</span>`}<div class="config-full">${esc(configStr)}</div></td>
                <td class="cell-status" role="cell">
                    <div class="status-wrapper">
                        <span class="status status-${esc(status.cls)}"></span>
                        <span class="status-text" title="${esc(status.detail)}">${esc(status.text)}</span>
                        ${sharingBadge(a)}
                        ${plaintextCard}
                    </div>
                    ${a.launch_error ? `<div class="launch-error">${esc(launchErrorText)}</div>` : ''}
                    ${statusDetail ? `<div class="status-detail">${esc(statusDetail)}</div>` : ''}
                </td>
                <td class="cell-data data-size${showDataDetail ? ' card-detail' : ''}" role="cell"><span class="data-label">${esc(t('thData') + ': ')}</span><span class="data-value">${esc(isRemote ? '-' : dataText)}</span></td>
                <td class="actions" role="cell"></td>
            `;

            const actionsCell = tr.querySelector('.actions');
            let hasDetailActions = false;
            const detailButton = (btn) => {
                btn.classList.add('btn-more-detail');
                hasDetailActions = true;
                return btn;
            };

            if (a.app_type !== 'cli') {
                if (isActive(a)) {
                    actionsCell.append(createAppButton('stop', 'btn-stop btn-sm', a, () => act(a.id, 'stop')));
                    if (!isRemote) {
                        const restartBtn = createAppButton('restart', 'btn-restart btn-sm', a, () => act(a.id, 'restart'));
                        restartBtn.disabled = a.enabled === false;
                        actionsCell.append(detailButton(restartBtn));
                    }
                } else {
                    const startBtn = createAppButton('start', 'btn-start btn-sm', a, () => act(a.id, 'start'));
                    startBtn.disabled = a.enabled === false;
                    actionsCell.append(startBtn);
                }
            }

            const editBtn = createAppButton('edit', 'btn-edit btn-sm', a, () => showEdit(a.id));
            if (a.icon_version) {
                const icon = new Image();
                icon.alt = '';
                icon.className = 'web-app-icon';
                icon.onerror = () => icon.remove();
                icon.src = API + '/' + encodeURIComponent(a.id) + '/icon?v=' + encodeURIComponent(a.icon_version);
                tr.cells[0].prepend(icon);
            }
            const logBtn = createAppButton('log', 'btn-log btn-sm', a, () => showLogs(a.id, a.name));
            const clearBtn = createAppButton('clear', 'btn-clear btn-sm', a, () => clearData(a));
            const delBtn = createAppButton('delete', 'btn-delete btn-sm', a, () => del(a.id, a.name));

            actionsCell.append(editBtn);
            if (a.panel_url) {
                const panelBtn = createAppButton('configureProxy', 'btn-visit btn-sm', a, () => window.open(a.panel_url, '_blank', 'noopener'));
                panelBtn.disabled = a.enabled === false;
                actionsCell.append(panelBtn);
            } else if (a.app_type !== 'desktop' && !isRemote && a.url) {
                actionsCell.append(createAppButton('visit', 'btn-visit btn-sm', a, () => copyAccessUrl(a.url)));
            }
            if (a.app_type !== 'cli' && !isRemote) {
                actionsCell.append(detailButton(logBtn));
                if (a.can_clear_data !== false) actionsCell.append(detailButton(clearBtn));
            }
            if (a.can_delete !== false) actionsCell.append(detailButton(delBtn));
            if (hasDetailActions) actionsCell.classList.add('has-detail-actions');

            if (configStr || statusDetail || showDataDetail || hasDetailActions) {
                const moreBtn = createBtn('', 'btn-more btn-sm', () => {
                    expandedAppId = expandedAppId === a.id ? null : a.id;
                    syncAppCards();
                });
                moreBtn.dataset.appAction = 'more';
                moreBtn.dataset.appName = a.name;
                moreBtn.setAttribute('aria-controls', tr.id);
                actionsCell.append(moreBtn);
            }
            fragment.appendChild(tr);
        });

        const focusBefore = captureAppListFocus();
        tb.innerHTML = '';
        tb.appendChild(fragment);
        if (expandedAppId && !tb.querySelector(`tr[data-app-id="${CSS.escape(expandedAppId)}"] .btn-more`)) expandedAppId = null;
        syncAppCards();
        restoreAppListFocus(tb, focusBefore);
    } catch (e) {
        console.error('Load failed:', e);
    }
}

function capabilitySummaryLines(cap) {
    const lines = [];
    if (cap.tool_count) lines.push(`${t('capTools')}: ${cap.tool_count}`);
    if ((cap.capabilities || []).includes('cli_describe')) {
        lines.push(t('capDescribeOk'));
    } else if ((cap.diagnostics || []).some(d => String(d.code || '').startsWith('describe_'))) {
        lines.push(t('capDescribeFailed'));
    }
    return lines;
}

// ---------- Overview ----------

async function loadOverview() {
    try {
        const d = await fetchJson(`${CONSOLE_API}/overview`);
        overviewCache = d;
        lastOverviewAt = Date.now();
        renderOverviewTiles(d);
        renderQuickActions();
        updateOverviewMeta();
    } catch (e) {
        toast(t('fetchFailed') + e, 'err');
    }
}

function renderOverviewTiles(d) {
    const grid = document.getElementById('overview-grid');
    if (!grid) return;
    grid.innerHTML = '';

    const commit = d.build?.commit;
    const versionHelp = commit && commit !== 'unknown' ? commit.slice(0, 12) : '';

    const sessions = d.connections?.webrtc_sessions ?? 0;
    let sessionsHelp;
    if (sessions === 0) sessionsHelp = t('sessionsHelpNone');
    else if (sessions === 1) sessionsHelp = t('sessionsHelpOne');
    else sessionsHelp = t('sessionsHelpMany')(sessions);

    const tiles = [
        {
            label: t('tileVersion'),
            value: d.version || '—',
            help: versionHelp,
            tone: 'tone-info',
        },
        {
            label: t('tileDisplay'),
            value: `${d.display?.width || 0}×${d.display?.height || 0}`,
            help: d.display?.state ? t('displayDimensions')(d.display.state) : t('tileFpsTarget')(d.runtime?.target_fps ?? 0),
            tone: 'tone-muted',
        },
        {
            label: t('tileSessions'),
            value: String(sessions),
            help: sessionsHelp,
            tone: sessions > 0 ? 'tone-ok' : 'tone-muted',
        },
    ];

    tiles.forEach(({ label, value, help, tone }) => {
        const tile = document.createElement('div');
        tile.className = `summary-tile ${tone}`;
        tile.innerHTML = `
            <div class="summary-label">${esc(label)}</div>
            <div class="summary-value">${esc(value)}</div>
            <div class="summary-help">${help ? `<span class="summary-dot"></span>${esc(help)}` : ''}</div>`;
        grid.appendChild(tile);
    });
}

function renderQuickActions() {
    const box = document.getElementById('overview-quick-actions');
    if (!box) return;
    const cards = [
        { jump: 'apps', icon: '⊞', label: t('quickApps'), desc: t('quickAppsDesc') },
        { jump: 'settings', icon: '⚙', label: t('quickSettings'), desc: t('quickSettingsDesc') },
    ];
    box.innerHTML = cards.map(c => `
        <button type="button" class="quick-card" data-jump="${esc(c.jump)}">
            <span class="quick-icon" aria-hidden="true">${esc(c.icon)}</span>
            <div>
                <strong>${esc(c.label)}</strong>
                <small>${esc(c.desc)}</small>
            </div>
        </button>`).join('');
}

function updateOverviewMeta() {
    const el = document.getElementById('overview-meta-text');
    if (!el) return;
    const rel = lastOverviewAt ? formatRelative(lastOverviewAt) : t('metaJustNow');
    el.textContent = `${t('metaLastRefresh')} ${rel}`;
}

function formatRelative(ms) {
    const sec = Math.max(0, Math.floor((Date.now() - ms) / 1000));
    if (sec < 5) return t('metaJustNow');
    if (sec < 60) return `${sec}s`;
    const min = Math.floor(sec / 60);
    if (min < 60) return `${min}m`;
    const hr = Math.floor(min / 60);
    return `${hr}h`;
}

function formatDuration(ms) {
    if (!ms || ms < 0) return '0s';
    if (ms < 1000) return `${Math.round(ms)}ms`;
    const s = Math.round(ms / 1000);
    if (s < 60) return `${s}s`;
    const m = Math.floor(s / 60), r = s % 60;
    return r ? `${m}m ${r}s` : `${m}m`;
}

function formatNumber(n) {
    if (!Number.isFinite(n)) return '0';
    if (n >= 1000) return n.toLocaleString();
    return String(n);
}

function pad2(n) { return String(n).padStart(2, '0'); }

// Absolute local datetime, e.g. "2026-05-23 14:08:31"
function formatDateTime(ms) {
    if (!ms) return '—';
    const d = new Date(ms);
    return `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ` +
        `${pad2(d.getHours())}:${pad2(d.getMinutes())}:${pad2(d.getSeconds())}`;
}

// Compact local date+time for cards, e.g. "05-23 14:08"
function formatDateTimeShort(ms) {
    if (!ms) return '—';
    const d = new Date(ms);
    return `${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
}

// Offset from a base, e.g. "+12.4s" / "+1m 03s"
function formatOffset(ms) {
    if (ms == null || ms < 0) return '+0s';
    if (ms < 1000) return `+${Math.round(ms)}ms`;
    const s = ms / 1000;
    if (s < 60) return `+${s.toFixed(1)}s`;
    const m = Math.floor(s / 60), r = Math.round(s % 60);
    return `+${m}m ${pad2(r)}s`;
}

// ---------- Settings ----------

async function loadSettings() {
    await loadDisplayScopes();
    try {
        const d = await fetchJson(`${CONSOLE_API}/settings`);
        const current = d.saved || d.current || {};
        setValue('set-target-fps', current.target_fps ?? d.current?.target_fps ?? 60);
        setValue('set-video-bitrate', current.video_bitrate_kbps ?? d.current?.video_bitrate_kbps ?? 8000);
        setValue('set-audio-bitrate', current.audio_bitrate ?? d.current?.audio_bitrate ?? 128000);
        const binChk = document.getElementById('set-binary-clipboard');
        if (binChk) binChk.checked = !!(current.binary_clipboard_enabled ?? d.current?.binary_clipboard_enabled);
        snapshotDirtyGroup('settings');
        markDirty('settings', false);
    } catch (e) {
        toast(t('fetchFailed') + e, 'err');
    }
}

async function loadDisplayScopes() {
    clearTimeout(displayPollTimer);
    const generation = ++displayLoading;
    displaySnapshot = displayUndo = null;
    disableDisplay(true);
    try {
        const d = await fetchJson(API);
        if (generation !== displayLoading) return;
        const select = document.getElementById('display-scope');
        const options = [new Option(t('displayMain'), '')];
        for (const app of d.apps || []) {
            if (app.app_type === 'desktop' && app.status === 'running') options.push(new Option(app.name, app.id));
        }
        let preferred = displayScopeChoice;
        if (preferred === null) {
            // The managing page owns the selection. Only read it from a same-origin viewer.
            try { preferred = window.parent.__ivncLocalDisplayId?.(); } catch (_) {}
        }
        select.replaceChildren(...options);
        select.value = options.some(o => o.value === preferred) ? preferred : '';
        displayScopeControl?.sync();
        await loadDisplay();
    } catch (e) {
        if (generation === displayLoading) setTextById('display-status', t('fetchFailed') + e);
    }
}

function fillDisplay({ width, height, scale }) {
    setValue('display-width', width);
    setValue('display-height', height);
    const select = document.getElementById('display-scale');
    const choices = new Set(Array.from({ length: 9 }, (_, i) => 1 + i / 4));
    choices.add(scale);
    select.replaceChildren(...[...choices].sort((a, b) => a - b).map(value =>
        new Option(scaleLabel(value), String(value), false, value === scale)));
    displayScaleControl.sync();
}

function disableDisplay(disabled) {
    // A locked or pending desktop still allows a local preference change.
    displayAutoFit.disabled = !displaySnapshot;
    for (const name of ['width', 'height', 'scale', 'fit', 'reset', 'apply', 'undo']) {
        document.getElementById('display-' + name).disabled = disabled;
    }
    displayScaleControl.sync();
}

function paintDisplayState(resetInputs = true) {
    const s = displaySnapshot;
    displayAutoFit.parentElement.hidden = !s.base;
    displayAutoFit.checked = fitsAll();
    if (resetInputs) fillDisplay(desktopSelection(s));
    disableDisplay(s.locked || !!s.pending);
    document.getElementById('display-undo').hidden = !displayUndo || s.locked || !!s.pending;
    setTextById('display-hint', t(s.base ? 'displayHint' : 'displayLegacy'));
    let status = t('displayDimensions')(s);
    if (s.base && s.fit) {
        status = `${t('displayFitActive')} · ${status} · ${t('displayBase')} ${s.base.width}×${s.base.height} @ ${scaleLabel(s.base.scale)}`;
    }
    setTextById('display-status', s.locked ? t('displayLocked') : s.pending ? t('displayBusy') : status);
    clearTimeout(displayPollTimer);
    if (s.pending && activeSection === 'settings') displayPollTimer = setTimeout(() => loadDisplay(), 300);
}

async function loadDisplay(resetInputs = true) {
    clearTimeout(displayPollTimer);
    const generation = ++displayLoading;
    displaySnapshot = displayUndo = null;
    disableDisplay(true);
    displayAutoFit.parentElement.hidden = true;
    document.getElementById('display-undo').hidden = true;
    try {
        const s = await fetchJson(displayUrl(document.getElementById('display-scope').value));
        if (generation !== displayLoading) return;
        displaySnapshot = s; paintDisplayState(resetInputs);
    } catch(e) { if (generation === displayLoading) setTextById('display-status', t('fetchFailed') + e); }
}

async function saveDisplay(action) {
    const previous = displaySnapshot;
    const toggle = action === 'auto';
    if (!previous || (toggle ? !previous.base : previous.locked || previous.pending)) return;
    const refocus = toggle && document.activeElement === displayAutoFit;
    clearTimeout(displayPollTimer);
    const scope = document.getElementById('display-scope').value;
    const generation = ++displayLoading;
    displaySnapshot = null;
    disableDisplay(true);
    setTextById('display-status', t('displayBusy'));
    try {
        if (action === 'reset') {
            const { display } = await fetchJson(CONSOLE_API + '/overview');
            if (generation !== displayLoading) return;
            fillDisplay({ width: display.configured_width, height: display.configured_height,
                scale: Math.round((display.configured_scale ?? 1) * 120) / 120 });
        }
        const selection = action === 'undo' ? displayUndo : {
            width: numberValue('display-width'), height: numberValue('display-height'), scale: numberValue('display-scale'),
        };
        const { state, undo } = await (toggle
            ? toggleDeviceFit(scope, previous, displayAutoFit.checked)
            : changeDesktop(scope, previous, action, selection));
        if (generation !== displayLoading) return;
        displaySnapshot = state;
        if (state === previous) return paintDisplayState(false);
        displayUndo = undo;
        paintDisplayState();
        toast(t(toggle || action === 'fit' || action === 'undo' ? 'displayChanged' : 'displaySaved'), 'ok');
        loadOverview();
    } catch(e) {
        if (generation !== displayLoading) return;
        // Never resubmit an old selection automatically after a conflict.
        const reason = { 409: 'displayConflict', 423: 'displayLocked', 400: 'displayInvalid' }[e.status];
        toast(reason ? t(reason) : t('actionFailed') + e, 'err');
        await loadDisplay(e.status !== 400);
    } finally {
        if (toggle) displayAutoFit.checked = fitsAll();
        if (refocus && document.activeElement === document.body) displayAutoFit.focus({ preventScroll: true });
    }
}

async function saveSettings() {
    const body = {
        target_fps: numberValue('set-target-fps'),
        video_bitrate_kbps: numberValue('set-video-bitrate'),
        audio_bitrate: numberValue('set-audio-bitrate'),
        binary_clipboard_enabled: document.getElementById('set-binary-clipboard').checked
    };
    const result = await putJson(`${CONSOLE_API}/settings`, body);
    toast(result?.pending_workers ? (getLang() === 'en' ? 'Saved; retrying settings for unavailable apps' : '已保存，暂不可用应用的设置正在重试') : t('settingsSaved'), 'ok');
    snapshotDirtyGroup('settings');
    markDirty('settings', false);
    loadOverview();
}

async function requestKeyframe() {
    await fetchJson(`${CONSOLE_API}/keyframe`, { method: 'POST' });
    toast(t('requestKeyframe'), 'ok');
}

// ---------- Agent config ----------

// ---------- Providers ----------

// ---------- Runs ----------

// ---------- Run detail ----------


function truncate(s, n) {
    s = String(s ?? '');
    return s.length > n ? s.slice(0, n) + '…' : s;
}

// Quiet refresh of the open detail overlay: re-fetch steps + report and
// re-render in place, preserving the user's filter, expanded rows and scroll.
// ---------- Misc ----------

async function fetchJson(url, options = {}) {
    const r = await fetch(url, { cache: 'no-store', ...options });
    const d = await parseJsonResponse(r);
    if (!r.ok || d.error) throw new Error(serverErrorText(d) || r.statusText);
    return d;
}

async function putJson(url, body) {
    const r = await fetch(url, {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body)
    });
    const d = await parseJsonResponse(r);
    if (!r.ok || d.error) throw Object.assign(new Error(serverErrorText(d) || r.statusText), { code: d.code });
    return d;
}

async function postJson(url, body, options = {}) {
    const r = await fetch(url, {
        ...options,
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body)
    });
    const d = await parseJsonResponse(r);
    if (!r.ok || d.error) throw new Error(serverErrorText(d) || r.statusText);
    return d;
}

async function parseJsonResponse(response) {
    const text = await response.text();
    if (!text) return {};
    try {
        return JSON.parse(text);
    } catch (e) {
        const message = response.ok
            ? `Invalid JSON response: ${text.slice(0, 160)}`
            : `${response.status} ${response.statusText}: ${text.slice(0, 160)}`;
        return { error: message };
    }
}

function setValue(id, value) {
    const el = document.getElementById(id);
    if (el) el.value = value ?? '';
}

function numberValue(id) {
    const value = Number(document.getElementById(id).value);
    return Number.isFinite(value) ? value : 0;
}

function createBtn(text, cls, onClick, ariaLabel = '') {
    const b = document.createElement('button');
    b.className = 'btn ' + cls;
    b.textContent = text;
    if (ariaLabel) b.setAttribute('aria-label', ariaLabel);
    b.addEventListener('click', onClick);
    return b;
}

// ---------- Dirty tracking ----------

const dirtySnapshots = new Map();

function snapshotDirtyGroup(group) {
    const snap = {};
    document.querySelectorAll(`[data-dirty-group="${group}"]`).forEach(el => {
        snap[el.id] = inputSignature(el);
    });
    dirtySnapshots.set(group, snap);
}

function inputSignature(el) {
    if (el.type === 'checkbox') return el.checked ? '1' : '0';
    return el.value ?? '';
}

function markDirty(group, isDirty) {
    const el = document.getElementById(group + '-dirty');
    if (el) el.hidden = !isDirty;
}

function reconcileDirty(group) {
    const snap = dirtySnapshots.get(group);
    if (!snap) return;
    let dirty = false;
    document.querySelectorAll(`[data-dirty-group="${group}"]`).forEach(el => {
        if (inputSignature(el) !== (snap[el.id] ?? '')) dirty = true;
    });
    markDirty(group, dirty);
}

function bindDirtyTracking() {
    ['settings'].forEach(group => {
        document.querySelectorAll(`[data-dirty-group="${group}"]`).forEach(el => {
            const evt = el.type === 'checkbox' || el.tagName === 'SELECT' ? 'change' : 'input';
            el.addEventListener(evt, () => reconcileDirty(group));
            if (el.type !== 'checkbox' && el.tagName !== 'SELECT') {
                el.addEventListener('change', () => reconcileDirty(group));
            }
        });
    });
}

async function copyAccessUrl(url) {
    try {
        await copyText(url);
        toast(t('accessUrlCopied'), 'ok');
    } catch (e) {
        console.warn('Failed to copy access URL:', e);
        toast(t('accessUrlCopyFailed'), 'err');
    }
}

async function copyText(text) {
    if (navigator.clipboard?.writeText && window.isSecureContext) {
        await navigator.clipboard.writeText(text);
        return;
    }

    const input = document.createElement('textarea');
    input.value = text;
    input.setAttribute('readonly', '');
    input.style.position = 'fixed';
    input.style.top = '-9999px';
    input.style.left = '-9999px';
    document.body.appendChild(input);
    input.focus();
    input.select();

    try {
        if (!document.execCommand('copy')) {
            throw new Error('execCommand copy returned false');
        }
    } finally {
        input.remove();
    }
}

// ---------- App dialog ----------

const APP_FIELDS = ['f-name', 'f-url', 'f-launch-command', 'f-launch-cwd', 'f-launch-timeout', 'f-launch-env',
    'f-exec', 'f-env', 'f-proxy-url', 'f-cli-binary', 'f-cli-env', 'f-remote-url', 'f-remote-password'];

// Clears per-open state so nothing leaks between apps.
function resetModal() {
    appSkills.reset();
    appMemories.reset();
    launchContext = null;
    launchInfo = null;
    document.getElementById('app-more').open = false;
    document.getElementById('desktop-launch-advanced').open = false;
    document.getElementById('desktop-launch-details').open = false;
    setValue('f-desktop-compat', 'auto'); setValue('f-desktop-sandbox', 'auto');
    updateDesktopLaunchControls(); renderLaunchInfo();
    renderLaunchContext();
    editId = null;
    editBuiltin = false;
    chromePreset?.reset();
    editApp = null;
    sharingState = null;
    appSignature = '';
    modalSaved = false;
    APP_FIELDS.forEach(id => setValue(id, ''));
    document.getElementById('f-autostart').checked = false;
    ['f-remote-password', 'f-share-password'].forEach(id => setPasswordVisible(id, false));
    document.getElementById('remote-plaintext-hint').hidden = true;
    setTestResult('', '');
    document.getElementById('sharing-section').hidden = true;
    document.getElementById('f-share-enabled').checked = false;
    document.getElementById('f-share-enabled').disabled = false;
    document.getElementById('sharing-fields').hidden = true;
    document.getElementById('app-fields').disabled = false;
    setValue('f-share-password', '');
    setPlaceholderById('f-share-password', '');
    setValue('f-share-url', '');
    syncShareUrl();
    showRestartNotice(null);
    clearFormErrors();
    document.getElementById('remote-test').disabled = false;
    document.getElementById('restart-now').disabled = false;
    setText('restart-now', 'restartNow');
}

function openAppDialog(loadContext = true) {
    if (!dialogs.close(false)) return null;
    resetModal();
    const modal = document.getElementById('modal');
    appDialog = dialogs.open(modal, () => {
        appTypeControl?.close(); launchModeControl?.close(); sandboxControl?.close(); chromePreset?.close();
        appDialog = null;
        modal.classList.remove('loading');
        modal.removeAttribute('aria-busy');
        resetModal();
    });
    appDialog.draftId = newCreationId();
    if (loadContext) loadLaunchContext(appDialog);
    return appDialog;
}

async function loadLaunchContext(session) {
    try {
        const context = await fetchJson(API + '/launch-context', { signal: session.abort.signal });
        if (!session.isCurrent()) return;
        launchContext = context;
    } catch (_) {
        if (!session.isCurrent()) return;
        launchContext = null;
    }
    renderLaunchContext();
}

function renderLaunchContext() {
    const identity = launchContext?.identity;
    setTextById('desktop-launch-context', identity
        ? t('launchIdentity')(identity)
        : t('launchContextUnavailable'));
}

function renderLaunchInfo() {
    const info = launchInfo;
    setTextById('desktop-launch-info', info ? [
        `${t('launchReason')}: ${t('launchReasons')[info.reason] || info.reason}`,
        `UID: ${info.uid}`,
        info.executable && `${t('launchProgram')}: ${info.executable}`,
        info.electron?.version && `Electron: ${info.electron.version}`,
        `${t('launchOriginal')}: ${info.original_command}`,
        `${t('launchAdded')}: ${info.added_args.join(' ') || '—'}`,
        `${t('launchEffective')}: ${info.effective_command}`,
    ].filter(Boolean).join('\n') : t('launchNoDetails'));
}

async function loadLaunchInfo() {
    const session = appDialog, id = editId;
    if (!id || !session?.isCurrent()) { renderLaunchInfo(); return; }
    try {
        const data = await fetchJson(`${API}/${id}/launch-info`, { signal: session.abort.signal });
        if (!session.isCurrent() || editId !== id) return;
        launchInfo = data.launch_info; renderLaunchInfo();
    } catch (_) {
        if (session.isCurrent()) setText('desktop-launch-info', 'launchDetailsUnavailable');
    }
}

function focusAppField() {
    const type = document.getElementById('f-app-type').value;
    const first = document.querySelector({
        desktop: '#f-desktop-preset + button:enabled, #f-chrome-manual:enabled, #f-chrome-profile:enabled',
        background: '#f-launch-command', cli: '#f-cli-binary', remote: '#f-name',
    }[type]);
    const touch = navigator.maxTouchPoints > 0 || matchMedia('(pointer: coarse)').matches;
    const modal = appDialog.element.querySelector('.modal');
    modal.scrollTop = 0;
    appDialog.initialFocus = first && (!touch || first.matches('button, [type=checkbox]')) ? first : modal;
    dialogs.focus();
}

function showAdd(onOpen) {
    const session = openAppDialog(false);
    if (!session) return;
    openAppMarket({
        dialogs, session, onOpen, newCreationId, createDesktopRecord,
        async onInstalled(app) {
            await load();
            document.querySelector(`#app-list [data-app-id="${CSS.escape(app.id)}"]`)?.scrollIntoView({ block: 'nearest' });
        },
        showCustom() {
            loadLaunchContext(session);
            showCustomAdd();
        },
        leaveCustom() { chromePreset.close(); },
    });
}

function showCustomAdd() {
    const modal = document.getElementById('modal');
    modal.querySelector('#modal-title').textContent = t('addModal');
    modal.querySelector('#modal-save').textContent = t('addSave');
    sharingState = { enabled: false, password_set: false, password_viewable: false, share_path: null };
    document.getElementById('f-app-type').value = 'desktop';
    updateAppTypeVisibility();
    focusAppField();
}

function openToolbarAppAction({ action, id, name, onOpen }) {
    if (action === 'add') return showAdd(onOpen);
    if (typeof id !== 'string' || !id) return;
    if (action === 'edit') showEdit(id);
    else if (action === 'logs') showLogs(id, name || id);
}

window.addEventListener('message', event => {
    if (event.origin === location.origin && event.source === parent && event.data?.type === 'ivnc-toolbar-app-action') {
        openToolbarAppAction(event.data);
    }
});

async function showEdit(id) {
    const session = openAppDialog();
    if (!session) return;
    session.kind = 'edit';
    const modal = document.getElementById('modal');
    modal.classList.add('loading');
    modal.setAttribute('aria-busy', 'true');
    modal.querySelector('#modal-title').textContent = t('editModal');
    document.getElementById('modal-save').disabled = true;
    try {
        // Reopening the same app waits for the previous submitted operation,
        // so it cannot read and overwrite an intermediate app/sharing state.
        if (pendingAppWrites.has(id)) await pendingAppWrites.get(id);
        if (!session.isCurrent()) return;
        const a = await fetchJson(API + '/' + id, { signal: session.abort.signal });
        if (!session.isCurrent()) return;
        editId = id;
        editApp = a;
        editBuiltin = a.builtin === true && a.managed_by === 'ivnc';

        modal.querySelector('#modal-title').textContent = t('editModal');
        modal.querySelector('#modal-save').textContent = t('editSave');

        const appType = a.app_type || 'background';
        document.getElementById('f-name').value = a.name;
        document.getElementById('f-app-type').value = appType;
        document.getElementById('f-autostart').checked = !!a.autostart;

        if (appType === 'remote') {
            document.getElementById('f-remote-url').value = a.url || '';
            syncPlaintextHint();
        } else if (appType === 'desktop') {
            document.getElementById('f-env').value = envToText(a.env_vars);
            setValue('f-desktop-compat', a.desktop_launch?.compatibility || 'auto');
            setValue('f-desktop-sandbox', a.desktop_launch?.sandbox || 'auto');
        } else if (appType === 'cli') {
            document.getElementById('f-cli-binary').value = a.cli_binary_path || '';
            document.getElementById('f-cli-env').value = envToText(a.cli_env_vars);
        } else {
            document.getElementById('f-url').value = a.url || '';
            document.getElementById('f-launch-command').value = a.launch_command || '';
            document.getElementById('f-launch-cwd').value = a.launch_cwd || '';
            document.getElementById('f-launch-timeout').value = a.launch_wait_timeout_secs || '';
            document.getElementById('f-launch-env').value = envToText(a.launch_env_vars);
        }
        if (appType === 'desktop') chromePreset?.load(a);
        updateAppTypeVisibility();
        const advanced = document.getElementById('desktop-launch-advanced');
        advanced.open = appType === 'desktop' && !advanced.hidden &&
            ['f-desktop-compat', 'f-desktop-sandbox'].some(id => document.getElementById(id).value !== 'auto');
        document.getElementById('app-more').open = advanced.open || !!a.sharing?.enabled ||
            ['f-env', 'f-cli-env', 'f-launch-cwd', 'f-launch-timeout', 'f-launch-env']
                .some(id => document.getElementById(id).value);
        appSignature = launchSignature(readAppBody(appType));
        appTypeControl?.sync();
        if (appType === 'desktop') {
            appSkills.load(id, session);
            appMemories.load(id, session);
            session.beforeClose = () => appMemories.beforeClose() && appSkills.beforeClose();
        }
        if (appType === 'desktop' && !editBuiltin) loadSharing(id, session);
    } catch (e) {
        if (session.isCurrent()) { hideModal(); toast(t('fetchFailed') + e.message, 'err'); }
    } finally {
        if (session.isCurrent()) {
            modal.classList.remove('loading'); modal.removeAttribute('aria-busy');
            focusAppField();
        }
    }
}

function hideModal() {
    if (appDialog?.isCurrent()) dialogs.close();
}

function clearFormErrors() {
    document.querySelectorAll('#modal .field-error').forEach(el => { el.textContent = ''; });
    document.querySelectorAll('#modal .invalid').forEach(el => el.classList.remove('invalid'));
}

// Shows `message` under the field and focuses it. Returns false for validators.
function fieldError(id, message) {
    const input = document.getElementById(id);
    setTextById('err-' + id, message);
    if (input) {
        for (let section = input.closest('details'); section; section = section.parentElement.closest('details')) {
            section.open = true;
        }
        input.classList.add('invalid');
        const target = input.matches('select[hidden]') ? input.nextElementSibling : input;
        if (target.matches(':disabled')) {
            const error = document.getElementById('err-' + id);
            error.tabIndex = -1;
            error.focus();
        } else target.focus();
    }
    return false;
}

function showModalError(message) {
    setTextById('modal-error', message);
}

function showRestartNotice(key) {
    const notice = document.getElementById('restart-notice');
    notice.hidden = !key;
    if (key) {
        notice.dataset.key = key;
        setText('restart-notice-text', key);
    } else {
        delete notice.dataset.key;
    }
}

function setPasswordVisible(id, visible) {
    const input = document.getElementById(id);
    if (input) input.type = visible ? 'text' : 'password';
    syncPasswordToggle(id);
}

function syncPasswordToggle(id) {
    const input = document.getElementById(id);
    const btn = document.querySelector(`[data-password-toggle="${id}"]`);
    if (input && btn) btn.textContent = t(input.type === 'password' ? 'show' : 'hide');
}

// Uniformly random from a 64-symbol alphabet: 24 symbols carry 144 bits.
function randomPassword() {
    const alphabet = 'ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789-_+=@#.';
    const bytes = crypto.getRandomValues(new Uint8Array(24));
    return Array.from(bytes, b => alphabet[b & 63]).join('');
}

function isHttpUrl(url) {
    try {
        const parsed = new URL(url);
        return parsed.protocol === 'http:' || parsed.protocol === 'https:';
    } catch {
        return false;
    }
}

function syncPlaintextHint() {
    const url = document.getElementById('f-remote-url').value.trim();
    document.getElementById('remote-plaintext-hint').hidden = !/^http:\/\//i.test(url);
}

function setTestResult(text, tone) {
    const el = document.getElementById('remote-test-result');
    el.textContent = text;
    el.classList.toggle('test-ok', tone === 'ok');
    el.classList.toggle('test-err', tone === 'err');
}

// ---------- Remote access (desktop apps) ----------

async function loadSharing(id, session = appDialog) {
    document.getElementById('sharing-section').hidden = false;
    document.getElementById('f-share-enabled').disabled = true;
    document.getElementById('sharing-fields').hidden = true;
    try {
        const data = await fetchJson(`${API}/${id}/sharing`, { signal: session.abort.signal });
        if (session.isCurrent()) renderSharing(data);
    } catch (e) {
        if (session.isCurrent()) fieldError('f-share-enabled', t('sharingLoadFailed') + e.message);
    }
}

function renderSharing(data) {
    sharingState = data;
    if (data.enabled || data.password_set) document.getElementById('app-more').open = true;
    const enabled = document.getElementById('f-share-enabled');
    enabled.checked = !!data.enabled;
    enabled.disabled = false;
    const password = document.getElementById('f-share-password');
    // Legacy rows keep only a hash: the password exists but cannot be shown.
    password.value = data.password_viewable && data.password ? data.password : '';
    password.placeholder = data.password_set && !data.password_viewable ? t('sharePasswordLegacy') : '';
    setPasswordVisible('f-share-password', false);
    syncShareUrl();
    syncSharingFields();
    if (data.restart_required) showRestartNotice('restartPending');
}

function syncShareUrl() {
    const input = document.getElementById('f-share-url');
    input.value = sharingState?.share_path ? new URL(sharingState.share_path, location.origin).href : '';
    input.placeholder = editId ? '' : t('shareUrlPending');
    document.getElementById('share-url-copy').disabled = !input.value;
}

function syncSharingFields() {
    document.getElementById('sharing-fields').hidden = !document.getElementById('f-share-enabled').checked;
}

function onSharingToggle() {
    const password = document.getElementById('f-share-password');
    setTextById('err-f-share-enabled', '');
    // First enable: offer a strong password the owner can copy or replace.
    if (this.checked && sharingState && !sharingState.password_set && !password.value) {
        password.value = randomPassword();
        setPasswordVisible('f-share-password', true);
    }
    syncSharingFields();
}

function byteLength(text) {
    return new TextEncoder().encode(text).length;
}

// The PUT /sharing body, null when nothing changed, false when invalid.
function readSharingChange() {
    if (!sharingState) return null;
    const enabled = document.getElementById('f-share-enabled').checked;
    const value = document.getElementById('f-share-password').value;
    const original = sharingState.password_viewable ? (sharingState.password || '') : '';
    const body = { enabled };
    if (enabled) {
        if (!value) {
            if (!sharingState.password_set || sharingState.password_viewable) {
                return fieldError('f-share-password', t('sharePasswordRequired'));
            }
        } else if (value !== original) {
            const length = byteLength(value);
            if (length < 8 || length > 256) return fieldError('f-share-password', t('sharePasswordLength'));
            body.password = value;
        }
    }
    if (enabled === !!sharingState.enabled && !body.password) return null;
    return body;
}

async function saveSharing(id, body) {
    return putJson(`${API}/${id}/sharing`, body);
}

// Reconcile a lost write response before retrying a password change, which would
// otherwise revoke sessions twice. A successful PUT is enough to retain a saved
// baseline even if the following read is temporarily unavailable.
async function saveAndReadSharing(id, body, original) {
    let result, data;
    try {
        result = await saveSharing(id, body);
    } catch (error) {
        try { data = await fetchJson(`${API}/${id}/sharing`); } catch (_) {}
        if (!data || data.enabled !== body.enabled
            || (body.password && (!data.password_viewable || data.password !== body.password))) throw error;
        result = { restart_required: data.restart_required, revoked: original.enabled
            && (body.enabled !== original.enabled || !!body.password) };
    }
    if (!data) {
        try { data = await fetchJson(`${API}/${id}/sharing`); } catch (_) {
            data = { ...original, enabled: body.enabled,
                password_set: original.password_set || !!body.password,
                password: body.password ?? original.password,
                password_viewable: body.password ? true : original.password_viewable,
                share_path: original.share_path || `/remote/v1/apps/${encodeURIComponent(id)}`,
                restart_required: !!result.restart_required };
        }
    }
    return { result, data };
}

async function copyShareUrl() {
    const session = appDialog;
    const btn = document.getElementById('share-url-copy');
    if (btn.disabled || !document.getElementById('f-share-url').value) return;
    try {
        await copyText(document.getElementById('f-share-url').value);
        if (!session?.isCurrent()) return;
        btn.textContent = t('copied');
        setTimeout(() => { if (session.isCurrent()) setText('share-url-copy', 'copy'); }, 1500);
    } catch (e) {
        console.warn('Failed to copy share URL:', e);
        toast(t('copyFailed'), 'err');
    }
}

async function restartFromModal() {
    const session = appDialog;
    const id = editId;
    if (!id || !session?.isCurrent() || session.saving || session.restarting) return;
    session.restarting = true;
    const btn = document.getElementById('restart-now');
    btn.disabled = true;
    btn.textContent = t('restarting');
    try {
        await fetchJson(`${API}/${id}/restart`, { method: 'POST' });
        notifyAppStarted(id);
        if (session.isCurrent()) hideModal();
        toast(t('restarted'), 'ok');
        load();
    } catch (e) {
        if (session.isCurrent()) showModalError(t('actionFailed') + e.message);
        else toast(t('actionFailed') + e.message, 'err');
    } finally {
        session.restarting = false;
        if (session.isCurrent()) { btn.disabled = false; btn.textContent = t('restartNow'); }
    }
}

async function testRemote() {
    const session = appDialog;
    if (!session?.isCurrent() || session.testing) return;
    const btn = document.getElementById('remote-test');
    ['f-remote-url', 'f-remote-password'].forEach(id => {
        setTextById('err-' + id, '');
        document.getElementById(id).classList.remove('invalid');
    });
    const url = document.getElementById('f-remote-url').value.trim();
    const password = document.getElementById('f-remote-password').value;
    if (!url) return fieldError('f-remote-url', t('remoteUrlRequired'));
    if (!isHttpUrl(url)) return fieldError('f-remote-url', t('remoteUrlInvalid'));
    if (!password) return fieldError('f-remote-password', t('remotePasswordRequired'));
    session.testing = true;
    const stillRelevant = () => session.isCurrent() && document.getElementById('f-app-type').value === 'remote'
        && document.getElementById('f-remote-url').value.trim() === url && document.getElementById('f-remote-password').value === password;
    btn.disabled = true;
    setTestResult(t('remoteTesting'), '');
    try {
        const data = await postJson('/api/remote/test', { url, password }, { signal: session.abort.signal });
        if (!stillRelevant()) return;
        setTestResult(testResultText(data), 'ok');
        const name = document.getElementById('f-name');
        if (!name.value.trim() && data.name) name.value = data.name;
    } catch (e) {
        if (stillRelevant()) setTestResult(e.message, 'err');
    } finally {
        session.testing = false;
        if (session.isCurrent()) btn.disabled = false;
    }
}

// B's /info answer: status is the app status there, ready is false while
// its runtime does not match its sharing setting.
function testResultText(data) {
    if (data.status === 'starting') return `${data.name} · ${remoteStateText('starting')}`;
    if (data.status !== 'running') return t('remoteTestStopped')(data.name);
    if (data.ready === false) return `${data.name} · ${remoteStateText('not_ready')}`;
    return t('remoteTestRunning')(data.name);
}

function validateUrl(url) {
    if (!url) return false;
    try {
        new URL(url);
        return true;
    } catch {
        return false;
    }
}

function validateProxyUrl(url) {
    if (!url) return true; // empty means no proxy
    try {
        const parsed = new URL(url);
        return ['socks5:', 'socks4:', 'socks5h:', 'http:', 'https:'].includes(parsed.protocol);
    } catch {
        return false;
    }
}

function envToText(envVars) {
    return envVars ? Object.entries(envVars).map(([k, v]) => `${k}=${v}`).join('\n') : '';
}

function parseEnvText(text) {
    const trimmed = text.trim();
    if (!trimmed) return null;
    const envVars = {};
    trimmed.split('\n').forEach(line => {
        const idx = line.indexOf('=');
        if (idx > 0) {
            const key = line.substring(0, idx).trim();
            const value = line.substring(idx + 1).trim();
            if (key && value) envVars[key] = value;
        }
    });
    return Object.keys(envVars).length ? envVars : null;
}

function readAppBody(appType) {
    const body = {
        app_type: appType,
        autostart: appType !== 'cli' && document.getElementById('f-autostart').checked
    };

    const name = document.getElementById('f-name').value.trim();
    if (!editId || (appType === 'remote' && name !== editApp?.name)) {
        body.name = name;
        if (editId) body.name_revision = editApp.name_revision;
    }

    if (appType === 'remote') {
        body.url = document.getElementById('f-remote-url').value.trim();
        body.password = document.getElementById('f-remote-password').value;
    } else if (appType === 'desktop') {
        body.env_vars = parseEnvText(document.getElementById('f-env').value);
        body.independent_runtime = true;
        Object.assign(body, chromePreset.read());
        body.desktop_launch = {
            compatibility: document.getElementById('f-desktop-compat').value,
            sandbox: document.getElementById('f-desktop-sandbox').value,
        };
    } else if (appType === 'cli') {
        body.cli_binary_path = document.getElementById('f-cli-binary').value.trim();
        body.cli_env_vars = parseEnvText(document.getElementById('f-cli-env').value);
    } else {
        body.launch_command = document.getElementById('f-launch-command').value.trim() || null;
        body.launch_cwd = document.getElementById('f-launch-cwd').value.trim() || null;
        const launchTimeout = document.getElementById('f-launch-timeout').value;
        body.launch_wait_timeout_secs = launchTimeout ? parseInt(launchTimeout, 10) : null;
        body.url = document.getElementById('f-url').value.trim() || null;
        body.launch_env_vars = parseEnvText(document.getElementById('f-launch-env').value);
    }
    return body;
}

function validateAppBody(body) {
    // A remote app without a name takes the name reported by the remote side.
    if (!editId && body.app_type !== 'remote' && !body.name) return fieldError('f-name', t('missingName'));
    if (body.app_type === 'remote') {
        if (!body.url) return fieldError('f-remote-url', t('remoteUrlRequired'));
        if (!isHttpUrl(body.url)) return fieldError('f-remote-url', t('remoteUrlInvalid'));
        if (!editId && !body.password) return fieldError('f-remote-password', t('remotePasswordRequired'));
        if (editId && !body.password && body.url !== (editApp?.url || '')) {
            return fieldError('f-remote-password', t('remotePasswordForUrl'));
        }
    } else if (body.app_type === 'desktop') {
        if (!chromePreset?.generated() && !body.exec_command) return fieldError('f-exec', t('missingExec'));
        if (!chromePreset?.validate()) return false;
        if (chromePreset?.generated() && !validateProxyUrl(body.proxy_url)) return fieldError('f-proxy-url', t('proxyUrlInvalid'));
    } else if (body.app_type === 'cli') {
        if (!body.cli_binary_path) return fieldError('f-cli-binary', t('missingCliBinary'));
    } else {
        if (!body.launch_command) return fieldError('f-launch-command', t('missingLaunchCommand'));
        if (body.url && !validateUrl(body.url)) return fieldError('f-url', t('invalidUrl'));
    }
    return true;
}

function newCreationId() {
    // getRandomValues also works on HTTP origins where randomUUID is absent.
    const bytes = crypto.getRandomValues(new Uint8Array(16));
    bytes[6] = (bytes[6] & 15) | 64;
    bytes[8] = (bytes[8] & 63) | 128;
    const hex = Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('');
    return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

async function createDesktopRecord(attempt, endpoint = API) {
    let failure, rejected = false;
    try {
        const response = await fetch(endpoint, { method: 'POST', headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ ...attempt.body, creation_id: attempt.id }) });
        const data = await parseJsonResponse(response);
        if (response.ok && !data.error && data.app?.id === attempt.id && data.app.app_type === 'desktop') {
            // The create response omits site code and icon data. A failed
            // sharing step must leave the original settings in the open form.
            return { web_config: attempt.body.web_config, ...data.app };
        }
        rejected = response.status >= 400 && response.status < 500;
        failure = Object.assign(new Error(serverErrorText(data) || response.statusText), { code: data.code });
        // A rejected package (including skill write errors) has been rolled back.
        if (endpoint !== API && !attempt.uncertain && data.error && data.code !== 'app_creation_exists') {
            failure.definitive = true;
        }
    } catch (error) { failure = error; }
    if (failure?.definitive) throw failure;

    // The ID belongs to this attempt, so a same-name app from another client
    // can never be mistaken for the application just created here.
    try {
        const response = await fetch(`${API}/${attempt.id}`, { cache: 'no-store' });
        const data = await parseJsonResponse(response);
        if (response.ok && !data.error && data.id === attempt.id && data.app_type === 'desktop') return data;
        if (response.status === 404 && rejected && !attempt.uncertain) throw Object.assign(failure, { definitive: true });
    } catch (error) {
        if (error.definitive) throw error;
    }
    attempt.uncertain = true;
    throw new Error(t('appCreateUncertain'));
}

function adoptCreatedApp(app, session) {
    editId = app.id;
    editApp = app;
    session.kind = 'edit';
    session.element.querySelector('.market-back')?.remove();
    session.creationAttempt = null;
    modalSaved = true;
    setText('modal-title', 'editModal');
    setValue('f-name', app.name);
    if (app.app_type === 'desktop') {
        setValue('f-env', envToText(app.env_vars));
        chromePreset?.load(app);
        document.getElementById('f-autostart').checked = !!app.autostart;
        setValue('f-desktop-compat', app.desktop_launch?.compatibility || 'auto');
        setValue('f-desktop-sandbox', app.desktop_launch?.sandbox || 'auto');
    }
    updateAppTypeVisibility();
    appSignature = launchSignature(readAppBody(app.app_type));
    syncShareUrl();
}

function launchSignature(body) {
    // The server compares the effective runtime, including sharing. A change to
    // this checkbox alone can leave an already shared application in its worker.
    // Icons take effect in the taskbar and launcher without a new worker.
    const web = { ...body.web_config, icon: undefined };
    const web_config = Object.values(web).some(Boolean) ? web : undefined;
    return JSON.stringify({ ...body, web_config, independent_runtime: undefined, confirm_web_origin: undefined });
}

async function saveApp() {
    const session = appDialog;
    if (!session?.isCurrent() || session.saving || session.restarting || editBuiltin
        || session.element.classList.contains('loading')) return;
    clearFormErrors();
    const appType = document.getElementById('f-app-type').value;
    const body = readAppBody(appType);
    if (!validateAppBody(body)) return;
    const sharing = appType === 'desktop' ? readSharingChange() : null;
    if (sharing === false) return;
    if (sharing?.password && sharingState.enabled && sharingState.password_set && !confirm(t('confirmPasswordChange'))) return;
    if (!editId && appType === 'desktop' && !session.creationAttempt) {
        session.creationAttempt = { id: session.draftId, body, uncertain: false };
    }
    const snapshot = { id: editId || session.creationAttempt?.id, app: editApp && { ...editApp }, signature: appSignature,
        sharing: sharingState && { ...sharingState }, wasEditing: !!editId };
    const btn = document.getElementById('modal-save');
    session.saving = true;
    const back = session.element.querySelector('.market-back');
    if (back) back.disabled = true;
    appTypeControl?.close(); launchModeControl?.close(); sandboxControl?.close(); chromePreset?.close();
    document.getElementById('app-fields').disabled = true;
    btn.disabled = true; btn.textContent = t('savePending');
    let fieldIssue;
    const report = (message, code) => {
        const field = {
            desktop_launch_invalid: 'f-desktop-compat', desktop_backend_conflict: 'f-desktop-compat',
            desktop_command_unsupported: 'f-desktop-compat', desktop_sandbox_conflict: 'f-desktop-sandbox',
        }[code];
        if (!session.isCurrent()) toast(`${body.name || snapshot.app?.name || ''}: ${message}`, 'err');
        else if (field) fieldIssue = [field, message];
        else showModalError(message);
    };
    const operation = Promise.resolve().then(async () => {
        try {
            let saved;
            if (!snapshot.wasEditing && session.creationAttempt) {
                saved = await createDesktopRecord(session.creationAttempt);
            } else {
                const r = await fetch(snapshot.wasEditing ? API + '/' + snapshot.id : API, {
                    method: snapshot.wasEditing ? 'PUT' : 'POST',
                    headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body)
                });
                const d = await parseJsonResponse(r);
                if (!r.ok || d.error) {
                    if (d.code === 'app_name_conflict' && snapshot.app && Number.isSafeInteger(d.params?.name_revision)) {
                        const app = { ...snapshot.app, name: d.params.name, name_revision: d.params.name_revision };
                        latestNames.set(snapshot.id, { name: app.name, name_revision: app.name_revision });
                        if (session.isCurrent()) editApp = app;
                        load();
                    }
                    report(serverErrorText(d) || r.statusText, d.code);
                    return;
                }
                saved = d.app || d;
            }
            if (saved.id && Number.isSafeInteger(saved.name_revision)) orderNotifications.publishName(saved.id, saved.name_revision);
            if (!snapshot.wasEditing) {
                snapshot.id = saved.id;
                pendingAppWrites.set(snapshot.id, operation);
                session.revealShareAfterSave = appType === 'desktop' && !!sharing?.enabled;
                if (session.isCurrent()) adoptCreatedApp(saved, session);
            }
            const signature = launchSignature(body);
            const launchChanged = snapshot.wasEditing && !['cli', 'remote'].includes(appType)
                && signature !== snapshot.signature && isActive(snapshot.app);
            let runtimeRestart = !!(saved.restart_required ?? saved.sharing?.restart_required);
            let revoked = false;
            if (session.isCurrent() && snapshot.wasEditing) {
                appSignature = signature;
                if (saved.id) editApp = { ...editApp, ...saved };
            }
            if (sharing) {
                try {
                    const { result, data } = await saveAndReadSharing(snapshot.id, sharing, snapshot.sharing);
                    revoked = !!result.revoked;
                    runtimeRestart = !!(data.restart_required ?? result.restart_required);
                    if (session.isCurrent()) renderSharing(data);
                } catch (e) {
                    const message = session.revealShareAfterSave ? `${t('appSharingIncomplete')} ${e.message}` : e.message;
                    if (session.isCurrent()) {
                        modalSaved = true; setText('modal-cancel', 'close');
                        fieldIssue = [e.code?.startsWith('share_password_') ? 'f-share-password' : 'f-share-enabled', message];
                    }
                    // The application write has succeeded, even if sharing failed.
                    toast(`${body.name || snapshot.app?.name || ''}: ${message}`, 'err');
                    load(); return;
                }
            }
            load();
            if (session.isCurrent()) {
                if (launchChanged || runtimeRestart) { modalSaved = true; setText('modal-cancel', 'close'); showRestartNotice('restartSaved'); }
                else if (session.revealShareAfterSave && sharingState?.enabled) {
                    modalSaved = true; setText('modal-cancel', 'close');
                }
                else hideModal();
                session.revealShareAfterSave = false;
            }
            toast(revoked ? t('sharingRevoked') : snapshot.wasEditing ? t('updated') : t('added'), 'ok');
        } catch (e) {
            if (e.definitive) session.creationAttempt = null;
            report(t('actionFailed') + e.message, e.code);
        } finally {
            session.saving = false;
            if (snapshot.id && pendingAppWrites.get(snapshot.id) === operation) pendingAppWrites.delete(snapshot.id);
            if (session.isCurrent()) {
                btn.disabled = editBuiltin;
                if (back) back.disabled = !!session.creationAttempt;
                document.getElementById('app-fields').disabled = !!session.creationAttempt;
                btn.textContent = t(editId ? 'editSave' : session.creationAttempt ? 'retryCreate' : 'addSave');
                updateDesktopLaunchControls();
                chromePreset?.sync();
                // The fieldset must be enabled before the failing control can take focus.
                if (fieldIssue) fieldError(...fieldIssue);
            }
        }
    });
    if (snapshot.id) pendingAppWrites.set(snapshot.id, operation);
    await operation;
}

async function act(id, action) {
    try {
        const r = await fetch(`${API}/${id}/${action}`, { method: 'POST' });
        const d = await r.json();
        if (d.error) {
            toast(serverErrorText(d), 'err');
            if (action === 'start' || action === 'restart') load();
            return;
        }
        toast(action === 'start' ? t('started') : action === 'stop' ? t('stoppedToast') : t('restarted'), 'ok');
        if (action === 'start' || action === 'restart') notifyAppStarted(id);
        load();
    } catch (e) {
        toast(t('actionFailedShort'), 'err');
    }
}

async function del(id, name) {
    if (!confirm(t('confirmDelete')(name))) return;
    try {
        const r = await fetch(API + '/' + id, { method: 'DELETE' });
        const d = await r.json();
        if (d.error) {
            toast(serverErrorText(d), 'err');
            return;
        }
        toast(t('deleted'), 'ok');
        load();
    } catch (e) {
        toast(t('deleteFailed'), 'err');
    }
}

const CLEAR_DEFAULT_UNCHECKED = new Set(['extensions', 'site_storage']);
let clearTarget = null;

async function clearData(app) {
    if (Array.isArray(app.clear_categories) && app.clear_categories.length) {
        openClearDialog(app);
        return;
    }
    const downloads = app.web_engine === 'webkitgtk' ? (getLang() === 'zh'
        ? '\n应用 Downloads 中的下载和上传文件也会被删除。'
        : '\nUploaded and downloaded files in the app’s Downloads folder will also be deleted.') : '';
    if (!confirm(t('confirmClear')(app.name) + downloads)) return;
    try {
        const r = await fetch(`${API}/${app.id}/clear-data`, { method: 'POST' });
        const d = await r.json();
        if (d.error) {
            toast(serverErrorText(d), 'err');
            return;
        }
        toast(t('cleared'), 'ok');
        load();
    } catch (e) {
        toast(t('clearFailed'), 'err');
    }
}

function openClearDialog(app) {
    const modal = document.getElementById('clear-modal');
    const session = dialogs.open(modal, () => { clearTarget = null; });
    if (!session) return;
    clearTarget = app;
    document.getElementById('clear-title').textContent = t('clearTitle')(app.name);
    document.getElementById('clear-desc').textContent = t('clearDesc');
    const list = document.getElementById('clear-categories');
    list.innerHTML = '';
    for (const id of app.clear_categories) {
        const label = document.createElement('label');
        label.className = 'clear-category';
        const input = document.createElement('input');
        input.type = 'checkbox';
        input.value = id;
        input.checked = !CLEAR_DEFAULT_UNCHECKED.has(id);
        const textWrap = document.createElement('span');
        const name = document.createElement('span');
        name.className = 'clear-category-name';
        const key = id.charAt(0).toUpperCase() + id.slice(1);
        name.textContent = t(`clearCat${key}`);
        const desc = document.createElement('span');
        desc.className = 'clear-category-desc';
        desc.textContent = t(`clearCatDesc${key}`);
        textWrap.append(name, desc);
        label.append(input, textWrap);
        list.append(label);
    }
    const resetBtn = document.getElementById('clear-reset-btn');
    resetBtn.hidden = app.can_full_reset === false;
    resetBtn.classList.remove('armed');
    resetBtn.textContent = t('clearReset');
    const confirmBtn = document.getElementById('clear-confirm-btn');
    confirmBtn.textContent = t('clearConfirm');
    updateClearConfirm();
}

function updateClearConfirm() {
    const anyChecked = !!document.querySelector('#clear-categories input:checked');
    document.getElementById('clear-confirm-btn').disabled = !anyChecked;
}

async function submitClear(fullReset) {
    const app = clearTarget;
    const session = dialogs.current;
    if (!app || !session) return;
    const categories = [...document.querySelectorAll('#clear-categories input:checked')].map(i => i.value);
    if (!fullReset && !categories.length) return;
    const confirmBtn = document.getElementById('clear-confirm-btn');
    const resetBtn = document.getElementById('clear-reset-btn');
    confirmBtn.disabled = true;
    resetBtn.disabled = true;
    session.setLocked(true);
    try {
        const r = await fetch(`${API}/${app.id}/clear-data`, {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify(fullReset ? { full_reset: true } : { categories }),
        });
        const d = await r.json();
        if (d.error) {
            toast(serverErrorText(d), 'err');
            return;
        }
        session.setLocked(false);
        dialogs.close();
        toast(d.freed_human ? t('clearedFreed')(d.freed_human) : t('cleared'), 'ok');
        load();
    } catch (e) {
        toast(t('clearFailed'), 'err');
    } finally {
        if (session.isCurrent()) {
            session.setLocked(false);
            confirmBtn.disabled = false;
            resetBtn.disabled = false;
        }
    }
}

function initClearDialog() {
    document.getElementById('clear-categories').addEventListener('change', updateClearConfirm);
    document.getElementById('clear-cancel-btn').addEventListener('click', () => dialogs.close());
    document.getElementById('clear-close').addEventListener('click', () => dialogs.close());
    document.getElementById('clear-confirm-btn').addEventListener('click', () => submitClear(false));
    const resetBtn = document.getElementById('clear-reset-btn');
    resetBtn.addEventListener('click', () => {
        if (!resetBtn.classList.contains('armed')) {
            resetBtn.classList.add('armed');
            resetBtn.textContent = t('clearResetArmed');
            return;
        }
        submitClear(true);
    });
}
initClearDialog();

function toast(msg, type = 'info') {
    const tEl = document.getElementById('toast');
    if (!tEl) return;
    tEl.textContent = msg;
    tEl.className = 'toast show toast-' + type;
    setTimeout(() => tEl.classList.remove('show'), 2500);
}

async function showLogs(id, name) {
    const modal = document.getElementById('log-modal');
    const title = document.getElementById('log-title');
    const session = dialogs.open(modal, () => {
        delete title.dataset.appName;
        title.textContent = t('logsTitle');
    });
    if (!session) return;
    title.dataset.appName = name;
    title.textContent = t('logsFor')(name);
    const content = document.getElementById('log-content');
    const runtime = document.getElementById('runtime-log');
    const runtimeContent = runtime.querySelector('.log-content');
    runtime.hidden = true;
    runtime.open = false;
    runtimeContent.textContent = '';
    content.textContent = t('logLoading');
    try {
        const d = await fetchJson(`${API}/${id}/logs`, { signal: session.abort.signal });
        if (!session.isCurrent()) return;
        const empty = d.has_output === false || !d.logs?.trim() || d.logs === '(no app logs yet)';
        const output = d.logs === '(no app logs yet)' ? '' : d.logs;
        content.textContent = empty
            ? [output, t('noOutput'), serverErrorText(d.launch_error)].filter(Boolean).join('\n')
            : output;
        content.scrollTop = content.scrollHeight;
        if (d.runtime_logs) {
            runtimeContent.textContent = d.runtime_logs;
            runtime.hidden = false;
            runtime.ontoggle = () => {
                if (runtime.open) runtimeContent.scrollTop = runtimeContent.scrollHeight;
            };
        }
    } catch (e) {
        if (session.isCurrent()) content.textContent = t('logLoadFailed') + e.message;
    }
}

function hideLogModal() {
    if (dialogs.current?.element.id === 'log-modal') dialogs.close();
}

function updateAppTypeVisibility() {
    const type = document.getElementById('f-app-type').value;
    const autostartControl = document.getElementById('autostart-control');
    const generalSlot = document.getElementById('general-autostart-slot');
    const backgroundSlot = document.getElementById('background-autostart-slot');
    const desktopSlot = document.getElementById('desktop-autostart-slot');

    document.getElementById('app-more').hidden = type === 'remote';
    for (const kind of ['background', 'desktop', 'cli', 'remote']) {
        document.getElementById(kind + '-config').hidden = type !== kind;
        if (kind !== 'remote') document.getElementById(kind + '-more').hidden = type !== kind;
    }
    // Move the actual row so keyboard and visual order agree for each type.
    const nextField = type === 'desktop' ? 'f-exec' : 'f-app-type';
    document.getElementById(nextField).closest('.form-line').before(document.getElementById('f-name').closest('.form-line'));

    autostartControl.classList.remove('inline-slot');
    if (type === 'desktop') {
        desktopSlot.appendChild(autostartControl);
        autostartControl.classList.add('inline-slot');
    } else if (type === 'background') {
        backgroundSlot.appendChild(autostartControl);
        autostartControl.classList.add('inline-slot');
    } else {
        generalSlot.appendChild(autostartControl);
    }

    // A remote app with autostart is started (connected) when iVnc starts.
    autostartControl.style.display = type === 'cli' ? 'none' : '';

    document.getElementById('name-required-mark').hidden = type === 'remote';
    document.getElementById('remote-password-required-mark').hidden = !!editId;
    document.getElementById('sharing-section').hidden = type !== 'desktop' || editBuiltin;
    updateTypePlaceholders();

    if (!autostartControl.parentElement) {
        generalSlot.appendChild(autostartControl);
    }

    const modal = document.getElementById('modal');
    modal.querySelectorAll('input:not([type="checkbox"]):not([data-fixed-readonly]), textarea').forEach(field => {
        if (!field.closest('#app-skills, #app-memories')) field.readOnly = editBuiltin;
    });
    document.getElementById('f-name').disabled = !!editId && !editBuiltin && type !== 'remote';
    document.getElementById('f-app-type').disabled = !!editId;
    document.getElementById('f-autostart').disabled = editBuiltin;
    document.getElementById('modal-save').hidden = editBuiltin;
    document.getElementById('modal-save').disabled = editBuiltin || !!appDialog?.saving;
    document.getElementById('modal-cancel').textContent = t(editBuiltin || modalSaved ? 'close' : 'cancel');
    appTypeControl?.sync();
    updateDesktopLaunchControls();
    chromePreset?.sync();
}

function updateDesktopLaunchControls() {
    const disabled = editBuiltin || !!appDialog?.saving || !!chromePreset?.isBrowser();
    document.getElementById('f-desktop-compat').disabled = disabled;
    document.getElementById('f-desktop-sandbox').disabled = disabled || document.getElementById('f-desktop-compat').value === 'raw';
    launchModeControl?.sync(); sandboxControl?.sync();
}

// Placeholders that depend on the selected type and on add vs. edit.
function updateTypePlaceholders() {
    const type = document.getElementById('f-app-type').value;
    setPlaceholderById('f-name', t(type === 'remote' ? 'remoteNamePlaceholder' : 'nameInputPlaceholder'));
    setPlaceholderById('f-remote-password', t(editId ? 'remotePasswordKeep' : 'remotePasswordPlaceholder'));
}


document.addEventListener('DOMContentLoaded', () => {
    document.body.dataset.section = activeSection;
    displayScopeControl = enhanceSelect(document.getElementById('display-scope'), document.getElementById('display-scope-label'));
    document.getElementById('display-scope').addEventListener('change', event => {
        displayScopeChoice = event.target.value;
        loadDisplay();
    });
    displayScaleControl = enhanceSelect(document.getElementById('display-scale'), document.getElementById('display-scale-label'));
    displayAutoFit.addEventListener('change', () => saveDisplay('auto'));
    for (const action of ['apply', 'fit', 'reset', 'undo']) {
        document.getElementById('display-' + action).addEventListener('click', () => saveDisplay(action));
    }
    chromePreset = createChromePreset(() => ({ session: appDialog, id: editId, builtin: editBuiltin,
        env: parseEnvText(document.getElementById('f-env').value) }), fieldError);
    appTypeControl = enhanceSelect(document.getElementById('f-app-type'), document.getElementById('label-app-type'));
    launchModeControl = enhanceSelect(document.getElementById('f-desktop-compat'), document.getElementById('label-desktop-compat'));
    sandboxControl = enhanceSelect(document.getElementById('f-desktop-sandbox'), document.getElementById('label-desktop-sandbox'));
    document.getElementById('nav-overview').setAttribute('aria-current', 'page');
    document.getElementById('nav-ai').onclick = () => window.open('/ai', '_blank', 'noopener,noreferrer');
    document.querySelectorAll('.nav-item[data-section]').forEach(btn => {
        btn.addEventListener('click', () => switchSection(btn.dataset.section));
    });
    document.getElementById('add-app-btn').addEventListener('click', () => showAdd());
    document.getElementById('f-desktop-compat').addEventListener('change', updateDesktopLaunchControls);
    document.getElementById('desktop-launch-details').addEventListener('toggle', event => {
        if (event.target.open) loadLaunchInfo();
    });
    document.getElementById('desktop-launch-advanced').addEventListener('toggle', event => {
        if (!event.target.open) { launchModeControl.close(); sandboxControl.close(); }
    });
    onLangChange((lang) => {
        currentLang = lang;
        lastDataHash = '';
        try {
            applyTranslations();
        } catch (e) {
            console.error('[console] applyTranslations failed:', e);
        }
        loadSection();
    });
    document.getElementById('f-app-type').addEventListener('change', () => {
        clearFormErrors();
        updateAppTypeVisibility();
    });
    document.getElementById('modal-close').addEventListener('click', hideModal);
    document.getElementById('modal-cancel').addEventListener('click', hideModal);
    document.getElementById('log-close-btn').addEventListener('click', hideLogModal);
    // Editing a field clears its inline error.
    document.getElementById('modal').addEventListener('input', (e) => {
        if (!e.target.classList?.contains('invalid')) return;
        e.target.classList.remove('invalid');
        setTextById('err-' + e.target.id, '');
    });
    document.querySelectorAll('[data-password-toggle]').forEach(btn => {
        btn.addEventListener('click', () => {
            const id = btn.dataset.passwordToggle;
            setPasswordVisible(id, document.getElementById(id).type === 'password');
        });
    });
    document.getElementById('f-share-enabled').addEventListener('change', onSharingToggle);
    document.getElementById('share-password-generate').addEventListener('click', () => {
        setValue('f-share-password', randomPassword());
        setPasswordVisible('f-share-password', true);
        document.getElementById('f-share-password').classList.remove('invalid');
        setTextById('err-f-share-password', '');
    });
    document.getElementById('share-url-copy').addEventListener('click', copyShareUrl);
    document.getElementById('restart-now').addEventListener('click', restartFromModal);
    document.getElementById('f-remote-url').addEventListener('input', () => {
        syncPlaintextHint();
        setTestResult('', '');
    });
    document.getElementById('f-remote-password').addEventListener('input', () => setTestResult('', ''));
    document.getElementById('remote-test').addEventListener('click', testRemote);

    document.getElementById('modal-save').addEventListener('click', saveApp);
    document.getElementById('settings-save').addEventListener('click', () => saveSettings().catch(e => toast(t('actionFailed') + e, 'err')));
    document.getElementById('request-keyframe').addEventListener('click', () => requestKeyframe().catch(e => toast(t('actionFailed') + e, 'err')));
    // Quick action / overview jump buttons
    document.addEventListener('click', (e) => {
        const btn = e.target.closest('[data-jump]');
        if (btn) switchSection(btn.dataset.jump);
    });

    bindDirtyTracking();
    try {
        applyTranslations();
    } catch (e) {
        console.error('[console] applyTranslations failed:', e);
    }
    window.__ivncOpenToolbarAppAction = openToolbarAppAction;
    window.__ivncOpenSettingsSection = switchSection;
    // The tab exists only while AI operation is enabled on the server.
    agentSettings.load().then(available => {
        document.getElementById('nav-agent').hidden = !available;
        document.getElementById('nav-ai').hidden = !available;
        if (available && location.hash === '#agent') switchSection('agent');
    });
    window.addEventListener('ivnc-console-hide', () => { displayScopeChoice = null; });
    window.addEventListener('ivnc-console-show', () => activeSection === 'settings' ? loadDisplayScopes() : loadSection());
    loadSection();
    setInterval(() => {
        if (document.hidden || window.frameElement?.hasAttribute('data-app-dialog') || window.frameElement?.ownerDocument.defaultView.__ivncRecovery?.offline) return;
        if (activeSection === 'apps') load();
        if (activeSection === 'overview') loadOverview();
    }, 5000);
    setInterval(() => {
        if (activeSection === 'overview' && !window.frameElement?.hasAttribute('data-app-dialog')) updateOverviewMeta();
    }, 1000);
});
