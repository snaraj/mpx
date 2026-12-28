// Integration against the real byte-range bridge. Always use the synthetic test DB.
const {chromium}=require('playwright');
const {Bridge,attach,origin,byteRange,childEnv}=require('../tools/client.cjs');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const {performance}=require('node:perf_hooks');
const {execFileSync}=require('node:child_process');
const {createHash}=require('node:crypto');
const {transportRecovery,staleRename,changedDownload,mismatchedCover}=require('./recovery.cjs');
async function exercise() {
  process.env.MPX_ISOLATION_SENTINEL='synthetic';
  const probe=new Bridge([process.execPath,'-e',
    "process.stdin.once('data',()=>console.log(JSON.stringify({isolated: !('MPX_ISOLATION_SENTINEL' in process.env)})))"]);
  try {
    assert.deepEqual(await probe.call({}),{isolated:true});
    assert.equal(probe.child?.stderr ?? null,null);
    assert.equal(childEnv().MPX_ISOLATION_SENTINEL,undefined);
  } finally {probe.close();delete process.env.MPX_ISOLATION_SENTINEL;}
  assert.deepEqual(byteRange('bytes=-20',100),[80,99]);
  assert.deepEqual(byteRange('bytes=30-40',100),[30,40]);
  assert.equal(byteRange('bytes=40-30',100),null);
  const args=process.argv.slice(2);
  const bridge=new Bridge(args.length?args:undefined);
  const second=process.env.MPX_ONE_PIPE==='1'?bridge:new Bridge(args.length?args:undefined);
  const browser=await chromium.launch({env:childEnv(),headless:true,chromiumSandbox:true,args:['--autoplay-policy=no-user-gesture-required','--host-resolver-rules=MAP * ~NOTFOUND']});
  const errors=[];
  let fault=false;
  const ctx=await browser.newContext({viewport:{width:1380,height:920},serviceWorkers:'block'});
  // This suite drives HTMLMediaElement-specific seeking, stall, error and
  // lease behavior. normal-play.cjs drives the same server with Web Audio.
  await ctx.addInitScript(()=>{window.AudioContext=undefined;});
  await attach(ctx,bridge);
  const now=()=>performance.now();
  const metrics={};
  const listen=(page)=>{
    page.on('pageerror',err=>{console.error(err);errors.push(err.message);});
    page.on('console',msg=>{if(msg.type()==='error'&&!bridge.offline&&!fault) console.error(msg.text().slice(0,140));});
    page.on('requestfailed',req=>{
      const url=new URL(req.url());
      const reason=req.failure()?.errorText;
      if(reason!=='net::ERR_ABORTED'&&!bridge.offline)errors.push([url.protocol,url.host,url.pathname.split('/')[1],reason]);
    });
    page.setDefaultTimeout(30_000);
  };
  try{
    await require('./visual.cjs').visual(browser);
    console.log('Cold and warm grid, metadata revalidation, artwork replacement and storage failure passed');
    const p=await ctx.newPage();listen(p);
    let start=now();
    await p.goto(origin);
    await p.waitForSelector('.tile');
    metrics.firstSleeveDOM=now()-start;
    await p.evaluate(()=>Promise.all([...document.images].map(i=>i.decode())));
    await p.waitForFunction(()=>Array.from(document.images).every(img=>img.naturalWidth>0));
    metrics.artLoaded=now()-start;
    const count=await p.locator('.tile').count();
    console.log('releases:',count);
    assert.equal(count,6);
    console.log('art loaded:',await p.locator('.tile img').count());
    if(!process.env.MPX_NO_SCREENSHOTS)await p.screenshot({path:'.local/desktop.png'});
    await p.locator('#list').click();
    assert.equal(await p.locator('#collection .track').count(),8);
    await p.locator('#grid').click();
    await p.locator('#query').fill('light between');
    await p.waitForFunction(()=>document.querySelectorAll('.tile').length===2);
    await p.locator('.tile').nth(1).click();
    await p.waitForFunction(()=>document.querySelector('#album').title.includes('Night'));
    assert.equal(await p.innerText('#year'),'2025');
    assert.equal((await p.innerText('#description')).split('2025').length,2);
    assert.ok(await p.locator('#edition').isHidden());
    assert.ok(await p.locator('#credit > button#artist + span#year').isVisible());
    assert.ok(await p.locator('#play[aria-label="Play"][title="Play"]').isVisible());
    for(const id of ['play','download']){
      const control=p.locator('#'+id);
      assert.equal(await control.innerText(),'');
      const box=await control.boundingBox();
      assert.equal(box.width,box.height);
    }
    const download=p.locator('#download[aria-haspopup="dialog"]');
    assert.equal(await download.getAttribute('title'),'Save offline');
    await download.press('Enter');
    const dialog=p.getByRole('dialog',{name:'Save offline'});
    await dialog.locator('#saveSong:enabled').waitFor();
    assert.ok(await dialog.getByRole('button',{name:'Save album',exact:true}).isEnabled());
    await p.keyboard.press('Escape');
    await dialog.waitFor({state:'hidden'});
    assert.ok(await download.evaluate(b=>b===document.activeElement));
    await p.locator('#query').fill('');
    await p.waitForFunction(()=>document.querySelectorAll('.tile').length>=5);
    await p.locator('#info').click();
    await p.waitForSelector('dialog dd');
    await p.keyboard.press('Escape');
    let unsupported=0;
    const compatibility=async route=>{
      const req=route.request().postDataJSON();
      if(!['state','control'].includes(req.op))return route.fallback();
      if(['seek','position'].includes(req.action))unsupported++;
      const reply=await bridge.call(req);
      if(reply.ok)reply.result.local_seek_only=true;
      await route.fulfill({json:reply});
    };
    await p.route('**/api',compatibility);
    start=now();
    await p.locator('#play').click();
    await p.waitForFunction(()=>document.querySelector('audio').currentTime>0);
    await p.waitForSelector('#play[aria-label="Pause"][title="Pause"]');
    metrics.toTimeProgression=now()-start;
    await p.locator('#seek').evaluate(s=>{
      s.value=100*2/document.querySelector('audio').duration;
      s.dispatchEvent(new Event('input'));
      s.dispatchEvent(new Event('change'));
      document.activeElement.blur();
    });
    await p.waitForFunction(()=>document.querySelector('audio').currentTime>=1.8);
    await p.keyboard.press('ArrowRight');
    assert.ok(await p.evaluate(()=>document.querySelector('audio').currentTime>=6.7));
    assert.equal(unsupported,0);
    // A poll may still be inside the handler. Let it answer before removing the handler.
    await p.unrouteAll({behavior:'wait'});
    console.log('Legacy local slider and arrow seeking passed');
    await p.evaluate(()=>{const a=document.getElementById('audio');a.currentTime=a.duration*0.7;});
    await p.waitForFunction(()=>{const a=document.getElementById('audio');return a.currentTime>a.duration*0.705&&!a.seeking&&a.readyState>=2;});
    const other=await browser.newContext({serviceWorkers:'block'});
    await other.addInitScript(()=>{window.AudioContext=undefined;});
    await attach(other,second);
    const q=await other.newPage();listen(q);
    await q.goto(origin+'/?controller');
    await q.waitForSelector('.tile');
    await q.waitForFunction(()=>document.querySelector('#toggle').getAttribute('aria-label')==='Pause');
    start=now();
    await q.locator('#play').click();
    await p.waitForFunction(()=>document.querySelector('audio').paused);
    assert.ok(await q.evaluate(()=>document.querySelector('audio').paused));
    metrics.remotePause=now()-start;
    await q.locator('#toggle').click();
    await p.waitForFunction(()=>!document.querySelector('audio').paused);
    await q.locator('#tracks .track:last-child button:last-child').click();
    await q.waitForFunction(()=>document.querySelector('#notice').textContent.includes('Added'));
    await q.locator('#next').click();
    await p.waitForFunction(()=>document.querySelector('#song').textContent==='Low Sun Choir' && document.querySelector('audio').currentTime>0);
    console.log('remote pause, resume, queue and next passed');
    fault=true;
    await transportRecovery(p,q,bridge,second);
    fault=false;
    await other.close();if(second!==bridge)second.close();
    await p.locator('#toggle').click();
    await p.waitForFunction(()=>document.querySelector('audio').paused);
    // Interrupt a range read before the local commit. No partial track should appear.
    const originalCall=bridge.call.bind(bridge);
    fault=true;
    bridge.call=request=>{
      if(request.op==='read'&&request.offset===524288)throw Error('test interruption');
      return originalCall(request);
    };
    await p.locator('#download').click();
    await p.click('#saveSong');
    await p.waitForFunction(()=>document.getElementById('notice').textContent.includes('Source unavailable'));
    assert.equal(await p.evaluate(async()=>(await (await import('/local.js')).savedItems()).length),0);
    bridge.call=originalCall;fault=false;
    console.log('interrupted download left no partial track');
    await mismatchedCover(p,bridge);
    start=now();
    await p.locator('#download').click();
    await p.click('#saveSong');
    await p.waitForSelector('#download:enabled[aria-label^="Song saved"]');
    metrics.download=now()-start;
    await changedDownload(p,bridge);
    bridge.offline=true;
    bridge.art.clear();
    bridge.artBytes=0;
    await p.reload();
    await p.waitForSelector('.tile');
    await p.waitForFunction(()=>document.querySelector('.tile img')?.naturalWidth>0);
    const stale=await ctx.newPage();listen(stale);
    await stale.goto(origin);
    await stale.waitForSelector('.tile');
    await stale.locator('#download[aria-label="Edit copy"][title="Edit copy"]').click();
    await stale.locator('dialog input').fill('Stale edit');
    await p.locator('#download').click();
    await p.locator('dialog input').fill('Changed offline');
    await p.locator('dialog button.action').click();
    await p.waitForFunction(()=>document.querySelector('#tracks').textContent.includes('Changed offline'));
    await staleRename(stale);
    await stale.close();
    await p.reload();
    await p.waitForFunction(()=>document.querySelector('#tracks').textContent.includes('Changed offline'));
    await p.locator('#play').click();
    await p.waitForFunction(()=>document.querySelector('audio').currentTime>0.1);
    const edited=await p.evaluate(async()=>{
      const loc=await import('/local.js'); const b=await loc.localAudio((await loc.savedItems())[0].id);
      return await new Promise(resolve=>{
        const reader=new FileReader();reader.onload=()=>resolve(reader.result.split(',')[1]);reader.readAsDataURL(b);
      });
    });
    const audio=Buffer.from(edited,'base64');
    // Calibrate float normalization independently, using every signed 16-bit value.
    const ramp=Buffer.alloc(65536*2);
    for(let i=0;i<65536;i++) ramp.writeInt16LE(i-32768,2*i);
    const ref=execFileSync('ffmpeg',['-v','error','-f','s16le','-ar','44100','-ac','2','-i','pipe:0','-f','flac','pipe:1'],{input:ramp});
    const decoded=await p.evaluate(async(encodedRamp)=>{
      const loc=await import('/local.js');
      const [item]=await loc.savedItems();
      const blob=await loc.localAudio(item.id);
      const context=new OfflineAudioContext(item.audio.channels,1,item.audio.sample_rate);
      const calibration=await context.decodeAudioData(Uint8Array.fromBase64(encodedRamp).buffer);
      const left=calibration.getChannelData(0), right=calibration.getChannelData(1);
      const toInt16=value=>Math.round(value*(value<0?32768:32767));
      if(left.length!==32768||right.length!==32768)throw Error('Incorrect calibration length');
      for(let i=0;i<32768;i++){
        if(toInt16(left[i])!==2*i-32768||toInt16(right[i])!==2*i-32767)throw Error('Incorrect calibration sample');
      }
      const buffer=await context.decodeAudioData(await blob.arrayBuffer());
      const samples=new DataView(new ArrayBuffer(buffer.length*buffer.numberOfChannels*2));
      for(let channel=0;channel<buffer.numberOfChannels;channel++){
        const values=buffer.getChannelData(channel);
        for(let i=0;i<buffer.length;i++){
          samples.setInt16((i*buffer.numberOfChannels+channel)*2,toInt16(values[i]),true);
        }
      }
      const hash=await crypto.subtle.digest('SHA-256',samples.buffer);
      return {frames:buffer.length,sha:Array.from(new Uint8Array(hash),n=>n.toString(16).padStart(2,'0')).join('')};
    },ref.toString('base64'));
    const tags=JSON.parse(execFileSync('ffprobe',['-v','error','-of','json','-show_entries','format_tags=title','-count_packets','pipe:0'],{input:audio})).format.tags;
    assert.equal(tags.TITLE||tags.title,'Changed offline');
    const pcm=data=>createHash('sha256').update(execFileSync('ffmpeg',['-v','error','-i','pipe:0','-map','0:a:0','-f','s16le','pipe:1'],{input:data,maxBuffer:10000000})).digest('hex');
    const source=fs.readFileSync('.local/demo/WFT-001 - Iona Lume - Soft Meridian (Day Edition)/01 - Light Between Islands.flac');
    assert.equal(pcm(audio),pcm(source));
    assert.equal(decoded.sha,pcm(source));
    console.log('Web Audio offline decoded frames matching original:',decoded.frames);
    console.log('offline FLAC title, audio stream, reload and FFmpeg decoded PCM passed');
    await p.locator('#toggle').click();
    bridge.offline=false;
    if(process.env.MPX_TRACE) {
      p.on('request',r=>{if(r.url().endsWith('/api'))console.log('sent',JSON.parse(r.postData()).op);});
      p.on('response',r=>{if(r.url().endsWith('/api'))console.log('response',r.status());});
      console.log('transport',Boolean(bridge.child),'previous pending',bridge.requests.length);
    }
    await p.locator('#connection').click();
    await p.waitForFunction(()=>document.querySelector('#tracks').textContent.includes('Light Between Islands'));
    assert.ok(!(await p.locator('#tracks').innerText()).includes('Changed offline'));
    // A stale tab can retry the very same download after another tab edited
    // it. IndexedDB must abort the entire transaction, including cover writes.
    assert.deepEqual(await p.evaluate(async()=>{
      const loc=await import('/local.js');
      const [entry]=await loc.savedItems();
      const bytes=async()=>Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',
        await (await loc.localAudio(entry.id)).arrayBuffer()))).join(',');
      const before=await bytes();
      let rejected=false;
      try {
        await loc.save({...entry,id:entry.sourceId,title:entry.originalTitle},()=>{});
      } catch(e) { rejected=e.name==='ConstraintError'; }
      const copies=await loc.savedItems();
      return [rejected,copies.length,copies[0].title,before===await bytes()];
    }),[true,1,'Changed offline',true]);
    console.log('same-version retry preserves offline title and bytes');
    await p.locator('#saved').click();
    await p.waitForFunction(()=>document.querySelector('#tracks').textContent.includes('Changed offline'));
    await p.locator('#library').click();
    await p.waitForFunction(()=>document.querySelectorAll('.tile').length>=5);
    await p.setViewportSize({width:390,height:844});
    await p.waitForFunction(()=>document.getElementById('notice').hidden);
    await p.evaluate(()=>Promise.all([...document.images].map(i=>{i.loading='eager';return i.decode();})));
    if(!process.env.MPX_NO_SCREENSHOTS)await p.screenshot({path:'.local/mobile.png'});
    assert.ok(await p.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    // Simulate a new source version at the first path using the second fixture's
    // bytes. Both versions go through production digest checks and IDB commits.
    const call=bridge.call.bind(bridge);
    const [firstTrack,replacement]=(await call({op:'search'})).result.items;
    bridge.call=async req=>{
      const useNew=req.track===firstTrack.id&&['detail','read'].includes(req.op);
      const reply=await call(useNew?{...req,track:replacement.id}:req);
      if(!reply.ok)return reply;
      if(req.op==='search')reply.result.items[0]={...replacement,id:firstTrack.id};
      if(useNew&&req.op==='detail')reply.result.id=firstTrack.id;
      return reply;
    };
    await p.locator('#library').click();
    await p.waitForSelector('#download[aria-label="Save new version"]');
    await p.locator('#download').click();
    await p.click('#saveSong');
    await p.waitForSelector('#download:enabled[aria-label^="Song saved"]');
    const copies=await p.evaluate(async()=>{
      const loc=await import('/local.js');
      return Promise.all((await loc.savedItems()).map(async item=>[item.title,(await loc.localAudio(item.id)).size]));
    });
    assert.equal(copies.length,2);
    assert.ok(copies.some(([title])=>title==='Changed offline'));
    assert.ok(copies.some(([title,size])=>title===replacement.title&&size===replacement.size));
    console.log('replacement download preserved the original edited copy');
    assert.deepEqual(errors,[]);
    console.log('reconnect, server title isolation, mobile viewport passed');
    console.log('single-run ms:',Object.fromEntries(Object.entries(metrics).map(([k,v])=>[k,Math.round(v)])));
  }catch(err) {
    const first=ctx.pages()[0];
    if(first) {
      console.error(await first.evaluate(()=>({notice:document.querySelector('#notice')?.textContent,player:document.querySelector('audio')?.error?.message,net:document.querySelector('#connection')?.innerText})).catch(()=>'(page closed)'));
    }
    throw err;
  }finally{bridge.close();second.close();await browser.close();}
}
exercise().catch(e=>{console.error(e);process.exitCode=1;});
