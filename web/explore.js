// Trusted library data stays in the player. Research URLs are copied as text only.
const byName = new Intl.Collator(undefined, {numeric:true, sensitivity:'base'});
const key = value => String(value || '').normalize('NFC').trim().toLowerCase();
const clean = values => [...new Set(values.flat().filter(v => typeof v === 'string' && v.trim()).map(v => v.trim()))];
const count = (n, unit) => n.toLocaleString() + ' ' + unit + (n === 1 ? '' : 's');
const join = parts => parts.filter(Boolean).join(' · ');
const stamp = t => Math.floor(t / 60) + ':' + String(Math.floor(t % 60)).padStart(2, '0');
const byTrack = (a,b) => a.disc_no - b.disc_no || a.track_no - b.track_no || a.seq - b.seq;
const text = s => typeof s === 'string' ? s.trim() : '';
const yearOf = t => String(t.year || '').match(/^\d{4}(?=$|[-/.])/)?.[0] || '';
const byYear = (a,b) => byName.compare(yearOf(a), yearOf(b)) ||
  byName.compare(a.album || '', b.album || '') || byName.compare(a.edition || '', b.edition || '');
const hasArt = t => typeof t?.cover === 'string' && /^[a-f0-9]{64}$/.test(t.cover);
const duration = t => Number.isFinite(t.audio?.duration) && t.audio.duration > 0 ? stamp(t.audio.duration) : '';
const namesOf = t => clean([t.artist, t.album_artist, t.artist_names || []]);
const artistNotes = /^(artistnotes|artistdescription|artistcomment)$/;
const albumNotes = /^(albumdescription|albumnotes|linernotes|albumreview|albumcomment|releasenotes)$/;
const biography = /^(artistbio|artistbiography|bio|biography)$/;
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

// Detail and saved copies carry tag arrays. Artist replies use the original
// "Role — Name" strings, including on controllers predating role-specific rows.
const roles = ['Songwriter','Producer','Vocalist','Composer','Lyricist','Writer',
  'Performer','Conductor','Arranger','Engineer','Remixer'];
const roleTags = new Map(roles.flatMap(role => {
  const name = role.toLowerCase();
  return [[name, role], [name + 's', role]];
}));
roleTags.set('vocals', 'Vocalist');

function creditFields(tracks, info) {
  const names = new Map(roles.map(role => [role, new Set()]));
  const other = [];
  for (const {tags} of tracks) {
    for (const [field, values] of Object.entries(tags || {})) {
      const role = roleTags.get(field.toLowerCase().replace(/[\s_.:-]/g, ''));
      if (role) for (const value of clean([values])) names.get(role).add(value);
    }
  }
  for (const name of clean([info.composers || []])) names.get('Composer').add(name);
  for (const credit of clean([info.credits || [], tags(tracks, /^credits$/)])) {
    const at = credit.indexOf(' — ');
    const role = at > 0 && names.get(credit.slice(0, at));
    const composer = credit.match(/^composer\s*(?:[—–:-])\s*(.+)$/i);
    if (role) role.add(credit.slice(at + 3).trim());
    else if (composer) names.get('Composer').add(composer[1]);
    else other.push(credit);
  }
  const rows = Array.from(names, ([label, values]) => [label === 'Composer' ? 'Composers' : label, [...values]]);
  rows.push(['Credits', other]);
  return rows;
}

// Group only the current release and its connections. Titles alone never
// identify an edition, a performer, or a recording to select.
function connections(t, rows) {
  const tracks = [t], editions = new Map(), namesakes = [], others = new Map();
  const artist = key(t.album_artist), album = key(t.album), song = key(t.title), performer = key(t.artist);
  for (const item of rows) {
    if (!item.id || item.id === t.id) continue;
    if (t.release && item.release === t.release) {
      tracks.push(item);
      continue;
    }
    if (!item.release) continue;
    const sameSong = song && performer && key(item.title) === song && key(item.artist) === performer;
    if (artist && key(item.album_artist) === artist) {
      if (album && key(item.album) === album) {
        // Prefer the corresponding title, even if it is not track one.
        if (sameSong || !editions.has(item.release)) editions.set(item.release, item);
        continue;
      }
      const first = others.get(item.release);
      if (!first || byTrack(item, first) < 0) others.set(item.release, item);
    }
    if (sameSong) namesakes.push(item);
  }
  const releases = [t, ...editions.values(), ...others.values()];
  for (const match of namesakes) others.delete(match.release);
  const albums = [...others.values()].sort(byYear);
  const year = yearOf(t);
  const before = albums.findLast(row => yearOf(row) && yearOf(row) < year);
  const after = albums.find(row => year && yearOf(row) > year);
  const nearby = new Set([before, after].filter(Boolean));
  for (let i = albums.length - 1; i >= 0 && nearby.size < 3; i--) nearby.add(albums[i]);
  return {tracks:tracks.sort(byTrack), releases, editions:[...editions.values()].sort(byYear),
    namesakes:namesakes.sort(byYear), nearby:[...nearby].sort(byYear)};
}

function yearRange(values) {
  const years = values.filter(value => /^\d{4}$/.test(value)).sort();
  return clean([years[0], years.at(-1)]).join('–');
}

// These are dates on releases in this selection, never career dates or
// claims about the artist's first or last work.
function collectionStory(name, releases, scope) {
  if (!name || !releases.length) return '';
  const dated = releases.filter(row => yearOf(row) && text(row.album)).sort(byYear);
  const first = dated[0], last = dated.at(-1);
  const caption = row => row.album + ' (' + yearOf(row) + ')';
  const lines = [name + ' is credited on ' + count(releases.length, 'release') + (scope ? ' in ' + scope : ' here') + '.'];
  if (first && yearOf(first) !== yearOf(last)) {
    lines.push('The dated releases here range from ' + caption(first) + ' to ' + caption(last) + '.');
  }
  return lines.join(' ');
}

function embedded(t) {
  const values = tags([t], /^(?:(?:un)?sync(?:ed|hroni[sz]ed)?lyrics|lyrics?(?:(?!url)[a-z]{3})?|uslt|lrc|©lyr)$/);
  return values.find(value => parseLrc(value).length) || values[0] || '';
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
async function imported(scope, value, expected) {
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
        // Compare and write inside a single transaction. A different window
        // may have replaced or cleared the text while this preview was open.
        const current = store.get(scope);
        current.onsuccess = () => {
          if (current.result !== expected) {
            reject(Error('changed'));
            tx.abort();
            return;
          }
          if (value === null) store.delete(scope);
          else store.put(value, scope);
        };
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
  const seconds = m => Math.max(0, (+m[1] * 60 + +m[2]) * 1000 +
    Number((m[3] || '').padEnd(3,'0')) - offset) / 1000;
  let length = 0, segments = 0, previous;
  for (const raw of text.split(/\r\n?|\n/)) {
    const line = raw.trim();
    if (!line || /^\[(ar|al|ti|au|by|re|ve|length|offset|la):.*\]$/i.test(line)) continue;
    const times = [];
    let position = 0;
    while (position < line.length) {
      marker.lastIndex = position;
      const m = marker.exec(line);
      if (!m) break;
      times.push(seconds(m));
      position = marker.lastIndex;
    }
    // Check for actual text on both timed lines and their continuations.
    const content = line.slice(position);
    const inline = /<(\d{1,5}):([0-5]\d)(?:[.:](\d{1,3}))?>/g;
    const stripped = content.replace(inline, '');
    const words = stripped.trim() ? stripped : '';
    if (!times.length) {
      if (!previous) return []; // Preserve mixed text without inventing a start time.
      if (words) {
        previous.text += '\n' + words;
        previous.parts = null;
      }
      continue;
    }
    // Never synthesize timings for repeats or non-monotonic markers.
    let parts;
    if (words && times.length === 1 && words !== content && segments < 12000) {
      let start = 0, time = times[0];
      parts = [];
      for (const m of content.matchAll(inline)) {
        const next = seconds(m);
        if (next < time || ++segments > 12000) { parts = null; break; }
        if (m.index > start) parts.push({time, text:content.slice(start, m.index)});
        start = m.index + m[0].length;
        time = next;
      }
      if (parts) parts.push({time, text:content.slice(start)});
    }
    length += times.length * words.length;
    // A short input can repeat a large line many times. Fall back to plain text.
    if (rows.length + times.length > 6000 || length > 2 * 1024 * 1024) return [];
    for (const time of times) {
      previous = {time, text:words, parts};
      rows.push(previous);
    }
  }
  return rows.some(row => row.text) ? rows.sort((a,b) => a.time - b.time) : [];
}

function lyricFormat(cues) {
  if (!cues.length) return 'Plain text';
  // Simultaneous lines share an end time. At equal word times the last part wins.
  let next = 0;
  for (const {time, parts} of cues) {
    while (cues[next]?.time === time) next++;
    const end = cues[next]?.time ?? Infinity;
    if (parts?.some((part,i) => part.time > time && part.time < end &&
        part.time !== parts[i+1]?.time && part.text.trim())) return 'Timed · Word markers';
  }
  return 'Timed';
}

export function explore({panel, el, button, call, audio, select, items, current, remote,
  localCover, format, completeLibrary, partial = () => false}) {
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
      dialog.addEventListener('close', () => {
        if (dialog.open) return;
        controller.abort();
        root.remove();
      }, {signal});
      const heading = body.querySelector('h2');
      if (heading) {
        heading.tabIndex = -1;
        heading.focus({preventScroll:true});
      }
    }
    const alive = () => !signal.aborted && root.parentNode === body && (!dialog || dialog.open);
    const observer = new MutationObserver(() => { if (!alive()) controller.abort(); });
    observer.observe(body, {childList:true});
    signal.addEventListener('abort', () => {
      observer.disconnect();
      if (active === controller) active = null;
    }, {once:true});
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
        (!playing.version || !t.version || t.version === playing.version) &&
        (!playing.sha256 || !t.sha256 || t.sha256 === playing.sha256);
    };
    const groups = [];
    for (const row of rows) {
      if (groups.at(-1)?.time !== row.time) groups.push({time:row.time, nodes:[], phrases:[]});
      if (!row.text) continue; // A blank cue ends the previous highlight.
      const b = action('', 'lyric-line', () => {
        if (!matches()) return sync();
        try {
          audio.currentTime = Number.isFinite(audio.duration) ? Math.min(row.time, audio.duration) : row.time;
          sync();
        } catch { hint.textContent = 'Seeking is unavailable for this recording.'; }
      });
      b.dataset.time = String(row.time);
      const words = el('span', row.parts ? null : row.text);
      words.dir = 'auto';
      if (row.parts) {
        const cues = row.parts.map(part => {
          const node = el('span', part.text, 'lyric-part');
          words.append(node);
          return {time:part.time, node};
        });
        groups.at(-1).phrases.push({cues, active:-1});
      }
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
    function highlight(group, now) {
      for (const phrase of group?.phrases || []) {
        const {cues, active} = phrase;
        let low = 0, high = cues.length;
        while (low < high) {
          const mid = (low + high) >> 1;
          if (cues[mid].time <= now) low = mid + 1;
          else high = mid;
        }
        if (active === low - 1) continue;
        cues[active]?.node.classList.remove('sounding');
        phrase.active = low - 1;
        cues[phrase.active]?.node.classList.add('sounding');
      }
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
      highlight(groups[low - 1], now);
      if (index === low - 1) return;
      highlight(groups[index], -1);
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
    const ownership = setInterval(sync, groups.some(group => group.phrases.length) ? 80 : 500);
    signal.addEventListener('abort', () => clearInterval(ownership), {once:true});
    setFollowing(true);
    sync();
  }

  async function lyrics(t, offline = false, back) {
    const {root, signal, alive} = open('Lyrics', 'lyrics');
    if (!t?.id) return root.append(message('Select a recording to see its lyrics.'));
    if (back) root.append(action('‹ Recording details', 'artist-back', back));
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
    const review = el('section', null, 'lyrics-review');
    review.hidden = true;
    const copy = action('Copy earlier import to this version', 'explore-chip', () => change(legacy));
    copy.id = 'lyrics-recover';
    recovery.append(el('span', 'An earlier import has no recording version. Copy it only if it matches.'), copy);
    toolbar.append(source, add, clear, file);
    const recording = join([t.artist, t.album, t.edition,
      t.disc_no && 'Disc '+t.disc_no, t.track_no && 'Track '+t.track_no]);
    root.append(el('h3', t.title, 'explore-title'), el('div', recording, 'explore-subtitle'),
      toolbar, status, recovery, review, content,
      el('small', 'Imports stay on this device for this version. Original files are unchanged.', 'lyrics-note'));
    let mode, legacy, currentTimed;
    signal.addEventListener('abort', () => mode?.abort(), {once:true});

    async function loadOriginal() {
      const text = embedded(t);
      if (offline) return {text, source:text ? 'embedded' : 'none'};
      try { return await call('lyrics', {track:t.id, version:t.version || undefined, prefer_timed:true}, signal); }
      catch { return {text, source:text ? 'embedded' : 'none', unavailable:true}; }
    }
    async function display(custom) {
      mode?.abort();
      mode = new AbortController();
      const result = custom ? {text:custom, source:'imported'} : await loadOriginal();
      if (!alive()) return;
      content.replaceChildren();
      const text = result.text?.trim() || '';
      const cues = parseLrc(text);
      currentTimed = cues.length > 0;
      clear.hidden = !custom;
      recovery.hidden = !!custom || !legacy;
      add.textContent = custom ? 'Replace lyrics' : 'Import lyrics';
      source.dataset.source = result.source;
      const label = {embedded:'Embedded', sidecar:'Sidecar', imported:'On this device', none:''}[result.source];
      source.textContent = join([label, text && lyricFormat(cues), result.unavailable && 'Library unavailable']);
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
      const previous = custom;
      const finish = () => {
        review.replaceChildren();
        review.hidden = true;
        add.disabled = clear.disabled = copy.disabled = false;
      };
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
        const removing = text === null;
        const label = removing ? 'Remove the import and show the original lyrics if available?' :
          (previous ? 'Replace this device’s import' : 'Add lyrics to this device') +
          (input instanceof File ? ' from '+input.name+'?' : ' from the earlier, unversioned import?');
        const cancel = action('Cancel','explore-chip',()=>{
          if (!cancel.disabled) { finish(); add.focus(); }
        });
        cancel.id = 'lyrics-cancel';
        const confirm = action(removing ? 'Remove import' : 'Save lyrics','explore-chip',async event=>{
          if (!event.isTrusted || confirm.disabled || !alive() || !review.contains(confirm)) return;
          confirm.disabled = cancel.disabled = true;
          try {
            await imported(scope,text,previous);
            custom = text ?? undefined;
            if (alive()) await display(custom);
          } catch (error) {
            if (!alive()) return;
            status.textContent = error?.message==='changed' ?
              'Another window changed these lyrics. Reopen Lyrics to see the latest import.' :
              'Could not update lyrics in device storage.';
          } finally {
            finish();
            if (alive()) add.focus();
          }
        });
        confirm.id = 'lyrics-confirm';
        const summary = el('div');
        summary.id = 'lyrics-summary';
        summary.append(el('p',label),el('small','Only this version · '+scope[2].slice(0,12)+' · Original files stay unchanged.'),
          el('small','Current · '+(source.textContent || 'No lyrics')));
        confirm.setAttribute('aria-describedby',summary.id);
        review.append(summary);
        if (!removing) {
          const proposed = parseLrc(text.trim());
          summary.append(el('small','After saving · On this device · '+lyricFormat(proposed)));
          if (currentTimed && !proposed.length) {
            summary.append(el('p',previous ? 'This will replace your timed import with plain text.' :
              'Timing will be hidden until you clear this import.'));
          }
          const preview = el('div',text,'lyrics-plain');
          preview.dir = 'auto';
          preview.tabIndex = 0;
          preview.setAttribute('aria-label','Proposed lyrics');
          review.append(preview);
        }
        review.append(cancel,confirm);
        review.hidden = false;
        cancel.focus();
      } catch { status.textContent = 'Could not update lyrics in device storage.'; }
      finally { if (review.hidden) finish(); }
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

  // Yield during long in-memory reads so the user can still dismiss the panel.
  async function indexLibrary(rows, page, accept, status) {
    let start = performance.now();
    for (let i = 0, n = rows.length; i < n; i++) {
      if (i && i % 200 === 0 && performance.now() - start >= 8) {
        status.textContent = 'Reading collection · ' + count(i, 'track');
        await new Promise(resolve => setTimeout(resolve, 0));
        if (!page.alive() || rows !== items()) return false;
        start = performance.now();
      }
      accept(rows[i]);
    }
    return true;
  }

  // Keep just the index entries or the matching discography, never a second
  // full library. A new panel invalidates the in-flight page before continuing.
  async function browse(query, offline, page, accept, status) {
    if (offline) {
      for (const t of items()) accept(t);
      return true;
    }
    let after = 0, loaded = 0, generation, sourceOnly;
    try {
      do {
        const result = await call('search', {query, after, limit:200}, page.signal);
        if (!page.alive()) return false;
        const nextGeneration = result.display_generation || result.items[0]?.catalog_generation;
        const nextSourceOnly = result.items[0]?.source_tags_only;
        if (after && result.items.length && generation !== nextGeneration) return false;
        // The unfiltered cursor promises another row from the same source.
        if (after && !query && (!result.items.length || sourceOnly !== nextSourceOnly)) return false;
        generation = nextGeneration;
        sourceOnly = nextSourceOnly;
        // Only Artists uses an unfiltered read. Its first page validates the
        // loaded snapshot and also starts the regular read if it has changed.
        if (!query && !after && result.items.length && Number.isSafeInteger(result.next) && result.next > 0) {
          const rows = completeLibrary?.(result.items, generation);
          if (rows) return indexLibrary(rows, page, accept, status);
        }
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
      if (page.alive() && !loaded) {
        if (!query) await indexLibrary(items(), page, accept, status);
        else for (const t of items()) accept(t);
      }
    }
    return false;
  }

  function words(tag, value, cls) {
    const node = el(tag, value, cls);
    node.dir = 'auto';
    return node;
  }

  // Only catalog cover IDs may become image requests. Saved views use device
  // storage exclusively, and own the temporary URL for the life of this view.
  function sleeve(page, t, offline, large = false) {
    const box = el('span', null, large ? 'folio-sleeve' : 'artist-sleeve');
    if (!hasArt(t)) return box;
    const img = el('img');
    img.alt = large && t.album ? 'Cover of ' + t.album : '';
    img.decoding = 'async';
    if (!large) img.loading = 'lazy';
    img.onerror = () => img.remove();
    if (!offline) {
      img.src = '/art/' + t.cover + (large ? '' : '/small');
      box.append(img);
      return box;
    }
    async function load() {
      try {
        const blob = await localCover?.(t.cover);
        if (!blob || !page.alive()) return;
        const url = URL.createObjectURL(blob);
        page.signal.addEventListener('abort', () => URL.revokeObjectURL(url), {once:true});
        img.src = url;
        box.append(img);
      } catch { /* The printed sleeve also works without a saved image. */ }
    }
    if (large || typeof IntersectionObserver === 'undefined') void load();
    else {
      // Avoid decoding a whole saved discography on opening the artist.
      if (!page.covers) {
        page.covers = new IntersectionObserver(entries => {
          for (const entry of entries) if (entry.isIntersecting && page.alive()) {
            page.covers.unobserve(entry.target);
            page.pending.get(entry.target)?.();
            page.pending.delete(entry.target);
          }
        }, {root:page.dialog, rootMargin:'150px'});
        page.pending = new WeakMap();
        page.signal.addEventListener('abort', () => page.covers.disconnect(), {once:true});
      }
      page.pending.set(box, load);
      page.covers.observe(box);
    }
    return box;
  }

  // Source addresses are inert text. Even the fallback is only exposed after
  // an explicit copy action, and a stale clipboard result cannot move focus.
  function copyTools(page, choices, research = false) {
    const box = el('div', null, research ? 'artist-research' : 'folio-copy');
    const result = message('');
    const fallback = el('input');
    const what = research ? 'search link' : 'source URL';
    if (research) fallback.id = 'artist-link';
    fallback.readOnly = true;
    fallback.hidden = true;
    fallback.setAttribute('aria-label', research ? 'Search link to copy' : 'Source URL to copy');
    fallback.onfocus = () => fallback.select();
    let attempt = 0;
    for (const [site, url] of choices) {
      const label = research ? site + ' search link' : 'source URL';
      const b = action('Copy ' + label, 'explore-chip', async () => {
        if (!page.alive()) return;
        const tick = ++attempt, focus = document.activeElement;
        fallback.hidden = true;
        result.textContent = '';
        try {
          await navigator.clipboard.writeText(url);
          if (tick === attempt && page.alive()) result.textContent = research ? label + ' copied.' : 'Source URL copied.';
        } catch {
          if (tick !== attempt || !page.alive()) return;
          result.textContent = 'Copy the selected ' + what + ' manually.';
          fallback.value = url;
          fallback.hidden = false;
          if (document.activeElement === focus) {
            fallback.focus();
            fallback.select();
          }
        }
      });
      if (research) b.id = 'artist-' + site.toLowerCase();
      else if (site) b.setAttribute('aria-label', 'Copy source URL for ' + site);
      box.append(b);
    }
    box.append(result, fallback);
    return box;
  }

  function research(page, name) {
    const query = encodeURIComponent(name.toWellFormed ? name.toWellFormed() : name);
    return copyTools(page, [
      ['Wikipedia', 'https://en.wikipedia.org/wiki/Special:Search?search=' + query],
      ['MusicBrainz', 'https://musicbrainz.org/search?query=' + query + '&type=artist&method=indexed']
    ], true);
  }

  function sourceURL(raw) {
    const value = text(raw);
    if (!/^https?:\/\/[^\s\\\x00-\x1f\x7f]+$/i.test(value)) return '';
    try {
      const url = new URL(value);
      return url.hostname && !url.username && !url.password ? value : '';
    } catch { return ''; }
  }

  function jump(page, t, offline) {
    if (!page.alive()) return;
    select(t);
    return recording(t, offline);
  }

  function editorial(page, column, notes, tracks, t, offline) {
    const seen = new Set();
    const labels = {track:'The recording', album:'The album', artist:'The artist'};
    for (const note of Array.isArray(notes) ? notes : []) {
      const copy = text(note?.text);
      if (!copy || typeof note.kind !== 'string' || !Object.hasOwn(labels, note.kind)) continue;
      seen.add(copy);
      const article = el('article', null, 'folio-note');
      article.dataset.kind = note.kind;
      const title = text(note.title);
      article.append(el('div', labels[note.kind], 'folio-kicker'),
        words('h4', title || 'Listening notes', 'folio-headline'), words('p', copy, 'folio-prose'));
      const source = text(note.source), url = sourceURL(note.url);
      if (source || url) {
        const credit = el('div', null, 'folio-source');
        if (source) credit.append(words('cite', source));
        if (url) credit.append(copyTools(page, [[source || title, url]]));
        article.append(credit);
      }
      if (text(note.related)) {
        const matches = tracks.filter(row => row.id !== t?.id && row.title === note.related);
        // Never guess between duplicate titles or editions.
        if (matches.length === 1) {
          const go = action('', 'folio-related', () => jump(page, matches[0], offline));
          go.append(el('span', 'Go to'), words('strong', note.related));
          article.append(go);
        }
      }
      column.append(article);
    }
    return seen;
  }

  function passage(column, seen, label, copy, cls = '') {
    if (!copy || seen.has(copy)) return;
    seen.add(copy);
    const section = el('section', null, 'folio-passage');
    section.append(el('h4', label, 'explore-heading'), words('p', copy, 'folio-prose ' + cls));
    column.append(section);
  }

  function facts(tracks, info, recording = false) {
    const fields = el('dl', null, 'artist-facts');
    function field(label, values) {
      const list = clean(values);
      if (!list.length) return;
      const value = words('dd', join(list));
      value.dataset.field = label.toLowerCase();
      fields.append(el('dt', label), value);
    }
    const years = clean([info.years || [], tracks.map(yearOf), tags(tracks, /^(date|year|originaldate)$/)])
      .map(year => year.match(/^\d{4}(?=$|[-/.])/)?.[0]).filter(Boolean).sort();
    if (recording) {
      const [t] = tracks;
      field('Artist', [t.artist]);
      field('Additional artists', [t.artist_names || []]);
      if (key(t.album_artist) !== key(t.artist)) field('Album artist', [t.album_artist]);
      field('Date', tags(tracks, /^(date|releasedate)$/));
      field('Original date', tags(tracks, /^(originaldate|originalyear)$/));
      field('Catalogue', tags(tracks, /^(catalognumber|cataloguenumber|catalognr|catalogno)$/));
      field('Work', tags(tracks, /^(work|worktitle|grouping)$/));
      field('Movement', tags(tracks, /^(movement|movementname|movementnumber)$/));
      field('Recorded at', tags(tracks, /^(recordinglocation|recordingvenue|recordingstudio|venue)$/));
      field('Language', tags(tracks, /^language$/));
    } else {
      field('Years', years);
      field('Also credited as', [info.aliases || [], tags(tracks, /^(artistalias|artistaliases|artistaka)$/)]);
      field('Artist location', [info.origins || [], tags(tracks, /^(artistcountry|artistorigin|artistlocation)$/)]);
    }
    field('Genres', [info.genres || [], tags(tracks, /^genre$/)]);
    field('Style', tags(tracks, /^(style|subgenre)$/));
    field('Mood', tags(tracks, /^mood$/));
    field('Labels', [info.labels || [], tags(tracks, /^(recordlabel|label|publisher|organization)$/)]);
    for (const [label, values] of creditFields(tracks, info)) field(label, values);
    if (recording) field('Copyright', tags(tracks, /^(copyright|phonographiccopyright)$/));
    field('References', [info.links || []]);
    return fields;
  }

  function hero(page, artwork, offline, heading, subheading, pairs) {
    const top = el('div', null, 'folio-hero');
    const body = el('div', null, 'folio-byline');
    const stats = el('dl', null, 'folio-stats');
    body.append(heading);
    if (subheading) body.append(words('div', subheading, 'folio-album'));
    for (const [label, value] of pairs) {
      if (!value) continue;
      const stat = el('div');
      stat.append(el('dt', label), words('dd', value));
      stats.append(stat);
    }
    body.append(stats);
    top.append(sleeve(page, artwork, offline, true), body);
    page.root.append(top);
    return body;
  }

  function columns(root) {
    const grid = el('div', null, 'folio-grid');
    const column = el('div', null, 'folio-reading');
    const rail = el('div', null, 'folio-rail');
    grid.append(column, rail);
    root.append(grid);
    return {column, rail};
  }

  function technical(t, offline) {
    const box = el('details', null, 'folio-technical');
    box.append(el('summary', t.edited_fields?.length ? 'Technical details & edited tags' : 'Technical details & raw tags'));
    const audio = t.audio || {};
    const codec = t.mime && t.audio && format ? format(t) : t.mime;
    const file = join([codec, audio.channels && audio.channels + ' ch']);
    if (file) box.append(el('p', file, 'folio-format'));
    box.append(el('p', offline ? 'Offline copy' : 'Original file', 'explore-subtitle'));
    const fields = el('dl', null, 'folio-tags');
    for (const [field, values] of Object.entries(t.tags || {})) {
      fields.append(words('dt', field), words('dd', Array.isArray(values) ? values.join(' · ') : values));
    }
    box.append(fields.childElementCount ? fields : el('p', 'No tags available.', 'explore-subtitle'));
    return box;
  }

  function trackList(page, rail, t, tracks, offline) {
    const list = el('section', null, 'folio-tracks');
    const heading = el('h4', offline ? 'Saved from this release' : 'On this release', 'explore-heading');
    const total = tracks.every(duration) ? stamp(tracks.reduce((n, row) => n + row.audio.duration, 0)) : '';
    list.append(heading, words('div', t.album, 'folio-release-name'),
      el('div', join([count(tracks.length, 'track'), total]), 'explore-subtitle'));
    const multi = new Set(tracks.map(row => row.disc_no)).size > 1;
    let disc;
    for (const row of tracks) {
      if (multi && disc !== row.disc_no) {
        disc = row.disc_no;
        list.append(el('h5', disc ? 'Disc ' + disc : 'Unnumbered disc', 'folio-kicker'));
      }
      const here = row.id === t.id;
      const line = here ? el('div', null, 'folio-track') :
        action('', 'folio-track', () => jump(page, row, offline));
      if (here) line.setAttribute('aria-current', 'true');
      line.dataset.track = row.id;
      const name = el('span');
      name.append(words('span', row.title || 'Untitled recording'));
      if (row.artist && key(row.artist) !== key(t.album_artist)) name.append(words('small', row.artist));
      line.append(el('small', row.track_no ? String(row.track_no).padStart(2, '0') : '–'),
        name, el('time', duration(row)));
      list.append(line);
    }
    rail.append(list);
  }

  function connectionsList(page, parent, title, list, offline) {
    if (!list.length) return;
    const section = el('section', null, 'folio-connections');
    section.append(words('h4', title, 'explore-heading'));
    for (const row of list) {
      const link = action('', 'artist-album', () => jump(page, row, offline));
      const label = el('span');
      label.append(words('strong', row.album || 'Untitled release'),
        words('small', join([yearOf(row), row.edition, row.title])));
      link.append(sleeve(page, row, offline), label);
      section.append(link);
    }
    parent.append(section);
  }

  async function recording(selected, offline = false) {
    const page = open('Recording details', 'recording');
    const {root, alive} = page;
    if (!selected?.id) return root.append(message('Select a recording to see its details.'));
    let t = selected, status = '';
    if (!offline) {
      const waiting = message('Reading recording details…');
      root.append(waiting);
      try {
        const detail = await call('detail', {track:selected.id, context:true}, page.signal);
        if (!alive()) return;
        if (detail?.id !== selected.id || (selected.version && selected.version !== detail.version) ||
            (selected.sha256 && selected.sha256 !== detail.sha256)) {
          status = 'This recording has changed. Refresh the collection to see its new details.';
        } else {
          // A reset can legitimately remove optional fields from a fresh
          // detail. Do not resurrect old edits from a cached selection.
          t = {...selected, ...detail};
          for (const field of ['artist_names', 'edited_fields', 'release_notes', 'source_tags_only']) {
            if (!Object.hasOwn(detail, field)) delete t[field];
          }
        }
      } catch {
        status = 'Recording details are unavailable. Showing the collection entry.';
      }
      if (!alive()) return;
      waiting.remove();
    }
    if (t.source_tags_only && !status) status = 'Showing source tags. MPX edits are unavailable.';
    const {tracks, releases, editions, namesakes, nearby} = connections(t, items());
    const heading = words('h3', t.title || 'Untitled recording', 'explore-title');
    const position = [t.disc_no && 'Disc ' + t.disc_no, t.track_no && 'Track ' + t.track_no].filter(Boolean).join(' / ');
    const pairs = [['Year', yearOf(t)], ['Edition', t.edition], ['Position', position], ['Length', duration(t)]];
    if (!pairs.some(([,value]) => value)) pairs.push(['Collection', offline ? 'Offline copy' : 'Library']);
    const body = hero(page, hasArt(t) ? t : tracks.find(hasArt), offline, heading, t.album, pairs);
    const tools = el('div', null, 'folio-actions');
    const back = () => recording(selected, offline);
    const names = namesOf(t);
    for (const name of names) {
      const about = action('', 'folio-artist', () => artist(t, offline, back, name));
      about.setAttribute('aria-label', 'About the artist · ' + name);
      about.append(words('span', name));
      tools.append(about);
    }
    tools.append(action('Lyrics', 'explore-chip', () => lyrics(t, offline, back)));
    body.append(tools);
    if (status) root.append(message(status));
    else if (Array.isArray(t.edited_fields) && t.edited_fields.length) {
      root.append(words('p', 'Edited in MPX · ' + t.edited_fields.map(name => name.replaceAll('_', ' ')).join(', '),
        'folio-edited'));
    }
    const incomplete = !offline && partial();
    if (incomplete) root.append(message('Connections reflect the recordings loaded so far.'));
    const {column, rail} = columns(root);
    const seen = editorial(page, column, t.notes, tracks, t, offline);
    for (const [label, pattern] of [
      ['Recording notes', /^(description|trackdescription|tracknotes|recordingnotes|synopsis|notes|comment|comments|comm)$/],
      ['Album notes', albumNotes],
      ['Artist biography', biography],
      ['Artist notes', artistNotes]
    ]) {
      for (const copy of tags([t], pattern)) passage(column, seen, label, copy);
    }
    const siblings = tracks.filter(row => row.id !== t.id);
    for (const copy of clean([t.release_notes || [], tags(siblings, albumNotes)])) {
      passage(column, seen, 'Album notes from this release', copy);
    }
    if (!seen.size) {
      const scope = offline ? 'your saved selection' : incomplete ? 'the loaded selection' : 'your collection';
      const lines = [];
      if (text(t.album)) {
        const subject = scope.charAt(0).toUpperCase() + scope.slice(1);
        lines.push(subject + ' includes ' + count(tracks.length, 'track') + ' from ' + t.album + '.');
      }
      if (releases.length > 1) lines.push(collectionStory(t.album_artist, releases, lines.length ? '' : scope));
      passage(column, seen, 'From the collection', lines.join(' '));
    }
    const credits = facts([t], {}, true);
    if (credits.childElementCount) column.append(el('h4', 'Credits & release', 'explore-heading'), credits);
    const performers = clean(tracks.map(row => row.artist)).filter(name => !names.some(n => key(n) === key(name)));
    if (performers.length) {
      const links = el('div', null, 'folio-actions');
      for (const name of performers) {
        links.append(action(name, 'folio-artist', () => artist(t, offline, back, name)));
      }
      column.append(el('h4', 'Artists on this release', 'explore-heading'), links);
    }
    trackList(page, rail, t, tracks, offline);
    connectionsList(page, rail, 'Other editions', editions, offline);
    connectionsList(page, rail, 'Same title & artist', namesakes, offline);
    connectionsList(page, column, 'More from ' + t.album_artist, nearby, offline);
    root.append(technical(t, offline));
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
      const label = el('span');
      label.append(words('strong', first.album || 'Untitled release'),
        words('small', join([first.year, first.edition, count(tracks.length, 'track')])));
      album.append(sleeve(page, tracks.find(hasArt), offline), label);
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

  async function artist(t, offline = false, back, requested) {
    const name = text(requested) || text(t?.album_artist) || text(t?.artist);
    const page = open('Artist', 'artist');
    const {root, alive} = page;
    if (!name) return root.append(message('Select a recording with an album artist.'));
    if (back) root.append(action(requested ? '‹ Recording details' : '‹ All artists', 'artist-back', back));
    const heading = words('h3', name, 'explore-title artist-name');
    const summary = message('Reading artist details…');
    root.append(heading, summary);
    const tracks = new Map();
    const target = key(name);
    const accept = item => {
      if (namesOf(item).some(name => key(name) === target)) tracks.set(item.id, item);
    };
    const [info, complete] = await Promise.all([
      offline ? null : Promise.resolve().then(() => call('artist', {name}, page.signal)).catch(() => null),
      browse(Array.from(name).slice(0,256).join(''), offline, page, accept, summary)
    ]);
    if (!alive()) return;
    if (t.id && (offline || !complete) && !tracks.has(t.id)) accept(t);
    const all = [...tracks.values()];
    const releases = new Map();
    for (const track of all) {
      if (!releases.has(track.release)) releases.set(track.release, []);
      releases.get(track.release).push(track);
    }
    const context = t.release ? releases.get(t.release) || [] : releases.size === 1 ? all : [];
    // Artist search can omit other performers on the same album. Consult the
    // loaded release for a related title, without adding it to the discography.
    const release = t.release || context[0]?.release;
    const album = new Map(context.map(row => [row.id, row]));
    if (release) for (const row of items()) if (row.release === release) album.set(row.id, row);
    const artwork = context.find(hasArt) || all.find(hasArt);
    const range = yearRange(clean([info?.years || [], all.map(yearOf)]));
    summary.remove();
    const body = hero(page, artwork, offline, heading, offline ? 'Saved selection' : 'In your library', [
      ['Releases', String(info?.releases ?? releases.size)], ['Tracks', String(info?.tracks ?? all.length)],
      ['Years', range]
    ]);
    if (artwork?.album) body.append(words('small', 'Sleeve · ' + join([artwork.album, artwork.edition]), 'folio-caption'));
    if (t.id && !requested) {
      body.append(action('Recording details', 'explore-chip', () => recording(t, offline)));
    }
    if (!complete) root.append(message('Could not load the complete discography. Showing available tracks.'));
    if (!offline && !info) root.append(message('Artist details are unavailable. Showing loaded tags.'));
    if (info?.source_tags_only) root.append(message('Showing source tags. MPX edits are unavailable.'));
    const {column, rail} = columns(root);
    const notes = new Map();
    if (!info?.notes?.length) {
      for (const row of all) {
        if (key(row.album_artist || row.artist) !== target) continue;
        for (const note of Array.isArray(row.notes) ? row.notes : []) {
          if (note?.kind !== 'artist') continue;
          if (release && row.release === release) notes.set(note.text, note);
          else if (!notes.has(note.text)) notes.set(note.text, {...note,related:null});
        }
      }
    }
    const entries = info?.notes?.length ? info.notes : [...notes.values()];
    const seen = editorial(page, column, entries, [...album.values()], t, offline);
    const bio = text(info?.bio) || tags(all, biography)[0];
    passage(column, seen, 'Biography', bio, 'artist-bio');
    for (const copy of clean([info?.artist_notes || [], tags(all, artistNotes)])) {
      passage(column, seen, 'Artist notes', copy);
    }
    if (!seen.size) {
      const scope = offline ? 'your saved selection' : complete ? 'your collection' : 'the loaded selection';
      passage(column, seen, 'From the collection', collectionStory(name, [...releases.values()].map(rows => rows[0]), scope));
    }
    const details = facts(all, info || {});
    if (details.childElementCount) column.append(el('h4', 'Collection credits', 'explore-heading'), details);
    if (!seen.size && !details.childElementCount) column.append(el('p', 'No biography in the available tags.', 'artist-bio empty'));
    column.append(el('h4', 'Further reading', 'explore-heading'), research(page, name));
    rail.append(el('h4', 'Discography', 'explore-heading'));
    if (releases.size) rail.append(discography(page, releases, offline));
    else rail.append(message(offline ? 'No releases in this saved selection.' : 'No matching releases available.'));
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
      for (const name of namesOf(t)) names.set(key(name), name);
      for (const [id, name] of names) {
        if (!groups.has(id)) groups.set(id, {name, releases:new Set(), tracks:0});
        const group = groups.get(id);
        group.releases.add(t.release);
        group.tracks++;
      }
    }, loading);
    if (!page.alive()) return;
    const sorted = [...groups.values()].sort((a,b) => byName.compare(a.name, b.name));
    function index(view, query = '', position = 0, previous, restored) {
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
      // Keep both ends available for End and reverse Tab. Reserve one block
      // at a time in between, so a thumb jump can go straight to any artist.
      const batch = 64, rowHeight = 76; // intrinsic content height plus padding
      const initial = entry => Array.from(entry.name)[0].toUpperCase();
      const pending = new Map();
      let entries, shown;
      function fill(start) {
        const block = pending.get(start);
        if (!block) return;
        pending.delete(start);
        shown.add(start);
        block.style.height = '';
        block.replaceChildren();
        // Each visible run needs a heading, even if the same initial begins
        // in an earlier block that has not been shown yet.
        let letter = shown.has(start - batch) ? initial(entries[start - 1]) : null;
        for (const entry of entries.slice(start, start + batch)) {
          const next = initial(entry);
          if (letter !== next) {
            letter = next;
            block.append(el('h3', letter, 'artist-letter'));
          }
          const row = action('', 'artist-entry', () => {
            const pos = view.dialog?.scrollTop || 0;
            artist({album_artist:entry.name}, offline, () =>
              index(open('Artists', 'artists'), filter.value, pos, entry, shown));
          });
          row.dataset.artist = entry.name;
          row.append(el('strong', entry.name), el('small', join([count(entry.releases.size, 'release'),
            count(entry.tracks, 'track')])));
          block.append(row);
          if (entry === previous) row.focus({preventScroll:true});
        }
        // Joining two runs can make the following block's heading redundant.
        const heading = block.nextElementSibling?.firstElementChild;
        if (heading?.classList.contains('artist-letter') && heading.textContent === letter) heading.remove();
        const first = block.querySelector('button');
        first.onfocus = () => fill(start - batch);
        if (first !== block.lastElementChild) block.lastElementChild.onfocus = () => fill(start + batch);
        return first;
      }
      function render() {
        const term = fold(filter.value);
        entries = term ? sorted.filter(entry => (entry.folded ??= fold(entry.name)).includes(term)) : sorted;
        status.textContent = join([offline ? 'Saved selection' : '', count(entries.length, 'artist')]);
        list.replaceChildren();
        pending.clear();
        shown = new Set();
        for (let start = 0; start < entries.length; start += batch) {
          const block = el('div');
          list.append(block);
          pending.set(start, block);
          if (!start || entries.length - start < batch * 1.5 || restored?.has(start)) {
            fill(start);
          } else {
            block.style.height = batch * rowHeight + 'px';
            block.append(action('Show artists ' + (start + 1) + '–' + (start + batch),
              'explore-chip', () => fill(start)?.focus()));
          }
        }
        if (!entries.length) list.append(el('p', term ? 'No artists match this filter.' : 'No artists available.', 'explore-empty'));
        restored = previous = null;
      }
      view.dialog?.addEventListener('scroll', () => {
        if (!pending.size || !view.alive()) return;
        const {top, bottom, height} = view.dialog.getBoundingClientRect();
        // A short lead covers a wheel step without rendering distant blocks
        // when the user moves the scrollbar to a different part of the index.
        const lead = height / 4;
        const near = [];
        for (const [start, block] of pending) {
          const box = block.getBoundingClientRect();
          if (box.top < bottom + lead && box.bottom > top - lead) near.push(start);
        }
        for (const start of near) fill(start);
      }, {signal:view.signal});
      filter.oninput = render;
      render();
      if (view.dialog) view.dialog.scrollTop = position;
    }
    index(page);
  }

  return {recording, lyrics, artist, artists};
}
