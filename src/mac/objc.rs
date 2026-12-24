//! Narrow bindings for the 64-bit macOS Objective-C and Blocks ABIs. All
//! objects, including copied completion blocks, stay on Cocoa's main thread.
use std::ffi::{c_char, c_void, CStr};
use std::ptr::{addr_of, null_mut};

pub(super) type Id = *mut c_void;
pub(super) const NIL: Id = null_mut();
#[cfg(target_arch = "aarch64")]
pub(super) type Bool = bool;
#[cfg(not(target_arch = "aarch64"))]
pub(super) type Bool = i8;
pub(super) const YES: Bool = true as Bool;
pub(super) const NO: Bool = false as Bool;

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Size {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Rect {
    pub x: f64,
    pub y: f64,
    pub size: Size,
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    #[link_name = "OBJC_CLASS_$_NSApplication"]
    static APPLICATION: u8;
}

#[link(name = "WebKit", kind = "framework")]
extern "C" {
    #[link_name = "OBJC_CLASS_$_WKWebView"]
    static WEB_VIEW: u8;
}

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn objc_getProtocol(name: *const c_char) -> Id;
    fn class_getInstanceMethod(class: Id, selector: Id) -> Id;
    fn objc_allocateClassPair(base: Id, name: *const c_char, extra: usize) -> Id;
    fn class_addProtocol(class: Id, protocol: Id) -> Bool;
    fn class_addMethod(class: Id, selector: Id, imp: *const (), types: *const c_char) -> Bool;
    pub(super) fn objc_registerClassPair(class: Id);
    pub(super) fn objc_msgSend();
    fn sel_registerName(name: *const c_char) -> Id;
    fn objc_autoreleasePoolPush() -> Id;
    fn objc_autoreleasePoolPop(pool: Id);
    pub(super) fn objc_retain(value: Id) -> Id;
    pub(super) fn objc_release(value: Id);
    pub(super) fn objc_autorelease(value: Id) -> Id;
}

extern "C" {
    pub(super) fn _Block_copy(block: Id) -> Id;
    pub(super) fn _Block_release(block: Id);
    static _dispatch_main_q: u8;
    fn dispatch_sync_f(queue: *const u8, context: Id, work: extern "C" fn(Id));
    pub(super) fn pthread_main_np() -> i32;
}

// Never use the variadic ABI on arm64. Each call supplies its complete
// prototype, including void returns, BOOL and aggregate arguments.
macro_rules! msg {
    ($ret:ty, $obj:expr, $name:expr $(, $t:ty => $arg:expr)* $(,)?) => {{
        let send = std::mem::transmute::<unsafe extern "C" fn(), unsafe extern "C" fn(Id,Id $(,$t)*) -> $ret>(objc_msgSend);
        send($obj, selector($name) $(, $arg)*)
    }};
}
pub(super) use msg;

pub(super) unsafe fn class(name: &CStr) -> Id {
    objc_getClass(name.as_ptr())
}

pub(super) unsafe fn application() -> Id {
    msg!(
        Id,
        addr_of!(APPLICATION).cast_mut().cast(),
        c"sharedApplication"
    )
}

pub(super) unsafe fn web_class() -> Id {
    addr_of!(WEB_VIEW).cast_mut().cast()
}

pub(super) unsafe fn selector(name: &CStr) -> Id {
    sel_registerName(name.as_ptr())
}

pub(super) unsafe fn delegate_class() -> crate::Result<Id> {
    // Some SDK protocols are emitted only by an adopting Objective-C
    // translation unit. Check the actual WebKit entry point independently.
    if class_getInstanceMethod(
        class(c"WKUserContentController"),
        selector(c"addScriptMessageHandlerWithReply:contentWorld:name:"),
    )
    .is_null()
    {
        return Err("unavailable");
    }
    let cls = objc_allocateClassPair(class(c"NSObject"), c"MPXDesktopDelegate".as_ptr(), 0);
    if cls.is_null() {
        return Err("unavailable");
    }
    for name in [
        c"WKURLSchemeHandler",
        c"WKScriptMessageHandlerWithReply",
        c"WKNavigationDelegate",
        c"WKUIDelegate",
        c"NSWindowDelegate",
        c"NSApplicationDelegate",
    ] {
        let protocol = objc_getProtocol(name.as_ptr());
        if !protocol.is_null() && class_addProtocol(cls, protocol) == NO {
            return Err("unavailable");
        }
    }
    Ok(cls)
}

pub(super) unsafe fn method(
    cls: Id,
    name: &CStr,
    imp: *const (),
    signature: &CStr,
) -> crate::Result<()> {
    if class_addMethod(cls, selector(name), imp, signature.as_ptr()) == YES {
        Ok(())
    } else {
        Err("unavailable")
    }
}

pub(super) unsafe fn string(s: &str) -> Id {
    let alloc = msg!(Id, class(c"NSString"), c"alloc");
    objc_autorelease(
        msg!(Id,alloc,c"initWithBytes:length:encoding:",*const u8 => s.as_ptr(),usize => s.len(),usize => 4),
    )
}

pub(super) unsafe fn text(s: Id, limit: usize) -> Option<String> {
    if s.is_null()
        || msg!(Bool,s,c"isKindOfClass:",Id => class(c"NSString")) != YES
        || msg!(usize, s, c"length") > limit
    {
        return None;
    }
    let n = msg!(usize,s,c"lengthOfBytesUsingEncoding:",usize => 4);
    if n > limit {
        return None;
    }
    let bytes = msg!(*const u8, s, c"UTF8String");
    if bytes.is_null() {
        return None;
    }
    std::str::from_utf8(std::slice::from_raw_parts(bytes, n))
        .ok()
        .map(str::to_owned)
}

pub(super) unsafe fn url_string(url: Id) -> Option<String> {
    text(msg!(Id, url, c"absoluteString"), 256)
}

// The common prefix of a Clang block. Only invoke typed blocks supplied by
// WebKit, and only within their callback lifetime or while holding a copy.
#[repr(C)]
struct Block<F> {
    isa: Id,
    flags: i32,
    reserved: i32,
    invoke: F,
}

pub(super) unsafe fn decide(block: Id, allow: bool) {
    let f = &*block.cast::<Block<unsafe extern "C" fn(Id, isize)>>();
    (f.invoke)(block, isize::from(allow));
}

pub(super) unsafe fn reply(block: Id, value: Option<&str>) {
    let f = &*block.cast::<Block<unsafe extern "C" fn(Id, Id, Id)>>();
    match value {
        Some(body) => (f.invoke)(block, string(body), NIL),
        None => (f.invoke)(block, NIL, string("unavailable")),
    }
}

pub(super) unsafe fn selected(block: Id, urls: Id) {
    let f = &*block.cast::<Block<unsafe extern "C" fn(Id, Id)>>();
    (f.invoke)(block, urls);
}

pub(super) unsafe fn pool<T>(run: impl FnOnce() -> T) -> T {
    let pool = objc_autoreleasePoolPush();
    let value = run();
    objc_autoreleasePoolPop(pool);
    value
}

/// Synchronous delivery provides backpressure: one block per worker in
/// flight. The main thread never waits for a worker. This call only accepts
/// Send data, not raw ObjC handles. Queued callbacks check task liveness.
pub(super) fn on_main<F: FnOnce() -> bool + Send>(work: F) -> bool {
    struct Call<F> {
        work: Option<F>,
        result: bool,
    }
    extern "C" fn invoke<F: FnOnce() -> bool>(ctx: Id) {
        unsafe {
            let call = &mut *ctx.cast::<Call<F>>();
            if let Some(work) = call.work.take() {
                call.result = pool(work);
            }
        }
    }
    let mut call = Call {
        work: Some(work),
        result: false,
    };
    // SAFETY: call lives until the synchronous callback completes. No
    // reference or pointer to it survives dispatch_sync_f.
    unsafe {
        dispatch_sync_f(
            addr_of!(_dispatch_main_q),
            (&mut call as *mut Call<F>).cast(),
            invoke::<F>,
        )
    };
    call.result
}
