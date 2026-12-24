// Trusted library data stays in the player. Research URLs are copied as text only.
const byName = new Intl.Collator(undefined, {numeric:true, sensitivity:'base'});
const key = value => String(value || '').normalize('NFC').trim().toLowerCase();
const clean = values => [...new Set(values.flat().filter(v => typeof v === 'string' && v.trim()).map(v => v.trim()))];
const count = (n, unit) => n.toLocaleString() + ' ' + unit + (n === 1 ? '' : 's');
const join = parts => parts.filter(Boolean).join(' · ');
const stamp = t => Math.floor(t / 60) + ':' + String(Math.floor(t % 60)).padStart(2, '0');
const byTrack = (a,b) => a.disc_no - b.disc_no || a.track_no - b.track_no || a.seq - b.seq;
const importLimit = 512 * 1024;

function tags(tracks, pattern) {
  const values = [];
  for (const t of tracks) {
    for (const [field, value] of Object.entries(t.tags || {})) {
      if (pattern.test(field.toLowerCase().replace(/[\s_.:-]/g, ''))) values.push(value);
    }
  }
  return clean(values);
}

function embedded(t) {
  const values = tags([t], /^(?:(?:un)?sync(?:ed|hroni[sz]ed)?lyrics|lyrics?|uslt|sylt|lrc|©lyr)(?:[a-z]{3})?$/);
  return values.find(text => /\[\d{1,5}:[0-5]\d/.test(text)) || values[0] || '';
}

// Preparation fills in sha256, but the catalog generation stays the same.
// Compound keys keep generations, older digest-only copies and legacy string
// keys separate even if their identifiers happen to have the same bytes.
function lyricKey(t) {
  const source = t.sourceId || t.id;
  if (typeof t.version === 'string' && t.version.trim()) return [source, 'version', t.version];
  if (typeof t.sha256 === 'string' && t.sha256.trim()) return [source, 'sha256', t.sha256];
  return null;
}

// Resolve writes only on commit so a failed replacement cannot mask the old copy.
async function imported(scope, value) {
  const db = await new Promise((resolve, reject) => {
    const req = indexedDB.open('mpx-lyrics', 1);
    req.onupgradeneeded = () => req.result.createObjectStore('imports');
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
  try {
    return await new Promise((resolve, reject) => {
      const tx = db.transaction('imports', value === undefined ? 'readonly' : 'readwrite');
      const store = tx.objectStore('imports');
      if (value === undefined) {
        const custom = store.get(scope), legacy = store.get(scope[0]);
        tx.oncomplete = () => resolve({custom:custom.result, legacy:legacy.result});
      } else {
        if (value === null) store.delete(scope);
        else store.put(value, scope);
        tx.oncomplete = () => resolve();
      }
      tx.onabort = () => reject(tx.error);
    });
  } finally { db.close(); }
}

// LRC allows multiple timestamps per line and simultaneous translations.
// Positive file offsets advance the display. Unrecognized plain text survives.
function parseLrc(text) {
  const rows = [];
  const offset = Number(text.match(/^\s*\[offset:\s*([+-]?\d{1,9})\s*\]\s*$/im)?.[1] || 0);
  const marker = /\[(\d{1,5}):([0-5]\d)(?:[.:](\d{1,3}))?\]\s*/y;
  let length = 0, previous;
  for (const raw of text.split(/\r\n?|\n/)) {
    const line = raw.trim();
    if (!line || /^\[(ar|al|ti|au|by|re|ve|length|offset|la):.*\]$/i.test(line)) continue;
    const times = [];
    let position = 0;
    while (position < line.length) {
      marker.lastIndex = position;
      const m = marker.exec(line);
      if (!m) break;
      const ms = (+m[1] * 60 + +m[2]) * 1000 + Number((m[3] || '').padEnd(3,'0'));
      times.push(Math.max(0, ms - offset) / 1000);
      position = marker.lastIndex;
    }
    if (!times.length) {
      if (previous) previous.text += '\n' + line;
      else return []; // Preserve mixed text without inventing a start time.
      continue;
    }
    const words = line.slice(position).replace(/<\d{1,5}:[0-5]\d(?:\.\d{1,3})?>/g, '');
    length += times.length * words.length;
    // A short input can repeat a large line many times. Fall back to plain text.
    if (rows.length + times.length > 6000 || length > 2 * 1024 * 1024) return [];
    for (const time of times) {
      previous = {time, text:words};
      rows.push(previous);
    }
  }
  return rows.some(row => row.text) ? rows.sort((a,b) => a.time - b.time) : [];
}

export function explore({panel, el, button, call, notify, audio, select, items, current, remote}) {
  let active;
  function open(title, view) {
    active?.abort();
    const controller = active = new AbortController();
    const {signal} = controller;
    const body = panel(title), dialog = body.closest('dialog');
    const root = el('section', null, 'explore');
    root.dataset.explore = view;
    body.append(root);
    if (dialog) {
      dialog.scrollTop = 0;
      dialog.addEventListener('close', () => { if (!dialog.open) controller.abort(); }, {signal});
    }
    const alive = () => !signal.aborted && root.parentNode === body && (!dialog || dialog.open);
    const observer = new MutationObserver(() => { if (!alive()) controller.abort(); });
    observer.observe(body, {childList:true});
    signal.addEventListener('abort', () => observer.disconnect(), {once:true});
    return {root, dialog, signal, alive};
  }

  function action(label, cls, fn) {
    const b = button(label, fn);
    b.className = cls;
    b.type = 'button';
    return b;
  }
  function message(text) {
    const node = el('p', text, 'explore-message');
    node.setAttribute('role', 'status');
    return node;
  }

  function timed(container, rows, t, signal) {
    const bar = el('div', null, 'lyrics-transport');
    const hint = el('span'), lines = el('div', null, 'lyrics-lines');
    const follow = action('Follow', 'explore-chip', () => setFollowing(!following));
    follow.id = 'lyrics-follow';
    lines.tabIndex = 0;
    lines.setAttribute('aria-label', 'Timed lyrics');
    lines.setAttribute('role', 'region');
    bar.append(hint, follow);
    container.append(bar, lines);
    let following = true, local, index = -1;
    const matches = () => {
      const playing = current();
      return !remote() && playing?.id === t.id &&
        (!playing.sha256 || !t.sha256 || t.sha256 === playing.sha256);
    };
    const groups = [];
    for (const row of rows) {
      if (groups.at(-1)?.time !== row.time) groups.push({time:row.time, nodes:[]});
      if (!row.text) continue; // A blank cue ends the previous highlight.
      const b = action('', 'lyric-line', () => {
        if (!matches()) return sync();
        try {
          audio.currentTime = Number.isFinite(audio.duration) ? Math.min(row.time, audio.duration) : row.time;
          sync();
        } catch { hint.textContent = 'Seeking is unavailable for this recording.'; }
      });
      b.dataset.time = String(row.time);
      const words = el('span', row.text);
      words.dir = 'auto';
      b.append(el('time', stamp(row.time)), words);
      groups.at(-1).nodes.push(b);
      lines.append(b);
    }
    function center() {
      const node = groups[index]?.nodes[0];
      if (node && following) {
        lines.scrollTop = node.offsetTop - Math.max(0, (lines.clientHeight - node.offsetHeight) / 2);
      }
    }
    function setFollowing(value) {
      following = value;
      follow.setAttribute('aria-pressed', String(value));
      if (value) center();
    }
    function sync() {
      if (signal.aborted) return;
      const here = matches();
      if (local !== here) {
        local = here;
        for (const group of groups) for (const node of group.nodes) node.disabled = !local;
        follow.disabled = !local;
      }
      const status = local ? 'Select a line to seek' : remote() ? 'Controlled on another device' : 'Play this track here to seek';
      if (hint.textContent !== status) hint.textContent = status;
      const now = local ? audio.currentTime : -1;
      let low = 0, high = groups.length;
      while (low < high) {
        const mid = (low + high) >> 1;
        if (groups[mid].time <= now) low = mid + 1;
        else high = mid;
      }
      if (index === low - 1) return;
      for (const node of groups[index]?.nodes || []) {
        node.classList.remove('active');
        node.removeAttribute('aria-current');
      }
      index = low - 1;
      for (const node of groups[index]?.nodes || []) {
        node.classList.add('active');
        node.setAttribute('aria-current', 'true');
      }
      center();
    }
    for (const event of ['wheel','touchmove']) {
      lines.addEventListener(event, () => setFollowing(false), {passive:true, signal});
    }
    lines.addEventListener('keydown', event => {
      if (/^(ArrowUp|ArrowDown|PageUp|PageDown|Home|End|Tab)$/.test(event.key)) setFollowing(false);
    }, {signal});
    for (const event of ['timeupdate','seeking','seeked','loadedmetadata','emptied','play','pause']) {
      audio.addEventListener(event, sync, {signal});
    }
    // A paused device can lose ownership without a media element event.
    const ownership = setInterval(sync, 500);
    signal.addEventListener('abort', () => clearInterval(ownership), {once:true});
    setFollowing(true);
    sync();
  }

  async function lyrics(t, offline = false) {
    const {root, signal, alive} = open('Lyrics', 'lyrics');
    if (!t?.id) return root.append(message('Select a recording to see its lyrics.'));
    const scope = lyricKey(t);
    const content = el('div', null, 'lyrics-content');
    const toolbar = el('div', null, 'lyrics-tools');
    const source = el('span', 'Checking lyrics…', 'lyrics-source');
    const status = message('');
    const file = el('input');
    file.type = 'file';
    file.id = 'lyrics-file';
    file.accept = '.lrc,.txt';
    file.hidden = true;
    const add = action('Import lyrics', 'explore-chip', () => file.click());
    add.id = 'lyrics-import';
    add.title = 'Choose a UTF-8 .lrc or .txt file, up to 512 KiB';
    const clear = action('Clear import', 'explore-chip', () => change(null));
    clear.id = 'lyrics-clear';
    clear.hidden = true;
    const recovery = el('div', null, 'lyrics-tools');
    recovery.hidden = true;
    const copy = action('Copy earlier import to this version', 'explore-chip', () => change(legacy));
    copy.id = 'lyrics-recover';
    recovery.append(el('span', 'An earlier import has no recording version. Copy it only if it matches.'), copy);
    toolbar.append(source, add, clear, file);
    root.append(el('h3', t.title, 'explore-title'), el('div', join([t.artist, t.album]), 'explore-subtitle'),
      toolbar, status, recovery, content,
      el('small', 'Imports stay on this device for this version. Original files are unchanged.', 'lyrics-note'));
    let mode, original, legacy;
    signal.addEventListener('abort', () => mode?.abort(), {once:true});

    async function loadOriginal() {
      const text = embedded(t);
      if (offline) return {text, source:text ? 'embedded' : 'none'};
      try { return await call('lyrics', {track:t.id}); }
      catch { return {text, source:text ? 'embedded' : 'none', unavailable:true}; }
    }
    async function display(custom) {
      mode?.abort();
      mode = new AbortController();
      const result = custom ? {text:custom, source:'imported'} : (original ||= await loadOriginal());
      if (!alive()) return;
      content.replaceChildren();
      const text = result.text?.trim() || '';
      const cues = text && parseLrc(text);
      clear.hidden = !custom;
      recovery.hidden = !!custom || !legacy;
      add.textContent = custom ? 'Replace lyrics' : 'Import lyrics';
      source.dataset.source = result.source;
      const label = {embedded:'Embedded', sidecar:'Sidecar', imported:'On this device', none:''}[result.source];
      source.textContent = join([label, text && (cues.length ? 'Timed' : 'Plain text')]);
      if (!text) {
        const reason = result.unavailable ? 'The library could not be reached to check lyrics.' :
          offline ? 'No lyrics are embedded in this saved copy.' : 'No embedded lyrics or sidecar were found for this recording.';
        content.append(el('p', reason, 'explore-empty'));
      } else if (cues.length) {
        timed(content, cues, t, mode.signal);
      } else {
        const plain = el('div', text, 'lyrics-plain');
        plain.dir = 'auto';
        plain.tabIndex = 0;
        content.append(plain);
      }
    }
    async function change(input) {
      if (!scope || add.disabled) return;
      add.disabled = clear.disabled = copy.disabled = true;
      status.textContent = '';
      try {
        let text = input;
        if (input instanceof File) {
          if (!/\.(lrc|txt)$/i.test(input.name) || !input.size || input.size > importLimit) {
            status.textContent = 'Choose a nonempty .lrc or .txt file up to 512 KiB.';
            return;
          }
          try { text = new TextDecoder('utf-8', {fatal:true}).decode(await input.arrayBuffer()); }
          catch { text = ''; }
          if (!text.trim() || text.includes('\0')) {
            status.textContent = 'Choose a UTF-8 text file containing lyrics.';
            return;
          }
        }
        if (!alive()) return;
        await imported(scope, text);
        if (alive()) await display(text);
      } catch { status.textContent = 'Could not update lyrics in device storage.'; }
      finally { add.disabled = clear.disabled = copy.disabled = false; }
    }
    file.onchange = () => {
      const input = file.files?.[0];
      file.value = '';
      if (input) void change(input);
    };
    add.disabled = true;
    if (!scope) {
      status.textContent = 'Imports require a recording version or file digest.';
      return display();
    }
    let custom;
    try {
      ({custom, legacy} = await imported(scope));
      // A source-only import cannot identify which generation it belonged to.
      if (typeof legacy !== 'string' || !legacy.trim() || legacy.includes('\0') ||
          new Blob([legacy]).size > importLimit) legacy = null;
    }
    catch { status.textContent = 'Device storage is unavailable. Imports cannot be read.'; }
    if (alive()) await display(custom);
    add.disabled = false;
  }

  // Keep just the index entries or the matching discography, never a second
  // full library. A new panel invalidates the in-flight page before continuing.
  async function browse(query, offline, page, accept, status) {
    if (offline) {
      for (const t of items()) accept(t);
      return true;
    }
    let after = 0, loaded = 0;
    try {
      do {
        const result = await call('search', {query, after, limit:200});
        if (!page.alive()) return false;
        for (const t of result.items) {
          // Some page boundaries repeat the preceding cursor row.
          if (after && Number.isSafeInteger(t.seq) && t.seq <= after) continue;
          accept(t);
          loaded++;
        }
        if (result.next == null) return true;
        if (!Number.isSafeInteger(result.next) || result.next <= after) break;
        after = result.next;
        status.textContent = 'Reading collection · ' + count(loaded, 'track');
      } while (page.alive());
    } catch {
      if (page.alive() && !loaded) for (const t of items()) accept(t);
    }
    return false;
  }

  function research(name) {
    const box = el('div', null, 'artist-research');
    const result = message('');
    const fallback = el('input');
    fallback.id = 'artist-link';
    fallback.readOnly = true;
    fallback.hidden = true;
    fallback.setAttribute('aria-label', 'Search link to copy');
    fallback.onfocus = () => fallback.select();
    const query = encodeURIComponent(name.toWellFormed ? name.toWellFormed() : name);
    let attempt = 0;
    function copy(site, url) {
      const b = action('Copy ' + site + ' search link', 'explore-chip', async () => {
        const tick = ++attempt;
        fallback.hidden = true;
        result.textContent = '';
        try {
          await navigator.clipboard.writeText(url);
          if (tick === attempt) result.textContent = site + ' search link copied.';
        } catch {
          if (tick !== attempt || !box.isConnected) return;
          result.textContent = 'Copy the selected search link manually.';
          fallback.value = url;
          fallback.hidden = false;
          fallback.focus();
          fallback.select();
        }
      });
      b.id = 'artist-' + site.toLowerCase();
      return b;
    }
    box.append(copy('Wikipedia', 'https://en.wikipedia.org/wiki/Special:Search?search=' + query),
      copy('MusicBrainz', 'https://musicbrainz.org/search?query=' + query + '&type=artist&method=indexed'),
      result, fallback);
    return box;
  }

  function facts(tracks, info) {
    const fields = el('dl', null, 'artist-facts');
    function field(label, values) {
      const list = clean(values);
      if (!list.length) return;
      const value = el('dd', join(list));
      value.dataset.field = label.toLowerCase();
      fields.append(el('dt', label), value);
    }
    const years = clean([info.years || [], tracks.map(t => t.year), tags(tracks, /^(date|year|originaldate)$/)])
      .map(year => year.match(/^\d{4}(?=$|[-/.])/)?.[0]).filter(Boolean).sort();
    const composers = tags(tracks, /^(composer|composers)$/);
    const credits = [];
    for (const credit of clean([info.credits || [], tags(tracks, /^credits$/)])) {
      const match = credit.match(/^composer\s*(?:[—–:-])\s*(.+)$/i);
      if (match) composers.push(match[1]);
      else credits.push(credit);
    }
    field('Years', years);
    field('Genres', [info.genres || [], tags(tracks, /^genre$/)]);
    field('Labels', [info.labels || [], tags(tracks, /^(recordlabel|label|publisher|organization)$/)]);
    field('Composers', [composers, info.composers || []]);
    field('Credits', credits);
    field('References', [info.links || []]);
    return fields;
  }

  function discography(page, releases, offline) {
    const list = el('div', null, 'discography');
    const albums = [...releases.values()].map(tracks => tracks.sort(byTrack));
    albums.sort(([a],[b]) => byName.compare(b.year || '', a.year || '') ||
      byName.compare(a.album, b.album) || byName.compare(a.edition || '', b.edition || ''));
    function choose(t) {
      if (!page.alive()) return;
      select(t);
      page.dialog?.close();
      document.getElementById('featured')?.scrollIntoView({block:'start'});
    }
    for (const tracks of albums) {
      const first = tracks[0];
      const entry = el('div', null, 'artist-release');
      const album = action('', 'artist-album', () => choose(first));
      album.dataset.release = first.release;
      const sleeve = el('span', null, 'artist-sleeve');
      sleeve.setAttribute('aria-hidden', 'true');
      const cover = tracks.find(t => /^[a-f0-9]{64}$/.test(t.cover))?.cover;
      if (cover && !offline) {
        const img = el('img');
        img.loading = 'lazy';
        img.alt = '';
        img.onerror = () => img.remove();
        img.src = '/art/' + cover + '/small';
        sleeve.append(img);
      }
      const label = el('span');
      label.append(el('strong', first.album || 'Untitled release'),
        el('small', join([first.year, first.edition, count(tracks.length, 'track')])));
      album.append(sleeve, label);
      const details = el('details', null, 'artist-tracks');
      const summary = el('summary', 'Track list');
      summary.setAttribute('aria-label', 'Tracks on ' + first.album);
      details.append(summary);
      details.ontoggle = () => {
        if (!details.open || details.childElementCount > 1) return;
        const multiDisc = new Set(tracks.map(t => t.disc_no)).size > 1;
        for (const t of tracks) {
          const b = action('', 'artist-track', () => choose(t));
          b.dataset.track = t.id;
          const number = (multiDisc ? (t.disc_no || '–') + '.' : '') + (t.track_no || '–');
          b.append(el('small', number), el('span', t.title),
            el('time', Number.isFinite(t.audio?.duration) ? stamp(t.audio.duration) : ''));
          details.append(b);
        }
      };
      entry.append(album, details);
      list.append(entry);
    }
    return list;
  }

  async function artist(t, offline = false, back) {
    const name = t?.album_artist?.trim();
    const page = open('Artist', 'artist');
    const {root, alive} = page;
    if (!name) return root.append(message('Select a recording with an album artist.'));
    if (back) root.append(action('‹ All artists', 'artist-back', back));
    const heading = el('h3', name, 'explore-title artist-name');
    const summary = message('Reading artist details…');
    root.append(heading, summary);
    const tracks = new Map();
    const target = key(name);
    const accept = item => {
      if (key(item.album_artist) === target || key(item.artist) === target) tracks.set(item.id, item);
    };
    const [info, complete] = await Promise.all([
      offline ? null : Promise.resolve().then(() => call('artist', {name})).catch(() => null),
      browse(Array.from(name).slice(0,256).join(''), offline, page, accept, summary)
    ]);
    if (!alive()) return;
    if ((offline || !complete) && t.id) accept(t);
    const all = [...tracks.values()];
    const releases = new Map();
    for (const track of all) {
      if (!releases.has(track.release)) releases.set(track.release, []);
      releases.get(track.release).push(track);
    }
    summary.className = 'explore-subtitle';
    summary.textContent = join([offline ? 'Saved selection' : 'In your library',
      count(info?.releases ?? releases.size, 'release'), count(info?.tracks ?? all.length, 'track')]);
    if (!complete) root.append(message('Could not load the complete discography. Showing available tracks.'));
    if (!offline && !info) root.append(message('Artist details are unavailable. Showing loaded tags.'));
    const bio = info?.bio?.trim() || tags(all, /^(artistbio|artistbiography|bio|biography)$/)[0];
    const details = facts(all, info || {});
    if (details.childElementCount) root.append(details);
    root.append(el('p', bio || 'No biography in the available tags.', 'artist-bio' + (bio ? '' : ' empty')),
      research(name), el('h4', 'Discography', 'explore-heading'));
    if (releases.size) root.append(discography(page, releases, offline));
    else root.append(message(offline ? 'No releases in this saved selection.' : 'No matching releases available.'));
  }

  async function artists() {
    const offline = document.getElementById('saved')?.getAttribute('aria-pressed') === 'true' ||
      Boolean(items()[0]?.sourceId);
    const page = open('Artists', 'artists');
    const loading = message('Reading artists…');
    page.root.append(loading);
    const groups = new Map();
    const complete = await browse('', offline, page, t => {
      const names = new Map();
      for (const name of clean([t.album_artist, t.artist])) names.set(key(name), name);
      for (const [id, name] of names) {
        if (!groups.has(id)) groups.set(id, {name, releases:new Set(), tracks:0});
        const group = groups.get(id);
        group.releases.add(t.release);
        group.tracks++;
      }
    }, loading);
    if (!page.alive()) return;
    const sorted = [...groups.values()].sort((a,b) => byName.compare(a.name, b.name));
    function index(view, query = '', position = 0, previous) {
      const filter = el('input');
      filter.type = 'search';
      filter.placeholder = 'Filter artists';
      filter.setAttribute('aria-label', 'Filter artists');
      filter.id = 'artist-filter';
      filter.value = query;
      const status = message('');
      const list = el('div', null, 'artist-index');
      view.root.replaceChildren(filter, status, list);
      if (!complete) filter.before(message('Could not load all artists. Showing available entries.'));
      const fold = name => key(name).normalize('NFD').replace(/\p{M}/gu, '');
      function render() {
        const term = fold(filter.value);
        const entries = sorted.filter(entry => fold(entry.name).includes(term));
        status.textContent = join([offline ? 'Saved selection' : '', count(entries.length, 'artist')]);
        list.replaceChildren();
        if (!entries.length) {
          list.append(el('p', term ? 'No artists match this filter.' : 'No artists available.', 'explore-empty'));
          return;
        }
        let letter;
        for (const entry of entries) {
          const initial = Array.from(entry.name)[0].toUpperCase();
          if (letter !== initial) {
            letter = initial;
            list.append(el('h3', letter, 'artist-letter'));
          }
          const row = action('', 'artist-entry', () => {
            const pos = view.dialog?.scrollTop || 0;
            artist({album_artist:entry.name}, offline, () => index(open('Artists', 'artists'), filter.value, pos, entry));
          });
          row.dataset.artist = entry.name;
          row.append(el('strong', entry.name), el('small', join([count(entry.releases.size, 'release'),
            count(entry.tracks, 'track')])));
          list.append(row);
          if (entry === previous) row.focus({preventScroll:true});
        }
      }
      filter.oninput = render;
      render();
      if (view.dialog) view.dialog.scrollTop = position;
    }
    index(page);
  }

  return {lyrics, artist, artists};
}
