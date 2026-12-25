// Feed each final mpx-history-v1 interval once, e.g. from successive export
// pages. Live upserts need a fresh scan. add() returns false and increments
// rejected for bad identities, durations, conflicting tracks or overflow.
// Require play, a positive interval ordinal and 1 ms to 7 days listened.
// Missing/unusable clocks still count towards totals and unplaced_ms.
// As in capture, labels and IDs are limited to 256 code units, genres to 8.
// Exact distinct counts cost one small entry per play (even across tabs),
// plus unique names, tracks, releases and local dates. No interval log.
// summary() sorts these breakdowns and returns detached data. Render names
// as textContent only. Neither labels nor IDs become object property names.
const hour=3600000,day=24*hour,maxSpan=7*day;
const bins=n=>Array(n).fill(0);
const field=(row,key)=>row&&typeof row==='object'?
  Object.getOwnPropertyDescriptor(row,key)?.value:undefined;

function text(value){
  if(typeof value!=='string'||value.length>256||/[\x00-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]/.test(value))return '';
  return value.trim();
}
function id(value){
  return text(value)===value?value:'';
}
const label=(row,key)=>text(field(row,key)).normalize('NFC');

function utc(value){
  if(typeof value!=='string'||(value.length!==24&&value.length!==20))return NaN;
  const ms=Date.parse(value);
  if(!Number.isFinite(ms))return NaN;
  // Date.parse alone normalizes impossible dates and accepts local times.
  const iso=new Date(ms).toISOString();
  return value===iso||value===iso.slice(0,19)+'Z'?ms:NaN;
}

function timeline(){
  // Sunday = 0. Shift to the interval's local clock before taking boundaries.
  const heatmap=Array.from({length:7},()=>bins(24)),calendar=new Map();
  let unplaced_ms=0;
  function add(row,ms){
    const start=utc(field(row,'start_utc')),span=utc(field(row,'end_utc'))-start;
    const offset=field(row,'utc_offset_minutes');
    if(!(span>0&&span<=maxSpan)||!Number.isInteger(offset)||Math.abs(offset)>840){
      unplaced_ms+=ms;
      return;
    }
    // Weight by wall overlap when the two clocks differ. Round cumulative
    // shares, never individual bins, so the final sum is exactly listened_ms.
    const local=start+offset*60000,end=local+span;
    let credited=0;
    for(let at=local;at<end;){
      const date=Math.floor(at/day),h=Math.floor((at-date*day)/hour);
      at=Math.min(end,date*day+(h+1)*hour);
      let cumulative=ms;
      if(at<end){
        // Only a boundary crossing needs division. Long spans can exceed
        // the exact integer range of Number in the intermediate product.
        const weighted=BigInt(at-local)*BigInt(ms);
        cumulative=Number((weighted+BigInt(Math.floor(span/2)))/BigInt(span));
      }
      const share=cumulative-credited;
      if(share){
        heatmap[((date+4)%7+7)%7][h]+=share; // 1970-01-01 was Thursday.
        calendar.set(date,(calendar.get(date)||0)+share);
      }
      credited=cumulative;
    }
  }
  function summary(){
    const hours=bins(24),weekdays=bins(7);
    heatmap.forEach((row,d)=>row.forEach((ms,h)=>{hours[h]+=ms;weekdays[d]+=ms;}));
    return {unplaced_ms,hours,weekdays,heatmap:heatmap.map(row=>row.slice()),
      calendar:Array.from(calendar.keys()).sort((a,b)=>a-b).map(d=>({
        date:new Date(d*day).toISOString().split('T')[0],listened_ms:calendar.get(d)
      }))};
  }
  return {add,summary};
}

const counts=()=>({listened_ms:0,plays:0,skipped:0,ended:0});
function rank(map,key,details){
  if(!map.has(key))map.set(key,{...details,...counts()});
  return map.get(key);
}
function compare(a,b){
  return a<b?-1:a>b?1:0;
}
function ranked(map){
  return Array.from(map.values(),entry=>({...entry})).sort((a,b)=>
    b.listened_ms-a.listened_ms||b.plays-a.plays||compare(a.name,b.name)||
    compare(a.track||a.release,b.track||b.release));
}

export function createInsights(){
  const plays=new Map(),time=timeline(),total=counts();
  const tracks=new Map(),albums=new Map(),artists=new Map(),genres=new Map();
  const unknown={track:counts(),album:counts(),artist:counts(),genre:counts()};
  const repeat_ms={off:0,one:0,album:0,unknown:0};
  let intervals=0,rejected=0,repeats=0;

  // Keep attribution stable through seeks, pauses and metadata changes.
  // Use the first observed snapshot per play, and opaque catalog identities
  // across offline/library versions. Never join recordings by title alone.
  function begin(row,track){
    const release=id(field(row,'release')),artist=label(row,'artist');
    const name=artist.toLowerCase()==='unknown artist'?'':artist;
    const song=track?rank(tracks,track,{track,name:label(row,'title'),artist:name}):unknown.track;
    const album=release?rank(albums,release,{release,name:label(row,'album'),
      artist:label(row,'album_artist'),edition:label(row,'edition')}):unknown.album;
    const performer=name?rank(artists,name.toLowerCase(),{name}):unknown.artist;
    // A multi-genre play earns full credit once in each named genre. Those
    // rankings overlap and should never be added to obtain total time.
    const tags=field(row,'genres'),unique=new Set();
    if(Array.isArray(tags))for(let i=0;i<Math.min(tags.length,8);i++){
      const genre=label(tags,i);
      if(genre)unique.add(rank(genres,genre.toLowerCase(),{name:genre}));
    }
    if(!unique.size)unique.add(unknown.genre);
    const groups=[total,song,album,performer,...unique];
    if(track&&song.plays)repeats++; // Extra distinct plays, independent of mode.
    for(const group of groups)group.plays++;
    return {track:song.track,groups,last:0,outcome:null};
  }

  function add(row){
    const play=id(field(row,'play')),index=field(row,'interval'),ms=field(row,'listened_ms');
    const track=id(field(row,'track'));
    let state=plays.get(play);
    // Catch a repeated latest ordinal without storing an interval set.
    // Earlier rows must still be supplied exactly once by the caller.
    if(!play||!Number.isSafeInteger(index)||index<1||!Number.isSafeInteger(ms)||
       ms<1||ms>maxSpan||!Number.isSafeInteger(total.listened_ms+ms)||
       index===state?.last||(state?.track&&track&&track!==state.track)){
      rejected++;
      return false;
    }
    if(!state){
      state=begin(row,track);
      plays.set(play,state);
    }
    intervals++;
    for(const group of state.groups)group.listened_ms+=ms;
    // Only the highest interval ordinal determines a play's observed
    // outcome. Unknown, pause, seek and handoff never imply a skip or end.
    if(index>state.last){
      const reason=field(row,'end_reason');
      const next=reason==='ended'||reason==='skipped'?reason:null;
      if(state.outcome!==next){
        for(const group of state.groups){
          if(state.outcome)group[state.outcome]--;
          if(next)group[next]++;
        }
      }
      state.last=index;
      state.outcome=next;
    }
    const mode=field(field(row,'context'),'repeat');
    repeat_ms[mode==='one'||mode==='album'||mode==='off'?mode:'unknown']+=ms;
    time.add(row,ms);
    return true;
  }
  function summary(){
    return {...total,intervals,rejected,repeats,repeat_ms:{...repeat_ms},
      unknown_ms:{track:unknown.track.listened_ms,album:unknown.album.listened_ms,
        artist:unknown.artist.listened_ms,genre:unknown.genre.listened_ms},
      tracks:ranked(tracks),albums:ranked(albums),artists:ranked(artists),
      genres:ranked(genres),...time.summary()};
  }
  return {add,summary};
}

// Present only the explicitly requested snapshot. Keep titles and dates out
// of Settings help, live announcements and the rest of the player.
function duration(ms,short=false){
  if(!ms)return '0s';
  if(ms<1000)return short?'<1s':ms+'ms';
  if(ms<60000)return Math.floor(ms/1000)+'s';
  if(short){
    const unit=ms>=hour?hour:60000;
    const value=ms/unit;
    return (value<10?Math.round(value*10)/10:Math.round(value))+(unit===hour?'h':'m');
  }
  const h=Math.floor(ms/hour),m=Math.floor(ms/60000)%60,s=Math.floor(ms/1000)%60;
  return [h&&h+'h',m&&m+'m',s&&s+'s'].filter(Boolean).join(' ');
}

const weekdays=['Sunday','Monday','Tuesday','Wednesday','Thursday','Friday','Saturday'];
const months=['January','February','March','April','May','June',
  'July','August','September','October','November','December'];

// Calendar rows are already sorted local dates. Inspect at most one month,
// using UTC arithmetic to preserve the recorded date in any viewer zone.
function calendarMonth(rows,index){
  const key=rows[index].date.slice(0,-3);
  let first=index,last=index;
  while(first&&rows[first-1].date.slice(0,-3)===key)first--;
  while(last+1<rows.length&&rows[last+1].date.slice(0,-3)===key)last++;
  const date=new Date(key+'-01T00:00:00Z');
  const name=months[date.getUTCMonth()]+' '+date.getUTCFullYear();
  const start=date.getUTCDay();
  date.setUTCMonth(date.getUTCMonth()+1,0);
  const values=bins(date.getUTCDate());
  for(let i=first;i<=last;i++)values[Number(rows[i].date.slice(-2))-1]=rows[i].listened_ms;
  return {name,start,values,previous:first-1,next:last+1};
}

export function renderInsights(root,summary,explain){
  const make=(tag,cls,value)=>{
    const node=root.ownerDocument.createElement(tag);
    if(cls)node.className='insights-'+cls;
    if(value!==undefined)node.textContent=value;
    return node;
  };
  const view=make('section','summary');
  view.setAttribute('aria-label','Listening insights');
  const note=value=>make('p','note',value);
  if(summary.listened_ms){
    const totals=make('dl','totals');
    for(const [title,value] of [['Listening time',duration(summary.listened_ms)],['Plays',summary.plays],
      ['Ended',summary.ended],['Skipped',summary.skipped],['Repeats',summary.repeats]]){
      const item=make('div');
      item.append(make('dt',null,title),make('dd',null,value));
      totals.append(item);
    }
    view.append(totals);
    const columns=make('div','columns');
    columns.append(rankings(summary));
    if(summary.calendar.length)columns.append(patterns(summary));
    view.append(columns);
    if(summary.unplaced_ms)view.append(note(duration(summary.unplaced_ms)+' without a usable local time is included only in totals and rankings.'));
  }else view.append(note('No recorded listening time to show.'));
  if(summary.rejected)view.append(note(summary.rejected+(summary.rejected===1?' invalid interval was':' invalid intervals were')+' excluded.'));
  root.append(view);

  // All controls, including calendar navigation, exist when the parent
  // indexes help. Only the noninteractive lists change after that point.
  function button(title,description,action){
    const b=make('button',null,title);
    b.type='button';
    b.onclick=action;
    return explain(b,title,description);
  }
  function choices(title,options,select){
    const group=make('div','choices');
    group.setAttribute('role','group');
    group.setAttribute('aria-label',title);
    const buttons=options.map(([name,help],i)=>button(name,help,()=>choose(i)));
    function choose(i){
      buttons.forEach((b,j)=>b.setAttribute('aria-pressed',String(i===j)));
      select(i);
    }
    group.append(...buttons);
    choose(0);
    return group;
  }
  function rankings({tracks,albums,artists,genres,unknown_ms}){
    const box=make('div','rankings'),heading=make('h3'),list=make('ol','list'),hint=note('');
    // The button handlers only need the first five entries of each ranking.
    const options=[
      ['Tracks','Rank tracks by listening time. A repeat is another play of the same track, even when repeat mode is off.',tracks.slice(0,5)],
      ['Albums','Rank releases by listening time. Editions with different release IDs stay separate.',albums.slice(0,5)],
      ['Artists','Rank the recorded track artists by listening time.',artists.slice(0,5)],
      ['Genres','Rank genres by listening time. Each genre on a track gets its full listening time.',genres.slice(0,5)]
    ];
    const picks=choices('Rank by listening time',options,i=>{
      const [name,,rows]=options[i],key=name.toLowerCase();
      heading.textContent='Top '+key+' by time';
      list.replaceChildren();
      for(const entry of rows){
        const item=make('li'),line=make('div','entry'),details=make('div'),stats=make('div','amount');
        const title=make('strong',null,entry.name||(i===0?'Untitled track':'Untitled album'));
        title.dir='auto';
        details.append(title);
        const credit=[entry.artist,entry.edition].filter(Boolean).join(' · ');
        if(credit){
          const sub=make('small',null,credit);
          sub.dir='auto';
          details.append(sub);
        }
        stats.append(make('span',null,duration(entry.listened_ms)),
          make('small',null,entry.plays+(entry.plays===1?' play':' plays')));
        line.append(details,stats);
        item.append(line);
        list.append(item);
      }
      const unknown=unknown_ms[key.slice(0,-1)];
      const notes=[];
      if(!rows.length)notes.push('No '+key+' identified.');
      else{
        if(unknown)notes.push(duration(unknown)+' without a known '+key.slice(0,-1)+'.');
        if(i===3)notes.push('A track can count toward several genres.');
      }
      hint.textContent=notes.join(' ');
      hint.hidden=!hint.textContent;
    });
    box.append(heading,picks,list,hint);
    return box;
  }
  function patterns({calendar:rows,hours,weekdays:byDay}){
    const box=make('div','patterns'),heading=make('h3',null,'Recorded local time');
    const nav=make('div','months'),month=make('strong'),days=make('div','days');
    const grid=make('ol'),caption=note('Darker cells show more listening time. Times are rounded.');
    grid.setAttribute('role','list');
    let index=rows.length-1,current;
    function move(direction){
      const target=current[direction];
      if(target<0||target>=rows.length)return;
      index=target;
      draw(2);
    }
    const earlier=button('Earlier','Show the previous month with recorded listening.',()=>move('previous'));
    const later=button('Later','Show the next month with recorded listening.',()=>move('next'));
    nav.append(earlier,month,later);
    days.setAttribute('aria-hidden','true');
    for(const d of weekdays)days.append(make('span',null,d.slice(0,3)));
    const picks=choices('Listening time breakdown',[
      ['Hourly','Compare all 24 hours using the local time recorded when you listened.'],
      ['Weekday','Compare listening time by day of the week across the saved history.'],
      ['Calendar','See daily listening time, starting with the latest recorded month. Shading is relative to that month.']
    ],draw);
    box.append(heading,picks,nav,days,grid,caption);
    return box;

    function draw(mode){
      const calendar=mode===2;
      nav.hidden=earlier.hidden=later.hidden=days.hidden=!calendar;
      let values=mode===0?hours:byDay;
      grid.replaceChildren();
      if(calendar){
        current=calendarMonth(rows,index);
        values=current.values;
        month.textContent=current.name;
        earlier.setAttribute('aria-disabled',String(current.previous<0));
        later.setAttribute('aria-disabled',String(current.next>=rows.length));
        for(let i=0;i<current.start;i++){
          const space=make('li');
          space.setAttribute('aria-hidden','true');
          grid.append(space);
        }
      }
      grid.className='insights-grid insights-'+['hours','weekdays','calendar'][mode];
      grid.setAttribute('aria-label',calendar?current.name:mode===0?'By hour':'By weekday');
      const peak=Math.max(...values);
      values.forEach((ms,i)=>{
        const label=calendar?String(i+1):mode===0?String(i).padStart(2,'0')+':00':weekdays[i];
        const full=calendar?weekdays[(current.start+i)%7]+', '+label+' '+current.name:label;
        const cell=make('li','level-'+(ms?Math.ceil(ms/peak*4):0));
        cell.setAttribute('aria-label',full+', '+(ms?duration(ms):'no recorded time'));
        cell.append(make('span',null,label));
        if(ms)cell.append(make('strong',null,duration(ms,mode!==1)));
        grid.append(cell);
      });
    }
  }
}
