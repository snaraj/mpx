'use strict';
const assert=require('node:assert/strict');
const fs=require('node:fs');
const {fixtures,fixtureBridge,withPlayer,command,playing}=require('./gapless.cjs');

async function run(browser){
  const bridge=fixtureBridge(fixtures());
  const canary='DoNotExport_78XY';
  bridge.rows[0].title=canary;
  await withPlayer(browser,bridge,async page=>{
    async function open(){
      await page.click('#settings');
      await page.locator('#soundTabs button').filter({hasText:/^Developer$/}).click();
    }
    const root=page.locator('.diag');
    const click=name=>root.getByRole('button',{name,exact:true}).click();
    await open();
    assert.equal(await root.locator('ol').isVisible(),false);
    const before=await page.evaluate(()=>localStorage.getItem('mpx.sound.v1'));
    await click('Enable diagnostics');
    assert.equal(await root.locator('li').count(),0);
    await page.click('#soundClose');
    await command(page,'select','#play');
    await playing(page,canary);
    await page.click('#library');
    await open();
    await root.getByText('First audio block scheduled',{exact:true}).waitFor();
    await root.getByLabel('Search stages').fill(canary);
    assert.equal(await root.locator('li').count(),0);
    await click('Preview report');
    const preview=root.getByLabel('Report preview');
    const json=await preview.inputValue();
    assert(!json.includes(canary)&&!json.includes(bridge.rows[0].sha256));
    const events=json.trim().split('\n').map(row=>JSON.parse(row));
    assert(events[0].event==='capture.begin'&&events.at(-1).complete);
    const stages=events.map(e=>e.event);
    assert(!stages.includes('catalog.begin'));
    let last=-1;
    for(const stage of ['play.requested','control.sent','control.reply','output.open',
      'output.running','range.sent','range.received','decode.pcm','output.submitted']){
      assert(stages.indexOf(stage)>last,stage+' missing or reordered '+stages.join(','));
      last=stages.indexOf(stage);
    }
    for(const [i,row] of events.entries()){
      assert.equal(row.v,1);
      assert.equal(row.seq,i);
      assert.equal(row.src,'client');
      if(i>0)assert(row.ms>=events[i-1].ms);
      assert.equal(row.op,i===0||i===events.length-1?0:1);
    }
    const [download]=await Promise.all([page.waitForEvent('download'),root.getByText('Save JSON Lines',{exact:true}).click()]);
    assert.equal(download.suggestedFilename(),'mpx-incident.jsonl');
    assert.equal(fs.readFileSync(await download.path(),'utf8'),json);
    await click('Show summary');
    assert.match(await preview.inputValue(),/Audio at the speakers is unverified/);
    await click('Close preview');
    await root.getByLabel('Search stages').fill('catalog');
    await root.getByLabel('Attempt',{exact:true}).selectOption('all');
    assert(await root.locator('li').count()>=1);
    await click('Clear');
    assert.equal(await root.locator('li').count(),0);
    await click('Stop');
    await click('Turn off and erase');
    assert.equal(await root.locator('textarea').count(),0);
    assert.equal(await page.evaluate(()=>localStorage.getItem('mpx.sound.v1')),before);
    await page.click('#soundClose');
    await command(page,'pause','#toggle');

    const result=await page.evaluate(async marker=>{
      const {recorder}=await import('/diagnostics.js');
      const r=recorder(),real=Date.now,now=real();
      try{
        Date.now=()=>now;
        const off=r.start('play.requested');
        r.begin();
        const op=r.start('play.requested');
        r.log(op,marker);
        r.log(marker,'media.failed');
        r.log(op,'output.failed');
        for(let i=0;i<10000;i++)r.log(op,'queue.wait');
        const rows=r.read(),total=r.size;
        r.clear();
        r.log(op,'media.started');
        const stale=r.size;
        r.start('play.active');
        Date.now=()=>now+300001;
        const expired=r.read().length;
        Date.now=()=>now+900001;
        const stopped=!r.enabled()&&r.size===1;
        Date.now=()=>now+1200001;
        r.read();
        return {off,total,kept:rows.length,first:rows[1].code,stale,expired,stopped,erased:!r.on};
      }finally{Date.now=real;}
    },canary);
    assert.deepEqual(result,{off:0,total:10002,kept:962,first:'output.failed',stale:0,expired:0,stopped:true,erased:true});
  });
}
module.exports={run};
