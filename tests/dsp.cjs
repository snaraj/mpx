'use strict';
// Numeric impulse tests only. All graphs terminate in OfflineAudioContext.
// No server, media element, device, fixture library or wall-clock scheduling.
const fs=require('node:fs');
const path=require('node:path');

async function checkRack({processor,profiles}){
  const {flat,frequencies}=await import(profiles);
  const {rack,response}=await import(processor);
  const expected=[20,25,31.5,40,50,63,80,100,125,160,200,250,315,400,500,630,800,1000,
    1250,1600,2000,2500,3150,4000,5000,6300,8000,10000,12500,16000,20000];
  const tested=[],skipped=[];
  let rate=0,label='profile';
  function check(ok,message){
    if(!ok)throw Error('DSP '+rate+' Hz, '+label+' — '+message);
  }
  function near(actual,want,tolerance,where){
    check(Number.isFinite(actual)&&Math.abs(actual-want)<=tolerance,
      where+' expected '+want+' ± '+tolerance+', got '+actual);
  }
  check(typeof OfflineAudioContext==='function','missing offline rendering');
  check(frequencies.length===expected.length&&expected.every((hz,i)=>frequencies[i]===hz),
    'graphic frequency order changed');
  const settings=patch=>({...flat(),enabled:true,auto:false,...patch});
  const filter=(type,gain=0,hz=1000,q=1)=>({type,hz,q,gain,active:true});
  const impulse=[.25],left=[.25,0,-.125,.0625],right=[0,-.125,.25,.0625];
  const peak=(samples,start=0,end=samples.length)=>{
    let value=0;
    for(let i=start;i<end;i++)value=Math.max(value,Math.abs(samples[i]));
    return value;
  };

  // Schedule real AudioParam automation before offline rendering. Expose a
  // running clock to the rack and dispatch its timers only on explicit ticks.
  // Restore the page globals before yielding to the browser.
  function controlledClock(ctx){
    const timers=new Map();
    let id=0;
    const clock={
      state:'running',currentTime:0,failures:0,
      createDynamicsCompressor:()=>clock.compressor=ctx.createDynamicsCompressor(),
      get pending(){return timers.size;},
      tick(time){
        clock.currentTime=time;
        for(const [key,fn] of [...timers])if(timers.delete(key))fn();
      },
      run(fn){
        const {setTimeout,clearTimeout}=window;
        try{
          window.setTimeout=callback=>{timers.set(++id,callback);return id;};
          window.clearTimeout=key=>timers.delete(key);
          fn();
        }finally{window.setTimeout=setTimeout;window.clearTimeout=clearTimeout;}
      }
    };
    clock.context=new Proxy(ctx,{get(target,key){
      if(Object.hasOwn(clock,key))return clock[key];
      const value=target[key];
      return typeof value==='function'?value.bind(target):value;
    }});
    return clock;
  }

  // Prepend silence so gain ramps settle on the sample clock. Connecting
  // the source *before* updates detects attempts to swap out the inlet.
  async function render(p,{l=left,r=right,tail=.04,updates=[],drive}={}){
    const offset=Math.ceil(rate*.1/128)*128;
    const length=offset+Math.ceil(rate*tail);
    const ctx=new OfflineAudioContext(2,length,rate);
    const clock=drive&&controlledClock(ctx);
    const fx=clock?rack(clock.context,ctx.destination,p,()=>{clock.failures++;}):rack(ctx,ctx.destination,p);
    const inlet=fx.input;
    try{
      check(inlet instanceof GainNode,'expected a GainNode input');
      const source=ctx.createBufferSource();
      source.buffer=ctx.createBuffer(r===null?1:2,length,rate);
      source.buffer.getChannelData(0).set(l,offset);
      if(r!==null)source.buffer.getChannelData(1).set(r,offset);
      source.connect(inlet);
      for(const update of updates){
        fx.update(update);
        check(fx.input===inlet,'update replaced the connected input');
      }
      if(clock)clock.run(()=>{
        drive(fx,clock,offset/rate);
        check(fx.input===inlet,'running update replaced the connected input');
      });
      source.start(0);
      const out=await ctx.startRendering();
      check(out.sampleRate===rate&&out.length===length&&out.numberOfChannels===2,'render format changed');
      return [0,1].map(channel=>{
        const samples=out.getChannelData(channel);
        check(samples.every(Number.isFinite),'nonfinite sample in channel '+channel);
        check(peak(samples,0,offset)===0,'output before the impulse');
        return samples.subarray(offset);
      });
    }finally{
      if(clock)clock.run(()=>fx.close());
      else fx.close();
    }
  }

  // Test both basis vectors, common mode and opposite polarities, including
  // every zero after the vector. This also catches a duplicate dry route.
  function matrix(planes,a,b,c,d,tolerance=2e-6){
    for(const [channel,x,y] of [[0,a,b],[1,c,d]]){
      for(let i=0;i<left.length;i++){
        near(planes[channel][i],x*left[i]+y*right[i],tolerance,'channel '+channel+' sample '+i);
      }
      near(peak(planes[channel],left.length),0,tolerance,'unexpected tail');
    }
  }

  // Goertzel analysis of the rendered impulse. Use a few frequencies in Hz
  // directly, without FFT bin rounding or a second implementation of the EQ.
  function measured(samples,hz){
    const coeff=2*Math.cos(2*Math.PI*hz/rate);
    let a=0,b=0;
    for(const sample of samples){
      const next=sample+coeff*a-b;
      b=a;
      a=next;
    }
    const power=(a*a+b*b-coeff*a*b)/(impulse[0]**2);
    return 10*Math.log10(Math.max(1e-16,power));
  }
  async function equalizer(p){
    const hz=[125,1000,8000];
    const curve=response({...p,enabled:false},rate,hz);
    check(Array.isArray(curve.db)&&curve.db.length===hz.length,'wrong response shape');
    check(Number.isFinite(curve.preamp),'invalid effective preamp');
    if(!p.auto)near(curve.preamp,p.preamp,1e-6,'manual preamp');
    const planes=await render(p,{l:impulse,r:impulse,tail:.12});
    for(const samples of planes){
      for(let i=0;i<hz.length;i++){
        const actual=measured(samples,hz[i]);
        // A notch can have an exact zero. Do not compare two dB floors.
        if(curve.db[i]<-55)check(actual<-45,'shallow null at '+hz[i]+' Hz');
        else near(actual,curve.db[i],.25,hz[i]+' Hz response (dB)');
      }
    }
    return curve;
  }

  async function routing(){
    const defaults=flat();
    check(defaults.enabled===false,'DSP must be opt-in');
    label='default bypass';
    matrix(await render(defaults),1,0,0,1,0);
    const wet=settings({preamp:-12,mode:'swap',filters:[filter('peaking',9)],
      crossfeed:60,dynamics:true,guard:true,echo:40,delay:20,chorus:30});
    label='bypass with stored settings';
    matrix(await render({...wet,enabled:false}),1,0,0,1,0);
    for(const [mode,weights] of Object.entries({
      stereo:[1,0,0,1],swap:[0,1,1,0],mono:[.5,.5,.5,.5],
      left:[1,0,1,0],right:[0,1,0,1],side:[.5,-.5,-.5,.5]
    })){
      label=mode;
      matrix(await render(settings({mode})),...weights);
    }
    label='mono input';
    const mono=await render(settings({mode:'swap'}),{r:null});
    for(const channel of mono){
      left.forEach((v,i)=>near(channel[i],v,2e-6,'mono upmix'));
    }
    label='zero width';
    matrix(await render(settings({width:0})),.5,.5,.5,.5);
    label='double width';
    matrix(await render(settings({width:200})),1.5,-.5,-.5,1.5);
    for(const balance of [-100,100]){
      label='balance '+balance;
      const channels=await render(settings({balance}));
      const muted=balance===100?0:1;
      near(peak(channels[muted]),0,2e-6,'muted channel');
      check(peak(channels[1-muted])>.1,'both channels muted');
    }
    label='crossfeed';
    const crossed=await render(settings({crossfeed:60}),{l:impulse,r:[]});
    near(crossed[0][0],.7*impulse[0],1e-5,'direct weight');
    near(crossed[1].reduce((sum,x)=>sum+x,0),.3*impulse[0],1e-5,'crossed DC weight');
    check(measured(crossed[1],8000)<measured(crossed[1],125)-15,'missing crossfeed low-pass');

    label='enable and update';
    const gain=10**(-6/20);
    const changed=settings({mode:'swap',preamp:-6});
    matrix(await render(defaults,{updates:[settings({preamp:3}),changed]}),0,gain,gain,0);
    label='disable and remove wet routes';
    matrix(await render(wet,{updates:[{...wet,enabled:false}]}),1,0,0,1);
  }

  // Where the engine implements sample-clock suspension, change a running
  // rack without disconnecting the source. Register both stops before render.
  async function transitions(){
    if(typeof OfflineAudioContext.prototype.suspend!=='function')return;
    label='mid-render update';
    const gap=128*Math.ceil(rate*.12/128);
    const ctx=new OfflineAudioContext(2,gap*6,rate);
    const fx=rack(ctx,ctx.destination,flat()),inlet=fx.input;
    try{
      const source=ctx.createBufferSource();
      source.buffer=ctx.createBuffer(2,gap*6,rate);
      for(const at of [gap,3*gap,5*gap]){
        source.buffer.getChannelData(0).set(left,at);
        source.buffer.getChannelData(1).set(right,at);
      }
      source.connect(inlet);
      source.start(0);
      const active=settings({mode:'swap',preamp:-6});
      const change=(frame,p)=>ctx.suspend(frame/rate).then(()=>{
        fx.update(p);
        check(fx.input===inlet,'live update replaced the inlet');
        return ctx.resume();
      });
      const enable=change(2*gap,active),disable=change(4*gap,{...active,enabled:false});
      const [out]=await Promise.all([ctx.startRendering(),enable,disable]);
      const segment=at=>[0,1].map(c=>out.getChannelData(c).subarray(at,at+gap));
      const gain=10**(-6/20);
      matrix(segment(gap),1,0,0,1,0);
      matrix(segment(3*gap),0,gain,gain,0);
      matrix(segment(5*gap),1,0,0,1);
    }finally{fx.close();}
  }

  async function liveChanges(){
    label='coupled width and preamp transition';
    // Opposite polarities have almost identical gain at both endpoints.
    // Adjacent common-mode probes distinguish a real fade from a hard switch.
    const frames=[0,4,8,12,16,20,32,100].map(ms=>Math.round(rate*ms/1000));
    const l=new Float32Array(frames.at(-1)+2),r=new Float32Array(l.length);
    for(const i of frames){
      l[i]=1;r[i]=-1;
      l[i+1]=r[i+1]=1;
    }
    const from=10**(-6.1/20),to=10**(-.1/20);
    const planes=await render(settings({width:200,preamp:-6.1}),{l,r,tail:.12,
      drive(fx,clock,at){
        clock.currentTime=at;
        fx.update(settings({width:100,preamp:-.1}));
      }});
    for(const [channel,samples] of planes.entries()){
      for(const i of frames){
        const value=channel?-samples[i]:samples[i];
        check(value>=Math.min(2*from,to)-.002&&value<=Math.max(2*from,to)+.002,
          'side gain outside endpoints at frame '+i+': '+value);
      }
      near(samples[1],from,.002,'initial common gain');
      const middle=samples[frames[2]+1];
      check(middle>from+.01&&middle<to-.01,'abrupt preset change');
      near(samples[frames.at(-1)+1],to,.002,'final common gain');
    }

    label='single preamp slew';
    const [slew]=await render(settings({preamp:-12}),{l,r,tail:.12,
      drive(fx,clock,at){
        clock.currentTime=at;
        fx.update(settings({preamp:-6}));
      }});
    const low=10**(-12/20),high=10**(-6/20);
    near(slew[0],low,.002,'initial gain');
    check(slew[frames[2]]>low+.01&&slew[frames[2]]<high-.01,'missing gain slew');
    near(slew[frames.at(-1)],high,.002,'settled gain');

    const swap=settings({mode:'swap'}),compress=settings({dynamics:true});
    label='latest queued update wins';
    matrix(await render(flat(),{drive(fx,clock){
      clock.currentTime=.01;
      fx.update(swap);
      fx.update(compress);
      fx.update(settings({preamp:-6}));
      clock.tick(.05);
      clock.tick(.09);
      check(!clock.compressor&&!clock.failures&&!clock.pending,'stale update or unfinished fade');
    }}),high,0,0,high);

    label='deferred allocation failure restores direct input';
    let attempts=0;
    matrix(await render(flat(),{drive(fx,clock){
      clock.createDynamicsCompressor=()=>{attempts++;throw Error('injected compressor failure');};
      clock.currentTime=.01;
      fx.update(swap);
      fx.update(compress);
      clock.tick(.012);
      check(!attempts&&!clock.failures&&clock.pending,'queued update ran before fade finished');
      clock.tick(.05);
      clock.tick(.09);
      check(attempts===1&&clock.failures===1&&!clock.pending,'expected one deferred failure');
    }}),1,0,0,1);

    label='close during fade cancels queued work';
    matrix(await render(flat(),{drive(fx,clock){
      clock.currentTime=.01;
      fx.update(swap);
      fx.update(compress);
      check(clock.pending,'missing fade timer');
      fx.close();
      check(!clock.pending,'close left a fade timer');
      clock.tick(.05);
      check(!clock.compressor&&!clock.failures,'closed rack consumed an update');
    }}),0,0,0,0);
  }

  async function eq(){
    for(const preamp of [-24,12]){
      label='preamp '+preamp;
      const gain=10**(preamp/20);
      matrix(await render(settings({preamp})),gain,0,0,gain);
    }
    label='graphic EQ';
    const bands=Array(31).fill(0);
    bands[frequencies.indexOf(1000)]=6;
    const graphic=await equalizer(settings({bands,preamp:-3}));
    near(graphic.db[1],3,.1,'graphic center (dB)');
    label='automatic headroom';
    const auto=await equalizer(settings({bands,auto:true}));
    near(auto.preamp,-6,.02,'headroom for a single peak');
    const sparse=response(settings({bands,auto:true}),rate,[125,8000]);
    near(sparse.preamp,auto.preamp,1e-6,'headroom must not depend on chart resolution');
    near(auto.db[1],6+auto.preamp,.1,'effective graphic gain (dB)');
    label='stacked boost ceiling';
    const stack=Array.from({length:12},()=>filter('peaking',18));
    const capped=response(settings({filters:stack}),rate,[1000]);
    check(capped.limited&&capped.db[0]<=12.001,'unsafe cumulative boost');
    near(capped.preamp,-204,.01,'bounded EQ preamp for extreme imports');
    // Three adjacent zeros on the warped 1/48-octave grid hide two peaks
    // from searches that only refine around sampled local maxima.
    const hz=t=>rate/Math.PI*Math.atan(Math.tan(Math.PI*1000/rate)*2**(t/48));
    const hidden=[...Array.from({length:9},()=>filter('peaking',18,1000,18)),
      ...[-1,0,1].map(t=>filter('notch',0,hz(t),18))];
    const probes=Array.from({length:129},(_,i)=>hz((i-64)/64));
    for(const auto of [false,true]){
      label='hidden peak with '+(auto?'automatic':'manual')+' headroom';
      const p=settings({auto,filters:hidden});
      const curve=response(p,rate,probes);
      const ceiling=auto?0:12;
      check(curve.db.length===probes.length&&curve.db.every(Number.isFinite),'invalid hidden peak response');
      check(curve.preamp<ceiling-120,'insufficient attenuation for the hidden peak');
      check(Math.max(...curve.db)<=ceiling+.01,'EQ peak between notches exceeds '+ceiling+' dB');
      check(auto||curve.limited,'manual gain cap missing');
      near(response(p,rate,[125,8000]).preamp,curve.preamp,1e-6,'hidden peak depends on chart samples');
    }
    label='parametric cascade';
    const inactive={...filter('peaking',-18),active:false};
    const cascade=await equalizer(settings({preamp:-2,filters:[
      filter('peaking',9),filter('peaking',-4),inactive]}));
    near(cascade.db[1],3,.1,'summed center (dB)');
    for(const type of ['lowshelf','highshelf','lowpass','highpass','notch']){
      label=type;
      const {db}=await equalizer(settings({filters:[filter(type,type.endsWith('shelf')?6:0)]}));
      if(type==='notch'){
        check(db[1]<-40&&db[0]>-1&&db[2]>-1,'notch shape');
      }else{
        const [pass,other]=type.startsWith('low')?[db[0],db[2]]:[db[2],db[0]];
        if(type.endsWith('shelf')){
          near(pass,6,.5,'boosted shelf');
          near(other,0,.5,'unboosted shelf');
        }else check(Math.abs(pass)<1&&other<-24,'pass/stop bands');
      }
    }
  }

  async function limits(){
    label='full EQ at parameter limits';
    const bands=frequencies.map((_,i)=>i%2?12:-12);
    const filters=Array.from({length:12},(_,i)=>filter('peaking',i%2?18:-18,
      i===0?10:i===11?22000:frequencies[2*i],i%2?18:.1));
    const p=settings({auto:true,bands,filters});
    const curve=response(p,rate,[10,...frequencies,22000]);
    check(curve.db.length===33&&curve.db.every(Number.isFinite)&&Number.isFinite(curve.preamp),
      'invalid gain near a frequency limit');
    await render(p,{l:impulse,r:impulse});
  }

  async function effects(){
    const one={l:impulse,r:impulse,tail:.12};
    label='echo';
    const delay=40,at=Math.round(rate*delay/1000);
    const [echo]=await render(settings({echo:40,delay}),one);
    near(echo[0],.6*impulse[0],1e-5,'echo direct weight');
    near(peak(echo,1,at-2),0,1e-5,'early echo');
    const tap=echo.subarray(at-2,at+3).reduce((sum,x)=>sum+x,0);
    near(tap,.4*impulse[0],.001,'echo weight at configured delay');
    near(peak(echo,at+3),0,1e-5,'unexpected echo feedback');
    label='chorus';
    const [chorus]=await render(settings({chorus:40,speed:1.2}),one);
    near(chorus[0],.6*impulse[0],1e-5,'chorus direct weight');
    check(peak(chorus,Math.floor(rate*.012),Math.ceil(rate*.020))>.001,
      'missing modulated tap around 16 ms');
    label='dynamics';
    const pulses={l:[.875,0,-.75,0,.5],r:[.875,0,-.75,0,.5],tail:.1};
    const [compressed]=await render(settings({dynamics:true,threshold:-48,ratio:12,attack:0}),pulses);
    const level=peak(compressed);
    check(level>1e-6&&Math.abs(level-.875)>.001,'compressor had no measurable gain effect');
    label='compressor control units';
    await render(settings({dynamics:true,threshold:-36,ratio:7,attack:23,release:410}),{
      drive(fx,{compressor}){
        check(!!compressor,'missing compressor');
        near(compressor.threshold.value,-36,1e-5,'threshold dB');
        near(compressor.ratio.value,7,1e-5,'ratio');
        near(compressor.attack.value,.023,1e-6,'attack seconds');
        near(compressor.release.value,.410,1e-6,'release seconds');
      }});
    label='guard';
    const [limited]=await render(settings({guard:true,preamp:12}),pulses);
    near(peak(limited),.875,1e-4,'guard ceiling');
    near(limited[2],-.875,1e-4,'negative guard ceiling');
  }

  for(rate of [44100,48000,192000]){
    // Skip only an unsupported context format. DSP errors must fail the test.
    label='rate support';
    let probe;
    try{probe=new OfflineAudioContext(2,128,rate);}
    catch(error){
      if(error.name!=='NotSupportedError')throw error;
      skipped.push(rate);
      continue;
    }
    check(probe.sampleRate===rate,'unexpected context rate');
    await probe.startRendering();
    await routing();
    await transitions();
    await liveChanges();
    await eq();
    await limits();
    await effects();
    tested.push(rate);
  }
  check(tested.some(hz=>hz===44100||hz===48000),'no standard rate tested');
  return {tested,skipped};
}

async function run(browser){
  const moduleURL=name=>'data:text/javascript;base64,'+
    fs.readFileSync(path.join(__dirname,'../web',name)).toString('base64');
  const processor=moduleURL('dsp.js'),profiles=moduleURL('profiles.js');
  const context=await browser.newContext({offline:true,serviceWorkers:'block'});
  try{
    const page=await context.newPage();
    const {tested,skipped}=await page.evaluate(checkRack,{processor,profiles});
    console.log('Offline DSP impulse checks passed at',tested.join(', '),'Hz');
    if(skipped.length)console.log('Unsupported offline rates (Hz)',skipped.join(', '));
  }finally{await context.close();}
}
module.exports={run};
