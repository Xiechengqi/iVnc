// Local-only browser coverage of the production input and preference modules.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { createServer } = require('vite'), engines = require('playwright');
const root = fileURLToPath(new URL('../web/ivnc/', import.meta.url));
const fixture = `<!doctype html><style>html,body{margin:0;overflow:hidden}video,#overlayInput{position:absolute;inset:0;width:100%;height:100%;padding:0;border:0}#overlayInput{opacity:0;touch-action:none}iframe{width:200px;height:120px;position:fixed;right:0;bottom:0}</style>
<video id="stream"></video><input id="overlayInput" readonly>
<script type="module">
import {Input} from '/lib/input2.js';
import {createGestureNavigation} from '/gesture-navigation.mjs';
import {getScrollSpeed,setScrollSpeed} from '/scroll-preference.mjs';
const video=document.querySelector('video'),el=document.querySelector('input'),messages=[],switches=[];
Object.defineProperties(video,{videoWidth:{get:()=>1280},videoHeight:{get:()=>720}});
const held=[];let hold=false;
const input=new Input(el,(message,isCurrent)=>{if(hold){held.push({message,isCurrent});return Promise.resolve(true)}messages.push(message);return true});input.attach();input.setInputCapabilities({scroll_pixels:1});
const nav=createGestureNavigation({canHandle:()=>input._viewActive, navigate:d=>{switches.push(d);input.resetScroll()}});
input.gestureNavigation=()=>nav;input._clock=()=>fixture.now;
input.onscreendoubletap=()=>fixture.doubleTaps++;
window.fixture={input,el,messages,switches,nav,getScrollSpeed,setScrollSpeed,now:1000,doubleTaps:0,hold(value){hold=value},release(){hold=false;for(const item of held.splice(0))if(!item.isCurrent||item.isCurrent())messages.push(item.message)},
clear(){input.resetScroll();nav.reset();messages.length=0;switches.length=0},
wheel(x,y,mode=0,extras={}){el.dispatchEvent(new WheelEvent('wheel',{deltaX:x,deltaY:y,deltaMode:mode,clientX:60,clientY:60,bubbles:true,cancelable:true,...extras}))},
touch(type, points, time) {
    if (time !== undefined) fixture.now = time;
    // WebKit exposes Touch but requires its document factories for both a
    // point and the TouchList passed to TouchEvent. Chromium accepts arrays.
    const factory = document.createTouch && document.createTouchList;
    const list = items => factory ? document.createTouchList(...items) : items;
    const touches = list(points.map((p, i) => factory
        ? document.createTouch(window, el, p.id ?? i, p.x, p.y, p.x, p.y)
        : new Touch({ identifier:p.id ?? i, target:el, clientX:p.x, clientY:p.y })));
    const active = type === 'touchend' || type === 'touchcancel' ? list([]) : touches;
    el.dispatchEvent(new TouchEvent(type, {
        bubbles:true, cancelable:true, touches:active, targetTouches:active, changedTouches:touches,
    }));
},
// A primary pointer is delivered before its corresponding touch event.
finger(type, x, y, time = fixture.now) {
    fixture.now = time;
    const pointer = {start:'down',move:'move',end:'up',cancel:'cancel'}[type];
    el.dispatchEvent(new PointerEvent('pointer'+pointer, {
        pointerType:'touch',isPrimary:true,clientX:x,clientY:y,bubbles:true,cancelable:true,
    }));
    fixture.touch('touch'+type,[{x,y}]);
},
tap(x=120, y=104) {
    fixture.finger('start',x,y);
    fixture.finger('end',x,y);
},
flick() {
    const {finger,now} = fixture;
    // 24 px in 64 ms leaves exactly 10 wheel pixels after 900 ms.
    finger('start',120,80,now);
    finger('move',120,92,now+20);
    finger('move',120,104,now+84);
    finger('end',120,104,now+90);
    input.scrollInput.flush();
},
interruptFlick(elapsed = 300) {
    fixture.flick();
    messages.length = 0;
    fixture.finger('start',120,104,fixture.now+elapsed);
},
frame(){const frame=document.createElement('iframe');frame.src='/__scroll-child';document.body.appendChild(frame)},
hidden(value){Object.defineProperty(document,'hidden',{configurable:true,value});document.dispatchEvent(new Event('visibilitychange'))}};
</script>`;
const wheelMessages = view => view.evaluate(() => fixture.messages.filter(m => /^(i,\d+,)?w2?,/.test(m)));
const settle = view => view.waitForTimeout(30);
async function touchClock(page, trackpad = false) {
    // fixture.now drives the release curve. Advance pending clicks and frames
    // separately so even a delayed trackpad click is observable without sleeping.
    const time = Date.now();
    await page.clock.install({time});
    await page.clock.pauseAt(time + 1000);
    await page.evaluate(enabled => fixture.input.setTrackpadMode(enabled), trackpad);
}

function assertScroll(messages, origin, dx, dy) {
    assert.equal(messages.length, 2, JSON.stringify(messages));
    assert.equal(messages[0], `m,${origin},0,0`);
    const [wheel, x, y] = messages[1].split(',');
    assert.equal(wheel, 'w2');
    assert(Math.abs(x - dx) < .047 && Math.abs(y - dy) < .047, messages[1]);
}

// The press timer and the event times advance together.
async function hold(page, ms) {
    await page.clock.runFor(ms);
    await page.evaluate(ms => { fixture.now += ms; }, ms);
}

const slowTapCases = [
    ['a release before the long press is one left click, later one right click', async page => {
        for (const [ms,button] of [[60,1],[249,1],[250,1],[400,1],[749,1],[750,4],[900,4]]) {
            await page.evaluate(() => { fixture.messages.length = 0; fixture.finger('start',120,104); });
            await hold(page, ms);
            await page.evaluate(() => fixture.finger('end',120,104));
            await hold(page, 1000);
            assert.deepEqual(await page.evaluate(() => fixture.messages),
                [`m,120,104,${button},0`,'m,120,104,0,0'], ms+' ms');
        }
    }],
    ['a slow tap allows a tremor but not 12 pixels or a return after the long press was cancelled', async page => {
        for (const [path,clicks] of [
            [[[6,0]], true],
            [[[10,7]], false], // 12 px, direction still unknown
            [[[13,9],[0,0]], false], // 16 px cancels the long press
        ]) for (const ms of [60,600]) {
            await page.evaluate(path => {
                fixture.messages.length = 0;
                fixture.finger('start',120,104);
                for (const [dx,dy] of path) fixture.finger('move',120+dx,104+dy);
            }, path);
            await hold(page, ms);
            await page.evaluate(([dx,dy]) => fixture.finger('end',120+dx,104+dy), path.at(-1));
            await hold(page, 1000);
            assert.deepEqual(await page.evaluate(() => fixture.messages),
                clicks ? ['m,120,104,1,0','m,120,104,0,0'] : [], JSON.stringify([path,ms]));
        }
    }],
    ['a swipe after resting 450 ms scrolls or drags without a click', async page => {
        await page.evaluate(() => fixture.finger('start',120,104));
        await hold(page, 450);
        const scroll = await page.evaluate(() => {
            fixture.finger('move',120,152);
            fixture.finger('end',120,152,fixture.now+200);
            fixture.input.scrollInput.flush();
            return fixture.messages.splice(0);
        });
        assertScroll(scroll, '120,104', 0, -120);
        await page.evaluate(() => fixture.finger('start',120,104));
        await hold(page, 450);
        await page.evaluate(() => {
            fixture.finger('move',160,104);
            fixture.finger('end',160,104);
        });
        await hold(page, 1000);
        const drag = await page.evaluate(() => fixture.messages.map(m => m.split(',')));
        assert(drag.every(([type,x,y]) => type === 'm' && x === '160' && y === '104'), JSON.stringify(drag));
        // One press, then the release. Repeated positions keep the same button.
        assert.match(drag.map(m => m[3]).join(''), /^1+0+$/);
    }],
    ['a finger that stopped a flick never clicks on a slow release', async page => {
        for (const ms of [60,400,700]) {
            await page.evaluate(() => { fixture.now += 2000; fixture.interruptFlick(); });
            await hold(page, ms);
            await page.evaluate(() => fixture.finger('end',120,104));
            await hold(page, 1000);
            assert.deepEqual(await page.evaluate(() => fixture.messages), [], ms+' ms');
        }
    }],
    ['a cancelled touch, view change or detach drops the slow tap', async page => {
        for (const action of ['touchcancel','cancelTouch','view','detach']) {
            await page.evaluate(() => fixture.finger('start',120,104));
            await hold(page, 200);
            await page.evaluate(action => {
                const {input} = fixture;
                if (action === 'touchcancel') fixture.finger('cancel',120,104);
                if (action === 'cancelTouch') input.cancelTouch();
                if (action === 'view') { input.setViewActive(false); input.setViewActive(true); }
                if (action === 'detach') { input.detach(); input.attach(); }
            }, action);
            await hold(page, 200);
            if (action !== 'touchcancel') await page.evaluate(() => fixture.finger('end',120,104));
            await hold(page, 1000);
            assert.deepEqual(await page.evaluate(() => fixture.messages.splice(0).filter(m => m !== 'kr')), [], action);
        }
    }],
    ['two slow taps are two separate clicks', async page => {
        for (const x of [120,122]) {
            await page.evaluate(x => fixture.finger('start',x,104), x);
            await hold(page, 500);
            await page.evaluate(x => fixture.finger('end',x,104), x);
            await hold(page, 30); // The next touch releases the first click.
        }
        await hold(page, 1000);
        assert.deepEqual(await page.evaluate(() => fixture.messages),
            ['m,120,104,1,0','m,120,104,0,0','m,122,104,1,0','m,122,104,0,0']);
        assert.equal(await page.evaluate(() => fixture.doubleTaps), 0);
    }],
].map(([title, run]) => ['touch – ' + title, async page => {
    await touchClock(page);
    await run(page);
}]);

function oneFingerCases(trackpad) {
    const mode = trackpad ? 'trackpad' : 'touch';
    const pointer = trackpad ? 'm2,0,0' : 'm,120,104';
    const click = [pointer+',1,0', pointer+',0,0'];
    const cases = [
        ['a tap finishes before an immediate drag and cannot release it later', async page => {
            await page.evaluate(() => fixture.tap());
            if (trackpad) await page.clock.runFor(200); // Wait for the delayed press.
            await page.evaluate(() => {
                fixture.finger('start',160,104);
                fixture.finger('move',200,104);
            });
            await page.clock.runFor(60);
            const drag = trackpad ? ['m2,0,0,1,0','m2,40,0,1,0'] : ['m,200,104,1,0'];
            assert.deepEqual(await page.evaluate(() => fixture.messages), [...click, ...drag]);
            await page.evaluate(() => fixture.finger('end',200,104));
            assert.equal(await page.evaluate(() => fixture.messages.at(-1)), trackpad ? 'm2,0,0,0,0' : 'm,200,104,0,0');
        }],
        ['a vertical or diagonal swipe moves to the start before the wheel and does not click', async page => {
            for (const [dx,dy] of [[4,48],[14,11],[-15,-10]]) {
                const messages = await page.evaluate(([dx,dy]) => {
                    const {finger,input,messages} = fixture;
                    input.scrollInput.reset(); // Measure each direction without the previous subpixel remainder.
                    finger('start',100,100);
                    finger('move',100+dx,100+dy);
                    finger('end',100+dx,100+dy);
                    input.scrollInput.flush();
                    return messages.splice(0);
                }, [dx,dy]);
                assertScroll(messages, '100,100', -dx*2.5, -dy*2.5);
            }
            await page.clock.runFor(300);
            assert.deepEqual(await page.evaluate(() => [fixture.messages,fixture.switches]), [[],[]]);
        }],
        ['a delayed scroll decision keeps the starting point, full travel and held button mask', async page => {
            const messages = await page.evaluate(() => {
                const {finger,input} = fixture;
                input.buttonMask = 1;
                finger('start',100,100);
                finger('move',112,109);
                finger('move',112,124);
                finger('end',112,124);
                input.scrollInput.flush();
                return fixture.messages;
            });
            assert.deepEqual(messages, ['m,100,100,1,0','w2,-30,-60']);
        }],
        ['a touch stops visible inertia without clicking or starting a double tap', async page => {
            const contact = await page.evaluate(() => {
                fixture.flick();
                fixture.now += 16;
                return fixture.messages.splice(0);
            });
            assertScroll(contact, '120,80', 0, -60);
            await page.clock.runFor(24);
            const inertia = await page.evaluate(() => {
                const {finger,messages} = fixture;
                const frames = messages.splice(0);
                finger('start',120,104,fixture.now+900-16);
                finger('end',120,104,fixture.now+30);
                return frames;
            });
            assert(inertia.length > 0 && inertia.every(m => /^w2,0,-/.test(m)), JSON.stringify(inertia));
            await page.clock.runFor(260);
            assert.deepEqual(await page.evaluate(() => fixture.messages), []);
            await page.evaluate(() => {
                fixture.finger('start',120,104,fixture.now+260);
                fixture.finger('end',120,104,fixture.now+30);
            });
            await page.clock.runFor(260);
            assert.deepEqual(await page.evaluate(() => fixture.messages), click);
            assert.equal(await page.evaluate(() => fixture.doubleTaps), 0);
        }],
        ['a tap with less than 10 wheel pixels left still clicks', async page => {
            await page.evaluate(() => {
                fixture.interruptFlick(901);
                fixture.finger('end',120,104,fixture.now+30);
            });
            await page.clock.runFor(260);
            assert.deepEqual(await page.evaluate(() => fixture.messages), click);
        }],
        ['a finger that stopped a flick can keep scrolling', async page => {
            const scroll = await page.evaluate(() => {
                const {finger,input,messages} = fixture;
                fixture.interruptFlick();
                finger('move',120,56,fixture.now+30);
                finger('end',120,56,fixture.now+30);
                input.scrollInput.flush();
                return messages.splice(0);
            });
            assertScroll(scroll, '120,104', 0, 120);
        }],
        [trackpad ? 'holding after stopping a flick sends nothing, even on release'
                  : 'holding after stopping a flick right-clicks at 750 ms', async page => {
            await page.evaluate(() => fixture.interruptFlick());
            if (trackpad) {
                await page.clock.runFor(800);
                assert.deepEqual(await page.evaluate(() => fixture.messages), []);
                await page.evaluate(() => fixture.finger('end',120,104,fixture.now+800));
                await page.clock.runFor(260);
                assert.deepEqual(await page.evaluate(() => fixture.messages), []);
                return;
            }
            await page.clock.runFor(749);
            assert.deepEqual(await page.evaluate(() => fixture.messages), []);
            await page.clock.runFor(1);
            assert.deepEqual(await page.evaluate(() => fixture.messages), [pointer+',4,0']);
            await page.evaluate(() => fixture.finger('end',120,104,fixture.now+750));
            await page.clock.runFor(260);
            assert.deepEqual(await page.evaluate(() => fixture.messages), [pointer+',4,0',pointer+',0,0']);
        }],
        ['stopping a flick still allows horizontal motion and a second finger', async page => {
            const horizontal = await page.evaluate(() => {
                fixture.interruptFlick();
                fixture.finger('move',136,114);
                fixture.finger('end',136,114);
                return fixture.messages;
            });
            if (trackpad) assert.deepEqual(horizontal, ['m2,16,10,0,0']);
            else {
                assert.equal(horizontal[0], 'm,136,114,1,0');
                assert.equal(horizontal.at(-1), 'm,136,114,0,0');
            }
            await page.evaluate(() => {
                fixture.interruptFlick();
                fixture.touch('touchstart',[{id:1,x:180,y:104}]);
                const pair = [{id:0,x:120,y:80},{id:1,x:180,y:80}];
                fixture.touch('touchmove',pair);
                fixture.touch('touchend',pair);
            });
            await page.clock.runFor(800);
            assert.deepEqual(await page.evaluate(() => fixture.messages), ['w2,0,24']);
        }],
        ['cancelling a stop or resetting input leaves the next tap usable', async page => {
            for (const action of ['cancel','view','detach']) {
                await page.evaluate(action => {
                    const {input} = fixture;
                    fixture.now += 1000;
                    fixture.interruptFlick();
                    if (action === 'cancel') fixture.finger('cancel',120,104);
                    if (action === 'view') { input.setViewActive(false); input.setViewActive(true); }
                    if (action === 'detach') { input.detach(); input.attach(); input.setInputCapabilities({scroll_pixels:1}); }
                }, action);
                await page.clock.runFor(800);
                assert.deepEqual(await page.evaluate(() => fixture.messages.filter(m => m !== 'kr')), [], action);
                await page.evaluate(() => {
                    fixture.messages.length = 0;
                    fixture.finger('start',120,104,fixture.now+800);
                    fixture.finger('end',120,104,fixture.now+30);
                });
                await page.clock.runFor(260);
                assert.deepEqual(await page.evaluate(() => fixture.messages), click, action);
            }
        }],
        ['two short scrolls or horizontal swipes do not count as screen taps', async page => {
            const counts = await page.evaluate(() => {
                const {finger} = fixture, counts = [];
                for (const [dx,dy] of [[0,14],[16,10],[0,0]]) {
                    for (let i=0;i<2;i++) {
                        finger('start',100,100,fixture.now+60);
                        if (dx || dy) finger('move',100+dx,100+dy,fixture.now+10);
                        finger('end',100+dx,100+dy,fixture.now+10);
                    }
                    counts.push(fixture.doubleTaps);
                }
                return counts;
            });
            assert.deepEqual(counts, [0,0,1]);
        }],
        ['relative modes send only the wheel, never an absolute position as a delta', async page => {
            const messages = await page.evaluate(() => {
                const {finger,input,el} = fixture;
                for (const locked of [false,true]) {
                    input.mouseRelative = !locked;
                    Object.defineProperty(document,'pointerLockElement',{configurable:true,value:locked ? el : null});
                    finger('start',100,100);
                    finger('move',100,148);
                    finger('end',100,148);
                    input.scrollInput.flush();
                }
                return fixture.messages;
            });
            assert.deepEqual(messages, ['w2,0,-120','w2,0,-120']);
        }],
    ];
    return cases.map(([title, run]) => [mode + ' – ' + title, async page => {
        await touchClock(page, trackpad);
        await run(page);
    }]);
}

const cases = [
    ['pixels, line/page units and subpixels keep their normalized distance', async page => {
        await page.evaluate(() => { fixture.wheel(0, .25); fixture.wheel(0, 1.5); }); await settle(page);
        assert.deepEqual(await wheelMessages(page), ['w2,0,1.734375']);
        await page.evaluate(() => { fixture.clear(); fixture.wheel(0, 2, 1); }); await settle(page);
        assert.deepEqual(await wheelMessages(page), ['w2,0,48']);
        await page.evaluate(() => { fixture.clear(); fixture.wheel(0, .5, 2); }); await settle(page);
        assert.deepEqual(await wheelMessages(page), ['w2,0,360']);
    }],
    ['ambiguous motion returns its reserved deltas before vertical scrolling', async page => {
        await page.evaluate(() => { fixture.wheel(4,4); fixture.wheel(4,50); }); await settle(page);
        const total=(await wheelMessages(page))[0].split(',').slice(1).map(Number);
        assert(Math.abs(total[0]-8)<.047 && Math.abs(total[1]-54)<.047);
        await page.evaluate(() => { fixture.clear(); fixture.wheel(2,2); }); await page.waitForTimeout(110);
        assert.deepEqual(await wheelMessages(page), ['w2,1.96875,1.96875']);
    }],
    ['speed updates affect scrolling but leave horizontal navigation distance unchanged', async page => {
        for (const speed of [.25,4]) {
            await page.evaluate(speed => { fixture.clear(); fixture.setScrollSpeed(speed); fixture.wheel(0,100); }, speed); await settle(page);
            assert(Math.abs(Number((await wheelMessages(page))[0].split(',')[2])-speed*100)<.047);
            await page.evaluate(() => { fixture.clear(); fixture.wheel(35,0); fixture.wheel(35,0); fixture.wheel(35,0); }); await settle(page);
            assert.deepEqual(await wheelMessages(page), []);
            assert.deepEqual(await page.evaluate(() => fixture.switches), [1]);
        }
    }],
    ['two-finger motion accumulates one-pixel and fractional deltas on both axes', async page => {
        await page.evaluate(() => { fixture.input.gestureNavigation=null; for(let i=0;i<8;i++)fixture.input._handleTwoFingerScroll(.25,-1); }); await settle(page);
        const total=(await wheelMessages(page))[0].split(',').slice(1).map(Number);
        assert(Math.abs(total[0]+2)<.047 && Math.abs(total[1]-8)<.047);
    }],
    ['a one-finger movement under the threshold sends no button until a stationary tap clicks the start point', async page => {
        await touchClock(page);
        await page.evaluate(() => { fixture.clear(); fixture.touch('touchstart',[{x:80,y:80}]); fixture.touch('touchmove',[{x:86,y:84}]); });
        assert.deepEqual(await page.evaluate(() => fixture.messages), []);
        await page.evaluate(() => fixture.touch('touchend',[{x:86,y:84}]));
        await page.clock.runFor(49);
        assert.deepEqual(await page.evaluate(() => fixture.messages), ['m,80,80,1,0']);
        await page.clock.runFor(1);
        const held=await page.evaluate(() => fixture.messages);
        assert.deepEqual(held.filter(m => m.startsWith('m,')).map(m => m.split(',').slice(1,4).join(',')), ['80,80,1','80,80,0']);
        assert.deepEqual(await wheelMessages(page), []);
    }],
    ['taps 30 ms apart send two clicks and one screen double tap', async page => {
        await touchClock(page);
        await page.evaluate(() => fixture.tap());
        await page.clock.runFor(30);
        await page.evaluate(() => { fixture.now += 30; fixture.tap(122,105); });
        await page.clock.runFor(30);
        const presses = ['m,120,104,1,0','m,120,104,0,0','m,122,105,1,0'];
        assert.deepEqual(await page.evaluate(() => fixture.messages), presses);
        await page.clock.runFor(30);
        assert.deepEqual(await page.evaluate(() => fixture.messages), [...presses,'m,122,105,0,0']);
        assert.equal(await page.evaluate(() => fixture.doubleTaps), 1);
    }],
    ['cancelTouch releases a held tap immediately and only once', async page => {
        await touchClock(page);
        await page.evaluate(() => fixture.tap());
        await page.clock.runFor(20);
        assert.deepEqual(await page.evaluate(() => fixture.messages), ['m,120,104,1,0']);
        await page.evaluate(() => fixture.input.cancelTouch());
        const click = ['m,120,104,1,0','m,120,104,0,0'];
        assert.deepEqual(await page.evaluate(() => fixture.messages), click);
        await page.clock.runFor(60);
        assert.deepEqual(await page.evaluate(() => fixture.messages), click);
    }],
    ...[false, true].flatMap(oneFingerCases),
    ...slowTapCases,
    ['a one-finger horizontal swipe still drags and a second finger leaves one-finger scrolling', async page => {
        await page.evaluate(() => { fixture.clear(); fixture.touch('touchstart',[{x:40,y:40}]); fixture.touch('touchmove',[{x:80,y:46}]); fixture.touch('touchend',[{x:80,y:46}]); });
        const drag=await page.evaluate(() => fixture.messages);
        assert.equal(drag[0], 'm,80,46,1,0');
        assert.equal(drag.at(-1), 'm,80,46,0,0');
        assert.deepEqual(await wheelMessages(page), []);
        await page.evaluate(() => { fixture.clear(); fixture.touch('touchstart',[{id:1,x:100,y:80}]); fixture.touch('touchmove',[{id:1,x:100,y:120}]); fixture.touch('touchstart',[{id:1,x:100,y:120},{id:2,x:160,y:120}]); fixture.touch('touchmove',[{id:1,x:100,y:150},{id:2,x:160,y:150}]); fixture.touch('touchend',[{id:1,x:100,y:150},{id:2,x:160,y:150}]); });
        await page.evaluate(() => fixture.input.scrollInput.flush());
        const messages=await page.evaluate(() => fixture.messages);
        assertScroll(messages, '100,80', 0, -130);
    }],
    ['two-finger scrolling and horizontal switching stay on the existing gesture', async page => {
        await page.evaluate(() => { fixture.clear(); fixture.touch('touchstart',[{id:1,x:90,y:90},{id:2,x:150,y:90}]); fixture.touch('touchmove',[{id:1,x:90,y:114},{id:2,x:150,y:114}]); fixture.touch('touchend',[{id:1,x:90,y:114},{id:2,x:150,y:114}]); });
        await settle(page);
        const scrolled=(await wheelMessages(page))[0].split(',').slice(1).map(Number);
        assert(Math.abs(scrolled[0])<.047 && Math.abs(scrolled[1]+24)<.047);
        await page.evaluate(() => { fixture.clear(); fixture.touch('touchstart',[{id:1,x:40,y:200},{id:2,x:100,y:200}]); fixture.touch('touchmove',[{id:1,x:58,y:200},{id:2,x:118,y:200}]); fixture.touch('touchmove',[{id:1,x:168,y:204},{id:2,x:228,y:204}]); fixture.touch('touchend',[{id:1,x:168,y:204},{id:2,x:228,y:204}]); });
        await settle(page);
        assert.deepEqual(await wheelMessages(page), []);
        assert.deepEqual(await page.evaluate(() => fixture.switches), [-1]);
    }],
    ['a slow one-finger release stops and a fast release keeps decaying', async page => {
        await touchClock(page);
        await page.evaluate(() => {
            const {finger} = fixture;
            finger('start',120,80,1000);
            finger('move',120,140,1300);
            finger('end',120,140,1600);
        });
        await page.clock.runFor(80);
        assertScroll(await page.evaluate(() => fixture.messages), '120,80', 0, -150);
        await page.evaluate(() => {
            fixture.clear();
            fixture.flick();
            fixture.messages.length = 0;
            fixture.now += 16;
        });
        await page.clock.runFor(24);
        await page.evaluate(() => { fixture.now += 600; });
        await page.clock.runFor(16);
        await page.evaluate(() => { fixture.now += 900; });
        await page.clock.runFor(80);
        const frames = await page.evaluate(() => fixture.messages);
        assert.equal(frames.length, 2);
        assert(frames.every(m => /^w2,0,-/.test(m)));
        assert(Number(frames[0].split(',')[2]) < Number(frames[1].split(',')[2]));
    }],
    ['trackpad travel of 10 pixels rules out a tap even before the direction is known', async page => {
        await touchClock(page, true);
        for (const [dx,dy] of [[12,9],[6,8]]) {
            await page.evaluate(([dx,dy]) => {
                fixture.finger('start',120,104);
                fixture.finger('move',120+dx,104+dy);
                fixture.finger('end',120+dx,104+dy);
            }, [dx,dy]);
            await page.clock.runFor(260);
            assert.deepEqual(await page.evaluate(() => fixture.messages), []);
        }
    }],
    ['a queued wheel is sent before pointer moves, buttons and modifier release', async page => {
        await page.evaluate(() => { fixture.wheel(0,10); fixture.input.send('ku,65507'); });
        const messages=await page.evaluate(() => fixture.messages);
        assert(Math.abs(Number(messages[0].split(',')[2])-10)<.047); assert.equal(messages[1],'ku,65507');
    }],
    ['view, overlay, geometry, blur, page hide and detach cancel pending wheel input', async page => {
        for (const action of ['view','overlay','geometry','blur','hide','pagehide','detach']) {
            await page.evaluate(action => {
                fixture.clear(); fixture.wheel(0,100);
                const i=fixture.input;
                if(action==='view')i.setViewActive(false);
                if(action==='overlay')window.dispatchEvent(new Event('ivnc-overlay-interaction'));
                if(action==='geometry')i.setDisplayState(null);
                if(action==='blur')window.dispatchEvent(new Event('blur'));
                if(action==='hide')fixture.hidden(true);
                if(action==='pagehide')window.dispatchEvent(new PageTransitionEvent('pagehide'));
                if(action==='detach')i.detach();
            }, action); await settle(page);
            assert.deepEqual(await wheelMessages(page), [], action);
            await page.evaluate(() => {fixture.hidden(false);fixture.input.setViewActive(true);if(!fixture.input.inputAttached){fixture.input.attach();fixture.input.setInputCapabilities({scroll_pixels:1})}});
        }
    }],
    ['legacy fallback retains fractions and capability negotiation restores precise input', async page => {
        await page.evaluate(() => { fixture.input.setInputCapabilities(null); for(let i=0;i<48;i++)fixture.wheel(0,.25); }); await settle(page);
        assert.deepEqual(await wheelMessages(page), ['w,0,1']);
        await page.evaluate(() => { fixture.messages.length=0; fixture.wheel(0,.25); }); await settle(page);
        assert.deepEqual(await wheelMessages(page), []);
        await page.evaluate(() => fixture.input.setInputCapabilities({scroll_pixels:1})); await settle(page);
        assert.deepEqual(await wheelMessages(page), ['w2,0,0.234375']);
    }],
    ['scroll already held in an ordered paste queue cannot reach a later local window', async page => {
        await page.evaluate(()=>{fixture.hold(true);fixture.wheel(0,120);fixture.input.scrollInput.flush()});
        assert.deepEqual(await wheelMessages(page),[]);
        await page.evaluate(()=>{fixture.input.resetScroll();fixture.release()});
        assert.deepEqual(await wheelMessages(page),[]);
        await page.evaluate(()=>{fixture.wheel(0,120);fixture.input.scrollInput.flush()});
        assert.deepEqual(await wheelMessages(page),['w2,0,120']);
    }],
    ['preferences reach existing/new iframes, reload and another tab on the same site', async page => {
        await page.evaluate(() => fixture.frame());
        const frame = page.frames().find(f => f !== page.mainFrame());
        await frame.waitForFunction(() => !!window.fixture);
        await page.evaluate(() => fixture.setScrollSpeed(2.5));
        assert.equal(await frame.evaluate(() => fixture.getScrollSpeed()), 2.5);
        await frame.evaluate(() => fixture.wheel(0,10)); await settle(frame);
        assert.deepEqual(await wheelMessages(frame), ['w2,0,24.984375']);
        const other=await page.context().newPage();
        try {
            await other.goto(page.url()); await other.waitForFunction(() => !!window.fixture);
            assert.equal(await other.evaluate(() => fixture.getScrollSpeed()), 2.5);
            await other.evaluate(() => fixture.setScrollSpeed(.5));
            await page.waitForFunction(() => fixture.getScrollSpeed()===.5);
            assert.equal(await frame.evaluate(() => fixture.getScrollSpeed()), .5);
        } finally { await other.close(); }
        await page.reload(); await page.waitForFunction(() => !!window.fixture);
        assert.equal(await page.evaluate(() => fixture.getScrollSpeed()), .5);
        await page.evaluate(() => fixture.frame());
        await page.frames().find(f=>f!==page.mainFrame()).waitForFunction(() => window.fixture?.getScrollSpeed()===.5);
    }],
    ['blocked storage keeps live parent/iframe preferences functional', async page => {
        await page.evaluate(() => {
            Object.defineProperty(window,'localStorage',{configurable:true,get(){throw Error('blocked')}});
            fixture.setScrollSpeed(3); fixture.frame();
        });
        const frame = page.frames().find(f=>f!==page.mainFrame()); await frame.waitForFunction(()=>!!window.fixture);
        assert.equal(await frame.evaluate(()=>fixture.getScrollSpeed()),3);
        await frame.evaluate(()=>fixture.setScrollSpeed(2));
        assert.equal(await page.evaluate(()=>fixture.getScrollSpeed()),2);
    }],
    ['malformed stored values restore the normal default and separate browsers stay independent', async page => {
        await page.evaluate(()=>localStorage.setItem('ivnc.scroll-speed.v1','Infinity'));
        await page.reload();await page.waitForFunction(()=>!!window.fixture);
        assert.equal(await page.evaluate(()=>fixture.getScrollSpeed()),1);
        await page.evaluate(()=>fixture.setScrollSpeed(4));
        const context=await page.context().browser().newContext();
        try {
            const other=await context.newPage();await other.goto(page.url());await other.waitForFunction(()=>!!window.fixture);
            assert.equal(await other.evaluate(()=>fixture.getScrollSpeed()),1);
        }finally{await context.close()}
        assert.equal(await page.evaluate(()=>fixture.getScrollSpeed()),4);
    }],
];

await test('scroll interactions', async t => {
    const work=mkdtempSync(path.join(tmpdir(),'ivnc-scroll-test-'));
    const server=await createServer({root,configFile:false,cacheDir:path.join(work,'vite'),logLevel:'error',optimizeDeps:{noDiscovery:true,include:[]},server:{host:'127.0.0.1',port:0,hmr:false},plugins:[{name:'scroll-fixture',configureServer(server){server.middlewares.use((req,res,next)=>{if(!req.url.startsWith('/__scroll'))return next();res.setHeader('Content-Type','text/html');res.end(fixture)})}}]});
    try {
        await server.listen(); const url=`http://127.0.0.1:${server.httpServer.address().port}/__scroll`;
        for(const name of (process.env.BROWSERS||'chromium,webkit').split(',')) await t.test(name,async t=>{
            const browser=await engines[name].launch({headless:true,...(name==='chromium'&&process.env.CHROME_BIN?{executablePath:process.env.CHROME_BIN}:{})});
            try {for(const [title,run] of cases) await t.test(title,async()=>{
                const context=await browser.newContext({viewport:{width:1280,height:720},deviceScaleFactor:2});
                const page=await context.newPage(),errors=[];page.on('pageerror',e=>errors.push(e.message));context.setDefaultTimeout(7000);
                try{await page.goto(url);await page.waitForFunction(()=>!!window.fixture);await run(page);assert.deepEqual(errors,[])}finally{await context.close()}
            })}finally{await browser.close()}
        });
    }finally{await server.close();rmSync(work,{recursive:true,force:true})}
});
