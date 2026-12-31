import assert from 'node:assert/strict';

export function memoryEntries() {
    return [
        { id: 'one', updated: 1, name: '土豆姐', value: '@poteto', app_name: 'X' },
        { id: 'two', updated: 2, name: '我的店', value: 'Blue Bird', previous: 'Blue', app_name: 'Shop' },
        { name: '主店', error: 'memory_limit' },
        { name: '<img src=x>' + 'a'.repeat(25), error: 'memory_io' },
    ];
}

export async function checkMemoryLines(page, en) {
    const rows = page.locator('.chat-memory');
    await rows.nth(3).waitFor();
    const unsafe = memoryEntries()[3].name;
    assert.deepEqual(await rows.locator('span:first-child').allTextContents(), en ? [
        'Remembered: 土豆姐 = @poteto (X)', 'Updated: 我的店 = Blue Bird (Shop), previously Blue',
        'Couldn’t remember “主店”: this app already has 50 memories', `Couldn’t remember “${unsafe}”: save failed`,
    ] : [
        '已记住：土豆姐 = @poteto（X）', '已更新：我的店 = Blue Bird（Shop），原来是 Blue',
        '没能记住“主店”：这个应用已有 50 条记忆', `没能记住“${unsafe}”：保存失败`,
    ]);
    assert.equal(await rows.locator('img').count(), 0);
    assert.equal(await rows.locator('button').count(), 2);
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
        entries[0].undone = true;
        return route.fulfill({ json: { ok: true } });
    });
    const buttons = page.getByRole('button', { name: en ? 'Undo' : '撤销', exact: true });
    await buttons.first().focus();
    await page.keyboard.press('Enter');
    await page.locator('.chat-memory:first-child button:disabled').waitFor();
    release();
    await page.locator('.chat-memory:first-child', { hasText: en ? 'Undone: 土豆姐' : '已撤销：土豆姐' }).waitFor();
    await buttons.click();
    await page.locator('.chat-memory:nth-child(2) .chat-bad', { hasText: en ? 'edited or deleted' : '修改或删除' }).waitFor();
    assert.deepEqual(requests.map(([method, url]) => [method, url]), ['one', 'two'].map(id =>
        ['POST', `/api/agent/tasks/${task}/memories/${id}/undo`]));
    if (new URL(page.url()).pathname === '/ai') assert(requests.every(([, , csrf]) => csrf === 'test-token'));
}
