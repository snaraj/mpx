// Only the current file has a ticket. File names stay here, including when
// suggesting tags. Only an explicit confirmation sends the reviewed changes.
const fields = [
  ['title','Title'], ['artist','Artist'], ['album','Album'], ['albumartist','Album artist'],
  ['genre','Genre'], ['composer','Composer'], ['date','Date'],
  ['tracknumber','Track number'], ['discnumber','Disc number']
];
const chunkSize = 42 * 1024;
const supported = /^\.(flac|mp3|m4a|alac|aac|wav|wave|ogg|oga|opus|aif|aiff|ape|wv|wma)$/;

function element(tag, text, cls) {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  if (cls) node.className = cls;
  return node;
}
function action(text, fn, cls) {
  const b = element('button',text,cls);
  b.type = 'button';
  b.onclick = fn;
  return b;
}
function encode(bytes) {
  // Keep function argument counts small on the embedded browser.
  let raw = '';
  for (let i=0; i<bytes.length; i+=8192) raw += String.fromCharCode(...bytes.subarray(i,i+8192));
  return btoa(raw);
}
function suggestions(item) {
  const {draft,original,file} = item;
  const stem = file.name.slice(0,file.name.lastIndexOf('.')).trim();
  const prefix = /^(?:track\s*)?(\d{1,3})[ ._-]+/i.exec(stem);
  const parts = stem.slice(prefix?.[0].length || 0).split(/\s+[-–—]\s+/);
  const artist = parts.length > 1 ? parts.shift() : '';
  const result = [];
  function offer(key,value,from) {
    if (value && value.trim() && !draft[key]?.trim() && !original[key])
      result.push({key,value:value.trim(),from,label:fields.find(([name])=>name===key)[1]});
  }
  offer('title',parts.join(' - ').replaceAll('_',' '),'File name');
  offer('artist',artist || draft.albumartist,artist ? 'File name' : 'Album artist');
  offer('albumartist',draft.artist,'Artist');
  if (prefix && Number(prefix[1])) offer('tracknumber',String(Number(prefix[1])),'File name');
  return result;
}

export function installIntake({button,call,hosted,refresh}) {
  const dialog = element('dialog',null,'mpx-intake');
  dialog.id = 'mpx-intake';
  dialog.setAttribute('aria-labelledby','intake-title');
  button.setAttribute('aria-label','Add music');
  button.setAttribute('aria-haspopup','dialog');
  button.setAttribute('aria-controls',dialog.id);
  button.title = 'Add music';
  document.body.append(dialog);
  const destination = hosted ? 'Hosted library' : 'Local library';
  let current, files, index, imported;
  const active = item => current === item && dialog.open;
  const notice = element('p',null,'mi-notice');
  notice.setAttribute('role','alert');
  const status = element('p',null,'mi-status');
  status.setAttribute('role','status');
  const content = element('div',null,'mi-content');
  const actions = element('div',null,'mi-actions');
  const close = action('×',dismiss,'mi-close');
  close.setAttribute('aria-label','Close');
  const heading = element('h2','Add music');
  heading.id = 'intake-title';
  heading.tabIndex = -1;
  const step = element('span');
  const top = element('div',null,'mi-top');
  const eyebrow = element('div',null,'mi-eyebrow');
  eyebrow.append(element('span',destination),step);
  top.append(eyebrow,heading,close);
  const body = element('div',null,'mi-body');
  body.append(notice,status,content);
  dialog.append(top,body,actions);

  async function cancel(ticket) {
    if (!ticket) return;
    try { await call({action:'cancel',ticket}); }
    catch { return 'Could not confirm cancellation. Check your library before retrying.'; }
  }
  function clear() {
    const item = current;
    current = null;
    files = [];
    dialog.classList.remove('mi-over');
    if (item && !item.committing) void cancel(item.ticket);
    content.replaceChildren();
    actions.replaceChildren();
  }
  function dismiss() {
    if (!dialog.open || current?.committing) return;
    clear();
    dialog.close();
    // A pointer click on the opener does not always give it focus in WebKit.
    button.focus({preventScroll:true});
  }
  dialog.oncancel = e=>{e.preventDefault();dismiss();};
  dialog.onclose = ()=>{if (!dialog.open) clear();};
  window.addEventListener('pagehide',dismiss);

  function screen(title, message='') {
    close.disabled = !!current?.committing;
    heading.textContent = title;
    step.textContent = files.length && index < files.length ? 'File '+(index+1)+' of '+files.length : '';
    notice.textContent = '';
    status.textContent = message;
    content.replaceChildren();
    actions.replaceChildren();
    body.scrollTop = 0;
    if (dialog.open) heading.focus({preventScroll:true});
  }
  function error(text) {
    notice.textContent = text;
    body.scrollTop = 0;
  }
  function fileLine(item) {
    const line = element('div',null,'mi-file');
    const size = item.file.size;
    line.append(element('bdi',item.file.name),element('small',
      size<1048576 ? Math.ceil(size/1024)+' KB' : (size/1048576).toFixed(1)+' MB'));
    return line;
  }
  function fresh(draft={}) {
    current = {draft,original:{},file:files[index]};
    if (current.file) void stage(current);
    else edit(current);
  }
  button.onclick = ()=>{
    if (dialog.open) return;
    files = [];
    index = imported = 0;
    fresh();
    dialog.showModal();
    heading.focus();
  };

  function attach(batch) {
    if (!current?.draft || current.file || !batch?.length) return;
    files = Array.from(batch);
    fresh(current.draft);
  }
  dialog.ondragover = e=>{
    e.preventDefault();
    const available = !!current?.draft && !current.file;
    e.dataTransfer.dropEffect = available ? 'copy' : 'none';
    dialog.classList.toggle('mi-over',available);
  };
  dialog.ondragleave = e=>{
    if (!dialog.contains(e.relatedTarget)) dialog.classList.remove('mi-over');
  };
  dialog.ondrop = e=>{
    e.preventDefault();
    dialog.classList.remove('mi-over');
    attach(e.dataTransfer.files);
  };
  function picker(item) {
    const area = element('div',null,'mi-drop');
    const input = element('input');
    input.type = 'file';
    input.accept = 'audio/*';
    input.multiple = true;
    input.hidden = true;
    input.onchange = ()=>{if (active(item)) attach(input.files);};
    const copy = element('div');
    copy.append(element('strong','Drop audio files here'),
      element('p','Choose one or more. Review each file before importing.'));
    const art = element('span',null,'mi-sleeve');
    art.setAttribute('aria-hidden','true');
    area.append(art,copy,input,action('Choose audio files',()=>input.click(),'mi-choose'));
    return area;
  }

  function next() {
    files[index] = null;
    if (++index < files.length) return fresh();
    current = {};
    screen(imported ? 'Import complete' : 'No files imported');
    content.append(element('p',imported===1 ? '1 recording imported.' : imported+' recordings imported.'));
    actions.append(action('Done',dismiss,'mi-primary'));
  }
  async function skip(item) {
    if (!active(item)) return;
    const ticket = item.ticket;
    item.ticket = null;
    screen('Removing file…');
    const warning = await cancel(ticket);
    if (!active(item)) return;
    if (files.length>1) next();
    else {
      files = [];
      fresh(item.before);
    }
    if (warning) error(warning);
  }
  function removeButton(item) {
    return action(files.length>1?'Skip file':'Remove file',()=>skip(item),'mi-link');
  }
  async function stage(item) {
    const {file} = item;
    item.before = {...item.draft};
    const suffix = file.name.slice(file.name.lastIndexOf('.')).toLowerCase();
    screen('Add music','Preparing file…');
    const progress = element('progress');
    progress.setAttribute('aria-label','File transfer');
    progress.max = file.size || 1;
    progress.value = 0;
    content.append(fileLine(item),progress);
    actions.append(action('Cancel',dismiss));
    try {
      if (!supported.test(suffix)) throw Error('Choose a supported audio file with its original extension.');
      if (!Number.isSafeInteger(file.size) || file.size<=0) throw Error('This file is empty or unreadable.');
      if (file.size>1073741824) throw Error('Choose a recording up to 1 GiB.');
      const {ticket} = await call({action:'begin',suffix,size:file.size});
      if (!ticket || typeof ticket!=='string') throw Error('Could not start the import.');
      if (!active(item)) return void cancel(ticket);
      item.ticket = ticket;
      for (let offset=0; offset<file.size; offset+=chunkSize) {
        const end = Math.min(offset+chunkSize,file.size);
        const bytes = new Uint8Array(await file.slice(offset,end).arrayBuffer());
        if (!active(item)) return;
        if (bytes.length!==end-offset) throw Error('The file changed. Choose it again.');
        const data = encode(bytes);
        await call({action:'chunk',ticket,offset,data});
        if (!active(item)) return;
        progress.value = end;
      }
      status.textContent = 'Reading recording details…';
      const result = await call({action:'inspect',ticket});
      if (!active(item)) return;
      if (typeof result?.editable!=='boolean' || !result.fields || typeof result.fields!=='object' ||
          Array.isArray(result.fields)) throw Error('Could not read recording details.');
      item.editable = result.editable;
      for (const [key] of fields) {
        const value = result.fields[key] ?? '';
        if (typeof value!=='string') throw Error('Could not read recording details.');
        item.original[key] = value.trim();
        if (!item.editable || !item.draft[key]?.trim()) item.draft[key] = item.original[key];
      }
      edit(item);
    } catch (err) {
      if (!active(item)) return;
      const ticket = item.ticket;
      item.ticket = null;
      screen('Could not add file');
      error(err?.message || 'Check this file and try again.');
      content.append(fileLine(item));
      actions.append(action('Cancel',dismiss),removeButton(item));
      const warning = await cancel(ticket);
      if (warning && active(item)) error(warning);
    }
  }

  function summary(item,changes={}) {
    const rows = element('dl',null,'mi-summary');
    for (const [key,label] of fields) {
      const value = item.original[key];
      if (!value && !changes[key]) continue;
      const cell = element('dd');
      if (changes[key]) {
        if (value) cell.append(element('del',value),' ');
        cell.append(element('strong',changes[key]),element('small',value?'Changed':'Added'));
      } else cell.textContent = value;
      rows.append(element('dt',label),cell);
    }
    return rows.childElementCount ? rows : element('p','No recording details found.');
  }
  function edit(item, message='') {
    screen('Add music',message);
    const {file,editable,draft,original} = item;
    content.append(file ? fileLine(item) : picker(item));
    const tools = element('div',null,'mi-tools');
    tools.append(element('h3',editable===false?'File preview':'Recording details'));
    if (editable) tools.append(action('Suggest missing fields',()=>suggest(item),'mi-link'));
    content.append(tools);
    const review = action('Review import',()=>{
      if (!active(item) || !item.ticket) return;
      const changes = {};
      if (editable) {
        for (const [key,label] of fields) {
          const value = draft[key]?.trim();
          if (!value && original[key]) {
            error(label+' cannot be cleared. Enter a value or restore the original.');
            const input = grid.querySelector('[name="'+key+'"]');
            input.setAttribute('aria-invalid','true');
            input.focus();
            return;
          }
          if (value && value!==original[key]) changes[key] = value;
        }
      }
      reviewImport(item,changes);
    },'mi-primary');
    review.disabled = !item.ticket;
    const grid = element('div',null,'mi-fields');
    if (editable===false) {
      const help = Object.values(item.before).some(value=>value.trim()) ?
        'This format is read-only. Your draft will not be applied. Review the original details below.' :
        'This format is read-only. The file will be imported unchanged.';
      content.append(element('p',help,'mi-note'),summary(item));
    } else {
      if (!file) content.append(element('p','You can start a draft before choosing a file.','mi-note'));
      for (const [key,label] of fields) {
        const wrap = element('label',label);
        const input = element('input');
        input.type = 'text';
        input.name = key;
        input.autocomplete = 'off';
        input.value = draft[key] || '';
        if (original[key]) input.placeholder = original[key];
        input.oninput = ()=>{
          draft[key] = input.value;
          input.removeAttribute('aria-invalid');
          notice.textContent = '';
        };
        wrap.append(input);
        grid.append(wrap);
      }
      content.append(grid);
      if (editable) content.append(action('Restore original details',()=>{
        item.draft = {...original};
        edit(item,'Original details restored.');
      },'mi-link'));
    }
    actions.append(action('Cancel',dismiss));
    if (file) actions.append(removeButton(item));
    actions.append(review);
  }
  function suggest(item) {
    const options = suggestions(item);
    if (!options.length) {
      status.textContent = 'No suggestions for the missing fields.';
      body.scrollTop = 0;
      return;
    }
    screen('Suggested details','Select the suggestions to add to your draft.');
    const choices = options.map(option=>{
      const row = element('label',null,'mi-option');
      const box = element('input');
      box.type = 'checkbox';
      box.checked = true;
      const values = element('span');
      values.append(element('small',option.label),element('strong',option.value));
      row.append(box,values,element('small',option.from));
      content.append(row);
      return {...option,box};
    });
    actions.append(action('Back',()=>edit(item)),action('Apply suggestions',()=>{
      for (const {box,key,value} of choices) {
        if (box.checked && !item.draft[key]?.trim() && !item.original[key]) item.draft[key] = value;
      }
      edit(item,'Suggestions reviewed. Check the details before importing.');
    },'mi-primary'));
  }
  function reviewImport(item,changes) {
    screen('Review import',Object.keys(changes).length ?
      'Check the changes below. The original file stays untouched.' :
      'The recording will be imported with its original details.');
    content.append(fileLine(item),summary(item,changes));
    actions.append(action('Back to details',()=>edit(item)),
      action('Confirm import',async event=>{
        // A second click from Review, or a discarded review screen, cannot submit.
        if (event.detail>1 || !event.currentTarget.isConnected || !active(item) || item.committing || !item.ticket) return;
        item.committing = true;
        screen('Importing…','Waiting for the library to confirm.');
        content.append(fileLine(item));
        try {
          await call({action:'commit',ticket:item.ticket,changes,confirmed:true});
        } catch (err) {
          if (!active(item)) return;
          item.committing = false;
          const ticket = item.ticket;
          item.ticket = null;
          screen('Import unconfirmed');
          error(err?.message || 'The library did not confirm this import.');
          content.append(fileLine(item),element('p','Check your library before retrying. This file will not be sent again automatically.'));
          actions.append(action('Close',dismiss),removeButton(item));
          await cancel(ticket);
          return;
        }
        item.ticket = null;
        imported++;
        let warning;
        try { await refresh(); }
        catch { warning = 'Music imported. Reopen the collection to see it.'; }
        if (!active(item)) return;
        item.committing = false;
        next();
        if (warning) error(warning);
      },'mi-primary'));
  }
  return dialog;
}
