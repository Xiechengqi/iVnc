// Real layout and native input in Chromium/WebKit, using production modules.
import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { createServer } = require('vite'), engines = require('playwright');
const root = fileURLToPath(new URL('../web/ivnc/', import.meta.url));
// Exercise the desktop's actual CSS, including the root height calculation.
// An independent inset-only fixture can hide stale --ivnc-visible-height bugs.
const desktopStyles = readFileSync(path.join(root, 'ivnc-wr-core.js'), 'utf8')
    .match(/function InitUI\(\) \{[\s\S]*?style\.textContent = `([\s\S]*?)`;/)[1];
const fixture = `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1"><link rel="stylesheet" href="/toolbar.css">
<style>
${desktopStyles}
#toolbar{height:36px;background:#333}
</style>
<div id="app"><div class="video-container"><video id="stream"></video><div id="overlayInput"></div></div></div><div id="toolbar" class="taskbar ivnc-toolbar pinned"></div>
<script type="module">
import { createViewport } from '/viewport.js';
import { createToolbarVisibility } from '/toolbar-visibility.js';
import { Input } from '/lib/input2.js';
const root=document.querySelector('#app'),container=document.querySelector('.video-container'),video=document.querySelector('video'),overlay=document.querySelector('#overlayInput'),toolbar=document.querySelector('#toolbar');
let width=1280,height=720,pinned=true,pendingFrame;
Object.defineProperties(video,{videoWidth:{get:()=>width},videoHeight:{get:()=>height}});
video.requestVideoFrameCallback=cb=>{pendingFrame=cb};
const messages=[],changes=[];
const input=new Input(overlay,m=>messages.push(m));
let viewport,interacting=false;
const visibility=createToolbarVisibility({element:toolbar,pinned,onChange:()=>viewport?.layout(),interacting:()=>interacting});
viewport=createViewport({root,container,video,overlay,toolbar,isToolbarReserved:()=>visibility.isReserved(),embedded:false,
 cancelTouch:()=>input.cancelTouch(),onChange:({changed})=>{changes.push(changed);input.resize()}});
input.attach();
input.setDisplayState({protocol:1,revision:1,desktop:{width:1920,height:1080},encoded:{width:1280,height:720}});
window.fixture={input,viewport,visibility,messages,changes,container,video,overlay,
 pin(value){pinned=value;visibility.setPinned(value);viewport.layout()},
 interact(value){interacting=value},
 frame(w,h){width=w;height=h;video.dispatchEvent(new Event('resize'));pendingFrame?.()},
 clear(){messages.length=0},
 bounds(){const r=n=>{const b=n.getBoundingClientRect();return {left:b.left,top:b.top,bottom:b.bottom,width:b.width,height:b.height}};return {video:r(video),input:r(overlay),area:r(container),bar:r(toolbar),scroll:[container.scrollLeft,container.scrollTop]}}
};
</script>`;

const pointer = page => page.evaluate(() => fixture.messages.filter(m => /^(i,|m,|m2,|w,)/.test(m)));
const bounds = page => page.evaluate(() => fixture.bounds());
const nextLayout = page => page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
const hiddenToolbar = page => page.waitForFunction(()=>!fixture.visibility.isReserved());
const shownToolbar = page => page.waitForFunction(()=>new DOMMatrixReadOnly(getComputedStyle(document.querySelector('#toolbar')).transform).m42===0);
const sameRect = (actual, expected) => {
    for (const key of Object.keys(expected)) assert(Math.abs(actual[key]-expected[key])<0.1, `${key}: ${actual[key]} vs ${expected[key]}`);
};

// Exercise the wire decoder too, including the optional bitmap density.
async function cursorFixture(page) {
    await page.evaluate(async () => {
        const { WebRTCDemo } = await import('/lib/webrtc.js');
        const { input, overlay } = fixture;
        const rtc = Object.create(WebRTCDemo.prototype);
        let painted;
        rtc.oncursorchange = data => { painted = input.updateServerCursor(data); };
        rtc.ondisplaystate = data => input.setDisplayState(data);
        const receive = (type, data) => rtc._onPeerDataChannelMessage({data:type + ',' + JSON.stringify(data)});
        fixture.scale = scale => receive('display', {...input.displayState, scale, revision:input.displayState.revision + 1});
        fixture.bitmap = (width, height, hotx, hoty, scale) => {
            const png = document.createElement('canvas');
            png.width = width; png.height = height;
            png.getContext('2d').fillRect(0, 0, width, height);
            fixture.url = png.toDataURL();
            receive('cursor', {handle:1, curdata:fixture.url.split(',')[1], hotx, hoty, scale});
            return painted;
        };
        fixture.cursor = () => getComputedStyle(overlay).cursor.replace(fixture.url, 'PNG');
    });
}

async function phone(page, mode = 'fit') {
    await page.setViewportSize({width:390,height:844});
    await nextLayout(page);
    await page.evaluate(async mode => {
        const {createGestureNavigation} = await import('/gesture-navigation.mjs');
        const {setLang} = await import('/lib/i18n.js?v=1');
        setLang('zh');
        const {input,viewport,messages,changes} = fixture;
        const nav = createGestureNavigation({canHandle:()=>true, navigate:dir=>messages.push('switch,'+dir)});
        input.gestureNavigation = () => nav;
        input.setDisplayState({...input.displayState,desktop:{width:1280,height:720}});
        input.setInputCapabilities({scroll_pixels:1});
        viewport.mode(mode);
        changes.length = messages.length = 0;
        // Hold each contact's original target, including a second finger on a black bar.
        const active = new Map(), factory = document.createTouch && document.createTouchList;
        const list = items => factory ? document.createTouchList(...items) : items;
        function touch(type,...points) {
            const changed = points.map(([identifier,clientX,clientY]) => {
                const previous = active.get(identifier);
                if (type === 'end' || type === 'cancel') {
                    active.delete(identifier);
                    return previous;
                }
                const target = previous?.target || document.elementFromPoint(clientX,clientY);
                const point = factory ? document.createTouch(window,target,identifier,clientX,clientY,clientX,clientY)
                    : new Touch({identifier,clientX,clientY,target});
                active.set(identifier,point);
                return point;
            });
            const target = changed[0].target, all = [...active.values()];
            const event = new TouchEvent('touch'+type,{bubbles:true,cancelable:true,touches:list(all),
                targetTouches:list(all.filter(t=>t.target===target)),changedTouches:list(changed)});
            target.dispatchEvent(event);
            return event.defaultPrevented;
        }
        const pair = (d,x=195,y=404) => [[1,x-d/2,y],[2,x+d/2,y]];
        const start = (...args) => pair(...args).forEach(p=>touch('start',p));
        const move = (...args) => touch('move',...pair(...args));
        const end = () => touch('end',[1],[2]);
        Object.assign(fixture,{touch,start,move,end,setLang, pinch(from,to) { start(from); move(to); end(); }});
    },mode);
}

async function clock(page) {
    const time = Date.now();
    await page.clock.install({time});
    await page.clock.pauseAt(time + 1000);
}

async function tapPicture(page, x, y) {
    const {video,input} = await bounds(page);
    sameRect(video,input);
    const px = Math.round((x-video.left)*1280/video.width), py = Math.round((y-video.top)*720/video.height);
    await page.evaluate(()=>fixture.clear());
    await page.touchscreen.tap(x,y);
    await page.waitForFunction(()=>fixture.messages.length>=2);
    const messages = await pointer(page);
    assert.equal(messages.length,2);
    for (const [index,message] of messages.entries()) {
        const [, ,type,mx,my,button] = message.split(',');
        assert.equal(type,'m');
        assert.equal(+button,1-index);
        assert(Math.abs(mx-px)<=2 && Math.abs(my-py)<=2, JSON.stringify({messages,px,py}));
    }
}

const cases = [
    ...['fit','fill'].map(mode=>['phone pinch maps taps before and after pan and rotation in '+mode, async page => {
        await phone(page,mode);
        await tapPicture(page,83,373);
        await page.evaluate(()=>{fixture.clear();fixture.pinch(100,250)});
        sameRect((await bounds(page)).video,{width:975});
        assert.deepEqual(await page.evaluate(()=>fixture.messages),[]);
        await tapPicture(page,297,448);
        await page.evaluate(()=>{
            fixture.clear();
            fixture.pinch(100,180); // capped at 4x
            fixture.start(80); fixture.move(80,75,370); fixture.end();
        });
        const {video:v} = await bounds(page);
        sameRect(v,{width:1560,left:-705});
        assert.deepEqual(await page.evaluate(()=>fixture.messages),[]);
        const changes=await page.evaluate(()=>fixture.changes);
        assert(changes.length && !changes.includes(true));
        await tapPicture(page,154,320);
        await page.evaluate(()=>{
            fixture.container.style.display='none'; fixture.viewport.layout();
        });
        assert.equal((await bounds(page)).area.width,0);
        await page.evaluate(()=>{fixture.container.style.display='';fixture.viewport.layout()});
        sameRect((await bounds(page)).video,v);
        await page.setViewportSize({width:844,height:390}); await nextLayout(page);
        const rotated=await bounds(page);
        assert(Math.abs((422-rotated.video.left)/rotated.video.width-(195-v.left)/v.width)<.001);
        sameRect(rotated.video,{height:4*354});
        await tapPicture(page,699,244);
        await page.evaluate(()=>{fixture.frame(720,1280);document.querySelector('#toolbar').style.height='80px'});
        await nextLayout(page);
        const {area,video,input}=await bounds(page);
        sameRect(input,video);
        if(mode==='fit') sameRect(video,{left:(area.width-video.width)/2});
        else assert(video.left<=0 && video.left+video.width>=area.width);
        assert(video.top<=0 && video.bottom>=area.bottom);
    }]),
    ['phone slow taps click at normal size and while zoomed', async page => {
        await phone(page);
        await clock(page);
        for (const zoomed of [false,true]) {
            if (zoomed) await page.evaluate(()=>{fixture.pinch(100,200);fixture.clear()});
            for (const ms of [60,400,700]) {
                await page.evaluate(()=>fixture.touch('start',[1,195,404]));
                await page.clock.runFor(ms);
                await page.evaluate(()=>fixture.touch('end',[1]));
                await page.clock.runFor(1000);
                assert.deepEqual(await page.evaluate(()=>fixture.messages.splice(0)),
                    ['i,1,m,640,360,1,0','i,1,m,640,360,0,0'], JSON.stringify({zoomed,ms}));
            }
        }
    }],
    ['phone fingers that were down together never click, however they lift', async page => {
        await phone(page);
        await clock(page);
        const a=[1,145,404], b=[2,245,404], c=[3,195,440], bar=[2,195,530], thumb=[9,100,826];
        // Arrays are touchstarts, 'pair' is two at once, numbers are lifted fingers.
        for (const steps of [
            [a,b,2,1], [a,b,1,2], ['pair',2,1], [a,bar,2,1], [a,bar,1,2],
            [a,b,c,3,2,1], [a,b,c,1,2,3], [a,bar,c,2,3,1], [bar,a,c,3,1,2],
            [bar,a,[4,195,560],4,1,2], // another bar finger joins a picture finger
            // A new toolbar contact must not make the remaining finger count as alone.
            [a,b,c,3,2,thumb,1,9],
            // The first finger is still down after its touch was dropped.
            [a,'cancelTouch',b,2,1],
        ]) for (const wait of [20,120]) {
            for (const step of steps) {
                await page.evaluate(step=>{
                    if (step==='cancelTouch') fixture.input.cancelTouch();
                    else if (step==='pair') fixture.touch('start',[1,145,404],[2,245,404]);
                    else if (Array.isArray(step)) fixture.touch('start',step);
                    else fixture.touch('end',[step]);
                },step);
                await page.clock.runFor(wait);
            }
            await page.clock.runFor(1000);
            const title=JSON.stringify({steps,wait});
            assert.deepEqual((await page.evaluate(()=>fixture.messages.splice(0))).filter(m=>m!=='kr'),[],title);
            // The next finger alone is a tap again, also beside a resting toolbar thumb.
            await page.evaluate(thumb=>{fixture.touch('start',thumb);fixture.clear();fixture.touch('start',[1,195,404])},thumb);
            await page.clock.runFor(400);
            await page.evaluate(()=>fixture.touch('end',[1]));
            await page.clock.runFor(1000);
            assert.deepEqual(await page.evaluate(()=>{fixture.touch('end',[9]);return fixture.messages.splice(0)}),
                ['i,1,m,640,360,1,0','i,1,m,640,360,0,0'],title);
        }
    }],
    ['phone taps work beside a thumb resting in the black bar', async page => {
        await phone(page);
        await clock(page);
        const start=(...p)=>page.evaluate(p=>fixture.touch('start',p),p), end=id=>page.evaluate(id=>fixture.touch('end',[id]),id);
        const sent=async(button,title)=>{
            await page.clock.runFor(1000);
            assert.deepEqual(await page.evaluate(()=>fixture.messages.splice(0)),
                button ? [`i,1,m,640,360,${button},0`,'i,1,m,640,360,0,0'] : [],title);
        };
        for (const [ms,button] of [[60,1],[400,1],[750,4]]) {
            await start(2,195,530);
            await page.clock.runFor(1000);
            for (const round of [1,2]) { // The thumb stays for both touches.
                await start(1,195,404);
                await page.clock.runFor(ms);
                await end(1);
                await sent(button,`${ms} ms, touch ${round}`);
            }
            await end(2);
            await start(1,195,404); await page.clock.runFor(ms); await end(1);
            await sent(button,ms+' ms after the thumb lifted');
        }
        for (const wait of [20,200]) {
            // The thumb lifts before the tapping finger.
            await start(2,195,530); await start(1,195,404);
            await page.clock.runFor(wait); await end(2);
            await page.clock.runFor(wait); await end(1);
            await sent(1,'thumb lifts first, '+wait);
            // A thumb that joined a picture finger blocks that finger, not the next one.
            await start(1,195,404); await start(2,195,530);
            await page.clock.runFor(wait); await end(1);
            await sent(0,'thumb joins, '+wait);
            await start(1,195,404); await page.clock.runFor(wait); await end(1);
            await sent(1,'next finger beside the thumb, '+wait);
            await end(2);
        }
    }],
    ['phone pinch draws a 47 px login button at least 32 CSS pixels high at 2.5x', async page => {
        await phone(page);
        await page.evaluate(async()=>{
            const image=new Image();
            image.src=fixture.video.poster='data:image/svg+xml,'+encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" width="1280" height="720" font-family="sans-serif">
              <rect width="1280" height="720" fill="#eaf0f6"/>
              <path fill="#264660" d="M0 0h1280v56H0z"/>
              <rect x="420" y="150" width="440" height="390" rx="16" fill="white"/>
              <text x="470" y="225" font-size="28" fill="#18354c">登录报销系统</text>
              <g fill="#f7f9fb" stroke="#b9c8d4">
                <rect x="470" y="267" width="340" height="50" rx="6"/>
                <rect x="470" y="338" width="340" height="50" rx="6"/>
              </g>
              <g fill="#576b80" font-size="19"><text x="486" y="299">邮箱</text><text x="486" y="370">密码</text></g>
              <rect x="470" y="427" width="340" height="47" rx="6" fill="#1766cc"/>
              <text x="640" y="458" text-anchor="middle" fill="white" font-size="20">登录</text>
            </svg>`);
            await image.decode();
            fixture.pinch(100,250);
        });
        await nextLayout(page);
        sameRect((await bounds(page)).video,{width:975,height:548.4375});
        const png=await page.screenshot({scale:'css',path:page.context().browser().browserType().name()==='chromium'
            ? path.resolve(root,'../../target/ui/zoom-390.png') : undefined});
        // Count the blue pixels through the button, away from its lettering.
        const height=await page.evaluate(async url=>{
            const image=new Image(); image.src=url; await image.decode();
            const canvas=document.createElement('canvas'); canvas.height=image.height;
            const ctx=canvas.getContext('2d'); ctx.drawImage(image,0,0);
            const {data}=ctx.getImageData(100,0,1,image.height);
            let rows=0;
            for(let i=0;i<data.length;i+=4) if(data[i]<40 && data[i+1]<120 && data[i+2]>190) rows++;
            return rows;
        },'data:image/png;base64,'+png.toString('base64'));
        assert(height>=32 && height<=37, String(height));
    }],
    ['phone pinch holds undecided moves, follows an off-centre point and gives ties to scroll', async page => {
        await phone(page,'fill');
        const result=await page.evaluate(()=>{
            const {input,overlay,start,move,end}=fixture;
            input._clock=()=>1000;
            let moves=0;
            overlay.addEventListener('touchmove',()=>moves++);
            start(100,130,300);
            const contacts=input._activeTouches.size;
            const held=move(111,139,300);
            const width=fixture.bounds().video.width;
            move(112,140,300); end();
            return {contacts,held,width,moves};
        });
        assert.deepEqual(result,{contacts:2,held:true,width:390,moves:0});
        sameRect((await bounds(page)).video,{width:436.8,left:-5.6,top:-36});
        assert.deepEqual(await page.evaluate(()=>fixture.messages),[]);
        await page.evaluate(()=>{
            fixture.pinch(112,100);
            fixture.start(100); fixture.move(112,195,416); fixture.move(200,195,452); fixture.end();
            fixture.input.scrollInput.flush();
        });
        sameRect((await bounds(page)).video,{width:390});
        assert.deepEqual(await pointer(page),['i,1,w2,0,-48']);
    }],
    ['phone ignores a resting toolbar thumb for scrolling, pinching and lifting', async page => {
        await phone(page);
        for (const trackpad of [false,true]) {
            const result=await page.evaluate(trackpad=>{
                const {input,touch,messages,start,end}=fixture;
                input.setTrackpadMode(trackpad);
                input._clock=()=>1000;
                touch('start',[9,100,826]);
                fixture.clear();
                function scroll() {
                    touch('start',[1,195,404]); touch('move',[1,195,356]); touch('end',[1]);
                    input.scrollInput.flush();
                    return messages.splice(0);
                }
                const single=scroll();
                // Each finger moves separately. The first move is below the decision threshold.
                start(100); touch('move',[1,145,395]); touch('move',[2,245,389]); end();
                input.scrollInput.flush();
                const pair=messages.splice(0);
                fixture.pinch(100,200);
                const zoom=fixture.bounds().video.width;
                const pinch=messages.splice(0), zoomed=scroll();
                fixture.pinch(200,100);
                touch('end',[9]);
                return {single,pair,zoom,pinch,zoomed};
            },trackpad);
            const scroll = ['i,1,m,640,360,0,0','i,1,w2,0,120'];
            assert.deepEqual(result,{single:scroll,pair:['i,1,w2,0,12'],zoom:780,pinch:[],zoomed:scroll});
        }
    }],
    ['phone pinch captures the black bar and all remaining touches', async page => {
        await phone(page);
        await page.evaluate(()=>{
            fixture.touch('start',[1,195,400]);
            fixture.touch('start',[2,195,530]); // below the 219 px picture
        });
        await page.waitForTimeout(800);
        await page.evaluate(()=>{
            const {touch}=fixture;
            touch('move',[1,195,335],[2,195,595]);
            touch('end',[2]); touch('move',[1,235,335]);
        });
        await page.waitForTimeout(900);
        await page.evaluate(()=>fixture.touch('end',[1]));
        sameRect((await bounds(page)).video,{width:780});
        assert.deepEqual(await page.evaluate(()=>fixture.messages),[]);
        await tapPicture(page,215,390);
    }],
    ['phone pinch can resume, ignore a third finger, cancel and snap to 1x', async page => {
        await phone(page);
        await page.evaluate(()=>{
            const {start,move,touch}=fixture;
            start(100); move(250); touch('end',[2]); touch('move',[1,110,360]);
        });
        const before=(await bounds(page)).video;
        sameRect(before,{width:975});
        await page.evaluate(()=>{
            const {touch}=fixture;
            touch('start',[2,210,360]); touch('start',[3,320,458]);
            touch('move',[3,70,340]); touch('end',[3]); touch('move',[1,110,360],[2,210,360]);
        });
        sameRect((await bounds(page)).video,before);
        await page.evaluate(()=>{fixture.move(100,210,360);fixture.touch('cancel',[1],[2])});
        sameRect((await bounds(page)).video,{left:before.left+50});
        await page.evaluate(()=>fixture.pinch(250,104));
        sameRect((await bounds(page)).video,{width:390,left:0});
        assert.deepEqual(await page.evaluate(()=>fixture.messages),[]);
        await tapPicture(page,222,415);
    }],
    ['phone slowly separates scroll from pinch and keeps a decided gesture until release', async page => {
        await phone(page,'fill');
        for(const trackpad of [false,true]) {
            const scroll=await page.evaluate(trackpad=>{
                const {input,start,move,touch,messages}=fixture;
                input.setTrackpadMode(trackpad);
                let time=1000;
                input._clock=()=>time;
                fixture.clear(); start(100);
                for(let i=1;i<=100;i++) { time+=20; move(100+i%9,195,404-i*2); }
                touch('end',[2]); touch('end',[1]); input.scrollInput.flush();
                return messages;
            },trackpad);
            assert(scroll.every(m=>m.startsWith('i,1,w2,0,')),JSON.stringify(scroll));
            assert(Math.abs(scroll.reduce((sum,m)=>sum+Number(m.split(',')[4]),0)-200)<.05);
            sameRect((await bounds(page)).video,{width:390});
        }
        await page.evaluate(()=>{
            fixture.input.setTrackpadMode(false);
            fixture.clear(); fixture.start(100);
            for(let i=1;i<=75;i++) fixture.move(100+i*2,195+i/2,404+i/3);
            fixture.end();
        });
        await nextLayout(page);
        sameRect((await bounds(page)).video,{width:975,left:-255,top:-581});
        assert.deepEqual(await page.evaluate(()=>fixture.messages),[]);
        await tapPicture(page,182,324);
    }],
    ['phone spreading after a swipe starts cancels the reserved switch at 1x', async page => {
        await phone(page);
        for (const trackpad of [false,true]) {
            const sent=await page.evaluate(trackpad=>{
                const {input,start,move,end,messages}=fixture;
                input.setTrackpadMode(trackpad);
                input._clock=()=>1000;
                fixture.clear();
                start(100); move(100,210); move(120,305); end();
                input.scrollInput.flush();
                const lateSpread=messages.splice(0);
                start(100); move(100,210); move(100,305); end();
                return {lateSpread,parallel:messages};
            },trackpad);
            assert.deepEqual(sent,{lateSpread:[],parallel:['switch,-1']});
            sameRect((await bounds(page)).video,{width:390});
        }
    }],
    ['phone pinch keeps app switching at 1x and only one-finger scrolling while zoomed', async page => {
        await phone(page);
        const sent=await page.evaluate(()=>{
            const {start,move,end,messages,touch,input}=fixture;
            input._clock=()=>1000;
            start(100); move(100,207); move(100,306); end();
            const swipe=messages.splice(0);
            fixture.pinch(100,200);
            start(100); move(100,305); move(100,325); end();
            const pan=messages.splice(0);
            touch('start',[1,195,404]);touch('move',[1,195,356]);touch('end',[1]);
            input.scrollInput.flush();
            const scroll=messages.splice(0);
            fixture.overlay.dispatchEvent(new WheelEvent('wheel',{bubbles:true,cancelable:true,
                ctrlKey:true,clientX:195,clientY:404,deltaY:120}));
            input.scrollInput.flush();
            return {swipe,pan,scroll,wheel:messages};
        });
        assert.deepEqual(sent.swipe,['switch,-1']);
        assert.deepEqual(sent.pan,[]);
        assert.deepEqual(sent.scroll,['i,1,m,427,360,0,0','i,1,w2,0,120']);
        assert.deepEqual(sent.wheel,['i,1,w2,0,120']);
        sameRect((await bounds(page)).video,{width:780,left:-65});
    }],
    ...['fit','fill'].map(mode=>['phone zoomed taps survive repeated layouts and keyboard caret shifts in '+mode, async page => {
        await phone(page,mode);
        await page.emulateMedia({reducedMotion:'reduce'});
        await page.evaluate(()=>{
            fixture.pinch(100,250);
            fixture.start(100); fixture.move(100,117); fixture.end();
        });
        const original=(await bounds(page)).video;
        sameRect(original,{width:975,left:-370.5});
        const bottom=mode==='fit'?700:495;
        const resetScroll=await page.evaluate(bottom=>{
            const visual=Object.assign(new EventTarget(),{width:390,height:486,offsetTop:0,offsetLeft:0,scale:1});
            Object.defineProperty(window,'visualViewport',{configurable:true,value:visual});
            const {viewport,container}=fixture;
            for(let i=0;i<40;i++) {
                container.scrollLeft=80; container.scrollTop=40;
                viewport.caret([600,i%2?bottom-18:50,2,18],{width:1280,height:720},true);
                viewport.layout();
                if(container.scrollLeft || container.scrollTop) return false;
            }
            return true;
        },bottom);
        assert(resetScroll);
        await nextLayout(page);
        const {video,area,bar}=await bounds(page);
        assert(area.top<0 && bar.top===450);
        assert(Math.abs(video.top+video.height*bottom/720-(bar.top-44))<1);
        sameRect(video,{left:original.left,top:original.top+area.top,width:975});
        await tapPicture(page,98,182);
        await tapPicture(page,246,398);
        await page.evaluate(()=>fixture.viewport.caret(null));
        await nextLayout(page);
        sameRect((await bounds(page)).video,original);
        assert.deepEqual((await bounds(page)).scroll,[0,0]);
    }]),
    ['phone pinch keeps the zoomed caret above the keyboard and reset in the root', async page => {
        await phone(page);
        await page.emulateMedia({reducedMotion:'reduce'});
        const reset=page.getByRole('button',{name:'还原画面大小',exact:true});
        assert.equal(await reset.count(),0);
        await page.evaluate(()=>fixture.pinch(100,250));
        assert.equal(await reset.textContent(),'还原');
        const box=await reset.boundingBox();
        assert(box.width>=44 && box.height>=44 && box.y<=20 && box.x+box.width>=370);
        assert(await reset.evaluate(el=>el.parentElement.id==='app'));
        await page.evaluate(()=>{
            const visual=Object.assign(new EventTarget(),{width:390,height:486,offsetTop:0,offsetLeft:0,scale:1});
            Object.defineProperty(window,'visualViewport',{configurable:true,value:visual});
            fixture.viewport.caret([600,676,2,24],{width:1280,height:720},true);
        });
        await nextLayout(page);
        const {video,bar}=await bounds(page);
        assert(Math.abs(video.top+video.height*700/720-(bar.top-44))<1);
        assert.deepEqual(await reset.boundingBox(),box);
        await page.evaluate(()=>fixture.setLang('en'));
        const english=page.getByRole('button',{name:'Reset picture size',exact:true});
        assert.equal(await english.textContent(),'Reset');
        await english.tap();
        await english.waitFor({state:'hidden'});
        sameRect((await bounds(page)).video,{width:390});
        await page.evaluate(()=>{fixture.viewport.caret(null);fixture.viewport.layout();fixture.pinch(100,200)});
        await english.press('Enter');
        await english.waitFor({state:'hidden'});
        sameRect((await bounds(page)).video,{width:390});
        assert.deepEqual(await page.evaluate(()=>fixture.messages),[]);
        await page.evaluate(()=>{fixture.pinch(100,200);fixture.viewport.destroy()});
        assert.equal(await page.locator('#app button').count(),0);
        assert(await page.evaluate(()=>{
            fixture.setLang('zh');
            fixture.start(100);
            const delivered=fixture.input._activeTouches.size===2;
            fixture.end();
            return delivered;
        }));
    }],
    ['phone pinch drops a one-finger scroll before its queued wheel or fling can fire', async page => {
        await phone(page);
        await page.evaluate(()=>{
            const {touch,move,end}=fixture;
            touch('start',[1,145,365]); touch('move',[1,145,404]); fixture.clear();
            touch('start',[2,245,404]); move(200); end();
        });
        await page.waitForTimeout(100);
        sameRect((await bounds(page)).video,{width:780});
        assert.deepEqual(await page.evaluate(()=>fixture.messages),[]);
        // At 2x the second contact alone cancels scrolling, even with no layout.
        await page.evaluate(()=>{
            const {touch,end,input}=fixture;
            touch('start',[1,145,365]); touch('move',[1,145,404]); fixture.clear();
            touch('start',[2,245,404]); end(); input.scrollInput.flush();
        });
        assert.deepEqual(await page.evaluate(()=>fixture.messages),[]);
    }],
    ['phone pinch clears keyboard double-tap history and restores the drawn cursor', async page => {
        await phone(page);
        const result=await page.evaluate(async()=>{
            const {input,overlay,touch,messages}=fixture;
            await input.setUseBrowserCursors(false);
            let opens=0;
            input.onscreendoubletap=()=>opens++;
            const primary=type=>overlay.dispatchEvent(new PointerEvent('pointer'+type,{
                pointerType:'touch',isPrimary:true,clientX:145,clientY:404,bubbles:true}));
            primary('down'); fixture.start(100);
            touch('move',[2,345,404]); primary('up'); fixture.end();
            primary('down'); primary('up');
            return {opens,visibility:getComputedStyle(input.cursorDiv).visibility,messages};
        });
        assert.deepEqual(result,{opens:0,visibility:'visible',messages:[]});
        sameRect((await bounds(page)).video,{width:780});
    }],
    ['pinch after a drag releases exactly once at the last drag position', async page => {
        await phone(page);
        await page.evaluate(()=>{
            const {touch,move,end}=fixture;
            touch('start',[1,105,404]); touch('move',[1,145,404]);
            touch('start',[2,245,404]); move(250); end();
        });
        assert.deepEqual(await page.evaluate(()=>fixture.messages),['i,1,m,476,360,1,0','i,1,m,476,360,0,0']);
        sameRect((await bounds(page)).video,{width:975});
        await page.evaluate(()=>{
            const {touch,move,end}=fixture;
            fixture.clear();
            touch('start',[1,105,404]); touch('move',[1,145,404]);
            touch('start',[2,245,404]); move(150); end();
        });
        assert.deepEqual(await page.evaluate(()=>fixture.messages),['i,1,m,574,360,1,0','i,1,m,574,360,0,0']);
    }],
    ['trackpad drag releases on a second finger and a cancelled tap never clicks', async page => {
        await phone(page);
        await page.evaluate(()=>{
            const {input,touch,start,move,end}=fixture;
            input.setTrackpadMode(true);
            input._clock=()=>1000;
            touch('start',[1,145,404]); touch('end',[1]);
            start(100); move(100,195,356); end();
            input.scrollInput.flush();
            start(100); touch('cancel',[2]); touch('end',[1]);
        });
        await page.waitForTimeout(260);
        assert.deepEqual(await pointer(page),['i,1,m2,0,0,1,0','i,1,m2,0,0,0,0','i,1,w2,0,48']);
    }],
    ['trackpad two-finger tap right-clicks and pinch is local', async page => {
        await phone(page);
        await page.evaluate(()=>{
            fixture.input.setTrackpadMode(true);
            fixture.start(100); fixture.touch('end',[2]); fixture.touch('end',[1]);
        });
        await page.waitForTimeout(260);
        assert.deepEqual(await pointer(page),['i,1,m2,0,0,4,0','i,1,m2,0,0,0,0']);
        await page.evaluate(()=>{
            fixture.clear(); fixture.pinch(100,250);
            fixture.start(100); fixture.move(100,305); fixture.end();
        });
        sameRect((await bounds(page)).video,{width:975,left:-182.5});
        assert.deepEqual(await page.evaluate(()=>fixture.messages),[]);
    }],
    ['proportional fit, measured toolbar and portrait reflow', async page => {
        let b=await bounds(page); assert.equal(b.area.height,764); assert.equal(b.video.width,1280); assert.equal(b.video.height,720); assert.equal(b.video.top,22); assert.deepEqual(b.video,b.input);
        await page.setViewportSize({width:500,height:1000}); await nextLayout(page);
        b=await bounds(page); assert.equal(b.video.width,500); assert.equal(b.video.height,281.25); assert.equal(b.area.height,964);
        await page.evaluate(()=>{document.querySelector('#toolbar').style.height='52px';fixture.viewport.layout()});
        assert.equal((await bounds(page)).area.height,948);
        await page.evaluate(()=>fixture.pin(false));await hiddenToolbar(page);assert.equal((await bounds(page)).area.height,1000);
    }],
    ['resizing while zoomed keeps the work area aligned with toolbar pin and measured height', async page => {
        // Both engines exercise the same zoomed VisualViewport state. The real
        // Chromium pinch/resize sequence is also covered by viewport_smoke.
        await page.evaluate(()=>{
            const visual=Object.assign(new EventTarget(),{height:innerHeight/1.5,offsetTop:0,scale:1.5});
            Object.defineProperty(window,'visualViewport',{configurable:true,value:visual});
            fixture.viewport.layout();
        });
        for(const height of [650,900]) {
            await page.setViewportSize({width:1024,height});await nextLayout(page);
            let b=await bounds(page);
            assert.equal(b.area.bottom,b.bar.top);assert.equal(b.area.height,height-36);
            assert(b.video.bottom<=b.bar.top);assert.deepEqual(b.video,b.input);
            await page.evaluate(()=>fixture.pin(false));await hiddenToolbar(page);assert.equal((await bounds(page)).area.height,height);
            await page.evaluate(()=>fixture.pin(true));await shownToolbar(page);
            b=await bounds(page);assert.equal(b.area.bottom,b.bar.top);
        }
        await page.evaluate(()=>document.querySelector('#toolbar').style.height='52px');await nextLayout(page);
        const b=await bounds(page);assert.equal(b.area.bottom,b.bar.top);assert.equal(b.area.height,848);
    }],
    ['native mouse uses desktop coordinates across a reduced encoded stream', async page => {
        await page.mouse.move(640,382);await page.mouse.down();await page.mouse.up();
        assert((await pointer(page)).includes('i,1,m,960,540,1,0'));
        await page.setViewportSize({width:640,height:800});await nextLayout(page);
        const b=await bounds(page);await page.mouse.click(b.video.left+160,b.video.top+90);
        assert((await pointer(page)).includes('i,1,m,480,270,1,0'));
    }],
    ['blank areas ignore clicks/wheels and an outside release ends the drag', async page => {
        await page.mouse.move(10,5);await page.mouse.click(10,5);await page.mouse.wheel(0,100);
        assert.deepEqual(await pointer(page),[]);
        await page.mouse.move(640,382);await page.mouse.down();await page.mouse.move(640,5);await page.mouse.up();
        const messages=await pointer(page);assert(messages.some(m=>m.endsWith(',1,0')));assert(messages.at(-1).endsWith(',0,0'));
    }],
    ['encoder-only changes preserve an in-progress drag and its release', async page => {
        await page.mouse.move(640,382);await page.mouse.down();
        await page.evaluate(()=>fixture.input.setDisplayState({protocol:1,revision:1,desktop:{width:1920,height:1080},encoded:{width:640,height:360}}));
        await page.mouse.move(660,392);await page.mouse.up();
        let messages=await pointer(page);
        assert(messages.at(-1).startsWith('i,1,m,') && messages.at(-1).endsWith(',0,0'));
        await page.evaluate(()=>fixture.frame(640,360));await nextLayout(page);
        await page.mouse.click(640,382);messages=await pointer(page);
        assert(messages.includes('i,1,m,960,540,1,0'));
    }],
    ['fill stretches the complete picture and maps independent axes without scrolling', async page => {
        await page.setViewportSize({width:500,height:400});await nextLayout(page);
        await page.evaluate(()=>fixture.viewport.mode('fill'));await nextLayout(page);
        const b=await bounds(page);assert.deepEqual(b.video,b.input);assert.deepEqual(b.video,b.area);
        assert.deepEqual(b.scroll,[0,0]);assert.equal(b.video.bottom,b.bar.top);
        assert.equal(await page.locator('#stream').evaluate(v=>getComputedStyle(v).objectFit),'fill');
        for(const [x,y] of [[1,1],[499,1],[1,363],[499,363],[250,182]]) {
            await page.mouse.click(x,y);
            const press=(await pointer(page)).filter(m=>m.endsWith(',1,0')).at(-1).split(',').map(Number);
            assert.equal(press[3],Math.round(x*1920/500));assert.equal(press[4],Math.round(y*1080/364));
        }
        await page.evaluate(()=>{fixture.container.scrollTop=320;fixture.container.scrollLeft=390;fixture.viewport.mode('fill')});
        assert.deepEqual((await bounds(page)).scroll,[0,0]);
    }],
    ['fill bottom controls stay clickable without moving the viewing area', async page => {
        await page.setViewportSize({width:500,height:400});await nextLayout(page);
        await page.evaluate(()=>fixture.viewport.mode('fill'));await nextLayout(page);
        const b=await bounds(page);assert.equal(b.video.bottom,b.bar.top);
        await page.mouse.click(250,b.video.bottom-4);
        assert((await pointer(page)).includes('i,1,m,960,1068,1,0'));
        assert(await page.evaluate(()=>fixture.container.scrollHeight===fixture.container.clientHeight && fixture.container.scrollWidth===fixture.container.clientWidth));
    }],
    ['fill tracks toolbar height and work-area resizing with every edge visible', async page => {
        await page.setViewportSize({width:500,height:400});await nextLayout(page);
        await page.evaluate(()=>fixture.viewport.mode('fill'));
        for(const [height,bar] of [[400,52],[340,70],[900,36]]) {
            await page.setViewportSize({width:500,height});
            await page.evaluate(bar=>document.querySelector('#toolbar').style.height=bar+'px',bar);await nextLayout(page);
            const b=await bounds(page);sameRect(b.video,b.area);sameRect(b.video,b.input);assert(Math.abs(b.video.bottom-b.bar.top)<0.1);assert.deepEqual(b.scroll,[0,0]);
        }
    }],
    ['fill presents an uncropped source-aspect video box before stretching both axes', async page => {
        // iOS media layers may preserve the source aspect even for object-fit:
        // fill. Preserve it ourselves before the CSS transform, so every source
        // edge survives whether the media layer uses fill, contain or cover.
        for(const [width,height] of [[834,1194],[1194,834],[1024,768]]) {
            await page.setViewportSize({width,height});await nextLayout(page);
            for(const mode of ['fill','fit','fill']) {
                await page.evaluate(mode=>fixture.viewport.mode(mode),mode);await nextLayout(page);
                const b=await bounds(page);
                const sourceBox=await page.locator('#stream').evaluate(video=>{
                    const style=getComputedStyle(video);
                    return {width:parseFloat(style.width),height:parseFloat(style.height)};
                });
                assert(Math.abs(sourceBox.width/sourceBox.height-1280/720)<0.001);
                assert(b.video.left>=b.area.left-0.1 && b.video.left+b.video.width<=b.area.left+b.area.width+0.1);
                assert(b.video.bottom<=b.bar.top+0.1);assert.deepEqual(b.scroll,[0,0]);
                assert(await page.evaluate(()=>fixture.container.scrollWidth===fixture.container.clientWidth && fixture.container.scrollHeight===fixture.container.clientHeight));
            }
        }
    }],
    ['unzoomed visual viewport width bounds the picture and touch mapping after iPad reflow', async page => {
        await page.evaluate(()=>{
            const visual=Object.assign(new EventTarget(),{width:1000,height:innerHeight,offsetLeft:12,offsetTop:0,scale:1});
            Object.defineProperty(window,'visualViewport',{configurable:true,value:visual});
            fixture.visual=visual;fixture.viewport.mode('fill');
        });await nextLayout(page);
        let b=await bounds(page);
        assert.equal(b.area.left,12);assert.equal(b.area.width,1000);assert.equal(b.bar.left,12);assert.equal(b.bar.width,1000);assert.equal(b.video.bottom,b.bar.top);
        await page.touchscreen.tap(13,b.video.bottom-2);
        const press=(await pointer(page)).filter(m=>m.endsWith(',1,0')).at(-1).split(',').map(Number);
        assert.equal(press[3],2);assert(press[4]>1070);
        await page.setViewportSize({width:834,height:1194});
        await page.evaluate(()=>{Object.assign(fixture.visual,{width:834,height:1194,offsetLeft:0});fixture.visual.dispatchEvent(new Event('resize'));fixture.viewport.layout()});await nextLayout(page);
        b=await bounds(page);assert.equal(b.area.width,834);assert.equal(b.area.left,0);assert.equal(b.video.bottom,b.bar.top);
        await page.evaluate(()=>fixture.viewport.destroy());
        assert.equal(await page.locator('#app').evaluate(root=>root.style.getPropertyValue('--ivnc-visible-width')),'');
    }],
    ['legacy original-size requests select fill and caret updates never scroll the picture', async page => {
        await page.setViewportSize({width:500,height:400});await nextLayout(page);
        await page.evaluate(()=>{
            fixture.viewport.mode('native');
            fixture.viewport.caret([1800,1040,5,24],{width:1920,height:1080},true);
        });await nextLayout(page);
        const b=await bounds(page);assert.deepEqual(b.video,b.area);assert.deepEqual(b.scroll,[0,0]);
        await page.evaluate(()=>fixture.viewport.mode('fit'));await nextLayout(page);
        assert.equal((await bounds(page)).video.width,500);assert.deepEqual((await bounds(page)).scroll,[0,0]);
    }],
    ['both modes reserve space throughout temporary toolbar reveal and hiding transitions', async page => {
        await page.setViewportSize({width:500,height:400});await nextLayout(page);
        await page.evaluate(()=>fixture.pin(false));await hiddenToolbar(page);
        for(const mode of ['fit','fill']) {
            await page.evaluate(mode=>{fixture.viewport.mode(mode);fixture.visibility.show()},mode);
            // Sample every frame: the toolbar must not cover the video or
            // its input surface, even while the toolbar is moving.
            const samples=await page.evaluate(async()=>{
                const samples=[];
                for(let i=0;i<12;i++){await new Promise(requestAnimationFrame);samples.push(fixture.bounds())}
                fixture.visibility.hide({immediate:true});
                for(let i=0;i<18;i++){await new Promise(requestAnimationFrame);samples.push(fixture.bounds())}
                return samples;
            });
            for(const b of samples){assert(b.area.bottom<=b.bar.top+1,JSON.stringify(b));assert(b.video.bottom<=b.bar.top+1,JSON.stringify(b));assert.deepEqual(b.video,b.input)}
            await hiddenToolbar(page);assert.equal((await bounds(page)).area.height,400);
        }
    }],
    ['rapid reveal, cancelled transitions and interaction keep toolbar reservation consistent', async page => {
        await page.evaluate(()=>fixture.pin(false));await hiddenToolbar(page);
        await page.evaluate(()=>{for(let i=0;i<5;i++){fixture.visibility.show();fixture.visibility.hide({immediate:true})}fixture.visibility.show()});
        await nextLayout(page);assert.equal((await bounds(page)).area.height,764);
        await page.evaluate(()=>{fixture.interact(true);fixture.visibility.hide({immediate:true})});
        assert(await page.evaluate(()=>fixture.visibility.isReserved()));
        await page.evaluate(()=>{fixture.interact(false);fixture.visibility.hide({immediate:true});document.querySelector('#toolbar').style.transition='none'});
        await hiddenToolbar(page);assert.equal((await bounds(page)).area.height,800);
        await page.evaluate(()=>{fixture.pin(true);fixture.visibility.hide({immediate:true})});
        assert.equal((await bounds(page)).area.height,764);
    }],
    ['reduced motion hides without transition events or a stale work area', async page => {
        await page.emulateMedia({reducedMotion:'reduce'});
        await page.evaluate(()=>fixture.pin(false));await hiddenToolbar(page);
        await page.evaluate(()=>fixture.visibility.show());assert.equal((await bounds(page)).area.height,764);
        await page.evaluate(()=>fixture.visibility.hide({immediate:true}));await hiddenToolbar(page);
        assert.equal((await bounds(page)).area.height,800);
    }],
    ['touch and pen share coordinates; pen cancellation releases buttons', async page => {
        await page.touchscreen.tap(640,382);
        assert((await pointer(page)).includes('i,1,m,960,540,1,0'));
        await page.evaluate(()=>{fixture.clear();const e=fixture.overlay;for(const type of ['pointerdown','pointerup'])e.dispatchEvent(new PointerEvent(type,{pointerType:'pen',button:0,clientX:640,clientY:382,bubbles:true}));});
        let messages=await pointer(page);assert(messages.includes('i,1,m,960,540,1,0'));assert(messages.at(-1).endsWith(',0,0'));
        await page.evaluate(()=>{const e=fixture.overlay;e.dispatchEvent(new PointerEvent('pointerdown',{pointerType:'pen',button:0,clientX:640,clientY:382,bubbles:true}));e.dispatchEvent(new PointerEvent('pointercancel',{pointerType:'pen',button:-1,clientX:640,clientY:382,bubbles:true}));});
        assert((await pointer(page)).at(-1).endsWith(',0,0'));
    }],
    ['geometry revision waits for a new frame and reconnect clears a pending transition', async page => {
        await page.evaluate(()=>{fixture.input.setDisplayState({protocol:1,revision:2,desktop:{width:1600,height:1000},encoded:{width:1280,height:800}});fixture.clear()});
        await page.mouse.click(640,382);assert.deepEqual(await pointer(page),[]);
        await page.evaluate(()=>fixture.frame(1280,800));await nextLayout(page);
        const b=await bounds(page);await page.mouse.click(b.video.left+b.video.width/2,b.video.top+b.video.height/2);
        const press=(await pointer(page)).find(m=>m.endsWith(',1,0')).split(',').map(Number);assert(Math.abs(press[3]-800)<=1 && Math.abs(press[4]-500)<=1, JSON.stringify(press));
        await page.evaluate(()=>{fixture.input.setDisplayState({protocol:1,revision:3,desktop:{width:1920,height:1080},encoded:{width:1920,height:1080}});fixture.input.setDisplayState(null);fixture.clear()});
        await page.mouse.click(640,382);assert((await pointer(page)).some(m=>m.startsWith('m,')));
    }],
    ['scale-only changes wait for a picture even at the same encoded size and keep physical coordinates', async page => {
        await page.evaluate(() => {
            fixture.input.setDisplayState({protocol:1,revision:2,scale:2.75,desktop:{width:1920,height:1080},encoded:{width:1280,height:720}});
            fixture.clear();
        });
        await page.mouse.click(640,382);
        assert.deepEqual(await pointer(page),[]);
        await page.evaluate(()=>fixture.frame(1280,720));
        await page.mouse.click(640,382);
        assert((await pointer(page)).includes('i,2,m,960,540,1,0'));
        await page.touchscreen.tap(640,382);
        assert((await pointer(page)).filter(m => m === 'i,2,m,960,540,1,0').length >= 2);
    }],
    ['bitmap cursor keeps the 1x spelling and repaints at the desktop or capped PNG density', async page => {
        await cursorFixture(page);
        const cursors = await page.evaluate(async () => {
            fixture.scale(1);
            await fixture.bitmap(48, 36, 18, 12);
            const original = fixture.cursor();
            fixture.scale(2);
            const doubled = fixture.cursor();
            fixture.scale(2.75);
            await fixture.bitmap(128, 64, 24, 16, 128 / 48);
            const capped = fixture.cursor();
            await fixture.bitmap(66, 66, 19, 11);
            const fractional = fixture.cursor();
            fixture.scale(1);
            return {original, doubled, capped, fractional, restored:fixture.cursor()};
        });
        assert.equal(cursors.original, 'url("PNG") 18 12, default');
        assert.match(cursors.doubled, /^(?:-webkit-)?image-set\(url\("PNG"\) 2(?:dppx|x)\) 9 6, default$/);
        assert.match(cursors.capped, / 2\.6666\d*(?:dppx|x)\) 9 6, default$/);
        assert.match(cursors.fractional, / 2\.75(?:dppx|x)\) 7 4, default$/);
        assert.equal(cursors.restored, 'url("PNG") 19 11, default');
    }],
    ['bitmap cursor tries prefixed image-set and falls back to a logical PNG without stale paints', async page => {
        await cursorFixture(page);
        const result = await page.evaluate(async () => {
            const supports = CSS.supports.bind(CSS);
            CSS.supports = (property, value) => value.startsWith('-webkit-image-set') && supports(property, value);
            fixture.scale(2);
            await fixture.bitmap(48, 36, 18, 12);
            const prefixed = fixture.cursor();
            CSS.supports = () => false;
            await fixture.bitmap(48, 36, 18, 12);
            const fallback = fixture.cursor();
            const image = new Image();
            image.src = fallback.split('"')[1];
            await image.decode();
            const pending = fixture.bitmap(64, 48, 6, 8);
            await fixture.input.updateServerCursor({override:'text'});
            await pending;
            return {prefixed, fallback, size:[image.naturalWidth, image.naturalHeight], current:fixture.cursor()};
        });
        assert.match(result.prefixed, /image-set\(url\("PNG"\) 2(?:dppx|x)\) 9 6, default$/);
        assert.match(result.fallback, /^url\("data:image\/png;base64,.*"\) 9 6, default$/);
        assert.deepEqual(result.size, [24, 18]);
        assert.equal(result.current, 'text');
    }],
    ['drawn cursor uses bitmap density on scaled desktops and retains 1x preferences', async page => {
        await cursorFixture(page);
        const sizes = await page.evaluate(async () => {
            const {input} = fixture;
            await input.setUseBrowserCursors(false);
            const read = () => [input.cursorDiv.style.width, input.cursorDiv.style.height,
                input.cursorHotspot.x, input.cursorHotspot.y];
            await fixture.bitmap(48, 36, 18, 12);
            const legacy = read(); // DPR 2, CSS scaling off
            fixture.scale(3);
            const scaled = read();
            input.updateCssScaling(true);
            const css = read();
            fixture.scale(2);
            const matching = read();
            await fixture.bitmap(128, 64, 24, 16, 128 / 48);
            const capped = read();
            fixture.scale(1);
            await fixture.bitmap(48, 36, 18, 12);
            return [legacy, scaled, css, matching, capped, read()];
        });
        assert.deepEqual(sizes, [
            ['24px','18px',9,6], ['16px','12px',6,4], ['16px','12px',6,4],
            ['24px','18px',9,6], ['48px','24px',9,6], ['48px','36px',18,12],
        ]);
    }],
    ['old servers use encoded coordinates and relative motion retains fractions', async page => {
        await page.evaluate(()=>{fixture.input.setDisplayState(null);fixture.clear()});
        await page.mouse.click(640,382);assert((await pointer(page)).includes('m,640,360,1,0'));
        const total=await page.evaluate(()=>{const i=fixture.input;i._relativeRemainder={x:0,y:0};fixture.viewport.mode('fit');return Array.from({length:20},()=>i._relativeDelta(.1,-.1)).reduce((a,p)=>[a[0]+p[0],a[1]+p[1]],[0,0])});
        assert.deepEqual(total,[2,-2]);
    }],
];

await test('independent viewport browser input', async t => {
    const work=mkdtempSync(path.join(tmpdir(),'ivnc-viewport-input-'));
    const server=await createServer({configFile:false,root,cacheDir:path.join(work,'vite'),logLevel:'error',optimizeDeps:{noDiscovery:true,include:[]},server:{host:'127.0.0.1',port:0,hmr:false},plugins:[{name:'viewport-fixture',configureServer(s){s.middlewares.use((req,res,next)=>{if(!req.url.startsWith('/__viewport-test'))return next();res.setHeader('Content-Type','text/html; charset=utf-8');res.end(fixture)})}}]});
    try {
        await server.listen();const url=`http://127.0.0.1:${server.httpServer.address().port}/__viewport-test`;
        for(const name of (process.env.BROWSERS||'chromium,webkit').split(','))await t.test(name,async t=>{
            const browser=await engines[name].launch({headless:true,...(name==='chromium'&&process.env.CHROME_BIN?{executablePath:process.env.CHROME_BIN}:{})});
            try {for(const [title,run] of cases)await t.test(title,async()=>{
                const context=await browser.newContext({viewport:{width:1280,height:800},deviceScaleFactor:2,hasTouch:true}),page=await context.newPage(),errors=[];
                page.on('pageerror',e=>errors.push(e.message));
                try {await page.goto(url);await page.waitForFunction(()=>!!window.fixture);await run(page);assert.deepEqual(errors,[]);}finally{await context.close()}
            })}finally{await browser.close()}
        });
    }finally{await server.close();rmSync(work,{recursive:true,force:true})}
});
