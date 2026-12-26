// The server owns membership and counts. Keep only the visible pages here.
// A saved view contains criteria, never track IDs, edits or write authority.
const PAGE = 40, MAX_RULES = 24, MAX_VIEWS = 32, MAX_VALUES = 32;
const common = ['genre','subgenre','artist','album','album_artist','year','title',
  'songwriter','producer','composer','lyricist','writer','vocalist','edition','codec'];
const technical = new Set(['codec','size','mime','bits','bit_rate','sample_rate','channels','duration','track_no','disc_no']);
const byName = new Intl.Collator(undefined,{sensitivity:'base',numeric:true});
const operators = new Map([['is','is'],['has','contains'],['missing','is missing'],
  ['greater','is greater than'],['less','is less than']]);
const modes = new Map([
  ['add',['Add','Keep existing values and add these.']],
  ['set',['Replace','Replace all values of this field with these.']],
  ['remove',['Remove','Remove only these values from this field.']],
  ['reset',['Reset','Discard MPX changes to this field and use the original tags.']]
]);
const number = n => n.toLocaleString();
const count = n => number(n) + (n === 1 ? ' track' : ' tracks');
const label = field => field === 'album_artist' ? 'Album artist' :
  common.includes(field) ? field[0].toUpperCase()+field.slice(1) : field;
const clean = (s,n) => typeof s === 'string' && s.length <= n && !/[\u0000-\u001f\u007f]/.test(s);
const bytes = s => new TextEncoder().encode(s).length;
const fieldKey = s => s.trim().toLowerCase().replace(/[ ._-]+/g,'_').replace(/^_|_$/g,'');
const validField = s => clean(s,128) && /^[\p{L}\p{N} ._-]+$/u.test(s) &&
  fieldKey(s) !== '' && bytes(fieldKey(s)) <= 64;
const validValue = s => clean(s,1024) && s.trim() !== '' && bytes(s) <= 1024;
const same = (a,b) => a.field === b.field && a.op === b.op && a.value === b.value;
const describe = r => [label(r.field),operators.get(r.op),r.value].filter(Boolean).join(' ');
const copyRule = ({field,op,value}) => ({field,op,value});
const normalized = s => s.trim().normalize('NFC').toLowerCase();
const distinct = list => new Set(list.map(normalized)).size === list.length;
const integer = n => Number.isSafeInteger(n) && n >= 0;

const snapshotLimit = 4096;
const coverageFields = [
  'tracks','releases','cover_references','missing_title_tag','missing_artist_tag','missing_album_tag',
  'lyrics_any','lyrics_none','lyrics_embedded','lyrics_sidecar','lyrics_timed',
  'lyrics_embedded_timed','lyrics_sidecar_timed','releases_with_album_notes',
  'album_artists','album_artists_with_bio_or_notes','album_artists_without_bio_or_notes'
];
const creditFields = ['tracks_with_songwriter','tracks_with_producer'];

// The CLI writes a flat object of unsigned decimal integers. Read that exact
// subset so duplicate keys and rounded fractions cannot disappear in JSON.parse.
function parseCoverage(raw) {
  if (typeof raw !== 'string' || raw.length > snapshotLimit || /[^a-z_0-9":{}, \t\r\n]/.test(raw)) throw Error();
  const text = raw.trim();
  if (!text.startsWith('{') || !text.endsWith('}')) throw Error();
  const data = Object.create(null);
  for (const entry of text.slice(1,-1).split(',')) {
    const pair = /^\s*"([a-z_]+)"\s*:\s*(0|[1-9][0-9]*)\s*$/.exec(entry);
    if (!pair || Object.hasOwn(data,pair[1])) throw Error();
    data[pair[1]] = Number(pair[2]);
  }
  const keys = Object.keys(data);
  const expected = keys.length === coverageFields.length ? coverageFields : coverageFields.concat(creditFields);
  const {tracks,releases,album_artists:artists} = data;
  if (keys.length !== expected.length || !expected.every(k => integer(data[k]) && data[k] <= tracks) ||
      releases > 1048576 || artists > 1048576 || (tracks > 0 && !releases) ||
      data.releases_with_album_notes > releases ||
      data.album_artists_without_bio_or_notes !== artists - data.album_artists_with_bio_or_notes ||
      data.lyrics_none !== tracks - data.lyrics_any ||
      data.lyrics_sidecar !== data.lyrics_any - data.lyrics_embedded ||
      data.lyrics_sidecar_timed !== data.lyrics_timed - data.lyrics_embedded_timed ||
      data.lyrics_embedded_timed > data.lyrics_embedded || data.lyrics_sidecar_timed > data.lyrics_sidecar) throw Error();
  return data;
}

function validView(v) {
  return v && clean(v.name,64) && v.name.trim() && clean(v.query,256) &&
    Array.isArray(v.fields) && v.fields.length === 3 && v.fields.every(validField) && distinct(v.fields) &&
    Array.isArray(v.sorts) && v.sorts.length === 3 && v.sorts.every(x => ['name','count'].includes(x)) &&
    Array.isArray(v.filters) && v.filters.length <= MAX_RULES &&
    v.filters.every(r => r && validField(r.field) && operators.has(r.op) &&
      (r.op === 'missing' ? r.value === '' : validValue(r.value)));
}

function readViews(key) {
  const raw = localStorage.getItem(key);
  if (raw === null) return [];
  if (raw.length > 256*1024) throw Error();
  const views = JSON.parse(raw);
  if (!Array.isArray(views) || views.length > MAX_VIEWS || !views.every(validView) ||
      !distinct(views.map(v=>v.name))) throw Error();
  return views;
}

function checked(reply) {
  if (!reply || !integer(reply.total) || !clean(reply.revision,512) || !reply.revision ||
      !Array.isArray(reply.fields) || !Array.isArray(reply.values) ||
      !/^[0-9a-f]{64}$/.test(reply.catalog_generation) || !Array.isArray(reply.ids) || !Array.isArray(reply.versions) ||
      reply.ids.length !== reply.versions.length || !reply.versions.every(v=>/^[0-9a-f]{64}$/.test(v)) ||
      reply.ids.length > PAGE || reply.ids.length > reply.total ||
      !reply.ids.every(id => clean(id,128) && id) || new Set(reply.ids).size !== reply.ids.length ||
      !(reply.next === null || integer(reply.next))) throw Error();
  return reply;
}

// The file is data, never an edit request. Tuples avoid ambiguous duplicate
// keys. References are shown as plain text and never resolved over the network.
function parseCredits(raw) {
  const file = JSON.parse(raw);
  const digest = v => typeof v==='string' && /^[0-9a-f]{64}$/.test(v);
  const short = v => clean(v,128) && v.trim()===v && v &&
    !/[\u0080-\u009f\u2028-\u202e\u2066-\u2069\p{Cs}]/u.test(v);
  if (!Array.isArray(file) || file.length!==3 || file[0]!=='MPXCREDITS1' || !digest(file[1]) ||
      !Array.isArray(file[2]) || !file[2].length || file[2].length>2000) throw Error();
  const counts = new Map(), ready = [];
  for (const entry of file[2]) {
    if (!Array.isArray(entry) || entry.length!==5) throw Error();
    const [id,version,release,role,evidence] = entry;
    if (!short(id) || !/^[0-9a-f]{32}$/.test(id) || !digest(version) || !short(release) || !/^[0-9a-f]{32}$/.test(release) ||
        !short(role) || !Array.isArray(evidence) || evidence.length>8) throw Error();
    const key = id+':'+fieldKey(role).replaceAll('_','').replace(/s$/,'');
    counts.set(key,(counts.get(key)||0)+1);
    for (const item of evidence) {
      if (!Array.isArray(item) || item.length!==4 || !item.slice(0,3).every(short) ||
          !Array.isArray(item[3]) || item[3].length>32 || !item[3].every(short)) throw Error();
    }
    if (!['producer','lyricist','composer','songwriter'].includes(role) || evidence.length<2 ||
        !distinct(evidence.map(e=>e[0])) || !distinct(evidence.map(e=>e[2]))) continue;
    const values = evidence[0][3];
    if (!values.length || !distinct(values) || !evidence.some(e=>e[1]==='track') ||
        !evidence.every(([,scope,,names]) =>
          (scope==='track' || (scope==='recording' && role==='producer') ||
           (scope==='linked-work' && role!=='producer')) &&
          names.length===values.length && names.every((v,i)=>v===values[i]))) continue;
    ready.push({key,evidence,review:{id,version,release,role,values,catalog_generation:file[1]}});
  }
  const proposals = ready.filter(p=>counts.get(p.key)===1);
  return {proposals,held:file[2].length-proposals.length};
}

// WebKit may report a null origin for the native player scheme. Keep the
// source host in the key there too, even if the storage area is shared.
function defaultScope() {
  return location.origin === 'null' && location.host ? location.protocol+'//'+location.host : location.origin;
}

export function organize({panel,button,el,call,select,items,scope=defaultScope,changed:onUpdate}) {
  const node = (cls,...children) => {
    const box = el('div',null,'org-'+cls);
    box.append(...children);
    return box;
  };
  const text = (tag,value,cls='') => {
    const t = el(tag,value,cls);
    t.dir = 'auto';
    return t;
  };
  function action(name,caption,click,cls='') {
    const b = button(caption,click);
    b.type = 'button';
    b.className = 'org-btn '+cls;
    b.dataset.action = name;
    return b;
  }
  function named(control,name) {
    control.setAttribute('aria-label',name);
    return control;
  }
  function input(name,placeholder,max=256) {
    const i = named(el('input'),name);
    i.type = 'text';
    i.dir = 'auto';
    i.placeholder = placeholder;
    i.maxLength = max;
    i.autocomplete = 'off';
    return i;
  }
  function choices(name,options,initial) {
    const s = named(el('select'),name);
    for (const [value,title] of options) s.add(new Option(title,value));
    s.value = initial;
    return s;
  }
  function caption(name,control) {
    const l = el('label',null,'org-label');
    l.append(el('span',name),control);
    return l;
  }
  function coverageReport(data) {
    const report = node('report');
    function group(title,rows) {
      const section = el('section'), list = el('dl');
      for (const [label,n,total=data.tracks] of rows) {
        const value = n === undefined ? 'Not reported' : number(n)+' of '+number(total);
        list.append(el('dt',label),el('dd',value));
      }
      section.append(el('h4',title),list);
      report.append(section);
    }
    group('Recording copies',[
      ['Missing title tag',data.missing_title_tag],
      ['Missing artist tag',data.missing_artist_tag],
      ['Missing album tag',data.missing_album_tag],
      ['Artwork reference',data.cover_references]
    ]);
    group('Lyrics by copy',[
      ['Any lyrics',data.lyrics_any],
      ['Timed lyrics',data.lyrics_timed],
      ['Plain lyrics',data.lyrics_any-data.lyrics_timed],
      ['No lyrics',data.lyrics_none]
    ]);
    group('Explicit credits by copy',[
      ['Songwriter',data.tracks_with_songwriter],
      ['Producer',data.tracks_with_producer]
    ]);
    group('Selected lyric sources',[
      ['Embedded',data.lyrics_embedded],
      ['Timed among embedded',data.lyrics_embedded_timed,data.lyrics_embedded],
      ['Plain among embedded',data.lyrics_embedded-data.lyrics_embedded_timed,data.lyrics_embedded],
      ['Sidecar',data.lyrics_sidecar],
      ['Timed among sidecars',data.lyrics_sidecar_timed,data.lyrics_sidecar],
      ['Plain among sidecars',data.lyrics_sidecar-data.lyrics_sidecar_timed,data.lyrics_sidecar]
    ]);
    group('Release notes',[
      ['Releases with album notes',data.releases_with_album_notes,data.releases]
    ]);
    group('Album artist labels',[
      ['With a biography or notes',data.album_artists_with_bio_or_notes,data.album_artists],
      ['Without either',data.album_artists_without_bio_or_notes,data.album_artists]
    ]);
    return report;
  }

  // No bridge, player, storage or saved-view access. Drop both the file
  // selection and rendered totals when returning to the live workspace.
  function showCoverage(workspace,trigger,dialog) {
    const view = el('section',null,'org-coverage');
    const heading = el('h3','Collection coverage','org-edit-title');
    heading.id = 'org-coverage-title';
    view.setAttribute('aria-labelledby',heading.id);
    const instructions = el('p','Choose JSON from mpx coverage INDEX_DIR (up to 4 KiB). Save it as coverage.txt for the Mac app.');
    instructions.id = 'org-coverage-instructions';
    const file = el('input');
    file.type = 'file';
    file.accept = '.json,.txt';
    file.hidden = true;
    const choose = action('choose-coverage','Choose snapshot',()=>file.click(),'org-primary');
    choose.setAttribute('aria-describedby',instructions.id);
    const back = action('close-coverage','Back to filters',()=>{
      view.remove();
      workspace.hidden = false;
      trigger.focus();
    });
    const notice = el('p','No snapshot selected.','org-coverage-status');
    notice.setAttribute('role','status');
    const output = node('coverage-output');
    view.append(node('inline',heading,back),instructions,
      el('p','This is a full collection snapshot. It may be out of date or from another library. Filters do not apply. MPX reads it on this device only, without saving it.','org-help'),
      node('inline',choose,file,notice),output);
    let selection = 0;
    file.onchange = async () => {
      const snapshot = file.files[0];
      file.value = '';
      if (!snapshot) return;
      const stamp = ++selection;
      const current = () => stamp === selection && view.isConnected && (!dialog || dialog.open);
      output.replaceChildren();
      if (snapshot.size > snapshotLimit) {
        notice.textContent = 'Snapshot too large. Choose a file up to 4 KiB.';
        return;
      }
      notice.textContent = 'Reading snapshot…';
      let buffer;
      try {
        buffer = await snapshot.slice(0,snapshotLimit+1).arrayBuffer();
        if (buffer.byteLength !== snapshot.size) throw Error();
      } catch {
        if (current()) notice.textContent = 'Could not read this file. Choose the snapshot again.';
        return;
      }
      if (!current()) return;
      let data;
      try {
        data = parseCoverage(new TextDecoder('utf-8',{fatal:true}).decode(buffer));
      } catch {
        notice.textContent = 'Invalid snapshot. Choose a complete, unmodified MPX coverage report.';
        return;
      }
      notice.textContent = (data.tracks ? 'Snapshot loaded. '+count(data.tracks)+' in the collection.' : 'Empty collection.') +
        (data.tracks_with_songwriter === undefined ? ' This older snapshot does not report credits.' : '');
      output.append(coverageReport(data),
        el('p','Covers count references only. Artist counts use primary album artist labels. Each copy counts at most once per credit role and uses at most one lyric source. Device imports are excluded.','org-help'));
    };
    view.onkeydown = event => {
      if (event.key !== 'Escape' || event.isComposing || event.defaultPrevented) return;
      event.preventDefault();
      back.click();
    };
    workspace.hidden = true;
    workspace.after(view);
    if (dialog) dialog.scrollTop = 0;
    choose.focus();
  }
  const enter = (control,apply) => {
    control.onkeydown = event => {
      if (event.key === 'Enter' && !event.isComposing) {
        event.preventDefault();
        apply();
      }
    };
  };
  // One Tab stop per scrolling list, including when the list grows to
  // hundreds of values. Native buttons retain Enter and Space activation.
  function navigate(list,selector) {
    const buttons = () => [...list.querySelectorAll(selector)].filter(b=>!b.disabled);
    function tabTo(target) {
      for (const b of buttons()) b.tabIndex = b===target ? 0 : -1;
    }
    list.addEventListener('focusin',e=>{
      if (e.target.matches(selector)) tabTo(e.target);
    });
    list.onkeydown = event => {
      if (!event.target.matches(selector) || event.altKey || event.metaKey || event.ctrlKey) return;
      if (!['ArrowUp','ArrowDown','Home','End'].includes(event.key)) return;
      event.preventDefault();
      const choices = buttons(), i = choices.indexOf(event.target);
      const next = event.key === 'Home' ? 0 : event.key === 'End' ? choices.length-1 :
        i+(event.key === 'ArrowDown'?1:-1);
      choices[next]?.focus();
    };
    return () => tabTo(buttons()[0]);
  }

  return function open() {
    const body = panel('Organize'), dialog = body.closest('dialog');
    const root = el('div',null,'organize');
    body.append(root);
    const key = () => typeof scope === 'function' ? scope() : scope;
    let rows = items();
    const source = key();
    const scoped = () => rows === items() && source === key() &&
      document.getElementById('saved')?.getAttribute('aria-pressed') !== 'true' && !rows?.[0]?.sourceId;
    const attached = () => root.isConnected && (!dialog || dialog.open);
    const unavailable = () => root.replaceChildren(el('p','Open Organize from the connected collection.','org-empty'));
    if (!Array.isArray(rows) || !scoped() || !clean(source,512) || !source || source==='null') return unavailable();
    const viewStorageName = 'mpx.organize.v1.'+source;
    const status = el('p',null,'org-status');
    status.setAttribute('role','status');
    const workspace = node('workspace'), editor = node('editor');
    const hints = el('datalist');
    hints.id = 'org-fields';
    root.append(workspace,editor,hints);
    editor.hidden = true;
    const message = value => {status.textContent = value;};
    let generation = 0, timer, closed = false, pageSource, pendingPage;
    let filters = [], views = [], result = null, current = {offset:0}, previous = [];
    let fields = [...common], indexed = 0, mixedCatalog = false;
    const tracks = new Map();
    const facets = [];
    function invalidate() {
      ++generation;
      clearTimeout(timer);
      pendingPage?.abort();
      for (const f of facets) {
        clearTimeout(f.timer);
        f.pending?.abort();
      }
    }
    function dispose() {
      closed = true;
      invalidate();
      tracks.clear();
      dialog?.removeEventListener('close',onClose);
    }
    function onClose() {
      // The browser can deliver the previous dialog's close after this
      // panel was opened in the same task.
      if (dialog?.open && root.isConnected) return;
      dispose();
      root.remove();
    }
    dialog?.addEventListener('close',onClose);
    function alive(stamp=generation) {
      if (closed || stamp !== generation || !attached()) return false;
      if (scoped()) return true;
      dispose();
      unavailable();
      return false;
    }
    function fieldInput(title,value='') {
      const i = input(title,'Field name',128);
      i.setAttribute('list',hints.id);
      i.value = value;
      return i;
    }
    function fieldName(raw) {
      const key = fieldKey(raw);
      return fields.find(f => fieldKey(f) === key) || key;
    }
    function suggest(i) {
      const q = normalized(i.value);
      const list = [];
      for (const f of fields) {
        if (!q || normalized(f).includes(q)) list.push(new Option(f,f));
        if (list.length === 48) break;
      }
      hints.replaceChildren(...list);
    }
    root.addEventListener('input',e=>{if(e.target.list === hints) suggest(e.target);});
    root.addEventListener('focusin',e=>{if(e.target.list === hints) suggest(e.target);});

    // At most three facet requests per change. Finding a value only reloads
    // that facet, and never narrows the track set or changes an edit target.
    const query = input('Search all tracks','Search all tracks');
    query.type = 'search';
    const chips = node('chips'), drawer = node('drawer'), grid = node('grid'), tabs = node('tabs');
    chips.setAttribute('role','group');
    named(chips,'Match all filters');
    const save = action('save-view','Save view',()=>viewForm(false));
    const saved = choices('Saved views',[],'');
    const forget = named(action('delete-view','×',()=>viewForm(true)),'Delete saved view');
    const viewsBar = node('views',saved,save,forget);
    const filter = action('filter','+ Filter',()=>ruleForm());
    const clear = action('clear','Clear filters',()=>{
      query.value = '';
      filters = [];
      for (const f of facets) f.find.value = '';
      refresh();
      query.focus();
    },'org-link');
    const coverage = action('coverage','Coverage',()=>showCoverage(workspace,coverage,dialog));
    const credits = action('credits','Review credits',reviewCredits);
    const tools = node('tools',node('search',query),filter,clear,coverage,credits);
    function reviewCredits() {
      if (!alive()) return;
      invalidate();
      const stamp = generation;
      const file = el('input');
      file.type = 'file';
      file.accept = '.json,.txt';
      file.hidden = true;
      const heading = el('h3','Review credits','org-edit-title');
      const notice = el('p','Choose a local MPXCREDITS1 file. Check the cited sources before accepting. MPX does not contact them.','org-help');
      notice.setAttribute('role','status');
      const body = node('credit');
      const choose = action('choose-credits','Choose proposals',()=>file.click());
      const leave = action('leave-credits','Back to filters',()=>{
        if (leave.disabled || !alive(stamp)) return;
        refresh();
        credits.focus();
      });
      const active = () => alive(stamp) && editor.contains(body) && !editor.hidden;
      let proposals = [], index = 0;
      const busy = value => { choose.disabled = leave.disabled = value; };
      const show = (...children) => {
        body.replaceChildren(...children);
        busy(false);
        if (dialog) dialog.scrollTop = 0;
      };
      function skip() {
        ++index;
        void preview();
      }
      function blocked(reason) {
        const next = action('skip-credit','Next',skip);
        show(text('p',reason,'org-help'),next);
        next.focus();
      }
      const request = async (review,edit) => {
        const response = checked(await call('organize',{field:review.role,review,...(edit ? {edit} : {})}));
        if (response.catalog_generation!==review.catalog_generation || response.total!==1 ||
            response.ids[0]!==review.id || response.versions[0]!==review.version ||
            (edit && response.changed_count!==1)) throw Error();
        return response;
      };
      async function preview() {
        if (!active()) return;
        if (index===proposals.length) {
          show(text('p','Review complete. No other credits were applied.'));
          leave.focus();
          return;
        }
        busy(true);
        body.replaceChildren(text('p','Checking this copy…'));
        const {review,evidence} = proposals[index];
        const {id,version,role,release,values,catalog_generation} = review;
        try {
          if (rows[0]?.catalog_generation!==catalog_generation) throw Error();
          const response = await request(review);
          if (!active()) return;
          if (response.credit!=='empty') return blocked('Held for review. This field already has a value or override, or this server cannot verify it.');
          const track = await call('detail',{track:id});
          if (!active()) return;
          if (track.id!==id || track.version!==version || track.release!==release || track.source_tags_only) throw Error();
          const title = text('h4',track.title);
          const context = text('p',[track.artist,track.album,track.edition,track.year,
            track.disc_no && 'Disc '+track.disc_no,track.track_no && 'Track '+track.track_no].filter(Boolean).join(' · '),'org-help');
          const identity = text('small','One MPX copy · '+id+' · version '+version.slice(0,12));
          const sources = evidence.map(([provider,scope,ref])=>text('p',[provider,scope,ref].join(' · '),'org-help'));
          const change = text('p',label(role)+' · Empty → '+values.join(' · '));
          const note = text('p','Only the MPX catalog changes. Files and other copies stay untouched. Undo is available until you move on.','org-help');
          const decline = action('decline-credit','Decline',skip);
          const apply = action('accept-credit','Add credit',e=>commit(e,apply,response,'set'),'org-primary');
          show(text('p',(index+1)+' of '+proposals.length,'org-help'),title,context,identity,change,...sources,note,node('inline',decline,apply));
          decline.focus();
          async function commit(event,control,snapshot,mode) {
            if (!event.isTrusted || control.disabled || !active() || !body.contains(control)) return;
            busy(true);
            body.replaceChildren(text('p','Updating this copy…'));
            try {
              const applied = await request(review,{field:role,mode,total:1,revision:snapshot.revision,
                ...(mode==='set' ? {values} : {})});
              if (applied.credit!==(mode==='set'?'present':'empty')) throw Error();
              const updated = await onUpdate?.();
              if (updated && updated===items() && source===key() && stamp===generation && !closed) {
                rows = updated;
                indexed = 0;
                mixedCatalog = false;
                tracks.clear();
              }
              if (!active()) return;
              const next = action('next-credit','Next',skip);
              const controls = node('inline',next);
              if (mode==='set') {
                const undo = action('undo-credit','Undo',e=>commit(e,undo,applied,'reset'));
                controls.prepend(undo);
              }
              show(title,context,change,text('p',mode==='set'?'Credit added in MPX.':'Credit removed. Original tags restored.'),controls);
              next.focus();
            } catch {
              if (active()) {
                show(text('p','Could not confirm this change. Reopen the collection to check this copy before retrying.'));
                leave.focus();
              }
            }
          }
        } catch {
          if (active()) blocked('Held for review. The recording, release or catalog could not be verified.');
        }
      }
      file.onchange = async () => {
        const input = file.files?.[0];
        file.value = '';
        if (!input || choose.disabled || !active()) return;
        busy(true);
        body.replaceChildren();
        try {
          if (!input.size || input.size>2*1024*1024) throw Error();
          const result = parseCredits(new TextDecoder('utf-8',{fatal:true}).decode(await input.arrayBuffer()));
          if (!active()) return;
          proposals = result.proposals;
          index = 0;
          notice.textContent = result.held+' held back for conflicting, duplicate or insufficient evidence. Confirm each remaining copy individually.';
          await preview();
        } catch {
          if (!active()) return;
          notice.textContent = 'Invalid proposal file. Choose a UTF-8 MPXCREDITS1 file up to 2 MiB.';
          show();
          choose.focus();
        }
      };
      workspace.hidden = true;
      editor.hidden = false;
      editor.replaceChildren(heading,node('inline',leave,choose,file),notice,body);
      choose.focus();
    }
    const results = el('section',null,'org-results');
    const total = el('h3','Finding tracks…','org-total');
    total.setAttribute('aria-live','polite');
    const range = el('span',null,'org-range');
    const back = named(action('prev','‹',()=>page(false),'org-arrow'),'Previous tracks');
    const next = named(action('next','›',()=>page(true),'org-arrow'),'Next tracks');
    const edit = action('edit','Edit matches',startEdit,'org-primary');
    const pager = node('pager',range,back,next);
    const list = el('ol',null,'org-list');
    const resetTrackFocus = navigate(list,'.org-track');
    results.setAttribute('aria-label','Matching tracks');
    results.append(node('summary',total,pager,edit),list);
    workspace.append(viewsBar,tools,chips,drawer,status,tabs,grid,results);
    drawer.hidden = true;
    query.oninput = () => refresh(240);
    enter(query,()=>refresh());
    function closeDrawer(focus) {
      drawer.hidden = true;
      drawer.replaceChildren();
      if (focus?.isConnected) focus.focus();
    }
    function showDrawer(nodes,first,focus) {
      message('');
      drawer.replaceChildren(...nodes,action('cancel','Cancel',()=>closeDrawer(focus),'org-link'));
      drawer.hidden = false;
      first.focus();
      first.select?.();
    }
    function renderChips() {
      chips.replaceChildren();
      clear.hidden = !filters.length && !query.value && !facets.some(f=>f.find.value);
      const selected = views.find(v=>v.name === saved.value);
      if (selected && (query.value.trim() !== selected.query ||
        facets.some((f,i)=>f.field !== selected.fields[i] || f.sort !== selected.sorts[i]) ||
        filters.length !== selected.filters.length || filters.some((r,i)=>!same(r,selected.filters[i])))) {
        saved.value = '';
        forget.hidden = true;
      }
      filters.forEach((r,i)=>{
        const chip = action('change-filter','',()=>ruleForm(i),'org-chip-value');
        chip.append(text('strong',label(r.field)),el('span',operators.get(r.op)),text('bdi',r.value));
        named(chip,'Edit filter '+describe(r));
        const remove = named(action('remove-filter','×',()=>{
          filters.splice(i,1);
          refresh();
          (chips.children[i]?.firstChild || chips.lastChild?.firstChild || filter).focus();
        }),'Remove filter '+describe(r));
        chips.append(node('chip',chip,remove));
      });
    }
    function updateRule(rule,index=-1) {
      if (!validField(rule.field) || (rule.op !== 'missing' && !validValue(rule.value))) {
        message('Enter a field and a value, or choose “is missing”.');
        return false;
      }
      if (index < 0 && filters.length >= MAX_RULES) {
        message('Remove a filter before adding another.');
        return false;
      }
      if (filters.some((r,i)=>i !== index && same(r,rule))) {
        message('That filter is already in use.');
        return false;
      }
      if (index < 0) filters.push(rule);
      else filters[index] = rule;
      refresh();
      return true;
    }
    function ruleForm(index=-1) {
      const rule = filters[index], field = fieldInput('Filter field',rule?.field);
      const op = choices('Match condition',operators,rule?.op || 'is');
      const value = input('Filter value','Value',1024);
      value.value = rule?.value || '';
      const group = caption('Value',value);
      op.onchange = () => {group.hidden = op.value === 'missing';};
      op.onchange();
      const apply = () => {
        const r = {field:fieldName(field.value),op:op.value,value:op.value==='missing'?'':value.value.trim()};
        if (updateRule(r,index)) filter.focus();
      };
      enter(value,apply);
      const nodes = [caption('Field',field),caption('Match',op),group,
        action('apply-filter',rule?'Update filter':'Add filter',apply,'org-primary')];
      if (rule) {
        for (const step of [-1,1]) {
          const move = action('move-filter',step<0?'Earlier':'Later',()=>{
            filters.splice(index,1);
            filters.splice(index+step,0,rule);
            refresh();
            chips.children[index+step].firstChild.focus();
          });
          move.disabled = !filters[index+step];
          nodes.push(move);
        }
      }
      showDrawer(nodes,field,filter);
    }

    function loadViews(selected='') {
      try {
        views = readViews(viewStorageName);
        saved.replaceChildren(new Option('Saved views',''),...views.map(v=>new Option(v.name,v.name)));
        saved.value = selected;
        saved.disabled = !views.length;
        forget.hidden = !saved.value;
      } catch {
        save.disabled = saved.disabled = true;
        forget.hidden = true;
        message('Saved views are unavailable in this browser.');
      }
    }
    function viewForm(deleting) {
      const name = input('View name','Name this live view',64);
      const selected = saved.value;
      const apply = () => {
        if (!alive()) return;
        const title = name.value.trim();
        try {
          const latest = readViews(viewStorageName);
          if (deleting) {
            const i = latest.findIndex(v=>v.name === selected);
            if (i < 0 || JSON.stringify(latest[i]) !== JSON.stringify(views.find(v=>v.name===selected))) {
              loadViews();
              closeDrawer(save);
              return message('That saved view changed. Select it again.');
            }
            latest.splice(i,1);
          } else {
            if (!title || !clean(title,64)) return message('Enter a view name.');
            if (latest.length >= MAX_VIEWS) return message('Delete a view to make space for another.');
            if (latest.some(v=>normalized(v.name) === normalized(title))) return message('Choose a different name.');
            const view = {name:title,query:query.value.trim(),filters:filters.map(copyRule),
              fields:facets.map(f=>f.field),sorts:facets.map(f=>f.sort)};
            if (!validView(view)) return message('Check your view settings.');
            latest.push(view);
            latest.sort((a,b)=>byName.compare(a.name,b.name));
          }
          const raw = JSON.stringify(latest);
          if (raw.length > 256*1024) return message('Delete a view to make space for another.');
          localStorage.setItem(viewStorageName,raw);
          loadViews(deleting?'':title);
          closeDrawer(save);
          message(deleting?'Saved view deleted.':'Live view saved on this device.');
        } catch {message('Could not save changes on this device.');}
      };
      if (deleting) {
        const confirm = action('confirm-delete','Delete view',apply,'org-primary');
        showDrawer([text('strong','Delete “'+selected+'”?'),confirm],confirm,forget);
      } else {
        enter(name,apply);
        showDrawer([caption('View name',name),action('store-view','Save',apply,'org-primary'),
          el('small','Saved filters stay up to date with your collection.')],name,save);
      }
    }
    saved.onchange = () => {
      const view = views.find(v=>v.name === saved.value);
      forget.hidden = !view;
      if (!view || !alive()) return;
      query.value = view.query;
      filters = view.filters.map(copyRule);
      facets.forEach((f,i)=>{
        f.field = view.fields[i];
        f.sort = view.sorts[i];
        f.find.value = '';
      });
      refresh();
    };

    function chooseField(f,value) {
      const name = fieldName(value);
      if (!validField(name)) return message('Choose a field name.');
      if (facets.some(other=>other!==f && normalized(other.field) === normalized(name))) {
        return message('That field is already visible. Choose another.');
      }
      f.field = name;
      f.find.value = '';
      refresh();
      f.picker.focus();
    }
    function fieldOptions(f) {
      const options = [...new Set([f.field,...fields.slice(0,64)])];
      f.picker.replaceChildren(...options.map(k=>new Option(label(k),k)),new Option('Other field…',''));
      f.picker.value = f.field;
      f.tab.textContent = label(f.field);
      f.find.placeholder = 'Find '+label(f.field).toLowerCase();
      named(f.find,'Find values in '+label(f.field));
      named(f.box,label(f.field)+' facet');
    }
    function activeFacet(f) {
      facets.forEach(other=>{
        other.box.dataset.active = String(f===other);
        other.tab.setAttribute('aria-pressed',String(f===other));
      });
    }
    function makeFacet(field,i) {
      const box = el('section',null,'org-facet');
      const picker = choices('Facet '+(i+1)+' field',[],'');
      const find = input('Find values','');
      find.type = 'search';
      const options = node('options');
      const f = {box,picker,find,options,field,sort:'name',values:[],shown:40};
      options.setAttribute('role','group');
      named(options,'Values, use up and down arrows to browse');
      f.resetFocus = navigate(options,'.org-option');
      const sort = action('sort','A–Z',()=>{
        f.sort = f.sort === 'name'?'count':'name';
        renderChips();
        renderOptions(f);
      },'org-sort');
      f.sortButton = sort;
      f.tab = action('facet',label(field),()=>activeFacet(f));
      tabs.append(f.tab);
      box.append(node('facet-head',el('small','0'+(i+1)),picker,sort),find,options);
      grid.append(box);
      picker.onchange = () => {
        const value = picker.value;
        picker.value = f.field;
        if (value) return chooseField(f,value);
        const name = fieldInput('Custom facet','');
        const apply = ()=>chooseField(f,name.value);
        enter(name,apply);
        showDrawer([caption('Browse any field',name),action('use-field','Use field',apply,'org-primary')],name,picker);
      };
      find.oninput = () => {
        if (!alive()) return;
        clearTimeout(f.timer);
        clear.hidden = false;
        f.pending?.abort();
        f.options.setAttribute('aria-busy','true');
        f.options.inert = true;
        const stamp = generation;
        f.timer = setTimeout(()=>{
          if (alive(stamp)) requestFacet(f,stamp);
        },200);
      };
      return f;
    }
    function renderOptions(f) {
      const alpha = f.sort === 'name';
      const focus = document.activeElement;
      const restore = f.options.contains(focus) ? focus.orgRule :
        focus===document.body || focus===null ? f.restore : null;
      f.restore = null;
      const position = f.options.scrollTop;
      f.sortButton.textContent = alpha?'A–Z':'Count';
      named(f.sortButton,'Sort '+label(f.field)+' by '+(alpha?'count':'name'));
      const rows = f.values.filter(v=>v.value.trim());
      rows.sort((a,b)=>(alpha?0:b.count-a.count) || byName.compare(a.value,b.value));
      const missing = f.values.find(v=>!v.value.trim());
      const fragment = document.createDocumentFragment();
      let focusTarget;
      function option(value,n,absent) {
        const rule = {field:f.field,op:absent?'missing':'is',value};
        const index = filters.findIndex(r=>same(r,rule));
        const b = action(absent?'missing':'value','',()=>{
          if (index >= 0) {
            filters.splice(index,1);
            refresh();
          } else updateRule(rule);
        },'org-option');
        b.orgRule = rule;
        b.setAttribute('aria-pressed',String(index >= 0));
        const title = absent?'Missing':value;
        b.title = title;
        b.append(text('span',title),el('small',n==null?'—':number(n)));
        if (restore && same(rule,restore)) focusTarget = b;
        fragment.append(b);
      }
      option('',missing?.count ?? (f.search?undefined:0),true);
      for (const row of rows.slice(0,f.shown)) option(row.value,row.count,false);
      if (rows.length>f.shown) fragment.append(action('more-values','Show more values',()=>{
        const index = f.shown+1;
        f.shown += 40;
        renderOptions(f);
        f.options.children[index]?.focus();
      },'org-link'));
      if (!rows.length) fragment.append(el('p',f.find.value?'No matching values.':'No values in this selection.','org-hint'));
      if (f.truncated) fragment.append(el('p','Use Find to narrow the values.','org-hint'));
      f.options.replaceChildren(fragment);
      f.resetFocus();
      f.options.scrollTop = position;
      if (restore) (focusTarget || f.find).focus({preventScroll:true});
    }
    function params(field,page,find='') {
      const req = {field,filters:filters.map(copyRule),limit:PAGE};
      if (query.value.trim()) req.query = query.value.trim();
      if (page?.after != null) req.after = page.after;
      if (find) req.find = find;
      return req;
    }
    async function requestFacet(f,stamp) {
      const pending = new AbortController();
      f.pending = pending;
      const find = f.find.value.trim();
      const valid = () => !pending.signal.aborted && alive(stamp) && f.pending === pending;
      try {
        const req = params(f.field,null,find);
        req.filters = req.filters.filter(r=>r.field !== f.field);
        const data = checked(await call('organize',req,pending.signal));
        if (!valid()) return;
        f.truncated = data.values.length >= 200;
        f.values = data.values.slice(0,200).filter(v=>v && clean(v.value,1024) && integer(v.count));
        if (f.search !== find) {
          f.options.scrollTop = 0;
          f.shown = 40;
        }
        f.search = find;
        f.options.inert = false;
        renderOptions(f);
        if (f === pageSource && !result) acceptPage(data,{offset:0},[]);
      } catch {
        if (!valid()) return;
        const retry = action('retry','Retry',()=>refresh());
        f.options.replaceChildren(el('p','Values unavailable.','org-hint'),retry);
        if (f === pageSource && !result) failed();
      } finally {
        if (valid()) {
          f.options.inert = false;
          f.options.removeAttribute('aria-busy');
          f.sortButton.disabled = false;
        }
      }
    }
    function loading() {
      results.setAttribute('aria-busy','true');
      back.disabled = next.disabled = edit.disabled = true;
      list.inert = true;
    }
    function failed() {
      results.removeAttribute('aria-busy');
      total.textContent = 'Matches unavailable';
      range.textContent = '';
      list.inert = false;
      list.replaceChildren(action('retry-results','Retry matches',()=>refresh()));
    }
    function refresh(delay=0,note='') {
      if (!alive()) return;
      invalidate();
      drawer.after(status);
      message(note);
      closeDrawer();
      // A pending page can refresh underneath an open local snapshot.
      if (!editor.hidden) workspace.hidden = false;
      editor.hidden = true;
      editor.replaceChildren();
      result = null;
      // A facet without rules of its own also yields the full result page.
      pageSource = facets.find(f=>!filters.some(r=>r.field===f.field));
      loading();
      total.textContent = 'Finding tracks…';
      range.textContent = '';
      renderChips();
      for (const f of facets) {
        if (f.picker.value !== f.field) fieldOptions(f);
        f.restore = f.options.contains(document.activeElement) ? document.activeElement.orgRule : null;
        f.options.setAttribute('aria-busy','true');
        f.options.inert = true;
        f.sortButton.disabled = true;
      }
      const stamp = generation;
      const load = () => {
        if (!alive(stamp)) return;
        for (const f of facets) requestFacet(f,stamp);
        if (!pageSource) {
          pendingPage = new AbortController();
          call('organize',params(facets[0].field),pendingPage.signal).then(data=>{
            if (alive(stamp)) acceptPage(checked(data),{offset:0},[]);
          }).catch(()=>{if (alive(stamp)) failed();});
        }
      };
      if (delay) timer = setTimeout(load,delay);
      else load();
    }
    function acceptPage(data,page,stack) {
      result = data;
      previous = stack;
      current = page;
      fields = [...new Set([...common,...data.fields.slice(0,2048).filter(validField)])];
      for (const f of facets) fieldOptions(f);
      results.removeAttribute('aria-busy');
      total.textContent = count(data.total);
      range.textContent = data.ids.length ? number(page.offset+1)+'–'+number(page.offset+data.ids.length) : '';
      back.disabled = !stack.length;
      next.disabled = data.next == null || !data.ids.length || data.next === page.after;
      edit.disabled = !data.total;
      list.inert = false;
      renderTracks();
    }
    function renderTracks() {
      // The library fills in incrementally. Index each loaded row once;
      // rendering and changing pages thereafter cost at most PAGE lookups.
      while (indexed < rows.length) {
        const t = rows[indexed++];
        if (t && !t.sourceId) {
          if (t.catalog_generation!==rows[0]?.catalog_generation) mixedCatalog=true;
          tracks.set(t.id,t);
        }
      }
      // All pages share a single snapshot. A replacement on a hidden page
      // invalidates the whole selection, even when page one is identical.
      if (mixedCatalog || (result.total && rows[0]?.catalog_generation!==result.catalog_generation) ||
          result.ids.some((id,i)=>tracks.has(id) && tracks.get(id).version!==result.versions[i])) {
        dispose();
        root.replaceChildren(el('p','A recording changed. Refresh the collection before editing.','org-empty'));
        return;
      }
      const nodes = document.createDocumentFragment();
      let missing = false;
      result.ids.forEach((id,index)=>{
        const t = tracks.get(id), li = el('li');
        const jump = action('jump','',()=>{
          if (!alive() || !t || t.id !== id || t.sourceId) return;
          onClose();
          dialog?.close();
          select(t);
          document.getElementById('featured')?.scrollIntoView({block:'start'});
        },'org-track');
        const copy = node('track-name',text('strong',t?.title || (t?'Untitled':'Track not loaded')),
          text('small',t?.artist || ''));
        const album = node('track-album',text('span',t?.album || ''),
          text('small',[t?.edition,t?.year].filter(Boolean).join(' · ')));
        const duration = t?.audio?.duration;
        const stamp = Number.isFinite(duration) && duration>0 ?
          Math.floor(duration/60)+':'+String(Math.floor(duration%60)).padStart(2,'0') : '';
        jump.append(el('small',number(current.offset+index+1),'org-index'),copy,album,el('time',stamp));
        jump.disabled = !t;
        missing ||= !t;
        li.append(jump);
        nodes.append(li);
      });
      if (!result.ids.length) nodes.append(el('li',result.total?'No tracks on this page.':'No matches. Try removing a filter.','org-empty'));
      if (missing) {
        const retry = el('li',null,'org-hint');
        retry.append('Some matches haven’t loaded. ',action('check','Check again',renderTracks,'org-link'));
        nodes.prepend(retry);
      }
      list.replaceChildren(nodes);
      resetTrackFocus();
      list.scrollTop = 0;
    }
    async function page(forward) {
      if (!alive() || !result || results.hasAttribute('aria-busy')) return;
      const stamp = generation, snapshot = result;
      const target = forward?{after:result.next,offset:current.offset+result.ids.length}:previous.at(-1);
      if (!target || (forward && target.after == null)) return;
      loading();
      try {
        pendingPage = new AbortController();
        const data = checked(await call('organize',params(facets[0].field,target),pendingPage.signal));
        if (!alive(stamp)) return;
        if (data.revision !== snapshot.revision || data.total !== snapshot.total) return changed();
        acceptPage(data,target,forward?[...previous,current]:previous.slice(0,-1));
        (forward && !next.disabled ? next : !back.disabled ? back : next).focus();
      } catch {
        if (alive(stamp)) {
          acceptPage(snapshot,current,previous);
          message('Could not load that page. Try again.');
        }
      }
    }
    function changed() {
      refresh(0,'The matches changed. Review the refreshed list before editing.');
    }

    function startEdit() {
      if (!alive() || !result?.total || edit.disabled) return;
      invalidate();
      const target = {total:result.total,revision:result.revision};
      // Page cursors and facet search are navigation aids, never edit scope.
      const request = params(facets[0].field);
      workspace.hidden = true;
      editor.hidden = false;
      editor.after(status);
      message('');
      const field = fieldInput('Edit field');
      const mode = choices('Edit mode',[...modes].map(([id,[title]])=>[id,title]),'add');
      const help = el('p',null,'org-help');
      const value = input('New value','Enter a value',512);
      const values = [];
      const tokens = node('chips');
      const submit = action('preview','Preview changes',preview,'org-primary');
      const cancel = action('cancel-edit','Cancel',()=>{
        refresh();
        query.focus();
      });
      const add = action('add-value','Add value',()=>addValues([value.value]));
      const sort = action('sort-values','Sort A–Z',()=>{
        values.sort(byName.compare);
        drawValues();
      },'org-link');
      const valueBox = node('value-box',node('inline',value,add,sort),tokens);
      const title = el('h3',null,'org-edit-title');
      const note = el('p','Changes affect your MPX library only. Original files stay unchanged.','org-help');
      const scopeBox = node('scope',el('strong','MPX only'),note);
      const rules = node('criteria');
      if (request.query) rules.append(text('span','Search “'+request.query+'”'));
      for (const rule of request.filters) rules.append(text('span',describe(rule)));
      if (!rules.childElementCount) rules.append(el('span','Entire collection'));
      const card = node('edit-card',node('inline',caption('Field',field),caption('Action',mode)),help,valueBox);
      const actions = node('inline',cancel,submit);
      function drawValues() {
        sort.hidden = values.length < 2;
        tokens.replaceChildren();
        values.forEach((v,i)=>{
          const change = action('change-value',v,()=>{
            if (value.value.trim()) return message('Add the current value before editing another.');
            value.value = v;
            values.splice(i,1);
            drawValues();
            value.focus();
            value.select();
          },'org-chip-value');
          named(change,'Edit value '+v);
          const remove = named(action('discard-value','×',()=>{
            values.splice(i,1);
            drawValues();
            value.focus();
          }),'Remove value '+v);
          tokens.append(node('chip',change,remove));
        });
      }
      function addValues(lines) {
        const incoming = lines.map(v=>v.trim()).filter(Boolean);
        if (!incoming.length || !incoming.every(v=>v.length<=512 && validValue(v))) {
          message('Add a non-empty value up to 512 characters.');
          return false;
        }
        if (values.length+incoming.length > MAX_VALUES) {
          message('Use at most '+MAX_VALUES+' values at once.');
          return false;
        }
        if (!distinct([...values,...incoming])) {
          message('Each value only needs to appear once.');
          return false;
        }
        values.push(...incoming);
        value.value = '';
        drawValues();
        message('');
        value.focus();
        return true;
      }
      enter(value,()=>addValues([value.value]));
      value.onpaste = e => {
        const pasted = e.clipboardData?.getData('text/plain');
        if (!value.value && pasted && /[\r\n]/.test(pasted)) {
          e.preventDefault();
          if (pasted.length > MAX_VALUES*514) return message('Paste fewer values.');
          addValues(pasted.split(/[\r\n]+/));
        }
      };
      mode.onchange = () => {
        valueBox.hidden = mode.value === 'reset';
        help.textContent = modes.get(mode.value)[1]+(valueBox.hidden?'':' Press Enter after each value or paste one per line.');
        message('');
      };
      function compose() {
        title.textContent = 'Edit '+count(target.total);
        actions.prepend(cancel);
        editor.replaceChildren(scopeBox,title,rules,card,actions);
        submit.disabled = false;
        card.inert = false;
        drawValues();
        mode.onchange();
        field.focus();
      }
      async function preview() {
        if (!alive() || submit.disabled || !editor.contains(submit)) return;
        const name = fieldName(field.value);
        if (!validField(name)) {
          field.focus();
          return message('Choose a metadata field to edit.');
        }
        if (technical.has(name)) {
          field.focus();
          return message('Technical fields are read-only. Choose a metadata field.');
        }
        const reset = mode.value === 'reset';
        if (!reset && value.value.trim() && !addValues([value.value])) return;
        if (!reset && !values.length) {
          value.focus();
          return message('Add at least one value.');
        }
        const change = {field:name,mode:mode.value,values:reset?[]:values.slice()};
        const stamp = generation;
        submit.disabled = true;
        card.inert = true;
        message('Checking every match…');
        try {
          const snapshot = checked(await call('organize',request));
          if (!alive(stamp)) return;
          if (snapshot.revision !== target.revision || snapshot.total !== target.total) return changed();
          const edit = {...change,revision:snapshot.revision,total:snapshot.total};
          const payload = {...request,edit};
          if (bytes(JSON.stringify(payload))>65000) {
            compose();
            return message('Use fewer values or filters for this edit.');
          }
          review(payload);
        } catch {
          if (!alive(stamp)) return;
          submit.disabled = false;
          card.inert = false;
          message('Preview unavailable. No changes were sent.');
        }
      }
      function review(payload) {
        const {field,mode,values,total} = payload.edit;
        const stamp = generation;
        title.textContent = 'Review '+count(total);
        const summary = node('edit-card',text('h4',modes.get(mode)[0]+' · '+label(field)),
          el('p',modes.get(mode)[1],'org-help'));
        if (values.length) {
          const list = el('ul',null,'org-review-values');
          for (const v of values) list.append(text('li',v));
          summary.append(list);
        }
        const note = el('p',total === 1 ? 'This applies to one matching track in MPX.' :
          'This applies to all '+count(total)+' across every page in MPX.','org-help');
        const revise = action('revise','Back',compose);
        const apply = action('confirm','Apply to '+count(total),async event=>{
          if (!event.isTrusted || apply.disabled || !editor.contains(apply) || !alive(stamp)) return;
          apply.disabled = revise.disabled = cancel.disabled = true;
          message('Updating MPX…');
          try {
            const applied = checked(await call('organize',payload));
            if (!integer(applied.changed_count) || applied.changed_count>total) throw Error();
            if (applied.changed_count && onUpdate) {
              const updated = await onUpdate();
              if (updated && updated === items() && source === key() && stamp === generation && !closed) {
                rows = updated;
                indexed = 0;
                mixedCatalog = false;
                tracks.clear();
              }
            }
            if (!alive(stamp)) return;
            refresh(0,(applied.changed_count?'Updated '+count(applied.changed_count)+' in MPX.':'No changes needed.')+
              ' Original files are unchanged.');
            query.focus();
          } catch (error) {
            if (!alive(stamp)) return;
            if (error?.code === 'changed') return changed();
            refresh(0,error?.code === 'invalid' || error?.code === 'range' ?
              'MPX could not apply this edit. Check the field and values.' :
              'Could not confirm the update. Review the matches before trying again.');
          }
        },'org-primary');
        editor.replaceChildren(scopeBox,title,rules,summary,note,node('inline',cancel,revise,apply));
        message('');
        revise.focus();
      }
      compose();
    }
    for (const name of ['genre','artist','album']) facets.push(makeFacet(name,facets.length));
    activeFacet(facets[0]);
    tabs.setAttribute('role','group');
    tabs.setAttribute('aria-label','Visible facet');
    refresh();
    loadViews();
    query.focus({preventScroll:true});
  };
}
