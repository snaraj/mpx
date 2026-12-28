// Developer-only. The two existing licensed synthetic tracks are read as-is.
// No listener, media generation or audible destination. Isolation checks use
// only disposable, non-audio test files.
'use strict';
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const {execFileSync}=require('node:child_process');
const {setTimeout:delay}=require('node:timers/promises');
const {attach,origin}=require('../tools/client.cjs');
const root=path.resolve(__dirname,'..');
const source=fs.readFileSync(path.join(root,'web/gapless.js'),'utf8');
const release='WFT-001 - Iona Lume - Soft Meridian (Day Edition)';
const names=['01 - Light Between Islands.flac','02 - Low Sun Choir.flac'];
const limit=16<<20;
// Reuse stress.py's component-by-component directory walk and bounded,
// single-link, stable descriptor reads. Stage both files before releasing
// either to the decoder. No consumer ever reopens a checked fixture path.
const stage=String.raw`
import runpy, sys
from pathlib import Path
reader = runpy.run_path(sys.argv[1])
with reader["directory"](Path(sys.argv[2])) as folder:
    pair = [reader["fixture_bytes"](folder, name, int(sys.argv[3])) for name in sys.argv[4:]]
for data in pair:
    sys.stdout.buffer.write(len(data).to_bytes(4, "big"))
    sys.stdout.buffer.write(data)
`;
function stagedFiles(project){
  const folder=path.join(project,'.local','demo',release);
  let data;
  try{
    data=execFileSync('python3',['-IB','-c',stage,path.join(__dirname,'stress.py'),folder,String(limit),...names],
      {env:{PATH:process.env.PATH},stdio:['ignore','pipe','ignore'],timeout:10000,maxBuffer:2*(limit+4)});
  }catch{throw Error('Unsafe or unavailable gapless fixture');}
  let pos=0;
  const files=names.map(()=>{
    if(pos+4>data.length)throw Error('Incomplete fixture staging');
    const length=data.readUInt32BE(pos);
    pos+=4;
    if(!length||length>limit||pos+length>data.length)throw Error('Invalid fixture size');
    const file=data.subarray(pos,pos+length);
    pos+=length;
    return file;
  });
  if(pos!==data.length)throw Error('Unexpected fixture data');
  return files;
}
function fixtures(){
  const files=stagedFiles(root);
  for(const file of files){
    if(file.length<=42||file.readUInt32BE(0)!==0x664c6143)throw Error('Invalid FLAC fixture');
  }
  const tracks=files.map((file,i)=>({
    id:(i+1).toString().padStart(32,'0'),size:file.length,mime:'audio/flac',
    audio:{sample_rate:44100,bits:16,channels:2,duration:file.readUInt32BE(22)/44100}
  }));
  const pcm=Buffer.concat(files.map(input=>execFileSync('ffmpeg',
    ['-v','error','-protocol_whitelist','pipe','-f','flac','-i','pipe:0','-map','0:a:0','-f','s16le','pipe:1'],
    {input,env:{PATH:process.env.PATH},stdio:['pipe','pipe','ignore'],timeout:10000,maxBuffer:16<<20})));
  return {files,tracks,pcm};
}
function compare(buffer,bytes){
  const ref=new DataView(bytes.buffer,bytes.byteOffset,bytes.length);
  if(buffer.length*4!==ref.byteLength)throw Error('Wrong PCM length');
  for(let c=0;c<2;c++){
    const plane=buffer.getChannelData(c);
    for(let i=0;i<buffer.length;i++)
      if(plane[i]*32768!==ref.getInt16(4*i+2*c,true))throw Error('PCM mismatch at frame '+i);
  }
  return buffer.length;
}

// After two half-second blocks the nearest time is just early for all
// four rates. Place distinct PCM24 markers on both sides of that boundary.
async function linkedMarkers(rolling){
  for(const rate of [44100,48000,96000,192000]){
    const first=Math.ceil(.025*rate),frames=rate+33;
    const ctx=new OfflineAudioContext(2,first+frames+128,rate);
    const reference=[0,1].map(()=>new Float32Array(ctx.length));
    async function* blocks(){
      let pos=first;
      for(const n of [rate/2,rate/2,33]){
        const planes=reference.map((target,c)=>{
          const data=new Float32Array(n);
          data.set([1/8388608,-1,0,1-1/8388608],0);
          data[n-1]=-1/8388608;
          if(c)data.reverse();
          target.set(data,pos);
          return data;
        });
        pos+=n;
        yield {planes,frames:n};
      }
    }
    const layout={rate,frames,channels:2,entries:[{first:0,count:frames}]};
    await new Promise((scheduled,failed)=>{
      rolling(ctx,layout,ctx.destination,()=>{},blocks,failed,()=>{},{scheduled}).play();
    });
    const output=await ctx.startRendering();
    for(let c=0;c<2;c++){
      const samples=output.getChannelData(c);
      const index=samples.findIndex((value,i)=>value!==reference[c][i]);
      if(index!==-1)throw Error('PCM24 mismatch at '+rate+' Hz, channel '+c+', frame '+index);
    }
  }
}

// Run the actual rolling clock on a reused page. A complete queue and an
// accurate end event do not prove the samples arrived at the right frames.
async function offlineContinuity(rolling){
  const rate=192000,start=4800,half=rate/2;
  function compare(output,expected){
    for(let c=0;c<2;c++){
      const data=output.getChannelData(c);
      const i=data.findIndex((value,i)=>value!==expected[c][i]);
      if(i!==-1)return [c,i];
    }
  }
  async function trial(kind,delay=0){
    const long=kind==='refill',frames=(long?15:2)*half+33;
    const ctx=new OfflineAudioContext(2,start+frames+4096,rate);
    let attached=false;
    if(long){
      // The real gap is intermittent. Also fail deterministically if the
      // PCM source is made responsible for completion again.
      const create=ctx.createBufferSource.bind(ctx);
      ctx.createBufferSource=()=>{
        const source=create(),begin=source.start;
        source.start=function(...args){
          attached||=this.onended!==null;
          return begin.apply(this,args);
        };
        return source;
      };
    }
    const expected=[0,1].map(()=>new Float32Array(ctx.length));
    const layout={rate,frames,channels:2,entries:[{first:0,count:frames}]};
    const budget={queued:0};
    let ready,failed,ends=0,credit=0,tail,stalls=0,reason,primed;
    const admission=new Promise((resolve,reject)=>{ready=resolve;failed=reject;});
    async function* blocks(){
      for(let pos=0;pos<frames;pos+=half){
        const count=Math.min(half,frames-pos);
        const planes=expected.map((target,c)=>{
          const plane=new Float32Array(count);
          if(kind==='sparse'){
            plane.set([1/8388608,-1,0,1-1/8388608]);
            plane[count-1]=-1/8388608;
            if(c)plane.reverse();
          }else{
            for(let i=0;i<count;i++)plane[i]=(c?-1:1)*(1+((pos+i)*71+c*173)%524287)/1048576;
          }
          target.set(plane,start+pos);
          return plane;
        });
        if(pos===12*half){
          primed=budget.queued;
          ready();
        }
        if(pos===13*half)await new Promise(resolve=>setTimeout(resolve,30));
        yield {frames:count,planes};
      }
    }
    const link={budget,drain,scheduled:t=>{tail=Math.round(t*rate);ready();}};
    const clock=rolling(ctx,layout,ctx.destination,()=>ends++,blocks,
      e=>{reason=e;failed(e);},v=>{if(v)stalls++;},link);
    function drain(){clock.rendered(ctx.currentTime,(_,d)=>credit+=Math.round(d*rate));}
    try{
      clock.play((start+delay)/rate);
      await admission;
      const output=await ctx.startRendering();
      drain();
      if(reason)throw reason;
      const mismatch=compare(output,expected);
      if(delay){
        if(mismatch?.[0]!==0||mismatch[1]!==start)throw Error('Missed displaced PCM');
        return;
      }
      if(mismatch)throw Error(kind+' PCM mismatch, channel '+mismatch[0]+', frame '+mismatch[1]);
      if(attached)throw Error('Completion still retains an offline PCM source');
      if((long&&primed!==6*rate)||stalls||tail!==start+frames||ends!==1||credit!==frames||budget.queued)
        throw Error(kind+' incomplete drain '+[primed,stalls,tail,ends,credit,budget.queued]);
    }finally{clock.close();}
  }
  // Interrupt a refill while another block is already playing. The first
  // reader fails late. Its audio, credit and end event must stay cancelled.
  async function interrupt(holdConnection=false){
    const frames=15*half+33,resume=2*rate;
    const ctx=new OfflineAudioContext(2,start+frames+4096,rate);
    if(holdConnection){
      // WebKit can keep pulling a disconnected output for another quantum.
      // Keep it connected for the whole render to make a leak deterministic.
      const create=ctx.createGain.bind(ctx);
      ctx.createGain=()=>{
        const output=create();
        output.disconnect=()=>{};
        return output;
      };
    }
    const samples=Float32Array.from({length:frames},(_,i)=>(1+i%65535)/65536);
    const budget={queued:0},layout={rate,frames,channels:2,entries:[{first:0,count:frames}]};
    let ready,cut,credit=0,ends=0,failure,stopped,offset,tail;
    const admission=new Promise(resolve=>{ready=resolve;});
    async function* open(entry,index,from,signal){
      offset=from;
      for(let pos=from;pos<frames;pos+=half){
        if(pos===12*half)ready();
        if(pos===13*half){
          cut=Math.round(ctx.currentTime*rate);
          drain();
          clock.pause();
          stopped=signal.aborted&&budget.queued===0;
          clock.seek(6*rate/frames);
          clock.skip(1);
          clock.play(resume/rate);
          await Promise.resolve();
          throw Error('Obsolete read');
        }
        const plane=samples.subarray(pos,pos+half);
        yield {frames:plane.length,planes:[plane,plane]};
      }
    }
    const clock=rolling(ctx,layout,ctx.destination,()=>ends++,open,e=>{failure=e;ready();},
      ()=>{},{budget,drain,scheduled:t=>{tail=Math.round(t*rate);}});
    function drain(){clock.rendered(ctx.currentTime,(_,d)=>credit+=Math.round(d*rate));}
    try{
      clock.play();
      await admission;
      const output=await ctx.startRendering();
      drain();
      if(failure)throw failure;
      if(!stopped||offset!==7*rate||tail!==resume+half+33||ends!==1||budget.queued||
         credit!==cut-start+half+33||
         cut<start+half||cut>=start+half+128)throw Error('Offline cancellation or credit');
      const expected=new Float32Array(ctx.length);
      expected.set(samples.subarray(0,cut-start),start);
      expected.set(samples.subarray(offset),resume);
      const mismatch=compare(output,[expected,expected]);
      if(mismatch)throw Error('Interrupted PCM mismatch '+mismatch);
    }finally{clock.close();}
  }
  await trial('refill');
  await interrupt();
  await interrupt(true);
  for(let i=0;i<64;i++)await trial(i%2?'dense':'sparse');
  await trial('dense',128);
}

// Pass this expression to an isolated browser page with networking disabled.
// The test uses exactly the same prepare() and timeline() as the player.
function offlineScript(){
  const {files,tracks,pcm}=fixtures();
  return '(async()=>{\n'+source.replace(/^export /gm,'')+'\n'+compare.toString()+'\n'+
    'await ('+linkedMarkers.toString()+')(rolling);\n'+
    'const bytes=s=>Uint8Array.from(atob(s),c=>c.charCodeAt(0));\n'+
    'const files='+JSON.stringify(files.map(b=>b.toString('base64')))+'.map(bytes);\n'+
    'const tracks='+JSON.stringify(tracks)+';\n'+
    'const ref=bytes("'+pcm.toString('base64')+'");\n'+
    'const ctx=new OfflineAudioContext(2,ref.length/4,44100);\n'+
    'const program=await prepare(ctx,tracks,(_,i)=>files[i],new AbortController().signal);\n'+
    'timeline(ctx,program,ctx.destination,()=>{}).play(0);\n'+
    'return compare(await ctx.startRendering(),ref);})()';
}
async function continuity(browser){
  let timer;
  const context=await browser.newContext({offline:true,serviceWorkers:'block'});
  try{
    await context.route('**/*',route=>route.abort());
    const page=await context.newPage();
    const test=page.evaluate('(async()=>{\n'+source.replace(/^export /gm,'')+'\n'+
      'await ('+offlineContinuity.toString()+')(rolling);})()');
    const deadline=new Promise((_,reject)=>{
      timer=setTimeout(()=>reject(Error('Offline render did not finish')),30000);
    });
    await Promise.race([test,deadline]);
    console.log(browser.browserType().name(),'offline joins, refill, interruption, drain and shift detection passed');
  }finally{clearTimeout(timer);await context.close();}
}
async function render(browser){
  const context=await browser.newContext({offline:true,serviceWorkers:'block'});
  try{
    const page=await context.newPage();
    const frames=await page.evaluate(offlineScript());
    assert.equal(frames,2293336);
    console.log('Web Audio rendered and matched',frames,'stereo frames');
  }finally{await context.close();}
  await indexedPlayer(browser);
}
function fixtureIsolation(){
  const tmp=fs.realpathSync(require('node:os').tmpdir());
  const project=fs.mkdtempSync(path.join(tmp,'mpx-gapless-'));
  try{
    const demo=path.join(project,'.local','demo'),folder=path.join(demo,release);
    fs.mkdirSync(folder,{recursive:true,mode:0o700});
    const [a,b]=names.map(name=>path.join(folder,name));
    const original=path.join(project,'original');
    const reject=()=>assert.throws(()=>stagedFiles(project),/^Error: Unsafe or unavailable gapless fixture$/);
    fs.writeFileSync(a,'first');
    fs.writeFileSync(b,'second');
    const staged=stagedFiles(project);
    fs.renameSync(b,original);
    fs.symlinkSync(original,b);
    reject();
    fs.unlinkSync(b);
    fs.linkSync(original,b);
    reject();
    fs.unlinkSync(b);
    fs.writeFileSync(b,'replacement');
    assert.deepEqual(staged,[Buffer.from('first'),Buffer.from('second')]);
    const moved=path.join(project,'moved');
    fs.renameSync(demo,moved);
    fs.symlinkSync(moved,demo,'dir');
    reject();
    fs.unlinkSync(demo);
    fs.renameSync(moved,demo);
    fs.truncateSync(a,limit+1);
    reject();
    fs.truncateSync(a,0);
    reject();
    console.log('Gapless staging, file and parent links, hard links, oversize and empty input checks passed');
  }finally{fs.rmSync(project,{recursive:true,force:true});}
}
async function run(){
  fixtureIsolation();
  if(process.argv.includes('--isolation-only'))return;
  const {prepare,plan,timeline}=await import('data:text/javascript;base64,'+Buffer.from(source).toString('base64'));
  const {files,tracks,pcm}=fixtures();
  const signal=new AbortController().signal;
  const ctx={
    sampleRate:44100,currentTime:0,
    createBuffer(channels,length){
      const planes=Array.from({length:channels},()=>new Float32Array(length));
      return {length,getChannelData:c=>planes[c]};
    }
  };
  const program=await prepare(ctx,tracks,(_,i)=>files[i],signal);
  assert.equal(compare(program.buffer,pcm),2293336);
  assert.equal(program.entries[1].first,1078560);
  console.log('Matched 2293336 stereo PCM frames against independent FFmpeg decodes');
  for(const changed of [{channels:1},{bits:24},{sample_rate:48000},{duration:0},{duration:1e7}])
    assert.throws(()=>plan([tracks[0],{...tracks[1],audio:{...tracks[1].audio,...changed}}]));
  assert.throws(()=>plan(Array(17).fill(tracks[0])));
  assert.throws(()=>plan([tracks[0],{...tracks[1],size:65<<20}]));
  assert.throws(()=>plan([tracks[0],{...tracks[1],mime:'audio/mpeg'}]));
  const bad=Buffer.from(files[1]);
  bad[bad.length-1]^=1;
  await assert.rejects(prepare(ctx,tracks,(_,i)=>i?bad:files[i],signal),/Invalid/);
  await assert.rejects(prepare(ctx,tracks,(_,i)=>files[i].subarray(1),signal),/changed/);
  const wrong={...tracks[0],audio:{...tracks[0].audio,duration:1}};
  await assert.rejects(prepare(ctx,[wrong,tracks[1]],(_,i)=>files[i],signal),/changed/);
  const stop=new AbortController();
  let calls=0;
  await assert.rejects(prepare(ctx,tracks,(_,i)=>{
    calls++;
    stop.abort();
    return files[i];
  },stop.signal),{name:'AbortError'});
  assert.equal(calls,1);

  // Deterministic control-plane test, separate from the PCM comparison.
  let ended=0,live=0;
  const nodes=[];
  ctx.createBufferSource=()=>{
    const node={
      connect(){},disconnect(){},
      start(when,offset){this.when=when;this.offset=offset;assert.equal(++live,1);},
      stop(){assert.equal(--live,0);}
    };
    nodes.push(node);
    return node;
  };
  const clock=timeline(ctx,program,{},()=>ended++);
  clock.play(0);
  const stale=nodes[0].onended;
  ctx.currentTime=(1078560-1)/44100;
  assert.equal(clock.location().index,0);
  ctx.currentTime=1078560/44100;
  assert.equal(clock.location().index,1);
  assert.equal(clock.location().offset,0);
  assert.equal(nodes.length,1);
  clock.pause();
  ctx.currentTime+=20;
  clock.step(-1);
  clock.seek(.5);
  assert.equal(clock.location().offset,539280);
  assert.equal(live,0);
  clock.play();
  assert.equal(nodes[1].offset,539280/44100);
  stale();
  assert.equal(ended,0);
  clock.step(1);
  assert.equal(nodes.at(-1).offset,1078560/44100);
  clock.close();
  clock.play();
  assert.equal(live,0);
  assert.equal(ended,0);
  console.log('Bounds, corruption, cancellation, boundary, pause, seek, skip and stale callbacks passed');
}
module.exports={offlineScript,render,fixtures,fixtureBridge,withPlayer,command,seek,playing,noCopies,
  prepareJoin,crossJoin};
if(require.main===module)run().then(async()=>{
  if(process.argv.includes('--browser')&&!process.argv.includes('--isolation-only')){
    const {chromium,webkit}=require('playwright');
    if(process.platform==='darwin'){
      const engine=await webkit.launch({headless:true,env:require('../tools/client.cjs').childEnv()});
      try{await continuity(engine);}finally{await engine.close();}
    }
    const browser=await chromium.launch({headless:true,chromiumSandbox:true,
      env:{PATH:process.env.PATH,HOME:process.env.HOME,TMPDIR:process.env.TMPDIR},
      args:['--mute-audio','--disable-background-networking','--host-resolver-rules=MAP * ~NOTFOUND']});
    try{await continuity(browser);await render(browser);}finally{await browser.close();}
  }
}).catch(error=>{console.error(error.name, String(error.message).slice(0,100));process.exitCode=1;});

// The same in-process range bridge serves the ordinary app and its modules.
// Model src/room.rs: edits serialize on rev, progress on position_seq, and
// every start (including a duplicate) gets a new occurrence and fresh cursor.
function fixtureBridge({tracks,files}){
  const rows=tracks.map((t,i)=>({...t,seq:i+1,release:'1'.repeat(32),title:'Test '+i,
    album:'Album',artist:'Test',album_artist:'Test',edition:'',year:'',disc_no:1,track_no:i+1,
    version:'2'.repeat(64),cover:null,sha256:require('node:crypto').createHash('sha256').update(files[i]).digest('hex')}));
  const room={playing:false,owner:null,track:null,rev:0,queue:[],occurrence:0};
  const controls=[],unexpected=[],reads=rows.map(()=>0);
  const ok=result=>({ok:true,result});
  const snapshot=()=>ok(structuredClone(room));
  const changed=()=>({ok:false,error:'changed'});
  function control(r){
    const {action,client,track,position_ms:ms}=r;
    if(!client||r.rev!==room.rev)return changed();
    if(action==='position'||action==='seek'||(action==='pause'&&ms!==undefined)){
      if(track!==room.track||r.occurrence!==room.occurrence||
         !Number.isSafeInteger(ms)||ms<0||ms>0xffffffff)return changed();
      const seq=room.position_seq??0,prior=room.position_ms??0;
      if(action!=='seek'&&(client!==room.owner||!room.playing))return changed();
      if(action==='position'&&(r.position_seq!==seq||ms<=prior))return changed();
      if(action!=='pause'||ms>prior){
        room.position_seq=seq+1;
        room.position_ms=ms;
        room.seek_rev=action==='seek'?room.rev+1:room.seek_rev??0;
      }
    }
    if(action==='select'||action==='next'){
      const id=action==='next'?room.queue.shift():track;
      if(id&&!rows.some(t=>t.id===id))throw Error('Unknown recording');
      if(id){room.track=id;room.occurrence++;}
      room.playing=!!id;
      if(action==='select'&&r.here)room.owner=client;
      delete room.position_ms;
      delete room.position_seq;
      delete room.seek_rev;
    }else if(action==='move'){
      const valid=i=>Number.isInteger(i)&&i>=0&&i<room.queue.length;
      if(!valid(r.index)||!valid(r.to))throw Error('Invalid queue edit');
      room.queue.splice(r.to,0,...room.queue.splice(r.index,1));
    }else if(action==='take'){
      if(track!==room.track||r.occurrence!==room.occurrence)return changed();
      room.owner=client;
    }else if(action==='pause'||action==='play'){
      if(!room.track)throw Error('Missing recording');
      room.playing=action==='play';
    }else if(action!=='position'&&action!=='seek')throw Error('Unexpected control');
    if(room.playing&&!room.owner)room.owner=client;
    if(action!=='position')room.rev++;
    controls.push(r);
    return snapshot();
  }
  return {room,rows,controls,reads,unexpected,async call(r){
    if(r.op==='state')return snapshot();
    if(r.op==='search')return ok({items:rows,next:null});
    if(r.op==='control'){
      try{return control(r);}
      catch(e){unexpected.push(r.action);throw e;}
    }
    const i=rows.findIndex(t=>t.id===r.track);
    if(i>=0&&r.op==='detail')return ok(rows[i]);
    if(i>=0&&r.op==='read'&&r.sha256===rows[i].sha256&&r.offset>=0&&
       r.count>0&&r.count<=524288&&r.offset+r.count<=rows[i].size){
      const chunk=files[i].subarray(r.offset,r.offset+r.count);
      reads[i]+=chunk.length;
      return ok({...rows[i],data:chunk.toString('base64')});
    }
    unexpected.push(r.op);
    throw Error('Unexpected request');
  }};
}

// Record the actual Web Audio schedule. Only the test moves the clock.
// No HTML playback or real-time destination, even on unexpected fallback.
function silentOutput(){
  window.outputs=[];
  window.nativeStarts=0;
  HTMLMediaElement.prototype.play=async function(){window.nativeStarts++;throw Error('Unexpected HTML playback');};
  window.AudioContext=class {
    constructor({sampleRate}){
      window.graph=this;
      outputs.push(this);
      this.ctx=new OfflineAudioContext(2,5*sampleRate,sampleRate);
      this.destination=this.ctx.destination;
      this.sampleRate=sampleRate;
      this.currentTime=0;
      this.state='running';
      this.nodes=[];
    }
    createGain(){return this.ctx.createGain();}
    createBuffer(...args){return this.ctx.createBuffer(...args);}
    createBufferSource(){
      const source=this.ctx.createBufferSource();
      const start=source.start.bind(source),stop=source.stop.bind(source),disconnect=source.disconnect.bind(source);
      const node={source};
      source.start=(at=0,offset=0,...rest)=>{
        start(at,offset,...rest);
        node.at=at;
        node.count=source.buffer.length-Math.round(offset*this.sampleRate);
        this.nodes.push(node);
      };
      source.stop=(...args)=>{node.stopped=true;stop(...args);};
      source.disconnect=(...args)=>{node.disconnected=true;disconnect(...args);};
      return source;
    }
    get live(){return this.state==='running'?this.nodes.filter(n=>!n.stopped&&!n.disconnected&&!n.ended):[];}
    get frames(){return this.live.reduce((sum,n)=>sum+n.count,0);}
    advance(time){
      if(time<this.currentTime)throw Error('Clock reversal');
      this.currentTime=time;
      for(const n of this.live){
        if(n.at+n.count/this.sampleRate>time+1e-10)continue;
        n.ended=true;
        n.source.dispatchEvent(new Event('ended'));
      }
    }
    async resume(){this.state='running';}
    async close(){this.state='closed';}
  };
}

async function withPlayer(browser,bridge,exercise){
  const ctx=await browser.newContext({serviceWorkers:'block'});
  try{
    await attach(ctx,bridge);
    const page=await ctx.newPage(),errors=[];
    page.setDefaultTimeout(30_000);
    page.on('pageerror',e=>errors.push(e.name));
    await page.addInitScript(silentOutput);
    await page.goto(origin);
    await page.waitForSelector('#tracks .track');
    assert.equal(await page.locator('#gapless').count(),0);
    assert.equal(await page.getByRole('button',{name:/gapless/i,includeHidden:true}).count(),0);
    await exercise(page);
    assert.equal(await page.evaluate(()=>nativeStarts),0);
    assert(await page.locator('#audio').evaluate(a=>a.paused));
    assert.deepEqual(errors,[]);
    if(bridge.unexpected)assert.deepEqual(bridge.unexpected,[]);
  }finally{await ctx.close();}
}

async function command(page,action,trigger){
  const [response]=await Promise.all([
    page.waitForResponse(r=>r.url()===origin+'/api'&&r.request().postDataJSON().action===action),
    typeof trigger==='string'?page.click(trigger):trigger()
  ]);
  const reply=await response.json();
  assert.equal(reply.ok,true,action+' failed');
  return reply.result;
}
async function seek(page,percent){
  return command(page,'seek',()=>page.locator('#seek').evaluate((bar,value)=>{
    if(bar.disabled)throw Error('Seek disabled');
    bar.value=String(value);
    bar.dispatchEvent(new Event('input',{bubbles:true}));
    bar.dispatchEvent(new Event('change',{bubbles:true}));
  },percent));
}
async function playing(page,title){
  await page.waitForFunction(title=>document.getElementById('song').textContent===title&&
    document.querySelector('#toggle[data-output="continuous"][aria-label="Pause"]')&&window.graph?.frames>0,title);
}
async function noCopies(page){
  assert.deepEqual(await page.evaluate(async()=>{
    const {savedItems,pendingItems}=await import('/local.js');
    return [(await savedItems()).length,(await pendingItems()).length];
  }),[0,0]);
}
// Seek using the public slider. The room rounds to milliseconds before the
// decoder converts back to frames. Don't mistake pre-seek sources for a join.
async function prepareJoin(page,item,percent){
  await page.evaluate(()=>{window.beforeSeek=graph.live[0];});
  const state=await seek(page,percent);
  assert.equal(state.track,item.id);
  assert.equal(state.position_ms,Math.round(item.audio.duration*percent*10));
  assert.equal(state.seek_rev,state.rev);
  const rate=item.audio.sample_rate;
  const tail=Math.round(item.audio.duration*rate)-Math.round(state.position_ms*rate/1000);
  await page.waitForFunction(tail=>!graph.live.includes(beforeSeek)&&graph.frames>=tail+2*graph.sampleRate,tail);
  await page.evaluate(tail=>{
    const first=graph.live[0],at=first.at+tail/graph.sampleRate;
    const next=graph.live.find(n=>Math.abs(n.at-at)<1e-10);
    if(!next)throw Error('Successor did not start on the boundary');
    window.join={first,next};
  },tail);
  return tail;
}

// Move just short of the boundary for a full poll. A ready successor must
// neither consume a queue entry early nor restart after its acknowledgement.
async function crossJoin(page,bridge,action,item){
  const {room}=bridge,prior=structuredClone(room);
  // The frozen PCM comparison isolates the scheduler. Here the connected
  // production callbacks must release every consumed source at the join.
  await page.evaluate(()=>{
    const scheduled=graph.live,index=scheduled.indexOf(join.next);
    join.consumed=scheduled.slice(0,index);
    if(index<1||join.consumed[0]!==join.first||
       join.consumed.some(n=>typeof n.source.onended!=='function'))
      throw Error('Missing source or completion callback before join');
    graph.advance(join.next.at-1/graph.sampleRate);
  });
  await page.waitForResponse(r=>r.url()===origin+'/api'&&r.request().postDataJSON().op==='state');
  assert.equal(room.occurrence,prior.occurrence);
  assert.deepEqual(room.queue,prior.queue);
  const state=await command(page,action,()=>page.evaluate(()=>graph.advance(join.next.at+0.125)));
  assert.equal(state.track,item.id);
  assert.equal(state.occurrence,prior.occurrence+1);
  assert.equal(state.owner,prior.owner);
  assert.deepEqual(state.queue,action==='next'?prior.queue.slice(1):prior.queue);
  await page.waitForFunction(()=>document.getElementById('elapsed').textContent==='0:00');
  await playing(page,item.title);
  assert(await page.evaluate(()=>join.consumed.every(n=>n.ended&&n.disconnected&&!n.stopped)),
    'Source completion failed to release the previous track');
  assert(await page.evaluate(()=>graph.live[0]===join.next),'Prepared successor restarted');
}

async function indexedPlayer(browser){
  const bridge=fixtureBridge(fixtures()),{room,rows:[a,b],controls,call}=bridge;
  // Keep the first native digest pending across a room pause. The late
  // answer must never start a source or resume the paused occurrence.
  let release;
  bridge.call=async r=>{
    if(r.op==='search')return {ok:true,result:{items:[{...a,sha256:''},b],next:null}};
    if(!release&&r.op==='detail'&&r.prepare&&r.track===a.id)
      await new Promise(resolve=>{release=resolve;});
    return call(r);
  };
  await withPlayer(browser,bridge,async page=>{
    const selected=await command(page,'select','#play');
    assert.equal(selected.track,a.id);
    const deadline=Date.now()+8000;
    while(!release&&Date.now()<deadline)await delay(20);
    assert(release,'Missing deferred preparation');
    const paused=await command(page,'pause','#toggle');
    assert(!paused.playing);
    release();
    await page.waitForResponse(r=>r.url()===origin+'/api'&&r.request().postDataJSON().op==='state');
    assert.equal(await page.evaluate(()=>outputs.reduce((sum,g)=>sum+g.nodes.length,0)),0);
    assert(!room.playing);
    await command(page,'play','#toggle');
    await playing(page,a.title);
    await page.waitForFunction(()=>graph.frames>=44100);
    const progress=await command(page,'position',()=>page.evaluate(()=>graph.advance(graph.live[0].at+0.75)));
    assert.equal(progress.rev,paused.rev+1);
    assert.equal(progress.position_ms,750);
    assert.equal(progress.position_seq,1);
    await command(page,'pause','#toggle');
    await page.waitForSelector('#toggle[aria-label="Play"]');
    const target=await seek(page,50);
    assert.equal(target.position_ms,Math.round(a.audio.duration*500));
    assert(!target.playing);
    await page.waitForFunction(()=>document.getElementById('elapsed').textContent==='0:12');
    assert(await page.evaluate(()=>outputs.every(g=>!g.live.length)));
    await command(page,'play','#toggle');
    await playing(page,a.title);
    assert.equal(await page.textContent('#elapsed'),'0:12');
    await command(page,'pause','#toggle');
    await page.waitForSelector('#toggle[aria-label="Play"]');
    const next=await command(page,'select','#next');
    assert.equal(next.track,b.id);
    assert(next.playing&&next.occurrence===target.occurrence+1);
    await playing(page,b.title);
    assert.equal((await command(page,'select','#prev')).track,a.id);
    await playing(page,a.title);
    await prepareJoin(page,a,94);
    await crossJoin(page,bridge,'select',b);
    assert.equal(controls.filter(c=>c.action==='seek').length,2);
    assert.equal(controls.filter(c=>c.action==='next').length,0);
    await noCopies(page);
    console.log('Indexed Play, late preparation, room progress, paused seek, resume, Next, Previous and implicit album join passed');
  });
}
