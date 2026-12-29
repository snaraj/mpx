'use strict';
// Exercise the shipped local document. A ready, unpaused element and a
// fulfilled play() are insufficient evidence that WebKit's clock advanced.
const assert=require('node:assert/strict');
const path=require('node:path');
const fs=require('node:fs');
const os=require('node:os');
const {pathToFileURL}=require('node:url');
const {childEnv}=require('../tools/client.cjs');
const {chromium,webkit}=require('playwright');
const html=pathToFileURL(process.argv[2]||path.join(__dirname,'../.local/MPX Portable.html')).href;

function silence(n,title){
  const size=22050*2*30,b=Buffer.alloc(44+size);
  b.write('RIFF');b.writeUInt32LE(size+36,4);b.write('WAVEfmt ',8);b.writeUInt32LE(16,16);
  b.writeUInt16LE(1,20);b.writeUInt16LE(1,22);b.writeUInt32LE(22050,24);
  b.writeUInt32LE(44100,28);b.writeUInt16LE(2,32);b.writeUInt16LE(16,34);
  b.write('data',36);b.writeUInt32LE(size,40);
  return {name:'0'+n+' - Fixture - '+title+'.wav',mimeType:'audio/wav',buffer:b};
}

async function open(page){
  await page.goto(html);
  const [picker]=await Promise.all([page.waitForEvent('filechooser'),page.click('#openFiles')]);
  await picker.setFiles([silence(1,'First'),silence(2,'Second')]);
  await page.waitForFunction(()=>!document.querySelector('#openFiles').disabled&&
    !document.querySelector('#play').disabled);
}

async function clock(page){
  await page.click('#play');
  await page.waitForFunction(()=>document.querySelector('audio').currentTime>.08);
  await page.evaluate(()=>{document.querySelector('audio').currentTime=12;});
  // Let the seek settle before pausing so the start is a running cursor.
  await page.waitForFunction(()=>document.querySelector('audio').currentTime>12.65);
  const result=await page.evaluate(async()=>{
    const audio=document.querySelector('audio'),button=document.querySelector('#toggle');
    const wait=ms=>new Promise(resolve=>setTimeout(resolve,ms));
    const start=audio.currentTime,src=audio.src;
    let intent=true;
    for(let i=0;i<1000;i++){
      const pause=i%2===0;
      button.click();
      if(pause&&!audio.paused)throw Error('Late Pause at '+i);
      if(button.getAttribute('aria-label')!==(pause?'Play':'Pause'))intent=false;
      if(i%20===19)await wait(8);
    }
    const times=[];
    for(const delay of [0,220,530,500,500]){
      if(delay)await wait(delay);
      if(audio.error||audio.src!==src||document.querySelector('#song').textContent!=='First')
        throw Error('Source changed or failed');
      times.push(Math.round(audio.currentTime*1000));
    }
    return {start:Math.round(start*1000),times,intent,playing:!audio.paused&&audio.readyState>=2};
  });
  console.log('1,000 native toggles, clock in ms',result);
  const {start,times:[,,a,b,c],intent,playing}=result;
  assert.ok(playing&&a>start+200&&b>a+200&&c>b+200,'Native clock did not resume and keep advancing');
  assert.ok(intent,'Toggle did not follow the latest command');
  await page.click('#toggle');
  assert.ok(await page.evaluate(()=>document.querySelector('audio').paused));
}

// Drive the same buttons with controlled completions. Retain cancelled timer
// callbacks to model one already queued when the next command arrived.
async function interruptions(page){
  await open(page);
  await page.evaluate(async()=>{
    function expect(ok,why){if(!ok)throw Error(why);}
    const audio=document.querySelector('audio'),toggle=()=>document.querySelector('#toggle').click();
    const session={actions:{},setActionHandler(k,fn){this.actions[k]=fn;},setPositionState(){}};
    Object.defineProperty(navigator,'mediaSession',{value:session});
    window.MediaMetadata=class{constructor(data){Object.assign(this,data);}};
    localStorage.setItem('mpx.controls.v1','1');
    dispatchEvent(new Event('mpxcontrolschange'));
    let paused=true,now=1000;
    const calls=[],timers=[];
    Object.defineProperty(performance,'now',{configurable:true,value:()=>now});
    Object.defineProperties(audio,{
      paused:{get:()=>paused},duration:{value:30},currentTime:{value:12,writable:true},
      pause:{value:()=>{paused=true;}},
      play:{value:()=>{
        paused=false;
        return new Promise((resolve,reject)=>calls.push({resolve,reject}));
      }}
    });
    const schedule=window.setTimeout,cancel=window.clearTimeout;
    window.setTimeout=(fn,ms,...args)=>{
      if(!(ms>0&&ms<=100))return schedule(fn,ms,...args);
      const ticket={fn};
      timers.push(ticket);
      return ticket;
    };
    window.clearTimeout=id=>{if(timers.includes(id))id.cancelled=true;else cancel(id);};
    function pending(){
      const count=calls.length,queued=timers.length;
      toggle();
      expect(paused,'Pause was deferred');
      toggle();
      expect(paused&&calls.length===count&&timers.length===queued+1,'Resume was not coalesced');
      const ticket=timers.at(-1);
      return ()=>{
        const before=calls.length;
        expect(ticket.cancelled,'Timer still armed');
        ticket.fn();
        expect(calls.length===before,'Stale timer started playback');
      };
    }
    toggle();
    expect(calls.length===1&&!paused,'First play lost its gesture');
    pending();
    timers.at(-1).fn();
    calls[0].resolve();
    await Promise.resolve();
    expect(!session.metadata,'Superseded promise published metadata');
    pending();
    timers.at(-1).fn();
    calls[2].resolve();
    await Promise.resolve();
    calls[1].reject({name:'NotAllowedError'});
    await Promise.resolve();
    expect(session.metadata?.title==='First'&&session.playbackState==='playing'&&
      document.querySelector('#notice').hidden,'Stale rejection reset a newer play');

    dispatchEvent(new Event('pagehide'));
    dispatchEvent(new Event('pageshow'));
    expect(!paused,'Page departure interrupted settled playback');
    pending();
    timers.at(-1).fn();
    expect(!paused,'Queued resume never began');
    dispatchEvent(new Event('pagehide'));
    const stopped=paused;
    calls.at(-1).reject({name:'NotAllowedError'});
    await Promise.resolve();
    dispatchEvent(new Event('pageshow'));
    expect(stopped&&paused,'Unsettled resume survived page departure');
    expect(document.querySelector('#notice').hidden,'Late departure error was shown');
    now+=500;
    toggle();
    let late=pending();
    session.actions.play();
    expect(!timers.at(-1).cancelled&&paused&&session.playbackState==='paused','Repeated Play changed intent');
    session.actions.stop();
    late();
    expect(paused&&audio.currentTime===0,'Stop did not rewind');
    now+=500;
    toggle();
    expect(!paused,'Ordinary resume was deferred');
    pending();
    timers.at(-1).fn();
    paused=true;
    calls.at(-1).reject({name:'NotAllowedError'});
    await Promise.resolve();
    expect(document.querySelector('#notice').textContent==='Press Play to begin.','Missing retry prompt');
    toggle();
    expect(!paused,'Retry lost its gesture');
    const retry=calls.at(-1);
    dispatchEvent(new Event('pagehide'));
    dispatchEvent(new Event('pageshow'));
    expect(paused,'Unsettled first play survived page departure');
    now+=500;
    toggle();
    retry.resolve();
    await Promise.resolve();
    expect(!session.metadata&&!paused,'Departed play published metadata for a newer request');
    late=pending();
    toggle();
    late();
    expect(paused,'Last Pause lost');
    toggle();
    timers.at(-1).fn();
    late=pending();
    dispatchEvent(new Event('pagehide'));
    dispatchEvent(new Event('pageshow'));
    late();
    expect(paused,'Resume survived page departure');
    now+=500;
    toggle();
    late=pending();
    const old=audio.src;
    document.querySelector('#next').click();
    late();
    expect(audio.src!==old&&!paused&&document.querySelector('#song').textContent==='Second','Skip lost');
    window.checkUnloaded=pending();
    window.setTimeout=schedule;
    delete performance.now;
  });
  const [picker]=await Promise.all([page.waitForEvent('filechooser'),page.click('#openFiles')]);
  await picker.setFiles([silence(3,'Replacement')]);
  await page.waitForFunction(()=>!document.querySelector('audio').hasAttribute('src'));
  await page.evaluate(()=>window.checkUnloaded());
  console.log('Gesture, stale promises, Stop, Pause, page departure, skip and unload passed');
}

// Real picker files in a fresh browser. Simulate a drive disappearing
// during a replacement, then retry the same folder explicitly.
async function folderPlayer(page){
  const tmp=fs.mkdtempSync(path.join(os.tmpdir(),'MPX & 音-'));
  const files=[silence(1,'First'),silence(2,'Second')];
  try{
    for(const {name,buffer} of files)fs.writeFileSync(path.join(tmp,name),buffer);
    const ready=()=>page.waitForFunction(()=>!document.getElementById('openFolder').disabled);
    const choose=async action=>{
      const [picker]=await Promise.all([page.waitForEvent('filechooser'),action()]);
      await picker.setFiles(tmp);
      await ready();
    };
    await page.goto(html);
    await ready();
    assert.ok(await page.isVisible('#openFolder'));
    await choose(()=>page.click('#openFolder'));
    assert.equal(await page.textContent('#status'),'1 release · 2 tracks');
    await page.click('#play');
    await page.waitForFunction(()=>document.querySelector('audio').currentTime>.08);
    for(let i=0;i<2;i++)await page.click('[aria-label="Queue Second"]');
    await page.click('#next');
    await page.waitForFunction(()=>document.querySelector('#song').textContent==='Second'&&
      document.querySelector('audio').currentTime>.08);
    await page.click('#toggle');
    const src=await page.getAttribute('audio','src');
    assert.ok(src);
    for(const failure of ['missing','short']){
      await page.evaluate(failure=>{
        const read=Blob.prototype.arrayBuffer;
        Blob.prototype.arrayBuffer=async function(){
          Blob.prototype.arrayBuffer=read;
          if(failure==='missing')throw new DOMException('Disconnected','NotReadableError');
          return new ArrayBuffer(1);
        };
      },failure);
      await choose(()=>page.click('#openFolder'));
      assert.equal(await page.textContent('#count'),'1','Interrupted selection replaced the queue');
      assert.equal(await page.getAttribute('audio','src'),src);
      assert.match(await page.textContent('#notice'),/Reconnect/);
    }
    await choose(()=>page.click('#openFolder'));
    assert.equal(await page.textContent('#count'),'');
    assert.equal(await page.textContent('#song'),'First');
    assert.equal(await page.getAttribute('audio','src'),null);
    await page.reload();
    await ready();
    assert.ok(await page.isVisible('#welcome'));
    assert.equal(await page.evaluate(()=>document.activeElement.id),'openFolder');
    await choose(()=>page.keyboard.press('Enter'));
    assert.equal(await page.textContent('#status'),'1 release · 2 tracks');
    for(const {name,buffer} of files)assert.deepEqual(fs.readFileSync(path.join(tmp,name)),buffer);
    console.log('Offline folder, skip, repeats, interrupted reads, retry and session reopen passed');
  }finally{
    await page.close();
    fs.rmSync(tmp,{recursive:true,force:true});
  }
}

async function check(browserType){
  console.log(browserType.name());
  const browser=await browserType.launch({headless:true,env:childEnv(),...(browserType===chromium?{
    chromiumSandbox:true,args:['--mute-audio','--disable-background-networking','--disable-sync',
      '--no-first-run','--host-resolver-rules=MAP * ~NOTFOUND']}: {})});
  try{
    const ctx=await browser.newContext({offline:true,acceptDownloads:false,serviceWorkers:'block'});
    ctx.setDefaultTimeout(8000);
    const errors=[];
    ctx.on('page',p=>p.on('pageerror',e=>errors.push(e.message)));
    await ctx.route('**/*',r=>{
      const url=r.request().url();
      if(url===html||url.startsWith('blob:'))return r.continue();
      errors.push('External request');
      return r.abort();
    });
    const preview=await browser.newPage({javaScriptEnabled:false,offline:true,serviceWorkers:'block'});
    await preview.route('**/*',r=>r.request().url()===html?r.continue():r.abort());
    await preview.goto(html);
    assert.ok(await preview.isVisible('#startup'));
    for(const selector of ['#settings','#pickers','.dropHint'])assert.ok(await preview.isHidden(selector));
    await preview.close();
    await folderPlayer(await ctx.newPage());
    const page=await ctx.newPage();
    await open(page);
    await clock(page);
    await page.close();
    await interruptions(await ctx.newPage());
    assert.deepEqual(errors,[]);
  }finally{await browser.close();}
}

(async()=>{
  if(process.platform==='darwin')await check(webkit);
  await check(chromium);
})().catch(error=>{console.error(error);process.exitCode=1;});
