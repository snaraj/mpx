// Exercise responsive controls with local intercepted pages only.
const assert=require('node:assert/strict');
const {chromium,webkit}=require('playwright');
const {Bridge,attach,origin,childEnv}=require('../tools/client.cjs');
async function visibleFocus(p,selector){
  assert.ok(await p.evaluate(selector=>{
    const node=document.activeElement,style=getComputedStyle(node),r=node.getBoundingClientRect();
    return node.matches(selector+':focus-visible')&&style.outlineStyle!=='none'&&
      parseFloat(style.outlineWidth)>0&&r.top>=0&&r.bottom<=innerHeight&&
      node.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2));
  },selector),'Expected visible keyboard focus on '+selector);
}
// Exercise the actual tab sequence. Locator.press would focus a target for us.
async function keyboard(p){
  const press=key=>p.keyboard.press(key);
  const focused=selector=>visibleFocus(p,selector);
  const named=async (id,name)=>assert.equal(await p.getByRole('button',{name,exact:true}).getAttribute('id'),id);
  await named('grid','Albums');
  await named('list','Songs');
  await named('saved','Offline collection');
  await named('connection','Connection status Connected');
  await named('toggle','Play current track');
  await press('Tab');await focused('#skipResults');
  await press('Tab');await focused('#skipActions');
  await press('Shift+Tab');await focused('#skipResults');
  await press('Enter');await focused('#collection .tile:first-child');
  const album=await p.locator('.tile strong').first().textContent();
  await press('Enter');await focused('#play');
  await named('play','Play '+album);
  await press('Tab');await focused('#download');
  await press('Enter');await p.waitForSelector('#saveSong:enabled');
  await press('Escape');await p.waitForSelector('#panel',{state:'hidden'});
  await focused('#download');
  await press('Shift+Tab');await focused('#play');

  await press('/');
  const missing='qzxqzx';
  await p.keyboard.type(missing);
  assert.equal(await p.inputValue('#query'),missing);
  assert.ok(!await p.isVisible('#panel'));
  await press('Tab');await focused('#skipMatches');
  await press('Enter');await focused('#empty');
  await press('Shift+Tab');await focused('#direction');
  await backTo(p,'#list');await press('Enter');
  await press('/');
  for(let i=0;i<missing.length;i++)await press('Backspace');
  await p.keyboard.type('light between');
  await press('Tab');await press('Enter');
  await focused('#collection .track:first-child button:first-child');
  await backTo(p,'#grid');await press('Enter');
  await press('/');await press('Tab');await press('Enter');
  await focused('#collection .tile:first-child');
  await press('Enter');await focused('#play');
  await backTo(p,'#skipActions');
  await press('Enter');await focused('#play');

  // A new search can start after the dialog closes but before its queued
  // close event. The old opener must no longer pin the previous edition.
  await press('/');await p.keyboard.type('light between');
  await press('Tab');await press('Enter');await press('Tab');
  await focused('#collection .tile:nth-child(2)');
  await press('Enter');await focused('#play');
  assert.match(await p.locator('#album').getAttribute('title'),/Night/);
  await press('q');await p.getByRole('dialog',{name:'Up next'}).waitFor();
  await p.evaluate(()=>new Promise(resolve=>{
    const dialog=document.querySelector('#panel');
    dialog.addEventListener('close',()=>resolve(),{once:true});
    dialog.close();
    const query=document.querySelector('#query');
    query.focus();
    query.value='';
    query.dispatchEvent(new Event('input',{bubbles:true}));
  }));
  assert.match(await p.locator('#album').getAttribute('title'),/Day/);
  assert.ok(await p.locator('#query').evaluate(input=>input.matches(':focus-visible')&&
    getComputedStyle(input.closest('.search')).boxShadow!=='none'));
}
async function backTo(p,selector){
  for(let i=0;i<12;i++){
    await p.keyboard.press('Shift+Tab');
    if(await p.locator(selector+':focus-visible').count())return;
  }
  assert.fail('Could not tab back to '+selector);
}
async function tabTo(p,selector){
  for(let i=0;i<16;i++){
    await p.keyboard.press('Tab');
    if(await p.locator(selector+':focus-visible').count())return;
  }
  assert.fail('Could not tab to '+selector);
}
async function collectionKeys(p,hold,release,commands,trackB,removed){
  const press=key=>p.keyboard.press(key);
  const sleeves=p.locator('#collection .tile strong');
  assert.deepEqual(await sleeves.allTextContents(),['Album A','Album B']);
  await tabTo(p,'#library');
  await hold('Enter');
  await backTo(p,'#skipResults');
  await press('Enter');await visibleFocus(p,'#collection .tile:first-child');
  await press('Tab');await visibleFocus(p,'#collection .tile:nth-child(2)');
  await press('Enter');await visibleFocus(p,'#play');
  const play=p.getByRole('button',{name:'Play Album B',exact:true});
  assert.equal(await play.getAttribute('id'),'play');
  assert.equal(commands.length,0);
  release();
  // The changed first label proves the reply has been rendered before Enter.
  await p.getByText('Album A refreshed',{exact:true}).first().waitFor();
  if(removed){
    assert.deepEqual(await sleeves.allTextContents(),['Album A refreshed']);
    await visibleFocus(p,'#skipResults');
    await press('Enter');await visibleFocus(p,'#collection .tile:first-child');
    assert.equal(commands.length,0,'Returning to results must not start Album A');
  }else{
    await visibleFocus(p,'#play');
    const stillSelected=await play.count();
    assert.equal(commands.length,0);
    await Promise.all([p.waitForResponse(r=>r.url()===origin+'/api'&&
      r.request().postDataJSON().op==='control'),press('Enter')]);
    assert.deepEqual(commands.map(c=>[c.action,c.track]),[['select',trackB]]);
    assert.equal(stillSelected,1);
  }
}
async function dialogKeys(p,hold,release,removed){
  const press=key=>p.keyboard.press(key);
  const queue='#tracks button[aria-label^="Queue "]';
  const last=removed==='last';
  // Local search matches survive an additive server search. Only a fresh
  // Collection page can actually take the invoking track away.
  if(removed){
    await tabTo(p,'#library');
    await hold('Enter');
    if(last){
      await press('/');
      await p.keyboard.type('two');
      assert.equal(await p.locator('#collection .tile').count(),1);
    }
  }else{
    await press('/');
    await hold('x');
    assert.equal(await p.inputValue('#query'),'x');
  }
  await backTo(p,'#skipActions');
  await press('Enter');await visibleFocus(p,'#play');
  await tabTo(p,queue);
  const old=await p.locator(queue+':focus-visible').elementHandle();
  const name=await old.getAttribute('aria-label');
  assert.match(name,last?/Mix two/:/Mix one/);
  await press('q');
  const dialog=p.getByRole('dialog',{name:'Up next'});
  await dialog.waitFor();
  assert.ok(await old.evaluate(node=>node.isConnected));
  assert.ok(await dialog.evaluate(node=>node.contains(document.activeElement)));
  release();
  if(last){
    await p.waitForSelector('#empty:visible');
    assert.equal(await p.locator(queue+':visible').count(),0);
  }else{
    await p.waitForFunction(node=>!node.isConnected,old);
    assert.equal(await p.locator(queue).count(),removed?1:2);
  }
  assert.ok(await dialog.evaluate(node=>node.contains(document.activeElement)));
  await press('Escape');
  await dialog.waitFor({state:'hidden'});
  // Native dialog close is dispatched after the dialog becomes hidden.
  if(removed){
    await p.waitForSelector('#skipResults:focus-visible');
    await visibleFocus(p,'#skipResults');
    assert.equal(await p.getByRole('button',{name,exact:true}).count(),0);
    assert.equal(await p.locator(queue+':focus-visible').count(),0);
    if(last){await press('Enter');await visibleFocus(p,'#empty');}
  }else{
    await p.waitForSelector(queue+':focus-visible');
    await visibleFocus(p,queue);
    assert.equal(await p.locator(queue+':focus-visible').getAttribute('aria-label'),name);
  }
}
// The reply gate is per page. Keep the service's own state untouched even if
// a regression sends an unexpected command while navigating.
async function pendingKeys(browser,bridge,dialog,removed){
  const context=await browser.newContext({serviceWorkers:'block'});
  const call=bridge.call,commands=[],errors=[];
  let release,entered,armed=false,tracks;
  const gate=new Promise(resolve=>release=resolve),pending=new Promise(resolve=>entered=resolve);
  bridge.call=async req=>{
    if(req.op==='control'){
      commands.push(req);
      return {ok:false,error:'invalid'};
    }
    const reply=await call.call(bridge,req);
    if(req.op!=='search'||!reply.ok)return reply;
    // The pending collection remains nonempty, but its only matching song
    // vanishes. A search for extra indexed fields cannot bring it back.
    if(removed==='last'&&req.query){reply.result.items=[];return reply;}
    const rows=reply.result.items;
    const sameAlbum=dialog&&removed!=='last';
    if(!tracks)tracks=rows.slice(0,2).map((row,i)=>({...rows[0],id:row.id,artist:'Mix',album_artist:'Mix',
      album:sameAlbum||!i?'Album A':'Album B',release:sameAlbum?rows[0].id:row.id,
      title:i?'Mix two':'Mix one',track_no:i+1}));
    reply.result.items=tracks;
    if(armed){
      entered();
      await gate;
      if(dialog){
        if(removed)reply.result.items=[tracks[removed==='last'?0:1]];
      }else{
        reply.result.items=[{...tracks[0],album:'Album A refreshed'}];
        if(!removed)reply.result.items.push(tracks[1]);
      }
    }
    return reply;
  };
  try{
    await attach(context,bridge);
    const p=await context.newPage();
    p.setDefaultTimeout(30_000);
    p.on('pageerror',e=>errors.push(e.name));
    const hold=async key=>{
      armed=true;
      await p.keyboard.press(key);
      let timer;
      try{
        await Promise.race([pending,new Promise((_,reject)=>{
          timer=setTimeout(()=>reject(new Error('Expected a pending first page')),4000);
        })]);
      }finally{clearTimeout(timer);}
    };
    await p.goto(origin);
    await p.waitForSelector('#collection .tile');
    await p.waitForSelector('#connection.online');
    assert.equal(tracks.length,2);
    assert.notEqual(tracks[0].id,tracks[1].id);
    if(dialog){
      await dialogKeys(p,hold,release,removed);
      assert.equal(commands.length,0);
    }else await collectionKeys(p,hold,release,commands,tracks[1].id,removed);
    assert.deepEqual(errors,[]);
  }finally{
    release();
    bridge.call=call;
    await context.close();
  }
}
async function offlineKeys(p){
  // Start on the saved shelf, without a locator click or a synthetic focus().
  await p.keyboard.press('/');
  await backTo(p,'#skipResults');
  await p.keyboard.press('Enter');
  await p.waitForSelector('#collection .tile:first-child:focus-visible');
  await p.keyboard.press('Enter');
  await p.waitForSelector('#play:focus-visible');
  await p.keyboard.press('Enter');
  await p.waitForSelector('#play[title="Pause"]');
  await p.getByRole('button',{name:'Pause current track',exact:true}).waitFor();
  await p.keyboard.press('q');
  await p.getByRole('dialog',{name:'Up next'}).waitFor();
  const before=await p.inputValue('#seek');
  await p.waitForFunction(value=>document.querySelector('#seek').valueAsNumber>value,Number(before));
  await p.keyboard.press('Escape');
  await p.waitForSelector('#play:focus-visible');
}
async function run(engine,failures){
  const browser=await engine.launch({env:childEnv(),headless:true,
    ...(engine===chromium?{chromiumSandbox:true,args:['--mute-audio','--disable-background-networking']}:{} )});
  const bridge=new Bridge(process.argv.slice(2));
  try{
    for(const dialog of [false,true])for(const removed of dialog?[false,true,'last']:[false,true]){
      const state=removed==='last'?'last match removed':removed?'removed':'retained';
      const label=engine.name()+' pending '+(dialog?'Queue ':'Collection ')+state;
      try{
        await pendingKeys(browser,bridge,dialog,removed);
        console.log(label+' passed');
      }catch(e){failures.push(new Error(label+' · '+e.message,{cause:e}));}
    }
    if(engine===webkit){
      await require('./visual.cjs').visual(browser);
      console.log('WebKit cover cache, artwork cancellation and scroll recovery passed');
    }
    const context=await browser.newContext({serviceWorkers:'block'});
    await attach(context,bridge);
    const p=await context.newPage(),errors=[];
    p.on('pageerror',e=>errors.push(e.name));
    await p.goto(origin);
    await p.waitForSelector('.tile',{timeout:12000});
    await keyboard(p);
    await p.fill('#query','');
    for(const width of [1440,1180,1024,881,768,661,640,430,390,360,320]){
      await p.setViewportSize({width,height:920});
      const result=await p.evaluate(()=>{
        const bar=document.querySelector('.section');
        const xs=[...bar.querySelectorAll('button,select')];
        const bounds=bar.getBoundingClientRect();
        const rects=xs.map(x=>x.getBoundingClientRect());
        return {count:xs.length,heading:!!document.querySelector('#heading'),
          rows:new Set(rects.map(r=>Math.round(r.y+r.height/2))).size,
          within:rects.every((r,i)=>r.height>=40&&r.width>=30&&r.left>=bounds.left-1&&
            r.right<=bounds.right+1&&(!i||r.left>=rects[i-1].right-1)),
          square:xs.every(x=>getComputedStyle(x).borderTopLeftRadius==='0px')};
      });
      assert.deepEqual(result,{count:8,heading:false,rows:1,within:true,square:true},
        engine.name()+' '+width+' '+JSON.stringify(result));
    }
    await p.selectOption('#scope','album');
    await p.selectOption('#sort','artist');
    await p.click('#direction');
    assert.equal(await p.getAttribute('#direction','aria-pressed'),'true');
    await p.click('#list');
    assert.equal(await p.getAttribute('#list','aria-pressed'),'true');
    await p.click('#grid');
    assert.equal(await p.getAttribute('#grid','aria-pressed'),'true');
    await p.click('#device');
    await p.selectOption('#listeningSession','2');
    await Promise.all([p.waitForEvent('domcontentloaded'),p.getByRole('button',{name:'Join session'}).click()]);
    await p.waitForSelector('.tile');
    await p.waitForSelector('#connection.online');
    await p.click('#list');
    await p.locator('#tracks button[aria-label^="Queue "]').first().click();
    await p.waitForFunction(()=>document.getElementById('queueCount').textContent==='1');
    for(const session of [2,0,3]){
      const reply=await bridge.call(session?{op:'state',session}:{op:'state'});
      assert.equal(reply.result.queue.length,session===2?1:0);
    }
    // Hold a read-only negotiation across dialog dismissal. A late reply
    // cannot claim a new slot or reload the page.
    const call=bridge.call.bind(bridge);
    let release,entered;
    const probe=new Promise(r=>entered=r),gate=new Promise(r=>release=r);
    bridge.call=async req=>{
      if(req.op==='state'&&req.session===3){entered();await gate;}
      return call(req);
    };
    await p.click('#device');
    await p.selectOption('#listeningSession','3');
    await p.getByRole('button',{name:'Join session'}).click();
    await probe;
    await p.click('#panel form button');
    release();
    bridge.call=call;
    const session=()=>p.evaluate(()=>sessionStorage.getItem('mpx.playback.session.v1'));
    const switchTo=async slot=>{
      await p.click('#device');
      await p.selectOption('#listeningSession',String(slot));
      await Promise.all([p.waitForEvent('domcontentloaded'),p.getByRole('button',{name:'Join session'}).click()]);
      await p.waitForSelector('.tile');
      await p.waitForSelector('#connection.online');
      assert.equal(await session(),slot?String(slot):null);
    };
    const room=async()=> (await call({op:'state',session:2})).result;
    {
      const start=async()=>{
        const changed=p.waitForResponse(r=>r.url()===origin+'/api'&&
          r.request().postDataJSON().op==='control'&&['select','play'].includes(r.request().postDataJSON().action));
        await p.click('#play');
        const result=(await (await changed).json()).result;
        assert(result.playing&&result.owner);
        return result.owner;
      };
      // Commit a selection but retain its response. Losing this lease
      // would leave the server playing to a window that no longer exists.
      let reply,accept;
      const blocked=new Promise(r=>reply=r),committed=new Promise(r=>accept=r);
      bridge.call=async req=>{
        const result=await call(req);
        if(req.op==='control'&&req.action==='select'){accept();await blocked;}
        return result;
      };
      const first=start();
      await committed;
      await p.click('#device');
      await p.selectOption('#listeningSession','0');
      await p.getByRole('button',{name:'Join session'}).click();
      await p.getByText('Playback is changing.',{exact:false}).waitFor();
      assert.equal(await session(),'2');
      await p.click('#panel form button');
      bridge.call=call;
      reply();
      const previous=await first;
      assert.equal(await session(),'2');
      await switchTo(0);
      const departed=await room();
      assert(!departed.owner&&!departed.playing);
      await switchTo(2);
      assert.notEqual(await start(),previous);
      assert(!await p.locator('#device.remote').count());
      p.setDefaultTimeout(30_000);
      await p.click('#download');
      await p.click('#saveSong');
      await p.waitForSelector('#download:enabled[aria-label^="Song saved"]');
      await p.click('#saved');
      await p.waitForSelector('#removeOffline');
      await offlineKeys(p);
      await p.waitForSelector('#toggle[aria-label="Pause"]');
      const old=await room();
      await p.click('#library');
      await p.waitForSelector('.tile');
      await p.click('#device');
      await p.getByText('Offline copy on this device').waitFor();
      // Restart the real stdio service while the saved track is playing.
      // Wait for the new generation, not just a transient disconnect.
      const closed=new Promise(resolve=>bridge.child.once('close',resolve));
      bridge.child.stdin.end();
      await closed;
      bridge.retryAt=0;
      const fresh=await room();
      assert.notEqual(fresh.session_rev.split('.')[0],old.session_rev.split('.')[0]);
      const commands=[];
      bridge.call=async req=>{
        if(req.op==='control')commands.push(req);
        return call(req);
      };
      await p.locator('#sessionStatus').filter({hasText:'Rejoin'}).waitFor();
      await Promise.all([p.waitForEvent('domcontentloaded'),p.getByRole('button',{name:'Join session'}).click()]);
      await p.waitForSelector('#connection.online');
      await p.waitForSelector('.tile');
      assert.equal(await session(),'2');
      assert.equal(commands.length,0);
      assert.deepEqual(await room(),fresh);
      await p.click('#list');
      await p.locator('#tracks button[aria-label^="Queue "]').first().click();
      await p.waitForFunction(()=>document.getElementById('queueCount').textContent==='1');
      assert.equal(commands[0].session_rev,fresh.session_rev);
      assert.equal(commands[0].session,2);
      const track=(await room()).queue[0];
      await start();
      // Emulate an older server ignoring the slot. Shared playback already
      // belongs to another client. Never use that state as a numbered room.
      const shared=await call({op:'state'});
      const other=await call({op:'control',action:'select',client:previous,
        rev:shared.result.rev,track,here:true});
      assert(other.ok&&other.result.owner===previous);
      const unexpected=[];
      let legacyRead=false;
      bridge.call=async req=>{
        if(req.op==='state'&&req.session){
          legacyRead=true;
          return call({op:'state'});
        }
        if(req.op==='control'){
          // A position report may precede the first legacy state response.
          // It has no shared revision and the old server must reject it.
          if(legacyRead||req.action!=='position'||req.session!==2||'rev' in req||!req.session_rev)
            unexpected.push(req.action);
          return {ok:false,error:'invalid'};
        }
        return call(req);
      };
      await p.waitForSelector('#connection:not(.online)');
      assert(legacyRead);
      await p.waitForSelector('#toggle[aria-label="Play"]');
      await p.locator('#tracks button[aria-label^="Queue "]').first().click();
      await switchTo(0);
      await p.reload();
      await p.waitForSelector('#connection.online');
      assert.equal(await session(),null);
      assert.deepEqual(unexpected,[]);
      assert.deepEqual((await call({op:'state'})).result,other.result);
      bridge.call=call;
      console.log('Restart during saved playback and rollback to a shared-only server passed');
    }
    assert.deepEqual(errors,[]);
    console.log(engine.name()+' single-row collection controls and narrow-screen sort passed');
  }finally{bridge.close();await browser.close();}
}
(async()=>{
  const failures=[];
  await run(chromium,failures);await run(webkit,failures);
  if(failures.length)throw new AggregateError(failures,'Pending keyboard focus');
})().catch(e=>{console.error(e);process.exitCode=1;});
