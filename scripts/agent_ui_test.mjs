// Production AI operation panel, socket protocol and toolbar placement in real browsers.
// BROWSERS=chromium narrows local iteration; default covers Chromium and WebKit.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, mkdtempSync, mkdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { createServer } = require('vite'), engines = require('playwright'), { WebSocketServer } = require('ws');
const root = fileURLToPath(new URL('../web/ivnc/', import.meta.url));
const shots = path.resolve(root,'../../target/live/shots');
const source = readFileSync(path.join(root, 'ivnc-wr-core.js'), 'utf8');
const styles = source.slice(source.indexOf('\t.taskbar {'), source.indexOf('\t.web-terminal-modal {'));
const fixture = `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
<style>${styles} #desktop{position:fixed;inset:0 0 36px;background:#123;overflow:hidden}#stream{position:absolute}</style>
<div id="desktop"><video id="stream"></video><input id="overlayInput" readonly style="position:absolute;opacity:0"></div><div id="taskbar" class="taskbar pinned"></div>
<script type="module">
import {createToolbar} from '/toolbar.js';
import {Input} from '/lib/input2.js';
import {createAppStreams} from '/app-streams.js';
import {createAgentClient} from '/agent-client.js';
import {createAgentPanel} from '/agent-panel.js';
import {createAgentCursorControl,createAgentCursorOverlay} from '/agent-overlay.js';
import {setLang} from '/lib/i18n.js?v=1';
setLang('zh');
const data={windows:[{id:1,window_key:'w1',managed_app_id:'alpha',managed_app_name:'Chrome',title:'Chrome',focused:true}]};
const remote=[],frameRemote=[],capture=[];
const toolbar=createToolbar({element:document.querySelector('#taskbar'),activateWindow:(id,key)=>{
 remote.push('focus-key,'+key);streams.activate(null);return true;
}});
let streams,input;
function render(){toolbar.update(data,streams.tabs(),streams.coversDesktop());panel?.refreshTarget()}
streams=createAppStreams({viewport:document.querySelector('#desktop'),onChange:()=>{
 input?.setViewActive(!streams.coversDesktop());render();window.fixtureCursorControl?.sync();
},onCaptureTarget:explicit=>capture.push(explicit),imeMode:()=>false,onEdgeHover:()=>{},
 onAgentDismiss:(id,through)=>window.fixtureCursorControl?.dismissMarks(id,through)});
toolbar.addAppControl(streams.multiAppButton);
const apps=[{id:'shared',name:'共享应用',kind:'shared',status:'running'},{id:'remote',name:'远程应用',kind:'remote',status:'connected'}];
function addApp(id){
 apps.push({id,name:id,kind:'shared',status:'running'});
 streams.update(apps);render();
}
function currentTarget(){
 const active=streams.activeId();
 if(active){
  const tab=streams.tabs().find(item=>item.appId===active);
  if(tab.kind==='remote')return{key:'app:'+active,name:tab.appName||tab.label,reason:'target_remote'};
  return{key:'app:'+active,name:tab.appName||tab.label,target:{app:active}};
 }
 if(streams.isPreviewing())return{reason:'target_choose'};
 const win=data.windows.find(item=>item.focused);
 if(!win)return{reason:'target_none'};
 return{key:'desktop',name:win.managed_app_name,target:{desktop:true}};
}
const desktop=document.querySelector('#desktop'),video=document.querySelector('#stream'),overlayInput=document.querySelector('#overlayInput');
Object.defineProperties(video,{videoWidth:{get:()=>1600,configurable:true},videoHeight:{get:()=>900,configurable:true}});
function layoutVideo(mode='fit',shift=0){
 const width=desktop.clientWidth,height=desktop.clientHeight;
 let left=0,top=0,boxWidth=width,boxHeight=height;
 desktop.style.transform=shift?'translateY('+(-shift)+'px)':'none';
 video.style.objectFit=mode==='fit'?'contain':'fill';
 if(mode==='fit'){
  const scale=Math.min(width/1600,height/900);
  boxWidth=1600*scale;boxHeight=900*scale;left=(width-boxWidth)/2;top=(height-boxHeight)/2;
 }
 for(const element of [video,overlayInput]){
  element.style.left=left+'px';element.style.top=top+'px';element.style.width=boxWidth+'px';element.style.height=boxHeight+'px';
 }
 window.fixtureCursorOverlay?.layout();
 return {left,top,width:boxWidth,height:boxHeight};
}
layoutVideo();
const client=createAgentClient();
const panel=createAgentPanel({host:document.querySelector('#taskbar'),client,getTarget:currentTarget,
 focusApplication:()=>{
  if(streams.activeId())streams.focusActive();
  else if(data.windows.length&&!streams.coversDesktop())overlayInput.focus({preventScroll:true});
 },
 activateTarget:target=>streams.activate(target?.app||null),followTarget:streams.follow,
 onInteraction:()=>{},openSettings:()=>{fixture.settings=(fixture.settings||0)+1}});
toolbar.addTool(panel.button);
streams.update(apps);
render();
input=new Input(overlayInput,message=>{window.fixtureCursorOverlay?.input(message);remote.push(message);return true});input.attach();
input.setDisplayState({protocol:1,revision:1,desktop:{width:1920,height:1080},encoded:{width:1600,height:900}});
const cursorOverlay=createAgentCursorOverlay({video,inputElement:overlayInput,container:desktop,displayState:()=>input.displayState,hideAfter:260,
 onDismiss:through=>cursorControl.dismissMarks(undefined,through)});
window.fixtureCursorOverlay=cursorOverlay;
const cursorControl=createAgentCursorControl({client,overlay:cursorOverlay,streams:()=>streams});
window.fixtureCursorControl=cursorControl;
const cursorState=()=>{
 const element=document.querySelector('.agent-cursor');
 const matrix=new DOMMatrixReadOnly(element?.style.transform||'none');
 const host=element?.parentElement?.getBoundingClientRect();
 return {hidden:!element||element.hidden,x:(host?.left||0)+matrix.m41,y:(host?.top||0)+matrix.m42};
};
window.fixture={toolbar,streams,panel,client,render,data,remote,frameRemote,capture,addApp,setLang,input,layoutVideo,cursorOverlay,cursorControl,cursorState};
</script>`;
const embedded=`<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
<style>html,body{margin:0;width:100%;height:100%;overflow:hidden;background:#234}#app,#view{width:100%;height:100%}#view{position:relative;overflow:hidden}#stream,#overlayInput{position:absolute}#overlayInput{opacity:0}</style>
<div id="app"><div id="view"><video id="stream"></video><input id="overlayInput" readonly></div></div>
<script type="module">
import {createAgentCursorOverlay} from '/agent-overlay.js';
import {Input} from '/lib/input2.js';
window.keys=parent.frameKeys||(parent.frameKeys=[]);addEventListener('keydown',e=>keys.push(e.key),true);
addEventListener('keyup',e=>keys.push('up:'+e.key),true);
const video=document.querySelector('#stream'),overlayInput=document.querySelector('#overlayInput');
window.__ivncViewActive=false;
const input=window.__ivncInput=new Input(overlayInput,message=>{window.fixtureEmbedded?.cursor.input(message);parent.fixture.frameRemote.push(message);return true});
input.attach();
Object.defineProperties(video,{videoWidth:{get:()=>1600},videoHeight:{get:()=>900}});
let cursorMessages=0;
function layoutVideo(mode='fit',shift=0){
 const width=innerWidth,height=innerHeight;
 let left=0,top=shift,boxWidth=width,boxHeight=height;
 video.style.objectFit=mode==='fit'?'contain':'fill';
 if(mode==='fit'){
  const scale=Math.min(width/1600,height/900);
  boxWidth=1600*scale;boxHeight=900*scale;left=(width-boxWidth)/2;top=(height-boxHeight)/2+shift;
 }
 for(const element of [video,overlayInput]){
  element.style.left=left+'px';element.style.top=top+'px';element.style.width=boxWidth+'px';element.style.height=boxHeight+'px';
 }
 cursor?.layout();
 return {left,top,width:boxWidth,height:boxHeight};
}
const cursor=createAgentCursorOverlay({video,inputElement:overlayInput,container:document.querySelector('#view'),
 onDismiss:through=>parent.postMessage({type:'ivnc-agent-dismiss',through,view:location.pathname},location.origin)});
layoutVideo();
const cursorState=()=>{
 const element=document.querySelector('.agent-cursor');
 const matrix=new DOMMatrixReadOnly(element?.style.transform||'none');
 const host=element?.parentElement?.getBoundingClientRect();
 return {hidden:!element||element.hidden,x:(host?.left||0)+matrix.m41,y:(host?.top||0)+matrix.m42};
};
addEventListener('message',event=>{
 if(event.origin!==location.origin||event.source!==parent)return;
 const message=event.data||{};
 if(message.view&&message.view!==location.pathname)return;
 if(message.type==='ivnc-agent-cursor'){
  if(!message.hidden)cursorMessages++;
  if(message.hidden)cursor.hide();else cursor.cursor(message);
 }else if(message.type==='ivnc-agent-marks'&&message.view===location.pathname)cursor.marks(message.marks);
 else if(message.type==='setDisplayMode')layoutVideo(message.value);
 else if(message.type==='ivnc-view-active')input.setViewActive(message.active);
 else if(message.type==='ivnc-ime-mode'){input.setImeMode(message.enabled,false);input.restoreImeFocus()}
});
window.fixtureEmbedded={cursor,cursorState,layoutVideo,cursorMessages:()=>cursorMessages};
parent.postMessage({type:'ivnc-view-ready',view:location.pathname},location.origin);
parent.postMessage({type:'ivnc-view-state',state:'connected',view:location.pathname},location.origin);
</script>`;
const task=(over={})=>({id:'task-1',conversation:1,revision:1,state:'running',reason:null,detail:'',request:'打开设置',question:'',summary:'',activity:{kind:'model',label:''},steps:[],usage:{input:12,cached_input:3,output:4},elapsed_running:9,last_round:{picture_ready:1,request_sent:2,response_headers:3,first_text:4,first_command_complete:5,first_command_result:6,next_change:7},...over});
let messages=[];
async function startDesktop(page){
 await page.locator('#agent-toggle').click();
 await page.locator('.agent-input').fill('打开设置');
 await page.keyboard.press('Enter');
 await page.locator('.agent-capsule').waitFor();
 await page.locator('.agent-body').waitFor({state:'hidden'});
}
async function moveTask(page,app,revision,over={},type='task'){
 const target=app?{app,name:app}:{desktop:true};
 push({type,configured:true,task:task({revision,...over}),target});
 await page.waitForFunction(n=>fixture.client.state().task?.revision===n,revision);
}
async function activeFrame(page,id){
 await page.waitForFunction(id=>fixture.streams.activeId()===id&&fixture.streams.activeInput()?.inputAttached
    &&fixture.streams.activeInput()._viewActive,id);
}
async function noRemoteInput(page){
 const {remote,frameRemote,capture}=await page.evaluate(()=>({remote:fixture.remote,frameRemote:fixture.frameRemote,capture:fixture.capture}));
 assert.deepEqual([...remote,...frameRemote].filter(m=>m!=='kr'),[]);
 assert(!capture.includes(true));
}
async function shot(page,name){
 if(page.context().browser().browserType().name()!=='chromium')return;
 mkdirSync(shots,{recursive:true});
 await page.screenshot({path:path.join(shots,name+'.png'),scale:'css'});
}
function record(id,request,over={}){
 const steps=[
  {number:1,kind:'apps',text:'apps',result:'ok'},
  {number:2,kind:'switch',text:'switch "文档"',result:'ok'},
  {number:3,kind:'click',text:'click "上周的会议记录"',result:'ok'},
  {number:4,kind:'start',text:'start "编辑器"',result:'ok'},
  {number:5,kind:'type',text:'type 126 characters',result:'ok'},
  {number:6,kind:'key',text:'key Ctrl+s',result:'ok'},
 ];
 return task({id,state:'done',request,summary:'已将会议记录整理为三项待办，并保存到文档。',target:{app:'editor',name:'编辑器'},
  started_at:1798250400000+id*300000,ended_at:1798250491000+id*300000,step_count:steps.length,elapsed_running:91,
  usage:{input:3518,cached_input:1500,output:196},steps,last_round:null,...over});
}
function historyRows(){
 return [
  record(8,'整理上周的会议记录，提取待办事项并保存到文档'),
  record(7,'查看下载目录中的最新文件',{state:'stopped',target:{desktop:true}}),
  record(6,'打开浏览器，查看周末的天气预报',{target:{app:'browser',name:'浏览器'}}),
  record(5,'把报告中的英文段落翻译成中文'),
  record(4,'查找上个月的发票',{target:{app:'mail',name:'邮件'}}),
  record(3,'新建一份工作计划'),
  record(2,'检查邮件草稿中的错别字',{target:{app:'mail',name:'邮件'}}),
  record(1,'打开设置',{state:'stopped',target:{none:true}}),
 ];
}
async function openHistory(page){
 if(await page.locator('.toolbar-assist').isVisible())await page.locator('.toolbar-assist').tap();
 else if(await page.locator('.toolbar-more').isVisible())await page.locator('.toolbar-more').click();
 await page.locator('#agent-toggle').click();
 await page.locator('.agent-history-link').click();
}
async function checkPanelKeys(page,app){
 for(const key of ['Enter','Escape']){
  if(key==='Escape')await page.locator('#agent-toggle').click();
  await page.evaluate(()=>{fixture.remote.length=0;if(window.frameKeys)frameKeys.length=0});
  await page.keyboard.down(key);
  await page.locator('.agent-body').waitFor({state:'hidden'});
  await page.keyboard.down(key);
  await page.keyboard.up(key);
  assert.equal(await page.evaluate(()=>document.activeElement?.matches('.app-stream.active iframe')?'frame':document.activeElement?.id),app?'frame':'overlayInput');
  await page.keyboard.press('x');
  assert.deepEqual(await page.evaluate(()=>fixture.remote.filter(m=>/^k[du],/.test(m))),app?[]:['kd,120','ku,120']);
  if(app)assert.deepEqual(await page.evaluate(()=>frameKeys),['x','up:x']);
 }
 assert.deepEqual(messages.map(m=>m.type),['start']);
}
const desktopTarget={desktop:true};
const shapes=[
 {kind:'circle',x:.2,y:.3,r:.06,label:'Circle'},
 {kind:'box',x1:.63,y1:.22,x2:.8,y2:.41,label:'Box'},
 {kind:'arrow',x1:.31,y1:.8,x2:.18,y2:.61,label:'Arrow'},
 {kind:'text',x:.7,y:.76,label:'<img src=x onerror=alert(1)>'},
];
function mark(shape,target=desktopTarget,task_id='task-1'){
 push({type:'annotate',target,task_id,...shape});
}
async function checkMarks(view){
 await view.locator('.agent-marks g').nth(3).waitFor({state:'attached'});
 const actual=await view.evaluate(()=>{
  const stream=document.querySelector('#stream'),r=stream.getBoundingClientRect();
  const fit=stream.style.objectFit==='contain',s=Math.min(r.width/stream.videoWidth,r.height/stream.videoHeight);
  const w=fit?s*stream.videoWidth:r.width,h=fit?s*stream.videoHeight:r.height;
  const root=document.querySelector('.agent-marks');
  const node=kind=>root.querySelector('g[data-kind="'+kind+'"] > :last-child');
  const arrow=node('arrow'),circle=node('circle'),box=node('box'),text=node('text');
  const point=(el,x,y)=>{
   const p=new DOMPoint(x,y).matrixTransform(el.getScreenCTM());
   return [p.x-r.left-(r.width-w)/2,p.y-r.top-(r.height-h)/2];
  };
  const xy=arrow.getAttribute('d').split(' ').slice(1,6).map(Number);
  const center=el=>point(el,el.cx.baseVal.value,el.cy.baseVal.value);
  const rect=box.getBoundingClientRect();
  return {w,h,circle:[...center(circle),circle.getBoundingClientRect().width/2,circle.getBoundingClientRect().height/2],
   box:[...point(box,box.x.baseVal.value,box.y.baseVal.value),rect.width,rect.height],
   arrow:[...point(arrow,xy[0],xy[1]),...point(arrow,xy[3],xy[4])],text:center(text),
   label:root.querySelector('.agent-mark-label:last-child').textContent,
   hidden:root.inert&&root.getAttribute('aria-hidden')==='true'&&!root.querySelector('img,[tabindex]'),
   sizes:[getComputedStyle(arrow).strokeWidth,getComputedStyle(root.querySelector('.agent-mark-label')).fontSize]};
 });
 const {w,h}=actual;
 assert(w>0&&h>0);
 const expected={circle:[.2*w,.3*h,.06*w,.06*w],box:[.63*w,.22*h,.17*w,.19*h],
  arrow:[.31*w,.8*h,.18*w,.61*h],text:[.7*w,.76*h]};
 for(const [kind,values] of Object.entries(expected)){
  values.forEach((value,i)=>assert(Math.abs(actual[kind][i]-value)<2,kind+' '+i+' '+JSON.stringify(actual)));
 }
 assert.equal(actual.label,shapes[3].label);
 assert.equal(actual.hidden,true);
 assert.deepEqual(actual.sizes,['3px','14px']);
}
async function checkLabels(page){
 const {area,labels,points}=await page.evaluate(()=>{
  const root=document.querySelector('.agent-marks');
  const rect=node=>{
   const r=node.getBoundingClientRect();
   return [r.left,r.top,r.right,r.bottom];
  };
  const [x,y,x2,y2]=rect(root);
  return {area:[Math.max(0,x),Math.max(0,y),Math.min(innerWidth,x2),Math.min(innerHeight,y2)],
   labels:[...root.querySelectorAll('.agent-mark-label')].map(rect),
   points:[...root.querySelectorAll('g > :last-child')].map(rect)};
 });
 const overlap=([l,t,r,b],[x,y,x2,y2])=>l<x2&&r>x&&t<y2&&b>y;
 assert.equal(labels.length,4);
 for(const [i,rect] of labels.entries()){
  const [l,t,r,b]=rect;
  assert(l>=area[0]&&r<=area[2]&&t>=area[1]&&b<=area[3],JSON.stringify({area,rect}));
  assert(r-l<=241&&b>t&&r>l);
  assert(!overlap(rect,points[i]),JSON.stringify({rect,point:points[i]}));
  assert(!labels.slice(i+1).some(other=>overlap(rect,other)),JSON.stringify(labels));
 }
}
const cases=[
['draw uses picture coordinates through display changes, letterboxing, resolution and keyboard shifts',async page=>{
 await moveTask(page,null,1);
 for(const shape of shapes)mark(shape);
 await checkMarks(page);
 await page.evaluate(async()=>{
  const {createViewport}=await import('/viewport.js');
  fixture.viewport=createViewport({root:document.body,container:document.querySelector('#desktop'),
   video:document.querySelector('#stream'),overlay:document.querySelector('#overlayInput'),toolbar:document.querySelector('#taskbar'),
   isPinned:()=>false,onChange:()=>fixture.cursorOverlay.layout()});
 });
 for(const mode of ['fit','fill','native']){
  await page.evaluate(mode=>fixture.viewport.mode(mode),mode);
  await checkMarks(page);
 }
 await page.setViewportSize({width:900,height:720});
 await page.evaluate(()=>fixture.viewport.layout());
 await checkMarks(page);
 await page.evaluate(()=>{
  fixture.viewport.destroy();
  fixture.layoutVideo('fill',90);
  const video=document.querySelector('#stream');
  video.style.transform='none';
  video.style.objectFit='contain';
  video.dispatchEvent(new Event('resize'));
 });
 await checkMarks(page);
 await page.evaluate(()=>{
  const video=document.querySelector('#stream');
  Object.defineProperties(video,{videoWidth:{value:720},videoHeight:{value:1280}});
  video.dispatchEvent(new Event('resize'));
 });
 await checkMarks(page);
 await checkLabels(page);
}],
['draw reaches a late application frame, multi-app view and only its own input',async page=>{
 const target={app:'shared'};
 await moveTask(page,'shared',1);
 for(const shape of shapes)mark(shape,target);
 await delivered(page,2);
 assert.equal(await page.locator('.agent-marks').count(),0);
 await page.mouse.click(400,300);
 await page.evaluate(()=>fixture.streams.activate('shared'));
 await activeFrame(page,'shared');
 const frame=page.frame({url:/\/app-view\/shared\//});
 await checkMarks(frame);
 await frame.evaluate(()=>fixtureEmbedded.layoutVideo('fill',-90));
 await checkMarks(frame);
 await page.evaluate(()=>{fixture.addApp('editor');fixture.streams.multiAppButton.click()});
 await page.locator('.multi-app-row select').first().selectOption('shared');
 await page.locator('.multi-app-row select').last().selectOption('editor');
 await page.locator('.multi-app-actions .primary').click();
 await page.waitForFunction(()=>document.querySelectorAll('.app-stream.preview iframe').length===2);
 await frame.evaluate(()=>fixtureEmbedded.layoutVideo('fit'));
 await checkMarks(frame);
 assert.equal(await page.frameLocator('.app-stream.preview[data-slot="1"] iframe').locator('.agent-marks').count(),0);
 mark({kind:'clear'},target);
 await frame.locator('.agent-marks').waitFor({state:'detached'});
 for(const shape of shapes)mark(shape,target);
 await checkMarks(frame);
 await page.evaluate(()=>fixture.streams.activate('shared'));
 await activeFrame(page,'shared');
 await frame.locator('#overlayInput').click();
 await frame.locator('.agent-marks g').first().waitFor({state:'detached'});
 await page.waitForFunction(()=>fixture.frameRemote.some(m=>/^m,\d+,\d+,1,0$/.test(m)));
 await page.evaluate(()=>{fixture.streams.activate(null);fixture.streams.activate('shared')});
 await activeFrame(page,'shared');
 await frame.locator('.agent-marks').waitFor({state:'detached'});
}],
['draw labels avoid all four edges at phone width and respect reduced motion',async page=>{
 await page.setViewportSize({width:390,height:844});
 await page.emulateMedia({reducedMotion:'reduce'});
 await page.evaluate(()=>fixture.layoutVideo('fit'));
 await moveTask(page,null,1);
 for(const [x,y] of [[0,0],[1,0],[1,1],[0,1]])mark({kind:'text',x,y,label:'Edge '+x+' / '+y});
 await page.locator('.agent-mark-label').nth(3).waitFor();
 await checkLabels(page);
 assert.equal(await page.locator('.agent-marks g').first().evaluate(el=>getComputedStyle(el).animationName),'none');
 mark({kind:'clear'});
 mark({kind:'text',x:.5,y:.5,label:'ABCDEFGHIJKLMNOPQRSTUVWXYZ'.repeat(3)});
 await page.locator('.agent-mark-label',{hasText:'ABC'}).waitFor();
 const label=await page.locator('.agent-mark-label').boundingBox();
 assert(label.width<=241&&label.height>50);
}],
['draw expires each mark, extends only live marks once and keeps time in hidden tabs',async page=>{
 await moveTask(page,null,1);
 await page.clock.install({time:new Date('2026-01-01T00:00:00Z')});
 await page.clock.pauseAt(new Date('2026-01-01T00:01:00Z'));
 const labels=page.locator('.agent-mark-label');
 const flush=async()=>{
  await page.evaluate(()=>{
   fixture.received=new Promise(resolve=>{
    const off=fixture.client.onMessage(m=>{if(m.type==='config'){off();resolve()}});
   });
  });
  push({type:'config',configured:true});
  await page.evaluate(()=>fixture.received);
 };
 const state=async over=>{
  push({type:'task',task:task(over),target:desktopTarget});
  await flush();
 };
 mark(shapes[0]);await flush();
 await page.clock.fastForward(2000);
 mark(shapes[1]);await flush();
 await page.clock.fastForward(5999);
 assert.equal(await labels.count(),2);
 await page.clock.fastForward(1);
 assert.deepEqual(await labels.allTextContents(),['Box']);
 await state({state:'done'});
 await page.clock.fastForward(10000);
 await state({state:'done',revision:2});
 await page.clock.fastForward(19999);
 assert.deepEqual(await labels.allTextContents(),['Box']);
 await page.clock.fastForward(1);
 assert.equal(await labels.count(),0);
 await state({id:2});
 mark(shapes[0],desktopTarget,2);await flush();
 await page.clock.fastForward(7600);
 await state({id:2,state:'paused',reason:'question',question:'Next?'});
 await page.clock.fastForward(29999);
 assert.equal(await labels.count(),1);
 await page.clock.fastForward(1);
 assert.equal(await labels.count(),0);
 await state({id:3});
 mark(shapes[0],{app:'shared'},3);await flush();
 await page.clock.fastForward(8000);
 await page.clock.resume();
 await page.evaluate(()=>fixture.streams.activate('shared'));
 await activeFrame(page,'shared');
 const frame=page.frame({url:/\/app-view\/shared\//});
 mark(shapes[2],{app:'shared'},3);
 await frame.locator('.agent-mark-label').first().waitFor();
 assert.deepEqual(await frame.locator('.agent-mark-label').allTextContents(),['Arrow']);
}],
['draw keeps the newest twelve, clears on task changes and handles early marks',async page=>{
 await moveTask(page,null,1);
 const labels=page.locator('.agent-mark-label');
 for(let i=0;i<14;i++)mark({...shapes[0],label:'item '+i});
 await labels.filter({hasText:'item 13'}).waitFor();
 assert.equal(await labels.count(),12);
 assert.equal(await labels.first().textContent(),'item 2');
 mark({kind:'clear'});
 await labels.first().waitFor({state:'detached'});
 let revision=2;
 for(const over of [{state:'paused',reason:'user'},{state:'paused',reason:'takeover'},{state:'stopped'},{id:'next'}]){
  await moveTask(page,null,revision++);
  mark(shapes[0]);
  await labels.waitFor();
  await moveTask(page,null,revision++,over);
  assert.equal(await labels.count(),0);
 }
 mark(shapes[2],desktopTarget,55);
 await moveTask(page,null,revision++,{id:55});
 assert.deepEqual(await labels.allTextContents(),['Arrow']);
 push({type:'task',task:null,target:null});
 await labels.waitFor({state:'detached'});
}],
['draw lets pointer buttons, wheel, keys and text input through, and ignores motion and the panel',async page=>{
 await moveTask(page,null,1);
 const label=page.locator('.agent-mark-label');
 const show=async()=>{
  mark(shapes[1]);
  await label.waitFor();
  const {x,y,width,height}=await label.boundingBox();
  const point={x:x+width/2,y:y+height/2};
  assert.equal(await page.evaluate(({x,y})=>document.elementFromPoint(x,y).id,point),'overlayInput');
  await page.mouse.move(point.x,point.y);
  assert.equal(await label.count(),1);
 };
 await show();
 await page.mouse.down();
 await label.waitFor({state:'detached'});
 await page.mouse.up();
 assert(await page.evaluate(()=>fixture.remote.some(m=>/^i,\d+,m,\d+,\d+,1,0$/.test(m))));
 await show();
 await page.mouse.wheel(0,120);
 await label.waitFor({state:'detached'});
 await page.waitForFunction(()=>fixture.remote.some(m=>/^i,\d+,w2?,/.test(m)));
 await show();
 await page.keyboard.press('x');
 await label.waitFor({state:'detached'});
 assert(await page.evaluate(()=>fixture.remote.includes('kd,120')));
 await show();
 await page.evaluate(()=>fixture.input.virtualCommitText('输入'));
 await label.waitFor({state:'detached'});
 assert(await page.evaluate(()=>fixture.remote.includes('t,输入')));
 await show();
 await page.locator('.agent-capsule-main').click();
 await page.locator('.agent-input').pressSequentially('hello');
 assert.equal(await label.count(),1);
}],
['draw activity and steps are localized and keep HTML as text',async page=>{
 const text='draw text 200 300 "<b>密码</b>"';
 await moveTask(page,null,1,{activity:{kind:'command',label:text},steps:[
  {number:1,kind:'draw',text,result:'ok'},
  {number:2,kind:'draw',text:'draw arrow 10 20 30 40',result:'ok'},
  {number:3,kind:'draw',text:'draw clear',result:'ok'},
 ]});
 await assertText(page,'.agent-capsule-activity','标注：<b>密码</b>');
 await page.locator('.agent-capsule-main').click();
 await assertText(page,'.agent-step-text','标注：<b>密码</b>');
 await assertText(page,'.agent-step-text','标注：箭头');
 await page.evaluate(()=>fixture.setLang('en'));
 await assertText(page,'.agent-capsule-activity','Mark: <b>密码</b>');
 await assertText(page,'.agent-step-text','Mark: Clear marks');
 assert.equal(await page.locator('.agent-step-text b,.agent-capsule-activity b').count(),0);
}],
['draw remains legible over light and dark settings pages at desktop and phone widths',async page=>{
 await page.evaluate(()=>{
  fixture.setLang('en');
  const screen=document.createElement('div');
  screen.id='account';
  screen.innerHTML=`<header><strong>Workspace</strong><b>JD</b></header>
   <main><h1>Account settings</h1><nav>Profile <strong>Security</strong> Notifications</nav>
   <section><div><span>Change</span><strong>Password</strong><p>Last updated on May 16</p></div>
   <div><span>Set up</span><strong>Two-step verification</strong><p>Add a second sign-in method</p></div>
   <div><span>View all</span><strong>Active sessions</strong><p>2 devices signed in</p></div></section></main>`;
  document.querySelector('#desktop').prepend(screen);
 });
 await page.addStyleTag({content:`
  #account{--card:white;--line:#d7dee6;--muted:#657085;position:absolute;inset:0;background:#f5f7fa;color:#1b2839;font:16px system-ui}
  #account.dark{--card:#1f2937;--line:#3b4959;--muted:#afb9ca;background:#111923;color:#f3f6fa}
  #account header{display:flex;align-items:center;justify-content:space-between;background:var(--card);padding:16px 6%;border-bottom:1px solid var(--line)}
  #account b{border-radius:50%;background:#c2efe4;color:#1c6054;font:600 14px/36px system-ui;width:36px;text-align:center}
  #account main{width:min(780px,91%);margin:50px auto}#account h1{font-size:26px}#account nav{display:flex;gap:24px;color:var(--muted);font-size:14px}
  #account nav strong{color:#14967f;border-bottom:2px solid;padding-bottom:10px}#account section{margin-top:58px;background:var(--card);border:1px solid var(--line);border-radius:14px}
  #account section div{padding:32px 5%;min-height:54px}#account section div+div{border-top:1px solid var(--line)}
  #account span{float:right;border:1px solid var(--line);border-radius:8px;font-weight:600;padding:9px 14px;font-size:14px}
  #account p{color:var(--muted);margin:7px 0 0;font-size:14px}
  @media(max-width:540px){#account section{font-size:14px}#account p{font-size:12px}#account span{font-size:13px;padding:8px 11px}}
 `});
 await moveTask(page,null,1,{activity:{kind:'command',label:'draw text 500 820 "Check your devices"'}});
 for(const [width,height] of [[1280,800],[390,844]]){
  await page.setViewportSize({width,height});
  const positions=await page.evaluate(()=>{
   const {width:w,height:h}=fixture.layoutVideo('fill');
   const rect=selector=>document.querySelector('#account '+selector).getBoundingClientRect();
   const avatar=rect('b'),tab=rect('nav strong'),change=rect('span'),devices=rect('div:last-child p');
   return [
    {kind:'circle',x:(avatar.left+18)/w,y:(avatar.top+18)/h,r:25/w,label:'Your profile'},
    {kind:'box',x1:(tab.left-7)/w,x2:(tab.right+7)/w,y1:(tab.top-5)/h,y2:(tab.bottom+5)/h,label:'Security tab'},
    {kind:'arrow',x1:(change.left-50)/w,y1:(change.bottom+32)/h,x2:(change.left-6)/w,y2:(change.top+20)/h,label:'Change password'},
    {kind:'text',x:(devices.left+82)/w,y:(devices.bottom+14)/h,label:'Check your devices'},
   ];
  });
  for(const shape of positions)mark(shape);
  await page.locator('.agent-mark-label').nth(3).waitFor();
  await page.evaluate(()=>Promise.all(document.querySelector('.agent-marks').getAnimations({subtree:true}).map(a=>a.finished)));
  await checkLabels(page);
  for(const theme of ['light','dark']){
   await page.evaluate(theme=>document.querySelector('#account').className=theme,theme);
   await shot(page,'draw-'+theme+'-'+width);
  }
  mark({kind:'clear'});
  await page.locator('.agent-marks').waitFor({state:'detached'});
 }
}],
['history lists ended tasks, shows shared details, restores scroll and keeps Escape local',async page=>{
 api.tasks=[task(),...historyRows()];
 const unsafe=api.tasks[8];
 unsafe.request='<img src=x onerror=alert(1)>'.repeat(6);
 unsafe.steps[2].text='click "<b>确认</b>"';
 await openHistory(page);
 const rows=page.locator('.agent-history-open'),list=page.locator('.agent-history-list');
 await rows.first().waitFor();
 assert.equal(await rows.count(),8);
 assert(await page.locator('.agent-form').isHidden());
 assert(await page.evaluate(()=>fixture.panel.interacting()&&document.activeElement.matches('.agent-history-back')));
 const time=await page.evaluate(ms=>new Date(ms).toLocaleString(),api.tasks[1].started_at);
 await assertText(page,'.agent-history-row','完成 · 编辑器 · '+time+' · 6 步');
 await assertText(page,'.agent-history-row','已停止 · 桌面');
 await assertText(page,'.agent-history-row','已停止 · 尚未选择应用');
 await shot(page,'history-list');
 await page.keyboard.press('Tab');
 assert(await page.evaluate(()=>document.activeElement.matches('.agent-history-action')));
 await page.keyboard.press('Tab');await page.keyboard.press('Enter');
 await assertText(page,'.agent-result',api.tasks[1].summary);
 await assertText(page,'.agent-meta','Token：输入 3518 · 缓存 1500 · 输出 196');
 await assertText(page,'.agent-result','用时 1 分 31 秒');
 await assertText(page,'.agent-step-text','启动 编辑器');
 await page.setViewportSize({width:420,height:740});
 await shot(page,'history-detail-420');
 await page.locator('.agent-history-back').click();
 await list.evaluate(node=>{node.scrollTop=node.scrollHeight});
 const scroll=await list.evaluate(node=>node.scrollTop);
 assert(scroll>0);
 await rows.last().click();
 await assertText(page,'.agent-result',unsafe.request);
 await assertText(page,'.agent-step-text','点击 <b>确认</b>');
 assert.equal(await page.locator('.agent-panel img,.agent-panel b').count(),0);
 await page.evaluate(()=>{fixture.remote.length=0});
 for(const selector of ['.agent-history-open','.agent-history-link','#overlayInput']){
  await page.keyboard.down('Escape');await page.keyboard.down('Escape');await page.keyboard.up('Escape');
  assert.equal(await page.evaluate(selector=>document.activeElement.matches(selector),selector),true,selector);
  if(selector==='.agent-history-open')assert.equal(await list.evaluate(node=>node.scrollTop),scroll);
 }
 assert.deepEqual(await page.evaluate(()=>fixture.remote.filter(m=>/^k[du],/.test(m))),[]);
 assert.deepEqual(api.history,['GET /api/agent/tasks','GET /api/agent/tasks/8','GET /api/agent/tasks/1']);
}],
['history refreshes after completion, deletes from either view and confirms clearing',async page=>{
 const shown=record(9,'当前任务');
 api.tasks=historyRows().slice(0,3);
 await moveTask(page,null,10,{id:shown.id});
 await page.locator('.agent-capsule-main').click();
 await page.locator('.agent-input').fill('下一项任务');
 await page.locator('.agent-history-link').click();
 const rows=page.locator('.agent-history-open'),action=page.locator('.agent-history-action');
 await rows.first().waitFor();
 api.tasks.unshift(shown);
 push({type:'task',task:last=shown,target:shown.target});
 await assertText(page,'.agent-history-open',shown.request);
 await page.locator('.agent-history-delete').first().click();
 await page.locator('.agent-capsule').waitFor({state:'hidden'});
 await rows.first().waitFor();
 assert.equal(await rows.count(),3);
 assert(await rows.first().evaluate(n=>n===document.activeElement));
 await page.keyboard.press('Enter');await assertText(page,'.agent-history-action','删除');
 await action.click();
 await rows.first().waitFor();
 assert.equal(await rows.count(),2);
 assert(await rows.first().evaluate(n=>n===document.activeElement));
 await action.click();await assertText(page,'.agent-history-action','确认清空');
 assert.equal(api.tasks.length,2);
 await page.mouse.move(600,200);
 assert.equal(await action.textContent(),'清空');
 await action.focus();await page.keyboard.press('Enter');await page.keyboard.press('Tab');
 assert.equal(await action.textContent(),'清空');
 await action.click();await action.click();
 await assertText(page,'.agent-history-status','还没有任务记录');
 assert(await page.evaluate(()=>document.activeElement.matches('.agent-history-back')));
 await page.keyboard.press('Escape');
 await assertText(page,'.agent-title','操作：Chrome');
 assert.equal(await page.locator('.agent-input').inputValue(),'下一项任务');
 assert(await page.locator('.agent-error').isHidden());
 assert.deepEqual(api.history.filter(line=>line.startsWith('DELETE')),['DELETE /api/agent/tasks/9','DELETE /api/agent/tasks/8','DELETE /api/agent/tasks']);
 assert.equal(api.history.filter(line=>line==='GET /api/agent/tasks').length,5);
}],
['history handles errors, retry, late answers and an already deleted row',async page=>{
 api.tasks=historyRows().slice(0,2);
 await page.route('**/api/agent/tasks',route=>route.fulfill({status:500}),{times:1});
 await openHistory(page);
 await assertText(page,'.agent-history-status','无法加载任务记录');
 await page.locator('.agent-history-retry').click();
 const rows=page.locator('.agent-history-open');
 await rows.first().waitFor();
 await page.evaluate(()=>{
  const fetch=window.fetch;
  window.fetch=(url,init)=>{
   window.fetch=fetch;
   return new Promise(resolve=>{fixture.late=data=>resolve(Response.json(data))});
  };
 });
 await rows.first().click();
 await assertText(page,'.agent-history-status','加载中');
 await page.keyboard.press('Escape');
 await rows.last().click();await assertText(page,'.agent-result',api.tasks[1].request);
 await page.evaluate(data=>fixture.late(data),api.tasks[0]);
 assert((await page.locator('.agent-details').textContent()).includes(api.tasks[1].request));
 await page.keyboard.press('Escape');await page.keyboard.press('Escape');
 api.tasks=[record(10,'重新打开时获取列表')];
 await page.locator('.agent-history-link').click();
 await assertText(page,'.agent-history-open',api.tasks[0].request);
 api.tasks=[];
 await page.locator('.agent-history-delete').first().click();
 await assertText(page,'.agent-history-status','还没有任务记录');
}],
['history fits a 320 px touch screen above the keyboard',async page=>{
 api.tasks=historyRows();
 api.tasks[1].request='查看下载目录中的最新文件，按日期归档到对应的项目目录中，再生成一份文件清单。';
 api.tasks[1].steps[1].result={rejected:'X'.repeat(150)};
 await openHistory(page);
 await page.locator('.agent-history-open').first().waitFor();
 const layout=async()=>page.evaluate(()=>{
  const body=document.querySelector('.agent-body');
  return [...body.querySelectorAll('button,.agent-history-row')].filter(n=>n.getClientRects().length).every(n=>n.getBoundingClientRect().height>=40)
   &&[body,...body.querySelectorAll('.agent-history-list,.agent-details,.agent-steps')].every(n=>n.scrollWidth<=n.clientWidth)
   &&body.getBoundingClientRect().top>=0&&body.getBoundingClientRect().right<=innerWidth;
 });
 assert(await layout());
 assert(await page.locator('.agent-history-request').nth(1).evaluate(n=>n.offsetHeight<=2*parseFloat(getComputedStyle(n).lineHeight)+1));
 await shot(page,'history-list-320');
 await page.evaluate(()=>document.querySelector('#taskbar').style.setProperty('--ivnc-keyboard-inset','280px'));
 assert(await layout());
 const box=await page.locator('.agent-body').boundingBox();
 assert(box.y+box.height<=360);
 await page.locator('.agent-history-open').nth(1).tap();
 await page.locator('.agent-details').waitFor();
 assert(await layout());
 await page.locator('.agent-history-back').tap();await page.locator('.agent-history-back').tap();
 assert(await page.evaluate(()=>document.activeElement.matches('.agent-history-link')));
}],
['application activity and restarted tasks use readable text and keep open questions',async page=>{
 await moveTask(page,null,9,{activity:{kind:'app',label:'close "文档"'}});
 await assertText(page,'.agent-capsule-activity','正在关闭 文档');
 await moveTask(page,null,10,{activity:{kind:'app',label:'switch "My Editor"'}});
 await assertText(page,'.agent-capsule-activity','正在切换到 My Editor');
 await moveTask(page,null,11,{activity:{kind:'app',label:'start "文档"'}});
 await assertText(page,'.agent-capsule-activity','正在启动 文档');
 await moveTask(page,null,12,{activity:{kind:'app',label:'apps'}});
 await assertText(page,'.agent-capsule-activity','正在查看应用列表');
 await moveTask(page,null,13,{activity:{kind:'something_new'}});
 await assertText(page,'.agent-capsule-activity','任务正在运行');
 await moveTask(page,null,14,{state:'paused',reason:'something_new'});
 await assertText(page,'.agent-capsule-activity','任务已暂停');
 const paused={state:'paused',reason:'restarted',steps:[
  {number:1,kind:'switch',text:'switch "文档"',result:{rejected:'target_not_running'}},
  {number:2,kind:'start',text:'start "My Editor"',result:{rejected:'Unknown application.'}},
  {number:3,kind:'apps',text:'apps',result:'interrupted'},
  {number:4,kind:'close',text:'close "文档"',result:'ok'},
 ]};
 await moveTask(page,null,15,paused);
 await page.locator('.agent-capsule-main').click();
 await assertText(page,'.agent-result','iVnc 重启过，点“继续”接着做');
 await assertText(page,'.agent-step-text','切换到 文档');
 await assertText(page,'.agent-step-text','关闭 文档');
 await assertText(page,'.agent-step-result','应用未运行');
 await assertText(page,'.agent-step-result','Unknown application.');
 await assertText(page,'.agent-step-result','已中断');
 assert(await page.locator('.agent-question').isHidden());
 await moveTask(page,null,16,{...paused,question:'保存到哪儿？'});
 await assertText(page,'.agent-question','保存到哪儿？');
 await assertText(page,'.agent-title','回答');
 assert.match(await page.locator('.agent-input').getAttribute('placeholder'),/回答/);
 await page.evaluate(()=>fixture.setLang('en'));
 await assertText(page,'.agent-result','iVnc restarted');
 await assertText(page,'.agent-title','Answer');
 await assertText(page,'.agent-step-text','Start My Editor');
 await assertText(page,'.agent-step-text','View the application list');
 await page.locator('.agent-input').fill('Documents');await page.keyboard.press('Enter');
 assert.equal((await waitMessage('say')).text,'Documents');
}],
['a null task removes the capsule, cursor and errors but keeps the draft',async page=>{
 await moveTask(page,null,10);
 await page.locator('.agent-capsule-main').click();
 await page.locator('.agent-input').fill('保留草稿');
 push({type:'cursor',target:{desktop:true},x:.5,y:.5,kind:'click'});
 await page.locator('.agent-cursor-ring.click').waitFor();
 push({type:'task',task:null,target:null});
 await page.locator('.agent-capsule').waitFor({state:'hidden'});
 assert(await page.evaluate(()=>fixture.cursorState().hidden));
 await assertText(page,'.agent-title','操作：Chrome');
 assert(await page.locator('.agent-details').isHidden());
 assert(await page.locator('.agent-error').isHidden());
 assert.equal(await page.locator('.agent-input').inputValue(),'保留草稿');
}],
['follow a local task from desktop to app and between apps without input or stealing focus',async page=>{
 await startDesktop(page);
 await page.evaluate(()=>{fixture.addApp('editor');fixture.remote.length=fixture.capture.length=0});
 await moveTask(page,'shared',10);
 await activeFrame(page,'shared');
 await page.waitForFunction(()=>document.activeElement.matches('.app-stream.active iframe'));
 await noRemoteInput(page);
 push({type:'cursor',target:{app:'shared'},x:.3,y:.4,kind:'moving'});
 await page.waitForFunction(()=>!document.querySelector('.app-stream.active iframe').contentWindow.fixtureEmbedded.cursorState().hidden);
 await page.locator('.agent-capsule-main').click();
 await page.keyboard.type('draft');
 await page.evaluate(()=>{fixture.remote.length=fixture.frameRemote.length=0});
 await moveTask(page,'editor',11,{},'snapshot');
 await activeFrame(page,'editor');
 await page.waitForFunction(()=>document.querySelector('.app-stream:not(.active) iframe').contentWindow.fixtureEmbedded.cursorState().hidden);
 push({type:'cursor',target:{app:'editor'},x:.5,y:.6,kind:'moving'});
 await page.waitForFunction(()=>!document.querySelector('.app-stream.active iframe').contentWindow.fixtureEmbedded.cursorState().hidden);
 assert(await page.locator('.agent-input').evaluate(node=>document.activeElement===node));
 await page.keyboard.type(' kept');
 assert.equal(await page.locator('.agent-input').inputValue(),'draft kept');
 await noRemoteInput(page);
}],
['follow a late tab only while the same view and task still apply',async page=>{
 await startDesktop(page);
 await moveTask(page,'late',10);
 assert.equal(await page.evaluate(()=>fixture.streams.activeId()),null);
 await page.evaluate(()=>fixture.addApp('late'));
 await activeFrame(page,'late');
 await moveTask(page,'other',11);
 await page.evaluate(()=>{fixture.streams.activate('shared');fixture.streams.activate('late');fixture.addApp('other')});
 assert.equal(await page.evaluate(()=>fixture.streams.activeId()),'late');
 await moveTask(page,'shared',12);
 assert.equal(await page.evaluate(()=>fixture.streams.activeId()),'late');
 await page.locator('.agent-capsule-action',{hasText:'查看'}).click();
 await activeFrame(page,'shared');
 await moveTask(page,'old',13);
 await moveTask(page,'new',14);
 await page.evaluate(()=>{fixture.addApp('old');fixture.addApp('new')});
 assert.equal(await page.evaluate(()=>fixture.streams.activeId()),'shared');
 await page.evaluate(()=>fixture.streams.activate('new'));
 await moveTask(page,'done',15);
 await moveTask(page,'done',16,{state:'done'});
 await page.evaluate(()=>fixture.addApp('done'));
 assert.equal(await page.evaluate(()=>fixture.streams.activeId()),'new');
}],
['follow requires a successful instruction here and is forgotten on reload',async page=>{
 await moveTask(page,null,10);
 await moveTask(page,'shared',11);
 assert.equal(await page.evaluate(()=>fixture.streams.activeId()),null);
 await moveTask(page,null,12,{state:'paused',reason:'user'});
 await page.locator('.agent-capsule-action',{hasText:'继续'}).click();
 await page.waitForFunction(()=>fixture.client.state().task.revision===3);
 await moveTask(page,'shared',13);
 await activeFrame(page,'shared');
 await page.evaluate(()=>fixture.streams.activate(null));
 await page.reload();
 await page.locator('.agent-capsule').waitFor();
 await moveTask(page,'shared',14);
 assert.equal(await page.evaluate(()=>fixture.streams.activeId()),null);
 await moveTask(page,null,15);
 await page.locator('.agent-capsule-main').click();
 await page.locator('.agent-input').fill('继续操作');
 await page.keyboard.press('Enter');
 await page.waitForFunction(()=>fixture.client.state().task.revision===2);
 await moveTask(page,'shared',16);
 await activeFrame(page,'shared');
}],
['follow leaves a multi-app view and an empty desktop alone',async page=>{
 await startDesktop(page);
 await page.evaluate(()=>{fixture.data.windows=[];fixture.render()});
 await moveTask(page,'shared',10);
 assert.equal(await page.evaluate(()=>fixture.streams.activeId()),null);
 await moveTask(page,null,11);
 await page.evaluate(()=>{fixture.data.windows=[{id:1,focused:true}];fixture.addApp('editor');fixture.streams.multiAppButton.click()});
 await page.locator('.multi-app-row select').first().selectOption('shared');
 await page.locator('.multi-app-row select').last().selectOption('editor');
 await page.locator('.multi-app-actions .primary').click();
 await moveTask(page,'shared',12);
 assert(await page.evaluate(()=>fixture.streams.isPreviewing()));
 await page.locator('.agent-capsule-action',{hasText:'查看'}).waitFor();
}],
['input panel starts a desktop task, collapses and caps width',async page=>{
 await page.locator('#agent-toggle').click();
 await assertText(page,'.agent-title','操作：Chrome');
 const panel=page.locator('.agent-panel'), input=page.locator('.agent-input');
 assert(await input.evaluate(node=>node===document.activeElement));
 assert((await panel.boundingBox()).width<=420);
 await input.fill('打开设置 <img src=x>');
 await checkPanelKeys(page,false);
 const sent=await waitMessage('start');
 assert.deepEqual(sent.target,{desktop:true}); assert.equal(sent.text,'打开设置 <img src=x>');
 await page.locator('.agent-capsule').waitFor();
 assert(!(await page.locator('.agent-body').isVisible()));
 assert.equal(await page.locator('.agent-input').inputValue(),'');
 assert.equal(await page.locator('.agent-body img').count(),0);
}],
['a task without an application has no desktop shortcut',async page=>{
 push({type:'task',task:task(),target:{none:true}});
 await assertText(page,'.agent-capsule-name','尚未选择应用');
 assert(await page.locator('.agent-capsule-action',{hasText:'查看'}).isHidden());
}],
['ended results continue their conversation until closed',async page=>{
 await page.locator('#agent-toggle').click();
 await page.locator('.agent-input').fill('第一件事');
 await page.locator('.agent-input').press('Enter');
 await page.locator('.agent-capsule-action',{hasText:'停止'}).click();
 await page.locator('.agent-close').waitFor();
 await page.locator('.agent-capsule-main').click();
 await page.locator('.agent-input').fill('接着改');
 await page.locator('.agent-input').press('Enter');
 await page.locator('.agent-capsule-action',{hasText:'停止'}).waitFor();
 const starts=messages.filter(m=>m.type==='start');
 assert(!('conversation' in starts[0]));
 assert.equal(starts[1].conversation,1);
 await page.locator('.agent-capsule-action',{hasText:'停止'}).click();
 await page.locator('.agent-close').click();
 await page.locator('#agent-toggle').click();
 await page.locator('.agent-input').fill('新对话');
 await page.locator('.agent-input').press('Enter');
 await page.locator('.agent-capsule-action',{hasText:'停止'}).waitFor();
 const third=messages.filter(m=>m.type==='start')[2];
 assert(!('conversation' in third));
}],
['remote and CLI-like targets are explained and cannot be sent',async page=>{
 await page.evaluate(()=>fixture.streams.activate('remote'));
 await page.waitForFunction(()=>fixture.streams.activeId()==='remote');
 await page.locator('#agent-toggle').click();
 await assertText(page,'.agent-problem','远程应用不能由 AI 操作');
 assert(await page.locator('.agent-send').isDisabled());
 await page.keyboard.press('Escape');
 await page.evaluate(()=>fixture.streams.activate(null));
 await page.locator('#agent-toggle').click();
 assert(!(await page.locator('.agent-problem').isVisible()));
 assert(await page.locator('.agent-send').isEnabled());
}],
['question answers use say and a late task_ended keeps typed text',async page=>{
 await page.locator('#agent-toggle').click();
 await page.locator('.agent-input').fill('做一件事');
 await page.locator('.agent-input').press('Enter');
 await page.locator('.agent-capsule').waitFor();
 await page.locator('.agent-capsule-main').click();
 await page.locator('.agent-input').fill('补充说明');
 await page.locator('.agent-input').press('Enter');
 await waitMessage('say');
 assert.equal(await page.locator('.agent-input').inputValue(),'补充说明');
 await assertText(page,'.agent-error','任务已结束');
 assert(await page.locator('.agent-body').isVisible());
}],
['snapshot restores a finished task with details and local close',async page=>{
 await page.locator('.agent-capsule').waitFor();
 await assertText(page,'.agent-capsule-name','Chrome');
 await page.locator('.agent-capsule-main').click();
 await assertText(page,'.agent-result','安装完成');
 await assertText(page,'.agent-meta','Token：输入 12 · 缓存 3 · 输出 4');
 await assertText(page,'.agent-meta','图片 0.0 s');
 await assertText(page,'.agent-step-text','点击 安装');
 assert.equal(await page.locator('.agent-details img').count(),0);
 await page.locator('.agent-close').click();
 assert(!(await page.locator('.agent-panel').isVisible()));
 assert.equal(await page.evaluate(()=>document.activeElement?.id),'overlayInput');
}],
['IME Enter is not sent and reduced width follows narrow touch layout',async page=>{
 await page.locator('#agent-toggle').click();
 await page.locator('.agent-input').fill('中文');
 await page.locator('.agent-input').evaluate(node=>node.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',keyCode:229,bubbles:true,cancelable:true})));
 await new Promise(resolve=>setTimeout(resolve,100));
 assert(!messages.some(m=>m.type==='start'));
 await page.setViewportSize({width:390,height:700});
 const box=await page.locator('.agent-panel').boundingBox();
 assert(box.width<=374);
}],
['nothing reaches the application while typing or using the capsule',async page=>{
 const remote=()=>page.evaluate(()=>fixture.remote.filter(message=>!/^kr/.test(message)));
 // Control: the same keys do reach it when the panel is not involved.
 await page.mouse.click(600,300); await page.keyboard.press('a');
 assert((await remote()).some(message=>/^kd/.test(message)));
 await page.locator('#agent-toggle').hover(); await page.evaluate(()=>{fixture.remote.length=0});
 await page.locator('#agent-toggle').click();
 await page.keyboard.type('open it'); await page.keyboard.press('Shift+Enter'); await page.keyboard.press('Control+a'); await page.keyboard.press('ArrowRight');
 assert.equal(await page.locator('.agent-input').inputValue(),'open it\n');
 await page.keyboard.press('Enter'); await page.locator('.agent-capsule').waitFor();
 for(const [label,next] of [['暂停','继续'],['继续','暂停']]){
  await page.locator('.agent-capsule-action',{hasText:label}).click();
  await page.locator('.agent-capsule-action',{hasText:next}).waitFor();
  await page.keyboard.press('Shift');
 }
 await page.locator('.agent-capsule-action',{hasText:'停止'}).focus(); await page.keyboard.press('Enter');
 await assertText(page,'.agent-capsule-activity','任务已停止');
 assert.deepEqual(messages.map(m=>m.type),['start','pause','resume','stop']);
 assert.deepEqual((await remote()).filter(message=>!/^m2?,/.test(message)),[]);
}],
['typing for an application tab stays in the panel when tabs refresh',async page=>{
 await page.evaluate(()=>fixture.streams.activate('shared'));
 await page.waitForFunction(()=>document.querySelector('.app-stream.active iframe')?.contentWindow?.keys);
 await page.locator('.app-stream.active iframe').click({position:{x:300,y:200}}); await page.waitForFunction(()=>document.activeElement?.tagName==='IFRAME');
 const keys=()=>page.evaluate(()=>window.frameKeys);
 await page.keyboard.press('a'); await page.waitForFunction(()=>window.frameKeys.length===2,null,{timeout:3000});
 await page.locator('#agent-toggle').click(); await assertText(page,'.agent-title','操作：共享应用');
 await page.keyboard.type('ab');
 await page.evaluate(()=>{fixture.streams.activate('shared');fixture.streams.update([{id:'shared',name:'共享应用',kind:'shared',status:'running'}]);fixture.render()});
 await page.keyboard.type('cd'); assert.equal(await page.locator('.agent-input').inputValue(),'abcd'); assert.deepEqual(await keys(),['a','up:a']);
 await checkPanelKeys(page,true); assert.deepEqual((await waitMessage('start')).target,{app:'shared'});
}],
['toggling the panel restores the picture or keeps focus on the button with no picture',async page=>{
 const toggle=page.locator('#agent-toggle');
 await toggle.click(); await toggle.click();
 assert.equal(await page.evaluate(()=>document.activeElement?.id),'overlayInput');
 await page.evaluate(()=>{fixture.data.windows=[];fixture.render()});
 await toggle.click(); await page.keyboard.press('Escape');
 assert.equal(await page.evaluate(()=>document.activeElement?.id),'agent-toggle');
}],
['a reload keeps a running task and forgets a closed result',async page=>{
 await page.locator('#agent-toggle').click(); await page.locator('.agent-input').fill('做一件事'); await page.locator('.agent-input').press('Enter');
 await page.locator('.agent-capsule-action',{hasText:'暂停'}).click(); await assertText(page,'.agent-capsule-activity','已手动暂停');
 await page.reload(); await assertText(page,'.agent-capsule-activity','已手动暂停');
 await page.locator('.agent-capsule-action',{hasText:'停止'}).click(); await page.locator('.agent-close').click();
 await page.reload(); await page.waitForFunction(()=>window.fixture?.client.state().task);
 assert(!(await page.locator('.agent-panel').isVisible()));
}],
['task views do not move a scrolled step list and pauses are announced',async page=>{
 const steps=Array.from({length:60},(_,i)=>({number:i+1,kind:'click',text:'click "x"',result:'ok',time_offset:i}));
 const show=over=>push({type:'task',task:last=task({steps,...over}),target:{desktop:true}});
 show({}); await page.locator('.agent-capsule-main').click();
 const list=page.locator('.agent-steps'); await list.evaluate(node=>{node.scrollTop=300});
 show({revision:2,elapsed_running:10}); await page.waitForFunction(()=>fixture.client.state().task.revision===2);
 assert.equal(await list.evaluate(node=>node.scrollTop),300);
 await page.locator('.agent-capsule-main').click();
 show({revision:3,state:'paused',reason:'takeover'}); await assertText(page,'.agent-live','你接手了操作');
 assert(await page.locator('.agent-live').evaluate(node=>node.getClientRects().length>0));
}],
['desktop cursor uses reverse pointer geometry in fit, fill and shifted layouts',async page=>{
 const close=(actual,expected,label)=>assert(Math.abs(actual-expected)<0.6,`${label}: ${actual} vs ${expected}`);
 const expected=async(x,y)=>page.evaluate(({x,y})=>{
  const rect=document.querySelector('#stream').getBoundingClientRect();
  return {x:rect.left+rect.width*x,y:rect.top+rect.height*y};
 },{x,y});
 const cursor=async()=>{
  await page.waitForFunction(()=>!fixture.cursorState().hidden);
  return page.evaluate(()=>fixture.cursorState());
 };
 const press=async point=>{
  await page.evaluate(()=>{fixture.remote.length=0});
  await page.mouse.click(point.x,point.y);
  return page.evaluate(()=>{
   const message=fixture.remote.find(item=>/^i,\d+,m,\d+,\d+,1,0$/.test(item));
   const parts=message?.split(',');
   return parts?{x:Number(parts[3]),y:Number(parts[4])}:null;
  });
 };
 push({type:'task',task:task(),target:{desktop:true}});
 await page.evaluate(()=>fixture.layoutVideo('fit'));
 push({type:'cursor',target:{desktop:true},x:.25,y:.5,kind:'moving'});
 let point=await cursor(), want=await expected(.25,.5);
 close(point.x,want.x,'fit x');close(point.y,want.y,'fit y');
 assert.equal(await page.evaluate(({x,y})=>document.elementFromPoint(x,y)?.id,point),'overlayInput');
 let inputPoint=await press(point);
 assert.deepEqual(inputPoint,{x:480,y:540});

 push({type:'cursor',target:{desktop:true},x:.75,y:.25,kind:'click'});
 await page.locator('.agent-cursor-ring.click').waitFor();
 point=await cursor();
 await page.evaluate(()=>fixture.layoutVideo('fill'));
 point=await page.evaluate(()=>fixture.cursorState()); want=await expected(.75,.25);
 close(point.x,want.x,'fill x');close(point.y,want.y,'fill y');
 inputPoint=await press(point);
 assert.deepEqual(inputPoint,{x:1440,y:270});

 await page.evaluate(()=>fixture.layoutVideo('fill',120));
 point=await page.evaluate(()=>fixture.cursorState()); want=await expected(.75,.25);
 close(point.x,want.x,'shifted x');close(point.y,want.y,'shifted y');
 inputPoint=await press(point);
 assert.deepEqual(inputPoint,{x:1440,y:270});
}],
['desktop cursor hides when paused and after the update timeout',async page=>{
 push({type:'task',task:task(),target:{desktop:true}});
 push({type:'cursor',target:{desktop:true},x:.4,y:.4,kind:'click'});
 await page.locator('.agent-cursor-ring.click').waitFor();
 push({type:'task',task:task({revision:2,state:'paused',reason:'user'}),target:{desktop:true}});
 await page.waitForFunction(()=>fixture.cursorState().hidden);
 push({type:'task',task:task({revision:3,state:'running'}),target:{desktop:true}});
 push({type:'cursor',target:{desktop:true},x:.4,y:.4,kind:'moving'});
 await page.waitForFunction(()=>!fixture.cursorState().hidden);
 await page.waitForFunction(()=>fixture.cursorState().hidden,null,{timeout:1000});
}],
['application cursor draws only in a visible iframe and nothing is queued',async page=>{
 const embedded=expression=>page.evaluate(expression);
 push({type:'task',task:task(),target:{app:'shared',name:'共享应用'}});
 push({type:'cursor',target:{app:'shared'},x:.2,y:.3,kind:'moving'});
 await delivered(page,11);
 await page.evaluate(()=>fixture.streams.activate('shared'));
 await page.waitForFunction(()=>document.querySelector('.app-stream.active iframe')?.contentWindow?.fixtureEmbedded);
 assert.equal(await embedded(()=>document.querySelector('.app-stream.active iframe').contentWindow.fixtureEmbedded.cursorMessages()),0);

 push({type:'cursor',target:{app:'shared'},x:.25,y:.5,kind:'moving'});
 await page.waitForFunction(()=>document.querySelector('.app-stream.active iframe').contentWindow.fixtureEmbedded.cursorMessages()===1);
 const first=await embedded(()=>{
  const win=document.querySelector('.app-stream.active iframe').contentWindow;
  const rect=win.document.querySelector('#stream').getBoundingClientRect();
  return {point:win.fixtureEmbedded.cursorState(),expected:{x:rect.left+rect.width*.25,y:rect.top+rect.height*.5}};
 });
 assert(!first.point.hidden);
 assert(Math.abs(first.point.x-first.expected.x)<0.6,JSON.stringify(first));
 assert(Math.abs(first.point.y-first.expected.y)<0.6,JSON.stringify(first));
 assert(await page.evaluate(()=>fixture.cursorState().hidden));

 await page.evaluate(()=>fixture.streams.activate(null));
 push({type:'cursor',target:{app:'shared'},x:.8,y:.5,kind:'moving'});
 await delivered(page,12);
 await page.evaluate(()=>fixture.streams.activate('shared'));
 await page.waitForFunction(()=>document.querySelector('.app-stream.active iframe')?.contentWindow?.fixtureEmbedded);
 assert.equal(await embedded(()=>document.querySelector('.app-stream.active iframe').contentWindow.fixtureEmbedded.cursorMessages()),1);

 const before=await embedded(()=>document.querySelector('.app-stream.active iframe').contentWindow.fixtureEmbedded.cursorMessages());
 await page.evaluate(()=>new Promise(resolve=>{
  const rogue=document.createElement('iframe');
  rogue.src='about:blank';
  rogue.onload=()=>{
   rogue.contentWindow.postMessage({type:'ivnc-agent-cursor',x:.1,y:.1,kind:'moving',view:'/app-view/shared/'},location.origin);
   rogue.remove();
   resolve();
  };
  document.body.appendChild(rogue);
 }));
 push({type:'cursor',target:{app:'shared'},x:.8,y:.5,kind:'moving'});
 await page.waitForFunction(count=>document.querySelector('.app-stream.active iframe').contentWindow.fixtureEmbedded.cursorMessages()===count+1,before);
 await page.waitForFunction(()=>!document.querySelector('.app-stream.active iframe').contentWindow.fixtureEmbedded.cursorState().hidden);
 await page.evaluate(()=>fixture.streams.activate(null));
 push({type:'task',task:task({revision:13,state:'paused',reason:'user'}),target:{app:'shared',name:'共享应用'}});
 await page.evaluate(()=>fixture.streams.activate('shared'));
 await page.waitForFunction(()=>document.querySelector('.app-stream.active iframe')?.contentWindow?.fixtureEmbedded);
 await page.waitForFunction(()=>document.querySelector('.app-stream.active iframe').contentWindow.fixtureEmbedded.cursorState().hidden);
}],
['reduced motion disables cursor movement and click animation',async page=>{
 await page.emulateMedia({reducedMotion:'reduce'});
 push({type:'task',task:task(),target:{desktop:true}});
 push({type:'cursor',target:{desktop:true},x:.5,y:.5,kind:'click'});
 await page.locator('.agent-cursor-ring.click').waitFor();
 const computed=await page.evaluate(()=>{
  const cursor=document.querySelector('.agent-cursor'),ring=document.querySelector('.agent-cursor-ring');
  return {transition:getComputedStyle(cursor).transitionDuration,animation:getComputedStyle(ring).animationName};
 });
 assert.equal(computed.transition,'0s');
 assert.equal(computed.animation,'none');
}],
['unconfigured opens the settings instead of the panel',async page=>{
 await page.locator('#agent-toggle').click();
 assert.equal(await page.evaluate(()=>fixture.settings),1); assert(!(await page.locator('.agent-panel').isVisible()));
}],
['settings load, send only changes and never keep the key',async page=>{
 const logs=[],urls=[];
 page.on('console',message=>logs.push(message.text())); page.on('request',request=>urls.push(request.url()));
 await openSettings(page);
 assert.equal(await page.locator('#agent-base-url').inputValue(),'https://models.example/v1');
 assert.equal(await page.locator('#agent-key').inputValue(),''); assert.equal(await page.locator('#agent-key').getAttribute('placeholder'),'已保存');
 assert(await page.locator('#agent-save').isDisabled());
 assert(await page.locator('#agent-insecure').isHidden());
 await page.locator('#agent-model').fill('  other-model ');
 await page.locator('#agent-key').fill('sk-very-secret');
 await page.locator('.agent-settings-more summary').click();
 await page.locator('#agent-max-steps').fill('25');
 await page.locator('#agent-save').click();
 await assertText(page,'#agent-settings-message','已保存。');
 assert.deepEqual(api.puts,[{model:'other-model',key:'sk-very-secret',max_steps:25}]);
 assert.equal(await page.locator('#agent-key').inputValue(),''); assert(await page.locator('#agent-save').isDisabled());
 const stored=await page.evaluate(()=>JSON.stringify([{...localStorage},{...sessionStorage},location.href,document.documentElement.outerHTML]));
 assert(![stored,...logs,...urls].some(text=>text.includes('sk-very-secret')));
 await page.locator('#agent-effort').fill('draft');
 await page.locator('#agent-key-remove').click();
 await page.locator('#agent-key-remove').waitFor({state:'hidden'});
 assert.deepEqual(api.puts[1],{key:''}); assert.equal(await page.locator('#agent-effort').inputValue(),'draft');
}],
['settings explain refused values and keep the edits',async page=>{
 await openSettings(page);
 await page.locator('#agent-base-url').fill('https://elsewhere.example/v1');
 api.refuse={error:'enter the key again',code:'key_required'};
 await page.locator('#agent-save').click();
 await assertText(page,'#agent-settings-message','请重新填写 Key');
 await page.waitForFunction(()=>document.activeElement?.id==='agent-key');
 assert.equal(await page.locator('#agent-base-url').inputValue(),'https://elsewhere.example/v1');
 await page.locator('.agent-settings-more summary').click();
 await page.locator('#agent-max-minutes').fill('');
 await page.locator('.agent-settings-more summary').click();
 await page.locator('#agent-save').click();
 await assertText(page,'#agent-settings-message','分钟数应为 1–240');
 await page.waitForFunction(()=>document.activeElement?.id==='agent-max-minutes');
 assert.equal(api.puts.length,1);
 await page.locator('#nav-general').click(); await page.locator('#nav-agent').click();
 assert.equal(await page.locator('#agent-base-url').inputValue(),'https://elsewhere.example/v1');
}],
['settings test shows lines as they arrive, applies coordinates at the end and suggests effort',async page=>{
 await openSettings(page);
 await page.locator('#agent-model').fill('new-model');
 await page.locator('#agent-test').click();
 const stream=await nextTest();
 assert.deepEqual(stream.body,{model:'new-model'}); assert.equal(api.puts.length,0);
 await assertText(page,'#agent-test-status','正在测试');
 const connect=JSON.stringify({step:'connect',ok:true,detail:{}})+'\n';
 stream.res.write(connect.slice(0,9)); stream.res.write(connect.slice(9));
 await assertText(page,'.agent-settings-test li[data-state=ok]','能连接');
 const vision=Buffer.from(JSON.stringify({step:'vision',ok:false,detail:{expected:4711,reply:'<img src=x onerror=alert(1)>数字'}})+'\n');
 stream.res.write(vision.subarray(0,vision.length-9)); stream.res.write(vision.subarray(vision.length-9));
 await assertText(page,'.agent-settings-test li[data-state=error]','<img src=x onerror=alert(1)>数字');
 assert.equal(await page.locator('.agent-settings-test img').count(),0);
 for(const line of [
  {step:'effort',ok:true,detail:{configured:null,accepted:'low',attempts:[]}},
  {step:'coordinates',ok:true,detail:{image_pixels:{hits:11,total:12},normalized:{hits:4,total:12},suggested:'image_pixels'}},
  {step:'context',ok:false,warning:'cut',detail:{input_chars:9000,reply:'?'}},
  {step:'speed',ok:true,detail:{picture:{count:5,first_command_ms:{median:1900,slowest:2400}},text:{},picture_extra_ms:{first_command:400},missing_commands:0,errors:[]}},
  {step:'end',suggested:{effort:'low',coordinates:'image_pixels'}},
 ])stream.res.write(JSON.stringify(line)+'\n');
 stream.res.end();
 await assertText(page,'.agent-settings-test li','真实界面上 12 个按钮点中 11 个');
 await assertText(page,'.agent-settings-test li','首条命令 1.9 秒，最慢 2.4 秒，其中图片多花 0.4 秒');
 await assertText(page,'.agent-settings-test li[data-state=warning]','OLLAMA_CONTEXT_LENGTH');
 await assertText(page,'#agent-test-status','坐标方式已改为图片像素，保存后生效');
 await assertText(page,'#agent-test-status','建议将思考强度设为 low');
 assert.equal(await page.locator('#agent-coordinates').inputValue(),'image_pixels');
 assert.equal(await page.locator('#agent-effort').inputValue(),'');
 assert.equal(api.puts.length,0);
 await page.locator('#agent-suggestion').click();
 assert.equal(await page.locator('#agent-effort').inputValue(),'low'); assert.equal(await page.locator('#agent-coordinates').inputValue(),'image_pixels');
 assert(await page.locator('#agent-suggestion').isHidden());
 await page.locator('#agent-save').click();
 await assertText(page,'#agent-settings-message','已保存。');
 assert.deepEqual(api.puts,[{model:'new-model',effort:'low',coordinates:'image_pixels'}]);
}],
['settings test ends when stopped, left, put away or cut off',async page=>{
 await openSettings(page);
 for(const stop of [
  ()=>page.locator('#agent-test').click(),
  ()=>page.locator('#nav-general').click(),
  ()=>page.evaluate(()=>window.dispatchEvent(new Event('ivnc-console-hide'))),
 ]){
  await page.locator('#nav-agent').click();
  await page.locator('#agent-test').click();
  const stream=await nextTest(); await assertText(page,'#agent-test','停止测试');
  await stop(); await stream.closed;
  await page.locator('#nav-agent').click(); await assertText(page,'#agent-test-status','测试已停止');
 }
 await page.locator('#agent-test').click();
 (await nextTest()).res.end(JSON.stringify({step:'connect',ok:false,detail:{kind:'auth',status:401,message:'bad key',hint:'container'}})+'\n');
 await assertText(page,'.agent-settings-test li','没有连接成功 (Key 无效或没有权限 401): bad key 这里的 localhost 指容器自己');
 await assertText(page,'#agent-test-status','测试没有完成');
}],
['settings without the console say why and stay locked',async page=>{
 api.missing=true;
 await openSettings(page,false);
 await assertText(page,'#agent-settings-message','控制台已禁用');
 assert(await page.locator('#agent-save').isDisabled()); assert(await page.locator('#agent-model').isDisabled());
}],
];
// The settings page talks to this server, because a routed reply cannot be streamed.
let api;
const resetApi=()=>{api={config:{api:'chat',base_url:'https://models.example/v1',model:'vision-model',proxy:'',effort:'',coordinates:'normalized',max_side:1280,mode:'balanced',instructions:'',max_steps:100,max_minutes:30,key_set:true,configured:true},puts:[],tests:[],waiting:[],tasks:[],history:[]}};
async function serveApi(req,res){
 let raw=''; for await(const chunk of req)raw+=chunk;
 const send=(status,body)=>{res.statusCode=status;res.setHeader('Content-Type','application/json');res.end(JSON.stringify(body))};
 if(api.missing){res.statusCode=404;return res.end('Not found')}
 if(req.url.startsWith('/api/agent/tasks')){
  const id=Number(req.url.split('/')[4]);
  const item=api.tasks.find(row=>row.id===id);
  api.history.push(req.method+' '+req.url);
  if(id&&!item)return send(404,{code:'task_not_found'});
  if(req.method==='DELETE'){
   api.tasks=api.tasks.filter(row=>!row.ended_at||(id&&row.id!==id));
   if(last?.ended_at&&(!id||last.id===id))push({type:'task',task:last=null,target:null});
   return send(200,{ok:true});
  }
  return send(200,id?item:{tasks:api.tasks.map(({steps,...row})=>row)});
 }
 if(req.url==='/api/agent/test'){
  const stream={res,body:JSON.parse(raw),closed:new Promise(resolve=>res.on('close',resolve))};
  res.setHeader('Content-Type','application/x-ndjson'); res.flushHeaders();
  const waiting=api.waiting.shift(); if(waiting)waiting(stream); else api.tests.push(stream);
  return;
 }
 if(req.method==='PUT'){
  const {key,...fields}=JSON.parse(raw); api.puts.push(JSON.parse(raw));
  if(api.refuse){const body=api.refuse;api.refuse=null;return send(400,body)}
  Object.assign(api.config,fields); if(key!==undefined)api.config.key_set=!!key;
 }
 send(200,api.config);
}
const nextTest=()=>api.tests.length?Promise.resolve(api.tests.shift()):new Promise(resolve=>api.waiting.push(resolve));
async function openSettings(page,ready=true){
 await page.route('**/api/agent/**',route=>route.continue());
 await page.goto(new URL('/settings.html',page.url()).href);
 await page.waitForFunction(()=>!!window.__ivncOpenSettingsSection);
 assert(await page.locator('#nav-agent').isHidden());
 await page.evaluate(()=>window.__ivncOpenSettingsSection('agent'));
 if(ready)await page.locator('#agent-model:enabled').waitFor();
}
let push=()=>{}, last=null;
// Messages keep their order: once this view is known, the earlier ones are handled.
async function delivered(page,revision){
 push({type:'task',task:task({revision}),target:{app:'shared',name:'共享应用'}});
 await page.waitForFunction(value=>fixture.client.state().task?.revision===value,revision);
}
async function assertText(page,selector,text){await page.locator(selector).filter({hasText:text}).first().waitFor()}

function waitMessage(type){return new Promise((resolve,reject)=>{
 const started=Date.now(); (function poll(){
  const found=messages.find(m=>m.type===type); if(found)return resolve(found);
  if(Date.now()-started>3000)return reject(Error(`missing ${type} message`));
  setTimeout(poll,25);
 })();
})}


await test('agent UI browser behaviour',async t=>{
 const work=mkdtempSync(path.join(tmpdir(),'ivnc-agent-ui-'));
 let mode='normal', sockets;
 const server=await createServer({configFile:false,root,cacheDir:path.join(work,'vite'),logLevel:'error',optimizeDeps:{noDiscovery:true,include:[]},server:{host:'127.0.0.1',port:0,hmr:false},plugins:[{name:'agent-fixture',configureServer(s){s.middlewares.use((req,res,next)=>{
  if(req.url.startsWith('/api/agent/'))return void serveApi(req,res);
  const url=new URL(req.url,'http://localhost'); const body=url.pathname==='/__agent-test'?fixture:url.pathname.startsWith('/app-view/')?embedded:null;
  if(body===null)return next(); res.setHeader('Content-Type','text/html; charset=utf-8');res.end(body);
 })}}]});
 let startCount=0;
 sockets=new WebSocketServer({noServer:true});
 try{
  await server.listen(); const base=`http://127.0.0.1:${server.httpServer.address().port}`;
  server.httpServer.on('upgrade',(request,socket,head)=>{
   if(new URL(request.url,'http://localhost').pathname!=='/api/agent/ws')return;
   sockets.handleUpgrade(request,socket,head,ws=>{
    push=message=>ws.send(JSON.stringify(message)); ws.on('error',()=>{}); ws.on('message',raw=>{
     const incoming=JSON.parse(raw); messages.push(incoming);
     const reply=(ok,extra={})=>ws.send(JSON.stringify({type:'reply',id:incoming.id,ok,...extra}));
     if(incoming.type==='start'){reply(true);startCount++;ws.send(JSON.stringify({type:'task',task:last=task({id:'task-'+startCount,request:incoming.text,conversation:incoming.conversation??startCount}),target:incoming.target}))}
     else if(incoming.type==='say'){
      if(mode==='ended')reply(false,{code:'task_ended',message:'Task ended'});
      else{reply(true);ws.send(JSON.stringify({type:'task',task:task({revision:2}),target:{desktop:true}}))}
     } else{
      reply(true);
      const over={pause:{state:'paused',reason:'user'},resume:{state:'running'},stop:{state:'stopped',elapsed_running:12.5}}[incoming.type];
      if(over){const base=last||task();ws.send(JSON.stringify({type:'task',task:last=task({id:base.id,conversation:base.conversation,request:base.request,revision:3,...over}),target:{desktop:true}}))}
     }
    });
    if(mode==='finished')ws.send(JSON.stringify({type:'snapshot',configured:true,target:{desktop:true},task:task({state:'done',summary:'安装完成',elapsed_running:61,request:'安装 <img src=x>',steps:[{number:1,kind:'click',text:'click "安装"',result:'ok',time_offset:2}]})}));
    else ws.send(JSON.stringify({type:'snapshot',configured:mode!=='unconfigured',task:last,target:last?{desktop:true}:null}));
   });
  });
  for(const name of (process.env.BROWSERS||'chromium,webkit').split(','))await t.test(name,async t=>{
   const browser=await engines[name].launch({headless:true,...(name==='chromium'&&process.env.CHROME_BIN?{executablePath:process.env.CHROME_BIN}:{})});
   try{for(const [title,run] of cases)await t.test(title,async()=>{
    mode=title.includes('late task_ended')?'ended':title.includes('snapshot')?'finished':title.includes('unconfigured')?'unconfigured':'normal'; messages=[]; last=null; startCount=0; resetApi();
    const phone=title.includes('320 px');
    const context=await browser.newContext({viewport:phone?{width:320,height:640}:{width:1280,height:800},hasTouch:phone,isMobile:phone,deviceScaleFactor:2,locale:'zh-CN'}); const page=await context.newPage(),errors=[];
    page.on('pageerror',error=>errors.push(error.message));
    await page.route('**/api/apps/*/view',route=>{
     const id=new URL(route.request().url()).pathname.split('/')[3];
     return route.fulfill({json:{url:'/app-view/'+id+'/'}})
    });
    try{
     await page.goto(`${base}/__agent-test`); await page.waitForFunction(()=>!!window.fixture&&!!fixture.client.state().connected);
     await run(page); assert.deepEqual(errors,[]);
    }finally{await context.close()}
   })}finally{await browser.close()}
  });
 }finally{await server.close();rmSync(work,{recursive:true,force:true})}
});
