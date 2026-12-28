// Test host only. IVNC_BIN=target/release/ivnc [REMOTE_SMOKE_TLS=1] node scripts/file_download_smoke.mjs
import assert from 'node:assert/strict';
import { createHash, randomBytes } from 'node:crypto';
import { execFileSync, spawnSync } from 'node:child_process';
import { createReadStream, linkSync, mkdirSync, mkdtempSync, readFileSync, rmSync,
    statSync, symlinkSync, truncateSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const tls = process.env.REMOTE_SMOKE_TLS === '1';
// Node reads its extra trust roots at startup. Give A and the API client
// the same private certificate, without disabling certificate verification.
if (tls && !process.env.IVNC_DOWNLOAD_TEST_CA) {
    const dir = mkdtempSync(path.join(tmpdir(), 'ivnc-download-cert-'));
    const cert = path.join(dir, 'cert.pem'), key = path.join(dir, 'key.pem');
    let status;
    try {
        execFileSync('openssl', ['req','-x509','-newkey','rsa:2048','-nodes','-days','1','-subj','/CN=localhost',
            '-addext','subjectAltName=IP:127.0.0.1,DNS:localhost','-addext','basicConstraints=critical,CA:FALSE',
            '-out',cert,'-keyout',key], {stdio:'ignore'});
        status = spawnSync(process.execPath,[process.argv[1]], {stdio:'inherit',env:{...process.env,
            IVNC_DOWNLOAD_TEST_CA:'1', NODE_EXTRA_CA_CERTS:cert, IVNC_REMOTE_CA_FILE:cert,
            IVNC_TLS_CERT_FILE:cert, IVNC_TLS_KEY_FILE:key}}).status;
    } finally { rmSync(dir,{recursive:true,force:true}); }
    process.exit(status ?? 1);
}
const { startFixture,cleanupFixture,work,chrome,chromium,wait,api,manager,desktop,remote,password } =
    await import('./app_view_fixture.mjs');

const MiB = 1024 ** 2;
const login = randomBytes(18).toString('hex');
const basic = { Authorization:'Basic ' + Buffer.from('user:' + login).toString('base64') };
const downloads = (server,id) => path.join(server.env.IVNC_HOME,'apps',id,'home','Downloads');
const view = async (server,id) => server.base + (await api(server.base,'/api/apps/' + id + '/view','POST')).url;
const fileUrl = (base,name) => base + 'api/downloads/file?id=' + Buffer.from(name).toString('base64url');
const digest = bytes => createHash('sha256').update(bytes).digest('hex');
const sparse = (file,size) => { writeFileSync(file,''); truncateSync(file,size); };
async function signIn(page, server) {
    const response = await page.request.post(server.base+'/auth/login', {
        headers:{Origin:server.base},data:{username:'user',password:login},
    });
    assert(response.ok());
    return (await response.json()).csrf;
}
async function hashStream(body) {
    const hash = createHash('sha256');
    for await (const bytes of body) hash.update(bytes);
    return hash.digest('hex');
}
async function get(url,headers={},status=200,method='GET') {
    const response = await fetch(url,{headers,method,redirect:'manual'});
    assert.equal(response.status,status,url);
    return response;
}
async function denied(url,headers={}) {
    const r = await fetch(url,{headers,redirect:'manual'});
    assert([400,401,403,404,410].includes(r.status),url + ' returned ' + r.status);
    assert(!/private-other-app|secret contents/.test(await r.text()));
}
async function interrupted(url,headers,revoke) {
    const response = await get(url,headers);
    const reader = response.body.getReader();
    assert(!(await reader.read()).done);
    await revoke();
    const started = Date.now();
    const result = await Promise.race([
        (async () => {
            try { while (!(await reader.read()).done) { /* drain queued data */ } }
            catch { return 'aborted'; }
            return 'complete';
        })(),
        delay(2000,'timeout',{ref:false}),
    ]);
    assert.equal(result,'aborted');
    console.log('PASS interrupted in',Date.now()-started,'ms');
}
async function nativeDownload(page,expected,name) {
    const [download] = await Promise.all([page.waitForEvent('download'),page.locator('.download-action').click()]);
    assert.equal(download.suggestedFilename(),name);
    assert.equal(await hashStream(createReadStream(await download.path())),expected);
}
async function resume(url,data,serverFile) {
    const head = await get(url,basic,200,'HEAD');
    const tag = head.headers.get('etag');
    assert.match(tag,/^"[0-9a-f]{64}"$/);
    assert.equal(+head.headers.get('content-length'),data.length);
    assert.equal(head.headers.get('accept-ranges'),'bytes');
    assert.equal(head.headers.get('content-type'),'application/octet-stream');
    assert.equal(head.headers.get('x-content-type-options'),'nosniff');
    assert.equal(head.headers.get('content-encoding'),null);
    assert.match(head.headers.get('cache-control'),/no-store/);
    assert.match(head.headers.get('content-disposition'),/^attachment; .*filename\*=UTF-8''/);
    const reader = (await get(url,basic)).body.getReader();
    const hash = createHash('sha256');
    let offset = 0;
    while (offset < data.length / 2) {
        const {value} = await reader.read();
        hash.update(value);
        offset += value.length;
    }
    await reader.cancel();
    const headers = {...basic, Range:'bytes=' + offset + '-', 'If-Range':tag};
    const rest = await get(url,headers,206);
    assert.equal(rest.headers.get('content-range'),`bytes ${offset}-${data.length-1}/${data.length}`);
    for await (const part of rest.body) hash.update(part);
    assert.equal(hash.digest('hex'),digest(data));
    const invalid = await get(url,{...basic,Range:'bytes=' + data.length + '-'},416);
    assert.equal(invalid.headers.get('content-range'),'bytes */' + data.length);
    writeFileSync(serverFile,'new version');
    await delay(1100);
    const changed = await get(url,headers);
    assert.notEqual(changed.headers.get('etag'),tag);
    assert.equal(await changed.text(),'new version');
}

let browser,cdp;
try {
    await startFixture();
    const A = await manager('A',undefined,{input:'file_transfers=["upload"]',login});
    const B = await manager('B',undefined,{tls,login});
    const source = await desktop(B.base,0,{sharing:true,media:true});
    const disabled = await desktop(A.base,1,{sharing:true});
    const mirror = await remote(A.base,B.base,source,'Remote Chrome');
    const blocked = await remote(B.base,A.base,disabled,'Uploads only');
    for (const pathA of [downloads(A,disabled),path.join(A.env.IVNC_HOME,'Desktop')]) {
        mkdirSync(pathA,{recursive:true});
        writeFileSync(path.join(pathA,'existing'),'secret contents');
    }
    const dir = downloads(B,source);
    const other = path.join(B.env.IVNC_HOME,'Desktop');
    mkdirSync(other,{recursive:true});
    const privateDir = downloads(B,'builtin-chrome');
    mkdirSync(privateDir,{recursive:true});
    writeFileSync(path.join(privateDir,'private-other-app'),'secret contents');
    writeFileSync(path.join(other,'private-desktop'),'secret contents');
    writeFileSync(path.join(dir,'existing'),'existing');
    const app = await view(A,mirror), local = await view(B,source);
    const auth = await api(B.base,`/remote/v1/apps/${source}/authenticate`,'POST',{password});
    const bearer = { Authorization:'Bearer ' + auth.token };
    const direct = B.base + '/remote/v1/apps/' + source + '/data/';
    browser = await chromium.launch({executablePath:chrome,headless:true,env:A.env});
    const main = await browser.newPage({ignoreHTTPSErrors:tls});
    const relay = await browser.newPage();
    const csrf = await signIn(relay,A);
    await signIn(main,B);
    await main.goto(B.base);
    await relay.goto(A.base);
    await main.waitForFunction(() => window.__ivncWebRTC?._send_channel?.readyState === 'open');
    await relay.locator(`#taskbar [data-app-id="${mirror}"]`).click();
    await relay.waitForFunction(() => document.querySelector('.app-stream.active iframe')?.contentWindow.__ivncWebRTC?._send_channel?.readyState === 'open');
    await relay.locator('#download-btn').waitFor();
    await delay(1300);
    for (const p of [main,relay]) assert.equal(await p.locator('.download-notice').count(),0);
    const port = readFileSync(path.join(work,'chrome-0','DevToolsActivePort'),'utf8').split('\n')[0];
    cdp = await chromium.connectOverCDP('http://127.0.0.1:' + port);
    const chromePage = cdp.contexts()[0].pages()[0];
    const session = await cdp.newBrowserCDPSession();
    await session.send('Browser.setDownloadBehavior',{behavior:'allow',downloadPath:dir});
    const name = '中文 # 100% 😀 ' + 'a'.repeat(177) + '.txt';
    assert.equal(Buffer.byteLength(name),200);
    const sha = digest(Buffer.alloc(3*MiB,65));
    await chromePage.evaluate(name => {
        const a = document.createElement('a');
        a.download = name;
        a.href = URL.createObjectURL(new Blob([new Uint8Array(3*1024*1024).fill(65)]));
        a.click();
    },name);
    await wait('Chrome file',() => statSync(path.join(dir,name)).size === 3*MiB);
    const complete = Date.now();
    await Promise.all([main,relay].map(p => p.locator('.download-action').waitFor({timeout:2500})));
    assert(Date.now()-complete <= 2500);
    for (const p of [main,relay]) await nativeDownload(p,sha,name);
    await relay.setInputFiles('#globalFileInput',{name:'upload.txt',mimeType:'text/plain',buffer:Buffer.from('sent')});
    await wait('upload',() => statSync(path.join(dir,'upload.txt')).size === 4);
    await delay(1500);
    for (const p of [main,relay]) assert.equal(await p.locator('.download-notice').count(),0);
    await main.reload();
    await main.waitForFunction(() => window.__ivncWebRTC?._send_channel?.readyState === 'open');
    await delay(1300);
    assert.equal(await main.locator('.download-notice').count(),0);
    console.log('PASS Chrome save, desktop and embedded notices, native names and SHA-256, quiet upload and reconnect');

    for (const bad of ['.hidden','a.part','b.partial','c.crdownload','d.download','empty']) writeFileSync(path.join(dir,bad),bad==='empty'?'':'bad');
    symlinkSync(path.join(privateDir,'private-other-app'),path.join(dir,'soft'));
    linkSync(path.join(other,'private-desktop'),path.join(dir,'hard'));
    execFileSync('mkfifo',[path.join(dir,'pipe')]);
    mkdirSync(path.join(dir,'sub'));
    const quoted = '空 格 " # % 😀.txt';
    writeFileSync(path.join(dir,quoted),'quoted');
    const large=path.join(dir,'large');
    sparse(large,5*1024*MiB);
    await delay(1500);
    const privateUrl = fileUrl(B.base+'/','private-other-app')+'&app=builtin-chrome';
    assert.equal(await (await get(privateUrl,basic)).text(),'secret contents');
    await denied(privateUrl,bearer);
    await denied(B.base+'/remote/v1/apps/builtin-chrome/data/api/downloads',bearer);
    for (const [base,headers] of [[app,basic],[direct,bearer],[local,basic]]) {
        const listing = await (await get(base+'api/downloads',headers)).json();
        assert(listing.folders);
        assert.deepEqual(listing.files.map(f=>f.name).sort(),[name,'existing','upload.txt',quoted,'large'].sort());
        const response = await get(fileUrl(base,quoted),headers);
        assert.equal(decodeURIComponent(response.headers.get('content-disposition').split("UTF-8''")[1]),quoted);
        assert.equal(await response.text(),'quoted');
        for (const bad of ['soft','hard','pipe','sub','private-other-app','..','../existing','%2e%2e%2fexisting','a\0b','a.part','empty']) {
            await denied(fileUrl(base,bad),{...headers,'x-ivnc-remote':'0'});
        }
        await denied(fileUrl(base,'existing')+'&app=builtin-chrome',headers);
        await denied(fileUrl(base,'private-other-app')+'&app=builtin-chrome',headers);
        await denied(base+'api/downloads/file?id=YQ%2Fb',headers);
        await denied(base+'api%2Fdownloads',headers);
        const tail = await get(fileUrl(base,'large'),{...headers,Range:'bytes=-5'},206);
        assert.equal((await tail.arrayBuffer()).byteLength,5);
    }
    const off = await view(B,blocked);
    const offSource = '/remote/v1/apps/' + disabled;
    const token = await api(A.base,offSource+'/authenticate','POST',{password});
    for (const [base,headers] of [[A.base+'/',basic],[await view(A,disabled),basic],[off,basic],
        [A.base+offSource+'/data/',{Authorization:'Bearer '+token.token}]]) {
        assert.notEqual((await (await get(base+'ws-config',headers)).json()).download,1);
        await denied(base+'api/downloads',headers);
        await denied(fileUrl(base,'existing'),headers);
    }
    const offPage = await browser.newPage({ignoreHTTPSErrors:tls});
    await signIn(offPage,B);
    await offPage.goto(off);
    await offPage.locator('#upload-btn').waitFor();
    assert.equal(await offPage.locator('#download-btn').count(),0);
    await offPage.close();
    console.log('PASS isolation and source policy in both directions');

    const data=randomBytes(100*MiB);
    const serverFile=path.join(dir,'resume.bin');
    writeFileSync(serverFile,data);
    const gb=path.join(other,'one-gb');
    sparse(gb,1024*MiB);
    await delay(1100);
    const url=fileUrl(app,'resume.bin');
    assert.equal(await hashStream((await get(url,basic)).body),digest(data));
    await resume(url,data,serverFile);
    const expected=await hashStream(createReadStream(gb));
    const before=Date.now();
    assert.equal(await hashStream((await get(fileUrl(B.base+'/','one-gb'),basic)).body),expected);
    console.log('PASS 100 MiB relay, Range, If-Range, replacement and 1 GiB desktop SHA-256 in',Date.now()-before,'ms');

    const bytes=fileUrl(app,'large');
    const cookie=(await relay.context().cookies(A.base)).map(c=>c.name+'='+c.value).join('; ');
    await interrupted(bytes,{Cookie:cookie},async()=>{
        assert((await relay.request.post(A.base+'/auth/logout',{headers:{Origin:A.base,'x-ivnc-csrf':csrf}})).ok());
    });
    await denied(bytes,{Cookie:cookie});
    await interrupted(bytes,basic,()=>api(A.base,'/api/apps/'+mirror+'/stop','POST'));
    await denied(bytes,basic);
    await api(A.base,'/api/apps/'+mirror+'/start','POST');
    const next=await wait('restarted mirror',()=>view(A,mirror));
    const policy='/api/apps/'+source+'/sharing';
    await interrupted(fileUrl(next,'large'),basic,()=>api(B.base,policy,'PUT',{enabled:true,password:password+'-changed'}));
    await denied(direct+'api/downloads',bearer);
    await denied(fileUrl(direct,'large'),bearer);
    const renewed=await api(B.base,`/remote/v1/apps/${source}/authenticate`,'POST',{password:password+'-changed'});
    await interrupted(fileUrl(direct,'large'),{Authorization:'Bearer '+renewed.token},()=>api(B.base,policy,'PUT',{enabled:false}));
    await interrupted(fileUrl(local,'large'),basic,async()=>truncateSync(large,0));
    console.log('PASS logout, relay stop, password change, share closure and truncation');
} finally {
    await cdp?.close().catch(()=>{});
    await browser?.close();
    await cleanupFixture();
}
