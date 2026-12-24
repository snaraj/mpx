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
  const tables={catalog:new Map(),audio:new Map(),chunks:new Map(),pending:new Map(),covers:new Map()};
  const encode=JSON.stringify;
  const bound=(lo,hi,openLo,openHi)=>({includes:k=>{
    if(Array.isArray(k))return k[0]===lo[0]&&k[1]>=lo[1]&&k[1]<(openHi?hi[1]:hi[1]+1);
    return k>=lo&&k<=hi;
  }});
  function transaction(names,mode){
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
        if(tables.pauseAfterCommit){
          const pause=tables.pauseAfterCommit;
          tables.pauseAfterCommit=null;
          return pause(()=>tx.oncomplete());
        }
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
  const tables=storage(),files=new Map(),requests=[],resolved=[],events=[];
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
  let hold,corrupt=false;
  globalThis.fetch=async(url,{headers,signal})=>{
    const id=url.split('/')[2],{row,bytes}=files.get(id);
    assert.equal(url,loc.audioUrl(row)+'/download');
    const [first,last]=headers.Range.slice(6).split('-').map(Number);
    assert.ok(last-first<chunk);
    requests.push([id,first]);
    if(hold?.id===id&&hold.offset===first){
      const gate=hold;
      hold=null;
      gate.enter(signal);
      await gate.block;
    }
    const data=bytes.slice(first,last+1);
    if(corrupt)data[0]^=1;
    return new Response(data,{status:206,headers:{'Content-Type':row.mime,
      'Content-Range':'bytes '+first+'-'+last+'/'+row.size}});
  };
  function stall(row,offset=0){
    let enter,release;
    const entered=new Promise(r=>{enter=r;}),block=new Promise(r=>{release=r;});
    hold={id:row.id,offset,enter,block};
    return {entered,release};
  }
  const failures=[];
  const q=loc.queueDownloads(resolve,(item,p)=>events.push([item.id,p]),(...args)=>failures.push(args));
  const a=fixture(1,chunk*5+17),b=fixture(2),c=fixture(3),d=fixture(4);
  const abort={name:'AbortError'};
  const ctl=new AbortController(),other=new AbortController();
  const gate=stall(a);
  q.warm(deferred(a));
  const first=q.get(deferred(a),ctl.signal);
  const second=q.get(deferred(a),other.signal);
  const token=await gate.entered;
  ctl.abort();
  await assert.rejects(first,abort);
  assert.ok(!token.aborted);
  gate.release();
  const read=await second;
  assert.equal(getEventListeners(other.signal,'abort').length,0);
  assert.deepEqual(resolved,[a.id]);
  assert.equal(requests.length,6);
  assert.equal(events.at(-1)[1],100);
  const original=files.get(a.id).bytes;
  assert.deepEqual(await read(7,a.size),original.slice(7));
  assert.deepEqual(await read(chunk-2,chunk+2),original.slice(chunk-2,chunk+2));
  assert.equal(tables.maxChunks,4,'read exceeded 2 MiB');
  assert.equal((await read(a.size,a.size)).length,0);
  for(const range of [[-1,0],[0,a.size+1],[4,3],[0,1.5]])await assert.rejects(read(...range),RangeError);
  await assert.rejects(read(0,1,ctl.signal),abort);
  const [saved]=await loc.savedItems();
  await loc.rename(saved,'An offline TITLE');
  const cached=await q.get(deferred(a));
  assert.deepEqual(await cached(0,60),original.slice(0,60));
  assert.match(await (await loc.localAudio(saved.id)).slice(0,60).text(),/TITLE=An offline TITLE/);
  assert.equal(resolved.length,1);
  assert.equal(requests.length,6);
  await assert.rejects(q.get({...deferred(a),version:'changed'}),/Recording changed/);
  const rescanned={...a,version:hash('rescanned')};
  files.get(a.id).row=rescanned;
  assert.deepEqual(await (await q.get(deferred(rescanned)))(0,40),original.slice(0,40));
  assert.equal(requests.length,6);
  assert.equal((await loc.savedItems())[0].title,'An offline TITLE');
  console.log('Exact identity, deferred hits, shared waits, original ranges and edit preservation passed');

  for(let i=0;i<1000;i++){
    q.warm(i%2?c:b);
    const cancelled=new AbortController();
    const pending=q.get(i%2?b:c,cancelled.signal);
    cancelled.abort();
    await assert.rejects(pending,abort);
    assert.equal(getEventListeners(cancelled.signal,'abort').length,0);
  }
  q.warm(b);
  q.warm(c);
  const stalled=stall(c,chunk);
  const prefetch=await stalled.entered;
  assert.equal(requests.length,8);
  await q.get(a);
  assert.ok(prefetch.aborted);
  await tick();
  assert.deepEqual(await loc.pendingItems(),[],'stalled prefetch left a partial');
  stalled.release();
  await tick();
  assert.equal(tables.chunks.size,6);
  const active=stall(b,chunk);
  const seeking=new AbortController();
  const waiting=q.get(b,seeking.signal);
  await active.entered;
  seeking.abort();
  await assert.rejects(waiting,abort);
  await tick();
  assert.deepEqual(await loc.pendingItems(),[],'stale seek left a partial');
  active.release();
  await tick();
  assert.equal(tables.chunks.size,6);
  corrupt=true;
  await assert.rejects(q.get(b),/File changed/);
  corrupt=false;
  assert.deepEqual(await loc.pendingItems(),[]);
  assert.equal(tables.chunks.size,6);
  console.log('1,000 skips, debounce, preemption, stale seeks and digest failure passed');

  const normal=stall(b);
  const saving=loc.save(b);
  await normal.entered;
  const joining=q.get(b);
  await tick();
  assert.equal(requests.filter(([id,n])=>id===b.id&&n===0).length,3);
  normal.release();
  await saving;
  const joined=await joining;
  assert.deepEqual(await joined(0,4),original.slice(0,4));
  const stop=new AbortController();
  await assert.rejects(loc.save(c,p=>{if(p>0)stop.abort();},stop.signal),abort);
  const prior=await loc.pendingItems();
  await assert.rejects(q.get(c),/Finish or resume/);
  assert.deepEqual(await loc.pendingItems(),prior);
  const late=stall(d,chunk);
  q.warm(d);
  await late.entered;
  const promoted=q.get(d);
  const takeover=stall(d,chunk);
  const resumed=loc.save(d);
  await takeover.entered;
  const owned=await loc.pendingItems();
  late.release();
  await tick();
  assert.deepEqual(await loc.pendingItems(),owned);
  assert.deepEqual(failures,[],'a new owner is not a cleanup failure');
  takeover.release();
  await resumed;
  await promoted;
  assert.equal((await loc.savedItems()).length,3);
  assert.deepEqual(await loc.pendingItems(),prior);
  assert.equal((await loc.savedItems()).find(t=>t.id===saved.id).title,'An offline TITLE');
  console.log('Explicit save joining, checkpoint protection and normal takeover passed');

  const next=fixture(7,80),warming=stall(next);
  q.warm(deferred(next));
  await warming.entered;
  warming.release();
  await tick();
  assert.ok((await loc.savedItems()).some(t=>t.id===key(next)));
  const before=[resolved.length,requests.length];
  await q.get(deferred(next));
  assert.deepEqual([resolved.length,requests.length],before);
  console.log('Completed prefetch reused without resolution or transfer');

  // Abort after the claim commits, before its completion event reaches the caller.
  const retry=fixture(8,80),seek=new AbortController();
  const committed=new Promise(r=>{tables.pauseAfterCommit=r;});
  const stale=q.get(retry,seek.signal);
  const complete=await committed;
  seek.abort();
  const reselected=q.get(retry);
  setImmediate(complete);
  await assert.rejects(stale,abort);
  const replay=await reselected;
  await tick();
  assert.deepEqual(await replay(0,retry.size),files.get(retry.id).bytes);
  assert.deepEqual(await loc.pendingItems(),prior);
  assert.deepEqual(failures,[]);
  console.log('Immediate reselection during claim completion passed');

  const legacy=fixture(5);
  const store=(table,k,v)=>tables[table].set(JSON.stringify(k),v);
  const old={...legacy,sourceId:legacy.id,id:key(legacy)};
  store('catalog',old.id,old);
  store('audio',old.id,new Blob([files.get(legacy.id).bytes],{type:legacy.mime}));
  const bareRead=await q.get(legacy);
  await loc.rename(old,'Legacy edit');
  const legacyRead=await q.get(legacy);
  assert.deepEqual(await legacyRead(0,40),files.get(legacy.id).bytes.slice(0,40));
  assert.match(await (await loc.localAudio(old.id)).slice(0,48).text(),/Legacy edit/);
  store('audio',old.id,new Blob([new Uint8Array(legacy.size)]));
  for(const pinned of [bareRead,legacyRead]){
    assert.deepEqual(await pinned(0,40),files.get(legacy.id).bytes.slice(0,40));
    assert.deepEqual(await pinned(chunk,legacy.size),files.get(legacy.id).bytes.slice(chunk));
  }
  await assert.rejects(q.get(legacy),/Original bytes unavailable/);
  const closingTrack=fixture(6),inFlight=stall(closingTrack);
  const work=q.get(closingTrack);
  const closing=await inFlight.entered;
  q.close();q.close();
  await assert.rejects(work,abort);
  assert.ok(closing.aborted);
  inFlight.release();
  await tick();
  await assert.rejects(q.get(a),abort);
  await assert.rejects(read(0,4),abort);
  await assert.rejects(bareRead(0,4),abort);
  assert.deepEqual(await loc.pendingItems(),prior);
  assert.deepEqual(failures,[]);
  console.log('Legacy validation and close passed');

  // A failed discard must surface separately from the original download error.
  const broken=fixture(9);
  const closingQueue=loc.queueDownloads(resolve,undefined,(...args)=>failures.push(args));
  tables.failDelete='pending';
  corrupt=true;
  await assert.rejects(closingQueue.get(broken),/File changed/);
  corrupt=false;
  assert.deepEqual(failures,[[]]);
  await loc.discard((await loc.pendingItems()).find(job=>job.id===key(broken)));

  // A failed chunk deletion rolls back the pending deletion too. Report it
  // once, without storage details, even if the fetch outlives the session.
  const blocked=stall(broken,chunk);
  const pending=closingQueue.get(broken);
  await blocked.entered;
  tables.failDelete='chunks';
  closingQueue.close();
  await assert.rejects(pending,abort);
  await tick();
  assert.deepEqual(failures,[[],[]]);
  const partial=(await loc.pendingItems()).find(job=>job.id===key(broken));
  assert.equal(partial.offset,chunk);
  assert.ok(tables.chunks.has(JSON.stringify([partial.id,0])));
  blocked.release();
  await tick();
  assert.deepEqual(failures,[[],[]]);
  await loc.discard(partial);
  assert.deepEqual(await loc.pendingItems(),prior);
  console.log('Cleanup failures before and after close reported once each without details');
}
const timeout=setTimeout(()=>{console.error('Queue test timed out');process.exit(1);},10000);
run().catch(e=>{console.error(e.name,e.message,e.stack.split('\n').find(s=>s.includes('queue-store.cjs')));process.exitCode=1;})
  .finally(()=>clearTimeout(timeout));
