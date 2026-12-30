// node bench.mjs <ivnc binary> <out dir> <scenario json>; runs as root inside two private namespaces.
import { spawn, execFileSync } from 'node:child_process';
import { mkdirSync, openSync, writeFileSync, readFileSync, rmSync } from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
const here = import.meta.dirname, [bin, out, spec] = process.argv.slice(2), sc = JSON.parse(spec || '{}');
const phases = sc.phases || [['still', 8], ['scroll', 20], ['still', 10]];
if (!process.env.WN_CHILD) { rmSync(out, { recursive: true, force: true }); mkdirSync(out, { recursive: true }); }
const env = { ...process.env, IVNC_CHROME_DEBUG_PORT: '9322', RUST_LOG: sc.log || 'info', HOME: path.join(out, 'home') };
for (const [k, d] of Object.entries({ IVNC_HOME: 'ivnc', XDG_RUNTIME_DIR: 'run', XDG_CONFIG_HOME: 'cfg', XDG_CACHE_HOME: 'cache', XDG_DATA_HOME: 'data', HOME: 'home' })) {
  env[k] = path.join(out, d); mkdirSync(env[k], { mode: 0o700, recursive: true });
}
const kids = [];
const run = (ns, name, cmd, args) => { const fd = openSync(path.join(out, name + '.log'), 'a'); const k = spawn('ip', ['netns', 'exec', ns, cmd, ...args], { env, stdio: ['ignore', fd, fd] }); kids.push(k); return k; };
const sh = (...a) => execFileSync('bash', [path.join(here, 'net.sh'), ...a.map(String)], { stdio: 'pipe' }).toString();
const until = async (name, fn, ms = 60000) => { const end = Date.now() + ms; let err; while (Date.now() < end) { try { const v = await fn(); if (v) return v; } catch (e) { err = e; } await delay(100); } throw Error('timeout ' + name + ' ' + (err || '')); };
// Reach into the namespaces with curl; CDP uses socat-like node children sharing the namespace.
if (!process.env.WN_CHILD) {
  try { sh('down'); } catch {} sh('up'); sh('rate', 'none', 1, 0);
  const child = (ns, role) => spawn('ip', ['netns', 'exec', ns, process.execPath, import.meta.filename, bin, out, spec || '{}'], { env: { ...env, WN_CHILD: role }, stdio: ['ignore', 'inherit', 'inherit', 'ipc'] });
  mkdirSync(out, { recursive: true });
  const log = {}; let ready, failed;
  if (sc.fast) sh('fast');
  const srv = child('wn-srv', 'srv'), cli = child('wn-cli', 'cli'), fast = sc.fast ? child('wn-fast', 'fast') : null;
  const waitMsg = (k, type) => new Promise((ok, no) => { const f = m => { if (m.type === type) { k.off('message', f); ok(m); } }; k.on('message', f); k.once('exit', c => no(Error('child exit ' + c + ' before ' + type))); });
  const keysSeen = []; srv.on('message', m => { if (m.type === 'key') keysSeen.push(m); });
  const views = [{ name: fast ? 'slow' : 'only', kid: cli }, ...(fast ? [{ name: 'fast', kid: fast }] : [])];
  for (const v of views) { v.samples = []; v.sent = []; v.kid.on('message', m => { if (m.type === 'samples') v.samples.push(...m.samples); if (m.type === 'sent') v.sent.push(m); }); }
  let code = 0;
  try {
    await waitMsg(srv, 'up'); const pageReady = waitMsg(srv, 'page'); const shape = r => sh('rate', r.kbit ?? 'none', r.delay ?? 1, r.queue ?? 200, r.up ?? 'none');
    // early: load the page and connect on the shaped link instead of shaping an open connection.
    if (sc.early) { shape(sc.net || {}); } const opened = Date.now();
    for (const v of views) v.kid.send({ type: 'open' }); await Promise.all([pageReady, ...views.map(v => waitMsg(v.kid, 'playing'))]);
    console.log('opened in', ((Date.now() - opened) / 1000).toFixed(1), 's');
    if (!sc.early) { await delay(3000); shape(sc.net || {}); } await delay(sc.settle ?? 3000);
    const marks = []; for (const v of views) v.kid.send({ type: 'start', typing: v.name !== 'slow' });
    for (const [mode, secs, net, arg] of phases) { if (net && !net.wave) shape(net); srv.send({ type: 'mode', mode }); marks.push({ mode, net, at: Date.now() });
      if (arg?.sh) execFileSync('bash', ['-c', arg.sh], { cwd: out });
      if (mode === 'upload' || mode === 'leave') views[0].kid.send({ type: mode, sizes: arg?.sizes });
      // wave: the round trip wanders like on a mobile network (one-way ms, a new value every 200 ms).
      const end = Date.now() + secs * 1000; for (let i = 0; Date.now() < end; i++) { if (net?.wave) sh('delay', net.wave[i % net.wave.length]); await delay(Math.min(200, Math.max(0, end - Date.now()))); } }
    marks.push({ mode: 'end', at: Date.now() });
    const ends = await Promise.all(views.map(v => { v.kid.send({ type: 'stop' }); return waitMsg(v.kid, 'stopped'); }));
    const q = (a, p) => a.length ? a.slice().sort((x, y) => x - y)[Math.min(a.length - 1, Math.floor(a.length * p))] : null;
    const report = views.flatMap(({ name, samples, sent }, vi) => marks.slice(0, -1).map((m, i) => {
      const to = marks[i + 1].at, inside = samples.filter(s => s.at >= m.at + 1000 && s.at < to);
      // Lag of what the viewer sees: age of the newest picture, sampled 20 times a second.
      const lag = inside.map(s => s.lag), ks = sent.filter(k => k.at >= m.at && k.at < to);
      const input = [], echo = [];
      for (const k of ks) { const r = keysSeen.find(s => s.n === k.n && s.t >= k.at - 5 && s.t < k.at + 60000); if (r) input.push(r.t - k.at); const e = samples.find(s => s.keys === k.n && s.at >= k.at && s.at < k.at + 60000); if (e) echo.push(e.at - k.at); }
      // Seconds until the picture stays younger than 600 ms, and until the rate first reaches 6 Mbit/s.
      const late = inside.filter(s => s.lag > 600).at(-1), all = samples.filter(s => s.at >= m.at && s.at < to);
      const quick = all.find((s, j) => { const p = all.findLast(q => q.at <= s.at - 1000); return p && (s.bytes - p.bytes) * 8 / (s.at - p.at) / 1000 >= 6; });
      return { view: name, mode: m.mode, net: m.net?.wave ? { wave: 1, ...sc.net } : m.net || sc.net, settle_s: late ? +((late.at - m.at) / 1000).toFixed(1) : 0, to_6m_s: quick ? +((quick.at - m.at) / 1000).toFixed(1) : null, lag_p50: q(lag, .5), lag_p95: q(lag, .95), lag_max: q(lag, 1), keys: ks.length, input_p50: q(input, .5), input_max: q(input, 1), input_lost: ks.length - input.length, echo_p50: q(echo, .5), echo_max: q(echo, 1), echo_lost: ks.length - echo.length, fps: +(new Set(inside.map(s => s.frames)).size && ((inside.at(-1).frames - inside[0].frames) / ((inside.at(-1).at - inside[0].at) / 1000))).toFixed(1), mbps: +(((inside.at(-1)?.bytes - inside[0]?.bytes) * 8) / (inside.at(-1)?.at - inside[0]?.at) / 1000).toFixed(2), bad: ends[vi].bad };
    }));
    writeFileSync(path.join(out, 'raw.json'), JSON.stringify({ sc, marks, views: views.map(({ name, samples, sent }) => ({ name, samples, sent })), keysSeen, ends }));
    writeFileSync(path.join(out, 'report.json'), JSON.stringify(report, null, 1));
    console.table(report.map(({ net, ...r }) => ({ net: net ? `${net.kbit ?? '-'}k/${net.wave ? 'wave' : (net.delay ?? 1) * 2 + 'ms'}` : '-', ...r })));
    if (sc.upload || phases.some(p => p[3])) console.log('upload', JSON.stringify(ends[0].upload), 'sent', ends[0].sha256, 'arrived', execFileSync('bash', ['-c', `find '${out}' -name 'bench-upload*' -exec stat -c '%y %s' {} + -exec sha256sum {} +; date`]).toString().trim() || 'nothing');
    for (const [i, v] of views.entries()) console.log(v.name, 'reconnects', ends[i].reconnects, 'state', ends[i].state, 'badge', ends[i].badge);
  } catch (e) { console.error(e); code = 1; } finally { for (const k of [srv, cli, fast].filter(Boolean)) { try { k.send({ type: 'quit' }); } catch {} } await delay(1500); try { sh('down'); } catch {} process.exit(code); }
}
const spawnLogged = (name, cmd, args) => { const fd = openSync(path.join(out, name + '.log'), 'a'); const k = spawn(cmd, args, { env, stdio: ['ignore', fd, fd] }); kids.push(k); return k; };
async function cdp(port) {
  const page = await until('cdp ' + port, async () => (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find(t => t.type === 'page'));
  const ws = new WebSocket(page.webSocketDebuggerUrl); await new Promise((a, b) => { ws.onopen = a; ws.onerror = b; });
  let id = 0; const wait = new Map(); ws.onmessage = e => { const m = JSON.parse(e.data), p = wait.get(m.id); if (p) { wait.delete(m.id); m.error ? p[1](Error(m.error.message)) : p[0](m.result); } };
  const call = (method, params = {}) => new Promise((a, b) => { const n = ++id; wait.set(n, [a, b]); setTimeout(() => wait.delete(n) && b(Error('cdp timeout ' + method)), 20000); ws.send(JSON.stringify({ id, method, params })); });
  return { call, eval: async x => { const r = await call('Runtime.evaluate', { expression: x, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw Error(JSON.stringify(r.exceptionDetails).slice(0, 400)); return r.result.value; } };
}
process.on('message', m => m.type === 'quit' && (kids.forEach(k => k.kill('SIGTERM')), setTimeout(() => process.exit(0), 800)));
if (process.env.WN_CHILD === 'srv') {
  const clients = new Set(); let mode = 'still';
  http.createServer((q, r) => { const u = new URL(q.url, 'http://x');
    if (u.pathname === '/key') { process.send({ type: 'key', n: +u.searchParams.get('n'), t: +u.searchParams.get('t') }); return r.end(); }
    if (u.pathname === '/mode') { r.writeHead(200, { 'Content-Type': 'text/event-stream' }); r.write(`data: ${mode}\n\n`); clients.add(r); return; }
    r.writeHead(200, { 'Content-Type': 'text/html' }); r.end(readFileSync(path.join(here, 'page.html'))); }).listen(8099, '127.0.0.1');
  process.on('message', m => { if (m.type === 'mode') { mode = m.mode; for (const c of clients) c.write(`data: ${mode}\n\n`); } });
  spawnLogged('server', bin, ['--http-port', '8008', '--basic-auth-enabled', 'false', '--proxy-enabled', 'false', '--proxy-autostart', 'false', '--width', String(sc.width || 1280), '--height', String(sc.height || 720), ...(sc.args || [])]);
  await until('server', async () => (await fetch('http://127.0.0.1:8008/api/apps')).ok);
  await fetch('http://127.0.0.1:8008/api/apps/builtin-chrome/start', { method: 'POST' });
  const r = await cdp(9322); await r.call('Page.enable'); await r.call('Page.navigate', { url: 'http://127.0.0.1:8099/' });
  process.send({ type: 'up' }); await until('page', () => r.eval('typeof mode==="string"')); process.send({ type: 'page' });
} else {
  const role = process.env.WN_CHILD, host = role === 'fast' ? '10.78.0.1' : '10.77.0.1';
  process.on('message', async m => {
    if (m.type === 'open') {
      spawnLogged('viewer-' + role, 'google-chrome', ['--headless=new', '--no-sandbox', '--disable-gpu', '--disable-dev-shm-usage', '--no-first-run', '--disable-background-networking', '--autoplay-policy=no-user-gesture-required', `--unsafely-treat-insecure-origin-as-secure=http://${host}:8008`, `--user-data-dir=${path.join(out, 'viewer-' + role)}`, '--remote-debugging-port=9333', '--window-size=1400,900', 'about:blank']);
      const v = globalThis.v = await cdp(9333); await v.call('Page.enable'); await v.call('Runtime.enable');
      const step = {}; let t0;
      const passed = k => step[k] = +((Date.now() - t0) / 1000).toFixed(1);
      // On a link shaped from the start, open the page twice: empty cache, then as a returning user.
      for (let pass = sc.early ? 2 : 1; pass; pass--) {
      if (t0) { await v.call('Page.navigate', { url: 'about:blank' }); await delay(3000); }
      t0 = Date.now(); await v.call('Page.navigate', { url: `http://${host}:8008/` });
      await until('playing', async () => (await v.eval('window.__ivncWebRTC?.playback.state()')) === 'playing'); passed('desktop');
      var press = async p => { for (const type of ['mouseMoved', 'mousePressed', 'mouseReleased']) await v.call('Input.dispatchMouseEvent', { type, ...p, button: type === 'mouseMoved' ? 'none' : 'left', buttons: type === 'mousePressed' ? 1 : 0, clickCount: 1 }); };
      var at = (x, sel) => v.eval(`(()=>{const r=document.querySelector(${JSON.stringify(sel)})?.getBoundingClientRect();return r&&{x:r.left+r.width/2,y:r.top+r.height/2}})()`);
      await press(await until('app tab', () => at(0, '[data-key="app:builtin-chrome"]')));
      await v.eval(`window.W=()=>document.querySelector('.app-stream.active iframe')?.contentWindow`);
      await until('app view', async () => (await v.eval('W()?.__ivncWebRTC?.playback.state()')) === 'playing'); passed('app_picture');
      // Clicks before this are lost: the picture can appear before the control channel opens.
      await until('app control', () => v.eval(`W()?.__ivncWebRTC?._send_channel?.readyState==='open'&&!!W().__ivncDisplayState`)); passed('app_control');
      console.log('opening, seconds', JSON.stringify(step), sc.early ? (pass === 2 ? 'first visit' : 'second visit') : '');
      }
      await v.eval(`(()=>{const c=document.createElement('canvas');c.width=1280;c.height=720;const x=c.getContext('2d',{willReadFrequently:true});
        window.S=[];window.K=0;window.BAD=0;window.RE=0;let frames=0,bytes=0,last,pc;
        let jb={};setInterval(async()=>{const r=W()?.__ivncWebRTC?.peerConnection;if(!r)return;if(pc&&pc!==r)window.RE++;pc=r;for(const s of (await r.getStats()).values())if(s.type==='inbound-rtp'&&s.kind==='video'){const n=s.jitterBufferEmittedCount;if(n>(jb.n??0)){jb={n,d:s.jitterBufferDelay,ms:Math.round((s.jitterBufferDelay-(jb.d??0))/(n-(jb.n??0))*1000)}}frames=s.framesDecoded;bytes=s.bytesReceived}},100);
        window.read=()=>{const el=W()?.document.getElementById('stream');if(!el||!el.videoWidth)return;const k=el.videoWidth/1280;x.drawImage(el,0,100*k,el.videoWidth,60*k,0,0,1280,60);
          const d=x.getImageData(0,30,1280,1).data;let v=[];for(let i=0;i<32;i++){const p=(i*40+20)*4;v.push(d[p]+d[p+1]+d[p+2]>384?1:0)}
          const b=v.slice(0,30),P=b.reduce((a,b)=>a^b,0),Q=b.reduce((a,b,i)=>i%2?a^b:a,0);if(P!==v[30]||Q!==v[31]){window.BAD++;return}
          const t=b.slice(0,24).reduce((a,b)=>a*2+b,0),keys=b.slice(24).reduce((a,b)=>a*2+b,0),now=Date.now();
          window.S.push({at:now,lag:((now&0xffffff)-t+0x1000000)&0xffffff,keys,frames,bytes,jb:jb.ms})};window.reader=setInterval(read,50)})()`);
      // A click gives the remote page the keyboard.
      await press(await at(0, '.app-stream.active iframe'));
      process.send({ type: 'playing' });
    }
    if (m.type === 'start') { let n = (await v.eval('S.at(-1)?.keys||0')); await v.eval('S.length=0');
      if (m.typing) globalThis.typing = setInterval(async () => { n = (n + 1) & 63; process.send({ type: 'sent', n, at: Date.now() }); const k = { key: 'a', code: 'KeyA', windowsVirtualKeyCode: 65 }; await v.call('Input.dispatchKeyEvent', { type: 'rawKeyDown', ...k }); await v.call('Input.dispatchKeyEvent', { type: 'keyUp', ...k }); }, 1000);
      globalThis.pull = setInterval(async () => process.send({ type: 'samples', samples: await v.eval('S.splice(0)') }), 1000); }
    // Drop random bytes on the app's own file input, as the upload button does.
    // Leave the application view in the middle of whatever it is doing.
    if (m.type === 'leave') await v.eval(`W().location.replace('about:blank')`);
    // Several files with only their sizes given: failures and their messages, not speed.
    if (m.type === 'upload' && m.sizes) await v.eval(`(()=>{const w=W();if(!window.UP){window.UP=[];w.addEventListener('message',e=>{if(e.data?.type==='fileUpload'&&!['progress','start'].includes(e.data.payload.status))window.UP.push([e.data.payload.fileName,e.data.payload.status,e.data.payload.reason,e.data.payload.message])})}
      const t=new w.DataTransfer();window.N=window.N||0;for(const n of ${JSON.stringify(m.sizes)})t.items.add(new w.File([new w.Blob(Array(Math.floor(n/1048576)).fill(new Uint8Array(1048576)).concat(new Uint8Array(n%1048576)))],'bench-upload-'+(++window.N)+'.bin'));
      const f=w.document.getElementById('globalFileInput');f.files=t.files;f.dispatchEvent(new w.Event('change'))})()`);
    else if (m.type === 'upload') await v.eval(`(()=>{const w=W(),b=new Uint8Array(${sc.upload});for(let i=0;i<b.length;i+=65536)crypto.getRandomValues(b.subarray(i,i+65536));
      window.UP=[];const t0=Date.now();w.addEventListener('message',e=>{if(e.data?.type==='fileUpload'&&(e.data.payload.status!=='progress'||e.data.payload.progress===100))window.UP.push([Date.now()-t0,e.data.payload.status,e.data.payload.message])});
      const t=new w.DataTransfer();t.items.add(new w.File([b],'bench-upload.bin'));const f=w.document.getElementById('globalFileInput');f.files=t.files;f.dispatchEvent(new w.Event('change'));
      return crypto.subtle?.digest('SHA-256',b).then(h=>{window.UPHASH=[...new Uint8Array(h)].map(x=>x.toString(16).padStart(2,'0')).join('')})})()`);
    if (m.type === 'stop') { clearInterval(globalThis.typing); await delay(sc.tail ?? 8000); clearInterval(pull); process.send({ type: 'samples', samples: await v.eval('S.splice(0)') });
      const shot = await v.call('Page.captureScreenshot'); writeFileSync(path.join(out, `end-${role}.png`), Buffer.from(shot.data, 'base64'));
      process.send({ type: 'stopped', ...(await v.eval(`({upload:window.UP,sha256:window.UPHASH,bad:BAD,reconnects:RE,badge:(b=>b&&b.getAttribute('aria-label').split(String.fromCharCode(10)).join('; '))(document.querySelector('.taskbar-network-quality')),state:W()?.__ivncWebRTC?.playback.state()})`)) }); }
  });
}
