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
  const req=indexedDB.open('mpx-copies',2);
  req.onupgradeneeded=event=>{
    const conn=req.result;
    if(!event.oldVersion){
      conn.createObjectStore('catalog',{keyPath:'id'});
      conn.createObjectStore('audio');
      conn.createObjectStore('covers');
    }
    req.transaction.objectStore('catalog').createIndex('cover','cover');
    conn.createObjectStore('pending',{keyPath:'id'});
    conn.createObjectStore('chunks');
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
async function change(names,signal,work){
  const conn=await db;
  check(signal);
  return new Promise((resolve,reject)=>{
    const tx=conn.transaction(names,'readwrite');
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
// A fresh token takes over the exact source+digest checkpoint. A superseded
// fetch cannot append, discard or publish under the new owner's token.
function claim(job,signal,freshOnly){
  return change(['pending','catalog'],signal,(store,then)=>{
    then(store('catalog').getKey(job.id),saved=>{
      if(saved!==undefined)throw new DOMException('Already saved','ConstraintError');
      const pending=store('pending');
      then(pending.get(job.id),prior=>{
        if(prior){
          // Queue playback must never take over somebody else's checkpoint,
          // including a paused or in-flight explicit save in another window.
          if(freshOnly)throw Error('Download already started. Finish or resume it in Offline.');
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
function owned(job,extra,signal,fn,abandoning=false){
  return change(['pending',...extra],signal,(store,then)=>{
    then(store('pending').get(job.id),current=>{
      if(!current||current.token!==job.token){
        // Nothing left to abandon, or another client now owns the checkpoint.
        if(abandoning)return;
        throw conflict();
      }
      if(!abandoning&&current.offset!==job.offset)throw conflict();
      fn(store);
    });
  });
}
function discardCheckpoint(job,abandoning){
  return owned(job,['chunks'],null,store=>{
    store('pending').delete(job.id);
    store('chunks').delete(blocks(job.id));
  },abandoning);
}
export function discard(job){
  return discardCheckpoint(job,false);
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
const saving=new Map();
export async function save(item,progress=()=>{},signal){
  item={...item};
  validate(item);
  check(signal);
  const key=copyKey(item),work=download(item,progress,signal,false);
  saving.set(key,work);
  try{await work;}
  finally{if(saving.get(key)===work)saving.delete(key);}
}
const warnCleanup=()=>console.warn('Could not discard an incomplete download. Check Offline.');
async function download(item,progress,signal,queued,cleanupFailed){
  const blobs=await supportsBlobs();
  check(signal);
  const job={id:copyKey(item),size:item.size,mime:item.mime,title:item.title,
    token:crypto.randomUUID(),offset:0};
  // Queue cleanup on abort even if the claim just committed and its completion
  // event is still pending. A reselect can then claim without waiting on fetch.
  let cleanup,claimed=false;
  const abandon=()=>cleanup??=discardCheckpoint(job,true).catch(async()=>{
    try{await cleanupFailed();}catch{warnCleanup();}
  });
  if(queued)signal.addEventListener('abort',abandon,{once:true});
  try{
    await claim(job,signal,queued);
    claimed=true;
    await fill(item,progress,signal,blobs,job,queued);
  }catch(error){
    if(queued&&claimed)await abandon();
    throw error;
  }finally{
    if(queued)signal.removeEventListener('abort',abandon);
  }
}
async function fill(item,progress,signal,blobs,job,queued){
  const report=()=>progress(Math.floor(job.offset/job.size*99));
  check(signal);
  report();
  while(job.offset<job.size){
    check(signal);
    const end=job.offset+Math.min(CHUNK,job.size-job.offset);
    const data=await fetchBlock(item,job.offset,end,signal);
    await owned(job,['chunks'],signal,store=>{
      store('chunks').put(blobs?new Blob([data]):data,[job.id,job.offset]);
      store('pending').put({...job,offset:end});
    });
    job.offset=end;
    report();
  }
  if(!await verify(job,signal)){
    if(!queued)await discard(job);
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
    if(!Number.isSafeInteger(start)||!Number.isSafeInteger(end)||start<0||end<start||end>size)
      throw new RangeError('Invalid recording range.');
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

// One instance per playback session. An urgent request promotes a matching
// warm job. Each caller can abandon its own wait without cancelling its peers.
export function queueDownloads(resolve,progress=()=>{},cleanupFailed=warnCleanup){
  const session=new AbortController(),jobs=new Map();
  let speculative;
  function key(item){
    if(item?.mime!=='audio/flac'||!Number.isSafeInteger(item.size)||item.size<1||
       typeof item.id!=='string'||!/^[a-f0-9]{32}$/.test(item.id)||
       !(item.sha256===''?typeof item.version==='string'&&item.version:
         typeof item.sha256==='string'&&/^[a-f0-9]{64}$/.test(item.sha256)))throw changedRecording();
    return JSON.stringify([item.id,item.version||item.sha256,item.size]);
  }
  async function prepare(job){
    const {item,controller}=job,{signal}=controller;
    const report=(percent,published=false)=>{
      if(!signal.aborted&&(job.waiters.size||published))
        progress(job.requested??item,percent,published);
    };
    // Let synchronous changes of selection settle before opening a transaction.
    await Promise.resolve();
    check(signal);
    let copy=await savedCopy(item),pinned=item.sha256||copy?.sha256;
    const missing=!copy;
    check(signal);
    if(!copy){
      const known=item.sha256&&(item.tags||saving.has(copyKey(item)));
      const row=known?item:await resolve(item,signal);
      check(signal);
      if(!row||row.id!==item.id||row.size!==item.size||row.mime!==item.mime||
         (item.sha256?row.sha256!==item.sha256:row.version!==item.version))throw changedRecording();
      validate(row);
      // A rescan can change the version without changing the bytes. After
      // resolving that version the exact digest can reuse an older copy.
      pinned=row.sha256;
      const id=copyKey(row);
      copy=await read('catalog',id);
      check(signal);
      if(!copy){
        // Explicit downloads own their cancellation and keep their checkpoints.
        // If one wins a race with our claim, join it or use its published copy.
        try{
          await (saving.get(id)??download(row,p=>{if(p<100)report(p);},signal,true,cleanupFailed));
        }catch(error){
          check(signal);
          const other=saving.get(id);
          if(other)await other;
          else if(!await read('catalog',id))throw error;
        }
        check(signal);
        copy=await read('catalog',id);
      }
    }
    check(signal);
    if(!copy||copy.sourceId!==item.id||copy.id!==item.id+':'+pinned||
       copy.sha256!==pinned||copy.size!==item.size||copy.mime!==item.mime)throw changedRecording();
    validate({...copy,id:copy.sourceId});
    const reader=await originalReader(copy,signal,session.signal);
    check(signal);
    report(100,missing);
    return {reader,pinned};
  }
  function finish(job,error,result){
    clearTimeout(job.timer);
    if(speculative===job)speculative=null;
    if(jobs.get(job.key)===job)jobs.delete(job.key);
    for(const done of job.waiters)done(error,result);
  }
  function stop(job){
    job.controller.abort();
    finish(job,new DOMException('Download cancelled','AbortError'));
  }
  function start(job){
    clearTimeout(job.timer);
    if(job.work)return;
    job.work=prepare(job).then(result=>finish(job,null,result),error=>finish(job,error||changedRecording()));
  }
  function request(item,warm){
    const id=key(item);
    if(speculative&&speculative.key!==id)stop(speculative);
    let job=jobs.get(id);
    if(!job){
      job={key:id,item:{...item},controller:new AbortController(),waiters:new Set()};
      jobs.set(id,job);
      if(warm){
        speculative=job;
        job.timer=setTimeout(()=>start(job),150);
      }
    }
    if(!warm){
      job.requested=item;
      if(speculative===job)speculative=null;
    }
    return job;
  }
  async function get(item,signal){
    check(session.signal);
    check(signal);
    const job=request(item,false);
    return new Promise((accept,reject)=>{
      const done=(error,result)=>{
        job.waiters.delete(done);
        signal?.removeEventListener('abort',abort);
        if(error)reject(error);
        else if(item.sha256&&item.sha256!==result.pinned)reject(changedRecording());
        else accept(result.reader);
      };
      const abort=()=>{
        done(new DOMException('Download cancelled','AbortError'));
        if(!job.waiters.size)stop(job);
      };
      job.waiters.add(done);
      signal?.addEventListener('abort',abort,{once:true});
      start(job);
    });
  }
  function warm(item){
    if(session.signal.aborted)return;
    if(!item){if(speculative)stop(speculative);return;}
    request(item,true);
  }
  function close(){
    session.abort();
    for(const job of jobs.values())stop(job);
  }
  return {get,warm,close};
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
  await mutate(item,[],(stored,store,then)=>{
    if(patch)then(store('audio').get(item.id),entry=>{
      // A legacy single Blob also needs an immutable original for range reads.
      const value=entry instanceof Blob?
        {original:entry,mime:item.mime,edit:patch}:{...entry,edit:patch};
      store('audio').put(value,item.id);
    });
    store('catalog').put({...stored,title,tags:{...stored.tags,title:[title]},
      editRevision:(stored.editRevision??0)+1});
  });
}

// One foreground transfer per window. Each track commits independently, so
// re-running an interrupted selection skips completed (including edited) copies.
export function offlineControls({button,el,panel,notify,selected,offline,album,detail,busy,refresh}){
  const get=id=>document.getElementById(id);
  let active,revision=0;
  const saveAlbum=button('Save album',()=>{
    const tracks=album();
    if(!tracks)return notify('Finish loading the collection before saving an album.');
    void batch(tracks);
  });
  saveAlbum.id='saveAlbum';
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
  get('download').after(saveAlbum,removeCopy);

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
    saveAlbum.hidden=offline();
    removeCopy.hidden=!offline();
    saveAlbum.disabled=removeCopy.disabled=!!active;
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
  async function batch(items){
    if(active)return notify('A download is already running.');
    if(!items.length)return;
    const unique=new Map(items.map(t=>[typeof t==='string'?t:t.id,t]));
    const job=active=new AbortController();
    let done=0,added=0,message;
    busy(true);
    update();
    ++revision;
    unfinished.hidden=true;
    cancel.disabled=false;
    row.hidden=false;
    try{
      for(const item of unique.values()){
        check(job.signal);
        const label='Download '+(done+1)+' of '+unique.size;
        status.textContent=label+' · Preparing…';
        const record=await detail(item,job.signal);
        check(job.signal);
        try{
          await save(record,percent=>{
            status.textContent=label+' · '+(percent===99?'Verifying…':percent+'%');
          },job.signal);
          added++;
        }catch(e){
          if(e.name!=='ConstraintError'||e.message!=='Already saved')throw e;
        }
        done++;
      }
      message=done===1?(added?'Saved and verified on this device':'Already saved on this device'):
        done+' tracks offline · '+added+' newly saved';
    }catch(e){
      message=job.signal.aborted?'Download cancelled. Save again to resume.':
        e.name==='QuotaExceededError'?'Device storage is full. Free space and retry.':
        e.message||'Could not save this copy.';
      if(done)message=done+' tracks offline. '+message;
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
