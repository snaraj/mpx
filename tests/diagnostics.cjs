'use strict';
const assert=require('node:assert/strict');
const fs=require('node:fs');
const {fixtures,fixtureBridge,withPlayer,command,playing}=require('./gapless.cjs');

// Run the real Settings controls with a synthetic native reply handler.
// The production host checks the calling frame and asks separately in Cocoa.
async function liveControls(page,canary){
  await page.evaluate(async marker=>{
    const {diagnostics}=await import('/diagnostics.js');
    const entry=document.createElement('button');
    const host={postMessage:async command=>{
      window.testMessages.push(command);
      return 'yes';
    }};
    const body=document.createElement('div');
    body.id='diagnosticControlsTest';
    Object.assign(body.style,{position:'fixed',inset:'0',zIndex:'999999',background:'white'});
    document.body.append(body);
    window.testMessages=[];
    const view=diagnostics(entry,element=>element,()=>{},()=>false,host);
    view.mount(body);
    window.testRecorder=view.store;
    window.testMarker=marker;
  },canary);
  const panel=page.locator('#diagnosticControlsTest');
  const press=name=>panel.getByRole('button',{name,exact:true}).click();
  await press('Enable diagnostics');
  await page.evaluate(()=>testRecorder.start('play.failed'));
  await press('Share live');
  await panel.getByRole('button',{name:'End sharing'}).waitFor();
  await page.evaluate(()=>{
    const op=testRecorder.start('play.requested');
    testRecorder.log(op,testMarker);
    testRecorder.log(op,'output.failed');
  });
  await page.waitForFunction(()=>testMessages.some(x=>/^live:[0-9]/.test(x)));
  await press('Clear');
  await page.evaluate(()=>testRecorder.start('play.active'));
  await press('Turn off and erase');
  const messages=await page.evaluate(()=>{
    document.getElementById('diagnosticControlsTest').remove();
    return testMessages;
  });
  assert.deepEqual(messages.slice(0,2),['live:available','live:begin']);
  assert.equal(messages.length,4);
  assert.match(messages[2],/^live:\d+,1,0\/\d+,1,\d+$/);
  assert.equal(messages[3],'live:end');
  assert(!messages.join('').includes(canary));
}

// Exercise the actual preview, summary and badge without playing media.
async function lossControls(page){
  const cases=await page.evaluate(async()=>{
    const {diagnostics}=await import('/diagnostics.js');
    const body=document.createElement('div');
    const view=diagnostics(document.createElement('button'),node=>node,()=>{},()=>false,null);
    view.mount(body);
    const press=name=>[...body.querySelectorAll('button')].find(b=>b.textContent===name).click();
    const store=view.store;
    function snapshot(){
      body.querySelector('select').dispatchEvent(new Event('change'));
      const status=body.querySelector('.diag-status').textContent;
      press('Preview report');
      const field=body.querySelector('textarea');
      const footer=JSON.parse(field.value.trim().split('\n').at(-1));
      press('Show summary');
      const summary=field.value;
      press('Close preview');
      return {footer,status,summary};
    }
    const real=Date.now;
    let now=real();
    try{
      Date.now=()=>now;
      press('Enable diagnostics');
      const burst=()=>{
        const op=store.start('play.requested');
        for(let n=0;n<960;n++)store.log(op,'queue.wait');
      };
      store.start('play.requested');
      now+=301000;
      store.start('play.requested');
      const expiry=snapshot();
      press('Clear');
      burst();
      const overflow=snapshot();
      now+=301000;
      store.start('play.requested');
      const mixed=snapshot();
      press('Turn off and erase');
      press('Enable diagnostics');
      const op=store.start('play.requested');
      store.log(op,'output.failed');
      // One reserved event is also in the rolling store, the other only in the reserve.
      for(let n=0;n<959;n++)store.log(op,'queue.wait');
      const intact=snapshot();
      now+=301000;
      store.start('play.requested');
      return {expiry,overflow,mixed,intact,pinned:snapshot()};
    }finally{
      Date.now=real;
      press('Turn off and erase');
      view.hide();
    }
  });
  assert.equal(cases.intact.footer.complete,true);
  assert.equal(cases.intact.footer.lost,0);
  for(const [name,expired,overwritten,critical] of [
    ['expiry',1,0,0],['overflow',0,1,0],['mixed',960,1,0],['pinned',961,0,1]
  ]){
    const {footer,status,summary}=cases[name];
    assert.deepEqual([footer.lost,footer.expired,footer.overwritten,footer.critical_lost,footer.complete],
      [expired+overwritten,expired,overwritten,critical,false],name);
    for(const text of [status,summary])assert(text.includes(expired+' expired · '+overwritten+' overwritten'),name);
  }
}

async function run(browser){
  const bridge=fixtureBridge(fixtures());
  const canary='DoNotExport_78XY';
  bridge.rows[0].title=canary;
  await withPlayer(browser,bridge,async page=>{
    await lossControls(page);
    await liveControls(page,canary);
    async function open(){
      await page.click('#settings');
      await page.locator('#soundTabs button').filter({hasText:/^Developer$/}).click();
    }
    const root=page.locator('.diag');
    const click=name=>root.getByRole('button',{name,exact:true}).click();
    await open();
    assert.equal(await root.locator('ol').isVisible(),false);
    assert.equal(await root.getByRole('button',{name:'Share live'}).count(),0);
    // Exercise the same one-way frame producer with synthetic native replies.
    // The real anonymous pipe and independent native gate are in mac::live.
    const evidence=await page.evaluate(async marker=>{
      const {recorder,liveReader}=await import('/diagnostics.js');
      const exercise=async (mode)=>{
        const r=recorder(),commands=[];
        let resume;
        const port=liveReader(r,async cmd=>{
          commands.push(cmd);
          if(mode==='deny'&&cmd==='live:begin')return 'no';
          if(mode==='late'&&cmd==='live:begin')await new Promise(done=>resume=done);
          if(mode==='slow'&&/^live:[0-9]/.test(cmd))await new Promise(done=>resume=done);
          if(mode==='drop'&&/^live:[0-9]/.test(cmd))throw Error(marker);
          return 'yes';
        });
        await port.start();
        r.begin();
        const prior=r.start('play.requested');
        await port.offer();
        const pending=port.start();
        if(mode==='late'){port.close();r.clear();resume();}
        await pending;
        r.log(prior,'play.failed');
        const id=r.start('play.requested');
        r.log(id,marker);
        r.log(id,'output.failed');
        if(mode==='burst')for(let n=0;n<40;n++)r.log(id,'control.sent');
        const now=Date.now;
        if(mode==='expire')Date.now=()=>now()+300001;
        try{
          const write=port.tick();
          if(mode==='slow'){
            r.log(id,'media.started');
            await port.tick();
            port.close();
            resume();
          }
          await write;
        }finally{Date.now=now;}
        if(mode==='ok')port.close();
        await port.tick();
        return {commands,ended:!port.active};
      };
      const cases={};
      for(const mode of ['ok','deny','expire','late','drop','slow','burst'])
        cases[mode]=await exercise(mode);
      return cases;
    },canary);
    assert(!JSON.stringify(evidence).includes(canary));
    for(const [mode,{commands,ended}] of Object.entries(evidence)){
      assert(ended,mode);
      assert.deepEqual(commands.slice(0,2),['live:available','live:begin']);
      const sent=commands.filter(s=>/^live:[0-9]/.test(s));
      if(['ok','drop','slow'].includes(mode)){
        assert.equal(sent.length,1);
        assert.match(sent[0],/^live:\d+,1,0\/\d+,1,\d+$/);
      }else assert.equal(sent.length,0,mode);
      if(mode==='ok')assert.equal(commands.at(-1),'live:end');
      else if(mode!=='deny')assert.equal(commands.at(-1),'live:loss');
    }
    const before=await page.evaluate(()=>localStorage.getItem('mpx.sound.v1'));
    await click('Enable diagnostics');
    assert.equal(await root.locator('li').count(),0);
    await page.click('#soundClose');
    await command(page,'select','#play');
    await playing(page,canary);
    await page.click('#library');
    await open();
    await root.getByText('First audio block scheduled',{exact:true}).waitFor();
    await root.getByLabel('Search stages').fill(canary);
    assert.equal(await root.locator('li').count(),0);
    await click('Preview report');
    const preview=root.getByLabel('Report preview');
    const json=await preview.inputValue();
    assert(!json.includes(canary)&&!json.includes(bridge.rows[0].sha256));
    const events=json.trim().split('\n').map(row=>JSON.parse(row));
    assert(events[0].event==='capture.begin'&&events.at(-1).complete);
    const stages=events.map(e=>e.event);
    assert(!stages.includes('catalog.begin'));
    let last=-1;
    for(const stage of ['play.requested','control.sent','control.reply','output.open',
      'output.running','range.sent','range.received','decode.pcm','output.submitted']){
      assert(stages.indexOf(stage)>last,stage+' missing or reordered '+stages.join(','));
      last=stages.indexOf(stage);
    }
    const extra=stages.filter(s=>s==='range.more').length;
    assert(extra>=1&&extra<=7);
    assert.equal(stages.filter(s=>s==='range.ready').length,extra);
    assert(stages.lastIndexOf('range.ready')<stages.indexOf('decode.pcm'));
    for(const [i,row] of events.entries()){
      assert.equal(row.v,1);
      assert.equal(row.seq,i);
      assert.equal(row.src,'client');
      if(i>0)assert(row.ms>=events[i-1].ms);
      assert.equal(row.op,i===0||i===events.length-1?0:1);
    }
    const [download]=await Promise.all([page.waitForEvent('download'),root.getByText('Save JSON Lines',{exact:true}).click()]);
    assert.equal(download.suggestedFilename(),'mpx-incident.jsonl');
    assert.equal(fs.readFileSync(await download.path(),'utf8'),json);
    await click('Show summary');
    assert.match(await preview.inputValue(),/Audio at the speakers is unverified/);
    await click('Close preview');
    await root.getByLabel('Search stages').fill('catalog');
    await root.getByLabel('Attempt',{exact:true}).selectOption('all');
    assert(await root.locator('li').count()>=1);
    await click('Clear');
    assert.equal(await root.locator('li').count(),0);
    await click('Stop');
    await click('Turn off and erase');
    assert.equal(await root.locator('textarea').count(),0);
    assert.equal(await page.evaluate(()=>localStorage.getItem('mpx.sound.v1')),before);
    await page.click('#soundClose');
    await command(page,'pause','#toggle');

    const result=await page.evaluate(async marker=>{
      const {recorder}=await import('/diagnostics.js');
      const r=recorder(),real=Date.now,now=real();
      try{
        Date.now=()=>now;
        const off=r.start('play.requested');
        r.begin();
        const op=r.start('play.requested');
        r.log(op,marker);
        r.log(marker,'media.failed');
        r.log(op,'output.failed');
        for(let i=0;i<10000;i++)r.log(op,'queue.wait');
        const rows=r.read(),total=r.size;
        r.clear();
        r.log(op,'media.started');
        const stale=r.size;
        r.start('play.active');
        Date.now=()=>now+300001;
        const expired=r.read().length;
        Date.now=()=>now+900001;
        const stopped=!r.enabled()&&r.size===1;
        Date.now=()=>now+1200001;
        r.read();
        return {off,total,kept:rows.length,first:rows[1].code,stale,expired,stopped,erased:!r.on};
      }finally{Date.now=real;}
    },canary);
    assert.deepEqual(result,{off:0,total:10002,kept:962,first:'output.failed',stale:0,expired:0,stopped:true,erased:true});
  });

  // The same silent symptom must identify a different first failed stage.
  for(const first of ['range.failed','decode.failed','output.failed']){
    const local=fixtureBridge(fixtures()),call=local.call;
    local.call=async request=>{
      if(request.op!=='read')return call(request);
      if(first==='range.failed')return {ok:false,error:'changed'};
      const response=await call(request);
      if(first==='decode.failed')response.result.data=Buffer.alloc(request.count).toString('base64');
      return response;
    };
    await withPlayer(browser,local,async page=>{
      const open=async()=>{
        await page.click('#settings');
        await page.getByRole('button',{name:'Developer',exact:true}).click();
      };
      await open();
      await page.click('#diagnosticsEnable');
      await page.click('#soundClose');
      if(first==='output.failed')await page.evaluate(marker=>{
        AudioContext.prototype.resume=async()=>{throw Error(marker);};
      },canary);
      await command(page,'select','#play');
      await page.click('#library');
      await open();
      await page.locator('.diag-failure').first().waitFor();
      await page.getByRole('button',{name:'Preview report'}).click();
      const json=await page.getByLabel('Report preview').inputValue();
      assert(!json.includes(canary));
      const events=json.trim().split('\n').map(row=>JSON.parse(row));
      assert.equal(events.find(e=>e.result==='failed')?.event,first);
      assert.equal(events.some(e=>e.event==='range.received'),first==='decode.failed');
      assert(!events.some(e=>e.event==='output.submitted'||e.event==='decode.pcm'));
    });
  }
}
module.exports={run};
