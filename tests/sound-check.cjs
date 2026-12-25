'use strict';
const {chromium,webkit}=require('playwright');
const {childEnv}=require('../tools/client.cjs');
async function check(engine){
  const browser=await engine.launch({headless:true,env:childEnv(),
    ...(engine===chromium?{chromiumSandbox:true,args:['--mute-audio','--disable-background-networking']}:{} )});
  try{
    for(const suite of ['dsp','listening']){
      try{
        await require('./'+suite+'.cjs').run(browser);
        console.log(engine.name(),suite,'passed');
      }catch(e){console.error(engine.name(),suite,e);process.exitCode=1;}
    }
  }finally{await browser.close();}
}
(async()=>{for(const engine of [chromium,webkit])await check(engine);})().catch(e=>{
  console.error(e);process.exitCode=1;
});
