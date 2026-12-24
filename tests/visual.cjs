// Private browser context, synthetic summaries and one-pixel RGB covers only.
const assert = require('node:assert/strict');
const {createHash} = require('node:crypto');
const {crc32,deflateSync} = require('node:zlib');
const {attach,origin} = require('../tools/client.cjs');

const database = 'mpx-visual-v1';
const sha256 = data => createHash('sha256').update(data).digest('hex');
const id = n => n.toString(16).padStart(32,'0');
function png(rgb) {
  function chunk(tag,body) {
    const bytes = Buffer.concat([Buffer.from(tag),body]);
    const out = Buffer.alloc(bytes.length+8);
    out.writeUInt32BE(body.length,0);
    bytes.copy(out,4);
    out.writeUInt32BE(crc32(bytes),bytes.length+4);
    return out;
  }
  return Buffer.concat([Buffer.from('89504e470d0a1a0a','hex'),
    chunk('IHDR',Buffer.from('00000001000000010802000000','hex')),
    chunk('IDAT',deflateSync(Buffer.from([0,...rgb]))),chunk('IEND',Buffer.alloc(0))]);
}

// Wait for committed binary thumbnails, independent of store names and record layout.
async function persisted({name,count}) {
  if (!(await indexedDB.databases()).some(db=>db.name===name)) return false;
  const read = req => new Promise((resolve,reject)=>{
    req.onsuccess=()=>resolve(req.result);
    req.onerror=()=>reject(req.error);
  });
  const db = await read(indexedDB.open(name));
  try {
    const records = await Promise.all(Array.from(db.objectStoreNames,store=>
      read(db.transaction(store).objectStore(store).getAll())));
    function binaries(value) {
      if (value instanceof Blob) return Number(value.size>0);
      if (value instanceof ArrayBuffer || ArrayBuffer.isView(value)) return Number(value.byteLength>0);
      if (!value || typeof value!=='object') return 0;
      return Object.values(value).reduce((n,v)=>n+binaries(v),0);
    }
    return binaries(records)>=count;
  } finally { db.close(); }
}

async function visual(browser) {
  const art = new Map();
  const hashes = [[255,0,0],[0,255,0],[0,0,255],[255,255,0]].map(rgb=>{
    const data=png(rgb), hash=sha256(data);
    art.set(hash,{data,rgb});
    return hash;
  });
  function albums(generation) {
    return ['North','South',generation===1?'East':'West'].map((album,i)=>{
      const cover=hashes[i===2 && generation===2 ? 3 : i], artist='Artist '+(i+1);
      return {catalog_generation:sha256('catalog '+generation),seq:i+1,id:id(i+1),release:id(i+11),
        version:sha256('version '+cover),cover,album,artist,album_artist:artist,year:'2001',edition:'',
        title:'Track '+(i+1),disc_no:1,track_no:1,mime:'audio/flac',audio:{duration:1},sha256:''};
    });
  }
  const ctx = await browser.newContext({serviceWorkers:'block',reducedMotion:'reduce',
    viewport:{width:1280,height:1200}});
  const bridge = {}, errors = [];
  const ok = result => ({ok:true,result});

  async function visit(mode,rows) {
    const page = await ctx.newPage();
    page.setDefaultTimeout(10_000);
    page.on('pageerror',err=>errors.push(err.message));
    const small = [], cursors = [];
    let resume;
    const hold = new Promise(resolve=>{resume=resolve;});
    bridge.call = async req=>{
      if (req.op==='state') return ok({rev:0,track:null,queue:[],owner:null,playing:false,occurrence:0});
      if (req.op==='search' && !req.query) {
        cursors.push(req.after);
        if (req.after===0) return ok({items:rows.slice(0,2),next:2});
        if (req.after===2) {
          await hold;
          return ok({items:rows.slice(2),next:null});
        }
      }
      errors.push('Unexpected request: '+req.op);
      return {ok:false,error:'invalid'};
    };
    bridge.cover = async (hash,preview)=>{
      // attach maps only /art/{hash}/small to preview. Ignore full hero and thumb requests.
      if (preview) small.push(hash);
      return {mime:'image/png',data:art.get(hash).data};
    };
    try {
      if (mode==='denied') await page.addInitScript(name=>{
        const open=IDBFactory.prototype.open;
        IDBFactory.prototype.open=function(key,...args) {
          if (key!==name) return open.call(this,key,...args);
          window.visualDenied=true;
          throw new DOMException('Storage blocked','SecurityError');
        };
      },database);
      const tiles=page.locator('#collection .tile');
      const select=async row=>{
        await page.locator('#collection button.tile:enabled').filter({hasText:row.album}).click();
        assert.equal(await page.innerText('#album'),row.album);
        assert.equal(await page.locator('#tracks .track').getAttribute('data-track'),row.id);
      };
      await Promise.all([
        page.waitForRequest(req=>req.url()===origin+'/api' && req.postDataJSON().op==='search' &&
          req.postDataJSON().after===2),
        page.goto(origin,{waitUntil:'domcontentloaded'})
      ]);
      if (mode==='warm' || mode==='changed') {
        await select(rows[1]);
        assert.equal(await page.getAttribute('#collection','aria-busy'),'true');
        if (mode==='warm') {
          const pending=tiles.filter({hasText:rows[2].album});
          await pending.waitFor({state:'visible'});
          const text=await pending.innerText();
          assert.ok(text.includes(rows[2].album) && text.includes(rows[2].album_artist));
          assert.ok(await pending.evaluate(tile=>tile.matches(':disabled') || !!tile.closest('[inert]') ||
            (tile.tabIndex<0 && !tile.onclick && !tile.querySelector('button:enabled,a[href],[tabindex="0"]'))));
          await pending.evaluate(tile=>tile.click());
          assert.equal(await page.innerText('#album'),rows[1].album,'Cached tile changed selection');
        } else {
          assert.equal(await tiles.count(),2,'Previous generation leaked into the new gallery');
        }
      }
      resume();
      await page.waitForFunction(n=>{
        const tiles=document.querySelectorAll('#collection[aria-busy=false] .tile');
        return tiles.length===n && [...tiles].every(tile=>{
          const img=tile.querySelector('img');
          return img?.complete && img.naturalWidth>0;
        });
      },rows.length);
      assert.deepEqual(cursors,[0,2]);
      assert.equal(await page.locator('#collection button.tile:enabled').count(),rows.length);
      assert.deepEqual(await tiles.locator('strong').allInnerTexts(),rows.map(row=>row.album));
      const pixels=await tiles.locator('img').evaluateAll(images=>Promise.all(images.map(async img=>{
        await img.decode();
        const canvas=document.createElement('canvas');
        canvas.width=canvas.height=1;
        const ctx=canvas.getContext('2d');
        ctx.drawImage(img,0,0);
        return [...ctx.getImageData(0,0,1,1).data];
      })));
      assert.deepEqual(pixels,rows.map(row=>[...art.get(row.cover).rgb,255]),mode+' gallery pixels');
      await select(rows[2]);
      if (mode==='cold') await page.waitForFunction(persisted,{name:database,count:rows.length});
      if (mode==='denied') assert.ok(await page.evaluate(()=>window.visualDenied));
      if (mode==='warm') {
        assert.deepEqual(small,[],'Warm gallery fetched thumbnails');
        assert.ok(await tiles.locator('img').evaluateAll(images=>images.every(img=>img.src.startsWith('blob:'))),
          'Warm grid bypassed stored thumbnails with full artwork URLs');
      } else if (mode==='changed') {
        assert.ok(small.includes(rows[2].cover),'Replacement cover was not requested');
        assert.ok(!small.includes(hashes[2]),'Old cover was requested');
      } else assert.deepEqual(new Set(small),new Set(rows.map(row=>row.cover)));
      assert.deepEqual(errors,[]);
    } finally {
      resume();
      await page.close();
    }
  }
  try {
    // attach installs the catch-all context route, with no server or network fallback.
    await attach(ctx,bridge);
    await visit('cold',albums(1));
    await visit('warm',albums(1));
    await visit('changed',albums(2));
    await visit('denied',albums(2));
  } finally { await ctx.close(); }
}
module.exports={visual};
