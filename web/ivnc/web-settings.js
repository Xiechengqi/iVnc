import { getLang, serverErrorText } from './lib/i18n.js?v=1';

const labels = {
    zh: {
        agent: '留空使用 WebKit 默认值',
        icon: '应用图标',
        choose: '选择 PNG',
        remove: '移除',
        iconHint: 'PNG，最大 256 KiB，尺寸不超过 1024 × 1024。',
        limit: '限制网页跳转范围',
        origins: '额外允许的来源',
        originsHint:
            '启动网址的来源始终允许。每行填写一个额外来源，包含协议和端口，例如登录网站。限制也适用于弹窗和内嵌网页。',
        block: '过滤常见广告请求',
        customize: '自定义样式和脚本',
        codeHint:
            '仅在启动网址同源的主页面加载。脚本可以读取和修改页面中的账号数据，请仅使用可信代码。清空即可停用。',
        confirm: (origin) => '确认将站点设置应用到 ' + origin + '？自定义脚本能读取和修改此站点的页面数据。',
        discard: '切换后将移除 WebKitGTK 专属设置，包括图标、样式和脚本。继续保存？',
        reading: '正在读取图标，请稍后保存。',
    },
    en: {
        agent: 'Leave blank for the WebKit default',
        icon: 'App icon',
        choose: 'Choose PNG',
        remove: 'Remove',
        iconHint: 'PNG, up to 256 KiB and 1024 × 1024 pixels.',
        limit: 'Restrict navigation',
        origins: 'Additional allowed origins',
        originsHint:
            'The start origin is always allowed. Add one origin per line, including scheme and port, e.g. a sign-in site. Also applies to popups and frames.',
        block: 'Block common ad requests',
        customize: 'Custom styles and scripts',
        codeHint:
            'Applied to the main page on the start origin. Scripts can read and change account data on the page. Only use code you trust. Clear a field to disable it.',
        confirm: (origin) =>
            'Apply site settings to ' + origin + '? Custom scripts can read and modify page data on this site.',
        discard: 'Switching will remove WebKitGTK settings, including the icon, styles and scripts. Save anyway?',
        reading: 'Reading the icon. Save again when ready.',
    },
};
const el = (id) => document.getElementById(id);
const field = (key) => el('f-web-' + key);
const text = () => labels[getLang()] || labels.en;
const origin = (url) => {
    try {
        return new URL(url).origin;
    } catch {
        return null;
    }
};

export function webSettings(fieldError) {
    let previous, icon, pending, failed;
    function paintIcon() {
        const preview = el('web-icon-preview');
        preview.hidden = !icon;
        if (icon) preview.src = 'data:image/png;base64,' + icon;
        else preview.removeAttribute('src');
        el('web-icon-remove').hidden = !icon && !failed && !pending;
    }
    function resetIcon(value) {
        icon = value;
        pending = null;
        failed = false;
        field('icon').value = '';
        field('icon').classList.remove('invalid');
        el('err-f-web-icon').textContent = '';
        paintIcon();
    }
    field('icon').addEventListener('change', async () => {
        const file = field('icon').files[0];
        if (!file) return;
        pending = file;
        try {
            if (file.size > 256 * 1024) throw Error();
            const bytes = new Uint8Array(await file.arrayBuffer());
            if (pending !== file) return;
            const header = new DataView(bytes.buffer);
            if (header.getUint32(0) !== 0x89504e47 || header.getUint32(16) > 1024 || header.getUint32(20) > 1024)
                throw Error();
            let raw = '';
            for (let i = 0; i < bytes.length; i += 8192) raw += String.fromCharCode(...bytes.subarray(i, i + 8192));
            icon = btoa(raw);
            failed = false;
            field('icon').classList.remove('invalid');
            el('err-f-web-icon').textContent = '';
        } catch {
            if (pending !== file) return;
            failed = true;
            fieldError('f-web-icon', serverErrorText({ code: 'web_icon_invalid' }));
        }
        pending = null;
        paintIcon();
    });
    el('web-icon-remove').onclick = () => resetIcon(null);
    const sync = () => {
        el('web-origins-line').hidden = !field('limit').checked;
    };
    field('limit').onchange = sync;
    function load(app = {}) {
        previous = app;
        const config = app.web_config || {};
        field('agent').value = config.user_agent || '';
        field('limit').checked = Array.isArray(config.navigation_origins);
        field('origins').value = config.navigation_origins?.join('\n') || '';
        field('css').value = config.css || '';
        field('js').value = config.js || '';
        field('block').checked = !!config.block_ads;
        el('webkit-settings').querySelector('details').open = false;
        resetIcon(config.icon || null);
        sync();
    }
    function read(url) {
        const navigation_origins = field('limit').checked
            ? field('origins')
                  .value.split('\n')
                  .map((s) => s.trim())
                  .filter(Boolean)
            : null;
        const web_config = {
            user_agent: field('agent').value.trim() || null,
            icon,
            navigation_origins,
            css: field('css').value || null,
            js: field('js').value || null,
            block_ads: field('block').checked,
        };
        if (!previous.web_config && !Object.values(web_config).some(Boolean)) return {};
        const changed = previous.url && origin(previous.url) !== origin(url);
        const scoped = web_config.css || web_config.js || navigation_origins;
        const confirmSite = (changed && scoped) || (web_config.js && previous.web_config?.js !== web_config.js);
        return { web_config, ...(confirmSite ? { confirm_web_origin: origin(url) } : {}) };
    }
    function validate(url) {
        const { web_config: config, confirm_web_origin } = read(url);
        if (pending || failed)
            return fieldError(
                'f-web-icon',
                pending ? text().reading : serverErrorText({ code: 'web_icon_invalid' })
            );
        if (!config) return true;
        if (/[^ -~]/.test(config.user_agent || ''))
            return fieldError('f-web-agent', serverErrorText({ code: 'web_agent_invalid' }));
        const origins = config.navigation_origins || [];
        if (
            origins.length > 32 ||
            origins.some((o) => {
                try {
                    const u = new URL(o);
                    return (
                        !/^https?:\/\/[^/?#@\\\s\p{Cc}]+\/?$/iu.test(o) ||
                        u.username ||
                        u.password ||
                        new TextEncoder().encode(o).length > 512
                    );
                } catch {
                    return true;
                }
            })
        )
            return fieldError('f-web-origins', serverErrorText({ code: 'web_origins_invalid' }));
        for (const name of ['css', 'js']) {
            if (new TextEncoder().encode(config[name] || '').length > 65536) {
                el('chrome-settings').open = true;
                el('webkit-settings').querySelector('details').open = true;
                return fieldError('f-web-' + name, serverErrorText({ code: 'web_config_invalid' }));
            }
        }
        return !confirm_web_origin || confirm(text().confirm(confirm_web_origin));
    }
    return {
        load,
        read,
        validate,
        confirmSwitch: () => !previous.web_config || confirm(text().discard),
        translate() {
            field('agent').placeholder = text().agent;
            for (const node of document.querySelectorAll('[data-web-label]'))
                node.textContent = text()[node.dataset.webLabel];
        },
    };
}
