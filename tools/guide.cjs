// Record actual player interactions via an isolated browser and local pipes.
'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {chromium} = require('playwright');
const {Bridge,attach,origin,childEnv} = require('./client.cjs');

async function run(){
  const [, ,binary,index,directory]=process.argv;
  assert(binary&&index&&directory);
  const bridge=new Bridge([binary,'serve',index]);
  const browser=await chromium.launch({env:childEnv(),headless:true,chromiumSandbox:true,
    args:['--mute-audio','--disable-background-networking']});
  let errors=0;
  try{
    const viewport={width:1360,height:900};
    const context=await browser.newContext({viewport,serviceWorkers:'block',recordVideo:{
      dir:path.dirname(index),size:viewport}});
    await attach(context,bridge);
    const p=await context.newPage();
    p.setDefaultTimeout(30_000);
    p.on('pageerror',()=>errors++);
    p.on('request',r=>{if(!r.url().startsWith(origin+'/')&&!/^(blob:|data:)/.test(r.url()))errors++;});
    const video=p.video();
    const shot=async name=>{
      await p.waitForTimeout(580);
      await p.screenshot({path:path.join(directory,name+'.png'),animations:'disabled'});
      console.log('Captured',name);
      await p.waitForTimeout(850);
    };
    await p.goto(origin);
    await p.waitForSelector('.tile');
    await p.waitForSelector('#hero img');
    assert.equal(await p.locator('.tile').count(),6);
    await shot('collection');
    await p.click('#play');
    await p.waitForFunction(()=>document.querySelector('#song').textContent!=='Ready to play');
    await shot('playing');
    await p.click('#toggle');
    await p.click('#list');
    await shot('tracks');
    await p.click('#grid');
// Record a complete edit on the reviewed two-track edition.
    await p.locator('.tile').filter({hasText:'Day Edition'}).click();
    const panel=p.locator('#panel');
    const action=key=>panel.locator('[data-action="'+key+'"]').click();
    const dialogShot=async name=>{
      await panel.screenshot({path:path.join(directory,name+'.png'),animations:'disabled'});
      await p.waitForTimeout(1100);
    };
    const first='Light Between Islands',second='Low Sun Choir';
    const options=title=>p.getByRole('button',{name:'More options for '+title,exact:true}).click();
    await options(first);
    await dialogShot('track-options');
    await action('addlist');
    await action('create');
    await panel.getByRole('checkbox').check();
    await panel.locator('[name=playlist]').fill('Sunday set');
    await dialogShot('new-playlist');
    await action('save');
    await panel.waitFor({state:'hidden'});
    for(const title of [first,second]){
      await options(title);
      await action('addlist');
      await panel.getByText('Sunday set',{exact:true}).waitFor();
      if(title===second)await dialogShot('addlist');
      await action('add');
      await panel.waitFor({state:'hidden'});
    }
    const openSet=async()=>{
      await p.click('#playlists');
      await panel.getByText('Sunday set',{exact:true}).click();
      await panel.locator('.ml-row strong').nth(2).waitFor();
    };
    await openSet();
    const titles=()=>panel.locator('.ml-row strong').allTextContents();
    assert.deepEqual(await titles(),[first,first,second]);
    await dialogShot('playlist-order');
    await panel.getByRole('button',{name:'Move up · Track 3'}).click();
    await panel.getByText('Moved to position 2.',{exact:true}).waitFor();
    await panel.getByRole('button',{name:'Close',exact:true}).click();
    await openSet();
    assert.deepEqual(await titles(),[first,second,first]);
    await dialogShot('playlists');
    await panel.getByRole('button',{name:'Close',exact:true}).click();

    await p.getByRole('button',{name:'Queue '+second,exact:true}).click();
    await p.waitForFunction(()=>document.querySelector('#queueCount').textContent==='1');
    for(const name of ['queue','info','artist','artists','lyrics','shortcuts','organize','download']){
      await p.click('#'+name);
      await p.waitForSelector('#panel[open]');
      if(name==='queue')await panel.getByText(second,{exact:true}).waitFor();
      await shot(name);
      if(name==='lyrics'){
        await p.locator('#lyrics-file').setInputFiles({
          name:'listening-notes.txt',mimeType:'text/plain',buffer:Buffer.from('Example transcript for this recording.')
        });
        await p.waitForSelector('#lyrics-confirm');
        await shot('lyric-review');
        await p.click('#lyrics-cancel');
      }
      if(name==='organize'){
        await p.click('[data-action="coverage"]');
        await shot('coverage');
        await p.click('[data-action="close-coverage"]');
        const reply=await bridge.call({op:'search',limit:1});
        assert(reply.ok);
        const {id,version,release,catalog_generation}=reply.result.items[0];
        const names=['A. Example'];
        const evidence=[['Session log','recording','Log 17',names],['Booklet','track','Page 4',names]];
        const payload=['MPXCREDITS1',catalog_generation,[[id,version,release,'producer',evidence]]];
        await p.click('[data-action="credits"]');
        await p.locator('.org-editor input[type=file]').setInputFiles({
          name:'credits.txt',mimeType:'text/plain',buffer:Buffer.from(JSON.stringify(payload))
        });
        await p.waitForSelector('[data-action="accept-credit"]');
        await shot('credit-review');
        await p.click('[data-action="decline-credit"]');
      }
      await p.click('#panel form button');
    }
    await p.click('#device');
    await p.selectOption('#listeningSession','2');
    await shot('sessions');
    await Promise.all([p.waitForEvent('domcontentloaded'),p.getByRole('button',{name:'Join session'}).click()]);
    await p.waitForSelector('.tile');
    assert.equal(await p.evaluate(()=>sessionStorage.getItem('mpx.playback.session.v1')),'2');
    await p.click('#settings');
    await p.waitForSelector('#soundSheet[open]');
    await shot('settings');
    for(const tab of ['Filters','Stereo','Dynamics','Effects','Presets','Compare','Devices','Icon','Developer']){
      await p.locator('#soundSheet').getByText(tab,{exact:true}).first().click();
      await shot(tab.toLowerCase());
    }
    await p.keyboard.press('Escape');
    await p.waitForSelector('#soundSheet[open]',{state:'hidden'});
    await p.click('#download');
    await p.click('#saveSong');
    await p.waitForFunction(()=>!document.querySelector('#panel').open);
    await p.waitForTimeout(900);
    await p.click('#saved');
    await p.waitForSelector('#collection .tile');
    await shot('offline');
    await p.click('#library');
    await p.waitForSelector('.tile');
    await p.setViewportSize({width:390,height:844});
    await shot('phone');
    await context.close();
    await video.saveAs(path.join(directory,'walkthrough.webm'));
    assert.equal(errors,0);
  } finally {
    bridge.close();
    await browser.close();
  }
}
run().catch(e=>{console.error(e.name,e.message.slice(0,180));process.exitCode=1;});
