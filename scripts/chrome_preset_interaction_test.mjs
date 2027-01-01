// Local browser regression against the production application form. Fixtures
// model persistence and deliberately delay discovery/preview responses.
import test from 'node:test';
import { openCustomApp, chooseCustomApp } from './custom_app_form.mjs';
import assert from 'node:assert/strict';
import { openSettingsActions } from './settings_actions.mjs';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { readFileSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { createServer } = require('vite'), engines = require('playwright');
const root = fileURLToPath(new URL('../web/ivnc/', import.meta.url));
const closed = page => page.waitForFunction(() => !document.querySelector('#modal').classList.contains('show'));
const writes = calls => calls.filter(c => ['POST', 'PUT'].includes(c.method) && !/\/(chrome-preview|desktop-presets)$/.test(c.path));
const baseConfig = () => ({ mode: 'generated', profile_dir: null, crash_dir: null, debug_port: null });
function preview(body) {
    const id = body.id || body.creation_id, config = body.chrome_config;
    const effective = { profile_dir: config.profile_dir || `/ivnc/apps/${id}/profile`, crash_dir: config.crash_dir || `/ivnc/apps/${id}/crash`, debug_port: config.debug_port };
    return { id, chrome_config: config, chrome_effective: effective,
        exec_command: `google-chrome --user-data-dir=${effective.profile_dir} --crash-dumps-dir=${effective.crash_dir}${config.debug_port ? ` --remote-debugging-port=${config.debug_port}` : ''}${body.proxy_url ? ` --proxy-server=${body.proxy_url}` : ''}` };
}
function initialApps() {
    return [
        { id: 'builtin-chrome', name: 'Chrome', desktop_preset: 'chrome', chrome_config: { ...baseConfig(), profile_dir: '/ivnc/apps/builtin-chrome/profile', crash_dir: '/ivnc/apps/builtin-chrome/profile/Crash Reports', debug_port: 9222 }, proxy_configurable: true, proxy_url: null },
        { id: 'custom', name: 'Custom', desktop_preset: 'custom', exec_command: 'custom-app --flag' },
    ].map(a => ({ app_type: 'desktop', status: 'stopped', name_revision: 0, data_size_human: '0 B', env_vars: null, desktop_launch: {}, ...a,
        exec_command: a.chrome_config ? preview({ id: a.id, chrome_config: a.chrome_config }).exec_command : a.exec_command }));
}
async function add(page) {
    await openCustomApp(page);
    assert.equal(await page.locator('#f-app-type').inputValue(), 'desktop');
    await page.locator('#f-name').fill('New Chrome');
}
async function selectChrome(page) {
    await page.locator('#f-desktop-preset + button').click();
    await page.locator('#f-desktop-preset-listbox [role="option"]').nth(1).click();
    await page.waitForFunction(() => document.querySelector('#f-exec').value.includes('--user-data-dir='));
}
async function edit(page, id = 'builtin-chrome') {
    await page.locator(`tr[data-app-id="${id}"] .btn-edit`).click();
    await page.locator('#modal.show:not(.loading)').waitFor();
}

const cases = [
    ['A4 A6 – four rows per type, ordered focus, keyboard search and Escape', async ({ page, state }) => {
        state.programs = Array.from({ length: 60 }, (_, i) => ({ name: 'Editor ' + i, command: 'editor-' + i }));
        state.programs.push({ name: 'Zotero', command: '/usr/bin/zotero' });
        const rows = () => page.locator('#app-fields .form-line:visible').evaluateAll(nodes =>
            nodes.map(el => el.querySelector('input:not([type=checkbox]), select, textarea').id));
        const focused = selector => page.locator(selector).evaluate(el => el === document.activeElement);
        const picker = '#f-desktop-preset + button';
        const opener = page.locator('#add-app-btn');
        await page.setViewportSize({ width: 1280, height: 720 });
        await opener.press('Enter');
        await chooseCustomApp(page, button => button.press('Enter'));
        assert(await focused(picker));
        assert.deepEqual(await rows(), ['f-app-type', 'f-desktop-preset', 'f-name', 'f-exec']);
        assert(await page.locator('#f-autostart').isVisible());
        assert(await page.locator('#help-independent-runtime').isHidden());
        await page.keyboard.press('Shift+Tab');
        assert(await focused('#f-app-type + button'));
        await page.keyboard.press('Home'); await page.keyboard.press('Enter');
        assert.deepEqual(await rows(), ['f-name', 'f-app-type', 'f-launch-command', 'f-url']);
        assert(await page.locator('#f-autostart').isVisible());
        await page.keyboard.press('ArrowDown'); await page.keyboard.press('Enter');
        await page.keyboard.press('Tab');
        assert(await focused(picker));
        await page.waitForFunction(() => document.querySelector('#f-desktop-preset').length === 64);
        await page.keyboard.type('zo');
        const highlight = page.locator('#f-desktop-preset-listbox .highlighted');
        assert.equal(await highlight.innerText(), 'Zotero');
        assert(await highlight.evaluate(el => el.parentNode.scrollTop > 0 &&
            el.getBoundingClientRect().bottom <= el.parentNode.getBoundingClientRect().bottom + 1));
        await page.keyboard.press('Escape');
        assert(await focused(picker));
        await page.keyboard.type('zo'); await page.keyboard.press('Enter');
        assert.equal(await page.locator('#f-exec').inputValue(), '/usr/bin/zotero');
        await page.keyboard.press('Tab');
        assert(await focused('#f-name'));
        await page.keyboard.press('Escape');
        assert(await focused('#add-app-btn'));
    }],
    ['A3 – hand edits survive program, custom, web and Chrome changes, without stale payload fields', async ({ page, state, calls }) => {
        state.programs = [{ name: 'Editor', command: 'edit' }, { name: 'Notes', command: 'notes' }];
        await openCustomApp(page);
        const name = page.locator('#f-name'), exec = page.locator('#f-exec');
        const select = i => page.locator('#f-desktop-preset').selectOption({ index: i }, { force: true });
        await exec.fill('my-script --flag');
        await select(3); assert.equal(await name.inputValue(), 'Editor');
        await exec.fill('edit --new');
        await select(4); assert.equal(await name.inputValue(), 'Notes');
        assert.equal(await exec.inputValue(), 'notes');
        await select(2); assert.equal(await name.inputValue(), '');
        await exec.fill('https://docs.example.org:444/start');
        assert.equal(await name.inputValue(), 'docs.example.org');
        await name.fill('My own name');
        await exec.fill('https://www.example.org/path');
        await selectChrome(page);
        await page.locator('#f-proxy-url').fill('http://localhost:8080');
        await select(0); assert.equal(await exec.inputValue(), 'my-script --flag');
        await select(2); assert.equal(await exec.inputValue(), 'https://www.example.org/path');
        await select(3); assert.equal(await exec.inputValue(), 'edit --new');
        assert.equal(await name.inputValue(), 'My own name');
        await page.locator('#modal-save').click(); await closed(page);
        const { creation_id, ...body } = writes(calls)[0].body;
        assert.deepEqual(body, { name: 'My own name', app_type: 'desktop', desktop_preset: 'custom',
            exec_command: 'edit --new', autostart: false, independent_runtime: true, env_vars: null,
            desktop_launch: { compatibility: 'auto', sandbox: 'auto' } });
        assert.equal(calls.filter(c => c.path.endsWith('/installed')).length, 1);
        await edit(page, creation_id);
        assert.equal(await page.locator('#f-desktop-preset').inputValue(), 'custom');
        assert.equal(await exec.inputValue(), 'edit --new');
        await select(4); assert.equal(await name.inputValue(), 'My own name');
        await page.locator('#modal-cancel').click();
        await openCustomApp(page);
        await name.fill('Typed first'); await select(3);
        assert.equal(await name.inputValue(), 'Typed first');
        assert.equal(await exec.inputValue(), 'edit');
    }],
    ['A3 – pasting a URL suggests a hostname until the user types a name', async ({ page, calls }) => {
        await openCustomApp(page);
        const name = page.locator('#f-name'), exec = page.locator('#f-exec');
        await exec.fill('https://example.com:8080/page');
        assert.equal(await name.inputValue(), 'example.com');
        await exec.fill('http://another.example.com/path');
        assert.equal(await name.inputValue(), 'another.example.com');
        await name.fill('Work');
        await exec.fill('https://example.com/changed');
        await page.locator('#modal-save').click(); await closed(page);
        const body = writes(calls)[0].body;
        assert.equal(body.desktop_preset, 'web');
        assert.equal(body.name, 'Work');
        assert.equal(body.url, 'https://example.com/changed');
        assert(!('exec_command' in body));
    }],
    ['A6 – server errors focus the nested launch control after unlocking', async ({ page }) => {
        await edit(page, 'custom');
        await page.route('**/api/apps/custom', route => route.fulfill({ status: 400,
            json: { error: 'invalid setting', code: 'desktop_launch_invalid' } }));
        await page.locator('#modal-save').click();
        await page.locator('#err-f-desktop-compat').waitFor();
        assert(await page.locator('#f-desktop-compat + button').evaluate(el => el === document.activeElement));
    }],
    ['A7 – slow, failed and empty discovery leave the three built-ins usable', async ({ page }) => {
        await page.evaluate(() => {
            const fetch = window.fetch;
            window.discovery = [];
            window.fetch = (url, options) => {
                if (!String(url).startsWith('/api/apps/installed?')) return fetch(url, options);
                return new Promise(resolve => discovery.push({ signal: options.signal, resolve }));
            };
        });
        const open = () => openCustomApp(page);
        const close = () => page.locator('#modal-cancel').click();
        await open();
        await page.locator('#f-name').fill('While waiting');
        await page.locator('#f-exec').fill('first');
        await close();
        assert(await page.evaluate(() => discovery[0].signal.aborted));
        await open();
        await page.locator('#f-exec').fill('second');
        await page.evaluate(() => {
            discovery[0].resolve(Response.json({ apps: [{ name: 'Old', command: 'old' }] }));
            discovery[1].resolve(new Response('error', { status: 500 }));
        });
        const check = async () => {
            assert.deepEqual(await page.locator('#f-desktop-preset option').evaluateAll(items => items.map(x => x.value)), ['custom', 'chrome', 'web']);
            assert.equal(await page.locator('#modal-error').innerText(), '');
        };
        await check(); assert.equal(await page.locator('#f-exec').inputValue(), 'second');
        await close(); await open();
        await page.evaluate(() => discovery[2].resolve(Response.json({ apps: [] })));
        await check();
        await close(); await open();
        await page.locator('#f-exec').fill('https://example.org/');
        await page.evaluate(() => discovery[3].resolve(Response.json({ apps: [{ name: 'Late', command: 'late' }] })));
        await page.waitForFunction(() => document.querySelector('#f-desktop-preset').length === 4);
        assert.equal(await page.locator('#f-desktop-preset').inputValue(), 'web');
        assert.equal(await page.locator('#f-name').inputValue(), 'example.org');
        assert.equal(await page.locator('#f-exec').inputValue(), 'https://example.org/');
    }],
    ['a URL in the command field saves as a web app and reopens as an editable URL', async ({ page, calls, apps, state }) => {
        state.status = 'missing';
        await add(page);
        const url = 'https://example.org/inbox?label=a&sort=desc#unread';
        await page.locator('#f-exec').fill(url);
        assert.equal(await page.locator('#f-desktop-preset').inputValue(), 'web');
        assert.equal(await page.locator('#label-exec').textContent(), '网址');
        assert(await page.locator('#f-exec').isEditable());
        assert(await page.locator('#desktop-launch-advanced').isHidden());
        assert(await page.locator('#chrome-manual-control').isHidden());
        assert(await page.locator('#f-chrome-profile').isHidden());
        await page.waitForFunction(() => document.querySelector('#f-desktop-preset + button').textContent.includes('WebKitGTK · 已安装'));
        assert.match(await page.locator('#f-desktop-preset option[value=chrome]').textContent(), /未安装/);
        await page.locator('#web-settings-label').click();
        assert.equal(await page.locator('#f-web-engine').inputValue(), 'webkitgtk');
        assert(await page.locator('#f-chrome-profile').isHidden());
        await page.locator('#f-proxy-url').fill('socks5://localhost:1080');
        await page.locator('#modal-save').click(); await closed(page);
        const { body } = writes(calls)[0];
        assert.equal(body.app_type, 'desktop');
        assert.equal(body.desktop_preset, 'web');
        assert.equal(body.url, url);
        assert.equal(body.proxy_url, 'socks5://localhost:1080');
        assert.equal(body.web_engine, 'webkitgtk');
        assert(!('chrome_config' in body));
        assert(!('exec_command' in body));
        assert(!calls.some(c => c.path.endsWith('/chrome-preview')));
        const id = body.creation_id;
        const app = apps.get(id);
        app.status = 'running';
        app.exec_command = 'generated web command';
        await page.reload(); await page.locator('#nav-apps').click();
        const row = page.locator('tr[data-app-id="' + id + '"]');
        assert.equal(await row.locator('td').nth(2).getAttribute('title'), url);
        await edit(page, id);
        assert.equal(await page.locator('#f-exec').inputValue(), url);
        assert.equal(await page.locator('#f-desktop-preset').inputValue(), 'web');
        await page.locator('#f-exec').fill('http://[::1]:8080/new');
        await page.locator('#modal-save').click();
        await page.locator('#restart-notice:not([hidden])').waitFor();
        assert.equal(writes(calls)[1].body.url, 'http://[::1]:8080/new');
    }],
    ['WebKit settings validate sites and require confirmation for scripts', async ({ page,calls }) => {
        await add(page);
        await page.locator('#f-exec').fill('https://example.org/');
        await page.locator('#web-settings-label').click();
        await page.locator('#f-web-agent').fill('TestClient/1');
        await page.locator('#f-web-limit').check();
        const origins = page.locator('#f-web-origins');
        await origins.fill('https://login.example.org/path/..');
        await page.locator('#modal-save').click();
        assert.match(await page.locator('#err-f-web-origins').textContent(), /来源/);
        assert.equal(writes(calls).length,0);
        await origins.fill('https://login.example.org');
        await page.locator('#f-web-block').check();
        await page.locator('.web-custom summary').click();
        await page.locator('#f-web-css').fill('body {color:red}');
        await page.locator('#f-web-js').fill('document.title="ok"');
        page.once('dialog', d => d.dismiss());
        await page.locator('#modal-save').click();
        assert.equal(writes(calls).length,0);
        page.once('dialog', d => d.accept());
        await page.locator('#modal-save').click();
        await closed(page);
        const {body} = writes(calls)[0];
        assert.equal(body.confirm_web_origin,'https://example.org');
        assert.deepEqual(body.web_config,{user_agent:'TestClient/1', icon:null,
            navigation_origins:['https://login.example.org'],block_ads:true,css:'body {color:red}', js:'document.title="ok"'});
        await edit(page,body.creation_id);
        await page.locator('#web-settings-label').click();
        assert.equal(await origins.inputValue(),'https://login.example.org');
        assert(await page.locator('#f-web-block').isChecked());
        await page.locator('#f-exec').fill('https://example.org:444/');
        page.once('dialog', d => d.dismiss());
        await page.locator('#modal-save').click();
        assert.equal(writes(calls).length,1);
    }],
    ['mobile web app editor preserves site settings when adding a PNG', async ({ page, calls, apps }) => {
        const web_config = { user_agent: 'TestClient/1', navigation_origins: [], block_ads: true,
            css: 'body {color:red}', js: 'document.title="ok"' };
        Object.assign(apps.get('custom'), { desktop_preset: 'web', url: 'https://example.org/', web_engine: 'webkitgtk', web_config });
        await edit(page, 'custom');
        await page.locator('#web-settings-label').click();
        assert.equal(await page.locator('#f-web-agent').inputValue(), web_config.user_agent);
        const icon = await page.evaluate(() => {
            const canvas = document.createElement('canvas');
            canvas.width = canvas.height = 128;
            canvas.getContext('2d').fillRect(0, 0, 128, 128);
            return canvas.toDataURL().split(',')[1];
        });
        await page.locator('#f-web-icon').setInputFiles({ name: 'app.png', mimeType: 'image/png', buffer: Buffer.from(icon, 'base64') });
        await page.locator('#web-icon-preview').waitFor();
        await page.setViewportSize({ width: 390, height: 820 });
        assert(await page.locator('#webkit-settings').evaluate(el => el.scrollWidth <= el.clientWidth + 1));
        await page.locator('#modal-save').click(); await closed(page);
        assert.deepEqual(writes(calls)[0].body.web_config, { ...web_config, icon });
    }],
    ['a bad icon cannot silently replace a working configuration', async ({ page,calls }) => {
        await add(page);
        await page.locator('#f-exec').fill('https://example.org');
        await page.locator('#web-settings-label').click();
        await page.locator('#f-web-icon').setInputFiles({name:'x.png',mimeType:'image/png',buffer:Buffer.from('invalid')});
        await page.locator('#err-f-web-icon').filter({hasText:'PNG'}).waitFor();
        await page.locator('#modal-save').click();
        assert.equal(writes(calls).length,0);
        await page.locator('#web-icon-remove').click();
        await page.locator('#modal-save').click();
        await closed(page);
        assert.equal(writes(calls).length,1);
    }],
    ['web, Chrome and command drafts stay separate even with a pending preview', async ({ page, state, calls }) => {
        await edit(page, 'custom');
        const preset = page.locator('#f-desktop-preset'), exec = page.locator('#f-exec');
        const command = 'custom-app https://example.org';
        await exec.fill(command);
        assert.equal(await preset.inputValue(), 'custom');
        await selectChrome(page);
        state.delay = true;
        await page.locator('#f-chrome-profile').fill('/data/old');
        await page.waitForFunction(() => window.previewOldStarted === true);
        await preset.selectOption('web', { force: true });
        assert.equal(await exec.inputValue(), '');
        await exec.fill('https://example.org/#test');
        await new Promise(resolve => setTimeout(resolve, 650));
        assert.equal(await exec.inputValue(), 'https://example.org/#test');
        await preset.selectOption('custom', { force: true });
        assert.equal(await exec.inputValue(), command);
        await preset.selectOption('web', { force: true });
        assert.equal(await exec.inputValue(), 'https://example.org/#test');
        await page.locator('#modal-save').click(); await closed(page);
        assert.equal(writes(calls)[0].body.url, 'https://example.org/#test');
    }],
    ['invalid web URLs and collapsed browser settings report errors before saving', async ({ page, calls }) => {
        await add(page);
        await page.locator('#f-desktop-preset').selectOption('web', { force: true });
        for (const value of ['', 'https://', 'https:///example.org', 'http://user:pw@host/', 'file:///a',
            'javascript:alert(1)', 'data:text/html,x', 'https://site/ --flag', 'https://site/\nexit']) {
            await page.locator('#f-exec').fill(value);
            await page.locator('#modal-save').click();
            assert.match(await page.locator('#err-f-exec').textContent(), /HTTP/);
        }
        await page.locator('#f-exec').fill('https://example.org');
        await page.locator('#web-settings-label').click();
        await page.locator('#f-web-engine').selectOption('chrome', { force: true });
        await page.locator('#f-chrome-port').fill('65536');
        await page.locator('#web-settings-label').click();
        await page.locator('#modal-save').click();
        assert(await page.locator('#err-f-chrome-port').isVisible());
        assert.equal(writes(calls).length, 0);
    }],
    ['missing WebKitGTK shows installation help and Chrome stays an explicit choice', async ({ page, calls, state }) => {
        state.webkitStatus = 'missing';
        await add(page);
        await page.locator('#f-exec').fill('https://example.org');
        await page.locator('#web-engine-warning:not([hidden])').waitFor();
        assert.match(await page.locator('#web-engine-warning').textContent(), /libwebkit2gtk-4.1-0/);
        await page.locator('#web-settings-label').click();
        await page.locator('#f-web-engine + button').click();
        await page.locator('#f-web-engine-listbox [role="option"]').nth(1).click();
        assert(await page.locator('#web-engine-warning').isHidden());
        assert(await page.locator('#f-chrome-profile').isVisible());
        assert.equal(await page.locator('#f-exec').inputValue(), 'https://example.org');
        await page.locator('#modal-save').click(); await closed(page);
        const { body } = writes(calls)[0];
        assert.equal(body.web_engine, 'chrome');
        assert.deepEqual(body.chrome_config, baseConfig());
        await edit(page, body.creation_id);
        assert.equal(await page.locator('#f-web-engine').inputValue(), 'chrome');
        await page.locator('#web-settings-label').click();
        await page.locator('#f-chrome-port').fill('invalid');
        await page.locator('#f-web-engine').selectOption('webkitgtk', { force: true });
        await page.locator('#modal-save').click(); await closed(page);
        assert.equal(writes(calls)[1].body.web_engine, 'webkitgtk');
        assert(!('chrome_config' in writes(calls)[1].body));
    }],
    ['new Chrome has automatic paths, empty optional fields and a read-only preview', async ({ page }) => {
        await add(page);
        assert.equal(await page.locator('#chrome-settings').isVisible(), false);
        assert.equal(await page.locator('#f-independent-runtime').count(), 0);
        assert.match(await page.locator('#help-independent-runtime').textContent(), /独立画面/);
        await selectChrome(page);
        assert.equal(await page.locator('#f-exec').getAttribute('readonly'), '');
        for (const id of ['f-chrome-profile', 'f-chrome-crash', 'f-chrome-port', 'f-proxy-url']) assert.equal(await page.locator(`#${id}`).inputValue(), '');
        assert.match(await page.locator('#chrome-profile-effective').textContent(), /\/apps\/[0-9a-f-]{36}\/profile$/);
        assert.equal(await page.locator('#desktop-launch-advanced').isVisible(), false);
    }],
    ['draft identity survives previews, renaming and the first save', async ({ page, calls }) => {
        await add(page); await selectChrome(page);
        const initial = await page.locator('#chrome-profile-effective').textContent();
        await page.locator('#f-name').fill('Renamed before save');
        await page.locator('#f-proxy-url').fill('socks5://localhost:1080');
        await page.waitForFunction(() => document.querySelector('#f-exec').value.includes('--proxy-server='));
        assert.equal(await page.locator('#chrome-profile-effective').textContent(), initial);
        await page.locator('#modal-save').click(); await closed(page);
        const write = writes(calls)[0];
        assert.equal(initial, `/ivnc/apps/${write.body.creation_id}/profile`);
        assert.equal(write.body.desktop_preset, 'chrome'); assert(!('exec_command' in write.body));
        assert.equal(write.body.independent_runtime, true);
        await add(page); await selectChrome(page);
        assert.notEqual(await page.locator('#chrome-profile-effective').textContent(), initial);
    }],
    ['built-in values are editable and preview follows all four fields', async ({ page }) => {
        await edit(page);
        assert.equal(await page.locator('#f-desktop-preset').isDisabled(), true);
        assert.equal(await page.locator('#f-chrome-port').inputValue(), '9222');
        await page.locator('#f-chrome-profile').fill('/data/profiles/browser a');
        await page.locator('#f-chrome-crash').fill('/data/crashes/browser a');
        await page.locator('#f-chrome-port').fill('9333');
        await page.locator('#f-proxy-url').fill('http://localhost:8080');
        await page.waitForFunction(() => document.querySelector('#f-exec').value.includes('--proxy-server=http://localhost:8080'));
        const command = await page.locator('#f-exec').inputValue();
        assert(command.includes('/data/profiles/browser a')); assert(command.includes('/data/crashes/browser a')); assert(command.includes('--remote-debugging-port=9333'));
    }],
    ['installation updates keep an open dropdown and its option nodes intact', async ({ page, state }) => {
        state.status = 'missing'; await add(page);
        await page.locator('#app-more-label').click();
        await page.waitForFunction(() => document.querySelector('#f-desktop-preset').options[1].textContent.includes('未安装'));
        await page.locator('#f-desktop-preset + button').click();
        await page.evaluate(() => { window.savedOption = document.querySelector('#f-desktop-preset-listbox').children[1]; });
        state.status = 'installed';
        await page.locator('#f-env').fill('PATH=/new/path');
        await page.waitForFunction(() => document.querySelector('#f-desktop-preset').options[1].textContent.includes('已安装'));
        assert(await page.evaluate(() => window.savedOption === document.querySelector('#f-desktop-preset-listbox').children[1]));
        assert.equal(await page.locator('#f-desktop-preset-listbox').isVisible(), true);
        await page.locator('#f-desktop-preset-listbox [role="option"]').nth(1).click();
        assert.equal(await page.locator('#f-desktop-preset').inputValue(), 'chrome');
    }],
    ['manual commands persist exactly while inactive fields do not block saving', async ({ page, calls }) => {
        await edit(page); await page.locator('#f-chrome-port').fill('invalid');
        await page.locator('#f-proxy-url').fill('invalid inactive proxy');
        await page.locator('#f-chrome-manual').check();
        assert.equal(await page.locator('#f-chrome-profile').isDisabled(), true);
        const command = "custom-chrome --my-flag\n# keep whitespace  \n";
        await page.locator('#f-exec').fill(command);
        await page.locator('#modal-save').click(); await closed(page);
        const body = writes(calls)[0].body;
        assert.equal(body.exec_command, command); assert.equal(body.chrome_config.mode, 'manual');
        await page.reload(); await page.locator('#nav-apps').click(); await edit(page);
        assert.equal(await page.locator('#f-chrome-manual').isChecked(), true);
        assert.equal(await page.locator('#f-exec').inputValue(), command);
    }],
    ['restoring generated mode confirms replacement and retains configuration', async ({ page }) => {
        await edit(page); await page.locator('#f-chrome-manual').check();
        await page.locator('#f-exec').fill('custom-browser');
        page.once('dialog', dialog => dialog.dismiss()); await page.locator('#f-chrome-manual').click();
        assert.equal(await page.locator('#f-chrome-manual').isChecked(), true);
        page.once('dialog', dialog => dialog.accept()); await page.locator('#f-chrome-manual').uncheck();
        await page.waitForFunction(() => document.querySelector('#f-exec').value.includes('--remote-debugging-port=9222'));
        assert.equal(await page.locator('#f-chrome-profile').isDisabled(), false);
        assert.equal(await page.locator('#f-exec').getAttribute('readonly'), '');
    }],
    ['invalid active port or path prevents a write', async ({ page, calls }) => {
        await add(page); await selectChrome(page);
        for (const value of ['0', '65536', '12x']) {
            await page.locator('#f-chrome-port').fill(value); await page.locator('#modal-save').click();
            assert(await page.locator('#err-f-chrome-port').textContent());
        }
        await page.locator('#f-chrome-port').fill(''); await page.locator('#f-chrome-profile').fill('/data/../other');
        await page.locator('#modal-save').click(); assert(await page.locator('#err-f-chrome-profile').textContent());
        assert.equal(writes(calls).length, 0);
    }],
    ['late previews cannot replace a newer configuration or another dialog', async ({ page, state }) => {
        await add(page); await selectChrome(page); state.delay = true;
        await page.locator('#f-chrome-profile').fill('/data/old');
        await page.waitForFunction(() => window.previewOldStarted === true);
        await page.locator('#f-chrome-profile').fill('/data/new');
        await page.waitForFunction(() => document.querySelector('#f-exec').value.includes('/data/new'));
        await page.locator('#modal-cancel').click(); await edit(page, 'custom');
        await new Promise(resolve => setTimeout(resolve, 650));
        assert.equal(await page.locator('#f-exec').inputValue(), 'custom-app --flag');
        assert.equal(await page.locator('#chrome-settings').isVisible(), false);
        assert.equal(await page.locator('#f-exec').getAttribute('readonly'), null);
    }],
    ['preview refresh alone does not mark a running Chrome as changed', async ({ page, apps }) => {
        apps.get('builtin-chrome').status = 'running';
        await edit(page); await page.locator('#modal-save').click(); await closed(page);
    }],
    ['configuration edits on a running Chrome require a restart', async ({ page, apps, calls }) => {
        apps.get('builtin-chrome').status = 'running';
        await edit(page); await page.locator('#f-chrome-port').fill('9333');
        await page.locator('#modal-save').click(); await page.locator('#restart-notice:not([hidden])').waitFor();
        assert.equal(writes(calls).filter(c => c.path.endsWith('/restart')).length, 0);
    }],
    ['a missing Chrome can be configured and saved without starting it', async ({ page, calls, state }) => {
        state.status = 'missing'; await add(page); await selectChrome(page);
        await page.locator('#modal-save').click(); await closed(page);
        assert.equal(writes(calls).length, 1);
        assert.equal(writes(calls)[0].path, '/api/apps');
    }],
    ['narrow forms keep the command and configuration inside the modal', async ({ page }) => {
        await page.setViewportSize({ width: 320, height: 740 });
        await add(page); await selectChrome(page);
        for (const lang of ['zh', 'en']) {
            if (lang === 'en') {
                await page.locator('#modal-cancel').click();
                await openSettingsActions(page, '#lang-toggle');
                await add(page); await selectChrome(page);
            }
            await page.screenshot({ path: `/tmp/ivnc-chrome-form-mobile-${lang}.png` });
            const overflow = await page.locator('#modal .modal').evaluate(node => ({
                width: node.clientWidth, scroll: node.scrollWidth,
                children: [...node.querySelectorAll('*')].filter(child => child.getBoundingClientRect().right > node.getBoundingClientRect().right + 1)
                    .map(child => ({ id: child.id, class: child.className, width: child.getBoundingClientRect().width })),
            }));
            assert(overflow.scroll <= overflow.width + 1, `${lang}: ${JSON.stringify(overflow)}`);
            const bounds = await page.evaluate(() => {
                const rect = id => document.getElementById(id).getBoundingClientRect().toJSON();
                return { checkbox: rect('f-chrome-manual'), manual: rect('chrome-manual-control'),
                    autostart: rect('autostart-control'), label: rect('label-exec'), command: rect('f-exec') };
            });
            assert(bounds.checkbox.width >= 12 && bounds.checkbox.width <= 18, `${lang}: compact checkbox width`);
            assert(bounds.checkbox.height >= 12 && bounds.checkbox.height <= 18, `${lang}: compact checkbox height`);
            assert(bounds.manual.height <= 24, `${lang}: manual label stays on one line`);
            assert(bounds.label.bottom <= Math.min(bounds.manual.top, bounds.autostart.top), `${lang}: options below the label`);
            assert(Math.max(bounds.manual.bottom, bounds.autostart.bottom) <= bounds.command.top, `${lang}: options above the command`);
        }
    }],
];

await test('Chrome desktop preset interaction', async t => {
    const work = mkdtempSync(path.join(tmpdir(), 'ivnc-chrome-ui-'));
    const server = await createServer({ configFile: false, root, cacheDir: path.join(work, 'vite'), logLevel: 'error',
        optimizeDeps: { noDiscovery: true, include: [] }, server: { host: '127.0.0.1', port: 0, hmr: false },
        plugins: [{ name: 'chrome-fixture', configureServer(s) { s.middlewares.use((req, res, next) => {
            if (req.url === '/console') { res.setHeader('Content-Type', 'text/html'); return res.end(readFileSync(path.join(root, 'console.html'))); } next();
        }); } }] });
    try {
        await server.listen(); const url = `http://127.0.0.1:${server.httpServer.address().port}/console`;
        for (const name of (process.env.BROWSERS || 'chromium,webkit').split(',')) await t.test(name, async t => {
            const browser = await engines[name].launch({ headless: true, ...(name === 'chromium' && process.env.CHROME_BIN ? { executablePath: process.env.CHROME_BIN } : {}) });
            try { for (const [title, run] of cases) await t.test(title, async () => {
                const context = await browser.newContext({ viewport: { width: 1280, height: 900 }, locale: 'zh-CN' });
                const page = await context.newPage(), calls = [], errors = [], state = { status: 'installed', delay: false };
                const apps = new Map(initialApps().map(a => [a.id, a])); context.setDefaultTimeout(7000);
                page.on('pageerror', error => errors.push(error.message));
                await page.route('**/api/**', async route => {
                    const request = route.request(), pathname = new URL(request.url()).pathname;
                    const body = request.method() === 'GET' ? null : request.postDataJSON();
                    calls.push({ path: pathname, method: request.method(), body });
                    const respond = data => route.fulfill({ json: data }).catch(() => {});
                    if (pathname === '/api/apps/installed') return respond({ apps: state.programs || [] });
                    if (pathname === '/api/apps/desktop-presets') return respond({ presets: [
                        { id: 'chrome', installation: { status: state.status } },
                        { id: 'web', installation: { status: state.webkitStatus || 'installed' } },
                    ] });
                    if (pathname === '/api/apps/chrome-preview') {
                        if (state.delay && body.chrome_config.profile_dir === '/data/old') {
                            await page.evaluate(() => { window.previewOldStarted = true; });
                            await new Promise(resolve => setTimeout(resolve, 600));
                        }
                        return respond(preview(body));
                    }
                    if (pathname.endsWith('/sharing')) return respond({ enabled: false, password_set: false });
                    if (pathname === '/api/apps') {
                        if (request.method() === 'GET') return respond({ apps: [...apps.values()], order_revision: 1 });
                        const app = { ...body, id: body.creation_id, name_revision: 0, status: 'stopped', ...(body.desktop_preset === 'chrome' && body.chrome_config.mode === 'generated' ? preview({ ...body, id: body.creation_id }) : {}) };
                        apps.set(app.id, app); return respond({ ok: true, app });
                    }
                    const id = pathname.split('/')[3];
                    if (apps.has(id) && pathname === `/api/apps/${id}`) {
                        if (request.method() === 'PUT') {
                            const app = { ...apps.get(id), ...body };
                            if (app.web_engine === 'webkitgtk') app.chrome_config = null;
                            if (app.chrome_config?.mode === 'generated') Object.assign(app, preview({ ...app, id }));
                            apps.set(id, app); return respond({ ok: true, app });
                        }
                        return respond(apps.get(id));
                    }
                    if (pathname === '/api/capabilities') return respond({ apps: [] });
                    return respond({});
                });
                await page.route('**/health', route => route.fulfill({ json: { ok: true } }));
                try { await page.goto(url); await page.locator('#nav-apps').click(); await page.locator('tr[data-app-id="builtin-chrome"]').waitFor();
                    await run({ page, calls, state, apps }); assert.deepEqual(errors, []);
                } finally { await context.close(); }
            }); } finally { await browser.close(); }
        });
    } finally { await server.close(); rmSync(work, { recursive: true, force: true }); }
});
