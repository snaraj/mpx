// MPX listening rack. The caller validates profiles and owns the context,
// upstream sources and downstream master (including its output lease).
const centers=[20,25,31.5,40,50,63,80,100,125,160,200,250,315,400,500,630,800,
  1000,1250,1600,2000,2500,3150,4000,5000,6300,8000,10000,12500,16000,20000];
const thirdOctave=1/(2**(1/6)-2**(-1/6));
const amplitude=db=>10**(db/20);

// A section is a ratio of quadratic polynomials in s. The bilinear transform
// s = (1-z^-1)/(k*(1+z^-1)) puts its center exactly at hz. Keeping the same
// design for rendering and display avoids browser-specific Q conventions.
function sections(p,rate){
  const result=[];
  function add(type,hz,q,gain){
    if(hz>=rate/2)return;
    const a=10**(gain/40),b=Math.sqrt(a)/q;
    // Bound the pole distance from Nyquist even for fractional input Hz.
    const k=Math.tan(Math.PI*Math.min(hz/rate,.49999));
    const put=(num,den=[1,1/q,1])=>result.push({k,num,den});
    switch(type){
      case 'peaking':if(gain)put([1,a/q,1],[1,1/(a*q),1]);break;
      case 'lowshelf':if(gain)put([a*a,a*b,a],[1,b,a]);break;
      case 'highshelf':if(gain)put([a,a*b,a*a],[a,b,1]);break;
      case 'lowpass':put([1,0,0]);break;
      case 'highpass':put([0,0,1]);break;
      case 'notch':put([1,0,1]);break;
    }
  }
  p.bands.forEach((gain,i)=>{if(gain)add('peaking',centers[i],thirdOctave,gain);});
  for(const f of p.filters)if(f.active)add(f.type,f.hz,f.q,f.gain);
  return result;
}

function coefficients([dc,linear,high],k){
  const low=dc*k*k,mid=linear*k;
  return [low+mid+high,2*(low-high),low-mid+high];
}

// Evaluate at s = j*tan(pi*f/rate)/k, avoiding cancellation at low Hz.
function power(filters,x){
  let total=1;
  for(const {k,num,den} of filters){
    const v=(x/k)**2;
    const n=(num[0]-num[2]*v)**2+num[1]*num[1]*v;
    const d=(den[0]-den[2]*v)**2+den[1]*den[1]*v;
    total*=n/d;
  }
  return total;
}

// On an interval in squared warped frequency, write u=(lo+hi*t)/(1+t)
// for t>=0. At the upper tail use u=lo*(1+t). After clearing the common
// denominator each section contributes a quadratic to each product.
// Split at every real-part zero so all coefficients are nonnegative.
function multiply(poly,degree,c,k2,lo,hi,finite){
  const scale=Math.max(k2,hi);
  const a=(c[0]*k2-c[2]*lo)/scale;
  const b=((finite?c[0]*k2:0)-c[2]*hi)/scale;
  const w=c[1]**2*k2/(scale*scale);
  const first=a*a+w*lo;
  const middle=2*a*b+w*(finite?lo+hi:hi);
  const last=b*b+(finite?w*hi:0);
  for(let i=degree;i>=0;i--){
    const v=poly[i];
    poly[i+2]+=v*last;
    poly[i+1]+=v*middle;
    poly[i]=v*first;
  }
}

// With positive denominator coefficients, the ratio of the two polynomials
// is a weighted mean of corresponding coefficient ratios. Their maximum
// bounds the entire interval, including peaks between adjacent notches.
function boost(filters){
  if(!filters.length)return 0;
  const points=new Set([0,Infinity]);
  for(const {k,num,den} of filters){
    points.add(k*k*den[0]/den[2]);
    if(num[0]&&num[2])points.add(k*k*num[0]/num[2]);
  }
  const edges=Array.from(points).sort((a,b)=>a-b);
  const n=new Float64Array(2*filters.length+1),d=new Float64Array(n.length);
  let best=1,budget=128;
  function bound(lo,hi){
    const finite=hi!==Infinity;
    // Bound the dynamic range of each factor across widely spaced bands.
    if(finite&&lo&&hi>16*lo){
      const mid=Math.sqrt(lo*hi);
      return Math.max(bound(lo,mid),bound(mid,hi));
    }
    n.fill(0);d.fill(0);
    n[0]=d[0]=1;
    let degree=0;
    for(const {num,den,k} of filters){
      multiply(n,degree,num,k*k,lo,finite?hi:lo,finite);
      multiply(d,degree,den,k*k,lo,finite?hi:lo,finite);
      degree+=2;
    }
    best=Math.max(best,n[0]/d[0],n[degree]/d[degree]);
    let upper=best;
    for(let i=1;i<degree;i++)upper=Math.max(upper,n[i]/d[i]);
    // Aim for 0.001 dB. If work is capped, keep the conservative bound.
    if(upper<=best*1.00023||!budget)return upper;
    budget--;
    const mid=finite?(lo+hi)/2:lo*2;
    return Math.max(bound(lo,mid),bound(mid,hi));
  }
  let peak=1;
  for(let i=1;i<edges.length;i++)peak=Math.max(peak,bound(edges[i-1],edges[i]));
  return 10*Math.log10(peak);
}

function equalizer(p,rate){
  const filters=sections(p,rate);
  // Stacked corrections can amplify far beyond a single control's range.
  // Cap the estimated EQ peak even for validated manual / imported profiles.
  const boostDb=boost(filters);
  const limited=!p.auto&&p.preamp+boostDb>12;
  const preamp=p.auto?p.preamp-boostDb:Math.min(p.preamp,12-boostDb);
  return {filters,preamp,limited,peak:boostDb+preamp};
}

// Always preview the enabled EQ. No matrix, dynamics or effects in the plot.
// Limit the chart to Nyquist and give exact transmission zeros a finite floor.
export function response(p,rate,frequencies){
  const {filters,preamp,limited,peak}=equalizer(p,rate);
  const db=Array.from(frequencies,hz=>{
    const x=Math.tan(Math.PI*Math.max(0,Math.min(.5,hz/rate)));
    return Math.max(-240,preamp+10*Math.log10(power(filters,x)));
  });
  return {db,preamp,limited,peak};
}

// Each stage has a structural key and (where useful) live AudioParams.
// Edits to the EQ leave delay history, LFO phase and compressor state intact.
function program(p,rate){
  const {filters,preamp}=equalizer(p,rate);
  const stereo=p.mode!=='stereo'||p.width!==100||p.balance||p.crossfeed;
  const mix=amount=>[1-amount/100,amount/100];
  const stages=[
    [tone,(filters.length||preamp)?filters:null,[amplitude(preamp)]],
    [matrix,stereo?[p.mode,p.width,p.balance,p.crossfeed]:null],
    [compress,p.dynamics,[p.threshold,p.ratio,p.attack/1000,p.release/1000]],
    [delayed,p.chorus?'chorus':null,[...mix(p.chorus),p.speed]],
    [delayed,p.echo?'echo':null,[...mix(p.echo),p.delay/1000]],
    [protect,p.guard],
    [trim,p.matchDb||0]
  ];
  return stages.some(([,data])=>data)?stages:null;
}

function tone({ctx,own,control},head,filters){
  control(head.gain);
  let tail=head;
  for(const {num,den,k} of filters){
    const filter=own(ctx.createIIRFilter(coefficients(num,k),coefficients(den,k)));
    tail.connect(filter);
    tail=filter;
  }
  return tail;
}

function matrix({ctx,own,gain},head,[mode,width,balance,crossfeed]){
  // Upmix mono as speakers before splitting. Only the stereo tools do this.
  head.channelCount=2;
  head.channelCountMode='explicit';
  const split=own(ctx.createChannelSplitter(2)),join=own(ctx.createChannelMerger(2));
  head.connect(split);
  const a=.5+width/200,b=1-a;
  const rows={
    stereo:[[a,b],[b,a]],swap:[[b,a],[a,b]],mono:[[.5,.5],[.5,.5]],
    left:[[1,0],[1,0]],right:[[0,1],[0,1]],side:[[.5,-.5],[-.5,.5]]
  }[mode];
  const pair=rows.map(row=>{
    const sum=gain(1);
    row.forEach((weight,i)=>{
      if(!weight)return;
      const scale=gain(weight);
      split.connect(scale,i);
      scale.connect(sum);
    });
    return sum;
  });
  // Blend in the opposite ear through a one-pole 700 Hz low-pass. The
  // direct and crossed weights sum to unity at DC, even at full crossfeed.
  const c=crossfeed/200,k=Math.tan(Math.PI*700/ctx.sampleRate);
  for(let i=0;i<2;i++){
    const out=gain(1-Math.max(0,i?-balance:balance)/100);
    const direct=gain(1-c);
    pair[i].connect(direct);
    direct.connect(out);
    if(c){
      const low=own(ctx.createIIRFilter([c*k,c*k],[1+k,k-1]));
      pair[1-i].connect(low);
      low.connect(out);
    }
    out.connect(join,0,i);
  }
  return join;
}

function compress({ctx,own,control},head){
  const node=own(ctx.createDynamicsCompressor());
  node.knee.value=6;
  for(const param of [node.threshold,node.ratio,node.attack,node.release])control(param);
  head.connect(node);
  return node;
}

// Feed-forward taps only. The oscillator modulates a short delay in seconds
// and has no connection to an audio output.
function delayed({ctx,own,gain,control,modulate},head,kind){
  const dry=gain(0),wet=gain(0),sum=gain(1);
  const chorus=kind==='chorus';
  const delay=own(ctx.createDelay(chorus ? .025 : 1));
  control(dry.gain);
  control(wet.gain);
  if(chorus){
    delay.delayTime.value=.016;
    const lfo=modulate(),depth=gain(.003);
    control(lfo.frequency);
    lfo.connect(depth);
    depth.connect(delay.delayTime);
  }else control(delay.delayTime);
  head.connect(dry);
  head.connect(delay);
  delay.connect(wet);
  dry.connect(sum);
  wet.connect(sum);
  return sum;
}

// A session-only comparison trim is always attenuation, after dynamics.
function checkedTrim(db){
  if(!Number.isFinite(db)||db>0||db< -24)throw Error('Invalid comparison trim.');
  return db;
}
function trim(_,head,db){
  head.gain.value=amplitude(checkedTrim(db));
  return head;
}

let curve;
function protect({ctx,own},head){
  // Unity through +/-0.75, then a continuous knee to a flat +/-0.875.
  if(!curve)curve=Float32Array.from({length:4097},(_,i)=>{
    const x=i/2048-1;
    return x-Math.sign(x)*2*Math.max(0,Math.abs(x)-.75)**2;
  });
  const node=own(ctx.createWaveShaper());
  node.curve=curve;
  head.connect(node);
  return node;
}

// Each replaceable path has an output fader. Start it muted, including on
// construction failure. Own every internal edge and every running modulator.
function path(ctx,source,target,[build,data,values]){
  const nodes=[],params=[];
  const own=node=>{nodes.push(node);return node;};
  const gain=value=>{
    const node=own(ctx.createGain());
    node.gain.value=value;
    return node;
  };
  const level=gain(0),head=data?gain(1):level;
  let lfo,connected=false,previous=[];
  function stop(at){
    if(lfo)try{lfo.stop(at);}catch{}
  }
  function close(){
    stop(0);
    if(connected){
      // The owner may already have disconnected the public input.
      try{source.disconnect(head);}catch{}
    }
    for(const node of nodes)node.disconnect();
  }
  function adjust(next,now){
    params.forEach((param,i)=>{
      if(previous[i]===next[i])return;
      if(!now)param.value=next[i];
      else{
        param.cancelScheduledValues(now);
        param.setTargetAtTime(next[i],now,.008);
      }
    });
    previous=next;
  }
  try{
    if(data){
      const tools={ctx,own,gain,control:param=>params.push(param),
        modulate:()=>lfo=own(ctx.createOscillator())};
      build(tools,head,data).connect(level);
      adjust(values,0);
    }
    level.connect(target);
    source.connect(head);
    connected=true;
    lfo?.start();
    const changed=next=>params.some((_,i)=>previous[i]!==next[i]);
    return {key:JSON.stringify(data),volume:level.gain,close,adjust,changed,stop};
  }catch(error){
    close();
    throw error;
  }
}

function chain(ctx,input,target,specs){
  const bus=[input],parts=[];
  function close(){
    for(const part of parts)part.close();
    for(let i=1;i<bus.length;i++)bus[i].disconnect();
  }
  function singleEdit(next,fade){
    // Check *all* live parameters before mutating the old chain. Even two
    // simultaneous linear fades in series can exceed both endpoint gains.
    let index=-1,replace=false;
    for(let i=0;i<parts.length;i++){
      const [build,data,values]=next[i];
      const structural=parts[i].key!==JSON.stringify(data);
      if(!structural&&!parts[i].changed(values))continue;
      if(index!==-1||build===protect||build===trim)return false;
      index=i;
      replace=structural;
    }
    if(index===-1)return true;
    const old=parts[index];
    if(replace){
      const fresh=path(ctx,bus[index],bus[index+1],next[index]);
      parts[index]=fresh;
      fade(old,fresh);
    }else old.adjust(next[index][2],ctx.currentTime);
    return true;
  }
  try{
    for(const spec of specs){
      const source=bus[bus.length-1],sink=ctx.createGain();
      bus.push(sink);
      const part=path(ctx,source,sink,spec);
      parts.push(part);
      part.volume.value=1;
    }
    const output=bus[bus.length-1];
    output.gain.value=0;
    output.connect(target);
    return {volume:output.gain,singleEdit,close,
      stop:at=>parts.forEach(part=>part.stop(at))};
  }catch(error){
    close();
    throw error;
  }
}

// Synchronous failures propagate to update's caller. Deferred failures restore
// the direct route on the same input before notifying onFailure(error).
export function rack(ctx,target,p,onFailure=()=>{}){
  const input=ctx.createGain();
  let live=null,closed=false,pending,retire,timer,until=0;

  function finish(discard=false){
    clearTimeout(timer);
    const done=retire;
    retire=null;
    done(discard);
  }
  // Wait for the audio clock. A delayed JS task cannot prolong an audible
  // tail or a running LFO. A suspended context needs no wall-clock polling.
  function complete(){
    if(closed)return;
    if(ctx.state==='closed')return close();
    if(ctx.state==='running'&&ctx.currentTime<until){
      timer=setTimeout(complete,Math.max(8,1000*(until-ctx.currentTime)));
      return;
    }
    try{
      finish();
      if(pending!==undefined){
        const next=pending;
        pending=undefined;
        apply(next);
      }
    }catch(error){
      reset();
      input.connect(target);
      onFailure(error);
    }
  }
  function fade(old,fresh,cleanup=old.close){
    const now=ctx.currentTime;
    if(!now||ctx.state==='suspended'||ctx.state==='interrupted'){
      try{fresh.volume.value=1;}finally{cleanup();}
      return;
    }
    until=now+.024;
    retire=discard=>{
      try{
        // Suspension can interrupt the fade before the last ramp sample.
        if(!discard&&ctx.currentTime<until){
          fresh.volume.cancelScheduledValues(ctx.currentTime);
          fresh.volume.setValueAtTime(1,ctx.currentTime);
        }
      }finally{cleanup(discard);}
    };
    old.volume.setValueAtTime(1,now);
    old.volume.linearRampToValueAtTime(0,until);
    fresh.volume.setValueAtTime(0,now);
    fresh.volume.linearRampToValueAtTime(1,until);
    old.stop(until);
    timer=setTimeout(complete,26);
  }
  function apply(specs){
    if(live&&specs){
      if(live.singleEdit(specs,fade))return;
      // Coupled edits and guard changes get one complementary output fade.
      const old=live;
      live=chain(ctx,input,target,specs);
      fade(old,live);
      return;
    }
    if(!live&&!specs)return;
    // A dry fader exists only during the transition. Bypass otherwise
    // connects the fixed input straight to the caller's master.
    const dry=path(ctx,input,target,[null,null]);
    if(specs){
      try{live=chain(ctx,input,target,specs);}
      catch(error){dry.close();throw error;}
      input.disconnect(target);
      dry.volume.value=1;
      fade(dry,live);
    }else{
      const old=live;
      live=null;
      fade(old,dry,discard=>{
        old.close();
        dry.close();
        if(!discard)input.connect(target);
      });
    }
  }
  function update(profile){
    if(closed)return;
    if(ctx.state==='closed')return close();
    const next=profile.enabled?program(profile,ctx.sampleRate):null;
    // At most two paths per stage and one latest, node-free settings snapshot.
    pending=undefined;
    if(retire){
      if(ctx.currentTime<until&&ctx.state==='running'){
        pending=next;
        return;
      }
      finish();
    }
    apply(next);
  }
  function reset(){
    pending=undefined;
    if(retire)finish(true);
    live?.close();
    live=null;
    input.disconnect();
  }
  function close(){
    if(closed)return;
    closed=true;
    reset();
  }
  try{
    const initial=p.enabled?program(p,ctx.sampleRate):null;
    if(initial){
      live=chain(ctx,input,target,initial);
      live.volume.value=1;
    }else input.connect(target);
  }catch(error){close();throw error;}
  return {input,update,close};
}

// A constant gain commutes with both linear K-weighting stages. Use the
// effective profile plan so inactive filters, headroom and trim agree with
// the player. Unknown or signal-dependent stages always require rendering.
function levelOffset(profile,rate){
  if(!profile.enabled)return 0;
  const stages=program(profile,rate);
  let db=0;
  for(const [build,data,values] of stages||[]){
    if(!data)continue;
    if(build===tone&&!data.length)db+=20*Math.log10(values[0]);
    else if(build===trim)db+=checkedTrim(data);
    else return null;
  }
  return db;
}

// Keep the source wrapper out of the suspended async function. In WebKit,
// retaining it through startRendering can coincide with silent quanta even
// without a rack. The offline graph owns the started, non-looping source
// for the duration of this one buffer. Still check every dry sample below.
function startExcerpt(ctx,channels,reference,target){
  const input=ctx.createBufferSource(),samples=ctx.createBuffer(2,channels[0].length,ctx.sampleRate);
  for(let i=0;i<2;i++)samples.getChannelData(i).set(channels[i]);
  input.buffer=samples;
  input.connect(reference);
  input.connect(target);
  input.start();
}

// Compare the same short input twice. No playback destination, catalog
// identifiers, files or network I/O.
export async function compareLevels(channels,rate,a,b,valid=()=>true){
  const frames=Math.round(3*rate);
  if(!Number.isInteger(rate)||rate<8000||rate>192000||
     channels.length!==2||channels.some(x=>!(x instanceof Float32Array)||x.length!==frames))
    throw Error('Unsupported measurement format.');
  let dry;
  async function render(profile){
    if(!valid())throw Error('Measurement cancelled.');
    const db=levelOffset(profile,rate);
    if(db!==null)return (dry??=weightedLevel(channels,rate))+db;
    // WebKit can lose a render quantum even on a plain buffer source.
    // Record a dry stereo pair from the same source alongside the wet pair.
    // If the input shifted, never offer a correction from that passage.
    const ctx=new OfflineAudioContext(4,frames,rate);
    if(ctx.sampleRate!==rate)throw Error('Unsupported analysis rate.');
    const wet=ctx.createChannelSplitter(2),reference=ctx.createChannelSplitter(2);
    const output=ctx.createChannelMerger(4);
    const graph=rack(ctx,wet,profile);
    try{
      for(let i=0;i<2;i++){
        wet.connect(output,i,i);
        reference.connect(output,i,i+2);
      }
      output.connect(ctx.destination);
      startExcerpt(ctx,channels,reference,graph.input);
      const out=await ctx.startRendering();
      if(!valid())throw Error('Measurement cancelled.');
      for(let i=0;i<2;i++){
        const plane=out.getChannelData(i+2);
        for(let j=0;j<frames;j++)if(plane[j]!==channels[i][j])
          throw Error('The audio engine skipped samples. Measure again.');
      }
      return weightedLevel([out.getChannelData(0),out.getChannelData(1)],rate);
    }finally{
      graph.close();
      wet.disconnect();reference.disconnect();output.disconnect();
    }
  }
  const A=await render(a),B=await render(b);
  if(!valid())throw Error('Measurement cancelled.');
  if(!Number.isFinite(A)||!Number.isFinite(B)||Math.min(A,B)<-75)
    throw Error('Choose a louder passage.');
  if(Math.abs(A-B)>24)throw Error('Levels differ by over 24 dB. Check the preamps.');
  const lower=Math.min(A,B);
  return {A:lower-A,B:lower-B,levels:{A,B}};
}

// Ungated K-weighted energy in dB relative to full scale for one excerpt.
// ITU-R BS.1770-5, Annex 1, Tables 1–3 and Eq. (2). Start both stages at
// rest per channel. Silence and unusable inputs have no finite level.
export function weightedLevel(channels,rate){
  if(!Array.isArray(channels)||channels.length<1||channels.length>2||
     !Number.isFinite(rate)||rate<8000||rate>192000)return -Infinity;
  const frames=channels[0]?.length;
  for(const plane of channels){
    if(!(plane instanceof Float32Array)||!frames||plane.length!==frames)return -Infinity;
  }

  // Invert the 48 kHz coefficients to get the shelf's high and middle
  // gains and each stage's frequency and Q. Prewarp at the input rate.
  const high=1.5848647011308554,mid=1.2587209302325613;
  const k=Math.tan(Math.PI*1681.974450955533/rate),t=k/0.7071752369554196;
  const norm=1+t+k*k;
  const b0=(high+mid*t+k*k)/norm,b1=2*(k*k-high)/norm,b2=(high-mid*t+k*k)/norm;
  const a1=2*(k*k-1)/norm,a2=(1-t+k*k)/norm;
  // The RLB high-pass numerator stays [1, -2, 1].
  const h=Math.tan(Math.PI*38.13547087602444/rate),u=h/0.5003270373238773;
  const c1=2*(h*h-1)/(1+u+h*h),c2=(1-u+h*h)/(1+u+h*h);

  let energy=0;
  for(const plane of channels){
    let s1=0,s2=0,r1=0,r2=0,sum=0;
    for(let i=0;i<frames;i++){
      const x=plane[i];
      if(!Number.isFinite(x))return -Infinity;
      const shelf=b0*x+s1;
      s1=b1*x-a1*shelf+s2;
      s2=b2*x-a2*shelf;
      const y=shelf+r1;
      r1=r2-2*shelf-c1*y;
      r2=shelf-c2*y;
      sum+=y*y;
    }
    energy+=sum;
  }
  // L and R have unit weights. Sum their powers, even in antiphase.
  return energy>0&&Number.isFinite(energy)?10*Math.log10(energy/frames)-0.691:-Infinity;
}
