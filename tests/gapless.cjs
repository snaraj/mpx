// Developer-only. The two existing licensed synthetic tracks are read as-is.
// No listener, media generation or audible destination. Isolation checks use
// only disposable, non-audio test files.
'use strict';
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const {execFileSync}=require('node:child_process');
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

// Pass this expression to an isolated browser page with networking disabled.
// The test uses exactly the same prepare() and timeline() as the player.
function offlineScript(){
  const {files,tracks,pcm}=fixtures();
  return '(async()=>{\n'+source.replace(/^export /gm,'')+'\n'+compare.toString()+'\n'+
    'const bytes=s=>Uint8Array.from(atob(s),c=>c.charCodeAt(0));\n'+
    'const files='+JSON.stringify(files.map(b=>b.toString('base64')))+'.map(bytes);\n'+
    'const tracks='+JSON.stringify(tracks)+';\n'+
    'const ref=bytes("'+pcm.toString('base64')+'");\n'+
    'const ctx=new OfflineAudioContext(2,ref.length/4,44100);\n'+
    'const program=await prepare(ctx,tracks,(_,i)=>files[i],new AbortController().signal);\n'+
    'timeline(ctx,program,ctx.destination,()=>{}).play(0);\n'+
    'return compare(await ctx.startRendering(),ref);})()';
}
async function render(browser){
  const context=await browser.newContext({offline:true,serviceWorkers:'block'});
  try{
    const page=await context.newPage();
    const frames=await page.evaluate(offlineScript());
    assert.equal(frames,2293336);
    console.log('Web Audio rendered and matched',frames,'stereo frames');
    const app=await context.newPage();
    await context.route('**/*',route=>route.abort());
    await app.setContent(applicationHTML());
    const result=await app.evaluate(()=>window.checked);
    assert.match(result,/^OK indexed app/);
    console.log(result);
  }finally{await context.close();}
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
module.exports={offlineScript,render,fixtures};
if(require.main===module)run().then(async()=>{
  if(process.argv.includes('--browser')&&!process.argv.includes('--isolation-only')){
    const {chromium}=require('playwright');
    const browser=await chromium.launch({headless:true,chromiumSandbox:true,
      env:{PATH:process.env.PATH,HOME:process.env.HOME,TMPDIR:process.env.TMPDIR},
      args:['--mute-audio','--disable-background-networking','--host-resolver-rules=MAP * ~NOTFOUND']});
    try{await render(browser);}finally{await browser.close();}
  }
}).catch(error=>{console.error(error.name, String(error.message).slice(0,100));process.exitCode=1;});

// Load the current player and its imports into one offscreen document. The
// test supplies an indexed transport in memory. Use an OfflineAudioContext
// behind the transport UI so no test can send audio to a real output device.
function applicationHTML(){
  const {files,tracks}=fixtures();
  const web=name=>fs.readFileSync(path.join(root,'web',name),'utf8');
  const rows=tracks.map((t,i)=>({...t,seq:i+1,release:'1'.repeat(32),title:'Test '+i,
    album:'Test album',artist:'Test',album_artist:'Test',edition:'',year:'',disc_no:1,track_no:i+1,
    version:'2'.repeat(64),cover:null,sha256:require('node:crypto').createHash('sha256').update(files[i]).digest('hex')}));
  // Keep module lexical scopes separate. No script, data or image URL is fetched.
  const app=web('app.js').replace(/^import \{([^}]+)\} from '\.\/([a-z]+\.js)';$/gm,(_,names,name)=>{
    if(!['gapless.js','local.js','visual.js','organize.js','lists.js','explore.js'].includes(name))
      throw Error('Unexpected module');
    return 'const {'+names+'}=(()=>{\n'+web(name).replace(/^export /gm,'')+'\nreturn {'+names+'};})();';
  });
  const html=web('index.html').replace(/<link [^>]*>|<script[^>]*><\/script>/g,'');
  const test=async function(rows,files,boot){
    const assert=(ok,reason)=>{if(!ok)throw Error(reason);};
    const get=id=>document.getElementById(id);
    const wait=async predicate=>{
      const start=performance.now();
      while(!predicate()){
        if(performance.now()-start>15000)throw Error('Player test timed out');
        await new Promise(resolve=>{
          const {port1,port2}=new MessageChannel();
          port1.onmessage=()=>{port1.close();port2.close();resolve();};
          port2.postMessage(1);
        });
      }
    };
    const room={playing:false,owner:null,track:null,rev:0,queue:[],occurrence:0};
    const ok=result=>new Response(JSON.stringify({ok:true,result}));
    let held,delay=true,prepared=0,closed=0,total=0;
    window.fetch=async(url,options={})=>{
      if(url==='/api'){
        const r=JSON.parse(options.body);
        if(r.op==='search')return ok({items:[{...rows[0],sha256:''},rows[1]],next:null});
        if(r.op==='state')return ok(room);
        if(r.op==='detail'&&r.prepare&&r.track===rows[0].id){prepared++;return ok(rows[0]);}
      }
      for(const [i,row] of rows.entries()){
        if(url==='/audio/'+row.id+'/'+row.sha256+'/'+row.size+'/verified'){
          if(delay)await new Promise(resolve=>{held=resolve;});
          return new Response(files[i],{status:200});
        }
      }
      throw Error('Unexpected request');
    };
    window.AudioContext=class {
      constructor({sampleRate}){
        this.ctx=new OfflineAudioContext(2,1,sampleRate);
        this.currentTime=0;this.sampleRate=sampleRate;this.destination=this.ctx.destination;
      }
      createGain(){return this.ctx.createGain();}
      createBuffer(...args){return this.ctx.createBuffer(...args);}
      createBufferSource(){total++;return this.ctx.createBufferSource();}
      async resume(){this.state='running';}
      async close(){closed++;this.state='closed';}
    };
    if(!crypto.randomUUID)crypto.randomUUID=()=> '00000000-0000-4000-8000-000000000001';
    const hooks=await boot({protocol:'mpx:',hostname:'folder'});
    await wait(()=>get('tracks').childElementCount===2);
    const begin=()=>{
      get('gapless').click();
      assert(get('gaplessStart')&&!get('gaplessStart').disabled,'Unavailable selection');
      get('gaplessStart').click();
    };
    begin();
    await wait(()=>held);
    get('toggle').click();
    delay=false;
    held();
    await wait(()=>!get('gapless').disabled);
    assert(!hooks.gapless.active&&closed===1&&total===0,'Late playback after cancel');
    begin();
    await wait(()=>total||!hooks.gapless.active);
    assert(total===1&&prepared===2&&get('audio').paused,'No verified source or double playback');
    get('toggle').click();
    assert(get('toggle').getAttribute('aria-label')==='Play','Pause failed');
    get('seek').value='50';
    get('seek').dispatchEvent(new Event('input'));
    assert(get('elapsed').textContent==='0:12','Paused seek failed');
    get('next').click();
    assert(get('song').textContent==='Test 1'&&total===1,'Paused next failed');
    get('prev').click();
    assert(get('song').textContent==='Test 0','Previous failed');
    get('toggle').click();
    assert(total===2,'Resume failed');
    room.rev++;room.owner='other';
    await hooks.sync();
    assert(!hooks.gapless.active&&closed===2&&get('audio').paused,'Ownership revoke failed');
    return 'OK indexed app, cancel, pause, seek, next, previous, resume, handoff';
  };
  const encoded=JSON.stringify(files.map(b=>b.toString('base64')));
  const invoke='('+test.toString()+')('+JSON.stringify(rows)+','+encoded+
    '.map(s=>Uint8Array.from(atob(s),c=>c.charCodeAt(0))),async(location)=>{\n'+app+'\nreturn {gapless,sync};})';
  return html.replace('</body>',()=>'<script>"use strict";window.checked='+invoke.replace(/<\/script/gi,'<\\/script')+';</script></body>');
}
module.exports.applicationHTML=applicationHTML;
