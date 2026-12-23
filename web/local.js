// Device-only storage. A copy is published by one transaction after verification.
const db = new Promise((resolve,reject)=>{
  const req = indexedDB.open('mpx-copies',1);
  req.onupgradeneeded=()=>{
    req.result.createObjectStore('catalog',{keyPath:'id'});
    req.result.createObjectStore('audio');
    req.result.createObjectStore('covers');
  };
  req.onsuccess=()=>resolve(req.result);
  req.onerror=()=>reject(req.error);
});
async function read(store,id) {
  const tx=(await db).transaction(store);
  const req=id===undefined?tx.objectStore(store).getAll():tx.objectStore(store).get(id);
  return new Promise((resolve,reject)=>{
    req.onsuccess=()=>resolve(req.result);
    req.onerror=()=>reject(req.error);
  });
}
export const savedItems=()=>read('catalog');
export const localAudio=id=>read('audio',id);
export const localCover=hash=>read('covers',hash);
export const audioUrl=item=>'/audio/'+item.id+'/'+item.sha256+'/'+item.size;
async function sha256(blob) {
  const digest=await crypto.subtle.digest('SHA-256',await blob.arrayBuffer());
  return Array.from(new Uint8Array(digest),n=>n.toString(16).padStart(2,'0')).join('');
}
export async function save(item,progress) {
  const chunks=[];
  for(let start=0;start<item.size;) {
    const end=Math.min(start+524287,item.size-1);
    const res=await fetch(audioUrl(item),{headers:{Range:'bytes='+start+'-'+end}});
    if(res.status!==206) throw Error('Source unavailable. Try again when connected.');
    const data=await res.arrayBuffer();
    if(data.byteLength!==end-start+1) throw Error('Incomplete download');
    chunks.push(data);
    start+=data.byteLength;
    progress(Math.floor(start/item.size*100));
  }
  const audio=new Blob(chunks,{type:item.mime});
  if(await sha256(audio)!==item.sha256) throw Error('File changed. Download cancelled.');
  let cover;
  if(item.cover) {
    const res=await fetch('/art/'+item.cover);
    if(!res.ok) throw Error('Artwork unavailable. Try again.');
    cover=await res.blob();
    if(await sha256(cover)!==item.cover) throw Error('Artwork changed. Download cancelled.');
  }
  const tx=(await db).transaction(['audio','covers','catalog'],'readwrite');
  // A replaced file at the same path is a new version. Retain every prior device edit.
  const id=item.id+':'+item.sha256;
  tx.objectStore('audio').add(audio,id);
  if(cover) tx.objectStore('covers').put(cover,item.cover);
  tx.objectStore('catalog').add({...item,sourceId:item.id,id,originalTitle:item.title,editRevision:0});
  await complete(tx);
}
function complete(tx) {
  return new Promise((resolve,reject)=>{
    tx.oncomplete=resolve;
    tx.onabort=()=>reject(tx.error);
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
export async function rename(item,title) {
  title=title.trim();
  if(!title||title.length>256) throw Error('Enter a title of 1–256 characters.');
  const copy=await localAudio(item.id);
  if(!copy) throw Error('Save a copy on this device first.');
  const edited=item.mime==='audio/flac'?titleBlob(await copy.arrayBuffer(),title):copy;
  // Blob conversion is async. Compare the editor snapshot only after acquiring
  // the write transaction, so another tab cannot commit between check and put.
  const tx=(await db).transaction(['audio','catalog'],'readwrite');
  const catalog=tx.objectStore('catalog'), request=catalog.get(item.id);
  let conflict=false;
  request.onsuccess=()=>{
    const stored=request.result;
    // Copies saved before revision tracking start at zero.
    if(!stored||(stored.editRevision??0)!==(item.editRevision??0)){
      conflict=true;
      return;
    }
    tx.objectStore('audio').put(edited,item.id);
    catalog.put({...stored,title,tags:{...stored.tags,title:[title]},editRevision:(stored.editRevision??0)+1});
  };
  await complete(tx);
  if(conflict)throw Error('This copy changed in another window. Reopen Saved to review the latest title.');
}
