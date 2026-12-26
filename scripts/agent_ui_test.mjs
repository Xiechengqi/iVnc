// Production AI operation panel, socket protocol and toolbar placement in real browsers.
// BROWSERS=chromium narrows local iteration; default covers Chromium and WebKit.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { createServer } = require('vite'), engines = require('playwright'), { WebSocketServer } = require('ws');
const root = fileURLToPath(new URL('../web/ivnc/', import.meta.url));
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
const toolbar=createToolbar({element:document.querySelector('#taskbar'),activateWindow:()=>true});
let streams;
function render(){toolbar.update(data,streams.tabs(),streams.coversDesktop());panel?.refreshTarget()}
streams=createAppStreams({viewport:document.querySelector('#desktop'),onChange:()=>{render();window.fixtureCursorControl?.sync()},onEdgeHover:()=>{}});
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
Object.defineProperties(video,{videoWidth:{get:()=>1600},videoHeight:{get:()=>900}});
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
 activateTarget:target=>streams.activate(target?.app||null),onInteraction:()=>{},openSettings:()=>{fixture.settings=(fixture.settings||0)+1}});
toolbar.addTool(panel.button);
streams.update([{id:'shared',name:'共享应用',kind:'shared',status:'running'},{id:'remote',name:'远程应用',kind:'remote',status:'connected'}]);
render();
const remote=[],input=new Input(overlayInput,message=>{remote.push(message);return true});input.attach();
input.setDisplayState({protocol:1,revision:1,desktop:{width:1920,height:1080},encoded:{width:1600,height:900}});
const cursorOverlay=createAgentCursorOverlay({video,inputElement:overlayInput,container:desktop,displayState:()=>input.displayState,hideAfter:260});
window.fixtureCursorOverlay=cursorOverlay;
const cursorControl=createAgentCursorControl({client,overlay:cursorOverlay,streams:()=>streams});
window.fixtureCursorControl=cursorControl;
const cursorState=()=>{
 const element=document.querySelector('.agent-cursor');
 const matrix=new DOMMatrixReadOnly(element?.style.transform||'none');
 const host=element?.parentElement?.getBoundingClientRect();
 return {hidden:!element||element.hidden,x:(host?.left||0)+matrix.m41,y:(host?.top||0)+matrix.m42};
};
window.fixture={toolbar,streams,panel,client,render,data,remote,input,layoutVideo,cursorOverlay,cursorControl,cursorState};
</script>`;
const embedded=`<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
<style>html,body{margin:0;width:100%;height:100%;overflow:hidden;background:#234}#app,#view{width:100%;height:100%}#view{position:relative;overflow:hidden}#stream,#overlayInput{position:absolute}#overlayInput{opacity:0}</style>
<div id="app"><div id="view"><video id="stream"></video><input id="overlayInput" readonly></div></div>
<script type="module">
import {createAgentCursorOverlay} from '/agent-overlay.js';
window.keys=parent.frameKeys||(parent.frameKeys=[]);addEventListener('keydown',e=>keys.push(e.key));
addEventListener('keyup',e=>keys.push('up:'+e.key));
const video=document.querySelector('#stream'),overlayInput=document.querySelector('#overlayInput');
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
const cursor=createAgentCursorOverlay({video,inputElement:overlayInput,container:document.querySelector('#view')});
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
 }else if(message.type==='setDisplayMode')layoutVideo(message.value);
});
window.fixtureEmbedded={cursor,cursorState,layoutVideo,cursorMessages:()=>cursorMessages};
parent.postMessage({type:'ivnc-view-ready',view:location.pathname},location.origin);
parent.postMessage({type:'ivnc-view-state',state:'connected',view:location.pathname},location.origin);
</script>`;
const task=(over={})=>({id:'task-1',revision:1,state:'running',reason:null,detail:'',request:'打开设置',question:'',summary:'',activity:{kind:'model',label:''},steps:[],usage:{input:12,cached_input:3,output:4},elapsed_running:9,last_round:{picture_ready:1,request_sent:2,response_headers:3,first_text:4,first_command_complete:5,first_command_result:6,next_change:7},...over});
let messages=[];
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
const cases=[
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
['settings test shows lines as they arrive and takes over the suggestion',async page=>{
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
  {step:'coordinates',ok:true,detail:{lines_parse:true,convention:'image_pixels',mean_error:.008}},
  {step:'context',ok:false,warning:'cut',detail:{input_chars:9000,reply:'?'}},
  {step:'speed',ok:true,detail:{picture:{count:5,first_command_ms:{median:1900,slowest:2400}},text:{},picture_extra_ms:{first_command:400},missing_commands:0,errors:[]}},
  {step:'end',suggested:{effort:'low',coordinates:'image_pixels'}},
 ])stream.res.write(JSON.stringify(line)+'\n');
 stream.res.end();
 await assertText(page,'.agent-settings-test li','点击误差 0.8 %');
 await assertText(page,'.agent-settings-test li','首条命令 1.9 秒，最慢 2.4 秒，其中图片多花 0.4 秒');
 await assertText(page,'.agent-settings-test li[data-state=warning]','OLLAMA_CONTEXT_LENGTH');
 await assertText(page,'#agent-test-status','建议：思考强度 low，坐标方式 图片像素');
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
const resetApi=()=>{api={config:{api:'chat',base_url:'https://models.example/v1',model:'vision-model',proxy:'',effort:'',coordinates:'normalized',max_side:1280,mode:'balanced',instructions:'',max_steps:100,max_minutes:30,key_set:true,configured:true},puts:[],tests:[],waiting:[]}};
async function serveApi(req,res){
 let raw=''; for await(const chunk of req)raw+=chunk;
 const send=(status,body)=>{res.statusCode=status;res.setHeader('Content-Type','application/json');res.end(JSON.stringify(body))};
 if(api.missing){res.statusCode=404;return res.end('Not found')}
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
 sockets=new WebSocketServer({noServer:true});
 try{
  await server.listen(); const base=`http://127.0.0.1:${server.httpServer.address().port}`;
  server.httpServer.on('upgrade',(request,socket,head)=>{
   if(new URL(request.url,'http://localhost').pathname!=='/api/agent/ws')return;
   sockets.handleUpgrade(request,socket,head,ws=>{
    push=message=>ws.send(JSON.stringify(message)); ws.on('error',()=>{}); ws.on('message',raw=>{
     const incoming=JSON.parse(raw); messages.push(incoming);
     const reply=(ok,extra={})=>ws.send(JSON.stringify({type:'reply',id:incoming.id,ok,...extra}));
     if(incoming.type==='start'){reply(true);ws.send(JSON.stringify({type:'task',task:last=task({request:incoming.text}),target:{desktop:true}}))}
     else if(incoming.type==='say'){
      if(mode==='ended')reply(false,{code:'task_ended',message:'Task ended'});
      else{reply(true);ws.send(JSON.stringify({type:'task',task:task({revision:2}),target:{desktop:true}}))}
     } else{
      reply(true);
      const over={pause:{state:'paused',reason:'user'},resume:{state:'running'},stop:{state:'stopped',elapsed_running:12.5}}[incoming.type];
      if(over)ws.send(JSON.stringify({type:'task',task:last=task({revision:3,...over}),target:{desktop:true}}));
     }
    });
    if(mode==='finished')ws.send(JSON.stringify({type:'snapshot',configured:true,target:{desktop:true},task:task({state:'done',summary:'安装完成',elapsed_running:61,request:'安装 <img src=x>',steps:[{number:1,kind:'click',text:'click "安装"',result:'ok',time_offset:2}]})}));
    else ws.send(JSON.stringify({type:'snapshot',configured:mode!=='unconfigured',task:last,target:last?{desktop:true}:null}));
   });
  });
  for(const name of (process.env.BROWSERS||'chromium,webkit').split(','))await t.test(name,async t=>{
   const browser=await engines[name].launch({headless:true,...(name==='chromium'&&process.env.CHROME_BIN?{executablePath:process.env.CHROME_BIN}:{})});
   try{for(const [title,run] of cases)await t.test(title,async()=>{
    mode=title.includes('late task_ended')?'ended':title.includes('snapshot')?'finished':title.includes('unconfigured')?'unconfigured':'normal'; messages=[]; last=null; resetApi();
    const context=await browser.newContext({viewport:{width:1280,height:800},deviceScaleFactor:2,locale:'zh-CN'}); const page=await context.newPage(),errors=[];
    page.on('pageerror',error=>errors.push(error.message));
    await page.route('**/api/**',route=>route.fulfill({json:{url:'/app-view/shared/'}}));
    try{
     await page.goto(`${base}/__agent-test`); await page.waitForFunction(()=>!!window.fixture&&!!fixture.client.state().connected);
     await run(page); assert.deepEqual(errors,[]);
    }finally{await context.close()}
   })}finally{await browser.close()}
  });
 }finally{await server.close();rmSync(work,{recursive:true,force:true})}
});
