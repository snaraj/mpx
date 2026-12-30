// Only dictionary indices, operation numbers and elapsed time enter the recorder.
// No URLs, filenames, clock dates, metadata, error strings or application objects.
const labels={
  'play.requested':'Play requested',
  'play.active':'Playback already in progress',
  'play.paused':'Playback paused',
  'play.ended':'Playback reached the end',
  'play.cancelled':'Playback cancelled',
  'play.blocked':'Playback consent or ownership unavailable',
  'play.failed':'Playback stopped unexpectedly',
  'control.sent':'Waiting for the library',
  'control.reply':'Library replied',
  'control.failed':'Library command failed',
  'catalog.scan':'Checking the music folder',
  'catalog.scanned':'Folder scan completed',
  'catalog.begin':'Opening collection',
  'catalog.ready':'Collection loaded',
  'catalog.failed':'Collection could not load',
  'catalog.cancelled':'Collection request replaced',
  'prepare.begin':'Preparing a verified source',
  'prepare.ready':'Source prepared',
  'prepare.changed':'Source changed during preparation',
  'prepare.failed':'Could not prepare the source',
  'prepare.cancelled':'Preparation cancelled',
  'range.sent':'Requested audio bytes',
  'range.received':'First audio bytes received',
  'range.more':'Requested more decoder input',
  'range.ready':'Additional decoder input received',
  'range.limited':'Further startup reads omitted',
  'range.failed':'Audio read failed',
  'decode.pcm':'First PCM block decoded',
  'decode.failed':'Decoder rejected the stream',
  'queue.wait':'Scheduler needs more audio',
  'queue.read_wait':'Scheduler waiting with an audio read pending',
  'queue.refill':'Scheduling resumed',
  'output.open':'Opening audio output',
  'output.running':'Audio context running',
  'output.submitted':'First audio block scheduled',
  'output.interrupted':'Output stopped unexpectedly',
  'output.failed':'Could not start audio output',
  'media.open':'Using system playback',
  'media.started':'System player started',
  'media.denied':'System playback permission denied',
  'media.failed':'System player rejected the source',
  'media.retry':'Retrying with a verified copy'
};
const codes=Object.keys(labels);
const failed=code=>/\.(?:failed|changed|blocked|denied|interrupted)$/.test(code);
const ttl=300000,duration=900000,capacity=960,lead=64;

// One fixed rolling store plus a copy of the first failure and its lead-in.
// Keep operation numbers increasing past Clear so a late completion cannot
// become part of a new capture. Export remaps them to report-local numbers.
export function recorder(){
  let rows,first,last=0,count=0,origin,wall,until=0,stopped=false,seq=0,oldest=0;
  let pinned=0,firstId=0,current=0,serial=0,revision=0,faults=0,expired=0;
  function reset(){
    rows?.fill(0);
    rows=null;
    current=first=last=count=seq=oldest=pinned=firstId=faults=expired=0;
    stopped=false;
    revision++;
  }
  function begin(){
    reset();
    try{
      origin=performance.now();
      wall=Date.now();
      until=duration;
      firstId=serial+1;
      rows=new Uint32Array((capacity+lead)*4);
    }catch{reset();}
  }
  // Wall time can shorten consent after sleep but cannot extend it.
  function age(){
    last=Math.max(last,Math.floor(performance.now()-origin),Date.now()-wall);
    if(last>=until+ttl){reset();return 0;}
    if(last>=until&&!stopped){stopped=true;revision++;}
    // Count a reserved copy only if it already left the rolling store.
    // Use the same boundary as read(), before advancing the rolling head.
    while(oldest<pinned&&last-rows[(capacity+oldest)*4]>=ttl){
      const at=(capacity+oldest++)*4;
      if(rows[at+1]<=seq-count)expired++;
      rows.fill(0,at,at+4);revision++;
    }
    while(count&&last-rows[first*4]>=ttl){
      rows.fill(0,first*4,first*4+4);
      first=(first+1)%capacity;
      count--;expired++;revision++;
    }
    return last;
  }
  function enabled(){
    if(!rows||stopped)return false;
    age();
    return !!rows&&!stopped;
  }
  function log(id,code){
    if(!rows||stopped||!Number.isSafeInteger(id)||id<firstId||id>serial)return;
    const index=codes.indexOf(code);
    if(index<0||!enabled())return;
    if(count===capacity){first=(first+1)%capacity;count--;}
    const offset=((first+count++)%capacity)*4;
    rows[offset]=last;
    rows[offset+1]=++seq;
    rows[offset+2]=id;
    rows[offset+3]=index;
    if(failed(code))faults++;
    if(oldest===pinned&&failed(code)){
      oldest=0;
      pinned=Math.min(count,lead);
      for(let i=0;i<pinned;i++){
        const from=((first+count-pinned+i)%capacity)*4;
        rows.copyWithin((capacity+i)*4,from,from+4);
      }
    }
    revision++;
  }
  function start(code){
    if(!enabled()||!codes.includes(code))return 0;
    const id=++serial;
    if(code.startsWith('play.'))current=id;
    log(id,code);
    return id;
  }
  function read(){
    if(!rows)return [];
    age();
    const result=[];
    function append(slot){
      const at=slot*4;
      result.push({ms:rows[at],seq:rows[at+1],id:rows[at+2],code:codes[rows[at+3]]});
    }
    for(let i=oldest;i<pinned&&rows[(capacity+i)*4+1]<=seq-count;i++)append(capacity+i);
    for(let i=0;i<count;i++)append((first+i)%capacity);
    return result;
  }
  return {begin,reset,log,start,read,enabled,
    clear(){
      if(!enabled())return;
      const left=until-last;
      begin();
      until=left;
    },
    get elapsed(){return rows?age():ttl;},
    stop(){if(enabled()){until=last;stopped=true;revision++;}},
    get remaining(){if(rows)age();return rows?Math.max(0,until-last):0;},
    get current(){return rows&&!stopped?current:0;},
    get version(){return revision;},
    get serial(){return serial;},
    get size(){return seq;},
    get expired(){return expired;},
    get faults(){return faults;},
    get on(){return !!rows;}
  };
}

function lossText(lost,expired){
  return expired+' expired · '+(lost-expired)+' overwritten';
}

function project(events,lost,expired,critical){
  const ids=new Map(),zero=events[0].ms;
  const lines=[{v:1,src:'client',seq:0,ms:0,op:0,event:'capture.begin'}];
  const summary=[];
  for(const {id,ms,code} of events){
    if(!ids.has(id))ids.set(id,ids.size+1);
    const op=ids.get(id),elapsed=ms-zero;
    lines.push({v:1,src:'client',seq:lines.length,ms:elapsed,op,event:code,
      ...(failed(code)?{result:'failed'}:{})});
    summary.push('+'+elapsed+' ms · '+op+' · '+labels[code]);
  }
  const gap=lost?'Incomplete capture · '+lossText(lost,expired):'No recorder loss';
  lines.push({v:1,src:'client',seq:lines.length,ms:events.at(-1).ms-zero,op:0,
    event:'capture.end',lost,suppressed:0,complete:!lost,
    ...(lost?{expired,overwritten:lost-expired,contended:0,writer_dropped:0,critical_lost:critical}:{})});
  return {json:lines.map(row=>JSON.stringify(row)).join('\n')+'\n',
    text:['MPX · Selected events',gap,...summary,'Audio at the speakers is unverified.'].join('\n')};
}

// Only the Mac host can grant a one-way live pipe. Drain after user consent
// from the UI timer. Producers and the audio path know nothing of the reader.
export function liveReader(store,send){
  let active,offered=false,message='',generation=0;
  async function post(command){
    try{return await send('live:'+command)==='yes';}catch{return false;}
  }
  async function offer(){
    const current=++generation;
    const available=await post('available');
    if(current===generation&&store.enabled())offered=available;
  }
  function close(incomplete=false){
    generation++;
    offered=false;
    const s=active;
    active=null;
    if(!s)return;
    const lost=incomplete||s.busy||s.after!==store.size;
    message=lost?'Sharing interrupted. The reader may have an incomplete report.':'Sharing ended. The reader may keep received events.';
    void post(lost?'loss':'end');
  }
  async function start(){
    if(active||!offered||!store.enabled())return;
    offered=false;
    const current=++generation;
    message='Confirm sharing in the Mac prompt.';
    const allowed=await post('begin');
    if(current!==generation||!store.enabled()||document.hidden){
      if(allowed)void post('loss');
      message='Sharing ended.';
      return;
    }
    if(!allowed){message='No live reader connected.';return;}
    active={after:store.size,base:store.serial,zero:store.elapsed,busy:false};
    message='';
  }
  async function tick(){
    const s=active;
    if(!s)return;
    if(!store.enabled()||document.hidden||store.elapsed-s.zero>=ttl){close();return;}
    if(s.busy||s.after===store.size)return;
    const total=store.size;
    if(total-s.after>32){close(true);return;}
    const events=store.read().filter(e=>e.seq>s.after);
    if(total-s.after!==events.length){close(true);return;}
    s.after=total;
    const rows=events.filter(e=>e.id>s.base).map(e=>
      [e.ms-s.zero,e.id-s.base,codes.indexOf(e.code)].join(','));
    if(!rows.length)return;
    s.busy=true;
    const ok=await post(rows.join('/'));
    s.busy=false;
    if(!ok&&s===active)close(true);
  }
  return {offer,start,tick,close,get offered(){return offered;},
    get active(){return !!active;},get note(){return message;},
    get seconds(){return active?Math.max(0,Math.ceil(Math.min(store.remaining,ttl-store.elapsed+active.zero)/1000)):0;}};
}

// UI runs on the main thread. Producers never schedule UI, I/O or timers.
export function diagnostics(entry,explain,reindex,playing,
    host=location.protocol==='mpx:'&&window.webkit?.messageHandlers?.mpx){
  const store=recorder();
  const live=host?liveReader(store,line=>host.postMessage(line)):null;
  let timer,refresh,detach;
  function endSharing(){
    live?.close();
    entry.classList.remove('sharing');
  }
  if(live)document.addEventListener('visibilitychange',()=>{
    if(document.hidden){endSharing();if(store.on)tick();}
    else if(store.enabled())void live.offer();
  });
  function shutdown(){
    endSharing();
    clearInterval(timer);
    timer=null;
    entry.removeAttribute('aria-description');
    store.reset();
    entry.classList.remove('recording');
    refresh?.(true);
  }
  function tick(){
    const left=store.remaining;
    if(!store.on)return shutdown();
    entry.classList.toggle('recording',left>0);
    if(live){
      void live.tick();
      entry.classList.toggle('sharing',live.active);
    }
    if(left)entry.setAttribute('aria-description',live?.active?'Sharing live diagnostics':'Diagnostics recording');
    else entry.removeAttribute('aria-description');
    refresh?.(false,left);
  }
  function hide(){
    detach?.();
    refresh=detach=null;
  }
  function mount(body){
    hide();
    function node(tag,text,cls){
      const el=document.createElement(tag);
      if(text)el.textContent=text;
      if(cls)el.className=cls;
      return el;
    }
    function action(label,description,fn){
      const el=node('button',label);
      el.type='button';
      el.onclick=fn;
      return explain(el,label,description);
    }
    const root=node('section',null,'diag');
    const head=node('div',null,'diag-row');
    const title=node('h3','Developer mode');
    const toggle=action('Enable diagnostics','Start a 15-minute local session. Turning it off deletes the session.',()=>{
      if(store.on)return shutdown();
      store.begin();
      if(!store.on){state.textContent='Diagnostics unavailable.';return;}
      if(playing())store.start('play.active');
      void live?.offer();
      timer=setInterval(tick,500);
      tick();
    });
    toggle.id='diagnosticsEnable';
    const state=node('span');
    const notice=node('p','Off by default. Capture stage names and timings in this window for 15 minutes. Only the last five minutes can be reviewed. No earlier activity, track names or audio. Nothing is uploaded.');
    const controls=node('div',null,'diag-row');
    const stop=action('Stop','Freeze this view. Earlier events still expire after five minutes.',()=>{
      endSharing();store.stop();tick();
    });
    const clear=action('Clear','Erase events and any preview. Capture continues only if it was running.',()=>{
      if(!store.enabled())return shutdown();
      // Clearing must not restart the consent timer.
      endSharing();store.clear();
      search.value='';dismiss();tick();
    });
    head.append(title,toggle);
    controls.append(state,stop,clear);
    const share=action('Share live','Send only new operations to the program you chose at launch. It may keep or forward them.',()=>{
      if(live.active)endSharing();
      else void live.start().then(tick);
      tick();
    });
    const shared=node('p');
    shared.setAttribute('role','status');
    if(live)controls.append(share,shared);
    const panel=node('div');
    const filters=node('div',null,'diag-row');
    const select=node('select');
    select.setAttribute('aria-label','Attempt');
    explain(select,'Attempt','Choose an operation to review or include the entire retained window.');
    const search=node('input');
    search.type='search';search.maxLength=50;search.placeholder='Search stages';
    search.autocomplete='off';search.spellcheck=false;
    search.setAttribute('aria-label','Search stages');
    explain(search,'Search stages','Match a label or code in this view. Search terms are never included in a report.');
    const failures=action('Failures only','Narrow the displayed events to unsuccessful stages.',()=>{
      failures.setAttribute('aria-pressed',String(failures.getAttribute('aria-pressed')!=='true'));
      update();
    });
    failures.setAttribute('aria-pressed','false');
    filters.append(select,search,failures);
    const status=node('p',null,'diag-status');
    const timeline=node('ol');
    timeline.setAttribute('aria-label','Recent diagnostic events');
    timeline.tabIndex=0;
    const actions=node('div',null,'diag-row');
    const preview=node('div');
    let url,expiry,seen=-1,choices='',shown=[],loss=0,critical=0;
    const review=action('Preview report','Review all events in the chosen attempt. Search and failure filters only affect the on-screen list.',()=>{
      update();
      if(!shown.length)return;
      dismiss();
      const {text,json}=project(shown,loss,store.expired,critical);
      const field=node('textarea');
      field.readOnly=true;field.spellcheck=false;field.value=json;
      field.setAttribute('aria-label','Report preview');
      explain(field,'Report preview','Review the exact text before copying or saving. No changes are made to playback.');
      const tools=node('div',null,'diag-row');
      const result=node('p');
      result.setAttribute('role','status');
      const copy=action('Copy','Copy only the reviewed text. The clipboard may sync across devices.',()=>{
        if(!valid())return;
        field.focus();field.select();
        try{
          if(document.execCommand('copy')){result.textContent='Copied.';return;}
        }catch{}
        result.textContent='Text selected. Use your device’s Copy command.';
      });
      const format=action('Show summary','Switch between a readable summary and structured JSON Lines.',()=>{
        field.value=field.value===json?text:json;
        format.textContent=field.value===json?'Show summary':'Show JSON Lines';
        if(save)save.hidden=field.value!==json;
        result.textContent='';
      });
      tools.append(format,copy);
      let save;
      if(location.protocol!=='mpx:'&&location.href!=='https://mpx.invalid/portable/'){
        save=node('a','Save JSON Lines');
        save.download='mpx-incident.jsonl';
        url=URL.createObjectURL(new Blob([json],{type:'application/x-ndjson'}));
        save.href=url;
        save.onclick=e=>{if(!valid())e.preventDefault();};
        tools.append(explain(save,'Save JSON Lines','Save a copy of this snapshot for a person or tool you choose.'));
      }
      tools.append(action('Close preview','Discard this preview and return to the live list.',()=>{dismiss();review.focus();}));
      preview.append(node('p','Snapshot of the selected attempt or window, including any rows hidden by filters. Copies can sync or be kept by the recipient.'),field,tools,result);
      expiry=shown[0].ms+ttl;
      reindex();field.focus();
    });
    function valid(){
      const elapsed=store.elapsed;
      if(!store.on||elapsed>=expiry){dismiss();return false;}
      return true;
    }
    function dismiss(){
      expiry=0;
      if(url)URL.revokeObjectURL(url);
      url=null;
      preview.replaceChildren();
      if(root.isConnected)reindex();
    }
    actions.append(review);
    panel.append(filters,status,timeline,actions,preview);
    root.append(head,notice,controls,panel);
    body.append(root);
    function update(){
      const events=store.read();
      seen=store.version;
      loss=store.size-events.length;
      critical=store.faults-events.filter(e=>failed(e.code)).length;
      const ids=new Map();
      for(const item of events)if(!ids.has(item.id))ids.set(item.id,item.code.startsWith('catalog.')?'Collection':'Play');
      const key=[...ids.keys()].join(',');
      if(key!==choices||!select.options.length){
        choices=key;
        const previous=select.value;
        select.replaceChildren(new Option('Latest play',''),new Option('All operations','all'));
        for(const [id,type] of [...ids].reverse())select.add(new Option(type+' · '+id,String(id)));
        if(previous==='all'||ids.has(Number(previous)))select.value=previous;
      }
      const choice=select.value||String(store.current||events.findLast(e=>!e.code.startsWith('catalog.'))?.id||events.at(-1)?.id);
      shown=choice==='all'?events:events.filter(e=>e.id===Number(choice));
      review.disabled=!shown.length;
      const query=search.value.trim().toLowerCase();
      const visible=shown.filter(({code})=>(failures.getAttribute('aria-pressed')!=='true'||failed(code))&&
        (code+' '+labels[code]).toLowerCase().includes(query));
      const newest=shown.at(-1);
      status.textContent=(newest?labels[newest.code]+' · '+visible.length+' matching'+(visible.length>50?' · newest 50':''):
        'Waiting for activity. Press Play or open a collection.')+(loss?' · '+lossText(loss,store.expired):'');
      const list=visible.slice(-50).reverse().map(({id,ms,code})=>{
        const row=node('li',null,failed(code)?'diag-failure':'');
        row.append(node('span','+'+(ms/1000).toFixed(3)+' s'),node('span',labels[code]),node('small','#'+id+' · '+code));
        return row;
      });
      timeline.replaceChildren(...list);
    }
    select.onchange=()=>{dismiss();update();};
    search.oninput=update;
    detach=()=>{dismiss();shown=[];root.remove();};
    refresh=(erase,left=store.remaining)=>{
      if(erase||!store.on){dismiss();search.value='';select.replaceChildren();timeline.replaceChildren();shown=[];status.textContent='';seen=-1;}
      panel.hidden=controls.hidden=!store.on;
      notice.hidden=store.on;
      toggle.textContent=store.on?'Turn off and erase':'Enable diagnostics';
      toggle.setAttribute('aria-pressed',String(store.on));
      if(!store.on)return;
      const seconds=Math.ceil(left/1000);
      state.textContent=left?'Recording · '+Math.floor(seconds/60)+':'+String(seconds%60).padStart(2,'0')+' left':'Stopped · events expire after 5 min';
      stop.hidden=!left;
      if(live){
        share.hidden=!left||(!live.active&&!live.offered);
        share.textContent=live.active?'End sharing':'Share live';
        shared.textContent=live.active?'Sharing new events · '+live.seconds+' s left':
          live.offered?'Share new operations for up to five minutes with the reader you chose at launch.':live.note;
        shared.hidden=!shared.textContent;
      }
      if(expiry)valid();
      if(seen!==store.version)update();
    };
    refresh(false);
  }
  addEventListener('pagehide',shutdown);
  return {store,mount,hide};
}
