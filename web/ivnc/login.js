import { getLang, setLang } from './lib/i18n.js?v=1';
import { checkAuthentication, safeReturnPath, loginByIp, onAuthChange } from './auth-client.js';
import { passwordText, passwordError } from './lib/password.js';

const text = {
    zh: {
        ...passwordText.zh,
        title: '登录 · iVnc', heading: '登录远程桌面', password: '密码', submit: '登录', busy: '正在登录…',
        change: '设置新密码', hint: '默认密码是公开的，请先设置新密码。', save: '保存并登录', saving: '正在保存…',
        show: '显示密码', hide: '隐藏密码', checking: '正在检查登录状态…', ipLogin: '免密进入',
        authentication_required: '登录已失效，请重新登录。', invalid_credentials: '密码不正确。', login_rate_limited: '尝试次数过多，请稍后重试。',
        cookies: '浏览器未保存登录状态，请允许此站点使用 Cookie 后重试。', network: '连接失败，请检查网络后重试。',
    },
    en: {
        ...passwordText.en,
        title: 'Sign in · iVnc', heading: 'Sign in to your desktop', password: 'Password', submit: 'Sign in', busy: 'Signing in…',
        change: 'Set a new password', hint: 'The default password is public. Set a new password to continue.', save: 'Save and sign in', saving: 'Saving…',
        show: 'Show password', hide: 'Hide password', checking: 'Checking sign-in…', ipLogin: 'Continue without password',
        authentication_required: 'Your session expired. Sign in again.', invalid_credentials: 'Incorrect password.', login_rate_limited: 'Too many attempts. Please try again later.',
        cookies: 'Your browser did not save the session. Allow cookies for this site and try again.', network: 'Connection failed. Check your network and try again.',
    },
};
const byId = id => document.getElementById(id);
const form = byId('login-form'), submit = byId('submit'), error = byId('error');
const changeForm = byId('change-form'), newPassword = byId('new-password'), save = byId('save');
const password = byId('password'), eye = byId('password-toggle');
const ipLogin = byId('ip-login'), loginCheck = byId('login-check');
let busy = false, changing = false, errorKey = '';
const returnPath = safeReturnPath(new URLSearchParams(location.search).get('next'));
// A server redirect cannot read fragments; browsers inherit them on /auth/login.
const next = returnPath.includes('#') ? returnPath : returnPath + location.hash;
function render() {
    const t = text[getLang()];
    document.documentElement.lang = getLang() === 'zh' ? 'zh-CN' : 'en';
    document.title = changing ? t.change + ' · iVnc' : t.title;
    byId('heading').textContent = changing ? t.change : t.heading;
    byId('password-label').textContent = t.password;
    byId('language').textContent = getLang() === 'zh' ? 'English' : '中文';
    byId('change-hint').textContent = t.hint;
    byId('new-label').textContent = t.newPassword;
    byId('confirm-label').textContent = t.confirmPassword;
    newPassword.placeholder = t.passwordHint;
    form.hidden = !loginCheck.hidden || changing;
    changeForm.hidden = !changing;
    submit.textContent = busy ? t.busy : t.submit;
    save.textContent = busy ? t.saving : t.save;
    submit.disabled = save.disabled = ipLogin.disabled = busy;
    newPassword.readOnly = byId('confirm-password').readOnly = busy;
    error.textContent = errorKey ? (t[errorKey] || t.network) : '';
    const visible = password.type === 'text';
    eye.title = t[visible ? 'hide' : 'show']; eye.setAttribute('aria-label', eye.title);
    eye.setAttribute('aria-pressed', String(visible));
    byId('password-eye-slash').toggleAttribute('hidden', !visible);
    loginCheck.textContent = t.checking;
    ipLogin.textContent = busy ? t.busy : t.ipLogin;
}
eye.addEventListener('pointerdown', event => { if (document.activeElement === password) event.preventDefault(); });
eye.addEventListener('click', () => {
    const { selectionStart, selectionEnd } = password;
    password.type = password.type === 'password' ? 'text' : 'password';
    render();
    if (selectionStart !== null) {
        password.setSelectionRange(selectionStart, selectionEnd);
        // Mobile engines may reset selection after the input changes type.
        const value = password.value, type = password.type;
        requestAnimationFrame(() => {
            if (password.type === type && password.value === value) password.setSelectionRange(selectionStart, selectionEnd);
        });
    }
});
const hidePassword = () => { password.type = 'password'; render(); };
window.addEventListener('pageshow', hidePassword);
window.addEventListener('pagehide', hidePassword);
onAuthChange(state => {
    changing = state.authenticated && state.password_change_required;
    ipLogin.hidden = changing || !state.enabled || !state.auto_login_available;
    if (state.auto_login_error) errorKey = state.auto_login_error;
});
byId('language').addEventListener('click', () => { setLang(getLang() === 'zh' ? 'en' : 'zh'); render(); });

function finish(authenticated) {
    if (authenticated && !changing) { location.replace(next); return; }
    if (busy && !changing && !errorKey) errorKey = authenticated === false ? 'cookies' : 'network';
    busy = false; loginCheck.hidden = true; render();
}

async function post(url, body) {
    const response = await fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
    if (changing && (response.status === 401 || response.status === 403)) {
        changing = false; errorKey = 'authentication_required';
    } else if (!response.ok) errorKey = (await response.json()).error || 'network';
    return response.ok;
}

async function signIn(event) {
    event.preventDefault();
    if (busy) return;
    const value = changing ? newPassword.value : password.value;
    errorKey = changing ? passwordError(value, byId('confirm-password').value) : '';
    if (errorKey) { render(); return; }
    busy = true; render();
    try {
        if (event.currentTarget === ipLogin) return finish(await loginByIp());
        if (changing) {
            if (!await post('/api/change-password', { new_password: value })) return finish(false);
            changing = false;
        }
        if (await post('/auth/login', { password: value })) {
            password.type = 'password';
            return finish(await checkAuthentication({ redirect: false }));
        }
    } catch { errorKey = 'network'; }
    finish(false);
}
form.addEventListener('submit', signIn);
changeForm.addEventListener('submit', signIn);
ipLogin.addEventListener('click', signIn);
render();
// An expired iframe navigates the main page once, rather than displaying a
// second login form inside the console or a remote application's view.
try {
    if (window.top !== window && window.top.location.origin === location.origin) {
        if (typeof window.top.__ivncRequireLogin === 'function') window.top.__ivncRequireLogin();
        else window.top.location.replace('/auth/login?next=' + encodeURIComponent(safeReturnPath(window.top.location.pathname + window.top.location.search)));
    } else {
        window.__ivncAuthReady.then(finish);
    }
} catch { finish(false); }
