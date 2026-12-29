import {listening} from './sound.js';
import {createInsights,renderInsights} from './insights.js';
import {collectionHistory,collectionLabel} from './history.js';
import {continuous,queuePlan} from './gapless.js';
import {savedItems,savedVersions,localAudio,localCover,audioUrl,save,rename,offlineControls,playbackCache,openPlaylistCopy} from './local.js';
import {sleeve,dropSleeve,resetSleeves,suspendSleeves,labels,restored,saveLabels,shelfHint,primeShelf} from './visual.js';
import {organize} from './organize.js';
import {lists} from './lists.js';
import {explore} from './explore.js';
const $=id=>document.getElementById(id);
const audio=$('audio'), id=crypto.randomUUID();
// The library and its offline store stay on the same origin. Only the playback
// room is selected per window. A new window starts in the shared room.
const roomKey='mpx.playback.session.v1';
const roomSlot=(()=>{
  try{
    const value=sessionStorage.getItem(roomKey);
    return /^[1-8]$/.test(value)?Number(value):0;
  }catch{return 0;}
})();
let rejoinReason='';
function sessionReply(result,slot){
  return result?.session===slot&&Number.isSafeInteger(result.rev)&&result.rev>=0&&
    typeof result.session_rev==='string'&&/^[a-f0-9]{32}[.][0-9]+$/.test(result.session_rev)&&
    result.session_rev.split('.')[1]===String(result.rev);
}
const el=(tag,content,cls)=>{const node=document.createElement(tag);if(content!=null)node.textContent=content;if(cls)node.className=cls;return node;};
// WebKit can skip implicit button stops. Explicit zero keeps DOM order
// without handling Tab or changing the system keyboard preference.
for(const control of document.querySelectorAll(':is(button,select):not([tabindex])'))control.tabIndex=0;
const button=(label,fn)=>{const b=el('button',label,'action');b.tabIndex=0;b.onclick=fn;return b;};
const time=value=>Number.isFinite(value)?Math.floor(value/60)+':'+String(Math.floor(value%60)).padStart(2,'0'):'–:––';
const attr=(node,name,value)=>node.setAttribute('aria-'+name,String(value));
const icon=(node,name)=>node.querySelector('use').setAttribute('href','#i-'+name);
const codec=t=>t.mime.slice(6).toUpperCase().replace(/^MPEG$/,'MP3');
const format=t=>[codec(t),t.audio.bits&&t.audio.bits+' BIT',t.audio.sample_rate&&t.audio.sample_rate/1000+' kHz'].filter(Boolean).join(' · ');
const cache=new Map(),artUrls=new Map();
let items=[],selected,current,saved=[],library=[],layout='grid',view='library',online=false;
// Browsing another album must leave the playing occurrence intact.
let shownCopy=null,playingCopy=null,copyRequest=null;
const followsCopy=()=>shownCopy?.list.token===playingCopy?.list.token&&shownCopy?.index===playingCopy?.index;
let shuffle=false,repeat='off',shuffled=[],reverse=false,fetching=false,searchIds=null,searchSerial=0;
let libraryComplete=false;
const collator=new Intl.Collator(undefined,{sensitivity:'base',numeric:true});
const albumOrder=(a,b)=>a.disc_no-b.disc_no||a.track_no-b.track_no;
// Device keys contain hashes. Preserve release order and use disc and
// track numbers inside each release so Play begins at its opening track.
async function offlineRows(){
  const rows=await savedItems(),order=new Map();
  for(const row of rows)if(!order.has(row.release))order.set(row.release,order.size);
  return rows.sort((a,b)=>order.get(a.release)-order.get(b.release)||albumOrder(a,b));
}
const albumTracks=({release},offline)=> (offline?saved:library).filter(x=>x.release===release).sort(albumOrder);
let state={rev:-1,queue:[]},recoverLibrary=false,isLocal=false,busy=false,timer,serial=0,loading=0,changing=false;
// Commands use the newest observed revision. Only a completed transition can
// suppress another poll of that revision (detail may be temporarily unavailable).
let appliedRev=-1,loadedOccurrence,pendingPause=null,pendingEnd=null,preparing=null;
let confirmingPause=null;
const preparations=new Map();
const sameTurn=(a,b)=>a.owner===b.owner&&a.occurrence===b.occurrence&&a.track===b.track;
const ownsTurn=()=>!rejoinReason&&!isLocal&&state.owner===id&&state.playing&&!pendingPause;
const loadedTurn=()=>current?.id===state.track&&loadedOccurrence===state.occurrence;
const awaitingStart=()=>ownsTurn()&&(!loadedTurn()||!!preparing||!!pendingEnd);
const remote=()=>!rejoinReason&&state.owner&&state.owner!==id&&!isLocal;
const ownsSource=()=>!rejoinReason&&!isLocal&&state.owner===id&&loadedTurn();
const checkpoint=()=>state.position_ms??0;
const cursorFields=()=>({track:state.track,occurrence:state.occurrence});
let lastReport=-Infinity,alignment=null,alignedSource='',scrub=null,scrubTimer;
// The room expires after 15 s and can coalesce 3 s of heartbeats. Leave
// another 2 s of margin. Count time in flight, including a stalled poll.
const outputLeaseMs=10000;
let requestNumber=0,reconcileAfter=0;
const requestTime=()=>({mono:performance.now(),wall:Date.now(),number:++requestNumber});
let outputLease=null,outputTimer;
function remaining(stamp){
  return outputLeaseMs-Math.max(performance.now()-stamp.mono,Date.now()-stamp.wall);
}
function checkOutput(){
  if(!outputLease||remaining(outputLease)>0)return;
  outputLease=null;
  if(!isLocal)platform.reset();
  if(!ownsTurn())return;
  // Latch the local stop until an authoritative pause or a different turn.
  // Reconnection by itself must never restart the buffered source.
  pendingPause=state;
  pendingEnd=null;
  cancelPreparation();
  cancelScrub();
  pauseOutput();
  updateControls();
  notify('Playback paused. Reconnect and press Play to continue.');
}
function outputDeadline(){
  checkOutput();
  // A browser can round an early timer down to the preceding tick.
  if(outputLease)outputTimer=setTimeout(outputDeadline,Math.max(1,Math.ceil(remaining(outputLease))));
}
document.addEventListener('visibilitychange',checkOutput);
window.addEventListener('pageshow',checkOutput);
function confirmOutput(next,stamp){
  checkOutput();
  if(next.owner!==id||!next.playing){
    clearTimeout(outputTimer);
    outputLease=null;
  }else if(!outputLease||stamp.mono>=outputLease.mono){
    outputLease=stamp;
    clearTimeout(outputTimer);
    outputDeadline();
  }
}
const transfers=offlineControls({
  button,el,panel,notify,selected:()=>selected,offline:()=>view==='saved',
  busy:(value,progress)=>{
    busy=value;
    if(busy)downloadButton(progress,true);
    else updateControls();
  },
  detail:async(item,signal)=>{
    if(typeof item!=='string')return verifiedDetail(item,signal);
    const pinned=cache.get(item);
    if(pinned)return verifiedDetail(pinned,signal);
    const record=await call('detail',{track:item,prepare:true},signal);
    if(record.id!==item)throw Error('Recording changed. Refresh the library and try again.');
    return record;
  },
  refresh:async removed=>{
    if(removed&&isLocal&&(current?.id===removed.id||playingCopy?.list.tracks.includes(removed.id))){
      ++loading;
      stopOutput();temporary.clear();
      sound.pause();
      if(audio.src.startsWith('blob:'))URL.revokeObjectURL(audio.src);
      audio.removeAttribute('src');
      audio.load();
      current=playingCopy=null;
      $('song').textContent='Ready to play';
      $('by').textContent=$('format').textContent='';
      $('thumb').replaceChildren();
      delete $('thumb').dataset.key;
    }
    saved=await offlineRows();
    if(removed?.cover&&!saved.some(t=>t.cover===removed.cover)&&artUrls.has(removed.cover)){
      URL.revokeObjectURL(artUrls.get(removed.cover));
      artUrls.delete(removed.cover);
    }
    if(view==='saved')await browse();
    if(isLocal)output.refresh();
    updateControls();
  },
});
const collection=lists({saveList:transfers.batch,call,panel,button,el,notify,command,track,remote,getState:()=>state,getItems:()=>items,
  showCopy,deletedCopy(list){
    if(shownCopy?.list.token===list.token)select(selected);
    if(playingCopy?.list.token===list.token){
      pauseOutput();
      stopOutput();
      playingCopy=null;
      updateControls();
    }
  },
  lyrics:t=>details.lyrics(t),artist:t=>details.artist(t)});
// One output per player. The room still owns queue order and commands.
// A prepared successor can sound at the exact boundary, while its control
// acknowledgement is in flight. No third track is admitted before that ack.
const temporary=playbackCache(queueDetail);
let joining=null,nativeOnly=false,lastSeconds=0;
window.addEventListener('pagehide',()=>{cancelQueueTap();copyRequest=null;stopOutput();temporary.clear();sound.pause();});
// Selection and room position are never evidence of playback. The FLAC
// scheduler supplies its own occurrence and applies its exact gain cutoff.
const journal=collectionHistory(audio,path=>{
  if(!current||(!isLocal&&(!ownsSource()||!state.playing||preparing)))return;
  if(path==='media'&&(!nativeOnly||output.active||alignment||!audio.hasAttribute('src')||
      !sound.mediaReady()||(!isLocal&&(!outputLease||remaining(outputLease)<=0))))return;
  return {item:current,occurrence:loading,local:isLocal,repeat,shuffle,
    playlist:isLocal?!!playingCopy:!!state.playlist};
},notify,()=>output.drain());
const sound=listening(audio,notify,journal,{createInsights,renderInsights});
const report=sound.diagnostics;
let pendingPlay=0;
// The source picker shares this window's recorder. A rescan and a later
// collection reload are separate operations, even if both succeed.
export function scanStarted(){
  const id=report.start('catalog.scan');
  return ok=>report.log(id,ok?'catalog.scanned':'catalog.failed');
}
const output=continuous({
  diagnostics:report,
  route:sound.route,played:journal.played,
  read:temporary.read,warm:temporary.warm,next:successor,
  tick(){
    checkOutput();
    if(!output.active||output.transitioning)return;
    lastSeconds=output.seconds;
    paintPosition();
  },
  advance:joinNext,
  end(){
    if(!current)return;
    report.log(report.current,'play.ended');
    stopOutput();
    if(isLocal){
      lastSeconds=0;
      void adjacent(1,true);
    }else if(ownsTurn()&&loadedTurn()){
      pendingEnd=state;
      settle();
    }
    updateControls();
  },
  fail(error,seconds,cursor){
    report.log(report.current,'play.failed');
    journal.cut('interrupted');
    // A stream admitted for checked playback may have failed a CRC or
    // digest. Never reopen it via unchecked native playback. Device errors
    // also require an explicit retry against the confirmed occurrence.
    if(!current||(!isLocal&&(!ownsTurn()||!loadedTurn())))return;
    temporary.clear();
    if(joining)joining.pause=true;
    else if(isLocal){
      if(!cursor.unannounced&&cursor.item.id===current.id)lastSeconds=seconds;
    }else{
      pendingPause=state;
      settle();
    }
    updateControls();
    notify('Playback stopped. Check the recording and output device before retrying.');
  }
});
const platform=mediaControls();
function stopped(){return output.active?output.paused:audio.paused;}
function stopOutput(reason='unknown'){
  nativeAttempt=null;
  platform.reset();
  joining=null;
  output.stop();
  journal.stop(reason);
  temporary.warm(null);
}
function pauseOutput(){
  if(!stopped()||nativeAttempt)report.log(report.current,'play.paused');
  nativeAttempt=null;
  if(output.transitioning)stopOutput();
  else if(output.active)output.pause();
  journal.stop('paused');
  temporary.warm(null);
  sound.pause();
}
function outputSettings(){
  output.volume(audio.muted?0:audio.volume);
  const seconds=isLocal?Infinity:outputLease?Math.max(0,remaining(outputLease))/1000:0;
  output.lease(seconds);
  sound.lease(seconds);
}
const lyricClock={
  get currentTime(){return playhead();},
  set currentTime(value){seekTo(value);},
  get duration(){return trackDuration();},
  addEventListener:(...args)=>audio.addEventListener(...args)
};
const details=explore({panel,el,button,call,audio:lyricClock,select,items:()=>items,current:()=>current,remote,
  completeLibrary:(page,generation)=>view==='library'&&items===library&&libraryComplete&&!fetching&&
    reusable(page,generation)?library:null,
  localCover,format,partial:()=>!libraryComplete});

function copyStep(step,ended){
  const {rows,index}=playingCopy;
  let next=ended&&repeat==='one'?index:index+step;
  if(repeat==='album')next=(next+rows.length)%rows.length;
  return rows[next]?{...playingCopy,index:next}:null;
}
function successor(){
  if(!current||(!isLocal&&!ownsTurn()))return null;
  if(playingCopy){
    const next=copyStep(1,true);
    return next?next.rows[next.index]:null;
  }
  if(repeat==='one')return current;
  if(!isLocal&&state.queue.length)return cache.get(state.queue[0])??null;
  if(!isLocal&&(state.playlist||!libraryComplete))return null;
  const rows=albumSequence(),index=rows.findIndex(t=>t.id===current.id);
  if(index<0)return null;
  return rows[index+1]??(repeat==='album'?rows[0]:null);
}
function adopt(track){
  const follow=followsCopy()&&selected?.id===current?.id&&isLocal===(view==='saved');
  const prior=current,previous=playingCopy;
  // adopt() asks for the following prediction synchronously.
  if(previous){
    const next=copyStep(1,true);
    // A title edit can commit after this successor was scheduled.
    const row=next?.rows[next.index];
    if(!row||row.id!==track.id||row.copyToken!==track.copyToken)return false;
    track=row;
    playingCopy=next;
  }
  current=track;
  if(!output.adopt(track)){current=prior;playingCopy=previous;return false;}
  ++loading;
  joining=null;
  lastSeconds=output.seconds;
  alignment=null;
  cancelScrub();
  if(follow)select(track,playingCopy);
  now(track);
  paintPosition();
  updateControls();
  return true;
}
function joinNext(track){
  if(!output.active||joining)return;
  platform.reset();
  if(isLocal){
    if(!adopt(track)){stopOutput();void adjacent(1,true);}
    return;
  }
  checkOutput();
  if(!ownsTurn()||!loadedTurn()||!outputLease){stopOutput();return;}
  joining={track,turn:state};
  settle();
}
async function settleJoin(job){
  if(job!==joining||changing)return;
  const next=successor();
  if(!next||next.id!==job.track.id||!sameTurn(job.turn,state)||!ownsTurn()){
    stopOutput();
    if(ownsTurn()){pendingEnd=state;settle();}
    return;
  }
  const queued=state.queue.length&&repeat!=='one';
  job.turn=state;
  const ok=await command(queued?'next':'select',queued?{}:{track:next.id,here:true});
  if(!ok&&joining===job){
    // The request may have reached the room. Keep this job until a fresh
    // state read resolves it, including any Pause or skip during the wait.
    // Only a request begun after the failure can establish its outcome.
    reconcileAfter=requestNumber;
    job.uncertain=true;
    output.stop();
    journal.cut('interrupted');
    temporary.warm(null);
  }
}
function notify(msg,byTracks=false) {
  const notice=$('notice'),anchor=byTracks?$('tracks'):audio;
  if(notice.nextElementSibling!==anchor)anchor.before(notice);
  clearTimeout(timer);notice.hidden=false;notice.textContent=msg;
  timer=setTimeout(()=>notice.hidden=true,4000);
}
function connected(value) {
  if(!value)cancelQueueTap('Connection lost. Try adding the song again after reconnecting.');
  if(!value&&!isLocal)temporary.warm(null);
  if(!value&&!isLocal&&!ownsTurn())platform.reset();
  if (value&&!online) $('notice').hidden=true;
  online=value;
  $('connection').classList.toggle('online',value);
  $('connection').querySelector('b').textContent=value?($('connection').dataset.library||'Connected'):'Offline';
}
function requireRejoin(reason){
  if(rejoinReason)return;
  rejoinReason=reason;
  const status=$('sessionStatus');
  if(status)status.textContent=reason;
  // Invalidate every outstanding read, preparation and audio start for the
  // expired lease. Saved playback has its own clock and needs no server.
  if(!isLocal){
    ++loading;
    outputLease=pendingEnd=pendingPause=null;
    cancelPreparation();
    cancelScrub();
    stopOutput('interrupted');
    releaseNative();
    updateControls();
  }
  notify(reason);
}
async function call(op,data={},signal) {
  const scoped=roomSlot&&(op==='state'||op==='control');
  if(scoped){
    if(rejoinReason)throw Error(rejoinReason);
    data={...data,session:roomSlot};
    if(data.client===null)delete data.client;
    if(op==='control'){
      if(data.rev!==state.rev||!sessionReply(state,roomSlot))throw Error('Rejoin this session in Playback.');
      delete data.rev;
      data.session_rev=state.session_rev;
    }
  }
  // Ask for a collection label regardless of recording preference. No
  // history, consent or listener identity is sent to the server.
  const identify=op==='state'||op==='search'||op==='detail';
  if(identify)data={...data,collection:true};
  const response=await fetch('/api',{method:'POST',body:JSON.stringify({op,...data}),signal});
  if(response.status===503) throw Error('Server unavailable');
  const message=await response.json();
  if(!message.ok){
    const error=Error(message.error==='changed'?'Playback changed on another device. Try again.':'Request unavailable');
    error.code=message.error;
    throw error;
  }
  if(scoped){
    const reply=message.result;
    if(!sessionReply(reply,roomSlot)){
      // A pre-session server can ignore the slot and return its shared queue.
      // Never adopt its revision or send a departure against that queue.
      if(op==='state'&&Number.isSafeInteger(reply?.rev)&&Array.isArray(reply.queue)&&
         !('session' in reply)&&!('session_rev' in reply))
        requireRejoin('Numbered sessions unavailable. Choose Shared queue in Playback.');
      throw Error(rejoinReason||'Session unavailable.');
    }
    if(state.session_rev&&state.session_rev.split('.')[0]!==reply.session_rev.split('.')[0])
      requireRejoin('Server restarted. Rejoin in Playback.');
    if(rejoinReason)throw Error(rejoinReason);
  }
  if(identify){
    const label=collectionLabel(message.result?.collection);
    journal.observe(label);
    if(!label&&message.result)delete message.result.collection;
    if(op==='search')for(const row of message.result.items){
      if(label)row.collection=label;
      else delete row.collection;
    }
  }
  return message.result;
}
async function cover(node,item) {
  const key=item.cover;
  const offline=Boolean(item.sourceId), identity=(offline?'saved:':'library:')+key;
  if(node.dataset.key===identity)return;
  node.dataset.key=identity; node.replaceChildren();
  if(typeof key!=='string'||!/^[a-f0-9]{64}$/.test(key))return;
  const image=new Image();
  image.alt='';image.loading='lazy';image.decoding='async';
  if(!artUrls.has(key)&&(offline||saved.some(s=>s.cover===key))){
    const blob=await localCover(key).catch(()=>null);
    if(node.dataset.key!==identity)return;
    if(blob&&!artUrls.has(key))artUrls.set(key,URL.createObjectURL(blob));
  }
  if(offline&&!artUrls.has(key)){delete node.dataset.key;return;}
  image.onerror=()=>{if(node.firstElementChild===image){image.remove();delete node.dataset.key;}};
  image.src=artUrls.get(key)||'/art/'+key;
  node.replaceChildren(image);
}
function trackRow(track,list=false,copy=null) {
  const row=el('div',null,'track');
  row.dataset.track=track.id;
  row.classList.toggle('active',copy?copy.index===shownCopy.index:selected?.id===track.id);
  const b=button('',()=>{
    if(copy)return showCopy(copy.list,true,()=>shownCopy?.list===copy.list,copy.index);
    select(track);start(track);
  });
  b.className='';
  b.append(el('span',String(copy?copy.index+1:track.track_no||'–').padStart(2,'0')),el('b',track.title));
  if(list){
    b.append(el('small',track.artist),el('small',[track.album,track.edition].filter(Boolean).join(' · ')),el('small',codec(track)));
    b.title=[track.title,track.artist,track.album,track.edition].filter(Boolean).join(' · ');
  }
  row.append(b,el('time',time(track.audio.duration)));
  if(view!=='saved') {
    const menu=button('…',()=>collection.menu(track));
    menu.className='row-menu';attr(menu,'label','More options for '+track.title);menu.title='More options';
    row.append(menu);
    const add=button('+',()=>queueTrack(track,add));
    add.className='';attr(add,'label','Queue '+track.title);add.title='Add to queue';
    row.append(add);
  }
  return row;
}
function downloadButton(label,disabled,checked=false){
  const control=$('download');
  control.disabled=disabled;
  control.title=label;
  attr(control,'label',label);
  icon(control,checked?'check':'save');
}
// Match the source version even when the device copy has a local title edit.
let indexedCopies,copiesByTrack;
function copyIndex(){
  if(indexedCopies!==saved){
    copiesByTrack=new Map();
    for(const row of saved){
      const key=row.sourceId||row.id;
      if(!copiesByTrack.has(key))copiesByTrack.set(key,[]);
      copiesByTrack.get(key).push(row);
    }
    indexedCopies=saved;
  }
  return copiesByTrack;
}
function copyStatus(t){
  if(!t)return '';
  const versions=copyIndex().get(t.id);
  if(!versions?.length)return '';
  return versions.some(s=>t.sha256===''?sameVersion(t,s):s.sha256===t.sha256)?'saved':'outdated';
}
// Keep the transport's Play/Pause state for Settings. Include context in
// the accessible names when the listener browses away from the current song.
attr($('toggle'),'labelledby','toggle transportLabel');
attr($('play'),'labelledby','play album');
function updateControls(){
  platform.sync();
  transfers.update();
  const active=followsCopy()&&(isLocal?current?.id:state.track)===selected?.id&&isLocal===(view==='saved');
  const playing=remote()?state.playing:!stopped()||awaitingStart()||!!copyRequest?.resuming;
  const play=active&&playing;
  icon($('play'),play?'pause':'play');
  $('play').title=play?'Pause':'Play';
  attr($('play'),'label',$('play').title);
  icon($('toggle'),playing?'pause':'play');
  attr($('toggle'),'label',playing?'Pause':'Play');
  $('device').classList.toggle('remote',Boolean(remote()));
  $('lyrics').disabled=!current&&!selected;
  $('queueCount').textContent=(playingCopy?playingCopy.rows.length-playingCopy.index-1:state.queue.length)||'';
  for(const name of ['volume','mute','repeat','shuffle'])$(name).disabled=Boolean(remote());
  if(playingCopy)$('shuffle').disabled=true;
  $('seek').disabled=!current||(!isLocal&&(!loadedTurn()||!trackDuration()));
  const offline=view==='saved';
  $('addlist').hidden=offline;
  $('playlists').title=offline?'Offline playlists':'Playlists';
  if(!busy){
    const status=copyStatus(selected);
    const label=offline?'Edit copy':status==='saved'?'Song saved · Offline options':
      status==='outdated'?'Save new version':'Save offline';
    downloadButton(label,!selected,offline||status==='saved');
  }
  $('toggle').dataset.output=output.active?'continuous':'native';
}
// Keep small collections intact. Large collections use a fixed window, even
// when the user visits every page or a single release contains thousands of rows.
const smallCatalog=2048, windowSize=240;
let releasePending=false;
let panelOrigin=null;
// A late search reply can rebuild the row reached by Tab. Restore only the
// same control, and only if it still had keyboard focus at replacement time.
function rowFocus(box){
  const active=document.activeElement;
  if(!box.contains(active)||!active.matches(':focus-visible'))return;
  const row=active.closest('.track,.tile');
  if(!row)return;
  const field=row===active?'release':'track',key=row.dataset[field];
  if(!key)return;
  const index=[...row.children].indexOf(active);
  // A saved playlist can repeat a track. Keep its occurrence as well as its ID.
  const slot=box.id==='tracks'?[...box.children].indexOf(row):-1;
  return closed=>{
    if(document.activeElement!==document.body&&!closed?.contains(document.activeElement))return;
    const next=slot<0?[...box.children].find(item=>item.dataset[field]===key):box.children[slot];
    if(next?.dataset[field]!==key)return;
    (field==='release'?next:next.children[index])?.focus({preventScroll:true});
  };
}
function showTracks(tracks,start=0){
  const box=$('tracks'),batch=document.createDocumentFragment();
  const end=tracks.length<=smallCatalog?tracks.length:Math.min(start+windowSize,tracks.length);
  const move=offset=>{
    showTracks(tracks,offset);
    box.querySelector('.track button')?.focus({preventScroll:true});
    box.scrollTop=0;
  };
  if(start)batch.append(button('Previous tracks',()=>move(start-windowSize)));
  for(let i=start;i<end;i++)batch.append(trackRow(tracks[i],false,shownCopy&&{...shownCopy,index:i}));
  if(end<tracks.length)batch.append(button('Next tracks',()=>move(end)));
  const restore=rowFocus(box);
  box.replaceChildren(batch);
  restore?.();
}
function select(t,copy=null) {
  releasePending=false;
  shownCopy=copy;
  selected=t;
  $('featured').hidden=!t;
  updateControls();
  if(!t)return;
  $('album').textContent=copy?copy.list.name:t.album;
  $('album').title=[t.album,t.edition].filter(Boolean).join(' · ');
  $('artist').textContent=copy?t.artist:t.album_artist;
  $('year').textContent=t.year?.trim()||'';
  $('edition').hidden=!copy;
  $('edition').textContent=copy?'Offline playlist · '+(copy.index+1)+' of '+copy.rows.length:'';
  cover($('hero'),t);
  const tracks=copy?copy.rows:albumTracks(t,view==='saved');
  const index=tracks.length>smallCatalog?tracks.findIndex(row=>row.id===t.id):0;
  showTracks(tracks,Math.floor(Math.max(0,index)/windowSize)*windowSize);
  document.querySelectorAll('.tile').forEach(tile=>attr(tile,'current',tile.dataset.release===t.release));
  document.querySelectorAll('#collection .track').forEach(row=>row.classList.toggle('active',row.dataset.track===t.id));
  if(!current)now(t);
}
function now(t) {
  $('song').textContent=t.title;$('by').textContent=t.artist;cover($('thumb'),t);
  $('format').textContent=format(t);$('duration').textContent=time(t.audio.duration);
}
const fold=s=>s.normalize('NFD').replace(/\p{M}/gu,'').toLowerCase();
const count=(n,word)=>n.toLocaleString()+' '+word+(n===1?'':'s');
// The full items array stays in library order for playback, search and Organize.
// Only this projection and the mounted window change with the display controls.
let results,sortedView,offset=0,painted=0,galleryGeneration;
function albumTile(t,placeholder=false,tile=null){
  const art=tile?.firstElementChild||el('div',null,'art');
  const fresh=!tile;
  tile??=el('button',null,'tile');
  tile.dataset.release=t.release;
  tile.disabled=placeholder;
  tile.tabIndex=placeholder?-1:0;
  attr(tile,'current',t.release===selected?.release);
  tile.title=[t.album,t.album_artist,t.edition,t.year].filter(Boolean).join(' · ');
  if(fresh){
    tile.append(art,el('strong'),el('small'));
    if(view==='saved')cover(art,t);
    else sleeve(art,t.cover);
  }
  tile.children[1].textContent=t.album;
  tile.children[2].textContent=[t.album_artist,t.year,t.edition].filter(Boolean).join(' · ');
  // An in-flight preview has no handler and can never become a playback
  // target. Bind only the actual live row on arrival.
  if(!placeholder)tile.onclick=event=>{
    select(t);
    if(event.detail===0)jumpTo($('play'));
    else window.scrollTo({top:0,behavior:matchMedia('(prefers-reduced-motion:reduce)').matches?'instant':'smooth'});
  };
  return tile;
}
function jumpTo(target){
  // During loading there may be only disabled sleeve previews.
  target??=$('empty').hidden?$('query'):$('empty');
  target.focus({preventScroll:true});
  target.scrollIntoView({block:'center'});
}
$('skipResults').onclick=$('skipMatches').onclick=()=>jumpTo($('collection').querySelector('button:enabled'));
$('skipActions').onclick=()=>jumpTo($('featured').hidden?null:$('play'));
function plainGrid(){
  return view==='library'&&layout==='grid'&&!offset&&!results.filtered&&!results.ordered;
}
function showLabels(){
  if(!results||!fetching||!galleryGeneration||!plainGrid())return;
  const grid=$('collection'),cards=labels(galleryGeneration);
  const batch=document.createDocumentFragment();
  for(let i=grid.childElementCount;i<cards.length;i++)batch.append(albumTile(cards[i],true));
  grid.append(batch);
}
void restored.then(showLabels);
const pager=el('div',null,'collection-pages');
const pageNumber=el('input'),pageCount=el('span'),more=$('more');
const previousPage=button('Previous',()=>moveWindow(offset-windowSize));
const nextPage=button('Next',()=>moveWindow(offset+windowSize));
const go=button('Go',()=>{
  if(pageNumber.reportValidity())moveWindow((pageNumber.valueAsNumber-1)*windowSize);
});
pager.hidden=true;
pager.setAttribute('role','group');
attr(pager,'label','Collection pages');
pageNumber.type='number';
pageNumber.min='1';
pageNumber.required=true;
pageNumber.id='collection-page';
attr(pageNumber,'label','Collection page');
pageNumber.onkeydown=event=>{
  if(event.key==='Enter'){event.preventDefault();go.click();}
};
const pageLabel=el('label','Page ');
pageLabel.append(pageNumber);
pager.append(previousPage,pageLabel,pageCount,go,nextPage);
$('collection').before(pager);
more.onclick=()=>moveWindow(offset+windowSize);
for(const control of [previousPage,nextPage,more,go])attr(control,'controls','collection');
function visibleRows(){
  return layout==='list'?results.songs:results.albums;
}
function moveWindow(start){
  if(!Number.isSafeInteger(start)||start<0||start>=visibleRows().length)return;
  offset=start;
  paint(true);
  const first=$('collection').firstElementChild;
  (layout==='list'?first.firstElementChild:first).focus({preventScroll:true});
  pager.scrollIntoView({block:'start'});
}
function paint(reset){
  const grid=$('collection');
  const rows=visibleRows();
  const size=!fetching&&items.length<=smallCatalog?smallCatalog:windowSize;
  if(size===smallCatalog&&offset){offset=0;reset=true;}
  if(reset){
    resetSleeves();
    grid.replaceChildren();
    grid.classList.toggle('rows',layout==='list');
    painted=0;
  }
  const end=Math.min(offset+size,rows.length);
  const single=rows.length<=size,last=end>=rows.length,first=offset===0;
  const showPager=reset||pager.hidden;
  if(pager.hidden!==single)pager.hidden=single;
  if(more.hidden!==last)more.hidden=last;
  if(!pager.hidden){
    const pages=Math.ceil(rows.length/size);
    if(pageNumber.max!==String(pages)){
      pageNumber.max=String(pages);
      pageCount.textContent='of '+pages.toLocaleString();
    }
    if(showPager)pageNumber.value=String(offset/size+1);
    if(previousPage.disabled!==first)previousPage.disabled=first;
    if(nextPage.disabled!==last)nextPage.disabled=last;
    const label='Show next '+count(Math.min(size,rows.length-end),layout==='list'?'song':'album');
    if(!last&&more.textContent!==label)more.textContent=label;
  }
  const totals=[count(results.songs.length,'song'),count(results.albums.length,'album'),
    count(results.artists.size,'artist')];
  if(results.filtered)totals.push('of '+count(items.length,'song'));
  if(!pager.hidden)totals.push((offset+1).toLocaleString()+'–'+end.toLocaleString()+' '+(layout==='list'?'songs':'albums'));
  if(fetching)totals.push(results.ordered?'Loading before sorting…':'Loading…');
  $('catalogCount').textContent=totals.join('  ·  ');
  if(reset||!fetching){
    attr(grid,'busy',fetching);
    $('empty').hidden=rows.length>0||fetching;
  }
  while(grid.lastElementChild?.disabled&&(!galleryGeneration||(!fetching&&grid.childElementCount>end-offset))){
    dropSleeve(grid.lastElementChild.firstElementChild);
    grid.lastElementChild.remove();
  }
  if(offset+painted>=end)return;
  const batch=document.createDocumentFragment();
  for(let i=offset+painted;i<end;i++){
    const t=rows[i];
    if(layout==='list'){batch.append(trackRow(t,true));continue;}
    const cached=grid.children[i-offset];
    if(cached?.disabled){
      if(cached.dataset.release===t.release&&cached.firstElementChild.dataset.sleeve===t.cover)
        albumTile(t,false,cached);
      else {
        dropSleeve(cached.firstElementChild);
        cached.replaceWith(albumTile(t));
      }
    }else batch.append(albumTile(t));
  }
  grid.append(batch);
  painted=end-offset;
  showLabels();
}
function render(keep=false,added=null,copy=null){
  const query=$('query').value.trim(),scope=$('scope').value;
  const words=fold(query).split(/\s+/).filter(Boolean);
  const type=$('codec').value,sort=$('sort').value;
  const filtered=!!(query||type);
  const ordered=sort!=='library'||reverse;
  // Sort once when the last reply arrives. During a scan the projection is
  // append-only, including when a field or format filter is active.
  if(ordered&&!fetching)added=null;
  // Keep one complete, unfiltered order while searching. Refresh replaces
  // the library array, even when the number of songs stays the same.
  const reusable=view==='library'&&libraryComplete&&!fetching&&sort!=='library';
  if(sortedView&&(!reusable||sortedView.items!==items||sortedView.results.songs.length!==items.length||
      sortedView.sort!==sort||sortedView.reverse!==reverse||sortedView.layout!==layout))sortedView=null;
  const restoredOrder=!filtered&&sortedView?.results;
  // The featured release includes tracks excluded by the current search.
  // Refresh it once at completion rather than rescanning on every reply.
  const release=selected?.release;
  if(added&&selected&&!releasePending&&added.some(t=>t.release===release))releasePending=true;
  let rows=added||items;
  if(filtered)rows=rows.filter(t=>{
    if(type&&codec(t)!==type)return false;
    if(!query||searchIds?.has(t.id))return true;
    const values=scope==='all'?[t.title,t.artist,t.album_artist,t.album,t.year,t.edition,codec(t)]:
      scope==='artist'?[t.artist,t.album_artist]:[t[scope]];
    const haystack=fold(values.join(' '));
    return words.every(word=>haystack.includes(word));
  });
  if(restoredOrder)rows=restoredOrder.songs;
  else if(ordered&&!fetching){
    const value=t=>sort==='duration'?t.audio.duration:sort==='artist'&&layout==='grid'?t.album_artist:t[sort];
    if(rows===items)rows=rows.slice();
    if(sort==='library')rows.reverse();
    else rows.sort((a,b)=>{
      const order=sort==='duration'?value(a)-value(b):collator.compare(value(a)||'',value(b)||'');
      return (reverse?-order:order)||collator.compare(a.album,b.album)||albumOrder(a,b);
    });
  }
  if(!added){
    // In library order, the backing array already grows with every reply.
    results=restoredOrder||{songs:rows,albums:[],releases:new Set(),artists:new Set(),filtered,ordered};
    offset=0;
    $('empty').textContent=filtered?'No matches. Try another search or format.':view==='saved'?'Save a track from your collection to listen here without a connection.':'No music found in this collection.';
  }else if(results.songs!==items)results.songs.push(...rows);
  if(!restoredOrder)for(const t of rows){
    results.artists.add(t.album_artist);
    if(!results.releases.has(t.release)){
      results.releases.add(t.release);
      results.albums.push(t);
    }
  }
  if(reusable&&!filtered&&!restoredOrder)sortedView={items,sort,reverse,layout,results};
  const restore=added?null:rowFocus($('collection'));
  paint(!added);
  restore?.();
  if(copy)return select(copy.rows[copy.index],copy);
  // A refresh leaves the old sleeves usable until the first reply. Never
  // silently retarget a focused album action between selection and Enter.
  // close() releases focus before the queued close event. A new search in
  // that interval belongs to the input, not to the previous dialog opener.
  const dialog=$('panel').open?panelOrigin:null;
  const active=dialog?.opener||document.activeElement;
  const onAlbum=$('featured').contains(active)&&(dialog||active.matches(':focus-visible'));
  const target=((keep||onAlbum)&&(added?selected:rows.find(t=>t.id===selected?.id)))||results.songs[0];
  if(onAlbum&&(target?.id!==selected?.id||target?.release!==selected?.release||shownCopy)){
    if(dialog)dialog.changed=true;
    else jumpTo($('skipResults'));
  }
  if(!added||target!==selected||(!fetching&&releasePending))select(target);
}
const availableFormats=new Set();
function formats(added=null){
  if(!added)availableFormats.clear();
  const size=availableFormats.size;
  for(const t of added||items)availableFormats.add(codec(t));
  if(added&&size===availableFormats.size)return;
  const selector=$('codec'),previous=selector.value;
  const choices=[...availableFormats].sort();
  selector.replaceChildren(new Option('All formats',''),...choices.map(name=>new Option(name,name)));
  if(choices.includes(previous))selector.value=previous;
}
const changedPage=Symbol('changed collection');
async function pages(query,valid,accept){
  let after=0,snapshot;
  while(valid()){
    // Both desktop bridges understand the optional first-page shelf. A
    // server without prepared pictures keeps the per-cover fallback.
    const first=!query&&!after;
    const page=await call('search',{query,after,limit:200,...(first?{shelf:shelfHint()}:{})});
    if(!valid())return;
    if(first)primeShelf(page,call);
    if(page.next!=null&&(!Number.isSafeInteger(page.next)||page.next<=after))throw Error('Invalid collection cursor');
    const generation=page.display_generation||page.items[0]?.catalog_generation;
    if(!after)snapshot=generation;
    else if(generation!==snapshot)throw changedPage;
    if(accept(page.items,page.next!=null,generation)||page.next==null)return;
    after=page.next;
  }
}
let debounce;
function search(){
  const tick=++searchSerial,query=$('query').value.trim();
  clearTimeout(debounce);
  searchIds=null;
  render();
  if(!query||view==='saved'||$('scope').value!=='all')return;
  // The server also indexes fields absent from summaries (genres, composers).
  debounce=setTimeout(async()=>{
    const matches=new Set();
    try{
      await pages(query,()=>tick===searchSerial,rows=>{for(const t of rows)matches.add(t.id);});
      if(tick===searchSerial&&matches.size){
        searchIds=matches;
        render(true);
      }
    }catch{if(tick===searchSerial)notify('Searching loaded titles, artists and albums only.');}
  },180);
}
// The snapshot held by a completely loaded library, or null. Page one names the
// server's snapshot, so an unchanged library needs no further pages.
let loadedGeneration=null;
function reusable(page,generation){
  // A digest verified since loading does not change the generation. Only an
  // outdated saved copy can look different once that digest is known.
  return !!generation&&generation===loadedGeneration&&
    page[0]?.source_tags_only===library[0]?.source_tags_only&&
    !saved.some(copy=>{
      const t=cache.get(copy.sourceId);
      return t?.sha256===''&&copyStatus(t)==='outdated';
    });
}
async function browse(retry=true){
  const op=report.start('catalog.begin');
  let verdict='catalog.ready';
  // A reconnect can replace saved copies with library rows while a folio is open.
  if($('panel').open&&$('panel').querySelector('[data-explore]:not([data-explore=lyrics]),.artist-back'))$('panel').close();
  const tick=++serial;
  ++searchSerial;
  clearTimeout(debounce);
  searchIds=null;
  for(const name of ['library','saved'])attr($(name),'pressed',view===name);
  let first=true;
  try{
    if(view==='saved'){
      const copies=await offlineRows();
      if(tick!==serial)return;
      items=saved=copies;
      fetching=false;
      formats();
      render();
    }else{
      fetching=true;
      libraryComplete=false;
      galleryGeneration=null;
      attr($('collection'),'busy',true);
      $('catalogCount').textContent='Loading collection…';
      const seen=new Set();
      await pages('',()=>tick===serial,(page,more,generation)=>{
        // A continuation promises more rows. Losing access to edits can also
        // leave the generation unchanged. Retry before caching either case.
        if(!first&&(!page.length||page[0].source_tags_only!==library[0]?.source_tags_only))throw changedPage;
        const reused=first&&reusable(page,generation);
        if(reused)more=false;
        else if(first){
          library=[];cache.clear();
          loadedGeneration=null;
        }
        if(first){
          items=library;
          galleryGeneration=generation;
        }
        if(galleryGeneration!==generation)galleryGeneration=null;
        const added=[];
        if(!reused)for(const t of page){
          if(seen.has(t.id))continue;
          seen.add(t.id);cache.set(t.id,t);added.push(t);
        }
        items.push(...added);
        fetching=more;
        libraryComplete=!more;
        if(libraryComplete)loadedGeneration=generation;
        if(libraryComplete&&!isLocal)output.refresh();
        connected(true);
        formats(first?null:added);
        render(!first,first?null:added);
        if(!more&&galleryGeneration&&plainGrid())void saveLabels(galleryGeneration,results.albums).catch(()=>{});
        first=false;
        return reused;
      });
    }
  }catch(error){
    verdict='catalog.failed';
    if(tick!==serial)return;
    fetching=false;
    if(error===changedPage){
      if(retry)return browse(false);
      galleryGeneration=null;
      render(true);
      notify('Collection changed during loading. Click Collection to reload.');
      return;
    }
    connected(false);
    if(!first){
      render(true);
      notify('Collection partially loaded. Click Collection to retry.');
    }else if(view==='library'){
      recoverLibrary=true;view='saved';await browse();notify('Server unavailable. Showing saved music.');
    }else{
      items=saved=[];
      render();
      $('empty').textContent='Local storage unavailable.';
    }
  }finally{report.log(op,tick===serial?verdict:'catalog.cancelled');}
}
async function track(key) {
  if(!cache.has(key))cache.set(key,await call('detail',{track:key}));
  return cache.get(key);
}
function sameVersion(t,record){
  return typeof t.version==='string'&&t.version.length>0&&t.version===record.version;
}
// A folder scan may have pinned a file signature instead of reading the bytes.
// Prepare only at the point of use. Never accept an unpinned replacement.
async function verifiedDetail(t,signal){
  const deferred=t.sha256==='';
  const key=JSON.stringify([t.id,t.version]);
  if(!signal&&deferred&&!preparations.has(key)){
    const request=call('detail',{track:t.id,prepare:true}).finally(()=>preparations.delete(key));
    preparations.set(key,request);
  }
  const record=await (signal?call('detail',{track:t.id,prepare:deferred},signal):
    deferred?preparations.get(key):call('detail',{track:t.id}));
  if(record.id!==t.id||typeof record.sha256!=='string'||!record.sha256||
      !(deferred?sameVersion(t,record):t.sha256===record.sha256))
    throw Error('Recording changed. Refresh the library and try again.');
  return record;
}
// A skipped track can still occupy one of the bridge's two hashing workers.
// Retry only explicit backpressure. A new choice drops the previous waiter.
async function queueDetail(item,signal){
  const deadline=performance.now()+125000;
  for(let delay=75;;delay=Math.min(600,delay*2)){
    signal.throwIfAborted();
    try{return await verifiedDetail(item,signal);}
    catch(error){
      if(item.sha256!==''||error.code!=='busy'||performance.now()>=deadline)throw error;
    }
    signal.throwIfAborted();
    await new Promise((resolve,reject)=>{
      const abort=()=>{clearTimeout(timer);reject(signal.reason);};
      const timer=setTimeout(()=>{
        signal.removeEventListener('abort',abort);
        resolve();
      },delay);
      signal.addEventListener('abort',abort,{once:true});
    });
  }
}
// Hashing is independent of the control pipe. A completed digest is a candidate,
// never authority to play: only a state read begun afterwards can admit it.
function cancelPreparation(){
  const old=preparing;
  preparing=null;
  old?.controller.abort();
}
async function preparePlayback(t){
  const operation=pendingPlay||report.start('play.requested');
  pendingPlay=operation;
  report.log(operation,'prepare.begin');
  const job=preparing={turn:state,controller:new AbortController()};
  try{
    job.record=await queueDetail(t,job.controller.signal);
    report.log(operation,preparing===job?'prepare.ready':'prepare.cancelled');
  }catch(e){
    report.log(operation,preparing!==job?'prepare.cancelled':e.code==='changed'?'prepare.changed':'prepare.failed');
    if(preparing!==job)return;
    // Latch the failure until the server acknowledges pause. Play retries
    // explicitly, rather than rehashing on each poll or queue edit.
    pendingPause=state;
    notify(e.code==='changed'?'Recording changed. Refresh the library and select it again.':
      e.message+' Press Play to retry.');
    updateControls();
  }
  if(preparing===job)void sync();
}
function releaseNative(){
  sound.pause();
  if(audio.src.startsWith('blob:'))URL.revokeObjectURL(audio.src);
  if(audio.hasAttribute('src')){audio.removeAttribute('src');audio.load();}
}
async function nativeSource(t,local,tick){
  const blob=local?await localAudio(t.id):null;
  if(tick!==loading)return false;
  if(local&&!blob)throw Error('Offline copy unavailable');
  if(local)audio.src=URL.createObjectURL(blob);
  else if(t.sha256)audio.src=audioUrl(t);
  return true;
}
async function load(t,local) {
  failedAttempt=null;
  stopOutput('skipped');
  playingCopy=copyRequest=null;
  const tick=++loading;
  alignment=null;alignedSource='';cancelScrub();
  if(local){pendingEnd=null;cancelPreparation();}
  if(local!==isLocal)temporary.clear();
  releaseNative();
  nativeOnly=typeof AudioContext!=='function';
  if(!nativeOnly){
    try{queuePlan([t]);}catch{nativeOnly=true;}
  }
  if(nativeOnly&&!await nativeSource(t,local,tick))return;
  if(tick!==loading)return;
  lastSeconds=0;
  current=t;isLocal=local;now(t);$('elapsed').textContent='0:00';$('seek').value=0;
  return true;
}

// Only the output device has a running media clock. Other controllers show
// acknowledged samples and never advance the playhead on a wall clock.
function trackDuration(){
  const seconds=(isLocal||ownsSource())&&Number.isFinite(audio.duration)&&audio.duration>0?
    audio.duration:current?.audio.duration;
  return Number.isFinite(seconds)&&seconds>0?seconds:0;
}
function playhead(){
  if(scrub)return scrub.ms/1000;
  if(output.active)return output.seconds;
  if(!nativeOnly&&isLocal)return lastSeconds;
  if(isLocal||(ownsSource()&&!alignment&&audio.readyState))return audio.currentTime;
  return checkpoint()/1000;
}
function paintPosition(){
  platform.sync();
  if(!current||(!isLocal&&!loadedTurn()))return;
  const length=trackDuration(),seconds=playhead();
  $('elapsed').textContent=time(seconds);
  if(length)$('seek').value=Math.min(100,seconds*100/length);
}
// Platform controls are opt-in on this origin. A catalog selection, a
// controller observing a room, or a decoder waiting for bytes is not a session.
function mediaControls(){
  const key='mpx.controls.v1';
  const actions=['play','pause','stop','previoustrack','nexttrack','seekto','seekbackward','seekforward'];
  let enabled=allowed(),away=false,active=null,clock=null,epoch=0;
  function allowed(){
    try{return localStorage.getItem(key)==='1';}catch{return false;}
  }
  // WebKit and Chromium support different subsets of the API.
  function attempt(fn){try{return fn();}catch{}}
  function clear(){
    if(!active)return;
    const {media}=active;
    if(scrub?.session===active)cancelScrub();
    active=null;
    for(const action of actions)attempt(()=>media.setActionHandler(action,null));
    attempt(()=>media.metadata=null);
    attempt(()=>media.playbackState='none');
    attempt(()=>media.setPositionState());
  }
  function reset(){
    clock=null;
    clear();
  }
  function eligible(){
    if(away||!current||joining||output.transitioning)return false;
    if(!isLocal&&(!ownsSource()||preparing||pendingEnd||(!online&&!ownsTurn())||
       (state.playing&&(!outputLease||remaining(outputLease)<=0))))return false;
    return output.active||(nativeOnly&&audio.hasAttribute('src')&&!audio.error&&!audio.ended);
  }
  function dispatch(session,action,event={}){
    // A queued OS callback must never follow a handoff or a repeated track
    // into a different occurrence, even when the platform kept its handler.
    if(active!==session)return;
    checkOutput();
    if(active!==session||session.tick!==loading||!eligible()||!allowed())return reset();
    if(action==='pause'||action==='stop'){
      if(!stopped()||copyRequest?.resuming)void toggle();
      if(action==='stop')reset();
      return;
    }
    if(!isLocal&&(!online||pendingPause||changing))return;
    if(action==='play'){
      if(stopped()&&!copyRequest&&!awaitingStart())return toggle(session);
      return;
    }
    if(action==='previoustrack'||action==='nexttrack')return adjacent(action==='nexttrack'?1:-1,false,session);
    let seconds=event?.seekTime;
    if(action!=='seekto'){
      const offset=event?.seekOffset??10;
      if(!Number.isFinite(offset)||offset<=0)return;
      seconds=playhead()+(action==='seekforward'?offset:-offset);
    }
    if(!Number.isFinite(seconds))return;
    seekTo(seconds);
    if(scrub)scrub.session=session;
  }
  function sync(nativeStarted=false){
    if(!eligible())return reset();
    if(clock?.tick!==loading){
      clear();
      clock={tick:loading,initial:output.seconds,started:false};
    }
    // A continuous context exists before resume and verification complete.
    // Admit it only once its sample clock actually moves. Keep a real pause
    // resumable, but never give Play to a merely loaded or failed source.
    const playing=!stopped()&&(isLocal||ownsTurn());
    if(playing&&(output.active?output.seconds>clock.initial:nativeStarted&&audio.readyState>=2))clock.started=true;
    if(!enabled||!clock.started)return;
    if(!allowed())return clear();
    if(!active){
      const media=attempt(()=>navigator.mediaSession);
      if(!media||!allowed())return;
      const session=active={media,tick:loading,epoch};
      for(const action of actions){
        attempt(()=>media.setActionHandler(action,event=>dispatch(session,action,event)));
      }
    }
    const {media}=active;
    if(active.item!==current){
      if(!allowed())return clear();
      active.item=current;
      attempt(()=>media.metadata=null);
      attempt(()=>media.metadata=new MediaMetadata({title:current.title,artist:current.artist,album:current.album}));
    }
    const stateChanged=active.playing!==playing;
    if(stateChanged){
      active.playing=playing;
      attempt(()=>media.playbackState=playing?'playing':'paused');
    }
    if(scrub)return;
    const duration=trackDuration(),rate=output.active?1:audio.playbackRate;
    const position=Math.min(duration,Math.max(0,playhead()));
    if(!duration||!Number.isFinite(position)||!Number.isFinite(rate)||rate<=0){
      active.duration=0;
      attempt(()=>media.setPositionState());
    }else if(stateChanged||duration!==active.duration||rate!==active.rate||
      position<active.position||position-active.position>=.5||(!playing&&position!==active.position)){
      Object.assign(active,{duration,position,rate});
      attempt(()=>media.setPositionState({duration,position,playbackRate:rate}));
    }
  }
  function preference(){
    ++epoch;
    enabled=allowed();
    if(enabled&&active)clear();
    if(enabled)sync();
    else clear();
  }
  window.addEventListener('mpxcontrolschange',preference);
  window.addEventListener('storage',event=>{if(event.key===key||event.key===null)preference();});
  window.addEventListener('pagehide',()=>{away=true;++epoch;reset();});
  window.addEventListener('pageshow',()=>{away=false;preference();});
  audio.addEventListener('playing',()=>sync(true));
  audio.addEventListener('ratechange',()=>sync());
  for(const event of ['error','ended','emptied'])audio.addEventListener(event,()=>{
    if(!output.active)sync();
  });
  function seek(seconds){
    output.seek(seconds);
    journal.cut('seek');
    // A seek can move the cursor while a decoder is still waiting for data.
    if(clock&&!clock.started)clock.initial=output.seconds;
  }
  // A verified offline selection deliberately releases the old session
  // during load. Consent must still belong to the same uninterrupted grant.
  function consent(session){
    return !session||(!away&&enabled&&session.epoch===epoch&&allowed());
  }
  function accepts(session){
    return !session||(active===session&&session.tick===loading&&eligible()&&consent(session));
  }
  return {sync,reset,seek,accepts,consent};
}

function alignPosition(){
  if(!ownsSource())return;
  if(!nativeOnly){
    lastSeconds=checkpoint()/1000;
    if(output.active)platform.seek(lastSeconds);
    return;
  }
  if(!current.sha256)return;
  alignedSource=audio.src;
  const target=checkpoint()/1000;
  const length=trackDuration();
  const seconds=length?Math.min(target,Math.max(0,length-0.001)):target;
  // HTML media has a default playback start position before metadata. Some
  // engines need a second assignment once the time range becomes available.
  alignment=audio.readyState?null:{tick:loading,turn:state};
  if(seconds||audio.currentTime){
    journal.beforeSeek();
    try{audio.currentTime=seconds;}
    catch{if(audio.readyState)notify('Seeking is unavailable for this recording.');}
  }
}
audio.onloadedmetadata=()=>{
  const pending=alignment;
  if(pending&&pending.tick===loading&&sameTurn(pending.turn,state)&&ownsSource())alignPosition();
  paintPosition();
};
function sampleMs(){
  if(state.local_seek_only||joining||output.transitioning)return null;
  if(output.active&&ownsSource()&&!pendingEnd){
    const ms=Math.round(output.seconds*1000);
    return ms>=0&&ms<=0xffffffff?ms:null;
  }
  if(!ownsSource()||!current.sha256||alignment||preparing||pendingEnd||
     audio.ended||audio.seeking||!audio.readyState||!Number.isFinite(audio.currentTime))return null;
  const ms=Math.round(audio.currentTime*1000);
  return ms>=0&&ms<=0xffffffff?ms:null;
}
async function pollRoom(){
  const ms=sampleMs();
  if(ownsTurn()&&!stopped()&&!changing&&!scrub&&ms!==null&&ms>checkpoint()&&
      performance.now()-lastReport>=1000){
    lastReport=performance.now();
    try{
      return await call('control',{client:id,action:'position',rev:state.rev,...cursorFields(),
        position_seq:state.position_seq??0,position_ms:ms});
    }catch(e){
      // A simultaneous seek, edit or handoff wins. Read the new snapshot
      // without retrying the old sample against a different revision.
      if(!e.code)throw e;
    }
  }
  return call('state',{client:isLocal?null:id});
}
function cancelScrub(){
  clearTimeout(scrubTimer);
  scrub=null;
}
function commitSeek(){
  const target=scrub;
  cancelScrub();
  if(target?.session&&!platform.accepts(target.session)){
    platform.reset();
    paintPosition();
    return;
  }
  if(!target||isLocal||!loadedTurn()||!sameTurn(target.turn,state)||target.turn.rev!==state.rev)return;
  if(!online||changing){
    paintPosition();
    notify(online?'Playback changed. Try seeking again.':'Reconnect to seek.');
    return;
  }
  void command('seek',{...cursorFields(),position_ms:target.ms}).then(ok=>{
    if(!ok)paintPosition();
  });
}
function seekTo(seconds){
  const duration=trackDuration();
  if(!duration||!Number.isFinite(seconds)||(!isLocal&&!loadedTurn()))return;
  seconds=Math.max(0,Math.min(duration,seconds));
  if(isLocal||state.local_seek_only){
    if(isLocal||ownsSource()){
      if(output.active)platform.seek(seconds);
      else if(!nativeOnly)lastSeconds=seconds;
      else {journal.beforeSeek();audio.currentTime=seconds;}
      paintPosition();
    }
    else notify('Seek on the playing device with this server.');
    return;
  }
  // Coalesce slider and held-key events without replaying a gesture on a
  // newer queue occurrence. The owner also waits for an accepted seek.
  const ms=Math.min(0xffffffff,Math.round(seconds*1000));
  scrub={turn:scrub?.turn??state,ms};
  paintPosition();
  clearTimeout(scrubTimer);
  scrubTimer=setTimeout(commitSeek,140);
}
// A rejected play promise can outlive the media element's source or even
// a second occurrence of the same recording. Only stop the current attempt.
const failedRecording='Playback stopped. Check the recording, refresh the library and select it again.';
let nativeAttempt=null,failedAttempt=null;
const failedTurn=()=>failedAttempt?.tick===loading&&sameTurn(failedAttempt.turn,state)&&ownsSource();
function liveNative(job){
  return !!job&&job===nativeAttempt&&nativeOnly&&!output.active&&job.tick===loading&&
    job.src===audio.src&&job.item===current&&job.local===isLocal&&
    (isLocal||(!pendingEnd&&ownsTurn()&&loadedTurn()&&sameTurn(job.turn,state)));
}
function stopFailedNative(job){
  if(!liveNative(job))return;
  report.log(job.operation,'media.failed');
  nativeAttempt=null;
  if(isLocal)return notify('Unable to play. Check the source or codec.');
  // NotSupportedError can reject play() without populating audio.error.
  // Do not retry that same loaded occurrence on a local or remote Play.
  failedAttempt={tick:job.tick,turn:job.turn};
  journal.stop('interrupted');
  temporary.clear();
  sound.pause();
  pendingPause=state;
  settle();
  updateControls();
  notify(failedRecording);
}
// The Mac player first attempts a verified copy for custom-scheme failures.
const nativeFailure=stopFailedNative;
async function nativePlay(seconds,session){
  const operation=report.current;
  report.log(operation,'media.open');
  const tick=loading;
  let job;
  try{
    if(!audio.hasAttribute('src')){
      if(!await nativeSource(current,isLocal,tick))return;
      if(tick!==loading||(!isLocal&&(!ownsTurn()||!loadedTurn()||!outputLease||pendingEnd)))return;
      if(seconds>0)audio.currentTime=seconds;
    }
    if(!isLocal&&audio.src!==alignedSource){
      if(seconds>0){audio.currentTime=seconds;alignedSource=audio.src;}
      else alignPosition();
    }
    updateControls();
    outputSettings();
    if(!platform.consent(session))return;
    sound.media();
    job=nativeAttempt={tick,item:current,src:audio.src,local:isLocal,turn:state,operation};
    await audio.play();
    if(liveNative(job))report.log(operation,'media.started');
  }catch(e){
    if(e.name==='AbortError'||tick!==loading||(job&&!liveNative(job))){
      report.log(operation,'play.cancelled');return;
    }
    if(job&&(audio.error||e.name==='NotSupportedError'))return nativeFailure(job);
    report.log(operation,e.name==='NotAllowedError'?'media.denied':'media.failed');
    notify('Press Play here to enable audio, or check codec support.');
  }
}
async function play(session){
  const operation=pendingPlay&&pendingPlay===report.current?pendingPlay:report.start('play.requested');
  pendingPlay=0;
  if(!current||!platform.consent(session)){report.log(operation,'play.blocked');return;}
  if(!isLocal){
    checkOutput();
    if(!outputLease||!ownsTurn()||!loadedTurn()||pendingEnd){report.log(operation,'play.blocked');return;}
    if(failedTurn()){
      report.log(operation,'play.blocked');
      pendingPause=state;
      settle();
      return notify(failedRecording);
    }
  }
  if(!nativeOnly){
    outputSettings();
    if(output.active){output.resume();updateControls();return;}
    const at=isLocal?lastSeconds:checkpoint()/1000;
    if(output.start(current,at)){
      updateControls();
      return;
    }
    nativeOnly=true;
  }
  return nativePlay(isLocal?lastSeconds:checkpoint()/1000,session);
}
function rememberEnd(){
  // The media can already be ended when a control reply arrives, even before
  // the browser delivers the ended event. Do not restart it on a queue edit.
  if(!output.active&&audio.ended&&ownsTurn()&&loadedTurn())pendingEnd??=state;
}
function settle(){
  if(changing||!online)return;
  if(pendingPause)void command('pause');
  else if(joining){if(!joining.uncertain)void settleJoin(joining);}
  else if(pendingEnd&&ownsTurn()&&sameTurn(pendingEnd,state))void adjacent(1,true);
}
async function apply(nextState,stamp,force=false,explicitPlay=false){
  if(rejoinReason)return;
  if(stamp.number<=reconcileAfter||nextState.rev<state.rev||
     (nextState.rev===state.rev&&(nextState.position_seq??0)<(state.position_seq??0)))return;
  if(remaining(stamp)<=0){checkOutput();return;}
  // Finish the processed offline element while its graph is still connected.
  // A passive room refresh must leave the local clock alone.
  if(isLocal&&force&&nativeOnly)journal.stop(audio.ended?'ended':'skipped');
  // Take the final media sample before releasing the old owner's lease.
  if(!isLocal&&ownsSource()&&nativeOnly&&(!sameTurn(state,nextState)||!nextState.playing)){
    journal.stop(audio.ended?'ended':nextState.owner&&nextState.owner!==id?'handoff':
      !nextState.playing?'paused':'skipped');
  }
  if(!isLocal||force)confirmOutput(nextState,stamp);
  if(!isLocal||force)outputSettings();
  if(joining?.uncertain&&sameTurn(nextState,joining.turn)){
    // No commit was observed. Hold a manual skip through one retry of
    // the same boundary. A pause takes priority and cancels that retry.
    if(joining.skip&&!joining.pause&&!joining.retried&&nextState.playing){
      joining.uncertain=false;
      joining.retried=true;
    }else{
      const pause=joining.pause;
      stopOutput();
      if(pause)pendingPause=state;
      else pendingEnd=state;
    }
  }
  if(nextState.rev===appliedRev&&!force){
    // A report can arrive after a later poll. It only advances the displayed
    // cursor. It never reloads a source, issues a seek or calls play().
    if(sameTurn(nextState,state)&&(nextState.position_seq??0)>(state.position_seq??0)){
      state.position_seq=nextState.position_seq;
      state.position_ms=nextState.position_ms;
      if(!isLocal)paintPosition();
    }
    return;
  }
  rememberEnd();
  const previous=state;
  state=nextState;
  if(state.rev!==previous.rev)collection.roomChanged();
  const newTurn=!sameTurn(previous,state);
  if(newTurn)failedAttempt=null;
  const seek=(state.seek_rev??0)>(previous.seek_rev??0);
  const restartAfterSeek=seek&&!!pendingEnd;
  if(!isLocal&&(newTurn||seek||!state.playing))cancelScrub();
  if(pendingPause&&(!state.playing||!sameTurn(pendingPause,state)))pendingPause=null;
  if(pendingEnd&&(seek||!ownsTurn()||!sameTurn(pendingEnd,state)))pendingEnd=null;
  if(preparing&&(!ownsTurn()||!sameTurn(preparing.turn,state)))cancelPreparation();
  if(isLocal&&!force)return;
  // Queue edits can advance the revision after a lost reply. The confirmed
  // occurrence and owner identify the transition independently of whether
  // its original audio context survived.
  let requestedStep=0;
  if(joining&&ownsTurn()&&state.track===joining.track.id&&state.owner===joining.turn.owner&&
    state.rev>joining.turn.rev&&state.occurrence===joining.turn.occurrence+1){
    const job=joining;
    loadedOccurrence=state.occurrence;
    if(job.pause){
      // Pause already silenced the buffered successor. Apply that intent
      // to the new room occurrence before any load can restart it.
      pendingPause=state;
      stopOutput();
    }else if(!seek&&adopt(job.track)){
      appliedRev=state.rev;
      if(job.skip)void adjacent(job.skip);
      return;
    }else requestedStep=job.skip;
    loadedOccurrence=undefined;
  }
  const replace=force||isLocal||!loadedTurn();
  if(replace||!ownsTurn()||pendingEnd)sound.pause();
  if(replace||state.owner!==id||pendingEnd){
    stopOutput(pendingEnd?'ended':isLocal?'skipped':state.owner!==id?'handoff':'skipped');
    if(state.owner!==id)temporary.clear();
  }else if(!ownsTurn())pauseOutput();
  else if(output.active&&!joining)output.refresh();
  updateControls();
  if(state.track&&replace){
    const tick=loading;
    const t=await track(state.track);
    if(state!==nextState||tick!==loading)return;
    await load(t,false);
    if(state!==nextState||isLocal)return;
    loadedOccurrence=state.occurrence;
  }
  if(requestedStep&&ownsTurn()&&loadedTurn()){
    appliedRev=state.rev;
    updateControls();
    // The recovered join no longer has a running clock. A failed Skip
    // needs a fresh read even when the room revision has not changed.
    const tick=loading;
    if(!await adjacent(requestedStep)&&tick===loading&&ownsTurn()&&sameTurn(nextState,state)){
      reconcileAfter=requestNumber;
      loadedOccurrence=undefined;
      appliedRev=-1;
      updateControls();
      void sync();
    }
    return;
  }
  if(!ownsSource())alignment=null;
  else if(replace||newTurn||seek)alignPosition();
  paintPosition();
  if(state.track&&ownsTurn()&&!pendingEnd){
    // play() can wait indefinitely for media. Keep controls and polls live so
    // a newer pause or handoff can cancel the pending start via audio.pause().
    if(current.sha256===''&&!output.active){
      if(!preparing)void preparePlayback(current);
    }else if(stopped()&&(replace||newTurn||!previous.playing||explicitPlay||restartAfterSeek))void play();
  }else pauseOutput();
  if(state!==nextState)return;
  appliedRev=state.rev;
  updateControls();
}
// Pause silences the output before its reply arrives. Keep one explicit
// selection only until that reply. Release the row even if the request stalls.
function cancelQueueTap(message){
  const pause=confirmingPause;
  confirmingPause=null;
  if(!pause?.add)return;
  clearTimeout(pause.timer);
  pause.add=null;
  if(message)notify(message);
}
async function queueTrack(track,button){
  if(changing){
    const pause=confirmingPause;
    if(pause?.add)return notify('One song is waiting for Pause. Wait to add another.');
    if(!pause||!online||isLocal||remaining(pause.stamp)<=0){
      notify('Playback is changing. Try adding this song again.');
      return;
    }
    pause.add={track,button,serial,selected};
    pause.timer=setTimeout(()=>{
      if(pause===confirmingPause)cancelQueueTap('Pause was not confirmed. Try adding the song again.');
    },remaining(pause.stamp));
    notify('Waiting for Pause to add the song…');
    return;
  }
  if(await command('enqueue',{track:track.id}))notify('Added to queue');
}
// Only an explicit pause can hold a tap. Automatic recovery and switching
// to a local copy must never carry a queue edit across that transition.
function pauseFromControl(){
  return command('pause',{},{acceptAdd:true});
}
async function command(action,params={},{acceptAdd=false}={}) {
  if(changing)return false;
  const operation=action==='play'||action==='select'||action==='take'?
    report.start('play.requested'):0;
  report.log(operation,'control.sent');
  const advancing=pendingEnd&&['select','next'].includes(action)?pendingEnd:null;
  changing=true;
  const stamp=requestTime();
  const pause=action==='pause'?{turn:state,stamp}:null;
  confirmingPause=acceptAdd&&state.playing&&!isLocal?pause:null;
  let result;
  try{
    if((action==='pause'||action==='leave')&&state.playing){
      const ms=sampleMs();
      if(ms!==null&&ms>checkpoint())params={...params,...cursorFields(),position_ms:ms};
    }
    result=await call('control',{action,client:id,rev:state.rev,...params});
    report.log(operation,'control.reply');
    if(operation&&result?.playing&&result.owner===id)pendingPlay=operation;
    // Applying a contradictory success would immediately settle another
    // pending Pause. Leave recovery to a fresh poll instead.
    if(pause&&(result?.playing!==false||result.rev!==pause.turn.rev+1||
              !sameTurn(pause.turn,result)||remaining(stamp)<=0))
      throw Error('Pause was not confirmed.');
  }catch(e){
    report.log(operation,'control.failed');
    // A conflict or a lost reply is ambiguous. Only a later state poll may
    // retry an end, using the latest queue and the same owner/occurrence.
    if(advancing&&advancing===pendingEnd&&sameTurn(advancing,state)&&ownsTurn()&&
       ['missing','invalid','range'].includes(e.code)){
      // A rescan may have removed the next implicit track. The rejection is
      // definitive. Pause this occurrence on the next poll unless it changed.
      pendingEnd=null;
      pendingPause=state;
      pauseOutput();
      updateControls();
      notify('Next recording unavailable. Refresh the collection or choose another song.');
    }else if(pause?.add)notify('Pause was not confirmed. Try adding the song again.');
    else if(!pendingEnd)notify(e.code==='missing'?
      'Recording unavailable. Refresh the collection or choose another song.':e.message);
    return false;
  }
  finally{
    changing=false;
    if(pause){
      clearTimeout(pause.timer);
      confirmingPause=null;
    }
  }
  void apply(result,stamp,action==='select'||action==='take'||action==='sequence',action==='play')
    .catch(e=>notify(e.message));
  settle();
  if(pause?.add){
    const add=pause.add;
    if(online&&!isLocal&&!rejoinReason&&!changing&&remaining(stamp)>0&&state===result&&
       serial===add.serial&&selected===add.selected&&add.button.isConnected)
      void queueTrack(add.track,add.button);
    else notify('Playback changed. Try adding the song again.');
  }
  return true;
}
// Only explicit commands wait for IndexedDB. A newer command (even Pause,
// which doesn't load a track) or a continuous join supersedes the result.
async function checkedCopy(list,live,accept,resuming=false){
  const request=copyRequest={tick:loading,copy:playingCopy,resuming};
  updateControls();
  const rows=await openPlaylistCopy(list).catch(()=>null);
  if(copyRequest!==request)return false;
  copyRequest=null;
  syncBoundary();
  if(request.tick!==loading||request.copy!==playingCopy||!live()){
    if(resuming)updateControls();
    return false;
  }
  if(!rows||rows.some(t=>!t)){
    // Withdraw the scheduled successor. Keep the stale token attached so
    // another press cannot fall through to unguarded album playback.
    if(playingCopy?.list.token===list.token){
      pauseOutput();
      updateControls();
    }
    notify('Playlist or recordings changed. Reopen Offline playlists.');
    return false;
  }
  await accept(rows);
  return true;
}
function showCopy(list,playNow,live,index=0){
  return checkedCopy(list,()=>live()&&view==='saved',rows=>{
    const copy={list,rows,index};
    select(rows[index],copy);
    if(playNow)return start(rows[index],true,copy);
  });
}
function playSelected(){
  const copy=shownCopy;
  return copy?showCopy(copy.list,true,()=>shownCopy===copy,copy.index):start(selected);
}
async function start(t,local=view==='saved',copy=null,session=null) {
  if(!t)return;
  copyRequest=null;
  if(local) {
    // The view can change while the offline catalog is still opening.
    // Never interpret a stale library selection as a device copy.
    if(!t.sourceId||!t.sha256||t.id!==t.sourceId+':'+t.sha256||
        !(copy?copy.rows[copy.index]===t:saved.some(row=>row.id===t.id&&row.copyToken===t.copyToken)))
      return notify('Choose a saved recording in Offline.');
    recoverLibrary=false;
    if(online&&state.owner===id&&state.playing)await command('pause');
    if(!platform.accepts(session))return updateControls();
    pendingPlay=report.start('play.requested');
    try{if(await load(t,true)){playingCopy=copy;void play(session);updateControls();}}
    catch{report.log(pendingPlay,'prepare.failed');pendingPlay=0;notify('Offline copy unavailable. Reopen Offline to refresh.');}
  }else return command('select',{track:t.id,here:!remote()});
}
function syncBoundary(){
  if(!joining&&output.transitioning)output.refresh();
}
async function toggle(session=null){
  syncBoundary();
  if(!platform.accepts(session))return;
  const cancelResume=copyRequest?.resuming;
  copyRequest=null;
  if(cancelResume){updateControls();return;}
  if(joining){
    joining.pause=true;
    output.stop();
    journal.cut('paused');
    temporary.warm(null);
    updateControls();
    return;
  }
  if(remote()&&!online)return notify('Reconnect to control the other player.');
  if(!current&&(isLocal||!state.track))return playSelected();
  if(failedTurn())return notify(failedRecording);
  if(isLocal){
    if(stopped()&&playingCopy)return checkedCopy(playingCopy.list,
      ()=>stopped()&&platform.accepts(session),()=>play(session),true);
    if(stopped())await play(session);else pauseOutput();
    updateControls();
  }else if(state.owner===id&&(!stopped()||awaitingStart())){
    // Stop buffered sound even if the network fails before the next poll.
    pendingPause=state;
    pendingEnd=null;
    cancelPreparation();
    pauseOutput();
    updateControls();
    if(online)await pauseFromControl();
  }else if(!online)notify('Reconnect to resume streaming.');
  else if(!pendingPause)await (remote()&&state.playing?pauseFromControl():command('play'));
}
function albumSequence(){
  const tracks=albumTracks(current,isLocal);
  if(!shuffle||remote())return tracks;
  if(shuffled.length!==tracks.length||!shuffled.includes(current.id)){
    shuffled=tracks.map(t=>t.id).filter(key=>key!==current.id);
    for(let i=shuffled.length-1;i>0;i--){
      const j=Math.floor(Math.random()*(i+1));
      [shuffled[i],shuffled[j]]=[shuffled[j],shuffled[i]];
    }
    shuffled.unshift(current.id);
  }
  const byId=new Map(tracks.map(t=>[t.id,t]));
  return shuffled.map(key=>byId.get(key)).filter(Boolean);
}
function adjacent(step,ended=false,session=null){
  if(!ended){
    syncBoundary();
    if(!platform.accepts(session))return;
    if(joining){joining.skip=step;return;}
  }
  if(step===1&&!isLocal&&state.queue.length&&!(ended&&repeat==='one'))return command('next');
  if(!current)return playSelected();
  if(playingCopy){
    const next=copyStep(step,ended);
    const shown=shownCopy;
    const advance=rows=>{
      if(!next){
        if(ended&&followsCopy())select(rows[0],{...playingCopy,index:0});
        return;
      }
      const copy={...next,rows},t=rows[copy.index];
      if(view==='saved'&&shown===shownCopy&&(!ended||followsCopy()))select(t,copy);
      return start(t,true,copy,session);
    };
    if(ended)return advance(playingCopy.rows);
    return checkedCopy(playingCopy.list,()=>isLocal&&platform.accepts(session),advance,!!next&&stopped());
  }
  if(ended&&repeat==='one')return start(current,isLocal);
  // Explicit queue edits take priority over implicit album order. Never seed
  // the shared queue with album tracks or replace another controller's edits.
  if(step===1&&!isLocal&&state.playlist)return command('next');
  const sequence=albumSequence(),pos=sequence.findIndex(t=>t.id===current.id);
  let t=pos<0?null:sequence[pos+step];
  if(!t&&repeat==='album'&&!remote())t=step===1?sequence[0]:sequence.at(-1);
  if(!t&&ended){
    if(!isLocal)return command('next');
    return;
  }
  if(!t){
    const all=isLocal?saved:library;
    if(!all.length)return;
    const i=all.findIndex(row=>row.id===current.id);
    t=all[(i+step+all.length)%all.length];
  }
  if(isLocal===(view==='saved')&&(!ended||selected?.id===current.id))select(t);
  return start(t,isLocal,null,session);
}
async function sync(){
  checkOutput();
  const stamp=requestTime();
  const ready=preparing?.record?preparing:null;
  try{
    const fresh=await pollRoom();
    if(remaining(stamp)<=0){checkOutput();return;}
    connected(true);
    if(!changing&&stamp.number>reconcileAfter&&fresh.rev>=state.rev) {
      try {await apply(fresh,stamp);}
      catch {notify('The active recording is unavailable. Choose another track.');}
      if(ready&&ready===preparing&&!changing&&ownsTurn()&&sameTurn(ready.turn,fresh)&&loadedTurn()){
        cancelPreparation();
        await load(ready.record,false);
        if(ownsTurn()&&sameTurn(ready.turn,state)&&!pendingEnd)void play();
      }
      settle();
    }
    if(recoverLibrary&&!isLocal) {
      recoverLibrary=false;
      view='library';
      await browse();
    }
  }catch{connected(false);}
}
$('panel').addEventListener('close',()=>{
  if($('panel').open||!panelOrigin)return;
  const {opener,restore,release,playlist,changed}=panelOrigin;
  panelOrigin=null;
  // Leave native dialog restoration and any intervening navigation alone.
  // A filter can hide the whole album without detaching its buttons. Native
  // focus may then still be on the closed dialog, just as for a detached row.
  const lost=()=>document.activeElement===document.body||$('panel').contains(document.activeElement);
  if(changed&&(document.activeElement===opener||lost()))return jumpTo($('skipResults'));
  if(!lost()||opener.isConnected)return;
  if(release===selected?.release&&playlist===shownCopy?.list.token)restore?.($('panel'));
  if(lost())jumpTo($('skipResults'));
});
function panel(title){
  const body=$('body'),heading=el('h2',title);
  heading.id='panel-title';
  $('panel').setAttribute('aria-labelledby',heading.id);
  body.replaceChildren(heading);
  if(!$('panel').open){
    const opener=document.activeElement,restore=rowFocus($('tracks'))||rowFocus($('collection'));
    panelOrigin=restore||($('featured').contains(opener)&&opener.matches(':focus-visible'))?
      {opener,restore,release:selected?.release,playlist:shownCopy?.list.token}:null;
    $('panel').showModal();
  }
  $('panel').scrollTop=0;
  return body;
}
function edit(t) {
  const body=panel('Edit offline copy');
  body.append(el('p',t.mime==='audio/flac'?'This changes the FLAC title on this device only.':'This changes the title in this device’s offline library only.'));
  const name=el('input');name.value=t.title;name.maxLength=256;attr(name,'label','Offline title');
  const msg=el('p','');
  const submit=button('Save title',async()=>{
    try{
      const updated=await rename(t,name.value);
      if(submit.isConnected)$('panel').close();
      // A saved playlist can use the same copy several times. Change only
      // that copy's metadata, keeping the snapshot token and each position.
      const matches=row=>row?.id===updated.id&&row.copyToken===updated.copyToken&&
        (row.editRevision??0)<updated.editRevision;
      const replace=row=>matches(row)?updated:row;
      const refresh=copy=>copy?.rows.some(matches)?{...copy,rows:copy.rows.map(replace)}:copy;
      if(isLocal&&matches(current)){current=updated;now(current);}
      playingCopy=refresh(playingCopy);
      if(view==='saved'){
        // The listener may have left the playlist while the edit committed.
        // Repaint the current view without starting a second navigation.
        const copy=refresh(shownCopy);
        // Reopening the playlist may already have read a newer revision
        // or a recreated copy from storage. Keep the album in sync.
        const visible=copy?.rows.find(row=>row.id===updated.id);
        items=saved=saved.map(row=>matches(row)?visible??updated:row);
        render(true,null,copy);
      }
      notify('Updated on this device',view==='saved'&&!!selected);
    }catch(e){msg.textContent=e.message;}
  });
  body.append(name,submit,msg);name.focus();
}
$('download').onclick=async()=>{
  if(!selected||busy)return;
  if(view==='saved')return edit(selected);
  // Pin both choices to the displayed recording even if playback advances.
  const song=selected,tracks=libraryComplete?albumTracks(song,false):[];
  const body=panel('Save offline'),pending=el('p','Checking this device…');
  body.append(pending);
  let snapshot;
  try{snapshot=await savedVersions([song,...tracks]);}
  catch{
    pending.textContent='Could not check saved music. Reopen this panel to retry.';
    return;
  }
  if(!pending.isConnected||!$('panel').open)return;
  pending.remove();
  const index=copyIndex();
  for(const [id,rows] of snapshot)index.set(id,rows);
  updateControls();
  const status=copyStatus(song),stored=tracks.filter(t=>copyStatus(t)==='saved').length;
  function choice(id,label,description,items,disabled){
    const action=button(label,()=>{
      $('panel').close();
      void transfers.batch(items);
    });
    action.id=id;
    action.disabled=disabled;
    const note=el('small',description);
    note.id=id+'-detail';
    attr(action,'label',label);
    attr(action,'describedby',note.id);
    action.append(note);
    body.append(action);
    return action;
  }
  const one=choice('saveSong','Save selected song',[song.title,song.artist,
    status==='saved'?'Already saved':status==='outdated'?'Save new version':''].filter(Boolean).join(' · '),
    [song],status==='saved');
  const albumStatus=!tracks.length?'Collection not fully loaded':stored===tracks.length?
    'Already saved':stored+' of '+count(tracks.length,'song')+' saved';
  const all=choice('saveAlbum','Save album',[song.album,song.edition,albumStatus].filter(Boolean).join(' · '),
    tracks,!tracks.length||stored===tracks.length);
  if(!one.disabled)one.focus();
  else if(!all.disabled)all.focus();
};
$('info').onclick=()=>details.recording(selected,view==='saved');
$('device').onclick=()=>{
  const body=panel('Playback');

  body.append(el('p',isLocal?'Offline copy on this device':remote()?'Controlling the other player':current?'Playing on this device':'Select a track to start playing.'));
  if(remote()){
    const turn=state;
    body.append(button('Take over here',()=>{
      if(!sameTurn(turn,state)||isLocal)notify('Playback changed. Open Playback again.');
      else void command('take',cursorFields());
      $('panel').close();
    }));
  }
  if($('connection').dataset.library!=='Local library'&&(!isLocal||roomSlot)){
    const selection=el('select'), label=el('label','Listening session ');
    selection.id='listeningSession';
    for(let i=0;i<=8;i++){
      const option=el('option',i?'Session '+i:'Shared queue');
      option.value=String(i);
      selection.append(option);
    }
    selection.value=String(roomSlot);
    label.append(selection);
    if(isLocal)body.append(el('p','Joining a session stops this offline copy.'));
    const message=el('p',rejoinReason||
      'Choose the same session on another player to share a queue. Numbered queues clear when the server restarts.');
    message.id='sessionStatus';
    message.setAttribute('role','status');
    const join=button('Join session',async()=>{
      const slot=Number(selection.value);
      if(!Number.isInteger(slot)||slot<0||slot>8)return;
      if(slot===roomSlot&&!rejoinReason&&online)return;
      if(changing){
        message.textContent='Playback is changing. Try again when it settles.';
        return;
      }
      const panel=$('panel');
      const current=()=>panel.open&&selection.isConnected&&selection.value===String(slot);
      join.disabled=selection.disabled=true;
      const pending=new AbortController();
      const cancel=()=>pending.abort();
      panel.addEventListener('close',cancel,{once:true});
      const deadline=setTimeout(cancel,8000);
      try{
        // Negotiate by reading only. An older server can ignore the slot
        // on state requests, but must never receive a normal control rev.
        if(slot){
          const res=await fetch('/api',{method:'POST',signal:pending.signal,body:JSON.stringify({op:'state',session:slot})});
          const data=await res.json();
          if(!data.ok||!sessionReply(data.result,slot))throw Error();
        }
        if(!current()||pending.signal.aborted)throw Error();
        // A reload gets a new controller identity. Release even a paused
        // lease so a quick return cannot send Play to the departed window.
        if(!rejoinReason){
          // A control may have committed even if its reply was lost. Stop
          // local commands during the read. When a newer turn is observed,
          // reconcile before allowing the user to retry the switch.
          if(changing)throw Error();
          const stamp=requestTime();
          let fresh;
          changing=true;
          try{fresh=await call('state',{client:id},pending.signal);}
          catch(error){
            // This read may be the first evidence of a rollback. Only an
            // explicit return to Shared can proceed without a scoped reply.
            if(slot||!rejoinReason)throw error;
          }
          finally{changing=false;}
          if(!current()||pending.signal.aborted)throw Error();
          if(fresh&&(fresh.rev!==state.rev||!sameTurn(fresh,state))){
            void apply(fresh,stamp).catch(()=>{});
            throw Error();
          }
          if(fresh?.owner===id&&!(await command('leave',cursorFields())))throw Error();
        }
        if(!current()||pending.signal.aborted)throw Error();
        if(slot)sessionStorage.setItem(roomKey,String(slot));
        else sessionStorage.removeItem(roomKey);
        suspendSleeves();
        location.reload();
      }catch{
        message.textContent='Could not join. Check the server version and connection, then try again.';
        join.disabled=selection.disabled=false;
      }finally{
        clearTimeout(deadline);
        panel.removeEventListener('close',cancel);
      }
    });
    body.append(label,join,message);
  }
  body.append(button('Open a second controller',()=>{window.open('/?controller','_blank','noopener');$('panel').close();}));
};
$('queue').onclick=()=>playingCopy?collection.copyQueue(playingCopy):collection.queue();
$('playlists').onclick=()=>view==='saved'?collection.offlineCatalog():collection.playlists();
$('addlist').onclick=()=>collection.add(selected);
$('lyrics').onclick=()=>details.lyrics(current||selected,current?isLocal:view==='saved');
$('artist').onclick=()=>details.artist(selected,view==='saved');
$('artists').onclick=()=>details.artists();
const openOrganizer=organize({panel,button,el,call,select,notify,items:()=>items,scope:()=>location.host,
  changed:async()=>{
    if(view!=='library')return;
    const key=selected?.id,next=serial+1;
    loadedGeneration=null;
    await browse();
    if(serial!==next||view!=='library'||!libraryComplete)return;
    if($('query').value.trim())search();
    const updated=items.find(row=>row.id===key);
    if(updated&&results.songs.some(row=>row.id===key))select(updated);
    return items;
  }});
$('organize').onclick=()=>view==='saved'?notify('Choose Collection to organize the full library.'):openOrganizer();
// Attribute all output through the click to the old mode. This samples
// the clocks without changing the scheduled successor or play identity.
function splitMode(){
  output.drain();
  journal.splitMode();
}
$('shuffle').onclick=()=>{
  splitMode();
  shuffle=!shuffle;
  shuffled=[];
  output.refresh();
  attr($('shuffle'),'pressed',shuffle);
  notify(shuffle?'Shuffle album on':'Shuffle off');
};
$('repeat').onclick=()=>{
  splitMode();
  repeat=repeat==='off'?'album':repeat==='album'?'one':'off';
  const label={off:'Repeat off',album:'Repeat album',one:'Repeat one'}[repeat];
  output.refresh();
  $('repeat').dataset.mode=repeat;
  $('repeat').title=label+' (R)';
  attr($('repeat'),'pressed',repeat!=='off');
  attr($('repeat'),'label',label);
  notify(label);
};
function setVolume(value){
  audio.volume=Math.min(1,Math.max(0,value));
  audio.muted=false;
  sound.volume();
}
$('volume').oninput=()=>setVolume(Number($('volume').value)/100);
$('mute').onclick=()=>{
  if(!audio.volume)setVolume(0.5);
  else {audio.muted=!audio.muted;sound.volume();}
};
audio.onvolumechange=()=>{
  outputSettings();
  if(output.active&&(audio.muted||!audio.volume))journal.cut('interrupted');
  const quiet=audio.muted||!audio.volume;
  icon($('mute'),quiet?'muted':'volume');
  attr($('mute'),'label',quiet?'Unmute':'Mute');
  $('mute').title=(quiet?'Unmute':'Mute')+' (M)';
  $('volume').value=quiet?0:Math.round(audio.volume*100);
};
function shortcuts(){
  const body=panel('Keyboard shortcuts'),keys=el('dl');
  for(const [key,label] of [['Space','Play or pause'],['← / →','Seek five seconds'],['Shift + ← / →','Previous or next song'],
    ['↑ / ↓','Adjust volume'],['M','Mute'],['S','Shuffle album'],['R','Repeat album, one, or off'],
    ['/','Search'],['L','Lyrics'],['Q','Up next'],['?','Keyboard shortcuts']])
    keys.append(el('dt',key),el('dd',label));
  body.append(keys);
}
document.addEventListener('keydown',event=>{
  if(event.defaultPrevented||event.isComposing||event.altKey||document.querySelector('dialog[open]'))return;
  const key=event.key.toLowerCase();
  if(event.ctrlKey||event.metaKey){
    if(key==='k'){event.preventDefault();$('query').focus();$('query').select();}
    return;
  }
  if(event.target.isContentEditable||event.target.closest('input,textarea,select'))return;
  const actions={' ':'toggle',m:'mute',r:'repeat',s:'shuffle',l:'lyrics',q:'queue','?':'shortcuts'};
  if(key==='/')$('query').focus();
  else if(key==='arrowleft'||key==='arrowright'){
    const step=key==='arrowleft'?-1:1;
    if(event.shiftKey){if(!event.repeat)adjacent(step);}
    else seekTo(playhead()+5*step);
  }else if(key==='arrowup'||key==='arrowdown'){
    if(!remote())setVolume(audio.volume+(key==='arrowup'?0.05:-0.05));
  }else if(Object.hasOwn(actions,key)){
    if(key===' '&&event.target.closest('button'))return;
    if(!event.repeat)$(actions[key]).click();
  }else return;
  event.preventDefault();
});
$('shortcuts').onclick=shortcuts;
$('toggle').onclick=()=>toggle();
$('play').onclick=()=>followsCopy()&&current?.id===selected?.id&&isLocal===(view==='saved')?toggle():playSelected();
$('prev').onclick=()=>adjacent(-1);
$('next').onclick=()=>adjacent(1);
$('seek').oninput=()=>{
  const fraction=Number($('seek').value)/100;
  seekTo(trackDuration()*fraction);
};
$('seek').onchange=commitSeek;
audio.ontimeupdate=()=>{
  checkOutput();
  if(isLocal||ownsSource())paintPosition();
};
audio.onseeked=()=>{
  // A local timed-lyric jump can bypass the slider. Explicitly serialize
  // a backwards jump so a subsequent progress report cannot be rejected.
  const ms=sampleMs();
  if(!changing&&!scrub&&ms!==null&&ms+100<checkpoint())seekTo(ms/1000);
};
audio.onpause=audio.onplay=updateControls;
audio.onended=()=>{
  if(audio.ended)report.log(nativeAttempt?.operation,'play.ended');
  if(output.active)return;
  if(isLocal){if(audio.ended)adjacent(1,true);return;}
  rememberEnd();
  settle();
};
audio.onerror=()=>{if(audio.error)nativeFailure(nativeAttempt);};
for(const name of ['library','saved'])$(name).onclick=()=>{
  recoverLibrary=false;
  // Choosing Collection again is an explicit refresh. Always read every page.
  if(name==='library'&&view===name)loadedGeneration=null;
  view=name;
  $('query').value='';
  $('codec').value='';
  $('scope').value='all';
  browse();
};
for(const name of ['grid','list'])$(name).onclick=()=>{
  layout=name;for(const n of ['grid','list'])attr($(n),'pressed',n===layout);render(true);
};
$('query').oninput=search;
$('scope').onchange=search;
$('codec').onchange=()=>render();
$('sort').onchange=()=>render(true);
$('direction').onclick=()=>{
  reverse=!reverse;
  attr($('direction'),'pressed',reverse);
  render(true);
};
$('connection').onclick=async()=>{await sync();if(online)$('library').click();else notify('Server unavailable. Saved copies are still playable.');};
saved=await offlineRows().catch(()=>[]);
await sync();
void browse();
async function poll(){
  await sync();
  const active=state.owner&&!isLocal;
  setTimeout(poll,!online?2200:active?160:650);
}
setTimeout(poll,650);
