// Only the gap between the first picture and the first input channel.
// Use the normal input handlers so taps, IME and keyboard layouts agree.
export function createStartupInput(rtc, input, active) {
    let pending = null, buttons = 0, motion = null;
    const listeners = new AbortController();
    const options = { signal: listeners.signal };

    function clear() {
        if (!pending) return;
        pending = null;
        buttons = 0;
        motion = null;
        // Discard local presses and pending touch timers as well as messages.
        input.detach();
    }
    function cancel() {
        listeners.abort();
        clear();
    }
    function update() {
        if (listeners.signal.aborted) return;
        if (!active()) return clear();
        if (!pending && rtc._send_channel?.readyState === 'connecting') {
            pending = [];
            input.attach();
        }
    }
    window.addEventListener('blur', clear, options);
    window.addEventListener('pagehide', clear, options);
    window.addEventListener('offline', cancel, options);
    window.addEventListener('focus', update, options);
    document.addEventListener('visibilitychange', update, options);

    function coalesce(message) {
        // Mouse, pen and touch all encode button transitions in the mask.
        // Never replace a press or release with a later move.
        const pointer = /^((?:i,\d+,)?m2?),(-?\d+),(-?\d+),(\d+),0$/.exec(message);
        if (message === 'kr') { buttons = 0; motion = null; }
        if (!pointer) return message;
        const type = pointer[1], mask = Number(pointer[4]);
        if (buttons !== mask) {
            buttons = mask;
            return message;
        }
        let x = Number(pointer[2]), y = Number(pointer[3]);
        if (motion?.type === type) {
            // Buttons carry absolute targets. Trackpads report deltas, so
            // only combine those up to the next discrete input.
            if (!type.endsWith('2')) pending.splice(motion.index, 1);
            else if (motion.index === pending.length - 1) {
                x += motion.x; y += motion.y;
                pending.pop();
            }
        }
        motion = { type, x, y, index: pending.length };
        return [type, x, y, mask, 0].join(',');
    }
    function record(message, isCurrent, control = false) {
        if (!pending || !active() || (isCurrent && !isCurrent())) return false;
        message = coalesce(message);
        if (pending.length >= 512) { cancel(); return false; }
        pending.push({ message, at: performance.now(), isCurrent, control });
        return true;
    }

    function open() {
        listeners.abort();
        if (!pending) return;
        if (!active()) return clear();
        const events = pending;
        pending = null;
        for (const { message, at, isCurrent, control } of events) {
            // Older workers have no clock in the answer. Bound their local
            // wait too, without adding a round trip for a capability reply.
            if ((!control && performance.now() - at >= 3500) || (isCurrent && !isCurrent())) continue;
            if (!rtc.sendDataChannelMessage(message, !control, at)) {
                rtc.sendDataChannelMessage('kr');
                break;
            }
        }
    }
    return { update, cancel, open, record, get capturing() { return pending !== null; } };
}
