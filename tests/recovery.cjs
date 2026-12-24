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
  await page.locator(selector).click();
  const reply=await (await response).json();
  assert.ok(reply.ok,JSON.stringify(reply));
  return reply.result;
}
async function observed(page,rev){
  await page.waitForResponse(async r=>r.url().endsWith('/api')&&r.ok()&&
    r.request().postDataJSON().op==='state'&&(await r.json()).result.rev===rev);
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

  // Both clients already hold this occurrence. Explicit take must start at zero.
  await seek();
  await q.locator('#device').click();
  const moved=await command(q,'take','dialog button.action:first-of-type');
  await q.waitForFunction(audioPlaying);
  await observed(p,moved.rev);
  await p.waitForFunction(()=>document.querySelector('audio').paused);
  await p.locator('#device').click();
  const returned=await command(p,'take','dialog button.action:first-of-type');
  assert.equal(returned.occurrence,moved.occurrence);
  await p.waitForFunction(audioPlaying);
  assert.ok(await p.evaluate(()=>document.querySelector('audio').currentTime<4),
    'retaking the same occurrence resumed stale position');
  await q.waitForFunction(()=>document.querySelector('audio').paused);
  console.log('same occurrence retaken from the start by the original owner');
  await bufferingHandoff(p,q,second);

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
module.exports={transportRecovery,staleRename,changedDownload,mismatchedCover};
