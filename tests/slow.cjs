// Exercise real worker isolation across the 15 s lease and 30 s bridge timeout.
const {Bridge,attach,origin}=require('../tools/client.cjs');
const assert=require('node:assert/strict');
const delay=ms=>new Promise(resolve=>setTimeout(resolve,ms));

async function slowReader(browser,args){
  const program=`
import json, os, sys, time
sys.path.insert(0,os.getcwd())
from mpx import catalog
request=json.loads(sys.stdin.readline())
assert request['op']=='detail' and request.get('prepare') is True
time.sleep(31)
db=catalog.connect(sys.argv[1])
result=catalog.detail(db,request['track'],prepare=True)
print(json.dumps(dict(ok=True,result=result)),flush=True)
`;
  const db=args[args.indexOf('--db')+1];
  const bridge=new Bridge(args,{prepareCommand:[args[0],'-IB','-c',program,db]});
  const ctx=await browser.newContext({serviceWorkers:'block'});
  const check=async request=>{
    const reply=await bridge.call(request);
    assert(reply.ok);
    return reply.result;
  };
  try{
    await attach(ctx,bridge);
    const p=await ctx.newPage();
    p.setDefaultTimeout(8000);
    const errors=[];
    p.on('pageerror',e=>errors.push(e.message));
    await p.goto(origin);await p.waitForSelector('.tile');
    const first=(await check({op:'search'})).items[0];
    assert.equal(first.sha256,'');
    // A timed-out auxiliary worker must leave the main connection usable.
    const blocked=new Bridge(args,{prepareCommand:[args[0],'-IB','-c','import time;time.sleep(5)'],prepareMs:100});
    try{
      const before=await blocked.call({op:'state'});
      const proc=blocked.child;
      await assert.rejects(blocked.call({op:'detail',track:first.id,prepare:true}),/timeout/);
      assert.deepEqual(await blocked.call({op:'state'}),before);
      assert.equal(blocked.child,proc);
      assert.equal(blocked.preparing.size,0);
    }finally{blocked.close();}
    await p.evaluate(()=>{window.started=0;document.querySelector('audio').addEventListener('play',()=>window.started++);});
    await p.click('#play');
    const deadline=Date.now()+5000;
    while(!bridge.preparing.size&&Date.now()<deadline)await delay(25);
    assert.equal(bridge.preparing.size,1);
    const [key,pending]=bridge.preparing.entries().next().value;
    const started=await check({op:'state'}),pipe=bridge.child;
    assert(started.playing&&started.owner&&started.track===key);
    const result=pending.promise;
    await delay(16000);
    const state=await check({op:'state'});
    assert(state.playing&&state.owner===started.owner);
    const at=Date.now();
    await p.click('#toggle');
    let paused;
    do{
      await delay(50);
      paused=await check({op:'state'});
    }while(paused.playing&&Date.now()-at<3000);
    assert(!paused.playing&&Date.now()-at<3000);
    const moved=await check({op:'control',action:'take',client:'other',rev:paused.rev});
    assert.equal(moved.owner,'other');
    const keep=setInterval(()=>bridge.call({op:'state',client:'other'}).catch(()=>{}),2000);
    try{
      const reply=await result;
      assert(reply.ok&&reply.result.sha256.length===64);
      await delay(500);
      const end=await check({op:'state'});
      assert.equal(end.owner,'other');
      assert(!end.playing);
      assert.equal(bridge.child,pipe);
      assert.equal(await p.evaluate(()=>window.started),0);
      assert.deepEqual(errors,[]);
      assert.equal(bridge.preparing.size,0);
    }finally{clearInterval(keep);}
    console.log('Slow preparation preserved lease, pause, ownership, unrelated requests and timeout recovery');
  }finally{await ctx.close();bridge.close();}
}
module.exports={slowReader};
