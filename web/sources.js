// Only the desktop bridge with two configured libraries loads this module.
// Switching origins keeps downloaded copies and saved lists scoped to their source.
import {clearVisuals} from './visual.js';
const button=document.querySelector('#source');
const local=location.origin==='https://folder.mpx.invalid';
button.hidden=false;
button.textContent=local?'Windows ▾':'Pi ▾';
button.title='Choose music source';
button.setAttribute('aria-haspopup','dialog');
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
add('p',local?'Windows · Full collection on the shared drive':'Pi · Music copied to your server');
add('p','Each source keeps its own queue, playlists and offline copies. Switching stops playback in this window.');
const change=add('button',local?'Open Pi library':'Open Windows library',()=>{
  location.assign(local?'https://mpx.invalid/':'https://folder.mpx.invalid/');
});
if(local){
  const refresh=add('button','Scan for new music',async()=>{
    refresh.disabled=true;
    change.disabled=true;
    status.textContent='Checking the shared drive…';
    try{
      const reply=await fetch('/rescan',{method:'POST'});
      if(!reply.ok)throw Error();
      status.textContent='Scan complete';
      document.getElementById('library').click();
    }catch{status.textContent='Could not refresh. Check the drive connection and try again.';}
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
button.onclick=()=>dialog.showModal();
