"""Scripted SSE model used by --check. JPEG decoding is performed in Chrome."""
import base64, json, secrets, select, socket, threading, time, traceback
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
from instance import now, jwrite

# The model knows the colours but not the layout. Decode each request independently.
PROBE = dict(red="e12626",green="23b441",blue="375fe6")
SCAN = r"""
async (src,colors,digits=false) => {
 let im=new Image(); im.src=src; await im.decode();
 const w=im.width,h=im.height,c=new OffscreenCanvas(w,h),ctx=c.getContext('2d');
 ctx.drawImage(im,0,0);const p=ctx.getImageData(0,0,w,h).data;
 let result={w,h,targets:{}};
 if(w===640&&h===360&&[60,64,70].every((v,i)=>Math.abs(p[i]-v)<=2)
    &&p.every((v,i)=>v===p[i%4]))return {...result,blank:true};
 if(digits){
  let masks=[],number='';
  for(let j=0;j<4;j++){
   let x=28+82*j,y=32,m=0;
   [[32,6],[57,25],[57,86],[32,106],[6,86],[6,25],[32,56]].forEach(([u,v],i)=>{
    if(p[((y+v)*w+x+u)*4]<100)m|=1<<i;
   });
   masks.push(m); number+=[63,6,91,79,102,109,125,7,127,111].indexOf(m);
  }
  return {...result,masks,number};
 }
 const names=Object.keys(colors),lut=new Int16Array(32768),bins=names.map(()=>[0,0,0,w,h,-1,-1]);
 for(let k=0;k<names.length;k++){
  const a=parseInt(colors[names[k]],16),r=a>>16,g=a>>8&255,b=a&255;
  for(let i=-3;i<=3;i++)for(let j=-3;j<=3;j++)for(let l=-3;l<=3;l++){
   let R=(r>>3)+i,G=(g>>3)+j,B=(b>>3)+l;
   if(R>=0&&R<32&&G>=0&&G<32&&B>=0&&B<32&&i*i+j*j+l*l<=10)lut[R*1024+G*32+B]=k+1;
  }
 }
 for(let y=0;y<h;y+=2)for(let x=0;x<w;x+=2){
  let i=4*(y*w+x),id=lut[(p[i]>>3)*1024+(p[i+1]>>3)*32+(p[i+2]>>3)];
  if(!id)continue; let a=bins[id-1];a[0]++;a[1]+=x;a[2]+=y;
  a[3]=Math.min(x,a[3]);a[4]=Math.min(y,a[4]);a[5]=Math.max(x,a[5]);a[6]=Math.max(y,a[6]);
 }
 bins.forEach(([n,X,Y,...bounds],i)=>{if(n>45)result.targets[names[i]]={x:X/n,y:Y/n,n,bounds}});
 return result;
}"""
def decode(cdp,src,palette,digits=False):
    return cdp.eval('('+SCAN+')('+json.dumps(src)+','+json.dumps(palette)+','+json.dumps(digits)+')',True)

class Request:
    def __init__(self,model,info,path,body):
        self.model=model;self.info=info;self.round=info['round'];self.path=path
        self.texts=[];self.images=[];self.status=200;self.retry=None;self.truncated=False;self.broken=False
        if body.get('instructions'): self.texts.append(body['instructions'])
        for m in body.get('messages',body.get('input',[])):
            if isinstance(m['content'],str): self.texts.append(m['content']); continue
            for part in m['content']:
                if 'text' in part:self.texts.append(part['text'])
                if 'image_url' in part:
                    u=part['image_url']
                    url=u if isinstance(u,str) else u['url']
                    data=base64.b64decode(url.split(',',1)[1],validate=True)
                    name=f"{path.stem}-{len(self.images)}.jpg"
                    (path.parent/name).write_bytes(data)
                    part['image_url']=name; info['pictures'].append(name)
                    self.images.append(url)
        self.text='\n'.join(self.texts)
        self.stale=any('The target changed before the command ran' in t for t in self.texts[-2:])
        self.images=[decode(model.cdp,url,model.palette,'four-digit number' in self.text) for url in self.images]
        info.update(decoded=self.images,decoded_at=now())
    def has(self,color):
        return bool(self.images and color in self.images[-1]['targets'])
    def point(self,color):
        im=self.images[-1]
        if not self.has(color):raise ValueError('missing target '+color)
        p=im['targets'][color]
        return tuple(round(p[k]*1000/(im[d]-1)) for k,d in [('x','w'),('y','h')])
    def coords(self, *values):
        # Plans use grid units, including circle radii measured along x.
        if '0-1000 grid' not in self.texts[0]:
            image = self.images[-1]
            size = image['w'], image['h']
            values = [round(v * size[i % 2] / 1000) for i, v in enumerate(values)]
        return ' '.join(map(str, values))
    def click(self,color='green'):
        return f'click {self.coords(*self.point(color))} "{color}"\n'

class HTTP(ThreadingHTTPServer):
    daemon_threads=True
    def handle_error(self,*args):traceback.print_exc()

class Model:
    def __init__(self,cdp):
        self.cdp=cdp;self.key='loop-'+secrets.token_hex(20)
        self.lock=threading.Lock();self.records=[];self.total=0;self.case='';self.scenario=None
        self.http=HTTP(('127.0.0.1',0),Handler);self.http.model=self
        self.url='http://127.0.0.1:%s/v1'%self.http.server_port
        threading.Thread(target=self.http.serve_forever,daemon=True).start()
    def set(self,folder,scenario,palette=None):
        with self.lock:
            folder.mkdir(parents=True,exist_ok=True)
            self.folder=folder;self.records=[];self.scenario=scenario;self.palette=palette or {}
    def close(self):
        self.http.shutdown();self.http.server_close()

class Handler(BaseHTTPRequestHandler):
    # Close-delimited HTTP/1.0 makes a peer FIN unambiguous during a held reply.
    protocol_version='HTTP/1.0'
    def log_message(self,*args):pass
    def send_sse(self,obj):
        s=obj if isinstance(obj,str) else json.dumps(obj,ensure_ascii=False,separators=(',',':'))
        self.wfile.write(('data: '+s+'\n\n').encode());self.wfile.flush()
        return now()
    def delay(self,seconds):
        if seconds<=0:return
        end=now()+seconds
        while now()<end:
            rd,_,_=select.select([self.connection],[],[],max(0,end-now()))
            if rd and not self.connection.recv(1,socket.MSG_PEEK):raise BrokenPipeError('client FIN')
    def do_POST(self):
        t=now();m=self.server.model
        with m.lock:
            n=len(m.records)+1; m.total+=1
            info=dict(arrival=t,round=n,api=self.path,pictures=[],pieces=[],closed_early=False)
            m.records.append(info);fn=m.scenario;path=m.folder/f'r{n:04}.json'
        try:
            chat=self.path=='/v1/chat/completions'
            auth=secrets.compare_digest(self.headers.get('Authorization',''),'Bearer '+m.key)
            body=json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            info.update(auth_ok=auth,body=body)
            r=Request(m,info,path,body)
            gen=iter(fn(r)) if auth else iter(())
            first=next(gen,None)
            code=r.status if auth else 401
            if not chat and self.path!='/v1/responses':code=404
            info.update(status=f'HTTP/1.0 {code} {self.responses[code][0]}',retry_after=r.retry)
            self.send_response(code)
            if r.retry is not None:self.send_header('Retry-After',str(r.retry))
            self.send_header('Content-Type','text/event-stream' if code==200 else 'application/json')
            self.end_headers();info['headers']=now()
            if code!=200:
                message = getattr(r, 'error_message', f'scripted HTTP {code} {self.responses[code][0]}')
                if getattr(r, 'echo', False):
                    message += ' ' + m.key
                self.wfile.write(json.dumps({'error': {'message': message, 'type': 'scripted'}}).encode())
                info['end']=now();return
            piece=first
            while piece is not None:
                delay,s=piece if isinstance(piece,tuple) else (0,piece)
                if delay:
                    info['holding_since']=now(); jwrite(path,info)
                    self.delay(delay)
                if s:
                    msg={'choices':[{'delta':{'content':s}}]} if chat else {'type':'response.output_text.delta','delta':s}
                    sent=self.send_sse(msg);info['pieces'].append(dict(sent=sent,text=s))
                piece=next(gen,None)
            if r.broken=='eof':
                info['eof_after_event']=now();return
            if r.broken:
                self.wfile.write(b'data: {"choices":[');info.update(broken_at=now());return
            info['truncated']=r.truncated
            if chat:
                reason='length' if r.truncated else 'stop'
                info['text_end']=self.send_sse({'choices':[{'delta':{},'finish_reason':reason}],'usage':{'prompt_tokens':17,'completion_tokens':6}})
                info['end']=self.send_sse('[DONE]')
            else:
                status='incomplete' if r.truncated else 'completed'
                self.send_sse({'type':'response.output_text.done'})
                info['text_end']=self.send_sse({'type':'response.output_item.done','item':{'type':'message','status':status}})
                info['end']=self.send_sse({'type':'response.'+status,'response':{'status':status,'usage':{'input_tokens':17,'output_tokens':6}}})
        except (BrokenPipeError,ConnectionResetError,ConnectionAbortedError) as ex:
            info.update(closed_early=True,closed_at=now(),close_evidence=str(ex))
        except Exception as ex:
            info.update(harness_error=traceback.format_exc()[-1500:].replace(m.key,'[redacted]'))
            print(path,info['harness_error'],flush=True)
        finally:
            info['finished']=now();jwrite(path,info)



# Button centres on the 0-1000 grid for the wide and tall pictures in
# src/agent/assets/click-*.json. The standalone runner only needs the binary.
PROBE_BUTTONS = {
    'Help (top bar)': ((910, 27), (827, 20)),
    'Settings (top bar)': ((941, 27), (886, 20)),
    'Sign out (top bar)': ((977, 27), (955, 20)),
    'Overview (left menu)': ((39, 84), (75, 61)),
    'Customers (left menu)': ((39, 121), (75, 87)),
    'Invoices (left menu)': ((39, 157), (75, 113)),
    'Reports (left menu)': ((39, 192), (75, 140)),
    'Archive (left menu)': ((39, 229), (75, 166)),
    'New (toolbar above the table)': ((100, 84), (192, 61)),
    'Import (toolbar above the table)': ((132, 84), (254, 61)),
    'Export (toolbar above the table)': ((167, 84), (321, 61)),
    'Refresh (toolbar above the table)': ((204, 84), (393, 61)),
    'Edit for Maple Labs': ((706, 165), (743, 119)),
    'Delete for Maple Labs': ((735, 165), (799, 119)),
    'Edit for Orchid Foods': ((706, 207), (743, 150)),
    'Delete for Orchid Foods': ((735, 207), (799, 150)),
    'Edit for Pine Works': ((706, 250), (743, 181)),
    'Delete for Pine Works': ((735, 250), (799, 181)),
    'Edit for Quartz Media': ((706, 292), (743, 211)),
    'Delete for Quartz Media': ((735, 292), (799, 211)),
    'Edit for River Bank': ((706, 335), (743, 242)),
    'Delete for River Bank': ((735, 335), (799, 242)),
    'Edit for Stone Port': ((706, 378), (743, 273)),
    'Delete for Stone Port': ((735, 378), (799, 273)),
    'Edit for Tulip Care': ((706, 420), (743, 304)),
    'Delete for Tulip Care': ((735, 420), (799, 304)),
    'Edit for Umber Tools': ((706, 462), (743, 335)),
    'Delete for Umber Tools': ((735, 462), (799, 335)),
    'Edit for Violet Air': ((706, 506), (743, 366)),
    'Delete for Violet Air': ((735, 506), (799, 366)),
    'Edit for Willow Tea': ((706, 548), (743, 396)),
    'Delete for Willow Tea': ((735, 548), (799, 396)),
    'Edit for Xenon Gas': ((706, 590), (743, 427)),
    'Delete for Xenon Gas': ((735, 590), (799, 427)),
    'Edit for Yarrow Farm': ((706, 633), (743, 458)),
    'Delete for Yarrow Farm': ((735, 633), (799, 458)),
    'Previous (bottom right)': ((937, 973), (880, 981)),
    'Next (bottom right)': ((977, 973), (955, 981)),
}


def probe(r):
    user = r.texts[-1]
    # The JPEG and the format reminder follow the list of requested buttons.
    buttons = next((s for s in r.texts if s.startswith('Click the center of each button')), None)
    if buttons:
        image = r.images[-1]
        tall = image['h'] > image['w']
        for line in buttons.splitlines():
            if line.startswith('- '):
                label = line[2:]
                yield f'click {r.coords(*PROBE_BUTTONS[label][tall])} "{label}"\n'
    elif 'four-digit number' in user:
        yield r.images[-1]['number'] + '\n'
    elif 'red, green and blue' in user:
        yield ''.join(r.click(x) for x in ['red', 'green', 'blue'])
    elif 'very first word' in user:
        yield user.split()[0] + '\n'
    elif 'without a picture' in user:
        yield 'look\n'
    elif 'red square' in user:
        yield r.click('red')
    elif 'word ready' in user:
        yield 'ready\n'
    else:
        raise ValueError(user[-120:])
