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
const fixture = `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
<style>html,body{margin:0;overflow:hidden}.test-floating{position:fixed;box-sizing:border-box;background:#111}.web-terminal-resize{position:absolute}.resize-se{right:0;bottom:0;width:var(--terminal-resize-corner);height:var(--terminal-resize-corner)}</style>
<script type="module">
import {createFloatingWindow} from '/floating-window.js';
import {computeConsoleOverlaySize,computeTerminalOverlaySize} from '/overlay-layout.js';
const key='ivnc.terminal.window.v1:'+location.pathname;
let modal=null,controller=null,bounds={left:0,top:0,right:1000,bottom:820};
window.fixture={key,computeConsoleOverlaySize,computeTerminalOverlaySize,
    create(options={}){
        controller?.destroy();modal?.remove();
        modal=document.createElement('div');modal.className='test-floating';document.body.appendChild(modal);
        controller=createFloatingWindow({modal,getScale:()=>1,getBounds:()=>bounds,getLimits:()=>({maxWidth:5000,maxHeight:5000}),
            getDefaultSize:({width,height})=>computeTerminalOverlaySize({width,height,coarse:options.coarse??true}),
            onResize:()=>{},onInteraction:()=>{}});
    },
    destroy(){controller?.destroy();controller=null;modal?.remove();modal=null},
    setBounds(right,bottom,left=0,top=0){bounds={left,top,right,bottom}},
    rect(){const r=modal.getBoundingClientRect();return {left:r.left,top:r.top,right:r.right,bottom:r.bottom,width:r.width,height:r.height}},
    reset(){controller.resetGeometry()},
    stored(){return JSON.parse(sessionStorage.getItem(key))},
};
</script>`;

async function start() {
    const work=mkdtempSync(path.join(tmpdir(),'ivnc-overlay-layout-'));
    const server=await createServer({configFile:false,root,cacheDir:path.join(work,'vite'),logLevel:'error',optimizeDeps:{noDiscovery:true,include:[]},server:{host:'127.0.0.1',port:0,hmr:false},plugins:[{name:'overlay-layout-fixture',configureServer(s){s.middlewares.use((req,res,next)=>{
        if(req.url.startsWith('/favicon.ico')){res.statusCode=204;return res.end()}
        if(!req.url.startsWith('/__overlay-layout'))return next();
        res.setHeader('Content-Type','text/html; charset=utf-8');res.end(fixture);
    })}}]});
    await server.listen();
    return {server,work,url:`http://127.0.0.1:${server.httpServer.address().port}/__overlay-layout`};
}
async function openPage(browser,url) {
    const context=await browser.newContext({viewport:{width:1180,height:820},reducedMotion:'reduce'});
    const page=await context.newPage(),errors=[];
    page.on('pageerror',e=>errors.push(e.message));
    page.on('console',e=>{if(e.type()==='error')errors.push('console:'+e.text())});
    await page.goto(url);await page.waitForFunction(()=>!!window.fixture);
    return {context,page,errors};
}
async function drag(page,selector,dx,dy) {
    const box=await page.locator(selector).boundingBox();
    await page.mouse.move(box.x+box.width/2,box.y+box.height/2);
    await page.mouse.down();
    await page.mouse.move(box.x+box.width/2+dx,box.y+box.height/2+dy,{steps:5});
    await page.mouse.up();
    await page.waitForTimeout(80);
}

await test('adaptive overlay layout',async t=>{
    const {server,work,url}=await start();
    try{
        for(const name of (process.env.BROWSERS||'chromium,webkit').split(','))await t.test(name,async t=>{
            const browser=await engines[name].launch({headless:true,...(name==='chromium'&&process.env.CHROME_BIN?{executablePath:process.env.CHROME_BIN}:{})});
            try{
                await t.test('size helpers preserve desktop caps and use constrained mobile ratios',async()=>{
                    const {context,page,errors}=await openPage(browser,url);
                    try{
                        const sizes=await page.evaluate(()=>({
                            desktopConsole:fixture.computeConsoleOverlaySize({width:1280,height:800,coarse:false}),
                            desktopTerminal:fixture.computeTerminalOverlaySize({width:1280,height:800,coarse:false}),
                            phoneConsole:fixture.computeConsoleOverlaySize({width:390,height:844,coarse:true}),
                            phoneTerminal:fixture.computeTerminalOverlaySize({width:390,height:844,coarse:true}),
                            tabletConsole:fixture.computeConsoleOverlaySize({width:1180,height:820,coarse:true}),
                            tabletTerminal:fixture.computeTerminalOverlaySize({width:1180,height:820,coarse:true}),
                            tabletUntouched:fixture.computeConsoleOverlaySize({width:1180,height:820,coarse:false}),
                            tinyConsole:fixture.computeConsoleOverlaySize({width:320,height:480,coarse:true}),
                        }));
                        assert.deepEqual(sizes.desktopConsole,{width:1080,height:704,adaptive:false});
                        assert.deepEqual(sizes.desktopTerminal,{width:920,height:560,adaptive:false});
                        assert.equal(sizes.phoneConsole.width,367);
                        assert.equal(sizes.phoneConsole.height,625);
                        assert.equal(sizes.phoneTerminal.width,351);
                        assert.equal(sizes.phoneTerminal.height,490);
                        assert.equal(sizes.tabletConsole.width,991);
                        assert.equal(sizes.tabletConsole.height,640);
                        assert.equal(sizes.tabletTerminal.width,920);
                        assert.equal(sizes.tabletTerminal.height,541);
                        assert.equal(sizes.tabletUntouched.width,1080);
                        assert.equal(sizes.tabletUntouched.height,720);
                        assert(sizes.tinyConsole.width<=304&&sizes.tinyConsole.height<=464,JSON.stringify(sizes.tinyConsole));
                        assert.deepEqual(errors,[]);
                    }finally{await context.close();}
                });
                await t.test('unresized terminal follows orientation ratios while manual size wins until restore',async()=>{
                    const {context,page,errors}=await openPage(browser,url);
                    try{
                        await page.evaluate(()=>{sessionStorage.clear();fixture.setBounds(1000,820);fixture.create()});
                        let rect=await page.evaluate(()=>fixture.rect());
                        assert(Math.abs(rect.width-780)<1&&Math.abs(rect.height-541)<1,JSON.stringify(rect));
                        await page.evaluate(()=>{fixture.setBounds(700,1000);window.dispatchEvent(new Event('ivnc-overlay-layout'))});
                        await page.waitForTimeout(120);
                        rect=await page.evaluate(()=>fixture.rect());
                        assert(Math.abs(rect.width-574)<1&&Math.abs(rect.height-560)<1,JSON.stringify(rect));
                        await drag(page,'.resize-se',-100,-80);
                        rect=await page.evaluate(()=>fixture.rect());
                        const resized={width:rect.width,height:rect.height};
                        assert(Math.abs(rect.width-474)<1&&Math.abs(rect.height-480)<1,JSON.stringify(rect));
                        await page.evaluate(()=>{fixture.setBounds(900,700);window.dispatchEvent(new Event('ivnc-overlay-layout'))});
                        await page.waitForTimeout(80);
                        rect=await page.evaluate(()=>fixture.rect());
                        assert(Math.abs(rect.width-resized.width)<1&&Math.abs(rect.height-resized.height)<1,JSON.stringify({rect,resized}));
                        await page.evaluate(()=>fixture.reset());
                        rect=await page.evaluate(()=>fixture.rect());
                        assert(Math.abs(rect.width-702)<1&&Math.abs(rect.height-462)<1,JSON.stringify(rect));
                        const stored=await page.evaluate(()=>fixture.stored());
                        assert.equal(stored.customSize,false);
                        assert.equal(stored.customPosition,false);
                        assert.deepEqual(errors,[]);
                    }finally{await context.close();}
                });
                await t.test('legacy default geometry migrates to adaptive size while explicit user size is kept',async()=>{
                    const {context,page,errors}=await openPage(browser,url);
                    try{
                        await page.evaluate(()=>{sessionStorage.clear();sessionStorage.setItem(fixture.key,JSON.stringify({width:920,height:560,x:.5,y:.5,pinned:true}));fixture.setBounds(1000,820);fixture.create()});
                        let rect=await page.evaluate(()=>fixture.rect());
                        assert(Math.abs(rect.width-780)<1&&Math.abs(rect.height-541)<1,JSON.stringify(rect));
                        assert.equal(await page.evaluate(()=>document.querySelector('.test-floating').dataset.terminalPinned),'true');
                        await page.evaluate(()=>{fixture.destroy();sessionStorage.setItem(fixture.key,JSON.stringify({width:700,height:480,x:.25,y:.75,pinned:false,customSize:true,customPosition:true}));fixture.create()});
                        rect=await page.evaluate(()=>fixture.rect());
                        assert(Math.abs(rect.width-700)<1&&Math.abs(rect.height-480)<1,JSON.stringify(rect));
                        assert.deepEqual(errors,[]);
                    }finally{await context.close();}
                });
            }finally{await browser.close();}
        });
    }finally{await server.close();rmSync(work,{recursive:true,force:true});}
});
