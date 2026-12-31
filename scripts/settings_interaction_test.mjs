// Production settings controller, console, actions and modal input guard in
// Chromium/WebKit. Privileged operations are intercepted; no service restarts or shutdowns.
import test from 'node:test';
import { openCustomApp } from './custom_app_form.mjs';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { readFileSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { createServer } = require('vite'), engines = require('playwright');
const { WebSocketServer } = require('ws');
const root = fileURLToPath(new URL('../web/ivnc/', import.meta.url));
const source = readFileSync(path.join(root, 'ivnc-wr-core.js'), 'utf8');
const slice = (from, to) => source.slice(source.indexOf(from), source.indexOf(to, source.indexOf(from)));
// Run the actual desktop controller without starting a media session.
const fixture = `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
<style>body{margin:0} ${slice('\t.web-terminal-modal {', '\t.connect-page {')}</style>
<button id="underlay" style="position:fixed;inset:0">Application</button>
<script type="module">
import {t,onLangChange} from '/lib/i18n.js?v=1';
import {installOverlayGuard,minimizeOtherOverlays,createConsoleShield,releaseOverlayInput} from '/overlay-manager.js';
import {computeOverlaySizes} from '/overlay-layout.js';
${slice('const MAIN_I18N =', 'function InitUI()')}
${slice('function getBasePath()', 'function createWebTerminalController(')}
${slice('function createConsoleModalController(', 'function createProxyModalController()')}
${slice('function createProxyModalController()', 'export default function webrtc()')}
const proxyController=createProxyModalController();
const controller=createConsoleModalController(new URLSearchParams(location.search).get('console')!=='0');
if (!new URLSearchParams(location.search).has('cold')) controller.show();
window.fixture={controller,proxyController,clicks:0};
document.getElementById('underlay').onclick=()=>fixture.clicks++;
</script>`;
const wait = (frame, fn) => frame.waitForFunction(fn);
const openPassword = async frame => { await frame.locator('#settings-password').click(); await frame.locator('#pwd-new').waitFor(); };
const openUpdate = async frame => { await frame.locator('#settings-update').click(); await frame.locator('#update-ok').waitFor(); };
const newVersion = {
    current:'aaaaaaa', current_date:'2026-12-29T23:41:00+08:00',
    latest:'bbbbbbb', latest_date:'2026-12-29T16:29:00Z', has_update:true,
    changes_url:`https://github.com/Xiechengqi/iVnc/compare/${'a'.repeat(40)}...${'b'.repeat(40)}`,
};
const sameVersion = {...newVersion, latest:newVersion.current, has_update:false, changes_url:null};
const openShutdown = async frame => { await frame.locator('#settings-shutdown').click(); await frame.locator('#shutdown-ok').waitFor(); };
const closed = frame => wait(frame, () => !document.querySelector('.settings-dialog-bg'));
const locked = frame => wait(frame, () => window.__ivncConsoleDialogState.locked);
const unlocked = frame => wait(frame, () => !window.__ivncConsoleDialogState.locked);
const agentConfig = {api:'chat',base_url:'',model:'',proxy:'',effort:'',coordinates:'image_pixels',max_side:1280,mode:'balanced',instructions:'',max_steps:100,max_minutes:30,key_set:false,configured:false};
async function openModelSettings(page, frame, coordinates) {
    const config = {...agentConfig,base_url:'https://models.example/v1',model:'vision',configured:true,coordinates};
    await page.route('**/api/agent/config', route => {
        if (route.request().method()==='PUT') Object.assign(config,route.request().postDataJSON());
        return route.fulfill({json:config});
    });
    await frame.locator('#nav-agent').click();
    await frame.locator('#agent-model:enabled').waitFor();
    await frame.locator('.agent-settings-more summary').click();
}
const scores = (pixels,grid,suggested) => ({image_pixels:{hits:pixels,total:12},normalized:{hits:grid,total:12},suggested});
function testResult(step, effort='') {
    const end = {step:'end',suggested:{coordinates:step.detail.suggested,effort}};
    return {contentType:'application/x-ndjson',body:JSON.stringify({step:'coordinates',...step})+'\n'+JSON.stringify(end)+'\n'};
}

const cases = [
    ['A4 – Add fits in the Settings frame at desktop and phone sizes', async ({ page, frame }) => {
        await frame.locator('#nav-apps').click();
        for (const viewport of [{ width: 1280, height: 720 }, { width: 390, height: 844 }]) {
            await page.setViewportSize(viewport);
            await openCustomApp(frame);
            assert.equal(await frame.locator('#f-app-type').inputValue(), 'desktop');
            assert(await frame.locator('#app-skills').isHidden());
            assert(await frame.locator('#app-memories').isHidden());
            assert(await frame.locator('#f-desktop-preset + button').evaluate(el => el === document.activeElement));
            const size = await frame.locator('.app-modal').evaluate(el =>
                [el.clientWidth, el.scrollWidth, el.clientHeight, el.scrollHeight]);
            assert(size[1] <= size[0] + 1 && size[3] <= size[2] + 1, JSON.stringify(size));
            await page.keyboard.press('Escape');
        }
    }],
    ['Desktop skills open More, render untrusted text, save independently and preserve the app body', async ({page,frame,calls}) => {
        const body = {app_type:'desktop',autostart:false,env_vars:null,independent_runtime:true,
            desktop_preset:'custom',exec_command:'demo',desktop_launch:{compatibility:'auto',sandbox:'auto'}};
        const app = {...body,id:'demo',name:'Demo',status:'stopped',name_revision:0};
        const raw = '---\nname: original\ndescription: "<b>Guide</b>"\n---\nUse the guide.\n';
        const skills = [
            {name:'original',description:'<b>Guide</b>',has_scripts:true,raw},
            {name:'broken',description:'',problem:'skill_description',raw:'---\nname: broken\n---\nHello'},
        ];
        await page.route('**/api/apps',r=>r.fulfill({json:{apps:[app]}}));
        await page.route('**/api/apps/demo',r=>r.fulfill({json:app}));
        await page.route('**/api/apps/demo/skills',r=>r.fulfill({json:{skills}}));
        await page.route('**/api/apps/demo/skills/*',r=>{
            const req=r.request(), old=new URL(req.url()).pathname.split('/').at(-1);
            const index=skills.findIndex(s=>s.name===old);
            if (req.method()==='DELETE') {
                skills.splice(index,1);
                return r.fulfill({json:{ok:true}});
            }
            const raw=req.postData(), name=/^name: (.+)$/m.exec(raw)?.[1];
            if (!name) return r.fulfill({status:400,json:{code:'skill_name',error:'bad name'}});
            const skill={name,raw,description:'Guide'};
            if (req.headers()['if-none-match']==='*') skills.push(skill);
            else skills[index]=skill;
            return r.fulfill({json:{name}});
        });
        await frame.locator('#nav-apps').click();
        const edit = () => frame.locator('tr[data-app-id="demo"] .btn-edit').click();
        const list = frame.locator('#skill-list'), text = frame.locator('#skill-text');
        await edit();
        await list.getByText('<b>Guide</b>').waitFor();
        assert.equal(await list.locator('b').count(),0);
        assert(await frame.locator('#app-more').evaluate(el=>el.open));
        assert.match(await list.innerText(),/包含脚本.*不会运行/);
        assert.match(await list.innerText(),/已跳过.*description/);
        await list.getByText('编辑').first().click();
        assert.equal(await text.inputValue(),raw);
        const renamed=raw.replace('original','renamed');
        await text.fill(renamed);
        await frame.locator('#skill-save').click();
        await list.getByText('renamed').waitFor();
        assert.equal(skills[0].raw,renamed);
        assert.equal(calls.filter(c=>c.method==='PUT' && c.url==='/api/apps/demo').length,0);
        await list.getByText('删除').first().click();
        await frame.locator('#skill-keep').click();
        assert.equal(skills.length,2);
        await list.getByText('删除').first().click();
        await frame.locator('#skill-accept').click();
        await list.getByText('renamed').waitFor({state:'hidden'});
        assert.equal(skills.length,1);
        await frame.locator('#skill-add').click();
        assert.match(await text.inputValue(),/name: my-skill\ndescription: .*用途/);
        await text.fill('bad');
        await frame.locator('#skill-save').click();
        await frame.locator('#skill-error').getByText(/小写英文字母/).waitFor();
        assert.equal(await text.inputValue(),'bad');
        const imported=raw.replace('original','imported').replaceAll('\n','\r\n');
        await frame.locator('#skill-file').setInputFiles({name:'SKILL.md',mimeType:'text/markdown',buffer:Buffer.from(imported)});
        await wait(frame,()=>document.querySelector('#skill-text').value.includes('imported'));
        await frame.locator('#skill-save').click();
        await list.getByText('imported').waitFor();
        assert.equal(skills.at(-1).raw,imported);
        assert(calls.filter(c=>c.url.includes('/skills/')).every(c=>c.csrf==='fixture-csrf'));
        await frame.locator('#modal-save').click();
        await frame.locator('#modal.show').waitFor({state:'hidden'});
        assert.deepEqual(calls.find(c=>c.method==='PUT' && c.url==='/api/apps/demo').body,body);
        await edit();
        await list.getByText('imported').waitFor();
        await frame.locator('#modal-cancel').click();
    }],
    ['Market skills in Edit preserve a draft through failure, adoption and language changes on a phone', async ({page,frame,calls}) => {
        const app = {id:'builtin-chrome',name:'Chrome',app_type:'desktop',status:'running',
            desktop_preset:'chrome',chrome_config:{mode:'generated'},exec_command:'google-chrome'};
        const market = {source:'official',id:'chrome',missing:2};
        const skills = [];
        let reads=0, attempts=0;
        await page.route('**/api/apps',r=>r.fulfill({json:{apps:[app]}}));
        await page.route('**/api/apps/builtin-chrome',r=>r.fulfill({json:app}));
        await page.route('**/api/apps/builtin-chrome/skills',r=>{
            reads++;
            return r.fulfill({json:{skills,market:skills.length?null:market}});
        });
        await page.route('**/api/market/adopt',r=>{
            if (++attempts===1) return r.fulfill({status:500,json:{code:'skill_io',error:'disk'}});
            skills.push({name:'first',description:'First guide'},{name:'second',description:'Second guide'});
            return r.fulfill({json:{ok:true}});
        });
        await page.setViewportSize({width:390,height:844});
        await frame.locator('#nav-apps').click();
        await frame.locator('tr[data-app-id="builtin-chrome"] .btn-edit').click();
        const offer=frame.locator('#skill-market'), text=frame.locator('#skill-text');
        await offer.getByText('应用市场为这个应用准备了 2 个技能。',{exact:true}).waitFor();
        assert.equal(await offer.locator('details').count(),0);
        assert(await frame.locator('#app-more').evaluate(el=>el.open));
        assert(await frame.locator('.app-modal').evaluate(el=>el.scrollWidth<=el.clientWidth+1));
        assert.equal(attempts,0);
        assert(!calls.some(c=>c.url==='/api/market'));
        await frame.locator('#skill-add').click();
        const draft='---\nname: draft\ndescription: Mine\n---\nUnfinished draft';
        await text.fill(draft);
        await offer.getByRole('button',{name:'添加',exact:true}).click();
        await frame.locator('#skill-error').getByText('无法访问技能文件，请重试。').waitFor();
        assert.equal(await text.inputValue(),draft);
        await frame.evaluate(()=>window.dispatchEvent(new StorageEvent('storage',{key:'ivnc.lang',newValue:'en'})));
        await offer.getByText('The app market has 2 skills for this app.').waitFor();
        await offer.getByRole('button',{name:'Add',exact:true}).click();
        await unlocked(frame);
        await offer.waitFor({state:'hidden'});
        assert.equal(reads,2);
        assert.equal(await text.inputValue(),draft);
        assert.equal(await frame.locator('#skill-error').textContent(),'');
        const writes=calls.filter(c=>c.url==='/api/market/adopt');
        assert.equal(writes.length,2);
        for (const write of writes) {
            assert.equal(write.method,'POST');
            assert.equal(write.csrf,'fixture-csrf');
            assert.deepEqual(write.body,{source:'official',id:'chrome',app_id:app.id});
        }
        assert(!calls.some(c=>c.method==='PUT'));
        await frame.locator('#skill-cancel').click();
        await frame.locator('#skill-question').getByText(/unsaved/).waitFor();
        await frame.locator('#skill-accept').click();
        await frame.locator('#skill-list').getByText('Second guide').waitFor();
        assert.equal(await frame.locator('#skill-list .skill-item').count(),2);
        assert(await offer.isHidden());
    }],
    ['Edit names the community source and shows collapsed plain text again after a changed offer', async ({page,frame,calls}) => {
        const app={id:'desk',name:'Desktop',app_type:'desktop',status:'stopped',exec_command:'desk'};
        const raw='<img src=x onerror="alert(1)">\n**plain text** <script>bad()</script>\n'+'x'.repeat(100);
        const market={source:'friends',source_name:{zh:'朋友的 <b>应用</b>',en:'Friends <b>apps</b>'},
            id:'github',missing:2,digest:'a'.repeat(64),skills:[
                {name:'first',description:'<b>First guide</b>',body:raw},
                {name:'second',description:'Second guide',body:'Other text'},
            ]};
        let reads=0, added=false;
        await page.route('**/api/apps',r=>r.fulfill({json:{apps:[app]}}));
        await page.route('**/api/apps/desk',r=>r.fulfill({json:app}));
        await page.route('**/api/apps/desk/skills',r=>{
            reads++;
            return r.fulfill({json:added?{skills:market.skills,market:null}:{skills:[],market}});
        });
        await page.route('**/api/market/adopt',r=>{
            if (market.digest==='a'.repeat(64)) {
                market.digest='b'.repeat(64);
                market.skills[0].body='Revised instructions';
                return r.fulfill({status:409,json:{code:'market_changed',error:'changed'}});
            }
            added=true;
            return r.fulfill({json:{ok:true}});
        });
        await page.setViewportSize({width:390,height:844});
        await frame.locator('#nav-apps').click();
        await frame.locator('tr[data-app-id="desk"] .btn-edit').click();
        const offer=frame.locator('#skill-market'), first=offer.locator('details').first();
        await offer.getByText('社区来源“朋友的 <b>应用</b>”为这个应用准备了 2 个技能。',{exact:true}).waitFor();
        assert.deepEqual(await offer.locator('summary').allTextContents(),['first','second']);
        assert.equal(await offer.locator('details[open]').count(),0);
        await first.locator('summary').click();
        assert.equal(await first.locator('p').innerText(),'<b>First guide</b>');
        assert.equal(await first.locator('pre').textContent(),raw);
        assert.equal(await offer.locator('b, img, script').count(),0);
        assert(await offer.evaluate(el=>el.scrollWidth<=el.clientWidth+1));
        await frame.evaluate(()=>window.dispatchEvent(new StorageEvent('storage',{key:'ivnc.lang',newValue:'en'})));
        await offer.getByText('Community source “Friends <b>apps</b>” has 2 skills for this app.',{exact:true}).waitFor();
        assert(await first.locator('pre').isVisible());
        const writes=()=>calls.filter(c=>c.url==='/api/market/adopt');
        assert.equal(writes().length,0);
        await offer.getByRole('button',{name:'Add',exact:true}).click();
        await frame.locator('#skill-error').getByText('This app was just updated. Review it again before you continue.').waitFor();
        assert.equal(writes().length,1);
        assert.equal(reads,2);
        assert.equal(await offer.locator('details[open]').count(),0);
        await first.locator('summary').click();
        assert.equal(await first.locator('pre').innerText(),'Revised instructions');
        await offer.getByRole('button',{name:'Add',exact:true}).click();
        await offer.waitFor({state:'hidden'});
        await frame.locator('#skill-list').getByText('Second guide').waitFor();
        assert.equal(await frame.locator('#skill-error').textContent(),'');
        assert.deepEqual(writes().map(w=>w.body),['a','b'].map(c=>({
            source:'friends',id:'github',app_id:app.id,digest:c.repeat(64),
        })));
        assert(writes().every(w=>w.method==='POST' && w.csrf==='fixture-csrf'));
    }],
    ['Phone skills editor, both languages and discard guard on Escape and dialog close', async ({page,frame,calls}) => {
        const app = {id:'desk',name:'Desktop',app_type:'desktop',status:'stopped',exec_command:'desk'};
        const cli = {id:'cli',name:'CLI',app_type:'cli',status:'stopped',cli_binary_path:'cli'};
        await page.route('**/api/apps',r=>r.fulfill({json:{apps:[app,cli]}}));
        await page.route('**/api/apps/desk',r=>r.fulfill({json:app}));
        await page.route('**/api/apps/cli',r=>r.fulfill({json:cli}));
        await page.route('**/api/apps/desk/skills',r=>r.fulfill({json:{skills:[]}}));
        await page.route('**/api/apps/desk/skills/*',r=>r.fulfill({status:409,json:{error:'exists',code:'skill_exists'}}));
        await page.setViewportSize({width:390,height:844});
        await frame.locator('#nav-apps').click();
        await frame.locator('tr[data-app-id="cli"] .btn-edit').click();
        await frame.locator('#modal.show:not(.loading)').waitFor();
        assert(await frame.locator('#app-skills').isHidden());
        assert(await frame.locator('#app-memories').isHidden());
        assert(!calls.some(c=>c.url==='/api/apps/cli/skills'));
        assert(!calls.some(c=>c.url==='/api/apps/cli/memories'));
        await frame.locator('#modal-close').click();
        for (const zh of [true,false]) {
            if (!zh) await frame.locator('#lang-toggle').click();
            await frame.locator('tr[data-app-id="desk"] .btn-edit').click();
            await frame.locator('#modal.show:not(.loading)').waitFor();
            assert.equal(await frame.locator('#app-more').evaluate(el=>el.open),false);
            await frame.locator('#app-more-label').click();
            await frame.getByText(zh?'添加技能':'Add skill',{exact:true}).click();
            const text=frame.locator('#skill-text');
            assert.match(await text.inputValue(),zh?/用途/:/Describe/);
            assert(await text.evaluate(el=>parseFloat(getComputedStyle(el).fontSize)>=16 && getComputedStyle(el).fontFamily.includes('monospace')));
            assert(await frame.locator('.app-modal').evaluate(el=>{
                const modal=el.getBoundingClientRect(), editor=el.querySelector('#skill-editor').getBoundingClientRect();
                return el.scrollWidth<=el.clientWidth+1 && editor.top>=modal.top && editor.bottom<=modal.bottom;
            }));
            await text.fill('changed');
            await frame.locator('#skill-save').click();
            await frame.locator('#skill-error').getByText(zh?/同名/:/already exists/).waitFor();
            await page.keyboard.press('Escape');
            await frame.locator('#skill-question').getByText(zh?/没保存/:/unsaved/).waitFor();
            await frame.locator('#skill-keep').click();
            assert.equal(await text.inputValue(),'changed');
            await frame.locator('#app-more-label').click();
            await frame.locator('#modal-cancel').click();
            await frame.locator('#skill-accept').click();
            await frame.locator('#modal.show').waitFor({state:'hidden'});
        }
    }],
    ['App memory on a phone supports both languages, keyboard saves and independent drafts', async ({page,frame,calls}) => {
        const app={id:'builtin-chrome',name:'Chrome',app_type:'desktop',status:'stopped',exec_command:'chrome',builtin:true,managed_by:'ivnc'};
        const url='/api/apps/builtin-chrome/memories';
        const original={id:'one',app:app.id,name:'<b>土豆姐</b>',value:'<img src=x>'+'x'.repeat(175),updated:1};
        const memories=[original];
        let release;
        const loading=new Promise(resolve=>{release=resolve});
        await page.route('**/api/apps',r=>r.fulfill({json:{apps:[app]}}));
        await page.route('**/api/apps/builtin-chrome',r=>r.fulfill({json:app}));
        await page.route('**/api/apps/builtin-chrome/skills',r=>r.fulfill({json:{skills:[]}}));
        await page.route('**'+url,async r=>{
            if (r.request().method()==='GET') {
                await loading;
                return r.fulfill({json:{memories}});
            }
            const input=r.request().postDataJSON();
            if (input.name===original.name) return r.fulfill({status:409,json:{code:'memory_exists',error:'duplicate'}});
            memories.unshift({id:'two',app:app.id,...input,updated:2});
            return r.fulfill({json:memories[0]});
        });
        await page.route('**'+url+'/two',r=>{
            if (r.request().method()==='DELETE') {
                memories.shift();
                return r.fulfill({json:{ok:true}});
            }
            Object.assign(memories[0],r.request().postDataJSON());
            return r.fulfill({json:memories[0]});
        });
        await page.setViewportSize({width:390,height:844});
        await frame.locator('#nav-apps').click();
        const section=frame.locator('#app-memories'), list=frame.locator('#memory-list');
        const name=frame.locator('#memory-name'), value=frame.locator('#memory-value');
        const edit=()=>frame.locator('tr[data-app-id="builtin-chrome"] .btn-edit').click();
        await edit();
        await frame.locator('#modal.show:not(.loading)').waitFor();
        assert(await section.evaluate(el=>el.hidden && el.previousElementSibling.id==='app-skills'));
        release();
        await list.getByText(original.name).waitFor();
        assert.equal(await list.locator('b,img').count(),0);
        assert((await list.textContent()).includes(original.value));
        assert.equal(await frame.locator('#memory-title').textContent(),'AI 记忆');
        assert.match(await frame.locator('#memory-help').textContent(),/叫法和习惯.*其他应用.*只能看到叫法/);
        assert.equal(await frame.locator('#memory-privacy').textContent(),'会随任务发给你设置的模型服务，请不要写密码或验证码。');
        assert(await frame.locator('.app-modal').evaluate(el=>el.scrollWidth<=el.clientWidth+1));
        await section.getByRole('button',{name:'添加记忆'}).click();
        assert(await name.evaluate(el=>el===document.activeElement && el.placeholder==='土豆姐'));
        assert.equal(await value.getAttribute('placeholder'),'@poteto');
        await section.getByLabel('你的叫法').fill(original.name);
        await name.press('Tab');
        assert(await value.evaluate(el=>el===document.activeElement));
        await section.getByLabel('指的是').fill('@poteto');
        await value.press('Enter');
        await frame.locator('#memory-error').getByText(/同名/).waitFor();
        assert.equal(await value.inputValue(),'@poteto');
        assert.equal(memories.length,1);
        assert(!await frame.locator('.toast.show').count());
        await name.fill('土豆姐');
        await name.press('Enter');
        await list.getByText('@poteto',{exact:true}).waitFor();
        assert.equal(memories[0].name,'土豆姐');
        await list.getByText('编辑').first().click();
        assert.equal(await value.inputValue(),'@poteto');
        await value.fill('@new');
        await frame.locator('#memory-save').click();
        await list.getByText('@new').waitFor();
        await frame.locator('#modal-cancel').click();
        await frame.locator('#lang-toggle').click();
        await edit();
        await list.getByText('@new').waitFor();
        await section.getByText('AI memory',{exact:true}).waitFor();
        await list.getByText('Delete').first().click();
        await frame.locator('#memory-keep').click();
        assert.equal(memories.length,2);
        await list.getByText('Delete').first().click();
        await frame.locator('#memory-accept').click();
        await list.getByText('@new').waitFor({state:'hidden'});
        assert.deepEqual(memories,[original]);
        await frame.locator('#skill-add').click();
        await frame.locator('#skill-text').fill('unfinished skill');
        await frame.locator('#memory-add').click();
        await name.fill('unfinished name');
        await page.keyboard.press('Escape');
        await frame.locator('#memory-question').getByText(/unsaved/).waitFor();
        await frame.locator('#memory-keep').click();
        assert.equal(await name.inputValue(),'unfinished name');
        await frame.locator('#modal-close').click();
        await frame.locator('#memory-accept').click();
        await frame.locator('#skill-question').getByText(/unsaved/).waitFor();
        await frame.locator('#skill-accept').click();
        await frame.locator('#modal.show').waitFor({state:'hidden'});
        const writes=calls.filter(c=>c.url.startsWith(url) && c.method!=='GET');
        assert.deepEqual(writes.map(c=>c.method),['POST','POST','PUT','DELETE']);
        assert(writes.every(c=>c.csrf==='fixture-csrf'));
        assert.deepEqual(writes[2].body,{name:'土豆姐',value:'@new'});
        assert(!calls.some(c=>c.url==='/api/apps/builtin-chrome' && c.method!=='GET'));

        await page.setViewportSize({width:320,height:640});
        for (const en of [true,false]) {
            await page.emulateMedia({colorScheme:en?'dark':'light'});
            if (!en) await frame.locator('#lang-toggle').click();
            await edit();
            const names=section.getByRole('group',{name:en?'Names':'叫法',exact:true});
            const habits=section.getByRole('group',{name:en?'Habits':'习惯',exact:true});
            await names.getByText(original.name).waitFor();
            const help=en?'Habits you mention in chat are noted here automatically. You can also add them yourself. They are used only in this app.'
                :'你在对话里说过的习惯，AI 会自己记下，也可以在这里添加。只在操作这个应用时使用。';
            await habits.getByText(help,{exact:true}).waitFor();
            const add=habits.getByRole('button',{name:en?'Add habit':'添加习惯'});
            await add.press('Enter');
            const field=section.getByRole('textbox',{name:en?'Habit':'习惯'});
            assert.equal(await section.getByRole('textbox').count(),1);
            assert(await field.evaluate(el=>el===document.activeElement));
            assert.equal(await field.getAttribute('placeholder'),en?'For example: I only watch videos from the last year':'例如：搜视频我只看最近一年的');
            const words=en?'I prefer the newest videos':'搜视频我只看最近一年的';
            await field.fill(words);
            await page.keyboard.press('Escape');
            await frame.locator('#memory-question').getByText(en?/unsaved/:/放弃修改/).waitFor();
            await frame.locator('#memory-keep').click();
            assert(await field.evaluate(el=>el===document.activeElement));
            assert.equal(await field.inputValue(),words);
            await field.press('Enter');
            await habits.getByText(words,{exact:true}).waitFor();
            assert(!await names.getByText(words).count());
            await habits.getByRole('button',{name:en?'Edit':'编辑'}).click();
            assert.equal(await field.inputValue(),words);
            const changed='<img src=x>'+'x'.repeat(180);
            await field.fill(changed);
            await frame.locator('#memory-save').click();
            await habits.getByText(changed,{exact:true}).waitFor();
            assert.equal(await habits.locator('img').count(),0);
            assert(await frame.locator('.app-modal').evaluate(el=>el.scrollWidth<=el.clientWidth+1));
            await habits.getByRole('button',{name:en?'Delete':'删除'}).click();
            assert((await frame.locator('#memory-question').textContent()).includes(changed));
            await frame.locator('#memory-accept').click();
            await habits.getByText(changed).waitFor({state:'hidden'});
            assert.deepEqual(memories,[original]);
            const changes=calls.filter(c=>c.url.startsWith(url)&&c.method!=='GET').slice(-3);
            assert.deepEqual(changes.map(c=>[c.method,c.body]),[['POST',{value:words}],['PUT',{value:changed}],['DELETE',null]]);
            assert(changes.every(c=>c.csrf==='fixture-csrf'));
            await add.click();
            await field.fill('unsaved');
            await frame.locator('#memory-cancel').click();
            await frame.locator('#memory-accept').click();
            await add.waitFor();
            assert(await add.evaluate(el=>el===document.activeElement));
            await frame.locator('#modal-close').click();
        }
    }],
    ['F1 F2 – Settings shows the translated exit reason, including literal application output', async ({page,frame}) => {
        const reasons = [
            ['desktop_command_not_found', {command:'gedti'}, '找不到命令“gedti”。请检查启动命令，或先安装该程序。', 'Command “gedti” not found'],
            ['desktop_not_executable', {command:'/x/y'}, '“/x/y”没有执行权限。', '“/x/y” is not executable.'],
            ['desktop_library_missing', {library:'libfoo.so.1'}, '缺少共享库“libfoo.so.1”。', 'Missing shared library “libfoo.so.1”.'],
            ['desktop_exit', {exit_code:4,detail:'<b>database is locked</b>'}, '应用已退出（退出码 4）：<b>database is locked</b>', 'exited with code 4: <b>database is locked</b>'],
            ['desktop_signal', {signal:'SIGKILL'}, '应用被信号 SIGKILL 终止。', 'terminated by SIGKILL.'],
            ['desktop_no_window', {}, '应用没有打开窗口就结束了。', 'exited without opening a window.'],
        ];
        const apps = reasons.map(([code,params])=>({id:code,name:code,app_type:'desktop',status:'crashed',launch_error:{code,params}}));
        await page.route('**/api/apps',route=>route.fulfill({json:{apps}}));
        await frame.locator('#nav-apps').click();
        const errors = frame.locator('#app-list .launch-error');
        await errors.first().waitFor();
        assert.deepEqual(await errors.allTextContents(),reasons.map(r=>r[2]));
        await frame.locator('#lang-toggle').click();
        await frame.getByText('“/x/y” is not executable.').waitFor();
        (await errors.allTextContents()).forEach((text,i)=>assert(text.includes(reasons[i][3]),text));
    }],
    ['F3 – separate keyboard-accessible runtime log, silent launch and legacy mixed log on a phone', async ({page,frame}) => {
        await page.setViewportSize({width:360,height:720});
        const logs = 'application output\n' + '界'.repeat(400);
        const runtime_logs = 'W: [pulseaudio] main.c\n[INFO ivnc] Worker';
        let data = {logs,runtime_logs};
        await page.route('**/api/apps/app/logs',route=>route.fulfill({json:data}));
        const open = () => page.evaluate(()=>fixture.controller.openAppAction('logs',{appId:'app',label:'Demo'},document.getElementById('underlay')));
        const content = frame.locator('#log-content'), summary = frame.locator('#runtime-log summary');
        const runtime = frame.locator('#runtime-log .log-content');
        await open();
        await summary.waitFor();
        assert.equal(await content.textContent(),logs);
        assert.equal(await summary.textContent(),'iVnc 运行日志');
        assert(await runtime.isHidden());
        await content.focus();
        await page.keyboard.press('Tab');
        assert(await summary.evaluate(el=>document.activeElement===el));
        await page.keyboard.press('Enter');
        await runtime.waitFor();
        assert.equal(await runtime.textContent(),runtime_logs);
        for (const node of [content,runtime,frame.locator('.log-modal')]) assert(await node.evaluate(el=>el.scrollWidth<=el.clientWidth+1));
        await page.keyboard.press('Escape');
        await frame.locator('#log-modal.show').waitFor({state:'hidden'});
        data = {logs:'[iVnc] Starting application at 2026-12-29 12:00:00',runtime_logs,has_output:false,launch_error:{code:'desktop_no_window'}};
        await open();
        await content.getByText('应用本次启动没有输出。').waitFor();
        assert.match(await content.innerText(),/应用没有打开窗口就结束了/);
        assert(await runtime.isHidden());
        await frame.locator('#log-close-btn').click();
        data = {logs:'[INFO ivnc] Old log\napplication text'};
        await open();
        await content.getByText('Old log').waitFor();
        assert.equal(await content.textContent(),data.logs);
        assert(await summary.isHidden());
    }],
    ['desktop scope follows the active local app on open and keeps an explicit choice until closed', async ({page,frame}) => {
        const apps = [
            {id:'private',name:'Private',app_type:'desktop',sharing:{enabled:false},status:'running'},
            {id:'shared',name:'Shared',app_type:'desktop',sharing:{enabled:true},status:'running'},
            {id:'remote',name:'Remote',app_type:'remote',status:'running'},
            {id:'service',name:'Service',app_type:'background',status:'running'},
            {id:'stopped',name:'Stopped',app_type:'desktop',status:'stopped'},
            {id:'starting',name:'Starting',app_type:'desktop',status:'starting'},
        ];
        await page.route('**/api/apps',route=>route.fulfill({json:{apps}}));
        const reads = [];
        await page.route('**/api/console/display**',route=>{
            const id = new URL(route.request().url()).searchParams.get('app_id') || '';
            reads.push(id);
            const desktop = {width:id ? 1280 : 1920,height:720};
            return route.fulfill({json:{desktop,encoded:desktop,revision:1,scale:1,locked:false}});
        });
        await page.evaluate(()=>{ window.__ivncLocalDisplayId = () => 'private'; });
        const scope = frame.locator('#display-scope');
        const ready = async id => {
            await frame.waitForFunction(id => document.querySelector('#display-scope').value === id
                && !document.querySelector('#display-fit').disabled, id);
            assert.equal(reads.at(-1), id);
        };
        await frame.locator('#nav-settings').click();
        await ready('private');
        assert.deepEqual(await scope.locator('option').evaluateAll(opts=>opts.map(o=>o.value)), ['', 'private', 'shared']);
        await frame.locator('#display-scope + button').press('Home');
        await frame.locator('#display-scope + button').press('Enter');
        await ready('');
        const refreshed = page.waitForResponse(response=>response.url().includes('/api/console/display'));
        await frame.locator('#lang-toggle').click();
        await refreshed;
        await ready('');
        for (const [active, expected] of [['shared','shared'], ['remote',''], ['private','private'], ['','']]) {
            await page.evaluate(id=>{
                fixture.controller.minimize();
                window.__ivncLocalDisplayId = () => id;
                fixture.controller.show();
            },active);
            await ready(expected);
        }
    }],
    ['a stationary pointer keeps the keyboard choice in the scale list', async ({page,frame}) => {
        const desktop = {width:1280,height:720};
        await page.route('**/api/console/display',route=>route.fulfill({json:{desktop,encoded:desktop,scale:1}}));
        await frame.locator('#nav-settings').click();
        const scale = frame.locator('#display-scale + button:enabled');
        const third = frame.locator('#display-scale-listbox-2');
        await scale.press('Home');
        await third.hover();
        assert.equal(await scale.getAttribute('aria-activedescendant'),'display-scale-listbox-2');
        await scale.press('ArrowUp');
        await third.hover(); // Replay WebKit's pointermove at the same coordinates.
        await scale.press('Enter');
        assert.equal(await frame.locator('#display-scale').inputValue(),'1.25');
    }],
    ['desktop resolution uses the viewer, honors locks and reloads concurrent changes without retry', async ({page,frame,calls}) => {
        const writes = [];
        const main = {desktop:{width:1920,height:1080},scale:1,revision:7,locked:true};
        const base = {width:1600,height:1000,scale:163/120};
        let worker = {desktop:{width:1600,height:1000},scale:base.scale,revision:2,locked:false,base,fit:null};
        let conflict = false;
        await page.route('**/api/apps',route=>route.fulfill({json:{apps:[
            {id:'local',name:'Local',app_type:'desktop',sharing:{enabled:false},status:'running'},
            {id:'remote',name:'Remote',app_type:'remote',sharing:{enabled:true},status:'running'},
        ]}}));
        await page.route('**/api/console/overview',route=>route.fulfill({json:{display:{
            configured_width:1280,configured_height:800,configured_scale:1.25
        }}}));
        await page.route('**/api/console/display**',route=>{
            const req = route.request(), app = new URL(req.url()).searchParams.get('app_id');
            if (req.method()==='PUT') {
                const body = req.postDataJSON();
                writes.push({app,...body});
                if (conflict) {
                    worker = {...worker,revision:worker.revision+1,scale:2};
                    return route.fulfill({status:409,json:{error:'stale'}});
                }
                const {width,height,scale} = body.base ? worker.base : body;
                worker = {...worker,desktop:{width,height},scale,revision:body.revision+1,fit:body.fit || null,
                    base:body.fit ? worker.base : {width,height,scale}};
            }
            return route.fulfill({json:{...(app ? worker : main),encoded:{width:1280,height:720}}});
        });
        await page.setViewportSize({width:320,height:760});
        await frame.waitForFunction(() => innerWidth <= 320);
        await page.evaluate(()=>{
            const root = document.createElement('div');
            root.id = 'app'; root.style.setProperty('--ivnc-toolbar-height','36px'); document.body.append(root);
            Object.defineProperty(window,'devicePixelRatio',{value:2});
            Object.defineProperty(window,'visualViewport',{value:Object.assign(new EventTarget(),{width:200,height:380,scale:1.6,offsetTop:30})});
        });
        await frame.locator('#nav-settings').click();
        await wait(frame,()=>document.getElementById('display-status').textContent.includes('锁定'));
        for (const id of ['apply','fit','reset','scale','width','height']) assert(await frame.locator('#display-'+id).isDisabled());
        assert.equal(await frame.locator('#display-scope option').count(),2);
        assert.equal(await frame.locator('#display-fit').textContent(),'适配此屏幕');
        await frame.locator('#display-scope + button').press('End');
        await frame.locator('#display-scope + button').press('Enter');
        await frame.locator('#display-fit:enabled').waitFor();
        assert.equal(await frame.locator('#display-scale option').count(),10);
        assert.equal(await frame.locator('#display-scale + button').textContent(),'135.83%');
        await frame.locator('#lang-toggle').click();
        // Changing language reloads the display settings and temporarily disables the control.
        const scale = frame.getByRole('combobox',{name:'Interface scale', disabled:false});
        await scale.press('Home'); await scale.press('ArrowDown'); await scale.press('Enter');
        assert.equal(await frame.locator('#display-scale').inputValue(),'1.25');
        assert.deepEqual(writes,[]);
        assert(await frame.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
        await frame.getByRole('button',{name:'Fit to this screen'}).click();
        await frame.locator('#display-undo:enabled').waitFor();
        const fit = writes[0].fit;
        assert.match(fit,/^[A-Za-z0-9_-]{8,64}$/);
        const wantsFit = () => page.evaluate(()=>localStorage.getItem('ivnc.display-auto-fit.v1:app:local'));
        assert.deepEqual(writes[0],{app:'local',width:640,height:1448,scale:2,fit,revision:2});
        assert.equal(await wantsFit(),'1');
        assert.match(await frame.locator('#display-status').innerText(),/Device fit.*Base 1600×1000 @ 135.83%/);
        assert.equal(await page.evaluate(()=>localStorage.getItem('ivnc.display-auto-fit.v1:main')),null);
        assert.equal(await frame.locator('#display-height').inputValue(),'1448');
        await frame.locator('#display-undo').click();
        await frame.locator('#display-reset:enabled').waitFor();
        assert.deepEqual(writes[1],{app:'local',base:true,revision:3});
        assert.equal(await wantsFit(),null);
        await frame.locator('#display-fit').click();
        await frame.getByRole('button',{name:'Restore default'}).click();
        await frame.locator('#display-apply:enabled').waitFor();
        assert.deepEqual(writes[3],{app:'local',width:1280,height:800,scale:1.25,revision:5});
        assert.equal(await wantsFit(),null);
        await frame.locator('#display-fit').click();
        await frame.locator('#display-apply').click();
        await frame.locator('#display-apply:enabled').waitFor();
        assert.deepEqual(writes[5],{app:'local',width:640,height:1448,scale:2,revision:7});
        assert.equal(await wantsFit(),null);
        assert.doesNotMatch(await frame.locator('#display-status').innerText(),/Device fit/);
        conflict = true;
        await scale.press('End'); await scale.press('Enter');
        await frame.locator('#display-apply').click();
        await frame.locator('#display-apply:enabled').waitFor();
        assert.equal(writes[6].scale,3);
        assert.equal(writes.length,7);
        assert.equal(await frame.locator('#display-scale').inputValue(),'2');
        assert(await frame.locator('#display-undo').isHidden());
        assert(calls.filter(c=>c.url==='/api/console/display' && c.method==='PUT').every(c=>c.csrf==='fixture-csrf'));
    }],
    ['settings and proxy windows use proportional mobile geometry without changing desktop caps', async ({ page, url }) => {
        await page.goto(url+'?cold=1');
        await page.waitForFunction(()=>!!window.fixture);
        const waitSize=async(selector,width,height)=>{
            try{
                await page.waitForFunction(([selector,width,height])=>{
                    const node=document.querySelector(selector);
                    if(!node||node.classList.contains('minimized'))return false;
                    const rect=node.getBoundingClientRect();
                    return Math.abs(rect.width-width)<1&&Math.abs(rect.height-height)<1&&rect.left>=0&&rect.top>=0&&rect.right<=innerWidth+1&&rect.bottom<=innerHeight+1;
                },[selector,width,height]);
            }catch(error){
                const actual=await page.evaluate(selector=>{
                    const node=document.querySelector(selector);
                    if(!node)return null;
                    const rect=node.getBoundingClientRect();
                    return {width:rect.width,height:rect.height,left:rect.left,top:rect.top,right:rect.right,bottom:rect.bottom,classes:node.className,display:getComputedStyle(node).display,vars:[...document.documentElement.style].filter(name=>name.includes('console')||name.includes('overlay-center')).map(name=>[name,document.documentElement.style.getPropertyValue(name)])};
                },selector);
                throw new Error(`${error.message} actual: ${JSON.stringify(actual)}`);
            }
        };
        await page.evaluate(()=>fixture.controller.show());
        await waitSize('.web-settings-modal',1080,704);
        await page.setViewportSize({width:375,height:800});
        await waitSize('.web-settings-modal',353,592);
        await page.setViewportSize({width:1180,height:820});
        await page.evaluate(()=>{
            Object.defineProperty(navigator,'maxTouchPoints',{configurable:true,value:5});
            window.dispatchEvent(new Event('resize'));
        });
        await waitSize('.web-settings-modal',991,640);
        await page.evaluate(()=>fixture.proxyController.show());
        await waitSize('.web-console-modal:not(.web-settings-modal)',991,640);
        assert.equal(await page.evaluate(()=>document.documentElement.dataset.ivncOverlayAdaptive),'true');
    }],
    ['toolbar actions show only the latest requested dialog from a cold iframe', async ({ page, url, calls }) => {
        await page.goto(url+'?cold=1'); await page.waitForFunction(()=>!!window.fixture);
        const previous = calls.length;
        await page.evaluate(()=>{
            const origin = document.getElementById('underlay');
            fixture.controller.openAppAction('logs',{appId:'first',label:'First'},origin);
            fixture.controller.openAppAction('logs',{appId:'second',label:'Second'},origin);
            if (!document.querySelector('.web-settings-modal').classList.contains('minimized')) throw Error('settings flashed');
        });
        const frame = page.frameLocator('#settings-frame');
        await frame.locator('#log-modal.show').waitFor();
        assert.match(await frame.locator('#log-title').textContent(), /Second/);
        assert(!calls.slice(previous).some(c=>c.url==='/api/apps/first/logs' || c.url.startsWith('/api/console/')));
        assert(await frame.locator('.console-shell').isHidden());
        assert(await page.locator('.web-settings-modal > .web-terminal-header').isHidden());
        await page.mouse.click(5,5);
        await page.locator('.web-settings-modal').waitFor({state:'hidden'});
        assert.equal(await page.evaluate(()=>fixture.clicks),0);
        assert.equal(await page.evaluate(()=>document.activeElement.id),'underlay');
        await page.evaluate(()=>fixture.controller.show());
        await frame.locator('.console-shell').waitFor();
        await frame.locator('#nav-advanced').click();
        await page.route('**/api/apps/second',route=>route.fulfill({json:{id:'second',name:'Second',app_type:'background'}}));
        await page.evaluate(()=>fixture.controller.openAppAction('edit',{appId:'second',label:'Second'},document.getElementById('underlay')));
        await frame.locator('#modal.show #modal-save:enabled').waitFor();
        assert.equal(await frame.locator('#f-name').inputValue(),'Second');
        assert(await frame.locator('.console-shell').isHidden());
        await page.keyboard.press('Escape');
        await page.locator('.web-settings-modal').waitFor({state:'hidden'});
        await page.evaluate(()=>fixture.controller.show());
        await frame.locator('#section-advanced.active').waitFor();
    }],
    ['the AI button opens its settings from a cold or another page and stops the test when put away', async ({page, url}) => {
        await page.route('**/api/agent/config', route => route.fulfill({json:agentConfig}));
        await page.goto(url + '?cold=1');
        await page.waitForFunction(() => !!window.fixture);
        await page.evaluate(() => fixture.controller.openSection('agent'));
        const frame = page.frameLocator('#settings-frame');
        await frame.locator('#section-agent.active #agent-model:enabled').waitFor();
        assert(await frame.locator('#nav-agent').isVisible());
        await page.evaluate(() => { document.querySelector('#settings-frame').contentWindow.addEventListener('ivnc-console-hide', () => { fixture.putAway = true; }); });
        await page.locator('#web-console-minimize').click();
        assert(await page.evaluate(() => fixture.putAway));
        await page.evaluate(() => fixture.controller.show());
        await frame.locator('#nav-overview').click();
        await page.evaluate(() => fixture.controller.openSection('agent'));
        await frame.locator('#section-agent.active').waitFor();
        await page.route('**/api/agent/config', route => route.fulfill({status:404,body:'Not found'}));
        await page.goto(url);
        await frame.locator('#settings-password').waitFor();
        assert(await frame.locator('#nav-agent').isHidden());
    }],
    ['model settings link to AI only after the first successful configuration', async ({page,frame,url}) => {
        let config = {...agentConfig}, fail = false;
        await page.route('**/api/agent/config', route => {
            if (route.request().method() === 'PUT') {
                if (fail) {
                    fail = false;
                    return route.fulfill({status:400,json:{code:'config',error:'not configured'}});
                }
                const {key,...fields} = route.request().postDataJSON();
                Object.assign(config,fields);
                if (key !== undefined) config.key_set = !!key;
                config.configured = !!(config.base_url && config.model && config.key_set);
            }
            return route.fulfill({json:config});
        });
        await page.route('**/api/agent/test', route => route.fulfill({status:409,json:{code:'test_running',error:'busy'}}), {times:1});
        const fill = async root => {
            await root.locator('#nav-agent').click();
            await root.locator('#agent-model:enabled').waitFor();
            await root.locator('#agent-base-url').fill('https://models.example/v1');
            await root.locator('#agent-model').fill('vision');
            await root.locator('#agent-key').fill('sk-test');
        };
        const link = page.locator('#agent-start-ai'), message = page.locator('#agent-settings-message');

        // Embedded in the desktop: a link to /ai would replace the desktop.
        await fill(frame);
        await frame.locator('#agent-save').click();
        await frame.locator('#agent-settings-message').filter({hasText:'已保存'}).waitFor();
        assert.equal(await frame.locator('#agent-start-ai').count(),0);

        config = {...agentConfig};
        await page.goto(new URL('/console#agent',url).href);
        await fill(page);
        fail = true;
        await page.locator('#agent-save').click();
        await message.and(page.locator('.error')).waitFor();
        assert.equal(await link.count(),0);
        await page.locator('#agent-save').click();
        await link.waitFor();
        assert.equal(await message.textContent(),'已保存。 开始使用 AI');
        assert.equal(await link.evaluate(el => el.href),new URL('/ai',url).href);
        assert.equal(await link.getAttribute('target'),null);
        for (const width of [320,390,1280]) {
            await page.setViewportSize({width,height:800});
            await link.scrollIntoViewIfNeeded();
            assert((await link.boundingBox()).height >= 44);
            assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
        }
        await page.locator('#lang-toggle').click();
        await link.filter({hasText:'Start using AI'}).waitFor();
        // A failed test start shows its reason instead; a test alone keeps the link.
        await page.locator('#agent-test').click();
        await message.and(page.locator('.error')).waitFor();
        assert.equal(await link.count(),0);

        await page.locator('#agent-model').fill('other-vision');
        await page.locator('#agent-save').click();
        await message.filter({hasText:'Saved.'}).waitFor();
        assert.equal(await link.count(),0);
    }],
    ['a model test after the first save keeps the link to AI', async ({page,url}) => {
        const config = {...agentConfig};
        await page.route('**/api/agent/config', route => {
            if (route.request().method() === 'PUT') Object.assign(config,{base_url:'https://models.example/v1',model:'vision',key_set:true,configured:true});
            return route.fulfill({json:config});
        });
        await page.route('**/api/agent/test', route => route.fulfill({contentType:'application/x-ndjson',
            body:JSON.stringify({step:'end',ok:true,suggested:{}})+'\n'}));
        await page.goto(new URL('/console#agent',url).href);
        await page.locator('#nav-agent').click();
        await page.locator('#agent-model:enabled').waitFor();
        await page.locator('#agent-base-url').fill('https://models.example/v1');
        await page.locator('#agent-model').fill('vision');
        await page.locator('#agent-key').fill('sk-test');
        await page.locator('#agent-save').click();
        const link = page.locator('#agent-start-ai');
        await link.waitFor();
        await page.locator('#agent-test').click();
        await page.locator('.agent-settings-test').waitFor();
        await page.locator('#agent-test').filter({hasText:'测试模型'}).waitFor();
        assert(await link.isVisible());
        await page.route('**/ai', route => route.fulfill({contentType:'text/html',body:'AI page'}));
        await link.click();
        await page.waitForURL('**/ai');
    }],
    ['model test fills the better coordinates without saving and suggests only effort', async ({page,frame,calls}) => {
        await openModelSettings(page,frame,'image_pixels');
        const unit=frame.locator('#agent-coordinates'), status=frame.locator('#agent-test-status');
        assert.equal(await unit.inputValue(),'image_pixels');
        await page.route('**/api/agent/test',route=>route.fulfill(testResult({ok:true,detail:scores(5,11,'normalized')},'low')));
        await frame.locator('#agent-test').click();
        await status.filter({hasText:'坐标方式已改为0–1000 网格，保存后生效'}).waitFor();
        assert.match(await frame.locator('.agent-settings-test li[data-state=ok]').textContent(),/真实界面上 12 个按钮点中 11 个/);
        assert.equal(await unit.inputValue(),'normalized');
        assert.equal(await frame.locator('#agent-effort').inputValue(),'');
        assert(await frame.locator('#agent-save').isEnabled());
        await frame.locator('#lang-toggle').click();
        await frame.locator('.agent-settings-test li').filter({hasText:'Hit 11 of 12 buttons on real pages'}).waitFor();
        assert.match(await status.textContent(),/Coordinates changed to 0–1000 grid.*save/);
        assert.equal(await unit.inputValue(),'normalized');
        await frame.locator('#agent-suggestion').click();
        assert.equal(await frame.locator('#agent-effort').inputValue(),'low');
        assert(await frame.locator('#agent-suggestion').isHidden());
        const puts=()=>calls.filter(c=>c.url==='/api/agent/config'&&c.method==='PUT');
        assert.equal(puts().length,0);
        await frame.locator('#agent-save').click();
        await frame.locator('#agent-settings-message').filter({hasText:'Saved.'}).waitFor();
        assert.deepEqual(puts().map(c=>c.body),[{coordinates:'normalized',effort:'low'}]);
        assert.equal(await status.textContent(),'');
    }],
    ['model test keeps edits made during the request even after switching back', async ({page,frame}) => {
        await openModelSettings(page,frame,'normalized');
        const unit=frame.locator('#agent-coordinates'), effort=frame.locator('#agent-effort');
        let release;
        const pending=new Promise(resolve=>{release=resolve;});
        await page.route('**/api/agent/test',async route=>{
            await pending;
            await route.fulfill(testResult({ok:true,detail:scores(12,3,'image_pixels')},'low'));
        });
        await frame.locator('#agent-test').click();
        await frame.locator('#agent-test-status').filter({hasText:'正在测试'}).waitFor();
        await unit.selectOption('image_pixels');
        await unit.selectOption('normalized');
        await effort.fill('high');
        release();
        await frame.locator('#agent-suggestion').waitFor();
        assert.equal(await unit.inputValue(),'normalized');
        assert.equal(await effort.inputValue(),'high');
        assert.doesNotMatch(await frame.locator('#agent-test-status').textContent(),/坐标|像素|网格/);
        await frame.locator('#agent-suggestion').click();
        assert.equal(await effort.inputValue(),'low');
        assert.equal(await unit.inputValue(),'normalized');
    }],
    ['model test distinguishes a close score, missed buttons, refusal and a clear pixel win', async ({page,frame}) => {
        await openModelSettings(page,frame,'normalized');
        const unit=frame.locator('#agent-coordinates'), status=frame.locator('#agent-test-status');
        for (const [step,state,words] of [
            [{ok:true,detail:scores(11,10,'image_pixels')},'ok','12 个按钮点中 11 个'],
            [{ok:false,warning:'misses',detail:scores(4,8,'normalized')},'warning','8 个。这个模型经常点不中小按钮'],
            [{ok:false,detail:{...scores(0,0,null),reply:'Cannot click'}},'error','没有给出点击命令'],
        ]) {
            await page.route('**/api/agent/test',route=>route.fulfill(testResult(step)),{times:1});
            await frame.locator('#agent-test').click();
            await frame.locator('.agent-settings-test li[data-state='+state+']').filter({hasText:words}).waitFor();
            await frame.locator('#agent-test').filter({hasText:'测试模型'}).waitFor();
            assert.equal(await unit.inputValue(),'normalized');
            assert(await frame.locator('#agent-save').isDisabled());
            assert(await frame.locator('#agent-suggestion').isHidden());
            assert.equal(await status.textContent(),'');
        }
        await page.route('**/api/agent/test',route=>route.fulfill(testResult({ok:true,detail:scores(11,9,'image_pixels')})));
        await frame.locator('#agent-test').click();
        await status.filter({hasText:'坐标方式已改为图片像素，保存后生效'}).waitFor();
        assert.equal(await unit.inputValue(),'image_pixels');
        assert(await frame.locator('#agent-suggestion').isHidden());
        assert(await frame.locator('#agent-save').isEnabled());
    }],
    ['a failed dialog load releases the opener and retries on the next click', async ({page, url}) => {
        await page.goto(url + '?cold=1');
        await page.waitForFunction(() => !!window.fixture);
        await page.route('**/console', route => route.fulfill({status:503, contentType:'text/html', body:'Unavailable'}), {times:1});
        const open = () => page.evaluate(() => fixture.controller.openAppAction('logs', {appId:'target', label:'Target'},
            document.getElementById('underlay'), () => { fixture.loadFailed = true; }));
        await open();
        await page.waitForFunction(() => fixture.loadFailed && !fixture.controller.isOpen());
        assert.equal(await page.evaluate(() => document.activeElement.id), 'underlay');
        await open();
        const frame = page.frameLocator('#settings-frame');
        await frame.locator('#log-modal.show').waitFor();
        assert(await frame.locator('.console-shell').isHidden());
        assert.match(await frame.locator('#log-title').textContent(), /Target/);
    }],
    ['add current IP saves only the address and preserves unrelated drafts and concurrent rules', async ({page, frame, calls}) => {
        const ip = '2001:db8::4';
        const before = {enabled:false,ip_allowlist:['192.0.2.1'],client_ip:ip,covered:false,etag:'"old"',authentication_enabled:true,matches:false};
        const after = {...before,ip_allowlist:[...before.ip_allowlist,'198.51.100.5',ip],covered:true,changed:true,etag:'"new"'};
        await page.route('**/api/settings/access', route=>route.fulfill({json:before}));
        await page.route('**/api/settings/access/current-ip', route=>route.fulfill({json:after}));
        await frame.locator('#nav-advanced').click();
        await frame.locator('#access-enabled').check();
        await frame.locator('#access-rules').fill('192.0.2.1\n\ninvalid draft');
        await frame.locator('#access-add-current').click();
        await frame.locator('#access-add-current:disabled').filter({hasText:'已在白名单'}).waitFor();
        assert.equal(await frame.locator('#access-rules').inputValue(),'192.0.2.1\n\ninvalid draft\n198.51.100.5\n'+ip);
        assert(await frame.locator('#access-enabled').isChecked());
        assert(await frame.locator('#access-save').isEnabled());
        const writes=calls.filter(c=>c.url.startsWith('/api/settings/access')&&c.method!=='GET');
        assert.equal(writes.length,1); assert.equal(writes[0].method,'POST'); assert.deepEqual(writes[0].body,{});
        assert.match(await frame.locator('#access-message').textContent(), /开启免密后生效.*未保存/);
        await page.route('**/api/settings/access', route=>route.fulfill({status:412,json:{...after,etag:'"newer"',ip_allowlist:[...after.ip_allowlist,'192.0.2.8'],error:'access_changed'}}));
        await frame.locator('#access-save').click();
        await frame.locator('#access-message').filter({hasText:'请核对'}).waitFor();
        assert((await frame.locator('#access-rules').inputValue()).endsWith('\n192.0.2.8'));
    }],
    ['desktop header keeps navigation and exposes all actions without requests', async ({ page, frame, calls }) => {
        // The standalone AI chat link is not a console section.
        assert.deepEqual(await frame.locator('.nav-item[data-section]').evaluateAll(
            nodes => nodes.map(node => node.dataset.section)), ['overview', 'apps', 'settings', 'agent', 'advanced']);
        assert.equal(await frame.locator('.nav-item:not([data-section])#nav-ai').count(), 1);
        assert(await frame.locator('#settings-password').isVisible());
        assert(await frame.locator('#settings-update').isVisible());
        assert(await frame.locator('#settings-shutdown').isVisible());
        assert(await frame.locator('#signout-btn').isVisible());
        const positions = await frame.evaluate(() => ['.nav-list','#settings-password','#settings-update','#settings-shutdown','#lang-toggle','#signout-btn'].map(s => {
            const r=document.querySelector(s).getBoundingClientRect(); return {left:r.left,right:r.right,top:r.top};
        }));
        assert(positions.every((r,i) => i===0 || r.left>=positions[i-1].right));
        assert.equal(await page.locator('.web-terminal-title span').textContent(), '设置');
        assert.equal(calls.filter(c => c.method==='POST').length, 0);
    }],
    ['minimal settings needs no console page or management requests', async ({ page, url, calls }) => {
        const count=calls.length;
        await page.goto(url+'?console=0');
        const frame=page.frameLocator('#settings-frame');
        await frame.locator('#settings-password').waitFor();
        assert((await page.locator('#settings-frame').getAttribute('src')).endsWith('/settings.html'));
        await frame.locator('#settings-update').click();
        assert.match(await frame.locator('.settings-closing-apps').textContent(), /重启后会重新打开.*未保存/);
        await frame.locator('#update-cancel').click();
        await openShutdown(frame);
        assert.match(await frame.locator('.settings-closing-apps').textContent(), /下次启动 iVnc 后会重新打开.*未保存/);
        await frame.locator('#shutdown-cancel').click();
        assert(!calls.some(c=>c.url==='/api/shutdown'));
        assert(!calls.slice(count).some(c => ['/console','/console.css','/console.js'].includes(c.url) || c.url.startsWith('/api/console/') || c.url.startsWith('/api/apps')));
        assert.equal(await frame.locator('.nav-item').count(), 0);
    }],
    ['320px to desktop layouts and both languages fit without overlapping', async ({ page, frame }) => {
        for (const width of [320,375,768,1280]) {
            await page.setViewportSize({width,height:720});
            for(let language=0;language<2;language++) {
                await frame.locator('#lang-toggle').click();
                const b=await frame.evaluate(() => {
                    const nav=document.querySelector('.nav-list').getBoundingClientRect(), a=document.querySelector('#settings-actions').getBoundingClientRect();
                    return {navRight:nav.right,actionsLeft:a.left,right:a.right,width:innerWidth,scroll:document.documentElement.scrollWidth,
                        buttons:[...document.querySelectorAll('.settings-action')].map(n=>({height:n.getBoundingClientRect().height,label:n.getAttribute('aria-label')}))};
                });
                assert(b.right<=b.width+1 && b.scroll<=b.width && b.navRight<=b.actionsLeft,JSON.stringify(b));
                assert(b.buttons.every(n=>n.label && (width>760 || n.height>=44)));
            }
        }
    }],
    ['advanced settings loads on demand, preserves drafts and saves with CSRF', async ({ page, frame, calls }) => {
        let saved={enabled:false,ip_allowlist:[],client_ip:'192.168.1.20',authentication_enabled:true,matches:false};
        await page.route('**/api/settings/access',route=>{
            if(route.request().method()==='PUT') saved={...saved,...route.request().postDataJSON(),matches:true};
            return route.fulfill({json:saved});
        });
        assert(!calls.some(c=>c.url==='/api/settings/access'));
        await frame.locator('#nav-advanced').click();
        await frame.locator('#access-rules:enabled').waitFor();
        assert.equal(await frame.locator('#access-client-ip').textContent(),'192.168.1.20');
        await frame.locator('#access-enabled').check();
        await frame.locator('#access-rules').fill('192.168.1.0/24\n2001:db8::/64');
        await frame.locator('#nav-overview').click();await frame.locator('#nav-advanced').click();
        await frame.locator('#lang-toggle').click();
        assert.equal(await frame.locator('#access-rules').inputValue(),'192.168.1.0/24\n2001:db8::/64');
        assert.equal(await frame.locator('#access-title').textContent(),'Passwordless sign-in by IP');
        await frame.locator('#access-save').click();
        await frame.locator('#access-message').filter({hasText:'Saved and applied'}).waitFor();
        const request=calls.find(c=>c.url==='/api/settings/access'&&c.method==='PUT');
        assert.equal(request.csrf,'fixture-csrf');
        assert.deepEqual(request.body,{enabled:true,ip_allowlist:['192.168.1.0/24','2001:db8::/64']});
        assert(await frame.locator('#access-save').isDisabled());
    }],
    ['advanced settings reports validation lines and failed saves preserve the draft', async ({ page, frame }) => {
        await page.route('**/api/settings/access',route=>route.fulfill(route.request().method()==='GET'
            ?{json:{enabled:false,ip_allowlist:[],client_ip:'192.168.1.20',authentication_enabled:true,matches:false}}
            :{status:400,json:{error:'invalid_ip_rule',line:3}}));
        await frame.locator('#nav-advanced').click();await frame.locator('#access-rules:enabled').waitFor();
        await frame.locator('#access-enabled').check();
        await frame.locator('#access-rules').fill('192.168.1.20\n\ninvalid');
        await frame.locator('#access-save').click();
        await frame.locator('#access-message').filter({hasText:'第 3 行'}).waitFor();
        assert.equal(await frame.locator('#access-rules').inputValue(),'192.168.1.20\n\ninvalid');
        await page.route('**/api/settings/access',route=>route.fulfill({status:500,json:{error:'access_save_failed'}}));
        await frame.locator('#access-rules').fill('192.168.1.20');await frame.locator('#access-save').click();
        await frame.locator('#access-message').filter({hasText:'原有白名单继续有效'}).waitFor();
        assert.equal(await frame.locator('#access-rules').inputValue(),'192.168.1.20');
        assert(await frame.locator('#access-enabled').isChecked());
        assert.equal(await frame.locator('#access-save').isDisabled(),false);
    }],
    ['minimal settings shares advanced controls without console management requests', async ({ page, url, calls }) => {
        await page.route('**/api/settings/access',route=>route.fulfill({json:{enabled:false,ip_allowlist:[],client_ip:'::1',authentication_enabled:true,matches:false}}));
        const first=calls.length;
        await page.goto(url+'?console=0');const frame=page.frameLocator('#settings-frame');
        await frame.locator('#nav-advanced').click();await frame.locator('#access-rules:enabled').waitFor();
        assert.equal(await frame.locator('#access-client-ip').textContent(),'::1');
        assert(!calls.slice(first).some(c=>c.url.startsWith('/api/console/')||c.url.startsWith('/api/apps')));
        for(const width of [320,375,768,1280]) {
            await page.setViewportSize({width,height:720});
            assert.equal(await frame.locator('#access-rules').evaluate(el=>document.documentElement.scrollWidth>innerWidth),false);
        }
    }],
    ['virtual keyboard advanced controls exchange live settings with the parent', async ({ page, frame }) => {
        await page.route('**/api/settings/access', route => route.fulfill({status:503,json:{error:'network'}}));
        await frame.locator('#nav-advanced').click();
        await frame.locator('#vkbd-system:disabled').waitFor();
        await page.evaluate(()=>{
            fixture.vkbdMessages=[];
            window.addEventListener('message',event=>{
                if(event.data?.type==='ivnc-vkbd-setting') fixture.vkbdMessages.push({key:event.data.key,value:event.data.value});
            });
        });
        await page.evaluate(()=>document.querySelector('#settings-frame').contentWindow.postMessage({type:'ivnc-vkbd-settings',mode:'ivnc',size:'compact',opacity:30},location.origin));
        await frame.locator('#vkbd-system:enabled').waitFor();
        assert.equal(await frame.locator('#vkbd-system').isChecked(),false);
        assert.equal(await frame.locator('#vkbd-opacity').inputValue(),'30');
        assert.equal(await frame.locator('#vkbd-opacity-value').textContent(),'30%');
        await frame.locator('#vkbd-standard').click();
        await frame.locator('#vkbd-system').check();
        await frame.locator('#vkbd-opacity').evaluate(el=>{el.value='55';el.dispatchEvent(new Event('input',{bubbles:true}))});
        await page.waitForFunction(()=>fixture.vkbdMessages.length===3);
        assert.deepEqual(await page.evaluate(()=>fixture.vkbdMessages),[
            {key:'size',value:'standard'},
            {key:'mode',value:'system'},
            {key:'opacity',value:55},
        ]);
        assert.equal(await frame.locator('#vkbd-standard').getAttribute('aria-pressed'),'true');
    }],
    ['scroll speed is immediate, local and independent of failed IP settings', async ({ page, frame, calls }) => {
        await page.route('**/api/settings/access', route => route.fulfill({status:503,json:{error:'network'}}));
        await frame.locator('#nav-advanced').click();
        const slider = frame.locator('#scroll-speed');
        assert.equal(await slider.inputValue(), '1');
        assert.equal(await frame.locator('#scroll-value').textContent(), '1.0×');
        assert(await frame.locator('#scroll-reset').isDisabled());
        await slider.focus(); await slider.press('End');
        for (let i=0;i<6;i++) await slider.press('ArrowLeft');
        assert.equal(await frame.locator('#scroll-value').textContent(), '2.5×');
        assert.equal(await frame.evaluate(() => localStorage.getItem('ivnc.scroll-speed.v1')), '2.5');
        assert(await frame.locator('#access-save').isDisabled());
        assert(!calls.some(c => c.url==='/api/settings/access' && c.method==='PUT'));
        await page.reload();
        frame=page.frameLocator('#settings-frame');
        await frame.locator('#nav-advanced').click();
        assert.equal(await frame.locator('#scroll-speed').inputValue(), '2.5');
        await frame.locator('#lang-toggle').click();
        assert.equal(await frame.locator('#scroll-title').textContent(), 'Scroll speed');
        assert.match(await frame.locator('#scroll-hint').textContent(), /this browser only/);
        await frame.locator('#scroll-reset').click();
        assert.equal(await frame.locator('#scroll-speed').inputValue(), '1');
    }],
    ['toolbar hover preview switch is on by default, local and immediate', async ({ page, frame, calls }) => {
        await page.route('**/api/settings/access', route => route.fulfill({status:503,json:{error:'network'}}));
        await frame.locator('#nav-advanced').click();
        const toggle = frame.locator('#hover-preview-enabled');
        assert.equal(await toggle.isChecked(), true);
        assert.equal(await frame.evaluate(() => localStorage.getItem('ivnc.toolbar-hover-preview.v1')), null);
        await toggle.uncheck();
        assert.equal(await frame.evaluate(() => localStorage.getItem('ivnc.toolbar-hover-preview.v1')), 'false');
        assert(await frame.locator('#access-save').isDisabled());
        assert(!calls.some(c => c.url==='/api/settings/access' && c.method==='PUT'));
        await page.reload();
        frame=page.frameLocator('#settings-frame');
        await frame.locator('#nav-advanced').click();
        assert.equal(await frame.locator('#hover-preview-enabled').isChecked(), false);
        await frame.locator('#lang-toggle').click();
        assert.equal(await frame.locator('#hover-preview-title').textContent(), 'Toolbar');
        assert.match(await frame.locator('#hover-preview-label').textContent(), /live preview/i);
        await frame.locator('#hover-preview-enabled').check();
        assert.equal(await page.evaluate(() => localStorage.getItem('ivnc.toolbar-hover-preview.v1')), 'true');
    }],
    ['scroll speed synchronizes across settings tabs without overwriting an IP draft', async ({ page, frame, context, url }) => {
        await page.route('**/api/settings/access', route => route.fulfill({json:{enabled:false,ip_allowlist:[],authentication_enabled:true}}));
        await frame.locator('#nav-advanced').click(); await frame.locator('#access-rules:enabled').waitFor();
        await frame.locator('#access-enabled').check(); await frame.locator('#access-rules').fill('192.168.1.0/24');
        const other=await context.newPage();
        try {
            await other.route('**/auth/session',route=>route.fulfill({json:{enabled:true,authenticated:true,kind:'session',csrf:'fixture-csrf'}}));
            await other.goto(new URL('/settings.html',url).href); await other.locator('#nav-advanced').click();
            await other.locator('#scroll-speed').focus(); await other.locator('#scroll-speed').press('End');
            await frame.locator('#scroll-value').filter({hasText:'4.0×'}).waitFor();
            assert.equal(await frame.locator('#access-rules').inputValue(), '192.168.1.0/24');
            assert.equal(await frame.locator('#access-save').isDisabled(), false);
            for (const width of [320,375,768,1280]) {
                await page.setViewportSize({width,height:720});
                assert.equal(await frame.locator('#scroll-speed').evaluate(el=>document.documentElement.scrollWidth>innerWidth),false);
            }
        } finally { await other.close(); }
    }],
    ['password validation and failed submission keep native input and CSRF', async ({ page, frame, calls }) => {
        await page.route('**/api/change-password', route => route.fulfill({status:403,json:{error:'<img src=x onerror=alert(1)>'}}));
        await openPassword(frame);
        assert.match(await frame.locator('.pwd-dialog .settings-hint').textContent(), /重启后仍有效。忘记密码.*配置文件/);
        await frame.locator('#pwd-new').fill('abc'); await frame.locator('#pwd-confirm').fill('abc');
        await frame.locator('#pwd-ok').click(); assert.match(await frame.locator('#pwd-msg').textContent(),/4/);
        await frame.locator('#pwd-new').fill('password'); await frame.locator('#pwd-confirm').fill('different');
        await frame.locator('#pwd-ok').click(); assert.match(await frame.locator('#pwd-msg').textContent(),/不一致/);
        assert.equal(calls.filter(c=>c.url==='/api/change-password').length,0);
        await frame.locator('#pwd-new').fill('输入🙂password'); await frame.locator('#pwd-confirm').fill('输入🙂password');
        await frame.locator('#pwd-confirm').press('Enter');
        await wait(frame,()=>document.querySelector('#pwd-msg').textContent.includes('<img'));
        assert.equal(await frame.locator('#pwd-msg img').count(),0);
        const request=calls.find(c=>c.url==='/api/change-password');
        assert.equal(request.csrf,'fixture-csrf'); assert.equal(request.body.new_password,'输入🙂password');
        assert.equal(await frame.locator('#pwd-ok').isDisabled(),false);
    }],
    ['Escape, backdrop and parent clicks dismiss only the child and restore focus', async ({ page, frame }) => {
        for (const method of ['escape','backdrop','parent']) {
            await openPassword(frame);
            await frame.locator('#pwd-new').evaluate(el=>el.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',isComposing:true,bubbles:true,cancelable:true})));
            assert.equal(await frame.locator('#pwd-new').count(),1);
            if(method==='escape') await frame.locator('#pwd-new').press('Escape');
            else if(method==='backdrop') await frame.locator('.settings-dialog-bg').click({position:{x:2,y:2}});
            else await page.mouse.click(2,2);
            await closed(frame);
            assert(await page.locator('.web-settings-modal').isVisible());
            assert(await frame.locator('#settings-password').evaluate(el=>document.activeElement===el));
            assert.equal(await page.evaluate(()=>fixture.clicks),0);
            assert.equal(await page.evaluate(()=>document.documentElement.hasAttribute('data-ivnc-modal-blocked')),false);
        }
    }],
    ['password change refuses the public default and permits retry', async ({ page, frame }) => {
        await page.route('**/api/change-password', route => {
            assert.equal(route.request().postDataJSON().new_password, 'mypasswd');
            return route.fulfill({status:400, json:{error:'default_password_forbidden'}});
        });
        await openPassword(frame);
        await frame.locator('#pwd-new').fill('mypasswd'); await frame.locator('#pwd-confirm').fill('mypasswd');
        await frame.locator('#pwd-ok').click();
        await frame.locator('#pwd-msg').filter({hasText:'不能使用公开的默认密码'}).waitFor();
        assert(await frame.locator('#pwd-new').isEditable());
    }],
    ['password save failure explains storage errors and unlocks the form for retry', async ({ page, frame, calls }) => {
        let release;
        const gate=new Promise(resolve=>{release=resolve});
        await page.route('**/api/change-password',async route=>{await gate;await route.fulfill({status:500,json:{error:'password_save_failed'}})});
        try {
            await openPassword(frame); await frame.locator('#pwd-new').fill('test-password'); await frame.locator('#pwd-confirm').fill('test-password');
            await frame.locator('#pwd-ok').click(); await locked(frame);
            await frame.evaluate(()=>{document.querySelector('form.settings-dialog').requestSubmit();window.__ivncConsoleDialogState.dismiss(window.__ivncConsoleDialogState.id)});
            await frame.evaluate(()=>document.querySelector('#add-app-btn').click());
            await page.mouse.click(2,2); await page.keyboard.press('Escape');
            await page.evaluate(()=>fixture.controller.minimize());
            assert(await page.locator('.web-settings-modal').isVisible());
            assert(await page.locator('#web-console-minimize').isDisabled());
            assert(await frame.locator('#pwd-cancel').isDisabled());
            assert.equal(calls.filter(c=>c.url==='/api/change-password').length,1);
            release(); await unlocked(frame);
            assert.match(await frame.locator('#pwd-msg').textContent(), /原密码仍有效.*磁盘空间.*写入权限.*basic_auth_password.*重启/);
            assert(await frame.locator('#pwd-new').isEditable());
            assert(await frame.locator('#pwd-ok').isEnabled());
            assert.equal(await page.locator('#web-console-minimize').isDisabled(),false);
            await frame.locator('#pwd-cancel').click(); await closed(frame);
        } finally { release(); }
    }],
    ['each open checks the version and shows local times and safe links at 320px in both languages', async ({page,frame,calls}) => {
        await page.setViewportSize({width:320,height:720});
        const checks = () => calls.filter(c=>c.url==='/api/version').length;
        assert.equal(checks(),0);
        let reply;
        await page.route('**/api/version', route=>route.fulfill(reply));
        const line = frame.locator('#upgrade-version[role=status]');
        let count = 0;
        for (const zh of [true,false]) {
            if (!zh) await frame.locator('#lang-toggle').click();
            for (const [response,expected] of [
                [{json:newVersion}, zh ? '有新版本：12月30日 00:29。当前版本：12月29日 23:41。' : /New version.*Dec 30.*00:29.*Current version.*Dec 29.*23:41/],
                [{json:sameVersion}, zh ? '已是最新版本（12月29日 23:41）。' : /up to date.*Dec 29.*23:41/],
                [{json:{...newVersion,current:null,current_date:null,has_update:null,changes_url:null}}, zh ? '最新版本：12月30日 00:29。无法确定当前版本是否更旧。' : /Latest version.*00:29.*older/],
                [{json:{...newVersion,latest:null,latest_date:null,has_update:null,changes_url:null}}, zh ? '暂时无法检查新版本，仍可升级。' : /Unable to check.*still upgrade/],
                [{status:503,json:sameVersion}, zh ? '暂时无法检查' : 'Unable to check'],
                [{json:{...newVersion,changes_url:newVersion.changes_url+'"><script>'}}, zh ? '有新版本' : 'New version'],
            ]) {
                reply = response;
                await openUpdate(frame);
                await line.filter({hasText:expected}).waitFor();
                assert.equal(checks(),++count);
                assert.equal(await frame.locator('#upgrade-latest').isDisabled(),response.json===sameVersion && !response.status);
                const link = line.locator('a');
                if (response.json===newVersion) {
                    assert.equal(await link.textContent(),zh?'查看改动':'View changes');
                    assert.equal(await link.getAttribute('href'),newVersion.changes_url);
                    assert.equal(await link.getAttribute('target'),'_blank');
                    assert.equal(await link.getAttribute('rel'),'noopener noreferrer');
                } else assert.equal(await link.count(),0);
                assert(await frame.locator('.update-dialog').evaluate(el=>el.scrollWidth<=el.clientWidth));
                await frame.locator('#update-cancel').click(); await closed(frame);
            }
        }
        assert(!calls.some(c=>c.method==='POST'||c.method==='WS'));
    }],
    ['a late up-to-date result clears upgrade and proxy controls and leaves restart working', async ({page,frame,calls}) => {
        let reply;
        await page.route('**/api/version',route=>{reply=()=>route.fulfill({json:sameVersion});});
        await page.route('**/api/restart',route=>route.fulfill({json:{ok:true}}));
        await openUpdate(frame);
        assert.equal(await frame.locator('#upgrade-version').textContent(),'正在检查新版本…');
        await frame.locator('#upgrade-latest').check();
        await frame.locator('#upgrade-use-proxy').check();
        await frame.locator('#upgrade-proxy').selectOption('custom');
        const ok = frame.locator('#update-ok');
        assert.equal(await ok.textContent(),'升级并重启');
        await ok.hover(); await page.mouse.down();
        await reply();
        await frame.locator('#upgrade-latest:disabled').waitFor();
        await ok.hover(); await page.mouse.up();
        assert(await ok.isEnabled(), 'releasing the old upgrade button must not submit a restart');
        assert(!await frame.locator('#upgrade-latest').isChecked());
        assert(await frame.locator('#upgrade-proxy-options').isHidden());
        assert(await frame.locator('#upgrade-custom-proxy').isDisabled());
        assert.equal(await ok.textContent(),'重启服务');
        await ok.click();
        await frame.locator('#update-logs').filter({hasText:'重启请求已发送'}).waitFor();
        assert.equal(calls.filter(c=>c.url==='/api/restart').length,1);
        assert(!calls.some(c=>c.method==='WS'));
    }],
    ['slow version checks abort on close, never block restart and cannot change a submitted upgrade', async ({page,frame,handleUpgrade}) => {
        await frame.locator('#lang-toggle').click();
        await page.clock.install();
        await frame.evaluate(()=>{
            const original = window.fetch;
            window.fetch = (url,options) => {
                if (url!=='/api/version') return original(url,options);
                window.versionSignal = options.signal;
                return new Promise((resolve,reject)=>{
                    options.signal.addEventListener('abort',()=>reject(options.signal.reason));
                    window.replyVersion = data=>resolve(new Response(JSON.stringify(data)));
                });
            };
        });
        await openUpdate(frame);
        await page.clock.runFor(11000);
        assert.equal(await frame.locator('#upgrade-version').textContent(),'Checking for updates…');
        await frame.locator('#update-cancel').click(); await closed(frame);
        assert(await frame.evaluate(()=>window.versionSignal.aborted));
        await page.route('**/api/restart',route=>route.fulfill({status:500,json:{error:'restart-only'}}));
        await openUpdate(frame); await frame.locator('#update-ok').click();
        await frame.locator('#update-logs').filter({hasText:'restart-only'}).waitFor();
        await frame.locator('#update-cancel').click(); await closed(frame);
        handleUpgrade(()=>{});
        await openUpdate(frame); await frame.locator('#upgrade-latest').check();
        await frame.locator('#update-ok').click(); await locked(frame);
        await frame.evaluate(data=>window.replyVersion(data),sameVersion);
        await page.clock.runFor(100);
        assert(await frame.locator('#upgrade-latest').isChecked());
        assert.equal(await frame.locator('#update-ok').textContent(),'Upgrade and restart');
    }],
    ['restart defaults to no upgrade and HTTP failure unlocks the dialog', async ({ page, frame, calls }) => {
        await page.route('**/api/restart',route=>route.fulfill({status:500,json:{error:'restart refused'}}));
        await openUpdate(frame);
        assert.equal(await frame.locator('#upgrade-latest').isChecked(),false);
        assert.equal(calls.filter(c=>c.url==='/api/restart').length,0);
        await frame.locator('#update-ok').click();
        await wait(frame,()=>document.querySelector('#update-logs').textContent.includes('restart refused'));
        await unlocked(frame);
        assert.equal(calls.filter(c=>c.url==='/api/restart').length,1);
        assert.equal(calls.find(c=>c.url==='/api/restart').csrf,'fixture-csrf');
        await frame.locator('#update-cancel').click(); await closed(frame);
    }],
    ['restart and shutdown name local apps without moving actions or focus', async ({ page, frame, calls }) => {
        const names = ['<b>Editor</b>', 'Backup', 'Browser', 'Mail', 'Notes', 'Music', 'Seventh', 'Eighth'];
        const apps = names.map((name, i) => ({id:String(i), name, app_type:i===1?'background':'desktop',
            status:i===2?'starting':'running'}));
        let gate;
        await page.route('**/api/apps', async route => {
            await gate;
            await route.fulfill({json:{apps}});
        });
        // The longest version text can arrive before or after the app names.
        let versionGate;
        await page.route('**/api/version', async route => {
            await versionGate;
            await route.fulfill({json:newVersion});
        });
        const geometry = () => frame.evaluate(() => {
            const dialog = document.querySelector('.settings-dialog');
            const buttons = dialog.querySelector('.settings-dialog-buttons').getBoundingClientRect();
            return {x:buttons.x, y:buttons.y, focus:document.activeElement.id,
                fits:dialog.scrollWidth <= dialog.clientWidth && buttons.right <= innerWidth && buttons.bottom <= innerHeight};
        });
        for (const zh of [true, false]) {
            if (!zh) await frame.locator('#lang-toggle').click();
            for (const width of [360, 1280]) {
                await page.setViewportSize({width,height:800});
                await frame.waitForFunction(small => (innerWidth <= 360) === small, width === 360);
                for (const [type, open, versionFirst] of [['update', openUpdate, true], ['update', openUpdate, false], ['shutdown', openShutdown]]) {
                    let release, releaseVersion;
                    gate = new Promise(resolve => { release = resolve; });
                    versionGate = new Promise(resolve => { releaseVersion = resolve; });
                    await open(frame);
                    const block = frame.locator('.settings-closing-apps');
                    assert.equal(await block.textContent(), '');
                    const before = await geometry();
                    assert.equal(before.focus, type === 'update' ? 'upgrade-latest' : 'shutdown-cancel');
                    assert(before.fits);
                    const versionArrives = async () => {
                        releaseVersion();
                        await frame.locator('#upgrade-version a').waitFor();
                        assert.deepEqual(await geometry(), before);
                    };
                    if (versionFirst) await versionArrives();
                    release();
                    await block.locator('strong').waitFor();
                    const text = await block.textContent();
                    assert(text.includes(zh ? '未保存的内容会丢失' : 'Unsaved changes will be lost'));
                    assert(text.includes(type === 'update'
                        ? (zh ? '重启后会重新打开' : 'reopen after the restart')
                        : (zh ? '下次启动 iVnc 后会重新打开' : 'reopen the next time you start iVnc')));
                    assert.equal(await block.locator('strong').textContent(),
                        names.slice(0,6).join(zh?'、':', ') + (zh?' 等 8 个应用':' and 2 more'));
                    assert.equal(await block.locator('b').count(), 0);
                    assert.deepEqual(await geometry(), before);
                    if (versionFirst === false) await versionArrives();
                    await frame.locator(`#${type}-cancel`).click(); await closed(frame);
                }
            }
        }
        assert(!calls.some(c=>c.method==='POST' || c.method==='WS'));
    }],
    ['service dialogs omit the warning when no local app is running and reread on open', async ({page,frame}) => {
        const apps = [
            {id:'builtin-miao', name:'Miao', app_type:'background', status:'running'},
            {id:'elsewhere', name:'Remote', app_type:'remote', status:'running'},
            {id:'tool', name:'CLI', app_type:'cli', status:'running'},
            {id:'editor', name:'Editor', app_type:'desktop', status:'stopped'},
            {id:'service', name:'Service', app_type:'background', status:'crashed'},
        ];
        await page.route('**/api/apps', route => route.fulfill({json:{apps}}));
        await openShutdown(frame);
        await frame.locator('.settings-closing-apps').waitFor({state:'hidden'});
        await frame.locator('#shutdown-cancel').click(); await closed(frame);
        apps[3].status = 'running';
        await openUpdate(frame);
        await frame.locator('.settings-closing-apps strong').waitFor();
        await frame.locator('#upgrade-latest').check();
        assert.equal(await frame.locator('.settings-closing-apps strong').textContent(), 'Editor');
    }],
    ['service dialogs fall back on failure and abort a stalled list after three seconds', async ({page,frame}) => {
        await page.route('**/api/apps', route => route.fulfill({status:503, body:'unavailable'}));
        await openUpdate(frame);
        const block = frame.locator('.settings-closing-apps');
        await block.filter({hasText:'运行中的本机应用'}).waitFor();
        assert.match(await block.textContent(), /会被关闭，重启后会重新打开，未保存的内容会丢失。/);
        await frame.locator('#update-cancel').click(); await closed(frame);
        await frame.locator('#lang-toggle').click();
        await page.clock.install();
        await frame.evaluate(() => {
            const original = window.fetch;
            window.fetch = (url, options) => url !== '/api/apps' ? original(url, options) :
                Promise.resolve(new Response(new ReadableStream({
                    start(controller) { options.signal.addEventListener('abort', () => {
                        window.appsAborted = true;
                        controller.error(new DOMException('Aborted','AbortError'));
                    }); },
                })));
        });
        await openShutdown(frame);
        assert.equal(await block.textContent(), '');
        await page.clock.runFor(3001);
        assert.equal(await frame.evaluate(() => window.appsAborted), true);
        assert.match(await block.textContent(), /close and reopen the next time you start iVnc.*unsaved changes will be lost/);
        assert(await frame.locator('#shutdown-cancel').evaluate(el => document.activeElement === el));
    }],
    ['shutdown cancellation never sends a request and dismisses only the confirmation', async ({ page, frame, calls }) => {
        for (const method of ['cancel','escape','backdrop','parent']) {
            await openShutdown(frame);
            assert(await frame.locator('#shutdown-cancel').evaluate(el=>document.activeElement===el));
            assert.match(await frame.locator('.shutdown-dialog').textContent(),/断开当前连接.*手动启动服务/);
            if(method==='cancel') await frame.locator('#shutdown-cancel').click();
            else if(method==='escape') await frame.locator('#shutdown-cancel').press('Escape');
            else if(method==='backdrop') await frame.locator('.shutdown-overlay').click({position:{x:2,y:2}});
            else await page.mouse.click(2,2);
            await closed(frame);
            assert(await page.locator('.web-settings-modal').isVisible());
            assert(await frame.locator('#settings-shutdown').evaluate(el=>document.activeElement===el));
            assert.equal(calls.filter(c=>c.url==='/api/shutdown').length,0);
        }
        await frame.locator('#lang-toggle').click(); await openShutdown(frame);
        assert.equal(await frame.locator('#settings-dialog-title').textContent(),'Shut down');
        assert.equal(await frame.locator('#shutdown-ok').textContent(),'Confirm shutdown');
    }],
    ['shutdown confirms once, locks pending operations and never polls for a restart', async ({ page, frame, calls }) => {
        let release;const gate=new Promise(resolve=>{release=resolve});
        await page.route('**/api/shutdown',async route=>{await gate;await route.fulfill({status:202,json:{ok:true,mode:'shutdown'}})});
        try {
            await openShutdown(frame);
            assert.equal(calls.filter(c=>c.url==='/api/shutdown').length,0);
            await frame.locator('#shutdown-ok').click();await locked(frame);
            await frame.evaluate(()=>document.querySelector('form.shutdown-dialog').requestSubmit());
            await page.mouse.click(2,2);await page.keyboard.press('Escape');
            await page.evaluate(()=>fixture.controller.minimize());
            assert(await page.locator('.web-settings-modal').isVisible());
            assert(await frame.locator('#shutdown-cancel').isDisabled());
            assert.equal(calls.filter(c=>c.url==='/api/shutdown').length,1);
            assert.equal(calls.find(c=>c.url==='/api/shutdown').csrf,'fixture-csrf');
            assert.equal(calls.find(c=>c.url==='/api/shutdown').method,'POST');
            release();await unlocked(frame);
            assert.match(await frame.locator('#shutdown-msg').textContent(),/请求已接受/);
            assert(await frame.locator('#shutdown-ok').isHidden());
            await frame.evaluate(()=>document.querySelector('form.shutdown-dialog').requestSubmit());
            assert.equal(calls.filter(c=>c.url==='/api/shutdown').length,1);
            assert.equal(calls.filter(c=>['/health','/api/restart','/api/upgrade/ws'].includes(c.url)).length,0);
            await frame.locator('#shutdown-cancel').click();await closed(frame);
        } finally { release(); }
    }],
    ['shutdown HTTP and connection failures unlock without claiming success', async ({ page, frame, calls }) => {
        for (const mode of ['http','connection']) {
            await page.route('**/api/shutdown',route=>mode==='http'?route.fulfill({status:503,json:{error:'<b>shutdown unavailable</b>'}}):route.abort('failed'));
            await openShutdown(frame);await frame.locator('#shutdown-ok').click();
            await wait(frame,()=>!window.__ivncConsoleDialogState.locked && !!document.querySelector('#shutdown-msg').textContent);
            assert.match(await frame.locator('#shutdown-msg').textContent(),mode==='http'?/shutdown unavailable/:/无法确认关机结果/);
            assert.equal(await frame.locator('#shutdown-msg b').count(),0);
            assert.equal(await frame.locator('#shutdown-msg').evaluate(el=>el.classList.contains('success')),false);
            assert.equal(await frame.locator('#shutdown-ok').isDisabled(),false);
            await frame.locator('#shutdown-cancel').click();await closed(frame);
        }
        assert.equal(calls.filter(c=>c.url==='/api/shutdown').length,2);
    }],
    ['shutdown requires a complete and valid acknowledgment before displaying acceptance', async ({ page, frame }) => {
        for (const reply of [
            {status:200,json:{ok:true,mode:'shutdown'}},
            {status:202,json:{ok:false}},
            {status:202,contentType:'application/json',body:'{"ok":true'},
        ]) {
            await page.route('**/api/shutdown',route=>route.fulfill(reply));
            await openShutdown(frame);await frame.locator('#shutdown-ok').click();await unlocked(frame);
            assert.match(await frame.locator('#shutdown-msg').textContent(),/无法确认关机结果/);
            assert.equal(await frame.locator('#shutdown-msg').evaluate(el=>el.classList.contains('success')),false);
            assert.equal(await frame.locator('#shutdown-ok').isDisabled(),false);
            await frame.locator('#shutdown-cancel').click();await closed(frame);
        }
    }],
    ['shutdown timeout and page teardown release the request and modal shield', async ({ page, frame }) => {
        await page.route('**/api/shutdown',()=>{});
        await page.clock.install();await openShutdown(frame);await frame.locator('#shutdown-ok').click();await locked(frame);
        await page.clock.runFor(15001);await unlocked(frame);
        assert.match(await frame.locator('#shutdown-msg').textContent(),/无法确认关机结果/);
        await frame.locator('#shutdown-cancel').click();await closed(frame);
        await openShutdown(frame);await frame.locator('#shutdown-ok').click();await locked(frame);
        await frame.evaluate(()=>window.dispatchEvent(new PageTransitionEvent('pagehide',{persisted:false})));
        assert.equal(await frame.locator('.settings-dialog-bg').count(),0);
        assert.equal(await page.evaluate(()=>document.documentElement.hasAttribute('data-ivnc-modal-blocked')),false);
    }],
    ['shutdown response body remains covered by timeout and page teardown', async ({ page, frame }) => {
        await frame.evaluate(()=>{
            const previous=window.fetch;
            window.fetch=(url,options)=>{
                if(url!=='/api/shutdown')return previous(url,options);
                return Promise.resolve(new Response(new ReadableStream({
                    start(controller){options.signal.addEventListener('abort',()=>{window.shutdownBodyAborted=true;controller.error(new DOMException('Aborted','AbortError'))},{once:true})},
                }),{status:202,headers:{'Content-Type':'application/json'}}));
            };
        });
        await page.clock.install();await openShutdown(frame);await frame.locator('#shutdown-ok').click();await locked(frame);
        await page.clock.runFor(15001);await unlocked(frame);
        assert.match(await frame.locator('#shutdown-msg').textContent(),/无法确认关机结果/);
        assert.equal(await frame.evaluate(()=>window.shutdownBodyAborted),true);
        await frame.locator('#shutdown-cancel').click();await closed(frame);
        await frame.evaluate(()=>{window.shutdownBodyAborted=false});
        await openShutdown(frame);await frame.locator('#shutdown-ok').click();await locked(frame);
        await frame.evaluate(()=>window.dispatchEvent(new PageTransitionEvent('pagehide',{persisted:false})));
        assert.equal(await frame.evaluate(()=>window.shutdownBodyAborted),true);
        assert.equal(await frame.locator('.settings-dialog-bg').count(),0);
    }],
    ['upgrade starts only after confirmation and final restart error is not success', async ({ frame, calls, handleUpgrade }) => {
        let socket,opened=0;
        handleUpgrade(ws=>{socket=ws;opened++});
        await openUpdate(frame); await frame.locator('#upgrade-latest').check();
        assert.match(await frame.locator('#update-ok').textContent(),/升级/); assert.equal(opened,0);
        await frame.locator('#update-ok').click(); await locked(frame);
        await wait(frame,()=>document.querySelector('#update-info').hidden);
        for(let attempt=0;!socket&&attempt<100;attempt++) await new Promise(resolve=>setTimeout(resolve,20));
        assert(socket,await frame.locator('#update-logs').textContent());
        socket.send(JSON.stringify({step:10,total_steps:10,level:'info',message:'restarting'}));
        socket.send(JSON.stringify({step:10,total_steps:10,level:'error',message:'restart failed'}));
        socket.close(1000,'fixture');
        await unlocked(frame);
        assert.equal(opened,1); assert.match(await frame.locator('#update-logs').textContent(),/restart failed/);
        assert.equal(calls.filter(c=>c.url==='/health').length,0);
        await frame.locator('#update-cancel').click(); await closed(frame);
    }],
    ['upgrade proxy controls appear on demand and inactive custom input cannot block restart', async ({ page, frame, calls }) => {
        await openUpdate(frame);
        assert.equal(await frame.locator('#upgrade-use-proxy').isVisible(),false);
        await frame.locator('#upgrade-latest').check();
        assert(await frame.locator('#upgrade-use-proxy').isVisible());
        assert.equal(await frame.locator('#upgrade-use-proxy').isChecked(),false);
        assert.equal(await frame.locator('#upgrade-proxy').isVisible(),false);
        await frame.locator('#upgrade-use-proxy').check();
        assert.equal(await frame.locator('#upgrade-proxy').inputValue(),'https://sina.dev/');
        assert.equal(await frame.locator('#upgrade-custom-proxy').isVisible(),false);
        await frame.locator('#upgrade-proxy').selectOption('custom');
        assert(await frame.locator('#upgrade-custom-proxy').isVisible());
        assert.equal(await frame.locator('#upgrade-custom-proxy').evaluate(el=>el.required),true);
        await frame.locator('#upgrade-use-proxy').uncheck();
        assert(await frame.locator('#upgrade-custom-proxy').isDisabled());
        await frame.locator('#upgrade-use-proxy').check();
        await frame.locator('#upgrade-latest').uncheck();
        assert(await frame.locator('#upgrade-custom-proxy').isDisabled());
        assert.equal(calls.filter(c=>c.method==='WS'||c.url==='/api/restart').length,0);
        await page.route('**/api/restart',route=>route.fulfill({status:500,json:{error:'restart-only'}}));
        await frame.locator('#update-ok').click(); await unlocked(frame);
        assert.match(await frame.locator('#update-logs').textContent(),/restart-only/);
        assert.equal(calls.filter(c=>c.url==='/api/restart').length,1);
        assert.equal(calls.filter(c=>c.method==='WS').length,0);
    }],
    ['upgrade uses the chosen proxy and safely encodes normalized custom addresses', async ({ frame, calls, handleUpgrade }) => {
        for (const [choice,address,expected] of [
            ['https://sina.dev/',null,'https://sina.dev/'],
            ['https://httptunnel.top/gh/',null,'https://httptunnel.top/gh/'],
            ['custom',' proxy.example:8443/gh ','https://proxy.example:8443/gh/'],
            ['custom','http://127.0.0.1:8080/代理/','http://127.0.0.1:8080/%E4%BB%A3%E7%90%86/'],
        ]) {
            let requestUrl;
            handleUpgrade((ws,request)=>{
                requestUrl=new URL(request.url,'http://localhost');
                ws.send(JSON.stringify({step:3,total_steps:10,level:'error',message:'fixture download stopped'})); ws.close(1000);
            });
            await openUpdate(frame); await frame.locator('#upgrade-latest').check(); await frame.locator('#upgrade-use-proxy').check();
            await frame.locator('#upgrade-proxy').selectOption(choice);
            if(address) await frame.locator('#upgrade-custom-proxy').fill(address);
            await frame.locator('#update-ok').click();
            await wait(frame,()=>document.querySelector('#update-logs').textContent.includes('fixture download stopped')); await unlocked(frame);
            assert.equal(requestUrl.searchParams.get('github_proxy'),expected);
            await frame.locator('#update-cancel').click(); await closed(frame);
        }
        assert.equal(calls.filter(c=>c.method==='WS').length,4);
        assert.equal(calls.filter(c=>c.url==='/api/restart').length,0);
    }],
    ['invalid custom proxies stay editable and never start an upgrade', async ({ frame, calls }) => {
        await openUpdate(frame); await frame.locator('#upgrade-latest').check(); await frame.locator('#upgrade-use-proxy').check();
        await frame.locator('#upgrade-proxy').selectOption('custom');
        for(const value of ['ftp://proxy.example/','https://user:password@proxy.example/','https://proxy.example/?token=secret','https://proxy.example/#part','https://proxy.example/some path','https://proxy.example/'+'代'.repeat(230)]) {
            await frame.locator('#upgrade-custom-proxy').fill(value); await frame.locator('#update-ok').click();
            assert(await frame.locator('#upgrade-proxy-message').isVisible());
            assert.match(await frame.locator('#upgrade-proxy-message').textContent(),/HTTP\(S\)/);
            await unlocked(frame); assert(await frame.locator('#update-info').isVisible());
        }
        assert.equal(calls.filter(c=>c.method==='WS'||c.url==='/api/restart').length,0);
        await frame.locator('#upgrade-use-proxy').uncheck();
        assert.equal(await frame.locator('#upgrade-proxy-message').isVisible(),false);
    }],
    ['unchecked proxy uses the existing automatic route even after entering a custom proxy', async ({ frame, handleUpgrade }) => {
        let requestUrl;
        handleUpgrade((ws,request)=>{
            requestUrl=new URL(request.url,'http://localhost');
            ws.send(JSON.stringify({step:3,total_steps:10,level:'error',message:'automatic route'})); ws.close(1000);
        });
        await openUpdate(frame); await frame.locator('#upgrade-latest').check(); await frame.locator('#upgrade-use-proxy').check();
        await frame.locator('#upgrade-proxy').selectOption('custom'); await frame.locator('#upgrade-custom-proxy').fill('https://proxy.example/');
        await frame.locator('#upgrade-use-proxy').uncheck(); await frame.locator('#update-ok').click();
        await wait(frame,()=>document.querySelector('#update-logs').textContent.includes('automatic route')); await unlocked(frame);
        assert.equal(requestUrl.search,'');
    }],
    ['upgrade proxy form fits narrow screens and both settings pages', async ({ page, frame, url }) => {
        for(const minimal of [false,true]) {
            if(minimal) {
                await page.goto(url+'?console=0'); await page.frameLocator('#settings-frame').locator('#settings-update').waitFor();
                frame=page.frames().find(f=>new URL(f.url()).pathname==='/settings.html');
            }
            if(await frame.locator('#lang-toggle').textContent()==='中文') await frame.locator('#lang-toggle').click();
            await page.setViewportSize({width:320,height:600});
            await openUpdate(frame); await frame.locator('#upgrade-latest').check(); await frame.locator('#upgrade-use-proxy').check();
            await frame.locator('#upgrade-proxy').selectOption('custom');
            const bounds=await frame.evaluate(()=>{
                const dialog=document.querySelector('.update-dialog');
                return {width:dialog.clientWidth,scroll:dialog.scrollWidth};
            });
            assert(bounds.scroll<=bounds.width,JSON.stringify(bounds));
            await frame.locator('#update-ok').scrollIntoViewIfNeeded();
            const button=await frame.locator('#update-ok').boundingBox();
            assert(button.x>=0 && button.x+button.width<=320 && button.y>=0 && button.y+button.height<=600,JSON.stringify(button));
            await frame.locator('#update-cancel').click(); await closed(frame);
            await frame.locator('#lang-toggle').click(); await openUpdate(frame); await frame.locator('#upgrade-latest').check();
            assert.match(await frame.locator('#upgrade-proxy-options').textContent(),/Use a GitHub proxy/);
            await frame.locator('#update-cancel').click(); await closed(frame);
        }
    }],
    ['an incomplete upgrade socket cannot be reported as successful', async ({ frame, calls, handleUpgrade }) => {
        handleUpgrade(ws=>{ws.send(JSON.stringify({step:2,total_steps:10,level:'info',message:'downloading'}));ws.close(1000)});
        await openUpdate(frame); await frame.locator('#upgrade-latest').check(); await frame.locator('#update-ok').click();
        await unlocked(frame);
        assert.match(await frame.locator('#update-logs').textContent(),/无法确认/);
        assert.equal(calls.filter(c=>c.url==='/health').length,0);
    }],
    ['a stalled upgrade unlocks after its inactivity timeout', async ({ page, frame, handleUpgrade }) => {
        handleUpgrade(()=>{});
        await page.clock.install();
        await openUpdate(frame); await frame.locator('#upgrade-latest').check(); await frame.locator('#update-ok').click();
        await locked(frame); await page.clock.runFor(120001); await unlocked(frame);
        assert.match(await frame.locator('#update-logs').textContent(),/无法确认/);
        assert.equal(await page.locator('#web-console-minimize').isDisabled(),false);
        await frame.locator('#update-cancel').click(); await closed(frame);
    }],
    ['successful upgrade tolerates a recovered warning and leaves navigation to the desktop', async ({ page, frame, calls, handleUpgrade }) => {
        handleUpgrade(ws=>{
            for(const entry of [{step:0,level:'error',message:'state save warning'},{step:1,level:'success',message:'continuing'},
                {step:10,level:'info',message:'restarting'},{step:10,level:'success',message:'restart triggered'}]) ws.send(JSON.stringify({...entry,total_steps:10}));
            ws.close(1000);
        });
        await openUpdate(frame); await frame.locator('#upgrade-latest').check();
        await frame.locator('#update-ok').click();
        await wait(frame,()=>document.querySelector('#update-logs').textContent.includes('服务已恢复。'));
        assert(await frame.locator('#update-cancel').isEnabled());
        await frame.locator('#update-cancel').click();
        assert.equal(await frame.locator('.update-dialog').count(),0);
        assert(calls.some(c=>c.url==='/health'));
    }],
    ['software keyboard and pinch keep settings within the visible work area', async ({ page, frame }) => {
        await page.setViewportSize({width:375,height:800}); await openPassword(frame);
        await page.evaluate(()=>{
            fixture.originalViewport=window.visualViewport;fixture.layoutEvents=0;
            window.addEventListener('ivnc-overlay-layout',()=>fixture.layoutEvents++);
            const visual=Object.assign(new EventTarget(),{width:375,height:360,offsetLeft:0,offsetTop:10,scale:1});
            Object.defineProperty(window,'visualViewport',{configurable:true,value:visual});fixture.originalViewport.dispatchEvent(new Event('resize'));
        });
        const bounds=await page.locator('.web-settings-modal').boundingBox();
        assert(bounds.y>=10 && bounds.y+bounds.height<=370,JSON.stringify(bounds));
        await frame.locator('#pwd-ok').scrollIntoViewIfNeeded();
        const button=await frame.locator('#pwd-ok').boundingBox();
        assert(button.y>=10 && button.y+button.height<=370,JSON.stringify(button));
        assert.equal(await page.evaluate(()=>fixture.layoutEvents),1,'visible resize should update overlay geometry when no terminal drag is active');
        await page.evaluate(()=>{Object.assign(visualViewport,{height:150,offsetTop:30,scale:2});fixture.originalViewport.dispatchEvent(new Event('scroll'))});
        assert.deepEqual(await page.locator('.web-settings-modal').boundingBox(),bounds);
        assert.equal(await page.evaluate(()=>fixture.layoutEvents),1,'pinch zoom must not recalculate overlay geometry');
        await page.evaluate(()=>{
            const terminal=document.createElement('div');terminal.className='web-terminal-modal web-terminal-floating window-interacting';document.body.appendChild(terminal);
            Object.assign(visualViewport,{height:320,offsetTop:10,scale:1});fixture.originalViewport.dispatchEvent(new Event('resize'));
        });
        assert.equal(await page.evaluate(()=>fixture.layoutEvents),1,'keyboard layout must not cancel terminal dragging');
        await page.evaluate(()=>{document.querySelector('.window-interacting').remove();window.dispatchEvent(new Event('ivnc-floating-window-gesture-end'))});
        assert.equal(await page.evaluate(()=>fixture.layoutEvents),2,'deferred keyboard layout applies after terminal dragging ends');
    }],
    ['disabled authentication hides account actions while preserving service controls', async ({ page, url, state }) => {
        state.enabled=false; await page.goto(url+'?console=0');
        const frame=page.frameLocator('#settings-frame'); await frame.locator('#settings-update').waitFor();
        assert.equal(await frame.locator('#settings-password').isVisible(),false);
        assert.equal(await frame.locator('#signout-btn').isVisible(),false);
        await frame.locator('#settings-update').click(); await frame.locator('#update-cancel').click();
        assert(await frame.locator('#settings-shutdown').isVisible());
        await openShutdown(frame);await frame.locator('#shutdown-cancel').click();
    }],
    ['password success immediately redirects the top document and other tabs', async ({ page, frame, context, url }) => {
        const other=await context.newPage();
        await other.route('**/auth/session',route=>route.fulfill({json:{enabled:true,authenticated:true,kind:'session',csrf:'fixture-csrf'}}));
        await other.goto(new URL('/settings.html',url).href);await other.locator('#settings-password').waitFor();
        await frame.locator('#lang-toggle').click();
        await page.route('**/api/change-password',route=>route.fulfill({json:{ok:true}}));
        await openPassword(frame); await frame.locator('#pwd-new').fill('new-password');await frame.locator('#pwd-confirm').fill('new-password');
        assert.match(await frame.locator('.pwd-dialog .settings-hint').textContent(), /survives restarts.*server configuration file/);
        await frame.locator('#pwd-ok').click(); await page.waitForURL(/\/auth\/login/);await other.waitForURL(/\/auth\/login/);
    }],
    ['leaving a locked operation cleans up its socket and modal shield', async ({ page, frame, handleUpgrade }) => {
        handleUpgrade(()=>{});
        await openUpdate(frame);await frame.locator('#upgrade-latest').check();await frame.locator('#update-ok').click();await locked(frame);
        await frame.evaluate(()=>window.dispatchEvent(new PageTransitionEvent('pagehide',{persisted:false})));
        assert.equal(await frame.locator('.settings-dialog-bg').count(),0);
        assert.equal(await page.evaluate(()=>document.documentElement.hasAttribute('data-ivnc-modal-blocked')),false);
        assert.equal(await page.locator('#web-console-minimize').isDisabled(),false);
    }],
];

await test('settings actions',async t=>{
    const work=mkdtempSync(path.join(tmpdir(),'ivnc-settings-test-'));
    const server=await createServer({configFile:false,root,cacheDir:path.join(work,'vite'),logLevel:'error',optimizeDeps:{noDiscovery:true,include:[]},server:{host:'127.0.0.1',port:0,hmr:false},plugins:[{name:'settings-fixture',configureServer(s){s.middlewares.use((req,res,next)=>{
        const url=req.url.split('?')[0];
        if(url==='/__settings'||url==='/console'||url==='/auth/login'||url==='/proxy/') {
            res.setHeader('Content-Type','text/html; charset=utf-8');
            return res.end(url==='/__settings'?fixture:url==='/console'?readFileSync(path.join(root,'console.html'),'utf8'):url==='/proxy/'?'<p>Proxy fixture</p>':'<p>Sign in</p>');
        }
        next();
    })}}]});
    const sockets=new WebSocketServer({noServer:true});
    let upgradeHandler=()=>{};
    try {
        await server.listen();const url=`http://127.0.0.1:${server.httpServer.address().port}/__settings`;
        server.httpServer.on('upgrade',(request,socket,head)=>{
            if(new URL(request.url,'http://localhost').pathname!=='/api/upgrade/ws')return;
            sockets.handleUpgrade(request,socket,head,ws=>{ws.on('error',()=>{});upgradeHandler(ws,request)});
        });
        for(const name of (process.env.BROWSERS||'chromium,webkit').split(',')) await t.test(name,async t=>{
            const browser=await engines[name].launch({headless:true,...(name==='chromium'&&process.env.CHROME_BIN?{executablePath:process.env.CHROME_BIN}:{})});
            try { for(const [title,run] of cases) await t.test(title,async()=>{
                const context=await browser.newContext({viewport:{width:1280,height:800},locale:'zh-CN',timezoneId:'Asia/Shanghai'});
                const page=await context.newPage(),errors=[],calls=[],state={enabled:true};
                context.setDefaultTimeout(7000);
                page.on('pageerror',error=>errors.push(error.message));
                page.on('websocket',socket=>calls.push({url:new URL(socket.url()).pathname,method:'WS'}));
                page.on('request',request=>{const u=new URL(request.url());if(u.pathname.startsWith('/api/')||u.pathname.startsWith('/console')||u.pathname==='/health')calls.push({url:u.pathname,method:request.method(),csrf:request.headers()['x-ivnc-csrf'],body:u.pathname.includes('/skills/') ? request.postData() : request.postDataJSON()})});
                await page.route('**/auth/session',route=>route.fulfill({json:{enabled:state.enabled,authenticated:true,kind:state.enabled?'session':'anonymous',csrf:'fixture-csrf'}}));
                await page.route('**/api/**',route=>route.fulfill({json:{apps:[],metrics:{},version:{},display:{},settings:{}}}));
                await page.route('**/health',route=>route.fulfill({json:{ok:true}}));
                try {
                    await page.goto(url);
                    await page.frameLocator('#settings-frame').locator('#settings-password').waitFor();
                    const child=page.frames().find(f=>new URL(f.url()).pathname==='/console');
                    upgradeHandler=()=>{throw Error('Upgrade started without confirmation')};
                    await run({page,frame:child,context,calls,state,url,handleUpgrade:handler=>{upgradeHandler=handler}});
                    assert.deepEqual(errors,[]);
                } catch(error) { error.message += `\nBrowser errors: ${JSON.stringify(errors)}\nRequests: ${JSON.stringify(calls.map(c=>[c.method,c.url]))}`;throw error; }
                finally { await context.close(); }
            }); } finally { await browser.close(); }
        });
    } finally { for(const socket of sockets.clients)socket.terminate();sockets.close();await server.close();rmSync(work,{recursive:true,force:true}); }
});
