import assert from 'node:assert/strict';

export function memoryEntries() {
    return [
        { id: 'one', updated: 1, name: '土豆姐', value: '@poteto', app_name: 'X' },
        { id: 'two', updated: 2, name: '我的店', value: 'Blue Bird', previous: 'Blue', app_name: 'Shop' },
        { name: '主店', error: 'memory_limit' },
        { name: '<img src=x>' + 'a'.repeat(25), error: 'memory_io' },
        { id: 'habit', updated: 3, name: '', value: '搜视频我只看最近一年的', app_name: 'Video' },
        { value: 'I like short replies', error: 'habit_limit' },
    ];
}

export function memoryOffer() {
    return { id: 'suggestion', app: 'video', app_name: '哔哩哔哩', name: '何同学', value: '老师好我叫何同学' };
}

export async function checkOffer(page, offer, en) {
    const row = page.locator('.chat-memory:has(.chat-save)');
    await row.waitFor();
    assert.equal(await row.locator('span:first-child').textContent(), en
        ? `Remember this? 何同学 = ${offer.value} (哔哩哔哩)` : `要记住吗？何同学 = ${offer.value}（哔哩哔哩）`);
    assert.equal(await row.locator('small').textContent(), en ? 'The AI saw this on screen. Please check it.' : 'AI 在屏幕上看到的，请核对');
    assert.equal(await row.locator('img').count(), 0);
    assert(await row.evaluate(el => el.scrollWidth <= el.clientWidth + 1 && el.parentNode.getAttribute('role') === 'log'));
}

export async function saveOffer(page, task, offer, entries, en) {
    const requests = [];
    const errors = [
        ['memory_limit', en ? '50 memories' : '50 条记忆'],
        ['app_not_found', en ? 'app was deleted' : '应用已删除'],
        ['memory_missing', en ? 'no longer available' : '建议已失效'],
        ['memory_io', en ? 'Save failed' : '保存失败'],
    ];
    let release;
    const gate = new Promise(resolve => { release = resolve; });
    await page.route(`**/api/agent/tasks/${task}/memories/${offer.id}/save`, async route => {
        const req = route.request();
        requests.push([req.method(), req.postData(), req.headers()['x-ivnc-csrf']]);
        const code = errors[requests.length - 1]?.[0];
        if (code) return route.fulfill({ status: 409, json: { code } });
        await gate;
        const memory = { ...offer, id: 'accepted', updated: 10 };
        entries.push(memory);
        offer.accepted = memory.id;
        return route.fulfill({ json: { ok: true, memory } });
    });
    const button = page.getByRole('button', { name: en ? 'Remember' : '记住', exact: true });
    for (const [, text] of errors) {
        await button.click();
        await page.locator('.chat-memory:has(.chat-save) .chat-bad', { hasText: text }).waitFor();
        assert(await button.isEnabled());
        assert(await button.evaluate(el => el.parentNode.scrollWidth <= el.parentNode.clientWidth + 1));
    }
    await button.focus();
    await page.keyboard.press('Enter');
    await page.locator('.chat-save:disabled').waitFor();
    release();
    const saved = page.locator('.chat-memory', { hasText: en ? 'Remembered: 何同学' : '已记住：何同学' });
    await saved.locator('.chat-undo').waitFor();
    assert.equal(await page.locator('.chat-save,.chat-memory small').count(), 0);
    assert.equal(requests.length, errors.length + 1);
    assert(requests.every(([method, body]) => method === 'POST' && body === null));
    if (new URL(page.url()).pathname === '/ai') assert(requests.every(([, , csrf]) => csrf === 'test-token'));
}

export async function checkMemoryLines(page, en) {
    const rows = page.locator('.chat-memory');
    await rows.nth(5).waitFor();
    const unsafe = memoryEntries()[3].name;
    assert.deepEqual(await rows.locator('span:first-child').allTextContents(), en ? [
        'Remembered: 土豆姐 = @poteto (X)', 'Updated: 我的店 = Blue Bird (Shop), previously Blue',
        'Couldn’t remember “主店”: this app already has 50 memories', `Couldn’t remember “${unsafe}”: save failed`,
        'Noted your habit: “搜视频我只看最近一年的”', 'Couldn’t remember “I like short replies”: this app already has 20 habits',
    ] : [
        '已记住：土豆姐 = @poteto（X）', '已更新：我的店 = Blue Bird（Shop），原来是 Blue',
        '没能记住“主店”：这个应用已有 50 条记忆', `没能记住“${unsafe}”：保存失败`,
        '已记下你的习惯：“搜视频我只看最近一年的”', '没能记住“I like short replies”：这个应用已有 20 条习惯',
    ]);
    assert.equal(await rows.locator('img').count(), 0);
    assert.equal(await rows.locator('button').count(), 3);
    assert(await rows.evaluateAll(nodes => nodes.every(el => el.scrollWidth <= el.clientWidth + 1)));
    assert.equal(await page.locator('.chat-memories').getAttribute('role'), 'log');
}

export async function checkUndo(page, task, entries, en) {
    const requests = [];
    let release;
    const gate = new Promise(resolve => { release = resolve; });
    await page.route('**/api/agent/tasks/*/memories/*/undo', async route => {
        const req = route.request();
        requests.push([req.method(), new URL(req.url()).pathname, req.headers()['x-ivnc-csrf']]);
        if (req.url().includes('/two/')) return route.fulfill({ status: 409, json: { code: 'memory_changed' } });
        await gate;
        entries.find(m => m.id && req.url().endsWith('/' + m.id + '/undo')).undone = true;
        return route.fulfill({ json: { ok: true } });
    });
    const buttons = page.getByRole('button', { name: en ? 'Undo' : '撤销', exact: true });
    await buttons.first().focus();
    await page.keyboard.press('Enter');
    await page.locator('.chat-memory:first-child button:disabled').waitFor();
    release();
    await page.locator('.chat-memory:first-child', { hasText: en ? 'Undone: 土豆姐' : '已撤销：土豆姐' }).waitFor();
    const habit = page.locator('.chat-memory', { hasText: '搜视频我只看最近一年的' });
    await habit.getByRole('button', { name: en ? 'Undo' : '撤销' }).click();
    await habit.getByText(en ? 'Undone: 搜视频我只看最近一年的' : '已撤销：搜视频我只看最近一年的').waitFor();
    assert.equal(await habit.locator('button').count(), 0);
    await buttons.click();
    await page.locator('.chat-memory:nth-child(2) .chat-bad', { hasText: en ? 'edited or deleted' : '修改或删除' }).waitFor();
    assert.deepEqual(requests.map(([method, url]) => [method, url]), ['one', 'habit', 'two'].map(id =>
        ['POST', `/api/agent/tasks/${task}/memories/${id}/undo`]));
    if (new URL(page.url()).pathname === '/ai') assert(requests.every(([, , csrf]) => csrf === 'test-token'));
}
