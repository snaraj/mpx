// Both paths use sample counts, with STREAMINFO and frame checks at decode.
// Only the preloaded selection reserves PCM for the entire program.
const MiB=1024*1024, maxTracks=16;
const incompatible='Choose matching 16- or 24-bit mono or stereo FLAC tracks with a known length.';
const tooLarge='Choose a shorter range. This selection exceeds the gapless memory limit.';
const damaged='Invalid or unsupported FLAC.';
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
      // Some legacy LPC frames use all of partition zero for warm-up.
      // RFC 9639 section 9.2.7 requires a larger span. For playback only,
      // consume its Rice parameter and zero residuals, as FFmpeg does.
      // The frame must still pass all size, range, padding and CRC checks.
      const emptyFirst=kind>=32&&span===order&&parts>1;
      check(method<=1&&Number.isInteger(span)&&(span>order||emptyFirst));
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

// Offline rendering can outrun ended events. Stop the offline clock at a
// render boundary and run all the jobs for that quantum together. Adjacent
// blocks (especially short tails) can share a boundary across occurrences.
const offlineJobs=new WeakMap();
function offlineAt(ctx,frame,callback,fail){
  let jobs=offlineJobs.get(ctx);
  if(!jobs)offlineJobs.set(ctx,jobs=new Map());
  const last=frame>=ctx.length;
  if(last)frame=ctx.length;
  let batch=jobs.get(frame);
  if(!batch){
    batch=new Set();
    jobs.set(frame,batch);
    // Only one suspension can be reserved per quantum. The last partial
    // quantum cannot be suspended, so use the context's completion event.
    const ready=last?new Promise(resolve=>ctx.addEventListener('complete',resolve,{once:true})):
      ctx.suspend(frame/ctx.sampleRate);
    ready.then(async()=>{
      jobs.delete(frame);
      try{
        // Release every block due here before waiting on a shared refill.
        const pending=[];
        for(const job of batch){
          try{pending.push(job.callback());}catch(error){job.fail(error);}
        }
        await Promise.all(pending);
      }finally{
        if(!last)await ctx.resume();
      }
    }).catch(error=>{
      jobs.delete(frame);
      for(const job of batch)job.fail(error);
    });
  }
  const job={callback,fail};
  batch.add(job);
  return ()=>batch.delete(job);
}

// In WebKit an offline buffer source with a JS handle or ended listener
// can emit whole silent quanta. Let the graph own its PCM and keep only
// a cancellable output. A cancelled future block never enters the graph.
function submitOffline(ctx,buffer,output,at,offset){
  const pcm=ctx.createBufferSource();
  pcm.buffer=buffer;
  pcm.connect(output);
  pcm.start(at,offset);
}
function playbackSource(ctx,buffer,offline,fail){
  if(!offline){
    const node=ctx.createBufferSource();
    node.buffer=buffer;
    return node;
  }
  const quantum=ctx.renderQuantumSize||128;
  const output=ctx.createGain();
  let cancelStart,cancelEnd;
  function disconnect(){
    cancelStart?.();
    cancelEnd?.();
    // WebKit can still pull the old connection one quantum after resume.
    // Silence it at the suspended frame before removing the graph edge.
    output.gain.setValueAtTime(0,ctx.currentTime);
    output.disconnect();
  }
  // Round only the control boundaries. Keep the original sample-accurate
  // start and offset inside the quantum, even across a short final block.
  const control={
    connect(target){output.connect(target);},
    disconnect,stop:disconnect,
    start(at,offset=0){
      const rate=ctx.sampleRate,first=Math.round(at*rate);
      const end=first+buffer.length-Math.round(offset*rate);
      if(first>=ctx.length)return;
      cancelStart=offlineAt(ctx,Math.floor(first/quantum)*quantum,
        ()=>submitOffline(ctx,buffer,output,at,offset),fail);
      if(end<=ctx.length)cancelEnd=offlineAt(ctx,Math.ceil(end/quantum)*quantum,
        ()=>control.onended?.(),fail);
    }
  };
  return control;
}

// The UI clock is derived from the audio clock, never the reverse. Replace
// sources only on a manual seek or resume. A stale ended event has no authority.
export function timeline(context,program,target,ended,failed=error=>{throw error;}){
  const {rate,frames,entries,buffer}=program;
  const offline=typeof context.startRendering==='function';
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
    const node=playbackSource(context,buffer,offline,error=>{
      if(node!==source||closed)return;
      pause();
      failed(error);
    });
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

// Web Audio can interpolate an entire block if frame/rate rounds early.
// Split the quotient into high and low parts (Dekker). Each product with
// the integer rate (at most 18 bits) fits exactly in a double, even when
// multiplying the unsplit time by the rate would hide the rounding error.
function sourceStart(frame,rate){
  check(Number.isSafeInteger(frame)&&frame>=0);
  const time=frame/rate,split=(2**27+1)*time;
  const high=split-(split-time);
  const early=(high*rate-frame)+(time-high)*rate<0;
  // An early quotient cannot be a power of two. Adding half the relative
  // epsilon therefore rounds to its immediate successor.
  const start=early?time+time*(Number.EPSILON/2):time;
  check(Math.round(start*rate)===frame);
  return start;
}

// Each play owns its reads and scheduled sources. The clock advances only
// through frames already scheduled. Only an underrun needs a new anchor.
export function rolling(context,layout,target,ended,open,failed,buffering,link=null){
  // Linked clocks own independent reads and sources but share a single six
  // second budget. Only one fills at a time, in playback order.
  const budget=link?.budget??{queued:0,wake:null};
  const offline=!link?.realtime&&typeof context.startRendering==='function';
  const {rate,channels,frames,entries}=layout;
  const limit=6*rate,headroom=0.005;
  // Align the very first start too. A 25 ms delay lands on a half sample
  // at 44.1 kHz and fractional starts can round differently at each join.
  const anchor=()=>Math.ceil((context.currentTime+0.025)*rate)/rate;
  // Keep linked starts on integer frames across arbitrarily many joins.
  // Standalone callers may supply their own fractional start time.
  function tailTime(r){
    const count=r.tail-r.origin;
    return link?(Math.round(r.when*rate)+count)/rate:r.when+count/rate;
  }
  let run=null,base=0,closed=false,residual=null;

  function position(){
    if(!run)return base;
    if(run.waiting)return Math.min(frames-1,run.tail);
    const now=context.currentTime;
    // A tight deadline can leave the previous block playing for a few ms.
    const {origin,when,tail}=run.previous&&now<run.when?run.previous:run;
    const elapsed=Math.max(0,Math.round((now-when)*rate));
    return Math.min(frames-1,tail,origin+elapsed);
  }
  // Report only frames the context clock has crossed. The display cursor
  // clamps to frames-1 and the next occurrence can already be running before
  // its queue acknowledgement. Neither is a reliable measure of output.
  function rendered(now,emit,reopen=false){
    const active=run??residual;
    if(!active)return;
    function sample(r){
      const from=r.seen??r.origin;
      const to=Math.min(r.tail,r.origin+Math.round((now-r.when)*rate));
      // A completion can precede the clock read. Reopening a gain must
      // never convert an already completed, muted span into play time.
      const skip=reopen?Math.min(r.tail,active.completed??0):0;
      r.seen=Math.max(from,to,skip);
      if(to>from){
        const span=from<active.completed?
          {when:r.when,endedAt:active.endedAt,completed:(Math.min(to,active.completed)-from)/rate}:r.when;
        emit(from/rate,(to-from)/rate,r.when+(from-r.origin)/rate,span);
      }
    }
    if(active.previous)sample(active.previous);
    sample(active);
    if(active===residual&&active.seen>=active.tail)residual=null;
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
    if(link?.operation&&run===r)link.diagnostics.log(link.operation,
      value?(link.reading?'queue.read_wait':'queue.wait'):'queue.refill');
    buffering(value);
  }
  function pause(){
    residual=null;
    const old=run;
    if(!old)return;
    base=position();
    run=null;
    old.abort.abort();
    old.refilled?.();
    budget.queued-=old.queued;
    budget.wake?.();
    for(const node of old.nodes){
      node.onended=null;
      try{node.disconnect();}catch{}
      try{node.stop();}catch{}
    }
    old.nodes.clear();
    waiting(old,false);
  }
  function finish(r){
    // A temporarily empty queue is not EOF. Require both the decoder's
    // successful return and the last source's natural completion.
    if(run!==r||r.nodes.size)return;
    link?.drain?.();
    if(run!==r)return;
    if(r.failure){
      closed=true;
      pause();
      failed(r.failure.error);
    }else if(r.done){
      // A browser can deliver completion before the context clock crosses
      // this source. Keep only its numeric span for the next observed drain.
      if(link?.drain&&(r.seen??r.origin)<r.tail){
        const {origin,when,tail,seen,previous,completed,endedAt}=r;
        residual={origin,when,tail,seen,previous,completed,endedAt};
      }
      run=null;
      closed=true;
      base=frames-1;
      r.abort.abort();
      ended();
    }else if(r.tail<frames)waiting(r,true);
  }
  function schedule(r,{planes,frames:count}){
    const buffer=context.createBuffer(channels,count,rate);
    for(let c=0;c<channels;c++)buffer.getChannelData(c).set(planes[c].subarray(0,count));
    const node=playbackSource(context,buffer,offline,error=>{
      if(run!==r)return;
      closed=true;
      pause();
      failed(error);
    });
    const through=r.tail+count;
    node.onended=()=>{
      if(run!==r||!r.nodes.delete(node))return;
      try{node.disconnect();}catch{}
      r.queued-=count;
      budget.queued-=count;
      const refill=budget.wake?.();
      // Settle the budget before a drain can stop this run. A source can
      // finish before currentTime catches up. Keep the earliest completion
      // bound until its prefix has been fully observed.
      const prior=r.completed??0;
      if(link?.drain&&through>prior){
        const at=performance.now();
        const pending=part=>part&&Math.min(part.tail,prior)>(part.seen??part.origin);
        if(pending(r)||pending(r.previous))link.drain();
        if(run!==r)return refill;
        if(!pending(r)&&!pending(r.previous))r.endedAt=at;
      }
      r.completed=Math.max(r.completed??0,through);
      finish(r);
      return refill;
    };

    node.connect(target);
    try{
      if(run!==r){node.disconnect();return;}
      // Setup can consume the remaining lead. A late start plays immediately,
      // so move the whole following timeline together before submitting it.
      let at=tailTime(r);
      const now=context.currentTime;
      if(r.waiting||at<now+headroom){
        if(r.tail!==r.origin)waiting(r,true);
        if(run!==r){node.disconnect();return;}
        if(r.tail!==r.origin)link?.drain?.();
        r.previous=at>now?{origin:r.origin,when:r.when,tail:r.tail,seen:r.seen}:null;
        r.seen=r.tail;
        r.origin=r.tail;
        at=r.when=anchor();
      }
      // Keep the original clock for queue transitions and accounting.
      // Standalone callers can deliberately supply a fractional start.
      node.start(link?sourceStart(Math.round(at*rate),rate):at,0);
      if(link)link.at??=at;
    }catch(error){node.disconnect();throw error;}
    r.nodes.add(node);
    r.queued+=count;
    budget.queued+=count;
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
        if(link?.operation&&!r.submitted){
          link.hasPCM=true;
          link.diagnostics.log(link.operation,'decode.pcm');
        }
        // Hold at most one decoded block beyond the scheduled window.
        // Completion frees space; it never selects or starts a track.
        while(budget.queued+count>limit){
          r.refilled?.();
          await new Promise(resolve=>{
            budget.wake=()=>{
              budget.wake=null;
              resolve();
              // A running clock never waits for decoding. An offline clock
              // can wait for the next full window, EOF, failure or pause.
              if(run===r&&offline)
                return new Promise(done=>{r.refilled=done;});
            };
          });
          if(run!==r)return;
        }
        if(link?.operation){
          r.submitting=true;
          schedule(r,block);
          r.submitting=false;
          if(!r.submitted)link.diagnostics.log(link.operation,'output.submitted');
          r.submitted=true;
        }else schedule(r,block);
        if(run!==r)return;
      }
      if(run!==r)return;
      check(r.tail===end);
    }
    check(r.tail===frames);
    r.done=true;
    link?.scheduled(tailTime(r));
    finish(r);
  }
  function play(at=anchor()){
    if(closed||run)return;
    const r=run={abort:new AbortController(),nodes:new Set(),queued:0,
      origin:base,tail:base,when:at,previous:null,waiting:false,done:false,failure:null};
    fill(r).catch(error=>{
      if(run!==r)return;
      // Let verified sources drain. Pause or skip discards this run's error.
      if(link?.operation)link.diagnostics.log(link.operation,
        r.submitting?'output.failed':link.readFailed?'range.failed':'decode.failed');
      r.failure={error};
      finish(r);
    }).finally(()=>r.refilled?.());
  }
  function jump(frame){
    if(closed||!Number.isFinite(frame))return;
    const resume=!!run;
    pause();
    base=Math.max(0,Math.min(frames-1,Math.round(frame)));
    if(resume)play();
  }
  return {
    location,play,pause,rendered,get paused(){return !run;},
    get supplying(){
      return !!run&&!run.waiting&&run.nodes.size>0&&context.currentTime>=run.when&&context.currentTime<tailTime(run);
    },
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

// One clock per occurrence, even for adjacent copies of the same recording.
// A prediction may own scheduled audio, but only its actual start can move
// the cursor. The caller owns queue changes and acknowledges each move.
export function continuous({route,next=()=>null,read,warm=()=>{},advance,end,fail,tick=()=>{},played,diagnostics}){
  let live=null,level=1,expires=Infinity;

  function format(item,match){
    if(item?.id==null)return null;
    try{
      const layout=queuePlan([item]);
      // Each recording has its own FLAC decoder. Both 16-bit and 24-bit
      // signed samples fit exactly in the shared Float32 output planes.
      if(match&&(layout.rate!==match.rate||layout.channels!==match.channels))return null;
      return layout;
    }catch{return null;}
  }
  function same(part,layout){
    if(!part||!layout||part.layout.frames!==layout.frames||part.layout.bits!==layout.bits)return false;
    const a=part.item,b=layout.entries[0].item;
    return a.id===b.id&&a.size===b.size&&(!a.version||!b.version||a.version===b.version)&&
      (!a.sha256||!b.sha256||a.sha256===b.sha256);
  }
  function hint(item){
    // A speculative cache miss must not interrupt the playing recording.
    try{Promise.resolve(warm(item)).catch(()=>{});}catch{}
  }
  function gain(s,value=level,until=s.until){
    const now=s.ctx.currentTime,param=s.output.gain;
    param.cancelScheduledValues(now);
    param.setValueAtTime(now<until?value:0,now);
    if(until>now&&until<Infinity)param.setValueAtTime(0,until);
    return now;
  }
  // Drain both clocks in order before changing the gate or discarding
  // sources. Never backfill time behind a muted or expired gain cutoff.
  function drain(s,now,reopen=false){
    if(!played||!s?.ready||s.paused)return;
    now??=s.ctx.currentTime;
    function sample(part){
      part?.clock.rendered(now,(from,seconds,at,span)=>{
        const duration=Math.min(seconds,s.until-at);
        if(!level||duration<=0||s.ctx.state!=='running')return;
        try{played(part.item,part.play,span,from,duration,now-at);}catch{}
      },reopen);
    }
    sample(s.current);
    sample(s.future);
  }
  function volume(value){
    if(!Number.isFinite(value))return;
    const next=Math.min(1,Math.max(0,value));
    if(live){
      // Advance each span under the old gate up to the gain event itself.
      const at=gain(live,next);
      drain(live,at,!level&&next>0);
    }
    level=next;
  }
  function lease(seconds){
    const span=typeof seconds==='number'&&seconds>0?seconds:0;
    expires=performance.now()/1000+span;
    const s=live;
    if(!s)return;
    const now=s.ctx.currentTime;
    // The gain cutoff runs even with JS suspended. A successor starting
    // behind that cutoff was never heard. Requeue it before unmuting.
    drain(s);
    const missed=span>0&&s.future?.at>=s.until&&s.future.at<=now;
    if(missed)withdraw(s);
    const until=span>0?now+span:Math.min(s.until,now);
    const at=gain(s,level,until);
    const reopen=s.until<=at&&until>at;
    if(reopen||at>now)drain(s,at,reopen);
    s.until=until;
    if(missed)refresh();
  }
  function heard(s,now=s.ctx.currentTime){
    return s.future?.at<=now&&now<s.until?s.future:s.current;
  }
  function position(part){
    return (part.done?part.layout.frames:part.clock.location().offset)/part.layout.rate;
  }
  function withdraw(s){
    const old=s.future;
    s.future=null;
    old?.clock.close();
    hint(null);
  }
  function release(ctx){
    ctx.onstatechange=ctx.onerror=null;
    try{Promise.resolve(ctx.close()).catch(()=>{});}catch{}
  }
  function stop(){
    const s=live;
    if(!s)return;
    drain(s);
    live=null;
    clearInterval(s.timer);
    try{s.rack?.close();}catch{}
    try{s.output.disconnect();}catch{}
    s.current?.clock.close();
    withdraw(s);
    release(s.ctx);
  }
  function failure(s,error){
    if(live!==s)return;
    const part=heard(s),seconds=position(part);
    // A device can disappear between the first audible sample of B and
    // the tick that acknowledges B. Never apply B's cursor to A.
    const cursor={item:part.item,unannounced:part!==s.current};
    stop();
    fail(error,seconds,cursor);
  }
  function interrupted(s){
    // Losing the device while paused must not initiate native playback.
    if(!s.paused){
      if(live===s)diagnostics?.log(s.current.operation,'output.interrupted');
      failure(s,new Failure('Audio output interrupted.'));
    }
  }
  function observe(s){
    if(live!==s||s.paused||!s.ready)return;
    if(s.ctx.state&&s.ctx.state!=='running')return interrupted(s);
    // Use the same render frontier for credit, expiry and promotion.
    const now=s.ctx.currentTime;
    drain(s,now);
    if(now>=s.until)return;
    const part=heard(s,now);
    if(part!==s.current){
      // The old ended event may still be in the browser's task queue.
      s.current.clock.close();
      s.current=part;
      s.future=null;
      s.pending=true;
      hint(null);
      try{
        Promise.resolve(advance(part.item)).catch(error=>{
          if(live===s&&s.pending&&s.current===part)failure(s,error);
        });
      }catch(error){failure(s,error);}
      if(live!==s||s.current!==part)return;
    }
    if(part.error)return failure(s,part.error);
    if(!part.done||s.pending)return;
    if(part.tail!==undefined&&now<part.tail)return;
    // A compatible but late successor owns the next unplayed sample.
    if(s.future){
      if(s.future.error)failure(s,s.future.error);
      return;
    }
    stop();
    end();
  }
  function scheduleNext(s){
    if(s.future&&s.current.tail!==undefined)s.future.clock.play(s.current.tail);
  }
  function occurrence(s,layout,seconds=0,play={}){
    // The player owns a running AudioContext, even when a host supplies
    // a controlled clock. Schedule native sources without waiting for a render.
    const part={
      realtime:true,play,drain:played?()=>drain(s):null,
      diagnostics,operation:0,
      layout,budget:s.budget,
      get item(){return layout.entries[0].item;},
      scheduled(tail){
        part.tail=tail;
        if(live===s&&s.current===part)scheduleNext(s);
      }
    };
    async function open(entry,index,offset,signal){
      // No diagnostic work in PCM loops or on the render thread. Observe
      // first demand and delivery on this asynchronous producer only.
      const op=part.operation;
      if(op){
        part.readFailed=true;
        part.reading=true;
        diagnostics.log(op,'range.sent');
      }
      const reader=await read(entry.item,signal);
      signal.throwIfAborted();
      if(!op)return blocks(layout,entry,reader,offset,signal);
      let initial=0;
      part.hasPCM=false;
      part.readFailed=false;
      part.reading=false;
      return blocks(layout,entry,async(start,end,request)=>{
        try{
          // Input after the first byte can dominate startup. Bound detail
          // to eight reads and never trace steady-state chunks individually.
          const n=part.hasPCM||initial>8?0:++initial;
          if(n>1)diagnostics.log(op,n<=8?'range.more':'range.limited');
          part.reading=true;
          const bytes=await reader(start,end,request);
          if(!signal.aborted)part.reading=false;
          if(n&&n<=8&&!signal.aborted)
            diagnostics.log(op,n===1?'range.received':'range.ready');
          return bytes;
        }catch(error){
          if(!signal.aborted){part.readFailed=true;part.reading=false;}
          throw error;
        }
      },offset,signal);
    }
    function finished(){
      part.done=true;
      observe(s);
    }
    function failed(error){
      part.error=error||new Failure(unavailable);
      observe(s);
    }
    part.clock=rolling(s.ctx,layout,s.rack?.input??s.output,finished,open,failed,
      waiting=>{if(waiting)s.rack?.interrupted?.();},part);
    part.clock.skip(seconds);
    return part;
  }
  function refresh(){
    const s=live;
    if(!s||s.paused||!s.ready)return;
    // An edit can arrive after the join but before the next timer tick.
    // Acknowledge the audible occurrence before predicting again.
    if(heard(s)!==s.current)return observe(s);
    if(s.pending)return;
    let item;
    try{item=next();}catch(error){return failure(s,error);}
    const layout=format(item,s.current.layout);
    if(same(s.future,layout)){
      s.future.layout.entries[0].item=item;
      return;
    }
    if(s.future)withdraw(s);
    if(layout){
      s.future=occurrence(s,layout);
      hint(s.future.item);
      scheduleNext(s);
    }
    observe(s);
  }
  function adopt(item){
    const s=live;
    if(!s?.pending||!same(s.current,format(item,s.current.layout)))return false;
    s.pending=false;
    s.current.layout.entries[0].item=item;
    refresh();
    return true;
  }
  function play(s){
    if(!s.current.done)s.current.clock.play();
    refresh();
  }
  function unlock(s){
    s.paused=false;
    s.ready=false;
    const attempt=s.attempt={};
    const op=s.current.operation=diagnostics?.current||0;
    // Invoke resume synchronously inside the original Play gesture.
    const resumed=s.ctx.resume();
    Promise.resolve(resumed).then(()=>{
      if(live!==s||s.attempt!==attempt)return;
      s.ready=true;
      if(s.ctx.state&&s.ctx.state!=='running')return interrupted(s);
      diagnostics?.log(op,'output.running');
      play(s);
    }).catch(error=>{
      if(s.attempt===attempt){
        diagnostics?.log(op,'output.failed');
        failure(s,error);
      }
    });
  }
  function start(item,seconds=0){
    stop();
    const layout=format(item);
    if(!layout)return false;
    let ctx;
    try{
      diagnostics?.log(diagnostics.current,'output.open');
      ctx=new AudioContext({sampleRate:layout.rate});
      check(ctx.sampleRate===layout.rate);
      const output=ctx.createGain();
      const s={ctx,output,budget:{queued:0},pending:false,
        until:ctx.currentTime+Math.max(0,expires-performance.now()/1000)};
      // Keep the gain and handoff cutoff downstream of the entire effect tail.
      s.rack=route?.(ctx,output,()=>live===s&&s.ready&&!s.paused&&ctx.currentTime<s.until&&
        !!heard(s)?.clock.supplying);
      live=s;
      s.current=occurrence(s,layout,seconds);
      gain(s);
      output.connect(ctx.destination);
      ctx.onerror=()=>interrupted(s);
      ctx.onstatechange=()=>{
        if(ctx.state==='closed'||ctx.state==='interrupted')interrupted(s);
        else observe(s);
      };
      s.timer=setInterval(()=>{
        observe(s);
        if(live===s)tick();
      },100);
      unlock(s);
      return true;
    }catch{
      diagnostics?.log(diagnostics.current,'output.failed');
      if(live)stop();
      else if(ctx)release(ctx);
      return false;
    }
  }
  function pause(){
    const s=live;
    if(!s||s.paused)return;
    observe(s);
    if(live!==s)return;
    s.paused=true;
    s.rack?.silence();
    s.attempt=null;
    s.current.clock.pause();
    if(!s.current.done)s.current.tail=undefined;
    withdraw(s);
  }
  function resume(){
    const s=live;
    if(!s?.paused)return;
    try{s.rack?.reset();unlock(s);}catch(error){failure(s,error);}
  }
  function seek(seconds){
    const s=live;
    if(!s||!Number.isFinite(seconds))return;
    observe(s);
    if(live!==s)return;
    s.current.clock.close();
    withdraw(s);
    if(!s.paused)s.rack?.reset();
    s.current=occurrence(s,s.current.layout,seconds,s.current.play);
    if(!s.paused&&s.ready)play(s);
  }
  return {
    start,pause,resume,seek,stop,refresh,adopt,volume,lease,
    drain:()=>drain(live),
    get active(){return !!live;},
    get paused(){return !live||live.paused;},
    get item(){return live?heard(live).item:null;},
    get seconds(){return live?position(heard(live)):0;},
    get transitioning(){return !!live&&(live.pending||heard(live)!==live.current);}
  };
}
