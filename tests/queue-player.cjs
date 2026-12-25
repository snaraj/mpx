// Ordinary controls, real IndexedDB, existing fixtures and a silent offline
// graph. All browser requests terminate at the in-process route handler.
'use strict';
const assert=require('node:assert/strict');
const {setTimeout:delay}=require('node:timers/promises');
const {Bridge,origin,childEnv}=require('../tools/client.cjs');
const {fixtures,fixtureBridge,withPlayer,command,playing,noCopies,prepareJoin,crossJoin}=require('./gapless.cjs');
const {chromium}=require('playwright');

// Occupy both real deferred-hash slots. Commands and polls must remain live
// while the foreground request sees backpressure and the selection changes.
async function saturated(browser,args){
  const delayed=['/bin/sh','-c','sleep 3; exec "$@"','mpx-prepare',...args];
  const bridge=new Bridge(args,{prepareCommand:delayed});
  try{
    const rows=(await bridge.call({op:'search'})).result.items;
    assert.equal(rows.length,8);
    assert(rows.every(t=>t.sha256===''));
    await withPlayer(browser,bridge,async page=>{
      const done=Promise.all(rows.slice(-2).map(t=>bridge.call({op:'detail',track:t.id,prepare:true})));
      done.catch(()=>{});
      bridge.prepareCommand=args;
      const pipe=bridge.child;
      async function blocked(button,item){
        const busy=page.waitForResponse(r=>r.url()===origin+'/api'&&r.status()===429&&
          r.request().postDataJSON().track===item.id);
        const state=await command(page,'select',button);
        assert.equal(state.track,item.id);
        await busy;
        assert.equal(bridge.preparing.size,2);
        assert.equal(await page.evaluate(()=>outputs.some(g=>g.nodes.length)),false);
        return state;
      }
      await blocked('#play',rows[0]);
      await blocked('#next',rows[1]);
      const latest=await blocked('#prev',rows[0]);
      const state=(await bridge.call({op:'state'})).result;
      assert(state.playing&&state.owner===latest.owner&&state.occurrence===latest.occurrence);
      assert.equal(bridge.child,pipe);
      assert((await done).every(v=>v.ok&&v.result.sha256.length===64));
      await playing(page,rows[0].title);
      const recovered=(await bridge.call({op:'state'})).result;
      assert(recovered.playing&&recovered.track===latest.track&&recovered.occurrence===latest.occurrence);
      assert.equal(await page.evaluate(()=>outputs.filter(g=>g.nodes.length).length),1);
      await noCopies(page);
      console.log('Two busy native hash workers, responsive room controls and latest skip recovery passed');
    });
  }finally{bridge.close();}
}

async function queuePlayback(browser,fixture){
  const bridge=fixtureBridge(fixture),{rows:[a,b],room,controls,reads}=bridge;
  room.queue=[b.id,b.id,a.id,b.id];
  await withPlayer(browser,bridge,async page=>{
    // Observe the last range before Play, even if warming wins the race
    // with the first scheduled source. The bridge counts bytes before the
    // response reaches the reader, so wait for both sides of the transfer.
    const url=origin+'/audio/'+b.id+'/'+b.sha256+'/'+b.size;
    const [last,selected]=await Promise.all([
      page.waitForResponse(r=>r.url()===url&&r.status()===206&&
        r.headers()['content-range']?.endsWith('-'+(b.size-1)+'/'+b.size)),
      (async()=>{
        const selected=await command(page,'select','#play');
        await playing(page,a.title);
        assert.deepEqual(selected.queue,[b.id,b.id,a.id,b.id]);
        const deadline=Date.now()+8000;
        while(reads[1]<b.size&&Date.now()<deadline)await delay(20);
        assert.equal(reads[1],b.size,'Successor was not warmed exactly once');
        return selected;
      })()
    ]);
    await last.finished();
    const skipped=await command(page,'next','#next');
    assert.deepEqual(skipped.queue,[b.id,a.id,b.id]);
    assert.equal(skipped.occurrence,selected.occurrence+1);
    await playing(page,b.title);
    await prepareJoin(page,b,93.3);
    assert.equal(reads[1],b.size,'Warmed track was fetched again');
    assert.equal(room.occurrence,skipped.occurrence);
    await noCopies(page);

    // An identical ID still represents a new occurrence. A normal Next and
    // a natural join must each consume exactly one entry.
    await crossJoin(page,bridge,'next',b);
    assert.deepEqual(room.queue,[a.id,b.id]);
    assert.equal(controls.filter(r=>r.action==='next').length,2);
    await page.click('#repeat');
    await page.click('#repeat');
    await page.waitForSelector('#repeat[data-mode="one"]');
    await prepareJoin(page,b,93.3);
    await crossJoin(page,bridge,'select',b);
    assert.deepEqual(room.queue,[a.id,b.id]);
    assert.equal(controls.filter(r=>r.action==='select').length,2);
    await page.click('#repeat');
    await prepareJoin(page,b,93.3);

    // Revoke ownership with both the playing tail and a future source live.
    const moved=await bridge.call({op:'control',action:'take',client:'other',rev:room.rev,
      track:room.track,occurrence:room.occurrence});
    assert(moved.ok&&moved.result.playing);
    await page.waitForSelector('#device.remote');
    await page.waitForFunction(()=>outputs.every(g=>g.state==='closed'));
    assert(await page.evaluate(()=>join.first.stopped&&join.next.stopped));
    assert.equal(room.owner,'other');
    assert.deepEqual(room.queue,[a.id,b.id]);
    await noCopies(page);
    console.log('Warmed Next, duplicate queue occurrence, Repeat one and handoff passed');
  });
}

async function editedJoin(browser,fixture){
  const bridge=fixtureBridge(fixture),{rows:[a,b],room}=bridge;
  room.queue=[b.id,b.id,a.id];
  await withPlayer(browser,bridge,async page=>{
    await command(page,'select','#play');
    await playing(page,a.title);
    await command(page,'next','#next');
    await playing(page,b.title);
    const tail=await prepareJoin(page,b,93.3);
    const occurrence=room.occurrence;
    // Repeat album cannot override an explicit queue or disrupt its schedule.
    await page.click('#repeat');
    assert(await page.evaluate(()=>graph.live.includes(join.next)));
    await page.click('#queue');
    const moved=await command(page,'move','[data-view="queue"] [data-index="1"] [data-action="up"]');
    assert.deepEqual(moved.queue,[a.id,b.id]);
    assert.equal(moved.occurrence,occurrence);
    await page.waitForFunction(tail=>join.next.stopped&&graph.frames>=tail+2*graph.sampleRate,tail);
    assert(await page.evaluate(()=>graph.live[0]===join.first),'Queue edit restarted the current track');
    await page.keyboard.press('Escape');
    await noCopies(page);

    // Render the actual scheduled sources through the engine gain, including
    // the replacement successor. Compare every sample to independent FFmpeg
    // output for the tail of B followed by the first two seconds of A.
    const reference=Buffer.concat([fixture.pcm.subarray(-4*tail),fixture.pcm.subarray(0,4*88200)]);
    const rendered=await page.evaluate(async ref=>{
      const start=Math.round(graph.live[0].at*graph.sampleRate);
      const output=await graph.ctx.startRendering(),expected=new DataView(ref.buffer,ref.byteOffset,ref.byteLength);
      for(let c=0;c<2;c++){
        const samples=output.getChannelData(c);
        for(let i=0;i<ref.length/4;i++){
          // Allow only sub-sample mixer interpolation, with exact PCM16 rounding.
          const value=samples[i+start]*32768,integer=expected.getInt16(4*i+2*c,true);
          if(Math.round(value)!==integer||Math.abs(value-integer)>1e-4)
            throw Error('Discontinuous output at frame '+i+' channel '+c);
        }
      }
      return ref.length/4;
    },new Uint8Array(reference));
    assert.equal(rendered,tail+88200);
    console.log('Queue edit replaced scheduled audio and matched',rendered,'PCM16 stereo frames across the join');
  });
}

async function refreshSavedAlbum(browser,fixture){
  const bridge=fixtureBridge(fixture);
  await withPlayer(browser,bridge,async page=>{
    await page.click('#download');
    await page.click('#saveAlbum');
    await page.waitForSelector('#download:enabled[aria-label^="Song saved"]');
    await page.click('#download');
    await page.waitForSelector('#saveSong:disabled');
    assert.ok(await page.isDisabled('#saveAlbum'));
    await page.keyboard.press('Escape');
    const other=await page.context().newPage();
    try{
      await other.goto(origin);
      await other.waitForSelector('#tracks .track');
      await other.click('#saved');
      await other.click('#removeOffline');
      await other.click('#confirmRemove');
      await other.getByText('Removed from this device',{exact:true}).waitFor();
    }finally{await other.close();}
    await page.click('#download');
    await page.waitForSelector('#saveSong:enabled');
    assert.ok(await page.isEnabled('#saveAlbum'));
    await page.click('#saveAlbum');
    await page.waitForSelector('#download:enabled[aria-label^="Song saved"]');
    await page.click('#download');
    await page.waitForSelector('#saveAlbum:disabled');
    assert.ok(await page.isDisabled('#saveSong'));
    console.log('Chooser refreshed after another window removed the song and restored the full album');
  });
}

async function explicitCopy(browser,fixture){
  const bridge=fixtureBridge(fixture),{rows:[a],reads,controls}=bridge;
  await withPlayer(browser,bridge,async page=>{
    await noCopies(page);
    await page.click('#download');
    await page.click('#saveSong');
    await page.waitForSelector('#download:enabled[aria-label^="Song saved"]');
    assert.deepEqual(await page.evaluate(async()=>{
      const {savedItems}=await import('/local.js');
      return (await savedItems()).map(t=>t.sourceId);
    }),[a.id]);
    const fetched=reads.slice();
    await page.click('#saved');
    await page.waitForSelector('#removeOffline:visible');
    await page.click('#play');
    await playing(page,a.title);
    assert.deepEqual(reads,fetched);
    assert.deepEqual(controls,[]);
    await page.click('#removeOffline');
    await page.click('#confirmRemove');
    await page.waitForSelector('#empty:visible');
    await page.waitForFunction(()=>graph.state==='closed');
    await noCopies(page);
    console.log('Explicit save, single offline FLAC playback and removal of the playing copy passed');
  });
}

async function boundaryControls(browser,fixture){
  for(const loss of ['none','after','edited','before','stale','second'])for(const action of ['pause','next','interrupt']){
    if(['before','second'].includes(loss)&&action!=='next'||loss==='stale'&&action!=='pause')continue;
    const bridge=fixtureBridge(fixture),{room,rows:[a,b],controls,call}=bridge;
    room.queue=[b.id,a.id,b.id,b.id];
    let release,started,waiting=true,holdState=false,staleStarted,releaseStale,secondFailed=false;
    const stale=new Promise(resolve=>{staleStarted=resolve;});
    const staleHold=new Promise(resolve=>{releaseStale=resolve;});
    const pending=new Promise(resolve=>{started=resolve;});
    const hold=new Promise(resolve=>{release=resolve;});
    bridge.call=async r=>{
      if(r.op==='search')return {ok:true,result:{items:[a,{...b,sha256:''}],next:null}};
      if(holdState&&r.op==='state'){
        holdState=false;
        const prior=await call(r);
        staleStarted();
        await staleHold;
        return prior;
      }
      if(loss==='second'&&!waiting&&r.action==='next'){
        secondFailed=true;
        throw Error('Skip unavailable');
      }
      if(r.action!=='next'||!waiting)return call(r);
      waiting=false;
      const result=loss==='before'?null:await call(r);
      started();
      await hold;
      if(loss==='edited')assert((await call({op:'control',action:'move',client:'peer',
        rev:room.rev,index:1,to:2})).ok);
      if(loss!=='none')throw Error('Lost response');
      return result;
    };
    await withPlayer(browser,bridge,async page=>{
      await command(page,'select','#play');
      await playing(page,a.title);
      await prepareJoin(page,a,94);
      if(loss==='stale'){
        holdState=true;
        await Promise.race([stale,delay(5000).then(()=>{throw Error('missing stale read');})]);
      }
      await page.evaluate(()=>graph.advance(join.next.at+.1));
      await Promise.race([pending,delay(5000).then(()=>{throw Error('missing advance');})]);
      try{
        if(action==='interrupt')await page.evaluate(()=>{graph.state='interrupted';graph.onstatechange();});
        else await page.click(action==='pause'?'#toggle':'#next');
        if(action!=='next')assert(await page.evaluate(()=>graph.state==='closed'));
      }finally{release();}
      if(loss==='stale'){
        await page.waitForFunction(()=>!document.getElementById('notice').hidden);
        releaseStale();
      }
      const deadline=Date.now()+6500;
      if(loss==='second'){
        while(!secondFailed&&Date.now()<deadline)await delay(25);
        assert(secondFailed);
        await playing(page,b.title);
        assert(room.playing&&room.track===b.id&&room.occurrence===2);
        return;
      }
      while((action==='next'?room.occurrence!==3:room.playing)&&Date.now()<deadline)await delay(25);
      if(action==='next'){
        assert.equal(room.occurrence,3);
        assert.equal(room.track,a.id);
        assert.equal(controls.filter(r=>r.action==='next').length,2);
        await playing(page,a.title);
      }else{
        assert.equal(room.track,b.id);
        assert(!room.playing,'new occurrence ignored a stop');
        await page.waitForSelector('#toggle[aria-label="Play"]');
        assert(await page.evaluate(()=>outputs.every(g=>g.state==='closed')));
        await command(page,'play','#toggle');
        await playing(page,b.title);
      }
    });
  }
  console.log('Pause, skip and interruption survived delayed replies, lost acknowledgements and queue edits');
}
async function rejectedAudio(browser,fixture){
  for(const damage of ['digest','crc']){
    const bridge=fixtureBridge(fixture);
    if(damage==='digest')bridge.rows[0].sha256='0'.repeat(64);
    else{
      const bad=Buffer.from(fixture.files[0]);
      bad[bad.length-1]^=1;
      const corrupt=fixtureBridge({...fixture,files:[bad,fixture.files[1]]});
      Object.assign(bridge,corrupt);
    }
    await withPlayer(browser,bridge,async page=>{
      await command(page,'select','#play');
      await playing(page,bridge.rows[0].title);
      await command(page,'seek',()=>page.locator('#seek').evaluate(bar=>{
        bar.value='95';
        for(const event of ['input','change'])bar.dispatchEvent(new Event(event,{bubbles:true}));
      }));
      const deadline=Date.now()+7000;
      while(bridge.room.playing&&Date.now()<deadline){
        await page.evaluate(()=>{if(graph.live.length)graph.advance(graph.currentTime+.4);});
        await delay(30);
      }
      assert(!bridge.room.playing,'rejected audio did not stop');
      assert.equal(bridge.room.occurrence,1);
      assert.equal(bridge.controls.at(-1).action,'pause');
      await noCopies(page);
    });
  }
  console.log('Digest and FLAC checksum errors stopped playback without native fallback');
}


async function unavailableStorage(browser,fixture){
  const bridge=fixtureBridge(fixture);
  await withPlayer(browser,bridge,async page=>{
    await page.evaluate(()=>{
      const transaction=IDBDatabase.prototype.transaction;
      IDBDatabase.prototype.transaction=function(...args){
        if(this.name==='mpx-copies')throw new DOMException('Unavailable','InvalidStateError');
        return transaction.apply(this,args);
      };
      // Click while the previous selection still belongs to Collection.
      document.getElementById('saved').click();
      document.getElementById('play').click();
    });
    await page.locator('#empty').filter({hasText:'Local storage unavailable'}).waitFor();
    await page.waitForResponse(r=>r.url()===origin+'/api'&&r.request().postDataJSON().op==='state');
    assert.deepEqual(bridge.reads,[0,0]);
    assert.deepEqual(bridge.controls,[]);
    assert.equal(await page.evaluate(()=>outputs.length),0);
  });
  console.log('Unavailable offline storage cannot stream an old library selection');
}

async function run(){
  const fixture=fixtures();
  const browser=await chromium.launch({headless:true,chromiumSandbox:true,env:childEnv(),
    args:['--mute-audio','--disable-background-networking','--host-resolver-rules=MAP * ~NOTFOUND']});
  try{
    await queuePlayback(browser,fixture);
    await editedJoin(browser,fixture);
    await explicitCopy(browser,fixture);
    await refreshSavedAlbum(browser,fixture);
    await boundaryControls(browser,fixture);
    await rejectedAudio(browser,fixture);
    await unavailableStorage(browser,fixture);
    if(process.argv.length>2)await saturated(browser,process.argv.slice(2));
  }finally{await browser.close();}
}
run().catch(e=>{console.error(e.name,String(e.message).slice(0,180));process.exitCode=1;});
