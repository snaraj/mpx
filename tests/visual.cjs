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
      const cover=hashes[i===2 && generation===2 ? 3 : i], artist=i?'Artist '+(i+1):'Long artist '.repeat(12).trim();
      return {catalog_generation:sha256('catalog '+generation),seq:i+1,id:id(i+1),release:id(i+11),
        version:sha256('version '+cover),cover,album,artist,album_artist:artist,year:i===1?'':'2001',edition:'',
        title:'Track '+(i+1),disc_no:1,track_no:1,mime:'audio/flac',audio:{duration:1},sha256:''};
    });
  }
  const ctx = await browser.newContext({serviceWorkers:'block',reducedMotion:'reduce',
    viewport:{width:1280,height:1200}});
  const bridge = {}, errors = [];
  const ok = result => ({ok:true,result});

  async function preparedGrid(){
    // Exercise the real page and API dispatch, including a missing preview
    // and an invalid one. The original is still needed for the selected album.
    const fresh=await browser.newContext({serviceWorkers:'block',reducedMotion:'reduce'});
    const page=await fresh.newPage();
    page.setDefaultTimeout(30_000);
    const rows=albums(1), requests=[], small=[], full=[], batches=[];
    try{
      const grid=await page.evaluate(()=>{
        const canvas=document.createElement('canvas');
        canvas.width=canvas.height=448;
        return canvas.toDataURL('image/jpeg').split(',')[1];
      });
      await attach(fresh,{
        async call(req){
          if(req.op==='state')return ok({rev:0,track:null,queue:[],owner:null,playing:false,occurrence:0});
          if(req.op==='search'){
            requests.push(req);
            return ok(req.after?{items:rows.slice(2),next:null}:
              {items:rows.slice(0,2),next:2,previews:true});
          }
          if(req.op==='previews'){
            batches.push(...req.hashes);
            const pictures={};
            if(req.hashes.includes(hashes[0]))pictures[hashes[0]]=grid;
            if(req.hashes.includes(hashes[1]))pictures[hashes[1]]='invalid';
            return ok({conversion:'sRGB-1',count:req.hashes.length,pictures});
          }
          errors.push('Unexpected operation '+req.op);
          return {ok:false,error:'invalid'};
        },
        async cover(hash,preview){
          (preview?small:full).push(hash);
          return {mime:'image/png',data:art.get(hash).data};
        }
      });
      page.on('pageerror',err=>errors.push(err.message));
      await page.goto(origin,{waitUntil:'domcontentloaded'});
      await page.waitForFunction(()=>{
        const tiles=document.querySelectorAll('#collection[aria-busy=false] .tile .art img');
        return tiles.length===3&&[...tiles].every(img=>img.complete&&img.naturalWidth);
      });
      assert.deepEqual(requests.map(r=>[r.after,r.shelf]),[[0,''],[2,undefined]]);
      assert.deepEqual([...batches].sort(),hashes.slice(0,3).sort());
      assert.deepEqual([...small].sort(),hashes.slice(1,3).sort());
      assert.ok(full.includes(hashes[0]));
      assert.deepEqual(await page.locator('#collection .tile .art img')
        .evaluateAll(images=>images.map(i=>i.naturalWidth)),[448,1,1]);
      await page.waitForFunction(persisted,{name:database,count:rows.length});
      // Reject malformed batches before any operation reaches the server.
      const invalid=await page.evaluate(async key=>{
        const bad=[{hashes:[]},{hashes:Array(25).fill(key)},{hashes:[key.toUpperCase()]},
          {hashes:[[key]]},{hashes:[key],extra:true},{hashes:key}];
        return Promise.all(bad.map(async data=>(await fetch('/api',{
          method:'POST',body:JSON.stringify({op:'previews',...data})
        })).status));
      },hashes[0]);
      assert.deepEqual(invalid,Array(6).fill(400));
      assert.equal(batches.length,3);
      // Keep the original digest but restore a valid, obsolete one-pixel
      // display record. Current records must remain usable on this reload.
      await page.evaluate(async({database,key})=>{
        const open=indexedDB.open(database);
        const db=await new Promise((resolve,reject)=>{
          open.onsuccess=()=>resolve(open.result);
          open.onerror=()=>reject(open.error);
        });
        try{
          const canvas=document.createElement('canvas');
          canvas.width=canvas.height=1;
          const data=Uint8Array.from(atob(canvas.toDataURL('image/jpeg').split(',')[1]),
            c=>c.charCodeAt(0)).buffer;
          const tx=db.transaction('pictures','readwrite');
          tx.objectStore('pictures').put({key,data,type:'image/jpeg'},key);
          await new Promise((resolve,reject)=>{
            tx.oncomplete=resolve;
            tx.onabort=()=>reject(tx.error);
          });
        }finally{db.close();}
      },{database,key:hashes[0]});
      await page.reload({waitUntil:'domcontentloaded'});
      await page.waitForFunction(()=>{
        const tiles=document.querySelectorAll('#collection[aria-busy=false] .tile .art img');
        return tiles.length===3&&[...tiles].every(img=>img.complete&&img.naturalWidth);
      });
      assert.deepEqual(await page.locator('#collection .tile .art img')
        .evaluateAll(images=>images.map(i=>i.naturalWidth)),[448,1,1]);
      assert.deepEqual(batches.slice(3),[hashes[0]]);
      assert.deepEqual(errors,[]);
    }finally{await fresh.close();}
  }

  async function sourceChange(delayed) {
    const context=await browser.newContext({serviceWorkers:'block'});
    const page=await context.newPage();
    const previous=albums(1)[0], replacement=albums(2)[2];
    let current=previous,previews=0,previewBytes=0,fallbackBytes=0;
    let startOld,finishOld;
    const oldStarted=new Promise(resolve=>{startOld=resolve;});
    const oldReply=new Promise(resolve=>{finishOld=resolve;});
    try{
      const encoded=await page.evaluate(()=>{
        const canvas=document.createElement('canvas');
        canvas.width=canvas.height=448;
        return canvas.toDataURL('image/jpeg').split(',')[1];
      });
      await attach(context,{
        async call(req){
          if(req.op==='state')return ok({rev:0,track:null,queue:[],owner:null,playing:false,occurrence:0});
          if(req.op==='search'){
            if(current===replacement&&!delayed){
              const {catalog_generation,...legacy}=replacement;
              return ok({items:[legacy],next:null});
            }
            return ok({items:[current],next:null,previews:true});
          }
          assert.equal(req.op,'previews');
          if(current===previous&&delayed){
            startOld();
            await oldReply;
            return {ok:false,error:'invalid'};
          }
          if(current===replacement){
            previews++;
            if(!delayed)return {ok:false,error:'invalid'};
            previewBytes+=Buffer.byteLength(encoded,'base64');
          }
          assert.deepEqual(req.hashes,[current.cover]);
          return ok({conversion:'sRGB-1',count:1,pictures:{[current.cover]:encoded}});
        },
        async cover(key,small){
          const data=art.get(key).data;
          if(small&&key===replacement.cover)fallbackBytes+=data.length;
          return {mime:'image/png',data};
        },
      });
      await page.goto(origin);
      const tile=album=>page.locator('#collection .tile').filter({hasText:album});
      const settled=()=>page.waitForFunction(()=>document.querySelector('#collection .tile img')?.naturalWidth>0);
      await tile(previous.album).waitFor();
      if(delayed)await oldStarted;
      else await settled();
      current=replacement;
      await page.locator('#library').click();
      await tile(replacement.album).waitFor();
      assert.equal(await tile(previous.album).count(),0);
      finishOld();
      await settled();
      const width=await tile(replacement.album).locator('img').evaluate(node=>node.naturalWidth);
      const actual={width,previews,previewBytes,fallbackBytes};
      if(delayed)assert.deepEqual(actual,{
        width:448,previews:1,previewBytes:Buffer.byteLength(encoded,'base64'),fallbackBytes:0,
      },'A delayed error from the old catalog disabled replacement previews');
      else assert.deepEqual(actual,{
        width:1,previews:0,previewBytes:0,fallbackBytes:art.get(replacement.cover).data.length,
      },'A legacy replacement inherited the previous catalog’s preview capability');
    }finally{
      finishOld();
      await context.close();
    }
  }

  async function visit(mode,rows) {
    const page = await ctx.newPage();
    page.setDefaultTimeout(30_000);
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
      if (mode==='warm' || mode==='changed'||mode==='sparse') {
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
      if (mode==='cold'){
        await page.waitForFunction(persisted,{name:database,count:rows.length});
        // The old document must cancel artwork before WebKit tears down
        // fetch access. A canceled navigation must be able to paint again.
        const resumed=await page.evaluate(async()=>{
          const api=await import('/visual.js');
          const original=window.fetch,key='9'.repeat(64);
          const tile=document.createElement('div');
          tile.textContent='cover';
          document.body.prepend(tile);
          let reads=0,first,complete;
          try{
            window.fetch=(url,options)=>{
              if(url!=='/art/'+key+'/small')return original(url,options);
              reads++;
              if(reads>1)return new Promise(resolve=>{complete=resolve;});
              first=options.signal;
              return new Promise((_,reject)=>first.addEventListener('abort',()=>reject(first.reason),{once:true}));
            };
            api.sleeve(tile,key);
            for(let i=0;i<90&&!first;i++)await new Promise(requestAnimationFrame);
            window.dispatchEvent(new Event('beforeunload'));
            const stopped=first?.aborted;
            await new Promise(requestAnimationFrame);
            const paused=reads;
            window.dispatchEvent(new Event('focus'));
            for(let i=0;i<90&&reads<2;i++)await new Promise(requestAnimationFrame);
            return [stopped,paused,reads];
          }finally{
            window.fetch=original;
            api.dropSleeve(tile);
            tile.remove();
            complete?.(new Response('',{status:404}));
          }
        });
        assert.deepEqual(resumed,[true,1,2]);
        await page.setViewportSize({width:320,height:800});
        await select(rows[0]);
        assert.equal(await page.innerText('#artist'),rows[0].artist);
        assert.equal(await page.innerText('#year'),'2001');
        assert.ok(await page.evaluate(()=>{
          const artist=document.getElementById('artist'),year=document.getElementById('year');
          const a=artist.getBoundingClientRect(),y=year.getBoundingClientRect();
          return artist.scrollWidth>artist.clientWidth&&getComputedStyle(artist).textOverflow==='ellipsis'&&
            y.width>0&&y.left>=a.right-1&&y.right<=innerWidth&&y.top>=a.top-1&&y.bottom<=a.bottom+1;
        }));
        await select(rows[1]);
        assert.ok(await page.locator('#year').isHidden());
        assert.equal(await page.innerText('#credit'),rows[1].artist);
      }
      if (mode==='denied') assert.ok(await page.evaluate(()=>window.visualDenied));
      if (mode==='warm'||mode==='sparse') {
        assert.deepEqual(small,[],'Warm gallery fetched thumbnails');
        assert.ok(await tiles.locator('img').evaluateAll(images=>images.every(img=>img.src.startsWith('blob:'))),
          'Warm grid bypassed stored thumbnails with full artwork URLs');
      } else if (mode==='changed') {
        assert.ok(small.includes(rows[2].cover),'Replacement cover was not requested');
        assert.ok(!small.includes(hashes[2]),'Old cover was requested');
      } else assert.deepEqual(new Set(small),new Set(rows.map(row=>row.cover)));
      if (mode==='warm') {
        const result=await page.evaluate(async ({name,key})=>{
          const api=await import('/visual.js');
          const memory=new api.PreviewCache();
          const medium=new Blob([new Uint8Array(256*1024)]);
          for(let i=0;i<96;i++)memory.set(i,medium);
          for(let i=0;i<96;i++)memory.get(i);
          for(let i=96;i<192;i++)memory.set(i,medium);
          let bytes=0;
          for(let i=0;i<192;i++)bytes+=memory.get(i)?.size||0;

          // Do not allow an onload or onerror event before disposal.
          const create=URL.createObjectURL,revoke=URL.revokeObjectURL;
          const active=new Set();
          let created=0;
          URL.createObjectURL=blob=>{
            const u=create.call(URL,blob);
            created++;active.add(u);return u;
          };
          URL.revokeObjectURL=u=>{active.delete(u);revoke.call(URL,u);};
          try {
            const a=document.createElement('div'),b=document.createElement('div');
            api.sleeve(a,key);
            api.sleeve(b,key);
            api.dropSleeve(a);
            api.resetSleeves();
          } finally { URL.createObjectURL=create;URL.revokeObjectURL=revoke; }

          // One missing slot beyond the first live page must invalidate the strip.
          await new Promise((resolve,reject)=>{
            const request=indexedDB.open(name);
            request.onerror=()=>reject(request.error);
            request.onsuccess=()=>{
              const db=request.result,tx=db.transaction('catalog','readwrite');
              const store=tx.objectStore('catalog'),get=store.get('strip');
              get.onsuccess=()=>{
                const saved=get.result;
                delete saved.cards[2];
                store.put(saved,'strip');
              };
              tx.oncomplete=()=>{db.close();resolve();};
              tx.onabort=()=>reject(tx.error);
            };
          });
          return [bytes,created,active.size];
        },{name:database,key:rows[0].cover});
        assert.deepEqual(result,[24*1024*1024,2,0]);
      }
      if(mode==='denied'){
        // Exercise the native batch contract independent of transport and IDB.
        const batches=await page.evaluate(async rows=>{
          const api=await import('/visual.js');
          try{await api.clearVisuals();}catch{}
          const calls=[],canvas=document.createElement('canvas');
          const jpeg=size=>{
            canvas.width=canvas.height=size;
            return canvas.toDataURL('image/jpeg').split(',')[1];
          };
          const pixels=jpeg(96),grid=jpeg(448);
          // A live legacy server can return both unconverted sizes even
          // after the local player has upgraded. Fall back to the original.
          const {cover}=rows[0],legacy=document.createElement('div');
          document.body.append(legacy);
          api.primeShelf({items:rows,previews:true,
            shelf:{cards:rows,pictures:{[cover]:pixels}}},
            async()=>({pictures:{[cover]:grid},count:1}));
          api.sleeve(legacy,cover);
          const stale=!!legacy.firstChild;
          for(let i=0;i<100&&!legacy.firstChild?.naturalWidth;i++)
            await new Promise(requestAnimationFrame);
          const fallback=legacy.firstChild?.naturalWidth;
          api.dropSleeve(legacy);
          legacy.remove();
          try{await api.clearVisuals();}catch{}
          api.primeShelf({items:rows,previews:true,shelf:{conversion:'sRGB-1',cards:rows,
            pictures:Object.fromEntries(rows.map(row=>[row.cover,pixels]))}},async(op,{hashes})=>{
              calls.push([op,hashes.length]);
              return {conversion:'sRGB-1',pictures:{[hashes[0]]:grid},count:1};
          });
          const nodes=rows.map(({cover})=>{
            const tile=document.createElement('div');
            document.body.append(tile);
            api.sleeve(tile,cover);
            return tile;
          });
          const placeholders=nodes.every(node=>node.querySelector('img'));
          for(let i=0;i<100&&!nodes.every(n=>n.firstChild?.naturalWidth===448);i++)
            await new Promise(requestAnimationFrame);
          const widths=nodes.map(n=>n.firstChild?.naturalWidth);
          for(const n of nodes){api.dropSleeve(n);n.remove();}
          return {calls,widths,placeholders,stale,fallback};
        },rows);
        assert.deepEqual(batches,{calls:[['previews',3],['previews',2],['previews',1]],
          widths:[448,448,448],placeholders:true,stale:false,fallback:1});
        const fairness=await page.evaluate(async rows=>{
          const originalFetch=window.fetch,seen=new Set();
          const api=await import('/visual.js');
          const canvas=document.createElement('canvas');
          canvas.width=canvas.height=1;
          const picture=await new Promise(resolve=>canvas.toBlob(resolve));
          const holder=document.createElement('div');
          document.body.prepend(holder);
          const nodes=[];
          let requested=0;
          try{
            window.fetch=async(path,opts)=>{
              if(!String(path).endsWith('/small'))return originalFetch(path,opts);
              seen.add(path);
              return new Response(picture);
            };
            api.primeShelf({items:rows,previews:true},async(op,{hashes})=>{
              requested+=hashes.length;
              return {conversion:'sRGB-1',count:hashes.length,pictures:{}};
            });
            // Simulate many visible misses. A full batch must not consume
            // every slot before the first fallback can start.
            for(let i=1;i<=256;i++){
              const node=document.createElement('span');
              node.textContent='.';
              holder.append(node);
              nodes.push(node);
              api.sleeve(node,i.toString(16).padStart(64,'0'));
            }
            holder.scrollIntoView();
            for(let n=0;n<480&&seen.size<256;n++)await new Promise(requestAnimationFrame);
            return [seen.size,requested];
          }finally{
            window.fetch=originalFetch;
            for(const node of nodes)api.dropSleeve(node);
            holder.remove();
          }
        },rows);
        assert.equal(fairness[0],256,'Missing previews starved original covers');
        assert.ok(fairness[1]>0&&fairness[1]<=256,'Repeated preview misses');
        const transition=await page.evaluate(async rows=>{
          const api=await import('/visual.js');
          const audio=document.getElementById('audio'),fetchReal=window.fetch;
          const canvas=document.createElement('canvas');
          const pic=await new Promise(resolve=>canvas.toBlob(resolve));
          const holder=document.createElement('div'),nodes=[];
          holder.hidden=true;
          document.body.prepend(holder);
          let probes=0,unblock;
          const gate=new Promise(resolve=>{unblock=resolve;});
          const add=(id,container)=>{
            const node=document.createElement('span');
            node.textContent='visible';
            container.prepend(node);
            nodes.push(node);
            api.sleeve(node,id.toString(16).padStart(64,'0'));
            return node;
          };
          try{
            window.fetch=async(path,opts)=>{
              if(!String(path).endsWith('/small'))return fetchReal(path,opts);
              await gate;
              return new Response(pic);
            };
            api.primeShelf({items:rows,previews:true},async(op,{hashes})=>{
              probes+=hashes.length;
              return {conversion:'sRGB-1',count:hashes.length,pictures:{}};
            });
            for(let k=500;k<548;k++)add(k,holder);
            for(let i=0;i<60&&probes<35;i++)await new Promise(requestAnimationFrame);
            // Suspend idle work without starting audio. The missed keys are
            // now offscreen and cannot drain until after playback.
            Object.defineProperty(audio,'paused',{configurable:true,value:false});
            const front=add(800,document.body);
            front.scrollIntoView();
            unblock();
            for(let i=0;i<90&&!front.firstChild?.naturalWidth;i++)await new Promise(requestAnimationFrame);
            return [probes>=35,!!front.firstChild?.naturalWidth];
          }finally{
            unblock();
            delete audio.paused;
            window.fetch=fetchReal;
            for(const node of nodes){api.dropSleeve(node);node.remove();}
            holder.remove();
          }
        },rows);
        assert.deepEqual(transition,[true,true],'Offscreen preview misses blocked playback scrolling');
        assert.equal(await page.evaluate(async()=>{
          try { await (await import('/visual.js')).clearVisuals();return false; }
          catch {return true;}
        }),true);
      }
      assert.deepEqual(errors,[]);
    } finally {
      resume();
      await page.close();
    }
  }
  try {
    // attach installs the catch-all context route, with no server or network fallback.
    await preparedGrid();
    await sourceChange(false);
    await sourceChange(true);
    await attach(ctx,bridge);
    await visit('cold',albums(1));
    await visit('warm',albums(1));
    await visit('sparse',albums(1));
    await visit('changed',albums(2));
    await visit('denied',albums(2));
  } finally { await ctx.close(); }
}
module.exports={visual};
