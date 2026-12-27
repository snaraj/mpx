// Incremental SHA-256, matching src/codec.rs. The managed scheme can lack
// WebCrypto, and digest() requires the entire recording in one ArrayBuffer.
const K=new Uint32Array([
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ]);
const rotate=(n,b)=>(n>>>b)|(n<<(32-b));
class Sha256 {
  state=new Uint32Array([0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,
    0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19]);
  words=new Uint32Array(64);
  bytes=0;
  block(data,offset){
    const w=this.words,h=this.state;
    for(let i=0;i<16;i++)w[i]=data.getUint32(offset+i*4);
    for(let i=16;i<64;i++){
      const x=w[i-15],y=w[i-2];
      w[i]=w[i-16]+(rotate(x,7)^rotate(x,18)^x>>>3)+w[i-7]+(rotate(y,17)^rotate(y,19)^y>>>10);
    }
    let a=h[0],b=h[1],c=h[2],d=h[3],e=h[4],f=h[5],g=h[6],v=h[7];
    for(let i=0;i<64;i++){
      const t=v+(rotate(e,6)^rotate(e,11)^rotate(e,25))+((e&f)^(~e&g))+K[i]+w[i];
      const u=(rotate(a,2)^rotate(a,13)^rotate(a,22))+((a&b)^(a&c)^(b&c));
      v=g;g=f;f=e;e=(d+t)|0;d=c;c=b;b=a;a=(t+u)|0;
    }
    h[0]+=a;h[1]+=b;h[2]+=c;h[3]+=d;h[4]+=e;h[5]+=f;h[6]+=g;h[7]+=v;
  }
  // All non-final chunks are multiples of the 64-byte compression block.
  update(buffer,final){
    const data=new DataView(buffer),length=buffer.byteLength,tail=length%64;
    this.bytes+=length;
    for(let i=0;i<length-tail;i+=64)this.block(data,i);
    if(!final){
      if(tail)throw Error('Invalid verification block');
      return;
    }
    const pad=new Uint8Array(tail>=56?128:64),end=new DataView(pad.buffer);
    pad.set(new Uint8Array(buffer,length-tail));
    pad[tail]=128;
    end.setUint32(pad.length-8,Math.floor(this.bytes/0x20000000));
    end.setUint32(pad.length-4,this.bytes*8);
    for(let i=0;i<pad.length;i+=64)this.block(end,i);
    return Array.from(this.state,n=>n.toString(16).padStart(8,'0')).join('');
  }
}

// Version 1 audio and covers were single Blobs. Keep them readable in place.
const CHUNK=524288,ART=8*1024*1024;
const db=new Promise((resolve,reject)=>{
  const req=indexedDB.open('mpx-copies',3);
  req.onupgradeneeded=event=>{
    const conn=req.result;
    if(!event.oldVersion){
      conn.createObjectStore('catalog',{keyPath:'id'});
      conn.createObjectStore('audio');
      conn.createObjectStore('covers');
    }
    if(event.oldVersion<2){
      req.transaction.objectStore('catalog').createIndex('cover','cover');
      conn.createObjectStore('pending',{keyPath:'id'});
      conn.createObjectStore('chunks');
    }
    conn.createObjectStore('snapshots',{keyPath:'id'});
  };
  req.onsuccess=()=>{
    const conn=req.result;
    conn.onversionchange=()=>conn.close();
    resolve(conn);
  };
  req.onerror=()=>reject(req.error);
  req.onblocked=()=>reject(Error('Close other MPX windows and reload to upgrade offline storage.'));
});
db.catch(()=>{}); // Browsing and streaming still work without device storage.
function check(signal){
  if(signal?.aborted)throw new DOMException('Download cancelled','AbortError');
}
async function read(store,key,all=key===undefined){
  const conn=await db;
  const table=conn.transaction(store).objectStore(store);
  const req=all?table.getAll(key):table.get(key);
  return new Promise((resolve,reject)=>{
    req.onsuccess=()=>resolve(req.result);
    req.onerror=()=>reject(req.error);
  });
}
// Perform conditional writes inside IDB callbacks. No transaction spans a fetch,
// Blob read or digest. Abort also rolls back any writes queued before a throw.
async function change(names,signal,work,mode='readwrite'){
  const conn=await db;
  check(signal);
  return new Promise((resolve,reject)=>{
    const tx=conn.transaction(names,mode);
    let error;
    const stop=()=>{try{tx.abort();}catch{/* already committed */}};
    const done=()=>signal?.removeEventListener('abort',stop);
    signal?.addEventListener('abort',stop,{once:true});
    tx.oncomplete=()=>{done();resolve();};
    tx.onabort=()=>{done();reject(error||tx.error||new DOMException('Cancelled','AbortError'));};
    function run(fn){
      try{check(signal);fn();}
      catch(e){error=e;stop();}
    }
    const then=(req,fn)=>{req.onsuccess=()=>run(()=>fn(req.result));};
    run(()=>work(name=>tx.objectStore(name),then));
  });
}
const asBlob=data=>data instanceof Blob?data:new Blob([data.bytes],{type:data.mime});
let blobSupport;
function supportsBlobs(){
  // A persistent WebKit store can accept and verify Blob chunks, yet
  // compose a shorter recording after a process restart. Use bounded
  // ArrayBuffers on Apple browsers and the embedded Mac player. Continue
  // to read both representations, including mixed resumed checkpoints.
  if(globalThis.location?.protocol==='mpx:'||globalThis.navigator?.vendor==='Apple Computer, Inc.')
    return false;
  // Other ephemeral stores may also reject Blob writes.
  return blobSupport??=change(['chunks'],null,store=>{
    store('chunks').put(new Blob(['x']),'probe');
    store('chunks').delete('probe');
  }).then(()=>true,()=>false);
}
const blocks=id=>IDBKeyRange.bound([id,0],[id,Number.MAX_SAFE_INTEGER]);
export const savedItems=()=>read('catalog');
// Other windows can save or remove copies at any time. Read one consistent
// snapshot of the requested versions without loading unrelated offline rows.
export async function savedVersions(items){
  const versions=new Map(items.map(t=>[t.id,[]]));
  const ids=versions.keys();
  await change(['catalog'],null,(store,then)=>{
    const table=store('catalog');
    function next(){
      const {value:id,done}=ids.next();
      if(done)return;
      const prefix=id+':';
      then(table.getAll(IDBKeyRange.bound(prefix,prefix+'\uffff')),rows=>{
        versions.set(id,rows);
        next();
      });
    }
    for(let i=0;i<Math.min(16,versions.size);i++)next();
  },'readonly');
  return versions;
}
export const pendingItems=()=>read('pending');
export const localCover=async hash=>{
  const value=await read('covers',hash);
  return value&&asBlob(value);
};
export const audioUrl=item=>'/audio/'+item.id+'/'+item.sha256+'/'+item.size;
const copyKey=item=>item.id+':'+item.sha256;
function validate(item){
  if(typeof item.id!=='string'||!/^[a-f0-9]{32}$/.test(item.id)||
     typeof item.sha256!=='string'||!/^[a-f0-9]{64}$/.test(item.sha256)||
     !Number.isSafeInteger(item.size)||item.size<1||!/^audio\/[a-z0-9-]+$/.test(item.mime)||
     (item.cover!=null&&!/^[a-f0-9]{64}$/.test(item.cover)))
    throw Error('Recording changed. Refresh the library and try again.');
}
const conflict=()=>Error('This copy changed in another window. Reopen Offline to check it.');

// The list is a device-only reference to published copies. A new token on
// each save also distinguishes delete/recreate from an unchanged revision.
const listKey=list=>(list.shared?'library:':'device:')+list.id;
export const savedPlaylist=list=>read('snapshots',listKey(list));
export const savedPlaylists=()=>read('snapshots');
const playlistConflict=()=>Error('Offline playlist changed. Reopen Playlists and try again.');
export function deletePlaylistCopy(list){
  return change(['snapshots'],null,(store,then)=>{
    const lists=store('snapshots');
    then(lists.get(list.id),prior=>{
      if(!prior||prior.token!==list.token)throw playlistConflict();
      lists.delete(list.id);
    });
  });
}

// Verify ownership and every exact catalog key under one lock. Never read
// audio bodies here. The descriptor and verified chunks publish together.
async function playlistRows(list,expected=list.token,signal,write=false){
  const copies=new Map();
  if(!Array.isArray(list.tracks)||!list.tracks.length||list.tracks.length>500||
      !list.tracks.every(key=>typeof key==='string'&&/^[a-f0-9]{32}:[a-f0-9]{64}$/.test(key)))
    throw Error('Invalid offline playlist.');
  await change(['snapshots','catalog','audio'],signal,(store,then)=>{
    const lists=store('snapshots');
    then(lists.get(list.id),prior=>{
      if((prior?.token??null)!==expected)throw playlistConflict();
      for(const key of new Set(list.tracks)){
        then(store('catalog').get(key),row=>{
          if(row?.sourceId&&row.id===key&&row.sourceId+':'+row.sha256===key){
            then(store('audio').getKey(key),found=>{
              if(found)copies.set(key,row);
              else if(write)throw conflict();
            });
          }else if(write)throw conflict();
        });
      }
      // A failed check above aborts the entire transaction, including put.
      if(write)lists.put(list);
    });
  },write?'readwrite':'readonly');
  return list.tracks.map(key=>copies.get(key));
}
export const openPlaylistCopy=list=>playlistRows(list);
// A fresh token takes over the exact source+digest checkpoint. A superseded
// fetch cannot append, discard or publish under the new owner's token.
function claim(job,signal){
  return change(['pending','catalog'],signal,(store,then)=>{
    then(store('catalog').getKey(job.id),saved=>{
      if(saved!==undefined)throw new DOMException('Already saved','ConstraintError');
      const pending=store('pending');
      then(pending.get(job.id),prior=>{
        if(prior){
          if(prior.size!==job.size||prior.mime!==job.mime||!Number.isSafeInteger(prior.offset)||
             prior.offset<0||prior.offset>job.size||(prior.offset!==job.size&&prior.offset%CHUNK))
            throw Error('Discard the incomplete copy and try again.');
          job.offset=prior.offset;
        }
        pending.put(job);
      });
    });
  });
}
function owned(job,extra,signal,fn){
  return change(['pending',...extra],signal,(store,then)=>{
    then(store('pending').get(job.id),current=>{
      if(!current||current.token!==job.token||current.offset!==job.offset)throw conflict();
      fn(store);
    });
  });
}
export function discard(job){
  return owned(job,['chunks'],null,store=>{
    store('pending').delete(job.id);
    store('chunks').delete(blocks(job.id));
  });
}
async function bytes(res,limit,signal){
  if(!res.body)throw Error('Missing download data.');
  const reader=res.body.getReader(),out=new Uint8Array(limit);
  let length=0;
  try{
    for(;;){
      check(signal);
      const {done,value}=await reader.read();
      if(done)return length===limit?out.buffer:out.buffer.slice(0,length);
      if(value.byteLength>limit-length)throw Error('Oversized download response.');
      out.set(value,length);
      length+=value.byteLength;
    }
  }catch(error){reader.cancel().catch(()=>{});throw error;}
}
async function fetchBlock(item,start,end,signal){
  const range=start+'-'+(end-1);
  // The managed scheme schedules these ranges independently of playback.
  const url=audioUrl(item)+(location.protocol==='mpx:'?'/download':'');
  const res=await fetch(url,{headers:{Range:'bytes='+range},signal});
  if(res.status!==206||res.headers.get('Content-Range')!=='bytes '+range+'/'+item.size||
     res.headers.get('Content-Type')!==item.mime){
    res.body?.cancel().catch(()=>{});
    throw Error('Source unavailable. Try again when connected.');
  }
  const data=await bytes(res,end-start,signal);
  if(data.byteLength!==end-start)throw Error('Incomplete download');
  return data;
}
async function artwork(hash,blobs,signal){
  if(!hash)return;
  check(signal);
  const res=await fetch('/art/'+hash,{signal});
  const mime=res.headers.get('Content-Type');
  if(!res.ok||!['image/jpeg','image/png'].includes(mime)){
    res.body?.cancel().catch(()=>{});
    throw Error('Artwork unavailable. Try again.');
  }
  const data=await bytes(res,ART,signal);
  if(!data.byteLength||new Sha256().update(data,true)!==hash)
    throw Error('Artwork changed. Download cancelled.');
  return blobs?new Blob([data],{type:mime}):{bytes:data,mime};
}
async function verify(job,signal){
  // Never trust a stored hash state. Re-read the persisted bytes on every
  // finalization, including any prefix written by an earlier app session.
  const sha=new Sha256();
  for(let start=0;start<job.size;start+=CHUNK){
    check(signal);
    const block=await read('chunks',[job.id,start]);
    const expected=Math.min(CHUNK,job.size-start);
    if(block instanceof Blob&&block.size!==expected)return false;
    const data=block instanceof Blob?await block.arrayBuffer():block;
    const final=start+CHUNK>=job.size;
    if(!(data instanceof ArrayBuffer)||data.byteLength!==expected)
      return false;
    const digest=sha.update(data,final);
    if(final)return digest===job.id.slice(-64);
  }
}
// Only a listener's explicit save can claim, resume or publish a copy.
const saving=new Map();
export async function save(item,progress=()=>{},signal){
  item={...item};
  validate(item);
  check(signal);
  const blobs=await supportsBlobs();
  check(signal);
  const job={id:copyKey(item),size:item.size,mime:item.mime,title:item.title,
    token:crypto.randomUUID(),offset:0};
  await claim(job,signal);
  const report=()=>progress(Math.floor(job.offset/job.size*99));
  check(signal);
  report();
  while(job.offset<job.size){
    check(signal);
    const end=job.offset+Math.min(CHUNK,job.size-job.offset);
    // Playback may share this range, but never owns the save's cancellation.
    const part={size:item.size,mime:item.mime,start:job.offset,end,
      work:fetchBlock(item,job.offset,end,signal)};
    saving.set(job.id,part);
    let data;
    try{data=await part.work;}
    finally{if(saving.get(job.id)===part)saving.delete(job.id);}
    await owned(job,['chunks'],signal,store=>{
      store('chunks').put(blobs?new Blob([data]):data,[job.id,job.offset]);
      store('pending').put({...job,offset:end});
    });
    job.offset=end;
    report();
  }
  if(!await verify(job,signal)){
    await discard(job);
    throw Error('File changed. Download cancelled.');
  }
  const cover=await artwork(item.cover,blobs,signal);
  // The audio descriptor is the publication point. No second full-size copy.
  await owned(job,['audio','covers','catalog'],signal,store=>{
    store('audio').add({size:item.size,mime:item.mime},job.id);
    if(cover)store('covers').put(cover,item.cover);
    store('catalog').add({...item,sourceId:item.id,id:job.id,copyToken:job.token,
      originalTitle:item.title,editRevision:0});
    store('pending').delete(job.id);
  });
  progress(100);
}

// IDB supplies file-backed Blob handles where available. Only a playback
// request composes the complete Blob. Metadata edits read a bounded slice.
async function audioSlice(id,first=0,last=Infinity,original=false){
  const conn=await db;
  const tx=conn.transaction(['audio','chunks']);
  const req=tx.objectStore('audio').get(id);
  return new Promise((resolve,reject)=>{
    let result,error;
    tx.onabort=()=>reject(error||tx.error);
    tx.oncomplete=()=>resolve(result);
    const guard=fn=>()=>{
      try{fn();}catch(e){error=e;tx.abort();}
    };
    req.onsuccess=guard(()=>{
      const entry=req.result;
      if(!entry)return;
      const single=entry instanceof Blob?entry:entry.original;
      if(single instanceof Blob){
        const edit=entry.edit;
        result=original?single.slice(first,last):edit?
          new Blob([single.slice(0,edit.start),edit.bytes,single.slice(edit.end)],{type:entry.mime}):single;
        return;
      }
      const {size,mime,edit}=entry;
      const end=Math.min(last,size);
      if(first>=end){result=new Blob();return;}
      let pos=first-first%CHUNK;
      const start=pos,parts=[];
      const range=IDBKeyRange.bound([id,start],[id,end],false,true);
      const it=tx.objectStore('chunks').openCursor(range);
      it.onsuccess=guard(()=>{
        const cursor=it.result;
        if(cursor){
          if(!(cursor.value instanceof Blob||cursor.value instanceof ArrayBuffer))
            throw Error('Invalid offline copy.');
          const part=cursor.value instanceof Blob?cursor.value:new Blob([cursor.value]);
          if(cursor.key[1]!==pos||part.size!==Math.min(CHUNK,size-pos))
            throw Error('Incomplete offline copy.');
          parts.push(part);
          pos+=part.size;
          cursor.continue();
          return;
        }
        if(pos<end)throw Error('Incomplete offline copy.');
        const data=new Blob(parts,{type:mime});
        if(data.size!==pos-start)throw Error('Incomplete offline copy. Remove and download again.');
        if(original)result=data.slice(first-start,end-start);
        else result=edit?new Blob([data.slice(0,edit.start),edit.bytes,data.slice(edit.end)],{type:mime}):data;
      });
    });
  });
}
export const localAudio=id=>audioSlice(id);

const RANGE=2*1024*1024;
const changedRecording=()=>Error('Recording changed. Refresh the library and try again.');
// A deferred catalog entry has no digest yet. Look at this source's saved
// versions only, without asking the server to prepare an already saved file.
async function savedCopy(item){
  if(item.sha256)return read('catalog',copyKey(item));
  const prefix=item.id+':';
  const rows=await read('catalog',IDBKeyRange.bound(prefix,prefix+'\uffff'),true);
  return rows.find(row=>row.sourceId===item.id&&row.version===item.version);
}
function checkRange(start,end,size){
  if(!Number.isSafeInteger(start)||!Number.isSafeInteger(end)||start<0||end<start||end>size)
    throw new RangeError('Invalid recording range.');
}
async function originalReader(copy,signal,closed){
  const {id,size,sha256}=copy;
  const entry=await read('audio',id);
  check(signal);
  const single=entry instanceof Blob?entry:entry?.original;
  if((single??entry)?.size!==size)throw Error('Incomplete offline copy.');
  if(single instanceof Blob){
    // Older versions rewrote TITLE in place. Never pass such a Blob off as
    // the pinned original, even if the replacement had exactly the same size.
    const sha=new Sha256();
    for(let start=0;start<size;start+=RANGE){
      const bytes=await single.slice(start,start+RANGE).arrayBuffer();
      check(signal);
      const final=start+RANGE>=size;
      const digest=sha.update(bytes,final);
      if(final&&digest!==sha256)
        throw Error('Original bytes unavailable for this edited legacy copy.');
    }
  }
  return async(start,end,signal)=>{
    check(closed);
    check(signal);
    checkRange(start,end,size);
    let out;
    for(let pos=start;pos<end;){
      // Align larger requests so even a mid-chunk start visits at most
      // four stored chunks per transaction.
      const next=Math.min(end,pos+RANGE-pos%CHUNK);
      // An older client may replace the stored Blob after verification.
      const blob=single instanceof Blob?single.slice(pos,next):await audioSlice(id,pos,next,true);
      check(closed);
      check(signal);
      if(blob?.size!==next-pos)throw Error('Incomplete offline copy.');
      const bytes=new Uint8Array(await blob.arrayBuffer());
      check(closed);
      check(signal);
      if(pos===start&&next===end)return bytes;
      out??=new Uint8Array(end-start);
      out.set(bytes,pos-start);
      pos=next;
    }
    return out??new Uint8Array();
  };
}

// One shared operation per recording (identity lookup or the next block).
// Leaving a wait aborts the transfer only when its last consumer leaves.
function share(job,signal,work){
  check(signal);
  if(!job.pending){
    const controller=new AbortController();
    const task=job.pending={controller,waiters:new Set()};
    const finish=error=>{
      if(job.pending!==task)return;
      job.pending=null;
      controller.signal.onabort=null;
      for(const done of task.waiters)done(error);
    };
    controller.signal.onabort=()=>finish(new DOMException('Download cancelled','AbortError'));
    Promise.resolve().then(()=>{
      check(controller.signal);
      return work(controller.signal);
    }).then(()=>finish(),error=>finish(error||changedRecording()));
  }
  const task=job.pending;
  return new Promise((accept,reject)=>{
    const done=error=>{
      task.waiters.delete(done);
      signal?.removeEventListener('abort',abort);
      if(error)reject(error);
      else accept();
    };
    const abort=()=>{
      done(new DOMException('Download cancelled','AbortError'));
      if(!task.waiters.size)task.controller.abort();
    };
    task.waiters.add(done);
    signal?.addEventListener('abort',abort,{once:true});
  });
}

const PRELOAD=128*1024*1024;
export function playbackCache(resolve){
  const recent=new Set();
  let session=new AbortController(),current,hint;

  // Offline keys are local catalog keys, never valid source URLs. A missing
  // device copy must fail locally, even if the source is currently reachable.
  function source(item){
    const id=item?.sourceId??item?.id;
    if(item?.mime!=='audio/flac'||typeof id!=='string'||!/^[a-f0-9]{32}$/.test(id)||
       !Number.isSafeInteger(item.size)||item.size<1||
       (item.sourceId!=null&&(!item.sha256||item.id!==id+':'+item.sha256)))throw changedRecording();
    if(item.sha256===''){
      if(typeof item.version!=='string'||!item.version)throw changedRecording();
    }else validate({...item,id});
    return {...item,id};
  }
  function matches(row,item){
    if(row.id!==item.id||row.sourceId!==item.sourceId||row.size!==item.size)return false;
    if(item.sha256&&row.sha256)return item.sha256===row.sha256;
    return !!row.version&&row.version===item.version;
  }
  function forget(job){
    recent.delete(job);
    job.pending?.controller.abort();
    job.blocks.clear();
    job.offset=0;
    job.sha=null;
  }
  function select(item){
    let job=Array.from(recent).find(j=>matches(j.item,item));
    if(!job)job={item,closed:session.signal,blocks:new Map(),offset:0,consumed:0};
    recent.delete(job);
    // Keep a recent selection for skips. Repeated changes of successor
    // must not dislodge the recording currently being read.
    if(recent.size>=3){
      const idle=Array.from(recent).filter(j=>!j.pending&&j!==current&&j!==hint?.job);
      forget(idle.find(j=>!j.consumed)||idle[0]||recent.values().next().value);
    }
    recent.add(job);
    return job;
  }

  async function prepare(job,signal,savedOnly=false){
    const {item,closed}=job;
    let copy;
    try{copy=await savedCopy(item);}
    catch(error){if(item.sourceId)throw error;} // Streaming works without IDB.
    check(signal);
    if(!copy&&savedOnly)return;
    if(item.sourceId&&!copy)throw Error('Offline copy unavailable.');
    let row=item;
    if(!copy&&!item.sha256){
      row={...await resolve({...item},signal)};
      check(signal);
      if(row.id!==item.id||row.version!==item.version||
         row.size!==item.size||row.mime!==item.mime)throw changedRecording();
      validate(row);
      // A rescan can pin an identical digest under a different version.
      copy=await savedCopy(row).catch(()=>null);
      check(signal);
    }
    const pinned=row.sha256||copy?.sha256;
    if(copy){
      if(copy.sourceId!==item.id||copy.id!==item.id+':'+pinned||copy.sha256!==pinned||
         copy.size!==item.size||copy.mime!==item.mime)throw changedRecording();
      validate({...copy,id:item.id});
      const local=await originalReader(copy,signal,closed);
      check(signal);
      job.local=local;
      job.copy=copy;
    }
    job.item={...item,sha256:pinned};
    job.ready=true;
  }
  async function open(job,item,signal){
    check(job.closed);
    check(signal);
    if(!job.ready)await share(job,signal,s=>prepare(job,s));
    check(job.closed);
    check(signal);
    if(item.sha256&&job.item.sha256!==item.sha256)throw changedRecording();
  }

  // One preload budget plus a rolling 2 MiB window for each other
  // recording. A full-size preload must retain its first block for Next.
  function retain(job,start,data){
    job.blocks.set(start,new Uint8Array(data));
    const drop=j=>j.blocks.delete(j.blocks.keys().next().value);
    if(job.item.size>PRELOAD&&job.blocks.size>RANGE/CHUNK)drop(job);
    let count=0;
    for(const j of recent)count+=j.blocks.size;
    if(count>(PRELOAD+2*RANGE)/CHUNK){
      const candidates=Array.from(recent).filter(j=>j!==hint?.job&&j.blocks.size>RANGE/CHUNK);
      drop(candidates.find(j=>j!==current)||current);
    }
  }
  async function append(job,signal){
    const {item,offset}=job,end=offset+Math.min(CHUNK,item.size-offset);
    const part=saving.get(copyKey(item));
    let data;
    if(part?.start===offset&&part.end===end&&part.size===item.size&&part.mime===item.mime){
      try{data=await part.work;}catch{check(signal);}
    }
    data??=await fetchBlock(item,offset,end,signal);
    check(signal);
    // Deliver checked ranges immediately. Withhold the last block until the
    // running SHA-256 of the entire original recording matches the pin.
    if(!offset)job.sha=new Sha256();
    const final=end===item.size,digest=job.sha.update(data,final);
    if(final&&digest!==item.sha256){
      // Never let a later successful retry validate bytes already handed
      // to a reader from a corrupt pass. A new read can open a fresh job.
      recent.delete(job);
      job.blocks.clear();
      job.error=Error('File changed. Download cancelled.');
      throw job.error;
    }
    retain(job,offset,data);
    job.offset=end;
  }
  async function block(job,at,signal){
    for(;;){
      check(job.closed);
      check(signal);
      if(job.error)throw job.error;
      const data=job.blocks.get(at);
      if(data)return data;
      // An evicted prefix needs a new verification pass on rewind.
      if(!job.pending&&at<job.offset){
        job.blocks.clear();
        job.offset=0;
      }
      await share(job,signal,s=>append(job,s));
    }
  }
  async function read(item,signal){
    check(signal);
    item=source(item);
    let job=select(item);
    if(!item.sourceId&&!job.local&&(job.ready||job.pending)){
      // A save can publish while another reader is resolving or streaming.
      // Probe just the local copy before joining that work. Preserve any
      // known pin and leave the old reader and its verification untouched.
      const fresh={item:item.sha256?item:job.item,closed:job.closed};
      await share(fresh,signal,s=>prepare(fresh,s,true));
      if(fresh.local)job=fresh;
    }
    await open(job,item,signal);
    if(job.local){
      // A preload may have outlived a deletion or replacement in another
      // window. Check the catalog again at promotion, even for legacy Blobs.
      recent.delete(job);
      const copy=await savedCopy(job.item);
      check(job.closed);
      check(signal);
      if(!copy||copy.copyToken!==job.copy.copyToken||copy.sha256!==job.copy.sha256||
          copy.sourceId!==job.copy.sourceId||copy.size!==job.copy.size)
        throw Error('Offline copy unavailable.');
      // An admitted reader keeps its own verified snapshot.
      return job.local;
    }
    return async(start,end,signal)=>{
      check(job.closed);
      check(signal);
      checkRange(start,end,item.size);
      if(job.error)throw job.error;
      if(!recent.has(job)){
        job=select(job.item);
        await open(job,item,signal);
      }
      if(job.local)return job.local(start,end,signal);
      if(!current||!hint||!matches(hint.item,job.item))current=job;
      const out=new Uint8Array(end-start);
      for(let pos=start;pos<end;){
        const at=pos-pos%CHUNK;
        const data=await block(job,at,signal);
        check(job.closed);
        check(signal);
        const next=Math.min(end,at+data.length);
        out.set(data.subarray(pos-at,next-at),pos-start);
        job.consumed=next;
        if(hint?.waiting&&job===current)fill(hint);
        pos=next;
      }
      return out;
    };
  }
  async function preload(request){
    const {job,item,controller:{signal}}=request;
    await open(job,item,signal);
    if(job.local)return;
    const limit=item.size>PRELOAD?RANGE:item.size;
    while(job.offset<limit){
      // Do not evict the unplayed part of a previously warmed recording.
      // As the reader consumes it, more of the successor can fit.
      const unread=current&&current!==job?current.offset-current.consumed:0;
      if(job.offset>=Math.max(RANGE,PRELOAD-unread)){
        request.waiting=true;
        return;
      }
      await block(job,job.offset,signal);
    }
  }
  function fill(request){
    request.waiting=false;
    preload(request).catch(()=>{
      if(hint===request)hint=null;
    });
  }
  function warm(item){
    if(item){
      try{item=source(item);}catch{item=null;}
      if(item&&hint&&matches(hint.job?.item??hint.item,item))return;
    }
    if(hint){
      clearTimeout(hint.timer);
      hint.controller.abort();
      hint=null;
    }
    if(!item)return;
    const request=hint={item,controller:new AbortController()};
    request.timer=setTimeout(()=>{
      request.job=select(item);
      fill(request);
    },100);
  }
  function clear(){
    warm(null);
    session.abort();
    current=null;
    for(const job of recent)forget(job);
    session=new AbortController();
  }
  return {read,warm,clear};
}

function mutate(item,stores,apply){
  return change(['catalog','audio',...stores],null,(store,then)=>{
    then(store('catalog').get(item.id),stored=>{
      if(!stored||stored.copyToken!==item.copyToken||
          (stored.editRevision??0)!==(item.editRevision??0))throw conflict();
      apply(stored,store,then);
    });
  });
}
export function remove(item){
  return mutate(item,['covers','chunks'],(stored,store,then)=>{
    const catalog=store('catalog');
    catalog.delete(stored.id);
    store('audio').delete(stored.id);
    store('chunks').delete(blocks(stored.id));
    if(stored.cover)then(catalog.index('cover').count(stored.cover),count=>{
      if(!count)store('covers').delete(stored.cover);
    });
  });
}

// Change only TITLE in an existing native FLAC comment block. Preserve all
// other fields as bytes, including unknown and repeated values and pictures.
export function titleBlob(input,title) {
  const bytes=new Uint8Array(input), view=new DataView(input);
  const u32=n=>{const b=new Uint8Array(4);new DataView(b.buffer).setUint32(0,n,true);return b;};
  if(view.getUint32(0)!==0x664c6143) throw Error('Unknown FLAC container');
  for(let p=4;p+4<bytes.length;) {
    const block=view.getUint32(p),end=p+4+(block & 0xffffff);
    if(end>bytes.length) throw Error('Invalid block');
    if(((block>>>24)&127)===4) {
      let cur=p+4;
      function take() {
        const pos=cur;
        cur+=4+view.getUint32(cur,true);
        if(cur>end) throw Error('Invalid tag size');
        return bytes.subarray(pos,cur);
      }
      const vendor=take(),count=view.getUint32(cur,true), kept=[];
      cur+=4;
      if(count>8192) throw Error('Too many tags');
      for(let i=0;i<count;i++) {
        const field=take();
        if(new TextDecoder().decode(field.subarray(4,10)).toUpperCase()!=='TITLE=') kept.push(field);
      }
      if(cur!==end) throw Error('Unrecognized tag layout');
      const tag=new TextEncoder().encode('TITLE='+title);
      const comments=new Blob([vendor,u32(kept.length+1),...kept,u32(tag.length),tag]);
      if(comments.size>0xffffff) throw Error('Tag too large');
      const header=new Uint8Array([bytes[p],comments.size>>16,comments.size>>8,comments.size]);
      return new Blob([bytes.subarray(0,p),header,comments,bytes.subarray(end)],{type:'audio/flac'});
    }
    if(bytes[p]&128) break;
    p=end;
  }
  throw Error('No editable FLAC comment block');
}

// Save just the replacement Vorbis block. Repeat edits use offsets in the
// original recording. Pictures and audio frames never enter a tag buffer.
async function titlePatch(id,title){
  async function slice(first,end){
    const blob=await audioSlice(id,first,end,true);
    if(blob?.size!==end-first)throw Error('Incomplete offline copy.');
    return blob;
  }
  const magic=await slice(0,4);
  if(await magic.text()!=='fLaC')throw Error('Unknown FLAC container');
  let start=4;
  for(let n=0;n<4096;n++){
    const header=new DataView(await (await slice(start,start+4)).arrayBuffer()).getUint32(0);
    const end=start+4+(header&0xffffff);
    if((header>>>24&127)===4){
      const block=new Blob([magic,await slice(start,end)]);
      const changed=titleBlob(await block.arrayBuffer(),title);
      return {start,end,bytes:await changed.slice(4).arrayBuffer()};
    }
    if(header>>>31)break;
    start=end;
  }
  throw Error('No editable FLAC comment block');
}
export async function rename(item,title){
  title=title.trim();
  if(!title||title.length>256)throw Error('Enter a title of 1–256 characters.');
  const patch=item.mime==='audio/flac'?await titlePatch(item.id,title):null;
  let updated;
  await mutate(item,[],(stored,store,then)=>{
    if(patch)then(store('audio').get(item.id),entry=>{
      // A legacy single Blob also needs an immutable original for range reads.
      const value=entry instanceof Blob?
        {original:entry,mime:item.mime,edit:patch}:{...entry,edit:patch};
      store('audio').put(value,item.id);
    });
    updated={...stored,title,tags:{...stored.tags,title:[title]},
      editRevision:(stored.editRevision??0)+1};
    store('catalog').put(updated);
  });
  return updated;
}

// One foreground transfer per window. Each track commits independently, so
// re-running an interrupted selection skips completed (including edited) copies.
export function offlineControls({button,el,panel,notify,selected,offline,detail,busy,refresh}){
  const get=id=>document.getElementById(id);
  let active,revision=0;
  const removeCopy=button('Remove copy',()=>{
    const item=selected();
    if(!offline()||!item||active)return;
    const body=panel('Remove offline copy?');
    const note=el('p','Remove “'+item.title+'” and its device edits? The source will stay unchanged.');
    const confirm=button('Remove from device',async()=>{
      confirm.disabled=true;
      try{
        await remove(item);
        if(body.contains(confirm))get('panel').close();
        await refresh(item);
        notify('Removed from this device');
      }catch(e){note.textContent=e.message;confirm.disabled=false;}
    });
    confirm.id='confirmRemove';
    body.append(note,confirm,button('Keep copy',()=>get('panel').close()));
  });
  removeCopy.id='removeOffline';
  get('download').after(removeCopy);

  // Keep cancellation reachable even when navigation hides the album.
  const row=el('div',null,'actions'),status=el('span'),cancel=button('Cancel download',()=>{
    active?.abort();
    cancel.disabled=true;
  });
  status.setAttribute('role','status');
  cancel.id='cancelDownload';
  row.append(status,cancel);
  row.hidden=true;
  const unfinished=button('',()=>void manage());
  unfinished.id='incompleteDownloads';
  unfinished.hidden=true;
  get('featured').before(row,unfinished);

  function update(){
    removeCopy.hidden=!offline();
    removeCopy.disabled=!!active;
  }
  async function list(){
    const tick=++revision;
    const entries=await pendingItems().catch(()=>[]);
    if(tick===revision){
      unfinished.textContent='Incomplete downloads ('+entries.length+')';
      unfinished.hidden=!!active||!entries.length;
    }
    return entries;
  }
  async function manage(){
    const body=panel('Incomplete downloads');
    const box=el('div');
    body.append(box);
    const entries=await list();
    if(!box.isConnected)return;
    if(!entries.length)box.append(el('p','No incomplete downloads.'));
    for(const job of entries){
      const [id,sha256]=job.id.split(':');
      const note=el('p',job.title+' · '+Math.floor(100*job.offset/job.size)+'% received');
      box.append(note,button('Resume',()=>{
        get('panel').close();
        void batch([{id,sha256}]);
      }),button('Discard',async()=>{
        try{
          await discard(job);
          if(box.isConnected)void manage();
          else void list();
        }catch(e){note.textContent=e.message;}
      }));
    }
  }
  async function batch(items,playlist=null){
    if(active)return notify('A download is already running.');
    if(!items.length)return;
    const unique=new Map(items.map(t=>[typeof t==='string'?t:t.id,t]));
    const keys=new Map();
    const job=active=new AbortController();
    let done=0,added=0,message;
    const progress=text=>{
      status.textContent=text;
      busy(true,text);
    };
    update();
    ++revision;
    unfinished.hidden=true;
    cancel.disabled=false;
    row.hidden=false;
    try{
      for(const item of unique.values()){
        check(job.signal);
        const label='Download '+(done+1)+' of '+unique.size;
        progress(label+' · Preparing…');
        const record=await detail(item,job.signal);
        check(job.signal);
        try{
          await save(record,percent=>{
            progress(label+' · '+(percent===99?'Verifying…':percent+'%'));
          },job.signal);
          added++;
        }catch(e){
          if(e.name!=='ConstraintError'||e.message!=='Already saved')throw e;
        }
        keys.set(record.id,copyKey(record));
        done++;
      }
      if(playlist){
        check(job.signal);
        const {list,expected,current}=playlist;
        if(!await current())throw Error('Playlist changed. Reopen Playlists before saving again.');
        const copy={id:listKey(list),token:crypto.randomUUID(),name:list.name,rev:list.rev,
          tracks:items.map(id=>keys.get(id))};
        await playlistRows(copy,expected,job.signal,true);
      }
      message=done===1?(added?'Saved and verified on this device':'Already saved on this device'):
        done+' tracks offline · '+added+' newly saved';
      if(playlist)message+=' · Playlist saved offline';
    }catch(e){
      message=job.signal.aborted?'Download cancelled. Save again to resume.':
        e.name==='QuotaExceededError'?'Device storage is full. Free space and retry.':
        e.message||'Could not save this copy.';
      if(done)message=done+' track'+(done===1?'':'s')+' offline. '+message;
      if(playlist)message='Playlist not saved. '+message;
    }finally{
      try{await refresh();}catch{message='Reopen Offline to check device storage.';}
      active=null;
      row.hidden=true;
      busy(false);
      update();
      void list();
    }
    notify(message);
  }
  update();
  void list();
  return {batch,update,refreshPending:list};
}
