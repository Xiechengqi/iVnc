import assert from 'node:assert/strict';

const cases = [
    ['auth', true, 'Key、权限或接口地址不对，请在设置里检查，改好后点“继续”。',
        'The key, its permissions or the base URL is wrong. Check them in Settings, save your changes, then select Resume.'],
    ['not_found', true, '接口地址或模型名不存在，请在设置里检查，改好后点“继续”。',
        'The base URL or model name was not found. Check both in Settings, save your changes, then select Resume.'],
    ['rejected', true, '模型服务拒绝了请求，可能是模型不能看图或模型名不对。请在设置里点“测试模型”查看原因。',
        'The model service rejected the request. The model may not support images or its name may be wrong. Select Test model in Settings to find out why.'],
    ...['config', 'protocol'].map(kind => [kind, true, '接口地址或 API 格式可能不对，请在设置里检查，改好后点“继续”。',
        'The base URL or API format may be incorrect. Check both in Settings, save your changes, then select Resume.']),
    ['connect', true, '连不上模型服务。请检查网络和接口地址，然后点“继续”。',
        'Could not connect to the model service. Check your network and base URL, then select Resume.'],
    ['rate_limited', true, '请求太多或额度用完了。稍后点“继续”，或检查账户额度。',
        'Too many requests or no quota left. Select Resume later or check your account quota.'],
    ['server', false, '模型服务暂时出错，稍后点“继续”再试。',
        'The model service has a temporary problem. Select Resume to try again later.'],
    ['timeout', false, '模型服务太久没有回复，稍后点“继续”再试。',
        'The model took too long to reply. Select Resume to try again later.'],
    ['interrupted', false, '模型的回复中途断开，稍后点“继续”再试。',
        'The model’s reply was cut off. Select Resume to try again later.'],
    ['app_closed', false, '应用被关闭了。点“继续”，AI 会在需要时尝试重新打开应用。',
        'The app was closed. Select Resume and the AI will try to reopen it if needed.'],
    [null, false, '任务出错：401 old record', 'Task error: 401 old record'],
];

export function errorCases(en) {
    return cases.map(([kind, settings, zh, english]) => {
        const detail = !kind ? '401 old record' : kind === 'rejected'
            ? '<img src=x onerror=alert(1)> <a href="/">link</a> https://example.org/'.padEnd(2000, 'X')
            : kind === 'auth' ? 'Invalid API key.' : kind === 'timeout' ? 'Request timed out.' : 'Service detail';
        return {
            kind, settings, en, text: en ? english : zh,
            view: { state: 'paused', reason: 'error', activity: null, detail, error: kind ? { kind } : undefined },
        };
    });
}

export async function checkErrorCard(page, { kind, en, text, settings, view }) {
    await page.waitForFunction(text => document.querySelector('.chat-activity')?.textContent === text, text);
    const actions = page.locator('.chat-actions'), detail = page.locator('.chat-service-message');
    const resume = actions.locator('.chat-pause'), open = actions.locator('.chat-open-settings');
    assert.equal(await resume.textContent(), en ? 'Resume' : '继续');
    assert(await resume.isVisible() && await resume.isEnabled());
    assert.equal(await open.isVisible(), settings);
    if (settings) {
        assert.equal(await open.textContent(), en ? 'Open settings' : '打开设置');
        assert(await open.evaluate(el => el.offsetHeight >= 44 && el.previousElementSibling.matches('.chat-pause')));
    }
    const words = kind && kind !== 'app_closed' ? (en ? 'Service message: ' : '服务原话：') + view.detail : '';
    assert.equal(await detail.textContent(), words);
    assert.equal(await detail.locator('*').count(), 0);
    assert.equal(await detail.isVisible(), !!words);
    if (kind === 'rejected') assert(await detail.evaluate(el =>
        el.scrollWidth <= el.clientWidth && el.scrollHeight > el.clientHeight && el.clientHeight <= 90
        && parseFloat(getComputedStyle(el).fontSize) < parseFloat(getComputedStyle(el.previousElementSibling).fontSize)));
    await page.waitForFunction(text => document.querySelector('.chat-live')?.textContent.includes(text), text);
    if (kind) assert(!(await page.locator('.chat-live').textContent()).includes(view.detail));
    // The list stays short; the instructions belong to the card.
    const row = page.locator('.ai-talks li:first-child small');
    if (await row.count()) assert((await row.textContent()).startsWith(en ? 'Paused · ' : '已暂停 · '));
}
