"""Build the standalone MPX player. Run with Python 3, from any directory."""
import base64
import hashlib
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
UI = ROOT / "web"
OUTPUT = ROOT / ".local" / "MPX Portable.html"


def replace(html, pattern, content):
    result, count = re.subn(pattern, lambda match: content, html)
    if count != 1:
        raise ValueError(f"Expected one UI element matching {pattern}, got {count}")
    return result


def integrity(text):
    digest = hashlib.sha256(text.encode("utf-8")).digest()
    return "'sha256-" + base64.b64encode(digest).decode("ascii") + "'"


WELCOME = """
<input type="file" id="folder" multiple webkitdirectory hidden>
<input type="file" id="files" multiple hidden>
<section id="welcome" data-drop>
  <div class="sleeve" aria-hidden="true">
    <div class="vinyl"></div>
    <div class="print"><div class="sun"></div><div class="grooves"></div>
      <strong>MPX</strong><span>STEREO &nbsp; ∙ &nbsp; 33⅓</span>
    </div>
  </div>
  <div class="intro">
    <div class="kicker">Portable player</div>
    <h1>Open your<br>collection</h1>
    <p>Choose a music folder or tracks.<span class="dropHint"> You can also drop them here.</span> Your files stay on this device and are opened read-only.</p>
    <p id="startup">If the controls stay unavailable, open a verified copy in Safari on Mac or Microsoft Edge on Windows. The player needs local JavaScript.</p>
    <div id="pickers" hidden>
      <button id="openFolder"><svg viewBox="0 0 24 24"><path d="M2 6a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2zM2 10h20"/></svg>Open folder</button>
      <button id="openFiles">Choose files</button>
    </div>
    <small>Session only by default. Choose Keep offline after opening to save a copy in this browser.</small>
  </div>
</section>
<div id="storage" hidden>
  <span id="localState" role="status"></span>
  <button id="manage" aria-haspopup="dialog">Keep offline</button>
</div>
<div id="shelf" hidden>"""

# The main sheet, SVG sprites, controls and layout come from the real desktop UI.
# These additions only style file selection, the opening sleeve and local queue.
EXTRA = """
body:has(#welcome:not([hidden])) main{padding-bottom:40px}
body:has(#startup:not([hidden])) :is(#settings,.intro small,.intro p:not(#startup)){display:none}
#welcome{display:grid;grid-template-columns:49% 51%;align-items:center;min-height:calc(100svh - 142px);padding:48px 0}
#welcome .sleeve{width:72%;max-width:460px}
.print{position:absolute;inset:0;background:#eadfc3;overflow:hidden;isolation:isolate;border-radius:3px;box-shadow:3px 8px 8px #34261024,6px 20px 38px #41290730;container-type:inline-size}
.print:after{content:"";position:absolute;inset:0;background:linear-gradient(90deg,#23160030,#fff6 1%,transparent 1.8%,#fff1 88%,#2114000a);box-shadow:inset 0 0 0 1px #3e311519}
.print strong,.print span{position:absolute;top:6%;left:6%;font:900 11cqw/1 Arial,sans-serif;letter-spacing:-.09em;color:#20302b}
.print span{top:8%;left:auto;right:6%;font:600 2.6cqw var(--mono);letter-spacing:.08em}
.sun{position:absolute;left:31%;top:23%;width:61%;aspect-ratio:1;border-radius:50%;background:linear-gradient(148deg,#e97a36,#c13d1b 80%)}
.grooves{position:absolute;inset:32% -35% -20% -25%;background:repeating-radial-gradient(ellipse at 30% 122%,#20342e 0 3.1%,#e4dabb 3.25% 3.8%,#20342e 4% 5%);clip-path:ellipse(65% 72% at 36% 92%);transform:rotate(-14deg)}
.intro{padding-left:5%}
.intro h1{font-size:clamp(56px,6.9vw,108px);line-height:.97}
.intro p{max-width:380px;color:#57574f;font-size:17px;line-height:1.55;margin:22px 0 28px;text-wrap:pretty}
.intro small{display:block;margin-top:19px;color:var(--muted)}
#pickers{display:flex;align-items:center;gap:10px}
#pickers button{border-radius:0;border:1px solid var(--line);padding:12px 20px;font-size:14px;white-space:nowrap}
#pickers #openFolder{background:var(--ink);color:white;border-color:var(--ink)}
#pickers #openFolder:hover{background:var(--orange);border-color:var(--orange)}
nav #pickers button{height:auto;padding:8px 14px;color:var(--ink)}
nav #pickers button:hover{color:var(--orange)}
#status{margin-left:auto;display:flex;align-items:center;gap:8px;font:12px var(--mono);color:var(--muted);white-space:nowrap}
#status:before{content:"";width:7px;height:7px;border-radius:50%;background:var(--orange)}
#status.busy:before{animation:pulse 1s infinite alternate}
@keyframes pulse{to{opacity:.15}}
@media (any-pointer:coarse) and (hover:none){.dropHint{display:none}}
#tracks{overflow-anchor:none;max-height:192px}
#tracks>.action{padding:12px 0;text-decoration:underline}
#tracks:has(.track:only-child) .track{border-bottom:1px solid var(--line)}
#queue{gap:5px}
#count{font:12px var(--mono);color:#e7bc97}
#body{overflow-wrap:anywhere}
#body ol{padding:0;list-style:none}
#body li{display:flex;align-items:center;border-top:1px solid var(--line);gap:12px;padding:6px 0}
#body li button:first-child{text-align:left;justify-content:flex-start;flex:1}
#body dd{margin:0;min-width:0}
#notice{width:max-content}
@media(max-width:1050px){nav #pickers button{padding:7px 10px}.top{gap:14px}#status{font-size:11px}}
@media(max-width:820px){nav:not([hidden])~#status{display:none}}
@media(max-width:760px){
  #welcome{display:flex;flex-direction:column;justify-content:center;gap:38px;padding:36px 0;min-height:calc(100svh - 110px)}
  #welcome .sleeve{width:min(59%,265px);margin:0 17% 0 0}
  .intro{padding:0;text-align:center}.intro h1{font-size:51px}.intro p{font-size:15px;margin:16px auto 22px}
  #pickers{justify-content:center;gap:7px}#pickers button{padding:11px 15px}
  nav{margin:0 0 0 auto}nav #pickers button{padding:7px 10px;font-size:12px}nav #openFolder svg{display:none}
  #notice{font-size:14px}
}
@media(prefers-reduced-motion:reduce){#status.busy:before{animation:none}}
"""


MOBILE = """
.intro small{max-width:380px;line-height:1.5}
#storage{display:flex;align-items:center;justify-content:space-between;gap:12px;padding:12px 0;border-bottom:1px solid var(--line)}
#localState{font-size:13px;color:var(--muted);overflow-wrap:anywhere}
#manage{flex:none;border:1px solid var(--line);border-radius:0;padding:9px 16px;font-size:14px}
#manage:hover{border-color:var(--orange)}
#body .primary{background:var(--ink);color:white;border-color:var(--ink)}
#body .danger{color:var(--orange);border-color:currentColor}
#body .options{display:flex;flex-wrap:wrap;gap:10px;margin-top:20px}
#body li{gap:4px}
#body li button{min-width:40px;min-height:44px}
#body li button:first-child{min-width:0;overflow-wrap:anywhere;display:block}
#body li button:not(:first-child){font-size:20px}
#body li small{display:block;color:var(--muted);font-weight:400;margin-top:3px}
#artist,#description h1,#song,#by{max-width:100%}
#queue{position:relative}
#count:not(:empty){font-variant-numeric:tabular-nums}
#seek{height:32px}
dialog{max-height:80dvh;overscroll-behavior:contain}
@media(max-width:760px){
  body{padding:env(safe-area-inset-top) env(safe-area-inset-right) 0 env(safe-area-inset-left)}
  html{scroll-padding-bottom:calc(120px + env(safe-area-inset-bottom))}
  main{padding-bottom:calc(140px + env(safe-area-inset-bottom))}
  .wrap{width:92%}
  .top{gap:10px;padding:10px 0}
  .intro small{margin:16px auto 0;max-width:310px}
  #welcome{gap:28px;padding:24px 0 12px;min-height:calc(100svh - 120px)}
  #welcome .sleeve{width:min(54vw,28svh,265px)}
  #pickers{flex-wrap:wrap}
  button,.actions button,#pickers button,nav #pickers button,.layouts button,.track button,dialog button{min-height:44px;min-width:44px}
  nav#sources{margin:0 0 0 auto;max-width:100%}
  nav #pickers{gap:5px}
  nav #pickers button{padding:6px 10px}
  .search input{min-width:0;font-size:16px}
  #storage{padding:8px 0}
  #manage{padding:8px 13px}
  #featured{padding-top:18px}
  #featured .sleeve{width:min(51vw,26svh,245px);margin:auto;transform:translateX(-14%)}
  body:has(#query:not(:placeholder-shown)) #featured .sleeve{display:none}
  #description{margin-top:20px}
  #album{font-size:clamp(32px,8vw,42px)}
  .actions{margin:12px 0}
  #tracks{max-height:190px;text-align:left}
  .track,.track button:first-child{gap:10px}
  .track span{flex-shrink:0}
  .track button:last-child{font-size:24px}
  .section{gap:10px}
  .layouts{gap:0}
  #player{padding:0 env(safe-area-inset-right) env(safe-area-inset-bottom) env(safe-area-inset-left)}
  .bar{height:104px;padding:37px 0 7px;gap:4px}
  #now{flex:1;gap:9px}
  #thumb{width:42px}
  #now strong{font-size:14px}
  #now small{font-size:12px}
  .timeline{height:40px;gap:9px}
  .timeline time{display:block;font-size:11px}
  #seek{height:40px;touch-action:pan-y}
  #toggle{width:46px;height:46px}
  #prev{display:inline-flex}
  .transport,.right{gap:0}
  #count:not(:empty){position:absolute;top:-4px;right:0;padding:2px 5px;border-radius:14px;background:#f4bc95;color:#26241d;font-size:10px}
  #notice{bottom:calc(116px + env(safe-area-inset-bottom))}
  dialog{padding:18px;width:94vw;max-width:480px}
  dialog button[aria-label=Close]{margin:-6px -6px 0 0}
  #body li{gap:0}
}
@media(max-width:370px){
  #thumb{display:none}
  #pickers button{padding:9px 12px;font-size:13px}
  nav #pickers button{padding:7px}
  .intro h1{font-size:43px}
  #body li button{min-width:38px}
}
@media(max-height:480px) and (orientation:landscape){
  #welcome{display:grid;gap:0;min-height:0;padding:15px 0}
  #welcome .sleeve{width:65%;margin-left:5%}
  .intro h1{font-size:36px}
  .intro p{margin:6px auto}
  .intro small{margin-top:8px}
}
"""


def render():
    page = (UI / "index.html").read_text(encoding="utf-8")
    page = replace(page, 'width=device-width, initial-scale=1', 'width=device-width, initial-scale=1, viewport-fit=cover')
    # The file-only player has its own navigation, catalog and transport.
    page = re.sub(r"<!-- library-only -->.*?<!-- /library-only -->", "", page, flags=re.S)
    page = replace(page, r'<button id="artist".*?</button>', '<span id="artist"></span>')
    css = (UI / "style.css").read_text(encoding="utf-8").split("/* Library player */")[0] + EXTRA + MOBILE
    page = replace(page, r'<link rel="icon"[^>]*>', "")
    page = replace(page, r'<link rel="stylesheet" href="/sound.css">', "")
    page = replace(page, r'<link rel="stylesheet" href="/insights.css">', "")
    css += (UI / "sound.css").read_text(encoding="utf-8")
    # Only the player sees continuous. Keep the decoder's other module bindings
    # private, even when the whole file runs as a single classic script.
    engine = (UI / "gapless.js").read_text(encoding="utf-8")
    engine = re.sub(r"^export ", "", engine, flags=re.M)
    def module(name, expose):
        text = (UI / name).read_text(encoding="utf-8")
        text = re.sub(r"^export ", "", text, flags=re.M)
        text = re.sub(r"^import [^\n]+;", "", text, flags=re.M)
        return "(() => {\n" + text + "\nreturn " + expose + ";\n})()"
    sound = ("const listening=(() => {\nconst {rack,response,compareLevels}=" +
             module("dsp.js", "{rack,response,compareLevels}") +
             ";\nconst {frequencies,flat,profiles,validate}=" +
             module("profiles.js", "{frequencies,flat,profiles,validate}") +
             ";\nconst {explain,settingsHelp,sectionsHelp,tuningHelp,bandHelp,iconHelp}=" +
             module("guide.js", "{explain,settingsHelp,sectionsHelp,tuningHelp,bandHelp,iconHelp}") +
             ";\nconst {icons,picture,choose,available}=" +
             module("icons.js", "{icons,picture,choose,available}") +
             ";\nconst diagnostics=" + module("diagnostics.js", "diagnostics") +
             ";\nreturn " + module("sound.js", "listening") + ";\n})();\n")
    player = sound + (UI / "portable.js").read_text(encoding="utf-8")
    js = ("(() => {\n'use strict';\nconst continuous=(() => {\n" + engine +
          "\nreturn continuous;\n})();\n" + player + "\n})();")
    if re.search(r"</script", js, re.I) or re.search(r"</style|@import|url\s*\(", css, re.I):
        raise ValueError("Expected self-contained script and styles")
    policy = (f"default-src 'none'; script-src {integrity(js)}; style-src {integrity(css)}; "
              "img-src blob: data:; media-src blob:; connect-src 'none'; object-src 'none'; "
              "base-uri 'none'; form-action 'none'; frame-src 'none'")
    page = replace(page, r"<title>.*?</title>", "<title>MPX · Portable</title>")
    page = replace(page, r'<link rel="stylesheet" href="/style.css">',
                   f'<meta http-equiv="Content-Security-Policy" content="{policy}">\n<style>{css}</style>')
    page = replace(page, r'<script type="module" src="/app.js"></script>', "")
    page = replace(page, r'<nav>.*?</nav>', '<button id="settings" aria-haspopup="dialog" aria-controls="soundSheet">Settings</button><nav id="sources" hidden aria-label="Change music"></nav>')
    page = replace(page, r'<label class="search">', '<label id="search" class="search" hidden>')
    page = replace(page, r'<button id="connection".*?</button>',
                   '<span id="status" role="status">Local only</span>')
    for name in ("device", "download"):
        page = replace(page, f'<button id="{name}".*?</button>', "")
    for name in ("save", "remote", "check"):
        page = replace(page, f'<symbol id="i-{name}".*?</symbol>', "")
    page = replace(page, '<main class="wrap">', '<main class="wrap">' + WELCOME)
    page = replace(page, '</main>', '</div></main>')
    page = replace(page, '<footer>', '<footer id="player" hidden>')
    page = replace(page, '<use href="#i-queue"/></svg>', '<use href="#i-queue"/></svg><span id="count"></span>')
    page = replace(page, '</body>', f'<script>{js}</script>\n</body>')
    if re.search(r"""\b(?:src|href)=["'](?!#)""", page, re.I):
        raise ValueError("Unexpected resource in HTML")
    # The tab icon is the one picture written into the page itself.
    icon = base64.b64encode((UI / "favicon.svg").read_bytes()).decode("ascii")
    return page.replace("<title>", f'<link rel="icon" href="data:image/svg+xml;base64,{icon}">\n<title>', 1)


def build():
    page = render()
    OUTPUT.parent.mkdir(mode=0o700, exist_ok=True)
    if OUTPUT.parent.is_symlink() or OUTPUT.is_symlink():
        raise ValueError("Use a local output directory")
    import tempfile, os
    with tempfile.NamedTemporaryFile(dir=OUTPUT.parent, delete=False) as f:
        f.write(page.encode("utf-8"))
    os.replace(f.name, OUTPUT)
    print(f"{OUTPUT.name} · {OUTPUT.stat().st_size:,} bytes")


if __name__ == "__main__":
    build()
