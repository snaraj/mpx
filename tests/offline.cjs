// Offline-only tests. Serve fixed demo bytes via intercepted in-process requests.
const assert=require('node:assert/strict');
const fs=require('node:fs'),path=require('node:path');
const {createHash}=require('node:crypto');

async function exercise(items){
  const loc=await import('/local.js'),[a,b]=items,original=window.fetch;
  function ok(value,label){if(!value)throw Error(label);}
  async function rejects(promise,expected){
    try{await promise;}catch(e){
      ok(e.name===expected||e.message.includes(expected),'expected '+expected+', got '+e.name);
      return;
    }
    throw Error('missing rejection '+expected);
  }
  const count=async n=>ok((await loc.savedItems()).length===n,'catalog count');
  const starts=[];
  let fault='';
  window.fetch=async(url,opts)=>{
    if(url.startsWith('/audio/')){
      const start=Number(opts.headers.Range.slice(6).split('-')[0]);
      starts.push(start);
      if(fault==='disconnect'&&start===524288)return new Response(null,{status:503});
      if(fault==='range')return new Response(null,{status:206});
    }
    const reply=await original(url,opts);
    if((fault==='cover'&&url.startsWith('/art/'))||(fault==='audio'&&url.startsWith('/audio/'))){
      const data=new Uint8Array(await reply.arrayBuffer());
      data[data.length-1]^=1;
      return new Response(data,{status:reply.status,headers:reply.headers});
    }
    return reply;
  };
  try{
    fault='range';
    await rejects(loc.save({...a,size:2**30+17}),'Source unavailable');
    ok(starts.length===1,'large file rejected before fetch');
    await loc.discard((await loc.pendingItems())[0]);
    fault='disconnect';
    await rejects(loc.save(a),'Source unavailable');
    await count(0);
    const pending=(await loc.pendingItems())[0];
    ok(pending.offset===524288,'checkpoint');
    fault='cover';
    starts.length=0;
    await rejects(loc.save(a),'Artwork changed');
    ok(starts[0]===524288,'retry downloaded prefix');
    await count(0);
    ok(!await loc.localAudio(pending.id)&&!await loc.localCover(a.cover),'partial publication');
    await rejects(loc.discard(pending),'changed in another window');
    fault='';
    starts.length=0;
    await loc.save(a);
    ok(!starts.length,'cover retry fetched audio');
    const [first]=await loc.savedItems();
    ok((await loc.localAudio(first.id)).size===a.size,'size');
    await loc.rename(first,'Edited offline');
    await rejects(loc.rename(first,'stale'),'changed in another window');
    await rejects(loc.remove(first),'changed in another window');
    await rejects(loc.save(a),'ConstraintError');
    const [edited]=await loc.savedItems();
    const copy=await loc.localAudio(first.id);
    let offset=4;
    for(let i=0;i<32;i++){
      const header=new DataView(await copy.slice(offset,offset+4).arrayBuffer()).getUint32(0);
      if((header>>>24&127)===4)break;
      offset+=4+(header&0xffffff);
    }
    ok(edited.title==='Edited offline'&&
      (await copy.slice(offset,offset+4096).text()).includes('TITLE=Edited offline'),'title overlay');
    fault='audio';
    await rejects(loc.save(b),'File changed');
    ok(!(await loc.pendingItems()).length,'bad digest retained');
    fault='';
    const ctl=new AbortController();
    await rejects(loc.save(b,p=>{if(p>0)ctl.abort();},ctl.signal),'AbortError');
    await count(1);
    ok((await loc.pendingItems())[0].offset===524288,'cancelled checkpoint');
    // A persisted prefix is untrusted, even when its length is still correct.
    const db=await new Promise((resolve,reject)=>{
      const request=indexedDB.open('mpx-copies');
      request.onsuccess=()=>resolve(request.result);
      request.onerror=()=>reject(request.error);
    });
    try{
      const job=(await loc.pendingItems())[0];
      await new Promise((resolve,reject)=>{
        const tx=db.transaction('chunks','readwrite');
        tx.oncomplete=resolve;
        tx.onabort=()=>reject(tx.error);
        tx.objectStore('chunks').put(new ArrayBuffer(524288),[job.id,0]);
      });
    }finally{db.close();}
    await rejects(loc.save(b),'File changed');
    await count(1);
    ok(!(await loc.pendingItems()).length,'corrupt checkpoint retained');
    await loc.save(b);
    await loc.remove(edited);
    ok(await loc.localCover(a.cover),'shared cover removed');
    const [other]=await loc.savedItems();
    await loc.remove(other);
    ok(!await loc.localCover(a.cover)&&!await loc.localAudio(other.id),'orphaned data');
    await loc.save(a);
    await rejects(loc.rename(first,'stale copy'),'changed in another window');
    await rejects(loc.remove(first),'changed in another window');
    await loc.remove((await loc.savedItems())[0]);
    await count(0);

    // A late response must not recreate a discarded transfer.
    const wrapped=window.fetch;
    let release,entered;
    const gate=new Promise(resolve=>{release=resolve;});
    const held=new Promise(resolve=>{entered=resolve;});
    window.fetch=async(url,opts)=>{
      if(url.startsWith('/audio/')){entered();await gate;}
      return wrapped(url,opts);
    };
    const stale=loc.save(a);
    await held;
    await loc.discard((await loc.pendingItems())[0]);
    release();
    await rejects(stale,'changed in another window');
    ok(!(await loc.pendingItems()).length,'stale write');

    // Drive the ordinary album UI.
    const get=id=>document.getElementById(id);
    const wait=async(test,label)=>{
      const until=performance.now()+14000;
      while(!test()){
        if(performance.now()>until)throw Error('timeout '+label);
        await new Promise(resolve=>setTimeout(resolve,25));
      }
    };
    const notice=text=>wait(()=>get('notice').textContent.includes(text),text);
    let cancel=true;
    window.fetch=async(url,opts)=>{
      if(cancel&&url.startsWith('/audio/')&&opts.headers.Range.startsWith('bytes=524288-')){
        cancel=false;
        get('cancelDownload').click();
        throw new DOMException('Cancelled','AbortError');
      }
      return wrapped(url,opts);
    };
    await wait(()=>get('tracks').children.length===2,'app album');
    ok(!get('description').querySelector('#saveAlbum'),'duplicate save action');
    get('download').click();
    await wait(()=>get('saveSong'),'offline status');
    ok(get('panel').open&&!get('saveSong').disabled&&!get('saveAlbum').disabled,'save scopes');
    get('saveSong').click();
    ok(!get('panel').open&&get('download').disabled&&get('download').ariaLabel.startsWith('Download 1 of 1')
      &&get('download').title===get('download').ariaLabel,'download progress');
    await notice('Download cancelled');
    await count(0);
    await wait(()=>!get('incompleteDownloads').hidden,'pending controls');
    get('incompleteDownloads').click();
    const resume=()=>Array.from(get('body').querySelectorAll('button')).find(b=>b.textContent==='Resume');
    await wait(resume,'resume control');
    starts.length=0;
    resume().click();
    await notice('Saved and verified');
    ok(starts[0]===524288,'resume button restarted');
    await count(1);
    get('download').click();
    await wait(()=>get('saveSong'),'offline status');
    ok(get('saveSong').disabled&&!get('saveAlbum').disabled,'remaining album available');
    get('saveAlbum').click();
    await notice('2 tracks offline · 1 newly saved');
    await count(2);
    get('download').click();
    await wait(()=>get('saveSong'),'offline status');
    ok(get('saveSong').disabled&&get('saveAlbum').disabled,'saved album status');
    get('panel').close();
    get('saved').click();
    await wait(()=>!get('removeOffline').hidden&&get('tracks').children.length===2,'saved view');
    get('removeOffline').click();
    get('confirmRemove').click();
    await notice('Removed from this device');
    await count(1);
    get('library').click();
    await wait(()=>get('removeOffline').hidden&&get('tracks').children.length===2,'collection');
  }finally{window.fetch=original;}
}

async function playlist([a,b]){
  const loc=await import('/local.js'),original=window.fetch,get=id=>document.getElementById(id);
  const ok=(value,label)=>{if(!value)throw Error(label);};
  async function wait(test,label){
    const until=performance.now()+14000;
    while(!test()){
      if(performance.now()>until)throw Error('timeout '+label);
      await new Promise(resolve=>setTimeout(resolve,25));
    }
  }
  const notice=text=>wait(()=>get('notice').textContent.includes(text),text);
  async function failure(reason){
    await notice('Playlist not saved');
    ok(get('notice').textContent==='Playlist not saved. '+reason,'offline failure message');
  }
  let checks=0,changed=false,interrupt=(await loc.savedItems()).length?'':a.id;
  let list={name:'Test',id:'offline-test',rev:2,tracks:[a.id,b.id,a.id]};
  window.fetch=async(url,opts)=>{
    if(interrupt&&url.startsWith('/audio/'+interrupt+'/'))return new Response(null,{status:503});
    if(url==='/api'){
      const req=JSON.parse(opts.body);
      if(req.op==='playlists'){
        ok(['list','check'].includes(req.action),'unexpected playlist write');
        if(req.action==='check')checks++;
        const result=req.action==='list'?{lists:[list]}:{current:req.expected===list.rev&&(!changed||checks%2===1)};
        return new Response(JSON.stringify({ok:true,result}));
      }
    }
    return original(url,opts);
  };
  try{
    const open=()=>document.querySelector('[data-playlist="offline-test"]');
    const action=()=>document.querySelector('[data-action="offline"]');
    async function save(label){
      get('playlists').click();
      await wait(open,'test playlist');
      open().click();
      await wait(()=>action()?.textContent===label,'playlist save');
      action().click();
    }
    if(interrupt){
      const unavailable='Source unavailable. Try again when connected.';
      await save('Save playlist offline');
      await failure(unavailable);
      ok(!(await loc.savedPlaylists()).length&&!(await loc.savedItems()).length,'empty publication');
      get('notice').textContent='';
      interrupt=b.id;
      await save('Save playlist offline');
      await failure('1 track offline. '+unavailable);
      ok(!(await loc.savedPlaylists()).length&&(await loc.savedItems()).length===1,'partial publication');
      interrupt='';
      checks=0;
    }
    await save('Save playlist offline');
    await notice('Playlist saved offline');
    ok((await loc.savedItems()).length===2,'wrong number of copies');
    ok(checks===2&&get('audio').paused,'playlist revision or playback');
    const firstList=(await loc.savedPlaylists())[0];
    const key=t=>t.id+':'+t.sha256;
    ok(firstList.name==='Test'&&firstList.tracks.join()===list.tracks.map(id=>key(id===a.id?a:b)).join(),'snapshot order');
    // The source changes during a save. Keep the previous snapshot intact.
    list={...list,name:'Updated',rev:3,tracks:[b.id,b.id,a.id]};
    changed=true;
    await save('Update offline playlist');
    await failure('2 tracks offline. Playlist changed. Reopen Playlists before saving again.');
    ok((await loc.savedPlaylists())[0].token===firstList.token,'conflict replaced playlist');
    changed=false;
    await save('Update offline playlist');
    await notice('Playlist saved offline');
    const all=await loc.savedPlaylists();
    ok(all.length===1&&all[0].name==='Updated'&&all[0].tracks.join()===[key(b),key(b),key(a)].join(),'update');
    for(const work of [loc.deletePlaylistCopy,loc.openPlaylistCopy]){
      const error=await work(firstList).then(()=>null,e=>e);
      ok(error?.message.includes('changed'),'stale snapshot accepted');
    }
  }finally{window.fetch=original;}
}

// Node driver

async function disconnected(page,[a,b]){
  await page.waitForSelector('#saved[aria-pressed=true]');
  const action=key=>page.locator('[data-action="'+key+'"]');
  async function open(){
    await page.click('#playlists');
    await page.click('[data-playlist="library:offline-test"]');
    await action('play').waitFor();
  }
  await open();
  assert.deepEqual(await page.locator('.ml-row strong').allTextContents(),[b.title,b.title,a.title]);
  await action('show').click();
  await page.waitForSelector('#album:text-is("Updated")');
  assert.ok(await page.locator('#edition').isVisible());
  assert.deepEqual(await page.locator('#tracks .track').evaluateAll(rows=>rows.map(r=>r.dataset.track)),
    [b,b,a].map(t=>t.id+':'+t.sha256));
  await page.click('#play');
  async function position(n){
    await page.waitForFunction(n=>document.getElementById('edition').textContent.endsWith(n+' of 3')&&
      window.graph?.frames>0&&document.getElementById('toggle').dataset.output==='continuous',n);
  }
  await position(1);
  await page.click('#queue');
  assert.deepEqual(await page.locator('.ml-row strong').allTextContents(),[b.title,a.title]);
  await page.keyboard.press('Escape');
  await page.click('#next');
  await position(2);
  // A pending system action may outlive its permission while the playlist
  // is being verified in IndexedDB, even if permission is immediately restored.
  await page.evaluate(()=>{
    const handlers=window.systemCallbacks={};
    Object.defineProperty(navigator,'mediaSession',{configurable:true,value:{
      setActionHandler(name,action){handlers[name]=action;},
      setPositionState(){}
    }});
    window.setControls=enabled=>{
      localStorage.setItem('mpx.controls.v1',enabled?'1':'0');
      dispatchEvent(new Event('mpxcontrolschange'));
    };
    setControls(true);
    graph.advance(.4);
  });
  await page.waitForFunction(()=>!!systemCallbacks.nexttrack);
  await page.evaluate(async()=>{
    const original=graph;
    for(const name of ['nexttrack','play']){
      if(name==='play')await document.getElementById('toggle').onclick();
      const action=systemCallbacks[name]();
      setControls(false);
      setControls(true);
      await action;
      if(graph!==original||!document.getElementById('edition').textContent.endsWith('2 of 3'))
        throw Error('Revoked system command changed offline occurrence');
      if(name==='play'&&(graph.frames||document.getElementById('toggle').ariaLabel!=='Play'))
        throw Error('Revoked system Play resumed a playlist');
    }
    setControls(false);
    await document.getElementById('toggle').onclick();
  });
  await position(2);
  // Issue both commands in one turn, before IndexedDB can finish the first.
  await page.evaluate(async()=>{
    const press=id=>document.getElementById(id).onclick();
    const original=graph;
    for(const command of ['next','toggle']){
      await Promise.all([press(command),press('toggle')]);
      if(graph!==original||graph.frames||document.getElementById('toggle').ariaLabel!=='Play')
        throw Error('Late playlist command overrode Pause');
    }
    await press('play');
    if(graph!==original)throw Error('Resume restarted the occurrence');
    const count=outputs.length;
    await Promise.all([press('next'),document.querySelectorAll('#tracks .track button')[1].onclick()]);
    if(outputs.length!==count+1||!document.getElementById('edition').textContent.endsWith('2 of 3'))
      throw Error('Late Next overrode a newer track selection');
  });
  await position(2);
  await page.click('#prev');
  await position(1);
  async function prepareJoin(){
    await page.locator('#seek').evaluate(bar=>{
      window.beforeSeek=graph.live[0];
      bar.value='96';
      bar.dispatchEvent(new Event('input',{bubbles:true}));
    });
    await page.waitForFunction(()=>!graph.live.includes(beforeSeek)&&graph.frames>=3*graph.sampleRate);
  }
  await prepareJoin();
  await page.evaluate(()=>{window.prepared=graph.live.at(-1);});
  // A title belongs to every occurrence of this copy. Keep the playlist
  // and its current index across the edit and the following natural join.
  const renamed='Revised offline';
  await page.click('#download');
  const name=page.getByRole('textbox',{name:'Offline title'});
  await name.fill(renamed);
  await name.press('Tab');
  await page.keyboard.press('Enter');
  await page.waitForFunction(()=>document.getElementById('notice').textContent==='Updated on this device');
  assert.equal(await page.locator('#song').textContent(),renamed);
  assert.equal(await page.locator('#album').textContent(),'Updated');
  assert.equal(await page.locator('#edition').textContent(),'Offline playlist · 1 of 3');
  assert(await page.locator('#download:focus').count());
  const viewport=page.viewportSize();
  for(const width of [320,390]){
    await page.setViewportSize({width,height:844});
    assert(await page.evaluate(index=>{
      const rect=selector=>document.querySelector(selector).getBoundingClientRect();
      const note=rect('#notice'),button=document.querySelectorAll('#tracks button')[index];
      const box=button.getBoundingClientRect();
      return note.width>0&&note.height>0&&note.top>=rect('#description .actions').bottom&&
        note.bottom<=rect('#tracks').top&&
        button.contains(document.elementFromPoint(box.x+box.width/2,box.y+box.height/2));
    },width===320?2:1),'Edit confirmation covers controls or tracks at '+width);
  }
  await page.setViewportSize(viewport);
  assert.deepEqual(await page.locator('#tracks .track b').allTextContents(),[renamed,renamed,a.title]);
  await page.click('#queue');
  assert.deepEqual(await page.locator('.ml-row strong').allTextContents(),[renamed,a.title]);
  await page.keyboard.press('Escape');
  // Advance the actual rolling scheduler across both joins with no audio destination.
  for(const n of [2,3]){
    if(n===3)await prepareJoin();
    else assert(await page.evaluate(()=>graph.live.includes(prepared)),'Title edit restarted prepared audio');
    await page.evaluate(()=>graph.advance(graph.live[0].at+2));
    await position(n);
    assert.equal(await page.locator('#song').textContent(),n===2?renamed:a.title);
  }
  await page.click('#toggle');
  // A second top-level player shares device storage but not playback state.
  const other=await page.context().newPage();
  try{
    await other.addInitScript(()=>{
      window.AudioContext=undefined;
      HTMLMediaElement.prototype.play=()=>{throw Error('Unexpected playback');};
    });
    await other.goto(page.url());
    await other.waitForSelector('#saved[aria-pressed=true]');
    const rejected=async id=>page.evaluate(async id=>{
      const get=id=>document.getElementById(id);
      const before=get('edition').textContent,count=outputs.length;
      get('notice').textContent='';
      await get(id).onclick();
      if(get('notice').parentElement!==document.body)throw Error('Playlist failure kept the inline success position');
      if(!get('notice').textContent.includes('Reopen Offline playlists')||
         get('edition').textContent!==before||get('toggle').ariaLabel!=='Play'||
         outputs.length!==count||outputs.some(ctx=>ctx.frames))throw Error('Stale playlist accepted by '+id);
    },id);
    await other.evaluate(async()=>{
      const loc=await import('/local.js');
      [window.snapshot]=await loc.savedPlaylists();
      await loc.deletePlaylistCopy(snapshot);
    });
    await rejected('play');
    await rejected('prev');
    // Publish a different order under the same key, retaining all recordings.
    const replace=()=>other.evaluate(async()=>{
      const db=await new Promise((resolve,reject)=>{
        const req=indexedDB.open('mpx-copies');
        req.onsuccess=()=>resolve(req.result);
        req.onerror=()=>reject(req.error);
      });
      try{
        await new Promise((resolve,reject)=>{
          const tx=db.transaction('snapshots','readwrite');
          tx.oncomplete=resolve;
          tx.onabort=()=>reject(tx.error);
          tx.objectStore('snapshots').put({...snapshot,token:crypto.randomUUID(),tracks:[...snapshot.tracks].reverse()});
        });
      }finally{db.close();}
    });
    await replace();
    await rejected('toggle');
    await open();
    await action('play').click();
    await position(1);
    assert.equal(await page.locator('#song').textContent(),a.title);
    await replace();
    await rejected('next');
    await rejected('toggle');

    // An album edit must not undo a newer choice of playlist while
    // waiting for an unnecessary second catalog read.
    await page.click('#grid');
    await page.waitForSelector('#edition',{state:'hidden'});
    await page.click('#download');
    await name.fill('From the album');
    await page.evaluate(()=>{
      document.getElementById('notice').textContent='';
      const get=window.readAll=IDBObjectStore.prototype.getAll;
      IDBObjectStore.prototype.getAll=function(...args){
        const request=get.apply(this,args);
        if(this.name!=='catalog')return request;
        IDBObjectStore.prototype.getAll=get;
        const held={};
        request.onsuccess=()=>{
          held.result=request.result;
          window.finishBrowse=()=>held.onsuccess();
        };
        return held;
      };
    });
    await page.getByRole('button',{name:'Save title'}).click();
    await page.waitForFunction(()=>window.finishBrowse||
      document.getElementById('notice').textContent==='Updated on this device');
    await open();
    await action('show').click();
    await page.waitForSelector('#edition:text-is("Offline playlist · 1 of 3")');
    await page.evaluate(()=>{IDBObjectStore.prototype.getAll=readAll;window.finishBrowse?.();});
    await page.waitForFunction(()=>document.getElementById('notice').textContent==='Updated on this device');
    assert.equal(await page.locator('#album').textContent(),'Updated');
    assert.equal(await page.locator('#edition').textContent(),'Offline playlist · 1 of 3');

    // Delay delivery of one committed edit. Another window may already have
    // produced a later title, or recreated the same bytes under a new token.
    for(const recreate of [false,true]){
      await open();
      await action('show').click();
      await page.waitForSelector('#edition:text-is("Offline playlist · 1 of 3")');
      await page.click('#download');
      await name.fill('Late edit');
      await page.evaluate(()=>{
        const put=IDBObjectStore.prototype.put;
        window.finishEdit=null;
        document.getElementById('notice').textContent='';
        IDBObjectStore.prototype.put=function(...args){
          if(this.name==='catalog'){
            IDBObjectStore.prototype.put=put;
            const tx=this.transaction,done=tx.oncomplete;
            tx.oncomplete=()=>{window.finishEdit=done;};
          }
          return put.apply(this,args);
        };
      });
      await page.getByRole('button',{name:'Save title'}).click();
      await page.waitForFunction(()=>!!window.finishEdit);
      await page.keyboard.press('Escape');
      const title=await other.evaluate(async recreate=>{
        const loc=await import('/local.js');
        const [row]=await loc.openPlaylistCopy((await loc.savedPlaylists())[0]);
        if(!recreate){
          await loc.rename(row,'Newer edit');
          return 'Newer edit';
        }
        // Keep the original chunks, resetting the overlay and copy identity.
        const db=await new Promise((resolve,reject)=>{
          const req=indexedDB.open('mpx-copies');
          req.onsuccess=()=>resolve(req.result);
          req.onerror=()=>reject(req.error);
        });
        try{
          await new Promise((resolve,reject)=>{
            const tx=db.transaction(['catalog','audio'],'readwrite');
            tx.oncomplete=resolve;
            tx.onabort=()=>reject(tx.error);
            tx.objectStore('catalog').put({...row,title:row.originalTitle,tags:{...row.tags,title:[row.originalTitle]},
              copyToken:crypto.randomUUID(),editRevision:0});
            tx.objectStore('audio').put({size:row.size,mime:row.mime},row.id);
          });
        }finally{db.close();}
        return row.originalTitle;
      },recreate);
      await open();
      await action('play').click();
      await position(1);
      assert.equal(await page.locator('#song').textContent(),title);
      await page.evaluate(()=>finishEdit());
      await page.waitForFunction(()=>document.getElementById('notice').textContent==='Updated on this device');
      assert.equal(await page.locator('#song').textContent(),title);
      assert.equal(await page.locator('#tracks .track b').first().textContent(),title);
      await page.click('#toggle');
      await page.click('#grid');
      assert.equal(await page.locator('#tracks .track b').first().textContent(),title,'Wrong album row');
    }
  }finally{await other.close();}
  await page.click('#removeOffline');
  await page.click('#confirmRemove');
  await page.waitForFunction(()=>document.getElementById('notice').textContent.includes('Removed from this device'));
  await open();
  assert(await action('play').isDisabled());
  assert.equal(await page.locator('.ml-missing').count(),1);
  await action('delete').click();
  await action('confirm-delete').click();
  await page.waitForSelector('[data-view="offline-playlists"] .ml-empty');
  assert.deepEqual(await page.evaluate(async()=>{
    const loc=await import('/local.js');
    return [(await loc.savedPlaylists()).length,(await loc.savedItems()).length];
  }),[0,1]);
}

async function hashes(){
  const source=fs.readFileSync(path.join(__dirname,'../web/local.js'),'utf8');
  const hashCode=source.split('// Version 1 audio')[0]+'\nexport {Sha256};';
  const {Sha256}=await import('data:text/javascript;base64,'+Buffer.from(hashCode).toString('base64'));
  for(const n of [0,1,55,56,63,64,65,127,128]){
    const bytes=Uint8Array.from({length:n},(_,i)=>i);
    assert.equal(new Sha256().update(bytes.buffer,true),createHash('sha256').update(bytes).digest('hex'));
  }
  // Cross the 32-bit bit-length boundary with one reusable buffer.
  const block=new Uint8Array(524288),sha=new Sha256(),ref=createHash('sha256');
  for(let i=0;i<1024;i++){
    block[0]=i;
    sha.update(block.buffer,false);
    ref.update(block);
  }
  const tail=Uint8Array.of(1,2,3);
  assert.equal(sha.update(tail.buffer,true),ref.update(tail).digest('hex'));
  console.log('SHA-256 padding and 512 MiB + 3 bytes passed');
}

async function main(){
  await hashes();
  if(process.argv[2]==='--hash-only')return;
  const args=process.argv.slice(2);
  const isolated=args.length===1&&args[0]==='--playlist-only';
  assert.ok(isolated||args.length===3&&args[1]==='serve','Pass the disposable demo binary, serve and index path');
  const {chromium}=require('playwright');
  const {Bridge,childEnv}=require('../tools/client.cjs');
  const {withPlayer,fixtureBridge,fixtures}=require('./gapless.cjs');
  const bridge=isolated?fixtureBridge(fixtures()):new Bridge(args);
  // withPlayer installs the existing silent clock and intercepted routes.
  // Closing each persistent context exits Chromium between visits.
  const tmp=fs.mkdtempSync(path.join(require('node:os').tmpdir(),'mpx-playlist-'));
  const browser={newContext:options=>chromium.launchPersistentContext(path.join(tmp,'profile'),{
    ...options,env:{...childEnv(),HOME:tmp},headless:true,chromiumSandbox:true,
    args:['--mute-audio','--disable-background-networking','--disable-sync','--no-first-run',
      '--host-resolver-rules=MAP * ~NOTFOUND']})};
  try{
    const rows=(await bridge.call({op:'search'})).result.items.slice(0,2);
    const items=[];
    for(const row of rows)items.push((await bridge.call({op:'detail',track:row.id,prepare:true})).result);
    assert.equal(items.length,2);
    assert.ok(items.every(t=>t.mime==='audio/flac'&&t.size>524288&&(isolated||t.cover)&&
      t.release===items[0].release&&t.cover===items[0].cover));
    await withPlayer(browser,bridge,async page=>{
      if(!isolated)await page.evaluate(exercise,items);
      await page.evaluate(playlist,items);
    });
    const requests=[];
    const offline={async call(r){
      if(!['search','state'].includes(r.op))requests.push(r.op);
      throw Error('Disconnected');
    }};
    await withPlayer(browser,offline,page=>disconnected(page,items));
    assert.deepEqual(requests,[]);
    if(!isolated)console.log('Offline resume, verification, stale writes, edits, cancellation and album passed');
    console.log('Playlist save, update, conflicts, disconnected replay, command ordering, two-window changes, missing tracks and removal passed');
  }finally{bridge.close?.();fs.rmSync(tmp,{recursive:true,force:true});}
}
main().catch(error=>{console.error(error.message);process.exitCode=1;});
