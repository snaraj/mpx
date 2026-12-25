'use strict';
// Use the licensed developer PCM only. No playback or synthesized signal.
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const {fixtures}=require('./gapless.cjs');

// Independent direct-form calculation with the published 48 kHz numbers
// from ITU-R BS.1770-5, Annex 1, Tables 1 and 2, and equation (2).
function reference48(channels){
  let energy=0;
  for(const plane of channels){
    let x1=0,x2=0,s1=0,s2=0,y1=0,y2=0;
    for(const x of plane){
      const s=1.53512485958697*x-2.69169618940638*x1+1.19839281085285*x2
        +1.69065929318241*s1-0.73248077421585*s2;
      const y=s-2*s1+s2+1.99004745483398*y1-0.99007225036621*y2;
      energy+=y*y;
      x2=x1;x1=x;s2=s1;s1=s;y2=y1;y1=y;
    }
  }
  return 10*Math.log10(energy/channels[0].length)-0.691;
}

async function run(){
  const source=fs.readFileSync(path.join(__dirname,'../web/dsp.js'));
  const {weightedLevel}=await import('data:text/javascript;base64,'+source.toString('base64'));
  assert.equal(typeof weightedLevel,'function');
  const {pcm}=fixtures();
  function excerpt(start,length){
    return [0,2].map(offset=>{
      const plane=new Float32Array(length);
      for(let i=0;i<length;i++)plane[i]=pcm.readInt16LE((start+i)*4+offset)/32768;
      return plane;
    });
  }
  function near(actual,expected,tolerance=1e-9){
    assert.ok(Number.isFinite(actual)&&Math.abs(actual-expected)<=tolerance,
      'Expected '+expected+' ± '+tolerance+' dB, measured '+actual);
  }

  // FFmpeg ebur128=metadata=1, first complete lavfi.r128.M reading per
  // isolated 400 ms window (rounded to 0.001). For rate coverage, interpret
  // the same raw PCM at each indicated rate without resampling it.
  for(const [rate,start,expected] of [
    [44100,0,-12.394],[44100,44100,-14.793],[44100,352800,-15.968],[44100,1323000,-14.428],
    [8000,44100,-26.260],[16000,44100,-20.487],[22050,44100,-16.153],
    [32000,44100,-14.885],[48000,44100,-14.819],[88200,44100,-15.477],
    [96000,44100,-15.443],[176400,44100,-14.700],[192000,44100,-14.736]
  ]){
    const planes=excerpt(start,rate*0.4);
    near(weightedLevel(planes,rate),expected,0.001);
    if(rate===48000)near(weightedLevel(planes,rate),reference48(planes));
  }

  const stereo=excerpt(44100,4097),[left,right]=stereo;
  const original=stereo.map(plane=>plane.slice());
  const level=weightedLevel(stereo,44100);
  near(weightedLevel([right,left],44100),level);
  near(weightedLevel([left.map(x=>-x),right],44100),level);
  near(weightedLevel(stereo.map(plane=>plane.map(x=>x/2)),44100),level-20*Math.log10(2));
  const mono=weightedLevel([left],44100);
  near(weightedLevel([left,left.map(x=>-x)],44100),mono+10*Math.log10(2));
  const silence=new Float32Array(left.length);
  near(weightedLevel([silence,left],44100),mono);
  near(weightedLevel([left,silence],44100),mono);
  near(weightedLevel(stereo,44100),level);
  assert.deepEqual(stereo,original);
  assert.equal(weightedLevel([silence,silence],44100),-Infinity);
  for(const bad of [null,[],[left,right,left],[left,right.subarray(1)],[left,null],
    [new Float32Array()],[new Float64Array(1)],[new Int16Array(1)]]){
    assert.equal(weightedLevel(bad,44100),-Infinity);
  }
  for(const rate of [7999,192001,NaN,Infinity,null,'44100'])
    assert.equal(weightedLevel(stereo,rate),-Infinity);
  for(const value of [NaN,Infinity,-Infinity]){
    const corrupt=right.slice();
    corrupt[corrupt.length-1]=value;
    assert.equal(weightedLevel([left,corrupt],44100),-Infinity);
  }
  console.log('K-weighted excerpt levels passed ITU, FFmpeg, channel, scaling and input checks.');
}
run().catch(error=>{console.error(error.message);process.exitCode=1;});
