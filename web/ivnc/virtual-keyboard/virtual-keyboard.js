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
        close: '收起键盘', expand: '更多候选', collapse: '收起候选', loading: '中文引擎加载中…',
        engineError: '中文引擎不可用', noTarget: '当前没有可输入的应用', opacity: '键盘透明度',
        drag: '拖动键盘', resize: '调整键盘大小', pin: '固定显示', unpin: '取消固定',
        zh: '中', en: '英', space: '空格', enter: '回车', shift: 'Shift', symbols: '符号', numbers: '123', letters: 'ABC', system: '系统键盘'
    },
    en: {
        close: 'Hide keyboard', expand: 'More candidates', collapse: 'Fewer candidates', loading: 'Loading Chinese engine…',
        engineError: 'Chinese engine unavailable', noTarget: 'No active application input', opacity: 'Keyboard opacity',
        drag: 'Drag keyboard', resize: 'Resize keyboard', pin: 'Keep visible', unpin: 'Do not keep visible',
        zh: '中', en: 'EN', space: 'space', enter: 'enter', shift: 'Shift', symbols: 'symbols', numbers: '123', letters: 'ABC', system: 'System keyboard'
    },
};
const tr = key => (TEXT[getLang()] || TEXT.en)[key] || TEXT.en[key] || key;

function css() {
    return `
.ivnc-virtual-keyboard{position:fixed;left:50%;bottom:0;z-index:1500;width:min(100%,1080px);transform:translateX(-50%);box-sizing:border-box;padding:5px max(6px,env(safe-area-inset-left)) calc(6px + env(safe-area-inset-bottom)) max(6px,env(safe-area-inset-right));background:rgba(18,21,28,var(--ivnc-vkbd-surface-alpha,.78));border:1px solid rgba(255,255,255,.16);border-bottom:0;border-radius:13px 13px 0 0;box-shadow:0 -8px 28px rgba(0,0,0,.35);backdrop-filter:none;touch-action:manipulation;user-select:none;-webkit-user-select:none;color:#eef2f7;font-family:system-ui,-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif}
.ivnc-virtual-keyboard.free{border-radius:13px;border-bottom:1px solid rgba(255,255,255,.16)}
.ivnc-virtual-keyboard[hidden]{display:none}
.ivnc-vkbd-tool.toggled{background:rgba(92,164,255,.5);color:#fff}
.ivnc-vkbd-tool.drag{cursor:grab;touch-action:none}
.ivnc-vkbd-tool.drag:active{cursor:grabbing}
.ivnc-vkbd-resize{position:absolute;right:2px;bottom:2px;width:34px;height:34px;border:0;border-radius:6px;background:transparent;color:rgba(255,255,255,.62);font-size:16px;line-height:34px;text-align:center;cursor:nwse-resize;touch-action:none;padding:0;z-index:3;pointer-events:auto}
.ivnc-vkbd-top{display:flex;align-items:center;gap:5px;min-height:36px;margin-bottom:5px}
.ivnc-vkbd-preedit{flex:0 0 auto;max-width:34%;overflow:hidden;white-space:nowrap;text-overflow:ellipsis;color:#9fd0ff;font-size:15px;line-height:32px;padding:0 5px;min-width:0}
.ivnc-vkbd-preedit:empty{display:none}
.ivnc-vkbd-candidates{flex:1;display:flex;align-items:stretch;gap:4px;min-width:0;overflow-x:auto;scrollbar-width:none}
.ivnc-vkbd-candidates::-webkit-scrollbar{display:none}
.ivnc-vkbd-candidate{flex:0 0 auto;min-width:34px;padding:0 9px;border:0;border-radius:6px;background:rgba(255,255,255,calc(var(--ivnc-vkbd-key-alpha,.9)*.12));color:#fff;font-size:16px;line-height:32px;touch-action:manipulation}
.ivnc-vkbd-candidate.active{background:rgba(92,164,255,.45)}
.ivnc-vkbd-status{flex:1;min-width:0;color:rgba(255,255,255,.62);font-size:13px;line-height:32px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.ivnc-vkbd-candidates.expanded{flex-wrap:wrap;overflow:visible}
.ivnc-vkbd-tool{flex:0 0 auto;min-width:32px;height:32px;border:0;border-radius:6px;background:rgba(255,255,255,calc(var(--ivnc-vkbd-key-alpha,.9)*.13));color:#eef;font-size:15px;padding:0 7px;touch-action:manipulation}
.ivnc-vkbd-opacity{width:96px;height:32px;accent-color:#69a9ff;touch-action:none}
.ivnc-vkbd-rows{display:flex;flex-direction:column;gap:5px}
.ivnc-vkbd-row{display:flex;gap:5px;width:100%}
.ivnc-virtual-keyboard.standard{--ivnc-vkbd-key-height:clamp(44px,7vh,58px)}
.ivnc-vkbd-key{flex:var(--grow,1) 1 0;min-width:0;height:var(--ivnc-vkbd-key-height,clamp(34px,5.7vh,48px));border:1px solid rgba(255,255,255,.13);border-radius:7px;background:rgba(242,245,250,var(--ivnc-vkbd-key-alpha,.92));color:#16191f;font:500 15px/1 system-ui,-apple-system,sans-serif;font-size:var(--ivnc-vkbd-key-font,clamp(15px,2.1vh,19px));display:flex;align-items:center;justify-content:center;padding:0 3px;box-shadow:0 1px 0 rgba(0,0,0,.28);touch-action:none;user-select:none;-webkit-user-select:none}
.ivnc-vkbd-key.control{background:rgba(170,183,201,var(--ivnc-vkbd-key-alpha,.9));color:#111820;font-size:clamp(13px,1.8vh,16px)}
.ivnc-vkbd-key.active,.ivnc-vkbd-key:active{background:rgba(116,171,255,var(--ivnc-vkbd-key-alpha,.95));color:#07111f;transform:translateY(1px)}
.ivnc-vkbd-key.toggled{background:rgba(80,145,235,var(--ivnc-vkbd-key-alpha,.96));color:#fff}
.ivnc-vkbd-key:disabled{opacity:.45}
@media (max-width:640px){.ivnc-vkbd-opacity{display:none}.ivnc-vkbd-preedit{font-size:14px}.ivnc-vkbd-candidate{padding:0 7px}.ivnc-vkbd-row{gap:3px}.ivnc-vkbd-rows{gap:3px}.ivnc-virtual-keyboard{padding-top:4px}}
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
        [ctl('shift', '⇧', { grow: 1.35, className: 'control' }), ...'zxcvbnm'.split('').map(letter), ctl('backspace', '⌫', { grow: 1.35, repeat: true, className: 'control' })],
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
        [ctl('symbols', '#+=', { grow: 1.35, className: 'control' }), ...'.,?!%'.split('').map(ch), ctl('backspace', '⌫', { grow: 1.35, repeat: true, className: 'control' })],
    ];
}

function symbolRows(chinese = false) {
    return [
        ['[', ']', '{', '}', '#', '%', '^', '*', '+', '='].map(ch),
        (chinese ? ['，', '。', '！', '？', '；', '：', '“', '”', '￥'] : ['_', '\\', '|', '~', '<', '>', '€', '£', '•']).map(ch),
        [ctl('numbers', '123', { grow: 1.35, className: 'control' }), ...(chinese ? '、……《》' : '.,?!&\'').split('').map(ch), ctl('backspace', '⌫', { grow: 1.35, repeat: true, className: 'control' })],
    ];
}

function shiftedKeysym(value) {
    if (/^[A-Z]$/.test(value) || SHIFTED.has(value)) return true;
    return false;
}

function remainingPinyin(state) {
    const preedit = `${state?.preeditHead || ''}${state?.preeditBody || ''}${state?.preeditTail || ''}`;
    const parts = preedit.match(/[a-z]+/gi);
    return parts ? parts.join('').toLowerCase() : '';
}

export function createVirtualKeyboard({
    getTarget = () => null,
    onVisibilityChange = () => {},
    onGeometryChange = () => {},
    onOpacityChange = () => {},
    onSystemKeyboardRequest = null,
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
            <div class="ivnc-vkbd-preedit" aria-live="polite"></div>
            <div class="ivnc-vkbd-candidates"></div>
            <div class="ivnc-vkbd-status"></div>
            <button type="button" class="ivnc-vkbd-tool more" tabindex="-1" aria-label="${tr('expand')}">…</button>
            ${onSystemKeyboardRequest ? `<button type="button" class="ivnc-vkbd-tool system" tabindex="-1" aria-label="${tr('system')}">⌨</button>` : ''}
            <button type="button" class="ivnc-vkbd-tool pin" tabindex="-1" aria-label="${tr('pin')}"><svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 17v5"/><path d="M9 11V4a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v7"/><path d="M5 15h14"/><path d="M9 11l-2 4h10l-2-4"/></svg></button>
            <button type="button" class="ivnc-vkbd-tool size" tabindex="-1" aria-label="Keyboard size">▣</button>
            <input class="ivnc-vkbd-opacity" type="range" min="10" max="100" step="1" aria-label="${tr('opacity')}">
            <button type="button" class="ivnc-vkbd-tool close" tabindex="-1" aria-label="${tr('close')}">⌄</button>
        </div>
        <div class="ivnc-vkbd-rows"></div>
        <button type="button" class="ivnc-vkbd-resize" tabindex="-1" aria-label="${tr('resize')}">◢</button>`;
    document.body.appendChild(panel);

    const preeditEl = panel.querySelector('.ivnc-vkbd-preedit');
    const candidatesEl = panel.querySelector('.ivnc-vkbd-candidates');
    const statusEl = panel.querySelector('.ivnc-vkbd-status');
    const rowsEl = panel.querySelector('.ivnc-vkbd-rows');
    const moreButton = panel.querySelector('.ivnc-vkbd-tool.more');
    const closeButton = panel.querySelector('.ivnc-vkbd-tool.close');
    const opacityInput = panel.querySelector('.ivnc-vkbd-opacity');
    const systemButton = panel.querySelector('.ivnc-vkbd-tool.system');
    const sizeButton = panel.querySelector('.ivnc-vkbd-tool.size');
    const pinButton = panel.querySelector('.ivnc-vkbd-tool.pin');
    const dragButton = panel.querySelector('.ivnc-vkbd-tool.drag');
    const resizeButton = panel.querySelector('.ivnc-vkbd-resize');

    let visible = false;
    let mode = 'zh';
    let shift = 0;
    let composition = '';
    let pinyinState = null;
    let expandedState = null;
    let expanded = false;
    let engineStatus = 'idle';
    let engineError = null;
    let inputGeneration = 0;
    let disposed = false;
    let activePress = null;
    let lastLanguage = 'zh';
    let size = initialSize === 'standard' ? 'standard' : 'compact';
    panel.classList.toggle('standard', size === 'standard');
    let pinned = !!initialPinned;
    let customLayout = normalizeLayout(initialLayout);
    let layoutClampFrame = 0;

    opacityInput.value = String(Math.round(surfaceOpacity * 100));
    const setOpacityPercent = percent => {
        const value = Math.max(10, Math.min(100, Number(percent) || 30)) / 100;
        opacityInput.value = String(Math.round(value * 100));
        applyOpacity(value);
        onOpacityChange(value);
    };
    const opacityFromPoint = event => {
        const rect = opacityInput.getBoundingClientRect();
        if (!rect.width) return;
        setOpacityPercent(10 + Math.max(0, Math.min(1, (event.clientX - rect.left) / rect.width)) * 90);
    };
    let opacityPointer = null;
    opacityInput.addEventListener('input', () => setOpacityPercent(opacityInput.value));
    opacityInput.addEventListener('pointerdown', event => {
        event.preventDefault();
        event.stopPropagation();
        opacityPointer = event.pointerId;
        opacityInput.setPointerCapture?.(event.pointerId);
        opacityFromPoint(event);
    });
    opacityInput.addEventListener('pointermove', event => {
        if (event.pointerId !== opacityPointer) return;
        event.preventDefault();
        opacityFromPoint(event);
    });
    const endOpacityDrag = event => {
        if (event.pointerId === opacityPointer) opacityPointer = null;
    };
    opacityInput.addEventListener('pointerup', endOpacityDrag);
    opacityInput.addEventListener('pointercancel', endOpacityDrag);

    function normalizeLayout(value) {
        if (!value || typeof value !== 'object') return null;
        const layout = {};
        for (const key of ['x', 'y', 'width', 'keyHeight']) {
            if (Number.isFinite(value[key])) layout[key] = value[key];
        }
        return Number.isFinite(layout.x) && Number.isFinite(layout.y) && Number.isFinite(layout.width) ? layout : null;
    }

    function clampLayout(layout) {
        if (!layout) return null;
        const maxWidth = Math.max(240, window.innerWidth || 390);
        const minWidth = Math.min(280, maxWidth);
        const width = Math.max(minWidth, Math.min(maxWidth, layout.width));
        const next = { ...layout, width };
        if (Number.isFinite(next.keyHeight)) next.keyHeight = Math.max(28, Math.min(72, next.keyHeight));
        const height = panel.getBoundingClientRect().height || 180;
        next.x = Math.max(0, Math.min(Math.max(0, (window.innerWidth || width) - width), next.x));
        next.y = Math.max(0, Math.min(Math.max(0, (window.innerHeight || 390) - height), next.y));
        return next;
    }

    function persistLayout() {
        onLayoutChange(customLayout ? { ...customLayout } : null);
    }

    function applyLayout() {
        customLayout = clampLayout(customLayout);
        if (!customLayout) {
            panel.classList.remove('free');
            for (const property of ['left', 'top', 'bottom', 'width', 'transform']) panel.style.removeProperty(property);
            panel.style.removeProperty('--ivnc-vkbd-key-height');
            panel.style.removeProperty('--ivnc-vkbd-key-font');
            return;
        }
        panel.classList.add('free');
        panel.style.bottom = 'auto';
        panel.style.width = `${customLayout.width}px`;
        panel.style.transform = 'none';
        if (Number.isFinite(customLayout.keyHeight)) {
            panel.style.setProperty('--ivnc-vkbd-key-height', `${customLayout.keyHeight}px`);
            panel.style.setProperty('--ivnc-vkbd-key-font', `${Math.max(13, Math.min(22, customLayout.keyHeight * .42)).toFixed(1)}px`);
        } else {
            panel.style.removeProperty('--ivnc-vkbd-key-height');
            panel.style.removeProperty('--ivnc-vkbd-key-font');
        }
        customLayout = clampLayout(customLayout);
        panel.style.left = `${customLayout.x}px`;
        panel.style.top = `${customLayout.y}px`;
    }

    function scheduleLayoutClamp() {
        if (!customLayout || layoutClampFrame) return;
        layoutClampFrame = requestAnimationFrame(() => {
            layoutClampFrame = 0;
            if (!customLayout || disposed) return;
            applyLayout();
        });
    }

    function captureLayout() {
        const rect = panel.getBoundingClientRect();
        customLayout = clampLayout({
            x: rect.left,
            y: rect.top,
            width: rect.width,
            keyHeight: customLayout?.keyHeight,
        });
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
        customLayout = clampLayout({ ...customLayout, x: state.x + event.clientX - state.clientX, y: state.y + event.clientY - state.clientY });
        applyLayout();
        notifyGeometry();
    }, () => persistLayout());

    bindMove(resizeButton, event => {
        captureLayout();
        if (!Number.isFinite(customLayout.keyHeight)) customLayout.keyHeight = measuredKeyHeight();
        return { pointerId: event.pointerId, clientX: event.clientX, clientY: event.clientY, width: customLayout.width, keyHeight: customLayout.keyHeight };
    }, (event, state) => {
        customLayout = clampLayout({
            ...customLayout,
            width: state.width + event.clientX - state.clientX,
            keyHeight: state.keyHeight + (event.clientY - state.clientY) * .28,
        });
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

    const clampAfterViewportChange = () => {
        if (!customLayout) return;
        applyLayout();
        persistLayout();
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

    function setStatus(text = '') {
        statusEl.textContent = text;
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
            renderCandidates();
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
        inputGeneration++;
        composition = '';
        pinyinState = null;
        expandedState = null;
        expanded = false;
        client.clear().catch(() => {});
        renderCandidates();
    }

    function updateComposition() {
        const generation = ++inputGeneration;
        expandedState = null;
        expanded = false;
        renderCandidates();
        if (!composition) {
            pinyinState = null;
            renderCandidates();
            return;
        }
        prepareEngine();
        if (engineStatus === 'error') return;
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
        const visibleState = expanded ? expandedState : pinyinState;
        const selectedText = visibleState?.candidates?.[index]?.text || '';
        try {
            const state = await client.pick(index);
            if (disposed || generation !== inputGeneration || currentTarget !== target()) return;
            const committed = state?.committed || selectedText || '';
            if (committed && currentTarget?.virtualCommitText) currentTarget.virtualCommitText(committed);
            composition = remainingPinyin(state);
            pinyinState = state;
            expandedState = null;
            expanded = false;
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

    async function toggleCandidates() {
        if (!composition || expanded) {
            expanded = false;
            expandedState = null;
            renderCandidates();
            return;
        }
        try {
            const state = await client.all();
            if (!composition) return;
            expandedState = state;
            expanded = true;
            renderCandidates();
        } catch (_) {}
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
        notifyGeometry();
    }

    function renderCandidates() {
        const showZh = mode === 'zh';
        preeditEl.textContent = showZh ? composition : '';
        candidatesEl.classList.toggle('expanded', expanded);
        candidatesEl.replaceChildren();
        moreButton.hidden = true;
        setStatus('');
        const inputContext = context();
        if (!inputContext?.attached || !inputContext.active) {
            setStatus(tr('noTarget'));
            return;
        }
        if (!showZh) return;
        if (securePurpose()) { setStatus(''); return; }
        if (engineStatus === 'loading' && composition) { setStatus(tr('loading')); return; }
        if (engineStatus === 'error') { setStatus(tr('engineError')); return; }
        if (!composition) return;
        const state = expanded ? expandedState : pinyinState;
        const candidates = state?.candidates || [];
        if (!candidates.length) { setStatus(engineStatus === 'loading' ? tr('loading') : ''); return; }
        candidates.forEach((candidate, index) => {
            const button = document.createElement('button');
            button.type = 'button';
            button.tabIndex = -1;
            button.className = 'ivnc-vkbd-candidate' + (index === (state?.highlightedIndex ?? 0) ? ' active' : '');
            button.textContent = `${index + 1}.${candidate.text}`;
            button.addEventListener('pointerdown', event => {
                event.preventDefault();
                event.stopPropagation();
                selectCandidate(index);
            });
            candidatesEl.appendChild(button);
        });
        if (!expanded && candidates.length) moreButton.hidden = false;
        moreButton.textContent = expanded ? '×' : '…';
        moreButton.setAttribute('aria-label', expanded ? tr('collapse') : tr('expand'));
    }

    function applyPreferredMode() {
        setMode(preferredMode(), true);
    }

    function open() {
        if (disposed || visible) return true;
        visible = true;
        panel.hidden = false;
        applyPreferredMode();
        renderRows();
        renderCandidates();
        onVisibilityChange(true);
        requestAnimationFrame(notifyGeometry);
        return true;
    }

    function close(reason = 'manual') {
        if (!visible) return;
        if (pinned && ['manual', 'button', 'toggle'].includes(reason)) setPinned(false);
        releaseActive();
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
    moreButton.addEventListener('pointerdown', event => {
        event.preventDefault();
        event.stopPropagation();
        toggleCandidates();
    });
    systemButton?.addEventListener('pointerdown', event => {
        event.preventDefault();
        event.stopPropagation();
        onSystemKeyboardRequest?.();
    });
    sizeButton.addEventListener('pointerdown', event => {
        event.preventDefault();
        event.stopPropagation();
        size = size === 'standard' ? 'compact' : 'standard';
        panel.classList.toggle('standard', size === 'standard');
        if (customLayout) {
            delete customLayout.keyHeight;
            applyLayout();
            persistLayout();
        }
        onSizeChange(size);
        notifyGeometry();
    });
    panel.addEventListener('pointerdown', event => {
        if (event.target === panel) event.preventDefault();
        event.stopPropagation();
    });

    const resizeObserver = new ResizeObserver(() => { scheduleLayoutClamp(); notifyGeometry(); });
    resizeObserver.observe(panel);
    const untranslate = onLangChange(() => {
        renderRows();
        renderCandidates();
        closeButton.setAttribute('aria-label', tr('close'));
        opacityInput.setAttribute('aria-label', tr('opacity'));
        pinButton.setAttribute('aria-label', pinned ? tr('unpin') : tr('pin'));
        dragButton.setAttribute('aria-label', tr('drag'));
        resizeButton.setAttribute('aria-label', tr('resize'));
    });

    applyLayout();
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
            if (mode === 'zh' && securePurpose()) setMode('en', true);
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
            opacityInput.value = String(Math.round(alpha * 100));
        },
        destroy() {
            disposed = true;
            releaseActive();
            resizeObserver.disconnect();
            if (layoutClampFrame) cancelAnimationFrame(layoutClampFrame);
            window.removeEventListener('resize', clampAfterViewportChange);
            untranslate();
            client.destroy();
            panel.remove();
        },
    };
}
