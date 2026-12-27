// Legacy and explicitly private playlists stay on this device. Shared lists live in the active library.
import {savedPlaylist,savedPlaylists,openPlaylistCopy,deletePlaylistCopy} from './local.js';
const LIMIT=500;
const validId=id=>typeof id==='string' && /^[a-zA-Z0-9-]{1,64}$/.test(id);
const source=t=>t && !t.sourceId && validId(t.id);
const count=n=>n===1?'1 track':n+' tracks';
const validList=list=>list && validId(list.id) && Number.isSafeInteger(list.rev) && list.rev>=0 &&
  typeof list.name==='string' && list.name.trim() && list.name.length<=80 &&
  Array.isArray(list.tracks) && list.tracks.length<=LIMIT && list.tracks.every(validId);

async function storage(mode,work) {
  const db=await new Promise((resolve,reject)=>{
    const open=indexedDB.open('mpx-playlists',1);
    open.onupgradeneeded=()=>{
      const store=open.result.createObjectStore('playlists',{keyPath:'id'});
      store.createIndex('name','name',{unique:true});
    };
    open.onsuccess=()=>resolve(open.result);
    open.onerror=()=>reject(open.error);
  });
  try {
    return await new Promise((resolve,reject)=>{
      const tx=db.transaction('playlists',mode);
      let value;
      tx.oncomplete=()=>resolve(value);
      tx.onabort=()=>reject(tx.error);
      work(tx.objectStore('playlists'),result=>{value=result;});
    });
  } finally { db.close(); }
}

async function readLists(){
  const data=await storage('readonly',(store,done)=>{
    const req=store.getAll();
    req.onsuccess=()=>done(req.result);
  });
  if(!data.every(validList))throw Error('Invalid playlist data');
  return data.sort((a,b)=>a.name.localeCompare(b.name,undefined,{numeric:true}));
}

// Check the visible revision under the same writer lock as put/delete.
// A play request only checks freshness and never modifies the stored list.
function localCommit(before,after){
  return storage(after===undefined?'readonly':'readwrite',(store,done)=>{
    if(!before){
      store.add(after);
      done(true);
      return;
    }
    const req=store.get(before.id);
    req.onsuccess=()=>{
      if(!validList(req.result)||req.result.rev!==before.rev)return done(false);
      if(after===null)store.delete(before.id);
      else if(after)store.put(after);
      done(true);
    };
  });
}

export function lists({saveList,showCopy,deletedCopy,call,panel,button,el,notify,command,track,remote,getState,getItems,lyrics,artist}){
  // A connection failure must never turn a library change into a device edit.
  async function commit(before,after){
    const item=before||after;
    if(!item.shared)return localCommit(before,after);
    const args={id:item.id,expected:before?.rev??null,
      action:after===undefined?'check':after===null?'delete':'put'};
    if(after){
      const {id,name,rev,tracks}=after;
      args.list={id,name,rev,tracks};
    }
    try{
      const response=await call('playlists',args);
      return response?.[after===undefined?'current':'saved']===true;
    }catch(error){
      if(error?.code==='changed')return false;
      // Some hosted Mac transports collapse a duplicate into a 503. Confirm
      // against a fresh snapshot only if the original revision still holds.
      // An ambiguous write must never be retried or treated as a local save.
      let duplicate=error?.code==='duplicate';
      if(!error?.code&&location.protocol==='mpx:'&&after&&after.name!==before?.name){
        const snapshot=await call('playlists',{action:'list'}).catch(()=>null);
        const rows=snapshot?.lists;
        if(Array.isArray(rows)&&rows.every(validList)){
          const current=rows.find(row=>row.id===item.id);
          duplicate=(before?current?.rev===before.rev:!current)&&
            rows.some(row=>row.id!==item.id&&row.name===after.name);
        }
      }
      if(duplicate)throw new DOMException('Duplicate name','ConstraintError');
      throw error;
    }
  }
  async function publish(list,p){
    const shared={...list,shared:true,id:crypto.randomUUID(),rev:0};
    if(!await commit(list,undefined))return catalog(null,'Device playlist changed. Try again.');
    if(!p.live())return;
    if(!await commit(null,shared))return catalog(null,'Library changed. Check the latest playlists.');
    if(p.live())return detail(shared,'Copied to this library. The device version is independent.');
  }
  let onRoomChange;
  function page(title,view){
    onRoomChange=null;
    const body=panel(title),dialog=body.closest('dialog');
    const root=el('div',null,'mpx-lists'),status=el('p',null,'ml-status');
    root.dataset.view=view;
    status.setAttribute('role','status');
    body.append(root);
    root.append(status);
    if(dialog)dialog.scrollTop=0;
    const live=()=>root.isConnected&&(!dialog||dialog.open);
    const message=text=>{if(live())status.textContent=text;};
    const finish=text=>{
      if(!live())return;
      dialog?.close();
      notify(text);
    };
    // Ignore late work from a closed or replaced panel, including failed requests.
    async function run(work){
      if(!live()||root.hasAttribute('aria-busy'))return;
      root.setAttribute('aria-busy','true');
      try{await work();}
      catch(error){
        message(error?.name==='ConstraintError'?'That name is already in use. Choose another.':
          error?.name==='QuotaExceededError'?'Device storage is full. Free some space and retry.':
          'Check the library connection and track availability. Reopen Playlists to check the last change.');
      }finally{root.removeAttribute('aria-busy');}
    }
    function action(key,text,work,style=''){
      const b=button(text,work?()=>run(work):null);
      b.type=work?'button':'submit';
      b.className='ml-button '+style;
      b.dataset.action=key;
      return b;
    }
    return {root,live,message,finish,run,action};
  }

  function bar(...nodes){
    const group=el('div',null,'ml-bar');
    group.append(...nodes);
    return group;
  }

  function caption(item){
    const text=el('div',null,'ml-caption');
    text.append(el('strong',item.title||'Untitled'),
      el('small',[item.artist,item.album,item.edition].filter(Boolean).join(' · ')));
    return text;
  }

  function summary(t){
    const box=el('div',null,'ml-summary');
    box.append(caption(t));
    return box;
  }

  // Offline navigation never consults the source list, room or track API.
  function offlineCatalog(note=''){
    const p=page('Offline playlists','offline-playlists');
    p.message(note);
    return p.run(async()=>{
      const data=await savedPlaylists();
      if(!p.live())return;
      if(!data.length){
        p.root.append(el('p','Open a playlist in Collection and choose Save playlist offline.','ml-empty'));
        return;
      }
      const choices=el('div',null,'ml-choices');
      for(const list of data.sort((a,b)=>a.name.localeCompare(b.name))){
        const b=p.action('open','',()=>offlineDetail(list),'ml-choice');
        b.dataset.playlist=list.id;
        b.append(el('strong',list.name),el('small',count(list.tracks.length)),el('span','›','ml-mark'));
        choices.append(b);
      }
      p.root.append(choices);
    });
  }
  function copyRows(copies,start=0){
    const tracks=el('ol',null,'ml-rows');
    copies.forEach((item,i)=>{
      const row=el('li',null,'ml-row');
      row.dataset.index=String(start+i);
      row.append(el('span',String(start+i+1).padStart(2,'0'),'ml-number'),
        item?caption(item):el('strong','Missing recording','ml-missing'));
      tracks.append(row);
    });
    return tracks;
  }
  function copyQueue({list,rows,index}){
    const p=page('Up next','offline-playlist');
    const rest=rows.slice(index+1);
    p.root.append(el('strong',list.name),el('small',count(rest.length)+' · Offline','ml-label'),
      rest.length?copyRows(rest,index+1):el('p','Last track in this playlist.','ml-empty'));
  }
  async function offlineDetail(list){
    const p=page(list.name,'offline-playlist');
    const back=p.action('back','‹ Offline playlists',()=>offlineCatalog(),'ml-link');
    const remove=p.action('delete','Remove offline playlist',()=>{
      const ask=page('Remove offline playlist?','delete');
      ask.root.append(el('p','Remove “'+list.name+'” from this device? Saved recordings and the original playlist will stay intact.'),
        bar(ask.action('cancel','Cancel',()=>offlineDetail(list)),
          ask.action('confirm-delete','Remove playlist',async()=>{
            try{await deletePlaylistCopy(list);}
            catch{return ask.message('Could not remove this copy. Reopen Offline playlists and try again.');}
            deletedCopy(list);
            if(ask.live())return offlineCatalog('Offline playlist removed.');
          },'ml-danger')));
    },'ml-danger');
    p.root.append(bar(back,remove));
    const copies=await openPlaylistCopy(list).catch(()=>null);
    if(!p.live())return;
    if(!copies)return p.message('Cannot open this copy. Reopen Offline playlists to check for changes.');
    const missing=copies.some(t=>!t);
    const choose=play=>async()=>{
      if(await showCopy(list,play,p.live))p.root.closest('dialog')?.close();
      else p.message('Playlist or recordings changed. Reopen Offline playlists.');
    };
    const play=p.action('play','Play playlist',choose(true),'ml-primary');
    const show=p.action('show','Show tracks',choose(false));
    play.disabled=show.disabled=missing;
    if(missing)p.message('Missing recordings. Save the original playlist again to update this copy.');
    p.root.append(bar(play,show,el('span',count(copies.length),'ml-label')));
    p.root.append(copyRows(copies),el('p','To replace this copy, open the original playlist in Collection and choose Update offline playlist.','ml-hint'));
  }

  function catalog(t=null,note=''){
    const p=page(t?'Add to playlist':'Playlists',t?'add':'playlists');
    if(t)p.root.append(summary(t));
    const line=el('div','This device','ml-label');
    let shared=false;
    p.root.append(bar(line,p.action('create','New playlist',()=>editor(null,t,shared),'ml-primary')));
    p.message(note||'Loading playlists…');
    return p.run(async()=>{
      const [local,remoteLists]=await Promise.allSettled([
        readLists(),call('playlists',{action:'list'})
      ]);
      const lists=remoteLists.value?.lists;
      shared=Array.isArray(lists)&&lists.every(validList);
      if(!shared&&!local.value)throw Error('Unavailable');
      const data=[...(shared?lists.map(l=>({...l,shared:true})):[]),
        ...(local.value||[]).map(l=>({...l,shared:false}))];
      data.sort((a,b)=>a.name.localeCompare(b.name,undefined,{numeric:true}));
      line.textContent=shared?'Library playlists':'This device · library sync unavailable';
      if(!local.value)note=note||'Device playlists unavailable.';
      if(!p.live())return;
      p.message(note);
      if(!data.length){
        p.root.append(el('p',t?'Create a playlist to add this track.':
          'Create a playlist, then use Add to playlist on a track in your collection.','ml-empty'));
        return;
      }
      const choices=el('div',null,'ml-choices');
      for(const list of data){
        const full=t&&list.tracks.length===LIMIT;
        const b=p.action(t?'add':'open','',()=>{
          if(!t)return detail(list);
          return edit(p,list,{tracks:[...list.tracks,t.id]},()=>p.finish('Added to '+list.name),t);
        },'ml-choice');
        b.dataset.playlist=list.id;
        b.disabled=!!full;
        const icon=el('span',t?'+':'›','ml-mark');
        icon.setAttribute('aria-hidden','true');
        b.append(el('strong',list.name),el('small',(list.shared?'Library · ':'Device · ')+(full?'Full · 500 tracks':count(list.tracks.length))),icon);
        choices.append(b);
      }
      p.root.append(choices);
    });
  }

  async function edit(p,list,changes,success,t=null){
    const next=changes&&{...list,...changes,rev:list.rev+1};
    const ok=await commit(list,next);
    if(!p.live())return;
    if(!ok)return catalog(t,'Playlist changed on another player. Review the latest version and try again.');
    success(next);
  }

  function editor(list,t,shared=false){
    const p=page(list?'Rename playlist':'New playlist',list?'rename':'new');
    if(t)p.root.append(summary(t));
    const form=el('form',null,'ml-form'),label=el('label','Playlist name','ml-label');
    const input=el('input');
    input.type='text';input.name='playlist';input.maxLength=80;
    input.autocomplete='off';input.value=list?.name||'';
    label.append(input);
    let scope;
    if(!list&&shared){
      scope=el('input');scope.type='checkbox';scope.checked=true;
      const label=el('label',null,'ml-label');
      label.append(scope,' Sync with this library and its connected players');
      form.append(label);
    }
    const submit=p.action('save',list?'Save changes':t?'Create and add':'Create playlist',null,'ml-primary');
    form.onsubmit=event=>{
      event.preventDefault();
      p.run(async()=>{
        const name=input.value.normalize('NFC').trim();
        if(!name||name.length>80){
          p.message('Enter a playlist name of 1–80 characters.');
          input.focus();return;
        }
        if(list)return edit(p,list,{name},next=>detail(next,'Playlist renamed.'));
        const next={id:crypto.randomUUID(),rev:0,name,tracks:t?[t.id]:[],shared:!!scope?.checked};
        if(!await commit(null,next))return catalog(t,'Library changed. Reopen the playlist.');
        if(!p.live())return;
        if(t)p.finish('Added to '+name);
        else detail(next);
      });
    };
    form.append(label,bar(submit,p.action('cancel','Cancel',()=>list?detail(list):catalog(t))));
    p.root.append(form);
    input.focus();input.select();
  }

  function confirmDelete(list){
    const p=page('Delete playlist?','delete');
    p.root.append(el('p','“'+list.name+'” will be removed from '+(list.shared?'this library and all connected players':'this device')+'. Your music and queue will stay intact.'),
      bar(p.action('cancel','Cancel',()=>detail(list)),
          p.action('confirm-delete','Delete playlist',()=>edit(p,list,null,()=>catalog(null,'Playlist deleted.')),'ml-danger')));
  }

  // Build by occurrence, never by track ID. Only metadata lookups are deduplicated.
  function rows(p,ids,change,focus){
    const list=el('ol',null,'ml-rows'),pending=new Map();
    // getItems can contain the entire paged catalog. Retain at most LIMIT entries.
    const wanted=new Set(ids),known=new Map();
    for(const item of getItems()){
      if(source(item)&&wanted.delete(item.id))known.set(item.id,item);
      if(!wanted.size)break;
    }
    ids.forEach((key,index)=>{
      const row=el('li',null,'ml-row'),slot=el('div',null,'ml-slot');
      row.dataset.index=String(index);
      const tools=el('div',null,'ml-tools');
      for(const [kind,glyph,label,delta] of [['up','↑','Move up',-1],['down','↓','Move down',1],['remove','×','Remove',0]]){
        const to=index+delta;
        const b=p.action(kind,glyph,()=>change(index,delta?to:null),'ml-icon');
        b.disabled=to<0||to>=ids.length;
        b.title=label;
        b.setAttribute('aria-label',label+' · Track '+(index+1));
        tools.append(b);
      }
      if(known.has(key))slot.append(caption(known.get(key)));
      else {
        slot.textContent='Loading…';
        if(!pending.has(key))pending.set(key,[]);
        pending.get(key).push(slot);
      }
      row.append(el('span',String(index+1).padStart(2,'0'),'ml-number'),slot,tools);
      list.append(row);
    });
    p.root.append(list);
    if(focus){
      list.scrollTop=focus.scroll;
      const row=list.children[Math.min(focus.index,ids.length-1)];
      const b=row.querySelector('[data-action="'+focus.action+'"]:enabled')||row.querySelector('button:enabled');
      b.focus({preventScroll:true});
      row.scrollIntoView({block:'nearest'});
    }
    // Keep a long queue well below the bridge's pending-request limit.
    const work=pending.entries();
    async function fill(){
      while(p.live()){
        const next=work.next();
        if(next.done)return;
        const [key,slots]=next.value;
        let item;
        try{item=await track(key);}catch{/* Keep this occurrence removable. */}
        if(!p.live())return;
        for(const slot of slots){
          if(item?.id===key)slot.replaceChildren(caption(item));
          else slot.textContent='Unavailable track';
        }
      }
    }
    for(let i=0;i<Math.min(4,pending.size);i++)void fill();
  }

  function position(p,index,to){
    return {index:to??index,action:to===null?'remove':to<index?'up':'down',
      scroll:p.root.querySelector('.ml-rows').scrollTop};
  }

  function detail(list,note='',focus=null){
    const p=page(list.name,'playlist');
    p.message(note);
    const play=p.action('play','Play playlist',async()=>{
      const snap=snapshot();
      if(!await commit(list,undefined)){
        if(p.live())return catalog(null,'Playlist changed on another player. Review it before playing.');
        return;
      }
      if(!p.live())return;
      if(!matches(snap))return p.message('Playback changed. Review the queue before playing.');
      const ok=await send('sequence',{tracks:list.tracks.slice(),here:!remote()});
      if(ok)p.finish('Playing '+list.name);
      else p.message('Could not start this playlist. Check the connection and track availability, then retry.');
    },'ml-primary');
    play.disabled=!list.tracks.length;
    // Capture the displayed copy before any download, including its absence.
    const existing=savedPlaylist(list).catch(()=>false);
    const offline=p.action('offline','Save playlist offline',async()=>{
      const prior=await existing;
      if(prior===false)return p.message('Device storage unavailable. Reopen Playlists and retry.');
      if(!await commit(list,undefined)){
        if(p.live())return catalog(null,'Playlist changed. Review the latest version before saving.');
        return;
      }
      if(!p.live())return;
      p.root.closest('dialog')?.close();
      void saveList(list.tracks.slice(),{list,expected:prior?.token??null,current:()=>commit(list,undefined)});
    });
    existing.then(prior=>{if(prior&&p.live())offline.textContent='Update offline playlist';});
    offline.disabled=!saveList||!list.tracks.length;
    p.root.append(bar(p.action('back','‹ Playlists',()=>catalog(),'ml-link'),
      el('span',count(list.tracks.length),'ml-label')),
      bar(play,offline,p.action('rename','Rename',()=>editor(list)),p.action('delete','Delete',()=>confirmDelete(list),'ml-danger')));
    p.root.append(el('small',list.shared?'Synced with this library':'Only on this device','ml-hint'));
    if(!list.shared)p.root.append(p.action('publish','Copy to library',()=>publish(list,p)));
    if(!list.tracks.length){
      p.root.append(el('p','Choose Add to playlist on a track in your collection to fill this playlist.','ml-empty'));
      return;
    }
    p.root.append(el('p','Playing replaces the current queue'+(remote()?' on the other player':'')+'.','ml-hint'));
    rows(p,list.tracks,(index,to)=>{
      const tracks=list.tracks.slice(),[id]=tracks.splice(index,1);
      if(to!==null)tracks.splice(to,0,id);
      const aim=position(p,index,to);
      return edit(p,list,{tracks},next=>detail(next,to===null?'Track removed.':'Moved to position '+(to+1)+'.',aim));
    },focus);
  }

  function snapshot(){
    const state=getState();
    return {rev:state.rev,ids:state.queue.slice()};
  }
  function matches({rev,ids}){
    const state=getState();
    return state.rev===rev&&state.queue.length===ids.length&&ids.every((id,i)=>id===state.queue[i]);
  }
  async function send(action,params){
    try{return await command(action,params);}catch{return false;}
  }

  function queue(note='',focus=null){
    const p=page('Up next','queue');
    let snap=snapshot();
    p.message(typeof note==='string'?note:'');
    async function update(action,params,aim){
      // command uses the currently observed rev. Never send an old position
      // under a newer rev, even if two adjacent occurrences look identical.
      if(!matches(snap))return queue('The queue changed. Review it before editing.');
      const ok=await send(action,params);
      if(!p.live())return;
      if(!ok)return queue('Could not confirm that edit. Refresh and check the queue before retrying.');
      const message=action==='clear'?'Queue cleared.':action==='remove'?'Track removed.':'Moved to position '+(params.to+1)+'.';
      queue(message,aim);
    }
    const label=el('span',null,'ml-label');
    label.setAttribute('role','status');
    const controls=bar(label,p.action('refresh','Refresh',()=>queue(),'ml-link'));
    const empty=el('p','Use + beside a track to add it to the queue.','ml-empty');
    p.root.append(controls,empty);
    function render(aim){
      label.textContent=count(snap.ids.length)+(remote()?' · Other player':'');
      if(!snap.ids.length)return;
      empty.remove();
      controls.append(p.action('clear','Clear queue',()=>update('clear',{}),'ml-danger'));
      rows(p,snap.ids,(index,to)=>update(to===null?'remove':'move',to===null?{index}:{index,to},
        position(p,index,to)),aim);
    }
    render(focus);
    onRoomChange=()=>{
      if(!p.live()){onRoomChange=null;return;}
      if(p.root.hasAttribute('aria-busy')||matches(snap))return;
      // Only fill an empty queue in place. Preserve focus on Refresh and
      // never retarget an existing edit, even for two identical occurrences.
      if(snap.ids.length){
        // Keep the controls under the user's pointer, even if the owner
        // changed and the old count included the other player label.
        if(!label.hasAttribute('aria-label')){
          label.style.inlineSize=label.getBoundingClientRect().width+'px';
          label.setAttribute('aria-label','Playback changed. Refresh to review the queue.');
          label.textContent='Changed';
        }
        return;
      }
      snap=snapshot();
      if(snap.ids.length)p.message('');
      // A previous Remove may have emptied this panel. Its focus target
      // must never be applied to a track that arrived later.
      render();
    };
  }

  function add(t){
    if(!source(t))return notify('Choose a track from your collection.');
    return catalog(t);
  }

  function menu(t){
    if(!source(t))return notify('Choose a track from your collection.');
    const p=page('Track options','menu');
    async function queueTrack(action){
      if(getState().queue.length>=LIMIT)return p.message('Queue full. Remove a track to make room.');
      if(await send(action,{track:t.id}))p.finish(action==='prepend'?'Playing next':'Added to queue');
      else p.message('Could not update the queue. Check the connection and try again.');
    }
    p.root.append(summary(t),p.action('prepend','Play next',()=>queueTrack('prepend'),'ml-primary'),
      p.action('enqueue','Add to queue',()=>queueTrack('enqueue')),
      p.action('addlist','Add to playlist',()=>add(t)),
      p.action('lyrics','Lyrics',()=>lyrics(t)),
      p.action('artist','About the artist',()=>artist(t)));
  }

  return {playlists:()=>catalog(),offlineCatalog,copyQueue,add,queue:()=>queue(),menu,
    roomChanged:()=>onRoomChange?.()};
}
