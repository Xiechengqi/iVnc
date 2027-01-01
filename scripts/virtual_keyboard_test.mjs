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
<style>html,body{margin:0;overflow:hidden}#app{position:relative;top:var(--ivnc-visible-top,0px);height:calc(var(--ivnc-visible-height,100dvh) - var(--ivnc-toolbar-height,0px))}#area{position:relative;width:100%;height:100%;overflow:hidden}#stream,#overlayInput{position:absolute}#overlayInput{opacity:0;touch-action:none;border:0;padding:0}#toolbar{position:fixed;box-sizing:border-box;z-index:1003;background:#333}#toolbar[hidden]{display:none}</style>
<div id="app"><div id="area"><video id="stream"></video><input id="overlayInput" readonly></div></div><div id="toolbar" class="taskbar pinned"></div>
<script type="module">
import {Input} from '/lib/input2.js';import {createViewport} from '/viewport.js';import {createVirtualKeyboard} from '/virtual-keyboard/virtual-keyboard.js';
import {createToolbar} from '/toolbar.js';
const visual=Object.assign(new EventTarget(),{width:innerWidth,height:innerHeight,offsetTop:0,offsetLeft:0,scale:1});
Object.defineProperty(window,'visualViewport',{configurable:true,value:visual});
const messages=[],layoutEvents=[],pinEvents=[],video=document.querySelector('video'),overlay=document.querySelector('#overlayInput');
Object.defineProperties(video,{videoWidth:{get:()=>1280},videoHeight:{get:()=>720}});
const input=new Input(overlay,m=>messages.push(m));input.attach();window.__ivncInput=input;
const bar=document.querySelector('#toolbar'),toolbar=createToolbar({element:bar});
toolbar.addAppControl(document.createElement('button'));
const viewport=createViewport({root:document.querySelector('#app'),container:document.querySelector('#area'),video,overlay,toolbar:bar,embedded:false,isPinned:()=>!bar.hidden,onChange:()=>input.resize()});
const syncOverlay=el=>{viewport.virtualOverlay(el);toolbar.virtualOverlay(el)};
let keyboard;keyboard=createVirtualKeyboard({getTarget:()=>input,initialLayout:window.savedLayout,onVisibilityChange:active=>{input.setVirtualKeyboardActive(active);syncOverlay(active?keyboard.element:null);viewport.caret(input.textInput.remote?.cursor,{width:1280,height:720},false)},onGeometryChange:el=>{if(keyboard?.isOpen())syncOverlay(el)},onLayoutChange:value=>layoutEvents.push(value),onPinnedChange:value=>pinEvents.push(value)});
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
async function openPage(browser,url,{disableWorker=false,width=844,height=390,layout}={}) {
    const context=await browser.newContext({...engines.devices['iPhone 13'],viewport:{width,height},reducedMotion:'reduce'});
    // WebKit on Linux reports zero touch points even with the iPhone touch profile.
    await context.addInitScript(()=>{if(!navigator.maxTouchPoints)Object.defineProperty(navigator,'maxTouchPoints',{value:5})});
    if(layout)await context.addInitScript(value=>{window.savedLayout=value},layout);
    if(disableWorker)await context.addInitScript(()=>{window.Worker=undefined});
    const page=await context.newPage(),errors=[];
    page.on('pageerror',e=>errors.push(e.message));
    page.on('console',e=>{if(e.type()==='error')errors.push('console:'+e.text())});
    await page.goto(url);await page.waitForFunction(()=>!!window.fixture);
    return {context,page,errors};
}
const press=(page,text)=>page.evaluate(text=>fixture.press(text),text);
const keyMessages=page=>page.evaluate(()=>fixture.messages.filter(m=>/^(t,|kd,|ku,)/.test(m)));

const geometry=page=>page.evaluate(()=>{
    const {rect,keyboard}=fixture;
    const boxes=selector=>Array.from(document.querySelectorAll(selector),rect);
    return {
        panel:rect(keyboard.element),top:rect('.ivnc-vkbd-top'),tools:boxes('.ivnc-vkbd-tool'),
        rows:boxes('.ivnc-vkbd-row'),keys:Array.from(document.querySelectorAll('.ivnc-vkbd-row'),row=>Array.from(row.children,rect)),
        resize:rect('.ivnc-vkbd-resize'),assist:rect('.toolbar-assist'),video:rect('#stream')
    };
});

// WebKit rounds flex widths differently by a fraction of a pixel when a row is rebuilt.
function assertSame(actual,expected,label='geometry',where='') {
    if(typeof expected==='number')return assert(Math.abs(actual-expected)<.5,`${label}${where}: ${actual} instead of ${expected}`);
    assert.deepEqual(Object.keys(actual),Object.keys(expected),label+where);
    for(const key of Object.keys(expected))assertSame(actual[key],expected[key],label,where+'.'+key);
}

async function assertIdle(page) {
    const idle=await page.evaluate(()=>{
        const panel=fixture.keyboard.element,toolbar=document.querySelector('#toolbar');
        const buttons=[...toolbar.querySelectorAll('button')].filter(b=>b.offsetWidth&&b.offsetHeight);
        return {
            hidden:getComputedStyle(document.querySelector('.ivnc-vkbd-inputbar')).visibility==='hidden',
            hits:buttons.map(b=>{
                const {x,y,width,height}=b.getBoundingClientRect();
                return b.contains(document.elementFromPoint(x+width/2,y+height/2));
            }),
            gap:toolbar.getBoundingClientRect().top-panel.getBoundingClientRect().bottom,
            glass:panel.classList.contains('free')?null:parseFloat(getComputedStyle(panel,'::before').height)
        };
    });
    assert(idle.hidden&&idle.hits.length>=2&&idle.hits.every(Boolean),JSON.stringify(idle));
    if(idle.glass!==null)assert.equal(idle.glass,idle.gap,'glass ends where the toolbar begins');
}

async function checkCandidates(page) {
    const layout=await page.evaluate(()=>{
        const {rect,keyboard}=fixture,panel=rect(keyboard.element),layer=rect('.ivnc-vkbd-inputbar');
        const list=document.querySelector('.ivnc-vkbd-candidates');
        return {
            layer,panel,rows:rect('.ivnc-vkbd-rows'),screen:innerHeight,overflow:list.scrollHeight-list.clientHeight,
            buttons:Array.from(list.children,b=>{
                const box=rect(b);
                return {...box,text:b.textContent,hit:document.elementFromPoint(box.x+box.width/2,box.y+box.height/2)===b};
            })
        };
    });
    const {layer,panel,rows,screen,overflow,buttons}=layout;
    assert.equal(layer.top,panel.bottom);
    assert.equal(layer.x,panel.x);
    assert.equal(layer.width,panel.width);
    assert(layer.top>=rows.bottom&&layer.bottom<=screen,JSON.stringify(layout));
    assert(buttons.length >= 10 && buttons.length <= 30, JSON.stringify(buttons));
    assert.equal(overflow,0,JSON.stringify(buttons));
    assert(new Set(buttons.map(b=>b.top)).size<=(panel.width<600?2:1),JSON.stringify(buttons));
    for(const b of buttons){
        assert(b.hit&&b.height>=32&&b.top>=layer.top&&b.bottom<=layer.bottom,JSON.stringify(b));
        assert(b.x>=layer.x&&b.x+b.width<=layer.x+layer.width,JSON.stringify(b));
        assert.doesNotMatch(b.text,/^\d+\./);
    }
    return buttons;
}

async function tapNihao(page,before,label) {
    // Aim every tap using only the original key positions.
    const {points,blocked}=await page.evaluate(()=>{
        const centres={},blocked=[];
        for(const key of document.querySelectorAll('.ivnc-vkbd-key')){
            const r=fixture.rect(key),x=r.x+r.width/2,y=r.y+r.height/2;
            centres[key.textContent]=[x,y];
            if(document.elementFromPoint(x,y)!==key)blocked.push(key.textContent);
        }
        return {points:Array.from('nihao',c=>centres[c]),blocked};
    });
    for(const [x,y] of points){
        await page.touchscreen.tap(x,y);
        await page.waitForTimeout(180);
        assertSame(await geometry(page),before,label);
    }
    const composition=await page.evaluate(()=>fixture.keyboard.composition());
    assert.deepEqual({composition,blocked},{composition:'nihao',blocked:[]},label);
    assert(before.assist.height>0&&before.assist.bottom<=before.panel.top-8,label);
    assert.equal(await page.locator('.ivnc-vkbd-top .ivnc-vkbd-preedit').textContent(),'nihao');
    const choice=page.locator('.ivnc-vkbd-candidate').filter({hasText:/^你好$/}).first();
    await choice.waitFor({timeout:20000});
    await checkCandidates(page);
    assertSame(await geometry(page),before,label);
    await choice.tap();
    await page.waitForFunction(()=>!fixture.keyboard.composition());
    assert.deepEqual(await keyMessages(page),['t,你好']);
    assertSame(await geometry(page),before,label);
    await assertIdle(page);
}

async function tapPinyin(page, text, first) {
    for (const letter of text) await page.locator('.ivnc-vkbd-key[aria-label="' + letter + '"]').tap();
    await page.waitForFunction(first => document.querySelector('.ivnc-vkbd-candidate')?.textContent === first,
        first, { timeout: 20000 });
    assert.equal(await page.evaluate(() => fixture.keyboard.composition()), text);
}

async function checkMore(page, free) {
    const lang = free ? 'zh' : 'en';
    await page.evaluate(async lang => {
        (await import('/lib/i18n.js')).setLang(lang);
        fixture.clear();
    }, lang);
    const before = await geometry(page);
    const more = page.getByRole('button', { name: free ? '更多候选词' : 'More candidates', exact: true });
    const toggle = page.locator('.ivnc-vkbd-more');
    const choices = page.locator('.ivnc-vkbd-candidate');
    const layer = page.locator('.ivnc-vkbd-inputbar');
    const list = page.locator('.ivnc-vkbd-candidates');
    const folded = async () => {
        assert.equal(await toggle.getAttribute('aria-expanded'), 'false');
        assert.equal(await layer.isVisible(), false);
        assert.equal(await page.evaluate(() => fixture.keyboard.composition()), '');
    };

    // Rime promotes a pick on the next use of that syllable in the same session.
    if (free) await tapPinyin(page, 'ji', '及');
    else await tapPinyin(page, 'yi', '一');
    const preview = await checkCandidates(page);
    const button = await more.boundingBox(), small = await layer.boundingBox();
    assert(button.width >= 34 && button.height >= 32);
    assert.equal(button.y, preview[0].top);
    assert.equal(button.x + button.width, small.x + small.width - 4);
    assert.equal(await more.getAttribute('aria-expanded'), 'false');
    assertSame(await geometry(page), before);
    await more.tap();
    assert.equal(await more.getAttribute('aria-expanded'), 'true');
    assertSame(await more.boundingBox(), button);
    assertSame(await geometry(page), before);
    const open = await layer.boundingBox();
    assert(open.y >= before.top.bottom && open.y <= before.rows[0].top);
    assert.equal(open.y + open.height, small.y + small.height);
    assert(before.assist.bottom <= before.panel.top || before.assist.top >= open.y + open.height);
    const hitTests = await page.evaluate(() => {
        const hit = el => {
            const r = el.getBoundingClientRect();
            return document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2);
        };
        const layer = document.querySelector('.ivnc-vkbd-inputbar');
        return [...document.querySelectorAll('.ivnc-vkbd-key,.ivnc-vkbd-resize')].every(el => layer.contains(hit(el)))
            && [...document.querySelectorAll('.ivnc-vkbd-tool,.ivnc-vkbd-preedit,.toolbar-assist')].every(el => el.contains(hit(el)));
    });
    assert(hitTests, 'only the keys and resize handle should be covered');
    assert(await choices.count() > 30);
    const last = choices.last();
    const expected = await last.textContent();
    const scrollToEnd = async () => {
        await list.evaluate(el => { el.scrollTop = el.scrollHeight; });
        assert(await list.evaluate(el => el.scrollTop > 0 && el.lastElementChild.getBoundingClientRect().bottom <= el.getBoundingClientRect().bottom));
        assertSame(await more.boundingBox(), button);
    };
    await scrollToEnd();
    await more.tap();
    assert.equal(await more.getAttribute('aria-expanded'), 'false');
    assert.deepEqual(await checkCandidates(page), preview);
    await more.tap();
    assert.equal(await list.evaluate(el => el.scrollTop), 0);
    await scrollToEnd();
    await last.tap();
    await page.waitForFunction(() => !fixture.keyboard.composition());
    assert.deepEqual(await keyMessages(page), ['t,' + expected]);
    await folded();
    assertSame(await geometry(page), before);

    await tapPinyin(page, 'a', '啊');
    assert.equal(await toggle.isVisible(), false, 'all choices fit');
    await page.locator('.ivnc-vkbd-key[aria-label="⌫"]').tap();
    await folded();

    // The mode and clear actions are also used when the application input context changes.
    for (const action of ['clear', 'mode', 'collapse', 'close']) {
        await tapPinyin(page, 's', '是');
        await more.tap();
        assert.equal(await choices.count(), 200);
        if (action === 'clear') await page.evaluate(() => fixture.keyboard.cancelComposition());
        else if (action === 'mode') await page.evaluate(() => fixture.keyboard.setMode('en'));
        else await page.locator('.ivnc-vkbd-tool.' + action).tap();
        await folded();
        if (action === 'mode') await page.locator('.ivnc-vkbd-key.language').tap();
        if (action === 'collapse') await page.locator('.ivnc-vkbd-tool.collapse').tap();
        if (action === 'close') await page.evaluate(() => fixture.keyboard.open());
    }
    await assertIdle(page);
    assert.deepEqual(await keyMessages(page), ['t,' + expected]);
}

function luminance(rgb) {
    assert.match(rgb,/^rgb\(/,'opaque colour required: '+rgb);
    const [r,g,b]=rgb.match(/\d+/g).map(n=>n/255).map(c=>c<=.04045?c/12.92:((c+.055)/1.055)**2.4);
    return .2126*r+.7152*g+.0722*b;
}

await test('application virtual keyboard',async t=>{
    const {server,work,rimeRequests,url}=await start(t);
    try{
        for(const name of (process.env.BROWSERS||'webkit').split(','))await t.test(name,async t=>{
            const browser=await engines[name].launch({headless:true,...(name==='chromium'&&process.env.CHROME_BIN?{executablePath:process.env.CHROME_BIN}:{})});
            try{
                await t.test('a disconnected target cannot accumulate composition or resume a held key',async()=>{
                    const {context,page}=await openPage(browser,url,{disableWorker:true});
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
                        await page.evaluate(()=>{document.querySelector('#toolbar').hidden=true;fixture.viewport.layout()});
                        assert.equal((await geometry(page)).panel.bottom,390-40);
                        await page.evaluate(()=>{document.querySelector('#toolbar').hidden=false;fixture.viewport.layout()});
                        await page.waitForFunction(()=>fixture.rect('.ivnc-virtual-keyboard').bottom===fixture.rect('#toolbar').top);
                        await assertIdle(page);
                        assert.deepEqual(errors,[]);
                    }finally{await context.close();}
                });
                for(const [width,height] of [[390,844],[360,640],[844,390]]){
                    await t.test('more candidates with docked and dragged keys at '+width+'x'+height, async () => {
                        const {context, page, errors} = await openPage(browser, url, {width, height});
                        try {
                            await page.evaluate(() => fixture.keyboard.open());
                            await checkMore(page, false);
                            const docked = await geometry(page);
                            const {x, y} = await page.locator('.ivnc-vkbd-tool.drag').boundingBox();
                            await page.mouse.move(x+16, y+16);
                            await page.mouse.down();
                            await page.mouse.move(x+16, y-44, {steps: 6});
                            await page.mouse.up();
                            assert.equal((await geometry(page)).panel.top, docked.panel.top-60);
                            await checkMore(page, true);
                            assert.deepEqual(errors, []);
                        } finally { await context.close(); }
                    });
                    if(width<600)await t.test('every key stays tappable after dragging up 60px at '+width+'x'+height,async()=>{
                        for(const size of ['compact','standard']){
                            const {context,page,errors}=await openPage(browser,url,{width,height});
                            try{
                                await page.evaluate(size=>{fixture.keyboard.setSize(size);fixture.keyboard.open()},size);
                                const docked=await geometry(page);
                                const {x,y}=await page.locator('.ivnc-vkbd-tool.drag').boundingBox();
                                await page.mouse.move(x+16,y+16);await page.mouse.down();
                                await page.mouse.move(x+16,y+16-60,{steps:12});await page.mouse.up();
                                const raised=await geometry(page);
                                assert.equal(raised.panel.top,docked.panel.top-60);
                                await tapNihao(page,raised,[width,height,'raised',size].join(' '));
                                assert.deepEqual(errors,[]);
                            }finally{await context.close();}
                        }
                    });
                    await t.test('fixed key positions and touch input at '+width+'x'+height,async()=>{
                        const {context,page,errors}=await openPage(browser,url,{width,height});
                        try{
                            await page.evaluate(()=>fixture.keyboard.open());
                            for(const free of [false,true])for(const size of ['compact','standard']){
                                const label=[width,height,free?'dragged':'docked',size].join(' ');
                                await page.evaluate(size=>{fixture.clear();fixture.keyboard.setSize(size)},size);
                                if(free){
                                    const {x,y}=await page.locator('.ivnc-vkbd-tool.drag').boundingBox();
                                    await page.mouse.move(x+16,y+16);await page.mouse.down();
                                    await page.mouse.move(x+16,y-40);await page.mouse.move(x+16,height-5);await page.mouse.up();
                                }
                                const before=await geometry(page);
                                assert.equal(await page.evaluate(()=>!!fixture.keyboard.layout()),free);
                                assert.equal(height-before.panel.bottom,width<600?76:44,label);
                                await assertIdle(page);
                                await tapNihao(page,before,label);
                                await page.locator('.ivnc-vkbd-key.language').tap();
                                assert.equal(await page.evaluate(()=>fixture.keyboard.mode()),'en');
                                assertSame(await geometry(page),before,label);
                                // The third row has fewer punctuation keys. Its two end controls stay put.
                                const common=({keys,...fixed})=>({...fixed,keys:[keys[0],keys[1],keys[2][0],keys[2].at(-1),keys[3]]});
                                for(const key of ['123','#+=']){
                                    await press(page,key);
                                    assertSame(common(await geometry(page)),common(before),label+' '+key);
                                }
                                await press(page,'中');
                                assertSame(await geometry(page),before,label);
                            }
                            assert(rimeRequests.some(x=>x.includes('/rime/precompiled/luna_pinyin.table.bin')),'precompiled dictionary should be used');
                            assert(!rimeRequests.some(x=>x.includes('/rime/source/')),'device-side source compilation should not be needed');
                            assert.deepEqual(errors,[]);
                        }finally{await context.close();}
                    });
                }
                await t.test('the candidate preview fits below the keys at 360px and gaps shield the toolbar',async()=>{
                    const {context,page,errors}=await openPage(browser,url,{width:360,height:640});
                    try{
                        await page.evaluate(()=>{
                            fixture.keyboard.open();
                            fixture.hits=[];
                            for(const id of ['toolbar','app'])document.getElementById(id).addEventListener('click',()=>fixture.hits.push(id));
                        });
                        const before=await geometry(page);
                        for(const word of ['nihao','shijian','mingtianjian','yixiazi','shoujihao','ni']){
                            await page.evaluate(word=>{
                                fixture.keyboard.cancelComposition();
                                for(const c of word)fixture.press(c);
                            },word);
                            await page.locator('.ivnc-vkbd-candidate').first().waitFor({timeout:20000});
                            await page.waitForTimeout(150); // the list of the first letters is replaced
                            const buttons=await checkCandidates(page);
                            assertSame(await geometry(page),before,word);
                            const last=buttons.at(-1);
                            assert(last.top>=buttons[0].bottom+4,word+' wraps to a second row');
                            if(word!=='ni'){
                                // A browser may give a tap in the gap to the candidate beside it, never to the toolbar.
                                await page.touchscreen.tap(last.x-2,last.y+16);
                                await page.waitForTimeout(100);
                                assert.deepEqual(await page.evaluate(()=>fixture.hits),[]);
                            }else{
                                await page.evaluate(()=>fixture.clear());
                                await page.touchscreen.tap(last.x+last.width/2,last.y+16);
                                await page.waitForFunction(()=>!fixture.keyboard.composition());
                                assert.deepEqual(await keyMessages(page),['t,'+last.text]);
                            }
                        }
                        assert.deepEqual(errors,[]);
                    }finally{await context.close();}
                });
                await t.test('candidate and pinyin colours stay opaque and readable over light and dark pictures',async()=>{
                    const {context,page,errors}=await openPage(browser,url);
                    try{
                        await page.evaluate(()=>{fixture.keyboard.open();fixture.press('n');fixture.press('i')});
                        await page.locator('.ivnc-vkbd-candidate.active').waitFor({timeout:20000});
                        for(const alpha of [.1,.3])for(const background of ['white','black']){
                            const colors=await page.evaluate(({alpha,background})=>{
                                document.body.style.background=background;
                                fixture.keyboard.setSurfaceOpacity(alpha);
                                return ['.ivnc-vkbd-inputbar','.ivnc-vkbd-more','.ivnc-vkbd-candidate:not(.active)','.ivnc-vkbd-candidate.active','.ivnc-vkbd-preedit'].map(selector=>{
                                    const s=getComputedStyle(document.querySelector(selector));
                                    return {selector,color:s.color,bg:s.backgroundColor,opacity:s.opacity};
                                });
                            },{alpha,background});
                            for(const {selector,color,bg,opacity} of colors){
                                assert.equal(opacity,'1');
                                const light=luminance(bg);
                                if(selector!=='.ivnc-vkbd-inputbar')assert((light+.05)/(luminance(color)+.05)>=4.5,selector+' '+color+' on '+bg);
                            }
                        }
                        assert.deepEqual(errors,[]);
                    }finally{await context.close();}
                });
                await t.test('only an explicit switch to Chinese or the first letter starts loading',async()=>{
                    for(const switchLanguage of [true,false]){
                        const {context,page}=await openPage(browser,url);
                        try{
                            await page.evaluate(()=>{
                                fixture.calls=[];
                                // Hold the worker's init reply until all keystrokes have arrived.
                                window.Worker=class {
                                    postMessage({id,type,text}) {
                                        fixture.calls.push(text || type);
                                        const reply=()=>this.onmessage({data:{id,type:'result',result:null}});
                                        if(type==='init') fixture.ready=reply;
                                        else reply();
                                    }
                                    terminate() {}
                                };
                                fixture.keyboard.open();
                            });
                            const calls=()=>page.evaluate(()=>fixture.calls);
                            assert.deepEqual(await calls(),[]);
                            if(switchLanguage){
                                const language=page.locator('.ivnc-vkbd-key.language');
                                await language.tap();
                                assert.deepEqual(await calls(),[]);
                                await language.tap();
                                assert.deepEqual(await calls(),['init']);
                            }
                            await press(page,'n');
                            assert.deepEqual(await calls(),['init']);
                            await page.evaluate(()=>{
                                for(const c of 'ihao') fixture.press(c);
                                fixture.ready();
                            });
                            assert.deepEqual(await calls(),['init','nihao']);
                        }finally{await context.close()}
                    }
                });
                await t.test('loading, engine failure and no target use the top row and leave the toolbar clear',async()=>{
                    const {context,page,errors}=await openPage(browser,url,{disableWorker:true,width:360,height:640});
                    try{
                        const requests = rimeRequests.length;
                        await page.evaluate(()=>{
                            const fetch = window.fetch;
                            window.fetch = (url, options) => url.endsWith('/precompiled/luna_pinyin.table.bin')
                                ? Promise.resolve(new Response(null, {status: 503})) : fetch(url, options);
                            fixture.keyboard.open();
                        });
                        const before=await geometry(page);
                        assert.equal(rimeRequests.length, requests, 'wait for the first Chinese keystroke');
                        const status=page.locator('.ivnc-vkbd-top .ivnc-vkbd-status');
                        const loading=await page.evaluate(()=>{
                            fixture.press('n');
                            return document.querySelector('.ivnc-vkbd-top .ivnc-vkbd-status').textContent;
                        });
                        assert.match(loading,/Loading|加载/);
                        await page.waitForFunction(()=>fixture.keyboard.engineError());
                        assert.equal(await page.evaluate(()=>fixture.keyboard.engineError()), 'RIME data 503');
                        assert(!rimeRequests.slice(requests).some(url=>url.includes('/rime/source/')));
                        assert.match(await status.textContent(),/unavailable|不可用/);
                        assertSame(await geometry(page),before);
                        await assertIdle(page);
                        await page.evaluate(()=>{fixture.input.detach_context();fixture.keyboard.refreshContext()});
                        assert.match(await status.textContent(),/No active|没有/);
                        assertSame(await geometry(page),before);
                        await assertIdle(page);
                        assert.deepEqual(errors,[]);
                    }finally{await context.close();}
                });
                await t.test('a narrow saved layout keeps two rows on screen and scrolls longer lists internally',async()=>{
                    const layout={x:560,y:400,width:360,keyHeight:72};
                    const {context,page,errors}=await openPage(browser,url,{layout});
                    try{
                        await page.evaluate(()=>fixture.keyboard.open());
                        const before=await geometry(page);
                        assert.equal(before.panel.width,layout.width);
                        assert.equal(before.panel.x+before.panel.width,844);
                        assert(before.panel.top>=0&&before.panel.bottom===390-76,JSON.stringify(before.panel));
                        await press(page,'n');await press(page,'i');
                        await page.locator('.ivnc-vkbd-candidate').first().waitFor({timeout:20000});
                        await checkCandidates(page);
                        await page.locator('.ivnc-vkbd-more').tap();
                        const scrolled=await page.evaluate(()=>{
                            const list=document.querySelector('.ivnc-vkbd-candidates');
                            for(const button of list.children)button.textContent=button.textContent.repeat(8);
                            list.scrollTop=list.scrollHeight;
                            const last=fixture.rect(list.lastElementChild);
                            return list.scrollTop>0&&last.bottom<=innerHeight&&last.top>=fixture.rect(list).top;
                        });
                        assert(scrolled);
                        assertSame(await geometry(page),before);
                        assert.deepEqual(errors,[]);
                    }finally{await context.close();}
                });
                await t.test('partial candidate selection preserves remaining pinyin and backspace stays local',async()=>{
                    const {context,page,errors}=await openPage(browser,url);
                    try{
                        await page.evaluate(()=>fixture.keyboard.open());
                        await tapPinyin(page,'nihao','你好');
                        const before=await geometry(page);
                        const more=page.locator('.ivnc-vkbd-more');
                        await more.tap();
                        await page.locator('.ivnc-vkbd-candidate').nth(1).tap();
                        await page.waitForFunction(()=>fixture.keyboard.composition()==='hao'&&document.querySelector('.ivnc-vkbd-candidate'),null,{timeout:10000});
                        assert.deepEqual(await keyMessages(page),['t,你']);
                        assert.equal(await more.getAttribute('aria-expanded'),'false');
                        assert.equal((await checkCandidates(page))[0].text,'好');
                        assertSame(await geometry(page),before);
                        await press(page,'⌫');
                        assert.equal(await page.evaluate(()=>fixture.keyboard.composition()),'ha');
                        assert.deepEqual(await keyMessages(page),['t,你']);
                        assertSame(await geometry(page),before);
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
                    const {context,page,errors}=await openPage(browser,url,{disableWorker:true});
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
