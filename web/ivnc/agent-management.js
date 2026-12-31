export function element(tag, text, className) {
    const node = document.createElement(tag);
    if (text) node.textContent = text;
    if (className) node.className = className;
    return node;
}

export function button(text, click, className) {
    const node = element('button', text, className);
    node.type = 'button';
    node.onclick = click;
    return node;
}

export async function request(endpoint, path = '', method = 'GET', data, signal) {
    const response = await fetch(endpoint + path, {
        method, signal, cache: 'no-store',
        ...(data && { headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(data) }),
    });
    const value = await response.json();
    if (!response.ok) throw Object.assign(Error(), { code: value.code });
    return value;
}

export function label(text, control) {
    const node = element('label');
    node.append(element('span', text), control);
    return node;
}

export function input(type, name, value, min, max) {
    const control = element('input');
    control.type = type;
    control.name = name;
    if (type === 'checkbox') control.checked = value;
    else control.value = value;
    if (min != null) control.min = min;
    if (max != null) control.max = max;
    return control;
}

export function dropdown(name, options, value) {
    const control = element('select');
    control.name = name;
    for (const [key, text] of options) control.add(new Option(text, key));
    control.value = value;
    return control;
}

export function toggleButton(enabled, name, change) {
    const toggle = button('', () => change(toggle), 'schedule-toggle');
    toggle.setAttribute('role', 'switch');
    toggle.setAttribute('aria-checked', String(enabled));
    toggle.setAttribute('aria-label', name);
    return toggle;
}

export function confirmButton(text, confirmation, change, className) {
    const control = button(text, () => {
        if (control.dataset.confirm) return change(control);
        control.dataset.confirm = 'true';
        control.textContent = confirmation;
        control.focus();
    }, className);
    control.onblur = () => {
        delete control.dataset.confirm;
        control.textContent = text;
    };
    return control;
}
