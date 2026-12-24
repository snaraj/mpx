// The real UI and IndexedDB, two existing fixtures, an in-process bridge and
// a silent OfflineAudioContext. No listening socket or physical audio output.
'use strict';
const assert=require('node:assert/strict');
const {createHash}=require('node:crypto');
const {attach,origin,childEnv}=require('../tools/client.cjs');
const {fixtures}=require('./gapless.cjs');
const {chromium}=require('playwright');

async function run(){
  const {files,tracks,pcm}=fixtures();
  const rows=tracks.map((t,i)=>({...t,seq:i+1,release:'1'.repeat(32),title:'Test '+i,
    album:'Album',artist:'Test',album_artist:'Test',edition:'',year:'',disc_no:1,track_no:i+1,
    version:'2'.repeat(64),cover:null,sha256:createHash('sha256').update(files[i]).digest('hex')}));
  const room={playing:false,owner:null,rev:0,track:null,occurrence:0,queue:[rows[1].id,rows[0].id,rows[1].id]};
  let fetched=0,unexpected=0;
  const ok=result=>({ok:true,result});
  const bridge={async call(r){
    if(r.op==='state')return ok(room);
    if(r.op==='search')return ok({items:rows,next:null});
    const i=rows.findIndex(t=>t.id===r.track);
    if(i>=0&&r.op==='detail')return ok(rows[i]);
    if(i>=0&&r.op==='read'&&r.sha256===rows[i].sha256){
      const chunk=files[i].subarray(r.offset,r.offset+r.count);
      fetched+=chunk.length;
      return ok({...rows[i],data:chunk.toString('base64')});
    }
    unexpected++;
    throw Error('Unexpected request');
  }};
  const browser=await chromium.launch({headless:true,chromiumSandbox:true,env:childEnv(),
    args:['--mute-audio','--disable-background-networking','--host-resolver-rules=MAP * ~NOTFOUND']});
  try{
    const context=await browser.newContext({serviceWorkers:'block'});
    await attach(context,bridge);
    const page=await context.newPage();
    const errors=[];
    page.on('pageerror',e=>errors.push(e.name));
    await page.addInitScript(()=>{
      window.AudioContext=class {
        constructor({sampleRate}){
          window.graph=this;
          this.ctx=new OfflineAudioContext(2,4*sampleRate,sampleRate);
          this.destination=this.ctx.destination;
          this.sampleRate=sampleRate;
          this.currentTime=0;
          this.nodes=[];
        }
        createGain(){return this.ctx.createGain();}
        createBuffer(...args){return this.ctx.createBuffer(...args);}
        createBufferSource(){
          const source=this.ctx.createBufferSource(),start=source.start.bind(source);
          source.start=(at,offset)=>{start(at,offset);this.nodes.push({at,count:source.buffer.length});};
          return source;
        }
        async resume(){this.state='running';}
        async close(){this.state='closed';}
      };
    });
    await page.goto(origin);
    await page.waitForSelector('#tracks .track');
    async function begin(){
      await page.click('#gapless');
      await page.selectOption('#gaplessSource','queue');
      await page.click('#gaplessSave');
      await page.waitForFunction(()=>window.graph?.state==='running'&&graph.nodes.length>0);
      assert.equal(await page.textContent('#song'),rows[1].title);
    }
    await begin();
    await page.evaluate(async()=>{
      const local=await import('/local.js');
      const until=performance.now()+10000;
      while((await local.savedItems()).length!==2){
        if(performance.now()>until)throw Error('Missing saved copy');
        await new Promise(resolve=>setTimeout(resolve,25));
      }
    });
    await page.click('#next');
    assert.equal(await page.textContent('#song'),rows[0].title);
    await page.click('#next');
    assert.equal(await page.textContent('#song'),rows[1].title);
    await page.click('#gapless');
    assert.equal(fetched,files[0].length+files[1].length);
    await page.reload();
    await page.waitForSelector('#tracks .track');
    await begin();
    // Last 5% of track 2 followed by the first two seconds of track 1.
    const tail=Math.round(rows[1].audio.duration*44100);
    const count=tail-Math.round(tail*0.95);
    const reference=Buffer.concat([pcm.subarray(-4*count),pcm.subarray(0,4*88200)]);
    const rendered=await page.evaluate(async ref=>{
      const seek=document.getElementById('seek');
      graph.nodes.length=0;
      seek.value='95';
      seek.dispatchEvent(new Event('input'));
      const until=performance.now()+4000;
      while(graph.nodes.reduce((n,v)=>n+v.count,0)<ref.length/4){
        if(performance.now()>until)throw Error('Missing scheduled samples');
        await new Promise(resolve=>setTimeout(resolve,10));
      }
      const start=Math.round(graph.nodes[0].at*44100);
      const output=await graph.ctx.startRendering(),expected=new DataView(ref.buffer);
      for(let c=0;c<2;c++){
        const samples=output.getChannelData(c);
        for(let i=0;i<ref.length/4;i++){
          // Times are in floating-point seconds. At some block boundaries
          // the mixer interpolates at sub-sample offsets (~1e-11 of an LSB).
          // Require exact PCM16 values plus a strict bound before rounding.
          const value=samples[i+start]*32768,integer=expected.getInt16(4*i+2*c,true);
          if(Math.round(value)!==integer||Math.abs(value-integer)>1e-4)
            throw Error('Discontinuous output at frame '+i);
        }
      }
      return ref.length/4;
    },new Uint8Array(reference));
    assert.equal(rendered,count+88200);
    assert.equal(fetched,files[0].length+files[1].length);
    assert.equal(unexpected,0);
    assert.deepEqual(errors,[]);
    room.rev++;
    await page.waitForFunction(()=>graph.state==='closed');
    console.log('Queue UI, saved replay, duplicate skips, handoff and',rendered,'matching PCM16 stereo frames spanning a join passed');
    await context.close();
  }finally{await browser.close();}
}
run().catch(e=>{console.error(e.name,String(e.message).slice(0,180));process.exitCode=1;});
