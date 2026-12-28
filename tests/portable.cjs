// Developer test only. Run with a local Playwright and sandboxed Chromium.
const {pathToFileURL}=require('node:url');
const fs=require('node:fs');
const path=require('node:path');
const assert=require('node:assert/strict');
const root=path.resolve(__dirname,'..');
const {execFileSync}=require('node:child_process');
const release='WFT-001 - Iona Lume - Soft Meridian (Day Edition)';
const names=['01 - Light Between Islands.flac','02 - Low Sun Choir.flac','cover.jpg'];
const releases={
  [release]:names,
  'WFT-001R - Iona Lume - Soft Meridian (Night Edition)':[names[0],'cover.jpg'],
  'WFT-002 - Kivo Mesh - Phase Cut (First Press)':['01 - Tilt Index.flac','02 - Sidechain Bloom.flac','cover.jpg'],
  'WFT-003 - Orris Vale - Petal Logic (Studio Edition)':['01 - A Trace of Lilac.wav','cover.jpg'],
  'WFT-004 - Kite Service - Relay (Radio Edition)':['01 - Last Tram East.mp3','cover.jpg'],
  'WFT-005 - Rue Serein - After Snow (Winter Edition)':['01 - The Quiet Mile.flac','cover.jpg']
};
// As in gapless.cjs, pin every directory and read bounded, stable descriptors.
// Give Chromium only disposable files, including for the folder picker.
const stage=String.raw`
import json, runpy, sys
from pathlib import Path
reader = runpy.run_path(sys.argv[1])
files = {}
with reader["directory"](Path(sys.argv[2])) as demo:
    for folder, names in json.loads(sys.argv[4]).items():
        with reader["directory"](Path(folder), demo) as release:
            for name in names:
                limit = (4 if name == "cover.jpg" else 16) << 20
                files[folder, name] = reader["fixture_bytes"](release, name, limit)
for (folder, name), data in files.items():
    target = Path(sys.argv[3]) / folder
    target.mkdir(mode=0o700, exist_ok=True)
    with (target / name).open("xb") as out:
        out.write(data)
`;
function stageDemo(source,target){
  try{
    execFileSync('python3',['-IB','-c',stage,path.join(__dirname,'stress.py'),source,target,JSON.stringify(releases)],
      {env:{PATH:process.env.PATH},stdio:'ignore',timeout:10000});
  }catch{throw Error('Unsafe or unavailable portable fixture');}
}
function fixtureIsolation(tmp){
  const source=path.join(tmp,'source'),target=path.join(tmp,'checked');
  fs.mkdirSync(target);
  for(const [folder,files] of Object.entries(releases)){
    fs.mkdirSync(path.join(source,folder),{recursive:true});
    for(const name of files)fs.writeFileSync(path.join(source,folder,name),'test');
  }
  const file=path.join(source,release,names[1]),original=path.join(tmp,'original');
  const reject=()=>{
    assert.throws(()=>stageDemo(source,target),/Unsafe or unavailable portable fixture/);
    assert.deepEqual(fs.readdirSync(target),[]);
  };
  fs.renameSync(file,original);
  fs.symlinkSync(original,file);
  reject();
  fs.unlinkSync(file);
  fs.linkSync(original,file);
  reject();
  fs.unlinkSync(file);
  fs.renameSync(original,file);
  const folder=path.dirname(file);
  fs.renameSync(folder,original);
  fs.symlinkSync(original,folder,'dir');
  reject();
  fs.unlinkSync(folder);
  fs.renameSync(original,folder);
  fs.truncateSync(file,(16<<20)+1);
  reject();
  fs.writeFileSync(file,'valid');
  stageDemo(source,target);
  assert.equal(fs.readFileSync(path.join(target,release,names[1]),'utf8'),'valid');
  console.log('Portable staging rejects file links, hard links, linked directories and oversized input');
}
const html=pathToFileURL(path.join(root,'.local','MPX Portable.html')).href;
const playback=()=>{const a=document.querySelector('audio');return !a.paused&&a.currentTime>0.05;};
function captureMediaSession(){
  const actions=Object.create(null);
  let metadata=null,state='none';
  window.MediaMetadata=class {constructor(fields){Object.assign(this,fields);}};
  window.mobileAction=(action,details={})=>actions[action](details);
  window.shareControls=(value,event='local')=>{
    const key='mpx.controls.v1';
    if(value===null)localStorage.removeItem(key);
    else localStorage.setItem(key,value);
    if(event==='local')dispatchEvent(new Event('mpxcontrolschange'));
    else if(event)dispatchEvent(new StorageEvent('storage',{key:event==='clear'?null:key}));
  };
  Object.defineProperty(navigator,'mediaSession',{value:{
    actions,writes:0,
    get metadata(){return metadata;},
    set metadata(value){this.writes++;metadata=value;},
    get playbackState(){return state;},
    set playbackState(value){this.writes++;state=value;},
    setActionHandler(name,handler){
      this.writes++;
      if(handler)actions[name]=handler;
      else delete actions[name];
    },
    setPositionState(value){this.writes++;window.position=value;}
  }});
}
async function noSession(p,untouched=false){
  assert.ok(await p.evaluate(untouched=>{
    const s=navigator.mediaSession;
    return (!untouched||!s.writes)&&!Object.keys(s.actions).length&&
      !s.metadata&&!window.position&&s.playbackState==='none';
  },untouched),'Unexpected Media Session handlers, state or metadata');
}

// Advance the decoder clock one sample into the first scheduled buffer to
// admit controls. Hold it there until both sides of the join are ready.
async function automatic(p,copies,wave){
  await p.addInitScript(()=>{
    window.AudioContext=class extends OfflineAudioContext{
      constructor({sampleRate}){
        super(2,sampleRate/2,sampleRate);
        window.graph=this;
        this.starts=[];
      }
      get state(){return this.released?'closed':'running';}
      get currentTime(){return Math.max(super.currentTime,this.cursor||0);}
      async resume(){}
      async close(){this.released=true;}
      createBufferSource(){
        const node=super.createBufferSource(),start=node.start.bind(node);
        node.start=(at,...args)=>{start(at,...args);this.starts.push({node,at});};
        return node;
      }
      get scheduled(){return this.starts.filter(({node})=>node.onended);}
    };
  });
  const action=(name,args)=>p.evaluate(([name,args])=>window.mobileAction(name,args),[name,args]);
  const press=name=>p.getByRole('button',{name,exact:true}).click();
  const ready=()=>p.waitForFunction(()=>!document.querySelector('#openFiles').disabled);
  const playing=async()=>{
    await p.waitForFunction(()=>window.graph?.scheduled.length&&!graph.released&&
      !document.querySelector('audio').hasAttribute('src'));
    await p.evaluate(()=>{graph.cursor=graph.scheduled[0].at+1/graph.sampleRate;});
    await p.waitForFunction(()=>navigator.mediaSession.playbackState==='playing'&&
      navigator.mediaSession.metadata?.title===document.querySelector('#song').textContent);
  };
  const tail=async()=>{
    await action('seekto',{seekTime:await p.evaluate(()=>window.position.duration-0.25)});
    await p.waitForFunction(()=>graph.scheduled.length>=2);
  };
  const render=()=>p.evaluate(async()=>{
    const [last,first]=graph.scheduled;
    if(first&&Math.round((first.at-last.at)*graph.sampleRate)!==last.node.buffer.length)
      throw Error('Discontinuous scheduled join');
    window.rendered=graph;
    await graph.startRendering();
  });
  await p.goto(html);
  await ready();
  assert.equal(await p.locator('#gapless,#gaplessStart').count(),0);
  await p.locator('#files').setInputFiles(copies);
  await p.evaluate(()=>shareControls('1'));
  await noSession(p,true);
  await p.click('#play');
  await p.waitForFunction(()=>window.graph?.scheduled.length);
  await noSession(p,true);
  await playing();
  await p.click('#toggle');
  assert.equal(await p.evaluate(()=>navigator.mediaSession.playbackState),'paused');
  await p.locator('#seek').evaluate(a=>{a.value='50';a.dispatchEvent(new Event('input'));});
  assert.ok(await p.evaluate(()=>Math.abs(position.position-position.duration/2)<0.01));
  await action('play');
  await tail();
  await render();
  await p.waitForFunction(()=>document.querySelector('#song').textContent==='Low Sun Choir'&&
    navigator.mediaSession.metadata?.title==='Low Sun Choir');
  assert.ok(await p.evaluate(()=>graph===rendered&&!graph.released&&position.position<1));
  await action('previoustrack');
  await playing();
  assert.equal(await p.innerText('#song'),'Light Between Islands');
  await tail();
  // Replace the already scheduled album successor with a repeat.
  await press('Queue Low Sun Choir');
  await press('Queue Light Between Islands');
  await p.click('#queue');
  await press('Move up Light Between Islands');
  await p.waitForFunction(()=>graph.scheduled.length>=2);
  assert.equal(await p.innerText('#count'),'2');
  await p.evaluate(()=>{window.beforeRepeat=navigator.mediaSession.actions.nexttrack;});
  await render();
  await p.waitForFunction(()=>document.querySelector('#count').textContent==='1');
  await p.waitForFunction(()=>navigator.mediaSession.actions.nexttrack&&
    navigator.mediaSession.actions.nexttrack!==beforeRepeat);
  await p.evaluate(()=>beforeRepeat());
  assert.equal(await p.innerText('#count'),'1','Old callback consumed the repeated occurrence');
  assert.ok(await p.evaluate(()=>graph===rendered&&!graph.released));
  assert.equal(await p.innerText('#song'),'Light Between Islands');
  assert.match(await p.innerText('dialog li'),/Low Sun Choir/);
  await p.keyboard.press('Escape');
  await action('nexttrack');
  await playing();
  assert.equal(await p.innerText('#song'),'Low Sun Choir');
  assert.equal(await p.innerText('#count'),'');
  await action('pause');
  await action('seekto',{seekTime:5});
  await action('seekforward',{seekOffset:2});
  await action('seekbackward',{seekOffset:1});
  await press('Queue Low Sun Choir');
  await p.click('#manage');
  await press('Save on this device');
  await ready();
  assert.equal(await p.innerText('#localState'),'Saved in this browser');
  await p.reload();
  await ready();
  assert.equal(await p.innerText('#elapsed'),'0:06');
  assert.equal(await p.innerText('#count'),'1');
  assert.ok(await p.evaluate(()=>!window.graph&&!document.querySelector('audio').hasAttribute('src')));
  assert.ok(await p.evaluate(()=>!navigator.mediaSession.metadata&&!window.position));
  await p.click('#play');
  await playing();
  assert.ok(await p.evaluate(()=>Math.abs(position.position-6)<=1.01/graph.sampleRate));
  await action('stop');
  assert.equal(await p.evaluate(()=>position.position),0);
  await p.click('#manage');
  await press('Delete offline copy');
  await press('Delete now');
  await ready();
  assert.ok(await p.isVisible('#welcome'));
  assert.ok(await p.evaluate(()=>graph.released));
  await noSession(p);

  // A single FLAC also uses the engine. An incompatible queued item gets
  // the real media element at EOF, and its own EOF can return to Web Audio.
  await p.locator('#files').setInputFiles([copies[0],wave]);
  await p.locator('.tile').filter({hasText:'Soft Meridian'}).click();
  await p.click('#play');
  await playing();
  await p.locator('.tile').filter({hasText:'Petal Logic'}).click();
  await p.locator('#tracks .track button:last-child').click();
  await action('seekto',{seekTime:await p.evaluate(()=>position.duration-0.25)});
  await p.waitForFunction(()=>graph.scheduled.length===1);
  assert.equal(await p.innerText('#count'),'1');
  await render();
  await p.waitForFunction(playback);
  assert.equal(await p.innerText('#count'),'');
  assert.ok(await p.evaluate(()=>graph.released));
  await p.locator('.tile').filter({hasText:'Soft Meridian'}).click();
  await press('Queue Light Between Islands');
  await p.evaluate(()=>{const a=document.querySelector('audio');a.currentTime=a.duration-0.18;});
  await playing();
  assert.equal(await p.innerText('#count'),'');
  await p.evaluate(()=>shareControls(null));
  await noSession(p);
  console.log('Ordinary Play, silent album and reordered queue joins, restored FLAC and mixed playback passed');
}

// Exercise the actual checkpoint code with transaction completion under test
// control, including a reload after commit but before the callback can run.
async function checkpoints(){
  const source=fs.readFileSync(path.join(root,'web','portable.js'),'utf8');
  const section=(from,to)=>source.slice(source.indexOf(from),source.indexOf(to));
  const code=section('let resumeAt=', 'function unload(')+
    section('function seek(seconds', 'audio.onended=')+
    section('function update(expected','async function restore(');
  let state={id:'music',revision:10,queue:[]};
  const writes=[];
  function tab(pending){
    const sessionStorage={
      setItem(_,value){pending=value;},getItem(){return pending;},removeItem(){pending=null;}
    };
    const transaction=(_,mode,run)=>new Promise((resolve,reject)=>{
      writes.push(()=>{
        try{run({put:value=>{state=structuredClone(value);}},state);resolve();}
        catch(error){reject(error);}
      });
    });
    const context={transaction,sessionStorage,crypto:require('node:crypto').webcrypto,
      db:{},dbName:'player',linked:true,writeFailed:false,savedId:state.id,revision:state.revision,
      queue:[],order:[],current:null,engine:{active:false},mediaURL:'blob:track',
      audio:{duration:20,paused:true},busy:false,setBusy(){},
      $:()=>({}),platform:{sync(){},anchor(){}},controls(){},time(){},
      window:{addEventListener(name,fn){this[name]=fn;}},
      document:{hidden:true,querySelectorAll:()=>[],addEventListener(name,fn){this[name]=fn;}}};
    require('node:vm').runInNewContext(code,context);
    return {
      resume(){
        context.current={index:0};
        require('node:vm').runInNewContext('resumeAt=5',context);
        context.audio.onloadedmetadata();
        assert.equal(context.audio.currentTime,5);
        context.audio.onseeked();
        context.document.visibilitychange();
        context.window.pagehide();
      },
      seek(){context.seek(8);context.audio.onseeked();},
      seekEngine(){
        context.mediaURL=null;
        context.engine={active:true,paused:true,seconds:8,seek(at){this.seconds=at;}};
        context.seek(12);
        assert.equal(context.audio.currentTime,8,'engine seek touched the old media element');
      },
      add(index){context.queue.push({index});context.checkpoint();},
      reload(){return tab(pending).recover();},
      recover(){return structuredClone(context.recover(state)?.queue??state.queue);},
      failed(){return context.writeFailed;}
    };
  }
  const settle=()=>new Promise(resolve=>setImmediate(resolve));
  const a=tab(),b=tab();
  b.resume();
  assert.equal(writes.length,0,'passive nonzero restore attempted a write');
  a.add(1);
  writes.shift()();
  await settle();
  assert.equal(state.revision,11);
  b.add(2);b.add(3);
  assert.equal(writes.length,1,'submitted a dependent write before its parent committed');
  assert.deepEqual(b.reload(),[1],'stale session data beat the committed queue');
  writes.shift()();
  await settle();
  assert.equal(writes.length,0);
  assert.ok(b.failed(),'stale tab did not warn');
  assert.equal(state.revision,11);
  assert.deepEqual(state.queue,[1]);
  a.add(2);a.add(3);
  assert.deepEqual(a.reload(),[1,2,3]);
  writes.shift()();
  assert.deepEqual(a.reload(),[1,2,3],'lost queued edit during commit callback race');
  await settle();
  writes.shift()();
  await settle();
  assert.equal(state.revision,13);
  assert.deepEqual(state.queue,[1,2,3]);
  const listener=tab();
  listener.resume();
  listener.seek();
  assert.equal(writes.length,1,'explicit paused seek was suppressed');
  writes.shift()();
  await settle();
  assert.equal(state.position,8);
  listener.seekEngine();
  assert.equal(writes.length,1,'paused engine seek was suppressed');
  writes.shift()();
  await settle();
  assert.equal(state.position,12);
  console.log('Passive nonzero restore, native and engine seeks and active tab edits passed');
  console.log('Stale tab refusal, serialized checkpoints and reload during commit passed');
}
// Metadata-only MP3s. Tag sizes are synchsafe in both versions, frame sizes only in v2.4.
function id3Tag(version,encoding,frames){
  const sync=n=>Buffer.from([n>>>21,(n>>>14)&127,(n>>>7)&127,n&127]);
  const body=Buffer.concat(frames.map(([key,value])=>{
    const data=Buffer.from(value,['latin1','utf16le','utf16le','utf8'][encoding]);
    if(encoding===2)data.swap16();
    const size=sync(data.length+1);
    if(version===3)size.writeUInt32BE(data.length+1);
    return Buffer.concat([Buffer.from(key),size,Buffer.from([0,0,encoding]),data]);
  }));
  return Buffer.concat([Buffer.from([73,68,51,version,0,0]),sync(body.length),body]);
}
async function id3Credits(p,choose,query,tmp){
  async function check(name,buffer,artists,extra={}){
    const file=path.join(tmp,name+'.mp3');
    fs.writeFileSync(file,buffer,{flag:'wx'});
    await choose('#openFiles',[file]);
    const display=artists.join(', ')||'Unknown artist';
    assert.equal(await p.textContent('#by'),display,name);
    assert.equal(await p.textContent('#artist'),extra.albumartist||display,name);
    await p.click('#info');
    const fields=await p.locator('#body dl dt').evaluateAll(nodes=>Object.fromEntries(
      nodes.map(node=>[node.textContent,node.nextElementSibling.textContent])));
    assert.deepEqual(fields,{File:path.basename(file),...(artists.length?{artist:artists.join(' · ')}:{}),...extra});
    await p.keyboard.press('Escape');
    assert.deepEqual(fs.readFileSync(file),buffer);
  }
  await check('Credits',id3Tag(3,0,[['TXXX','Song Writer\0A'],['TXXX','PRODUCER\0A'],
    ['TXXX','Vocals\0B'],['TCOM','C'],['TEXT','D'],['TXXX','Writer\0E'],['TPE1','A/B\0ignored']]),
    ['A/B'],{Songwriter:'A',Producer:'A',Vocalist:'B',Composer:'C',Lyricist:'D',Writer:'E'});
  for(const encoding of [0,1,2,3]){
    const bom=encoding===1?'\ufeff':'';
    const first=encoding===0?'Élan':'北';
    for(const end of ['','\0']){
      const suffix=encoding+'-'+end.length;
      await check('Solo-'+suffix,id3Tag(4,encoding,[['TPE1',bom+'A/B, C & D'+end]]),['A/B, C & D']);
      const pair=bom+first+'\0'+(end?bom:'')+'Second'+end;
      await check('Duo-'+suffix,id3Tag(4,encoding,[['TPE1',pair]]),[first,'Second']);
    }
  }
  // A distinct album artist keeps both searches dependent on the track credits.
  await check('Repeated',id3Tag(4,3,[['TPE1','\0First\0 \0First\0Second\0\0'],['TPE2','Ensemble'],
    ['TXXX','Producer\0A/B\0'],['TCOM','Red\0Blue']]),['First','First','Second'],
    {albumartist:'Ensemble',Producer:'A/B',Composer:'Red · Blue'});
  for(const name of ['First','Second']){
    await query('absent',0);
    await query(name,1);
  }
  await check('Empty',id3Tag(4,3,[['TPE1','\0 \0'],['TXXX','Producer\0']]),[]);
  const names=Array.from({length:25},(_,i)=>'Guest '+i);
  await check('Bounded',id3Tag(4,3,[['TPE1','\0'+names.join('\0')],['TXXX','x'.repeat(81)+'\0ignored'],
    ['TCOM','A'.repeat(2049)+'\0B'],['TALB','X'.repeat(16384)]]),names.slice(0,24),{Composer:'A'.repeat(2048)+' · B'});
  console.log('Portable ID3 text values, rendered credits, search, limits and original bytes passed');
}
async function run(){
  await checkpoints();
  if(process.argv[2]==='--checkpoints-only')return;
  const tmp=fs.mkdtempSync(path.join(root,'.local','portable-test-'));
  try{
    fixtureIsolation(tmp);
    const demo=path.join(tmp,'demo');
    fs.mkdirSync(demo);
    stageDemo(path.join(root,'.local','demo'),demo);
    if(process.argv[2]==='--isolation-only')return;
    await browserChecks(demo);
  }finally{fs.rmSync(tmp,{recursive:true,force:true});}
}
// Exercise the actual file: origin with Chromium's disk-backed drop objects.
// Synthetic entries omit the origin checks on directory and file reads.
async function diskDrops(ctx,demo,song){
  const page=await ctx.newPage();
  const session=await ctx.newCDPSession(page);
  const ready=()=>page.waitForFunction(()=>!document.getElementById('openFiles').disabled);
  async function drop(file,status){
    await page.goto(html);
    await ready();
    assert.ok(await page.isVisible('#welcome'));
    const data={items:[],files:[file],dragOperationsMask:1};
    for(const type of ['dragEnter','dragOver','drop']){
      await session.send('Input.dispatchDragEvent',{type,x:400,y:300,data});
    }
    await ready();
    assert.equal(await page.innerText('#status'),status);
    assert.ok(await page.isHidden('#welcome'));
    assert.equal(await page.locator('audio[src]').count(),0);
  }
  await drop(song,'1 release · 1 track');
  assert.equal(await page.innerText('#song'),'Light Between Islands');
  await drop(demo,'6 releases · 8 tracks');
  assert.equal(await page.locator('#collection .tile').count(),6);
  await page.fill('#query','Quiet Mile');
  await page.waitForFunction(()=>document.getElementById('song').textContent==='The Quiet Mile');
  await page.close();
}
async function firstListen(ctx){
  const page=await ctx.newPage();
  await page.goto(html);
  const ready=()=>page.waitForFunction(()=>!document.getElementById('openFiles').disabled);
  await ready();
  const drop=kind=>page.evaluate(kind=>{
    const file=i=>new File([new Uint8Array(16)],'Track '+i+'.wav',{type:'audio/wav'});
    const entry=i=>({isFile:true,name:file(i).name,file:ok=>ok(file(i))});
    const directory=(name,batches)=>({name,isDirectory:true,createReader(){
      return {readEntries(ok,fail){
        const batch=batches.shift();
        if(batch===null)fail(Error());else ok(batch||[]);
      }};
    }});
    let data;
    if(kind==='direct'){
      data=new DataTransfer();
      data.items.add(file(7));
    }else{
      const batches=kind==='failure'?[[entry(0)],null]:
        [Array.from({length:100},(_,i)=>entry(i)),[entry(100),directory('Nested',[[entry(101)]])]];
      const root=directory('Recordings',batches);
      data={types:['Files'],items:[{kind:'file',webkitGetAsEntry:()=>root}]};
    }
    const event=new Event('drop',{cancelable:true,bubbles:true});
    Object.defineProperty(event,'dataTransfer',{value:data});
    return !window.dispatchEvent(event);
  },kind);
  // The Android wrapper deliberately omits desktop drop support.
  await page.locator('#welcome').evaluate(node=>node.removeAttribute('data-drop'));
  assert.ok(await drop('direct'));
  await ready();
  assert.equal(await page.innerText('#status'),'Local only');
  assert.ok(await page.isVisible('#welcome'));
  await page.locator('#welcome').evaluate(node=>node.setAttribute('data-drop',''));
  assert.ok(await drop('failure'));
  await ready();
  assert.ok(await page.isVisible('#welcome'));
  assert.match(await page.innerText('#notice'),/entire drop/);
  assert.ok(await drop('directory'));
  await ready();
  assert.equal(await page.innerText('#status'),'2 releases · 102 tracks');
  assert.ok(await page.isHidden('#welcome'));
  assert.ok(await drop('direct'));
  assert.equal(await page.innerText('#status'),'2 releases · 102 tracks');
  await page.fill('#query','Track 2');
  await page.waitForFunction(()=>document.getElementById('song').textContent==='Track 2');
  async function reveal(name,title){
    const control=page.getByRole('button',{name,exact:true});
    await control.focus();
    await page.evaluate(()=>new Promise(done=>requestAnimationFrame(()=>requestAnimationFrame(()=>done()))));
    assert.ok(await control.evaluate(node=>node===document.activeElement&&!node.hidden));
    await page.keyboard.press('Enter');
    assert.equal(await page.evaluate(()=>document.activeElement.title),title);
  }
  await reveal('More tracks','Track 64');
  await page.fill('#query','Track 100');
  await page.waitForFunction(()=>document.querySelector('#song').textContent==='Track 100');
  assert.equal(await page.locator('#tracks .track.active b').textContent(),'Track 100');
  assert.ok(await page.locator('#tracks .track').count()<101);
  await reveal('Earlier tracks','Track 63');
  assert.equal(await page.locator('#tracks .track').count(),101);
  await page.getByRole('button',{name:'Queue Track 100'}).click();
  assert.equal(await page.innerText('#count'),'1');
  await page.fill('#query','Nested');
  await page.waitForFunction(()=>document.querySelector('#song').textContent==='Track 101');
  assert.equal(await page.innerText('#album'),'Nested');
  await page.reload();
  await ready();
  assert.ok(await drop('direct'));
  await ready();
  assert.equal(await page.innerText('#status'),'1 release · 1 track');
  assert.equal(await page.innerText('#song'),'Track 7');
  assert.equal(await page.locator('audio[src]').count(),0);
  await page.close();
}
async function browserChecks(demo){
  const first=path.join(demo,release);
  const copies=names.map(name=>path.join(first,name));
  const [song,bare]=copies;
  const replacement=path.join(path.dirname(demo),names[0]);
  fs.writeFileSync(replacement,fs.readFileSync(song),{flag:'wx'});
  const {chromium}=require('playwright');
  const env=Object.fromEntries(['HOME','PATH','LANG','TMPDIR','SystemRoot','TEMP','TMP']
    .filter(k=>process.env[k]).map(k=>[k,process.env[k]]));
  const browser=await chromium.launch({env,headless:true,chromiumSandbox:true,
    args:['--mute-audio','--disable-background-networking','--disable-sync','--no-first-run',
      '--host-resolver-rules=MAP * ~NOTFOUND']});
  try{
    const ctx=await browser.newContext({offline:true,serviceWorkers:'block',viewport:{width:1366,height:900}});
    const external=[],errors=[];
    const allowed=url=>url===html||url.startsWith('blob:');
    ctx.on('request',r=>{if(!allowed(r.url()))external.push(r.url());});
    await ctx.route('**/*',r=>allowed(r.request().url())?r.continue():r.abort());
    ctx.setDefaultTimeout(30_000);
    ctx.on('page',page=>{
      page.on('pageerror',e=>{errors.push(e.message);console.error(e.message);});
      page.on('console',msg=>{if(msg.type()==='error'){errors.push(msg.text());console.error(msg.text());}});
    });
    // Never register a real OS handler from a test, including secondary tabs.
    await ctx.addInitScript(captureMediaSession);
    await firstListen(ctx);
    await diskDrops(ctx,demo,song);
    const silent=await ctx.newPage();
    if(await silent.evaluate(()=>typeof OfflineAudioContext==='function')){
      const [folder,files]=Object.entries(releases).find(([,files])=>files[0].endsWith('.wav'));
      await automatic(silent,copies,path.join(demo,folder,files[0]));
    }
    await silent.close();
    // Retain the full native playback suite, including real FLAC decoding.
    await ctx.addInitScript(()=>{window.AudioContext=window.webkitAudioContext=undefined;});
    const p=await ctx.newPage();
    const shot=async name=>{
      if(process.env.MPX_PREVIEW)console.log('IMAGE '+name+' '+(await p.screenshot({type:'jpeg',quality:82})).toString('base64'));
    };
    const status=()=>p.locator('#status').innerText();
    const query=async (words,total)=>{
      await p.fill('#query',words);
      await p.waitForFunction(n=>document.querySelectorAll('#collection > button').length===n,total);
    };
    const choose=async (selector,files)=>{
      const [chooser]=await Promise.all([p.waitForEvent('filechooser'),p.click(selector)]);
      await chooser.setFiles(files);
      await p.waitForFunction(()=>!document.querySelector('#openFiles').disabled);
    };
    await p.goto(html);
    assert.equal(p.url(),html);
    assert.equal(await p.locator('#connection,#download,#device,#saved,script[src],link[rel=stylesheet]').count(),0);
    assert.ok(await p.isVisible('#welcome'));
    assert.ok(await p.isHidden('footer'));
    await p.click('#settings');
    await p.click('#soundHelp');
    assert.match(await p.locator('#soundGuide').innerText(),/Auto headroom/);
    await p.click('#soundGuide button');
    assert.equal(await p.isChecked('#soundPower'),false);
    await p.selectOption('#soundPreset','phones');
    assert.equal(await p.isChecked('#soundPower'),true);
    await p.click('#soundReset');
    const tab=()=>p.getAttribute('link[rel=icon]','href'),own=await tab();
    await p.locator('#soundTabs button').filter({hasText:/^Icon$/}).click();
    await p.getByRole('radio',{name:'Graphite'}).check();
    assert.match(await tab(),/^blob:/);
    await p.getByRole('radio',{name:'Cobalt'}).check();
    assert.equal(await tab(),own);
    const mark=await p.locator('.brand svg').innerHTML();
    assert.ok(mark.length>2000,'No icon beside the name');
    await p.click('#soundClose');
    assert.ok(await p.isHidden('#soundSheet'));
    // Android opens the same page under this address. Its launcher cannot follow a choice.
    const phone=await ctx.browser().newPage(),address='https://mpx.invalid/portable/';
    await phone.route(address,route=>route.fulfill({contentType:'text/html; charset=utf-8',path:path.join(root,'.local','MPX Portable.html')}));
    await phone.goto(address);
    await phone.click('#settings');
    assert.equal(await phone.locator('#soundTabs button').last().textContent(),'Developer');
    assert.equal(await phone.locator('#soundTabs button').filter({hasText:/^Icon$/}).count(),0);
    assert.equal(await phone.locator('.brand svg').innerHTML(),mark);
    await phone.close();
    await shot('open');
    await choose('#openFolder',demo);
    await p.waitForSelector('.tile');
    assert.equal(await status(),'6 releases · 8 tracks');
    await p.evaluate(()=>Promise.all([...document.images].map(i=>{i.loading='eager';return i.decode();})));
    assert.equal(await p.locator('.tile img').count(),6);
    assert.ok(await p.evaluate(()=>Array.from(document.images).every(i=>i.src.startsWith('blob:')&&i.naturalWidth>0)));
    await shot('shelf');
    await p.click('#list');
    assert.equal(await p.locator('#collection .track').count(),8);
    await p.click('#grid');
    await query('light between',2);
    await p.locator('.tile').nth(1).click();
    assert.match(await p.getAttribute('#album','title'),/Night Edition.*WFT-001R/i);
    assert.equal(await p.innerText('#artist'),'Iona Lume');
    assert.equal(await p.innerText('#year'),'2025');
    assert.equal((await p.innerText('#description')).split('2025').length,2);
    assert.equal(await p.locator('#description .kicker').count(),0);
    // Selecting a sleeve smoothly scrolls to the album. Two separate browser
    // calls can sample different scroll offsets even for perfectly aligned text.
    const [artist,year]=await p.evaluate(()=>['artist','year'].map(id=>
      document.getElementById(id).getBoundingClientRect().toJSON()));
    assert.ok([artist,year].every(box=>box.width>0&&box.height>0));
    assert.ok(year.x>=artist.x+artist.width-1&&year.y>=artist.y-1&&year.y+year.height<=artist.y+artist.height+1);
    assert.match(await p.innerText('#format'),/24 BIT.*96 kHz/i);
    await p.click('#info');
    assert.match(await p.innerText('#body'),/Weft Editions/);
    await p.keyboard.press('Escape');
    await query('no results here',0);
    assert.ok(await p.isVisible('#empty'));
    await query('WFT-001 ',2);
    await query('',6);
    console.log('Folder, six covers, eight tracks, metadata, editions, both views and search passed');
    assert.ok(await p.locator('#play[aria-label="Play"][title="Play"]').isVisible());
    await p.click('#play');
    await p.waitForFunction(playback);
    await p.waitForSelector('#play[aria-label="Pause"][title="Pause"]');
    assert.ok(await p.evaluate(()=>document.querySelector('audio').src.startsWith('blob:')));
    await noSession(p,true);
    await p.click('#toggle');
    assert.ok(await p.evaluate(()=>document.querySelector('audio').paused));
    await p.locator('#seek').evaluate(a=>{a.value='45';a.dispatchEvent(new Event('input'));});
    await p.waitForFunction(()=>document.querySelector('audio').currentTime>9);
    await p.click('#toggle');
    await p.waitForFunction(playback);
    await p.getByRole('button',{name:'Queue Low Sun Choir'}).click();
    await p.getByRole('button',{name:'Queue Low Sun Choir'}).click();
    await p.click('#queue');
    assert.equal(await p.locator('dialog li').count(),2);
    await p.keyboard.press('Escape');
    await p.click('#next');
    await p.waitForFunction(()=>document.querySelector('#song').textContent==='Low Sun Choir');
    await p.waitForFunction(playback);
    await p.click('#queue');
    assert.equal(await p.locator('dialog li').count(),1);
    await p.evaluate(()=>{const a=document.querySelector('audio');a.currentTime=a.duration-0.18;});
    await p.waitForFunction(()=>document.querySelector('#count').textContent==='');
    await p.waitForFunction(playback);
    assert.equal(await p.locator('dialog li').count(),0);
    await p.click('dialog button[aria-label=Close]');
    assert.equal(await p.innerText('#song'),'Low Sun Choir');
    assert.ok(await p.evaluate(()=>document.querySelector('audio').currentTime<4));
    await p.click('#prev');
    await p.waitForFunction(playback);
    assert.equal(await p.innerText('#song'),'Light Between Islands');
    await p.click('#toggle');
    await p.getByRole('button',{name:'Queue Low Sun Choir'}).click();
    await p.getByRole('button',{name:'Queue Light Between Islands'}).click();
    await p.click('#queue');
    await p.getByRole('button',{name:'Remove Low Sun Choir'}).click();
    assert.match(await p.innerText('dialog li'),/Light Between Islands/);
    await p.getByRole('button',{name:'Clear queue'}).click();
    assert.equal(await p.innerText('#count'),'');
    await p.keyboard.press('Escape');
    await query('Kite Service',1);
    assert.equal(await p.innerText('#album'),'Relay');
    await p.click('#play');
    await p.waitForFunction(playback);
    assert.equal(await p.innerText('#song'),'Last Tram East');
    assert.match(await p.innerText('#tracks time'),/^0:2[01]$/);
    await query('',6);
    await query('Orris Vale',1);
    assert.equal(await p.innerText('#album'),'Petal Logic');
    await p.click('#play');
    await p.waitForFunction(playback);
    assert.match(await p.innerText('#format'),/24 BIT.*48 kHz/i);
    await p.locator('#tracks .track button:last-child').click();
    console.log('Native FLAC, MP3, WAV playback, pause, seek, manual and automatic queue progression passed');
    // Hold the first FLAC read so the old queue can be opened mid-import.
    await p.evaluate(()=>{
      const read=Blob.prototype.arrayBuffer;
      Blob.prototype.arrayBuffer=function(...args){
        Blob.prototype.arrayBuffer=read;
        return new Promise(resolve=>{window.resumeImport=()=>resolve(read.apply(this,args));});
      };
    });
    await p.locator('#files').setInputFiles(song);
    await p.waitForFunction(()=>typeof window.resumeImport==='function');
    await p.click('#queue');
    assert.equal(await p.locator('dialog li').count(),1);
    await p.evaluate(()=>window.resumeImport());
    await p.waitForFunction(()=>document.querySelector('#status').textContent==='1 release · 1 track');
    assert.equal(await p.innerText('#count'),'');
    assert.ok(await p.evaluate(()=>document.querySelector('audio').paused&&!document.querySelector('audio').hasAttribute('src')));
    assert.equal(await p.locator('dialog[open]').count(),0,'Previous queue still open after replacement');
    assert.equal(await p.locator('dialog li').count(),0,'Stale queue actions still attached');
    await p.click('#play');
    await p.waitForFunction(playback);
    assert.equal(await p.innerText('#song'),'Light Between Islands');
    await p.click('#toggle');
    console.log('Opening the previous queue during replacement left only the new selection playable');
    await p.locator('#hero img').evaluate(img=>img.decode());
    assert.equal(await p.innerText('#artist'),'Iona Lume');
    await choose('#openFiles',[bare]);
    await p.waitForFunction(()=>document.querySelector('#song').textContent==='Low Sun Choir');
    assert.equal(await p.locator('#hero img').count(),0);
    await choose('#openFiles',[bare,path.join(first,'cover.jpg')]);
    await p.locator('#hero img').evaluate(img=>img.decode());
    await p.click('#play');
    await p.waitForFunction(playback);
    await p.setViewportSize({width:390,height:844});
    assert.ok(await p.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await shot('narrow');
    await p.reload();
    assert.ok(await p.isVisible('#welcome'));
    assert.equal(await p.locator('img,audio[src]').count(),0);
    assert.equal(await p.evaluate(()=>document.querySelector('#files').files.length),0);
    // Exercise filename fallback and text-only rendering using bytes from the demo.
    const demoBytes=fs.readFileSync(bare).subarray(0,32);
    await choose('#openFiles',[{name:'07 - Artist - <em>Title.flac',
      mimeType:'audio/flac',buffer:demoBytes}]);
    await p.waitForSelector('.tile');
    assert.match(await p.innerText('#tracks'),/<em>Title/);
    assert.equal(await p.locator('#tracks em').count(),0);
    assert.equal(await p.innerText('#artist'),'Artist');
    assert.ok(await p.locator('#year').isHidden());
    assert.equal(await p.innerText('#credit'),'Artist');
    assert.ok(!(await p.getAttribute('#album','title')).includes('Night Edition'));
    await p.reload();
    await id3Credits(p,choose,query,path.dirname(demo));
    // Device-local reload and mobile controls, still on the single offline file.
    const ready=()=>p.waitForFunction(()=>!document.querySelector('#openFiles').disabled);
    const saved=()=>p.waitForFunction(()=>document.querySelector('#localState').textContent==='Saved in this browser');
    const press=name=>p.getByRole('button',{name,exact:true}).click();
    const action=(name,args)=>p.evaluate(([name,args])=>window.mobileAction(name,args),[name,args]);
    const reload=async()=>{await p.reload();await ready();};
    const checkPhone=async width=>{
      await p.setViewportSize({width,height:740});
      assert.ok(await p.locator('.brand svg').evaluate(icon=>{
        const r=icon.getBoundingClientRect();
        return icon.checkVisibility({opacityProperty:true,visibilityProperty:true})&&
          r.width>0&&r.height>0&&r.left>=0&&r.right<=innerWidth&&r.top>=0&&r.bottom<=innerHeight;
      }),'Header icon hidden at '+width);
      assert.ok(await p.evaluate(()=>{
        const controls=['prev','toggle','next','queue','seek','manage'].map(id=>
          document.getElementById(id).getBoundingClientRect());
        return document.documentElement.scrollWidth<=innerWidth&&controls.every(r=>
          r.left>=0&&r.right<=innerWidth&&r.height>=40&&r.width>=40);
      }),'Phone layout broke at '+width);
    };
    await reload();
    assert.ok(await p.isVisible('#welcome'));
    await choose('#openFiles',copies);
    assert.equal(await p.innerText('#localState'),'Session only');
    for(const width of [320,360,390,430])await checkPhone(width);
    await p.click('#manage');
    await p.keyboard.press('Escape');
    await reload();
    assert.ok(await p.isVisible('#welcome'),'Opening the prompt saved without consent');
    await choose('#openFiles',copies);
    await p.click('#play');
    await p.waitForFunction(playback);
    await noSession(p,true);
    await p.evaluate(()=>shareControls('true'));
    await noSession(p,true);
    await p.click('#settings');
    await press('Devices');
    assert.equal(await p.isChecked('#soundCar'),false);
    await p.check('#soundCar');
    await p.click('#soundClose');
    assert.ok(await p.evaluate(()=>{
      const s=navigator.mediaSession;
      return localStorage.getItem('mpx.controls.v1')==='1'&&s.playbackState==='playing'&&
        s.metadata?.title==='Light Between Islands'&&s.metadata.artist==='Iona Lume'&&position.duration>0;
    }));
    await action('pause');
    await action('seekto',{seekTime:5});
    await p.waitForFunction(()=>document.querySelector('audio').currentTime>=4.9);
    await p.evaluate(()=>{
      window.revoked={...navigator.mediaSession.actions};
      shareControls('0');
      revoked.play();
    });
    await noSession(p);
    await p.evaluate(()=>{
      shareControls('1','storage');
      revoked.nexttrack();
      revoked.seekto({seekTime:12});
    });
    assert.ok(await p.evaluate(()=>navigator.mediaSession.playbackState==='paused'&&
      navigator.mediaSession.metadata?.title==='Light Between Islands'&&Math.abs(position.position-5)<.1));
    await p.evaluate(()=>shareControls(null,'clear'));
    await noSession(p);
    await p.evaluate(()=>{
      shareControls('1');
      const stalePlay=navigator.mediaSession.actions.play;
      shareControls('0',false); // Callback arrives ahead of the storage event.
      stalePlay();
    });
    await noSession(p);
    await p.evaluate(()=>{
      shareControls('1','storage');
      window.beforeHide=navigator.mediaSession.actions.nexttrack;
      dispatchEvent(new Event('pagehide'));
      dispatchEvent(new Event('mpxcontrolschange'));
    });
    await noSession(p);
    await p.evaluate(()=>{
      dispatchEvent(new Event('pageshow'));
      beforeHide();
    });
    assert.ok(await p.evaluate(()=>navigator.mediaSession.playbackState==='paused'&&
      navigator.mediaSession.metadata?.title==='Light Between Islands'&&document.querySelector('audio').paused));
    await p.evaluate(()=>{
      const read=Storage.prototype.getItem;
      Storage.prototype.getItem=function(key){
        if(key==='mpx.controls.v1')throw new DOMException('Unavailable','SecurityError');
        return read.call(this,key);
      };
      try{dispatchEvent(new Event('mpxcontrolschange'));}
      finally{Storage.prototype.getItem=read;}
    });
    await noSession(p);
    await p.evaluate(()=>dispatchEvent(new Event('mpxcontrolschange')));
    assert.ok(await p.evaluate(()=>navigator.mediaSession.actions.play&&Math.abs(position.position-5)<.1));
    await press('Queue Light Between Islands');
    await press('Queue Low Sun Choir');
    await press('Queue Low Sun Choir');
    await p.click('#queue');
    await press('Move down Light Between Islands');
    assert.match(await p.locator('dialog li').first().innerText(),/Low Sun Choir/);
    await p.keyboard.press('Escape');
    await p.click('#manage');
    await press('Save on this device');
    await saved();
    // Remove the selected files to prove that playback uses the saved bytes.
    for(const file of copies)fs.unlinkSync(file);
    await reload();
    await saved();
    assert.equal(await p.innerText('#count'),'3');
    assert.equal(await p.innerText('#song'),'Light Between Islands');
    assert.ok(await p.evaluate(()=>document.querySelector('audio').paused));
    await p.waitForFunction(()=>Math.abs(document.querySelector('audio').currentTime-5)<0.5);
    await p.locator('#hero img').evaluate(img=>img.decode());
    assert.ok(await p.evaluate(()=>!navigator.mediaSession.metadata&&!window.position));
    await action('play');
    await p.waitForFunction(playback);
    await p.waitForFunction(()=>navigator.mediaSession.metadata?.title==='Light Between Islands');
    await action('nexttrack');
    await p.waitForFunction(playback);
    await p.waitForFunction(()=>navigator.mediaSession.metadata?.title==='Low Sun Choir');
    assert.equal(await p.innerText('#song'),'Low Sun Choir');
    assert.equal(await p.innerText('#count'),'2');
    await p.locator('#hero img').evaluate(img=>img.decode());
    await action('pause');
    await p.click('#queue');
    await press('Remove Light Between Islands');
    assert.equal(await p.locator('dialog li').count(),1);
    await p.keyboard.press('Escape');
    await reload();
    await saved();
    assert.equal(await p.innerText('#count'),'1');
    assert.equal(await p.innerText('#song'),'Low Sun Choir');
    // Reload in the same task as the edit, before IndexedDB can read its
    // generation. Repeated restores must preserve duplicate queue entries.
    for(const count of [2,1,2,1]){
      const navigation=p.waitForEvent('load');
      await p.evaluate(add=>{
        if(add)document.querySelector('#tracks [aria-label="Queue Low Sun Choir"]').click();
        else{
          document.getElementById('queue').click();
          document.querySelector('#panel [aria-label="Remove Low Sun Choir"]').click();
        }
        location.reload();
      },count===2);
      await navigation;
      await ready();
      await saved();
      assert.equal(await p.innerText('#count'),String(count));
    }
    // Picking other files and a failed replacement both preserve the saved selection.
    await choose('#openFiles',[replacement]);
    assert.match(await p.innerText('#localState'),/Session only/);
    await p.evaluate(()=>{
      const put=IDBObjectStore.prototype.put;
      IDBObjectStore.prototype.put=function(value,key){
        if(key==='state')throw new DOMException('Full','QuotaExceededError');
        return put.apply(this,arguments);
      };
    });
    await p.click('#manage');
    await press('Replace saved copy');
    await ready();
    assert.match(await p.innerText('#localState'),/not saved/);
    await reload();
    await saved();
    assert.equal(await p.innerText('#song'),'Low Sun Choir');
    assert.equal(await p.innerText('#count'),'1');
    // A paused restore must not take the active tab’s revision.
    await p.waitForFunction(()=>{
      const audio=document.querySelector('audio');
      return audio.readyState>=1&&!audio.seeking;
    });
    await action('seekto',{seekTime:5});
    assert.ok(await p.evaluate(()=>!navigator.mediaSession.metadata&&!window.position));
    await p.click('#queue');
    await press('Clear queue');
    await p.keyboard.press('Escape');
    const settled=()=>!sessionStorage.length&&!document.querySelector('audio').seeking;
    await p.waitForFunction(settled);
    await saved();
    const other=await ctx.newPage();
    other.setDefaultTimeout(30_000);
    await other.addInitScript(()=>{
      document.addEventListener('seeked',()=>{window.restoredSeek=true;},true);
    });
    await other.goto(html);
    await other.waitForSelector('#player');
    await other.waitForFunction(()=>window.restoredSeek);
    await other.waitForFunction(settled);
    assert.ok(await other.evaluate(()=>{
      const audio=document.querySelector('audio');
      return audio.paused&&Math.abs(audio.currentTime-5)<0.5;
    }));
    assert.equal(await other.innerText('#count'),'');
    await press('Queue Light Between Islands');
    await p.waitForFunction(settled);
    await saved();
    // Both changes happen before IndexedDB can reject the first stale write.
    await other.evaluate(()=>{
      const add=document.querySelector('#tracks [aria-label="Queue Low Sun Choir"]');
      add.click();add.click();
    });
    assert.equal(await other.innerText('#count'),'2');
    await other.waitForFunction(()=>document.querySelector('#localState').textContent.includes('not saved'));
    await other.reload();
    await other.waitForSelector('#player');
    assert.equal(await other.innerText('#count'),'1');
    await other.click('#queue');
    assert.match(await other.locator('dialog li').innerText(),/Light Between Islands/);
    await other.keyboard.press('Escape');
    console.log('Two stale queue edits cannot replace a committed queue across tabs');
    await p.click('#manage');
    await press('Delete offline copy');
    await press('Cancel');
    await saved();
    await p.click('#manage');
    await press('Delete offline copy');
    await press('Delete now');
    await ready();
    assert.ok(await p.isVisible('#welcome'));
    assert.equal(await p.locator('img,audio[src],dialog li').count(),0);
    await noSession(p);
    await other.getByRole('button',{name:'Queue Low Sun Choir'}).click();
    await other.waitForFunction(()=>document.querySelector('#localState').textContent.includes('not saved'));
    await other.close();
    await reload();
    assert.ok(await p.isVisible('#welcome'),'Stale queue writes recreated deleted music');
    await p.addInitScript(()=>{
      IDBFactory.prototype.open=()=>{throw new DOMException('Unavailable','SecurityError');};
    });
    await reload();
    await choose('#openFiles',[replacement]);
    await p.click('#manage');
    await press('Save on this device');
    await ready();
    assert.match(await p.innerText('#localState'),/not saved/);
    await p.click('#play');
    await p.waitForFunction(playback);
    await p.waitForFunction(()=>navigator.mediaSession.playbackState==='playing');
    await action('pause');
    console.log('Phone layout, opt-in reload, media controls, queue, quota rollback, deletion and denied storage passed');
    assert.deepEqual(errors,[]);
    assert.deepEqual(external,[]);
    console.log('Individual files, embedded art, sidecar, missing art, fallback, replacement, reload and narrow layout passed');
    console.log('No external requests, browser errors or CSP violations');
  }finally{await browser.close();}
}
run().catch(e=>{console.error(e);process.exitCode=1;});
