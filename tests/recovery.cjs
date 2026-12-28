// Run through tests/player.cjs. Faults affect only the designated page or request.
const assert=require('node:assert/strict');
const api='**/api';
const audioPlaying=()=>!document.querySelector('audio').paused&&document.querySelector('audio').currentTime>0;
const pauseProbe=page=>page.evaluate(()=>{
  const audio=document.querySelector('audio'),play=audio.play.bind(audio);
  window.playAttempts=0;
  audio.play=(...args)=>{window.playAttempts++;return play(...args);};
});
async function disconnected(page,act){
  const cut=route=>route.fulfill({status:503});
  await page.route(api,cut);
  try{
    await page.waitForFunction(()=>document.querySelector('#connection b').textContent==='Offline');
    await act();
  }finally{await page.unroute(api,cut);}
}
async function command(page,action,selector){
  const response=page.waitForResponse(r=>{
    if(!r.url().endsWith('/api'))return false;
    const data=r.request().postDataJSON();
    return data.op==='control'&&data.action===action;
  });
  if(typeof selector==='function')await selector();
  else await page.locator(selector).click();
  const reply=await (await response).json();
  assert.ok(reply.ok,JSON.stringify(reply));
  return reply.result;
}
async function observed(page,rev){
  await page.waitForResponse(async r=>r.url().endsWith('/api')&&r.ok()&&
    r.request().postDataJSON().op==='state'&&(await r.json()).result.rev===rev);
}
async function remoteSeek(page,seconds){
  return command(page,'seek',()=>page.locator('#seek').evaluate((bar,seconds)=>{
    if(bar.disabled)throw Error('Remote seek unavailable');
    const parts=document.querySelector('#duration').textContent.split(':').map(Number);
    bar.value=100*seconds/(parts[0]*60+parts[1]);
    bar.dispatchEvent(new Event('input',{bubbles:true}));
    bar.dispatchEvent(new Event('change',{bubbles:true}));
  },seconds));
}
async function bufferingHandoff(p,q,second){
  // Hold the new owner's first media bytes while the old owner takes it back.
  // Stall one response only, so the same bridge can still serve both players.
  const original=second.call;
  let release,held=false;
  const gate=new Promise(resolve=>{release=resolve;});
  second.call=async req=>{
    const response=original.call(second,req);
    if(!held&&req.op==='read'&&req.offset===0){
      held=true;
      await gate;
    }
    return response;
  };
  try{
    await q.locator('#device').click();
    const moved=await command(q,'take','dialog button.action:first-of-type');
    await q.waitForFunction(()=>{
      const a=document.querySelector('audio');
      return !a.paused&&a.readyState===0;
    });
    await p.waitForSelector('#device.remote');
    await p.locator('#device').click();
    const back=await command(p,'take','dialog button.action:first-of-type');
    assert.equal(back.occurrence,moved.occurrence);
    await p.waitForFunction(audioPlaying);
    assert.ok(held,'expected a stalled media request');
    await q.waitForFunction(()=>document.querySelector('#device.remote')&&document.querySelector('audio').paused,
      null,{timeout:3500});
  }finally{
    second.call=original;
    release();
  }
  console.log('buffering player yielded ownership before its first media bytes arrived');
}
async function partitionedHandoff(p,q,bridge){
  // Keep enough buffered media to distinguish a lease stop from natural end.
  await q.waitForSelector('#device.remote');
  const seek=await remoteSeek(q,1);
  await p.waitForFunction(()=>{
    const a=document.querySelector('audio');
    return !a.paused&&!a.seeking&&a.currentTime<3;
  });
  await p.evaluate(()=>{document.querySelector('audio').playbackRate=0.25;});
  const attempts=await p.evaluate(()=>window.playAttempts);
  let release,done,failed=false,held=false;
  const delivered=new Promise(resolve=>{done=resolve;});
  const gate=new Promise(resolve=>{release=resolve;});
  const partition=async route=>{
    const req=route.request().postDataJSON();
    if(!failed){failed=true;return route.fulfill({status:503});}
    if(held||req.op!=='state'&&req.action!=='position')return route.fulfill({status:503});
    held=true;
    const reply=await bridge.call(req);
    await gate; // Deliver this old confirmation only after the other player starts.
    try{await route.fulfill({json:reply});}finally{done();}
  };
  await p.route(api,partition);
  try{
    await p.waitForFunction(()=>document.querySelector('#connection b').textContent==='Offline');
    await p.waitForFunction(()=>{
      const a=document.querySelector('audio');
      return a.paused&&!a.ended;
    },null,{timeout:12500});
    assert.ok(held,'expected an outstanding owner poll');
    assert.ok((await bridge.call({op:'state'})).result.playing,'local stop missed server expiry');
    await q.waitForFunction(()=>!document.querySelector('#device.remote')&&
      document.querySelector('#toggle').getAttribute('aria-label')==='Play');
    const resumed=await command(q,'play','#toggle');
    assert.equal(resumed.occurrence,seek.occurrence);
    assert.notEqual(resumed.owner,seek.owner);
    await q.waitForFunction(audioPlaying);
  }finally{
    release();
    if(held)await delivered;
    await p.unroute(api,partition);
    await p.evaluate(()=>{document.querySelector('audio').playbackRate=1;});
  }
  await p.waitForSelector('#device.remote');
  assert.ok(await p.evaluate(()=>document.querySelector('audio').paused));
  assert.equal(await p.evaluate(()=>window.playAttempts),attempts,'old owner restarted on reconnect');
  await p.locator('#device').click();
  await command(p,'take','dialog button.action:first-of-type');
  await p.waitForFunction(audioPlaying);
  await q.waitForSelector('#device.remote');
  console.log('partitioned output stopped before expiry and ignored the delayed owner reply');
}
async function transportRecovery(p,q,bridge,second){
  // The owner is playing Low Sun Choir, and the controller has a paused source.
  const state=async()=>(await bridge.call({op:'state'})).result;
  const before=await state();
  const repeat='#tracks .track:last-child button:last-child';
  await pauseProbe(q);
  await disconnected(q,async()=>{
    await q.locator('#toggle').click();
    assert.equal(await q.evaluate(()=>window.playAttempts),0,'remote tried local playback');
  });
  await q.locator('#connection').click();
  await q.waitForSelector('#connection.online');
  await pauseProbe(p);
  await disconnected(p,async()=>{
    await p.locator('#toggle').click();
    assert.ok(await p.evaluate(()=>document.querySelector('audio').paused));
    const queued=await command(q,'enqueue',repeat);
    assert.equal(queued.playing,true);
    assert.equal(queued.owner,before.owner);
  });
  await p.locator('#connection').click();
  await q.waitForFunction(()=>document.querySelector('#toggle').getAttribute('aria-label')==='Play');
  const paused=await state();
  assert.equal(paused.playing,false);
  assert.equal(paused.owner,before.owner);
  assert.equal(await p.evaluate(()=>window.playAttempts),0,'reconnect resumed paused audio');
  console.log('disconnected controller and queue-racing offline pause passed');

  const playing=await command(p,'play','#toggle');
  await p.waitForFunction(audioPlaying);
  assert.ok(Number.isInteger(playing.occurrence),'requires backend state.occurrence');
  const seek=async()=>{
    await p.evaluate(()=>{document.querySelector('audio').currentTime=9;});
    await p.waitForFunction(()=>{const a=document.querySelector('audio');return !a.seeking&&a.currentTime>=9;});
  };
  await seek();
  await observed(q,playing.rev);
  const queued=await command(q,'enqueue',repeat);
  assert.equal(queued.occurrence,playing.occurrence);
  assert.deepEqual(queued.queue,[before.track,before.track]);
  // Two polls allow the preceding state to be applied before inspecting time.
  await observed(p,queued.rev);
  await observed(p,queued.rev);
  assert.ok(await p.evaluate(()=>document.querySelector('audio').currentTime>=9),'enqueue reset position');
  for(let n=1;n<=2;n++){
    const advanced=await command(q,'next','#next');
    assert.equal(advanced.track,before.track);
    assert.equal(advanced.occurrence,playing.occurrence+n);
    await p.waitForFunction(()=>{
      const a=document.querySelector('audio');
      return !a.paused&&a.currentTime>0&&a.currentTime<4;
    });
    if(n===1)await seek();
  }
  console.log('queue edits preserve position and both repeated occurrences restart');

  // Both clients hold the same repeated occurrence. Checkpoint progress can
  // advance the other controller's timeline without invalidating queue edits.
  await seek();
  await q.waitForFunction(()=>Number(document.querySelector('#elapsed').textContent.split(':')[1])>=9);
  const atNine=await state();
  assert.ok(atNine.position_ms>=9000&&atNine.position_seq>0);
  const jumped=await remoteSeek(q,5);
  assert.equal(jumped.owner,before.owner);
  assert.equal(jumped.occurrence,atNine.occurrence);
  assert.equal(jumped.seek_rev,jumped.rev);
  assert.equal(jumped.rev,atNine.rev+1);
  assert.ok(jumped.position_ms>=4900&&jumped.position_ms<6000);
  await p.waitForFunction(ms=>{
    const a=document.querySelector('audio');
    return !a.paused&&!a.seeking&&a.currentTime>=ms/1000-0.1&&a.currentTime<8;
  },jumped.position_ms);
  assert.ok(await q.evaluate(()=>document.querySelector('audio').paused));
  const late=await bridge.call({op:'control',action:'position',client:atNine.owner,
    rev:atNine.rev,track:atNine.track,occurrence:atNine.occurrence,
    position_seq:atNine.position_seq,position_ms:atNine.position_ms+1000});
  assert.deepEqual(late,{ok:false,error:'changed'});
  await q.locator('#device').click();
  const moved=await command(q,'take','dialog button.action:first-of-type');
  assert.equal(moved.occurrence,jumped.occurrence);
  assert.ok(moved.position_ms>=jumped.position_ms);
  await q.waitForFunction(ms=>{
    const a=document.querySelector('audio');
    return !a.paused&&!a.seeking&&a.currentTime>=ms/1000-0.1;
  },moved.position_ms);
  await observed(p,moved.rev);
  await p.waitForFunction(()=>document.querySelector('audio').paused);
  const stale=await bridge.call({op:'control',action:'position',client:before.owner,
    track:moved.track,occurrence:moved.occurrence,rev:moved.rev,
    position_seq:moved.position_seq,position_ms:moved.position_ms+1000});
  assert.deepEqual(stale,{ok:false,error:'changed'});

  const pausedThere=await command(p,'pause','#toggle');
  await observed(q,pausedThere.rev);
  await q.waitForFunction(()=>document.querySelector('audio').paused);
  const pausedSeek=await remoteSeek(p,7);
  assert.equal(pausedSeek.playing,false);
  await q.waitForFunction(ms=>{
    const a=document.querySelector('audio');
    return a.paused&&!a.seeking&&Math.abs(a.currentTime-ms/1000)<0.15;
  },pausedSeek.position_ms);
  const attempts=await p.evaluate(()=>window.playAttempts);
  await p.locator('#device').click();
  const returned=await command(p,'take','dialog button.action:first-of-type');
  assert.equal(returned.occurrence,moved.occurrence);
  assert.equal(returned.position_ms,pausedSeek.position_ms);
  assert.equal(returned.playing,false);
  await observed(p,returned.rev);
  assert.equal(await p.evaluate(()=>window.playAttempts),attempts,'paused takeover tried to play');
  const playingAgain=await command(p,'play','#toggle');
  await observed(q,playingAgain.rev);
  await p.waitForFunction(ms=>{
    const a=document.querySelector('audio');
    return !a.paused&&!a.seeking&&a.currentTime>=ms/1000-0.1;
  },returned.position_ms);
  await q.waitForFunction(()=>document.querySelector('audio').paused);
  console.log('owner checkpoints, remote seeks, stale reports and playing/paused handoffs passed');
  await bufferingHandoff(p,q,second);
  await partitionedHandoff(p,q,bridge);

  // Limit q's search so the handoff target is absent from its metadata cache.
  const first=(await bridge.call({op:'search'})).result.items[0];
  let details=0,pausedAtRequest;
  await q.route(api,async route=>{
    const req=route.request().postDataJSON();
    if(req.op==='search')return route.fulfill({json:await bridge.call({...req,query:'Low Sun Choir'})});
    if(req.op==='detail'&&req.track===first.id&&++details===1){
      pausedAtRequest=await q.evaluate(()=>document.querySelector('audio').paused);
      return route.fulfill({status:503});
    }
    return route.fallback();
  });
  await q.reload();
  await q.waitForSelector('.tile');
  await q.locator('#device').click();
  const taken=await command(q,'take','dialog button.action:first-of-type');
  await q.waitForFunction(audioPlaying);
  const handoff=await bridge.call({op:'control',action:'select',client:before.owner,
    track:first.id,here:true,rev:taken.rev});
  assert.ok(handoff.ok);
  await q.waitForFunction(title=>document.querySelector('#song').textContent===title,first.title);
  assert.equal(pausedAtRequest,true,'old owner still playing when detail was requested');
  assert.ok(details>=2,'failed detail was never retried');
  assert.equal((await state()).rev,handoff.result.rev);
  assert.ok(await q.evaluate(()=>document.querySelector('audio').paused));
  await p.waitForFunction(title=>document.querySelector('#song').textContent===title,first.title);
  await p.waitForFunction(audioPlaying);
  console.log('ownership loss paused before failed detail and retried at identical revision');
}
async function staleRename(page){
  await page.locator('dialog button.action').click();
  await page.waitForFunction(()=>document.querySelector('dialog[open]')?.textContent.includes('changed in another window'));
  const saved=await page.evaluate(async()=>(await (await import('/local.js')).savedItems())[0]);
  assert.equal(saved.title,'Changed offline');
  assert.deepEqual(saved.tags.title,['Changed offline']);
  // The existing ffprobe check also reads the winning title from the FLAC itself.
  console.log('second window could not overwrite the first offline edit');
}
async function changedDownload(page,bridge){
  const original=bridge.call;
  const first=(await original.call(bridge,{op:'search'})).result.items[0];
  await page.locator('.tile').nth(1).click();
  let reads=0;
  bridge.call=async req=>{
    if(req.op==='detail'){
      const reply=await original.call(bridge,{...req,track:first.id});
      reply.result.id=req.track;
      return reply;
    }
    if(req.op==='read'&&req.track!==first.id)reads++;
    return original.call(bridge,req);
  };
  try{
    await page.locator('#download').click();
    await page.click('#saveSong');
    await page.waitForFunction(()=>document.querySelector('#notice').textContent.includes('Recording changed'));
    assert.equal(reads,0);
    const hashes=await page.evaluate(async()=>(await (await import('/local.js')).savedItems()).map(t=>t.sha256));
    assert.deepEqual(hashes,[first.sha256]);
  }finally{bridge.call=original;}
  console.log('changed source rejected before range reads and offline commit');
}
async function mismatchedCover(page,bridge){
  const {items}= (await bridge.call({op:'search'})).result;
  const expected=items[0].cover;
  const alternate=items.find(t=>t.cover&&t.cover!==expected);
  assert.ok(expected&&alternate);
  // A different valid sleeve with a successful status must still fail verification.
  const wrong=await bridge.cover(alternate.cover,false);
  const url='**/art/'+expected;
  const swap=route=>route.fulfill({status:200,contentType:wrong.mime,body:wrong.data});
  await page.route(url,swap);
  try{
    await page.locator('#download').click();
    await page.click('#saveSong');
    await page.waitForFunction(()=>document.querySelector('#notice').textContent.includes('Artwork changed'));
    const counts=await page.evaluate(async()=>{
      const result=req=>new Promise((resolve,reject)=>{
        req.onsuccess=()=>resolve(req.result);
        req.onerror=()=>reject(req.error);
      });
      const db=await result(indexedDB.open('mpx-copies'));
      try{
        const stores=['catalog','audio','covers'];
        const tx=db.transaction(stores);
        return await Promise.all(stores.map(name=>result(tx.objectStore(name).count())));
      }finally{db.close();}
    });
    assert.deepEqual(counts,[0,0,0],'wrong cover published offline data');
  }finally{await page.unroute(url,swap);}
  console.log('mismatched cover rejected with empty catalog, audio and cover stores');
}
// Invoke on a freshly opened demo page with a dedicated, empty transport.
// Hold actual control requests, not the clock: the browser must finish the
// occurrence while the chosen command is still waiting for a response.
async function queueRaces(page,bridge){
  await page.waitForSelector('#collection[aria-busy=false] .tile');
  const original=bridge.call;
  const call=req=>original.call(bridge,req);
  const state=async()=>(await call({op:'state'})).result;
  const [a,b]=await page.locator('#tracks .track').evaluateAll(rows=>rows.map(row=>row.dataset.track));
  assert.ok(a&&b&&a!==b,'use the two-track demo album');
  const initial=await state();
  assert.ok(!initial.track&&!initial.queue.length,'queueRaces needs its own empty room');
  const addB='#tracks .track:nth-child(2) button:last-child';
  const attempts=()=>page.evaluate(()=>window.playAttempts);
  await pauseProbe(page);
  async function finish(){
    await page.evaluate(()=>{
      const audio=document.querySelector('audio');
      window.finished=false;
      audio.addEventListener('ended',()=>{
        // Duplicate delivery must not consume the next occurrence as well.
        audio.dispatchEvent(new Event('ended'));
        window.finished=true;
      },{once:true});
      audio.currentTime=audio.duration;
    });
    await page.waitForFunction(()=>window.finished);
  }
  async function hold(action,trigger,during,loseReply=false){
    let release,signal,timer;
    const gate=new Promise(resolve=>{release=resolve;});
    const entered=new Promise(resolve=>{signal=resolve;});
    let intercepted=false;
    bridge.call=async req=>{
      if(intercepted||req.op!=='control'||req.action!==action)return call(req);
      intercepted=true;
      signal();
      await gate;
      const reply=await call(req);
      return loseReply?{ok:false,error:'unavailable'}:reply;
    };
    try{
      await trigger();
      await Promise.race([entered,new Promise((_,reject)=>{
        timer=setTimeout(()=>reject(Error('Missing delayed '+action)),4000);
      })]);
      await during();
    }finally{
      clearTimeout(timer);
      bridge.call=original;
      release();
    }
  }
  const edit=async (action,params={})=>{
    const {rev}=await state();
    const result=await call({op:'control',client:'second-controller',rev,action,...params});
    assert.ok(result.ok);
  };
  async function settled(rev){
    await observed(page,rev);
    await observed(page,rev);
    const result=await state();
    assert.equal(result.rev,rev,'unexpected extra control commit');
    return result;
  }

  await command(page,'enqueue',addB);
  let cold=await command(page,'next','#next');
  assert.equal(cold.track,b,'cold Next ignored the queue');
  await page.waitForFunction(audioPlaying);
  const first=await command(page,'select','#tracks .track:first-child button:first-child');
  await page.waitForFunction(audioPlaying);
  const beforeMissing=await attempts();
  let missingAttempts=0;
  // Simulate a rescan removing the next implicit recording. Exercise the
  // server's real missing-copy rejection without deleting fixture files.
  bridge.call=async req=>{
    if(req.op==='control'&&req.action==='select'&&req.track===b){
      missingAttempts++;
      return call({...req,track:'f'.repeat(32)});
    }
    return call(req);
  };
  try{
    await finish();
    const stopped=await settled(first.rev+1);
    assert.equal(stopped.track,a);
    assert.equal(stopped.playing,false);
    assert.equal(stopped.occurrence,first.occurrence);
    assert.equal(missingAttempts,1);
    assert.equal(await attempts(),beforeMissing);
    await page.getByText(/Next recording unavailable/).waitFor();
    // A rescan can also remove the recording that is paused here. The server
    // refuses Play without a state change. Say why and stay paused.
    bridge.call=async req=>req.op==='control'&&req.action==='play'?{ok:false,error:'missing'}:call(req);
    await page.click('#toggle');
    await page.getByText(/^Recording unavailable/).waitFor();
    assert.deepEqual(await settled(stopped.rev),stopped);
    assert.equal(await attempts(),beforeMissing);
  }finally{bridge.call=original;}
  cold=await command(page,'select','#tracks .track:nth-child(2) button:first-child');
  await page.waitForFunction(audioPlaying);
  const started=await attempts();
  await hold('enqueue',()=>page.click(addB),finish);
  const repeated=await settled(cold.rev+2);
  assert.equal(repeated.occurrence,cold.occurrence+1);
  assert.equal(repeated.track,b);
  assert.deepEqual(repeated.queue,[]);
  await page.waitForFunction(audioPlaying);
  assert.equal(await attempts(),started+1,'queue edit replayed the ended audio');

  await command(page,'enqueue',addB);
  const queued=await command(page,'enqueue',addB);
  await hold('next',finish,()=>edit('prepend',{track:a}));
  const advanced=await settled(queued.rev+2);
  assert.equal(advanced.track,a);
  assert.equal(advanced.occurrence,queued.occurrence+1);
  assert.deepEqual(advanced.queue,[b,b]);
  await page.waitForFunction(audioPlaying);
  assert.equal(await attempts(),started+2,'conflict replayed the old occurrence');

  // The server advances, but its response never reaches the player.
  await hold('next',finish,()=>{},true);
  const committed=await settled(advanced.rev+1);
  assert.equal(committed.occurrence,advanced.occurrence+1);
  assert.deepEqual(committed.queue,[b]);
  await page.waitForFunction(audioPlaying);

  for(const action of ['select','pause','take']){
    const before=await state(),plays=await attempts();
    await hold('next',finish,()=>edit(action,action==='select'?{track:b}:{}));
    const after=await settled(before.rev+1);
    assert.deepEqual(after.queue,[b],action+' must cancel the pending end');
    assert.equal(after.occurrence,before.occurrence+Number(action==='select'));
    if(action==='select'){
      await page.waitForFunction(audioPlaying);
      assert.equal(await attempts(),plays+1);
    }else{
      assert.ok(await page.evaluate(()=>document.querySelector('audio').paused));
      assert.equal(await attempts(),plays);
      if(action==='pause'){
        assert.equal(after.playing,false);
        await command(page,'play','#toggle');
        await page.waitForFunction(audioPlaying);
      }else assert.equal(after.owner,'second-controller');
    }
  }
  console.log('Cold Next, delayed edits, duplicate ends, lost acknowledgement, replacement, pause and takeover passed');
}
module.exports={transportRecovery,staleRename,changedDownload,mismatchedCover,queueRaces};
