// Build web/ivnc first. The production desktop and embedded views use local
// fixture transports. Clipboard reads are controlled without OS permissions.
import test from 'node:test';
import assert from 'node:assert/strict';
import { engines, device, play, push, connect, language, tab, active } from './desktop_launcher_fixture.mjs';

const chrome = { id: 0, window_key: 'chrome-window', managed_app_name: 'Chrome', focused: true };
const editor = { id: 2, window_key: 'editor-window', display_name: 'Editor', focused: true };
const caps = (page, changes = {}) => page.evaluate(data => receive('clipboard_caps,' + JSON.stringify(data)),
    { version: 1, enabled: true, max_bytes: 16 * 1024 * 1024, chunk_bytes: 12288, ...changes });
const disconnect = page => page.evaluate(() => {
    __ivncWebRTC._send_channel.close();
    __ivncWebRTC.ondatachannelclose();
});
const textInput = (page, enabled) => page.evaluate(enabled => receive('text_input,' + JSON.stringify({ protocol: 1, enabled })), enabled);
const sheet = page => page.locator('.paste-sheet');
const box = page => sheet(page).locator('textarea');
const action = page => sheet(page).locator('button').last();
const warning = page => sheet(page).locator('[role=alert]');
const notice = page => page.locator('.upload-toast[role=alert]');
const retry = 'The application is not connected yet. Tap Paste again once it is.';
const switched = 'You switched to another window, so nothing was pasted. Tap Paste again.';
const sent = frame => frame.evaluate(() => sent.filter(m => m.startsWith('paste,')).map(m => JSON.parse(m.slice(6))).filter(m => m.type !== 'hello'));
const keys = page => page.evaluate(() => sent.filter(m => /^(kd|ku|m|m2|ti|t|krep),/.test(m)));

async function tool(page, selector = '#paste-btn') {
    await page.locator('.toolbar-assist').tap();
    await page.locator('.toolbar-assist-menu ' + selector).tap();
}
async function closed(page) {
    await sheet(page).waitFor({ state: 'hidden' });
    assert.equal(await box(page).inputValue(), '');
    assert.equal(await warning(page).textContent(), '');
    assert(await action(page).isDisabled());
}
async function delivered(frame, text, target = 0, status = 'applied') {
    await frame.waitForFunction(() => sent.some(m => m.startsWith('paste,') && JSON.parse(m.slice(6)).type === 'commit'));
    const messages = await sent(frame);
    const [start, ...rest] = messages;
    assert.deepEqual(start, { type: 'start', id: start.id, size: Buffer.byteLength(text), shortcut: 'ctrl-v', target });
    assert.deepEqual(rest.pop(), { type: 'commit', id: start.id });
    assert(rest.every(m => m.id === start.id && m.type === 'chunk'));
    assert.deepEqual(Buffer.concat(rest.map(c => Buffer.from(c.data, 'base64'))), Buffer.from(text));
    await frame.evaluate(data => {
        receive('paste_ack,' + JSON.stringify(data));
        sent.length = 0;
    }, { id: start.id, status, revision: start.id });
}
async function pasteEvent(page, text, both = false) {
    await box(page).evaluate((node, { text, both }) => {
        const data = new DataTransfer();
        data.setData('text/plain', text);
        const paste = new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true });
        node.dispatchEvent(paste);
        if (both) {
            node.value = text;
            node.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertFromPaste' }));
        }
    }, { text, both });
}
const visible = (page, value) => page.evaluate(value => {
    Object.defineProperties(document, {
        hidden: { configurable: true, value: !value },
        visibilityState: { configurable: true, value: value ? 'visible' : 'hidden' },
    });
    document.dispatchEvent(new Event('visibilitychange'));
}, value);

async function setup(t, browser, { plain = false, lang = 'en', path = '/', phone = true } = {}) {
    const { page } = await device(t, browser, phone, { lang, path });
    if (plain) {
        // Loopback counts as secure. Route a reserved HTTP origin to the same files.
        await page.goto('http://paste.test' + path);
        await connect(page);
    }
    await page.emulateMedia({ colorScheme: 'dark', reducedMotion: 'reduce' });
    assert.equal(await page.evaluate(() => isSecureContext), !plain);
    await play(page);
    await push(page, [], [chrome]);
    await caps(page);
    await page.evaluate(plain => {
        let tap;
        window.trace = [];
        window.pending = [];
        document.addEventListener('click', event => {
            if (event.target.closest('#paste-btn')) tap = event;
        }, true);
        // A tap on the icon bubbles from its path to the button.
        const inTap = () => tap?.isTrusted && tap.currentTarget?.id === 'paste-btn' && document.hasFocus();
        document.addEventListener('focusin', event => {
            if (event.target.closest('.paste-sheet textarea')) trace.push(['focus', inTap()]);
        });
        if (!plain) Object.defineProperty(navigator, 'clipboard', { configurable: true, value: {
            readText() {
                trace.push(['read', inTap() && window.event === tap, document.querySelector('.toolbar-assist-menu').hidden]);
                if (window.read === 'throw') throw Error('refused');
                if (window.read === 'wait') return new Promise((resolve, reject) => pending.push({ resolve, reject }));
                if (typeof window.read === 'string') return Promise.resolve(window.read);
                return Promise.reject(new DOMException('dismissed', 'NotAllowedError'));
            },
            writeText: () => Promise.reject(new DOMException('blocked', 'NotAllowedError')),
        } });
        sent.length = 0;
    }, plain);
    return page;
}

async function connectApp(frame, win) {
    await connect(frame);
    await play(frame);
    if (win) await push(frame, [], [win]);
    await caps(frame);
    await frame.waitForFunction(() => window.__ivncViewActive);
    assert.equal(await frame.locator('#paste-btn').count(), 0);
}
async function openApp(page, id, win) {
    await page.locator(`.taskbar-item[data-app-id="${id}"]`).tap();
    await active(page, id).waitFor();
    const frame = await (await active(page, id).elementHandle()).contentFrame();
    await connectApp(frame, win);
    return frame;
}

for (const engine of (process.env.BROWSERS || 'chromium,webkit').split(',')) test(engine, async t => {
    const browser = await engines[engine].launch(engine === 'chromium' ? { executablePath: process.env.CHROME_BIN } : {});
    t.after(() => browser.close());

    await t.test('secure read in a real tap, byte-exact Unicode and unread notice', async t => {
        const page = await setup(t, browser);
        const text = '一\n😄'.repeat(25600);
        await page.evaluate(text => { window.read = text; }, text);
        await tool(page);
        assert.deepEqual(await page.evaluate(() => trace), [['read', true, true]]);
        await closed(page);
        await delivered(page, text, 0, 'unread');
        assert.equal(await notice(page).innerText(), 'Nothing was pasted. Tap a text field in the application first, then tap Paste.');
    });

    await t.test('failed and thrown reads open an empty local field, native paste and insertFromPaste send once', async t => {
        const page = await setup(t, browser);
        await tool(page);
        assert.equal(await sheet(page).getAttribute('role'), 'dialog');
        await page.getByRole('dialog', { name: 'Paste into “Chrome”' }).waitFor();
        assert.equal(await box(page).getAttribute('placeholder'), 'Touch and hold here, then choose Paste');
        assert(await action(page).isDisabled());
        assert.equal(await box(page).inputValue(), '');
        assert(await box(page).evaluate(node => document.activeElement === node));
        assert.deepEqual(await page.evaluate(() => trace.map(item => item[0])), ['read', 'focus']);
        await pasteEvent(page, 'first\nsecond 🔒', true);
        await closed(page);
        await delivered(page, 'first\nsecond 🔒');
        assert.equal(await page.evaluate(() => document.activeElement.id), 'overlayInput');
        await page.evaluate(() => { window.read = 'throw'; });
        await tool(page);
        await box(page).evaluate(node => {
            node.value = '粘贴\n多行';
            node.dispatchEvent(new InputEvent('input', { inputType: 'insertFromPaste', bubbles: true }));
        });
        await closed(page);
        await delivered(page, '粘贴\n多行');
    });

    await t.test('HTTP focuses in the tap, typing, suggestion, composition and Enter stay local until Paste', async t => {
        const page = await setup(t, browser, { plain: true, lang: 'zh' });
        await tool(page);
        await page.getByRole('dialog', { name: '粘贴到“Chrome”' }).waitFor();
        assert.deepEqual(await page.evaluate(() => trace), [['focus', true]]);
        assert.equal(await box(page).getAttribute('placeholder'), '长按这里，再选“粘贴”');
        assert.equal(await action(page).innerText(), '粘贴');
        await page.keyboard.type('Code 123');
        await page.keyboard.press('Enter');
        await page.keyboard.insertText('你好');
        await box(page).evaluate(node => {
            node.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
            node.value += '爱';
            node.dispatchEvent(new InputEvent('input', { inputType: 'insertCompositionText', data: '爱', bubbles: true }));
            node.dispatchEvent(new CompositionEvent('compositionend', { data: '爱', bubbles: true }));
        });
        assert.equal(await box(page).inputValue(), 'Code 123\n你好爱');
        assert.deepEqual(await keys(page), []);
        assert.deepEqual(await sent(page), []);
        await action(page).tap();
        await closed(page);
        await delivered(page, 'Code 123\n你好爱');
        await tool(page);
        const big = '一\n😄'.repeat(25600);
        await pasteEvent(page, big);
        await closed(page);
        await delivered(page, big);
    });

    await t.test('empty clipboard, no app, sync off and transfer limits have localized notices and no sheet', async t => {
        const page = await setup(t, browser);
        const check = async message => {
            await tool(page);
            await closed(page);
            assert.equal(await notice(page).textContent(), message);
        };
        await page.evaluate(() => { window.read = ''; });
        await check("There is no text on this device's clipboard. To send a picture or a file, use Upload.");
        await push(page);
        await check('Open an application first.');
        await push(page, [], [{ ...chrome, focused: false, minimized: true }]);
        await check('Open an application first.');
        await push(page, [], [chrome]);
        await caps(page, { enabled: false });
        await check('Clipboard sync is turned off on this iVnc, so pasting is not possible. An administrator can turn on input.enable_clipboard in the configuration.');
        await language(page, 'zh');
        await check('这台 iVnc 关闭了剪贴板同步，无法粘贴。管理员可在配置中打开 input.enable_clipboard。');
        await caps(page);
        await push(page);
        await check('请先打开一个应用。');
        assert.equal(await page.evaluate(() => trace.length), 1);
        await push(page, [], [chrome]);
        await check('本机剪贴板里没有文字。要传图片或文件，请用“上传文件”。');
        await caps(page, { max_bytes: 2 });
        await page.evaluate(() => { window.read = '字'; });
        await check('剪贴板内容过大或待处理操作过多。');
        assert.deepEqual(await sent(page), []);
    });

    await t.test('an applied paste gives a hint only for an explicitly disabled remote text field', async t => {
        const page = await setup(t, browser);
        await page.evaluate(() => { window.read = 'direct'; });
        await tool(page);
        await delivered(page, 'direct');
        assert.equal(await notice(page).count(), 0);
        await textInput(page, true);
        await tool(page);
        await delivered(page, 'direct');
        assert.equal(await notice(page).count(), 0);
        await textInput(page, false);
        await tool(page);
        assert.equal(await notice(page).count(), 0);
        await textInput(page, true);
        await delivered(page, 'direct');
        assert.equal(await notice(page).innerText(), 'The text was sent. If it does not appear, tap a text field in the application, then tap Paste again.');
        await language(page, 'zh');
        await page.evaluate(() => { window.read = null; });
        await tool(page);
        await textInput(page, false);
        await pasteEvent(page, 'from sheet');
        await delivered(page, 'from sheet');
        assert.equal(await notice(page).innerText(), '文字已发送。如果没有出现，请先点一下应用里的输入框，再点“粘贴”。');
    });

    await t.test('a picture alone shows the empty warning in the sheet and keeps the box usable', async t => {
        const page = await setup(t, browser, { plain: true });
        await page.setViewportSize({ width: 844, height: 390 });
        await tool(page);
        await box(page).evaluate(node => {
            Object.defineProperty(visualViewport, 'height', { value: 154, configurable: true });
            visualViewport.dispatchEvent(new Event('resize'));
            const data = new DataTransfer();
            data.items.add(new File(['image'], 'picture.png', { type: 'image/png' }));
            node.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }));
        });
        assert(await warning(page).isVisible());
        assert.equal(await warning(page).innerText(), "There is no text on this device's clipboard. To send a picture or a file, use Upload.");
        assert(await action(page).isDisabled());
        assert(await sheet(page).evaluate(node => [...node.querySelectorAll('textarea, [role=alert], button')].every(el => {
            const rect = el.getBoundingClientRect();
            return rect.bottom <= visualViewport.height && el.contains(document.elementFromPoint(rect.x + 5, rect.y + 5));
        })));
        assert.deepEqual(await sent(page), []);
        assert.equal(await notice(page).count(), 0);
        await language(page, 'zh');
        assert.equal(await warning(page).innerText(), '本机剪贴板里没有文字。要传图片或文件，请用“上传文件”。');
        await page.keyboard.type('still usable');
        assert(await warning(page).isHidden());
        await action(page).tap();
        await closed(page);
        await delivered(page, 'still usable');
    });

    await t.test('pending app selection wins without reading the phone or opening a sheet', async t => {
        const page = await setup(t, browser, { lang: 'zh' });
        await page.evaluate(() => {
            window.read = 'stale';
            __ivncClipboard.noteCopy();
        });
        await tool(page);
        assert.deepEqual(await page.evaluate(() => trace), []);
        assert.deepEqual(await sent(page), []);
        await page.evaluate(() => __ivncClipboard.receive('remote', { origin: 'remote', revision: 1 }));
        await delivered(page, 'remote', 0, 'unread');
        assert.equal(await notice(page).innerText(), '没有粘贴上。请先点一下应用里的输入框，再点“粘贴”。');
        await closed(page);
    });

    await t.test('Cancel, Escape and outside taps over the app and toolbar swallow input and clear the box', async t => {
        const page = await setup(t, browser, { plain: true });
        for (const leave of [
            () => sheet(page).getByRole('button', { name: 'Cancel' }).tap(),
            () => page.keyboard.press('Escape'),
            () => page.touchscreen.tap(260, 450),
            async () => {
                const r = await page.locator('.toolbar-assist').boundingBox();
                await page.touchscreen.tap(r.x + 24, r.y + 24);
            },
        ]) {
            await tool(page);
            await page.keyboard.type('private');
            await leave();
            await closed(page);
            assert.deepEqual(await sent(page), []);
            assert.deepEqual(await keys(page), []);
            assert(await page.locator('.toolbar-assist-menu').isHidden());
            assert.equal(await page.evaluate(() => document.activeElement.id), 'overlayInput');
        }
    });

    await t.test('hide and return keeps a sheet across a reconnect to the same window key', async t => {
        const page = await setup(t, browser, { plain: true });
        await tool(page);
        await visible(page, false);
        assert(await sheet(page).isVisible());
        await visible(page, true);
        await pasteEvent(page, 'after copy');
        await delivered(page, 'after copy');
        await tool(page);
        await visible(page, false);
        await disconnect(page);
        await visible(page, true);
        await connect(page);
        await caps(page);
        await push(page, [], [{ ...chrome, id: 5 }]);
        await pasteEvent(page, 'after reconnect', true);
        await closed(page);
        await delivered(page, 'after reconnect', 5);
        assert.equal(await notice(page).count(), 0);
    });

    await t.test('a disconnected paste or button press keeps text for an explicit retry after reconnect', async t => {
        const page = await setup(t, browser, { plain: true });
        await tool(page);
        await disconnect(page);
        await pasteEvent(page, 'keep\nthis 🔒');
        assert(await warning(page).isVisible());
        assert.equal(await warning(page).innerText(), retry);
        assert.equal(await box(page).inputValue(), 'keep\nthis 🔒');
        assert(await action(page).isEnabled());
        assert.equal(await notice(page).count(), 0);
        await box(page).fill('edited\ntext');
        assert(await warning(page).isHidden());
        await language(page, 'zh');
        await action(page).tap();
        assert.equal(await warning(page).innerText(), '应用还没有连上。连上后请再点“粘贴”。');
        assert.equal(await box(page).inputValue(), 'edited\ntext');
        assert.deepEqual(await sent(page), []);
        await connect(page);
        await action(page).tap(); // The new channel is open but still negotiating paste support.
        assert(await warning(page).isVisible());
        await caps(page);
        assert.deepEqual(await sent(page), []);
        await action(page).tap();
        await closed(page);
        await delivered(page, 'edited\ntext');
    });

    await t.test('a disconnect during a direct read offers the text for retry', async t => {
        const page = await setup(t, browser);
        await page.evaluate(() => { window.read = 'wait'; });
        await tool(page);
        await disconnect(page);
        await page.evaluate(() => pending[0].resolve('pending read'));
        assert.equal(await warning(page).innerText(), retry);
        assert.equal(await box(page).inputValue(), 'pending read');
        assert.deepEqual(await sent(page), []);
        await connect(page);
        await caps(page);
        await action(page).tap();
        await closed(page);
        await delivered(page, 'pending read');
    });

    await t.test('a changed or closed window clears the box and explains why the paste was cancelled', async t => {
        const page = await setup(t, browser, { plain: true });
        await tool(page);
        await box(page).fill('old window');
        await push(page, [], [{ ...editor, id: chrome.id }]);
        await action(page).tap();
        await closed(page);
        assert.equal(await notice(page).innerText(), switched);
        assert.deepEqual(await sent(page), []);
        await language(page, 'zh');
        await tool(page);
        await push(page);
        await pasteEvent(page, 'closed window');
        await closed(page);
        assert.equal(await notice(page).innerText(), '已切换到别的窗口，没有粘贴。请再点一次“粘贴”。');
        assert.deepEqual(await sent(page), []);
    });

    await t.test('only the latest read can deliver, and no late read follows a window switch or hide', async t => {
        const page = await setup(t, browser);
        await page.evaluate(() => { window.read = 'wait'; });
        await tool(page);
        await tool(page);
        await page.evaluate(() => { pending[1].resolve('new'); pending[0].resolve('old'); });
        await delivered(page, 'new');
        await tool(page);
        await push(page, [], [editor]);
        await page.evaluate(() => pending[2].resolve('wrong window'));
        assert.equal(await notice(page).innerText(), switched);
        await tool(page);
        await visible(page, false);
        await visible(page, true);
        await page.evaluate(() => pending[3].reject(Error('old rejection')));
        await closed(page);
        assert.deepEqual(await sent(page), []);
    });

    await t.test('both keyboards keep local editing isolated and recover focus', async t => {
        const page = await setup(t, browser, { plain: true });
        const keyboard = page.locator('.ivnc-virtual-keyboard');
        await tool(page, '#keyboard-toggle');
        await keyboard.waitFor();
        await tool(page);
        assert(await keyboard.isVisible());
        await page.keyboard.type('local');
        assert.deepEqual(await keys(page), []);
        const rect = await keyboard.boundingBox();
        await page.touchscreen.tap(rect.x + rect.width / 2, rect.y + rect.height / 2);
        await closed(page);
        assert(await keyboard.isVisible());
        assert.deepEqual(await keys(page), []);
        await tool(page);
        await pasteEvent(page, 'keyboard still open');
        await delivered(page, 'keyboard still open');
        assert(await keyboard.isVisible());
        // Use the existing long press to select system keyboard mode.
        await page.locator('.toolbar-assist').tap();
        const tile = page.locator('#keyboard-toggle');
        await tile.dispatchEvent('pointerdown', { pointerType: 'touch' });
        await keyboard.waitFor({ state: 'hidden' });
        await tile.dispatchEvent('pointerup', { pointerType: 'touch' });
        await tile.dispatchEvent('click', { detail: 1 });
        assert(await page.evaluate(() => __ivncInput.textInput.focused()));
        await tool(page);
        await page.keyboard.type('private');
        await page.keyboard.press('Enter');
        assert.deepEqual(await keys(page), []);
        await action(page).tap();
        await delivered(page, 'private\n');
        assert(await page.evaluate(() => __ivncInput.textInput.focused() && __ivncInput.textInput.enabled));
    });

    await t.test('localized touch order and light sheet fit the visible phone and tablet viewport in dark mode', async t => {
        const page = await setup(t, browser, { plain: true });
        await push(page, [], [{ id: 0, title: 'Document title', focused: true }]);
        for (const [width, height, lang] of [[360, 640, 'zh'], [390, 844, 'en'], [844, 390, 'en'], [820, 1180, 'zh']]) {
            await language(page, lang);
            await page.setViewportSize({ width, height });
            await page.locator('.toolbar-assist').tap();
            assert.deepEqual(await page.locator('.toolbar-assist-menu .toolbar-tool-label')
                .evaluateAll(nodes => nodes.slice(0, 2).map(node => node.textContent)), lang === 'zh' ? ['键盘', '粘贴'] : ['Keyboard', 'Paste']);
            await page.locator('#paste-btn').tap();
            const name = lang === 'zh' ? '粘贴到应用' : 'Paste into the application';
            await page.getByRole('dialog', { name }).waitFor();
            const result = await sheet(page).evaluate(dialog => {
                const v = visualViewport;
                const height = innerWidth > innerHeight ? 154 : Math.round(innerHeight * .56);
                Object.defineProperties(v, {
                    height: { value: height, configurable: true },
                    offsetTop: { value: 21, configurable: true },
                });
                v.dispatchEvent(new Event('resize'));
                v.dispatchEvent(new Event('scroll'));
                const r = dialog.getBoundingClientRect();
                const field = dialog.querySelector('textarea');
                const inside = node => {
                    const b = node.getBoundingClientRect();
                    return b.top >= r.top && b.bottom <= r.bottom && b.left >= r.left && b.right <= r.right
                        && node.contains(document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2));
                };
                const light = node => getComputedStyle(node).backgroundColor === 'rgb(255, 255, 255)';
                return {
                    inside: r.top >= 21 && r.top <= 37 && r.bottom <= 21 + height && r.left >= 16
                        && r.right <= v.width - 16 && r.width <= 420 && inside(field),
                    buttons: [...dialog.querySelectorAll('button')].every(b => inside(b) && b.offsetHeight >= 44),
                    text: parseFloat(getComputedStyle(field).fontSize) >= 16,
                    light: matchMedia('(prefers-color-scheme: dark)').matches && light(dialog) && light(field),
                };
            });
            assert.deepEqual(result, { inside: true, buttons: true, text: true, light: true }, width + 'x' + height);
            await sheet(page).locator('button').first().tap();
            await closed(page);
            await page.evaluate(() => {
                delete visualViewport.height;
                delete visualViewport.offsetTop;
                visualViewport.dispatchEvent(new Event('resize'));
            });
        }
    });

    await t.test('only the active embedded application receives the paste from the top document', async t => {
        const page = await setup(t, browser);
        const apps = [tab({ id: 'one', name: 'First' }), tab({ id: 'two', name: 'Second' })];
        await push(page, apps, [chrome]);
        const first = await openApp(page, 'one', chrome);
        const second = await openApp(page, 'two', editor);
        await page.evaluate(() => { window.read = 'from phone'; });
        await tool(page);
        assert.deepEqual(await page.evaluate(() => trace), [['read', true, true]]);
        await delivered(second, 'from phone', 2);
        await page.evaluate(() => { window.read = null; });
        await tool(page);
        await page.getByRole('dialog', { name: 'Paste into “Second”' }).waitFor();
        await pasteEvent(page, 'from sheet');
        await delivered(second, 'from sheet', 2);
        await second.evaluate(() => {
            document.querySelector('#overlayInput').focus();
            __ivncClipboard.noteCopy();
        });
        await tool(page);
        await closed(page);
        await second.evaluate(() => __ivncClipboard.receive('copied in second', { origin: 'remote', revision: 3 }));
        await delivered(second, 'copied in second', 2);
        // Leave the local copy prompt before trying another device read.
        await second.evaluate(() => __ivncClipboard.cancel());
        await page.evaluate(() => { window.read = 'wait'; });
        await tool(page);
        await page.locator('.taskbar-item[data-app-id="one"]').tap();
        await active(page, 'one').waitFor();
        await page.evaluate(() => pending[0].resolve('stale'));
        assert.equal(await notice(page).innerText(), switched);
        assert.deepEqual(await sent(first), []);
        assert.deepEqual(await sent(second), []);
        assert.deepEqual(await sent(page), []);
    });

    await t.test('the same embedded view can replace its controller, but another view cannot take its paste', async t => {
        const page = await setup(t, browser, { plain: true });
        await push(page, [tab({ id: 'one', name: 'First' })], [chrome]);
        const frame = await openApp(page, 'one', chrome);
        await tool(page);
        await visible(page, false);
        // Replace the whole embedded document while the parent sheet stays open.
        await frame.goto(frame.url());
        await connectApp(frame);
        await visible(page, true);
        await pasteEvent(page, 'new controller');
        assert.equal(await warning(page).innerText(), retry);
        assert.equal(await box(page).inputValue(), 'new controller');
        assert.deepEqual(await sent(frame), []);
        await push(frame, [], [{ ...chrome, id: 7 }]);
        await textInput(frame, false);
        await action(page).tap();
        await closed(page);
        await delivered(frame, 'new controller', 7);
        assert.equal(await notice(frame).innerText(), 'The text was sent. If it does not appear, tap a text field in the application, then tap Paste again.');
        assert.deepEqual(await sent(page), []);
        await tool(page);
        await push(page, [], [{ ...chrome, id: 7 }]); // Desktop now has the same key and ID.
        await pasteEvent(page, 'different view');
        await closed(page);
        assert.equal(await notice(page).innerText(), switched);
        assert.deepEqual(await sent(page), []);
    });

    async function terminalPage(t) {
        const page = await setup(t, browser, { plain: true });
        await page.evaluate(() => {
            window.terminalInput = [];
            WebSocket.OPEN = 1;
            const original = __ivncRecovery.openSocket;
            let generation = 0;
            __ivncRecovery.openSocket = url => {
                if (!url.endsWith('/terminal/ws')) return original(url);
                const ws = window.terminalSocket = new WebSocket(url);
                ws.readyState = 1;
                ws.send = raw => {
                    const msg = JSON.parse(raw);
                    if (msg.type === 'input') terminalInput.push(msg.data);
                };
                window.attachTerminal = id => ws.onmessage({ data: JSON.stringify({
                    type: 'ready', id, generation: ++generation, start: 0, replay: 0, shell: 'fixture',
                }) });
                return ws;
            };
        });
        await tool(page, '#terminal-btn');
        await page.waitForFunction(() => window.terminalSocket?.onmessage);
        await page.evaluate(() => attachTerminal('local'));
        await page.waitForFunction(() => document.querySelector('.web-terminal-floating .web-terminal-status')?.textContent === 'fixture');
        return page;
    }

    await t.test('HTTP terminal uses xterm paste, outside taps cannot minimize, minimized routes to app', async t => {
        const page = await terminalPage(t);
        const terminal = page.locator('.web-terminal-floating');
        await tool(page);
        await page.getByRole('dialog', { name: 'Paste into the terminal' }).waitFor();
        const rect = await terminal.boundingBox();
        await page.touchscreen.tap(rect.x + rect.width / 2, rect.y + rect.height - 30);
        await closed(page);
        assert(await terminal.isVisible());
        await language(page, 'zh');
        await tool(page);
        await page.getByRole('dialog', { name: '粘贴到终端' }).waitFor();
        await pasteEvent(page, 'line1\nline2');
        await closed(page);
        assert.deepEqual(await page.evaluate(() => terminalInput), ['line1\rline2']);
        assert.deepEqual(await sent(page), []);
        await page.locator('#web-terminal-minimize').tap();
        await tool(page);
        await pasteEvent(page, 'application');
        await delivered(page, 'application');
        assert.deepEqual(await page.evaluate(() => terminalInput), ['line1\rline2']);
    });

    await t.test('terminal paste survives a socket change for the same session and rejects a new shell', async t => {
        const page = await terminalPage(t);
        const reconnect = async () => {
            await visible(page, false);
            await page.evaluate(() => { terminalSocket.onclose(); window.terminalSocket = null; });
            await visible(page, true);
            await page.waitForFunction(() => window.terminalSocket?.onmessage);
        };
        await tool(page);
        await reconnect();
        await page.evaluate(() => attachTerminal('local'));
        await pasteEvent(page, 'same session');
        await closed(page);
        assert.deepEqual(await page.evaluate(() => terminalInput), ['same session']);
        await tool(page);
        await reconnect();
        await pasteEvent(page, 'retry');
        assert.equal(await warning(page).innerText(), retry);
        assert.equal(await box(page).inputValue(), 'retry');
        assert.deepEqual(await page.evaluate(() => terminalInput), ['same session']);
        await page.evaluate(() => attachTerminal('local'));
        await action(page).tap();
        await closed(page);
        assert.deepEqual(await page.evaluate(() => terminalInput), ['same session', 'retry']);
        await tool(page);
        await reconnect();
        await page.evaluate(() => attachTerminal('replacement'));
        await pasteEvent(page, 'different session');
        await closed(page);
        assert.equal(await notice(page).innerText(), switched);
        assert.deepEqual(await sent(page), []);
        assert.deepEqual(await page.evaluate(() => terminalInput), ['same session', 'retry']);
    });

    await t.test('mouse toolbar and overflow have no paste tool', async t => {
        const page = await setup(t, browser, { phone: false });
        for (const width of [390, 1280]) {
            await page.setViewportSize({ width, height: 800 });
            assert(await page.locator('.toolbar-assist').isHidden());
            assert.equal(await page.locator('#paste-btn, .paste-sheet').count(), 0);
        }
    });
});
