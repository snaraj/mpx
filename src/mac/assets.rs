//! Only compiled-in assets are addressable. The modules, styles, DOM and
//! IndexedDB schema come directly from the shared web player.
use super::bridge::Source;
use crate::Result;
use std::borrow::Cow;

pub(super) const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' blob:; media-src 'self' blob:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'; worker-src 'none'; frame-src 'none'; object-src 'none'";

const HTML: &str = include_str!("../../web/index.html");
const APP: &str = include_str!("../../web/app.js");
const LOCAL: &str = include_str!("../../web/local.js");
const SOURCES: &str = include_str!("../../web/sources.js");
const JS: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";

pub(super) fn get(
    path: &str,
    source: Source,
    both: bool,
) -> Result<(&'static str, Cow<'static, str>)> {
    let sources = both || source == Source::Folder;
    let result = match path {
        "" => {
            // Include a meta policy as well: custom scheme implementations
            // can differ in their handling of HTTP response headers.
            let head = format!(
                r#"<meta http-equiv="Content-Security-Policy" content="{}">
<meta name="referrer" content="no-referrer">
<script src="/bridge.js"></script>"#,
                POLICY.replace("frame-ancestors 'none'; ", "")
            );
            let mut html = HTML.replace("<title>", &(head + "\n<title>"));
            if sources {
                html = html.replace(
                    "</head>",
                    r#"<script type="module" src="/sources.js"></script></head>"#,
                );
            }
            ("text/html; charset=utf-8", Cow::Owned(html))
        }
        "style.css" => (CSS, Cow::Borrowed(include_str!("../../web/style.css"))),
        "lists.css" => (CSS, Cow::Borrowed(include_str!("../../web/lists.css"))),
        "explore.css" => (CSS, Cow::Borrowed(include_str!("../../web/explore.css"))),
        "organize.css" => (CSS, Cow::Borrowed(include_str!("../../web/organize.css"))),
        "lists.js" => (JS, Cow::Borrowed(include_str!("../../web/lists.js"))),
        "explore.js" => (JS, Cow::Borrowed(include_str!("../../web/explore.js"))),
        "organize.js" => (JS, Cow::Borrowed(include_str!("../../web/organize.js"))),
        "bridge.js" => (JS, Cow::Borrowed(BRIDGE)),
        "app.js" => (JS, Cow::Owned(player()?)),
        "visual.js" => (JS, Cow::Borrowed(include_str!("../../web/visual.js"))),
        "local.js" => (JS, Cow::Owned(storage()?)),
        "sources.js" if sources => {
            let mut script = SOURCES
                .replace(
                    "location.origin==='https://folder.mpx.invalid'",
                    if source == Source::Folder {
                        "true"
                    } else {
                        "false"
                    },
                )
                .replace(
                    "location.assign(local?'https://mpx.invalid/':'https://folder.mpx.invalid/');",
                    "window.webkit.messageHandlers.mpx.postMessage('switch').catch(()=>{});",
                );
            if !both {
                script.push_str("\nchange.hidden=true;\n");
            }
            if script.contains("https:") {
                return Err("invalid");
            }
            (JS, Cow::Owned(script))
        }
        _ => return Err("missing"),
    };
    Ok(result)
}

// WKURLSchemeTask can omit a POST body. Use reply blocks for the two
// write-capable routes instead. No interpolation of data into executable JS.
const BRIDGE: &str = r#"
'use strict';
(() => {
  const post = body => window.webkit.messageHandlers.mpx.postMessage(body);
  const event = name => post(name).catch(()=>{});
  const read = window.fetch.bind(window);
  // Request tags are scoped to this web view. Withdraw queued work on
  // abort. A write already delivered to the service cannot be undone.
  let sequence=0;
  function request(body,signal) {
    if(!signal)return post(body);
    return new Promise((resolve,reject)=>{
      const tag=sequence=sequence===4294967295?1:sequence+1;
      const aborted=()=>reject(new DOMException('Cancelled','AbortError'));
      if(signal.aborted)return aborted();
      const cancel=()=>post('cancel:'+tag).then(aborted,aborted);
      signal.addEventListener('abort',cancel,{once:true});
      post('@'+tag+'\n'+body).then(
        value=>signal.aborted?aborted():resolve(value),
        error=>signal.aborted?aborted():reject(error)
      ).finally(()=>signal.removeEventListener('abort',cancel));
    });
  }
  window.fetch = async (path, options={}) => {
    if (options.method === 'POST' && (path === '/api' || path === '/rescan')) {
      try {
        const text = await request(path === '/api' ? '/api\n' + options.body : path,options.signal);
        const error = text.startsWith('{"error":') && JSON.parse(text).error;
        if (path === '/rescan' && !error) return new Response(null,{status:204});
        const status = !error ? 200 : error === 'changed' ? 409 : error === 'unavailable' ? 503 : 400;
        return new Response(text,{status,headers:{'Content-Type':'application/json'}});
      } catch(e) {
        if(options.signal?.aborted)throw e;
        return new Response(null,{status:503});
      }
    }
    if (typeof path !== 'string' || !/^\/(art|audio)\//.test(path) || options.method)
      throw Error('Request unavailable');
    return read(path,{...options,credentials:'omit',redirect:'error'});
  };
  // Custom schemes don't always expose secure-context-only randomUUID.
  if (!crypto.randomUUID) {
    Object.defineProperty(crypto,'randomUUID',{value:()=>{
      const b=crypto.getRandomValues(new Uint8Array(16));
      b[6]=(b[6]&15)|64; b[8]=(b[8]&63)|128;
      return Array.from(b,(x,i)=>([4,6,8,10].includes(i)?'-':'')+x.toString(16).padStart(2,'0')).join('');
    }});
  }
  addEventListener('error',()=>event('interface_error'));
  addEventListener('unhandledrejection',()=>event('interface_error'));
  addEventListener('DOMContentLoaded',()=>{
    const audio=document.getElementById('audio');
    audio.disableRemotePlayback=true;
    audio.setAttribute('x-webkit-airplay','deny');
    audio.addEventListener('playing',()=>event('playing'));
    audio.addEventListener('error',()=>event('media_error'));
    let last='';
    function sample() {
      const bits = [document.getElementById('connection')?.classList.contains('online'),
        document.visibilityState==='visible',!!document.querySelector('.tile'),
        !!document.querySelector('#hero img')?.naturalWidth].map(b=>b?'1':'0').join('');
      if (last!==bits) { last=bits; event('view:'+bits); }
    }
    sample();
    setInterval(sample,1500);
  });
})();
"#;

// Save still publishes all three records in the original transaction. The
// verified route and full cover route hash the payloads before completing;
// this also works without crypto.subtle or a second full-sized arrayBuffer.
const SAVE: &str = r#"
export async function verifiedAudio(item,progress,signal) {
  if(!/^[a-f0-9]{32}$/.test(item.id) || !/^[a-f0-9]{64}$/.test(item.sha256))
    throw Error('Recording changed. Refresh the library and try again.');
  if (!Number.isSafeInteger(item.size) || item.size<1 || item.size>512*1024*1024)
    throw Error('Recording too large for a device copy.');
  const res=await fetch(audioUrl(item)+'/verified',{signal});
  if(!res.ok || !res.body)throw Error('Source unavailable. Try again when connected.');
  let n=0, last=-1;
  const stream=res.body.pipeThrough(new TransformStream({transform(value,target) {
    n+=value.byteLength;
    if(n>item.size)throw Error('File changed. Download cancelled.');
    const percent=Math.floor(n/item.size*100);
    if(last!==percent){last=percent;progress(percent);}
    target.enqueue(value);
  }}));
  const blob=await new Response(stream,{headers:{'Content-Type':res.headers.get('Content-Type')}}).blob();
  if(n!==item.size || blob.size!==n)throw Error('Incomplete download');
  return blob;
}
export async function save(item,progress) {
  const audio=await verifiedAudio(item,progress);
  let cover;
  if(item.cover) {
    if(!/^[a-f0-9]{64}$/.test(item.cover))throw Error('Artwork unavailable. Try again.');
    const res=await fetch('/art/'+item.cover);
    if(!res.ok)throw Error('Artwork unavailable. Try again.');
    cover=await res.blob();
  }
"#;

fn storage() -> Result<String> {
    let (before, rest) = LOCAL
        .split_once("async function sha256(blob)")
        .ok_or("invalid")?;
    let tx = "  const tx=(await db).transaction(['audio','covers','catalog']";
    let (_, after) = rest.split_once(tx).ok_or("invalid")?;
    Ok(format!("{before}{SAVE}{tx}{after}"))
}

// Some WebKit/AVFoundation combinations won't open custom-scheme audio.
// Retry once as a verified Blob, only for the still-owned occurrence. A
// pause, handoff or replacement cannot start a delayed play.
const FALLBACK: &str = r#"
let fallback;
audio.onerror=async()=>{
  const failed=()=>notify('Unable to play. Check the source or codec.');
  if(isLocal || audio.src.startsWith('blob:'))return failed();
  if(!ownsTurn() || !loadedTurn() || !current?.sha256 || fallback)return;
  const turn=state, tick=loading, item=current, job=fallback=new AbortController();
  const live=()=>loading===tick&&current===item&&ownsTurn()&&sameTurn(turn,state)&&!job.signal.aborted;
  updateControls();
  try {
    const blob=await verifiedAudio(item,()=>{},job.signal);
    if(!live())return;
    audio.src=URL.createObjectURL(blob);
    void play();
  } catch {if(live())failed();}
  finally {if(fallback===job){fallback=null;updateControls();}}
};
"#;

fn player() -> Result<String> {
    let handler = APP
        .lines()
        .find(|line| line.starts_with("audio.onerror="))
        .ok_or("invalid")?;
    Ok(APP
        .replace(
            "localCover,audioUrl,save",
            "localCover,audioUrl,verifiedAudio,save",
        )
        .replace(
            "window.open('/?controller','_blank','noopener')",
            "window.webkit.messageHandlers.mpx.postMessage('controller').catch(()=>{})",
        )
        .replace(
            "const tick=++loading;",
            "fallback?.abort();fallback=null;const tick=++loading;",
        )
        .replace("!loadedTurn()||!!preparing", "!loadedTurn()||!!fallback||!!preparing")
        .replace("if(replace||!ownsTurn()||pendingEnd)audio.pause();",
            "if(replace||!ownsTurn()||pendingEnd){fallback?.abort();fallback=null;audio.pause();}")
        .replace("pendingPause=state;", "fallback?.abort();fallback=null;pendingPause=state;")
        .replace("if(e.name!=='AbortError')notify(", "if(e.name!=='AbortError'&&!(e.name==='NotSupportedError'&&audio.src.startsWith('mpx:')))notify(")
        .replace(handler, FALLBACK))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn organizer_has_only_its_two_static_routes() {
        for source in [Source::Folder, Source::Hosted] {
            for (path, mime) in [("organize.js", JS), ("organize.css", CSS)] {
                let url = format!("{}{path}", source.document());
                let route = source.path(&url).unwrap();
                let (kind, body) = get(route, source, true).unwrap();
                assert_eq!(kind, mime);
                if kind == JS {
                    assert!(body.contains("export function organize("));
                    assert!(body.contains("call('organize',"));
                } else {
                    assert!(body.contains(".organize"));
                    assert!(!body.contains("@import"));
                }
                assert!(source.path(&format!("{url}?x")).is_err());
                assert!(get(&format!("sub/{route}"), source, true).is_err());
            }
            assert!(get("organize", source, true).is_err());
        }
    }

    #[test]
    fn embedded_document_and_modules_stay_inside_the_policy() {
        let html = get("", Source::Hosted, false).unwrap().1;
        assert!(html.contains("Content-Security-Policy"));
        assert!(html.find("script-src 'self'").unwrap() < html.find("<script").unwrap());
        assert!(POLICY.contains("frame-ancestors 'none'"));
        assert!(!POLICY.contains("unsafe-"));
        for path in [
            "style.css",
            "lists.css",
            "explore.css",
            "organize.css",
            "app.js",
            "bridge.js",
        ] {
            assert!(html.contains(&format!("\"/{path}\"")));
            assert!(!get(path, Source::Hosted, false).unwrap().1.is_empty());
        }
        let app = player().unwrap();
        for path in [
            "explore.js",
            "lists.js",
            "local.js",
            "organize.js",
            "visual.js",
        ] {
            assert!(app.contains(&format!("'./{path}'")));
            assert_eq!(get(path, Source::Hosted, false).unwrap().0, JS);
        }
        assert!(html.contains("id=\"organize\""));
        assert!(app.contains("$('organize').onclick"));
        assert!(app.contains("fetch('/api'"));
        assert!(app.contains("audioUrl,verifiedAudio,save"));
        assert!(app.contains("postMessage('controller')"));
        assert!(!app.contains("window.open("));
        assert!(app.contains("fallback?.abort()"));
        let local = storage().unwrap();
        assert!(local.contains("export async function verifiedAudio"));
        assert!(local.contains("audioUrl(item)+'/verified'"));
        assert!(local.contains("transaction(['audio','covers','catalog'],'readwrite')"));
        assert!(local.contains("export async function rename("));
        assert!(!local.contains("crypto.subtle"));
        for path in [
            "index.html",
            "api",
            "rescan",
            "portable.js",
            "../app.js",
            "src/main.rs",
            "favicon.ico",
            "app.js?x",
            "sources.js",
        ] {
            assert!(get(path, Source::Hosted, false).is_err());
        }
    }

    #[test]
    fn source_selector_respects_both_installation_modes() {
        assert!(!get("", Source::Hosted, false)
            .unwrap()
            .1
            .contains("/sources.js"));
        for source in [Source::Hosted, Source::Folder] {
            let page = get("", source, true).unwrap().1;
            assert!(page.contains("/sources.js"));
            let js = get("sources.js", source, true).unwrap().1;
            assert!(js.contains(&format!("const local={};", source == Source::Folder)));
            assert!(js.contains("postMessage('switch')"));
            assert!(!js.contains("https:"));
            assert!(!js.contains("change.hidden=true"));
        }
        let folder = get("sources.js", Source::Folder, false).unwrap().1;
        assert!(folder.contains("change.hidden=true"));
        assert!(folder.contains("fetch('/rescan'"));
    }
}
