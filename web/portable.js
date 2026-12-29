// Standalone MPX. Only explicit offline copies leave tab memory for IndexedDB.
// Originals are read-only. All audio and images are served from local blobs.
(() => {
'use strict';
const $=id=>document.getElementById(id);
const audio=$('audio');
const el=(tag,content,cls)=>{
  const node=document.createElement(tag);
  if(content!=null)node.textContent=content;
  if(cls)node.className=cls;
  return node;
};
const button=(label,fn)=>{const b=el('button',label,'action');b.onclick=fn;return b;};
const attr=(node,name,value)=>node.setAttribute('aria-'+name,String(value));
const icon=(node,name)=>node.querySelector('use').setAttribute('href','#i-'+name);
const time=s=>Number.isFinite(s)?Math.floor(s/60)+':'+String(Math.floor(s%60)).padStart(2,'0'):'–:––';
const join=values=>values.filter(Boolean).join(' · ');
const collator=new Intl.Collator(undefined,{numeric:true,sensitivity:'base'});
const fold=value=>value.normalize('NFD').replace(/\p{M}/gu,'').toLowerCase();
const stem=name=>name.replace(/\.[^.]+$/,'');
// Directory drops supply relative paths separately. Keep the original File
// so selecting a large volume never reads whole tracks into memory.
const droppedPaths=new WeakMap();
const relative=file=>droppedPaths.get(file)||file.webkitRelativePath||file.name;
const folder=file=>relative(file).split('/').slice(0,-1).join('/');
const formats=['flac','mp3','wav','wave','m4a','aac','mp4','ogg','oga','opus','webm','weba','aif','aiff','alac','caf'];
const pictures=['jpg','jpeg','png','webp'];
const ext=file=>file.name.split('.').pop().toLowerCase();
let timer;
function notify(msg){
  clearTimeout(timer); $('notice').hidden=false; $('notice').textContent=msg;
  timer=setTimeout(()=>$('notice').hidden=true,4200);
}

// Metadata stays untrusted. Only raster signatures become images, never tag URLs.
const utf8=new TextDecoder();
const bytes=(view,p,n)=>new Uint8Array(view.buffer,view.byteOffset+p,Math.min(n,view.byteLength-p));
const text=(view,p,n)=>utf8.decode(bytes(view,p,n));
function raster(view,p=0){
  if(p+12>view.byteLength)return null;
  if(view.getUint32(p)>>>8===0xffd8ff)return 'image/jpeg';
  if(view.getUint32(p)===0x89504e47&&view.getUint32(p+4)===0x0d0a1a0a)return 'image/png';
  if(text(view,p,4)==='RIFF'&&text(view,p+8,4)==='WEBP')return 'image/webp';
  return null;
}
function tag(t,key,value){
  key=key.trim().toLowerCase().replace(/[ _-]/g,'');
  value=value.replace(/\0+$/,'').trim();
  if(!key||key.length>80||!value)return;
  const values=t.tags[key]??=[];
  if(values.length<24)values.push(value.slice(0,2048));
}
function comments(view,t){
  let p=4+view.getUint32(0,true);
  const count=view.getUint32(p,true);
  p+=4;
  for(let i=0;i<Math.min(count,512);i++){
    const n=view.getUint32(p,true);
    p+=4;
    if(p+n>view.byteLength)break;
    if(n<=16384){
      const pair=text(view,p,n),split=pair.indexOf('=');
      if(split>0)tag(t,pair.slice(0,split),pair.slice(split+1));
    }
    p+=n;
  }
}
function picture(t,view,offset,size){
  // The block header gives the raster offset. Leave the full image file-backed.
  let p=8+view.getUint32(4);
  p+=4+view.getUint32(p);
  p+=16;
  const length=view.getUint32(p);
  p+=4;
  const mime=raster(view,p);
  if(mime&&length>=12&&p+length<=size&&(!t.art||view.getUint32(0)===3))
    t.art=t.file.slice(offset+p,offset+p+length,mime);
}
// Metadata is optional. Losing the source while reading it must not
// replace a working collection and its queue with unreadable tracks.
class SourceUnavailable extends Error {}
async function readSource(file,offset,size){
  try{
    const bytes=await file.slice(offset,offset+size).arrayBuffer();
    if(bytes.byteLength===size)return new DataView(bytes);
  }catch{/* Treat a rejected read like a short read. */}
  throw new SourceUnavailable();
}
async function flac(t,head){
  async function read(offset,size){
    if(offset+size<=head.byteLength)return new DataView(head.buffer,offset,size);
    return readSource(t.file,offset,size);
  }
  let p=4;
  for(let i=0;i<128&&p+4<=t.file.size&&p<64*1024*1024;i++){
    const block=(await read(p,4)).getUint32(0);
    const kind=(block>>>24)&127,n=block&0xffffff;
    p+=4;
    if(p+n>t.file.size)break;
    if(kind===0&&n===34){
      const data=await read(p,34),flags=data.getUint32(10);
      t.rate=flags>>>12;
      t.channels=((flags>>>9)&7)+1;
      t.bits=((flags>>>4)&31)+1;
      const frames=(flags&15)*4294967296+data.getUint32(14);
      if(t.rate&&frames)t.duration=frames/t.rate;
    }
    if(kind===4&&n<=1024*1024)comments(await read(p,n),t);
    if(kind===6&&n>=32){
      const header=await read(p,Math.min(n,4096));
      try{picture(t,header,p,n);}catch{/* Skip a malformed picture. */}
    }
    if(block>>>31)break;
    p+=n;
  }
}

// Common uncompressed ID3v2.3/4 text frames and RIFF INFO fields in the prefix.
function id3(t,v){
  const version=v.getUint8(3);
  if(![3,4].includes(version)||v.getUint8(5)&0xc0)return;
  const sync=n=>((n>>>24)<<21)|(((n>>>16)&127)<<14)|(((n>>>8)&127)<<7)|(n&127);
  const end=Math.min(v.byteLength,10+sync(v.getUint32(6)));
  const names={TIT2:'title',TPE1:'artist',TPE2:'albumartist',TALB:'album',TYER:'date',
    TDRC:'date',TRCK:'tracknumber',TPOS:'discnumber',TCON:'genre',TCOM:'composer',TEXT:'lyricist',TBPM:'bpm'};
  for(let p=10;p+10<=end;){
    const key=text(v,p,4),raw=v.getUint32(p+4),n=version===4?sync(raw):raw;
    const flagged=v.getUint8(p+9);
    p+=10;
    if(!n||p+n>end)break;
    if(!flagged&&n<=16384&&(names[key]||key==='TXXX')){
      const data=bytes(v,p+1,n-1);
      const codec=['windows-1252',data[0]===254?'utf-16be':'utf-16le','utf-16be','utf-8'][v.getUint8(p)];
      if(codec){
        const value=new TextDecoder(codec).decode(data);
        if(key==='TXXX'){
          const [label,field]=value.split('\0',2);
          if(field)tag(t,label,field);
        }else if(version===4){
          // ID3v2.4 §4.2 separates values at decoded nulls. UTF-16 bytes can be zero within a letter.
          for(const field of value.split('\0'))if(field)tag(t,names[key],field);
        }else tag(t,names[key],value.split('\0',1)[0]);
      }
    }
    p+=n;
  }
}
function wave(t,v){
  const names={INAM:'title',IART:'artist',IPRD:'album',ICRD:'date',IPRT:'tracknumber',
    ITRK:'tracknumber',IGNR:'genre',ICMT:'comment',IMUS:'composer',IWRI:'writer'};
  let byteRate=0;
  for(let p=12;p+8<=v.byteLength;){
    const key=text(v,p,4),n=v.getUint32(p+4,true);
    p+=8;
    if(key==='fmt '&&n>=16){
      t.channels=v.getUint16(p+2,true);
      t.rate=v.getUint32(p+4,true);
      byteRate=v.getUint32(p+8,true);
      t.bits=v.getUint16(p+14,true);
    }
    if(key==='data'&&byteRate)t.duration=n/byteRate;
    if(key==='LIST'&&text(v,p,4)==='INFO'){
      const end=Math.min(v.byteLength,p+n);
      for(let i=p+4;i+8<=end;){
        const field=names[text(v,i,4)],size=v.getUint32(i+4,true);
        if(field&&size<=16384&&i+8+size<=end)tag(t,field,text(v,i+8,size));
        i+=8+size+(size&1);
      }
    }
    p+=n+(n&1);
  }
}
async function inspect(file,images,dir=folder(file)){
  const t={file,size:file.size,mime:file.type,tags:Object.create(null),format:ext(file).toUpperCase()};
  try{
    const v=await readSource(file,0,Math.min(file.size,65536));
    if(text(v,0,4)==='fLaC'){t.mime='audio/flac';await flac(t,v);}
    else if(text(v,0,3)==='ID3')id3(t,v);
    else if(text(v,0,4)==='RIFF'&&text(v,8,4)==='WAVE')wave(t,v);
  }catch(error){
    if(error instanceof SourceUnavailable)throw error;
    // Incomplete metadata must not prevent trying the native decoder.
  }
  t.audio={sample_rate:t.rate,channels:t.channels,bits:t.bits,duration:t.duration};
  const get=key=>t.tags[key]?.[0]||'';
  t.dir=dir;
  const base=stem(file.name),number=base.match(/^(\d{1,3})[ ._-]+/);
  const parts=base.slice(number?.[0].length||0).split(' - ');
  const artist=parts.length>1?parts.shift():'';
  t.title=get('title')||parts.join(' - ')||base;
  t.artist=t.tags.artist?.join(', ')||get('albumartist')||artist||'Unknown artist';
  t.album=get('album')||dir.split('/').pop()||'Loose tracks';
  t.albumArtist=get('albumartist')||t.artist;
  t.year=(get('date')||get('year')).slice(0,4);
  t.edition=get('edition');
  t.track=parseInt(get('tracknumber')||get('track')||number?.[1],10)||0;
  t.disc=parseInt(get('discnumber')||get('disc'),10)||1;
  t.key=JSON.stringify([dir,t.album,t.albumArtist,t.year,t.edition,get('catalognumber')]);
  t.search=fold(join([file.name,t.title,t.artist,t.album,t.albumArtist,t.edition,t.year,
    get('catalognumber'),get('genre'),get('composer'),get('label'),t.format]));
  if(!t.art){
    for(const name of [base.toLowerCase(),'cover','folder','front','album']){
      const image=images.get(dir+'/'+name);
      if(!image)continue;
      if(!image.blob)image.blob=sidecar(image.file);
      t.art=await image.blob;
      if(t.art){t.side=t.art;break;}
    }
  }
  return t;
}
async function sidecar(file){
  try{
    const mime=raster(new DataView(await file.slice(0,12).arrayBuffer()));
    if(mime)return file.slice(0,file.size,mime);
  }catch{/* The shelf can also render without a cover. */}
  return null;
}

let library=[],results=[],selected,current,order=[],queue=[],layout='grid',limit=48,mediaURL;
const artURLs=new Map();
const rowTracks=new WeakMap();
function cover(node,t){
  const art=t.art||t.release.art;
  node.replaceChildren();
  if(!art)return;
  if(!artURLs.has(art))artURLs.set(art,URL.createObjectURL(art));
  const image=new Image();
  image.alt='';
  image.loading=node.id?'eager':'lazy';
  image.decoding='async';
  image.onerror=()=>image.remove();
  image.src=artURLs.get(art);
  node.append(image);
}
function format(t){
  return join([t.format,t.bits&&t.bits+' BIT',t.rate&&t.rate/1000+' kHz']);
}
function controls(){
  const active=current&&wantsPlay();
  icon($('play'),active&&current===selected?'pause':'play');
  $('play').title=active&&current===selected?'Pause':'Play';
  attr($('play'),'label',$('play').title);
  icon($('toggle'),active?'pause':'play');
  attr($('toggle'),'label',active?'Pause':'Play');
  $('toggle').disabled=!current&&!selected;
  $('seek').disabled=!current||!Number.isFinite(duration());
  $('count').textContent=queue.length||'';
  $('next').disabled=!successor();
  $('prev').disabled=!current;
}
function now(t){
  $('song').textContent=t.title;
  $('by').textContent=t.artist;
  $('format').textContent=format(t);
  $('duration').textContent=time(t.duration);
  cover($('thumb'),t);
}
function trackRow(t,list=false){
  const row=el('div',null,'track');
  rowTracks.set(row,t);
  row.classList.toggle('active',selected===t);
  const b=button('',()=>{select(t);start(t,list?results:t.release.tracks);});
  b.className='';
  const label=list?join([t.title,t.artist,t.album,t.edition]):t.title;
  b.title=label;
  b.append(el('span',t.track?String(t.track).padStart(2,'0'):'–'),el('b',label));
  const add=button('+',()=>{syncJoin();queue.push(t);queueChanged();notify('Added to queue');});
  add.className='';
  attr(add,'label','Queue '+t.title);
  add.title='Add to queue';
  row.append(b,el('time',time(t.duration)),add);
  return row;
}
// A loose collection may be one release with thousands of tracks. Expose
// adjacent rows on scroll or keyboard activation. Playback, search and the
// queue always operate on the entire release, independent of this window.
function showTracks(t){
  const panel=$('tracks'),tracks=t.release.tracks,chunk=64;
  const at=tracks.indexOf(t);
  let lo=Math.floor(at/chunk)*chunk,hi=Math.min(tracks.length,lo+chunk);
  const earlier=button('Earlier tracks',()=>extend(true,true));
  const later=button('More tracks',()=>extend(false,true));
  function extend(before,keyboard){
    if(selected!==t||!panel.contains(before?earlier:later))return;
    const start=before?Math.max(0,lo-chunk):hi;
    const end=before?lo:Math.min(tracks.length,hi+chunk);
    if(start===end)return;
    const old=panel.scrollHeight;
    const rows=tracks.slice(start,end).map(item=>trackRow(item));
    if(before){
      lo=start;
      earlier.after(...rows);
      earlier.hidden=!lo;
      panel.scrollTop+=panel.scrollHeight-old;
    }else{
      hi=end;
      later.before(...rows);
      later.hidden=hi===tracks.length;
    }
    if(keyboard)rows[before?rows.length-1:0].querySelector('button').focus();
  }
  const rows=tracks.slice(lo,hi).map(item=>trackRow(item));
  panel.onscroll=null;
  panel.replaceChildren(...rows);
  if(lo)panel.prepend(earlier);
  if(hi<tracks.length)panel.append(later);
  if(tracks.length>chunk){
    panel.scrollTop=0;
    if(at>lo){
      const row=rows[at-lo].getBoundingClientRect(),view=panel.getBoundingClientRect();
      if(row.bottom>view.bottom)panel.scrollTop=row.top-view.top;
    }
    panel.onscroll=()=>{
      // Tabbing to a boundary scrolls it into view. Let Enter reveal the
      // adjacent chunk before moving focus to its first or last song.
      if(document.activeElement===earlier||document.activeElement===later)return;
      if(panel.scrollTop<20)extend(true,false);
      else if(panel.scrollTop+panel.clientHeight>panel.scrollHeight-20)extend(false,false);
    };
  }else panel.scrollTop=0;
}
function select(t){
  selected=t;
  $('featured').hidden=!t;
  controls();
  if(!t)return;
  $('album').textContent=t.album;
  $('album').title=join([t.album,t.edition,t.tags.catalognumber?.[0]]);
  $('artist').textContent=t.albumArtist;
  $('year').textContent=t.year.trim();
  cover($('hero'),t);
  showTracks(t);
  for(const row of document.querySelectorAll('#collection .track'))row.classList.toggle('active',rowTracks.get(row)===t);
  for(const tile of document.querySelectorAll('.tile'))attr(tile,'current',tile.dataset.release===t.release.id);
  if(!current)now(t);
}
function browse(keep=false){
  const words=fold($('query').value).trim().split(/\s+/).filter(Boolean);
  results=words.length?library.filter(t=>words.every(w=>t.search.includes(w))):library;
  $('empty').hidden=results.length>0;
  $('empty').textContent='No matches. Try an artist, album or song.';
  const grid=$('collection');
  grid.replaceChildren();
  grid.classList.toggle('rows',layout==='list');
  const displayed=new Set();
  $('more').hidden=true;
  for(const t of results){
    if(layout==='grid'&&displayed.has(t.release))continue;
    if(grid.childElementCount>=limit){$('more').hidden=false;break;}
    if(layout==='list'){grid.append(trackRow(t,true));continue;}
    displayed.add(t.release);
    const tile=el('button',null,'tile'),art=el('div',null,'art');
    tile.dataset.release=t.release.id;
    tile.title=join([t.album,t.edition,t.year]);
    tile.append(art,el('strong',t.album),el('small',join([t.albumArtist,t.year,t.edition])));
    cover(art,t);
    tile.onclick=()=>{
      select(t);
      window.scrollTo({top:0,behavior:matchMedia('(prefers-reduced-motion:reduce)').matches?'instant':'smooth'});
    };
    grid.append(tile);
  }
  select(keep&&results.includes(selected)?selected:results[0]);
}

// Keep the same row objects for repeated queue entries. Only advance consumes
// one, after a skip or a real playback boundary.
function successor(){
  return queue[0]||order[order.indexOf(current)+1]||null;
}
function queueChanged(){
  engine.refresh();
  controls();
  checkpoint();
}
const sound=listening(audio,notify);
const report=sound.diagnostics;
const engine=continuous({
  diagnostics:report,
  route:sound.route,
  next:successor,
  read:async (item,signal)=>async (start,end,rangeSignal=signal)=>{
    rangeSignal.throwIfAborted();
    const data=await item.file.slice(start,end).arrayBuffer();
    rangeSignal.throwIfAborted();
    return new Uint8Array(data);
  },
  warm(){}, // Picker and saved files are already local.
  advance,end:advance,tick,
  fail(error,seconds,cursor){
    if(!current||mediaURL)return;
    report.log(report.current,'play.failed');
    // Once decoding starts, a rejected frame must never reach another
    // decoder. Unsupported formats are handled before starting the engine.
    playRequested=false;
    if(!cursor.unannounced&&cursor.item===current)resumeAt=seconds;
    controls();
    platform.reset();
    notify('Playback stopped. Check the file or output device and try again.');
  }
});

// Scope OS callbacks to one occurrence, even when the queue repeats a file.
const platform=mediaControls();
function mediaControls(){
  const key='mpx.controls.v1';
  let enabled=allowed(),active=null,away=false,played=false,restored=false,initial=0;
  const actions={
    play:()=>{if(!wantsPlay())toggle();},
    pause,
    stop:()=>{pause();engine.stop();seek(0);},
    previoustrack:previous,
    nexttrack:skip,
    seekto:e=>seek(e.seekTime),
    seekbackward:e=>relative(e,-1),
    seekforward:e=>relative(e,1)
  };
  function relative(event,direction){
    const offset=event.seekOffset??10;
    if(Number.isFinite(offset)&&offset>0)seek(position()+direction*offset);
  }
  function allowed(){
    try{return localStorage.getItem(key)==='1';}catch{return false;}
  }
  // Browsers implement different subsets of the API.
  function attempt(fn){try{return fn();}catch{}}
  function clear(){
    if(!active)return;
    const {media}=active;
    active=null;
    for(const name of Object.keys(actions))attempt(()=>media.setActionHandler(name,null));
    attempt(()=>media.metadata=null);
    attempt(()=>media.playbackState='none');
    attempt(()=>media.setPositionState());
  }
  function reset(){
    clear();
    played=restored=false;
    initial=0;
  }
  function dispatch(session,run,event={}){
    if(active!==session)return;
    if(away||!allowed())return clear();
    if(engine.transitioning||!current||(mediaURL&&(audio.ended||audio.error)))return;
    run(event);
  }
  function sync(nativeStarted=false){
    if(!current||engine.transitioning)return clear();
    if(playRequested&&!paused()&&(engine.active?engine.seconds>initial:nativeStarted))played=true;
    if(away||!enabled||!(played||restored)||!allowed())return clear();
    if(!active){
      const media=attempt(()=>navigator.mediaSession);
      if(!media)return;
      const session=active={media};
      for(const [name,run] of Object.entries(actions))
        attempt(()=>media.setActionHandler(name,event=>dispatch(session,run,event)));
    }
    // A saved, paused queue can accept Play and Seek without announcing
    // the restored file, duration or cursor to the system.
    if(!played)return;
    const {media}=active;
    if(!active.published){
      active.published=true;
      attempt(()=>media.metadata=new MediaMetadata({title:current.title,artist:current.artist,album:current.album}));
    }
    const playing=!paused();
    const changed=active.playing!==playing;
    if(changed){
      active.playing=playing;
      attempt(()=>media.playbackState=playing?'playing':'paused');
    }
    const length=duration(),rate=mediaURL?audio.playbackRate:1;
    const at=Math.min(length,Math.max(0,position()));
    if(!Number.isFinite(length)||length<=0||!Number.isFinite(at)||!Number.isFinite(rate)||rate<=0){
      active.length=0;
      attempt(()=>media.setPositionState());
    }else if(changed||length!==active.length||rate!==active.rate||at<active.at||
        at-active.at>=.5||(!playing&&at!==active.at)){
      Object.assign(active,{length,rate,at});
      attempt(()=>media.setPositionState({duration:length,playbackRate:rate,position:at}));
    }
  }
  function preference(){
    enabled=allowed();
    if(enabled)sync();
    else clear();
  }
  window.addEventListener('mpxcontrolschange',preference);
  window.addEventListener('storage',event=>{if(event.key===key||event.key===null)preference();});
  window.addEventListener('pagehide',()=>{
    away=true;
    clear();
    // A timer can already have fired while play() is still unsettled.
    if(nativeAttempt)pause();
  });
  window.addEventListener('pageshow',()=>{away=false;preference();});
  audio.addEventListener('ratechange',()=>{if(mediaURL)sync();});
  return {sync,reset,restore(){restored=true;sync();},anchor(){initial=engine.seconds;}};
}
// Restoring a paused player is read-only, including its asynchronous seek
// and page lifecycle events. Queue edits still checkpoint independently.
let resumeAt=0,passive=true,playRequested=false;
function paused(){
  return engine.active?engine.paused:!mediaURL||audio.paused;
}
// The toggle follows intent. Media Session and checkpoints use the actual clock.
let nativeAttempt=null,pausedAt=-Infinity;
function wantsPlay(){
  return nativeAttempt?.timer!=null||!paused();
}
function retireNative(){
  if(nativeAttempt?.timer!=null)clearTimeout(nativeAttempt.timer);
  nativeAttempt=null;
  pausedAt=-Infinity;
}
function duration(){
  return mediaURL?audio.duration:current?.duration;
}
function position(){
  return engine.active?engine.seconds:resumeAt||(mediaURL&&audio.currentTime)||0;
}
// The audio clock can cross a boundary between UI ticks. Settle it before
// editing the queue, skipping or pairing a saved cursor with its position.
function syncJoin(){
  if(engine.transitioning)engine.refresh();
}
function checkpointPlayback(){
  if(!passive)checkpoint();
}
function unload(){
  retireNative();
  platform.reset();
  passive=true;
  playRequested=false;
  engine.stop();
  resumeAt=0;
  if(mediaURL){
    sound.pause();
    audio.removeAttribute('src');
    audio.preload='none';
    audio.load();
    URL.revokeObjectURL(mediaURL);
    mediaURL=null;
  }
  $('elapsed').textContent='0:00';
  $('seek').value=0;
}
function loadNative(metadata=false){
  mediaURL=URL.createObjectURL(current.file);
  audio.src=mediaURL;
  if(metadata){
    audio.preload='metadata';
    audio.load();
  }
}
function playNative(){
  const op=report.current;
  report.log(op,'media.open');
  if(!mediaURL)loadNative();
  // WebKit can stall for seconds after repeated pause/play across tasks.
  // Keep first play and ordinary gestures synchronous. Only a rapid resume
  // waits for a quiet interval, without seeking or replacing the source.
  const quiet=35,attempt=nativeAttempt={};
  function begin(){
    if(attempt!==nativeAttempt)return;
    attempt.timer=null;
    sound.media();
    audio.play().then(()=>{
      if(attempt!==nativeAttempt)return;
      nativeAttempt=null;
      report.log(op,'media.started');
      if(!audio.paused&&!audio.ended&&!audio.error)platform.sync(true);
    },error=>{
      // Even on the same URL a newer play may already have succeeded.
      if(attempt!==nativeAttempt)return;
      retireNative();
      playRequested=false;
      report.log(op,error.name==='AbortError'?'play.cancelled':
        error.name==='NotAllowedError'?'media.denied':'media.failed');
      if(error.name==='AbortError')return;
      platform.reset();
      controls();
      notify(error.name==='NotAllowedError'?'Press Play to begin.':'This browser could not play the file. Check the format or reopen your music.');
    });
  }
  if(performance.now()-pausedAt<quiet)attempt.timer=setTimeout(begin,quiet);
  else begin();
}
function play(){
  report.start('play.requested');
  passive=false;
  playRequested=true;
  if(engine.active)engine.resume();
  else if(mediaURL||!engine.start(current,resumeAt))playNative();
  else platform.anchor();
  platform.sync();
  controls();
  checkpoint();
}
function start(t,sequence=t.release.tracks,restoreAt=null){
  unload();
  current=t;
  order=sequence;
  now(t);
  if(restoreAt===null){play();return;}
  // Restore paused. Defer opening a context until a user gesture.
  resumeAt=restoreAt>=t.duration?0:restoreAt;
  if(t.mime==='audio/flac'&&t.audio.duration&&window.AudioContext)tick();
  else loadNative(true);
  platform.restore();
  controls();
}
function pause(){
  if(paused()&&!nativeAttempt)return;
  report.log(report.current,'play.paused');
  platform.sync();
  playRequested=false;
  if(engine.active){
    engine.pause();
    tick();
    controls();
    checkpointPlayback();
  }else{
    const queued=nativeAttempt?.timer!=null;
    retireNative();
    pausedAt=performance.now();
    if(!queued)sound.pause();
    controls();
    platform.sync();
  }
}
function toggle(){
  if(!current){if(selected)start(selected);return;}
  if(wantsPlay())pause();else play();
}
function advance(joined=null){
  report.log(report.current,'play.ended');
  const next=joined||successor();
  if(!next){
    retireNative();
    playRequested=false;
    platform.reset();
    if(!mediaURL){
      engine.stop();
      resumeAt=0;
      tick();
      checkpointPlayback();
    }
    controls();
    return;
  }
  const queued=queue[0]===next&&queue.shift();
  if(queued&&$('panel').open&&$('body').querySelector('ol'))showQueue();
  const sequence=queued?next.release.tracks:order;
  select(next);
  if(joined){
    platform.reset();
    current=next;
    order=sequence;
    now(next);
    if(engine.adopt(next)){
      if(current!==next)return;
      tick();
      controls();
      checkpoint();
      return;
    }
  }
  start(next,sequence);
}
$('play').onclick=()=>current===selected?toggle():start(selected);
$('toggle').onclick=toggle;
function skip(){
  syncJoin();
  if(successor())advance();
}
$('next').onclick=skip;
function previous(){
  if(!current)return;
  syncJoin();
  const prior=order[order.indexOf(current)-1];
  if(!prior||position()>3){seek(0);return;}
  select(prior);start(prior,order);
}
$('prev').onclick=previous;
function seek(seconds,restoring=false){
  syncJoin();
  const length=duration();
  if(!current||!Number.isFinite(length)||!Number.isFinite(seconds))return;
  if(!restoring)passive=false;
  const at=Math.max(0,Math.min(seconds,length));
  if(mediaURL){
    resumeAt=0;
    audio.currentTime=at;
  }else{
    if(engine.active){engine.seek(at);platform.anchor();}
    else resumeAt=at;
    tick();
    checkpointPlayback();
  }
}
$('seek').oninput=()=>{
  const fraction=Number($('seek').value)/100;
  syncJoin();
  seek(duration()*fraction);
};
function tick(){
  const length=duration(),at=position();
  if(engine.active)resumeAt=at;
  if(Number.isFinite(length)&&length){
    if(current&&!paused()&&Date.now()-lastCheckpoint>=10000)checkpoint();
    $('elapsed').textContent=time(at);
    $('seek').value=at*100/length;
  }
  platform.sync();
}
// A load() during a skip can dispatch events after Web Audio took over.
audio.ontimeupdate=()=>{if(mediaURL)tick();};
audio.onloadedmetadata=()=>{
  if(!mediaURL||!current||!Number.isFinite(audio.duration))return;
  current.duration=audio.duration;
  if(resumeAt>0)seek(resumeAt<audio.duration?resumeAt:0,true);
  platform.sync();
  $('duration').textContent=time(current.duration);
  for(const row of document.querySelectorAll('.track')){
    if(rowTracks.get(row)===current)row.querySelector('time').textContent=time(current.duration);
  }
  controls();
};
audio.onpause=audio.onplay=()=>{if(mediaURL){controls();platform.sync();checkpointPlayback();}};
audio.onseeked=()=>{if(mediaURL){platform.sync();checkpointPlayback();}};
audio.onended=()=>{if(mediaURL&&current&&audio.ended)advance();};
audio.onerror=()=>{
  if(mediaURL&&current&&audio.error){
    report.log(report.current,'media.failed');
    retireNative();
    playRequested=false;
    platform.reset();
    controls();
    notify('Cannot play this file. Try another format or reopen your music.');
  }
};

function panel(title){
  const body=$('body');
  body.replaceChildren(el('h2',title));
  attr($('panel'),'label',title);
  if(!$('panel').open)$('panel').showModal();
  return body;
}
const creditLabels=new Map([['vocals','Vocalist']]);
for(const role of ['Songwriter','Producer','Vocalist','Composer','Lyricist','Writer']){
  creditLabels.set(role.toLowerCase(),role);
  creditLabels.set(role.toLowerCase()+'s',role);
}
$('info').onclick=()=>{
  const t=selected,body=panel('Recording details');
  body.append(el('p',t.title),el('p',join([format(t),t.channels&&t.channels+' ch',t.duration&&time(t.duration)])));
  const fields=el('dl');
  fields.append(el('dt','File'),el('dd',t.file.name));
  const rows=new Map();
  for(const [key,values] of Object.entries(t.tags)){
    const label=creditLabels.get(key);
    if(!label)rows.set(key,values);
    else{
      if(!rows.has(label))rows.set(label,new Set());
      for(const value of values)rows.get(label).add(value);
    }
  }
  for(const [label,values] of rows)fields.append(el('dt',label),el('dd',join([...values])));
  body.append(fields);
};
function showQueue(){
  const body=panel('Up next');
  if(!queue.length){body.append(el('p','Use + beside a song to add it to the queue.'));return;}
  const list=el('ol');
  queue.forEach((t,i)=>{
    const row=el('li');
    // A join can consume the first row just as a queued action arrives.
    const index=()=>{
      const before=queue.length;
      syncJoin();
      return i-(before-queue.length);
    };
    const choose=button(t.title,()=>{
      const at=index();
      if(at<0)return;
      queue.splice(at,1);$('panel').close();select(t);start(t);
    });
    choose.append(el('small',join([t.artist,t.album,t.edition])));
    const change=(label,symbol,offset)=>{
      const action=button(symbol,()=>{
        const at=index(),target=at+offset;
        if(at<0||target<0)return;
        queue.splice(at,1);
        if(offset)queue.splice(target,0,t);
        queueChanged();showQueue();
        body.querySelectorAll('li')[Math.min(target,queue.length-1)]?.firstChild.focus();
      });
      action.className='';
      attr(action,'label',label+' '+t.title);
      action.title=label;
      action.disabled=i+offset<0||i+offset>=queue.length;
      return action;
    };
    choose.className='';
    row.append(choose,change('Move up','↑',-1),change('Move down','↓',1),change('Remove','×',0));
    list.append(row);
  });
  body.append(list,button('Clear queue',()=>{syncJoin();queue=[];queueChanged();showQueue();}));
}
$('queue').onclick=showQueue;
for(const name of ['grid','list'])$(name).onclick=()=>{
  layout=name;limit=48;
  for(const n of ['grid','list'])attr($(n),'pressed',n===layout);
  browse(true);
};
let debounce;
$('query').oninput=()=>{clearTimeout(debounce);debounce=setTimeout(()=>{limit=48;browse();},90);};
$('more').onclick=()=>{limit+=48;browse(true);};

function releaseCollection(){
  clearTimeout(debounce);
  if($('panel').open)$('panel').close();
  $('body').replaceChildren();
  $('tracks').onscroll=null;
  current=selected=null;
  queue=[];order=[];library=[];results=[];limit=48;
  unload();
  for(const url of artURLs.values())URL.revokeObjectURL(url);
  artURLs.clear();
  $('album').removeAttribute('title');
  for(const id of ['collection','tracks','hero','thumb','album','artist','year','by','song','format'])
    $(id).replaceChildren();
  $('query').value='';
  $('duration').textContent=time(NaN);
  controls();
}
function install(tracks,state=null){
  const albums=new Map();
  for(const t of tracks){
    if(!albums.has(t.key))albums.set(t.key,{id:String(albums.size),tracks:[]});
    t.release=albums.get(t.key);
    t.release.tracks.push(t);
    t.release.art??=t.art;
  }
  for(const release of albums.values())release.tracks.sort((a,b)=>
    a.disc-b.disc||a.track-b.track||collator.compare(a.file.name,b.file.name));
  // A listener may have opened a dialog while this selection was loading.
  // Retire its callbacks together with the old files, only after a successful read.
  releaseCollection();
  library=Array.from(albums.values()).flatMap(a=>a.tracks);
  (state?tracks:library).forEach((t,i)=>{t.index=i;t.id=String(i);});
  $('status').textContent=albums.size+' '+(albums.size===1?'release':'releases')+' · '+library.length+' '+(library.length===1?'track':'tracks');
  $('sources').append($('pickers'));
  $('openFolder').title=$('openFiles').title='Replace this collection and queue';
  $('welcome').hidden=true;
  for(const id of ['sources','search','shelf','player'])$(id).hidden=false;
  browse();
  if(state){
    const valid=i=>Number.isSafeInteger(i)&&i>=0&&i<library.length;
    if(Array.isArray(state.queue)&&state.queue.every(valid))queue=state.queue.map(i=>tracks[i]);
    if(valid(state.current)){
      const t=tracks[state.current];
      const sequence=Array.isArray(state.order)&&state.order.every(valid)&&state.order.includes(t.index)
        ?state.order.map(i=>tracks[i]):t.release.tracks;
      select(t);
      start(t,sequence,Number.isFinite(state.position)&&state.position>0?state.position:0);
    }
    controls();
  }
  window.scrollTo(0,0);
}
// Limit concurrent metadata reads on both import and restore.
async function inspectAll(files,read,report=true){
  let index=0,done=0,cancelled=false;
  const rows=new Array(files.length);
  async function worker(){
    while(!cancelled&&index<files.length){
      const i=index++;
      rows[i]=await read(files[i]);
      if(!cancelled&&report&&++done%100===0)$('status').textContent=done+' / '+files.length;
    }
  }
  try{
    await Promise.all(Array.from({length:Math.min(6,files.length)},worker));
  }catch(error){
    cancelled=true; // Late reads must not update progress for a new selection.
    throw error;
  }
  return rows;
}
async function openFiles(files){
  const tracks=files.filter(file=>formats.includes(ext(file))&&file.size&&!file.name.startsWith('._'));
  if(!tracks.length){notify('No music found. Choose audio files or a music folder.');return;}
  const images=new Map();
  for(const file of files){
    if(pictures.includes(ext(file))&&file.size<=16*1024*1024)
      images.set(folder(file)+'/'+stem(file.name).toLowerCase(),{file});
  }
  tracks.sort((a,b)=>collator.compare(relative(a),relative(b)));
  if(busy)return;
  const op=report.start('catalog.begin');
  const previous=$('status').textContent;
  setBusy(true);
  $('status').textContent='Reading '+tracks.length+'…';
  $('notice').hidden=true;
  try{
    const rows=await inspectAll(tracks,file=>inspect(file,images));
    checkpointPlayback();
    linked=false;
    install(rows);
    report.log(op,'catalog.ready');
  }catch(error){
    report.log(op,'catalog.failed');
    $('status').textContent=previous;
    notify(error instanceof SourceUnavailable
      ?'Could not read a track. Reconnect the drive and choose the folder again.'
      :'Could not open this selection. Try another folder or a smaller batch.');
  }finally{
    setBusy(false);
  }
}
// One private offline selection per document. Store only audio and artwork
// actually used by the selection. Never store a handle or write to a source.
let busy=false,savedId=null,linked=false,lastCheckpoint=0,problem='';
// Some local-file origins span multiple documents. Scope automatic reopen
// to this path without writing the path itself to the database name.
let db,dbName,writeFailed=false,revision=0;
function setBusy(value){
  busy=value;
  $('openFiles').disabled=$('openFolder').disabled=$('manage').disabled=value;
  $('status').classList.toggle('busy',value);
  $('storage').hidden=!library.length&&!savedId;
  $('localState').textContent=problem||(linked?'Saved in this browser':
    savedId?'Session only · Another copy is saved':'Session only');
  $('manage').textContent=linked?'Manage offline':savedId?'Saved copy':'Keep offline';
}
async function connect(create){
  if(db)return db;
  if(!dbName){
    const path=new TextEncoder().encode(location.pathname);
    const key=await crypto.subtle.digest('SHA-256',path);
    dbName='mpx-portable-v1-'+Array.from(new Uint8Array(key),n=>n.toString(16).padStart(2,'0')).join('');
  }
  return new Promise((resolve,reject)=>{
    const request=indexedDB.open(dbName,1);
    let blocked=false,empty=false;
    request.onblocked=()=>{blocked=true;reject();};
    request.onupgradeneeded=()=>{
      // A first visit must leave no database or consent marker behind.
      if(!create||blocked){empty=true;request.transaction.abort();return;}
      request.result.createObjectStore('player');
    };
    request.onerror=()=>empty?resolve(null):reject();
    request.onsuccess=()=>{
      const conn=request.result;
      if(blocked){conn.close();return;}
      conn.onversionchange=()=>{conn.close();db=null;};
      conn.onclose=()=>{db=null;};
      db=conn;
      resolve(conn);
    };
  });
}
// State and audio share an atomic commit. Compare the saved generation inside
// each write transaction so an older tab cannot undo deletion or replacement.
function transaction(conn,mode,run){
  return new Promise((resolve,reject)=>{
    const tx=conn.transaction('player',mode),store=tx.objectStore('player');
    const request=store.get('state');
    let result,failure;
    tx.oncomplete=()=>resolve(result);
    tx.onabort=()=>reject(failure||tx.error);
    request.onsuccess=()=>{
      try{result=run(store,request.result);}
      catch(error){failure=error;tx.abort();}
    };
  });
}
function update(expected,write){
  return transaction(db,'readwrite',(store,state)=>{
    if((state?.id??null)!==expected)throw Error();
    write(store,state);
  });
}
function progress(id){
  syncJoin();
  return {id,queue:queue.map(t=>t.index),order:order.map(t=>t.index),
    current:current?.index,position:position()};
}
// Reload can tear down the page between the IndexedDB generation check
// and its put. Keep just the latest uncommitted indices and time in this
// tab. A record is usable only with its matching, still-saved collection.
function discardPending(){
  try{sessionStorage.removeItem(dbName);}catch{/* IndexedDB still works. */}
}
// Coalesce edits while a write is open. Only a completed transaction advances
// revision. If it fails, none of its dependent edits can be submitted.
let writing=null,queued=null;
function persist(state){
  const {id}=state;
  // A reload can race the completion callback. In that case only our own
  // in-flight commit, never another tab's next revision, can be the parent.
  try{sessionStorage.setItem(dbName,JSON.stringify({base:revision,parent:writing?.token,state}));}
  catch{discardPending();}
  if(writing){queued=state;return;}
  const next=revision+1;
  const token=Array.from(crypto.getRandomValues(new Uint32Array(4))).join('-');
  const snapshot={...state,revision:next,token};
  writing=snapshot;
  update(id,(store,previous)=>{
    if(!Number.isSafeInteger(next)||(previous.revision??0)!==next-1)throw Error();
    store.put(snapshot,'state');
  }).then(()=>{
    if(id!==savedId)return;
    revision=next;
    writing=null;
    const latest=queued;
    queued=null;
    if(latest)persist(latest);
    else discardPending();
  },()=>{
    if(id!==savedId)return;
    writing=queued=null;
    discardPending();
    if(!linked)return;
    writeFailed=true;
    problem='Changes not saved. Reload to check the offline copy.';
    setBusy(busy);
  });
}
function checkpoint(){
  if(!linked||writeFailed)return;
  lastCheckpoint=Date.now();
  persist(progress(savedId));
}
function recover(state){
  let pending;
  try{pending=JSON.parse(sessionStorage.getItem(dbName));}catch{/* Use committed state. */}
  if(pending?.state?.id===state.id&&Number.isSafeInteger(pending.base)&&
      (pending.base===revision||(pending.base+1===revision&&pending.parent&&pending.parent===state.token)))
    return pending.state;
  discardPending();
}
window.addEventListener('pagehide',checkpointPlayback);
document.addEventListener('visibilitychange',()=>{if(document.hidden)checkpointPlayback();});

async function restore(){
  setBusy(true);
  try{
    const conn=await connect(false);
    if(!conn)return;
    const entry=await transaction(conn,'readonly',(store,state)=>({state,files:store.get('files')}));
    const data=entry.files.result;
    let state=entry.state;
    if(!data&&!state){discardPending();return;}
    savedId=state?.id??null;
    if(typeof savedId!=='string'||!savedId||data?.id!==savedId||
        !Array.isArray(data.tracks)||!data.tracks.length)throw Error();
    revision=state.revision??0;
    const pending=recover(state);
    if(pending)state=pending;
    $('status').textContent='Opening saved music…';
    const images=new Map(),empty=new Map();
    const tracks=await inspectAll(data.tracks,async row=>{
      const file=row.blob;
      const size=file instanceof Blob?file.size:file instanceof ArrayBuffer&&file.byteLength;
      if(!size||typeof row.name!=='string'||typeof row.dir!=='string')throw Error();
      const t=await inspect(new File([file],row.name,{type:row.type}),empty,row.dir);
      if(!t.art&&row.side!=null){
        const image=data.art[row.side];
        if(!images.has(image)){
          const blob=image instanceof ArrayBuffer?new Blob([image]):image;
          if(blob instanceof Blob&&blob.size<=16*1024*1024)images.set(image,sidecar(blob));
        }
        t.art=t.side=await images.get(image);
      }
      return t;
    });
    install(tracks,state);
    linked=true;
    if(state===pending)checkpoint();
  }catch{
    $('status').textContent='Local only';
    problem=savedId?'Saved copy unreadable. Delete it or choose files.':'Browser storage unavailable';
    notify(problem);
  }finally{setBusy(false);}
}
async function snapshot(){
  // A cloned File or a slice can still depend on the picker path in Chromium.
  // Materialize every byte before opening the atomic replacement transaction.
  // Small copies use buffers directly for WebKit stores without Blob support.
  const buffers=storageSize()<=32*1024*1024;
  async function copy(source){
    if(buffers){
      const bytes=await source.arrayBuffer();
      if(bytes.byteLength!==source.size)throw Error();
      return bytes;
    }
    const parts=[],chunk=2*1024*1024;
    for(let offset=0;offset<source.size;offset+=chunk){
      const bytes=await source.slice(offset,offset+chunk).arrayBuffer();
      if(bytes.byteLength!==Math.min(chunk,source.size-offset))throw Error();
      parts.push(new Blob([bytes]));
    }
    return new Blob(parts,{type:source.type});
  }
  const art=[],ids=new Map(),tracks=[];
  for(const t of library){
    $('localState').textContent='Copying '+(tracks.length+1)+' / '+library.length+'…';
    if(t.side&&!ids.has(t.side)){
      ids.set(t.side,art.length);
      art.push(await copy(t.side));
    }
    tracks.push({name:t.file.name,dir:t.dir,type:t.file.type,blob:await copy(t.file),side:ids.get(t.side)});
  }
  return {tracks,art};
}
function storageSize(){
  const covers=new Set(library.map(t=>t.side).filter(Boolean));
  return library.reduce((n,t)=>n+t.file.size,0)+Array.from(covers).reduce((n,b)=>n+b.size,0);
}
async function saveOffline(){
  if(busy||linked||!library.length)return;
  $('panel').close();
  setBusy(true);
  $('localState').textContent='Saving offline copy…';
  try{
    await connect(true);
    const id=Array.from(crypto.getRandomValues(new Uint32Array(4))).join('-');
    const data=await snapshot();
    data.id=id;
    $('localState').textContent='Saving offline copy…';
    await update(savedId,store=>{
      store.put(data,'files');
      store.put(progress(id),'state');
    });
    savedId=id;
    discardPending();
    revision=0;
    writing=queued=null;
    problem='';
    writeFailed=false;
    linked=true;
    checkpoint();
    notify('Saved in this browser. Reopen this file to listen.');
  }catch{
    problem='Copy not saved. Check storage or reload.';
    notify('Could not save. Your original files are unchanged.');
  }finally{setBusy(false);}
}
async function removeOffline(){
  if(busy||!savedId)return;
  $('panel').close();
  setBusy(true);
  try{
    await update(savedId,store=>store.clear());
    savedId=null;
    writing=queued=null;
    discardPending();
    problem='';
    if(linked){
      linked=false;
      releaseCollection();
      for(const id of ['sources','search','shelf','player'])$(id).hidden=true;
      $('welcome').hidden=false;
      $('welcome').querySelector('small').before($('pickers'));
      $('openFolder').title=$('openFiles').title='';
      $('status').textContent='Local only';
      window.scrollTo(0,0);
    }
    notify('Offline copy and queue deleted.');
  }catch{
    problem='Deletion failed. Reload to check the offline copy.';
    notify(problem);
  }finally{setBusy(false);}
}
$('manage').onclick=()=>{
  const body=panel('Offline music'),actions=el('div',null,'options');
  if(!linked&&library.length){
    const size=storageSize();
    const tracks=library.length===1?'1 track':library.length+' tracks';
    body.append(el('p',tracks+' · '+Math.ceil(size/1048576)+' MiB of audio and artwork'));
    body.append(el('p','Copy this selection, file and folder names, queue and listening position into this browser? Anyone with this profile may be able to access them. Use a private device.'));
    body.append(el('p','Reopens paused. Clearing browser data or running low on space can remove this copy. Keep your originals.'));
    if(savedId)body.append(el('p','Saving replaces the previous offline selection and its queue.'));
    const save=button(savedId?'Replace saved copy':'Save on this device',saveOffline);
    save.classList.add('primary');
    actions.append(save);
  }else body.append(el('p','Your music, queue and position are saved in this browser. Open a new selection to listen for one session or replace this copy.'));
  if(savedId){
    const remove=button('Delete offline copy',()=>{
      const confirm=panel('Delete offline copy?');
      confirm.append(el('p','Remove all saved music, artwork, queue and progress from this browser. Your original files stay untouched.'+
        (linked?' Playback will stop.':'')));
      const yes=button('Delete now',removeOffline);
      yes.classList.add('danger');
      const options=el('div',null,'options');
      options.append(button('Cancel',()=>$('panel').close()),yes);
      confirm.append(options);
    });
    remove.classList.add('danger');
    actions.append(remove);
  }
  body.append(actions);
};
$('files').accept=[...formats,...pictures].map(name=>'.'+name).join(',');
$('openFolder').hidden=!('webkitdirectory' in $('folder'));
for(const name of ['folder','files']){
  const input=$(name);
  $(name==='folder'?'openFolder':'openFiles').onclick=()=>input.click();
  input.onchange=()=>{
    const files=Array.from(input.files);
    input.value='';
    if(!busy)void openFiles(files);
  };
}
$('startup').hidden=true;
$('pickers').hidden=false;
void restore().then(()=>{
  if(!library.length&&!$('openFolder').hidden&&document.activeElement===document.body)
    $('openFolder').focus({preventScroll:true});
});
// Read the drag data store only inside the drop event. A failed directory
// traversal must never become a partially opened selection.
async function* children(entry){
  if(entry.kind==='directory'){
    yield* entry.values();
    return;
  }
  const reader=entry.createReader();
  for(;;){
    const batch=await new Promise((ok,fail)=>reader.readEntries(ok,fail));
    if(!batch.length)return;
    yield* batch;
  }
}
async function dropped(data){
  const roots=Array.from(data.items).filter(i=>i.kind==='file');
  if(roots.length>100000)throw Error();
  const files=Array.from(data.files||[]);
  if(!roots.length)return files;
  // Chromium's legacy entries can fail on a local HTML page. Ask for all
  // handles before the first await, while the drop still grants access.
  const handles=roots.map(item=>item.getAsFileSystemHandle?.());
  const legacy=roots.map(item=>item.webkitGetAsEntry?.());
  const entries=await Promise.all(handles);
  const pending=entries.map((entry,i)=>({entry:entry||legacy[i],prefix:''}));
  if(pending.every(({entry})=>!entry))return files;
  const selectedFiles=[];
  let visited=0;
  while(pending.length){
    const {entry,prefix}=pending.pop();
    if(!entry||++visited>100000||prefix.length>4096)throw Error();
    if(entry.kind==='file'||entry.isFile){
      const extName=ext(entry);
      if(!formats.includes(extName)&&!pictures.includes(extName))continue;
      selectedFiles.push({entry,prefix});
    }else if(entry.kind==='directory'||entry.isDirectory){
      for await(const child of children(entry)){
        if(visited+pending.length>=100000)throw Error();
        pending.push({entry:child,prefix:prefix+entry.name+'/'});
      }
    }else throw Error();
  }
  return inspectAll(selectedFiles.reverse(),async ({entry,prefix})=>{
    const file=entry.kind==='file'?await entry.getFile():await new Promise((ok,fail)=>entry.file(ok,fail));
    droppedPaths.set(file,prefix+file.name);
    return file;
  },false);
}
function acceptsDrop(){
  return !busy&&!library.length&&!$('welcome').hidden&&$('welcome').hasAttribute('data-drop')
    &&!document.querySelector('dialog[open]');
}
window.addEventListener('dragover',event=>{
  if(!event.dataTransfer?.types.includes('Files'))return;
  event.preventDefault();
  event.dataTransfer.dropEffect=acceptsDrop()?'copy':'none';
});
window.addEventListener('drop',async event=>{
  if(!event.dataTransfer?.types.includes('Files'))return;
  event.preventDefault();
  if(!acceptsDrop())return;
  const previous=$('status').textContent;
  setBusy(true);
  $('status').textContent='Opening selection…';
  let files;
  try{
    files=await dropped(event.dataTransfer);
  }catch{
    notify('Could not open the entire drop. Choose a smaller music folder or use Choose files.');
    return;
  }finally{
    $('status').textContent=previous;
    setBusy(false);
  }
  await openFiles(files);
});
})();
