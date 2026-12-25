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
    p.setDefaultTimeout(8000);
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
    for(const name of ['info','artist','artists','addlist','playlists','queue','lyrics','shortcuts','organize','download']){
      await p.click('#'+name);
      await p.waitForSelector('#panel[open]');
      await shot(name);
      if(name==='organize'){
        await p.click('[data-action="coverage"]');
        await shot('coverage');
        await p.click('[data-action="close-coverage"]');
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
    for(const tab of ['Filters','Stereo','Dynamics','Effects','Presets','Compare','Devices']){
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
