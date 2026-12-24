// Offline-only tests. Serve fixed demo bytes via intercepted in-process requests.
const assert=require('node:assert/strict');
const fs=require('node:fs'),path=require('node:path');
const {createHash}=require('node:crypto');

async function exercise(items){
  const loc=await import('/local.js'),[a,b]=items,original=window.fetch;
  function ok(value,label){if(!value)throw Error(label);}
  async function rejects(promise,expected){
    try{await promise;}catch(e){
      ok(e.name===expected||e.message.includes(expected),'expected '+expected+', got '+e.name);
      return;
    }
    throw Error('missing rejection '+expected);
  }
  const count=async n=>ok((await loc.savedItems()).length===n,'catalog count');
  const starts=[];
  let fault='';
  window.fetch=async(url,opts)=>{
    if(url.startsWith('/audio/')){
      const start=Number(opts.headers.Range.slice(6).split('-')[0]);
      starts.push(start);
      if(fault==='disconnect'&&start===524288)return new Response(null,{status:503});
      if(fault==='range')return new Response(null,{status:206});
    }
    const reply=await original(url,opts);
    if((fault==='cover'&&url.startsWith('/art/'))||(fault==='audio'&&url.startsWith('/audio/'))){
      const data=new Uint8Array(await reply.arrayBuffer());
      data[data.length-1]^=1;
      return new Response(data,{status:reply.status,headers:reply.headers});
    }
    return reply;
  };
  try{
    fault='range';
    await rejects(loc.save({...a,size:2**30+17}),'Source unavailable');
    ok(starts.length===1,'large file rejected before fetch');
    await loc.discard((await loc.pendingItems())[0]);
    fault='disconnect';
    await rejects(loc.save(a),'Source unavailable');
    await count(0);
    const pending=(await loc.pendingItems())[0];
    ok(pending.offset===524288,'checkpoint');
    fault='cover';
    starts.length=0;
    await rejects(loc.save(a),'Artwork changed');
    ok(starts[0]===524288,'retry downloaded prefix');
    await count(0);
    ok(!await loc.localAudio(pending.id)&&!await loc.localCover(a.cover),'partial publication');
    await rejects(loc.discard(pending),'changed in another window');
    fault='';
    starts.length=0;
    await loc.save(a);
    ok(!starts.length,'cover retry fetched audio');
    const [first]=await loc.savedItems();
    ok((await loc.localAudio(first.id)).size===a.size,'size');
    await loc.rename(first,'Edited offline');
    await rejects(loc.rename(first,'stale'),'changed in another window');
    await rejects(loc.remove(first),'changed in another window');
    await rejects(loc.save(a),'ConstraintError');
    const [edited]=await loc.savedItems();
    const copy=await loc.localAudio(first.id);
    let offset=4;
    for(let i=0;i<32;i++){
      const header=new DataView(await copy.slice(offset,offset+4).arrayBuffer()).getUint32(0);
      if((header>>>24&127)===4)break;
      offset+=4+(header&0xffffff);
    }
    ok(edited.title==='Edited offline'&&
      (await copy.slice(offset,offset+4096).text()).includes('TITLE=Edited offline'),'title overlay');
    fault='audio';
    await rejects(loc.save(b),'File changed');
    ok(!(await loc.pendingItems()).length,'bad digest retained');
    fault='';
    const ctl=new AbortController();
    await rejects(loc.save(b,p=>{if(p>0)ctl.abort();},ctl.signal),'AbortError');
    await count(1);
    ok((await loc.pendingItems())[0].offset===524288,'cancelled checkpoint');
    // A persisted prefix is untrusted, even when its length is still correct.
    const db=await new Promise((resolve,reject)=>{
      const request=indexedDB.open('mpx-copies');
      request.onsuccess=()=>resolve(request.result);
      request.onerror=()=>reject(request.error);
    });
    try{
      const job=(await loc.pendingItems())[0];
      await new Promise((resolve,reject)=>{
        const tx=db.transaction('chunks','readwrite');
        tx.oncomplete=resolve;
        tx.onabort=()=>reject(tx.error);
        tx.objectStore('chunks').put(new ArrayBuffer(524288),[job.id,0]);
      });
    }finally{db.close();}
    await rejects(loc.save(b),'File changed');
    await count(1);
    ok(!(await loc.pendingItems()).length,'corrupt checkpoint retained');
    await loc.save(b);
    await loc.remove(edited);
    ok(await loc.localCover(a.cover),'shared cover removed');
    const [other]=await loc.savedItems();
    await loc.remove(other);
    ok(!await loc.localCover(a.cover)&&!await loc.localAudio(other.id),'orphaned data');
    await loc.save(a);
    await rejects(loc.remove(first),'changed in another window');
    await loc.remove((await loc.savedItems())[0]);
    await count(0);

    // A late response must not recreate a discarded transfer.
    const wrapped=window.fetch;
    let release,entered;
    const gate=new Promise(resolve=>{release=resolve;});
    const held=new Promise(resolve=>{entered=resolve;});
    window.fetch=async(url,opts)=>{
      if(url.startsWith('/audio/')){entered();await gate;}
      return wrapped(url,opts);
    };
    const stale=loc.save(a);
    await held;
    await loc.discard((await loc.pendingItems())[0]);
    release();
    await rejects(stale,'changed in another window');
    ok(!(await loc.pendingItems()).length,'stale write');

    // Drive the shared app and list UI with an isolated, read-only playlist.
    const get=id=>document.getElementById(id);
    const wait=async(test,label)=>{
      const until=performance.now()+14000;
      while(!test()){
        if(performance.now()>until)throw Error('timeout '+label);
        await new Promise(resolve=>setTimeout(resolve,25));
      }
    };
    const notice=text=>wait(()=>get('notice').textContent.includes(text),text);
    let cancel=true,checks=0;
    window.fetch=async(url,opts)=>{
      if(url==='/api'){
        const req=JSON.parse(opts.body);
        if(req.op==='playlists'){
          const list={name:'Test',id:'offline-test',rev:2,tracks:[a.id,b.id,a.id]};
          const result=req.action==='list'?{lists:[list]}:{current:++checks===1&&req.expected===2};
          return new Response(JSON.stringify({ok:true,result}));
        }
      }
      if(cancel&&url.startsWith('/audio/')&&opts.headers.Range.startsWith('bytes=524288-')){
        cancel=false;
        get('cancelDownload').click();
        throw new DOMException('Cancelled','AbortError');
      }
      return wrapped(url,opts);
    };
    await wait(()=>get('tracks').children.length===2,'app album');
    get('download').click();
    await notice('Download cancelled');
    await count(0);
    await wait(()=>!get('incompleteDownloads').hidden,'pending controls');
    get('incompleteDownloads').click();
    const resume=()=>Array.from(get('body').querySelectorAll('button')).find(b=>b.textContent==='Resume');
    await wait(resume,'resume control');
    starts.length=0;
    resume().click();
    await notice('Saved and verified');
    ok(starts[0]===524288,'resume button restarted');
    await count(1);
    get('saveAlbum').click();
    await notice('2 tracks offline · 1 newly saved');
    await count(2);
    get('saved').click();
    await wait(()=>!get('removeOffline').hidden&&get('tracks').children.length===2,'saved view');
    get('removeOffline').click();
    get('confirmRemove').click();
    await notice('Removed from this device');
    await count(1);
    get('library').click();
    await wait(()=>!get('saveAlbum').hidden&&get('tracks').children.length===2,'collection');
    get('playlists').click();
    const open=()=>document.querySelector('[data-playlist="offline-test"]');
    await wait(open,'test playlist');
    open().click();
    const action=()=>document.querySelector('[data-action="offline"]');
    await wait(action,'playlist save');
    action().click();
    await notice('2 tracks offline · 1 newly saved');
    await count(2);
    ok(checks===1&&get('audio').paused,'playlist revision or playback');
  }finally{window.fetch=original;}
}

// Node driver

async function hashes(){
  const source=fs.readFileSync(path.join(__dirname,'../web/local.js'),'utf8');
  const hashCode=source.split('// Version 1 audio')[0]+'\nexport {Sha256};';
  const {Sha256}=await import('data:text/javascript;base64,'+Buffer.from(hashCode).toString('base64'));
  for(const n of [0,1,55,56,63,64,65,127,128]){
    const bytes=Uint8Array.from({length:n},(_,i)=>i);
    assert.equal(new Sha256().update(bytes.buffer,true),createHash('sha256').update(bytes).digest('hex'));
  }
  // Cross the 32-bit bit-length boundary with one reusable buffer.
  const block=new Uint8Array(524288),sha=new Sha256(),ref=createHash('sha256');
  for(let i=0;i<1024;i++){
    block[0]=i;
    sha.update(block.buffer,false);
    ref.update(block);
  }
  const tail=Uint8Array.of(1,2,3);
  assert.equal(sha.update(tail.buffer,true),ref.update(tail).digest('hex'));
  console.log('SHA-256 padding and 512 MiB + 3 bytes passed');
}

async function main(){
  await hashes();
  if(process.argv[2]==='--hash-only')return;
  const args=process.argv.slice(2);
  assert.ok(args.length===3&&args[1]==='serve','Pass the disposable demo binary, serve and index path');
  const {chromium}=require('playwright');
  const {Bridge,attach,origin,childEnv}=require('../tools/client.cjs');
  const bridge=new Bridge(args);
  const browser=await chromium.launch({env:childEnv(),headless:true,chromiumSandbox:true,
    args:['--mute-audio','--disable-background-networking','--host-resolver-rules=MAP * ~NOTFOUND']});
  try{
    const ctx=await browser.newContext({serviceWorkers:'block'});
    await attach(ctx,bridge);
    const page=await ctx.newPage(),errors=[];
    page.on('pageerror',error=>errors.push(error.name));
    const rows=(await bridge.call({op:'search'})).result.items.slice(0,2);
    const items=[];
    for(const row of rows)items.push((await bridge.call({op:'detail',track:row.id,prepare:true})).result);
    assert.equal(items.length,2);
    assert.ok(items.every(t=>t.mime==='audio/flac'&&t.size>524288&&t.cover&&
      t.release===items[0].release&&t.cover===items[0].cover));
    await page.goto(origin);
    await page.waitForSelector('#tracks .track');
    await page.evaluate(exercise,items);
    assert.deepEqual(errors,[]);
    console.log('Offline resume, verification, stale writes, edits, cancellation, album, playlist and removal passed');
  }finally{bridge.close();await browser.close();}
}
main().catch(error=>{console.error(error.message);process.exitCode=1;});
