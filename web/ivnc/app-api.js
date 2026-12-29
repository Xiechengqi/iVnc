import { serverErrorText } from './lib/i18n.js?v=1';

// auth-client supplies CSRF and handles expired sessions for same-origin fetch.
export async function requestApp(url, options, controller, timeout = 10000) {
    const timer = setTimeout(() => controller.abort(), timeout);
    try {
        const response = await fetch(url, { ...options, signal: controller.signal });
        const body = await response.json();
        if (!response.ok || body.error) {
            throw Object.assign(new Error(serverErrorText(body) || response.statusText), { status: response.status, body });
        }
        return body;
    } finally {
        clearTimeout(timer);
    }
}

export function appIcon(id, version, size) {
    const img = document.createElement('img');
    img.alt = ''; img.width = img.height = size;
    img.onerror = () => img.remove();
    img.src = '/api/apps/' + encodeURIComponent(id) + '/icon?v=' + encodeURIComponent(version);
    return img;
}
