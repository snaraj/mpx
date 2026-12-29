// macOS keeps each library's playback and downloads on its own origin.
import {scanStarted} from './app.js';
import {clearVisuals} from './visual.js';
import {installIntake} from './intake.js';
const button=document.querySelector('#source');
const local=location.origin==='https://folder.mpx.invalid';
const canImport=false;
const connection=document.querySelector('#connection');
connection.dataset.library=local?'Local library':'Server';
connection.title='Library details';
connection.setAttribute('aria-haspopup','dialog');
if(connection.classList.contains('online'))connection.querySelector('b').textContent=connection.dataset.library;
if(canImport){
  button.hidden=false;
  installIntake({
    button,hosted:!local,
    async call(request){
      const wire='/intake\n'+JSON.stringify(request);
      const response=JSON.parse(await window.webkit.messageHandlers.mpx.postMessage(wire));
      if(!response.ok){
        const reason={busy:'Another import is in progress. Try again shortly.',
          cancelled:'Cancelled. No recording was added.',
          invalid:'Check the audio format and tag values.',
          missing:'This draft has expired. Choose the file again.'};
        throw Error(reason[response.error]||'The library could not confirm the import. Check the connection and try again.');
      }
      return response.result;
    },
    refresh:()=>document.getElementById('library').click()
  });
}
const dialog=document.createElement('dialog');
dialog.setAttribute('aria-label','Music source');
document.body.append(dialog);
function add(tag,text,click){
  const item=document.createElement(tag);
  item.textContent=text;
  if(click){item.className='action';item.onclick=click;}
  dialog.append(item);
  return item;
}
add('h2','Music source');
const detail=add('p','');
const retry=add('button','Retry connection',()=>{
  dialog.close();
  connection.onclick();
});
const hint=add('p','Each source keeps its own queue, playlists and offline copies. Switching stops playback in this window.');
const change=add('button',local?'Open server library':'Open local collection',()=>{
  location.assign(local?'https://mpx.invalid/':'https://folder.mpx.invalid/');
});
if(local){
  const refresh=add('button','Scan for new music',async()=>{
    refresh.disabled=true;
    change.disabled=true;
    const finish=scanStarted();
    status.textContent='Checking the shared drive…';
    try{
      const reply=await fetch('/rescan',{method:'POST'});
      if(!reply.ok)throw Error();
      finish(true);
      status.textContent='Scan complete';
      document.getElementById('library').click();
    }catch{finish(false);status.textContent='Could not refresh. Check the drive connection and try again.';}
    finally{refresh.disabled=false;change.disabled=false;}
  });
}
const status=add('p','');
status.setAttribute('role','status');
add('button','Clear display cache',async()=>{
  try{
    await clearVisuals();
    status.textContent='Cached covers and labels cleared. Downloads and playlists are unchanged.';
  }catch{status.textContent='Could not clear the display cache.';}
});
add('button','Close',()=>dialog.close());
connection.addEventListener('click',event=>{
  const online=connection.classList.contains('online');
  retry.hidden=online;
  detail.textContent=local?'Music from your local folder':online?'Connected to your music server':'Your music server is offline. Saved music is still available.';
  event.stopImmediatePropagation();
  dialog.showModal();
},true);
