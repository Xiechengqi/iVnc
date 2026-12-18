export const HOVER_PREVIEW_KEY = 'ivnc.toolbar-hover-preview.v1';
export const DEFAULT_HOVER_PREVIEW = true;
const EVENT = 'ivnc-hover-preview-change';
const STATE = '__ivncHoverPreviewPreferenceV1';

const decode = value => value === 'false' ? false : value === 'true' ? true : DEFAULT_HOVER_PREVIEW;

function preference() {
    // Settings and app views share one live value even when storage is blocked.
    let owner = window;
    try { while (owner.parent !== owner && owner.parent.location.origin === location.origin) owner = owner.parent; } catch { /* cross-origin host */ }
    if (!owner[STATE]) {
        let value = DEFAULT_HOVER_PREVIEW;
        try { value = decode(owner.localStorage.getItem(HOVER_PREVIEW_KEY)); } catch { /* memory-only preference */ }
        owner[STATE] = { value };
        owner.addEventListener('storage', event => {
            if (event.key !== null && event.key !== HOVER_PREVIEW_KEY) return;
            let next;
            try {
                if (event.storageArea !== owner.localStorage) return;
                next = decode(owner.localStorage.getItem(HOVER_PREVIEW_KEY));
            } catch { return; }
            if (owner[STATE].value === next) return;
            owner[STATE].value = next;
            owner.dispatchEvent(new owner.Event(EVENT));
        });
    }
    return owner;
}

export function getHoverPreview() { return preference()[STATE].value; }
export function setHoverPreview(value) {
    if (typeof value !== 'boolean') return;
    const owner = preference();
    try { owner.localStorage.setItem(HOVER_PREVIEW_KEY, String(value)); } catch { /* keep working in memory */ }
    if (owner[STATE].value === value) return;
    owner[STATE].value = value;
    owner.dispatchEvent(new owner.Event(EVENT));
}
export function onHoverPreviewChange(callback) {
    const owner = preference(), notify = () => callback(owner[STATE].value);
    owner.addEventListener(EVENT, notify);
    const unsubscribe = () => {
        owner.removeEventListener(EVENT, notify);
        window.removeEventListener('pagehide', leave);
    };
    const leave = event => { if (!event.persisted) unsubscribe(); };
    window.addEventListener('pagehide', leave);
    return unsubscribe;
}
