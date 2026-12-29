// Exercise Settings in a fresh player, without starting a playback device.
'use strict';
const assert=require('node:assert/strict');
const {isDeepStrictEqual:equal}=require('node:util');
const {setTimeout:delay}=require('node:timers/promises');
const {attach,origin}=require('../tools/client.cjs');
const {fixtures,fixtureBridge}=require('./gapless.cjs');

const tabs=['Equalizer','Filters','Stereo','Dynamics','Effects','Presets','Compare','Devices','History','Icon','Developer'];
const name='A&<svg onload="__x=1">';

function guardOutput(){
  // Keep the APIs detectable, but never connect to a real audio destination.
  const blocked=()=>{
    window.__audioAttempt=true;
    throw Error('Settings attempted playback');
  };
  HTMLMediaElement.prototype.play=blocked;
  for(const key of ['AudioContext','webkitAudioContext']){
    if(window[key])window[key]=new Proxy(window[key],{construct:blocked});
  }
  // A blocked injection or cross-origin fetch may never reach Playwright's route.
  document.addEventListener('securitypolicyviolation',event=>{
    if(/^(script|connect|img|media)-src/.test(event.effectiveDirective))
      window.__blockedDirective=event.effectiveDirective;
  });
}

// Wait for the actual persisted edit, including debounced slider writes.
async function stored(page,label,ready){
  const until=Date.now()+5000;
  do{
    const state=await page.evaluate(()=>JSON.parse(localStorage.getItem('mpx.sound.v1')));
    if(state&&ready(state))return state;
    await delay(25);
  }while(Date.now()<until);
  assert.fail('Settings did not persist: '+label);
}

async function layout(page,label){
  const overflow=await page.evaluate(()=>{
    const width=document.documentElement.clientWidth,errors=[];
    for(const node of document.querySelectorAll(
      'html,body,header,header .top,header nav,header button,#settings,#soundSheet[open]')){
      const box=node.getBoundingClientRect();
      if(!box.width)continue;
      if(box.left < -1||box.right>width+1||node.scrollWidth>node.clientWidth+1)
        errors.push(node.id||node.className||node.tagName);
    }
    return errors;
  });
  assert.deepEqual(overflow,[],'Horizontal overflow at '+label+': '+overflow.join(', '));
}

async function touchGuide(browser){
  const ctx=await browser.newContext({serviceWorkers:'block',hasTouch:true,isMobile:true,
    viewport:{width:360,height:720}});
  try{
    const bridge=fixtureBridge(fixtures());
    await attach(ctx,bridge);
    await ctx.addInitScript(guardOutput);
    const page=await ctx.newPage();
    page.setDefaultTimeout(30_000);
    await page.goto(origin);
    await page.tap('#settings');
    const initial=await page.evaluate(()=>localStorage.getItem('mpx.sound.v1'));
    for(const tab of tabs){
      await page.locator('#soundTabs button').filter({hasText:tab}).tap();
      await page.tap('#soundHelp');
      const guide=page.locator('#soundGuide');
      assert.equal(await guide.locator('h3').first().innerText().then(t=>t.toLowerCase()),tab.toLowerCase());
      assert.ok(await guide.evaluate(n=>n.scrollWidth<=n.clientWidth));
      await guide.locator('button').tap();
    }
    assert.equal(await page.evaluate(()=>localStorage.getItem('mpx.sound.v1')),initial);
    assert.deepEqual(bridge.controls,[]);
    assert.ok(bridge.reads.every(n=>n===0));
  }finally{await ctx.close();}
}

function scopedBridge(bridge,collection){
  const call=bridge.call.bind(bridge);
  bridge.call=async r=>{
    const reply=await call(r);
    const label=collection();
    if(!r.collection||!reply.ok||!label)return reply;
    return {...reply,result:{...reply.result,collection:label}};
  };
  return bridge;
}

// A server can change underneath an existing browser profile. Exercise
// the real preference, confirmations and IndexedDB under one origin.
async function collectionScope(browser){
  const ctx=await browser.newContext({serviceWorkers:'block',reducedMotion:'reduce'});
  const a='a'.repeat(64),b='b'.repeat(64);
  let label=a;
  const bridge=scopedBridge(fixtureBridge(fixtures()),()=>label);
  try{
    await attach(ctx,bridge);
    await ctx.addInitScript(guardOutput);
    const page=await ctx.newPage();
    page.setDefaultTimeout(30_000);
    const sheet=page.locator('#soundSheet'),keep=sheet.locator('#historyKeep');
    const button=name=>sheet.getByRole('button',{name,exact:true});
    async function open(scope){
      label=scope;
      await page.goto(origin);
      await page.waitForSelector('#tracks .track');
      await page.locator('#settings').press('Enter');
      await button('History').click();
    }
    async function record(scope,ms){
      // Same recording ID can occur in each collection. The extra
      // callback is a late completion for a different collection.
      return page.evaluate(async({scope,ms})=>{
        const {listeningHistory,collectionHistory}=await import('/history.js');
        const audio=document.createElement('audio');
        const item={id:'same',title:String(ms),collection:scope};
        const selected=()=>({item,local:false});
        const log=scope?collectionHistory(audio,selected):listeningHistory(audio,selected);
        if(scope)log.observe(scope);
        if(!await log.change('on'))throw Error('Consent refused');
        if(scope)log.played({...item,collection:'c'.repeat(64)},2,1,0,1,0);
        log.played(item,1,1,0,ms/1000,0);
        log.cut('paused');
        if(!await log.change('paused'))throw Error('Pause refused');
        return (await log.exportPage()).count;
      },{scope,ms});
    }
    async function read(ms){
      await sheet.locator('#historyExport').click();
      await button('Confirm export').click();
      const box=sheet.locator('textarea');
      if(!ms)return sheet.getByText('No saved intervals.').waitFor();
      const data=JSON.parse(await box.inputValue());
      assert.deepEqual(data.intervals.map(r=>[r.title,r.listened_ms]),[[String(ms),ms]]);
      assert.ok(!JSON.stringify(data).includes(label));
    }
    async function clear(){
      await sheet.locator('#historyClear').click();
      await button('Confirm clear').click();
      await sheet.locator('#historyExport:enabled').waitFor();
      await read(0);
    }
    await open(a);
    assert.deepEqual(await page.evaluate(async label=>{
      const {collectionLabel}=await import('/history.js');
      return [label,null,'0'.repeat(64),label.toUpperCase(),label+'0',label.slice(1),[label],true,1]
        .map(value=>collectionLabel(value)??null);
    },a),[a,null,null,null,null,null,null,null,null]);
    // A read admitted before a source swap cannot return the earlier page.
    assert.deepEqual(await page.evaluate(async scope=>{
      const {collectionHistory}=await import('/history.js');
      const log=collectionHistory(document.createElement('audio'),()=>null);
      log.observe(scope);
      const read=log.exportPage().then(()=>'stale',e=>e.message);
      const result=log.summarize(()=>({summary:()=>0}),()=>true).then(()=>'stale',e=>e.message);
      log.observe('d'.repeat(64));
      return Promise.all([read,result]);
    },a),['Collection changed','Collection changed']);
    // Hold the append at the writer boundary. A label change can
    // arrive after the interval was queued but before checking consent.
    for(const mode of ['append','pause'])assert.equal(await page.evaluate(async mode=>{
      const {collectionHistory}=await import('/history.js');
      const item={id:'late',collection:'c'.repeat(64)};
      const logger=()=>{
        const log=collectionHistory(document.createElement('audio'),()=>({item}));
        log.observe(item.collection);
        return log;
      };
      const log=logger();
      if(!await log.change('on'))throw Error('Consent refused');
      if(!localStorage.getItem('mpx.history.v1.'+item.collection))throw Error('Missing scoped preference');
      const original=IDBDatabase.prototype.transaction;
      let pause,timer;
      try{
        await new Promise((resolve,reject)=>{
          timer=setTimeout(()=>reject(Error('Expected scoped writer')),5000);
          IDBDatabase.prototype.transaction=function(...args){
            const tx=original.apply(this,args);
            if(this.name==='mpx-history.'+item.collection&&args[1]==='readwrite'){
              tx.addEventListener('complete',resolve);
              tx.addEventListener('abort',()=>reject(Error('Unexpected abort')));
              log.observe('d'.repeat(64));
            }
            return tx;
          };
          log.played(item,1,1,0,0.12,0);
          log.cut('paused');
          if(mode==='pause')pause=log.change('paused');
        });
        if(pause&&!await pause)throw Error('Pause rejected');
      }finally{
        clearTimeout(timer);
        IDBDatabase.prototype.transaction=original;
      }
      const reopened=logger();
      if(!await reopened.change('paused'))throw Error('Pause refused');
      return (await reopened.exportPage()).count;
    },mode),0,'Late '+mode+' reached the earlier collection after a source change');
    assert.equal(await record('',55),1);
    assert.equal(await record(a,70),1);
    await open(b);
    assert.equal(await keep.isChecked(),false);
    assert.equal(await sheet.locator('#historyPause').isChecked(),false);
    await read(0);
    assert.equal(await record(b,90),1);
    await open(a);
    await read(70);
    await sheet.locator('#historyClear').click();
    const stale=await button('Confirm clear').elementHandle();
    label=b;
    await sheet.getByText(/Collection changed/).waitFor();
    assert.ok(await keep.isDisabled());
    assert.equal(await button('Confirm clear').count(),0);
    await stale.evaluate(node=>node.click());
    await open(a);
    await read(70);
    await sheet.locator('#historySwitch').press('Enter');
    assert.equal(await keep.count(),0);
    await read(55);
    label=b;
    await sheet.locator('textarea').waitFor({state:'detached'});
    await open(a);
    await sheet.locator('#historySwitch').click();
    await read(55);
    await clear();
    await sheet.locator('#historySwitch').press('Enter');
    await read(70);
    await clear();
    await open(b);
    await read(90);
    label='';
    await sheet.getByText(/Collection changed/).waitFor();
    assert.equal(await sheet.locator('textarea').count(),0);
    await open('0'.repeat(64));
    assert.ok(await keep.isDisabled());
    await open('not-a-collection');
    assert.ok(await keep.isDisabled());
    assert.ok(await sheet.locator('#historyClear').isDisabled());
    assert.deepEqual(bridge.controls,[]);
    assert.ok(bridge.reads.every(n=>n===0));
    assert.equal(await page.evaluate(()=>!!window.__audioAttempt),false);
  }finally{await ctx.close();}
}


async function run(browser){
  const bridge=scopedBridge(fixtureBridge(fixtures()),()=>'a'.repeat(64));
  const [first,second]=bridge.rows;
  bridge.room.queue.push(second.id,first.id,second.id);
  const before=structuredClone(bridge.room);
  const context=await browser.newContext({serviceWorkers:'block',reducedMotion:'reduce'});
  try{
    const errors=[];
    await attach(context,bridge);
    context.on('request',request=>{
      if(new URL(request.url()).origin!==origin)errors.push('External request');
    });
    await context.addInitScript(guardOutput);
    const page=await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror',e=>errors.push(e.name));
    const settings=page.locator('button#settings');
    const sheet=page.locator('dialog#soundSheet');
    const power=sheet.locator('input#soundPower[type=checkbox]');
    const preset=sheet.locator('select#soundPreset');
    const band=sheet.locator('input[type=range][data-band="1000"]');
    const preamp=sheet.locator('input#soundPreamp[type=range]');
    const tab=label=>sheet.locator('#soundTabs button').filter({hasText:new RegExp('^\\s*'+label+'\\s*$')});
    const values=async()=>[Number(await band.inputValue()),Number(await preamp.inputValue())];
    async function disabledFlat(){
      assert.equal(await power.isChecked(),false);
      assert.deepEqual(await values(),[0,0]);
      assert.ok(await sheet.locator('input[data-band]').evaluateAll(inputs=>
        inputs.length>0&&inputs.every(input=>input.valueAsNumber===0)),'Expected flat EQ');
    }
    async function open(){
      await page.waitForSelector('#tracks .track');
      assert.ok(await settings.evaluate(b=>b.tabIndex>=0),'Settings is outside the tab order');
      await settings.press('Enter');
      await sheet.waitFor();
      assert.ok(await sheet.evaluate(d=>d.matches(':modal')&&d.contains(document.activeElement)),
        'Settings must open a modal dialog and move focus inside');
    }
    async function close(escape=false){
      if(escape)await page.keyboard.press('Escape');
      else await sheet.locator('#soundClose').click();
      await sheet.waitFor({state:'hidden'});
      await page.waitForSelector('#settings:focus');
    }
    async function isolated(){
      assert.deepEqual(await page.evaluate(()=>[
        !!window.__audioAttempt,!!window.__x,window.__blockedDirective||'',document.querySelector('#audio').paused
      ]),[false,false,'',true]);
      assert.deepEqual(errors,[]);
      assert.deepEqual(bridge.controls,[]);
      assert.deepEqual(bridge.unexpected,[]);
      assert.ok(bridge.reads.every(n=>n===0),'Settings read audio');
      assert.deepEqual(bridge.room,before,'Settings changed the server room or queue');
    }
    const tip=sheet.locator('[role=tooltip]:visible');
    async function coverage(){
      const missing=await sheet.evaluate(dialog=>{
        const errors=[];
        for(const item of dialog.querySelectorAll('button,select,input,textarea,a[href],canvas,.snd-info,.snd-legend span')){
          const text=document.getElementById(item.getAttribute('aria-describedby'));
          if(!text||text.getAttribute('role')!=='tooltip'||!text.querySelector('strong')||
            (text.querySelector('p')?.textContent.length||0)<20||
            item.type==='checkbox'&&Array.from(text.querySelectorAll('b'),b=>b.textContent).join()!=='On,Off')
            errors.push(item.id||item.getAttribute('aria-label')||item.textContent);
        }
        return errors;
      });
      assert.deepEqual(missing,[],'Missing help for '+missing.join(', '));
    }
    async function expectTip(pattern){
      await tip.waitFor();
      assert.match(await tip.innerText(),pattern);
      assert.ok(await tip.evaluate(n=>{
        const r=n.getBoundingClientRect();
        return r.left>=0&&r.top>=0&&r.right<=innerWidth&&r.bottom<=innerHeight;
      }),'Clipped help');
    }
    async function help(){
      await coverage();
      await power.hover();
      await expectTip(/Processing[\s\S]*On[\s\S]*Off/);
      const box=await tip.boundingBox();
      await page.mouse.move(box.x+box.width/2,box.y+14,{steps:10});
      await delay(400);
      assert.equal(await tip.count(),1,'Tip disappeared under pointer');
      await page.keyboard.press('Escape');
      assert.ok(await sheet.isVisible()&&!await tip.count(),'Escape should dismiss only the tip');
      const undo=sheet.getByRole('button',{name:'Undo',exact:true});
      assert.ok(await undo.isDisabled());
      await undo.hover();
      await expectTip(/Undo[\s\S]*first edit/);
      await page.mouse.move(1,1);
      await tip.waitFor({state:'hidden'});
      await preset.focus();
      await page.keyboard.press('Tab');
      // WebKit can skip buttons when full keyboard access is off.
      await tip.waitFor();
      assert.ok(await tip.evaluate(t=>document.activeElement.getAttribute('aria-describedby')===t.id),
        'Keyboard help describes a different control');
      await page.keyboard.press('Escape');
      await sheet.locator('.snd-check').hover();
      await expectTip(/Auto headroom[\s\S]*On[\s\S]*Off/);
      await page.keyboard.press('Escape');
      await band.hover();
      await expectTip(/800–1250 Hz group[\s\S]*0 dB/);
      await page.keyboard.press('Escape');
      await sheet.getByRole('button',{name:'31 bands'}).click();
      await coverage();
      assert.equal(await sheet.locator('[data-band]').count(),31);
      // The layout switch replaces the focused button. A native Escape
      // must still dismiss the new tooltip before it closes the dialog.
      for(const hz of [1000,1250,1600]){
        await sheet.locator('[data-band="'+hz+'"]').hover();
        await expectTip(new RegExp(hz+' Hz'));
        await page.keyboard.press('Escape');
        await tip.waitFor({state:'hidden'});
        assert.ok(await sheet.isVisible(),'Escape closed Settings after EQ redraw');
      }
      await close(true);
      await open();
      await sheet.getByRole('button',{name:'10 groups'}).click();
      await page.setViewportSize({width:320,height:500});
      await sheet.evaluate(d=>d.scrollTop=0);
      await page.keyboard.press('Tab');
      await band.focus();
      await expectTip(/800–1250 Hz group/);
      await page.keyboard.press('Escape');
      await page.setViewportSize({width:320,height:700});
      await power.hover();
      await expectTip(/Processing/);
      await sheet.locator('#soundHelp').click();
      const guide=page.locator('#soundGuide');
      assert.ok(await guide.evaluate(n=>n.matches(':modal')&&n.scrollWidth<=n.clientWidth&&
        n.textContent.includes('Auto headroom')&&n.textContent.includes('Processing')));
      await guide.getByRole('button',{name:'Done'}).click();
      await guide.waitFor({state:'hidden'});
      await page.setViewportSize({width:1280,height:800});
      await disabledFlat();
      assert.ok(await undo.isDisabled(),'Reading help changed the undo stack');
      await isolated();
    }
    async function namedOption(){
      const options=await preset.evaluate((select,name)=>Array.from(select.options)
        .filter(o=>o.textContent.includes(name)&&!o.childElementCount).map(o=>o.value),name);
      assert.equal(options.length,1,'Preset name must appear once as literal text');
      assert.equal(await page.locator('svg[onload]').count(),0,'Preset parsed as markup');
      return options[0];
    }

    await page.goto(origin);
    await open();
    await disabledFlat();
    await layout(page,'desktop');
    await help();
    await tab('History').click();
    const keep=sheet.locator('#historyKeep'),pause=sheet.locator('#historyPause');
    assert.match(await sheet.locator('#soundBody').innerText(),/for this collection and browser profile/);
    assert.equal(await keep.isChecked(),false);
    assert.equal(await pause.isDisabled(),true);
    await keep.check();
    await sheet.locator('#historyPause:enabled').waitFor();
    assert.equal(await sheet.locator('#historyExport').isDisabled(),true);
    await pause.check();
    await sheet.locator('#historyExport:enabled').waitFor();
    await close();
    await page.reload();
    await open();
    await tab('History').click();
    assert.ok(await pause.isChecked(),'Private session survives restart');
    await sheet.locator('#historyExport').click();
    assert.equal(await sheet.locator('textarea').count(),0,'Confirmation must precede export');
    await sheet.getByRole('button',{name:'Confirm export'}).click();
    await sheet.getByText('No saved intervals.').waitFor();
    // Independent stored rows for the display, including local midnight,
    // repeated plays of the same track and a title that looks like markup.
    await coverage();
    await sheet.locator('#historyStats').click();
    await sheet.getByText('No recorded listening time to show.').waitFor();
    await page.evaluate(name=>new Promise((resolve,reject)=>{
      const open=indexedDB.open('mpx-history.'+'a'.repeat(64),1);
      open.onerror=()=>reject(open.error);
      open.onsuccess=()=>{
        const db=open.result,tx=db.transaction('intervals','readwrite');
        tx.oncomplete=()=>{db.close();resolve();};
        tx.onabort=()=>reject(tx.error);
        for(const [index,reason] of ['ended','skipped'].entries()){
          const start=Date.UTC(2025,0,31,22,59,30)+index*60000;
          const row={play:'played-'+index,interval:1,track:'one',title:name,
            album:'Release',artist:'Performer',genres:['Example'],release:'a',end_reason:reason,
            start_utc:new Date(start).toISOString(),end_utc:new Date(start+60000).toISOString(),
            listened_ms:60000,utc_offset_minutes:60};
          tx.objectStore('intervals').put(row,[row.start_utc,row.play,row.interval]);
        }
      };
    }),name);
    await sheet.locator('#historyStats').click();
    await sheet.locator('.insights-totals').waitFor();
    const totals=await sheet.locator('.insights-totals dd').allTextContents();
    assert.deepEqual(totals,['2m','2','1','1','1']);
    assert.equal(await sheet.locator('.insights-entry strong').first().textContent(),name);
    assert.equal(await sheet.locator('svg').count(),0);
    for(const [title,value] of [['Albums','Release'],['Artists','Performer'],['Genres','Example']]){
      await sheet.getByRole('button',{name:title,exact:true}).click();
      assert.equal(await sheet.locator('.insights-list strong').first().textContent(),value);
    }
    await sheet.getByRole('button',{name:'Calendar',exact:true}).click();
    await coverage();
    assert.equal(await sheet.locator('.insights-months strong').textContent(),'February 2025');
    await sheet.getByRole('button',{name:'Earlier',exact:true}).click();
    assert.equal(await sheet.locator('.insights-months strong').textContent(),'January 2025');
    await page.setViewportSize({width:320,height:700});
    await layout(page,'History calendar');
    await page.setViewportSize({width:1280,height:800});
    await sheet.locator('#historyExport').click();
    await sheet.getByRole('button',{name:'Confirm export'}).click();
    const savedRows=JSON.parse(await sheet.locator('textarea').inputValue()).intervals;
    assert.equal(savedRows.reduce((n,row)=>n+row.listened_ms,0),120000);
    await coverage();
    await sheet.locator('#historyClear').click();
    assert.match(await sheet.locator('#soundBody').innerText(),/Permanently erase history for this collection/);
    await sheet.getByRole('button',{name:'Cancel',exact:true}).click();
    assert.ok(await pause.isChecked());
    await sheet.locator('#historyClear').click();
    // Simulate a crossed preference change before the storage event arrives.
    const pref='mpx.history.v1.'+'a'.repeat(64);
    const prior=await page.evaluate(key=>{
      const previous=localStorage.getItem(key);
      localStorage.setItem(key,'off:'+crypto.randomUUID());
      return previous;
    },pref);
    await sheet.getByRole('button',{name:'Confirm clear'}).click();
    const warning=sheet.getByText(/Deletion is unconfirmed/);
    await warning.waitFor();
    await page.evaluate(([key,value])=>{
      localStorage.setItem(key,value);
      window.dispatchEvent(new StorageEvent('storage',{key}));
    },[pref,prior]);
    assert.ok(await warning.isVisible(),'Deletion warning lost on preference refresh');
    await sheet.locator('#historyClear').click();
    await sheet.getByRole('button',{name:'Confirm clear'}).click();
    await warning.waitFor({state:'hidden'});
    await sheet.locator('#historyKeep:enabled:not(:checked)').waitFor();
    await sheet.locator('#historyStats').click();
    await sheet.getByText('No recorded listening time to show.').waitFor();
    await isolated();
    await tab('Equalizer').click();
    await power.press('Space');
    assert.ok(await power.isChecked());
    await band.press('ArrowUp');
    await preamp.press('ArrowDown');
    const bounds=await band.boundingBox();
    assert(bounds.height>80&&bounds.width>=20,'Expected usable vertical travel');
    const x=bounds.x+bounds.width/2, y=bounds.y+bounds.height/2;
    await page.mouse.move(x,y);
    await page.mouse.down();
    await page.mouse.move(x,y-bounds.height/4,{steps:5});
    await page.mouse.up();
    assert(Number(await band.inputValue())>3,'Fader did not follow a vertical drag');
    const edited=await values();
    assert.ok(edited[0]>0&&edited[1]<0,'Keyboard did not adjust both ranges');
    const initial=await stored(page,'custom A',s=>s.slot==='A'&&s.A.enabled&&
      s.A.preamp!==0&&!equal(s.A.bands,s.B.bands));
    const {A:custom,B:flat}=initial;
    assert.equal(flat.enabled,false);
    assert.equal(flat.preamp,0);
    await close(true);
    await isolated();

    await page.reload();
    await open();
    assert.ok(await power.isChecked());
    assert.deepEqual(await values(),edited,'A did not survive reload');
    await sheet.locator('#soundB').press('Enter');
    await disabledFlat();
    await preset.selectOption('warm');
    assert.ok(await power.isChecked(),'Warm must enable processing');
    const warmValues=await values();
    const warm=await stored(page,'Warm in B',s=>s.slot==='B'&&s.B.enabled&&!equal(s.B.bands,flat.bands));
    assert.deepEqual(warm.A,custom);
    await tab('Filters').click();
    await sheet.locator('#soundAdd').click();
    await coverage();
    const filtered=await stored(page,'added filter',s=>!equal(s.B,warm.B));
    await tab('Presets').click();
    await sheet.locator('#soundPresetName').fill(name);
    await sheet.locator('#soundSave').click();
    const saved=await stored(page,'named preset',s=>s.presets.some(p=>p.name===name));
    const profile=saved.presets.find(p=>p.name===name).profile;
    assert.deepEqual(profile,filtered.B,'Saved preset lost the filter or EQ');
    await sheet.locator('#soundHelp').click();
    const guide=page.locator('#soundGuide');
    assert.ok((await guide.innerText()).includes(name));
    assert.equal(await guide.locator('svg').count(),0);
    await guide.locator('button').click();
    await tab('Equalizer').click();
    await namedOption();
    await sheet.locator('#soundReset').click();
    await disabledFlat();
    const reset=await stored(page,'reset B',s=>s.slot==='B'&&!s.B.enabled);
    assert.deepEqual(reset.B,flat);
    assert.deepEqual(reset.A,custom,'Reset changed the inactive profile');
    assert.deepEqual(reset.presets,saved.presets,'Reset erased saved presets');
    await sheet.locator('#soundA').click();
    assert.deepEqual(await values(),edited);
    assert.ok(await power.isChecked());
    await sheet.locator('#soundB').click();
    await disabledFlat();
    await preset.selectOption(await namedOption());
    await stored(page,'recalled preset',s=>s.slot==='B'&&equal(s.B,profile));
    await close();
    await isolated();

    await page.reload();
    await open();
    await namedOption();
    assert.ok(await power.isChecked());
    assert.deepEqual(await values(),warmValues,'The reloaded player did not restore B');
    const restored=await stored(page,'restored B',s=>s.slot==='B'&&equal(s.B,profile));
    assert.deepEqual(restored.A,custom);
    await close(true);
    for(const width of [320,360,390,430,768]){
      await page.setViewportSize({width,height:740});
      await layout(page,width+'px header');
      await settings.click();
      await sheet.waitFor();
      for(const label of tabs){
        await tab(label).click();
        await layout(page,width+'px '+label);
        if(width===320){
          await coverage();
          if(label==='Dynamics'){
            await sheet.locator('#soundBody input[type=checkbox]').first().check();
            await coverage();
          }
        }
      }
      await close();
    }
    await isolated();
  }finally{await context.close();}
}

// Exercise the ordinary player rather than a second hand-built graph.
// Keep the silent harness clock at zero during the edit so no fade remains.
// The tab shows the choice, other windows follow it, and it survives a restart.
async function iconChoice(browser){
  const context=await browser.newContext({serviceWorkers:'block',viewport:{width:900,height:800}});
  try{
    await attach(context,fixtureBridge(fixtures()));
    await context.addInitScript(guardOutput);
    const page=await context.newPage(),other=await context.newPage();
    const show=async p=>{
      await p.waitForSelector('#tracks .track');
      await p.click('#settings');
      await p.locator('#soundTabs button').filter({hasText:/^Icon$/}).click();
    };
    const mark=p=>p.locator('.brand svg').innerHTML();
    const used=async(p,name,own)=>{
      await p.locator('.snd-icons input[value='+name+']:checked').waitFor();
      const href=await p.getAttribute('link[rel=icon]','href');
      if(own)assert.equal(href,'/favicon.svg');
      else assert.match(href,/^blob:/);
      assert.equal(await mark(p),await p.locator('.snd-icons label',{has:p.locator('input:checked')}).locator('svg').innerHTML(),
        'The page shows another icon beside its name');
      return href;
    };
    // Decode what the tab gets. The corners are clear and the rest is his picture.
    const pixels=(p,url)=>p.evaluate(async url=>{
      const image=new Image(),canvas=document.createElement('canvas');
      image.src=url;await image.decode();
      canvas.width=canvas.height=16;
      const c=canvas.getContext('2d');
      c.drawImage(image,0,0,16,16);
      const all=c.getImageData(0,0,16,16).data,at=(x,y)=>[...all.slice(4*(16*y+x),4*(16*y+x)+4)].join();
      return {corner:at(0,0),hat:at(7,5),colors:new Set(Array.from({length:256},(_,i)=>at(i%16,i>>4))).size};
    },url);
    for(const p of [page,other]){await p.goto(origin);await show(p);await used(p,'cobalt',true);}
    const group=page.getByRole('group',{name:'App icon'});
    assert.deepEqual(await group.getByRole('radio').evaluateAll(all=>all.map(input=>input.labels[0].textContent)),
      ['Cobalt','Night','Silver','Graphite','Amethyst','Ultraviolet']);
    const drawings=await group.locator('svg').evaluateAll(all=>all.map(svg=>{
      const box=svg.getBoundingClientRect();
      return [svg.getAttribute('aria-hidden'),box.width===box.height&&box.width>=72,
        [...svg.children].every(path=>getComputedStyle(path).stroke==='none'),svg.innerHTML];
    }));
    assert.ok(drawings.every(([hidden,square,flat])=>hidden==='true'&&square&&flat),'Icon picture');
    assert.equal(new Set(drawings.map(drawing=>drawing[3])).size,6);
    await group.getByRole('radio',{name:'Cobalt'}).focus();
    await page.keyboard.press('ArrowRight');
    const night=await pixels(page,await used(page,'night'));
    await used(other,'night');
    await group.getByText('Ultraviolet').click();
    const violet=await pixels(page,await used(page,'ultraviolet'));
    for(const icon of [night,violet])assert.ok(icon.corner==='0,0,0,0'&&icon.colors>12,'Tab icon');
    assert.deepEqual([night.hat,violet.hat],['79,123,255,255','115,82,234,255']);
    const chosen=await mark(page);
    await page.reload();
    assert.match(await page.getAttribute('link[rel=icon]','href'),/^blob:/,'The choice did not survive a restart');
    assert.equal(await mark(page),chosen,'The page forgot the icon beside its name');
    await show(page);
    await used(page,'ultraviolet');
    for(const width of [320,390,640,801]){
      await page.setViewportSize({width,height:700});
      await layout(page,'icons at '+width);
    }
    await group.getByRole('radio',{name:'Cobalt'}).check();
    await used(page,'cobalt',true);
    await used(other,'cobalt',true);
    // A full storage still answers with the last saved choice. The window keeps its own.
    const warning=page.getByRole('status').filter({hasText:'Your choice lasts until this window closes.'});
    await group.getByRole('radio',{name:'Night'}).check();
    await used(other,'night');
    await page.evaluate(()=>{
      window.fullStorage=Storage.prototype.setItem;
      Storage.prototype.setItem=()=>{throw new DOMException('','QuotaExceededError');};
    });
    await group.getByRole('radio',{name:'Silver'}).check();
    await warning.waitFor();
    const unsaved=await used(page,'silver');
    for(const again of [()=>page.evaluate(()=>dispatchEvent(new Event('focus'))),
      ()=>page.evaluate(()=>dispatchEvent(new StorageEvent('storage',{key:'mpx.icon.v1'}))),
      ()=>page.click('#soundClose').then(()=>show(page))]){
      await again();
      await page.waitForTimeout(100);
      assert.equal(await used(page,'silver'),unsaved,'A window lost the icon it could not save');
      await warning.waitFor();
    }
    await used(other,'night');
    await page.evaluate(()=>{Storage.prototype.setItem=window.fullStorage;});
    await group.getByRole('radio',{name:'Graphite'}).check();
    await warning.waitFor({state:'detached'});
    await used(other,'graphite');
    await page.evaluate(()=>dispatchEvent(new Event('focus')));
    await used(page,'graphite');
    await page.evaluate(()=>localStorage.setItem('mpx.icon.v1','constructor'));
    await page.reload();
    await show(page);
    await used(page,'cobalt',true);
    await page.addInitScript(()=>Object.defineProperty(window,'localStorage',{get(){throw new DOMException('','SecurityError');}}));
    await page.reload();
    await show(page);
    await group.getByRole('radio',{name:'Silver'}).check();
    await used(page,'silver');
    await warning.waitFor();
    assert.equal(await page.evaluate(()=>window.__blockedDirective||''),'');
  }finally{await context.close();}
}

async function processedJoin(browser){
  const {withPlayer,command,playing,prepareJoin}=require('./gapless.cjs');
  const files=fixtures(),bridge=fixtureBridge(files);
  await withPlayer(browser,bridge,async page=>{
    await command(page,'select','#play');
    await playing(page,bridge.rows[0].title);
    const tail=await prepareJoin(page,bridge.rows[0],94);
    await page.click('#settings');
    await page.locator('#soundPreamp').evaluate(n=>{
      n.value='-6';
      n.dispatchEvent(new Event('input',{bubbles:true}));
    });
    await page.click('#soundClose');
    assert(await page.evaluate(()=>outputs.length===1&&graph.live.includes(join.next)),
      'Adjustment restarted the decoder or discarded the next track');
    const end=Math.round(files.tracks[0].audio.duration*44100);
    const reference=files.pcm.subarray((end-tail)*4,(end+44100)*4);
    assert.equal(reference.length,(tail+44100)*4,'Incomplete join reference');
    const errors=await page.evaluate(async bytes=>{
      const start=Math.round(join.first.at*graph.sampleRate);
      // Render only the already prepared schedule. The harness clock stays
      // at zero, so offline completion must not drive the rolling scheduler.
      // Even an empty native ended listener can make WebKit drop a 128-frame
      // quantum and resume that source late during accelerated rendering.
      const prepared=graph.live;
      if(graph.currentTime!==0||prepared[0]!==join.first||!prepared.includes(join.next)||
         graph.frames<bytes.length/4)throw Error('Incomplete or advanced join schedule');
      let frame=start;
      for(const node of prepared){
        if(Math.round(node.at*graph.sampleRate)!==frame||typeof node.source.onended!=='function')
          throw Error('Broken join schedule or missing completion callback');
        frame+=node.count;
      }
      for(const {source} of prepared)source.onended=null;
      const buffer=await graph.ctx.startRendering();
      const ref=new DataView(bytes.buffer,bytes.byteOffset,bytes.length);
      const channels=[buffer.getChannelData(0),buffer.getChannelData(1)];
      let count=0,first=-1,channel=-1;
      const peak=[0,0],gain=10**(-6/20);
      for(let i=0;i<bytes.length/4;i++){
        for(let c=0;c<2;c++){
          const input=ref.getInt16(i*4+c*2,true);
          const difference=Math.abs(input*gain-channels[c][i+start]*32768);
          if(!Number.isFinite(difference))
            throw Error('Nonfinite join error at frame '+i+', channel '+c);
          if(difference>=.01){
            if(!count){first=i;channel=c;}
            count++;
          }
          peak[c]=Math.max(peak[c],difference);
        }
      }
      return {count,first,channel,peak};
    },new Uint8Array(reference));
    assert.equal(errors.count,0,'Prepared join gain error in 16-bit units, first frame '+
      errors.first+', channel '+errors.channel+', peak L/R '+errors.peak.join('/'));
  });
}

// Instrument the element boundary independently of real decoders. The
// same harness exercises a saved correction and a deliberately failed rack.
async function mediaContinuity(browser,failure){
  const bridge=fixtureBridge(fixtures());
  const ctx=await browser.newContext({serviceWorkers:'block'});
  try{
    await attach(ctx,bridge);
    const page=await ctx.newPage();
    await page.goto(origin);
    await page.waitForSelector('#tracks .track');
    const result=await page.evaluate(async failure=>{
      const {listening}=await import('/sound.js');
      const {flat}=await import('/profiles.js');
      const before=flat();
      const p={...before,enabled:true,preamp:-24,crossfeed:failure?30:0};
      localStorage.setItem('mpx.sound.v1',JSON.stringify({slot:'A',A:p,B:before,presets:[]}));
      const created=[],pending=[];
      const element=Object.assign(new EventTarget(),{src:'blob:private',muted:false,
        paused:true,volume:1,ended:false,pause(){this.paused=true;}});
      class FakeContext{
        constructor(){
          created.push(this);
          this.sampleRate=32000;
          this.state='running';
          this.currentTime=1;
          this.captured=0;
          this.output={};
        }
        createGain(){
          const gain={events:[],cancelScheduledValues(){this.events=[];},
            setValueAtTime(level,at){this.events.push({level,at});}};
          const node={gain,connect(to){this.to=to;},disconnect(){this.to=null;}};
          this.target??=node;
          return node;
        }
        createMediaElementSource(){
          this.captured++;
          return this.source={connect(to){this.to=to;},disconnect(){this.to=null;}};
        }
        resume(){return this.reject?Promise.reject(Error('suspended')):new Promise(resolve=>pending.push(resolve));}
        close(){this.state='closed';return Promise.resolve();}
      }
      window.AudioContext=FakeContext;
      const notices=[];
      const sound=listening(element,message=>notices.push(message));
      const flush=async()=>{pending.shift()();await Promise.resolve();await Promise.resolve();};
      document.getElementById('settings').click();
      const sheet=document.getElementById('soundSheet');
      const click=text=>[...sheet.querySelectorAll('button')].find(b=>b.textContent===text).click();
      click('Presets');
      sheet.querySelector('textarea').value='Preamp: -8 dB';
      click('Review import');
      sound.media();
      const line=created[0];
      const routed=()=>failure?line.source.to===line.target:
        Math.abs(line.source.to.to.gain.value-10**(-24/20))<1e-6;
      const early=routed();
      element.paused=false;
      click('Apply to A');
      const stale=sheet.textContent.includes('Review the import again.');
      sound.pause();
      await flush();
      const cancelled=!line.source.to&&line.target.gain.events[0].level===0;
      element.paused=false;
      sound.lease(6);
      sound.media();
      await flush();
      const events=()=>line.target.gain.events;
      const live=routed(),cutoff=events().at(-1);
      element.volume=0;
      sound.volume();
      const quiet=events()[0]?.level===0;
      element.volume=1;
      element.dispatchEvent(new Event('volumechange'));
      const restored=events()[0]?.level===1;
      sound.pause();
      const silent=!line.source.to&&events()[0]?.level===0;
      element.paused=false;
      sound.media();
      await flush();
      element.dispatchEvent(new Event('playing'));
      const resumed=routed()&&events()[0]?.level===1;
      sound.lease(0);
      const expired=events()[0]?.level===0;
      line.reject=true;
      sound.lease(8);
      sound.media();
      await Promise.resolve();
      const rejected=element.paused&&!line.source.to&&notices.length===1&&sheet.textContent.includes('press Play to retry');
      line.reject=false;
      sound.media();
      element.paused=false;
      await flush();
      const retry=routed()&&events()[0]?.level===1&&!sheet.textContent.includes('press Play to retry');
      line.state='suspended';
      sound.media();
      await flush();
      const suspended=element.paused&&!line.source.to&&notices.length===2;
      sheet.close();
      await new Promise(resolve=>sheet.addEventListener('close',resolve,{once:true}));
      const once=created.length===1&&line.captured===1;

      // Import while the dry media element is already playing. Capture
      // must leave the dry profile intact and bring the open meters online.
      localStorage.removeItem('mpx.sound.v1');
      let meters=0;
      FakeContext.prototype.createChannelSplitter=()=>({connect(){},disconnect(){}});
      FakeContext.prototype.createAnalyser=()=>{
        meters++;
        return {getFloatTimeDomainData(){},getFloatFrequencyData(){},frequencyBinCount:1024};
      };
      const next=Object.assign(new EventTarget(),{paused:false,muted:false,volume:1,pause(){this.paused=true;}});
      const drySound=listening(next);
      document.getElementById('settings').click();
      const dialog=document.getElementById('soundSheet');
      const select=text=>[...dialog.querySelectorAll('button')].find(b=>b.textContent===text).click();
      select('Presets');
      dialog.querySelector('textarea').value='Preamp: -5 dB';
      select('Review import');
      select('Apply to A');
      await flush();
      const first=dialog.textContent.includes('Review the import again.')&&
        !dialog.querySelector('#soundPower').checked&&meters===2;
      select('Review import');
      select('Apply to A');
      const reviewed=dialog.querySelector('#soundPower').checked;
      drySound.pause();
      dialog.close();
      return {once,early,stale,cancelled,live,quiet,restored,rejected,retry,suspended,first,reviewed,
        cutoff:cutoff.level===0&&cutoff.at>1&&cutoff.at<=7,silent,resumed,expired};
    },failure);
    for(const [phase,ok] of Object.entries(result))assert.ok(ok,'Media '+phase+' (failure='+failure+')');
  }finally{await ctx.close();}
}

// Read the existing PCM reference into a pair of independent offline graphs.
// The analyser and clock fixture feed the same excerpt to the real Settings UI.
async function compareProfiles(browser){
  const files=fixtures(),context=await browser.newContext({serviceWorkers:'block'});
  try{
    await attach(context,fixtureBridge(files));
    const page=await context.newPage();
    await page.goto(origin);
    await page.waitForSelector('#tracks .track');
    const checks=await page.evaluate(async bytes=>{
      const {listening}=await import('/sound.js'),{flat}=await import('/profiles.js');
      const {compareLevels,rack}=await import('/dsp.js');
      const rate=44100,frames=rate*3,raw=new DataView(bytes.buffer,bytes.byteOffset,bytes.length);
      const channels=[0,2].map(channel=>Float32Array.from({length:frames},(_,i)=>
        raw.getInt16(4*i+channel,true)/32768));
      const A=flat(),B={...flat(),enabled:true,preamp:-6};
      const match=await compareLevels(channels,rate,A,B);
      // Check trims before a bad value can reach the offline graph.
      if(!Number.isFinite(match?.A))throw Error('Level match A trim is not finite');
      if(Math.abs(match.A+6)>=1e-5)
        throw Error('Level match A trim '+match.A+' dB, expected -6 dB with absolute error < 1e-5 dB');
      if(!Number.isFinite(match.B))throw Error('Level match B trim is not finite');
      if(match.B!==0)throw Error('Level match B trim '+match.B+' dB, expected unchanged (0 dB)');
      const ctx=new OfflineAudioContext(2,frames,rate);
      const graph=rack(ctx,ctx.destination,{...A,enabled:true,matchDb:match.A});
      // Exercise the independent stereo graph with the same source lifetime
      // as the four-channel comparison. Keep the original buffer and clock.
      function startStereo(){
        const input=ctx.createBufferSource();
        input.buffer=ctx.createBuffer(2,frames,rate);
        channels.forEach((plane,i)=>input.buffer.getChannelData(i).set(plane));
        input.connect(graph.input);
        input.start();
      }
      let rendered;
      try{
        startStereo();
        rendered=await ctx.startRendering();
      }finally{graph.close();}
      // Scan in frame order. Report only error magnitude and zero-based location.
      const output=channels.map((_,c)=>rendered.getChannelData(c));
      const gain=10**(-6/20),limit=1e-6;
      const peaks=[0,0],first=[-1,-1];
      let firstChannel=-1,firstIndex=-1;
      for(let i=0;i<frames;i++){
        for(let c=0;c<2;c++){
          const error=Math.abs(output[c][i]-channels[c][i]*gain);
          if(!Number.isFinite(error))
            throw Error('Level match nonfinite sample error at channel '+c+', index '+i);
          if(error>=limit){
            if(first[c]===-1)first[c]=i;
            if(firstIndex===-1){firstChannel=c;firstIndex=i;}
          }
          peaks[c]=Math.max(peaks[c],error);
        }
      }
      const peak=Math.max(...peaks);
      if(peak>=limit)throw Error('Level match peak absolute sample error '+peak+' must be < '+limit+
        ', first mismatch at channel '+firstChannel+', index '+firstIndex+
        ', peaks L/R '+peaks.join('/')+', first indices L/R '+first.join('/'));
      const swap=await compareLevels(channels,rate,A,{...B,mode:'swap'});
      if(!(Math.abs(swap.A+6)<1e-5&&swap.B===0))
        throw Error('Unexpected stereo swap comparison');
      for(const value of [1,-25]){
        const refused=await compareLevels(channels,rate,A,{...B,matchDb:value})
          .then(()=>false,e=>e.message.includes('Invalid comparison trim'));
        if(!refused)throw Error('Invalid gain-only trim accepted');
      }
      // Gain-only comparisons need no offline clock. For an active mixer,
      // corrupt each dry channel separately. Refuse a shifted quantum and a
      // final-frame error even when the wet channels are untouched.
      const original=OfflineAudioContext.prototype.startRendering;
      let renders=0;
      try{
        OfflineAudioContext.prototype.startRendering=async function(){
          renders++;
          const out=await original.call(this);
          for(let c=0;c<2;c++){
            const plane=out.getChannelData(c+2);
            if(plane.some((x,i)=>x!==channels[c][i]))throw Error('Unreliable dry control on channel '+c);
          }
          if(renders===1){
            const left=out.getChannelData(2);
            left.copyWithin(3072+128,3072);
            left.fill(0,3072,3072+128);
          }else out.getChannelData(3)[frames-1]=2;
          return out;
        };
        const reverse=await compareLevels(channels,rate,{...B,preamp:-12,matchDb:-3},B);
        if(renders||reverse.A!==0||Math.abs(reverse.B+9)>=1e-5)
          throw Error('Constant profile gain and trim did not compose');
        for(let i=0;i<2;i++){
          const invalid=await compareLevels(channels,rate,A,{...B,balance:100})
            .then(()=>false,e=>e.message.includes('skipped samples'));
          if(!invalid||renders!==i+1)throw Error('Unverified comparison input on channel '+i);
        }
      }finally{OfflineAudioContext.prototype.startRendering=original;}
      const silent=channels.map(()=>new Float32Array(frames));
      const refused=await compareLevels(silent,rate,A,B).then(()=>false,()=>true);
      const stopped=await compareLevels(channels,rate,A,B,()=>false).then(()=>false,()=>true);
      const rejected=await compareLevels(channels,rate,{...B,preamp:-24},{...B,preamp:12}).then(()=>false,()=>true);
      const db='mpx.sound.v1';
      localStorage.setItem(db,JSON.stringify({slot:'A',A,B,presets:[]}));
      const stored=localStorage.getItem(db),transport=document.getElementById('toggle');
      const session=listening(Object.assign(new EventTarget(),{paused:true}));
      let clock=0,analyser=0;
      const link=()=>({gain:{value:1,setValueAtTime(){},linearRampToValueAtTime(){},cancelScheduledValues(){}},connect(){},disconnect(){}});
      const line=session.route({sampleRate:rate,state:'running',get currentTime(){return clock/rate;},
        createGain:link,createChannelSplitter:link,createAnalyser(){
          const channel=analyser++%2;
          return {frequencyBinCount:1024,getFloatFrequencyData(v){v.fill(-100);},
            getFloatTimeDomainData(v){
              if(v.length===32768){
                const start=Math.max(0,clock-v.length);
                v.set(channels[channel].subarray(start,clock),v.length-clock+start);
              }
            }};
        }},link());
      document.getElementById('settings').click();
      const sheet=document.getElementById('soundSheet');
      [...sheet.querySelectorAll('#soundTabs button')].find(b=>b.textContent==='Compare').click();
      const click=id=>document.getElementById(id).click();
      transport.setAttribute('aria-label','Pause');
      click('soundMeasure');
      line.interrupted();
      await new Promise(resolve=>setTimeout(resolve,130));
      const interrupted=document.getElementById('soundMatch').hidden&&sheet.textContent.includes('interrupted');
      const timer=setInterval(()=>{clock=Math.min(frames,clock+4410);},50);
      click('soundMeasure');
      for(let i=0;i<90&&document.getElementById('soundMeasure').disabled;i++)
        await new Promise(resolve=>setTimeout(resolve,75));
      clearInterval(timer);
      const button=document.getElementById('soundMatch');
      const proposal=!button.hidden&&button.textContent.includes('Match A')&&localStorage.getItem(db)===stored;
      if(proposal)click('soundMatch');
      const applied=sheet.textContent.includes('Trim active')&&sheet.textContent.includes('Matched A');
      click('soundB');
      const switched=sheet.textContent.includes('Matched B');
      click('soundA');
      click('soundPower');
      const cleared=document.getElementById('soundUnmatch').hidden&&!sheet.textContent.includes('Trim active');
      click('soundPower');
      const restored=!sheet.textContent.includes('Trim active')&&!sheet.querySelector('#soundPower').checked;
      line.close();sheet.close();
      return {stopped,refused,rejected,proposal,applied,switched,restored,interrupted,cleared};
    },new Uint8Array(files.pcm.subarray(0,44100*3*4)));
    for(const [name,value] of Object.entries(checks))assert.ok(value,'Level match '+name);
  }finally{await context.close();}
}

module.exports={run:async browser=>{await compareProfiles(browser);await run(browser);await collectionScope(browser);await touchGuide(browser);await iconChoice(browser);await processedJoin(browser);await mediaContinuity(browser,false);await mediaContinuity(browser,true);}};
