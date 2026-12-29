'use strict';
const assert=require('node:assert/strict');
const {chromium,webkit}=require('playwright');
const {childEnv}=require('../tools/client.cjs');
async function check(engine){
  const browser=await engine.launch({headless:true,env:childEnv(),
    ...(engine===chromium?{chromiumSandbox:true,args:['--mute-audio','--disable-background-networking']}:{} )});
  try{
    for(const suite of ['dsp','listening','diagnostics']){
      try{
        await require('./'+suite+'.cjs').run(browser);
        console.log(engine.name(),suite,'passed');
      }catch(e){console.error(engine.name(),suite,e);process.exitCode=1;}
    }
  }finally{await browser.close();}
}
// Name one engine to run it alone, so both can run side by side.
const engines=[chromium,webkit].filter(e=>process.argv.length<3||process.argv.includes(e.name()));
assert.ok(engines.length,'Unknown browser engine');
(async()=>{for(const engine of engines)await check(engine);})().catch(e=>{
  console.error(e);process.exitCode=1;
});
