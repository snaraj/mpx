// Both paths use sample counts, with STREAMINFO and frame checks at decode.
// Only the preloaded selection reserves PCM for the entire program.
const MiB=1024*1024, maxTracks=16;
const incompatible='Choose matching 16- or 24-bit mono or stereo FLAC tracks with a known length.';
const tooLarge='Choose a shorter range. This selection exceeds the gapless memory limit.';
const damaged='Invalid or unsupported FLAC. Try ordinary playback.';
const unavailable='Recording unavailable or changed. Refresh the collection and try again.';
class Failure extends Error {}
function check(ok,message=damaged){
  if(!ok)throw new Failure(message);
}
export function plan(tracks){
  check(tracks.length>=2&&tracks.length<=maxTracks,'Choose 2 to 16 consecutive tracks.');
  return makeLayout(tracks,true);
}
export function queuePlan(tracks){
  check(tracks.length>=1&&tracks.length<=1000,'Choose 1 to 1000 tracks.');
  return makeLayout(tracks,false);
}
function makeLayout(tracks,preload){
  const {sample_rate:rate,channels,bits}=tracks[0].audio||{};
  check(Number.isInteger(rate)&&rate>=8000&&rate<=192000&&
    [1,2].includes(channels)&&[16,24].includes(bits),incompatible);
  let frames=0,bytes=0;
  const entries=tracks.map(item=>{
    const a=item.audio;
    check(item.mime==='audio/flac'&&a?.sample_rate===rate&&a.channels===channels&&
      a.bits===bits&&Number.isFinite(a.duration)&&a.duration>0,incompatible);
    const count=Math.round(a.duration*rate);
    check(Number.isSafeInteger(count)&&count>0&&Number.isSafeInteger(item.size)&&item.size>42,incompatible);
    const first=frames;
    frames+=count;
    if(preload){
      bytes+=item.size;
      check(frames*channels*4<=192*MiB&&item.size<=64*MiB&&bytes<=128*MiB,tooLarge);
    }else check(count<2**36,incompatible); // STREAMINFO total samples
    return {item,first,count};
  });
  return {rate,channels,bits,frames,entries};
}

// As in the native decoder, consume just the current subframe. In particular,
// don't give decodeAudioData an unchecked compressed stream to expand.
const crcTable=Uint16Array.from({length:256},(_,i)=>{
  let n=i<<8;
  for(let j=0;j<8;j++)n=(n<<1)^((n&32768)?0x8005:0);
  return n;
});
const fixed=[[],[1],[2,-1],[3,-3,1],[4,-6,4,-1]];
const rates=[0,88200,176400,192000,8000,16000,22050,24000,32000,44100,48000,96000];
class Incomplete extends Failure {}
class Frame {
  constructor(data,start){
    this.data=data;
    this.bit=start*8;
    this.limit=Math.min(data.length,start+MiB)*8;
  }
  read(n){
    if(n===0)return 0;
    if(n>25)return this.read(n-16)*65536+this.read(16);
    const p=this.bit>>>3,shift=this.bit&7,b=this.data;
    this.bit+=n;
    if(this.bit>this.limit)throw new Incomplete(damaged);
    const word=(b[p]<<24)|(b[p+1]<<16)|(b[p+2]<<8)|b[p+3];
    return (word<<shift)>>>(32-n);
  }
  signed(n){
    if(!n)return 0;
    const shift=32-n;
    return (this.read(n)<<shift)>>shift;
  }
  unary(){
    const start=this.bit;
    for(;;){
      if(this.bit>=this.limit)throw new Incomplete(damaged);
      const shift=this.bit&7,byte=(this.data[this.bit>>>3]<<shift)&255;
      if(byte){
        this.bit+=Math.clz32(byte)-24+1;
        return this.bit-start-1;
      }
      this.bit+=8-shift;
    }
  }
  number(variable){
    const head=this.read(8);
    if(head<128)return head;
    const n=Math.clz32((~head&255)<<24);
    check(n>=2&&n<=(variable?7:6));
    let value=head&(127>>n);
    for(let i=1;i<n;i++){
      check(this.read(2)===2);
      value=value*64+this.read(6);
    }
    check(value>=2**[0,0,7,11,16,21,26,31][n]);
    return value;
  }
  plane(samples,length,depth){
    check(this.read(1)===0);
    const kind=this.read(6),wasted=this.read(1)?1+this.unary():0;
    check(wasted<depth);
    const width=depth-wasted;
    if(kind===0)samples.fill(this.signed(width),0,length);
    else if(kind===1){
      for(let i=0;i<length;i++)samples[i]=this.signed(width);
    }else{
      check((kind>=8&&kind<=12)||kind>=32);
      const order=kind>=32?kind-31:kind-8;
      check(order<length);
      for(let i=0;i<order;i++)samples[i]=this.signed(width);
      let coeff=fixed[order],shift=0;
      if(kind>=32){
        const precision=this.read(4)+1;
        shift=this.signed(5);
        check(precision<=15&&shift>=0);
        coeff=Array.from({length:order},()=>this.signed(precision));
      }
      const method=this.read(2),parts=1<<this.read(4),span=length/parts;
      check(method<=1&&Number.isInteger(span)&&span>order);
      const param=4+method,divisor=2**shift,bound=2**(width-1);
      let pos=order;
      for(let part=1;part<=parts;part++){
        const k=this.read(param),escape=k===(1<<param)-1;
        const raw=escape?this.read(5):0,multiplier=2**k;
        for(;pos<part*span;pos++){
          let residual;
          if(escape)residual=this.signed(raw);
          else{
            const folded=this.unary()*multiplier+this.read(k);
            if(folded>=0xffffffff)throw new Failure(damaged);
            residual=(folded>>>1)^-(folded&1);
          }
          // 32 products of signed 25- and 15-bit integers are exact in JS.
          let sum=0;
          for(let j=0;j<order;j++)sum+=coeff[j]*samples[pos-1-j];
          const value=Math.floor(sum/divisor)+residual;
          if(value < -bound||value>=bound)throw new Failure(damaged);
          samples[pos]=value;
        }
      }
    }
    if(wasted)for(let i=0;i<length;i++)samples[i]<<=wasted;
  }
}

// Yield between frame groups without relying on background timer frequency.
function yieldTask(){
  return new Promise(resolve=>{
    const {port1,port2}=new MessageChannel();
    port1.onmessage=()=>{port1.close();port2.close();resolve();};
    port2.postMessage(null);
  });
}
// A frame may straddle any range boundary. Advance the cursor only after
// validating both CRCs, the channel reconstruction and the exact sample span.
function decodeFrame(data,p,info,cursor,planes){
  const {rate,channels,bits,min,max,minSize,maxSize,total}=info;
  const {count,frames,at}=cursor;
  let {strategy,first}=cursor;
  const bound=2**(bits-1);
  const frame=new Frame(data,p);
  check(frame.read(15)===0x7ffc);
  const variable=frame.read(1),block=frame.read(4),freq=frame.read(4);
  const assign=frame.read(4),depth=frame.read(3);
  check(frame.read(1)===0&&block&&freq!==15&&
    (assign===channels-1||(channels===2&&assign>=8&&assign<=10))&&
    [bits,8,12,0,16,20,24,32][depth]===bits);
  strategy??=variable;
  check(variable===strategy&&frame.number(variable)===(variable?count:frames));
  const length=block===1?192:block<=5?576<<(block-2):
    block===6?frame.read(8)+1:block===7?frame.read(16)+1:256<<(block-8);
  const hz=!freq?rate:freq<12?rates[freq]:freq===12?frame.read(8)*1000:frame.read(16)*(freq===14?10:1);
  first??=length;
  const end=count+length;
  check(hz===rate&&length<=max&&end<=total&&(variable||length<=first)&&
    (end===total||(length>=min&&(variable||length===first))));
  let crc=0;
  for(let i=p;i<frame.bit/8;i++){
    crc^=data[i];
    for(let b=0;b<8;b++)crc=((crc<<1)^((crc&128)?7:0))&255;
  }
  check(frame.read(8)===crc);
  frame.plane(planes[0],length,bits+(assign===9?1:0));
  if(channels===2)frame.plane(planes[1],length,bits+(assign===8||assign===10?1:0));
  check(frame.read((-frame.bit)&7)===0);
  const footer=frame.bit/8,size=footer+2-p;
  check(size>=minSize&&(!maxSize||size<=maxSize));
  crc=0;
  for(let i=p;i<footer;i++)crc=((crc<<8)&65535)^crcTable[(crc>>>8)^data[i]];
  check(frame.read(16)===crc);
  for(let i=0;i<length;i++){
    let a=planes[0][i],b=channels===2?planes[1][i]:0;
    if(assign===8)b=a-b;
    if(assign===9)a+=b;
    if(assign===10){a+=(b>>1)+(b&1);b=a-b;}
    if(a < -bound||a>=bound||b < -bound||b>=bound)throw new Failure(damaged);
    planes[0][i]=a;
    if(channels===2)planes[1][i]=b;
  }
  return {at:at+size,count:end,frames:frames+1,strategy,first};
}

// Entries refer to immutable recordings. Keep only validated cursors, never
// compressed or decoded audio. A changed header or audio start resets the index.
const seekIndexes=new WeakMap();
function seekIndex(entry,header,start,size){
  let index=seekIndexes.get(entry);
  if(!index||index.start!==start||index.size!==size||header.some((b,i)=>b!==index.header[i])){
    index={header,start,size,points:[]};
    seekIndexes.set(entry,index);
  }
  return index.points;
}
async function* decoded(layout,entry,read,offset,signal,whole){
  const {rate,channels,bits}=layout;
  const {size}=entry.item,total=entry.count;
  async function range(start,end){
    signal.throwIfAborted();
    check(start>=0&&start<end&&end<=size);
    const bytes=whole?whole.subarray(start,end):await read(start,end,signal);
    signal.throwIfAborted();
    check(bytes instanceof Uint8Array&&bytes.length===end-start,unavailable);
    return bytes;
  }
  // The caller can reuse its range buffer on the next read.
  const header=new Uint8Array(await range(0,42));
  const v=new DataView(header.buffer,header.byteOffset,header.length);
  check(v.getUint32(0)===0x664c6143&&(v.getUint32(4)&0x7fffffff)===34);
  const min=v.getUint16(8),max=v.getUint16(10);
  const minSize=v.getUint32(12)>>>8,maxSize=v.getUint32(15)>>>8;
  check(min>=16&&min<=max&&minSize<=MiB&&(!maxSize||minSize<=maxSize));
  const shape=v.getUint32(18);
  check((shape>>>12)===rate&&((shape>>>9)&7)+1===channels&&((shape>>>4)&31)+1===bits&&
    (shape&15)*2**32+v.getUint32(22)===total,unavailable);
  const info={rate,channels,bits,min,max,minSize,maxSize,total};
  // Skip metadata payloads (potentially many MiB of artwork) by length.
  let start=42,last=header[4]&128;
  for(let i=1;!last;i++){
    check(i<4096);
    const h=await range(start,start+4);
    check((h[0]&127)!==0&&(h[0]&127)!==127);
    last=h[0]&128;
    start+=4+h[1]*65536+h[2]*256+h[3];
    check(start<size);
  }
  const points=whole?null:seekIndex(entry,header,start,size);
  // About one checkpoint per second, capped at 2048 per visited entry.
  const stride=Math.max(rate,Math.ceil(total/2048));
  let cursor={at:start,count:0,frames:0};
  if(points){
    for(const point of points){
      if(point.count>offset)break;
      cursor=point;
    }
  }
  // File offsets stay full-precision numbers. Frame bit arithmetic is local
  // to the window (or to prepare's existing <=64 MiB input).
  const window=whole?null:new Uint8Array(MiB);
  const planes=Array.from({length:channels},()=>new Int32Array(max));
  let data=whole||window.subarray(0,0),p=whole?start:0,slice=performance.now();
  while(cursor.count<total){
    if(performance.now()-slice>=9){
      await yieldTask();
      slice=performance.now();
    }
    signal.throwIfAborted();
    if(whole)check(cursor.frames<65536);
    let next;
    // Keep the unconsumed suffix. Only a short bit read can request more
    // data. A malformed frame must fail at its original byte position.
    for(;;){
      const left=data.length-p,from=cursor.at+left;
      if(left){
        try{
          next=decodeFrame(data,p,info,cursor,planes);
          break;
        }catch(error){
          if(!(error instanceof Incomplete)||whole||from>=size||left>=MiB)throw error;
        }
      }
      check(!whole&&from<size);
      const bytes=await range(from,Math.min(size,from+256*1024,cursor.at+MiB));
      window.copyWithin(0,p,data.length);
      window.set(bytes,left);
      data=window.subarray(0,left+bytes.length);
      p=0;
    }
    check(next.at<=size&&(next.at===size)===(next.count===total));
    if(points&&cursor.count>=(points.at(-1)?.count??0)+stride)points.push(cursor);
    if(next.count>offset)yield {planes,start:cursor.count,end:next.count};
    p+=next.at-cursor.at;
    cursor=next;
  }
}

function copySamples(src,from,dst,to,n,bound){
  for(let c=0;c<src.length;c++){
    const input=src[c],output=dst[c];
    for(let i=0;i<n;i++)output[to+i]=input[from+i]/bound;
  }
}

// read(start,end,signal) returns the exact [start,end) bytes of entry.item.
// offset is a sample index within this entry. Each yielded block owns its
// buffers, so a consumer may keep or transfer them while decoding continues.
export async function* blocks(layout,entry,read,offset,signal){
  signal.throwIfAborted();
  check(Number.isSafeInteger(offset)&&offset>=0&&offset<=entry.count);
  if(offset===entry.count)return;
  const target=Math.round(layout.rate/2),bound=2**(layout.bits-1);
  let planes,frames=0;
  for await(const frame of decoded(layout,entry,read,offset,signal)){
    signal.throwIfAborted();
    while(offset<frame.end){
      if(!frames){
        const length=Math.min(target,entry.count-offset);
        planes=Array.from({length:layout.channels},()=>new Float32Array(length));
      }
      const n=Math.min(planes[0].length-frames,frame.end-offset);
      copySamples(frame.planes,offset-frame.start,planes,frames,n,bound);
      offset+=n;
      frames+=n;
      if(frames===planes[0].length){
        yield {planes,frames};
        signal.throwIfAborted();
        frames=0;
      }
    }
  }
  check(offset===entry.count);
}

// A single source eliminates both callback latency and per-source sample
// rounding at joins. The decoder only writes into a private, unscheduled buffer.
export async function prepare(context,tracks,read,signal){
  const layout=plan(tracks);
  check(context.sampleRate===layout.rate,'This browser cannot open the selected sample rate.');
  signal.throwIfAborted();
  const buffer=context.createBuffer(layout.channels,layout.frames,layout.rate);
  const out=Array.from({length:layout.channels},(_,c)=>buffer.getChannelData(c));
  for(const [index,entry] of layout.entries.entries()){
    const bytes=await read(entry.item,index,signal);
    signal.throwIfAborted();
    check(bytes instanceof Uint8Array&&bytes.length===entry.item.size,unavailable);
    for await(const frame of decoded(layout,entry,null,0,signal,bytes)){
      copySamples(frame.planes,0,out,entry.first+frame.start,frame.end-frame.start,2**(layout.bits-1));
    }
  }
  signal.throwIfAborted();
  return {...layout,buffer};
}

// The UI clock is derived from the audio clock, never the reverse. Replace
// sources only on a manual seek or resume. A stale ended event has no authority.
export function timeline(context,program,target,ended){
  const {rate,frames,entries,buffer}=program;
  let source=null,base=0,when=0,closed=false;
  function position(){
    const elapsed=source?Math.max(0,Math.round((context.currentTime-when)*rate)):0;
    return Math.min(frames-1,base+elapsed);
  }
  function location(){
    const frame=position();
    let index=0;
    while(index+1<entries.length&&entries[index+1].first<=frame)index++;
    const entry=entries[index];
    return {index,entry,offset:frame-entry.first};
  }
  function pause(){
    if(!source)return;
    base=position();
    const old=source;
    source=null;
    old.onended=null;
    old.disconnect();
    old.stop();
  }
  function play(at=context.currentTime+0.025){
    if(closed||source)return;
    const node=context.createBufferSource();
    node.buffer=buffer;
    node.connect(target);
    node.onended=()=>{
      if(node!==source||closed)return;
      source=null;
      node.disconnect();
      closed=true;
      ended();
    };
    when=at;
    source=node;
    node.start(when,base/rate);
  }
  function jump(frame){
    if(closed||!Number.isFinite(frame))return;
    const resume=!!source;
    pause();
    base=Math.max(0,Math.min(frames-1,Math.round(frame)));
    if(resume)play();
  }
  return {
    location,play,pause,get paused(){return !source;},
    seek(fraction){
      const {entry}=location();
      jump(entry.first+Math.max(0,Math.min(entry.count-1,Math.round(fraction*entry.count))));
    },
    skip(seconds){jump(position()+seconds*rate);},
    step(direction){
      const index=location().index+direction;
      if(index>=entries.length){this.close();ended();}
      else jump(entries[Math.max(0,index)].first);
    },
    close(){closed=true;pause();}
  };
}

// On WebKit the existing /verified route checks the digest before EOF.
// In the browser, read the same pinned ranges as Save and verify locally.
async function receive(response,dst,offset,count,status){
  check(response.status===status&&response.body,unavailable);
  const reader=response.body.getReader(),end=offset+count;
  try{
    for(;;){
      const {value,done}=await reader.read();
      if(done)break;
      check(value.length>0&&value.length<=end-offset,unavailable);
      dst.set(value,offset);
      offset+=value.length;
    }
    check(offset===end,unavailable);
  }finally{reader.releaseLock();}
}
async function recording(item,api,signal){
  const row=item.sha256===''?await api.call('detail',{track:item.id,prepare:true},signal):item;
  signal.throwIfAborted();
  check(row.id===item.id&&/^[a-f0-9]{32}$/.test(row.id)&&/^[a-f0-9]{64}$/.test(row.sha256)&&
    row.size===item.size&&(row===item||(item.version&&row.version===item.version)),unavailable);
  const url=api.audioUrl(row),data=new Uint8Array(row.size);
  if(location.protocol==='mpx:'){
    await receive(await fetch(url+'/verified',{signal}),data,0,row.size,200);
  }else{
    for(let i=0;i<data.length;){
      const end=Math.min(i+524288,data.length);
      const headers={Range:'bytes='+i+'-'+(end-1)};
      await receive(await fetch(url,{headers,signal,redirect:'error'}),data,i,end-i,206);
      i=end;
    }
    const digest=new Uint8Array(await crypto.subtle.digest('SHA-256',data));
    check(Array.from(digest,b=>b.toString(16).padStart(2,'0')).join('')===row.sha256,unavailable);
  }
  return data;
}

// This is a local audition while shared transport is paused. A new room
// revision, even while preparing, invalidates the entire audition.
export function installGapless(api){
  const {audio,button,el,panel,notify,updateControls,now,time,attr,icon}=api;
  const $=id=>document.getElementById(id);
  let session=null,preparing=false;
  const control=button('Gapless',()=>session?revoke():choose());
  control.id='gapless';
  control.title='Play consecutive FLAC tracks on this device';
  $('info').after(control);
  const status=el('p');
  status.id='gaplessStatus';
  status.hidden=true;
  status.setAttribute('role','status');
  $('tracks').before(status);
  function controls(){
    const s=session;
    control.hidden=!s&&!api.libraryView();
    control.textContent=s?'Stop gapless':'Gapless';
    control.disabled=!s&&preparing;
    control.title=s?'Stop gapless listening':'Play consecutive FLAC tracks on this device';
    if(!s)return;
    const playing=!s.clock?.paused;
    const label=s.clock?playing?'Pause':'Play':'Cancel preparation';
    icon($('toggle'),playing?'pause':'play');
    attr($('toggle'),'label',label);
    for(const name of ['repeat','shuffle','lyrics'])$(name).disabled=true;
    $('seek').disabled=!s.clock;
    if(api.selected()?.release===s.track?.release){
      icon($('play'),playing?'pause':'play');
      $('play').querySelector('span').textContent=label;
    }
  }
  function revoke(reason){
    const s=session;
    if(!s)return;
    session=null;
    s.abort.abort();
    s.downloads?.close();
    if(s.downloads)void api.copiesChanged();
    clearInterval(s.timer);
    clearTimeout(s.deadline);
    s.gain?.disconnect();
    s.clock?.close();
    s.clock=null;
    void s.ctx.close().catch(()=>{});
    status.hidden=true;
    status.textContent='';
    api.restore();
    updateControls();
    if(reason)notify(reason);
  }
  function volume(){
    const s=session;
    if(!s?.gain)return;
    const t=s.ctx.currentTime,param=s.gain.gain;
    param.cancelScheduledValues(t);
    param.setValueAtTime(audio.muted?0:audio.volume,t);
    // Silence even when JS is suspended and can't process a revoke.
    param.setValueAtTime(0,Math.max(t,s.until));
  }
  function observe(state){
    const s=session;
    if(!s)return;
    if(state.rev!==s.rev||state.playing||state.owner!==s.owner||!audio.paused)
      return revoke('Gapless stopped because playback changed.');
    if(s.clock){
      if(s.ctx.currentTime>=s.until||performance.now()>=s.expires)return revoke('Gapless stopped. Reconnect to continue.');
      s.until=s.ctx.currentTime+5;
      s.expires=performance.now()+5000;
      volume();
    }
  }
  function paint(){
    const s=session;
    if(!s?.clock)return;
    if(performance.now()>=s.expires||s.ctx.state!=='running')return revoke('Gapless playback interrupted.');
    const {index,entry,offset}=s.clock.location();
    if(s.track!==entry.item||s.index!==index){
      s.index=index;
      s.track=entry.item;
      now(s.track);
      $('format').textContent='Gapless · '+$('format').textContent;
      $('duration').textContent=time(entry.count/s.rate);
      s.title='Gapless · '+(index+1)+' of '+s.length+' · '+s.track.title;
      updateControls();
    }
    const label=s.clock.paused?'Paused':s.waiting?'Preparing audio':'Gapless';
    const caption=(s.title||'Gapless').replace(/^Gapless/,label)+(s.progress?' · '+s.progress:'');
    if(status.textContent!==caption)status.textContent=caption;
    $('elapsed').textContent=time(offset/s.rate);
    $('seek').value=offset*100/entry.count;
  }
  function act(action){
    if(!session)return;
    if(!session.clock)return revoke();
    try{
      const s=session;
      action(s.clock);
      if(s.clock?.paused){
        s.downloads?.warm(null);
        s.progress='';
      }
      paint();
      updateControls();
    }
    catch{revoke('Gapless playback interrupted.');}
  }
  async function start(tracks,download=false){
    if(session||preparing)return;
    let s;
    try{
      const layout=download?queuePlan(tracks):plan(tracks);
      check(api.ready(),'Pause playback and wait for the collection to finish loading.');
      const state=api.state();
      const ctx=new AudioContext({sampleRate:layout.rate});
      s=session={ctx,rev:state.rev,owner:state.owner,rate:layout.rate,
        length:tracks.length,track:tracks[0],abort:new AbortController()};
      preparing=true;
      api.invalidate();
      const {signal}=s.abort;
      s.deadline=setTimeout(()=>{if(session===s)revoke('Preparation timed out. Try fewer tracks.');},180000);
      status.hidden=false;
      status.textContent='Preparing gapless playback…';
      updateControls();
      // Unlock in the original click gesture. There is no connected source yet.
      await ctx.resume();
      signal.throwIfAborted();
      check(ctx.sampleRate===layout.rate,'This browser cannot open the selected sample rate.');
      const program=download?layout:await prepare(ctx,tracks,(item,index)=>{
        status.textContent='Checking track '+(index+1)+' of '+tracks.length+' · '+item.title;
        return recording(item,api,signal);
      },signal);
      const fresh=await api.call('state',{client:null},signal);
      signal.throwIfAborted();
      observe(fresh);
      signal.throwIfAborted();
      check(api.ready()&&api.state().rev===s.rev&&ctx.state==='running','Playback changed. Try again.');
      clearTimeout(s.deadline);
      s.gain=ctx.createGain();
      s.gain.connect(ctx.destination);
      s.until=ctx.currentTime+5;
      s.expires=performance.now()+5000;
      volume();
      const end=()=>{if(session===s)revoke();};
      if(download){
        const failed=error=>{
          if(session!==s)return;
          revoke(error instanceof Failure?error.message:error?.name==='QuotaExceededError'?
            'Storage full. Remove an offline copy and retry.':
            'Could not prepare the recording. Check Offline downloads and refresh the library.');
        };
        s.downloads=api.downloads((item,percent,published)=>{
          if(session!==s)return;
          s.progress=percent<100?'Saving '+item.title+' · '+percent+'%':'';
          if(published)void api.copiesChanged();
        });
        async function* open(entry,index,offset,active){
          active.throwIfAborted();
          s.progress='';
          const read=await s.downloads.get(entry.item,active);
          active.throwIfAborted();
          const next=program.entries[index+1]?.item;
          if(next) s.downloads.warm(next);
          yield* blocks(program,entry,read,offset,active);
        }
        s.clock=rolling(ctx,program,s.gain,end,open,failed,value=>{s.waiting=value;});
      }else s.clock=timeline(ctx,program,s.gain,end);
      s.track=null;
      s.clock.play();
      s.timer=setInterval(paint,150);
      paint();
    }catch(e){
      const message=e instanceof Failure?e.message:'Gapless preparation failed. Try ordinary playback.';
      if(s&&session===s)revoke(message);
      else if(!s)notify(message);
    }finally{
      if(s)preparing=false;
      updateControls();
    }
  }
  function choose(){
    const album=api.album(),queue=api.queue(),rev=api.state().rev;
    const body=panel('Gapless listening');
    body.append(el('p','Play matching FLAC tracks on this device. The shared player stays paused.'));
    if(!api.ready()||Math.max(album.length,queue.length)<2){
      body.append(el('p',!api.ready()?'Pause playback and wait for a connected, fully loaded collection.':'Choose an album or queue at least two tracks.'));
      return;
    }
    const source=el('select');
    source.id='gaplessSource';
    source.setAttribute('aria-label','Play from');
    if(album.length>=2)source.add(new Option('Selected album · '+album.length+' tracks','album'));
    if(queue.length>=2)source.add(new Option((api.state().track?'Current track and Up next':'Up next')+' · '+queue.length+' tracks','queue'));
    const group=el('div',null,'gapless-range');
    const field=label=>{
      const box=el('label',label),input=el('input');
      input.type='number';input.min=1;input.oninput=refresh;
      box.append(input);group.append(box);
      return input;
    };
    const from=field('First track'),to=field('Last track');
    const info=el('p');
    info.setAttribute('role','status');
    const hint=el('p','Save & play keeps verified copies in Offline. MPX prepares the following track while you listen. Removing a copy leaves the server unchanged.');
    function submit(download){
      if(source.value==='queue'&&rev!==api.state().rev)return notify('The queue changed. Reopen Gapless to refresh it.');
      const rows=refresh();
      if(!rows)return;
      $('panel').close();
      void start(rows,download);
    }
    const store=button('Save & play',()=>submit(true));
    store.id='gaplessSave';
    const quick=button('Play without saving',()=>submit(false));
    quick.id='gaplessStart';
    const actions=el('div',null,'actions');
    actions.append(store,quick);
    body.append(source,group,info,hint,actions);
    let tracks;
    function reset(){
      tracks=source.value==='queue'?queue:album;
      from.max=to.max=tracks.length;
      from.value=1;to.value=Math.min(tracks.length,1000);
      refresh();
    }
    function refresh(){
      store.disabled=quick.disabled=true;
      quick.hidden=true;
      try{
        const first=from.valueAsNumber,last=to.valueAsNumber;
        check(from.validity.valid&&to.validity.valid&&last>first&&last-first<1000,'Choose 2 to 1,000 consecutive tracks.');
        const rows=tracks.slice(first-1,last),layout=queuePlan(rows);
        const unique=new Map(rows.map(row=>[row.id,row.size]));
        const total=Array.from(unique.values()).reduce((a,b)=>a+b,0);
        info.textContent=rows[0].title+' → '+rows.at(-1).title+' · '+time(layout.frames/layout.rate)+
          ' · '+layout.rate/1000+' kHz · '+layout.bits+' bit · up to '+Math.ceil(total/MiB)+' MiB on device';
        store.disabled=false;
        try{plan(rows);quick.disabled=false;quick.hidden=false;}catch{}
        return rows;
      }catch(e){info.textContent=e instanceof Failure?e.message:incompatible;}
    }
    source.onchange=reset;
    reset();
  }
  audio.addEventListener('volumechange',volume);
  audio.addEventListener('play',()=>revoke());
  window.addEventListener('pagehide',()=>revoke());
  return {
    get active(){return !!session;},
    get track(){return session?.track;},
    revoke,observe,controls,
    toggle:()=>act(clock=>clock.paused?clock.play():clock.pause()),
    seek:fraction=>act(clock=>clock.seek(fraction)),
    skip:seconds=>act(clock=>clock.skip(seconds)),
    step:direction=>act(clock=>clock.step(direction))
  };
}

// Each play owns its reads and scheduled sources. The clock advances only
// through frames already scheduled. Only an underrun needs a new anchor.
export function rolling(context,layout,target,ended,open,failed,buffering){
  const {rate,channels,frames,entries}=layout;
  const limit=6*rate,headroom=0.005;
  // Align the very first start too. A 25 ms delay lands on a half sample
  // at 44.1 kHz and fractional starts can round differently at each join.
  const anchor=()=>Math.ceil((context.currentTime+0.025)*rate)/rate;
  let run=null,base=0,closed=false;

  function position(){
    if(!run)return base;
    if(run.waiting)return Math.min(frames-1,run.tail);
    const now=context.currentTime;
    // A tight deadline can leave the previous block playing for a few ms.
    const {origin,when,tail}=run.previous&&now<run.when?run.previous:run;
    const elapsed=Math.max(0,Math.round((now-when)*rate));
    return Math.min(frames-1,tail,origin+elapsed);
  }
  function location(){
    const frame=position();
    let index=0;
    while(index+1<entries.length&&entries[index+1].first<=frame)index++;
    const entry=entries[index];
    return {index,entry,offset:frame-entry.first};
  }
  function waiting(r,value){
    if(r.waiting===value)return;
    r.waiting=value;
    buffering(value);
  }
  function pause(){
    const old=run;
    if(!old)return;
    base=position();
    run=null;
    old.abort.abort();
    old.wake?.();
    for(const node of old.nodes){
      node.onended=null;
      node.disconnect();
      node.stop();
    }
    old.nodes.clear();
    waiting(old,false);
  }
  function finish(r){
    // A temporarily empty queue is not EOF. Require both the decoder's
    // successful return and the last source's natural completion.
    if(run!==r||r.nodes.size)return;
    if(r.failure){
      closed=true;
      pause();
      failed(r.failure.error);
    }else if(r.done){
      run=null;
      closed=true;
      ended();
    }else if(r.tail<frames)waiting(r,true);
  }
  function schedule(r,{planes,frames:count}){
    const buffer=context.createBuffer(channels,count,rate);
    for(let c=0;c<channels;c++)buffer.getChannelData(c).set(planes[c].subarray(0,count));
    const node=context.createBufferSource();
    node.buffer=buffer;
    node.onended=()=>{
      if(run!==r||!r.nodes.delete(node))return;
      node.disconnect();
      r.queued-=count;
      r.wake?.();
      finish(r);
    };

    node.connect(target);
    try{
      if(run!==r){node.disconnect();return;}
      // Setup can consume the remaining lead. A late start plays immediately,
      // so move the whole following timeline together before submitting it.
      let at=r.when+(r.tail-r.origin)/rate;
      const now=context.currentTime;
      if(r.waiting||at<now+headroom){
        if(r.tail!==r.origin)waiting(r,true);
        if(run!==r){node.disconnect();return;}
        r.previous=at>now?{origin:r.origin,when:r.when,tail:r.tail}:null;
        r.origin=r.tail;
        at=r.when=anchor();
      }
      node.start(at,0);
    }catch(error){node.disconnect();throw error;}
    r.nodes.add(node);
    r.queued+=count;
    r.tail+=count;
    waiting(r,false);
  }
  async function fill(r){
    for(let index=location().index;index<entries.length;index++){
      const entry=entries[index],end=entry.first+entry.count;
      const stream=await open(entry,index,r.tail-entry.first,r.abort.signal);
      if(run!==r)return;
      for await(const block of stream){
        if(run!==r)return;
        const {planes,frames:count}=block;
        check(Number.isSafeInteger(count)&&count>0&&count<=limit&&r.tail+count<=end&&
          Array.isArray(planes)&&planes.length===channels&&
          planes.every(p=>p instanceof Float32Array&&p.length>=count));
        // Hold at most one decoded block beyond the scheduled window.
        // Completion frees space; it never selects or starts a track.
        while(r.queued+count>limit){
          await new Promise(resolve=>{r.wake=resolve;});
          r.wake=null;
          if(run!==r)return;
        }
        schedule(r,block);
        if(run!==r)return;
      }
      if(run!==r)return;
      check(r.tail===end);
    }
    check(r.tail===frames);
    r.done=true;
    finish(r);
  }
  function play(at=anchor()){
    if(closed||run)return;
    const r=run={abort:new AbortController(),nodes:new Set(),queued:0,wake:null,
      origin:base,tail:base,when:at,previous:null,waiting:false,done:false,failure:null};
    fill(r).catch(error=>{
      if(run!==r)return;
      // Let verified sources drain. Pause or skip discards this run's error.
      r.failure={error};
      finish(r);
    });
  }
  function jump(frame){
    if(closed||!Number.isFinite(frame))return;
    const resume=!!run;
    pause();
    base=Math.max(0,Math.min(frames-1,Math.round(frame)));
    if(resume)play();
  }
  return {
    location,play,pause,get paused(){return !run;},
    seek(fraction){
      const {entry}=location();
      jump(entry.first+Math.max(0,Math.min(entry.count-1,Math.round(fraction*entry.count))));
    },
    skip(seconds){jump(position()+seconds*rate);},
    step(direction){
      if(closed)return;
      const index=location().index+direction;
      if(index>=entries.length){this.close();ended();}
      else jump(entries[Math.max(0,index)].first);
    },
    close(){closed=true;pause();}
  };
}
