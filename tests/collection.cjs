// UI regressions on the disposable fixture index only, including two source origins.
const {chromium}=require('playwright');
const {Bridge,attach,origin,folderOrigin,childEnv}=require('../tools/client.cjs');
const assert=require('node:assert/strict');

async function run(){
  const args=process.argv.slice(2);
  assert(args.length>0);
  const hosted=new Bridge(args),folder=new Bridge(args);
  const browser=await chromium.launch({env:childEnv(),headless:true,chromiumSandbox:true,
    args:['--autoplay-policy=no-user-gesture-required','--host-resolver-rules=MAP * ~NOTFOUND']});
  try{
    let scanned=0;
    folder.rescan=async()=>{scanned++;return true;};
    const call=folder.call.bind(folder);
    const tracks=(await call({op:'search'})).result.items;
    assert(tracks.length>2);
    // Move the last two albums onto a separate page with a repeated boundary
    // item. A controller must not display a duplicate or silently lose a page.
    folder.call=async req=>{
      if(req.op==='search'&&!req.query){
        const cursor=tracks.at(-3).seq;
        if(req.after===cursor)return {ok:true,result:{items:tracks.slice(-3),next:null}};
        assert(!req.after);
        return {ok:true,result:{items:tracks.slice(0,-2),next:cursor}};
      }
      if(req.op==='lyrics')return {ok:true,result:{text:'[00:00.00]A <b>test</b> marker\n[00:04.00]Second marker',source:'sidecar'}};
      return call(req);
    };
    const ctx=await browser.newContext({viewport:{width:1280,height:848},serviceWorkers:'block'});
    await attach(ctx,hosted,folder);
    const p=await ctx.newPage();
    const errors=[];
    p.on('pageerror',e=>errors.push(e.message));
    p.setDefaultTimeout(8000);
    const click=sel=>p.locator(sel).first().click();
    const action=name=>click('#panel [data-action="'+name+'"]');
    const close=()=>p.keyboard.press('Escape');
    const ready=async()=>{
      await p.waitForSelector('#collection[aria-busy=false] .tile');
      assert.equal(await p.locator('.tile').count(),new Set(tracks.map(t=>t.release)).size);
    };
    await p.goto(folderOrigin);
    await ready();
    await click('#source');
    await p.getByText('Scan for new music',{exact:true}).click();
    await p.getByText('Scan complete',{exact:true}).waitFor();
    assert.equal(scanned,1);
    await close();await ready();
    await click('#list');
    assert.equal(await p.locator('#collection .track').count(),tracks.length);
    await click('#grid');
    await click('#artist');
    await p.waitForFunction(()=>document.querySelector('#body').textContent.includes(document.querySelector('#artist').textContent));
    await close();await click('#artists');await p.waitForSelector('#panel[open] button');await close();
    await click('#lyrics');await p.getByText('A <b>test</b> marker',{exact:false}).first().waitFor();
    assert.equal(await p.locator('#body b').filter({hasText:'test'}).count(),0);
    await p.locator('#panel input[type=file]').setInputFiles({
      name:'notes.txt',mimeType:'text/plain',buffer:Buffer.from('Personal transcript marker')
    });
    await p.getByText('Personal transcript marker',{exact:true}).waitFor();
    await close();await click('#lyrics');
    await p.getByText('Personal transcript marker',{exact:true}).waitFor();
    await close();
    await click('#addlist');await action('create');
    await p.fill('[name=playlist]','Saved set');
    await action('save');await p.waitForSelector('#panel',{state:'hidden'});
    await p.locator('.tile').last().click();
    await click('#addlist');await action('add');
    await p.waitForSelector('#panel',{state:'hidden'});
    await p.reload();await ready();
    await click('#playlists');await action('open');
    const titles=()=>p.locator('#panel .ml-row strong').allTextContents();
    await p.waitForSelector('.ml-row:nth-child(2) strong');
    const before=await titles();
    assert.equal(before.length,2);
    assert.notEqual(before[0],before[1]);
    await action('down');
    await p.waitForFunction(first=>document.querySelector('.ml-row strong')?.textContent===first,before[1]);
    assert.deepEqual(await titles(),before.slice().reverse());
    await action('play');
    await p.waitForFunction(()=>document.querySelector('audio').currentTime>0);
    await click('#toggle');await p.waitForFunction(()=>document.querySelector('audio').paused);
    await click('#tracks .track button:last-child');
    await p.waitForFunction(()=>document.getElementById('notice').textContent.includes('Added to queue'));
    await click('#queue');await p.waitForSelector('.ml-row:nth-child(2)');
    await action('down');await p.getByText('Moved to position 2.',{exact:true}).waitFor();
    await action('remove');await p.getByText('Track removed.',{exact:true}).waitFor();
    assert.equal((await titles()).length,1);
    await action('clear');await p.getByText('Queue cleared.',{exact:true}).waitFor();await close();
    assert.deepEqual((await call({op:'state'})).result.queue,[]);
    await click('#source');await p.getByText('Open Pi library',{exact:true}).click();
    await p.waitForURL(origin+'/');await ready();
    await click('#playlists');await p.waitForSelector('#panel .ml-empty');
    assert.equal(await p.locator('.ml-choice').count(),0);
    assert.deepEqual(errors,[]);
    console.log('Paged catalog, artist and lyric views, playlist persistence, queue editing and source isolation passed');
  }finally{folder.close();hosted.close();await browser.close();}
}
run().catch(error=>{console.error(error);process.exitCode=1;});
