// Offline, pipe-only checks. Use existing licensed demo bytes and FFmpeg's
// independent integer PCM decoder. No playback, media generation or server.
'use strict';
const assert=require('node:assert/strict');
const path=require('node:path');
const fs=require('node:fs');
const {execFileSync}=require('node:child_process');
const root=path.resolve(__dirname,'..'),MiB=1<<20;
const signal=new AbortController().signal;
const options={env:{PATH:process.env.PATH},stdio:['pipe','pipe','ignore'],timeout:15000};
function fixtures(){
  // stress.py validates the complete demo with bounded single-link descriptor
  // reads through pinned directories. Only pass the six FLAC buffers to Node.
  const stage=String.raw`
import runpy, sys
from pathlib import Path
audio, _ = runpy.run_path(sys.argv[1])["fixtures"](Path(sys.argv[2]))
for data, _, mime in audio.values():
    if mime == "audio/flac":
        sys.stdout.buffer.write(len(data).to_bytes(4, "big"))
        sys.stdout.buffer.write(data)
`;
  const bytes=execFileSync('python3',['-IB','-c',stage,path.join(__dirname,'stress.py'),
    path.join(root,'.local','demo')],{...options,maxBuffer:6*(16*MiB+4)});
  const files=[];
  for(let p=0;p<bytes.length;){
    const length=bytes.readUInt32BE(p);
    p+=4;
    assert(length>42&&length<=16*MiB&&p+length<=bytes.length);
    files.push(bytes.subarray(p,p+length));
    p+=length;
  }
  assert.equal(files.length,6);
  return files;
}
function track(file){
  const shape=file.readUInt32BE(18),rate=shape>>>12;
  const count=(shape&15)*2**32+file.readUInt32BE(22);
  return {mime:'audio/flac',size:file.length,audio:{sample_rate:rate,channels:1+((shape>>>9)&7),
    bits:1+((shape>>>4)&31),duration:count/rate}};
}
function audioStart(file){
  let p=4,last=false;
  while(!last){
    last=file[p]&128;
    p+=4+file.readUIntBE(p+1,3);
  }
  return p;
}
function reference(input){
  return execFileSync('ffmpeg',['-v','error','-xerror','-protocol_whitelist','pipe','-f','flac',
    '-i','pipe:0','-map','0:a:0','-f','s32le','pipe:1'],{...options,input,maxBuffer:32*MiB});
}
// The highest-rate demo is 96 kHz. Exercise the 192 kHz code path on a
// private copy by changing only rate fields and their CRCs. Every compressed
// subframe stays byte-for-byte identical. Check against both FFmpeg decodes.
function at192k(input){
  const {packets}=JSON.parse(execFileSync('ffprobe',['-v','error','-protocol_whitelist','pipe',
    '-f','flac','-i','pipe:0','-select_streams','a:0','-show_entries','packet=pos,size',
    '-of','json'],{...options,input}));
  const data=Buffer.from(input);
  function crc(start,end,width,polynomial){
    let value=0;
    for(let i=start;i<end;i++){
      value^=data[i]<<(width-8);
      for(let j=0;j<8;j++){
        value<<=1;
        if(value&(1<<width))value^=(1<<width)|polynomial;
      }
    }
    return value;
  }
  data.writeUInt32BE(192000*4096+(data.readUInt32BE(18)&4095),18);
  for(const {pos,size} of packets){
    const start=Number(pos),footer=start+Number(size)-2;
    // This fixture has 16-bit explicit block sizes and fixed frame numbers.
    assert.equal(data[start+2],0x7b);
    const header=start+6+(data[start+4]<128?1:Math.clz32((~data[start+4]&255)<<24));
    data[start+2]=0x73;
    data[header]=crc(start,header,8,7);
    data.writeUInt16BE(crc(start,footer,16,0x8005),footer);
  }
  return data;
}
function reader(file){
  return async(start,end)=>file.subarray(start,end);
}
async function run(){
  const source=fs.readFileSync(path.join(root,'web/gapless.js'),'utf8');
  const {queuePlan,plan,blocks}=await import('data:text/javascript;base64,'+Buffer.from(source).toString('base64'));
  const files=fixtures(),tracks=files.map(track);
  const [file]=files,[item]=tracks;
  assert.deepEqual(queuePlan(tracks.slice(0,2)),plan(tracks.slice(0,2)));
  const large={...item,size:5*2**30,audio:{sample_rate:192000,bits:24,channels:2,duration:7200}};
  const queue=queuePlan(Array(1000).fill(large));
  assert.equal(queue.frames,1000*192000*7200);
  assert.equal(queue.entries[999].first,999*192000*7200);
  assert.throws(()=>plan([large,large]));
  for(const invalid of [[],Array(1001).fill(item),[item,large],[{...item,size:42}],
      [{...item,mime:'audio/mpeg'}],[{...large,audio:{...large.audio,duration:2**36/192000}}]])
    assert.throws(()=>queuePlan(invalid));

  async function compare(layout,entry,offset,read,pcm){
    const {channels,rate}=layout;
    assert.equal(pcm.length,entry.count*channels*4);
    let pos=offset,bytes=0,previous=0,first;
    const checked=async(start,end,token)=>{
      assert.equal(token,signal);
      assert(Number.isSafeInteger(start)&&Number.isSafeInteger(end)&&start>=previous&&
        end>start&&end<=entry.item.size&&end-start<=MiB&&end-start<entry.item.size);
      bytes+=end-start;
      previous=end;
      return read(start,end,token);
    };
    for await(const {planes,frames} of blocks(layout,entry,checked,offset,signal)){
      assert.equal(planes.length,channels);
      assert(Number.isInteger(frames)&&frames>0&&frames<=rate*.75);
      assert(pos+frames===entry.count||frames>=rate*.25);
      if(!first){
        assert(bytes<=2*MiB||offset>0,'read too far ahead before the first block');
        first=planes;
      }
      for(let c=0;c<channels;c++){
        const samples=planes[c];
        assert(samples instanceof Float32Array&&samples.length===frames);
        if(pos!==offset)assert.notEqual(samples.buffer,first[c].buffer);
        for(let i=0;i<frames;i++){
          const index=(pos+i)*channels+c;
          if(samples[i]*2**31!==pcm.readInt32LE(index*4))
            assert.fail('PCM mismatch at sample '+(pos+i)+' channel '+c);
        }
      }
      pos+=frames;
    }
    assert.equal(pos,entry.count);
    return bytes;
  }
  let total=0;
  for(const [i,data] of files.entries()){
    const layout=queuePlan([tracks[i],tracks[i]]),entry=layout.entries[1];
    const pcm=reference(data),read=reader(data);
    const full=await compare(layout,entry,0,read,pcm);
    assert(full<data.length,'metadata payloads should be skipped');
    total+=entry.count;
    const late=entry.count-12345;
    const warm=await compare(layout,entry,late,read,pcm);
    assert(warm<full/2,'cached seek reread the prefix');
    if(layout.rate===96000){
      const fast=at192k(data),high=queuePlan([track(fast)]);
      assert.equal(high.rate,192000);
      assert.equal(high.bits,24);
      assert(reference(fast).equals(pcm));
      await compare(high,high.entries[0],0,reader(fast),pcm);
      await compare(high,high.entries[0],late,reader(fast),pcm);
      console.log('192 kHz header-only variant matched the original 24-bit stereo PCM');
    }
    await compare(layout,entry,entry.count-1,read,pcm);
    assert.equal(await compare(layout,entry,entry.count,read,pcm),0);
    if(i===0){
      const length=data.readUInt16BE(10);
      for(const offset of [1,length-1,length,length+1,Math.floor(entry.count/2)+7])
        await compare(layout,entry,offset,read,pcm);
      const cold=layout.entries[0];
      assert(await compare(layout,cold,late,read,pcm)>warm,'index leaked between entries');
      assert.equal(await compare(layout,cold,late,read,pcm),warm);
      // Insert virtual FLAC padding blocks. Real frame bytes begin beyond
      // 32-bit file offsets, without allocating or reading the skipped payload.
      const padding=4+0xffffff,extra=257*padding;
      const big=queuePlan([{...item,size:item.size+extra}]);
      const sparse=async(start,end)=>{
        if(start===0)return data.subarray(0,end);
        if(start<42+extra){
          assert.equal((start-42)%padding,0);
          assert.equal(end-start,4);
          return Uint8Array.of(1,255,255,255);
        }
        return data.subarray(start-extra,end-extra);
      };
      await compare(big,big.entries[0],0,sparse,pcm);
      await compare(big,big.entries[0],late,sparse,pcm);
    }
    console.log('Matched',entry.count,'frames at',layout.rate,'Hz,',layout.bits,'bits including seeks');
  }
  console.log('Full-track FFmpeg comparisons passed for',total,'frames plus offset and >4 GiB range checks');

  const layout=queuePlan([item]),entry=layout.entries[0];
  async function drain(read,offset=0,token=signal,program=layout){
    for await(const block of blocks(program,program.entries[0],read,offset,token))assert(block.frames>0);
  }
  const failRead=()=>assert.fail('unexpected read');
  for(const offset of [-1,.5,NaN,Infinity,entry.count+1])
    await assert.rejects(drain(failRead,offset),/Invalid/);
  for(const wrong of [null,new Uint8Array(41),new Uint8Array(43),new ArrayBuffer(42)])
    await assert.rejects(drain(async()=>wrong),/changed/);
  const start=audioStart(file);
  for(const index of [0,42,start,start+7,file.length-1]){
    const bad=Buffer.from(file);
    if(index===42)bad[index]=127;
    else bad[index]^=1;
    await assert.rejects(drain(reader(bad)),/Invalid/);
  }
  for(const data of [file.subarray(0,-1),Buffer.concat([file,Buffer.of(0)])])
    await assert.rejects(drain(reader(data),0,signal,queuePlan([{...item,size:data.length}])),/Invalid/);
  const mismatch=Buffer.from(file);
  mismatch[21]^=1;
  await assert.rejects(drain(reader(mismatch)),/changed/);
  // A 36-bit sample total must be accepted in full, then rejected at the
  // actual premature EOF. Truncating the field to 32 bits would accept EOF.
  const long=queuePlan([track(mismatch)]);
  assert.equal(long.frames,2**32+entry.count);
  const prefix=blocks(long,long.entries[0],reader(mismatch),0,signal);
  assert.equal((await prefix.next()).value.frames,layout.rate/2);
  await assert.rejects(async()=>{for await(const block of prefix)assert(block.frames>0);},/Invalid/);
  // A cached seek must still validate the target frame and its CRC.
  await drain(reader(file));
  const brokenTail=Buffer.from(file);
  brokenTail[brokenTail.length-1]^=1;
  await assert.rejects(drain(reader(brokenTail),entry.count-1),/Invalid/);
  // Corrupt the first subframe with an unterminated unary code. Even an
  // unknown STREAMINFO frame size cannot enlarge the 1 MiB frame guard.
  const stuck=Buffer.from(file);
  stuck.fill(0,12,18);
  stuck[start+8]=1;
  stuck.fill(0,start+9);
  let last=0;
  await assert.rejects(drain(async(a,b)=>{last=b;return stuck.subarray(a,b);}),/Invalid/);
  assert.equal(last-start,MiB);

  const stop=new AbortController();
  stop.abort();
  await assert.rejects(drain(failRead,0,stop.signal),{name:'AbortError'});
  const pending=new AbortController();
  let calls=0;
  await assert.rejects(drain(async(a,b,token)=>{
    assert.equal(token,pending.signal);
    calls++;
    pending.abort();
    return file.subarray(a,b);
  },0,pending.signal),{name:'AbortError'});
  assert.equal(calls,1);
  const seeking=new AbortController();
  await assert.rejects(drain(async(a,b)=>{
    if(a>start)seeking.abort();
    return file.subarray(a,b);
  },entry.count-1,seeking.signal,queuePlan([item])),{name:'AbortError'});
  const playing=new AbortController();
  const stream=blocks(layout,entry,reader(file),0,playing.signal);
  const block=(await stream.next()).value;
  structuredClone(block,{transfer:block.planes.map(p=>p.buffer)});
  assert.equal((await stream.next()).done,false);
  playing.abort();
  await assert.rejects(stream.next(),{name:'AbortError'});
  console.log('Queue bounds, bad ranges, headers, CRC, truncation, trailing data, frame guard and aborts passed');
}
run().catch(error=>{console.error(error.name,String(error.message).slice(0,180));process.exitCode=1;});
