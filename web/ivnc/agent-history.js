function element(tag, className, text) {
    const node = document.createElement(tag);
    node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
}

function button(className, action) {
    const node = element('button', `agent-small-button ${className}`);
    node.type = 'button';
    node.onclick = action;
    return node;
}

export function createAgentHistory({ tr, ended, renderDetails, onExit }) {
    const root = element('div', 'agent-history');
    root.hidden = true;
    const header = element('div', 'agent-title-row');
    const backButton = button('agent-history-back', back);
    const title = element('div', 'agent-title');
    const action = button('agent-history-action', remove);
    header.append(backButton, title, action);
    const status = element('div', 'agent-history-status');
    const message = element('span', 'agent-meta');
    message.setAttribute('role', 'status');
    const retry = button('agent-history-retry', () => load(failed));
    status.append(message, retry);
    const list = element('ul', 'agent-history-list');
    root.append(header, status, list);

    let serial = 0;
    let rows = [];
    let selected = null;
    let detail = null;
    let pending = null;
    let failed = null;
    let dirty = false;
    let index = 0;
    let scroll = 0;
    let confirmation = null;

    function disarm() {
        clearTimeout(confirmation);
        confirmation = null;
        action.textContent = tr(selected === null ? 'clear' : 'delete');
    }
    action.addEventListener('blur', disarm);
    action.addEventListener('pointerleave', event => {
        // Touch pointers leave immediately after a tap.
        if (event.pointerType !== 'touch') disarm();
    });

    function remove() {
        if (selected === null && !confirmation) {
            action.focus({ preventScroll: true });
            action.textContent = tr('confirmClear');
            confirmation = setTimeout(disarm, 4000);
            return;
        }
        load({ id: selected, deleting: true });
    }

    function render() {
        disarm();
        backButton.textContent = tr('back');
        title.textContent = tr(selected === null ? 'history' : 'taskDetails');
        action.hidden = !!pending || !!failed || !rows.length;
        list.hidden = !!pending || !!failed || selected !== null || !rows.length;
        status.hidden = !pending && !failed && (!!rows.length || !!detail);
        message.textContent = pending ? tr('loading') : failed ? tr(failed.deleting ? 'deleteFailed' : 'loadFailed') : tr('emptyHistory');
        retry.hidden = !failed;
        retry.textContent = tr('retry');
        renderDetails(detail);
        if (list.hidden) return;
        list.replaceChildren();
        rows.forEach((task, i) => {
            const row = element('li', 'agent-history-row');
            const open = button('agent-history-open', () => {
                index = i;
                scroll = list.scrollTop;
                selected = task.id;
                load({ id: selected });
            });
            const request = element('span', 'agent-history-request', task.request);
            request.id = `agent-history-request-${i}`;
            const name = task.target?.none ? tr('noApplicationYet') : task.target?.name || task.target?.app || tr('desktop');
            const time = new Date(task.started_at).toLocaleString();
            const outcome = tr(task.state === 'done' ? 'done' : 'stopped');
            const meta = element('span', 'agent-meta', `${outcome} · ${name} · ${time} · `);
            meta.append(element('span', 'agent-history-count', tr('stepCount')(task.step_count)));
            open.append(request, meta);
            const del = button('agent-history-delete', () => {
                index = i;
                scroll = list.scrollTop;
                load({ id: task.id, deleting: true });
            });
            del.textContent = tr('delete');
            del.setAttribute('aria-describedby', request.id);
            row.append(open, del);
            list.append(row);
        });
        list.scrollTop = scroll;
    }

    function focusRow() {
        const row = list.children[Math.min(index, rows.length - 1)];
        (row?.firstElementChild || backButton).focus({ preventScroll: true });
    }

    async function load(operation, focus = false) {
        const token = ++serial;
        const takeFocus = !operation.refresh || root.contains(document.activeElement);
        pending = operation;
        failed = detail = null;
        const { id, deleting } = operation;
        if (id === null && !deleting) dirty = false;
        render();
        if (takeFocus) backButton.focus({ preventScroll: true });
        try {
            await window.__ivncAuthReady;
            if (token !== serial || window.__ivncAuthRedirecting) return;
            const response = await fetch('/api/agent/tasks' + (id === null ? '' : '/' + encodeURIComponent(id)), {
                method: deleting ? 'DELETE' : 'GET', cache: 'no-store', signal: AbortSignal.timeout(10000),
            });
            if (token !== serial || window.__ivncAuthRedirecting) return;
            if (!response.ok && !(deleting && response.status === 404)) throw Error('request failed');
            if (deleting) {
                selected = null;
                return load({ id: null, refresh: true }, true);
            }
            const data = await response.json();
            if (token !== serial || window.__ivncAuthRedirecting) return;
            if (id === null) {
                if (!Array.isArray(data?.tasks)) throw Error('unexpected reply');
                rows = data.tasks.filter(ended);
            } else {
                if (data?.id !== id || !ended(data)) throw Error('unexpected reply');
                detail = data;
            }
        } catch {
            if (token !== serial || window.__ivncAuthRedirecting) return;
            failed = operation;
        }
        pending = null;
        render();
        if (document.activeElement === backButton && focus && !failed) focusRow();
    }

    function back() {
        if (selected === null) {
            close();
            onExit();
            return;
        }
        ++serial;
        selected = detail = pending = failed = null;
        if (dirty) return load({ id: null }, true);
        render();
        focusRow();
    }

    function close() {
        ++serial;
        disarm();
        root.hidden = true;
        rows = [];
        list.replaceChildren();
        selected = detail = pending = failed = null;
    }

    return {
        element: root,
        active: () => !root.hidden,
        open() {
            index = scroll = 0;
            root.hidden = false;
            load({ id: null });
        },
        refresh() {
            if (root.hidden) return;
            if (selected !== null || pending?.deleting) dirty = true;
            else load({ id: null, refresh: true });
        },
        translate() {
            if (!root.hidden) render();
        },
        back,
        close,
    };
}
