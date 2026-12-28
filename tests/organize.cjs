// Run with a single disposable local serve command, as in collection.cjs.
// All browser traffic is routed to the in-process bridge. Writes are
// confined to an empty fixture credit and a unique MPX overlay field.
const assert = require('node:assert/strict');
const {randomUUID} = require('node:crypto');
const {readFileSync} = require('node:fs');
const {Bridge,attach,childEnv,origin,folderOrigin} = require('../tools/client.cjs');

const legacy = {
  tracks:12,releases:4,cover_references:10,
  missing_title_tag:1,missing_artist_tag:2,missing_album_tag:3,
  lyrics_any:9,lyrics_none:3,lyrics_embedded:5,lyrics_sidecar:4,
  lyrics_timed:4,lyrics_embedded_timed:3,lyrics_sidecar_timed:1,
  releases_with_album_notes:2,album_artists:3,
  album_artists_with_bio_or_notes:2,album_artists_without_bio_or_notes:1
};
const snapshot = {...legacy,tracks_with_songwriter:7,tracks_with_producer:0};
const empty = Object.fromEntries(Object.keys(snapshot).map(key=>[key,0]));

async function snapshotChecks() {
  const source = readFileSync(require.resolve('../web/organize.js'),'utf8')+'\nexport {parseCoverage};';
  const {parseCoverage,parseCredits} = await import('data:text/javascript;base64,'+
    Buffer.from(source+'\nexport {parseCredits};').toString('base64'));
  const names = ['Fixture Producer'];
  const evidence = [['Catalog A','recording','R1',names],['Catalog B','track','T1',names]];
  const row = ['a'.repeat(32),'1'.repeat(64),'b'.repeat(32),'producer',evidence];
  const parse = (...entries)=>parseCredits(JSON.stringify(['MPXCREDITS1','2'.repeat(64),entries]));
  assert.equal(parse(row).proposals.length,1);
  assert.equal(parse(row,row).held,2);
  for (const bad of [['Catalog B','work','T1',names],['Catalog A','track','T1',names],
    ['Catalog B','track','T1',['Different']],['Catalog B','release','T1',names],
    ['Catalog B','track','R1',names]]) {
    assert.equal(parse([...row.slice(0,4),[evidence[0],bad]]).held,1);
  }
  assert.throws(()=>parse([...row,0]));
  assert.throws(()=>parse([{},...row.slice(1)]));
  for (const report of [snapshot,legacy,empty]) {
    assert.deepEqual({...parseCoverage(JSON.stringify(report,null,2)+'\n')},report);
  }
  const raw = JSON.stringify(snapshot);
  assert.deepEqual({...parseCoverage(raw.padEnd(4096))},snapshot);
  for (const bad of ['', 'null','[]','{}',raw.repeat(2),raw+' '.repeat(4096),
    raw.replace('{','{"tracks":12,'),raw.replace('{','{"\\u0074racks":12,'),raw.replace('}',',}'),
    ...['-0','1.0','01','1e0','1.00000000000000001','"1"','null','[]','true'].map(
      value=>raw.replace('"missing_title_tag":1','"missing_title_tag":'+value))]) {
    assert.throws(()=>parseCoverage(bad));
  }
  for (const patch of [
    {name:'private'},{tracks_with_producer:undefined},{tracks_with_songwriter:undefined},
    {cover_references:undefined,other:1},{tracks:2**53},{tracks:1048577,releases:1048577,lyrics_none:1048568},
    {releases:0,releases_with_album_notes:0},{releases_with_album_notes:5},{album_artists:13,album_artists_without_bio_or_notes:11},
    {album_artists_with_bio_or_notes:3},{missing_artist_tag:13},{tracks_with_producer:13},
    {cover_references:13},{lyrics_none:2},{lyrics_embedded:6},{lyrics_timed:3},
    {lyrics_sidecar_timed:5,lyrics_timed:8},{lyrics_embedded_timed:6,lyrics_timed:7}
  ]) assert.throws(()=>parseCoverage(JSON.stringify({...snapshot,...patch})));
}

async function coverageView(p,root,action) {
  const trigger = action('coverage'), choose = action('choose-coverage');
  const view = root.locator('.org-coverage');
  const notice = view.getByRole('status');
  const selected = async (buffer,status) => {
    const picker = p.waitForEvent('filechooser');
    await choose.press('Enter');
    await (await picker).setFiles({name:'private-marker.txt',mimeType:'text/plain',buffer});
    await notice.filter({hasText:status}).waitFor();
    assert.equal(await view.locator('input[type=file]').evaluate(i=>i.files.length),0);
    assert(!(await root.textContent()).includes('private-marker'));
  };
  const check = async (label,value) => {
    const term = view.getByText(label,{exact:true});
    assert.equal(await term.count(),1,label);
    assert.equal(await term.evaluate(t=>t.nextElementSibling.textContent),value);
  };
  const size = async width => {
    await p.setViewportSize({width,height:660});
    assert(await p.locator('#panel').evaluate(d=>d.scrollWidth<=d.clientWidth+1));
    // A sticky control can hide a number even when both fit the panel.
    // Scroll each value past Close, including the last reachable position.
    assert(await view.evaluate(section=>{
      const panel = section.closest('dialog');
      const close = panel.querySelector('form[method=dialog] button');
      const box = () => close.getBoundingClientRect();
      const center = r => (r.top+r.bottom)/2;
      const top = panel.scrollTop, target = center(box());
      const values = [...section.querySelectorAll('dd')];
      if (values.length!==19) return false;
      try {
        return values.every(value=>{
          panel.scrollTop += center(value.getBoundingClientRect())-target;
          const button = box(), r = value.getBoundingClientRect();
          return document.elementFromPoint((button.left+button.right)/2,center(button))===close &&
            (r.right<=button.left || r.left>=button.right || r.bottom<=button.top || r.top>=button.bottom);
        });
      } finally { panel.scrollTop = top; }
    }),'Close must remain visible and clear of coverage values');
  };
  const previous = p.viewportSize();
  await trigger.press('Enter');
  assert(await choose.evaluate(b=>b===document.activeElement));
  await notice.filter({hasText:'No snapshot selected'}).waitFor();
  await selected(Buffer.from(JSON.stringify(snapshot).padEnd(4096)),'Snapshot loaded');
  for (const [label,value] of Object.entries({
    'Missing title tag':'1 of 12','Artwork reference':'10 of 12',Songwriter:'7 of 12',Producer:'0 of 12',
    'Timed lyrics':'4 of 12','Plain lyrics':'5 of 12','No lyrics':'3 of 12',
    'Timed among embedded':'3 of 5','Plain among embedded':'2 of 5',
    'Timed among sidecars':'1 of 4','Plain among sidecars':'3 of 4',
    'Releases with album notes':'2 of 4','With a biography or notes':'2 of 3'
  })) await check(label,value);
  assert.match(await view.textContent(),/Device imports are excluded/);
  await size(320);
  await size(760);
  await selected(Buffer.from(JSON.stringify(legacy)),'older snapshot');
  await check('Songwriter','Not reported');
  await check('Producer','Not reported');
  await check('Plain among sidecars','3 of 4');
  await size(320);
  // A long count can fit the full width yet split inside a two-column row.
  const tracks = 1048576;
  const large = {...snapshot,tracks,lyrics_none:tracks-snapshot.lyrics_any};
  await selected(Buffer.from(JSON.stringify(large)),'Snapshot loaded');
  assert(await view.evaluate((section,total)=>{
    const report = section.querySelector('.org-report');
    report.style.fontSize = '28px';
    for (const value of report.querySelectorAll('dd')) value.style.fontSize = '26px';
    const text = report.querySelector('dd').firstChild;
    const digits = total.toLocaleString(), start = text.data.indexOf(digits);
    if (start<0) return false;
    const range = document.createRange();
    range.setStart(text,start);
    range.setEnd(text,start+digits.length);
    return range.getClientRects().length===1;
  },tracks),'Keep a large total together when it fits across the report');
  await size(320);
  await selected(Buffer.from(JSON.stringify({...snapshot,name:'private-marker'})),'Invalid snapshot');
  assert.equal(await view.locator('dd').count(),0);
  await selected(Buffer.from(JSON.stringify(snapshot).padEnd(4097)),'too large');
  await selected(Buffer.from([0xff]),'Invalid snapshot');
  await selected(Buffer.from(JSON.stringify(empty)),'Empty collection');
  await check('Artwork reference','0 of 0');
  await check('Plain among embedded','0 of 0');
  await check('Plain among sidecars','0 of 0');
  // Delay the first read past a replacement. A late failure may neither
  // replace newer totals nor turn a genuinely unreadable file into zeroes.
  await view.locator('input[type=file]').evaluate(async (file,json)=>{
    let fail;
    const delayed = new Promise((_,reject)=>{fail=reject;});
    const read = blob=>{
      Object.defineProperty(file,'files',{configurable:true,value:[blob]});
      const result = file.onchange();
      delete file.files;
      return result;
    };
    const pending = read({size:1,slice:()=>({arrayBuffer:()=>delayed})});
    await read(new Blob([json]));
    fail(new Error());
    await pending;
  },JSON.stringify(snapshot));
  await check('Songwriter','7 of 12');
  await notice.filter({hasText:'Snapshot loaded'}).waitFor();
  await view.locator('input[type=file]').evaluate(async file=>{
    Object.defineProperty(file,'files',{configurable:true,value:[{size:1,slice(){throw Error('private-marker');}}]});
    await file.onchange();
    delete file.files;
  });
  await notice.filter({hasText:'Could not read'}).waitFor();
  assert.equal(await view.locator('dd').count(),0);
  assert(!(await view.textContent()).includes('private-marker'));
  await selected(Buffer.from(JSON.stringify(snapshot)),'Snapshot loaded');
  await choose.press('Escape');
  assert(await trigger.evaluate(b=>b===document.activeElement));
  await trigger.press('Space');
  await notice.filter({hasText:'No snapshot selected'}).waitFor();
  assert.equal(await view.locator('dd').count(),0);
  await p.keyboard.press('Shift+Tab');
  assert(await action('close-coverage').evaluate(b=>b===document.activeElement));
  await p.keyboard.press('Enter');
  assert(await trigger.evaluate(b=>b===document.activeElement));
  await p.setViewportSize(previous);
  assert(await p.locator('audio').evaluate(a=>a.paused));
}

// Exercise just the two panels in a fresh origin. No server, media or player.
async function localMetadata(engine) {
  const browser = await engine.launch({headless:true,env:childEnv(),
    ...(engine.name()==='chromium' ? {chromiumSandbox:true,args:['--disable-background-networking','--mute-audio']} : {})});
  try {
    const page = await browser.newPage({offline:true,serviceWorkers:'block'});
    page.setDefaultTimeout(30_000);
    const unexpected = [];
    page.on('pageerror',()=>unexpected.push('page error'));
    await page.route('**/*',route=>{
      const url = route.request().method()==='GET' ? route.request().url() : '';
      if (url===origin+'/') return route.fulfill({contentType:'text/html',body:
        '<!doctype html><link rel="stylesheet" href="/style.css">'+
        '<link rel="stylesheet" href="/organize.css"><link rel="stylesheet" href="/explore.css">'+
        '<audio></audio><dialog id="panel"><form method="dialog"><button aria-label="Close">×</button></form>'+
        '<div id="body"><h2 id="panel-title">Organize</h2></div></dialog>'});
      for (const file of ['organize.js','explore.js','style.css','organize.css','explore.css']) {
        if (url===origin+'/'+file) return route.fulfill({path:require.resolve('../web/'+file)});
      }
      unexpected.push('unexpected request');
      return route.abort();
    });
    await page.goto(origin);
    await page.evaluate(async ()=>{
      const {organize} = await import('/organize.js');
      const panel = document.querySelector('#panel'), rows = [];
      const el = (tag,text,cls) => Object.assign(document.createElement(tag),{textContent:text,className:cls||''});
      // Match the explicit keyboard stops on static and new buttons in app.js.
      panel.querySelector('button').tabIndex = 0;
      const button = (text,onclick) => Object.assign(el('button',text),{onclick,tabIndex:0});
      panel.showModal();
      window.calls = [];
      organize({el,button,panel:()=>panel.querySelector('#body'),items:()=>rows,call:async (op,req)=>{
        window.calls.push(req.edit ? 'write' : op);
        return {revision:'fixture',total:0,fields:[],values:[],catalog_generation:'0'.repeat(64),ids:[],versions:[],next:null};
      }})();
    });
    const root = page.locator('#panel .organize');
    const before = await page.evaluate(()=>window.calls);
    assert(before.length && before.every(op=>op==='organize'));
    await coverageView(page,root,name=>root.locator('[data-action="'+name+'"]'));
    assert.deepEqual(await page.evaluate(()=>window.calls),before);
    await page.keyboard.press('Enter');
    await page.keyboard.press('Shift+Tab');
    await page.keyboard.press('Shift+Tab');
    assert(await page.getByRole('button',{name:'Close',exact:true}).evaluate(b=>b===document.activeElement));
    await page.keyboard.press('Enter');
    await page.locator('#panel').waitFor({state:'hidden'});
    await page.setViewportSize({width:320,height:660});
    await require('./lyric-versions.cjs').lyricVersions(page);
    assert.deepEqual(unexpected,[]);
    console.log(engine.name(),browser.version(),'local coverage and lyric confirmation passed');
  } finally { await browser.close(); }
}

async function run() {
  const command = process.argv.slice(2);
  await snapshotChecks();
  if (command.length===1 && command[0]==='--coverage') {
    console.log('Coverage snapshot validation passed');
    return;
  }
  if (command.length===1 && command[0]==='--local-metadata') {
    const {chromium,webkit} = require('playwright');
    for (const engine of [chromium,webkit]) await localMetadata(engine);
    return;
  }
  const {chromium} = require('playwright');
  assert(command.length, 'A disposable fixture command is required');
  const bridge = new Bridge(command);
  const send = bridge.call.bind(bridge);
  const field = 'fixture_'+randomUUID().replaceAll('-','');
  const base = {op:'organize',field,filters:[],limit:40};
  const values = ['<b>Test</b>','Second'];
  const calls = [], writes = [], errors = [];
  const credits = [];
  let stale = true, refreshed = false;
  let browser, restore = false, race = true;
  async function read(req=base) {
    const response = await send(req);
    assert(response.ok);
    return response.result;
  }
  try {
    const initial = await read();
    assert(initial.total >= 2);
    assert(initial.values.every(v=>v.value === ''));
    const artist = (await read({...base,field:'artist'})).values.find(v=>v.value);
    assert(artist);
    const first = (await read({...base,field:'artist'})).ids[0];
    const firstItem = (await read({op:'search',limit:200})).items.find(t=>t.id===first);
    assert(firstItem);
    // Force a real cursor boundary on the small fixture. Membership and
    // revisions still come from the backend for every query and preview.
    bridge.call = async req => {
      if (req.op==='search'&&restore&&!req.query&&!req.after){
        const reply=await send(req);
        refreshed=!!reply.ok&&/^[0-9a-f]{64}$/.test(reply.result.display_generation);
        return reply;
      }
      if (req.op !== 'organize') return send(req);
      if (req.review) {
        credits.push(req);
        return send(req);
      }
      calls.push(req);
      if (req.edit) {
        writes.push(req);
        if (req.edit.field !== field || req.edit.mode !== 'add' ||
            req.edit.total !== initial.total || req.filters.length || req.query ||
            JSON.stringify(req.edit.values) !== JSON.stringify(values))
          return {ok:false,error:'invalid'};
        if (race) {
          race = false;
          // Cause the backend to reject a stale preview. Never auto-retry it.
          const revision = (req.edit.revision[0]==='0'?'1':'0')+req.edit.revision.slice(1);
          return send({...req,edit:{...req.edit,revision}});
        }
        restore = true;
      }
      const reply = await send({...req,limit:1});
      if (stale && reply.ok && reply.result.ids.length) {
        const versions = reply.result.versions;
        versions[0]=(versions[0][0]==='a'?'b':'a')+versions[0].slice(1);
      }
      return reply;
    };
    browser = await chromium.launch({headless:true,chromiumSandbox:true,env:childEnv(),
      args:['--host-resolver-rules=MAP * ~NOTFOUND']});
    const context = await browser.newContext({viewport:{width:1280,height:848},serviceWorkers:'block'});
    await attach(context,bridge,bridge);
    const p = await context.newPage();
    p.setDefaultTimeout(30_000);
    p.on('pageerror',()=>errors.push('Page error'));
    const root = p.locator('#panel[open] .organize');
    const action = name => root.locator('[data-action="'+name+'"]').first();
    const click = name => action(name).click();
    const total = async n => {
      await p.waitForFunction(expected=>{
        const folio = document.querySelector('#panel[open] .organize');
        return folio && !folio.querySelector('[aria-busy=true]') &&
          folio.querySelector('.org-total').textContent === expected.toLocaleString()+(expected===1?' track':' tracks');
      },n);
    };
    const open = async () => {
      await p.waitForSelector('#collection[aria-busy=false] .tile');
      await p.click('#organize');
      await total(initial.total);
    };
    const visible = async locator => locator.waitFor({state:'visible'});
    await p.goto(origin);
    await p.waitForSelector('#collection[aria-busy=false] .tile');
    await p.click('#organize');
    await visible(root.getByText('A recording changed.',{exact:false}));
    assert.equal(await action('edit').count(),0);
    assert.equal(await root.locator('.org-track').count(),0);
    assert.equal(writes.length,0);
    stale = false;
    await p.keyboard.press('Escape');
    await open();
    assert.equal(await root.locator('.org-facet').count(),3);
    assert.equal(await root.locator('.org-track').count(),1);
    await click('next');
    await visible(root.getByText('2–2',{exact:true}));
    await click('prev');
    await visible(root.getByText('1–1',{exact:true}));
    await click('jump');
    await p.waitForSelector('#panel',{state:'hidden'});
    assert.equal(await p.locator('#album').textContent(),firstItem.album);
    assert(await p.locator('audio').evaluate(a=>a.paused));

    await open();
    const facets = root.locator('.org-facet');
    const artistFacet = facets.nth(1);
    await artistFacet.getByRole('searchbox').fill(artist.value);
    await total(initial.total);
    assert(calls.some(r=>r.field==='artist' && r.find===artist.value));
    const start = calls.length;
    await artistFacet.locator('[data-action=value]').filter({has:p.getByText(artist.value,{exact:true})}).first().click();
    await total(artist.count);
    const narrowed = calls.slice(start);
    assert(narrowed.some(r=>r.field==='artist' && !r.filters.length));
    assert(narrowed.some(r=>r.field==='album' && r.filters[0]?.field==='artist' &&
      r.filters[0].value===artist.value && r.filters[0].op==='is'));
    const beforeCoverage = calls.length;
    await coverageView(p,root,action);
    assert.equal(calls.length,beforeCoverage);
    assert.equal(writes.length,0);
    await total(artist.count);
    await click('change-filter');
    await root.getByLabel('Match condition').selectOption('has');
    await click('apply-filter');
    await visible(root.getByText('contains',{exact:true}));
    await click('remove-filter');
    await total(initial.total);
    await root.getByLabel('Facet 1 field').selectOption('subgenre');
    await total(initial.total);
    await facets.first().locator('[data-action=sort]').click();
    assert.equal(await facets.first().locator('[data-action=sort]').textContent(),'Count');
    await root.getByLabel('Facet 1 field').selectOption('');
    await root.getByLabel('Custom facet').fill(field);
    await click('use-field');
    await total(initial.total);
    await facets.first().locator('[data-action=missing]').click();
    await total(initial.total);
    assert(calls.some(r=>r.filters.some(f=>f.field===field && f.op==='missing')));
    await click('save-view');
    await root.getByLabel('View name').fill('Needs tags');
    await click('store-view');
    await visible(root.getByText('Live view saved on this device.'));
    await p.reload();
    await open();
    await root.getByLabel('Saved views').selectOption({label:'Needs tags'});
    await total(initial.total);
    assert.equal(await root.getByLabel('Facet 1 field').inputValue(),field);
    assert.equal(await root.locator('[data-action=change-filter]').count(),1);
    // A second source must never inherit the first source's saved criteria.
    const other = await context.newPage();
    await other.goto(folderOrigin);
    await other.waitForSelector('#collection[aria-busy=false] .tile');
    await other.click('#organize');
    assert.equal(await other.getByLabel('Saved views').locator('option').count(),1);
    await other.close();
    await click('clear');
    await total(initial.total);
    await click('filter');
    await root.getByLabel('Filter field').fill('duration');
    await root.getByLabel('Match condition').selectOption('greater');
    await root.getByLabel('Filter value').fill('-1');
    await click('apply-filter');
    await total(initial.total);
    assert(calls.some(r=>r.filters.some(f=>f.field==='duration' && f.op==='greater' && f.value==='-1')));
    await click('clear');
    await total(initial.total);

    const review = async () => {
      await click('edit');
      await visible(root.getByText('MPX only',{exact:true}));
      await root.getByLabel('Edit field').fill(field);
      const value = root.getByLabel('New value');
      await value.fill(values[0]);
      await value.press('Enter');
      await value.fill(values[1]);
      const before = calls.length;
      await click('preview');
      await visible(action('confirm'));
      assert.equal(await root.locator('.org-review-values b').count(),0);
      assert.deepEqual(await root.locator('.org-review-values li').allTextContents(),values);
      const preview = calls.slice(before).find(r=>!r.edit);
      assert(preview && !preview.after && !preview.find);
      return preview;
    };
    await review();
    await click('revise');
    await click('cancel-edit');
    await total(initial.total);
    assert.equal(writes.length,0);
    const preview = await review();
    await click('confirm');
    await visible(root.getByText('The matches changed.',{exact:false}));
    await total(initial.total);
    assert.equal(writes.length,1);
    const {edit,...selection} = writes[0];
    assert.deepEqual(selection,preview);
    assert.deepEqual(edit,{field,values,mode:'add',revision:initial.revision,total:initial.total});
    assert((await read()).values.every(v=>!v.value));
    await review();
    await click('confirm');
    await visible(root.getByText('Original files are unchanged.',{exact:false}));
    await total(initial.total);
    assert.equal(writes.length,2);
    assert(refreshed,'Confirmed edits must reload the collection with a fresh display generation');
    const changed = await read();
    for (const value of values) assert(changed.values.some(v=>v.value===value && v.count===initial.total));
    await root.getByLabel('Saved views').selectOption({label:'Needs tags'});
    await total(0);
    assert(await action('edit').isDisabled());
    assert.equal(await facets.first().locator('b').count(),0);
    await click('delete-view');
    await click('confirm-delete');
    assert.equal(await root.getByLabel('Saved views').locator('option').count(),1);
    await click('clear');
    await total(initial.total);
    await p.setViewportSize({width:375,height:780});
    await visible(root.locator('.org-tabs'));
    await root.locator('.org-tabs button').last().click();
    assert(await facets.last().isVisible());
    assert.equal(await root.locator('.org-facet .org-options:visible').count(),1);
    assert(await p.locator('#panel').evaluate(d=>d.scrollWidth<=d.clientWidth+1));
    const {id,version,release} = firstItem;
    const generation = initial.catalog_generation;
    const names = ['<b>Example</b>'];
    const evidence = [['A','recording','A1',names],['B','track','B1',names]];
    const upload = async (edition=release, stamp=generation) => {
      const file = ['MPXCREDITS1',stamp,[[id,version,edition,'producer',evidence]]];
      await root.locator('.org-editor input[type=file]').setInputFiles({
        name:'credits.txt',mimeType:'text/plain',buffer:Buffer.from(JSON.stringify(file))
      });
    };
    const credit = root.locator('.org-credit');
    const readCredit = async (track=first)=> (await read({op:'detail',track})).tags?.producer;
    const otherId = initial.ids[1];
    const otherValue = await readCredit(otherId);
    assert.equal(await readCredit(),undefined);
    await action('credits').press('Enter');
    await upload('b'.repeat(32));
    await visible(action('skip-credit'));
    await action('skip-credit').press('Enter');
    await upload(release,'a'.repeat(64));
    await visible(action('skip-credit'));
    await action('skip-credit').press('Enter');
    await upload();
    await visible(action('accept-credit'));
    assert.equal(await credit.locator('b').count(),0);
    assert(await p.locator('#panel').evaluate(d=>d.scrollWidth<=d.clientWidth+1));
    await action('decline-credit').press('Enter');
    assert(!credits.some(c=>c.edit));
    assert.equal(await readCredit(),undefined);
    await upload();
    await action('accept-credit').press('Enter');
    await visible(action('undo-credit'));
    assert.deepEqual(await readCredit(),names);
    assert.deepEqual(await readCredit(otherId),otherValue);
    const committed = credits.find(c=>c.edit);
    assert.equal((await send(committed)).ok,false);
    await action('undo-credit').press('Enter');
    await visible(credit.getByText('Credit removed.',{exact:false}));
    assert.equal(await readCredit(),undefined);
    assert.deepEqual(await readCredit(otherId),otherValue);
    assert.equal((await send(committed)).ok,false);
    await action('leave-credits').press('Enter');
    await total(initial.total);
    await review();
    // The current library can disappear while the preview is open.
    await p.locator('#saved').evaluate(b=>b.setAttribute('aria-pressed','true'));
    await click('confirm');
    await visible(root.getByText('Open Organize from the connected collection.'));
    assert.equal(writes.length,2);
    assert.deepEqual(errors,[]);
  } finally {
    try {
      await browser?.close();
      if (restore) {
        const snapshot = await read();
        await read({...base,edit:{field,mode:'reset',values:[],revision:snapshot.revision,total:snapshot.total}});
        assert((await read()).values.every(v=>v.value===''));
      }
    } finally {bridge.close();}
  }
  console.log('Organize coverage, facets, paging, live views, scope and confirmed edits passed');
}

run().catch(error=>{
  console.error('Organize checks failed',error.stack?.match(/(?:organize|lyric-versions)\.cjs:\d+/)?.[0] || '');
  process.exitCode=1;
});
