'use strict';
// Run the real range decoder and scheduler against silent constant subframes.
// No media files, timers, audio output, browser or network.
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const flush=()=>new Promise(resolve=>setImmediate(resolve));
function gate(){
  let release;
  const promise=new Promise(resolve=>{release=resolve;});
  return {promise,release};
}
function crc(bytes,n,poly){
  let v=0;
  for(const byte of bytes){
    v^=byte<<(n-8);
    for(let bit=0;bit<8;bit++){
      v<<=1;
      if(v&(1<<n))v^=poly|(1<<n);
    }
  }
  return v;
}
function row(id,count=44100,rate=44100,channels=2,bits=16){
  const header=Buffer.alloc(42),block=32768;
  header.write('fLaC');
  header.writeUInt32BE(0x80000022,4);
  header.writeUInt16BE(block,8);
  header.writeUInt16BE(block,10);
  header.writeUInt32BE(rate*4096+(channels-1)*512+(bits-1)*16,18);
  header.writeUInt32BE(count,22);
  const parts=[header];
  for(let i=0;i*block<count;i++){
    const frame=Buffer.alloc(10+channels*(1+bits/8));
    frame.set([0xff,0xf8,rate===192000?0x73:0x70,(channels-1)<<4,i]);
    frame.writeUInt16BE(Math.min(block,count-i*block)-1,5);
    frame[7]=crc(frame.subarray(0,7),8,7);
    frame.writeUInt16BE(crc(frame.subarray(0,-2),16,0x8005),frame.length-2);
    parts.push(frame);
  }
  const file=Buffer.concat(parts);
  return {id,mime:'audio/flac',file,size:file.length,
    audio:{sample_rate:rate,channels,bits,duration:count/rate}};
}

const contexts=[],timers=new Set();
class Context{
  constructor({sampleRate}){
    this.sampleRate=Context.forceRate||sampleRate;
    this.currentTime=0;
    this.state='suspended';
    this.nodes=[];
    this.resumes=0;
    this.events=[];
    this.destination={};
    contexts.push(this);
  }
  resume(){
    this.resumes++;
    this.state='running';
    return Context.resumeResult;
  }
  close(){this.state='closed';}
  createGain(){
    const gain={
      cancelScheduledValues:t=>{this.events=this.events.filter(e=>e.t<t);},
      setValueAtTime:(v,t)=>{this.events.push({v,t});}
    };
    this.output={gain,connect:to=>assert.equal(to,this.destination),disconnect:()=>{this.released=true;}};
    return this.output;
  }
  level(at){return this.events.filter(e=>e.t<=at).at(-1)?.v;}
  createBuffer(channels,length,rate){
    assert.equal(rate,this.sampleRate);
    return {length,channels,getChannelData:c=>{
      assert(c<channels);
      return {set:data=>assert.equal(data.length,length)};
    }};
  }
  createBufferSource(){
    const ctx=this;
    return {
      connect(to){assert.equal(to,ctx.output);this.live=true;},
      disconnect(){this.live=false;},
      start(at,offset){
        assert.equal(offset,0);
        assert(at>=ctx.currentTime);
        this.at=at;
        this.end=at+this.buffer.length/ctx.sampleRate;
        this.fire=this.onended;
        ctx.nodes.push(this);
      },
      stop(){this.stopped=true;this.fire();} // simulate an already posted ended callback
    };
  }
  live(){return this.nodes.filter(n=>n.live);}
  async to(t,{ended=true,tick=true}={}){
    assert(t>=this.currentTime);
    this.currentTime=t;
    if(ended)for(const n of this.live())if(n.end<=t)n.fire();
    if(tick)for(const run of [...timers])run();
    await flush();
  }
}
function rig(continuous){
  const r={reads:[],hints:[],moves:[],errors:[],ticks:0,ends:0,routes:[],played:[]};
  r.engine=continuous({
    played(item,play,span,from,duration,age){r.played.push({item,play,span,from,duration,age});},
    route(ctx,output){
      r.routes.push('attach');
      return {input:output,silence:()=>r.routes.push('mute'),
        reset:()=>r.routes.push('reset'),close:()=>r.routes.push('close')};
    },
    next:()=>r.next,
    warm:item=>r.hints.push(item),
    async read(item,signal){
      assert(!signal.aborted);
      r.reads.push({item,signal});
      await r.wait?.(item);
      return async(start,end,token)=>{
        assert.equal(signal,token);
        assert(!signal.aborted);
        return item.file.subarray(start,end);
      };
    },
    advance:item=>{r.moves.push(item);return r.join?.(item);},
    fail:(error,seconds,cursor)=>{r.cursor=cursor;r.errors.push({error,seconds});},
    end:()=>r.ends++,
    tick:()=>r.ticks++
  });
  return r;
}
function frames(ctx){
  return ctx.live().reduce((total,node)=>total+node.buffer.length,0);
}
// Compare exact binary fractions, independent of the player's conversion.
// The chosen timestamp must reach the frame and its predecessor must not.
function checkStart(at,frame,rate){
  const bytes=Buffer.alloc(8);
  bytes.writeDoubleBE(at);
  const word=bytes.readBigUInt64BE();
  function reaches(bits){
    const significand=(1n<<52n)|(bits&((1n<<52n)-1n));
    const target=BigInt(frame)<<(1075n-(bits>>52n));
    return significand*BigInt(rate)>=target;
  }
  assert(reaches(word)&&!reaches(word-1n),'wrong source time for frame '+frame+' at '+rate);
}
function contiguous(nodes,rate){
  let start=Math.round(nodes[0].at*rate);
  for(const node of nodes){
    assert(Math.abs(node.at*rate-start)<1e-7,'gap or overlap');
    checkStart(node.at,start,rate);
    start+=node.buffer.length;
  }
}
// A seek near the FLAC frame limit must keep the device clock separate
// from the position in the recording, even after days of playback.
async function longSeek(rolling){
  const frames=2**36-1,entry={first:0,count:frames};
  for(const rate of [8000,44100,48000,96000,192000]){
    const ctx=new Context({sampleRate:rate}),errors=[];
    ctx.currentTime=7*86400+1/rate;
    async function* open(item,index,offset){
      assert.equal(offset,frames-33);
      yield {planes:[new Float32Array(33)],frames:33};
    }
    const layout={rate,frames,channels:1,entries:[entry]};
    let tail;
    const link={scheduled:time=>{tail=time;}};
    const clock=rolling(ctx,layout,ctx.createGain(),()=>{},open,e=>errors.push(e),()=>{},link);
    clock.skip((frames-33)/rate);
    clock.play();
    await flush();
    assert.deepEqual(errors,[]);
    assert.equal(ctx.nodes.length,1);
    const first=Math.ceil((ctx.currentTime+.025)*rate);
    assert.equal(link.at,first/rate);
    assert.equal(tail,(first+33)/rate);
    checkStart(ctx.nodes[0].at,first,rate);
    assert.equal(ctx.nodes[0].buffer.length,33);
    clock.close();
    ctx.close();
  }
}
async function single(continuous){
  const r=rig(continuous),e=r.engine,a=row('a',96000,192000,1,24);
  e.stop();
  e.volume(.4);
  e.lease(2);
  for(const invalid of [null,{...a,mime:'audio/mpeg'},{...a,size:42},
    {...a,audio:{...a.audio,bits:32}},{...a,audio:{...a.audio,duration:0}}]){
    assert.equal(e.start(invalid),false);
    assert(!e.active);
  }
  for(const sample_rate of [0,-1,7999,48000.5,192001,Infinity,NaN])
    assert.equal(e.start({...a,audio:{...a.audio,sample_rate}}),false);
  Context.forceRate=48000;
  assert.equal(e.start(a),false);
  assert.equal(contexts.at(-1).state,'closed');
  Context.forceRate=0;
  r.next=row('b',96000,192000,2,24);
  assert.equal(e.start(a,.125),true);
  const ctx=contexts.at(-1);
  assert.equal(ctx.resumes,1,'resume must run inside start');
  assert(e.active&&!e.paused&&!e.transitioning);
  assert.equal(e.item,a);
  assert.equal(e.seconds,.125);
  assert.equal(ctx.level(1),.4);
  assert.equal(ctx.level(2),0);
  await flush();
  assert.equal(ctx.sampleRate,192000);
  assert.equal(ctx.nodes[0].buffer.channels,1);
  assert.equal(frames(ctx),72000);
  assert.equal(r.reads.length,1);
  assert.equal(r.played.length,0,'scheduling is not playback');
  await ctx.to(ctx.nodes[0].at+.125,{tick:false});
  e.drain(); // a mode change before the next clock tick
  assert.equal(r.played.length,1);
  await ctx.to(ctx.currentTime);
  assert.equal(r.played.length,1,'the next tick must not recount drained frames');
  assert.equal(r.played[0].from,.125);
  assert.equal(r.played[0].duration,.125);
  assert.equal(r.ticks,1);
  assert.equal(e.seconds,.25);
  await ctx.to(ctx.nodes[0].end);
  assert.equal(r.ends,1);
  assert(!e.active&&ctx.released);
  assert.equal(ctx.state,'closed');
  assert.deepEqual(r.moves,[]);
  assert.deepEqual(r.errors,[]);
  e.stop();
}
async function joins(continuous,rate,bits,middle=bits){
  const r=rig(continuous),e=r.engine;
  const [a,b,c]=[rate+13,rate-17,rate+37].map((n,i)=>row(i,n,rate,2,i===1?middle:bits));
  r.next=b;
  assert(e.start(a));
  const ctx=contexts.at(-1);
  await flush();
  const first=ctx.nodes[3];
  assert.equal(frames(ctx),2*rate-4);
  assert.deepEqual(r.hints,[b]);
  assert(!e.adopt(b));
  await ctx.to(first.at-1/rate);
  assert.equal(e.item,a);
  assert.deepEqual(r.moves,[]);
  await ctx.to(first.at,{ended:false}); // timer wins, with old ended events still pending
  assert.deepEqual(r.moves,[b]);
  assert(e.transitioning&&e.item===b&&e.seconds===0);
  assert(!e.adopt(c));
  assert(!e.adopt({...b,audio:{...b.audio,bits:40-b.audio.bits}}),
    'a changed depth cannot replace an already prepared occurrence');
  r.next=c;
  e.refresh();
  await ctx.to(first.at+.125);
  assert.equal(r.reads.length,2);
  assert.equal(ctx.nodes.length,5);
  const before=e.seconds;
  assert.equal(r.played.at(-1).item,b,'audible before the join reply');
  assert(Math.abs(r.played.at(-1).duration-.125)<=1/rate);
  assert(e.adopt({...b}));
  assert(!e.transitioning&&!e.adopt(b));
  await flush();
  assert.equal(e.seconds,before);
  assert.equal(r.reads.length,3);
  assert(!first.stopped);
  const second=ctx.nodes[5];
  assert(second.at>ctx.currentTime);
  await ctx.to(second.at-1/rate);
  assert.deepEqual(r.moves,[b]);
  await ctx.to(second.at+1e-10);
  assert.deepEqual(r.moves,[b,c]);
  assert(e.transitioning&&e.item===c&&e.seconds===0);
  // Repeat the same id and acknowledge inline, without re-entering this join.
  r.next=c;
  r.join=item=>{r.next=null;assert(e.adopt(item));};
  assert(e.adopt(c));
  await flush();
  const third=ctx.nodes[8];
  await ctx.to(third.at+1e-10);
  assert.deepEqual(r.moves,[b,c,c]);
  assert(!e.transitioning);
  contiguous(ctx.nodes,rate);
  await ctx.to(ctx.nodes.at(-1).end+1e-10);
  const totals=new Map();
  for(const {play,duration,from} of r.played){
    const frames=totals.get(play)||0;
    assert.equal(Math.round(from*rate),frames);
    totals.set(play,frames+Math.round(duration*rate));
  }
  assert.deepEqual([...totals.values()],[rate+13,rate-17,rate+37,rate+37]);
  assert.equal(r.ends,1);
  assert.deepEqual(r.errors,[]);
  assert(!e.active);
}
async function longQueue(continuous){
  const r=rig(continuous),e=r.engine,rate=44100;
  const queue=[7*rate+11,13*rate-3,8*rate+27].map((count,i)=>row(i,count));
  const [a,b,c]=queue;
  r.next=b;
  r.join=item=>{
    r.next=item===b?c:null;
    assert(e.adopt(item));
  };
  e.start(a);
  await flush();
  const ctx=contexts.at(-1);
  assert.deepEqual(r.hints,[b]);
  assert.equal(r.reads.length,1);
  for(let i=0;i<80&&e.active;i++){
    assert(frames(ctx)<=6*rate);
    const first=ctx.live()[0];
    assert(first,'missed refill');
    await ctx.to(first.end+1e-10);
  }
  contiguous(ctx.nodes,rate);
  assert.equal(ctx.nodes.reduce((sum,n)=>sum+n.buffer.length,0),28*rate+35);
  assert.deepEqual(r.reads.map(o=>o.item),queue);
  assert.deepEqual(r.moves,[b,c]);
  assert.deepEqual(r.errors,[]);
  assert.equal(r.ends,1);
}
async function edits(continuous){
  const r=rig(continuous),e=r.engine;
  const a=row('a',5*44100),b=row('b',3*44100),c=row('c'),d=row('d');
  r.next=b;
  e.start(a);
  await flush();
  const ctx=contexts.at(-1),initial=ctx.nodes.slice(0,10),obsolete=ctx.nodes.slice(10);
  assert.equal(frames(ctx),6*44100);
  r.next={...b};
  e.refresh();
  await flush();
  assert.equal(r.reads.length,2);
  assert.equal(ctx.nodes.length,12);
  const held=gate();
  r.wait=item=>item===c?held.promise:null;
  r.next=c;
  e.refresh();
  assert(r.reads[1].signal.aborted);
  assert(obsolete.every(n=>n.stopped&&!n.live));
  assert.deepEqual(ctx.live(),initial);
  await flush();
  r.next=d;
  e.refresh();
  assert(r.reads[2].signal.aborted);
  held.release();
  await flush();
  for(const n of obsolete)n.fire();
  assert.equal(frames(ctx),6*44100);
  assert.equal(ctx.nodes.length,14);
  assert.equal(r.hints.at(-1),d);
  assert(!r.reads[0].signal.aborted);
  await ctx.to(ctx.nodes[12].at+1e-10);
  assert.deepEqual(r.moves,[d]);
  r.next=b;
  assert(e.adopt(d));
  await flush();
  assert.equal(frames(ctx),4*44100);
  r.next=null;
  e.refresh();
  assert.equal(frames(ctx),44100);
  assert.equal(r.hints.at(-1),null);
  await ctx.to(ctx.live().at(-1).end);
  assert.equal(r.ends,1);
  assert.deepEqual(r.errors,[]);
}
async function late(continuous){
  const r=rig(continuous),e=r.engine,held=gate(),a=row('a'),b=row('b'),c=row('c');
  r.wait=item=>item===b?held.promise:null;
  r.next=b;
  e.start(a);
  const ctx=contexts.at(-1);
  await flush();
  await ctx.to(10);
  assert(e.active&&!e.transitioning&&e.item===a);
  assert.equal(r.ends,0);
  assert.equal(e.seconds,1);
  held.release();
  await flush();
  const entry=ctx.live()[0];
  assert(entry.at>10);
  await ctx.to(entry.at-1/44100);
  assert.deepEqual(r.moves,[]);
  assert.equal(e.item,a);
  await ctx.to(entry.at);
  assert.deepEqual(r.moves,[b]);
  r.next=c;
  await ctx.to(20); // the successor drains before the server answers
  assert(e.active&&e.transitioning);
  assert.equal(r.reads.length,2);
  assert.equal(r.ends,0);
  assert(e.adopt(b));
  await flush();
  assert(ctx.live()[0].at>20);
  await ctx.to(ctx.live()[0].at);
  assert.deepEqual(r.moves,[b,c]);
  e.stop(); // rejected transition
  assert(!e.adopt(c)&&!e.active);
  assert.equal(ctx.live().length,0);
  assert.deepEqual(r.errors,[]);
}
async function controls(continuous){
  const r=rig(continuous),e=r.engine,a=row('a'),b=row('b'),c=row('c');
  r.next=b;
  e.start(a);
  await flush();
  const ctx=contexts.at(-1);
  await ctx.to(ctx.nodes[0].at+.25);
  e.pause();
  assert(e.active&&e.paused&&e.seconds===.25);
  assert.deepEqual(r.routes,['attach','mute']);
  assert.equal(frames(ctx),0);
  assert(r.reads.every(o=>o.signal.aborted));
  assert.equal(r.hints.at(-1),null);
  await ctx.to(4);
  assert.equal(e.seconds,.25);
  r.next=c;
  e.refresh();
  e.seek(.75);
  assert(e.paused&&e.seconds===.75);
  e.resume();
  await flush();
  assert.equal(ctx.live()[0].buffer.length,44100/4);
  assert.equal(frames(ctx),44100*1.25);
  assert.equal(ctx.resumes,2);
  const held=gate();
  r.wait=()=>held.promise;
  e.seek(.5);
  await flush();
  assert.equal(ctx.live().length,0);
  r.wait=null;
  e.seek(.25);
  held.release();
  await flush();
  assert.equal(frames(ctx),44100*1.75);
  assert.deepEqual(r.routes,['attach','mute','reset','reset','reset']);
  const boundary=ctx.live()[2].at;
  await ctx.to(boundary+.12,{ended:false,tick:false});
  // A control beats both the timer and the posted ended callback.
  assert(e.item===c&&e.transitioning&&e.seconds===.12);
  e.pause();
  assert.deepEqual(r.moves,[c]);
  assert(e.active&&e.paused&&e.transitioning&&e.seconds===.12);
  assert.deepEqual(r.played.map(p=>[p.item.id,p.from,p.duration]),[
    ['a',0,.25],['a',.25,.75],['c',0,.12]
  ],'seeks, held reads and paused time must not advance history');
  assert.equal(r.played[0].play,r.played[1].play);
  assert.notEqual(r.played[0].play,r.played[2].play);
  e.seek(.5);
  r.next=b;
  e.resume();
  await flush();
  assert.equal(frames(ctx),44100/2);
  assert(e.adopt(c));
  await flush();
  assert.equal(frames(ctx),1.5*44100);
  e.stop();
  for(const n of ctx.nodes)n.fire();
  assert.equal(ctx.live().length,0);
  assert.deepEqual(r.moves,[c]);
  assert.deepEqual(r.errors,[]);
  assert.equal(r.ends,0);
}
async function loss(continuous){
  const r=rig(continuous),e=r.engine,a=row('a'),b=row('b');
  r.next=b;
  e.volume(.75);
  e.lease(.5);
  e.start(a);
  const ctx=contexts.at(-1);
  await flush();
  await ctx.to(.25);
  e.volume(.3);
  assert.equal(ctx.level(.49),.3);
  assert.equal(ctx.level(.5),0);
  e.lease(1);
  assert.equal(ctx.level(1),.3);
  assert.equal(ctx.level(1.25),0);
  e.lease(Infinity);
  assert.equal(ctx.level(100),.3);
  e.lease(0);
  assert.equal(ctx.level(.25),0);
  e.volume(1);
  assert.equal(ctx.level(.25),0);
  await ctx.to(3);
  assert.deepEqual(r.moves,[]);
  e.lease(0);
  e.lease(Infinity);
  await flush();
  assert.deepEqual(r.moves,[],'renewal must not count a muted track');
  assert.equal(r.played.length,1,'no rendered intervals beyond lease');
  assert(Math.abs(r.played[0].duration-(.25-ctx.nodes[0].at))<=1/44100);
  assert(ctx.live()[0].at>3);
  await ctx.to(ctx.live()[0].at);
  assert.deepEqual(r.moves,[b]);
  e.stop();
  e.start(a);
  const device=contexts.at(-1);
  await flush();
  await device.to(device.nodes[0].at+.38);
  const stale=device.onstatechange;
  device.state='interrupted';
  stale();
  assert(!e.active&&device.released&&device.live().length===0);
  assert.equal(r.errors.length,1);
  assert.equal(r.errors[0].seconds,.38);
  assert(r.errors[0].error instanceof Error);
  e.start(b);
  stale();
  await flush();
  assert(e.active);
  e.pause();
  const paused=contexts.at(-1);
  paused.state='interrupted';
  paused.onstatechange();
  assert(e.active&&e.paused);
  e.stop();
  assert.equal(r.errors.length,1);
  assert.equal(r.ends,0);
}
async function failures(continuous){
  const r=rig(continuous),e=r.engine,a=row('a'),b=row('b');
  const cross=rig(continuous);
  cross.next=b;
  cross.engine.start(a);
  await flush();
  const device=contexts.at(-1);
  device.currentTime=device.nodes[2].at+.125;
  device.state='interrupted';
  device.onstatechange();
  assert(cross.cursor.unannounced&&cross.cursor.item===b);
  assert.equal(cross.errors[0].seconds,Math.round(.125*44100)/44100);
  const error=Error('expired read'),held=gate();
  r.wait=async item=>{if(item===a){await held.promise;throw error;}};
  assert(e.start(a,.25));
  await flush();
  e.stop();
  e.start(b,.38);
  held.release();
  await flush();
  assert.equal(e.item,b);
  assert.deepEqual(r.errors,[]);
  e.start(a,.5);
  await flush();
  assert(!e.active);
  assert.deepEqual(r.errors,[{error,seconds:.5}]);
  r.wait=null;
  a.file[49]^=1; // first frame header CRC
  r.next=a;
  e.start(b);
  const ctx=contexts.at(-1);
  await flush();
  assert.equal(r.errors.length,1,'speculation must not interrupt good audio');
  assert.equal(frames(ctx),44100);
  await ctx.to(2);
  assert.equal(r.errors.length,2);
  assert.equal(r.errors[1].seconds,1);
  assert.deepEqual(r.moves,[]);
  assert.equal(r.ends,0);
  // A bad later frame may follow a fully validated and audible block.
  // The fallback position belongs to the new track, after that block.
  const bad=row('bad');
  bad.file[bad.file.length-1]^=1;
  r.next=bad;
  r.join=item=>{r.next=null;assert(e.adopt(item));};
  e.start(b);
  const partial=contexts.at(-1);
  await flush();
  assert.equal(frames(partial),44100*1.5);
  await partial.to(partial.nodes[2].at);
  assert.deepEqual(r.moves,[bad]);
  await partial.to(partial.nodes[2].end);
  assert.equal(r.errors[2].seconds,.5);
  assert(!e.active);
  Context.resumeResult=Promise.reject(error);
  assert(e.start(b,.25));
  await flush();
  assert(!e.active);
  assert.deepEqual(r.errors[3],{error,seconds:.25});
  const unlock=gate();
  Context.resumeResult=unlock.promise;
  assert(e.start(b,.25));
  e.pause();
  unlock.release();
  await flush();
  assert(e.active&&e.paused&&!contexts.at(-1).nodes.length);
  Context.resumeResult=null;
  e.resume();
  await flush();
  assert.equal(frames(contexts.at(-1)),44100*.75);
  e.stop();
}
// A single silent LPC frame with a full warm-up partition. Exercise the
// decoder through the same range interface and reject adjacent invalid cases.
async function legacyPartition(queuePlan,blocks){
  const t=row('legacy',64,44100,1);
  const header=t.file.subarray(0,50);
  async function decode(partitionOrder,damage=false,fixed=false){
    const bits=[];
    const put=(width,value)=>{for(let i=width-1;i>=0;i--)bits.push((value>>>i)&1);};
    if(fixed){
      put(8,24); // FIXED order 4, sixteen partitions of four
      for(let i=0;i<4;i++)put(16,0);
      put(2,0);put(4,partitionOrder);
      for(let part=0;part<16;part++){
        put(4,0);
        if(part)put(4,15);
      }
    }else{
      put(8,126); // LPC order 32
      for(let i=0;i<32;i++)put(16,0);
      put(4,0);put(5,0); // one-bit coefficients, no shift
      for(let i=0;i<32;i++)put(1,0);
      put(2,0);put(4,partitionOrder);
      put(4,6); // read even though there are no residuals in the first partition
      // Include every parameter even for the invalid shorter partition.
      // Rejection must come from the span guard, not a truncated payload.
      if(partitionOrder===2)put(4,0);
      put(4,0);
      for(let i=0;i<16;i++)put(1,1);
      if(partitionOrder===2)put(4,0);
      for(let i=0;i<16;i++)put(1,1);
    }
    const bytes=Buffer.alloc(Math.ceil(bits.length/8)+2);
    bits.forEach((b,i)=>{bytes[i>>3]|=b<<(7-(i&7));});
    const data=Buffer.concat([header,bytes]);
    data.writeUInt16BE(crc(data.subarray(42,-2),16,0x8005)^Number(damage),data.length-2);
    const layout=queuePlan([{...t,size:data.length}]);
    let count=0;
    for await(const chunk of blocks(layout,layout.entries[0],async(a,b)=>data.subarray(a,b),
        0,new AbortController().signal)){
      assert(chunk.planes[0].every(v=>v===0));
      count+=chunk.frames;
    }
    return count;
  }
  assert.equal(await decode(1),64);
  await assert.rejects(decode(1,true),/Invalid/);
  await assert.rejects(decode(2),/Invalid/);
  await assert.rejects(decode(4,false,true),/Invalid/);
}
// stop() also replays an already posted event in this rig. A cancelled
// source must not release a second share of the common playback window.
async function retiredCredit(rolling){
  const rate=48000,count=12000,ctx=new Context({sampleRate:rate});
  const budget={queued:0},entry={first:0,count};
  async function* open(){
    yield {frames:count,planes:[new Float32Array(count),new Float32Array(count)]};
  }
  const clock=rolling(ctx,{rate,channels:2,frames:count,entries:[entry]},ctx.createGain(),
    ()=>assert.fail('cancelled end'),open,assert.fail,()=>{},{budget,scheduled(){}});
  clock.play();
  await flush();
  assert.equal(budget.queued,count);
  clock.close();
  ctx.nodes[0].fire();
  assert.equal(budget.queued,0,'late cancellation credit');
  // A history observer may close the clock on its final drain or while
  // settling a previous completion. Neither path can reclaim credit twice.
  for(const blocks of [1,2]){
    const frames=count*blocks,first=ctx.nodes.length;
    async function* audio(){for(let i=0;i<blocks;i++)yield* open();}
    const active=rolling(ctx,{rate,channels:2,frames,entries:[{first:0,count:frames}]},ctx.output,
      ()=>assert.fail('retired during drain'),audio,assert.fail,()=>{},
      {budget,scheduled(){},drain(){active.close();}});
    active.play();
    await flush();
    assert.equal(budget.queued,frames);
    for(const node of ctx.nodes.slice(first)){
      ctx.currentTime=node.end-126/rate;
      node.fire();
    }
    assert.equal(budget.queued,0,'reentrant cancellation credit');
  }
  ctx.close();
}

// onended can arrive before currentTime crosses the last sample. A single
// stale clock read must neither lose the tail nor authorize future credit.
async function earlyHistory(continuous){
  for(const rate of [44100,48000,96000,192000]){
    const n=rate/4,a=row('repeat',n,rate),first=Math.ceil(.025*rate),tail=first+n;
    const frames=r=>r.played.reduce((sum,p)=>sum+Math.round(p.duration*rate),0);
    for(const lag of [0,1,17,127]){
      for(const change of ['end','next','pause','mute','expire','interrupt','stop']){
        const r=rig(continuous),e=r.engine;
        if(change==='next'){
          r.next=a;
          r.join=item=>{r.next=null;assert(e.adopt(item));};
        }
        assert(e.start(a));
        await flush();
        const ctx=contexts.at(-1),old=ctx.nodes[0];
        ctx.currentTime=(tail-lag)/rate;
        old.fire();
        assert.equal(frames(r),n-lag,'receipt is not elapsed time');
        if(lag)assert.equal(r.ends,0,'premature terminal end');
        if(change==='pause')e.pause();
        if(change==='mute')e.volume(0);
        if(change==='expire')e.lease(0);
        if(change==='stop')e.stop();
        if(change==='interrupt'&&e.active){
          ctx.currentTime=tail/rate;
          ctx.state='interrupted';
          ctx.onstatechange();
        }
        await ctx.to((tail+23)/rate);
        if(change==='pause'&&e.active)e.resume();
        if(change==='mute')e.volume(1);
        if(change==='expire')e.lease(1);
        await flush();
        old.fire();
        e.drain();
        e.drain();
        if(change==='next'){
          assert.equal(frames(r),n+23,'duplicate handoff');
          assert.deepEqual(r.moves,[a]);
          assert.notEqual(r.played[0].play,r.played.at(-1).play);
          assert.equal(r.played.at(-1).from,0);
        }else if(change==='end'){
          assert.equal(frames(r),n,'terminal tail');
          assert.equal(r.ends,1);
        }else assert.equal(frames(r),n-lag,change);
        e.stop();
      }
    }
    // A render quantum crosses the handoff between the last drain and the
    // promotion decision. Deliver the prior callback a second time too.
    const r=rig(continuous),e=r.engine;
    r.next=a;
    r.join=item=>{r.next=null;assert(e.adopt(item));};
    assert(e.start(a));
    await flush();
    const ctx=contexts.at(-1);
    let reads=0;
    Object.defineProperty(ctx,'currentTime',{configurable:true,
      get:()=>(++reads<=2?tail-17:tail+1)/rate});
    ctx.nodes[0].fire();
    Object.defineProperty(ctx,'currentTime',{value:(tail+1)/rate,writable:true});
    await ctx.to(ctx.currentTime);
    ctx.nodes[0].fire();
    e.drain();
    assert.equal(frames(r),n+1,'consistent clock on advance');
    e.stop();

    // The final block can complete before its predecessor. Reopening a
    // gate cannot turn frames already completed while muted into a play.
    for(const mute of [true,false])for(const reversed of [false,true]){
      const q=rig(continuous),p=q.engine;
      if(mute)p.volume(0);else p.lease(0);
      assert(p.start(row('muted',rate/2+33,rate)));
      await flush();
      const out=contexts.at(-1),last=first+rate/2+33;
      out.currentTime=(last-90)/rate;
      out.nodes[1].fire();
      if(reversed)out.nodes[0].fire();
      if(mute)p.volume(1);else p.lease(1);
      await out.to((last+1)/rate);
      assert.equal(frames(q),0,mute?'muted completion':'expired completion');
      p.stop();
    }
    // A lease can reopen after advance and withdrawal. The gain event
    // itself bounds the first eligible frame, even across a render step.
    const q=rig(continuous),p=q.engine;
    p.lease(0);
    assert(p.start(a));
    await flush();
    const out=contexts.at(-1);
    let elapsed=0;
    Object.defineProperty(out,'currentTime',{configurable:true,
      get:()=>(first+(++elapsed<=2?17:113))/rate});
    p.lease(1);
    Object.defineProperty(out,'currentTime',{value:tail/rate,writable:true});
    out.nodes[0].fire();
    await out.to(tail/rate);
    assert.equal(q.ends,1);
    assert.equal(frames(q),n-113,'no credit before the actual renewal');
  }
  // Reject an older asynchronous acknowledgement while a second copy
  // of the same item is awaiting adoption. Only the live copy can accrue.
  const rate=48000,item=row('same',12000,rate);
  const r=rig(continuous),e=r.engine;
  let rejectOld;
  r.next=item;
  r.join=()=>new Promise((_,reject)=>{rejectOld=reject;});
  assert(e.start(item));
  await flush();
  const ctx=contexts.at(-1);
  await ctx.to(ctx.nodes[1].at);
  assert(e.adopt(item));
  await flush();
  r.join=null;
  await ctx.to(ctx.nodes[2].at);
  assert(e.transitioning);
  rejectOld(Error('superseded'));
  ctx.nodes[0].fire();
  ctx.nodes[1].fire();
  await flush();
  assert.deepEqual(r.errors,[]);
  assert(e.active&&e.transitioning);
  r.next=null;
  assert(e.adopt(item));
  await ctx.to(ctx.nodes[2].at+.05);
  e.seek(.125);
  await flush();
  const current=ctx.nodes.at(-1);
  ctx.nodes[2].fire();
  await ctx.to(current.at+.05);
  e.stop();
  current.fire();
  e.drain();
  assert.equal(new Set(r.played.map(p=>p.play)).size,3);
  assert.deepEqual(r.played.map(p=>[p.from,p.duration]),[[0,.25],[0,.25],[0,.05],[.125,.05]]);
}

async function run(){
  const source=fs.readFileSync(path.join(__dirname,'../web/gapless.js'),'utf8');
  const {continuous,queuePlan,blocks,rolling}=await import('data:text/javascript;base64,'+Buffer.from(source).toString('base64'));
  await legacyPartition(queuePlan,blocks);
  globalThis.AudioContext=Context;
  globalThis.performance={now:()=>0};
  globalThis.setInterval=(run,ms)=>{assert.equal(ms,100);timers.add(run);return run;};
  globalThis.clearInterval=run=>timers.delete(run);
  await longSeek(rolling);
  await single(continuous);
  await joins(continuous,44100,16);
  await joins(continuous,192000,24);
  await joins(continuous,44100,24,16);
  await joins(continuous,44100,16,24);
  await longQueue(continuous);
  await edits(continuous);
  await late(continuous);
  await retiredCredit(rolling);
  await earlyHistory(continuous);
  await controls(continuous);
  await loss(continuous);
  await failures(continuous);
  assert.equal(timers.size,0);
  assert(contexts.every(ctx=>ctx.state==='closed'&&!ctx.live().length));
  console.log('Automatic FLAC passed successive joins, edits, late reads, controls, device loss and leases');
}
run().catch(error=>{console.error(error);process.exitCode=1;});
