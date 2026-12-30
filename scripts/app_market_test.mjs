// Build web/ivnc first. All API, data-channel and app-view traffic is local.
import test from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { active, chrome, device, engines, entry, launcher, play, push, tab } from './desktop_launcher_fixture.mjs';
import { chooseCustomApp } from './custom_app_form.mjs';

const files = new URL('../market/apps/', import.meta.url);
const hostile = '<img src=x onerror="alert(1)">\n**plain text** & <script>bad()</script>';
function packages() {
    return readdirSync(files).map(id => {
        const app = JSON.parse(readFileSync(new URL(id + '/app.json', files)));
        const dir = new URL(id + '/skills/', files);
        const skills = !existsSync(dir) ? [] : readdirSync(dir).map(name => ({
            name, description: 'Guide <b>' + name + '</b>', body: hostile,
        }));
        return { ...app, source: 'official', skills, installed: [], matching: [], unavailable: null, icon: null };
    });
}

async function fixture(t, browser, { phone = false, lang = 'zh' } = {}) {
    const { page, api } = await device(t, browser, phone, { lang, apps: [] });
    const frame = page.frameLocator('#settings-frame');
    const market = frame.locator('#app-market');
    const card = id => market.locator('article[data-id="' + id + '"]');
    const apps = packages();
    const item = (id, source = 'official') => apps.find(a => a.id === id && a.source === source);
    const model = { failed: false, lists: 0, installs: [], adoptions: [] };
    const match = (pkg, app, missing = item(pkg).skills.length) => {
        api.apps.push({ app_type: 'desktop', status: 'stopped', ...app });
        item(pkg).matching.push({ id: app.id, name: app.name, missing_skills: missing });
    };
    const sources = [{ id: 'official', builtin: true, name: { zh: 'iVnc 官方', en: 'iVnc' } }];
    await page.route('**/api/market', route => {
        model.lists++;
        if (model.failed) return route.fulfill({ status: 500, json: { error: 'offline' } });
        return route.fulfill({ json: { sources, apps } });
    });
    await page.route('**/api/market/install', async route => {
        const request = route.request(), body = request.postDataJSON();
        model.installs.push(body);
        assert.equal(request.method(), 'POST');
        assert.equal(request.headers()['x-ivnc-csrf'], 'local');
        const pkg = item(body.id, body.source);
        assert(pkg && pkg.source === body.source);
        assert.deepEqual(Object.keys(body).sort(), pkg.source === 'official'
            ? ['creation_id', 'id', 'lang', 'source'] : ['creation_id', 'digest', 'id', 'lang', 'source']);
        assert.equal(body.digest, pkg.digest);
        assert.match(body.creation_id, /^[a-f0-9-]{14}4[a-f0-9-]{21}$/);
        if (model.gate) await model.gate;
        if (model.error) return route.fulfill({ status: 500, json: model.error });
        const suffix = pkg.installed.length ? ' ' + (pkg.installed.length + 1) : '';
        const app = { id: body.creation_id, name: pkg.name[body.lang] + suffix, app_type: 'desktop',
            name_revision: 0, desktop_preset: pkg.kind, url: pkg.url, status: 'stopped', data_size_human: '0 B' };
        api.apps.push(app);
        pkg.installed.push({ id: app.id, name: app.name });
        if (model.drop) return route.abort();
        return route.fulfill({ status: 201, json: { ok: true, app } });
    });
    await page.route('**/api/market/adopt', async route => {
        const request = route.request(), body = request.postDataJSON();
        model.adoptions.push(body);
        assert.equal(request.method(), 'POST');
        assert.equal(request.headers()['x-ivnc-csrf'], 'local');
        assert.deepEqual(Object.keys(body).sort(), ['app_id', 'id', 'source']);
        assert.equal(body.source, 'official');
        if (model.gate) await model.gate;
        if (model.error) return route.fulfill({ status: 409, json: model.error });
        const pkg = item(body.id);
        const found = pkg.matching.find(a => a.id === body.app_id);
        assert(found);
        pkg.matching = pkg.matching.filter(a => a !== found);
        pkg.installed.push({ id: found.id, name: found.name });
        return route.fulfill({ json: { ok: true } });
    });
    await page.route('**/api/apps/*', route => {
        const app = api.apps.find(a => route.request().url().endsWith('/' + a.id));
        return app ? route.fulfill({ json: app }) : route.fallback();
    });
    await play(page);
    await push(page);
    const add = launcher(page).locator('.launcher-add');
    await add.waitFor();
    return { page, api, frame, market, card, item, add, match, model, apps, sources };
}

const focused = locator => locator.evaluate(el => el === document.activeElement);
const closed = page => page.locator('#settings-frame').waitFor({ state: 'hidden' });
const language = (frame, lang) => frame.locator('body').evaluate((el, newValue) =>
    window.dispatchEvent(new StorageEvent('storage', { key: 'ivnc.lang', newValue })), lang);

for (const engine of ['chromium', 'webkit']) test('App market / ' + engine, async t => {
    const browser = await engines[engine].launch(engine === 'chromium' ? { executablePath: process.env.CHROME_BIN } : {});
    t.after(() => browser.close());

    for (const phone of [false, true]) await t.test('Browse, search, details, custom and focus / ' + (phone ? '390x844' : 'desktop'), async t => {
        const { page, frame, market, card, add, model } = await fixture(t, browser, { phone });
        if (phone) await add.tap();
        else await add.press('Enter');
        await card('chrome').waitFor();
        assert.equal(await frame.locator('#modal-title').innerText(), '添加应用');
        assert.equal(await market.locator('.market-card').count(), 15);
        assert(await frame.locator('.console-shell').isHidden());
        const search = market.locator('#market-search');
        assert.equal(await focused(search), !phone);
        const fits = await frame.locator('.app-modal').evaluate(el => ({
            widths: [document.documentElement, el, el.querySelector('.market-grid'), el.querySelector('.market-results')]
                .every(node => node.scrollWidth <= node.clientWidth + 1),
            columns: getComputedStyle(el.querySelector('.market-grid')).gridTemplateColumns.split(' ').length,
            buttons: [...el.querySelectorAll('button')].filter(b => b.getClientRects().length).every(b => b.offsetHeight >= 40),
        }));
        assert.deepEqual(fits, { widths: true, columns: phone ? 1 : 2, buttons: true });
        if (engine === 'chromium') {
            const file = new URL('../target/app-market-' + (phone ? 'phone' : 'desktop') + '.png', import.meta.url);
            await page.screenshot({ path: fileURLToPath(file) });
        }
        assert.equal(await card('excalidraw').locator('.market-skill-badge').count(), 0);
        assert.equal(await card('xiaohongshu').locator('.market-tile').innerText(), '小');
        const ids = () => market.locator('article').evaluateAll(rows => rows.map(r => r.dataset.id));
        await market.getByRole('button', { name: '社交', exact: true }).click();
        assert.deepEqual(await ids(), ['weibo', 'x', 'xiaohongshu', 'zhihu']);
        for (const word of ['XIAOhongshu', '小红书', 'places to visit', '生活笔记']) {
            await search.fill(word);
            assert.deepEqual(await ids(), ['xiaohongshu']);
        }
        await market.getByRole('button', { name: '生活', exact: true }).click();
        assert.deepEqual(await ids(), []);
        await search.fill('train-12306');
        assert.deepEqual(await ids(), ['train-12306']);
        await search.fill('nothing here');
        await market.getByText('没有匹配的应用').waitFor();
        await market.getByText('没有找到？自己添加网址或程序').waitFor();
        await chooseCustomApp(frame);
        assert.equal(await frame.locator('#f-app-type').inputValue(), 'desktop');
        assert(await focused(frame.locator('#f-desktop-preset + button')));
        await frame.locator('.market-back').click();
        assert.equal(await search.inputValue(), 'nothing here');
        assert.equal(await model.lists, 1);
        await search.fill('');
        await market.getByRole('button', { name: '全部', exact: true }).click();
        await card('chrome').locator('.market-info').press('Enter');
        const detail = market.locator('.market-detail');
        assert.equal(await detail.locator('pre').count(), 5);
        assert.equal(await detail.locator('pre').first().textContent(), hostile);
        assert.match(await detail.innerText(), /Guide <b>bilibili<\/b>/);
        assert.equal(await detail.locator('img, b, script').count(), 0);
        assert.equal(await detail.locator('a').getAttribute('target'), '_blank');
        assert.equal(await detail.locator('a').getAttribute('href'), 'https://www.google.com/chrome/');
        assert.match(await detail.innerText(), /iVnc 官方/);
        assert.match(await detail.innerText(), /AI 操作这个应用时会遵照以下说明，添加后可以修改/);
        const pane = market.locator('.market-results');
        assert.equal(await pane.evaluate(el => el.tabIndex), 0);
        await pane.press('PageDown');
        await page.waitForFunction(() => document.querySelector('#settings-frame').contentDocument
            .querySelector('.market-results').scrollTop > 0);
        await language(frame, 'en');
        assert.equal(await frame.locator('#modal-title').innerText(), 'Add an app');
        assert.match(await detail.innerText(), /Maintained by · iVnc/);
        await frame.locator('.market-back').press('Enter');
        assert(await focused(card('chrome').locator('.market-info')));
        assert.equal(await card('xiaohongshu').locator('.market-name').innerText(), 'Xiaohongshu');
        await language(frame, 'zh');
        assert(await focused(card('chrome').locator('.market-info')));
        await page.keyboard.press('Escape');
        await closed(page);
        assert(await focused(add));
    });

    for (const phone of [false, true]) await t.test('Community sources, preview, errors, updates and removal / ' + (phone ? 'phone' : 'desktop'), async t => {
        const { page, frame, market, add, apps, sources, item, model } = await fixture(t, browser, { phone });
        const address = 'https://github.com/a/market/tree/' + 'branch'.repeat(20);
        const source = { id: 'friends', name: { zh: '朋友的 <b>应用</b>', en: 'Friends <b>apps</b>' },
            url: address, checked_at: 1700000000, error: null, builtin: false };
        const copy = { id: 'installed-1', name: 'My account', updates: [], changes: [] };
        const pkg = { ...item('github'), source: 'friends', digest: 'a'.repeat(64), installed: [copy],
            skills: [{ name: 'guide', description: 'Tips', body: hostile }] };
        const preview = { token: 'preview-token', source: { id: source.id, name: source.name }, skipped: 2,
            apps: [{ name: pkg.name, summary: { zh: hostile, en: hostile }, url: pkg.url, kind: pkg.kind, skills: ['guide'] }] };
        const requests = [];
        let error, release;
        const gate = new Promise(resolve => { release = resolve; });
        await page.route(/\/api\/market\/(sources.*|update)$/, async route => {
            const req = route.request(), path = new URL(req.url()).pathname.slice('/api/market/'.length);
            const body = req.method() === 'DELETE' ? undefined : req.postDataJSON();
            requests.push([path, body]);
            assert.equal(req.headers()['x-ivnc-csrf'], 'local');
            if (path === 'sources/refresh' && !body.id) {
                await gate;
                return route.fulfill({ json: { checked: 0 } });
            }
            if (error) return route.fulfill({ status: 400, json: { code: error, error: 'Error' } });
            if (path === 'sources/preview') return route.fulfill({ json: preview });
            if (path === 'sources') {
                assert.deepEqual(body, { token: preview.token });
                sources.push(source);
                apps.push(pkg);
            } else if (path === 'sources/refresh') {
                assert.deepEqual(body, { id: 'friends' });
                copy.updates = ['guide', 'extra', 'old'];
                copy.changes = [
                    { name: 'guide', installed: 'Old ' + hostile, new: 'New ' + hostile },
                    { name: 'extra', installed: null, new: 'Added' },
                    { name: 'old', installed: 'Retired', new: null },
                ];
            } else if (path === 'update') {
                assert.deepEqual(body, { source: 'friends', id: 'github', app_id: copy.id, digest: pkg.digest });
                copy.updates = [];
            } else {
                assert.equal(path, 'sources/friends');
                assert.equal(req.method(), 'DELETE');
                apps.pop();
                sources.pop();
            }
            return route.fulfill({ json: { ok: true, checked: 1 } });
        });
        const back = frame.locator('.market-back');
        const manage = market.locator('#market-sources');
        const panel = market.locator('.market-sources');
        const row = panel.locator('.market-source[data-source="friends"]');
        const input = panel.getByRole('textbox');
        const check = panel.locator('.market-check');
        const detail = market.locator('article[data-id="github"][data-source="friends"]');
        const fits = () => market.evaluate(el => [...el.querySelectorAll('.market-results, .market-actions, .market-source, .market-detail, .market-preview')]
            .every(node => node.scrollWidth <= node.clientWidth + 1));
        try {
            await add.click();
            await market.locator('.market-card').first().waitFor();
            await manage.click();
            await panel.getByText('15 个应用').waitFor();
            assert.deepEqual(requests[0], ['sources/refresh', {}]);
        } finally { release(); }
        assert.equal(await frame.locator('#modal-title').innerText(), '来源');
        assert.equal(await panel.locator('.market-remove').count(), 0);
        assert.equal(await panel.locator('.market-examples').innerText(), '支持 GitHub、GitLab 仓库地址或 .tar.gz、.tgz 压缩包直链。');
        assert(await check.isDisabled());
        await input.fill(address);
        for (const [code, text, english] of [
            ['market_unreachable', /无法连接/], ['market_missing_json', /找不到 market.json/],
            ['market_gitee', 'Gitee 只允许登录后下载压缩包。请改用 GitHub、GitLab 或可直接下载的 .tar.gz 地址。',
                'Gitee only lets signed-in people download archives. Use GitHub, GitLab or a direct .tar.gz address.'],
            ['market_not_archive', '这个地址返回的是网页，不是压缩包。', 'This address returned a web page, not an archive.'],
            ['market_too_large', /来源过大/], ['market_id_taken', /ID 已被占用/],
        ]) {
            error = code;
            await check.click();
            await panel.getByRole('alert').getByText(text, { exact: true }).waitFor();
            assert.equal(await panel.locator('.market-confirm-add').count(), 0);
            if (english) {
                await language(frame, 'en');
                assert.equal(await panel.getByRole('alert').innerText(), english);
                await language(frame, 'zh');
            }
        }
        await language(frame, 'en');
        assert.equal(await frame.locator('#modal-title').innerText(), 'Sources');
        assert.equal(await panel.locator('.market-examples').innerText(), 'Use a GitHub or GitLab repository, or a direct link to a .tar.gz or .tgz archive.');
        assert.match(await panel.getByRole('alert').innerText(), /ID is already in use/);
        assert.equal(await input.inputValue(), address);
        error = null;
        await input.press('Enter');
        const review = panel.locator('.market-preview');
        await review.getByText(/Skipped 2 invalid apps/).waitFor();
        assert.match(await review.innerText(), /Friends <b>apps<\/b>/);
        assert.match(await review.innerText(), /AI skills · guide/);
        assert.match(await review.innerText(), /Only add sources you trust/);
        assert.equal(await review.locator('img, b, script, a').count(), 0);
        assert.deepEqual(requests.at(-1), ['sources/preview', { url: address }]);
        assert.equal(model.lists, 1);
        await input.fill(address + '2');
        assert.equal(await review.count(), 0);
        await input.fill(address);
        await check.click();
        await review.waitFor();
        await language(frame, 'zh');
        await review.getByText('社区来源由第三方维护，其中的 AI 技能会影响 AI 如何操作应用。请只添加你信任的来源。').waitFor();
        assert(await fits());
        if (engine === 'chromium') {
            const file = new URL('../target/market-sources-' + (phone ? 'phone' : 'desktop') + '.png', import.meta.url);
            await page.screenshot({ path: fileURLToPath(file) });
        }
        await review.getByRole('button', { name: '添加这个来源' }).click();
        await row.getByText(/上次检查/).waitFor();
        assert.equal(await row.locator('.market-url').innerText(), address);
        assert.match(await row.innerText(), /1 个应用/);
        assert(await fits());
        error = 'market_unreachable';
        await row.getByRole('button', { name: '更新' }).click();
        await row.getByRole('alert').getByText(/无法连接/).waitFor();
        error = null;
        await row.getByRole('button', { name: '更新' }).click();
        await row.getByText(/上次检查/).waitFor();
        await back.click();
        assert(await focused(manage));
        await detail.getByText('技能有更新').waitFor();
        assert.equal(await detail.locator('.market-source-name').innerText(), source.name.zh);
        assert.equal(await market.locator('[data-source="official"] .market-source-name').count(), 0);
        assert.equal(await market.locator('article[data-id="github"]').count(), 2);
        await detail.locator('.market-info').click();
        const changes = detail.locator('.market-updates');
        assert.deepEqual(await changes.locator('pre').allTextContents(),
            ['Old ' + hostile, 'New ' + hostile, '尚未安装', 'Added', 'Retired', '此技能将被移除']);
        assert.equal(await detail.locator('b, script, img').count(), 0);
        assert(await fits());
        await language(frame, 'en');
        await changes.getByText('Installed text').first().waitFor();
        await changes.getByRole('button', { name: 'Update skills' }).click();
        await changes.getByText(/Skills updated/).waitFor();
        await back.click();
        assert(await focused(detail.locator('.market-info')));
        assert.equal(await detail.locator('.market-update-badge').count(), 0);
        await manage.click();
        await row.getByRole('button', { name: 'Remove' }).click();
        await row.getByText(/Installed apps, their data and skills will stay/).waitFor();
        await row.getByRole('button', { name: 'Cancel' }).click();
        assert.equal(requests.at(-1)[0], 'update');
        await language(frame, 'zh');
        await row.getByRole('button', { name: '移除' }).click();
        await row.getByText(/已安装的应用、数据和技能都会保留/).waitFor();
        await row.getByRole('button', { name: '确认移除' }).click();
        await row.waitFor({ state: 'detached' });
        await back.click();
        assert.equal(await detail.count(), 0);
        assert.equal(await market.locator('.market-card').count(), 15);
        assert.equal(model.installs.length, 0);
    });

    await t.test('A delayed automatic check keeps cached packages usable and reports a failed refresh', async t => {
        const { page, frame, market, add, apps, sources, item, model } = await fixture(t, browser, { lang: 'en' });
        const source = { id: 'books', name: { zh: '书架', en: 'Library' }, url: 'https://example.org/catalog.tgz',
            builtin: false, checked_at: 1, error: null };
        sources.push(source);
        apps.push({ ...item('github'), source: 'books', digest: 'b'.repeat(64), name: { zh: '阅读', en: 'Reader' }, installed: [] });
        let release;
        const gate = new Promise(resolve => { release = resolve; });
        await page.route('**/api/market/sources/refresh', async route => {
            assert.deepEqual(route.request().postDataJSON(), {});
            await gate;
            source.error = 'Invalid source archive';
            source.error_code = 'market_invalid';
            return route.fulfill({ json: { checked: 1 } });
        });
        const card = market.locator('article[data-source="books"]');
        try {
            await add.click();
            await card.getByText('Reader').waitFor();
            assert(await card.locator('.market-install').isEnabled());
            await market.getByRole('button', { name: 'Sources', exact: true }).click();
            await market.getByRole('textbox').fill('https://example.org/draft.tgz');
        } finally { release(); }
        await market.getByText(/Invalid source format/).waitFor();
        assert.equal(await market.getByRole('textbox').inputValue(), 'https://example.org/draft.tgz');
        assert.equal(model.lists, 2);
        await frame.locator('.market-back').click();
        await card.locator('.market-install').click();
        await closed(page);
        assert.equal(model.installs.length, 1);
        assert.equal(model.installs[0].source, 'books');
        assert.equal(model.installs[0].id, 'github');
        assert.equal(model.installs[0].digest, 'b'.repeat(64));
    });

    await t.test('A changed community package stays open for review after install, adopt and update', async t => {
        const { page, frame, market, add, apps, sources, item, model } = await fixture(t, browser);
        sources.push({ id: 'friends', name: { zh: '朋友', en: 'Friends' }, builtin: false });
        const copy = { id: 'installed', name: 'Work', updates: ['guide'] };
        const match = { id: 'mine', name: 'Personal', missing_skills: 1 };
        const pkg = { ...item('github'), source: 'friends', installed: [copy], matching: [match] };
        function replace(version) {
            pkg.digest = version.repeat(64);
            pkg.skills = [{ name: 'guide', description: 'Guide', body: 'Instructions ' + version }];
            copy.changes = [{ name: 'guide', installed: 'Old', new: pkg.skills[0].body }];
        }
        replace('a');
        apps.push(pkg);
        let release;
        const gate = new Promise(resolve => { release = resolve; });
        await page.route('**/api/market/sources/refresh', async route => {
            await gate;
            replace('b');
            await route.fulfill({ json: { checked: 1 } });
        });
        const writes = [];
        await page.route(/\/api\/market\/(install|adopt|update)$/, route => {
            const request = route.request();
            writes.push({ path: request.url().split('/').at(-1), body: request.postDataJSON() });
            assert.equal(request.headers()['x-ivnc-csrf'], 'local');
            if (writes.length === 4) return route.fulfill({ json: { ok: true } });
            replace(['b', 'c', 'd'][writes.length - 1]);
            return route.fulfill({ status: 409, json: { error: 'changed', code: 'market_changed' } });
        });
        const app = market.locator('article[data-source="friends"][data-id="github"]');
        const detail = market.locator('.market-detail[data-source="friends"][data-id="github"]');
        const instructions = detail.locator(':scope > .market-skill pre');
        let refreshed;
        try {
            await add.click();
            await app.locator('.market-info').click();
            assert.equal(await instructions.textContent(), 'Instructions a');
            refreshed = page.waitForResponse('**/api/market');
        } finally { release(); }
        await refreshed;
        assert.equal(await instructions.textContent(), 'Instructions a');
        for (const [index, action] of ['install', 'adopt', 'update'].entries()) {
            const before = model.lists;
            if (index === 1) await language(frame, 'en');
            await detail.locator('.market-' + action).click();
            await detail.getByRole('alert').getByText(index === 0
                ? '这个应用刚刚有更新，请重新查看后再继续。'
                : 'This app was just updated. Review it again before you continue.', { exact: true }).waitFor();
            assert.equal(await instructions.textContent(), 'Instructions ' + 'bcd'[index]);
            assert.equal(model.lists, before + 1);
            assert.equal(writes.length, index + 1);
            const { path, body } = writes[index];
            assert.equal(path, action);
            assert.equal(body.source, 'friends');
            assert.equal(body.id, 'github');
            assert.equal(body.digest, 'abc'[index].repeat(64));
            if (action === 'install') assert(body.creation_id);
            else assert.equal(body.app_id, action === 'adopt' ? match.id : copy.id);
        }
        await detail.locator('.market-update').click();
        await detail.getByText(/Skills updated/).waitFor();
        assert.equal(writes.length, 4);
        assert.equal(writes.at(-1).body.digest, pkg.digest);
        assert.equal(await detail.getByRole('alert').count(), 0);
    });

    await t.test('Built-in Chrome on a phone opens the existing app and adds skills only on request', async t => {
        const { page, api, frame, card, add, match, model } = await fixture(t, browser, { phone: true });
        match('chrome', chrome);
        await add.tap();
        const app = card('chrome');
        await app.getByText('已添加', { exact: true }).waitFor();
        const adopt = app.locator('.market-adopt');
        assert.equal(await adopt.innerText(), '补上 AI 技能');
        assert.equal(await app.locator('.market-match-name').innerText(), '5 个技能');
        assert.equal(await app.locator('.market-install').count(), 0);
        assert.deepEqual(model.adoptions, []);
        await app.getByRole('button', { name: '打开' }).tap();
        await closed(page);
        await push(page, [tab(chrome)], [], 2);
        await active(page, chrome.id).waitFor();
        assert.deepEqual(api.starts, [chrome.id]);
        assert.deepEqual(model.adoptions, []);

        await page.locator('.toolbar-open-app').tap();
        await add.tap();
        model.error = { code: 'skill_limit', error: 'Limit' };
        await adopt.tap();
        await app.getByRole('alert').getByText('一个应用最多可以添加 20 个技能。').waitFor();
        assert(await adopt.isEnabled());
        await language(frame, 'en');
        assert.equal(await adopt.innerText(), 'Add AI skills');
        assert.equal(await app.locator('.market-match-name').innerText(), '5 skills');
        assert.match(await app.getByRole('alert').innerText(), /up to 20 skills/);
        assert(await app.evaluate(el => el.scrollWidth <= el.clientWidth + 1 &&
            el.querySelector('.market-adopt').offsetHeight >= 40));
        model.error = null;
        let release;
        model.gate = new Promise(resolve => { release = resolve; });
        try {
            await adopt.tap();
            await app.getByText('Adding…').waitFor();
            assert(await adopt.isDisabled());
            assert(await app.locator('.market-open').isDisabled());
        } finally { release(); }
        await app.getByRole('status').getByText('AI skills added').waitFor();
        await language(frame, 'zh');
        await app.getByText('已补上', { exact: true }).waitFor();
        assert.equal(await adopt.count(), 0);
        assert.deepEqual(model.adoptions, Array(2).fill({ source: 'official', id: 'chrome', app_id: 'builtin-chrome' }));
        assert.deepEqual(model.installs, []);
        assert.deepEqual(api.starts, [chrome.id]);
        assert.equal(api.apps.length, 1);
        await frame.locator('#modal-close').tap();
        await closed(page);
        await page.locator('.toolbar-open-app').tap();
        await add.tap();
        await app.getByText('已添加', { exact: true }).waitFor();
        assert.equal(await adopt.count(), 0);
    });

    await t.test('Details let each matching app opt in separately above Add another', async t => {
        const { frame, card, add, match, api, model } = await fixture(t, browser, { lang: 'en', phone: true });
        match('xiaohongshu', { id: 'one', name: 'Personal' });
        match('xiaohongshu', { id: 'two', name: 'Work <b>account</b>' });
        match('github', { id: 'mine', name: 'Own skills' }, 0);
        await add.click();
        await card('github').getByText('Added', { exact: true }).waitFor();
        assert.equal(await card('github').locator('.market-adopt, .market-install').count(), 0);
        const app = card('xiaohongshu');
        await app.locator('.market-info').click();
        const rows = app.locator('.market-match');
        assert.deepEqual(await rows.locator('.market-match-name').allTextContents(), ['Personal', 'Work <b>account</b>']);
        assert.equal(await rows.locator('b').count(), 0);
        assert.equal(await rows.getByRole('button', { name: 'Add AI skills' }).count(), 2);
        assert(await app.evaluate(el => el.scrollWidth <= el.clientWidth + 1 &&
            [...el.querySelectorAll('.market-match')].every(row =>
                row.getBoundingClientRect().bottom <= el.querySelector('.market-another').getBoundingClientRect().top)));
        assert.deepEqual(model.adoptions, []);
        await rows.last().getByRole('button', { name: 'Add AI skills' }).click();
        await rows.last().getByText('AI skills added').waitFor();
        assert.deepEqual(model.adoptions, [{ source: 'official', id: 'xiaohongshu', app_id: 'two' }]);
        assert(await rows.first().locator('.market-adopt').isEnabled());
        await language(frame, 'zh');
        await rows.first().getByText('补上 AI 技能').click();
        await rows.first().getByText('已补上').waitFor();
        assert.equal(model.adoptions[1].app_id, 'one');
        await app.getByRole('button', { name: '再添加一个' }).waitFor();
        await frame.locator('.market-back').click();
        await app.getByText('已补上').waitFor();
        assert.deepEqual(model.installs, []);
        assert.deepEqual(api.starts, []);
    });

    await t.test('Add once, show progress, start and bring the new tab forward', async t => {
        const { page, api, card, add, model } = await fixture(t, browser);
        await add.click();
        let release;
        model.gate = new Promise(resolve => { release = resolve; });
        const install = card('xiaohongshu').locator('.market-install');
        try {
            await install.dblclick();
            await card('xiaohongshu').getByText('正在添加…').waitFor();
            assert(await install.isDisabled());
            assert.deepEqual(api.starts, []);
        } finally { release(); }
        await closed(page);
        const [app] = api.apps;
        await entry(page, app.id).getByText('正在启动…').waitFor();
        assert.equal(model.installs.length, 1);
        assert.equal(model.installs[0].lang, 'zh');
        assert.deepEqual(api.starts, [app.id]);
        await push(page, [tab(app)], [], 2);
        await active(page, app.id).waitFor();
        assert.deepEqual(api.views, [app.id]);
    });

    await t.test('A rejected package stays in the card, a failed start appears on the launcher', async t => {
        const { page, api, frame, card, add, model } = await fixture(t, browser, { lang: 'en' });
        model.error = { error: 'No space left' };
        await add.click();
        const install = card('github').locator('.market-install');
        await install.click();
        await card('github').getByRole('alert').getByText('No space left').waitFor();
        assert(await install.isEnabled());
        assert.deepEqual(api.starts, []);
        model.error = null;
        api.start = route => route.fulfill({ status: 500, json: { code: 'app_start_failed', params: { detail: 'no display' } } });
        await install.click();
        await closed(page);
        assert(await frame.locator('#modal').isHidden());
        await launcher(page).getByRole('alert').getByText(/no display/).waitFor();
        assert.equal(api.apps.length, 1);
        assert.deepEqual(api.starts, [api.apps[0].id]);
    });

    await t.test('Open an installed app and add a second copy from the + popup', async t => {
        const { page, api, card, item, add, model } = await fixture(t, browser);
        const first = { id: 'old-app', name: '改过名', app_type: 'desktop', status: 'stopped' };
        api.apps.push(first);
        item('xiaohongshu').installed.push({ id: first.id, name: first.name });
        await add.click();
        const app = card('xiaohongshu');
        await app.getByText('已添加').waitFor();
        await app.getByRole('button', { name: '打开' }).click();
        await closed(page);
        await entry(page, first.id).waitFor();
        await push(page, [tab(first)], [], 2);
        await active(page, first.id).waitFor();
        assert.deepEqual(model.installs, []);
        await page.locator('.toolbar-open-app').click();
        await add.click();
        await app.locator('.market-tile').click();
        await app.getByText('数据和登录状态各自独立，可用于第二个账号。').waitFor();
        await app.getByRole('button', { name: '再添加一个' }).click();
        await closed(page);
        const second = api.apps[1];
        assert.equal(second.name, '小红书 2');
        await push(page, [tab(first), tab(second)], [], 3);
        await active(page, second.id).waitFor();
        await page.locator('.toolbar-open-app').click();
        await add.click();
        await app.getByRole('button', { name: '打开' }).click();
        await closed(page);
        await active(page, first.id).waitFor();
        assert.deepEqual(api.starts, [first.id, second.id]);
        assert.equal(model.installs.length, 1);
    });

    await t.test('Failed start from the + popup keeps the original stream and reveals the reason', async t => {
        const { page, api, card, add } = await fixture(t, browser, { lang: 'en' });
        await add.click();
        await card('github').locator('.market-install').click();
        await closed(page);
        const [first] = api.apps;
        await push(page, [tab(first)], [], 2);
        await active(page, first.id).waitFor();
        await page.locator('.toolbar-open-app').click();
        await add.click();
        api.start = route => route.fulfill({ status: 500, json: { error: 'Cannot open display' } });
        await card('chrome').locator('.market-install').click();
        await closed(page);
        const failed = api.apps[1];
        await launcher(page).locator(`[data-app-id="${failed.id}"] [role="alert"]`).getByText('Cannot open display').waitFor();
        assert(await active(page, first.id).isVisible());
        assert.deepEqual(api.starts, [first.id, failed.id]);
    });

    await t.test('Failed list offers custom and retry, missing engines disable Add, × returns focus', async t => {
        const { page, frame, market, card, item, add, model } = await fixture(t, browser, { lang: 'en' });
        model.failed = true;
        await add.press('Enter');
        await market.getByText('Could not load the app market.').waitFor();
        await chooseCustomApp(frame);
        await frame.locator('.market-back').click();
        item('chrome').unavailable = 'chrome_missing';
        item('github').unavailable = 'web_engine_missing';
        model.failed = false;
        await market.getByRole('button', { name: 'Retry' }).click();
        await card('chrome').getByText('Requires Chrome', { exact: true }).waitFor();
        await card('github').getByText('Requires Chrome or WebKitGTK').waitFor();
        assert(await card('github').locator('.market-install').isDisabled());
        assert(await card('chrome').locator('.market-install').isDisabled());
        assert.equal(model.lists, 2);
        await frame.locator('#modal-close').click();
        await closed(page);
        assert(await focused(add));
    });

    await t.test('Settings only installs, reconciles a lost reply and reveals the row', async t => {
        const { page, api, frame, card, model } = await fixture(t, browser, { lang: 'en' });
        await page.locator('#console-btn').click();
        await frame.locator('#nav-apps').click();
        const add = frame.locator('#add-app-btn');
        await add.press('Enter');
        await card('github').waitFor();
        await page.keyboard.press('Escape');
        assert(await focused(add));
        model.drop = true;
        await add.click();
        await card('github').locator('.market-install').click();
        await frame.locator('#modal').waitFor({ state: 'hidden' });
        await frame.locator('#app-list tr').getByText('GitHub', { exact: true }).waitFor();
        assert.equal(model.installs.length, 1);
        assert.equal(model.installs[0].lang, 'en');
        assert.deepEqual(api.starts, []);
        await add.click();
        await card('github').getByText('Added').waitFor();
        assert.equal(await card('github').locator('button.market-open').count(), 0);
        await card('github').locator('.market-info').click();
        await card('github').getByRole('button', { name: 'Add another' }).waitFor();
    });
});
