import { onLangChange } from './lib/i18n.js?v=1';
import { asking, questionText, pauseText, stateText, tr } from './agent-text.js';
import { setPageMark } from './page-mark.js';

const BELL = 'ivnc_agent_bell', SEEN = 'ivnc_agent_seen', CLAIM = 'ivnc_agent_claim';
const watched = () => !document.hidden && document.hasFocus();

function read(key) {
    try { return localStorage.getItem(key); } catch { return null; }
}

function write(key, value) {
    try { localStorage.setItem(key, value); return true; } catch { return false; }
}

function eventKey(task) {
    const help = task?.state === 'paused' && ['limit', 'stuck', 'error', 'restarted'].includes(task.reason);
    if (!help && !asking(task) && task?.state !== 'done') return '';
    // Keep the question itself out of persistent browser storage.
    let hash = 0;
    for (const char of task.question || '') hash = Math.imul(hash ^ char.codePointAt(0), 16777619);
    return JSON.stringify([task.id, task.state, task.reason, task.corrections?.length || 0,
        task.step_count ?? task.steps?.at(-1)?.number ?? task.steps?.length ?? 0, hash]);
}

export function createAgentNotice({ client, notice, open }) {
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'agent-bell';
    button.innerHTML = '<svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5.5 10a6.5 6.5 0 0 1 13 0c0 4 1.5 5 2 7H3.5c.5-2 2-3 2-7M10 20a2.5 2.5 0 0 0 4 0M12 2v1.5"/></svg>';
    const touch = matchMedia('(pointer: coarse) and (hover: none)');
    const id = Math.random().toString(36).slice(2);
    const listeners = new AbortController();
    const { signal } = listeners;
    let enabled = read(BELL) === 'on', failed = false, audio, notification;
    let task, runningId, key = '', marked = false, watching = watched();
    let reminder, focusTimer, poll, serial = 0, receipt;

    function canNotify() {
        return !failed && window.isSecureContext && window.Notification
            && Notification.permission !== 'denied' && (!enabled || Notification.permission === 'granted');
    }

    function renderBell() {
        button.hidden = touch.matches;
        button.title = tr(canNotify() ? 'notify' : 'sound');
        button.setAttribute('aria-label', button.title);
        button.setAttribute('aria-pressed', String(enabled));
    }

    function sound() {
        try {
            audio ??= new (window.AudioContext || window.webkitAudioContext)();
            if (audio.state === 'suspended') audio.resume().catch(() => {});
            const start = audio.currentTime;
            for (const [offset, frequency] of [[0, 523], [.16, 659]]) {
                const tone = audio.createOscillator(), gain = audio.createGain();
                const at = start + offset;
                tone.frequency.value = frequency;
                gain.gain.setValueAtTime(0, at);
                gain.gain.linearRampToValueAtTime(.045, at + .015);
                gain.gain.linearRampToValueAtTime(0, at + .2);
                tone.connect(gain);
                gain.connect(audio.destination);
                tone.start(at);
                tone.stop(at + .2);
                // An idle open stream can keep the computer awake.
                if (offset) tone.onended = () => { if (audio?.state === 'running') audio.suspend().catch(() => {}); };
            }
        } catch { /* Audio is optional. */ }
    }

    function cancelReminder() {
        clearTimeout(reminder);
        if (notification) {
            notification.onclick = null;
            notification.close();
            notification = null;
        }
    }

    function setEnabled(value) {
        enabled = value;
        if (!enabled || touch.matches) {
            cancelReminder();
            audio?.close();
            audio = null;
        }
        renderBell();
    }

    button.onclick = async () => {
        if (button.hidden || button.disabled) return;
        if (enabled) {
            setEnabled(false);
        } else {
            if (canNotify()) {
                button.disabled = true;
                let permission;
                try { permission = await Notification.requestPermission(); } catch { failed = true; }
                if (signal.aborted) return;
                button.disabled = false;
                if (permission !== 'granted') notice(tr('noPermission'));
            }
            setEnabled(true);
            if (!canNotify()) sound();
        }
        write(BELL, enabled ? 'on' : 'off');
    };

    function remind() {
        if (!canNotify()) return sound();
        const text = (asking(task) ? questionText(task) : task.state === 'done' ? task.request : pauseText(task)) || '';
        const chars = Array.from(text);
        const body = chars.length > 140 ? chars.slice(0, 139).join('') + '…' : text;
        try {
            notification = new Notification('AI ' + stateText(task), { body, tag: 'ivnc-agent' });
            notification.onclick = () => {
                window.focus();
                open?.(task.conversation);
                seen();
            };
        } catch {
            failed = true;
            renderBell();
            sound();
        }
    }

    function eligible() {
        return enabled && !touch.matches && !watched() && (task.state !== 'done' || document.hidden);
    }

    function claim() {
        // Browsers keep a page silent until it has been clicked; leave the sound to one that was.
        if (!canNotify() && navigator.userActivation?.hasBeenActive === false) return;
        // Another page may have finished its timer before this socket caught up.
        const sent = key + ':sent', mine = key + ':' + id;
        if (read(CLAIM) === sent) return;
        const stored = write(CLAIM, mine);
        reminder = setTimeout(() => {
            if (!marked || !eligible() || read(SEEN)?.startsWith(key + ':')) return;
            const owner = read(CLAIM);
            if (stored && owner && owner !== mine) return;
            if (stored) write(CLAIM, sent);
            remind();
        }, 1200);
    }

    function mark(value) {
        if (marked === value) return;
        // A newly focused tab can acknowledge the event before our blur runs.
        if (value && read(SEEN)?.startsWith(key + ':seen:')) return;
        marked = value;
        setPageMark(marked ? stateText(task) : '', task?.state === 'done');
        // Focus can return straight into an app iframe without a parent focus event.
        if (marked) poll = setInterval(checkFocus, 500);
        else clearInterval(poll);
    }

    function clear() {
        mark(false);
        cancelReminder();
    }

    function seen() {
        clear();
        receipt = key + ':seen:' + id + ':' + ++serial;
        write(SEEN, receipt);
    }

    function leave() {
        // A still-open question should be marked again on a later load.
        if (receipt && task?.state === 'paused' && read(SEEN) === receipt) write(SEEN, key + ':away');
        receipt = null;
    }

    function checkFocus() {
        const now = watched();
        if (now === watching) return;
        watching = now;
        if (!key) return;
        if (now) seen();
        else if (task.state === 'paused') {
            leave();
            mark(true);
        }
    }

    function focusChanged() {
        // On blur into our own iframe, hasFocus() settles after the event.
        clearTimeout(focusTimer);
        focusTimer = setTimeout(checkFocus, 0);
    }

    function receive(message) {
        if (message.type !== 'task' && message.type !== 'snapshot') return;
        task = message.task;
        if (task?.id !== runningId) runningId = null;
        if (task?.state === 'running') runningId = task.id;
        const next = eventKey(task);
        if (next === key) return;
        clear();
        receipt = null;
        key = next;
        if (!key) return;
        const ran = task.id === runningId;
        watching = watched();
        if (watching) return seen();
        if (!ran && message.type === 'snapshot' && task.state === 'done') return;
        mark(true);
        if (marked && ran && eligible()) claim();
    }

    window.addEventListener('storage', event => {
        if (event.key === BELL || event.key === null) setEnabled(event.newValue === 'on');
        if (event.key === SEEN && key && event.newValue?.startsWith(key + ':seen:')) clear();
    }, { signal });
    for (const type of ['focus', 'blur']) window.addEventListener(type, focusChanged, { signal });
    for (const type of ['focusin', 'pointerdown']) document.addEventListener(type, focusChanged, { capture: true, signal });
    document.addEventListener('visibilitychange', () => {
        if (!document.hidden && !client.state().connected) client.connect();
        checkFocus();
    }, { signal });
    touch.addEventListener('change', () => setEnabled(enabled), { signal });
    const untranslate = onLangChange(() => {
        renderBell();
        if (marked) setPageMark(stateText(task), task.state === 'done');
    });
    const unmessage = client.onMessage(receive);
    receive({ type: 'snapshot', task: client.state().task });
    renderBell();
    return {
        button,
        destroy() {
            listeners.abort();
            unmessage();
            untranslate();
            clearTimeout(focusTimer);
            leave();
            clear();
            audio?.close();
            button.onclick = null;
            button.remove();
        },
    };
}
