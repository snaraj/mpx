//! Cocoa window and WKWebView lifecycle. Everything in this file runs on
//! the main thread. Never hold a RefCell borrow across an Objective-C call.
use super::{
    bridge::{Command, Source, MAX_BODY},
    objc::*,
    tasks,
};
use crate::Result;
use std::{
    cell::RefCell,
    ffi::CStr,
    io::Write,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy)]
struct Window {
    window: Id,
    view: Id,
    source: Source,
}

#[derive(Default)]
struct App {
    delegate: Id,
    folder: bool,
    hosted: bool,
    windows: Vec<Window>,
}

thread_local! {
    static APP: RefCell<App> = RefCell::new(App::default());
}

pub(super) fn player(view: Id) -> Option<(Source, bool)> {
    APP.with(|app| {
        let app = app.borrow();
        app.windows
            .iter()
            .find(|w| w.view == view)
            .map(|w| (w.source, app.folder && app.hosted))
    })
}

// Explicit opt-in, stdout only. Never log an IPC body, error, URL, title,
// identifier or count. The four sampled flags are booleans, not page text.
static EVENTS: AtomicBool = AtomicBool::new(false);

pub(super) fn event(name: &'static str) {
    if EVENTS.load(Ordering::Relaxed) {
        let _ = writeln!(std::io::stdout().lock(), r#"{{"event":"{name}"}}"#);
    }
}

fn sample(source: Source, bits: &str) -> Option<String> {
    let [online, visible, tiles, art] = *bits.as_bytes() else {
        return None;
    };
    if !bits.bytes().all(|c| matches!(c, b'0' | b'1')) {
        return None;
    }
    let label = if source == Source::Hosted {
        "hosted"
    } else {
        "folder"
    };
    Some(format!(
        r#"{{"event":"library_view","source":"{}","online":{},"visible":{},"tiles":{},"artwork":{}}}"#,
        label,
        online == b'1',
        visible == b'1',
        tiles == b'1',
        art == b'1'
    ))
}

unsafe fn live_frame(view: Id, frame: Id) -> Option<(Source, bool)> {
    let (source, both) = player(view)?;
    if msg!(Bool, frame, c"isMainFrame") != YES
        || url_string(msg!(Id, view, c"URL")).as_deref() != Some(source.document())
    {
        return None;
    }
    let origin = msg!(Id, frame, c"securityOrigin");
    let host = text(msg!(Id, origin, c"host"), 32)?;
    let scheme = text(msg!(Id, origin, c"protocol"), 8)?;
    if scheme != "mpx"
        || format!("mpx://{host}/") != source.document()
        || msg!(isize, origin, c"port") != 0
    {
        return None;
    }
    Some((source, both))
}

// The icons people can choose in Settings. Cobalt is the icon of the app itself
// and follows the icon style of the Mac. The others are pictures in the bundle.
const ICONS: [&str; 6] = ["cobalt", "night", "silver", "graphite", "amethyst", "ultraviolet"];

fn known_icon(name: &str) -> Option<&'static str> {
    ICONS.into_iter().find(|known| *known == name)
}

/// Without a picture the Dock returns to the icon of the app itself.
unsafe fn show_icon(name: &str) {
    let image = msg!(Id,class(c"NSImage"),c"imageNamed:",Id=>string(&format!("icon-{name}")));
    msg!((),application(),c"setApplicationIconImage:",Id=>image);
}

/// The icon in use. One preference serves every window and both sources.
unsafe fn chosen_icon() -> &'static str {
    let saved = msg!(Id,msg!(Id,class(c"NSUserDefaults"),c"standardUserDefaults"),c"stringForKey:",Id=>string("icon"));
    text(saved, 16)
        .and_then(|name| known_icon(&name))
        .unwrap_or(ICONS[0])
}

unsafe fn choose_icon(name: &str) {
    let settings = msg!(Id, class(c"NSUserDefaults"), c"standardUserDefaults");
    msg!((),settings,c"setObject:forKey:",Id=>string(name),Id=>string("icon"));
    show_icon(name);
}

unsafe extern "C" fn launched(_: Id, _: Id, _: Id) {
    restore_icon();
}

// First use can finish launching before this delegate is installed.
pub(super) unsafe fn restore_icon() {
    let name = chosen_icon();
    if name != ICONS[0] {
        show_icon(name);
    }
}

// The app offers no input channel from the recipient. Only a foreground
// player with a real pipe gets a native confirmation prompt. Consume that
// capability once so late messages cannot be replayed into a new session.
thread_local! {
    static FEED: RefCell<Option<super::live::Feed>> = const {RefCell::new(None)};
}

fn revoke(view: Id, clean: bool) {
    FEED.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.as_ref().is_some_and(|f| f.owns(view as usize)) {
            if let Some(f) = slot.take() {
                f.end(clean);
            }
        }
    });
}

unsafe extern "C" fn expire(receiver: Id, sel: Id, timer: Id) {
    tasks::expire(receiver, sel, timer);
    FEED.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.as_ref().is_some_and(|f| f.expired()) {
            if let Some(f) = slot.take() {
                f.end(false);
            }
        }
    });
}

unsafe fn share(view: Id, frame: Id, action: &str) -> bool {
    let owner = view as usize;
    if action == "available" {
        return FEED.with(|cell| cell.borrow().as_ref().is_some_and(|f| f.available()));
    }
    if action == "begin" {
        // Taking the option first also prevents nested prompts during runModal.
        let candidate = FEED.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.as_ref().is_some_and(|f| f.available()) {
                slot.take()
            } else {
                None
            }
        });
        let Some(mut feed) = candidate else {
            return false;
        };
        let window = msg!(Id, view, c"window");
        if msg!(Bool, window, c"isKeyWindow") != YES {
            return false;
        }
        let alert = msg!(Id, class(c"NSAlert"), c"new");
        msg!((),alert,c"setMessageText:",Id=>string("Share new diagnostic events for up to 5 minutes?"));
        msg!((),alert,c"setInformativeText:",Id=>string("The program connected to standard output at launch can keep or forward stage names and relative times. Only continue if you chose and trust that reader. Stop in Settings → Developer."));
        msg!(Id,alert,c"addButtonWithTitle:",Id=>string("Cancel"));
        msg!(Id,alert,c"addButtonWithTitle:",Id=>string("Share live"));
        let accepted = msg!(isize, alert, c"runModal") == 1001;
        objc_release(alert);
        if !accepted || live_frame(view, frame).is_none() || !feed.begin(owner) {
            return false;
        }
        FEED.with(|cell| *cell.borrow_mut() = Some(feed));
        return true;
    }
    if action == "end" || action == "loss" {
        revoke(view, action == "end");
        return false;
    }
    let ok = FEED.with(|cell| {
        cell.borrow_mut()
            .as_mut()
            .is_some_and(|f| f.batch(owner, action))
    });
    if !ok {
        revoke(view, false);
    }
    ok
}

fn request_tag(raw: &str) -> Option<u32> {
    if raw.is_empty()
        || raw.len() > 10
        || raw.starts_with('0')
        || !raw.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    raw.parse().ok()
}

unsafe extern "C" fn message(delegate: Id, _: Id, _: Id, message: Id, block: Id) {
    let view = msg!(Id, message, c"webView");
    let Some((source, both)) = live_frame(view, msg!(Id, message, c"frameInfo")) else {
        reply(block, None);
        return;
    };
    // At most "@<u32>\n/api\n" ahead of the bounded JSON frame.
    let Some(body) = text(msg!(Id, message, c"body"), MAX_BODY + 17) else {
        reply(block, None);
        return;
    };
    if let Some(action) = body.strip_prefix("live:") {
        let ok = share(view, msg!(Id, message, c"frameInfo"), action);
        reply(block, Some(if ok { "yes" } else { "no" }));
        return;
    }
    match body.as_str() {
        "controller" | "switch" if both || body == "controller" => {
            // Let the reply return to WebKit before tearing down its view.
            let action = if body == "switch" {
                c"switchSource:"
            } else {
                c"controller:"
            };
            msg!((),delegate,c"performSelector:withObject:afterDelay:", Id=>selector(action),Id=>view,f64=>0.0);
        }
        "interface_error" => event("interface_error"),
        "playing" => event("playing"),
        "media_error" => event("media_error"),
        _ if body == "icon" || body.starts_with("icon:") => {
            if let Some(name) = body.strip_prefix("icon:") {
                let Some(name) = known_icon(name) else {
                    reply(block, None);
                    return;
                };
                choose_icon(name);
            }
            reply(block, Some(chosen_icon()));
            return;
        }
        _ if body.starts_with("cancel:") => {
            let Some(tag) = request_tag(&body[7..]) else {
                reply(block, None);
                return;
            };
            tasks::abort(view, tag);
        }
        _ if body.starts_with("view:") => {
            if EVENTS.load(Ordering::Relaxed) {
                if let Some(line) = sample(source, &body[5..]) {
                    let _ = writeln!(std::io::stdout().lock(), "{line}");
                }
            }
        }
        _ => {
            let (tag, payload) = if let Some(wire) = body.strip_prefix('@') {
                let Some((tag, payload)) = wire.split_once('\n') else {
                    reply(block, None);
                    return;
                };
                let Some(tag) = request_tag(tag) else {
                    reply(block, None);
                    return;
                };
                (Some(tag), payload)
            } else {
                (None, body.as_str())
            };
            match Command::parse(source, payload) {
                Ok(cmd) => {
                    if let Command::Intake(req) = &cmd {
                        if req.get("action").and_then(crate::json::Value::as_str) == Some("commit") {
                            // Do not let page code alone authorize a permanent copy.
                            let alert = msg!(Id,class(c"NSAlert"),c"new");
                            let question = if source == Source::Hosted {
                                "Add this recording to the server library?"
                            } else {
                                "Add this recording to your local music folder?"
                            };
                            msg!((),alert,c"setMessageText:",Id=>string(question));
                            msg!((),alert,c"setInformativeText:",Id=>string("MPX will save a new copy with the reviewed tags. Your original file will stay unchanged."));
                            msg!(Id,alert,c"addButtonWithTitle:",Id=>string("Cancel"));
                            msg!(Id,alert,c"addButtonWithTitle:",Id=>string("Add music"));
                            let accepted = msg!(isize,alert,c"runModal") == 1001;
                            objc_release(alert);
                            if !accepted || live_frame(view, msg!(Id, message, c"frameInfo")) != Some((source,both)) {
                                reply(block, Some(r#"{"ok":false,"error":"cancelled"}"#));
                                return;
                            }
                        }
                    }
                    tasks::command(view, source, cmd, block, tag)
                },
                Err(_) => reply(block, None),
            }
            return;
        }
    }
    reply(block, Some("null"));
}

unsafe extern "C" fn navigate(_: Id, _: Id, view: Id, action: Id, decision: Id) {
    let frame = msg!(Id, action, c"targetFrame");
    let request = msg!(Id, action, c"request");
    let allow = msg!(Bool, frame, c"isMainFrame") == YES
        && text(msg!(Id, request, c"HTTPMethod"), 4).as_deref() == Some("GET")
        && player(view).is_some_and(|(source, _)| {
            url_string(msg!(Id, request, c"URL")).as_deref() == Some(source.document())
        });
    if allow {
        revoke(view, false);
    }
    decide(decision, allow);
}

// A native, user-confirmed, single text-file selection for local lyric
// imports. There is no script message for opening or reading a path.
unsafe extern "C" fn open_panel(_: Id, _: Id, view: Id, params: Id, frame: Id, block: Id) {
    if live_frame(view, frame).is_none() {
        selected(block, NIL);
        return;
    }
    let panel = msg!(Id, class(c"NSOpenPanel"), c"openPanel");
    // Only the audio picker requests multiple files. The lyric picker
    // remains single-selection with its original extension restrictions.
    let audio = msg!(Bool, params, c"allowsMultipleSelection") == YES;
    let names: &[&str] = if audio { &super::intake::EXTENSIONS } else { &["lrc","txt"] };
    let extensions: Vec<Id> = names.iter().map(|name| string(name)).collect();
    let types = msg!(Id,class(c"NSArray"),c"arrayWithObjects:count:",*const Id=>extensions.as_ptr(),usize=>extensions.len());
    msg!((),panel,c"setAllowedFileTypes:",Id=>types);
    msg!((),panel,c"setAllowsOtherFileTypes:",Bool=>NO);
    msg!((),panel,c"setCanChooseDirectories:",Bool=>NO);
    msg!((),panel,c"setAllowsMultipleSelection:",Bool=>if audio { YES } else { NO });
    let mut urls = NIL;
    if msg!(isize, panel, c"runModal") == 1 && player(view).is_some() {
        let choices = msg!(Id, panel, c"URLs");
        let count = msg!(usize, choices, c"count");
        if count > 0 && count <= (if audio { 128 } else { 1 })
            && (0..count).all(|i| {
                let url = msg!(Id,choices,c"objectAtIndex:",usize=>i);
                msg!(Bool, url, c"isFileURL") == YES
                    && text(msg!(Id, url, c"pathExtension"), 5)
                        .is_some_and(|s| names.iter().any(|name|s.eq_ignore_ascii_case(name)))
            })
        {
            urls = choices;
        }
    }
    selected(block, urls);
}

unsafe fn new_view(delegate: Id) -> Result<Id> {
    let config = objc_autorelease(msg!(Id, class(c"WKWebViewConfiguration"), c"new"));
    let prefs = msg!(Id, config, c"preferences");
    msg!((),prefs,c"setJavaScriptCanOpenWindowsAutomatically:",Bool=>NO);
    msg!((),prefs,c"setFraudulentWebsiteWarningEnabled:",Bool=>NO);
    msg!((),config,c"setAllowsAirPlayForMediaPlayback:",Bool=>NO);
    msg!((),config,c"setMediaTypesRequiringUserActionForPlayback:",usize=>0);
    let scheme = string("mpx");
    if msg!(Bool,web_class(),c"handlesURLScheme:",Id=>scheme) == YES {
        return Err("unavailable");
    }
    msg!((),config,c"setURLSchemeHandler:forURLScheme:",Id=>delegate,Id=>scheme);
    let controller = msg!(Id, config, c"userContentController");
    let world = msg!(Id, class(c"WKContentWorld"), c"pageWorld");
    if world.is_null() || controller.is_null() {
        return Err("unavailable");
    }
    msg!((),controller,c"addScriptMessageHandlerWithReply:contentWorld:name:",Id=>delegate,Id=>world,Id=>string("mpx"));
    let alloc = msg!(Id, web_class(), c"alloc");
    let view = msg!(Id,alloc,c"initWithFrame:configuration:",Rect=>FRAME,Id=>config);
    if view.is_null() {
        return Err("unavailable");
    }
    msg!((),view,c"setNavigationDelegate:",Id=>delegate);
    msg!((),view,c"setUIDelegate:",Id=>delegate);
    msg!((),view,c"setAllowsLinkPreview:",Bool=>NO);
    msg!((),view,c"setAllowsBackForwardNavigationGestures:",Bool=>NO);
    Ok(view)
}

const FRAME: Rect = Rect {
    x: 0.,
    y: 0.,
    size: Size {
        width: 1160.,
        height: 780.,
    },
};

unsafe fn detach(view: Id) {
    revoke(view, false);
    msg!((),view,c"setAllMediaPlaybackSuspended:completionHandler:",Bool=>YES,Id=>NIL);
    msg!((), view, c"stopLoading");
    tasks::discard(view);
}

unsafe fn display(window: Id, source: Source) -> Result<()> {
    let delegate = APP.with(|app| app.borrow().delegate);
    let url = msg!(Id,class(c"NSURL"),c"URLWithString:",Id=>string(source.document()));
    let request = msg!(Id,class(c"NSURLRequest"),c"requestWithURL:",Id=>url);
    if request.is_null() {
        return Err("unavailable");
    }
    let view = new_view(delegate)?;
    let old = APP.with(|app| {
        let mut app = app.borrow_mut();
        let replacement = Window {
            window,
            view,
            source,
        };
        match app.windows.iter_mut().find(|w| w.window == window) {
            Some(w) => Some(std::mem::replace(w, replacement).view),
            None => {
                app.windows.push(replacement);
                None
            }
        }
    });
    if let Some(old) = old {
        detach(old);
    }
    // The NSWindow owns its contentView. Replacing it discards the previous
    // web process's page and navigation history, never its persistent store.
    msg!((),window,c"setContentView:",Id=>view);
    objc_release(view);
    msg!(Bool,window,c"makeFirstResponder:",Id=>view);
    msg!(Id,view,c"loadRequest:",Id=>request);
    Ok(())
}

unsafe fn focus(window: Id) {
    if msg!(Bool, window, c"isMiniaturized") == YES {
        msg!((),window,c"deminiaturize:",Id=>NIL);
    }
    msg!((),window,c"makeKeyAndOrderFront:",Id=>NIL);
    msg!((),application(),c"activateIgnoringOtherApps:",Bool=>YES);
}

unsafe fn open_window(source: Source) -> Result<()> {
    let delegate = APP.with(|app| app.borrow().delegate);
    let alloc = msg!(Id, class(c"NSWindow"), c"alloc");
    let window = msg!(Id,alloc,c"initWithContentRect:styleMask:backing:defer:",
        Rect=>FRAME,usize=>15,usize=>2,Bool=>NO);
    if window.is_null() {
        return Err("unavailable");
    }
    msg!((),window,c"setReleasedWhenClosed:",Bool=>NO);
    msg!((),window,c"setDelegate:",Id=>delegate);
    msg!((),window,c"setTitle:",Id=>string("MPX"));
    msg!((),window,c"setContentMinSize:",Size=>Size{width:620.,height:480.});
    msg!((), window, c"center");
    if let Err(e) = display(window, source) {
        objc_release(window);
        return Err(e);
    }
    focus(window);
    event("window_open");
    Ok(())
}

unsafe extern "C" fn switch(_: Id, _: Id, view: Id) {
    let existing = APP.with(|app| {
        app.borrow()
            .windows
            .iter()
            .find(|w| w.view == view)
            .copied()
    });
    if let Some(w) = existing {
        if !matches!(player(view), Some((_, true))) {
            return;
        }
        let source = if w.source == Source::Folder {
            Source::Hosted
        } else {
            Source::Folder
        };
        if display(w.window, source).is_err() {
            event("interface_error");
        }
    }
}

unsafe extern "C" fn controller(_: Id, _: Id, view: Id) {
    let Some((source, _)) = player(view) else {
        return;
    };
    let other = APP.with(|app| {
        let app = app.borrow();
        let mut others = app.windows.iter().filter(|w| w.view != view);
        others
            .clone()
            .find(|w| w.source == source)
            .or_else(|| {
                if app.windows.len() >= 4 {
                    others.next()
                } else {
                    None
                }
            })
            .copied()
    });
    if let Some(w) = other {
        focus(w.window);
    } else if open_window(source).is_err() {
        event("interface_error");
    }
}

unsafe extern "C" fn close(_: Id, _: Id, notification: Id) {
    let window = msg!(Id, notification, c"object");
    let old = APP.with(|app| {
        let mut app = app.borrow_mut();
        app.windows
            .iter()
            .position(|w| w.window == window)
            .map(|index| app.windows.remove(index))
    });
    if let Some(w) = old {
        detach(w.view);
        objc_autorelease(window);
    }
}

unsafe extern "C" fn reopen(_: Id, _: Id, _: Id, _: Bool) -> Bool {
    if let Some(w) = APP.with(|app| app.borrow().windows.first().copied()) {
        focus(w.window);
    }
    YES
}

unsafe extern "C" fn last_closed(_: Id, _: Id, _: Id) -> Bool {
    YES
}

unsafe extern "C" fn terminating(_: Id, _: Id, _: Id) {
    let windows = APP.with(|app| app.borrow().windows.clone());
    for window in windows {
        revoke(window.view, false);
        tasks::discard(window.view);
    }
    event("player_closed");
}

unsafe extern "C" fn failed(_: Id, _: Id, _: Id, _: Id, _: Id) {
    event("interface_error");
}

unsafe extern "C" fn crashed(_: Id, _: Id, view: Id) {
    revoke(view, false);
    event("interface_error");
    tasks::discard(view);
}

unsafe extern "C" fn ready(_: Id, _: Id, _: Id, _: Id) {
    event("document_loaded");
}

unsafe fn delegate() -> Result<Id> {
    let cls = delegate_class()?;
    method(cls, c"expireRequests:", expire as *const (), c"v@:@")?;
    method(
        cls,
        c"webView:startURLSchemeTask:",
        tasks::start as *const (),
        c"v@:@@",
    )?;
    method(
        cls,
        c"webView:stopURLSchemeTask:",
        tasks::stop as *const (),
        c"v@:@@",
    )?;
    method(
        cls,
        c"userContentController:didReceiveScriptMessage:replyHandler:",
        message as *const (),
        c"v@:@@@?",
    )?;
    method(
        cls,
        c"webView:decidePolicyForNavigationAction:decisionHandler:",
        navigate as *const (),
        c"v@:@@@?",
    )?;
    method(
        cls,
        c"webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:",
        open_panel as *const (),
        c"v@:@@@@?",
    )?;
    method(
        cls,
        c"webView:didFinishNavigation:",
        ready as *const (),
        c"v@:@@",
    )?;
    method(
        cls,
        c"webView:didFailNavigation:withError:",
        failed as *const (),
        c"v@:@@@",
    )?;
    method(
        cls,
        c"webView:didFailProvisionalNavigation:withError:",
        failed as *const (),
        c"v@:@@@",
    )?;
    method(
        cls,
        c"webViewWebContentProcessDidTerminate:",
        crashed as *const (),
        c"v@:@",
    )?;
    method(cls, c"windowWillClose:", close as *const (), c"v@:@")?;
    method(
        cls,
        c"applicationDidFinishLaunching:",
        launched as *const (),
        c"v@:@",
    )?;
    method(
        cls,
        c"applicationWillTerminate:",
        terminating as *const (),
        c"v@:@",
    )?;
    let (last, again) = if cfg!(target_arch = "aarch64") {
        (c"B@:@", c"B@:@B")
    } else {
        (c"c@:@", c"c@:@c")
    };
    method(
        cls,
        c"applicationShouldTerminateAfterLastWindowClosed:",
        last_closed as *const (),
        last,
    )?;
    method(
        cls,
        c"applicationShouldHandleReopen:hasVisibleWindows:",
        reopen as *const (),
        again,
    )?;
    method(cls, c"switchSource:", switch as *const (), c"v@:@")?;
    method(cls, c"controller:", controller as *const (), c"v@:@")?;
    objc_registerClassPair(cls);
    let delegate = msg!(Id, cls, c"new");
    if delegate.is_null() {
        Err("unavailable")
    } else {
        Ok(delegate)
    }
}

unsafe fn menu(app: Id) {
    unsafe fn section(bar: Id, title: &str, items: &[(&str, &CStr, &str)]) {
        let entry = msg!(Id,bar,c"addItemWithTitle:action:keyEquivalent:",Id=>string(title),Id=>NIL,Id=>string(""));
        let menu = objc_autorelease(
            msg!(Id,msg!(Id,class(c"NSMenu"),c"alloc"),c"initWithTitle:",Id=>string(title)),
        );
        msg!((),entry,c"setSubmenu:",Id=>menu);
        for (name, action, key) in items {
            msg!(Id,menu,c"addItemWithTitle:action:keyEquivalent:",Id=>string(name),Id=>selector(action),Id=>string(key));
        }
    }
    let bar = objc_autorelease(msg!(Id, class(c"NSMenu"), c"new"));
    section(
        bar,
        "MPX",
        &[
            ("About MPX", c"orderFrontStandardAboutPanel:", ""),
            ("Hide MPX", c"hide:", "h"),
            ("Quit MPX", c"terminate:", "q"),
        ],
    );
    section(
        bar,
        "Edit",
        &[
            ("Undo", c"undo:", "z"),
            ("Redo", c"redo:", "Z"),
            ("Cut", c"cut:", "x"),
            ("Copy", c"copy:", "c"),
            ("Paste", c"paste:", "v"),
            ("Select All", c"selectAll:", "a"),
        ],
    );
    section(
        bar,
        "Window",
        &[
            ("Minimize", c"performMiniaturize:", "m"),
            ("Zoom", c"performZoom:", ""),
            ("Close", c"performClose:", "w"),
        ],
    );
    msg!((),app,c"setMainMenu:",Id=>bar);
}

pub(super) fn run(folder: bool, hosted: bool) -> Result<()> {
    // SAFETY: Cocoa and WKWebView are initialized once, on the main thread.
    // The application delegate is owned for the lifetime of the event loop.
    unsafe {
        if pthread_main_np() == 0 {
            return Err("unavailable");
        }
        EVENTS.store(
            std::env::var_os("MPX_DESKTOP_EVENTS").as_deref() == Some(std::ffi::OsStr::new("1")),
            Ordering::Relaxed,
        );
        if !EVENTS.load(Ordering::Relaxed)
            && std::env::var_os("MPX_DIAGNOSTICS_PIPE").as_deref()
                == Some(std::ffi::OsStr::new("1"))
        {
            FEED.with(|cell| *cell.borrow_mut() = super::live::Feed::inherited());
        }
        event("player_start");
        pool(|| {
            let app = application();
            if app.is_null() {
                return Err("unavailable");
            }
            let delegate = delegate()?;
            if folder {
                tasks::start_workers(Source::Folder)?;
            }
            if hosted {
                tasks::start_workers(Source::Hosted)?;
            }
            let timer = msg!(Id,class(c"NSTimer"),c"scheduledTimerWithTimeInterval:target:selector:userInfo:repeats:",
                f64=>1.0, Id=>delegate,Id=>selector(c"expireRequests:"),Id=>NIL,Bool=>YES);
            if timer.is_null() {
                return Err("unavailable");
            }
            APP.with(|a| {
                *a.borrow_mut() = App {
                    folder,
                    hosted,
                    delegate,
                    windows: Vec::new(),
                }
            });
            msg!(Bool,app,c"setActivationPolicy:",isize=>0);
            msg!((),app,c"setDelegate:",Id=>delegate);
            menu(app);
            // A configured server is authoritative even if a local
            // fallback remains available for older offline collections.
            open_window(if hosted { Source::Hosted } else { Source::Folder })?;
            msg!((), app, c"run");
            msg!((), timer, c"invalidate");
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_tags_have_one_bounded_spelling() {
        for bad in ["", "0", "01", "1\n", "-1", "+1", "4294967296", "2:3"] {
            assert!(request_tag(bad).is_none());
        }
        assert_eq!(request_tag("1"), Some(1));
        assert_eq!(request_tag("4294967295"), Some(u32::MAX));
    }

    #[test]
    fn event_flags_are_not_free_form_text() {
        assert_eq!(
            sample(Source::Folder, "1010").as_deref(),
            Some(
                r#"{"event":"library_view","source":"folder","online":true,"visible":false,"tiles":true,"artwork":false}"#
            )
        );
        assert!(sample(Source::Hosted, "0101")
            .unwrap()
            .contains("\"source\":\"hosted\""));
        for raw in ["1", "11001", "100\n", "1\u{0}01", "true", "éé"] {
            assert_eq!(sample(Source::Hosted, raw), None);
        }
    }

    #[test]
    fn only_the_six_icons_have_a_name() {
        for name in ICONS {
            assert_eq!(known_icon(name), Some(name));
        }
        for bad in ["", "Night", "night ", "night\n", "../night", "icon-night"] {
            assert_eq!(known_icon(bad), None);
        }
    }

    #[test]
    fn delegate_conforms_without_starting_an_application() {
        // Foundation and the Objective-C class registry only. No window,
        // NSApplication, WKWebView or data store is instantiated here.
        unsafe {
            pool(|| {
                let object = delegate().unwrap();
                for name in [
                    c"webView:startURLSchemeTask:",
                    c"webView:stopURLSchemeTask:",
                    c"userContentController:didReceiveScriptMessage:replyHandler:",
                    c"webView:decidePolicyForNavigationAction:decisionHandler:",
                ] {
                    assert_eq!(
                        msg!(Bool,object,c"respondsToSelector:",Id=>selector(name)),
                        YES
                    );
                }
                objc_release(object);
                let bytes = "A\0ß";
                let value = string(bytes);
                assert_eq!(text(value, 4).as_deref(), Some(bytes));
                assert_eq!(text(value, 3), None);
                assert_eq!(text(msg!(Id, class(c"NSArray"), c"array"), 64), None);
                for source in [Source::Hosted, Source::Folder] {
                    let url =
                        msg!(Id,class(c"NSURL"),c"URLWithString:",Id=>string(source.document()));
                    assert_eq!(url_string(url).as_deref(), Some(source.document()));
                }
            });
        }
    }
}
