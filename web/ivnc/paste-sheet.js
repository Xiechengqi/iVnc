import { localized, onLangChange } from './lib/i18n.js?v=1';
import { releaseOverlayInput } from './overlay-manager.js';

const styles = `
.paste-sheet {
    --paper: #fff; --ink: #19283c; --muted: #58677b; --line: #bbc7d6;
    --accent: #175fbc; --secondary: #edf2f8; --inactive: #dbe4ef; --error: #a32719;
    color-scheme: light; color: var(--ink); background: var(--paper);
    position: fixed; inset: auto; margin: 0; box-sizing: border-box; max-width: none;
    padding: 16px; border: 0; border-radius: 16px; box-shadow: 0 8px 36px #12233c33;
    font: 16px/1.35 system-ui, sans-serif; overscroll-behavior: contain;
}
.paste-sheet::backdrop { background: rgb(12 27 48 / 32%); }
.paste-sheet[open] { display: flex; flex-direction: column; gap: 12px; }
.paste-sheet strong { flex: none; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.paste-sheet textarea {
    box-sizing: border-box; width: 100%; height: 96px; min-height: 36px; resize: none;
    padding: 9px; border: 1px solid var(--line); border-radius: 8px;
    color: var(--ink); background: var(--paper); font: inherit; user-select: text; -webkit-user-select: text;
}
.paste-sheet textarea::placeholder { color: var(--muted); opacity: 1; }
.paste-sheet [role=alert] { color: var(--error); font-size: 14px; flex: none; }
.paste-sheet [role=alert]:empty { display: none; }
.paste-sheet :focus-visible { outline: 2px solid var(--accent); outline-offset: 1px; }
.paste-sheet div { display: flex; gap: 10px; flex: none; }
.paste-sheet button {
    flex: 1; min-height: 44px; border: 0; border-radius: 9px; font: inherit; font-weight: 600;
    color: var(--ink); background: var(--secondary); touch-action: manipulation;
}
.paste-sheet button:last-child { color: var(--paper); background: var(--accent); }
.paste-sheet button:disabled { color: var(--muted); background: var(--inactive); opacity: 1; }
.paste-sheet.compact { padding: 8px 12px; gap: 6px; }
.paste-sheet.compact textarea { padding: 5px 8px; }
.paste-sheet.compact:has([role=alert]:not(:empty)) { padding-block: 4px; gap: 3px; line-height: 1.15; }
.paste-sheet.compact [role=alert] { font-size: 13px; }
`;

export function createTouchPaste({ getTarget, report, message }) {
    const button = document.createElement('button');
    button.id = 'paste-btn';
    button.type = 'button';
    button.className = 'taskbar-pin';
    button.innerHTML = '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linejoin="round" stroke-linecap="round" aria-hidden="true"><rect x="8" y="2" width="8" height="5" rx="1.5"/><path d="M8 4H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2h-2M8 12h8m-8 5h5"/></svg>';
    const style = document.createElement('style');
    style.textContent = styles;
    const sheet = document.createElement('dialog');
    sheet.className = 'paste-sheet modal allow-native-input';
    sheet.setAttribute('role', 'dialog');
    sheet.setAttribute('aria-labelledby', 'paste-title');
    sheet.innerHTML = `<strong id="paste-title"></strong>
        <textarea autofocus autocomplete="off" autocorrect="off" autocapitalize="off" spellcheck="false"></textarea>
        <span role="alert"></span>
        <div><button type="button"></button><button type="button" disabled></button></div>`;
    const box = sheet.querySelector('textarea');
    const alert = sheet.querySelector('[role=alert]');
    const [cancel, submit] = sheet.querySelectorAll('button');
    document.head.append(style);
    document.body.append(sheet);
    let generation = 0, target = null, error = null;

    function setError(reason) {
        error = reason;
        alert.textContent = reason ? message(reason) : '';
    }

    function translate() {
        button.title = submit.textContent = localized('粘贴', 'Paste');
        button.setAttribute('aria-label', button.title);
        cancel.textContent = localized('取消', 'Cancel');
        box.placeholder = localized('长按这里，再选“粘贴”', 'Touch and hold here, then choose Paste');
        box.setAttribute('aria-label', box.placeholder);
        setError(error);
        const name = target?.name;
        sheet.querySelector('strong').textContent = target?.terminal ? localized('粘贴到终端', 'Paste into the terminal')
            : name ? localized(`粘贴到“${name}”`, `Paste into “${name}”`) : localized('粘贴到应用', 'Paste into the application');
    }
    translate();
    const unsubscribe = onLangChange(translate);

    function layout() {
        if (!target) return;
        const view = window.visualViewport;
        const width = view?.width || innerWidth, height = view?.height || innerHeight;
        const compact = height < 260, margin = compact ? 4 : 16;
        const size = Math.min(420, width - 32);
        sheet.classList.toggle('compact', compact);
        Object.assign(sheet.style, {
            left: `${(view?.offsetLeft || 0) + (width - size) / 2}px`, top: `${(view?.offsetTop || 0) + margin}px`,
            width: `${size}px`, maxHeight: `${height - 2 * margin}px`,
        });
    }

    function show(destination) {
        target = destination;
        translate();
        layout();
        sheet.showModal();
        releaseOverlayInput();
        box.focus({ preventScroll: true });
    }

    function close() {
        const destination = target;
        target = null;
        box.value = '';
        submit.disabled = true;
        setError(null);
        // Restore the previous focus before entering the ordered input queue.
        sheet.close();
        if (destination && !destination.pasteError()) destination.restoreFocus?.();
    }

    function send(destination, text) {
        const reason = destination.pasteError();
        if (reason === 'disconnected') {
            // A paste event was prevented, so the browser won't fill the box.
            if (!sheet.open) show(destination);
            box.value = text;
            submit.disabled = false;
            setError('retry');
            return;
        }
        if (sheet.open) close();
        if (reason) report(reason);
        else destination.pasteText(text);
    }

    button.addEventListener('mousedown', event => event.preventDefault());
    button.addEventListener('click', () => {
        const attempt = ++generation;
        const destination = getTarget();
        if (!destination) return;
        if (destination.remote) return destination.pasteText('');
        // Safari requires the read in the original tap, before moving focus
        // or waiting for anything (including a permissions query).
        let read;
        try {
            if (window.isSecureContext && navigator.clipboard?.readText) read = navigator.clipboard.readText();
        } catch (_) {}
        if (!read) return show(destination);
        read.then(text => {
            if (generation !== attempt) return;
            if (text) send(destination, text);
            else report('empty');
        }, () => {
            if (generation !== attempt) return;
            const reason = destination.pasteError();
            if (reason && reason !== 'disconnected') report(reason);
            else show(destination);
        });
    });

    box.addEventListener('paste', event => {
        const text = event.clipboardData?.getData('text/plain');
        if (!text && !event.clipboardData?.files?.length) return; // Some keyboards only provide the following input.
        event.preventDefault();
        if (!target) return;
        if (text) send(target, text);
        else setError('empty');
    });
    box.addEventListener('input', event => {
        if (!target) { box.value = ''; return; }
        setError(null);
        submit.disabled = !box.value;
        if (event.inputType === 'insertFromPaste' && box.value) send(target, box.value);
    });
    submit.onclick = () => send(target, box.value);
    cancel.onclick = () => close();
    sheet.oncancel = event => { event.preventDefault(); close(); };
    // The modal backdrop keeps the entire gesture, including the release.
    sheet.onclick = event => {
        if (event.target !== sheet) return;
        const rect = sheet.getBoundingClientRect();
        if (event.clientX < rect.left || event.clientX >= rect.right || event.clientY < rect.top || event.clientY >= rect.bottom) {
            event.stopPropagation();
            close();
        }
    };
    const visibility = () => { if (document.hidden) ++generation; };
    document.addEventListener('visibilitychange', visibility);
    window.visualViewport?.addEventListener('resize', layout);
    window.visualViewport?.addEventListener('scroll', layout);
    window.addEventListener('resize', layout);
    return {
        button, isOpen: () => sheet.open,
        destroy() {
            ++generation;
            target = null;
            close();
            unsubscribe();
            document.removeEventListener('visibilitychange', visibility);
            window.visualViewport?.removeEventListener('resize', layout);
            window.visualViewport?.removeEventListener('scroll', layout);
            window.removeEventListener('resize', layout);
            sheet.remove(); style.remove();
        },
    };
}
