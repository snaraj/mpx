'use strict';
// No media, decoder, browser, or audio device. Identify empty test planes by
// their backing allocation so joins and resumed offsets can be checked exactly.
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const root=path.resolve(__dirname,'..');
const flush=()=>new Promise(resolve=>setImmediate(resolve));
function gate(){
  let release;
  const promise=new Promise(resolve=>{release=resolve;});
  return {promise,release};
}
async function load(){
  const source=fs.readFileSync(path.join(root,'web/gapless.js'),'utf8');
  return import('data:text/javascript;base64,'+Buffer.from(source).toString('base64'));
}

const rate=44100,half=rate/2;
const tags=new WeakMap();
function block(first,frames){
  const planes=[0,1].map(channel=>{
    const plane=new Float32Array(frames);
    tags.set(plane.buffer,{first,channel});
    return plane;
  });
  return {planes,frames};
}
async function* blocks(entry,index,offset){
  for(let pos=offset;pos<entry.count;pos+=half)
    yield block(entry.first+pos,Math.min(half,entry.count-pos));
}
function rig(rolling,counts,read=blocks){
  let frames=0;
  const entries=counts.map(count=>{
    const first=frames;
    frames+=count;
    return {first,count};
  });
  const layout={frames,entries,rate,channels:2};
  const nodes=[],opens=[],errors=[],waits=[],target={};
  let ends=0;
  const context={
    sampleRate:rate,currentTime:0,
    createBuffer(channels,length,hz){
      assert.equal(hz,rate);
      assert.equal(channels,2);
      return {length,getChannelData(channel){
        return {set:plane=>{
          const tag=tags.get(plane.buffer);
          assert.equal(tag.channel,channel);
          assert.equal(plane.length,length);
          assert.equal(plane.byteOffset,0);
          if(channel===0)this.first=tag.first;
          else assert.equal(this.first,tag.first);
        }};
      }};
    },
    createBufferSource(){
      return {
        connect(to){assert.equal(to,target);this.connected=true;},
        disconnect(){this.connected=false;},
        start(at,offset=0){
          assert.equal(offset,0);
          assert.ok(at>=context.currentTime);
          this.at=at;
          this.end=at+this.buffer.length/rate;
          this.started=context.currentTime;
          this.fire=this.onended;
          nodes.push(this);
        },
        stop(){
          assert.equal(this.onended,null);
          this.stopped=true;
          this.fire(); // An ended event was already posted before stop().
        }
      };
    }
  };
  function open(entry,index,offset,signal){
    assert.equal(entry,entries[index]);
    assert.ok(!signal.aborted);
    opens.push({index,offset,signal});
    return read(entry,index,offset,signal);
  }
  const clock=rolling(context,layout,target,()=>ends++,open,e=>errors.push(e),b=>waits.push(b));
  const live=()=>nodes.filter(n=>n.connected);
  async function advance(time){
    assert.ok(time>=context.currentTime);
    context.currentTime=time;
    for(const n of live())if(n.end<=time)n.fire();
    await flush();
  }
  return {clock,context,nodes,opens,errors,waits,layout,live,advance,get ends(){return ends;}};
}

async function joins(rolling){
  const r=rig(rolling,[7*rate+13,rate-17,11*rate+23,37]);
  const {clock,layout,nodes}=r,at=0.125;
  assert.ok(clock.paused);
  assert.equal(clock.play(at),undefined);
  clock.play();
  await flush();
  assert.equal(nodes.length,12);
  assert.equal(r.opens.length,1);
  let cursor=0;
  for(let i=0;cursor<layout.frames;i++){
    const n=nodes[i];
    assert.ok(n);
    assert.equal(n.buffer.first,cursor);
    assert.equal(n.at,at+cursor/rate);
    assert.ok(r.live().reduce((sum,v)=>sum+v.buffer.length,0)<=6*rate);
    cursor+=n.buffer.length;
    assert.equal(r.ends,0);
    if(cursor<layout.frames){
      const next=nodes[i+1];
      assert.ok(next.started<at+cursor/rate);
      const index=layout.entries.findIndex(e=>e.first===cursor);
      if(index>0){
        r.context.currentTime=at+(cursor-1)/rate;
        assert.equal(clock.location().index,index-1);
        r.context.currentTime=at+cursor/rate;
        assert.deepEqual(clock.location(),{index,entry:layout.entries[index],offset:0});
      }
    }
    await r.advance(n.end+1e-10);
  }
  assert.equal(cursor,layout.frames);
  assert.equal(r.ends,1);
  assert.ok(clock.paused);
  assert.equal(r.live().length,0);
  nodes.at(-1).fire();
  clock.play();
  assert.equal(r.ends,1);
  assert.deepEqual(r.waits,[]);
  assert.deepEqual(r.errors,[]);
}

async function controls(rolling){
  const r=rig(rolling,[rate+1,2*rate,10*rate]);
  const {clock,nodes,opens}=r;
  clock.play(0);
  await flush();
  await r.advance(1234/rate);
  clock.pause();
  assert.ok(clock.paused&&opens.every(o=>o.signal.aborted));
  assert.equal(r.live().length,0);
  await r.advance(20);
  assert.equal(clock.location().offset,1234);
  clock.play();
  await flush();
  assert.equal(r.live()[0].buffer.first,1234);
  clock.step(1);
  clock.seek(0.25);
  assert.equal(opens.at(-1).offset,half);
  await flush();
  assert.equal(r.live()[0].buffer.first,rate+1+half);
  clock.skip(-1);
  assert.equal(clock.location().offset,half+1);
  clock.seek(NaN);
  assert.equal(clock.location().offset,half+1);
  clock.pause();
  clock.seek(1);
  assert.equal(clock.location().offset,rate);
  clock.step(-1);
  assert.equal(clock.location().offset,0);
  clock.skip(200);
  assert.equal(clock.location().offset,10*rate-1);
  assert.equal(r.live().length,0);
  clock.play();
  await flush();
  assert.equal(r.live()[0].buffer.length,1);
  clock.close();
  for(const n of nodes)n.fire();
  clock.play();
  await flush();
  assert.equal(r.live().length,0);
  assert.equal(r.ends,0);
  assert.deepEqual(r.errors,[]);
  const next=rig(rolling,[rate]);
  next.clock.play();
  next.clock.step(1);
  await flush();
  assert.equal(next.ends,1);
  assert.ok(next.opens[0].signal.aborted);
}

async function rapid(rolling){
  const held=gate();
  let reads=0;
  const r=rig(rolling,[rate,rate],async function* (...args){
    if(++reads<=1000){
      await held.promise; // Ignore abort, then resolve or fail very late.
      if(args[1])throw Error('obsolete');
    }
    yield* blocks(...args);
  });
  const {clock,opens}=r;
  clock.play();
  for(let i=0;i<1000;i++){
    await flush();
    const old=opens.at(-1);
    if(i%2)clock.skip(-1);
    else clock.step(1);
    assert.ok(old.signal.aborted);
    assert.equal(clock.location().index,1-i%2);
    assert.equal(opens.length,i+2);
  }
  await flush();
  assert.equal(reads,1002);
  assert.equal(r.live().length,4);
  held.release();
  await flush();
  assert.equal(r.nodes.length,4);
  assert.deepEqual(r.errors,[]);
  assert.equal(r.ends,0);
  clock.close();
}

async function underrun(rolling,late){
  const held=gate(),eof=gate();
  const r=rig(rolling,[half,rate],async function* (...args){
    if(args[1])await held.promise;
    yield* blocks(...args);
    if(args[1])await eof.promise;
  });
  r.clock.play(0);
  await flush();
  assert.equal(r.opens.length,2);
  if(late)r.context.currentTime=12; // The ended event itself is delayed.
  else{
    await r.advance(half/rate);
    assert.deepEqual(r.waits,[true]);
    await r.advance(12);
  }
  assert.equal(r.ends,0);
  assert.equal(r.clock.location().index,1);
  assert.equal(r.clock.location().offset,0);
  held.release();
  await flush();
  assert.deepEqual(r.waits,[true,false]);
  assert.deepEqual(r.nodes.map(n=>n.buffer.first),[0,half,rate]);
  const resumed=r.nodes[1].at;
  assert.ok(resumed>=12);
  assert.equal(r.nodes[2].at,resumed+half/rate);
  await r.advance(resumed+0.25);
  assert.equal(r.clock.location().offset,rate/4);
  await r.advance(resumed+1);
  assert.equal(r.ends,0);
  eof.release();
  await flush();
  assert.equal(r.ends,1);
  assert.deepEqual(r.errors,[]);
}

async function reconnect(rolling){
  const pending=gate();
  let first=true;
  const r=rig(rolling,[rate],async function* (...args){
    if(!first)return yield* blocks(...args);
    first=false;
    yield block(0,half);
    await pending.promise;
    throw Error('disconnected');
  });
  r.clock.play(0);
  await flush();
  await r.advance(2);
  assert.deepEqual(r.waits,[true]);
  r.clock.pause();
  assert.ok(r.opens[0].signal.aborted);
  assert.deepEqual(r.waits,[true,false]);
  r.clock.play();
  await flush();
  assert.equal(r.opens[1].offset,half);
  assert.equal(r.live()[0].buffer.first,half);
  pending.release();
  await flush();
  assert.deepEqual(r.errors,[]);
  assert.equal(r.ends,0);
  await r.advance(3);
  assert.equal(r.ends,1);
}

async function cancelPreparation(rolling){
  const held=gate();
  const r=rig(rolling,[rate,rate],async function* (entry,index,offset){
    if(offset===0)await held.promise;
    yield* blocks(entry,index,offset);
  });
  r.clock.play();
  await flush();
  r.clock.seek(0.5);
  assert.ok(r.opens[0].signal.aborted);
  await flush();
  assert.equal(r.live()[0].buffer.first,half);
  assert.equal(r.opens.at(-1).index,1);
  await r.advance(1);
  assert.deepEqual(r.waits,[true]);
  r.clock.close();
  assert.ok(r.opens.at(-1).signal.aborted);
  held.release();
  await flush();
  assert.equal(r.nodes.length,1);
  assert.equal(r.ends,0);
  assert.deepEqual(r.errors,[]);
  assert.deepEqual(r.waits,[true,false]);
}

async function failures(rolling){
  const error=Error('read failed');
  async function* broken(){yield block(0,half);throw error;}
  for(const read of [
    broken,
    async function* (){yield block(0,half);},
    async function* (){yield block(0,rate+1);},
    async function* (){yield {planes:[],frames:half};},
    async function* (){yield block(0,0);}
  ]){
    const r=rig(rolling,[rate],read);
    r.clock.play();
    await flush();
    assert.equal(r.errors.length,1);
    if(read===broken)assert.equal(r.errors[0],error);
    assert.ok(r.clock.paused&&r.opens[0].signal.aborted);
    assert.equal(r.live().length,0);
    assert.equal(r.ends,0);
  }
  const r=rig(rolling,[rate]);
  const startError=Error('cannot start');
  r.context.createBufferSource=()=>({
    connect(){},disconnect(){},start(){throw startError;},
    stop(){assert.fail('unstarted source');}
  });
  r.clock.play();
  await flush();
  assert.deepEqual(r.errors,[startError]);
  assert.equal(r.ends,0);
}

async function run(){
  const {rolling}=await load();
  await joins(rolling);
  await controls(rolling);
  await rapid(rolling);
  await underrun(rolling,false);
  await underrun(rolling,true);
  await reconnect(rolling);
  await cancelPreparation(rolling);
  await failures(rolling);
  console.log('Rolling clock passed joins, bounded scheduling, controls, 1000 skips, underruns, reconnect and failures');
}
run().catch(error=>{console.error(error);process.exitCode=1;});
