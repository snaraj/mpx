// Standalone MPX. Files live only in this tab and are never written or uploaded.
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
const folder=file=>(file.webkitRelativePath||'').split('/').slice(0,-1).join('/');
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
async function flac(t,head){
  async function read(offset,size){
    if(offset+size<=head.byteLength)return new DataView(head.buffer,offset,size);
    return new DataView(await t.file.slice(offset,offset+size).arrayBuffer());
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
      try{picture(t,await read(p,Math.min(n,4096)),p,n);}catch{/* Skip a malformed picture. */}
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
    TDRC:'date',TRCK:'tracknumber',TPOS:'discnumber',TCON:'genre',TCOM:'composer',TBPM:'bpm'};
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
          const [label,field]=value.split('\0');
          if(field)tag(t,label,field);
        }else tag(t,names[key],value);
      }
    }
    p+=n;
  }
}
function wave(t,v){
  const names={INAM:'title',IART:'artist',IPRD:'album',ICRD:'date',IPRT:'tracknumber',
    ITRK:'tracknumber',IGNR:'genre',ICMT:'comment'};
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
async function inspect(file,images){
  const t={file,tags:Object.create(null),format:ext(file).toUpperCase()};
  try{
    const v=new DataView(await file.slice(0,65536).arrayBuffer());
    if(text(v,0,4)==='fLaC')await flac(t,v);
    else if(text(v,0,3)==='ID3')id3(t,v);
    else if(text(v,0,4)==='RIFF'&&text(v,8,4)==='WAVE')wave(t,v);
  }catch{/* Incomplete metadata must not prevent trying the native decoder. */}
  const get=key=>t.tags[key]?.[0]||'';
  const dir=folder(file),base=stem(file.name),number=base.match(/^(\d{1,3})[ ._-]+/);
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
      if(t.art)break;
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
  const active=current&&!audio.paused;
  icon($('play'),active&&current===selected?'pause':'play');
  $('play').querySelector('span').textContent=active&&current===selected?'Pause':'Play';
  icon($('toggle'),active?'pause':'play');
  attr($('toggle'),'label',active?'Pause':'Play');
  $('toggle').disabled=!current&&!selected;
  $('seek').disabled=!current||!Number.isFinite(audio.duration);
  $('count').textContent=queue.length||'';
  $('next').disabled=!queue.length&&(!current||order.indexOf(current)+1>=order.length);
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
  b.append(el('span',String(t.track||'–').padStart(2,'0')),el('b',label));
  const add=button('+',()=>{queue.push(t);controls();notify('Added to queue');});
  add.className='';
  attr(add,'label','Queue '+t.title);
  add.title='Add to queue';
  row.append(b,el('time',time(t.duration)),add);
  return row;
}
function select(t){
  selected=t;
  $('featured').hidden=!t;
  controls();
  if(!t)return;
  $('album').textContent=t.album;
  $('artist').textContent=t.albumArtist;
  $('edition').textContent=join([t.edition||'Album',t.year,t.tags.catalognumber?.[0]]);
  cover($('hero'),t);
  $('tracks').replaceChildren(...t.release.tracks.map(item=>trackRow(item)));
  for(const row of document.querySelectorAll('#collection .track'))row.classList.toggle('active',rowTracks.get(row)===t);
  for(const tile of document.querySelectorAll('.tile'))attr(tile,'current',tile.dataset.release===t.release.id);
  if(!current)now(t);
}
function browse(keep=false){
  const words=fold($('query').value).trim().split(/\s+/).filter(Boolean);
  results=words.length?library.filter(t=>words.every(w=>t.search.includes(w))):library;
  $('heading').textContent=words.length?'Search results':'Your collection';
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

function unload(){
  audio.pause();
  audio.removeAttribute('src');
  audio.load();
  if(mediaURL)URL.revokeObjectURL(mediaURL);
  mediaURL=null;
  $('elapsed').textContent='0:00';
  $('seek').value=0;
}
function play(){
  const url=mediaURL;
  audio.play().catch(error=>{
    if(url===mediaURL&&error.name!=='AbortError')
      notify(error.name==='NotAllowedError'?'Press Play to begin.':'This browser could not play the file. Check the format or reopen your music.');
  });
}
function start(t,sequence=t.release.tracks){
  unload();
  current=t;
  order=sequence;
  mediaURL=URL.createObjectURL(t.file);
  audio.src=mediaURL;
  now(t);
  play();
  controls();
}
function toggle(){
  if(!current){if(selected)start(selected);return;}
  if(audio.paused)play();else audio.pause();
}
function advance(){
  const queued=queue.shift();
  if(queued&&$('panel').open&&$('body').querySelector('ol'))showQueue();
  const next=queued||order[order.indexOf(current)+1];
  if(next){
    select(next);
    start(next,queued?next.release.tracks:order);
  }else controls();
}
$('play').onclick=()=>current===selected?toggle():start(selected);
$('toggle').onclick=toggle;
$('next').onclick=advance;
$('prev').onclick=()=>{
  const prior=order[order.indexOf(current)-1];
  if(!prior||audio.currentTime>3){audio.currentTime=0;return;}
  select(prior);start(prior,order);
};
$('seek').oninput=()=>{
  if(Number.isFinite(audio.duration))audio.currentTime=audio.duration*Number($('seek').value)/100;
};
audio.ontimeupdate=()=>{
  if(Number.isFinite(audio.duration)&&audio.duration){
    $('elapsed').textContent=time(audio.currentTime);
    $('seek').value=audio.currentTime*100/audio.duration;
  }
};
audio.onloadedmetadata=()=>{
  if(!current||!Number.isFinite(audio.duration))return;
  current.duration=audio.duration;
  $('duration').textContent=time(current.duration);
  for(const row of document.querySelectorAll('.track')){
    if(rowTracks.get(row)===current)row.querySelector('time').textContent=time(current.duration);
  }
  controls();
};
audio.onpause=audio.onplay=controls;
audio.onended=()=>{if(current&&audio.ended)advance();};
audio.onerror=()=>{if(current)notify('Cannot play this file. Try another format or reopen your music.');};

function panel(title){
  const body=$('body');
  body.replaceChildren(el('h2',title));
  if(!$('panel').open)$('panel').showModal();
  return body;
}
$('info').onclick=()=>{
  const t=selected,body=panel('Recording details');
  body.append(el('p',t.title),el('p',join([format(t),t.channels&&t.channels+' ch',t.duration&&time(t.duration)])));
  const fields=el('dl');
  fields.append(el('dt','File'),el('dd',t.file.name));
  for(const [key,values] of Object.entries(t.tags))fields.append(el('dt',key),el('dd',join(values)));
  body.append(fields);
};
function showQueue(){
  const body=panel('Up next');
  if(!queue.length){body.append(el('p','Use + beside a song to add it to the queue.'));return;}
  const list=el('ol');
  queue.forEach((t,i)=>{
    const row=el('li');
    const choose=button(join([t.title,t.artist,t.edition]),()=>{
      queue.splice(i,1);$('panel').close();select(t);start(t);
    });
    const remove=button('×',()=>{queue.splice(i,1);controls();showQueue();});
    choose.className=remove.className='';
    attr(remove,'label','Remove '+t.title);
    row.append(choose,remove);list.append(row);
  });
  body.append(list,button('Clear queue',()=>{queue=[];controls();showQueue();}));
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

function install(tracks){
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
  if($('panel').open)$('panel').close();
  $('body').replaceChildren();
  unload();
  for(const url of artURLs.values())URL.revokeObjectURL(url);
  artURLs.clear();
  current=selected=null;
  queue=[];order=[];limit=48;
  library=Array.from(albums.values()).flatMap(a=>a.tracks);
  $('status').textContent=albums.size+' '+(albums.size===1?'release':'releases')+' · '+library.length+' '+(library.length===1?'track':'tracks');
  $('sources').append($('pickers'));
  $('openFolder').title=$('openFiles').title='Replace this collection and queue';
  $('welcome').hidden=true;
  for(const id of ['sources','search','shelf','player'])$(id).hidden=false;
  $('query').value='';
  browse();
  window.scrollTo(0,0);
}
async function openFiles(input){
  const files=Array.from(input.files);
  input.value='';
  const tracks=files.filter(file=>formats.includes(ext(file))&&file.size&&!file.name.startsWith('._'));
  if(!tracks.length){notify('No music found. Choose audio files or a music folder.');return;}
  const images=new Map();
  for(const file of files){
    if(pictures.includes(ext(file))&&file.size<=16*1024*1024)
      images.set(folder(file)+'/'+stem(file.name).toLowerCase(),{file});
  }
  tracks.sort((a,b)=>collator.compare(a.webkitRelativePath||a.name,b.webkitRelativePath||b.name));
  const previous=$('status').textContent;
  $('openFiles').disabled=$('openFolder').disabled=true;
  $('status').classList.add('busy');
  $('status').textContent='Reading '+tracks.length+'…';
  $('notice').hidden=true;
  try{
    // Bound concurrent reads while keeping the picker order deterministic.
    let index=0,done=0;
    const rows=new Array(tracks.length);
    async function worker(){
      while(index<tracks.length){
        const i=index++;
        rows[i]=await inspect(tracks[i],images);
        if(++done%100===0)$('status').textContent=done+' / '+tracks.length;
      }
    }
    await Promise.all(Array.from({length:Math.min(6,tracks.length)},worker));
    install(rows);
  }catch{
    $('status').textContent=previous;
    notify('Could not open this selection. Try another folder or a smaller batch.');
  }finally{
    $('status').classList.remove('busy');
    $('openFiles').disabled=$('openFolder').disabled=false;
  }
}
$('files').accept=[...formats,...pictures].map(name=>'.'+name).join(',');
$('openFolder').hidden=!('webkitdirectory' in $('folder'));
for(const name of ['folder','files']){
  const input=$(name);
  $(name==='folder'?'openFolder':'openFiles').onclick=()=>input.click();
  input.onchange=()=>openFiles(input);
}
})();
