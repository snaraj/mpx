// Run from the disposable integration workspace. No playback or listening socket.
'use strict';
const fs=require('node:fs');
const path=require('node:path');
const {createHash}=require('node:crypto');
const {isDeepStrictEqual:equal}=require('node:util');
const {Bridge,attach,origin,childEnv}=require('../tools/client.cjs');

const sha=bytes=>createHash('sha256').update(bytes).digest('hex');
const digest=s=>typeof s==='string'&&/^[a-f0-9]{64}$/.test(s);
const edited='Device-only edit';
let phase='fixture validation';
function check(ok){if(!ok)throw Error('check failed');}

// Reject an arbitrary command or catalog before spawning anything. A fresh
// MPXIDX02 must bind the integration demo, including its actual directory ID.
function fixture(args){
  const work=process.cwd(),local=path.join(work,'.local');
  const [binary,mode,catalog]=args;
  check(args.length===3&&mode==='serve'&&/^mpx-check-[\w-]+$/.test(path.basename(work)));
  check(binary===path.join(work,'mpx-player')&&path.dirname(catalog)===local&&
    catalog===path.resolve(catalog)&&catalog!==path.join(local,'demo'));
  for(const dir of [work,local,catalog]){
    const st=fs.lstatSync(dir);
    check(st.isDirectory()&&st.uid===process.getuid()&&!(st.mode&0o077));
  }
  const exe=fs.lstatSync(binary);
  check(exe.isFile()&&exe.nlink===1&&exe.uid===process.getuid()&&(exe.mode&0o100)&&!(exe.mode&0o022));
  const demo=path.resolve(__dirname,'../.local/demo');
  check(fs.realpathSync(demo)===demo&&fs.readlinkSync(path.join(local,'demo'))===demo);
  const root=fs.lstatSync(demo,{bigint:true});
  check(root.isDirectory());
  function read(name,max){
    const file=path.join(catalog,name),st=fs.lstatSync(file);
    check(st.isFile()&&st.nlink===1&&st.uid===process.getuid()&&!(st.mode&0o077)&&st.size<=max);
    return fs.readFileSync(file,{flag:fs.constants.O_RDONLY|fs.constants.O_NOFOLLOW});
  }
  const raw=read('library.mpx',8<<20);
  check(raw.subarray(0,8).toString()==='MPXIDX02');
  let pos=8;
  function frame(){
    const size=raw.readUInt32LE(pos),hash=raw.toString('ascii',pos+4,pos+68);
    pos+=68;
    const bytes=raw.subarray(pos,pos+size);
    check(size>0&&size===bytes.length&&sha(bytes)===hash);
    pos+=size;
    return JSON.parse(bytes);
  }
  const header=frame();
  check(header.root===demo&&header.identity===root.dev+'/'+root.ino&&raw.readBigUInt64LE(pos)===8n);
  pos+=8;
  const rows=Array.from({length:8},frame);
  check(raw.readBigUInt64LE(pos)===0n&&pos+8===raw.length);
  check(rows[0].path==='WFT-001 - Iona Lume - Soft Meridian (Day Edition)/01 - Light Between Islands.flac');
  check(rows.every(r=>/^WFT-00(?:1R?|[2-5]) - [^/]+\/0[12] - [^/]+\.(flac|wav|mp3)$/.test(r.path)&&
    digest(r.data.sha256)&&digest(r.data.cover)&&r.data.size>0&&r.data.size<=(16<<20)));
  const covers=new Set(rows.map(r=>r.data.cover));
  check(covers.size===6&&new Set(rows.map(r=>r.data.sha256)).size===8);
  const target=rows[0].data;
  check(target.mime==='audio/flac'&&target.size>524288&&target.title!==edited);
  const room=JSON.parse(read('room.json',4096));
  check(room.rev===0&&room.owner===null&&room.track===null&&room.playing===false&&room.queue.length===0);
  return {target,covers,room,index:sha(raw)};
}

// Reject unexpected calls even if the UI catches the bridge error. In
// particular state polls can renew a lease, and prepare can populate a cache.
class Reader extends Bridge {
  constructor(args,fixture,offline=false){
    super(args,{prepareCommand:null});
    this.fixture=fixture;
    this.offline=offline;
    this.refused=false;
    this.readBytes=0;
  }
  async call(req){
    const {target,covers,room}=this.fixture;
    const identify=['state','search','detail'].includes(req.op)&&req.collection===true;
    const keys=(...names)=>Object.keys(req).every(k=>k==='op'||(k==='collection'&&identify)||names.includes(k));
    const allowed=
      (req.op==='state'&&keys('client'))||
      (req.op==='search'&&keys('query','after','limit','shelf')&&!req.query&&!req.after&&
        (req.shelf===undefined||req.shelf===''||req.shelf===this.fixture.generation))||
      (req.op==='detail'&&keys('track','prepare')&&req.track===target.id&&
        (req.prepare===undefined||req.prepare===false))||
      (req.op==='cover'&&keys('hash','preview')&&covers.has(req.hash))||
      (req.op==='read'&&keys('track','sha256','offset','count')&&req.track===target.id&&
        req.sha256===target.sha256&&Number.isSafeInteger(req.offset)&&req.offset>=0&&
        Number.isSafeInteger(req.count)&&req.count>0&&req.count<=524288&&req.offset+req.count<=target.size);
    if(!allowed){this.refused=true;throw Error('unexpected operation');}
    if(this.offline)throw Error('disconnected');
    if(req.op==='state')return {ok:true,result:identify?{...room,collection:this.fixture.collection}:room};
    const reply=await super.call(req);
    if(req.op==='read'&&reply.ok)this.readBytes+=req.count;
    return reply;
  }
}

// Use a new native process for each observation. A cached UI summary or a
// repeated catalog digest alone would miss a changed file on disk.
async function snapshot(args,fixture){
  const reader=new Reader(args,fixture);
  async function get(req){
    const reply=await reader.call(req);
    check(reply.ok);
    return reply.result;
  }
  try{
    const page=await get({op:'search',collection:true});
    const t=fixture.target;
    check(page.next===null&&page.items.length===8&&page.items[0].id===t.id);
    const detail=await get({op:'detail',track:t.id,collection:true});
    check(digest(page.collection)&&!/^0+$/.test(page.collection)&&detail.collection===page.collection);
    check(detail.id===t.id&&detail.sha256===t.sha256&&detail.size===t.size&&
      detail.title===t.title&&detail.tags&&detail.cover===t.cover);
    const chunks=[];
    for(let offset=0;offset<t.size;offset+=524288){
      const count=Math.min(524288,t.size-offset);
      const part=await get({op:'read',track:t.id,sha256:t.sha256,offset,count});
      const bytes=Buffer.from(part.data,'base64');
      check(part.size===t.size&&part.mime===t.mime&&part.sha256===t.sha256&&bytes.length===count);
      chunks.push(bytes);
    }
    const bytes=Buffer.concat(chunks);
    check(bytes.length===t.size&&sha(bytes)===t.sha256);
    return {detail,bytes,page};
  }finally{reader.close();}
}

// Only observe storage. All copy mutations go through the visible controls.
async function localCopy({id,sha256,cover,title}){
  const {savedItems,localAudio,localCover,pendingItems}=await import('/local.js');
  const items=await savedItems(),item=items[0];
  if(items.length!==1||item.id!==id+':'+sha256||item.sourceId!==id||item.sha256!==sha256||
    item.originalTitle!==title||item.cover!==cover||(await pendingItems()).length)return null;
  async function hash(data){
    const bytes=await crypto.subtle.digest('SHA-256',data);
    return Array.from(new Uint8Array(bytes),n=>n.toString(16).padStart(2,'0')).join('');
  }
  if(await hash(await (await localCover(cover)).arrayBuffer())!==cover)return null;
  const data=await (await localAudio(item.id)).arrayBuffer(),view=new DataView(data);
  if(view.getUint32(0)!==0x664c6143)return null;
  // Parse the playable FLAC independently of the catalog's display title.
  let pos=4;
  const titles=[];
  for(;;){
    const header=view.getUint32(pos),end=pos+4+(header&0xffffff);
    pos+=4;
    if(((header>>>24)&127)===4){
      const number=()=>{const n=view.getUint32(pos,true);pos+=4;return n;};
      const vendor=number();
      pos+=vendor;
      const count=number();
      for(let i=0;i<count;i++){
        const length=number();
        const text=new TextDecoder().decode(new Uint8Array(data,pos,length));
        if(/^title=/i.test(text))titles.push(text.slice(6));
        pos+=length;
      }
      if(pos!==end)return null;
    }
    pos=end;
    if(header>>>31)break;
  }
  if(pos>=data.byteLength||titles.length!==1||titles[0]!==item.title)return null;
  return {title:item.title,tags:item.tags.title,collection:item.collection,
    hash:await hash(data),frames:await hash(data.slice(pos))};
}

async function empty(page){
  await page.locator('#saved[aria-pressed=true]').waitFor();
  await page.locator('#empty').waitFor();
  check(await page.evaluate(async()=>{
    const {savedItems}=await import('/local.js');
    if((await savedItems()).length)return false;
    const db=await new Promise((resolve,reject)=>{
      const req=indexedDB.open('mpx-copies');
      req.onsuccess=()=>resolve(req.result);
      req.onerror=()=>reject(req.error);
    });
    try{
      const names=['catalog','pending','audio','chunks','covers'];
      const tx=db.transaction(names,'readonly');
      const counts=await Promise.all(names.map(name=>new Promise((resolve,reject)=>{
        const req=tx.objectStore(name).count();
        req.onsuccess=()=>resolve(req.result);
        req.onerror=()=>reject(req.error);
      })));
      return counts.every(n=>n===0);
    }finally{db.close();}
  }));
}

async function run(){
  const args=process.argv.slice(2),mobile=args[0]==='--webkit';
  if(mobile)args.shift();
  const initial=fixture(args),t=initial.target;
  phase='source baseline';
  const before=await snapshot(args,initial);
  const generation=before.page.items[0].catalog_generation;
  check(digest(generation));
  // No collection ID, playback preference or extra property may be sent.
  // Even an accidentally admitted negative case must stay disconnected.
  phase='request validation';
  for(const req of [
    {op:'state',collection:1},{op:'state',collection:true,history:false},
    {op:'search',collection:before.page.collection},{op:'search',collection:false},
    {op:'search',collection:true,shelf:'wrong generation'},
    {op:'detail',track:t.id,collection:{}},{op:'detail',track:t.id,collection:true,prepare:true},
    {op:'cover',hash:t.cover,collection:true},
    {op:'read',track:t.id,sha256:t.sha256,offset:0,count:1,collection:true}
  ]){
    const reader=new Reader(args,initial,true);
    await reader.call(req).catch(()=>{});
    check(reader.refused&&!reader.child);
  }
  phase='browser setup';
  const engine=require('playwright')[mobile?'webkit':'chromium'];
  const tmp=fs.mkdtempSync(path.join(process.cwd(),'copy-profiles-'));
  const a=path.join(tmp,'first'),b=path.join(tmp,'second');
  async function visit(profile,offline,exercise){
    const reader=new Reader(args,{...initial,generation,collection:before.page.collection},offline);
    const options=mobile?{viewport:{width:390,height:844},hasTouch:true,isMobile:true}:{
      chromiumSandbox:true,
      args:['--mute-audio','--disable-background-networking','--disable-sync','--no-first-run',
        '--host-resolver-rules=MAP * ~NOTFOUND']
    };
    const ctx=await engine.launchPersistentContext(profile,{
      headless:true,serviceWorkers:'block',env:{...childEnv(),HOME:tmp},...options
    });
    let failed=false;
    try{
      await attach(ctx,reader);
      ctx.on('request',req=>{if(new URL(req.url()).origin!==origin)failed=true;});
      const page=ctx.pages()[0]||await ctx.newPage();
      page.on('pageerror',()=>{failed=true;});
      page.setDefaultTimeout(30_000);
      await page.goto(origin);
      if(offline){
        await page.locator('#saved[aria-pressed=true]').waitFor();
        check(await page.locator('#connection b').textContent()==='Offline');
      }else{
        await page.locator('#tracks .track[data-track="'+t.id+'"]').waitFor();
        check(await page.locator('#song').textContent()===t.title);
      }
      await exercise(page,reader);
    }finally{
      try{await ctx.close();}finally{if(!reader.offline)reader.close();}
    }
    check(!failed&&!reader.refused&&(!offline||!reader.child));
  }
  try{
    let original,renamed;
    phase='save';
    await visit(a,false,async(page,reader)=>{
      await page.locator('#download').click();
      await page.click('#saveSong');
      await page.waitForSelector('#download:enabled[aria-label^="Song saved"]');
      check(reader.readBytes===t.size);
      original=await page.evaluate(localCopy,t);
      check(original?.hash===t.sha256&&original.title===t.title&&original.collection===before.page.collection);
    });
    phase='persistent edit';
    await visit(a,false,async(page,reader)=>{
      await page.locator('#saved').click();
      await page.locator('#removeOffline').waitFor();
      check(equal(await page.evaluate(localCopy,t),original));
      await page.locator('#download').click();
      await page.getByRole('textbox',{name:'Offline title'}).fill(edited);
      await page.getByRole('button',{name:'Save title',exact:true}).click();
      await page.locator('#tracks .track b').filter({hasText:edited}).waitFor();
      renamed=await page.evaluate(localCopy,t);
      check(renamed?.title===edited&&equal(renamed.tags,[edited])&&renamed.collection===original.collection&&
        renamed.hash!==original.hash&&renamed.frames===original.frames);
      phase='disconnect';
      reader.close();
      await page.locator('#connection b').filter({hasText:'Offline'}).waitFor();
      check(equal(await page.evaluate(localCopy,t),renamed));
    });
    phase='independent profile';
    await visit(b,false,async page=>{
      check(await page.locator('#download').isEnabled());
      await page.locator('#saved').click();
      await empty(page);
    });
    phase='disconnected reopen and removal';
    await visit(a,true,async page=>{
      await page.locator('#removeOffline').waitFor();
      check(await page.locator('#tracks .track b').textContent()===edited);
      check(equal(await page.evaluate(localCopy,t),renamed));
      await page.locator('#removeOffline').click();
      await page.locator('#confirmRemove').click();
      await empty(page);
    });
    phase='durable removal';
    await visit(a,true,empty);
    phase='source comparison';
    const final=fixture(args);
    check(equal(final,initial));
    const after=await snapshot(args,final);
    check(before.bytes.equals(after.bytes)&&equal(before.detail,after.detail)&&equal(before.page,after.page));
  }finally{fs.rmSync(tmp,{recursive:true,force:true});}
}

run().then(()=>console.log(process.argv[2]==='--webkit'?'WebKit':'Chromium','Offline copy isolation passed with two profiles, durable edits, removal and unchanged source.'))
  .catch(()=>{console.error('Offline copy isolation failed during '+phase+'.');process.exitCode=1;});
