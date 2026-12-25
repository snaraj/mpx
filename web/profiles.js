// Device settings and single-profile interchange. Decoding never applies a preset.
export const frequencies=Object.freeze([
  20,25,31.5,40,50,63,80,100,125,160,200,250,315,400,500,630,
  800,1000,1250,1600,2000,2500,3150,4000,5000,6300,8000,10000,12500,16000,20000
]);

export function flat(){
  return {
    enabled:false,preamp:0,auto:true,bands:frequencies.map(()=>0),filters:[],
    balance:0,width:100,crossfeed:0,mode:'stereo',
    dynamics:false,threshold:-18,ratio:3,attack:15,release:180,guard:false,
    echo:0,delay:160,chorus:0,speed:0.6
  };
}

const storageKey='mpx.sound.v1',maxText=64*1024,maxState=128*1024,maxFilters=12;
function requireValue(ok,field){
  if(!ok)throw Error('Invalid listening setting ('+field+').');
}
const range=(min,max)=>(value,field)=>{
  requireValue(Number.isFinite(value)&&value>=min&&value<=max,field);
  return value;
};
const choice=(...choices)=>(value,field)=>{
  requireValue(choices.includes(value),field);
  return value;
};
const flag=choice(true,false);

// Copy only own data properties. Extra keys, missing keys, getters and holes
// must not turn into a different, apparently valid preset on export.
const record=shape=>(value,field)=>{
  requireValue(value!==null&&typeof value==='object'&&!Array.isArray(value)&&
    [Object.prototype,null].includes(Object.getPrototypeOf(value))&&
    Reflect.ownKeys(value).length===Object.keys(shape).length,field);
  const result={};
  for(const [key,check] of Object.entries(shape)){
    result[key]=check(Object.getOwnPropertyDescriptor(value,key)?.value,key);
  }
  return result;
};
const list=(check,min,max)=>(value,field)=>{
  requireValue(Array.isArray(value)&&value.length>=min&&value.length<=max&&
    Reflect.ownKeys(value).length===value.length+1,field);
  return Array.from({length:value.length},(_,i)=>
    check(Object.getOwnPropertyDescriptor(value,i)?.value,field+' '+(i+1)));
};
const filter=record({
  type:choice('peaking','lowshelf','highshelf','highpass','lowpass','notch'),
  hz:range(10,22000),q:range(0.1,18),gain:range(-18,18),active:flag
});
const preamp=range(-24,12);
const profile=record({
  enabled:flag,preamp,auto:flag,
  bands:list(range(-12,12),frequencies.length,frequencies.length),
  filters:list(filter,0,maxFilters),
  balance:range(-100,100),width:range(0,200),crossfeed:range(0,100),
  mode:choice('stereo','mono','swap','left','right','side'),
  dynamics:flag,threshold:range(-60,0),ratio:range(1,20),attack:range(0,200),
  release:range(10,1000),guard:flag,echo:range(0,50),delay:range(10,600),
  chorus:range(0,50),speed:range(0.1,5)
});
export function validate(p){
  return profile(p,'profile');
}

function name(value){
  requireValue(typeof value==='string'&&value.length<=128&&value.trim()&&
    Array.from(value).length<=64&&!/[\u0000-\u001f\u007f-\u009f\u2028-\u202e\u2066-\u2069\ud800-\udfff]/u.test(value),
    'preset name');
  return value;
}
const state=record({
  slot:choice('A','B'),A:profile,B:profile,presets:list(record({name,profile}),0,16)
});
const envelope=record({version:choice(1),profile});

function json(text){
  let data;
  try{data=JSON.parse(text);}
  catch{throw Error('Invalid listening profile JSON.');}
  // JSON.parse keeps only the last occurrence. Check the keys in the
  // original valid JSON too, including escaped spellings of the same key.
  const objects=[];
  for(const [token,colon] of text.matchAll(/[{}]|"(?:[^"\\]|\\.)*"(\s*:)?/g)){
    if(token==='{')objects.push(new Set());
    else if(token==='}')objects.pop();
    else if(colon){
      const key=JSON.parse(token.slice(0,-colon.length)),keys=objects.at(-1);
      if(keys.has(key))throw Error('Duplicate field in listening profile.');
      keys.add(key);
    }
  }
  return data;
}

const decimal=String.raw`([+-]?(?:\d+(?:\.\d+)?|\.\d+))`;
const preampLine=new RegExp(String.raw`^Preamp\s*:\s*${decimal}\s*dB$`,'i');
const filterLine=new RegExp(String.raw`^Filter(?:\s+\d+)?\s*:\s*(ON|OFF)\s+([a-z]+)\s+Fc\s+${decimal}\s*Hz`+
  String.raw`(?:\s+Gain\s+${decimal}\s*dB)?(?:\s+Q\s+${decimal})?$`,'i');
const types={
  PK:'peaking',PEQ:'peaking',LS:'lowshelf',LSC:'lowshelf',HS:'highshelf',HSC:'highshelf',
  HP:'highpass',HPQ:'highpass',LP:'lowpass',LPQ:'lowpass',NO:'notch',NOTCH:'notch'
};

function apo(text){
  // APO specifies the gain directly, including an implicit 0 dB preamp.
  const p={...flat(),enabled:true,auto:false};
  let hasPreamp=false;
  const lines=text.split(/\r\n?|[\n\u2028\u2029]/);
  for(let i=0;i<lines.length;i++){
    const line=lines[i].split('#',1)[0].trim();
    if(!line)continue;
    const where='Equalizer APO line '+(i+1);
    const level=preampLine.exec(line);
    if(level){
      requireValue(!hasPreamp,where);
      p.preamp=preamp(Number(level[1]),where+' preamp');
      hasPreamp=true;
      continue;
    }
    const match=filterLine.exec(line);
    if(!match)throw Error('Unsupported or incomplete directive on '+where+'.');
    if(p.filters.length>=maxFilters)throw Error('Too many filters on '+where+' (maximum 12).');
    const [,toggle,code,hz,gain,q]=match;
    const kind=code.toUpperCase(),type=types[kind];
    const needsGain=type==='peaking'||type==='lowshelf'||type==='highshelf';
    requireValue(type&&needsGain===(gain!==undefined),where);
    // Plain pass and shelf filters default to a Butterworth response.
    requireValue(q!==undefined||['HP','LP','LS','HS','LSC','HSC'].includes(kind),where);
    const item={
      type,active:toggle.toUpperCase()==='ON',hz:Number(hz),
      q:q===undefined?Math.SQRT1_2:Number(q),gain:gain===undefined?0:Number(gain)
    };
    try{p.filters.push(filter(item,where));}
    catch{throw Error('Filter outside supported bounds on '+where+'.');}
  }
  requireValue(hasPreamp||p.filters.length,'empty preset');
  return validate(p);
}

function decode(text){
  requireValue(typeof text==='string'&&text.length<=maxText,'preset text');
  const input=text.trim();
  return input.startsWith('{')?envelope(json(input),'profile file').profile:apo(input);
}
function encode(p){
  return JSON.stringify({version:1,profile:validate(p)},null,2);
}

export function profiles(){
  // The exact stored text is this window's expected version. A missing key
  // and distinct malformed snapshots all yield flat settings but must not
  // authorize overwriting each other. Before a read, only creation is safe.
  let expected=null,conflict=false;
  return {
    get conflict(){return conflict;},
    read(){
      expected=null;
      try{
        const raw=globalThis.localStorage.getItem(storageKey);
        expected=raw;
        if(typeof raw==='string'&&raw.length<=maxState)return state(json(raw),'state');
      }catch{/* Unavailable storage or an invalid snapshot. Leave it untouched. */}
      return {slot:'A',A:flat(),B:flat(),presets:[]};
    },
    write(value){
      conflict=false;
      try{
        const raw=JSON.stringify(state(value,'state'));
        if(raw.length>maxState)return false;
        const storage=globalThis.localStorage;
        // Never adopt another window's version on failure. A later slider
        // edit or pagehide retry must still compare against our own snapshot.
        if(storage.getItem(storageKey)!==expected){
          conflict=true;
          return false;
        }
        if(raw===expected)return true;
        storage.setItem(storageKey,raw);
        const stored=storage.getItem(storageKey);
        if(stored!==raw){
          conflict=stored!==expected;
          return false;
        }
        expected=raw;
        return true;
      }catch{return false;}
    },
    decode,encode
  };
}
