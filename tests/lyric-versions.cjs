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
    const track = {id:source, title:'Last Tram East', album:'Relay', artist:'Kite Service'};
    const older = {...track, version:'1'.repeat(64), sha256:'a'.repeat(64)};
    const newer = {...track, version:'2'.repeat(64), sha256:'b'.repeat(64)};
    const legacy = 'Earlier unscoped marker';
    let offlineCalls = 0;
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
      async open({generation, saved, deferred, digestOnly, sameDigest}) {
        const t = {...(generation === 1 ? older : newer)};
        if (digestOnly) delete t.version;
        if (sameDigest) t.sha256 = older.sha256;
        if (deferred) t.sha256 = '';
        if (saved) {
          t.sourceId = source;
          t.id = source + ':' + t.sha256;
          t.tags = {unsyncedlyrics:['Saved fixture marker']};
        }
        // Rebuild the controller so only committed IndexedDB data can survive.
        const api = explore({el, button, panel:() => { body.replaceChildren(); return body; },
          call:async () => {
            if (saved) offlineCalls++;
            return {source:'embedded', text:'Library fixture marker'};
          }});
        await api.lyrics(t, saved);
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
  const preview = async text => {
    await ui.locator('#lyrics-file').setInputFiles({
      name:'notes.txt', mimeType:'text/plain', buffer:Buffer.from(text)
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
