// The six icons people can choose in Settings. They share one drawing. The one
// in use also stands beside the name at the top of the page.
// A browser shows the choice in its tab, and this page remembers it. The Mac
// app remembers it for all its windows and shows it in the Dock.
// tools/icon.py writes this part.
const letters='54321qHhdYBbWwvuMmSsKRrPpENn';
const colors={
cobalt:'eef4ff d5e1fa 9fb2dd 7f96cb 6c84bd 6389ff 345cf0 2a43c4 1f2b86 9db4ee 16224a 0e1735 f4f0e8 c2c7e0 98a1cc 5868ab ffffff cdd5f1 dc9c73 a9614b 16204a dfe8ff 7386c2 33417a 1d284f ff8a3c 16224a 43579f',
night:'12172b 0d1122 0a0e1c 080b17 060811 86a3ff 4f7bff 3859d2 22388f ffffff dfe8ff 9fb2dd f4f0e8 c2c7e0 8e97c6 c2c7e0 ffffff cdd5f1 e2a57d a9614b 3a4883 eef4ff 93a4dc 5868ab 36426f ff8a3c ffffff b4c4f4',
silver:'8a8b92 7d7e85 6e6f76 5f6067 51525a e6e7eb bcbdc4 5f6067 4a4b52 ffffff f6f6f9 d4d5da f6f6f9 c6c7cd 9b9ca3 404147 ffffff d4d5da 9b9ca3 51525a 404147 ffffff e6e7eb bcbdc4 404147 ffffff ffffff d4d5da',
graphite:'3d3d41 343438 2b2b2e 222225 1a1a1c b9bac0 8b8c92 606167 47484d ffffff e6e6ea b9bac0 f2f2f4 b9bac0 8b8c92 75767c ffffff d0d1d6 a0a1a7 606167 525359 ffffff b9bac0 75767c 525359 ffffff ffffff b9bac0',
amethyst:'8c7be2 7c6ad7 6c59c8 5b48b4 4b399e dad1fe ae9cf6 4b399e 35277c ffffff f6f2ff cbbff8 f6f2ff cbbff8 9c8ae8 3f2f8a ffffff dad1fe 9c8ae8 5b48b4 35277c ffffff dad1fe ae9cf6 35277c ffffff ffffff cbbff8',
ultraviolet:'2c2440 251e35 1e192b 181422 120f19 9a7bff 7352ea 5843b6 3a2880 ece5ff cbbbff 9f89ef cbbbff 9f89ef 7a63d0 5843b6 ece5ff b5a1fa 8a70ec 4d3a99 4d3a99 ece5ff 9f89ef 6f58cf 4d3a99 ece5ff cbbbff 8a70ec'
};
const tile=`
444444444445455555555555555555555555
444444444444545555555555555555555555
444444444444444445455555555555555555
444444444444444454545555555N55555555
444444444444444444444445455NN5555555
4444444444HH444444444454545NNN555555
344444444qHHHH4444444444444NnNN55555
43444444ddHHHhhh44444444444N54N45555
333334344dHqHHHh44444444444N44N44545
333333434HHqqHHhd4444444444N4Nn44454
333333333qqqHHHhhh444444NNNN44444444
33333333HHHqqHHHHh44444NNNNN44444444
33333333qqqqqHHHhhd4444NNNNn44444444
33333333qqHHHHHHhhd44444NNn444444444
3333333HqqqHHHHHhhd3343444444N444444
333333BYYBBBBBbbbbbHHHH344444NN44444
233HHHHHBBBBBBbbbbHHHHHh33343Nn44444
323333qqHHHHHHHHHHHHHHh333334N444444
222323uWWWhhhhhhhhhhhd33333NNN343434
222232uWWWwWWwSSSSsWwu33333NNn334343
22222uWWWwWWWwSSSSsMMwu3333333333333
22222uWWwWWWwMMSSsMMMmu3333333333333
22222uWWwWMMMMMMsMMMMmu33PEEp3333333
222222uWwMMMMMMMmKMMmu333PPPPp333333
222222uWwwMMMMmmwWKKmu233rPPPp333333
2222222uwWwmmmwWwWvKKR323rPPPp333333
2222222uuWwWwWwWwWvu22PP2PPPPp333333
222222222uuWwWwWwWvu222PPPPPpp333333
1112122222uWuWwWwWu222222pppp2232333
1111212222uuuWwWuuu22222222222223233
111111121212uWuWu2222222222222222222
111111112121uuuWu2222222222222222222
111111111111121u12222222222222222222
111111111111112121222222222222222222
111111111111111111121222222222222222
111111111111111111112122222222222222
`;
const tab=`
..4445555555N5..
.44HHh445555NN5.
44HHHHh44445N5N5
34d4HHHh4444N555
333qHHHh44NNN444
33qHHHHHh4NNn444
33YBBBBbb4444444
HHHHHHHHHHh34444
2uWWhhhhh3333334
2uWWWSSsWu333333
2uWwMSSMMMu3PEp3
22uMMMMKMu23PPPp
12uwMmwWKKR2PPPp
111uwWwu22PPPPPp
.111uWu22222ppp.
..111u11112222..
`;
// End of that part.
export const icons={cobalt:'Cobalt',night:'Night',silver:'Silver',
  graphite:'Graphite',amethyst:'Amethyst',ultraviolet:'Ultraviolet'};
const key='mpx.icon.v1',app=location.protocol==='mpx:';
// The launcher on Android cannot follow a choice.
export const available=location.href!=='https://mpx.invalid/portable/';

// One shape for each color, made of rows of sharp pixels.
function shapes(drawing,name){
  const inks=colors[name].split(' '),paths={};
  drawing.trim().split('\n').forEach((row,y)=>{
    for(const run of row.matchAll(/([^.])\1*/g)){
      const color='#'+inks[letters.indexOf(run[1])],width=run[0].length;
      paths[color]=(paths[color]??'')+`M${run.index} ${y}h${width}v1h-${width}z`;
    }
  });
  return Object.entries(paths);
}

export function picture(name){
  const make=tag=>document.createElementNS('http://www.w3.org/2000/svg',tag),image=make('svg');
  for(const [k,v] of Object.entries({viewBox:'0 0 36 36','shape-rendering':'crispEdges','aria-hidden':'true'}))image.setAttribute(k,v);
  for(const [color,d] of shapes(tile,name)){
    const path=make('path');
    path.setAttribute('fill',color);
    path.setAttribute('d',d);
    image.append(path);
  }
  return image;
}

let current='cobalt',unsaved=false,url;
const link=document.querySelector('link[rel=icon]'),original=link?.getAttribute('href');
const mark=document.querySelector('.brand svg');
function show(){
  mark?.replaceChildren(...picture(current).children);
  if(app||!available)return;
  if(url)URL.revokeObjectURL(url);
  url=current==='cobalt'?null:URL.createObjectURL(new Blob([
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" shape-rendering="crispEdges">',
    ...shapes(tab,current).map(([color,d])=>`<path fill="${color}" d="${d}"/>`),'</svg>'],{type:'image/svg+xml'}));
  link?.setAttribute('href',url??original);
}

// Choose an icon, or only ask for the one in use. Returns that icon and
// whether it will still be there next time. A choice that could not be saved
// stays with this window until one can be.
export async function choose(name){
  if(app){
    name=await window.webkit.messageHandlers.mpx.postMessage(name?'icon:'+name:'icon');
    if(name!==current||!mark?.firstChild){current=name;show();}
    return [current,true];
  }
  let kept=true;
  try{
    if(name){unsaved=true;localStorage.setItem(key,name);unsaved=false;}
    else if(unsaved)kept=false;
    else name=localStorage.getItem(key)??'cobalt';
  }catch{kept=false;}
  if(name&&Object.hasOwn(icons,name)&&name!==current){current=name;show();}
  return [current,kept];
}

// The app answers a moment later, so its page starts without a picture. Another
// window can change the icon, and then this one follows when it gets the focus.
if(app){
  const follow=()=>choose().catch(()=>{if(!mark?.firstChild)show();});
  follow();
  addEventListener('focus',follow);
}else{
  show();
  if(available){
    choose();
    addEventListener('storage',event=>{if(!event.key||event.key===key)choose();});
  }
}
