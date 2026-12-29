import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
const geometry = readFileSync(new URL('../web/ivnc/lib/picture-geometry.js', import.meta.url));
const { pictureGeometry } = await import('data:text/javascript;base64,' + geometry.toString('base64'));

// Exercise the real input methods against measured frame and work-area bounds.
function inputFor({ rect, width, height, fit = 'fill', dpr = 1 }) {
    const source = readFileSync(new URL('../web/ivnc/lib/input2.js', import.meta.url), 'utf8')
        .replace(/^import .*;\s*$/gm, '').replace('export class Input', 'class Input');
    const video = { videoWidth: width, videoHeight: height, style: { objectFit: fit }, getBoundingClientRect: () => rect };
    const element = { getBoundingClientRect: () => rect, parentElement: { clientWidth: 1001, clientHeight: 765 } };
    const ctx = { pictureGeometry, document: { getElementById: id => id === 'stream' ? video : null }, window: { devicePixelRatio: dpr }, navigator: {}, setTimeout, clearTimeout };
    vm.createContext(ctx); vm.runInContext(source + '\nglobalThis.InputClass = Input;', ctx);
    const sent = [];
    const input = Object.assign(Object.create(ctx.InputClass.prototype), {
        element, _viewActive: true, useCssScaling: false, buttonMask: 0, _updateCursorPosition() {}, send: message => sent.push(message),
    });
    return { input, sent, element, video };
}

test('mouse and touch use native frame coordinates once on a HiDPI viewport', () => {
    const { input, sent, element } = inputFor({ rect: { left: 30, top: 20, width: 800, height: 400 }, width: 1600, height: 800, dpr: 2 });
    input._mouseButtonMovement({ type: 'mousemove', target: element, clientX: 430, clientY: 220 });
    assert.equal(sent.at(-1), 'm,800,400,0,0');
    input._calculateTouchCoordinates({ clientX: 430, clientY: 220 });
    assert.equal(input.x, 800); assert.equal(input.y, 400);
});

test('manual letterboxing and a scrolled native-size frame map to the displayed content', () => {
    const rect = { left: 30, top: 20, width: 800, height: 600 };
    const { input } = inputFor({ rect, width: 1600, height: 900, fit: 'contain' });
    input._calculateTouchCoordinates({ clientX: 430, clientY: 320 });
    assert.equal(input.x, 800); assert.equal(input.y, 450);
    rect.left = -170; rect.top = -280; rect.width = 1600; rect.height = 900;
    input._calculateTouchCoordinates({ clientX: 10, clientY: 10 });
    assert.equal(input.x, 180); assert.equal(input.y, 290);
    input._calculateTouchCoordinates({ clientX: 3000, clientY: -500 });
    assert.equal(input.x, 1599); assert.equal(input.y, 0);
});

test('automatic resolution uses the work area without applying DPR or accepting a hidden zero-size view', () => {
    const { input, element } = inputFor({ rect: { left: 0, top: 0, width: 1001, height: 765 }, width: 2000, height: 1528, dpr: 2 });
    assert.deepEqual(Array.from(input.getWindowResolution()), [1001, 765]);
    element.parentElement.clientHeight = 0;
    assert.deepEqual(Array.from(input.getWindowResolution()), [1001, 0]);
});

import { fitDesktop } from '../web/ivnc/display-fit.mjs';

test('explicit desktop fit uses the available CSS area and keeps logical size until density reaches one', () => {
    for (const [width, height, dpr, w, h, units] of [
        [390, 724, 3, 1112, 2066, 342], // portrait phone
        [760, 354, 3, 2222, 1034, 351], // landscape phone
        [1512, 824, 1, 1512, 824, 120],
        [1512, 824, 1.5, 2054, 1118, 163],
        [1512, 824, 2, 2054, 1118, 163],
        [1280, 720, 1.5, 1920, 1080, 180],
        [3840, 2160, 1, 2022, 1136, 120],
        [3840, 2160, 2, 2022, 1136, 120],
        [111, 89, 0.8, 320, 200, 120],
        [320, 200, 4, 960, 600, 360],
    ]) {
        assert.deepEqual(fitDesktop(width, height, dpr), { width: w, height: h, scale: units / 120 });
    }
});

test('even fit dimensions and scale are valid together at the pixel, logical and axis limits', () => {
    for (const w of [1, 319, 320, 321, 393, 1001, 7680, 9000])
        for (const h of [1, 200, 205, 724, 1523, 4320, 9000])
            for (const dpr of [0.5, 1, 1.29, 1.5, 2, 2.75, 3, 4]) {
                const { width, height, scale } = fitDesktop(w, h, dpr);
                assert(width <= 7680 && height <= 4320 && width * height <= 2_300_000);
                assert(width % 2 === 0 && height % 2 === 0);
                const units = Math.round(scale * 120);
                assert.equal(scale, units / 120);
                assert(scale >= 1 && scale <= 3);
                assert(width * 120 >= 320 * units && height * 120 >= 200 * units);
            }
});
