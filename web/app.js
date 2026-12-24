import {savedItems,localAudio,localCover,audioUrl,save,rename} from './local.js';
const $=id=>document.getElementById(id);
const audio=$('audio'), id=crypto.randomUUID();
const el=(tag,content,cls)=>{const node=document.createElement(tag);if(content!=null)node.textContent=content;if(cls)node.className=cls;return node;};
const button=(label,fn)=>{const b=el('button',label,'action');b.onclick=fn;return b;};
const time=value=>Math.floor(value/60)+':'+String(Math.floor(value%60)).padStart(2,'0');
const attr=(node,name,value)=>node.setAttribute('aria-'+name,String(value));
const icon=(node,name)=>node.querySelector('use').setAttribute('href','#i-'+name);
const format=t=>[t.mime.slice(6).toUpperCase(),t.audio.bits?t.audio.bits+' BIT':'',t.audio.sample_rate/1000+' kHz'].filter(Boolean).join(' · ');
const cache=new Map(),artUrls=new Map();
let items=[],selected,current,saved=[],next=null,layout='grid',view='library',online=false;
let state={rev:-1,queue:[]},recoverLibrary=false,isLocal=false,busy=false,timer,serial=0,loading=0,changing=false;
// Commands use the newest observed revision. Only a completed transition can
// suppress another poll of that revision (detail may be temporarily unavailable).
let appliedRev=-1,loadedOccurrence,pendingPause=null;
const remote=()=>state.owner&&state.owner!==id&&!isLocal;
function notify(msg) {
  clearTimeout(timer); $('notice').hidden=false; $('notice').textContent=msg;
  timer=setTimeout(()=>$('notice').hidden=true,4000);
}
function connected(value) {
  if (value&&!online) $('notice').hidden=true;
  online=value;
  $('connection').classList.toggle('online',value);
  $('connection').querySelector('b').textContent=value?'Connected':'Offline';
}
async function call(op,data={}) {
  const response=await fetch('/api',{method:'POST',body:JSON.stringify({op,...data})});
  if(response.status===503) throw Error('Server unavailable');
  const message=await response.json();
  if(!message.ok) throw Error(message.error==='changed'?'Playback changed on another device. Try again.':'Request unavailable');
  return message.result;
}
async function cover(node,item) {
  const key=item.cover;
  if(node.dataset.key===String(key))return;
  node.dataset.key=String(key); node.replaceChildren();
  if(!key)return;
  const image=new Image();
  image.alt='';image.loading='lazy';image.decoding='async';
  if(!artUrls.has(key)&&saved.some(s=>s.cover===key)){
    const blob=await localCover(key);
    if(blob&&!artUrls.has(key))artUrls.set(key,URL.createObjectURL(blob));
  }
  image.src=artUrls.get(key)||'/art/'+key+(node.id==='hero'?'':'/small');
  image.onerror=()=>{image.remove();delete node.dataset.key;};
  if(node.dataset.key===key)node.replaceChildren(image);
}
function trackRow(track,list=false) {
  const row=el('div',null,'track');
  row.classList.toggle('active',selected?.id===track.id);
  const b=button('',()=>{select(track);start(track);});
  b.className='';
  const label=list?[track.title,track.artist,track.edition].filter(Boolean).join(' · '):track.title;
  b.append(el('span',String(track.track_no||'–').padStart(2,'0')),el('b',label));
  row.append(b,el('time',time(track.audio.duration)));
  if(view!=='saved') {
    const add=button('+',async()=>{if(await command('enqueue',{track:track.id}))notify('Added to queue');});
    add.className='';attr(add,'label','Queue '+track.title);add.title='Add to queue';
    row.append(add);
  }
  return row;
}
function updateControls(){
  const active=current&&current.id===selected?.id&&isLocal===(view==='saved');
  const playing=remote()?state.playing:!audio.paused;
  const play=active&&playing;
  icon($('play'),play?'pause':'play');
  $('play').querySelector('span').textContent=play?'Pause':'Play';
  icon($('toggle'),playing?'pause':'play');
  attr($('toggle'),'label',playing?'Pause':'Play');
  $('device').classList.toggle('remote',Boolean(remote()));
  $('seek').disabled=Boolean(remote())||!current;
  const offline=view==='saved';
  const versions=saved.filter(s=>(s.sourceId||s.id)===selected?.id);
  const has=offline||versions.some(s=>s.sha256===selected?.sha256);
  const outdated=versions.length&&!has;
  if(!busy) {
    $('download').disabled=!!has&&!offline;
    icon($('download'),has?'check':'save');
    $('download').querySelector('span').textContent=offline?'Edit copy':outdated?'Save new version':has?'Saved':'Save offline';
  }
}
function select(t) {
  selected=t;
  $('featured').hidden=!t;
  if(!t)return;
  $('album').textContent=t.album;
  $('artist').textContent=t.album_artist;
  $('edition').textContent=[t.edition||'Album',t.year].filter(Boolean).join('  /  ');
  cover($('hero'),t);
  const tracks=items.filter(x=>x.release===t.release).sort((a,b)=>a.disc_no-b.disc_no||a.track_no-b.track_no);
  $('tracks').replaceChildren(...tracks.map(item=>trackRow(item)));
  document.querySelectorAll('.tile').forEach(tile=>attr(tile,'current',tile.dataset.release===t.release));
  updateControls();
  if(!current)now(t);
}
function now(t) {
  $('song').textContent=t.title;$('by').textContent=t.artist;cover($('thumb'),t);
  $('format').textContent=format(t);$('duration').textContent=time(t.audio.duration);
}
function render(keep=false) {
  const offline=view==='saved';
  $('heading').textContent=$('query').value?'Search results':offline?'Saved offline':'Your collection';
  $('empty').hidden=items.length>0;
  $('empty').textContent=$('query').value?'No matches. Try an artist, album or song.':offline?'Save a track from your collection to listen here without a connection.':'No music found in this collection.';
  const grid=$('collection'); grid.replaceChildren();
  grid.classList.toggle('rows',layout==='list');
  const seen=new Set();
  for(const t of items) {
    if(layout==='list'){grid.append(trackRow(t,true));continue;}
    if(seen.has(t.release))continue;
    seen.add(t.release);
    const tile=el('button',null,'tile'),art=el('div',null,'art');
    tile.dataset.release=t.release;tile.title=[t.album,t.edition].filter(Boolean).join(' · ');
    tile.append(art,el('strong',t.album),el('small',[t.album_artist,t.year].filter(Boolean).join(' · ')));
    cover(art,t);
    tile.onclick=()=>{select(t);window.scrollTo({top:0,behavior:matchMedia('(prefers-reduced-motion:reduce)').matches?'instant':'smooth'});};
    grid.append(tile);
  }
  $('more').hidden=next===null;
  select((keep&&items.find(t=>t.id===selected?.id))||items[0]);
}
async function browse(more=false) {
  const tick=++serial;
  const query=$('query').value.trim();
  for(const name of ['library','saved'])attr($(name),'pressed',view===name);
  try {
    if(view==='saved'){
      const copies=await savedItems();
      if(tick!==serial)return;
      saved=copies; next=null;
      items=saved.filter(t=>[t.title,t.artist,t.album,t.edition].join(' ').toLowerCase().includes(query.toLowerCase()));
    } else {
      const page=await call('search',{query,after:more?next:0});
      if(tick!==serial)return;
      connected(true);
      for(const t of page.items)cache.set(t.id,t);
      items=more?[...items,...page.items]:page.items;
      next=page.next;
    }
    render(more);
  } catch {
    if(tick!==serial)return;
    connected(false);
    if(view==='library'){recoverLibrary=true;view='saved';await browse();notify('Server unavailable. Showing saved music.');}
    else $('empty').textContent='Local storage unavailable.';
  }
}
async function track(key) {
  if(!cache.has(key))cache.set(key,await call('detail',{track:key}));
  return cache.get(key);
}
async function load(t,local) {
  const tick=++loading;
  audio.pause();
  if(audio.src.startsWith('blob:'))URL.revokeObjectURL(audio.src);
  const blob=local?await localAudio(t.id):null;
  if(tick!==loading)return;
  if(local&&!blob)throw Error('Offline copy unavailable');
  audio.src=local?URL.createObjectURL(blob):audioUrl(t);
  current=t;isLocal=local;now(t);$('elapsed').textContent='0:00';$('seek').value=0;
}
async function play(){
  try{await audio.play();}catch(e){if(e.name!=='AbortError')notify('Press Play here to enable audio, or check codec support.');}
}
async function apply(nextState,force=false){
  if(nextState.rev<state.rev||(nextState.rev===appliedRev&&!force))return;
  state=nextState;
  if(pendingPause&&(!state.playing||state.owner!==id||
      state.track!==pendingPause.track||state.occurrence!==pendingPause.occurrence))pendingPause=null;
  if(isLocal&&!force)return;
  const replace=force||isLocal||current?.id!==state.track||loadedOccurrence!==state.occurrence;
  if(replace||state.owner!==id||!state.playing||pendingPause)audio.pause();
  updateControls();
  if(state.track&&replace){
    const tick=loading;
    const t=await track(state.track);
    if(state!==nextState||tick!==loading)return;
    await load(t,false);
    if(state!==nextState||isLocal)return;
    loadedOccurrence=state.occurrence;
  }
  if(state.track&&state.owner===id&&state.playing&&!pendingPause){
    // play() can wait indefinitely for media. Keep controls and polls live so
    // a newer pause or handoff can cancel the pending start via audio.pause().
    if(audio.paused)void play();
  }else audio.pause();
  if(state!==nextState)return;
  appliedRev=state.rev;
  updateControls();
}
async function command(action,params={}) {
  if(changing)return false;
  changing=true;
  try{
    const result=await call('control',{action,client:id,rev:state.rev,...params});
    await apply(result,action==='select'||action==='take');
    return true;
  }catch(e){notify(e.message);return false;}
  finally{changing=false;}
}
async function start(t) {
  if(!t)return;
  if(view==='saved') {
    recoverLibrary=false;
    if(online&&state.owner===id&&state.playing)await command('pause');
    await load(t,true);await play();updateControls();
  }else await command('select',{track:t.id,here:!remote()});
}
async function toggle(){
  if(remote()&&!online)return notify('Reconnect to control the other player.');
  if(!current)return start(selected);
  if(isLocal){
    if(audio.paused)await play();else audio.pause();
  }else if(state.owner===id&&!audio.paused){
    // Stop buffered sound even if the network fails before the next poll.
    pendingPause=state;
    audio.pause();
    if(online)await command('pause');
  }else if(!online)notify('Reconnect to resume streaming.');
  else if(!pendingPause)await command(remote()&&state.playing?'pause':'play');
}
function adjacent(step){
  if(state.queue.length&&step===1&&!isLocal)return command('next');
  if(!items.length)return;
  const pos=items.findIndex(t=>t.id===current?.id);
  const t=items[(pos+step+items.length)%items.length];select(t);
  if(remote()&&view==='library')return command('select',{track:t.id});
  return start(t);
}
async function sync(){
  if(changing)return;
  try{
    const fresh=await call('state',{client:isLocal?null:id});connected(true);
    if(!changing) {
      try {await apply(fresh);}
      catch {notify('The active recording is unavailable. Choose another track.');}
      // Retry with the latest revision after a disconnect or a queue-only race.
      if(pendingPause&&!changing)await command('pause');
    }
    if(recoverLibrary&&!isLocal) {
      recoverLibrary=false;
      view='library';
      await browse();
    }
  }catch{connected(false);}
}
function panel(title){
  const body=$('body');body.replaceChildren(el('h2',title));$('panel').showModal();return body;
}
function edit(t) {
  const body=panel('Edit offline copy');
  body.append(el('p',t.mime==='audio/flac'?'This changes the FLAC title on this device only.':'This changes the title in this device’s offline library only.'));
  const name=el('input');name.value=t.title;name.maxLength=256;attr(name,'label','Offline title');
  const msg=el('p','');
  const submit=button('Save title',async()=>{
    try{
      await rename(t,name.value);$('panel').close();
      if(isLocal&&current?.id===t.id){current={...current,title:name.value.trim()};now(current);}
      await browse();select(items.find(item=>item.id===t.id)||items[0]);notify('Updated on this device');
    }catch(e){msg.textContent=e.message;}
  });
  body.append(name,submit,msg);name.focus();
}
$('download').onclick=async()=>{
  if(view==='saved')return edit(selected);
  const t=selected;
  busy=true;$('download').disabled=true;
  try{
    const record=await call('detail',{track:t.id});
    if(record.id!==t.id||!t.sha256||record.sha256!==t.sha256)
      throw Error('Recording changed. Refresh the library before downloading.');
    await save(record,p=>$('download').querySelector('span').textContent=p+'%');
    saved=await savedItems();notify('Saved and verified on this device');
  }catch(e){notify(e.message||'Could not save this copy.');}
  finally{busy=false;updateControls();}
};
$('info').onclick=async()=>{
  const body=panel('Recording details');
  try{
    const t=view==='saved'?selected:await call('detail',{track:selected.id});
    const fields=el('dl');
    for(const [key,value] of Object.entries(t.tags||{}))fields.append(el('dt',key),el('dd',value.join(' · ')));
    body.append(el('p',format(t)+' · '+t.audio.channels+' ch'),el('p',view==='saved'?'Offline copy':'Original file · Browser decoding'),fields);
  }catch{body.append(el('p','Details unavailable')); }
};
$('device').onclick=()=>{
  const body=panel('Playback');
  body.append(el('p',isLocal?'Offline copy on this device':remote()?'Controlling the other player':current?'Playing on this device':'Select a track to start playing.'));
  if(remote())body.append(button('Play here from the start',()=>{command('take');$('panel').close();}));
  body.append(button('Open a second controller',()=>{window.open('/?controller','_blank','noopener');$('panel').close();}));
};
$('queue').onclick=async()=>{
  const body=panel('Up next');
  if(!state.queue.length){body.append(el('p','Use + next to a song to add it here.'));return;}
  for(const key of state.queue) {
    try{body.append(el('p',(await track(key)).title));}catch{body.append(el('p','Unavailable track'));}
  }
  body.append(button('Clear queue',()=>{command('clear');$('panel').close();}));
};
$('toggle').onclick=toggle;
$('play').onclick=()=>current?.id===selected?.id&&isLocal===(view==='saved')?toggle():start(selected);
$('prev').onclick=()=>adjacent(-1);
$('next').onclick=()=>adjacent(1);
$('seek').oninput=()=>{if(Number.isFinite(audio.duration))audio.currentTime=audio.duration*Number($('seek').value)/100;};
audio.ontimeupdate=()=>{
  if(Number.isFinite(audio.duration)&&!remote()){
    $('elapsed').textContent=time(audio.currentTime);
    $('seek').value=audio.currentTime*100/audio.duration;
  }
};
audio.onpause=audio.onplay=updateControls;
audio.onended=()=>{if(!isLocal&&online&&state.owner===id)command('next');};
audio.onerror=()=>{if(state.owner===id||isLocal)notify('Unable to play. Check the source or codec.');};
for(const name of ['library','saved'])$(name).onclick=()=>{recoverLibrary=false;view=name;$('query').value='';browse();};
for(const name of ['grid','list'])$(name).onclick=()=>{
  layout=name;for(const n of ['grid','list'])attr($(n),'pressed',n===layout);render(true);
};
let debounce;
$('query').oninput=()=>{clearTimeout(debounce);debounce=setTimeout(()=>browse(),120);};
$('more').onclick=()=>browse(true);
$('connection').onclick=async()=>{await sync();if(online)$('library').click();else notify('Server unavailable. Saved copies are still playable.');};
saved=await savedItems();
await sync();await browse();
async function poll(){
  await sync();
  const active=state.owner&&!isLocal;
  setTimeout(poll,!online?2200:active?160:650);
}
setTimeout(poll,650);
