// node tests/queue-store.cjs — synthetic records only. No browser, files from
// a library, persistent storage or network. Exercise the real download path.
const assert=require('node:assert/strict');
const {createHash}=require('node:crypto');
const {getEventListeners}=require('node:events');
const fs=require('node:fs'),path=require('node:path');
const tick=()=>new Promise(resolve=>setImmediate(resolve));

const hash=data=>createHash('sha256').update(data).digest('hex');
const chunk=524288;

// A serialized IDB fixture for the five v2 stores. Run request callbacks
// inside the transaction, committing a staged map only on success.
function storage(){
  const tables={writes:0,catalog:new Map(),audio:new Map(),chunks:new Map(),pending:new Map(),covers:new Map()};
  const encode=JSON.stringify;
  const bound=(lo,hi,openLo,openHi)=>({includes:k=>{
    if(Array.isArray(k))return k[0]===lo[0]&&k[1]>=lo[1]&&k[1]<(openHi?hi[1]:hi[1]+1);
    return k>=lo&&k<=hi;
  }});
  function transaction(names,mode){
    if(mode==='readwrite')tables.writes++;
    let aborted=false;
    const requests=[],tx={abort(){aborted=true;},objectStore};
    const staged={};
    function request(work){
      const req={};
      requests.push(()=>{req.result=work(req);req.onsuccess?.();});
      return req;
    }
    function objectStore(name){
      const table=()=>staged[name];
      const entries=range=>Array.from(table(),([key,value])=>[JSON.parse(key),value])
        .filter(([key])=>!range||range.includes(key));
      const put=(value,key=value.id)=>request(()=>table().set(encode(key),structuredClone(value)));
      return {
        get:k=>request(()=>structuredClone(table().get(encode(k)))),
        getKey:k=>request(()=>table().has(encode(k))?k:undefined),
        getAll:r=>request(()=>structuredClone(entries(r).map(([,v])=>v))),
        put,add:(value,key=value.id)=>request(()=>{
          assert.ok(!table().has(encode(key)),'overwrote a published copy');
          table().set(encode(key),structuredClone(value));
        }),
        delete:key=>request(()=>{
          if(tables.failDelete===name){
            tables.failDelete=null;
            tx.error=new DOMException('Synthetic deletion detail','UnknownError');
            return tx.abort();
          }
          if(key?.includes&&typeof key==='object'){
            for(const [k] of entries(key))table().delete(encode(k));
          }else table().delete(encode(key));
        }),
        openCursor:range=>request(req=>{
          const rows=entries(range).sort(([a],[b])=>a[1]-b[1]);
          tables.maxChunks=Math.max(tables.maxChunks||0,rows.length);
          function next(){
            const row=rows.shift();
            return row&&{key:row[0],value:row[1],continue(){
              requests.push(()=>{req.result=next();req.onsuccess();});
            }};
          }
          return next();
        })
      };
    }
    queueMicrotask(()=>{
      for(const name of [names].flat())staged[name]=new Map(tables[name]);
      while(!aborted&&requests.length)requests.shift()();
      if(aborted)return tx.onabort();
      if(mode==='readwrite'){
        Object.assign(tables,staged);
      }
      tx.oncomplete?.();
    });
    return tx;
  }
  globalThis.indexedDB={open(){
    const req={result:{transaction}};
    queueMicrotask(()=>req.onsuccess());
    return req;
  }};
  globalThis.IDBKeyRange={bound};
  return tables;
}

async function run(){
  const tables=storage(),files=new Map(),requests=[],resolved=[];
  const source=fs.readFileSync(path.join(__dirname,'../web/local.js'),'utf8');
  const loc=await import('data:text/javascript;base64,'+Buffer.from(source).toString('base64'));
  globalThis.location={protocol:'mpx:'};
  function fixture(i,size=chunk+37){
    // FLAC marker and a synthetic Vorbis comment block. No audio frames.
    const bytes=new Uint8Array(size).fill(i);
    bytes.set([102,76,97,67,132,0,0,8,0,0,0,0,0,0,0,0]);
    const row={id:i.toString(16).padStart(32,'0'),size,mime:'audio/flac',
      title:'Original',version:hash('version'+i),sha256:hash(bytes),tags:{}};
    files.set(row.id,{row,bytes});
    return row;
  }
  const deferred=row=>({...row,sha256:''});
  const key=row=>row.id+':'+row.sha256;
  const resolve=async(item,signal)=>{
    signal.throwIfAborted();
    resolved.push(item.id);
    return files.get(item.id).row;
  };
  const starts=row=>requests.filter(([id])=>id===row.id).map(([,n])=>n);
  let hold,fault='',disconnected=false;
  globalThis.fetch=async(url,{headers,signal})=>{
    const id=url.split('/')[2],{row,bytes}=files.get(id);
    assert.equal(url,loc.audioUrl(row)+(location.protocol==='mpx:'?'/download':''));
    assert.equal(disconnected,false,'attempted disconnected transfer');
    const [first,last]=headers.Range.slice(6).split('-').map(Number);
    assert.equal(first%chunk,0);
    assert.equal(last,Math.min(row.size,first+chunk)-1);
    requests.push([id,first]);
    if(hold?.id===id&&hold.offset===first){
      const gate=hold;
      hold=null;
      gate.enter(signal);
      await gate.block;
    }
    const length=last-first+1;
    const data=bytes?bytes.slice(first,last+1):new Uint8Array(length);
    if(fault==='digest')data[0]^=1;
    return new Response(fault==='short'?data.slice(1):fault==='long'?new Uint8Array(length+1):data,
      {status:fault==='status'?200:206,headers:{'Content-Type':fault==='type'?'audio/mpeg':row.mime,
        'Content-Range':'bytes '+first+'-'+last+'/'+(row.size+(fault==='range'?1:0))}});
  };
  function stall(row,offset=0){
    let enter,release;
    const entered=new Promise(r=>{enter=r;}),block=new Promise(r=>{release=r;});
    hold={id:row.id,offset,enter,block};
    return {entered,release};
  }
  const q=loc.playbackCache(resolve);
  const a=fixture(1,chunk*5+17),b=fixture(2),c=fixture(3),d=fixture(4);
  const abort={name:'AbortError'},original=files.get(a.id).bytes;
  const search=Object.freeze({...deferred(a),tags:undefined});
  const ctl=new AbortController(),other=new AbortController();
  const [read,again]=await Promise.all([q.read(search,ctl.signal),q.read(search,other.signal)]);
  assert.equal(search.sha256,'');
  assert.deepEqual(resolved,[a.id]);
  assert.deepEqual(requests,[],'opening the reader waited on media');
  assert.equal(getEventListeners(other.signal,'abort').length,0);
  const gate=stall(a);
  const one=read(0,42,ctl.signal),two=again(0,42,other.signal);
  const token=await gate.entered;
  ctl.abort();
  await assert.rejects(one,abort);
  assert.ok(!token.aborted);
  gate.release();
  const head=await two;
  assert.equal(getEventListeners(other.signal,'abort').length,0);
  assert.deepEqual(head,original.slice(0,42));
  head.fill(0);
  assert.deepEqual(await read(0,42),original.slice(0,42));
  assert.deepEqual(starts(a),[0],'startup fetched beyond first block');
  assert.deepEqual(await read(chunk-2,chunk+2),original.slice(chunk-2,chunk+2));
  assert.deepEqual(await read(7,a.size),original.slice(7));
  assert.deepEqual(starts(a),[0,chunk,2*chunk,3*chunk,4*chunk,5*chunk]);
  assert.equal((await read(a.size,a.size)).length,0);
  for(const range of [[-1,0],[0,a.size+1],[4,3],[0,1.5]])await assert.rejects(read(...range),RangeError);
  await assert.rejects(read(0,1,ctl.signal),abort);
  await assert.rejects(q.read(a,ctl.signal),abort);
  assert.deepEqual(await (await q.read(a))(0,42),original.slice(0,42));
  assert.equal(requests.length,6);
  console.log('Bounded startup, deferred pin, shared ranges, caller isolation and cancellation passed');

  const next=fixture(7,chunk*2+80),warming=stall(next,2*chunk);
  q.warm(deferred(next));
  q.warm(deferred(next));
  await warming.entered;
  // The same recording can appear as a search result and a prepared detail.
  const promoted=await q.read(next);
  assert.deepEqual(await promoted(0,42),files.get(next.id).bytes.slice(0,42));
  warming.release();
  await tick();
  q.warm(null);
  disconnected=true;
  for(const row of [next,deferred(next),next]){
    assert.deepEqual(await (await q.read(row))(0,next.size),files.get(next.id).bytes);
  }
  disconnected=false;
  assert.deepEqual(starts(next),[0,chunk,chunk*2]);
  assert.equal(resolved.filter(id=>id===next.id).length,1);
  assert.equal(tables.writes,0);

  for(let i=0;i<1000;i++){
    q.warm(i%2?c:b);
    const cancelled=new AbortController();
    const pending=q.read(i%2?b:c,cancelled.signal);
    cancelled.abort();
    await assert.rejects(pending,abort);
    assert.equal(getEventListeners(cancelled.signal,'abort').length,0);
  }
  q.warm(b);
  q.warm(c);
  const stalled=stall(c,chunk);
  const prefetch=await stalled.entered;
  assert.deepEqual(starts(b),[]);
  q.warm(d);
  assert.ok(prefetch.aborted);
  q.warm(null);
  stalled.release();
  await tick();
  assert.deepEqual(starts(d),[]);
  assert.deepEqual(await (await q.read(c))(0,c.size),files.get(c.id).bytes);
  assert.deepEqual(starts(c),[0,chunk,chunk],'manual skip fetched a completed prefix again');
  const pause=stall(b,chunk);
  q.warm(b);
  const paused=await pause.entered;
  q.warm(null);
  assert.ok(paused.aborted);
  pause.release();
  await tick();
  const active=stall(b,chunk);
  const seeking=new AbortController();
  const rb=await q.read(b);
  const waiting=rb(chunk,b.size,seeking.signal);
  const seekingToken=await active.entered;
  seeking.abort();
  await assert.rejects(waiting,abort);
  assert.ok(seekingToken.aborted);
  const retry=rb(chunk,b.size);
  active.release();
  assert.deepEqual(await retry,files.get(b.id).bytes.slice(chunk));
  assert.deepEqual(starts(b),[0,chunk,chunk,chunk]);
  assert.equal(tables.writes,0);
  console.log('Full prefetch, disconnected replay, 1,000 skips, stale seeks and pause passed');

  let release,entered;
  const preparing=new Promise(r=>{entered=r;});
  const delayed=loc.playbackCache((item,signal)=>{
    entered(signal);
    return new Promise(r=>{release=()=>r(files.get(item.id).row);});
  });
  const pending=delayed.read(deferred(d));
  const preparingSignal=await preparing;
  delayed.clear();
  assert.ok(preparingSignal.aborted);
  await assert.rejects(pending,abort);
  release();
  await tick();
  assert.deepEqual(starts(d),[],'cleared lookup started a transfer');

  q.clear();
  const closing=stall(d),rd=await q.read(d);
  const work=rd(0,4);
  const closingToken=await closing.entered;
  q.clear();q.clear();
  await assert.rejects(work,abort);
  assert.ok(closingToken.aborted);
  closing.release();
  await tick();
  await assert.rejects(rd(0,4),abort);
  assert.deepEqual(await (await q.read(d))(0,4),original.slice(0,4));
  assert.deepEqual(starts(d),[0,0]);
  const bad=fixture(8);
  for(fault of ['status','type','range','short','long','digest']){
    q.clear();
    const reader=await q.read(bad);
    const expected={short:/Incomplete/,long:/Oversized/,digest:/File changed/};
    await assert.rejects(reader(0,bad.size),expected[fault]||/Source unavailable/);
  }
  fault='';
  const poisoned=await q.read(bad),tail=stall(bad,chunk);
  assert.deepEqual(await poisoned(0,42),files.get(bad.id).bytes.slice(0,42));
  q.warm(bad);
  await tail.entered;
  fault='digest';
  tail.release();
  await tick();
  fault='';
  await assert.rejects(poisoned(0,42),/File changed/,'bad preload was reused by an open reader');
  location.protocol='https:';
  assert.deepEqual(await (await q.read(bad))(0,bad.size),files.get(bad.id).bytes);
  location.protocol='mpx:';
  for(const patch of [{id:'bad'},{size:0},{mime:'text/html'},{sha256:'bad'},{sha256:'',version:''},
    {sha256:'',version:'changed'},{sha256:'',size:bad.size+1}]){
    await assert.rejects(q.read({...bad,...patch}),/Recording changed/);
  }
  const changed=loc.playbackCache(async row=>({...bad,id:b.id,version:row.version}));
  await assert.rejects(changed.read(deferred(bad)),/Recording changed/);
  const large={...fixture(9,80),size:2**32+17};
  files.set(large.id,{row:large});
  const prefix=stall(large,3*chunk);
  q.warm(large);
  await prefix.entered;
  prefix.release();
  await tick();
  assert.deepEqual(starts(large),[0,chunk,2*chunk,3*chunk],'oversize warm exceeded rolling window');
  const stream=await q.read(large);
  for(let i=0;i<9;i++)assert.equal((await stream(i*chunk,i*chunk+1))[0],0);
  assert.equal(starts(large).length,9);
  for(const i of [10,11,12,13]){
    const replacement=fixture(i,90),edit=stall(replacement);
    q.warm(replacement);
    const transfer=await edit.entered;
    q.warm(null);
    assert.ok(transfer.aborted);
    edit.release();
    await tick();
  }
  assert.equal((await stream(8*chunk,8*chunk+1))[0],0);
  assert.equal(starts(large).length,9,'edits discarded current playback');
  q.clear();
  assert.equal(tables.writes,0,'playback opened a write transaction');
  console.log('Reusable clear, strict responses, digest rejection, identity and oversize bounds passed');

  // A manual save owns its own writes. Sharing its active range cannot
  // cancel the save or make playback wait for the rest of the recording.
  const normal=stall(b);
  const saving=loc.save(b,undefined,new AbortController().signal);
  const owner=await normal.entered;
  const joined=await q.read(b);
  const before=starts(b).length;
  const stop=new AbortController();
  const quitting=joined(0,4,stop.signal),playing=joined(0,4);
  await tick();
  stop.abort();
  await assert.rejects(quitting,abort);
  assert.ok(!owner.aborted);
  assert.equal(starts(b).length,before);
  const finish=stall(b,chunk);
  normal.release();
  await finish.entered;
  assert.deepEqual(await playing,original.slice(0,4));
  finish.release();
  await saving;
  const cancel=new AbortController();
  await assert.rejects(loc.save(c,p=>{if(p>0)cancel.abort();},cancel.signal),abort);
  const prior=await loc.pendingItems(),writes=tables.writes;
  assert.equal(prior[0].offset,chunk);
  assert.ok(tables.chunks.get(JSON.stringify([prior[0].id,0])) instanceof ArrayBuffer);
  const partial=stall(c,chunk);
  q.warm(c);
  await partial.entered;
  partial.release();
  await tick();
  assert.deepEqual(await (await q.read(c))(0,c.size),files.get(c.id).bytes);
  q.clear();
  assert.deepEqual(await loc.pendingItems(),prior);
  assert.equal(tables.writes,writes,'playback wrote to a manual checkpoint');
  const resume=starts(c).length;
  await loc.save(c);
  assert.deepEqual(starts(c).slice(resume),[chunk]);
  await assert.rejects(loc.discard(prior[0]),/changed in another window/);
  await assert.rejects(loc.save(c),{name:'ConstraintError'});
  const late=stall(d,chunk),superseded=loc.save(d);
  await late.entered;
  const takeover=stall(d,chunk),resumed=loc.save(d);
  await takeover.entered;
  const owned=await loc.pendingItems();
  late.release();
  await assert.rejects(superseded,/changed in another window/);
  assert.deepEqual(await loc.pendingItems(),owned);
  takeover.release();
  await resumed;
  assert.deepEqual(await loc.pendingItems(),[]);
  assert.equal((await loc.savedItems()).length,3);
  fault='digest';
  await assert.rejects(loc.save(bad),/File changed/);
  fault='';
  assert.deepEqual(await loc.pendingItems(),[]);
  const interrupted=new AbortController();
  await assert.rejects(loc.save(bad,p=>{if(p>0)interrupted.abort();},interrupted.signal),abort);
  const [incomplete]=await loc.pendingItems();
  tables.failDelete='chunks';
  await assert.rejects(loc.discard(incomplete),{name:'UnknownError'});
  assert.deepEqual(await loc.pendingItems(),[incomplete]);
  assert.ok(tables.chunks.has(JSON.stringify([incomplete.id,0])));
  await loc.discard(incomplete);
  console.log('Explicit transfer ownership, resume, takeover, verification and atomic discard passed');

  await loc.save(a);
  const saved=(await loc.savedItems()).find(t=>t.id===key(a));
  await loc.rename(saved,'An offline TITLE');
  const edited=(await loc.savedItems()).find(t=>t.id===saved.id);
  assert.match(await (await loc.localAudio(saved.id)).slice(0,60).text(),/TITLE=An offline TITLE/);
  tables.maxChunks=0;
  const isolated=[tables.writes,requests.length,resolved.length];
  disconnected=true;
  q.warm(edited);
  for(const row of [edited,a,deferred(a)]){
    const cached=await q.read(row);
    assert.deepEqual(await cached(0,60),original.slice(0,60));
    assert.deepEqual(await cached(7,a.size),original.slice(7));
    await assert.rejects(cached(-1,0),RangeError);
  }
  assert.equal(tables.maxChunks,4,'read exceeded 2 MiB');
  await assert.rejects(q.read({...edited,sourceId:b.id}),/Recording changed/);
  await assert.rejects(q.read({...edited,id:key(next),sourceId:next.id,sha256:next.sha256}),/Offline copy unavailable/);
  assert.deepEqual([tables.writes,requests.length,resolved.length],isolated);
  disconnected=false;
  const rescanned={...a,version:hash('rescanned')};
  files.get(a.id).row=rescanned;
  assert.deepEqual(await (await q.read(deferred(rescanned)))(0,40),original.slice(0,40));
  assert.equal(requests.length,isolated[1]);
  assert.equal(resolved.length,isolated[2]+1);
  assert.equal(tables.writes,isolated[0]);
  assert.equal((await loc.savedItems()).find(t=>t.id===saved.id).title,'An offline TITLE');
  console.log('Offline IDs, disconnected pinned and deferred hits, original bytes and edit isolation passed');

  const legacy=fixture(5);
  const store=(table,k,v)=>tables[table].set(JSON.stringify(k),v);
  const old={...legacy,sourceId:legacy.id,id:key(legacy)};
  store('catalog',old.id,old);
  store('audio',old.id,new Blob([files.get(legacy.id).bytes],{type:legacy.mime}));
  q.warm(old);
  await new Promise(resolve=>setTimeout(resolve,160));
  tables.catalog.delete(JSON.stringify(old.id));
  await assert.rejects(q.read(old),/Offline copy unavailable/);
  store('catalog',old.id,old);
  const bareRead=await q.read(legacy);
  await loc.rename(old,'Legacy edit');
  const legacyRead=await q.read(old);
  assert.deepEqual(await legacyRead(0,40),files.get(legacy.id).bytes.slice(0,40));
  assert.match(await (await loc.localAudio(old.id)).slice(0,48).text(),/Legacy edit/);
  store('audio',old.id,new Blob([new Uint8Array(legacy.size)]));
  for(const pinned of [bareRead,legacyRead]){
    assert.deepEqual(await pinned(0,40),files.get(legacy.id).bytes.slice(0,40));
    assert.deepEqual(await pinned(chunk,legacy.size),files.get(legacy.id).bytes.slice(chunk));
  }
  await assert.rejects(q.read(legacy),/Original bytes unavailable/);
  await assert.rejects(q.read(old),/Original bytes unavailable/);
  q.clear();
  await assert.rejects(bareRead(0,4),abort);
  await assert.rejects(legacyRead(0,4),abort);
  assert.deepEqual(await loc.pendingItems(),[]);
  console.log('Legacy original validation, immutable readers and clear passed');

  // A withdrawn hint can leave an unsaved prefix in the temporary cache.
  // A new admission must see a later publication without flushing readers.
  for(const id of [14,15]){
    const row=fixture(id,3*chunk+17),item=id===14?row:deferred(row);
    const download=stall(row,chunk),save=loc.save(row,undefined,new AbortController().signal);
    const owner=await download.entered;
    const prefix=stall(row);
    q.warm(item);
    await prefix.entered;
    prefix.release();
    await tick();
    q.warm(null);
    assert.ok(!owner.aborted);
    download.release();
    await save;
    const before=[tables.writes,requests.length,resolved.length];
    disconnected=true;
    const offline=await q.read(item);
    assert.deepEqual(await offline(0,row.size),files.get(row.id).bytes);
    assert.deepEqual([tables.writes,requests.length,resolved.length],before);
    disconnected=false;
    q.clear();
  }

  // A pending read belongs to its existing caller. Publishing a copy can
  // serve a new reader without making it wait for that older media request.
  const row=fixture(16),priorRead=await q.read(row);
  const priorRange=stall(row),reading=priorRead(0,42);
  const priorSignal=await priorRange.entered;
  await loc.save(row);
  disconnected=true;
  const offline=await q.read(row);
  assert.deepEqual(await offline(0,row.size),files.get(row.id).bytes);
  assert.ok(!priorSignal.aborted);
  priorRange.release();
  assert.deepEqual(await reading,files.get(row.id).bytes.slice(0,42));
  q.clear();
  disconnected=false;

  // Publication can also overtake a deferred identity lookup. A new
  // admission with or without the pin must succeed before it completes.
  for(const id of [17,18]){
    const next=fixture(id);
    let started,finish;
    const ready=new Promise(resolve=>{started=resolve;});
    const identity=new Promise(resolve=>{finish=resolve;});
    const slow=loc.playbackCache((_,signal)=>{
      started(signal);
      return identity;
    });
    const earlier=slow.read(deferred(next));
    const originalSignal=await ready;
    await loc.save(next);
    disconnected=true;
    const fresh=await slow.read(id===17?next:deferred(next));
    assert.deepEqual(await fresh(0,next.size),files.get(next.id).bytes);
    assert.ok(!originalSignal.aborted);
    finish(next);
    assert.deepEqual(await (await earlier)(0,24),files.get(next.id).bytes.slice(0,24));
    slow.clear();
    disconnected=false;
  }
  console.log('New local copies during prefetch, identity lookup and active reads passed');
}
const timeout=setTimeout(()=>{console.error('Queue test timed out');process.exit(1);},10000);
run().catch(e=>{console.error(e.name,e.message,e.stack.split('\n').find(s=>s.includes('queue-store.cjs')));process.exitCode=1;})
  .finally(()=>clearTimeout(timeout));
