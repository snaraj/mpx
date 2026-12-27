'use strict';
// Real recorder, synthetic media events, deterministic clocks and a serialized
// IndexedDB fixture. No files from a library, browser, audio device or network.
const assert=require('node:assert/strict');
const fs=require('node:fs'),path=require('node:path');
const read=file=>fs.readFileSync(path.join(__dirname,'../web',file),'utf8');
const tick=()=>new Promise(resolve=>setImmediate(resolve));
let now=0,wall=Date.UTC(2025,6,1,2),requests=0;
const timers=new Map();
Object.defineProperty(globalThis,'performance',{value:{now:()=>now}});
Date.now=()=>wall+now;
globalThis.setTimeout=(fn,delay)=>{const id={};timers.set(id,{fn,at:now+delay});return id;};
globalThis.clearTimeout=id=>timers.delete(id);
globalThis.fetch=()=>{requests++;throw Error('unexpected network');};
globalThis.IDBKeyRange={lowerBound:(key,open)=>({key,open})};
function advance(delta){now+=delta;}
async function settle(){
  for(const [key,{fn,at}] of timers)if(at<=now){timers.delete(key);fn();}
  await tick();
}
function origin(){
  const settings=new Map(),state={opens:0,writes:0,control:new Map(),intervals:new Map()};
  const encode=JSON.stringify;
  globalThis.localStorage={getItem:k=>settings.get(k)??null,setItem:(k,v)=>settings.set(k,v),
    removeItem:k=>settings.delete(k)};
  function cmp(a,b){
    for(let i=0;i<a.length;i++)if(a[i]!==b[i])return a[i]<b[i]?-1:1;
    return a.length-b.length;
  }
  globalThis.indexedDB={cmp,open(name){
    assert.equal(name,'mpx-history');
    const open={result:{transaction,createObjectStore(){}}};
    const finish=()=>{if(!state.opens++)open.onupgradeneeded();open.onsuccess();};
    if(state.hold){
      state.hold=false;
      state.release=()=>queueMicrotask(finish);
    }else queueMicrotask(finish);
    return open;
  }};
  function transaction(names,mode){
    let aborted=false,staged;
    const work=[];
    function request(fn){
      const req={};
      work.push(()=>{req.result=fn();req.onsuccess?.();});
      return req;
    }
    const tx={abort(){aborted=true;},objectStore(name){
      assert(names.includes(name));
      const page=(after,count,index)=>request(()=>{
        assert.equal(name,'intervals');
        assert([251,501].includes(count));
        if(index===0)(state.pageSizes??=[]).push(count);
        if(after)assert.equal(after.open,true);
        const rows=Array.from(staged[name],([k,v])=>[JSON.parse(k),v]).sort(([a],[b])=>cmp(a,b))
          .filter(([k])=>!after||state.repeatPage||cmp(k,after.key)>(state.overlap?-1:0)).slice(0,count);
        if(state.reversePair)[rows[1],rows[2]]=[rows[2],rows[1]];
        return rows.map(pair=>structuredClone(pair[index]));
      });
      return {
        get:key=>request(()=>staged[name].get(encode(key))),
        put:(value,key)=>request(()=>staged[name].set(encode(key),structuredClone(value))),
        clear:()=>request(()=>staged[name].clear()),
        delete:key=>request(()=>staged[name].delete(encode(key))),
        getAll:(after,count)=>page(after,count,1),
        getAllKeys:(after,count)=>page(after,count,0)
      };
    }};
    queueMicrotask(()=>{
      staged=Object.fromEntries(names.map(n=>[n,new Map(state[n])]));
      while(work.length&&!aborted)work.shift()();
      if(aborted||state.full&&mode==='readwrite')return tx.onabort();
      if(mode==='readwrite'){state.writes++;Object.assign(state,staged);}
      tx.oncomplete();
    });
    return tx;
  }
  state.rows=()=>[...state.intervals.values()];
  state.settings=settings;
  return state;
}

const item={id:'id',version:'one',title:'Song',artist:'Performer',album:'Album',album_artist:'Group',
  release:'release',edition:'Deluxe',tags:{genre:['Jazz','Blue'],lyrics:['sensitive']},
  sha256:'excluded',audio:{duration:120},path:'excluded'};
let listeningHistory;
function player(drain){
  const win=globalThis.window=new EventTarget();
  const doc=globalThis.document=new EventTarget();
  const audio=Object.assign(new EventTarget(),{paused:true,currentTime:0,duration:120,volume:1,readyState:4,playbackRate:1});
  const status={occurrence:1,item,repeat:'off',shuffle:false,playlist:false};
  const errors=[];
  const log=listeningHistory(audio,()=>status.observer?null:status,n=>errors.push(n),drain);
  const event=name=>audio.dispatchEvent(new Event(name));
  function step(elapsed,seconds=elapsed/1000){
    advance(elapsed);
    audio.currentTime+=seconds;
    event('timeupdate');
  }
  function start(){audio.paused=false;event('playing');}
  function pause(){audio.paused=true;event('pause');}
  return {win,doc,audio,status,errors,log,event,step,start,pause};
}

async function standard(){
  const db=origin();
  const {log,step,start,pause,event,audio,status,win}=player();
  start();step(1000);pause();
  log.played(item,{},1,0,1,1);
  await settle();
  assert.equal(db.opens,0);
  assert.equal(db.settings.size,0);
  status.observer=true;
  await log.change('on');
  start();step(500);
  log.played(item,{},1,0,1,1);
  pause();await settle();
  assert.equal(db.rows().length,0,'room observer');
  status.observer=false;
  audio.currentTime=0;
  const began=Date.now();
  start();step(500);step(500);
  audio.seeking=true;event('seeking');
  step(50,60);
  audio.seeking=false;event('seeked');
  step(500);event('waiting');step(8000,0);
  event('playing');step(400);pause();
  advance(9000);
  audio.playbackRate=2;start();step(500,1);
  log.stop('handoff');
  status.observer=true;
  step(500,1);await settle();
  const rows=db.rows();
  assert.deepEqual(rows.map(r=>[r.from_ms,r.to_ms,r.listened_ms,r.end_reason]),[
    [0,1000,1000,'seek'],[61000,61500,500,'interrupted'],
    [61500,61900,400,'paused'],[61900,62900,500,'handoff']
  ]);
  assert.equal(new Set(rows.map(r=>r.play)).size,1);
  assert.equal(rows[0].start_utc,new Date(began).toISOString());
  assert.equal(rows[0].utc_offset_minutes,-new Date(began).getTimezoneOffset());
  assert.equal(rows[0].duration_ms,120000);
  assert.equal(rows.at(-1).rate,2);
  assert.deepEqual(rows[0].genres,['Jazz','Blue']);
  assert.equal(rows[0].edition,'Deluxe');
  assert.equal(rows[0].context.source,'library');
  assert.doesNotMatch(JSON.stringify(rows),/excluded|sensitive/);
  assert.doesNotMatch(JSON.stringify([...db.settings]),/Song|Album|Performer/);
  status.observer=false;status.occurrence++;
  audio.currentTime=0;audio.playbackRate=1;start();
  audio.muted=true;event('volumechange');step(1000);
  audio.muted=false;event('volumechange');
  step(5000,5);step(100,30);step(100,0);
  wall+=900000;step(500);
  step(300);win.dispatchEvent(new Event('pagehide'));
  await settle();
  assert.equal(db.rows().at(-1).listened_ms,300,'mute, sleep, seek, stall and clock jump');
  assert.equal(db.rows().length,5);
  assert.notEqual(db.rows().at(-1).play,rows[0].play);
}

async function controls(){
  const db=origin(),p=player();
  await p.log.change('on');
  p.start();
  for(let i=0;i<100;i++)p.step(100);
  advance(100);
  await settle();
  assert.equal(db.rows().length,1);
  assert.equal(db.writes,2,'activation and one checkpoint');
  p.step(400);
  await p.log.change('paused');
  assert.equal(db.rows()[0].listened_ms,10400,'update checkpoint in place');
  const q=player();
  assert(q.log.state.paused);
  q.start();q.step(5000);
  p.step(800);
  assert.equal(db.rows().length,1);
  await q.log.change('on');
  await assert.rejects(q.log.exportPage());
  q.step(500);q.pause();await settle();
  assert.equal(db.rows().length,2);
  assert.equal(db.rows()[1].listened_ms,500);
  const old=player();
  old.start();old.step(400);old.pause();
  await q.log.change('clear');
  await q.log.change('on');
  advance(1000);await settle();
  assert.equal(db.rows().length,0,'delayed old-window write after clear and re-enable');
  old.step(500);old.pause();
  await q.log.change('off');
  await settle();
  assert.equal(db.rows().length,0);
}

async function gapless(){
  const db=origin(),{log,status}=player();
  status.local=true;status.playlist=true;
  const copy={...item,id:'id:excluded',sourceId:'id',copyToken:'excluded',audio:{duration:1}};
  const first={},second={};
  advance(500);
  await log.change('on');
  advance(250);
  log.played(copy,first,1,0,.75,.75);
  advance(500);
  log.played(copy,first,1,.75,.25,.5);
  log.played(copy,second,2,0,.25,.25);
  advance(5000);
  log.played(copy,second,3,.25,.25,.25);
  log.cut('seek');
  advance(250);log.played(copy,second,4,.75,.25,.25);
  await log.change('paused');
  const rows=db.rows();
  assert.deepEqual(rows.map(r=>[r.from_ms,r.to_ms,r.listened_ms,r.end_reason]),[
    [500,1000,500,'ended'],[0,250,250,'interrupted'],[250,500,250,'seek'],[750,1000,250,'ended']
  ]);
  assert.notEqual(rows[0].play,rows[1].play,'repeated same copy');
  assert.equal(rows[1].play,rows[3].play);
  assert.equal(rows[0].end_utc,rows[1].start_utc);
  assert.equal(rows[0].track,'id');
  assert.equal(rows[0].version,'one');
  assert.equal(rows[0].context.source,'offline');
  assert.equal(rows[0].context.playlist,true);
  assert.doesNotMatch((await log.exportPage()).text,/excluded|sensitive/);
}

// The completion event can arrive ahead of the visible render clock.
// A later opt-in, even in the same clock tick, cannot own that source.
async function completedSource(){
  const code=read('gapless.js');
  const {rolling}=await import('data:text/javascript;base64,'+Buffer.from(code).toString('base64'));
  const rate=48000,count=12000;
  for(const more of [false,true])for(const mode of ['same','fresh','resume','clear','other','missed']){
    const db=origin(),occurrence={},nodes=[];
    const ctx={
      currentTime:0,
      createBuffer(){return {getChannelData:()=>new Float32Array(count)};},
      createBufferSource(){
        return {connect(){},disconnect(){},start(at){nodes.push({at,fire:this.onended});},stop(){}};
      }
    };
    const frames=more?count*2:count;
    const layout={rate,channels:1,frames,entries:[{first:0,count:frames}]};
    async function* open(){
      for(let n=0;n<frames;n+=count)yield {frames:count,planes:[new Float32Array(count)]};
    }
    const link={budget:{queued:0},scheduled(){},drain};
    const clock=rolling(ctx,layout,{},()=>{},open,assert.fail,()=>{},link);
    const listener=player(drain),{log,win}=listener;
    function drain(){
      clock.rendered(ctx.currentTime,(from,duration,at,span)=>{
        log.played(item,occurrence,span,from,duration,ctx.currentTime-at);
      });
    }
    if(mode!=='fresh')assert(await log.change('on'));
    if(mode==='resume')assert(await log.change('paused'));
    clock.play();
    await tick();
    assert.equal(nodes.length,more?2:1);
    function to(frame){
      const at=nodes[0].at+frame/rate;
      advance((at-ctx.currentTime)*1000);
      ctx.currentTime=at;
    }
    to(count-126);
    nodes[0].fire();
    const remote=mode==='other'||mode==='missed';
    const control=remote?player().log:log;
    if(remote||mode==='clear')assert(await control.change('clear'));
    if(mode!=='same')assert(await control.change('on'));
    if(mode==='other')win.dispatchEvent(Object.assign(new Event('storage'),{key:'mpx.history.v1'}));
    drain();
    to(count-63);
    drain();
    to(count+2400);
    drain();
    clock.close();
    log.stop('ended');
    advance(1100);await settle();
    const expected=mode==='same'?[[0,more?300:250,more?300:250]]:more?[[250,300,50]]:[];
    assert.deepEqual(db.rows().map(r=>[r.from_ms,r.to_ms,r.listened_ms]),expected,mode);
    assert.deepEqual(listener.errors,[]);
  }
}

async function lastProgress(){
  for(const mode of ['paused','off']){
    const db=origin(),play={};
    let calls=0;
    const p=player(()=>{
      calls++;
      p.log.played(item,play,1,.2,.05,.05);
    });
    await p.log.change('on');
    assert.equal(calls,0,'fresh opt-in cannot backfill');
    advance(200);
    p.log.played(item,play,1,0,.2,.2);
    advance(50);
    await p.log.change(mode);
    assert.equal(calls,1);
    assert.deepEqual(db.rows().map(r=>r.listened_ms),[250]);
  }
  const db=origin(),p=player();
  p.status.local=true;
  await p.log.change('on');
  p.start();p.step(200);
  // Final progress before disconnecting the offline graph. No timeupdate.
  advance(75);p.audio.currentTime=.275;
  p.log.stop('skipped');
  p.status.observer=true;
  p.pause();
  await p.log.change('off');
  assert.deepEqual(db.rows().map(r=>[r.listened_ms,r.end_reason,r.context.source]),
    [[275,'skipped','offline']]);
}

async function crossWindow(){
  const db=origin(),viewer=player(),name='mpx.history.v1';
  const changed=p=>p.win.dispatchEvent(Object.assign(new Event('storage'),{key:name}));
  await viewer.log.change('on');
  viewer.start();viewer.step(500);viewer.pause();
  await viewer.log.change('paused');
  let shown;
  viewer.log.watch(()=>{shown=null;},new AbortController().signal);
  shown=await viewer.log.exportPage();
  assert.equal(shown.count,1);
  const prior=db.settings.get(name);
  const writer=player();
  db.hold=true;
  const clear=writer.log.change('clear');
  changed(viewer);
  assert.equal(shown,null,'invalidate an already visible export');
  assert(viewer.log.state.changing);
  await assert.rejects(viewer.log.exportPage());
  await assert.rejects(viewer.log.summarize(()=>({}),()=>true));
  assert.equal(db.rows().length,1,'clear is still waiting on open');
  db.release();
  await clear;
  changed(viewer);
  assert.equal((await viewer.log.exportPage()).count,0);
  const current=db.settings.get(name);
  db.settings.set(name,prior); // stale preference in another process
  await assert.rejects(player().log.exportPage());
  db.settings.set(name,current);

  db.hold=true;
  const staleRead=player().log.exportPage();
  await tick();
  const releaseRead=db.release;
  const enable=player();
  db.hold=true;
  const start=enable.log.change('on');
  changed(viewer);
  assert(viewer.log.state.changing&&!viewer.log.state.on);
  viewer.start();viewer.step(400);viewer.pause();
  await settle();
  assert.deepEqual(viewer.errors,[]);
  assert.equal(db.rows().length,0);
  db.release();
  await start;
  changed(viewer);
  releaseRead();
  await assert.rejects(staleRead);
  assert(viewer.log.state.on);
  viewer.start();viewer.step(300);viewer.pause();
  advance(1100);await settle();
  assert.deepEqual(db.rows().map(r=>r.listened_ms),[300]);

  // An abandoned transition cannot grant either read or write access.
  db.settings.set(name,'pending:abandoned');
  const recover=player();
  assert(recover.log.state.changing);
  await assert.rejects(recover.log.exportPage());
  advance(10001);await settle();
  assert(recover.log.state.error&&!recover.log.state.changing);
  await recover.log.change('clear');
  assert.equal((await recover.log.exportPage()).count,0);

  // A very late transaction must not disturb a successful explicit retry.
  const late=player();
  db.hold=true;
  const abandoned=late.log.change('clear');
  changed(recover);
  advance(10001);await settle();
  await recover.log.change('on');
  changed(late);
  const fresh=db.settings.get(name);
  db.release();
  await abandoned;
  assert.equal(db.settings.get(name),fresh);
  assert(recover.log.state.on&&late.log.state.on);
  assert.match(late.errors.at(-1),/Deletion is unconfirmed/);
}

async function staleActions(){
  const db=origin(),a=player();
  await a.log.change('on');
  a.start();a.step(500);a.pause();
  await a.log.change('paused');
  const b=player();
  await b.log.change('on');
  // No storage event yet. Off still means off even after another tab resumed.
  assert.equal(await a.log.change('off'),true);
  assert.ok(!a.log.state.on);
  a.start();a.step(1000);a.pause();
  await settle();
  assert.deepEqual(db.rows().map(r=>r.listened_ms),[500]);
  assert.equal(await b.log.change('clear'),false);
  assert.match(b.errors.at(-1),/Deletion is unconfirmed/);
  assert.equal((await b.log.exportPage()).count,1);
  assert.equal(await b.log.change('clear'),true);
  assert.equal((await b.log.exportPage()).count,0);
  await b.log.change('on');
  const read=localStorage.getItem;
  localStorage.getItem=()=>{throw Error('Temporary unavailable');};
  const recovered=player();
  assert(recovered.log.state.error);
  localStorage.getItem=read;
  assert.equal(await recovered.log.change('off'),true);
  assert(!recovered.log.state.on);
  recovered.start();recovered.step(1000);recovered.pause();
  advance(1100);await settle();
  assert.equal(db.rows().length,0);
}

async function storageFailures(){
  const db=origin(),p=player();
  const {setItem,removeItem}=localStorage;
  const deny=()=>{throw Error('Denied');};
  localStorage.setItem=(k,v)=>v.startsWith('pending:')?setItem(k,v):deny();
  localStorage.removeItem=deny;
  await p.log.change('on');
  assert(!p.log.state.on&&p.log.state.error&&!p.log.state.changing);
  p.start();p.step(1000);p.pause();
  await assert.rejects(p.log.exportPage());
  localStorage.setItem=setItem;localStorage.removeItem=removeItem;
  await p.log.change('on');
  assert(p.log.state.on);
  localStorage.setItem=localStorage.removeItem=deny;
  await p.log.change('paused');
  await settle();
  assert(p.log.state.error&&!p.log.state.on);
  p.start();p.step(1000);p.pause();
  await settle();
  assert.equal(db.rows().length,0);
  assert.equal(db.control.size,0,'withdraw the old grant even if preferences are read-only');
  localStorage.setItem=setItem;localStorage.removeItem=removeItem;
  await p.log.change('clear');
  assert.equal((await p.log.exportPage()).count,0);
}

async function modes(){
  for(const path of ['media','gapless']){
    const db=origin(),p=player(),play={};
    await p.log.change('on');
    if(path==='media')p.start();
    let position=0;
    function advanceOutput(){
      advance(250);
      if(path==='media')p.audio.currentTime+=.25;
      else p.log.played(item,play,1,position,.25,.25);
      position+=.25;
    }
    advanceOutput();p.log.splitMode();p.status.repeat='album';
    advanceOutput();p.log.splitMode();p.status.shuffle=true;
    advanceOutput();p.log.stop('paused');
    await p.log.change('paused');
    const rows=db.rows();
    assert.deepEqual(rows.map(r=>[r.from_ms,r.to_ms,r.listened_ms,r.context.repeat,r.context.shuffle]),[
      [0,250,250,'off',false],[250,500,250,'album',false],[500,750,250,'album',true]
    ]);
    assert.equal(new Set(rows.map(r=>r.play)).size,1);
  }
}

async function retention(){
  const db=origin(),p=player();
  await p.log.change('on');
  for(let i=0;i<4101;i++){
    advance(1000);
    p.log.played(item,{},i,0,1,1);
    if(i%32===0)await settle();
  }
  await p.log.change('paused');
  assert.equal(db.rows().length,4101);
  const q=player();
  let after,pages=0;
  const ids=new Set();
  do{
    const page=await q.log.exportPage(after);
    const data=JSON.parse(page.text);
    assert.equal(data.page,++pages);
    assert(data.intervals.length<=250);
    for(const row of data.intervals)ids.add(row.play);
    after=page.next;
  }while(after);
  assert.equal(ids.size,4101);
  assert.equal(pages,17);
  const source=Buffer.from(read('insights.js')).toString('base64');
  const {createInsights}=await import('data:text/javascript;base64,'+source);
  assert.deepEqual(db.pageSizes,Array(17).fill(251));
  db.pageSizes=[];
  const report=await q.log.summarize(createInsights,()=>true);
  assert.deepEqual(db.pageSizes,Array(9).fill(501));
  assert.equal(report.plays,ids.size);
  assert.equal(report.listened_ms,4101000);
  assert.equal(report.repeats,4100);
  assert.equal(report.hours.reduce((a,b)=>a+b,0),report.listened_ms);
  assert.equal(await q.log.summarize(createInsights,()=>false),undefined);
  const old=(await q.log.exportPage()).next;
  db.repeatPage=true;
  await assert.rejects(q.log.exportPage(old));
  let reads=0;
  await assert.rejects(q.log.summarize(createInsights,()=>++reads<6));
  db.repeatPage=false;
  const first=db.rows()[0],stamp=first.start_utc;
  first.start_utc='2001-01-01T00:00:00.000Z';
  await assert.rejects(q.log.exportPage());
  await assert.rejects(q.log.summarize(createInsights,()=>true));
  first.start_utc=stamp;
  const saved=[...db.intervals];
  db.intervals.clear();
  // Same timestamp, repeated plays and adjacent interval numbers must
  // remain correctly ordered across both page sizes.
  for(const play of ['a','aa','é','🎧']){
    for(let i=1;i<=501;i++){
      db.intervals.set(JSON.stringify([stamp,play,i]),{...first,play,interval:i});
    }
  }
  const same=await q.log.summarize(createInsights,()=>true);
  assert.equal(same.plays,4);
  assert.equal(same.intervals,2004);
  const partial=await q.log.exportPage();
  assert.equal(partial.count,250);
  const nextPage=await q.log.exportPage(partial.next);
  assert.equal(JSON.parse(nextPage.text).intervals[0].interval,251);
  for(const fault of ['overlap','reversePair']){
    db[fault]=true;
    await assert.rejects(q.log.exportPage(partial.next));
    await assert.rejects(q.log.summarize(createInsights,()=>true));
    db[fault]=false;
  }
  for(const wrong of [[stamp,'a',1,0],[stamp,'a'],[stamp,'a','1'],[stamp,'b',1]]){
    db.intervals.clear();
    db.intervals.set(JSON.stringify(wrong),{...first,play:'a',interval:1});
    await assert.rejects(q.log.exportPage());
    await assert.rejects(q.log.summarize(createInsights,()=>true));
  }
  db.intervals.clear();
  for(const [key,value] of saved)db.intervals.set(key,value);
  await q.log.change('on');
  await assert.rejects(q.log.summarize(createInsights,()=>true));
  db.full=true;
  q.start();q.step(1000);q.pause();
  await settle();
  assert(q.log.state.error&&q.log.state.paused);
  assert.equal(q.errors.length,1);
  assert.equal(db.rows().length,4101,'no quota eviction');
  db.full=false;
  await assert.rejects(q.log.exportPage(old));
  await q.log.change('clear');
  assert.equal(db.rows().length,0);
  assert(!q.log.state.on);
}

async function run(){
  const source=read('history.js');
  assert.doesNotMatch(source,/\b(fetch|sendBeacon|XMLHttpRequest|WebSocket|postMessage)\b/);
  ({listeningHistory}=await import('data:text/javascript;base64,'+Buffer.from(source).toString('base64')));
  await standard();
  await controls();
  await gapless();
  await completedSource();
  await modes();
  await lastProgress();
  await crossWindow();
  await staleActions();
  await storageFailures();
  await retention();
  assert.equal(requests,0);
  console.log('History passed media clocks, gapless repeats, consent, restart, paging, quota and clear');
}
run().catch(e=>{console.error(e.name,e.message,e.stack.split('\n').find(l=>l.includes('history.cjs')));process.exitCode=1;});
