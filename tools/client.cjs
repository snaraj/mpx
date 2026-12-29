// The UI lives on this machine. Only data frames cross the private child-process pipe.
const {spawn} = require('node:child_process');
const {createInterface} = require('node:readline');
const {readFileSync} = require('node:fs');
const path = require('node:path');
const root = path.resolve(__dirname,'..');
const origin = 'https://mpx.invalid';
const folderOrigin = 'https://folder.mpx.invalid';
const files = {
  '/history.js':'history.js','/insights.js':'insights.js','/insights.css':'insights.css',
  '/diagnostics.js':'diagnostics.js','/guide.js':'guide.js','/icons.js':'icons.js','/sound.js':'sound.js','/sound.css':'sound.css','/dsp.js':'dsp.js','/profiles.js':'profiles.js',
  '/gapless.js':'gapless.js','/visual.js':'visual.js','/organize.js':'organize.js','/organize.css':'organize.css',
  '/explore.js':'explore.js','/lists.js':'lists.js','/explore.css':'explore.css',
  '/lists.css':'lists.css','/sources.js':'sources.js','/intake.js':'intake.js','/intake.css':'intake.css','/':'index.html','/style.css':'style.css','/app.js':'app.js','/local.js':'local.js',
  '/favicon.svg':'favicon.svg'};
const mime = {css:'text/css',js:'text/javascript',html:'text/html',svg:'image/svg+xml'};
const policy = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' blob:; media-src 'self' blob:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
function childEnv() {
  const keys = ['PATH','HOME','TMPDIR','LANG','LC_ALL','TZ','DISPLAY','XDG_RUNTIME_DIR','WAYLAND_DISPLAY'];
  return Object.fromEntries(keys.filter(key=>key in process.env).map(key=>[key,process.env[key]]));
}
class Bridge {
  constructor(command=['python3','-m','mpx','serve'],{prepareCommand=command,prepareMs=120000}={}) {
    this.prepareCommand=prepareCommand;
    this.prepareMs=prepareMs;
    this.preparing=new Map();
    this.command = command;
    this.requests = [];
    this.offline = false;
    this.retryAt = 0;
    this.backoff = 1000;
    this.art = new Map();
    this.fetching = new Map();
    this.artBytes = 0;
  }
  connect() {
    const proc = spawn(this.command[0], this.command.slice(1), {cwd:root,env:childEnv(),stdio:['pipe','pipe','ignore']});
    this.child = proc;
    const failed = () => {
      if(this.child !== proc) return;
      this.child = null;
      this.retryAt = Date.now()+this.backoff;
      this.backoff = Math.min(15000,this.backoff*2);
      for (const p of this.requests.splice(0)) p.reject(new Error('disconnected'));
    };
    proc.on('error', failed);
    proc.stdin.on('error',failed);
    proc.on('close',failed);
    createInterface({input:proc.stdout}).on('line',line=>{
      if(this.child !== proc) return;
      const req = this.requests.shift();
      try {req.resolve(JSON.parse(line));this.backoff=1000;}
      catch {req?.reject(new Error('invalid reply')); proc.kill(); failed();}
    });
  }
  call(request) {
    if(request.op==='detail'&&request.prepare===true&&this.prepareCommand){
      if(this.offline||!/^[a-f0-9]{32}$/.test(request.track)||typeof request.track!=='string')
        return Promise.reject(Error('unavailable'));
      const existing=this.preparing.get(request.track);
      if(existing)return existing.promise;
      if(this.preparing.size>=2)return Promise.resolve({ok:false,error:'busy'});
      // Slow file hashing must never stall the control pipe or reset its lease.
      const worker=new Bridge(this.prepareCommand,{prepareCommand:null});
      const promise=worker.exchange(request,this.prepareMs).finally(()=>{
        this.preparing.delete(request.track);
        worker.close();
      });
      this.preparing.set(request.track,{worker,promise});
      return promise;
    }
    return this.exchange(request,30000);
  }
  exchange(request,timeout) {
    return new Promise((resolve,reject)=>{
      if(this.offline || Date.now()<this.retryAt || this.requests.length>=64) return reject(new Error('unavailable'));
      if(!this.child) this.connect();
      const child=this.child;
      const timer=setTimeout(()=>{
        reject(Error('timeout'));
        if(this.child===child)child.kill('SIGKILL');
      },timeout);
      this.requests.push({
        resolve(value){ clearTimeout(timer); resolve(value); },
        reject(error){ clearTimeout(timer); reject(error); }
      });
      this.child.stdin.write(JSON.stringify(request)+'\n');
    });
  }
  async cover(digest,preview) {
    const hash=preview?'small/'+digest:digest;
    if(this.art.has(hash)) {
      const hit = this.art.get(hash);
      this.art.delete(hash);
      this.art.set(hash,hit);
      return hit;
    }
    if(this.fetching.has(hash))return this.fetching.get(hash);
    const promise=this.call({op:'cover',hash:digest,preview}).then(({ok,result})=>{
      if(!ok||!['image/jpeg','image/png'].includes(result.mime))throw Error('Invalid cover');
      const data=Buffer.from(result.data,'base64');
      if(data.length>8*1024*1024)throw Error('Invalid cover');
      const entry={data,mime:result.mime};
      this.art.set(hash,entry);
      this.artBytes+=data.length;
      while(this.artBytes>32*1024*1024||this.art.size>256) {
        const oldest=this.art.keys().next().value;
        this.artBytes-=this.art.get(oldest).data.length;
        this.art.delete(oldest);
      }
      return entry;
    }).finally(()=>this.fetching.delete(hash));
    this.fetching.set(hash,promise);
    return promise;
  }
  close() {
    this.offline=true;
    this.child?.stdin.end();
    for(const {worker} of this.preparing.values())worker.child?.kill('SIGKILL');
  }
}
function byteRange(value,size) {
  const match = /^bytes=(\d*)-(\d*)$/.exec(value || 'bytes=0-');
  if(!match || (!match[1]&&!match[2])) return null;
  const start = match[1] ? +match[1] : Math.max(0,size-Number(match[2]));
  const end = Math.min(size-1,start+524287,match[1]&&match[2]?+match[2]:size-1);
  return Number.isSafeInteger(start)&&Number.isSafeInteger(end)&&end>=start?[start,end]:null;
}
async function attach(context,hosted,folder=null) {
  await context.route('**/*',async route=>{
    const req = route.request();
    const url = new URL(req.url());
    const bridge=url.origin===origin ? hosted : url.origin===folderOrigin ? folder : null;
    const name=url.pathname,method=req.method();
    if(!bridge||url.username||url.password)return route.abort();
    // Only a top-level player document may switch source. Every data request
    // must be initiated by that same source's live player document.
    const documentURL=u=>u.pathname==='/'&&(!u.search||u.search==='?controller');
    try {
      if(req.isNavigationRequest()){
        if(!documentURL(url)||method!=='GET'||req.resourceType()!=='document')return route.abort();
        // A new noopener controller can request its static document before
        // Chromium creates a frame. This exception never authorizes data.
        let frame;
        try{frame=req.frame();}catch{if(url.search!=='?controller')return route.abort();}
        if(frame?.parentFrame())return route.abort();
      }else{
        const frame=req.frame(),from=new URL(frame.url());
        if(frame.parentFrame()||from.origin!==url.origin||!documentURL(from)||url.search||name==='/')
          return route.abort();
        if(name==='/api'||name==='/rescan'){
          if(method!=='POST'||req.headers().origin!==url.origin)return route.abort();
        }else if(method!=='GET')return route.abort();
        // WebKit also intercepts in-memory object URLs. Only the creating
        // source's player may ask the browser for its own image or media.
        if(url.protocol==='blob:'){
          // WebKit reports a Response backed by a Blob as xhr.
          return ['image','media','xhr'].includes(req.resourceType()) && !url.hash &&
            name.startsWith(url.origin+'/') &&
            /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/.test(name.slice(url.origin.length+1))
            ? route.continue() : route.abort();
        }
      }
    }catch{return route.abort();}
    function send(status,body='',headers={}) {
      return route.fulfill({status,body,headers:{'Cache-Control':'no-store','X-Content-Type-Options':'nosniff',
        'Content-Security-Policy':policy,...headers}}).catch(()=>{});
    }
    try {
      if (Object.hasOwn(files,name)) {
        const file=files[name];
        let body=readFileSync(path.join(root,'web',file));
        if(folder&&file==='index.html')body=body.toString('utf8').replace('</head>',
          '<script type="module" src="/sources.js"></script></head>');
        return send(200,body,{'Content-Type':mime[file.split('.')[1]]+'; charset=utf-8'});
      }
      if(name==='/favicon.ico') return send(204);
      if(folder&&bridge===folder&&name==='/rescan'&&req.method()==='POST'&&
         req.headers().origin===folderOrigin&&typeof folder.rescan==='function'){
        const ok=await folder.rescan();
        return send(ok?204:503);
      }
      if(name==='/api' && req.method()==='POST') {
        const data = req.postData();
        if(!data || Buffer.byteLength(data)>65535) return send(400);
        const request = JSON.parse(data);
        if(request.op==='previews'){
          const {hashes}=request;
          if(Object.keys(request).length!==2||!Array.isArray(hashes)||!hashes.length||hashes.length>24||
            !hashes.every(key=>typeof key==='string'&&/^[a-f0-9]{64}$/.test(key)))return send(400);
        }else if(!['search','control','state','detail','artist','lyrics','organize','playlists'].includes(request.op))return send(400);
        const reply = await bridge.call(request);
        return send(reply.ok?200:(reply.error==='changed'?409:reply.error==='busy'?429:400),JSON.stringify(reply),{'Content-Type':'application/json'});
      }
      let match = name.match(/^\/art\/([0-9a-f]{64})(\/small)?$/);
      if(match) {
        const result=await bridge.cover(match[1],Boolean(match[2]));
        return send(200,result.data,{'Content-Type':result.mime,'Cache-Control':'private,max-age=3600'});
      }
      match = name.match(/^\/audio\/([0-9a-f]{32})\/([0-9a-f]{64})\/(\d+)$/);
      if(!match) return send(404);
      const size = Number(match[3]);
      const range = byteRange(req.headers().range,size);
      if(!range) return send(416,'',{'Content-Range':'bytes */'+size});
      const [offset,end]=range;
      const {ok,result}=await bridge.call({op:'read',track:match[1],sha256:match[2],offset,count:end-offset+1});
      if(!ok||result.size!==size||result.sha256!==match[2]||!/^audio\/[a-z0-9-]+$/.test(result.mime)) return send(409);
      return send(206,Buffer.from(result.data,'base64'),{'Content-Type':result.mime,'Accept-Ranges':'bytes',
        'Content-Range':'bytes '+offset+'-'+end+'/'+size,'Content-Length':String(end-offset+1)});
    } catch {return send(503);}
  });
}
module.exports={Bridge,attach,origin,folderOrigin,byteRange,childEnv};
if(require.main===module) {
  (async()=>{
    const {chromium}=require('playwright');
    const args=process.argv.slice(2);
    const bridge=new Bridge(args.length?args:undefined);
    const name=process.env.MPX_PROFILE||'player';
    if(!/^[a-z0-9][a-z0-9-]{0,32}$/.test(name))throw Error('Invalid profile');
    const profile=path.join(root,'.local','profiles',name);
    const ctx=await chromium.launchPersistentContext(profile,{
      env:childEnv(),headless:false, chromiumSandbox:true, viewport:null,serviceWorkers:'block',
      args:['--disable-background-networking','--host-resolver-rules=MAP * ~NOTFOUND','--disable-sync','--no-first-run','--app=about:blank'],
    });
    await attach(ctx,bridge);
    ctx.on('close',()=>bridge.close());
    const page=ctx.pages()[0] || await ctx.newPage();
    await page.goto(origin);
  })().catch(()=>{console.error('Player could not start. Check the local Playwright installation and close any existing MPX window. For a separate session, open the MPX Portable HTML file in a browser.');process.exitCode=1;});
}
