// Private to one collection, player origin and browser profile. No room operations,
// media bytes, lookup requests, device IDs or stable listener identifiers.
const exportSize=250,summarySize=500;
const key=row=>[row.start_utc,row.play,row.interval];
const enabled=value=>/^on:[0-9a-f-]{36}$/.test(value);
const pending=value=>value?.startsWith('pending:');
const readable=value=>value==='off'||/^(off|paused):[0-9a-f-]{36}$/.test(value);
const clip=value=>typeof value==='string'?value.slice(0,256):'';
const ms=seconds=>Math.round(seconds*1000);
const iso=time=>new Date(Math.round(time)).toISOString();

// History keys contain two UTF-16 strings and a positive integer. Once
// both keys match their rows, their order is the first unequal field.
function precedes(left,right){
  if(left[0]!==right[0])return left[0]<right[0];
  if(left[1]!==right[1])return left[1]<right[1];
  return left[2]<right[2];
}

// Like playlists, use a dedicated database. Never upgrade, lock or write
// the offline audio stores. Open lazily, only for an explicit history action.
function database(name,reading,current){
  let pending;
  function open(){
    if(!pending)pending=new Promise((resolve,reject)=>{
      const request=indexedDB.open(name,1);
      request.onupgradeneeded=()=>{
        request.result.createObjectStore('control');
        request.result.createObjectStore('intervals');
      };
      request.onsuccess=()=>{
        const db=request.result;
        db.onversionchange=()=>{db.close();pending=null;};
        resolve(db);
      };
      request.onerror=request.onblocked=()=>reject(Error());
    }).catch(error=>{pending=null;throw error;});
    return pending;
  }
  async function run(mode,work){
    const db=await open();
    return new Promise((resolve,reject)=>{
      const tx=db.transaction(['control','intervals'],mode);
      const control=tx.objectStore('control'),rows=tx.objectStore('intervals');
      let result;
      tx.oncomplete=()=>resolve(result);
      tx.onabort=()=>reject(Error());
      const then=(request,fn)=>{request.onsuccess=()=>{
        try{fn(request.result);}catch{tx.abort();}
      };};
      then(control.get('grant'),grant=>{
        result=work({rows,control,grant});
      });
    });
  }
  function put(rows,batch){
    for(const row of batch)rows.put(row,key(row));
  }
  return {
    append(token,batch){
      return run('readwrite',({rows,grant})=>{
        // Check again under the writer lock. A delayed flush from another
        // tab cannot resurrect cleared intervals after a fresh opt-in.
        // The original source may have been replaced while waiting
        // for the writer even when its preference has not changed.
        if(!current()||reading()!==token)return;
        if(grant!==token)throw Error();
        put(rows,batch);
      });
    },
    change(previous,marker,token,batch,clear){
      return run('readwrite',({rows,grant,control})=>{
        if(reading()!==marker)throw Error();
        if(clear)rows.clear();
        else if(current()&&previous===grant&&enabled(previous))put(rows,batch);
        // A paused/off generation also pins every page of an export.
        control.put(token,'grant');
      });
    },
    revoke(token){
      return run('readwrite',({grant,control})=>{
        if(grant===token)control.delete('grant');
      });
    },
    async page(token,after,pageSize){
      const range=after?IDBKeyRange.lowerBound(after,true):undefined;
      const [values,keys]=await run('readonly',({rows,grant})=>{
        if(reading()!==token||!(grant===token||grant===undefined&&token==='off'))throw Error();
        return [rows.getAll(range,pageSize+1),rows.getAllKeys(range,pageSize+1)];
      });
      const intervals=values.result,actual=keys.result;
      if(intervals.length!==actual.length||token==='off'&&intervals.length)throw Error();
      // Use the database comparator for the caller's continuation. Each
      // subsequent pair is local to the page and has an exact known shape.
      if(after&&actual.length&&indexedDB.cmp(after,actual[0])>=0)throw Error();
      for(let i=0;i<intervals.length;i++){
        const row=intervals[i],cursor=actual[i];
        if(typeof row.start_utc!=='string'||iso(Date.parse(row.start_utc))!==row.start_utc||
            typeof row.play!=='string'||!row.play||!Number.isSafeInteger(row.interval)||row.interval<1||
            !Array.isArray(cursor)||cursor.length!==3||cursor[0]!==row.start_utc||
            cursor[1]!==row.play||cursor[2]!==row.interval)throw Error();
        if(i>0&&!precedes(actual[i-1],cursor))throw Error();
      }
      return intervals;
    }
  };
}

// The owner supplies the actual output, independent of the visible album,
// slider preview, polling cursor, or the room's next predicted recording.
export function listeningHistory(audio,source,report=()=>{},drain=()=>{},collection='',current=()=>true){
  const suffix=collection?'.'+collection:'';
  const preference='mpx.history.v1'+suffix;
  const reading=()=>{
    try{return localStorage.getItem(preference)??'off';}catch{return null;}
  };
  const store=database('mpx-history'+suffix,reading,current),dirty=new Map();
  let token=reading(),since=performance.now(),error=false,changing=false,away=false;
  let play,segment,native,started=false,timer,writing,lastWrite=-Infinity;
  let refresh=()=>{},inFlight,recovery;
  // An abandoned marker never grants consent. After a grace period let
  // the user explicitly retry, without reviving the previous generation.
  function armRecovery(){
    clearTimeout(recovery);
    if(!pending(token))return;
    const marker=token;
    recovery=setTimeout(()=>{
      preferenceChanged();
      if(token===marker){error=true;refresh();}
    },10000);
  }
  armRecovery();
  function reset(){
    play=segment=native=null;
    since=performance.now();
    clearTimeout(timer);timer=null;
    dirty.clear();
  }
  function fail(){
    error=true;
    reset();
    clearTimeout(recovery);
    const failed=token;
    if(enabled(failed)||pending(failed)){
      try{
        if(reading()===failed)localStorage.setItem(preference,'blocked');
      }catch{
        try{if(reading()===failed)localStorage.removeItem(preference);}catch{}
      }
      // If preferences are read-only, also invalidate that exact grant
      // in the database. Never revoke another window's newer permission.
      if(enabled(failed)&&(reading()===failed||reading()===null))store.revoke(failed).catch(()=>{});
    }
    token=reading();
    refresh();
    report('History paused. Local storage failed. Recent intervals may be missing. Check space and turn recording off to retry.');
  }
  function preferenceChanged(){
    const next=reading();
    if(next===token)return;
    token=next;
    error=false;
    armRecovery();
    reset();
    refresh();
  }
  function allowed(){
    if(away||error||changing||!enabled(token))return false;
    if(reading()!==token){preferenceChanged();return false;}
    return true;
  }
  function batch(){
    clearTimeout(timer);timer=null;
    const result=Array.from(dirty.values(),row=>({...row}));
    dirty.clear();
    return result;
  }
  function queue(delay){
    if(!dirty.size||writing)return;
    clearTimeout(timer);
    timer=setTimeout(()=>flush(),Math.max(delay,1000-(performance.now()-lastWrite)));
  }
  function flush(){
    if(writing)return writing.then(()=>flush());
    if(!dirty.size)return;
    const grant=token;
    lastWrite=performance.now();
    inFlight={grant,rows:batch()};
    writing=store.append(grant,inFlight.rows).catch(()=>{
      if(token===grant&&reading()===grant)fail();
      else preferenceChanged();
    }).finally(()=>{
      writing=null;inFlight=null;
      if(dirty.size)queue(segment?10000:0);
    });
    return writing;
  }
  function cut(reason='unknown'){
    native=null;
    if(!segment)return;
    const {row}=segment;
    segment=null;
    if(row.end_reason==='unknown'&&row.listened_ms>0&&row.to_ms>row.from_ms){
      row.end_reason=reason;
      dirty.set(row,row);
    }
    queue(0);
  }
  function metadata(t,info,path){
    const genre=t.tags?.genre??t.genres??t.genre;
    return {
      track:clip(t.sourceId||t.id),version:clip(t.version),
      title:clip(t.title),album:clip(t.album),release:clip(t.release),
      artist:clip(t.artist),album_artist:clip(t.album_artist),edition:clip(t.edition),
      genres:(Array.isArray(genre)?genre:[genre]).slice(0,8).map(clip).filter(Boolean),
      context:{source:info.local?'offline':'library',output:path,playlist:!!info.playlist,
        repeat:clip(info.repeat),shuffle:!!info.shuffle}
    };
  }
  function interval(info,item,occurrence,span,path,from,to,elapsed,end,rate){
    if(!item?.id||occurrence==null||![from,to,elapsed,end,rate].every(Number.isFinite)||
       from<0||to<=from||elapsed<=0||rate<=0)return;
    if(play?.occurrence!==occurrence){
      cut();
      play={occurrence,id:crypto.randomUUID(),count:0};
    }
    if(segment&&(segment.row.context.repeat!==clip(info.repeat)||
        segment.row.context.shuffle!==!!info.shuffle))cut();
    const offset=-new Date(end-elapsed).getTimezoneOffset();
    if(segment&&(segment.span!==span||segment.row.rate!==rate||
        segment.row.utc_offset_minutes!==offset||Math.abs(segment.to-from)>0.0001||
        Math.abs(segment.end-(end-elapsed))>100))cut('interrupted');
    if(!segment){
      const duration=path==='media'&&Number.isFinite(audio.duration)?audio.duration:item.audio?.duration;
      const row={...metadata(item,info,path),play:play.id,interval:++play.count,
        start_utc:iso(end-elapsed),utc_offset_minutes:offset,from_ms:ms(from),rate,end_reason:'unknown',
        duration_ms:Number.isFinite(duration)&&duration>0?ms(duration):null};
      segment={span,row,elapsed:0};
    }
    segment.to=to;
    segment.end=end;
    segment.elapsed+=elapsed;
    const row=segment.row;
    row.to_ms=ms(to);
    row.end_utc=iso(end);
    row.listened_ms=Math.round(segment.elapsed);
    if(row.listened_ms<1||row.to_ms<=row.from_ms)return;
    if(!dirty.has(row)&&dirty.size>=64)return fail();
    if(path==='gapless'&&item.audio?.duration&&Math.abs(to-item.audio.duration)<0.0001)row.end_reason='ended';
    dirty.set(row,row);
    if(!timer)queue(10000);
  }

  // The rolling scheduler reports only consumed frames, split at every
  // restart/underrun. Its clock can cover frames from before opt-in.
  function played(item,occurrence,span,from,duration,age){
    try{
      if(!allowed())return;
      // A fresh grant cannot own a previously completed source, even
      // if both events share one clock tick. Keep any later active frames.
      let completed=0;
      if(typeof span==='object'&&span!==null){
        if(!(span.endedAt>since))completed=span.completed;
        span=span.when;
      }
      const info=source('gapless');
      if(!info)return cut();
      const skip=Math.max(completed,age-(performance.now()-since)/1000);
      if(skip>=duration)return;
      interval(info,item,occurrence,span,'gapless',from+skip,from+duration,
        (duration-skip)*1000,Date.now()-(age-duration)*1000,1);
    }catch{fail();}
  }
  function sample(final=false){
    try{
      if(!started||!allowed())return;
      const info=source('media');
      if(audio.seeking)return cut('seek');
      if(!info||(!final&&(audio.paused||audio.ended||audio.readyState<2))||
         audio.error||audio.muted||!audio.volume||audio.playbackRate<=0||
         audio.remote?.state==='connected'||audio.webkitCurrentPlaybackTargetIsWireless)return cut('interrupted');
      const point={position:audio.currentTime,mono:performance.now(),wall:Date.now(),
        rate:audio.playbackRate,occurrence:info.occurrence};
      const old=native;
      native=point;
      if(!old||old.occurrence!==point.occurrence||old.rate!==point.rate)return;
      const elapsed=point.mono-old.mono;
      const moved=1000*(point.position-old.position)/point.rate;
      // A media clock alone can seek. A wall clock alone can stall or
      // sleep. Require both and never credit more than either advanced.
      if(elapsed<=0||final&&moved===0)return;
      if(elapsed>3000||moved<=0||moved>elapsed+100||Math.abs(point.wall-old.wall-elapsed)>250){
        cut(moved<0||moved>elapsed+100?'unknown':'interrupted');native=point;return;
      }
      interval(info,info.item,point.occurrence,'media','media',old.position,point.position,
        Math.min(elapsed,moved),point.wall,point.rate);
      native=point;
    }catch{fail();}
  }
  function stop(reason='unknown'){
    if(started)sample(true);
    started=false;
    cut(reason);
  }
  function splitMode(){
    if(started)sample(true);
    const boundary=native;
    cut();
    native=boundary;
  }
  function beforeSeek(){
    if(started)sample(true);
    cut('seek');
  }
  function resetMedia(event){
    if(!started)return;
    if(event.type==='volumechange'&&native&&!audio.muted&&audio.volume>0)return;
    cut(event.type.startsWith('seek')?'seek':'interrupted');
    if(event.type!=='seeking')sample();
  }
  audio.addEventListener('playing',()=>{
    if(audio.paused||audio.ended)return;
    started=true;
    sample();
  });
  audio.addEventListener('timeupdate',()=>sample(audio.ended||audio.paused));
  for(const event of ['pause','waiting','ended'])audio.addEventListener(event,()=>{
    if(event==='pause'&&!audio.paused)return;
    if(event==='ended'&&!audio.ended)return;
    if(started)stop(audio.ended?'ended':event==='pause'?'paused':'interrupted');
    if(event==='ended')play=null;
  });
  for(const event of ['error','emptied'])audio.addEventListener(event,()=>{
    if(started){started=false;cut('interrupted');}
  });
  for(const event of ['seeking','seeked','ratechange','volumechange','stalled'])
    audio.addEventListener(event,resetMedia);
  window.addEventListener('storage',e=>{if(e.key===preference||e.key===null)preferenceChanged();});
  document.addEventListener('visibilitychange',()=>{if(document.hidden)flush();});
  window.addEventListener('pagehide',()=>{stop();away=true;refresh();flush();});
  window.addEventListener('pageshow',()=>{away=false;preferenceChanged();});
  async function change(mode){
    const conflict=()=>{
      preferenceChanged();
      report(mode==='clear'?'History changed. Deletion is unconfirmed. Review the current history before confirming again.':
        'History changed in another window. Check the current recording preference.');
      return false;
    };
    if(changing||pending(token)&&!error)return conflict();
    const visible=reading();
    if(visible===null){fail();return false;}
    if(visible!==token){
      // A consent grant or destructive action belongs to the generation
      // the user saw. An explicit request to stop must survive a delayed
      // storage event or a newly readable, previously enabled preference.
      if(mode!=='off'&&mode!=='paused')return conflict();
      reset();
      token=visible;
    }
    // Account for frames already played between scheduler ticks. Do
    // this while the old consent is still valid, never on a fresh opt-in.
    if(enabled(token)&&!error&&mode!=='on'){
      try{drain();}catch{cut('interrupted');}
    }
    if(started)sample(true);
    cut('interrupted');
    changing=true;
    const previous=token;
    let marker,published=false;
    try{
      const id=crypto.randomUUID();
      const next=(mode==='on'?'on':mode==='paused'?'paused':'off')+':'+id;
      const saved=inFlight?.grant===previous?[...inFlight.rows,...batch()]:batch();
      reset();
      marker='pending:'+id;
      localStorage.setItem(preference,marker);
      published=true;
      token=marker;
      clearTimeout(recovery);
      refresh();
      await store.change(previous,marker,next,saved,mode==='clear');
      if(reading()!==marker)return conflict();
      localStorage.setItem(preference,next);
      if(reading()!==next)throw Error();
      token=next;
      error=false;
      return true;
    }catch{
      // A different window may have recovered an abandoned marker
      // while this open was stalled. Do not revoke its newer grant.
      if(!published||reading()===marker){fail();return false;}
      return conflict();
    }finally{
      changing=false;
      preferenceChanged();
      since=performance.now();
      refresh();
      if(started)sample();
    }
  }
  // Export a stable, explicitly paused snapshot in bounded pages. Never
  // materialize a year of metadata, or prune committed history to make room.
  function requireSnapshot(grant){
    preferenceChanged();
    if(changing||grant!==token||!readable(grant))throw Error();
  }
  async function readPage(after,pageSize){
    const grant=token;
    requireSnapshot(grant);
    if(after&&after.grant!==grant)throw Error();
    await flush();
    requireSnapshot(grant);
    const intervals=await store.page(grant,after?.key,pageSize);
    requireSnapshot(grant);
    const more=intervals.length>pageSize;
    if(more)intervals.pop();
    const page=(after?.page||0)+1;
    return {page,intervals,next:more?{key:key(intervals.at(-1)),grant,page}:null};
  }
  async function exportPage(after){
    const grant=token;
    const {page,intervals,next}=await readPage(after,exportSize);
    requireSnapshot(grant);
    return {page,count:intervals.length,next,text:JSON.stringify({format:'mpx-history-v1',page,intervals})};
  }
  async function summarize(create,valid){
    const grant=token,stats=create();
    let after;
    do{
      if(!valid())return;
      const {intervals,next}=await readPage(after,summarySize);
      if(!valid())return;
      requireSnapshot(grant);
      for(const row of intervals)stats.add(row);
      after=next;
    }while(after);
    requireSnapshot(grant);
    return stats.summary();
  }
  return {played,stop,cut,beforeSeek,splitMode,change,exportPage,summarize,
    get state(){
      const blocked=error||!pending(token)&&!enabled(token)&&!readable(token);
      return {on:!blocked&&enabled(token),paused:blocked||token?.startsWith('paused:'),
        error:blocked,changing:changing||!!pending(token)&&!error};
    },
    watch(fn,signal){
      refresh=fn;
      signal.addEventListener('abort',()=>{if(refresh===fn)refresh=()=>{};},{once:true});
      fn();
    }
  };
}

export function collectionLabel(label){
  if(typeof label==='string'&&/^[0-9a-f]{64}$/.test(label)&&!/^0+$/.test(label))return label;
}

// Bind once per page. A connection to a different source must never
// redirect an existing confirmation, export, playback callback or write.
// Each recorder closes over immutable storage names, including pending work.
export function collectionHistory(audio,source,report,drain){
  let scope,active,previous,watcher,changed=false;
  function observe(label){
    if(changed)return;
    const valid=collectionLabel(label);
    if(active&&valid&&scope===label)return;
    if(active){
      changed=true;
      active.stop('interrupted');
      active=null;
      watcher?.fn();
      return;
    }
    if(!valid)return;
    scope=label;
    active=listeningHistory(audio,path=>{
      if(changed)return;
      const info=source(path);
      if(info?.item?.collection===scope)return info;
    },report,drain,scope,()=>!changed);
    if(watcher)active.watch(watcher.fn,watcher.signal);
  }
  async function read(operation){
    const log=active;
    if(!log)throw Error('Collection unavailable');
    const result=await operation(log);
    if(log!==active)throw Error('Collection changed');
    return result;
  }
  return {
    observe,
    // Earlier records belong to an entire address. They have no reliable
    // collection assignment. Never give their recorder a playback source.
    earlier:()=>previous??=listeningHistory(audio,()=>null,report),
    played:(item,...args)=>{if(active&&item?.collection===scope)active.played(item,...args);},
    stop:(...args)=>active?.stop(...args),
    cut:(...args)=>active?.cut(...args),
    beforeSeek:()=>active?.beforeSeek(),
    splitMode:()=>active?.splitMode(),
    change:mode=>active?active.change(mode):Promise.resolve(false),
    exportPage:cursor=>read(log=>log.exportPage(cursor)),
    summarize:(create,valid)=>read(log=>log.summarize(create,()=>log===active&&valid())),
    get state(){return active?.state??{unavailable:true,changed};},
    watch(fn,signal){
      watcher={fn,signal};
      signal.addEventListener('abort',()=>{if(watcher?.signal===signal)watcher=null;},{once:true});
      if(active)active.watch(fn,signal);
      else fn();
    }
  };
}
