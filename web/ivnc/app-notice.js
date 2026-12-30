import { appIcon } from './app-api.js';
import { isDesktopPage } from './display-notice.js';
import { getLang, onLangChange } from './lib/i18n.js?v=1';
import { setPageUnread } from './page-mark.js';
import { watchViewPopups } from './window-notice.js';

// Only the top-level desktop opts in on its manager connection. In particular
// there is no forwarding through an application iframe or window.postMessage.
export function createAppNotice(streams, rtc) {
    if (!isDesktopPage()) return null;
    const box = document.createElement('div');
    box.className = 'display-notice app-notice allow-native-input';
    box.setAttribute('role', 'status');
    box.setAttribute('aria-atomic', 'true');
    box.innerHTML = `<button type="button" class="app-notice-open">
        <span class="app-notice-icon" aria-hidden="true"></span>
        <span class="app-notice-name"></span><span class="app-notice-more"></span>
        <strong dir="auto"></strong><span class="app-notice-body" dir="auto"></span>
    </button><button type="button" class="display-notice-close">×</button>`;
    const [open, close] = box.children;
    const [icon, name, more, title, body] = open.children;
    const assist = document.querySelector('.toolbar-assist');
    const toolbar = document.getElementById('taskbar');
    const host = document.getElementById('app');
    let tabs = new Map(), current, count = 0, reported, timer, hovering = false;

    function send(data) {
        return rtc._send_channel?.readyState === 'open' &&
            rtc.sendDataChannelMessage('notification,' + JSON.stringify(data));
    }

    function dismiss(action) {
        if (current && action) {
            const { app, key, id } = current;
            send({ app, key, id, action });
        }
        pause();
        popups.disconnect();
        const refocus = box.contains(document.activeElement) && action !== 'open';
        box.remove();
        current = null;
        title.textContent = body.textContent = '';
        count = 0;
        hovering = false;
        if (refocus) streams.focusActive();
    }

    function pause() {
        clearTimeout(timer);
        timer = null;
    }

    function arm() {
        if (!current || document.hidden || !box.offsetHeight || box.style.visibility
            || hovering || box.contains(document.activeElement)) return pause();
        timer ??= setTimeout(() => dismiss('expire'), 6000);
    }

    // Use the same visual viewport and floating tool as the desktop launcher.
    // Reflow only while a notice is present, including when the tool is dragged.
    function layout() {
        if (!box.isConnected) return;
        const view = window.visualViewport;
        const area = host?.getBoundingClientRect();
        const left = view?.offsetLeft || 0;
        const right = Math.min(area?.right || innerWidth, left + (view?.width || innerWidth));
        let top = view?.offsetTop || 0;
        const bottom = Math.min(toolbar?.offsetTop || innerHeight, top + (view?.height || innerHeight));
        const circle = !assist?.hidden && assist?.getBoundingClientRect();
        const width = Math.min(380, right - left - 20);
        const x = (left + right - width) / 2;
        box.style.width = width + 'px';
        box.style.left = x + 'px';
        if (circle && circle.left < x + width && circle.right > x && circle.top < top + box.offsetHeight + 16) {
            top = Math.max(top, circle.bottom);
        }
        box.style.top = `max(${top + 10}px, env(safe-area-inset-top))`;
        popups.disconnect();
        const blocked = streams.frames().some(frame => !frame.hidden &&
            frame.closest('.app-stream.active, .app-stream.preview') && watchViewPopups(frame.contentDocument, popups));
        const fits = !blocked && width > 120 && box.getBoundingClientRect().bottom < bottom;
        box.style.visibility = fits ? '' : 'hidden';
        arm();
    }

    function paint() {
        if (!current) return;
        const tab = tabs.get(current.app);
        if (!tab || document.hidden) {
            popups.disconnect();
            box.remove();
            pause();
            hovering = false;
            return;
        }
        const zh = getLang() === 'zh';
        close.setAttribute('aria-label', zh ? '关闭通知' : 'Dismiss notification');
        title.textContent = current.title;
        body.textContent = current.body;
        more.textContent = count > 1 ? (zh ? `另有 ${count - 1} 条` : `${count - 1} more`) : '';
        name.textContent = tab.name;
        const fallback = () => { icon.textContent = Array.from(tab.name)[0] || ''; };
        if (tab.icon_version) {
            const img = appIcon(tab.id, tab.icon_version, 32);
            img.onerror = () => { if (icon.contains(img)) fallback(); };
            icon.replaceChildren(img);
        } else fallback();
        if (!box.isConnected) document.body.append(box);
        layout();
    }

    function sync(force = false) {
        if (current) layout();
        const visible = streams.visibleLocalApps();
        const ids = visible.join(',');
        if ((force || reported !== ids) && send({ visible })) reported = ids;
    }

    function taskbar(apps) {
        const known = current && tabs.has(current.app);
        tabs = new Map(apps.filter(a => a.kind === 'shared').map(a => [a.id, a]));
        setPageUnread([...tabs.values()].reduce((n, a) => n + (a.unread || 0), 0));
        sync();
        // The first event can precede the new application's taskbar entry.
        if (known && !tabs.has(current.app)) dismiss();
        else if (current && !known && tabs.has(current.app)) paint();
    }

    rtc.onnotificationmessage = data => {
        if (!data || typeof data.app !== 'string' || typeof data.key !== 'string') return;
        if (!data.latest && current?.key === data.key && data.closed?.includes(current.id)) dismiss();
        const item = data.latest;
        if (!item || !Number.isInteger(item.id) || typeof item.title !== 'string' || typeof item.body !== 'string') return;
        const replacement = current?.key === data.key && current.id === item.id;
        count += Math.max(replacement ? 0 : 1, data.count || 0);
        pause();
        current = { app: data.app, key: data.key, id: item.id, title: item.title, body: item.body };
        paint();
    };
    open.onclick = () => {
        if (!current) return;
        const { app } = current;
        dismiss('open');
        streams.activate(app);
    };
    close.onclick = () => dismiss('dismiss');
    box.onmousedown = event => event.preventDefault();
    box.onpointerenter = () => { hovering = true; pause(); };
    box.onpointerleave = () => { hovering = false; arm(); };
    box.onfocusin = pause;
    box.onfocusout = () => queueMicrotask(arm);
    box.onkeydown = event => { if (event.key === 'Escape') dismiss('dismiss'); };
    const visibility = () => { sync(); paint(); };
    const unsubscribe = onLangChange(paint);
    const popups = new MutationObserver(layout);
    const move = new MutationObserver(layout);
    if (assist) move.observe(assist, { attributeFilter: ['style', 'hidden'] });
    // CSS hides a notice under a dialog or transfer. Pause until it can be seen.
    const resize = new ResizeObserver(() => requestAnimationFrame(layout));
    resize.observe(box);
    if (host) resize.observe(host);
    document.addEventListener('visibilitychange', visibility);
    window.visualViewport?.addEventListener('resize', layout);
    window.visualViewport?.addEventListener('scroll', layout);
    return {
        taskbar, sync,
        destroy() {
            document.removeEventListener('visibilitychange', visibility);
            window.visualViewport?.removeEventListener('resize', layout);
            window.visualViewport?.removeEventListener('scroll', layout);
            resize.disconnect();
            move.disconnect();
            unsubscribe();
            rtc.onnotificationmessage = null;
            dismiss();
            setPageUnread(0);
        },
    };
}
