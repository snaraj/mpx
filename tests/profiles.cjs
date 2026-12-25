'use strict';
// Pure model checks. No browser, audio context or persistent storage.
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');

async function main(){
  const source=fs.readFileSync(path.join(__dirname,'../web/profiles.js'));
  const {frequencies,flat,validate,profiles}=await import('data:text/javascript;base64,'+source.toString('base64'));
  const {read,write,decode,encode}=profiles();
  const defaults={
    enabled:false,preamp:0,auto:true,bands:Array(31).fill(0),filters:[],
    balance:0,width:100,crossfeed:0,mode:'stereo',dynamics:false,
    threshold:-18,ratio:3,attack:15,release:180,guard:false,
    echo:0,delay:160,chorus:0,speed:0.6
  };
  assert.deepEqual(frequencies,[20,25,31.5,40,50,63,80,100,125,160,200,250,315,400,500,630,
    800,1000,1250,1600,2000,2500,3150,4000,5000,6300,8000,10000,12500,16000,20000]);
  const filter={type:'peaking',hz:880,q:1.25,gain:-2.75,active:true};
  const p={...flat(),enabled:true,auto:false,preamp:-3.5,dynamics:true,guard:true,
    crossfeed:10,width:125,mode:'side',echo:25,chorus:8,speed:1.2};
  p.bands[2]=1.75;
  p.filters.push(filter);
  assert.deepEqual(flat(),defaults);
  const copy=validate(p);
  assert.deepEqual(copy,p);
  copy.filters[0].hz=640;
  copy.bands[2]=9;
  copy.filters.push(filter);
  assert.equal(filter.hz,880);
  assert.equal(p.bands[2],1.75);
  assert.equal(p.filters.length,1);

  const ranges={
    preamp:[-24,12],balance:[-100,100],width:[0,200],crossfeed:[0,100],
    threshold:[-60,0],ratio:[1,20],attack:[0,200],release:[10,1000],
    echo:[0,50],delay:[10,600],chorus:[0,50],speed:[0.1,5]
  };
  function bounds(make,[min,max]){
    for(const x of [min,(min+max)/2,max])assert.deepEqual(validate(make(x)),make(x));
    for(const x of [min-0.01,max+0.01,NaN,Infinity,-Infinity,String(min),null,false,undefined])
      assert.throws(()=>validate(make(x)));
  }
  for(const [key,range] of Object.entries(ranges))bounds(x=>({...p,[key]:x}),range);
  for(const [key,range] of Object.entries({hz:[10,22000],q:[0.1,18],gain:[-18,18]}))
    bounds(x=>({...p,filters:[{...filter,[key]:x}]}),range);
  bounds(x=>({...p,bands:[...p.bands.slice(1),x]}),[-12,12]);
  for(const mode of ['stereo','mono','swap','left','right','side'])
    assert.equal(validate({...p,mode}).mode,mode);
  for(const key of Object.keys(p)){
    const partial={...p};
    delete partial[key];
    assert.throws(()=>validate(partial));
    if(typeof p[key]==='boolean')assert.throws(()=>validate({...p,[key]:1}));
  }
  const many=Array(12).fill(filter);
  assert.equal(validate({...p,filters:many}).filters.length,12);
  for(const bad of [null,[],Object.create(p),{...p,unknown:true},{...p,mode:'surround'},
    {...p,bands:Array(31)},{...p,bands:p.bands.slice(1)},{...p,bands:[...p.bands,0]},
    {...p,bands:Object.assign([...p.bands],{extra:1})},{...p,filters:[...many,filter]},
    {...p,filters:Array(1)},{...p,filters:[{...filter,type:'bandpass'}]},
    {...p,filters:[{...filter,extra:0}]},{...p,filters:[{...filter,active:'OFF'}]}]){
    assert.throws(()=>validate(bad));
    assert.throws(()=>encode(bad));
  }
  let invoked=false;
  const getter={...p,get mode(){invoked=true;return 'mono';}};
  assert.throws(()=>validate(getter));
  assert.equal(invoked,false);

  const text=encode(p);
  assert.deepEqual(JSON.parse(text),{version:1,profile:p});
  assert.deepEqual(decode('\uFEFF '+text+'\n'),p);
  const single=JSON.stringify({version:1,profile:p});
  for(const bad of [null,p,'','{}','[]',JSON.stringify(p),single+' trailing',
    single.replace('"version":1','"version":2'),single.replace('"echo":25','"echo":51'),
    single.replace('"gain":-2.75','"gain":-30,"g\\u0061in":-2.75'),
    single.replace('"enabled":true','"enabled":true,"__proto__":{}'),
    single.replace('"version":1','"version":1,"other":false'),
    single+' '.repeat(65536),'# comment only','Preamp: 0 dB\n#'+'x'.repeat(65536)])
    assert.throws(()=>decode(bad));

  const preset=[
    '# Example preset','Preamp: -5.25 dB','',
    'Filter 1: ON PK Fc 31.5 Hz Gain +2.75 dB Q .7',
    'Filter 2: OFF LSC Fc 105 Hz Gain -3 dB Q 1.15 # keep disabled',
    'Filter 3: ON HSC Fc 9500 Hz Gain 2 dB Q 0.8',
    'Filter 4: ON LS Fc 80 Hz Gain 1 dB','Filter 5: ON HS Fc 12000 Hz Gain -1 dB',
    'Filter 6: ON HP Fc 10 Hz','Filter 7: OFF LP Fc 22000 Hz',
    'Filter 8: ON NO Fc 2000 Hz Q 18','Filter: ON HPQ Fc 40 Hz Q 0.1',
    'filter 10:\toff lpq fc 16000hz q 1.5'
  ].join('\r\n');
  const result=decode(preset);
  assert.deepEqual(result,{...defaults,enabled:true,auto:false,preamp:-5.25,filters:[
    {type:'peaking',active:true,hz:31.5,gain:2.75,q:0.7},
    {type:'lowshelf',active:false,hz:105,gain:-3,q:1.15},
    {type:'highshelf',active:true,hz:9500,gain:2,q:0.8},
    {type:'lowshelf',active:true,hz:80,gain:1,q:Math.SQRT1_2},
    {type:'highshelf',active:true,hz:12000,gain:-1,q:Math.SQRT1_2},
    {type:'highpass',active:true,hz:10,gain:0,q:Math.SQRT1_2},
    {type:'lowpass',active:false,hz:22000,gain:0,q:Math.SQRT1_2},
    {type:'notch',active:true,hz:2000,gain:0,q:18},
    {type:'highpass',active:true,hz:40,gain:0,q:0.1},
    {type:'lowpass',active:false,hz:16000,gain:0,q:1.5}
  ]});
  assert.deepEqual(decode(encode(result)),result);
  assert.equal(decode('preamp: +12dB').preamp,12);
  const pk='Filter: ON PK Fc 100 Hz Gain -18 dB Q 1\n';
  assert.deepEqual(decode(pk.repeat(12)).filters,
    Array(12).fill({type:'peaking',active:true,hz:100,q:1,gain:-18}));
  assert.equal(decode(pk.padEnd(65536)).filters.length,1);
  assert.throws(()=>decode(pk+'# note\u2028Unsupported: ON'),/line 3/);
  assert.throws(()=>decode(pk.repeat(13)),/line 13/);
  for(const bad of ['Preamp: -24.01 dB','Preamp: 12.1 dB','Preamp: 4','Preamp: -2 Hz',
    'Preamp: NaN dB','Preamp: 2.5.1 dB','Preamp: 0 dB\nPreamp: 1 dB',
    'Include: other.txt','Channel: L','GraphicEQ: 20 3; 40 4','Delay: 1 ms',
    'Filter 2: OFF unsupported Fc 10 Hz Q 1','Filter: ON HP Fc 9.99 Hz',
    'Filter: ON HP Fc 50 dB','Filter: ON NO Fc 60 Hz Gain 1 dB Q 1',
    'Filter: ON LPQ Fc 100 Hz','Filter: ON PK Fc 100 Hz Gain 3 dB',
    'Filter: ON LS Fc 200 Hz','Filter: ON PK Fc 250 Hz Gain 1 Hz Q 2',
    'Filter: OFF HS Fc 22001 Hz Gain 0 dB','Filter: ON NO Fc 60 Hz Q 18.01',
    'Filter: ON PK Fc 40 Hz Gain 18.01 dB Q 1','Filter: ON PK Fc 40 Hz Gain 3 dB Q 0',
    'Filter: ON PK Fc 40 Hz Gain 2 dB Q 1 extra','Filter: ON PK Fc 100 Hz Gain 1 dB Q 2 Q 3'])
    assert.throws(()=>decode(pk+bad),/line [23]/,bad);

  const initial={slot:'A',A:defaults,B:defaults,presets:[]};
  const snapshot={slot:'B',A:p,B:result,presets:[{name:'Café "A": {🎧}',profile:p}]};
  const storage=value=>Object.defineProperty(globalThis,'localStorage',{configurable:true,value});
  Object.defineProperty(globalThis,'localStorage',{configurable:true,get(){throw Error('Denied');}});
  assert.deepEqual(read(),initial);
  assert.equal(write(snapshot),false);
  let raw=null,writes=0;
  const key='mpx.sound.v1';
  storage({
    getItem(k){assert.equal(k,key);return raw;},
    setItem(k,v){assert.equal(k,key);raw=v;writes++;}
  });
  const fresh=read();
  fresh.A.bands[0]=11;
  assert.deepEqual(fresh.B,defaults);
  assert.deepEqual(read(),initial);
  assert.equal(write(snapshot),true);
  assert.deepEqual(JSON.parse(raw),snapshot);
  const loaded=profiles().read();
  assert.deepEqual(loaded,snapshot);
  loaded.A.filters[0].gain=12;
  assert.deepEqual(loaded.presets[0].profile,p);
  assert.deepEqual(read(),snapshot);
  assert.throws(()=>decode(raw));
  decode(preset);
  encode(result);
  assert.equal(writes,1);
  const labels=Array.from({length:16},(_,i)=>({name:'Preset '+i,profile:{...p,filters:many}}));
  assert.equal(write({...snapshot,presets:labels}),true);
  assert.deepEqual(read().presets,labels);
  const before=raw;
  const invalid=[null,{},flat(),{...snapshot,slot:'C'},{...snapshot,extra:1},
    {...snapshot,A:{...p,width:201}},{...snapshot,presets:[...labels,labels[0]]},
    {...snapshot,presets:[{name:'Preset',profile:{...p,mode:'loud'}}]}];
  for(const name of ['',false,'   ','a\nb','x\u0000y','\u202etext','\ud800','a'.repeat(65)])
    invalid.push({...snapshot,presets:[{name,profile:p}]});
  for(const bad of invalid){
    assert.equal(write(bad),false);
    assert.equal(raw,before);
  }
  for(const bad of [...invalid.map(v=>JSON.stringify(v)),'{',' '.repeat(131073)+before,
    before.replace('"slot":"B"','"slot":"A","slot":"B"')]){
    raw=bad;
    assert.deepEqual(read(),initial);
    assert.equal(raw,bad);
  }
  assert.equal(writes,2);
  storage({getItem(){throw Error('Denied');},setItem(){throw Error('Quota');}});
  assert.deepEqual(read(),initial);
  assert.equal(write(snapshot),false);
  storage({getItem(){return null;},setItem(){}});
  assert.equal(write(snapshot),false);

  // Two independent windows sharing just the device storage key.
  let quota=false,interleave=false;
  storage({
    getItem(k){assert.equal(k,key);return raw;},
    setItem(k,v){
      assert.equal(k,key);
      if(quota)throw Error('Quota');
      writes++;
      raw=interleave?JSON.stringify(snapshot):v;
    }
  });
  for(const start of [null,'','{',' '.repeat(131073),JSON.stringify(snapshot)]){
    raw=start;
    const first=profiles(),second=profiles();
    const a=first.read(),b=second.read();
    assert.equal(second.conflict,false);
    a.presets.push({name:'New preset',profile:flat()});
    assert.equal(first.write(a),true);
    a.B.balance=25;
    assert.equal(first.write(a),true,'success must advance the expected version');
    const committed=raw,count=writes;
    b.A.preamp=-8;
    for(let attempt=0;attempt<2;attempt++){
      assert.equal(second.write(b),false);
      assert.equal(second.conflict,true);
      assert.equal(raw,committed);
      assert.equal(writes,count);
    }
    assert.equal(b.A.preamp,-8);
    assert.equal(b.presets.length,a.presets.length-1,'conflict changed the local state');
    const synced=second.read();
    assert.deepEqual(synced,a);
    synced.A.preamp=-8;
    assert.equal(second.write(synced),true);
    assert.equal(second.conflict,false);
    assert.deepEqual(profiles().read(),synced);
  }

  for(const [start,changed] of [[null,'{'],['{','['],['{',null],[JSON.stringify(snapshot),null]]){
    raw=start;
    const window=profiles(),local=window.read();
    raw=changed;
    assert.equal(window.write(local),false);
    assert.equal(window.conflict,true);
    assert.equal(raw,changed);
    assert.equal(window.write({}),false);
    assert.equal(window.conflict,false,'validation failure reported as a conflict');
  }
  raw=null;
  const writer=profiles(),local=writer.read();
  quota=true;
  assert.equal(writer.write(local),false);
  assert.equal(writer.conflict,false);
  quota=false;
  interleave=true;
  assert.equal(writer.write(local),false,'other window won before readback');
  assert.equal(writer.conflict,true);
  interleave=false;
  assert.equal(writer.write(local),false);
  assert.equal(writer.conflict,true);
  assert.deepEqual(JSON.parse(raw),snapshot);
  console.log('Listening profiles passed validation, import, storage and concurrent window checks.');
}
main().catch(error=>{console.error(error.message);process.exitCode=1;});
