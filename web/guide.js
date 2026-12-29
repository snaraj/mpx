// A label, its range and its numeric input share a single description.
// Keep help out of the control's own text, name and event handling.
const descriptions=new WeakMap();
export function explain(target,title,on,off){
  target.dataset.explained='';
  descriptions.set(target,{title,on,off});
  return target;
}

function part(tag,text){
  const element=document.createElement(tag);
  element.textContent=text;
  return element;
}

function content({title,on,off}){
  const box=document.createElement('div');
  box.append(part('strong',title));
  for(const [label,text] of off?[['On',on],['Off',off]]:[['',on]]){
    const line=document.createElement('p');
    if(label)line.append(part('b',label),' ');
    line.append(text);
    box.append(line);
  }
  return box;
}

// One visible tooltip at a time, no listeners on individual faders.
// Build accessible descriptions before focus, including for dynamic filters.
export function settingsHelp(sheet,open){
  const notes=document.createElement('div');
  sheet.append(notes);
  let current,showTimer,leaveTimer,guide,armed=false,keyboard=false;
  const boxes=new Map();
  function hide(){
    clearTimeout(showTimer);
    clearTimeout(leaveTimer);
    if(current)boxes.get(current).hidden=true;
    current=null;
    keyboard=false;
  }
  function index(){
    hide();
    notes.replaceChildren();
    boxes.clear();
    for(const target of sheet.querySelectorAll('[data-explained]')){
      const box=content(descriptions.get(target));
      box.id='soundTip'+boxes.size;
      box.hidden=true;
      box.className='snd-tip';
      box.setAttribute('role','tooltip');
      boxes.set(target,box);
      notes.append(box);
      const items=target.matches('label')?target.querySelectorAll('input'):[target];
      for(const item of items)item.setAttribute('aria-describedby',box.id);
    }
  }
  function show(target,focus=false){
    if(!target||!armed||guide?.open)return;
    clearTimeout(leaveTimer);
    clearTimeout(showTimer);
    if(current===target)return;
    // Keep the previous tip visible during transit over a neighboring
    // control. Only replace it when the pointer settles on that control.
    keyboard=focus;
    showTimer=setTimeout(()=>{
      if(!sheet.open||!target.isConnected||!target.getClientRects().length)return hide();
      if(current)boxes.get(current).hidden=true;
      current=target;
      const tip=boxes.get(target),r=target.getBoundingClientRect();
      const bounds=sheet.getBoundingClientRect();
      if(r.bottom<=bounds.top||r.top>=bounds.bottom||r.left>=bounds.right||r.right<=bounds.left)return hide();
      tip.hidden=false;
      // Fixed positioning escapes the scrolling 31-band strip and sticky footer.
      const gap=8,w=tip.offsetWidth,h=tip.offsetHeight;
      const {clientWidth:width,clientHeight:height}=document.documentElement;
      const x=(r.left+r.right-w)/2;
      const y=r.bottom+gap+h<=height-gap||r.top<height-r.bottom?r.bottom+gap:r.top-h-gap;
      tip.style.left=Math.max(gap,Math.min(width-w-gap,x))+'px';
      tip.style.top=Math.max(gap,Math.min(height-h-gap,y))+'px';
    },focus?80:350);
  }
  sheet.addEventListener('pointerover',e=>{
    if(e.pointerType==='touch'||e.buttons||keyboard)return;
    if(notes.contains(e.target)){
      clearTimeout(leaveTimer);
      clearTimeout(showTimer);
    }else show(e.target.closest('[data-explained]'));
  });
  sheet.addEventListener('pointermove',e=>{
    if(!keyboard||e.pointerType==='touch'||e.buttons||notes.contains(e.target))return;
    keyboard=false;
    const target=e.target.closest('[data-explained]');
    if(target)show(target);
    else hide();
  });
  sheet.addEventListener('pointerout',e=>{
    if(e.pointerType==='touch'||keyboard)return;
    clearTimeout(showTimer);
    if(!current||current.contains(e.relatedTarget)||notes.contains(e.relatedTarget))return;
    clearTimeout(leaveTimer);
    leaveTimer=setTimeout(hide,220);
  });
  sheet.addEventListener('focusin',e=>{
    if(e.target.matches(':focus-visible'))show(e.target.closest('[data-explained]'),true);
  });
  sheet.addEventListener('focusout',hide);
  sheet.addEventListener('pointerdown',hide,true);
  sheet.addEventListener('scroll',e=>{
    if(notes.contains(e.target)||!current&&!keyboard)return;
    // Tab may scroll the dialog or band strip after focusin. Re-anchor
    // once that scroll settles, using the newly visible focus target.
    const focus=keyboard&&document.activeElement?.closest('[data-explained]');
    hide();
    if(focus&&sheet.contains(focus))show(focus,true);
  },true);
  // Rebuilding a section can remove the focused button. Keydown then
  // targets the body. Repeated native dialog cancels can be noncancelable,
  // so dismiss the tip before the browser requests a dialog close.
  document.addEventListener('keydown',e=>{
    if(!armed||!sheet.open||guide?.open||
       (e.target!==document.body&&!sheet.contains(e.target)))return;
    if(e.key==='Escape'&&current&&!boxes.get(current).hidden){
      e.preventDefault();
      e.stopPropagation();
    }
    hide();
  });

  // A touch reader can inspect every setting, even disabled controls,
  // without pressing a destructive button or moving a live gain slider.
  open.onclick=()=>{
    hide();
    const dialog=document.createElement('dialog');
    guide=dialog;
    dialog.id='soundGuide';
    const header=document.createElement('header');
    const heading=part('h2','Settings help'),done=part('button','Done');
    heading.id='soundGuideHeading';
    dialog.setAttribute('aria-labelledby',heading.id);
    done.type='button';
    done.onclick=()=>dialog.close();
    header.append(heading,done);
    dialog.append(header);
    const body=sheet.querySelector('#soundBody');
    for(const section of [body,sheet]){
      const title=section===body?sheet.querySelector('#soundTabs [aria-pressed=true]').textContent:'Player controls';
      dialog.append(part('h3',title));
      for(const target of boxes.keys()){
        if(body.contains(target)!==(section===body)||target===open||target.hidden)continue;
        dialog.append(content(descriptions.get(target)));
      }
    }
    dialog.onclose=()=>{dialog.remove();if(guide===dialog)guide=null;};
    document.body.append(dialog);
    dialog.showModal();
  };
  return {index,activate(){armed=true;},resize(){if(current)hide();},close(){armed=false;hide();guide?.close();}};
}

export const sectionsHelp={
  Equalizer:'Shape bass, midrange and treble using broad groups or individual frequency bands.',
  Filters:'Target a specific frequency. Combine up to 12 filters to fix a resonance or shape the tone.',
  Stereo:'Choose what reaches each ear and adjust balance, width and headphone crossfeed.',
  Dynamics:'Even out loud passages or soften peaks. Both tools can change the sound.',
  Effects:'Blend in a moving second voice with chorus or add a delayed repeat with echo.',
  Presets:'Keep a favorite sound on this device, copy a profile or review settings from another player.',
  Compare:'Compare A and B at similar levels so the louder profile has less of an advantage.',
  Developer:'Record recent playback stages in this window and review a private report before sharing it.',
  History:'Choose whether to keep a private record of playback in this profile. Pause recording to view your results or export them.',
  Devices:'Choose whether the system and connected devices can display track details and control playback.',
  Icon:'Choose how the MPX icon looks. The wizard stays the same, only his colors change.'
};

// The second text is for the Mac app.
export const iconHelp={
  cobalt:['The standard icon, made for light and dark tabs.',
          'The standard icon. On macOS 26 and later it follows the icon style in your Mac’s appearance settings.'],
  night:['The standard colors on a night sky, in light and dark mode.'],
  silver:['One color on mid gray, in light and dark mode.'],
  graphite:['One color on dark gray, in light and dark mode.'],
  amethyst:['One color on violet, in light and dark mode.'],
  ultraviolet:['One color glowing on near-black, in light and dark mode.']
};

export const tuningHelp={
  auto:['Lower the preamp by the estimated EQ boost to leave room for peaks.',
        'Use your preamp setting, subject to a +12 dB EQ peak cap. Loud passages can still clip.'],
  preamp:['Change the level before EQ. Lower it if boosts make loud passages distort. At 0 dB there is no manual gain change.'],
  balance:['Move left to lower the right channel or right to lower the left. At 0% both channels keep their level.'],
  width:['At 0% both ears hear the same mix. 100% preserves the stereo width. Higher values exaggerate differences. Applies to Stereo and Swap.'],
  crossfeed:['Blend low frequencies from each channel into the other ear to soften hard panning on headphones. Set to 0% to keep the channels separate.'],
  dynamics:['Reduce the level of loud passages above the threshold. This can add a slight delay.',
            'Leave the differences between quiet and loud passages unchanged by the compressor.'],
  guard:['Round off loud peaks. This can add audible coloration.',
         'Leave peaks untouched at this stage. Lower the preamp if the output distorts.'],
  threshold:['Set the level where compression starts. Lower values bring more of the music under compression.'],
  ratio:['Set how strongly to reduce peaks. At 4 to 1, a 4 dB rise well above the threshold becomes about 1 dB. At 1 to 1 there is no reduction.'],
  attack:['Set how quickly compression takes effect. Short times catch more of a drum hit. Longer times let the initial impact through.'],
  release:['Set how quickly the level recovers after a loud passage. Short times can cause audible pumping. Longer times smooth the recovery.'],
  chorus:['Blend in a moving, slightly delayed copy to thicken the sound. At 0% the chorus is off.'],
  speed:['Set how fast the chorus moves, in cycles per second. Raise Chorus mix above 0% to hear it.'],
  echo:['Blend in a single delayed copy of the music. At 0% the echo is off.'],
  delay:['Set the time before the echo arrives. Short delays thicken the sound. Longer ones create a distinct repeat. Raise Echo mix above 0% to hear it.']
};

export function bandHelp(f){
  const range=f<60?'deep bass and rumble':f<140?'the weight of bass and kick drums':
    f<300?'warmth in voices and instruments':f<600?'the body of the lower midrange':
    f<1600?'the middle of voices and guitars':f<3500?'vocal clarity and attack':
    f<6500?'presence and sharp consonants':f<11000?'cymbals and sibilance':'air and high overtones';
  return 'Raise to emphasize '+range+' or lower to soften it. Double-click the fader to return to 0 dB.';
}
