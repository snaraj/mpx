//! Workers share a cancellation handle, never Cocoa pointers. A WKURLSchemeTask is
//! retained until completion or stop, whichever arrives first. WebKit raises
//! an exception for callbacks after stop, even for an already dispatched read.
use super::{
    assets,
    bridge::{self, AudioMode, Command, Media, Source, Span},
    native::{event, player},
    objc::*,
};
use crate::{desktop::Request, Result};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    sync::mpsc::{self, SyncSender},
    time::{Duration, Instant},
};

type Ticket = u64;
#[derive(Clone, Copy, PartialEq)]
enum Target {
    Scheme(Id),
    Script(Id),
}

#[derive(Default)]
struct Tasks {
    next: Ticket,
    pending: HashMap<Ticket, Pending>,
    drafts: HashMap<Id, std::sync::Arc<super::intake::Slot>>,
    workers: HashMap<(Source, Queue), SyncSender<Job>>,
}
struct Pending {
    view: Id,
    target: Target,
    request: Option<Request>,
    tag: Option<u32>,
}
thread_local! {
    static TASKS: RefCell<Tasks> = RefCell::new(Tasks::default());
}

enum Work {
    Command(Command),
    Art {
        hash: String,
    },
    Audio {
        track: String,
        hash: String,
        span: Span,
        mode: AudioMode,
    },
}
struct Job {
    id: Ticket,
    source: Source,
    work: Work,
    queued: Instant,
    request: Request,
    draft: Option<std::sync::Arc<super::intake::Slot>>,
}

#[derive(Clone, Copy, Hash, PartialEq, Eq, Debug)]
enum Queue {
    Control,
    Query,
    Prepare,
    Rescan,
    Art,
    Stream,
    Download,
}

// Each source has a single FIFO artwork worker. Reuse recently displayed
// covers across controllers without retaining media on disk or sharing a
// cache between libraries. Both dimensions are capped, including previews.
struct Picture {
    hash: String,
    mime: String,
    data: Vec<u8>,
}

#[derive(Default)]
struct Artwork {
    recent: VecDeque<Picture>,
    bytes: usize,
}

impl Artwork {
    fn get(
        &mut self,
        hash: String,
        request: impl FnOnce(&crate::json::Value) -> Result<crate::json::Value>,
    ) -> Result<&Picture> {
        let cached = self
            .recent
            .iter()
            .position(|p| p.hash == hash)
            .and_then(|i| self.recent.remove(i));
        let picture = if let Some(hit) = cached {
            hit
        } else {
            let (mime, data) = bridge::cover(&hash, request)?;
            self.bytes += data.capacity();
            Picture { hash, mime, data }
        };
        self.recent.push_front(picture);
        while self.recent.len() > 128 || self.bytes > 16 * 1024 * 1024 {
            let Some(evicted) = self.recent.pop_back() else {
                break;
            };
            self.bytes -= evicted.data.capacity();
        }
        self.recent.front().ok_or("unavailable")
    }
}

impl Work {
    fn queue(&self) -> Queue {
        match self {
            Work::Command(Command::Rescan | Command::Intake(_)) => Queue::Rescan,
            Work::Command(cmd) if cmd.slow() => Queue::Prepare,
            Work::Command(Command::Api(req))
                if matches!(
                    req.get("op").and_then(crate::json::Value::as_str),
                    Some("control" | "state")
                ) =>
            {
                Queue::Control
            }
            Work::Command(_) => Queue::Query,
            Work::Art { .. } => Queue::Art,
            Work::Audio {
                mode: AudioMode::Download,
                ..
            } => Queue::Download,
            Work::Audio { .. } => Queue::Stream,
        }
    }
}

// A stalled remote transport cannot consume any of the local workers.
// Preserve FIFO ordering for controls and separate long downloads and scans.
// Queue limits count requests, never buffered responses.
pub(super) fn start_workers(source: Source) -> Result<()> {
    for (queue, limit) in [
        (Queue::Control, 12),
        (Queue::Query, 16),
        (Queue::Prepare, 2),
        (Queue::Rescan, 1),
        (Queue::Art, 64),
        (Queue::Stream, 6),
        (Queue::Download, 2),
    ] {
        let (tx, rx) = mpsc::sync_channel::<Job>(limit);
        std::thread::Builder::new()
            .spawn(move || {
                let mut artwork = Artwork::default();
                for job in rx {
                    job.run(&mut artwork);
                }
            })
            .map_err(|_| "unavailable")?;
        TASKS.with(|tasks| tasks.borrow_mut().workers.insert((source, queue), tx));
    }
    Ok(())
}

fn insert(view: Id, target: Target) -> Ticket {
    TASKS.with(|tasks| {
        let mut tasks = tasks.borrow_mut();
        tasks.next = tasks.next.wrapping_add(1);
        let id = tasks.next;
        tasks.pending.insert(
            id,
            Pending {
                view,
                target,
                request: None,
                tag: None,
            },
        );
        id
    })
}

fn take(id: Ticket) -> Option<(Target, bool)> {
    TASKS.with(|tasks| {
        let mut tasks = tasks.borrow_mut();
        let pending = tasks.pending.get(&id)?;
        // Revoke before releasing the ticket or reporting a failure to JS.
        let live = pending.request.as_ref().is_none_or(Request::cancel);
        tasks.pending.remove(&id).map(|p| (p.target, live))
    })
}

fn task(id: Ticket) -> Option<Id> {
    TASKS.with(
        |tasks| match tasks.borrow().pending.get(&id).map(|p| p.target) {
            Some(Target::Scheme(task)) => Some(task),
            _ => None,
        },
    )
}

fn budget(queue: Queue, queued: Instant) -> Request {
    let until = match queue {
        Queue::Control | Queue::Query | Queue::Art => Some(queued + Duration::from_secs(30)),
        Queue::Prepare => Some(queued + Duration::from_secs(120)),
        // Long streams use a transport deadline per block. Rescans are local.
        Queue::Stream | Queue::Download | Queue::Rescan => None,
    };
    Request::new(until)
}

unsafe fn submit(id: Ticket, source: Source, work: Work, tag: Option<u32>) {
    match enqueue(id, source, work, tag, Instant::now()) {
        Ok(()) => {}
        Err("busy") => finish(id, true, Some(&bridge::envelope(Err("busy")))),
        Err(_) => finish(id, false, None),
    }
}

fn enqueue(
    id: Ticket,
    source: Source,
    work: Work,
    tag: Option<u32>,
    queued: Instant,
) -> Result<()> {
    let queue = work.queue();
    let request = budget(queue, queued);
    TASKS.with(|tasks| {
        let mut tasks = tasks.borrow_mut();
        let pending = tasks.pending.get_mut(&id).ok_or("unavailable")?;
        pending.request = Some(request.clone());
        pending.tag = tag;
        let view = pending.view;
        let draft = matches!(work, Work::Command(Command::Intake(_)))
            .then(|| tasks.drafts.entry(view).or_default().clone());
        let tx = tasks.workers.get(&(source, queue)).ok_or("unavailable")?;
        let job = Job {
            id,
            source,
            work,
            queued,
            request,
            draft,
        };
        match tx.try_send(job) {
            Ok(()) => Ok(()),
            // Only a saturated read-only preparation is retryable. A closed
            // worker or rejected mutation must never be automatically replayed.
            Err(mpsc::TrySendError::Full(_)) if queue == Queue::Prepare => Err("busy"),
            Err(_) => Err("unavailable"),
        }
    })
}

// A dropped or stuck service must not strand the UI at its initial state
// poll. Retire the reply block once. An eventual late reply is discarded.
pub(super) unsafe extern "C" fn expire(_: Id, _: Id, _: Id) {
    let now = Instant::now();
    let ids = TASKS.with(|tasks| {
        tasks
            .borrow()
            .pending
            .iter()
            .filter_map(|(&id, pending)| {
                pending
                    .request
                    .as_ref()
                    .is_some_and(|r| r.expired(now))
                    .then_some(id)
            })
            .collect::<Vec<_>>()
    });
    for id in ids {
        finish(id, false, None);
    }
}

fn tagged(view: Id, tag: u32) -> Option<Ticket> {
    TASKS.with(|tasks| {
        tasks.borrow().pending.iter().find_map(|(&id, p)| {
            (p.view == view && p.tag == Some(tag) && matches!(p.target, Target::Script(_)))
                .then_some(id)
        })
    })
}

pub(super) unsafe fn abort(view: Id, tag: u32) {
    if let Some(id) = tagged(view, tag) {
        finish(id, false, None);
    }
}

pub(super) unsafe fn command(view: Id, source: Source, cmd: Command, block: Id, tag: Option<u32>) {
    if tag.is_some_and(|key| tagged(view, key).is_some()) {
        reply(block, None);
        return;
    }
    if let Command::Intake(req) = &cmd {
        let result = TASKS.with(|tasks| tasks.borrow().drafts.get(&view)?.try_cancel(source, req));
        if let Some(value) = result {
            reply(block, Some(&bridge::envelope(value)));
            return;
        }
    }
    let copy = _Block_copy(block);
    if copy.is_null() {
        reply(block, None);
        return;
    }
    let id = insert(view, Target::Script(copy));
    submit(id, source, Work::Command(cmd), tag);
}

unsafe fn finish(id: Ticket, success: bool, result: Option<&str>) {
    match take(id) {
        Some((Target::Script(block), live)) => {
            reply(block, if live { result } else { None });
            _Block_release(block);
        }
        Some((Target::Scheme(task), live)) => {
            if success && live {
                msg!((), task, c"didFinish");
            } else {
                let error = msg!(Id,class(c"NSError"),c"errorWithDomain:code:userInfo:",
                    Id=>string("MPX"),isize=>1,Id=>NIL);
                msg!((),task,c"didFailWithError:",Id=>error);
            }
            objc_release(task);
        }
        None => {}
    }
}

pub(super) unsafe fn discard(view: Id) {
    TASKS.with(|tasks| tasks.borrow_mut().drafts.remove(&view));
    let ids = TASKS.with(|tasks| {
        tasks
            .borrow()
            .pending
            .iter()
            .filter_map(|(id, p)| {
                if p.view != view {
                    return None;
                }
                // Revoke the entire view before invoking any WebKit
                // completion. A reentrant callback may delay the rest.
                if let Some(request) = &p.request {
                    request.cancel();
                }
                Some(*id)
            })
            .collect::<Vec<_>>()
    });
    for id in ids {
        finish(id, false, None);
    }
}

pub(super) unsafe extern "C" fn stop(_: Id, _: Id, view: Id, task: Id) {
    let id = TASKS.with(|tasks| {
        tasks.borrow().pending.iter().find_map(|(id, entry)| {
            (entry.view == view && entry.target == Target::Scheme(task)).then_some(*id)
        })
    });
    if let Some(id) = id {
        take(id);
        objc_release(task);
    }
}

// Recheck the ticket after each invocation that may reenter WebKit.
unsafe fn headers(id: Ticket, status: isize, mime: &str, length: u64, range: Option<&str>) -> bool {
    let Some(target) = task(id) else { return false };
    let url = msg!(Id, msg!(Id, target, c"request"), c"URL");
    let response = response(url, status, mime, length, range);
    if response.is_null() {
        return false;
    }
    msg!((),target,c"didReceiveResponse:",Id=>response);
    objc_release(response);
    task(id).is_some()
}

unsafe fn response(url: Id, status: isize, mime: &str, length: u64, range: Option<&str>) -> Id {
    let fields = msg!(Id, class(c"NSMutableDictionary"), c"dictionary");
    let set = |key: &str, value: &str| msg!((),fields,c"setObject:forKey:",Id=>string(value),Id=>string(key));
    set("Content-Type", mime);
    set("Content-Length", &length.to_string());
    set("Content-Security-Policy", assets::POLICY);
    set("Cache-Control", "no-store");
    set("X-Content-Type-Options", "nosniff");
    set("Referrer-Policy", "no-referrer");
    set(
        "Permissions-Policy",
        "camera=(), microphone=(), geolocation=(), display-capture=(), payment=()",
    );
    if mime.starts_with("audio/") || range.is_some() {
        set("Accept-Ranges", "bytes");
    }
    if let Some(value) = range {
        set("Content-Range", value);
    }
    let alloc = msg!(Id, class(c"NSHTTPURLResponse"), c"alloc");
    msg!(Id,alloc,c"initWithURL:statusCode:HTTPVersion:headerFields:",
        Id=>url,isize=>status,Id=>string("HTTP/1.1"),Id=>fields)
}

unsafe fn bytes(id: Ticket, data: &[u8]) -> bool {
    let Some(target) = task(id) else { return false };
    if !data.is_empty() {
        let buf = msg!(Id,class(c"NSData"),c"dataWithBytes:length:",*const u8=>data.as_ptr(),usize=>data.len());
        if buf.is_null() {
            return false;
        }
        msg!((),target,c"didReceiveData:",Id=>buf);
    }
    task(id).is_some()
}

pub(super) unsafe extern "C" fn start(_: Id, _: Id, view: Id, task: Id) {
    let id = insert(view, Target::Scheme(objc_retain(task)));
    if route(id, view, msg!(Id, task, c"request")).is_err() {
        finish(id, false, None);
    }
}

unsafe fn route(id: Ticket, view: Id, req: Id) -> Result<()> {
    let (source, both) = player(view).ok_or("invalid")?;
    if text(msg!(Id, req, c"HTTPMethod"), 4).as_deref() != Some("GET") {
        return Err("invalid");
    }
    let url = url_string(msg!(Id, req, c"URL")).ok_or("invalid")?;
    let path = source.path(&url)?;
    let range = msg!(Id,req,c"valueForHTTPHeaderField:",Id=>string("Range"));
    if let Ok((mime, body)) = assets::get(path, source, both) {
        if !range.is_null() {
            return Err("range");
        }
        let ok = headers(id, 200, mime, body.len() as u64, None) && bytes(id, body.as_bytes());
        finish(id, ok, None);
        return Ok(());
    }
    // A WebKit media subrequest can omit mainDocumentURL. The view itself
    // has an immutable source and admits exactly one top-level URL.
    if url_string(msg!(Id, view, c"URL")).as_deref() != Some(source.document()) {
        return Err("invalid");
    }
    let work = match Media::parse(path)? {
        Media::Cover { hash } if range.is_null() => Work::Art { hash },
        Media::Audio {
            track,
            hash,
            size,
            mode,
        } => {
            let header = if range.is_null() {
                None
            } else {
                Some(text(range, 48).ok_or("range")?)
            };
            let Ok(span) = Span::parse(size, header.as_deref()).and_then(|span| {
                mode.validate(span)?;
                Ok(span)
            }) else {
                let ok = headers(id, 416, "text/plain", 0, Some(&format!("bytes */{size}")));
                finish(id, ok, None);
                return Ok(());
            };
            Work::Audio {
                track,
                hash,
                span,
                mode,
            }
        }
        _ => return Err("invalid"),
    };
    submit(id, source, work, None);
    Ok(())
}

impl Job {
    fn run(self, artwork: &mut Artwork) {
        let id = self.id;
        if self.request.check().is_err() {
            on_main(|| unsafe {
                finish(id, false, None);
                true
            });
            return;
        }
        let hosted = self.source == Source::Hosted;
        let request =
            |value: &crate::json::Value| crate::desktop_request(hosted, value, &self.request);
        let result = match self.work {
            Work::Command(cmd) => {
                let rescan = matches!(cmd, Command::Rescan);
                let edit = matches!(&cmd,Command::Api(req)
                    if req.get("op").and_then(crate::json::Value::as_str)==Some("organize") && req.get("edit").is_some());
                let value = match cmd {
                    Command::Api(req) => request(&req),
                    Command::Intake(req) => self.request.check().and_then(|()| {
                        super::intake::handle(
                            self.draft.as_ref().ok_or("unavailable")?,
                            self.source,
                            &req,
                        )
                    }),
                    Command::Rescan => self
                        .request
                        .check()
                        .and_then(|()| crate::desktop_rescan())
                        .map(|()| crate::json::Value::Null),
                };
                let ok = value.is_ok();
                let result = bridge::envelope(value);
                on_main(|| unsafe {
                    if self.request.check().is_err() {
                        finish(id, false, None);
                        return false;
                    }
                    if rescan {
                        event(if ok { "folder_scan" } else { "scan_failed" });
                    }
                    if edit {
                        event(if ok {
                            "organize_applied"
                        } else {
                            "organize_failed"
                        });
                    }
                    finish(id, true, Some(&result));
                    true
                });
                return;
            }
            Work::Art { hash } => artwork.get(hash, request).and_then(|picture| {
                on_main(|| unsafe {
                    headers(id, 200, &picture.mime, picture.data.len() as u64, None)
                        && bytes(id, &picture.data)
                })
                .then_some(())
                .ok_or("unavailable")
            }),
            Work::Audio {
                track,
                hash,
                span,
                mode,
            } => {
                let range = span
                    .partial
                    .then(|| format!("bytes {}-{}/{}", span.start, span.end - 1, span.size));
                let status = if span.partial { 206 } else { 200 };
                let mut first_block = Some(self.queued);
                let read = |value: &crate::json::Value| {
                    let start = first_block.take().unwrap_or_else(Instant::now);
                    crate::desktop_request(hosted, value, &self.request.for_block(start))
                };
                bridge::audio(&track, &hash, span, mode, read, |mime, data, first| {
                    on_main(|| unsafe {
                        (!first
                            || headers(id, status, mime, span.end - span.start, range.as_deref()))
                            && bytes(id, data)
                    })
                    .then_some(())
                    .ok_or("unavailable")
                })
            }
        };
        on_main(|| unsafe {
            finish(id, result.is_ok(), None);
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_full_preparation_queues_report_retryable_backpressure() {
        let now = Instant::now();
        for source in [Source::Folder, Source::Hosted] {
            for (queue, body, error) in [
                (
                    Queue::Prepare,
                    "/api\n{\"op\":\"detail\",\"prepare\":true}",
                    "busy",
                ),
                (Queue::Control, "/api\n{\"op\":\"control\"}", "unavailable"),
            ] {
                let key = (source, queue);
                let (tx, rx) = mpsc::sync_channel(2);
                TASKS.with(|tasks| tasks.borrow_mut().workers.insert(key, tx));
                let attempt = || {
                    let item = Work::Command(Command::parse(source, body).unwrap());
                    let id = insert(NIL, Target::Script(NIL));
                    let result = enqueue(id, source, item, None, now);
                    // Even cancelled preparations occupy a slot until drained.
                    assert!(take(id).unwrap().1);
                    result
                };
                assert_eq!(attempt(), Ok(()));
                assert_eq!(attempt(), Ok(()));
                assert_eq!(attempt(), Err(error));
                assert!(rx.try_recv().unwrap().request.check().is_err());
                assert_eq!(attempt(), Ok(()));
                drop(rx);
                assert_eq!(attempt(), Err("unavailable"));
                TASKS.with(|tasks| tasks.borrow_mut().workers.remove(&key));
            }
        }
        assert_eq!(
            bridge::envelope(Err("busy")),
            r#"{"error":"busy","ok":false}"#
        );
    }

    #[test]
    fn detached_import_cannot_lock_or_leak_into_another_window() {
        let (tx, rx) = mpsc::sync_channel(2);
        let key = (Source::Folder, Queue::Rescan);
        TASKS.with(|tasks| tasks.borrow_mut().workers.insert(key, tx));
        let first = std::ptr::addr_of!(rx).cast_mut().cast();
        let second = std::ptr::addr_of!(key).cast_mut().cast();
        let begin = |view| {
            let request =
                crate::json::parse(r#"{"action":"begin","size":4,"suffix":".flac"}"#).unwrap();
            let id = insert(view, Target::Script(NIL));
            enqueue(
                id,
                key.0,
                Work::Command(Command::Intake(request)),
                None,
                Instant::now(),
            )
            .unwrap();
            let job = rx.try_recv().unwrap();
            let Work::Command(Command::Intake(req)) = job.work else {
                unreachable!()
            };
            let slot = job.draft.unwrap();
            super::super::intake::handle(&slot, key.0, &req).unwrap();
            take(id);
            slot
        };
        let in_flight = begin(first);
        let weak = std::sync::Arc::downgrade(&in_flight);
        unsafe { discard(first) };
        let other = begin(second);
        drop(in_flight);
        assert!(weak.upgrade().is_none());
        let reused = begin(first);
        assert!(!std::sync::Arc::ptr_eq(&other, &reused));
        unsafe {
            discard(first);
            discard(second);
        }
        TASKS.with(|tasks| tasks.borrow_mut().workers.remove(&key));
    }

    #[test]
    fn admission_deadlines_and_view_scoped_cancellation_follow_queued_jobs() {
        // Handle only the queue and ticket store here. No ObjC callbacks.
        let (tx, rx) = mpsc::sync_channel(2);
        let key = (Source::Hosted, Queue::Control);
        TASKS.with(|tasks| tasks.borrow_mut().workers.insert(key, tx));
        let owner = std::ptr::addr_of!(rx).cast_mut().cast();
        let other = std::ptr::addr_of!(key).cast_mut().cast();
        let now = Instant::now();
        let work =
            || Work::Command(Command::parse(Source::Hosted, "/api\n{\"op\":\"control\"}").unwrap());
        let first = insert(owner, Target::Script(NIL));
        let second = insert(other, Target::Script(NIL));
        enqueue(first, key.0, work(), Some(1), now).unwrap();
        enqueue(second, key.0, work(), Some(1), now).unwrap();
        let a = rx.try_recv().unwrap();
        let b = rx.try_recv().unwrap();
        assert_eq!(a.id, tagged(owner, 1).unwrap());
        assert_eq!(b.id, tagged(other, 1).unwrap());
        assert!(!a.request.expired(now + Duration::from_secs(29)));
        assert!(a.request.expired(now + Duration::from_secs(30)));
        assert!(take(first).unwrap().1);
        assert!(tagged(owner, 1).is_none());
        assert_eq!(a.request.check(), Err("unavailable"));
        assert!(b.request.check().is_ok());
        assert!(take(second).unwrap().1);
        assert!(b.request.check().is_err());
        TASKS.with(|tasks| tasks.borrow_mut().workers.remove(&key));
    }

    #[test]
    fn offline_range_completes_while_hosted_playback_is_still_pending() {
        // Use the real ticket admission path with independent receivers. Keep
        // the playback worker occupied throughout the download, without Cocoa.
        let source = Source::Hosted;
        let worker = |queue| {
            let (tx, rx) = mpsc::sync_channel(1);
            TASKS.with(|tasks| tasks.borrow_mut().workers.insert((source, queue), tx));
            rx
        };
        let playback = worker(Queue::Stream);
        let download = worker(Queue::Download);
        let submit = |digit: &str, suffix: &str, header| {
            let path = format!(
                "audio/{}/{}/2147483648{suffix}",
                digit.repeat(32),
                "a".repeat(64)
            );
            let Media::Audio {
                track,
                hash,
                size,
                mode,
            } = Media::parse(&path).unwrap()
            else {
                panic!()
            };
            let span = Span::parse(size, header).unwrap();
            mode.validate(span).unwrap();
            let id = insert(NIL, Target::Scheme(NIL));
            let work = Work::Audio {
                track,
                hash,
                span,
                mode,
            };
            enqueue(id, source, work, None, Instant::now()).unwrap();
            id
        };
        for (suffix, header) in [("", Some("bytes=0-")), ("/verified", None)] {
            let playing = submit("1", suffix, header);
            let held = playback.try_recv().unwrap();
            assert_eq!(held.id, playing);
            let saving = submit("2", "/download", Some("bytes=524288-1048575"));
            let job = download.try_recv().unwrap();
            assert_eq!(job.id, saving);
            let Work::Audio {
                track,
                hash,
                span,
                mode,
            } = job.work
            else {
                panic!()
            };
            let mut delivered = 0;
            bridge::audio(
                &track,
                &hash,
                span,
                mode,
                |req| {
                    job.request.for_block(job.queued).check()?;
                    assert_eq!(
                        req.get("track").unwrap().as_str(),
                        Some("2".repeat(32).as_str())
                    );
                    assert_eq!(req.get("offset").unwrap().as_u64(), Some(524288));
                    assert_eq!(req.get("count").unwrap().as_u64(), Some(524288));
                    Ok(crate::transport::Block {
                        mime: "audio/flac".into(),
                        size: span.size,
                        hash: hash.clone(),
                        bytes: vec![7; 524288],
                    })
                },
                |_, bytes, first| {
                    assert!(first);
                    delivered += bytes.len();
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(delivered, 524288);
            assert!(take(saving).unwrap().1);
            assert!(held.request.check().is_ok());
            assert!(take(playing).unwrap().1);
        }
        TASKS.with(|tasks| {
            let mut tasks = tasks.borrow_mut();
            tasks.workers.remove(&(source, Queue::Stream));
            tasks.workers.remove(&(source, Queue::Download));
        });
    }

    #[test]
    fn media_read_deadlines_do_not_extend_commands_or_survive_stop() {
        let now = Instant::now();
        let later = now + Duration::from_secs(25);
        let deadline = now + Duration::from_secs(30);
        for queue in [Queue::Query, Queue::Control, Queue::Art] {
            let job = budget(queue, now);
            assert!(job.expired(deadline));
            assert!(job.for_block(later).expired(deadline));
        }
        let prepare = budget(Queue::Prepare, now);
        assert!(!prepare.expired(deadline));
        assert!(prepare.expired(now + Duration::from_secs(120)));
        let stream = budget(Queue::Stream, now);
        let first = stream.for_block(now);
        let second = stream.for_block(later);
        assert!(first.expired(deadline));
        assert!(!second.expired(deadline));
        stream.cancel();
        assert!(first.check().is_err());
        assert!(second.check().is_err());
        assert!(stream.for_block(now).check().is_err());
    }

    #[test]
    fn organization_uses_the_artist_request_queue() {
        for source in [Source::Hosted, Source::Folder] {
            for op in ["organize", "artist"] {
                let command =
                    Command::parse(source, &format!("/api\n{{\"op\":\"{op}\"}}")).unwrap();
                assert_eq!(Work::Command(command).queue(), Queue::Query);
            }
        }
    }

    #[test]
    fn artwork_cache_is_bounded_and_never_admits_mismatched_data() {
        use crate::{
            codec,
            json::{object, Value},
        };
        let mut cache = Artwork::default();
        let data = b"\x89PNG\r\n\x1a\nopaque";
        let hash = codec::sha256(data);
        let fetch = |_: &Value| {
            Ok(object([
                ("data", codec::base64(data).into()),
                ("mime", "image/png".into()),
            ]))
        };
        assert!(cache.get("0".repeat(64), fetch).is_err());
        assert!(cache.recent.is_empty());
        cache.get(hash.clone(), fetch).unwrap();
        assert_eq!(
            cache.get(hash.clone(), |_| Err("missing")).unwrap().data,
            data
        );
        for n in 0..128 {
            let bytes = format!("opaque {n}");
            let bytes = [data.as_slice(), bytes.as_bytes()].concat();
            cache
                .get(codec::sha256(&bytes), |_| {
                    Ok(object([
                        ("data", codec::base64(&bytes).into()),
                        ("mime", "image/png".into()),
                    ]))
                })
                .unwrap();
        }
        assert_eq!(cache.recent.len(), 128);
        assert_eq!(
            cache.bytes,
            cache
                .recent
                .iter()
                .map(|p| p.data.capacity())
                .sum::<usize>()
        );
        assert!(cache.get(hash, |_| Err("missing")).is_err());
    }

    #[test]
    fn foundation_preserves_custom_scheme_status_range_and_policy() {
        unsafe {
            pool(|| {
                let url =
                    msg!(Id,class(c"NSURL"),c"URLWithString:",Id=>string("mpx://mpx.invalid/"));
                let request = msg!(Id,class(c"NSURLRequest"),c"requestWithURL:",Id=>url);
                assert_eq!(
                    text(msg!(Id, request, c"HTTPMethod"), 4).as_deref(),
                    Some("GET")
                );
                let res = response(url, 206, "audio/flac", 2, Some("bytes 0-1/42"));
                assert!(!res.is_null());
                assert_eq!(msg!(isize, res, c"statusCode"), 206);
                assert_eq!(msg!(i64, res, c"expectedContentLength"), 2);
                assert_eq!(
                    text(msg!(Id, res, c"MIMEType"), 32).as_deref(),
                    Some("audio/flac")
                );
                let header = |name: &str| {
                    text(
                        msg!(Id,res,c"valueForHTTPHeaderField:",Id=>string(name)),
                        1024,
                    )
                };
                assert_eq!(header("Content-Range").as_deref(), Some("bytes 0-1/42"));
                assert_eq!(header("Cache-Control").as_deref(), Some("no-store"));
                assert_eq!(
                    header("Content-Security-Policy").as_deref(),
                    Some(assets::POLICY)
                );
                assert_eq!(header("Access-Control-Allow-Origin"), None);
                objc_release(res);
            });
        }
    }

    #[test]
    fn stopped_ticket_cannot_target_a_reused_object_address() {
        // Exercise the actual cancellation / ownership bookkeeping without
        // starting a web view. No callbacks may run on the released ticket.
        unsafe {
            pool(|| {
                let owner = string("owner");
                let other = string("other");
                let target = msg!(Id, class(c"NSObject"), c"new");
                let first = insert(owner, Target::Scheme(objc_retain(target)));
                stop(NIL, NIL, other, target);
                assert_eq!(task(first), Some(target));
                stop(NIL, NIL, owner, target);
                assert_eq!(task(first), None);
                let second = insert(owner, Target::Scheme(objc_retain(target)));
                assert_ne!(first, second);
                assert!(take(first).is_none());
                assert_eq!(task(second), Some(target));
                stop(NIL, NIL, owner, target);
                assert!(take(second).is_none());
                objc_release(target);
            });
        }
    }
}
