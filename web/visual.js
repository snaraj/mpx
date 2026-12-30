// Disposable display data only. Each source has its own WebKit origin and
// database. Nothing here can select a file, authorize an edit or start audio.
const HASH=/^[0-9a-f]{64}$/;
// The original image digest did not change when preview color conversion
// changed. Retire old display blobs lazily, keeping the existing size ledger.
const CONVERSION='sRGB-1';
const CARD_LIMIT=240, MAX_PREVIEW=512*1024;
const MEMORY=24*1024*1024, DISK=96*1024*1024;
const scope=location.hostname;
const db=new Promise(resolve=>{
  const req=indexedDB.open('mpx-visual-v1',1);
  req.onupgradeneeded=()=>{
    req.result.createObjectStore('pictures');
    req.result.createObjectStore('catalog');
  };
  req.onsuccess=()=>{
    req.result.onversionchange=()=>req.result.close();
    resolve(req.result);
  };
  req.onerror=req.onblocked=()=>resolve(null);
}).catch(()=>null);

async function read(store,key){
  const conn=await db;
  if(!conn)return;
  return new Promise(resolve=>{
    const req=conn.transaction(store).objectStore(store).get(key);
    req.onsuccess=()=>resolve(req.result);
    req.onerror=()=>resolve();
  });
}
export class PreviewCache {
  #entries=new Map();
  #bytes=0;
  get(key){
    const value=this.#entries.get(key);
    if(value){
      // Refresh recency without changing the number of resident bytes.
      this.#entries.delete(key);
      this.#entries.set(key,value);
    }
    return value;
  }
  delete(key){
    const old=this.#entries.get(key);
    if(old)this.#bytes-=old.size;
    this.#entries.delete(key);
  }
  set(key,blob){
    this.delete(key);
    this.#entries.set(key,blob);
    this.#bytes+=blob.size;
    while(this.#bytes>MEMORY||this.#entries.size>384)
      this.delete(this.#entries.keys().next().value);
  }
  clear(){this.#entries.clear();this.#bytes=0;}
}
const memory=new PreviewCache(),onDisk=new Set();
void read('catalog','sizes').then(sizes=>{
  for(const key of Object.keys(sizes||{}))if(HASH.test(key))onDisk.add(key);
  pump();
}).catch(()=>{});
let epoch=0;

// Serialize eviction and insertion in a single transaction across windows.
// Only the compact length ledger is read when adding a new thumbnail.
async function storeMany(blobs,stamp){
  const values=await Promise.all(blobs.map(async([key,blob])=>({key,conversion:CONVERSION,data:await blob.arrayBuffer(),type:blob.type})));
  const conn=await db;
  if(!conn||epoch!==stamp)return;
  const tx=conn.transaction(['pictures','catalog'],'readwrite');
  const catalog=tx.objectStore('catalog'),images=tx.objectStore('pictures');
  const list=catalog.get('sizes');
  list.onsuccess=()=>{
    const sizes=list.result||{};
    if(typeof sizes!=='object'||Array.isArray(sizes)||Object.entries(sizes).some(([k,n])=>
        !HASH.test(k)||!Number.isSafeInteger(n)||n<=0||n>MAX_PREVIEW)){tx.abort();return;}
    for(const item of values){
      delete sizes[item.key];
      sizes[item.key]=item.data.byteLength;
      images.put(item,item.key);
    }
    const keys=Object.keys(sizes);
    let bytes=Object.values(sizes).reduce((a,b)=>a+b,0);
    for(let i=0;bytes>DISK||keys.length-i>2048;i++){
      bytes-=sizes[keys[i]];
      images.delete(keys[i]);
      delete sizes[keys[i]];
    }
    catalog.put(sizes,'sizes');
    tx.oncomplete=()=>{
      if(stamp!==epoch)return;
      onDisk.clear();
      for(const name of Object.keys(sizes))onDisk.add(name);
    };
  };
}

// Do not downsample a hero, saved copy, or any original in the library.
// The long edge of a grid sleeve is at most 512 pixels on disk.
async function miniature(source){
  const url=URL.createObjectURL(source),img=new Image();
  try{
    img.src=url;
    await img.decode();
    const w=img.naturalWidth,h=img.naturalHeight;
    if(!w||!h)throw Error();
    const scale=Math.min(1,512/Math.max(w,h));
    if(scale===1&&source.size<=MAX_PREVIEW)return source;
    const canvas=document.createElement('canvas');
    canvas.width=Math.max(1,Math.round(w*scale));
    canvas.height=Math.max(1,Math.round(h*scale));
    const context=canvas.getContext('2d');
    context.imageSmoothingQuality='high';
    context.drawImage(img,0,0,canvas.width,canvas.height);
    const blob=await new Promise(done=>canvas.toBlob(done,source.type,0.94));
    canvas.width=canvas.height=0;
    if(!blob?.size)throw Error();
    return blob;
  }finally{URL.revokeObjectURL(url);}
}

const pending=new Map(),active=new Map(),nearby=new Set(),visible=new Set();
function proximity(nodes,margin){
  return new IntersectionObserver(entries=>{
    for(const e of entries){
      if(e.isIntersecting&&pending.has(e.target))nodes.add(e.target);
      else nodes.delete(e.target);
    }
    pump();
  },{rootMargin:margin});
}
const screen=proximity(visible,'0px'),ahead=proximity(nearby,'180% 0px');
function forget(node){
  screen.unobserve(node);
  ahead.unobserve(node);
  const key=pending.get(node);
  pending.delete(node);
  if(missed.has(key)&&![...pending.values()].includes(key))missed.delete(key);
  nearby.delete(node);
  visible.delete(node);
}
// Lazy images can detach before either image event runs. Retire their
// object URLs explicitly on every tile replacement and grid reset.
const urls=new Map();
export function dropSleeve(node){
  forget(node);
  urls.get(node)?.();
}
function show(node,key,blob){
  if(node.dataset.sleeve!==key)return;
  const img=new Image(),url=URL.createObjectURL(blob);
  img.alt='';
  img.decoding='async';
  if(document.getElementById('collection').childElementCount>CARD_LIMIT)img.loading='lazy';
  urls.get(node)?.();
  function release(){
    img.onload=img.onerror=null;
    URL.revokeObjectURL(url);
    urls.delete(node);
  }
  urls.set(node,release);
  img.onload=release;
  img.onerror=()=>{
    release();
    memory.delete(key);
    onDisk.delete(key);
    if(img.parentNode===node&&node.dataset.sleeve===key)fallback(node,key);
  };
  img.src=url;
  node.replaceChildren(img);
}
function fallback(node,key){
  if(!node.isConnected||node.dataset.sleeve!==key)return;
  const img=new Image();
  img.alt='';
  img.src='/art/'+key+'/small';
  node.replaceChildren(img);
}
let artworkRequests=new AbortController();
export function suspendSleeves(){
  artworkRequests.abort();
}
// WebKit can tear down network access before pagehide on an ordinary
// reload. Cancel the old document's reads before navigation starts.
window.addEventListener('beforeunload',suspendSleeves);
window.addEventListener('pagehide',suspendSleeves);
function resumeSleeves(){
  if(!artworkRequests.signal.aborted)return;
  artworkRequests=new AbortController();
  pump();
}
window.addEventListener('pageshow',resumeSleeves);
window.addEventListener('focus',resumeSleeves);
async function load(key,stamp,local,signal){
  const hit=await read('pictures',key).catch(()=>null);
  if(signal.aborted)return false;
  if(hit?.key===key&&hit.conversion===CONVERSION&&hit.data instanceof ArrayBuffer&&hit.data.byteLength>0&&
      hit.data.byteLength<=MAX_PREVIEW&&['image/jpeg','image/png'].includes(hit.type)){
    return new Blob([hit.data],{type:hit.type});
  }
  // A second window may have evicted this key. Requeue it on the slow
  // lane instead of turning a burst of disk reads into a burst of fetches.
  if(local){onDisk.delete(key);return false;}
  const response=await fetch('/art/'+key+'/small',{signal});
  if(!response.ok)throw Error();
  const source=await response.blob();
  if(!['image/jpeg','image/png'].includes(source.type)||source.size>8*1024*1024)throw Error();
  const small=await miniature(source);
  if(small.size<=MAX_PREVIEW)void storeMany([[key,small]],stamp).catch(()=>{});
  return small;
}
// A first-page contact sheet is disposable. Its tiny previews never enter
// the durable cache, and placeholders never authorize an interaction.
let batchRequest,fetchingBatch=false;
const contact=new Map(),missed=new Set();
export function shelfHint(){
  return strip?.generation||'';
}
function jpeg(value,limit){
  if(typeof value!=='string'||value.length>Math.ceil(limit/3)*4||!value.startsWith('/9j/'))return;
  try{
    const bytes=Uint8Array.from(atob(value),c=>c.charCodeAt(0));
    if(bytes.length<=limit)return new Blob([bytes],{type:'image/jpeg'});
  }catch{}
}
export function primeShelf(page,request){
  const generation=page.display_generation||page.items[0]?.catalog_generation;
  const capable=HASH.test(generation)&&page.previews===true;
  if(!capable)batchRequest=null;
  else if(batchRequest?.generation!==generation||batchRequest.request!==request)
    batchRequest={generation,request};
  missed.clear();
  if(!HASH.test(generation))return;
  const {cards,pictures,conversion}=page.shelf||{};
  if(!Array.isArray(cards)||cards.length>CARD_LIMIT||!cards.every(validCard))return;
  contact.clear();
  strip={cards,generation,scope};
  if(conversion!==CONVERSION)return;
  for(const {cover} of cards){
    const blob=cover&&jpeg(pictures?.[cover],8192);
    if(blob)contact.set(cover,blob);
  }
}
function finish(key,blob,stamp){
  if(stamp!==epoch)return;
  missed.delete(key);
  if(blob&&blob.size<=MAX_PREVIEW)memory.set(key,blob);
  for(const [node,hash] of pending){
    if(hash!==key)continue;
    forget(node);
    if(!node.isConnected)continue;
    if(blob)show(node,key,blob);
    else fallback(node,key);
  }
}
async function batch(keys,stamp,idleKeys){
  const source=batchRequest;
  fetchingBatch=true;
  for(const key of keys)active.set(key,true);
  try{
    const result=await source.request('previews',{hashes:keys});
    if(stamp!==epoch||source!==batchRequest)return;
    if(result?.conversion!==CONVERSION)throw Error();
    if(!Number.isSafeInteger(result.count)||result.count<1||result.count>keys.length)throw Error();
    const blobs=[];
    for(const key of keys.slice(0,result.count)){
      const blob=jpeg(result.pictures?.[key],196608);
      if(!blob){
        if(![...pending.values()].includes(key))continue;
        missed.add(key);
        continue;
      }
      if(idleKeys.has(key))background++;
      finish(key,blob,stamp);
      blobs.push([key,blob]);
    }
    if(blobs.length)void storeMany(blobs,stamp).catch(()=>{});
  }catch{
    // Earlier servers and failed transports retain the original path.
    if(stamp===epoch&&source===batchRequest)batchRequest=null;
  }finally{
    for(const key of keys)active.delete(key);
    fetchingBatch=false;
    pump();
  }
}

let slow=0;
function start(key,local){
  const stamp=epoch;
  const {signal}=artworkRequests;
  if(!local)slow++;
  const job=load(key,stamp,local,signal).catch(()=>null).then(blob=>{
    if(blob===false||signal.aborted)return;
    finish(key,blob,stamp);
  }).finally(()=>{
    if(!local)slow--;
    active.delete(key);
    pump();
  });
  active.set(key,job);
}

let scheduled=false,background=0;
function pump(){
  if(artworkRequests.signal.aborted||scheduled||!pending.size||active.size>=16)return;
  scheduled=true;
  requestAnimationFrame(()=>{
    scheduled=false;
    if(artworkRequests.signal.aborted)return;
    // Re-prioritize on every viewport change. A visible hit on disk never
    // waits behind a queue of original covers on the network.
    if(batchRequest&&!fetchingBatch&&active.size<13&&missed.size<32){
      const keys=new Set();
      const playing=!document.getElementById('audio')?.paused;
      const groups=playing||document.hidden?[visible]:[visible,nearby,pending.keys()];
      // Keep three slots free for disk hits and original-cover fallback.
      // Stop probing a sparse directory until the queued misses drain.
      const capacity=Math.min(13-active.size,playing?3:13);
      const idleKeys=new Set();
      for(const group of groups){
        const idle=group!==visible&&group!==nearby;
        for(const node of group){
          if(keys.size>=capacity||(idle&&background+idleKeys.size>=CARD_LIMIT))break;
          const key=pending.get(node);
          if(node.isConnected&&key&&!onDisk.has(key)&&!missed.has(key)&&!active.has(key)&&!keys.has(key)){
            keys.add(key);
            if(idle)idleKeys.add(key);
          }
        }
      }
      if(keys.size)void batch([...keys],epoch,idleKeys);
    }
    if(active.size>=16)return;
    for(const group of [visible,nearby,pending.keys()]){
      const idle=group!==visible&&group!==nearby;
      if(idle&&(background>=CARD_LIMIT||document.hidden||
        !document.getElementById('audio')?.paused))break;
      for(const node of group){
        const key=pending.get(node);
        if(!key||active.has(key))continue;
        if(!node.isConnected){forget(node);continue;}
        const local=onDisk.has(key);
        // Playback can leave the entire miss backlog outside the viewport.
        // If probes are throttled, let visible covers use originals directly.
        const saturated=missed.size>=32;
        if(!local&&batchRequest&&!missed.has(key)&&!(saturated&&group===visible))continue;
        if(!local&&slow>=(idle?1:3))continue;
        if(idle&&background>=CARD_LIMIT)return;
        if(idle)background++;
        start(key,local);
        if(active.size>=16)return;
      }
    }
  });
}
document.addEventListener('visibilitychange',pump);
document.addEventListener('pause',pump,true);

export function sleeve(node,key){
  if(!HASH.test(key))return;
  node.dataset.sleeve=key;
  const hit=memory.get(key);
  if(hit){
    show(node,key,hit);
    return;
  }
  const tiny=contact.get(key);
  if(tiny)show(node,key,tiny);
  pending.set(node,key);
  screen.observe(node);
  ahead.observe(node);
  pump();
}
export function resetSleeves(){
  for(const release of urls.values())release();
  screen.disconnect();
  ahead.disconnect();
  nearby.clear();visible.clear();pending.clear();missed.clear();background=0;
}

const validCard=t=>t&&typeof t.release==='string'&&/^[a-f0-9]{32}$/.test(t.release)&&
  (t.cover===null||typeof t.cover==='string'&&HASH.test(t.cover))&&
  [t.album,t.album_artist,t.edition,t.year].every(v=>typeof v==='string'&&v.length<=1024);
let strip;
export const restored=read('catalog','strip').then(data=>{
  if(data?.scope===scope&&HASH.test(data.generation)&&Array.isArray(data.cards)&&
     data.cards.length<=CARD_LIMIT&&Array.from(data.cards).every(validCard)&&epoch===0&&!strip)strip=data;
}).catch(()=>{});
export const labels=generation=>strip&&strip.generation===generation?strip.cards:[];
export async function saveLabels(generation,albums){
  if(!HASH.test(generation))return;
  const cards=albums.slice(0,CARD_LIMIT).map(({release,album,album_artist,edition,year,cover})=>
    ({release,album,album_artist,edition,year,cover}));
  if(!cards.every(validCard))return;
  const snapshot=strip={generation,cards,scope};
  const conn=await db;
  if(conn&&strip===snapshot)conn.transaction('catalog','readwrite').objectStore('catalog').put(snapshot,'strip');
}
export async function clearVisuals(){
  epoch++;
  memory.clear();onDisk.clear();contact.clear();missed.clear();strip=null;
  const conn=await db;
  if(!conn)throw Error('Display store unavailable');
  const tx=conn.transaction(['pictures','catalog'],'readwrite');
  for(const name of ['pictures','catalog'])tx.objectStore(name).clear();
  return new Promise((resolve,reject)=>{tx.oncomplete=resolve;tx.onabort=()=>reject(tx.error);});
}
