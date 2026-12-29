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
const SVG: &str = "image/svg+xml; charset=utf-8";

pub(super) fn get(
    path: &str,
    source: Source,
    both: bool,
) -> Result<(&'static str, Cow<'static, str>)> {
    let sources = both || source == Source::Folder || option_env!("MPX_NATIVE_IMPORT").is_some();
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
                    r#"<link rel="stylesheet" href="/intake.css"><script type="module" src="/sources.js"></script></head>"#,
                );
            }
            ("text/html; charset=utf-8", Cow::Owned(html))
        }
        "insights.css" => (CSS, Cow::Borrowed(include_str!("../../web/insights.css"))),
        "sound.css" => (CSS, Cow::Borrowed(include_str!("../../web/sound.css"))),
        "guide.js" => (JS, Cow::Borrowed(include_str!("../../web/guide.js"))),
        "icons.js" => (JS, Cow::Borrowed(include_str!("../../web/icons.js"))),
        "history.js" => (JS, Cow::Borrowed(include_str!("../../web/history.js"))),
        "insights.js" => (JS, Cow::Borrowed(include_str!("../../web/insights.js"))),
        "diagnostics.js" => (JS, Cow::Borrowed(include_str!("../../web/diagnostics.js"))),
        "sound.js" => (JS, Cow::Borrowed(include_str!("../../web/sound.js"))),
        "profiles.js" => (JS, Cow::Borrowed(include_str!("../../web/profiles.js"))),
        "dsp.js" => (JS, Cow::Borrowed(include_str!("../../web/dsp.js"))),
        "style.css" => (CSS, Cow::Borrowed(include_str!("../../web/style.css"))),
        "lists.css" => (CSS, Cow::Borrowed(include_str!("../../web/lists.css"))),
        "explore.css" => (CSS, Cow::Borrowed(include_str!("../../web/explore.css"))),
        "organize.css" => (CSS, Cow::Borrowed(include_str!("../../web/organize.css"))),
        "lists.js" => (JS, Cow::Borrowed(include_str!("../../web/lists.js"))),
        "explore.js" => (JS, Cow::Borrowed(include_str!("../../web/explore.js"))),
        "gapless.js" => (JS, Cow::Borrowed(include_str!("../../web/gapless.js"))),
        "organize.js" => (JS, Cow::Borrowed(include_str!("../../web/organize.js"))),
        "favicon.svg" => (SVG, Cow::Borrowed(include_str!("../../web/favicon.svg"))),
        "bridge.js" => (JS, Cow::Borrowed(BRIDGE)),
        "app.js" => (JS, Cow::Owned(player()?)),
        "visual.js" => (JS, Cow::Borrowed(include_str!("../../web/visual.js"))),
        "local.js" => (JS, Cow::Owned(storage())),
        "intake.js" if sources => (JS, Cow::Borrowed(include_str!("../../web/intake.js"))),
        "intake.css" if sources => (CSS, Cow::Borrowed(include_str!("../../web/intake.css"))),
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
                script.push_str("\nchange.hidden=true;hint.hidden=true;\n");
            }
            let can_import = match source {
                Source::Hosted => option_env!("MPX_NATIVE_IMPORT").is_some(),
                Source::Folder => option_env!("MPX_NATIVE_TRANSPORT").is_none(),
            };
            if can_import {
                script = script.replace("const canImport=false;", "const canImport=true;");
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
        const status = !error ? 200 : error === 'changed' ? 409 : error === 'busy' ? 429 : error === 'unavailable' ? 503 : 400;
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

// Offline saves use the same checked ranges, persisted chunks and full digest
// in both clients. Only playback fallback needs this native-only URL. The
// scheme handler withholds the final block until its streaming SHA-256 matches.
const VERIFIED_AUDIO: &str = r#"
export async function verifiedAudio(item,progress,signal) {
  validate(item);
  const res=await fetch(audioUrl(item)+'/verified',{signal});
  if(res.status!==200 || !res.body || res.headers.get('Content-Type')!==item.mime ||
      res.headers.get('Content-Length')!==String(item.size)){
    res.body?.cancel().catch(()=>{});
    throw Error('Source unavailable. Try again when connected.');
  }
  // Give WebKit ownership of the response Blob. Do not mirror the entire
  // stream into a second JS response, or publish it as an offline copy.
  const blob=await res.blob();
  check(signal);
  if(blob.size!==item.size)throw Error('Incomplete download');
  progress(100);
  return blob;
}
"#;

fn storage() -> String {
    format!("{LOCAL}{VERIFIED_AUDIO}")
}

// Some WebKit/AVFoundation combinations won't open custom-scheme audio.
// Retry once as a verified Blob, only for the still-owned occurrence. A
// pause, handoff or replacement cannot start a delayed play.
const FALLBACK: &str = r#"
let fallback;
async function nativeFailure(attempt){
  if(!liveNative(attempt))return;
  if(isLocal||audio.src.startsWith('blob:'))return stopFailedNative(attempt);
  if(!current?.sha256||fallback)return;
  report.log(attempt.operation,'media.retry');
  const job=fallback=new AbortController();
  updateControls();
  try {
    const blob=await verifiedAudio(attempt.item,()=>{},job.signal);
    if(!liveNative(attempt)||job.signal.aborted)return;
    audio.src=URL.createObjectURL(blob);
    void play();
  } catch {if(!job.signal.aborted)stopFailedNative(attempt);}
  finally {if(fallback===job){fallback=null;updateControls();}}
}
"#;

fn player() -> Result<String> {
    let handler = APP
        .lines()
        .find(|line| *line == "const nativeFailure=stopFailedNative;")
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
        .replace("if(replace||!ownsTurn()||pendingEnd)sound.pause();",
            "if(replace||!ownsTurn()||pendingEnd){fallback?.abort();fallback=null;sound.pause();}")
        // A pause assignment can be a single unbraced branch. Preserve
        // that statement boundary so the following else still binds.
        .replace("pendingPause=state;", "{fallback?.abort();fallback=null;pendingPause=state;}")
        .replace(handler, FALLBACK))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Check the final embedded modules after all native substitutions.
    // The source file syntax checks alone cannot see those changes.
    #[test]
    #[ignore = "CI runs Node separately so it cannot inherit concurrent pipe fixtures"]
    fn embedded_player_javascript_parses() {
        use std::io::Write;
        use std::process::{Command, Stdio};

        for (name, source, both) in [
            ("app.js", Source::Hosted, true),
            ("history.js", Source::Folder, true),
            ("insights.js", Source::Folder, true),
            ("local.js", Source::Folder, true),
            ("bridge.js", Source::Hosted, true),
            ("sources.js", Source::Hosted, true),
            ("sources.js", Source::Folder, false),
            ("intake.js", Source::Folder, false),
        ] {
            let (_, body) = get(name, source, both).unwrap();
            let mut node = Command::new("node")
                .args(["--check", "--input-type=module"])
                .env_remove("NODE_OPTIONS")
                .stdin(Stdio::piped())
                .spawn()
                .expect("Node is required for the Mac player syntax check");
            node.stdin
                .take()
                .unwrap()
                .write_all(body.as_bytes())
                .unwrap();
            assert!(node.wait().unwrap().success(), "invalid embedded {name}");
        }
    }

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
            "insights.css",
            "sound.css",
            "style.css",
            "lists.css",
            "explore.css",
            "organize.css",
            "app.js",
            "bridge.js",
            "favicon.svg",
        ] {
            assert!(html.contains(&format!("\"/{path}\"")));
            assert!(!get(path, Source::Hosted, false).unwrap().1.is_empty());
        }
        let sound = get("sound.js", Source::Hosted, false).unwrap().1;
        for path in ["profiles.js", "dsp.js", "guide.js", "icons.js", "diagnostics.js"] {
            assert!(sound.contains(&format!("'./{path}'")));
            for source in [Source::Hosted, Source::Folder] {
                let url = format!("{}{path}", source.document());
                let routed = source.path(&url).expect("native settings module URL");
                let (mime, script) = get(routed, source, false).unwrap();
                assert_eq!(mime, JS);
                assert!(!script.is_empty());
            }
        }
        let app = player().unwrap();
        for path in [
            "sound.js",
            "history.js",
            "insights.js",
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
        assert!(app.contains(
            "if(replace||!ownsTurn()||pendingEnd){fallback?.abort();fallback=null;sound.pause();}"
        ));
        let local = storage();
        assert!(local.contains("export async function verifiedAudio"));
        assert!(local.contains("audioUrl(item)+'/verified'"));
        assert!(local.contains("audioUrl(item)+(location.protocol==='mpx:'?'/download':'')"));
        assert!(local.starts_with(LOCAL));
        assert!(local.contains("owned(job,['audio','covers','catalog']"));
        assert!(local.contains("await verify(job,signal)"));
        assert!(local.contains("Content-Range"));
        assert!(!local.contains("512*1024*1024"));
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
        assert!(folder.contains("installIntake("));
        assert!(!folder.contains("Windows"));
        assert!(get("intake.js", Source::Folder, false)
            .unwrap()
            .1
            .contains("installIntake"));
        assert!(get("intake.css", Source::Hosted, true)
            .unwrap()
            .1
            .contains(".mpx-intake"));
    }
}
