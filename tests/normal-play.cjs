// Exercise regular playback against the real, disposable native catalog.
// The browser clock runs normally. Mute output and observe scheduling only.
'use strict';
const assert=require('node:assert/strict');
const {chromium}=require('playwright');
const {Bridge,attach,origin,childEnv}=require('../tools/client.cjs');
const args=process.argv.slice(2);
async function main(){
  assert.equal(args[1],'serve');
  const server=new Bridge(args),peer=new Bridge(args);
  const browser=await chromium.launch({headless:true,chromiumSandbox:true,env:childEnv(),
    args:['--mute-audio','--autoplay-policy=no-user-gesture-required','--disable-background-networking',
      '--host-resolver-rules=MAP * ~NOTFOUND']});
  const errors=[];
  async function open(transport){
    const ctx=await browser.newContext({serviceWorkers:'block'});
    await attach(ctx,transport);
    const p=await ctx.newPage();
    p.setDefaultTimeout(30_000);
    p.on('pageerror',e=>errors.push(e.name));
    await p.addInitScript(()=>{
      window.clocks=[];
      const Base=AudioContext;
      window.AudioContext=class extends Base{
        constructor(options){super(options);window.clocks.push(this);}
        createBufferSource(){
          const node=super.createBufferSource(),start=node.start.bind(node);
          node.start=(at,...rest)=>{
            start(at,...rest);
            this.count=(this.count??0)+1;
          };
          return node;
        }
      };
    });
    await p.goto(origin);
    await p.waitForSelector('#collection[aria-busy=false] .tile');
    assert.equal(await p.getByRole('button',{name:/gapless/i}).count(),0);
    return p;
  }
  const read=async()=>{const reply=await server.call({op:'state'});assert(reply.ok);return reply.result;};
  const wait=async pred=>{
    const deadline=Date.now()+9000;
    while(Date.now()<deadline){
      const room=await read();
      if(pred(room))return room;
      await new Promise(r=>setTimeout(r,80));
    }
    throw Error('Timed out waiting for shared playback');
  };
  const advancing=p=>p.waitForFunction(()=>{
    const button=document.getElementById('toggle');
    return button.dataset.output==='continuous'&&button.getAttribute('aria-label')==='Pause'&&
      clocks.at(-1)?.count>0&&Number(document.getElementById('seek').value)>0;
  });
  const seek=(p,percent)=>p.locator('#seek').evaluate((bar,n)=>{
    if(bar.disabled)throw Error('Seek was disabled');
    bar.value=n;
    for(const event of ['input','change'])bar.dispatchEvent(new Event(event,{bubbles:true}));
  },percent);
  try{
    const p=await open(server);
    const [a,b]=await p.locator('#tracks .track').evaluateAll(rows=>rows.map(r=>r.dataset.track));
    assert(a&&b&&a!==b);
    assert(!(await read()).track);
    await p.click('#play');
    await advancing(p);
    const first=await wait(room=>room.playing&&room.track===a);
    await seek(p,94);
    await wait(room=>room.track===a&&room.position_ms>20000);
    const second=await wait(room=>room.playing&&room.track===b);
    assert.equal(second.occurrence,first.occurrence+1);
    await p.waitForFunction(()=>Number(document.getElementById('seek').value)<40);
    await advancing(p);
    assert.equal(await p.evaluate(()=>clocks.length),1,'normal album join restarted the audio device');
    const ephemeral=await p.evaluate(async()=>{
      const store=await import('/local.js');
      return (await store.savedItems()).length+(await store.pendingItems()).length;
    });
    assert.equal(ephemeral,0,'ordinary playback created a download');
    const q=await open(peer);
    await q.waitForSelector('#device.remote');
    await q.click('#toggle');
    await wait(room=>!room.playing);
    await p.waitForSelector('#toggle[aria-label="Play"]');
    await q.click('#toggle');
    await advancing(p);
    await q.click('#device');
    await q.getByRole('button',{name:'Take over here'}).click();
    await wait(room=>room.playing&&room.owner!==first.owner);
    await p.waitForSelector('#device.remote');
    await p.waitForFunction(()=>clocks.every(c=>c.state==='closed'));
    await advancing(q);
    await q.click('#toggle');
    await wait(room=>!room.playing);
    await p.waitForSelector('#toggle[aria-label="Play"]');
    console.log('Standard Play, clock-preserving album join, remote pause, resume and handoff passed');
    await p.click('#download');
    await p.getByRole('button',{name:'Save album',exact:true}).click();
    await p.locator('#notice').filter({hasText:'2 tracks offline'}).waitFor();
    await p.click('#saved');
    await p.waitForSelector('#removeOffline');
    const before=await read();
    const reads=server.call.bind(server);
    let requested=0;
    server.call=async operation=>{
      if(['read','control'].includes(operation.op))requested++;
      throw Error('disconnected');
    };
    await p.click('#play');
    await advancing(p);
    const old=await p.textContent('#song'),n=await p.evaluate(()=>clocks.length);
    await seek(p,94);
    await p.waitForFunction(title=>document.getElementById('song').textContent!==title,old);
    await advancing(p);
    assert.equal(await p.evaluate(()=>clocks.length),n);
    await p.click('#toggle');
    await p.waitForSelector('#toggle[aria-label="Play"]');
    server.call=reads;
    assert.equal(requested,0);
    assert.deepEqual(await read(),before);
    assert.deepEqual(errors,[]);
    console.log('Saved album joined without a server, permanent changes or extra clocks');

    // A changed source can reject the first range after a successful
    // selection. Use the real media element and an independent room reader.
    const page=await peer.call({op:'search',query:'',limit:32});
    const wav=page.result.items.find(item=>item.mime==='audio/wav');
    assert(wav);
    await q.click('#list');
    const track=id=>q.locator('#collection .track[data-track="'+id+'"] > button');
    await track(a).last().click();
    const queued=await wait(room=>room.queue.includes(a));
    const range=peer.call.bind(peer),actions=[];
    let refuse=true,rejected=0;
    peer.call=async req=>{
      if(req.op==='control')actions.push(req.action);
      if(refuse&&req.op==='read'&&req.track===wav.id){
        rejected++;
        return {ok:false,error:'changed'};
      }
      return range(req);
    };
    await track(wav.id).first().click();
    const failed=await wait(room=>room.track===wav.id&&!room.playing);
    assert(rejected>0);
    assert.equal(failed.owner,queued.owner);
    assert.equal(failed.occurrence,queued.occurrence+1);
    assert.deepEqual(failed.queue,queued.queue);
    assert.equal(failed.position_ms??0,0);
    await q.locator('#notice').filter({hasText:'refresh the library'}).waitFor();
    await q.click('#toggle');
    await q.evaluate(()=>document.getElementById('audio').dispatchEvent(new Event('error')));
    refuse=false;
    await track(wav.id).first().click();
    await q.waitForFunction(()=>document.getElementById('audio').currentTime>0.1);
    const retry=await read();
    assert.equal(retry.occurrence,failed.occurrence+1);
    assert(retry.playing);
    assert.deepEqual(retry.queue,queued.queue);
    // An old event without a current media error must not stop a repeat.
    await q.evaluate(()=>document.getElementById('audio').dispatchEvent(new Event('error')));
    await q.waitForFunction(()=>document.getElementById('audio').currentTime>0.3);
    assert((await read()).playing);
    assert.deepEqual(actions.filter(a=>a!=='position'),['select','pause','select']);
    // play() may also reject a new occurrence without an element error.
    // Toggling the failed occurrence must not resubmit it.
    await q.evaluate(()=>{
      const audio=document.getElementById('audio');
      audio.play=()=>{
        delete audio.play;
        return Promise.reject(new DOMException('test','NotSupportedError'));
      };
    });
    await track(wav.id).first().click();
    const denied=await wait(room=>room.occurrence===retry.occurrence+1&&!room.playing);
    assert(await q.evaluate(()=>document.getElementById('audio').error===null));
    await q.click('#toggle');
    await track(wav.id).first().click();
    await q.waitForFunction(()=>document.getElementById('audio').currentTime>0.1);
    const final=await read();
    assert.equal(final.occurrence,denied.occurrence+1);
    assert(final.playing);
    assert.deepEqual(final.queue,queued.queue);
    assert.deepEqual(actions.filter(a=>a!=='position'),['select','pause','select','select','pause','select']);
    assert.deepEqual(errors,[]);
    console.log('Unavailable native recording paused once, kept the queue and recovered on explicit selection');
  }finally{await browser.close();server.close();peer.close();}
}
main().catch(e=>{console.error(String(e.stack).slice(0,440));process.exitCode=1;});
