// Run with node tests/large.cjs. The route bridge serves local UI files and
// synthetic metadata only. No catalog, child service, media, or listener.
const assert = require('node:assert/strict');
const {chromium} = require('playwright');
const {attach, childEnv, origin} = require('../tools/client.cjs');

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
  const stats = window.collectionWork = {samples:0,reads:0,added:0,removed:0,formats:0};
  const json = Response.prototype.json;
  Response.prototype.json = async function() {
    const response = await json.call(this);
    const sample = response?.result?.items?.[0];
    if (sample) {
      stats.samples++;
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

async function run() {
  let shortStarts=0;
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
          const display=total===small?{display_generation:version(shortStarts===1&&!req.after?2:3)}:{};
          return ok({...display,items:Array.from({length:end-req.after},(_,i)=>row(req.after+i+1,total)),
            next:end===total?null:end});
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
    await p.selectOption('#sort','library');
    await p.selectOption('#scope','title');
    await p.fill('#query','Row 100000');
    assert.equal(await songs.count(),1);
    assert.equal(await title(0),'Row '+large);
    await p.fill('#query','');
    await p.selectOption('#scope','all');
    await p.fill('#query','index-marker');
    await songs.first().waitFor();
    assert.equal(await songs.count(),1);
    assert.equal(await title(0),'Row '+large);
    await p.fill('#query','');
    await p.click('#organize');
    await p.locator('#panel .org-track:enabled').first().click();
    assert.equal(await p.innerText('#album'),'Album 10000');
    await p.click('#artist');
    await p.waitForSelector('#panel .artist-release');
    assert.equal(await p.locator('#panel .artist-release').count(),10);
    await p.keyboard.press('Escape');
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
    assert.equal(blocked,0);
    assert.equal(errors,0);
    console.log('100k collection windows, bounded append work, full search and small-library rendering passed');
  } finally {
    resume();
    await browser.close();
  }
}
run().catch(error=>{console.error(error);process.exitCode=1;});
