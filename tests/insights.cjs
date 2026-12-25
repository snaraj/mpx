'use strict';
// Synthetic v1 rows only. Run with node tests/insights.cjs.
const assert=require('node:assert/strict');
const fs=require('node:fs'),path=require('node:path');
const sum=values=>values.reduce((a,b)=>a+b,0);
const duration=rows=>sum(rows.map(r=>r.listened_ms));
const row=(fields={})=>({
  play:'p',interval:1,track:'song',version:'original',title:'Same title',
  artist:'First',album:'Same album',release:'r',album_artist:'Group',edition:'LP',
  genres:['Jazz','Folk',' Jazz ','folk'],context:{repeat:'off'},
  start_utc:'2024-01-01T00:00:00.000Z',end_utc:'2024-01-01T00:00:01.000Z',
  utc_offset_minutes:0,from_ms:50,to_ms:2050,duration_ms:90000,rate:2,
  listened_ms:1000,end_reason:'paused',...fields
});

function reconcile(s){
  for(const key of ['hours','weekdays','heatmap','calendar']){
    const ms=key==='calendar'?duration(s.calendar):sum(s[key].flat());
    assert.equal(ms+s.unplaced_ms,s.listened_ms,key);
  }
  assert.equal(sum(Object.values(s.repeat_ms)),s.listened_ms);
  for(const key of ['artist','album','track']){
    assert.equal(duration(s[key+'s'])+s.unknown_ms[key],s.listened_ms,key);
  }
  assert(s.ended+s.skipped<=s.plays);
  assert(s.repeats<=s.plays);
}

function playback(createInsights){
  const stats=createInsights();
  reconcile(stats.summary());
  const first=row({listened_ms:750});
  assert(stats.add(first));
  first.genres.length=0;
  first.artist='Changed';
  const before=stats.summary();
  assert.equal(before.listened_ms,750);
  assert.equal(before.plays,1);
  assert.equal(before.skipped+before.ended,0);

  // Interleaved windows, out-of-order intervals, identical titles on
  // different releases, and a second play of the same song while offline.
  assert(stats.add(row({play:'q',track:'other',release:'s',artist:'Second',
    genres:['Jazz'],end_reason:'skipped',context:{repeat:'album'}})));
  assert(stats.add(row({interval:3,end_reason:'ended',context:{repeat:'one'}})));
  assert(stats.add(row({interval:2,end_reason:'seek',listened_ms:250})));
  assert(stats.add(row({play:'again',version:'updated',genres:['Folk'],
    listened_ms:300,end_reason:'ended',context:{repeat:'off',source:'offline'}})));
  const s=stats.summary();
  reconcile(s);
  assert.equal(s.intervals,5);
  assert.equal(s.plays,3);
  assert.equal(s.listened_ms,3300);
  assert.equal(s.ended,2);
  assert.equal(s.skipped,1);
  assert.equal(s.repeats,1);
  assert.deepEqual(s.repeat_ms,{one:1000,album:1000,off:1300,unknown:0});
  assert.deepEqual(s.tracks.map(t=>[t.track,t.plays,t.listened_ms,t.skipped,t.ended]),
    [['song',2,2300,0,2],['other',1,1000,1,0]]);
  assert.deepEqual(s.albums.map(a=>a.release),['r','s']);
  assert.equal(s.albums[0].artist,'Group');
  assert.equal(s.albums[0].edition,'LP');
  assert.deepEqual(s.artists.map(a=>[a.name,a.listened_ms]),[['First',2300],['Second',1000]]);
  assert.deepEqual(s.genres.map(g=>[g.name,g.listened_ms,g.plays]),
    [['Jazz',3000,2],['Folk',2300,2]]);
  assert.equal(before.tracks[0].plays,1);
  s.tracks[0].plays=900;
  s.heatmap[1][0]=900;
  s.repeat_ms.one=900;
  s.calendar[0].listened_ms=900;
  assert.equal(stats.summary().tracks[0].plays,2);
  reconcile(stats.summary());

  assert(stats.add(row({play:'q',track:'other',interval:2,end_reason:'handoff'})));
  assert.equal(stats.summary().skipped,0);
  assert(stats.add(row({play:'q',track:'other',interval:3,end_reason:'ended'})));
  assert.equal(stats.summary().ended,3);
  const top=stats.summary().artists[0];
  assert.equal(top.name,'Second');
  assert.equal(top.skipped,0);
  assert.equal(top.ended,1);
}

function clock(createInsights){
  const stats=createInsights();
  // UTC+05:45, 500 of 2000 wall ms on leap day. 1501 ms actually heard.
  assert(stats.add(row({start_utc:'2024-02-29T18:14:59.500Z',end_utc:'2024-02-29T18:15:01.500Z',
    utc_offset_minutes:345,listened_ms:1501})));
  // A half-open interval ending at local midnight adds no time to Jan 1.
  assert(stats.add(row({play:'west',start_utc:'2024-01-01T03:29:59.999Z',
    end_utc:'2024-01-01T03:30:00.000Z',utc_offset_minutes:-210,listened_ms:1})));
  const s=stats.summary();
  reconcile(s);
  assert.deepEqual(s.calendar,[
    {date:'2023-12-31',listened_ms:1},{date:'2024-02-29',listened_ms:375},
    {date:'2024-03-01',listened_ms:1126}
  ]);
  assert.equal(s.heatmap[4][23],375);
  assert.equal(s.heatmap[5][0],1126);
  assert.equal(s.hours[23],376);
  assert.deepEqual(s.weekdays,[1,0,0,0,375,1126,0]);

  // A repeated local hour in fall, with a different offset in each row.
  for(const [interval,hour,offset] of [[1,'05',-240],[2,'06',-300]]){
    const prefix='2024-11-03T'+hour+':30:0';
    assert(stats.add(row({play:'fall',interval,utc_offset_minutes:offset,
      start_utc:prefix+'0.000Z',end_utc:prefix+'1.000Z'})));
  }
  assert.equal(stats.summary().heatmap[0][1],2000);
  reconcile(stats.summary());

  // Three equal wall slices, two milliseconds of credit. Rounding each
  // slice independently would create a third millisecond.
  const short=createInsights();
  assert(short.add(row({start_utc:'1969-12-31T23:00:00.000Z',
    end_utc:'1970-01-01T02:00:00.000Z',listened_ms:2})));
  const split=short.summary();
  reconcile(split);
  assert.equal(split.heatmap[3][23],1);
  assert.equal(split.heatmap[4][0],0);
  assert.equal(split.heatmap[4][1],1);

  const week=createInsights();
  assert(week.add(row({end_utc:'2024-01-08T00:00:00.000Z',listened_ms:604799999})));
  const w=week.summary();
  reconcile(w);
  assert.equal(w.calendar.length,7);
  assert.equal(w.heatmap.flat().filter(n=>n===3600000).length,167);
  assert.equal(w.heatmap.flat().filter(n=>n===3599999).length,1);
}

function invalid(createInsights){
  const stats=createInsights();
  const bad=[null,[],false,'string',{},Object.create(row()),row({interval:0}),
    row({interval:'1'}),row({play:' '}),row({play:'a'.repeat(257)}),
    ...[0,-10,0.5,null,{},'123',Infinity,NaN,604800001].map(listened_ms=>row({listened_ms}))];
  for(const record of bad)assert.equal(stats.add(record),false);
  assert.equal(stats.summary().rejected,bad.length);
  assert.equal(stats.summary().plays,0);
  const invalidClock=[{utc_offset_minutes:null},{utc_offset_minutes:841},
    {utc_offset_minutes:0.5},{start_utc:'2024-02-30T00:00:00.000Z',end_utc:'2024-03-01T00:00:01.000Z'},
    {end_utc:'2024-01-01T00:00:01'}, {end_utc:'2024-01-01T00:00:00.000Z'},
    {end_utc:'2023-12-31T23:59:59.000Z'},{end_utc:'9999-12-01T00:00:00.000Z'}];
  for(const [index,fields] of invalidClock.entries()){
    assert(stats.add(row({play:String(index),track:null,release:'',artist:'Unknown artist',
      genres:[null,' ',{}],context:null,end_reason:'unknown',...fields})));
  }
  const s=stats.summary();
  reconcile(s);
  assert.equal(s.unplaced_ms,invalidClock.length*1000);
  assert.equal(s.calendar.length,0);
  assert.equal(s.repeat_ms.unknown,s.listened_ms);
  assert.equal(s.skipped+s.ended+s.repeats,0);
  for(const key of ['track','album','artist','genre']){
    assert.deepEqual(s[key+'s'],[]);
    assert.equal(s.unknown_ms[key],s.listened_ms);
  }
  assert(stats.add(row()));
  assert.equal(stats.add(row()),false);
  assert.equal(stats.add(row({track:'conflict',interval:2})),false);
  assert.equal(stats.summary().rejected,bad.length+2);
  assert.equal(stats.summary().listened_ms,s.listened_ms+1000);
}

function inert(createInsights){
  const stats=createInsights();
  const names=['toString','__proto__','constructor','<b>Text & "quotes"</b>'];
  const unexpected=()=>{throw Error('read untrusted accessor');};
  for(const name of names){
    const input=row({artist:name,play:name,track:name,release:name,genres:[name,name],
      context:{repeat:name},end_reason:name,title:{toString:unexpected}});
    Object.defineProperty(input,'album',{get:unexpected});
    Object.defineProperty(input.genres,2,{get:unexpected});
    assert(stats.add(input));
  }
  const s=stats.summary();
  reconcile(s);
  assert.equal(s.ended+s.skipped,0);
  assert.equal(s.repeat_ms.unknown,4000);
  assert.deepEqual(s.artists.map(a=>a.name),names.sort());
  assert.deepEqual(s.genres.map(g=>g.name),names);
  assert.equal(s.tracks.length,4);
  assert.equal(s.albums.length,4);
  assert.equal({}.listened_ms,undefined);
  assert.deepEqual(JSON.parse(JSON.stringify(s)),s);
}

function volume(createInsights){
  const stats=createInsights(),input=row(),plays=20000;
  // Five passes over interleaved plays. Reuse the input object, with a new
  // ordinal and updated counters, to catch retaining references to rows.
  for(let i=1;i<=5;i++){
    input.interval=i;
    input.end_reason=i===5?'ended':'interrupted';
    input.listened_ms=i;
    for(let j=0;j<plays;j++){
      input.play='p'+j;
      input.track='t'+(j%100);
      assert(stats.add(input));
    }
    assert.equal(stats.summary().plays,plays);
  }
  const s=stats.summary();
  reconcile(s);
  assert.equal(s.intervals,100000);
  assert.equal(s.listened_ms,300000);
  assert.equal(s.ended,plays);
  assert.equal(s.repeats,plays-100);
  assert.equal(s.tracks.length,100);
  assert(s.tracks.every(t=>t.plays===200&&t.ended===200&&t.listened_ms===3000));
  assert.equal(s.artists[0].plays,plays);
  assert.equal(s.calendar.length,1);
}

// A small local DOM fixture exercises the synchronous Settings contract.
// It has no parser, browser storage, global document or media surface.
function panel(renderInsights,summary){
  class Element {
    constructor(tag){
      this.tag=tag;
      this.ownerDocument=doc;
      this.children=[];
      this.attributes=new Map();
      this.value='';
    }
    set innerHTML(_){assert.fail('HTML sink');}
    set textContent(value){this.value=String(value);this.children=[];}
    get textContent(){return this.value+this.children.map(c=>c.textContent).join('');}
    setAttribute(key,value){this.attributes.set(key,String(value));}
    getAttribute(key){return this.attributes.get(key);}
    append(...items){this.children.push(...items);}
    replaceChildren(...items){this.children=items;}
  }
  const doc={createElement:tag=>new Element(tag)},root=new Element('div'),help=new Map();
  renderInsights(root,summary,(el,title,description)=>{
    assert(!help.has(el)&&title&&description);
    help.set(el,title+' '+description);
    return el;
  });
  const walk=el=>[el,...el.children.flatMap(walk)];
  const nodes=()=>walk(root);
  const buttons=()=>nodes().filter(e=>e.tag==='button');
  const pick=name=>buttons().find(b=>b.textContent===name);
  const find=name=>nodes().find(e=>e.className?.split(' ').includes('insights-'+name));
  return {root,help,buttons,pick,find,nodes};
}

function presentation(createInsights,renderInsights){
  const stats=createInsights();
  const empty=panel(renderInsights,stats.summary());
  assert.match(empty.root.textContent,/No recorded listening/);
  assert.equal(empty.buttons().length,0);
  assert(!stats.add(null));
  assert(stats.add(row({play:'broken-clock',utc_offset_minutes:null,artist:'',track:'',release:'',genres:[]})));
  const missing=panel(renderInsights,stats.summary());
  assert.match(missing.root.textContent,/without a usable local time/);
  assert.match(missing.root.textContent,/1 invalid interval/);
  assert.match(missing.root.textContent,/No tracks identified/);
  assert.equal(missing.find('grid'),undefined);

  const literal='<img src=x onerror=bad()>',data=createInsights();
  assert(data.add(row({play:'first',track:'internal-id',title:literal,artist:'An artist',
    release:'release-id',album:'An album',edition:'Edition',end_reason:'ended',
    start_utc:'2024-03-01T00:59:59.000Z',end_utc:'2024-03-01T01:00:00.000Z',
    utc_offset_minutes:-60,listened_ms:1000})));
  assert(data.add(row({play:'second',track:'internal-id',title:literal,
    start_utc:'2025-07-01T01:00:00.000Z',end_utc:'2025-07-01T02:00:00.000Z',
    listened_ms:3600000,end_reason:'skipped'})));
  for(let i=0;i<1000;i++)assert(data.add(row({play:'unique'+i,track:'id'+i,
    title:'Other '+i,listened_ms:50})));
  const {root,buttons,pick,find,help,nodes}=panel(renderInsights,data.summary());
  const original=buttons();
  assert.equal(original.length,9);
  assert.equal(help.size,original.length);
  assert(original.every(b=>b.type==='button'&&help.has(b)));
  assert.doesNotMatch([...help.values()].join(' '),/internal-id|An artist|<img|2024/);
  assert.equal(find('list').children.length,5);
  assert(find('list').textContent.includes(literal));
  assert(!nodes().some(e=>e.tag==='img'));
  assert.doesNotMatch(root.textContent,/internal-id|release-id/);
  assert.deepEqual(find('totals').children.map(item=>item.textContent),
    ['Listening time1h 51s','Plays1002','Ended1','Skipped1','Repeats1']);
  assert.equal(find('hours').children.length,24);
  assert(pick('Earlier').hidden&&pick('Later').hidden);
  for(const [name,expected] of [['Albums','An album'],['Artists','An artist'],['Genres','Jazz'],['Tracks',literal]]){
    pick(name).onclick();
    assert.equal(pick(name).getAttribute('aria-pressed'),'true');
    assert(find('list').textContent.includes(expected));
  }
  pick('Weekday').onclick();
  assert.equal(find('weekdays').children.length,7);
  assert.equal(find('weekdays').children[2].getAttribute('aria-label'),'Tuesday, 1h');
  pick('Calendar').onclick();
  assert.equal(find('calendar').getAttribute('aria-label'),'July 2025');
  assert.equal(pick('Later').getAttribute('aria-disabled'),'true');
  assert(!pick('Earlier').hidden);
  pick('Earlier').onclick();
  assert.equal(find('calendar').getAttribute('aria-label'),'February 2024');
  assert.equal(find('calendar').children.length,4+29);
  assert.equal(find('calendar').children.at(-1).getAttribute('aria-label'),'Thursday, 29 February 2024, 1s');
  pick('Earlier').onclick();
  assert.equal(pick('Earlier').getAttribute('aria-disabled'),'true');
  assert.equal(find('calendar').getAttribute('aria-label'),'January 2024');
  pick('Later').onclick();
  pick('Hourly').onclick();
  assert(pick('Earlier').hidden&&pick('Later').hidden);
  assert.equal(find('hours').children[23].getAttribute('aria-label'),'23:00, 1s');
  pick('Calendar').onclick();
  assert.equal(find('calendar').getAttribute('aria-label'),'February 2024');
  assert.equal(buttons().filter(b=>b.getAttribute('aria-pressed')==='true').length,2);
  assert.equal(buttons().length,original.length);
  original.forEach((b,i)=>assert.equal(buttons()[i],b));
  assert(nodes().length<200);
}

async function run(){
  const source=fs.readFileSync(path.join(__dirname,'../web/insights.js'));
  const {createInsights,renderInsights}=await import('data:text/javascript;base64,'+source.toString('base64'));
  for(const test of [playback,clock,invalid,inert,volume])test(createInsights);
  presentation(createInsights,renderInsights);
  console.log('Insights passed playback, local time, invalid rows, inert metadata, 100,000 intervals and presentation');
}
run().catch(error=>{console.error(error);process.exitCode=1;});
