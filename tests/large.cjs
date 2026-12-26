// Run with node tests/large.cjs. The route bridge serves local UI files and
// synthetic metadata only. No catalog, child service, media, or listener.
const assert = require('node:assert/strict');
const {chromium} = require('playwright');
const {attach, childEnv, origin, folderOrigin} = require('../tools/client.cjs');

const large = 100_000, small = 2_029, windowSize = 240;
const version = n => n.toString(16).padStart(64,'0');
const id = n => n.toString(16).padStart(32,'0');
function row(n,total) {
  // Interleave the albums so the featured release spans many responses.
  const albums = total === large ? 10_000 : 176;
  const album = (n-1)%albums+1;
  const artist = 'Artist '+((album-1)%1000+1);
  return {catalog_generation:version(1),seq:n,id:id(n),version:version(n),title:'Row '+n,album:'Album '+album,release:id(album),
    artist,album_artist:artist,year:'2000',edition:'',disc_no:1,track_no:Math.ceil(n/albums),
    mime:n===total?'audio/flac':'audio/mpeg',audio:{duration:n},cover:null,sha256:''};
}

// Count reads of one sampled summary per reply. Rebuilding totals or formats
// from the full prefix on every append would read each sample hundreds of times.
function measure() {
  const stats = window.collectionWork = {samples:0,reads:0,titles:0,added:0,removed:0,formats:0};
  const json = Response.prototype.json;
  Response.prototype.json = async function() {
    const response = await json.call(this);
    const sample = response?.result?.items?.[0];
    if (sample) {
      stats.samples++;
      const title = sample.title;
      Object.defineProperty(sample,'title',{get(){stats.titles++;return title;}});
      for (const key of ['release','album_artist','mime']) {
        const value = sample[key];
        Object.defineProperty(sample,key,{get(){stats.reads++;return value;}});
      }
    }
    return response;
  };
  new MutationObserver(events=>{
    for (const {target,addedNodes,removedNodes} of events) {
      if (target.id==='collection') {
        stats.added += addedNodes.length;
        stats.removed += removedNodes.length;
      }
      if (target.id==='codec') stats.formats++;
    }
  }).observe(document,{childList:true,subtree:true});
}

// Returning to an unchanged Collection reads page one only. Everything that can
// change a row, and every incomplete load, must read all five pages again.
async function reuse(browser) {
  const full=[0,200,400,600,800], ok=result=>({ok:true,result});
  let reads=[], offline=false, dropAt=-1, holdAt=-1, held, release, errors=0, sourceOnlyAt=-1;
  const source=name=>({name,catalog:version(1),display:null,total:1000,flags:{},digest:''});
  const hosted=source('Row'), folder=source('Folder');
  for(const s of [hosted,folder])s.call=async req=>{
    if(offline)throw Error('offline');
    if(req.op==='state')return ok({rev:0,queue:[],playing:false});
    if(req.op!=='search')return {ok:false,error:'invalid'};
    if(req.query==='index-only'){
      await new Promise(resolve=>{release=resolve;held();});
      return ok({items:[row(1,s.total)],next:null});
    }
    reads.push(req.after);
    if(req.after===dropAt)throw Error('dropped');
    const flags=req.after===sourceOnlyAt?{source_tags_only:true}:s.flags;
    if(req.after===sourceOnlyAt)sourceOnlyAt=-1;
    if(req.after===s.emptyAt){
      s.emptyAt=-1;
      return ok({display_generation:s.display,items:[],next:null});
    }
    const end=Math.min(s.total,req.after+req.limit);
    const reply=ok({...(s.display&&{display_generation:s.display}),next:end===s.total?null:end,
      items:Array.from({length:end-req.after},(_,i)=>{
        const n=req.after+i+1;
        return {...row(n,s.total),...flags,size:1,title:s.name+' '+n,catalog_generation:s.catalog,
          artist_names:n===s.total?[flags.source_tags_only?'Source guest':s.name+' guest']:[],
          sha256:n===1?s.digest:''};
      })});
    if(req.after===holdAt)await new Promise(resolve=>{release=resolve;held();});
    return reply;
  };
  const ctx=await browser.newContext({locale:'en-US',serviceWorkers:'block'});
  try{
    await attach(ctx,hosted,folder);
    const p=await ctx.newPage();
    p.on('pageerror',()=>errors++);
    p.setDefaultTimeout(15_000);
    const ready=()=>p.waitForSelector('#collection[aria-busy=false] .track');
    const last=()=>p.locator('#collection .track b').last().textContent();
    const songs=n=>p.waitForFunction(text=>document.getElementById('catalogCount').textContent.startsWith(text),
      n.toLocaleString('en-US')+' song');
    const saved=async()=>{await p.click('#saved');await songs(0);};
    const back=async(expected,why)=>{
      reads=[];
      await p.click('#library');
      await ready();
      assert.deepEqual(reads,expected,why);
    };
    const check=async(expected,why)=>{await saved();await back(expected,why);};
    const artists=async(expected,guest,partial=false,onReady)=>{
      reads=[];
      await p.click('#artists');
      await p.waitForSelector('#artist-filter');
      onReady?.();
      assert.deepEqual(reads,expected,'Search pages for Artists');
      assert.equal((await p.innerText('#panel')).includes('Could not load all artists'),partial);
      await p.fill('#artist-filter','guest');
      const names=await p.locator('.artist-entry strong').allTextContents();
      assert.deepEqual(names,guest?[guest]:[]);
      await p.click('#panel [aria-label=Close]');
    };
    const start=async url=>{
      reads=[];
      await p.goto(url);
      await p.waitForSelector('#collection[aria-busy=false] .tile');
      assert.deepEqual(reads,full);
      await p.click('#list');
    };
    await start(origin);
    await check([0],'Unchanged collection');
    assert.equal(await last(),'Row 1000');
    assert.match(await p.innerText('#catalogCount'),/^1,000 songs.*176 albums.*176 artists$/);
    assert.equal(await p.locator('#tracks .track').count(),6);
    // A pending search must not narrow the artist index to the filtered rows.
    const searching=new Promise(resolve=>{held=resolve;});
    await p.fill('#query','index-only');
    await searching;
    await artists([0],'Row guest');
    release();
    await songs(1);
    await p.fill('#query','');
    // Never claim a complete index after losing the validation reply.
    dropAt=0;
    await artists([0],'Row guest',true);
    dropAt=-1;
    hosted.catalog=null;
    await artists(full,'Row guest');
    hosted.catalog=version(1);
    hosted.flags={source_tags_only:true};
    await artists(full,'Source guest');
    hosted.flags={};
    hosted.display=version(2);hosted.name='Edited';
    dropAt=400;
    await artists([0,200,400],null,true);
    dropAt=-1;
    // An advertised continuation cannot end with an empty page.
    hosted.emptyAt=400;
    await artists([0,200,400],null,true);
    sourceOnlyAt=400;
    await artists([0,200,400],null,true);
    await artists(full,'Edited guest');
    hosted.display=null;hosted.name='Row';
    await artists([0],'Row guest');
    await p.fill('#query','Row 1000');
    await songs(1);
    await check([0],'A search does not discard the library');
    assert.equal(await last(),'Row 1000');
    await back(full,'Choosing Collection again is an explicit refresh');

    // An edit changes only the display generation. Its removal restores the source.
    hosted.display=version(2);hosted.name='Edited';
    await check(full,'Metadata edit');
    assert.equal(await last(),'Edited 1000');
    // A promised continuation cannot be empty even with an unchanged token.
    hosted.emptyAt=400;
    await back([0,200,400,...full],'Restart when a continuation has no rows');
    assert.equal(await last(),'Edited 1000');
    await check([0],'Unchanged edits');
    hosted.display=null;hosted.name='Row';
    await check(full,'Reverted edit');
    assert.equal(await last(),'Row 1000');
    hosted.catalog=version(3);hosted.total=900;
    await check([0,200,400,600,800],'Republished catalog');
    assert.equal(await last(),'Row 900');
    // A server rollback restores the earlier generation, not the loaded one.
    hosted.catalog=version(1);hosted.total=1000;
    await check(full,'Rolled back catalog');
    assert.equal(await last(),'Row 1000');
    hosted.flags={source_tags_only:true};
    await check(full,'Edits became unreadable');
    hosted.flags={};
    await check(full,'Edits became readable');
    // A transient failure to read edits can leave the generation unchanged.
    sourceOnlyAt=400;
    await back([0,200,400,...full],'One source-only page restarts the load');
    await check([0],'The consistent retry can be reused');

    // Leave in the middle of a load. The late reply must not complete it.
    hosted.catalog=version(4);
    await saved();
    holdAt=400;
    const waiting=new Promise(resolve=>{held=resolve;});
    await p.click('#library');
    await waiting;
    await saved();
    holdAt=-1;
    release();
    await back(full,'Interrupted load');
    await songs(1000);
    await check([0],'Completed after an interruption');

    // Lose the connection in the middle of a load.
    hosted.catalog=version(5);
    await saved();
    dropAt=600;
    await back([0,200,400,600],'Dropped connection');
    await songs(600);
    dropAt=-1;
    await artists(full,'Row guest');
    await check(full,'Partial library');
    await songs(1000);

    // Lose it before page one. Recovery confirms the intact library.
    await saved();
    offline=true;
    await p.click('#library');
    await p.getByText('Server unavailable. Showing saved music.').waitFor();
    reads=[];
    offline=false;
    await songs(1000);
    await ready();
    assert.deepEqual(reads,[0],'Reconnected to an unchanged library');

    // A verified digest does not change the generation, but it can show that
    // a copy saved under an earlier version is still current.
    const sha256=version(77);
    await p.evaluate(copy=>new Promise((resolve,reject)=>{
      const open=indexedDB.open('mpx-copies');
      open.onerror=()=>reject(open.error);
      open.onsuccess=()=>{
        const tx=open.result.transaction('catalog','readwrite');
        tx.objectStore('catalog').put(copy);
        tx.oncomplete=()=>{open.result.close();resolve();};
      };
    }),{...row(1,1000),id:id(1)+':'+sha256,sourceId:id(1),sha256,version:version(76),copyToken:'test',size:1});
    const download=()=>p.getAttribute('#download','aria-label');
    await p.click('#saved');await songs(1);
    await artists([],null);
    await back(full,'Outdated copy of an unverified recording');
    await artists(full,'Row guest');
    const before=await download();
    hosted.digest=sha256;
    await p.click('#saved');await songs(1);
    await back(full,'Digest verified on the server');
    assert.notEqual(await download(),before);
    await p.click('#saved');await songs(1);
    await back([0],'Digest already loaded');

    // Switch sources with the second page in flight. Both report the same generation.
    folder.catalog=hosted.catalog;
    holdAt=200;
    const pending=new Promise(resolve=>{held=resolve;});
    await p.click('#library');
    await pending;
    holdAt=-1;
    await start(folderOrigin);
    release();
    assert.equal(await last(),'Folder 1000');
    await check([0],'Unchanged folder');
    await artists([0],'Folder guest');
    // A late answer for a dismissed panel must not repopulate its replacement.
    holdAt=0;
    const opening=new Promise(resolve=>{held=resolve;});
    await p.click('#artists');
    await opening;
    await p.keyboard.press('Escape');
    holdAt=-1;
    folder.display=version(9);folder.name='Revised';
    await artists(full,'Revised guest',false,release);
    await start(origin);
    assert.equal(await last(),'Row 1000');
    assert.equal(errors,0);
  }finally{
    release?.();
    await ctx.close();
  }
}

async function run() {
  let shortStarts=0,renamed=false;
  let generation = 1, total = large, pages = 0, blocked = 0, errors = 0, resume;
  const hold = new Promise(resolve=>{resume=resolve;});
  const ok = result => ({ok:true,result});
  const bridge = {
    async call(req) {
      if (req.op==='state') return ok({rev:0,queue:[],playing:false});
      if (req.op==='search' && req.limit===200) {
        if (req.query==='index-marker') return ok({items:[row(total,total)],next:null});
        if (req.query==='Artist 1000') {
          return ok({items:Array.from({length:100},(_,i)=>row((i+1)*1000,large)),next:null});
        }
        if (!req.query) {
          if (req.after===200 && total===large) await hold;
          const end = Math.min(total,req.after+req.limit);
          pages++;
          if(total===small&&!req.after)shortStarts++;
          const display=total===small?{display_generation:version(renamed?4:shortStarts===1&&!req.after?2:3)}:{};
          const items=Array.from({length:end-req.after},(_,i)=>row(req.after+i+1,total));
          if(renamed&&!req.after)items[0].title='Updated';
          return ok({...display,items,next:end===total?null:end});
        }
      }
      if (req.op==='artist' && req.name==='Artist 1000') {
        return ok({name:req.name,releases:10,tracks:100,years:['2000']});
      }
      if (req.op==='organize' && !req.edit) {
        // Return the tail first so a jump needs data outside the mounted page.
        return ok({catalog_generation:version(generation),revision:'test',total,fields:['artist'],values:[],next:40,
          versions:Array.from({length:40},(_,i)=>version(total-i)),
          ids:Array.from({length:40},(_,i)=>id(total-i))});
      }
      blocked++;
      return {ok:false,error:'invalid'};
    }
  };
  const browser = await chromium.launch({headless:true,chromiumSandbox:true,env:childEnv(),
    args:['--disable-background-networking','--host-resolver-rules=MAP * ~NOTFOUND']});
  try {
    const ctx = await browser.newContext({locale:'en-US',serviceWorkers:'block'});
    // attach handles every request, including navigation, and never falls
    // through to a network connection.
    await attach(ctx,bridge);
    ctx.on('request',req=>{
      const url = new URL(req.url());
      if (url.origin!==origin || /^\/(audio|art)\//.test(url.pathname)) blocked++;
    });
    const p = await ctx.newPage();
    p.on('pageerror',()=>errors++);
    p.setDefaultTimeout(15_000);
    await p.addInitScript(measure);
    const grid = p.locator('#collection .tile'), songs = p.locator('#collection .track');
    const title = index => songs.nth(index).locator('b').textContent();
    const pager = p.locator('.collection-pages');
    const ready = () => p.waitForSelector('#collection[aria-busy=false] .tile',{timeout:120_000});
    await p.goto(origin);
    await p.waitForSelector('#collection[aria-busy=true] .tile');
    assert.equal(await grid.count(),200);
    resume();
    await ready();
    const work = await p.evaluate(()=>window.collectionWork);
    assert.equal(pages,500);
    assert.equal(work.samples,pages);
    assert(work.reads>0 && work.reads<pages*30,'Repeated scans of previously loaded summaries');
    assert.equal(work.removed,0);
    assert.equal(work.added,windowSize);
    assert(work.formats>0 && work.formats<=4,'Format choices rebuilt on unchanged pages');
    assert.equal(await grid.count(),windowSize);
    assert.equal(await p.locator('#tracks .track').count(),10);
    assert.match(await p.innerText('#catalogCount'),/100,000 songs.*10,000 albums.*1,000 artists/);
    await p.click('#more');
    assert.equal(await grid.count(),windowSize);
    assert.equal(await grid.first().getAttribute('data-release'),id(windowSize+1));
    await pager.getByRole('button',{name:'Previous'}).click();
    assert.equal(await grid.first().getAttribute('data-release'),id(1));
    await p.click('#list');
    assert.equal(await songs.count(),windowSize);
    for (let i=1;i<=3;i++) {
      await pager.getByRole('button',{name:'Next'}).click();
      assert.equal(await songs.count(),windowSize);
      assert.equal(await title(0),'Row '+(i*windowSize+1));
    }
    await p.fill('#collection-page',String(Math.ceil(large/windowSize)));
    await p.press('#collection-page','Enter');
    assert.equal(await title(-1),'Row '+large);
    assert.equal(await songs.count(),large%windowSize);
    assert(await p.locator('#more').isHidden());
    await p.selectOption('#sort','duration');
    await p.click('#direction');
    assert.equal(await title(0),'Row '+large);
    await p.selectOption('#codec','FLAC');
    assert.equal(await songs.count(),1);
    assert.equal(await title(0),'Row '+large);
    assert(await pager.isHidden());
    await p.selectOption('#codec','');
    await p.click('#direction');
    await p.selectOption('#sort','title');
    await p.selectOption('#scope','title');
    await p.fill('#query','Row 100000');
    assert.equal(await songs.count(),1);
    assert.equal(await title(0),'Row '+large);
    const titles = () => p.evaluate(()=>window.collectionWork.titles);
    const before = await titles();
    await p.fill('#query','');
    // Clearing the filter should only need titles for the mounted page and featured release.
    assert((await titles())-before < pages,'Repeated full title sort on clearing search');
    assert.equal(await title(0),'Row 1');
    assert.equal(await title(-1),'Row '+windowSize);
    assert.equal(await p.locator('#collection .active').getAttribute('data-track'),id(1));
    assert.equal(await p.locator('#tracks .track').count(),10);
    await p.fill('#query','Row 100000');
    await p.click('#direction');
    await p.fill('#query','');
    assert.equal(await title(0),'Row '+large);
    await p.click('#direction');
    await p.selectOption('#scope','all');
    await p.fill('#query','index-marker');
    await songs.first().waitFor();
    assert.equal(await songs.count(),1);
    assert.equal(await title(0),'Row '+large);
    await p.fill('#query','');
    assert.equal(await title(0),'Row 1');
    await p.selectOption('#sort','library');
    await p.click('#organize');
    await p.locator('#panel .org-track:enabled').first().click();
    assert.equal(await p.innerText('#album'),'Album 10000');
    await p.click('#artist');
    await p.waitForSelector('#panel .artist-release');
    assert.equal(await p.locator('#panel .artist-release').count(),10);
    await p.keyboard.press('Escape');
    await artistIndex(p);
    await artistHeadings(p,bridge);
    // Only a hidden match changed. The 40 visible versions are unchanged.
    generation=2;
    await p.click('#organize');
    await p.getByText('A recording changed.',{exact:false}).waitFor();
    assert.equal(await p.locator('#panel [data-action=edit]').count(),0);
    await p.keyboard.press('Escape');
    // A shorter refresh must discard page cursors and all old aggregates.
    total=small;
    await p.click('#grid');
    await p.click('#library');
    await ready();
    assert.equal(shortStarts,2,'Retry the first page on an intervening metadata edit');
    assert.equal(await grid.count(),176);
    assert(await pager.isHidden());
    await p.click('#list');
    assert.equal(await songs.count(),small);
    assert.equal(await title(-1),'Row '+small);
    // A replacement can change both the order and the data at the same length.
    await p.selectOption('#sort','title');
    renamed=true;
    await p.click('#library');
    await p.waitForSelector('#collection[aria-busy=false] .track');
    assert.equal(await title(0),'Row 2');
    assert.equal(await title(-1),'Updated');
    assert.equal(blocked,0);
    assert.equal(errors,0);
    await reuse(browser);
    console.log('100k collection windows, bounded append work, full search, small-library rendering and collection reuse passed');
  } finally {
    resume();
    await browser.close();
  }
}

// Exercise the actual dialog, including names outside the initial batch.
async function artistIndex(p) {
  const rows=p.locator('.artist-entry'), filter=p.locator('#artist-filter');
  const all=Array.from({length:1000},(_,i)=>'Artist '+(i+1));
  const names=()=>rows.evaluateAll(nodes=>nodes.map(n=>n.dataset.artist));
  const focus=()=>p.evaluate(()=>document.activeElement.dataset.artist||document.activeElement.id);
  await p.click('#artists');
  await filter.waitFor({timeout:120_000});
  const initial=await rows.count();
  assert(initial>0&&initial<=240,'Artist list must start with a bounded set of rows');
  const batch=await p.locator('.artist-index>div').first().locator('.artist-entry').count();
  assert.deepEqual(await names(),[...all.slice(0,batch),...all.slice(batch-initial)]);
  await p.getByText('1,000 artists',{exact:true}).waitFor();

  // Tab across the batch boundary without skipping an artist.
  await rows.nth(batch-2).focus();
  for(let i=batch-1;i<batch+3;i++){
    await p.keyboard.press('Tab');
    assert.equal(await focus(),all[i]);
  }
  // A scrollbar jump should fill just the nearby blocks.
  await p.locator('#panel').evaluate(box=>{box.scrollTop=box.scrollHeight/2;});
  await p.waitForFunction(()=>{
    const box=document.querySelector('#panel').getBoundingClientRect();
    const row=document.elementFromPoint(box.left+box.width/2,box.top+box.height/2)?.closest('.artist-entry');
    return row&&/^Artist [456]../.test(row.dataset.artist);
  });
  assert(await rows.count()<all.length/2);
  // A jump to the end must expose the last artist immediately.
  await p.locator('#panel').evaluate(box=>{box.scrollTop=box.scrollHeight;});
  await p.waitForFunction(()=>{
    const box=document.querySelector('#panel').getBoundingClientRect();
    const row=document.querySelector('[data-artist="Artist 1000"]')?.getBoundingClientRect();
    return row&&row.top<box.bottom&&row.bottom>box.top;
  });
  await rows.last().focus();
  for(let i=all.length-2;i>=all.length-(initial-batch)-2;i--){
    await p.keyboard.press('Shift+Tab');
    assert.equal(await focus(),all[i]);
  }
  await rows.last().click();
  await p.waitForSelector('#panel .artist-release');
  await p.click('#panel .artist-back');
  assert.equal(await focus(),'Artist 1000');
  await filter.fill('ÁRTIST 70');
  assert.equal(await focus(),'artist-filter');
  assert.deepEqual(await names(),all.filter(name=>name.includes('Artist 70')));
  await filter.fill('missing');
  await p.getByText('No artists match this filter.',{exact:true}).waitFor();
  await filter.fill('');
  assert.equal(await rows.count(),initial);
  const more=p.locator('.artist-index .explore-chip').first();
  await more.evaluate(button=>button.click());
  assert.equal(await focus(),all[batch]);
  // Walking the entire list must produce a single heading and no duplicate rows.
  for(let i=0;i<all.length/batch&&await more.count();i++)await more.evaluate(button=>button.click());
  assert.deepEqual(await names(),all);
  assert.equal(await p.locator('.artist-letter').count(),1);
  await p.keyboard.press('Escape');
}

// The first B is in a deferred block. A jump to the tail must still
// introduce B, and filling the intervening rows must keep a single heading.
async function artistHeadings(p,bridge) {
  const artists=Array.from({length:320},(_,i)=>i<64?'A '+(i+1):'B '+(i-63));
  const call=bridge.call;
  bridge.call=async req=>{
    if(req.op!=='search'||req.query)return call(req);
    // The replacement index must have a different generation from the library.
    const items=artists.slice(req.after,req.after+req.limit).map((artist,i)=>
      ({...row(req.after+i+1,artists.length),catalog_generation:version(6),artist,album_artist:artist}));
    const next=req.after+items.length;
    return {ok:true,result:{items,next:next===artists.length?null:next}};
  };
  try {
    await p.click('#artists');
    await p.waitForSelector('#artist-filter');
    const contents=()=>p.locator('.artist-letter,.artist-entry').evaluateAll(nodes=>
      nodes.map(node=>node.dataset.artist||node.textContent));
    const partial=['A',...artists.slice(0,64),'B',...artists.slice(-64)];
    assert.deepEqual(await contents(),partial);
    await p.locator('#panel').evaluate(box=>{box.scrollTop=box.scrollHeight;});
    await p.waitForFunction(()=>{
      const box=document.querySelector('#panel').getBoundingClientRect();
      const last=document.querySelector('[data-artist="B 256"]').getBoundingClientRect();
      return last.top<box.bottom&&last.bottom>box.top;
    });
    assert.deepEqual(await contents(),partial);
    const more=p.locator('.artist-index .explore-chip').first();
    for(let i=0;i<3&&await more.count();i++)await more.evaluate(button=>button.click());
    assert.deepEqual(await contents(),['A',...artists.slice(0,64),'B',...artists.slice(64)]);
    await p.keyboard.press('Escape');
  } finally {
    bridge.call=call;
  }
}

run().catch(error=>{console.error(error);process.exitCode=1;});
