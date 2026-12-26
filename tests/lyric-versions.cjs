// Run after the collection fixture's import/reopen check, with its panel closed.
const assert = require('node:assert/strict');

async function lyricVersions(page) {
  const harness = await page.evaluateHandle(async () => {
    const {explore} = await import('/explore.js');
    const el = (tag, text, cls) => {
      const node = document.createElement(tag);
      if (text != null) node.textContent = text;
      if (cls) node.className = cls;
      return node;
    };
    const button = (label, fn) => {
      const b = el('button', label);
      b.onclick = fn;
      return b;
    };
    const dialog = el('dialog');
    dialog.id = 'lyric-versions-test';
    const body = el('div');
    dialog.append(body);
    document.body.append(dialog);
    const source = crypto.randomUUID();
    const track = {id:source, title:'Last Tram East', album:'Relay', artist:'Kite Service',
      edition:'Test edition', disc_no:2, track_no:3};
    const older = {...track, version:'1'.repeat(64), sha256:'a'.repeat(64)};
    const newer = {...track, version:'2'.repeat(64), sha256:'b'.repeat(64)};
    const legacy = 'Earlier unscoped marker';
    let offlineCalls = 0, original, clock;
    async function records(operation) {
      const db = await new Promise((resolve, reject) => {
        const req = indexedDB.open('mpx-lyrics', 1);
        req.onupgradeneeded = () => req.result.createObjectStore('imports');
        req.onsuccess = () => resolve(req.result);
        req.onerror = () => reject(req.error);
      });
      try {
        return await new Promise((resolve, reject) => {
          const tx = db.transaction('imports', 'readwrite');
          const store = tx.objectStore('imports');
          const request = operation(store);
          tx.oncomplete = () => resolve(request?.result);
          tx.onabort = () => reject(tx.error);
        });
      } finally { db.close(); }
    }
    await records(store => store.add(legacy, source));
    dialog.showModal();
    return {
      async open({generation, saved, deferred, digestOnly, sameDigest, sidecar, unavailable}) {
        const t = {...(generation === 1 ? older : newer)};
        if (digestOnly) delete t.version;
        if (sameDigest) t.sha256 = older.sha256;
        if (deferred) t.sha256 = '';
        if (saved) {
          t.sourceId = source;
          t.id = source + ':' + t.sha256;
          t.tags = {unsyncedlyrics:['Saved fixture marker']};
        }
        original = unavailable ? null : sidecar ? {source:'sidecar', text:'[00:01]Fixture cue'} :
          {source:'embedded', text:'Library fixture marker'};
        clock = Object.assign(new EventTarget(), {currentTime:0});
        // Rebuild the controller so only committed IndexedDB data can survive.
        const api = explore({el, button, panel:() => { body.replaceChildren(); return body; },
          audio:clock,current:()=>t,remote:()=>false,
          call:async () => {
            if (saved) offlineCalls++;
            if (!original) throw Error('Fixture unavailable');
            return original;
          }});
        await api.lyrics(t, saved);
      },
      advance(time) {
        clock.currentTime = time;
        clock.dispatchEvent(new Event('timeupdate'));
      },
      updateSidecar() {
        original = {source:'sidecar', text:'[00:01]Updated cue'};
      },
      async concurrentChange() {
        await records(store => store.put('Concurrent marker',[source,'version',older.version]));
      },
      async check() {
        return {offlineCalls, legacyIntact:await records(store => store.get(source)) === legacy};
      },
      async dispose() {
        dialog.close();
        body.replaceChildren();
        dialog.remove();
        await records(store => {
          store.delete(source);
          // Only compound keys whose first element is our unique fixture ID.
          store.delete(IDBKeyRange.bound([source], [source, []]));
        });
      }
    };
  });
  const ui = page.locator('#lyric-versions-test');
  const open = (generation, options = {}) =>
    harness.evaluate((h, args) => h.open(args), {generation, ...options});
  const expect = async (text, source = 'imported') => {
    await ui.locator('#lyrics-import:enabled').waitFor({state:'attached'});
    assert.equal(await ui.locator('.lyrics-source').getAttribute('data-source'), source);
    assert.equal(await ui.locator('.lyrics-plain').textContent(), text);
  };
  const preview = async (text, name='notes.txt') => {
    await ui.locator('#lyrics-file').setInputFiles({
      name, mimeType:'text/plain', buffer:Buffer.from(text)
    });
    await ui.locator('#lyrics-confirm').waitFor();
    assert.equal(await ui.locator('.lyrics-review .lyrics-plain').textContent(),text);
  };
  const upload = async text => {
    await preview(text);
    await ui.locator('#lyrics-confirm').press('Enter');
    await expect(text);
  };
  try {
    // Confirm what will actually be shown, regardless of the filename.
    const review = ui.locator('.lyrics-review');
    await open(1, {unavailable:true});
    await preview('Fixture');
    assert.match(await review.textContent(),/Current · Library unavailable/);
    await ui.locator('#lyrics-cancel').press('Enter');

    // Clearing in this same dialog must pick up a recovered or changed original.
    for (const initial of [{unavailable:true},{sidecar:true}]) {
      await open(1, initial);
      await upload('Temporary import');
      await harness.evaluate(h=>h.updateSidecar());
      await ui.locator('#lyrics-clear').click();
      await ui.locator('#lyrics-confirm').press('Enter');
      await ui.locator('#lyrics-import:enabled').waitFor({state:'attached'});
      assert.equal(await ui.locator('.lyrics-source').textContent(),'Sidecar · Timed');
      assert.equal(await ui.locator('.lyric-line > span').textContent(),'Updated cue');
    }

    await open(1, {sidecar:true});
    assert.match(await ui.locator('.explore-subtitle').textContent(),/Test edition · Disc 2 · Track 3/);
    await ui.locator('#lyrics-file').setInputFiles({
      name:'invalid.lrc', mimeType:'text/plain', buffer:Buffer.from([0xff])
    });
    await ui.getByText('Choose a UTF-8 text file',{exact:false}).waitFor();
    assert(await review.isHidden());
    await preview('[00:01]<00:01.10> <00:01.20>', 'empty-cues.lrc');
    assert.match(await review.textContent(),/Current · Sidecar · Timed/);
    assert.match(await review.textContent(),/After saving · On this device · Plain text/);
    assert.match(await review.textContent(),/Timing will be hidden/);
    assert(await ui.locator('#lyrics-cancel').evaluate(b=>b===document.activeElement));
    assert(await ui.evaluate(dialog=>dialog.scrollWidth<=dialog.clientWidth+1));
    await ui.locator('#lyrics-confirm').evaluate(b=>b.click());
    assert(await review.isVisible());
    await ui.locator('#lyrics-cancel').press('Enter');
    await open(1, {sidecar:true});
    assert.equal(await ui.locator('.lyrics-source').textContent(),'Sidecar · Timed');
    for (const text of ['[00:01][00:02]Cue <00:01.25>B', '[00:01]<00:02>A\n[00:02]', '[00:01]<00:02>A<00:02>']) {
      await preview(text, 'boundaries.lrc');
      assert.equal(await review.locator('small').last().textContent(),'After saving · On this device · Timed');
      await ui.locator('#lyrics-cancel').press('Enter');
    }

    // The next line is already active when the late word would start.
    await preview('[00:01]<00:03>A\n[00:02]B', 'late.lrc');
    assert.equal(await review.locator('small').last().textContent(),'After saving · On this device · Timed');
    await ui.locator('#lyrics-confirm').press('Enter');
    await ui.locator('#lyrics-import:enabled').waitFor({state:'attached'});
    assert.equal(await ui.locator('.lyrics-source').textContent(),'On this device · Timed');
    await harness.evaluate(h=>h.advance(3));
    assert.equal(await ui.locator('.lyric-line.active > span').textContent(),'B');
    assert.equal(await ui.locator('.lyric-part.sounding').count(),0);

    // A continuation made solely of timing markers must warn before replacement.
    const markers = '[00:01]\n<00:01.10>';
    await preview(markers, 'continuation.lrc');
    assert.match(await review.textContent(),/After saving · On this device · Plain text/);
    assert.match(await review.textContent(),/replace your timed import/);
    await ui.locator('#lyrics-confirm').press('Enter');
    await expect(markers);

    // Simultaneous lines stay active together until the next distinct cue.
    await preview('[00:01]Cue <00:01.25>B\n[00:01]Parallel\n[00:02]Next');
    assert.match(await review.textContent(),/After saving · On this device · Timed · Word markers/);
    assert.doesNotMatch(await review.textContent(),/Timing will be hidden/);
    await ui.locator('#lyrics-confirm').press('Enter');
    await ui.locator('#lyrics-import:enabled').waitFor({state:'attached'});
    await open(1, {saved:true});
    assert.equal(await ui.locator('.lyrics-source').textContent(),'On this device · Timed · Word markers');
    assert.equal(await ui.locator('.lyric-part').count(),2);
    await harness.evaluate(h=>h.advance(1.25));
    assert.equal(await ui.locator('.lyric-line.active').count(),2);
    assert.equal(await ui.locator('.lyric-part.sounding').textContent(),'B');
    await preview('Untimed fixture');
    assert.match(await review.textContent(),/replace your timed import/);
    await ui.locator('#lyrics-cancel').press('Enter');
    await ui.locator('#lyrics-clear').click();
    assert.match(await review.textContent(),/Current · On this device · Timed/);
    assert.doesNotMatch(await review.textContent(),/After saving/);
    await ui.locator('#lyrics-confirm').press('Enter');
    await expect('Saved fixture marker','embedded');

    await open(1, {deferred:true});
    await expect('Library fixture marker', 'embedded');
    await ui.locator('#lyrics-recover').click();
    await ui.locator('#lyrics-confirm').press('Enter');
    await expect('Earlier unscoped marker');
    await preview('<b>Cancelled</b>');
    assert.equal(await ui.locator('.lyrics-review b').count(),0);
    await ui.locator('#lyrics-cancel').press('Enter');
    await expect('Earlier unscoped marker');
    await preview('Stale marker');
    await harness.evaluate(h=>h.concurrentChange());
    await ui.locator('#lyrics-confirm').press('Enter');
    await ui.getByText('Another window changed',{exact:false}).waitFor();
    await open(1);
    await expect('Concurrent marker');
    await upload('Older transcript marker');
    await open(1);
    await expect('Older transcript marker');
    await open(1, {saved:true});
    await expect('Older transcript marker');

    await open(2, {sameDigest:true});
    await expect('Library fixture marker', 'embedded');
    await open(2, {deferred:true});
    await expect('Library fixture marker', 'embedded');
    await upload('Newer transcript marker');
    await open(2, {saved:true});
    await expect('Newer transcript marker');
    await upload('Edited newer marker');
    await open(1, {saved:true});
    await expect('Older transcript marker');
    await open(2);
    await expect('Edited newer marker');
    await ui.locator('#lyrics-clear').click();
    await ui.locator('#lyrics-cancel').press('Enter');
    await expect('Edited newer marker');
    await ui.locator('#lyrics-clear').click();
    await ui.locator('#lyrics-confirm').press('Enter');
    await expect('Library fixture marker', 'embedded');
    await open(2, {saved:true});
    await expect('Saved fixture marker', 'embedded');
    await open(1, {saved:true});
    await expect('Older transcript marker');

    await open(1, {digestOnly:true, saved:true});
    await expect('Saved fixture marker', 'embedded');
    await upload('Digest-only transcript marker');
    await open(2, {digestOnly:true, saved:true});
    await expect('Saved fixture marker', 'embedded');
    await open(1, {digestOnly:true});
    await expect('Digest-only transcript marker');
    await open(1, {saved:true});
    await expect('Older transcript marker');
    assert.deepEqual(await harness.evaluate(h => h.check()), {offlineCalls:0, legacyIntact:true});
  } finally {
    await harness.evaluate(h => h.dispose());
    await harness.dispose();
  }
}

module.exports = {lyricVersions};
