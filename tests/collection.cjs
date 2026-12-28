// UI regressions on the disposable fixture index only, including two source origins.
const {chromium}=require('playwright');
const {Bridge,attach,origin,folderOrigin,childEnv}=require('../tools/client.cjs');
const assert=require('node:assert/strict');

async function routeIsolation(){
  // Exercise the route guard with recording doubles so denial can be checked
  // without a real network or any side effect on a controller.
  for(const dual of [false,true]){
    let dispatch,calls=0;
    const hit=()=>{calls++;throw Error('unexpected dispatch');};
    const fake=()=>({call:hit,cover:hit,rescan:hit});
    await attach({route:(_,handler)=>{dispatch=handler;}},fake(),dual?fake():null);
    const asset='/art/'+'a'.repeat(64);
    for(const to of [origin,folderOrigin]){
      const other=to===origin?folderOrigin:origin;
      const blob='blob:'+to+'/12345678-abcd-4321-8765-000000000001';
      for(const [url,from,type,allow] of [
        [blob,to,'image',true],[blob,to,'xhr',true],[blob,to,'media',true],
        [blob,to,'script',false],[blob,other,'image',false],[blob+'?v',to,'image',false],
        [blob+'/',to,'image',false],['blob:'+to+'/not-an-object',to,'image',false]
      ]){
        let continued=false;
        await dispatch({request:()=>({url:()=>url,method:()=>'GET',resourceType:()=>type,
          isNavigationRequest:()=>false,frame:()=>({url:()=>from,parentFrame:()=>null})}),
          continue:()=>{continued=true;},abort:()=>{}});
        assert.equal(continued,allow&&(dual||to===origin));
      }
      for(const [name,method,from,header,nav=false] of [
        ['/api','POST',to,undefined],['/api','POST',to,other],['/api','POST','',to],
        ['/api','POST',other,to],['/api','GET',to,to],['/api','POST',to,to,true],
        ['/rescan','POST',other,to],['/rescan','POST',to,other],['/rescan','POST',to,to,true],
        [asset,'GET',other,other],[asset,'GET','',to],[asset,'GET',to,to,true],
        [asset,'POST',to,to],['/audio/'+'b'.repeat(32)+'/'+'c'.repeat(64)+'/10','GET',other,other],
        ['/?controller','POST',to,to,true],['/','GET',to,to,false]
      ]){
        for(const body of [{op:'state'},{op:'previews',hashes:['a'.repeat(64)]}]){
          let denied=false;
          await dispatch({request:()=>({url:()=>to+name,method:()=>method,
            isNavigationRequest:()=>nav,resourceType:()=>nav?'document':'fetch',
            frame:()=>({url:()=>from,parentFrame:()=>null}),headers:()=>({origin:header}),
            postData:()=>JSON.stringify(body)}),
            abort:()=>{denied=true;},fulfill:()=>{throw Error('denied request was fulfilled');}});
          assert(denied);
        }
      }
    }
    assert.equal(calls,0);
  }
}

async function recordingFolio(p, folder){
  const previous=folder.call, viewport=p.viewportSize();
  const source='https://example.invalid/entry?part=2&lang=en';
  const requests=[];
  const watch=req=>{if(req.url().includes('example.invalid'))requests.push(req.resourceType());};
  p.on('request',watch);
  // Keep the catalog's real selection, version and audio fields. Only augment
  // its disposable response, without depending on a particular title or artist.
  folder.call=async req=>{
    const reply=await previous(req);
    if(!reply.ok)return reply;
    if(req.op==='detail')return {ok:true,result:{...reply.result,
      notes:[{kind:'track',title:'Reading marker',text:'A <b>literal</b> line\nSecond line',
        source:'Source <em>marker</em>',url:source},
        {kind:'album',title:'Album marker',text:'Album text',source:'Print',url:'javascript:void(0)'}],
      tags:{...reply.result.tags,DESCRIPTION:['Description marker'],EXTRA:['One','Two']}}};
    if(req.op==='artist')return {ok:true,result:{...reply.result,bio:'Biography marker',
      credits:['Songwriter — One','Producer — One','Vocalist — Voice','Writer — Other',
        'Composer — Score','Lyricist — Words','Raw credit'],
      notes:[{kind:'artist',title:'Portrait marker',text:'Artist text',source:'Archive',url:source}]}};
    return reply;
  };
  const clipboard=await p.evaluateHandle(()=>{
    const original=Object.getOwnPropertyDescriptor(navigator,'clipboard');
    const writes=[];
    Object.defineProperty(navigator,'clipboard',{configurable:true,value:{
      async writeText(url){
        writes.push(url);
        if(writes.length>1)throw Error('unavailable');
      }
    }});
    return {writes,restore(){
      if(original)Object.defineProperty(navigator,'clipboard',original);
      else delete navigator.clipboard;
    }};
  });
  const panel=p.locator('#panel');
  const recording=panel.locator('[data-explore=recording]');
  const noOverflow=async()=>assert(await panel.evaluate(node=>node.scrollWidth<=node.clientWidth+1));
  try{
    await p.click('#info');
    await p.waitForSelector('dialog dd');
    await recording.getByText('Reading marker',{exact:true}).waitFor();
    assert.equal(await recording.locator('.folio-reading > :first-child').getAttribute('data-kind'),'track');
    assert.equal(await recording.locator('.folio-note').count(),2);
    assert.equal(await recording.locator('.folio-note b,.folio-note em,.folio-note a,.folio-note img').count(),0);
    assert.equal(await recording.locator('.folio-note cite').first().textContent(),'Source <em>marker</em>');
    assert.equal(await recording.locator('.folio-note .folio-prose').first().textContent(),'A <b>literal</b> line\nSecond line');
    assert.equal(await recording.locator('.folio-copy button').count(),1);
    assert.deepEqual(await clipboard.evaluate(c=>c.writes),[]);
    await recording.locator('.folio-copy button').click();
    await recording.getByText('Source URL copied.',{exact:true}).waitFor();
    assert.deepEqual(await clipboard.evaluate(c=>c.writes),[source]);
    assert.equal(await recording.locator('.folio-technical[open]').count(),0);
    await recording.locator('.folio-technical summary').click();
    await recording.locator('.folio-tags').getByText('One · Two',{exact:true}).waitFor();
    await noOverflow();
    await p.setViewportSize({width:320,height:640});
    await noOverflow();
    await recording.locator('.folio-hero .folio-artist').first().click();
    const artist=panel.locator('[data-explore=artist]');
    await artist.getByText('Portrait marker',{exact:true}).waitFor();
    await artist.getByText('Biography marker',{exact:true}).waitFor();
    for(const [field,value] of Object.entries({songwriter:'One',producer:'One',vocalist:'Voice',
      writer:'Other',composers:'Score',lyricist:'Words',credits:'Raw credit'})){
      assert.equal(await artist.locator('.artist-facts dd[data-field="'+field+'"]').textContent(),value);
    }
    await artist.locator('.folio-copy button').click();
    const fallback=artist.getByRole('textbox',{name:'Source URL to copy'});
    await fallback.waitFor();
    assert.equal(await fallback.inputValue(),source);
    assert(await fallback.evaluate(node=>node.readOnly&&node.selectionEnd-node.selectionStart===node.value.length));
    await noOverflow();
    await artist.locator('.artist-back').click();
    await recording.getByRole('button',{name:'Lyrics',exact:true}).click();
    await panel.locator('[data-explore=lyrics] .artist-back').click();
    await recording.locator('.folio-track[aria-current=true]').waitFor();
    assert.deepEqual(requests,[]);
  }finally{
    await p.keyboard.press('Escape');
    await p.setViewportSize(viewport);
    await clipboard.evaluate(c=>c.restore());
    await clipboard.dispose();
    p.off('request',watch);
    folder.call=previous;
  }
}

async function savedFolio(p){
  const result=await p.evaluate(async()=>{
    const {explore}=await import('/explore.js');
    const el=(tag,value,cls)=>{
      const node=document.createElement(tag);
      if(value!=null)node.textContent=value;
      if(cls)node.className=cls;
      return node;
    };
    const dialog=el('dialog'),body=el('div');
    dialog.append(body);
    document.body.append(dialog);
    dialog.showModal();
    const first={id:'one',album:'Release',album_artist:'Group',artist:'Group',title:'First',year:'2001',
      release:'r1',track_no:1,disc_no:1,cover:'b'.repeat(64),tags:{COMMENT:['Local comment'],
        artist_bio:['Local biography'],label:['Imprint'],composer:['Credit'],genre:['Style'],
        song_writer:['One','Two',' One '],PRODUCERS:['<b>Team</b> & Co'],producer:[' '],
        vocals:['Voice'],lyricist:['Words'],writer:['Other']}};
    const second={...first,id:'two',title:'Second',disc_no:2,cover:null};
    const edition={...second,id:'three',release:'r2',edition:'Expanded',year:'2004'};
    const unrelated={...second,id:'four',album_artist:'Other',artist:'Other',release:'r3',
      tags:{songwriter:['Unrelated'],producer:['Unrelated']}};
    const rows=[edition,unrelated,second,first];
    const choices=[],calls=[];
    const credits=()=>Object.fromEntries(Array.from(body.querySelectorAll('.artist-facts dd'),
      node=>[node.dataset.field,node.textContent]).filter(([field])=>
      ['songwriter','producer','vocalist','composers','lyricist','writer','credits'].includes(field)));
    let resolve,signal;
    const api=explore({el,button:(label,fn)=>{const b=el('button',label);b.onclick=fn;return b;},
      panel:()=>{body.replaceChildren();return body;},select:t=>choices.push(t.id),items:()=>rows,
      localCover:async()=>null,call:(op,data,s)=>{
        calls.push(op);
        if(calls.length!==1)throw Error('Unexpected request during saved view');
        signal=s;
        return new Promise(done=>{resolve=done;});
      }});
    try{
      const stale=api.recording(first);
      await api.recording(first,true);
      resolve({...first,notes:[{kind:'track',title:'Late',text:'Stale marker'}]});
      await stale;
      const tags=body.querySelector('.folio-reading').textContent;
      const initial={recordingCredits:credits(),aborted:signal.aborted,noStale:!body.textContent.includes('Stale marker'),
        facts:['Local comment','Local biography','Imprint','Credit','Style'].every(s=>tags.includes(s)),
        tracks:Array.from(body.querySelectorAll('.folio-track'),n=>n.dataset.track),
        editions:body.querySelectorAll('.folio-rail .folio-connections button').length,
        offline:!body.querySelector('img[src]')};
      await api.recording({...first,tags:{}},true);
      const story=body.querySelector('.folio-prose').textContent;
      const chronology=story.includes('2001')&&story.includes('2004')&&story.includes('2 releases');
      const note={kind:'track',title:'Marker',text:'Text',source:'Print',url:'',related:'Second'};
      await api.recording({...first,notes:[note,{...note,related:'second'}]},true);
      const matching=body.querySelectorAll('.folio-related');
      matching[0].click();
      const chosen=body.querySelector('.folio-track[aria-current=true]').dataset.track;
      body.querySelector('button.folio-track').click();
      rows.push({...second,id:'duplicate'});
      await api.recording({...first,notes:[note]},true);
      const ambiguous=body.querySelectorAll('.folio-related').length;
      await api.artist(first,true);
      const savedBio=body.querySelector('.artist-bio').textContent;
      const savedCredits=credits();
      await api.recording(null,true);
      const empty=!!body.querySelector('[role=status]')&&!body.querySelector('.folio-hero');
      return {...initial,chronology,matching:matching.length,chosen,choices,ambiguous,savedBio,savedCredits,empty,calls};
    }finally{dialog.close();dialog.remove();}
  });
  const expected={songwriter:'One · Two',producer:'<b>Team</b> & Co',vocalist:'Voice',
    composers:'Credit',lyricist:'Words',writer:'Other'};
  assert.deepEqual(result,{recordingCredits:expected,savedCredits:expected,
    aborted:true,noStale:true,facts:true,tracks:['one','two'],editions:1,offline:true,
    chronology:true,matching:1,chosen:'two',choices:['two','one'],ambiguous:0,savedBio:'Local biography',empty:true,calls:['detail']});
}

async function run(){
  await routeIsolation();
  const args=process.argv.slice(2);
  assert(args.length>0);
  const split=args.indexOf('--hosted'),last=args.indexOf('--slow');
  const q=args.indexOf('--queue');
  assert(split>0&&q>split&&last>q);
  const hosted=new Bridge(args.slice(split+1,q)),folder=new Bridge(args.slice(0,split));
  const browser=await chromium.launch({env:childEnv(),headless:true,chromiumSandbox:true,
    args:['--autoplay-policy=no-user-gesture-required','--host-resolver-rules=MAP * ~NOTFOUND']});
  try{
    const slow=require('./slow.cjs').slowReader(browser,args.slice(last+1));
    slow.catch(()=>{}); // Observe the result after the other concurrent checks.
    let scanned=0;
    folder.rescan=async()=>{scanned++;return true;};
    const call=folder.call.bind(folder);
    const tracks=(await call({op:'search'})).result.items;
    assert(tracks.length>2);
    const remoteTracks=(await hosted.call({op:'search'})).result.items;
    assert(remoteTracks.length&&!remoteTracks.some(t=>tracks.some(f=>f.id===t.id)));
    const untouched=(await hosted.call({op:'state'})).result;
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
    p.setDefaultTimeout(30_000);
    const click=sel=>p.locator(sel).first().click();
    const action=name=>click('#panel [data-action="'+name+'"]');
    const close=()=>p.keyboard.press('Escape');
    const ready=async()=>{
      await p.waitForSelector('#collection[aria-busy=false] .tile');
      assert.equal(await p.locator('.tile').count(),new Set(tracks.map(t=>t.release)).size);
    };
    await p.goto(folderOrigin);
    await ready();
    await click('#connection');
    await p.getByText('Scan for new music',{exact:true}).click();
    await p.getByText('Scan complete',{exact:true}).waitFor();
    assert.equal(scanned,1);
    await close();await ready();
    await click('#list');
    assert.equal(await p.locator('#collection .track').count(),tracks.length);
    await click('#grid');
    await recordingFolio(p,folder);
    await savedFolio(p);
    await click('#artist');
    await p.waitForFunction(()=>document.querySelector('#body').textContent.includes(document.querySelector('#artist').textContent));
    await close();await click('#artists');await p.waitForSelector('#panel[open] button');await close();
    await click('#lyrics');await p.getByText('A <b>test</b> marker',{exact:false}).first().waitFor();
    assert.equal(await p.locator('#body b').filter({hasText:'test'}).count(),0);
    await p.locator('#panel input[type=file]').setInputFiles({
      name:'notes.txt',mimeType:'text/plain',buffer:Buffer.from('Personal transcript marker')
    });
    await click('#lyrics-confirm');
    await p.locator('.lyrics-content').getByText('Personal transcript marker',{exact:true}).waitFor();
    await close();await click('#lyrics');
    await p.getByText('Personal transcript marker',{exact:true}).waitFor();
    await close();
    await require('./lyric-versions.cjs').lyricVersions(p);
    await click('#addlist');await action('create');
    await p.fill('[name=playlist]','Saved set');
    await action('save');await p.waitForSelector('#panel',{state:'hidden'});
    await click('#addlist');await p.waitForSelector('#panel [data-action="add"]');
    await action('create');
    await p.fill('[name=playlist]','Saved set');
    await action('save');
    await p.getByText('That name is already in use. Choose another.',{exact:true}).waitFor();
    await close();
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
    // A separate storage partition has no access to this profile's IndexedDB.
    const peerContext=await browser.newContext({serviceWorkers:'block',viewport:{width:390,height:844}});
    await attach(peerContext,hosted,folder);
    const peer=await peerContext.newPage();
    peer.setDefaultTimeout(30_000);
    const peerAction=key=>peer.locator('#panel [data-action="'+key+'"]').first().click();
    await peer.goto(folderOrigin);
    await peer.waitForSelector('#collection[aria-busy=false] .tile');
    await peer.click('#playlists');await peerAction('open');
    await peer.waitForSelector('.ml-row:nth-child(2) strong');
    assert.deepEqual(await peer.locator('#panel .ml-row strong').allTextContents(),before);

    await action('down');
    await p.waitForFunction(first=>document.querySelector('.ml-row strong')?.textContent===first,before[1]);
    assert.deepEqual(await titles(),before.slice().reverse());
    await peerAction('remove');
    await peer.getByText(/Playlist changed on another player/).waitFor();
    await peerAction('open');
    await peer.waitForSelector('.ml-row:nth-child(2) strong');
    assert.deepEqual(await peer.locator('#panel .ml-row strong').allTextContents(),before.slice().reverse());
    await peerContext.close();
    console.log('Independent profile playlist sync, ordering and stale mutation refusal passed');

    // Silence precedes the receipt. Deliver real taps in that gap. A
    // contradictory reply must neither enqueue nor trigger a pause loop.
    for(const contradictory of [true,false]){
      await action('play');
      await p.waitForFunction(()=>Number(document.getElementById('seek').value)>0&&
        document.getElementById('toggle').getAttribute('aria-label')==='Pause');
      const originalCall=folder.call;
      let resume,paused,adds=0,pauses=0;
      const receipt=new Promise(resolve=>resume=resolve);
      folder.call=async req=>{
        if(req.op==='control'&&req.action==='enqueue')adds++;
        const response=await originalCall(req);
        if(req.op==='control'&&req.action==='pause'){
          pauses++;
          paused=response;
          await receipt;
          if(contradictory&&pauses===1)
            return {...response,result:{...response.result,playing:true}};
        }
        return response;
      };
      try{
        await click('#toggle');await p.waitForSelector('#toggle[aria-label="Play"]');
        const add=p.locator('#tracks .track button:last-child').first();
        const queued=await add.locator('..').getAttribute('data-track');
        await add.click();
        assert.match(await p.textContent('#notice'),/Waiting for Pause/);
        await add.click();
        assert.match(await p.textContent('#notice'),/One song is waiting/);
        assert.equal(adds,0);
        resume();
        const message=contradictory?'Pause was not confirmed':'Added to queue';
        await p.waitForFunction(text=>document.getElementById('notice').textContent.includes(text),message);
        const room=(await call({op:'state'})).result;
        assert.equal(pauses,1);
        assert.equal(adds,contradictory?0:1);
        assert.equal(paused.ok,true);
        assert.equal(room.playing,false);
        assert.equal(room.occurrence,paused.result.occurrence);
        assert.deepEqual(room.queue,contradictory?paused.result.queue:[...paused.result.queue,queued]);
      }finally{
        resume();
        folder.call=originalCall;
      }
      if(contradictory){
        // The page keeps its older revision until the next poll, and the
        // server refuses a Play that arrives before it.
        const {rev}=(await call({op:'state'})).result;
        await p.waitForResponse(async r=>r.url().endsWith('/api')&&r.ok()&&
          r.request().postDataJSON().op==='state'&&(await r.json()).result.rev===rev);
        await click('#playlists');await action('open');
        await p.waitForSelector('.ml-row:nth-child(2) strong');
      }
    }
    await click('#queue');await p.waitForSelector('.ml-row:nth-child(2)');
    await action('down');await p.getByText('Moved to position 2.',{exact:true}).waitFor();
    await action('remove');await p.getByText('Track removed.',{exact:true}).waitFor();
    assert.equal((await titles()).length,1);
    await action('clear');await p.getByText('Queue cleared.',{exact:true}).waitFor();await close();
    assert.deepEqual((await call({op:'state'})).result.queue,[]);
    assert.deepEqual((await hosted.call({op:'state'})).result,untouched);
    const prior=(await call({op:'state'})).result;
    await click('#connection');await p.getByText('Open server library',{exact:true}).click();
    await p.waitForURL(origin+'/');await ready();
    await p.evaluate(()=>{
      const connection=document.getElementById('connection');
      connection.classList.remove('online');
      connection.click();
    });
    await p.getByText('Open local collection',{exact:true}).waitFor();
    await p.getByText('Retry connection',{exact:true}).click();
    await p.waitForSelector('#connection.online');
    await ready();
    const popup=p.waitForEvent('popup');
    await click('#device');await p.getByText('Open a second controller',{exact:true}).click();
    const controller=await popup;
    await controller.waitForSelector('.tile',{timeout:8000});
    assert.equal(controller.url(),origin+'/?controller');
    await controller.close();
    await click('#playlists');await p.waitForSelector('#panel .ml-empty');
    assert.equal(await p.locator('.ml-choice').count(),0);
    await close();
    await click('#tracks .track button:last-child');
    await p.waitForFunction(()=>document.getElementById('notice').textContent.includes('Added to queue'));
    const target=(await hosted.call({op:'state'})).result;
    assert(target.queue.length===1&&remoteTracks.some(t=>t.id===target.queue[0]));
    assert.deepEqual((await call({op:'state'})).result,prior);
    await click('#queue');await action('clear');
    await p.getByText('Queue cleared.',{exact:true}).waitFor();
    await close();
    // Keep Up next open across a second controller's edits. New items
    // fill an empty panel, but an existing Remove must keep its revision.
    const remoteEdit=async(action,rev)=>{
      const reply=await hosted.call({op:'control',action,rev,track:target.queue[0],client:'peer'});
      assert(reply.ok);
      return reply.result;
    };
    await click('#queue');await p.waitForSelector('#panel .ml-empty');
    const refresh=p.locator('#panel [data-action=refresh]');
    await refresh.focus();
    const first=await remoteEdit('enqueue',(await hosted.call({op:'state'})).result.rev);
    await p.waitForFunction(()=>document.getElementById('queueCount').textContent==='1');
    assert.equal(await p.locator('#panel .ml-row').count(),1);
    assert(await refresh.evaluate(b=>b===document.activeElement));
    const twice=await remoteEdit('enqueue',first.rev);
    await p.waitForFunction(()=>document.getElementById('queueCount').textContent==='2');
    assert.equal(await p.locator('#panel .ml-row').count(),1);
    await p.getByText('Changed',{exact:true}).waitFor();
    assert.equal(await p.locator('#panel .ml-label[role=status]').getAttribute('aria-label'),
      'Playback changed. Refresh to review the queue.');
    await action('remove');
    await p.getByText('The queue changed. Review it before editing.',{exact:true}).waitFor();
    assert.equal(await p.locator('#panel .ml-row').count(),2);
    assert.deepEqual((await hosted.call({op:'state'})).result,twice);
    // After removing the last row, a later arrival must not steal focus
    // from Refresh and turn the next Enter into another Remove.
    await action('remove');
    await p.waitForFunction(()=>document.querySelectorAll('#panel .ml-row').length===1);
    await action('remove');
    await p.waitForSelector('#panel .ml-empty');
    await refresh.focus();
    const arrival=await remoteEdit('enqueue',(await hosted.call({op:'state'})).result.rev);
    await p.waitForSelector('#panel .ml-row');
    assert(await refresh.evaluate(b=>b===document.activeElement));
    await p.keyboard.press('Enter');
    await close();
    assert.deepEqual((await hosted.call({op:'state'})).result,arrival);
    await remoteEdit('clear',arrival.rev);
    await p.waitForFunction(()=>!document.getElementById('queueCount').textContent);
    assert.equal(await p.locator('#panel[open]').count(),0);
    assert.deepEqual((await call({op:'state'})).result,prior);
    assert.deepEqual(errors,[]);
    const races=new Bridge(args.slice(q+1,last));
    const test=await browser.newContext({serviceWorkers:'block'});
    try{
      // queueRaces explicitly manipulates the HTML audio element and its
      // ended events. Also exercise the Web Audio path in normal-play.cjs.
      await test.addInitScript(()=>{window.AudioContext=undefined;});
      await attach(test,races);
      const page=await test.newPage();
      page.setDefaultTimeout(30_000);
      await page.goto(origin);
      await require('./recovery.cjs').queueRaces(page,races);
    }finally{await test.close();races.close();}
    await slow;
    console.log('Paged catalog, artist and lyric views, playlist persistence, queue editing and source isolation passed');
  }finally{folder.close();hosted.close();await browser.close();}
}
run().catch(error=>{console.error(error);process.exitCode=1;});
