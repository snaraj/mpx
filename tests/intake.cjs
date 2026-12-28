// Isolated player styles and module, in-process routes only. No audio is
// decoded or played. Use the test source as inert file-picker payload bytes.
'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {chromium,webkit} = require('playwright');
const {childEnv,origin} = require('../tools/client.cjs');
const html = '<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width">'+
  '<link rel="stylesheet" href="/style.css"><link rel="stylesheet" href="/intake.css">'+
  '<button id="source">+</button><script type="module" src="/fixture.js"></script>';
const setup = [
  "import {installIntake} from './intake.js';",
  'window.refreshes=0;',
  "installIntake({button:document.getElementById('source'),hosted:true,",
  '  refresh(){window.refreshes++;},',
  "  async call(req){const r=await fetch('/intake',{method:'POST',body:JSON.stringify(req)});",
  '    const reply=await r.json(); if(!r.ok)throw Error(reply.error);return reply;}',
  '});'
].join('\n');
const fixture = fs.readFileSync(__filename);
const block = 42*1024;
const payload = Buffer.concat(Array(Math.ceil((2*block+17)/fixture.length)).fill(fixture)).subarray(0,2*block+17);

function deferred() {
  let resolve;
  const promise = new Promise(done=>{resolve=done;});
  return {promise,resolve};
}

async function run() {
  const engine = process.argv.includes('--webkit') ? webkit : chromium;
  const options = engine===webkit ? {} : {chromiumSandbox:true,
    args:['--mute-audio','--disable-background-networking','--disable-sync','--host-resolver-rules=MAP * ~NOTFOUND']};
  const browser = await engine.launch({headless:true,env:childEnv(),...options});
  try {
    const ctx = await browser.newContext({serviceWorkers:'block',viewport:{width:1200,height:840}});
    const page = await ctx.newPage();
    page.setDefaultTimeout(30_000);
    const errors = [], calls = [], files = new Map();
    let mode='', serial=0;
    const held = deferred(), release = deferred();
    page.on('pageerror',e=>errors.push(e.name));
    const actions = name=>calls.filter(c=>c.action===name);
    function checkKeys(obj,expected) {
      assert.deepEqual(Object.keys(obj).sort(),expected.split(' ').sort());
    }
    async function handle(req) {
      calls.push(req);
      if (req.action==='begin') {
        checkKeys(req,'action suffix size');
        const ticket = (++serial).toString(16).padStart(32,'0');
        files.set(ticket,{...req,bytes:Buffer.alloc(0)});
        if (mode==='hold') {held.resolve();await release.promise;}
        return {ticket};
      }
      const item = files.get(req.ticket);
      assert(item && !item.closed);
      if (req.action==='chunk') {
        checkKeys(req,'action ticket offset data');
        const bytes = Buffer.from(req.data,'base64');
        assert(bytes.length>0 && bytes.length<=block);
        assert.equal(bytes.toString('base64'),req.data);
        assert.equal(req.offset,item.bytes.length);
        item.bytes = Buffer.concat([item.bytes,bytes]);
      } else if (req.action==='inspect') {
        checkKeys(req,'action ticket');
        assert.equal(item.bytes.length,item.size);
        const editable = item.suffix==='.flac';
        return {editable,fields:editable ? {artist:'Tagged artist',genre:'Folk',extra:'Ignore'} :
          {title:'Preview <img src=x>',artist:'Two'}};
      } else if (req.action==='cancel') {
        checkKeys(req,'action ticket');
        item.closed = true;
      } else {
        assert.equal(req.action,'commit');
        checkKeys(req,'action ticket changes confirmed');
        assert.equal(req.confirmed,true);
        if (mode!=='failCommit') item.closed = true;
      }
      return {};
    }
    await ctx.route('**/*',async route=>{
      const req=route.request(), url=new URL(req.url()), name=url.pathname;
      const send=(body,contentType,status=200)=>route.fulfill({status,contentType,body,
        headers:{'Content-Security-Policy':"default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'"}});
      try {
        assert.equal(url.origin,origin);
        if (name==='/') return send(html,'text/html');
        if (name==='/fixture.js') return send(setup,'text/javascript');
        if (['/style.css','/intake.css','/intake.js'].includes(name)) {
          return send(fs.readFileSync(path.join(__dirname,'../web',name.slice(1))),
            name.endsWith('.css')?'text/css':'text/javascript');
        }
        if (name==='/favicon.ico') return route.fulfill({status:204});
        assert.equal(name,'/intake');
        assert.equal(req.method(),'POST');
        const request = JSON.parse(req.postData());
        const result = await handle(request);
        if (mode==='failChunk' && request.action==='chunk' || mode==='failCommit' && request.action==='commit')
          return send(JSON.stringify({error:'Transfer interrupted'}),'application/json',400);
        return send(JSON.stringify(result),'application/json');
      } catch (err) {
        errors.push(err.message);
        await route.abort();
      }
    });
    await page.goto(origin);
    const root=page.locator('#mpx-intake');
    const button=name=>page.getByRole('button',{name,exact:true});
    const click=name=>button(name).click();
    const input=key=>root.locator('input[name="'+key+'"]');
    const pick=files=>root.locator('input[type=file]').setInputFiles(files);
    const visible=text=>root.getByText(text,{exact:true}).waitFor();
    const open=async()=>{
      await click('Add music');
      await page.getByRole('dialog',{name:'Add music'}).waitFor();
      assert.equal(await root.locator('input[type=file]').getAttribute('accept'),'audio/*');
      assert(await root.locator('input[type=file]').evaluate(el=>el.multiple));
    };
    const fits=async()=>assert(await root.evaluate(d=>d.scrollWidth<=d.clientWidth &&
      Array.from(d.querySelectorAll('.mi-body,.mi-actions')).every(n=>n.scrollWidth<=n.clientWidth)));
    await open();
    await fits();
    assert(await button('Review import').isDisabled());
    assert.deepEqual(await root.locator('input[type=text]').evaluateAll(nodes=>nodes.map(n=>n.name).sort()),
      ['album','albumartist','artist','composer','date','discnumber','genre','title','tracknumber']);
    await input('album').fill('Draft album');
    await input('composer').fill('My composer');
    assert.equal(calls.length,0);
    const first='07 - Different artist - First song.FLAC',second='02 - Second.mp3';
    await pick([{name:first,mimeType:'audio/mpeg',buffer:payload},{name:second,mimeType:'audio/flac',buffer:fixture}]);
    await visible('File 1 of 2');
    await button('Suggest missing fields').waitFor();
    assert.equal(actions('begin').length,1);
    assert.equal(actions('begin')[0].suffix,'.flac');
    assert.deepEqual([...files.values()][0].bytes,payload);
    assert.equal(await input('album').inputValue(),'Draft album');
    assert.equal(await input('artist').inputValue(),'Tagged artist');
    assert.equal(await input('title').inputValue(),'');
    await click('Suggest missing fields');
    await visible('First song');
    assert.equal(await root.getByText('Different artist').count(),0);
    await click('Back');
    assert.equal(await input('title').inputValue(),'');
    await click('Suggest missing fields');
    await root.getByRole('checkbox',{name:/Album artist/}).uncheck();
    await click('Apply suggestions');
    assert.equal(await input('title').inputValue(),'First song');
    assert.equal(await input('albumartist').inputValue(),'');
    assert.equal(await input('tracknumber').inputValue(),'7');
    await input('genre').fill('  ');
    await click('Review import');
    await root.getByRole('alert').filter({hasText:'cannot be cleared'}).waitFor();
    await input('genre').fill('New genre');
    await click('Review import');
    await visible('New genre');
    await visible('Folk');
    await button('Confirm import').dispatchEvent('click',{detail:2});
    await button('Confirm import').evaluate(b=>{window.discardedReview=b;});
    await click('Back to details');
    await page.evaluate(()=>window.discardedReview.click());
    await input('composer').fill('  Edited  ');
    await click('Review import');
    assert.equal(actions('commit').length,0);
    await click('Confirm import');
    await visible('File preview');
    assert.equal(await page.evaluate(()=>window.refreshes),1);
    assert.deepEqual(actions('commit')[0].changes,
      {album:'Draft album',genre:'New genre',composer:'Edited',title:'First song',tracknumber:'7'});
    assert.equal(actions('begin')[1].suffix,'.mp3');
    assert.equal(await root.locator('input,img').count(),0);
    assert.equal(await button('Suggest missing fields').count(),0);
    await visible('Preview <img src=x>');
    await click('Review import');
    assert.equal(actions('commit').length,1);
    await click('Confirm import');
    await visible('Import complete');
    assert.deepEqual(actions('commit')[1].changes,{});
    assert.equal(await page.evaluate(()=>window.refreshes),2);
    assert(!JSON.stringify(calls).includes(first) && !JSON.stringify(calls).includes(second));
    await click('Done');
    assert(await page.locator('#source').evaluate(b=>b===document.activeElement));

    await page.setViewportSize({width:360,height:640});
    await open();
    await fits();
    const drop=name=>root.evaluate((d,{name,bytes})=>{
      const transfer=new DataTransfer();
      transfer.items.add(new File([bytes],name,{type:'audio/flac'}));
      d.dispatchEvent(new DragEvent('drop',{bubbles:true,cancelable:true,dataTransfer:transfer}));
    },{name,bytes:new Uint8Array(fixture.subarray(0,70))});
    await drop('invalid.mp3.txt');
    await visible('Could not add file');
    assert.equal(actions('begin').length,2);
    await click('Remove file');
    await input('title').fill('Unused draft');
    await drop('example.wav');
    await root.getByText(/Your draft will not be applied/).waitFor();
    assert.equal(await root.locator('input').count(),0);
    await click('Remove file');
    assert.equal(await input('title').inputValue(),'Unused draft');
    await drop('12 - Another.flac');
    await button('Suggest missing fields').waitFor();
    await fits();
    await click('Review import');
    await fits();
    await page.keyboard.press('Escape');
    await root.waitFor({state:'hidden'});
    await page.waitForFunction(()=>!document.querySelector('dialog[open]'));
    mode='failChunk';
    await open();
    await drop('interrupted.flac');
    await visible('Transfer interrupted');
    await click('Cancel');
    mode='failCommit';
    await open();
    await drop('rejected.flac');
    await button('Suggest missing fields').waitFor();
    await click('Review import');
    await click('Confirm import');
    await visible('Import unconfirmed');
    await visible('Transfer interrupted');
    await page.keyboard.press('Escape');
    assert.equal(actions('commit').length,3);
    assert.equal(await page.evaluate(()=>window.refreshes),2);

    // A late begin reply must lose its ticket without changing the next draft.
    mode='hold';
    await open();
    await drop('late.flac');
    await Promise.race([held.promise,new Promise((_,reject)=>setTimeout(()=>reject(Error('No begin')),3000))]);
    await click('Cancel');
    await open();
    await input('title').fill('Keep me');
    const cancelled=page.waitForResponse(r=>r.url()===origin+'/intake'&&r.request().postDataJSON().action==='cancel');
    release.resolve();
    await cancelled;
    assert.equal(await input('title').inputValue(),'Keep me');
    await click('Close');
    assert.equal(actions('cancel').length,5);
    assert([...files.values()].every(item=>item.closed));
    assert.deepEqual(errors,[]);
    console.log('Intake passed picker, drop, chunk bounds, drafts, suggestions, per-file review, preview, errors and stale cancellation');
  } finally { await browser.close(); }
}
run().catch(err=>{console.error(err.message.slice(0,700));process.exitCode=1;});
