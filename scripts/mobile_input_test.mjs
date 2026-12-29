// Production input/viewport/app-stream modules in touch-enabled Chromium/WebKit.
// OS keyboard appearance itself additionally needs a physical mobile device.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { createServer } = require('vite'), engines = require('playwright');
const root = fileURLToPath(new URL('../web/ivnc/', import.meta.url));
const desktopStyles = readFileSync(path.join(root, 'ivnc-wr-core.js'), 'utf8')
    .match(/function InitUI\(\) \{[\s\S]*?style\.textContent = `([\s\S]*?)`;/)[1];
const fixture = `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
<style>
${desktopStyles}
#toolbar{position:fixed;z-index:1000;bottom:var(--ivnc-keyboard-inset,0px);height:36px;width:100%;background:#333}#keyboard-toggle{height:36px}
</style><div id="app"><div id="area" class="video-container"><video id="stream"></video><input id="overlayInput" readonly></div></div><div id="toolbar"><button id="keyboard-toggle">Keyboard</button></div>
<script type="module">
import {Input} from '/lib/input2.js';import {createViewport} from '/viewport.js';import {createAppStreams} from '/app-streams.js';
const embedded=location.pathname.startsWith('/__mobile-frame/');
const visual=Object.assign(new EventTarget(),{width:innerWidth,height:innerHeight,offsetTop:0,offsetLeft:0,scale:1});
Object.defineProperty(window,'visualViewport',{configurable:true,value:visual});
const messages=[],focusTrace=[],video=document.querySelector('video'),overlay=document.querySelector('#overlayInput'),button=document.querySelector('button');
Object.defineProperties(video,{videoWidth:{get:()=>1280},videoHeight:{get:()=>720}});
const input=new Input(overlay,m=>messages.push(m));window.__ivncInput=input;input.attach();
let streams=null;input.setViewActive(!embedded);
document.querySelector('#toolbar').hidden=embedded;
const viewport=createViewport({root:document.querySelector('#app'),container:document.querySelector('#area'),video,overlay,toolbar:document.querySelector('#toolbar'),embedded,isPinned:()=>true,cancelTouch:()=>input.cancelTouch(),onChange:()=>{input.resize();streams?.layout()}});
input._imeTextarea.addEventListener('focus',()=>focusTrace.push(navigator.userActivation?.isActive));
input.onimetoggle=()=>button.setAttribute('aria-pressed',String(input.textInput.focused()));
let wasActive;button.addEventListener('pointerdown',()=>{wasActive=streams?.imeState()??input.textInput.focused()});button.addEventListener('click',()=>{const desired=wasActive===undefined?undefined:!wasActive;wasActive=undefined;if(streams?.toggleIme(desired))return;input.toggleImeMode(desired)});
if(!embedded){streams=createAppStreams({viewport:document.querySelector('#area'),onChange:()=>input.setViewActive(!streams?.coversDesktop()),onEdgeHover:()=>{}});streams.update(['a','b'].map(id=>({id,name:'Stream '+id.toUpperCase(),kind:'shared',status:'running'})));}
else window.addEventListener('message',e=>{if(e.source===parent&&e.data?.type==='ivnc-view-active')input.setViewActive(e.data.active)});
window.fixture={input,messages,focusTrace,viewport,visual,streams,clear(){messages.length=0},resize(height,top=0,scale=1){Object.assign(visual,{height,offsetTop:top,scale});visual.dispatchEvent(new Event('resize'));viewport.layout()},bounds(){return ['app','area','toolbar'].map(id=>{const r=document.getElementById(id).getBoundingClientRect();return {id,top:r.top,bottom:r.bottom,height:r.height}})}};
</script>`;

const open = async page => {
    await page.locator('#keyboard-toggle').tap();
    assert(await page.evaluate(() => fixture.input.textInput.focused()));
    await page.evaluate(() => fixture.clear());
};
const messages = page => page.evaluate(() => fixture.messages.filter(m => /^(t,|kd,|ku,)/.test(m)));
const composition = (page, text) => page.evaluate(text => {
    const el = fixture.input._imeTextarea;
    el.dispatchEvent(new CompositionEvent('compositionstart', { bubbles:true, data:'' }));
    el.value = '\u200b' + text;
    el.dispatchEvent(new InputEvent('input', { bubbles:true, data:text, inputType:'insertCompositionText', isComposing:true }));
    el.dispatchEvent(new CompositionEvent('compositionend', { bubbles:true, data:text }));
    el.value = '\u200b' + text;
    el.dispatchEvent(new InputEvent('input', { bubbles:true, data:text, inputType:'insertText' }));
}, text);

async function activate(page,id) {
    await page.evaluate(id=>fixture.streams.activate(id),id);
    await page.waitForFunction(id=>fixture.streams.frames().some(frame=>
        frame.contentWindow.location.pathname==='/__mobile-frame/'+id+'/' && frame.contentWindow.__ivncViewActive),id);
    return page.frames().find(frame=>frame.url().includes('/__mobile-frame/'+id+'/'));
}

async function rotate(page,width,height) {
    await page.setViewportSize({width,height});
    await page.evaluate(()=>{fixture.visual.width=innerWidth;fixture.resize(innerHeight)});
}

async function pinch(frame, distance, dx=0) {
    const sent=await frame.evaluate(({distance,dx})=>{
        const el=document.querySelector('#overlayInput'), factory=document.createTouch && document.createTouchList;
        const list=items=>factory ? document.createTouchList(...items) : items;
        const pair=(d,x)=>[-1,1].map((sign,identifier)=>{
            const clientX=x+sign*d/2, clientY=innerHeight/2;
            return factory ? document.createTouch(window,el,identifier,clientX,clientY,clientX,clientY)
                : new Touch({identifier,target:el,clientX,clientY});
        });
        const send=(type,all,changed)=>el.dispatchEvent(new TouchEvent('touch'+type,{
            bubbles:true,cancelable:true,touches:list(all),targetTouches:list(all),changedTouches:list(changed)}));
        fixture.clear();
        const start=pair(100,innerWidth/2), end=pair(distance,innerWidth/2+dx);
        send('start',[start[0]],[start[0]]); send('start',start,[start[1]]);
        send('move',end,end); send('end',[],end);
        return fixture.messages;
    },{distance,dx});
    assert.deepEqual(sent,[]);
}

async function checkFrame(frame,scale,mode='fit') {
    await frame.waitForFunction(({scale,mode})=>{
        const box=document.querySelector('#stream').getBoundingClientRect();
        const width=(mode==='fill'?innerWidth:Math.min(innerWidth,innerHeight*1280/720))*scale;
        const height=mode==='fill'?innerHeight*scale:width*720/1280;
        return width>0 && Math.abs(box.width-width)<1 && Math.abs(box.height-height)<1
            && !!document.querySelector('#app button')===(scale>1);
    },{scale,mode},{timeout:5000});
    return frame.locator('#stream').boundingBox();
}

async function tapFrame(frame,x,y) {
    const box=await frame.locator('#stream').boundingBox();
    const px=(x-box.x)*1280/box.width, py=(y-box.y)*720/box.height;
    await frame.evaluate(()=>fixture.clear());
    await frame.page().touchscreen.tap(x,y);
    await frame.waitForFunction(()=>fixture.messages.some(m=>m.startsWith('m,') && m.endsWith(',0,0')),null,{timeout:3000});
    const sent=await frame.evaluate(()=>fixture.messages.filter(m=>m.startsWith('m,')));
    assert.equal(sent.length,2);
    for(const [i,message] of sent.entries()) {
        const [,mx,my,mask]=message.split(',');
        assert.equal(+mask,1-i);
        assert(Math.abs(mx-px)<=2 && Math.abs(my-py)<=2,JSON.stringify({message,px,py}));
    }
}

const cases = [
    ['button synchronously focuses the editable proxy and toggles closed', async page => {
        assert.equal(await page.evaluate(() => fixture.input.textInput.focused()), false);
        await open(page);
        assert.deepEqual(await page.evaluate(() => fixture.focusTrace), [true]);
        await page.locator('#keyboard-toggle').tap();
        assert.equal(await page.evaluate(() => fixture.input.textInput.focused()), false);
    }],
    ['English, numbers, punctuation and Unicode are sent intact once', async page => {
        await open(page); await page.keyboard.insertText('Ab12,中文🙂');
        assert.deepEqual(await messages(page), ['t,Ab12,中文🙂']);
    }],
    ['physical printable keys use native text events without duplicate keysyms', async page => {
        await open(page); await page.keyboard.type('abc 123');
        assert.deepEqual(await messages(page), [...'abc 123'].map(c => 't,' + c));
    }],
    ['IME stays focused after a mouse click on the remote picture', async page => {
        await open(page); await page.mouse.click(190,380);
        assert(await page.evaluate(()=>fixture.input.textInput.focused()));
        await page.keyboard.insertText('click中文');
        assert.deepEqual(await messages(page),['t,click中文']);
    }],
    ['legacy editors type ASCII with balanced Shift and preserve Unicode fallback', async page => {
        await open(page);
        await page.evaluate(()=>fixture.input.setTextInputState({protocol:1,enabled:false,focus:'legacy'}));
        await page.keyboard.insertText('A');await page.keyboard.insertText('?');await page.keyboard.insertText('a');await page.keyboard.insertText('中文🙂');
        assert.deepEqual(await messages(page),['kd,65505','kd,65','ku,65','ku,65505','kd,65505','kd,63','ku,63','ku,65505','kd,97','ku,97','t,中文🙂']);
    }],
    ['Chinese composition and trailing WebKit input commit exactly once', async page => {
        await open(page); await composition(page, '中文🙂');
        assert.deepEqual(await messages(page), ['t,中文🙂']);
        await page.waitForTimeout(5); await composition(page, '中文🙂');
        assert.deepEqual(await messages(page), ['t,中文🙂', 't,中文🙂']);
    }],
    ['cancelled composition commits no text', async page => {
        await open(page); await composition(page, ''); assert.deepEqual(await messages(page), []);
    }],
    ['Backspace, Delete and Enter produce one balanced key pair', async page => {
        await open(page);
        for (const key of ['Backspace','Delete','Enter']) await page.keyboard.press(key);
        assert.deepEqual(await messages(page), ['kd,65288','ku,65288','kd,65535','ku,65535','kd,65293','ku,65293']);
    }],
    ['mobile beforeinput-only deletion and newline work without keydown', async page => {
        await open(page);
        await page.evaluate(() => {
            const el=fixture.input._imeTextarea;
            for (const inputType of ['deleteContentBackward','insertLineBreak']) {
                el.dispatchEvent(new InputEvent('beforeinput',{bubbles:true,cancelable:true,inputType}));
                el.dispatchEvent(new InputEvent('input',{bubbles:true,inputType}));
            }
        });
        assert.deepEqual(await messages(page), ['kd,65288','ku,65288','kd,65293','ku,65293']);
    }],
    ['non-cancelable input fallback forwards deletion and text with null data', async page => {
        await open(page); await page.evaluate(() => {
            const el=fixture.input._imeTextarea;
            el.dispatchEvent(new InputEvent('beforeinput',{bubbles:true,inputType:'deleteContentBackward'}));
            el.value='';el.dispatchEvent(new InputEvent('input',{bubbles:true,inputType:'deleteContentBackward'}));
            el.value='\u200breplacement';el.dispatchEvent(new InputEvent('input',{bubbles:true,inputType:'insertReplacementText'}));
        });
        assert.deepEqual(await messages(page), ['kd,65288','ku,65288','t,replacement']);
    }],
    ['composition keydown remains native and Enter does not prematurely submit', async page => {
        await open(page); const prevented=await page.evaluate(() => {
            const el=fixture.input._imeTextarea;
            el.dispatchEvent(new CompositionEvent('compositionstart',{bubbles:true}));
            const e=new KeyboardEvent('keydown',{bubbles:true,cancelable:true,key:'Enter',code:'Enter',isComposing:true});
            el.dispatchEvent(e);return e.defaultPrevented;
        });
        assert.equal(prevented,false);assert.deepEqual(await messages(page),[]);
    }],
    ['shortcuts still go through the physical keyboard path', async page => {
        await open(page); await page.keyboard.press('Control+a');
        const m=await messages(page);assert(m.includes('kd,65507'));assert(m.includes('kd,97'));assert(!m.some(m=>m.startsWith('t,')));
    }],
    ['unknown remote editors do not open the keyboard for ordinary clicks', async page => {
        await page.touchscreen.tap(190,380);
        assert.equal(await page.evaluate(()=>fixture.input.textInput.focused()),false);
        assert((await page.evaluate(()=>fixture.messages)).some(m=>m.startsWith('m,')));
    }],
    ['known editor taps only move the remote cursor; the button opens the reported keyboard layout', async page => {
        await page.evaluate(()=>fixture.input.setTextInputState({protocol:1,enabled:true,focus:'a',purpose:6}));
        await page.touchscreen.tap(190,380);
        assert.equal(await page.evaluate(()=>fixture.input.textInput.focused()),false);
        assert.deepEqual(await page.evaluate(()=>fixture.focusTrace),[]);
        await open(page);
        assert.equal(await page.evaluate(()=>fixture.input._imeTextarea.inputMode),'email');
    }],
    ['late editor metadata after a tap never opens the keyboard, even with user activation', async page => {
        await page.touchscreen.tap(190,380);
        await page.evaluate(()=>{
            if (!navigator.userActivation.isActive) throw Error('The tap must still have user activation');
            fixture.input.setTextInputState({protocol:1,enabled:true,focus:'a',purpose:3});
        });
        assert.equal(await page.evaluate(()=>fixture.input.textInput.focused()),false);
        assert.deepEqual(await page.evaluate(()=>fixture.focusTrace),[]);
        await open(page);
        assert.equal(await page.evaluate(()=>fixture.input._imeTextarea.inputMode),'numeric');
    }],
    ['blurred or manually dismissed mobile input stays closed through touch, mouse and metadata', async page => {
        for (const dismiss of ['blur','button']) {
            await open(page);
            if(dismiss==='blur') await page.evaluate(()=>fixture.input._imeTextarea.blur());
            else await page.locator('#keyboard-toggle').tap();
            assert.equal(await page.evaluate(()=>fixture.input.textInput.enabled),false);
            await page.touchscreen.tap(190,380);
            await page.mouse.click(190,380);
            await page.evaluate(()=>fixture.input.setTextInputState({protocol:1,enabled:true,focus:'a'}));
            assert.equal(await page.evaluate(()=>fixture.input.textInput.focused()),false);
        }
    }],
    ['app reactivation, reconnect and refresh require another keyboard-button click', async page => {
        await open(page);
        await page.evaluate(()=>{fixture.input.setViewActive(false);fixture.input.setViewActive(true)});
        await page.touchscreen.tap(190,380);
        assert.equal(await page.evaluate(()=>fixture.input.textInput.focused()),false);
        await open(page);
        await page.evaluate(()=>{fixture.input.detach();fixture.input.attach();fixture.input.setTextInputState({protocol:1,enabled:true,focus:'a'})});
        assert.equal(await page.evaluate(()=>fixture.input.textInput.focused()),false);
        await open(page);
        await page.reload();await page.waitForFunction(()=>!!window.fixture);
        await page.touchscreen.tap(190,380);
        assert.equal(await page.evaluate(()=>fixture.input.textInput.focused()),false);
    }],
    ['iPad desktop identity with a mouse still requires the manual keyboard button', async page => {
        await page.evaluate(()=>{
            Object.defineProperties(navigator,{
                userAgent:{configurable:true,value:'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15) AppleWebKit/605.1.15 Version/18.0 Safari/605.1.15'},
                platform:{configurable:true,value:'MacIntel'},maxTouchPoints:{configurable:true,value:5},
            });
            fixture.input.setTextInputState({protocol:1,enabled:true,focus:'ipad',purpose:3});
        });
        await page.touchscreen.tap(190,380);await page.mouse.click(190,380);
        assert.equal(await page.evaluate(()=>fixture.input.textInput.focused()),false);
        await open(page);
        await page.touchscreen.tap(190,380);await page.mouse.click(190,380);
        assert(await page.evaluate(()=>fixture.input.textInput.focused()));
        assert.equal(await page.evaluate(()=>fixture.input._imeTextarea.inputMode),'numeric');
        await page.locator('#keyboard-toggle').tap();
        await page.touchscreen.tap(190,380);await page.mouse.click(190,380);
        assert.equal(await page.evaluate(()=>fixture.input.textInput.focused()),false);
    }],
    ['application switch invalidates composition and late input', async page => {
        await open(page); await page.evaluate(()=>{
            const el=fixture.input._imeTextarea;el.dispatchEvent(new CompositionEvent('compositionstart',{bubbles:true}));
            fixture.input.setViewActive(false);
            el.dispatchEvent(new CompositionEvent('compositionend',{bubbles:true,data:'stale'}));
            el.dispatchEvent(new InputEvent('input',{bubbles:true,data:'stale',inputType:'insertText'}));
        });assert.deepEqual(await messages(page),[]);
    }],
    ['cancelled composition cannot leak into a still-focused editor', async page => {
        await open(page);await page.evaluate(()=>{
            const el=fixture.input._imeTextarea;
            el.dispatchEvent(new CompositionEvent('compositionstart',{bubbles:true}));
            fixture.input.textInput.cancel();
            el.dispatchEvent(new CompositionEvent('compositionend',{bubbles:true,data:'stale'}));
            el.dispatchEvent(new InputEvent('input',{bubbles:true,data:'stale',inputType:'insertText'}));
        });
        assert.deepEqual(await messages(page),[]);
        await page.keyboard.type('new');
        assert.deepEqual(await messages(page),['t,n','t,e','t,w']);
    }],
    ['closing a known remote editor dismisses the keyboard without disabling legacy manual entry', async page => {
        await page.evaluate(()=>fixture.input.setTextInputState({protocol:1,enabled:true,focus:'a'}));
        await open(page);
        await page.evaluate(()=>fixture.input.setTextInputState({protocol:1,enabled:false,focus:'a'}));
        assert.equal(await page.evaluate(()=>fixture.input.textInput.focused()),false);
        await open(page);await page.keyboard.type('a');
        assert.deepEqual(await messages(page),['kd,97','ku,97']);
    }],
    ['inactive views cannot steal focus from a late remote editor update', async page => {
        await page.evaluate(()=>{
            fixture.input.setViewActive(false);
            fixture.input.setTextInputState({protocol:1,enabled:true,focus:'a'});
            fixture.input.toggleImeMode(true);
        });
        assert.equal(await page.evaluate(()=>fixture.input.textInput.focused()),false);
    }],
    ...['fit','fill'].map(mode=>['embedded pinch and pan map taps through keyboard shifts and rotation in '+mode, async page => {
        const frame=await activate(page,'a');
        await frame.evaluate(mode=>fixture.viewport.mode(mode),mode);
        await tapFrame(frame,160,351);
        await pinch(frame,250);
        const before=await checkFrame(frame,2.5,mode);
        await tapFrame(frame,275,450);
        await pinch(frame,100,-65);
        const moved=await checkFrame(frame,2.5,mode);
        assert(Math.abs(moved.x-before.x+65)<.1);
        await page.locator('#keyboard-toggle').tap();
        assert(await frame.evaluate(()=>fixture.input.textInput.focused()));
        const bottom=mode==='fit'?700:495;
        await frame.evaluate(y=>fixture.viewport.caret([500,y-20,2,20],{width:1280,height:720},true),bottom);
        await page.evaluate(()=>fixture.resize(486));
        await frame.waitForFunction(()=>document.querySelector('#area').getBoundingClientRect().top<0,null,{timeout:3000});
        const lifted=await checkFrame(frame,2.5,mode);
        assert(lifted.y<moved.y && lifted.x===moved.x);
        const toolbar=await page.locator('#toolbar').boundingBox();
        assert(lifted.y+lifted.height*bottom/720<=toolbar.y-7);
        await tapFrame(frame,246,287);
        await page.evaluate(()=>fixture.resize(844));
        await frame.waitForFunction(()=>document.querySelector('#area').getBoundingClientRect().top===0,null,{timeout:3000});
        assert.deepEqual(await checkFrame(frame,2.5,mode),moved);
        await rotate(page,844,390);
        await frame.waitForFunction(()=>innerWidth===844 && innerHeight===354);
        const rotated=await checkFrame(frame,2.5,mode);
        assert(Math.abs((422-rotated.x)/rotated.width-(195-moved.x)/moved.width)<.001);
        await tapFrame(frame,653,219);
        await pinch(frame,200);
        await checkFrame(frame,4,mode);
        await tapFrame(frame,411,112);
    }]),
    ['application zoom survives switching, same-size hover preview and two inert tiles', async page => {
        const a=await activate(page,'a');
        await pinch(a,250,35);
        const first=await checkFrame(a,2.5);
        const b=await activate(page,'b');
        await pinch(b,180,-50);
        const second=await checkFrame(b,1.8);
        await page.evaluate(()=>{fixture.peek=fixture.streams.peek('a')});
        await page.locator('.app-stream.peek iframe').waitFor();
        assert.equal((await checkFrame(a,1)).width,390);
        await page.evaluate(()=>fixture.peek.release());
        await activate(page,'a');
        assert.deepEqual(await checkFrame(a,2.5),first);
        await tapFrame(a,233,410);
        await page.evaluate(()=>fixture.streams.multiAppButton.click());
        await page.locator('.multi-app-row select').first().selectOption('a');
        await page.locator('.multi-app-row select').last().selectOption('b');
        await page.locator('.multi-app-actions .primary').click();
        await page.waitForFunction(()=>document.querySelectorAll('.app-stream.preview iframe[inert]').length===2);
        for(const frame of [a,b]) {
            const box=await checkFrame(frame,1);
            assert(box.width<390 && box.x>=0 && box.x+box.width<=390);
        }
        await rotate(page,844,390);
        await a.waitForFunction(()=>innerWidth>390);
        const left=await checkFrame(a,1), right=await checkFrame(b,1);
        assert(left.x+left.width<=right.x && right.x+right.width<=844);
        await rotate(page,390,844);
        await b.waitForFunction(()=>innerWidth<390);
        await page.locator('.app-stream.preview[data-slot="1"] .app-preview-open').tap();
        assert.deepEqual(await checkFrame(b,1.8),second);
        await tapFrame(b,179,398);
        await activate(page,'a');
        assert.deepEqual(await checkFrame(a,2.5),first);
    }],
    ['embedded stream keyboard uses the original toolbar gesture', async page => {
        await page.evaluate(()=>fixture.streams.activate('a'));
        await page.waitForFunction(()=>fixture.streams.frames()[0]?.contentWindow?.fixture?.input._viewActive);
        const child=page.frames().find(f=>f.url().includes('/__mobile-frame/'));
        await child.evaluate(()=>fixture.input.setTextInputState({protocol:1,enabled:true,focus:'a',purpose:6}));
        await child.locator('#overlayInput').tap();
        assert.equal(await child.evaluate(()=>fixture.input.textInput.focused()),false);
        await page.locator('#keyboard-toggle').tap();
        assert(await child.evaluate(()=>fixture.input.textInput.focused()));
        assert.deepEqual(await child.evaluate(()=>fixture.focusTrace),[true]);
        await page.keyboard.insertText('stream🙂');
        assert.deepEqual(await child.evaluate(()=>fixture.messages.filter(m=>m.startsWith('t,'))),['t,stream🙂']);
        assert.deepEqual(await messages(page),[]);
        await page.evaluate(()=>fixture.streams.activate(null));
        assert.equal(await child.evaluate(()=>fixture.input.textInput.focused()),false);
    }],
    ['an open keyboard keeps the full picture and only lifts a covered caret', async page => {
        await open(page);await page.evaluate(()=>fixture.resize(480,20));
        const openBounds=await page.evaluate(()=>fixture.bounds());
        assert.equal(openBounds[0].top,20);assert.equal(openBounds[1].height,788);assert.equal(openBounds[2].bottom,500);
        await page.evaluate(()=>{
            fixture.viewport.mode('fill');
            fixture.viewport.caret([100,40,2,18],{width:1280,height:720},true);
            fixture.viewport.layout();
        });
        assert.equal((await page.evaluate(()=>document.querySelector('#stream').getBoundingClientRect().top)),20);
        await page.evaluate(()=>{
            fixture.viewport.caret([100,600,2,18],{width:1280,height:720},true);
            fixture.viewport.layout();
        });
        const lifted=await page.evaluate(()=>{const value=document.querySelector('#area').style.transform;return !value||value==='none'?0:new DOMMatrixReadOnly(value).m42});
        assert(lifted<0);
        await page.evaluate(()=>fixture.streams.activate('a'));
        const aligned=await page.evaluate(()=>{
            const area=document.querySelector('#area'),layer=document.querySelector('.app-streams');
            const value=area.style.transform;
            const shift=!value||value==='none'?0:new DOMMatrixReadOnly(value).m42;
            const expected=area.parentElement.getBoundingClientRect().top+shift;
            return {layer:layer.getBoundingClientRect().top,expected,delta:layer.getBoundingClientRect().top-expected};
        });
        assert(Math.abs(aligned.delta)<1, JSON.stringify(aligned));
        await page.evaluate(()=>fixture.resize(844));
        assert.equal(await page.evaluate(()=>fixture.input.textInput.focused()),false);
        assert.equal((await page.evaluate(()=>fixture.bounds()))[1].height,808);
        assert.equal((await page.evaluate(()=>document.querySelector('#stream').getBoundingClientRect().top)),0);
    }],
    ['pinch zoom does not masquerade as software keyboard occlusion', async page => {
        await page.evaluate(()=>fixture.resize(400,20,2));
        assert.equal((await page.evaluate(()=>fixture.bounds()))[1].height,808);
    }],
    ['pinch zoom with an open keyboard preserves the full picture', async page => {
        await open(page);await page.evaluate(()=>fixture.resize(480,20));
        const before=await page.evaluate(()=>fixture.bounds());
        await page.evaluate(()=>fixture.resize(230,40,2));
        assert.deepEqual(await page.evaluate(()=>fixture.bounds()),before);
        assert(await page.evaluate(()=>fixture.input.textInput.focused()));
    }],
    ['resizing while zoomed keeps the picture full height and the toolbar at the keyboard', async page => {
        await open(page);await page.evaluate(()=>fixture.resize(480,20));
        await page.evaluate(()=>fixture.resize(230,40,2));
        await page.setViewportSize({width:390,height:700});
        await page.waitForFunction(()=>document.querySelector('#area').getBoundingClientRect().height===644);
        const b=await page.evaluate(()=>fixture.bounds());
        assert.equal(b[0].top,20);assert.equal(b[1].height,644);assert.equal(b[2].bottom,356);
        assert(await page.evaluate(()=>fixture.input.textInput.focused()));
        await page.evaluate(()=>fixture.resize(700));
        assert.equal((await page.evaluate(()=>fixture.bounds()))[1].height,664);
    }],
    ['fill keeps the full picture and lifts only a caret that the keyboard would cover', async page => {
        await open(page);await page.evaluate(()=>{
            fixture.resize(450);fixture.viewport.mode('fill');
            fixture.viewport.caret([1100,40,2,18],{width:1280,height:720},true);fixture.viewport.layout();
        });
        const scroll=await page.evaluate(()=>({x:document.querySelector('#area').scrollLeft,y:document.querySelector('#area').scrollTop}));
        assert.deepEqual(scroll,{x:0,y:0});
        const high=await page.evaluate(()=>document.querySelector('#stream').getBoundingClientRect().top);
        assert.equal(high,0);
        await page.evaluate(()=>{
            fixture.viewport.caret([1100,650,2,18],{width:1280,height:720},true);fixture.viewport.layout();
        });
        const picture=await page.evaluate(()=>{
            const v=document.querySelector('#stream').getBoundingClientRect(),c=document.querySelector('#area').getBoundingClientRect(),bar=document.querySelector('#toolbar').getBoundingClientRect();
            const value=document.querySelector('#area').style.transform;
            const lift=!value||value==='none'?0:new DOMMatrixReadOnly(value).m42;
            return {width:v.width,area:c.height,top:lift,bottom:c.height+lift,toolbar:bar.top};
        });
        assert.equal(picture.width,picture.area?picture.width:0);
        assert.equal(picture.width,390);
        assert(picture.top<0);
        assert(picture.bottom>picture.toolbar);
    }],
    ['overlay interaction cancels editing and disconnect destroys the proxy', async page => {
        await open(page); await page.evaluate(()=>window.dispatchEvent(new Event('ivnc-overlay-interaction')));
        assert.equal(await page.evaluate(()=>fixture.input.textInput.focused()),false);
        await page.evaluate(()=>{
            fixture.input.setTextInputState({protocol:1,enabled:true,focus:'a',purpose:6});
            fixture.input.detach();fixture.input.attach();
        });
        assert.equal(await page.evaluate(()=>fixture.input.textInput.remote),null);
        assert.equal(await page.evaluate(()=>fixture.input._imeTextarea.inputMode),'text');
        assert.equal(await page.evaluate(()=>fixture.input.textInput.focused()),false);
        await page.evaluate(()=>fixture.input.destroy());
        assert.equal(await page.locator('.ivnc-text-input').count(),0);
    }],
];

await test('mobile keyboard input',async t=>{
    const work=mkdtempSync(path.join(tmpdir(),'ivnc-mobile-input-'));
    const server=await createServer({configFile:false,root,cacheDir:path.join(work,'vite'),logLevel:'error',optimizeDeps:{noDiscovery:true,include:[]},server:{host:'127.0.0.1',port:0,hmr:false},plugins:[{name:'mobile-input-fixture',configureServer(s){s.middlewares.use((req,res,next)=>{
        const app=req.url.match(/^\/api\/apps\/([ab])\/view/);
        if(app){res.setHeader('Content-Type','application/json');return res.end(JSON.stringify({url:'/__mobile-frame/'+app[1]+'/'}));}
        if(!req.url.startsWith('/__mobile'))return next();res.setHeader('Content-Type','text/html; charset=utf-8');res.end(fixture);
    })}}]});
    try{
        await server.listen();const url=`http://127.0.0.1:${server.httpServer.address().port}/__mobile-input`;
        for(const name of (process.env.BROWSERS||'chromium,webkit').split(','))await t.test(name,async t=>{
            const browser=await engines[name].launch({headless:true,...(name==='chromium'&&process.env.CHROME_BIN?{executablePath:process.env.CHROME_BIN}:{})});
            try{for(const [title,run]of cases)await t.test(title,async()=>{
                const context=await browser.newContext({...engines.devices['iPhone 13'],viewport:{width:390,height:844},reducedMotion:'reduce'}),page=await context.newPage(),errors=[];
                page.on('pageerror',e=>errors.push(e.message));
                try{await page.goto(url);await page.waitForFunction(()=>!!window.fixture);await run(page);assert.deepEqual(errors,[]);}finally{await context.close();}
            });}finally{await browser.close();}
        });
    }finally{await server.close();rmSync(work,{recursive:true,force:true});}
});
