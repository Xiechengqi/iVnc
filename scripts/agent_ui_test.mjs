// Production AI operation sidebar, socket protocol and toolbar placement in real browsers.
// BROWSERS=chromium narrows local iteration; default covers Chromium and WebKit.
import test from 'node:test';
import assert from 'node:assert/strict';
import { openSettingsActions } from './settings_actions.mjs';
import { memoryEntries, checkMemoryLines, checkUndo, memoryOffer, checkOffer, saveOffer } from './agent_memory_cases.mjs';
import { errorCases, checkErrorCard } from './agent_error_cases.mjs';
import { readFileSync, mkdtempSync, mkdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { createServer } = require('vite'), engines = require('playwright'), { WebSocketServer } = require('ws');
const root = fileURLToPath(new URL('../web/ivnc/', import.meta.url));
const shots = path.resolve(root,'../../target/ui/ai-sidebar');
const source = readFileSync(path.join(root, 'ivnc-wr-core.js'), 'utf8');
const styles = source.match(/function InitUI\(\) \{[\s\S]*?style\.textContent = `([\s\S]*?)`;/)[1];
const overlayMetrics = source.slice(source.indexOf('function usesCoarseOverlayPointer'),source.indexOf('function updateSettingsViewport'));
const fixture = `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover">
<style>${styles} #desktop{background:#25323d}</style>
<div id="app"><div id="desktop" class="video-container"><video id="stream"></video><input id="overlayInput" readonly></div></div><div id="taskbar" class="taskbar pinned"></div>
<script type="module">
import {createViewport} from '/viewport.js';
import {createToolbarVisibility} from '/toolbar-visibility.js';
import {createToolbar} from '/toolbar.js';
import {Input} from '/lib/input2.js';
import {createAppStreams} from '/app-streams.js';
import {createAgentClient} from '/agent-client.js';
import {createAgentPanel,currentAgentTarget} from '/agent-panel.js';
import {createAgentCursorControl,createAgentCursorOverlay} from '/agent-overlay.js';
import {setLang} from '/lib/i18n.js?v=1';
${overlayMetrics}
setLang('zh');
const data={windows:[{id:1,window_key:'w1',managed_app_id:'alpha',managed_app_name:'Chrome',title:'Chrome',focused:true}]};
const remote=[],frameRemote=[],capture=[];
const toolbar=createToolbar({element:document.querySelector('#taskbar'),activateWindow:(id,key)=>{
 remote.push('focus-key,'+key);streams.activate(null);return true;
}});
let streams,input,viewport;
const resizes=[];
const bar=document.querySelector('#taskbar');
const visibility=createToolbarVisibility({element:bar,pinned:true,onChange:()=>viewport?.layout()});
function render(){toolbar.update(data,streams.tabs(),streams.coversDesktop());panel?.refreshTarget()}
streams=createAppStreams({viewport:document.querySelector('#desktop'),onChange:()=>{
 input?.setViewActive(!streams.coversDesktop());render();window.fixtureCursorControl?.sync();
},displayMode:()=>video.style.objectFit==='fill'?'fill':'fit',onCaptureTarget:explicit=>capture.push(explicit),imeMode:()=>false,onEdgeHover:()=>{},
 onAgentDismiss:(id,through)=>window.fixtureCursorControl?.dismissMarks(id,through)});
toolbar.addAppControl(streams.multiAppButton);
const apps=[{id:'shared',name:'共享应用',kind:'shared',status:'running'},{id:'remote',name:'远程应用',kind:'remote',status:'connected'}];
function addApp(id){
 apps.push({id,name:id,kind:'shared',status:'running'});
 streams.update(apps);render();
}
const currentTarget=()=>currentAgentTarget(streams,data.windows);
const desktop=document.querySelector('#desktop'),video=document.querySelector('#stream'),overlayInput=document.querySelector('#overlayInput');
Object.defineProperties(video,{videoWidth:{get:()=>1600,configurable:true},videoHeight:{get:()=>900,configurable:true}});
function layoutVideo(mode='fit',shift=0){
 viewport.mode(mode);
 desktop.style.transform=shift?'translateY('+(-shift)+'px)':'none';
 window.fixtureCursorOverlay?.layout();
 return video.getBoundingClientRect().toJSON();
}
const client=createAgentClient();
const panel=createAgentPanel({host:document.querySelector('#taskbar'),client,getTarget:currentTarget,
 focusApplication:()=>{
  if(streams.activeId())streams.focusActive();
  else if(data.windows.length&&!streams.coversDesktop())overlayInput.focus({preventScroll:true});
 },
 activateTarget:target=>streams.activate(target?.app||null),followTarget:streams.follow,
 onInteraction:()=>viewport.layout(),openSettings:()=>{fixture.settings=(fixture.settings||0)+1}});
toolbar.addTool(panel.button,{place:'bar',index:0});
streams.update(apps);
render();
input=new Input(overlayInput,message=>{window.fixtureCursorOverlay?.input(message);remote.push(message);return true});input.attach();
input.setDisplayState({protocol:1,revision:1,desktop:{width:1920,height:1080},encoded:{width:1600,height:900}});
const cursorOverlay=createAgentCursorOverlay({video,inputElement:overlayInput,container:desktop,displayState:()=>input.displayState,hideAfter:260,
 onDismiss:through=>cursorControl.dismissMarks(undefined,through)});
window.fixtureCursorOverlay=cursorOverlay;
viewport=createViewport({root:document.querySelector('#app'),container:desktop,video,overlay:overlayInput,
 cancelTouch:()=>input.cancelTouch(),
 toolbar:bar,sidebar:panel.sidebar,isToolbarReserved:()=>visibility.isReserved(),onChange:({changed})=>{
  input.resize();streams.layout();cursorOverlay.layout();
  if(changed)resizes.push(input.getWindowResolution());
 }});
const cursorControl=createAgentCursorControl({client,overlay:cursorOverlay,streams:()=>streams});
window.fixtureCursorControl=cursorControl;
const cursorState=()=>{
 const element=document.querySelector('.agent-cursor');
 const matrix=new DOMMatrixReadOnly(element?.style.transform||'none');
 const host=element?.parentElement?.getBoundingClientRect();
 return {hidden:!element||element.hidden,x:(host?.left||0)+matrix.m41,y:(host?.top||0)+matrix.m42};
};
window.fixture={getOverlayViewportMetrics,viewport,visibility,resizes,toolbar,streams,panel,client,render,data,remote,frameRemote,capture,addApp,setLang,input,layoutVideo,cursorOverlay,cursorControl,cursorState};
</script>`;
const embedded=`<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
<style>${styles} #view{background:#234}</style>
<div id="app"><div id="view" class="video-container"><video id="stream"></video><input id="overlayInput" readonly></div></div>
<script type="module">
import {createAgentCursorOverlay} from '/agent-overlay.js';
import {createViewport} from '/viewport.js';
import {Input} from '/lib/input2.js';
window.keys=parent.frameKeys||(parent.frameKeys=[]);addEventListener('keydown',e=>keys.push(e.key),true);
addEventListener('keyup',e=>keys.push('up:'+e.key),true);
const video=document.querySelector('#stream'),overlayInput=document.querySelector('#overlayInput');
window.__ivncViewActive=false;
const input=window.__ivncInput=new Input(overlayInput,message=>{window.fixtureEmbedded?.cursor.input(message);parent.fixture.frameRemote.push(message);return true});
input.attach();
Object.defineProperties(video,{videoWidth:{get:()=>1600},videoHeight:{get:()=>900}});
let cursorMessages=0;
const resizes=[];
function layoutVideo(mode='fit',shift=0){
 viewport.mode(mode);
 document.querySelector('#view').style.transform=shift?'translateY('+shift+'px)':'none';
 cursor.layout();
}
const cursor=createAgentCursorOverlay({video,inputElement:overlayInput,container:document.querySelector('#view'),
 onDismiss:through=>parent.postMessage({type:'ivnc-agent-dismiss',through,view:location.pathname},location.origin)});
const viewport=createViewport({root:document.querySelector('#app'),container:document.querySelector('#view'),video,
 cancelTouch:()=>input.cancelTouch(),
 overlay:overlayInput,toolbar:document.createElement('div'),embedded:true,onChange:({changed})=>{
  input.resize();cursor.layout();if(changed)resizes.push(input.getWindowResolution());
 }});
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
window.fixtureEmbedded={resizes,cursor,cursorState,layoutVideo,cursorMessages:()=>cursorMessages};
parent.postMessage({type:'ivnc-view-ready',view:location.pathname},location.origin);
parent.postMessage({type:'ivnc-view-state',state:'connected',view:location.pathname},location.origin);
</script>`;
const task=(over={})=>({id:'task-1',conversation:1,revision:1,state:'running',reason:null,detail:'',request:'打开设置',question:'',summary:'',activity:{kind:'model',label:''},steps:[],usage:{input:12,cached_input:3,output:4},elapsed_running:9,last_round:{picture_ready:1,request_sent:2,response_headers:3,first_text:4,first_command_complete:5,first_command_result:6,next_change:7},...over});
let messages=[];
async function startDesktop(page){
 await page.locator('#agent-toggle').click();
 await page.locator('.chat-input').fill('打开设置');
 await page.keyboard.press('Enter');
 await page.locator('.chat-task[data-state=running]').waitFor();
 await page.locator('.agent-sidebar .agent-close').click();
 await page.locator('.agent-capsule').waitFor();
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
async function shot(page,name,options){
 if(page.context().browser().browserType().name()!=='chromium')return;
 mkdirSync(shots,{recursive:true});
 await page.screenshot({path:path.join(shots,name+'.png'),scale:'css',...options});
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
 return task({id,conversation:id,state:'done',request,summary:'已将会议记录整理为三项待办，并保存到文档。',target:{app:'editor',name:'编辑器'},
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
async function openSidebar(page){
 if(await page.locator('.toolbar-assist').isVisible())await page.locator('.toolbar-assist').click();
 await page.locator('#agent-toggle').click();
 await page.locator('.agent-sidebar').waitFor();
}
async function openHistory(page){
 await openSidebar(page);
 await page.locator('.agent-list').click();
}
async function checkPanelKeys(page,app){
 await page.evaluate(()=>{fixture.remote.length=0;if(window.frameKeys)frameKeys.length=0});
 await page.keyboard.down('Enter');
 await page.locator('.chat-task[data-state=running]').waitFor();
 await page.keyboard.down('Enter');await page.keyboard.up('Enter');
 assert(await page.locator('.chat-input').evaluate(n=>n===document.activeElement));
 assert(await page.locator('.agent-capsule').isHidden());
 await page.keyboard.down('Escape');
 await page.locator('.agent-sidebar').waitFor({state:'hidden'});
 await page.keyboard.down('Escape');await page.keyboard.up('Escape');
 assert.equal(await page.evaluate(()=>document.activeElement?.matches('.app-stream.active iframe')?'frame':document.activeElement?.id),app?'frame':'overlayInput');
 await page.keyboard.press('x');
 assert.deepEqual(await page.evaluate(()=>fixture.remote.filter(m=>/^k[du],/.test(m))),app?[]:['kd,120','ku,120']);
 if(app)assert.deepEqual(await page.evaluate(()=>frameKeys),['x','up:x']);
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
async function keyboard(page,height,offsetTop=0){
 await page.evaluate(({height,offsetTop})=>{
  Object.defineProperties(visualViewport,{height:{configurable:true,value:height},offsetTop:{configurable:true,value:offsetTop}});
  visualViewport.dispatchEvent(new Event('resize'));visualViewport.dispatchEvent(new Event('scroll'));
 },{height,offsetTop});
 await page.waitForFunction(bottom=>Math.abs(document.querySelector('#taskbar').getBoundingClientRect().bottom-bottom)<1,height+offsetTop);
}
const expenseSteps=[
 {number:1,kind:'click',text:'click 345 110 "车次"',result:'ok'},
 {number:2,kind:'type',text:'type 4 characters',result:'ok'},
 {number:3,kind:'click',text:'click 345 190 "出发时间"',result:'ok'},
 {number:4,kind:'type',text:'type 5 characters',result:'ok'},
 {number:5,kind:'click',text:'click 345 270 "金额"',result:'ok'},
];
async function expenseForm(page){
 await page.evaluate(()=>{
  const form=document.createElement('div');
  form.id='expense';
  form.innerHTML='<header>差旅报销单</header><main>车次<span>G102</span>出发时间<span>06:26</span>金额<span></span><b>提交</b></main>';
  document.querySelector('#desktop').prepend(form);
  fixture.data.windows[0].managed_app_name=fixture.data.windows[0].title='报销单';fixture.render();
 });
 await page.addStyleTag({content:`
 #expense{position:absolute;inset:16% 3%;background:#fbfdfe;color:#48606f;font:22px/2 system-ui}
 #expense header{background:#36566d;color:white;padding:4px 3%}
 #expense main{margin:4% auto;display:grid;grid-template-columns:25% 65%;gap:30px 0;width:78%}
 #expense span{padding:0 14px;border:2px solid #a9bbc7;border-radius:8px;color:#22303a;background:white}
 #expense span:last-of-type{border:3px solid #0973c7}
 #expense b{grid-column:2;background:#0973c7;color:white;text-align:center;width:140px;border-radius:8px}
 @media(max-width:500px){#expense{font-size:16px;inset:4% 3% auto;padding-bottom:6%} #expense main{width:92%;gap:16px 0;grid-template-columns:30% 70%}}`});
}
const recommended={api:'responses',base_url:'https://api.deepseek.com/v1',model:'deepseek-flash',effort:'none'};
const sidebarExamples={
 zh:{
  screen:['看看有哪些应用可以使用','总结当前打开的页面','找出画面中的日期和金额'],
  list:['查一下北京明天的天气','把豆瓣电影 Top250 的前 10 名整理成表格','查一下故宫有多少年历史'],
 },
 en:{
  screen:['Show me which applications are available','Summarize the open page','Find dates and amounts on the screen'],
  list:["Look up tomorrow's weather in London",'Put the first 10 films of the IMDb Top 250 in a table','Find the latest VS Code release on GitHub'],
 },
};
const cases=[
...['desktop','application'].flatMap(view=>[true,false].map(pinned=>[
 view+' picture, clicks and a single resize with the '+(pinned?'pinned':'self-hiding')+' toolbar',async page=>{
 const app=view==='application';
 await page.emulateMedia({reducedMotion:'reduce'});
 if(app){
  await page.evaluate(()=>fixture.streams.activate('shared'));
  await activeFrame(page,'shared');
 }
 const surface=app?page.frame({url:/\/app-view\/shared\//}):page;
 if(!pinned){
  await page.evaluate(()=>fixture.visibility.setPinned(false));
  await page.waitForFunction(()=>!fixture.visibility.isReserved());
 }
 const measured=async(width,height,mode)=>{
  await surface.waitForFunction(({width,height,mode})=>{
   const video=document.querySelector('#stream');
   return video.parentElement.clientWidth===width&&video.parentElement.clientHeight===height
    &&video.style.objectFit===(mode==='fill'?'fill':'contain')
    &&Math.abs(video.getBoundingClientRect().width-(mode==='fill'?width:Math.min(width,height*16/9)))<.1;
  },{width,height,mode});
  assert.equal(await page.evaluate(()=>fixture.getOverlayViewportMetrics().width),width);
  const video=await surface.locator('#stream').boundingBox();
  const overlay=await surface.locator('#overlayInput').boundingBox();
  for(const key of ['x','y','width','height'])assert(Math.abs(video[key]-overlay[key])<.1,JSON.stringify({video,overlay}));
  const w=mode==='fill'?width:Math.min(width,height*16/9);
  const h=mode==='fill'?height:w*9/16;
  assert(Math.abs(video.x-(width-w)/2)<.1&&Math.abs(video.y-(height-h)/2)<.1&&Math.abs(video.height-h)<.1,JSON.stringify({video,h}));
  assert(video.x+video.width<=width+.1);
  if(app)assert.deepEqual(await page.locator('.app-stream.active iframe').boundingBox(),{x:0,y:0,width,height});
  const x=Math.floor(video.x+w*.83),y=Math.floor(video.y+h*.64);
  await page.evaluate(()=>{fixture.remote.length=fixture.frameRemote.length=0});
  await page.mouse.click(x,y);
  await page.keyboard.press('x');
  const sent=await page.evaluate(app=>app?fixture.frameRemote:fixture.remote,app);
  const click=sent.find(m=>/^(i,\d+,)?m,\d+,\d+,1,0$/.test(m));
  assert(click&&sent.includes('kd,120'),JSON.stringify(sent));
  const [px,py]=click.split('m,')[1].split(',').map(Number);
  assert.equal(px,Math.round((x-video.x)/video.width*(app?1600:1920)));
  assert.equal(py,Math.round((y-video.y)/video.height*(app?900:1080)));
 };
 for(const [width,height] of [[1280,800],[1920,1080]]){
  await page.setViewportSize({width,height});
  const workHeight=height-(pinned?36:0);
  for(const mode of ['fit','fill']){
   await page.evaluate(mode=>{fixture.viewport.mode(mode);fixture.streams.syncDisplayMode()},mode);
   await measured(width,workHeight,mode);
   for(const open of [true,false]){
    await page.evaluate(()=>{
     fixture.resizes.length=0;
     const frame=document.querySelector('.app-stream.active iframe');
     if(frame)frame.contentWindow.fixtureEmbedded.resizes.length=0;
    });
    if(!open)await page.locator('.agent-sidebar .agent-close').click();
    else if(pinned)await openSidebar(page);
    else await page.evaluate(()=>fixture.panel.button.click());
    const w=width-(open?380:0);
    await measured(w,workHeight,mode);
    if(open)assert.deepEqual(await page.locator('.agent-sidebar').boundingBox(),{x:w,y:0,width:380,height:workHeight});
    const sizes=await page.evaluate(()=>fixture.resizes);
    assert.deepEqual(sizes,[[w,workHeight]]);
    if(app)assert.deepEqual(await surface.evaluate(()=>fixtureEmbedded.resizes),sizes);
   }
  }
 }
 if(!pinned){
  await page.evaluate(()=>fixture.visibility.show());
  await openSidebar(page);
  await page.evaluate(()=>fixture.visibility.hide({immediate:true}));
  await page.waitForFunction(()=>!fixture.visibility.isReserved());
  await measured(1540,1080,'fill');
  await page.evaluate(()=>fixture.visibility.show());
  await measured(1540,1044,'fill');
 }
} ])),
['overview and the 900 px boundary reserve only a wide column and start without a target',async page=>{
 await page.evaluate(()=>{fixture.addApp('editor');fixture.streams.multiAppButton.click()});
 await page.locator('.multi-app-row select').first().selectOption('shared');
 await page.locator('.multi-app-row select').last().selectOption('editor');
 await page.locator('.multi-app-actions .primary').click();
 await page.waitForFunction(()=>document.querySelectorAll('.app-stream.preview iframe').length===2);
 await openSidebar(page);
 await assertText(page,'.chat-target','从应用列表开始');
 for(const width of [900,899,1280]){
  await page.setViewportSize({width,height:800});
  const right=width>=900?width-380:width;
  await page.waitForFunction(right=>document.querySelector('.app-streams').getBoundingClientRect().right===right,right);
  assert(await page.locator('.app-stream.preview iframe').evaluateAll((nodes,right)=>nodes.every(n=>n.getBoundingClientRect().right<=right),right));
 }
 await page.locator('.chat-examples button').first().click();
 await page.locator('.chat-task').waitFor();
 assert(!('target' in await waitMessage('start')));
 assert(await page.evaluate(()=>fixture.streams.isPreviewing()));
}],
['local gestures, clipboard and IME stay in the sidebar while a click returns keys to the desktop',async page=>{
 await openSidebar(page);
 const input=page.locator('.chat-input');
 await page.evaluate(()=>{fixture.remote.length=0});
 await input.fill('拼音');
 await input.dispatchEvent('compositionstart');
 await page.keyboard.press('Enter');
 await input.dispatchEvent('compositionend');
 await page.keyboard.press('Control+v');
 await input.dispatchEvent('paste');
 await input.dispatchEvent('dragover');await input.dispatchEvent('drop');
 await input.dispatchEvent('touchstart');await input.dispatchEvent('touchmove');await input.dispatchEvent('touchend');
 await input.hover();await page.mouse.wheel(0,120);
 await page.keyboard.press('Control+a');
 await page.keyboard.press('ArrowDown');
 assert.deepEqual(messages,[]);
 await noRemoteInput(page);
 await page.mouse.click(350,300);await page.keyboard.press('z');
 assert(await page.evaluate(()=>fixture.remote.includes('kd,122')));
 assert(await page.locator('.agent-sidebar').isVisible());
 await input.click();
 await page.keyboard.press('z');
 assert.equal(await page.evaluate(()=>fixture.remote.filter(m=>m==='kd,122').length),1);
}],
['390 px desktop and application keep independent zoom, cursor and marks',async page=>{
 const zoom=async(view,factor)=>view.evaluate(factor=>{
  const el=document.querySelector('#overlayInput'),box=el.getBoundingClientRect();
  const pair=d=>[-1,1].map(identifier=>({identifier,target:el,clientX:195+identifier*d/2,clientY:400}));
  const send=(type,touches,changedTouches=touches)=>el.dispatchEvent(Object.assign(
   new Event(type,{bubbles:true,cancelable:true}),{touches,changedTouches}));
  send('touchstart',pair(100));send('touchmove',pair(100*factor));send('touchend',[],pair(100*factor));
  return el.getBoundingClientRect().width/box.width;
 },factor);
 assert.equal(await zoom(page,2),2);
 await noRemoteInput(page);
 await page.evaluate(()=>fixture.streams.activate('shared'));
 await activeFrame(page,'shared');
 await page.evaluate(()=>{fixture.capture.length=0});
 const frame=page.frames().find(f=>f.url().includes('/app-view/shared/'));
 assert.equal(await zoom(frame,3),3);
 await noRemoteInput(page);
 await page.evaluate(()=>fixture.streams.activate(null));
 await page.waitForFunction(()=>fixture.input._viewActive);
 assert.equal((await page.locator('#stream').boundingBox()).width,780);
 await moveTask(page,null,1);
 for(const shape of shapes)mark(shape);
 await checkMarks(page);
 const cursor=await page.evaluate(()=>{
  fixture.cursorOverlay.cursor({x:.6,y:.5,kind:'moving'});
  return fixture.cursorState();
 });
 assert(Math.abs(cursor.x-273)<1);
 await page.evaluate(()=>fixture.streams.activate('shared'));
 await activeFrame(page,'shared');
 assert.equal((await frame.locator('#stream').boundingBox()).width,1170);
}],
['390 px sidebar questions have no link to the desktop',async page=>{
 await moveTask(page,null,1,{state:'paused',reason:'question',question:'请登录。'});
 await page.locator('.agent-capsule-main').click();
 await assertText(page,'.chat-question','请登录。');
 assert.equal(await page.locator('.chat-question a').count(),0);
}],
['another page, a question, a different conversation and a thumbnail only away from the target',async page=>{
 await moveTask(page,null,1,{picture:1});
 await page.locator('.agent-capsule-main').click();
 await page.waitForFunction(()=>document.querySelector('.ai-talks li'));
 assert.equal(api.pictures,0);
 assert(await page.locator('.chat-shot').isHidden());
 assert(await page.locator('.chat-show-app').isHidden());
 assert.deepEqual(await page.locator('.agent-sidebar header button').evaluateAll(buttons=>buttons.map(n=>n.title===n.getAttribute('aria-label')&&n.title)),
  ['新对话','对话列表','在新页面打开',await page.evaluate(()=>window.Notification&&Notification.permission!=='denied'?'有事时弹出通知':'有事时响提示音'),'设置','关闭']);
 await page.locator('.agent-settings').click();
 assert.equal(await page.evaluate(()=>fixture.settings),1);
 const [peer]=await Promise.all([page.context().waitForEvent('page'),page.locator('.agent-page').click()]);
 await peer.waitForURL('**/ai#1');
 await assertText(peer,'.chat-said','打开设置');
 await page.bringToFront();
 await page.locator('.agent-newTalk').click();
 await assertText(page,'.chat-blocked','另一个对话');
 assert(await page.locator('.chat-input').isHidden());
 await page.locator('.chat-view').click();
 await moveTask(page,'shared',2,{picture:2,state:'paused',reason:'question',question:'保存到哪里？'});
 await assertText(page,'.chat-question','保存到哪里？');
 await assertText(peer,'.chat-question','保存到哪里？');
 await page.locator('.agent-newTalk').click();
 await assertText(page,'.chat-blocked','另一个对话在等你回答。');
 await page.locator('.chat-view').click();
 await page.locator('.chat-shot').waitFor();
 await page.locator('.chat-shot').click();
 await page.keyboard.press('Escape');
 await page.locator('.chat-zoom').waitFor({state:'hidden'});
 await page.locator('.chat-show-app').click();
 await activeFrame(page,'shared');
 await page.locator('.chat-shot').waitFor({state:'detached'});
 assert(await page.locator('.chat-show-app').isHidden());
 await page.locator('.chat-input').fill('文档');
 await page.locator('.chat-input').press('Enter');
 await assertText(peer,'.chat-additions','文档');
 await assertText(page,'.chat-additions','文档');
 await page.locator('.agent-newTalk').click();
 await page.locator('.chat-blocked .chat-stop').click();
 await peer.locator('.chat-task[data-state=stopped]').waitFor();
 await page.locator('.chat-examples').waitFor();
 await peer.close();
}],
['390 px illustrated list, source links, caption fallback and dialog in the sidebar',async page=>{
 const foreign=[];
 page.on('request',r=>{if(r.resourceType()==='image'&&r.url().includes('leak.invalid'))foreign.push(r.url())});
 await page.evaluate(()=>Object.defineProperty(navigator,'clipboard',{value:{writeText:s=>{window.copied=s}}}));
 const line='- **展览** ',url='https://gallery.example/p/1';
 const answer={id:7,conversation:7,summary:line+'\n![不要加载](https://leak.invalid/a)',
  pictures:[1,2,3].map(number=>({number,width:320,height:180,caption:'展品 '+number,page:'图册',src:'https://leak.invalid/b'})),
  placements:[1,2,3].map(n=>[line.length,n]),pages:['图册'],links:{pictures:{1:url},pages:{图册:url}}};
 await moveTask(page,null,1,{...answer,tidying:true});
 await page.locator('.agent-capsule-main').click();
 const grid=page.locator('.chat-tidying li > .chat-pictures');
 await grid.waitFor();
 await page.waitForFunction(()=>document.querySelectorAll('.chat-enlarge img').length===2&&document.querySelector('.chat-enlarge img')?.naturalWidth);
 const images=grid.locator('img');
 assert.deepEqual(await images.evaluateAll(nodes=>nodes.map(i=>[i.alt,i.loading])),[['展品 1','lazy'],['展品 2','lazy']]);
 assert.equal((await images.first().boundingBox()).y,(await images.last().boundingBox()).y);
 assert.equal(await grid.locator('figure').last().textContent(),'展品 3');
 await grid.locator('button').first().click();
 await page.getByRole('dialog',{name:'展品 1'}).waitFor();
 await page.keyboard.press('Escape');
 await page.locator('.chat-zoom').waitFor({state:'hidden'});
 assert(await page.locator('.agent-sidebar').isVisible());
 await page.locator('.chat-copy').click();
 assert((await page.evaluate(()=>window.copied)).includes('展品 1 '+url));
 assert.equal(await page.locator('.chat-source').count(),2);
 await moveTask(page,null,2,{...answer,state:'done'});
 await assertText(page,'.chat-pages a','gallery.example');
 await moveTask(page,null,3,{...answer,state:'stopped'});
 await page.locator('.chat-pictures').waitFor({state:'detached'});
 assert.deepEqual(foreign,[]);
}],
...[1280,390,320].map(width=>[width+' px answer picture in the sidebar, including the visible app',async page=>{
 await expenseForm(page);
 const form=page.locator('#expense');
 const screen=await form.screenshot({type:'jpeg',scale:'css'});
 await form.locator('span').evaluateAll(fields=>fields.forEach(field=>field.textContent=''));
 const image=page.locator('.chat-shot'),caption=page.locator('.chat-caption'),zoom=page.locator('.chat-zoom');
 const request='帮我核对一下报销单上的车次和出发时间';
 const done={state:'done',request,summary:'报销单上的车次是 G102，出发时间为 06:26。',steps:expenseSteps,picture:4};
 await moveTask(page,'shared',1,{request,picture:9});
 await page.locator('.agent-capsule-main').click();
 await image.waitFor();
 assert.equal(await image.locator('img').evaluate(el=>el.naturalWidth),320);
 assert(await page.getByRole('button',{name:'放大画面',exact:true}).isVisible());
 assert(await caption.isHidden());

 let release;
 const delayed=new Promise(resolve=>{release=resolve});
 const url='**/api/agent/picture';
 await page.route(url,async route=>{
  await delayed;
  await route.fulfill({contentType:'image/jpeg',body:screen});
 },{times:1});
 const pending=page.waitForRequest(url);
 await moveTask(page,null,2,done);
 await assertText(page,'.chat-answer',done.summary);
 try{
  assert(await image.isHidden());
  await pending;
  assert(await image.isHidden()&&await caption.isHidden());
  assert.equal(await page.locator('.chat-shot img[src], .chat-zoom img[src]').count(),0);
 }finally{release()}
 await caption.waitFor();
 assert.notEqual(await image.locator('img').evaluate(el=>el.naturalWidth),320);
 assert(await page.locator('.chat-show-app').isHidden());
 for(const [lang,label,name] of [
  ['zh','给出答案时的画面','给出答案时的画面，放大画面'],
  ['en','Screen when the answer was given','Screen when the answer was given, enlarge picture'],
 ]){
  await page.evaluate(lang=>fixture.setLang(lang),lang);
  await caption.waitFor();
  assert.equal(await caption.innerText(),label);
  assert.equal(await image.locator('img').getAttribute('alt'),label);
  const text=await page.locator('.chat-answer').boundingBox();
  assert(text.y+text.height<=(await image.boundingBox()).y);
  assert(text.y>=(await page.locator('.chat-scroll').boundingBox()).y);
  assert(await page.evaluate(()=>[...document.querySelectorAll('html, body, .agent-sidebar, .chat-scroll, .chat-task, .chat-card, .chat-info, .chat-shot, .chat-caption')]
   .every(el=>el.scrollWidth<=el.clientWidth+1)));
  if(lang==='zh')await shot(page,'answer-'+width);
  await page.getByRole('button',{name,exact:true}).press('Enter');
  await page.getByRole('dialog',{name:label,exact:true}).waitFor();
  assert.equal(await zoom.locator('img').getAttribute('alt'),label);
  await page.keyboard.press('Escape');
  await zoom.waitFor({state:'hidden'});
  assert(await image.evaluate(el=>document.activeElement===el));
  assert(await page.locator('.agent-sidebar').isVisible());
 }
 await page.locator('.chat-copy').click({trial:true});
 await page.locator('.chat-again').click();
 assert.equal(await page.locator('.chat-input').inputValue(),request);
 await image.click();
 await zoom.waitFor();
 await moveTask(page,null,3,{...done,picture:undefined});
 await image.waitFor({state:'detached'});
 assert(await zoom.isHidden()&&await caption.isHidden());
 await page.locator('.agent-sidebar .agent-close').click();
 const before=api.pictures;
 await moveTask(page,'shared',4,{...done,picture:5});
 await page.waitForTimeout(1100);
 assert.equal(api.pictures,before);
 await page.evaluate(()=>fixture.streams.activate('shared'));
 await activeFrame(page,'shared');
 await page.locator('.agent-capsule-main').click();
 await caption.waitFor();
 assert.equal(api.pictures,before+1);
 assert(await page.locator('.chat-show-app').isHidden());
 for(const [i,state] of ['running','paused','stopped'].entries()){
  await moveTask(page,'shared',5+i,{state,picture:6+i});
  assert(await image.isHidden()&&await caption.isHidden());
 }
}]),
...[1280,390,320].map(width=>[width+' px answer table in the capsule and sidebar',async page=>{
 const dir=path.join(shots,'../ai-page');
 mkdirSync(dir,{recursive:true});
 const browser=page.context().browser().browserType().name();
 const capsule=page.locator('.agent-capsule-main'),box=page.locator('.chat-table');
 let revision=0;
 for(const lang of ['zh','en']){
  const en=lang==='en';
  await page.evaluate(lang=>fixture.setLang(lang),lang);
  const header=en?['Rank','Title','Year','Rating']:['排名','片名','上映年份','评分'];
  const rows=[header,[1,'肖申克的救赎 The Shawshank Redemption',1994,9.7],[2,'霸王别姬',1993,9.6],
   [3,'泰坦尼克号',1997,9.5],[4,'阿甘正传',1994,9.5],[5,'千与千寻',2001,9.4],[6,'美丽人生',1997,9.5],
   [7,'这个杀手不太冷',1994,9.4],[8,'星际穿越',2014,9.4],[9,'盗梦空间',2010,9.4],[10,'楚门的世界',1998,9.4]];
  const summary=[header,['---','---','---','---'],...rows.slice(1)].map(row=>row.join(' | ')).join('\n').replace(header[0],'**'+header[0]+'**');
  const task={request:en?'Show the top 10 in a table':'把前十名整理成表格',summary,pages:['Douban']};
  const spoken=rows.flat().join(', '),line=rows.flat().join('  ');
  await moveTask(page,null,++revision,{...task,tidying:true});
  assert.equal(await capsule.locator('.agent-capsule-activity').textContent(),line);
  assert((await capsule.getAttribute('aria-label')).endsWith(' · '+spoken));
  assert((await page.locator('.agent-live').textContent()).endsWith(' · '+spoken));
  await capsule.click();
  await page.getByRole('region',{name:en?'Table, scrolls sideways':'表格，可左右滚动'}).waitFor();
  assert((await page.locator('.chat-live').textContent()).endsWith(' · '+spoken));
  assert.deepEqual(await box.locator('th,td').allTextContents(),rows.flat().map(String));
  assert(await box.evaluate(el=>el.scrollWidth>el.clientWidth&&el.querySelector('td:nth-child(2)').offsetWidth<=16*15));
  await page.locator('.chat-scroll').focus();
  await page.keyboard.press('Tab');
  assert(await box.evaluate(el=>el===document.activeElement));
  const table=await box.locator('table').elementHandle(),before=await box.boundingBox();
  await moveTask(page,null,++revision,{...task,state:'done'});
  assert(await table.evaluate(el=>el.isConnected));
  assert(Math.abs((await box.boundingBox()).y-before.y)<=8);
  await box.evaluate(el=>{
   el.blur();
   el.scrollIntoView({block:'start'});
   el.closest('.chat-scroll').scrollTop-=12;
  });
  await page.emulateMedia({reducedMotion:'reduce'});
  assert(await page.evaluate(()=>[...document.querySelectorAll('html,body,.agent-sidebar,.chat-scroll,.chat-task,.chat-answer,.chat-card')]
   .every(el=>el.scrollWidth<=el.clientWidth+1)));
  await page.locator('.agent-sidebar').screenshot({path:path.join(dir,['table-sidebar',width,lang,browser].join('-')+'.png'),scale:'css'});
  await page.locator('.agent-sidebar .agent-close').click();
  assert.equal(await capsule.locator('.agent-capsule-activity').textContent(),line);
 }
 const number='1234567890'.repeat(6);
 await moveTask(page,null,++revision,{id:'next',summary:'ID|Name\n---|---\n'+number+'|Alice',state:'done'});
 assert((await page.locator('.agent-live').textContent()).endsWith(' · ID, Name, '+number+', Alice'));
 await capsule.click();
 await box.waitFor();
 assert(await box.evaluate(el=>el.scrollWidth>el.clientWidth&&el.querySelector('td').offsetHeight===el.querySelector('th').offsetHeight));
}]),
...[1280,390,320].map(width=>[width+' px tidying in the capsule and sidebar, then follow up from the current app',async page=>{
 const tidying={id:'previous',conversation:7,tidying:true,summary:'G102，06:26 出发。',picture:4,steps:expenseSteps};
 await moveTask(page,null,10,tidying);
 await assertText(page,'.agent-capsule-activity',tidying.summary);
 await assertText(page,'.agent-live',tidying.summary);
 await moveTask(page,null,11,{...tidying,state:'paused',reason:'takeover'});
 await assertText(page,'.agent-capsule-activity',tidying.summary);
 await page.locator('.agent-capsule-main').click();
 await assertText(page,'.chat-state','已暂停');
 await assertText(page,'.chat-answer',tidying.summary);
 await page.locator('.chat-actions .chat-pause').click();
 await assertText(page,'.chat-state','正在收尾');
 for(const lang of ['zh','en']){
  await page.evaluate(lang=>fixture.setLang(lang),lang);
  await assertText(page,'.chat-caption',lang==='en'?'Screen when the answer was given':'给出答案时的画面');
  await assertText(page,'.chat-state',lang==='en'?'Tidying up':'正在收尾');
  assert.equal(await page.locator('.chat-input').getAttribute('placeholder'),lang==='en'?'Continue the conversation…':'接着说…');
  assert(await page.locator('.chat-copy').isVisible());
  assert.equal(await page.locator('.chat-recent,.chat-activity:visible').count(),0);
  assert(await page.evaluate(()=>[...document.querySelectorAll('.agent-sidebar,.chat-scroll,.chat-task,.chat-card,.chat-info,.chat-shot,.chat-actions')]
   .every(el=>el.scrollWidth<=el.clientWidth+1)));
 }
 const text=page.locator('.chat-text');
 await text.evaluate(el=>window.answerNode=el.firstChild);
 const before=await text.boundingBox();
 await moveTask(page,null,12,{...tidying,tidying:undefined,state:'done'});
 assert(await text.evaluate(el=>el.firstChild===answerNode));
 assert(Math.abs((await text.boundingBox()).y-before.y)<=8);
 await moveTask(page,'shared',13,{...tidying,id:'next',state:'paused',reason:'user'});
 await assertText(page,'.chat-target','Working in Chrome');
 await page.locator('.chat-input').fill('Check again');
 await page.keyboard.press('Enter');
 const start=await waitMessage('start');
 assert.deepEqual(messages.map(m=>m.type),['resume','stop','start']);
 assert.deepEqual(start.target,{desktop:true});
 assert.equal(start.conversation,7);
 await page.waitForFunction(()=>fixture.client.state().task.request==='Check again');
 if(width<900)await page.locator('.agent-sidebar').waitFor({state:'hidden'});
 else assert(await page.locator('.agent-sidebar').isVisible());
 await moveTask(page,'shared',14,{conversation:7,request:'Check again'});
 await activeFrame(page,'shared');
}]),
['390 px sheet follows the keyboard and folds to the capsule after a successful start',async page=>{
 await expenseForm(page);
 await openSidebar(page);
 await page.locator('.toolbar-assist-menu').waitFor({state:'hidden'});
 const sheet=page.locator('.agent-sidebar[data-sheet]');
 const check=async(height,top)=>{
  const b=await sheet.boundingBox(),input=await page.locator('.chat-input').boundingBox();
  assert.equal(b.width,390);assert(b.height<=height*.7+.1);
  assert(Math.abs(b.y+b.height-(height+top-(await page.locator('#taskbar').boundingBox()).height))<1,JSON.stringify(b));
  assert(input.y+input.height<=b.y+b.height&&input.y>=b.y);
  assert(await sheet.evaluate(el=>[...el.querySelectorAll('button, textarea')].filter(n=>n.getClientRects().length)
   .every(n=>n.offsetWidth>=44&&n.offsetHeight>=44)));
 };
 await check(844,0);
 await shot(page,'narrow-sheet');
 await keyboard(page,480,22);
 await check(480,22);
 await page.locator('.chat-input').fill('把刚才那趟填到报销单里');
 await shot(page,'narrow-keyboard',{clip:{x:0,y:22,width:390,height:480}});
 api.firstView=true;
 await page.evaluate(()=>fixture.remote.length=0);
 await page.keyboard.down('Enter');
 await sheet.waitFor({state:'hidden'});
 await page.keyboard.down('Enter');await page.keyboard.up('Enter');
 await noRemoteInput(page);
 await keyboard(page,844);
 await page.locator('.agent-capsule').waitFor();
 const form={request:'把刚才那趟填到报销单里',steps:expenseSteps,elapsed_running:21};
 await moveTask(page,null,2,form);
 await assertText(page,'.agent-capsule-activity','点击 金额');
 await shot(page,'narrow-folded');
 await moveTask(page,null,3,{...form,steps:[...expenseSteps,{number:6,kind:'type',text:'type 3 characters',result:'stale'}]});
 await assertText(page,'.agent-capsule-activity','输入 3 个字符 · 没有执行，画面刚变了');
 assert(await page.locator('.agent-capsule-name,.agent-capsule-activity').evaluateAll(items=>
  items.every(el=>el.scrollWidth<=el.clientWidth&&el.scrollHeight<=el.clientHeight)));
 assert(await page.locator('.agent-capsule button:visible').evaluateAll(items=>items.every(b=>b.offsetHeight>=44&&b.offsetWidth>=44)));
 await shot(page,'narrow-failure');
 await page.locator('.agent-capsule-main').tap();
 await page.locator('.chat-task').waitFor();
 await assertText(page,'.chat-recent li:last-child','没有执行，画面刚变了');
 await check(844,0);
 await page.locator('.chat-input').fill('再检查一次');
 await page.locator('.chat-send').tap();
 await assertText(page,'.chat-additions','再检查一次');
 assert(await sheet.isVisible());
 await page.locator('.agent-sidebar .agent-close').tap();
 await page.locator('.agent-capsule-action',{hasText:'停止'}).tap();
 await assertText(page,'.agent-capsule-activity','任务已停止');
}],
['wide sidebar states beside the expense form',async page=>{
 await expenseForm(page);
 const first=record(11,'查一下明天上海到北京最早的高铁，告诉我车次和价格',{
  summary:'最早的是 G102，06:26 从上海虹桥出发，二等座 ¥553，目前有票。',target:{app:'browser',name:'Chrome'},elapsed_running:38});
 api.tasks=[first,...historyRows().slice(0,5)];
 const over={id:12,conversation:11,request:'把刚才那趟填到报销单里',steps:expenseSteps,elapsed_running:21};
 const state=async(revision,changes={})=>{
  push({type:'task',target:desktopTarget,task:task({...over,...changes,revision})});
  await page.waitForFunction(revision=>fixture.client.state().task?.revision===revision,revision);
 };
 const capture=async name=>{
  await page.mouse.move(400,300);
  await shot(page,'wide-'+name);
 };
 await state(1);
 await openSidebar(page);
 await assertText(page,'.agent-sidebar header h2',first.request);
 await assertText(page,'.chat-answer',first.summary);
 await assertText(page,'.chat-state','正在操作 报销单');
 await assertText(page,'.chat-recent li:last-child','点击 金额');
 await capture('running');
 await state(2,{state:'paused',reason:'question',question:'报销单要选成本中心，有“市场部”和“产品部”，选哪一个？'});
 await assertText(page,'.chat-question','成本中心');
 await capture('question');
 await state(3,{state:'done',summary:'已经填好并提交，车次 G102，06:26 出发，¥553，成本中心为产品部。'});
 await assertText(page,'.chat-answer','已经填好');
 await capture('ended');
 await page.locator('.agent-list').click();
 await assertText(page,'.ai-talks li',first.request);
 await capture('list');
 await page.locator('.agent-newTalk').click();
 await assertText(page,'.chat-target','在 报销单 中操作');
 await capture('empty');
}],
['draw uses picture coordinates through display changes, letterboxing, resolution and keyboard shifts',async page=>{
 await moveTask(page,null,1);
 for(const shape of shapes)mark(shape);
 await checkMarks(page);
 await page.locator('.agent-capsule-main').click();
 for(const mode of ['fit','fill','native']){
  await page.evaluate(mode=>fixture.viewport.mode(mode),mode);
  await checkMarks(page);
 }
 await page.setViewportSize({width:900,height:720});
 await page.evaluate(()=>fixture.viewport.layout());
 await checkMarks(page);
 await page.evaluate(()=>{
  fixture.layoutVideo('fill',90);
  fixture.viewport.destroy();
  const video=document.querySelector('#stream');
  video.style.transform='none';
  video.style.width=video.style.height='100%';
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
 await page.locator('.chat-input').pressSequentially('hello');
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
 await page.locator('.chat-steps summary').click();
 await assertText(page,'.chat-steps li','标注：<b>密码</b>');
 await assertText(page,'.chat-steps li','标注：箭头');
 await page.evaluate(()=>fixture.setLang('en'));
 await assertText(page,'.chat-activity','Looking at the screen for the next step');
 await assertText(page,'.chat-recent li:last-child','Mark: <b>密码</b>');
 const rows=page.getByRole('list',{name:'Recent actions'}).getByRole('listitem');
 assert.equal(await rows.count(),3);
 assert.equal(await rows.last().textContent(),'…Mark: <b>密码</b>');
 await moveTask(page,null,2,{activity:{kind:'command',label:text},steps:[{number:1,kind:'draw',text,result:'ok'}]});
 assert.deepEqual(await rows.allTextContents(),['✓Mark: <b>密码</b>']);
 await moveTask(page,null,3,{steps:[{number:1,kind:'draw',text:'draw clear',result:'ok'}]});
 await page.locator('.chat-steps summary').click();
 await assertText(page,'.chat-steps li','Mark: Clear marks');
 assert.equal(await page.locator('.chat-steps li b,.chat-recent b,.agent-capsule-activity b').count(),0);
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
...[1280,390,320].map(width=>[width+' px sidebar keeps the full answer time before a long app name',async page=>{
 await page.clock.setFixedTime(new Date('2026-12-28T06:00:00Z'));
 const ended_at=await page.evaluate(()=>new Date(2025,11,26,14,32).getTime());
 api.tasks=[record(1,'查看天气',{ended_at,target:{app:'browser',name:'Chrome'.repeat(40)}})];
 await openHistory(page);
 await page.locator('.ai-talks li button:first-child').click();
 const stamp=page.locator('.chat-time time');
 for(const lang of ['zh','en']){
  await page.evaluate(lang=>fixture.setLang(lang),lang);
  assert.equal(await stamp.textContent(),lang==='zh'?'2025年12月26日 14:32':'Dec 26, 2025, 14:32');
  assert(await stamp.evaluate(el=>{
   const line=el.parentElement.getBoundingClientRect(),range=document.createRange();
   range.selectNodeContents(el);
   const text=range.getBoundingClientRect();
   return text.width>0&&text.left>=line.left-1&&text.right<=line.right+1&&range.getClientRects().length===1
    &&[...document.querySelectorAll('.agent-sidebar,.chat-scroll,.chat-card,.chat-info')].every(n=>n.scrollWidth<=n.clientWidth+1);
  }));
 }
}]),
['320 px schedule created in chat, open the list and undo from history',async page=>{
 await page.clock.setFixedTime(new Date('2028-01-02T04:00:00Z'));
 const s={id:'chat',zone:'Asia/Shanghai',rule:{kind:'daily',time:'08:00',weekdays:[1,2,3,4,5,6,7]},
  text:'看新闻<img src=x>',next_run:Date.UTC(2028,0,3),undone:false};
 api.tasks=[record(8,'每天早上 8 点看新闻',{schedules:[s]})];
 await openHistory(page);
 await page.locator('.ai-talks li button:first-child').click();
 const row=page.locator('.chat-created');
 await assertText(page,'.chat-created','已建定时任务：每天 08:00 · 看新闻<img src=x>（下次：明天 08:00）');
 assert.equal(await row.locator('img').count(),0);
 await page.evaluate(()=>fixture.setLang('en'));
 await assertText(page,'.chat-created','Scheduled: Every day 08:00 · 看新闻<img src=x> (next run: Tomorrow 08:00)');
 assert(await row.evaluate(el=>el.scrollWidth<=el.clientWidth+1&&el.parentNode.getAttribute('role')==='log'));
 const link=row.getByRole('link',{name:'View'});
 assert.equal(await link.getAttribute('href'),'/ai#schedules/chat');
 assert.equal(await link.getAttribute('target'),'_blank');
 assert.match(await link.getAttribute('rel'),/noopener/);
 await page.route('**/api/agent/tasks/8/schedules/chat/undo',route=>{
  assert.equal(route.request().method(),'POST');
  s.undone=true;
  return route.fulfill({json:{ok:true}});
 });
 await row.getByRole('button',{name:'Undo'}).press('Enter');
 await assertText(page,'.chat-created','Schedule undone');
 await page.reload();
 await page.waitForFunction(()=>window.fixture?.client.state().connected);
 await openHistory(page);
 await page.locator('.ai-talks li button:first-child').click();
 await assertText(page,'.chat-created','已撤销定时任务');
 assert.equal(await row.locator('button,a').count(),0);
}],
['390 px application memories in history, undo by keyboard and reload',async page=>{
 const memories=memoryEntries();
 api.tasks=[record(8,'查一下',{memories})];
 await openHistory(page);
 await page.locator('.ai-talks li button:first-child').click();
 await checkMemoryLines(page,false);
 await page.evaluate(()=>fixture.setLang('en'));
 await checkMemoryLines(page,true);
 await checkUndo(page,8,memories,true);
 await page.reload();
 await page.waitForFunction(()=>window.fixture?.client.state().connected);
 await openHistory(page);
 await page.locator('.ai-talks li button:first-child').click();
 await assertText(page,'.chat-memory','已撤销：土豆姐');
 assert.equal(await page.locator('.chat-undo').count(),1);
}],
['320 px memory offer in history, retry, keyboard and reload',async page=>{
 const offer=memoryOffer(),memories=[];
 offer.value='<img src=x>'+ 'A'.repeat(150);
 api.tasks=[record(8,'查一下何同学',{memory_offer:offer,memories})];
 await openHistory(page);
 await page.locator('.ai-talks li button:first-child').click();
 await checkOffer(page,offer,false);
 await page.evaluate(()=>fixture.setLang('en'));
 await checkOffer(page,offer,true);
 await saveOffer(page,8,offer,memories,true);
 await page.reload();
 await page.waitForFunction(()=>window.fixture?.client.state().connected);
 await openHistory(page);
 await page.locator('.ai-talks li button:first-child').click();
 await assertText(page,'.chat-memory','已记住：何同学');
 assert.equal(await page.locator('.chat-save,.chat-memory img').count(),0);
 assert.equal(await page.locator('.chat-undo').count(),1);
}],
['conversations show state and time, shared details, scroll position and local Escape',async page=>{
 api.tasks=historyRows();
 const unsafe=api.tasks.at(-1);
 unsafe.request='<img src=x onerror=alert(1)>'.repeat(6);
 unsafe.steps[2].text='click "<b>确认</b>"';
 await openHistory(page);
 const rows=page.locator('.ai-talks li button:first-child'),list=page.locator('.ai-talks');
 await rows.first().waitFor();
 assert.equal(await rows.count(),8);
 assert(await page.locator('.chat-compose').isHidden());
 assert(await page.evaluate(()=>document.activeElement.matches('.agent-back')));
 assert.match(await rows.first().textContent(),/已完成.*\d+:\d+/);
 assert.match(await rows.nth(1).textContent(),/已停止.*\d+:\d+/);
 await page.keyboard.press('Tab');
 assert(await page.evaluate(()=>document.activeElement.matches('.agent-clear')));
 await page.keyboard.press('Tab');await page.keyboard.press('Enter');
 await assertText(page,'.chat-answer',api.tasks[0].summary);
 await page.locator('.chat-details summary').click();
 await assertText(page,'.chat-details','Token：输入 3518 · 缓存 1500 · 输出 196');
 await assertText(page,'.chat-time','6 步 · 1 分 31 秒 · 编辑器');
 await page.locator('.chat-steps summary').click();
 await assertText(page,'.chat-steps li','启动 编辑器');
 await page.setViewportSize({width:420,height:740});
 await page.locator('.agent-list').click();
 await list.evaluate(node=>{node.scrollTop=node.scrollHeight});
 const scroll=await list.evaluate(node=>node.scrollTop);
 assert(scroll>0);
 await rows.last().click();
 await assertText(page,'.chat-said',unsafe.request);
 await page.locator('.chat-steps summary').click();
 await assertText(page,'.chat-steps li','点击 <b>确认</b>');
 assert.equal(await page.locator('.chat-task img,.chat-task b,.ai-talks img').count(),0);
 await page.locator('.agent-list').click();
 assert.equal(await list.evaluate(node=>node.scrollTop),scroll);
 await page.evaluate(()=>{fixture.remote.length=0});
 for(const selector of ['.agent-list','#overlayInput']){
  await page.keyboard.down('Escape');await page.keyboard.down('Escape');await page.keyboard.up('Escape');
  assert.equal(await page.evaluate(selector=>document.activeElement.matches(selector),selector),true,selector);
 }
 assert.deepEqual(await page.evaluate(()=>fixture.remote.filter(m=>/^k[du],/.test(m))),[]);
 assert.deepEqual(api.history.filter(line=>line.match(/conversations\//)),['GET /api/agent/conversations/8','GET /api/agent/conversations/1']);
}],
['conversations refresh on completion, confirm deletion and disarm clear on blur or pointer leave',async page=>{
 const shown=record(9,'当前任务');
 api.tasks=historyRows().slice(0,3);
 await moveTask(page,null,10,{id:9,conversation:9,request:shown.request});
 await page.locator('.agent-capsule-main').click();
 await page.locator('.chat-input').fill('下一项任务');
 await page.locator('.agent-list').click();
 const rows=page.locator('.ai-talks li'),del=page.locator('.ai-delete'),action=page.locator('.agent-clear');
 await assertText(page,'.ai-talks li:first-child','进行中');
 page.once('dialog',dialog=>dialog.accept());
 await del.first().click();
 await assertText(page,'.agent-sidebar > .chat-error','请先停止任务');
 push({type:'task',task:shown,target:shown.target});
 await assertText(page,'.ai-talks li:first-child','已完成');
 page.once('dialog',dialog=>dialog.dismiss());
 await del.nth(1).click();
 assert.equal(await rows.count(),4);
 page.once('dialog',dialog=>dialog.accept());
 await del.nth(1).click();
 await rows.nth(3).waitFor({state:'detached'});
 assert.equal(await rows.count(),3);
 await action.click();await assertText(page,'.agent-clear','确认清空');
 assert.equal(api.tasks.length,2);
 await page.mouse.move(600,200);
 assert.equal(await action.textContent(),'清空');
 await action.focus();await page.keyboard.press('Enter');await page.keyboard.press('Tab');
 assert.equal(await action.textContent(),'清空');
 await action.click();await action.click();
 await page.locator('.agent-list[aria-pressed=false]').waitFor();
 await assertText(page,'.chat-target','在 Chrome 中操作');
 assert.equal(await page.locator('.chat-input').inputValue(),'下一项任务');
 assert(await page.locator('.chat-compose .chat-error').isHidden());
 await page.locator('.agent-list').click();
 await assertText(page,'.agent-sidebar nav [role=status]','还没有对话');
 assert(await page.locator('.agent-capsule').isHidden());
 assert.deepEqual(api.history.filter(line=>line.startsWith('DELETE')),['DELETE /api/agent/conversations/9','DELETE /api/agent/conversations/8','DELETE /api/agent/tasks']);
}],
['conversations handle errors, retry, late answers and an already deleted row',async page=>{
 api.tasks=historyRows().slice(0,2);
 await openSidebar(page);
 await page.locator('.ai-talks li').first().waitFor({state:'attached'});
 await page.route('**/api/agent/conversations',route=>route.fulfill({status:500}),{times:1});
 await page.locator('.agent-list').click();
 await assertText(page,'.agent-sidebar nav [role=status]','无法加载对话列表');
 await page.locator('.agent-sidebar nav [role=status] button').click();
 const rows=page.locator('.ai-talks li button:first-child');
 await rows.first().waitFor();
 await page.evaluate(()=>{
  const fetch=window.fetch;
  window.fetch=(url,init)=>{
   if(!url.endsWith('/8'))return fetch(url,init);
   window.fetch=fetch;
   return new Promise(resolve=>{fixture.late=data=>resolve(Response.json({tasks:[data]}))});
  };
 });
 await rows.first().click();
 await page.locator('.agent-list').click();
 await rows.last().click();await assertText(page,'.chat-said',api.tasks[1].request);
 await page.evaluate(data=>fixture.late(data),api.tasks[0]);
 assert.equal(await page.locator('.chat-said').textContent(),api.tasks[1].request);
 api.tasks=[record(10,'重新打开时获取列表')];
 await page.locator('.agent-list').click();
 await assertText(page,'.ai-talks li',api.tasks[0].request);
 api.tasks=[];
 page.once('dialog',dialog=>dialog.accept());
 await page.locator('.ai-delete').first().click();
 await assertText(page,'.agent-sidebar nav [role=status]','还没有对话');
}],
['conversations fit a 320 px touch screen above the keyboard',async page=>{
 api.tasks=historyRows();
 api.tasks[1].request='查看下载目录中的最新文件，按日期归档到对应的项目目录中，再生成一份文件清单。';
 api.tasks[1].steps[1].result={rejected:'X'.repeat(150)};
 await openHistory(page);
 await page.locator('.ai-talks li').first().waitFor();
 const layout=async()=>page.evaluate(()=>{
  const body=document.querySelector('.agent-sidebar');
  return [...body.querySelectorAll('button,summary')].filter(n=>n.getClientRects().length).every(n=>n.getBoundingClientRect().height>=44&&n.getBoundingClientRect().width>=44)
   &&[body,...body.querySelectorAll('.ai-talks,.chat-scroll,.chat-steps')].every(n=>n.scrollWidth<=n.clientWidth)
   &&body.getBoundingClientRect().top>=0&&body.getBoundingClientRect().right<=innerWidth;
 });
 assert(await layout());
 assert(await page.locator('.ai-talks b').nth(1).evaluate(n=>n.offsetHeight<=2*parseFloat(getComputedStyle(n).lineHeight)+1));
 await keyboard(page,360);
 assert(await layout());
 const box=await page.locator('.agent-sidebar').boundingBox();
 assert(box.y+box.height<=360);
 await page.locator('.ai-talks b').nth(1).tap();
 await page.locator('.chat-steps summary').tap();
 await assertText(page,'.chat-steps li','XXXX');
 assert(await layout());
 await page.locator('.agent-list').tap();await page.locator('.agent-back').tap();
 assert(await page.evaluate(()=>document.activeElement.matches('.agent-list')));
}],
['capsule and sidebar share the last action and model timer across language changes',async page=>{
 await page.clock.install({time:new Date('2026-01-01T00:00:00Z')});
 await page.clock.pauseAt(new Date('2026-01-01T00:01:00Z'));
 const capsule=page.locator('.agent-capsule-main');
 const check=async text=>{
  assert.equal(await page.locator('.agent-capsule-activity').textContent(),text);
  assert.equal(await capsule.getAttribute('aria-label'),'Chrome · '+text);
 };
 const round={number:2,kind:'round',text:'round without an input command',result:'completed'};
 const step={number:1,kind:'click',text:'click 10 20 "提交"',result:'ok'};
 await moveTask(page,null,1,{steps:[round]});
 await check('正在看画面，准备下一步');
 const live=await page.locator('.agent-live').textContent();
 await moveTask(page,null,2,{steps:[step,round]});
 await check('点击 提交');
 await page.clock.fastForward(9000);
 await check('点击 提交');
 await moveTask(page,null,3,{steps:[step,round],activity:{kind:'command',label:'key ctrl+w'}});
 await check('按 Ctrl+W');
 const failed=[step,round,{number:3,kind:'key',text:'key ctrl+w',result:{rejected:'not done: This window has no extra tabs.'}}];
 await moveTask(page,null,4,{steps:failed});
 await check('按 Ctrl+W · 没有执行');
 await page.evaluate(()=>fixture.setLang('en'));
 await check('Press Ctrl+W · Not done');
 await page.clock.fastForward(9999);
 await check('Press Ctrl+W · Not done');
 await page.clock.fastForward(1);
 await check('No reply from the model yet, waited 10 s');
 await capsule.evaluate(el=>el.click());
 await assertText(page,'.chat-activity','No reply from the model yet, waited 10 s');
 await page.clock.fastForward(1000);
 await assertText(page,'.chat-activity','No reply from the model yet, waited 11 s');
 await page.locator('.agent-sidebar .agent-close').evaluate(el=>el.click());
 await page.clock.fastForward(1000);
 await check('No reply from the model yet, waited 12 s');
 await moveTask(page,'shared',5,{steps:failed});
 await assertText(page,'.agent-capsule-action','View');
 await assertText(page,'.agent-capsule-activity','No reply from the model yet, waited 12 s');
 for(const width of [390,320]){
  await page.setViewportSize({width,height:844});
  assert(await page.locator('.agent-capsule-activity').evaluate(el=>el.scrollHeight<=el.clientHeight));
 }
 await moveTask(page,null,6,{steps:failed});
 await page.evaluate(()=>fixture.setLang('zh'));
 await check('模型还没有回复，已等 12 秒');
 assert.equal(await page.locator('.agent-live').textContent(),live);
 await moveTask(page,null,7,{id:'task-2',steps:failed});
 await check('按 Ctrl+W · 没有执行');
 await page.clock.fastForward(61000);
 await check('模型还没有回复，已等 1 分 1 秒');
 await moveTask(page,null,8,{id:'task-2',steps:failed,state:'paused',reason:'user'});
 await check('已手动暂停');
}],
...[1280,390,320].map(width=>[width+' px model errors in the capsule and sidebar',async page=>{
 const capsule=page.locator('.agent-capsule'),open=capsule.locator('.agent-open-settings');
 let revision=20;
 for(const en of [false,true]){
  await page.evaluate(en=>fixture.setLang(en?'en':'zh'),en);
  const errors=errorCases(en),label=width+'-'+(en?'en':'zh');
  const request=en?'Summarize this page':'总结当前打开的页面';
  for(const {kind,text,settings,view} of errors){
   await moveTask(page,'shared',++revision,{request,...view});
   assert.equal(await capsule.locator('.agent-capsule-activity').textContent(),text);
   assert((await page.locator('.agent-live').textContent()).includes(text));
   assert.equal(await open.isVisible(),settings);
   if(!kind)continue;
   assert(!(await capsule.textContent()).includes(view.detail));
   assert(await capsule.evaluate((el,touch)=>{
    const activity=el.querySelector('.agent-capsule-activity');
    return el.scrollWidth<=el.clientWidth&&el.getBoundingClientRect().right<=innerWidth
     &&activity.scrollWidth<=activity.clientWidth+1&&activity.scrollHeight<=activity.clientHeight+1
     &&[...el.querySelectorAll('button:not([hidden])')].every(b=>b.offsetWidth>=44&&b.offsetHeight>=(touch?44:32));
   },width<900),label+' '+kind);
   if(kind==='auth'||kind==='timeout')await shot(page,'capsule-'+kind+'-'+label);
   if(kind==='auth'){
    assert.equal(await open.textContent(),en?'Open settings':'打开设置');
    assert.equal(await open.evaluate(el=>el.previousElementSibling.textContent),en?'Resume':'继续');
    await open.click();
    assert(await capsule.isVisible());
   }
  }
  await capsule.locator('.agent-capsule-main').click();
  for(const entry of errors){
   await moveTask(page,'shared',++revision,{request,...entry.view});
   await checkErrorCard(page,entry);
   assert(await page.locator('.chat-card').evaluate(el=>el.scrollWidth<=el.clientWidth));
   if(entry.kind==='auth'||entry.kind==='timeout')await shot(page,'card-'+entry.kind+'-'+label);
   if(entry.kind==='auth')await page.locator('.chat-actions .chat-open-settings').click();
  }
  await page.locator('.agent-sidebar .agent-close').click();
 }
 assert.equal(await page.evaluate(()=>fixture.settings),4);
 assert.equal(messages.length,0);
 await moveTask(page,null,++revision,errorCases(true)[0].view);
 api.resumeError='agent_not_configured';
 await capsule.getByRole('button',{name:'Resume',exact:true}).click();
 await assertText(page,'.chat-compose .chat-error','No model is configured');
 api.resumeError='agent_engine_invalid';
 await page.locator('.chat-actions .chat-pause').click();
 await assertText(page,'.chat-compose .chat-error','The model configuration is invalid');
 api.resumeError=null;
 await page.locator('.chat-actions .chat-pause').click();
 await page.locator('.chat-task[data-state=running]').waitFor();
 assert(await page.locator('.chat-service-message').isHidden());
 assert(await page.locator('.chat-actions .chat-open-settings').isHidden());
 assert(await page.locator('.chat-compose .chat-error').isHidden());
}]),
...[1280,390,320].map(width=>[width+' px questions in the folded capsule',async page=>{
 await page.setViewportSize({width,height:600});
 const capsule=page.locator('.agent-capsule'),text=capsule.locator('.agent-capsule-activity');
 const confirm=capsule.locator('.agent-screen-done');
 let revision=10;
 const ask=async question=>{
  await moveTask(page,'shared',++revision,{state:'paused',reason:'question',question});
  assert.equal(await text.textContent(),question);
  assert((await page.locator('.agent-live').textContent()).includes(question));
 };
 const layout=async full=>{
  assert.deepEqual(await capsule.locator('.agent-capsule-action:visible').allTextContents(),
   ['回答',...(full?['已在屏幕上处理好，继续']:[]),'查看','停止']);
  assert(await capsule.evaluate((el,width)=>{
   const main=el.querySelector('.agent-capsule-main').getBoundingClientRect();
   const buttons=[...el.querySelectorAll('.agent-capsule-action')].filter(b=>!b.hidden).map(b=>b.getBoundingClientRect());
   return el.scrollWidth<=el.clientWidth&&el.getBoundingClientRect().right<=innerWidth&&el.offsetHeight<=240
    &&buttons.every(b=>b.top>=main.bottom&&b.width>=44&&(width>390||b.height>=44&&main.height>=44))
    &&new Set(buttons.map(b=>b.y)).size<=(width===1280?1:2);
  },width));
 };
 for(const q of ['要订哪一天的票？','请在屏幕上登录小红书，登录后告诉我。']){
  await ask(q);
  await layout(true);
 }
 await shot(page,'capsule-question-'+width);
 if(width===1280){
  await ask('订'.repeat(66));
  await confirm.waitFor();
  await page.setViewportSize({width:320,height:600});
  await confirm.waitFor({state:'hidden'});
  await page.setViewportSize({width,height:600});
  await confirm.waitFor();
 }
 for(const long of ['X'.repeat(300),'问'.repeat(300)]){
  await ask(long);
  assert(await text.evaluate(el=>el.scrollHeight>el.clientHeight&&el.clientHeight<=3*parseFloat(getComputedStyle(el).lineHeight)+1));
  await layout(false);
  await capsule.locator(long[0]==='X'?'.agent-capsule-main':'.agent-respond').click();
  assert.equal(await page.locator('.chat-question .chat-text').textContent(),long);
  assert(await page.locator('.chat-question').evaluate(el=>{
   const box=el.closest('.chat-scroll').getBoundingClientRect(),top=el.getBoundingClientRect().top;
   return top>=box.top-1&&top<box.bottom;
  }));
  assert(await page.locator('.chat-input').evaluate(el=>el===document.activeElement));
  await page.locator('.chat-input').fill('草稿');
  await page.locator('.agent-sidebar .agent-close').click();
 }
 await ask('<b>完成了吗？</b>');
 assert.equal(await text.locator('b').count(),0);
 await layout(true);
 assert(await confirm.evaluate(el=>{el.click();el.click();return el.disabled}));
 await page.waitForFunction(()=>fixture.client.state().task.state==='running');
 assert.deepEqual(messages.map(m=>[m.type,m.text]),[['say','我已在屏幕上处理好，请继续。']]);
 await capsule.locator('.agent-capsule-main').click();
 await assertText(page,'.chat-additions','我已在屏幕上处理好，请继续。');
 assert.equal(await page.locator('.chat-input').inputValue(),'草稿');
}]),
['320 px click permission in the capsule and sidebar',async page=>{
 await page.setViewportSize({width:320,height:600});
 const paused={state:'paused',reason:'question',assistant:{id:'a',name:'Claude'},permission_click:'提交订单',
  question:'Claude 想点击「提交订单」。可以吗？'};
 await moveTask(page,'shared',10,paused);
 const capsule=page.locator('.agent-capsule');
 await assertText(page,'.agent-capsule-activity',paused.question);
 assert.deepEqual(await capsule.locator('.agent-capsule-action:visible').allTextContents(),['可以','不要','回答','查看','停止']);
 assert(await capsule.evaluate(el=>el.scrollWidth<=el.clientWidth&&el.getBoundingClientRect().right<=innerWidth));
 await capsule.getByRole('button',{name:'不要'}).press('Enter');
 await page.waitForFunction(()=>fixture.client.state().task.state==='running');
 await moveTask(page,'shared',11,{...paused,reason:'restarted'});
 await capsule.locator('.agent-respond').click();
 await page.evaluate(()=>fixture.setLang('en'));
 await assertText(page,'.chat-question','Claude wants to click “提交订单”. Is that OK?');
 await page.locator('.chat-question').getByRole('button',{name:'Yes'}).press('Space');
 await page.waitForFunction(()=>fixture.client.state().task.state==='running');
 assert.deepEqual(messages.map(m=>[m.type,m.text]),[['say','不要'],['say','Yes']]);
}],
['320 px choices wait behind the answer button and open in the sidebar',async page=>{
 await page.setViewportSize({width:320,height:600});
 await moveTask(page,'shared',10,{state:'paused',reason:'question',question:'哪份？',choices:['五月','六月']});
 const capsule=page.locator('.agent-capsule');
 await assertText(page,'.agent-capsule-activity','哪份？');
 assert.deepEqual(await capsule.locator('.agent-capsule-action:visible').allTextContents(),['回答','查看','停止']);
 assert.match(await page.locator('.agent-live').textContent(),/哪份？ 五月 \(推荐\) \/ 六月/);
 await capsule.locator('.agent-respond').click();
 const choices=page.locator('.chat-choices button');
 assert.deepEqual(await choices.allTextContents(),['五月 推荐','六月']);
 assert(await choices.evaluateAll(all=>all.every(el=>el.getBoundingClientRect().height>=44&&el.getBoundingClientRect().right<=innerWidth)));
 await choices.first().click();
 await page.waitForFunction(()=>fixture.client.state().task.state==='running');
 assert.deepEqual(messages.map(m=>[m.type,m.text]),[['say','五月']]);
}],
['a question leaves focus in the application and an answer from the capsule enables following',async page=>{
 await page.evaluate(()=>fixture.streams.activate('shared'));
 await activeFrame(page,'shared');
 await page.locator('.app-stream.active iframe').click({position:{x:200,y:200}});
 await moveTask(page,'shared',10,{state:'paused',reason:'question',question:'请在屏幕上登录小红书，登录后告诉我。'});
 assert(await page.evaluate(()=>document.activeElement.tagName==='IFRAME'));
 await page.evaluate(()=>fixture.setLang('en'));
 await page.getByRole('button',{name:'Done on the screen, go on'}).click();
 assert.equal((await waitMessage('say')).text,'I have done it on the screen. Please go on.');
 await page.waitForFunction(()=>fixture.client.state().task.state==='running');
 await page.evaluate(()=>fixture.addApp('editor'));
 await moveTask(page,'editor',11);
 await activeFrame(page,'editor');
 await openSidebar(page);
 await page.locator('.chat-input').fill('draft');
 await moveTask(page,'editor',12,{state:'paused',reason:'question',question:'要订哪一天的票？'});
 assert(await page.locator('.chat-input').evaluate(el=>el===document.activeElement));
 await page.locator('.app-stream.active iframe').click({position:{x:200,y:200}});
 await moveTask(page,'editor',13,{state:'paused',reason:'question',question:'请在屏幕上登录小红书，登录后告诉我。'});
 assert(await page.evaluate(()=>document.activeElement.tagName==='IFRAME'));
}],
['390 px long actions fit the capsule and the sheet with open steps',async page=>{
 await page.emulateMedia({reducedMotion:'reduce'});
 const long='X'.repeat(300);
 const steps=[{number:1,kind:'scroll',text:`scroll 20 30 up 0.5 "${long}"`,result:'ok'}];
 await moveTask(page,null,1,{steps});
 await assertText(page,'.agent-capsule-activity','向上滚动 '+long);
 const fits=()=>page.evaluate(()=>[...document.querySelectorAll('.agent-panel,.agent-capsule,.agent-sidebar,.chat-scroll,.chat-card,.chat-recent,.chat-steps')]
  .every(n=>n.scrollWidth<=n.clientWidth&&n.getBoundingClientRect().right<=innerWidth));
 assert(await fits());
 await page.locator('.agent-capsule-main').tap();
 await assertText(page,'.chat-recent li','向上滚动 '+long);
 await page.locator('.chat-steps summary').tap();
 await assertText(page,'.chat-steps li','向上滚动 '+long);
 assert(await fits());
}],
...['zh','en'].map(lang=>['browser sites in the capsule, steps and sidebar '+lang,async page=>{
 const en=lang==='en';
 await page.evaluate(lang=>fixture.setLang(lang),lang);
 const open=en?'Open boc.cn':'打开 boc.cn';
 const request=en?'Check today’s exchange rate.':'查一下今天的外汇牌价';
 let revision=0;
 const update=over=>moveTask(page,null,++revision,{request,...over});
 const key=(number,name,result='ok')=>({number,kind:'key',text:'key '+name,result});
 const type={number:2,kind:'type',text:'type 19 characters',site:'boc.cn',result:'ok'};
 const capsule=page.locator('.agent-capsule-activity');
 const opened={number:1,kind:'open',text:'open',site:'boc.cn',result:'ok'};
 await update({steps:[],activity:{kind:'command',label:'open',site:opened.site}});
 assert.equal(await capsule.textContent(),open);
 await update({steps:[opened]});
 assert.equal(await capsule.textContent(),open);
 await update({steps:[key(1,'ctrl+l')],activity:{kind:'command',label:type.text,site:type.site}});
 assert.equal(await capsule.textContent(),open);
 const steps=[key(1,'ctrl+l'),type,key(3,'enter')];
 await update({steps});
 assert.equal(await capsule.textContent(),open);
 await update({steps:[...steps,key(4,'ctrl+l','stale')]});
 assert.match(await capsule.textContent(),/Ctrl\+L · /);
 await update({steps:[...steps.slice(0,2),key(3,'enter','stale')]});
 assert.match(await capsule.textContent(),/Enter · /);
 await update({steps});
 await page.locator('.agent-capsule-main').click();
 const rows=page.locator('.chat-recent li');
 const labels=()=>rows.evaluateAll(items=>items.map(r=>r.title));
 const positions=()=>page.locator('.chat-actions button:visible').evaluateAll(buttons=>buttons.map(b=>b.getBoundingClientRect().y));
 const baseline=await positions();
 for(const shortcut of ['ctrl+l','alt+d','f6']){
  await update({steps:[key(1,shortcut)],activity:{kind:'command',label:type.text,site:type.site}});
  assert.deepEqual(await labels(),[open]);
  assert(await rows.locator('.chat-pending').isVisible());
  await update({steps:[key(1,shortcut),type,key(3,'enter')]});
  assert.deepEqual(await labels(),[open]);
 }
 await update({steps:[key(1,'ctrl+l','stale'),type,key(3,'enter','stale')]});
 assert.equal(await rows.locator('.chat-bad').count(),2);
 assert.equal((await labels())[1],open);
 await update({steps:[key(1,'ctrl+l'),{...type,site:undefined},key(3,'enter')]});
 assert.deepEqual(await labels(),en?['Press Ctrl+L','Type 19 characters']:['按 Ctrl+L','输入 19 个字符']);
 const title='中国银行外汇牌价 · 人民币汇率查询及历史数据 · 外汇市场行情与每日汇率公告';
 await update({steps,page:title});
 const heading=page.locator('.chat-state');
 assert.equal(await heading.getAttribute('title'),(en?'Working in Chrome':'正在操作 Chrome')+' · '+title);
 assert(await heading.evaluate(el=>el.scrollWidth>el.clientWidth&&el.clientHeight<=parseFloat(getComputedStyle(el).lineHeight)+1
  &&getComputedStyle(el).textOverflow==='ellipsis'));
 assert.deepEqual(await positions(),baseline);
 const capture=async state=>{
  assert(await page.evaluate(()=>[...document.querySelectorAll('.agent-sidebar,.chat-scroll,.chat-card,.chat-pages')]
   .every(el=>el.scrollWidth<=el.clientWidth+1)));
  if(page.context().browser().browserType().name()==='chromium'){
   const dir=path.join(shots,'../ai-page');
   mkdirSync(dir,{recursive:true});
   await page.locator('.agent-sidebar').screenshot({path:path.join(dir,'pages-sidebar-'+state+'-'+lang+'.png'),scale:'css'});
  }
 };
 await capture('running');
 await page.locator('.chat-steps summary').click();
 const all=page.locator('.chat-steps li');
 await all.last().waitFor();
 assert.deepEqual(await all.evaluateAll(items=>items.map(r=>r.value)),[1,2,3]);
 assert.deepEqual(await all.allTextContents(),en?['Press Ctrl+L',open,'Press Enter']:['按 Ctrl+L',open,'按 Enter']);
 await update({steps:[opened]});
 assert.deepEqual(await labels(),[open]);
 assert.deepEqual(await all.allTextContents(),[open]);
 await page.locator('.chat-steps summary').click();
 const answer={steps,summary:en?'The bank lists separate rates for cash and transfers.':'中国银行分别列出了现汇和现钞的买入价。',pages:['中国银行全球门户网站',title]};
 await update({...answer,tidying:true});
 const list=page.locator('.chat-pages');
 assert.deepEqual(await list.locator('li').allTextContents(),answer.pages);
 const y=(await list.boundingBox()).y;
 await update({...answer,state:'done'});
 assert(Math.abs((await list.boundingBox()).y-y)<=8);
 await capture('answer');
}]),
['steps give directions, shortcuts and failure reasons in both languages',async page=>{
 const steps=[
  ['round','round without an input command','completed','看了画面，没有操作','Looked at the screen, no action'],
  ['scroll','scroll 10 20 down 1','ok','向下滚动','Scroll down'],
  ['scroll','scroll 10 20 up 0.5 "列表"','ok','向上滚动 列表','Scroll up 列表'],
  ['scroll','scroll 10 20 left 0.5','ok','向左滚动','Scroll left'],
  ['scroll','scroll 10 20 right 1','ok','向右滚动','Scroll right'],
  ['readall','readall 2','ok','读取整页文字','Read full page text'],
  ['skill','skill "send-mail"','ok','查看技能 “send-mail”','Read skill “send-mail”'],
  ['key','key ctrl+w','ok','按 Ctrl+W','Press Ctrl+W'],
  ['key','key ctrl+shift+-','ok','按 Ctrl+Shift+-','Press Ctrl+Shift+-'],
  ['key','key -','ok','按 -','Press -'],
  ['click','click 20 30 "提交"','stale','点击 提交 · 没有执行，画面刚变了','Click 提交 · Not done, the screen had just changed'],
  ['switch','switch "Mail"',{rejected:'not switched: nothing was done since the last visit; the notes already hold the value.'},
   '切换到 Mail · 没有执行','Switch to Mail · Not done'],
  ['close','close "Mail"',{rejected:'not closed: the user asked to open it.'},'关闭 Mail · 没有执行','Close Mail · Not done'],
  ['key','key ctrl+w',{rejected:'not done: This window has no extra tabs.'},'按 Ctrl+W · 没有执行','Press Ctrl+W · Not done'],
  ['start','start "Mail"',{rejected:'Unknown application. Use apps to list local apps.'},
   '启动 Mail · 没有执行：找不到这个应用','Start Mail · Not done: Unknown application'],
  ['switch','switch "Mail"',{rejected:'Application is not running. Use start to launch it.'},
   '切换到 Mail · 没有执行：应用未运行','Switch to Mail · Not done: The application is not running'],
  ['close','close "Mail"',{rejected:'Cannot close the current application. Use switch first.'},
   '关闭 Mail · 没有执行：无法关闭当前应用','Close Mail · Not done: Cannot close the current application'],
  ['key','key alt+f4',{rejected:'<b>Unknown</b>'},'按 Alt+F4 · 没有执行：<b>Unknown</b>','Press Alt+F4 · Not done: <b>Unknown</b>'],
 ];
 await moveTask(page,null,1,{steps:steps.map(([kind,text,result],i)=>({number:i+1,kind,text,result}))});
 await page.locator('.agent-capsule-main').click();
 for(const [lang,index] of [['zh',3],['en',4]]){
  await page.evaluate(lang=>fixture.setLang(lang),lang);
  await page.locator('.chat-steps summary').click();
  await page.locator('.chat-steps li').last().waitFor();
  assert.deepEqual(await page.locator('.chat-steps li').allTextContents(),steps.map(row=>row[index]));
  assert.equal(await page.locator('.chat-steps b,.chat-recent b').count(),0);
 }
}],
['application activity and restarted tasks use readable text and keep open questions',async page=>{
 await moveTask(page,null,9,{activity:{kind:'app',label:'close "文档"'}});
 await assertText(page,'.agent-capsule-activity','关闭 文档');
 await moveTask(page,null,10,{activity:{kind:'app',label:'switch "My Editor"'}});
 await assertText(page,'.agent-capsule-activity','切换到 My Editor');
 await moveTask(page,null,11,{activity:{kind:'app',label:'start "文档"'}});
 await assertText(page,'.agent-capsule-activity','启动 文档');
 await moveTask(page,null,12,{activity:{kind:'app',label:'apps'}});
 await assertText(page,'.agent-capsule-activity','查看应用列表');
 await moveTask(page,null,13,{activity:{kind:'something_new'}});
 await assertText(page,'.agent-capsule-activity','正在看画面，准备下一步');
 await moveTask(page,null,14,{state:'paused',reason:'something_new'});
 await assertText(page,'.agent-capsule-activity','任务已暂停');
 const paused={state:'paused',reason:'restarted',steps:[
  {number:1,kind:'switch',text:'switch "文档"',result:{rejected:'target_not_running'}},
  {number:2,kind:'start',text:'start "My Editor"',result:{rejected:'Unknown application.'}},
  {number:3,kind:'apps',text:'apps',result:'interrupted'},
  {number:4,kind:'close',text:'close "文档"',result:'ok'},
  {number:5,kind:'replacetab',text:'replacetab',result:'ok'},
 ]};
 await moveTask(page,null,15,paused);
 await page.locator('.agent-capsule-main').click();
 await page.locator('.chat-steps summary').click();
 await assertText(page,'.chat-activity','iVnc 重启过，点“继续”接着做');
 await assertText(page,'.chat-steps li','切换到 文档');
 await assertText(page,'.chat-steps li','关闭 文档');
 await assertText(page,'.chat-steps li','新建空标签页并关闭当前页');
 await assertText(page,'.chat-steps li span','应用未运行');
 await assertText(page,'.chat-steps li span','没有执行：找不到这个应用');
 await assertText(page,'.chat-steps li span','已中断');
 assert(await page.locator('.chat-question').isHidden());
 await moveTask(page,null,16,{...paused,question:'保存到哪儿？'});
 await assertText(page,'.chat-question','保存到哪儿？');
 await assertText(page,'.chat-state','等你回答');
 assert.match(await page.locator('.chat-input').getAttribute('placeholder'),/回答/);
 await page.evaluate(()=>fixture.setLang('en'));
 await assertText(page,'.chat-question','Your answer is needed');
 await page.locator('.chat-steps summary').click();
 await assertText(page,'.chat-steps li','Start My Editor');
 await assertText(page,'.chat-steps li','View the application list');
 await assertText(page,'.chat-steps li','Replace the tab with an empty tab');
 await page.locator('.chat-input').fill('Documents');await page.keyboard.press('Enter');
 assert.equal((await waitMessage('say')).text,'Documents');
}],
['a null task removes the capsule, cursor and errors but keeps the draft',async page=>{
 await moveTask(page,null,10);
 await page.locator('.agent-capsule-main').click();
 await page.locator('.chat-input').fill('保留草稿');
 push({type:'cursor',target:{desktop:true},x:.5,y:.5,kind:'click'});
 await page.locator('.agent-cursor-ring.click').waitFor();
 push({type:'task',task:null,target:null});
 await page.locator('.agent-capsule').waitFor({state:'hidden'});
 assert(await page.evaluate(()=>fixture.cursorState().hidden));
 await assertText(page,'.chat-target','在 Chrome 中操作');
 assert(await page.locator('.chat-task').isHidden());
 assert(await page.locator('.chat-compose .chat-error').isHidden());
 assert.equal(await page.locator('.chat-input').inputValue(),'保留草稿');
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
 assert(await page.locator('.chat-input').evaluate(node=>document.activeElement===node));
 await page.keyboard.type(' kept');
 assert.equal(await page.locator('.chat-input').inputValue(),'draft kept');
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
 await page.locator('.chat-input').fill('继续操作');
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
['sidebar starts a desktop task, stays open until Escape and reserves 380 px',async page=>{
 await page.locator('#agent-toggle').click();
 await assertText(page,'.chat-target','在 Chrome 中操作');
 const panel=page.locator('.agent-sidebar'), input=page.locator('.chat-input');
 assert(await input.evaluate(node=>node===document.activeElement));
 assert.equal((await panel.boundingBox()).width,380);
 await input.fill('打开设置 <img src=x>');
 await checkPanelKeys(page,false);
 const sent=await waitMessage('start');
 assert.deepEqual(sent.target,{desktop:true}); assert.equal(sent.text,'打开设置 <img src=x>');
 await page.locator('.agent-capsule').waitFor();
 assert(await panel.isHidden());
 assert.equal(await page.locator('.chat-input').inputValue(),'');
 await page.locator('.agent-capsule-main').click();
 await assertText(page,'.chat-said','打开设置 <img src=x>');
 assert.equal(await page.locator('.chat-said img').count(),0);
}],
['a task without an application has no desktop shortcut',async page=>{
 push({type:'task',task:task(),target:{none:true}});
 await assertText(page,'.agent-capsule-name','尚未选择应用');
 assert(await page.locator('.agent-capsule-action',{hasText:'查看'}).isHidden());
}],
['ended results continue their conversation until closed',async page=>{
 await page.locator('#agent-toggle').click();
 const start=async text=>{
  await page.locator('.chat-input').fill(text);
  await page.locator('.chat-input').press('Enter');
  await page.locator('.chat-task[data-state=running]').waitFor();
  await page.locator('.agent-sidebar .agent-close').click();
  await page.locator('.agent-capsule-action',{hasText:'停止'}).click();
  await page.locator('.agent-capsule .agent-close').waitFor();
 };
 await start('第一件事');
 await page.locator('.agent-capsule-main').click();
 await start('接着改');
 const starts=messages.filter(m=>m.type==='start');
 assert(!('conversation' in starts[0]));
 assert.equal(starts[1].conversation,1);
 await page.locator('.agent-capsule .agent-close').click();
 await page.locator('#agent-toggle').click();
 await page.locator('.chat-examples').waitFor();
 await start('新对话');
 assert(!('conversation' in messages.filter(m=>m.type==='start')[2]));
}],
['remote, CLI, stopped tabs and an empty desktop start from the application list',async page=>{
 await openSidebar(page);
 await page.evaluate(()=>fixture.streams.activate('remote'));
 await assertText(page,'.chat-target','从应用列表开始');
 await page.evaluate(()=>fixture.setLang('en'));
 await assertText(page,'.chat-target','Starting from the application list');
 await page.evaluate(()=>fixture.streams.activate(null));
 await assertText(page,'.chat-target','Working in Chrome');
 for(const kind of ['remote','cli','stopped','empty']){
  await page.evaluate(kind=>{
   if(kind==='remote')fixture.streams.activate('remote');
   else if(kind==='stopped'){
    fixture.streams.update([{id:'old',kind:'shared',name:'Old',status:'stopped'}]);
    fixture.streams.activate('old');
   }else{
    fixture.streams.activate(null);
    fixture.data.windows=kind==='empty'?[]:[{id:2,app_type:'cli',focused:true}];
   }
   fixture.render();
  },kind);
  await assertText(page,'.chat-target','Starting from the application list');
  await page.locator('.chat-input').fill(kind);
  await page.locator('.chat-send').click();
  await page.locator('.chat-task[data-state=running]').waitFor();
  const sent=messages.at(-1);
  assert.equal(sent.type,'start');assert(!('target' in sent));
  if(kind!=='remote')assert.equal(sent.from_list,true);
  await page.locator('.chat-task[data-state=running] .chat-stop').click();
  await page.locator('.chat-task[data-state=running]').waitFor({state:'detached'});
 }
}],
['question answers use say and a late task_ended keeps typed text',async page=>{
 await page.locator('#agent-toggle').click();
 await moveTask(page,null,4,{state:'paused',reason:'question',question:'继续吗？'});
 await page.locator('.chat-view').click();
 await assertText(page,'.chat-question','继续吗？');
 await page.locator('.chat-input').fill('补充说明');
 await page.locator('.chat-input').press('Enter');
 await waitMessage('say');
 assert.equal(await page.locator('.chat-input').inputValue(),'补充说明');
 await assertText(page,'.chat-compose .chat-error','任务已结束');
 assert(await page.locator('.agent-sidebar').isVisible());
}],
['snapshot restores a finished task with details and local close',async page=>{
 await page.locator('.agent-capsule').waitFor();
 await assertText(page,'.agent-capsule-name','Chrome');
 await page.locator('.agent-capsule-main').click();
 await assertText(page,'.chat-answer','安装完成');
 await page.locator('.chat-steps summary').click();
 await page.locator('.chat-details summary').click();
 await assertText(page,'.chat-details','Token：输入 12 · 缓存 3 · 输出 4');
 await assertText(page,'.chat-details','图片 0.0 s');
 await assertText(page,'.chat-steps li','点击 安装');
 assert.equal(await page.locator('.chat-task img').count(),0);
 await page.locator('.agent-sidebar .agent-close').click();
 await page.locator('.agent-capsule .agent-close').click();
 assert(!(await page.locator('.agent-sidebar').isVisible()));
 assert.equal(await page.evaluate(()=>document.activeElement?.id),'overlayInput');
}],
['IME Enter is not sent and reduced width follows narrow touch layout',async page=>{
 await page.locator('#agent-toggle').click();
 await page.locator('.chat-input').fill('中文');
 await page.locator('.chat-input').evaluate(node=>node.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',keyCode:229,bubbles:true,cancelable:true})));
 await page.locator('.chat-input').press('Shift+Enter');
 assert(!messages.some(m=>m.type==='start'));
 await page.setViewportSize({width:390,height:700});
 const box=await page.locator('.agent-sidebar[data-sheet]').boundingBox();
 assert.equal(box.width,390);assert(box.height<=490);
}],
['nothing reaches the application while typing or using the capsule',async page=>{
 const remote=()=>page.evaluate(()=>fixture.remote.filter(message=>!/^kr/.test(message)));
 // Control: the same keys do reach it when the panel is not involved.
 await page.mouse.click(600,300); await page.keyboard.press('a');
 assert((await remote()).some(message=>/^kd/.test(message)));
 await page.locator('#agent-toggle').hover(); await page.evaluate(()=>{fixture.remote.length=0});
 await page.locator('#agent-toggle').click();
 await page.keyboard.type('open it'); await page.keyboard.press('Shift+Enter'); await page.keyboard.press('Control+a'); await page.keyboard.press('ArrowRight');
 assert.equal(await page.locator('.chat-input').inputValue(),'open it\n');
 await page.keyboard.press('Enter'); await page.locator('.chat-task').waitFor();
 await page.locator('.agent-sidebar .agent-close').click();
 await page.locator('.agent-capsule').waitFor();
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
 await page.locator('#agent-toggle').click(); await assertText(page,'.chat-target','在 共享应用 中操作');
 await page.keyboard.type('ab');
 await page.evaluate(()=>{fixture.streams.activate('shared');fixture.streams.update([{id:'shared',name:'共享应用',kind:'shared',status:'running'}]);fixture.render()});
 await page.keyboard.type('cd'); assert.equal(await page.locator('.chat-input').inputValue(),'abcd'); assert.deepEqual(await keys(),['a','up:a']);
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
 await startDesktop(page);
 await page.locator('.agent-capsule-action',{hasText:'暂停'}).click(); await assertText(page,'.agent-capsule-activity','已手动暂停');
 await page.reload(); await assertText(page,'.agent-capsule-activity','已手动暂停');
 await page.locator('.agent-capsule-action',{hasText:'停止'}).click(); await page.locator('.agent-capsule .agent-close').click();
 await page.reload(); await page.waitForFunction(()=>window.fixture?.client.state().task);
 assert(!(await page.locator('.agent-sidebar').isVisible()));
}],
['task views do not move a scrolled step list and pauses are announced',async page=>{
 const steps=Array.from({length:60},(_,i)=>({number:i+1,kind:'click',text:'click "x"',result:'ok',time_offset:i}));
 const show=over=>push({type:'task',task:last=task({steps,...over}),target:{desktop:true}});
 show({}); await page.locator('.agent-capsule-main').click();
 await page.locator('.chat-steps summary').click();
 await page.locator('.chat-steps li').last().waitFor();
 const list=page.locator('.chat-scroll');
 await list.evaluate(node=>new Promise(resolve=>{
  node.addEventListener('scroll',()=>resolve(),{once:true});node.scrollTop=300;
 }));
 await page.waitForFunction(()=>document.querySelector('.chat-scroll').scrollTop===300);
 show({revision:2,elapsed_running:10}); await page.waitForFunction(()=>fixture.client.state().task.revision===2);
 assert.equal(await list.evaluate(node=>node.scrollTop),300);
 await page.locator('.agent-sidebar .agent-close').click();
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
 assert.equal(await page.evaluate(()=>fixture.settings),1); assert(!(await page.locator('.agent-sidebar').isVisible()));
}],
...['zh','en'].flatMap(lang=>[true,false].map(initial=>[`320 px sidebar examples follow the target and send the new ${initial?'list':'screen'} text ${lang}`,async page=>{
 await page.setViewportSize({width:320,height:568});
 const setTarget=present=>page.evaluate(present=>{
  fixture.data.windows=present?[{id:1,focused:true,managed_app_name:'Chrome'}]:[];
  fixture.render();
 },present);
 await setTarget(initial);
 await openSidebar(page);
 const group=page.locator('.chat-examples');
 const buttons=group.locator(':scope > button');
 const expected=(present,language=lang)=>sidebarExamples[language][present?'screen':'list'];
 for(const configured of [false,true]){
  push({type:'config',configured});
  const rows=configured?buttons:group.locator('.chat-example');
  await rows.first().waitFor();
  for(const language of [lang==='zh'?'en':'zh',lang]){
   await page.evaluate(value=>fixture.setLang(value),language);
   assert.deepEqual(await rows.allTextContents(),expected(initial,language));
  }
  const original=await group.evaluateHandle(el=>[...el.children]);
  if(configured)await rows.nth(1).focus();
  for(const present of [!initial,initial]){
   await setTarget(present);
   assert.deepEqual(await rows.allTextContents(),expected(present));
   assert(await group.evaluate((el,children)=>children.every((item,i)=>item===el.children[i]),original));
   if(configured)assert(await rows.nth(1).evaluate(el=>el===document.activeElement));
   assert.equal(await group.evaluate(el=>{
    const observer=new MutationObserver(()=>{});
    observer.observe(el,{subtree:true,childList:true,characterData:true,attributes:true});
    fixture.panel.refreshTarget();
    const changes=observer.takeRecords();
    observer.disconnect();
    return changes.length;
   }),0);
   assert(await rows.evaluateAll(items=>{
    const scroll=document.querySelector('.chat-scroll');
    const box=scroll.getBoundingClientRect(),heading=scroll.querySelector('h2').getBoundingClientRect();
    return scroll.scrollWidth<=scroll.clientWidth+1&&heading.height>0&&heading.top>=Math.max(0,box.top)
     &&items[0].getBoundingClientRect().bottom<=Math.min(innerHeight,box.bottom)
     &&items.every(el=>el.offsetHeight>=44&&el.scrollWidth<=el.clientWidth+1&&el.scrollHeight<=el.clientHeight+1);
   }));
  }
  await original.dispose();
 }
 await setTarget(!initial);
 await buttons.nth(1).tap();
 const sent=await waitMessage('start');
 assert.equal(sent.text,expected(!initial)[1]);
 assert.deepEqual(sent.target,initial?undefined:{desktop:true});
 assert.equal(messages.length,1);
}])),
...[1280,390,320].flatMap(width=>['zh','en'].map(lang=>[`${width} px sidebar first screen switches configuration both ways ${lang}`,async page=>{
 if(width===320)await page.setViewportSize({width,height:568});
 await page.evaluate(lang=>fixture.setLang(lang),lang);
 await openSidebar(page);
 await page.locator('.chat-examples[data-mode=configured]').waitFor();
 push({type:'config',configured:false});
 const action=page.locator('.chat-setup .chat-settings');
 await action.waitFor();
 assert.equal(await action.evaluate(el=>el.tagName),'BUTTON');
 assert.equal(await action.textContent(),lang==='en'?'Set up model':'配置模型');
 assert.equal(await page.locator('.chat-examples > button').count(),0);
 assert.equal(await page.locator('.chat-example').count(),3);
 const box=await action.boundingBox(),sidebar=await page.locator('.agent-sidebar').boundingBox();
 assert(box.height>=44&&box.y>=0&&box.y+box.height<=page.viewportSize().height);
 assert(box.x>=sidebar.x&&box.x+box.width<=sidebar.x+sidebar.width+1);
 assert(await page.evaluate(()=>document.querySelector('.chat-flow').scrollWidth<=document.querySelector('.chat-flow').clientWidth+1));
 const opened=await page.evaluate(()=>fixture.settings||0);
 await action.click();
 assert.equal(await page.evaluate(()=>fixture.settings),opened+1);
 push({type:'config',configured:true});
 await page.locator('.chat-examples[data-mode=configured] > button').first().waitFor();
 assert.equal(await page.locator('.chat-input').isVisible(),true);
 push({type:'config',configured:false});
 await page.locator('.chat-examples[data-mode=setup] .chat-settings').waitFor();
 assert.equal(await page.locator('.chat-input').isVisible(),false);
}])),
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
['settings recommendation fills only the model fields by keyboard without sending a request',async page=>{
 Object.assign(api.config,{base_url:'',model:'',key_set:false,configured:false,coordinates:'image_pixels'});
 await page.route('**/api/console/overview',route=>route.fulfill({json:{}}));
 await page.goto(new URL('/console.html#agent',page.url()).href);
 await page.locator('#section-agent.active #agent-recommend:enabled').waitFor();
 const button=page.getByRole('button',{name:'填入推荐设置'});
 await assertText(page,'#agent-recommendation','推荐：DeepSeek deepseek-flash，响应快。屏幕画面会发送给 DeepSeek。');
 assert.equal(await page.locator('#agent-base-url').inputValue(),'');
 assert.equal(await page.locator('#agent-model').inputValue(),'');
 assert(await page.locator('#agent-save').isDisabled());
 await shot(page,'settings-recommended-desktop');
 const requests=[];
 page.on('request',request=>requests.push(request.url()));
 await button.press('Enter');
 await assertText(page,'#agent-settings-message','有未保存的改动');
 assert.equal(await page.evaluate(()=>document.activeElement.id),'agent-key');
 assert(await button.isHidden());
 assert(await page.locator('#agent-recommendation').isVisible());
 for(const [field,expected] of Object.entries(recommended)){
  assert.equal(await page.locator('#agent-'+field.replace('_','-')).inputValue(),expected);
 }
 assert.deepEqual(requests,[]);
 await page.locator('#agent-save').click();
 await assertText(page,'#agent-settings-message','已保存。');
 assert.deepEqual(api.puts,[recommended]);
}],
['settings recommendation keeps the key check, a typed key and other edits',async page=>{
 Object.assign(api.config,{api:'responses',effort:'low',mode:'careful',max_side:960,max_steps:23,max_minutes:8,proxy:'http://proxy.example:8080'});
 await openSettings(page);
 const button=page.locator('#agent-recommend'),key=page.locator('#agent-key');
 await page.locator('#agent-base-url').fill(recommended.base_url);
 await button.click();
 assert.equal(await page.evaluate(()=>document.activeElement.id),'agent-key');
 assert.equal(await key.inputValue(),'');
 assert.deepEqual(api.puts,[]);
 api.refuse={code:'key_required'};
 await page.locator('#agent-save').click();
 await assertText(page,'#agent-settings-message','请重新填写 Key');
 const patch={base_url:recommended.base_url,model:recommended.model,effort:'none'};
 assert.deepEqual(api.puts,[patch]);
 await page.locator('.agent-settings-more summary').click();
 await page.locator('#agent-instructions').fill('保留这段说明');
 await page.locator('#agent-effort').fill('high');
 await key.fill('sk-typed');
 await button.click();
 assert.equal(await key.inputValue(),'sk-typed');
 assert.equal(await page.locator('#agent-instructions').inputValue(),'保留这段说明');
 assert(await button.isHidden());
 await page.locator('#agent-save').click();
 await assertText(page,'#agent-settings-message','已保存。');
 assert.deepEqual(api.puts,[patch,{...patch,key:'sk-typed',instructions:'保留这段说明'}]);
}],
['390 px settings translate the recommendation and hide the button when all four values match',async page=>{
 Object.assign(api.config,recommended);
 await openSettings(page);
 const button=page.locator('#agent-recommend');
 assert(await button.isHidden());
 assert(await page.locator('#agent-recommendation').isVisible());
 await page.locator('#agent-api').selectOption('chat');
 await shot(page,'settings-recommended-390',{fullPage:true});
 await openSettingsActions(page, '#lang-toggle');
 await assertText(page,'#agent-recommendation','We recommend deepseek-flash for fast replies. Screenshots are sent to DeepSeek.');
 await assertText(page,'#agent-recommend','Fill in recommended settings');
 assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
 assert((await button.boundingBox()).height>=44);
 await button.tap();
 assert(await button.isHidden());
 assert.notEqual(await page.evaluate(()=>document.activeElement.id),'agent-key');
 assert(await page.locator('#agent-save').isDisabled());
}],
['settings recommendation is disabled while refreshing and saving',async page=>{
 await openSettings(page);
 for(const action of ['refresh','save']){
  let release;
  const pending=new Promise(resolve=>{release=resolve});
  await page.route('**/api/agent/config',async route=>{await pending;await route.continue()},{times:1});
  if(action==='refresh'){
   await page.locator('#nav-general').click();
   await page.locator('#nav-agent').click();
   await assertText(page,'#agent-settings-message','正在加载');
  }else{
   await page.locator('#agent-model').fill('another-model');
   await page.locator('#agent-save').click();
   await assertText(page,'#agent-save','正在保存');
  }
  assert(await page.locator('#agent-recommend').isDisabled());
  release();
  await page.locator('#agent-recommend:enabled').waitFor();
 }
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
const resetApi=()=>{api={config:{api:'chat',base_url:'https://models.example/v1',model:'vision-model',proxy:'',effort:'',coordinates:'normalized',max_side:1280,mode:'balanced',instructions:'',max_steps:100,max_minutes:30,key_set:true,configured:true},puts:[],tests:[],waiting:[],tasks:[],history:[],pictures:0}};
async function serveApi(req,res){
 let raw=''; for await(const chunk of req)raw+=chunk;
 const send=(status,body)=>{res.statusCode=status;res.setHeader('Content-Type','application/json');res.end(JSON.stringify(body))};
 if(api.missing){res.statusCode=404;return res.end('Not found')}
 if(req.url==='/auth/session')return send(200,{authenticated:true,enabled:true,kind:'session',csrf:'test-token'});
 if(req.url==='/api/agent/picture/7/3')return send(404,{});
 if(req.url==='/api/agent/picture'||/^\/api\/agent\/picture\/7\/[12]$/.test(req.url)){
  api.pictures++;
  res.setHeader('Content-Type','image/svg+xml');
  return res.end('<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180"><rect width="320" height="180" fill="#37566d"/></svg>');
 }
 if(req.url.startsWith('/api/agent/conversations')||req.url==='/api/agent/tasks'){
  const id=Number(req.url.split('/')[4]);
  const tasks=last?[{...last,target:lastTarget},...api.tasks.filter(t=>t.id!==last.id)]:api.tasks;
  const thread=tasks.filter(row=>row.conversation===id);
  api.history.push(req.method+' '+req.url);
  if(id&&!thread.length)return send(404,{code:'conversation_unknown'});
  if(req.method==='DELETE'){
   if(id&&thread.some(t=>!['done','stopped'].includes(t.state)))return send(409,{code:'conversation_running'});
   api.tasks=api.tasks.filter(t=>!['done','stopped'].includes(t.state)||(id&&t.conversation!==id));
   if(last&&['done','stopped'].includes(last.state)&&(!id||last.conversation===id))push({type:'task',task:null,target:null});
   push({type:'history'});
   return send(200,{ok:true});
  }
  if(id)return send(200,{id,tasks:thread.reverse()});
  const rows=new Map();
  for(const t of tasks){
   const row=rows.get(t.conversation);
   if(row)row.title=t.request;
   else rows.set(t.conversation,{id:t.conversation,state:t.state,time:t.ended_at||t.started_at||1798250400000,title:t.request});
  }
  return send(200,{conversations:[...rows.values()]});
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
let push=()=>{}, last=null,lastTarget=null;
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
  if(req.url.startsWith('/api/agent/')||req.url==='/auth/session')return void serveApi(req,res);
  if(req.url==='/ai')req.url='/ai.html';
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
    push=message=>{
     if(['task','snapshot'].includes(message.type)){last=message.task;lastTarget=message.target}
     for(const peer of sockets.clients)if(peer.readyState===1)peer.send(JSON.stringify(message));
    };
    ws.on('error',()=>{}); ws.on('message',raw=>{
     const incoming=JSON.parse(raw); messages.push(incoming);
     const reply=(ok,extra={})=>ws.send(JSON.stringify({type:'reply',id:incoming.id,ok,...extra}));
     if(incoming.type==='resume'&&api.resumeError)return reply(false,{code:api.resumeError});
     if(incoming.type==='start'){
      if(last)api.tasks.unshift({...last,target:lastTarget});
      const conversation=incoming.conversation??(startCount+1);
      const next=task({id:'task-'+(++startCount),request:incoming.text,conversation});
      const update=()=>push({type:'task',task:next,target:incoming.target||{none:true}});
      if(api.firstView)update();
      reply(true,{conversation});
      if(!api.firstView)update();
     }else if(incoming.type==='say'){
      if(mode==='ended')reply(false,{code:'task_ended',message:'Task ended'});
      else{
       reply(true);
       push({type:'task',task:{...last,state:'running',reason:null,question:'',corrections:[...(last.corrections||[]),incoming.text],revision:2},target:lastTarget});
      }
     }else{
      reply(true);
      const over={pause:{state:'paused',reason:'user'},resume:{state:'running',reason:null},
       stop:{state:last?.tidying?'done':'stopped',tidying:undefined,reason:null,elapsed_running:12.5}}[incoming.type];
      if(over)push({type:'task',task:{...last,revision:3,...over},target:lastTarget});
     }
    });
    if(mode==='finished'&&!last){
     last=task({state:'done',summary:'安装完成',elapsed_running:61,request:'安装 <img src=x>',steps:[{number:1,kind:'click',text:'click "安装"',result:'ok',time_offset:2}]});
     lastTarget={desktop:true};
    }
    ws.send(JSON.stringify({type:'snapshot',configured:mode!=='unconfigured',task:last,target:lastTarget}));
   });
  });
  for(const name of (process.env.BROWSERS||'chromium,webkit').split(','))await t.test(name,async t=>{
   const browser=await engines[name].launch({headless:true,...(name==='chromium'&&process.env.CHROME_BIN?{executablePath:process.env.CHROME_BIN}:{})});
   try{for(const [title,run] of cases)await t.test(title,async()=>{
    mode=title.includes('late task_ended')?'ended':title.includes('snapshot')?'finished':title.includes('unconfigured')?'unconfigured':'normal'; messages=[]; last=lastTarget=null; startCount=0; resetApi();
    const phone=title.includes('320 px')||title.includes('390 px');
    const context=await browser.newContext({viewport:phone?(title.includes('320 px')?{width:320,height:640}:{width:390,height:844}):{width:1280,height:800},hasTouch:phone,isMobile:phone,deviceScaleFactor:2,locale:'zh-CN'}); const page=await context.newPage(),errors=[];
    page.setDefaultTimeout(5000);
    page.on('pageerror',error=>errors.push(error.message));
    await page.route('**/api/apps/*/view',route=>{
     const id=new URL(route.request().url()).pathname.split('/')[3];
     return route.fulfill({json:{url:'/app-view/'+id+'/'}})
    });
    try{
     await page.goto(`${base}/__agent-test`); await page.waitForFunction(()=>window.fixture?.client.state().connected);
     await run(page); assert.deepEqual(errors,[]);
    }finally{await context.close()}
   })}finally{await browser.close()}
  });
 }finally{await server.close();rmSync(work,{recursive:true,force:true})}
});
