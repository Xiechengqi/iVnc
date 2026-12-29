// Local production UI and real Wayland Chrome applications, including A -> B.
// Optional LEGACY_IVNC_BIN also checks single view against a previous release.
import assert from 'node:assert/strict';
import { setTimeout as delay } from 'node:timers/promises';
import { startFixture, cleanupFixture, work, chrome, chromium, wait, api, manager, desktop,
    remote, password, channels, loads, keys, keyups, firstColors, secondColors } from './app_view_fixture.mjs';

const tile = (page, index) => page.locator(`.app-stream.preview[data-slot="${index}"]`);
const openGroup = page => page.locator('.toolbar-multi-app').click();
const editor = page => page.locator('.multi-app-dialog');
const editGroup = page => page.locator('.multi-app-heading button').first().click();
const applyGroup = page => editor(page).locator('button[type=submit]').click();
const appTab = (page, id) => page.locator(`#taskbar [data-app-id="${id}"]`);
const activeFrame = page => page.frameLocator('.app-stream.active iframe');

async function colors(page, palette, selector = '.app-stream.preview') {
    return await page.evaluate(({ expected, selector }) => {
        const tiles = [...document.querySelectorAll(selector)];
        if (tiles.length !== expected.length) return false;
        return tiles.every(tile => {
            const frame = tile.querySelector('iframe:not([hidden])');
            const video = frame?.contentDocument?.querySelector('video');
            if (!video?.videoWidth || video.readyState < 2) return false;
            const canvas = frame.contentDocument.createElement('canvas');
            canvas.width = canvas.height = 1;
            const ctx = canvas.getContext('2d');
            ctx.drawImage(video, video.videoWidth / 2, video.videoHeight / 2, 1, 1, 0, 0, 1, 1);
            const pixel = ctx.getImageData(0, 0, 1, 1).data;
            const slot = selector === '.app-stream.active' ? 0 : Number(tile.dataset.slot);
            return expected[slot].slice(1).match(/../g)
                .every((part, index) => Math.abs(parseInt(part, 16) - pixel[index]) <= 20);
        });
    }, { expected: palette, selector }).catch(() => false);
}

async function layout(page, expected, narrow = false) {
    const boxes = await Promise.all(expected.map((_, index) => tile(page, index).boundingBox()));
    const bar = await page.locator('#taskbar').boundingBox();
    assert(boxes.every(rect => rect && rect.width > 0 && rect.height > 0 && rect.y + rect.height <= bar.y + 1));
    assert.equal(await page.locator('.app-stream.preview .app-preview-open span').count(), expected.length);
    for (const [index, name] of expected.entries()) assert.equal(await tile(page, index).locator('.app-preview-open span').textContent(), name);
    if (!narrow && expected.length === 3) {
        assert.equal(boxes[0].y, boxes[1].y);
        assert(Math.abs(boxes[2].x - (boxes[0].x + boxes[1].x) / 2) <= 1);
        assert(Math.abs(boxes[2].width - boxes[0].width) <= 1);
    }
    if (narrow) assert(boxes[0].width > boxes[1].width && boxes[0].height > boxes[1].height);
}

let browser;
try {
    await startFixture();
    const A = await manager('A');
    const B = await manager('B');
    const first = await desktop(A.base, 0, { independent: false });
    // New desktop applications always get a worker, even for a legacy client.
    assert.equal((await api(A.base, `/api/apps/${first}`)).independent_runtime, true);
    const initialView = await api(A.base, `/api/apps/${first}/view`, 'POST');
    assert((await fetch(A.base + initialView.url + 'close', { method: 'POST' })).ok);
    browser = await chromium.launch({ executablePath: chrome, headless: true, env: A.env });
    const consolePage = await browser.newPage();
    await consolePage.goto(`${A.base}/console.html`);
    await consolePage.locator('#nav-apps').click();
    await consolePage.locator(`tr[data-app-id="${first}"] .btn-edit`).click();
    await consolePage.locator('#app-more-label').click();
    await consolePage.locator('#help-independent-runtime').waitFor({ state: 'visible' });
    assert.equal(await consolePage.locator('#f-independent-runtime').count(), 0);
    const policy = await api(A.base, `/api/apps/${first}/sharing`);
    assert(!policy.enabled && !policy.restart_required);
    await consolePage.close();
    const denied = await api(A.base, `/remote/v1/apps/${first}/authenticate`, 'POST', { password }, 401);
    assert.equal(denied.code, 'auth_invalid');
    const second = await desktop(A.base, 1), third = await desktop(A.base, 2);
    const origin = await desktop(B.base, 3, { sharing: true });
    const fourth = await remote(A.base, B.base, origin, 'Remote Chrome');
    let old, legacyPreview;
    if (process.env.LEGACY_IVNC_BIN) {
        const legacy = await manager('legacy', process.env.LEGACY_IVNC_BIN);
        const source = await desktop(legacy.base, 4, { independent: false, sharing: true });
        const endpoint = '/remote/v1/apps/' + source;
        const auth = await api(legacy.base, endpoint + '/authenticate', 'POST', { password });
        const response = await fetch(legacy.base + endpoint + '/info', { headers: { Authorization: 'Bearer ' + auth.token } });
        assert(response.ok);
        legacyPreview = (await response.json()).preview_supported === true;
        old = await remote(A.base, legacy.base, source, 'Legacy Chrome');
    }
    const page = await browser.newPage({ viewport: { width: 1400, height: 900 } });
    await page.goto(A.base);
    await page.waitForFunction(id => !!document.querySelector(`[data-app-id="${id}"]`), fourth);
    await openGroup(page);
    await editor(page).locator('select').nth(0).selectOption(first);
    await editor(page).locator('select').nth(1).selectOption(second);
    if (old) assert.equal(await editor(page).locator(`option[value="${old}"]`).count() > 0, legacyPreview);
    await applyGroup(page);
    const names = ['Chrome 0', 'Chrome 1', 'Chrome 2', 'Remote Chrome'];
    await wait('two Chrome streams', () => colors(page, firstColors.slice(0, 2)));
    await layout(page, names.slice(0, 2));
    assert.equal(await page.locator('#web-reload').count(), 0, 'read-only multi-view has no web controls');
    for (const [index, id] of [third, fourth].entries()) {
        await editGroup(page);
        await editor(page).locator('button').filter({ hasText: /添加位置|Add slot/ }).click();
        await editor(page).locator('select').nth(index + 2).selectOption(id);
        await applyGroup(page);
        await wait(`${index + 3} Chrome streams`, () => colors(page, firstColors.slice(0, index + 3)));
        await layout(page, names.slice(0, index + 3));
    }
    console.log('PASS real 2, 3 and 4 app layouts, including A -> B');
    assert(await page.locator('.app-stream.preview iframe').evaluateAll(frames => frames.every(frame =>
        frame.inert && frame.tabIndex === -1 && frame.contentWindow.__ivncViewActive === false
        && frame.contentWindow.__ivncWebRTC._audioMuted)));
    await tile(page, 1).locator('button').focus();
    await page.keyboard.press('q');
    assert.equal(keys.length, 0);
    await page.evaluate(() => {
        window.savedFrame = document.querySelector('.app-stream.preview[data-slot="1"] iframe');
        window.savedPeer = savedFrame.contentWindow.__ivncWebRTC.peerConnection;
    });
    await tile(page, 1).locator('button').click();
    await page.waitForFunction(() => window.savedFrame.parentElement.classList.contains('active')
        && window.savedFrame.contentWindow.__ivncViewActive);
    assert(await page.evaluate(() => savedFrame.contentWindow.__ivncWebRTC.peerConnection === savedPeer));
    await activeFrame(page).locator('#overlayInput').click();
    await page.keyboard.press('q');
    await wait('input reaches only the selected Chrome', () => keys.some(([id, key]) => id === '1' && key === 'q'));
    assert(keys.every(([id]) => id === '1'));
    await openGroup(page);
    assert(await page.evaluate(() => savedFrame.contentWindow.__ivncWebRTC.peerConnection === savedPeer));
    console.log('PASS readonly preview, live connection reuse and input routed to the selected application');

    const control = await browser.newPage({ viewport: { width: 1200, height: 750 } });
    await control.goto(A.base);
    assert.equal(await control.locator('.app-stream.preview').count(), 0);
    await appTab(control, first).click();
    await wait('second page controls first app', () => colors(control, [firstColors[0]], '.app-stream.active'));
    await activeFrame(control).locator('#overlayInput').click();
    const firstControl = activeFrame(control).locator('#app');
    await firstControl.evaluate(() => {
        if (!window.__ivncWebRTC.sendDataChannelMessage('kd,65505')) throw Error('Control channel is closed');
    });
    await wait('modifier held on the controlling page', () => keys.some(([id, key]) => id === '0' && key === 'Shift'));
    const previewUrl = await tile(page, 0).locator('iframe').getAttribute('src');
    await tile(page, 1).locator('button').click();
    await page.waitForFunction(() => document.querySelectorAll('.app-streams iframe').length === 1
        && window.savedFrame === document.querySelector('.app-stream.active iframe'), undefined, { timeout: 25000 });
    await wait('released token no longer opens', async () => (await fetch(new URL(previewUrl, A.base))).status === 410);
    await delay(300);
    assert(!keyups.some(([id, key]) => id === '0' && key === 'Shift'), 'A preview release reset another viewer’s input');
    await firstControl.evaluate(() => window.__ivncWebRTC.sendDataChannelMessage('ku,65505'));
    await wait('explicit release reaches Chrome', () => keyups.some(([id, key]) => id === '0' && key === 'Shift'));
    await control.close();
    await openGroup(page);
    await wait('released previews reopen', () => colors(page, firstColors));
    assert.notEqual(await tile(page, 0).locator('iframe').getAttribute('src'), previewUrl);
    console.log('PASS preview-only connections close after the grace period without resetting another page’s keys');

    const thirdVisits = loads.get('2');
    await api(A.base, `/api/apps/${third}/stop`, 'POST');
    await wait('stopped app leaves a placeholder in slot three', async () => await tile(page, 2).locator('iframe').count() === 0
        && await tile(page, 2).locator('button').isDisabled());
    await api(A.base, `/api/apps/${third}/start`, 'POST');
    await wait('restarted app takes its previous slot', async () => loads.get('2') > thirdVisits && await colors(page, firstColors));
    console.log('PASS a stopped application retains its slot and reconnects after restart');

    const start = performance.now();
    for (const [index, color] of secondColors.entries()) channels.get(String(index)).write(`data: ${color}\n\n`);
    await wait('all four tiles update independently', () => colors(page, secondColors));
    console.log(`PASS four independent 1280×720 updates in ${Math.round(performance.now() - start)} ms`);

    await page.setViewportSize({ width: 390, height: 710 });
    await wait('narrow layout', async () => (await tile(page, 0).boundingBox())?.width > (await tile(page, 1).boundingBox())?.width);
    await layout(page, names, true);
    await page.reload();
    await openGroup(page);
    await wait('group restored with fresh views', () => colors(page, secondColors));
    await layout(page, names, true);
    const revoke = await api(B.base, `/api/apps/${origin}/sharing`, 'PUT', { enabled: false });
    assert(revoke.revoked && !revoke.restart_required);
    await wait('revoked view ends in its existing cell', async () => {
        const message = await tile(page, 3).locator('.app-stream-status').textContent();
        return /撤销|withdrawn/i.test(message || '');
    });
    assert.equal(await page.locator('.app-stream.preview').count(), 4);
    assert(await api(B.base, `/api/apps/${origin}`).then(app => app.status === 'running'));
    console.log('PASS narrow layout, saved group and isolated remote revocation');

    await editGroup(page);
    for (let remaining = 4; remaining > 1; remaining--) {
        await editor(page).getByRole('button', { name: /移除|Remove/ }).last().click();
    }
    await editor(page).getByRole('button', { name: /打开应用|Open application/ }).click();
    await wait('editing down to one app opens it directly', () => colors(page, [secondColors[0]], '.app-stream.active'));
    await openGroup(page);
    assert.equal(await editor(page).locator('select').count(), 2);
    assert(await editor(page).locator('button[type=submit]').isDisabled());
    await page.keyboard.press('Escape');
    console.log('PASS reducing a group to one app restores its single-window controls');

    if (old) {
        await appTab(page, old).click();
        await wait('older remote source still plays in single view', () => colors(page, [firstColors[0]], '.app-stream.active'));
        assert.equal(await page.locator('#web-reload').count(), 0, 'old sources without web_navigation keep normal input');
        await activeFrame(page).locator('#overlayInput').click();
        await page.keyboard.press('z');
        await wait('older remote source still accepts input', () => keys.some(([id, key]) => id === '4' && key === 'z'));
        console.log('PASS an older remote source stays usable in single-window mode');
    }
} catch (error) {
    console.error('Multi-app view smoke logs:', work);
    process.env.KEEP_TMP = '1';
    throw error;
} finally {
    await browser?.close();
    await cleanupFixture();
}
