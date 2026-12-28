// Application-owned virtual keyboard regression tests against production input/viewport modules.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { createReadStream, existsSync, mkdtempSync, rmSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { createServer } = require('vite'), engines = require('playwright');
const root = fileURLToPath(new URL('../web/ivnc/', import.meta.url));
const rimeData = path.join(root, 'node_modules/@zh-keyboard/pinyin/data');
const fixture = `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
<style>html,body{margin:0;overflow:hidden}#app{position:relative;top:var(--ivnc-visible-top,0px);height:calc(var(--ivnc-visible-height,100dvh) - var(--ivnc-toolbar-height,0px))}#area{position:relative;width:100%;height:100%;overflow:hidden}#stream,#overlayInput{position:absolute}#overlayInput{opacity:0;touch-action:none;border:0;padding:0}#toolbar{position:fixed;bottom:var(--ivnc-keyboard-inset,0px);height:36px;width:100%;background:#333}</style>
<div id="app"><div id="area"><video id="stream"></video><input id="overlayInput" readonly></div></div><div id="toolbar"></div>
<script type="module">
import {Input} from '/lib/input2.js';import {createViewport} from '/viewport.js';import {createVirtualKeyboard} from '/virtual-keyboard/virtual-keyboard.js';
const visual=Object.assign(new EventTarget(),{width:innerWidth,height:innerHeight,offsetTop:0,offsetLeft:0,scale:1});
Object.defineProperty(window,'visualViewport',{configurable:true,value:visual});
const messages=[],layoutEvents=[],pinEvents=[],video=document.querySelector('video'),overlay=document.querySelector('#overlayInput');
Object.defineProperties(video,{videoWidth:{get:()=>1280},videoHeight:{get:()=>720}});
const input=new Input(overlay,m=>messages.push(m));input.attach();window.__ivncInput=input;
const viewport=createViewport({root:document.querySelector('#app'),container:document.querySelector('#area'),video,overlay,toolbar:document.querySelector('#toolbar'),embedded:false,isPinned:()=>true,onChange:()=>input.resize()});
let keyboard;keyboard=createVirtualKeyboard({getTarget:()=>input,onVisibilityChange:active=>{input.setVirtualKeyboardActive(active);viewport.virtualOverlay(active?keyboard.element:null);viewport.caret(input.textInput.remote?.cursor,{width:1280,height:720},false)},onGeometryChange:el=>{if(keyboard?.isOpen())viewport.virtualOverlay(el)},onLayoutChange:value=>layoutEvents.push(value),onPinnedChange:value=>pinEvents.push(value)});
const press=text=>{const key=[...document.querySelectorAll('.ivnc-vkbd-key')].find(b=>b.textContent===text);if(!key)throw new Error('missing key '+text);key.dispatchEvent(new PointerEvent('pointerdown',{bubbles:true,cancelable:true,pointerType:'touch'}));key.dispatchEvent(new PointerEvent('pointerup',{bubbles:true,cancelable:true,pointerType:'touch'}))};
window.fixture={input,messages,layoutEvents,pinEvents,viewport,keyboard,visual,press,clear(){messages.length=0},resize(height,top=0,scale=1){Object.assign(visual,{height,offsetTop:top,scale});visual.dispatchEvent(new Event('resize'));viewport.layout()},rect(el){const r=(typeof el==='string'?document.querySelector(el):el).getBoundingClientRect();return {x:r.x,y:r.y,width:r.width,height:r.height,top:r.top,bottom:r.bottom}}};
</script>`;

async function start(t) {
    const work=mkdtempSync(path.join(tmpdir(),'ivnc-vkbd-'));
    const rimeRequests=[];
    const server=await createServer({configFile:false,root,cacheDir:path.join(work,'vite'),logLevel:'error',optimizeDeps:{noDiscovery:true,include:[]},server:{host:'127.0.0.1',port:0,hmr:false},plugins:[{name:'virtual-keyboard-fixture',configureServer(s){s.middlewares.use((req,res,next)=>{if(req.url.startsWith('/favicon.ico')){res.statusCode=204;return res.end()}
        if(req.url.startsWith('/rime/')){
            rimeRequests.push(req.url);
            const name=decodeURIComponent(new URL(req.url,'http://x').pathname).slice(6);const precompiled=path.join(root,'virtual-keyboard/rime-precompiled');const file=name==='rime-core.js'?path.join(root,'virtual-keyboard/rime-core.js'):name.startsWith('precompiled/')?path.normalize(path.join(precompiled,name.slice(12))):path.normalize(path.join(rimeData,name));
            const base=name.startsWith('precompiled/')?precompiled:rimeData;
            if(name!=='rime-core.js'&&path.relative(base,file).startsWith('..')||!existsSync(file)||!statSync(file).isFile()){res.statusCode=404;return res.end()}
            res.setHeader('Content-Type',file.endsWith('.wasm')?'application/wasm':file.endsWith('.js')?'text/javascript':file.endsWith('.yaml')?'text/yaml':'text/plain');return createReadStream(file).pipe(res);
        }
        if(!req.url.startsWith('/__vkbd'))return next();res.setHeader('Content-Type','text/html; charset=utf-8');res.end(fixture)})}}]});
    await server.listen();
    return {server,work,rimeRequests,url:`http://127.0.0.1:${server.httpServer.address().port}/__vkbd`};
}
async function openPage(browser,url,disableWorker=false) {
    const context=await browser.newContext({...engines.devices['iPhone 13'],viewport:{width:844,height:390},reducedMotion:'reduce'});
    if(disableWorker)await context.addInitScript(()=>{window.Worker=undefined});
    const page=await context.newPage(),errors=[];
    page.on('pageerror',e=>errors.push(e.message));
    page.on('console',e=>{if(e.type()==='error')errors.push('console:'+e.text())});
    await page.goto(url);await page.waitForFunction(()=>!!window.fixture);
    return {context,page,errors};
}
const press=(page,text)=>page.evaluate(text=>fixture.press(text),text);
const keyMessages=page=>page.evaluate(()=>fixture.messages.filter(m=>/^(t,|kd,|ku,)/.test(m)));

await test('application virtual keyboard',async t=>{
    const {server,work,rimeRequests,url}=await start(t);
    try{
        for(const name of (process.env.BROWSERS||'webkit').split(','))await t.test(name,async t=>{
            const browser=await engines[name].launch({headless:true,...(name==='chromium'&&process.env.CHROME_BIN?{executablePath:process.env.CHROME_BIN}:{})});
            try{
                await t.test('a disconnected target cannot accumulate composition or resume a held key',async()=>{
                    const {context,page}=await openPage(browser,url,true);
                    try{
                        await page.evaluate(()=>{
                            const {input,keyboard}=fixture;
                            keyboard.open();
                            keyboard.setMode('zh');
                            const key=document.querySelector('.ivnc-vkbd-key[aria-label="⌫"]');
                            key.dispatchEvent(new PointerEvent('pointerdown',{bubbles:true,cancelable:true}));
                            keyboard.cancelComposition();
                            input.detach_context();
                            fixture.clear();
                            fixture.press('a');
                            input.attach_context();
                        });
                        await page.waitForTimeout(550);
                        assert.equal(await page.evaluate(()=>fixture.keyboard.composition()),'');
                        assert.deepEqual(await keyMessages(page),[]);
                    }finally{await context.close()}
                });
                await t.test('opens without focusing editable input and English keys do not resize the video',async()=>{
                    const {context,page,errors}=await openPage(browser,url);
                    try{
                        const before=await page.evaluate(()=>({active:document.activeElement?.tagName,video:fixture.rect('#stream'),app:fixture.rect('#app')}));
                        await page.evaluate(()=>{fixture.keyboard.open();fixture.keyboard.setMode('en')});
                        const after=await page.evaluate(()=>({active:document.activeElement?.tagName,video:fixture.rect('#stream'),app:fixture.rect('#app'),open:fixture.keyboard.isOpen(),textarea:fixture.input.textInput.focused()}));
                        assert.equal(after.open,true);assert.equal(after.textarea,false);assert.notEqual(after.active,'TEXTAREA');assert.notEqual(after.active,'INPUT');
                        assert.equal(await page.evaluate(()=>fixture.keyboard.element.style.getPropertyValue('--ivnc-vkbd-surface-alpha')),'0.30');
                        assert.deepEqual(after.video,before.video);assert.deepEqual(after.app,before.app);
                        assert.equal(await page.locator('.ivnc-vkbd-opacity').count(),0,'opacity belongs in settings, not the keyboard top row');
                        assert.equal(await page.locator('.ivnc-vkbd-tool.system').count(),0,'system keyboard switch belongs in settings');
                        assert.equal(await page.locator('.ivnc-vkbd-tool.size').count(),0,'size toggle belongs in settings');
                        const controls=await page.evaluate(()=>[...document.querySelectorAll('.ivnc-vkbd-top > *')].map(el=>el.className));
                        assert.deepEqual(controls.slice(0,2),['ivnc-vkbd-tool drag','ivnc-vkbd-tool pin']);
                        assert(controls.at(-2).includes('collapse')&&controls.at(-1).includes('close'),JSON.stringify(controls));
                        assert.equal(await page.locator('.ivnc-vkbd-tool.close').textContent(),'x');
                        await page.evaluate(()=>fixture.keyboard.setSurfaceOpacity(.55));
                        const alphas=await page.evaluate(()=>({surface:fixture.keyboard.element.style.getPropertyValue('--ivnc-vkbd-surface-alpha'),key:fixture.keyboard.element.style.getPropertyValue('--ivnc-vkbd-key-alpha'),video:fixture.rect('#stream')}));
                        assert.equal(alphas.surface,'0.55');assert.equal(alphas.key,'0.67');assert.deepEqual(alphas.video,before.video);
                        for(const c of ['a','⇧','Z','⌫','↵','←','↑','↓','→']) await press(page,c);
                        const m=await keyMessages(page);
                        assert.deepEqual(m,['kd,97','ku,97','kd,65505','kd,90','ku,90','ku,65505','kd,65288','ku,65288','kd,65293','ku,65293','kd,65361','ku,65361','kd,65362','ku,65362','kd,65364','ku,65364','kd,65363','ku,65363']);
                        assert.deepEqual(errors,[]);
                    }finally{await context.close();}
                });
                await t.test('numeric purpose chooses keypad and password purpose blocks Chinese mode',async()=>{
                    const {context,page,errors}=await openPage(browser,url);
                    try{
                        await page.evaluate(()=>fixture.input.setTextInputState({protocol:1,enabled:true,focus:'n',purpose:8}));
                        await page.evaluate(()=>fixture.keyboard.open());
                        assert.equal(await page.evaluate(()=>fixture.keyboard.mode()),'en');
                        await page.evaluate(()=>fixture.keyboard.setMode('zh'));
                        assert.equal(await page.evaluate(()=>fixture.keyboard.mode()),'en');
                        await page.evaluate(()=>fixture.input.setTextInputState({protocol:1,enabled:true,focus:'n',purpose:3}));
                        await page.evaluate(()=>{fixture.keyboard.close();fixture.keyboard.open()});
                        assert.equal(await page.evaluate(()=>fixture.keyboard.mode()),'num');
                        await press(page,'7');await press(page,'.');
                        assert.deepEqual(await keyMessages(page),['kd,55','ku,55','kd,46','ku,46']);
                        assert.deepEqual(errors,[]);
                    }finally{await context.close();}
                });
                await t.test('virtual keyboard never shifts the picture, even over a covered caret',async()=>{
                    const {context,page,errors}=await openPage(browser,url);
                    try{
                        await page.evaluate(()=>fixture.input.setTextInputState({protocol:1,enabled:true,focus:'c',purpose:0,cursor:[10,700,10,20]}));
                        const before=await page.evaluate(()=>({video:fixture.rect('#stream'),kb:fixture.rect(fixture.keyboard.element)}));
                        await page.evaluate(()=>fixture.keyboard.open());
                        await page.waitForTimeout(30);
                        const after=await page.evaluate(()=>({video:fixture.rect('#stream'),kb:fixture.rect(fixture.keyboard.element)}));
                        assert.equal(after.video.width,before.video.width);assert.equal(after.video.height,before.video.height);
                        assert.equal(after.video.y,before.video.y,'virtual keyboard must not shift the unscaled video');
                        assert.deepEqual(errors,[]);
                    }finally{await context.close();}
                });
                await t.test('pinyin engine produces candidates and commits selected Chinese text once',async()=>{
                    const {context,page,errors}=await openPage(browser,url);
                    try{
                        await page.evaluate(()=>fixture.keyboard.open());
                        for(const c of ['n','i','h','a','o']) await press(page,c);
                        await page.waitForFunction(()=>document.querySelector('.ivnc-vkbd-candidate')||/unavailable|不可用/.test(document.querySelector('.ivnc-vkbd-status')?.textContent||''),null,{timeout:20000});
                        const status=await page.evaluate(()=>document.querySelector('.ivnc-vkbd-status')?.textContent||'');
                        assert.equal(status,'','pinyin status: '+status+' error:'+await page.evaluate(()=>fixture.keyboard.engineError()));
                        const candidates=await page.evaluate(()=>[...document.querySelectorAll('.ivnc-vkbd-candidate')].map(b=>b.textContent));
                        assert(candidates.some(x=>x.includes('你')),'candidates should include 你/你好: '+candidates.join(','));
                        const candidateLayout=await page.evaluate(()=>{
                            const rows=document.querySelector('.ivnc-vkbd-rows').getBoundingClientRect(),bar=document.querySelector('.ivnc-vkbd-inputbar').getBoundingClientRect(),first=document.querySelector('.ivnc-vkbd-candidate').getBoundingClientRect();
                            return {rowsBottom:rows.bottom,barTop:bar.top,firstTop:first.top,barDisplay:getComputedStyle(document.querySelector('.ivnc-vkbd-inputbar')).display};
                        });
                        assert.equal(candidateLayout.barDisplay,'flex');
                        assert(candidateLayout.barTop>=candidateLayout.rowsBottom-1,JSON.stringify(candidateLayout));
                        assert(Math.abs(candidateLayout.firstTop-candidateLayout.barTop)<8,JSON.stringify(candidateLayout));
                        assert(rimeRequests.some(x=>x.includes('/rime/precompiled/luna_pinyin.table.bin')),'precompiled dictionary should be used: '+rimeRequests.join(','));
                        assert(!rimeRequests.some(x=>x.includes('/rime/source/')),'device-side source compilation should not be needed: '+rimeRequests.join(','));
                        await page.evaluate(()=>document.querySelector('.ivnc-vkbd-candidate').dispatchEvent(new PointerEvent('pointerdown',{bubbles:true,cancelable:true,pointerType:'touch'})));
                        await page.waitForTimeout(100);
                        const committed=(await keyMessages(page)).filter(m=>m.startsWith('t,'));
                        assert.equal(committed.length,1);
                        assert(committed[0].length>2);
                        assert.deepEqual(errors,[]);
                    }finally{await context.close();}
                });
                await t.test('candidates automatically wrap downward in the separate bottom row',async()=>{
                    const {context,page,errors}=await openPage(browser,url);
                    try{
                        await page.evaluate(()=>fixture.keyboard.open());
                        await press(page,'a');
                        await page.waitForFunction(()=>document.querySelector('.ivnc-vkbd-candidate'),null,{timeout:20000});
                        await page.evaluate(()=>{fixture.keyboard.element.style.width='320px'});
                        await page.waitForFunction(()=>new Set([...document.querySelectorAll('.ivnc-vkbd-candidate')].map(el=>Math.round(el.getBoundingClientRect().top))).size>1,null,{timeout:10000});
                        const metrics=await page.evaluate(()=>{
                            const panel=fixture.keyboard.element.getBoundingClientRect(),bar=document.querySelector('.ivnc-vkbd-inputbar').getBoundingClientRect(),buttons=[...document.querySelectorAll('.ivnc-vkbd-candidate')].map(el=>el.getBoundingClientRect());
                            return {count:buttons.length,tops:new Set(buttons.map(r=>Math.round(r.top))).size,panelBottom:panel.bottom,viewport:innerHeight,barBottom:bar.bottom,wrap:getComputedStyle(document.querySelector('.ivnc-vkbd-candidates')).flexWrap};
                        });
                        assert(metrics.count>3,JSON.stringify(metrics));
                        assert.equal(metrics.wrap,'wrap');
                        assert(metrics.tops>1,JSON.stringify(metrics));
                        assert(metrics.panelBottom<=metrics.viewport+1,JSON.stringify(metrics));
                        assert(metrics.barBottom<=metrics.viewport+1,JSON.stringify(metrics));
                        const last=await page.evaluate(()=>{
                            const buttons=[...document.querySelectorAll('.ivnc-vkbd-candidate')],button=buttons.at(-1);
                            const text=button.textContent.replace(/^\d+\./,'');
                            button.dispatchEvent(new PointerEvent('pointerdown',{bubbles:true,cancelable:true,pointerType:'touch'}));
                            return text;
                        });
                        await page.waitForTimeout(100);
                        assert.equal((await keyMessages(page)).at(-1),'t,'+last,'selecting a wrapped lower-row candidate should commit that exact candidate');
                        assert.deepEqual(errors,[]);
                    }finally{await context.close();}
                });
                await t.test('partial candidate selection preserves remaining pinyin and backspace stays local',async()=>{
                    const {context,page,errors}=await openPage(browser,url);
                    try{
                        await page.evaluate(()=>fixture.keyboard.open());
                        for(const c of ['n','i','h','a','o']) await press(page,c);
                        await page.waitForFunction(()=>document.querySelectorAll('.ivnc-vkbd-candidate').length>1,null,{timeout:20000});
                        await page.evaluate(()=>document.querySelectorAll('.ivnc-vkbd-candidate')[1].dispatchEvent(new PointerEvent('pointerdown',{bubbles:true,cancelable:true,pointerType:'touch'})));
                        await page.waitForFunction(()=>fixture.keyboard.composition()==='hao'&&document.querySelector('.ivnc-vkbd-candidate'),null,{timeout:10000});
                        assert.deepEqual(await keyMessages(page),['t,你']);
                        await press(page,'⌫');
                        assert.equal(await page.evaluate(()=>fixture.keyboard.composition()),'ha');
                        assert.deepEqual(await keyMessages(page),['t,你']);
                        await press(page,'⌫');await press(page,'⌫');
                        assert.equal(await page.evaluate(()=>fixture.keyboard.composition()),'');
                        await press(page,'⌫');
                        assert.deepEqual(await keyMessages(page),['t,你','kd,65288','ku,65288']);
                        assert.deepEqual(errors,[]);
                    }finally{await context.close();}
                });
                await t.test('keyboard can be dragged and resized freely, pin state toggles, and double tap is detected',async()=>{
                    const {context,page,errors}=await openPage(browser,url);
                    try{
                        await page.evaluate(()=>{fixture.doubleTaps=0;fixture.input.onscreendoubletap=()=>fixture.doubleTaps++});
                        await page.touchscreen.tap(180,100);await page.waitForTimeout(80);await page.touchscreen.tap(182,101);
                        await page.waitForFunction(()=>fixture.doubleTaps===1,null,{timeout:2000});
                        await page.evaluate(()=>fixture.keyboard.open());
                        const initial=await page.evaluate(()=>fixture.rect(fixture.keyboard.element));
                        const resize=await page.locator('.ivnc-vkbd-resize').boundingBox();
                        assert(resize&&resize.width>=28,JSON.stringify(resize));
                        await page.mouse.move(resize.x+resize.width/2,resize.y+resize.height/2);
                        await page.mouse.down();await page.mouse.move(resize.x+resize.width/2-110,resize.y+resize.height/2+32,{steps:4});await page.mouse.up();
                        const resized=await page.evaluate(()=>({rect:fixture.rect(fixture.keyboard.element),layout:fixture.keyboard.layout()}));
                        assert(resized.rect.width<initial.width-80,JSON.stringify({initial,resized}));
                        assert(resized.layout.keyHeight>30,JSON.stringify(resized));
                        assert.equal(await page.evaluate(()=>fixture.layoutEvents.at(-1)?.width),resized.layout.width);
                        const before=resized.rect;
                        const drag=await page.locator('.ivnc-vkbd-tool.drag').boundingBox();
                        await page.mouse.move(drag.x+drag.width/2,drag.y+drag.height/2);
                        await page.mouse.down();await page.mouse.move(drag.x+drag.width/2+42,drag.y+drag.height/2-64,{steps:4});await page.mouse.up();
                        const moved=await page.evaluate(()=>({rect:fixture.rect(fixture.keyboard.element),layout:fixture.keyboard.layout()}));
                        assert(moved.layout,'drag should create a free layout');
                        assert(Math.abs(moved.rect.x-(before.x+42))<3,JSON.stringify({before,moved}));
                        assert(moved.rect.y<before.y,JSON.stringify({before,moved}));
                        assert(moved.rect.bottom<=390.5,JSON.stringify({before,moved}));
                        await page.evaluate(()=>document.querySelector('.ivnc-vkbd-tool.collapse').dispatchEvent(new PointerEvent('pointerdown',{bubbles:true,cancelable:true,pointerType:'touch'})));
                        assert.equal(await page.evaluate(()=>fixture.keyboard.collapsed()),true);
                        assert.equal(await page.evaluate(()=>fixture.keyboard.pinned()),true,'collapsing should pin the keyboard');
                        assert.equal(await page.evaluate(()=>fixture.pinEvents.at(-1)),true);
                        assert.equal(await page.locator('.ivnc-vkbd-rows').isHidden(),true);
                        assert.equal(await page.locator('.ivnc-vkbd-resize').isHidden(),true);
                        assert.equal(await page.locator('.ivnc-vkbd-tool.collapse').textContent(),'⌃');
                        await page.evaluate(()=>fixture.keyboard.open());
                        assert.equal(await page.evaluate(()=>fixture.keyboard.collapsed()),false,'programmatic open should expand a collapsed keyboard');
                        assert.equal(await page.locator('.ivnc-vkbd-rows').isVisible(),true);
                        await page.evaluate(()=>document.querySelector('.ivnc-vkbd-tool.pin').dispatchEvent(new PointerEvent('pointerdown',{bubbles:true,cancelable:true,pointerType:'touch'})));
                        assert.equal(await page.evaluate(()=>fixture.keyboard.pinned()),false);
                        assert.equal(await page.evaluate(()=>fixture.pinEvents.at(-1)),false);
                        await page.evaluate(()=>document.querySelector('.ivnc-vkbd-tool.pin').dispatchEvent(new PointerEvent('pointerdown',{bubbles:true,cancelable:true,pointerType:'touch'})));
                        assert.equal(await page.evaluate(()=>fixture.keyboard.pinned()),true);
                        assert.equal(await page.evaluate(()=>fixture.pinEvents.at(-1)),true);
                        await page.evaluate(()=>fixture.keyboard.close('button'));
                        assert.equal(await page.evaluate(()=>fixture.keyboard.pinned()),false);
                        assert.equal(await page.evaluate(()=>fixture.pinEvents.at(-1)),false);
                        assert.equal(await page.evaluate(()=>fixture.keyboard.isOpen()),false);
                        assert.deepEqual(errors,[]);
                    }finally{await context.close();}
                });
                await t.test('main-thread fallback produces candidates when workers are unavailable',async()=>{
                    const {context,page,errors}=await openPage(browser,url,true);
                    try{
                        await page.evaluate(()=>fixture.keyboard.open());
                        for(const c of ['n','i']) await press(page,c);
                        await page.waitForFunction(()=>document.querySelector('.ivnc-vkbd-candidate'),null,{timeout:20000});
                        const candidates=await page.evaluate(()=>[...document.querySelectorAll('.ivnc-vkbd-candidate')].map(b=>b.textContent));
                        assert(candidates.some(x=>x.includes('你')),'fallback candidates: '+candidates.join(','));
                        assert.deepEqual(errors,[]);
                    }finally{await context.close();}
                });
            }finally{await browser.close();}
        });
    }finally{await server.close();rmSync(work,{recursive:true,force:true});}
});
