// Launched only by the installed app. The local process pipe carries fixed
// lifecycle signals. Only the MPX bridge communicates with the library.
'use strict';
const {chromium}=require('playwright');
const {Bridge,attach,origin,folderOrigin,childEnv}=require('./tools/client.cjs');
const fs=require('node:fs');
const path=require('node:path');
const {createInterface}=require('node:readline');
const config=JSON.parse(fs.readFileSync(path.join(__dirname,'configuration.json'),'utf8'));
const command='kubectl -n mpx exec -i deployment/library-mpx -c mpx -- /usr/bin/python3 -m mpx.runtime proxy';
const bridge=new Bridge([config.transport,'run',command],{prepareCommand:null});
let ctx,screen,exiting=false,folder,scanner;
if(config.folderIndex){
  const command=[config.python,'-IB',path.join(__dirname,'folder.py'),config.folderIndex];
  folder=new Bridge(command);
  folder.rescan=async()=>{
    if(scanner)return false;
    return new Promise(resolve=>{
      scanner=require('node:child_process').spawn(command[0],[...command.slice(1),'--refresh'],
        {stdio:'ignore',env:childEnv(),cwd:__dirname});
      const finish=success=>{
        scanner=null;
        event('folder_scan',{success});
        resolve(success);
      };
      scanner.on('error',()=>{}); // close follows spawn failure
      scanner.once('close',code=>finish(code===0));
    });
  };
}
const logPath=path.join(process.env.HOME,'Library','Logs','MPX');
function event(name,values={}){
  try{
    fs.mkdirSync(logPath,{recursive:true,mode:0o700});
    const filename=path.join(logPath,'player.log');
    if(fs.existsSync(filename)&&fs.lstatSync(filename).size>1024*1024)
      fs.renameSync(filename,filename+'.previous');
    const fd=fs.openSync(filename,fs.constants.O_APPEND|fs.constants.O_NOFOLLOW|fs.constants.O_CREAT|fs.constants.O_WRONLY,0o600);
    try{
      fs.writeFileSync(fd,JSON.stringify({timestamp:new Date().toISOString(),event:name,version:'0.6.0',...values})+'\n');
    }finally{fs.closeSync(fd);}
  }catch{/* A logging error must not break playback. */}
}
async function stop(code=0){
  if(exiting)return;
  exiting=true;
  event(code?'launch_failed':'player_closed');
  bridge.close();
  folder?.close();
  scanner?.kill();
  setTimeout(()=>process.exit(code),3000).unref();
  await ctx?.close().catch(()=>{});
  process.exit(code);
}
const input=createInterface({input:process.stdin});
input.on('line',line=>{
  if(line==='SHOW')screen?.bringToFront().catch(()=>{});
  if(line==='QUIT')void stop();
});
input.on('close',()=>void stop());
process.on('SIGTERM',()=>void stop());
(async()=>{
  const start=Date.now();
  event('player_start');
  ctx=await chromium.launchPersistentContext(config.profile,{
    env:childEnv(),headless:false,chromiumSandbox:true,viewport:null,serviceWorkers:'block',
    args:['--disable-background-networking','--host-resolver-rules=MAP * ~NOTFOUND',
          '--disable-sync','--no-first-run','--no-default-browser-check','--app=about:blank']
  });
  ctx.on('close',()=>void stop());
  await attach(ctx,bridge,folder);
  screen=ctx.pages()[0]||await ctx.newPage();
  screen.on('pageerror',()=>event('interface_error'));
  screen.on('crash',()=>void stop(1));
  await screen.goto(folder?folderOrigin:origin);
  await screen.bringToFront();
  process.stdout.write('VISIBLE\n');
  event('window_open',{elapsed_ms:Date.now()-start});
  let last='';
  async function observe(){
    if(exiting||screen.isClosed())return;
    try{
      const state=await screen.evaluate(()=>({
        source:location.hostname==='folder.mpx.invalid'?'folder':'hosted',
        online:document.querySelector('#connection')?.classList.contains('online')||false,
        visible:document.visibilityState==='visible',
        tiles:document.querySelectorAll('.tile').length,
        artwork:document.querySelectorAll('#hero img').length>0&&!!document.querySelector('#hero img').naturalWidth
      }));
      const key=[state.source,state.online,state.tiles,state.artwork].join('|');
      if(key!==last){event('library_view',{...state,elapsed_ms:Date.now()-start});last=key;}
    }catch{/* A navigation may interrupt sampling. */}
    if(!exiting)setTimeout(observe,2000).unref();
  }
  void observe();
})().catch(()=>void stop(1));
