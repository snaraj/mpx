// Exercise responsive controls with local intercepted pages only.
const assert=require('node:assert/strict');
const {chromium,webkit}=require('playwright');
const {Bridge,attach,origin,childEnv}=require('../tools/client.cjs');
// Exercise the actual tab sequence. Locator.press would focus a target for us.
async function keyboard(p){
  const press=key=>p.keyboard.press(key);
  const focused=async selector=>assert.ok(await p.evaluate(selector=>{
    const node=document.activeElement,style=getComputedStyle(node),r=node.getBoundingClientRect();
    return node.matches(selector+':focus-visible')&&style.outlineStyle!=='none'&&
      parseFloat(style.outlineWidth)>0&&r.top>=0&&r.bottom<=innerHeight&&
      node.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2));
  },selector),'Expected visible keyboard focus on '+selector);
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
}
async function backTo(p,selector){
  for(let i=0;i<12;i++){
    await p.keyboard.press('Shift+Tab');
    if(await p.locator(selector+':focus-visible').count())return;
  }
  assert.fail('Could not tab back to '+selector);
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
async function run(engine){
  const browser=await engine.launch({env:childEnv(),headless:true,
    ...(engine===chromium?{chromiumSandbox:true,args:['--mute-audio','--disable-background-networking']}:{} )});
  const bridge=new Bridge(process.argv.slice(2));
  try{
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
      p.setDefaultTimeout(10000);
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
(async()=>{await run(chromium);await run(webkit);})().catch(e=>{console.error(e);process.exitCode=1;});
