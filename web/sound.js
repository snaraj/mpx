import {explain,settingsHelp,sectionsHelp,tuningHelp,bandHelp,iconHelp} from './guide.js';
import {diagnostics} from './diagnostics.js';
import {rack,response,compareLevels} from './dsp.js';
import {flat,frequencies,profiles,validate} from './profiles.js';
import {icons,picture,choose,available} from './icons.js';

const node=(tag,text,cls)=>{
  const n=document.createElement(tag);
  if(text!=null)n.textContent=text;
  if(cls)n.className=cls;
  return n;
};
function identified(n,id){
  n.id=id;
  return n;
}
function button(title,action,id){
  const b=node('button',title);
  b.type='button';
  if(id)b.id=id;
  b.onclick=action;
  return b;
}
function select(label,items,value,change){
  const control=node('select');
  control.setAttribute('aria-label',label);
  for(const [v,title] of items)control.add(new Option(title,v));
  control.value=value;
  control.onchange=()=>change(control.value);
  return control;
}
const signed=n=>(n>0?'+':'')+Number(n.toFixed(1));
const hz=n=>n>=1000?Number((n/1000).toFixed(2))+'k':String(n);
const param=(type,hz,gain=0,q=0.7)=>({type,hz,gain,q,active:true});
const tastes=[
  ['flat','Flat',{}],
  ['warm','Warm',{bands:frequencies.map(f=>f<=160?1.5:f>=5000?-1:0)}],
  ['focus','Vocal focus',{filters:[param('peaking',260,-1.5),param('peaking',2500,2,0.9)]}],
  ['low','Deep bass',{filters:[param('lowshelf',95,3.5)]}],
  ['air','Air',{filters:[param('highshelf',8500,2.5)]}],
  ['phones','Headphones',{crossfeed:28}],
  ['late','Late night',{dynamics:true,threshold:-26,ratio:3,attack:8,release:240,guard:true}]
];
const modes=[['stereo','Stereo'],['mono','Mono sum'],['swap','Swap left and right'],
  ['left','Left only'],['right','Right only'],['side','Side signal']];
const types=[['peaking','Bell'],['lowshelf','Low shelf'],['highshelf','High shelf'],
  ['highpass','High pass'],['lowpass','Low pass'],['notch','Notch']];

// A metering tap is created only while the dialog is open. Nothing downstream
// of these analysers goes to a destination or storage.
function tap(line){
  const {ctx,target}=line;
  if(!ctx.createAnalyser||!ctx.createChannelSplitter)return;
  const splitter=ctx.createChannelSplitter(2);
  const channels=[0,1].map(i=>{
    const a=ctx.createAnalyser();
    a.fftSize=2048;
    splitter.connect(a,i);
    return a;
  });
  target.connect(splitter);
  const waves=channels.map(a=>new Float32Array(a.fftSize));
  const bins=new Float32Array(channels[0].frequencyBinCount);
  return {
    line,
    close(){try{target.disconnect(splitter);splitter.disconnect();}catch{}},
    read(){
      channels.forEach((a,i)=>a.getFloatTimeDomainData(waves[i]));
      const [l,r]=waves;
      let peak=0,left=0,right=0,cross=0;
      for(let i=0;i<l.length;i++){
        peak=Math.max(peak,Math.abs(l[i]),Math.abs(r[i]));
        left+=l[i]*l[i];right+=r[i]*r[i];cross+=l[i]*r[i];
      }
      channels[0].getFloatFrequencyData(bins);
      return {peak,rms:Math.sqrt((left+right)/(2*l.length)),corr:left&&right?cross/Math.sqrt(left*right):null,bins};
    }
  };
}


// Read bounded, clock-aligned history from the input without changing its
// output. A stalled UI must never fill a missing region with copied samples.
async function measureInput(line,a,b,valid){
  const {ctx,source}=line,rate=ctx.sampleRate;
  if(!Number.isInteger(rate)||rate<8000||rate>192000)throw Error('Unsupported sample rate.');
  const total=rate*3,n=32768,temp=new Float32Array(n);
  const channels=[new Float32Array(total),new Float32Array(total)];
  const stereo=ctx.createGain(),split=ctx.createChannelSplitter(2);
  stereo.channelCount=2;stereo.channelCountMode='explicit';
  stereo.connect(split);
  const analysers=channels.map((_,i)=>{
    const node=ctx.createAnalyser();
    node.fftSize=n;split.connect(node,i);
    return node;
  });
  try{
    source.connect(stereo);
    let cursor=Math.round(ctx.currentTime*rate),offset=0;
    const deadline=performance.now()+5500;
    while(offset<total){
      await new Promise(resolve=>setTimeout(resolve,50));
      if(!valid()||performance.now()>deadline||ctx.state!=='running')throw Error('Playback interrupted.');
      const end=Math.round(ctx.currentTime*rate),delta=end-cursor;
      if(delta<0||delta>n)throw Error('Playback timing changed. Try again.');
      if(!delta)continue;
      const take=Math.min(delta,total-offset);
      for(let i=0;i<2;i++){
        analysers[i].getFloatTimeDomainData(temp);
        channels[i].set(temp.subarray(n-delta,n-delta+take),offset);
      }
      cursor=end;offset+=take;
    }
  }finally{
    try{source.disconnect(stereo);}catch{}
    stereo.disconnect();split.disconnect();
  }
  return compareLevels(channels,rate,a,b,valid);
}

export function listening(audio,report=()=>{},journal=null,insights=null){
  const entry=document.getElementById('settings');
  const storage=profiles(),data=storage.read(),current=()=>data[data.slot];
  let active,legacy,unavailable=false,storageWarning=false;
  let resumeTicket=0,resumeTimer,blocked=false;
  let tab='Equalizer',fine=false,undo=[],redo=[],writeTimer,preview,reviewedRate,frame=0,meter,hold=0;
  let lastTime=0,chartReading,refresh=()=>{};
  const sheet=identified(node('dialog'),'soundSheet');
  sheet.setAttribute('aria-labelledby','soundHeading');
  const head=node('div',null,'snd-head'),toolbar=node('div',null,'snd-tools');
  const title=identified(node('h2','Settings'),'soundHeading');
  const info=node('div',null,'snd-info');
  const power=identified(node('input'),'soundPower');
  power.type='checkbox';
  const enable=node('label',null,'snd-enable');
  enable.append(power,'Processing');
  const close=button('×',()=>sheet.close(),'soundClose');
  close.setAttribute('aria-label','Close settings');
  const help=button('Help',null,'soundHelp');
  help.setAttribute('aria-haspopup','dialog');
  explain(help,'Settings help','Read about every control on this tab without making any changes.');
  explain(enable,'Processing','Apply this profile to supported playback on this device. Most sound adjustments turn this on.',
    'Bypass the profile and keep your settings for later. The graph still previews the EQ.');
  explain(close,'Close settings','Return to the player and keep your changes.');
  head.append(title,enable,help,close);
  const tabs=identified(node('div'),'soundTabs'),body=identified(node('div'),'soundBody');
  const foot=node('div',null,'snd-foot'),status=node('div',null,'snd-message');
  status.setAttribute('role','status');
  const chart=node('canvas');
  chart.setAttribute('role','img');
  const graph=node('div',null,'snd-graph');
  const legend=node('div',null,'snd-legend');
  const caption=node('span'),levels=button('',()=>{hold=0;});
  explain(chart,'EQ preview','The line shows gain by frequency, from bass on the left to treble on the right. Bars show live left-channel energy. The line excludes effects and compression.');
  explain(caption,'EQ level','Shows the effective preamp and estimated EQ peak. Corrections above half the playback sample rate are skipped.');
  explain(levels,'Output meters','Peak holds the highest sampled level. RMS shows average signal strength. The r value measures how closely the channels match, from −1 for opposite to +1 for identical. Select to reset Peak.');
  explain(info,'Playback path','Check which signal path and sample rate are in use. Bypass means the profile is inactive. A preview uses an estimated rate until playback starts.');
  legend.append(caption,levels);
  graph.append(chart,legend);
  sheet.append(head,toolbar,graph,tabs,body,foot);
  const guide=settingsHelp(sheet,help);
  const selected=()=>active||(!audio.paused?legacy:null);
  const rate=()=>selected()?.ctx.sampleRate||48000;
  const note=(message='')=>{
    status.textContent=message||(storage.conflict?'Settings changed in another window. Export this profile before reloading.':
      storageWarning?'Storage unavailable. Changes last for this window only.':'');
  };
  const refreshPath=()=>{
    const line=selected();
    if(!active&&blocked){info.textContent='Audio paused · press Play to retry';return;}
    info.textContent=line?(line===legacy?'Media':'FLAC')+' · '+hz(line.ctx.sampleRate)+'Hz · '+(current().enabled?'Processing':'Bypass'):
      !audio.paused&&(unavailable||location.protocol==='mpx:')?'System playback · bypass':
      'This player · 48 kHz preview';
    if(pairing&&line)info.textContent=(line===legacy?'Media':'FLAC')+' · '+hz(line.ctx.sampleRate)+'Hz · Matched '+data.slot+' '+signed(pairing[data.slot])+' dB';
    if((line?.failed||!line&&unavailable)&&effective().enabled)info.textContent='Processing unavailable · bypass';
  };
  function stopMeter(){meter?.close();meter=null;hold=0;}
  function watch(){
    stopMeter();
    if(sheet.open&&selected())try{meter=tap(selected());}catch{}
    refreshPath();
    if(sheet.open)paint();
  }
  // Each path owns one stable input. Flush history on a real discontinuity,
  // never between adjacent tracks on the same clock.
  function create(ctx,target,source=ctx.createGain()){
    const line={ctx,target,source,r:null,failed:false};
    const fail=()=>{line.failed=true;refreshPath();};
    line.disconnect=()=>{
      if(meter?.line===line)stopMeter();
      source.disconnect();
      line.r?.close();
      line.r=null;
      line.connected=false;
    };
    line.reset=()=>{
      line.disconnect();
      line.failed=false;
      try{
        line.r=rack(ctx,target,effective(),fail);
        source.connect(line.r.input);
      }catch{
        line.r?.close();line.r=null;
        source.connect(target);fail();
      }
      line.connected=true;
    };
    line.reset();
    return line;
  }
  function route(ctx,target,supplying=()=>true){
    const line=active=create(ctx,target);
    line.supplying=supplying;
    watch();
    return {input:line.source,
      interrupted(){if(active===line)++reading;},
      reset(){line.reset();watch();},
      silence(){line.disconnect();},
      close(){line.disconnect();if(active===line){active=null;watch();}}
    };
  }
  // Browser media elements may be captured only once. A custom-scheme
  // AVFoundation track stays on its existing output to avoid a silent source.
  let mediaUntil=Infinity;
  function gate(primed=false){
    if(!legacy)return;
    const {target,ctx}=legacy,now=ctx.currentTime;
    const left=mediaUntil-performance.now()/1000;
    const level=target.gain;
    level.cancelScheduledValues(now);
    level.setValueAtTime((primed===true||!audio.paused)&&!audio.muted&&audio.volume!==0&&left>0?1:0,now);
    if(left>0&&Number.isFinite(left))level.setValueAtTime(0,now+left);
  }
  function lease(seconds){
    mediaUntil=performance.now()/1000+Math.max(0,seconds);
    gate();
  }
  function silence(){
    ++resumeTicket;
    clearTimeout(resumeTimer);
    if(legacy){
      const {ctx,target}=legacy;
      target.gain.cancelScheduledValues(ctx.currentTime);
      target.gain.setValueAtTime(0,ctx.currentTime);
      legacy.disconnect();
    }
  }
  function pause(){silence();audio.pause();}
  function resumeMedia(){
    // A captured element cannot be detached and played dry. Stop its clock
    // on failure. A stale resume must never pause a later playback request.
    clearTimeout(resumeTimer);
    const ticket=++resumeTicket;
    blocked=false;
    const stopped=()=>{
      if(ticket!==resumeTicket||active)return;
      blocked=true;
      pause();
      watch();
      report('Audio paused. Press Play to retry.');
    };
    const check=()=>{
      if(ticket!==resumeTicket)return;
      clearTimeout(resumeTimer);
      if(legacy.ctx.state!=='running')stopped();
      else refreshPath();
    };
    resumeTimer=setTimeout(check,2000);
    try{legacy.ctx.resume().then(check,stopped);}
    catch{queueMicrotask(stopped);}
  }
  function media(prepare=false){
    if(location.protocol==='mpx:'||(!prepare&&!effective().enabled&&!legacy))return;
    if(typeof AudioContext!=='function'){unavailable=true;refreshPath();return;}
    // Capture and connect before play(), even if resume() is still pending.
    // Never let completion of an old resume re-arm an interrupted source.
    let ctx;
    try{
      if(!legacy){
        ctx=new AudioContext();
        const target=ctx.createGain();
        target.gain.value=0;
        target.connect(ctx.destination);
        legacy=create(ctx,target,ctx.createMediaElementSource(audio));
      }else if(!legacy.connected)legacy.reset();
      unavailable=false;
      gate(true);
      resumeMedia();
      if(!audio.paused)watch();
    }catch{
      unavailable=true;
      if(ctx&&legacy?.ctx!==ctx)ctx.close().catch(()=>{});
      refreshPath();
    }
  }
  audio.addEventListener('playing',()=>{
    if(audio.paused||audio.ended)return;
    if(legacy&&!legacy.connected)legacy.reset();
    gate();watch();
  });
  for(const name of ['pause','ended','emptied'])audio.addEventListener(name,()=>{
    if(audio.paused||audio.ended){silence();watch();}
  });
  audio.addEventListener('seeking',()=>{if(legacy&&!audio.paused){legacy.reset();gate();watch();}});
  audio.addEventListener('volumechange',gate);
  audio.addEventListener('waiting',()=>{if(selected()===legacy)++reading;});
  function persist(){
    clearTimeout(writeTimer);
    writeTimer=null;
    storageWarning=!storage.write(data);
    if(storageWarning)note();
  }
  addEventListener('pagehide',()=>{if(writeTimer)persist();stopMeter();silence();});
  function apply(){
    if(!active&&!audio.paused&&!legacy?.connected)media(!!pairing);
    for(const line of [active,legacy]){
      if(!line?.r)continue;
      try{line.r.update(effective());line.failed=false;}
      catch{line.failed=true;try{line.r.update(flat());}catch{line.disconnect();line.source.connect(line.target);}}
    }
    clearTimeout(writeTimer);
    writeTimer=setTimeout(persist,140);
    power.checked=current().enabled;
    entry.classList.toggle('snd-on',power.checked||!!pairing);
    refreshPath();paint();refresh();note();
  }
  const snapshot=()=>JSON.stringify(data);
  function remember(){
    const text=snapshot();
    if(undo.at(-1)!==text){undo.push(text);if(undo.length>40)undo.shift();}
    redo=[];
  }
  function edit(fn,{enable=true,rebuild=false,record=true}={}){
    if(record)remember();
    const before=pairing&&pairKey();
    fn(current());
    if(enable)current().enabled=true;
    if(pairing&&before!==pairKey())pairing=null;
    preview=null;
    if(rebuild||tab==='Compare')render();
    else if(tab==='Presets')body.querySelector('textarea')?.oninput?.();
    apply();
  }
  function step(from,to){
    if(!from.length)return;
    to.push(snapshot());
    const before=pairing&&pairKey();
    Object.assign(data,JSON.parse(from.pop()));
    if(pairing&&before!==pairKey())pairing=null;
    preview=null;
    render();apply();
  }
  function replace(value){
    edit(()=>{data[data.slot]=validate(value);},{rebuild:true,enable:false});
  }
  power.onchange=()=>edit(p=>{p.enabled=power.checked;},{enable:false});
  entry.classList.toggle('snd-on',current().enabled);
  function controls(){
    const preset=identified(select('Listening preset',[['','Presets'],...tastes.map(t=>t.slice(0,2)),
      ...data.presets.map(({name},i)=>['user'+i,name])],'',key=>{
      if(key.startsWith('user'))replace(data.presets[Number(key.slice(4))].profile);
      else if(key){
        const t=tastes.find(t=>t[0]===key);
        replace({...flat(),...t[2],enabled:true});
      }
    }),'soundPreset');
    explain(preset,'Listening preset','Replace the active A or B profile. Built-in presets turn processing on. A saved preset restores its own processing state. Undo restores the previous sound.');
    function chosenPreset(){
      const same=p=>JSON.stringify(validate(p))===JSON.stringify(validate(current()));
      const k=data.presets.findIndex(item=>same(item.profile));
      if(k>=0)return 'user'+k;
      return tastes.find(([,name,settings])=>same({...flat(),...settings,enabled:true}))?.[0]||'';
    }
    const slots=['A','B'].map(slot=>{
      const b=button(slot,()=>{
        if(data.slot!==slot)edit(()=>{data.slot=slot;},{enable:false,rebuild:true});
        document.getElementById('sound'+slot).focus({preventScroll:true});
      },'sound'+slot);
      explain(b,'Profile '+slot,'Switch to '+slot+' and hear its settings. The other profile stays unchanged, so you can compare the two.');
      b.setAttribute('aria-pressed',String(slot===data.slot));
      return b;
    });
    const back=button('Undo',()=>step(undo,redo)),ahead=button('Redo',()=>step(redo,undo));
    const reset=button('Reset',()=>replace(flat()),'soundReset');
    explain(back,'Undo','Reverse the last settings change in this window. Available after your first edit.');
    explain(ahead,'Redo','Restore a change you just undid. A new edit clears the redo list.');
    explain(reset,'Reset profile','Clear the active profile and turn processing off. Your other profile and saved presets stay intact.');
    refresh=()=>{
      back.disabled=!undo.length;ahead.disabled=!redo.length;
      preset.value=chosenPreset();
      preset.options[0].textContent=current().enabled?'Custom':'Bypass';
    };
    toolbar.replaceChildren(preset,...slots,back,ahead,reset);
    refresh();
  }

  function slider(title,value,min,max,step,change,unit='',id=''){
    const box=node('label',null,'snd-slider'),caption=node('span',title),range=node('input'),number=node('input');
    range.type='range';number.type='number';
    if(id)range.id=id;
    for(const n of [range,number]){
      n.min=min;n.max=max;n.step=step;n.value=value;
      n.setAttribute('aria-label',title+(n===number?' value':'')+(unit?' in '+unit:''));
    }
    let drag=false;
    range.oninput=()=>{
      const v=Number(range.value);number.value=v;
      edit(p=>change(v,p),{record:!drag});drag=true;
    };
    range.onchange=()=>{drag=false;};
    number.onchange=()=>{
      const v=number.valueAsNumber;
      if(!Number.isFinite(v)||v<min||v>max){number.value=range.value;return;}
      range.value=v;number.value=range.value;edit(p=>change(Number(range.value),p));
    };
    box.append(caption,range,number,node('small',unit));
    return box;
  }
  function property(key,title,min,max,step,unit='',id=''){
    const box=slider(title,current()[key],min,max,step,(v,p)=>p[key]=v,unit,id);
    const name=({chorus:'Chorus mix',echo:'Echo mix',speed:'Chorus rate',delay:'Echo delay'})[key]||title;
    return explain(box,name,...tuningHelp[key]);
  }
  function checkbox(title,key,rerender=false){
    const label=node('label',null,'snd-check'),check=node('input');
    check.type='checkbox';check.checked=current()[key];
    check.onchange=()=>edit(p=>p[key]=check.checked,{rebuild:rerender});
    label.append(check,title);
    return explain(label,title,...tuningHelp[key]);
  }
  function row(...children){
    const line=node('div',null,'snd-row');line.append(...children);return line;
  }
  const hint=text=>node('p',text,'snd-hint');
  function eq(){
    const group=node('div',null,'snd-eq'+(fine?' fine':''));
    const pick=button(fine?'10 groups':'31 bands',()=>{fine=!fine;render();});
    const clear=button('Flatten EQ',()=>edit(p=>p.bands.fill(0),{rebuild:true}));
    explain(pick,fine?'10 groups':'31 bands',fine?
      'Show ten broad faders. Switching keeps your edits. Moving a group sets every band in that group to the same gain.':
      'Adjust each of 31 frequencies independently. Switching views keeps your existing settings.');
    explain(clear,'Flatten EQ','Set every graphic EQ band to 0 dB. The preamp, parametric filters and effects keep their settings.');
    body.append(row(checkbox('Auto headroom','auto'),pick,clear),
      property('preamp','Preamp',-24,12,0.1,'dB','soundPreamp'));
    const ids=fine?frequencies.map((_,i)=>i):[2,5,8,11,14,17,20,23,26,29];
    for(const i of ids){
      const f=frequencies[i],label=node('label',null,'snd-band');
      const range=node('input'),value=node('span',signed(current().bands[i]));
      range.type='range';range.min=-12;range.max=12;range.step=0.1;range.value=current().bands[i];
      range.dataset.band=f;
      range.setAttribute('aria-label',(fine?'Band ':'Group ')+f+' Hz gain in dB');
      const start=fine?i:i===2?0:i-1,end=fine?i:i+1;
      const freq=node('b',hz(f));
      explain(label,(fine?String(f):frequencies[start]+'–'+frequencies[end])+' Hz'+(fine?'':' group'),bandHelp(f));
      function set(v,save=true){
        value.textContent=signed(v);
        edit(p=>p.bands.fill(v,start,end+1),{record:save});
      }
      let moving=false;
      range.oninput=()=>{set(Number(range.value),!moving);moving=true;};
      range.onchange=()=>{moving=false;};
      range.ondblclick=()=>{range.value=0;set(0);};
      const track=node('span',null,'snd-track');
      track.append(range);
      label.append(value,track,freq);group.append(label);
    }
    body.append(group,hint(fine?'Third-octave centers in Hz. Each fader moves independently.':
      'Each fader adjusts a group of nearby bands. Choose 31 bands to fine-tune individual frequencies.'));
  }
  function filters(){
    const add=button('Add filter',()=>{
      edit(p=>p.filters.push(param('peaking',1000,0,1)),{rebuild:true});
      body.querySelector('.snd-filter:last-child select')?.focus();
    },'soundAdd');
    explain(add,'Add filter','Start with a neutral bell at 1 kHz. Adjust its frequency, gain and width. Each profile can use up to 12 filters.');
    add.disabled=current().filters.length>=12;
    body.append(row(node('strong','Parametric EQ'),add),
      hint('Set the frequency, gain and width of each filter. A higher Q narrows a bell or notch and adds resonance to shelves.'));
    current().filters.forEach((f,i)=>{
      const section=node('section',null,'snd-filter');
      const toggle=node('input');toggle.type='checkbox';toggle.checked=f.active;
      toggle.setAttribute('aria-label','Enable filter '+(i+1));
      toggle.onchange=()=>edit(()=>f.active=toggle.checked);
      const type=select('Filter '+(i+1)+' type',types,f.type,v=>edit(()=>f.type=v,{rebuild:true}));
      const remove=button('Remove',()=>edit(p=>p.filters.splice(i,1),{rebuild:true}));
      const prefix='Filter '+(i+1)+' · ';
      const shape=types.find(([key])=>key===f.type)[1];
      const shelf=f.type.endsWith('shelf'),narrow=f.type==='notch'||f.type==='peaking';
      explain(toggle,'Filter '+(i+1),'Include this '+shape.toLowerCase()+' filter in the profile.','Skip this filter and keep its settings.');
      explain(type,prefix+shape,'A bell shapes one region. Shelves change bass or treble. High pass cuts lows, low pass cuts highs and a notch removes a narrow band.');
      explain(remove,prefix+'Remove','Delete this filter from the active profile. Turn it off instead to keep its settings.');
      const tune=(box,title,description)=>explain(box,prefix+title,description);
      section.append(row(toggle,node('b',String(i+1)),type,remove),
        tune(slider('Frequency',f.hz,10,22000,1,v=>f.hz=v,'Hz'),'Frequency',narrow?
          'Move the center of the affected region. Lower frequencies target bass and higher ones target treble.':
          'Set the transition frequency where the '+shape.toLowerCase()+' starts changing the level.'));
      if(['peaking','lowshelf','highshelf'].includes(f.type))
        section.append(tune(slider('Gain',f.gain,-18,18,0.1,v=>f.gain=v,'dB'),'Gain',
          'Boost or cut the selected frequencies. At 0 dB this filter leaves the signal unchanged.'));
      section.append(tune(slider('Q',f.q,0.1,18,0.01,v=>f.q=v),'Q',narrow?
        'Higher Q targets a narrower range. Lower Q spreads the change over more frequencies.':
        'Higher Q adds resonance near the '+(shelf?'shelf transition':'cutoff')+'. Lower Q smooths the transition.'));
      body.append(section);
    });
  }
  function stereo(){
    const mode=select('Channel mode',modes,current().mode,v=>edit(p=>p.mode=v));
    explain(mode,'Channel mode','Stereo preserves left and right. Mono combines them. Swap reverses them. Left or Right sends one channel to both ears. Side isolates the difference.');
    body.append(row(node('strong','Monitor'),mode),
      property('balance','Balance',-100,100,1,'%'),property('width','Stereo width',0,200,1,'%'),
      property('crossfeed','Crossfeed',0,100,1,'%'),
      hint('Use mono to check a mix on a single speaker. Side isolates differences between channels. Crossfeed blends filtered sound from the opposite ear for headphones.'));
  }
  function dynamics(){
    body.append(row(checkbox('Compressor','dynamics',true),checkbox('Soft clip','guard')));
    if(current().dynamics)body.append(property('threshold','Threshold',-60,0,1,'dB'),
      property('ratio','Ratio',1,20,0.1,':1'),property('attack','Attack',0,200,1,'ms'),
      property('release','Release',10,1000,1,'ms'));
    body.append(hint('Compression reduces level differences above the threshold and can add latency. Soft clipping rounds loud peaks and changes the sound. Leave both off for transparent playback.'));
  }
  function effects(){
    body.append(node('strong','Chorus'),property('chorus','Mix',0,50,1,'%'),
      property('speed','Rate',0.1,5,0.1,'Hz'),node('strong','Echo'),
      property('echo','Mix',0,50,1,'%'),property('delay','Delay',10,600,1,'ms'),
      hint('Set the mix to zero to bypass each effect. Changes affect only this listening session and its saved profile.'));
  }
  function presets(){
    const name=identified(node('input'),'soundPresetName');
    name.type='text';name.placeholder='Preset name';name.maxLength=64;name.setAttribute('aria-label','Preset name');
    const save=button('Save preset',()=>{
      const value=name.value.trim();
      if(!value||/[\x00-\x1f\x7f-\x9f\u2028-\u202e\u2066-\u2069\ud800-\udfff]/u.test(value))return note('Choose a valid name.');
      if(data.presets.some(n=>n.name.toLowerCase()===value.toLowerCase()))return note('Choose a different name.');
      if(data.presets.length>=16)return note('Remove a preset to save another.');
      edit(()=>data.presets.push({name:value,profile:validate(current())}),{enable:false,rebuild:true});
      persist();if(!storageWarning)note('Saved on this device.');
    },'soundSave');
    const other=data.slot==='A'?'B':'A';
    const copy=button('Copy '+data.slot+' to '+other,()=>edit(()=>data[other]=validate(current()),{enable:false}));
    explain(name,'Preset name','Give this sound a unique name of up to 64 characters so you can find it in the preset menu.');
    explain(save,'Save preset','Save a copy of this profile under its new name on this device. There is room for 16 presets.');
    explain(copy,'Copy profile','Replace '+other+' with the current settings from '+data.slot+'. You can then edit either profile independently.');
    body.append(row(name,save),row(node('strong','Compare profiles'),copy));
    for(const [i,v] of data.presets.entries()){
      const load=button(v.name,()=>replace(v.profile));
      const remove=button('Remove',()=>edit(()=>data.presets.splice(i,1),{enable:false,rebuild:true}));
      body.append(row(explain(load,'Load preset','Replace the active profile with “'+v.name+'”. The saved copy stays unchanged.'),
        explain(remove,'Remove preset','Delete “'+v.name+'” from this device’s saved presets. Your A and B settings stay intact.')));
    }
    const field=node('textarea');
    field.placeholder='Paste MPX JSON or Equalizer APO filter text';
    field.setAttribute('aria-label','Preset text');field.maxLength=65537;field.spellcheck=false;
    const summary=node('p',null,'snd-hint');
    const confirm=button('Apply to '+data.slot,()=>{
      // A playing, unprocessed element has no context yet. Connect the
      // existing profile first so the import is checked on the real clock.
      if(preview?.enabled&&!audio.paused&&!active&&!legacy&&location.protocol!=='mpx:'){
        media(true);
        if(!legacy){
          cancel();
          summary.textContent='Audio processing unavailable. Pause and review the import again.';
          return;
        }
      }
      if(preview&&reviewedRate!==rate()){
        cancel();
        summary.textContent='Playback sample rate changed. Review the import again.';
        return;
      }
      if(preview)replace(preview);
    });
    const cancel=()=>{preview=null;confirm.disabled=true;summary.textContent='';};
    cancel();field.oninput=cancel;
    const review=button('Review import',()=>{
      cancel();
      try{
        preview=storage.decode(field.value);
        const p=preview;
        reviewedRate=rate();
        const check=response(p,reviewedRate,[]);
        summary.textContent=(p.enabled?'On':'Bypassed')+' · '+signed(p.preamp)+' dB preamp · '+p.bands.filter(Boolean).length+
          ' adjusted bands · '+p.filters.length+' filters · '+p.mode+' · '+p.width+'% width · '+p.crossfeed+'% crossfeed'+
          (p.dynamics?' · Compressor':'')+(p.guard?' · Soft clip':'')+(p.echo?' · Echo':'')+(p.chorus?' · Chorus':'')+
          ' · EQ peak estimate '+signed(check.peak)+' dB.'+(check.limited?' MPX will reduce gain to cap the EQ boost at 12 dB.':'')+
          (skipped(p)?' '+skipped(p)+' corrections exceed the current playback bandwidth and will be skipped.':'');
        confirm.disabled=false;
      }catch(e){summary.textContent=e.message;}
    });
    const out=button('Export text',()=>{
      cancel();field.value=storage.encode(current());field.focus();field.select();
      summary.textContent='Selected the current profile. Copy this text to keep or transfer it.';
    });
    explain(field,'Preset text','Paste MPX profile text or supported Equalizer APO filters here. Pasting alone leaves your sound unchanged.');
    explain(review,'Review import','Check the text and preview the expected EQ peak before changing this profile.');
    explain(confirm,'Apply to '+data.slot,'Replace profile '+data.slot+' with the reviewed settings. Review valid text first and start at low volume.');
    explain(out,'Export text','Replace the text in the box with your active profile and select it so you can copy it.');
    body.append(hint('Profiles stay in this player. Review imported settings at a low listening level.'),field,row(review,confirm,out),summary);
  }
  // Trims stay outside the saved profile format. A matched dry slot uses
  // only the output trim. Its stored filters are never turned on by matching.
  let pairing=null,reading=0,suggestion=null;
  const pairKey=()=>JSON.stringify([data.A,data.B]);
  function effective(){
    const p=current(),db=pairing?.[data.slot];
    return db<0?{...(p.enabled?p:flat()),enabled:true,matchDb:db}:p;
  }
  function compare(){
    const msg=identified(hint(''),'soundMatchResult');
    msg.setAttribute('role','status');
    const comparisonStatus=()=>{
      if(pairing)return 'Trim active in this window. A '+signed(pairing.A)+' dB · B '+signed(pairing.B)+' dB.';
      return 'Listen to the same passage through A and B at similar levels.';
    };
    const measure=button('Measure 3 seconds',async()=>{
      if(!active&&!audio.paused&&!legacy&&location.protocol!=='mpx:')media(true);
      const line=selected();
      if(!line?.connected||line.failed||line.ctx.state!=='running'||transport.getAttribute('aria-label')!=='Pause'){
        msg.textContent='Start playback on this device with a supported audio path.';return;
      }
      const ticket=++reading,signature=pairKey(),rack=line.r;
      const valid=()=>ticket===reading&&sheet.open&&msg.isConnected&&line===selected()&&
        (line===legacy?!audio.seeking&&audio.readyState>=2:line.supplying())&&
        line.connected&&line.r===rack&&!line.failed&&line.ctx.state==='running'&&signature===pairKey()&&
        transport.getAttribute('aria-label')==='Pause'&&!document.hidden;
      measure.disabled=true;
      accept.hidden=true;suggestion=null;
      msg.textContent='Measuring both profiles on the same passage…';
      try{
        const result=await measureInput(line,data.A,data.B,valid);
        if(!valid())throw Error('Playback interrupted.');
        const difference=Math.abs(result.A-result.B),louder=result.A<0?'A':'B';
        if(difference<.05){msg.textContent='Already within 0.05 dB. No adjustment needed.';return;}
        suggestion={result,signature,rate:line.ctx.sampleRate,valid};
        msg.textContent=louder+' measured '+signed(difference)+' dB louder. Only '+louder+' will be reduced.';
        accept.textContent='Match '+louder+' · '+signed(result[louder])+' dB';
        accept.hidden=false;
      }catch(e){
        msg.textContent=e.name==='Error'?e.message:'Measurement unavailable on this audio path.';
      }finally{measure.disabled=false;}
    },'soundMeasure');
    const accept=button('Match',()=>{
      if(!suggestion?.valid()||suggestion.signature!==pairKey()||selected()?.ctx.sampleRate!==suggestion.rate){
        accept.hidden=true;msg.textContent='Playback changed. Measure again.';return;
      }
      pairing=suggestion.result;
      suggestion=null;render();apply();
    },'soundMatch');
    accept.hidden=true;
    const clear=button('Clear match',()=>{pairing=null;render();apply();},'soundUnmatch');
    explain(measure,'Measure 3 seconds','Compare both profiles using the same three seconds of local playback. You can review the suggested level change before applying it.');
    explain(accept,'Match levels','Temporarily lower the louder profile so you can compare tone at similar volumes. Saved settings stay unchanged.');
    explain(clear,'Clear match','Remove the temporary reduction. Lower your volume first because the louder profile will return to its original level.');
    clear.hidden=!pairing;measure.hidden=!!pairing;
    msg.textContent=comparisonStatus();
    body.append(row(node('strong','Level match'),measure,accept,clear),msg,
      hint('Pick different profiles in A and B. Measure a steady section, then confirm the trim. The estimate uses K-weighted energy over three seconds, without album loudness gating.'),
      hint('The trim follows A or B until you edit a profile, clear the match or reload. Lower the volume before clearing a large trim.'));
  }
  let deviceObserver;
  function devices(){
    deviceObserver=new AbortController();
    const key='mpx.controls.v1',box=node('label',null,'snd-check'),check=identified(node('input'),'soundCar');
    check.type='checkbox';
    const message=hint('');
    const sync=()=>{
      try{check.disabled=!navigator.mediaSession;check.checked=localStorage.getItem(key)==='1';}
      catch{check.disabled=true;check.checked=false;}
      message.textContent=!navigator.mediaSession?'This player has no browser media session.':
        check.disabled?'Storage unavailable.':check.checked?'System controls enabled on this device.':'System controls are off.';
    };
    window.addEventListener('storage',sync,{signal:deviceObserver.signal});
    check.onchange=()=>{
      try{localStorage.setItem(key,check.checked?'1':'0');window.dispatchEvent(new Event('mpxcontrolschange'));sync();}
      catch{sync();message.textContent='Unable to save this preference.';}
    };
    sync();
    box.append(check,'System playback controls');
    explain(box,'System playback controls','Share track details and controls with the operating system, including supported car and lock screens. Others may see your music.',
      'Stop MPX from sending these controls and details. Availability depends on browser support and local storage.');
    body.append(row(node('strong','Lock screen and connected audio')),box,message,
      hint('Let this player share track details and controls with the operating system, including compatible headsets and car displays. Others may see what you play.'),
      hint('Use the system audio output selector to connect a speaker or car. Available actions depend on the device and browser. Set up before driving.'));
  }
  function icon(){
    deviceObserver=new AbortController();
    const {signal}=deviceObserver,native=location.protocol==='mpx:';
    const group=node('fieldset',null,'snd-icons'),message=hint('');
    message.setAttribute('role','status');
    group.append(node('legend','App icon'));
    const choices=Object.entries(icons).map(([name,label])=>{
      const box=node('label'),input=node('input'),caption=node('span');
      const [anywhere,mac=anywhere]=iconHelp[name];
      input.type='radio';input.name='icon';input.value=name;
      input.onchange=()=>sync(name);
      caption.append(input,label);
      box.append(picture(name),caption);
      group.append(explain(box,label,native?mac:anywhere));
      return input;
    });
    async function sync(name){
      let used,kept=true,text=native?'The Dock shows your choice while MPX is open.':
        'Firefox and Chrome show your choice on the MPX tab. Safari keeps its own symbol.';
      try{[used,kept]=await choose(name);}
      catch{text='Cannot change the icon. Close Settings and try again.';}
      if(signal.aborted)return;
      for(const input of choices)input.checked=input.value===used;
      message.textContent=kept?text:'Storage unavailable. Your choice lasts until this window closes.';
    }
    const update=()=>sync();
    window.addEventListener('storage',update,{signal});
    window.addEventListener('focus',update,{signal});
    sync();
    body.append(group,message);
  }
  function historySettings(earlier=false){
    const log=earlier?journal.earlier():journal;
    const target=earlier?'earlier libraries at this address':'this collection';
    deviceObserver=new AbortController();
    const {signal}=deviceObserver;
    function check(label,action,id){
      const wrapper=node('label',null,'snd-check'),input=identified(node('input'),id);
      input.type='checkbox';
      input.onchange=()=>{if(!signal.aborted)log.change(action(input.checked));};
      wrapper.append(input,label);
      if(id==='historyKeep')explain(wrapper,label,
        'Save track details and listening times for this collection in this browser profile.',
        'Stop recording new intervals. Saved history stays until you clear it.');
      else explain(wrapper,'Private session',
        'Pause recording for this collection in this profile, including other open windows. The pause survives a restart.',
        'Resume recording when Keep listening history is on.');
      body.append(wrapper);
      return input;
    }
    body.append(row(node('strong',earlier?'Earlier history':'Private listening history')),
      hint(earlier?'Earlier versions kept one history for all libraries at this address. These records stay separate. You can export or clear them here.':
        'History stays on this device for this collection and browser profile. Anyone using the profile can view or export track details and listening times. Nothing syncs.'));
    const keep=earlier?null:check('Keep listening history',on=>on?'on':'off','historyKeep');
    const pause=earlier?null:check('Private session · pause until resumed',on=>on?'paused':'on','historyPause');
    const message=hint(''),warning=hint(''),tools=node('div');
    warning.setAttribute('role','alert');
    warning.hidden=true;
    message.setAttribute('role','status');
    const out=button('Export JSON',()=>confirm(false),'historyExport');
    const clear=button('Clear history',()=>confirm(true),'historyClear');
    const stats=button('View insights',analyze,'historyStats');
    explain(stats,'Listening insights','Pause recording, then explore time spent with tracks, artists, releases and genres. All calculations stay in this player.');
    explain(out,'Export JSON','Pause recording to review and save a copy of your private history in pages of up to 250 intervals.');
    explain(clear,'Clear history','Ask to erase history for '+target+' in this profile. Recording stops after you confirm.');
    let url,revision=0;
    function dismiss(){
      ++revision;
      if(url)URL.revokeObjectURL(url);
      url=null;
      tools.replaceChildren();
      if(!signal.aborted&&tools.isConnected)guide.index();
    }
    signal.addEventListener('abort',dismiss,{once:true});
    async function analyze(){
      dismiss();
      const ticket=revision;
      const valid=()=>ticket===revision&&!signal.aborted;
      tools.append(hint('Reading saved history…'));
      try{
        const result=await log.summarize(insights.createInsights,valid);
        if(!valid())return;
        tools.replaceChildren();
        const root=node('div');
        tools.append(root);
        insights.renderInsights(root,result,explain);
        tools.append(explain(button('Close insights',dismiss),'Close insights','Hide these results without changing your stored history.'));
        guide.index();
      }catch{
        if(valid())tools.replaceChildren(hint('Cannot display insights. Check local storage and try again.'));
      }
    }
    async function show(after){
      dismiss();
      const ticket=revision;
      try{
        const page=await log.exportPage(after);
        if(ticket!==revision||signal.aborted)return;
        if(!page.count){tools.append(hint('No saved intervals.'));return;}
        const text=node('textarea');
        text.setAttribute('aria-label','History JSON');
        text.readOnly=true;
        text.spellcheck=false;
        text.value=page.text;
        explain(text,'History JSON','This read-only page contains private track names, dates and listening activity.');
        const actions=row(explain(button('Select JSON',()=>{text.focus();text.select();}),'Select JSON','Select all private records on this page so you can copy them.'));
        if(location.protocol!=='mpx:'){
          const link=node('a','Save page');
          url=URL.createObjectURL(new Blob([page.text],{type:'application/json'}));
          link.href=url;link.download='mpx-history-'+page.page+'.json';
          actions.append(explain(link,'Save page','Download this page of listening history as a private JSON file.'));
        }
        if(page.next)actions.append(explain(button('Next page',()=>show(page.next)),'Next page','Replace the visible records with the next page. Save this page first if you need it.'));
        actions.append(explain(button('Close export',dismiss),'Close export','Hide your records and discard this temporary download link.'));
        tools.append(hint('Page '+page.page+' · '+page.count+' intervals'+(page.next?' · More available':' · Last page')),text,actions);
        guide.index();
      }catch{if(ticket===revision)tools.append(hint('Cannot read history. Check local storage and try again.'));}
    }
    function confirm(remove){
      dismiss();
      const ticket=revision;
      tools.append(hint(remove?'Permanently erase history for '+target+' in this profile and turn recording off? This cannot be undone.':
        'Reveal saved track details and times for '+target+' in this profile? Save each page separately, up to 250 intervals per page.'),
        row(explain(button('Cancel',dismiss),'Cancel','Return to History without clearing or revealing any saved records.'),
          explain(button(remove?'Confirm clear':'Confirm export',()=>{
            if(signal.aborted||ticket!==revision)return;
            if(!remove)return void show();
            dismiss();
            warning.hidden=true;
            log.change('clear').then(cleared=>{
              if(signal.aborted||cleared)return;
              warning.textContent='Deletion is unconfirmed. Check storage and review the current history before confirming again.';
              warning.hidden=false;
            });
          }),remove?'Confirm clear':'Confirm export',remove?
            'Erase history for '+target+' in this profile. Exported files stay on disk.':
            'Display the first page of private records so you can save or copy them.')));
      guide.index();
    }
    const stopEarlier=button('Turn off earlier recording',()=>{
      if(!signal.aborted&&earlier)log.change('off');
    });
    explain(stopEarlier,'Turn off earlier recording','Disable recording by earlier versions without clearing saved records.');
    const switchView=button(earlier?'Back to this collection':'Earlier history',()=>{
      deviceObserver.abort();
      body.replaceChildren();
      historySettings(!earlier);
      guide.index();
      body.querySelector('#historySwitch').focus();
    },'historySwitch');
    explain(switchView,switchView.textContent,earlier?'Return to this collection without moving any records.':
      'Review history from older versions that shared one history across libraries at this address.');
    body.append(message,warning);
    if(earlier){
      body.append(row(stopEarlier));
      // Retire pending confirmations and revealed records when the
      // connected collection changes, even in the older address-wide view.
      journal.watch(dismiss,signal);
    }
    body.append(row(stats,out,clear),tools,row(switchView));
    log.watch(()=>{
      dismiss();
      const {on,paused,error,changing,unavailable,changed}=log.state;
      stopEarlier.hidden=!on&&!error;
      stopEarlier.disabled=changing;
      if(unavailable){
        keep.checked=pause.checked=false;
        keep.disabled=pause.disabled=stats.disabled=out.disabled=clear.disabled=true;
        message.textContent=changed?'Collection changed. Reopen the player to use history.':
          'Recording off. Connect to a library that identifies this collection to use history.';
        return;
      }
      if(earlier){
        stats.disabled=out.disabled=changing||on||error;
        clear.disabled=changing;
        message.textContent=changing?'Updating…':error?'Storage unavailable. Turn off earlier recording to retry.':
          on?'Turn off recording in earlier versions to view these records.':'Earlier records are separate from this collection.';
        return;
      }
      // Retain the user's selected state while the disabled controls
      // wait for the committed generation. No grant exists while pending.
      if(!changing){
        keep.checked=on||paused;
        pause.checked=paused;
      }
      keep.disabled=clear.disabled=changing;
      pause.disabled=changing||error||!keep.checked;
      stats.disabled=out.disabled=changing||on||error;
      message.textContent=changing?'Updating…':error?'Recording stopped. Check storage and turn off Keep listening history to retry access without recording.':
        on?'Recording on this device. Pause to view insights or export.':paused?'Private session. Recording paused across windows.':
        'Recording off. Previously saved intervals stay here until cleared.';
    },signal);
  }
  const incident=diagnostics(entry,explain,()=>guide.index(),()=>
    document.getElementById('toggle')?.getAttribute('aria-label')==='Pause');
  const sections={Equalizer:eq,Filters:filters,Stereo:stereo,Dynamics:dynamics,Effects:effects,Presets:presets,Compare:compare,Devices:devices};
  if(journal)sections.History=historySettings;
  if(available)sections.Icon=icon;
  sections.Developer=()=>incident.mount(body);
  function render(){
    incident.hide();
    sheet.classList.toggle('diagnosing',tab==='Developer');
    deviceObserver?.abort();
    ++reading;suggestion=null;
    preview=null;
    controls();
    for(const b of tabs.children)b.setAttribute('aria-pressed',String(b.textContent===tab));
    body.replaceChildren();
    sections[tab]();
    guide.index();
    power.checked=current().enabled;
  }
  for(const title of Object.keys(sections)){
    tabs.append(explain(button(title,()=>{tab=title;render();note();}),title,sectionsHelp[title]));
  }

  function skipped(p){
    return p.filters.filter(f=>f.active&&f.hz>=rate()/2).length+
      p.bands.filter((gain,i)=>gain&&frequencies[i]>=rate()/2).length;
  }
  function paint(){
    if(!sheet.open)return;
    const freq=rate(),high=Math.min(20000,freq/2-1);
    const points=Array.from({length:192},(_,i)=>20*(high/20)**(i/191));
    const {preamp,db,peak,limited}=response(current(),freq,points);
    caption.textContent='EQ  '+signed(preamp)+' dB'+(peak>0.1?' · +'+peak.toFixed(1)+' dB peak':'')+
      (limited?' · Boost capped':'')+(skipped(current())?' · '+skipped(current())+' above range':'');
    caption.classList.toggle('over',peak>0.1);
    chart.setAttribute('aria-label','EQ curve from 20 Hz to '+high+' Hz, peak '+signed(peak)+' dB');
    chartReading={points,db};
    draw();
  }
  function draw(sample){
    if(!chartReading||!sheet.open)return;
    const {points,db}=chartReading;
    const width=chart.clientWidth,height=chart.clientHeight;
    if(!width||!height)return;
    const scale=Math.min(2,devicePixelRatio||1);
    if(chart.width!==Math.round(width*scale)||chart.height!==Math.round(height*scale)){
      chart.width=Math.round(width*scale);chart.height=Math.round(height*scale);
    }
    const c=chart.getContext('2d');
    if(!c)return;
    c.setTransform(scale,0,0,scale,0,0);
    const top=14,bottom=height-24,left=35,right=width-18,center=(top+bottom)/2;
    const x=i=>left+(right-left)*i/191,y=db=>Math.max(1,Math.min(height-19,center-db*(bottom-top)/36));
    c.clearRect(0,0,width,height);
    c.font='10px Menlo,monospace';
    c.fillStyle='#c4c6bc';
    c.textAlign='center';
    for(const f of [20,50,100,200,500,1000,2000,5000,10000,20000]){
      if(f>points.at(-1)+1||width<440&&[50,200,2000,10000].includes(f))continue;
      const col=Math.round(left+(right-left)*Math.log(f/20)/Math.log(points.at(-1)/20));
      c.fillText(hz(f),col,height-7);c.fillStyle='#383e38';c.fillRect(col,top,1,bottom-top);c.fillStyle='#c4c6bc';
    }
    for(const d of [-12,0,12]){
      c.fillStyle=d?'#383e38':'#72766d';c.fillRect(left,Math.round(y(d)),right-left,1);
      c.fillStyle='#c4c6bc';c.fillText(signed(d),18,y(d)+3);
    }
    if(sample){
      const {bins,peak,rms,corr}=sample;
      hold=Math.max(hold,peak);
      const level=v=>v>0.00001?(20*Math.log10(v)).toFixed(1):'−∞';
      levels.textContent='Peak '+level(hold)+' · RMS '+level(rms)+' · r '+(corr==null?'—':corr.toFixed(2));
      levels.classList.toggle('over',hold>=1);
      c.fillStyle='#7c9289';
      points.forEach((f,i)=>{
        const value=bins[Math.min(bins.length-1,Math.round(f*2*bins.length/rate()))];
        const h=Math.max(0,Math.min(1,(value+90)/90))*(bottom-top);
        c.fillRect(x(i),bottom-h,(right-left)/192,h);
      });
    }else if(!meter){levels.textContent='Peak — · RMS —';levels.classList.remove('over');}
    c.beginPath();
    db.forEach((v,i)=>i?c.lineTo(x(i),y(v)):c.moveTo(x(i),y(v)));
    c.strokeStyle=current().enabled?'#ff995c':'#e5ddc8';c.lineWidth=2.2;c.stroke();
    c.lineTo(right,center);c.lineTo(left,center);c.closePath();
    c.fillStyle='#ff995c36';c.fill();
  }
  function animate(now){
    if(!sheet.open)return;
    if(meter&&now-lastTime>65){
      lastTime=now;
      try{draw(meter.read());}catch{stopMeter();}
    }
    frame=requestAnimationFrame(animate);
  }
  const play=button('Play',()=>transport.click(),'soundListen');
  explain(play,'Play or pause','Use the main player without leaving Settings. Start a track in the library first if playback is unavailable.');
  const transport=document.getElementById('toggle');
  function playing(){
    play.textContent=transport.getAttribute('aria-label')==='Pause'?'Pause':'Play';
    play.disabled=transport.disabled;
  }
  const observer=new MutationObserver(playing);
  foot.append(info,status,play);
  entry.onclick=()=>{
    if(sheet.open)return;
    tab='Equalizer';
    render();
    playing();note();
    observer.observe(transport,{attributes:true,attributeFilter:['aria-label','disabled']});
    document.body.append(sheet);
    sheet.showModal();
    guide.activate();
    sheet.scrollTop=0;
    watch();
    frame=requestAnimationFrame(animate);
  };
  sheet.onclose=()=>{
    if(sheet.open)return;
    deviceObserver?.abort();
    ++reading;suggestion=null;
    incident.hide();
    guide.close();
    sheet.remove();
    cancelAnimationFrame(frame);
    stopMeter();
    observer.disconnect();
    if(writeTimer)persist();
    entry.focus({preventScroll:true});
  };
  addEventListener('resize',()=>{if(sheet.open){guide.resize();paint();}});
  return {route,media,lease,pause,volume:gate,diagnostics:incident.store,
    mediaReady:()=>!legacy||legacy.connected&&legacy.ctx.state==='running'&&!blocked};
}
