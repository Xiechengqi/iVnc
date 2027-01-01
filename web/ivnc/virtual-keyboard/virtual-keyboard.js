import { getLang, onLangChange } from '../lib/i18n.js';
import { createPinyinClient } from './pinyin-client.js';

const KEYS = {
    Backspace: 0xff08,
    Delete: 0xffff,
    Enter: 0xff0d,
    Escape: 0xff1b,
    Left: 0xff51,
    Up: 0xff52,
    Right: 0xff53,
    Down: 0xff54,
    ShiftL: 0xffe1,
    Space: 0x20,
};
const SHIFTED = new Set('~!@#$%^&*()_+{}|:"<>?');
const SECURE_PURPOSES = new Set([8, 9]);
const NUMERIC_PURPOSES = new Set([2, 3, 4, 9, 10, 11, 12]);
const ENGLISH_PURPOSES = new Set([1, 5, 6, 8, 13]);

const TEXT = {
    zh: {
        close: '关闭键盘', loading: '中文引擎加载中…', more: '更多候选词',
        engineError: '中文引擎不可用', noTarget: '当前没有可输入的应用',
        drag: '拖动键盘', resize: '调整键盘大小', pin: '固定显示', unpin: '取消固定',
        collapseKeyboard: '折叠键盘', expandKeyboard: '展开键盘',
        zh: '中', en: '英', space: '空格', enter: '回车', shift: 'Shift', symbols: '符号', numbers: '123', letters: 'ABC'
    },
    en: {
        close: 'Close keyboard', loading: 'Loading Chinese engine…', more: 'More candidates',
        engineError: 'Chinese engine unavailable', noTarget: 'No active application input',
        drag: 'Drag keyboard', resize: 'Resize keyboard', pin: 'Keep visible', unpin: 'Do not keep visible',
        collapseKeyboard: 'Collapse keyboard', expandKeyboard: 'Expand keyboard',
        zh: '中', en: 'EN', space: 'space', enter: 'enter', shift: 'Shift', symbols: 'symbols', numbers: '123', letters: 'ABC'
    },
};
const tr = key => (TEXT[getLang()] || TEXT.en)[key] || TEXT.en[key] || key;

function css() {
    return `
.ivnc-virtual-keyboard{
    /* One or two 32px rows with 4px gaps and edge padding. The toolbar already includes the safe area. */
    --ivnc-vkbd-list-height:40px;
    --ivnc-vkbd-room:max(var(--ivnc-toolbar-height,0px),calc(var(--ivnc-vkbd-list-height) + env(safe-area-inset-bottom,0px)));
    position:fixed;left:50%;bottom:var(--ivnc-vkbd-room);z-index:1500;width:min(100%,1080px);transform:translateX(-50%);box-sizing:border-box;
    padding:5px max(6px,env(safe-area-inset-right)) 6px max(6px,env(safe-area-inset-left));background:rgba(18,21,28,var(--ivnc-vkbd-surface-alpha,.78));border:1px solid rgba(255,255,255,.16);border-bottom:0;border-radius:13px 13px 0 0;box-shadow:0 -8px 28px rgba(0,0,0,.35);backdrop-filter:none;touch-action:manipulation;user-select:none;-webkit-user-select:none;color:#eef2f7;font-family:system-ui,-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif
}
.ivnc-virtual-keyboard.narrow{--ivnc-vkbd-list-height:76px}
.ivnc-virtual-keyboard.collapsed{--ivnc-vkbd-list-height:0px}
.ivnc-virtual-keyboard:not(.free)::before{content:"";position:absolute;top:100%;left:-1px;right:-1px;height:calc(var(--ivnc-vkbd-room) - var(--ivnc-toolbar-height,0px));background:inherit}
.ivnc-virtual-keyboard.free{border-radius:13px;--ivnc-vkbd-headroom:0px}
.ivnc-virtual-keyboard[hidden]{display:none}
.ivnc-vkbd-tool,.ivnc-vkbd-resize,.ivnc-vkbd-key{border:1px solid rgba(255,255,255,.13);border-radius:7px;background:rgba(242,245,250,var(--ivnc-vkbd-key-alpha,.92));color:#16191f;box-shadow:0 1px 0 rgba(0,0,0,.28)}
.ivnc-vkbd-tool{flex:0 0 auto;min-width:32px;height:32px;font-size:15px;padding:0 7px;touch-action:manipulation}
.ivnc-vkbd-tool.toggled{background:#a9ceff;color:#102947}
.ivnc-vkbd-tool.drag{cursor:grab;touch-action:none}
.ivnc-vkbd-tool.drag:active{cursor:grabbing}
.ivnc-vkbd-resize{position:absolute;right:max(6px,env(safe-area-inset-right));bottom:6px;width:34px;height:min(34px,var(--ivnc-vkbd-key-height,34px));font-size:16px;cursor:nwse-resize;touch-action:none;padding:0}
.ivnc-vkbd-top{display:flex;align-items:center;gap:5px;height:36px;margin-bottom:5px}
.ivnc-vkbd-spacer{flex:1;min-width:0;display:flex;gap:4px;justify-content:center}
.ivnc-virtual-keyboard.collapsed .ivnc-vkbd-top{margin-bottom:0}
.ivnc-vkbd-preedit,.ivnc-vkbd-status{min-width:0;padding:0 8px;border-radius:7px;background:#f5f8fc;color:#16243a;font-size:15px;line-height:32px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.ivnc-vkbd-status{font-size:13px}
.ivnc-vkbd-preedit:empty,.ivnc-vkbd-status:empty{display:none}
.ivnc-vkbd-inputbar{position:absolute;top:100%;left:-1px;right:-1px;height:var(--ivnc-vkbd-room);visibility:hidden;background:#e6ecf4}
.ivnc-vkbd-inputbar.active{visibility:visible}
.ivnc-vkbd-inputbar.expanded{top:41px;bottom:calc(0px - var(--ivnc-vkbd-room));height:auto;z-index:1}
.ivnc-vkbd-more{position:absolute;right:max(4px,env(safe-area-inset-right));bottom:calc(var(--ivnc-vkbd-room) - 36px);width:34px;height:32px;padding:0;border:0;border-radius:6px;background:#fff;color:#16243a;touch-action:manipulation}
.ivnc-vkbd-more svg{display:block;margin:auto}
.ivnc-vkbd-more[aria-expanded=true] svg{transform:rotate(180deg)}
.ivnc-vkbd-more:not([hidden]) + .ivnc-vkbd-candidates{margin-right:38px}
.ivnc-vkbd-candidates{box-sizing:border-box;height:100%;padding:4px max(4px,env(safe-area-inset-right)) calc(4px + env(safe-area-inset-bottom)) max(4px,env(safe-area-inset-left));display:flex;flex-wrap:wrap;align-content:flex-start;gap:4px;overflow-y:auto;overscroll-behavior:contain;scrollbar-width:none}
.ivnc-vkbd-inputbar:not(.expanded) .ivnc-vkbd-candidates{height:var(--ivnc-vkbd-list-height);padding-bottom:4px;overflow:hidden}
.ivnc-vkbd-candidates::-webkit-scrollbar{display:none}
.ivnc-vkbd-candidate{flex:none;min-width:34px;max-width:100%;padding:0 6px;border:0;border-radius:6px;background:#fff;color:#16243a;font-size:16px;line-height:32px;touch-action:pan-y}
.ivnc-vkbd-candidate.active{background:#b6d6ff;color:#102947}
.ivnc-vkbd-rows{display:flex;flex-direction:column;gap:5px}
.ivnc-virtual-keyboard.collapsed .ivnc-vkbd-rows,.ivnc-virtual-keyboard.collapsed .ivnc-vkbd-resize{display:none}
.ivnc-vkbd-row{display:flex;gap:5px;width:100%}
.ivnc-vkbd-row:nth-child(3) .control{flex:0 0 13%}
.ivnc-vkbd-row:last-child{box-sizing:border-box;padding-right:39px}
.ivnc-virtual-keyboard.standard{--ivnc-vkbd-key-height:clamp(44px,7vh,58px)}
/* Fit four rows plus the header, padding and gaps. Leave space for Tools above a docked keyboard. */
.ivnc-vkbd-key,.ivnc-vkbd-resize{max-height:calc((100dvh - var(--ivnc-vkbd-room) - 68px - var(--ivnc-vkbd-headroom,64px)) / 4)}
.ivnc-vkbd-key{flex:var(--grow,1) 1 0;min-width:0;height:var(--ivnc-vkbd-key-height,clamp(34px,5.7vh,48px));font:500 15px/1 system-ui,-apple-system,sans-serif;font-size:var(--ivnc-vkbd-key-font,clamp(15px,2.1vh,19px));display:flex;align-items:center;justify-content:center;padding:0 3px;touch-action:none;user-select:none;-webkit-user-select:none}
.ivnc-vkbd-key.control{background:rgba(170,183,201,var(--ivnc-vkbd-key-alpha,.9));color:#111820;font-size:clamp(13px,1.8vh,16px)}
.ivnc-vkbd-key.active,.ivnc-vkbd-key:active{background:rgba(116,171,255,var(--ivnc-vkbd-key-alpha,.95));color:#07111f}
.ivnc-vkbd-key.toggled{background:rgba(80,145,235,var(--ivnc-vkbd-key-alpha,.96));color:#fff}
.ivnc-vkbd-key:disabled{opacity:.45}
@media (max-width:640px){.ivnc-vkbd-preedit{font-size:14px}.ivnc-vkbd-row{gap:3px}.ivnc-vkbd-rows{gap:3px}.ivnc-virtual-keyboard{padding-top:4px}}
@media (prefers-contrast:more){.ivnc-virtual-keyboard{--ivnc-vkbd-surface-alpha:.95!important;--ivnc-vkbd-key-alpha:1!important}}
`;
}

function ensureStyle() {
    if (document.getElementById('ivnc-virtual-keyboard-style')) return;
    const style = document.createElement('style');
    style.id = 'ivnc-virtual-keyboard-style';
    style.textContent = css();
    document.head.appendChild(style);
}

const ch = value => ({ type: 'char', value, label: value });
const ctl = (id, label, extra = {}) => ({ type: 'control', id, label, ...extra });

function alphaRows(shifted) {
    const letter = c => ch(shifted ? c.toUpperCase() : c);
    return [
        'qwertyuiop'.split('').map(letter),
        'asdfghjkl'.split('').map(letter),
        [ctl('shift', '⇧', { className: 'control' }), ...'zxcvbnm'.split('').map(letter), ctl('backspace', '⌫', { repeat: true, className: 'control' })],
    ];
}

function bottomRow() {
    return [
        ctl('numbers', '123', { grow: 1.15, className: 'control' }),
        ctl('language', '', { grow: 1.15, className: 'control language' }),
        ctl('left', '←', { className: 'control' }), ctl('up', '↑', { className: 'control' }), ctl('down', '↓', { className: 'control' }), ctl('right', '→', { className: 'control' }),
        ctl('space', tr('space'), { grow: 3.2 }),
        ctl('enter', '↵', { grow: 1.35, className: 'control' }),
    ];
}

function numberRows() {
    return [
        '1234567890'.split('').map(ch),
        ['-', '/', ':', ';', '(', ')', '¥', '@', '“'].map(ch),
        [ctl('symbols', '#+=', { className: 'control' }), ...'.,?!%'.split('').map(ch), ctl('backspace', '⌫', { repeat: true, className: 'control' })],
    ];
}

function symbolRows(chinese = false) {
    return [
        ['[', ']', '{', '}', '#', '%', '^', '*', '+', '='].map(ch),
        (chinese ? ['，', '。', '！', '？', '；', '：', '“', '”', '￥'] : ['_', '\\', '|', '~', '<', '>', '€', '£', '•']).map(ch),
        [ctl('numbers', '123', { className: 'control' }), ...(chinese ? '、……《》' : '.,?!&\'').split('').map(ch), ctl('backspace', '⌫', { repeat: true, className: 'control' })],
    ];
}

function shiftedKeysym(value) {
    if (/^[A-Z]$/.test(value) || SHIFTED.has(value)) return true;
    return false;
}

function remainingPinyin(state) {
    const preedit = `${state?.preeditHead || ''}${state?.preeditBody || ''}${state?.preeditTail || ''}`;
    const parts = preedit.replaceAll('ü', 'v').match(/[a-z]+/gi);
    return parts ? parts.join('').toLowerCase() : '';
}

export function createVirtualKeyboard({
    getTarget = () => null,
    onVisibilityChange = () => {},
    onGeometryChange = () => {},
    onSizeChange = () => {},
    onLayoutChange = () => {},
    onPinnedChange = () => {},
    surfaceOpacity = 0.30,
    initialSize = 'compact',
    initialLayout = null,
    initialPinned = false,
} = {}) {
    ensureStyle();
    const client = createPinyinClient({ wasmDir: '/rime' });
    const panel = document.createElement('div');
    panel.className = 'ivnc-virtual-keyboard';
    panel.hidden = true;
    const applyOpacity = value => {
        panel.style.setProperty('--ivnc-vkbd-surface-alpha', value.toFixed(2));
        panel.style.setProperty('--ivnc-vkbd-key-alpha', Math.min(.96, value + .12).toFixed(2));
    };
    applyOpacity(surfaceOpacity);
    panel.innerHTML = `
        <div class="ivnc-vkbd-top">
            <button type="button" class="ivnc-vkbd-tool drag" tabindex="-1" aria-label="${tr('drag')}">⠿</button>
            <button type="button" class="ivnc-vkbd-tool pin" tabindex="-1" aria-label="${tr('pin')}"><svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 17v5"/><path d="M9 11V4a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v7"/><path d="M5 15h14"/><path d="M9 11l-2 4h10l-2-4"/></svg></button>
            <div class="ivnc-vkbd-spacer">
                <div class="ivnc-vkbd-preedit" aria-live="polite"></div>
                <div class="ivnc-vkbd-status" role="status"></div>
            </div>
            <button type="button" class="ivnc-vkbd-tool collapse" tabindex="-1" aria-label="${tr('collapseKeyboard')}">⌄</button>
            <button type="button" class="ivnc-vkbd-tool close" tabindex="-1" aria-label="${tr('close')}">x</button>
        </div>
        <div class="ivnc-vkbd-rows"></div>
        <div class="ivnc-vkbd-inputbar">
            <button type="button" class="ivnc-vkbd-more" hidden tabindex="-1" aria-label="${tr('more')}" aria-expanded="false"><svg width="18" height="18" viewBox="0 0 18 18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12l6-6 6 6"/></svg></button>
            <div class="ivnc-vkbd-candidates"></div>
        </div>
        <button type="button" class="ivnc-vkbd-resize" tabindex="-1" aria-label="${tr('resize')}">◢</button>`;
    // Inherit the reserved toolbar height from the viewport without resizing the picture.
    (document.getElementById('app') || document.body).appendChild(panel);

    const preeditEl = panel.querySelector('.ivnc-vkbd-preedit');
    const candidatesEl = panel.querySelector('.ivnc-vkbd-candidates');
    const statusEl = panel.querySelector('.ivnc-vkbd-status');
    const rowsEl = panel.querySelector('.ivnc-vkbd-rows');
    const closeButton = panel.querySelector('.ivnc-vkbd-tool.close');
    const collapseButton = panel.querySelector('.ivnc-vkbd-tool.collapse');
    const inputbarEl = panel.querySelector('.ivnc-vkbd-inputbar');
    const moreButton = panel.querySelector('.ivnc-vkbd-more');
    const pinButton = panel.querySelector('.ivnc-vkbd-tool.pin');
    const dragButton = panel.querySelector('.ivnc-vkbd-tool.drag');
    const resizeButton = panel.querySelector('.ivnc-vkbd-resize');

    let visible = false;
    let mode = 'zh';
    let shift = 0;
    let composition = '';
    let pinyinState = null;
    let displayedState = null;
    let engineStatus = 'idle';
    let engineError = null;
    let inputGeneration = 0;
    let disposed = false;
    let activePress = null;
    let lastLanguage = 'zh';
    let size = initialSize === 'standard' ? 'standard' : 'compact';
    panel.classList.toggle('standard', size === 'standard');
    let pinned = !!initialPinned;
    let collapsed = false;
    let customLayout = normalizeLayout(initialLayout);

    function normalizeLayout(value) {
        if (!value || typeof value !== 'object') return null;
        const layout = {};
        for (const key of ['x', 'y', 'width', 'keyHeight']) {
            if (Number.isFinite(value[key])) layout[key] = value[key];
        }
        return Number.isFinite(layout.x) && Number.isFinite(layout.y) && Number.isFinite(layout.width) ? layout : null;
    }

    function positionPanel() {
        if (!visible || !customLayout) return;
        const { width, height, bottom } = panel.getBoundingClientRect();
        // Only the part below the keys reserves room, even when the list covers them.
        const room = inputbarEl.getBoundingClientRect().bottom - bottom;
        customLayout.x = Math.max(0, Math.min(window.innerWidth - width, customLayout.x));
        customLayout.y = Math.max(0, Math.min(window.innerHeight - height - room, customLayout.y));
        panel.style.left = `${customLayout.x}px`;
        panel.style.top = `${customLayout.y}px`;
    }

    function persistLayout() {
        onLayoutChange(customLayout ? { ...customLayout } : null);
    }

    function applyLayout() {
        if (!visible) return;
        panel.classList.toggle('narrow', Math.min(customLayout?.width ?? window.innerWidth, window.innerWidth) < 600);
        if (!customLayout) return;
        customLayout.width = Math.min(window.innerWidth, Math.max(280, customLayout.width));
        panel.classList.add('free');
        panel.style.bottom = 'auto';
        panel.style.width = `${customLayout.width}px`;
        panel.style.transform = 'none';
        if (Number.isFinite(customLayout.keyHeight)) {
            customLayout.keyHeight = Math.max(28, Math.min(72, customLayout.keyHeight));
            panel.style.setProperty('--ivnc-vkbd-key-height', `${customLayout.keyHeight}px`);
            panel.style.setProperty('--ivnc-vkbd-key-font', `${Math.max(13, Math.min(22, customLayout.keyHeight * .42)).toFixed(1)}px`);
        } else {
            panel.style.removeProperty('--ivnc-vkbd-key-height');
            panel.style.removeProperty('--ivnc-vkbd-key-font');
        }
        positionPanel();
    }

    function captureLayout() {
        const rect = panel.getBoundingClientRect();
        customLayout = {
            x: rect.left,
            y: rect.top,
            width: rect.width,
            keyHeight: customLayout?.keyHeight,
        };
        applyLayout();
    }

    function measuredKeyHeight() {
        return rowsEl.querySelector('.ivnc-vkbd-key')?.getBoundingClientRect().height || (size === 'standard' ? 52 : 40);
    }

    function bindMove(button, begin, move, end) {
        let state = null;
        button.addEventListener('pointerdown', event => {
            event.preventDefault();
            event.stopPropagation();
            state = begin(event);
            button.setPointerCapture?.(event.pointerId);
        });
        button.addEventListener('pointermove', event => {
            if (!state || event.pointerId !== state.pointerId) return;
            event.preventDefault();
            move(event, state);
        });
        const finish = event => {
            if (!state || event.pointerId !== state.pointerId) return;
            end(event, state);
            state = null;
        };
        button.addEventListener('pointerup', finish);
        button.addEventListener('pointercancel', finish);
    }

    bindMove(dragButton, event => {
        captureLayout();
        return { pointerId: event.pointerId, clientX: event.clientX, clientY: event.clientY, x: customLayout.x, y: customLayout.y };
    }, (event, state) => {
        customLayout.x = state.x + event.clientX - state.clientX;
        customLayout.y = state.y + event.clientY - state.clientY;
        positionPanel();
        notifyGeometry();
    }, () => persistLayout());

    bindMove(resizeButton, event => {
        captureLayout();
        if (!Number.isFinite(customLayout.keyHeight)) customLayout.keyHeight = measuredKeyHeight();
        return { pointerId: event.pointerId, clientX: event.clientX, clientY: event.clientY, width: customLayout.width, keyHeight: customLayout.keyHeight };
    }, (event, state) => {
        customLayout.width = state.width + event.clientX - state.clientX;
        customLayout.keyHeight = state.keyHeight + (event.clientY - state.clientY) * .28;
        applyLayout();
        notifyGeometry();
    }, () => persistLayout());

    function setPinned(value, notify = true) {
        pinned = !!value;
        pinButton.classList.toggle('toggled', pinned);
        pinButton.setAttribute('aria-label', pinned ? tr('unpin') : tr('pin'));
        pinButton.setAttribute('aria-pressed', String(pinned));
        if (notify) onPinnedChange(pinned);
    }

    pinButton.addEventListener('pointerdown', event => {
        event.preventDefault();
        event.stopPropagation();
        setPinned(!pinned);
    });

    function setCollapsed(value) {
        collapsed = !!value;
        panel.classList.toggle('collapsed', collapsed);
        collapseButton.textContent = collapsed ? '⌃' : '⌄';
        collapseButton.setAttribute('aria-label', collapsed ? tr('expandKeyboard') : tr('collapseKeyboard'));
        collapseButton.setAttribute('aria-pressed', String(collapsed));
        if (collapsed) {
            if (!pinned) setPinned(true);
            cancelComposition();
        }
        positionPanel();
        notifyGeometry();
    }

    collapseButton.addEventListener('pointerdown', event => {
        event.preventDefault();
        event.stopPropagation();
        setCollapsed(!collapsed);
    });

    const clampAfterViewportChange = () => {
        if (!visible) return;
        applyLayout();
        if (customLayout) persistLayout();
        notifyGeometry();
    };
    window.addEventListener('resize', clampAfterViewportChange);

    function target() {
        try { return getTarget() || null; } catch (_) { return null; }
    }

    function context() {
        try { return target()?.virtualInputContext?.() || null; } catch (_) { return null; }
    }

    function securePurpose() {
        return SECURE_PURPOSES.has(context()?.purpose);
    }

    function notifyGeometry() {
        onGeometryChange(panel);
    }

    function setMode(next, automatic = false) {
        if (!['en', 'zh', 'num', 'symbol'].includes(next)) return;
        if (next === 'zh' && securePurpose()) next = 'en';
        if (mode !== next) cancelComposition();
        mode = next;
        if (next === 'en' || next === 'zh') lastLanguage = next;
        if (!automatic && next === 'zh') prepareEngine();
        renderRows();
        renderCandidates();
    }

    function preferredMode() {
        const purpose = context()?.purpose || 0;
        if (NUMERIC_PURPOSES.has(purpose)) return 'num';
        if (ENGLISH_PURPOSES.has(purpose)) return 'en';
        return lastLanguage || 'zh';
    }

    function prepareEngine() {
        if (engineStatus === 'ready' || engineStatus === 'loading' || securePurpose()) return;
        engineStatus = 'loading';
        renderCandidates();
        client.ready().then(() => {
            engineStatus = 'ready';
            if (composition) updateComposition();
            else renderCandidates();
        }).catch(error => {
            engineError = String(error?.message || error);
            engineStatus = 'error';
            renderCandidates();
        });
    }

    function sendText(text) {
        const current = target();
        return !!(current?.virtualCommitText?.(text));
    }

    function keyEvent(keysym, code, down) {
        const current = target();
        return !!(current?.virtualKeyEvent?.(keysym, code, down));
    }

    function keyPress(keysym, code) {
        const current = target();
        return !!(current?.virtualKeyPress?.(keysym, code));
    }

    function sendAscii(value) {
        if (!value) return;
        const keysym = value.codePointAt(0);
        if (keysym > 0x7e) {
            sendText(value);
            return;
        }
        if (shiftedKeysym(value)) {
            keyEvent(KEYS.ShiftL, 'ShiftL', true);
            keyPress(keysym, `Char${value}`);
            keyEvent(KEYS.ShiftL, 'ShiftL', false);
        } else keyPress(keysym, `Char${value}`);
    }

    function cancelComposition() {
        releaseActive();
        inputGeneration++;
        composition = '';
        pinyinState = null;
        client.clear().catch(() => {});
        renderCandidates();
    }

    function updateComposition() {
        if (!composition) {
            cancelComposition();
            return;
        }
        const generation = ++inputGeneration;
        renderCandidates();
        prepareEngine();
        // While loading, prepareEngine will submit just the latest composition.
        if (engineStatus !== 'ready') return;
        client.input(composition).then(state => {
            if (disposed || generation !== inputGeneration) return;
            pinyinState = state;
            renderCandidates();
        }).catch(() => {
            if (generation !== inputGeneration) return;
            engineStatus = 'error';
            pinyinState = null;
            renderCandidates();
        });
    }

    async function selectCandidate(index) {
        if (!composition || engineStatus === 'loading') return;
        const currentTarget = target();
        const generation = ++inputGeneration;
        const visibleState = pinyinState;
        const selectedText = visibleState?.candidates?.[index]?.text || '';
        renderList(null);
        try {
            const state = await client.pick(index);
            if (disposed || generation !== inputGeneration || currentTarget !== target()) return;
            const committed = state?.committed || selectedText || '';
            if (committed && currentTarget?.virtualCommitText) currentTarget.virtualCommitText(committed);
            composition = remainingPinyin(state);
            pinyinState = state;
            if (composition) {
                const synced = await client.syncInput(composition);
                if (!disposed && generation === inputGeneration) {
                    pinyinState = synced;
                    renderCandidates();
                }
            } else {
                pinyinState = null;
                client.clear().catch(() => {});
                renderCandidates();
            }
        } catch (_) {
            if (!disposed && generation === inputGeneration) {
                engineStatus = 'error';
                renderCandidates();
            }
        }
    }

    function performControl(key) {
        const id = key.id;
        if (id === 'close') { close('button'); return; }
        if (id === 'language') {
            const next = (mode === 'zh' ? 'en' : 'zh');
            if (next === 'zh' && securePurpose()) return;
            setMode(next);
            return;
        }
        if (id === 'numbers') { setMode(mode === 'num' ? lastLanguage : 'num'); return; }
        if (id === 'symbols') { setMode(mode === 'symbol' ? 'num' : 'symbol'); return; }
        if (id === 'shift') {
            shift = shift === 0 ? 1 : shift === 1 ? 2 : 0;
            renderRows();
            return;
        }
        if (id === 'backspace') {
            if (mode === 'zh' && composition) {
                composition = composition.slice(0, -1);
                updateComposition();
            } else keyPress(KEYS.Backspace, 'Backspace');
            return;
        }
        if (id === 'enter') {
            if (mode === 'zh' && composition) {
                const index = pinyinState?.highlightedIndex ?? 0;
                selectCandidate(index);
            } else keyPress(KEYS.Enter, 'Enter');
            return;
        }
        if (id === 'space') {
            if (mode === 'zh' && composition) selectCandidate(pinyinState?.highlightedIndex ?? 0);
            else keyPress(KEYS.Space, 'Space');
            return;
        }
        if (id === 'escape') {
            if (composition) cancelComposition();
            else keyPress(KEYS.Escape, 'Escape');
            return;
        }
        const arrows = { left: KEYS.Left, up: KEYS.Up, right: KEYS.Right, down: KEYS.Down };
        if (arrows[id]) keyPress(arrows[id], `Arrow${id}`);
    }

    function performKey(key) {
        if (key.type === 'control') {
            performControl(key);
            return;
        }
        let value = key.value;
        if (mode === 'zh' && /^[a-zA-Z]$/.test(value)) {
            composition += value.toLowerCase();
            updateComposition();
            return;
        }
        if (mode === 'zh' && /^[，。！？；：、“”‘’（）《》￥]$/.test(value)) {
            sendText(value);
            return;
        }
        sendAscii(value);
        if (shift === 1) {
            shift = 0;
            renderRows();
        }
    }

    function releaseActive() {
        if (!activePress) return;
        clearTimeout(activePress.delay);
        clearInterval(activePress.interval);
        activePress.button?.classList.remove('active');
        activePress = null;
    }

    function pressButton(button, key, event) {
        event.preventDefault();
        event.stopPropagation();
        releaseActive();
        if (context()?.attached === false) return;
        button.classList.add('active');
        performKey(key);
        const state = { button, delay: 0, interval: 0 };
        activePress = state;
        if (key.repeat) {
            state.delay = setTimeout(() => {
                if (activePress === state) state.interval = setInterval(() => performKey(key), 58);
            }, 430);
        }
        const finish = () => releaseActive();
        button.addEventListener('pointerup', finish, { once: true });
        button.addEventListener('pointercancel', finish, { once: true });
        button.addEventListener('lostpointercapture', finish, { once: true });
    }

    function keyButton(key) {
        const button = document.createElement('button');
        button.type = 'button';
        button.tabIndex = -1;
        button.className = `ivnc-vkbd-key ${key.className || ''}`;
        if (key.grow) button.style.setProperty('--grow', key.grow);
        if (key.id === 'language') button.textContent = mode === 'zh' ? tr('en') : tr('zh');
        else button.textContent = key.label;
        button.setAttribute('aria-label', button.textContent || key.id || key.value);
        if (key.id === 'shift') button.classList.toggle('toggled', shift > 0);
        if (key.id === 'language' && securePurpose()) button.disabled = true;
        button.addEventListener('pointerdown', event => pressButton(button, key, event));
        button.addEventListener('contextmenu', event => event.preventDefault());
        return button;
    }

    function layoutRows() {
        if (mode === 'num') return numberRows();
        if (mode === 'symbol') return symbolRows(lastLanguage === 'zh');
        return alphaRows(shift > 0);
    }

    function renderRows() {
        rowsEl.replaceChildren();
        const rows = [...layoutRows(), bottomRow()];
        for (const row of rows) {
            const div = document.createElement('div');
            div.className = 'ivnc-vkbd-row';
            for (const key of row) div.appendChild(keyButton(key));
            rowsEl.appendChild(div);
        }
    }

    function renderCandidates() {
        const showZh = mode === 'zh';
        preeditEl.textContent = showZh ? composition : '';
        statusEl.textContent = '';
        const inputContext = context();
        if (!inputContext?.attached || !inputContext.active) {
            statusEl.textContent = tr('noTarget');
        } else if (showZh && !securePurpose()) {
            if (engineStatus === 'loading' && composition) statusEl.textContent = tr('loading');
            else if (engineStatus === 'error') statusEl.textContent = tr('engineError');
            else if (composition && pinyinState?.candidates?.length) {
                // A preedit or focus update should not rebuild or scroll an unchanged list.
                if (displayedState !== pinyinState) renderList(pinyinState);
                return;
            }
        }
        if (displayedState) renderList(null);
    }

    function renderList(state, expanded = false) {
        displayedState = state;
        inputbarEl.classList.toggle('active', !!state);
        inputbarEl.classList.toggle('expanded', expanded);
        rowsEl.inert = resizeButton.inert = expanded;
        moreButton.setAttribute('aria-expanded', String(expanded));
        const candidates = state?.candidates || [];
        // At most 30 minimum-width buttons fit in two narrow rows or one wide row.
        const preview = expanded ? candidates : candidates.slice(0, 30);
        moreButton.hidden = !expanded && preview.length === candidates.length;
        const buttons = preview.map((candidate, index) => {
            const button = document.createElement('button');
            button.type = 'button';
            button.tabIndex = -1;
            button.className = 'ivnc-vkbd-candidate' + (index === (state?.highlightedIndex ?? 0) ? ' active' : '');
            button.textContent = candidate.text;
            button.value = index;
            button.setAttribute('aria-label', `${index + 1}. ${candidate.text}`);
            return button;
        });
        candidatesEl.replaceChildren(...buttons);
        if (!state) return;
        candidatesEl.scrollTop = 0;
        if (expanded) return;
        // Measure with the full width first so a list that just fits needs no toggle.
        if (moreButton.hidden && candidatesEl.scrollHeight > candidatesEl.clientHeight) moreButton.hidden = false;
        const height = candidatesEl.clientHeight;
        const overflow = buttons.findIndex(button => button.offsetTop >= height);
        if (overflow >= 0) {
            for (const button of buttons.slice(overflow)) button.remove();
        }
    }

    // Consume gaps too. A vertical swipe can scroll a long list without committing.
    inputbarEl.addEventListener('click', event => {
        event.stopPropagation();
        if (moreButton.contains(event.target)) {
            renderList(displayedState, !inputbarEl.classList.contains('expanded'));
            return;
        }
        const button = event.target.closest('.ivnc-vkbd-candidate');
        if (button) selectCandidate(Number(button.value));
    });

    function applyPreferredMode() {
        setMode(preferredMode(), true);
    }

    function open() {
        if (disposed) return true;
        if (visible) {
            if (collapsed) setCollapsed(false);
            return true;
        }
        visible = true;
        panel.classList.toggle('collapsed', collapsed);
        panel.hidden = false;
        applyPreferredMode();
        applyLayout();
        onVisibilityChange(true);
        requestAnimationFrame(notifyGeometry);
        return true;
    }

    function close(reason = 'manual') {
        if (!visible) return;
        if (pinned && ['manual', 'button', 'toggle'].includes(reason)) setPinned(false);
        if (collapsed) setCollapsed(false);
        cancelComposition();
        visible = false;
        panel.hidden = true;
        onVisibilityChange(false, reason);
        notifyGeometry();
    }

    closeButton.addEventListener('pointerdown', event => {
        event.preventDefault();
        event.stopPropagation();
        close('button');
    });
    panel.addEventListener('pointerdown', event => {
        if (event.target === panel) event.preventDefault();
        event.stopPropagation();
    });

    const resizeObserver = new ResizeObserver(entries => {
        if (!visible) return;
        if (displayedState && !inputbarEl.classList.contains('expanded') && entries.some(e => e.target === inputbarEl)) {
            renderList(displayedState);
        }
        positionPanel();
        notifyGeometry();
    });
    resizeObserver.observe(panel);
    resizeObserver.observe(inputbarEl);
    const untranslate = onLangChange(() => {
        renderRows();
        renderCandidates();
        moreButton.setAttribute('aria-label', tr('more'));
        closeButton.setAttribute('aria-label', tr('close'));
        collapseButton.setAttribute('aria-label', collapsed ? tr('expandKeyboard') : tr('collapseKeyboard'));
        pinButton.setAttribute('aria-label', pinned ? tr('unpin') : tr('pin'));
        dragButton.setAttribute('aria-label', tr('drag'));
        resizeButton.setAttribute('aria-label', tr('resize'));
    });

    setPinned(pinned, false);
    renderRows();
    return {
        element: panel,
        open,
        close,
        toggle(desired) {
            const next = desired ?? !visible;
            if (next) open(); else close('toggle');
            return visible;
        },
        isOpen: () => visible,
        cancelComposition,
        refreshContext() {
            if (mode === 'zh' && securePurpose()) setMode('en');
            renderRows();
            renderCandidates();
        },
        setMode,
        mode: () => mode,
        composition: () => composition,
        engineError: () => engineError,
        pinned: () => pinned,
        layout: () => customLayout ? { ...customLayout } : null,
        setSurfaceOpacity(value) {
            const alpha = Math.max(.1, Math.min(1, Number(value) || .3));
            applyOpacity(alpha);
        },
        setSize(value) {
            if (!['compact','standard'].includes(value) || value === size) return;
            size = value;
            panel.classList.toggle('standard', size === 'standard');
            if (customLayout) {
                delete customLayout.keyHeight;
                applyLayout();
                persistLayout();
            }
            onSizeChange(size);
            notifyGeometry();
        },
        size: () => size,
        collapsed: () => collapsed,
        setCollapsed,
        destroy() {
            disposed = true;
            releaseActive();
            resizeObserver.disconnect();
            window.removeEventListener('resize', clampAfterViewportChange);
            untranslate();
            client.destroy();
            panel.remove();
        },
    };
}
